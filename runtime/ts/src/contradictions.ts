// P1.4 (ADR-0062 D16, D17; ADR-0065): a rail report that contradicts the final answer the ledger
// holds for its key. The report may come from a lookup (`HttpRail.status`, a reconciliation or a
// resolution's `final_status`), a callback (P1.3) or the host. It opens one reconciliation
// exception, `rail_contradiction`, journaled in the same transaction, and pages the pilot owner.
// No money moves: a person resolves it (ADR-0058), with the rail's statement line as evidence.

import { Clock } from "./clock.js";
import type { HoldState } from "./hold.js";
import { JsonValue } from "./jcs.js";
import { journalValue } from "./journal-value.js";
import { Escalation, Ledger } from "./ledger.js";
import type { JournalSink } from "./runtime.js";

/** The fate a rail reports under a key. */
export type ReportedFate = "Committed" | "Aborted";

/** The exception's cause, and the journal entry's kind. */
export const RAIL_CONTRADICTION = "rail_contradiction";

/** A contradiction this process recorded, as it is paged. */
export interface RailContradiction {
  readonly binding: string;
  readonly key: string;
  readonly holdId: string;
  /** The final answer the ledger holds. */
  readonly final: ReportedFate;
  readonly reported: ReportedFate;
  /** When it was recorded, epoch ms. */
  readonly at: number;
  /** The exception it opened. */
  readonly escalation: string;
}

/** Where a rail's reports about its keys are checked against the ledger's final answers. */
export interface ReportLog {
  /**
   * `binding` reported `fate` under `key`. Returns the exception this report opened: `undefined`
   * when the key is unknown, its hold is not final, the report agrees, or the same contradiction
   * was recorded before (D17).
   */
  reported(binding: string, key: string, fate: ReportedFate): Promise<Escalation | undefined>;
}

/** The final answer a hold's state is, if it is one (ADR-0065 decision 2). */
export function finalFate(state: HoldState): ReportedFate | undefined {
  switch (state) {
    case "Posted":
    case "Delivered":
      return "Committed";
    case "Voided":
    case "Refunded":
      return "Aborted";
    default:
      return undefined;
  }
}

/**
 * The report log on `ledger`. A contradiction is recorded in one transaction: the exception
 * (deduped on its hold and cause, which is D17's `(binding, key, reported fate)`, since a hold has
 * one key and its final state contradicts one fate) and the `rail_contradiction` entry. `page`
 * is called once the transaction has committed, and only by the call that recorded it: a crash
 * between the two loses the page, never the entry or the open exception.
 */
export function ledgerReports(
  ledger: Ledger,
  journal: JournalSink,
  clock: Clock,
  page?: (c: RailContradiction) => void | Promise<void>,
): ReportLog {
  return {
    async reported(binding, key, reported) {
      const at = clock.now();
      let opened: RailContradiction | undefined;
      const escalation = await ledger.transaction(async (tx) => {
        const k = await tx.keyHold(binding, key);
        const final = k === undefined ? undefined : finalFate(k.state);
        if (k === undefined || final === undefined || final === reported) {
          return undefined;
        }
        const e = await tx.exception(k.holdId, RAIL_CONTRADICTION, journalValue({ binding, key, final, reported, at }) as JsonValue);
        if (e === undefined) {
          return undefined;
        }
        await (journal.within?.(tx) ?? journal).emit(
          RAIL_CONTRADICTION,
          journalValue({ binding, key, holdId: k.holdId, final, reported, at }) as JsonValue,
        );
        opened = { binding, key, holdId: k.holdId, final, reported, at, escalation: e.id };
        return e;
      });
      if (opened !== undefined && page !== undefined) {
        await page(opened);
      }
      return escalation;
    },
  };
}
