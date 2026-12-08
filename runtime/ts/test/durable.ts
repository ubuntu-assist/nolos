// Atomic segments (ADR-0043), on every storage: the generated examples under `rt.invoke`, with a
// fake switch, crashed at every checkpoint and retried.
//
// A crash after segment j commits, or after a rail request is sent, is followed by a retry in
// another process. The retry must end like a run without the crash: the same result, the same
// ledger, the same journal (no segment applied twice), one POST per key, no SMS sent twice. One
// exception is forced by ADR-0025 H1: a crash after the write-ahead but before the request
// leaves is never resent, so the retry's lookup finds nothing and the run takes its `Unknown`
// path, exactly like a run whose request was lost on the way.
import { mkdirSync, writeFileSync } from "node:fs";
import { stdout } from "node:process";
import { fileURLToPath } from "node:url";

import { afterAll, describe, expect, it } from "vitest";

import * as cashOut from "../../../tests/codegen/ts/out/examples/cash_out.js";
import * as merchantPay from "../../../tests/codegen/ts/out/examples/merchant_pay.js";
import * as p2pMod from "../../../tests/codegen/ts/out/examples/p2p.js";
import * as payroll from "../../../tests/codegen/ts/out/examples/payroll.js";
import * as remittance from "../../../tests/codegen/ts/out/examples/remittance.js";
import {
  Amount,
  createRuntime,
  Decimal,
  idemKey,
  InMemoryDefers,
  InvocationMismatch,
  LeaseLost,
  InMemoryDirectory,
  ManualClock,
  msisdn,
  ok,
  Pin,
} from "../src/index.js";
import type {
  AccountRef,
  Collection,
  Defers,
  Directory,
  DurableStore,
  FinalNote,
  Hold,
  HoldProbe,
  InvocationResult,
  JournalSink,
  Runtime,
  SegmentTable,
  DeferStore,
  Step,
  WalletRef,
} from "../src/index.js";
import { issueAbort, issueHoldProbe, issueQuote, issueReceipt } from "../src/internal.js";
import { DeferScheduler } from "../src/index.js";
import type { JournalEntry, StatusSource } from "../src/index.js";
import type { TestLedger } from "./conformance.js";

/** One storage that two processes share: a ledger, the durable store and the journal. */
export interface Storage {
  readonly ledger: TestLedger;
  readonly durable: DurableStore;
  readonly journal: JournalSink;
  /** This process's view of the storage's defer rows (ADR-0044 decision 3). */
  readonly defers: DeferStore;
  /** The journal's entry kinds, in order. */
  kinds(): Promise<string[]>;
  /** The journal's entries, in order. */
  entries(): Promise<readonly JournalEntry[]>;
}

/** Fresh storage; `again` gives a second process's view of the same one. */
export type MakeStorage = (clock: ManualClock) => Promise<{ readonly a: Storage; readonly again: () => Storage }>;

const LEASE = 10_000;
/** The fake switch's finality and retention (ADR-0044 decision 7). */
const FINALITY = { notFoundFinalAfterMs: 30_000, idempotencyRetentionMs: 86_400_000 };
const xaf = (n: bigint) => Amount.of(n, "XAF");
const SCREEN = "Request received. You will get an SMS.";
const usd = (n: bigint) => Amount.of(n, "USD");

/** A simulated crash: the process stops here. */
class Crash extends Error {}

/**
 * The effects of the first process, counted as the simulator's `crash_after(k)` counts them
 * (`docs/10-testing.md` §1): each segment commit (`commit:<step>`) and each request sent
 * (`send`), in order. With `at`, the process crashes right after its `at`-th effect.
 */
class Effects {
  readonly trace: string[] = [];
  at?: number;
  hit(what: string): void {
    this.trace.push(what);
    if (this.trace.length === this.at) {
      throw new Crash(`after effect ${this.at} (${what})`);
    }
  }
}

/** One row of a crash sweep's table. */
interface SweepRow {
  readonly flow: string;
  readonly n: number;
  readonly run: number;
  passed: boolean;
}

/** Prints a crash sweep's table and keeps it in `target/crash-sweeps/<name>.md`. */
function recordSweep(name: string, rows: readonly SweepRow[]): void {
  const lines = [
    `crash sweep \`${name}\``,
    "",
    "| flow | n | crash points run | all passed |",
    "|---|---|---|---|",
    ...rows.map((r) => `| ${r.flow} | ${r.n} | ${r.run} | ${r.passed ? "yes" : "no"} |`),
  ];
  const text = lines.join("\n") + "\n";
  // Straight to stdout: the table belongs in the test output, after the suite.
  stdout.write(`${text}\n`);
  const dir = fileURLToPath(new URL("../../../target/crash-sweeps/", import.meta.url));
  mkdirSync(dir, { recursive: true });
  writeFileSync(`${dir}${name}.md`, text);
}

