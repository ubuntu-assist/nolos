import { PGlite } from "@electric-sql/pglite";
import { vi } from "vitest";

import { migrate, pgliteDb, PostgresDeferStore, PostgresJournal, PostgresLedger } from "../src/postgres/index.js";
import { schedulerSuite } from "./scheduler.js";

// A 20 s timeout for this file only, by decision (2026-11-15): it covers PGlite starting up
// and running the migrations on a fresh database for each test, which takes several seconds
// on a slow or battery-throttled machine. It is not a correctness limit. A roadmap follow-up
// migrates once into a snapshot and removes it.
vi.setConfig({ testTimeout: 20_000 });

schedulerSuite("DeferScheduler on PGlite", async (clock) => {
  const db = pgliteDb(new PGlite());
  await migrate(db, clock);
  const ledger = new PostgresLedger(db, clock);
  const journal = new PostgresJournal(db, clock);
  return { ledger, journal, db, store: new PostgresDeferStore(db, ledger, journal), entries: () => journal.entries() };
});
