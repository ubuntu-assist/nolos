// The engine under every generated rail client (ADR-0037 decision 9). A client is a typed
// wrapper around a `RailSpec`, which the compiler writes from the adapter file; the mapping, the
// amount parsing and every rule that makes an uncertain answer `Unknown` live here, once.
//
// The request is sent once, never again (ADR-0039). After a timeout, a network error or a 5xx,
// the adapter's `lookup` is asked once under the same key; `p.status()` asks it too. Further
// polling is the program's `defer reconcile`. A callback (P1.3, ADR-0068) is read and checked
// here, and handled by `callbacks.ts`: it only wakes that polling up early.

import { Amount, defaultScale } from "./amount.js";
import { invariant, NolosInternalError } from "./errors.js";
import { Abort, HoldProbe, Probe, Receipt, Reason } from "./evidence.js";
import { Collection, Hold } from "./hold.js";
import { issueAbort, issueHoldProbe, issueReceipt } from "./internal.js";
import type { AbortLog } from "./aborts.js";
import { checkCallback, header, urlToken } from "./callback-auth.js";
import { referenceId } from "./reference-id.js";
import type { CallbackAuthSpec, CallbackCredentials, CallbackRejection, CallbackRequest } from "./callback-auth.js";
import type { ReportLog } from "./contradictions.js";
import { aborted, committed, Outcome, unknown } from "./outcome.js";
import type { Unknown } from "./outcome.js";
import { RailClient } from "./runtime.js";
import { formatMajor, parseMajor } from "./wire.js";

/** A request body template: the compiler's `nolos_rails::Json`. */
export type Template =
  | { readonly t: "object"; readonly members: readonly (readonly [string, Template])[] }
  | { readonly t: "array"; readonly items: readonly Template[] }
  | { readonly t: "string"; readonly value: string }
  | { readonly t: "int"; readonly value: string }
  | { readonly t: "bool"; readonly value: boolean }
  | { readonly t: "null" }
  | { readonly t: "param"; readonly index: number; readonly field: "whole" | "amount" | "currency" };

/** An HTTP endpoint with `{key}` and capture placeholders. */
export interface EndpointSpec {
  readonly method: "GET" | "POST" | "PUT" | "PATCH";
  readonly path: string;
}

/** How an answer is read: dotted paths, as segment lists. */
export interface ResponseSpec {
  readonly status: readonly string[];
  readonly reference: readonly string[];
  readonly amount?: readonly string[];
  readonly reason?: readonly string[];
  /** The rail's echo of the idempotency key (ADR-0038). */
  readonly key?: readonly string[];
  readonly captures: Readonly<Record<string, readonly string[]>>;
}

/** One operation of an adapter. */
export interface OpSpec {
  readonly custody: "outbound" | "internal";
  readonly keyIndex: number;
  readonly http: EndpointSpec;
  readonly status?: EndpointSpec;
  readonly lookup: EndpointSpec;
  readonly request: Template;
  readonly response: ResponseSpec;
  readonly mapState: Readonly<Record<string, "Committed" | "Aborted" | "Unknown">>;
  /** How a callback about this operation is read (ADR-0062 D10, ADR-0068). */
  readonly callback?: CallbackSpec;
}

/** `callback { … }`: dotted paths, and the key from the body or a header. */
export interface CallbackSpec {
  readonly key: { readonly header: string } | { readonly path: readonly string[] };
  readonly status: readonly string[];
  readonly reference?: readonly string[];
  readonly amount?: readonly string[];
  readonly reason?: readonly string[];
}

/** How the rail learns our callback URL (ADR-0062 D9). */
export type CallbackUrlSpec =
  | { readonly mode: "registered" }
  | { readonly mode: "header"; readonly header: string }
  | { readonly mode: "undecided" };

/** A callback, as its operation's `callback` clause reads it. */
export interface ReadCallback {
  readonly op: string;
  readonly custody: "outbound" | "internal";
  readonly status: string;
  readonly fate: "Committed" | "Aborted" | "Unknown";
  readonly reference?: string;
  readonly amount?: string;
}

