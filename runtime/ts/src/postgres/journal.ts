import { Clock, systemClock } from "../clock.js";
import { invariant } from "../errors.js";
import { canonicalize, JsonValue } from "../jcs.js";
import { GENESIS, hashEntry, JournalEntry } from "../journal.js";
import { Ledger } from "../ledger.js";
import type { JournalSink } from "../runtime.js";
import { Db, Sql } from "./db.js";
import { PostgresLedger } from "./ledger.js";

/**
 * The journal in the `journal` table of `07` §2: the same chain as `Journal` (ADR-0034), and an
 * entry can be written in the same transaction as what it records.
 */
export class PostgresJournal {
  constructor(
    private readonly db: Db,
    private readonly clock: Clock = systemClock,
  ) {}

  /** Appends an entry inside `sql`'s transaction. */
  async emitIn(sql: Sql, kind: string, payload: JsonValue): Promise<JournalEntry> {
    const canonical = canonicalize(payload);
    const [last] = await sql.query<{ seq: string; hash: string }>(
      // `journal.seq`, the bigint: an unqualified `seq` in ORDER BY is the text alias, where "9" sorts
      // above "10", so the 12th entry took seq 10 again (found by differential testing, P2).
      "SELECT seq::text AS seq, hash FROM journal ORDER BY journal.seq DESC LIMIT 1 FOR UPDATE",
    );
    const fields = {
      seq: last === undefined ? 0 : Number(last.seq) + 1,
      prevHash: last?.hash ?? GENESIS,
      kind,
      payload: JSON.parse(canonical) as JsonValue,
      createdAt: this.clock.now(),
    };
    const entry = Object.freeze({ ...fields, hash: hashEntry(fields) });
    await sql.query(
      "INSERT INTO journal (seq, prev_hash, hash, kind, payload_json, created_at) VALUES ($1, $2, $3, $4, $5, $6)",
      [entry.seq, entry.prevHash, entry.hash, kind, canonical, entry.createdAt],
    );
    return entry;
  }

  /** This journal in `ledger`'s transaction, if `ledger` is a `PostgresLedger` transaction's handle. */
  within(ledger: Ledger): JournalSink | undefined {
    const sql = ledger instanceof PostgresLedger ? ledger.transactionSql() : undefined;
    return sql === undefined ? undefined : { emit: (kind, payload) => this.emitIn(sql, kind, payload) };
  }

  /** Appends an entry in its own transaction. */
  async emit(kind: string, payload: JsonValue): Promise<JournalEntry> {
    return this.db.transaction((sql) => this.emitIn(sql, kind, payload));
  }

  /** Every entry, in order, as stored: check them with `Journal.verify`. */
  async entries(): Promise<JournalEntry[]> {
    const rows = await this.db.transaction((sql) =>
      sql.query<{ seq: string; prev_hash: string; hash: string; kind: string; payload_json: string; created_at: string }>(
        "SELECT seq::text AS seq, prev_hash, hash, kind, payload_json, created_at::text AS created_at FROM journal ORDER BY journal.seq",
      ),
    );
    return rows.map((r) => {
      const createdAt = Number(r.created_at);
      invariant(Number.isSafeInteger(createdAt), "a journal time is integer milliseconds");
      return {
        seq: Number(r.seq),
        prevHash: r.prev_hash,
        hash: r.hash,
        kind: r.kind,
        payload: JSON.parse(r.payload_json) as JsonValue,
        createdAt,
      };
    });
  }
}
