// P1.3 callbacks (ADR-0062 D8–D15, ADR-0068) on every storage. For each scheme (`hmac_sha256`,
// `jws` with RS256 and ES256, `mtls`, `url_token`): a valid callback is recorded and wakes its key's row; a
// tampered, replayed, expired or unknown-key one changes nothing. A callback before the request's
// answer makes the row due at once when it is scheduled (D15). Acting does nothing but lookups:
// a deposit only after a lookup confirms it, a contradiction only through the lookup's report.
// A crash at every point of handling leaves one recorded event, one deposit and one woken row.
import { createHash, generateKeyPairSync, KeyObject, sign } from "node:crypto";

import { describe, expect, it } from "vitest";

import { Amount, callbackHandler, DeferScheduler, hmacSign, HttpRail, ledgerReports, ManualClock, RAIL_CONTRADICTION, urlToken } from "../src/index.js";
import type { CallbackAuthSpec, CallbackRequest, Collection, DeferStore, Fetch, Hold, Ledger, Pager, RailClient, RailSpec } from "../src/index.js";
import { issueAbort } from "../src/internal.js";
import type { MakeStorage, Storage } from "./durable.js";

const BINDING = "pay::Cb";
const START = 1_000_000;
const SECRET = "test-secret";
const xaf = (n: bigint) => Amount.of(n, "XAF");

class Crash extends Error {}

const callback = { key: { path: ["id"] }, status: ["status"], reference: ["ref"], amount: ["amount"] } as const;
const op = (custody: "outbound" | "internal", path: string) => ({
  custody,
  keyIndex: 2,
  http: { method: "POST" as const, path: `/${path}/{key}` },
  lookup: { method: "GET" as const, path: `/${path}/{key}` },
  request: { t: "object" as const, members: [] },
  response: { status: ["status"], reference: ["ref"], amount: ["amount"], captures: {} },
  mapState: { done: "Committed" as const, failed: "Aborted" as const, pending: "Unknown" as const },
  callback,
});

/** An adapter with callbacks under `auth`: a payout and a collection. */
export function cbSpec(auth: CallbackAuthSpec): RailSpec {
  return {
    adapter: "Cb",
    idempotency: "reject",
    notFoundFinalAfterMs: 60_000,
    idempotencyRetentionMs: 86_400_000,
    callbackAuth: auth,
    // A `url_token` URL goes with each request (ADR-0071 decision 1).
    callbackUrl: auth.scheme === "url_token" ? { mode: "header", header: "X-Callback-Url" } : { mode: "registered" },
    ops: { pay: op("outbound", "pay"), take: op("internal", "take") },
  };
}

const rsa = generateKeyPairSync("rsa", { modulusLength: 2048 });
const ec = generateKeyPairSync("ec", { namedCurve: "P-256" });
/** Another binding's signing keys: valid, but never given to this one (ADR-0069). */
const rsaOther = generateKeyPairSync("rsa", { modulusLength: 2048 });
const ecOther = generateKeyPairSync("ec", { namedCurve: "P-256" });

/** The forgeries of `forged_callback` that a signature check refuses (ADR-0069). */
export type Forgery = "wrong_signature" | "wrong_key" | "other_binding";
export const FORGERIES: readonly Forgery[] = ["wrong_signature", "wrong_key", "other_binding"];

/** A signature string with a character changed well inside it: a base64url string's last
 * character may hold only padding bits, which a decoder ignores. */
export const corrupt = (sig: string): string => {
  const i = sig.length - 8;
  return sig.slice(0, i) + (sig[i] === "A" ? "B" : "A") + sig.slice(i + 1);
};

/** One scheme, how to sign for it, and what `connect()` gets. */
interface Scheme {
  readonly name: string;
  readonly auth: CallbackAuthSpec;
  readonly creds: Record<string, unknown>;
  /** The headers of a callback with `body`, signed at `at` (ms); `wrong` signs with what the binding does not know. */
  sign(body: string, at: number, wrong?: boolean): Record<string, string>;
  /** Whether it signs a timestamp (D13). */
  readonly timed: boolean;
  /** The headers of a forged callback with `body`, at `at`. */
  forge(kind: Forgery, body: string, at: number): Record<string, string>;
  /** Why the binding refuses each forgery: the `callback_rejected` reason. */
  readonly refusal: Readonly<Record<Forgery, string>>;
  /** Whether it authenticates the body (not `mtls` or `url_token`): a tampered body is refused. */
  readonly bodySigned: boolean;
  /** The path of a callback with `body`: `url_token` puts its token there (ADR-0071). */
  path?(body: string, how: "good" | "wrong" | Forgery): string;
}

