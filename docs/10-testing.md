# 10 — Testing Strategy

## 1. Test layers

| Layer | Location | Tool | What |
|---|---|---|---|
| Unit | `crates/*/src` | `cargo test` | Functions inside a phase |
| Lexer golden | `tests/lexer/` | `insta` | `.nolos` → token stream |
| Parser golden | `tests/parser/{ok,err}/` | `insta` | AST / diagnostics; never panics |
| Prelude | `tests/check/snapshots/prelude.snap` | `insta` | Every prelude member with its receiver mode; a change here needs review, since a wrong signature can weaken G1 (ADR-0028) |
| Screen worst case (property) | `crates/nolos-tests/tests/screens.rs`, `tests/check/{pass/screens_utf16,fail/N0602_utf16,fail/N0602_N0701_string_field}.nolos` | `proptest`, `insta` | Random screens (GSM-7, GSM-7 extension, BMP and non-BMP text) with every bounded interpolation: no rendering is longer than N0602's worst case, in UTF-16 code units and, on a GSM-7 screen, in septets; a screen that passes fits. Pass and fail cases sit exactly at the limit (ADR-0057) |
| French keywords | `crates/nolos-parser/tests/french.rs`, `tests/check/{pass/french,fail/N0017_mixed_keywords,fail/N0909_bad_keywords}`, `crates/nolos-fmt/tests/roundtrip.rs`, `crates/nolos-lsp/tests/{grammar,protocol}.rs`, `editors/vscode/test/grammar.test.mjs` | `cargo test`, `insta`, `node --test` | `p2p_fr.nolos` parses to the tree of `p2p.nolos`; every French keyword lexes to its English token, ASCII only; mixing languages in a module is N0017 once; French words are names without `keywords = "fr"`; `nolos fmt` keeps each module's language; the grammar highlights both tables; the language server checks with the package's tables (ADR-0056) |
| Docs examples | `crates/nolos-parser/tests/docs_examples.rs` | `insta` | `12-examples.md` blocks equal `examples/`; negative examples parse and cite registered codes |
| Check | `tests/check/{pass,fail,pending}/` | `insta` | Programs that must compile (HIR and type snapshot) / must be rejected (diagnostics); a file or a package directory per case; each `fail/` case names its codes, so every diagnostic has a test there; `pending/` holds negative tests of later phases; every example except those skipped until M8 (ADR-0026) |
| MIR | `tests/mir/`, `tests/mir/snapshots/` | `insta` | One snapshot per example and per lowering rule; every passing program builds verified MIR (ADR-0029); invalid programs declare `// expect: N0102 line 14`, and any other diagnostic fails (ADR-0030) |
| Phases on programs | `crates/nolos-tests/tests/` | `cargo test` | A phase run on compiled programs, e.g. dataflow fixed points; a separate crate so that no phase crate depends on `nolos-driver` |
| IR | `tests/ir/`, `tests/ir/snapshots/` | `insta` | One `.kir` snapshot per example and per lowering rule; every program that compiles lowers to verified IR and round-trips through `.kir`; `tests/ir/verify/*.kir` break one rule each, named in `; expect: rule 3`; rule 2 is broken once per opcode; `tests/ir/pending/*.kir` break each deferred rule, accepted until it is implemented; a tripwire per deferred rule (ADR-0033) |
| Runtime (TS) | `runtime/ts/test/` | `vitest` | Values, rounding, rendering per locale, outcomes, money and evidence used once, the in-memory ledger (typestate, deposits, `U(K)`, settlement, conversion, rollback, conservation over a seeded random run), the journal (RFC 8785 vectors, chaining, tampering, `Pin` refused). `npm test` also type-checks and runs the no-floats check (ADR-0034) |
| Runtime on Postgres | `runtime/ts/test/conformance.ts`, `scheduler.ts` | `vitest` | One conformance suite for every `Ledger`: `InMemoryLedger`, `PostgresLedger` on PGlite (in `npm test`) and on a real Postgres 16 (the required `runtime/ts (Postgres 16)` CI job, `NOLOS_PG_URL` and `NOLOS_REQUIRE_PG=1`). It includes expiry raced against write-ahead. The scheduler suite (`scheduler.ts`) runs on `InMemoryDeferStore` and `PostgresDeferStore` alike: leases, a worker crash and lease takeover with the arm running once, rollback with the arm, an arm of several segments resumed after a crash from its checkpoint, the arm fallback on a changed IR hash, the refusal of an escalated capture, including a hold escalated between the refusal check and the arm's first segment (the arm's post and SMS roll back, the next lease refuses the row once, linked to the escalation, and never leases it again), the `until` clamp and its journal entry (ADR-0044). The migrations must equal `07` §2 (ADR-0035) |
| Escalation resolution | `runtime/ts/test/resolution.ts` (in each `ledger.*.test.ts`), `cli.test.ts`; `crates/nolos-cli/tests/escalations.rs`; `tests/check/{pass/escalation,fail/N0909_escalation_*}` | `vitest`, `cargo test`, `insta` | ADR-0058 on `InMemoryLedger`, PGlite and Postgres 16: every outcome (delivered, partially delivered, delivered with a rail dispute, refunded by failure, by A4 or by `DuplicateKey`, received, not received, released, attributed, closed) and every refusal (not final, "not found" under `final_status`, a failure before `abort_final_after`, a key not bound to the hold, a wrong reference, an outcome other than the expected one, evidence reused, maker = checker, evidence changed before approval, a deposit with failure evidence, no destination, an exception before its hold); a deposit after the escalation counts, one after the close goes to `U(K)`; random resolution sequences conserve money and agree with the rail. `nolos escalations` end to end over a host module, and its refusal of typed statuses, destinations and approvers; the Rust command passes the policy from `nolos.toml` and an absolute host, and reports N0909 |
| Codegen (TS) | `tests/codegen/ts/*.nolos`, `tests/codegen/ts/out/` | byte comparison, `tsc --strict`, `vitest` | The examples and each program generate exactly the committed files, twice the same, with the module's IR hash in each header (`NOLOS_UPDATE_GOLDEN=1` regenerates them). `npm test` type-checks them with `tsc --strict` (the examples also with `noUnusedLocals` and `noUnusedParameters`) and runs the generated `p2p` against `InMemoryLedger`: write-ahead before the request, `Abort` evidence, the defer and its arms, the reserve's `Err`. A tripwire fails if `allowNonDurable` returns to the runtime, a NOT CRASH-SAFE line to any generated file, or a manifest is not `crashSafe` (ADR-0036, ADR-0043) |
| Codegen golden | `tests/codegen/<target>/` | `insta` | Generated source snapshots |
| Package adapters | `tests/packages/user_adapter/`, `tests/check/fail/N092*`, `crates/nolos-driver/tests/adapters.rs`, `crates/nolos-cli/tests/cli.rs`, `crates/nolos-lsp/tests/protocol.rs` | `cargo test`, `insta`, `vitest` | A package with its own adapter file (ADR-0062) checks, builds its client into `tests/codegen/ts/out/user_adapter` (type-checked by `npm test`), runs under `nolos test` and in the differential suite. Every `tests/rails/fail` case, loaded as a package adapter, reports the same codes at the same spans, in the adapter file. N0909, N0920, N0921 and N0922 each have a snapshot. In the language server, a package adapter file's errors are published to it, an edit re-checks the package, and hover and definition lead into it |
| Rail adapters | `tests/rails/{pass,fail}/`, `tests/rails/amounts.json` | `insta`, `proptest`, `vitest` | Each `fail/` adapter names its codes (N0902–N0906, N0911–N0914) and snapshots its diagnostics; the built-ins load, equal the adapters in `08` §1, and match the resolver's adapter names. `parse_major` has proptests (round trip, padding, extra decimals, non-numeric input, a reference model) and writes the shared vectors, which the runtime's `parseMajor` must agree with. `HttpRail` has one test per `Unknown` rule over a fake `fetch`, and the generated `p2p` runs over the generated Mojaloop client (ADR-0037) |
| Host compile | CI job | `tsc`, `kotlinc`, `go vet` | Generated code compiles cleanly |
| Simulation | `crates/nolos-sim/tests/faults.rs`, `crates/nolos-cli/tests/cli.rs` | `cargo test`, `nolos test --simulate` | Every fault of `08` §3 on an example flow with fixture arguments: each holds every invariant of ADR-0046 and differs from `ok` in what it is for (one lookup after `timeout`, a defer after `duplicate_rejected`, A4 evidence after `not_found`, an exception after `commit_amount` and `deposit_mismatch`, `U(K)` after `excess_deposit`, the event delivered twice and counted once after `duplicate_callback`, a restart after `crash_after`, the recorded result after `host_retry`, `duplicate_key` after `reuse_key`); `late_success_after_abort` is reported as the rail breaking A1, and the test fails if it is not; two faults on one facet are an error. `examples/tests.nolos` passes unchanged, the customer charged 5,100 XAF once. `nolos test` prints one line per test and fault and exits 1 on a failure (ADR-0047) |
| Pipeline benchmark | `crates/nolos-driver/benches/pipeline.rs`, `tests/synthetic.rs`; CI job `benchmark` (non-blocking) | `cargo bench`, `scripts/bench-report.py` | The full check and full build, from source text, on each example, the examples package and a synthetic package (50 flows, 20 fns, 5 sessions, 5 tariffs, 3 adapters): median and p95 per case in `target/bench-report.md`, kept as an artifact. ADR-0053's trigger is the full check's p95 over 100 ms on a real package |
| Fault application | `crates/nolos-sim/tests/runners.rs`, `crates/nolos-sim/tests/faults.rs` | `cargo test` | Each simulator runner (flow, test, session, durable, defer) rejects a fault it does not apply, with an error naming the fault and the runner (`08` §3); the fault matrix expects that error, not a pass, for a deposit fault on a payout and for `crash_after(n)` past a run's end |
| Sessions | `crates/nolos-sim/tests/sessions.rs`, `runtime/ts/test/session.test.ts` | `cargo test`, `vitest` | `merchant_pay`'s `PayMerchant` played with scripted inputs, with no fault and each fault of `08` §3 on its binding: every invariant of ADR-0046 holds and the screens are the session's; a wrong PIN or an unknown merchant moves nothing; a session whose `execute` step outlives its `within` after the rail request was sent still settles the hold, and the last screen goes by SMS (ADR-0052). The generated state machine does the same over a scripted `UssdGateway`. A crash at every effect of a timed-out step (the simulator's `crash_after(n)`, and every commit and sent request in `runtime/ts/test/durable.ts` on the in-memory, PGlite and Postgres stores) sends its screen exactly once: the body's final segment writes it to the outbox |
| Differential | `runtime/ts/test/diff.test.ts`, scenarios in `tests/diff/scenarios.json`; CI job `differential` | `vitest`, `nolos sim serve` | Every flow with a rail call of the examples and the codegen programs, with no fault and each fault of `08` §3 on every binding (`crash_after` and `host_retry` left out): the generated TypeScript against the served rails and the simulator's own run give identical traces (balances, holds, journal payloads byte for byte, escalations, outbox, rail requests and key bytes) after renaming ids (ADR-0050). Each program runs on three stores: the in-memory one, PGlite (one database per program, a schema per scenario) and Postgres (`NOLOS_PG_URL`; required in CI by `NOLOS_REQUIRE_PG`), pilot precondition P2. A key derived from a split part's `id` is renamed with its hold, since each store numbers holds its own way. `nolos sim serve` quotes USD→XAF at 600 and funds the FX desk, as the TS side does, so `remit` is compared on its rail path. A fault the reference run reports as not applied is skipped, and allowed only as a deposit fault on a flow with no collection or a fault on a flow whose run sends no request (`split_failure::fan`) |
| IdemKey bytes | `tests/vectors/idemkey.json`, `runtime/ts/test/idemkey-vectors.test.ts`, `crates/nolos-sim/tests/vectors.rs` | `vitest`, `cargo test` | The runtime and the simulator make the same key bytes for every vector (ADR-0050 decision 3) |
| Every example × every fault | `crates/nolos-sim/tests/faults.rs` | `cargo test` | M4's gate: every example flow with a rail call holds every ADR-0046 invariant under every fault of `08` §3 (ADR-0050 decision 6) |
| Soundness (property) | `crates/nolos-sim/tests/soundness.rs`, regressions in `tests/soundness/` | `proptest` | Random well-typed programs × random faults → the ADR-0046 invariants, crash equivalence and termination hold (§3, ADR-0049) |
| Owned-list check | `crates/nolos-sim/src/ownership.rs`, `crates/nolos-sim/tests/owned.rs`; every simulator test and `soundness.rs` through `check::after` | `cargo test`, `proptest` | ADR-0060, pilot precondition P3: an independent witness derives what each run owns from the instructions executed and compares it with the IR's `live` lists after every commit and crash recovery, finds it empty at a run's end, and finds the escalation queue equal to the ledger's open escalations of holds and collections after each resolution. A difference is the invariant `owned-list mismatch`. One broken scenario per compare point: a checkpoint `live` list missing a hold (commit), a dropped `credit` (run end), a resume that loses a live value (recovery), a resolution applied without its record (resolution) |
| Resolution in the simulator | `crates/nolos-sim/tests/resolution.rs`, `soundness.rs` | `cargo test`, `proptest` | After a run, `resolve.rs` resolves what it left (ADR-0058 Q-R4); conservation (suspense equals its open records), agreement for `Delivered`, `Refunded` and `Resolved`, evidence once, maker-checker and no orphan hold. The soundness generator resolves three cases in four with a random threshold, and the regressions too. One sabotaged scenario per invariant: resolving against the evidence, reusing evidence, one approver, a refund that moves nothing, escalations left open |
| Lexer/parser agreement (property) | `crates/nolos-parser/tests/newline_agreement.rs` | `proptest` | Random nested programs: the lexer's MSISDN rule and §3.2 agree on every line break (ADR-0020); `PROPTEST_CASES` scales the run |
| Fuzz | `fuzz/` | `cargo-fuzz` | Lexer, parser, IR parser, verifier: no panics |
| Bug corpus | `tests/corpus/`, `crates/nolos-driver/tests/corpus.rs` | `insta` | Real incident patterns must be rejected with exactly the codes on each file's `// Expected:` line; each file is checked as a package of one, and its diagnostics are snapshotted |
| Typestate (G3) | `tests/check/{pass,fail}/` (`N0102_states`, `N0103_*`, `N0107_post_reserved_with_other_evidence`, `N0108_*`, `typestate_ok`), `tests/ir/verify/rule4_*.kir` | `insta` | Every writable rejected transition (a voluntary `void`, `capture`, `split_by` or a second rail call on a `Pending` hold, `capture`/`split_by` on a collection, a use after settling) in straight-line code, branches, defer arms and `split_by` loops, with every allowed one accepted; N0102 naming `Reserved` or `Pending`, including an early exit; N0108; N0107 pinning why `post` from `Reserved` cannot be written; rule 4 per transition rule; and no fail case reports N0101 and N0103 at the same place (ADR-0042) |
| Pending stays local (G1) | `tests/check/{pass,fail}/` (`N0111_*`, `N0112_*`, `pending_stays_local`, `list_shapes`), `tests/ir/verify/rule8_*.kir` | `insta` | N0111 for a stored or passed `Pending` hold or arm-bound evidence, in straight-line code, a branch, a defer arm and a loop over `split_by` parts, with the allowed moves (`status`, a `defer` header, `match`, another local) accepted; N0112 for a hold paired with a non-Copy value and for nested lists of linear values, in the same positions; rule 8 for a `Pending` hold passed on, a collection sent through another binding, and a flow taking a hold (ADR-0041) |
| Idempotency (G5) | `tests/check/{pass,fail}/` (`N0401_*`, `N0402_*`, `N0403_*`, `idempotency_keys`), `tests/ir/verify/rule10_*.kir`, `runtime/ts/test/http-rail.test.ts` | `insta`, `vitest` | N0402 per ADR-0039 rule: straight line, copies, equal derivations and `from` values, a use after a join, a loop-invariant key, a callee and a defer arm, with the accepted counterparts; rule 10 on the IR; under `replay` and `reject`, a timeout, network error or 5xx gets exactly one lookup and every test asserts a single POST |
| Effects and budgets (G4) | `tests/check/{pass,fail}/` (`N0603_*`, `N0604_*`, `N0605_*`, `N0606_*`, `N0918_*`, `N0919_*`, `effects_and_budgets`), `tests/ir/verify/rule9_reconcile_*.kir`, `crates/nolos-sim/tests/programs.rs` | `insta`, `cargo test` | N0603 directly and through a callee, N0604 with the costs of ADR-0051, N0605 on a list parameter, N0606 on an effectful `split_by` function, N0918 and N0919 on binding options, with the accepted counterparts (an arm that sends a hold reserved before it, a literal-list loop, a tightened timeout); rule 9's reconciliation part on the IR; the deadline invariant on `merchant_pay` with a lost answer, and its sabotage |
| Atomic segments | `runtime/ts/test/durable.ts` on memory, PGlite and Postgres | `vitest` | Every example with rail calls (`p2p`, `cash_out`, `merchant_pay`, `remittance`, `payroll`) and `merchant_pay`'s timed-out session step under `rt.invoke` with a fake switch, crashed by the per-flow crash sweep below (after each of the run's `n` effects, segment commits and requests sent, and one past them, which must not fire and fails loudly), then retried by another process once the lease lapses. Each run must end like the run without the crash: the same result, balances and journal (no segment applied twice), the same SMS and none twice, the same defers, one POST per key and balanced transactions. A crash between the write-ahead and the send ends like a run whose request was lost (ADR-0025 H1). Also: a duplicate gets the recorded result (a business `Err` too); other arguments are `InvocationMismatch`; concurrent duplicates join or wait; a taken-over run stops with `LeaseLost`; a changed IR hash is `Interrupted`, escalated and journaled; a defer committed before a crash runs on the real `DeferScheduler` with the generated arms, once (ADR-0043); a reused key is `Aborted(DuplicateKey)`, never sent, also after a crash; a collection's `Committed` without its whole deposit is `Unknown` with one exception, and an abort with a deposit opens one; a final "not found" is journaled `never_received` once and stays `Unknown`; a defer carries the write-ahead time and the retention (ADR-0044) |
| Durable arms | `runtime/ts/test/arms.ts` on memory, PGlite and Postgres; `test/faults.ts` | `vitest` | `tests/codegen/ts/arms.nolos` under the real `DeferScheduler`: the committed arm (post, SMS, a durable call whose callee makes a rail call) and the aborted arm (void, SMS, a rail call of its own). The worker is crashed by `crash_after(n)` after every effect of the arm (each committed segment, each request sent, each status asked) and another worker retries once the lease lapses. Each run must end like the run without the crash: the row `done` with the same arm, the same balance and journal (no arm run twice, no segment applied twice), one POST per key, the same SMS and none twice, balanced transactions. A crash after an arm's write-ahead ends like a run whose request was lost, never resent (ADR-0044 decision 1) |
| Split failure | `runtime/ts/test/split-failure.ts` on memory, PGlite and Postgres; `crates/nolos-sim/tests/programs.rs`; `tests/ir/verify/rule11_call_owned.kir` | `vitest`, `cargo test` | `tests/codegen/ts/split_failure.nolos` (ADR-0048): a `split` that does not fit in a frameless fn whose caller owns a `Reserved` hold, a defer arm's `split` that does not fit, a `split` failing inside a `for` over `split_by` parts, and a `split_by` whose parts do not add up. Each run stops with `commit:stop`, escalates exactly what `01` §5 names with `split_failed`, journals one `split_failed`, leaves balanced transactions, no hold `Reserved` or `Pending` and nothing loose in custody, and one POST per key; `rt.invoke` returns `Stopped` and a retry the same; `rt.run` rejects with `FlowStopped`; an arm's row ends `done` and `stopped`. Crashed by `crash_after(n)` at every effect and retried, each ends like the run without the crash (a crash after a write-ahead like a lost request), on both sides |
| Aggregator_Generic | `runtime/ts/test/aggregator.test.ts`, `test/aggregator.ts` on memory, PGlite and Postgres; `tests/rails/pass/aborts_not_final.rail.nolos` | `vitest`, `insta` | Through the generated client and `HttpRail` against a mocked aggregator, for `payout` and `charge`: every state mapping, the wildcard included; a committed amount other than the hold's; a lookup about another key; a 409 duplicate, `Unknown` with no lookup; a timeout followed by exactly one lookup, also when that lookup times out; a 5xx, invalid JSON and a missing field, all `Unknown`. `tests/codegen/ts/aggregator.nolos` under `rt.invoke`, crashed by `crash_after(n)` after every effect and retried. Every test asserts one POST per key. The loader once rejected `aborts_final = false` (N0917, ADR-0045); since ADR-0064 it accepts it, and N0917 is retired |
| Non-final failures (A1′, ADR-0064) | `runtime/ts/test/http-rail-aborts.test.ts`; `test/non-final.ts` and the ledger conformance suite on memory, PGlite and Postgres; `crates/nolos-sim/tests/non_final.rs`; `tests/packages/non_final_abort` in the differential suite; the soundness generator | `vitest`, `cargo test`, `proptest` | A failure from a rail with `aborts_final = false` is `Unknown` until `abort_final_after` after its first report, then `Aborted`; a commit within it is `Committed`; the first report survives a restart and is journaled once (`abort_reported`); a client without `aborts` throws, naming the binding; a defer whose `until` comes first reaches `Timeout` and journals `until_before_abort_final` once; in the simulator `late_success_after_abort` within the delay breaks nothing and past it breaks A1′; the soundness generator binds `Momo` to such an adapter and asserts some runs reach it |
| Simulator core | `crates/nolos-sim/tests/programs.rs` | `cargo test` | `p2p`, `cash_out`, `merchant_pay`, `remittance`, `payroll` and the codegen programs `durable`, `arms` and `aggregator` (with late successes and failures that take the defer paths), and the session step bodies `PayMerchant$execute` and `ShopHours$tell`, run on `nolos-sim` with no faults and through the per-flow crash sweep below (`crash_after(k)` at each of the run's `n` effects, counted as the TypeScript harness counts them, and `crash_after(n + 1)` failing loudly). Each run holds conservation (checked after every committed segment), no orphan, totality, agreement with the rail, no request, segment or SMS twice, and crash equivalence with the run without the crash (or, for a crash between a write-ahead and its request, the run whose request was lost; for a crash once a request was sent, the run whose rail answered its decision at once). One sabotaged case per invariant shows its check fails. The ledger port is checked against the cases of `runtime/ts/test/conformance.ts` (ADR-0046) |
| Examples to TypeScript | `scripts/tsc-examples.sh` (CI job `examples → nolos build → tsc --strict`) | `nolos build`, `tsc` | The real CLI builds the M3 examples, named one by one (every example but `offline.nolos`, M8), with `examples/nolos.toml`, and `tsc --strict --noEmit` checks the output (the M3 gate, ADR-0038) |
| Language server | `crates/nolos-lsp/tests/protocol.rs`, `latency.rs`, `grammar.rs`; `editors/vscode/test/`; CI jobs `LSP libraries on Rust 1.75` and `editors/vscode` | `cargo test`, `node --test` | The server driven over the protocol in memory (ADR-0055): `initialize` and the position encoding; on every example file the diagnostics `nolos check` reports; a burst of `didChange`s checked once after the debounce, unsaved text included; `nolos.toml` edits (N0909 and back); hover types and hold states (`Reserved`, `Pending`, `Reserved or Pending`, not computed while an earlier phase fails); definitions of locals, items, prelude types, adapters and operations, in `rails/<file>` or the `nolos-rail:` document, with `nolos/railSource` and `nolos/preludeSource`; live loader diagnostics on an open adapter that leave the package check alone. The latency test prints edit → diagnostics on the synthetic package. The grammars tokenize every example and adapter, and know every keyword |
| CLI | `crates/nolos-cli/tests/cli.rs`, `tests/cli/` | `cargo test` | The binary end to end: exit codes, `build` of several modules, N0907/N0908 from `build`, N0915, and N0916 with two modules where one's type error hides the other's N0102 (ADR-0038) |

## 2. Bug corpus (validation of the product thesis)

`tests/corpus/` holds 20–30 programs, each reproducing a real-world incident pattern, with a
`README` line describing the incident (anonymised). Each must be **rejected** with the
expected code. Seed list:

1. Timeout treated as failure → customer refunded while MNO committed (N0202/N0201)
2. Hold never released after aggregator webhook lost (N0102)
3. Fee computed but never credited (N0102 on Remainder)
4. Retry with new correlation ID → double debit (N0402)
5. Currency mix USD/XAF in remittance (N0301)
6. Float rounding on 1.5% fee (N0304 / N0303)
7. USSD flow exceeding 180 s with 4 prompts + slow MNO (N0601)
8. Confirmation screen too long for 182 chars (N0602)
9. Reconcile job that silently gives up (N0204)
10. Payroll split losing 1 XAF per employee to rounding (N0102 / N0110)

Entries 1, 3, 5, 6 and 9 are in `tests/corpus/` (M3's gate), 2, 4 and 10 (M4's, ADR-0050), and
7 and 8 (M5's, ADR-0052),
each with its incident and codes in `tests/corpus/README.md`. An entry may also have a
`// Warnings:` line, checked exactly. Entry 2 is ported without callbacks; entry 10 waits for
N0110, which the compiler does not emit yet. Entry 1 is rejected with N0202: Nolos voids a hold only with
`Abort` evidence, so the closest port of the incident is a catch-all arm that hides `Unknown`.

The corpus doubles as the evidence table for pitches.

**Crash equivalence (ADR-0024).** For every simulation scenario, the same run is repeated with
`crash_after(n)` for each `n` up to the number of effects. Each crashed run must end in the
same ledger state, **up to a renaming of hold names** (generated ids are compared through a
bijection), with the same rail requests (per key), as the uncrashed run, and no key may be
sent twice (ADR-0025). The faults `excess_deposit` and `reuse_key` exercise the unattributed
bucket `U(K)` and key binding.

**The per-flow crash sweep.** No crash point is fixed in advance. For each example flow, each
codegen program's flow and each session's step body (`PayMerchant$execute`, `ShopHours$tell`,
and the whole `PayMerchant` session with its `execute` step timed out), `n` is counted from a
run with no fault: its first process's effects, in order. The simulator's `crash_after`
counts each segment commit and each network step (a request, a status lookup, an FX quote); the
TypeScript harness counts each segment commit and each request sent, so a flow with a quote
(`remit`) has one effect more in the simulator. Then `crash_after(k)` runs for every `k` in `1..=n`, each ending like the run
without the crash (or, after a write-ahead whose request had not left, like the run whose
request was lost), and `crash_after(n + 1)` must fail loudly: it never fires, and the runner or
the harness says so instead of passing. The sweeps run in the simulator's crash-equivalence
test (`crates/nolos-sim/tests/programs.rs`), its fault matrix (`faults.rs`), its session test
(`sessions.rs`), and the TypeScript crash suite (`runtime/ts/test/durable.ts`) on the in-memory,
PGlite and Postgres stores. Each prints a table (flow, `n`, crash points run, all passed) in
the test output and keeps it in `target/crash-sweeps/<sweep>.md`.

**Runtime-layer scenarios (ADR-0025).**
- `host_retry(n)`: the flow runs once; every retry with the same invocation id returns the
  recorded result; a retry with different arguments gets `InvocationMismatch`.
- `not_found(after)` combined with `crash_after(n)`: the request is never resent, the program
  escalates, and the hold can only be refunded with "never sent" evidence.
- `duplicate_rejected`: delivered as `Unknown`, never `Aborted`.
- `deposit_mismatch(n)`: no `Committed` for the collection, a reconciliation exception, the
  excess as an unattributed record.
- `crash_after(n)` inside `defer` arms: an arm never re-runs a committed segment.
- Escalation API: evidence for another hold's key, a non-final status under the finality
  rule, a second use of one deposit or statement line, and a partial release of a record are
  all refused; a `DuplicateKey` hold accepts only *refunded*; maker-checker applies per
  record.

## 3. Soundness generator

`crates/nolos-sim/tests/soundness.rs` (ADR-0049): a `proptest` strategy generates small flows
from a grammar of well-typed constructs (reserve, expect, split with literal or parameter parts,
split_by, hold_funds, capture, convert at the simulator's fixed FX rate, rail calls on two
bindings, match on `Outcome`, `status`, defer reconcile with its arms, escalate, credit, durable
and frameless fn calls, sms; nested up to depth 2), renders each as source, and discards what
the checker rejects, printing the discard rate (above 50% fails). Faults are drawn per binding
by facet (answer, fate, deposit), with `crash_after(n)`, `host_retry(n)` and `reuse_key`
(ADR-0047), `commit_amount` included. Each case must hold every ADR-0046 invariant, crash
equivalence and termination as a step bound, and the owned-list check (ADR-0060): the suite
counts its comparisons by compare point, prints them, and fails if a point never ran. Two flows in five get a generous `within` (1 or 10
minutes); its arms do nothing but `sms` after settling, since an arm may not reserve (N0603).
**Deadline invariant** (ADR-0051 decision D6): with no process fault (no `crash_after`, no
`host_retry`), every invocation of a `within D` flow is charged at most `D`, and at most the
checker's `wcet`, by the simulator's latency meter. The meter charges what the budget analysis
costs: each ledger instruction and `escalate` the ledger latency, `fx.quote` the quote
latency, a `rail.call` its binding's timeout plus one more for the lookup after a timeout or
5xx, a `probe.status` one timeout. It never moves the simulator's clock, and charges nothing to
defer arms. The sabotage `wait_twice` (a client that waits out a timeout once more than
ADR-0039 allows) shows the check can fail. **Not yet checked** (ADR-0049): settlement bounds
and human resolution of escalated collections (ADR-0023), which wait for their own roadmap item
before the pilot gate. Shrunk failures are committed to `tests/soundness/` and run on every
`cargo test`. Invariants checked
by `nolos-sim` (see `03-type-system.md` §9), under assumptions A1 (rail honesty) and A2
(fairness). The fault `late_success_after_abort(after)` is the one scenario that breaks A1 or A1′ on
purpose (when `after` passes `abort_final_after`), to test `aborts_final` and the runtime's
contradiction handling: such a case passes only when the contradiction is reported and nothing
else is violated (ADR-0049). Run 10k cases in CI (the `soundness` job, fixed seed
`NOLOS_SOUNDNESS_SEED`, printed), 100k nightly (`nightly.yml`, the count the variable `NOLOS_SOUNDNESS_NIGHTLY_CASES`, a new seed
each run, printed);
1M nightly waits for M10. Locally `PROPTEST_CASES` (default 64). A Nightly failure on `main`
opens the issue labelled `nightly` (or comments on the open one) with the run link, the seed, the
failing invariant and the shrunk case, and the next green run closes it (ADR-0059). A manual
run with `force_failure` (off by default, never on schedule) fails with a synthetic invariant,
to check that path. Each
failure found becomes a regression in `tests/soundness/`.

The run a crash is compared with pauses at the same effect for as long as the restart takes
(ADR-0047's note). A pause in a scheduler pass ends the pass, and a new pass starts over every
row then due, as the restarted process's does (ADR-0059).

## 4. CI pipeline

```
fmt → clippy → unit → golden → ui → check → ir+verifier → codegen → host-compile
    → sim → diff → soundness(10k) → fuzz(5 min smoke) → examples compile
```

Nightly: soundness 100k (ADR-0049; 1M and fuzz 1 h per target with M10); a failure on `main` is
an issue labelled `nightly`, closed by the next green run (ADR-0059).
