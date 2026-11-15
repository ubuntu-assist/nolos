// Flow invocations (ADR-0025 C1, ADR-0040): the record that makes a host retry return the first
// run's result instead of running the flow again.

import { Amount } from "./amount.js";
import { Decimal, Percent } from "./decimal.js";
import { NolosInternalError } from "./errors.js";
import { Collection, Hold } from "./hold.js";
import { canonicalize, JsonValue } from "./jcs.js";

/** The same invocation id with other arguments, or for another flow: refused (ADR-0025 (d)). */
export class InvocationMismatch extends Error {
  constructor(readonly invocationId: string) {
    super(`invocation \`${invocationId}\` was started with other arguments or for another flow`);
    this.name = "InvocationMismatch";
  }
}

/** A running invocation's lease was taken over: this process must stop running it. */
export class LeaseLost extends Error {
  constructor(readonly invocationId: string) {
    super(`the lease on invocation \`${invocationId}\` was lost`);
    this.name = "LeaseLost";
  }
}

/** One hold an interrupted invocation left, as escalated. */
export interface EscalatedHold {
  readonly holdId: string;
  readonly state: "Reserved" | "Pending";
  readonly escalation: string;
}

/**
 * What `rt.invoke` returns: the flow's own result, or, in M3, `Interrupted` when the run that
 * owned the invocation stopped before it finished (ADR-0040). M4's resume replaces `Interrupted`.
 */
export type InvocationResult<T = unknown> =
  | { readonly tag: "Done"; readonly value: T }
  | { readonly tag: "Interrupted"; readonly invocationId: string; readonly escalated: readonly EscalatedHold[] };

/** An invocation as stored. */
export interface InvocationRow {
  readonly flow: string;
  readonly argsHash: string;
  readonly state: "running" | "done" | "aborted";
  /** The JCS-canonical JSON of the [`InvocationResult`], once finished. */
  readonly result?: string;
  readonly leaseOwner?: string;
  readonly leaseUntil?: number;
}

/** Where invocations live: in memory for tests, `flows` and `flow_holds` on Postgres. */
export interface Invocations {
  /** Records invocation `id` as running under `owner`, or returns the row already there. */
  begin(
    id: string,
    req: { readonly flow: string; readonly argsHash: string; readonly owner: string; readonly now: number; readonly leaseUntil: number },
  ): Promise<{ readonly started: boolean; readonly row: InvocationRow }>;
  /** Extends `owner`'s lease; false if another owner took it. */
  renew(id: string, owner: string, leaseUntil: number): Promise<boolean>;
  /** Takes over a running invocation whose lease ended by `now`; false if it did not. */
  takeOver(id: string, owner: string, now: number, leaseUntil: number): Promise<boolean>;
  /** Records the result, if `owner` still holds the lease; false otherwise. */
  finish(id: string, owner: string, state: "done" | "aborted", result: string, now: number): Promise<boolean>;
  /** The row, if any. */
  get(id: string): Promise<InvocationRow | undefined>;
  /** Remembers a hold or collection the invocation made. */
  track(id: string, hold: Hold | Collection): Promise<void>;
  /** A scheduled `defer` took these over: they are no longer the invocation's. */
  release(id: string, holdIds: readonly string[]): Promise<void>;
  /** The holds and collections the invocation made and still owns. */
  holds(id: string): Promise<(Hold | Collection)[]>;
}

// --- values as JSON ------------------------------------------------------------------------------

/**
 * A Copy value as JSON, exactly: bigints, amounts, decimals and percents are tagged, so
 * [`decodeValue`] gives the same value back. Flow results and holds are made of these.
 */
export function encodeValue(v: unknown): JsonValue {
  if (v === undefined) {
    return { $undefined: true };
  }
  if (v === null || typeof v === "string" || typeof v === "boolean") {
    return v;
  }
  if (typeof v === "number") {
    if (!Number.isSafeInteger(v)) {
      throw new NolosInternalError(`not an integer: ${v}`);
    }
    return v;
  }
  if (typeof v === "bigint") {
    return { $bigint: v.toString() };
  }
  if (v instanceof Amount) {
    return { $amount: { currency: v.currency, minor: v.minor.toString(), scale: v.scale } };
  }
  if (v instanceof Percent) {
    return { $percent: v.toString() };
  }
  if (v instanceof Decimal) {
    return { $decimal: v.toString() };
  }
  if (Array.isArray(v)) {
    return v.map(encodeValue);
  }
  if (typeof v === "object" && Object.getPrototypeOf(v) === Object.prototype) {
    const out: Record<string, JsonValue> = {};
    for (const [k, x] of Object.entries(v as Record<string, unknown>)) {
      out[k] = encodeValue(x);
    }
    return out;
  }
  throw new NolosInternalError(`not a Copy value: ${String(v)}`);
}

