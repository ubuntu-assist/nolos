// The pilot's sandbox host settings (ADR-0067): the operator's GSMA sandbox endpoint and its
// credentials come only from environment variables. None is in this repository, and none may be
// committed: set them in the shell or the deployment's secret store.
//
//   NOLOS_GSMA_SANDBOX_URL      the sandbox base URL, https only (e.g. https://sandbox.example/mm/v1.2)
//   NOLOS_GSMA_SANDBOX_API_KEY  the API key, sent as `X-API-Key`
//   NOLOS_GSMA_SANDBOX_TOKEN    optional: a bearer token, sent as `Authorization: Bearer …`
//
// The operator's real authentication is still to be settled with it (docs/pilot-plan.md §1,
// open items for P1). Use: `new HttpRail("p2p::MoMoP2P", spec, { ...sandboxRail(), reports })`.
import type { HttpRailOptions } from "@nolos/runtime";

/** The environment variables the sandbox host reads. */
export const SANDBOX_ENV = {
  url: "NOLOS_GSMA_SANDBOX_URL",
  apiKey: "NOLOS_GSMA_SANDBOX_API_KEY",
  token: "NOLOS_GSMA_SANDBOX_TOKEN",
} as const;

/** A sandbox setting that is missing or unsafe. The message names the variable, never its value. */
export class SandboxConfigError extends Error {
  override readonly name = "SandboxConfigError";
}

/** What a pilot `HttpRail` needs from the environment: its base URL and credential headers. */
export type SandboxRail = Pick<HttpRailOptions, "baseUrl" | "headers">;

/**
 * The sandbox rail settings from `env` (by default `process.env`). Throws `SandboxConfigError` if
 * the URL or the API key is missing, or the URL is not `https:` or carries credentials itself.
 */
export function sandboxRail(env: Readonly<Record<string, string | undefined>> = process.env): SandboxRail {
  const need = (name: string): string => {
    const v = env[name]?.trim();
    if (!v) throw new SandboxConfigError(`${name} is not set`);
    return v;
  };
  const raw = need(SANDBOX_ENV.url);
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    throw new SandboxConfigError(`${SANDBOX_ENV.url} is not a URL`);
  }
  if (url.protocol !== "https:") throw new SandboxConfigError(`${SANDBOX_ENV.url} must be https`);
  if (url.username || url.password) {
    throw new SandboxConfigError(`${SANDBOX_ENV.url} must not carry credentials; use ${SANDBOX_ENV.apiKey}`);
  }
  const headers: Record<string, string> = { "X-API-Key": need(SANDBOX_ENV.apiKey) };
  const token = env[SANDBOX_ENV.token]?.trim();
  if (token) headers["Authorization"] = `Bearer ${token}`;
  return { baseUrl: url.toString().replace(/\/$/, ""), headers };
}
