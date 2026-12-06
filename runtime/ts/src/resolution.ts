// Resolving escalations (ADR-0058): a person closes an escalation inside the ledger, with
// evidence that decides the outcome, policy destinations and per-record maker-checker.
import { Amount } from "./amount.js";
import { Clock, systemClock } from "./clock.js";
import { Receipt } from "./evidence.js";
import { HoldState } from "./hold.js";
import { issueHoldProbe, issueProbe } from "./internal.js";
import { JsonValue } from "./jcs.js";
import { journalValue } from "./journal-value.js";
import { Escalation, Ledger } from "./ledger.js";
import type { JournalSink, RailClient } from "./runtime.js";

/** The kinds of evidence (`07` §2's `escalations.evidence_kind`). */
export type EvidenceKind = "final_status" | "statement_line" | "never_sent" | "deposit" | "internal_origin";

/**
 * Evidence as a person names it: a kind and a reference, never a status or an amount.
 * - `final_status`: `binding#key`; the runtime asks the rail's lookup at resolve time.
 * - `statement_line`: `binding#lineRef`; the line is read from the host's `StatementSource`.
 * - `never_sent`: `binding#key` (the runtime's own A4 record), or `hold:<id>` for a hold that
 *   never had a write-ahead or whose key belonged to another hold (`DuplicateKey`).
 * - `deposit`: `binding#railRef` of a deposit recorded for the collection.
 * - `internal_origin`: `<origin tx>:<escalation id>` of money escalated from our own ledger.
 */
export interface EvidenceRef {
  readonly kind: EvidenceKind;
  readonly ref: string;
}

/** What a resolution did: the λ-Nolos R-Human-\* rule whose side condition held. */
export type ResolutionOutcome =
  | "delivered"
  | "partially_delivered"
  | "refunded"
  | "received"
  | "not_received"
  | "released"
  | "attributed"
  | "closed";

/** One line of a rail's statement, as the host's statement source reads it. */
export interface StatementLine {
  readonly binding: string;
  readonly lineRef: string;
  readonly statementId: string;
  /** The idempotency key the line names, if any. */
  readonly key?: string;
  /** The rail's reference of the deposit the line names, if any. */
  readonly railRef?: string;
  readonly state: "committed" | "failed";
  readonly amount: Amount;
  /** When the rail says it happened, epoch milliseconds. */
  readonly at: number;
}

/** Where statement lines come from: the host's statement import. */
export interface StatementSource {
  line(binding: string, lineRef: string): Promise<StatementLine | undefined>;
}

/** The kinds of money released to a policy destination (`[escalation.destinations]`). */
export type DestinationKind = "suspense" | "unattributed" | "collection_received";

/** `nolos.toml`'s `[escalation]`: never the approver's choice (ADR-0058 decisions 5 and 6). */
export interface ResolutionPolicy {
  /**
   * Per currency, in minor units of its default scale: a resolution weighing more needs a
   * second approver. A currency with no threshold always needs one.
   */
  readonly secondApproverAbove: Readonly<Record<string, bigint>>;
  /** Per kind and currency, the house account (its id) the money is released to. */
  readonly destinations: Readonly<Partial<Record<DestinationKind, Readonly<Record<string, string>>>>>;
}

/** A hold or collection, as resolution sees it. */
export interface HoldView {
  readonly id: string;
  readonly kind: "hold" | "collection";
  readonly state: HoldState;
  readonly amount: Amount;
  readonly deposited: Amount;
  /** Where its funds go back to. */
  readonly source: string;
  readonly binding?: string;
  readonly key?: string;
}

/** A key's write-ahead. */
export interface KeyRecord {
  readonly holdId: string;
  readonly at: number;
  readonly neverReceivedAt?: number;
  /** When the rail first reported a failure under the key (A1′, ADR-0064). */
  readonly firstAbortAt?: number;
}

/** A recorded deposit. */
export interface DepositView {
  readonly binding: string;
  readonly railRef: string;
  readonly amount: Amount;
  readonly attributed: Amount;
  readonly holdId?: string;
}

