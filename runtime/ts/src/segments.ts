// Atomic segments (ADR-0043): the dispatcher that runs generated segment functions.
//
// A durable function is compiled to one function per segment. A segment runs in one ledger
// transaction and ends with a `Step`: its result, or the network wait it stops before (a rail
// call, a probe's status, an FX quote, or a call to another durable function). The transaction
// also writes the checkpoint (frames, live values, the pending step) or the result, the holds the
// run made, journal entries and the notification outbox. The network step happens after commit,
// outside any transaction; then the next segment starts from its result.
//
// After a crash, a retry resumes from the last checkpoint. It never runs a committed segment again
// and never resends: a rail call's outcome comes from the adapter's `lookup` under its key
// (ADR-0025 H1, ADR-0039), a quote is asked again, a durable call starts its callee.

import { createHash } from "node:crypto";

import { Amount } from "./amount.js";
import { DurableStore, OutboxEntry, SegmentWriter, StoredFrame } from "./durable.js";
import { invariant } from "./errors.js";
import { HoldProbe, Probe } from "./evidence.js";
import { Collection, Hold } from "./hold.js";
import {
  canonicalValue,
  decodeValue,
  encodeLive,
  EscalatedHold,
  InvocationMismatch,
  InvocationResult,
  LeaseLost,
} from "./invocations.js";
import { canonicalize, JsonValue } from "./jcs.js";
import { journalValue } from "./journal-value.js";
import { Pin } from "./pin.js";
import { escalateOwned, FlowStop, FlowStopped } from "./stop.js";
import type { StopEscalation } from "./stop.js";
import { issueAbort, issueHoldProbe } from "./internal.js";
import { Ledger } from "./ledger.js";
import type { Defers, JournalSink, Notifier, RailClient, Runtime } from "./runtime.js";

/** What a segment ends with. */
export type Step =
  | { readonly tag: "done"; readonly value: unknown }
  | {
      readonly tag: "rail";
      readonly next: number;
      readonly live: readonly unknown[];
      readonly binding: string;
      readonly op: string;
      readonly args: readonly unknown[];
      readonly key: string;
      readonly hold: Hold | Collection;
      /** The key was bound to another hold: never sent, `Aborted(DuplicateKey)` (ADR-0044). */
      readonly duplicate?: boolean;
    }
  | { readonly tag: "status"; readonly next: number; readonly live: readonly unknown[]; readonly probe: HoldProbe | Probe<unknown> }
  | {
      readonly tag: "quote";
      readonly next: number;
      readonly live: readonly unknown[];
      readonly from: string;
      readonly to: string;
      readonly validMs: number;
      readonly max: Amount;
    }
  | { readonly tag: "call"; readonly next: number; readonly live: readonly unknown[]; readonly fn: string; readonly args: readonly unknown[] }
  /** A failed split stopped the run; what it owned is escalated (ADR-0048). Made by the dispatcher. */
  | { readonly tag: "stop"; readonly fn: string; readonly escalated: readonly StopEscalation[] };

/** One segment of a durable function: its inputs are its live values, then the step's result. */
export type SegmentFn<Rails> = (rt: Runtime<Rails>, ...inputs: never[]) => Promise<Step>;

/** A durable function, as generated: the IR hash of its module, and its segments. */
export interface DurableFn<Rails> {
  readonly hash: string;
  readonly segments: readonly SegmentFn<Rails>[];
}

/** Durable functions by full name: the generated modules' `segments` tables. */
export type SegmentTable<Rails> = Readonly<Record<string, DurableFn<Rails>>>;

/** A frame of a run in this process. */
interface Frame {
  readonly fn: string;
  next: number;
  live: readonly unknown[];
}

