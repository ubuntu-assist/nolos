import { InMemoryDeferStore, InMemoryDurable, InMemoryLedger, Journal } from "../src/index.js";
import { aggregatorSuite } from "./aggregator.js";
import { callbackSuite } from "./callbacks.js";
import { contradictionSuite } from "./contradiction.js";
import { nonFinalSuite } from "./non-final.js";
import { armSuite } from "./arms.js";
import { durableSuite } from "./durable.js";
import { splitFailureSuite } from "./split-failure.js";
import type { MakeStorage } from "./durable.js";

// Two "processes" over one in-memory ledger, durable store and journal (ADR-0043).
const memory: MakeStorage = async (clock) => {
  const ledger = new InMemoryLedger(clock);
  const journal = new Journal(clock);
  const durable = new InMemoryDurable(ledger, journal);
  const defers = new InMemoryDeferStore(ledger, journal);
  const s = { ledger, durable, journal, defers, kinds: async () => journal.entries().map((e) => e.kind), entries: async () => journal.entries() };
  return { a: s, again: () => s };
};
durableSuite("Atomic segments in memory", memory);
armSuite("Durable arms in memory", memory);
splitFailureSuite("Split failure in memory", memory);
aggregatorSuite("Aggregator_Generic in memory", memory);
nonFinalSuite("Non-final failures (A1′) in memory", memory);
contradictionSuite("Rail contradictions (P1.4) in memory", memory);
callbackSuite("Callbacks (P1.3) in memory", memory);
