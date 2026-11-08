// Amounts on the wire (ADR-0037 decisions 5 and 11): decimal strings in major units, read and
// written exactly in integer minor units. This must agree with `nolos_rails::parse_major`; the
// shared vectors are `tests/rails/amounts.json`.

const DIGITS = /^[0-9]+$/;

/**
 * Parses `text`, a non-negative decimal in major units, to minor units at `scale`: `"1234.5"` at
 * scale 2 is `123450n`. Returns `undefined` for anything else: an empty string, a sign, an
 * exponent, spaces, separators, a leading or trailing `.`, or more decimals than `scale`.
 */
export function parseMajor(text: string, scale: number): bigint | undefined {
  const dot = text.indexOf(".");
  const int = dot < 0 ? text : text.slice(0, dot);
  const frac = dot < 0 ? "" : text.slice(dot + 1);
  if (!DIGITS.test(int)) {
    return undefined;
  }
  if (dot >= 0 && (frac.length === 0 || frac.length > scale || !DIGITS.test(frac))) {
    return undefined;
  }
  const minor = BigInt(int + frac.padEnd(scale, "0"));
  // `nolos_rails::parse_major` is `i128`; the vectors pin the same bound.
  return minor <= I128_MAX ? minor : undefined;
}

/** The largest `i128`. */
const I128_MAX = (1n << 127n) - 1n;

/** Writes non-negative `minor` at `scale` with exactly `scale` decimals: `123450n` is `"1234.50"`. */
export function formatMajor(minor: bigint, scale: number): string {
  if (minor < 0n) {
    throw new RangeError(`a negative amount never travels: ${minor}`);
  }
  const digits = minor.toString();
  if (scale === 0) {
    return digits;
  }
  const padded = digits.padStart(scale + 1, "0");
  return `${padded.slice(0, -scale)}.${padded.slice(-scale)}`;
}
