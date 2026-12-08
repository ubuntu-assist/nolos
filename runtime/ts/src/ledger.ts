import { Amount } from "./amount.js";
import { Abort, HoldProbe, Insufficient, Probe, Receipt, Reason } from "./evidence.js";
import { AccountRef, Collection, Hold, HoldState, WalletRef } from "./hold.js";
import { JsonValue } from "./jcs.js";
import { Money, Remainder } from "./money.js";
import { Result } from "./outcome.js";
import { Quote } from "./quote.js";
import { Rounding } from "./rounding.js";

/** Where funds can be credited. */

/** A page to the pilot owner in the outbox (ADR-0065). */
/** The hold a write-ahead bound a key to (ADR-0065, ADR-0068). */
export interface KeyHold {
  readonly holdId: string;
  readonly state: HoldState;
  readonly kind: "hold" | "collection";
  readonly amount: Amount;
}

export interface Page {
  /** `page:<escalation id>`: the id the pager dedupes on. */
  readonly id: string;
  /** The escalation it is about. */
  readonly escalation: string;
  /** What it says: the journal entry's payload, as canonical JSON. */
  readonly text: string;
}

export type Destination = WalletRef | AccountRef;

/** What a deposit on a collection account did (ADR-0025 decision 3). */
/** A collection settled by its deposit (ADR-0073): what the daily reconciliation checks. */
export interface SettledCollection {
  readonly holdId: string;
  /** The key its request was sent under. */
  readonly key: string;
  /** The deposit's rail reference. */
  readonly railRef: string;
  readonly amount: Amount;
  /** When its deposit was recorded. */
  readonly receivedAt: number;
}

export interface DepositResult {
  /** The collection it counts for, if one was open. */
  readonly collection?: string;
  /** What counts for it, up to its expected amount. */
  readonly attributed: Amount;
  /** The rest: an unattributed record in `U(K)`. */
  readonly unattributed: Amount;
}

/** What `escalate` put in front of a human. */
export interface Escalation {
  readonly id: string;
  /** A hold, a collection, money in suspense, a plain probe, or a reconciliation exception. */
  readonly kind: "hold" | "collection" | "suspense" | "probe" | "exception";
  /** Why the runtime escalated it, e.g. an interrupted invocation (ADR-0040). */
  readonly context?: JsonValue;
}

/**
 * Every ledger operation of the IR (`05` §2, ADR-0034 decision 2). A business failure is a
 * `Result`; a misuse the compiler forbids throws `NolosInternalError`.
 */
