// The MTN MoMo Open API support (ADR-0072): the UUID request id derived from our key and its
// shared vectors, per-operation credentials with a client-credentials bearer token, provisional
// settings refused in production, and the pilot host's settings from the environment only.
import { chmodSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

import { Amount, bearerToken, BearerTokenError, HttpRail, ManualClock, referenceId } from "../src/index.js";
import type { Fetch, Hold, RailSpec } from "../src/index.js";
import { MTN_ENV, MtnConfigError, mtnRail, productEnv } from "../../../examples/pilot/host/mtn.js";
import { EnvFileError, parseEnvFile, withSandboxEnvFile } from "../../../examples/pilot/host/env-file.js";
import { previousUtcDay } from "../../../examples/pilot/host/reconcile.js";

const VECTORS = fileURLToPath(new URL("../../../tests/vectors/reference_id.json", import.meta.url));
const reports = { reported: async () => undefined };

describe("referenceId (ADR-0072 decision 1)", () => {
  it("matches the shared vectors, which the simulator checks too", () => {
    const file = JSON.parse(readFileSync(VECTORS, "utf8")) as { vectors: { name: string; key: string; referenceId: string }[] };
    expect(file.vectors.length).toBeGreaterThanOrEqual(5);
    for (const v of file.vectors) {
      expect(referenceId(v.key), v.name).toBe(v.referenceId);
    }
  });

  it("is a UUID v4, the same for the same key and another for another key", () => {
    const a = referenceId("k:1");
    expect(a).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
    expect(referenceId("k:1")).toBe(a);
    expect(referenceId("k:2")).not.toBe(a);
  });
});

/** A token endpoint that counts its calls; `expires` in seconds. */
function tokenServer(expires = 3600, status = 200) {
  const calls: { url: string; headers: Record<string, string> }[] = [];
  let n = 0;
  const fetch: Fetch = async (url, init) => {
    calls.push({ url, headers: init.headers });
    n += 1;
    await Promise.resolve();
    return { status, text: async () => JSON.stringify({ access_token: `tok-${n}`, token_type: "access_token", expires_in: expires }) };
  };
  return { fetch, calls };
}

describe("bearerToken (ADR-0072 decision 3)", () => {
  it("fetches with Basic credentials and the product's headers, then caches until 60 s before expiry", async () => {
    const clock = new ManualClock(1_000_000);
    const s = tokenServer();
    const t = bearerToken({ url: "https://mtn.test/collection/token/", user: "u1", password: "p1", headers: { "Ocp-Apim-Subscription-Key": "sk" }, fetch: s.fetch, clock });
    expect(await t.headers()).toEqual({ Authorization: "Bearer tok-1" });
    expect(s.calls[0]?.headers).toMatchObject({ authorization: `Basic ${Buffer.from("u1:p1").toString("base64")}`, "Ocp-Apim-Subscription-Key": "sk" });
    clock.advance(3_539_000);
    expect(await t.token()).toBe("tok-1");
    clock.advance(1_000);
    expect(await t.token()).toBe("tok-2");
    expect(s.calls).toHaveLength(2);
  });

  it("serves every caller waiting at once with one fetch", async () => {
    const s = tokenServer();
    const t = bearerToken({ url: "https://mtn.test/disbursement/token/", user: "u", password: "p", fetch: s.fetch, clock: new ManualClock(0) });
    expect(await Promise.all([t.token(), t.token(), t.token()])).toEqual(["tok-1", "tok-1", "tok-1"]);
    expect(s.calls).toHaveLength(1);
  });

  it("fails without naming a secret, and does not keep a failure", async () => {
    const clock = new ManualClock(0);
    for (const s of [tokenServer(3600, 401), tokenServer(0)]) {
      const t = bearerToken({ url: "https://mtn.test/collection/token/", user: "user-secret", password: "pass-secret", fetch: s.fetch, clock });
      const e = await t.token().catch((x: unknown) => x);
      expect(e).toBeInstanceOf(BearerTokenError);
      expect(String((e as Error).message)).not.toMatch(/secret|tok-/);
      await t.token().catch(() => undefined);
      expect(s.calls).toHaveLength(2);
    }
  });
});

/** An MTN-shaped adapter spec (see `examples/pilot/rails/mtn_momo.rail.nolos`). */
const mtnSpec = (undecided?: readonly string[]): RailSpec => ({
  adapter: "MtnMomo_v1",
  idempotency: "reject",
  notFoundFinalAfterMs: 900_000,
  idempotencyRetentionMs: 604_800_000,
  keyHeader: "X-Reference-Id",
  keyFormat: "uuid_v4",
  ...(undecided === undefined ? {} : { undecided }),
  ops: {
    transfer: {
      custody: "outbound",
      keyIndex: 2,
      http: { method: "POST", path: "/disbursement/v1_0/transfer" },
      lookup: { method: "GET", path: "/disbursement/v1_0/transfer/{key}" },
      request: { t: "object", members: [["externalId", { t: "param", index: 2, field: "whole" }]] },
      response: { status: ["status"], reference: ["financialTransactionId"], key: ["externalId"], amount: ["amount"], captures: {} },
      mapState: { SUCCESSFUL: "Committed", FAILED: "Aborted", PENDING: "Unknown" },
    },
  },
});

describe("HttpRail under key_format = uuid_v4 and per-operation credentials (ADR-0072)", () => {
  const hold: Hold = { kind: "hold", id: "h1", amount: Amount.of(1_500n, "XAF"), expiry: 0 };

  it("sends the UUID in the key header and the lookup path, our key in the body, and each request's credentials", async () => {
    const sent: { url: string; headers: Record<string, string>; body?: string }[] = [];
    const fetch: Fetch = async (url, init) => {
      sent.push({ url, headers: init.headers, ...(init.body === undefined ? {} : { body: init.body }) });
      // MTN answers the request 202 with no body; the lookup with the transfer, echoing our key.
      return init.method === "POST"
        ? { status: 202, text: async () => "" }
        : { status: 200, text: async () => JSON.stringify({ status: "SUCCESSFUL", financialTransactionId: "F1", externalId: "k:1", amount: "1500" }) };
    };
    const asked: string[] = [];
    const rail = new HttpRail("pilot::MoMoP2P", mtnSpec(), {
      baseUrl: "https://mtn.test",
      fetch,
      reports,
      headers: { "X-Target-Environment": "sandbox" },
      auth: async (op) => {
        asked.push(op);
        return { Authorization: "Bearer t", "Ocp-Apim-Subscription-Key": "sk" };
      },
    });
    const out = await rail.call("transfer", [hold, "+237670000001", "k:1"]);
    // 202 with no body: Unknown, never Aborted.
    expect(out.tag).toBe("Unknown");
    const id = referenceId("k:1");
    expect(sent[0]?.headers).toMatchObject({ "X-Reference-Id": id, Authorization: "Bearer t", "Ocp-Apim-Subscription-Key": "sk", "X-Target-Environment": "sandbox" });
    expect(JSON.parse(sent[0]?.body ?? "{}")).toEqual({ externalId: "k:1" });
    if (out.tag !== "Unknown") throw new Error("unreachable");
    const settled = await rail.status(out.value);
    expect(settled.tag).toBe("Committed");
    expect(sent.at(-1)?.url).toBe(`https://mtn.test/disbursement/v1_0/transfer/${id}`);
    expect(asked).toEqual(["transfer", "transfer"]);
  });

  it("sends nothing when credentials cannot be had: Unknown, never Aborted", async () => {
    let sent = 0;
    const fetch: Fetch = async () => {
      sent += 1;
      return { status: 200, text: async () => "{}" };
    };
    const rail = new HttpRail("pilot::MoMoP2P", mtnSpec(), {
      baseUrl: "https://mtn.test",
      fetch,
      reports,
      auth: async () => {
        throw new BearerTokenError("token request to https://mtn.test/disbursement/token/ answered 500");
      },
    });
    const out = await rail.call("transfer", [hold, "+237670000001", "k:1"]);
    expect(out.tag).toBe("Unknown");
    expect(rail.lastUnknown).toBe("network");
    expect(sent).toBe(0);
  });

  it("refuses an adapter with provisional settings in production, naming each, and accepts it under testing", () => {
    const spec = mtnSpec(["timeout", "aborts_final", "abort_final_after"]);
    expect(() => new HttpRail("pilot::MoMo", spec, { baseUrl: "https://mtn.test", reports })).toThrow(
      /rail binding `pilot::MoMo` \(`MtnMomo_v1`\): `timeout`, `aborts_final` and `abort_final_after` are `undecided`/,
    );
    expect(() => new HttpRail("pilot::MoMo", spec, { baseUrl: "https://mtn.test", reports, testing: true })).not.toThrow();
    expect(() => new HttpRail("pilot::MoMo", mtnSpec(), { baseUrl: "https://mtn.test", reports })).not.toThrow();
  });
});

/** A complete MTN environment. */
function mtnEnv(): Record<string, string> {
  const env: Record<string, string> = {
    [MTN_ENV.baseUrl]: "https://sandbox.mtn.test/",
    [MTN_ENV.targetEnvironment]: "sandbox",
    [MTN_ENV.callbackBaseUrl]: "https://pay.example.test",
    [MTN_ENV.callbackSecret]: "callback-master-secret-0123456789abcdef",
  };
  for (const p of ["collection", "disbursement"] as const) {
    const v = productEnv(p);
    env[v.subscriptionKey] = `${p}-subscription-secret`;
    env[v.apiUser] = `${p}-user`;
    env[v.apiKey] = `${p}-api-secret`;
  }
  return env;
}

describe("the pilot's MTN host settings (examples/pilot/host/mtn.ts)", () => {
  it("reads everything from the environment, and gives each operation its product's token", async () => {
    const s = tokenServer();
    const r = mtnRail("pilot::MoMo", mtnEnv(), { fetch: s.fetch, clock: new ManualClock(0) });
    expect(r.baseUrl).toBe("https://sandbox.mtn.test");
    expect(r.headers).toEqual({ "X-Target-Environment": "sandbox" });
    expect(r.callbackUrl).toBe("https://pay.example.test/nolos/callbacks/pilot%3A%3AMoMo");
    // Nothing is fetched until a request needs it.
    expect(s.calls).toHaveLength(0);
    expect(await r.auth("requesttopay")).toEqual({ Authorization: "Bearer tok-1", "Ocp-Apim-Subscription-Key": "collection-subscription-secret" });
    expect(await r.auth("transfer")).toEqual({ Authorization: "Bearer tok-2", "Ocp-Apim-Subscription-Key": "disbursement-subscription-secret" });
    expect(await r.auth("requesttopay")).toEqual({ Authorization: "Bearer tok-1", "Ocp-Apim-Subscription-Key": "collection-subscription-secret" });
    expect(s.calls.map((c) => c.url)).toEqual(["https://sandbox.mtn.test/collection/token/", "https://sandbox.mtn.test/disbursement/token/"]);
    expect(s.calls[0]?.headers.authorization).toBe(`Basic ${Buffer.from("collection-user:collection-api-secret").toString("base64")}`);
    await expect(r.auth("debit")).rejects.toThrow(MtnConfigError);
  });

  it("gives each binding its own callback secret", () => {
    const a = mtnRail("pilot::MoMo", mtnEnv());
    const b = mtnRail("pilot::MoMoP2P", mtnEnv());
    expect(a.callbackSecret).not.toBe(b.callbackSecret);
    expect(a.callbackSecret).not.toContain("callback-master-secret");
  });

  it("refuses a missing or unsafe setting, naming the variable and never a value", () => {
    const full = mtnEnv();
    const cases: [string, string | undefined][] = [
      ...Object.keys(full).map((k): [string, string | undefined] => [k, undefined]),
      [MTN_ENV.baseUrl, "http://sandbox.mtn.test"],
      [MTN_ENV.baseUrl, "https://u:secret-pass@sandbox.mtn.test"],
      [MTN_ENV.callbackBaseUrl, "not a url"],
      [MTN_ENV.callbackSecret, "short-secret"],
    ];
    for (const [name, value] of cases) {
      const env = { ...full };
      if (value === undefined) delete env[name];
      else env[name] = value;
      let caught: unknown;
      try {
        mtnRail("pilot::MoMo", env);
      } catch (e) {
        caught = e;
      }
      expect(caught, name).toBeInstanceOf(MtnConfigError);
      const msg = (caught as Error).message;
      expect(msg, name).toContain(name);
      expect(msg, name).not.toMatch(/secret-pass|short-secret|subscription-secret|api-secret|master-secret/);
    }
  });
});

describe("the sandbox env file (examples/pilot/host/env-file.ts)", () => {
  const file = (text: string, mode = 0o600): string => {
    const f = join(mkdtempSync(join(tmpdir(), "nolos-mtn-")), ".env.mtn-sandbox");
    writeFileSync(f, text, { mode });
    chmodSync(f, mode);
    return f;
  };
  const sandbox = "# a comment\nexport NOLOS_MTN_TARGET_ENVIRONMENT=sandbox\nNOLOS_MTN_BASE_URL=\"https://sandbox.mtn.test\"\nNOLOS_MTN_CALLBACK_SECRET='file-secret'\nOTHER=x\n";

  it("parses KEY=VALUE lines, skipping comments and blanks, and unquoting values", () => {
    expect(parseEnvFile(sandbox)).toEqual({
      NOLOS_MTN_TARGET_ENVIRONMENT: "sandbox",
      NOLOS_MTN_BASE_URL: "https://sandbox.mtn.test",
      NOLOS_MTN_CALLBACK_SECRET: "file-secret",
      OTHER: "x",
    });
  });

  it("fills only the NOLOS_MTN_* variables the environment leaves unset", () => {
    const env = withSandboxEnvFile({ NOLOS_MTN_CALLBACK_SECRET: "from-env", NOLOS_MTN_BASE_URL: " " }, file(sandbox));
    expect(env["NOLOS_MTN_CALLBACK_SECRET"]).toBe("from-env");
    expect(env["NOLOS_MTN_BASE_URL"]).toBe("https://sandbox.mtn.test");
    expect(env["NOLOS_MTN_TARGET_ENVIRONMENT"]).toBe("sandbox");
    expect(env["OTHER"]).toBeUndefined();
  });

  it("is ignored outside the sandbox: a file not for it, or a process with another target", () => {
    const prod = { NOLOS_MTN_TARGET_ENVIRONMENT: "mtncameroon" };
    expect(withSandboxEnvFile(prod, file(sandbox))).toBe(prod);
    const notSandbox = file(sandbox.replace("=sandbox", "=mtncameroon"));
    expect(withSandboxEnvFile({}, notSandbox)["NOLOS_MTN_BASE_URL"]).toBeUndefined();
  });

  it("changes nothing when the file is missing, and refuses one others can read without naming a value", () => {
    const env = {};
    expect(withSandboxEnvFile(env, join(tmpdir(), "nolos-no-such-file"))).toBe(env);
    if (process.platform === "win32") return;
    const f = file(sandbox, 0o644);
    expect(() => withSandboxEnvFile({}, f)).toThrow(EnvFileError);
    expect(() => withSandboxEnvFile({}, f)).not.toThrow(/file-secret/);
  });
});

describe("the pilot's daily collection reconciliation (examples/pilot/host/reconcile.ts)", () => {
  it("checks the UTC day before", () => {
    const day = 86_400_000;
    expect(previousUtcDay(3 * day + 5)).toEqual({ from: 2 * day, to: 3 * day });
    expect(previousUtcDay(3 * day)).toEqual({ from: 2 * day, to: 3 * day });
  });
});
