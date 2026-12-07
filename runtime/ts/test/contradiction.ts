// P1.4 (ADR-0062 D16, D17; ADR-0065) on every storage: a rail report that contradicts the final
// answer the ledger holds for its key opens one `rail_contradiction` exception, journaled in the
// same transaction, pages once, and moves no money. From a report (as a callback will make it)
// and from a lookup (`HttpRail.status`). A crash between detecting it and recording it records
// nothing, and the next report records it once.
import { describe, expect, it } from "vitest";

import { connect } from "../../../tests/codegen/ts/out/non_final_abort/rails/gsma_nf.js";
import { Amount, ledgerAborts, ledgerReports, ManualClock, RAIL_CONTRADICTION } from "../src/index.js";
import type { Hold, JournalSink, RailContradiction, ReportedFate, WalletRef } from "../src/index.js";
import { issueAbort, issueHoldProbe, issueReceipt } from "../src/internal.js";
import type { MakeStorage, Storage } from "./durable.js";

const BINDING = "pay::Momo";
const START = 1_000;
const xaf = (n: bigint) => Amount.of(n, "XAF");

/** The process stops here. */
class Crash extends Error {}

/** `j`, whose next `rail_contradiction` entry crashes the process instead (once `armed`). */
function crashing(j: JournalSink, crash: { armed: boolean }): JournalSink {
  const wrap = (s: JournalSink): JournalSink => ({
    emit: async (kind, payload) => {
      if (crash.armed && kind === RAIL_CONTRADICTION) {
        crash.armed = false;
        throw new Crash("crashed before the contradiction was recorded");
      }
      return s.emit(kind, payload);
    },
  });
  return { emit: wrap(j).emit, within: (tx) => wrap(j.within?.(tx) ?? j) };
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
    const pages: RailContradiction[] = [];
    const crash = { armed: false };
    const log = ledgerReports(a.ledger, crashing(a.journal, crash), clock, (c) => {
      pages.push(c);
    });
    const contradictions = async () =>
      (await a.ledger.escalations()).filter((e) => e.kind === "exception" && (e.context as { cause?: string }).cause === RAIL_CONTRADICTION);
    const entries = async () => (await a.kinds()).filter((k) => k === RAIL_CONTRADICTION);
    return { a, clock, hold, w, pages, crash, log, contradictions, entries };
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
      expect(await t.contradictions()).toHaveLength(1);
      expect(await t.entries()).toHaveLength(1);
      expect(t.pages).toEqual([
        { binding: BINDING, key: "k1", holdId: t.hold.id, final: "Aborted", reported: "Committed", at: START + 5_000, escalation: e?.id },
      ]);
      expect(await t.a.ledger.state(t.hold)).toBe("Voided");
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
      expect(await t.contradictions()).toHaveLength(1);
      expect(await t.entries()).toHaveLength(1);
      expect(t.pages).toHaveLength(1);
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
      expect(t.pages).toHaveLength(0);
    });

    it("records nothing when the process crashes between detecting and recording, and once on the next report", async () => {
      const t = await setup();
      t.crash.armed = true;
      await expect(t.log.reported(BINDING, "k1", "Committed")).rejects.toThrow(Crash);
      expect(await t.contradictions()).toHaveLength(0);
      expect(await t.entries()).toHaveLength(0);
      expect(t.pages).toHaveLength(0);
      // The rail reports it again (a callback is retried; a lookup asks again).
      expect(await t.log.reported(BINDING, "k1", "Committed")).toBeDefined();
      expect(await t.contradictions()).toHaveLength(1);
      expect(await t.entries()).toHaveLength(1);
      expect(t.pages).toHaveLength(1);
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
