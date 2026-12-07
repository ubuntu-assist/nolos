// The page outbox on Postgres (ADR-0065): `outbox` rows owned by an escalation (migration 0012).

import type { Page } from "../ledger.js";
import type { Sql } from "./db.js";

/** Writes `page`, once: a second write of the same escalation's page changes nothing. */
export async function writePage(sql: Sql, page: Page): Promise<void> {
  await sql.query(
    `INSERT INTO outbox (escalation_id, segment_n, idx, recipient, body, send_id)
     VALUES ($1, 0, 0, 'pager', $2, $3)
     ON CONFLICT (escalation_id) WHERE escalation_id IS NOT NULL DO NOTHING`,
    [page.escalation, page.text, page.id],
  );
}

/** The pages not sent yet, in the order they were written. */
export async function unsentPages(sql: Sql): Promise<Page[]> {
  const rows = await sql.query<{ escalation_id: string; body: string; send_id: string }>(
    `SELECT o.escalation_id, o.body, o.send_id FROM outbox o JOIN escalations e ON e.id = o.escalation_id
     WHERE o.escalation_id IS NOT NULL AND o.sent_at IS NULL ORDER BY e.created_at, length(e.id), e.id`,
  );
  return rows.map((r) => ({ id: r.send_id, escalation: r.escalation_id, text: r.body }));
}

/** Page `id` was sent. */
export async function markPageSent(sql: Sql, id: string, at: number): Promise<void> {
  await sql.query("UPDATE outbox SET sent_at = $2 WHERE send_id = $1 AND escalation_id IS NOT NULL AND sent_at IS NULL", [id, at]);
}
