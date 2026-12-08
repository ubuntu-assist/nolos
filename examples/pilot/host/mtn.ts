// The pilot's MTN MoMo Open API host settings (pilot phase 1, ADR-0072). Every credential comes
// only from environment variables. None is in this repository, and none may be committed: set
// them in the shell or the deployment's secret store. For the sandbox, `mtnRail` also reads the
// gitignored `.env.mtn-sandbox` (`env-file.ts`), which fills only what the environment leaves unset.
//
//   NOLOS_MTN_BASE_URL                       https only, e.g. https://sandbox.momodeveloper.mtn.com
//   NOLOS_MTN_TARGET_ENVIRONMENT             `sandbox`, or the production one (e.g. `mtncameroon`)
//   NOLOS_MTN_COLLECTION_SUBSCRIPTION_KEY    the Collection product's Ocp-Apim-Subscription-Key
//   NOLOS_MTN_COLLECTION_API_USER            its API user (a UUID) ...
//   NOLOS_MTN_COLLECTION_API_KEY             ... and that user's API key
//   NOLOS_MTN_DISBURSEMENT_SUBSCRIPTION_KEY  the same three for the Disbursement product
//   NOLOS_MTN_DISBURSEMENT_API_USER
//   NOLOS_MTN_DISBURSEMENT_API_KEY
//   NOLOS_MTN_CALLBACK_BASE_URL              https, on the host registered with MTN (sandbox:
//                                            the API user's providerCallbackHost; production: the
//                                            merchant portal), e.g. https://pay.example.cm
//   NOLOS_MTN_CALLBACK_SECRET                at least 32 characters; each binding's url_token
//                                            secret is derived from it (ADR-0071)
//
// Use: `connect("pilot::MoMo", { ...mtnRail("pilot::MoMo"), reports, aborts })`. Each operation's
// requests carry its product's bearer token and subscription key: `transfer` is Disbursement,
// `requesttopay` is Collection. A token is fetched from `POST /<product>/token/` and refreshed
// before it expires.
import { createHmac } from "node:crypto";

import { bearerToken, systemClock } from "@nolos/runtime";
import type { BearerToken, Clock, Fetch, HttpRailOptions } from "@nolos/runtime";

import { withSandboxEnvFile } from "./env-file.js";

/** The environment variables the MTN host reads. */
export const MTN_ENV = {
  baseUrl: "NOLOS_MTN_BASE_URL",
  targetEnvironment: "NOLOS_MTN_TARGET_ENVIRONMENT",
  callbackBaseUrl: "NOLOS_MTN_CALLBACK_BASE_URL",
  callbackSecret: "NOLOS_MTN_CALLBACK_SECRET",
} as const;

/** The MTN products, and the adapter operations each one serves. */
export const MTN_PRODUCTS = {
  collection: ["requesttopay"],
  disbursement: ["transfer"],
} as const;

type Product = keyof typeof MTN_PRODUCTS;

/** The three variables of `product`. */
export function productEnv(product: Product): { subscriptionKey: string; apiUser: string; apiKey: string } {
  const p = `NOLOS_MTN_${product.toUpperCase()}`;
  return { subscriptionKey: `${p}_SUBSCRIPTION_KEY`, apiUser: `${p}_API_USER`, apiKey: `${p}_API_KEY` };
}

/** A setting that is missing or unsafe. The message names the variable, never its value. */
export class MtnConfigError extends Error {
  override readonly name = "MtnConfigError";
}

/** What a pilot binding on `MtnMomo_v1` needs from the environment. */
export type MtnRail = Required<Pick<HttpRailOptions, "baseUrl" | "headers" | "auth" | "callbackUrl" | "callbackSecret">>;

/** What the host may inject; tests give a fake `fetch` and a manual clock. */
export interface MtnDeps {
  readonly fetch?: Fetch;
  readonly clock?: Clock;
}

const httpsUrl = (name: string, raw: string): URL => {
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    throw new MtnConfigError(`${name} is not a URL`);
  }
  if (url.protocol !== "https:") throw new MtnConfigError(`${name} must be https`);
  if (url.username || url.password) throw new MtnConfigError(`${name} must not carry credentials`);
  return url;
};

const trimmed = (u: URL): string => u.toString().replace(/\/+$/, "");

/**
 * The settings of `binding` from `env` (by default `process.env`, with the sandbox env file filling
 * its gaps: `withSandboxEnvFile`). Throws `MtnConfigError` naming
 * the first variable that is missing or unsafe. Token sources are made here, one per product, and
 * fetch nothing until a request needs them.
 */
export function mtnRail(binding: string, env: Readonly<Record<string, string | undefined>> = withSandboxEnvFile(), deps: MtnDeps = {}): MtnRail {
  const need = (name: string): string => {
    const v = env[name]?.trim();
    if (!v) throw new MtnConfigError(`${name} is not set`);
    return v;
  };
  const base = trimmed(httpsUrl(MTN_ENV.baseUrl, need(MTN_ENV.baseUrl)));
  const target = need(MTN_ENV.targetEnvironment);
  const callbackBase = trimmed(httpsUrl(MTN_ENV.callbackBaseUrl, need(MTN_ENV.callbackBaseUrl)));
  const master = need(MTN_ENV.callbackSecret);
  if (master.length < 32) throw new MtnConfigError(`${MTN_ENV.callbackSecret} must be at least 32 characters`);
  const products = new Map<string, { key: string; token: BearerToken }>();
  for (const product of Object.keys(MTN_PRODUCTS) as Product[]) {
    const v = productEnv(product);
    const key = need(v.subscriptionKey);
    const token = bearerToken({
      url: `${base}/${product}/token/`,
      user: need(v.apiUser),
      password: need(v.apiKey),
      headers: { "Ocp-Apim-Subscription-Key": key },
      clock: deps.clock ?? systemClock,
      ...(deps.fetch === undefined ? {} : { fetch: deps.fetch }),
    });
    for (const op of MTN_PRODUCTS[product]) products.set(op, { key, token });
  }
  return {
    baseUrl: base,
    headers: { "X-Target-Environment": target },
    auth: async (op) => {
      const p = products.get(op);
      if (p === undefined) throw new MtnConfigError(`no MTN product serves operation \`${op}\``);
      return { ...(await p.token.headers()), "Ocp-Apim-Subscription-Key": p.key };
    },
    callbackUrl: `${callbackBase}/nolos/callbacks/${encodeURIComponent(binding)}`,
    // Each binding its own secret (ADR-0069 decision 5): one leaked says nothing of another's.
    callbackSecret: createHmac("sha256", master).update(`nolos-callback-secret\0${binding}`).digest("hex"),
  };
}
