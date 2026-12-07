// A1′ (ADR-0064) on Postgres: the first failure report of each key, on `idem_keys.first_abort_at`;
// and a key's hold and its state, for checking a rail's report against it (P1.4, ADR-0065).

import { Amount } from "../amount.js";
import type { HoldState } from "../hold.js";
import type { KeyHold } from "../ledger.js";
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

/** The hold a write-ahead bound `key` to, and its state; the key's row is locked. */
export async function keyHold(sql: Sql, binding: string, key: string): Promise<KeyHold | undefined> {
  const [r] = await sql.query<{ hold_id: string; state: HoldState; kind: "hold" | "collection"; currency: string; scale: number; amount: string }>(
    `SELECT k.hold_id, h.state, h.kind, h.currency, h.scale, h.amount_minor::text AS amount
     FROM idem_keys k JOIN holds h ON h.id = k.hold_id
     WHERE k.binding = $1 AND k.key = $2 FOR UPDATE OF k`,
    [binding, key],
  );
  return r === undefined
    ? undefined
    : { holdId: r.hold_id, state: r.state, kind: r.kind, amount: Amount.of(BigInt(r.amount), r.currency, r.scale) };
}
