import { Amount } from "./amount.js";
import { invariant, NolosInternalError } from "./errors.js";
import { ISSUE } from "./money.js";

/** Why something failed: a short code such as `fx_desk_short`. */
export type Reason = string;

/** Not enough funds. */
export interface Insufficient {
  readonly reason: Reason;
  readonly requested: Amount;
  readonly available: Amount;
}

/**
 * Proof that a rail committed for one hold. Only the runtime issues it, and the ledger accepts
 * it once, for that hold (ADR-0034 decision 8).
 */
export class Receipt {
  constructor(
    token: typeof ISSUE,
    /** The hold it settles. */
    readonly holdId: string,
    /** The rail's reference. */
    readonly reference: string,
    /** What the rail says it moved. */
    readonly amount: Amount,
  ) {
    invariant(token === ISSUE, "only the runtime issues a Receipt");
  }
}

/** Proof that a rail aborted for one hold. */
export class Abort {
  constructor(
    token: typeof ISSUE,
    /** The hold it settles. */
    readonly holdId: string,
    /** Why. */
    readonly reason: Reason,
  ) {
    invariant(token === ISSUE, "only the runtime issues an Abort");
  }
}

/** Lets the program ask its rail binding again about one hold: `Probe<ι>`. */
export class HoldProbe {
  constructor(
    token: typeof ISSUE,
    /** The hold it is about. */
    readonly holdId: string,
    /** The rail binding that answered `Unknown`. */
    readonly binding: string,
    /** The key the request was sent with, so the binding can be asked again (ADR-0036). */
    readonly key: string,
    /** The operation that was asked, so `status` knows which `lookup` to use (ADR-0037). */
    readonly op: string,
    /** The hold's amount, which a later `Committed` must match (ADR-0023). */
    readonly amount: Amount,
    /** The rail's reference, if an `Unknown` answer gave one: a later answer must match it (ADR-0038). */
    readonly reference: string | undefined = undefined,
  ) {
    invariant(token === ISSUE, "only the runtime issues a Probe");
  }
}

/** A probe not tied to a hold, for an outcome of `T` (ADR-0031). It carries no money. */
export class Probe<T> {
  /** Only types the result: a `Probe<T>` never holds a `T`. */
  declare readonly payload?: T;

  constructor(
    token: typeof ISSUE,
    /** The binding to ask. */
    readonly binding: string,
    /** What the binding knows the request by. */
    readonly key: string,
  ) {
    invariant(token === ISSUE, "only the runtime issues a Probe");
  }
}

/** Any evidence. */
export type Evidence = Receipt | Abort | HoldProbe;

const used = new WeakSet<object>();

/** Marks `e` used for hold `holdId`, or throws: evidence is for one hold and is used once. */
export function useEvidence(e: Evidence, holdId: string, undo: (value: object) => void): void {
  if (e.holdId !== holdId) {
    throw new NolosInternalError(`evidence for hold ${e.holdId} used with hold ${holdId}`);
  }
  if (used.has(e)) {
    throw new NolosInternalError(`evidence for hold ${holdId} was already used`);
  }
  used.add(e);
  undo(e);
}

/** Undoes {@link useEvidence} when a transaction rolls back. */
export function unuseEvidence(e: object): void {
  used.delete(e);
}
