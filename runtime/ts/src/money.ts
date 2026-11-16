import { Amount } from "./amount.js";
import { Percent } from "./decimal.js";
import { invariant, NolosInternalError, SplitFailed } from "./errors.js";
import { divide, type Rounding } from "./rounding.js";

/** Proves a constructor call comes from this package (ADR-0034 decision 8). */
export const ISSUE: unique symbol = Symbol("nolos.issue");

const spent = new WeakSet<object>();

/** Marks `value` used, or throws if it already was: linear values are used once (G1). */
export function spend(value: Money | Remainder, what: string): void {
  if (spent.has(value)) {
    throw new NolosInternalError(`${what} was already used`);
  }
  spent.add(value);
}

/** Undoes {@link spend}, when a transaction that used `value` rolls back. */
export function unspend(value: object): void {
  spent.delete(value);
}

/** Whether `value` has been used. */
export function isSpent(value: object): boolean {
  return spent.has(value);
}

/**
 * Funds in the program's custody. Only the ledger creates `Money`, and each is used once
 * (ADR-0034 decision 9).
 */
export class Money {
  /** How much. */
  readonly amount: Amount;

  constructor(token: typeof ISSUE, amount: Amount) {
    invariant(token === ISSUE, "only the ledger creates Money");
    this.amount = amount;
  }

  /** `a + b`: merges two `Money` of the same currency and scale, using both. */
  static merge(a: Money, b: Money): Money {
    const total = a.amount.add(b.amount);
    spend(a, "Money");
    spend(b, "Money");
    return new Money(ISSUE, total);
  }

  /**
   * `split(m, [parts], round = R)`: one `Money` per part and the `Remainder`. A `Percent` part
   * needs `round`. Parts that do not fit are {@link SplitFailed}.
   */
  static split(
    m: Money,
    parts: readonly (Amount | Percent)[],
    round?: Rounding,
  ): { parts: Money[]; rest: Remainder } {
    const amounts = parts.map((p) => {
      if (p instanceof Percent) {
        invariant(round !== undefined, "a Percent part needs a rounding mode (N0304)");
        return m.amount.percent(p, round);
      }
      return p;
    });
    const total = amounts.reduce((a, b) => a.add(b), Amount.zero(m.amount.currency, m.amount.scale));
    const left = m.amount.checkedSub(total);
    if (left.tag === "None") {
      throw new SplitFailed(`parts of ${total.toString()} do not fit in ${m.amount.toString()}`, m.amount, total);
    }
    spend(m, "Money");
    return {
      parts: amounts.map((a) => new Money(ISSUE, a)),
      rest: new Remainder(ISSUE, left.value),
    };
  }
}

/** What a `split` leaves over: linear, like `Money`. */
export class Remainder {
  /** How much. */
  readonly amount: Amount;

  constructor(token: typeof ISSUE, amount: Amount) {
    invariant(token === ISSUE, "only a split creates a Remainder");
    this.amount = amount;
  }

  /** `rest.into_money()`. */
  static intoMoney(r: Remainder): Money {
    spend(r, "Remainder");
    return new Money(ISSUE, r.amount);
  }
}

/** `divide`, for the ledger's conversions. */
export { divide };
