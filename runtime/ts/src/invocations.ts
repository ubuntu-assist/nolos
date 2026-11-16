// Flow invocations (ADR-0025 C1, ADR-0040, ADR-0043): what `rt.invoke` returns, and how values
// are written to the database exactly, for results and for checkpoints.

import { Amount } from "./amount.js";
import { Decimal, Percent } from "./decimal.js";
import { NolosInternalError } from "./errors.js";
import { Abort, HoldProbe, Probe, Receipt } from "./evidence.js";
import { Collection, Hold } from "./hold.js";
import { issueAbort, issueHoldProbe, issueProbe, issueQuote, issueReceipt } from "./internal.js";
import { canonicalize, JsonValue } from "./jcs.js";
import { ISSUE, Money, Remainder } from "./money.js";
import { Pin } from "./pin.js";
import { Quote } from "./quote.js";

/** The same invocation id with other arguments, or for another flow: refused (ADR-0025 (d)). */
export class InvocationMismatch extends Error {
  constructor(readonly invocationId: string) {
    super(`invocation \`${invocationId}\` was started with other arguments or for another flow`);
    this.name = "InvocationMismatch";
  }
}

/** A running invocation's lease was taken over: this process must stop running it. */
export class LeaseLost extends Error {
  constructor(readonly invocationId: string) {
    super(`the lease on invocation \`${invocationId}\` was lost`);
    this.name = "LeaseLost";
  }
}

/** One hold an interrupted invocation left, as escalated. */
export interface EscalatedHold {
  readonly holdId: string;
  readonly state: "Reserved" | "Pending";
  readonly escalation: string;
}

/**
 * What `rt.invoke` returns: the flow's own result, or `Interrupted` when the code changed between
 * a crash and the retry, so the run could not resume (ADR-0043).
 */
export type InvocationResult<T = unknown> =
  | { readonly tag: "Done"; readonly value: T }
  | { readonly tag: "Interrupted"; readonly invocationId: string; readonly escalated: readonly EscalatedHold[] }
  /** A failed split stopped the flow, and everything it owned was escalated (ADR-0048). */
  | {
      readonly tag: "Stopped";
      readonly invocationId: string;
      readonly reason: "split_failed";
      readonly escalated: readonly { readonly holdId?: string; readonly kind: string; readonly state?: string; readonly escalation: string }[];
    };

// --- values as JSON ------------------------------------------------------------------------------

function encodeWith(v: unknown, linear: boolean): JsonValue {
  const next = (x: unknown) => encodeWith(x, linear);
  if (v === undefined) {
    return { $undefined: true };
  }
  if (v === null || typeof v === "string" || typeof v === "boolean") {
    return v;
  }
  if (typeof v === "number") {
    if (!Number.isSafeInteger(v)) {
      throw new NolosInternalError(`not an integer: ${v}`);
    }
    return v;
  }
  if (typeof v === "bigint") {
    return { $bigint: v.toString() };
  }
  if (v instanceof Amount) {
    return { $amount: { currency: v.currency, minor: v.minor.toString(), scale: v.scale } };
  }
  if (v instanceof Percent) {
    return { $percent: v.toString() };
  }
  if (v instanceof Decimal) {
    return { $decimal: v.toString() };
  }
  if (v instanceof Pin) {
    // N0608 keeps a PIN out of every checkpoint; this is the last line (ADR-0026).
    throw new NolosInternalError("a Pin is never persisted (ADR-0026, ADR-0043)");
  }
  if (linear) {
    // Linear values in a checkpoint are written by amount or id and issued again on resume: the
    // process that held them is gone (ADR-0043).
    if (v instanceof Money) {
      return { $money: next(v.amount) };
    }
    if (v instanceof Remainder) {
      return { $remainder: next(v.amount) };
    }
    if (v instanceof Quote) {
      return { $quote: { from: v.from, to: v.to, rate: v.rate.toString(), expiresAt: v.expiresAt, max: next(v.max) } };
    }
    if (v instanceof Receipt) {
      return { $receipt: { holdId: v.holdId, reference: v.reference, amount: next(v.amount) } };
    }
    if (v instanceof Abort) {
      return { $abort: { holdId: v.holdId, reason: v.reason } };
    }
    if (v instanceof HoldProbe) {
      return {
        $holdProbe: {
          holdId: v.holdId,
          binding: v.binding,
          key: v.key,
          op: v.op,
          amount: next(v.amount),
          ...(v.reference === undefined ? {} : { reference: v.reference }),
        },
      };
    }
    if (v instanceof Probe) {
      return { $probe: { binding: v.binding, key: v.key } };
    }
  }
  if (Array.isArray(v)) {
    return v.map(next);
  }
  if (typeof v === "object" && Object.getPrototypeOf(v) === Object.prototype) {
    const out: Record<string, JsonValue> = {};
    for (const [k, x] of Object.entries(v as Record<string, unknown>)) {
      out[k] = next(x);
    }
    return out;
  }
  throw new NolosInternalError(`not a value that can be written: ${String(v)}`);
}

