import { InMemoryLedger } from "../src/index.js";
import { conformance } from "./conformance.js";

conformance("InMemoryLedger", async (clock) => new InMemoryLedger(clock));
