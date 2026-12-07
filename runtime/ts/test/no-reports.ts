import type { ReportLog } from "../src/contradictions.js";

/** A report log that checks nothing, for tests about something else (ADR-0065). */
export const noReports: ReportLog = { reported: async () => undefined };