/**
 * A Copy value as JSON, exactly: bigints, amounts, decimals and percents are tagged, so
 * [`decodeValue`] gives the same value back. Flow results and holds are made of these.
 */
export const encodeValue = (v: unknown): JsonValue => encodeWith(v, false);

/** Like [`encodeValue`], also for the linear values a checkpoint holds (ADR-0043). */
export const encodeLive = (v: unknown): JsonValue => encodeWith(v, true);

/** The value [`encodeValue`] or [`encodeLive`] wrote; linear values are issued again. */
export function decodeValue(j: JsonValue): unknown {
  if (Array.isArray(j)) {
    return j.map(decodeValue);
  }
  if (j === null || typeof j !== "object") {
    return j;
  }
  const o = j as { readonly [k: string]: JsonValue };
  const amount = (x: JsonValue | undefined) => decodeValue(x ?? null) as Amount;
  if (o["$undefined"] === true) {
    return undefined;
  }
  if (typeof o["$bigint"] === "string") {
    return BigInt(o["$bigint"]);
  }
  if (typeof o["$percent"] === "string") {
    return Percent.parse(o["$percent"]);
  }
  if (typeof o["$decimal"] === "string") {
    return Decimal.parse(o["$decimal"]);
  }
  const a = o["$amount"] as { currency: string; minor: string; scale: number } | undefined;
  if (a !== undefined) {
    return Amount.of(BigInt(a.minor), a.currency, a.scale);
  }
  if (o["$money"] !== undefined) {
    return new Money(ISSUE, amount(o["$money"]));
  }
  if (o["$remainder"] !== undefined) {
    return new Remainder(ISSUE, amount(o["$remainder"]));
  }
  const q = o["$quote"] as { from: string; to: string; rate: string; expiresAt: number; max: JsonValue } | undefined;
  if (q !== undefined) {
    return issueQuote(q.from, q.to, Decimal.parse(q.rate), q.expiresAt, amount(q.max));
  }
  const r = o["$receipt"] as { holdId: string; reference: string; amount: JsonValue } | undefined;
  if (r !== undefined) {
    return issueReceipt(r.holdId, r.reference, amount(r.amount));
  }
  const ab = o["$abort"] as { holdId: string; reason: string } | undefined;
  if (ab !== undefined) {
    return issueAbort(ab.holdId, ab.reason);
  }
  const hp = o["$holdProbe"] as
    | { holdId: string; binding: string; key: string; op: string; amount: JsonValue; reference?: string }
    | undefined;
  if (hp !== undefined) {
    return issueHoldProbe(hp.holdId, hp.binding, hp.key, hp.op, amount(hp.amount), hp.reference);
  }
  const pr = o["$probe"] as { binding: string; key: string } | undefined;
  if (pr !== undefined) {
    return issueProbe(pr.binding, pr.key);
  }
  const out: Record<string, unknown> = {};
  for (const [k, x] of Object.entries(o)) {
    out[k] = decodeValue(x);
  }
  return Object.freeze(out);
}

/** `v` as JCS-canonical JSON (RFC 8785). */
export const canonicalValue = (v: unknown): string => canonicalize(encodeValue(v));

/** A hold or collection back from its JSON. */
export const decodeHold = (text: string): Hold | Collection => decodeValue(JSON.parse(text) as JsonValue) as Hold | Collection;