/** A resolution, as recorded. */
export interface ResolutionRecord {
  readonly target: string;
  readonly outcome: ResolutionOutcome;
  /** As recorded: a closing's reference is prefixed with its target (see `resolve`). */
  readonly evidence: EvidenceRef;
  /** What the evidence said, for the record. */
  readonly detail: JsonValue;
  /** What the resolution moved (zero when nothing moves). */
  readonly moved: Amount | undefined;
  readonly approvers: readonly string[];
  readonly at: number;
}

/** An escalation or an unattributed record, as humans review it (`07` §1). */
export interface EscalationRecord {
  readonly id: string;
  readonly kind: Escalation["kind"] | "unattributed";
  /** The hold or collection it is about, if any. */
  readonly refId: string | null;
  readonly payload: JsonValue;
  readonly status: "open" | "resolved";
  readonly createdAt: number;
  /** The outcome, once resolved. */
  readonly outcome?: ResolutionOutcome;
}

/** A maker's resolution waiting for a checker. */
export interface Proposal {
  readonly id: string;
  readonly target: string;
  readonly outcome: ResolutionOutcome;
  readonly evidence: EvidenceRef;
  readonly maker: string;
  readonly status: "open" | "approved";
  readonly checker?: string;
  readonly createdAt: number;
}

/** What an escalation is about. */
export type Subject =
  | { readonly kind: "hold" | "collection"; readonly record: EscalationRecord; readonly hold: HoldView }
  | { readonly kind: "suspense"; readonly record: EscalationRecord; readonly amount: Amount; readonly originTx: string }
  | { readonly kind: "probe"; readonly record: EscalationRecord; readonly binding: string; readonly key: string }
  | { readonly kind: "exception"; readonly record: EscalationRecord; readonly hold: HoldView; readonly cause: string }
  | {
      readonly kind: "unattributed";
      readonly record: EscalationRecord;
      readonly binding: string;
      readonly amount: Amount;
      readonly railRef: string;
    };

/** One resolution, as a store applies it atomically. */
export interface ResolutionPlan {
  readonly target: string;
  readonly outcome: ResolutionOutcome;
  readonly evidence: EvidenceRef;
  readonly detail: JsonValue;
  /** The hold or collection's new state; it must be `Escalated`. */
  readonly hold?: { readonly id: string; readonly to: "Delivered" | "Refunded" | "Resolved" };
  /** Between raw accounts. */
  readonly moves: readonly { readonly from: string; readonly to: string; readonly currency: string; readonly minor: bigint }[];
  /** The raw account a suspense or unattributed record is released to. */
  readonly release?: string;
  readonly moved: Amount | undefined;
  readonly approvers: readonly string[];
  readonly at: number;
  /** The proposal it applies, if a checker approved one. */
  readonly proposal?: string;
}

/** What `InMemoryLedger` and `PostgresLedger` give the queue, besides `Ledger`. */
export interface ResolutionStore {
  escalationList(status?: EscalationRecord["status"]): Promise<EscalationRecord[]>;
  subject(target: string): Promise<Subject | undefined>;
  keyRecord(binding: string, key: string): Promise<KeyRecord | undefined>;
  depositView(binding: string, railRef: string): Promise<DepositView | undefined>;
  /**
   * In one transaction: refuses (`ResolutionRefused`) a target no longer open, a hold no longer
   * `Escalated` or evidence already used; else moves the money, sets the state, records the
   * resolution and closes the target (and the proposal).
   */
  applyResolution(plan: ResolutionPlan): Promise<void>;
  resolutionOf(target: string): Promise<ResolutionRecord | undefined>;
  addProposal(p: Omit<Proposal, "id" | "status">): Promise<Proposal>;
  proposal(id: string): Promise<Proposal | undefined>;
  proposalList(status?: Proposal["status"]): Promise<Proposal[]>;
}

/** A ledger that can resolve its escalations. */
export type ResolvingLedger = Ledger & ResolutionStore;

/** Why a resolution was refused; nothing moved. */
export class ResolutionRefused extends Error {
  constructor(
    readonly code:
      | "unknown_target"
      | "not_open"
      | "already_resolved"
      | "evidence_used"
      | "bad_reference"
      | "wrong_evidence"
      | "wrong_key"
      | "not_final"
      | "no_rail"
      | "no_line"
      | "contradiction"
      | "no_deposit_yet"
      | "no_destination"
      | "outcome_mismatch"
      | "hold_not_terminal"
      | "proposal_open"
      | "unknown_proposal"
      | "same_approver"
      | "evidence_changed",
    message: string,
  ) {
    super(message);
    this.name = "ResolutionRefused";
  }
}