/** The value [`encodeValue`] wrote. */
export function decodeValue(j: JsonValue): unknown {
  if (Array.isArray(j)) {
    return j.map(decodeValue);
  }
  if (j === null || typeof j !== "object") {
    return j;
  }
  const o = j as { readonly [k: string]: JsonValue };
  if (o["$undefined"] === true) {
    return undefined;
  }
  if (typeof o["$bigint"] === "string") {
    return BigInt(o["$bigint"]);
  }
  if (typeof o["$percent"] === "string") {
    return Percent.parse(o["$percent"]);
  }
  if (typeof o["$decimal"] === "string") {
    return Decimal.parse(o["$decimal"]);
  }
  const a = o["$amount"] as { currency: string; minor: string; scale: number } | undefined;
  if (a !== undefined) {
    return Amount.of(BigInt(a.minor), a.currency, a.scale);
  }
  const out: Record<string, unknown> = {};
  for (const [k, x] of Object.entries(o)) {
    out[k] = decodeValue(x);
  }
  return Object.freeze(out);
}

/** `v` as JCS-canonical JSON (RFC 8785). */
export const canonicalValue = (v: unknown): string => canonicalize(encodeValue(v));

/** A hold or collection back from its JSON. */
export const decodeHold = (text: string): Hold | Collection => decodeValue(JSON.parse(text) as JsonValue) as Hold | Collection;

// --- in memory -----------------------------------------------------------------------------------

interface Row {
  flow: string;
  argsHash: string;
  state: InvocationRow["state"];
  result?: string;
  leaseOwner?: string;
  leaseUntil?: number;
  holds: Map<string, { hold: string; released: boolean }>;
}

/** Invocations in memory, for tests and with `InMemoryLedger`. */
export class InMemoryInvocations implements Invocations {
  private readonly rows = new Map<string, Row>();

  private view(r: Row): InvocationRow {
    return Object.freeze({
      flow: r.flow,
      argsHash: r.argsHash,
      state: r.state,
      ...(r.result === undefined ? {} : { result: r.result }),
      ...(r.leaseOwner === undefined ? {} : { leaseOwner: r.leaseOwner }),
      ...(r.leaseUntil === undefined ? {} : { leaseUntil: r.leaseUntil }),
    });
  }

  async begin(
    id: string,
    req: { flow: string; argsHash: string; owner: string; now: number; leaseUntil: number },
  ): Promise<{ started: boolean; row: InvocationRow }> {
    const found = this.rows.get(id);
    if (found !== undefined) {
      return { started: false, row: this.view(found) };
    }
    const row: Row = {
      flow: req.flow,
      argsHash: req.argsHash,
      state: "running",
      leaseOwner: req.owner,
      leaseUntil: req.leaseUntil,
      holds: new Map(),
    };
    this.rows.set(id, row);
    return { started: true, row: this.view(row) };
  }

  async renew(id: string, owner: string, leaseUntil: number): Promise<boolean> {
    const r = this.rows.get(id);
    if (r === undefined || r.state !== "running" || r.leaseOwner !== owner) {
      return false;
    }
    r.leaseUntil = leaseUntil;
    return true;
  }

  async takeOver(id: string, owner: string, now: number, leaseUntil: number): Promise<boolean> {
    const r = this.rows.get(id);
    if (r === undefined || r.state !== "running" || (r.leaseUntil ?? 0) > now) {
      return false;
    }
    r.leaseOwner = owner;
    r.leaseUntil = leaseUntil;
    return true;
  }

  async finish(id: string, owner: string, state: "done" | "aborted", result: string): Promise<boolean> {
    const r = this.rows.get(id);
    if (r === undefined || r.state !== "running" || r.leaseOwner !== owner) {
      return false;
    }
    r.state = state;
    r.result = result;
    delete r.leaseOwner;
    delete r.leaseUntil;
    return true;
  }

  async get(id: string): Promise<InvocationRow | undefined> {
    const r = this.rows.get(id);
    return r === undefined ? undefined : this.view(r);
  }

  async track(id: string, hold: Hold | Collection): Promise<void> {
    this.rows.get(id)?.holds.set(hold.id, { hold: canonicalValue(hold), released: false });
  }

  async release(id: string, holdIds: readonly string[]): Promise<void> {
    const r = this.rows.get(id);
    for (const h of holdIds) {
      const t = r?.holds.get(h);
      if (t !== undefined) {
        t.released = true;
      }
    }
  }

  async holds(id: string): Promise<(Hold | Collection)[]> {
    const r = this.rows.get(id);
    return r === undefined ? [] : [...r.holds.values()].filter((t) => !t.released).map((t) => decodeHold(t.hold));
  }
}
