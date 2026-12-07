// Defer rows on Postgres (`07` §2–§3, ADR-0035, ADR-0044): the `defers` table, one
// `checkpoints` row per running arm, `defer_holds` and the arm's `outbox` rows. Every write goes
// through a ledger transaction's `sql`, and every update of a row requires the version its lease
// set, so a worker whose lease was taken over changes nothing.

import { Amount } from "../amount.js";
import { Clock } from "../clock.js";
import { CheckpointData, DurableStore, OutboxEntry, SegmentWriter, StoredInvocation } from "../durable.js";
import { invariant } from "../errors.js";
import { Collection, Hold } from "../hold.js";
import { canonicalValue, decodeHold, decodeValue, encodeValue, LeaseLost } from "../invocations.js";
import type { JsonValue } from "../jcs.js";
import { Ledger } from "../ledger.js";
import type { JournalSink, StoredProbe } from "../runtime.js";
import { byScheduling } from "../scheduler.js";
import type { ArmName, CallbackEvent, DeferRow, DeferStore, DeferView, NewDefer, StoredCallback } from "../scheduler.js";
import * as callbacks from "./callbacks.js";
import { Db, Sql } from "./db.js";
import { PostgresJournal } from "./journal.js";
import { PostgresLedger } from "./ledger.js";

/** A value a defer captured: a hold or collection, or a Copy value. */
export type Captured = unknown;

const isHeld = (v: unknown): v is Hold | Collection =>
  typeof v === "object" && v !== null && ((v as Hold).kind === "hold" || (v as Collection).kind === "collection");

class Lost extends Error {}

/**
 * `captured` as JSON: holds and collections by id, every other value as [`encodeValue`] writes
 * a checkpoint's, so amounts, decimals, percents and bigints come back as they were. A
 * `JSON.stringify` replacer cannot do it: it sees an `Amount` only after its `toJSON`, as a
 * plain object, and an arm then got `{ currency, minor, scale }` back (found by differential
 * testing on PGlite, pilot precondition P2).
 */
function encode(captured: readonly unknown[]): string {
  const walk = (v: unknown): JsonValue => {
    if (isHeld(v)) {
      return { $hold: v.id };
    }
    if (Array.isArray(v)) {
      return v.map(walk);
    }
    if (v !== null && typeof v === "object" && Object.getPrototypeOf(v) === Object.prototype) {
      return Object.fromEntries(Object.entries(v as Record<string, unknown>).map(([k, x]) => [k, walk(x)]));
    }
    return encodeValue(v);
  };
  return JSON.stringify(captured.map(walk));
}

/** What [`encode`] wrote, each hold read back from the ledger. */
async function decode(sql: Sql, text: string): Promise<Captured[]> {
  const holds: Promise<void>[] = [];
  const walk = (j: JsonValue): unknown => {
    if (Array.isArray(j)) {
      return j.map(walk);
    }
    if (j === null || typeof j !== "object") {
      return j;
    }
    const o = j as { readonly [k: string]: JsonValue };
    const id = o["$hold"];
    if (typeof id === "string") {
      const slot: Record<string, unknown> = { id };
      holds.push(
        sql
          .query<{ kind: "hold" | "collection"; binding: string | null; currency: string; scale: number; amount: string; expires_at: string }>(
            `SELECT kind, binding, currency, scale, amount_minor::text AS amount, expires_at::text AS expires_at
             FROM holds WHERE id = $1`,
            [id],
          )
          .then(([row]) => {
            invariant(row !== undefined, `a defer captured an unknown hold ${id}`);
            Object.assign(slot, {
              kind: row.kind,
              amount: Amount.of(BigInt(row.amount), row.currency, row.scale),
              expiry: Number(row.expires_at),
              ...(row.binding === null || row.kind === "hold" ? {} : { binding: row.binding }),
            });
            Object.freeze(slot);
          }),
      );
      return slot;
    }
    if (Object.keys(o).some((k) => k.startsWith("$"))) {
      return decodeValue(j);
    }
    return Object.fromEntries(Object.entries(o).map(([k, x]) => [k, walk(x)]));
  };
  const out = (JSON.parse(text) as JsonValue[]).map(walk);
  await Promise.all(holds);
  return out;
}

interface LeasedRow {
  id: string;
  defer_id: string;
  probe_json: string;
  captured_json: string;
  every_ms: string;
  until_at: string;
  version: number;
  state: "scheduled" | "running" | "done";
  arm: ArmName | null;
}

