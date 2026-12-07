// P1.4 (ADR-0062 D16, D17; ADR-0065) on every storage: a rail report that contradicts the final
// answer the ledger holds for its key opens one `rail_contradiction` exception, journals it and
// writes its page to the outbox in the same transaction, and moves no money. The page is sent
// after commit and delivered exactly once under `page:<escalation id>`, whatever point the
// process crashes at: a page a crashed process left is sent by the scheduler's next pass. From a
// report (as a callback will make it) and from a lookup (`HttpRail.status`).
import { describe, expect, it } from "vitest";

import { connect } from "../../../tests/codegen/ts/out/non_final_abort/rails/gsma_nf.js";
import { Amount, DeferScheduler, ledgerAborts, ledgerReports, ManualClock, pageId, RAIL_CONTRADICTION } from "../src/index.js";
import type { Hold, JournalSink, Ledger, Pager, ReportedFate, WalletRef } from "../src/index.js";
import { issueAbort, issueHoldProbe, issueReceipt } from "../src/internal.js";
import type { MakeStorage, Storage } from "./durable.js";
const BINDING = "pay::Momo";
const START = 1_000;
const xaf = (n: bigint) => Amount.of(n, "XAF");

/** The process stops here. */
class Crash extends Error {}

/** Where the process crashes, once. */
type CrashPoint = "entry" | "page_write" | "before_delivery" | "after_delivery" | undefined;

/** `j`, whose `rail_contradiction` entry crashes the process at `entry`. */
function crashingJournal(j: JournalSink, at: { point: CrashPoint }): JournalSink {
  const wrap = (s: JournalSink): JournalSink => ({
    emit: async (kind, payload) => {
      if (at.point === "entry" && kind === RAIL_CONTRADICTION) {
        at.point = undefined;
        throw new Crash("crashed writing the entry");
      }
      return s.emit(kind, payload);
    },
  });
  return { emit: wrap(j).emit, within: (tx) => wrap(j.within?.(tx) ?? j) };
}

/** `ledger`, whose transactions' `writePage` crashes the process at `page_write`. */
function crashingLedger(ledger: Ledger, at: { point: CrashPoint }): Ledger {
  const tx = (t: Ledger): Ledger =>
    new Proxy(t, {
      get(target, prop) {
        if (prop === "writePage" && at.point === "page_write") {
          return async () => {
            at.point = undefined;
            throw new Crash("crashed writing the page");
          };
        }
        const v = Reflect.get(target, prop, target) as unknown;
        return typeof v === "function" ? (v as (...a: unknown[]) => unknown).bind(target) : v;
      },
    });
  return new Proxy(ledger, {
    get(target, prop) {
      if (prop === "transaction") {
        return <T>(fn: (l: Ledger) => Promise<T>) => target.transaction((t) => fn(tx(t)));
      }
      const v = Reflect.get(target, prop, target) as unknown;
      return typeof v === "function" ? (v as (...a: unknown[]) => unknown).bind(target) : v;
    },
  });
}

/** A pager that dedupes on the id, as the pilot's must, and crashes once at `at.point`. */
class TestPager implements Pager {
  readonly attempts: string[] = [];
  readonly delivered = new Map<string, string>();
  constructor(private readonly at: { point: CrashPoint }) {}
  async page(id: string, text: string): Promise<void> {
    this.attempts.push(id);
    if (this.at.point === "before_delivery") {
      this.at.point = undefined;
      throw new Crash("crashed before the page was delivered");
    }
    if (!this.delivered.has(id)) this.delivered.set(id, text);
    if (this.at.point === "after_delivery") {
      this.at.point = undefined;
      throw new Crash("crashed before the page was recorded sent");
    }
  }
}

