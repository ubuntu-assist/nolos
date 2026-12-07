// Defer rows in memory (ADR-0044 decision 3), beside an `InMemoryLedger`: the same `07` §3
// contract as `PostgresDeferStore`. Each write registers its undo with the ledger's transaction,
// and journal entries are emitted when the transaction's function returns, so a transaction that
// throws leaves nothing behind.

import { Clock } from "./clock.js";
import { CheckpointData, DurableStore, OutboxEntry, SegmentWriter, StoredInvocation } from "./durable.js";
import { invariant } from "./errors.js";
import { Collection, Hold } from "./hold.js";
import { LeaseLost } from "./invocations.js";
import { JsonValue } from "./jcs.js";
import { Journal } from "./journal.js";
import { Ledger } from "./ledger.js";
import { InMemoryLedger } from "./memory.js";
import type { JournalSink } from "./runtime.js";
import { byScheduling } from "./scheduler.js";
import type { ArmName, CallbackEvent, DeferRow, DeferStore, DeferView, NewDefer, StoredCallback } from "./scheduler.js";

interface Row {
  readonly id: string;
  readonly deferId: string;
  readonly probe: NewDefer["probe"];
  readonly captured: readonly unknown[];
  readonly everyMs: number;
  readonly untilAt: number;
  nextRunAt: number;
  state: DeferView["state"];
  arm: ArmName | null;
  segmentIndex: number;
  refused: boolean;
  interrupted: boolean;
  stopped: boolean;
  leaseOwner?: string;
  leaseUntil?: number;
  version: number;
  irHash?: string;
  checkpoint?: CheckpointData;
  holds: Map<string, { hold: Hold | Collection; released: boolean }>;
  outbox: (OutboxEntry & { sent: boolean })[];
}

const isHeld = (v: unknown): v is Hold | Collection =>
  typeof v === "object" && v !== null && ((v as Hold).kind === "hold" || (v as Collection).kind === "collection");

/** Sets `r[k] = v` and returns how to undo it. */
function set<K extends keyof Row>(r: Row, k: K, v: Row[K]): () => void {
  const had = k in r;
  const before = r[k];
  if (v === undefined) {
    delete r[k];
  } else {
    r[k] = v;
  }
  return () => {
    if (had) {
      r[k] = before;
    } else {
      delete r[k];
    }
  };
}

/** The `DeferStore` beside an `InMemoryLedger`. */
export class InMemoryDeferStore implements DeferStore {
  private readonly rows = new Map<string, Row>();
  private n = 0;
  /** Recorded callbacks (ADR-0068), by their dedupe key. */
  private readonly callbacks = new Map<string, StoredCallback & { acted: boolean }>();
  private callbackN = 0;

  constructor(
    private readonly ledger: InMemoryLedger,
    private readonly journal: Journal,
  ) {}

  /** Runs `fn` in one ledger transaction, its journal entries emitted at its end. */
  private async tx<T>(fn: (tx: InMemoryLedger, journal: JournalSink, undo: (u: () => void) => void) => Promise<T>): Promise<T> {
    return this.ledger.transaction(async (l) => {
      const tx = l as InMemoryLedger;
      const emitted: [string, JsonValue][] = [];
      const journal: JournalSink = {
        emit: (kind, payload) => {
          emitted.push([kind, payload]);
          return undefined;
        },
      };
      const out = await fn(tx, journal, (u) => tx.onRollback(u));
      for (const [kind, payload] of emitted) {
        this.journal.emit(kind, payload);
      }
      return out;
    });
  }

  private row(id: string): Row {
    const r = this.rows.get(id);
    invariant(r !== undefined, `no defer ${id}`);
    return r;
  }

  private leased(r: Row): DeferRow {
    return Object.freeze({
      id: r.id,
      deferId: r.deferId,
      probe: r.probe,
      captured: r.captured,
      everyMs: r.everyMs,
      untilAt: r.untilAt,
      version: r.version,
      state: r.state,
      ...(r.arm === null ? {} : { arm: r.arm }),
    });
  }

  async insert(ledger: Ledger, row: NewDefer): Promise<string> {
    invariant(ledger instanceof InMemoryLedger, "an in-memory scheduler needs an InMemoryLedger transaction");
    this.n += 1;
    const id = `d${this.n}`;
    this.rows.set(id, {
      id,
      deferId: row.deferId,
      probe: row.probe,
      captured: row.captured,
      everyMs: row.everyMs,
      untilAt: row.untilAt,
      // D15: a callback that came before the row exists makes it due at once.
      nextRunAt: this.hasCallback(row.probe.binding, row.probe.key) ? Math.min(row.now, row.nextRunAt) : row.nextRunAt,
      state: "scheduled",
      arm: null,
      segmentIndex: 0,
      refused: false,
      interrupted: false,
      stopped: false,
      version: 0,
      holds: new Map(),
      outbox: [],
    });
    // Scheduled in a segment's transaction: a rollback unschedules it.
    ledger.onRollback(() => this.rows.delete(id));
    return id;
  }