/** What the dispatcher needs from the runtime that runs it. */
export interface Dispatch<Rails> {
  readonly table: SegmentTable<Rails>;
  readonly ledger: Ledger;
  readonly journal: JournalSink;
  readonly notify: Notifier;
  readonly defers: Defers;
  readonly now: () => number;
  /** A runtime over one segment's transaction, journal, notifier and defers. */
  readonly scoped: (ledger: Ledger, journal: JournalSink, notify: Notifier, defers: Defers) => Runtime<Rails>;
  /** The live runtime, for network steps. */
  readonly rt: Runtime<Rails>;
  readonly store?: DurableStore;
  readonly owner: string;
  readonly leaseMs: number;
  readonly pollMs: number;
}

/** A run here: an invocation, or a defer row's arm (ADR-0044 decision 2). */
interface Run {
  /** The invocation id, or the defer row id. */
  readonly id: string;
  /** Where the run is recorded. */
  readonly store: DurableStore;
  readonly flow: string;
  readonly argsHash: string;
  /** Segments committed so far. */
  count: number;
  /** Whether segment 0 still has to record the invocation. */
  begin: boolean;
  /** An SMS the final segment writes to the outbox if `when()` holds then (ADR-0052). */
  readonly note?: FinalNote;
}

/**
 * A message an invocation's final segment writes to its outbox, in its own transaction, if
 * `when()` holds as that segment runs: a timed-out session step's screen (ADR-0052 S7). `id` is
 * the id the notifier dedupes on. A crash after that commit leaves the row to be sent by the
 * retry, so it is never lost and never sent twice.
 */
export interface FinalNote {
  readonly to: string;
  readonly text: string;
  readonly id: string;
  when(): boolean;
}

const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

const isHeld = (v: unknown): v is Hold | Collection =>
  typeof v === "object" && v !== null && ((v as Hold).kind === "hold" || (v as Collection).kind === "collection");

/** The ledger methods that create a hold the run then owns. */
const CREATES = new Set(["reserve", "holdFunds", "expect", "splitBy"]);

/** `ledger`, reporting each hold it creates to `made`. */
function tracking(ledger: Ledger, made: (h: Hold | Collection) => Promise<void>): Ledger {
  return new Proxy(ledger, {
    get(target, prop, receiver) {
      const v: unknown = Reflect.get(target, prop, receiver);
      if (typeof v !== "function") {
        return v;
      }
      const method = (v as (...a: unknown[]) => unknown).bind(target);
      if (typeof prop !== "string" || !CREATES.has(prop)) {
        return method;
      }
      return async (...args: unknown[]) => {
        const out = await method(...args);
        const created = Array.isArray(out)
          ? out
          : [(out as { tag?: string })?.tag === "Ok" ? (out as { value: unknown }).value : out];
        for (const h of created) {
          if (isHeld(h)) {
            await made(h);
          }
        }
        return out;
      };
    },
  });
}

/** `ledger`, adding to `dups` each hold whose write-ahead found its key bound to another. */
function duplicates(ledger: Ledger, dups: Set<string>): Ledger {
  return new Proxy(ledger, {
    get(target, prop, receiver) {
      const v: unknown = Reflect.get(target, prop, receiver);
      if (typeof v !== "function") {
        return v;
      }
      const method = (v as (...a: unknown[]) => unknown).bind(target);
      if (prop !== "markPending") {
        return method;
      }
      return async (hold: Hold | Collection, request: unknown) => {
        const out = (await method(hold, request)) as "pending" | "duplicate";
        if (out === "duplicate") {
          dups.add(hold.id);
        }
        return out;
      };
    },
  });
}

/** The program's answer to a request that was never sent: its key belongs to another hold. */
const duplicateAbort = (hold: Hold | Collection) => ({ tag: "Aborted", value: issueAbort(hold.id, "DuplicateKey") }) as const;

/** A request whose outcome is delivered next: what the deposit check needs (ADR-0044). */
interface Delivered {
  readonly holdId: string;
  readonly binding: string;
  readonly key: string;
  readonly op: string;
}

