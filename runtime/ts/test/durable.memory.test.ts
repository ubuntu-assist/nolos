import { InMemoryDeferStore, InMemoryDurable, InMemoryLedger, Journal } from "../src/index.js";
import { durableSuite } from "./durable.js";

// Two "processes" over one in-memory ledger, durable store and journal (ADR-0043).
durableSuite("Atomic segments in memory", async (clock) => {
  const ledger = new InMemoryLedger(clock);
  const journal = new Journal(clock);
  const durable = new InMemoryDurable(ledger, journal);
  const defers = new InMemoryDeferStore(ledger, journal);
  const s = { ledger, durable, journal, defers, kinds: async () => journal.entries().map((e) => e.kind) };
  return { a: s, again: () => s };
});
