// A client-credentials bearer token, fetched and refreshed for a rail's requests (ADR-0072
// decision 3): e.g. one per MTN MoMo product (`POST /collection/token/` with
// `Basic(api_user:api_key)`). The token is cached until 60 s before `expires_in` runs out; callers
// waiting at the same time share one fetch. A token is never logged, journaled or put in an error.

import type { Clock } from "./clock.js";
import type { Fetch } from "./http-rail.js";

/** Where and how to get a token. */
export interface BearerTokenOptions {
  /** The token endpoint, e.g. `https://sandbox.momodeveloper.mtn.com/collection/token/`. */
  readonly url: string;
  /** The Basic credentials: an API user and its key. */
  readonly user: string;
  readonly password: string;
  /** Sent with the token request too, e.g. `Ocp-Apim-Subscription-Key`. */
  readonly headers?: Readonly<Record<string, string>>;
  readonly fetch?: Fetch;
  readonly clock: Clock;
  /** How long before expiry a new token is fetched; 60 s by default. */
  readonly refreshBeforeMs?: number;
  /** How long a token request may take; 10 s by default. */
  readonly timeoutMs?: number;
}

/** A token source: `token()` gives a valid access token, fetching one when needed. */
export interface BearerToken {
  token(): Promise<string>;
  /** `{ Authorization: "Bearer …" }`. */
  headers(): Promise<Readonly<Record<string, string>>>;
}

/** Why a token could not be had. It names the endpoint and the status, never a secret. */
export class BearerTokenError extends Error {
  override readonly name = "BearerTokenError";
}

/** A token source over `o`. */
export function bearerToken(o: BearerTokenOptions): BearerToken {
  const margin = o.refreshBeforeMs ?? 60_000;
  let held: { token: string; until: number } | undefined;
  let pending: Promise<string> | undefined;
  const where = new URL(o.url).origin + new URL(o.url).pathname;

  const fetchOne = async (): Promise<string> => {
    const f = o.fetch ?? (globalThis.fetch as unknown as Fetch);
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), o.timeoutMs ?? 10_000);
    const basic = Buffer.from(`${o.user}:${o.password}`, "utf8").toString("base64");
    let status: number;
    let text: string;
    try {
      const res = await f(o.url, { method: "POST", headers: { ...o.headers, authorization: `Basic ${basic}`, accept: "application/json" }, signal: controller.signal });
      status = res.status;
      text = await res.text();
    } catch {
      throw new BearerTokenError(`token request to ${where} failed`);
    } finally {
      clearTimeout(timer);
    }
    if (status !== 200) throw new BearerTokenError(`token request to ${where} answered ${status}`);
    let body: { access_token?: unknown; expires_in?: unknown };
    try {
      body = JSON.parse(text) as typeof body;
    } catch {
      throw new BearerTokenError(`token answer from ${where} is not JSON`);
    }
    const token = body.access_token;
    const expires = typeof body.expires_in === "string" ? Number(body.expires_in) : body.expires_in;
    if (typeof token !== "string" || token === "" || typeof expires !== "number" || !Number.isSafeInteger(expires) || expires <= 0) {
      throw new BearerTokenError(`token answer from ${where} has no access_token or expires_in`);
    }
    held = { token, until: o.clock.now() + expires * 1000 - margin };
    return token;
  };

  const token = async (): Promise<string> => {
    if (held !== undefined && o.clock.now() < held.until) return held.token;
    // One fetch for everyone waiting; a failed one is not kept.
    pending ??= fetchOne().finally(() => {
      pending = undefined;
    });
    return pending;
  };

  return {
    token,
    headers: async () => ({ Authorization: `Bearer ${await token()}` }),
  };
}