/** What the runtime's callback handler asks a binding (ADR-0068 decision 5). */
export interface CallbackReader {
  /** Whether its scheme authenticates callbacks (not `none` or `undecided`). */
  readonly authenticated: boolean;
  /** `undefined` when `req` passes the binding's scheme; why not otherwise. */
  check(req: CallbackRequest, nowMs: number): CallbackRejection | undefined;
  /** Our key, from the header or body path every `callback` clause names. */
  key(req: CallbackRequest, body: unknown): string | undefined;
  /** The callback read by the clause of the operation of `kind`'s custody; `undefined` if unreadable. */
  read(kind: "hold" | "collection", body: unknown): ReadCallback | undefined;
  /** The operation whose `callback` clause reads callbacks about a hold of `kind`. */
  op(kind: "hold" | "collection"): string | undefined;
  /** A probe for one lookup under `key` about hold `holdId`, through `op`. */
  probe(holdId: string, key: string, op: string, amount: Amount, reference: string | undefined): HoldProbe;
}

/** An adapter, as the compiler writes it into `rails/<file>.ts`. */
export interface RailSpec {
  readonly adapter: string;
  readonly idempotency: "replay" | "reject";
  readonly timeoutMs?: number;
  /** `not_found_final_after` (A4) and `idempotency_retention`, in ms (ADR-0044 decision 7). */
  readonly notFoundFinalAfterMs: number;
  readonly idempotencyRetentionMs: number;
  /**
   * `abort_final_after`, in ms, of an adapter with `aborts_final = false` (A1′, ADR-0064): a
   * failure it reports is `Unknown` until this long after its first report. Absent: final at once.
   */
  readonly abortFinalAfterMs?: number;
  readonly keyHeader?: string;
  /** `key_format = uuid_v4`: the rail sees `referenceId(key)` in `keyHeader` and `{key}` (ADR-0072). */
  readonly keyFormat?: "uuid_v4";
  /** The settings written `undecided(<value>)`: production `connect()` refuses them (ADR-0072). */
  readonly undecided?: readonly string[];
  /** `callback_auth` and `callback_header`, for an adapter with callbacks (ADR-0068). */
  readonly callbackAuth?: CallbackAuthSpec;
  readonly callbackUrl?: CallbackUrlSpec;
  readonly ops: Readonly<Record<string, OpSpec>>;
}

/** The `fetch` the engine uses; tests inject a fake. */
export type Fetch = (url: string, init: {
  readonly method: string;
  readonly headers: Record<string, string>;
  readonly body?: string;
  readonly signal: AbortSignal;
}) => Promise<{ readonly status: number; text(): Promise<string> }>;

/** What a host gives a rail binding. */
export interface HttpRailOptions extends CallbackCredentials {
  /**
   * Only under `@test` and simulator hosts: accepts `callback_auth = none` and `undecided`
   * settings, which production refuses at construction (ADR-0062 D11, ADR-0068 decision 4).
   */
  readonly testing?: boolean;
  /** Our callback URL, sent in `callback_header` when the adapter declares one (D9). */
  readonly callbackUrl?: string;
  /** The rail's base URL, e.g. `https://api.example.com/mm/v1.2`. */
  readonly baseUrl: string;
  /** Defaults to the global `fetch`. */
  readonly fetch?: Fetch;
  /** Overrides the adapter's `timeout`, in milliseconds. */
  readonly timeoutMs?: number;
  /** Sent with every request, e.g. credentials. */
  readonly headers?: Readonly<Record<string, string>>;
  /**
   * Headers for one request or lookup of operation `op`, e.g. its product's bearer token
   * (ADR-0072 decision 3). Merged over `headers`. A failure here is a network failure: `Unknown`.
   */
  readonly auth?: (op: string) => Promise<Readonly<Record<string, string>>>;
  /**
   * Where the first failure report of each key is kept: required by an adapter with
   * `aborts_final = false` (ADR-0064), e.g. `ledgerAborts(ledger, journal, clock)`.
   */
  readonly aborts?: AbortLog;
  /**
   * Where a lookup's final answer is checked against the final answer the ledger holds for the
   * key (P1.4, ADR-0065), e.g. `ledgerReports(ledger, journal, clock, page)`.
   */
  readonly reports: ReportLog;
}

/** A hold-bound outcome. */
export type HoldOutcome = Outcome<Receipt, Abort, HoldProbe>;

const DEFAULT_TIMEOUT_MS = 30_000;

/** The causes after which the request may never have been read: one `lookup` follows (ADR-0039). */
const TRANSPORT: ReadonlySet<UnknownCause> = new Set<UnknownCause>(["timeout", "network", "server_error"]);

