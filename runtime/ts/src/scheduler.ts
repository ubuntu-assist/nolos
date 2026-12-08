// The defer scheduler (`07` §3, ADR-0035, ADR-0044): one core over a `DeferStore`, so the same
// contract runs in memory and on Postgres.
//
// A worker leases due rows, asks the probe's binding outside any transaction, and runs the arm
// the answer chooses through the dispatcher (ADR-0043), over the row: the arm's first segment
// commits with the row's move to `running` (or `done`), each later segment keeps the lease and
// writes the row's checkpoint, and network steps happen between them. A `running` row whose lease
// lapsed is leased again and resumed from its checkpoint, a pending request by lookup only.

import { Amount } from "./amount.js";
import { Clock } from "./clock.js";
import { DurableStore } from "./durable.js";
import { invariant } from "./errors.js";
import { Abort, Reason, Receipt } from "./evidence.js";
import { Collection, Hold } from "./hold.js";
import { issueHoldProbe, issueProbe } from "./internal.js";
import { JsonValue } from "./jcs.js";
import { journalValue } from "./journal-value.js";
import { Ledger } from "./ledger.js";
import { Aborted, Committed } from "./outcome.js";
import type { Defers, JournalSink, RailClient, Runtime, StoredProbe } from "./runtime.js";
import { mismatch } from "./segments.js";
import type { ArmEnd, SegmentTable } from "./segments.js";
import { sendPages } from "./contradictions.js";
import type { Pager } from "./contradictions.js";

/** What a status request found. */
export type Status =
  | Committed<Receipt | JsonValue>
  | Aborted<Abort | Reason>
  | { readonly tag: "Unknown"; readonly amountMismatch?: true };

/** Asks a rail binding about a probe: a network wait, outside any transaction (`07` §3). */
export interface StatusSource {
  status(probe: StoredProbe): Promise<Status>;
}

/** The three arms of a `defer reconcile`. */
/**
 * The order rows were scheduled in, which is the order of their ids: `d<n>` with `n` from one
 * counter. Not the ids' string order, where `d10` comes before `d2`.
 */
export function byScheduling(a: { readonly id: string }, b: { readonly id: string }): number {
  return a.id.length - b.id.length || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0);
}

export type ArmName = "committed" | "aborted" | "timeout";

/** A row a worker leased. */
export interface DeferRow {
  readonly id: string;
  readonly deferId: string;
  readonly probe: StoredProbe;
  /** What the defer captured, decoded: holds and collections, and Copy values. */
  readonly captured: readonly unknown[];
  readonly everyMs: number;
  readonly untilAt: number;
  /** The row's version once leased: every later write requires it. */
  readonly version: number;
  /**
   * `running`: an arm committed its first segment and is resumed from its checkpoint. `done`:
   * its last segment committed, but the worker died before sending its outbox (ADR-0044).
   */
  readonly state: "scheduled" | "running" | "done";
  readonly arm?: ArmName;
}

/** A row as stored, for tests and operators. */
export interface DeferView {
  readonly state: "scheduled" | "running" | "done";
  readonly arm: ArmName | null;
  readonly segmentIndex: number;
  readonly nextRunAt: number;
  readonly untilAt: number;
  readonly refused: boolean;
  readonly interrupted: boolean;
  /** A failed split stopped its arm (ADR-0048). */
  readonly stopped: boolean;
}

/** A row to insert (step 1). */
export interface NewDefer {
  readonly deferId: string;
  readonly probe: StoredProbe;
  readonly captured: readonly unknown[];
  readonly everyMs: number;
  readonly nextRunAt: number;
  readonly untilAt: number;
  readonly now: number;
}

/** A callback the handler accepted, as recorded (ADR-0068 decision 5a). */
export interface CallbackEvent {
  readonly binding: string;
  readonly key: string;
  /** The rail's state as it sent it, and the fate `map_state` reads it as. */
  readonly status: string;
  readonly fate: "Committed" | "Aborted" | "Unknown";
  /** The rail's reference, `""` if the callback has none. */
  readonly reference: string;
  /** The amount as the rail wrote it, in major units, if the callback has one. */
  readonly amount?: string;
  /** sha256 of the body, hex. */
  readonly bodyHash: string;
  /** Whether its scheme authenticated it (not `none` or `undecided`): D12's deposit rule. */
  readonly authenticated: boolean;
}

