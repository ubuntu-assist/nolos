import { invariant } from "./errors.js";

/**
 * A rounding mode (`01` §3.5), on non-negative quantities (ADR-0034 decision 7): `down` toward
 * zero, `up` away from zero, `half_up` to nearest with ties away from zero, and `half_even` to
 * nearest with ties to the even neighbour.
 */
export type Rounding = "up" | "down" | "half_up" | "half_even";

/** `n / d`, rounded. `n` is not negative and `d` is positive. */
export function divide(n: bigint, d: bigint, mode: Rounding): bigint {
  invariant(n >= 0n, `cannot round the negative quantity ${n}`);
  invariant(d > 0n, `cannot divide by ${d}`);
  const q = n / d;
  const r = n % d;
  if (r === 0n) {
    return q;
  }
  switch (mode) {
    case "down":
      return q;
    case "up":
      return q + 1n;
    case "half_up":
      return 2n * r >= d ? q + 1n : q;
    case "half_even": {
      const twice = 2n * r;
      if (twice !== d) {
        return twice > d ? q + 1n : q;
      }
      return q % 2n === 0n ? q : q + 1n;
    }
  }
}

/** `10^n`. */
export function pow10(n: number): bigint {
  invariant(Number.isSafeInteger(n) && n >= 0, `bad exponent ${n}`);
  return 10n ** BigInt(n);
}
