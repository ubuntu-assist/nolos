import { Amount, defaultScale } from "../amount.js";
import { Clock, systemClock } from "../clock.js";
import { invariant, NolosInternalError, SplitFailed } from "../errors.js";
import { Abort, HoldProbe, Insufficient, Probe, Receipt, Reason, unuseEvidence, useEvidence } from "../evidence.js";
import { AccountRef, Collection, Hold, HoldState, WalletRef } from "../hold.js";
import { canonicalize, JsonValue } from "../jcs.js";
import { DepositResult, Destination, Escalation, KeyHold, Ledger, Page, SettledCollection } from "../ledger.js";
import type { Entry } from "../memory-state.js";
import { ISSUE, Money, Remainder, spend, unspend } from "../money.js";
import { err, ok, Result } from "../outcome.js";
import { Quote } from "../quote.js";
import { divide, pow10, Rounding } from "../rounding.js";
import { escalationPayload } from "../memory-resolution.js";
import {
  DepositView,
  EscalationRecord,
  KeyRecord,
  Proposal,
  ResolutionPlan,
  ResolutionRecord,
  ResolutionStore,
  Subject,
} from "../resolution.js";
import { Db, internal, Sql } from "./db.js";
import * as res from "./resolution.js";
import * as aborts from "./aborts.js";
import * as pages from "./pages.js";
import { accountKind, HOLD_COLUMNS, HoldRow } from "./rows.js";

/**
 * The `Ledger` of `07` §2 on Postgres (ADR-0035): every operation is one `SERIALIZABLE`
 * transaction, retried on a serialization failure, and the database itself enforces
 * conservation, the hold typestate and write-ahead.
 */
export class PostgresLedger implements Ledger, ResolutionStore {
  /** The transaction this handle belongs to, if it is a transaction's handle. */
  private sql: Sql | undefined;
  /** How to undo what the current attempt used in this process. */
  private undo: (() => void)[] = [];
  /** The `transactions` row of the current attempt, once it moves money. */
  private txId: string | undefined;
  private readonly quotes = new WeakSet<Quote>();

  constructor(
    private readonly db: Db,
    private readonly clock: Clock = systemClock,
  ) {}

  /** Runs `fn` in this handle's transaction, or in a new one. */
  private async run<T>(fn: (h: PostgresLedger, sql: Sql) => Promise<T>): Promise<T> {
    if (this.sql !== undefined) {
      return fn(this, this.sql);
    }
    let scoped: PostgresLedger | undefined;
    const rollback = () => scoped?.undo.splice(0).reverse().forEach((u) => u());
    try {
      return await this.db.transaction(async (sql) => {
        scoped = this.scoped(sql);
        try {
          return await fn(scoped, sql);
        } catch (e) {
          throw internal(e);
        }
      }, rollback);
    } catch (e) {
      rollback();
      throw e;
    }
  }

  private scoped(sql: Sql): PostgresLedger {
    const h = Object.create(this) as PostgresLedger;
    h.sql = sql;
    h.undo = [];
    h.txId = undefined;
    return h;
  }

  /** The transaction this handle belongs to, or `undefined` outside one. */
  transactionSql(): Sql | undefined {
    return this.sql;
  }

  /** Runs `fn` with this handle's raw transaction, for the scheduler (ADR-0035). */
  async withTransaction<T>(fn: (ledger: PostgresLedger, sql: Sql) => Promise<T>): Promise<T> {
    return this.run(fn);
  }

  // --- the machinery -------------------------------------------------------------------------

  private async nextId(sql: Sql, prefix: string): Promise<{ id: string; seq: string }> {
    const [row] = await sql.query<{ n: string }>("SELECT nextval('ids')::text AS n");
    invariant(row !== undefined, "no id");
    return { id: `${prefix}${row.n}`, seq: row.n };
  }

  private async tx(sql: Sql): Promise<string> {
    if (this.txId === undefined) {
      const [row] = await sql.query<{ id: string }>(
        "INSERT INTO transactions (created_at) VALUES ($1) RETURNING id::text AS id",
        [this.clock.now()],
      );
      invariant(row !== undefined, "no transaction id");
      this.txId = row.id;
    }
    return this.txId;
  }

