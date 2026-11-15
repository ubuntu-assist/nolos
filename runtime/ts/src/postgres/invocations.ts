// Invocations on Postgres: `flows` and `flow_holds` (`07` §2, ADR-0025, ADR-0040). Each call is
// one SERIALIZABLE transaction, retried on a serialization failure (ADR-0035).

import { Collection, Hold } from "../hold.js";
import { canonicalValue, decodeHold, InvocationRow, Invocations } from "../invocations.js";
import { Db } from "./db.js";

interface FlowRow {
  flow: string;
  args_hash: string;
  state: InvocationRow["state"];
  result_json: string | null;
  lease_owner: string | null;
  lease_until: string | null;
}

const view = (r: FlowRow): InvocationRow =>
  Object.freeze({
    flow: r.flow,
    argsHash: r.args_hash,
    state: r.state,
    ...(r.result_json === null ? {} : { result: r.result_json }),
    ...(r.lease_owner === null ? {} : { leaseOwner: r.lease_owner }),
    ...(r.lease_until === null ? {} : { leaseUntil: Number(r.lease_until) }),
  });

const COLUMNS = "flow, args_hash, state, result_json, lease_owner, lease_until::text AS lease_until";

/** The `Invocations` of a Postgres database. */
export class PostgresInvocations implements Invocations {
  constructor(private readonly db: Db) {}

  async begin(
    id: string,
    req: { flow: string; argsHash: string; owner: string; now: number; leaseUntil: number },
  ): Promise<{ started: boolean; row: InvocationRow }> {
    return this.db.transaction(async (sql) => {
      const inserted = await sql.query<FlowRow>(
        `INSERT INTO flows (invocation_id, flow, args_hash, state, created_at, lease_owner, lease_until)
         VALUES ($1, $2, $3, 'running', $4, $5, $6)
         ON CONFLICT (invocation_id) DO NOTHING
         RETURNING ${COLUMNS}`,
        [id, req.flow, req.argsHash, req.now, req.owner, req.leaseUntil],
      );
      if (inserted[0] !== undefined) {
        return { started: true, row: view(inserted[0]) };
      }
      const [row] = await sql.query<FlowRow>(`SELECT ${COLUMNS} FROM flows WHERE invocation_id = $1`, [id]);
      if (row === undefined) {
        throw new Error(`invocation ${id} vanished`);
      }
      return { started: false, row: view(row) };
    });
  }

  async renew(id: string, owner: string, leaseUntil: number): Promise<boolean> {
    const rows = await this.db.transaction((sql) =>
      sql.query(
        `UPDATE flows SET lease_until = $3
         WHERE invocation_id = $1 AND state = 'running' AND lease_owner = $2 RETURNING invocation_id`,
        [id, owner, leaseUntil],
      ),
    );
    return rows.length === 1;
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

  async finish(id: string, owner: string, state: "done" | "aborted", result: string, now: number): Promise<boolean> {
    const rows = await this.db.transaction((sql) =>
      sql.query(
        `UPDATE flows SET state = $3, result_json = $4, finished_at = $5, lease_owner = NULL, lease_until = NULL
         WHERE invocation_id = $1 AND state = 'running' AND lease_owner = $2 RETURNING invocation_id`,
        [id, owner, state, result, now],
      ),
    );
    return rows.length === 1;
  }

  async get(id: string): Promise<InvocationRow | undefined> {
    const [row] = await this.db.transaction((sql) =>
      sql.query<FlowRow>(`SELECT ${COLUMNS} FROM flows WHERE invocation_id = $1`, [id]),
    );
    return row === undefined ? undefined : view(row);
  }

  async track(id: string, hold: Hold | Collection): Promise<void> {
    await this.db.transaction((sql) =>
      sql.query(
        `INSERT INTO flow_holds (invocation_id, hold_id, hold_json) VALUES ($1, $2, $3)
         ON CONFLICT (invocation_id, hold_id) DO NOTHING`,
        [id, hold.id, canonicalValue(hold)],
      ),
    );
  }

  async release(id: string, holdIds: readonly string[]): Promise<void> {
    if (holdIds.length === 0) {
      return;
    }
    await this.db.transaction((sql) =>
      sql.query("UPDATE flow_holds SET released = true WHERE invocation_id = $1 AND hold_id = ANY($2::text[])", [
        id,
        [...holdIds],
      ]),
    );
  }

  async holds(id: string): Promise<(Hold | Collection)[]> {
    const rows = await this.db.transaction((sql) =>
      sql.query<{ hold_json: string }>(
        "SELECT hold_json FROM flow_holds WHERE invocation_id = $1 AND NOT released ORDER BY hold_id",
        [id],
      ),
    );
    return rows.map((r) => decodeHold(r.hold_json));
  }
}
