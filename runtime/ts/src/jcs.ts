import { Amount } from "./amount.js";
import { NolosInternalError } from "./errors.js";
import { Pin } from "./pin.js";

/** What the journal can record. */
export type JsonValue =
  | null
  | boolean
  | string
  | number
  | bigint
  | Amount
  | readonly JsonValue[]
  | { readonly [key: string]: JsonValue };

/**
 * RFC 8785 (JCS) canonical JSON, so every runtime hashes the same bytes (ADR-0034 decision 10):
 * object keys sorted by UTF-16 code units, no whitespace, strings escaped as ECMAScript does.
 *
 * A `bigint` is a decimal string and an `Amount` its `{ currency, minor, scale }`, so no float
 * ever holds money. A `number` must be a safe integer: JCS numbers are IEEE doubles. A `Pin`
 * anywhere is refused (ADR-0026).
 */
export function canonicalize(value: JsonValue): string {
  return write(value, 0);
}

const MAX_DEPTH = 64;

function write(value: JsonValue, depth: number): string {
  if (depth > MAX_DEPTH) {
    throw new NolosInternalError("a journal payload is nested too deeply");
  }
  if (value === null || typeof value === "boolean") {
    return String(value);
  }
  if (typeof value === "string") {
    return JSON.stringify(value);
  }
  if (typeof value === "bigint") {
    return JSON.stringify(value.toString());
  }
  if (typeof value === "number") {
    if (!Number.isSafeInteger(value)) {
      throw new NolosInternalError(`a journal number must be a safe integer, not ${value}`);
    }
    return String(value);
  }
  if ((value as unknown) instanceof Pin) {
    throw new NolosInternalError("a Pin is never journaled (ADR-0026)");
  }
  if (value instanceof Amount) {
    return write(value.toJSON(), depth + 1);
  }
  if (Array.isArray(value)) {
    return `[${value.map((v: JsonValue) => write(v, depth + 1)).join(",")}]`;
  }
  const proto = Object.getPrototypeOf(value) as unknown;
  if (proto !== Object.prototype && proto !== null) {
    throw new NolosInternalError("a journal payload holds only plain objects and amounts");
  }
  const entries = Object.entries(value as { readonly [key: string]: JsonValue });
  // The default sort compares UTF-16 code units, which is the order RFC 8785 §3.2.3 requires.
  entries.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
  const body = entries.map(([k, v]) => {
    if (v === undefined) {
      throw new NolosInternalError(`journal field \`${k}\` is undefined`);
    }
    return `${JSON.stringify(k)}:${write(v, depth + 1)}`;
  });
  return `{${body.join(",")}}`;
}
