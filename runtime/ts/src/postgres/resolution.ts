// `PostgresLedger`'s side of resolving escalations (ADR-0058), on the tables of `0010_resolution.sql`.
// Each function runs inside the ledger's transaction, so a refusal rolls back whatever it did.
import { Amount } from "../amount.js";
import { HoldState } from "../hold.js";
import { canonicalize, JsonValue } from "../jcs.js";
import { Escalation } from "../ledger.js";
import {
  DepositView,
  EscalationRecord,
  EvidenceKind,
  HoldView,
  KeyRecord,
  Proposal,
  ResolutionOutcome,
  ResolutionPlan,
  ResolutionRecord,
  ResolutionRefused,
  Subject,
} from "../resolution.js";
import { Sql } from "./db.js";

interface EscalationRow {
  id: string;
  kind: Escalation["kind"];
  ref_id: string | null;
  payload_json: string;
  status: "open" | "resolved";
  created_at: string;
  outcome: ResolutionOutcome | null;
}

interface UnattributedRow {
  id: string;
  binding: string;
  currency: string;
  minor: string;
  rail_ref: string;
  status: "open" | "released";
  created_at: string | null;
}

const ESCALATION = `id, kind, ref_id, payload_json, status, created_at::text AS created_at, outcome`;
const UNATTRIBUTED = `'u' || id::text AS id, binding, currency, amount_minor::text AS minor, rail_ref, status,
  created_at::text AS created_at`;

function escalationRecord(r: EscalationRow): EscalationRecord {
  return {
    id: r.id,
    kind: r.kind,
    refId: r.ref_id,
    payload: JSON.parse(r.payload_json) as JsonValue,
    status: r.status,
    createdAt: Number(r.created_at),
    ...(r.outcome === null ? {} : { outcome: r.outcome }),
  };
}

function unattributedRecord(r: UnattributedRow, outcome: ResolutionOutcome | undefined): EscalationRecord {
  return {
    id: r.id,
    kind: "unattributed",
    refId: null,
    payload: { binding: r.binding, railRef: r.rail_ref, amount: { currency: r.currency, minor: r.minor } },
    status: r.status === "open" ? "open" : "resolved",
    createdAt: Number(r.created_at ?? "0"),
    ...(outcome === undefined ? {} : { outcome }),
  };
}

/** The numeric id of an unattributed record's target, `u<id>`, if it is one. */
function unattributedId(target: string): string | undefined {
  return /^u[0-9]+$/.test(target) ? target.slice(1) : undefined;
}

/** Every escalation and unattributed record, oldest first. */
export async function escalationList(sql: Sql, status?: EscalationRecord["status"]): Promise<EscalationRecord[]> {
  const es = await sql.query<EscalationRow>(
    `SELECT ${ESCALATION} FROM escalations ORDER BY created_at, length(id), id`,
  );
  const us = await sql.query<UnattributedRow & { outcome: ResolutionOutcome | null }>(
    `SELECT ${UNATTRIBUTED}, (SELECT outcome FROM resolutions WHERE target = 'u' || u.id::text) AS outcome
     FROM unattributed u ORDER BY id`,
  );
  const all = [...es.map(escalationRecord), ...us.map((u) => unattributedRecord(u, u.outcome ?? undefined))];
  return all
    .map((r, i) => [r, i] as const)
    .sort(([a, i], [b, j]) => a.createdAt - b.createdAt || i - j)
    .map(([r]) => r)
    .filter((r) => status === undefined || r.status === status);
}