/** A recorded callback, with its id and when it was received. */
export interface StoredCallback extends CallbackEvent {
  readonly id: string;
  readonly receivedAt: number;
}

/** Where defer rows live: `InMemoryDeferStore` or `PostgresDeferStore`. */
export interface DeferStore {
  /**
   * Records callback `e` (ADR-0062 D13): `"repeat"` if the same one is recorded already, which
   * changes nothing. A new one makes every scheduled row of its binding and key that no worker
   * holds due at `now`, in the same transaction (D12).
   */
  recordCallback(e: CallbackEvent, now: number): Promise<"new" | "repeat">;
  /** The recorded callbacks not acted on yet, oldest first. */
  unactedCallbacks(): Promise<StoredCallback[]>;
  /** Callback `id` was acted on (ADR-0068 decision 5b). */
  markCallbackActed(id: string): Promise<void>;
  /**
   * Step 1: inserts a `scheduled` row in `ledger`'s transaction. A row whose binding and key
   * already have a recorded callback is due at once, at `row.now` (ADR-0062 D15).
   */
  insert(ledger: Ledger, row: NewDefer): Promise<string>;
  /**
   * Step 2: leases up to `limit` rows: due `scheduled` ones, and `running` or `done` ones whose
   * lease lapsed. Each lease bumps the row's version. No two workers lease the same row. The
   * rows come in the order they were scheduled ({@link byScheduling}), the order a pass runs
   * them in: the journal records it.
   */
  lease(owner: string, now: number, leaseUntil: number, limit: number): Promise<DeferRow[]>;
  /** A `done` row's lease ends, once its outbox is sent; false if `owner` no longer holds it. */
  release(id: string, owner: string): Promise<boolean>;
  /** Releases the lease and reschedules at `nextRunAt`; false if the lease was lost. */
  reschedule(row: DeferRow, owner: string, nextRunAt: number): Promise<boolean>;
  /**
   * Runs `fn` in one transaction if `owner` still holds `row` at its version, else returns
   * `undefined`. `refuse` ends the row `done` and `refused` (ADR-0040).
   */
  locked<T>(
    row: DeferRow,
    owner: string,
    fn: (tx: Ledger, journal: JournalSink, refuse: (arm: ArmName) => Promise<void>) => Promise<T>,
  ): Promise<T | undefined>;
  /** The durable store of `row`'s arm run, for the dispatcher (ADR-0044 decision 2). */
  run(row: DeferRow, owner: string, arm: ArmName, leaseMs: number, clock: Clock): DurableStore;
  /** The row as stored. */
  get(id: string): Promise<DeferView>;
}

/** What processing a leased row did. */
export type Processed = "done" | "running" | "rescheduled" | "lost" | "refused" | "interrupted" | "flushed" | "stopped";

/** Options of a {@link DeferScheduler}. */
export interface SchedulerOptions<Rails> {
  readonly store: DeferStore;
  /** The generated `segments` tables: an arm is the durable function `<defer id>$<arm>`. */
  readonly segments: SegmentTable<Rails>;
  /** The runtime arms run on, once it exists (it is created with this scheduler as `defers`). */
  readonly runtime: () => Runtime<Rails>;
  /** Asks a binding about a stored probe; `rt.status` by default, which records A4 evidence. */
  readonly status?: StatusSource;
  /** Who this worker is; leases name it. */
  readonly workerId: string;
  /** How long a lease lasts, 30 s by default. */
  readonly leaseMs?: number;
  /**
   * Where rail contradictions are paged (ADR-0065): each pass first sends the pages a crashed
   * process left in the outbox. The same pager `ledgerReports` uses.
   */
  readonly pager?: Pager;
}

const isHeld = (v: unknown): v is Hold | Collection =>
  typeof v === "object" && v !== null && ((v as Hold).kind === "hold" || (v as Collection).kind === "collection");

/** Runs `defer reconcile` blocks durably, as `07` §3 says (ADR-0035, ADR-0044). */
export class DeferScheduler<Rails = never> implements Defers {
  private readonly leaseMs: number;