/** What `resolve` or `approve` did. */
export type Resolved =
  | { readonly status: "resolved"; readonly resolution: ResolutionRecord }
  | { readonly status: "proposed"; readonly proposal: Proposal };

/** What `show` returns. */
export interface Shown {
  readonly record: EscalationRecord;
  readonly subject: JsonValue;
  readonly resolution?: ResolutionRecord;
  readonly proposals: readonly Proposal[];
}

/** What the evidence established. */
type Fact =
  | { readonly fate: "committed"; readonly amount: Amount | undefined; readonly railRef?: string; readonly detail: JsonValue }
  | { readonly fate: "failed"; readonly detail: JsonValue }
  | { readonly fate: "never_sent"; readonly detail: JsonValue }
  | { readonly fate: "deposit"; readonly detail: JsonValue }
  | { readonly fate: "internal"; readonly detail: JsonValue };

/** What `decide` derived: everything of a plan but its approvers. */
type Decision = Omit<ResolutionPlan, "approvers" | "at" | "proposal"> & {
  /** Compared with the maker-checker threshold; none for a plain probe. */
  readonly weight: Amount | undefined;
  readonly dispute?: JsonValue;
};

/** Everything the queue needs. */
export interface EscalationQueueOptions {
  readonly ledger: ResolvingLedger;
  readonly journal: JournalSink;
  readonly policy: ResolutionPolicy;
  /** The rail bindings, by full name, for `final_status` and finality. */
  readonly rails?: Readonly<Record<string, RailClient>>;
  readonly statements?: StatementSource;
  readonly clock?: Clock;
}

const OPEN_HOLD: readonly HoldState[] = ["Reserved", "Pending", "Escalated"];

/** `binding#rest`, split at the first `#`: binding names never contain one. */
function splitRef(ref: string): readonly [string, string] {
  const i = ref.indexOf("#");
  if (i <= 0 || i === ref.length - 1) {
    throw new ResolutionRefused("bad_reference", `\`${ref}\` is not \`binding#reference\``);
  }
  return [ref.slice(0, i), ref.slice(i + 1)];
}

/** `v` as plain JSON, amounts as `{ currency, minor, scale }` and bigints as strings. */
export const plain = (v: unknown): JsonValue =>
  JSON.parse(JSON.stringify(v, (_, x: unknown) => (typeof x === "bigint" ? x.toString() : x))) as JsonValue;

/** `v` as the journal has it, then as plain JSON, so it can be stored and compared. */
const json = (v: unknown): JsonValue => plain(journalValue(v));

/**
 * What humans use to review and resolve escalations (`07` §1, ADR-0058): `list`, `show`,
 * `resolve` and `approve`. The evidence decides the outcome; the caller states the outcome it
 * expects, and a mismatch is refused.
 */
export class EscalationQueue {
  private readonly clock: Clock;

  constructor(private readonly o: EscalationQueueOptions) {
    this.clock = o.clock ?? systemClock;
  }

  /** Every escalation and unattributed record, oldest first, optionally only those with `status`. */
  async list(status?: EscalationRecord["status"]): Promise<EscalationRecord[]> {
    return this.o.ledger.escalationList(status);
  }

  /** Every proposal, optionally only those with `status`. */
  async proposals(status?: Proposal["status"]): Promise<Proposal[]> {
    return this.o.ledger.proposalList(status);
  }

  /** One escalation: what it is about, its resolution and its proposals. */
  async show(target: string): Promise<Shown> {
    const s = await this.subject(target);
    const resolution = await this.o.ledger.resolutionOf(target);
    const proposals = (await this.o.ledger.proposalList()).filter((p) => p.target === target);
    const { record, ...about } = s;
    return {
      record,
      subject: plain(about),
      ...(resolution === undefined ? {} : { resolution }),
      proposals,
    };
  }

