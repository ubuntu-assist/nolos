import { Amount } from "./amount.js";
import { NolosInternalError } from "./errors.js";
import { Pin } from "./pin.js";
import type { Runtime } from "./runtime.js";
import type { FinalNote } from "./segments.js";
import { idemFrom, msisdn } from "./values.js";
import type { Customer, MerchantCode } from "./values.js";

/**
 * A USSD gateway as a session sees it (ADR-0052 S7). The host adapts its operator's API to it.
 */
export interface UssdGateway {
  /** Shows `screen` and waits for the subscriber's answer: their text, or `undefined` after `timeoutMs`. */
  ask(screen: string, timeoutMs: number): Promise<string | undefined>;
  /** Ends the USSD session, with a last screen if there is one. */
  end(screen?: string): Promise<void>;
}

/** What a step asks for, as the runtime reads it from the subscriber's text. */
export type StepInput =
  | { readonly type: "MerchantCode" }
  | { readonly type: "Pin" }
  | { readonly type: "Msisdn" }
  | { readonly type: "Int" }
  | { readonly type: "String" }
  | { readonly type: "Amount"; readonly currency: string; readonly scale: number };

/** A step's screen fn or body, and the session names it takes, in order. */
export interface StepCall<R> {
  readonly args: readonly string[];
  readonly run: (rt: Runtime<R>, args: readonly unknown[]) => Promise<unknown>;
}

/** One step of a generated session. */
export interface SessionStepSpec<R> {
  readonly name: string;
  readonly withinMs: number;
  readonly input?: StepInput;
  readonly screen?: StepCall<R>;
  /**
   * The body's synthetic flow: invoked by `flow` when the runtime can, else run directly. Its
   * `effects` are the IR's (`ledger`, `rail(B)`, `notify`, …).
   */
  readonly body?: StepCall<R> & { readonly flow: string; readonly effects: readonly string[] };
}

/** Whether a body with `effects` moves money: ledger work, a rail call or a reconciliation. */
export function movesMoney(effects: readonly string[]): boolean {
  return effects.some((e) => e === "ledger" || e === "reconcile" || e.startsWith("rail("));
}

/**
 * A session whose step body moves money, given to a runtime with no durable store (ADR-0052):
 * without one, a crash could lose the body's work or its last screen, so `createRuntime` refuses.
 */
export class SessionNeedsDurableStore extends Error {
  constructor(
    readonly session: string,
    readonly step: string,
  ) {
    super(
      `session \`${session}\`: step \`${step}\` moves money, so the runtime needs a durable store: ` +
        "give `createRuntime` both `segments` and `durable` (ADR-0052)",
    );
    this.name = "SessionNeedsDurableStore";
  }
}

/** `SessionNeedsDurableStore` for the first step of `sessions` that moves money, if any. */
export function requireDurable<R>(sessions: Readonly<Record<string, SessionSpec<R>>>): void {
  for (const [name, spec] of Object.entries(sessions)) {
    for (const step of spec.steps) {
      if (step.body !== undefined && movesMoney(step.body.effects)) {
        throw new SessionNeedsDurableStore(name, step.name);
      }
    }
  }
}

/** A generated session: its budget, screen size and steps (ADR-0052). */
export interface SessionSpec<R> {
  readonly budgetMs: number;
  readonly chars: number;
  readonly steps: readonly SessionStepSpec<R>[];
}

/** How a session ended. */
export type SessionEnd =
  | { readonly tag: "Done" }
  /** An input step timed out: nothing was done. */
  | { readonly tag: "NoAnswer"; readonly step: string }
  /** A body outlived its step: the session ended, the body ran on, and its screen went by SMS. */
  | { readonly tag: "TimedOut"; readonly step: string; readonly result: unknown };

/** The subscriber's text as `input`'s type, or `undefined` if it is not one (they are asked again). */
export function parseInput(input: StepInput, text: string): unknown {
  const t = text.trim();
  switch (input.type) {
    case "MerchantCode":
      return /^[0-9A-Za-z]{1,12}$/.test(t) ? (t as MerchantCode) : undefined;
    case "Pin":
      return /^\d{4,12}$/.test(t) ? new Pin(t) : undefined;
    case "Msisdn":
      try {
        return msisdn(t);
      } catch {
        return undefined;
      }
    case "Int":
      return /^-?\d{1,19}$/.test(t) ? BigInt(t) : undefined;
    case "String":
      return t;
    case "Amount": {
      const m = /^(\d{1,19})(?:\.(\d+))?$/.exec(t);
      if (m === null) {
        return undefined;
      }
      const frac = m[2] ?? "";
      if (frac.length > input.scale) {
        return undefined;
      }
      const minor = BigInt((m[1] as string) + frac.padEnd(input.scale, "0"));
      return Amount.of(minor, input.currency, input.scale);
    }
  }
}

