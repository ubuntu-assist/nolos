// Where durable runs are recorded (ADR-0040, ADR-0043): invocations, the last checkpoint of each,
// the holds a run made, and the notification outbox. Every write happens inside the ledger
// transaction of a segment, so a segment commits all of it, or none.

import { Collection, Hold } from "./hold.js";
import { JsonValue } from "./jcs.js";
import { Journal } from "./journal.js";
import { Ledger } from "./ledger.js";
import { LeaseLost } from "./invocations.js";
import { InMemoryLedger } from "./memory.js";
import { JournalSink } from "./runtime.js";

/** One frame of a suspended run: a durable function, the segment it resumes at, its live values. */
export interface StoredFrame {
  readonly fn: string;
  /** The IR hash of the code that wrote it (ADR-0043 decision 5). */
  readonly hash: string;
  readonly next: number;
  readonly live: JsonValue;
}

/** The last checkpoint of a run: its frames, and the step it was waiting on. */
export interface CheckpointData {
  /** How many segments the run has committed: an outbox entry's segment number. */
  readonly count: number;
  readonly frames: readonly StoredFrame[];
  /** The pending step (`rail`, `status`, `quote`, `call`) or a callee's `value`, encoded. */
  readonly step: JsonValue;
}

/** An invocation as stored. */
export interface StoredInvocation {
  readonly flow: string;
  readonly argsHash: string;
  readonly irHash: string;
  readonly state: "running" | "done" | "aborted";
  /** The JCS-canonical JSON of its `InvocationResult`, once finished. */
  readonly result?: string;
  readonly leaseOwner?: string;
  readonly leaseUntil?: number;
  readonly checkpoint?: CheckpointData;
}

/** An SMS in the outbox. */
export interface OutboxEntry {
  /** The segment number and the index in it: with the invocation, the send's idempotency key. */
  readonly n: number;
  readonly i: number;
  readonly to: string;
  readonly text: string;
  /** The id the notifier dedupes on, when not `<owner>:<id>:<n>:<i>` (ADR-0052). */
  readonly id?: string;
}

/** Writes of one segment, inside its transaction. */
export interface SegmentWriter {
  /** The first segment of an invocation records it; false if it exists already. */
  begin(
    id: string,
    row: { readonly flow: string; readonly argsHash: string; readonly irHash: string; readonly owner: string; readonly leaseUntil: number; readonly now: number },
  ): Promise<boolean>;
  /** Every later segment keeps `owner`'s lease, or throws `LeaseLost`. */
  claim(id: string, owner: string, leaseUntil: number): Promise<void>;
  /** The run's last checkpoint, replacing the one before. */
  checkpoint(id: string, cp: CheckpointData): Promise<void>;
  /** The run's result; its checkpoint goes. */
  finish(id: string, state: "done" | "aborted", result: string, now: number): Promise<void>;
  /** A hold or collection the run made. */
  track(id: string, hold: Hold | Collection): Promise<void>;
  /** A scheduled `defer` took these over. */
  release(id: string, holdIds: readonly string[]): Promise<void>;
  /** An SMS to send once the segment commits. */
  sms(id: string, entry: OutboxEntry): Promise<void>;
}

/** A store of durable runs. */
export interface DurableStore {
  /** Whose runs: invocations, or one defer row's arm (ADR-0044 decision 4's id prefix). */
  readonly owner: "inv" | "defer";
  /** Runs `fn` as one segment: its ledger work, journal entries and writes commit together. */
  segment<T>(fn: (tx: Ledger, w: SegmentWriter, journal: JournalSink) => Promise<T>): Promise<T>;
  /** The invocation, if any. */
  load(id: string): Promise<StoredInvocation | undefined>;
  /** Takes over a running invocation whose lease ended by `now`; false if it did not. */
  takeOver(id: string, owner: string, now: number, leaseUntil: number): Promise<boolean>;
  /** Records a result for a run that cannot resume (ADR-0043 decision 5), if `owner` holds it. */
  abandon(id: string, owner: string, result: string, now: number): Promise<boolean>;
  /** The holds and collections the run made and still owns. */
  holds(id: string): Promise<(Hold | Collection)[]>;
  /** Outbox entries not sent yet, in order. */
  unsent(id: string): Promise<OutboxEntry[]>;
  /** An outbox entry was sent. */
  markSent(id: string, n: number, i: number): Promise<void>;
}

// --- in memory -----------------------------------------------------------------------------------

interface Row {
  flow: string;
  argsHash: string;
  irHash: string;
  state: StoredInvocation["state"];
  result?: string;
  leaseOwner?: string;
  leaseUntil?: number;
  checkpoint?: CheckpointData;
  holds: Map<string, { hold: Hold | Collection; released: boolean }>;
  outbox: (OutboxEntry & { sent: boolean })[];
}

/**
 * Durable runs in memory, beside an `InMemoryLedger`: each write registers its undo with the
 * ledger's transaction, and journal entries are emitted when the segment's function returns, so
 * a segment that throws leaves nothing behind.
 */
export class InMemoryDurable implements DurableStore {
  readonly owner = "inv" as const;
  private readonly rows = new Map<string, Row>();

  constructor(
    private readonly ledger: InMemoryLedger,
    private readonly journal: Journal,
  ) {}

