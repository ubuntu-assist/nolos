// The runtime generated code calls (`07` §4, ADR-0036).
import { createHash, randomUUID } from "node:crypto";

import { Amount, Locale } from "./amount.js";
import { Clock, systemClock } from "./clock.js";
import { invariant, NolosInternalError } from "./errors.js";
import { Abort, HoldProbe, Probe, Reason, Receipt } from "./evidence.js";
import { AccountRef, Collection, Hold } from "./hold.js";
import { InvocationResult, Invocations } from "./invocations.js";
import { makeInvoke } from "./invoke.js";
import { canonicalize, JsonValue } from "./jcs.js";
import { journalValue } from "./journal-value.js";
import { Ledger } from "./ledger.js";
import { Outcome, Result } from "./outcome.js";
import { Quote } from "./quote.js";
import { Msisdn } from "./values.js";

/** A rail binding, as its adapter exposes it. Generated code declares each operation it calls. */
export interface RailClient {
  /** Asks the binding again about a request (`p.status()`). */
  status(probe: HoldProbe | Probe<unknown>): Promise<Outcome<unknown, unknown, unknown>>;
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
    },
  ): Promise<string>;
}

/**
 * One arm's first segment, run by the scheduler in the transaction that moves the defer's row.
 * It returns `"continues"` if the arm has more segments (M4).
 */
export type DeferArm = (ledger: Ledger, captured: readonly unknown[], payload?: unknown) => Promise<void | "continues">;

/** The three arms of a `defer reconcile`, as generated code. */
export interface DeferArms {
  readonly committed: DeferArm;
  readonly aborted: DeferArm;
  readonly timeout: DeferArm;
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
  sms(to: Msisdn, text: string): Promise<void>;
}

/** A journal: `Journal` in memory, `PostgresJournal` on Postgres. */
export interface JournalSink {
  emit(kind: string, payload: JsonValue): unknown;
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
  /** Tariffs by their full name, until the compiler generates them (M5). */
  readonly tariffs: Readonly<Record<string, (input: Amount) => Amount>>;
  readonly locale: Locale;
  /** `p.status()`: asks the binding the probe came from. */
  status(probe: HoldProbe | Probe<unknown>): Promise<Outcome<Receipt | unknown, Abort | Reason, HoldProbe | Probe<unknown>>>;
  /** The same runtime, with `ledger` in place of its ledger: a transaction's handle. */
  withLedger(ledger: Ledger): Runtime<Rails>;
  /**
   * Runs flow `flow` as invocation `invocationId`, once: a retry with the same id returns the
   * recorded result, waits for the run in progress, or reports `Interrupted` after a crash
   * (ADR-0025, ADR-0040). Other arguments under the same id throw `InvocationMismatch`.
   */
  invoke<T = unknown>(
    flow: string,
    args: readonly unknown[],
    opts: { readonly invocationId: string },
  ): Promise<InvocationResult<T>>;
}

/** A generated flow, as the `flows` table of a module exports it (ADR-0040). */
export type FlowFn<Rails> = (rt: Runtime<Rails>, ...args: never[]) => Promise<unknown>;

/** What `createRuntime` takes. */
export interface RuntimeOptions<Rails> {
  readonly ledger: Ledger;
  readonly journal: JournalSink;
  readonly rails: Rails;
  readonly defers: Defers;
  readonly clock?: Clock;
  readonly fx?: FxSource;
  readonly notify?: Notifier;
  readonly checkpoints?: Checkpoints;
  readonly accounts?: Readonly<Record<string, AccountRef>>;
  readonly tariffs?: Readonly<Record<string, (input: Amount) => Amount>>;
  readonly locale?: Locale;
  /**
   * M3 code is not crash-safe: segments are not atomic until M4 (ADR-0036). A host must say it
   * knows, or the runtime does not start. An M4 roadmap item removes this flag.
   */
  readonly allowNonDurable?: boolean;
  /** The flows `invoke` can run, by full name: the generated modules' `flows` tables. */
  readonly flows?: Readonly<Record<string, FlowFn<Rails>>>;
  /** Where invocations are recorded: `InMemoryInvocations`, or `PostgresInvocations`. */
  readonly invocations?: Invocations;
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

/** Builds the runtime generated code runs on (`07` §4). */
export function createRuntime<Rails extends object>(o: RuntimeOptions<Rails>): Runtime<Rails> {
  if (o.allowNonDurable !== true) {
    throw new NolosInternalError(
      "generated code is NOT CRASH-SAFE until M4 makes segments atomic: pass `allowNonDurable: true` " +
        "to run it anyway (ADR-0036)",
    );
  }
  // Shared by every handle of this runtime, so an in-process duplicate joins the run.
  const inflight = new Map<string, { argsHash: string; done: Promise<InvocationResult> }>();
  const owner = o.owner ?? `rt-${randomUUID()}`;
  const make = (ledger: Ledger, defers: Defers = o.defers): Runtime<Rails> => {
    const rt: Runtime<Rails> = {
      ledger,
      journal: o.journal,
      clock: o.clock ?? systemClock,
      rails: o.rails,
      fx: o.fx ?? { quote: missing("FX source") },
      notify: o.notify ?? { sms: missing("notifier") },
      defers,
      checkpoints: o.checkpoints ?? new CheckpointLog(),
      accounts: o.accounts ?? {},
      tariffs: o.tariffs ?? {},
      locale: o.locale ?? "en",
      async status(probe) {
        const client = (o.rails as Record<string, RailClient | undefined>)[probe.binding];
        invariant(client !== undefined, `no rail binding \`${probe.binding}\``);
        return client.status(probe) as Promise<Outcome<Receipt | unknown, Abort | Reason, HoldProbe | Probe<unknown>>>;
      },
      withLedger: (other) => make(other, defers),
      invoke(flow, args, opts) {
        if (o.invocations === undefined || o.flows === undefined) {
          throw new NolosInternalError("this runtime has no `flows` or `invocations` to invoke");
        }
        const run = makeInvoke(
          {
            flows: o.flows,
            invocations: o.invocations,
            owner,
            leaseMs: o.leaseMs ?? 300_000,
            pollMs: o.pollMs ?? 200,
            runtime: (l, d) => make(l, d),
            ledger,
            defers,
            now: () => rt.clock.now(),
            journal: (kind, payload) => o.journal.emit(kind, payload),
          },
          inflight,
        );
        return run(flow, args, opts);
      },
    };
    return rt;
  };
  return make(o.ledger);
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
