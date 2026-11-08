import { invariant, NolosInternalError } from "./errors.js";

const digits = new WeakMap<Pin, string>();

/**
 * A secret session input (ADR-0026). It renders as `<pin>`, refuses JSON, and the journal
 * rejects it (ADR-0034 decision 3). It is affine: an operation reads it at most once.
 */
export class Pin {
  constructor(value: string) {
    invariant(/^\d{4,12}$/.test(value), "a PIN is 4 to 12 digits");
    digits.set(this, value);
  }

  /** `<pin>`. */
  toString(): string {
    return "<pin>";
  }

  /** A PIN never becomes JSON. */
  toJSON(): never {
    throw new NolosInternalError("a Pin cannot be serialized");
  }

  /** What `console.log` and `util.inspect` show. */
  [Symbol.for("nodejs.util.inspect.custom")](): string {
    return "<pin>";
  }
}

/** The digits, for the one operation that declares a `Pin` parameter. A second read throws. */
export function revealPin(pin: Pin): string {
  const value = digits.get(pin);
  if (value === undefined) {
    throw new NolosInternalError("a Pin was already used");
  }
  digits.delete(pin);
  return value;
}
