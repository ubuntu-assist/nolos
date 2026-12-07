// A1′ enforced (ADR-0064, pilot precondition P1.2) on every storage: the generated
// `tests/packages/non_final_abort` package over a fake GSMA endpoint whose failures are not final
// for `abort_final_after` (2 min), with the real `DeferScheduler`. The first failure report is
// kept on the key, so a restart does not restart the clock, and a defer whose `until` comes
// first is journaled `until_before_abort_final`.
import { describe, expect, it } from "vitest";

import * as pay from "../../../tests/codegen/ts/out/non_final_abort/pay.js";
import { connect } from "../../../tests/codegen/ts/out/non_final_abort/rails/gsma_nf.js";
import { Amount, createRuntime, DeferScheduler, idemKey, ledgerAborts, ledgerReports, ManualClock, msisdn } from "../src/index.js";
import type { Fetch, Runtime, SegmentTable, WalletRef } from "../src/index.js";
import type { MakeStorage, Storage } from "./durable.js";

const BINDING = "pay::Momo";
const D = 120_000;
const START = 1_000;
const xaf = (n: bigint) => Amount.of(n, "XAF");
const table = pay.segments as SegmentTable<never>;

/** A GSMA endpoint: every request fails; a lookup says what `state` is then. */
class FakeGsma {
  readonly posts: string[] = [];
  /** The state a lookup reports: the request's failure until the rail undoes it. */
  state: "failed" | "completed" = "failed";
  private amount = "0";

  readonly fetch: Fetch = async (url, init) => {
    const key = init.headers["X-CorrelationID"] ?? decodeURIComponent(new URL(url).pathname.split("/").pop() ?? "");
    if (init.method === "POST") {
      this.posts.push(key);
      this.amount = (JSON.parse(init.body ?? "{}") as { amount: string }).amount;
      return this.answer(key, "failed");
    }
    return this.answer(key, this.state);
  };

  private answer(key: string, status: string) {
    const body = { status, objectReference: `ref-${key}`, amount: this.amount, errorReason: "declined", serverCorrelationId: "s1" };
    return { status: 200, text: async () => JSON.stringify(body) };
  }
}

export function nonFinalSuite(name: string, make: MakeStorage): void {
  /** One process over `s`: a runtime and its worker, the abort log on `s`. */
  function proc(s: Storage, clock: ManualClock, gsma: FakeGsma, owner: string) {
    let rt: Runtime<never> | undefined;
    const worker = new DeferScheduler<never>({ store: s.defers, segments: table, runtime: () => rt as Runtime<never>, workerId: owner, leaseMs: 10_000 });
    const rails = { [BINDING]: connect(BINDING, { baseUrl: "https://gsma.test", fetch: gsma.fetch, aborts: ledgerAborts(s.ledger, s.journal, clock), reports: ledgerReports(s.ledger, s.journal, clock, { page: async () => {} }) }) };
    rt = createRuntime<never>({
      ledger: s.ledger,
      journal: s.journal,
      rails: rails as never,
      defers: worker,
      clock,
      notify: { sms: async () => {} },
      segments: table,
      durable: s.durable,
      leaseMs: 10_000,
      pollMs: 5,
      owner,
    }) as Runtime<never>;
    return { rt, worker };
  }

  /** Runs `worker` every 10 s up to `until`, from the current time. */
  async function runUntil(worker: DeferScheduler<never>, clock: ManualClock, until: number, step?: (now: number) => void) {
    while (clock.now() < until) {
      clock.advance(10_000);
      step?.(clock.now());
      await worker.runDue();
    }
  }

  async function send(o: { restartAt?: number; commitAt?: number }) {
    const clock = new ManualClock(START);
    const { a, again } = await make(clock);
    const gsma = new FakeGsma();
    const w: WalletRef = await a.ledger.openWallet("w", [xaf(10_000n)]);
    const first = proc(a, clock, gsma, "a");
    const out = await first.rt.invoke("pay::send", [w, msisdn("+237670000040"), xaf(3_000n), idemKey("k-nf")], { invocationId: "nf" });
    expect(out).toEqual({ tag: "Done", value: { tag: "Ok", value: undefined } });
    // Not final: the hold stays reserved for its rail, the defer polls.
    expect((await a.ledger.balance(w, "XAF")).toString()).toBe(xaf(7_000n).toString());
    let worker = first.worker;
    await runUntil(worker, clock, o.restartAt ?? START);
    if (o.restartAt !== undefined) {
      // A restart: another process, its own abort log, over the same storage.
      worker = proc(again(), clock, gsma, "b").worker;
    }
    await runUntil(worker, clock, START + 290_000, (now) => {
      if (o.commitAt !== undefined && now >= o.commitAt) gsma.state = "completed";
    });
    return { a, w, gsma, kinds: await a.kinds(), balance: (await a.ledger.balance(w, "XAF")).toString() };
  }

  describe(name, () => {
    it("voids the hold once the failure is final, abort_final_after after its first report", async () => {
      const r = await send({});
      expect(r.balance).toBe(xaf(10_000n).toString());
      expect(r.kinds.filter((k) => k === "abort_reported")).toHaveLength(1);
      expect(r.kinds).not.toContain("until_before_abort_final");
      expect(await r.a.ledger.firstAbortAt(BINDING, "k-nf")).toBe(START);
      expect((await r.a.ledger.escalations()).length).toBe(0);
      expect(r.gsma.posts).toEqual(["k-nf"]);
    });

    it("keeps the first report's time across a restart", async () => {
      const r = await send({ restartAt: START + 60_000 });
      expect(r.balance).toBe(xaf(10_000n).toString());
      expect(r.kinds.filter((k) => k === "abort_reported")).toHaveLength(1);
      expect(await r.a.ledger.firstAbortAt(BINDING, "k-nf")).toBe(START);
    });

    it("posts the hold when the rail commits within abort_final_after of its failure", async () => {
      const r = await send({ commitAt: START + 60_000 });
      expect(r.balance).toBe(xaf(7_000n).toString());
      expect((await r.a.ledger.escalations()).length).toBe(0);
      expect(r.gsma.posts).toEqual(["k-nf"]);
    });

    it("journals until_before_abort_final once when a defer's until comes first, and escalates", async () => {
      const clock = new ManualClock(START);
      const { a } = await make(clock);
      const gsma = new FakeGsma();
      const { rt, worker } = proc(a, clock, gsma, "a");
      await rt.invoke("pay::collect", [msisdn("+237670000041"), xaf(2_000n), idemKey("k-col")], { invocationId: "col" });
      await runUntil(worker, clock, START + 200_000);
      const journal = a.journal as unknown as { entries(): readonly { kind: string; payload: unknown }[] | Promise<readonly { kind: string; payload: unknown }[]> };
      const entries = await journal.entries();
      const kinds = await a.kinds();
      expect(kinds.filter((k) => k === "until_before_abort_final")).toHaveLength(1);
      const entry = entries.find((e) => e.kind === "until_before_abort_final");
      expect(entry?.payload).toMatchObject({ binding: BINDING, key: "k-col", until: START + 90_000, abortFinalAt: START + D });
      expect((await a.ledger.escalations()).filter((e) => e.kind === "collection")).toHaveLength(1);
    });
  });
}
