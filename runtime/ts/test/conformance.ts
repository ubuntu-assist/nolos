// The conformance suite: every `Ledger` passes the same tests (ADR-0035 decision 4).
import { describe, expect, it } from "vitest";

import { Amount, Decimal, ManualClock, Money, NolosInternalError, SplitFailed } from "../src/index.js";
import type { AccountRef, Entry, Escalation, Hold, Ledger, Result, WalletRef } from "../src/index.js";
import { issueAbort, issueProbe, issueQuote, issueReceipt, isSpent } from "../src/internal.js";

/** What the suite needs of a ledger, besides `Ledger`: setting up and looking inside. */
export interface TestLedger extends Ledger {
  openWallet(id: string, balances?: readonly Amount[]): WalletRef | Promise<WalletRef>;
  openAccount(id: string, currency: string): AccountRef;
  fundDesk(amount: Amount): void | Promise<void>;
  mint(amount: Amount): Money | Promise<Money>;
  raw(account: string, currency: string): bigint | Promise<bigint>;
  entries(): readonly Entry[] | Promise<readonly Entry[]>;
  unattributedOf(binding: string): readonly object[] | Promise<readonly object[]>;
  escalations(): readonly Escalation[] | Promise<readonly Escalation[]>;
}

const xaf = (n: bigint) => Amount.of(n, "XAF");
const usd = (n: bigint) => Amount.of(n, "USD");
const expiresAt = 60_000;

async function setupWith(make: (clock: ManualClock) => Promise<TestLedger>) {
  const clock = new ManualClock(0);
  const ledger = await make(clock);
  const alice = await ledger.openWallet("alice", [xaf(10_000n), usd(5_000n)]);
  const revenue = ledger.openAccount("revenue", "XAF");
  return { clock, ledger, alice, revenue };
}

function unwrap<T, E>(r: Result<T, E>): T {
  if (r.tag !== "Ok") {
    throw new Error(`expected Ok, got ${JSON.stringify(r.error)}`);
  }
  return r.value;
}

/** Every transaction balances, per currency. */
async function balanced(ledger: TestLedger): Promise<void> {
  const sums = new Map<string, bigint>();
  for (const e of await ledger.entries()) {
    const k = `${e.tx}|${e.currency}`;
    sums.set(k, (sums.get(k) ?? 0n) + e.delta);
  }
  for (const [k, total] of sums) {
    expect(total, k).toBe(0n);
  }
}

async function sent(ledger: TestLedger, hold: Hold, binding = "mtn"): Promise<void> {
  await ledger.markPending(hold, { binding, key: `key-${hold.id}`, requestHash: "rh" });
}

/** What the suite needs to know about a ledger. */
export interface LedgerTraits {
  /**
   * Whether transactions run one at a time in wall-clock order: true in memory and on PGlite's
   * single connection. A pool of real Postgres connections runs them concurrently, and
   * guarantees only `SERIALIZABLE` results (ADR-0035).
   */
  readonly oneAtATime: boolean;
}

