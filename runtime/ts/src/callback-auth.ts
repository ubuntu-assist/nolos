// Callback authentication (ADR-0062 D11, D13; ADR-0068 decision 3). Each scheme checks a callback
// against what `connect()` gave the binding, compares in constant time, and says why it refused,
// never with a secret or a signature in the reason.

import { constants, createHmac, createPublicKey, KeyObject, timingSafeEqual, verify as verifySignature } from "node:crypto";

/** `callback_auth`, as the compiler writes it into a client's spec. */
export type CallbackAuthSpec =
  | { readonly scheme: "hmac_sha256"; readonly header: string; readonly timestamp: string }
  | { readonly scheme: "jws"; readonly header: string }
  | { readonly scheme: "mtls"; readonly header: string }
  | { readonly scheme: "none" }
  | { readonly scheme: "undecided" };

/** A callback as the host received it. Header names are matched without case. */
export interface CallbackRequest {
  readonly method: string;
  readonly path: string;
  readonly headers: Readonly<Record<string, string | readonly string[] | undefined>>;
  readonly body: string;
}

/** Why a callback was refused: the `reason` of its `callback_rejected` entry. */
export type CallbackRejection =
  | "missing_signature"
  | "bad_signature"
  | "unknown_signing_key"
  | "bad_algorithm"
  | "expired_timestamp";

/** What a binding checks callbacks with: from `connect()` (D3). */
export interface CallbackCredentials {
  /** `hmac_sha256`: the shared secret. */
  readonly callbackSecret?: string;
  /** `jws`: the rail's public keys, by `kid` (PEM text or a `KeyObject`). */
  readonly callbackKeys?: Readonly<Record<string, string | KeyObject>>;
  /** `mtls`: the client identities the TLS terminator may put in the header. */
  readonly callbackClients?: readonly string[];
  /** How far a signed timestamp may be from the runtime's clock; 5 minutes by default (D13). */
  readonly callbackSkewMs?: number;
}

/** D13's default window. */
export const DEFAULT_SKEW_MS = 5 * 60_000;

/** The algorithms `jws` takes: no `HS256`, which would be a shared secret, and no `none`. */
const JWS_ALGS = new Set(["RS256", "PS256", "ES256"]);

/** Header `name` of `req`, any case; the first value if it was sent twice. */
export function header(req: CallbackRequest, name: string): string | undefined {
  const want = name.toLowerCase();
  for (const [k, v] of Object.entries(req.headers)) {
    if (k.toLowerCase() === want) {
      return typeof v === "string" ? v : v?.[0];
    }
  }
  return undefined;
}

/** Constant-time equality of two strings (unequal lengths are unequal, without a timing hint on content). */
export function sameText(a: string, b: string): boolean {
  const x = Buffer.from(a, "utf8");
  const y = Buffer.from(b, "utf8");
  if (x.length !== y.length) {
    timingSafeEqual(x, x);
    return false;
  }
  return timingSafeEqual(x, y);
}

const base64url = (b: Buffer | string): string => Buffer.from(b).toString("base64url");

/** A signed timestamp, in epoch seconds, within `skewMs` of `nowMs`. */
function fresh(seconds: unknown, nowMs: number, skewMs: number): boolean {
  const s = typeof seconds === "string" && /^\d{1,15}$/.test(seconds) ? Number(seconds) : seconds;
  return typeof s === "number" && Number.isSafeInteger(s) && Math.abs(s * 1000 - nowMs) <= skewMs;
}

/**
 * Checks `req` against `auth`. `undefined` when it is accepted; the reason otherwise. `none` and
 * `undecided` accept everything: `connect()` refuses them in production (ADR-0068 decision 4).
 */
export function checkCallback(auth: CallbackAuthSpec, c: CallbackCredentials, req: CallbackRequest, nowMs: number): CallbackRejection | undefined {
  const skew = c.callbackSkewMs ?? DEFAULT_SKEW_MS;
  switch (auth.scheme) {
    case "none":
    case "undecided":
      return undefined;
    case "hmac_sha256": {
      const sig = header(req, auth.header);
      const ts = header(req, auth.timestamp);
      if (sig === undefined || ts === undefined || c.callbackSecret === undefined) return "missing_signature";
      const want = createHmac("sha256", c.callbackSecret).update(`${ts}.${req.body}`).digest("hex");
      // The signature first: a stale timestamp is reported only on a callback the rail signed.
      if (!sameText(sig.trim().toLowerCase(), want)) return "bad_signature";
      return fresh(ts.trim(), nowMs, skew) ? undefined : "expired_timestamp";
    }
    case "jws": {
      const jws = header(req, auth.header);
      if (jws === undefined) return "missing_signature";
      const parts = jws.trim().split(".");
      if (parts.length !== 3 || parts[1] !== "" || parts[0] === "" || parts[2] === "") return "bad_signature";
      const [protectedB64, , sigB64] = parts as [string, string, string];
      let head: { alg?: unknown; kid?: unknown; iat?: unknown };
      try {
        head = JSON.parse(Buffer.from(protectedB64, "base64url").toString("utf8")) as typeof head;
      } catch {
        return "bad_signature";
      }
      if (typeof head !== "object" || head === null) return "bad_signature";
      if (typeof head.alg !== "string" || !JWS_ALGS.has(head.alg)) return "bad_algorithm";
      const pem = typeof head.kid === "string" && c.callbackKeys !== undefined && Object.hasOwn(c.callbackKeys, head.kid) ? c.callbackKeys[head.kid] : undefined;
      if (pem === undefined) return "unknown_signing_key";
      const key = typeof pem === "string" ? createPublicKey(pem) : pem;
      const input = Buffer.from(`${protectedB64}.${base64url(req.body)}`, "utf8");
      const sig = Buffer.from(sigB64, "base64url");
      let ok: boolean;
      try {
        ok =
          head.alg === "ES256"
            ? verifySignature("sha256", input, { key, dsaEncoding: "ieee-p1363" }, sig)
            : head.alg === "PS256"
              ? verifySignature("sha256", input, { key, padding: constants.RSA_PKCS1_PSS_PADDING, saltLength: 32 }, sig)
              : verifySignature("sha256", input, key, sig);
      } catch {
        ok = false;
      }
      if (!ok) return "bad_signature";
      return fresh(head.iat, nowMs, skew) ? undefined : "expired_timestamp";
    }
    case "mtls": {
      const who = header(req, auth.header);
      if (who === undefined) return "missing_signature";
      let found = false;
      // Every entry is compared, so the time does not say which one matched.
      for (const client of c.callbackClients ?? []) {
        found = sameText(who.trim(), client) || found;
      }
      return found ? undefined : "bad_signature";
    }
  }
}

/** Signs `body` as `hmac_sha256` does, for tests and simulator hosts: `{ signature, timestamp }`. */
export function hmacSign(secret: string, body: string, nowMs: number): { signature: string; timestamp: string } {
  const timestamp = String((nowMs - (nowMs % 1000)) / 1000);
  return { signature: createHmac("sha256", secret).update(`${timestamp}.${body}`).digest("hex"), timestamp };
}
