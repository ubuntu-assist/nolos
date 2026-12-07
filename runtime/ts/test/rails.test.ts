// Generated code over a generated rail client (ADR-0037 decision 9): `examples/p2p.nolos` and
// `rails/mojaloop_fspiop_v1_1.ts`, talking to a fake Mojaloop switch.
import { describe, expect, it } from "vitest";

import { p2p } from "../../../tests/codegen/ts/out/examples/p2p.js";
import type { Rails } from "../../../tests/codegen/ts/out/examples/p2p.js";
import { connect } from "../../../tests/codegen/ts/out/examples/rails/mojaloop_fspiop_v1_1.js";
import {
  Amount,
  CheckpointLog,
  createRuntime,
  HoldProbe,
  idemKey,
  InMemoryDefers,
  InMemoryLedger,
  Journal,
  ManualClock,
  msisdn,
} from "../src/index.js";
import type { Fetch } from "../src/index.js";
import { noReports } from "./no-reports.js";

const xaf = (n: bigint) => Amount.of(n, "XAF");

function setup(answer: (path: string, body: unknown) => { status: number; body: unknown }) {
  const clock = new ManualClock(0);
  const ledger = new InMemoryLedger(clock);
  const defers = new InMemoryDefers(clock);
  const sent: { url: string; method: string; body: unknown; state?: string }[] = [];
  const fetch: Fetch = async (url, init) => {
    const body = init.body === undefined ? undefined : (JSON.parse(init.body) as unknown);
    sent.push({ url, method: init.method, body });
    const a = answer(new URL(url).pathname, body);
    return { status: a.status, text: async () => JSON.stringify(a.body) };
  };
  // The generated client is what the generated module's `Rails` asks for.
  const rails: Rails = { "p2p::Switch": connect("p2p::Switch", { baseUrl: "https://switch.test", fetch, reports: noReports }) };
  const rt = createRuntime({
    ledger,
    journal: new Journal(clock),
    rails,
    defers,
    clock,
    checkpoints: new CheckpointLog(),
  });
  const alice = ledger.openWallet("alice", [xaf(10_000n)]);
  return { rt, ledger, defers, sent, alice };
}

describe("p2p over the generated Mojaloop client", () => {
  it("sends the adapter's request and posts on COMMITTED", async () => {
    const { rt, ledger, sent, alice } = setup((_, body) => ({
      status: 200,
      body: { transferState: "COMMITTED", transferId: (body as { transferId: string }).transferId, amount: { amount: "3000" } },
    }));
    const r = await p2p(rt, alice, msisdn("+237670000000"), xaf(3_000n), idemKey("key-1"));
    expect(r).toEqual({ tag: "Ok", value: undefined });
    expect(sent).toHaveLength(1);
    expect(sent[0]).toMatchObject({
      url: "https://switch.test/transfers",
      method: "POST",
      body: {
        transferId: "key-1",
        payee: { partyIdInfo: { partyIdType: "MSISDN", partyIdentifier: "+237670000000" } },
        amount: { amount: "3000", currency: "XAF" },
      },
    });
    expect(await ledger.balance(alice, "XAF")).toEqual(xaf(7_000n));
  });

  it("voids on ABORTED", async () => {
    const { rt, ledger, alice } = setup(() => ({ status: 200, body: { transferState: "ABORTED", transferId: "key-2" } }));
    await p2p(rt, alice, msisdn("+237670000000"), xaf(3_000n), idemKey("key-2"));
    expect(await ledger.balance(alice, "XAF")).toEqual(xaf(10_000n));
  });

  for (const [what, status, body] of [
    ["a 503", 503, { transferState: "ABORTED", transferId: "key-3" }],
    ["an unmapped state", 200, { transferState: "EXPIRED", transferId: "key-3" }],
    ["RESERVED", 200, { transferState: "RESERVED", transferId: "key-3" }],
    ["another amount", 200, { transferState: "COMMITTED", transferId: "key-3", amount: { amount: "2999" } }],
    ["an answer about another transfer (ADR-0038)", 200, { transferState: "COMMITTED", transferId: "key-99", amount: { amount: "3000" } }],
  ] as const) {
    it(`keeps the hold Pending and schedules a defer on ${what}`, async () => {
      const { rt, ledger, defers, alice, sent } = setup(() => ({ status, body }));
      await p2p(rt, alice, msisdn("+237670000000"), xaf(3_000n), idemKey("key-3"));
      // ADR-0039: the request is never sent twice; a 503 is followed by one lookup.
      expect(sent.filter((x) => x.method === "POST")).toHaveLength(1);
      expect(sent.filter((x) => x.method === "GET")).toHaveLength(status === 503 ? 1 : 0);
      // Not aborted: the money is still held, and a defer will ask again.
      expect(await ledger.balance(alice, "XAF")).toEqual(xaf(7_000n));
      expect(defers.records).toHaveLength(1);
      expect(defers.records[0]!.probe).toMatchObject({ binding: "p2p::Switch", key: "key-3", op: "transfer" });
    });
  }

  it("asks lookup under the key for p.status()", async () => {
    const { rt, sent } = setup((path) =>
      path === "/transfers/key-4"
        ? { status: 200, body: { transferState: "COMMITTED", transferId: "key-4", amount: { amount: "3000" } } }
        : { status: 200, body: { transferState: "RECEIVED", transferId: "key-4" } },
    );
    const first = await rt.rails["p2p::Switch"].transfer(
      { kind: "hold", id: "h9", amount: xaf(3_000n), expiry: 0 },
      msisdn("+237670000000"),
      idemKey("key-4"),
    );
    expect(first.value).toBeInstanceOf(HoldProbe);
    const later = await rt.status(first.value as HoldProbe);
    expect(later.tag).toBe("Committed");
    expect(sent.map((s) => `${s.method} ${new URL(s.url).pathname}`)).toEqual(["POST /transfers", "GET /transfers/key-4"]);
  });
});
