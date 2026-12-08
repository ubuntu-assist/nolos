import { Amount, defaultScale } from "./amount.js";
import { Clock, systemClock } from "./clock.js";
import { invariant, NolosInternalError, SplitFailed } from "./errors.js";
import { Abort, HoldProbe, Insufficient, Probe, Receipt, Reason, unuseEvidence, useEvidence } from "./evidence.js";
import { AccountRef, Collection, Hold, HoldState, WalletRef } from "./hold.js";
import { DepositResult, Destination, Escalation, KeyHold, Ledger, Page, SettledCollection } from "./ledger.js";
import { ISSUE, Money, Remainder, spend, unspend } from "./money.js";
import { err, ok, Result } from "./outcome.js";
import { Quote } from "./quote.js";
import { divide, pow10, Rounding } from "./rounding.js";
import { JsonValue } from "./jcs.js";
import * as res from "./memory-resolution.js";
import {
  DepositView,
  EscalationRecord,
  KeyRecord,
  plain,
  Proposal,
  ResolutionPlan,
  ResolutionRecord,
  ResolutionStore,
  Subject,
} from "./resolution.js";
import { firstReport, keyRecordOf } from "./memory-keys.js";
import type { Entry, HoldRecord, State } from "./memory-state.js";

export type { Entry } from "./memory-state.js";

/** Accounts that receive from or pay to the world outside this ledger, so may go negative. */
const OUTSIDE = /^(seed|external:|outbound:)/;

const key = (account: string, currency: string) => `${account}|${currency}`;

/**
 * A complete ledger in memory: the reference the other backends are tested against
 * (ADR-0034 decision 11). Every operation is a balanced double-entry transaction.
 */
export class InMemoryLedger implements Ledger, ResolutionStore {
  /** Shared by every handle on this ledger, so a transaction's handle sees the same state. */
  private readonly st: {
    s: State;
    /** The transaction being run, and how to undo what it used. */
    tx: { id: number; undo: (() => void)[] } | undefined;
    lock: Promise<unknown>;
    quotes: WeakSet<Quote>;
  } = {
    s: {
      balances: new Map(),
      entries: [],
      holds: new Map(),
      deposits: new Map(),
      unattributed: [],
      suspense: [],
      escalations: [],
      meta: new Map(),
      resolutions: new Map(),
      evidenceUsed: new Set(),
      proposals: [],
      exceptions: new Set(),
      escalationOf: new Map(),
      keys: new Map(),
      pages: [],
      next: 1,
    },
    tx: undefined,
    lock: Promise.resolve(),
    quotes: new WeakSet(),
  };
  /** Whether this handle is the one a running transaction was given. */
  private inside = false;

  constructor(private readonly clock: Clock = systemClock) {}

  // --- setting up -------------------------------------------------------------------------

  /** A wallet with opening balances, paid in from outside the ledger. */
  openWallet(id: string, balances: readonly Amount[] = []): WalletRef {
    const wallet: WalletRef = { kind: "wallet", id };
    this.run(() => balances.forEach((a) => this.move("seed", `wallet:${id}`, a.currency, a.minor)));
    return wallet;
  }

  /** A house account in `currency`. */
  openAccount(id: string, currency: string): AccountRef {
    return { kind: "account", id, currency };
  }

  /**
   * `amount` paid into custody from outside the ledger, for a simulator or a test. Generated code
   * never mints: `Money` only comes from a capture, a posted collection, a settlement or a
   * conversion (`01` §3).
   */
  mint(amount: Amount): Money {
    return this.run(() => {
      this.move("seed", "custody", amount.currency, amount.minor);
      return new Money(ISSUE, amount);
    });
  }

  /** Money on the FX desk, so it can pay out `amount`'s currency. */
  fundDesk(amount: Amount): void {
    this.run(() => this.move("seed", "desk", amount.currency, amount.minor));
  }

  // --- inspection, for tests and the simulator ----------------------------------------------

  /** Every entry so far. */
  entries(): readonly Entry[] {
    return this.st.s.entries;
  }

  /** The balance of a raw account, e.g. `K:mtn` or `suspense`. */
  raw(account: string, currency: string): bigint {
    return this.st.s.balances.get(key(account, currency)) ?? 0n;
  }