/** Why an answer is `Unknown`, for logs and tests. Never a reason to abort. */
export type UnknownCause =
  | "network"
  | "timeout"
  | "server_error"
  | "duplicate_key"
  | "invalid_json"
  | "missing_field"
  | "unmapped_state"
  | "bad_amount"
  | "amount_mismatch"
  | "not_found"
  | "unknown_state"
  | "key_mismatch"
  | "reference_mismatch"
  /** A failure from a rail with `aborts_final = false`, before `abort_final_after` (ADR-0064). */
  | "abort_not_final";

/** One rail binding over HTTP. */
export class HttpRail implements RailClient {
  /** Why the last `Unknown` was unknown; for tests and logs. */
  lastUnknown: UnknownCause | undefined;

  constructor(
    /** The binding's full name, e.g. `p2p::Switch`. */
    readonly binding: string,
    readonly spec: RailSpec,
    private readonly options: HttpRailOptions,
  ) {
    // A non-final failure must be measured from a time that survives a restart (ADR-0064 D5).
    if (spec.abortFinalAfterMs !== undefined && options.aborts === undefined) {
      throw new NolosInternalError(
        `rail binding \`${binding}\` (\`${spec.adapter}\`, aborts_final = false) needs \`aborts\`, ` +
          "where the first failure report of each key is kept (ADR-0064)",
      );
    }
    checkUndecided(binding, spec, options);
    checkCallbackOptions(binding, spec, options);
  }

  /**
   * The callback URL a request under `key` carries: `callbackUrl`, and for `url_token` its
   * token as one more path segment (ADR-0071 decision 3).
   */
  callbackUrlFor(key: string): string | undefined {
    const url = this.options.callbackUrl;
    if (url === undefined || this.spec.callbackAuth?.scheme !== "url_token" || this.options.callbackSecret === undefined) {
      return url;
    }
    const base = url.endsWith("/") ? url.slice(0, -1) : url;
    return `${base}/${urlToken(this.options.callbackSecret, this.binding, key)}`;
  }

  /** How the runtime reads and checks this binding's callbacks; only for an adapter with them. */
  callbackReader(): CallbackReader {
    const auth = this.spec.callbackAuth;
    invariant(auth !== undefined, `adapter \`${this.spec.adapter}\` has no callbacks`);
    const ops = Object.entries(this.spec.ops).filter(([, o]) => o.callback !== undefined);
    const keySpec = ops[0]?.[1].callback?.key;
    const keyOf = (req: CallbackRequest, body: unknown): string | undefined => {
      if (keySpec === undefined) return undefined;
      const k = "header" in keySpec ? header(req, keySpec.header) : at(body, keySpec.path);
      return typeof k === "string" && k !== "" ? k : undefined;
    };
    /** The key a `url_token` callback names, read before its body is trusted (ADR-0071 decision 4). */
    const claimed = (req: CallbackRequest): string | undefined => {
      let body: unknown;
      try {
        body = JSON.parse(req.body) as unknown;
      } catch {
        body = undefined;
      }
      return keyOf(req, body);
    };
    return {
      // A URL token authenticates the URL, not the body: never evidence (ADR-0071 decision 5).
      authenticated: auth.scheme !== "none" && auth.scheme !== "undecided" && auth.scheme !== "url_token",
      check: (req, nowMs) =>
        checkCallback(auth, this.options, req, nowMs, auth.scheme === "url_token" ? { binding: this.binding, key: claimed(req) } : undefined),
      key: keyOf,
      read: (kind, body) => {
        const custody = kind === "hold" ? "outbound" : "internal";
        const found = ops.find(([, o]) => o.custody === custody);
        if (found === undefined) return undefined;
        const [op, o] = found;
        const c = o.callback as CallbackSpec;
        const status = at(body, c.status);
        if (typeof status !== "string") return undefined;
        const text = (p: readonly string[] | undefined) => {
          const v = p === undefined ? undefined : at(body, p);
          return typeof v === "string" ? v : undefined;
        };
        const fate = Object.hasOwn(o.mapState, status) ? (o.mapState[status] ?? "Unknown") : "Unknown";
        const reference = text(c.reference);
        const amount = text(c.amount);
        return { op, custody, status, fate, ...(reference === undefined ? {} : { reference }), ...(amount === undefined ? {} : { amount }) };
      },
      op: (kind) => ops.find(([, o]) => o.custody === (kind === "hold" ? "outbound" : "internal"))?.[0],
      probe: (holdId, key, op, amount, reference) => issueHoldProbe(holdId, this.binding, key, op, amount, reference),
    };
  }