  constructor(private readonly o: SchedulerOptions<Rails>) {
    this.leaseMs = o.leaseMs ?? 30_000;
  }

  /** The rows' store: where the runtime records callbacks too (ADR-0068). */
  get store(): DeferStore {
    return this.o.store;
  }

  private get rt(): Runtime<Rails> {
    return this.o.runtime();
  }

  private get clock(): Clock {
    return this.rt.clock;
  }

  private armOf(deferId: string, arm: ArmName): string {
    const name = `${deferId}$${arm}`;
    invariant(this.o.segments[name] !== undefined, `no arms for defer ${deferId}`);
    return name;
  }

  /**
   * Step 1: writes the row in `ledger`'s transaction, the one that leaves the hold `Pending`.
   * `until` is clamped to `sentAt + retentionMs` when both are given, and the clamp journaled in
   * the same transaction (on `journal`, the segment's, when the dispatcher schedules).
   */
  async schedule(
    ledger: Ledger,
    req: {
      readonly deferId: string;
      readonly probe: StoredProbe;
      readonly captured: readonly unknown[];
      readonly everyMs: number;
      readonly until: number;
      readonly sentAt?: number;
      readonly retentionMs?: number;
    },
    journal?: JournalSink,
  ): Promise<string> {
    this.armOf(req.deferId, "committed");
    invariant(Number.isSafeInteger(req.everyMs) && req.everyMs > 0, "`every` is a positive duration");
    let until = req.until;
    if (req.sentAt !== undefined && req.retentionMs !== undefined && req.sentAt + req.retentionMs < until) {
      until = req.sentAt + req.retentionMs;
      const sink = journal ?? this.rt.journal.within?.(ledger) ?? this.rt.journal;
      await sink.emit("until_clamped", { defer: req.deferId, until: req.until, clampedTo: until });
    }
    const now = this.clock.now();
    return this.o.store.insert(ledger, {
      deferId: req.deferId,
      probe: req.probe,
      captured: req.captured,
      everyMs: req.everyMs,
      nextRunAt: now + req.everyMs,
      untilAt: until,
      now,
    });
  }

  /** Step 2: leases up to `limit` rows. */
  async lease(limit = 10): Promise<DeferRow[]> {
    const now = this.clock.now();
    return this.o.store.lease(this.o.workerId, now, now + this.leaseMs, limit);
  }

  /** The default status source: `rt.status` on the probe the row stored. */
  private async ask(p: StoredProbe): Promise<Status> {
    const a = p.amount as { currency: string; minor: string; scale: number } | undefined;
    const probe =
      p.holdId !== undefined && a !== undefined
        ? issueHoldProbe(p.holdId, p.binding, p.key, p.op ?? "", Amount.of(BigInt(a.minor), a.currency, a.scale), p.reference)
        : issueProbe(p.binding, p.key);
    const out = await this.rt.status(probe);
    if (out.tag === "Unknown") {
      return out.amountMismatch === true ? { tag: "Unknown", amountMismatch: true } : { tag: "Unknown" };
    }
    return out as Status;
  }

