// The pilot's daily reconciliation of MTN collections (ADR-0073 decision 3). Run it once a day,
// after midnight UTC, for each binding with collections: it compares every merchant payment the
// ledger settled the day before with MTN's own record of it, and opens a
// `collection_reconciliation` exception on any mismatch, for a person to resolve.
//
// MTN's Open API has no transaction report for a Collection account: the record is the same
// authenticated `GET /collection/v1_0/requesttopay/{X-Reference-Id}` asked again, a day later. The
// account balance (`GET /collection/v1_0/account/balance`) moves with sweeps and fees we do not
// see, so it is not compared per payment; when MTN provides a statement export for the production
// account, pass it as `records`.
import { reconcileCollections } from "@nolos/runtime";
import type { CollectionRecord, JournalSink, Ledger, ReconcileCollectionsReport, SettledCollection } from "@nolos/runtime";

const DAY_MS = 86_400_000;

/** The UTC day before the one `now` falls in, as `[from, to)` in epoch milliseconds. */
export function previousUtcDay(now: number): { from: number; to: number } {
  const to = now - (now % DAY_MS);
  return { from: to - DAY_MS, to };
}

export interface DailyReconciliation {
  readonly ledger: Ledger;
  readonly journal: JournalSink;
  /** The runtime's rail clients, by binding (`createRuntime`'s `rails`). */
  readonly rails: object;
  readonly bindings: readonly string[];
  readonly now: number;
  /** MTN's statement, where the production account has one; otherwise each payment is looked up. */
  readonly records?: (c: SettledCollection) => Promise<CollectionRecord>;
}

/** Yesterday's collections on each binding, checked against MTN. */
export async function reconcileYesterday(o: DailyReconciliation): Promise<Record<string, ReconcileCollectionsReport>> {
  const { from, to } = previousUtcDay(o.now);
  const out: Record<string, ReconcileCollectionsReport> = {};
  for (const binding of o.bindings) {
    out[binding] = await reconcileCollections({ ledger: o.ledger, journal: o.journal, rails: o.rails, binding, from, to, ...(o.records === undefined ? {} : { records: o.records }) });
  }
  return out;
}
