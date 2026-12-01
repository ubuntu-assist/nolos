// Differential testing (ADR-0050): the generated TypeScript of each program in
// `tests/diff/scenarios.json` runs against `nolos sim serve` through its real HTTP rail clients,
// and its trace (ledger balances, holds, journal, escalations, outbox, rail requests and their
// keys) must equal the simulator's own IR-interpreter run of the same scenario, after renaming
// ids through a bijection. Any difference is a P0.
//
// Needs the `nolos` binary: `NOLOS_BIN` (the CI job `differential` sets it, and
// `NOLOS_REQUIRE_DIFF=1` so the suite cannot be skipped there).
import { spawn } from "node:child_process";
import type { ChildProcess } from "node:child_process";
import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import {
  Amount,
  canonicalize,
  createRuntime,
  Decimal,
  DeferScheduler,
  idemKey,
  InMemoryDeferStore,
  InMemoryDurable,
  InMemoryLedger,
  Journal,
  ManualClock,
  msisdn,
  none,
  ok,
  err,
  Pin,
  some,
} from "../src/index.js";
import type { AccountRef, Fetch, JsonValue, Merchant, Runtime, SegmentTable } from "../src/index.js";
import { revealPin } from "../src/pin.js";
import { issueQuote } from "../src/internal.js";

const ROOT = fileURLToPath(new URL("../../../", import.meta.url));
const BIN = process.env["NOLOS_BIN"];
const REQUIRED = process.env["NOLOS_REQUIRE_DIFF"] === "1";
/** The simulator's leases (`nolos-sim`'s `run.rs`). */
const DEFER_LEASE = 30_000;
const INVOCATION_LEASE = 10_000;

type Typed = Record<string, unknown>;

interface Fault {
  readonly name: string;
  readonly arg?: Typed;
}

interface Program {
  readonly name: string;
  readonly files: readonly string[];
  readonly out: string;
}

const scenarios = JSON.parse(readFileSync(`${ROOT}tests/diff/scenarios.json`, "utf8")) as {
  programs: Program[];
  faults: (Fault | null)[];
};

/** A running `nolos sim serve`. */
class Server {
  private proc?: ChildProcess;
  base = "";

  async start(files: readonly string[]): Promise<void> {
    const proc = spawn(BIN as string, ["sim", "serve", ...files.map((f) => `${ROOT}${f}`)], { stdio: ["ignore", "pipe", "pipe"] });
    this.proc = proc;
    let err = "";
    proc.stderr?.on("data", (d: Buffer) => (err += d.toString()));
    this.base = await new Promise<string>((resolve, reject) => {
      let out = "";
      proc.stdout?.on("data", (d: Buffer) => {
        out += d.toString();
        const m = /listening on (http:\/\/\S+)/.exec(out);
        if (m?.[1] !== undefined) resolve(m[1]);
      });
      proc.on("exit", (code) => reject(new Error(`nolos sim serve exited (${code}): ${err}`)));
    });
  }

  stop(): void {
    this.proc?.kill();
  }

  async call(method: string, path: string, body?: unknown): Promise<any> {
    const res = await fetch(`${this.base}${path}`, {
      method,
      ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    });
    const text = await res.text();
    if (res.status !== 200) throw new Error(`${method} ${path}: ${res.status} ${text}`);
    return JSON.parse(text);
  }
}

/** The runtime value generated code holds for a typed fixture. */
/** `Msisdn` and `IdemKey` are branded strings. */
function withBrands(v: unknown): unknown {
  if (typeof v === "string") return v.startsWith("+") ? msisdn(v) : v.startsWith("k-") ? idemKey(v) : v;
  if (Array.isArray(v)) return v.map(withBrands);
  if (v !== null && typeof v === "object" && !(v instanceof Amount) && !(v instanceof Pin) && !("kind" in v)) {
    return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, withBrands(x)]));
  }
  return v;
}

function native(t: Typed): unknown {
  const [[kind, v]] = Object.entries(t) as [[string, any]];
  switch (kind) {
    case "int":
      return BigInt(v as string);
    case "str":
      return v as string;
    case "pin":
      return new Pin(v as string);
    case "bool":
      return v as boolean;
    case "unit":
      return undefined;
    case "amount":
      return Amount.of(BigInt(v.minor as string), v.currency as string, Number(v.scale));
    case "wallet":
      return { kind: "wallet", id: v as string };
    case "list":
      return (v as Typed[]).map(native);
    case "record":
      return Object.fromEntries(Object.entries(v as Record<string, Typed>).map(([k, x]) => [k, native(x)]));
  }
  throw new Error(`no typed kind ${kind}`);
}

