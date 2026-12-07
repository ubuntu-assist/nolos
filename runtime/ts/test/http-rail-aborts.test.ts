// `HttpRail` on a rail with `aborts_final = false` (A1′, ADR-0064, pilot precondition P1.2): a
// reported failure is `Unknown` until `abort_final_after` after its first report, which is kept
// on the key's write-ahead record so that a restart does not restart the clock.
import { describe, expect, it } from "vitest";

import { Amount, HoldProbe, HttpRail, InMemoryLedger, Journal, ledgerAborts, ManualClock } from "../src/index.js";
import type { Fetch, Hold, HoldOutcome, RailSpec } from "../src/index.js";
import { issueHoldProbe } from "../src/internal.js";
import { noReports } from "./no-reports.js";

const D = 120_000;
const BINDING = "pkg::Momo";

const spec: RailSpec = {
  adapter: "Test_NonFinal",
  idempotency: "reject",
  timeoutMs: 50,
  notFoundFinalAfterMs: 30_000,
  idempotencyRetentionMs: 86_400_000,
  abortFinalAfterMs: D,
  ops: {
    credit: {
      custody: "outbound",
      keyIndex: 2,
      http: { method: "POST", path: "/transfers" },
      lookup: { method: "GET", path: "/transfers/{key}" },
      request: { t: "object", members: [["amount", { t: "param", index: 0, field: "amount" }]] },
      response: { status: ["status"], reference: ["ref"], amount: ["amount"], reason: ["error"], captures: {} },
      mapState: { completed: "Committed", failed: "Aborted", pending: "Unknown" },
    },
  },
};

const failed = { status: 200, body: JSON.stringify({ status: "failed", ref: "R-1", error: "declined" }) };
const completed = { status: 200, body: JSON.stringify({ status: "completed", ref: "R-1", amount: "5000" }) };

/** A ledger with one hold sent under `key`, the abort log on it, and a rail answering `answer`. */
async function setup() {
  const clock = new ManualClock(1_000);
  const ledger = new InMemoryLedger(clock);
  const journal = new Journal(clock);
  const wallet = await ledger.openWallet("w", [Amount.of(10_000n, "XAF")]);
  const r = await ledger.reserve(wallet, Amount.of(5_000n, "XAF"), { expiresAt: 600_000 });
  if (r.tag !== "Ok") throw new Error("reserve");
  const hold: Hold = r.value;
  await ledger.markPending(hold, { binding: BINDING, key: "k1", requestHash: "rh" });
  const state = { answer: failed };
  const fetch: Fetch = async () => ({ status: state.answer.status, text: async () => state.answer.body });
  /** A process: a fresh `HttpRail` over the same ledger and journal. */
  const process = () => new HttpRail(BINDING, spec, { baseUrl: "https://rail.test", fetch, reports: noReports, aborts: ledgerAborts(ledger, journal, clock) });
  const kinds = () => journal.entries().map((e) => e.kind);
  return { clock, ledger, journal, hold, state, process, kinds };
}

const send = (r: HttpRail, hold: Hold) => r.call("credit", [hold, "+237600000000", "k1"]);
const ask = (r: HttpRail, hold: Hold) => r.status(issueHoldProbe(hold.id, BINDING, "k1", "credit", hold.amount, "R-1")) as Promise<HoldOutcome>;

function expectNotFinal(out: HoldOutcome, r: HttpRail, finalAt: number) {
  expect(out.tag).toBe("Unknown");
  expect(r.lastUnknown).toBe("abort_not_final");
  expect((out as { abortFinalAt?: number }).abortFinalAt).toBe(finalAt);
  expect((out.value as HoldProbe).reference).toBe("R-1");
}

describe("HttpRail on a rail whose failures are not final at once (A1′)", () => {
  it("refuses to run without a place to keep the first failure report, naming the binding", () => {
    expect(() => new HttpRail(BINDING, spec, { baseUrl: "https://rail.test", reports: noReports })).toThrow(/pkg::Momo.*aborts/);
  });

  it("is Unknown before abort_final_after, and Aborted from then on", async () => {
    const { clock, hold, process, kinds } = await setup();
    const r = process();
    expectNotFinal(await send(r, hold), r, 1_000 + D);
    clock.advance(D - 1);
    expectNotFinal(await ask(r, hold), r, 1_000 + D);
    clock.advance(1);
    const out = await ask(r, hold);
    expect(out.tag).toBe("Aborted");
    expect(r.lastUnknown).toBeUndefined();
    // The first report is journaled once, however often the failure is reported.
    expect(kinds().filter((k) => k === "abort_reported")).toHaveLength(1);
  });

  it("measures from the first report, not from the request", async () => {
    const { clock, hold, process, journal } = await setup();
    const r = process();
    clock.advance(30_000);
    expectNotFinal(await send(r, hold), r, 31_000 + D);
    const entry = journal.entries().find((e) => e.kind === "abort_reported");
    expect(entry?.payload).toEqual({ binding: BINDING, key: "k1", holdId: hold.id, at: 31_000 });
  });

  it("is Committed when the rail commits within abort_final_after of its failure", async () => {
    const { clock, hold, state, process } = await setup();
    const r = process();
    expectNotFinal(await send(r, hold), r, 1_000 + D);
    clock.advance(D / 2);
    state.answer = completed;
    const out = await ask(r, hold);
    expect(out.tag).toBe("Committed");
  });

  it("keeps the first report's time across a crash: a new process does not restart the clock", async () => {
    const { clock, hold, process } = await setup();
    const first = process();
    expectNotFinal(await send(first, hold), first, 1_000 + D);
    clock.advance(D - 10);
    // Another process, after a restart: still the first report's deadline.
    const again = process();
    expectNotFinal(await ask(again, hold), again, 1_000 + D);
    clock.advance(10);
    expect((await ask(process(), hold)).tag).toBe("Aborted");
  });

  it("does not record a failure it cannot read: a missing reason is Unknown for its own cause", async () => {
    const { hold, state, process, kinds } = await setup();
    state.answer = { status: 200, body: JSON.stringify({ status: "failed", ref: "R-1" }) };
    const r = process();
    const out = await send(r, hold);
    expect(out.tag).toBe("Unknown");
    expect(r.lastUnknown).toBe("missing_field");
    expect(kinds()).not.toContain("abort_reported");
  });
});