  async lease(owner: string, now: number, leaseUntil: number, limit: number): Promise<DeferRow[]> {
    const due = [...this.rows.values()]
      .filter(
        (r) =>
          // Due at its next run or at `until`, whichever comes first (ADR-0046's note).
          (r.state === "scheduled" &&
            (r.nextRunAt <= now || r.untilAt <= now) &&
            (r.leaseUntil === undefined || r.leaseUntil < now)) ||
          ((r.state === "running" || r.state === "done") && r.leaseUntil !== undefined && r.leaseUntil < now),
      )
      .sort((a, b) => a.nextRunAt - b.nextRunAt || byScheduling(a, b))
      .slice(0, limit);
    for (const r of due) {
      r.leaseOwner = owner;
      r.leaseUntil = leaseUntil;
      r.version += 1;
    }
    return due.map((r) => this.leased(r)).sort(byScheduling);
  }

  async release(id: string, owner: string): Promise<boolean> {
    const r = this.row(id);
    if (r.state !== "done" || r.leaseOwner !== owner) {
      return false;
    }
    delete r.leaseOwner;
    delete r.leaseUntil;
    r.version += 1;
    return true;
  }

  async reschedule(row: DeferRow, owner: string, nextRunAt: number): Promise<boolean> {
    const r = this.row(row.id);
    if (r.version !== row.version || r.leaseOwner !== owner) {
      return false;
    }
    r.nextRunAt = nextRunAt;
    delete r.leaseOwner;
    delete r.leaseUntil;
    r.version += 1;
    return true;
  }

  async locked<T>(
    row: DeferRow,
    owner: string,
    fn: (tx: Ledger, journal: JournalSink, refuse: (arm: ArmName) => Promise<void>) => Promise<T>,
  ): Promise<T | undefined> {
    return this.tx(async (tx, journal, undo) => {
      const r = this.row(row.id);
      if (r.version !== row.version || r.leaseOwner !== owner) {
        return undefined;
      }
      return fn(tx, journal, async (arm) => {
        undo(set(r, "state", "done"));
        undo(set(r, "arm", arm));
        undo(set(r, "refused", true));
        undo(set(r, "leaseOwner", undefined));
        undo(set(r, "leaseUntil", undefined));
        undo(set(r, "version", r.version + 1));
      });
    });
  }

  run(row: DeferRow, owner: string, arm: ArmName, leaseMs: number, clock: Clock): DurableStore {
    return new ArmRun(this, this.row(row.id), row.version, owner, arm, leaseMs, clock);
  }

  /** For `ArmRun`: one transaction with undo. */
  transaction<T>(fn: (tx: InMemoryLedger, journal: JournalSink, undo: (u: () => void) => void) => Promise<T>): Promise<T> {
    return this.tx(fn);
  }

  async get(id: string): Promise<DeferView> {
    const r = this.row(id);
    return Object.freeze({
      state: r.state,
      arm: r.arm,
      segmentIndex: r.segmentIndex,
      nextRunAt: r.nextRunAt,
      untilAt: r.untilAt,
      refused: r.refused,
      interrupted: r.interrupted,
      stopped: r.stopped,
    });
  }

  private hasCallback(binding: string, key: string): boolean {
    return [...this.callbacks.values()].some((c) => c.binding === binding && c.key === key);
  }

  async recordCallback(e: CallbackEvent, now: number): Promise<"new" | "repeat"> {
    return this.tx(async (_tx, _journal, undo) => {
      const k = JSON.stringify([e.binding, e.key, e.status, e.reference, e.bodyHash]);
      if (this.callbacks.has(k)) return "repeat";
      this.callbackN += 1;
      this.callbacks.set(k, { ...e, id: `cb${this.callbackN}`, receivedAt: now, acted: false });
      undo(() => this.callbacks.delete(k));
      // D12: the rows of its key that no worker holds are due now.
      for (const r of this.rows.values()) {
        const held = r.leaseUntil !== undefined && r.leaseUntil >= now;
        if (r.state === "scheduled" && !held && r.probe.binding === e.binding && r.probe.key === e.key && r.nextRunAt > now) {
          undo(set(r, "nextRunAt", now));
        }
      }
      return "new";
    });
  }

  async unactedCallbacks(): Promise<StoredCallback[]> {
    return [...this.callbacks.values()]
      .filter((c) => !c.acted)
      .map(({ acted: _, ...c }) => c)
      .sort((a, b) => Number(a.id.slice(2)) - Number(b.id.slice(2)));
  }

  async markCallbackActed(id: string): Promise<void> {
    await this.tx(async (_tx, _journal, undo) => {
      for (const c of this.callbacks.values()) {
        if (c.id === id && !c.acted) {
          c.acted = true;
          undo(() => (c.acted = false));
        }
      }
    });
  }
}

/** One arm run over its row: the dispatcher's `DurableStore` (ADR-0044 decision 2). */
class ArmRun implements DurableStore {
  readonly owner = "defer" as const;

