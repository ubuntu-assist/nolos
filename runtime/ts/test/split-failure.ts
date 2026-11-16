// A failed split stops the flow (`01` §5, ADR-0048), on every storage: `tests/codegen/ts/
// split_failure.nolos` with a fake switch, crashed by `crash_after(n)` after each effect and
// retried by another process.
//
// Each run must leave a balanced ledger, no hold left `Reserved` or `Pending` and no money loose
// in custody, the escalations decision 1 asks for (each with `reason: "split_failed"`), one
// `split_failed` journal entry, and one POST per key. A retry, crashed or not, ends like the run
// without the crash, and asking again returns the same `Stopped` result.
import { describe, expect, it } from "vitest";

import * as sf from "../../../tests/codegen/ts/out/split_failure/split_failure.js";
import { Amount, createRuntime, DeferScheduler, FlowStopped, idemKey, ManualClock, msisdn } from "../src/index.js";
import type { Collection, DeferStore, Hold, HoldProbe, InvocationResult, Runtime, SegmentTable, WalletRef } from "../src/index.js";
import { issueHoldProbe, issueReceipt } from "../src/internal.js";
import type { TestLedger } from "./conformance.js";
import type { MakeStorage, Storage } from "./durable.js";
import { Crash, CrashAfter } from "./faults.js";

const xaf = (n: bigint) => Amount.of(n, "XAF");
const LEASE = 10_000;
const table = sf.segments as SegmentTable<never>;
const SWITCH = "split_failure::Switch";
const MOMO = "split_failure::Momo";

/** The rails all processes share: one execution per key; `late` keys are answered later. */
class Rails {
  readonly posts: string[] = [];
  /** The 1-based request to lose on the way (never executed), if any. */
  drop?: number;
  private readonly done = new Map<string, { hold: string; ref: string; amount: Amount }>();

  constructor(private readonly ledger: TestLedger) {}

  private async request(binding: string, hold: Hold | Collection, key: string): Promise<unknown> {
    this.posts.push(key);
    if (this.drop === this.posts.length) {
      return { tag: "Unknown", value: issueHoldProbe(hold.id, binding, key, "op", hold.amount) };
    }
    const ref = `ref-${key}`;
    if (hold.kind === "collection") {
      await this.ledger.recordDeposit(binding, ref, hold.amount, key);
    }
    this.done.set(key, { hold: hold.id, ref, amount: hold.amount });
    if (key.startsWith("late")) {
      // Executed, but the answer is lost: the flow defers, and the arm hears `Committed`.
      return { tag: "Unknown", value: issueHoldProbe(hold.id, binding, key, "op", hold.amount) };
    }
    return { tag: "Committed", value: issueReceipt(hold.id, ref, hold.amount) };
  }

  private async lookup(p: HoldProbe): Promise<unknown> {
    const d = this.done.get(p.key);
    return d === undefined
      ? { tag: "Unknown", value: p, notFound: true }
      : { tag: "Committed", value: issueReceipt(d.hold, d.ref, d.amount) };
  }

  clients(): Record<string, Record<string, unknown>> {
    const finality = { notFoundFinalAfterMs: 600_000, idempotencyRetentionMs: 86_400_000 };
    return {
      [SWITCH]: { finality, status: (p: HoldProbe) => this.lookup(p), transfer: (h: Hold, _to: unknown, k: string) => this.request(SWITCH, h, k) },
      [MOMO]: { finality, status: (p: HoldProbe) => this.lookup(p), debit: (c: Collection, _from: unknown, k: string) => this.request(MOMO, c, k) },
    };
  }
}

