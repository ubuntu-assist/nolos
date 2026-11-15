import { InMemoryInvocations, InMemoryLedger } from "../src/index.js";
import { invocationSuite } from "./invocations.js";

// Two "processes" over one in-memory ledger and one invocation store (ADR-0040).
invocationSuite("Invocations in memory", async (clock) => {
  const ledger = new InMemoryLedger(clock);
  const invocations = new InMemoryInvocations();
  return { a: { ledger, invocations }, b: { ledger, invocations } };
});
