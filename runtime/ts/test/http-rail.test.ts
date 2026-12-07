// `HttpRail` (ADR-0037 decisions 4, 6 and 9): one test per rule, over a fake `fetch`.
import { describe, expect, it } from "vitest";

import { Abort, Amount, HoldProbe, HttpRail, Receipt } from "../src/index.js";
import type { Collection, Fetch, Hold, HoldOutcome, RailSpec } from "../src/index.js";
import { noReports } from "./no-reports.js";

const spec: RailSpec = {
  adapter: "Test_Rail",
  idempotency: "reject",
  timeoutMs: 50,
  notFoundFinalAfterMs: 30_000,
  idempotencyRetentionMs: 86_400_000,
  keyHeader: "X-CorrelationID",
  ops: {
    credit: {
      custody: "outbound",
      keyIndex: 3,
      http: { method: "POST", path: "/transfers" },
      status: { method: "GET", path: "/states/{serverId}" },
      lookup: { method: "GET", path: "/responses/{key}" },
      request: {
        t: "object",
        members: [
          ["amount", { t: "param", index: 0, field: "amount" }],
          ["currency", { t: "param", index: 0, field: "currency" }],
          ["party", { t: "array", items: [{ t: "object", members: [["msisdn", { t: "param", index: 1, field: "whole" }]] }] }],
          ["count", { t: "param", index: 2, field: "whole" }],
          ["version", { t: "int", value: "12345678901234567890" }],
          ["kind", { t: "string", value: "disbursement" }],
          ["test", { t: "bool", value: false }],
          ["note", { t: "null" }],
        ],
      },
      response: {
        status: ["status"],
        reference: ["result", "ref"],
        amount: ["amount"],
        reason: ["error"],
        captures: { serverId: ["serverCorrelationId"] },
      },
      mapState: { completed: "Committed", failed: "Aborted", pending: "Unknown" },
    },
  },
};

const hold: Hold = { kind: "hold", id: "h1", amount: Amount.of(123_450n, "USD"), expiry: 0 };

interface Sent {
  url: string;
  method: string;
  headers: Record<string, string>;
  body?: string;
}

function rail(answer: (s: Sent) => Promise<{ status: number; body: string }> | { status: number; body: string }) {
  const sent: Sent[] = [];
  const fetch: Fetch = async (url, init) => {
    const s: Sent = { url, method: init.method, headers: init.headers, ...(init.body === undefined ? {} : { body: init.body }) };
    sent.push(s);
    const a = await answer(s);
    return { status: a.status, text: async () => a.body };
  };
  const r = new HttpRail("pkg::Bank", spec, { baseUrl: "https://rail.test/v1/", fetch, reports: noReports, headers: { authorization: "Bearer t" } });
  return { r, sent };
}

const ok = (o: object, status = 200) => () => ({ status, body: JSON.stringify(o) });
const credit = (r: HttpRail) => r.call("credit", [hold, "+237600000000", 7n, "key/1"]);
const committedAnswer = { status: "completed", result: { ref: "R-9" }, amount: "1234.50" };

function expectUnknown(out: HoldOutcome, r: HttpRail, cause: string) {
  expect(out.tag).toBe("Unknown");
  expect(r.lastUnknown).toBe(cause);
  const p = out.value as HoldProbe;
  expect(p).toBeInstanceOf(HoldProbe);
  expect([p.holdId, p.binding, p.key, p.op]).toEqual(["h1", "pkg::Bank", "key/1", "credit"]);
  expect(p.amount).toBe(hold.amount);
}

describe("HttpRail requests", () => {
  it("sends the template, the key header and exact amounts", async () => {
    const { r, sent } = rail(ok(committedAnswer));
    await credit(r);
    expect(sent).toHaveLength(1);
    const s = sent[0]!;
    expect(s.url).toBe("https://rail.test/v1/transfers");
    expect(s.method).toBe("POST");
    expect(s.headers["X-CorrelationID"]).toBe("key/1");
    expect(s.headers["authorization"]).toBe("Bearer t");
    expect(s.headers["content-type"]).toBe("application/json");
    expect(s.body).toBe(
      '{"amount":"1234.50","currency":"USD","party":[{"msisdn":"+237600000000"}],"count":7,' +
        '"version":12345678901234567890,"kind":"disbursement","test":false,"note":null}',
    );
  });

  it("sends a zero-decimal currency without decimals", async () => {
    const { r, sent } = rail(ok({ ...committedAnswer, amount: "5000" }));
    const xaf: Collection = { kind: "collection", id: "c1", binding: "pkg::Bank", amount: Amount.of(5_000n, "XAF"), expiry: 0 };
    const out = await r.call("credit", [xaf, "+237600000000", 1n, "k"]);
    expect(JSON.parse(sent[0]!.body!).amount).toBe("5000");
    expect(out.tag).toBe("Committed");
  });
});