  /** Every open unattributed record of `binding`. */
  unattributedOf(binding: string): readonly { binding: string; currency: string; minor: bigint; railRef: string }[] {
    return this.st.s.unattributed
      .filter((u) => u.binding === binding && u.status === "open")
      .map((u) => ({ binding: u.binding, currency: u.currency, minor: u.minor, railRef: u.railRef }));
  }

  /**
   * Inside a transaction, `undo` runs if it rolls back; outside one it never runs. Stores that
   * live beside the ledger (invocations, checkpoints, defers in tests) make their writes atomic
   * with a segment this way (ADR-0043).
   */
  onRollback(undo: () => void): void {
    this.st.tx?.undo.push(undo);
  }

  /** Whether a transaction is running. */
  inTransaction(): boolean {
    return this.st.tx !== undefined;
  }

  /** Every escalation, in order. */
  escalations(): readonly Escalation[] {
    return this.st.s.escalations;
  }

  // --- the machinery -------------------------------------------------------------------------

  private id(prefix: string): string {
    const n = this.st.s.next;
    this.st.s.next += 1;
    return `${prefix}${n}`;
  }

  private move(from: string, to: string, currency: string, minor: bigint): void {
    invariant(minor >= 0n, `a negative move of ${minor}`);
    if (minor === 0n) {
      return;
    }
    const tx = this.st.tx?.id ?? 0;
    for (const [account, delta] of [
      [from, -minor],
      [to, minor],
    ] as const) {
      const k = key(account, currency);
      const next = (this.st.s.balances.get(k) ?? 0n) + delta;
      invariant(next >= 0n || OUTSIDE.test(account), `${account} would go negative in ${currency}`);
      this.st.s.balances.set(k, next);
      this.st.s.entries.push({ tx, account, currency, delta });
    }
  }

  /** Runs `fn` as one transaction, unless one is already running. */
  private run<T>(fn: () => T): T {
    if (this.st.tx !== undefined) {
      return fn();
    }
    const saved = structuredClone(this.st.s);
    this.st.tx = { id: saved.next, undo: [] };
    this.st.s.next += 1;
    try {
      return fn();
    } catch (e) {
      this.st.tx.undo.forEach((u) => u());
      this.st.s = saved;
      throw e;
    } finally {
      this.st.tx = undefined;
    }
  }

  private use(value: Money | Remainder, what: string): void {
    spend(value, what);
    this.st.tx?.undo.push(() => unspend(value));
  }

  private evidence(e: Receipt | Abort | HoldProbe, holdId: string): void {
    useEvidence(e, holdId, (used) => this.st.tx?.undo.push(() => unuseEvidence(used)));
  }

  private record(h: Hold | Collection): HoldRecord {
    const r = this.st.s.holds.get(h.id);
    if (r === undefined) {
      throw new NolosInternalError(`unknown hold ${h.id}`);
    }
    return r;
  }

  private expectState(h: Hold | Collection, r: HoldRecord, ...states: HoldState[]): void {
    invariant(states.includes(r.state), `hold ${h.id} is ${r.state}, not ${states.join(" or ")}`);
  }

  private amountOf(r: HoldRecord): Amount {
    return Amount.of(r.minor, r.currency, r.scale);
  }

  private destination(to: Destination, currency: string): string {
    if (to.kind === "account") {
      invariant(to.currency === currency, `${currency} credited to a ${to.currency} account`);
      return `account:${to.id}`;
    }
    return `wallet:${to.id}`;
  }

  private newHold(source: string, a: Amount, expiresAt: number): Hold {
    const id = this.id("h");
    this.st.s.holds.set(id, {
      kind: "hold",
      state: "Reserved",
      currency: a.currency,
      scale: a.scale,
      minor: a.minor,
      source,
      expiry: expiresAt,
      deposited: 0n,
    });
    this.move(source, `hold:${id}`, a.currency, a.minor);
    return Object.freeze({ kind: "hold", id, amount: a, expiry: expiresAt });
  }

  private defaultScaled(a: Amount): void {
    invariant(a.scale === defaultScale(a.currency), `holds use ${a.currency}'s default scale`);
  }

