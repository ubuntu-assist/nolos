import type { HoldState } from "./hold.js";
import type { DepositResult, Escalation } from "./ledger.js";
import type { EscalationMeta, StoredResolution } from "./memory-resolution.js";
import type { MemoryKey } from "./memory-keys.js";
import type { Proposal } from "./resolution.js";

/** One leg of a double-entry transaction. */
export interface Entry {
  readonly tx: number;
  readonly account: string;
  readonly currency: string;
  readonly delta: bigint;
}

export interface HoldRecord {
  kind: "hold" | "collection";
  state: HoldState;
  currency: string;
  scale: number;
  minor: bigint;
  /** Where the funds go back to on `void` or `expire`. */
  source: string;
  expiry: number;
  binding?: string;
  key?: string;
  requestHash?: string;
  /** A collection's recorded deposit (ADR-0025). */
  deposited: bigint;
}

export interface Unattributed {
  id: string;
  binding: string;
  currency: string;
  minor: bigint;
  railRef: string;
  createdAt: number;
  status: "open" | "released";
  destination?: string;
}

export interface State {
  balances: Map<string, bigint>;
  entries: Entry[];
  holds: Map<string, HoldRecord>;
  /** By `binding|railRef`; `receivedAt` is when it was recorded (ADR-0073). */
  deposits: Map<string, DepositResult & { readonly receivedAt?: number }>;
  unattributed: Unattributed[];
  suspense: { currency: string; minor: bigint; escalation: string; originTx: number; status: "open" | "released"; destination?: string }[];
  escalations: Escalation[];
  /** Each escalation's record, as `07` §2 persists it (ADR-0058). */
  meta: Map<string, EscalationMeta>;
  resolutions: Map<string, StoredResolution>;
  evidenceUsed: Set<string>;
  proposals: Proposal[];
  /** The escalation of each escalated hold or collection. */
  escalationOf: Map<string, string>;
  /** `holdId|cause` of each reconciliation exception opened (ADR-0044 decision 6). */
  exceptions: Set<string>;
  /** `binding|key` → the hold it is bound to, and when the write-ahead bound it. */
  keys: Map<string, MemoryKey>;
  /** The page outbox (ADR-0065). */
  pages: { id: string; escalation: string; text: string; sent: boolean }[];
  next: number;
}
