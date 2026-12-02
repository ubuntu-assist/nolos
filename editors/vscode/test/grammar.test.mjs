// The grammars, loaded as VS Code loads them (vscode-textmate + Oniguruma), on every example
// and built-in adapter: each file ends outside any string or comment, and the main constructs
// get the scopes themes colour.

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

import textmate from "vscode-textmate";
import oniguruma from "vscode-oniguruma";

const require = createRequire(import.meta.url);
const here = dirname(fileURLToPath(import.meta.url));
const repo = join(here, "../../..");
const ext = join(here, "..");

const wasm = readFileSync(require.resolve("vscode-oniguruma/release/onig.wasm"));
const onig = oniguruma.loadWASM(wasm.buffer.slice(wasm.byteOffset, wasm.byteOffset + wasm.byteLength)).then(() => ({
  createOnigScanner: (p) => new oniguruma.OnigScanner(p),
  createOnigString: (s) => new oniguruma.OnigString(s),
}));

const files = {
  "source.nolos": join(ext, "syntaxes/nolos.tmLanguage.json"),
  "source.nolos-rail": join(ext, "syntaxes/nolos-rail.tmLanguage.json"),
};
const registry = new textmate.Registry({
  onigLib: onig,
  loadGrammar: async (scope) =>
    files[scope] ? textmate.parseRawGrammar(readFileSync(files[scope], "utf8"), files[scope]) : null,
});

/** Every token of `text`, as `{ text, scopes }`, and the rule stack at the end. */
async function tokenize(scope, text) {
  const grammar = await registry.loadGrammar(scope);
  let stack = textmate.INITIAL;
  const tokens = [];
  for (const line of text.split("\n")) {
    const r = grammar.tokenizeLine(line, stack);
    for (const t of r.tokens) {
      tokens.push({ text: line.slice(t.startIndex, t.endIndex), scopes: t.scopes });
    }
    stack = r.ruleStack;
  }
  return { tokens, depth: stack.depth };
}

/** Asserts that some token spelled `text` has `scope`. */
function has(tokens, text, scope) {
  const all = tokens.filter((t) => t.text === text);
  assert.ok(all.length > 0, `no token ${JSON.stringify(text)}`);
  assert.ok(
    all.some((t) => t.scopes.includes(scope)),
    `${JSON.stringify(text)}: ${all.map((t) => t.scopes.join(" ")).join(" | ")}, not ${scope}`,
  );
}

const examples = readdirSync(join(repo, "examples")).filter((f) => f.endsWith(".nolos"));
const rails = readdirSync(join(repo, "rails")).filter((f) => f.endsWith(".rail.nolos"));

test("every example and adapter ends at the top level", async () => {
  assert.ok(examples.length >= 8 && rails.length >= 3);
  for (const f of examples) {
    const { depth } = await tokenize("source.nolos", readFileSync(join(repo, "examples", f), "utf8"));
    assert.equal(depth, 1, f);
  }
  for (const f of rails) {
    const { depth } = await tokenize("source.nolos-rail", readFileSync(join(repo, "rails", f), "utf8"));
    assert.equal(depth, 1, f);
  }
});

test("programs: keywords, names, literals, strings and comments", async () => {
  const { tokens } = await tokenize("source.nolos", readFileSync(join(repo, "examples/merchant_pay.nolos"), "utf8"));
  has(tokens, "flow", "keyword.declaration.nolos");
  has(tokens, "pay", "entity.name.function.nolos");
  has(tokens, "match", "keyword.control.nolos");
  has(tokens, "defer", "keyword.control.nolos");
  has(tokens, "PayMerchant", "entity.name.type.nolos");
  has(tokens, "120s", "constant.numeric.duration.nolos");
  has(tokens, "1%", "constant.numeric.percent.nolos");
  has(tokens, "182 chars", "constant.numeric.size.nolos");
  has(tokens, "XAF", "support.constant.currency.nolos");
  has(tokens, "Merchant code:", "string.quoted.double.nolos");
  // An interpolation is code inside the string.
  has(tokens, "ask_code", "meta.interpolation.nolos");
  const { tokens: p2p } = await tokenize("source.nolos", readFileSync(join(repo, "examples/p2p.nolos"), "utf8"));
  assert.ok(p2p.some((t) => t.scopes.includes("comment.line.documentation.nolos")));
  assert.ok(p2p.some((t) => t.scopes.includes("comment.line.double-slash.nolos")));
  const { tokens: block, depth } = await tokenize("source.nolos", "/* a /* nested */ still */ flow");
  assert.equal(depth, 1);
  has(block, " still ", "comment.block.nolos");
  has(block, "flow", "keyword.declaration.nolos");
});

test("French keywords (ADR-0056) get the scopes of their English twins", async () => {
  const { tokens } = await tokenize("source.nolos", readFileSync(join(repo, "examples/p2p_fr.nolos"), "utf8"));
  has(tokens, "flux", "keyword.declaration.nolos");
  has(tokens, "p2p", "entity.name.function.nolos");
  has(tokens, "importe", "keyword.declaration.nolos");
  has(tokens, "soit", "keyword.declaration.nolos");
  for (const w of ["selon", "differe", "rapproche", "escalade"]) has(tokens, w, "keyword.control.nolos");
  const { tokens: more } = await tokenize(
    "source.nolos",
    "fonction f() { si vrai { renvoie } sinon { pour x dans xs { } } }\ncompte c: Account<XAF>\ntarif T",
  );
  has(more, "f", "entity.name.function.nolos");
  for (const w of ["si", "sinon", "renvoie", "pour", "dans"]) has(more, w, "keyword.control.nolos");
  has(more, "vrai", "constant.language.boolean.nolos");
  has(more, "compte", "keyword.declaration.nolos");
  has(more, "T", "entity.name.type.nolos");
});

test("adapters: declarations, clauses, methods and paths", async () => {
  const { tokens } = await tokenize(
    "source.nolos-rail",
    readFileSync(join(repo, "rails/mojaloop_fspiop_v1_1.rail.nolos"), "utf8"),
  );
  has(tokens, "adapter", "keyword.declaration.nolos");
  has(tokens, "Mojaloop_FSPIOP_v1_1", "entity.name.type.nolos");
  has(tokens, "transfer", "entity.name.function.nolos");
  has(tokens, "custody", "keyword.other.clause.nolos");
  has(tokens, "POST", "support.function.http-method.nolos");
  has(tokens, "$.transferState", "variable.other.json-path.nolos");
  has(tokens, "{key}", "variable.parameter.placeholder.nolos");
  has(tokens, "30d", "constant.numeric.duration.nolos");
});

test("the client serves both read-only schemes", async () => {
  const src = readFileSync(join(ext, "src/extension.ts"), "utf8");
  assert.match(src, /"nolos-rail": "nolos\/railSource"/);
  assert.match(src, /"nolos-prelude": "nolos\/preludeSource"/);
});