describe("HttpRail answers", () => {
  it("commits with the reference, for the hold's amount", async () => {
    const { r } = rail(ok(committedAnswer));
    const out = await credit(r);
    expect(out.tag).toBe("Committed");
    const receipt = out.value as Receipt;
    expect(receipt).toBeInstanceOf(Receipt);
    expect([receipt.holdId, receipt.reference]).toEqual(["h1", "R-9"]);
    expect(receipt.amount).toBe(hold.amount);
  });

  it("aborts only on a mapped state, with the rail's reason", async () => {
    const { r } = rail(ok({ status: "failed", error: "insufficient_funds" }, 400));
    const out = await credit(r);
    expect(out.tag).toBe("Aborted");
    const a = out.value as Abort;
    expect(a).toBeInstanceOf(Abort);
    expect([a.holdId, a.reason]).toEqual(["h1", "insufficient_funds"]);
  });

  it("is Unknown for a pending state", async () => {
    const { r } = rail(ok({ status: "pending" }));
    expectUnknown(await credit(r), r, "unknown_state");
  });

  it("is Unknown for an unmapped state, never Aborted", async () => {
    const { r } = rail(ok({ status: "FAILED_PERMANENTLY", error: "x" }));
    expectUnknown(await credit(r), r, "unmapped_state");
  });

  it("is Unknown when the status field is missing", async () => {
    const { r } = rail(ok({ state: "completed", result: { ref: "R" } }));
    expectUnknown(await credit(r), r, "missing_field");
  });

  it("is Unknown when a committed answer has no reference", async () => {
    const { r } = rail(ok({ status: "completed", amount: "1234.50" }));
    expectUnknown(await credit(r), r, "missing_field");
  });

  it("is Unknown when an aborted answer has no mapped reason", async () => {
    const { r } = rail(ok({ status: "failed" }));
    expectUnknown(await credit(r), r, "missing_field");
  });

  it("is Unknown when the amount is missing", async () => {
    const { r } = rail(ok({ status: "completed", result: { ref: "R" } }));
    expectUnknown(await credit(r), r, "missing_field");
  });

  for (const bad of [1234.5, "1234.505", "1,234.50", "1.2345e3", "-1234.50", " 1234.50", "USD 1234.50", ""]) {
    it(`is Unknown for the amount ${JSON.stringify(bad)}`, async () => {
      const { r } = rail(ok({ ...committedAnswer, amount: bad }));
      expectUnknown(await credit(r), r, "bad_amount");
    });
  }

  it("is Unknown when the rail committed another amount (ADR-0023)", async () => {
    const { r } = rail(ok({ ...committedAnswer, amount: "1234.49" }));
    expectUnknown(await credit(r), r, "amount_mismatch");
  });

  it("accepts the amount with fewer decimals", async () => {
    const { r } = rail(ok({ ...committedAnswer, amount: "1234.5" }));
    expect((await credit(r)).tag).toBe("Committed");
  });

  for (const status of [500, 502, 503, 504]) {
    it(`is Unknown on HTTP ${status}, whatever the body says`, async () => {
      const { r } = rail(ok({ status: "failed", error: "x" }, status));
      expectUnknown(await credit(r), r, "server_error");
    });
  }

  it("is Unknown on a duplicate-key rejection (409)", async () => {
    const { r } = rail(ok({ status: "failed", error: "duplicate" }, 409));
    expectUnknown(await credit(r), r, "duplicate_key");
  });

  it("is Unknown on invalid JSON", async () => {
    const { r } = rail(() => ({ status: 200, body: "<html>gateway</html>" }));
    expectUnknown(await credit(r), r, "invalid_json");
  });

  it("is Unknown on a network error", async () => {
    const { r } = rail(() => {
      throw new TypeError("fetch failed");
    });
    expectUnknown(await credit(r), r, "network");
  });

  it("is Unknown on a timeout (the adapter's `timeout`, 50ms here)", async () => {
    const hangs: Fetch = (_url, init) =>
      new Promise((_, reject) => init.signal.addEventListener("abort", () => reject(new Error("aborted"))));
    const timed = new HttpRail("pkg::Bank", spec, { baseUrl: "https://rail.test", fetch: hangs, reports: noReports });
    expectUnknown(await credit(timed), timed, "timeout");
  });

  it("does not read a mapped state that is not a string", async () => {
    const { r } = rail(ok({ status: 1 }));
    expectUnknown(await credit(r), r, "missing_field");
  });

  it("does not follow inherited properties", async () => {
    const { r } = rail(ok({ status: "constructor" }));
    expectUnknown(await credit(r), r, "unmapped_state");
  });
});

