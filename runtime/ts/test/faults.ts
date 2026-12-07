// `crash_after(n)` (ADR-0044 decision 1, `08` §3): the process crashes right after its n-th
// effect, counting committed segments and network steps (a request sent, a status asked, a quote
// asked). The simulator item reuses the same fault.
import type { DeferStore, DurableStore, Step } from "../src/index.js";

/** A simulated crash: the process stops here. */
export class Crash extends Error {}

/** One process's effects, and the crash after the `n`-th, if `n` is given. */
export class CrashAfter {
  /** Each effect, in order: `commit:<step tag>` or `rail`, `status`, `quote`. */
  readonly trace: string[] = [];

  constructor(readonly n?: number) {}

  private effect(what: string): void {
    this.trace.push(what);
    if (this.trace.length === this.n) {
      throw new Crash(`crash_after(${this.n}): ${what}`);
    }
  }

  /** `store`, counting each committed segment. */
  durable(store: DurableStore): DurableStore {
    return new Proxy(store, {
      get: (t, p, r) => {
        const v: unknown = Reflect.get(t, p, r);
        if (p === "segment") {
          return async (fn: never) => {
            const step = (await (v as (f: never) => Promise<Step>).call(t, fn)) as Step;
            this.effect(`commit:${step.tag}`);
            return step;
          };
        }
        return typeof v === "function" ? (v as (...a: unknown[]) => unknown).bind(t) : v;
      },
    });
  }

  /** `store`, whose arm runs count each committed segment. */
  defers(store: DeferStore): DeferStore {
    return {
      insert: (l, row) => store.insert(l, row),
      recordCallback: (...a) => store.recordCallback(...a),
      unactedCallbacks: () => store.unactedCallbacks(),
      markCallbackActed: (id) => store.markCallbackActed(id),
      lease: (...a) => store.lease(...a),
      reschedule: (...a) => store.reschedule(...a),
      release: (...a) => store.release(...a),
      locked: (...a) => store.locked(...a),
      get: (id) => store.get(id),
      run: (...a) => this.durable(store.run(...a)),
    };
  }

  /** `rails`, counting each request and each status asked, once it has happened. */
  rails<R extends object>(rails: R): R {
    const out: Record<string, unknown> = {};
    for (const [binding, client] of Object.entries(rails as Record<string, Record<string, unknown>>)) {
      const wrapped: Record<string, unknown> = { ...client };
      for (const [name, f] of Object.entries(client)) {
        if (typeof f === "function") {
          wrapped[name] = async (...args: unknown[]) => {
            const answer: unknown = await (f as (...a: unknown[]) => Promise<unknown>).apply(client, args);
            this.effect(name === "status" ? "status" : "rail");
            return answer;
          };
        }
      }
      out[binding] = wrapped;
    }
    return out as R;
  }

  /** An FX source, counting each quote asked. */
  fx<F extends { quote: (...a: never[]) => Promise<unknown> }>(fx: F): F {
    return {
      ...fx,
      quote: async (...a: never[]) => {
        const q = await fx.quote(...a);
        this.effect("quote");
        return q;
      },
    };
  }
}
