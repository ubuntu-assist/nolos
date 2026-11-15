import { PGlite } from "@electric-sql/pglite";
import { vi } from "vitest";

import { migrate, pgliteDb, PostgresInvocations, PostgresLedger } from "../src/postgres/index.js";
import { invocationSuite } from "./invocations.js";

// The same 20 s per-file timeout as the other PGlite suites (decision of 2026-11-15): it covers
// PGlite startup plus migrations on slow machines, and is not a correctness limit.
vi.setConfig({ testTimeout: 20_000 });

// Two processes: two ledgers and two invocation stores over one PGlite database (ADR-0040).
invocationSuite("Invocations on PGlite", async (clock) => {
  const db = pgliteDb(new PGlite());
  await migrate(db, clock);
  const process = () => ({ ledger: new PostgresLedger(db, clock), invocations: new PostgresInvocations(db), db });
  return { a: process(), b: process() };
});
