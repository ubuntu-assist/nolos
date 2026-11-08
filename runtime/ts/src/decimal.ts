import { invariant } from "./errors.js";
import { pow10 } from "./rounding.js";

const NUMBER = /^(\d[\d_]*)(?:\.(\d[\d_]*))?$/;

/** The digits and the number of fractional digits of a decimal literal such as `1_000.25`. */
function parseDigits(text: string): { digits: bigint; exp: number } {
  const m = NUMBER.exec(text);
  invariant(m !== null, `not a decimal: \`${text}\``);
  const int = (m[1] ?? "").replaceAll("_", "");
  const frac = (m[2] ?? "").replaceAll("_", "");
  return { digits: BigInt(int + frac), exp: frac.length };
}

/**
 * An exact, non-negative decimal: `digits × 10^-exp` (ADR-0034 decision 6). Parsed from the
 * literal's text, never from a float.
 */
export class Decimal {
  private constructor(
    /** The digits, as one integer. */
    readonly digits: bigint,
    /** How many of them are after the decimal point. */
    readonly exp: number,
  ) {}

  /** `"12.50"` or `"3"`. */
  static parse(text: string): Decimal {
    const { digits, exp } = parseDigits(text);
    return new Decimal(digits, exp);
  }

  /** `n`, as a decimal. */
  static of(n: bigint): Decimal {
    invariant(n >= 0n, `a decimal is not negative: ${n}`);
    return new Decimal(n, 0);
  }

  /** The denominator: `10^exp`. */
  get scale(): bigint {
    return pow10(this.exp);
  }

  /** The decimal text, as written: `12.50`. */
  toString(): string {
    const s = this.digits.toString().padStart(this.exp + 1, "0");
    return this.exp === 0 ? s : `${s.slice(0, -this.exp)}.${s.slice(-this.exp)}`;
  }

  /** Whether both are the same number, however written. */
  equals(other: Decimal): boolean {
    return this.digits * other.scale === other.digits * this.scale;
  }
}

/** A percentage, `1.5%`: a {@link Decimal} divided by 100. */
export class Percent {
  private constructor(
    /** The number before `%`. */
    readonly value: Decimal,
  ) {}

  /** `"1.5%"` or `"1.5"`. */
  static parse(text: string): Percent {
    return new Percent(Decimal.parse(text.endsWith("%") ? text.slice(0, -1) : text));
  }

  /** As a fraction: `numerator / denominator`. */
  get fraction(): { numerator: bigint; denominator: bigint } {
    return { numerator: this.value.digits, denominator: this.value.scale * 100n };
  }

  /** `1.5%`. */
  toString(): string {
    return `${this.value.toString()}%`;
  }
}