  /** Steps 3 and 4 for one leased row. */
  async process(row: DeferRow): Promise<Processed> {
    const rt = this.rt;
    if (row.state === "done") {
      // A crash after the arm's last commit: its outbox goes now, under the same ids.
      invariant(row.arm !== undefined, `done defer ${row.id} has no arm`);
      const store = this.o.store.run(row, this.o.workerId, row.arm, this.leaseMs, this.clock);
      for (const e of await store.unsent(row.id)) {
        await rt.notify.sms(e.to as never, e.text, `defer:${row.id}:${e.n}:${e.i}`);
        await store.markSent(row.id, e.n, e.i);
      }
      return (await this.o.store.release(row.id, this.o.workerId)) ? "flushed" : "lost";
    }
    if (row.state === "running") {
      // Step 5: resumed from its checkpoint, never from the start (ADR-0025 H3).
      invariant(row.arm !== undefined, `running defer ${row.id} has no arm`);
      const name = this.armOf(row.deferId, row.arm);
      const store = this.o.store.run(row, this.o.workerId, row.arm, this.leaseMs, this.clock);
      return this.ended(await rt.resumeArm(this.o.segments, store, row.id, name), row.id);
    }
    let arm: ArmName;
    let payload: Receipt | Abort | Reason | JsonValue | undefined;
    if (this.clock.now() >= row.untilAt) {
      arm = "timeout";
    } else {
      const status = await (this.o.status === undefined ? this.ask(row.probe) : this.o.status.status(row.probe));
      if (status.tag === "Unknown") {
        const holdId = row.probe.holdId;
        if (status.amountMismatch === true && holdId !== undefined) {
          // ADR-0047 decision 5, as for a segment's outcome.
          const ok = await this.o.store.locked(row, this.o.workerId, async (tx, journal) => {
            await mismatch(tx, journal, holdId);
            return true;
          });
          if (ok === undefined) {
            return "lost";
          }
        }
        return this.reschedule(row);
      }
      arm = status.tag === "Committed" ? "committed" : "aborted";
      payload = status.value;
    }
    const name = this.armOf(row.deferId, arm);
    const go = await this.o.store.locked(row, this.o.workerId, async (tx, journal, refuse) => {
      if (arm === "timeout") {
        await this.untilBeforeAbortFinal(tx, journal, row);
      }
      // ADR-0040: a hold escalated before its arm ran cannot be posted or voided. The arm does
      // not run; the row ends, once, with the refusal journaled against the escalation.
      const escalated = await this.escalatedCaptures(tx, row.captured);
      if (escalated.length > 0) {
        await journal.emit("defer_refused", {
          defer: row.id,
          deferId: row.deferId,
          arm,
          reason: "hold_already_escalated",
          holds: escalated,
        });
        await refuse(arm);
        return "refused" as const;
      }
      // ADR-0073: on a rail whose deposit evidence is our own lookup, this lookup's `Committed`
      // records the collection's deposit, bound to its key and hold, before the check below.
      if (arm === "committed" && payload instanceof Receipt) {
        await this.depositFromLookup(tx, row, payload);
      }
      // ADR-0044 decision 6: a collection's report against its recorded deposit.
      const mismatch = await this.deposits(tx, journal, row, arm);
      return mismatch === "unknown" ? ("unknown" as const) : ("run" as const);
    });
    if (go === undefined) {
      return "lost";
    }
    if (go === "refused") {
      return "refused";
    }
    if (go === "unknown") {
      return this.reschedule(row);
    }
    const store = this.o.store.run(row, this.o.workerId, arm, this.leaseMs, this.clock);
    const inputs = arm === "timeout" ? row.captured : [...row.captured, payload];
    return this.ended(await rt.runArm(this.o.segments, store, row.id, name, inputs), row.id);
  }

  private async ended(end: ArmEnd, id: string): Promise<Processed> {
    if (end === "lost") {
      return "lost";
    }
    if (end === "interrupted") {
      return "interrupted";
    }
    if (end === "stopped") {
      return (await this.o.store.release(id, this.o.workerId)) ? "stopped" : "lost";
    }
    // The dispatcher sent the outbox after the last commit: the lease can end.
    return (await this.o.store.release(id, this.o.workerId)) ? "done" : "lost";
  }

  /**
   * ADR-0025 H4, ADR-0044 decision 6, for the collection a probe asks about: `Committed` without
   * the whole deposit is `Unknown` (the row is rescheduled); an abort with a deposit, and a
   * timeout without the whole deposit, open an exception and run their arm.
   */
  private async deposits(tx: Ledger, journal: JournalSink, row: DeferRow, arm: ArmName): Promise<"unknown" | "ok"> {
    const holdId = row.probe.holdId;
    const dep = holdId === undefined ? undefined : await tx.collectionDeposit(holdId);
    if (holdId === undefined || dep === undefined) {
      return "ok";
    }
    const full = dep.deposited.equals(dep.expected);
    const cause =
      arm === "committed"
        ? full
          ? undefined
          : dep.deposited.minor === 0n
            ? "committed_without_deposit"
            : "short_deposit"
        : arm === "aborted"
          ? dep.deposited.minor > 0n
            ? "deposit_with_abort"
            : undefined
          : full
            ? undefined
            : "no_deposit_by_until";
    if (cause !== undefined) {
      const detail = journalValue({ expected: dep.expected, deposited: dep.deposited, report: arm }) as JsonValue;
      if ((await tx.exception(holdId, cause, detail)) !== undefined) {
        await journal.emit(
          "deposit_mismatch",
          journalValue({ holdId, cause, expected: dep.expected, deposited: dep.deposited, report: arm }) as JsonValue,
        );
      }
    }
    return arm === "committed" && !full ? "unknown" : "ok";
  }

