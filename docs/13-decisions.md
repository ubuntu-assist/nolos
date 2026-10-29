# 13 — Architecture Decision Records

Append new ADRs at the end. Never edit an accepted ADR; supersede it with a new one.
Format: context → decision → consequences. Status: Proposed | Accepted | Superseded by ADR-N.

---

## ADR-0001 — Nolos is a compile-to-host DSL, not a new platform
**Status:** Accepted
**Context:** Adoption is the main risk. Teams will not replace their stacks.
**Decision:** Nolos generates TypeScript, Kotlin and Go source plus a thin runtime. No VM.
**Consequences:** Easy pilots; codegen must produce idiomatic, readable code. If the pilot
fails to reduce incidents, the fallback is a TS linter + SDK enforcing a subset of the rules.

## ADR-0002 — Compiler written in Rust; no self-hosting
**Status:** Accepted
**Decision:** Rust stable, Cargo workspace, hand-written lexer and parser.
**Consequences:** Good error recovery and LSP; WASM build of the checker for a web playground.

## ADR-0003 — Separate `Amount` (Copy) from `Money` (Linear)
**Status:** Accepted
**Context:** Early drafts used one `Money` type for both prices and funds, which made fees,
comparisons and tariffs either impossible (linear) or unsound (copyable).
**Decision:** `Amount<C,S>` is a Copy quantity; `Money<C,S>` is linear funds, obtainable only
from internal-custody `post`, `capture`, conversion, or allowance spends.
**Consequences:** Conservation is provable; literals are always `Amount`.

## ADR-0004 — Three-valued `Outcome`, with `Unknown` never coverable by `_`
**Status:** Accepted
**Decision:** See spec §4. `?` cannot propagate `Unknown`.

## ADR-0005 — Typestate and linearity share one dataflow framework on MIR
**Status:** Accepted
**Decision:** Analyses run on a CFG (MIR), not the AST, and are re-verified on Nolos IR.

## ADR-0006 — No unbounded loops or recursion
**Status:** Accepted
**Decision:** Only `for` over finite lists; recursion is N0701.
**Consequences:** Budget analysis is a longest-path computation on a DAG.

## ADR-0007 — Rail semantics live in adapters, not the core language
**Status:** Accepted
**Context:** Mojaloop replays duplicates; GSMA rejects them; versions differ (PATCH vs PUT).
**Decision:** `idempotency`, `custody`, `timeout`, status/lookup endpoints are adapter fields.

## ADR-0008 — Durable defers use the outbox pattern in the ledger database
**Status:** Accepted
**Decision:** Defer state is written in the same transaction as the hold state change.

## ADR-0009 — License
**Status:** Proposed
**Options:** Apache-2.0 for compiler + runtimes (adoption), with commercial hosted runtime
and certified adapters. Decide before first public release.

## ADR-0010 — Rounding is always explicit
**Status:** Accepted
**Decision:** Any operation that can lose precision requires `round = up|down|half_even|half_up`.

## Open questions

- Q1: Should `split` with non-literal parts be allowed outside `split_by` (runtime check N0110)?
- Q2: Static max length for `Msisdn`/`String` in screen checks — annotate or infer?
- Q3: How should refunds after `Aborted` on a payout (remittance) be modelled — a standard
  library flow, or a required `on_abort` clause?
- Q4: Localised diagnostics — ship French at M5 or later?