/** The `DeferStore` of a Postgres database (ADR-0044 decision 3). */
export class PostgresDeferStore implements DeferStore {
  constructor(
    private readonly db: Db,
    private readonly ledger: PostgresLedger,
    private readonly journal: PostgresJournal,
  ) {}

  async recordCallback(e: CallbackEvent, now: number): Promise<"new" | "repeat"> {
    return callbacks.recordCallback(this.db, e, now);
  }

  async unactedCallbacks(): Promise<StoredCallback[]> {
    return callbacks.unactedCallbacks(this.db);
  }

  async markCallbackActed(id: string): Promise<void> {
    await callbacks.markCallbackActed(this.db, id);
  }

  async insert(ledger: Ledger, row: NewDefer): Promise<string> {
    invariant(ledger instanceof PostgresLedger, "a Postgres scheduler needs a PostgresLedger transaction");
    return ledger.withTransaction(async (_, sql) => {
      const [n] = await sql.query<{ n: string }>("SELECT nextval('ids')::text AS n");
      invariant(n !== undefined, "no id");
      const id = `d${n.n}`;
      await sql.query(
        // D15: a callback that came before the row exists makes it due at once.
        `INSERT INTO defers (id, defer_id, state, probe_json, captured_json, every_ms, next_run_at, until_at, created_at)
         VALUES ($1, $2, 'scheduled', $3, $4, $5,
                 CASE WHEN EXISTS (SELECT 1 FROM callback_events WHERE binding = $9 AND key = $10)
                      THEN least($8::bigint, $6::bigint) ELSE $6::bigint END,
                 $7, $8)`,
        [id, row.deferId, JSON.stringify(row.probe), encode(row.captured), row.everyMs, row.nextRunAt, row.untilAt, row.now, row.probe.binding, row.probe.key],
      );
      return id;
    });
  }

  async lease(owner: string, now: number, leaseUntil: number, limit: number): Promise<DeferRow[]> {
    const rows = await this.db.transaction(async (sql) => {
      const leased = await sql.query<LeasedRow>(
        `UPDATE defers SET lease_owner = $1, lease_until = $2, version = version + 1
         WHERE id IN (
           SELECT id FROM defers
           -- Due at its next run or at \`until\`, whichever comes first (ADR-0046's note).
           WHERE (state = 'scheduled' AND (next_run_at <= $3 OR until_at <= $3)
                  AND (lease_until IS NULL OR lease_until < $3))
              OR (state IN ('running', 'done') AND lease_until < $3)
           ORDER BY next_run_at, length(id), id LIMIT $4 FOR UPDATE SKIP LOCKED)
         RETURNING id, defer_id, probe_json, captured_json, every_ms::text AS every_ms,
                   until_at::text AS until_at, version, state, arm`,
        [owner, leaseUntil, now, limit],
      );
      const out: DeferRow[] = [];
      for (const r of leased) {
        out.push(
          Object.freeze({
            id: r.id,
            deferId: r.defer_id,
            probe: JSON.parse(r.probe_json) as StoredProbe,
            captured: await decode(sql, r.captured_json),
            everyMs: Number(r.every_ms),
            untilAt: Number(r.until_at),
            version: r.version,
            state: r.state,
            ...(r.arm === null ? {} : { arm: r.arm }),
          }),
        );
      }
      return out;
    });
    return rows.sort(byScheduling);
  }

  async release(id: string, owner: string): Promise<boolean> {
    const rows = await this.db.transaction((sql) =>
      sql.query(
        `UPDATE defers SET lease_owner = NULL, lease_until = NULL, version = version + 1
         WHERE id = $1 AND state = 'done' AND lease_owner = $2 RETURNING id`,
        [id, owner],
      ),
    );
    return rows.length === 1;
  }

  async reschedule(row: DeferRow, owner: string, nextRunAt: number): Promise<boolean> {
    const updated = await this.db.transaction((sql) =>
      sql.query(
        `UPDATE defers SET next_run_at = $2, lease_owner = NULL, lease_until = NULL, version = version + 1
         WHERE id = $1 AND version = $3 AND lease_owner = $4 RETURNING id`,
        [row.id, nextRunAt, row.version, owner],
      ),
    );
    return updated.length === 1;
  }

