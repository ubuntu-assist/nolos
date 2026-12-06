import type { Amount } from "./amount.js";

// Tagged unions of generated code (ADR-0034 decision 1). Every variant has one field.

/** A rail committed. */
export interface Committed<C> {
  readonly tag: "Committed";
  readonly value: C;
}

/** A rail aborted. */
export interface Aborted<A> {
  readonly tag: "Aborted";
  readonly value: A;
}

/** The result is not known yet. */
export interface Unknown<P> {
  readonly tag: "Unknown";
  readonly value: P;
  /**
   * The rail's lookup found no request under the key. Still `Unknown` to the program, always
   * (ADR-0025 H1); the runtime records it as "never received" evidence once it is final (A4).
   */
  readonly notFound?: true;
  /**
   * The rail committed an amount other than the hold's (ADR-0023): `Unknown` to the program, and
   * a reconciliation exception, `commit_amount_mismatch` (ADR-0047 decision 5).
   */
  readonly amountMismatch?: true;
  /**
   * With `amountMismatch`: what the rail says it committed. Only a person resolving the hold's
   * escalation uses it, to deliver part of the hold (ADR-0058).
   */
  readonly committedAmount?: Amount;
  /**
   * The rail reported a failure that is not final yet (A1′, ADR-0064): it becomes final at this
   * time, `abort_final_after` after the first report, and is `Unknown` until then.
   */
  readonly abortFinalAt?: number;
}

/**
 * The result of something that may answer late or not at all. A hold-bound outcome is
 * `Outcome<Receipt, Abort, HoldProbe>`, and a plain one `Outcome<T, Reason, Probe<T>>`.
 */
export type Outcome<C, A, P> = Committed<C> | Aborted<A> | Unknown<P>;

/** Success. */
export interface Ok<T> {
  readonly tag: "Ok";
  readonly value: T;
}

/** Failure. */
export interface Err<E> {
  readonly tag: "Err";
  readonly error: E;
}

/** `Result<T, E>`. */
export type Result<T, E> = Ok<T> | Err<E>;

/** A value. */
export interface Some<T> {
  readonly tag: "Some";
  readonly value: T;
}

/** No value. */
export interface None {
  readonly tag: "None";
}

/** `Option<T>`. */
export type Option<T> = Some<T> | None;

export const committed = <C>(value: C): Committed<C> => ({ tag: "Committed", value });
export const aborted = <A>(value: A): Aborted<A> => ({ tag: "Aborted", value });
export const unknown = <P>(value: P): Unknown<P> => ({ tag: "Unknown", value });
export const ok = <T>(value: T): Ok<T> => ({ tag: "Ok", value });
export const err = <E>(error: E): Err<E> => ({ tag: "Err", error });
export const some = <T>(value: T): Some<T> => ({ tag: "Some", value });
export const none: None = { tag: "None" };

/**
 * The default of an exhaustive `switch`: it only type-checks when every case is handled, and it
 * throws if a value the types ruled out arrives anyway.
 */
export function assertNever(value: never): never {
  throw new Error(`unexpected value: ${JSON.stringify(value)}`);
}
