// Differential testing (ADR-0050): the generated TypeScript of each program in
// `tests/diff/scenarios.json` runs against `nolos sim serve` through its real HTTP rail clients,
// and its trace (ledger balances, holds, journal, escalations, outbox, rail requests and their
// keys) must equal the simulator's own IR-interpreter run of the same scenario, after renaming
// ids through a bijection. Any difference is a P0.
//
// Each scenario runs on every store the pilot may use (pilot precondition P2): the in-memory
// ledger, PGlite, and Postgres when `NOLOS_PG_URL` is set (`NOLOS_REQUIRE_PG=1` makes it
// required). The generated code and the comparison are the same on each.
//
// Needs the `nolos` binary: `NOLOS_BIN` (the CI job `differential` sets it, and
// `NOLOS_REQUIRE_DIFF=1` so the suite cannot be skipped there).
import { spawn } from "node:child_process";
import type { ChildProcess } from "node:child_process";
import { readFileSync } from "node:fs";

import { PGlite } from "@electric-sql/pglite";
import { fileURLToPath } from "node:url";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import {
  Amount,
  canonicalize,
  createRuntime,
  Decimal,
  DeferScheduler,
  idemDerive,
  idemKey,
  InMemoryDeferStore,
  InMemoryDurable,
  InMemoryLedger,
  Journal,
  finalFate,
  ledgerAborts,
  ledgerReports,
  ManualClock,
  msisdn,
  none,
  ok,
  err,
  Pin,
  some,
} from "../src/index.js";
import type { AccountRef, DeferStore, DurableStore, Fetch, IdemKey, JournalEntry, JournalSink, JsonValue, Merchant, Pager, ReportedFate, Runtime, SegmentTable } from "../src/index.js";
import { migrate, pgliteDb, PostgresDeferStore, PostgresDurable, PostgresJournal, PostgresLedger } from "../src/postgres/index.js";
import type { Db } from "../src/postgres/index.js";
import type { TestLedger } from "./conformance.js";
import { freshDb, REQUIRED as PG_REQUIRED, URL as PG_URL } from "./postgres.js";
import { revealPin } from "../src/pin.js";
import { createPublicKey, generateKeyPairSync } from "node:crypto";
import type { KeyObject } from "node:crypto";

import { hmacSign, urlToken } from "../src/index.js";
import { corrupt, jwsHeader } from "./callbacks.js";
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
  /** Every rail of the program calls back (ADR-0068). */
  readonly callbacks?: boolean;
  /** Every rail of the program signs its callbacks, so every forgery applies (ADR-0069). */
  readonly signed?: boolean;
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
  // `part.id` is a hold's number (`holdNumber`), which only has to be unique (`01` §3.3): each
  // store numbers its own way. A key derived from it, `batch.derive(part.id)`, is that hold id
  // in another form, so its digest is renamed through the same bijection (ADR-0050 note).
  const digests = new Map<string, string>();
  const collect = (v: unknown): void => {
    if (typeof v === "string") {
      const h = /^(?:hold:)?h(\d+)$/.exec(v);
      if (h !== null) digests.set(idemDerive("" as IdemKey, BigInt(h[1] as string)).slice(1), h[1] as string);
    } else if (Array.isArray(v)) v.forEach(collect);
    else if (typeof v === "object" && v !== null) Object.values(v).forEach(collect);
  };
  collect(trace);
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
    // A page (ADR-0065): `page:<escalation>|<its JSON>`, both renamed.
    const page = /^page:e(\d+)\|(.*)$/s.exec(s);
    if (page !== null) return `page:${id("e", page[1] as string)}|${canonicalize(walk(JSON.parse(page[2] as string)) as JsonValue)}`;
    const whole = /^(hold:)?([hcde])(\d+)$/.exec(s);
    if (whole !== null) return `${whole[1] ?? ""}${id(whole[2] as string, whole[3] as string)}`;
    const derived = /^(.*\/)([0-9a-f]{32})$/.exec(s);
    const n = derived === null ? undefined : digests.get(derived[2] as string);
    if (derived !== null && n !== undefined) return `${derived[1]}derive(${id("h", n)})`;
    return s.replace(/^defer:d(\d+):/, (_, n: string) => `defer:${id("d", n)}:`).replace(/^(served-)/, "$1");
  };
  const walk = (v: unknown): unknown => {
    if (typeof v === "string") return str(v);
    if (Array.isArray(v)) return v.map(walk);
    // In key order, as the simulator's canonical JSON has it, so both sides meet ids in the same
    // order (an exception's context names its hold, ADR-0065).
    if (typeof v === "object" && v !== null) {
      const entries = Object.entries(v).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
      return Object.fromEntries(entries.map(([k, x]) => [k, walk(x)]));
    }
    return v;
  };
  return walk(trace);
}

