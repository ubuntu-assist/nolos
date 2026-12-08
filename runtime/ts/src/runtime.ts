// The runtime generated code calls (`07` §4, ADR-0036).
import type { CallbackReader } from "./http-rail.js";
import { callbackHandler } from "./callbacks.js";
import type { CallbackHandler } from "./callbacks.js";
import type { DeferStore } from "./scheduler.js";
import { createHash, randomUUID } from "node:crypto";

import { Amount, Locale } from "./amount.js";
import { Clock, systemClock } from "./clock.js";
import { invariant, NolosInternalError } from "./errors.js";
import { Abort, HoldProbe, Probe, Reason, Receipt } from "./evidence.js";
import { AccountRef, Collection, Hold } from "./hold.js";
import { DurableStore } from "./durable.js";
import { InvocationResult } from "./invocations.js";
import { ArmEnd, Dispatcher, FinalNote, SegmentTable } from "./segments.js";
import { canonicalize, JsonValue } from "./jcs.js";
import { journalValue } from "./journal-value.js";
import { Ledger } from "./ledger.js";
import { Outcome, Result } from "./outcome.js";
import { Quote } from "./quote.js";
import { Customer, Msisdn } from "./values.js";
import { Directory } from "./directory.js";
import { requireDurable, runSession, SessionEnd, SessionSpec, UssdGateway } from "./session.js";

/** A rail binding, as its adapter exposes it. Generated code declares each operation it calls. */
export interface RailClient {
  /** Asks the binding again about a request (`p.status()`). */
  status(probe: HoldProbe | Probe<unknown>): Promise<Outcome<unknown, unknown, unknown>>;
  /** The adapter's finality and retention (ADR-0025, ADR-0044), when it declares them. */
  readonly finality?: RailFinality;
  /**
   * The operations `status` can ask about. Resolving an escalation whose probe is not stored asks
   * the only one, and refuses when there are several (ADR-0058).
   */
  operations?(): readonly string[];
  /** How its callbacks are checked and read, for an adapter with callbacks (ADR-0068). */
  readonly callbacks?: CallbackReader;
  /**
   * `deposit_evidence = lookup` (ADR-0073): a `Committed` from our own lookup of a collection's
   * key records its deposit, bound to the key and its hold. Absent: deposits come from the rail.
   */
  readonly depositEvidence?: "lookup";
}

/** An adapter's `not_found_final_after` and `idempotency_retention`, in milliseconds. */
export interface RailFinality {
  readonly notFoundFinalAfterMs: number;
  readonly idempotencyRetentionMs: number;
  /**
   * `abort_final_after` of a rail whose failures are not final at once (A1′, ADR-0045): a failure
   * is final this long after the request. Absent: `aborts_final = true`, a failure is final at
   * once. Only resolving an escalation reads it (ADR-0058).
   */
  readonly abortFinalAfterMs?: number;
}

/** What a scheduled defer asks its binding about. */
export interface StoredProbe {
  readonly binding: string;
  readonly key: string;
  readonly holdId?: string;
  /** The operation asked, for a hold-bound probe (ADR-0037). */
  readonly op?: string;
  /** The hold's amount, for a hold-bound probe. */
  readonly amount?: JsonValue;
  /** The rail's reference from an `Unknown` answer, if it gave one (ADR-0038). */
  readonly reference?: string;
}

/** Schedules `defer reconcile` blocks: `DeferScheduler` on Postgres, `InMemoryDefers` in tests. */
export interface Defers {
  schedule(
    ledger: Ledger,
    req: {
      readonly deferId: string;
      readonly probe: StoredProbe;
      readonly captured: readonly unknown[];
      readonly everyMs: number;
      readonly until: number;
      /** The hold's write-ahead (checkpoint) time, for a hold-bound probe (ADR-0044). */
      readonly sentAt?: number;
      /** The adapter's `idempotency_retention`: `until` is clamped to `sentAt` plus it. */
      readonly retentionMs?: number;
    },
    /** The segment's journal, so a clamp is journaled in the transaction that schedules. */
    journal?: JournalSink,
  ): Promise<string>;
}