  private owed(binding: string, currency: string): bigint {
    let total = 0n;
    for (const r of this.st.s.holds.values()) {
      const open = r.state === "Pending" || r.state === "Escalated";
      if (r.kind === "collection" && r.binding === binding && r.currency === currency && open) {
        total += r.minor;
      }
    }
    return total;
  }

  private unattributedTotal(binding: string, currency: string): bigint {
    return this.st.s.unattributed
      .filter((u) => u.binding === binding && u.currency === currency && u.status === "open")
      .reduce((a, u) => a + u.minor, 0n);
  }

  // --- the Ledger interface ------------------------------------------------------------------

  async reserve(wallet: WalletRef, amount: Amount, opts: { expiresAt: number }): Promise<Result<Hold, Insufficient>> {
    await this.gate();
    return this.run(() => {
      this.defaultScaled(amount);
      const have = this.raw(`wallet:${wallet.id}`, amount.currency);
      if (have < amount.minor) {
        const available = Amount.of(have, amount.currency, amount.scale);
        return err({ reason: "insufficient_funds", requested: amount, available });
      }
      return ok(this.newHold(`wallet:${wallet.id}`, amount, opts.expiresAt));
    });
  }

  async holdFunds(account: AccountRef, money: Money, opts: { expiresAt: number }): Promise<Hold> {
    await this.gate();
    return this.run(() => {
      this.defaultScaled(money.amount);
      invariant(account.currency === money.amount.currency, "hold_funds in another currency");
      this.use(money, "Money");
      const hold = this.newHold("custody", money.amount, opts.expiresAt);
      this.record(hold).source = `account:${account.id}`;
      return hold;
    });
  }

  async expect(binding: string, amount: Amount, opts: { expiresAt: number }): Promise<Collection> {
    await this.gate();
    return this.run(() => {
      this.defaultScaled(amount);
      const id = this.id("c");
      this.st.s.holds.set(id, {
        kind: "collection",
        state: "Reserved",
        currency: amount.currency,
        scale: amount.scale,
        minor: amount.minor,
        source: `K:${binding}`,
        expiry: opts.expiresAt,
        binding,
        deposited: 0n,
      });
      return Object.freeze({ kind: "collection", id, binding, amount, expiry: opts.expiresAt });
    });
  }

  async markPending(
    hold: Hold | Collection,
    request: { binding: string; key: string; requestHash: string },
  ): Promise<"pending" | "duplicate"> {
    await this.gate();
    return this.run(() => {
      const r = this.record(hold);
      this.expectState(hold, r, "Reserved");
      if (r.kind === "collection") {
        invariant(r.binding === request.binding, `collection ${hold.id} belongs to ${r.binding}`);
      }
      const bound = `${request.binding}|${request.key}`;
      const other = this.st.s.keys.get(bound)?.hold;
      if (other === undefined) {
        this.st.s.keys.set(bound, { hold: hold.id, at: this.clock.now() });
      }
      r.state = "Pending";
      r.binding = request.binding;
      r.key = request.key;
      r.requestHash = request.requestHash;
      // ADR-0044 decision 5: the key belongs to another hold; this request is never sent.
      return other === undefined || other === hold.id ? "pending" : "duplicate";
    });
  }


  post(hold: Hold, receipt: Receipt): Promise<void>;
  post(collection: Collection, receipt: Receipt): Promise<Money>;
  async post(hold: Hold | Collection, receipt: Receipt): Promise<void | Money> {
    await this.gate();
    return this.run(() => {
      const r = this.record(hold);
      this.expectState(hold, r, "Pending");
      this.evidence(receipt, hold.id);
      r.state = "Posted";
      if (r.kind === "hold") {
        this.move(`hold:${hold.id}`, `outbound:${r.binding ?? "?"}`, r.currency, r.minor);
        return undefined;
      }
      invariant(r.deposited === r.minor, `collection ${hold.id} has not received its deposit`);
      this.move(`K:${r.binding ?? "?"}`, "custody", r.currency, r.deposited);
      return new Money(ISSUE, this.amountOf(r));
    });
  }

