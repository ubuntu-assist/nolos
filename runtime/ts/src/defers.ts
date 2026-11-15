import { Clock, systemClock } from "./clock.js";
import { invariant } from "./errors.js";
import { Ledger } from "./ledger.js";
import { InMemoryLedger } from "./memory.js";
import { Defers, StoredProbe } from "./runtime.js";

/** One scheduled defer, in memory. */
export interface DeferRecord {
  readonly id: string;
  readonly deferId: string;
  readonly probe: StoredProbe;
  readonly captured: readonly unknown[];
  readonly everyMs: number;
  readonly until: number;
  readonly sentAt?: number;
  readonly retentionMs?: number;
  nextRunAt: number;
  state: "scheduled" | "done";
}

/**
 * `Defers` in memory, for tests and the simulator. It records what generated code schedules;
 * `DeferScheduler` runs them durably on Postgres (`07` §3).
 */
export class InMemoryDefers implements Defers {
  readonly records: DeferRecord[] = [];

  constructor(private readonly clock: Clock = systemClock) {}

  async schedule(
    ledger: Ledger,
    req: { deferId: string; probe: StoredProbe; captured: readonly unknown[]; everyMs: number; until: number; sentAt?: number; retentionMs?: number },
  ): Promise<string> {
    invariant(Number.isSafeInteger(req.everyMs) && req.everyMs > 0, "`every` is a positive duration");
    const id = `d${this.records.length + 1}`;
    const record: DeferRecord = { id, ...req, nextRunAt: this.clock.now() + req.everyMs, state: "scheduled" };
    this.records.push(record);
    // Scheduled in a segment's transaction: a rollback unschedules it (ADR-0043).
    if (ledger instanceof InMemoryLedger) {
      ledger.onRollback(() => {
        const i = this.records.indexOf(record);
        if (i >= 0) {
          this.records.splice(i, 1);
        }
      });
    }
    return id;
  }
}
