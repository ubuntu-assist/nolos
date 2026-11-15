import { Amount } from "../amount.js";
import { Clock, systemClock } from "../clock.js";
import { invariant } from "../errors.js";
import { Abort, Reason, Receipt } from "../evidence.js";
import { Collection, Hold } from "../hold.js";
import { JsonValue } from "../jcs.js";
import { Ledger } from "../ledger.js";
import { DeferArm, DeferArms, Defers } from "../runtime.js";
import { Aborted, Committed } from "../outcome.js";
import { Db, Sql } from "./db.js";
import { PostgresJournal } from "./journal.js";
import { PostgresLedger } from "./ledger.js";

/** What a defer asks its binding about. */
/** What a defer asks its binding about (the same shape as `Defers` uses). */
export interface StoredProbe {
  readonly binding: string;
  readonly key: string;
  /** The hold, for a hold-bound probe. */
  readonly holdId?: string;
  /** The operation asked, for a hold-bound probe (ADR-0037). */
  readonly op?: string;
  /** The hold's amount, for a hold-bound probe. */
  readonly amount?: JsonValue;
  /** The rail's reference from an `Unknown` answer, if it gave one (ADR-0038). */
  readonly reference?: string;
}

/** What a status request found. */
export type Status = Committed<Receipt | JsonValue> | Aborted<Abort | Reason> | { readonly tag: "Unknown" };

/** Asks a rail binding about a probe: a network wait, outside any transaction (`07` §3). */
export interface StatusSource {
  status(probe: StoredProbe): Promise<Status>;
}

/** A value a defer captured: a hold or collection, or a Copy value. */
export type Captured = Hold | Collection | JsonValue;

/** One arm's first segment (the runtime's `DeferArm`). */
export type Arm = DeferArm;

/** A row a worker leased. */
export interface Leased {
  readonly id: string;
  readonly deferId: string;
  readonly probe: StoredProbe;
  readonly captured: string;
  readonly everyMs: number;
  readonly untilAt: number;
  readonly version: number;
}

/** What processing a leased row did. */
export type Processed = "done" | "running" | "rescheduled" | "lost" | "refused";

class LostLease extends Error {}

/** `captured` as JSON: holds by id, bigints and amounts tagged. */
function encode(captured: readonly unknown[]): string {
  return JSON.stringify(captured, (_, v: unknown) => {
    if (typeof v === "bigint") {
      return { $bigint: v.toString() };
    }
    if (v instanceof Amount) {
      return { $amount: v.toJSON() };
    }
    if (v !== null && typeof v === "object" && "kind" in v && (v.kind === "hold" || v.kind === "collection") && "id" in v) {
      return { $hold: (v as { id: string }).id };
    }
    return v;
  });
}