/**
 * A switch shared by all processes: it executes each request once, by key, and answers a lookup
 * for a key it executed. A dropped request is lost on the way (never executed).
 */
class Switch {
  readonly posts: string[] = [];
  private readonly done = new Map<string, { hold: string; ref: string; amount: Amount }>();
  /** The 1-based request to lose, if any. */
  drop?: number;
  /** The 1-based request after whose sending the process crashes, if any. */
  crashAfterSend?: number;
  /** The first process's effects, for the per-flow sweep. */
  effects?: Effects;
  /** For a collection: the rail reports a commit with no deposit, a short one, or aborts after depositing. */
  deposit?: "none" | "short" | "abort_with";

  constructor(private readonly ledger: TestLedger) {}

  async request(binding: string, hold: Hold | Collection, key: string): Promise<unknown> {
    this.posts.push(key);
    const n = this.posts.length;
    if (this.drop === n) {
      return { tag: "Unknown", value: issueHoldProbe(hold.id, binding, key, "op", hold.amount) };
    }
    const ref = `ref-${key}`;
    if (hold.kind === "collection" && this.deposit !== "none") {
      const minor = this.deposit === "short" ? hold.amount.minor - 1n : hold.amount.minor;
      await this.ledger.recordDeposit(binding, ref, Amount.of(minor, hold.amount.currency, hold.amount.scale), key);
    }
    if (this.deposit === "abort_with") {
      return { tag: "Aborted", value: issueAbort(hold.id, "declined") };
    }
    this.done.set(key, { hold: hold.id, ref, amount: hold.amount });
    this.effects?.hit("send");
    if (this.crashAfterSend === n) {
      throw new Crash(`after sending request ${n}`);
    }
    return { tag: "Committed", value: issueReceipt(hold.id, ref, hold.amount) };
  }

  /** A lookup by key (ADR-0039): the outcome of an executed request, else Unknown. */
  /** How many lookups were asked. */
  lookups = 0;

  async lookup(probe: HoldProbe): Promise<unknown> {
    this.lookups += 1;
    const d = this.done.get(probe.key);
    return d === undefined
      ? { tag: "Unknown", value: probe, notFound: true }
      : { tag: "Committed", value: issueReceipt(d.hold, d.ref, d.amount) };
  }

  /** Rail clients for `bindings`, each with the generated operation names. */
  rails(bindings: Record<string, string[]>): Record<string, Record<string, unknown>> {
    const out: Record<string, Record<string, unknown>> = {};
    for (const [binding, ops] of Object.entries(bindings)) {
      const client: Record<string, unknown> = { status: (p: HoldProbe) => this.lookup(p), finality: FINALITY };
      for (const op of ops) {
        client[op] = (...a: unknown[]) => this.request(binding, a[0] as Hold | Collection, a.at(-1) as string);
      }
      out[binding] = client;
    }
    return out;
  }
}

/** What an example needs: its table, flow, rails, and a setup that gives the arguments. */
interface Example {
  readonly name: string;
  readonly table: SegmentTable<never>;
  readonly flow: string;
  readonly rails: Record<string, string[]>;
  /** The step each segment of a run without a crash ends with, in order. */
  readonly steps: readonly Step["tag"][];
  /**
   * A session step's screen, written by the final segment when the step has outlived its budget
   * (ADR-0052): this run's step always has.
   */
  readonly note?: FinalNote;
  setup(ledger: TestLedger): Promise<{
    args: unknown[];
    accounts: Record<string, AccountRef>;
    watch: (WalletRef | AccountRef)[];
    directory?: Directory;
  }>;
}