  /**
   * Resolves `target` with `evidence`, by `approver`. Above the policy's threshold it stores a
   * proposal and moves nothing; `approve` applies it. Retrying with the same evidence returns
   * what was recorded.
   */
  async resolve(req: {
    readonly target: string;
    readonly evidence: EvidenceRef;
    readonly expect: ResolutionOutcome;
    readonly approver: string;
  }): Promise<Resolved> {
    const done = await this.o.ledger.resolutionOf(req.target);
    if (done !== undefined) {
      return this.retried(done, req.evidence, req.expect);
    }
    const s = await this.subject(req.target);
    if (s.record.status !== "open") {
      throw new ResolutionRefused("not_open", `${req.target} is not open`);
    }
    const d = await this.decide(s, req.evidence);
    if (d.outcome !== req.expect) {
      throw new ResolutionRefused(
        "outcome_mismatch",
        `the evidence says ${d.outcome}, not ${req.expect}: nothing was resolved`,
      );
    }
    if (this.needsChecker(d.weight)) {
      const open = (await this.o.ledger.proposalList("open")).find((p) => p.target === req.target);
      if (open !== undefined) {
        if (open.maker === req.approver && open.evidence.kind === d.evidence.kind && open.evidence.ref === d.evidence.ref) {
          return { status: "proposed", proposal: open };
        }
        throw new ResolutionRefused("proposal_open", `proposal ${open.id} for ${req.target} is waiting for a checker`);
      }
      const proposal = await this.o.ledger.addProposal({
        target: req.target,
        outcome: d.outcome,
        evidence: d.evidence,
        maker: req.approver,
        createdAt: this.clock.now(),
      });
      return { status: "proposed", proposal };
    }
    return this.apply(d, [req.approver], undefined);
  }

  /** A checker approves proposal `id`: the evidence is validated again, then applied. */
  async approve(req: { readonly proposal: string; readonly approver: string }): Promise<Resolved> {
    const p = await this.o.ledger.proposal(req.proposal);
    if (p === undefined) {
      throw new ResolutionRefused("unknown_proposal", `no proposal ${req.proposal}`);
    }
    if (p.status === "approved") {
      const done = await this.o.ledger.resolutionOf(p.target);
      if (done !== undefined) {
        return { status: "resolved", resolution: done };
      }
    }
    if (p.maker === req.approver) {
      throw new ResolutionRefused("same_approver", `${req.approver} proposed ${p.id}; a different person must approve it`);
    }
    const s = await this.subject(p.target);
    const d = await this.decide(s, unprefixed(p.evidence, p.target));
    if (d.outcome !== p.outcome) {
      throw new ResolutionRefused(
        "evidence_changed",
        `the evidence now says ${d.outcome}, not the proposed ${p.outcome}: nothing was resolved`,
      );
    }
    return this.apply(d, [p.maker, req.approver], p.id);
  }

  // --- deciding --------------------------------------------------------------------------------

  private async subject(target: string): Promise<Subject> {
    const s = await this.o.ledger.subject(target);
    if (s === undefined) {
      throw new ResolutionRefused("unknown_target", `no escalation or unattributed record ${target}`);
    }
    return s;
  }

  private needsChecker(weight: Amount | undefined): boolean {
    if (weight === undefined) {
      return false;
    }
    const above = this.o.policy.secondApproverAbove[weight.currency];
    return above === undefined || weight.minor > above;
  }

  private retried(done: ResolutionRecord, evidence: EvidenceRef, expect: ResolutionOutcome): Resolved {
    const same = unprefixed(done.evidence, done.target);
    if (same.kind === evidence.kind && same.ref === evidence.ref && done.outcome === expect) {
      return { status: "resolved", resolution: done };
    }
    throw new ResolutionRefused("already_resolved", `${done.target} was already resolved: ${done.outcome}`);
  }

  private destination(kind: DestinationKind, currency: string): string {
    const id = this.o.policy.destinations[kind]?.[currency];
    if (id === undefined) {
      throw new ResolutionRefused("no_destination", `no \`[escalation.destinations]\` ${kind} account for ${currency}`);
    }
    return `account:${id}`;
  }