export function contradictionSuite(name: string, make: MakeStorage): void {
  /** A hold of 3,000 XAF sent under `key`, and its final answer: voided or posted. */
  async function sent(s: Storage, key: string, final: ReportedFate): Promise<{ hold: Hold; w: WalletRef }> {
    const w = await s.ledger.openWallet(`w-${key}`, [xaf(10_000n)]);
    const r = await s.ledger.reserve(w, xaf(3_000n), { expiresAt: START + 3_600_000 });
    if (r.tag !== "Ok") throw new Error("insufficient");
    const hold = r.value;
    await s.ledger.markPending(hold, { binding: BINDING, key, requestHash: `h-${key}` });
    if (final === "Aborted") await s.ledger.void(hold, issueAbort(hold.id, "declined"));
    else await s.ledger.post(hold, issueReceipt(hold.id, `ref-${key}`, hold.amount));
    return { hold, w };
  }

  async function setup(final: ReportedFate = "Aborted") {
    const clock = new ManualClock(START);
    const { a } = await make(clock);
    const { hold, w } = await sent(a, "k1", final);
    const at: { point: CrashPoint } = { point: undefined };
    const pager = new TestPager(at);
    const log = ledgerReports(crashingLedger(a.ledger, at), crashingJournal(a.journal, at), clock, pager);
    // The next process's scheduler: its pass sends what a crashed process left in the outbox.
    const next = new DeferScheduler<never>({
      store: a.defers,
      segments: {} as never,
      runtime: () => ({ ledger: a.ledger, clock }) as never,
      workerId: "next",
      pager,
    });
    const contradictions = async () =>
      (await a.ledger.escalations()).filter((e) => e.kind === "exception" && (e.context as { cause?: string }).cause === RAIL_CONTRADICTION);
    const entries = async () => (await a.kinds()).filter((k) => k === RAIL_CONTRADICTION);
    return { a, clock, hold, w, at, pager, log, next, contradictions, entries };
  }

  /** One exception, one entry, one page in the outbox, sent, and delivered once. */
  async function once(t: Awaited<ReturnType<typeof setup>>) {
    const [e] = await t.contradictions();
    expect(await t.contradictions()).toHaveLength(1);
    expect(await t.entries()).toHaveLength(1);
    expect([...t.pager.delivered.keys()]).toEqual([pageId(e?.id ?? "?")]);
    expect(await t.a.ledger.unsentPages()).toEqual([]);
    expect(await t.a.ledger.state(t.hold)).toBe("Voided");
  }

  describe(name, () => {
    it("opens one exception for a commit reported on a voided hold, journals and pages it, and moves nothing", async () => {
      const t = await setup();
      const before = await t.a.ledger.entries();
      t.clock.advance(5_000);
      const e = await t.log.reported(BINDING, "k1", "Committed");
      expect(e?.kind).toBe("exception");
      expect(e?.context).toEqual({
        cause: RAIL_CONTRADICTION,
        holdId: t.hold.id,
        detail: { binding: BINDING, key: "k1", final: "Aborted", reported: "Committed", at: START + 5_000 },
      });
      await once(t);
      // The page says what the entry says, under the exception's id.
      expect(JSON.parse(t.pager.delivered.get(pageId(e?.id ?? "?")) ?? "null")).toEqual({
        binding: BINDING,
        key: "k1",
        holdId: t.hold.id,
        final: "Aborted",
        reported: "Committed",
        at: START + 5_000,
      });
      expect((await t.a.ledger.entries()).length).toBe(before.length);
      expect((await t.a.ledger.balance(t.w, "XAF")).toString()).toBe(xaf(10_000n).toString());
    });

    it("opens one exception for a failure reported on a posted hold", async () => {
      const t = await setup("Committed");
      const e = await t.log.reported(BINDING, "k1", "Aborted");
      expect((e?.context as { detail: object }).detail).toMatchObject({ final: "Committed", reported: "Aborted" });
      expect(await t.contradictions()).toHaveLength(1);
      expect(await t.a.ledger.state(t.hold)).toBe("Posted");
    });

    it("opens one exception, one entry and one page for the same contradiction reported twice (D17)", async () => {
      const t = await setup();
      expect(await t.log.reported(BINDING, "k1", "Committed")).toBeDefined();
      t.clock.advance(60_000);
      expect(await t.log.reported(BINDING, "k1", "Committed")).toBeUndefined();
      await once(t);
      expect(t.pager.attempts).toHaveLength(1);
    });

    it("records nothing for a report that agrees, an open hold or an unknown key", async () => {
      const t = await setup();
      expect(await t.log.reported(BINDING, "k1", "Aborted")).toBeUndefined();
      expect(await t.log.reported(BINDING, "nobody", "Committed")).toBeUndefined();
      const w = await t.a.ledger.openWallet("w-open", [xaf(10_000n)]);
      const r = await t.a.ledger.reserve(w, xaf(1_000n), { expiresAt: START + 3_600_000 });
      if (r.tag !== "Ok") throw new Error("insufficient");
      await t.a.ledger.markPending(r.value, { binding: BINDING, key: "k-open", requestHash: "h-open" });
      expect(await t.log.reported(BINDING, "k-open", "Committed")).toBeUndefined();
      expect(await t.contradictions()).toHaveLength(0);
      expect(await t.entries()).toHaveLength(0);
      expect(await t.a.ledger.unsentPages()).toEqual([]);
      expect(t.pager.attempts).toHaveLength(0);
    });

    // A crash before the commit, at the entry or the page: nothing is recorded, nothing is paged,
    // and the rail's next report (a retried callback, another lookup) records and pages it once.
    for (const point of ["entry", "page_write"] as const) {
      it(`records and pages nothing when the process crashes at the ${point}, and once on the next report`, async () => {
        const t = await setup();
        t.at.point = point;
        await expect(t.log.reported(BINDING, "k1", "Committed")).rejects.toThrow(Crash);
        expect(await t.contradictions()).toHaveLength(0);
        expect(await t.entries()).toHaveLength(0);
        expect(await t.a.ledger.unsentPages()).toEqual([]);
        expect(t.pager.attempts).toHaveLength(0);
        await t.next.runDue();
        expect(t.pager.attempts).toHaveLength(0);
        expect(await t.log.reported(BINDING, "k1", "Committed")).toBeDefined();
        await once(t);
      });
    }

    // A crash after the commit: the page is in the outbox, and the next process's scheduler pass
    // sends it. Before delivery it is sent once; after delivery but before it was recorded sent,
    // it is sent again under the same id, and the pager's dedupe delivers it once.
    for (const point of ["before_delivery", "after_delivery"] as const) {
      it(`delivers the page exactly once when the process crashes ${point.replace("_", " ")}`, async () => {
        const t = await setup();
        t.at.point = point;
        await expect(t.log.reported(BINDING, "k1", "Committed")).rejects.toThrow(Crash);
        expect(await t.contradictions()).toHaveLength(1);
        expect(await t.entries()).toHaveLength(1);
        expect(await t.a.ledger.unsentPages()).toHaveLength(1);
        await t.next.runDue();
        await once(t);
        expect(t.pager.attempts).toHaveLength(2);
        // Later passes and reports send nothing more.
        await t.next.runDue();
        expect(await t.log.reported(BINDING, "k1", "Committed")).toBeUndefined();
        expect(t.pager.attempts).toHaveLength(2);
      });
    }

    it("sends nothing again after the page was recorded sent", async () => {
      const t = await setup();
      await t.log.reported(BINDING, "k1", "Committed");
      await t.next.runDue();
      await t.next.runDue();
      await once(t);
      expect(t.pager.attempts).toHaveLength(1);
    });

    it("checks a lookup's final answer: HttpRail.status on a voided hold whose rail committed", async () => {
      const t = await setup();
      const completed = async () => ({
        status: 200,
        text: async () =>
          JSON.stringify({ status: "completed", objectReference: "ref-k1", amount: "3000", serverCorrelationId: "s1" }),
      });
      const rail = connect(BINDING, {
        baseUrl: "https://gsma.test",
        fetch: completed,
        aborts: ledgerAborts(t.a.ledger, t.a.journal, t.clock),
        reports: t.log,
      }) as unknown as { status(p: unknown): Promise<{ tag: string }> };
      const out = await rail.status(issueHoldProbe(t.hold.id, BINDING, "k1", "credit", t.hold.amount, "ref-k1"));
      expect(out.tag).toBe("Committed");
      expect(await t.contradictions()).toHaveLength(1);
      expect(await t.entries()).toHaveLength(1);
      expect(await t.a.ledger.state(t.hold)).toBe("Voided");
    });
  });
}
