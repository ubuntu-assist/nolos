// Callbacks on Postgres (ADR-0062 D12–D15, ADR-0068): the `callback_events` table of migration
// 0013. Recording one and waking its key's scheduled rows is one transaction.

import type { CallbackEvent, StoredCallback } from "../scheduler.js";
import type { Db } from "./db.js";

/** Records `e`; a new one makes the free scheduled rows of its key due at `now`. */
export async function recordCallback(db: Db, e: CallbackEvent, now: number): Promise<"new" | "repeat"> {
  return db.transaction(async (sql) => {
    const inserted = await sql.query(
      `INSERT INTO callback_events (binding, key, status, reference, body_hash, fate, amount, authenticated, received_at)
       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
       ON CONFLICT (binding, key, status, reference, body_hash) DO NOTHING
       RETURNING id`,
      [e.binding, e.key, e.status, e.reference, e.bodyHash, e.fate, e.amount ?? null, e.authenticated, now],
    );
    if (inserted.length === 0) return "repeat";
    // D12: a hint, never evidence. A row no worker holds runs now, and asks the rail itself.
    await sql.query(
      `UPDATE defers SET next_run_at = $3::bigint, version = version + 1
       WHERE state = 'scheduled' AND next_run_at > $3::bigint
         AND (lease_until IS NULL OR lease_until < $3::bigint)
         AND probe_json::jsonb ->> 'binding' = $1 AND probe_json::jsonb ->> 'key' = $2`,
      [e.binding, e.key, now],
    );
    return "new";
  });
}

/** The callbacks not acted on yet, oldest first. */
export async function unactedCallbacks(db: Db): Promise<StoredCallback[]> {
  const rows = await db.transaction((sql) =>
    sql.query<{
      id: string;
      binding: string;
      key: string;
      status: string;
      reference: string;
      body_hash: string;
      fate: CallbackEvent["fate"];
      amount: string | null;
      authenticated: boolean;
      received_at: string;
    }>(
      `SELECT id::text AS id, binding, key, status, reference, body_hash, fate, amount, authenticated,
              received_at::text AS received_at
       FROM callback_events WHERE NOT acted ORDER BY id`,
    ),
  );
  return rows.map((r) => ({
    id: `cb${r.id}`,
    binding: r.binding,
    key: r.key,
    status: r.status,
    fate: r.fate,
    reference: r.reference,
    ...(r.amount === null ? {} : { amount: r.amount }),
    bodyHash: r.body_hash,
    authenticated: r.authenticated,
    receivedAt: Number(r.received_at),
  }));
}

/** Callback `id` (`cb<n>`) was acted on. */
export async function markCallbackActed(db: Db, id: string): Promise<void> {
  await db.transaction((sql) => sql.query("UPDATE callback_events SET acted = true WHERE id = $1", [id.slice(2)]));
}