  private async account(sql: Sql, id: string): Promise<void> {
    const { kind, binding } = accountKind(id);
    await sql.query(
      "INSERT INTO accounts (id, kind, binding, created_at) VALUES ($1, $2, $3, $4) ON CONFLICT (id) DO NOTHING",
      [id, kind, binding, this.clock.now()],
    );
  }

  private async move(sql: Sql, from: string, to: string, currency: string, minor: bigint): Promise<void> {
    invariant(minor >= 0n, `a negative move of ${minor}`);
    if (minor === 0n) {
      return;
    }
    const tx = await this.tx(sql);
    await this.account(sql, from);
    await this.account(sql, to);
    const have = await this.rawIn(sql, from, currency);
    invariant(have >= minor || /^(seed|external:|outbound:)/.test(from), `${from} would go negative in ${currency}`);
    await sql.query(
      `INSERT INTO entries (tx_id, account_id, currency, delta)
       VALUES ($1, $2, $3, -$4::numeric), ($1, $5, $3, $4::numeric)`,
      [tx, from, currency, minor.toString(), to],
    );
  }

  private async rawIn(sql: Sql, account: string, currency: string): Promise<bigint> {
    const [row] = await sql.query<{ minor: string }>(
      "SELECT minor::text AS minor FROM balances WHERE account_id = $1 AND currency = $2",
      [account, currency],
    );
    return BigInt(row?.minor ?? "0");
  }

  private use(value: Money | Remainder, what: string): void {
    spend(value, what);
    this.undo.push(() => unspend(value));
  }

  private evidence(e: Receipt | Abort | HoldProbe, holdId: string): void {
    useEvidence(e, holdId, (used) => this.undo.push(() => unuseEvidence(used)));
  }

  private async record(sql: Sql, h: Hold | Collection): Promise<HoldRow> {
    const [row] = await sql.query<HoldRow>(`SELECT ${HOLD_COLUMNS} FROM holds WHERE id = $1 FOR UPDATE`, [h.id]);
    if (row === undefined) {
      throw new NolosInternalError(`unknown hold ${h.id}`);
    }
    return row;
  }

  private expectState(h: Hold | Collection, r: HoldRow, ...states: HoldState[]): void {
    invariant(states.includes(r.state), `hold ${h.id} is ${r.state}, not ${states.join(" or ")}`);
  }

  private async setState(sql: Sql, id: string, state: HoldState): Promise<void> {
    await sql.query("UPDATE holds SET state = $2, version = version + 1 WHERE id = $1", [id, state]);
  }

  private amountOf(r: HoldRow): Amount {
    return Amount.of(BigInt(r.amount), r.currency, r.scale);
  }

  private destination(to: Destination, currency: string): string {
    if (to.kind === "account") {
      invariant(to.currency === currency, `${currency} credited to a ${to.currency} account`);
      return `account:${to.id}`;
    }
    return `wallet:${to.id}`;
  }

  private async newHold(
    sql: Sql,
    source: string,
    a: Amount,
    expiresAt: number,
    parent?: string,
  ): Promise<Hold> {
    const { id, seq } = await this.nextId(sql, "h");
    await sql.query(
      `INSERT INTO holds (id, seq, kind, state, currency, scale, amount_minor, source, parent_id, expires_at)
       VALUES ($1, $2, 'hold', 'Reserved', $3, $4, $5::numeric, $6, $7, $8)`,
      [id, seq, a.currency, a.scale, a.minor.toString(), source, parent ?? null, expiresAt],
    );
    await this.move(sql, parent === undefined ? source : `hold:${parent}`, `hold:${id}`, a.currency, a.minor);
    return Object.freeze({ kind: "hold", id, amount: a, expiry: expiresAt });
  }

  private defaultScaled(a: Amount): void {
    invariant(a.scale === defaultScale(a.currency), `holds use ${a.currency}'s default scale`);
  }

  private async escalation(
    sql: Sql,
    kind: Escalation["kind"],
    refId: string | null,
    payload: object,
    context?: JsonValue,
  ): Promise<Escalation> {
    const { id } = await this.nextId(sql, "e");
    const full = context === undefined ? payload : { ...payload, context };
    await sql.query(
      "INSERT INTO escalations (id, kind, ref_id, payload_json, created_at) VALUES ($1, $2, $3, $4, $5)",
      [id, kind, refId, canonicalize(full as never), this.clock.now()],
    );
    return Object.freeze(context === undefined ? { id, kind } : { id, kind, context });
  }