/** The request a step waits on, if its outcome is about a hold. */
function delivered(step: { tag: string; hold?: Hold | Collection; probe?: HoldProbe | Probe<unknown>; binding?: string; key?: string; op?: string }): Delivered | undefined {
  if (step.tag === "rail" && step.hold !== undefined && step.binding !== undefined && step.key !== undefined && step.op !== undefined) {
    return { holdId: step.hold.id, binding: step.binding, key: step.key, op: step.op };
  }
  if (step.tag === "status" && step.probe instanceof HoldProbe) {
    return { holdId: step.probe.holdId, binding: step.probe.binding, key: step.probe.key, op: step.probe.op };
  }
  return undefined;
}

/**
 * ADR-0025 H4, ADR-0044 decision 6: a collection is `Committed` only with its whole deposit
 * recorded; otherwise the program gets `Unknown`, and a reconciliation exception is opened. An
 * abort for a collection that has a deposit opens one too. Runs in the transaction the outcome is
 * delivered to. On a `deposit_evidence = lookup` rail (`byLookup`, ADR-0073) a `Committed` answer
 * with nothing deposited is no exception: it is `Unknown`, and the lookup that confirms it
 * records the deposit.
 */
async function reconcile(tx: Ledger, journal: JournalSink, d: Delivered, outcome: unknown, byLookup: boolean): Promise<unknown> {
  const o = outcome as { tag?: string; value?: unknown; amountMismatch?: true };
  if (o.tag === "Unknown" && o.amountMismatch === true) {
    // ADR-0023, ADR-0047 decision 5: a commit for another amount is a reconciliation exception.
    await mismatch(tx, journal, d.holdId);
    return outcome;
  }
  if (o.tag !== "Committed" && o.tag !== "Aborted") {
    return outcome;
  }
  const dep = await tx.collectionDeposit(d.holdId);
  if (dep === undefined) {
    return outcome;
  }
  const full = dep.deposited.equals(dep.expected);
  const cause =
    o.tag === "Committed"
      ? full
        ? undefined
        : dep.deposited.minor === 0n
          ? "committed_without_deposit"
          : "short_deposit"
      : dep.deposited.minor > 0n
        ? "deposit_with_abort"
        : undefined;
  if (cause === undefined) {
    return outcome;
  }
  const reference = (o.value as { reference?: unknown } | undefined)?.reference;
  const probe = () => ({ tag: "Unknown", value: issueHoldProbe(d.holdId, d.binding, d.key, d.op, dep.expected, typeof reference === "string" ? reference : undefined) });
  if (byLookup && cause === "committed_without_deposit") {
    return probe();
  }
  const detail = journalValue({ expected: dep.expected, deposited: dep.deposited, report: o.tag }) as JsonValue;
  if ((await tx.exception(d.holdId, cause, detail)) !== undefined) {
    await journal.emit("deposit_mismatch", journalValue({ holdId: d.holdId, cause, expected: dep.expected, deposited: dep.deposited, report: o.tag }) as JsonValue);
  }
  if (o.tag === "Aborted") {
    return outcome;
  }
  return probe();
}

/** Opens the `commit_amount_mismatch` exception of `holdId`, once, and journals it. */
export async function mismatch(tx: Ledger, journal: JournalSink, holdId: string): Promise<void> {
  if ((await tx.exception(holdId, "commit_amount_mismatch")) !== undefined) {
    await journal.emit("commit_amount_mismatch", journalValue({ holdId }) as JsonValue);
  }
}

/** The pending step as stored: what a resume needs, encoded. */
function storedStep(step: Exclude<Step, { tag: "done" | "stop" }>): JsonValue {
  switch (step.tag) {
    case "rail":
      return encodeLive({
        tag: "rail",
        binding: step.binding,
        op: step.op,
        key: step.key,
        hold: step.hold,
        ...(step.duplicate === true ? { duplicate: true } : {}),
      });
    case "status":
      return encodeLive({ tag: "status", probe: step.probe });
    case "quote":
      return encodeLive({ tag: "quote", from: step.from, to: step.to, validMs: step.validMs, max: step.max });
    case "call":
      return encodeLive({ tag: "call", fn: step.fn, args: step.args });
  }
}

