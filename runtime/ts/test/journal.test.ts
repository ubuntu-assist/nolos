import { createHash } from "node:crypto";

import { describe, expect, it } from "vitest";

import { Amount, canonicalize, GENESIS, hashEntry, Journal, ManualClock, NolosInternalError, Pin } from "../src/index.js";
import type { JournalEntry, JsonValue } from "../src/index.js";

describe("RFC 8785 canonicalization", () => {
  it("sorts keys by UTF-16 code units (RFC 8785 §3.2.3)", () => {
    const input: JsonValue = {
      "€": "Euro Sign",
      "\r": "Carriage Return",
      "דּ": "Hebrew Letter Dalet With Dagesh",
      "1": "One",
      "😀": "Emoji: Grinning Face",
      "\u0080": "Control",
      "ö": "Latin Small Letter O With Diaeresis",
    };
    // Compare the text: `Object.keys` lists the integer-like key "1" first, whatever the order.
    const order: string[] = ["\r", "1", "\u0080", "ö", "€", "😀", "דּ"];
    const pairs = order.map((k) => `${JSON.stringify(k)}:${JSON.stringify((input as Record<string, string>)[k])}`);
    expect(canonicalize(input)).toBe(`{${pairs.join(",")}}`);
  });

  it("escapes strings as RFC 8785 §3.2.2.2 does", () => {
    // The RFC's own input and output, as raw text so nothing decodes them on the way.
    const s = JSON.parse(String.raw`"\u20ac$\u000F\u000aA'\u0042\u0022\u005c\\\"\/"`) as string;
    expect(canonicalize({ string: s })).toBe(String.raw`{"string":"€$\u000f\nA'B\"\\\\\"/"}`);
  });

  it("writes literals and nests without whitespace", () => {
    expect(canonicalize({ b: [null, true, false], a: { d: 1, c: "x" } })).toBe(
      '{"a":{"c":"x","d":1},"b":[null,true,false]}',
    );
  });

  it("writes bigints and amounts as strings, never as numbers", () => {
    expect(canonicalize({ n: 2n ** 70n })).toBe('{"n":"1180591620717411303424"}');
    expect(canonicalize({ fee: Amount.of(150n, "USD") })).toBe(
      '{"fee":{"currency":"USD","minor":"150","scale":2}}',
    );
  });

  it("refuses floats, unsafe integers, undefined, class instances and Pins", () => {
    const bad: unknown[] = [
      { x: 1.5 },
      { x: Number.MAX_SAFE_INTEGER + 1 },
      { x: undefined },
      { x: new Date(0) },
      { x: new Pin("1234") },
      { deep: [{ deeper: { pin: new Pin("9999") } }] },
    ];
    for (const v of bad) {
      expect(() => canonicalize(v as JsonValue)).toThrow(NolosInternalError);
    }
  });
});

describe("Journal", () => {
  it("chains each entry to the one before", () => {
    const clock = new ManualClock(1_700_000_000_000);
    const journal = new Journal(clock);
    const first = journal.emit("reserve", { wallet: "w1", amount: Amount.of(5000n, "XAF") });
    clock.advance(10);
    const second = journal.emit("post", { hold: "h1" });
    expect(first.seq).toBe(0);
    expect(first.prevHash).toBe(GENESIS);
    expect(second.prevHash).toBe(first.hash);
    expect(second.createdAt).toBe(1_700_000_000_010);
    expect(Journal.verify(journal.entries())).toBeUndefined();
  });

  it("hashes the canonical form with SHA-256", () => {
    const e = new Journal(new ManualClock(0)).emit("k", { a: 1n });
    const canonical = '{"createdAt":0,"kind":"k","payload":{"a":"1"},"prevHash":"' + GENESIS + '","seq":0}';
    expect(e.hash).toBe(createHash("sha256").update(canonical).digest("hex"));
    expect(hashEntry(e)).toBe(e.hash);
  });

  it("finds the first entry that was changed", () => {
    const journal = new Journal(new ManualClock(0));
    for (const kind of ["a", "b", "c"]) {
      journal.emit(kind, { kind });
    }
    const entries = [...journal.entries()];
    const tampered: JournalEntry[] = entries.map((e, i) => (i === 1 ? { ...e, payload: { kind: "x" } } : e));
    expect(Journal.verify(tampered)).toBe(1);
    expect(Journal.verify(entries.slice(1))).toBe(0);
  });

  it("never records a Pin, and appends nothing when it refuses", () => {
    const journal = new Journal(new ManualClock(0));
    expect(() => journal.emit("session", { pin: new Pin("1234") } as unknown as JsonValue)).toThrow(
      NolosInternalError,
    );
    expect(journal.entries()).toHaveLength(0);
  });

  it("is reproducible: the same entries hash the same", () => {
    const run = () => {
      const j = new Journal(new ManualClock(5));
      j.emit("credit", { to: "acct", m: Amount.of(1n, "XAF") });
      return j.entries().map((e) => e.hash);
    };
    expect(run()).toEqual(run());
  });
});