/** One `checkpoint` of the IR (`05` §2). M3 records it; M4 resumes from it (ADR-0036). */
export interface CheckpointRecord {
  readonly fn: string;
  readonly segment: number;
  readonly live: JsonValue;
  readonly key?: string;
  readonly hold?: string;
  readonly request?: JsonValue;
  readonly at: number;
}

/** Where checkpoints go. */
export interface Checkpoints {
  record(c: CheckpointRecord): void | Promise<void>;
}

/** An FX rate source (`fx::quote`). */
export interface FxSource {
  quote(from: string, to: string, opts: { readonly validMs: number; readonly max: Amount }): Promise<Result<Quote, Reason>>;
}

/** SMS and push notifications. */
export interface Notifier {
  /**
   * Sends an SMS. Generated code's are sent from the outbox after their segment commits, with
   * `id` (invocation, segment, index) for the gateway to deduplicate (ADR-0043).
   */
  sms(to: Msisdn, text: string, id?: string): Promise<void>;
}

/** A journal: `Journal` in memory, `PostgresJournal` on Postgres. */
export interface JournalSink {
  emit(kind: string, payload: JsonValue): unknown;
  /**
   * This journal inside `ledger`'s transaction, when `ledger` is a transaction's handle and the
   * journal can join it (`PostgresJournal`). `rt.withLedger` uses it, so an arm the scheduler runs
   * journals in the arm's own transaction (`07` §3).
   */
  within?(ledger: Ledger): JournalSink | undefined;
}

/** Everything generated code reaches through `rt` (ADR-0036). */
export interface Runtime<Rails = Record<string, RailClient>> {
  readonly ledger: Ledger;
  readonly journal: JournalSink;
  readonly clock: Clock;
  readonly rails: Rails;
  readonly fx: FxSource;
  readonly notify: Notifier;
  readonly defers: Defers;
  readonly checkpoints: Checkpoints;
  /** House accounts by their full name, `module::name`, as `nolos.toml` maps them. */
  readonly accounts: Readonly<Record<string, AccountRef>>;
  /** `Merchant::find` and `customer.verify_pin` (ADR-0052). */
  readonly directory: Directory;
  readonly locale: Locale;
  /** The callback handler (P1.3, ADR-0062 D8, ADR-0068): `rt.callbacks.handle(binding, req)`. */
  readonly callbacks: CallbackHandler;
  /** `p.status()`: asks the binding the probe came from. */
  status(probe: HoldProbe | Probe<unknown>): Promise<Outcome<Receipt | unknown, Abort | Reason, HoldProbe | Probe<unknown>>>;
  /** The same runtime, with `ledger` in place of its ledger: a transaction's handle. */
  withLedger(ledger: Ledger): Runtime<Rails>;
  /**
   * Runs durable function `name` of `table` without an invocation: atomic segments, but nothing
   * to resume from. Generated code's direct entry points call this (ADR-0043).
   */
  run<T>(table: SegmentTable<Rails>, name: string, args: readonly unknown[]): Promise<T>;
  /**
   * For the scheduler (ADR-0044 decision 2): runs arm `name` of `table` from its first segment
   * over defer row `row`'s `store`, with the captured values and the outcome's payload.
   */
  runArm(table: SegmentTable<Rails>, store: DurableStore, row: string, name: string, inputs: readonly unknown[]): Promise<ArmEnd>;
  /** For the scheduler: resumes a running arm from its row's last checkpoint. */
  resumeArm(table: SegmentTable<Rails>, store: DurableStore, row: string, name: string): Promise<ArmEnd>;
  /**
   * Runs flow `flow` as invocation `invocationId`, once: a retry with the same id returns the
   * recorded result, waits for the run in progress, or resumes it from its last checkpoint after
   * a crash (ADR-0025, ADR-0040, ADR-0043). Other arguments under the same id throw
   * `InvocationMismatch`.
   */
  invoke<T = unknown>(
    flow: string,
    args: readonly unknown[],
    opts: { readonly invocationId: string; readonly note?: FinalNote },
  ): Promise<InvocationResult<T>>;
  /**
   * Plays session `name` of the `sessions` tables over `gateway` for `customer` (ADR-0052):
   * each step body an invocation when the runtime has a durable store.
   */
  session(
    name: string,
    gateway: UssdGateway,
    opts: { readonly sessionId: string; readonly customer: Customer },
  ): Promise<SessionEnd>;
}

