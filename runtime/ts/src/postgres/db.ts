import { NolosInternalError } from "../errors.js";

/** Runs statements inside one transaction. */
export interface Sql {
  /** One statement with `$1`-style parameters; the rows it returns. */
  query<R extends object = Record<string, unknown>>(text: string, params?: readonly unknown[]): Promise<R[]>;
}

/** A Postgres database, through `pg` or PGlite. */
export interface Db {
  /**
   * Runs `fn` in one `SERIALIZABLE` transaction (ADR-0035). On a serialization failure or a
   * deadlock it rolls back, calls `onRetry`, and runs `fn` again, up to `attempts` times.
   */
  transaction<T>(fn: (sql: Sql) => Promise<T>, onRetry?: () => void): Promise<T>;
  /** Runs a script of several statements, outside any transaction. */
  exec(script: string): Promise<void>;
}

/** How many times a transaction runs before a serialization failure is given up on. */
export const ATTEMPTS = 8;

/** A serialization failure (`40001`) or a deadlock (`40P01`): safe to retry. */
export function isRetryable(e: unknown): boolean {
  const code = (e as { code?: unknown } | null)?.code;
  return code === "40001" || code === "40P01";
}

async function retrying<T>(
  attempt: () => Promise<T>,
  onRetry: (() => void) | undefined,
): Promise<T> {
  for (let n = 1; ; n += 1) {
    try {
      return await attempt();
    } catch (e) {
      if (!isRetryable(e) || n >= ATTEMPTS) {
        throw e;
      }
      onRetry?.();
      // Back off a little more each time, so competing transactions spread out.
      await new Promise((r) => setTimeout(r, n * 3));
    }
  }
}

/** What `pg`'s `Pool` offers, by shape, so `pg` stays an optional dependency. */
export interface PgPool {
  connect(): Promise<PgClient>;
}

/** What a `pg` client offers. */
export interface PgClient {
  query(text: string, params?: unknown[]): Promise<{ rows: object[] }>;
  release(error?: Error): void;
}

/** A `Db` over a `pg` connection pool: transactions really run concurrently. */
export function pgDb(pool: PgPool): Db {
  return {
    async transaction<T>(fn: (sql: Sql) => Promise<T>, onRetry?: () => void): Promise<T> {
      return retrying(async () => {
        const client = await pool.connect();
        let broken: Error | undefined;
        try {
          await client.query("BEGIN ISOLATION LEVEL SERIALIZABLE");
          const sql: Sql = {
            query: async <R extends object>(text: string, params: readonly unknown[] = []) =>
              (await client.query(text, [...params])).rows as R[],
          };
          try {
            const result = await fn(sql);
            await client.query("COMMIT");
            return result;
          } catch (e) {
            await client.query("ROLLBACK").catch((rollback: unknown) => {
              broken = rollback instanceof Error ? rollback : new Error(String(rollback));
            });
            throw e;
          }
        } finally {
          client.release(broken);
        }
      }, onRetry);
    },
    async exec(script: string): Promise<void> {
      const client = await pool.connect();
      try {
        await client.query(script);
      } finally {
        client.release();
      }
    },
  };
}

/** What PGlite offers, by shape. */
export interface PGliteLike {
  query<R>(text: string, params?: unknown[]): Promise<{ rows: R[] }>;
  exec(script: string): Promise<unknown>;
}

/**
 * A `Db` over PGlite, Postgres in WebAssembly: one connection, so transactions take turns. Used
 * by `npm test`, where no database server runs (ADR-0035).
 */
export function pgliteDb(db: PGliteLike): Db {
  let turn: Promise<unknown> = Promise.resolve();
  const exclusive = <T>(fn: () => Promise<T>): Promise<T> => {
    const next = turn.then(fn);
    turn = next.catch(() => undefined);
    return next;
  };
  return {
    async transaction<T>(fn: (sql: Sql) => Promise<T>, onRetry?: () => void): Promise<T> {
      return retrying(
        () =>
          exclusive(async () => {
            await db.query("BEGIN ISOLATION LEVEL SERIALIZABLE");
            const sql: Sql = {
              query: async <R extends object>(text: string, params: readonly unknown[] = []) =>
                (await db.query<R>(text, [...params])).rows,
            };
            try {
              const result = await fn(sql);
              await db.query("COMMIT");
              return result;
            } catch (e) {
              await db.query("ROLLBACK");
              throw e;
            }
          }),
        onRetry,
      );
    },
    async exec(script: string): Promise<void> {
      await exclusive(() => db.exec(script));
    },
  };
}

/** A `CHECK` the ledger should have made impossible to break is an internal error. */
export function internal(e: unknown): unknown {
  const err = e as { code?: unknown; message?: unknown } | null;
  if (err?.code === "23514" || err?.code === "P0001") {
    return new NolosInternalError(`the database refused it: ${String(err.message)}`);
  }
  return e;
}