/** Every wallet id a typed value names. */
function walletsIn(t: unknown, out: Set<string>): void {
  if (Array.isArray(t)) t.forEach((x) => walletsIn(x, out));
  else if (typeof t === "object" && t !== null) {
    for (const [k, v] of Object.entries(t)) {
      if (k === "wallet" && typeof v === "string") out.add(v);
      else walletsIn(v, out);
    }
  }
}

/** A tariff's rows as a function, as `nolos test` evaluates them. */
/** Renames every id (`h3`, `c4`, `e7`, `d1`, inside `defer:d1:…`) by first appearance. */
function renamed(trace: unknown): unknown {
  const seen = new Map<string, string>();
  const counts = new Map<string, number>();
  const id = (prefix: string, n: string) => {
    const k = `${prefix}${n}`;
    let v = seen.get(k);
    if (v === undefined) {
      const c = (counts.get(prefix) ?? 0) + 1;
      counts.set(prefix, c);
      v = `${prefix}#${c}`;
      seen.set(k, v);
    }
    return v;
  };
  const str = (s: string): string => {
    const whole = /^(hold:)?([hcde])(\d+)$/.exec(s);
    if (whole !== null) return `${whole[1] ?? ""}${id(whole[2] as string, whole[3] as string)}`;
    return s.replace(/^defer:d(\d+):/, (_, n: string) => `defer:${id("d", n)}:`).replace(/^(served-)/, "$1");
  };
  const walk = (v: unknown): unknown => {
    if (typeof v === "string") return str(v);
    if (Array.isArray(v)) return v.map(walk);
    if (typeof v === "object" && v !== null) return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, walk(x)]));
    return v;
  };
  return walk(trace);
}

/** The generated code's trace, in the shape of `nolos_sim::diff::trace`. */
function trace(ledger: InMemoryLedger, journal: Journal, sent: string[], seen: { posts: unknown; lookups: unknown }): unknown {
  const st = (ledger as unknown as { st: { s: any } }).st.s;
  const sums = new Map<string, [string, string, bigint]>();
  for (const e of st.entries as { account: string; currency: string; delta: bigint }[]) {
    const k = `${e.account}|${e.currency}`;
    const cur = sums.get(k) ?? [e.account, e.currency, 0n];
    cur[2] += e.delta;
    sums.set(k, cur);
  }
  const balances = [...sums.values()]
    .filter(([, , b]) => b !== 0n)
    .map(([a, c, b]) => [a, c, b.toString()])
    .sort((x, y) => (canonicalize(x) < canonicalize(y) ? -1 : canonicalize(x) > canonicalize(y) ? 1 : 0));
  const holds = [...(st.holds as Map<string, any>).entries()].map(([id, r]) => [id, r.kind, r.state, (r.minor as bigint).toString(), r.currency]);
  const holdOf = new Map<string, string>();
  for (const [h, e] of st.escalationOf as Map<string, string>) holdOf.set(e, h);
  const escalations = (st.escalations as { id: string; kind: string; context?: JsonValue }[]).map((e) => [
    e.kind,
    holdOf.get(e.id) ?? null,
    e.context === undefined ? null : JSON.parse(canonicalize(e.context)),
  ]);
  return {
    balances,
    holds,
    journal: journal.entries().map((e) => [e.kind, JSON.parse(canonicalize(e.payload as JsonValue))]),
    escalations,
    outbox: sent,
    posts: seen.posts,
    lookups: seen.lookups,
  };
}