/** One process over `s`, its rails and durable store crashed by `faults` if given. */
function proc(s: Storage, clock: ManualClock, rails: Rails, owner: string, faults?: CrashAfter) {
  const accounts = { "split_failure::fees": s.ledger.openAccount("fees", "XAF"), "split_failure::payouts": s.ledger.openAccount("payouts", "XAF") };
  let rt: Runtime<never> | undefined;
  const store: DeferStore = faults === undefined ? s.defers : faults.defers(s.defers);
  const worker = new DeferScheduler<never>({ store, segments: table, runtime: () => rt as Runtime<never>, workerId: owner, leaseMs: LEASE });
  const clients = rails.clients();
  rt = createRuntime<never>({
    ledger: s.ledger,
    journal: s.journal,
    rails: (faults === undefined ? clients : faults.rails(clients)) as never,
    defers: worker,
    clock,
    notify: { sms: async () => undefined },
    segments: table,
    accounts,
    durable: faults === undefined ? s.durable : faults.durable(s.durable),
    leaseMs: LEASE,
    pollMs: 5,
    owner,
  }) as Runtime<never>;
  return { rt, worker };
}

/** Every transaction balances; no hold holds funds unless escalated; nothing loose in custody. */
async function sound(ledger: TestLedger): Promise<void> {
  const tx = new Map<string, bigint>();
  const accounts = new Map<string, bigint>();
  for (const e of await ledger.entries()) {
    tx.set(`${e.tx}|${e.currency}`, (tx.get(`${e.tx}|${e.currency}`) ?? 0n) + e.delta);
    accounts.set(`${e.account}|${e.currency}`, (accounts.get(`${e.account}|${e.currency}`) ?? 0n) + e.delta);
  }
  for (const [k, total] of tx) {
    expect(total, k).toBe(0n);
  }
  expect(await ledger.raw("custody", "XAF")).toBe(0n);
  for (const [k, total] of accounts) {
    const id = k.startsWith("hold:") ? k.slice(5).split("|")[0] : undefined;
    if (id !== undefined && total !== 0n) {
      // Only an escalated hold may still hold funds: none is orphaned `Reserved` or `Pending`.
      expect(await ledger.state({ kind: "hold", id } as Hold), `hold ${id} holds ${total}`).toBe("Escalated");
    }
  }
}

interface Ran {
  readonly result: unknown;
  readonly again: unknown;
  readonly trace: readonly string[];
  readonly posts: readonly string[];
  readonly kinds: readonly string[];
  readonly escalations: readonly { kind: string; context?: unknown }[];
  readonly suspense: bigint;
  readonly balance: bigint;
}

type Case = "charge" | "fan" | "fan_by";

const payees = (gross: bigint[], net: bigint[]) =>
  gross.map((g, i) => ({ msisdn: msisdn(`+23767000002${i}`), gross: xaf(g), net: xaf(net[i] as bigint) }));

/** The invocation's arguments, for `w`. */
function args(c: Case, w: WalletRef): [string, unknown[]] {
  switch (c) {
    // `net` 2 000 of 1 000 captured: the split does not fit.
    case "charge":
      return ["split_failure::charge", [w, msisdn("+237670000010"), xaf(1_000n), xaf(2_000n), idemKey("k-charge")]];
    // The second payee's `net` is more than its part: the third part is not paid yet.
    case "fan":
      return ["split_failure::fan", [w, payees([1_000n, 500n, 700n], [900n, 600n, 600n]), xaf(2_200n), idemKey("k-fan")]];
    // The parts add up to 2 200, not 2 100.
    case "fan_by":
      return ["split_failure::fan", [w, payees([1_000n, 500n, 700n], [900n, 400n, 600n]), xaf(2_100n), idemKey("k-fan")]];
  }
}

