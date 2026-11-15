import { InMemoryDeferStore, InMemoryLedger, Journal } from "../src/index.js";
import { schedulerSuite } from "./scheduler.js";

// The same `07` §3 contract in memory (ADR-0044 decision 3).
schedulerSuite("DeferScheduler in memory", async (clock) => {
  const ledger = new InMemoryLedger(clock);
  const journal = new Journal(clock);
  return {
    ledger,
    journal,
    store: new InMemoryDeferStore(ledger, journal),
    entries: async () => journal.entries(),
  };
});
