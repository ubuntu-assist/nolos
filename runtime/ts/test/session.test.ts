// Sessions (ADR-0052 S7): the generated `PayMerchant` of `examples/merchant_pay.nolos`, played
// over a scripted `UssdGateway` with `rt.session`, its body an invocation on an in-memory
// durable store. A wrong PIN or an unknown merchant moves nothing; a body that outlives its step
// ends the USSD session but runs on, and its last screen goes by SMS.
import { afterEach, describe, expect, it, vi } from "vitest";

import * as merchantPay from "../../../tests/codegen/ts/out/examples/merchant_pay.js";
import * as shopHours from "../../../tests/codegen/ts/out/sessions/sessions.js";
import {
  Amount,
  createRuntime,
  InMemoryDefers,
  InMemoryDirectory,
  InMemoryDurable,
  InMemoryLedger,
  Journal,
  ManualClock,
  msisdn,
  parseInput,
  Pin,
  runSession,
  SessionNeedsDurableStore,
} from "../src/index.js";
import type { Collection, Hold, HoldProbe, SegmentTable, SessionSpec, UssdGateway } from "../src/index.js";
import { issueReceipt } from "../src/internal.js";

const xaf = (n: bigint) => Amount.of(n, "XAF");
const CUSTOMER = { msisdn: msisdn("+237670000004"), wallet: { kind: "wallet" as const, id: "customer" } };
const FINALITY = { notFoundFinalAfterMs: 30_000, idempotencyRetentionMs: 86_400_000 };

/** A gateway that answers from a script and records what it showed. */
class Script implements UssdGateway {
  readonly shown: string[] = [];
  ended?: string | null;
  constructor(private readonly answers: string[]) {}
  ask(screen: string): Promise<string | undefined> {
    this.shown.push(screen);
    return Promise.resolve(this.answers.shift());
  }
  end(screen?: string): Promise<void> {
    this.ended = screen ?? null;
    return Promise.resolve();
  }
}

/** A runtime for `merchant_pay`, its MNO committing each debit, after `wait` when given. */
function setup(wait?: Promise<void>) {
  const clock = new ManualClock(1_000);
  const ledger = new InMemoryLedger(clock);
  const journal = new Journal(clock);
  const shop = ledger.openWallet("shop", [xaf(0n)]);
  const fees = ledger.openAccount("fees", "XAF");
  const sent: string[] = [];
  const posts: string[] = [];
  const binding = "merchant_pay::MTN_MoMo";
  const rails = {
    [binding]: {
      finality: FINALITY,
      status: (p: HoldProbe) => Promise.resolve({ tag: "Unknown", value: p }),
      async debit(hold: Hold | Collection, _payer: unknown, key: string) {
        posts.push(key);
        await wait;
        await ledger.recordDeposit(binding, `ref-${key}`, hold.amount, key);
        return { tag: "Committed", value: issueReceipt(hold.id, `ref-${key}`, hold.amount) };
      },
    },
  };
  const rt = createRuntime({
    ledger,
    journal,
    rails: rails as never,
    defers: new InMemoryDefers(clock),
    clock,
    notify: {
      sms: async (_to, text, id) => {
        sent.push(`${id ?? "?"}|${text}`);
      },
    },
    accounts: { "merchant_pay::fees": fees },
    directory: new InMemoryDirectory(
      { M1: { msisdn: msisdn("+237670000005"), wallet: shop, name: "Shop" } },
      { [CUSTOMER.msisdn]: "1234" },
    ),
    sessions: merchantPay.sessions as Record<string, SessionSpec<never>>,
    segments: merchantPay.segments as SegmentTable<never>,
    durable: new InMemoryDurable(ledger, journal),
  });
  return { rt, ledger, shop, fees, sent, posts };
}

describe("rt.session", () => {
  afterEach(() => {
    vi.useRealTimers();
  });

  it("shows each screen, verifies the PIN and pays", async () => {
    const { rt, ledger, shop, sent, posts } = setup();
    const gw = new Script(["M1", "5000", "1234"]);
    const end = await rt.session("merchant_pay::PayMerchant", gw, { sessionId: "s1", customer: CUSTOMER });
    expect(end).toEqual({ tag: "Done" });
    expect(gw.shown).toEqual(["Merchant code:", "Amount to pay merchant M1:", "Pay 5,000 XAF + 1% fee to M1? PIN:"]);
    expect(gw.ended).toBe("Request received. You will get an SMS.");
    expect(posts).toHaveLength(1);
    expect((await ledger.balance(shop, "XAF")).minor).toBe(5_000n);
    expect(sent.some((s) => s.endsWith("|Paid 5,000 XAF to Shop"))).toBe(true);
  });

  it("asks again after a bad answer, and ends when no answer comes", async () => {
    const { rt, posts } = setup();
    const gw = new Script(["M1", "five", "5000"]);
    const end = await rt.session("merchant_pay::PayMerchant", gw, { sessionId: "s2", customer: CUSTOMER });
    expect(end).toEqual({ tag: "NoAnswer", step: "confirm" });
    expect(gw.shown.filter((s) => s === "Amount to pay merchant M1:")).toHaveLength(2);
    expect(posts).toHaveLength(0);
  });

  it("moves nothing on a wrong PIN or an unknown merchant", async () => {
    for (const [answers, text] of [
      [["M1", "5000", "9999"], "|Wrong PIN, nothing was paid"],
      [["M9", "5000", "1234"], "|Unknown merchant M9"],
    ] as const) {
      const { rt, ledger, shop, sent, posts } = setup();
      const end = await rt.session("merchant_pay::PayMerchant", new Script([...answers]), { sessionId: "s3", customer: CUSTOMER });
      expect(end).toEqual({ tag: "Done" });
      expect(posts).toHaveLength(0);
      expect((await ledger.balance(shop, "XAF")).minor).toBe(0n);
      expect(sent.some((s) => s.endsWith(text))).toBe(true);
    }
  });

  it("ends the USSD session when the body outlives its step, and still settles the payment", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    let release!: () => void;
    const slow = new Promise<void>((r) => {
      release = r;
    });
    const { rt, ledger, shop, sent, posts } = setup(slow);
    const gw = new Script(["M1", "5000", "1234"]);
    const session = rt.session("merchant_pay::PayMerchant", gw, { sessionId: "s4", customer: CUSTOMER });
    // The debit is sent, and the MNO is slow: the step's 4 s pass first.
    await vi.waitFor(() => expect(posts).toHaveLength(1));
    await vi.advanceTimersByTimeAsync(4_001);
    expect(gw.ended).toBeNull();
    release();
    const end = await session;
    expect(end.tag).toBe("TimedOut");
    expect((await ledger.balance(shop, "XAF")).minor).toBe(5_000n);
    expect(sent.filter((s) => s === "ussd:s4:execute:screen|Request received. You will get an SMS.")).toHaveLength(1);
  });
});

