import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { Clock, systemClock } from "../clock.js";
import { Db } from "./db.js";

/** Where the `.sql` migrations are, from `src/postgres` or `dist/postgres`. */
export const MIGRATIONS_DIR = fileURLToPath(new URL("../../migrations/", import.meta.url));

/** The migrations, in order: `0001_ledger.sql`, … (`07` §2). */
export function migrations(): { id: string; sql: string }[] {
  return readdirSync(MIGRATIONS_DIR)
    .filter((f) => f.endsWith(".sql"))
    .sort()
    .map((f) => ({ id: f.replace(/\.sql$/, ""), sql: readFileSync(new URL(f, `file://${MIGRATIONS_DIR}`), "utf8") }));
}

/** Applies each migration not applied yet, once, recording it in `schema_migrations`. */
export async function migrate(db: Db, clock: Clock = systemClock): Promise<string[]> {
  await db.exec(
    "CREATE TABLE IF NOT EXISTS schema_migrations (id text PRIMARY KEY, applied_at bigint NOT NULL)",
  );
  const applied: string[] = [];
  for (const m of migrations()) {
    const done = await db.transaction((sql) =>
      sql.query<{ id: string }>("SELECT id FROM schema_migrations WHERE id = $1", [m.id]),
    );
    if (done.length > 0) {
      continue;
    }
    await db.exec(`BEGIN;\n${m.sql}\nINSERT INTO schema_migrations VALUES ('${m.id}', ${clock.now()});\nCOMMIT;`);
    applied.push(m.id);
  }
  return applied;
}