/** The dispatcher of one runtime. */
export class Dispatcher<Rails> {
  private readonly inflight = new Map<string, { argsHash: string; done: Promise<InvocationResult> }>();

  constructor(private readonly d: Dispatch<Rails>) {}

  private fn(name: string) {
    const f = this.d.table[name];
    invariant(f !== undefined, `no durable function \`${name}\` in the segments table`);
    return f;
  }

  /** Runs one segment of the top frame; returns its step. */
  private async segment(run: Run | undefined, stack: Frame[], given: readonly unknown[], check?: Delivered): Promise<Step> {
    const top = stack.at(-1);
    invariant(top !== undefined, "an empty stack");
    const def = this.fn(top.fn);
    const seg = def.segments[top.next] as unknown as (rt: Runtime<Rails>, ...inputs: unknown[]) => Promise<Step>;
    invariant(seg !== undefined, `\`${top.fn}\` has no segment ${top.next}`);
    const body = async (tx: Ledger, w: SegmentWriter | undefined, journal: JournalSink, outbox: OutboxEntry[]) => {
      const n = run?.count ?? 0;
      if (run !== undefined && w !== undefined) {
        const leaseUntil = this.d.now() + this.d.leaseMs;
        if (run.begin) {
          const fresh = await w.begin(run.id, {
            flow: run.flow,
            argsHash: run.argsHash,
            irHash: this.fn(run.flow).hash,
            owner: this.d.owner,
            leaseUntil,
            now: this.d.now(),
          });
          if (!fresh) {
            throw new Exists();
          }
        } else {
          await w.claim(run.id, this.d.owner, leaseUntil);
        }
      }
      // The outcome the step waited on, checked against deposits in this transaction.
      const inputs = check === undefined ? given : [...given.slice(0, -1), await reconcile(tx, journal, check, given.at(-1), (this.d.rt.rails as Record<string, RailClient | undefined>)[check.binding]?.depositEvidence === "lookup")];
      const dups = new Set<string>();
      const ledger = duplicates(run !== undefined && w !== undefined ? tracking(tx, (h) => w.track(run.id, h)) : tx, dups);
      const notify: Notifier = {
        sms: async (to, text) => {
          const entry = { n, i: outbox.length, to, text };
          outbox.push(entry);
          if (run !== undefined && w !== undefined) {
            await w.sms(run.id, entry);
          }
        },
      };
      const defers: Defers = {
        schedule: async (l, req) => {
          // ADR-0044 decision 7: a hold-bound probe's request was written ahead at a known time,
          // and the adapter says how long the rail remembers its key: `until` is clamped to that.
          let full = req;
          const client = (this.d.rt.rails as Record<string, RailClient | undefined>)[req.probe.binding];
          if (req.sentAt === undefined && req.probe.holdId !== undefined && client?.finality !== undefined) {
            const sentAt = await l.writeAheadAt(req.probe.binding, req.probe.key);
            if (sentAt !== undefined) {
              full = { ...req, sentAt, retentionMs: client.finality.idempotencyRetentionMs };
            }
          }
          const deferId = await this.d.defers.schedule(l, full, journal);
          if (run !== undefined && w !== undefined) {
            await w.release(run.id, req.captured.filter(isHeld).map((h) => h.id));
          }
          return deferId;
        },
      };
      let step: Step;
      try {
        step = await seg(this.d.scoped(ledger, journal, notify, defers), ...inputs);
      } catch (e) {
        if (!(e instanceof FlowStop)) {
          throw e;
        }
        // ADR-0048: in this transaction, everything the run owns is escalated, and it ends.
        step = await this.stop(ledger, journal, run, stack, e);
      }
      if (step.tag === "rail" && dups.has(step.hold.id)) {
        // ADR-0044 decision 5: journaled with the write-ahead; the request never leaves.
        await journal.emit(
          "duplicate_key",
          journalValue({ binding: step.binding, key: step.key, hold: step.hold }) as JsonValue,
        );
        step = { ...step, duplicate: true };
      }
      if (run !== undefined && w !== undefined) {
        if (step.tag === "stop") {
          const result: InvocationResult = { tag: "Stopped", invocationId: run.id, reason: "split_failed", escalated: step.escalated };
          await w.finish(run.id, "aborted", canonicalValue(result), this.d.now());
        } else if (step.tag === "done" && stack.length === 1) {
          if (run.note?.when() === true) {
            const entry = { n, i: outbox.length, to: run.note.to, text: run.note.text, id: run.note.id };
            outbox.push(entry);
            await w.sms(run.id, entry);
          }
          const result: InvocationResult = { tag: "Done", value: step.value };
          await w.finish(run.id, "done", canonicalValue(result), this.d.now());
        } else {
          const frames: StoredFrame[] = stack.map((f, i) => {
            const last = i === stack.length - 1;
            const fn = this.fn(f.fn);
            if (!last) {
              return { fn: f.fn, hash: fn.hash, next: f.next, live: encodeLive(f.live) };
            }
            return step.tag === "done"
              ? { fn: f.fn, hash: fn.hash, next: f.next, live: encodeLive(f.live) }
              : { fn: f.fn, hash: fn.hash, next: step.next, live: encodeLive(step.live) };
          });
          // A callee's result goes to its caller's next segment.
          const stored =
            step.tag === "done"
              ? { count: n + 1, frames: frames.slice(0, -1), step: encodeLive({ tag: "value", value: step.value }) }
              : { count: n + 1, frames, step: storedStep(step) };
          await w.checkpoint(run.id, stored);
        }
      }
      return step;
    };
    const outbox: OutboxEntry[] = [];
    let step: Step;
    if (run !== undefined) {
      step = await run.store.segment((tx, w, journal) => body(tx, w, journal, outbox));
    } else {
      // No invocation: still one transaction, and its journal entries only if it commits.
      const emitted: [string, JsonValue][] = [];
      const journal: JournalSink = {
        emit: (kind, payload) => {
          emitted.push([kind, payload]);
          return undefined;
        },
      };
      step = await this.d.ledger.transaction((tx) => body(tx, undefined, journal, outbox));
      for (const [kind, payload] of emitted) {
        await this.d.journal.emit(kind, payload);
      }
    }
    if (run !== undefined) {
      run.count += 1;
      run.begin = false;
    }
    await this.flush(run, outbox);
    return step;
  }