  // --- setting up and inspecting, as InMemoryLedger -------------------------------------------

  /** A wallet with opening balances, paid in from outside the ledger. */
  async openWallet(id: string, balances: readonly Amount[] = []): Promise<WalletRef> {
    await this.run(async (h, sql) => {
      await h.account(sql, `wallet:${id}`);
      for (const a of balances) {
        await h.move(sql, "seed", `wallet:${id}`, a.currency, a.minor);
      }
    });
    return { kind: "wallet", id };
  }

  /** A house account in `currency`. */
  openAccount(id: string, currency: string): AccountRef {
    return { kind: "account", id, currency };
  }

  /** Money on the FX desk. */
  async fundDesk(amount: Amount): Promise<void> {
    await this.run((h, sql) => h.move(sql, "seed", "desk", amount.currency, amount.minor));
  }

  /** `amount` paid into custody from outside the ledger, for a simulator or a test. */
  async mint(amount: Amount): Promise<Money> {
    await this.run((h, sql) => h.move(sql, "seed", "custody", amount.currency, amount.minor));
    return new Money(ISSUE, amount);
  }

  /** Every entry so far, in order. */
  async entries(): Promise<Entry[]> {
    const rows = await this.run((_, sql) =>
      sql.query<{ tx: string; account: string; currency: string; delta: string }>(
        "SELECT tx_id::text AS tx, account_id AS account, currency, delta::text AS delta FROM entries ORDER BY id",
      ),
    );
    return rows.map((r) => ({ tx: Number(r.tx), account: r.account, currency: r.currency, delta: BigInt(r.delta) }));
  }

  /** The balance of a raw account. */
  async raw(account: string, currency: string): Promise<bigint> {
    return this.run((h, sql) => h.rawIn(sql, account, currency));
  }

  /** Every open unattributed record of `binding`. */
  async unattributedOf(binding: string): Promise<{ binding: string; currency: string; minor: bigint; railRef: string }[]> {
    const rows = await this.run((_, sql) =>
      sql.query<{ binding: string; currency: string; minor: string; rail_ref: string }>(
        `SELECT binding, currency, amount_minor::text AS minor, rail_ref FROM unattributed
         WHERE binding = $1 AND status = 'open' ORDER BY id`,
        [binding],
      ),
    );
    return rows.map((r) => ({ binding: r.binding, currency: r.currency, minor: BigInt(r.minor), railRef: r.rail_ref }));
  }

  /** Every escalation, in order. */
  async escalations(): Promise<Escalation[]> {
    const rows = await this.run((_, sql) =>
      sql.query<{ id: string; kind: Escalation["kind"]; payload_json: string }>(
        "SELECT id, kind, payload_json FROM escalations ORDER BY created_at, length(id), id",
      ),
    );
    return rows.map((r) => {
      const context = (JSON.parse(r.payload_json) as { context?: JsonValue }).context;
      return Object.freeze(context === undefined ? { id: r.id, kind: r.kind } : { id: r.id, kind: r.kind, context });
    });
  }

  // --- the Ledger interface ------------------------------------------------------------------

  async reserve(wallet: WalletRef, amount: Amount, opts: { expiresAt: number }): Promise<Result<Hold, Insufficient>> {
    return this.run(async (h, sql) => {
      h.defaultScaled(amount);
      const have = await h.rawIn(sql, `wallet:${wallet.id}`, amount.currency);
      if (have < amount.minor) {
        const available = Amount.of(have, amount.currency, amount.scale);
        return err({ reason: "insufficient_funds", requested: amount, available });
      }
      return ok(await h.newHold(sql, `wallet:${wallet.id}`, amount, opts.expiresAt));
    });
  }

  async holdFunds(account: AccountRef, money: Money, opts: { expiresAt: number }): Promise<Hold> {
    return this.run(async (h, sql) => {
      h.defaultScaled(money.amount);
      invariant(account.currency === money.amount.currency, "hold_funds in another currency");
      h.use(money, "Money");
      const hold = await h.newHold(sql, "custody", money.amount, opts.expiresAt);
      await sql.query("UPDATE holds SET source = $2, version = version + 1 WHERE id = $1", [
        hold.id,
        `account:${account.id}`,
      ]);
      return hold;
    });
  }