describe("HttpRail status", () => {
  it("asks lookup under the key, without a body", async () => {
    const { r, sent } = rail(ok({ status: "pending" }));
    const first = await credit(r);
    const p = first.value as HoldProbe;
    const { r: r2, sent: sent2 } = rail(ok(committedAnswer));
    const out = await r2.status(p);
    expect(sent).toHaveLength(1);
    expect(sent2[0]!.url).toBe("https://rail.test/v1/responses/key%2F1");
    expect(sent2[0]!.method).toBe("GET");
    expect(sent2[0]!.body).toBeUndefined();
    expect(sent2[0]!.headers["content-type"]).toBeUndefined();
    expect(out.tag).toBe("Committed");
    expect((out.value as Receipt).holdId).toBe("h1");
  });

  it("treats a lookup 404 as Unknown: not found is final only later (A4)", async () => {
    const { r } = rail(ok({ status: "pending" }));
    const p = (await credit(r)).value as HoldProbe;
    const { r: r2 } = rail(ok({ status: "failed", error: "x" }, 404));
    const out = (await r2.status(p)) as HoldOutcome;
    expectUnknown(out, r2, "not_found");
    // Marked, for the runtime's "never received" evidence (ADR-0044 decision 8); still Unknown.
    expect(out).toMatchObject({ tag: "Unknown", notFound: true });
  });

  it("marks a commit for another amount, for the reconciliation exception (ADR-0047)", async () => {
    const { r } = rail(ok({ ...committedAnswer, amount: "1.00" }));
    const out = (await credit(r)) as HoldOutcome;
    expect(out).toMatchObject({ tag: "Unknown", amountMismatch: true });
  });

  it("checks the amount on lookup too", async () => {
    const { r } = rail(ok({ status: "pending" }));
    const p = (await credit(r)).value as HoldProbe;
    const { r: r2 } = rail(ok({ ...committedAnswer, amount: "1.00" }));
    expectUnknown((await r2.status(p)) as HoldOutcome, r2, "amount_mismatch");
  });

  it("refuses a probe of another binding", async () => {
    const { r } = rail(ok({ status: "pending" }));
    const p = (await credit(r)).value as HoldProbe;
    const other = new HttpRail("pkg::Other", spec, { baseUrl: "https://x", reports: noReports });
    await expect(other.status(p)).rejects.toThrow("asked");
  });
});

