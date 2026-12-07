// P1.4 (ADR-0062 D16, D17; ADR-0065): a rail report that contradicts the final answer the ledger
// holds for its key. The report may come from a lookup (`HttpRail.status`, a reconciliation or a
// resolution's `final_status`), a callback (P1.3) or the host. It opens one reconciliation
// exception, `rail_contradiction`, journaled and written to the page outbox in the same
// transaction. The page is sent after commit, and an unsent one by `sendPages`, under
// `page:<escalation id>`, which the pager dedupes on: delivered exactly once, like an outbox SMS.
// No money moves: a person resolves it (ADR-0058), with the rail's statement line as evidence.

import { Clock } from "./clock.js";
import type { HoldState } from "./hold.js";
import { canonicalize, JsonValue } from "./jcs.js";
import { journalValue } from "./journal-value.js";
import { Escalation, Ledger, Page } from "./ledger.js";
import type { JournalSink } from "./runtime.js";

/** The fate a rail reports under a key. */
export type ReportedFate = "Committed" | "Aborted";

/** The exception's cause, and the journal entry's kind. */
export const RAIL_CONTRADICTION = "rail_contradiction";

/**
 * Pages the pilot owner (pilot plan §7). It must deduplicate on `id`: after a crash between
 * sending a page and recording it sent, the same page is sent again under the same id.
 */
export interface Pager {
  page(id: string, text: string): Promise<void>;
}

/** A contradiction, as its page says it: a page's `text` is this, as canonical JSON. */
export interface RailContradiction {
  readonly binding: string;
  readonly key: string;
  readonly holdId: string;
  /** The final answer the ledger holds. */
  readonly final: ReportedFate;
  readonly reported: ReportedFate;
  /** When it was recorded, epoch ms. */
  readonly at: number;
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
 * one key and its final state contradicts one fate), the `rail_contradiction` entry, and its page
 * in the outbox. After the commit the outbox is sent through `pager` (`sendPages`).
 */
export function ledgerReports(ledger: Ledger, journal: JournalSink, clock: Clock, pager: Pager): ReportLog {
  return {
    async reported(binding, key, reported) {
      const at = clock.now();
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
        const payload = journalValue({ binding, key, holdId: k.holdId, final, reported, at }) as JsonValue;
        // The page, then the entry last: a journal that cannot join the transaction (in memory)
        // emits only once everything else in it has been written.
        await tx.writePage({ id: pageId(e.id), escalation: e.id, text: canonicalize(payload) });
        await (journal.within?.(tx) ?? journal).emit(RAIL_CONTRADICTION, payload);
        return e;
      });
      if (escalation !== undefined) {
        await sendPages(ledger, pager);
      }
      return escalation;
    },
  };
}

/** The id page `escalation` is sent under. */
export const pageId = (escalation: string): string => `page:${escalation}`;

/**
 * Sends every unsent page, in order, and records each sent (ADR-0065). Run after a commit that
 * wrote one, and by the scheduler on each pass, so a page a crashed process left is sent by the
 * next one. A crash between sending and recording sends it again under the same id.
 */
export async function sendPages(ledger: Ledger, pager: Pager): Promise<number> {
  const unsent: Page[] = await ledger.unsentPages();
  for (const p of unsent) {
    await pager.page(p.id, p.text);
    await ledger.markPageSent(p.id);
  }
  return unsent.length;
}