  async void(hold: Hold | Collection, why: Abort | Reason): Promise<void> {
    await this.gate();
    this.run(() => {
      const r = this.record(hold);
      if (typeof why === "string") {
        this.expectState(hold, r, "Reserved");
      } else {
        this.expectState(hold, r, "Pending");
        this.evidence(why, hold.id);
      }
      r.state = "Voided";
      if (r.kind === "hold") {
        this.move(`hold:${hold.id}`, r.source, r.currency, r.minor);
      } else if (r.deposited > 0n) {
        // A deposit for a collection that will not be posted is nobody's (ADR-0025).
        this.st.s.unattributed.push({
          id: this.id("u"),
          binding: r.binding ?? "?",
          currency: r.currency,
          minor: r.deposited,
          railRef: `void:${hold.id}`,
          createdAt: this.clock.now(),
          status: "open",
        });
      }
    });
  }

  async capture(hold: Hold): Promise<Money> {
    await this.gate();
    return this.run(() => {
      const r = this.record(hold);
      invariant(r.kind === "hold", "a collection cannot be captured");
      this.expectState(hold, r, "Reserved");
      r.state = "Captured";
      this.move(`hold:${hold.id}`, "custody", r.currency, r.minor);
      return new Money(ISSUE, this.amountOf(r));
    });
  }

  async splitBy(hold: Hold, amounts: readonly Amount[]): Promise<Hold[]> {
    await this.gate();
    return this.run(() => {
      const r = this.record(hold);
      invariant(r.kind === "hold", "a collection cannot be split");
      this.expectState(hold, r, "Reserved");
      const total = amounts.reduce((a, b) => a.add(b), Amount.zero(r.currency, r.scale));
      if (total.minor !== r.minor) {
        throw new SplitFailed(`parts of ${total.toString()} do not add up to ${this.amountOf(r).toString()}`, this.amountOf(r), total);
      }
      r.state = "Split";
      return amounts.map((a) => {
        const child = this.newHold(`hold:${hold.id}`, a, r.expiry);
        this.record(child).source = r.source;
        return child;
      });
    });
  }

  async credit(to: Destination, money: Money | Remainder): Promise<void> {
    await this.gate();
    this.run(() => {
      const dest = this.destination(to, money.amount.currency);
      this.use(money, money instanceof Money ? "Money" : "Remainder");
      this.move("custody", dest, money.amount.currency, money.amount.minor);
    });
  }

  async convert(
    money: Money,
    quote: Quote,
    round: Rounding,
  ): Promise<Result<readonly [Money, Money], readonly [Insufficient, Money]>> {
    await this.gate();
    return this.run(() => {
      invariant(!this.st.quotes.has(quote), "a quote was already used");
      this.st.quotes.add(quote);
      this.st.tx?.undo.push(() => this.st.quotes.delete(quote));
      const m = money.amount;
      invariant(m.currency === quote.from, `a ${quote.from} quote used for ${m.currency}`);
      const fail = (reason: Reason, available: Amount) =>
        err([{ reason, requested: m, available }, money] as const);
      if (this.clock.now() > quote.expiresAt) {
        return fail("quote_expired", Amount.zero(m.currency, m.scale));
      }
      if (m.compare(quote.max) > 0) {
        return fail("quote_max_exceeded", quote.max);
      }
      const toScale = defaultScale(quote.to);
      const converted = quote.apply(m, toScale, round);
      const desk = this.raw("desk", quote.to);
      if (desk < converted.minor) {
        return fail("fx_desk_short", Amount.of(desk, quote.to, toScale));
      }
      // What the desk takes back in `from`: the least that buys `converted`, never more than m.
      const needed = divide(
        converted.minor * pow10(m.scale) * quote.rate.scale,
        quote.rate.digits * pow10(toScale),
        "up",
      );
      const used = needed < m.minor ? needed : m.minor;
      this.use(money, "Money");
      this.move("custody", "desk", m.currency, used);
      this.move("desk", "custody", quote.to, converted.minor);
      const dust = Amount.of(m.minor - used, m.currency, m.scale);
      return ok([new Money(ISSUE, converted), new Money(ISSUE, dust)] as const);
    });
  }

  async absorb(rest: Remainder, account: AccountRef): Promise<void> {
    await this.gate();
    return this.credit(account, rest);
  }