export function splitFailureSuite(name: string, make: MakeStorage): void {
  /** Invocation `c`, crashed after its `n`-th effect if given, then retried by another process. */
  async function invoke(c: Case, n?: number, drop?: number): Promise<Ran> {
    const clock = new ManualClock(1_000);
    const { a, again } = await make(clock);
    const w = await a.ledger.openWallet("w", [xaf(10_000n)]);
    const rails = new Rails(a.ledger);
    if (drop !== undefined) rails.drop = drop;
    const [flow, as] = args(c, w);
    const faults = new CrashAfter(n);
    let result: InvocationResult | undefined;
    try {
      result = await proc(a, clock, rails, "p", faults).rt.invoke(flow, as, { invocationId: c });
      expect(n === undefined || faults.trace.length < n, "the crash did not happen").toBe(true);
    } catch (e) {
      if (!(e instanceof Crash)) throw e;
      clock.advance(LEASE + 1);
      result = await proc(again(), clock, rails, "q").rt.invoke(flow, as, { invocationId: c });
    }
    const repeat = await proc(again(), clock, rails, "r").rt.invoke(flow, as, { invocationId: c });
    await sound(a.ledger);
    return {
      result,
      again: repeat,
      trace: faults.trace,
      posts: [...rails.posts],
      kinds: await a.kinds(),
      escalations: (await a.ledger.escalations()).map((e) => ({ kind: e.kind, context: e.context })),
      suspense: await a.ledger.raw("suspense", "XAF"),
      balance: (await a.ledger.balance(w, "XAF")).minor,
    };
  }

  /** What each case escalates, by kind, and the money it sends to suspense. */
  const wanted: Record<Case, { kinds: string[]; suspense: bigint; balance: bigint; posts: number }> = {
    // `keep` (Reserved) and the captured 1 000; the first 1 000 was sent.
    charge: { kinds: ["hold", "suspense"], suspense: 1_000n, balance: 7_000n, posts: 1 },
    // The third part (Reserved) and the second payee's 500; the first payee was paid.
    fan: { kinds: ["hold", "suspense"], suspense: 500n, balance: 7_800n, posts: 1 },
    // The pool itself, still Reserved; nothing was sent.
    fan_by: { kinds: ["hold"], suspense: 0n, balance: 7_900n, posts: 0 },
  };

  /** `lost`: one request was lost, so the flow took an `Unknown` path and sent one fewer. */
  function check(c: Case, got: Ran, lost = false) {
    expect(got.result).toMatchObject({ tag: "Stopped", invocationId: c, reason: "split_failed" });
    expect(got.again).toEqual(got.result);
    const escalated = (got.result as { escalated: { kind: string }[] }).escalated;
    expect(escalated.map((e) => e.kind).sort()).toEqual(wanted[c].kinds);
    const stop = got.escalations.filter((e) => (e.context as { reason?: string } | undefined)?.reason === "split_failed");
    expect(stop.map((e) => e.kind).sort()).toEqual(wanted[c].kinds);
    for (const e of stop) {
      expect(e.context).toMatchObject({ reason: "split_failed", invocationId: c });
    }
    expect(got.kinds.filter((k) => k === "split_failed")).toHaveLength(1);
    expect(got.suspense).toBe(wanted[c].suspense);
    if (!lost) {
      expect(got.balance).toBe(wanted[c].balance);
      expect(got.posts).toHaveLength(wanted[c].posts);
    }
    expect(new Set(got.posts).size).toBe(got.posts.length);
  }

  describe(name, () => {
    for (const c of ["charge", "fan", "fan_by"] as const) {
      describe(c, () => {
        it("stops, escalates everything the flow owns, and answers a retry the same", async () => {
          const clean = await invoke(c);
          expect(clean.trace.at(-1)).toBe("commit:stop");
          check(c, clean);
        });

        it("ends like the run without the crash after every crash_after(n)", async () => {
          const clean = await invoke(c);
          for (let n = 1; n <= clean.trace.length; n += 1) {
            const effect = clean.trace[n - 1];
            // ADR-0025 H1: a crash after a write-ahead is never resent; like a lost request.
            const lost = effect === "commit:rail";
            const before = clean.trace.slice(0, n - 1).filter((e) => e === "rail").length;
            const want = lost ? await invoke(c, undefined, before + 1) : clean;
            const got = await invoke(c, n);
            check(c, got, lost);
            check(c, want, lost);
            expect(got.kinds, `crash_after(${n}) (${effect})`).toEqual(want.kinds);
            expect(got.escalations.map((e) => e.kind), `crash_after(${n})`).toEqual(want.escalations.map((e) => e.kind));
            expect(got.balance, `crash_after(${n})`).toBe(want.balance);
            expect(got.posts.length, `crash_after(${n})`).toBe(want.posts.length - (lost ? 1 : 0));
          }
        });
      });
    }

    it("rejects `rt.run` with FlowStopped, having escalated in the same transaction", async () => {
      const clock = new ManualClock(1_000);
      const { a } = await make(clock);
      const w = await a.ledger.openWallet("w", [xaf(10_000n)]);
      const rails = new Rails(a.ledger);
      const [flow, as] = args("charge", w);
      const err = await proc(a, clock, rails, "p").rt.run(table, flow, as).catch((e: unknown) => e);
      expect(err).toBeInstanceOf(FlowStopped);
      expect((err as FlowStopped).escalated.map((e) => e.kind).sort()).toEqual(["hold", "suspense"]);
      await sound(a.ledger);
      expect(await a.ledger.raw("suspense", "XAF")).toBe(1_000n);
    });

    /** `late`: the flow defers; its arm's split does not fit, and stops that arm only. */
    async function arm(n?: number) {
      const clock = new ManualClock(1_000);
      const { a, again } = await make(clock);
      const w = await a.ledger.openWallet("w", [xaf(10_000n)]);
      const rails = new Rails(a.ledger);
      const as = [w, msisdn("+237670000011"), xaf(1_000n), xaf(2_000n), idemKey("late-1")];
      const flow = await proc(a, clock, rails, "p").rt.invoke("split_failure::late", as, { invocationId: "late" });
      expect(flow).toEqual({ tag: "Done", value: undefined });
      clock.advance(30_000);
      const faults = new CrashAfter(n);
      let first: Record<string, number> | undefined;
      try {
        first = await proc(a, clock, rails, "a", faults).worker.runDue();
      } catch (e) {
        if (!(e instanceof Crash)) throw e;
      }
      const b = proc(again(), clock, rails, "b");
      for (let i = 0; i < 3; i += 1) {
        clock.advance(LEASE + 1);
        await b.worker.runDue();
      }
      await sound(a.ledger);
      const defers = (await a.ledger.escalations()).map((e) => ({ kind: e.kind, context: e.context }));
      const id = (defers[0]?.context as { defer?: string } | undefined)?.defer;
      const row = id === undefined ? undefined : await b.worker.row(id);
      return { row, first, trace: faults.trace, kinds: await a.kinds(), defers, posts: [...rails.posts], suspense: await a.ledger.raw("suspense", "XAF") };
    }

    it("stops a defer arm only: its row ends done and stopped", async () => {
      const clean = await arm();
      expect(clean.first).toMatchObject({ stopped: 1 });
      expect(clean.trace.at(-1)).toBe("commit:stop");
      expect(clean.defers.map((e) => e.kind)).toEqual(["suspense"]);
      expect(clean.defers[0]?.context).toMatchObject({ reason: "split_failed" });
      expect((clean.defers[0]?.context as { defer?: string }).defer).toBeDefined();
      expect(clean.suspense).toBe(1_000n);
      expect(clean.row).toMatchObject({ state: "done", arm: "committed", stopped: true, interrupted: false, refused: false });
      expect(clean.kinds.filter((k) => k === "split_failed")).toHaveLength(1);
      expect(clean.posts).toEqual(["late-1"]);
      for (let n = 1; n <= clean.trace.length; n += 1) {
        const got = await arm(n);
        expect(got.kinds, `crash_after(${n})`).toEqual(clean.kinds);
        expect(got.defers, `crash_after(${n})`).toEqual(clean.defers.map((d) => ({ ...d, context: got.defers[0]?.context })));
        expect(got.suspense).toBe(1_000n);
        expect(got.row).toMatchObject({ state: "done", arm: "committed", stopped: true });
        expect(got.posts).toEqual(["late-1"]);
      }
    });
  });
}