  async expect(binding: string, amount: Amount, opts: { expiresAt: number }): Promise<Collection> {
    return this.run(async (h, sql) => {
      h.defaultScaled(amount);
      const { id, seq } = await h.nextId(sql, "c");
      await sql.query(
        `INSERT INTO holds (id, seq, kind, state, currency, scale, amount_minor, source, binding, expires_at)
         VALUES ($1, $2, 'collection', 'Reserved', $3, $4, $5::numeric, $6, $7, $8)`,
        [id, seq, amount.currency, amount.scale, amount.minor.toString(), `K:${binding}`, binding, opts.expiresAt],
      );
      return Object.freeze({ kind: "collection", id, binding, amount, expiry: opts.expiresAt });
    });
  }

  async markPending(
    hold: Hold | Collection,
    request: { binding: string; key: string; requestHash: string },
  ): Promise<"pending" | "duplicate"> {
    return this.run(async (h, sql) => {
      const r = await h.record(sql, hold);
      h.expectState(hold, r, "Reserved");
      if (r.kind === "collection") {
        invariant(r.binding === request.binding, `collection ${hold.id} belongs to ${r.binding ?? "?"}`);
      }
      const bound = await sql.query<{ hold_id: string }>(
        "SELECT hold_id FROM idem_keys WHERE binding = $1 AND key = $2",
        [request.binding, request.key],
      );
      const other = bound[0]?.hold_id;
      if (other === undefined) {
        await sql.query(
          "INSERT INTO idem_keys (binding, key, hold_id, request_hash, created_at) VALUES ($1, $2, $3, $4, $5)",
          [request.binding, request.key, hold.id, request.requestHash, h.clock.now()],
        );
      }
      await sql.query(
        `UPDATE holds SET state = 'Pending', binding = $2, idem_key = $3, request_hash = $4,
         version = version + 1 WHERE id = $1`,
        [hold.id, request.binding, request.key, request.requestHash],
      );
      // ADR-0044 decision 5: the key belongs to another hold; this request is never sent.
      return other === undefined || other === hold.id ? "pending" : "duplicate";
    });
  }


  async neverReceived(
    binding: string,
    key: string,
    at: number,
    finalAfterMs: number,
  ): Promise<{ holdId: string; writeAheadAt: number } | undefined> {
    return this.run(async (_, sql) => {
      const [r] = await sql.query<{ hold_id: string; at: string }>(
        `UPDATE idem_keys SET never_received_at = $3
         WHERE binding = $1 AND key = $2 AND never_received_at IS NULL AND created_at + $4 <= $3
         RETURNING hold_id, created_at::text AS at`,
        [binding, key, at, finalAfterMs],
      );
      return r === undefined ? undefined : { holdId: r.hold_id, writeAheadAt: Number(r.at) };
    });
  }

  async abortReported(
    binding: string,
    key: string,
    at: number,
  ): Promise<{ holdId: string; firstAt: number; recorded: boolean } | undefined> {
    return this.run((_, sql) => aborts.abortReported(sql, binding, key, at));
  }

  async writePage(page: Page): Promise<void> {
    return this.run((_, sql) => pages.writePage(sql, page));
  }

  async unsentPages(): Promise<Page[]> {
    return this.run((_, sql) => pages.unsentPages(sql));
  }

  async markPageSent(id: string): Promise<void> {
    return this.run((_, sql) => pages.markPageSent(sql, id, this.clock.now()));
  }

  async keyHold(binding: string, key: string): Promise<KeyHold | undefined> {
    return this.run((_, sql) => aborts.keyHold(sql, binding, key));
  }

  async depositRecorded(binding: string, railRef: string): Promise<boolean> {
    return this.run(async (_, sql) => {
      const [r] = await sql.query("SELECT 1 FROM deposits WHERE binding = $1 AND rail_ref = $2", [binding, railRef]);
      return r !== undefined;
    });
  }

  async firstAbortAt(binding: string, key: string): Promise<number | undefined> {
    return this.run((_, sql) => aborts.firstAbortAt(sql, binding, key));
  }

  async writeAheadAt(binding: string, key: string): Promise<number | undefined> {
    return this.run(async (_, sql) => {
      const [r] = await sql.query<{ at: string }>(
        "SELECT created_at::text AS at FROM idem_keys WHERE binding = $1 AND key = $2",
        [binding, key],
      );
      return r === undefined ? undefined : Number(r.at);
    });
  }

