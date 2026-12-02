// Resolving escalations (ADR-0058): the same suite on every ledger, as `conformance.ts`.
import { describe, expect, it } from "vitest";

import { aborted, Amount, committed, EscalationQueue, Journal, ManualClock, ResolutionRefused, unknown } from "../src/index.js";
import type {
  Collection,
  Hold,
  HoldProbe,
  Probe,
  RailClient,
  ResolutionPolicy,
  ResolvingLedger,
  StatementLine,
} from "../src/index.js";
import { issueAbort, issueProbe, issueReceipt } from "../src/internal.js";
import type { TestLedger } from "./conformance.js";

const xaf = (n: bigint) => Amount.of(n, "XAF");
const usd = (n: bigint) => Amount.of(n, "USD");
const expiresAt = 60_000;
const NOT_FOUND_FINAL = 1_000;

type Answer = "committed" | "aborted" | "unknown" | "not_found" | { committed: bigint };

/** A rail whose lookup answers what the test says, per key. */
class FakeRail implements RailClient {
  readonly answers = new Map<string, Answer>();
  asked = 0;
  finality: { notFoundFinalAfterMs: number; idempotencyRetentionMs: number; abortFinalAfterMs?: number } = {
    notFoundFinalAfterMs: NOT_FOUND_FINAL,
    idempotencyRetentionMs: 86_400_000,
  };

  operations(): readonly string[] {
    return ["transfer"];
  }

  async status(probe: HoldProbe | Probe<unknown>) {
    this.asked += 1;
    const a = this.answers.get(probe.key) ?? "unknown";
    const holdId = "holdId" in probe ? probe.holdId : "";
    const amount = "amount" in probe ? probe.amount : xaf(0n);
    if (a === "committed") {
      return committed(issueReceipt(holdId, `ref-${probe.key}`, amount));
    }
    if (a === "aborted") {
      return aborted(issueAbort(holdId, "failed"));
    }
    if (a === "not_found") {
      return { ...unknown(probe), notFound: true as const };
    }
    if (a === "unknown") {
      return unknown(probe);
    }
    return { ...unknown(probe), amountMismatch: true as const, committedAmount: xaf(a.committed) };
  }
}

const policy = (over: Partial<ResolutionPolicy> = {}): ResolutionPolicy => ({
  secondApproverAbove: { XAF: 5_000n, USD: 100_000n },
  destinations: {
    suspense: { XAF: "suspense_release" },
    unattributed: { XAF: "unattributed_release" },
    collection_received: { XAF: "received" },
  },
  ...over,
});

async function setupWith(make: (clock: ManualClock) => Promise<TestLedger>, p: ResolutionPolicy = policy()) {
  const clock = new ManualClock(0);
  const t = await make(clock);
  const ledger = t as unknown as ResolvingLedger & TestLedger;
  const alice = await t.openWallet("alice", [xaf(100_000n), usd(1_000n)]);
  const rail = new FakeRail();
  const lines = new Map<string, StatementLine>();
  const journal = new Journal(clock);
  const queue = new EscalationQueue({
    ledger,
    journal,
    policy: p,
    rails: { mtn: rail },
    statements: { line: async (binding, ref) => lines.get(`${binding}#${ref}`) },
    clock,
  });
  /** A hold sent under `key` and escalated with no evidence; returns it and its escalation. */
  const escalated = async (n: bigint, key: string, currency = "XAF") => {
    const r = await ledger.reserve(alice, Amount.of(n, currency), { expiresAt });
    if (r.tag !== "Ok") throw new Error("no hold");
    await ledger.markPending(r.value, { binding: "mtn", key, requestHash: "rh" });
    const e = await ledger.escalate(r.value);
    return { hold: r.value, e: e.id };
  };
  const line = (l: Omit<StatementLine, "binding" | "statementId">) =>
    lines.set(`mtn#${l.lineRef}`, { binding: "mtn", statementId: "st1", ...l });
  return { clock, ledger, alice, rail, journal, queue, escalated, line };
}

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

async function refused(p: Promise<unknown>, code: ResolutionRefused["code"]): Promise<void> {
  const e = await p.then(
    () => undefined,
    (x: unknown) => x,
  );
  expect(e, `expected a refusal ${code}`).toBeInstanceOf(ResolutionRefused);
  expect((e as ResolutionRefused).code).toBe(code);
}

