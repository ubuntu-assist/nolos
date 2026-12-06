// The in-memory ledger's key records (ADR-0024, ADR-0044, ADR-0064), apart from its class.

import type { KeyRecord } from "./resolution.js";

/** A key's write-ahead, as `InMemoryLedger` keeps it. */
export interface MemoryKey {
  hold: string;
  at: number;
  neverReceivedAt?: number;
  /** The first failure report under the key (A1′, ADR-0064). */
  firstAbortAt?: number;
}

/** A1′ (ADR-0064): records the first failure report on `k` at `at`, once. */
export function firstReport(
  k: MemoryKey | undefined,
  at: number,
): { holdId: string; firstAt: number; recorded: boolean } | undefined {
  if (k === undefined) {
    return undefined;
  }
  if (k.firstAbortAt !== undefined) {
    return { holdId: k.hold, firstAt: k.firstAbortAt, recorded: false };
  }
  k.firstAbortAt = at;
  return { holdId: k.hold, firstAt: at, recorded: true };
}

/** `k` as `ResolvingLedger.keyRecord` returns it. */
export function keyRecordOf(k: MemoryKey | undefined): KeyRecord | undefined {
  return k === undefined
    ? undefined
    : {
        holdId: k.hold,
        at: k.at,
        ...(k.neverReceivedAt === undefined ? {} : { neverReceivedAt: k.neverReceivedAt }),
        ...(k.firstAbortAt === undefined ? {} : { firstAbortAt: k.firstAbortAt }),
      };
}