  async escalate(
    target: Hold | Collection | Money | Remainder | Probe<unknown>,
    evidence?: Receipt | Abort | HoldProbe,
    context?: JsonValue,
  ): Promise<Escalation> {
    await this.gate();
    return this.run(() => {
      const id = this.id("e");
      let kind: Escalation["kind"];
      let refId: string | null = null;
      let payload: Record<string, unknown>;
      if (target instanceof Money || target instanceof Remainder) {
        invariant(evidence === undefined, "money is escalated without evidence");
        this.use(target, target instanceof Money ? "Money" : "Remainder");
        this.move("custody", "suspense", target.amount.currency, target.amount.minor);
        this.st.s.suspense.push({
          currency: target.amount.currency,
          minor: target.amount.minor,
          escalation: id,
          originTx: this.st.tx?.id ?? 0,
          status: "open",
        });
        kind = "suspense";
        payload = { amount: target.amount };
      } else if (target instanceof Probe) {
        invariant(evidence === undefined, "a probe is its own evidence");
        kind = "probe";
        payload = { binding: target.binding, key: target.key };
      } else {
        const r = this.record(target);
        this.expectState(target, r, "Reserved", "Pending");
        if (evidence !== undefined) {
          this.evidence(evidence, target.id);
        }
        r.state = "Escalated";
        kind = r.kind;
        refId = target.id;
        payload = res.escalationPayload(evidence);
        this.st.s.escalationOf.set(target.id, id);
      }
      const full = plain(context === undefined ? payload : { ...payload, context });
      this.st.s.meta.set(id, { refId, payload: full, status: "open", createdAt: this.clock.now() });
      const escalation: Escalation = Object.freeze(context === undefined ? { id, kind } : { id, kind, context });
      this.st.s.escalations.push(escalation);
      return escalation;
    });
  }

  async expire(hold: Hold | Collection): Promise<void> {
    await this.gate();
    this.run(() => {
      const r = this.record(hold);
      // Only a hold that was never sent may expire (ADR-0024).
      this.expectState(hold, r, "Reserved");
      invariant(this.clock.now() >= r.expiry, `hold ${hold.id} has not expired`);
      r.state = "Expired";
      if (r.kind === "hold") {
        this.move(`hold:${hold.id}`, r.source, r.currency, r.minor);
      }
    });
  }

  async neverReceived(
    binding: string,
    key: string,
    at: number,
    finalAfterMs: number,
  ): Promise<{ holdId: string; writeAheadAt: number } | undefined> {
    await this.gate();
    return this.run(() => {
      const k = this.st.s.keys.get(`${binding}|${key}`);
      if (k === undefined || k.neverReceivedAt !== undefined || at < k.at + finalAfterMs) {
        return undefined;
      }
      k.neverReceivedAt = at;
      return { holdId: k.hold, writeAheadAt: k.at };
    });
  }

  async abortReported(
    binding: string,
    key: string,
    at: number,
  ): Promise<{ holdId: string; firstAt: number; recorded: boolean } | undefined> {
    await this.gate();
    return this.run(() => firstReport(this.st.s.keys.get(`${binding}|${key}`), at));
  }

  async writePage(page: Page): Promise<void> {
    await this.gate();
    this.run(() => {
      if (!this.st.s.pages.some((p) => p.id === page.id)) {
        this.st.s.pages.push({ ...page, sent: false });
      }
    });
  }

  async unsentPages(): Promise<Page[]> {
    await this.gate();
    return this.st.s.pages.filter((p) => !p.sent).map(({ id, escalation, text }) => ({ id, escalation, text }));
  }

  async markPageSent(id: string): Promise<void> {
    await this.gate();
    this.run(() => {
      const p = this.st.s.pages.find((x) => x.id === id);
      if (p !== undefined) p.sent = true;
    });
  }

  async keyHold(binding: string, key: string): Promise<KeyHold | undefined> {
    await this.gate();
    const k = this.st.s.keys.get(`${binding}|${key}`);
    const h = k === undefined ? undefined : this.st.s.holds.get(k.hold);
    if (k === undefined || h === undefined) return undefined;
    return { holdId: k.hold, state: h.state, kind: h.kind, amount: Amount.of(h.minor, h.currency, h.scale) };
  }

  async depositRecorded(binding: string, railRef: string): Promise<boolean> {
    await this.gate();
    return this.st.s.deposits.has(`${binding}|${railRef}`);
  }

