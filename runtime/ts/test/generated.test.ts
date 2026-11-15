// Generated code, run (ADR-0036): `examples/p2p.nolos` against the in-memory ledger.
import { readdirSync, readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import { p2p, defers } from "../../../tests/codegen/ts/out/examples/p2p.js";
import type { Rails } from "../../../tests/codegen/ts/out/examples/p2p.js";
import {
  Amount,
  CheckpointLog,
  createRuntime,
  idemKey,
  InMemoryDefers,
  InMemoryLedger,
  Journal,
  ManualClock,
  msisdn,
  NolosInternalError,
} from "../src/index.js";
import type { Hold, Outcome, Receipt, Abort, HoldProbe } from "../src/index.js";
import { issueAbort, issueHoldProbe, issueReceipt } from "../src/internal.js";

const xaf = (n: bigint) => Amount.of(n, "XAF");

type Answer = "commit" | "abort" | "unknown";

function setup(answer: Answer) {
  const clock = new ManualClock(0);
  const ledger = new InMemoryLedger(clock);
  const journal = new Journal(clock);
  const defers_ = new InMemoryDefers(clock);
  const checkpoints = new CheckpointLog();
  const sent: { hold: Hold; key: string; state?: string }[] = [];
  const rails: Rails = {
    "p2p::Switch": {
      async transfer(hold, _to, key): Promise<Outcome<Receipt, Abort, HoldProbe>> {
        sent.push({ hold, key, state: await ledger.state(hold) });
        if (answer === "commit") return { tag: "Committed", value: issueReceipt(hold.id, "ref", hold.amount) };
        if (answer === "abort") return { tag: "Aborted", value: issueAbort(hold.id, "declined") };
        return { tag: "Unknown", value: issueHoldProbe(hold.id, "p2p::Switch", key, "transfer", hold.amount) };
      },
      async status() {
        return { tag: "Unknown", value: undefined };
      },
    },
  };
  const rt = createRuntime({ ledger, journal, rails, defers: defers_, clock, checkpoints });
  const alice = ledger.openWallet("alice", [xaf(10_000n)]);
  return { rt, ledger, journal, defers: defers_, checkpoints, sent, alice };
}

describe("generated p2p", () => {
  it("posts the hold when the switch commits, with write-ahead first", async () => {
    const { rt, ledger, journal, checkpoints, sent, alice } = setup("commit");
    const r = await p2p(rt, alice, msisdn("+237670000000"), xaf(3_000n), idemKey("key-1"));
    expect(r).toEqual({ tag: "Ok", value: undefined });
    // The request left a Pending hold: write-ahead came first (ADR-0024).
    expect(sent).toHaveLength(1);
    expect(sent[0]?.state).toBe("Pending");
    expect(await ledger.state(sent[0]!.hold)).toBe("Posted");
    expect(await ledger.balance(alice, "XAF")).toEqual(xaf(7_000n));
    // Segments, not checkpoint records: the rail call is the step between segment 0 and 1.
    expect(checkpoints.records).toHaveLength(0);
    expect(journal.entries().map((e) => e.kind)).toEqual(["reserve", "rail_call", "post"]);
    expect(Journal.verify(journal.entries())).toBeUndefined();
  });

  it("voids with the Abort evidence when the switch aborts", async () => {
    const { rt, ledger, sent, alice } = setup("abort");
    await p2p(rt, alice, msisdn("+237670000000"), xaf(3_000n), idemKey("key-2"));
    expect(await ledger.state(sent[0]!.hold)).toBe("Voided");
    expect(await ledger.balance(alice, "XAF")).toEqual(xaf(10_000n));
  });

  it("schedules a defer with the probe and the hold when the result is unknown", async () => {
    const { rt, ledger, defers: d, sent, alice } = setup("unknown");
    await p2p(rt, alice, msisdn("+237670000000"), xaf(3_000n), idemKey("key-3"));
    const hold = sent[0]!.hold;
    expect(await ledger.state(hold)).toBe("Pending");
    expect(d.records).toHaveLength(1);
    expect(d.records[0]).toMatchObject({
      deferId: "p2p::p2p$d0",
      probe: { binding: "p2p::Switch", key: "key-3", holdId: hold.id },
      everyMs: 30_000,
      until: hold.expiry,
    });
    // The scheduler would run an arm with the captured hold, in a transaction.
    const arms = defers(rt)["p2p::p2p$d0"]!;
    await arms.committed(ledger, d.records[0]!.captured, issueReceipt(hold.id, "late", hold.amount));
    expect(await ledger.state(hold)).toBe("Posted");
  });

  it("returns the reserve's Err when the wallet is short, and sends nothing", async () => {
    const { rt, sent, alice } = setup("commit");
    const r = await p2p(rt, alice, msisdn("+237670000000"), xaf(20_000n), idemKey("key-4"));
    expect(r).toMatchObject({ tag: "Err", error: { reason: "insufficient_funds" } });
    expect(sent).toHaveLength(0);
  });
});

describe("createRuntime", () => {
  it("starts without any flag; `invoke` needs a durable store", async () => {
    const rt = createRuntime({ ledger: new InMemoryLedger(), journal: new Journal(), rails: {}, defers: new InMemoryDefers() });
    await expect(rt.invoke("p2p::p2p", [], { invocationId: "x" })).rejects.toThrow(NolosInternalError);
  });

  it("routes a probe to its binding", async () => {
    const { rt } = setup("commit");
    await expect(rt.status(issueHoldProbe("h1", "nowhere", "k", "transfer", xaf(1n)))).rejects.toThrow("no rail binding");
  });
});

// ADR-0036, ADR-0043: segments are atomic, so the `allowNonDurable` flag and the NOT CRASH-SAFE
// header are gone for good. The tripwire fails if either comes back.
it("tripwire: no allowNonDurable, no NOT CRASH-SAFE header, every manifest crash-safe", () => {
  const runtime = readFileSync(new URL("../src/runtime.ts", import.meta.url), "utf8");
  expect(runtime.includes("allowNonDurable")).toBe(false);
  for (const dir of ["examples", "durable", "values_and_loops"]) {
    const base = new URL(`../../../tests/codegen/ts/out/${dir}/`, import.meta.url);
    for (const file of readdirSync(base, { recursive: true }).map(String)) {
      if (!file.endsWith(".ts") && !file.endsWith(".json")) continue;
      const text = readFileSync(new URL(file, base), "utf8");
      expect(text.includes("NOT CRASH-SAFE"), `${dir}/${file}`).toBe(false);
      if (file === "nolos.manifest.json") {
        expect((JSON.parse(text) as { crashSafe?: boolean }).crashSafe, `${dir}/${file}`).toBe(true);
      }
    }
  }
});
