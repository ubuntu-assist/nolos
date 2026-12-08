// The pilot readiness sandbox run (prompt 43, docs/pilot-readiness.md): the generated code of
// `examples/pilot-sandbox` (the pilot in EUR, never deployed) against the real MTN MoMo sandbox,
// through `HttpRail` and the runtime, with the pilot host's settings (`examples/pilot/host/mtn.ts`,
// credentials from the gitignored `.env.mtn-sandbox`).
//
//   NOLOS_MTN_SANDBOX=1 npx vitest run test/mtn-sandbox.test.ts     (from runtime/ts)
//
// Skipped unless `NOLOS_MTN_SANDBOX=1`, so CI only typechecks it. Each run's key, MTN reference,
// statuses seen, callback and final outcome go to `target/mtn-sandbox/report.json` and
// `report.md`. The sandbox is erratic: its errors are data, not failures. The pass criterion is
// the ledger's: every hold ends Posted, Voided or Escalated, conservation holds, and no request
// is sent twice. Nothing here prints a credential, a token or a secret.
import { mkdirSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

import {
  Amount,
  createRuntime,
  DeferScheduler,
  idemKey,
  InMemoryDeferStore,
  InMemoryDurable,
  InMemoryLedger,
  Journal,
  ledgerAborts,
  ledgerReports,
  ManualClock,
  msisdn,
  referenceId,
} from "../src/index.js";
import type { Customer, Fetch, Merchant, Pager, Runtime, SegmentTable } from "../src/index.js";
import { mtnRail } from "../../../examples/pilot/host/mtn.js";

const ROOT = fileURLToPath(new URL("../../../", import.meta.url));
const OUT = `${ROOT}tests/codegen/ts/out/pilot-sandbox`;
const LIVE = process.env["NOLOS_MTN_SANDBOX"] === "1";

/** MTN's sandbox test numbers (its documentation), and ordinary numbers. With the `+` our
 * `Msisdn` always has, the sandbox takes them all as ordinary numbers; it recognizes its test
 * numbers only without it, so the second batch sends `partyId` without the `+` (`strip`). */
const NUMBERS: readonly { party: string; meant: string }[] = [
  ...Array.from({ length: 10 }, (_, i) => ({ party: `+4673312346${i}`, meant: "success" })),
  ...["FAILED", "REJECTED", "TIMEOUT", "ONGOING", "PENDING"].flatMap((meant, i) => [
    { party: `+4673312345${i}`, meant },
    { party: `+4673312345${i}`, meant },
  ]),
];

/** One HTTP exchange with MTN, without its credentials. */
interface Exchange {
  readonly method: string;
  readonly path: string;
  readonly status: number | "no answer";
  readonly mtnStatus?: string;
  readonly reason?: string;
  readonly error?: string;
  readonly financialTransactionId?: string;
}

interface RunRecord {
  readonly flow: string;
  /** The runner took the `+` off `partyId` on the wire (a harness transform, not the adapter). */
  readonly stripped: boolean;
  readonly key: string;
  readonly referenceId: string;
  readonly party: string;
  readonly meant: string;
  readonly amount: string;
  exchanges: Exchange[];
  posts: number;
  holds: { id: string; state: string }[];
  escalations: string[];
  sms: string[];
  callback: string;
  outcome: string;
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

describe.skipIf(!LIVE)("the pilot on the MTN MoMo sandbox (docs/pilot-readiness.md)", () => {
  it("ends every hold Posted, Voided or Escalated, conserves money, and sends no request twice", async () => {
    const clock = new ManualClock(Date.now());
    const ledger = new InMemoryLedger(clock);
    const journal = new Journal(clock);
    const store = new InMemoryDeferStore(ledger, journal);
    const durable = new InMemoryDurable(ledger, journal);
    const sent: string[] = [];
    const pager: Pager = { page: async (id, text) => void sent.push(`page ${id}: ${text}`) };
    const reports = ledgerReports(ledger, journal, clock, pager);
    const aborts = ledgerAborts(ledger, journal, clock);

    // Every exchange, by MTN reference: method, path, statuses, never a header.
    const byRef = new Map<string, Exchange[]>();
    const posts = new Map<string, number>();
    let strip = false;
    const recording: Fetch = async (url, init) => {
      // The second batch only: `"partyId":"+467…"` goes as `"partyId":"467…"`.
      if (strip && init.method === "POST" && init.body !== undefined) init = { ...init, body: init.body.replace(/"partyId":"\+/g, '"partyId":"') };
      const u = new URL(url);
      const ref = init.method === "POST" ? init.headers["X-Reference-Id"] ?? "" : u.pathname.split("/").at(-1) ?? "";
      if (init.method === "POST") posts.set(ref, (posts.get(ref) ?? 0) + 1);
      const log = byRef.get(ref) ?? [];
      byRef.set(ref, log);
      const path = u.pathname.replace(ref, "{id}");
      try {
        const res = await fetch(url, { method: init.method, headers: init.headers, signal: init.signal, ...(init.body === undefined ? {} : { body: init.body }) });
        const text = await res.text();
        let body: Record<string, unknown> = {};
        try {
          body = JSON.parse(text) as Record<string, unknown>;
        } catch {
          // An empty 202, or MTN's plain-text error.
        }
        const pick = (k: string) => (typeof body[k] === "string" ? { [k]: body[k] as string } : {});
        log.push({
          method: init.method,
          path,
          status: res.status,
          ...(typeof body["status"] === "string" ? { mtnStatus: body["status"] as string } : {}),
          ...pick("reason"),
          ...(typeof body["code"] === "string" ? { reason: body["code"] as string } : {}),
          ...pick("financialTransactionId"),
        });
        return { status: res.status, text: async () => text };
      } catch (e) {
        log.push({ method: init.method, path, status: "no answer", error: e instanceof Error ? e.name : "error" });
        throw e;
      }
    };

    const rails: Record<string, unknown> = {};
    for (const [binding, file] of [
      ["merchant_pay::MoMo", "rails/mtn_momo.js"],
      ["p2p::MoMoP2P", "rails/mtn_momo.js"],
    ] as const) {
      const mod = (await import(`${OUT}/${file}`)) as { connect: (b: string, o: unknown) => unknown };
      // The sandbox is not production: `testing` lets the adapter's `undecided(…)` placeholders
      // run as written (ADR-0072). No production value is set.
      rails[binding] = mod.connect(binding, { ...mtnRail(binding), fetch: recording, aborts, reports, testing: true });
    }
    const index = (await import(`${OUT}/index.js`)) as Record<string, { segments?: SegmentTable<never> }>;
    const segments: SegmentTable<never> = Object.assign({}, ...Object.values(index).map((m) => m.segments ?? {}));
    let rt: Runtime<never> | undefined;
    const worker = new DeferScheduler<never>({ store, segments, runtime: () => rt as Runtime<never>, workerId: "sandbox", leaseMs: 30_000 });
    const eur = (minor: bigint) => Amount.of(minor, "EUR", 2);
    const wallet = ledger.openWallet("w:sandbox-customer", [eur(1_000_000n)]);
    const merchant: Merchant = { msisdn: msisdn("+46733123499"), wallet: ledger.openWallet("w:sandbox-merchant"), name: "Sandbox merchant" };
    rt = createRuntime<never>({
      ledger,
      journal,
      rails: rails as never,
      defers: worker,
      clock,
      notify: { sms: async (_to, text, id) => void sent.push(`sms ${id ?? "?"}: ${text}`) },
      fx: { quote: async () => ({ tag: "Err", error: "no_rate" }) as never },
      accounts: { "merchant_pay::fees": ledger.openAccount("acct:fees", "EUR") },
      directory: { findMerchant: async () => ({ tag: "None" }) as never, verifyPin: async () => ({ tag: "Ok", value: undefined }) as never },
      segments,
      durable,
      leaseMs: 10_000,
      pollMs: 1,
      owner: "sandbox",
    }) as Runtime<never>;

    const rows = () => [...(store as unknown as { rows: Map<string, { state: string; nextRunAt: number; untilAt: number; leaseUntil?: number }> }).rows.values()];
    const st = () => (ledger as unknown as { st: { s: { holds: Map<string, { state: string; key?: string }>; escalations: { id: string; kind: string; context?: { cause?: string } }[]; escalationOf: Map<string, string> } } }).st.s;

    const records: RunRecord[] = [];
    const runs = [
      ...NUMBERS.map((n, i) => ({ flow: "p2p::p2p", i, strip: false, ...n })),
      ...NUMBERS.map((n, i) => ({ flow: "merchant_pay::pay", i, strip: false, ...n })),
      ...NUMBERS.filter((n) => n.meant !== "success").map((n, i) => ({ flow: "p2p::p2p", i: 100 + i, strip: true, ...n })),
      ...NUMBERS.filter((n) => n.meant !== "success").map((n, i) => ({ flow: "merchant_pay::pay", i: 100 + i, strip: true, ...n })),
    ];
    const stamp = Date.now().toString(36);
    for (const r of runs) {
      const key = idemKey(`sbx-${stamp}-${r.flow.split("::")[0]}-${r.i}`);
      const amount = eur(BigInt(100 + (r.i % 100))); // 1.00 to 1.19 EUR
      strip = r.strip;
      const holdsBefore = new Set(st().holds.keys());
      const smsBefore = sent.length;
      const args =
        r.flow === "p2p::p2p"
          ? [wallet, msisdn(r.party), amount, key]
          : [{ msisdn: msisdn(r.party), wallet } satisfies Customer, merchant, amount, key];
      try {
        await rt.invoke(r.flow, args, { invocationId: key });
      } catch (e) {
        sent.push(`invoke ${key} threw ${e instanceof Error ? e.name : "error"}`);
      }
      // The scheduler until this run's rows are done: the clock jumps to the next row due, and
      // MTN gets a moment of real time between lookups.
      for (let n = 0; n < 50; n += 1) {
        await worker.runDue();
        const open = rows().filter((x) => x.state !== "done");
        if (open.length === 0) break;
        const next = Math.min(...open.map((x) => (x.state === "scheduled" ? Math.min(x.nextRunAt, x.untilAt) : (x.leaseUntil ?? clock.now()) + 1)));
        await sleep(1_500);
        if (next > clock.now()) clock.advance(next - clock.now());
      }
      const ref = referenceId(key);
      const holds = [...st().holds.entries()].filter(([id]) => !holdsBefore.has(id)).map(([id, h]) => ({ id, state: h.state }));
      const holdIds = new Set(holds.map((h) => h.id));
      const escalations = st()
        .escalations.filter((e) => [...st().escalationOf.entries()].some(([h, id]) => id === e.id && holdIds.has(h)))
        .map((e) => (e.context?.cause === undefined ? e.kind : `${e.kind} (${e.context.cause})`));
      const states = holds.map((h) => h.state);
      records.push({
        flow: r.flow,
        stripped: r.strip,
        key,
        referenceId: ref,
        party: r.party,
        meant: r.meant,
        amount: amount.toString(),
        exchanges: byRef.get(ref) ?? [],
        posts: posts.get(ref) ?? 0,
        holds,
        escalations,
        sms: sent.slice(smsBefore),
        // MTN calls back on the URL the request carried, on the registered callback host; this
        // run does not serve that host, so no callback can reach it.
        callback: "not received here (MTN calls back to the registered host, not served by this run)",
        outcome: states.length === 0 ? "nothing reserved" : states.includes("Escalated") ? "escalated" : states.every((s) => s === "Posted") ? "paid" : states.every((s) => s === "Voided") ? "not paid (voided)" : states.join("+"),
      });
    }

    // The ledger's verdict.
    const sums = new Map<string, bigint>();
    for (const e of ledger.entries()) sums.set(e.currency, (sums.get(e.currency) ?? 0n) + e.delta);
    const conservation = [...sums.values()].every((s) => s === 0n);
    const open = records.flatMap((r) => r.holds.filter((h) => !["Posted", "Voided", "Escalated"].includes(h.state)).map((h) => `${r.key}: ${h.id} ${h.state}`));
    const twice = records.filter((r) => r.posts > 1).map((r) => `${r.key}: ${r.posts} POSTs`);
    const dir = `${ROOT}target/mtn-sandbox`;
    mkdirSync(dir, { recursive: true });
    writeFileSync(`${dir}/report.json`, JSON.stringify({ conservation, open, twice, records }, null, 2));
    writeFileSync(`${dir}/report.md`, render(records, conservation, open, twice));
    expect(open, "holds not Posted, Voided or Escalated").toEqual([]);
    expect(conservation, "conservation").toBe(true);
    expect(twice, "requests sent twice").toEqual([]);
  }, 1_800_000);
});

function render(records: readonly RunRecord[], conservation: boolean, open: readonly string[], twice: readonly string[]): string {
  const ex = (e: Exchange) => `${e.method} ${e.path.replace(/^\/(collection|disbursement)\/v1_0\//, "")} ${e.status}${e.mtnStatus ? ` ${e.mtnStatus}` : ""}${e.reason ? ` (${e.reason})` : ""}${e.error ? ` ${e.error}` : ""}`;
  let out = `MTN sandbox run: ${records.length} runs; conservation ${conservation ? "holds" : "BROKEN"}; holds not final: ${open.length}; requests sent twice: ${twice.length}\n\n`;
  out += "| flow | key | MTN reference | partyId sent (meant) | statuses seen | posts | callback | escalations | outcome |\n|---|---|---|---|---|---|---|---|---|\n";
  for (const r of records) {
    out += `| ${r.flow} | ${r.key} | ${r.referenceId} | ${r.stripped ? r.party.slice(1) : r.party} (${r.meant}) | ${r.exchanges.map(ex).join("; ") || "none"} | ${r.posts} | no | ${r.escalations.join(", ") || "none"} | ${r.outcome} |\n`;
  }
  return out;
}