/** A defer row as the settle loop reads it. */
interface RowView {
  readonly state: string;
  readonly nextRunAt: number;
  readonly untilAt: number;
  readonly leaseUntil: number | undefined;
  /** Whether its outbox has an entry not yet sent. */
  readonly unsent: boolean;
}

/** A hold or collection record: id, kind, state, minor units, currency. */
type HoldRow = [string, string, string, string, string];

/** The store one scenario runs on, and what the trace reads from it. */
interface Storage {
  readonly ledger: TestLedger;
  readonly journal: JournalSink & { entries(): readonly JournalEntry[] | Promise<readonly JournalEntry[]> };
  readonly durable: DurableStore;
  readonly store: DeferStore;
  /** Every defer row. */
  rows(): Promise<RowView[]>;
  /** Every hold and collection, in creation order. */
  holds(): Promise<HoldRow[]>;
  /** Every escalation in order: its kind, the hold or collection it escalated, its context. */
  escalations(): Promise<[string, string | null, JsonValue | null][]>;
}

/** One kind of store: a fresh, empty one per scenario. */
interface StoreKind {
  readonly name: string;
  /** Skip this store: why, or undefined. */
  readonly skip?: string;
  open?(): Promise<void>;
  make(clock: ManualClock): Promise<Storage>;
  close?(): Promise<void>;
}

const memoryStore: StoreKind = {
  name: "in memory",
  async make(clock) {
    const ledger = new InMemoryLedger(clock);
    const journal = new Journal(clock);
    const store = new InMemoryDeferStore(ledger, journal);
    const st = () => (ledger as unknown as { st: { s: any } }).st.s;
    return {
      ledger,
      journal,
      durable: new InMemoryDurable(ledger, journal),
      store,
      rows: async () =>
        [...(store as unknown as { rows: Map<string, any> }).rows.values()].map((r) => ({
          state: r.state as string,
          nextRunAt: r.nextRunAt as number,
          untilAt: r.untilAt as number,
          leaseUntil: r.leaseUntil as number | undefined,
          unsent: (r.outbox as { sent: boolean }[]).some((e) => !e.sent),
        })),
      holds: async () =>
        [...(st().holds as Map<string, any>).entries()].map(([id, r]) => [id, r.kind, r.state, (r.minor as bigint).toString(), r.currency] as HoldRow),
      escalations: async () => {
        const holdOf = new Map<string, string>();
        for (const [h, e] of st().escalationOf as Map<string, string>) holdOf.set(e, h);
        return (st().escalations as { id: string; kind: string; context?: JsonValue }[]).map((e) => [e.kind, holdOf.get(e.id) ?? null, e.context ?? null]);
      },
    };
  },
};

/** The SQL stores, over `db`: the same tables on PGlite and Postgres. */
function sqlStorage(db: Db, clock: ManualClock): Storage {
  const ledger = new PostgresLedger(db, clock);
  const journal = new PostgresJournal(db, clock);
  const read = <T extends object>(text: string) => db.transaction((sql) => sql.query<T>(text, []));
  return {
    ledger,
    journal,
    durable: new PostgresDurable(db, ledger, journal),
    store: new PostgresDeferStore(db, ledger, journal),
    rows: async () =>
      (
        await read<{ state: string; next_run_at: string; until_at: string; lease_until: string | null; unsent: boolean }>(
          `SELECT state, next_run_at::text, until_at::text, lease_until::text,
                  EXISTS (SELECT 1 FROM outbox o WHERE o.defer_row = d.id AND o.sent_at IS NULL) AS unsent
           FROM defers d`,
        )
      ).map((r) => ({
        state: r.state,
        nextRunAt: Number(r.next_run_at),
        untilAt: Number(r.until_at),
        leaseUntil: r.lease_until === null ? undefined : Number(r.lease_until),
        unsent: r.unsent,
      })),
    holds: async () =>
      (
        await read<{ id: string; kind: string; state: string; minor: string; currency: string }>(
          "SELECT id, kind, state, amount_minor::text AS minor, currency FROM holds ORDER BY seq",
        )
      ).map((r) => [r.id, r.kind, r.state, r.minor, r.currency]),
    // As the in-memory ledger's `escalationOf`: only a hold's or a collection's own escalation
    // names it; an exception's `ref_id` is the hold it is about, not one it escalated.
    escalations: async () =>
      (
        await read<{ kind: string; ref_id: string | null; payload_json: string }>(
          "SELECT kind, ref_id, payload_json FROM escalations ORDER BY created_at, length(id), id",
        )
      ).map((r) => [
        r.kind,
        r.kind === "hold" || r.kind === "collection" ? r.ref_id : null,
        (JSON.parse(r.payload_json) as { context?: JsonValue }).context ?? null,
      ]),
  };
}

