// A failed split stops the flow (`01` §5, ADR-0048): generated code turns a `SplitFailed` into a
// `FlowStop` carrying what the failing frame owns, each frameless caller adds what it owns, and
// the dispatcher escalates all of it in the segment's transaction, journals it, and ends the run.

import { Amount } from "./amount.js";
import { SplitFailed } from "./errors.js";
import { Abort, HoldProbe, Probe, Receipt } from "./evidence.js";
import { Collection, Hold } from "./hold.js";
import { JsonValue } from "./jcs.js";
import { Ledger } from "./ledger.js";
import { Money, Remainder } from "./money.js";

/** One escalation a stop made. */
export interface StopEscalation {
  /** The hold or collection, if it was one. */
  readonly holdId?: string;
  /** `hold`, `collection`, `suspense` or `probe`. */
  readonly kind: string;
  /** The hold's state when it was escalated. */
  readonly state?: string;
  readonly escalation: string;
}

/** Thrown through generated code: a split failed in `fn`, and `owned` is what is to escalate. */
export class FlowStop extends Error {
  override readonly name = "FlowStop";
  readonly owned: unknown[];

  constructor(
    readonly fn: string,
    readonly amount: unknown,
    readonly total: unknown,
    owned: readonly unknown[],
  ) {
    super(`a split failed in \`${fn}\``);
    this.owned = [...owned];
  }

  /** Adds what a caller owns after the call it is in. */
  with(more: readonly unknown[]): FlowStop {
    this.owned.push(...more);
    return this;
  }
}

/** In generated code: `e`, as a `FlowStop` with `owned` if it is a `SplitFailed`. */
export function splitStop(e: unknown, fn: string, owned: readonly unknown[]): unknown {
  return e instanceof SplitFailed ? new FlowStop(fn, e.amount, e.total, owned) : e;
}

/** In generated code: `e`, with what the caller owns added if it is a `FlowStop`. */
export function stopWith(e: unknown, owned: readonly unknown[]): unknown {
  return e instanceof FlowStop ? e.with(owned) : e;
}

/** What `rt.run` rejects with when the flow it ran was stopped (ADR-0048 decision 5). */
export class FlowStopped extends Error {
  override readonly name = "FlowStopped";

  constructor(
    readonly fn: string,
    readonly reason: "split_failed",
    readonly escalated: readonly StopEscalation[],
    readonly invocationId?: string,
  ) {
    super(`the flow was stopped: a split failed in \`${fn}\``);
  }
}

const isHeld = (v: unknown): v is Hold | Collection =>
  typeof v === "object" && v !== null && ((v as Hold).kind === "hold" || (v as Collection).kind === "collection");

/** Every linear value in `values`, inside tuples, lists and records too. */
function linear(values: readonly unknown[]): unknown[] {
  const out: unknown[] = [];
  const walk = (v: unknown) => {
    if (isHeld(v) || v instanceof Money || v instanceof Remainder || v instanceof Receipt || v instanceof Abort || v instanceof HoldProbe || v instanceof Probe) {
      out.push(v);
    } else if (Array.isArray(v)) {
      v.forEach(walk);
    } else if (typeof v === "object" && v !== null && Object.getPrototypeOf(v) === Object.prototype && !(v instanceof Amount)) {
      Object.values(v as Record<string, unknown>).forEach(walk);
    }
  };
  values.forEach(walk);
  return out;
}

/**
 * Escalates everything in `owned` (`01` §5): each hold and collection still `Reserved` or
 * `Pending`, with its evidence if the flow holds it; each `Money` and `Remainder` to suspense, one
 * record each; a plain `Probe` alone. `context` goes with each escalation.
 */
export async function escalateOwned(
  ledger: Ledger,
  owned: readonly unknown[],
  context: Readonly<Record<string, JsonValue>>,
): Promise<StopEscalation[]> {
  const values = linear(owned);
  const out: StopEscalation[] = [];
  const holds = new Map<string, Hold | Collection>();
  for (const v of values) {
    if (isHeld(v) && !holds.has(v.id)) {
      holds.set(v.id, v);
    }
  }
  const evidence = (id: string) =>
    values.find(
      (v): v is Receipt | Abort | HoldProbe =>
        (v instanceof Receipt || v instanceof Abort || v instanceof HoldProbe) && v.holdId === id,
    );
  for (const [id, h] of holds) {
    const state = await ledger.state(h);
    if (state !== "Reserved" && state !== "Pending") {
      continue;
    }
    const e = await ledger.escalate(h, state === "Pending" ? evidence(id) : undefined, { ...context, holdId: id, state });
    out.push({ holdId: id, kind: h.kind, state, escalation: e.id });
  }
  for (const v of values) {
    if (v instanceof Money || v instanceof Remainder) {
      const e = await ledger.escalate(v, undefined, { ...context });
      out.push({ kind: "suspense", escalation: e.id });
    } else if (v instanceof Probe) {
      const e = await ledger.escalate(v, undefined, { ...context });
      out.push({ kind: "probe", escalation: e.id });
    }
  }
  return out;
}
