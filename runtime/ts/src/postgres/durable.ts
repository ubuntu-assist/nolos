// Durable runs on Postgres (ADR-0040, ADR-0043): `flows`, one `checkpoints` row per running
// invocation, `flow_holds` and the `outbox`. A segment's writes go through its ledger
// transaction's `sql`, so they commit with its ledger work and journal entries, or not at all.

import { CheckpointData, DurableStore, OutboxEntry, SegmentWriter, StoredInvocation } from "../durable.js";
import { Collection, Hold } from "../hold.js";
import { canonicalValue, decodeHold, LeaseLost } from "../invocations.js";
import { Ledger } from "../ledger.js";
import { JournalSink } from "../runtime.js";
import { Db, Sql } from "./db.js";
import { PostgresJournal } from "./journal.js";
import { PostgresLedger } from "./ledger.js";

interface FlowRow {
  flow: string;
  args_hash: string;
  ir_hash: string | null;
  state: StoredInvocation["state"];
  result_json: string | null;
  lease_owner: string | null;
  lease_until: string | null;
  continuation_json: string | null;
}

/** The `DurableStore` of a Postgres database. */
export class PostgresDurable implements DurableStore {
  readonly owner = "inv" as const;
  constructor(
    private readonly db: Db,
    private readonly ledger: PostgresLedger,
    private readonly journal: PostgresJournal,
  ) {}

  async segment<T>(fn: (tx: Ledger, w: SegmentWriter, journal: JournalSink) => Promise<T>): Promise<T> {
    return this.ledger.withTransaction(async (tx, sql) => {
      const journal: JournalSink = { emit: (kind, payload) => this.journal.emitIn(sql, kind, payload) };
      return fn(tx, writer(sql), journal);
    });
  }

  async load(id: string): Promise<StoredInvocation | undefined> {
    const [r] = await this.db.transaction((sql) =>
      sql.query<FlowRow>(
        `SELECT f.flow, f.args_hash, f.ir_hash, f.state, f.result_json, f.lease_owner,
                f.lease_until::text AS lease_until, c.continuation_json
         FROM flows f LEFT JOIN checkpoints c ON c.invocation_id = f.invocation_id
         WHERE f.invocation_id = $1`,
        [id],
      ),
    );
    if (r === undefined) {
      return undefined;
    }
    return Object.freeze({
      flow: r.flow,
      argsHash: r.args_hash,
      irHash: r.ir_hash ?? "",
      state: r.state,
      ...(r.result_json === null ? {} : { result: r.result_json }),
      ...(r.lease_owner === null ? {} : { leaseOwner: r.lease_owner }),
      ...(r.lease_until === null ? {} : { leaseUntil: Number(r.lease_until) }),
      ...(r.continuation_json === null ? {} : { checkpoint: JSON.parse(r.continuation_json) as CheckpointData }),
    });
  }

  async takeOver(id: string, owner: string, now: number, leaseUntil: number): Promise<boolean> {
    const rows = await this.db.transaction((sql) =>
      sql.query(
        `UPDATE flows SET lease_owner = $2, lease_until = $4
         WHERE invocation_id = $1 AND state = 'running' AND lease_until <= $3 RETURNING invocation_id`,
        [id, owner, now, leaseUntil],
      ),
    );
    return rows.length === 1;
  }

  async abandon(id: string, owner: string, result: string, now: number): Promise<boolean> {
    return this.db.transaction(async (sql) => {
      const rows = await sql.query(
        `UPDATE flows SET state = 'aborted', result_json = $3, finished_at = $4, lease_owner = NULL,
           lease_until = NULL
         WHERE invocation_id = $1 AND state = 'running' AND lease_owner = $2 RETURNING invocation_id`,
        [id, owner, result, now],
      );
      if (rows.length === 1) {
        await sql.query("DELETE FROM checkpoints WHERE invocation_id = $1", [id]);
      }
      return rows.length === 1;
    });
  }