/** One PGlite per program, a fresh migrated schema per scenario (65 ms, against 1.3 s for a
 * fresh PGlite). */
function pgliteStore(): StoreKind {
  let pg: PGlite | undefined;
  let n = 0;
  return {
    name: "on PGlite",
    async open() {
      pg = new PGlite();
      await pg.waitReady;
    },
    async make(clock) {
      const db = pgliteDb(pg as PGlite);
      n += 1;
      await (pg as PGlite).exec(`CREATE SCHEMA diff_${n}; SET search_path TO diff_${n}`);
      await migrate(db, clock);
      return sqlStorage(db, clock);
    },
    async close() {
      await pg?.close();
    },
  };
}

const postgresStore: StoreKind = {
  name: "on Postgres",
  ...(PG_URL === undefined && !PG_REQUIRED ? { skip: "NOLOS_PG_URL is not set" } : {}),
  async make(clock) {
    return sqlStorage(await freshDb(clock), clock);
  },
};

/** The generated code's trace, in the shape of `nolos_sim::diff::trace`. */
async function trace(s: Storage, sent: string[], seen: { posts: unknown; lookups: unknown }): Promise<unknown> {
  const sums = new Map<string, [string, string, bigint]>();
  for (const e of await s.ledger.entries()) {
    const k = `${e.account}|${e.currency}`;
    const cur = sums.get(k) ?? [e.account, e.currency, 0n];
    cur[2] += e.delta;
    sums.set(k, cur);
  }
  const balances = [...sums.values()]
    .filter(([, , b]) => b !== 0n)
    .map(([a, c, b]) => [a, c, b.toString()])
    .sort((x, y) => (canonicalize(x) < canonicalize(y) ? -1 : canonicalize(x) > canonicalize(y) ? 1 : 0));
  const escalations = (await s.escalations()).map(([kind, hold, context]) => [kind, hold, context === null ? null : JSON.parse(canonicalize(context))]);
  return {
    balances,
    holds: await s.holds(),
    journal: (await s.journal.entries()).map((e) => [e.kind, JSON.parse(canonicalize(e.payload as JsonValue))]),
    escalations,
    outbox: sent,
    posts: seen.posts,
    lookups: seen.lookups,
  };
}