async function holdView(sql: Sql, id: string): Promise<HoldView | undefined> {
  const [r] = await sql.query<{
    kind: "hold" | "collection";
    state: HoldState;
    currency: string;
    scale: number;
    amount: string;
    deposited: string;
    source: string;
    binding: string | null;
    idem_key: string | null;
  }>(
    `SELECT kind, state, currency, scale, amount_minor::text AS amount, deposited_minor::text AS deposited,
       source, binding, idem_key FROM holds WHERE id = $1`,
    [id],
  );
  if (r === undefined) {
    return undefined;
  }
  return {
    id,
    kind: r.kind,
    state: r.state,
    amount: Amount.of(BigInt(r.amount), r.currency, r.scale),
    deposited: Amount.of(BigInt(r.deposited), r.currency, r.scale),
    source: r.source,
    // A hold's binding and key are set by its write-ahead; a collection has a binding from the start.
    ...(r.binding === null ? {} : { binding: r.binding }),
    ...(r.idem_key === null ? {} : { key: r.idem_key }),
  };
}

/** What `target` is about. */
export async function subject(sql: Sql, target: string): Promise<Subject | undefined> {
  const uid = unattributedId(target);
  if (uid !== undefined) {
    const [u] = await sql.query<UnattributedRow>(`SELECT ${UNATTRIBUTED} FROM unattributed WHERE id = $1`, [uid]);
    if (u === undefined) {
      return undefined;
    }
    const [res] = await sql.query<{ outcome: ResolutionOutcome }>("SELECT outcome FROM resolutions WHERE target = $1", [target]);
    return {
      kind: "unattributed",
      record: unattributedRecord(u, res?.outcome),
      binding: u.binding,
      amount: Amount.of(BigInt(u.minor), u.currency),
      railRef: u.rail_ref,
    };
  }
  const [e] = await sql.query<EscalationRow>(`SELECT ${ESCALATION} FROM escalations WHERE id = $1`, [target]);
  if (e === undefined) {
    return undefined;
  }
  const record = escalationRecord(e);
  switch (e.kind) {
    case "hold":
    case "collection": {
      const hold = e.ref_id === null ? undefined : await holdView(sql, e.ref_id);
      return hold === undefined ? undefined : { kind: e.kind, record, hold };
    }
    case "suspense": {
      const [s] = await sql.query<{ currency: string; minor: string; origin: string }>(
        "SELECT currency, amount_minor::text AS minor, origin_tx_id::text AS origin FROM suspense WHERE escalation_id = $1",
        [target],
      );
      return s === undefined
        ? undefined
        : { kind: "suspense", record, amount: Amount.of(BigInt(s.minor), s.currency), originTx: s.origin };
    }
    case "probe": {
      const p = record.payload as { binding?: string; key?: string };
      return { kind: "probe", record, binding: p.binding ?? "", key: p.key ?? "" };
    }
    case "exception": {
      const c = ((record.payload as { context?: { holdId?: string; cause?: string } }).context ?? {});
      const hold = c.holdId === undefined ? undefined : await holdView(sql, c.holdId);
      return hold === undefined ? undefined : { kind: "exception", record, hold, cause: c.cause ?? "" };
    }
  }
}

/** A key's write-ahead. */
export async function keyRecord(sql: Sql, binding: string, key: string): Promise<KeyRecord | undefined> {
  const [k] = await sql.query<{ hold_id: string; at: string; nr: string | null; fa: string | null }>(
    `SELECT hold_id, created_at::text AS at, never_received_at::text AS nr, first_abort_at::text AS fa
     FROM idem_keys WHERE binding = $1 AND key = $2`,
    [binding, key],
  );
  return k === undefined
    ? undefined
    : {
        holdId: k.hold_id,
        at: Number(k.at),
        ...(k.nr === null ? {} : { neverReceivedAt: Number(k.nr) }),
        ...(k.fa === null ? {} : { firstAbortAt: Number(k.fa) }),
      };
}