  /** Calls operation `op` with the program's arguments, the hold first. */
  async call(op: string, args: readonly unknown[]): Promise<HoldOutcome> {
    const o = this.op(op);
    const hold = args[0] as Hold | Collection;
    invariant(hold !== undefined && (hold.kind === "hold" || hold.kind === "collection"), `\`${op}\` takes its hold first`);
    const key = args[o.keyIndex];
    invariant(typeof key === "string", `\`${op}\` has no key`);
    const body = toJson(render(o.request, args));
    const first = await this.send(op, o, o.http, key, hold.id, hold.amount, body, undefined);
    // ADR-0039: the request is never sent again, under `replay` or `reject`. After a
    // transport-level Unknown, the adapter's own `lookup` is asked once, under the same key; any
    // further polling is the program's `defer reconcile`.
    if (first.tag === "Unknown" && this.lastUnknown !== undefined && TRANSPORT.has(this.lastUnknown)) {
      return this.send(op, o, o.lookup, key, hold.id, hold.amount, undefined, first.value.reference);
    }
    return first;
  }

  /**
   * `p.status()`: asks `lookup` under the probe's key (ADR-0037 decision 9). The answer must be
   * about the same request: its key echo and its reference are checked (ADR-0038).
   */
  async status(probe: HoldProbe | Probe<unknown>): Promise<Outcome<unknown, unknown, unknown>> {
    if (!(probe instanceof HoldProbe)) {
      throw new NolosInternalError(`\`${this.spec.adapter}\` has no plain operations to ask about`);
    }
    invariant(probe.binding === this.binding, `a probe of \`${probe.binding}\` asked \`${this.binding}\``);
    const o = this.op(probe.op);
    const out = await this.send(probe.op, o, o.lookup, probe.key, probe.holdId, probe.amount, undefined, probe.reference);
    // A rail's report about a key whose hold is already final may contradict it (ADR-0065).
    if (out.tag !== "Unknown") {
      await this.options.reports.reported(this.binding, probe.key, out.tag);
    }
    return out;
  }

  /** The adapter's operations, for resolving an escalation (ADR-0058). */
  operations(): readonly string[] {
    return Object.keys(this.spec.ops);
  }

  private op(name: string): OpSpec {
    const o = this.spec.ops[name];
    invariant(o !== undefined, `adapter \`${this.spec.adapter}\` has no operation \`${name}\``);
    return o;
  }

