import { describe, expect, it } from "vitest";

import {
  Amount,
  CURRENCY_SCALES,
  Decimal,
  divide,
  formatMinor,
  maxRenderedLength,
  NolosInternalError,
  Percent,
} from "../src/index.js";

describe("rounding", () => {
  // n / d for each mode, on the values that separate them.
  const cases: [bigint, bigint, Record<string, bigint>][] = [
    [10n, 4n, { down: 2n, up: 3n, half_up: 3n, half_even: 2n }], // 2.5
    [14n, 4n, { down: 3n, up: 4n, half_up: 4n, half_even: 4n }], // 3.5
    [11n, 4n, { down: 2n, up: 3n, half_up: 3n, half_even: 3n }], // 2.75
    [9n, 4n, { down: 2n, up: 3n, half_up: 2n, half_even: 2n }], // 2.25
    [8n, 4n, { down: 2n, up: 2n, half_up: 2n, half_even: 2n }], // exact
    [0n, 7n, { down: 0n, up: 0n, half_up: 0n, half_even: 0n }],
  ];
  for (const [n, d, want] of cases) {
    for (const [mode, q] of Object.entries(want)) {
      it(`${n}/${d} ${mode} = ${q}`, () => {
        expect(divide(n, d, mode as "up" | "down" | "half_up" | "half_even")).toBe(q);
      });
    }
  }

  it("refuses a negative quantity or a zero divisor", () => {
    expect(() => divide(-1n, 2n, "down")).toThrow(NolosInternalError);
    expect(() => divide(1n, 0n, "down")).toThrow(NolosInternalError);
  });
});

describe("Decimal and Percent", () => {
  it("parse the literal exactly", () => {
    const d = Decimal.parse("1_000.250");
    expect(d.digits).toBe(1000250n);
    expect(d.exp).toBe(3);
    expect(d.toString()).toBe("1000.250");
    expect(Decimal.parse("0.05").toString()).toBe("0.05");
    expect(Decimal.parse("3").equals(Decimal.parse("3.00"))).toBe(true);
  });

  it("refuse anything that is not a decimal literal", () => {
    for (const bad of ["", "1e5", "-1", ".5", "1.", "NaN", "0x10"]) {
      expect(() => Decimal.parse(bad), bad).toThrow(NolosInternalError);
    }
  });

  it("make a percent a fraction of 100", () => {
    const p = Percent.parse("1.5%");
    expect(p.fraction).toEqual({ numerator: 15n, denominator: 1000n });
    expect(p.toString()).toBe("1.5%");
  });
});

describe("Amount", () => {
  it("uses the currency's default scale, and parses literals", () => {
    expect(Amount.parse("10.00 USD")).toEqual(Amount.of(1000n, "USD"));
    expect(Amount.parse("5_000 XAF").minor).toBe(5000n);
    expect(Amount.parse("1.5 USD").minor).toBe(150n);
    expect(Amount.of(1n, "KWD").scale).toBe(3);
    expect(() => Amount.parse("1.234 USD")).toThrow(NolosInternalError);
  });

  it("is never negative, and its currency and scale must match", () => {
    expect(() => Amount.of(-1n, "XAF")).toThrow(NolosInternalError);
    expect(() => Amount.of(1n, "ZZZ")).toThrow(NolosInternalError);
    expect(() => Amount.of(1n, "XAF", 7)).toThrow(NolosInternalError);
    expect(() => Amount.of(1n, "XAF").add(Amount.of(1n, "USD"))).toThrow(NolosInternalError);
    expect(() => Amount.of(1n, "XAF", 0).add(Amount.of(1n, "XAF", 2))).toThrow(NolosInternalError);
  });

  it("subtracts only when the result is not negative", () => {
    const a = Amount.of(500n, "XAF");
    expect(a.checkedSub(Amount.of(200n, "XAF"))).toEqual({ tag: "Some", value: Amount.of(300n, "XAF") });
    expect(a.checkedSub(Amount.of(501n, "XAF"))).toEqual({ tag: "None" });
  });

  it("multiplies, divides and takes percentages with the rounding it is given", () => {
    const a = Amount.of(1001n, "XAF");
    expect(a.mul(3n).minor).toBe(3003n);
    expect(a.dividedBy(2n, "down").minor).toBe(500n);
    expect(a.dividedBy(2n, "half_even").minor).toBe(500n);
    expect(a.dividedBy(2n, "half_up").minor).toBe(501n);
    expect(a.times(Decimal.parse("1.5"), "down").minor).toBe(1501n);
    expect(Amount.of(1000n, "XAF").percent(Percent.parse("1.5%"), "up").minor).toBe(15n);
    expect(Amount.of(999n, "XAF").percent(Percent.parse("1.5%"), "down").minor).toBe(14n);
  });

  it("sums, with a zero for the empty list", () => {
    const zero = Amount.zero("XAF");
    expect(Amount.sum([], zero)).toEqual(zero);
    expect(Amount.sum([Amount.of(1n, "XAF"), Amount.of(2n, "XAF")], zero).minor).toBe(3n);
  });

  it("serializes minor units as a string", () => {
    expect(Amount.of(2n ** 100n, "XAF").toJSON()).toEqual({
      currency: "XAF",
      minor: "1267650600228229401496703205376",
      scale: 0,
    });
  });

  it("knows every ISO scale the compiler knows", () => {
    expect(CURRENCY_SCALES["XAF"]).toBe(0);
    expect(CURRENCY_SCALES["USD"]).toBe(2);
    expect(CURRENCY_SCALES["KWD"]).toBe(3);
  });
});

describe("formatting", () => {
  it("renders English and French", () => {
    expect(Amount.of(123450n, "USD").format("en")).toBe("1,234.50 USD");
    expect(Amount.of(123450n, "EUR").format("fr")).toBe("1 234,50 EUR");
    expect(Amount.of(1234n, "XAF").format("fr")).toBe("1 234 XAF");
    expect(Amount.of(1234n, "XAF").format("en")).toBe("1,234 XAF");
    expect(Amount.of(5n, "USD").format("en")).toBe("0.05 USD");
    expect(Amount.of(0n, "USD").format("fr")).toBe("0,00 EUR".replace("EUR", "USD"));
    expect(Amount.of(1234567890n, "XAF").format("en")).toBe("1,234,567,890 XAF");
    expect(Amount.of(999n, "XAF").format("fr")).toBe("999 XAF");
  });

  it("uses a plain space in French, which GSM-7 has", () => {
    const text = Amount.of(1234n, "XAF").format("fr");
    expect([...text].every((c) => c.charCodeAt(0) < 128)).toBe(true);
  });

  it("gives N0602 the longest rendering over the locales", () => {
    expect(maxRenderedLength("XAF", 0, 999_999n, ["en"])).toBe("999,999 XAF".length);
    expect(maxRenderedLength("USD", 2, 123_456_78n, ["en", "fr"])).toBe("123,456.78 USD".length);
    // The longest amount is the longest text, whatever the locale.
    for (const n of [0n, 9n, 99n, 999n, 1000n, 99_999n, 1_000_000n]) {
      const longest = Math.max(formatMinor(n, "USD", 2, "en").length, formatMinor(n, "USD", 2, "fr").length);
      expect(maxRenderedLength("USD", 2, n, ["en", "fr"])).toBe(longest);
    }
    expect(() => maxRenderedLength("USD", 2, 1n, [])).toThrow(NolosInternalError);
  });
});
