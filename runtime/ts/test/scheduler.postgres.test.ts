import { describe, it } from "vitest";

import { freshDb, URL } from "./postgres.js";
import { schedulerSuite } from "./scheduler.js";

// Runs with the required gate of `ledger.postgres.test.ts`, on the same database.
if (URL !== undefined) {
  schedulerSuite("DeferScheduler on Postgres", freshDb);
} else {
  describe.skip("DeferScheduler on Postgres", () => {
    it("needs NOLOS_PG_URL", () => undefined);
  });
}
