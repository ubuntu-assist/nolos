import { describe, it } from "vitest";

import { PostgresLedger } from "../src/postgres/index.js";
import { conformance } from "./conformance.js";
import { resolutionSuite } from "./resolution.js";
import { freshDb, REQUIRED, URL } from "./postgres.js";

// Real Postgres 16, with a pool of several connections, so the concurrency test races for real.
if (URL !== undefined) {
  conformance("PostgresLedger on Postgres", async (clock) => new PostgresLedger(await freshDb(clock), clock), {
    oneAtATime: false,
  });
  resolutionSuite("PostgresLedger on Postgres", async (clock) => new PostgresLedger(await freshDb(clock), clock));
} else {
  describe("PostgresLedger on Postgres", () => {
    it.skipIf(!REQUIRED)("needs NOLOS_PG_URL", () => {
      throw new Error("NOLOS_REQUIRE_PG=1, but NOLOS_PG_URL is not set: this gate cannot be skipped");
    });
  });
}