  async exception(holdId: string, cause: string, context?: JsonValue): Promise<Escalation | undefined> {
    return this.run(async (h, sql) => {
      const [held] = await sql.query<{ id: string }>("SELECT id FROM holds WHERE id = $1", [holdId]);
      invariant(held !== undefined, `no hold ${holdId}`);
      const ref = { id: holdId };
      const open = await sql.query<{ id: string }>(
        `SELECT id FROM escalations WHERE kind = 'exception' AND ref_id = $1 AND status = 'open'
         AND (payload_json::jsonb -> 'context' ->> 'cause') = $2`,
        [ref.id, cause],
      );
      if (open.length > 0) {
        return undefined;
      }
      const full = { cause, holdId: ref.id, ...(context === undefined ? {} : { detail: context }) };
      const { id } = await h.nextId(sql, "e");
      await sql.query(
        "INSERT INTO escalations (id, kind, ref_id, payload_json, created_at) VALUES ($1, 'exception', $2, $3, $4)",
        [id, ref.id, canonicalize({ context: full } as never), h.clock.now()],
      );
      return Object.freeze({ id, kind: "exception" as const, context: full as JsonValue });
    });
  }

  async openEscalation(holdId: string): Promise<string | undefined> {
    return this.run(async (_, sql) => {
      const [e] = await sql.query<{ id: string }>(
        `SELECT id FROM escalations WHERE ref_id = $1 AND status = 'open' AND kind IN ('hold', 'collection')
         ORDER BY created_at DESC, length(id) DESC, id DESC LIMIT 1`,
        [holdId],
      );
      return e?.id;
    });
  }

  async collectionDeposit(holdId: string): Promise<{ expected: Amount; deposited: Amount } | undefined> {
    return this.run(async (_, sql) => {
      const [r] = await sql.query<{ kind: string; currency: string; scale: number; amount: string; deposited: string }>(
        `SELECT kind, currency, scale, amount_minor::text AS amount, deposited_minor::text AS deposited
         FROM holds WHERE id = $1`,
        [holdId],
      );
      if (r === undefined || r.kind !== "collection") {
        return undefined;
      }
      return {
        expected: Amount.of(BigInt(r.amount), r.currency, r.scale),
        deposited: Amount.of(BigInt(r.deposited), r.currency, r.scale),
      };
    });
  }

  post(hold: Hold, receipt: Receipt): Promise<void>;
  post(collection: Collection, receipt: Receipt): Promise<Money>;
  async post(hold: Hold | Collection, receipt: Receipt): Promise<void | Money> {
    return this.run(async (h, sql) => {
      const r = await h.record(sql, hold);
      h.expectState(hold, r, "Pending");
      h.evidence(receipt, hold.id);
      if (r.kind === "hold") {
        await h.setState(sql, hold.id, "Posted");
        await h.move(sql, `hold:${hold.id}`, `outbound:${r.binding ?? "?"}`, r.currency, BigInt(r.amount));
        return undefined;
      }
      invariant(r.deposited === r.amount, `collection ${hold.id} has not received its deposit`);
      await h.setState(sql, hold.id, "Posted");
      await h.move(sql, `K:${r.binding ?? "?"}`, "custody", r.currency, BigInt(r.deposited));
      return new Money(ISSUE, h.amountOf(r));
    });
  }

  async void(hold: Hold | Collection, why: Abort | Reason): Promise<void> {
    await this.run(async (h, sql) => {
      const r = await h.record(sql, hold);
      if (typeof why === "string") {
        h.expectState(hold, r, "Reserved");
      } else {
        h.expectState(hold, r, "Pending");
        h.evidence(why, hold.id);
      }
      await h.setState(sql, hold.id, "Voided");
      if (r.kind === "hold") {
        await h.move(sql, `hold:${hold.id}`, r.source, r.currency, BigInt(r.amount));
      } else if (BigInt(r.deposited) > 0n) {
        await sql.query(
          "INSERT INTO unattributed (binding, currency, amount_minor, rail_ref, created_at) VALUES ($1, $2, $3::numeric, $4, $5)",
          [r.binding, r.currency, r.deposited, `void:${hold.id}`, h.clock.now()],
        );
      }
    });
  }

