// Flow invocations (ADR-0025 C1, ADR-0040), run on every ledger: the generated `p2p` under
// `rt.invoke`, with a fake switch. Every test checks one POST per key, that every transaction
// balances, and the escalations.
import { describe, expect, it } from "vitest";

import { defers as p2pArms, flows, p2p } from "../../../tests/codegen/ts/out/examples/p2p.js";
import type { Rails } from "../../../tests/codegen/ts/out/examples/p2p.js";
import {
  Amount,
  CheckpointLog,
  createRuntime,
  idemKey,
  InMemoryDefers,
  InvocationMismatch,
  Journal,
  LeaseLost,
  ManualClock,
  msisdn,
} from "../src/index.js";
import type { Checkpoints, DeferArms, Defers, Hold, InvocationResult, Invocations, Ledger, Runtime, WalletRef } from "../src/index.js";
import { DeferScheduler, PostgresJournal, PostgresLedger } from "../src/postgres/index.js";
import type { Db, StatusSource } from "../src/postgres/index.js";
import { issueAbort, issueHoldProbe, issueReceipt } from "../src/internal.js";
import type { TestLedger } from "./conformance.js";

/** One process's view of the shared storage. */
export interface Process {
  readonly ledger: TestLedger;
  readonly invocations: Invocations;
  /** The database, for storages that can run the real `DeferScheduler`. */
  readonly db?: Db;
}

/** Two processes over one storage, e.g. two `PostgresLedger`s on one database. */
export type MakeStorage = (clock: ManualClock) => Promise<{ readonly a: Process; readonly b: Process }>;

const xaf = (n: bigint) => Amount.of(n, "XAF");
const LEASE = 10_000;

/** A simulated crash: the process stops here. */
class Crash extends Error {}

type Answer = "commit" | "abort" | "unknown";
type CrashAt =
  | "first_ledger_instruction"
  | "checkpoint"
  | "after_the_request"
  | "after_the_defer"
  | "before_the_result_is_recorded";

interface Switch {
  /** Every request sent, by key. */
  readonly posts: string[];
  answer: Answer;
  /** Holds each request until the test lets it go. */
  gate?: Promise<void>;
  crashAfterSend: boolean;
}

function rails(sw: Switch, ledger: Ledger): Rails {
  return {
    "p2p::Switch": {
      async transfer(hold, _to, key) {
        sw.posts.push(key);
        await sw.gate;
        if (sw.crashAfterSend) {
          throw new Crash("after the request");
        }
        void ledger;
        if (sw.answer === "commit") return { tag: "Committed", value: issueReceipt(hold.id, "ref", hold.amount) };
        if (sw.answer === "abort") return { tag: "Aborted", value: issueAbort(hold.id, "declined") };
        return { tag: "Unknown", value: issueHoldProbe(hold.id, "p2p::Switch", key, "transfer", hold.amount) };
      },
      async status() {
        return { tag: "Unknown", value: undefined };
      },
    },
  };
}