/** The binding's callback path. */
const BASE_PATH = `/nolos/callbacks/${encodeURIComponent(BINDING)}`;

/** The path of a callback with `body` under `scheme`. */
export function pathOf(scheme: Scheme, body: string, how: "good" | "wrong" | Forgery = "good"): string {
  return scheme.path?.(body, how) ?? BASE_PATH;
}

/** The key a test body names, or "" for one that names none. */
const keyIn = (body: string): string => {
  try {
    const id = (JSON.parse(body) as { id?: unknown }).id;
    return typeof id === "string" ? id : "";
  } catch {
    return "";
  }
};

export function jwsHeader(alg: "RS256" | "ES256", key: KeyObject, kid: string, body: string, at: number): string {
  const p = Buffer.from(JSON.stringify({ alg, kid, iat: (at - (at % 1000)) / 1000 })).toString("base64url");
  const input = `${p}.${Buffer.from(body).toString("base64url")}`;
  const s = alg === "ES256" ? sign("sha256", Buffer.from(input), { key, dsaEncoding: "ieee-p1363" }) : sign("sha256", Buffer.from(input), key);
  return `${p}..${s.toString("base64url")}`;
}

export const SCHEMES: readonly Scheme[] = [
  {
    name: "hmac_sha256",
    auth: { scheme: "hmac_sha256", header: "X-Signature", timestamp: "X-Timestamp" },
    creds: { callbackSecret: SECRET },
    sign: (body, at, wrong) => {
      const s = hmacSign(wrong === true ? "not-the-secret" : SECRET, body, at);
      return { "x-signature": s.signature, "x-timestamp": s.timestamp };
    },
    timed: true,
    forge: (kind, body, at) => {
      const secret = kind === "wrong_key" ? "not-the-secret" : kind === "other_binding" ? "other-binding-secret" : SECRET;
      const s = hmacSign(secret, body, at);
      return { "x-signature": kind === "wrong_signature" ? corrupt(s.signature) : s.signature, "x-timestamp": s.timestamp };
    },
    refusal: { wrong_signature: "bad_signature", wrong_key: "bad_signature", other_binding: "bad_signature" },
    bodySigned: true,
  },
  {
    name: "jws (RS256)",
    auth: { scheme: "jws", header: "FSPIOP-Signature" },
    creds: { callbackKeys: { rail1: rsa.publicKey.export({ type: "spki", format: "pem" }).toString() } },
    sign: (body, at, wrong) => ({ "fspiop-signature": jwsHeader("RS256", rsa.privateKey, wrong === true ? "rail9" : "rail1", body, at) }),
    timed: true,
    forge: (kind, body, at) => ({
      "fspiop-signature":
        kind === "wrong_signature"
          ? corrupt(jwsHeader("RS256", rsa.privateKey, "rail1", body, at))
          : kind === "wrong_key"
            ? jwsHeader("RS256", rsa.privateKey, "rail9", body, at)
            : jwsHeader("RS256", rsaOther.privateKey, "other1", body, at),
    }),
    refusal: { wrong_signature: "bad_signature", wrong_key: "unknown_signing_key", other_binding: "unknown_signing_key" },
    bodySigned: true,
  },
  {
    name: "jws (ES256)",
    auth: { scheme: "jws", header: "FSPIOP-Signature" },
    creds: { callbackKeys: { rail2: ec.publicKey } },
    sign: (body, at, wrong) => ({ "fspiop-signature": jwsHeader("ES256", ec.privateKey, wrong === true ? "rail9" : "rail2", body, at) }),
    timed: true,
    forge: (kind, body, at) => ({
      "fspiop-signature":
        kind === "wrong_signature"
          ? corrupt(jwsHeader("ES256", ec.privateKey, "rail2", body, at))
          : kind === "wrong_key"
            ? jwsHeader("ES256", ec.privateKey, "rail9", body, at)
            : jwsHeader("ES256", ecOther.privateKey, "other2", body, at),
    }),
    refusal: { wrong_signature: "bad_signature", wrong_key: "unknown_signing_key", other_binding: "unknown_signing_key" },
    bodySigned: true,
  },
  {
    name: "mtls",
    auth: { scheme: "mtls", header: "X-Client-Verified" },
    creds: { callbackClients: ["CN=rail.example"] },
    sign: (_body, _at, wrong) => ({ "x-client-verified": wrong === true ? "CN=someone.else" : "CN=rail.example" }),
    timed: false,
    forge: (kind) => ({
      "x-client-verified": kind === "wrong_signature" ? "CN=rail.example.forged" : kind === "wrong_key" ? "CN=someone.else" : "CN=other.binding.example",
    }),
    refusal: { wrong_signature: "bad_signature", wrong_key: "bad_signature", other_binding: "bad_signature" },
    bodySigned: false,
  },
  {
    name: "url_token",
    auth: { scheme: "url_token" },
    creds: { callbackSecret: SECRET, callbackUrl: "https://host.example/nolos/callbacks/pay%3A%3ACb" },
    // Nothing in the headers: the token is in the path.
    sign: () => ({}),
    timed: false,
    forge: () => ({}),
    refusal: { wrong_signature: "bad_signature", wrong_key: "bad_signature", other_binding: "bad_signature" },
    bodySigned: false,
    path: (body, how) => {
      const key = keyIn(body);
      const token =
        how === "good"
          ? urlToken(SECRET, BINDING, key)
          : how === "wrong" || how === "wrong_key"
            ? urlToken("not-the-secret", BINDING, key)
            : how === "other_binding"
              ? urlToken(SECRET, "other::Binding", key)
              : corrupt(urlToken(SECRET, BINDING, key));
      return `${BASE_PATH}/${token}`;
    },
  },
];

