// `InMemoryLedger`'s side of resolving escalations (ADR-0058). Everything here runs inside one of
// the ledger's transactions, so a refusal rolls back whatever it did.
import { Amount } from "./amount.js";
import { Abort, HoldProbe, Receipt } from "./evidence.js";
import { HoldState } from "./hold.js";
import { JsonValue } from "./jcs.js";
import { Escalation } from "./ledger.js";
import {
  DepositView,
  EscalationRecord,
  EvidenceRef,
  HoldView,
  Proposal,
  ResolutionOutcome,
  ResolutionPlan,
  ResolutionRecord,
  ResolutionRefused,
  Subject,
} from "./resolution.js";

/** Plain data only: the ledger's state is copied with `structuredClone` to roll back. */
interface StoredAmount {
  readonly minor: bigint;
  readonly currency: string;
  readonly scale: number;
}

/** What the in-memory ledger keeps about each escalation, beside `Escalation`. */
export interface EscalationMeta {
  refId: string | null;
  payload: JsonValue;
  status: "open" | "resolved";
  createdAt: number;
  outcome?: ResolutionOutcome;
}

/** A recorded resolution. */
export interface StoredResolution {
  readonly target: string;
  readonly outcome: ResolutionOutcome;
  readonly evidence: EvidenceRef;
  readonly detail: JsonValue;
  readonly moved: StoredAmount | undefined;
  readonly approvers: readonly string[];
  readonly at: number;
}

/** The parts of the ledger's state resolution reads and writes. */
export interface ResolutionState {
  holds: Map<string, {
    kind: "hold" | "collection";
    state: HoldState;
    currency: string;
    scale: number;
    minor: bigint;
    source: string;
    binding?: string;
    key?: string;
    deposited: bigint;
  }>;
  escalations: Escalation[];
  meta: Map<string, EscalationMeta>;
  suspense: { currency: string; minor: bigint; escalation: string; originTx: number; status: "open" | "released"; destination?: string }[];
  unattributed: {
    id: string;
    binding: string;
    currency: string;
    minor: bigint;
    railRef: string;
    createdAt: number;
    status: "open" | "released";
    destination?: string;
  }[];
  deposits: Map<string, { collection?: string; attributed: { minor: bigint; currency: string; scale: number }; unattributed: { minor: bigint } }>;
  resolutions: Map<string, StoredResolution>;
  /** `kind|ref` of every piece of evidence used. */
  evidenceUsed: Set<string>;
  proposals: (Omit<Proposal, "evidence"> & { evidence: EvidenceRef })[];
}

const amount = (a: StoredAmount): Amount => Amount.of(a.minor, a.currency, a.scale);

function record(s: ResolutionState, e: Escalation): EscalationRecord {
  const m = s.meta.get(e.id);
  return {
    id: e.id,
    kind: e.kind,
    refId: m?.refId ?? null,
    payload: m?.payload ?? {},
    status: m?.status ?? "open",
    createdAt: m?.createdAt ?? 0,
    ...(m?.outcome === undefined ? {} : { outcome: m.outcome }),
  };
}

function unattributedRecord(s: ResolutionState, u: ResolutionState["unattributed"][number]): EscalationRecord {
  const outcome = s.resolutions.get(u.id)?.outcome;
  return {
    id: u.id,
    kind: "unattributed",
    refId: null,
    payload: { binding: u.binding, railRef: u.railRef, amount: { currency: u.currency, minor: u.minor.toString() } },
    status: u.status === "open" ? "open" : "resolved",
    createdAt: u.createdAt,
    ...(outcome === undefined ? {} : { outcome }),
  };
}

/** Every escalation and unattributed record, oldest first. */
export function escalationList(s: ResolutionState, status?: EscalationRecord["status"]): EscalationRecord[] {
  const all = [...s.escalations.map((e) => record(s, e)), ...s.unattributed.map((u) => unattributedRecord(s, u))];
  return all
    .map((r, i) => [r, i] as const)
    .sort(([a, i], [b, j]) => a.createdAt - b.createdAt || i - j)
    .map(([r]) => r)
    .filter((r) => status === undefined || r.status === status);
}

function holdView(s: ResolutionState, id: string): HoldView | undefined {
  const r = s.holds.get(id);
  if (r === undefined) {
    return undefined;
  }
  return {
    id,
    kind: r.kind,
    state: r.state,
    amount: Amount.of(r.minor, r.currency, r.scale),
    deposited: Amount.of(r.deposited, r.currency, r.scale),
    source: r.source,
    ...(r.binding === undefined ? {} : { binding: r.binding }),
    ...(r.key === undefined ? {} : { key: r.key }),
  };
}