/** `ledger`, crashing at its first instruction when asked. */
function crashing(ledger: TestLedger, crash: () => boolean): TestLedger {
  return new Proxy(ledger, {
    get(target, prop, receiver) {
      const v: unknown = Reflect.get(target, prop, receiver);
      if (prop === "reserve" && typeof v === "function") {
        return async (...args: unknown[]) => {
          if (crash()) {
            throw new Crash("before the first ledger instruction");
          }
          return (v as (...a: unknown[]) => unknown).apply(target, args);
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

function runtime(
  p: Process,
  clock: ManualClock,
  sw: Switch,
  opts: { crashAt?: CrashAt; owner: string; base?: Defers } = { owner: "a" },
): Runtime<Rails> {
  const checkpoints: Checkpoints = {
    record() {
      if (opts.crashAt === "checkpoint") {
        throw new Crash("at the checkpoint");
      }
    },
  };
  const memory = opts.base ?? new InMemoryDefers(clock);
  const defers: Defers = {
    async schedule(ledger, req) {
      const id = await memory.schedule(ledger, req);
      if (opts.crashAt === "after_the_defer") {
        throw new Crash("after the defer");
      }
      return id;
    },
  };
  let crashed = false;
  const ledger = crashing(p.ledger, () => {
    if (opts.crashAt === "first_ledger_instruction" && !crashed) {
      crashed = true;
      return true;
    }
    return false;
  });
  // A crash after the run, before its result is recorded: the store's `finish` never happens.
  const invocations: Invocations =
    opts.crashAt === "before_the_result_is_recorded"
      ? new Proxy(p.invocations, {
          get(target, prop, receiver) {
            const v: unknown = Reflect.get(target, prop, receiver);
            if (prop === "finish") {
              return async () => {
                throw new Crash("before the result is recorded");
              };
            }
            return typeof v === "function" ? (v as (...a: unknown[]) => unknown).bind(target) : v;
          },
        })
      : p.invocations;
  return createRuntime({
    ledger,
    journal: new Journal(clock),
    rails: rails(sw, ledger),
    defers,
    clock,
    checkpoints: opts.crashAt === undefined ? new CheckpointLog() : checkpoints,
    allowNonDurable: true,
    flows,
    invocations,
    leaseMs: LEASE,
    pollMs: 5,
    owner: opts.owner,
  });
}

/** Holds the switch's requests until `release` is called. */
function gated(sw: Switch): () => void {
  let release = (): void => undefined;
  sw.gate = new Promise<void>((r) => (release = r));
  return release;
}

/**
 * The real `DeferScheduler` on `p`'s database, with the generated `p2p` arms and a switch that
 * answers Committed when asked.
 */
function realScheduler(p: Process, clock: ManualClock) {
  const db = p.db as Db;
  const arms: Record<string, DeferArms> = {};
  let asked = 0;
  const status: StatusSource = {
    async status(probe) {
      asked += 1;
      const a = probe.amount as { currency: string; minor: string; scale: number };
      return { tag: "Committed", value: issueReceipt(probe.holdId ?? "", "late", Amount.of(BigInt(a.minor), a.currency, a.scale)) };
    },
  };
  const journal = new PostgresJournal(db, clock);
  const worker = new DeferScheduler({ db, ledger: p.ledger as PostgresLedger, status, arms, clock, journal, workerId: "w" });
  return {
    worker,
    journal,
    statusAsked: () => asked,
    /** The arms run on this runtime's handles. */
    arm: (rt: Runtime<Rails>) => Object.assign(arms, p2pArms(rt)),
  };
}

export function invocationSuite(name: string, make: MakeStorage): void {
  describe(name, () => {
    async function setup(answer: Answer = "commit") {
      const clock = new ManualClock(0);
      const { a, b } = await make(clock);
      const alice = await a.ledger.openWallet("alice", [xaf(10_000n)]);
      const sw: Switch = { posts: [], answer, crashAfterSend: false };
      const args = (amount: bigint): readonly unknown[] => [alice, msisdn("+237670000000"), xaf(amount), idemKey("key-1")];
      return { clock, a, b, alice, sw, args };
    }

    it("runs a flow once, and a duplicate gets the recorded result", async () => {
      const { clock, a, b, alice, sw, args } = await setup();
      const first = await runtime(a, clock, sw).invoke("p2p::p2p", args(3_000n), { invocationId: "inv-1" });
      expect(first).toEqual({ tag: "Done", value: { tag: "Ok", value: undefined } });
      // A retry from another process: the recorded result, decoded; the flow does not run.
      const again = await runtime(b, clock, sw, { owner: "b" }).invoke("p2p::p2p", args(3_000n), { invocationId: "inv-1" });
      expect(again).toEqual(first);
      expect(sw.posts).toEqual(["key-1"]);
      expect(await a.ledger.balance(alice, "XAF")).toEqual(xaf(7_000n));
      expect(await a.ledger.escalations()).toHaveLength(0);
      await balanced(a.ledger);
    });

    it("records a business error result and returns it again, with its amounts", async () => {
      const { clock, a, sw, args } = await setup();
      const rt = runtime(a, clock, sw);
      const first = (await rt.invoke("p2p::p2p", args(20_000n), { invocationId: "inv-2" })) as InvocationResult<{
        tag: string;
        error: { requested: Amount };
      }>;
      expect(first.tag).toBe("Done");
      const again = await runtime(a, clock, sw, { owner: "b" }).invoke("p2p::p2p", args(20_000n), { invocationId: "inv-2" });
      expect(again).toEqual(first);
      if (again.tag === "Done") {
        expect((again.value as { error: { requested: Amount } }).error.requested).toBeInstanceOf(Amount);
      }
      expect(sw.posts).toEqual([]);
      await balanced(a.ledger);
    });

    it("refuses the same id with other arguments, without running the flow", async () => {
      const { clock, a, sw, args } = await setup();
      await runtime(a, clock, sw).invoke("p2p::p2p", args(3_000n), { invocationId: "inv-3" });
      await expect(runtime(a, clock, sw, { owner: "b" }).invoke("p2p::p2p", args(4_000n), { invocationId: "inv-3" })).rejects.toThrow(
        InvocationMismatch,
      );
      expect(sw.posts).toEqual(["key-1"]);
      await balanced(a.ledger);
    });

    it("joins a concurrent duplicate in the same process", async () => {
      const { clock, a, sw, args } = await setup();
      const release = gated(sw);
      const rt = runtime(a, clock, sw);
      const one = rt.invoke("p2p::p2p", args(3_000n), { invocationId: "inv-4" });
      const two = rt.invoke("p2p::p2p", args(3_000n), { invocationId: "inv-4" });
      await new Promise((r) => setTimeout(r, 20));
      release();
      const [x, y] = await Promise.all([one, two]);
      expect(x).toEqual({ tag: "Done", value: { tag: "Ok", value: undefined } });
      expect(y).toEqual(x);
      expect(sw.posts).toEqual(["key-1"]);
      await balanced(a.ledger);
    });

    it("makes a concurrent duplicate in another process wait for the result", async () => {
      const { clock, a, b, sw, args } = await setup();
      const release = gated(sw);
      const one = runtime(a, clock, sw).invoke("p2p::p2p", args(3_000n), { invocationId: "inv-5" });
      await new Promise((r) => setTimeout(r, 20));
      // The lease is live: the other process polls instead of running or interrupting.
      const two = runtime(b, clock, sw, { owner: "b" }).invoke("p2p::p2p", args(3_000n), { invocationId: "inv-5" });
      await new Promise((r) => setTimeout(r, 30));
      release();
      const [x, y] = await Promise.all([one, two]);
      expect(x.tag).toBe("Done");
      expect(y).toEqual(x);
      expect(sw.posts).toEqual(["key-1"]);
      expect(await a.ledger.escalations()).toHaveLength(0);
      await balanced(a.ledger);
    });

    // A retry after a crash at each point of `p2p` where the process can stop. M3 cannot resume
    // (ADR-0040): the retry never runs the flow again, never sends again, and escalates what the
    // crashed run left Reserved or Pending.
    // - After the defer is scheduled but before the run records that the defer took the hold, the
    //   hold is still the run's: it is escalated. The ledger then refuses the arm's `post` or
    //   `void` on it, so nothing moves twice, and a person sees it.
    // - Once the release is recorded, the defer owns the hold: nothing is escalated.
    const crashes: readonly (readonly [CrashAt, readonly string[], "Reserved" | "Pending" | undefined])[] = [
      ["first_ledger_instruction", [], undefined],
      ["checkpoint", [], "Reserved"],
      ["after_the_request", ["key-1"], "Pending"],
      ["after_the_defer", ["key-1"], "Pending"],
      ["before_the_result_is_recorded", ["key-1"], undefined],
    ];
    for (const [at, posts, left] of crashes) {
      it(`a retry after a crash ${at.replaceAll("_", " ")} is Interrupted, never a second run`, async () => {
        const deferred = at === "after_the_defer" || at === "before_the_result_is_recorded";
        const { clock, a, b, alice, sw, args } = await setup(deferred ? "unknown" : "commit");
        sw.crashAfterSend = at === "after_the_request";
        // On a database, the defer goes to the real scheduler, whose arms are the generated ones.
        const scheduler = at === "after_the_defer" && a.db !== undefined ? realScheduler(a, clock) : undefined;
        const first = runtime(a, clock, sw, {
          crashAt: at,
          owner: "a",
          ...(scheduler === undefined ? {} : { base: scheduler.worker }),
        });
        scheduler?.arm(first);
        await expect(first.invoke("p2p::p2p", args(3_000n), { invocationId: "inv-6" })).rejects.toThrow(Crash);
        expect(sw.posts).toEqual(posts);
        // Within the lease, a retry waits; once it has lapsed, the retry interrupts.
        sw.crashAfterSend = false;
        clock.advance(LEASE + 1);
        const retry = await runtime(b, clock, sw, { owner: "b" }).invoke("p2p::p2p", args(3_000n), { invocationId: "inv-6" });
        expect(retry.tag).toBe("Interrupted");
        expect(sw.posts).toEqual(posts);
        const escalations = await a.ledger.escalations();
        if (retry.tag === "Interrupted") {
          expect(retry.escalated.map((e) => e.state)).toEqual(left === undefined ? [] : [left]);
          expect(escalations.map((e) => e.id)).toEqual(retry.escalated.map((e) => e.escalation));
          for (const e of escalations) {
            expect(e.context).toMatchObject({ reason: "interrupted_invocation", invocationId: "inv-6", state: left });
          }
        }
        // The money is where it was left: escalated holds keep it out of the wallet.
        const expected = left === undefined && at === "first_ledger_instruction" ? 10_000n : 7_000n;
        expect(await a.ledger.balance(alice, "XAF")).toEqual(xaf(expected));
        // Every later retry gets the same Interrupted, with nothing escalated twice.
        const later = await runtime(a, clock, sw, { owner: "c" }).invoke("p2p::p2p", args(3_000n), { invocationId: "inv-6" });
        expect(later).toEqual(retry);
        expect(await a.ledger.escalations()).toHaveLength(escalations.length);
        expect(sw.posts).toEqual(posts);
        if (scheduler !== undefined && retry.tag === "Interrupted") {
          // The window (ADR-0040): the defer's arm finds its hold escalated. The row ends exactly
          // once, without the arm, journaled against the retry's escalation; never retried.
          clock.advance(30_000);
          expect(await scheduler.worker.runDue()).toMatchObject({ refused: 1, done: 0, rescheduled: 0 });
          for (let i = 0; i < 3; i += 1) {
            clock.advance(60_000);
            expect(await scheduler.worker.runDue()).toMatchObject({ refused: 0, done: 0, rescheduled: 0, lost: 0 });
          }
          const refused = (await scheduler.journal.entries()).filter((j) => j.kind === "defer_refused");
          expect(refused).toHaveLength(1);
          expect(refused[0]?.payload).toMatchObject({
            reason: "hold_already_escalated",
            holds: [{ holdId: retry.escalated[0]?.holdId, escalation: retry.escalated[0]?.escalation }],
          });
          expect(scheduler.statusAsked()).toBe(1);
          expect(sw.posts).toEqual(posts);
        }
        await balanced(a.ledger);
      });
    }

    it("a run whose lease was taken over stops at its next ledger instruction", async () => {
      const { clock, a, b, sw, args } = await setup();
      const release = gated(sw);
      const slow = runtime(a, clock, sw).invoke("p2p::p2p", args(3_000n), { invocationId: "inv-7" });
      await new Promise((r) => setTimeout(r, 20));
      clock.advance(LEASE + 1);
      const retry = await runtime(b, clock, sw, { owner: "b" }).invoke("p2p::p2p", args(3_000n), { invocationId: "inv-7" });
      expect(retry.tag).toBe("Interrupted");
      if (retry.tag === "Interrupted") {
        expect(retry.escalated.map((e) => e.state)).toEqual(["Pending"]);
      }
      release();
      // The old run gets its answer, but may not post the escalated hold.
      await expect(slow).rejects.toThrow(LeaseLost);
      expect(sw.posts).toEqual(["key-1"]);
      const held = (await a.ledger.escalations())[0];
      expect(held?.context).toMatchObject({ state: "Pending" });
      await balanced(a.ledger);
    });

    it("p2p is in the generated flows table", () => {
      expect(flows["p2p::p2p"]).toBe(p2p);
      const unused: Hold | WalletRef | undefined = undefined;
      void unused;
    });
  });
}