const examples: readonly Example[] = [
  {
    name: "p2p",
    table: p2pMod.segments as SegmentTable<never>,
    flow: "p2p::p2p",
    steps: ["rail", "done"],
    rails: { "p2p::Switch": ["transfer"] },
    async setup(l) {
      const alice = await l.openWallet("alice", [xaf(10_000n)]);
      return { args: [alice, msisdn("+237670000001"), xaf(3_000n), idemKey("k-p2p")], accounts: {}, watch: [alice] };
    },
  },
  {
    name: "cash_out",
    table: cashOut.segments as SegmentTable<never>,
    flow: "cash_out::cash_out",
    steps: ["rail", "done"],
    rails: { "cash_out::Orange_Money": ["debit"] },
    async setup(l) {
      const float = await l.openWallet("agent", [xaf(0n)]);
      const revenue = l.openAccount("revenue", "XAF");
      const customer = { msisdn: msisdn("+237670000002"), wallet: { kind: "wallet" as const, id: "customer" } };
      const agent = { msisdn: msisdn("+237670000003"), float };
      return {
        args: [customer, agent, xaf(5_000n), idemKey("k-cash")],
        accounts: { "cash_out::revenue": revenue },
        watch: [float, revenue],
      };
    },
  },
  {
    name: "merchant_pay",
    table: merchantPay.segments as SegmentTable<never>,
    flow: "merchant_pay::pay",
    steps: ["rail", "done"],
    rails: { "merchant_pay::MTN_MoMo": ["debit"] },
    async setup(l) {
      const shop = await l.openWallet("shop", [xaf(0n)]);
      const fees = l.openAccount("fees", "XAF");
      const customer = { msisdn: msisdn("+237670000004"), wallet: { kind: "wallet" as const, id: "customer" } };
      const merchant = { msisdn: msisdn("+237670000005"), wallet: shop, name: "Shop" };
      return {
        args: [customer, merchant, xaf(10_000n), idemKey("k-pay")],
        accounts: { "merchant_pay::fees": fees },
        watch: [shop, fees],
      };
    },
  },
  {
    name: "remittance",
    table: remittance.segments as SegmentTable<never>,
    flow: "remittance::remit",
    steps: ["quote", "rail", "done"],
    rails: { "remittance::MTN_MoMo": ["credit"] },
    async setup(l) {
      const wallet = await l.openWallet("sender", [usd(10_000n)]);
      const dust = l.openAccount("fx_dust", "USD");
      const pool = l.openAccount("payout_pool", "XAF");
      await l.fundDesk(xaf(10_000_000n));
      const sender = { msisdn: msisdn("+237670000006"), wallet };
      return {
        args: [sender, msisdn("+237670000007"), usd(2_550n), idemKey("k-remit")],
        accounts: { "remittance::fx_dust": dust, "remittance::payout_pool": pool },
        watch: [wallet, dust, pool],
      };
    },
  },
  {
    // `merchant_pay`'s `execute` step body, its step timed out: the screen goes through the
    // outbox in the final segment (ADR-0052).
    name: "merchant_pay session step, timed out",
    table: merchantPay.segments as SegmentTable<never>,
    flow: "merchant_pay::PayMerchant$execute",
    steps: ["call", "rail", "done", "done"],
    rails: { "merchant_pay::MTN_MoMo": ["debit"] },
    note: { to: "+237670000004", text: SCREEN, id: "ussd:s1:execute:screen", when: () => true },
    async setup(l) {
      const shop = await l.openWallet("shop", [xaf(0n)]);
      const fees = l.openAccount("fees", "XAF");
      const customer = { msisdn: msisdn("+237670000004"), wallet: { kind: "wallet" as const, id: "customer" } };
      const directory = new InMemoryDirectory(
        { M1: { msisdn: msisdn("+237670000005"), wallet: shop, name: "Shop" } },
        { [customer.msisdn]: "1234" },
      );
      return {
        args: [customer, idemKey("k-ussd"), "M1", xaf(10_000n), new Pin("1234")],
        accounts: { "merchant_pay::fees": fees },
        watch: [shop, fees],
        directory,
      };
    },
  },
  {
    name: "payroll",
    table: payroll.segments as SegmentTable<never>,
    flow: "payroll::payroll",
    steps: ["call", "rail", "done", "call", "rail", "done", "done"],
    rails: { "payroll::MTN_MoMo": ["credit"] },
    async setup(l) {
      const company = await l.openWallet("company", [xaf(100_000n)]);
      const staff = [
        { id: "e1", msisdn: msisdn("+237670000008"), salary: xaf(20_000n) },
        { id: "e2", msisdn: msisdn("+237670000009"), salary: xaf(30_000n) },
      ];
      return { args: [company, staff, idemKey("k-payroll")], accounts: {}, watch: [company] };
    },
  },
];