  /** Validates `evidence` for `s` and derives the outcome and its effect (ADR-0058 decision 1). */
  private async decide(s: Subject, evidence: EvidenceRef): Promise<Decision> {
    const fact = await this.fact(s, evidence);
    const base = { target: s.record.id, evidence, detail: fact.detail };
    switch (s.kind) {
      case "hold": {
        const h = s.hold;
        const n = h.amount;
        if (fact.fate === "committed") {
          const out = fact.amount ?? n;
          const binding = h.binding ?? "?";
          if (out.minor < n.minor) {
            return {
              ...base,
              outcome: "partially_delivered",
              hold: { id: h.id, to: "Delivered" },
              moves: [
                { from: `hold:${h.id}`, to: `outbound:${binding}`, currency: n.currency, minor: out.minor },
                { from: `hold:${h.id}`, to: h.source, currency: n.currency, minor: n.minor - out.minor },
              ],
              moved: n,
              weight: n,
            };
          }
          const dispute = out.minor > n.minor ? json({ holdId: h.id, held: n, committed: out, evidence }) : undefined;
          return {
            ...base,
            outcome: "delivered",
            hold: { id: h.id, to: "Delivered" },
            moves: [{ from: `hold:${h.id}`, to: `outbound:${binding}`, currency: n.currency, minor: n.minor }],
            moved: n,
            weight: n,
            ...(dispute === undefined ? {} : { dispute }),
          };
        }
        if (fact.fate === "failed" || fact.fate === "never_sent") {
          return {
            ...base,
            outcome: "refunded",
            hold: { id: h.id, to: "Refunded" },
            moves: [{ from: `hold:${h.id}`, to: h.source, currency: n.currency, minor: n.minor }],
            moved: n,
            weight: n,
          };
        }
        throw wrongKind(evidence, "a hold");
      }
      case "collection": {
        const h = s.hold;
        const dp = h.deposited;
        if (fact.fate === "committed" || fact.fate === "deposit") {
          if (dp.minor === 0n) {
            throw new ResolutionRefused(
              "no_deposit_yet",
              `the rail committed collection ${h.id}, but no deposit is recorded for it yet: resolve it once the deposit arrives`,
            );
          }
          const dest = this.destination("collection_received", dp.currency);
          return {
            ...base,
            outcome: "received",
            hold: { id: h.id, to: "Resolved" },
            moves: [{ from: `K:${h.binding ?? "?"}`, to: dest, currency: dp.currency, minor: dp.minor }],
            moved: dp,
            weight: dp,
          };
        }
        if (fact.fate === "failed" || fact.fate === "never_sent") {
          if (dp.minor > 0n) {
            throw new ResolutionRefused(
              "contradiction",
              `collection ${h.id} has a deposit of ${dp.toString()}, which contradicts the evidence that it failed: this is a reconciliation exception`,
            );
          }
          return { ...base, outcome: "not_received", hold: { id: h.id, to: "Resolved" }, moves: [], moved: undefined, weight: h.amount };
        }
        throw wrongKind(evidence, "a collection");
      }
      case "suspense": {
        if (fact.fate !== "internal") {
          throw wrongKind(evidence, "money in suspense");
        }
        const to = this.destination("suspense", s.amount.currency);
        return {
          ...base,
          outcome: "released",
          moves: [{ from: "suspense", to, currency: s.amount.currency, minor: s.amount.minor }],
          release: to,
          moved: s.amount,
          weight: s.amount,
        };
      }
      case "unattributed": {
        if (fact.fate !== "committed" || evidence.kind !== "statement_line") {
          throw wrongKind(evidence, "an unattributed record");
        }
        const to = this.destination("unattributed", s.amount.currency);
        return {
          ...base,
          outcome: "attributed",
          moves: [{ from: `K:${s.binding}`, to, currency: s.amount.currency, minor: s.amount.minor }],
          release: to,
          moved: s.amount,
          weight: s.amount,
        };
      }
      case "probe":
      case "exception": {
        if (fact.fate === "deposit" || fact.fate === "internal") {
          throw wrongKind(evidence, `a ${s.kind}`);
        }
        if (s.kind === "exception" && OPEN_HOLD.includes(s.hold.state)) {
          throw new ResolutionRefused(
            "hold_not_terminal",
            `exception ${s.record.id} closes once hold ${s.hold.id} is resolved; it is ${s.hold.state}`,
          );
        }
        // A closing moves nothing, so its evidence may also close the hold it is about: the
        // recorded reference is scoped to the closing.
        return {
          ...base,
          evidence: { kind: evidence.kind, ref: `${s.record.id}/${evidence.ref}` },
          outcome: "closed",
          moves: [],
          moved: undefined,
          weight: s.kind === "exception" ? s.hold.amount : undefined,
        };
      }
    }
  }