async function scenario(
  server: Server,
  program: Program,
  flow: string,
  fault: Fault | null,
  kind: StoreKind,
): Promise<{ got: unknown; want: unknown; reference: any; received: number }> {
  const sc = await server.call("POST", "/scenario", { flow, fault });
  const clock = new ManualClock(1_000);
  const storage = await kind.make(clock);
  const { ledger, journal, durable, store } = storage;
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
  await ledger.fundDesk(Amount.of(BigInt(fx.desk), fx.to));
  const accounts: Record<string, AccountRef> = {};
  for (const [name, [id, c]] of Object.entries(sc.accounts as Record<string, [string, string]>)) {
    accounts[name] = ledger.openAccount(id, c);
  }
  const record = async (deps: any[]) => {
    for (const d of deps) {
      await ledger.recordDeposit(d.binding, d.railRef, Amount.of(BigInt(d.minor), d.currency, Number(d.scale)), d.key);
    }
  };
  // The reports the rails made by themselves (ADR-0065), settled as the simulator's runtime
  // settles them: one whose hold is still open is kept and tried again later.
  // SMS and pages, as `id|text`; the pager dedupes on the id, as the simulator's does.
  const sent: string[] = [];
  const pager: Pager = {
    page: async (id, text) => {
      if (!sent.includes(`${id}|${text}`)) sent.push(`${id}|${text}`);
    },
  };
  const reportLog = ledgerReports(ledger, journal, clock, pager);
  let held: { binding: string; key: string; reported: ReportedFate }[] = [];
  const settle = async (fresh: typeof held) => {
    const all = [...held, ...fresh];
    held = [];
    for (const r of all) {
      const k = await ledger.keyHold(r.binding, r.key);
      if (k !== undefined && finalFate(k.state) === undefined && ["Reserved", "Pending", "Escalated"].includes(k.state)) {
        held.push(r);
        continue;
      }
      await reportLog.reported(r.binding, r.key, r.reported);
    }
  };
  // The callbacks the rails made (ADR-0068), received when the rails next move, after their
  // deposits and reports, as the simulator's runtime receives them: signed with the binding's
  // scheme and handed to the real handler, which must accept each one.
  let calls: SimCallback[] = [];
  let received = 0;
  /** Every callback URL our clients sent the rails. */
  const sentUrls = new Set<string>();
  const schemes = new Map<string, string>();
  const receive = async (fresh: SimCallback[]) => {
    const all = [...calls, ...fresh];
    calls = [];
    for (const c of all) {
      const scheme = schemes.get(c.binding) ?? "none";
      const signed = signCallback(scheme, c.binding, c.body, Number(c.signedAt), c.forged);
      const path = callbackPath(scheme, c.binding, c.key, c.forged);
      // The rail calls back on the URL our client sent it (ADR-0071 decision 3).
      if (scheme === "url_token" && c.forged === null && !sentUrls.has(`http://host.test${path}`)) {
        throw new Error(`the client never sent the callback URL ${path} for ${c.key} on ${c.binding}`);
      }
      const req = { method: "PUT", path, headers: { ...c.headers, ...signed }, body: c.body };
      const answer = await (rt as Runtime<never>).callbacks.handle(c.binding, req);
      // A forgery is refused (ADR-0069); an mTLS or URL-token replay only the dedupe stops.
      const want = c.forged === null || (c.forged === "replay" && (scheme === "mtls" || scheme === "url_token")) ? 200 : 401;
      if (answer.status !== want) throw new Error(`the callback about ${c.key} on ${c.binding} (${c.forged ?? "the rail's"}) got ${answer.status}, not ${want}`);
      await answer.acted;
      received += 1;
    }
  };
  const setNow = async (t: number) => {
    if (t > clock.now()) clock.advance(t - clock.now());
    const moved = await server.call("POST", "/clock", { now: clock.now() });
    await record(moved.deposits);
    await settle(moved.reports ?? []);
    await receive(moved.callbacks ?? []);
  };
  // The served rails: deposits are recorded before the answer is read; no answer is a timeout.
  const via: Fetch = async (url, init) => {
    for (const [k, v] of Object.entries(init.headers)) {
      if (k.toLowerCase() === "x-callback-url") sentUrls.add(v);
    }
    const res = await fetch(url, { method: init.method, headers: init.headers, ...(init.body === undefined ? {} : { body: init.body }) });
    await record(JSON.parse(res.headers.get("x-sim-deposits") ?? "[]"));
    // Kept for the next move of the clock, where the simulator's runtime reads them.
    held.push(...(JSON.parse(res.headers.get("x-sim-reports") ?? "[]") as typeof held));
    calls.push(...(JSON.parse(res.headers.get("x-sim-callbacks") ?? "[]") as SimCallback[]));
    if (res.headers.get("x-sim-no-answer") !== null) {
      await new Promise((_, reject) => {
        if (init.signal.aborted) reject(new Error("aborted"));
        init.signal.addEventListener("abort", () => reject(new Error("aborted")));
      });
    }
    return { status: res.status, text: () => res.text() };
  };
  const rails: Record<string, unknown> = {};
  // The client file of each adapter, from the manifest: a package's own adapter file is named
  // by its file, not its adapter (ADR-0062).
  const manifest = JSON.parse(readFileSync(`${ROOT}${program.out}/nolos.manifest.json`, "utf8")) as {
    rails: { adapter: string; file: string }[];
  };
  for (const [binding, adapter] of sc.bindings as [string, string][]) {
    const file = manifest.rails.find((r) => r.adapter === adapter)?.file;
    if (file === undefined) throw new Error(`no client for adapter ${adapter} in ${program.out}`);
    const mod = (await import(`${ROOT}${program.out}/${file.replace(/\.ts$/, "")}.js`)) as {
      connect: (b: string, o: unknown) => unknown;
      spec: { callbackAuth?: { scheme: string } };
    };
    const scheme = mod.spec.callbackAuth?.scheme;
    if (scheme !== undefined) schemes.set(binding, scheme);
    // The first failure report of each key, on the scenario's store (A1′, ADR-0064).
    const aborts = ledgerAborts(ledger, journal, clock);
    rails[binding] = mod.connect(binding, { baseUrl: `${server.base}/rail/${encodeURIComponent(binding)}`, fetch: via, timeoutMs: 25, aborts, reports: reportLog,
      // Callbacks under test (ADR-0068): `undecided` and `none` are accepted only here.
      testing: true, ...credentials(scheme, binding), callbackUrl: `http://host.test/nolos/callbacks/${binding}` });
  }
  const index = (await import(`${ROOT}${program.out}/index.js`)) as Record<string, { segments?: SegmentTable<never> }>;
  const segments: SegmentTable<never> = Object.assign({}, ...Object.values(index).map((m) => m.segments ?? {}));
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
  for (let i = 0; i < 10_000; i += 1) {
    await setNow(clock.now());
    await worker.runDue();
    await setNow(clock.now());
    const rows = await storage.rows();
    const open = rows.filter((r) => r.state !== "done" || r.unsent);
    const event = (await server.call("GET", "/next")).next as number | null;
    if (open.length === 0 && event === null) break;
    const times = rows
      .filter((r) => r.state !== "done")
      .map((r) => (r.state === "scheduled" ? Math.max(Math.min(r.nextRunAt, r.untilAt), (r.leaseUntil ?? 0) + 1) : (r.leaseUntil ?? 0) + 1));
    const candidates = [...times, ...(event === null ? [] : [Number(event)])];
    const next = candidates.length === 0 ? clock.now() + 1 : Math.min(...candidates);
    await setNow(Math.max(next, clock.now() + 1));
  }
  const seen = await server.call("GET", "/seen");
  return { got: renamed(await trace(storage, sent, seen)), want: renamed(sc.reference.trace), reference: sc.reference, received };
}

