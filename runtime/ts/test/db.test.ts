import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import { ATTEMPTS, isRetryable, migrations, pgDb } from "../src/postgres/index.js";
import type { PgClient } from "../src/postgres/index.js";

/** A pool whose transactions fail with `code` the first `failures` times they commit. */
function flakyPool(code: string, failures: number) {
  const log: string[] = [];
  let commits = 0;
  const client: PgClient = {
    async query(text: string) {
      log.push(text);
      if (text === "COMMIT") {
        commits += 1;
        if (commits <= failures) {
          throw Object.assign(new Error("could not serialize access"), { code });
        }
      }
      return { rows: [{ ok: 1 }] };
    },
    release() {},
  };
  return { pool: { connect: async () => client }, log };
}

describe("SERIALIZABLE transactions", () => {
  it("start at SERIALIZABLE", async () => {
    const { pool, log } = flakyPool("40001", 0);
    await pgDb(pool).transaction((sql) => sql.query("SELECT 1"));
    expect(log[0]).toBe("BEGIN ISOLATION LEVEL SERIALIZABLE");
  });

  it("retry serialization failures and deadlocks, undoing each attempt", async () => {
    for (const code of ["40001", "40P01"]) {
      const { pool, log } = flakyPool(code, 2);
      let retries = 0;
      const result = await pgDb(pool).transaction(
        async (sql) => (await sql.query<{ ok: number }>("SELECT 1"))[0]?.ok,
        () => (retries += 1),
      );
      expect(result).toBe(1);
      expect(retries).toBe(2);
      expect(log.filter((t) => t === "ROLLBACK")).toHaveLength(2);
    }
  });

  it("give up after the last attempt, and never retry other errors", async () => {
    const always = flakyPool("40001", 1_000);
    await expect(always.pool && pgDb(always.pool).transaction((sql) => sql.query("SELECT 1"))).rejects.toThrow(
      "could not serialize",
    );
    expect(always.log.filter((t) => t === "COMMIT")).toHaveLength(ATTEMPTS);
    const other = flakyPool("23505", 1);
    await expect(pgDb(other.pool).transaction((sql) => sql.query("SELECT 1"))).rejects.toThrow();
    expect(other.log.filter((t) => t === "COMMIT")).toHaveLength(1);
    expect(isRetryable({ code: "40001" }) && isRetryable({ code: "40P01" }) && !isRetryable(new Error())).toBe(true);
  });
});

describe("migrations", () => {
  it("are exactly the DDL of docs/07-runtime.md §2", () => {
    const doc = readFileSync(new URL("../../../docs/07-runtime.md", import.meta.url), "utf8");
    const section = doc.slice(doc.indexOf("## 2. Postgres schema"), doc.indexOf("## 3. Defer execution contract"));
    const blocks = [...section.matchAll(/```sql\n([\s\S]*?)```/g)].map((m) => m[1]);
    expect(blocks).toEqual(migrations().map((m) => m.sql));
  });
});