/** The deposit `railRef` of `binding`, if recorded. */
export async function depositView(sql: Sql, binding: string, railRef: string): Promise<DepositView | undefined> {
  const [d] = await sql.query<{ currency: string; amount: string; attributed: string; hold_id: string | null }>(
    `SELECT currency, amount_minor::text AS amount, attributed_minor::text AS attributed, hold_id
     FROM deposits WHERE binding = $1 AND rail_ref = $2`,
    [binding, railRef],
  );
  if (d === undefined) {
    return undefined;
  }
  return {
    binding,
    railRef,
    amount: Amount.of(BigInt(d.amount), d.currency),
    attributed: Amount.of(BigInt(d.attributed), d.currency),
    ...(d.hold_id === null ? {} : { holdId: d.hold_id }),
  };
}

/** The checks and the bookkeeping of `applyResolution`. */
export async function applyResolution(
  sql: Sql,
  plan: ResolutionPlan,
  ops: {
    move(from: string, to: string, currency: string, minor: bigint): Promise<void>;
    setState(id: string, state: HoldState): Promise<void>;
  },
): Promise<void> {
  // The hold first (ADR-0058 decision 7): a concurrent deposit sees it open or closed.
  if (plan.hold !== undefined) {
    const [h] = await sql.query<{ state: HoldState }>("SELECT state FROM holds WHERE id = $1 FOR UPDATE", [plan.hold.id]);
    if (h?.state !== "Escalated") {
      throw new ResolutionRefused("not_open", `${plan.hold.id} is ${h?.state ?? "unknown"}, not Escalated`);
    }
  }
  const uid = unattributedId(plan.target);
  const [open] =
    uid === undefined
      ? await sql.query<{ status: string }>("SELECT status FROM escalations WHERE id = $1 FOR UPDATE", [plan.target])
      : await sql.query<{ status: string }>("SELECT status FROM unattributed WHERE id = $1 FOR UPDATE", [uid]);
  if (open === undefined || open.status !== "open") {
    const done = await sql.query("SELECT 1 FROM resolutions WHERE target = $1", [plan.target]);
    throw done.length > 0
      ? new ResolutionRefused("already_resolved", `${plan.target} was already resolved`)
      : new ResolutionRefused("not_open", `${plan.target} is not open`);
  }
  const [a1, a2 = null] = plan.approvers;
  const inserted = await sql.query(
    `INSERT INTO resolutions (evidence_kind, evidence_ref, target, outcome, evidence_json, currency, moved_minor,
       approver_1, approver_2, resolved_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7::numeric, $8, $9, $10) ON CONFLICT DO NOTHING RETURNING target`,
    [
      plan.evidence.kind,
      plan.evidence.ref,
      plan.target,
      plan.outcome,
      canonicalize(plan.detail),
      plan.moved?.currency ?? null,
      plan.moved?.minor.toString() ?? null,
      a1,
      a2,
      plan.at,
    ],
  );
  if (inserted.length === 0) {
    const done = await sql.query("SELECT 1 FROM resolutions WHERE target = $1", [plan.target]);
    throw done.length > 0
      ? new ResolutionRefused("already_resolved", `${plan.target} was already resolved`)
      : new ResolutionRefused("evidence_used", `${plan.evidence.kind} ${plan.evidence.ref} already resolved another escalation`);
  }
  if (plan.hold !== undefined) {
    await ops.setState(plan.hold.id, plan.hold.to);
  }
  for (const m of plan.moves) {
    await ops.move(m.from, m.to, m.currency, m.minor);
  }
  if (uid !== undefined) {
    await sql.query("UPDATE unattributed SET status = 'released', destination = $2 WHERE id = $1", [uid, plan.release ?? null]);
  } else {
    await sql.query(
      `UPDATE escalations SET status = 'resolved', evidence_kind = $2, evidence_ref = $3, approver_1 = $4,
         approver_2 = $5, resolved_at = $6, outcome = $7, evidence_json = $8 WHERE id = $1`,
      [plan.target, plan.evidence.kind, plan.evidence.ref, a1, a2, plan.at, plan.outcome, canonicalize(plan.detail)],
    );
    await sql.query(
      "UPDATE suspense SET status = 'released', destination = $2 WHERE escalation_id = $1",
      [plan.target, plan.release ?? null],
    );
  }
  if (plan.proposal !== undefined) {
    const done = await sql.query(
      "UPDATE escalation_proposals SET status = 'approved', checker = $2 WHERE id = $1 AND status = 'open' RETURNING id",
      [plan.proposal, a2],
    );
    if (done.length === 0) {
      throw new ResolutionRefused("unknown_proposal", `proposal ${plan.proposal} is not open`);
    }
  }
}

