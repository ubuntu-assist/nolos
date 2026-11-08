import { describe, expect, it } from "vitest";

import { aborted, assertNever, committed, err, none, ok, some, unknown } from "../src/index.js";
import type { Outcome, Result } from "../src/index.js";

/** What generated code does with an outcome: an exhaustive switch. */
function describeOutcome(o: Outcome<number, string, boolean>): string {
  switch (o.tag) {
    case "Committed":
      return `committed ${o.value}`;
    case "Aborted":
      return `aborted ${o.value}`;
    case "Unknown":
      return `unknown ${String(o.value)}`;
    default:
      return assertNever(o);
  }
}

describe("Outcome, Result and Option", () => {
  it("carry one field per variant", () => {
    expect(committed(1)).toEqual({ tag: "Committed", value: 1 });
    expect(aborted("no")).toEqual({ tag: "Aborted", value: "no" });
    expect(unknown(true)).toEqual({ tag: "Unknown", value: true });
    expect(ok(1)).toEqual({ tag: "Ok", value: 1 });
    expect(err("e")).toEqual({ tag: "Err", error: "e" });
    expect(some(1)).toEqual({ tag: "Some", value: 1 });
    expect(none).toEqual({ tag: "None" });
  });

  it("switch exhaustively", () => {
    expect(describeOutcome(committed(3))).toBe("committed 3");
    expect(describeOutcome(aborted("x"))).toBe("aborted x");
    expect(describeOutcome(unknown(false))).toBe("unknown false");
  });

  it("assertNever throws on a value the types ruled out", () => {
    const forged = { tag: "Lost" } as unknown as Outcome<number, string, boolean>;
    expect(() => describeOutcome(forged)).toThrow("unexpected value");
  });

  it("type a Result", () => {
    const r: Result<number, string> = ok(2);
    expect(r.tag === "Ok" ? r.value : -1).toBe(2);
  });
});