  /**
   * A failed split (`01` §5, ADR-0048): escalates what the failing frame owned, the split's input
   * and every caller frame's live values, and journals it, in the segment's transaction.
   */
  private async stop(ledger: Ledger, journal: JournalSink, run: Run | undefined, stack: readonly Frame[], e: FlowStop): Promise<Step> {
    const owner: Record<string, string> =
      run === undefined ? {} : run.store.owner === "defer" ? { defer: run.id } : { invocationId: run.id };
    const callers = stack.slice(0, -1).flatMap((f) => f.live);
    const escalated = await escalateOwned(ledger, [...e.owned, ...callers], { reason: "split_failed", ...owner });
    await journal.emit(
      "split_failed",
      journalValue({ fn: e.fn, amount: e.amount, total: e.total, escalated, ...owner }) as JsonValue,
    );
    return { tag: "stop", fn: e.fn, escalated };
  }

  /** Sends the outbox entries of committed segments, once each (ADR-0043 decision 4). */
  private async flush(run: Run | undefined, entries: readonly OutboxEntry[]): Promise<void> {
    for (const e of entries) {
      if (run !== undefined) {
        // ADR-0044 decision 4: `inv:<id>:<n>:<i>` or `defer:<row>:<n>:<i>`, one owner each.
        await this.d.rt.notify.sms(e.to as never, e.text, e.id ?? `${run.store.owner}:${run.id}:${e.n}:${e.i}`);
        await run.store.markSent(run.id, e.n, e.i);
      } else {
        await this.d.rt.notify.sms(e.to as never, e.text);
      }
    }
  }