  async locked<T>(
    row: DeferRow,
    owner: string,
    fn: (tx: Ledger, journal: JournalSink, refuse: (arm: ArmName) => Promise<void>) => Promise<T>,
  ): Promise<T | undefined> {
    try {
      return await this.ledger.withTransaction(async (tx, sql) => {
        const [now] = await sql.query<{ version: number; lease_owner: string | null }>(
          "SELECT version, lease_owner FROM defers WHERE id = $1 FOR UPDATE",
          [row.id],
        );
        if (now === undefined || now.version !== row.version || now.lease_owner !== owner) {
          throw new Lost();
        }
        const journal: JournalSink = { emit: (kind, payload) => this.journal.emitIn(sql, kind, payload) };
        return fn(tx, journal, async (arm) => {
          await sql.query(
            `UPDATE defers SET state = 'done', arm = $2, refused = true, lease_owner = NULL,
             lease_until = NULL, version = version + 1 WHERE id = $1`,
            [row.id, arm],
          );
        });
      });
    } catch (e) {
      if (e instanceof Lost) {
        return undefined;
      }
      throw e;
    }
  }

  run(row: DeferRow, owner: string, arm: ArmName, leaseMs: number, clock: Clock): DurableStore {
    return new ArmRun(this.db, this.ledger, this.journal, row, owner, arm, leaseMs, clock);
  }

  async get(id: string): Promise<DeferView> {
    const [r] = await this.db.transaction((sql) =>
      sql.query<{
        state: DeferView["state"];
        arm: ArmName | null;
        segment_index: number;
        next_run_at: string;
        until_at: string;
        refused: boolean;
        interrupted: boolean;
        stopped: boolean;
      }>(
        `SELECT state, arm, segment_index, next_run_at::text AS next_run_at, until_at::text AS until_at, refused, interrupted,
                stopped
         FROM defers WHERE id = $1`,
        [id],
      ),
    );
    invariant(r !== undefined, `no defer ${id}`);
    return Object.freeze({
      state: r.state,
      arm: r.arm,
      segmentIndex: r.segment_index,
      nextRunAt: Number(r.next_run_at),
      untilAt: Number(r.until_at),
      refused: r.refused,
      interrupted: r.interrupted,
      stopped: r.stopped,
    });
  }
}

/** One arm run over its row: the dispatcher's `DurableStore` (ADR-0044 decision 2). */
class ArmRun implements DurableStore {
  readonly owner = "defer" as const;
  /** The row's version this run last leased or wrote: each update requires it. */
  private version: number;

  constructor(
    private readonly db: Db,
    private readonly ledger: PostgresLedger,
    private readonly journal: PostgresJournal,
    private readonly row: DeferRow,
    private readonly worker: string,
    private readonly arm: ArmName,
    private readonly leaseMs: number,
    private readonly clock: Clock,
  ) {
    this.version = row.version;
  }

  async segment<T>(fn: (tx: Ledger, w: SegmentWriter, journal: JournalSink) => Promise<T>): Promise<T> {
    const id = this.row.id;
    const [out, version] = await this.ledger.withTransaction(async (tx, sql) => {
      // Recomputed on a serialization retry: only a commit moves this run's version.
      let v = this.version;
      const update = async (set: string, params: unknown[]) => {
        const rows = await sql.query<{ version: number }>(
          `UPDATE defers SET ${set}, version = version + 1
           WHERE id = $1 AND version = $2 AND lease_owner = $3 RETURNING version`,
          [id, v, this.worker, ...params],
        );
        if (rows.length !== 1) {
          throw new LeaseLost(id);
        }
        v = (rows[0] as { version: number }).version;
      };
      const lease = () => this.clock.now() + this.leaseMs;
      const w: SegmentWriter = {
        begin: async (_id, info) => {
          // ADR-0025 H3: the arm's first segment commits with the row's move to `running`.
          await update("state = 'running', arm = $4, ir_hash = $5, segment_index = 1, lease_until = $6", [
            this.arm,
            info.irHash,
            lease(),
          ]);
          return true;
        },
        claim: async () => {
          await update("lease_until = $4", [lease()]);
        },
        checkpoint: async (_id, cp) => {
          await sql.query("DELETE FROM checkpoints WHERE defer_row = $1", [id]);
          await sql.query(
            `INSERT INTO checkpoints (defer_row, segment_index, continuation_json, owned_json, created_at)
             VALUES ($1, $2, $3, '[]', $4)`,
            [id, cp.count, JSON.stringify(cp), this.clock.now()],
          );
          await update("segment_index = $4", [cp.count]);
        },
        finish: async (_id, state) => {
          // The segments the arm committed, this last one included.
          const [cp] = await sql.query<{ n: number }>("SELECT segment_index AS n FROM checkpoints WHERE defer_row = $1", [id]);
          await sql.query("DELETE FROM checkpoints WHERE defer_row = $1", [id]);
          // The lease stays until the outbox is sent (`release`): a crash before that leaves it
          // to lapse, and another worker sends what is left.
          // ADR-0048: `aborted` is an arm a failed split stopped.
          await update("state = 'done', segment_index = $4, stopped = $5", [(cp?.n ?? 0) + 1, state === "aborted"]);
        },
        track: async (_id, h) => {
          await sql.query(
            `INSERT INTO defer_holds (defer_row, hold_id, hold_json) VALUES ($1, $2, $3)
             ON CONFLICT (defer_row, hold_id) DO NOTHING`,
            [id, h.id, canonicalValue(h)],
          );
        },
        release: async (_id, ids) => {
          if (ids.length > 0) {
            await sql.query("UPDATE defer_holds SET released = true WHERE defer_row = $1 AND hold_id = ANY($2::text[])", [
              id,
              [...ids],
            ]);
          }
        },
        sms: async (_id, e) => {
          await sql.query("INSERT INTO outbox (defer_row, segment_n, idx, recipient, body) VALUES ($1, $2, $3, $4, $5)", [
            id,
            e.n,
            e.i,
            e.to,
            e.text,
          ]);
        },
      };
      const journal: JournalSink = { emit: (kind, payload) => this.journal.emitIn(sql, kind, payload) };
      return [await fn(tx, w, journal), v] as const;
    });
    this.version = version;
    return out;
  }

