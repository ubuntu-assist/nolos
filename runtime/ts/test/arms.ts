// Durable segmented arms (ADR-0044), on every storage: `tests/codegen/ts/arms.nolos` with a fake
// switch and the real `DeferScheduler`, its worker crashed by `crash_after(n)` after every effect
// of an arm (each committed segment, each request sent, each status asked), then retried by
// another worker once the lease lapses.
//
// The retry must end like the run without the crash: the same ledger and journal (no arm run
// twice, no segment applied twice), one POST per key, the same SMS and none twice, the row done
// with the same arm. As for flows (ADR-0025 H1), a crash after an arm's write-ahead but before its
// request leaves is never resent: it ends like a run whose request was lost.
import { describe, expect, it } from "vitest";

import * as arms from "../../../tests/codegen/ts/out/arms/arms.js";
import { Amount, createRuntime, DeferScheduler, idemKey, ManualClock, msisdn } from "../src/index.js";
import type { Collection, DeferStore, DeferView, Hold, HoldProbe, Runtime, SegmentTable, WalletRef } from "../src/index.js";
import { issueAbort, issueHoldProbe, issueReceipt } from "../src/internal.js";
import type { MakeStorage, Storage } from "./durable.js";
import { Crash, CrashAfter } from "./faults.js";
import type { TestLedger } from "./conformance.js";

const xaf = (n: bigint) => Amount.of(n, "XAF");
const LEASE = 30_000;
const table = arms.segments as SegmentTable<never>;

/** What the rail does with the flow's own request; arm requests always commit. */
type Fate = "late_success" | "late_failure";

/** A switch shared by all processes: one execution per key, answered by lookup. */
class ArmSwitch {
  readonly posts: string[] = [];
  private readonly done = new Map<string, { hold: string; ref: string; amount: Amount }>();
  private first: string | undefined;
  /** The 1-based request to lose on the way, if any. */
  drop?: number;

  constructor(private readonly fate: Fate) {}

  async request(hold: Hold | Collection, key: string): Promise<unknown> {
    this.posts.push(key);
    const n = this.posts.length;
    const probe = { tag: "Unknown", value: issueHoldProbe(hold.id, "arms::Switch", key, "transfer", hold.amount) };
    if (this.drop === n) {
      return probe;
    }
    if (n === 1) {
      // The flow's request: no answer now; the rail executes it or refuses it, and says so later.
      this.first = key;
      if (this.fate === "late_success") {
        this.done.set(key, { hold: hold.id, ref: `ref-${key}`, amount: hold.amount });
      }
      return probe;
    }
    this.done.set(key, { hold: hold.id, ref: `ref-${key}`, amount: hold.amount });
    return { tag: "Committed", value: issueReceipt(hold.id, `ref-${key}`, hold.amount) };
  }

  async lookup(p: HoldProbe): Promise<unknown> {
    const d = this.done.get(p.key);
    if (d !== undefined) {
      return { tag: "Committed", value: issueReceipt(d.hold, d.ref, d.amount) };
    }
    if (p.key === this.first && this.fate === "late_failure") {
      return { tag: "Aborted", value: issueAbort(p.holdId, "declined") };
    }
    return { tag: "Unknown", value: p, notFound: true };
  }