  /** The result of a network step taken live. */
  private async perform(step: Exclude<Step, { tag: "done" | "call" | "stop" }>): Promise<unknown> {
    const rt = this.d.rt;
    switch (step.tag) {
      case "rail": {
        if (step.duplicate === true) {
          return duplicateAbort(step.hold);
        }
        const client = (rt.rails as Record<string, Record<string, (...a: unknown[]) => Promise<unknown>> | undefined>)[step.binding];
        const op = client?.[step.op];
        invariant(op !== undefined, `no rail operation \`${step.binding}::${step.op}\``);
        return op.call(client, ...step.args, step.key);
      }
      case "status":
        return rt.status(step.probe);
      case "quote":
        return rt.fx.quote(step.from, step.to, { validMs: step.validMs, max: step.max });
    }
  }

  /** Runs frames until the bottom one returns. */
  private async drive(run: Run | undefined, stack: Frame[], first: readonly unknown[], firstCheck?: Delivered): Promise<unknown> {
    let inputs = first;
    let check = firstCheck;
    for (;;) {
      const step = await this.segment(run, stack, inputs, check);
      check = undefined;
      const top = stack.at(-1) as Frame;
      switch (step.tag) {
        case "done": {
          stack.pop();
          const caller = stack.at(-1);
          if (caller === undefined) {
            return step.value;
          }
          inputs = [...caller.live, step.value];
          break;
        }
        case "call":
          top.next = step.next;
          top.live = step.live;
          stack.push({ fn: step.fn, next: 0, live: [] });
          inputs = step.args;
          break;
        case "stop":
          throw new FlowStopped(step.fn, "split_failed", step.escalated, run?.id);
        default:
          top.next = step.next;
          top.live = step.live;
          inputs = [...step.live, await this.perform(step)];
          check = delivered(step);
      }
    }
  }

  /** `name(args)` without an invocation: atomic segments, nothing to resume from. */
  async run<T>(name: string, args: readonly unknown[]): Promise<T> {
    return (await this.drive(undefined, [{ fn: name, next: 0, live: [] }], args)) as T;
  }

  /** `rt.invoke`: runs `name` as invocation `id`, once (ADR-0040, ADR-0043). */
  async invoke<T>(name: string, args: readonly unknown[], id: string, note?: FinalNote): Promise<InvocationResult<T>> {
    invariant(this.d.store !== undefined, "`invoke` needs a durable store (`createRuntime({ durable })`)");
    this.fn(name);
    // A session's PIN is passed in memory only, never recorded or hashed (ADR-0052 S7).
    const recorded = args.map((a) => (a instanceof Pin ? "<pin>" : a));
    const argsHash = createHash("sha256").update(canonicalize(journalValue(recorded))).digest("hex");
    const live = this.inflight.get(id);
    if (live !== undefined) {
      if (live.argsHash !== argsHash) {
        throw new InvocationMismatch(id);
      }
      return live.done as Promise<InvocationResult<T>>;
    }
    const done = this.settle(name, args, id, argsHash, note);
    this.inflight.set(id, { argsHash, done });
    try {
      return (await done) as InvocationResult<T>;
    } finally {
      this.inflight.delete(id);
    }
  }

