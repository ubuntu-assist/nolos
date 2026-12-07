// `Aggregator_Generic` (ADR-0045) over mocked HTTP: a fake aggregator that speaks the adapter's
// protocol, and a crash-and-resume suite for `tests/codegen/ts/aggregator.nolos` on every storage.
import { describe, expect, it } from "vitest";

import * as agg from "../../../tests/codegen/ts/out/aggregator/aggregator.js";
import { connect } from "../../../tests/codegen/ts/out/aggregator/rails/aggregator_generic.js";
import { Amount, createRuntime, idemKey, InMemoryDefers, ManualClock, msisdn } from "../src/index.js";
import type { Fetch, InvocationResult, Runtime, SegmentTable, WalletRef } from "../src/index.js";
import type { TestLedger } from "./conformance.js";
import type { MakeStorage, Storage } from "./durable.js";
import { Crash, CrashAfter } from "./faults.js";
import { noReports } from "./no-reports.js";

export const BINDING = "aggregator::Pawa";

/** What the aggregator answers to a request, by its own rules or a test's. */
export type Answer = { readonly status: number; readonly body?: unknown; readonly raw?: string } | "hang";

/** One request the aggregator has: what it was asked, and its state. */
interface Request {
  readonly kind: "payouts" | "charges";
  readonly id: string;
  readonly amount: string;
  readonly currency: string;
  state: string;
}

/**
 * A fake aggregator. A POST executes the request (`COMPLETED`, and a charge's deposit is
 * recorded), unless `onPost` answers otherwise; a lookup answers with the stored request, or 404.
 * It counts each POST and each lookup by key.
 */
export class FakeAggregator {
  readonly posts: string[] = [];
  readonly lookups: string[] = [];
  readonly requests = new Map<string, Request>();
  /** Overrides the answer to a POST; `undefined` lets the aggregator execute it. */
  onPost?: (r: Request) => Answer | undefined;
  /** Overrides the answer to a lookup. */
  onLookup?: (key: string, r: Request | undefined) => Answer | undefined;

  constructor(private readonly ledger?: TestLedger) {}

  private static body(r: Request, state = r.state): unknown {
    return { id: r.id, status: state, providerReference: `pr-${r.id}`, amount: r.amount, currency: r.currency };
  }

  readonly fetch: Fetch = async (url, init) => {
    const path = new URL(url).pathname;
    const reply = async (a: Answer) => {
      if (a === "hang") {
        // Until the client gives up: a timeout.
        await new Promise<void>((_, reject) => init.signal.addEventListener("abort", () => reject(new Error("aborted"))));
        throw new Error("unreachable");
      }
      return { status: a.status, text: async () => a.raw ?? JSON.stringify(a.body ?? {}) };
    };
    const m = /^\/(payouts|charges)(?:\/(.+))?$/.exec(path);
    if (m === null) {
      return reply({ status: 404 });
    }
    const kind = m[1] as Request["kind"];
    if (init.method === "POST") {
      const b = JSON.parse(init.body ?? "{}") as { id: string; amount: string; currency: string };
      this.posts.push(b.id);
      const r: Request = { kind, id: b.id, amount: b.amount, currency: b.currency, state: "ACCEPTED" };
      const over = this.onPost?.(r);
      if (over !== undefined) {
        return reply(over);
      }
      await this.execute(r);
      return reply({ status: 200, body: FakeAggregator.body(r) });
    }
    const key = decodeURIComponent(m[2] ?? "");
    this.lookups.push(key);
    const r = this.requests.get(key);
    const over = this.onLookup?.(key, r);
    if (over !== undefined) {
      return reply(over);
    }
    return reply(r === undefined ? { status: 404, body: { error: "not found" } } : { status: 200, body: FakeAggregator.body(r) });
  };

  /** Executes `r`: completed, and for a charge the money deposited into our collection account. */
  async execute(r: Request, state = "COMPLETED"): Promise<void> {
    r.state = state;
    this.requests.set(r.id, r);
    if (r.kind === "charges" && state === "COMPLETED" && this.ledger !== undefined) {
      await this.ledger.recordDeposit(BINDING, `pr-${r.id}`, Amount.of(BigInt(r.amount), r.currency, 0), r.id);
    }
  }

  /** The generated client for `BINDING`, over this aggregator. */
  client(timeoutMs?: number) {
    return connect(BINDING, { baseUrl: "https://aggregator.test", fetch: this.fetch, reports: noReports, ...(timeoutMs === undefined ? {} : { timeoutMs }) });
  }

  /** Every key was POSTed at most once. */
  onePostPerKey(): void {
    expect(new Set(this.posts).size, `POSTs: ${this.posts.join(", ")}`).toBe(this.posts.length);
  }
}

const xaf = (n: bigint) => Amount.of(n, "XAF");
const LEASE = 10_000;
const table = agg.segments as SegmentTable<never>;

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

interface Outcome {
  readonly result: InvocationResult;
  readonly trace: readonly string[];
  readonly posts: readonly string[];
  readonly kinds: readonly string[];
  readonly balances: readonly string[];
  readonly sms: readonly string[];
}

/** The flows of `aggregator.nolos`, with what a run without a crash does: one test per effect. */
const flows = {
  send: {
    flow: "aggregator::send",
    effects: ["commit:rail", "rail", "commit:done"],
  },
  collect: {
    flow: "aggregator::collect",
    effects: ["commit:rail", "rail", "commit:done"],
  },
} as const;

