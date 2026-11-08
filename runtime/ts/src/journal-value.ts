import { Amount } from "./amount.js";
import { Decimal, Percent } from "./decimal.js";
import { NolosInternalError } from "./errors.js";
import { Abort, HoldProbe, Probe, Receipt } from "./evidence.js";
import { JsonValue } from "./jcs.js";
import { Money, Remainder } from "./money.js";
import { Pin } from "./pin.js";
import { Quote } from "./quote.js";

/**
 * What a runtime value looks like in the journal (ADR-0036): a hold by its id, money by its
 * amount, evidence by its kind and hold. A `Pin` anywhere throws: it is never journaled.
 */
export function journalValue(v: unknown, depth = 0): JsonValue {
  if (depth > 32) {
    throw new NolosInternalError("a journaled value is nested too deeply");
  }
  const next = (x: unknown) => journalValue(x, depth + 1);
  if (v === null || v === undefined) {
    return null;
  }
  if (typeof v === "string" || typeof v === "boolean" || typeof v === "bigint") {
    return v;
  }
  if (typeof v === "number") {
    if (!Number.isSafeInteger(v)) {
      throw new NolosInternalError(`a journaled number must be a safe integer, not ${v}`);
    }
    return v;
  }
  if (v instanceof Pin) {
    throw new NolosInternalError("a Pin is never journaled (ADR-0026)");
  }
  if (v instanceof Amount) {
    return v;
  }
  if (v instanceof Money || v instanceof Remainder) {
    return { money: v.amount };
  }
  if (v instanceof Receipt) {
    return { kind: "receipt", holdId: v.holdId, reference: v.reference, amount: v.amount };
  }
  if (v instanceof Abort) {
    return { kind: "abort", holdId: v.holdId, reason: v.reason };
  }
  if (v instanceof HoldProbe) {
    return { kind: "probe", holdId: v.holdId, binding: v.binding };
  }
  if (v instanceof Probe) {
    return { kind: "probe", binding: v.binding };
  }
  if (v instanceof Quote) {
    return { kind: "quote", from: v.from, to: v.to, rate: v.rate.toString(), max: v.max };
  }
  if (v instanceof Decimal || v instanceof Percent) {
    return v.toString();
  }
  if (Array.isArray(v)) {
    return v.map(next);
  }
  if (typeof v === "object") {
    const o = v as Record<string, unknown>;
    if ((o["kind"] === "hold" || o["kind"] === "collection") && typeof o["id"] === "string") {
      return { [o["kind"] as string]: o["id"] as string };
    }
    if ((o["kind"] === "wallet" || o["kind"] === "account") && typeof o["id"] === "string") {
      return { [o["kind"] as string]: o["id"] as string };
    }
    const out: Record<string, JsonValue> = {};
    for (const [k, x] of Object.entries(o)) {
      out[k] = next(x);
    }
    return out;
  }
  throw new NolosInternalError(`cannot journal a ${typeof v}`);
}
