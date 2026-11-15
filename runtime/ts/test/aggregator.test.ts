// `Aggregator_Generic` (ADR-0045) through its generated client and `HttpRail`, against a mocked
// aggregator. Every test asserts one POST per key.
import { describe, expect, it } from "vitest";

import { Amount, HoldProbe, idemKey, InMemoryLedger, ManualClock, msisdn, Receipt } from "../src/index.js";
import type { Collection, Hold, HoldOutcome } from "../src/index.js";
import { issueHoldProbe } from "../src/internal.js";
import { BINDING, FakeAggregator } from "./aggregator.js";

const xaf = (n: bigint) => Amount.of(n, "XAF");

async function setup(timeoutMs?: number) {
  const clock = new ManualClock(0);
  const ledger = new InMemoryLedger(clock);
  const w = ledger.openWallet("w", [xaf(10_000n)]);
  const fake = new FakeAggregator();
  const client = fake.client(timeoutMs);
  const hold = async (): Promise<Hold> => {
    const r = await ledger.reserve(w, xaf(3_000n), { expiresAt: 60_000 });
    if (r.tag !== "Ok") throw new Error("no hold");
    return r.value;
  };
  const collection = async (): Promise<Collection> => ledger.expect(BINDING, xaf(2_000n), { expiresAt: 60_000 });
  return { fake, client, hold, collection };
}

/** An answer with `state` from the aggregator, about the request it was given. */
const answer = (state: string, extra: Record<string, unknown> = {}) => (r: { id: string; amount: string; currency: string }) => ({
  status: 200,
  body: { id: r.id, status: state, providerReference: `pr-${r.id}`, amount: r.amount, currency: r.currency, ...extra },
});

const to = msisdn("+237670000030");

