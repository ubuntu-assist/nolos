import { InMemoryLedger } from "../src/index.js";
import { conformance } from "./conformance.js";
import { resolutionSuite } from "./resolution.js";

conformance("InMemoryLedger", async (clock) => new InMemoryLedger(clock));
resolutionSuite("InMemoryLedger", async (clock) => new InMemoryLedger(clock));