/** Runs the whole suite against the ledgers `make` builds, one per test. */
export function conformance(
  name: string,
  make: (clock: ManualClock) => Promise<TestLedger>,
  traits: LedgerTraits = { oneAtATime: true },
): void {
  const setup = () => setupWith(make);

  describe(name, () => {
  describe("holds", () => {
    it("reserve, send and post: the funds leave to the rail", async () => {
      const { ledger, alice } = await setup();
      const hold = unwrap(await ledger.reserve(alice, xaf(3_000n), { expiresAt }));
      expect(await ledger.balance(alice, "XAF")).toEqual(xaf(7_000n));
      await sent(ledger, hold);
      expect(await ledger.state(hold)).toBe("Pending");
      await ledger.post(hold, issueReceipt(hold.id, "ref1", xaf(3_000n)));
      expect(await ledger.state(hold)).toBe("Posted");
      expect(await ledger.raw("outbound:mtn", "XAF")).toBe(3_000n);
      await balanced(ledger);
    });

    it("refuses to reserve more than the wallet has", async () => {
      const { ledger, alice } = await setup();
      const r = await ledger.reserve(alice, xaf(10_001n), { expiresAt });
      expect(r).toEqual({
        tag: "Err",
        error: { reason: "insufficient_funds", requested: xaf(10_001n), available: xaf(10_000n) },
      });
    });

    it("voids with evidence from Pending, or with a reason from Reserved", async () => {
      const { ledger, alice } = await setup();
      const a = unwrap(await ledger.reserve(alice, xaf(1_000n), { expiresAt }));
      await ledger.void(a, "customer cancelled");
      const b = unwrap(await ledger.reserve(alice, xaf(1_000n), { expiresAt }));
      await sent(ledger, b);
      await expect(ledger.void(b, "no evidence")).rejects.toThrow(NolosInternalError);
      await ledger.void(b, issueAbort(b.id, "failed"));
      expect(await ledger.balance(alice, "XAF")).toEqual(xaf(10_000n));
      await balanced(ledger);
    });

    it("accepts evidence only for its own hold, and only once", async () => {
      const { ledger, alice } = await setup();
      const a = unwrap(await ledger.reserve(alice, xaf(100n), { expiresAt }));
      const b = unwrap(await ledger.reserve(alice, xaf(100n), { expiresAt }));
      await sent(ledger, a);
      await sent(ledger, b);
      const receipt = issueReceipt(a.id, "r", xaf(100n));
      await expect(ledger.post(b, receipt)).rejects.toThrow("used with hold");
      await ledger.post(a, receipt);
      await ledger.markPending(unwrap(await ledger.reserve(alice, xaf(1n), { expiresAt })), {
        binding: "mtn",
        key: "k2",
        requestHash: "h",
      });
      await expect(ledger.post(a, receipt)).rejects.toThrow(NolosInternalError);
    });

    it("enforces the typestate: post needs Pending, capture and split need Reserved", async () => {
      const { ledger, alice } = await setup();
      const hold = unwrap(await ledger.reserve(alice, xaf(100n), { expiresAt }));
      await expect(ledger.post(hold, issueReceipt(hold.id, "r", xaf(100n)))).rejects.toThrow("is Reserved");
      await sent(ledger, hold);
      await expect(ledger.capture(hold)).rejects.toThrow("is Pending");
      await expect(ledger.splitBy(hold, [xaf(100n)])).rejects.toThrow("is Pending");
      await expect(ledger.markPending(hold, { binding: "mtn", key: "k", requestHash: "h" })).rejects.toThrow();
    });

    it("captures into Money, which is credited once", async () => {
      const { ledger, alice, revenue } = await setup();
      const hold = unwrap(await ledger.reserve(alice, xaf(400n), { expiresAt }));
      const money = await ledger.capture(hold);
      await ledger.credit(revenue, money);
      expect(await ledger.balance(revenue, "XAF")).toEqual(xaf(400n));
      await expect(ledger.credit(revenue, money)).rejects.toThrow("already used");
      await expect(ledger.credit(ledger.openAccount("usd", "USD"), await ledger.mint(xaf(1n)))).rejects.toThrow(
        "credited to a USD account",
      );
      await balanced(ledger);
    });

    it("splits a hold into parts that must add up", async () => {
      const { ledger, alice } = await setup();
      const pool = unwrap(await ledger.reserve(alice, xaf(900n), { expiresAt }));
      await expect(ledger.splitBy(pool, [xaf(500n), xaf(500n)])).rejects.toThrow(SplitFailed);
      expect(await ledger.state(pool)).toBe("Reserved");
      const parts = await ledger.splitBy(pool, [xaf(400n), xaf(500n)]);
      expect(await ledger.state(pool)).toBe("Split");
      await ledger.void(parts[0] as Hold, "unused");
      expect(await ledger.balance(alice, "XAF")).toEqual(xaf(9_500n));
      await balanced(ledger);
    });

    it("expires only a hold that was never sent, after its expiry", async () => {
      const { ledger, alice, clock } = await setup();
      const kept = unwrap(await ledger.reserve(alice, xaf(100n), { expiresAt }));
      const sentHold = unwrap(await ledger.reserve(alice, xaf(100n), { expiresAt }));
      await sent(ledger, sentHold);
      await expect(ledger.expire(kept)).rejects.toThrow("has not expired");
      clock.advance(expiresAt);
      await expect(ledger.expire(sentHold)).rejects.toThrow("is Pending");
      await ledger.expire(kept);
      expect(await ledger.state(kept)).toBe("Expired");
      expect(await ledger.balance(alice, "XAF")).toEqual(xaf(9_900n));
    });

    it("puts money back on hold in a house account", async () => {
      const { ledger, revenue } = await setup();
      const hold = await ledger.holdFunds(revenue, await ledger.mint(xaf(250n)), { expiresAt });
      await ledger.void(hold, "not needed");
      expect(await ledger.balance(revenue, "XAF")).toEqual(xaf(250n));
    });
  });

  describe("non-final failures (A1′, ADR-0064)", () => {
    it("records the first failure report of a key once, and keeps its time", async () => {
      const { clock, ledger, alice } = await setup();
      const hold = unwrap(await ledger.reserve(alice, xaf(1_000n), { expiresAt }));
      await sent(ledger, hold);
      expect(await ledger.firstAbortAt("mtn", `key-${hold.id}`)).toBeUndefined();
      clock.advance(5_000);
      expect(await ledger.abortReported("mtn", `key-${hold.id}`, clock.now())).toEqual({
        holdId: hold.id,
        firstAt: 5_000,
        recorded: true,
      });
      clock.advance(7_000);
      // A later report keeps the first one's time: the clock does not restart.
      expect(await ledger.abortReported("mtn", `key-${hold.id}`, clock.now())).toEqual({
        holdId: hold.id,
        firstAt: 5_000,
        recorded: false,
      });
      expect(await ledger.firstAbortAt("mtn", `key-${hold.id}`)).toBe(5_000);
      // A key no write-ahead bound has nothing to record on.
      expect(await ledger.abortReported("mtn", "never-bound", clock.now())).toBeUndefined();
      expect(await ledger.firstAbortAt("mtn", "never-bound")).toBeUndefined();
    });

    it("rolls a first report back with its transaction", async () => {
      const { clock, ledger, alice } = await setup();
      const hold = unwrap(await ledger.reserve(alice, xaf(1_000n), { expiresAt }));
      await sent(ledger, hold);
      await expect(
        ledger.transaction(async (tx) => {
          await tx.abortReported("mtn", `key-${hold.id}`, clock.now());
          throw new Error("rolled back");
        }),
      ).rejects.toThrow("rolled back");
      expect(await ledger.firstAbortAt("mtn", `key-${hold.id}`)).toBeUndefined();
    });
  });

  describe("collections and deposits", () => {
    it("count a deposit up to the expected amount, and the rest is unattributed", async () => {
      const { ledger } = await setup();
      const c = await ledger.expect("mtn", xaf(1_000n), { expiresAt });
      await ledger.markPending(c, { binding: "mtn", key: "k", requestHash: "h" });
      const d = await ledger.recordDeposit("mtn", "rail-1", xaf(1_200n), "k");
      expect(d).toEqual({ collection: c.id, attributed: xaf(1_000n), unattributed: xaf(200n) });
      expect(await ledger.unattributedOf("mtn")).toEqual([{ binding: "mtn", currency: "XAF", minor: 200n, railRef: "rail-1" }]);
      const money = await ledger.post(c, issueReceipt(c.id, "r", xaf(1_000n)));
      expect(money.amount).toEqual(xaf(1_000n));
      await balanced(ledger);
    });

    it("record the same deposit once", async () => {
      const { ledger } = await setup();
      const first = await ledger.recordDeposit("mtn", "rail-9", xaf(50n), undefined);
      expect(await ledger.recordDeposit("mtn", "rail-9", xaf(50n), undefined)).toEqual(first);
      expect(await ledger.raw("K:mtn", "XAF")).toBe(50n);
      await expect(ledger.recordDeposit("mtn", "rail-9", xaf(51n), undefined)).rejects.toThrow("changed");
    });

    it("credit each deposit to the collection its key names, in any order (ADR-0049)", async () => {
      // The P0 the soundness suite found: two open collections on one binding, deposits in
      // reverse order. Matching by the oldest open collection credited b's deposit to a.
      const { ledger } = await setup();
      const a = await ledger.expect("mtn", xaf(100n), { expiresAt });
      const b = await ledger.expect("mtn", xaf(100n), { expiresAt });
      await ledger.markPending(a, { binding: "mtn", key: "ka", requestHash: "ha" });
      await ledger.markPending(b, { binding: "mtn", key: "kb", requestHash: "hb" });
      expect(await ledger.recordDeposit("mtn", "rb", xaf(100n), "kb")).toEqual({
        collection: b.id,
        attributed: xaf(100n),
        unattributed: xaf(0n),
      });
      expect(await ledger.collectionDeposit(a.id)).toEqual({ expected: xaf(100n), deposited: xaf(0n) });
      expect(await ledger.collectionDeposit(b.id)).toEqual({ expected: xaf(100n), deposited: xaf(100n) });
      expect(await ledger.recordDeposit("mtn", "ra", xaf(100n), "ka")).toEqual({
        collection: a.id,
        attributed: xaf(100n),
        unattributed: xaf(0n),
      });
      // Each posts against its own deposit; no exception, nothing unattributed.
      await ledger.post(b, issueReceipt(b.id, "rb", xaf(100n)));
      await ledger.post(a, issueReceipt(a.id, "ra", xaf(100n)));
      expect(await ledger.unattributedOf("mtn")).toEqual([]);
      expect((await ledger.escalations()).filter((e) => e.kind === "exception")).toEqual([]);
      await balanced(ledger);
    });

    it("never guess a collection for a deposit with no key, or a key naming none open (ADR-0049)", async () => {
      const { ledger } = await setup();
      const c = await ledger.expect("mtn", xaf(100n), { expiresAt });
      await ledger.markPending(c, { binding: "mtn", key: "kc", requestHash: "h" });
      expect(await ledger.recordDeposit("mtn", "r1", xaf(100n), undefined)).toEqual({ attributed: xaf(0n), unattributed: xaf(100n) });
      expect(await ledger.recordDeposit("mtn", "r2", xaf(100n), "other")).toEqual({ attributed: xaf(0n), unattributed: xaf(100n) });
      expect(await ledger.recordDeposit("orange", "r3", xaf(100n), "kc")).toEqual({ attributed: xaf(0n), unattributed: xaf(100n) });
      expect(await ledger.collectionDeposit(c.id)).toEqual({ expected: xaf(100n), deposited: xaf(0n) });
      expect(await ledger.unattributedOf("mtn")).toHaveLength(2);
      await balanced(ledger);
    });

    it("post a collection only once its deposit arrived", async () => {
      const { ledger } = await setup();
      const c = await ledger.expect("mtn", xaf(500n), { expiresAt });
      await ledger.markPending(c, { binding: "mtn", key: "k", requestHash: "h" });
      await expect(ledger.post(c, issueReceipt(c.id, "r", xaf(500n)))).rejects.toThrow("not received");
    });

    it("refuse a collection sent through another binding", async () => {
      const { ledger } = await setup();
      const c = await ledger.expect("mtn", xaf(500n), { expiresAt });
      await expect(ledger.markPending(c, { binding: "orange", key: "k", requestHash: "h" })).rejects.toThrow(
        "belongs to mtn",
      );
    });

    it("settle only what is neither owed nor unattributed", async () => {
      const { ledger } = await setup();
      const c = await ledger.expect("mtn", xaf(300n), { expiresAt });
      await ledger.markPending(c, { binding: "mtn", key: "k", requestHash: "h" });
      await ledger.recordDeposit("mtn", "a", xaf(300n), "k");
      await ledger.recordDeposit("mtn", "b", xaf(100n), "k"); // its collection is full: U(K)
      // W(K) = 400, owed = 300 (Pending), U = 100: nothing is free.
      const r = await ledger.settle("mtn", xaf(1n));
      expect(r.tag).toBe("Err");
      await ledger.post(c, issueReceipt(c.id, "r", xaf(300n)));
      expect((await ledger.settle("mtn", xaf(1n))).tag).toBe("Err");
      await balanced(ledger);
    });
  });

  describe("conversion", () => {
    function quoted(max = usd(100_00n), expires = 60_000) {
      return issueQuote("USD", "XAF", Decimal.parse("600.5"), expires, max);
    }

    it("converts against the FX desk, with the dust in the source currency", async () => {
      const { ledger, alice } = await setup();
      await ledger.fundDesk(xaf(1_000_000n));
      const money = await ledger.capture(unwrap(await ledger.reserve(alice, usd(1_01n), { expiresAt })));
      const r = await ledger.convert(money, quoted(), "down");
      const [converted, dust] = unwrap(r);
      // 1.01 USD × 600.5 = 606.505 XAF, rounded down to 606 XAF.
      expect(converted.amount).toEqual(xaf(606n));
      // 606 XAF buys back ⌈606 / 600.5⌉ = 1.01 USD, so no dust is left.
      expect(dust.amount).toEqual(usd(0n));
      expect(await ledger.raw("desk", "USD")).toBe(1_01n);
      await balanced(ledger);
    });

    it("hands the money back when the quote expired, is exceeded, or the desk is short", async () => {
      const { ledger, clock } = await setup();
      const m = await ledger.mint(usd(10_00n));
      expect(await ledger.convert(m, quoted(), "down")).toMatchObject({
        tag: "Err",
        error: [{ reason: "fx_desk_short" }, m],
      });
      expect(isSpent(m)).toBe(false);
      await ledger.fundDesk(xaf(1_000_000n));
      expect(await ledger.convert(m, quoted(usd(1_00n)), "down")).toMatchObject({
        error: [{ reason: "quote_max_exceeded" }, m],
      });
      clock.advance(60_001);
      expect(await ledger.convert(m, quoted(), "down")).toMatchObject({
        error: [{ reason: "quote_expired" }, m],
      });
    });

    it("uses a quote once", async () => {
      const { ledger } = await setup();
      await ledger.fundDesk(xaf(1_000_000n));
      const q = quoted();
      unwrap(await ledger.convert(await ledger.mint(usd(1_00n)), q, "down"));
      await expect(ledger.convert(await ledger.mint(usd(1_00n)), q, "down")).rejects.toThrow("already used");
    });
  });

  describe("escalation", () => {
    it("moves escalated money to suspense, as a record", async () => {
      const { ledger } = await setup();
      const e = await ledger.escalate(await ledger.mint(xaf(70n)));
      expect(e.kind).toBe("suspense");
      expect(await ledger.raw("suspense", "XAF")).toBe(70n);
    });

    it("escalates a hold with its evidence, and a plain probe alone", async () => {
      const { ledger, alice } = await setup();
      const hold = unwrap(await ledger.reserve(alice, xaf(10n), { expiresAt }));
      await sent(ledger, hold);
      await ledger.escalate(hold, issueAbort(hold.id, "late"));
      expect(await ledger.state(hold)).toBe("Escalated");
      expect((await ledger.escalate(issueProbe<number>("mtn", "k"))).kind).toBe("probe");
      expect(await ledger.escalations()).toHaveLength(2);
    });
  });

  describe("transactions", () => {
    it("undo everything, money and evidence included, when they throw", async () => {
      const { ledger, alice, revenue } = await setup();
      const money = await ledger.mint(xaf(500n));
      const hold = unwrap(await ledger.reserve(alice, xaf(100n), { expiresAt }));
      await sent(ledger, hold);
      const receipt = issueReceipt(hold.id, "r", xaf(100n));
      await expect(
        ledger.transaction(async (tx) => {
          await tx.credit(revenue, money);
          await tx.post(hold, receipt);
          throw new Error("crash");
        }),
      ).rejects.toThrow("crash");
      expect(await ledger.balance(revenue, "XAF")).toEqual(xaf(0n));
      expect(await ledger.state(hold)).toBe("Pending");
      expect(isSpent(money)).toBe(false);
      await ledger.post(hold, receipt);
      await ledger.credit(revenue, money);
      await balanced(ledger);
    });

    it.runIf(traits.oneAtATime)("keep their work when they succeed, and run one at a time", async () => {
      const { ledger, alice, revenue } = await setup();
      const coin = await ledger.mint(xaf(1n));
      const order: string[] = [];
      let started = (): void => undefined;
      const running = new Promise<void>((r) => (started = r));
      const first = ledger.transaction(async (tx) => {
        order.push("first starts");
        started();
        await new Promise((r) => setTimeout(r, 5));
        await tx.credit(revenue, coin);
        order.push("first ends");
      });
      // Called while the first transaction is open: it must wait, not join it.
      await running;
      const outside = ledger.reserve(alice, xaf(1n), { expiresAt }).then(() => order.push("outside"));
      const second = ledger.transaction(async () => {
        order.push("second");
      });
      await Promise.all([first, outside, second]);
      expect(order.indexOf("first ends")).toBeLessThan(order.indexOf("outside"));
      expect(order.indexOf("first ends")).toBeLessThan(order.indexOf("second"));
      expect(await ledger.balance(revenue, "XAF")).toEqual(xaf(1n));
    });

    it("never let a call made outside a transaction join it", async () => {
      const { ledger, alice } = await setup();
      let started = (): void => undefined;
      const running = new Promise<void>((r) => (started = r));
      const first = ledger.transaction(async () => {
        started();
        await new Promise((r) => setTimeout(r, 5));
        throw new Error("the first transaction rolls back");
      });
      await running;
      // Had it joined the first transaction, the rollback would undo it.
      const outside = ledger.reserve(alice, xaf(1n), { expiresAt });
      await expect(first).rejects.toThrow();
      const r = await outside;
      expect(r.tag).toBe("Ok");
      if (r.tag === "Ok") {
        expect(await ledger.state(r.value)).toBe("Reserved");
      }
      expect(await ledger.balance(alice, "XAF")).toEqual(xaf(9_999n));
    });
  });

  describe("conservation", () => {
    it("holds over a long random run", async () => {
      // A deterministic generator: no Math.random, so a failure replays.
      let seed = 12345n;
      const next = (n: bigint) => {
        seed = (seed * 6364136223846793005n + 1442695040888963407n) % 2n ** 64n;
        return seed % n;
      };
      const { ledger, alice, revenue } = await setup();
      const holds: Hold[] = [];
      const money: Money[] = [];
      for (let i = 0; i < 400; i += 1) {
        const step = next(5n);
        if (step === 0n) {
          const r = await ledger.reserve(alice, xaf(next(300n) + 1n), { expiresAt });
          if (r.tag === "Ok") holds.push(r.value);
        } else if (step === 1n && holds.length > 0) {
          money.push(await ledger.capture(holds.pop() as Hold));
        } else if (step === 2n && holds.length > 0) {
          await ledger.void(holds.pop() as Hold, "random");
        } else if (step === 3n && money.length > 0) {
          await ledger.credit(next(2n) === 0n ? revenue : alice, money.pop() as Money);
        } else if (step === 4n && money.length > 1) {
          money.push(Money.merge(money.pop() as Money, money.pop() as Money));
        }
      }
      await balanced(ledger);
      const held = money.reduce((a, m) => a + m.amount.minor, 0n);
      expect(await ledger.raw("custody", "XAF")).toBe(held);
      const outstanding = holds.reduce((a, h) => a + h.amount.minor, 0n);
      const total =
        (await ledger.balance(alice, "XAF")).minor + (await ledger.balance(revenue, "XAF")).minor + held + outstanding;
      expect(total).toBe(10_000n);
    });
  });

    describe("concurrency", () => {
      it("binds a key to one hold", async () => {
        const { ledger, alice } = await setup();
        const a = unwrap(await ledger.reserve(alice, xaf(1n), { expiresAt }));
        const b = unwrap(await ledger.reserve(alice, xaf(1n), { expiresAt }));
        const c = unwrap(await ledger.reserve(alice, xaf(1n), { expiresAt }));
        expect(await ledger.markPending(a, { binding: "mtn", key: "same", requestHash: "h" })).toBe("pending");
        // ADR-0044 decision 5: reported, not bound, and the hold can be voided with the abort.
        expect(await ledger.markPending(b, { binding: "mtn", key: "same", requestHash: "h" })).toBe("duplicate");
        expect(await ledger.state(b)).toBe("Pending");
        await ledger.void(b, issueAbort(b.id, "DuplicateKey"));
        expect(await ledger.state(b)).toBe("Voided");
        expect(await ledger.markPending(c, { binding: "orange", key: "same", requestHash: "h" })).toBe("pending");
      });

      it("expiry cannot race the write-ahead: one wins, and money is conserved", async () => {
        const { ledger, alice, clock } = await setup();
        const holds: Hold[] = [];
        for (let i = 0; i < 12; i += 1) {
          holds.push(unwrap(await ledger.reserve(alice, xaf(100n), { expiresAt: 10 })));
        }
        clock.advance(10);
        const outcomes = await Promise.all(
          holds.map(async (hold, i) => {
            const [expired, pending] = await Promise.allSettled([
              ledger.expire(hold),
              ledger.markPending(hold, { binding: "mtn", key: `race-${i}`, requestHash: "h" }),
            ]);
            return { hold, expired, pending };
          }),
        );
        let returned = 0n;
        for (const { hold, expired, pending } of outcomes) {
          const won = [expired, pending].filter((r) => r.status === "fulfilled");
          expect(won, hold.id).toHaveLength(1);
          const lost = [expired, pending].find((r) => r.status === "rejected");
          expect(lost?.status === "rejected" && lost.reason).toBeInstanceOf(NolosInternalError);
          const state = await ledger.state(hold);
          expect(state).toBe(expired.status === "fulfilled" ? "Expired" : "Pending");
          if (state === "Expired") {
            returned += 100n;
          }
        }
        expect(await ledger.balance(alice, "XAF")).toEqual(xaf(10_000n - 1_200n + returned));
        await balanced(ledger);
      });
    });
  });
}
