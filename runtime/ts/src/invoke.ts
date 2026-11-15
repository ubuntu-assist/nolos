// `rt.invoke(flow, args, { invocationId })` (ADR-0025 C1, ADR-0040). The host names each run of
// a flow with an invocation id. A retry with the same id never runs the flow again:
// - done: the recorded result;
// - running, with a live lease: it waits (a shared promise in this process, polling otherwise);
// - running, with an expired lease: M3 cannot resume (that is M4's Atomic segments), so it takes
//   the lease over, escalates every hold the run left `Reserved` or `Pending`, journals it and
//   records `Interrupted`. Nothing is sent to a rail again (ADR-0039);
// - other arguments or another flow: `InvocationMismatch`.

import { createHash } from "node:crypto";

import { invariant } from "./errors.js";
import { Collection, Hold } from "./hold.js";
import {
  canonicalValue,
  decodeValue,
  EscalatedHold,
  InvocationMismatch,
  InvocationResult,
  Invocations,
  LeaseLost,
} from "./invocations.js";
import { canonicalize, JsonValue } from "./jcs.js";
import { journalValue } from "./journal-value.js";
import { Ledger } from "./ledger.js";
import type { Defers, Runtime } from "./runtime.js";

/** The ledger methods that create a hold or a collection the invocation then owns. */
const CREATES = new Set(["reserve", "holdFunds", "expect", "splitBy"]);

/** Every method of the `Ledger` interface: only these are wrapped. */
const LEDGER_METHODS = new Set([
  "reserve",
  "holdFunds",
  "expect",
  "markPending",
  "post",
  "void",
  "capture",
  "splitBy",
  "credit",
  "convert",
  "absorb",
  "escalate",
  "expire",
  "recordDeposit",
  "settle",
  "balance",
  "state",
  "transaction",
]);

const isHeld = (v: unknown): v is Hold | Collection =>
  typeof v === "object" && v !== null && ((v as Hold).kind === "hold" || (v as Collection).kind === "collection");

/** What an invocation's run reports to its invocation. */
interface Hooks {
  /** Before each ledger instruction: keeps the lease alive, or throws `LeaseLost`. */
  before(): Promise<void>;
  /** A hold or collection the run now owns. */
  made(hold: Hold | Collection): Promise<void>;
}

/** `base`, reporting to `hooks`. Transactions are wrapped too. */
function tracked(base: Ledger, hooks: Hooks): Ledger {
  return new Proxy(base, {
    get(target, prop, receiver) {
      const v: unknown = Reflect.get(target, prop, receiver);
      if (typeof prop !== "string" || typeof v !== "function" || !LEDGER_METHODS.has(prop)) {
        return typeof v === "function" ? (v as (...a: unknown[]) => unknown).bind(target) : v;
      }
      const method = v as (...a: unknown[]) => Promise<unknown>;
      return async (...args: unknown[]) => {
        await hooks.before();
        if (prop === "transaction") {
          const fn = args[0] as (l: Ledger) => Promise<unknown>;
          return target.transaction((tx) => fn(tracked(tx, hooks)));
        }
        const out = await method.apply(target, args);
        if (CREATES.has(prop)) {
          const made = Array.isArray(out) ? out : [(out as { tag?: string; value?: unknown })?.tag === "Ok" ? (out as { value: unknown }).value : out];
          for (const h of made) {
            if (isHeld(h)) {
              await hooks.made(h);
            }
          }
        }
        return out;
      };
    },
  });
}

/** What `makeInvoke` needs from the runtime. */
export interface InvokeContext<Rails> {
  readonly flows: Readonly<Record<string, (rt: Runtime<Rails>, ...args: never[]) => Promise<unknown>>>;
  readonly invocations: Invocations;
  readonly owner: string;
  readonly leaseMs: number;
  readonly pollMs: number;
  /** The runtime of one run, over `ledger` and `defers`. */
  readonly runtime: (ledger: Ledger, defers: Defers) => Runtime<Rails>;
  readonly ledger: Ledger;
  readonly defers: Defers;
  readonly now: () => number;
  readonly journal: (kind: string, payload: JsonValue) => unknown;
}

/** In this process: the run of each invocation id, which a duplicate joins. */
type Inflight = Map<string, { argsHash: string; done: Promise<InvocationResult> }>;

