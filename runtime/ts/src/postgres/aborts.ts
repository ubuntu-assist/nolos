// A1′ (ADR-0064) on Postgres: the first failure report of each key, on `idem_keys.first_abort_at`.

import type { Sql } from "./db.js";

/** Records the first failure report under `key` at `at`, once; see `Ledger.abortReported`. */
export async function abortReported(
  sql: Sql,
  binding: string,
  key: string,
  at: number,
): Promise<{ holdId: string; firstAt: number; recorded: boolean } | undefined> {
  const [k] = await sql.query<{ hold_id: string; first: string | null }>(
    "SELECT hold_id, first_abort_at::text AS first FROM idem_keys WHERE binding = $1 AND key = $2 FOR UPDATE",
    [binding, key],
  );
  if (k === undefined) {
    return undefined;
  }
  if (k.first !== null) {
    return { holdId: k.hold_id, firstAt: Number(k.first), recorded: false };
  }
  await sql.query("UPDATE idem_keys SET first_abort_at = $3 WHERE binding = $1 AND key = $2", [binding, key, at]);
  return { holdId: k.hold_id, firstAt: at, recorded: true };
}

/** When a failure was first reported under `key`, if one was. */
export async function firstAbortAt(sql: Sql, binding: string, key: string): Promise<number | undefined> {
  const [r] = await sql.query<{ first: string | null }>(
    "SELECT first_abort_at::text AS first FROM idem_keys WHERE binding = $1 AND key = $2",
    [binding, key],
  );
  return r?.first == null ? undefined : Number(r.first);
}
