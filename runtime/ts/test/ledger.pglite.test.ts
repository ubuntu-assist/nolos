import { PGlite } from "@electric-sql/pglite";

import { migrate, pgliteDb, PostgresLedger } from "../src/postgres/index.js";
import { conformance } from "./conformance.js";

// Postgres in WebAssembly: one fresh database per test, no server needed (ADR-0035).
conformance("PostgresLedger on PGlite", async (clock) => {
  const db = pgliteDb(new PGlite());
  await migrate(db, clock);
  return new PostgresLedger(db, clock);
});