/** A tiny deterministic generator for the random sequences: an integer below `n`. */
function rng(seed: number): (n: number) => number {
  let s = seed >>> 0;
  return (n) => {
    s = (Math.imul(s, 1_664_525) + 1_013_904_223) >>> 0;
    return (s >>> 8) % n;
  };
}

/** Runs the resolution suite against the ledgers `make` builds, one per test. */
export function resolutionSuite(name: string, make: (clock: ManualClock) => Promise<TestLedger>): void {
  const setup = (p?: ResolutionPolicy) => setupWith(make, p);

  describe(`${name}: resolving escalations (ADR-0058)`, () => {
    describe("outbound holds", () => {
      it("a final commit for n delivers it", async () => {
        const { ledger, alice, rail, queue, journal, escalated } = await setup();
        const { hold, e } = await escalated(1_000n, "k1");
        rail.answers.set("k1", "committed");
        const r = await queue.resolve({ target: e, evidence: { kind: "final_status", ref: "mtn#k1" }, expect: "delivered", approver: "ops1" });
        expect(r.status).toBe("resolved");
        expect(await ledger.state(hold)).toBe("Delivered");
        expect(await ledger.raw("outbound:mtn", "XAF")).toBe(1_000n);
        expect(await ledger.raw(`hold:${hold.id}`, "XAF")).toBe(0n);
        expect(await ledger.balance(alice, "XAF")).toEqual(xaf(99_000n));
        expect((await queue.list("open")).map((x) => x.id)).not.toContain(e);
        expect((await queue.list("resolved")).find((x) => x.id === e)?.outcome).toBe("delivered");
        expect(journal.entries().map((j) => j.kind)).toContain("escalation_resolved");
        await balanced(ledger);
      });

      it("a commit for less delivers part and refunds the rest", async () => {
        const { ledger, alice, rail, queue, escalated } = await setup();
        const { hold, e } = await escalated(1_000n, "k1");
        rail.answers.set("k1", { committed: 600n });
        await queue.resolve({ target: e, evidence: { kind: "final_status", ref: "mtn#k1" }, expect: "partially_delivered", approver: "ops1" });
        expect(await ledger.state(hold)).toBe("Delivered");
        expect(await ledger.raw("outbound:mtn", "XAF")).toBe(600n);
        expect(await ledger.balance(alice, "XAF")).toEqual(xaf(99_400n));
        await balanced(ledger);
      });

      it("a commit for more delivers n and journals a rail dispute", async () => {
        const { ledger, rail, queue, journal, escalated } = await setup();
        const { e } = await escalated(1_000n, "k1");
        rail.answers.set("k1", { committed: 1_200n });
        await queue.resolve({ target: e, evidence: { kind: "final_status", ref: "mtn#k1" }, expect: "delivered", approver: "ops1" });
        expect(await ledger.raw("outbound:mtn", "XAF")).toBe(1_000n);
        expect(journal.entries().map((j) => j.kind)).toContain("rail_dispute");
      });

      it("a final failure refunds it", async () => {
        const { ledger, alice, rail, queue, escalated } = await setup();
        const { hold, e } = await escalated(1_000n, "k1");
        rail.answers.set("k1", "aborted");
        await queue.resolve({ target: e, evidence: { kind: "final_status", ref: "mtn#k1" }, expect: "refunded", approver: "ops1" });
        expect(await ledger.state(hold)).toBe("Refunded");
        expect(await ledger.balance(alice, "XAF")).toEqual(xaf(100_000n));
        await balanced(ledger);
      });

      it("a failure is final only after abort_final_after on an A1′ rail (Q-R2)", async () => {
        const { clock, rail, queue, escalated, line } = await setup();
        rail.finality = { ...rail.finality, abortFinalAfterMs: 10_000 };
        const { e } = await escalated(1_000n, "k1");
        rail.answers.set("k1", "aborted");
        const req = { target: e, evidence: { kind: "final_status" as const, ref: "mtn#k1" }, expect: "refunded" as const, approver: "ops1" };
        await refused(queue.resolve(req), "not_final");
        line({ lineRef: "L1", key: "k1", state: "failed", amount: xaf(1_000n), at: 5_000 });
        const byLine = { ...req, evidence: { kind: "statement_line" as const, ref: "mtn#L1" } };
        clock.advance(12_000);
        await refused(queue.resolve(byLine), "not_final");
        clock.advance(3_000);
        expect((await queue.resolve(byLine)).status).toBe("resolved");
      });

      it("never sent: no write-ahead, a duplicate key, or the runtime's A4 record", async () => {
        const { ledger, alice, rail, queue, clock } = await setup();
        const a = await ledger.reserve(alice, xaf(100n), { expiresAt });
        if (a.tag !== "Ok") throw new Error();
        const ea = await ledger.escalate(a.value);
        await queue.resolve({ target: ea.id, evidence: { kind: "never_sent", ref: `hold:${a.value.id}` }, expect: "refunded", approver: "ops1" });
        expect(await ledger.state(a.value)).toBe("Refunded");

        const b = await ledger.reserve(alice, xaf(100n), { expiresAt });
        const c = await ledger.reserve(alice, xaf(100n), { expiresAt });
        if (b.tag !== "Ok" || c.tag !== "Ok") throw new Error();
        await ledger.markPending(b.value, { binding: "mtn", key: "dup", requestHash: "rh" });
        expect(await ledger.markPending(c.value, { binding: "mtn", key: "dup", requestHash: "rh" })).toBe("duplicate");
        const ec = await ledger.escalate(c.value);
        await queue.resolve({ target: ec.id, evidence: { kind: "never_sent", ref: `hold:${c.value.id}` }, expect: "refunded", approver: "ops1" });
        const eb = await ledger.escalate(b.value);
        // b was sent: it needs evidence about its key, not its id.
        await refused(queue.resolve({ target: eb.id, evidence: { kind: "never_sent", ref: `hold:${b.value.id}` }, expect: "refunded", approver: "ops1" }), "wrong_evidence");
        rail.answers.set("dup", "not_found");
        const req = { target: eb.id, evidence: { kind: "never_sent" as const, ref: "mtn#dup" }, expect: "refunded" as const, approver: "ops1" };
        await refused(queue.resolve(req), "not_final");
        clock.advance(NOT_FOUND_FINAL);
        expect((await queue.resolve(req)).status).toBe("resolved");
        expect(await ledger.balance(alice, "XAF")).toEqual(xaf(100_000n));
        await balanced(ledger);
      });

      it("refuses evidence that is not final, not bound to the hold, or says something else", async () => {
        const { rail, queue, escalated } = await setup();
        const { e } = await escalated(1_000n, "k1");
        await escalated(1_000n, "k2");
        const at = (ref: string, expect: "delivered" | "refunded" = "delivered") =>
          queue.resolve({ target: e, evidence: { kind: "final_status", ref }, expect, approver: "ops1" });
        await refused(at("mtn#k1"), "not_final");
        rail.answers.set("k1", "not_found");
        await refused(at("mtn#k1", "refunded"), "not_final");
        rail.answers.set("k2", "committed");
        await refused(at("mtn#k2"), "wrong_key");
        await refused(at("mtn#nobody"), "wrong_key");
        await refused(at("airtel#k1"), "wrong_key");
        await refused(at("k1"), "bad_reference");
        rail.answers.set("k1", "committed");
        await refused(at("mtn#k1", "refunded"), "outcome_mismatch");
        await refused(queue.resolve({ target: e, evidence: { kind: "deposit", ref: "mtn#x" }, expect: "delivered", approver: "ops1" }), "wrong_key");
        await refused(queue.resolve({ target: "e999", evidence: { kind: "final_status", ref: "mtn#k1" }, expect: "delivered", approver: "ops1" }), "unknown_target");
      });

      it("resolves once: a retry returns the record, other evidence is refused", async () => {
        const { ledger, rail, queue, escalated } = await setup();
        const { e } = await escalated(1_000n, "k1");
        rail.answers.set("k1", "committed");
        const req = { target: e, evidence: { kind: "final_status" as const, ref: "mtn#k1" }, expect: "delivered" as const, approver: "ops1" };
        const first = await queue.resolve(req);
        expect(await queue.resolve(req)).toEqual(first);
        await refused(queue.resolve({ ...req, evidence: { kind: "never_sent", ref: "mtn#k1" } }), "already_resolved");
        expect(await ledger.raw("outbound:mtn", "XAF")).toBe(1_000n);
      });

      it("the store refuses evidence that already resolved another escalation", async () => {
        const { ledger, rail, queue, escalated } = await setup();
        const a = await escalated(1_000n, "k1");
        const b = await escalated(1_000n, "k2");
        rail.answers.set("k1", "committed");
        await queue.resolve({ target: a.e, evidence: { kind: "final_status", ref: "mtn#k1" }, expect: "delivered", approver: "ops1" });
        await refused(
          ledger.applyResolution({
            target: b.e,
            outcome: "delivered",
            evidence: { kind: "final_status", ref: "mtn#k1" },
            detail: {},
            hold: { id: b.hold.id, to: "Delivered" },
            moves: [{ from: `hold:${b.hold.id}`, to: "outbound:mtn", currency: "XAF", minor: 1_000n }],
            moved: xaf(1_000n),
            approvers: ["ops1"],
            at: 0,
          }),
          "evidence_used",
        );
        expect(await ledger.state(b.hold)).toBe("Escalated");
        expect(await ledger.raw("outbound:mtn", "XAF")).toBe(1_000n);
      });
    });

    describe("maker-checker", () => {
      it("above the threshold a proposal waits for a different checker", async () => {
        const { ledger, rail, queue, escalated } = await setup();
        const { hold, e } = await escalated(6_000n, "k1");
        rail.answers.set("k1", "committed");
        const req = { target: e, evidence: { kind: "final_status" as const, ref: "mtn#k1" }, expect: "delivered" as const, approver: "maker" };
        const r = await queue.resolve(req);
        if (r.status !== "proposed") throw new Error("expected a proposal");
        expect(await ledger.state(hold)).toBe("Escalated");
        expect(await ledger.raw("outbound:mtn", "XAF")).toBe(0n);
        expect(await queue.resolve(req)).toEqual(r);
        await refused(queue.resolve({ ...req, approver: "other" }), "proposal_open");
        await refused(queue.approve({ proposal: r.proposal.id, approver: "maker" }), "same_approver");
        await refused(queue.approve({ proposal: "p999", approver: "checker" }), "unknown_proposal");
        const done = await queue.approve({ proposal: r.proposal.id, approver: "checker" });
        if (done.status !== "resolved") throw new Error("expected a resolution");
        expect(done.resolution.approvers).toEqual(["maker", "checker"]);
        expect(await ledger.state(hold)).toBe("Delivered");
        expect(await queue.approve({ proposal: r.proposal.id, approver: "checker" })).toEqual(done);
        expect((await queue.proposals("approved")).map((p) => p.checker)).toEqual(["checker"]);
      });

      it("approve validates the evidence again", async () => {
        const { ledger, rail, queue, escalated } = await setup();
        const { hold, e } = await escalated(6_000n, "k1");
        rail.answers.set("k1", { committed: 3_000n });
        const r = await queue.resolve({ target: e, evidence: { kind: "final_status", ref: "mtn#k1" }, expect: "partially_delivered", approver: "maker" });
        if (r.status !== "proposed") throw new Error();
        rail.answers.set("k1", "unknown");
        await refused(queue.approve({ proposal: r.proposal.id, approver: "checker" }), "not_final");
        rail.answers.set("k1", "committed");
        await refused(queue.approve({ proposal: r.proposal.id, approver: "checker" }), "evidence_changed");
        expect(await ledger.state(hold)).toBe("Escalated");
      });

      it("a currency with no threshold always needs two", async () => {
        const { rail, queue, escalated } = await setup(policy({ secondApproverAbove: {} }));
        const { e } = await escalated(1n, "k1");
        rail.answers.set("k1", "committed");
        const r = await queue.resolve({ target: e, evidence: { kind: "final_status", ref: "mtn#k1" }, expect: "delivered", approver: "maker" });
        expect(r.status).toBe("proposed");
      });
    });

    describe("collections", () => {
      async function collection(s: Awaited<ReturnType<typeof setupWith>>, deposit: bigint) {
        const c: Collection = await s.ledger.expect("mtn", xaf(500n), { expiresAt });
        await s.ledger.markPending(c, { binding: "mtn", key: "ck", requestHash: "rh" });
        if (deposit > 0n) {
          await s.ledger.recordDeposit("mtn", "dep1", xaf(deposit), "ck");
        }
        const e = await s.ledger.escalate(c);
        return { c, e: e.id };
      }

      it("a recorded deposit is received into the policy destination and leaves owed(K)", async () => {
        const s = await setup();
        const { c, e } = await collection(s, 500n);
        expect((await s.ledger.settle("mtn", xaf(1n))).tag).toBe("Err");
        await s.queue.resolve({ target: e, evidence: { kind: "deposit", ref: "mtn#dep1" }, expect: "received", approver: "ops1" });
        expect(await s.ledger.state(c)).toBe("Resolved");
        expect(await s.ledger.raw("account:received", "XAF")).toBe(500n);
        expect(await s.ledger.raw("K:mtn", "XAF")).toBe(0n);
        await balanced(s.ledger);
      });

      it("a final commit with a deposit is received; with none it waits for the deposit", async () => {
        const s = await setup();
        const { e } = await collection(s, 0n);
        s.rail.answers.set("ck", "committed");
        await refused(s.queue.resolve({ target: e, evidence: { kind: "final_status", ref: "mtn#ck" }, expect: "received", approver: "ops1" }), "no_deposit_yet");
      });

      it("a failure with no deposit is not received", async () => {
        const s = await setup();
        const { c, e } = await collection(s, 0n);
        s.rail.answers.set("ck", "aborted");
        await s.queue.resolve({ target: e, evidence: { kind: "final_status", ref: "mtn#ck" }, expect: "not_received", approver: "ops1" });
        expect(await s.ledger.state(c)).toBe("Resolved");
      });

      it("a deposit with failure evidence is a contradiction, refused", async () => {
        const s = await setup();
        const { c, e } = await collection(s, 200n);
        s.rail.answers.set("ck", "aborted");
        await refused(s.queue.resolve({ target: e, evidence: { kind: "final_status", ref: "mtn#ck" }, expect: "not_received", approver: "ops1" }), "contradiction");
        expect(await s.ledger.state(c)).toBe("Escalated");
      });

      it("a deposit after the escalation still counts; after the close it goes to U(K)", async () => {
        const s = await setup();
        const { c, e } = await collection(s, 0n);
        const d = await s.ledger.recordDeposit("mtn", "dep2", xaf(500n), "ck");
        expect(d.collection).toBe(c.id);
        await s.queue.resolve({ target: e, evidence: { kind: "deposit", ref: "mtn#dep2" }, expect: "received", approver: "ops1" });
        const late = await s.ledger.recordDeposit("mtn", "dep3", xaf(100n), "ck");
        expect(late.collection).toBeUndefined();
        expect(await s.ledger.unattributedOf("mtn")).toMatchObject([{ minor: 100n, railRef: "dep3" }]);
        await balanced(s.ledger);
      });

      it("no destination for the currency: refused", async () => {
        const s = await setup(policy({ destinations: {} }));
        const { e } = await collection(s, 500n);
        await refused(s.queue.resolve({ target: e, evidence: { kind: "deposit", ref: "mtn#dep1" }, expect: "received", approver: "ops1" }), "no_destination");
      });
    });

    describe("suspense, unattributed, probes and exceptions", () => {
      it("money in suspense is released in full to its destination", async () => {
        const { ledger, queue } = await setup();
        const e = await ledger.escalate(await ledger.mint(xaf(700n)));
        const shown = await queue.show(e.id);
        const origin = (shown.subject as { originTx: string }).originTx;
        await refused(queue.resolve({ target: e.id, evidence: { kind: "internal_origin", ref: `0:${e.id}` }, expect: "released", approver: "ops1" }), "wrong_key");
        await queue.resolve({ target: e.id, evidence: { kind: "internal_origin", ref: `${origin}:${e.id}` }, expect: "released", approver: "ops1" });
        expect(await ledger.raw("suspense", "XAF")).toBe(0n);
        expect(await ledger.raw("account:suspense_release", "XAF")).toBe(700n);
        await balanced(ledger);
      });

      it("an unattributed deposit is attributed by a statement line naming it", async () => {
        const { ledger, queue, line } = await setup();
        await ledger.recordDeposit("mtn", "r9", xaf(300n), undefined);
        const u = (await queue.list("open")).find((x) => x.kind === "unattributed");
        if (u === undefined) throw new Error("no unattributed record listed");
        line({ lineRef: "L2", railRef: "r8", state: "committed", amount: xaf(300n), at: 0 });
        await refused(queue.resolve({ target: u.id, evidence: { kind: "statement_line", ref: "mtn#L2" }, expect: "attributed", approver: "ops1" }), "wrong_key");
        line({ lineRef: "L3", railRef: "r9", state: "committed", amount: xaf(300n), at: 0 });
        await queue.resolve({ target: u.id, evidence: { kind: "statement_line", ref: "mtn#L3" }, expect: "attributed", approver: "ops1" });
        expect(await ledger.unattributedOf("mtn")).toEqual([]);
        expect(await ledger.raw("K:mtn", "XAF")).toBe(0n);
        expect(await ledger.raw("account:unattributed_release", "XAF")).toBe(300n);
        await balanced(ledger);
      });

      it("a plain probe closes on a final answer for its key", async () => {
        const { ledger, rail, queue } = await setup();
        const e = await ledger.escalate(issueProbe<unknown>("mtn", "pk"));
        rail.answers.set("pk", "aborted");
        await refused(queue.resolve({ target: e.id, evidence: { kind: "final_status", ref: "mtn#other" }, expect: "closed", approver: "ops1" }), "wrong_key");
        const r = await queue.resolve({ target: e.id, evidence: { kind: "final_status", ref: "mtn#pk" }, expect: "closed", approver: "ops1" });
        expect(r.status).toBe("resolved");
      });

      it("an exception closes only once its hold is resolved (Q-R3)", async () => {
        const { ledger, rail, queue, escalated } = await setup();
        const { hold, e } = await escalated(1_000n, "k1");
        const x = await ledger.exception(hold.id, "commit_amount_mismatch");
        if (x === undefined) throw new Error();
        rail.answers.set("k1", "committed");
        const ev = { kind: "final_status" as const, ref: "mtn#k1" };
        await refused(queue.resolve({ target: x.id, evidence: ev, expect: "closed", approver: "ops1" }), "hold_not_terminal");
        await queue.resolve({ target: e, evidence: ev, expect: "delivered", approver: "ops1" });
        const r = await queue.resolve({ target: x.id, evidence: ev, expect: "closed", approver: "ops1" });
        if (r.status !== "resolved") throw new Error();
        expect(r.resolution.evidence.ref).toBe(`${x.id}/mtn#k1`);
        expect(await queue.list("open")).toEqual([]);
      });
    });

    it("random resolution sequences conserve money and agree with the evidence", async () => {
      for (const seed of [1, 2, 3]) {
        const { ledger, alice, rail, queue, escalated, clock } = await setup();
        const next = rng(seed);
        const fates = new Map<string, Answer>();
        const holds: { hold: Hold; e: string; key: string }[] = [];
        for (let i = 0; i < 6; i += 1) {
          const key = `s${seed}k${i}`;
          const h = await escalated(BigInt(100 + next(900)), key);
          const fate = (["committed", "aborted", "not_found", { committed: 50n }] as const)[next(4)] as Answer;
          fates.set(key, fate);
          rail.answers.set(key, fate);
          holds.push({ ...h, key });
        }
        clock.advance(NOT_FOUND_FINAL);
        for (let step = 0; step < 18; step += 1) {
          const h = holds[next(holds.length)];
          if (h === undefined) continue;
          const kind = (["final_status", "never_sent"] as const)[next(2)] ?? "final_status";
          const expect_ = (["delivered", "partially_delivered", "refunded"] as const)[next(3)] ?? "refunded";
          await queue
            .resolve({ target: h.e, evidence: { kind, ref: `mtn#${h.key}` }, expect: expect_, approver: "ops1" })
            .catch((x: unknown) => {
              expect(x).toBeInstanceOf(ResolutionRefused);
            });
          await balanced(ledger);
        }
        let out = 0n;
        let kept = 0n;
        for (const h of holds) {
          const state = await ledger.state(h.hold);
          const fate = fates.get(h.key);
          const n = h.hold.amount.minor;
          if (state === "Delivered") {
            expect(fate === "committed" || typeof fate === "object").toBe(true);
            out += fate === "committed" ? n : 50n;
          } else if (state === "Refunded") {
            expect(fate === "aborted" || fate === "not_found").toBe(true);
          } else {
            expect(state).toBe("Escalated");
            kept += n;
          }
          if (state !== "Escalated") {
            expect(await ledger.raw(`hold:${h.hold.id}`, "XAF")).toBe(0n);
          }
        }
        expect(await ledger.raw("outbound:mtn", "XAF")).toBe(out);
        expect((await ledger.balance(alice, "XAF")).minor).toBe(100_000n - out - kept);
      }
    });
  });
}