async function scenario(server: Server, program: Program, flow: string, fault: Fault | null): Promise<{ got: unknown; want: unknown; reference: any }> {
  const sc = await server.call("POST", "/scenario", { flow, fault });
  const clock = new ManualClock(1_000);
  const ledger = new InMemoryLedger(clock);
  const journal = new Journal(clock);
  const durable = new InMemoryDurable(ledger, journal);
  const store = new InMemoryDeferStore(ledger, journal);
  const ids = new Set<string>();
  walletsIn(sc.args, ids);
  const balances = new Map<string, Amount[]>();
  for (const [id, c, b] of sc.wallets as [string, string, string][]) {
    balances.set(id, [...(balances.get(id) ?? []), Amount.of(BigInt(b), c)]);
    ids.add(id);
  }
  for (const id of ids) await ledger.openWallet(id, balances.get(id) ?? []);
  // The reference's FX rate and desk (`nolos sim serve`), so a converting flow reaches its rail.
  const fx = sc.fx as { from: string; to: string; rate: string; desk: string };
  ledger.fundDesk(Amount.of(BigInt(fx.desk), fx.to));
  const accounts: Record<string, AccountRef> = {};
  for (const [name, [id, c]] of Object.entries(sc.accounts as Record<string, [string, string]>)) {
    accounts[name] = ledger.openAccount(id, c);
  }
  const record = async (deps: any[]) => {
    for (const d of deps) {
      await ledger.recordDeposit(d.binding, d.railRef, Amount.of(BigInt(d.minor), d.currency, Number(d.scale)), d.key);
    }
  };
  const setNow = async (t: number) => {
    if (t > clock.now()) clock.advance(t - clock.now());
    await record((await server.call("POST", "/clock", { now: clock.now() })).deposits);
  };
  // The served rails: deposits are recorded before the answer is read; no answer is a timeout.
  const via: Fetch = async (url, init) => {
    const res = await fetch(url, { method: init.method, headers: init.headers, ...(init.body === undefined ? {} : { body: init.body }) });
    await record(JSON.parse(res.headers.get("x-sim-deposits") ?? "[]"));
    if (res.headers.get("x-sim-no-answer") !== null) {
      await new Promise((_, reject) => {
        if (init.signal.aborted) reject(new Error("aborted"));
        init.signal.addEventListener("abort", () => reject(new Error("aborted")));
      });
    }
    return { status: res.status, text: () => res.text() };
  };
  const rails: Record<string, unknown> = {};
  for (const [binding, adapter] of sc.bindings as [string, string][]) {
    // The client file of the adapter: `GsmaMM_v1_2` is `gsma_mm_v1_2`.
    const file = readdirSync(`${ROOT}${program.out}/rails`).find(
      (f) => f.endsWith(".ts") && f.replace(/[_.]|ts$/g, "") === adapter.replace(/_/g, "").toLowerCase(),
    );
    const mod = (await import(`${ROOT}${program.out}/rails/${(file ?? adapter).replace(/\.ts$/, "")}.js`)) as {
      connect: (b: string, o: unknown) => unknown;
    };
    rails[binding] = mod.connect(binding, { baseUrl: `${server.base}/rail/${encodeURIComponent(binding)}`, fetch: via, timeoutMs: 25 });
  }
  const index = (await import(`${ROOT}${program.out}/index.js`)) as Record<string, { segments?: SegmentTable<never> }>;
  const segments: SegmentTable<never> = Object.assign({}, ...Object.values(index).map((m) => m.segments ?? {}));
  const sent: string[] = [];
  let rt: Runtime<never> | undefined;
  const worker = new DeferScheduler<never>({ store, segments, runtime: () => rt as Runtime<never>, workerId: "w", leaseMs: DEFER_LEASE });
  rt = createRuntime<never>({
    ledger,
    journal,
    rails: rails as never,
    defers: worker,
    clock,
    notify: { sms: async (_to, text, id) => void sent.push(`${id ?? "?"}|${text}`) },
    fx: {
      quote: async (from, to, o) =>
        from === fx.from && to === fx.to
          ? ok(issueQuote(from, to, Decimal.parse(fx.rate), clock.now() + o.validMs, o.max))
          : err("no_rate"),
    },
    accounts,
    // The simulated directory (`08` §3, ADR-0052): any PIN but 0000, any merchant code but 0.
    directory: {
      findMerchant: async (code) => (code === "0" || sc.merchant === null ? none : some(withBrands(native(sc.merchant)) as Merchant)),
      verifyPin: async (_c, pin) => (revealPin(pin) === "0000" ? err("wrong_pin") : ok(undefined)),
    },
    segments,
    durable,
    leaseMs: INVOCATION_LEASE,
    pollMs: 1,
    owner: "p",
  }) as Runtime<never>;
  // Fresh each time: a `Pin` is read once.
  const args = () => (sc.args as Typed[]).map(native).map(withBrands);
  await rt.invoke(flow, args(), { invocationId: "test-1" });
  if (fault?.name === "reuse_key") await rt.invoke(flow, args(), { invocationId: "test-1-reused" });
  // As the simulator's `settle`: the scheduler until no row is open and the rails are idle.
  const rows = (store as unknown as { rows: Map<string, any> }).rows;
  for (let i = 0; i < 10_000; i += 1) {
    await setNow(clock.now());
    await worker.runDue();
    await setNow(clock.now());
    const open = [...rows.values()].filter((r) => r.state !== "done" || r.outbox.some((e: { sent: boolean }) => !e.sent));
    const event = (await server.call("GET", "/next")).next as number | null;
    if (open.length === 0 && event === null) break;
    const times = [...rows.values()]
      .filter((r) => r.state !== "done")
      .map((r) => (r.state === "scheduled" ? Math.max(Math.min(r.nextRunAt, r.untilAt), (r.leaseUntil ?? 0) + 1) : (r.leaseUntil ?? 0) + 1));
    const candidates = [...times, ...(event === null ? [] : [Number(event)])];
    const next = candidates.length === 0 ? clock.now() + 1 : Math.min(...candidates);
    await setNow(Math.max(next, clock.now() + 1));
  }
  const seen = await server.call("GET", "/seen");
  return { got: renamed(trace(ledger, journal, sent, seen)), want: renamed(sc.reference.trace), reference: sc.reference };
}

