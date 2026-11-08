import { JsonValue } from "../jcs.js";
import { Db } from "./db.js";

/** An escalation, as persisted (`07` §2). */
export interface EscalationRecord {
  readonly id: string;
  readonly kind: "hold" | "collection" | "suspense" | "probe" | "exception";
  /** The hold or collection it is about, if any. */
  readonly refId: string | null;
  readonly payload: JsonValue;
  readonly status: "open" | "resolved";
  readonly createdAt: number;
}

/**
 * What humans review (`07` §1). M3 persists and lists escalations (ADR-0035); resolving them,
 * with evidence and maker-checker, is the M4 `EscalationQueue` item.
 */
export class EscalationQueue {
  constructor(private readonly db: Db) {}

  /** Every escalation, oldest first, optionally only those with `status`. */
  async list(status?: EscalationRecord["status"]): Promise<EscalationRecord[]> {
    const rows = await this.db.transaction((sql) =>
      sql.query<{ id: string; kind: EscalationRecord["kind"]; ref_id: string | null; payload_json: string; status: EscalationRecord["status"]; created_at: string }>(
        `SELECT id, kind, ref_id, payload_json, status, created_at::text AS created_at FROM escalations
         WHERE $1::text IS NULL OR status = $1 ORDER BY created_at, length(id), id`,
        [status ?? null],
      ),
    );
    return rows.map((r) => ({
      id: r.id,
      kind: r.kind,
      refId: r.ref_id,
      payload: JSON.parse(r.payload_json) as JsonValue,
      status: r.status,
      createdAt: Number(r.created_at),
    }));
  }
}
