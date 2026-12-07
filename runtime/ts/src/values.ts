// Copy values generated code passes around (ADR-0036 decision 2).
import { createHash, randomUUID } from "node:crypto";

import { Amount } from "./amount.js";
import { invariant } from "./errors.js";
import { canonicalize } from "./jcs.js";
import { journalValue } from "./journal-value.js";
import { WalletRef } from "./hold.js";

declare const brand: unique symbol;

/** A phone number in international form, `+237670000000`. */
export type Msisdn = string & { readonly [brand]: "Msisdn" };

/** An idempotency key. */
export type IdemKey = string & { readonly [brand]: "IdemKey" };

/** A merchant code a session collected. */
export type MerchantCode = string & { readonly [brand]: "MerchantCode" };

/** `+` and 7 to 15 digits. */
export function msisdn(text: string): Msisdn {
  invariant(/^\+\d{7,15}$/.test(text), `not an MSISDN: \`${text}\``);
  return text as Msisdn;
}

/** An idempotency key a host gave. */
export function idemKey(text: string): IdemKey {
  invariant(text.length > 0, "an empty idempotency key");
  return text as IdemKey;
}

/** `IdemKey::new()`: a fresh, random key. */
export function idemNew(): IdemKey {
  return randomUUID() as IdemKey;
}

/** `IdemKey::from(v)`: the key a Copy value names. The same value always gives the same key. */
export function idemFrom(value: unknown): IdemKey {
  return `k:${digest(value)}` as IdemKey;
}

/** `key.derive(v)`: a key for one part of a batch, deterministic in the key and the value. */
export function idemDerive(key: IdemKey, value: unknown): IdemKey {
  return `${key}/${digest(value)}` as IdemKey;
}

function digest(value: unknown): string {
  return createHash("sha256").update(canonicalize(journalValue(value))).digest("hex").slice(0, 32);
}

/** A customer of a session. */
export interface Customer {
  readonly msisdn: Msisdn;
  /** The subscriber's wallet in our ledger (ADR-0067). */
  readonly wallet: WalletRef;
}

/** A merchant. */
export interface Merchant {
  readonly msisdn: Msisdn;
  readonly wallet: WalletRef;
  readonly name: string;
}

/** A cash agent. */
export interface Agent {
  readonly msisdn: Msisdn;
  readonly float: WalletRef;
}

/** Who sends a remittance. */
export interface Sender {
  readonly msisdn: Msisdn;
  readonly wallet: WalletRef;
}

/** `Instant`s and `Duration`s are integer milliseconds. */
export type Millis = number;

/** An `Amount` as text for an interpolated string. */
export function show(value: unknown, locale: "en" | "fr" = "en"): string {
  if (value instanceof Amount) {
    return value.format(locale);
  }
  return String(value);
}

/** `list.map(f)`, one element after the other, so effects keep their order. */
export async function mapAsync<T, U>(list: readonly T[], f: (x: T) => Promise<U> | U): Promise<U[]> {
  const out: U[] = [];
  for (const x of list) {
    out.push(await f(x));
  }
  return out;
}

/** `a == b` on Copy values: the same canonical form. */
export function equal(a: unknown, b: unknown): boolean {
  return canonicalize(journalValue(a)) === canonicalize(journalValue(b));
}

/** A hold's `@copy id: Int` (ADR-0024): the number in its ledger id, unique in its ledger. */
export function holdNumber(hold: { readonly id: string }): bigint {
  const digits = hold.id.replace(/\D/g, "");
  invariant(digits.length > 0, `hold id \`${hold.id}\` has no number`);
  return BigInt(digits);
}
