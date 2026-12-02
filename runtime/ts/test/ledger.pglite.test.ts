import { PGlite } from "@electric-sql/pglite";
import { vi } from "vitest";

import { migrate, pgliteDb, PostgresLedger } from "../src/postgres/index.js";
import { conformance } from "./conformance.js";
import { resolutionSuite } from "./resolution.js";

// A 20 s timeout for this file only, by decision (2026-11-15): it covers PGlite starting up
// and running the migrations on a fresh database for each test, which takes several seconds
// on a slow or battery-throttled machine. It is not a correctness limit. A roadmap follow-up
// migrates once into a snapshot and removes it.
vi.setConfig({ testTimeout: 20_000 });

// Postgres in WebAssembly: one fresh database per test, no server needed (ADR-0035).
conformance("PostgresLedger on PGlite", async (clock) => {
  const db = pgliteDb(new PGlite());
  await migrate(db, clock);
  return new PostgresLedger(db, clock);
});

resolutionSuite("PostgresLedger on PGlite", async (clock) => {
  const db = pgliteDb(new PGlite());
  await migrate(db, clock);
  return new PostgresLedger(db, clock);
});
