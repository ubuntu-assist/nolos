// A host module for `nolos escalations`, as a deployment writes one: given the policy, the queue
// over its ledger, rails and statements, and who is running the command. This one shares the
// test's in-memory ledger through `globalThis`.
import { EscalationQueue } from "../../src/index.js";
import type { EscalationQueueOptions, ResolutionPolicy } from "../../src/index.js";

/** What `cli.test.ts` puts in place before each command. */
export interface CliTestState {
  readonly options: Omit<EscalationQueueOptions, "policy">;
  identity: string;
  policies: ResolutionPolicy[];
  closed: number;
}

export function state(): CliTestState {
  const s = (globalThis as { nolosCliTest?: CliTestState }).nolosCliTest;
  if (s === undefined) throw new Error("no test state");
  return s;
}

export async function escalations(policy: ResolutionPolicy) {
  const s = state();
  s.policies.push(policy);
  return {
    queue: new EscalationQueue({ ...s.options, policy }),
    identity: async () => s.identity,
    close: async () => {
      s.closed += 1;
    },
  };
}
