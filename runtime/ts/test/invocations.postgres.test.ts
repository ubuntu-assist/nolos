import { describe, it } from "vitest";

import { PostgresInvocations, PostgresLedger } from "../src/postgres/index.js";
import { invocationSuite } from "./invocations.js";
import { freshDb, REQUIRED, URL } from "./postgres.js";

// Real Postgres 16: two processes over one database (ADR-0040).
if (URL !== undefined) {
  invocationSuite("Invocations on Postgres", async (clock) => {
    const db = await freshDb(clock);
    const process = () => ({ ledger: new PostgresLedger(db, clock), invocations: new PostgresInvocations(db), db });
    return { a: process(), b: process() };
  });
} else {
  describe("Invocations on Postgres", () => {
    it.skipIf(!REQUIRED)("needs NOLOS_PG_URL", () => {
      throw new Error("NOLOS_REQUIRE_PG=1, but NOLOS_PG_URL is not set: this gate cannot be skipped");
    });
  });
}
