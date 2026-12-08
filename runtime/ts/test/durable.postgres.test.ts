import { describe, it } from "vitest";

import { PostgresDeferStore, PostgresDurable, PostgresJournal, PostgresLedger } from "../src/postgres/index.js";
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
import { freshDb, REQUIRED, URL } from "./postgres.js";

function over(db: Db, clock: ManualClock) {
  const ledger = new PostgresLedger(db, clock);
  const journal = new PostgresJournal(db, clock);
  const durable = new PostgresDurable(db, ledger, journal);
  const defers = new PostgresDeferStore(db, ledger, journal);
  return { ledger, durable, journal, defers, kinds: async () => (await journal.entries()).map((e) => e.kind), entries: async () => journal.entries() };
}

// Real Postgres 16: two processes over one database (ADR-0043).
if (URL !== undefined) {
  const postgres: MakeStorage = async (clock) => {
    const db = await freshDb(clock);
    return { a: over(db, clock), again: () => over(db, clock) };
  };
  durableSuite("Atomic segments on Postgres", postgres);
  armSuite("Durable arms on Postgres", postgres);
  splitFailureSuite("Split failure on Postgres", postgres);
  aggregatorSuite("Aggregator_Generic on Postgres", postgres);
  nonFinalSuite("Non-final failures (A1′) on Postgres", postgres);
  contradictionSuite("Rail contradictions (P1.4) on Postgres", postgres);
  callbackSuite("Callbacks (P1.3) on Postgres", postgres);
} else {
  describe("Atomic segments on Postgres", () => {
    it.skipIf(!REQUIRED)("needs NOLOS_PG_URL", () => {
      throw new Error("NOLOS_REQUIRE_PG=1, but NOLOS_PG_URL is not set: this gate cannot be skipped");
    });
  });
}