/** The rail's lookups: what it says under each key, and how often it was asked. */
class FakeRail {
  readonly said = new Map<string, { status: string; ref: string; amount: string }>();
  readonly asked: string[] = [];
  /** Crashes the next lookup once. */
  crashNext = false;
  readonly fetch: Fetch = async (url) => {
    if (this.crashNext) {
      this.crashNext = false;
      throw new Crash("crashed during the lookup");
    }
    const key = decodeURIComponent(url.slice(url.lastIndexOf("/") + 1));
    this.asked.push(key);
    const a = this.said.get(key);
    return a === undefined ? { status: 404, text: async () => "{}" } : { status: 200, text: async () => JSON.stringify(a) };
  };
}

/** `store`, whose methods can crash once at a named point. */
function crashing(store: DeferStore, at: { point?: string | undefined }): DeferStore {
  return new Proxy(store, {
    get(target, prop) {
      const v = Reflect.get(target, prop, target) as unknown;
      if (typeof v !== "function") return v;
      return async (...a: unknown[]) => {
        if (prop === "recordCallback" && at.point === "record") {
          at.point = undefined;
          throw new Crash("crashed recording the callback");
        }
        if (prop === "unactedCallbacks" && at.point === "before_acting") {
          at.point = undefined;
          throw new Crash("crashed before acting");
        }
        const out = await (v as (...x: unknown[]) => Promise<unknown>).apply(target, a);
        if (prop === "markCallbackActed" && at.point === "acted") {
          at.point = undefined;
          throw new Crash("crashed after acting, before marking it acted");
        }
        return out;
      };
    },
  });
}

/** `ledger`, whose `recordDeposit` crashes once at `deposit`. */
function crashingDeposits(ledger: Ledger, at: { point?: string | undefined }): Ledger {
  return new Proxy(ledger, {
    get(target, prop) {
      if (prop === "recordDeposit" && at.point === "deposit") {
        return async () => {
          at.point = undefined;
          throw new Crash("crashed recording the deposit");
        };
      }
      const v = Reflect.get(target, prop, target) as unknown;
      return typeof v === "function" ? (v as (...a: unknown[]) => unknown).bind(target) : v;
    },
  });
}

