// The DeferScheduler over any DeferStore (`07` §3, ADR-0035, ADR-0044 decision 3). Arms are
// hand-written segment tables here; the generated ones are exercised in `durable.ts`.
import { describe, expect, it } from "vitest";

import { Amount, COLLECTION_RECONCILIATION, createRuntime, Decimal, DeferScheduler, EscalationQueue, ledgerReports, ManualClock, Percent, reconcileCollections } from "../src/index.js";
import type { Collection, CollectionRecord, DeferStore, ResolvingLedger, Hold, JournalEntry, JournalSink, Money, Receipt, Runtime, SegmentTable, Status, Step, StoredProbe } from "../src/index.js";
import { issueReceipt } from "../src/internal.js";
import { migrate } from "../src/postgres/index.js";
import type { Db } from "../src/postgres/index.js";
import type { TestLedger } from "./conformance.js";

const xaf = (n: bigint) => Amount.of(n, "XAF");

/** One storage the scheduler suite runs on. */
export interface SchedulerStorage {
  readonly ledger: TestLedger;
  readonly journal: JournalSink;
  readonly store: DeferStore;
  /** The journal's entries, in order. */
  entries(): Promise<readonly { kind: string; payload: unknown }[]>;
  /** The database, for what only Postgres has. */
  readonly db?: Db;
}

/** A status source that answers what it is told, and counts the questions. */
class FakeStatus {
  answers: Status[] = [];
  asked = 0;
  async status(_: StoredProbe): Promise<Status> {
    this.asked += 1;
    return this.answers.shift() ?? { tag: "Unknown" };
  }
}

const done: Step = { tag: "done", value: undefined };

/** An arm of one segment. */
const one = (f: (rt: Runtime<never>, inputs: unknown[]) => Promise<void>) => ({
  hash: "h",
  segments: [
    async (rt: Runtime<never>, ...inputs: never[]): Promise<Step> => {
      await f(rt, inputs);
      return done;
    },
  ],
});

/** `store`, whose arm runs crash right after their `n`-th committed segment. */
function dyingAfter(store: DeferStore, n: number): DeferStore {
  let commits = 0;
  return {
    insert: (l, r) => store.insert(l, r),
    recordCallback: (...a) => store.recordCallback(...a),
    unactedCallbacks: () => store.unactedCallbacks(),
    markCallbackActed: (id) => store.markCallbackActed(id),
    lease: (...a) => store.lease(...a),
    reschedule: (...a) => store.reschedule(...a),
    release: (...a) => store.release(...a),
    locked: (...a) => store.locked(...a),
    get: (i) => store.get(i),
    run: (...a) => {
      const inner = store.run(...a);
      return new Proxy(inner, {
        get(t, p, r) {
          const v: unknown = Reflect.get(t, p, r);
          if (p === "segment") {
            return async (fn: never) => {
              const out: unknown = await (v as (f: never) => Promise<unknown>).call(t, fn);
              commits += 1;
              if (commits === n) throw new Error(`crash after segment ${n}`);
              return out;
            };
          }
          return typeof v === "function" ? (v as (...x: unknown[]) => unknown).bind(t) : v;
        },
      });
    },
  };
}