  private view(r: Row): StoredInvocation {
    return Object.freeze({
      flow: r.flow,
      argsHash: r.argsHash,
      irHash: r.irHash,
      state: r.state,
      ...(r.result === undefined ? {} : { result: r.result }),
      ...(r.leaseOwner === undefined ? {} : { leaseOwner: r.leaseOwner }),
      ...(r.leaseUntil === undefined ? {} : { leaseUntil: r.leaseUntil }),
      ...(r.checkpoint === undefined ? {} : { checkpoint: r.checkpoint }),
    });
  }

  async segment<T>(fn: (tx: Ledger, w: SegmentWriter, journal: JournalSink) => Promise<T>): Promise<T> {
    return this.ledger.transaction(async (tx) => {
      const ledger = tx as InMemoryLedger;
      const emitted: [string, JsonValue][] = [];
      const undoable = (undo: () => void) => ledger.onRollback(undo);
      const rows = this.rows;
      const w: SegmentWriter = {
        async begin(id, row) {
          if (rows.has(id)) {
            return false;
          }
          rows.set(id, {
            flow: row.flow,
            argsHash: row.argsHash,
            irHash: row.irHash,
            state: "running",
            leaseOwner: row.owner,
            leaseUntil: row.leaseUntil,
            holds: new Map(),
            outbox: [],
          });
          undoable(() => rows.delete(id));
          return true;
        },
        async claim(id, owner, leaseUntil) {
          const r = rows.get(id);
          if (r === undefined || r.state !== "running" || r.leaseOwner !== owner) {
            throw new LeaseLost(id);
          }
          const before = r.leaseUntil;
          r.leaseUntil = leaseUntil;
          undoable(() => {
            if (before === undefined) delete r.leaseUntil;
            else r.leaseUntil = before;
          });
        },
        async checkpoint(id, cp) {
          const r = rows.get(id);
          if (r === undefined) {
            return;
          }
          const before = r.checkpoint;
          r.checkpoint = cp;
          undoable(() => {
            if (before === undefined) delete r.checkpoint;
            else r.checkpoint = before;
          });
        },
        async finish(id, state, result) {
          const r = rows.get(id);
          if (r === undefined) {
            return;
          }
          const before = { state: r.state, result: r.result, checkpoint: r.checkpoint, owner: r.leaseOwner, until: r.leaseUntil };
          r.state = state;
          r.result = result;
          delete r.checkpoint;
          delete r.leaseOwner;
          delete r.leaseUntil;
          undoable(() => {
            r.state = before.state;
            if (before.result === undefined) delete r.result;
            else r.result = before.result;
            if (before.checkpoint !== undefined) r.checkpoint = before.checkpoint;
            if (before.owner !== undefined) r.leaseOwner = before.owner;
            if (before.until !== undefined) r.leaseUntil = before.until;
          });
        },
        async track(id, hold) {
          const r = rows.get(id);
          if (r !== undefined && !r.holds.has(hold.id)) {
            r.holds.set(hold.id, { hold, released: false });
            undoable(() => r.holds.delete(hold.id));
          }
        },
        async release(id, holdIds) {
          const r = rows.get(id);
          for (const h of holdIds) {
            const t = r?.holds.get(h);
            if (t !== undefined && !t.released) {
              t.released = true;
              undoable(() => {
                t.released = false;
              });
            }
          }
        },
        async sms(id, entry) {
          const r = rows.get(id);
          if (r !== undefined) {
            const e = { ...entry, sent: false };
            r.outbox.push(e);
            undoable(() => r.outbox.splice(r.outbox.indexOf(e), 1));
          }
        },
      };
      const journal: JournalSink = {
        emit: (kind, payload) => {
          emitted.push([kind, payload]);
          return undefined;
        },
      };
      const out = await fn(tx, w, journal);
      // Still inside the transaction, so no other segment runs in between.
      for (const [kind, payload] of emitted) {
        this.journal.emit(kind, payload);
      }
      return out;
    });
  }

  async load(id: string): Promise<StoredInvocation | undefined> {
    const r = this.rows.get(id);
    return r === undefined ? undefined : this.view(r);
  }

  async takeOver(id: string, owner: string, now: number, leaseUntil: number): Promise<boolean> {
    const r = this.rows.get(id);
    if (r === undefined || r.state !== "running" || (r.leaseUntil ?? 0) > now) {
      return false;
    }
    r.leaseOwner = owner;
    r.leaseUntil = leaseUntil;
    return true;
  }

  async abandon(id: string, owner: string, result: string): Promise<boolean> {
    const r = this.rows.get(id);
    if (r === undefined || r.state !== "running" || r.leaseOwner !== owner) {
      return false;
    }
    r.state = "aborted";
    r.result = result;
    delete r.checkpoint;
    delete r.leaseOwner;
    delete r.leaseUntil;
    return true;
  }

  async holds(id: string): Promise<(Hold | Collection)[]> {
    const r = this.rows.get(id);
    return r === undefined ? [] : [...r.holds.values()].filter((t) => !t.released).map((t) => t.hold);
  }

  async unsent(id: string): Promise<OutboxEntry[]> {
    const r = this.rows.get(id);
    return r === undefined
      ? []
      : r.outbox.filter((e) => !e.sent).map(({ n, i, to, text, id: send }) => ({ n, i, to, text, ...(send === undefined ? {} : { id: send }) }));
  }

  async markSent(id: string, n: number, i: number): Promise<void> {
    const e = this.rows.get(id)?.outbox.find((x) => x.n === n && x.i === i);
    if (e !== undefined) {
      e.sent = true;
    }
  }
}
