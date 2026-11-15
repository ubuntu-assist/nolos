// The DeferScheduler against any Postgres (`07` §3, ADR-0035).
import { describe, expect, it } from "vitest";

import { Amount, Journal, ManualClock } from "../src/index.js";
import type { Hold, Ledger } from "../src/index.js";
import { issueReceipt } from "../src/internal.js";
import { DeferScheduler, EscalationQueue, migrate, PostgresJournal, PostgresLedger } from "../src/postgres/index.js";
import type { Db, DeferArms, Status, StoredProbe } from "../src/postgres/index.js";

const xaf = (n: bigint) => Amount.of(n, "XAF");

/** A status source that answers what it is told, and counts the questions. */
class FakeStatus {
  answers: Status[] = [];
  asked = 0;
  async status(_: StoredProbe): Promise<Status> {
    this.asked += 1;
    return this.answers.shift() ?? { tag: "Unknown" };
  }
}

export function schedulerSuite(name: string, makeDb: (clock: ManualClock) => Promise<Db>): void {
  async function setup(leaseMs = 1_000) {
    const clock = new ManualClock(1_000);
    const db = await makeDb(clock);
    const ledger = new PostgresLedger(db, clock);
    const journal = new PostgresJournal(db, clock);
    const status = new FakeStatus();
    const runs: string[] = [];
    const arms: DeferArms = {
      async committed(tx: Ledger, captured: readonly unknown[], payload) {
        runs.push("committed");
        await tx.post(captured[0] as Hold, payload as never);
      },
      async aborted(tx: Ledger, captured: readonly unknown[]) {
        runs.push("aborted");
        await tx.escalate(captured[0] as Hold);
      },
      async timeout(tx: Ledger, captured: readonly unknown[]) {
        runs.push("timeout");
        await tx.escalate(captured[0] as Hold);
      },
    };
    const worker = (workerId: string) =>
      new DeferScheduler({ db, ledger, status, arms: { p2p_0: arms }, clock, journal, workerId, leaseMs });
    const alice = await ledger.openWallet("alice", [xaf(1_000n)]);
    const r = await ledger.reserve(alice, xaf(300n), { expiresAt: 100_000 });
    if (r.tag !== "Ok") throw new Error("no hold");
    const hold = r.value;
    // The flow: write-ahead, the rail says Unknown, and the defer is scheduled in one transaction.
    const a = worker("a");
    const id = await ledger.withTransaction(async (tx) => {
      await tx.markPending(hold, { binding: "mtn", key: "k1", requestHash: "h" });
      return a.schedule(tx, {
        deferId: "p2p_0",
        probe: { binding: "mtn", key: "k1", holdId: hold.id },
        captured: [hold, "a note", 7n],
        everyMs: 30_000,
        until: 600_000,
      });
    });
    return { clock, db, ledger, journal, status, runs, worker, a, id, hold, alice };
  }

  describe(name, () => {
    it("reschedules on Unknown, then runs the committed arm once, atomically with the row", async () => {
      const { clock, ledger, status, runs, a, id, hold } = await setup();
      expect((await a.row(id)).state).toBe("scheduled");
      expect(await a.runDue()).toMatchObject({ done: 0, rescheduled: 0 });
      clock.advance(30_000);
      expect(await a.runDue()).toMatchObject({ rescheduled: 1 });
      expect((await a.row(id)).nextRunAt).toBe(clock.now() + 30_000);
      clock.advance(30_000);
      status.answers.push({ tag: "Committed", value: issueReceipt(hold.id, "ref", xaf(300n)) });
      expect(await a.runDue()).toMatchObject({ done: 1 });
      expect(await a.row(id)).toMatchObject({ state: "done", arm: "committed", segmentIndex: 1 });
      expect(await ledger.state(hold)).toBe("Posted");
      clock.advance(60_000);
      expect(await a.runDue()).toMatchObject({ done: 0, rescheduled: 0 });
      expect(runs).toEqual(["committed"]);
    });

    // ADR-0040: in the window after a defer is scheduled, an interrupted invocation's retry may
    // escalate the hold. Its arm cannot post or void it: the row ends once, without the arm,
    // and the refusal is journaled against the escalation. It is never retried.
    for (const answer of ["committed", "timeout"] as const) {
      it(`ends the row once when the ${answer} arm finds its hold already escalated`, async () => {
        const { clock, ledger, journal, status, runs, a, id, hold } = await setup();
        const e = await ledger.escalate(hold, undefined, { reason: "interrupted_invocation", invocationId: "inv-1" });
        if (answer === "committed") {
          clock.advance(30_000);
          status.answers.push({ tag: "Committed", value: issueReceipt(hold.id, "ref", xaf(300n)) });
        } else {
          clock.advance(600_000);
        }
        expect(await a.runDue()).toMatchObject({ refused: 1, done: 0, rescheduled: 0 });
        expect(runs).toEqual([]);
        expect(await a.row(id)).toMatchObject({ state: "done", arm: answer, segmentIndex: 0, refused: true });
        expect(await ledger.state(hold)).toBe("Escalated");
        const refused = (await journal.entries()).filter((j) => j.kind === "defer_refused");
        expect(refused).toHaveLength(1);
        expect(refused[0]?.payload).toMatchObject({
          defer: id,
          arm: answer,
          reason: "hold_already_escalated",
          holds: [{ holdId: hold.id, escalation: e.id }],
        });
        // Never again: no lease, no status question, no second journal entry.
        const asked = status.asked;
        for (let i = 0; i < 3; i += 1) {
          clock.advance(60_000);
          expect(await a.runDue()).toMatchObject({ done: 0, rescheduled: 0, refused: 0, lost: 0 });
        }
        expect(status.asked).toBe(asked);
        expect((await journal.entries()).filter((j) => j.kind === "defer_refused")).toHaveLength(1);
      });
    }

    it("runs the timeout arm at until, without asking", async () => {
      const { clock, ledger, status, runs, a, id, hold } = await setup();
      clock.advance(600_000);
      expect(await a.runDue()).toMatchObject({ done: 1 });
      expect(status.asked).toBe(0);
      expect(runs).toEqual(["timeout"]);
      expect(await a.row(id)).toMatchObject({ arm: "timeout" });
      expect(await ledger.state(hold)).toBe("Escalated");
    });

    it("gives the arm what the defer captured", async () => {
      const { clock, db, status, hold, ledger, journal } = await setup();
      let seen: readonly unknown[] = [];
      const probeArms: DeferArms = {
        committed: async (tx, captured, payload) => {
          seen = captured;
          await tx.post(captured[0] as Hold, payload as never);
        },
        aborted: async () => undefined,
        timeout: async () => undefined,
      };
      const b = new DeferScheduler({ db, ledger, status, arms: { p2p_0: probeArms }, clock, journal, workerId: "b" });
      clock.advance(30_000);
      status.answers.push({ tag: "Committed", value: issueReceipt(hold.id, "ref", xaf(300n)) });
      await b.runDue();
      expect(seen[0]).toMatchObject({ kind: "hold", id: hold.id, amount: xaf(300n) });
      expect(seen.slice(1)).toEqual(["a note", 7n]);
    });

    it("never leases a row twice", async () => {
      const { clock, a, worker } = await setup();
      clock.advance(30_000);
      expect(await a.lease()).toHaveLength(1);
      expect(await worker("b").lease()).toHaveLength(0);
    });

    it("survives a worker crash: another takes the row when the lease expires, and the arm runs once", async () => {
      const { clock, status, runs, a, worker, id, hold, ledger } = await setup(1_000);
      clock.advance(30_000);
      const [leased] = await a.lease();
      // Worker a crashes here. Its lease expires; worker b takes over.
      clock.advance(1_001);
      const b = worker("b");
      status.answers.push({ tag: "Committed", value: issueReceipt(hold.id, "ref", xaf(300n)) });
      expect(await b.runDue()).toMatchObject({ done: 1 });
      // Worker a comes back and finishes what it started: nothing happens.
      status.answers.push({ tag: "Committed", value: issueReceipt(hold.id, "ref2", xaf(300n)) });
      expect(leased && (await a.process(leased))).toBe("lost");
      expect(runs).toEqual(["committed"]);
      expect((await a.row(id)).state).toBe("done");
      expect(await ledger.state(hold)).toBe("Posted");
    });

    it("rolls the row and the arm back together when the arm throws", async () => {
      const { clock, db, ledger, status, hold, journal } = await setup(1_000);
      let calls = 0;
      const flaky: DeferArms = {
        committed: async (tx, captured, payload) => {
          calls += 1;
          await tx.post(captured[0] as Hold, payload as never);
          if (calls === 1) throw new Error("crash in the arm");
        },
        aborted: async () => undefined,
        timeout: async () => undefined,
      };
      const w = new DeferScheduler({ db, ledger, status, arms: { p2p_0: flaky }, clock, journal, workerId: "w", leaseMs: 1_000 });
      clock.advance(30_000);
      const receipt = issueReceipt(hold.id, "ref", xaf(300n));
      status.answers.push({ tag: "Committed", value: receipt });
      await expect(w.runDue()).rejects.toThrow("crash in the arm");
      expect(await ledger.state(hold)).toBe("Pending");
      clock.advance(1_001);
      status.answers.push({ tag: "Committed", value: receipt });
      expect(await w.runDue()).toMatchObject({ done: 1 });
      expect(await ledger.state(hold)).toBe("Posted");
    });

    it("leaves an arm with more segments running, for M4's checkpoints", async () => {
      const { clock, db, ledger, status, hold, journal } = await setup();
      const long: DeferArms = {
        committed: async () => "continues",
        aborted: async () => undefined,
        timeout: async () => undefined,
      };
      const w = new DeferScheduler({ db, ledger, status, arms: { p2p_0: long }, clock, journal, workerId: "w" });
      clock.advance(30_000);
      status.answers.push({ tag: "Committed", value: issueReceipt(hold.id, "ref", xaf(300n)) });
      expect(await w.runDue()).toMatchObject({ running: 1 });
      clock.advance(60_000);
      expect(await w.lease()).toHaveLength(0);
    });

    it("clamps until to the request's retention, and journals the clamp", async () => {
      const { ledger, journal, worker, alice } = await setup();
      const r = await ledger.reserve(alice, xaf(10n), { expiresAt: 100_000 });
      if (r.tag !== "Ok") throw new Error("no hold");
      const w = worker("w");
      const id = await ledger.withTransaction(async (tx) => {
        await tx.markPending(r.value, { binding: "mtn", key: "k2", requestHash: "h" });
        return w.schedule(tx, {
          deferId: "p2p_0",
          probe: { binding: "mtn", key: "k2", holdId: r.value.id },
          captured: [r.value],
          everyMs: 1_000,
          until: 900_000,
          sentAt: 2_000,
          retentionMs: 50_000,
        });
      });
      expect((await w.row(id)).untilAt).toBe(52_000);
      const entries = await journal.entries();
      expect(entries.map((e) => e.kind)).toEqual(["until_clamped"]);
      expect(Journal.verify(entries)).toBeUndefined();
    });

    it("refuses a defer it has no arms for", async () => {
      const { a, ledger } = await setup();
      await expect(
        a.schedule(ledger, { deferId: "nope", probe: { binding: "b", key: "k" }, captured: [], everyMs: 1, until: 2 }),
      ).rejects.toThrow("no arms for defer nope");
    });

    it("lists escalations for humans", async () => {
      const { clock, db, a, ledger } = await setup();
      clock.advance(600_000);
      await a.runDue();
      const queue = new EscalationQueue(db);
      const open = await queue.list("open");
      expect(open).toHaveLength(1);
      expect(open[0]).toMatchObject({ kind: "hold", status: "open", payload: { evidence: "none" } });
      expect(await queue.list("resolved")).toHaveLength(0);
      await ledger.escalate(await ledger.mint(xaf(5n)));
      expect((await queue.list()).map((e) => e.kind)).toEqual(["hold", "suspense"]);
    });

    it("applies each migration once", async () => {
      const { db, clock } = await setup();
      expect(await migrate(db, clock)).toEqual([]);
    });
  });
}