  private async send(
    opName: string,
    o: OpSpec,
    e: EndpointSpec,
    key: string,
    holdId: string,
    amount: Amount,
    body: string | undefined,
    /** The rail's reference from an earlier `Unknown` answer, if it gave one. */
    known: string | undefined,
  ): Promise<HoldOutcome> {
    const probe = (cause: UnknownCause, reference: string | undefined = known, committedAmount?: Amount): HoldOutcome => {
      this.lastUnknown = cause;
      const out = unknown(issueHoldProbe(holdId, this.binding, key, opName, amount, reference));
      if (cause === "amount_mismatch") {
        return committedAmount === undefined ? { ...out, amountMismatch: true } : { ...out, amountMismatch: true, committedAmount };
      }
      return cause === "not_found" ? { ...out, notFound: true } : out;
    };
    const headers: Record<string, string> = { accept: "application/json", ...this.options.headers };
    if (this.options.auth !== undefined) {
      try {
        Object.assign(headers, await this.options.auth(opName));
      } catch {
        // No credentials, so nothing was sent: as unknown as a network failure, never an abort.
        return probe("network");
      }
    }
    if (body !== undefined) {
      headers["content-type"] = "application/json";
    }
    // ADR-0072 decision 1: the id the rail sees.
    const wire = this.spec.keyFormat === "uuid_v4" ? referenceId(key) : key;
    if (this.spec.keyHeader !== undefined) {
      headers[this.spec.keyHeader] = wire;
    }
    // ADR-0062 D9: where the rail calls back, on every request.
    const cb = this.spec.callbackUrl;
    const callbackUrl = this.callbackUrlFor(key);
    if (cb?.mode === "header" && callbackUrl !== undefined) {
      headers[cb.header] = callbackUrl;
    }
    let base = this.options.baseUrl;
    while (base.endsWith("/")) {
      base = base.slice(0, -1);
    }
    const url = base + e.path.replaceAll("{key}", encodeURIComponent(wire));
    const timeoutMs = this.options.timeoutMs ?? this.spec.timeoutMs ?? DEFAULT_TIMEOUT_MS;
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), timeoutMs);
    let status: number;
    let text: string;
    try {
      const f = this.options.fetch ?? (globalThis.fetch as unknown as Fetch);
      const res = await f(url, { method: e.method, headers, signal: controller.signal, ...(body === undefined ? {} : { body }) });
      status = res.status;
      text = await res.text();
    } catch {
      return probe(controller.signal.aborted ? "timeout" : "network");
    } finally {
      clearTimeout(timer);
    }
    // ADR-0037 decision 6: nothing uncertain is ever an abort.
    if (status >= 500) {
      return probe("server_error");
    }
    if (status === 409) {
      return probe("duplicate_key");
    }
    if (status === 404 && e === o.lookup) {
      // "Not found" becomes final only `not_found_final_after` later (A4): M4's checker.
      return probe("not_found");
    }
    let answer: unknown;
    try {
      answer = JSON.parse(text) as unknown;
    } catch {
      return probe("invalid_json");
    }
    // ADR-0038: an answer about another request settles nothing.
    if (o.response.key !== undefined) {
      const echoed = at(answer, o.response.key);
      if (typeof echoed !== "string") {
        return probe("missing_field");
      }
      if (echoed !== key) {
        return probe("key_mismatch");
      }
    }
    const given = at(answer, o.response.reference);
    if (known !== undefined && given !== undefined && given !== known) {
      return probe("reference_mismatch");
    }
    const seen = known ?? (typeof given === "string" ? given : undefined);
    const state = at(answer, o.response.status);
    if (typeof state !== "string") {
      return probe("missing_field", seen);
    }
    const variant = Object.hasOwn(o.mapState, state) ? o.mapState[state] : undefined;
    switch (variant) {
      case undefined:
        return probe("unmapped_state", seen);
      case "Unknown":
        return probe("unknown_state", seen);
      case "Aborted": {
        let reason: Reason = state;
        if (o.response.reason !== undefined) {
          const r = at(answer, o.response.reason);
          if (typeof r !== "string") {
            return probe("missing_field");
          }
          reason = r;
        }
        // A1′ (ADR-0064): a failure this rail may still undo is `Unknown` until
        // `abort_final_after` after its first report, which survives a restart.
        const after = this.spec.abortFinalAfterMs;
        if (after !== undefined && this.options.aborts !== undefined) {
          const { firstAt, now } = await this.options.aborts.reported(this.binding, key);
          if (now < firstAt + after) {
            const out = probe("abort_not_final", seen) as Unknown<HoldProbe>;
            return { ...out, abortFinalAt: firstAt + after };
          }
        }
        this.lastUnknown = undefined;
        return aborted(issueAbort(holdId, reason));
      }
      case "Committed": {
        const reference = given;
        if (typeof reference !== "string") {
          return probe("missing_field");
        }
        if (o.response.amount !== undefined) {
          const text = at(answer, o.response.amount);
          if (typeof text !== "string") {
            return probe(text === undefined ? "missing_field" : "bad_amount");
          }
          const minor = parseMajor(text, defaultScale(amount.currency));
          if (minor === undefined) {
            return probe("bad_amount");
          }
          if (minor !== toCurrencyScale(amount)) {
            return probe("amount_mismatch", known, Amount.of(minor, amount.currency, defaultScale(amount.currency)));
          }
        }
        this.lastUnknown = undefined;
        return committed(issueReceipt(holdId, reference, amount));
      }
    }
  }
}

/** `a`, `a and b`, `a, b and c`. */
function listed(names: readonly string[]): string {
  const q = names.map((s) => `\`${s}\``);
  return q.length <= 1 ? (q[0] ?? "") : `${q.slice(0, -1).join(", ")} and ${q.at(-1) ?? ""}`;
}

/**
 * ADR-0068 decision 4, ADR-0072 decision 2: in production, a binding whose adapter still has a
 * placeholder does not start. Throws, naming the binding and every `undecided` setting.
 */
function checkUndecided(binding: string, spec: RailSpec, o: HttpRailOptions): void {
  if (o.testing === true) return;
  const undecided = [
    ...(spec.undecided ?? []),
    ...(spec.callbackAuth?.scheme === "undecided" ? ["callback_auth"] : []),
    ...(spec.callbackUrl?.mode === "undecided" ? ["callback_header"] : []),
  ];
  if (undecided.length > 0) {
    throw new NolosInternalError(
      `rail binding \`${binding}\` (\`${spec.adapter}\`): ${listed(undecided)} ${undecided.length === 1 ? "is" : "are"} \`undecided\` in the adapter file: ` +
        "set them to the operator's answer before production (ADR-0068, ADR-0072)",
    );
  }
}

