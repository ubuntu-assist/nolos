// The pilot's sandbox host settings (ADR-0067): credentials come only from the environment, and a
// missing or unsafe setting fails without echoing a secret.
import { describe, expect, it } from "vitest";

import { SandboxConfigError, sandboxRail } from "../../../examples/pilot/host/sandbox.js";

const URL_VAR = "NOLOS_GSMA_SANDBOX_URL";
const KEY_VAR = "NOLOS_GSMA_SANDBOX_API_KEY";

describe("pilot sandbox settings", () => {
  it("reads the URL and credentials from the environment", () => {
    const r = sandboxRail({ [URL_VAR]: "https://sandbox.test/mm/v1.2/", [KEY_VAR]: "k1", NOLOS_GSMA_SANDBOX_TOKEN: "t1" });
    expect(r).toEqual({
      baseUrl: "https://sandbox.test/mm/v1.2",
      headers: { "X-API-Key": "k1", Authorization: "Bearer t1" },
    });
    expect(sandboxRail({ [URL_VAR]: "https://sandbox.test", [KEY_VAR]: "k1" }).headers).toEqual({ "X-API-Key": "k1" });
  });

  it("refuses a missing or unsafe setting and never echoes a value", () => {
    const bad: Record<string, string>[] = [
      {},
      { [URL_VAR]: "https://sandbox.test" },
      { [URL_VAR]: " ", [KEY_VAR]: "secret-key" },
      { [URL_VAR]: "not a url", [KEY_VAR]: "secret-key" },
      { [URL_VAR]: "http://sandbox.test", [KEY_VAR]: "secret-key" },
      { [URL_VAR]: "https://user:secret-pass@sandbox.test", [KEY_VAR]: "secret-key" },
    ];
    for (const env of bad) {
      let caught: unknown;
      try {
        sandboxRail(env);
      } catch (e) {
        caught = e;
      }
      expect(caught).toBeInstanceOf(SandboxConfigError);
      expect(String((caught as Error).message)).not.toMatch(/secret/);
    }
  });
});