async function decode(sql: Sql, text: string): Promise<Captured[]> {
  const holds: Promise<void>[] = [];
  const out = JSON.parse(text, (_, v: unknown) => {
    if (v !== null && typeof v === "object") {
      const o = v as Record<string, unknown>;
      if (typeof o["$bigint"] === "string") {
        return BigInt(o["$bigint"]);
      }
      if (o["$amount"] !== undefined) {
        const a = o["$amount"] as { currency: string; minor: string; scale: number };
        return Amount.of(BigInt(a.minor), a.currency, a.scale);
      }
      if (typeof o["$hold"] === "string") {
        const slot: Record<string, unknown> = { id: o["$hold"] };
        holds.push(
          sql
            .query<{ kind: "hold" | "collection"; binding: string | null; currency: string; scale: number; amount: string; expires_at: string }>(
              `SELECT kind, binding, currency, scale, amount_minor::text AS amount, expires_at::text AS expires_at
               FROM holds WHERE id = $1`,
              [o["$hold"]],
            )
            .then(([row]) => {
              invariant(row !== undefined, `a defer captured an unknown hold ${String(o["$hold"])}`);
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
    }
    return v;
  }) as Captured[];
  await Promise.all(holds);
  return out;
}

/** Options of a {@link DeferScheduler}. */
export interface SchedulerOptions {
  readonly db: Db;
  readonly ledger: PostgresLedger;
  readonly status: StatusSource;
  readonly arms: Readonly<Record<string, DeferArms>>;
  readonly clock?: Clock;
  /** Required: a refused arm is journaled (ADR-0040). */
  readonly journal: PostgresJournal;
  /** Who this worker is; leases name it. */
  readonly workerId: string;
  /** How long a lease lasts, 30 s by default. */
  readonly leaseMs?: number;
}

/** Runs `defer reconcile` blocks durably, as `07` §3 says (ADR-0035). */
export class DeferScheduler implements Defers {
  private readonly clock: Clock;
  private readonly leaseMs: number;

  constructor(private readonly o: SchedulerOptions) {
    this.clock = o.clock ?? systemClock;
    this.leaseMs = o.leaseMs ?? 30_000;
  }

  /**
   * Step 1: writes the row in `ledger`'s transaction, the one that leaves the hold `Pending`.
   * `until` is clamped to `sentAt + retentionMs` when both are given, and the clamp journaled.
   */
  async schedule(
    ledger: Ledger,
    req: {
      readonly deferId: string;
      readonly probe: StoredProbe;
      readonly captured: readonly unknown[];
      readonly everyMs: number;
      readonly until: number;
      readonly sentAt?: number;
      readonly retentionMs?: number;
    },
  ): Promise<string> {
    invariant(this.o.arms[req.deferId] !== undefined, `no arms for defer ${req.deferId}`);
    invariant(Number.isSafeInteger(req.everyMs) && req.everyMs > 0, "`every` is a positive duration");
    invariant(ledger instanceof PostgresLedger, "a Postgres scheduler needs a PostgresLedger transaction");
    return ledger.withTransaction(async (_, sql) => {
      let until = req.until;
      if (req.sentAt !== undefined && req.retentionMs !== undefined && req.sentAt + req.retentionMs < until) {
        until = req.sentAt + req.retentionMs;
        await this.o.journal.emitIn(sql, "until_clamped", {
          defer: req.deferId,
          until: req.until,
          clampedTo: until,
        });
      }
      const [row] = await sql.query<{ n: string }>("SELECT nextval('ids')::text AS n");
      invariant(row !== undefined, "no id");
      const id = `d${row.n}`;
      const now = this.clock.now();
      await sql.query(
        `INSERT INTO defers (id, defer_id, state, probe_json, captured_json, every_ms, next_run_at, until_at, created_at)
         VALUES ($1, $2, 'scheduled', $3, $4, $5, $6, $7, $8)`,
        [id, req.deferId, JSON.stringify(req.probe), encode(req.captured), req.everyMs, now + req.everyMs, until, now],
      );
      return id;
    });
  }

  /** Step 2: leases up to `limit` due rows. No two workers lease the same row. */
  async lease(limit = 10): Promise<Leased[]> {
    const now = this.clock.now();
    const rows = await this.o.db.transaction((sql) =>
      sql.query<{ id: string; defer_id: string; probe_json: string; captured_json: string; every_ms: string; until_at: string; version: number }>(
        `UPDATE defers SET lease_owner = $1, lease_until = $2, version = version + 1
         WHERE id IN (
           SELECT id FROM defers
           WHERE state = 'scheduled' AND next_run_at <= $3 AND (lease_until IS NULL OR lease_until < $3)
           ORDER BY next_run_at, id LIMIT $4 FOR UPDATE SKIP LOCKED)
         RETURNING id, defer_id, probe_json, captured_json, every_ms::text AS every_ms,
                   until_at::text AS until_at, version`,
        [this.o.workerId, now + this.leaseMs, now, limit],
      ),
    );
    return rows
      .map((r) => ({
        id: r.id,
        deferId: r.defer_id,
        probe: JSON.parse(r.probe_json) as StoredProbe,
        captured: r.captured_json,
        everyMs: Number(r.every_ms),
        untilAt: Number(r.until_at),
        version: r.version,
      }))
      .sort((a, b) => (a.id < b.id ? -1 : 1));
  }

  /** Steps 3 and 4 for one leased row. */
  async process(row: Leased): Promise<Processed> {
    const arms = this.o.arms[row.deferId];
    invariant(arms !== undefined, `no arms for defer ${row.deferId}`);
    let arm: Arm;
    let payload: Receipt | Abort | Reason | JsonValue | undefined;
    if (this.clock.now() >= row.untilAt) {
      arm = arms.timeout;
    } else {
      const status = await this.o.status.status(row.probe);
      if (status.tag === "Unknown") {
        return this.reschedule(row);
      }
      arm = status.tag === "Committed" ? arms.committed : arms.aborted;
      payload = status.value;
    }
    const name = arm === arms.timeout ? "timeout" : arm === arms.committed ? "committed" : "aborted";
    try {
      return await this.o.ledger.withTransaction(async (tx, sql) => {
        const [now] = await sql.query<{ version: number; lease_owner: string | null }>(
          "SELECT version, lease_owner FROM defers WHERE id = $1 FOR UPDATE",
          [row.id],
        );
        if (now === undefined || now.version !== row.version || now.lease_owner !== this.o.workerId) {
          throw new LostLease();
        }
        const captured = await decode(sql, row.captured);
        // ADR-0040: a hold escalated before its arm ran (an interrupted invocation's, in the
        // window after this defer was scheduled) cannot be posted or voided. The arm does not
        // run; the row ends, once, with the refusal journaled against the escalation.
        const escalated = await this.escalatedCaptures(tx, sql, captured);
        if (escalated.length > 0) {
          await this.o.journal.emitIn(sql, "defer_refused", {
            defer: row.id,
            deferId: row.deferId,
            arm: name,
            reason: "hold_already_escalated",
            holds: escalated,
          });
          await sql.query(
            `UPDATE defers SET state = 'done', arm = $2, refused = true, lease_owner = NULL,
             lease_until = NULL, version = version + 1 WHERE id = $1`,
            [row.id, name],
          );
          return "refused";
        }
        const result = await arm(tx, captured, payload);
        const state = result === "continues" ? "running" : "done";
        await sql.query(
          `UPDATE defers SET state = $2, arm = $3, segment_index = 1, lease_owner = NULL, lease_until = NULL,
           version = version + 1 WHERE id = $1`,
          [row.id, state, name],
        );
        return state;
      });
    } catch (e) {
      if (e instanceof LostLease) {
        return "lost";
      }
      throw e;
    }
  }

  /** The captured holds and collections already `Escalated`, each with its open escalation. */
  private async escalatedCaptures(
    tx: PostgresLedger,
    sql: Sql,
    captured: readonly Captured[],
  ): Promise<{ holdId: string; escalation: string | null }[]> {
    const out: { holdId: string; escalation: string | null }[] = [];
    for (const c of captured) {
      const held = typeof c === "object" && c !== null && ((c as Hold).kind === "hold" || (c as Collection).kind === "collection");
      if (!held || (await tx.state(c as Hold | Collection)) !== "Escalated") {
        continue;
      }
      const id = (c as Hold | Collection).id;
      const [e] = await sql.query<{ id: string }>(
        "SELECT id FROM escalations WHERE ref_id = $1 AND status = 'open' ORDER BY created_at DESC, id DESC LIMIT 1",
        [id],
      );
      out.push({ holdId: id, escalation: e?.id ?? null });
    }
    return out;
  }

  private async reschedule(row: Leased): Promise<Processed> {
    const now = this.clock.now();
    const updated = await this.o.db.transaction((sql) =>
      sql.query(
        `UPDATE defers SET next_run_at = $2, lease_owner = NULL, lease_until = NULL, version = version + 1
         WHERE id = $1 AND version = $3 AND lease_owner = $4 RETURNING id`,
        [row.id, now + row.everyMs, row.version, this.o.workerId],
      ),
    );
    return updated.length === 1 ? "rescheduled" : "lost";
  }

  /** Leases and processes due rows, one at a time. */
  async runDue(limit = 10): Promise<Record<Processed, number>> {
    const counts: Record<Processed, number> = { done: 0, running: 0, rescheduled: 0, lost: 0, refused: 0 };
    for (const row of await this.lease(limit)) {
      counts[await this.process(row)] += 1;
    }
    return counts;
  }

  /** The state of a defer row, for tests and operators. */
  async row(
    id: string,
  ): Promise<{ state: string; arm: string | null; segmentIndex: number; nextRunAt: number; untilAt: number; refused: boolean }> {
    const [r] = await this.o.db.transaction((sql) =>
      sql.query<{ state: string; arm: string | null; segment_index: number; next_run_at: string; until_at: string; refused: boolean }>(
        `SELECT state, arm, segment_index, next_run_at::text AS next_run_at, until_at::text AS until_at, refused
         FROM defers WHERE id = $1`,
        [id],
      ),
    );
    invariant(r !== undefined, `no defer ${id}`);
    return {
      state: r.state,
      arm: r.arm,
      segmentIndex: r.segment_index,
      nextRunAt: Number(r.next_run_at),
      untilAt: Number(r.until_at),
      refused: r.refused,
    };
  }
}