  private async settle(name: string, args: readonly unknown[], id: string, argsHash: string, note?: FinalNote): Promise<InvocationResult> {
    const store = this.d.store as DurableStore;
    for (;;) {
      const row = await store.load(id);
      if (row === undefined) {
        const run: Run = { id, store, flow: name, argsHash, count: 0, begin: true, ...(note === undefined ? {} : { note }) };
        try {
          const value = await this.drive(run, [{ fn: name, next: 0, live: [] }], args);
          return { tag: "Done", value };
        } catch (e) {
          if (e instanceof Exists) {
            continue;
          }
          if (e instanceof FlowStopped) {
            return stopped(e, id);
          }
          throw e;
        }
      }
      if (row.flow !== name || row.argsHash !== argsHash) {
        throw new InvocationMismatch(id);
      }
      if (row.state !== "running") {
        invariant(row.result !== undefined, "a finished invocation has a result");
        // A crash after the last commit can leave its notifications unsent: they go now.
        await this.flush({ id, store, flow: name, argsHash, count: 0, begin: false }, await store.unsent(id));
        return decodeValue(JSON.parse(row.result) as JsonValue) as InvocationResult;
      }
      if ((row.leaseUntil ?? 0) > this.d.now()) {
        await sleep(this.d.pollMs);
        continue;
      }
      if (!(await store.takeOver(id, this.d.owner, this.d.now(), this.d.now() + this.d.leaseMs))) {
        continue;
      }
      return this.resume(store, name, id, argsHash, note);
    }
  }

  /**
   * Runs arm `name` of defer row `rowId` from its first segment, over the row's `store`
   * (ADR-0044 decision 2). `"lost"` if the row's lease was taken over.
   */
  async arm(store: DurableStore, rowId: string, name: string, inputs: readonly unknown[]): Promise<ArmEnd> {
    this.fn(name);
    const run: Run = { id: rowId, store, flow: name, argsHash: "", count: 0, begin: true };
    try {
      await this.drive(run, [{ fn: name, next: 0, live: [] }], inputs);
      return "done";
    } catch (e) {
      if (e instanceof LeaseLost) {
        return "lost";
      }
      if (e instanceof FlowStopped) {
        return "stopped";
      }
      throw e;
    }
  }

  /** Resumes the running arm `name` of defer row `rowId` from its last checkpoint. */
  async resumeArm(store: DurableStore, rowId: string, name: string): Promise<ArmEnd> {
    try {
      const r = await this.resume(store, name, rowId, "");
      return r.tag === "Interrupted" ? "interrupted" : r.tag === "Stopped" ? "stopped" : "done";
    } catch (e) {
      if (e instanceof LeaseLost) {
        return "lost";
      }
      throw e;
    }
  }

