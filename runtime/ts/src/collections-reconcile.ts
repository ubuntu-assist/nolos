// The daily reconciliation of settled collections (ADR-0073 decision 3). On a rail whose deposit
// evidence is our own lookup (`deposit_evidence = lookup`), every collection the ledger settled
// in a window is compared, once a day, with the rail's own record of it: the host's report (a
// statement or transaction report, where the rail has one), or else the same authenticated
// lookup asked again. A record that disagrees (the rail says it failed, or another amount) opens
// one reconciliation exception on the collection, `collection_reconciliation`, journaled once.
// An answer that says nothing (`Unknown`, e.g. a sandbox's 5xx) opens nothing: it is counted
// as unconfirmed, for the host to run the window again. No money moves here.

import { Amount } from "./amount.js";
import { issueHoldProbe } from "./internal.js";
import { journalValue } from "./journal-value.js";
import type { JsonValue } from "./jcs.js";
import type { Ledger, SettledCollection } from "./ledger.js";
import type { JournalSink, RailClient } from "./runtime.js";

/** What the rail's records say about one settled collection. */
export type CollectionRecord =
  | { readonly tag: "Committed"; readonly amount: Amount }
  | { readonly tag: "Aborted"; readonly reason: string }
  /** Committed, for an amount other than the collection's, not given (ADR-0047 decision 5). */
  | { readonly tag: "OtherAmount" }
  | { readonly tag: "Unknown" };

/** The cause of the exception a mismatch opens. */
export const COLLECTION_RECONCILIATION = "collection_reconciliation";

export interface ReconcileCollectionsOptions {
  readonly ledger: Ledger;
  readonly journal: JournalSink;
  /** The runtime's rail clients, by binding: the lookup asked when `records` is not given. */
  readonly rails: object;
  readonly binding: string;
  /** The window, `[from, to)`, on when each deposit was recorded. */
  readonly from: number;
  readonly to: number;
  /** The rail's records, when the host has a report; otherwise each is looked up again. */
  readonly records?: (c: SettledCollection) => Promise<CollectionRecord>;
}

/** What one run found. */
export interface ReconcileCollectionsReport {
  readonly checked: number;
  readonly matched: number;
  /** Collections the rail's record contradicts: each has its exception. */
  readonly mismatched: readonly { readonly holdId: string; readonly key: string; readonly said: string }[];
  /** Collections the rail said nothing about this time: run the window again. */
  readonly unconfirmed: readonly { readonly holdId: string; readonly key: string }[];
}

/** The rail's own lookup of `c`, as `rt.status` asks it. */
async function lookedUp(rails: object, binding: string, c: SettledCollection): Promise<CollectionRecord> {
  const client = (rails as Record<string, RailClient | undefined>)[binding];
  const op = client?.callbacks?.op("collection") ?? client?.operations?.()[0];
  if (client === undefined || op === undefined) return { tag: "Unknown" };
  const out = await client.status(issueHoldProbe(c.holdId, binding, c.key, op, c.amount, c.railRef));
  switch (out.tag) {
    case "Committed": {
      const amount = (out.value as { amount?: unknown }).amount;
      return amount instanceof Amount ? { tag: "Committed", amount } : { tag: "Committed", amount: c.amount };
    }
    case "Aborted":
      return { tag: "Aborted", reason: String((out.value as { reason?: unknown }).reason ?? "aborted") };
    default:
      // A commit for another amount is `Unknown` with `amountMismatch` (ADR-0047 decision 5).
      return (out as { amountMismatch?: true }).amountMismatch === true ? { tag: "OtherAmount" } : { tag: "Unknown" };
  }
}

/** Runs one window (ADR-0073 decision 3). Idempotent: an exception is opened once per collection. */
export async function reconcileCollections(o: ReconcileCollectionsOptions): Promise<ReconcileCollectionsReport> {
  const settled = await o.ledger.settledCollections(o.binding, o.from, o.to);
  const mismatched: { holdId: string; key: string; said: string }[] = [];
  const unconfirmed: { holdId: string; key: string }[] = [];
  for (const c of settled) {
    const r = await (o.records ?? ((x) => lookedUp(o.rails, o.binding, x)))(c);
    if (r.tag === "Unknown") {
      unconfirmed.push({ holdId: c.holdId, key: c.key });
      continue;
    }
    if (r.tag === "Committed" && r.amount.equals(c.amount)) continue;
    const said = r.tag === "Committed" ? `Committed ${r.amount.toString()}` : r.tag === "OtherAmount" ? "Committed another amount" : `Aborted (${r.reason})`;
    mismatched.push({ holdId: c.holdId, key: c.key, said });
    const detail = journalValue({ binding: o.binding, key: c.key, railRef: c.railRef, expected: c.amount, said }) as JsonValue;
    if ((await o.ledger.exception(c.holdId, COLLECTION_RECONCILIATION, detail)) !== undefined) {
      await o.journal.emit("collection_reconciliation_mismatch", journalValue({ holdId: c.holdId, binding: o.binding, key: c.key, railRef: c.railRef, expected: c.amount, said }) as JsonValue);
    }
  }
  return { checked: settled.length, matched: settled.length - mismatched.length - unconfirmed.length, mismatched, unconfirmed };
}