  /** What `evidence` establishes about `s`, or a refusal. */
  private async fact(s: Subject, evidence: EvidenceRef): Promise<Fact> {
    switch (evidence.kind) {
      case "final_status": {
        const [binding, key] = splitRef(evidence.ref);
        const hold = await this.boundHold(s, binding, key);
        return this.finalStatus(s, binding, key, hold);
      }
      case "statement_line": {
        const [binding, lineRef] = splitRef(evidence.ref);
        const line = await this.o.statements?.line(binding, lineRef);
        if (line === undefined || line.binding !== binding) {
          throw new ResolutionRefused("no_line", `the statements have no line ${lineRef} of ${binding}`);
        }
        const detail = json({ binding, lineRef, statementId: line.statementId, state: line.state, amount: line.amount, at: line.at, key: line.key, railRef: line.railRef });
        if (s.kind === "unattributed") {
          if (line.railRef !== s.railRef || binding !== s.binding || line.state !== "committed" || !line.amount.equals(s.amount)) {
            throw new ResolutionRefused("wrong_key", `line ${lineRef} does not name deposit ${s.railRef} of ${s.amount.toString()}`);
          }
          return { fate: "committed", amount: line.amount, detail };
        }
        if (line.key === undefined) {
          throw new ResolutionRefused("wrong_key", `line ${lineRef} names no idempotency key`);
        }
        await this.boundHold(s, binding, line.key);
        if (line.state === "committed") {
          return { fate: "committed", amount: line.amount, detail };
        }
        await this.failureFinal(binding, line.at, `line ${lineRef}`);
        return { fate: "failed", detail };
      }
      case "never_sent":
        return this.neverSent(s, evidence.ref);
      case "deposit": {
        const [binding, railRef] = splitRef(evidence.ref);
        const dep = await this.o.ledger.depositView(binding, railRef);
        if (s.kind !== "collection" || dep === undefined || dep.holdId !== s.hold.id || dep.attributed.minor === 0n) {
          throw new ResolutionRefused("wrong_key", `deposit ${evidence.ref} was not recorded for ${s.record.id}`);
        }
        return { fate: "deposit", detail: json(dep) };
      }
      case "internal_origin": {
        if (s.kind !== "suspense" || evidence.ref !== `${s.originTx}:${s.record.id}`) {
          throw new ResolutionRefused("wrong_key", `\`${evidence.ref}\` is not the origin of ${s.record.id}`);
        }
        return { fate: "internal", detail: json({ originTx: s.originTx, escalation: s.record.id }) };
      }
    }
  }

  /**
   * Checks that `binding#key` names the escalation's own request (ADR-0058 decision 3): bound by
   * a write-ahead to its hold, or a plain probe's own key.
   */
  private async boundHold(s: Subject, binding: string, key: string): Promise<HoldView | undefined> {
    if (s.kind === "probe") {
      if (s.binding !== binding || s.key !== key) {
        throw new ResolutionRefused("wrong_key", `${binding}#${key} is not the key of probe ${s.record.id}`);
      }
      return undefined;
    }
    if (s.kind !== "hold" && s.kind !== "collection" && s.kind !== "exception") {
      throw new ResolutionRefused("wrong_evidence", `a key is not evidence for ${s.kind} ${s.record.id}`);
    }
    const k = await this.o.ledger.keyRecord(binding, key);
    if (k === undefined || k.holdId !== s.hold.id) {
      throw new ResolutionRefused("wrong_key", `${binding}#${key} is not bound to ${s.hold.id} by a write-ahead`);
    }
    return s.hold;
  }