describe("Aggregator_Generic over mocked HTTP", () => {
  for (const op of ["payout", "charge"] as const) {
    describe(op, () => {
      const call = async (s: Awaited<ReturnType<typeof setup>>, key: string): Promise<{ out: HoldOutcome; held: Hold | Collection }> => {
        const held = op === "payout" ? await s.hold() : await s.collection();
        const out =
          op === "payout"
            ? await s.client.payout(held as Hold, to, idemKey(key))
            : await s.client.charge(held as Collection, to, idemKey(key));
        return { out, held };
      };

      // ADR-0045 decision 3: every state the adapter maps, and the wildcard.
      for (const [state, tag] of [
        ["COMPLETED", "Committed"],
        ["FAILED", "Aborted"],
        ["ACCEPTED", "Unknown"],
        ["SUBMITTED", "Unknown"],
        ["ENQUEUED", "Unknown"],
        ["REVERSED_SOMEHOW", "Unknown"],
      ] as const) {
        it(`maps ${state} to ${tag}`, async () => {
          const s = await setup();
          s.fake.onPost = (r) => answer(state, state === "FAILED" ? { failureReason: "INSUFFICIENT_BALANCE" } : {})(r);
          const { out, held } = await call(s, `k-${state}`);
          expect(out.tag).toBe(tag);
          if (out.tag === "Committed") {
            expect(out.value).toBeInstanceOf(Receipt);
            expect((out.value as Receipt).amount.equals(held.amount)).toBe(true);
          }
          if (out.tag === "Aborted") {
            expect(out.value.reason).toBe("INSUFFICIENT_BALANCE");
          }
          // A mapped answer was read: no lookup follows (ADR-0039).
          expect(s.fake.lookups).toEqual([]);
          expect(s.fake.posts).toEqual([`k-${state}`]);
          s.fake.onePostPerKey();
        });
      }

      it("is Unknown when the committed amount is not the hold's (ADR-0023)", async () => {
        const s = await setup();
        s.fake.onPost = (r) => answer("COMPLETED", { amount: "2999" })(r);
        const { out } = await call(s, "k-amount");
        expect(out.tag).toBe("Unknown");
        expect(s.fake.posts).toEqual(["k-amount"]);
        s.fake.onePostPerKey();
      });

      it("is Unknown when a lookup answers about another key (ADR-0038)", async () => {
        const s = await setup();
        s.fake.onPost = (r) => answer("ACCEPTED")(r);
        const { out } = await call(s, "k-mine");
        expect(out.tag).toBe("Unknown");
        // The lookup's answer names another request.
        s.fake.onLookup = (key) => ({ status: 200, body: { id: `${key}-other`, status: "COMPLETED", providerReference: "x", amount: op === "payout" ? "3000" : "2000", currency: "XAF" } });
        const again = await s.client.status(out.value as HoldProbe);
        expect(again.tag).toBe("Unknown");
        expect(s.fake.lookups).toEqual(["k-mine"]);
        expect(s.fake.posts).toEqual(["k-mine"]);
        s.fake.onePostPerKey();
      });

      it("reads a duplicate key (409) as Unknown, with no lookup (ADR-0045 decision 5)", async () => {
        const s = await setup();
        s.fake.onPost = () => ({ status: 409, body: { error: "DUPLICATE_ID" } });
        const { out } = await call(s, "k-dup");
        expect(out.tag).toBe("Unknown");
        expect(s.fake.lookups).toEqual([]);
        expect(s.fake.posts).toEqual(["k-dup"]);
        s.fake.onePostPerKey();
      });

      it("follows a timeout with exactly one lookup, and never resends (ADR-0039)", async () => {
        const s = await setup(20);
        // The aggregator executes the request but never answers in time.
        s.fake.onPost = (r) => {
          void s.fake.execute(r);
          return "hang";
        };
        const { out, held } = await call(s, "k-slow");
        expect(out.tag).toBe("Committed");
        expect((out.value as Receipt).amount.equals(held.amount)).toBe(true);
        expect(s.fake.lookups).toEqual(["k-slow"]);
        expect(s.fake.posts).toEqual(["k-slow"]);
        s.fake.onePostPerKey();
      });

      it("follows a timeout with one lookup only, even when that lookup times out too", async () => {
        const s = await setup(20);
        s.fake.onPost = () => "hang";
        s.fake.onLookup = () => "hang";
        const { out } = await call(s, "k-slower");
        expect(out.tag).toBe("Unknown");
        expect(s.fake.lookups).toEqual(["k-slower"]);
        expect(s.fake.posts).toEqual(["k-slower"]);
        s.fake.onePostPerKey();
      });

      for (const [what, a] of [
        ["a 5xx", { status: 502, body: {} }],
        ["invalid JSON", { status: 200, raw: "{ not json" }],
        ["a missing field", { status: 200, body: { id: "k-x", providerReference: "p" } }],
      ] as const) {
        it(`reads ${what} as Unknown, never Aborted`, async () => {
          const s = await setup();
          s.fake.onPost = () => a;
          const { out } = await call(s, "k-x");
          expect(out.tag).toBe("Unknown");
          // A 5xx may not have been read: one lookup (404 here, still Unknown). An answer the
          // aggregator did read is not followed by one.
          expect(s.fake.lookups).toEqual(what === "a 5xx" ? ["k-x"] : []);
          expect(s.fake.posts).toEqual(["k-x"]);
          s.fake.onePostPerKey();
        });
      }

      it("asks the declared lookup under the key for p.status()", async () => {
        const s = await setup();
        s.fake.onPost = (r) => answer("SUBMITTED")(r);
        const { out, held } = await call(s, "k/odd key");
        expect(out.tag).toBe("Unknown");
        const probe = out.value as HoldProbe;
        expect(probe).toBeInstanceOf(HoldProbe);
        // The request completes; the lookup finds it at `/<op>s/{key}`, the key URL-encoded.
        const stored = s.fake.requests.get("k/odd key") ?? { kind: op === "payout" ? "payouts" : "charges", id: "k/odd key", amount: held.amount.minor.toString(), currency: "XAF", state: "SUBMITTED" };
        await s.fake.execute(stored as never);
        const later = await s.client.status(issueHoldProbe(held.id, BINDING, "k/odd key", op, held.amount, probe.reference));
        expect(later.tag).toBe("Committed");
        expect(s.fake.lookups).toEqual(["k/odd key"]);
        expect(s.fake.posts).toEqual(["k/odd key"]);
        s.fake.onePostPerKey();
      });
    });
  }
});