  async firstAbortAt(binding: string, key: string): Promise<number | undefined> {
    await this.gate();
    return this.st.s.keys.get(`${binding}|${key}`)?.firstAbortAt;
  }

  async writeAheadAt(binding: string, key: string): Promise<number | undefined> {
    await this.gate();
    return this.st.s.keys.get(`${binding}|${key}`)?.at;
  }

  async exception(holdId: string, cause: string, context?: JsonValue): Promise<Escalation | undefined> {
    await this.gate();
    return this.run(() => {
      invariant(this.st.s.holds.has(holdId), `no hold ${holdId}`);
      const k = `${holdId}|${cause}`;
      if (this.st.s.exceptions.has(k)) {
        return undefined;
      }
      const id = this.id("e");
      const full = { cause, holdId, ...(context === undefined ? {} : { detail: context }) };
      const escalation: Escalation = Object.freeze({ id, kind: "exception", context: full });
      this.st.s.meta.set(id, { refId: holdId, payload: plain({ context: full }), status: "open", createdAt: this.clock.now() });
      this.st.s.exceptions.add(k);
      this.st.s.escalations.push(escalation);
      return escalation;
    });
  }

  async openEscalation(holdId: string): Promise<string | undefined> {
    await this.gate();
    return this.st.s.escalationOf.get(holdId);
  }

  async collectionDeposit(holdId: string): Promise<{ expected: Amount; deposited: Amount } | undefined> {
    await this.gate();
    const r = this.st.s.holds.get(holdId);
    if (r === undefined || r.kind !== "collection") {
      return undefined;
    }
    return {
      expected: Amount.of(r.minor, r.currency, r.scale),
      deposited: Amount.of(r.deposited, r.currency, r.scale),
    };
  }

  async recordDeposit(binding: string, railRef: string, amount: Amount, key: string | undefined): Promise<DepositResult> {
    await this.gate();
    return this.run(() => {
      const k = `${binding}|${railRef}`;
      const seen = this.st.s.deposits.get(k);
      if (seen !== undefined) {
        // At-least-once callbacks: the same deposit is recorded once (ADR-0025).
        invariant(seen.attributed.add(seen.unattributed).equals(amount), `deposit ${railRef} changed`);
        const { receivedAt: _at, ...result } = seen;
        return result;
      }
      this.move(`external:${binding}`, `K:${binding}`, amount.currency, amount.minor);
      let left = amount.minor;
      let collection: string | undefined;
      // ADR-0049: only the collection the key names, never a guess such as the oldest open one.
      const id = key === undefined ? undefined : this.st.s.keys.get(`${binding}|${key}`)?.hold;
      const r = id === undefined ? undefined : this.st.s.holds.get(id);
      // An escalated collection is still open: its deposit is what a person resolves it with
      // (`01` §11, ADR-0058). Only a closed one's goes to `U(K)`.
      const open = r !== undefined && (r.state === "Pending" || r.state === "Reserved" || r.state === "Escalated");
      if (r !== undefined && id !== undefined && open && r.kind === "collection" && r.binding === binding && r.currency === amount.currency) {
        // Up to its expected amount; the excess goes to `U(K)`.
        const room = r.minor - r.deposited;
        const take = left < room ? left : room;
        if (take > 0n) {
          r.deposited += take;
          left -= take;
          collection = id;
        }
      }
      if (left > 0n) {
        this.st.s.unattributed.push({
          id: this.id("u"),
          binding,
          currency: amount.currency,
          minor: left,
          railRef,
          createdAt: this.clock.now(),
          status: "open",
        });
      }
      const result: DepositResult = {
        ...(collection === undefined ? {} : { collection }),
        attributed: Amount.of(amount.minor - left, amount.currency, amount.scale),
        unattributed: Amount.of(left, amount.currency, amount.scale),
      };
      this.st.s.deposits.set(k, { ...result, receivedAt: this.clock.now() });
      return result;
    });
  }