/** The resolution of `target`, if it was resolved. */
export async function resolutionOf(sql: Sql, target: string): Promise<ResolutionRecord | undefined> {
  const [r] = await sql.query<{
    kind: EvidenceKind;
    ref: string;
    outcome: ResolutionOutcome;
    evidence_json: string;
    currency: string | null;
    moved: string | null;
    approver_1: string;
    approver_2: string | null;
    at: string;
  }>(
    `SELECT evidence_kind AS kind, evidence_ref AS ref, outcome, evidence_json, currency, moved_minor::text AS moved,
       approver_1, approver_2, resolved_at::text AS at FROM resolutions WHERE target = $1`,
    [target],
  );
  if (r === undefined) {
    return undefined;
  }
  return {
    target,
    outcome: r.outcome,
    evidence: { kind: r.kind, ref: r.ref },
    detail: JSON.parse(r.evidence_json) as JsonValue,
    moved: r.currency === null || r.moved === null ? undefined : Amount.of(BigInt(r.moved), r.currency.trim()),
    approvers: r.approver_2 === null ? [r.approver_1] : [r.approver_1, r.approver_2],
    at: Number(r.at),
  };
}

interface ProposalRow {
  id: string;
  target: string;
  outcome: ResolutionOutcome;
  evidence_kind: EvidenceKind;
  evidence_ref: string;
  maker: string;
  checker: string | null;
  status: Proposal["status"];
  created_at: string;
}

const proposalOf = (r: ProposalRow): Proposal => ({
  id: r.id,
  target: r.target,
  outcome: r.outcome,
  evidence: { kind: r.evidence_kind, ref: r.evidence_ref },
  maker: r.maker,
  status: r.status,
  ...(r.checker === null ? {} : { checker: r.checker }),
  createdAt: Number(r.created_at),
});

const PROPOSAL = `id, target, outcome, evidence_kind, evidence_ref, maker, checker, status, created_at::text AS created_at`;

/** Stores a proposal; a second open one for the same target is refused by the database. */
export async function addProposal(sql: Sql, id: string, p: Omit<Proposal, "id" | "status">): Promise<Proposal> {
  const rows = await sql.query<ProposalRow>(
    `INSERT INTO escalation_proposals (id, target, outcome, evidence_kind, evidence_ref, maker, created_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT DO NOTHING RETURNING ${PROPOSAL}`,
    [id, p.target, p.outcome, p.evidence.kind, p.evidence.ref, p.maker, p.createdAt],
  );
  const [r] = rows;
  if (r === undefined) {
    throw new ResolutionRefused("proposal_open", `a proposal for ${p.target} is already waiting for a checker`);
  }
  return proposalOf(r);
}

export async function proposal(sql: Sql, id: string): Promise<Proposal | undefined> {
  const [r] = await sql.query<ProposalRow>(`SELECT ${PROPOSAL} FROM escalation_proposals WHERE id = $1`, [id]);
  return r === undefined ? undefined : proposalOf(r);
}

export async function proposalList(sql: Sql, status?: Proposal["status"]): Promise<Proposal[]> {
  const rows = await sql.query<ProposalRow>(
    `SELECT ${PROPOSAL} FROM escalation_proposals WHERE $1::text IS NULL OR status = $1
     ORDER BY created_at, length(id), id`,
    [status ?? null],
  );
  return rows.map(proposalOf);
}
