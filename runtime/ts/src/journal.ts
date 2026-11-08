import { createHash } from "node:crypto";

import { Clock, systemClock } from "./clock.js";
import { canonicalize, JsonValue } from "./jcs.js";

/** The `prevHash` of the first entry. */
export const GENESIS = "0".repeat(64);

/** One journal entry. */
export interface JournalEntry {
  readonly seq: number;
  readonly prevHash: string;
  readonly hash: string;
  readonly kind: string;
  readonly payload: JsonValue;
  /** Epoch milliseconds. */
  readonly createdAt: number;
}

/** SHA-256 of the canonical form of an entry's fields, in lowercase hex. */
export function hashEntry(e: Omit<JournalEntry, "hash">): string {
  const canonical = canonicalize({
    seq: e.seq,
    prevHash: e.prevHash,
    kind: e.kind,
    payload: e.payload,
    createdAt: e.createdAt,
  });
  return createHash("sha256").update(canonical, "utf8").digest("hex");
}

/**
 * An append-only, hash-chained audit log (`07` §1, ADR-0034 decision 10). Each entry's hash
 * covers the previous one's, so changing any entry breaks every hash after it.
 */
export class Journal {
  private readonly log: JournalEntry[] = [];

  constructor(private readonly clock: Clock = systemClock) {}

  /** Appends an entry. A payload with a `Pin` anywhere throws, and nothing is appended. */
  emit(kind: string, payload: JsonValue): JournalEntry {
    const last = this.log.at(-1);
    const fields = {
      seq: this.log.length,
      prevHash: last?.hash ?? GENESIS,
      kind,
      payload,
      createdAt: this.clock.now(),
    };
    const entry = Object.freeze({ ...fields, hash: hashEntry(fields) });
    this.log.push(entry);
    return entry;
  }

  /** Every entry, in order. */
  entries(): readonly JournalEntry[] {
    return this.log;
  }

  /** The index of the first entry that does not chain, or `undefined` if all do. */
  static verify(entries: readonly JournalEntry[]): number | undefined {
    let prev = GENESIS;
    for (const [i, e] of entries.entries()) {
      if (e.seq !== i || e.prevHash !== prev || hashEntry(e) !== e.hash) {
        return i;
      }
      prev = e.hash;
    }
    return undefined;
  }
}