  /**
   * ADR-0073: records the deposit a `deposit_evidence = lookup` rail's `Committed` lookup stands
   * for: the collection's whole amount, under the rail's reference (or `lookup:<key>` when it
   * gave none), for the row's key, so it attributes to that key's hold only. Once: a deposit is
   * recorded once per reference, and a collection already deposited records nothing.
   */
  private async depositFromLookup(tx: Ledger, row: DeferRow, receipt: Receipt): Promise<void> {
    const { binding, key, holdId } = row.probe;
    const client = (this.rt.rails as Record<string, RailClient | undefined>)[binding];
    if (client?.depositEvidence !== "lookup" || holdId === undefined || receipt.holdId !== holdId) {
      return;
    }
    const dep = await tx.collectionDeposit(holdId);
    if (dep === undefined || dep.deposited.minor !== 0n) {
      return;
    }
    const reference = receipt.reference === "" ? `lookup:${key}` : receipt.reference;
    if (await tx.depositRecorded(binding, reference)) {
      return;
    }
    await tx.recordDeposit(binding, reference, dep.expected, key);
  }

  /**
   * D7 (ADR-0064): a row reaching `Timeout` while its rail's reported failure is not final yet
   * is journaled once, as `until_before_abort_final`, so a pilot can tune its `until`s. Its arm
   * still runs: `Timeout` escalates, which is correct, only slower.
   */
  private async untilBeforeAbortFinal(tx: Ledger, journal: JournalSink, row: DeferRow): Promise<void> {
    const { binding, key } = row.probe;
    const client = (this.rt.rails as Record<string, RailClient | undefined>)[binding];
    const after = client?.finality?.abortFinalAfterMs;
    if (after === undefined) {
      return;
    }
    const first = await tx.firstAbortAt(binding, key);
    if (first !== undefined && row.untilAt < first + after) {
      await journal.emit("until_before_abort_final", {
        defer: row.id,
        deferId: row.deferId,
        binding,
        key,
        until: row.untilAt,
        abortFinalAt: first + after,
      });
    }
  }

  /** The captured holds and collections already `Escalated`, each with its open escalation. */
  private async escalatedCaptures(tx: Ledger, captured: readonly unknown[]): Promise<{ holdId: string; escalation: string | null }[]> {
    const out: { holdId: string; escalation: string | null }[] = [];
    for (const c of captured) {
      if (!isHeld(c) || (await tx.state(c)) !== "Escalated") {
        continue;
      }
      out.push({ holdId: c.id, escalation: (await tx.openEscalation(c.id)) ?? null });
    }
    return out;
  }

  private async reschedule(row: DeferRow): Promise<Processed> {
    const ok = await this.o.store.reschedule(row, this.o.workerId, this.clock.now() + row.everyMs);
    return ok ? "rescheduled" : "lost";
  }

  /** Leases and processes due rows, one at a time. */
  async runDue(limit = 10): Promise<Record<Processed, number>> {
    const counts: Record<Processed, number> = {
      done: 0,
      running: 0,
      rescheduled: 0,
      lost: 0,
      refused: 0,
      interrupted: 0,
      stopped: 0,
      flushed: 0,
    };
    if (this.o.pager !== undefined) {
      await sendPages(this.o.runtime().ledger, this.o.pager);
    }
    // Callbacks a crash left recorded but not acted on (ADR-0068 decision 5b).
    await this.o.runtime().callbacks?.resume();
    for (const row of await this.lease(limit)) {
      counts[await this.process(row)] += 1;
    }
    return counts;
  }

  /** The state of a defer row, for tests and operators. */
  async row(id: string): Promise<DeferView> {
    return this.o.store.get(id);
  }
}
