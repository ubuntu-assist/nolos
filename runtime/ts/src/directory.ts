import { invariant } from "./errors.js";
import type { Reason } from "./evidence.js";
import { err, none, ok, some } from "./outcome.js";
import type { Option, Result } from "./outcome.js";
import { Pin, revealPin } from "./pin.js";
import type { Customer, Merchant, MerchantCode } from "./values.js";

/**
 * The host's lookups the prelude reaches (ADR-0052 S3, S4): `Merchant::find(code)` and
 * `customer.verify_pin(pin)`. Each costs one ledger latency in the budget analysis.
 */
export interface Directory {
  /** The merchant a customer's code names, or `None`. */
  findMerchant(code: MerchantCode): Promise<Option<Merchant>>;
  /**
   * Checks `pin` against `customer`'s, reading it once (`revealPin`): `Ok` when it matches,
   * `Err(reason)` otherwise. No rail operation ever takes a PIN.
   */
  verifyPin(customer: Customer, pin: Pin): Promise<Result<undefined, Reason>>;
}

/** The reference `Directory`: merchants by code and PINs by MSISDN, in memory. */
export class InMemoryDirectory implements Directory {
  constructor(
    private readonly merchants: Readonly<Record<string, Merchant>> = {},
    private readonly pins: Readonly<Record<string, string>> = {},
  ) {}

  findMerchant(code: MerchantCode): Promise<Option<Merchant>> {
    const m = this.merchants[code];
    return Promise.resolve(m === undefined ? none : some(m));
  }

  verifyPin(customer: Customer, pin: Pin): Promise<Result<undefined, Reason>> {
    invariant(pin instanceof Pin, "verifyPin takes a Pin");
    const digits = revealPin(pin);
    const expected = this.pins[customer.msisdn];
    return Promise.resolve(expected !== undefined && expected === digits ? ok(undefined) : err("wrong_pin" as Reason));
  }
}