// ADR-0038: a lookup answer about another request settles nothing.
describe("HttpRail answers about another request", () => {
  const credit0 = spec.ops["credit"]!;
  const keyed: RailSpec = {
    ...spec,
    ops: { credit: { ...credit0, response: { ...credit0.response, key: ["clientCorrelationId"] } } },
  };
  const keyedRail = (answer: () => { status: number; body: string }) => {
    const fetch: Fetch = async () => {
      const a = answer();
      return { status: a.status, text: async () => a.body };
    };
    return new HttpRail("pkg::Bank", keyed, { baseUrl: "https://rail.test", fetch, reports: noReports });
  };
  const pendingProbe = async (r: HttpRail) => (await credit(r)).value as HoldProbe;

  it("commits when the echoed key is the request's", async () => {
    const r = keyedRail(ok({ ...committedAnswer, clientCorrelationId: "key/1" }));
    expect((await credit(r)).tag).toBe("Committed");
  });

  for (const body of [
    { ...committedAnswer, clientCorrelationId: "key/2" },
    { status: "failed", error: "x", result: { ref: "R-9" }, clientCorrelationId: "key/2" },
  ]) {
    it(`is Unknown, not ${body.status === "failed" ? "Aborted" : "Committed"}, when the lookup echoes another key`, async () => {
      const p = await pendingProbe(keyedRail(ok({ status: "pending", clientCorrelationId: "key/1" })));
      const r = keyedRail(ok(body));
      expectUnknown((await r.status(p)) as HoldOutcome, r, "key_mismatch");
    });
  }

  it("is Unknown when a mapped key echo is missing", async () => {
    const p = await pendingProbe(keyedRail(ok({ status: "pending", clientCorrelationId: "key/1" })));
    const r = keyedRail(ok(committedAnswer));
    expectUnknown((await r.status(p)) as HoldOutcome, r, "missing_field");
  });

  it("keeps the reference an Unknown answer gave", async () => {
    const { r } = rail(ok({ status: "pending", result: { ref: "R-1" } }));
    const p = await pendingProbe(r);
    expect(p.reference).toBe("R-1");
    const { r: none } = rail(ok({ status: "pending" }));
    expect((await pendingProbe(none)).reference).toBeUndefined();
  });

  it("commits on lookup when the reference is the one it gave before", async () => {
    const { r } = rail(ok({ status: "pending", result: { ref: "R-1" } }));
    const p = await pendingProbe(r);
    const { r: r2 } = rail(ok({ ...committedAnswer, result: { ref: "R-1" } }));
    const out = await r2.status(p);
    expect(out.tag).toBe("Committed");
    expect((out.value as Receipt).reference).toBe("R-1");
  });

  for (const body of [
    { ...committedAnswer, result: { ref: "R-2" } },
    { status: "failed", error: "x", result: { ref: "R-2" } },
  ]) {
    it(`is Unknown, not ${body.status === "failed" ? "Aborted" : "Committed"}, when the lookup's reference changed`, async () => {
      const { r } = rail(ok({ status: "pending", result: { ref: "R-1" } }));
      const p = await pendingProbe(r);
      const { r: r2 } = rail(ok(body));
      const out = (await r2.status(p)) as HoldOutcome;
      expectUnknown(out, r2, "reference_mismatch");
      // The probe keeps the first reference, not the other request's.
      expect((out.value as HoldProbe).reference).toBe("R-1");
    });
  }

  it("still aborts on a 4xx only through a mapped Aborted state", async () => {
    const { r } = rail(ok({ status: "rejected", error: "x" }, 400));
    expectUnknown(await credit(r), r, "unmapped_state");
  });
});