  async capture(hold: Hold): Promise<Money> {
    return this.run(async (h, sql) => {
      const r = await h.record(sql, hold);
      invariant(r.kind === "hold", "a collection cannot be captured");
      h.expectState(hold, r, "Reserved");
      await h.setState(sql, hold.id, "Captured");
      await h.move(sql, `hold:${hold.id}`, "custody", r.currency, BigInt(r.amount));
      return new Money(ISSUE, h.amountOf(r));
    });
  }

  async splitBy(hold: Hold, amounts: readonly Amount[]): Promise<Hold[]> {
    return this.run(async (h, sql) => {
      const r = await h.record(sql, hold);
      invariant(r.kind === "hold", "a collection cannot be split");
      h.expectState(hold, r, "Reserved");
      const total = amounts.reduce((a, b) => a.add(b), Amount.zero(r.currency, r.scale));
      if (total.minor !== BigInt(r.amount)) {
        throw new SplitFailed(`parts of ${total.toString()} do not add up to ${h.amountOf(r).toString()}`, h.amountOf(r), total);
      }
      await h.setState(sql, hold.id, "Split");
      const out: Hold[] = [];
      for (const a of amounts) {
        const child = await h.newHold(sql, r.source, a, Number(r.expires_at), hold.id);
        out.push(child);
      }
      return out;
    });
  }

  async credit(to: Destination, money: Money | Remainder): Promise<void> {
    await this.run(async (h, sql) => {
      const dest = h.destination(to, money.amount.currency);
      h.use(money, money instanceof Money ? "Money" : "Remainder");
      await h.move(sql, "custody", dest, money.amount.currency, money.amount.minor);
    });
  }

  async convert(
    money: Money,
    quote: Quote,
    round: Rounding,
  ): Promise<Result<readonly [Money, Money], readonly [Insufficient, Money]>> {
    return this.run(async (h, sql) => {
      invariant(!h.quotes.has(quote), "a quote was already used");
      h.quotes.add(quote);
      h.undo.push(() => h.quotes.delete(quote));
      const m = money.amount;
      invariant(m.currency === quote.from, `a ${quote.from} quote used for ${m.currency}`);
      const fail = (reason: Reason, available: Amount) => err([{ reason, requested: m, available }, money] as const);
      if (h.clock.now() > quote.expiresAt) {
        return fail("quote_expired", Amount.zero(m.currency, m.scale));
      }
      if (m.compare(quote.max) > 0) {
        return fail("quote_max_exceeded", quote.max);
      }
      const toScale = defaultScale(quote.to);
      const converted = quote.apply(m, toScale, round);
      const desk = await h.rawIn(sql, "desk", quote.to);
      if (desk < converted.minor) {
        return fail("fx_desk_short", Amount.of(desk, quote.to, toScale));
      }
      const needed = divide(
        converted.minor * pow10(m.scale) * quote.rate.scale,
        quote.rate.digits * pow10(toScale),
        "up",
      );
      const used = needed < m.minor ? needed : m.minor;
      h.use(money, "Money");
      await h.move(sql, "custody", "desk", m.currency, used);
      await h.move(sql, "desk", "custody", quote.to, converted.minor);
      const dust = Amount.of(m.minor - used, m.currency, m.scale);
      return ok([new Money(ISSUE, converted), new Money(ISSUE, dust)] as const);
    });
  }

  async absorb(rest: Remainder, account: AccountRef): Promise<void> {
    return this.credit(account, rest);
  }

  async escalate(
    target: Hold | Collection | Money | Remainder | Probe<unknown>,
    evidence?: Receipt | Abort | HoldProbe,
    context?: JsonValue,
  ): Promise<Escalation> {
    return this.run(async (h, sql) => {
      if (target instanceof Money || target instanceof Remainder) {
        invariant(evidence === undefined, "money is escalated without evidence");
        h.use(target, target instanceof Money ? "Money" : "Remainder");
        await h.move(sql, "custody", "suspense", target.amount.currency, target.amount.minor);
        const e = await h.escalation(sql, "suspense", null, { amount: target.amount }, context);
        await sql.query(
          `INSERT INTO suspense (currency, amount_minor, origin_tx_id, escalation_id)
           VALUES ($1, $2::numeric, $3, $4)`,
          [target.amount.currency, target.amount.minor.toString(), await h.tx(sql), e.id],
        );
        return e;
      }
      if (target instanceof Probe) {
        invariant(evidence === undefined, "a probe is its own evidence");
        return h.escalation(sql, "probe", null, { binding: target.binding, key: target.key }, context);
      }
      const r = await h.record(sql, target);
      h.expectState(target, r, "Reserved", "Pending");
      if (evidence !== undefined) {
        h.evidence(evidence, target.id);
      }
      await h.setState(sql, target.id, "Escalated");
      return h.escalation(sql, r.kind, target.id, escalationPayload(evidence), context);
    });
  }