  rails(): Record<string, Record<string, unknown>> {
    return {
      "arms::Switch": {
        // Longer than a retry takes, so a resume's "not found" is not yet final (A4 is tested in
        // durable.ts) and the crashed run's journal compares with the dropped one's.
        finality: { notFoundFinalAfterMs: 600_000, idempotencyRetentionMs: 86_400_000 },
        status: (p: HoldProbe) => this.lookup(p),
        transfer: (hold: Hold, _to: unknown, key: string) => this.request(hold, key),
      },
    };
  }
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

interface Outcome {
  readonly trace: readonly string[];
  readonly posts: readonly string[];
  readonly sms: readonly string[];
  readonly kinds: readonly string[];
  readonly balance: string;
  readonly row: DeferView;
  readonly escalations: number;
}

export function armSuite(name: string, make: MakeStorage): void {
  /** One process: a runtime and its scheduler worker over `s`, with `faults` if given. */
  function proc(s: Storage, clock: ManualClock, sw: ArmSwitch, sent: string[], owner: string, faults?: CrashAfter, rows?: string[]) {
    let rt: Runtime<never> | undefined;
    const base: DeferStore = s.defers;
    const store: DeferStore =
      rows === undefined
        ? base
        : { ...wrap(base), insert: async (l, r) => {
            const id = await base.insert(l, r);
            rows.push(id);
            return id;
          } };
    const worker = new DeferScheduler<never>({
      store: faults === undefined ? store : faults.defers(store),
      segments: table,
      runtime: () => rt as Runtime<never>,
      workerId: owner,
      leaseMs: LEASE,
    });
    const rails = sw.rails();
    rt = createRuntime<never>({
      ledger: s.ledger,
      journal: s.journal,
      rails: (faults === undefined ? rails : faults.rails(rails)) as never,
      defers: worker,
      clock,
      notify: {
        sms: async (_to, text, id) => {
          sent.push(`${id ?? "?"}|${text}`);
        },
      },
      segments: table,
      durable: s.durable,
      leaseMs: 10_000,
      pollMs: 5,
      owner,
    }) as Runtime<never>;
    return { rt, worker };
  }

  /** The flow runs, its request answered `Unknown`; then a worker runs the defer's arm. */
  async function scenario(fate: Fate, o: { n?: number; drop?: number }): Promise<Outcome> {
    const clock = new ManualClock(1_000);
    const { a, again } = await make(clock);
    const w: WalletRef = await a.ledger.openWallet("w", [xaf(10_000n)]);
    const sw = new ArmSwitch(fate);
    if (o.drop !== undefined) sw.drop = o.drop;
    const sent: string[] = [];
    const rows: string[] = [];
    const args = [w, msisdn("+237670000010"), xaf(3_000n), idemKey("k-arm")];
    const flow = await proc(a, clock, sw, sent, "p", undefined, rows).rt.invoke("arms::pay", args, { invocationId: "arm" });
    expect(flow).toEqual({ tag: "Done", value: { tag: "Ok", value: undefined } });
    expect(rows).toHaveLength(1);
    const row = rows[0] as string;
    clock.advance(30_000);
    const faults = new CrashAfter(o.n);
    try {
      await proc(a, clock, sw, sent, "a", faults).worker.runDue();
      expect(o.n === undefined || faults.trace.length < o.n, "the crash did not happen").toBe(true);
    } catch (e) {
      if (!(e instanceof Crash)) throw e;
    }
    // Another worker, once the dead one's lease has lapsed, until nothing is left to do.
    const b = proc(again(), clock, sw, sent, "b");
    for (let i = 0; i < 4; i += 1) {
      clock.advance(LEASE + 1);
      await b.worker.runDue();
    }
    await balanced(a.ledger);
    return {
      trace: faults.trace,
      posts: [...sw.posts],
      sms: sent,
      kinds: await a.kinds(),
      balance: (await a.ledger.balance(w, "XAF")).toString(),
      row: await b.worker.row(row),
      escalations: (await a.ledger.escalations()).length,
    };
  }

  function same(got: Outcome, want: Outcome) {
    expect(got.row).toMatchObject({ state: "done", arm: want.row.arm, interrupted: false, refused: false });
    expect(got.balance).toBe(want.balance);
    // No arm run twice, no segment applied twice: the journal is the expected run's.
    expect(got.kinds).toEqual(want.kinds);
    expect(got.escalations).toBe(want.escalations);
    // One POST per key, never a resend.
    expect(new Set(got.posts).size).toBe(got.posts.length);
    // The same SMS, none twice.
    expect(got.sms.map((s) => s.split("|")[1])).toEqual(want.sms.map((s) => s.split("|")[1]));
    expect(new Set(got.sms).size).toBe(got.sms.length);
  }

  /** What each arm's worker does without a crash: the effects crashed after, one test each. */
  const effects: Record<Fate, string[]> = {
    // The committed arm: post, SMS, then `fee` (write-ahead, the request, post, SMS), then done.
    late_success: ["status", "commit:call", "commit:rail", "rail", "commit:done", "commit:done"],
    // The aborted arm: void, SMS, reserve again and write-ahead; the request; post, SMS, done.
    late_failure: ["status", "commit:rail", "rail", "commit:done"],
  };

  describe(name, () => {
    for (const fate of ["late_success", "late_failure"] as const) {
      describe(fate, () => {
        it("runs the arm once without a crash", async () => {
          const clean = await scenario(fate, {});
          expect(clean.trace).toEqual(effects[fate]);
          expect(clean.row).toMatchObject({ state: "done", arm: fate === "late_success" ? "committed" : "aborted" });
          expect(new Set(clean.posts).size).toBe(clean.posts.length);
          expect(clean.posts).toHaveLength(2);
          expect(clean.sms.every((s) => s.startsWith("defer:"))).toBe(true);
        });

        effects[fate].forEach((effect, i) => {
          const n = i + 1;
          it(`ends like the run without the crash, after crash_after(${n}) (${effect})`, async () => {
            const before = effects[fate].slice(0, i).filter((e) => e === "rail").length;
            // The flow's request is POST 1; the arm's next one would be lost (never sent).
            const lost = effect === "commit:rail";
            const want = await scenario(fate, lost ? { drop: 2 + before } : {});
            const got = await scenario(fate, { n });
            same(got, want);
            expect(got.posts.length).toBe(want.posts.length - (lost ? 1 : 0));
          });
        });
      });
    }
  });
}

/** `store` as a plain object of its methods, so one can be replaced. */
function wrap(store: DeferStore): DeferStore {
  return {
    insert: (l, r) => store.insert(l, r),
    recordCallback: (...a) => store.recordCallback(...a),
    unactedCallbacks: () => store.unactedCallbacks(),
    markCallbackActed: (id) => store.markCallbackActed(id),
    lease: (...a) => store.lease(...a),
    reschedule: (...a) => store.reschedule(...a),
    release: (...a) => store.release(...a),
    locked: (...a) => store.locked(...a),
    get: (id) => store.get(id),
    run: (...a) => store.run(...a),
  };
}