/** The deposit facet's faults, which apply only to a collection's committed request. */
const DEPOSIT_FAULTS = ["excess_deposit", "deposit_mismatch", "duplicate_callback"];

const label = (f: Fault | null) => (f === null ? "no fault" : f.arg === undefined ? f.name : `${f.name}(${JSON.stringify(Object.values(f.arg)[0])})`);

describe.skipIf(BIN === undefined && !REQUIRED)("differential testing against nolos sim serve (ADR-0050)", () => {
  it("has the nolos binary", () => {
    expect(BIN, "NOLOS_REQUIRE_DIFF=1, but NOLOS_BIN is not set").toBeDefined();
  });

  for (const program of scenarios.programs) {
    describe(program.name, () => {
      const server = new Server();
      let flows: string[] = [];
      beforeAll(async () => {
        await server.start(program.files);
        flows = await server.call("GET", "/flows");
      }, 120_000);
      afterAll(() => server.stop());

      it("generated TypeScript and the simulator agree on every flow and fault", async () => {
        expect(flows.length).toBeGreaterThan(0);
        const failed: string[] = [];
        for (const flow of flows) {
          // Whether the flow's run with no fault sends a request (the faults list starts with it).
          let requests = true;
          for (const fault of scenarios.faults) {
            const { got, want, reference } = await scenario(server, program, flow, fault);
            const where = `${flow} [${label(fault)}]`;
            if (fault === null) requests = ((want as { posts: unknown[] }).posts ?? []).length > 0;
            // A fault the flow cannot meet: the simulator says so instead of ignoring it, and
            // there is nothing to compare. Only a deposit fault on a flow with no collection, or
            // any rail fault on a flow whose run sends no request (`split_failure::fan` stops at
            // its split), may be one; anything else is a scenario that tests nothing.
            if (typeof reference.result === "string" && reference.result.includes("did not apply")) {
              if (requests && !DEPOSIT_FAULTS.includes(fault?.name ?? "")) failed.push(`${where}: the fault was not applied: ${reference.result}`);
              continue;
            }
            if (reference.result !== null) failed.push(`${where}: the reference run failed: ${reference.result}`);
            for (const section of ["balances", "holds", "journal", "escalations", "outbox", "posts", "lookups"] as const) {
              const g = (got as Record<string, unknown>)[section];
              const w = (want as Record<string, unknown>)[section];
              if (JSON.stringify(g) !== JSON.stringify(w)) {
                // The first element that differs, and how long each side is.
                const ga = g as unknown[];
                const wa = w as unknown[];
                let i = 0;
                while (i < ga.length && i < wa.length && JSON.stringify(ga[i]) === JSON.stringify(wa[i])) i += 1;
                failed.push(
                  `${where} ${section} [${i}] (ts ${ga.length}, sim ${wa.length}):\n  ts : ${JSON.stringify(ga[i])}\n  sim: ${JSON.stringify(wa[i])}`,
                );
              }
            }
          }
        }
        expect(failed, failed.join("\n")).toEqual([]);
      }, 600_000);
    });
  }
});