  async holds(id: string): Promise<(Hold | Collection)[]> {
    const rows = await this.db.transaction((sql) =>
      sql.query<{ hold_json: string }>(
        "SELECT hold_json FROM flow_holds WHERE invocation_id = $1 AND NOT released ORDER BY length(hold_id), hold_id",
        [id],
      ),
    );
    return rows.map((r) => decodeHold(r.hold_json));
  }

  async unsent(id: string): Promise<OutboxEntry[]> {
    const rows = await this.db.transaction((sql) =>
      sql.query<{ segment_n: number; idx: number; recipient: string; body: string; send_id: string | null }>(
        `SELECT segment_n, idx, recipient, body, send_id FROM outbox
         WHERE invocation_id = $1 AND sent_at IS NULL ORDER BY segment_n, idx`,
        [id],
      ),
    );
    return rows.map((r) => ({
      n: r.segment_n,
      i: r.idx,
      to: r.recipient,
      text: r.body,
      ...(r.send_id === null ? {} : { id: r.send_id }),
    }));
  }

  async markSent(id: string, n: number, i: number): Promise<void> {
    await this.db.transaction((sql) =>
      sql.query(
        "UPDATE outbox SET sent_at = $4 WHERE invocation_id = $1 AND segment_n = $2 AND idx = $3 AND sent_at IS NULL",
        [id, n, i, Date.now()],
      ),
    );
  }
}

/** The writes of one segment, through its transaction. */
function writer(sql: Sql): SegmentWriter {
  return {
    async begin(id, row) {
      const inserted = await sql.query(
        `INSERT INTO flows (invocation_id, flow, args_hash, ir_hash, state, created_at, lease_owner, lease_until)
         VALUES ($1, $2, $3, $4, 'running', $5, $6, $7)
         ON CONFLICT (invocation_id) DO NOTHING RETURNING invocation_id`,
        [id, row.flow, row.argsHash, row.irHash, row.now, row.owner, row.leaseUntil],
      );
      return inserted.length === 1;
    },
    async claim(id, owner, leaseUntil) {
      const rows = await sql.query(
        `UPDATE flows SET lease_until = $3
         WHERE invocation_id = $1 AND state = 'running' AND lease_owner = $2 RETURNING invocation_id`,
        [id, owner, leaseUntil],
      );
      if (rows.length !== 1) {
        throw new LeaseLost(id);
      }
    },
    async checkpoint(id, cp) {
      await sql.query("DELETE FROM checkpoints WHERE invocation_id = $1", [id]);
      await sql.query(
        `INSERT INTO checkpoints (invocation_id, segment_index, continuation_json, owned_json, created_at)
         VALUES ($1, $2, $3, '[]', $4)`,
        [id, cp.count, JSON.stringify(cp), Date.now()],
      );
    },
    async finish(id, state, result, now) {
      await sql.query(
        `UPDATE flows SET state = $2, result_json = $3, finished_at = $4, lease_owner = NULL, lease_until = NULL
         WHERE invocation_id = $1`,
        [id, state, result, now],
      );
      await sql.query("DELETE FROM checkpoints WHERE invocation_id = $1", [id]);
    },
    async track(id, hold) {
      await sql.query(
        `INSERT INTO flow_holds (invocation_id, hold_id, hold_json) VALUES ($1, $2, $3)
         ON CONFLICT (invocation_id, hold_id) DO NOTHING`,
        [id, hold.id, canonicalValue(hold)],
      );
    },
    async release(id, holdIds) {
      if (holdIds.length > 0) {
        await sql.query("UPDATE flow_holds SET released = true WHERE invocation_id = $1 AND hold_id = ANY($2::text[])", [
          id,
          [...holdIds],
        ]);
      }
    },
    async sms(id, e) {
      await sql.query(
        "INSERT INTO outbox (invocation_id, segment_n, idx, recipient, body, send_id) VALUES ($1, $2, $3, $4, $5, $6)",
        [id, e.n, e.i, e.to, e.text, e.id ?? null],
      );
    },
  };
}