  async expire(hold: Hold | Collection): Promise<void> {
    await this.run(async (h, sql) => {
      const r = await h.record(sql, hold);
      h.expectState(hold, r, "Reserved");
      invariant(h.clock.now() >= Number(r.expires_at), `hold ${hold.id} has not expired`);
      await h.setState(sql, hold.id, "Expired");
      if (r.kind === "hold") {
        await h.move(sql, `hold:${hold.id}`, r.source, r.currency, BigInt(r.amount));
      }
    });
  }

  async settledCollections(binding: string, from: number, to: number): Promise<readonly SettledCollection[]> {
    return this.run(async (_, sql) => {
      const rows = await sql.query<{ id: string; key: string; rail_ref: string; currency: string; scale: number; amount: string; at: string }>(
        `SELECT h.id, h.idem_key AS key, d.rail_ref, h.currency, h.scale, h.amount_minor::text AS amount,
                d.received_at::text AS at
         FROM deposits d JOIN holds h ON h.id = d.hold_id
         WHERE d.binding = $1 AND h.kind = 'collection' AND h.state = 'Posted' AND h.idem_key IS NOT NULL
           AND d.received_at >= $2 AND d.received_at < $3
         ORDER BY d.received_at, h.id`,
        [binding, from, to],
      );
      return rows.map((r) => ({
        holdId: r.id,
        key: r.key,
        railRef: r.rail_ref,
        amount: Amount.of(BigInt(r.amount), r.currency.trim(), Number(r.scale)),
        receivedAt: Number(r.at),
      }));
    });
  }

  async recordDeposit(binding: string, railRef: string, amount: Amount, key: string | undefined): Promise<DepositResult> {
    return this.run(async (h, sql) => {
      const [seen] = await sql.query<{ hold_id: string | null; amount: string; attributed: string }>(
        `SELECT hold_id, amount_minor::text AS amount, attributed_minor::text AS attributed
         FROM deposits WHERE binding = $1 AND rail_ref = $2`,
        [binding, railRef],
      );
      if (seen !== undefined) {
        invariant(BigInt(seen.amount) === amount.minor, `deposit ${railRef} changed`);
        const attributed = BigInt(seen.attributed);
        return {
          ...(seen.hold_id === null ? {} : { collection: seen.hold_id }),
          attributed: Amount.of(attributed, amount.currency, amount.scale),
          unattributed: Amount.of(amount.minor - attributed, amount.currency, amount.scale),
        };
      }
      await h.move(sql, `external:${binding}`, `K:${binding}`, amount.currency, amount.minor);
      // ADR-0049: only the collection the key names, never a guess such as the oldest open one.
      const [open] =
        key === undefined
          ? []
          : await sql.query<{ id: string; amount: string; deposited: string }>(
              `SELECT h.id, h.amount_minor::text AS amount, h.deposited_minor::text AS deposited
               FROM idem_keys k JOIN holds h ON h.id = k.hold_id
               WHERE k.binding = $1 AND k.key = $2 AND h.kind = 'collection' AND h.binding = $1
                 AND h.currency = $3 AND h.state IN ('Pending', 'Reserved', 'Escalated')
                 AND h.deposited_minor < h.amount_minor
               FOR UPDATE OF h`,
              [binding, key, amount.currency],
            );
      let left = amount.minor;
      if (open !== undefined) {
        const room = BigInt(open.amount) - BigInt(open.deposited);
        const take = left < room ? left : room;
        left -= take;
        await sql.query(
          "UPDATE holds SET deposited_minor = deposited_minor + $2::numeric, version = version + 1 WHERE id = $1",
          [open.id, take.toString()],
        );
      }
      const [dep] = await sql.query<{ id: string }>(
        `INSERT INTO deposits (binding, rail_ref, currency, amount_minor, hold_id, attributed_minor, received_at, idem_key)
         VALUES ($1, $2, $3, $4::numeric, $5, $6::numeric, $7, $8) RETURNING id::text AS id`,
        [
          binding,
          railRef,
          amount.currency,
          amount.minor.toString(),
          open?.id ?? null,
          (amount.minor - left).toString(),
          h.clock.now(),
          key ?? null,
        ],
      );
      if (left > 0n) {
        await sql.query(
          `INSERT INTO unattributed (binding, currency, amount_minor, deposit_id, rail_ref, created_at)
           VALUES ($1, $2, $3::numeric, $4, $5, $6)`,
          [binding, amount.currency, left.toString(), dep?.id, railRef, h.clock.now()],
        );
      }
      return {
        ...(open === undefined ? {} : { collection: open.id }),
        attributed: Amount.of(amount.minor - left, amount.currency, amount.scale),
        unattributed: Amount.of(left, amount.currency, amount.scale),
      };
    });
  }

