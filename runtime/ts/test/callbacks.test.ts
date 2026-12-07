// P1.3 (ADR-0062 D8, D9, D11; ADR-0068 decision 4): a binding whose callbacks could not be
// checked does not start in production; `testing` is for `@test` and simulator hosts. The
// callback URL travels in `callback_header`. The `node:http` adapter answers what the handler
// answers, at `POST|PUT /nolos/callbacks/<binding>`.
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";

import { describe, expect, it } from "vitest";

import { callbackHandler, callbackListener, HttpRail, hmacSign, InMemoryDeferStore, InMemoryLedger, Journal, ManualClock } from "../src/index.js";
import type { CallbackAuthSpec, CallbackUrlSpec, Fetch, HttpRailOptions, RailClient, RailSpec } from "../src/index.js";
import { cbSpec } from "./callbacks.js";

const reports = { reported: async () => undefined };
const base = { baseUrl: "http://rail.test", reports };
const spec = (auth: CallbackAuthSpec, url: CallbackUrlSpec = { mode: "registered" }): RailSpec => ({ ...cbSpec(auth), callbackUrl: url });
const build = (s: RailSpec, o: Partial<HttpRailOptions> = {}) => () => new HttpRail("pay::Cb", s, { ...base, ...o });

describe("connect() refuses callbacks it could not check, in production (ADR-0068 decision 4)", () => {
  it("names each undecided setting of the pilot's placeholder adapter", () => {
    expect(build(spec({ scheme: "undecided" }))).toThrow(/pay::Cb.*`callback_auth` is `undecided`/);
    expect(build(spec({ scheme: "hmac_sha256", header: "X-S", timestamp: "X-T" }, { mode: "undecided" }), { callbackSecret: "s" })).toThrow(
      /`callback_header` is `undecided`/,
    );
    expect(build(spec({ scheme: "undecided" }, { mode: "undecided" }))).toThrow(/`callback_auth` and `callback_header` are `undecided`/);
  });

  it("refuses `none` in production, naming the binding (D11)", () => {
    expect(build(spec({ scheme: "none" }))).toThrow(/rail binding `pay::Cb`.*`callback_auth = none`/);
  });

  it("accepts `none` and `undecided` under @test and the simulator", () => {
    expect(build(spec({ scheme: "none" }), { testing: true })).not.toThrow();
    expect(build(spec({ scheme: "undecided" }, { mode: "undecided" }), { testing: true })).not.toThrow();
  });

  it("needs each scheme's credentials, and the callback URL when it travels in a header", () => {
    expect(build(spec({ scheme: "hmac_sha256", header: "X-S", timestamp: "X-T" }))).toThrow(/needs `callbackSecret`/);
    expect(build(spec({ scheme: "jws", header: "X-J" }))).toThrow(/needs `callbackKeys`/);
    expect(build(spec({ scheme: "mtls", header: "X-C" }))).toThrow(/needs `callbackClients`/);
    expect(build(spec({ scheme: "mtls", header: "X-C" }, { mode: "header", header: "X-Callback-URL" }), { callbackClients: ["c"] })).toThrow(
      /needs `callbackUrl`/,
    );
    expect(build(spec({ scheme: "mtls", header: "X-C" }), { callbackClients: ["c"] })).not.toThrow();
  });

  it("an adapter without callbacks needs none of it", () => {
    const { callbackAuth: _a, callbackUrl: _u, ...plain } = cbSpec({ scheme: "none" });
    expect(() => new HttpRail("pay::Plain", plain, base)).not.toThrow();
  });
});

describe("the callback URL (ADR-0062 D9)", () => {
  it("is sent in `callback_header` with every request", async () => {
    const seen: Record<string, string>[] = [];
    const fetch: Fetch = async (_url, init) => {
      seen.push(init.headers);
      return { status: 200, text: async () => JSON.stringify({ status: "pending", ref: "r1" }) };
    };
    const rail = new HttpRail("pay::Cb", spec({ scheme: "mtls", header: "X-C" }, { mode: "header", header: "X-Callback-URL" }), {
      ...base,
      fetch,
      callbackClients: ["c"],
      callbackUrl: "https://us.example/nolos/callbacks/pay%3A%3ACb",
    });
    const { Amount } = await import("../src/index.js");
    const { issueHoldProbe } = await import("../src/internal.js");
    await rail.status(issueHoldProbe("h1", "pay::Cb", "k1", "pay", Amount.of(3000n, "XAF"), undefined));
    expect(seen[0]?.["X-Callback-URL"]).toBe("https://us.example/nolos/callbacks/pay%3A%3ACb");
  });
});

describe("the node:http adapter (ADR-0062 D8)", () => {
  it("answers what the handler answers, at POST|PUT /nolos/callbacks/<binding>, and 404 elsewhere", async () => {
    const clock = new ManualClock(1_000_000);
    const ledger = new InMemoryLedger(clock);
    const journal = new Journal(clock);
    const store = new InMemoryDeferStore(ledger, journal);
    const http = new HttpRail("pay::Cb", cbSpec({ scheme: "hmac_sha256", header: "X-Signature", timestamp: "X-Timestamp" }), {
      ...base,
      callbackSecret: "s3cret",
    });
    const client: RailClient = { status: (p) => http.status(p), callbacks: http.callbackReader() };
    const handler = callbackHandler({ rails: { "pay::Cb": client }, store, ledger, journal, clock });
    const server = createServer(callbackListener(handler));
    await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
    const port = (server.address() as AddressInfo).port;
    const url = (p: string) => `http://127.0.0.1:${port}${p}`;
    try {
      const body = JSON.stringify({ id: "k-unknown", status: "done" });
      const s = hmacSign("s3cret", body, clock.now());
      const headers = { "content-type": "application/json", "x-signature": s.signature, "x-timestamp": s.timestamp };
      const path = `/nolos/callbacks/${encodeURIComponent("pay::Cb")}`;
      // A key we do not know: 200 (D14).
      expect((await fetch(url(path), { method: "PUT", headers, body })).status).toBe(200);
      expect(journal.entries().map((e) => e.kind)).toContain("callback_unknown_key");
      // A bad signature: 401.
      expect((await fetch(url(path), { method: "POST", headers: { ...headers, "x-signature": "00" }, body })).status).toBe(401);
      // Another binding, another path, another method: 404.
      expect((await fetch(url(`/nolos/callbacks/other`), { method: "POST", headers, body })).status).toBe(404);
      expect((await fetch(url(`/elsewhere`), { method: "POST", headers, body })).status).toBe(404);
      expect((await fetch(url(path), { method: "GET" })).status).toBe(404);
    } finally {
      await new Promise<void>((r) => server.close(() => r()));
    }
  });
});