describe("a session's store (ADR-0052)", () => {
  it("is refused at construction when a step body moves money and there is no durable store", () => {
    const clock = new ManualClock(1_000);
    const make = () =>
      createRuntime({
        ledger: new InMemoryLedger(clock),
        journal: new Journal(clock),
        rails: {} as never,
        defers: new InMemoryDefers(clock),
        clock,
        sessions: merchantPay.sessions as Record<string, SessionSpec<never>>,
        segments: merchantPay.segments as SegmentTable<never>,
      });
    expect(make).toThrow(SessionNeedsDurableStore);
    expect(make).toThrow(/session `merchant_pay::PayMerchant`: step `execute` moves money/);
    // Called directly, the session runner refuses it too.
    const rt = createRuntime({ ledger: new InMemoryLedger(clock), journal: new Journal(clock), rails: {} as never, defers: new InMemoryDefers(clock), clock });
    const spec = merchantPay.sessions["merchant_pay::PayMerchant"] as SessionSpec<never>;
    return expect(
      runSession(rt as never, spec, new Script(["M1"]), { sessionId: "s", customer: CUSTOMER, name: "merchant_pay::PayMerchant" }),
    ).rejects.toThrow(/step `execute` moves money/);
  });

  it("plays a session that moves no money without one, its late screen through the notifier", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const clock = new ManualClock(1_000);
    const sent: string[] = [];
    let release!: () => void;
    const slow = new Promise<void>((r) => {
      release = r;
    });
    const rt = createRuntime({
      ledger: new InMemoryLedger(clock),
      journal: new Journal(clock),
      rails: {} as never,
      defers: new InMemoryDefers(clock),
      clock,
      notify: {
        sms: async (_to, text, id) => {
          // The body's own SMS is slow: the step's 4 s pass first.
          if (text.startsWith("Shop M1 is open")) await slow;
          sent.push(`${id ?? "?"}|${text}`);
        },
      },
      sessions: shopHours.sessions as Record<string, SessionSpec<never>>,
      segments: shopHours.segments as SegmentTable<never>,
    });
    // In time: the last screen is shown.
    release();
    const fast = new Script(["M1"]);
    expect(await rt.session("sessions::ShopHours", fast, { sessionId: "h1", customer: CUSTOMER })).toEqual({ tag: "Done" });
    expect(fast.ended).toBe("We sent you the hours by SMS.");
    // Late: the session ends, and the screen goes by SMS with the session's id.
    let hold!: () => void;
    const late = new Promise<void>((r) => {
      hold = r;
    });
    const rt2 = createRuntime({
      ledger: new InMemoryLedger(clock),
      journal: new Journal(clock),
      rails: {} as never,
      defers: new InMemoryDefers(clock),
      clock,
      notify: {
        sms: async (_to, text, id) => {
          if (text.startsWith("Shop M1 is open")) await late;
          sent.push(`${id ?? "?"}|${text}`);
        },
      },
      sessions: shopHours.sessions as Record<string, SessionSpec<never>>,
      segments: shopHours.segments as SegmentTable<never>,
    });
    const gw = new Script(["M1"]);
    const session = rt2.session("sessions::ShopHours", gw, { sessionId: "h2", customer: CUSTOMER });
    await vi.advanceTimersByTimeAsync(4_001);
    expect(gw.ended).toBeNull();
    hold();
    expect((await session).tag).toBe("TimedOut");
    expect(sent.filter((x) => x === "ussd:h2:tell:screen|We sent you the hours by SMS.")).toHaveLength(1);
  });
});

describe("parseInput", () => {
  it("reads each input type from the subscriber's text", () => {
    expect(parseInput({ type: "MerchantCode" }, " M1 ")).toBe("M1");
    expect(parseInput({ type: "Amount", currency: "USD", scale: 2 }, "12.5")).toEqual(Amount.of(1250n, "USD", 2));
    expect(parseInput({ type: "Amount", currency: "XAF", scale: 0 }, "12.5")).toBeUndefined();
    expect(parseInput({ type: "Pin" }, "12")).toBeUndefined();
    expect(parseInput({ type: "Pin" }, "1234")).toBeInstanceOf(Pin);
    expect(parseInput({ type: "Int" }, "-7")).toBe(-7n);
  });
});