/** Waits `ms` milliseconds, then resolves `"timeout"`; `cancel` stops the timer. */
function timer(ms: number): { done: Promise<"timeout">; cancel: () => void } {
  let handle: ReturnType<typeof setTimeout> | undefined;
  const done = new Promise<"timeout">((resolve) => {
    handle = setTimeout(() => resolve("timeout"), Math.max(0, ms));
  });
  return { done, cancel: () => clearTimeout(handle) };
}

/**
 * Plays session `spec` over `gateway` for `customer` (ADR-0052 S7). Each input step shows its
 * screen and waits for an answer within its budget; a bad answer is asked for again. Each body
 * runs as an invocation of its synthetic flow, `ussd:<session>:<step>`, when the runtime has a
 * durable store, any `Pin` passed in memory only. A step without an input shows its screen as
 * the session's last. A body that outlives its step ends the USSD session but runs on, as a flow
 * would, and its screen goes to the customer by SMS.
 */
export async function runSession<R>(
  rt: Runtime<R>,
  spec: SessionSpec<R>,
  gateway: UssdGateway,
  opts: { readonly sessionId: string; readonly customer: Customer; readonly durable?: boolean; readonly name?: string },
): Promise<SessionEnd> {
  if (opts.durable !== true) {
    requireDurable({ [opts.name ?? "session"]: spec });
  }
  const names = new Map<string, unknown>([
    ["customer", opts.customer],
    ["key", idemFrom(opts.sessionId)],
  ]);
  const values = (call: StepCall<R>) =>
    call.args.map((a) => {
      if (!names.has(a)) {
        throw new NolosInternalError(`session name \`${a}\` is not bound`);
      }
      return names.get(a);
    });
  let ended = false;
  for (const step of spec.steps) {
    const screen = step.screen === undefined ? undefined : String(await step.screen.run(rt, values(step.screen)));
    if (step.input !== undefined) {
      const deadline = rt.clock.now() + step.withinMs;
      let value: unknown;
      while (value === undefined) {
        const left = deadline - rt.clock.now();
        const text = left > 0 ? await gateway.ask(screen ?? "", left) : undefined;
        if (text === undefined) {
          await gateway.end();
          return { tag: "NoAnswer", step: step.name };
        }
        value = parseInput(step.input, text);
      }
      names.set(step.name, value);
      continue;
    }
    if (step.body !== undefined) {
      const body = step.body;
      const args = values(body);
      // One decision, taken in the body's final segment (ADR-0052 S7): has the step outlived its
      // budget? Then the screen is written to the outbox in that segment's transaction, and the
      // USSD session ends without it; otherwise it is shown.
      const deadline = rt.clock.now() + step.withinMs;
      let late = false;
      let decision: boolean | undefined;
      const decide = () => {
        decision ??= late || rt.clock.now() >= deadline;
        return decision;
      };
      const note: FinalNote | undefined = screen === undefined ? undefined : {
        to: opts.customer.msisdn,
        text: screen,
        id: `ussd:${opts.sessionId}:${step.name}:screen`,
        when: decide,
      };
      const durable = opts.durable === true;
      const run: Promise<unknown> = durable
        ? rt.invoke(body.flow, args, { invocationId: `ussd:${opts.sessionId}:${step.name}`, ...(note === undefined ? {} : { note }) })
        : body.run(rt, args);
      const clock = timer(step.withinMs);
      let ended = false;
      void clock.done.then(async () => {
        if (decision === undefined) {
          // The step is over before its body's end was decided: the USSD session ends now.
          late = true;
          ended = true;
          await gateway.end();
        }
      });
      const result = await run;
      clock.cancel();
      const timedOut = durable ? decide() : late;
      if (timedOut) {
        if (!ended) {
          await gateway.end();
        }
        if (!durable && screen !== undefined) {
          // Without a durable store there is no outbox: the notifier is the only way.
          await rt.notify.sms(opts.customer.msisdn, screen, `ussd:${opts.sessionId}:${step.name}:screen`);
        }
        return { tag: "TimedOut", step: step.name, result };
      }
    }
    if (screen !== undefined) {
      await gateway.end(screen);
      ended = true;
      break;
    }
  }
  if (!ended) {
    await gateway.end();
  }
  return { tag: "Done" };
}
