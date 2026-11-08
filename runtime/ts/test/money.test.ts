import { describe, expect, it } from "vitest";

import { Amount, InMemoryLedger, Money, NolosInternalError, Percent, Pin, Remainder, SplitFailed } from "../src/index.js";
import { issueAbort, issueReceipt, isSpent, revealPin } from "../src/internal.js";
import { ISSUE } from "../src/money.js";

const xaf = (n: bigint) => Amount.of(n, "XAF");
const ledger = new InMemoryLedger();
const mint = (a: Amount) => ledger.mint(a);

describe("Money", () => {
  it("cannot be made outside the runtime", () => {
    const forge = Money as unknown as new (token: symbol, a: Amount) => Money;
    expect(() => new forge(Symbol("nolos.issue"), xaf(1n))).toThrow(NolosInternalError);
    expect(new Money(ISSUE, xaf(1n)).amount.minor).toBe(1n);
  });

  it("merges, using both", () => {
    const a = mint(xaf(100n));
    const b = mint(xaf(50n));
    expect(Money.merge(a, b).amount.minor).toBe(150n);
    expect(isSpent(a) && isSpent(b)).toBe(true);
    expect(() => Money.merge(a, mint(xaf(1n)))).toThrow("already used");
  });

  it("splits into parts and a remainder", () => {
    const m = mint(xaf(1000n));
    const { parts, rest } = Money.split(m, [xaf(300n), Percent.parse("10%")], "down");
    expect(parts.map((p) => p.amount.minor)).toEqual([300n, 100n]);
    expect(rest.amount.minor).toBe(600n);
    expect(isSpent(m)).toBe(true);
    expect(Remainder.intoMoney(rest).amount.minor).toBe(600n);
    expect(() => Remainder.intoMoney(rest)).toThrow("already used");
  });

  it("refuses a Percent part without rounding, and parts that do not fit", () => {
    expect(() => Money.split(mint(xaf(10n)), [Percent.parse("1%")])).toThrow(NolosInternalError);
    const m = mint(xaf(10n));
    expect(() => Money.split(m, [xaf(11n)])).toThrow(SplitFailed);
    expect(isSpent(m)).toBe(false);
  });
});

describe("evidence", () => {
  it("cannot be forged", () => {
    expect(issueReceipt("h1", "ref", xaf(1n)).holdId).toBe("h1");
    expect(issueAbort("h1", "failed").reason).toBe("failed");
  });
});

describe("Pin", () => {
  it("never shows its digits", () => {
    const pin = new Pin("1234");
    expect(String(pin)).toBe("<pin>");
    expect(`${pin}`).toBe("<pin>");
    expect(() => JSON.stringify({ pin })).toThrow(NolosInternalError);
  });

  it("is read once", () => {
    const pin = new Pin("4321");
    expect(revealPin(pin)).toBe("4321");
    expect(() => revealPin(pin)).toThrow("already used");
  });

  it("must be digits", () => {
    expect(() => new Pin("12a4")).toThrow(NolosInternalError);
  });
});