  constructor(
    private readonly store: InMemoryDeferStore,
    private readonly r: Row,
    /** The row's version this run last wrote or leased. */
    private version: number,
    private readonly worker: string,
    private readonly arm: ArmName,
    private readonly leaseMs: number,
    private readonly clock: Clock,
  ) {}

  /** The lease is still this run's; then the next write bumps the version. */
  private hold(undo: (u: () => void) => void): void {
    if (this.r.version !== this.version || this.r.leaseOwner !== this.worker) {
      throw new LeaseLost(this.r.id);
    }
    const mine = this.version;
    undo(set(this.r, "version", this.r.version + 1));
    this.version += 1;
    undo(() => {
      this.version = mine;
    });
  }

  async segment<T>(fn: (tx: Ledger, w: SegmentWriter, journal: JournalSink) => Promise<T>): Promise<T> {
    return this.store.transaction(async (tx, journal, undo) => {
      const r = this.r;
      const w: SegmentWriter = {
        begin: async (_id, info) => {
          // ADR-0025 H3: the arm's first segment commits with the row's move to `running`.
          this.hold(undo);
          undo(set(r, "state", "running"));
          undo(set(r, "arm", this.arm));
          undo(set(r, "irHash", info.irHash));
          undo(set(r, "segmentIndex", 1));
          undo(set(r, "leaseUntil", this.clock.now() + this.leaseMs));
          return true;
        },
        claim: async () => {
          this.hold(undo);
          undo(set(r, "leaseUntil", this.clock.now() + this.leaseMs));
        },
        checkpoint: async (_id, cp) => {
          undo(set(r, "checkpoint", cp));
          undo(set(r, "segmentIndex", cp.count));
        },
        finish: async (_id, state) => {
          // The segments the arm committed, this last one included.
          undo(set(r, "segmentIndex", (r.checkpoint?.count ?? 0) + 1));
          undo(set(r, "state", "done"));
          // ADR-0048: a failed split stopped the arm.
          if (state === "aborted") {
            undo(set(r, "stopped", true));
          }
          undo(set(r, "checkpoint", undefined));
          // The lease stays until the outbox is sent (`release`): a crash before that leaves it
          // to lapse, and another worker sends what is left.
        },
        track: async (_id, h) => {
          if (!r.holds.has(h.id)) {
            r.holds.set(h.id, { hold: h, released: false });
            undo(() => r.holds.delete(h.id));
          }
        },
        release: async (_id, ids) => {
          for (const id of ids) {
            const t = r.holds.get(id);
            if (t !== undefined && !t.released) {
              t.released = true;
              undo(() => {
                t.released = false;
              });
            }
          }
        },
        sms: async (_id, entry) => {
          const e = { ...entry, sent: false };
          r.outbox.push(e);
          undo(() => r.outbox.splice(r.outbox.indexOf(e), 1));
        },
      };
      return fn(tx, w, journal);
    });
  }

  async load(): Promise<StoredInvocation | undefined> {
    const r = this.r;
    return Object.freeze({
      flow: `${r.deferId}$${this.arm}`,
      argsHash: "",
      irHash: r.irHash ?? "",
      state: r.state === "done" ? "done" : "running",
      ...(r.leaseOwner === undefined ? {} : { leaseOwner: r.leaseOwner }),
      ...(r.leaseUntil === undefined ? {} : { leaseUntil: r.leaseUntil }),
      ...(r.checkpoint === undefined ? {} : { checkpoint: r.checkpoint }),
    });
  }

  async takeOver(): Promise<boolean> {
    return false;
  }

  async abandon(): Promise<boolean> {
    // ADR-0044 decision 2: the arm fallback ends the row `done`, `interrupted`.
    return this.store.transaction(async (_tx, _journal, undo) => {
      if (this.r.version !== this.version || this.r.leaseOwner !== this.worker) {
        return false;
      }
      this.hold(undo);
      undo(set(this.r, "state", "done"));
      undo(set(this.r, "interrupted", true));
      undo(set(this.r, "checkpoint", undefined));
      undo(set(this.r, "leaseOwner", undefined));
      undo(set(this.r, "leaseUntil", undefined));
      return true;
    });
  }

  async holds(): Promise<(Hold | Collection)[]> {
    const made = [...this.r.holds.values()].filter((h) => !h.released).map((h) => h.hold);
    return [...this.r.captured.filter(isHeld), ...made.filter((h) => !this.r.captured.some((c) => isHeld(c) && c.id === h.id))];
  }

  async unsent(): Promise<OutboxEntry[]> {
    return this.r.outbox.filter((e) => !e.sent).map(({ n, i, to, text }) => ({ n, i, to, text }));
  }

  async markSent(_id: string, n: number, i: number): Promise<void> {
    const e = this.r.outbox.find((x) => x.n === n && x.i === i);
    if (e !== undefined) {
      e.sent = true;
    }
  }

}
