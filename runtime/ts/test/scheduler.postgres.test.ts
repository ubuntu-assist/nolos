import { describe, it } from "vitest";

import { PostgresDeferStore, PostgresJournal, PostgresLedger } from "../src/postgres/index.js";
import { freshDb, URL } from "./postgres.js";
import { schedulerSuite } from "./scheduler.js";

// Runs with the required gate of `ledger.postgres.test.ts`, on the same database.
if (URL !== undefined) {
  schedulerSuite("DeferScheduler on Postgres", async (clock) => {
    const db = await freshDb(clock);
    const ledger = new PostgresLedger(db, clock);
    const journal = new PostgresJournal(db, clock);
    return { ledger, journal, db, store: new PostgresDeferStore(db, ledger, journal), entries: () => journal.entries() };
  });
} else {
  describe.skip("DeferScheduler on Postgres", () => {
    it("needs NOLOS_PG_URL", () => undefined);
  });
}
