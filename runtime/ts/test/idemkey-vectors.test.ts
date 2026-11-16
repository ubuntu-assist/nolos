// The bytes of an `IdemKey` (ADR-0050 decision 3): `tests/vectors/idemkey.json` gives typed
// inputs and the keys `idemFrom` and `idemDerive` make of them. The simulator checks the same file
// (`crates/nolos-sim/tests/vectors.rs`), and so will the Kotlin and Go runtimes.
// `NOLOS_UPDATE_VECTORS=1` rewrites the expected keys from this runtime.
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

import { Amount, idemDerive, idemFrom, idemKey } from "../src/index.js";

const FILE = fileURLToPath(new URL("../../../tests/vectors/idemkey.json", import.meta.url));

/** A typed input, as the file writes it. */
type Typed =
  | { readonly int: string }
  | { readonly str: string }
  | { readonly bool: boolean }
  | { readonly unit: null }
  | { readonly amount: { readonly minor: string; readonly currency: string; readonly scale: number } }
  | { readonly wallet: string }
  | { readonly list: readonly Typed[] }
  | { readonly record: Readonly<Record<string, Typed>> }
  | { readonly enum: { readonly tag: string; readonly result?: boolean; readonly payload: readonly Typed[] } };

interface Vector {
  readonly name: string;
  readonly value: Typed;
  readonly base: string;
  from: string;
  derive: string;
}

/** The runtime value generated code would hold for `t`. */
function native(t: Typed): unknown {
  if ("int" in t) return BigInt(t.int);
  if ("str" in t) return t.str;
  if ("bool" in t) return t.bool;
  if ("unit" in t) return undefined;
  if ("amount" in t) return Amount.of(BigInt(t.amount.minor), t.amount.currency, t.amount.scale);
  if ("wallet" in t) return { kind: "wallet", id: t.wallet };
  if ("list" in t) return t.list.map(native);
  if ("record" in t) return Object.fromEntries(Object.entries(t.record).map(([k, v]) => [k, native(v)]));
  const { tag, result, payload } = t.enum;
  // As `nolos-codegen-ts` makes an enum value (`enum.make`).
  const field = result === true && tag === "Err" ? "error" : "value";
  if (payload.length === 0) return result === true ? { tag, [field]: undefined } : { tag };
  if (payload.length === 1) return { tag, [field]: native(payload[0] as Typed) };
  return { tag, value: payload.map(native) };
}

describe("IdemKey bytes (ADR-0050)", () => {
  const file = JSON.parse(readFileSync(FILE, "utf8")) as { about: string; vectors: Vector[] };

  it("has vectors", () => {
    expect(file.vectors.length).toBeGreaterThan(10);
  });

  for (const v of file.vectors) {
    it(v.name, () => {
      const value = native(v.value);
      const from = idemFrom(value);
      const derive = idemDerive(idemKey(v.base), value);
      if (process.env["NOLOS_UPDATE_VECTORS"] === "1") {
        v.from = from;
        v.derive = derive;
      } else {
        expect(from).toBe(v.from);
        expect(derive).toBe(v.derive);
      }
    });
  }

  if (process.env["NOLOS_UPDATE_VECTORS"] === "1") {
    it("writes the file", () => {
      writeFileSync(FILE, `${JSON.stringify(file, null, 2)}\n`);
    });
  }
});