  private client(binding: string): RailClient {
    const c = this.o.rails?.[binding];
    if (c === undefined) {
      throw new ResolutionRefused("no_rail", `no rail client for ${binding}`);
    }
    return c;
  }

  /** A failure reported at `at` is final under the adapter's rule (A1, A1′; Q-R2). */
  private async failureFinal(binding: string, at: number, what: string): Promise<void> {
    const after = this.client(binding).finality?.abortFinalAfterMs;
    if (after !== undefined && this.clock.now() < at + after) {
      throw new ResolutionRefused("not_final", `${what} failed, but ${binding}'s failures are final only ${after} ms after`);
    }
  }

  private async finalStatus(s: Subject, binding: string, key: string, hold: HoldView | undefined): Promise<Fact> {
    const client = this.client(binding);
    let probe;
    if (hold === undefined) {
      probe = issueProbe<unknown>(binding, key);
    } else {
      const payload = s.record.payload as { op?: unknown; reference?: unknown };
      const ops = client.operations?.() ?? [];
      const op = typeof payload.op === "string" ? payload.op : ops.length === 1 ? ops[0] : undefined;
      if (op === undefined) {
        throw new ResolutionRefused(
          "no_rail",
          `which of ${binding}'s lookups to ask is not recorded for ${s.record.id}: use a statement line`,
        );
      }
      const reference = typeof payload.reference === "string" ? payload.reference : undefined;
      probe = issueHoldProbe(hold.id, binding, key, op, hold.amount, reference);
    }
    const out = await client.status(probe);
    const detail = (answer: string, amount?: Amount) => json({ binding, key, answer, amount, at: this.clock.now() });
    switch (out.tag) {
      case "Committed": {
        const amount = out.value instanceof Receipt ? out.value.amount : hold?.amount;
        return { fate: "committed", amount, detail: detail("committed", amount) };
      }
      case "Aborted": {
        const k = await this.o.ledger.keyRecord(binding, key);
        // From the first failure report when one is recorded (ADR-0064): later, so safer.
        await this.failureFinal(binding, k?.firstAbortAt ?? k?.at ?? this.clock.now(), `${binding}#${key}`);
        return { fate: "failed", detail: detail("aborted") };
      }
      case "Unknown":
        if (out.amountMismatch === true && out.committedAmount !== undefined) {
          return { fate: "committed", amount: out.committedAmount, detail: detail("committed", out.committedAmount) };
        }
        throw new ResolutionRefused(
          "not_final",
          out.notFound === true
            ? `${binding} found no request under ${key}; "not found" is never a failure: once it is final (A4), resolve with never_sent`
            : `${binding} cannot tell yet what happened under ${key}`,
        );
    }
  }

  /** `never_sent`: the runtime's own record, never a person's word (ADR-0044 decision 8). */
  private async neverSent(s: Subject, ref: string): Promise<Fact> {
    if (s.kind !== "hold" && s.kind !== "collection" && s.kind !== "exception") {
      throw wrongKind({ kind: "never_sent", ref }, `a ${s.kind}`);
    }
    const h = s.hold;
    if (ref.startsWith("hold:") && !ref.includes("#")) {
      if (ref !== `hold:${h.id}`) {
        throw new ResolutionRefused("wrong_key", `${ref} is not ${h.id}`);
      }
      if (h.key === undefined || h.binding === undefined) {
        return { fate: "never_sent", detail: json({ holdId: h.id, writeAhead: false }) };
      }
      const k = await this.o.ledger.keyRecord(h.binding, h.key);
      if (k !== undefined && k.holdId !== h.id) {
        return { fate: "never_sent", detail: json({ holdId: h.id, duplicateKey: h.key, boundTo: k.holdId }) };
      }
      throw new ResolutionRefused("wrong_evidence", `${h.id} was sent under ${h.binding}#${h.key}: name that key`);
    }
    const [binding, key] = splitRef(ref);
    await this.boundHold(s, binding, key);
    let k = await this.o.ledger.keyRecord(binding, key);
    if (k?.neverReceivedAt === undefined) {
      // A4: the runtime asks the rail itself, and records a final "not found" as it always does.
      const client = this.client(binding);
      const finality = client.finality;
      const ops = client.operations?.() ?? [];
      const payloadOp = (s.record.payload as { op?: unknown }).op;
      const op = typeof payloadOp === "string" ? payloadOp : ops.length === 1 ? ops[0] : undefined;
      if (finality !== undefined && op !== undefined) {
        const out = await client.status(issueHoldProbe(h.id, binding, key, op, h.amount));
        if (out.tag === "Unknown" && out.notFound === true) {
          const at = this.clock.now();
          await this.o.ledger.transaction(async (tx) => {
            const r = await tx.neverReceived(binding, key, at, finality.notFoundFinalAfterMs);
            if (r !== undefined) {
              await (this.o.journal.within?.(tx) ?? this.o.journal).emit(
                "never_received",
                json({ binding, key, holdId: r.holdId, writeAheadAt: r.writeAheadAt, at, finalAfterMs: finality.notFoundFinalAfterMs }),
              );
            }
          });
          k = await this.o.ledger.keyRecord(binding, key);
        }
      }
    }
    if (k?.neverReceivedAt === undefined) {
      throw new ResolutionRefused("not_final", `nothing shows that ${binding} never received ${key}`);
    }
    return { fate: "never_sent", detail: json({ binding, key, writeAheadAt: k.at, neverReceivedAt: k.neverReceivedAt }) };
  }

