import { PGlite } from "@electric-sql/pglite";
import { vi } from "vitest";

import { migrate, pgliteDb, PostgresDeferStore, PostgresDurable, PostgresJournal, PostgresLedger } from "../src/postgres/index.js";
import type { Db } from "../src/postgres/index.js";
import type { ManualClock } from "../src/index.js";
import { aggregatorSuite } from "./aggregator.js";
import { callbackSuite } from "./callbacks.js";
import { contradictionSuite } from "./contradiction.js";
import { nonFinalSuite } from "./non-final.js";
import { armSuite } from "./arms.js";
import { durableSuite } from "./durable.js";
import { splitFailureSuite } from "./split-failure.js";
import type { MakeStorage } from "./durable.js";

// The same 20 s per-file timeout as the other PGlite suites (decision of 2026-11-15): it covers
// PGlite startup plus migrations on slow machines, and is not a correctness limit.
vi.setConfig({ testTimeout: 20_000 });

/** A process's view of `db`: its own ledger, journal and durable store. */
function over(db: Db, clock: ManualClock) {
  const ledger = new PostgresLedger(db, clock);
  const journal = new PostgresJournal(db, clock);
  const durable = new PostgresDurable(db, ledger, journal);
  const defers = new PostgresDeferStore(db, ledger, journal);
  return { ledger, durable, journal, defers, kinds: async () => (await journal.entries()).map((e) => e.kind), entries: async () => journal.entries() };
}

// Two processes over one PGlite database (ADR-0043).
const pglite: MakeStorage = async (clock) => {
  const db = pgliteDb(new PGlite());
  await migrate(db, clock);
  return { a: over(db, clock), again: () => over(db, clock) };
};
durableSuite("Atomic segments on PGlite", pglite);
armSuite("Durable arms on PGlite", pglite);
splitFailureSuite("Split failure on PGlite", pglite);
aggregatorSuite("Aggregator_Generic on PGlite", pglite);
nonFinalSuite("Non-final failures (A1′) on PGlite", pglite);
contradictionSuite("Rail contradictions (P1.4) on PGlite", pglite);
callbackSuite("Callbacks (P1.3) on PGlite", pglite);