const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/** Builds `rt.invoke`. */
export function makeInvoke<Rails>(cx: InvokeContext<Rails>, inflight: Inflight) {
  const decode = (text: string | undefined): InvocationResult => {
    invariant(text !== undefined, "a finished invocation has a result");
    return decodeValue(JSON.parse(text) as JsonValue) as InvocationResult;
  };

  /** Runs flow `name` as invocation `id`, which this owner has just started. */
  async function run(id: string, name: string, args: readonly unknown[]): Promise<InvocationResult> {
    const flow = cx.flows[name] as unknown as (rt: Runtime<Rails>, ...a: unknown[]) => Promise<unknown>;
    let leaseUntil = cx.now() + cx.leaseMs;
    const hooks: Hooks = {
      async before() {
        // Renewed at half its length, so a live run never lets it lapse.
        if (cx.now() + cx.leaseMs / 2 >= leaseUntil) {
          const next = cx.now() + cx.leaseMs;
          if (!(await cx.invocations.renew(id, cx.owner, next))) {
            throw new LeaseLost(id);
          }
          leaseUntil = next;
        }
      },
      made: (hold) => cx.invocations.track(id, hold),
    };
    const defers: Defers = {
      async schedule(ledger, req) {
        const deferId = await cx.defers.schedule(ledger, req);
        // The scheduler owns what the defer captured from now on.
        const held = req.captured.filter(isHeld).map((h) => h.id);
        await cx.invocations.release(id, held);
        return deferId;
      },
    };
    // A throw here is a crash: the row stays `running`, and a retry finds its lease expired.
    const value = await flow(cx.runtime(tracked(cx.ledger, hooks), defers), ...args);
    const result: InvocationResult = { tag: "Done", value };
    if (await cx.invocations.finish(id, cx.owner, "done", canonicalValue(result), cx.now())) {
      return result;
    }
    // The lease was taken over while the flow ended: the invocation's record wins.
    return decode((await cx.invocations.get(id))?.result);
  }

  /** The run that owned `id` stopped: escalate what it left, and record `Interrupted`. */
  async function interrupt(id: string, name: string): Promise<InvocationResult> {
    const escalated: EscalatedHold[] = [];
    for (const hold of await cx.invocations.holds(id)) {
      const state = await cx.ledger.state(hold);
      if (state !== "Reserved" && state !== "Pending") {
        continue;
      }
      const e = await cx.ledger.escalate(hold, undefined, {
        reason: "interrupted_invocation",
        invocationId: id,
        flow: name,
        holdId: hold.id,
        state,
      });
      escalated.push({ holdId: hold.id, state, escalation: e.id });
    }
    const result: InvocationResult = { tag: "Interrupted", invocationId: id, escalated };
    cx.journal("invocation_interrupted", journalValue({ invocationId: id, flow: name, escalated }));
    if (await cx.invocations.finish(id, cx.owner, "aborted", canonicalValue(result), cx.now())) {
      return result;
    }
    return decode((await cx.invocations.get(id))?.result);
  }

  async function settle(id: string, name: string, argsHash: string, args: readonly unknown[]): Promise<InvocationResult> {
    for (;;) {
      const now = cx.now();
      const { started, row } = await cx.invocations.begin(id, {
        flow: name,
        argsHash,
        owner: cx.owner,
        now,
        leaseUntil: now + cx.leaseMs,
      });
      if (started) {
        return run(id, name, args);
      }
      if (row.flow !== name || row.argsHash !== argsHash) {
        throw new InvocationMismatch(id);
      }
      if (row.state !== "running") {
        return decode(row.result);
      }
      if ((row.leaseUntil ?? 0) > cx.now()) {
        // Another process is running it: wait for its result.
        await sleep(cx.pollMs);
        continue;
      }
      if (await cx.invocations.takeOver(id, cx.owner, cx.now(), cx.now() + cx.leaseMs)) {
        return interrupt(id, name);
      }
    }
  }

  return async function invoke<T = unknown>(
    name: string,
    args: readonly unknown[],
    opts: { readonly invocationId: string },
  ): Promise<InvocationResult<T>> {
    invariant(cx.flows[name] !== undefined, `no flow \`${name}\``);
    const id = opts.invocationId;
    // The argument hash of ADR-0025: SHA-256 of the arguments' canonical JSON, as `requestHash`.
    const argsHash = createHash("sha256").update(canonicalize(journalValue(args))).digest("hex");
    const live = inflight.get(id);
    if (live !== undefined) {
      if (live.argsHash !== argsHash) {
        throw new InvocationMismatch(id);
      }
      return live.done as Promise<InvocationResult<T>>;
    }
    const done = settle(id, name, argsHash, args);
    inflight.set(id, { argsHash, done });
    try {
      return (await done) as InvocationResult<T>;
    } finally {
      inflight.delete(id);
    }
  };
}