  // --- applying ----------------------------------------------------------------------------

  private async apply(d: Decision, approvers: readonly string[], proposal: string | undefined): Promise<Resolved> {
    const at = this.clock.now();
    const plan: ResolutionPlan = {
      target: d.target,
      outcome: d.outcome,
      evidence: d.evidence,
      detail: d.detail,
      ...(d.hold === undefined ? {} : { hold: d.hold }),
      moves: d.moves,
      ...(d.release === undefined ? {} : { release: d.release }),
      moved: d.moved,
      approvers,
      at,
      ...(proposal === undefined ? {} : { proposal }),
    };
    await this.o.ledger.transaction(async (tx) => {
      await (tx as ResolvingLedger).applyResolution(plan);
      const j = this.o.journal.within?.(tx) ?? this.o.journal;
      await j.emit(
        "escalation_resolved",
        json({ target: d.target, outcome: d.outcome, evidence: d.evidence, detail: d.detail, moved: d.moved, approvers, ...(proposal === undefined ? {} : { proposal }) }),
      );
      if (d.dispute !== undefined) {
        await j.emit("rail_dispute", d.dispute);
      }
    });
    const resolution = await this.o.ledger.resolutionOf(d.target);
    if (resolution === undefined) {
      throw new ResolutionRefused("not_open", `${d.target} was not resolved`);
    }
    return { status: "resolved", resolution };
  }
}

function wrongKind(evidence: EvidenceRef, what: string): ResolutionRefused {
  return new ResolutionRefused("wrong_evidence", `${evidence.kind} is not evidence for ${what}`);
}

/** The reference a person gave, without a closing's target prefix. */
function unprefixed(e: EvidenceRef, target: string): EvidenceRef {
  return e.ref.startsWith(`${target}/`) ? { kind: e.kind, ref: e.ref.slice(target.length + 1) } : e;
}

/** A policy from JSON: thresholds as strings of minor units (what `nolos escalations` passes). */
export function parsePolicy(text: string): ResolutionPolicy {
  const raw = JSON.parse(text) as { secondApproverAbove?: Record<string, string>; destinations?: Record<string, Record<string, string>> };
  const secondApproverAbove: Record<string, bigint> = {};
  for (const [c, v] of Object.entries(raw.secondApproverAbove ?? {})) {
    if (!/^[0-9]+$/.test(v)) {
      throw new Error(`second_approver_above ${c}: \`${v}\` is not minor units`);
    }
    secondApproverAbove[c] = BigInt(v);
  }
  const destinations: Partial<Record<DestinationKind, Record<string, string>>> = {};
  for (const [k, v] of Object.entries(raw.destinations ?? {})) {
    if (k !== "suspense" && k !== "unattributed" && k !== "collection_received") {
      throw new Error(`unknown destination kind \`${k}\``);
    }
    destinations[k] = { ...v };
  }
  return { secondApproverAbove, destinations };
}
