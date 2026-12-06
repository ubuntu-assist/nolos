# 04 — Compiler Architecture

## 1. Pipeline

```
 source (.nolos)
   │  nolos-lexer      lexical analysis (DFA)          → Token stream
   │  nolos-parser     syntax analysis (rec. descent)  → AST (+ error nodes)
   │  nolos-resolve    name resolution                  → HIR
   │  nolos-typeck     types, kinds, currency/scale     → typed HIR
   │  nolos-mir        CFG construction                 → MIR
   │  nolos-check      linearity, typestate, exhaustiveness, budgets, idempotency
   │  nolos-ir         lowering MIR → Nolos IR (SSA, effects explicit) + IR verifier
   │  nolos-opt        optimizations on IR
   │  nolos-codegen-*  ts | kotlin | go                 → host source + runtime manifest
   ▼
 generated code + reconciliation state machines + audit schema
```

Rule: each stage depends only on earlier stages' crates. Backends depend only on `nolos-ir`.
Shared leaf crates (`nolos-span`, `nolos-diagnostics`, `nolos-currency`) may be used by any
stage. The lexer takes a `&CurrencyTable` from the driver (ADR-0012).
It also takes the package's keyword tables (`lex_with(.., Keywords)`): the driver reads
`nolos.toml` before lexing, and `Lexed::language` says whether a module is English or French
(ADR-0056). The prelude and adapters are always lexed as English.

## 2. Cargo workspace

```
crates/
├── nolos-span          FileId, Span, SourceMap
├── nolos-diagnostics   Diagnostic, codes registry, rendering
├── nolos-currency      ISO 4217 table, CurrencyTable (leaf crate, no deps; ADR-0012)
├── nolos-syntax        Token, TokenKind, AST definitions, pretty-printer
├── nolos-lexer
├── nolos-parser
├── nolos-hir           HIR definitions, DefId, LocalId
├── nolos-resolve
├── nolos-types         Ty, Kind, unification; re-exports nolos-currency
├── nolos-typeck
├── nolos-mir           MIR + CFG builder
├── nolos-check         dataflow framework + analyses (one module per guarantee)
├── nolos-ir            Nolos IR, builder, verifier, textual format (.kir)
├── nolos-opt           passes
├── nolos-codegen-ts
├── nolos-codegen-kotlin
├── nolos-codegen-go
├── nolos-rails         rail adapter schema loader + built-in adapters
├── nolos-sim           fault-injection rail simulator (executes Nolos IR directly, ADR-0046)
├── nolos-driver        orchestrates the pipeline; salsa database (from M5)
├── nolos-fmt           formatter
├── nolos-lsp           language server (lsp-server, ADR-0055)
├── nolos-cli           `nolos` binary
└── nolos-tests         tests of a phase on compiled programs; no phase crate depends on the driver
```

## 3. Core data structures

- **Spans** everywhere; diagnostics reference spans only, never line/col.
- **Arenas + IDs**: `AstId`, `HirId`, `LocalId`, `BlockId`, `ValueId`. No `Rc<RefCell<…>>`.
- **Interning**: symbols (`Symbol(u32)`) and types (`TyId`) interned in a context.
- **Error tolerance**: every phase has an `Error` variant (`Ty::Error`, `Expr::Error`) that
  unifies with anything and suppresses cascaded diagnostics.

## 4. Driver and incrementality

- M1–M4: the driver is a plain function pipeline: `check(files) -> (Diagnostics, Option<Ir>)`.
  Since M3 `nolos_driver::check` loads the embedded prelude (`prelude.sig.nolos`, ADR-0028),
  lexes, parses, resolves and type-checks a package, and checks its accounts against
  `nolos.toml`. A broken prelude is an internal compiler error (exit 2).
- An incremental `salsa` database is **deferred** (ADR-0053): the full check, from source text
  to verified IR, takes 3.9 ms (median) on the examples package and 24 ms (p95) on a synthetic
  package of 50 flows, 20 fns, 5 sessions, 5 tariffs and 3 adapters
  (`crates/nolos-driver/benches/pipeline.rs`, `scripts/bench-report.py`). The language server
  re-runs the full check of the package on each change, after a 150 ms debounce, through
  `nolos_driver::check_package`, the function `nolos check` calls (ADR-0055); edit to
  diagnostics is 198 ms at p95 on the synthetic package, debounce included.
- Revisit when the full check's p95 passes 100 ms on a real package, or when the language
  server's latency draws complaints. ADR-0053 lists what must come first: position ids instead
  of absolute spans, stable definition ids, adapters as inputs instead of a global lookup, type
  checking per body over shared signatures and types, cycle-safe recursive analyses, and a query
  list that covers sessions, tariffs, binding options, `nolos.toml`, effects and budgets.

## 5. CLI

```
nolos check  <files|dir>                          diagnostics only
nolos build  <files|dir> --target ts|kotlin|go --out DIR
nolos test   <files|dir> [--simulate faults]      run @test fns on nolos-sim (ADR-0047); a file
                                                 without them runs its flows with fixtures
nolos fmt    <files|dir> [--check]                format .nolos and .rail.nolos (ADR-0054); with
                                                 --check, list unformatted files, change nothing
nolos explain N0102                               long-form docs for a code
nolos ir     <file>                               dump Nolos IR (debug)
nolos lsp                                         language server on stdio (ADR-0055)
nolos escalations list|show|resolve|approve --host <module.js>
                                                 review and resolve escalations with evidence,
                                                 through the runtime (ADR-0058)
```

Exit codes: 0 ok, 1 diagnostics with errors, 2 internal compiler error.

## 6. Project file `nolos.toml`

```toml
[package]
name = "wallet-core"
version = "0.1.0"

[build]
targets = ["ts"]
keywords = "en"          # or "fr"

[ledger]
backend = "postgres"     # postgres | tigerbeetle | formance
latency = "50ms"

[currencies]             # `max`: the largest amount in minor units, for N0602 (ADR-0052);
XAF = { scale = 0, max = "10000000" }   # `scale` overrides are planned (`01` §3.1)

[rails]                  # the package's own adapter files, imported as `rails::<stem>` (ADR-0062)
adapters = ["rails/mtn_cm.rail.nolos"]

[rails.MTN_MoMo]         # planned: a binding's collection account (`01` §11)
collection_account = "acct:mtn-collection"

[accounts]               # house accounts declared in source, mapped to ledger ids (ADR-0026)
revenue = "acct:revenue"
```

The directory of `nolos.toml` is the **package root**: every `.nolos` file below it (except
`*.rail.nolos`, and `*.sig.nolos`, which is N0910) is a module, named by its relative path (`payments/p2p.nolos` is
`payments::p2p`). `nolos check FILE` resolves the whole package, so imports work, and reports
the diagnostics of `FILE` and of `nolos.toml`. Without a `nolos.toml`, the file's directory
is the root and the account check (N0907, N0908) is skipped. A malformed `nolos.toml` is
N0909, and nothing else of the package is reported until it is fixed.

## 7. Internal compiler errors

Panics are caught at the driver boundary and reported as `ICE` with the phase name, the input
file and a request to file a bug. CI fuzzing treats any ICE as a failure.
