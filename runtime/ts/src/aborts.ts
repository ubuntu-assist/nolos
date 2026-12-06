// A1′ enforced (ADR-0064, P1.2): where `HttpRail` keeps the time a rail with
// `aborts_final = false` first reported a failure under a key. The time is durable (on the key's
// write-ahead record) and written once, so a restart does not restart the clock.

import { Clock } from "./clock.js";
import { JsonValue } from "./jcs.js";
import { journalValue } from "./journal-value.js";
import { Ledger } from "./ledger.js";
import type { JournalSink } from "./runtime.js";

/** The first failure report of each key, for `HttpRail` (ADR-0064). */
export interface AbortLog {
  /**
   * `binding` reported a failure under `key`, now. Returns when the first report was (this one,
   * if none was recorded before) and now.
   */
  reported(binding: string, key: string): Promise<{ readonly firstAt: number; readonly now: number }>;
}

/**
 * The abort log on `ledger`: the first report is recorded on the key's write-ahead record and
 * journaled as `abort_reported { binding, key, holdId, at }`, in one transaction (D5). A key no
 * write-ahead bound has nothing to record on: its report counts from now, every time, so it
 * never becomes final early.
 */
export function ledgerAborts(ledger: Ledger, journal: JournalSink, clock: Clock): AbortLog {
  return {
    async reported(binding, key) {
      const now = clock.now();
      let firstAt = now;
      await ledger.transaction(async (tx) => {
        const r = await tx.abortReported(binding, key, now);
        if (r === undefined) {
          return;
        }
        firstAt = r.firstAt;
        if (r.recorded) {
          await (journal.within?.(tx) ?? journal).emit(
            "abort_reported",
            journalValue({ binding, key, holdId: r.holdId, at: now }) as JsonValue,
          );
        }
      });
      return { firstAt, now };
    },
  };
}
