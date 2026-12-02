// `nolos escalations` end to end, on the runtime side (ADR-0058, Q-R5).
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

import { Amount, committed, InMemoryLedger, Journal, ManualClock, unknown } from "../src/index.js";
import type { HoldProbe, Probe } from "../src/index.js";
import { main, POLICY_ENV } from "../src/cli.js";
import { issueReceipt } from "../src/internal.js";
import type { CliTestState } from "./fixtures/escalation-host.js";

const HOST = fileURLToPath(new URL("./fixtures/escalation-host.ts", import.meta.url));
const POLICY = JSON.stringify({
  secondApproverAbove: { XAF: "5000" },
  destinations: { suspense: { XAF: "acct:suspense" }, unattributed: { XAF: "acct:u" }, collection_received: { XAF: "acct:c" } },
});
const xaf = (n: bigint) => Amount.of(n, "XAF");

async function setup() {
  const clock = new ManualClock(0);
  const ledger = new InMemoryLedger(clock);
  const alice = ledger.openWallet("alice", [xaf(100_000n)]);
  const answers = new Map<string, "committed">();
  const rail = {
    operations: () => ["transfer"],
    status: async (p: HoldProbe | Probe<unknown>) =>
      answers.get(p.key) === "committed" && "holdId" in p ? committed(issueReceipt(p.holdId, "ref", p.amount)) : unknown(p),
  };
  const state: CliTestState = {
    options: { ledger, journal: new Journal(clock), rails: { mtn: rail }, clock },
    identity: "maker",
    policies: [],
    closed: 0,
  };
  (globalThis as { nolosCliTest?: CliTestState }).nolosCliTest = state;
  const escalate = async (n: bigint, key: string) => {
    const r = await ledger.reserve(alice, xaf(n), { expiresAt: 60_000 });
    if (r.tag !== "Ok") throw new Error();
    await ledger.markPending(r.value, { binding: "mtn", key, requestHash: "rh" });
    return { hold: r.value, e: (await ledger.escalate(r.value)).id };
  };
  const run = async (argv: string[], env: Record<string, string | undefined> = { [POLICY_ENV]: POLICY }) => {
    const out: string[] = [];
    const err: string[] = [];
    const code = await main(argv, { out: (t) => out.push(t), err: (t) => err.push(t), env });
    return { code, out: out.join("\n"), err: err.join("\n") };
  };
  return { ledger, answers, state, escalate, run };
}

describe("nolos escalations", () => {
  it("lists, proposes, refuses the maker as checker, and approves", async () => {
    const { ledger, answers, state, escalate, run } = await setup();
    const { hold, e } = await escalate(6_000n, "k1");
    expect((await run(["list", "--host", HOST])).out).toBe(`${e}\thold ${hold.id}\topen`);
    answers.set("k1", "committed");
    const resolve = ["resolve", e, "--host", HOST, "--evidence", "final_status", "--ref", "mtn#k1", "--expect", "delivered"];
    const proposed = await run(resolve);
    expect(proposed.code).toBe(0);
    expect(proposed.out).toMatch(/^proposed (p\d+) for e\d+: delivered \(final_status mtn#k1\) by maker/);
    const id = /proposed (p\d+)/.exec(proposed.out)?.[1] ?? "";
    expect(await ledger.state(hold)).toBe("Escalated");
    expect((await run(["list", "--host", HOST])).out).toContain(`${id}\tproposal for ${e}: delivered\topen\tby maker`);
    const same = await run(["approve", id, "--host", HOST]);
    expect(same).toMatchObject({ code: 1, err: expect.stringContaining("refused (same_approver)") });
    state.identity = "checker";
    const approved = await run(["approve", id, "--host", HOST]);
    expect(approved.code).toBe(0);
    expect(approved.out).toBe(`resolved ${e}: delivered (final_status mtn#k1), 6,000 XAF moved, approved by maker and checker`);
    expect(await ledger.state(hold)).toBe("Delivered");
    expect((await run(["list", "--host", HOST])).out).toBe("nothing open");
    const all = JSON.parse((await run(["list", "--all", "--json", "--host", HOST])).out) as { escalations: { outcome?: string }[] };
    expect(all.escalations.map((x) => x.outcome)).toEqual(["delivered"]);
    const shown = JSON.parse((await run(["show", e, "--host", HOST])).out) as { resolution: { approvers: string[] } };
    expect(shown.resolution.approvers).toEqual(["maker", "checker"]);
    expect(state.policies[0]).toEqual({
      secondApproverAbove: { XAF: 5_000n },
      destinations: { suspense: { XAF: "acct:suspense" }, unattributed: { XAF: "acct:u" }, collection_received: { XAF: "acct:c" } },
    });
    expect(state.closed).toBe(state.policies.length);
  });

  it("a refusal exits 1 and resolves nothing", async () => {
    const { ledger, answers, escalate, run } = await setup();
    const { hold, e } = await escalate(100n, "k1");
    answers.set("k1", "committed");
    const r = await run(["resolve", e, "--host", HOST, "--evidence", "final_status", "--ref", "mtn#k1", "--expect", "refunded"]);
    expect(r.code).toBe(1);
    expect(r.err).toContain("refused (outcome_mismatch): the evidence says delivered, not refunded");
    expect(await ledger.state(hold)).toBe("Escalated");
    const ok = await run(["resolve", e, "--host", HOST, "--evidence=final_status", "--ref=mtn#k1", "--expect=delivered"]);
    expect(ok.out).toBe(`resolved ${e}: delivered (final_status mtn#k1), 100 XAF moved, approved by maker`);
  });

  it("never takes a typed status, destination or approver", async () => {
    const { escalate, run } = await setup();
    const { e } = await escalate(100n, "k1");
    for (const flag of ["--status", "--destination", "--approver", "--amount"]) {
      const r = await run(["resolve", e, "--host", HOST, flag, "x", "--evidence", "final_status", "--ref", "mtn#k1", "--expect", "delivered"]);
      expect(r.code, flag).toBe(1);
      expect(r.err).toContain(`unknown option ${flag}`);
    }
    expect((await run(["resolve", e, "--host", HOST, "--evidence", "status", "--ref", "x", "--expect", "delivered"])).err).toContain(
      "unknown evidence kind `status`",
    );
    expect((await run(["resolve", e, "--host", HOST, "--evidence", "final_status", "--ref", "x", "--expect", "paid"])).err).toContain(
      "unknown outcome `paid`",
    );
    expect((await run(["resolve", e, "--host", HOST, "--evidence", "final_status", "--expect", "delivered"])).err).toContain("resolve needs --ref");
    expect((await run(["frobnicate"])).code).toBe(1);
    expect((await run(["list"])).err).toContain("list needs --host");
    expect((await run(["list", "--host", HOST], {})).err).toContain(`${POLICY_ENV} is not set`);
    const help = await run(["--help"]);
    expect(help.code).toBe(0);
    expect(help.err).toContain("usage: nolos escalations");
  });

  it("a host module without a factory is a usage error", async () => {
    const { run } = await setup();
    const notHost = fileURLToPath(new URL("./fixtures/not-a-host.ts", import.meta.url));
    const r = await run(["list", "--host", notHost]);
    expect(r.code).toBe(1);
    expect(r.err).toContain("exports no `escalations` factory");
  });
});
