// The callback handler (P1.3; ADR-0062 D8–D15, ADR-0068 decision 5). A rail's asynchronous
// report reaches `rt.callbacks.handle(binding, req)`. It is checked, read, recorded and answered.
// A callback is a hint, never evidence (D12):
// - recording it makes its key's reconciliation due now, in the same transaction;
// - acting on it, after the answer, does nothing but lookups. Each lookup's answer goes through
//   the rules that already hold. A callback that contradicts a final answer causes one lookup,
//   which reports to the `ReportLog` (P1.4). An authenticated `Committed` callback about a
//   collection whose deposit is missing causes one lookup, and the deposit is recorded only if
//   the lookup confirms it.
// An event recorded but not acted on, because of a crash, is acted on by the scheduler's next
// pass (`resume`). Every step is idempotent.

import { createHash } from "node:crypto";

import { defaultScale } from "./amount.js";
import type { CallbackRequest } from "./callback-auth.js";
import { finalFate } from "./contradictions.js";
import { invariant } from "./errors.js";
import type { Ledger } from "./ledger.js";
import type { JournalSink, RailClient } from "./runtime.js";
import type { DeferStore, StoredCallback } from "./scheduler.js";
import { parseMajor } from "./wire.js";
import type { Clock } from "./clock.js";

/** The answer to the rail (D14), and the acting it started, for a host or a test to await. */
export interface CallbackAnswer {
  readonly status: 200 | 400 | 401 | 404;
  /** Settles once the recorded callbacks are acted on. Never rejects; failures are retried. */
  readonly acted: Promise<void>;
}

/** `rt.callbacks`. */
export interface CallbackHandler {
  /** Handles one callback to `binding` (D8): checks, reads and records it, then answers. */
  handle(binding: string, req: CallbackRequest): Promise<CallbackAnswer>;
  /** Acts on every recorded callback not acted on yet, oldest first. */
  resume(): Promise<void>;
}

/** What the handler works with. */
export interface CallbackOptions {
  readonly rails: object;
  readonly store: DeferStore | undefined;
  readonly ledger: Ledger;
  readonly journal: JournalSink;
  readonly clock: Clock;
}

/** The kinds of journal entries the handler writes. */
export const CALLBACK_REJECTED = "callback_rejected";
export const CALLBACK_UNKNOWN_KEY = "callback_unknown_key";
/** A callback already recorded: answered 200, changes nothing, but leaves a trace (ADR-0069). */
export const CALLBACK_REPEATED = "callback_repeated";

const done: Promise<void> = Promise.resolve();

/** The handler over `o`. */
export function callbackHandler(o: CallbackOptions): CallbackHandler {
  const client = (binding: string): RailClient | undefined => (o.rails as Record<string, RailClient | undefined>)[binding];
  const store = (): DeferStore => {
    invariant(o.store !== undefined, "callbacks need a durable defer store: createRuntime({ callbackStore }) (ADR-0068)");
    return o.store;
  };
  let running: Promise<void> | undefined;

  const actOn = async (e: StoredCallback): Promise<void> => {
    const c = client(e.binding);
    const reader = c?.callbacks;
    const k = await o.ledger.keyHold(e.binding, e.key);
    if (c === undefined || reader === undefined || k === undefined) return;
    const op = reader.op(k.kind);
    if (op === undefined) return;
    const reference = e.reference === "" ? undefined : e.reference;
    const final = finalFate(k.state);
    if (final !== undefined && e.fate !== "Unknown" && e.fate !== final) {
      // P1.4: the lookup's answer, not the callback, is what the report log checks.
      await c.status(reader.probe(k.holdId, e.key, op, k.amount, reference));
      return;
    }
    if (!e.authenticated || k.kind !== "collection" || e.fate !== "Committed" || e.amount === undefined || reference === undefined) return;
    if (await o.ledger.depositRecorded(e.binding, reference)) return;
    const scale = defaultScale(k.amount.currency);
    const said = parseMajor(e.amount, scale);
    const hold = k.amount.minor * 10n ** BigInt(scale - k.amount.scale);
    if (said === undefined || said !== hold) return;
    // D12: recorded only when a lookup confirms the key committed that amount.
    const out = await c.status(reader.probe(k.holdId, e.key, op, k.amount, reference));
    if (out.tag === "Committed") {
      await o.ledger.recordDeposit(e.binding, reference, k.amount, e.key);
    }
  };

  const resume = async (): Promise<void> => {
    if (o.store === undefined) return;
    for (const e of await o.store.unactedCallbacks()) {
      await actOn(e);
      await o.store.markCallbackActed(e.id);
    }
  };

  /** One acting pass at a time; a later caller waits for the next one. */
  const act = (): Promise<void> => {
    const next = (running ?? done).then(resume, resume);
    running = next.catch(() => undefined);
    return running;
  };

  return {
    async handle(binding, req) {
      const reader = client(binding)?.callbacks;
      if (reader === undefined) return { status: 404, acted: done };
      // The entry is written before the rail is answered: on a journal that writes in its own
      // transaction (`PostgresJournal`), the answer waits for it.
      const reject = async (status: 400 | 401, reason: string): Promise<CallbackAnswer> => {
        await o.journal.emit(CALLBACK_REJECTED, { binding, reason });
        return { status, acted: done };
      };
      const now = o.clock.now();
      const why = reader.check(req, now);
      if (why !== undefined) return reject(401, why);
      let body: unknown;
      try {
        body = JSON.parse(req.body) as unknown;
      } catch {
        return reject(400, "unreadable");
      }
      const key = reader.key(req, body);
      if (key === undefined) return reject(400, "no_key");
      const k = await o.ledger.keyHold(binding, key);
      if (k === undefined) {
        // D14: a scanner learns nothing from the answer.
        await o.journal.emit(CALLBACK_UNKNOWN_KEY, { binding, key });
        return { status: 200, acted: done };
      }
      const read = reader.read(k.kind, body);
      if (read === undefined) return reject(400, "unreadable");
      const recorded = await store().recordCallback(
        {
          binding,
          key,
          status: read.status,
          fate: read.fate,
          reference: read.reference ?? "",
          ...(read.amount === undefined ? {} : { amount: read.amount }),
          bodyHash: createHash("sha256").update(req.body).digest("hex"),
          authenticated: reader.authenticated,
        },
        now,
      );
      if (recorded === "repeat") {
        // ADR-0069 decision 4: the rail's retry, or a replay only the dedupe stops (`mtls`).
        await o.journal.emit(CALLBACK_REPEATED, { binding, key });
        return { status: 200, acted: done };
      }
      return { status: 200, acted: act() };
    },
    resume: act,
  };
}