// ADR-0039: never resend. After a transport-level Unknown, exactly one lookup under the same key,
// through the adapter's own `lookup`, under `replay` and `reject` alike.
describe("HttpRail recovery: one lookup, never a second POST", () => {
  const base = spec.ops["credit"]!;
  const protocols: readonly (readonly [string, RailSpec])[] = [
    // Mojaloop-like: the key travels in the body, the lookup is `/transfers/{key}`.
    [
      "replay",
      {
        ...spec,
        idempotency: "replay",
        ops: { credit: { ...base, lookup: { method: "GET", path: "/transfers/{key}" } } },
      },
    ],
    // GSMA-like: the key travels in a header, the lookup is `/responses/{key}`.
    ["reject", { ...spec, idempotency: "reject" }],
  ];
  type Reply = { status: number; body: unknown } | "timeout" | "network";

  function run(s: RailSpec, post: Reply, lookup: Reply) {
    const sent: { method: string; path: string }[] = [];
    const answer = (r: Reply, init: { signal: AbortSignal }) => {
      if (r === "network") {
        return Promise.reject(new TypeError("fetch failed"));
      }
      if (r === "timeout") {
        return new Promise<never>((_, reject) => init.signal.addEventListener("abort", () => reject(new Error("aborted"))));
      }
      return Promise.resolve({ status: r.status, text: async () => JSON.stringify(r.body) });
    };
    const fetch: Fetch = (url, init) => {
      sent.push({ method: init.method, path: new URL(url).pathname });
      return answer(init.method === "POST" ? post : lookup, init);
    };
    const r = new HttpRail("pkg::Bank", s, { baseUrl: "https://rail.test", fetch, reports: noReports });
    const posts = () => sent.filter((x) => x.method === "POST").length;
    const lookups = () => sent.filter((x) => x.method === "GET");
    return { r, posts, lookups };
  }

  for (const [name, s] of protocols) {
    const lookupPath = s.ops["credit"]!.lookup.path.replace("{key}", "key%2F1");

    describe(name, () => {
      for (const failure of ["timeout", "network", { status: 503, body: { status: "completed" } }] as const) {
        const what = typeof failure === "string" ? failure : "a 503";
        it(`after ${what}, one lookup that commits`, async () => {
          const { r, posts, lookups } = run(s, failure, { status: 200, body: committedAnswer });
          const out = await credit(r);
          expect(out.tag).toBe("Committed");
          expect(posts()).toBe(1);
          expect(lookups()).toEqual([{ method: "GET", path: lookupPath }]);
        });
      }

      it("after a timeout, one lookup that aborts", async () => {
        const { r, posts, lookups } = run(s, "timeout", { status: 200, body: { status: "failed", error: "declined" } });
        const out = await credit(r);
        expect(out.tag).toBe("Aborted");
        expect((out.value as Abort).reason).toBe("declined");
        expect(posts()).toBe(1);
        expect(lookups()).toHaveLength(1);
      });

      it("after a network error, a pending lookup is Unknown, with no loop", async () => {
        const { r, posts, lookups } = run(s, "network", { status: 200, body: { status: "pending", result: { ref: "R-7" } } });
        const out = await credit(r);
        expectUnknown(out, r, "unknown_state");
        expect((out.value as HoldProbe).reference).toBe("R-7");
        expect(posts()).toBe(1);
        expect(lookups()).toHaveLength(1);
      });

      it("when the lookup fails too, Unknown: never a second lookup or POST", async () => {
        const { r, posts, lookups } = run(s, "timeout", "timeout");
        expectUnknown(await credit(r), r, "timeout");
        expect(posts()).toBe(1);
        expect(lookups()).toHaveLength(1);
      });

      it("a lookup 404 is Unknown: not found is final only later (A4)", async () => {
        const { r, posts, lookups } = run(s, { status: 502, body: {} }, { status: 404, body: {} });
        expectUnknown(await credit(r), r, "not_found");
        expect(posts()).toBe(1);
        expect(lookups()).toHaveLength(1);
      });

      it("a lookup answer about another key is Unknown", async () => {
        const keyed: RailSpec = {
          ...s,
          ops: { credit: { ...s.ops["credit"]!, response: { ...base.response, key: ["clientCorrelationId"] } } },
        };
        const { r, posts, lookups } = run(keyed, "timeout", {
          status: 200,
          body: { ...committedAnswer, clientCorrelationId: "key/2" },
        });
        expectUnknown(await credit(r), r, "key_mismatch");
        expect(posts()).toBe(1);
        expect(lookups()).toHaveLength(1);
      });

      it("a 409 duplicate-key answer is Unknown, with no lookup", async () => {
        const { r, posts, lookups } = run(s, { status: 409, body: { status: "failed" } }, { status: 200, body: committedAnswer });
        expectUnknown(await credit(r), r, "duplicate_key");
        expect(posts()).toBe(1);
        expect(lookups()).toHaveLength(0);
      });

      it("an answer the rail did read needs no lookup", async () => {
        const { r, posts, lookups } = run(s, { status: 200, body: { status: "pending" } }, { status: 200, body: committedAnswer });
        expectUnknown(await credit(r), r, "unknown_state");
        expect(posts()).toBe(1);
        expect(lookups()).toHaveLength(0);
      });

      it("a 4xx aborts only through a mapped state, with no lookup", async () => {
        const { r, posts, lookups } = run(s, { status: 400, body: { status: "failed", error: "bad_msisdn" } }, { status: 200, body: committedAnswer });
        expect((await credit(r)).tag).toBe("Aborted");
        expect(posts()).toBe(1);
        expect(lookups()).toHaveLength(0);
      });
    });
  }
});
