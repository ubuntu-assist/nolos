import { CURRENCY_SCALES } from "./currencies.js";
import { Decimal, Percent } from "./decimal.js";
import { invariant } from "./errors.js";
import { none, some, type Option } from "./outcome.js";
import { divide, pow10, type Rounding } from "./rounding.js";

/** The largest scale a currency may have (`01` §3). */
export const MAX_SCALE = 6;

/** A locale amounts render in (ADR-0034 decision 4). */
export type Locale = "en" | "fr";

/** Every locale the runtime renders. */
export const LOCALES: readonly Locale[] = ["en", "fr"];

/** The default scale of `currency`, from the ISO 4217 table. */
export function defaultScale(currency: string): number {
  const scale = CURRENCY_SCALES[currency];
  invariant(scale !== undefined, `unknown currency \`${currency}\``);
  return scale;
}

const SEPARATORS: Record<Locale, { group: string; decimal: string }> = {
  // A plain space, not U+202F: it is in GSM-7, so it costs one character on a USSD screen.
  en: { group: ",", decimal: "." },
  fr: { group: " ", decimal: "," },
};

/** `minor` in `currency` at `scale`, as `locale` writes it: `1,234.50 USD`, `1 234,50 EUR`. */
export function formatMinor(minor: bigint, currency: string, scale: number, locale: Locale): string {
  invariant(minor >= 0n, `cannot render a negative amount ${minor}`);
  const { group, decimal } = SEPARATORS[locale];
  const digits = minor.toString().padStart(scale + 1, "0");
  const int = scale === 0 ? digits : digits.slice(0, -scale);
  const frac = scale === 0 ? "" : digits.slice(-scale);
  const grouped = int.replace(/\B(?=(\d{3})+(?!\d))/g, group);
  return `${grouped}${frac === "" ? "" : decimal + frac} ${currency}`;
}

/**
 * The most characters an amount of at most `maxMinor` renders to in any of `locales`, for
 * N0602's screen-length check (ADR-0034 decision 4). Rendering only grows with the amount, so
 * the largest one is the longest.
 */
export function maxRenderedLength(
  currency: string,
  scale: number,
  maxMinor: bigint,
  locales: readonly Locale[],
): number {
  invariant(locales.length > 0, "no locale to render in");
  return Math.max(...locales.map((l) => [...formatMinor(maxMinor, currency, scale, l)].length));
}

/**
 * A quantity of money: a price, a fee, a limit. Copy, immutable, never negative (ADR-0034
 * decision 5), in integer minor units at a scale.
 */
export class Amount {
  private constructor(
    /** Integer minor units. */
    readonly minor: bigint,
    /** The ISO 4217 code. */
    readonly currency: string,
    /** Minor-unit digits, 0 to 6. */
    readonly scale: number,
  ) {}

  /** `minor` minor units of `currency`, at its default scale unless `scale` says otherwise. */
  static of(minor: bigint, currency: string, scale: number = defaultScale(currency)): Amount {
    invariant(minor >= 0n, `an amount is never negative: ${minor} ${currency}`);
    invariant(/^[A-Z]{3}$/.test(currency), `not a currency code: \`${currency}\``);
    invariant(
      Number.isSafeInteger(scale) && scale >= 0 && scale <= MAX_SCALE,
      `bad scale ${scale}`,
    );
    return new Amount(minor, currency, scale);
  }

  /** Zero `currency`. */
  static zero(currency: string, scale?: number): Amount {
    return Amount.of(0n, currency, scale);
  }

  /** A literal as Nolos writes it: `10.00 USD`, `5_000 XAF`. */
  static parse(text: string): Amount {
    const parts = text.trim().split(" ");
    invariant(parts.length === 2, `not an amount: \`${text}\``);
    const [number = "", currency = ""] = parts;
    const d = Decimal.parse(number);
    const scale = defaultScale(currency);
    invariant(d.exp <= scale, `\`${text}\` has more decimals than ${currency} has`);
    return Amount.of(d.digits * pow10(scale - d.exp), currency, scale);
  }

  private same(other: Amount): void {
    invariant(
      this.currency === other.currency && this.scale === other.scale,
      `\`${this.currency}@${this.scale}\` and \`${other.currency}@${other.scale}\` do not mix`,
    );
  }

  private make(minor: bigint): Amount {
    return Amount.of(minor, this.currency, this.scale);
  }

  /** `a + b`. */
  add(other: Amount): Amount {
    this.same(other);
    return this.make(this.minor + other.minor);
  }

  /** `a - b` where the compiler proved `a >= b` (N0305); anything else is an internal error. */
  sub(other: Amount): Amount {
    this.same(other);
    invariant(this.minor >= other.minor, `${this.toString()} - ${other.toString()} would be negative`);
    return this.make(this.minor - other.minor);
  }

  /** `a - b`, or `None` if it would be negative (`checked_sub`). */
  checkedSub(other: Amount): Option<Amount> {
    this.same(other);
    return this.minor >= other.minor ? some(this.make(this.minor - other.minor)) : none;
  }

  /** `a * n`, for an integer `n`. */
  mul(n: bigint): Amount {
    invariant(n >= 0n, `cannot multiply an amount by ${n}`);
    return this.make(this.minor * n);
  }

  /** `a.times(d, round = R)`. */
  times(d: Decimal, round: Rounding): Amount {
    return this.make(divide(this.minor * d.digits, d.scale, round));
  }

  /** `a.divided_by(n, round = R)`. */
  dividedBy(n: bigint, round: Rounding): Amount {
    return this.make(divide(this.minor, n, round));
  }

  /** `a.percent(p, round = R)`. */
  percent(p: Percent, round: Rounding): Amount {
    const { numerator, denominator } = p.fraction;
    return this.make(divide(this.minor * numerator, denominator, round));
  }

  /** `sum(list)`; `zero` gives the currency of an empty list. */
  static sum(list: readonly Amount[], zero: Amount): Amount {
    return list.reduce((a, b) => a.add(b), zero);
  }

  /** `-1`, `0` or `1`. */
  compare(other: Amount): -1 | 0 | 1 {
    this.same(other);
    return this.minor < other.minor ? -1 : this.minor > other.minor ? 1 : 0;
  }

  /** Same currency, scale and value. */
  equals(other: Amount): boolean {
    return this.currency === other.currency && this.scale === other.scale && this.minor === other.minor;
  }

  /** As `locale` writes it. */
  format(locale: Locale = "en"): string {
    return formatMinor(this.minor, this.currency, this.scale, locale);
  }

  /** `1,234.50 USD`. */
  toString(): string {
    return this.format("en");
  }

  /** For the journal: minor units as a string, so no float ever holds them (ADR-0034). */
  toJSON(): { currency: string; minor: string; scale: number } {
    return { currency: this.currency, minor: this.minor.toString(), scale: this.scale };
  }
}