/** What `target` is about. */
export function subject(s: ResolutionState, target: string): Subject | undefined {
  const u = s.unattributed.find((x) => x.id === target);
  if (u !== undefined) {
    return {
      kind: "unattributed",
      record: unattributedRecord(s, u),
      binding: u.binding,
      amount: Amount.of(u.minor, u.currency),
      railRef: u.railRef,
    };
  }
  const e = s.escalations.find((x) => x.id === target);
  if (e === undefined) {
    return undefined;
  }
  const rec = record(s, e);
  switch (e.kind) {
    case "hold":
    case "collection": {
      const hold = rec.refId === null ? undefined : holdView(s, rec.refId);
      return hold === undefined ? undefined : { kind: e.kind, record: rec, hold };
    }
    case "suspense": {
      const r = s.suspense.find((x) => x.escalation === e.id);
      return r === undefined
        ? undefined
        : { kind: "suspense", record: rec, amount: Amount.of(r.minor, r.currency), originTx: String(r.originTx) };
    }
    case "probe": {
      const p = rec.payload as { binding?: string; key?: string };
      return { kind: "probe", record: rec, binding: p.binding ?? "", key: p.key ?? "" };
    }
    case "exception": {
      const c = (e.context ?? {}) as { holdId?: string; cause?: string };
      const hold = c.holdId === undefined ? undefined : holdView(s, c.holdId);
      return hold === undefined ? undefined : { kind: "exception", record: rec, hold, cause: c.cause ?? "" };
    }
  }
}

/** The deposit `railRef` of `binding`, if recorded. */
export function depositView(s: ResolutionState, binding: string, railRef: string): DepositView | undefined {
  const d = s.deposits.get(`${binding}|${railRef}`);
  if (d === undefined) {
    return undefined;
  }
  const attributed = amount(d.attributed);
  return {
    binding,
    railRef,
    amount: Amount.of(d.attributed.minor + d.unattributed.minor, d.attributed.currency, d.attributed.scale),
    attributed,
    ...(d.collection === undefined ? {} : { holdId: d.collection }),
  };
}

/** The checks and the bookkeeping of `applyResolution`; `move` moves the money. */
export function applyResolution(
  s: ResolutionState,
  plan: ResolutionPlan,
  move: (from: string, to: string, currency: string, minor: bigint) => void,
): void {
  const used = `${plan.evidence.kind}|${plan.evidence.ref}`;
  if (s.resolutions.has(plan.target)) {
    throw new ResolutionRefused("already_resolved", `${plan.target} was already resolved`);
  }
  if (s.evidenceUsed.has(used)) {
    throw new ResolutionRefused("evidence_used", `${plan.evidence.kind} ${plan.evidence.ref} already resolved another escalation`);
  }
  const u = s.unattributed.find((x) => x.id === plan.target);
  const m = s.meta.get(plan.target);
  if ((u === undefined || u.status !== "open") && m?.status !== "open") {
    throw new ResolutionRefused("not_open", `${plan.target} is not open`);
  }
  if (plan.hold !== undefined) {
    const h = s.holds.get(plan.hold.id);
    if (h?.state !== "Escalated") {
      throw new ResolutionRefused("not_open", `${plan.hold.id} is ${h?.state ?? "unknown"}, not Escalated`);
    }
    h.state = plan.hold.to;
  }
  for (const mv of plan.moves) {
    move(mv.from, mv.to, mv.currency, mv.minor);
  }
  if (u !== undefined) {
    u.status = "released";
    if (plan.release !== undefined) {
      u.destination = plan.release;
    }
  } else if (m !== undefined) {
    m.status = "resolved";
    m.outcome = plan.outcome;
    const susp = s.suspense.find((x) => x.escalation === plan.target);
    if (susp !== undefined) {
      susp.status = "released";
      if (plan.release !== undefined) {
        susp.destination = plan.release;
      }
    }
  }
  if (plan.proposal !== undefined) {
    const p = s.proposals.find((x) => x.id === plan.proposal);
    if (p === undefined || p.status !== "open") {
      throw new ResolutionRefused("unknown_proposal", `proposal ${plan.proposal} is not open`);
    }
    const checker = plan.approvers[1];
    s.proposals[s.proposals.indexOf(p)] = { ...p, status: "approved", ...(checker === undefined ? {} : { checker }) };
  }
  s.evidenceUsed.add(used);
  s.resolutions.set(plan.target, {
    target: plan.target,
    outcome: plan.outcome,
    evidence: { kind: plan.evidence.kind, ref: plan.evidence.ref },
    detail: plan.detail,
    moved: plan.moved === undefined ? undefined : { minor: plan.moved.minor, currency: plan.moved.currency, scale: plan.moved.scale },
    approvers: [...plan.approvers],
    at: plan.at,
  });
}

/** The resolution of `target`, if it was resolved. */
export function resolutionOf(s: ResolutionState, target: string): ResolutionRecord | undefined {
  const r = s.resolutions.get(target);
  return r === undefined ? undefined : { ...r, moved: r.moved === undefined ? undefined : amount(r.moved) };
}

/** What an escalated hold's record says about its evidence, as `PostgresLedger` stores it. */
export function escalationPayload(evidence: Receipt | Abort | HoldProbe | undefined): Record<string, unknown> {
  if (evidence instanceof HoldProbe) {
    // Which lookup to ask when a person resolves it (ADR-0058).
    return {
      evidence: "probe",
      op: evidence.op,
      ...(evidence.reference === undefined ? {} : { reference: evidence.reference }),
    };
  }
  return { evidence: evidence instanceof Receipt ? "receipt" : evidence instanceof Abort ? "abort" : "none" };
}
