import { Amount } from "./amount.js";

/**
 * The states of a hold or collection (`03` §5, ADR-0021, ADR-0024). `Delivered`, `Refunded` and
 * `Resolved` are reached only from `Escalated`, by a person resolving it with evidence (ADR-0058).
 */
export type HoldState =
  | "Reserved"
  | "Pending"
  | "Posted"
  | "Voided"
  | "Captured"
  | "Escalated"
  | "Expired"
  | "Split"
  | "Delivered"
  | "Refunded"
  | "Resolved";

/** Funds set aside in a wallet or account, to be sent to a rail. */
export interface Hold {
  readonly kind: "hold";
  readonly id: string;
  readonly amount: Amount;
  /** Epoch milliseconds. */
  readonly expiry: number;
}

/** An expected deposit on rail binding `binding`'s collection account (ADR-0022). */
export interface Collection {
  readonly kind: "collection";
  readonly id: string;
  readonly binding: string;
  readonly amount: Amount;
  /** Epoch milliseconds. */
  readonly expiry: number;
}

/** A house account in one currency. */
export interface AccountRef {
  readonly kind: "account";
  readonly id: string;
  readonly currency: string;
}

/** A host wallet, in any currency. */
export interface WalletRef {
  readonly kind: "wallet";
  readonly id: string;
}
