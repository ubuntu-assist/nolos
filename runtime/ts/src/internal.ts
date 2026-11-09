// For generated code and rail adapters only: what issues evidence, money and quotes
// (ADR-0034 decision 8). Programs never name this entry point.
import { Amount } from "./amount.js";
import { Decimal } from "./decimal.js";
import { Abort, HoldProbe, Probe, Receipt, Reason } from "./evidence.js";
import { ISSUE } from "./money.js";
import { Quote } from "./quote.js";

export { revealPin } from "./pin.js";
export { isSpent } from "./money.js";

/** A rail committed for hold `holdId`. */
export const issueReceipt = (holdId: string, reference: string, amount: Amount): Receipt =>
  new Receipt(ISSUE, holdId, reference, amount);

/** A rail aborted for hold `holdId`. */
export const issueAbort = (holdId: string, reason: Reason): Abort => new Abort(ISSUE, holdId, reason);

/** A rail could not tell, for hold `holdId` of `amount`, when asked by operation `op`. */
export const issueHoldProbe = (
  holdId: string,
  binding: string,
  key: string,
  op: string,
  amount: Amount,
  reference?: string,
): HoldProbe => new HoldProbe(ISSUE, holdId, binding, key, op, amount, reference);

/** An unknown plain outcome. */
export const issueProbe = <T>(binding: string, key: string): Probe<T> => new Probe<T>(ISSUE, binding, key);

/** A quote from the FX rate source. */
export const issueQuote = (from: string, to: string, rate: Decimal, expiresAt: number, max: Amount): Quote =>
  new Quote(ISSUE, from, to, rate, expiresAt, max);