export interface Ledger {
  /** Sets `amount` aside in `wallet`, until `expiresAt`. */
  reserve(wallet: WalletRef, amount: Amount, opts: { expiresAt: number }): Promise<Result<Hold, Insufficient>>;
  /** Puts `money` back on hold in a house `account`. */
  holdFunds(account: AccountRef, money: Money, opts: { expiresAt: number }): Promise<Hold>;
  /** Expects `amount` on `binding`'s collection account. */
  expect(binding: string, amount: Amount, opts: { expiresAt: number }): Promise<Collection>;
  /** Write-ahead before a rail request: `Reserved` → `Pending` (ADR-0024). */
  /**
   * The write-ahead: `Pending`, with the key bound to the hold. A key already bound to another
   * hold is not bound again: the hold is still `Pending` under it, and `"duplicate"` says the
   * request must never be sent; the program gets `Aborted(DuplicateKey)` (ADR-0044 decision 5).
   */
  markPending(hold: Hold | Collection, request: { binding: string; key: string; requestHash: string }): Promise<"pending" | "duplicate">;
  /**
   * A4 as evidence (ADR-0044 decision 8): a lookup at `at` found no request under `key`. If that
   * is at least `finalAfterMs` after the key's write-ahead, and was not recorded before, it is
   * recorded on the key and returned, for the caller to journal in the same transaction.
   */
  neverReceived(
    binding: string,
    key: string,
    at: number,
    finalAfterMs: number,
  ): Promise<{ readonly holdId: string; readonly writeAheadAt: number } | undefined>;
  /**
   * A1′ (ADR-0064): `binding` reported a failure under `key` at `at`. The first report's time is
   * recorded on the key once (`recorded`), for the caller to journal in the same transaction;
   * a later report returns the first one's time. `undefined`: no write-ahead bound the key.
   */
  abortReported(
    binding: string,
    key: string,
    at: number,
  ): Promise<{ readonly holdId: string; readonly firstAt: number; readonly recorded: boolean } | undefined>;
  /** When `binding` first reported a failure under `key`, if it did (ADR-0064). */
  firstAbortAt(binding: string, key: string): Promise<number | undefined>;
  /**
   * Writes `page` to the outbox, in the caller's transaction (ADR-0065). A page with the same id
   * is written once.
   */
  writePage(page: Page): Promise<void>;
  /** The pages not sent yet, in the order they were written. */
  unsentPages(): Promise<Page[]>;
  /** Page `id` was sent. */
  markPageSent(id: string): Promise<void>;
  /**
   * The hold a write-ahead bound `key` on `binding` to, and its state, for checking a rail's
   * report against the final answer (P1.4, ADR-0065). In a transaction, the key's row is locked.
   */
  keyHold(binding: string, key: string): Promise<KeyHold | undefined>;
  /** Whether a deposit under `(binding, railRef)` is recorded (ADR-0025, ADR-0068 D12). */
  depositRecorded(binding: string, railRef: string): Promise<boolean>;
  /** When `key` was bound on `binding` by a write-ahead, if it was (ADR-0044 decision 7). */
  writeAheadAt(binding: string, key: string): Promise<number | undefined>;
  /** `Pending` → `Posted`. A hold's funds leave to the rail; a collection yields its recorded deposit. */
  post(hold: Hold, receipt: Receipt): Promise<void>;
  post(collection: Collection, receipt: Receipt): Promise<Money>;
  /** With `Abort`: `Pending` → `Voided`. With a `Reason`: `Reserved` → `Voided`. */
  void(hold: Hold | Collection, why: Abort | Reason): Promise<void>;
  /** `Reserved` → `Captured`: the funds become `Money`. */
  capture(hold: Hold): Promise<Money>;
  /** Splits a `Reserved` hold into one hold per amount; they must add up to it. */
  splitBy(hold: Hold, amounts: readonly Amount[]): Promise<Hold[]>;
  /** Credits `money` or a remainder to a wallet or a house account. */
  credit(to: Destination, money: Money | Remainder): Promise<void>;
  /** Converts against the FX desk at `quote` (ADR-0024). `Err` hands `money` back unused. */
  convert(
    money: Money,
    quote: Quote,
    round: Rounding,
  ): Promise<Result<readonly [Money, Money], readonly [Insufficient, Money]>>;
  /** `rest.absorb_into(account)`. */
  absorb(rest: Remainder, account: AccountRef): Promise<void>;
  /**
   * Puts a hold or collection (with any evidence), money, or a plain probe in front of a human
   * (ADR-0024). A hold-bound probe is escalated with its hold. `context` says why, when the
   * runtime itself escalates, e.g. the holds of an interrupted invocation (ADR-0040).
   */
  escalate(
    target: Hold | Collection | Money | Remainder | Probe<unknown>,
    evidence?: Receipt | Abort | HoldProbe,
    context?: JsonValue,
  ): Promise<Escalation>;
  /**
   * Opens a reconciliation exception about hold `holdId` for `cause` (ADR-0025 H4, ADR-0044 decision 6),
   * once: `undefined` if one for the same hold and cause is already open. It moves nothing and
   * leaves the hold to the program.
   */
  exception(holdId: string, cause: string, context?: JsonValue): Promise<Escalation | undefined>;
  /** The open escalation of hold `holdId`, if it is escalated (ADR-0040's refusal names it). */
  openEscalation(holdId: string): Promise<string | undefined>;
  /** For a collection: what it expects and what deposits it has recorded; else `undefined`. */
  collectionDeposit(holdId: string): Promise<{ readonly expected: Amount; readonly deposited: Amount } | undefined>;
  /** A `Reserved` hold that was never sent, past its expiry, goes back to where it came from. */
  expire(hold: Hold | Collection): Promise<void>;
  /**
   * A deposit event: the only thing that credits a collection account (ADR-0025). It counts for
   * the open collection whose request was sent under `key` on `binding`, and only that one
   * (ADR-0049); with no key, or a key that names no open collection, it goes to `U(K)`.
   */
  recordDeposit(binding: string, railRef: string, amount: Amount, key: string | undefined): Promise<DepositResult>;
  /**
   * The `Posted` collections on `binding` whose deposit was recorded in `[from, to)`, oldest
   * first (ADR-0073): what the daily reconciliation compares with the rail's records.
   */
  settledCollections(binding: string, from: number, to: number): Promise<readonly SettledCollection[]>;
  /** Takes `amount` out of `binding`'s collection account, within `W(K) − owed(K) − U(K)`. */
  settle(binding: string, amount: Amount): Promise<Result<Money, Insufficient>>;
  /** What `of` holds in `currency`, outside holds. */
  balance(of: Destination, currency: string): Promise<Amount>;
  /** The state of a hold or collection. */
  state(hold: Hold | Collection): Promise<HoldState>;
  /** Runs `fn` atomically: if it throws, nothing it did happened. */
  transaction<T>(fn: (ledger: Ledger) => Promise<T>): Promise<T>;
}