  async settledCollections(binding: string, from: number, to: number): Promise<readonly SettledCollection[]> {
    await this.gate();
    const out: SettledCollection[] = [];
    for (const [k, d] of this.st.s.deposits) {
      const at = d.receivedAt;
      const id = d.collection;
      if (!k.startsWith(`${binding}|`) || id === undefined || at === undefined || at < from || at >= to) continue;
      const h = this.st.s.holds.get(id);
      if (h === undefined || h.kind !== "collection" || h.state !== "Posted" || h.key === undefined) continue;
      out.push({ holdId: id, key: h.key, railRef: k.slice(binding.length + 1), amount: Amount.of(h.minor, h.currency, h.scale), receivedAt: at });
    }
    return out.sort((a, b) => a.receivedAt - b.receivedAt || (a.holdId < b.holdId ? -1 : a.holdId > b.holdId ? 1 : 0));
  }

  async settle(binding: string, amount: Amount): Promise<Result<Money, Insufficient>> {
    await this.gate();
    return this.run(() => {
      invariant(amount.minor > 0n, "settle needs a positive amount");
      const c = amount.currency;
      const w = this.raw(`K:${binding}`, c);
      const free = w - this.owed(binding, c) - this.unattributedTotal(binding, c);
      if (free < amount.minor) {
        const available = Amount.of(free > 0n ? free : 0n, c, amount.scale);
        return err({ reason: "collection_owed", requested: amount, available });
      }
      this.move(`K:${binding}`, "custody", c, amount.minor);
      return ok(new Money(ISSUE, amount));
    });
  }

  async balance(of: Destination, currency: string): Promise<Amount> {
    await this.gate();
    const account = of.kind === "account" ? `account:${of.id}` : `wallet:${of.id}`;
    return Amount.of(this.raw(account, currency), currency);
  }

  async state(hold: Hold | Collection): Promise<HoldState> {
    await this.gate();
    return this.record(hold).state;
  }

  // --- resolving escalations (ADR-0058) -------------------------------------------------------

  async escalationList(status?: EscalationRecord["status"]): Promise<EscalationRecord[]> {
    await this.gate();
    return res.escalationList(this.st.s, status);
  }

  async subject(target: string): Promise<Subject | undefined> {
    await this.gate();
    return res.subject(this.st.s, target);
  }

  async keyRecord(binding: string, key: string): Promise<KeyRecord | undefined> {
    await this.gate();
    const k = this.st.s.keys.get(`${binding}|${key}`);
    return keyRecordOf(k);
  }

  async depositView(binding: string, railRef: string): Promise<DepositView | undefined> {
    await this.gate();
    return res.depositView(this.st.s, binding, railRef);
  }

  async applyResolution(plan: ResolutionPlan): Promise<void> {
    await this.gate();
    this.run(() => res.applyResolution(this.st.s, plan, (f, t, c, m) => this.move(f, t, c, m)));
  }

  async resolutionOf(target: string): Promise<ResolutionRecord | undefined> {
    await this.gate();
    return res.resolutionOf(this.st.s, target);
  }

  async addProposal(p: Omit<Proposal, "id" | "status">): Promise<Proposal> {
    await this.gate();
    return this.run(() => {
      const proposal: Proposal = { ...p, evidence: { ...p.evidence }, id: this.id("p"), status: "open" };
      this.st.s.proposals.push(proposal);
      return proposal;
    });
  }

  async proposal(id: string): Promise<Proposal | undefined> {
    await this.gate();
    return this.st.s.proposals.find((p) => p.id === id);
  }

  async proposalList(status?: Proposal["status"]): Promise<Proposal[]> {
    await this.gate();
    return this.st.s.proposals.filter((p) => status === undefined || p.status === status);
  }

  /** Waits while a transaction this handle is not part of is running. */
  private async gate(): Promise<void> {
    while (!this.inside && this.st.tx !== undefined) {
      await this.st.lock;
    }
  }

  async transaction<T>(fn: (ledger: Ledger) => Promise<T>): Promise<T> {
    if (this.inside) {
      return fn(this);
    }
    await this.gate();
    const turn = this.st.lock.then(async () => {
      const saved = structuredClone(this.st.s);
      this.st.tx = { id: saved.next, undo: [] };
      this.st.s.next += 1;
      try {
        const scoped = Object.create(this) as InMemoryLedger;
        scoped.inside = true;
        return await fn(scoped);
      } catch (e) {
        this.st.tx.undo.forEach((u) => u());
        this.st.s = saved;
        throw e;
      } finally {
        this.st.tx = undefined;
      }
    });
    this.st.lock = turn.catch(() => undefined);
    return turn;
  }
}

