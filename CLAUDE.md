# CLAUDE.md — Instructions for Claude Code

You are building **Nolos**, a domain-specific programming language for money moving over
unreliable, multi-party networks (mobile money, USSD, payment switches, offline wallets).

> One-liner: **Nolos — the programming language where a lost transaction won't compile.**

Read this file first in every session. Then read the doc relevant to your current task.

## Document map

| File | Read when |
|---|---|
| `docs/00-vision.md` | Always, once per session. Why Nolos exists, non-goals. |
| `docs/01-language-spec.md` | Implementing any language feature. **Source of truth for semantics.** |
| `docs/02-grammar.md` | Lexer and parser work. **Source of truth for syntax.** |
| `docs/03-type-system.md` | Type checker, linearity, typestate, exhaustiveness, budgets. |
| `docs/04-compiler-architecture.md` | Crate layout, pipeline, query engine, data structures. |
| `docs/05-ir.md` | Lowering AST → Nolos IR, IR verifier, optimizations. |
| `docs/06-codegen.md` | TypeScript / Kotlin / Go backends. |
| `docs/07-runtime.md` | Runtime libraries the generated code depends on. |
| `docs/08-rails.md` | Rail adapter schema, GSMA MM, Mojaloop, simulator. |
| `docs/09-diagnostics.md` | Error codes, message format. Add every new error here. |
| `docs/10-testing.md` | Test strategy, golden files, fuzzing, simulator tests. |
| `docs/11-roadmap.md` | **What to build next.** Milestones with acceptance criteria. |
| `docs/12-examples.md` | Canonical example programs. They must always compile. |
| `docs/13-decisions.md` | Architecture Decision Records. Append, never rewrite. |

## Ground rules

1. **Spec first.** If an implementation question is not answered by `01-language-spec.md`,
   `02-grammar.md` or `03-type-system.md`, stop and ask the user, or propose a spec change
   and record it in `13-decisions.md` before coding it.
2. **Work milestone by milestone** from `docs/11-roadmap.md`. Do not start a milestone until
   the previous one meets its acceptance criteria. Mark completed items `[x]`.
3. **Never weaken a guarantee to make a test pass.** The five core guarantees (see
   `00-vision.md`) are the product. A failing soundness test is a bug in the compiler.
4. **Every diagnostic has a code** (`N####`) registered in `docs/09-diagnostics.md`, a
   primary span, and a help message. Add a failing-program test for each code.
5. **Every example in `docs/12-examples.md`** lives as a file in `examples/` and is compiled
   in CI. If you change syntax, update all examples in the same change.
6. **No floats for money, anywhere** — not in the compiler, runtime, or generated code.
   Use integer minor units (`i128` in Rust, `bigint` in TS, `Long`/`BigInteger` in Kotlin,
   `int64`/`big.Int` in Go).
7. **Keep phases separate.** Lexer knows nothing about types; the type checker never emits
   code; backends consume only verified Nolos IR, never the AST.
8. **Never commit or push unless the full test run has just passed:** `cargo fmt --all --check`,
   `cargo clippy --workspace --all-targets -- -D warnings`,
   `cargo test --workspace --no-fail-fast` and `scripts/pg-test.sh`, with the result read
   before `git commit`. Never chain a commit after a test command. `scripts/pg-test.sh` is
   `npm test` in `runtime/ts` against a throwaway Postgres 16 container (started, used, removed),
   with the Postgres suites and the differential suite required, as CI runs them: memory and
   PGlite alone do not catch what only a real Postgres does.

## Tech stack

- Compiler: **Rust (stable, edition 2021)**, Cargo workspace.
- Parsing: hand-written lexer + recursive-descent parser (no parser generators).
- Diagnostics: `codespan-reporting` (or `ariadne`).
- Incrementality: plain function pipeline; a `salsa` query engine is deferred by ADR-0053 until
  its trigger (full check p95 over 100 ms on a real package, or LSP latency complaints).
- LSP: `lsp-server` + `lsp-types` (ADR-0055; `lsp-server` pinned to 0.7.8 for Rust 1.75).
- Tests: `cargo test`, `insta` (snapshot/golden), `proptest`, `cargo-fuzz`.
- Runtime targets: Node.js 20+ (TypeScript), JVM 17+ (Kotlin), Go 1.22+.

## Commands

```bash
cargo build --workspace
cargo test --workspace
cargo insta review                      # accept/reject snapshot changes
cargo run -p nolos-cli -- check examples/p2p.nolos   # exits 1 (N0916) until offline.nolos compiles (M8)
cargo run -p nolos-cli -- build examples/p2p.nolos --target ts --out out/
cargo run -p nolos-cli -- test examples/p2p.nolos --simulate timeout,late_success
cargo clippy --workspace --all-targets -- -D warnings   # exactly as CI runs it
cargo +nightly fuzz run lexer corpus/lexer ../examples ../tests/lexer -- -dict=lexer.dict -max_total_time=300   # from fuzz/
cargo +nightly fuzz run parser corpus/parser ../examples ../tests/parser/ok ../tests/parser/err -- -dict=parser.dict -max_total_time=300   # from fuzz/
cargo +nightly fuzz run kir_parser corpus/kir_parser ../tests/ir/verify -- -dict=kir.dict -max_total_time=300   # from fuzz/
cargo +nightly fuzz run verifier corpus/verifier ../tests/ir/verify ../tests/ir/pending regressions/verifier -- -dict=kir.dict -max_total_time=300   # from fuzz/
cargo run -p nolos-cli -- ir examples/p2p.nolos         # print verified IR
NOLOS_UPDATE_GOLDEN=1 cargo test -p nolos-driver --test codegen   # regenerate tests/codegen/ts/out
NOLOS_UPDATE_GOLDEN=1 cargo test -p nolos-rails --test loader     # regenerate tests/rails/amounts.json
(cd runtime/ts && npm ci && npm test)                   # typecheck, no-floats check, vitest
scripts/pg-test.sh                      # npm test on a throwaway Postgres 16, + differential (needs docker)
scripts/pg-test.sh --no-diff            # the same without the differential suite
cargo fmt --all
```

## Slash commands (in `.claude/commands/`)

- `/next-milestone` — plan and build the next unfinished roadmap milestone
- `/add-diagnostic <desc>` — add an error code end to end
- `/spec-change <change>` — ADR-first spec change
- `/check-examples` — keep docs examples and `examples/` in sync and compiling
- `/corpus-case <incident>` — turn a real incident into a bug-corpus test

## Coding conventions

- `#![deny(unsafe_code)]` in every crate except where explicitly justified in an ADR.
- No `unwrap()`/`expect()` in compiler crates outside tests; return diagnostics.
- Arena/ID-based data structures (`la-arena` or `id-arena`) for AST, HIR, IR.
- Spans on every node: `Span { file: FileId, start: u32, end: u32 }`.
- Public items get `///` docs. Keep modules < ~800 lines.
- Commit messages: `area: summary` (e.g. `typeck: enforce linear drop check (N0102)`).

## Definition of done (per task)

- [ ] Spec/grammar updated if behavior changed
- [ ] Positive and negative tests added (snapshot of diagnostics for negatives)
- [ ] `cargo test`, `clippy`, `fmt` pass
- [ ] Examples still compile
- [ ] Roadmap checkbox ticked; ADR added if a design choice was made