/** A callback a rail made, or a forgery (`x-sim-callbacks`, ADR-0068, ADR-0069): the host
 * signs it, or forges it as `forged` says, and hands it over. */
interface SimCallback {
  readonly binding: string;
  readonly key: string;
  readonly body: string;
  readonly headers: Record<string, string>;
  readonly signedAt: number | string;
  readonly forged: "wrong_signature" | "wrong_key" | "other_binding" | "replay" | null;
}

/** Each name's own test signing key, made once: a binding's, or the "other binding" a forger
 * holds valid credentials for (ADR-0069 decision 5). */
const keys = new Map<string, KeyObject>();
function keyOf(name: string): KeyObject {
  let k = keys.get(name);
  if (k === undefined) {
    k = generateKeyPairSync("ec", { namedCurve: "P-256" }).privateKey;
    keys.set(name, k);
  }
  return k;
}

/** What `connect()` gets for `binding`'s callbacks: its own credentials, never another's. */
function credentials(scheme: string | undefined, binding: string): Record<string, unknown> {
  switch (scheme) {
    case "hmac_sha256":
      return { callbackSecret: `secret:${binding}` };
    case "jws":
      return { callbackKeys: { [`kid:${binding}`]: createPublicKey(keyOf(binding)) } };
    case "mtls":
      return { callbackClients: [`CN=${binding}`] };
    case "url_token":
      return { callbackSecret: `secret:${binding}` };
    default:
      return {};
  }
}

/** The path `binding`'s rail calls back on about `key`: with `url_token`, the token our client
 * sent, or a forger's (ADR-0071 decision 7). */
