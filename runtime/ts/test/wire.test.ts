// The runtime's amount parser agrees with the compiler's (ADR-0037 decision 11): both run the
// vectors `nolos_rails` writes to `tests/rails/amounts.json`.
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import { formatMajor, parseMajor } from "../src/index.js";

interface Vectors {
  readonly parse: readonly { readonly text: string; readonly scale: number; readonly minor: string | null }[];
  readonly format: readonly { readonly minor: string; readonly scale: number; readonly text: string }[];
}

const vectors = JSON.parse(readFileSync(new URL("../../../tests/rails/amounts.json", import.meta.url), "utf8")) as Vectors;

describe("amounts on the wire", () => {
  it("has vectors", () => {
    expect(vectors.parse.length).toBeGreaterThan(100);
    expect(vectors.format.length).toBeGreaterThan(10);
  });

  it("parses exactly as nolos_rails::parse_major", () => {
    for (const v of vectors.parse) {
      const want = v.minor === null ? undefined : BigInt(v.minor);
      expect(parseMajor(v.text, v.scale), `${JSON.stringify(v.text)} at scale ${v.scale}`).toBe(want);
    }
  });

  it("formats exactly as nolos_rails::format_major", () => {
    for (const v of vectors.format) {
      expect(formatMajor(BigInt(v.minor), v.scale)).toBe(v.text);
    }
  });

  it("never writes a negative amount", () => {
    expect(() => formatMajor(-1n, 2)).toThrow(RangeError);
  });
});