export function schedulerSuite(name: string, make: (clock: ManualClock) => Promise<SchedulerStorage>): void {
  async function setup(leaseMs = 1_000, note: unknown = "a note") {
    const clock = new ManualClock(1_000);
    const s = await make(clock);
    const status = new FakeStatus();
    const runs: string[] = [];
    const sent: string[] = [];
    let seen: readonly unknown[] = [];
    const table: Record<string, SegmentTable<never>[string]> = {
      "p2p_0$committed": one(async (rt, [hold, note, n, receipt]) => {
        runs.push("committed");
        seen = [hold, note, n];
        await rt.ledger.post(hold as Hold, receipt as Receipt);
      }),
      "p2p_0$aborted": one(async (rt, [hold]) => {
        runs.push("aborted");
        await rt.ledger.escalate(hold as Hold);
      }),
      "p2p_0$timeout": one(async (rt, [hold]) => {
        runs.push("timeout");
        await rt.ledger.escalate(hold as Hold);
      }),
    };
    /** A worker: a scheduler and the runtime its arms run on, as one process. */
    const worker = (workerId: string, segments: SegmentTable<never> = table, store: DeferStore = s.store) => {
      let rt: Runtime<never> | undefined;
      const w: DeferScheduler<never> = new DeferScheduler<never>({
        store,
        segments,
        runtime: () => rt as Runtime<never>,
        status,
        workerId,
        leaseMs,
      });
      rt = createRuntime<never>({
        ledger: s.ledger,
        journal: s.journal,
        rails: {} as never,
        defers: w,
        clock,
        segments,
        notify: {
          sms: async (_to, text, id) => {
            sent.push(`${id ?? "?"}|${text}`);
          },
        },
      }) as Runtime<never>;
      return w;
    };
    const alice = await s.ledger.openWallet("alice", [xaf(1_000n)]);
    const r = await s.ledger.reserve(alice, xaf(300n), { expiresAt: 100_000 });
    if (r.tag !== "Ok") throw new Error("no hold");
    const hold = r.value;
    // The flow: write-ahead, the rail says Unknown, and the defer is scheduled in one transaction.
    const a = worker("a");
    const id = await s.ledger.transaction(async (tx) => {
      await tx.markPending(hold, { binding: "mtn", key: "k1", requestHash: "h" });
      return a.schedule(tx, {
        deferId: "p2p_0",
        probe: { binding: "mtn", key: "k1", holdId: hold.id },
        captured: [hold, note, 7n],
        everyMs: 30_000,
        until: 600_000,
      });
    });
    return { clock, s, ledger: s.ledger, status, runs, sent, seen: () => seen, table, worker, a, id, hold, alice };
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
        const { clock, s, ledger, status, runs, a, id, hold } = await setup();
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
        const refused = (await s.entries()).filter((j) => j.kind === "defer_refused");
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
        expect((await s.entries()).filter((j) => j.kind === "defer_refused")).toHaveLength(1);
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

    // ADR-0046's note, found by the simulator: `until` between two runs. The timeout arm runs at
    // `until`, not at the next run after it.
    it("runs the timeout arm at until when until comes before the next run", async () => {
      const { clock, s, ledger, status, runs, worker, alice } = await setup();
      const r = await ledger.reserve(alice, xaf(10n), { expiresAt: 100_000 });
      if (r.tag !== "Ok") throw new Error("no hold");
      const w = worker("u");
      const start = clock.now();
      const id = await ledger.transaction(async (tx) => {
        await tx.markPending(r.value, { binding: "mtn", key: "k-until", requestHash: "h" });
        return w.schedule(tx, {
          deferId: "p2p_0",
          probe: { binding: "mtn", key: "k-until", holdId: r.value.id },
          captured: [r.value, "until", 1n],
          everyMs: 30_000,
          until: start + 45_000,
        });
      });
      // First run at +30 s: Unknown, rescheduled for +60 s, after `until`.
      clock.advance(30_000);
      expect(await w.runDue()).toMatchObject({ rescheduled: 2 });
      expect((await w.row(id)).nextRunAt).toBe(start + 60_000);
      // At `until` exactly, the timeout arm runs, without asking.
      clock.advance(15_000);
      const asked = status.asked;
      await w.runDue();
      expect(await w.row(id)).toMatchObject({ state: "done", arm: "timeout" });
      expect(status.asked).toBe(asked);
      expect(runs.filter((a) => a === "timeout")).toHaveLength(1);
      expect(await ledger.state(r.value)).toBe("Escalated");
      void s;
    });

    // Nightly soundness, seeds 0xaf1b97888 and 0xb00ce1b6a: rows due together run in one pass in
    // the order they were scheduled, which the journal records. A process restarted after a
    // crash runs them so; ids are `d<n>`, and their string order put `d10` before `d2`.
    it("runs the rows due together in the order they were scheduled, past ten rows", async () => {
      const { clock, ledger, alice, worker, table } = await setup();
      const order: string[] = [];
      const segments: SegmentTable<never> = {
        ...table,
        order_0$committed: table["p2p_0$committed"] as SegmentTable<never>[string],
        order_0$aborted: table["p2p_0$aborted"] as SegmentTable<never>[string],
        order_0$timeout: one(async (rt, [hold, note]) => {
          order.push(note as string);
          await rt.ledger.escalate(hold as Hold);
        }),
      };
      const w = worker("o", segments);
      const until = clock.now() + 45_000;
      const scheduled: string[] = [];
      for (let i = 0; i < 12; i += 1) {
        const r = await ledger.reserve(alice, xaf(10n), { expiresAt: 100_000 });
        if (r.tag !== "Ok") throw new Error("no hold");
        await ledger.transaction(async (tx) => {
          await tx.markPending(r.value, { binding: "mtn", key: `k-order-${i}`, requestHash: "h" });
          return w.schedule(tx, {
            deferId: "order_0",
            probe: { binding: "mtn", key: `k-order-${i}`, holdId: r.value.id },
            captured: [r.value, `row ${i}`],
            everyMs: 60_000,
            until,
          });
        });
        scheduled.push(`row ${i}`);
      }
      clock.advance(45_000);
      // A pass leases ten rows: the next pass takes the rest, in the same order.
      for (let pass = 0; pass < 3; pass += 1) await w.runDue();
      expect(order).toEqual(scheduled);
    });

    it("gives the arm what the defer captured", async () => {
      const { clock, status, hold, seen, a } = await setup();
      clock.advance(30_000);
      status.answers.push({ tag: "Committed", value: issueReceipt(hold.id, "ref", xaf(300n)) });
      await a.runDue();
      expect(seen()[0]).toMatchObject({ kind: "hold", id: hold.id, amount: xaf(300n) });
      expect(seen().slice(1)).toEqual(["a note", 7n]);
    });

    it("gives the arm captured amounts, decimals and percents as they were, nested too", async () => {
      // A Postgres store once wrote them through `JSON.stringify`, whose replacer sees an
      // `Amount` only after its `toJSON`: the arm got a plain object, and a sum mixed BigInt.
      const note = {
        fee: Amount.of(150n, "XAF"),
        usd: Amount.of(1_05n, "USD", 2),
        rate: Decimal.parse("655.957"),
        share: Percent.parse("12.5"),
        parts: [Amount.of(1n, "XAF"), [Decimal.parse("0.1")]],
      };
      const { clock, status, hold, seen, a } = await setup(1_000, note);
      clock.advance(30_000);
      status.answers.push({ tag: "Committed", value: issueReceipt(hold.id, "ref", xaf(300n)) });
      await a.runDue();
      const got = seen()[1] as typeof note;
      expect(got).toEqual(note);
      expect(got.fee).toBeInstanceOf(Amount);
      expect(got.fee.minor + 1n).toBe(151n);
      expect(got.usd).toBeInstanceOf(Amount);
      expect(got.rate).toBeInstanceOf(Decimal);
      expect(got.share).toBeInstanceOf(Percent);
      expect(got.parts[0]).toBeInstanceOf(Amount);
      expect((got.parts[1] as unknown[])[0]).toBeInstanceOf(Decimal);
    });

    it("journals past ten entries, in order, in one hash chain", async () => {
      // `ORDER BY seq` once sorted the head query by its text alias: "9" came after "10", and the
      // twelfth entry collided with the eleventh (journal_pkey).
      const { s } = await setup();
      const before = (await s.entries()).length;
      for (let i = 0; i < 25; i += 1) await s.journal.emit("note", { i: String(i) });
      const all = (await s.entries()) as unknown as JournalEntry[];
      expect(all.slice(before).map((e) => e.payload)).toEqual(Array.from({ length: 25 }, (_, i) => ({ i: String(i) })));
      all.forEach((e, i) => {
        expect(Number(e.seq)).toBe(Number(all[0]?.seq) + i);
        if (i > 0) expect(e.prevHash).toBe(all[i - 1]?.hash);
      });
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
      const { clock, ledger, status, hold, table, worker, id } = await setup(1_000);
      let calls = 0;
      const flaky = {
        ...table,
        "p2p_0$committed": one(async (rt, [h, , , receipt]) => {
          calls += 1;
          await rt.ledger.post(h as Hold, receipt as Receipt);
          if (calls === 1) throw new Error("crash in the arm");
        }),
      };
      const w = worker("w", flaky);
      clock.advance(30_000);
      const receipt = issueReceipt(hold.id, "ref", xaf(300n));
      status.answers.push({ tag: "Committed", value: receipt });
      await expect(w.runDue()).rejects.toThrow("crash in the arm");
      expect(await ledger.state(hold)).toBe("Pending");
      expect((await w.row(id)).state).toBe("scheduled");
      clock.advance(1_001);
      status.answers.push({ tag: "Committed", value: receipt });
      expect(await w.runDue()).toMatchObject({ done: 1 });
      expect(await ledger.state(hold)).toBe("Posted");
    });

    it("runs an arm of several segments, and resumes it after a crash from its checkpoint", async () => {
      const { clock, ledger, status, hold, table, worker, id, s } = await setup(1_000);
      const trace: string[] = [];
      // The arm calls a durable helper: a suspension point, so three segments in all.
      const long: SegmentTable<never> = {
        ...table,
        "p2p_0$committed": {
          hash: "h",
          segments: [
            async (_rt: Runtime<never>, ...inputs: never[]): Promise<Step> => {
              trace.push("arm s0");
              const [h, , , receipt] = inputs as unknown[];
              return { tag: "call", next: 1, live: [h, receipt], fn: "helper", args: [] };
            },
            async (rt: Runtime<never>, ...inputs: never[]): Promise<Step> => {
              trace.push("arm s1");
              const [h, receipt, v] = inputs as unknown[];
              expect(v).toBe(42n);
              await rt.ledger.post(h as Hold, receipt as Receipt);
              return done;
            },
          ],
        },
        helper: {
          hash: "h",
          segments: [
            async (): Promise<Step> => {
              trace.push("helper s0");
              return { tag: "done", value: 42n };
            },
          ],
        },
      };
      // Worker a commits the arm's first segment, then dies.
      const dying = dyingAfter(s.store, 1);
      const a = worker("a", long, dying);
      clock.advance(30_000);
      status.answers.push({ tag: "Committed", value: issueReceipt(hold.id, "ref", xaf(300n)) });
      await expect(a.runDue()).rejects.toThrow("crash after segment 1");
      expect(await a.row(id)).toMatchObject({ state: "running", arm: "committed", segmentIndex: 1 });
      // Not before its lease lapses; then another worker resumes it, never from the start.
      const b = worker("b", long);
      expect(await b.runDue()).toMatchObject({ done: 0, running: 0 });
      clock.advance(1_001);
      const asked = status.asked;
      expect(await b.runDue()).toMatchObject({ done: 1 });
      expect(status.asked).toBe(asked);
      expect(trace).toEqual(["arm s0", "helper s0", "arm s1"]);
      expect(await b.row(id)).toMatchObject({ state: "done", arm: "committed", segmentIndex: 3 });
      expect(await ledger.state(hold)).toBe("Posted");
      clock.advance(60_000);
      expect(await b.runDue()).toMatchObject({ done: 0, running: 0, rescheduled: 0 });
    });

    it("falls back when a running arm's code changed: escalates, journals both hashes, ends interrupted", async () => {
      const { clock, ledger, status, hold, table, worker, id, s } = await setup(1_000);
      const two = (hash: string): SegmentTable<never> => ({
        ...table,
        "p2p_0$committed": {
          hash,
          segments: [
            async (): Promise<Step> => ({ tag: "call", next: 1, live: [], fn: "helper", args: [] }),
            async (): Promise<Step> => done,
          ],
        },
        helper: { hash, segments: [async () => ({ tag: "done", value: 1n }) as Step] },
      });
      const dying = dyingAfter(s.store, 1);
      const a = worker("a", two("old"), dying);
      clock.advance(30_000);
      status.answers.push({ tag: "Committed", value: issueReceipt(hold.id, "ref", xaf(300n)) });
      await expect(a.runDue()).rejects.toThrow("crash");
      clock.advance(1_001);
      const b = worker("b", two("new"));
      expect(await b.runDue()).toMatchObject({ interrupted: 1 });
      expect(await b.row(id)).toMatchObject({ state: "done", interrupted: true });
      expect(await ledger.state(hold)).toBe("Escalated");
      const entry = (await s.entries()).find((e) => e.kind === "defer_interrupted");
      expect(entry?.payload).toMatchObject({ defer: id, recordedHash: "old", currentHash: "new" });
      clock.advance(60_000);
      expect(await b.runDue()).toMatchObject({ done: 0, running: 0, interrupted: 0 });
    });

    // ADR-0044's note: the refusal check runs in its own transaction, just before the arm's first
    // segment. A hold escalated in between makes the arm's `post` fail and roll back, SMS
    // included; the next lease refuses the row, once, and it is never leased again.
    it("refuses the row on the next lease when the hold is escalated between the pre-check and the arm", async () => {
      const { clock, s, ledger, status, sent, hold, table, worker, id } = await setup(1_000);
      let armRan = 0;
      const arm: SegmentTable<never> = {
        ...table,
        "p2p_0$committed": one(async (rt, [h, , , receipt]) => {
          armRan += 1;
          await rt.notify.sms("+237670000000" as never, "sent");
          await rt.ledger.post(h as Hold, receipt as Receipt);
        }),
      };
      // The pre-check has committed; the hold is escalated before the arm's first segment does.
      let escalation: string | undefined;
      const racing: DeferStore = {
        ...dyingAfter(s.store, 0),
        run: (...a) => {
          const inner = s.store.run(...a);
          const segment = inner.segment.bind(inner);
          return Object.assign(Object.create(inner) as typeof inner, {
            segment: async (fn: never) => {
              if (escalation === undefined) {
                escalation = (await ledger.escalate(hold, undefined, { reason: "interrupted_invocation", invocationId: "inv-race" })).id;
              }
              return segment(fn);
            },
          });
        },
      };
      const a = worker("a", arm, racing);
      clock.advance(30_000);
      status.answers.push({ tag: "Committed", value: issueReceipt(hold.id, "ref", xaf(300n)) });
      await expect(a.runDue()).rejects.toThrow();
      expect(armRan).toBe(1);
      // The arm's post rolled back with its segment: the hold is still escalated, the row scheduled.
      expect(await ledger.state(hold)).toBe("Escalated");
      expect(await a.row(id)).toMatchObject({ state: "scheduled", segmentIndex: 0, refused: false });
      expect((await s.entries()).filter((e) => e.kind === "post")).toHaveLength(0);
      // The next lease, once the dead lease lapses, refuses the row: once, linked to the escalation.
      clock.advance(1_001);
      status.answers.push({ tag: "Committed", value: issueReceipt(hold.id, "ref", xaf(300n)) });
      const b = worker("b", arm);
      expect(await b.runDue()).toMatchObject({ refused: 1, done: 0, lost: 0 });
      expect(await b.row(id)).toMatchObject({ state: "done", arm: "committed", segmentIndex: 0, refused: true });
      const refused = (await s.entries()).filter((e) => e.kind === "defer_refused");
      expect(refused).toHaveLength(1);
      expect(refused[0]?.payload).toMatchObject({ defer: id, arm: "committed", holds: [{ holdId: hold.id, escalation }] });
      // Never leased again over three more passes, and the arm never ran again.
      const asked = status.asked;
      for (let i = 0; i < 3; i += 1) {
        clock.advance(60_000);
        expect(await b.runDue()).toMatchObject({ done: 0, rescheduled: 0, refused: 0, lost: 0, running: 0, flushed: 0 });
      }
      expect(status.asked).toBe(asked);
      expect(armRan).toBe(1);
      expect((await s.entries()).filter((e) => e.kind === "defer_refused")).toHaveLength(1);
      // No SMS: the one the arm wrote rolled back with its segment.
      expect(sent).toEqual([]);
      expect(await ledger.state(hold)).toBe("Escalated");
    });

    it("clamps until to the request's retention, and journals the clamp", async () => {
      const { ledger, worker, alice, s } = await setup();
      const r = await ledger.reserve(alice, xaf(10n), { expiresAt: 100_000 });
      if (r.tag !== "Ok") throw new Error("no hold");
      const w = worker("w");
      const before = (await s.entries()).length;
      const id = await ledger.transaction(async (tx) => {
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
      const entries = (await s.entries()).slice(before);
      expect(entries.map((e) => e.kind)).toEqual(["until_clamped"]);
    });

    it("refuses a defer it has no arms for", async () => {
      const { a, ledger } = await setup();
      await expect(
        a.schedule(ledger, { deferId: "nope", probe: { binding: "b", key: "k" }, captured: [], everyMs: 1, until: 2 }),
      ).rejects.toThrow("no arms for defer nope");
    });

    // ADR-0073: a collection on a rail whose deposit evidence is our own lookup.
    async function collectionSetup(byLookup: boolean) {
      const clock = new ManualClock(1_000);
      const s = await make(clock);
      const status = new FakeStatus();
      const merchant = await s.ledger.openWallet("merchant", []);
      const segments: SegmentTable<never> = {
        "pay_0$committed": one(async (rt, [coll, receipt]) => {
          const money = await rt.ledger.post(coll as Collection, receipt as Receipt);
          await rt.ledger.credit(merchant, money as Money);
        }),
        "pay_0$aborted": one(async (rt, [coll, why]) => {
          await rt.ledger.void(coll as Collection, why as never);
        }),
        "pay_0$timeout": one(async (rt, [coll]) => {
          await rt.ledger.escalate(coll as Collection);
        }),
      };
      const lookups: Status[] = [];
      const rails = {
        mtn: {
          status: async () => lookups.shift() ?? { tag: "Unknown" },
          operations: () => ["requesttopay"],
          ...(byLookup ? { depositEvidence: "lookup" as const } : {}),
        },
      };
      let rt: Runtime<never> | undefined;
      const w = new DeferScheduler<never>({ store: s.store, segments, runtime: () => rt as Runtime<never>, status, workerId: "w", leaseMs: 1_000 });
      rt = createRuntime<never>({ ledger: s.ledger, journal: s.journal, rails: rails as never, defers: w, clock, segments, notify: { sms: async () => undefined } }) as Runtime<never>;
      const coll = await s.ledger.expect("mtn", xaf(300n), { expiresAt: 1_200_000 });
      await s.ledger.transaction(async (tx) => {
        await tx.markPending(coll, { binding: "mtn", key: "k1", requestHash: "h" });
        return w.schedule(tx, { deferId: "pay_0", probe: { binding: "mtn", key: "k1", holdId: coll.id }, captured: [coll], everyMs: 30_000, until: 1_200_000 });
      });
      return { clock, s, status, merchant, w, coll, rails, lookups };
    }

    it("posts a collection on our own committed lookup when that is its deposit evidence (ADR-0073)", async () => {
      const { clock, s, status, merchant, w, coll } = await collectionSetup(true);
      clock.advance(30_000);
      status.answers.push({ tag: "Committed", value: issueReceipt(coll.id, "fin-1", xaf(300n)) });
      expect(await w.runDue()).toMatchObject({ done: 1 });
      expect(await s.ledger.state(coll)).toBe("Posted");
      expect(await s.ledger.collectionDeposit(coll.id)).toEqual({ expected: xaf(300n), deposited: xaf(300n) });
      expect((await s.ledger.balance(merchant, "XAF")).minor).toBe(300n);
      // Bound to the key and its hold: listed settled, under the rail's reference.
      expect(await s.ledger.settledCollections("mtn", 0, clock.now() + 1)).toEqual([
        { holdId: coll.id, key: "k1", railRef: "fin-1", amount: xaf(300n), receivedAt: clock.now() },
      ]);
      expect(await s.ledger.settledCollections("mtn", clock.now() + 1, clock.now() + 2)).toEqual([]);
      expect(await s.ledger.settledCollections("other", 0, clock.now() + 1)).toEqual([]);
      // A second identical lookup answer would record nothing twice: the deposit is per reference.
      expect((await s.entries()).filter((e) => e.kind === "deposit_mismatch")).toHaveLength(0);
    });

    it("waits for a deposit when the lookup is not deposit evidence (ADR-0044 decision 6)", async () => {
      const { clock, s, status, w, coll } = await collectionSetup(false);
      clock.advance(30_000);
      status.answers.push({ tag: "Committed", value: issueReceipt(coll.id, "fin-1", xaf(300n)) });
      expect(await w.runDue()).toMatchObject({ rescheduled: 1 });
      expect(await s.ledger.state(coll)).toBe("Pending");
      expect(await s.ledger.collectionDeposit(coll.id)).toEqual({ expected: xaf(300n), deposited: xaf(0n) });
      expect(await s.ledger.settledCollections("mtn", 0, clock.now() + 1)).toEqual([]);
      expect((await s.entries()).filter((e) => e.kind === "deposit_mismatch").map((e) => (e.payload as { cause: string }).cause)).toEqual(["committed_without_deposit"]);
    });

    it("reconciles settled collections daily: a match changes nothing, a contradiction opens one exception, and the A1 report one more (ADR-0073, ADR-0065)", async () => {
      const { clock, s, status, w, coll, rails, lookups } = await collectionSetup(true);
      clock.advance(30_000);
      status.answers.push({ tag: "Committed", value: issueReceipt(coll.id, "fin-1", xaf(300n)) });
      await w.runDue();
      const day = { ledger: s.ledger, journal: s.journal, rails, binding: "mtn", from: 0, to: clock.now() + 1 };
      // The rail's own lookup, asked again: it agrees.
      lookups.push({ tag: "Committed", value: issueReceipt(coll.id, "fin-1", xaf(300n)) });
      expect(await reconcileCollections(day)).toEqual({ checked: 1, matched: 1, mismatched: [], unconfirmed: [] });
      // It says nothing (a 5xx): unconfirmed, no exception.
      expect(await reconcileCollections(day)).toMatchObject({ checked: 1, matched: 0, unconfirmed: [{ holdId: coll.id, key: "k1" }] });
      // The rail's report now says it failed: one exception, journaled once, however often it runs.
      const failed = async (): Promise<CollectionRecord> => ({ tag: "Aborted", reason: "FAILED" });
      for (let i = 0; i < 2; i += 1) {
        expect(await reconcileCollections({ ...day, records: failed })).toMatchObject({ checked: 1, matched: 0, mismatched: [{ holdId: coll.id, key: "k1", said: "Aborted (FAILED)" }] });
      }
      const entries = await s.entries();
      expect(entries.filter((e) => e.kind === "collection_reconciliation_mismatch")).toHaveLength(1);
      const queue = new EscalationQueue({ ledger: s.ledger as unknown as ResolvingLedger, journal: s.journal, policy: { secondApproverAbove: {}, destinations: {} } });
      const open = await queue.list("open");
      expect(open.map((e) => [e.kind, (e.payload as { context?: { cause?: string } }).context?.cause])).toEqual([["exception", COLLECTION_RECONCILIATION]]);
      // A1: the rail reports the posted collection failed. The contradiction is journaled and
      // escalated as ADR-0065 says; no money moves.
      const pages: string[] = [];
      await ledgerReports(s.ledger, s.journal, clock, { page: async (id) => void pages.push(id) }).reported("mtn", "k1", "Aborted");
      expect((await s.entries()).filter((e) => e.kind === "rail_contradiction")).toHaveLength(1);
      expect(await s.ledger.state(coll)).toBe("Posted");
      expect((await queue.list("open")).map((e) => (e.payload as { context?: { cause?: string } }).context?.cause ?? e.kind).sort()).toEqual([COLLECTION_RECONCILIATION, "rail_contradiction"]);
      expect(pages).toHaveLength(1);
    });

    it("lists escalations for humans", async () => {
      const { clock, s, a, ledger } = await setup();
      clock.advance(600_000);
      await a.runDue();
      const queue = new EscalationQueue({
        ledger: s.ledger as unknown as ResolvingLedger,
        journal: s.journal,
        policy: { secondApproverAbove: {}, destinations: {} },
      });
      const open = await queue.list("open");
      expect(open).toHaveLength(1);
      expect(open[0]).toMatchObject({ kind: "hold", status: "open", payload: { evidence: "none" } });
      expect(await queue.list("resolved")).toHaveLength(0);
      await ledger.escalate(await ledger.mint(xaf(5n)));
      expect((await queue.list()).map((e) => e.kind)).toEqual(["hold", "suspense"]);
    });

    it("applies each migration once (Postgres)", async (t) => {
      const { s, clock } = await setup();
      if (s.db === undefined) {
        t.skip();
        return;
      }
      expect(await migrate(s.db, clock)).toEqual([]);
    });
  });
}