/**
 * ADR-0068 decision 4: a binding whose callbacks could not be checked does not start. In
 * production, an `undecided` setting, `none`, a scheme without its credentials, or a
 * `callback_header` without `callbackUrl` throws, naming the binding and the setting.
 */
function checkCallbackOptions(binding: string, spec: RailSpec, o: HttpRailOptions): void {
  const auth = spec.callbackAuth;
  if (auth === undefined) {
    return;
  }
  const who = `rail binding \`${binding}\` (\`${spec.adapter}\`)`;
  const refuse = (why: string): never => {
    throw new NolosInternalError(`${who}: ${why}`);
  };
  if (o.testing !== true) {
    if (auth.scheme === "none") {
      refuse("`callback_auth = none` is accepted only under @test and the simulator (ADR-0062 D11)");
    }
  }
  const need = (ok: boolean, option: string) => {
    if (!ok) refuse(`\`callback_auth = ${auth.scheme}\` needs \`${option}\` from connect() (ADR-0062 D3)`);
  };
  switch (auth.scheme) {
    case "hmac_sha256":
      need(o.callbackSecret !== undefined && o.callbackSecret !== "", "callbackSecret");
      break;
    case "jws":
      need(o.callbackKeys !== undefined && Object.keys(o.callbackKeys).length > 0, "callbackKeys");
      break;
    case "mtls":
      need(o.callbackClients !== undefined && o.callbackClients.length > 0, "callbackClients");
      break;
    case "url_token":
      need(o.callbackSecret !== undefined && o.callbackSecret !== "", "callbackSecret");
      break;
    default:
      break;
  }
  if (spec.callbackUrl?.mode === "header" && (o.callbackUrl === undefined || o.callbackUrl === "")) {
    refuse(`\`callback_header = "${spec.callbackUrl.header}"\` needs \`callbackUrl\` from connect() (ADR-0062 D9)`);
  }
}

/** `amount` in its currency's minor units; a hold is never finer than its currency. */
function toCurrencyScale(amount: Amount): bigint {
  const scale = defaultScale(amount.currency);
  invariant(amount.scale <= scale, `${amount.toString()} is finer than ${amount.currency}`);
  return amount.minor * 10n ** BigInt(scale - amount.scale);
}

/** The value at a dotted path, or `undefined`. */
function at(v: unknown, path: readonly string[]): unknown {
  let cur: unknown = v;
  for (const seg of path) {
    if (cur === null || typeof cur !== "object" || Array.isArray(cur) || !Object.hasOwn(cur, seg)) {
      return undefined;
    }
    cur = (cur as Record<string, unknown>)[seg];
  }
  return cur;
}

/** A raw JSON integer, written exactly. */
class RawInt {
  constructor(readonly digits: string) {}
}

/** Builds the request body; integers are written as exact digits, never through a float. */
function render(t: Template, args: readonly unknown[]): unknown {
  switch (t.t) {
    case "object":
      return Object.fromEntries(t.members.map(([k, v]) => [k, render(v, args)]));
    case "array":
      return t.items.map((v) => render(v, args));
    case "string":
    case "bool":
      return t.value;
    case "int":
      return new RawInt(t.value);
    case "null":
      return null;
    case "param": {
      const a = args[t.index];
      if (t.field === "whole") {
        if (typeof a === "bigint") {
          return new RawInt(a.toString());
        }
        invariant(typeof a === "string" || typeof a === "boolean", `parameter ${t.index} is not a value to send`);
        return a;
      }
      const hold = a as Hold | Collection;
      invariant(hold?.amount instanceof Amount, `parameter ${t.index} is not a hold`);
      return t.field === "amount"
        ? formatMajor(toCurrencyScale(hold.amount), defaultScale(hold.amount.currency))
        : hold.amount.currency;
    }
  }
}

/** `JSON.stringify` with {@link RawInt} written as its digits. */
export function toJson(v: unknown): string {
  if (v instanceof RawInt) {
    return v.digits;
  }
  if (Array.isArray(v)) {
    return `[${v.map(toJson).join(",")}]`;
  }
  if (v !== null && typeof v === "object") {
    return `{${Object.entries(v).map(([k, x]) => `${JSON.stringify(k)}:${toJson(x)}`).join(",")}}`;
  }
  return JSON.stringify(v);
}
