// A real Postgres for the conformance suite, when one is configured (ADR-0035 decision 5).
import pg from "pg";

import { afterAll } from "vitest";

import { Clock } from "../src/index.js";
import { Db, migrate, pgDb } from "../src/postgres/index.js";

/** `NOLOS_PG_URL`, e.g. `postgres://postgres:postgres@localhost:5432/postgres`. */
export const URL = process.env["NOLOS_PG_URL"];

/** Set by the required CI job: without a database the suite fails instead of skipping. */
export const REQUIRED = process.env["NOLOS_REQUIRE_PG"] === "1";

const pools: pg.Pool[] = [];
let n = 0;

afterAll(async () => {
  await Promise.all(pools.map((p) => p.end()));
});

/** A fresh schema in the configured database, migrated, with its own pool. */
export async function freshDb(clock: Clock): Promise<Db> {
  if (URL === undefined) {
    throw new Error("NOLOS_PG_URL is not set");
  }
  n += 1;
  const schema = `nolos_${process.pid}_${n}`;
  const admin = new pg.Pool({ connectionString: URL, max: 1 });
  await admin.query(`CREATE SCHEMA ${schema}`);
  await admin.end();
  // Each test makes its own database and the pools live until the file ends, so idle
  // connections close at once: suites with many fresh databases (one per crash point) would
  // otherwise exhaust Postgres's `max_connections` (53300).
  const pool = new pg.Pool({ connectionString: URL, max: 8, idleTimeoutMillis: 100, options: `-c search_path=${schema}` });
  pools.push(pool);
  const db = pgDb(pool);
  await migrate(db, clock);
  return db;
}