/** A process: a runtime over `s`, with its own owner. */
function process(
  s: Storage,
  clock: ManualClock,
  ex: Example,
  sw: Switch,
  defers: Defers,
  sent: string[],
  accounts: Record<string, AccountRef>,
  owner: string,
  directory?: Directory,
): Runtime<never> {
  return createRuntime({
    ...(directory === undefined ? {} : { directory }),
    ledger: s.ledger,
    journal: s.journal,
    rails: sw.rails(ex.rails) as never,
    defers,
    clock,
    fx: {
      quote: async (from, to, o) => ok(issueQuote(from, to, Decimal.parse("600"), clock.now() + o.validMs, o.max)),
    },
    notify: {
      sms: async (_to, text, id) => {
        sent.push(`${id ?? "?"}|${text}`);
      },
    },
    accounts,
    segments: ex.table,
    durable: s.durable,
    leaseMs: LEASE,
    pollMs: 5,
    owner,
  }) as Runtime<never>;
}

/** `durable`, crashing right after its `after`-th segment commits; it reports each step. */
function crashing(durable: DurableStore, after: number | undefined, steps: string[], effects?: Effects): DurableStore {
  let commits = 0;
  return new Proxy(durable, {
    get(target, prop, receiver) {
      const v: unknown = Reflect.get(target, prop, receiver);
      if (prop === "segment") {
        return async (fn: never) => {
          const step = (await (v as (f: never) => Promise<Step>).call(target, fn)) as Step;
          commits += 1;
          steps.push(step.tag);
          effects?.hit(`commit:${step.tag}`);
          if (commits === after) {
            throw new Crash(`after segment ${commits}`);
          }
          return step;
        };
      }
      return typeof v === "function" ? (v as (...a: unknown[]) => unknown).bind(target) : v;
    },
  });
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

/** The end state a test compares. */
interface Outcome {
  result: InvocationResult;
  balances: string[];
  kinds: string[];
  posts: string[];
  sms: string[];
  defers: number;
  steps: string[];
  /** The first process's effects. */
  trace: string[];
}

export function durableSuite(name: string, make: MakeStorage): void {
  const rows: SweepRow[] = [];
  afterAll(() => recordSweep(`ts-${name.toLowerCase().replace(/[^a-z0-9]+/g, "-")}`, rows));
  /** One run: optionally crashing after commit `after` or after sending request `send`. */
  async function scenario(
    ex: Example,
    crash: { after?: number; send?: number; drop?: number; effect?: number },
  ): Promise<Outcome> {
    const clock = new ManualClock(1_000);
    const { a, again } = await make(clock);
    const { args, accounts, watch, directory } = await ex.setup(a.ledger);
    const opts = (invocationId: string) => ({ invocationId, ...(ex.note === undefined ? {} : { note: ex.note }) });
    const sw = new Switch(a.ledger);
    const defers = new InMemoryDefers(clock);
    const sent: string[] = [];
    const steps: string[] = [];
    if (crash.drop !== undefined) sw.drop = crash.drop;
    if (crash.send !== undefined) sw.crashAfterSend = crash.send;
    const effects = new Effects();
    if (crash.effect !== undefined) effects.at = crash.effect;
    sw.effects = effects;
    const first: Storage = { ...a, durable: crashing(a.durable, crash.after, steps, effects) };
    let result: InvocationResult;
    try {
      result = await process(first, clock, ex, sw, defers, sent, accounts, "a", directory).invoke(ex.flow, args, opts("inv"));
      expect(
        crash.after === undefined && crash.send === undefined && crash.effect === undefined,
        "the crash did not happen",
      ).toBe(true);
    } catch (e) {
      if (!(e instanceof Crash)) {
        throw e;
      }
      // Another process retries once the dead one's lease has lapsed.
      delete sw.crashAfterSend;
      delete sw.effects;
      delete effects.at;
      clock.advance(LEASE + 1);
      const b = again();
      result = await process(b, clock, ex, sw, defers, sent, accounts, "b", directory).invoke(ex.flow, args, opts("inv"));
    }
    await balanced(a.ledger);
    const balances: string[] = [];
    for (const w of watch) {
      const currencies = w.kind === "account" ? [w.currency] : ["XAF", "USD"];
      for (const c of currencies) {
        balances.push(`${w.id}:${(await a.ledger.balance(w, c)).toString()}`);
      }
    }
    return { result, balances, kinds: await a.kinds(), posts: [...sw.posts], sms: sent, defers: defers.records.length, steps, trace: [...effects.trace] };
  }

  /** What a crashed run must end like. */
  function same(got: Outcome, want: Outcome) {
    expect(got.result).toEqual(want.result);
    expect(got.balances).toEqual(want.balances);
    // No segment applied twice: the journal is entry for entry the one of the expected run.
    expect(got.kinds).toEqual(want.kinds);
    expect(got.defers).toBe(want.defers);
    // One POST per key, and never a resend.
    expect(new Set(got.posts).size).toBe(got.posts.length);
    expect(got.sms.map((s) => s.split("|")[1])).toEqual(want.sms.map((s) => s.split("|")[1]));
    expect(new Set(got.sms).size).toBe(got.sms.length);
    // A timed-out step's screen: exactly once, under the session's id (ADR-0052).
    const screens = (o: Outcome) => o.sms.filter((s) => s === `ussd:s1:execute:screen|${SCREEN}`).length;
    expect(screens(got)).toBe(screens(want));
  }

  describe(name, () => {
    for (const ex of examples) {
      describe(ex.name, () => {
        it("runs without a crash", async () => {
          const clean = await scenario(ex, {});
          expect(clean.result.tag).toBe("Done");
          const note = ex.note;
          if (note !== undefined) {
            expect(clean.sms.filter((s) => s === `${note.id}|${note.text}`)).toHaveLength(1);
          }
          // The crash points below are these commits.
          expect(clean.steps).toEqual(ex.steps);
          expect(new Set(clean.posts).size).toBe(clean.posts.length);
        });

        // The per-flow crash sweep (`docs/10-testing.md` §1): `n` is the flow's effects (commits
        // and requests sent) in its run with no fault. A crash right after each of them, then a
        // retry in another process, ends like the run without the crash; a crash point one past
        // the last effect never fires, and the harness says so.
        it("ends like the run without the crash, after a crash at every effect", async () => {
          const clean = await scenario(ex, {});
          const n = clean.trace.length;
          const row: SweepRow = { flow: ex.name, n, run: n + 1, passed: false };
          rows.push(row);
          for (let k = 1; k <= n; k += 1) {
            const effect = clean.trace[k - 1] as string;
            const sentBefore = clean.trace.slice(0, k - 1).filter((e) => e === "send").length;
            // Crashed after the write-ahead, before the request left: never resent, so it ends
            // like a run whose request was lost (ADR-0025 H1).
            const lost = effect === "commit:rail";
            const want = await scenario(ex, lost ? { drop: sentBefore + 1 } : {});
            const got = await scenario(ex, { effect: k });
            same(got, want);
            // The lost request was never sent at all: one POST fewer, and never a key twice.
            expect(got.posts.length, `crash after effect ${k} (${effect})`).toBe(want.posts.length - (lost ? 1 : 0));
          }
          await expect(scenario(ex, { effect: n + 1 })).rejects.toThrow(/the crash did not happen/);
          row.passed = true;
        }, 300_000);
      });
    }

    async function p2pRun(owner = "a") {
      const clock = new ManualClock(1_000);
      const { a, again } = await make(clock);
      const ex = examples[0] as Example;
      const { args } = await ex.setup(a.ledger);
      const sw = new Switch(a.ledger);
      const defers = new InMemoryDefers(clock);
      const rt = process(a, clock, ex, sw, defers, [], {}, owner);
      return { clock, a, again, ex, args, sw, defers, rt };
    }

    it("lists the holds a run owns in the order it made them, past ten", async () => {
      // Postgres once ordered them by their text id: "h10" before "h2".
      const clock = new ManualClock(1_000);
      const { a } = await make(clock);
      const alice = await a.ledger.openWallet("alice", [xaf(10_000n)]);
      const made = await a.durable.segment(async (tx, w) => {
        await w.begin("many", { flow: "f", argsHash: "a", irHash: "i", owner: "o", leaseUntil: 50_000, now: clock.now() });
        const ids: string[] = [];
        for (let i = 0; i < 12; i += 1) {
          const r = await tx.reserve(alice, xaf(10n), { expiresAt: 100_000 });
          if (r.tag !== "Ok") throw new Error("no hold");
          await w.track("many", r.value);
          ids.push(r.value.id);
        }
        return ids;
      });
      expect((await a.durable.holds("many")).map((h) => h.id)).toEqual(made);
    });

    it("returns the recorded result to a duplicate, without running again", async () => {
      const { clock, again, ex, args, sw, defers, rt } = await p2pRun();
      const first = await rt.invoke(ex.flow, args, { invocationId: "dup" });
      const second = await process(again(), clock, ex, sw, defers, [], {}, "b").invoke(ex.flow, args, { invocationId: "dup" });
      expect(second).toEqual(first);
      expect(sw.posts).toEqual(["k-p2p"]);
    });

    it("records a business error result and returns it again, with its amounts", async () => {
      const { clock, again, ex, args, sw, defers, rt } = await p2pRun();
      const short = [...args];
      short[2] = xaf(20_000n);
      const first = await rt.invoke(ex.flow, short, { invocationId: "err" });
      expect(first).toMatchObject({ tag: "Done", value: { tag: "Err", error: { reason: "insufficient_funds" } } });
      const second = await process(again(), clock, ex, sw, defers, [], {}, "b").invoke(ex.flow, short, { invocationId: "err" });
      expect(second).toEqual(first);
      if (second.tag === "Done") {
        expect((second.value as { error: { requested: unknown } }).error.requested).toBeInstanceOf(Amount);
      }
      expect(sw.posts).toEqual([]);
    });

    it("hands a defer committed before a crash to the real scheduler, which runs its arm once", async () => {
      const { clock, a, again, ex, args, sw } = await p2pRun();
      // The request is lost: the run schedules its defer, then crashes after its last commit.
      sw.drop = 1;
      let asked = 0;
      const status: StatusSource = {
        async status(probe) {
          asked += 1;
          const m = probe.amount as { currency: string; minor: string; scale: number };
          // A late success: the switch executed the request after all.
          return { tag: "Committed", value: issueReceipt(probe.holdId ?? "", "late", Amount.of(BigInt(m.minor), m.currency, m.scale)) };
        },
      };
      let wrt: Runtime<never> | undefined;
      const worker = new DeferScheduler<never>({
        store: a.defers,
        segments: ex.table,
        runtime: () => wrt as Runtime<never>,
        status,
        workerId: "w",
      });
      wrt = process(a, clock, ex, sw, worker, [], {}, "w");
      const first: Storage = { ...a, durable: crashing(a.durable, ex.steps.length, []) };
      const rt = process(first, clock, ex, sw, worker, [], {}, "a");
      await expect(rt.invoke(ex.flow, args, { invocationId: "df" })).rejects.toThrow(Crash);
      clock.advance(LEASE + 1);
      const retry = await process(again(), clock, ex, sw, worker, [], {}, "b").invoke(ex.flow, args, { invocationId: "df" });
      expect(retry).toMatchObject({ tag: "Done" });
      clock.advance(60_000);
      expect(await worker.runDue()).toMatchObject({ done: 1, refused: 0 });
      expect(await worker.runDue()).toMatchObject({ done: 0, refused: 0, rescheduled: 0 });
      expect(asked).toBe(1);
      expect(sw.posts).toEqual(["k-p2p"]);
      const alice = { kind: "wallet" as const, id: "alice" } as WalletRef;
      expect((await a.ledger.balance(alice, "XAF")).toString()).toBe(xaf(7_000n).toString());
      await balanced(a.ledger);
    });

    it("schedules a defer with the hold's write-ahead time and the adapter's retention", async () => {
      const { clock, ex, args, sw, defers, rt } = await p2pRun();
      sw.drop = 1;
      const at = clock.now();
      clock.advance(5);
      await rt.invoke(ex.flow, args, { invocationId: "rt" });
      expect(defers.records).toHaveLength(1);
      // The write-ahead happened in segment 0, at `at + 5`: that is the request's send time.
      expect(defers.records[0]).toMatchObject({ sentAt: at + 5, retentionMs: FINALITY.idempotencyRetentionMs });
    });

    it("never sends a key bound to another hold: Aborted(DuplicateKey), journaled", async () => {
      const { clock, a, ex, args, sw, defers, rt } = await p2pRun();
      const first = await rt.invoke(ex.flow, args, { invocationId: "k1" });
      // Another invocation, the same key: the switch already has it for the first hold.
      const second = await process(a, clock, ex, sw, defers, [], {}, "a").invoke(ex.flow, args, { invocationId: "k2" });
      expect(first).toEqual({ tag: "Done", value: { tag: "Ok", value: undefined } });
      expect(second).toEqual(first);
      expect(sw.posts).toEqual(["k-p2p"]);
      expect(sw.lookups).toBe(0);
      const kinds = await a.kinds();
      expect(kinds.filter((k) => k === "duplicate_key")).toHaveLength(1);
      expect(kinds.filter((k) => k === "void")).toHaveLength(1);
      const alice = { kind: "wallet", id: "alice" } as WalletRef;
      expect((await a.ledger.balance(alice, "XAF")).toString()).toBe(xaf(7_000n).toString());
      await balanced(a.ledger);
    });

    it("resumes a duplicate's crash as the same abort, without asking the rail", async () => {
      const { clock, a, again, ex, args, sw, defers, rt } = await p2pRun();
      await rt.invoke(ex.flow, args, { invocationId: "k1" });
      const crashed: Storage = { ...a, durable: crashing(a.durable, 1, []) };
      await expect(process(crashed, clock, ex, sw, defers, [], {}, "a").invoke(ex.flow, args, { invocationId: "k2" })).rejects.toThrow(
        Crash,
      );
      clock.advance(LEASE + 1);
      const retry = await process(again(), clock, ex, sw, defers, [], {}, "b").invoke(ex.flow, args, { invocationId: "k2" });
      expect(retry).toEqual({ tag: "Done", value: { tag: "Ok", value: undefined } });
      expect(sw.posts).toEqual(["k-p2p"]);
      expect(sw.lookups).toBe(0);
      expect((await a.kinds()).filter((k) => k === "duplicate_key")).toHaveLength(1);
      await balanced(a.ledger);
    });

    describe("deposits against reports (ADR-0044 decision 6)", () => {
      async function cashOut(deposit: "none" | "short" | "abort_with", crashAfterSend = false) {
        const clock = new ManualClock(1_000);
        const { a, again } = await make(clock);
        const ex = examples[1] as Example;
        const { args, accounts } = await ex.setup(a.ledger);
        const sw = new Switch(a.ledger);
        sw.deposit = deposit;
        if (crashAfterSend) sw.crashAfterSend = 1;
        const defers = new InMemoryDefers(clock);
        let result: InvocationResult;
        try {
          result = await process(a, clock, ex, sw, defers, [], accounts, "a").invoke(ex.flow, args, { invocationId: "dep" });
        } catch (e) {
          if (!(e instanceof Crash)) throw e;
          delete sw.crashAfterSend;
          clock.advance(LEASE + 1);
          result = await process(again(), clock, ex, sw, defers, [], accounts, "b").invoke(ex.flow, args, { invocationId: "dep" });
        }
        const exceptions = (await a.ledger.escalations()).filter((e) => e.kind === "exception");
        return { a, sw, defers, result, kinds: await a.kinds(), exceptions };
      }

      for (const [deposit, cause] of [
        ["none", "committed_without_deposit"],
        ["short", "short_deposit"],
      ] as const) {
        for (const crash of [false, true]) {
          it(`a commit with ${deposit === "none" ? "no" : "a short"} deposit is Unknown, with one exception${crash ? ", also by lookup after a crash" : ""}`, async () => {
            const { a, sw, defers, result, kinds, exceptions } = await cashOut(deposit, crash);
            expect(result.tag).toBe("Done");
            expect(exceptions.map((e) => (e.context as { cause: string }).cause)).toEqual([cause]);
            expect(kinds.filter((k) => k === "deposit_mismatch")).toHaveLength(1);
            expect(kinds).not.toContain("post");
            // The program took its Unknown path: the collection waits for reconciliation.
            expect(defers.records).toHaveLength(1);
            expect(sw.posts).toHaveLength(1);
            await balanced(a.ledger);
          });
        }
      }

      it("an abort for a collection that has a deposit opens an exception; the deposit is nobody's", async () => {
        const { a, result, kinds, exceptions } = await cashOut("abort_with");
        expect(result.tag).toBe("Done");
        expect(exceptions.map((e) => (e.context as { cause: string }).cause)).toEqual(["deposit_with_abort"]);
        expect(kinds).toContain("void");
        expect((await a.ledger.unattributedOf("cash_out::Orange_Money")).length).toBeGreaterThan(0);
        await balanced(a.ledger);
      });
    });

    it("records a final \"not found\" once as never_received; the program still sees Unknown", async () => {
      const { clock, a, again, ex, args, sw, defers } = await p2pRun();
      // The write-ahead commits, then the process dies before the request leaves.
      const crashed: Storage = { ...a, durable: crashing(a.durable, 1, []) };
      await expect(process(crashed, clock, ex, sw, defers, [], {}, "a").invoke(ex.flow, args, { invocationId: "nf" })).rejects.toThrow(Crash);
      clock.advance(LEASE + 1);
      // Too early for A4: the resume's lookup is "not found", Unknown, and nothing is recorded.
      const rt = process(again(), clock, ex, sw, defers, [], {}, "b");
      const retry = await rt.invoke(ex.flow, args, { invocationId: "nf" });
      expect(retry.tag).toBe("Done");
      expect(sw.posts).toEqual([]);
      expect(defers.records).toHaveLength(1);
      expect(await a.kinds()).not.toContain("never_received");
      // Past `not_found_final_after`: final as never received, recorded once, still Unknown.
      clock.advance(FINALITY.notFoundFinalAfterMs);
      const p = issueHoldProbe(defers.records[0]!.probe.holdId!, "p2p::Switch", "k-p2p", "transfer", xaf(3_000n));
      expect((await rt.status(p)).tag).toBe("Unknown");
      expect((await rt.status(p)).tag).toBe("Unknown");
      const kinds = await a.kinds();
      expect(kinds.filter((k) => k === "never_received")).toHaveLength(1);
      expect(sw.posts).toEqual([]);
      await balanced(a.ledger);
    });

    it("refuses the same id with other arguments", async () => {
      const { ex, args, sw, rt } = await p2pRun();
      await rt.invoke(ex.flow, args, { invocationId: "mm" });
      const other = [...args];
      other[2] = xaf(4_000n);
      await expect(rt.invoke(ex.flow, other, { invocationId: "mm" })).rejects.toThrow(InvocationMismatch);
      expect(sw.posts).toEqual(["k-p2p"]);
    });

    it("joins a concurrent duplicate in the process, and makes another process wait", async () => {
      const { clock, again, ex, args, sw, defers, rt } = await p2pRun();
      const one = rt.invoke(ex.flow, args, { invocationId: "cc" });
      const two = rt.invoke(ex.flow, args, { invocationId: "cc" });
      const three = process(again(), clock, ex, sw, defers, [], {}, "b").invoke(ex.flow, args, { invocationId: "cc" });
      const [x, y, z] = await Promise.all([one, two, three]);
      expect(y).toEqual(x);
      expect(z).toEqual(x);
      expect(sw.posts).toEqual(["k-p2p"]);
    });

    it("stops a run whose lease was taken over; the new owner resumes it", async () => {
      const { clock, a, again, ex, args, sw, defers } = await p2pRun();
      let release = (): void => undefined;
      const gate = new Promise<void>((r) => (release = r));
      const slow: Switch = Object.create(sw) as Switch;
      slow.request = async (binding, hold, key) => {
        const out = await sw.request(binding, hold, key);
        await gate;
        return out;
      };
      const old = process(a, clock, ex, slow, defers, [], {}, "a").invoke(ex.flow, args, { invocationId: "lt" });
      await new Promise((r) => setTimeout(r, 30));
      clock.advance(LEASE + 1);
      const taken = await process(again(), clock, ex, sw, defers, [], {}, "b").invoke(ex.flow, args, { invocationId: "lt" });
      expect(taken.tag).toBe("Done");
      release();
      await expect(old).rejects.toThrow(LeaseLost);
      expect(sw.posts).toEqual(["k-p2p"]);
      await balanced(a.ledger);
    });

    it("falls back to Interrupted, escalating, only when the code changed (decision 5)", async () => {
      const { clock, a, again, ex, args, sw, defers } = await p2pRun();
      const first: Storage = { ...a, durable: crashing(a.durable, 1, []) };
      await expect(process(first, clock, ex, sw, defers, [], {}, "a").invoke(ex.flow, args, { invocationId: "hm" })).rejects.toThrow(Crash);
      clock.advance(LEASE + 1);
      const original = ex.table[ex.flow] as { hash: string; segments: never[] };
      const changed: Example = { ...ex, table: { [ex.flow]: { ...original, hash: "other-code" } } as SegmentTable<never> };
      const result = await process(again(), clock, changed, sw, defers, [], {}, "b").invoke(ex.flow, args, { invocationId: "hm" });
      expect(result.tag).toBe("Interrupted");
      if (result.tag === "Interrupted") {
        expect(result.escalated.map((e) => e.state)).toEqual(["Pending"]);
      }
      expect(sw.posts).toEqual([]);
      const kinds = await a.kinds();
      expect(kinds).toContain("invocation_interrupted");
      await balanced(a.ledger);
    });
  });
}