/** Crash-and-resume under `crash_after(n)` (ADR-0044 decision 1), on every storage. */
export function aggregatorSuite(name: string, make: MakeStorage): void {
  function proc(s: Storage, clock: ManualClock, fake: FakeAggregator, sent: string[], owner: string, faults?: CrashAfter) {
    const rails = { [BINDING]: fake.client() };
    return createRuntime<never>({
      ledger: s.ledger,
      journal: s.journal,
      rails: (faults === undefined ? rails : faults.rails(rails)) as never,
      defers: new InMemoryDefers(clock),
      clock,
      notify: {
        sms: async (_to, text, id) => {
          sent.push(`${id ?? "?"}|${text}`);
        },
      },
      segments: table,
      durable: faults === undefined ? s.durable : faults.durable(s.durable),
      leaseMs: LEASE,
      pollMs: 5,
      owner,
    }) as Runtime<never>;
  }

  async function scenario(which: keyof typeof flows, o: { n?: number; lose?: boolean }): Promise<Outcome> {
    const clock = new ManualClock(1_000);
    const { a, again } = await make(clock);
    const fake = new FakeAggregator(a.ledger);
    if (o.lose === true) {
      // The request is lost before the aggregator: a 503, and a lookup that finds nothing.
      fake.onPost = () => ({ status: 503 });
    }
    const w: WalletRef = await a.ledger.openWallet("w", [xaf(10_000n)]);
    const shop: WalletRef = await a.ledger.openWallet("shop", [xaf(0n)]);
    const args =
      which === "send"
        ? [w, msisdn("+237670000020"), xaf(3_000n), idemKey("k-agg")]
        : [msisdn("+237670000021"), shop, xaf(2_000n), idemKey("k-agg")];
    const sent: string[] = [];
    const faults = new CrashAfter(o.n);
    let result: InvocationResult;
    try {
      result = await proc(a, clock, fake, sent, "a", faults).invoke(flows[which].flow, args, { invocationId: "agg" });
      expect(o.n === undefined || faults.trace.length < o.n, "the crash did not happen").toBe(true);
    } catch (e) {
      if (!(e instanceof Crash)) throw e;
      clock.advance(LEASE + 1);
      result = await proc(again(), clock, fake, sent, "b").invoke(flows[which].flow, args, { invocationId: "agg" });
    }
    fake.onePostPerKey();
    await balanced(a.ledger);
    return {
      result,
      trace: faults.trace,
      posts: [...fake.posts],
      kinds: await a.kinds(),
      balances: [(await a.ledger.balance(w, "XAF")).toString(), (await a.ledger.balance(shop, "XAF")).toString()],
      sms: sent,
    };
  }

  describe(name, () => {
    it("reads a commit for another amount as Unknown, with one commit_amount_mismatch exception (ADR-0047)", async () => {
      const clock = new ManualClock(1_000);
      const { a } = await make(clock);
      const fake = new FakeAggregator(a.ledger);
      fake.onPost = (r) => ({ status: 200, body: { id: r.id, status: "COMPLETED", providerReference: `pr-${r.id}`, amount: "2999", currency: r.currency } });
      fake.onLookup = (key) => ({ status: 200, body: { id: key, status: "COMPLETED", providerReference: `pr-${key}`, amount: "2999", currency: "XAF" } });
      const w: WalletRef = await a.ledger.openWallet("w", [xaf(10_000n)]);
      const sent: string[] = [];
      const result = await proc(a, clock, fake, sent, "a").invoke(flows.send.flow, [w, msisdn("+237670000020"), xaf(3_000n), idemKey("k-amt")], { invocationId: "amt" });
      expect(result).toEqual({ tag: "Done", value: { tag: "Ok", value: undefined } });
      const exceptions = (await a.ledger.escalations()).filter((e) => e.kind === "exception");
      expect(exceptions.map((e) => (e.context as { cause: string }).cause)).toEqual(["commit_amount_mismatch"]);
      expect((await a.kinds()).filter((k) => k === "commit_amount_mismatch")).toHaveLength(1);
      expect(fake.posts).toEqual(["k-agg".replace("agg", "amt")]);
      fake.onePostPerKey();
      await balanced(a.ledger);
    });

    for (const which of ["send", "collect"] as const) {
      describe(which, () => {
        it("runs once without a crash, one POST per key", async () => {
          const clean = await scenario(which, {});
          expect(clean.result).toEqual(
            which === "send" ? { tag: "Done", value: { tag: "Ok", value: undefined } } : { tag: "Done", value: undefined },
          );
          expect(clean.trace).toEqual(flows[which].effects);
          expect(clean.posts).toEqual(["k-agg"]);
        });

        flows[which].effects.forEach((effect, i) => {
          const n = i + 1;
          it(`ends like the run without the crash, after crash_after(${n}) (${effect})`, async () => {
            // A crash after the write-ahead, before the request left: never resent, so it ends
            // like a run whose request was lost (ADR-0025 H1).
            const lost = effect === "commit:rail";
            const want = await scenario(which, lost ? { lose: true } : {});
            const got = await scenario(which, { n });
            expect(got.result).toEqual(want.result);
            expect(got.balances).toEqual(want.balances);
            expect(got.kinds).toEqual(want.kinds);
            expect(got.sms.map((s) => s.split("|")[1])).toEqual(want.sms.map((s) => s.split("|")[1]));
            expect(new Set(got.sms).size).toBe(got.sms.length);
            expect(got.posts).toEqual(lost ? [] : ["k-agg"]);
          });
        });
      });
    }
  });
}