  async load(): Promise<StoredInvocation | undefined> {
    const [r] = await this.db.transaction((sql) =>
      sql.query<{ state: string; ir_hash: string | null; lease_owner: string | null; lease_until: string | null; continuation_json: string | null }>(
        `SELECT d.state, d.ir_hash, d.lease_owner, d.lease_until::text AS lease_until, c.continuation_json
         FROM defers d LEFT JOIN checkpoints c ON c.defer_row = d.id WHERE d.id = $1`,
        [this.row.id],
      ),
    );
    if (r === undefined) {
      return undefined;
    }
    return Object.freeze({
      flow: `${this.row.deferId}$${this.arm}`,
      argsHash: "",
      irHash: r.ir_hash ?? "",
      state: r.state === "done" ? "done" : "running",
      ...(r.lease_owner === null ? {} : { leaseOwner: r.lease_owner }),
      ...(r.lease_until === null ? {} : { leaseUntil: Number(r.lease_until) }),
      ...(r.continuation_json === null ? {} : { checkpoint: JSON.parse(r.continuation_json) as CheckpointData }),
    });
  }

  async takeOver(): Promise<boolean> {
    return false;
  }

  async abandon(): Promise<boolean> {
    // ADR-0044 decision 2: the arm fallback ends the row `done`, `interrupted`.
    return this.db.transaction(async (sql) => {
      const rows = await sql.query<{ version: number }>(
        `UPDATE defers SET state = 'done', interrupted = true, lease_owner = NULL, lease_until = NULL,
         version = version + 1 WHERE id = $1 AND version = $2 AND lease_owner = $3 RETURNING version`,
        [this.row.id, this.version, this.worker],
      );
      if (rows.length === 1) {
        await sql.query("DELETE FROM checkpoints WHERE defer_row = $1", [this.row.id]);
        this.version = (rows[0] as { version: number }).version;
      }
      return rows.length === 1;
    });
  }

  async holds(): Promise<(Hold | Collection)[]> {
    const rows = await this.db.transaction((sql) =>
      sql.query<{ hold_json: string }>(
        "SELECT hold_json FROM defer_holds WHERE defer_row = $1 AND NOT released ORDER BY length(hold_id), hold_id",
        [this.row.id],
      ),
    );
    const captured = this.row.captured.filter(isHeld);
    const made = rows.map((r) => decodeHold(r.hold_json)).filter((h) => !captured.some((c) => c.id === h.id));
    return [...captured, ...made];
  }

  async unsent(): Promise<OutboxEntry[]> {
    const rows = await this.db.transaction((sql) =>
      sql.query<{ segment_n: number; idx: number; recipient: string; body: string }>(
        `SELECT segment_n, idx, recipient, body FROM outbox
         WHERE defer_row = $1 AND sent_at IS NULL ORDER BY segment_n, idx`,
        [this.row.id],
      ),
    );
    return rows.map((r) => ({ n: r.segment_n, i: r.idx, to: r.recipient, text: r.body }));
  }

  async markSent(_id: string, n: number, i: number): Promise<void> {
    await this.db.transaction((sql) =>
      sql.query("UPDATE outbox SET sent_at = $4 WHERE defer_row = $1 AND segment_n = $2 AND idx = $3 AND sent_at IS NULL", [
        this.row.id,
        n,
        i,
        this.clock.now(),
      ]),
    );
  }
}