/** What `createRuntime` takes. */
export interface RuntimeOptions<Rails> {
  readonly ledger: Ledger;
  readonly journal: JournalSink;
  readonly rails: Rails;
  readonly defers: Defers;
  /**
   * Where callbacks are recorded (ADR-0068): the defer rows' store, so a callback wakes its key's
   * row in the same transaction. By default the `DeferScheduler`'s store, when `defers` is one.
   */
  readonly callbackStore?: DeferStore;
  readonly clock?: Clock;
  readonly fx?: FxSource;
  readonly notify?: Notifier;
  readonly checkpoints?: Checkpoints;
  readonly accounts?: Readonly<Record<string, AccountRef>>;
  readonly directory?: Directory;
  /** The generated modules' `sessions` tables, for `rt.session` (ADR-0052). */
  readonly sessions?: Readonly<Record<string, SessionSpec<Rails>>>;
  readonly locale?: Locale;
  /** The durable functions `invoke` can run: the generated modules' `segments` tables. */
  readonly segments?: SegmentTable<Rails>;
  /** Where invocations, checkpoints and the outbox live: `InMemoryDurable` or `PostgresDurable`. */
  readonly durable?: DurableStore;
  /** How long a run's lease lasts without renewal, in milliseconds (default 5 minutes). */
  readonly leaseMs?: number;
  /** How often a duplicate in another process checks a running invocation (default 200 ms). */
  readonly pollMs?: number;
  /** Who runs invocations here, for leases (default a random id per runtime). */
  readonly owner?: string;
}

const missing = (what: string) => () => {
  throw new NolosInternalError(`this runtime has no ${what}`);
};

/** A log of checkpoints in memory. */
export class CheckpointLog implements Checkpoints {
  readonly records: CheckpointRecord[] = [];
  record(c: CheckpointRecord): void {
    this.records.push(c);
  }
}

/**
 * A4 as evidence (ADR-0044 decision 8): a final "not found" is recorded once on the key and
 * journaled as `never_received`, in one transaction. It is what a person refunds with.
 */
async function neverReceived(
  ledger: Ledger,
  journal: JournalSink,
  binding: string,
  key: string,
  at: number,
  finalAfterMs: number,
): Promise<void> {
  await ledger.transaction(async (tx) => {
    const r = await tx.neverReceived(binding, key, at, finalAfterMs);
    if (r !== undefined) {
      await (journal.within?.(tx) ?? journal).emit(
        "never_received",
        journalValue({ binding, key, holdId: r.holdId, writeAheadAt: r.writeAheadAt, at, finalAfterMs }) as JsonValue,
      );
    }
  });
}