  /** Continues a run from its last checkpoint, this owner holding its lease. */
  private async resume(store: DurableStore, name: string, id: string, argsHash: string, note?: FinalNote): Promise<InvocationResult> {
    const row = await store.load(id);
    const cp = row?.checkpoint;
    invariant(row !== undefined && cp !== undefined, `invocation ${id} is running with no checkpoint`);
    // Decision 5: other code than the one that wrote the checkpoint cannot resume it.
    const stale = [{ fn: name, hash: row.irHash }, ...cp.frames].find((f) => this.d.table[f.fn]?.hash !== f.hash);
    if (stale !== undefined) {
      return this.interrupt(store, name, id, stale.fn, stale.hash, this.d.table[stale.fn]?.hash ?? "none");
    }
    // Outbox entries a crash left unsent go first.
    const unsent = await store.unsent(id);
    await this.flush({ id, store, flow: name, argsHash, count: cp.count, begin: false }, unsent);
    const stack: Frame[] = cp.frames.map((f) => ({ fn: f.fn, next: f.next, live: decodeValue(f.live) as unknown[] }));
    const pending = decodeValue(cp.step) as
      | { tag: "rail"; binding: string; op: string; key: string; hold: Hold | Collection; duplicate?: boolean }
      | { tag: "status"; probe: HoldProbe | Probe<unknown> }
      | { tag: "quote"; from: string; to: string; validMs: number; max: Amount }
      | { tag: "call"; fn: string; args: unknown[] }
      | { tag: "value"; value: unknown };
    const top = stack.at(-1) as Frame;
    let inputs: readonly unknown[];
    switch (pending.tag) {
      case "rail": {
        if (pending.duplicate === true) {
          // Never asked: the rail's answers under this key are about the other hold.
          inputs = [...top.live, duplicateAbort(pending.hold)];
          break;
        }
        // Never a resend: the outcome comes from the adapter's lookup under the same key.
        const probe = issueHoldProbe(pending.hold.id, pending.binding, pending.key, pending.op, pending.hold.amount);
        inputs = [...top.live, await this.d.rt.status(probe)];
        break;
      }
      case "status":
        inputs = [...top.live, await this.d.rt.status(pending.probe)];
        break;
      case "quote":
        inputs = [...top.live, await this.d.rt.fx.quote(pending.from, pending.to, { validMs: pending.validMs, max: pending.max })];
        break;
      case "call":
        stack.push({ fn: pending.fn, next: 0, live: [] });
        inputs = pending.args;
        break;
      case "value":
        inputs = [...top.live, pending.value];
        break;
    }
    const run: Run = { id, store, flow: name, argsHash, count: cp.count, begin: false, ...(note === undefined ? {} : { note }) };
    try {
      const value = await this.drive(run, stack, inputs, pending.tag === "rail" || pending.tag === "status" ? delivered(pending) : undefined);
      return { tag: "Done", value };
    } catch (e) {
      if (e instanceof FlowStopped) {
        return stopped(e, id);
      }
      throw e;
    }
  }

  /** Decision 5: escalate what the run left, journal both hashes, record `Interrupted`. */
  private async interrupt(
    store: DurableStore,
    name: string,
    id: string,
    fn: string,
    recorded: string,
    current: string,
  ): Promise<InvocationResult> {
    const arm = store.owner === "defer";
    const escalated: EscalatedHold[] = [];
    for (const hold of await store.holds(id)) {
      const state = await this.d.ledger.state(hold);
      if (state !== "Reserved" && state !== "Pending") {
        continue;
      }
      const e = await this.d.ledger.escalate(hold, undefined, {
        reason: arm ? "interrupted_arm" : "interrupted_invocation",
        ...(arm ? { defer: id } : { invocationId: id }),
        flow: name,
        holdId: hold.id,
        state,
      });
      escalated.push({ holdId: hold.id, state, escalation: e.id });
    }
    const result: InvocationResult = { tag: "Interrupted", invocationId: id, escalated };
    await this.d.journal.emit(
      arm ? "defer_interrupted" : "invocation_interrupted",
      journalValue({
        ...(arm ? { defer: id, arm: name } : { invocationId: id, flow: name }),
        fn,
        recordedHash: recorded,
        currentHash: current,
        escalated,
      }) as JsonValue,
    );
    if (await store.abandon(id, this.d.owner, canonicalValue(result), this.d.now())) {
      return result;
    }
    if (arm) {
      throw new LeaseLost(id);
    }
    const row = await store.load(id);
    invariant(row?.result !== undefined, "an abandoned invocation has a result");
    return decodeValue(JSON.parse(row.result) as JsonValue) as InvocationResult;
  }
}

/** How an arm's run ended here. */
export type ArmEnd = "done" | "interrupted" | "lost" | "stopped";

/** The `Stopped` result of invocation `id` (ADR-0048 decision 5). */
function stopped(e: FlowStopped, id: string): InvocationResult {
  return { tag: "Stopped", invocationId: id, reason: e.reason, escalated: e.escalated };
}

/** Segment 0 found the invocation already recorded: another process started it first. */
class Exists extends Error {}

