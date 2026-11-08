import { Amount } from "./amount.js";
import { Decimal } from "./decimal.js";
import { invariant } from "./errors.js";
import { ISSUE } from "./money.js";
import { divide, pow10, type Rounding } from "./rounding.js";

/**
 * An FX quote: `rate` units of `to` per unit of `from`, until `expiresAt`, for at most `max`.
 * Affine: `convert` uses it once, and dropping it loses nothing (ADR-0025).
 */
export class Quote {
  constructor(
    token: typeof ISSUE,
    readonly from: string,
    readonly to: string,
    readonly rate: Decimal,
    /** Epoch milliseconds. */
    readonly expiresAt: number,
    readonly max: Amount,
  ) {
    invariant(token === ISSUE, "only the runtime issues a Quote");
    invariant(max.currency === from, "a quote's maximum is in the currency it converts from");
  }

  /** `quote.apply(a, round = R)`: `a` in `to`, at `to`'s scale `toScale`. */
  apply(a: Amount, toScale: number, round: Rounding): Amount {
    invariant(a.currency === this.from, `a ${this.from} quote applied to ${a.currency}`);
    const n = a.minor * this.rate.digits * pow10(toScale);
    const d = pow10(a.scale) * this.rate.scale;
    return Amount.of(divide(n, d, round), this.to, toScale);
  }
}