  async settle(binding: string, amount: Amount): Promise<Result<Money, Insufficient>> {
    return this.run(async (h, sql) => {
      invariant(amount.minor > 0n, "settle needs a positive amount");
      const c = amount.currency;
      const w = await h.rawIn(sql, `K:${binding}`, c);
      const [owed] = await sql.query<{ n: string }>(
        `SELECT coalesce(sum(amount_minor), 0)::text AS n FROM holds WHERE kind = 'collection'
         AND binding = $1 AND currency = $2 AND state IN ('Pending', 'Escalated')`,
        [binding, c],
      );
      const [u] = await sql.query<{ n: string }>(
        `SELECT coalesce(sum(amount_minor), 0)::text AS n FROM unattributed
         WHERE binding = $1 AND currency = $2 AND status = 'open'`,
        [binding, c],
      );
      const free = w - BigInt(owed?.n ?? "0") - BigInt(u?.n ?? "0");
      if (free < amount.minor) {
        const available = Amount.of(free > 0n ? free : 0n, c, amount.scale);
        return err({ reason: "collection_owed", requested: amount, available });
      }
      await h.move(sql, `K:${binding}`, "custody", c, amount.minor);
      return ok(new Money(ISSUE, amount));
    });
  }

  async balance(of: Destination, currency: string): Promise<Amount> {
    const account = of.kind === "account" ? `account:${of.id}` : `wallet:${of.id}`;
    return Amount.of(await this.raw(account, currency), currency);
  }

  async state(hold: Hold | Collection): Promise<HoldState> {
    return this.run(async (h, sql) => (await h.record(sql, hold)).state);
  }

  async transaction<T>(fn: (ledger: Ledger) => Promise<T>): Promise<T> {
    return this.run((h) => fn(h));
  }

  // --- resolving escalations (ADR-0058) -------------------------------------------------------

  async escalationList(status?: EscalationRecord["status"]): Promise<EscalationRecord[]> {
    return this.run((_, sql) => res.escalationList(sql, status));
  }

  async subject(target: string): Promise<Subject | undefined> {
    return this.run((_, sql) => res.subject(sql, target));
  }

  async keyRecord(binding: string, key: string): Promise<KeyRecord | undefined> {
    return this.run((_, sql) => res.keyRecord(sql, binding, key));
  }

  async depositView(binding: string, railRef: string): Promise<DepositView | undefined> {
    return this.run((_, sql) => res.depositView(sql, binding, railRef));
  }

  async applyResolution(plan: ResolutionPlan): Promise<void> {
    await this.run((h, sql) =>
      res.applyResolution(sql, plan, {
        move: (from, to, currency, minor) => h.move(sql, from, to, currency, minor),
        setState: (id, state) => h.setState(sql, id, state),
      }),
    );
  }

  async resolutionOf(target: string): Promise<ResolutionRecord | undefined> {
    return this.run((_, sql) => res.resolutionOf(sql, target));
  }

  async addProposal(p: Omit<Proposal, "id" | "status">): Promise<Proposal> {
    return this.run(async (h, sql) => res.addProposal(sql, (await h.nextId(sql, "p")).id, p));
  }

  async proposal(id: string): Promise<Proposal | undefined> {
    return this.run((_, sql) => res.proposal(sql, id));
  }

  async proposalList(status?: Proposal["status"]): Promise<Proposal[]> {
    return this.run((_, sql) => res.proposalList(sql, status));
  }
}