function callbackPath(scheme: string, binding: string, key: string, forged: SimCallback["forged"]): string {
  const base = `/nolos/callbacks/${binding}`;
  if (scheme !== "url_token") return base;
  const token =
    forged === "wrong_key"
      ? urlToken(`wrong:${binding}`, binding, key)
      : forged === "other_binding"
        ? urlToken(`secret:other:${binding}`, `other:${binding}`, key)
        : urlToken(`secret:${binding}`, binding, key);
  return `${base}/${forged === "wrong_signature" ? corrupt(token) : token}`;
}

/** The headers `binding`'s rail signs `body` with at `at` (ms), or a forger's (ADR-0069). */
function signCallback(scheme: string, binding: string, body: string, at: number, forged: SimCallback["forged"]): Record<string, string> {
  // A replay is the rail's own callback, signed when it was first sent.
  const as = forged === "other_binding" ? `other:${binding}` : binding;
  switch (scheme) {
    case "hmac_sha256": {
      const s = hmacSign(forged === "wrong_key" ? `wrong:${binding}` : `secret:${as}`, body, at);
      return { "x-signature": forged === "wrong_signature" ? corrupt(s.signature) : s.signature, "x-timestamp": s.timestamp };
    }
    case "jws": {
      const kid = forged === "wrong_key" ? "kid:unknown" : `kid:${as}`;
      const h = jwsHeader("ES256", keyOf(forged === "wrong_key" ? "unknown" : as), kid, body, at);
      return { "fspiop-signature": forged === "wrong_signature" ? corrupt(h) : h };
    }
    case "mtls":
      return { "x-client-verified": forged === "wrong_signature" ? `CN=${binding}.forged` : forged === "wrong_key" ? "CN=unknown" : `CN=${as}` };
    default:
      return {};
  }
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

      for (const kind of [memoryStore, pgliteStore(), postgresStore]) {
      it.skipIf(kind.skip !== undefined)(`generated TypeScript ${kind.name} and the simulator agree on every flow and fault`, async () => {
        expect(flows.length).toBeGreaterThan(0);
        await kind.open?.();
        const failed: string[] = [];
        for (const flow of flows) {
          // Whether the flow's run with no fault sends a request (the faults list starts with it).
          let requests = true;
          // How many callbacks its run with no fault received (ADR-0068).
          let plain = 0;
          for (const fault of scenarios.faults) {
            const where = `${flow} [${label(fault)}]`;
            let run: Awaited<ReturnType<typeof scenario>>;
            try {
              run = await scenario(server, program, flow, fault, kind);
            } catch (e) {
              // A scenario that throws is a difference too: name it and go on with the others.
              failed.push(`${where}: threw ${e instanceof Error ? (e.stack ?? e.message) : String(e)}`);
              continue;
            }
            const { got, want, reference, received } = run;
            if (fault === null) {
              requests = ((want as { posts: unknown[] }).posts ?? []).length > 0;
              plain = received;
            }
            // The callback faults go through the real handler: none is lost, each comes twice.
            if (program.callbacks === true && requests) {
              if (fault === null && received === 0) failed.push(`${where}: no callback reached the handler`);
              if (fault?.name === "lost_callback" && received !== 0) failed.push(`${where}: ${received} callbacks reached the handler`);
              if (fault?.name === "duplicate_callback" && received !== 2 * plain) failed.push(`${where}: ${received} callbacks, not ${2 * plain}`);
              // Each forgery reached the handler, and was refused there (`receive` checks the answer).
              if (program.signed === true && fault?.name === "forged_callback" && received <= plain) failed.push(`${where}: no forgery reached the handler`);
            }
            // A fault the flow cannot meet: the simulator says so instead of ignoring it, and
            // there is nothing to compare. Only a deposit fault on a flow with no collection, or
            // any rail fault on a flow whose run sends no request (`split_failure::fan` stops at
            // its split), may be one; anything else is a scenario that tests nothing.
            if (typeof reference.result === "string" && reference.result.includes("did not apply")) {
              // A forgery applies only where the adapter signs its callbacks (ADR-0069); there it
              // must apply.
              const forgery = fault?.name === "forged_callback";
              if (forgery ? program.signed === true : requests && !DEPOSIT_FAULTS.includes(fault?.name ?? "")) {
                failed.push(`${where}: the fault was not applied: ${reference.result}`);
              }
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
        await kind.close?.();
        expect(failed, failed.join("\n")).toEqual([]);
      }, 1_200_000);
      }
    });
  }
});