export function callbackSuite(name: string, make: MakeStorage): void {
  async function setup(scheme: Scheme = SCHEMES[0] as Scheme) {
    const clock = new ManualClock(START);
    const { a, again } = await make(clock);
    const rail = new FakeRail();
    const sent: string[] = [];
    const pager: Pager = { page: async (id) => void sent.push(id) };
    const at: { point?: string | undefined } = {};
    const process = (s: Storage) => {
      const http = new HttpRail(BINDING, cbSpec(scheme.auth), {
        baseUrl: "http://rail.test",
        fetch: rail.fetch,
        reports: ledgerReports(s.ledger, s.journal, clock, pager),
        ...scheme.creds,
      });
      const client: RailClient = {
        // A crash at "lookup": the rail answered, and the process dies before using the answer.
        status: async (p) => {
          const out = await http.status(p);
          if (at.point === "lookup") {
            at.point = undefined;
            throw new Crash("crashed after the lookup");
          }
          return out;
        },
        callbacks: http.callbackReader(),
      };
      const rails = { [BINDING]: client };
      const handler = callbackHandler({ rails, store: crashing(s.defers, at), ledger: crashingDeposits(s.ledger, at), journal: s.journal, clock });
      // The process's scheduler: its pass acts on what a crashed process left (ADR-0068 5b).
      const scheduler = new DeferScheduler<never>({
        store: s.defers,
        segments: {} as never,
        runtime: () => ({ ledger: s.ledger, clock, callbacks: handler }) as never,
        workerId: "w",
      });
      return { handler, scheduler };
    };
    return { clock, a, again, rail, at, process, scheme, sent };
  }

  type T = Awaited<ReturnType<typeof setup>>;

  /** A payout of 3,000 XAF sent under `key`. */
  async function payout(t: T, key: string): Promise<Hold> {
    const w = await t.a.ledger.openWallet(`w-${key}`, [xaf(10_000n)]);
    const r = await t.a.ledger.reserve(w, xaf(3_000n), { expiresAt: START + 3_600_000 });
    if (r.tag !== "Ok") throw new Error("insufficient");
    await t.a.ledger.markPending(r.value, { binding: BINDING, key, requestHash: `h-${key}` });
    return r.value;
  }

  /** A collection of 3,000 XAF requested under `key`. */
  async function collection(t: T, key: string): Promise<Collection> {
    const c = await t.a.ledger.expect(BINDING, xaf(3_000n), { expiresAt: START + 3_600_000 });
    await t.a.ledger.markPending(c, { binding: BINDING, key, requestHash: `h-${key}` });
    return c;
  }

  /** A `defer reconcile` row on `key`, due in 30 s. */
  async function row(t: T, key: string, held: Hold | Collection, opName = "pay"): Promise<string> {
    const now = t.clock.now();
    return t.a.ledger.transaction((tx) =>
      t.a.defers.insert(tx, {
        deferId: "f$reconcile",
        probe: { binding: BINDING, key, holdId: held.id, op: opName, amount: held.amount.toJSON() },
        captured: [],
        everyMs: 30_000,
        nextRunAt: now + 30_000,
        untilAt: now + 600_000,
        now,
      }),
    );
  }

  /** A callback about `key`, signed by `t`'s scheme at the clock's time. */
  function cb(t: T, key: string, status = "done", wrong = false, at = t.clock.now()): CallbackRequest {
    const body = JSON.stringify({ id: key, status, ref: `ref-${key}`, amount: "3000" });
    return { method: "PUT", path: pathOf(t.scheme, body, wrong ? "wrong" : "good"), headers: t.scheme.sign(body, at, wrong), body };
  }

  const rejected = async (t: T) => (await t.a.kinds()).filter((k) => k === "callback_rejected").length;
  const events = async (t: T) => (await t.a.defers.unactedCallbacks()).length;

  describe(name, () => {
    for (const scheme of SCHEMES) {
      it(`${scheme.name}: valid, tampered, replayed, expired and unknown-key callbacks`, async () => {
        const t = await setup(scheme);
        const { handler } = t.process(t.a);
        const hold = await payout(t, "k1");
        const id = await row(t, "k1", hold);
        t.clock.advance(1_000);

        // Tampered: the body changed after signing.
        const good = cb(t, "k1");
        const tampered = { ...good, body: good.body.replace("3000", "3001") };
        const first = await handler.handle(BINDING, tampered);
        expect(first.status).toBe(scheme.bodySigned ? 401 : 200);
        await first.acted;
        if (!scheme.bodySigned) {
          // mTLS authenticates the client, and a URL token the URL, not the body: the event is
          // recorded and the row woken.
          // (Not counted among the unacted: the acting pass may already have run.)
          expect((await t.a.defers.get(id)).nextRunAt).toBe(START + 1_000);
        } else {
          expect(await events(t)).toBe(0);
          expect((await t.a.defers.get(id)).nextRunAt).toBe(START + 30_000);
        }

        // Unknown signing key: a wrong HMAC secret, a `kid` we do not have, a client we do not trust.
        const before = await rejected(t);
        expect((await handler.handle(BINDING, cb(t, "k1", "done", true))).status).toBe(401);
        expect(await rejected(t)).toBe(before + 1);

        // Missing auth.
        const bare = { ...good, headers: {}, path: BASE_PATH };
        expect((await handler.handle(BINDING, bare)).status).toBe(401);

        // Valid: recorded, the row is due now.
        const a1 = await handler.handle(BINDING, good);
        expect(a1.status).toBe(200);
        await a1.acted;
        expect((await t.a.defers.get(id)).nextRunAt).toBe(START + 1_000);

        // Replayed: the same callback again answers 200 and records nothing more (D13 a).
        const all = async () => (await t.a.defers.unactedCallbacks()).length;
        const n = await all();
        t.clock.advance(1_000);
        const a2 = await handler.handle(BINDING, good);
        expect(a2.status).toBe(200);
        await a2.acted;
        expect(await all()).toBe(n);

        // Expired: signed six minutes ago (D13 b). mTLS signs no timestamp, so dedupe alone stops it.
        t.clock.advance(360_000);
        const old = cb(t, "k1", "done", false, t.clock.now() - 360_000);
        const late = await handler.handle(BINDING, { ...old, body: old.body });
        if (scheme.timed) {
          expect(late.status).toBe(401);
          expect((await t.a.kinds()).length).toBeGreaterThan(0);
        } else {
          expect(late.status).toBe(200);
        }

        // An idempotency key we do not know: 200, journaled, nothing recorded (D14).
        const unknown = cb(t, "k-nobody");
        const a3 = await handler.handle(BINDING, unknown);
        expect(a3.status).toBe(200);
        expect(await t.a.kinds()).toContain("callback_unknown_key");

        // No key, or no body: 400. A URL token is checked against the key, so without one it is
        // refused as unauthenticated (ADR-0071 decision 4).
        const unread = scheme.auth.scheme === "url_token" ? 401 : 400;
        const nokey = JSON.stringify({ status: "done" });
        expect((await handler.handle(BINDING, { ...good, body: nokey, path: pathOf(scheme, nokey), headers: t.scheme.sign(nokey, t.clock.now()) })).status).toBe(unread);
        expect((await handler.handle(BINDING, { ...good, body: "{", path: pathOf(scheme, "{"), headers: t.scheme.sign("{", t.clock.now()) })).status).toBe(unread);
        // The journal never holds a secret or a signature.
        const text = JSON.stringify(await t.a.kinds());
        expect(text).not.toContain(SECRET);
      });
    }

    for (const scheme of SCHEMES) {
      it(`${scheme.name}: every forgery is refused, journaled, and moves no money and wakes nothing (ADR-0069)`, async () => {
        const t = await setup(scheme);
        const { handler } = t.process(t.a);
        const hold = await payout(t, "k1");
        const c = await collection(t, "k2");
        const rows = [await row(t, "k1", hold), await row(t, "k2", c, "take")];
        t.rail.said.set("k2", { status: "done", ref: "ref-k2", amount: "3000" });
        t.clock.advance(1_000);
        const entries = (await t.a.ledger.entries()).length;
        const reasons = async () => (await t.a.entries()).filter((e) => e.kind === "callback_rejected").map((e) => (e.payload as { reason: string }).reason);
        for (const kind of FORGERIES) {
          for (const key of ["k1", "k2"]) {
            // Each claims the request committed.
            const body = JSON.stringify({ id: key, status: "done", ref: `ref-${key}`, amount: "3000" });
            const before = await reasons();
            const a = await handler.handle(BINDING, { method: "PUT", path: pathOf(scheme, body, kind), headers: scheme.forge(kind, body, t.clock.now()), body });
            expect(a.status, `${kind} ${key}`).toBe(401);
            await a.acted;
            expect(await reasons(), `${kind} ${key}`).toEqual([...before, scheme.refusal[kind]]);
          }
        }
        // Replay of an old valid callback: past the window for a signed timestamp; for mTLS and a
        // URL token, stopped by the dedupe and journaled as a repeat.
        const body = JSON.stringify({ id: "k1", status: "done", ref: "ref-k1", amount: "3000" });
        const original = scheme.sign(body, t.clock.now());
        const first = await handler.handle(BINDING, { method: "PUT", path: pathOf(scheme, body), headers: original, body });
        expect(first.status).toBe(200);
        await first.acted;
        const recorded = (await t.a.defers.unactedCallbacks()).length;
        const asked = t.rail.asked.length;
        const woken = (await t.a.defers.get(rows[0] as string)).nextRunAt;
        t.clock.advance(360_000);
        const replay = await handler.handle(BINDING, { method: "PUT", path: pathOf(scheme, body), headers: original, body });
        await replay.acted;
        if (scheme.timed) {
          expect(replay.status).toBe(401);
          expect((await reasons()).at(-1)).toBe("expired_timestamp");
        } else {
          expect(replay.status).toBe(200);
          expect((await t.a.kinds()).at(-1)).toBe("callback_repeated");
        }
        expect((await t.a.defers.unactedCallbacks()).length).toBe(recorded);
        expect(t.rail.asked.length).toBe(asked);
        expect((await t.a.defers.get(rows[0] as string)).nextRunAt).toBe(woken);
        // No forgery recorded an event, woke the collection's row, asked the rail, or moved money.
        expect((await t.a.defers.get(rows[1] as string)).nextRunAt).toBe(START + 30_000);
        expect(t.rail.asked).toEqual([]);
        expect((await t.a.ledger.entries()).length).toBe(entries);
        expect(await t.a.ledger.state(hold)).toBe("Pending");
        expect(await t.a.ledger.depositRecorded(BINDING, "ref-k2")).toBe(false);
        // The journal never holds a secret or a signature.
        expect(JSON.stringify(await t.a.entries())).not.toContain(SECRET);
      });
    }

    it("under `none`, which production refuses, a forgery cannot be told apart and is recorded (ADR-0069 decision 6)", async () => {
      const t = await setup({ ...(SCHEMES[3] as Scheme), name: "none", auth: { scheme: "none" }, creds: { testing: true }, sign: () => ({}) });
      const { handler } = t.process(t.a);
      await payout(t, "k1");
      const body = JSON.stringify({ id: "k1", status: "done", ref: "ref-k1", amount: "3000" });
      const a = await handler.handle(BINDING, { method: "PUT", path: "/", headers: { "x-signature": "forged" }, body });
      expect(a.status).toBe(200);
      await a.acted;
      expect(await t.a.kinds()).not.toContain("callback_rejected");
    });

    it("url_token: valid, wrong token, replayed and unknown transaction; never evidence (ADR-0071)", async () => {
      const scheme = SCHEMES.find((s) => s.auth.scheme === "url_token") as Scheme;
      const t = await setup(scheme);
      const { handler } = t.process(t.a);
      const hold = await payout(t, "k1");
      const c = await collection(t, "k3");
      const id = await row(t, "k1", hold);
      t.rail.said.set("k3", { status: "done", ref: "ref-k3", amount: "3000" });
      t.clock.advance(1_000);
      const reasons = async () => (await t.a.entries()).filter((e) => e.kind === "callback_rejected").map((e) => (e.payload as { reason: string }).reason);
      const req = (key: string, path: string): CallbackRequest => {
        const body = JSON.stringify({ id: key, status: "done", ref: `ref-${key}`, amount: "3000" });
        return { method: "PUT", path, headers: {}, body };
      };
      const tokenPath = (key: string, secret = SECRET) => `${BASE_PATH}/${urlToken(secret, BINDING, key)}`;

      // Wrong token: k2's token on a callback about k1, and a token from another secret.
      for (const path of [tokenPath("k2"), tokenPath("k1", "not-the-secret")]) {
        const a = await handler.handle(BINDING, req("k1", path));
        expect(a.status).toBe(401);
        await a.acted;
      }
      expect(await reasons()).toEqual(["bad_signature", "bad_signature"]);
      expect((await t.a.defers.get(id)).nextRunAt).toBe(START + 30_000);

      // Valid: recorded, and the row is due now.
      const good = req("k1", tokenPath("k1"));
      const a1 = await handler.handle(BINDING, good);
      expect(a1.status).toBe(200);
      await a1.acted;
      expect((await t.a.defers.get(id)).nextRunAt).toBe(START + 1_000);

      // Replayed, much later: no window to expire, so the dedupe stops it, with a trace.
      const n = (await t.a.defers.unactedCallbacks()).length;
      t.clock.advance(3_600_000);
      const a2 = await handler.handle(BINDING, good);
      expect(a2.status).toBe(200);
      await a2.acted;
      expect((await t.a.kinds()).at(-1)).toBe("callback_repeated");
      expect((await t.a.defers.unactedCallbacks()).length).toBe(n);

      // Unknown transaction: a guessed token is refused; only our own token for a key the
      // runtime does not know reaches D14.
      const guessed = await handler.handle(BINDING, req("k-nobody", tokenPath("k1")));
      expect(guessed.status).toBe(401);
      const unknown = await handler.handle(BINDING, req("k-nobody", tokenPath("k-nobody")));
      expect(unknown.status).toBe(200);
      expect((await t.a.kinds()).at(-1)).toBe("callback_unknown_key");

      // Never evidence: a Committed callback about a collection wakes its row and asks nothing;
      // no deposit is recorded from it.
      const id3 = await row(t, "k3", c, "take");
      const a3 = await handler.handle(BINDING, req("k3", tokenPath("k3")));
      expect(a3.status).toBe(200);
      await a3.acted;
      expect((await t.a.defers.get(id3)).nextRunAt).toBe(t.clock.now());
      expect(t.rail.asked).toEqual([]);
      expect(await t.a.ledger.depositRecorded(BINDING, "ref-k3")).toBe(false);
      // No token appears in the journal.
      expect(JSON.stringify(await t.a.entries())).not.toContain(urlToken(SECRET, BINDING, "k1"));
    });

    it("a callback before the request's answer makes its row due at once when it is scheduled (D15)", async () => {
      const t = await setup();
      const { handler } = t.process(t.a);
      const hold = await payout(t, "k1");
      t.clock.advance(500);
      const a = await handler.handle(BINDING, cb(t, "k1", "done"));
      expect(a.status).toBe(200);
      await a.acted;
      t.clock.advance(500);
      const id = await row(t, "k1", hold);
      expect((await t.a.defers.get(id)).nextRunAt).toBe(START + 1_000);
      // A row of another key is not woken.
      const other = await payout(t, "k2");
      const id2 = await row(t, "k2", other);
      expect((await t.a.defers.get(id2)).nextRunAt).toBe(START + 31_000);
    });

    it("a callback is a hint: it moves no money and settles nothing by itself (D12)", async () => {
      const t = await setup();
      const { handler } = t.process(t.a);
      const hold = await payout(t, "k1");
      const entries = (await t.a.ledger.entries()).length;
      await (await handler.handle(BINDING, cb(t, "k1", "done"))).acted;
      expect(await t.a.ledger.state(hold)).toBe("Pending");
      expect((await t.a.ledger.entries()).length).toBe(entries);
      expect(t.rail.asked).toEqual([]);
    });

    it("a callback contradicting a final answer causes one lookup, whose report opens the contradiction (P1.4)", async () => {
      const t = await setup();
      const { handler } = t.process(t.a);
      const hold = await payout(t, "k1");
      await t.a.ledger.void(hold, issueAbort(hold.id, "declined"));
      t.rail.said.set("k1", { status: "done", ref: "ref-k1", amount: "3000" });
      await (await handler.handle(BINDING, cb(t, "k1", "done"))).acted;
      expect(t.rail.asked).toEqual(["k1"]);
      expect(await t.a.kinds()).toContain(RAIL_CONTRADICTION);
      // An agreeing callback asks nothing.
      await (await handler.handle(BINDING, cb(t, "k1", "failed"))).acted;
      expect(t.rail.asked).toEqual(["k1"]);
    });

    it("an authenticated deposit callback records the deposit only after a lookup confirms it (D12)", async () => {
      const t = await setup();
      const { handler } = t.process(t.a);
      const c = await collection(t, "k1");
      // The lookup says the rail committed another amount: nothing is recorded.
      t.rail.said.set("k1", { status: "done", ref: "ref-k1", amount: "2999" });
      await (await handler.handle(BINDING, cb(t, "k1", "done"))).acted;
      expect(await t.a.ledger.depositRecorded(BINDING, "ref-k1")).toBe(false);
      // A new callback (another status) after the rail confirms: recorded once.
      t.rail.said.set("k1", { status: "done", ref: "ref-k1", amount: "3000" });
      const body = JSON.stringify({ id: "k1", status: "done", ref: "ref-k1", amount: "3000", n: 2 });
      await (await handler.handle(BINDING, { method: "PUT", path: pathOf(t.scheme, body), headers: t.scheme.sign(body, t.clock.now()), body })).acted;
      expect(await t.a.ledger.depositRecorded(BINDING, "ref-k1")).toBe(true);
      expect((await t.a.ledger.collectionDeposit(c.id))?.deposited.minor).toBe(3_000n);
    });

    it("the scheduler's next pass acts on a callback a crash left unacted (ADR-0068 5b)", async () => {
      const t = await setup();
      await collection(t, "k1");
      t.rail.said.set("k1", { status: "done", ref: "ref-k1", amount: "3000" });
      t.at.point = "before_acting";
      const first = t.process(t.a);
      const a = await first.handler.handle(BINDING, cb(t, "k1", "done"));
      expect(a.status).toBe(200);
      await a.acted;
      expect(await t.a.defers.unactedCallbacks()).toHaveLength(1);
      const next = t.process(t.again());
      await next.scheduler.runDue();
      expect(await t.a.defers.unactedCallbacks()).toEqual([]);
      expect(await t.a.ledger.depositRecorded(BINDING, "ref-k1")).toBe(true);
    });

    for (const point of ["record", "before_acting", "lookup", "deposit", "acted"] as const) {
      it(`a crash at "${point}" leaves one event, one deposit and one woken row`, async () => {
        const t = await setup();
        const c = await collection(t, "k1");
        const id = await row(t, "k1", c, "take");
        t.rail.said.set("k1", { status: "done", ref: "ref-k1", amount: "3000" });
        t.clock.advance(1_000);
        t.at.point = point;
        const first = t.process(t.a);
        const req = cb(t, "k1", "done");
        let answered = false;
        try {
          const a = await first.handler.handle(BINDING, req);
          answered = a.status === 200;
          await a.acted;
        } catch (e) {
          expect(e).toBeInstanceOf(Crash);
        }
        // The rail delivers again until it is answered 200 (at-least-once); the next process's
        // scheduler acts on what the crash left.
        const next = t.process(t.again());
        if (!answered) {
          const again = await next.handler.handle(BINDING, req);
          expect(again.status).toBe(200);
          await again.acted;
        }
        await next.handler.resume();
        expect(await t.a.defers.unactedCallbacks()).toEqual([]);
        expect(await t.a.ledger.depositRecorded(BINDING, "ref-k1")).toBe(true);
        expect((await t.a.ledger.collectionDeposit(c.id))?.deposited.minor).toBe(3_000n);
        expect((await t.a.defers.get(id)).nextRunAt).toBe(START + 1_000);
        // Each lookup is harmless; at most one per acting attempt.
        expect(t.rail.asked.length).toBeGreaterThanOrEqual(1);
        expect(t.rail.asked.length).toBeLessThanOrEqual(2);
        // A repeat after all that records nothing.
        await (await next.handler.handle(BINDING, req)).acted;
        expect(await t.a.defers.unactedCallbacks()).toEqual([]);
      });
    }
  });
}

/** sha256 of a body, as the handler records it. */
export const bodyHash = (body: string) => createHash("sha256").update(body).digest("hex");
