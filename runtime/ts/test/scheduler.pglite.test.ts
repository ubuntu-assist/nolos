import { PGlite } from "@electric-sql/pglite";

import { migrate, pgliteDb } from "../src/postgres/index.js";
import { schedulerSuite } from "./scheduler.js";

schedulerSuite("DeferScheduler on PGlite", async (clock) => {
  const db = pgliteDb(new PGlite());
  await migrate(db, clock);
  return db;
});