/** Builds the runtime generated code runs on (`07` §4). */
export function createRuntime<Rails extends object>(o: RuntimeOptions<Rails>): Runtime<Rails> {
  // A session that moves money is played only with a durable store (ADR-0052).
  if (o.sessions !== undefined && (o.segments === undefined || o.durable === undefined)) {
    requireDurable(o.sessions);
  }
  const owner = o.owner ?? `rt-${randomUUID()}`;
  const notify = o.notify ?? { sms: missing("notifier") };
  // One dispatcher per table, so an in-process duplicate of an invocation joins its run.
  const dispatchers = new Map<SegmentTable<Rails>, Dispatcher<Rails>>();
  const callbacks = callbackHandler({
    rails: o.rails,
    store: o.callbackStore ?? (o.defers as { readonly store?: DeferStore }).store,
    ledger: o.ledger,
    journal: o.journal,
    clock: o.clock ?? systemClock,
  });
  const make = (
    ledger: Ledger,
    defers: Defers = o.defers,
    journal: JournalSink = o.journal,
    notifier: Notifier = notify,
  ): Runtime<Rails> => {
    const dispatcher = (table: SegmentTable<Rails>) => {
      let d = dispatchers.get(table);
      if (d === undefined) {
        d = new Dispatcher<Rails>({
          table,
          ledger: o.ledger,
          journal: o.journal,
          notify,
          defers: o.defers,
          now: () => rt.clock.now(),
          scoped: (l, j, n, df) => make(l, df, j, n),
          rt: base,
          ...(o.durable === undefined ? {} : { store: o.durable }),
          owner,
          leaseMs: o.leaseMs ?? 300_000,
          pollMs: o.pollMs ?? 200,
        });
        dispatchers.set(table, d);
      }
      return d;
    };
    const rt: Runtime<Rails> = {
      ledger,
      journal,
      clock: o.clock ?? systemClock,
      rails: o.rails,
      fx: o.fx ?? { quote: missing("FX source") },
      notify: notifier,
      defers,
      checkpoints: o.checkpoints ?? new CheckpointLog(),
      accounts: o.accounts ?? {},
      directory: o.directory ?? { findMerchant: missing("directory"), verifyPin: missing("directory") },
      locale: o.locale ?? "en",
      callbacks,
      async status(probe) {
        const client = (o.rails as Record<string, RailClient | undefined>)[probe.binding];
        invariant(client !== undefined, `no rail binding \`${probe.binding}\``);
        const out = (await client.status(probe)) as Outcome<Receipt | unknown, Abort | Reason, HoldProbe | Probe<unknown>>;
        if (out.tag === "Unknown" && out.notFound === true && client.finality !== undefined) {
          await neverReceived(o.ledger, o.journal, probe.binding, probe.key, rt.clock.now(), client.finality.notFoundFinalAfterMs);
        }
        // "Not found" stays `Unknown` to the program, always (ADR-0025 H1, ADR-0044 decision 8).
        return out;
      },
      withLedger: (other) => make(other, defers, journal.within?.(other) ?? journal, notifier),
      run: (table, name, args) => dispatcher(table).run(name, args),
      runArm: (table, store, row, name, inputs) => dispatcher(table).arm(store, row, name, inputs),
      resumeArm: (table, store, row, name) => dispatcher(table).resumeArm(store, row, name),
      invoke(flow, args, opts) {
        if (o.segments === undefined) {
          return Promise.reject(new NolosInternalError("this runtime has no `segments` table to invoke"));
        }
        return dispatcher(o.segments).invoke(flow, args, opts.invocationId, opts.note);
      },
      session(name, gateway, opts) {
        const spec = o.sessions?.[name];
        if (spec === undefined) {
          return Promise.reject(new NolosInternalError(`no session \`${name}\``));
        }
        return runSession(rt, spec, gateway, { ...opts, name, durable: o.segments !== undefined && o.durable !== undefined });
      },
    };
    return rt;
  };
  const base = make(o.ledger);
  return base;
}

/** The hash of a rail request, for write-ahead (ADR-0024): SHA-256 of its canonical JSON. */
export function requestHash(request: readonly unknown[]): string {
  return createHash("sha256").update(canonicalize(journalValue(request))).digest("hex");
}

/** The probe a defer stores, from the probe a rail returned. */
export function storedProbe(p: HoldProbe | Probe<unknown>): StoredProbe {
  return p instanceof HoldProbe
    ? {
        binding: p.binding,
        key: p.key,
        holdId: p.holdId,
        op: p.op,
        amount: p.amount.toJSON(),
        ...(p.reference === undefined ? {} : { reference: p.reference }),
      }
    : { binding: p.binding, key: p.key };
}

/** A captured value a defer arm gets back. */
export type CapturedValue = Hold | Collection | unknown;
