# 11 — Roadmap and Milestones

Work strictly in order. A milestone is done only when **all** acceptance criteria pass in CI.
Tick boxes as you go. Each milestone should end with a short entry in `CHANGELOG.md`.

---

## M0 — Workspace skeleton (≈1 week)

- [x] Cargo workspace with crates from `04-compiler-architecture.md` §2 (empty libs)
- [x] `nolos-span`, `nolos-diagnostics` (Diagnostic type + rendering via codespan-reporting)
- [x] `nolos-cli` with `check` subcommand stub reading files
- [x] CI: fmt, clippy `-D warnings`, test
- [x] `examples/` folder with all programs from `12-examples.md`

**Accept:** `cargo test` green; `nolos check examples/p2p.nolos` prints "not implemented" with exit 2.

## M1 — Lexer (≈2 weeks) — done 2026-10-29

- [x] All tokens from `02-grammar.md` §2 incl. money, duration, percent, size, msisdn
- [x] String interpolation tokens
- [x] ISO 4217 table (currency + default scale) in `nolos-currency`, re-exported by `nolos-types` (ADR-0012)
- [x] N0010–N0013 diagnostics (plus N0014–N0016)
- [x] Lexer golden tests for every example; fuzz target

**Accept:** every example lexes without errors; `5000.5 XAF` → N0011; fuzz 5 min no panic.

## M2 — Parser + AST + formal core (≈4 weeks) — done 2026-10-29

- [x] Recursive-descent parser for the full grammar, with error recovery
- [x] AST (`nolos-syntax::ast`) and pretty-printer (S-expr) for snapshots
- [x] N0020, N0021; parser never panics (fuzz)
- [x] `docs/formal/lambda-nolos.md`: core calculus + typing rules + conservation theorem sketch

**Accept:** all examples parse to snapshots; 30 broken inputs in `tests/parser/err` produce
sensible diagnostics and a full module.

## M3 — Resolve + types + linearity → TypeScript MVP (≈8 weeks) — done 2026-11-15

- [x] Name resolution → HIR (N0001–N0004, N0702; N0105 moved to the linearity check, ADR-0026);
      `account` items and the `nolos.toml` account check (N0907, N0908)
- [x] Bidirectional type checker with currency/scale (N0301–N0306); rail-bound collections,
      Copy flow signatures, abstract evidence (N0308–N0310, ADR-0023); affine `Quote`
      (ADR-0025); secret `Pin` (N0311, ADR-0026: the pending test in `tests/check/pending/`
      becomes a failure when this box is ticked); general errors N0312–N0315 and the standard
      signatures (ADR-0027)
- [x] Prelude member signatures in the embedded `prelude.sig.nolos` (ADR-0028, N0910)
- [x] MIR/CFG builder (ADR-0029); N0316 and N0317
- [x] Dataflow framework in `nolos-check`, over move paths (ADR-0029)
- [x] **Linearity (G1)**: N0101, N0102 (incl. early exit from loops over holds), N0104, N0105
      (from `Local::shadows`, ADR-0026), N0106 (ADR-0030). Remaining codes moved to M4: N0111,
      N0112, with verifier rule 8 (M4's first item, ADR-0033)
- [x] **Exhaustiveness (G2)**: N0201–N0208 (ADR-0032)
- [x] Nolos IR + lowering + `.kir` + verifier (ADR-0033): N0701, N0703, N0607; rules 1, 2, 3,
      5, 6, 7, 9, 11, 12 run. Rules 4, 8 and 10 wait for M4, and rule 9's reconciliation-context
      part for M5, each with a tripwire test
- [x] TypeScript backend for flows, match, rail calls, defers (ADR-0036): `nolos build --target
      ts`, structured control flow, exhaustive switches, write-ahead before every rail call,
      defer arms for the scheduler, journal emits without `Pin`; golden files pass `tsc --strict`.
      Not crash-safe until the M4 **Atomic segments** item
- [x] `@nolos/runtime` (TS): Money, in-memory ledger, Postgres ledger, scheduler, journal;
      write-ahead before rail requests; per-binding collection accounts (ADR-0023); flow
      invocations, `deposits` table, per-currency accounts, the `07` §2 schema (ADR-0025).
      *Done (ADR-0034):* `Amount`, `Money`, `Decimal`, `Percent`, rounding, `en`/`fr` rendering,
      `Outcome`/`Result`/`Option`, unforgeable evidence, `Pin`, the `Ledger` interface, the
      in-memory ledger with deposits and `U(K)`, the JCS hash-chained journal. *Done (ADR-0035):* `PostgresLedger` with
      the `07` §2 migrations, `SERIALIZABLE` with retry, the `DeferScheduler` (lease, version,
      outbox; first segments), persisted escalations, the Postgres journal. *Done (ADR-0040):*
      flow invocations and the host retry by invocation id, with leases; a crashed run is
      `Interrupted` and its holds escalated until M4's resume
- [x] Adapters (ADR-0037): the `*.rail.nolos` loader (`02` §7.2) with checks N0902–N0906 and
      N0911–N0914; built-in `GsmaMM_v1_2` and `Mojaloop_FSPIOP_v1_1` embedded from `rails/`; rail
      calls typed from the loaded operations; generated `rails/<file>.ts` clients over the
      runtime's `HttpRail` (request template, dotted response paths, `map_state`, exact amounts,
      every uncertain answer `Unknown`; `p.status()` by `lookup` under the key). `InternalLedger`
      stays removed (ADR-0024: internal transfers are `capture` + `credit`)

- [x] **Accept:** `nolos build examples/p2p.nolos --target ts` produces code passing `tsc --strict`;
      bug-corpus items 1, 3, 5, 6, 9 rejected with the right codes. The gate does not depend on
      the linearity box: its remaining codes are M4's (ADR-0033). *Evidence:* the CI job
      `examples → nolos build → tsc --strict` (`scripts/tsc-examples.sh`, every example but
      `offline.nolos`), and `tests/corpus/` (`crates/nolos-driver/tests/corpus.rs`), green in CI
      on 72501f1. Ticking this line does not complete M3: the runtime item above stays open

## M4 — Typestate + idempotency + simulator (≈6 weeks) — done 2026-11-16

- [x] **Pending stays local (G1)**: N0111, N0112 (ADR-0023) and verifier rule 8, moved from M3
      (ADR-0033). First, before typestate: rule 8's tripwire is tied to this item
- [x] **Atomic segments** (flows and durable functions, ADR-0043): each segment one ledger
      transaction across function frames, the invocation recorded in the first segment's
      transaction (ADR-0040), resume from the last checkpoint by lookup, a notification outbox,
      N0608 for a `Pin` live across a checkpoint, `Interrupted` only on an IR hash mismatch; then
      remove `createRuntime`'s `allowNonDurable` and the `NOT CRASH-SAFE` header (ADR-0036). A
      tripwire fails if either comes back. Crash tests at every checkpoint of every example with
      rail calls, on memory, PGlite and Postgres
- [x] **Typestate (G3)** for Hold and Collection: N0102 (orphan), N0103, N0108 (ADR-0042). It extends the
      lattice of `nolos-check`'s `typestate` module, whose `Reserved` and `Pending` elements
      the Pending stays local item built (ADR-0041); it is not a separate pass. Decided at the
      M3 review (prompt 30), to implement when M4 starts:
      - (a) **Order:** "Pending stays local (G1)" (N0111, N0112, verifier rule 8) comes first,
        then typestate.
      - (b) **No `Expired` transition:** expiry is a runtime action (`03` §5).
      - (c) **`03` §5 exactly:** the states include `Pending` and `Captured`; `post` only from
        `Pending`; the voluntary `void(Reason)` only from `Reserved`; a second rail call on a
        `Pending` hold is N0103.
      - (d) **Both `Hold` and `Collection`:** `capture` or `split_by` on a `Collection` is N0103,
        replacing today's N0313 (M3 drift item 3).
      - (e) For holds and collections, **N0102 names the state**: "`hold` may reach end of flow
        in state Reserved".
      - (f) **N0108** (`escalate(p)` without its hold) is included (M3 drift item 4).
      - (g) **Defer arms:** a captured hold enters each arm in its state at the `defer`
        (`Pending` after `Unknown`). A voluntary `void` in an arm is N0103, and `Timeout` must
        still reach a terminal state. This goes in an ADR line when M4 starts.
      - (h) **Verifier rule 4** is implemented from `05` §4 and removed from `DEFERRED`, with one
        breaking `.kir` file per transition rule.
      - (i) **Tests:** a pass case and a fail case for every allowed and every rejected
        transition, in straight-line code, branches, defer arms, and `for` loops over
        `split_by` parts (including early exit).
- [x] **Idempotency (G5)**: N0401–N0403; retry/lookup protocols in codegen (ADR-0039): never
      resend, one lookup under the key after a transport failure, N0402 by provenance with
      rules (a)–(e), verifier rule 10
- [x] **Aggregator_Generic** (ADR-0045): a built-in adapter, `payout` (outbound) and `charge`
      (internal), with N0917 rejecting `aborts_final = false` until `HttpRail` enforces it
      (enforced and N0917 retired by P1.2, ADR-0064);
      tests against mocked HTTP and a crash-and-resume under `crash_after(n)`
- [x] **nolos-sim core** (ADR-0046): an interpreter for verified IR with the runtime's contracts
      (segments, resume by lookup, the outbox, the scheduler, `DuplicateKey`, deposits, A4
      evidence, the `until` clamp), scripted rails read through each adapter's mapping, and the
      invariants of `03` §9 (conservation, no orphan, totality, agreement with the rail, crash
      equivalence) plus no request, segment or SMS twice; every listed program with no faults
      and with `crash_after(n)` at every effect. Its ledger is a Rust port of `InMemoryLedger`,
      tested against the cases of `test/conformance.ts`; it must also pass the shared JSON
      conformance suite once prompt 45 creates it, and differential testing (prompt 37) is the
      drift check
- [x] The full fault vocabulary of `08` §3 in `nolos-sim` (prompt 35), incl. `commit_amount`,
      `late_success_after_abort(after)`, `host_retry`, `not_found`, `duplicate_rejected`,
      `deposit_mismatch` and the transport faults (ADR-0025)
- [x] Durable segmented flows and defer arms (flows' resume is Atomic segments', ADR-0043;
      ADR-0044): multi-segment defer arms through the dispatcher, scheduler stores in memory and
      on Postgres, an outbox for arms; key binding (`DuplicateKey`); `crash_after(n)`
      equivalence tests in the TS harness (ADR-0024); resume without resend, A4 as evidence only
      (`never_received`), arms never re-run, `until` clamped at retention, deposit/report
      mismatch (ADR-0025). Arm crash tests on memory, PGlite and Postgres
- [x] **`nolos test --simulate`** (ADR-0047): every fault of `08` §3 in `nolos-sim`, composed by
      facet; `@test` functions typed and checked like any body, lowered to IR with the test
      prelude as built-in externs, and run on the simulator; N0006 retired; `nolos test
      <file> --simulate <faults>`, also for files without `@test` functions;
      `examples/tests.nolos` passes unchanged
- [x] Soundness property suite (10k cases)
- [x] Differential testing sim vs generated TS (`nolos sim serve`, ADR-0050): blocks the M4 gate

- [x] Split failure: when `split`'s parts don't fit, stop and escalate everything the flow owns,
      per the spec (`05` §2, ADR-0024), in both the TS runtime and `nolos-sim`, with a test in
      each. Today the runtime throws `SplitFailed` and the simulator stops with
      `SimError::SplitFailed` (ADR-0046)

**Accept:** all examples pass all fault scenarios; soundness suite green; differential testing green (ADR-0050); corpus items 2, 4, 10 rejected.

## M5 — Sessions, budgets, tariffs, incrementality, LSP (≈6 weeks) — done 2026-12-06

- [x] Effects + budgets (G4): N0603–N0606 (ADR-0051): inferred effect rows, verifier rule 9's
      reconciliation part, worst cases on the costs of decisions D2–D3, a binding's `timeout`
      end to end (N0918), and the simulator's latency meter and deadline invariant; with the
      Sessions item, N0601 and N0602 (ADR-0052)
- [x] Session declarations, screen-length checks; resolve and check step bodies, N0004 retired
      (ADR-0052); session budgets N0601, screen length N0602 and the collected PIN N0609; step
      bodies as synthetic flows, the IR `session` item (rule 14), `rt.session` over a
      `UssdGateway`, and sessions on the simulator; corpus 7 and 8
- [x] Tariffs: N0501, N0502; a tariff is a pure IR function (ADR-0052)
- [ ] Migrate driver to `salsa` — *deferred by ADR-0053* (not done): the full check is 24 ms at
      p95 on a 50-flow synthetic package; revisit at 100 ms on a real package or on language
      server latency complaints; the pipeline benchmark runs in CI
- [x] `nolos-lsp`: diagnostics, hover (types + hold state), go-to-definition (ADR-0055); VS Code
      extension in `editors/vscode`
- [x] `nolos fmt` (ADR-0054)
- [x] Localised keyword table (French): `[package] keywords = "fr"`, one language per module,
      N0017; `examples/p2p_fr.nolos` (ADR-0056)

**Accept:** corpus items 7, 8 rejected; LSP shows diagnostics live in VS Code on all examples.

M5 is judged by this Accept line alone (prompt 42). The `salsa` item is satisfied by its
deferral in ADR-0053, not failed. The other open items of M5 moved: three to the pilot gate's
preconditions below, the rest to the Post-M5 backlog. M5 is not ticked done until the
diagnostics have been confirmed by hand in VS Code; the protocol test
(`diagnostics_on_every_example_are_those_of_nolos_check`) is not that confirmation.

**Done (2026-12-06, prompt 52).** The user confirmed by hand in VS Code:
- no false diagnostics on the examples (only `offline.nolos`'s expected one, until M8);
- hover shows types and hold states (`Reserved` on line 6, `Pending` on lines 8 and 11 of
  `p2p.nolos`);
- live diagnostics appear and clear as the file is edited;
- go-to-definition opens the adapter.

Corpus items 7 and 8 are rejected (ADR-0052).

## ★ Pilot gate (after M5)

Run the USSD P2P + merchant-payment pilot (Cameroon, XAF) behind a feature flag. Measure
reconciliation exceptions per 10k transactions vs the legacy implementation. **Go/no-go**:
if Nolos does not reduce incidents, fall back to a TS linter + SDK (see ADR-0001).

Plan: `docs/pilot-plan.md`. **Preconditions:** the pilot does not start until these four are
done (the first three moved from M5 by prompt 42, the fourth from M10 by prompt 43):

- [x] Adapters: callbacks in the generated clients (G5, ADR-0037) (**done**, P1.3, prompt 54,
      ADR-0068: `hmac_sha256`, `jws` and `mtls`, both URL modes, the pilot adapter's settings
      `undecided` until the operator answers; on all three stores, in the simulator and in the
      differential suite); adapter files named in
      `nolos.toml` `[rails]` (user adapters: **done**, P1.1, prompt 50, ADR-0062); enforce `aborts_final = false` in `HttpRail` (a
      non-final failure is `Unknown` until `abort_final_after`, ADR-0022), then lift N0917
      (ADR-0045) (**done**, P1.2, prompt 51, ADR-0064: on all three stores and in the
      simulator; N0917 retired). The runtime journals and escalates a rail that
      contradicts a final answer (`late_success_after_abort`, ADR-0047) (**done**, P1.4,
      prompt 52, ADR-0065: one `rail_contradiction` exception, journaled and paged, on all three
      stores and in the simulator; callbacks will report through the same `ReportLog`). With
      callbacks: `duplicate_callback` and `lost_callback` are
      revisited with real callbacks (**done**, P1.3: they go through the real handler), and so is corpus entry 2 (**done**,
      P1.5, prompt 54: the entry is still N0102, and its corrected program, `tests/corpus/02_fixed/`,
      settles in the simulator with the webhook lost, duplicated and late). P1 (P1.1–P1.5) is
      complete; the pilot adapter's `callback_auth` and `callback_header` still wait for the
      operator's answers (pilot plan §1), and the pilot cannot start in production until then. Never resending, and polling as the program's `defer reconcile`, are settled
      by ADR-0039 (moved from M4 to before the pilot gate, ADR-0050)
- [x] Differential testing on PGlite and Postgres, not only the in-memory ledger (before the
      pilot gate; M4 review R5). P2, prompt 47: every program on memory, PGlite and Postgres in
      the `differential` job; green in CI on `ec0dc4d`, 2026-12-05
- [x] Independent owned-list check: at every stop and checkpoint, `nolos-sim` compares the IR's
      `live` and `owned` lists with its own live-token tracking; any difference is a P0, and it
      runs in the soundness suite (before the pilot gate; M4 review R5). P3, prompt 48,
      ADR-0060: green in CI on `a0cad3a`, 2026-12-06
- [x] Escalation resolution (P4, prompt 43; ADR-0058, accepted in prompt 44; green in CI and
      Nightly on `0e627a3`, 2026-12-05): the
      `EscalationQueue` resolve API for holds, collections (shrinks `owed(K)`, ADR-0023),
      suspense and unattributed records, with required evidence naming `(key, hold)` under the
      finality rule, "never sent" and "internal origin" evidence, partial delivery, per-record
      release to policy destinations, one resolution per piece of evidence, and per-record
      maker-checker (`01` §11, ADR-0024, ADR-0025, λ-Nolos R-Human-\*); in both ledgers, with
      the conformance suite on in-memory, PGlite and Postgres; resolution in `nolos-sim` and
      the soundness suite (Q-R4); `nolos escalations list|show|resolve|approve` (Q-R5)

Pilot work (not a precondition, but no traffic moves without it):

- [x] The pilot program (prompt 53, ADR-0067): `examples/pilot/`, its own package with its own
      adapter file (`GsmaMM_v1_2_Pilot`). `merchant_pay` with `PayMerchant`, and `p2p` on GSMA
      `credit` with its USSD session `SendMoney`, paying from `customer.wallet`. Built under
      `tsc --strict` (`scripts/tsc-examples.sh`), simulated with every fault and a crash at every
      effect (`nolos-sim` `tests/pilot.rs`), and in the differential suite and the codegen goldens.
      The sandbox host reads its endpoint and credentials only from environment variables
      (`examples/pilot/host/sandbox.ts`)
- [x] Phase 1 on the MTN MoMo Open API directly (prompt 56, ADR-0071, ADR-0072): the pilot's
      adapter is `examples/pilot/rails/mtn_momo.rail.nolos` (`MtnMomo_v1`), with Disbursement
      `transfer` for `p2p` and Collection `requesttopay` for `merchant_pay`, whose session asks
      for a confirmation instead of a PIN. `X-Reference-Id` is a UUID v4 derived from the key,
      callbacks use `url_token`, and the host (`examples/pilot/host/mtn.ts`) reads its
      credentials only from environment variables. `gsma_pilot.rail.nolos` and `sandbox.ts`
      are removed. Phase 2 (our own MTN aggregator) is planned in `docs/pilot-plan.md` §2
- [x] Pilot readiness, phase 1 (prompt 43, adapted to MTN direct; `docs/pilot-readiness.md`):
      the pilot 1,000 times on the simulator under random faults, crashes and callbacks of
      every kind (`nolos-sim` `tests/pilot_campaign.rs`, 0 failed), and 60 runs of its EUR
      sandbox-only copy (`examples/pilot-sandbox`, never deployed) against the MTN sandbox
      (`runtime/ts/test/mtn-sandbox.test.ts`): every hold Posted, Voided or Escalated,
      conservation, no request sent twice. Not ready for traffic: collections have no deposit
      source (R1) and every MTN failure escalates under the provisional finality (R2)
- [x] A deposit source for MTN collections, or an ADR on what MTN evidence counts as a deposit
      (`docs/pilot-readiness.md` R1): ADR-0073, `deposit_evidence = lookup` (our own
      authenticated lookup of the `X-Reference-Id` is the deposit), with a daily
      `reconcileCollections` against MTN's records
- [x] The merchant payment's approval window (ADR-0074): a 20-minute hold reconciled until it
      expires; the USSD session ends once the request is sent and the result goes by SMS
      (`nolos-sim` `tests/pilot.rs`)
- [ ] The operator's real timeouts and finality windows in
      `examples/pilot/rails/mtn_momo.rail.nolos`, now `undecided(…)` (open questions for MTN in
      `docs/pilot-plan.md` §2)

Post-pilot candidates (decided only on pilot data, no ADR until then):

- [ ] Opt-in `not_found_aborts`, only if pilot data shows never-sent escalations are frequent.
      Until then a lookup's "not found" stays `Unknown` to programs, always (ADR-0025 H1,
      ADR-0044 decision 8)

## Post-M5 backlog

Open M5 items that do not block the pilot (prompt 42), each with the milestone it now belongs
to. A milestone is not done while one of its backlog items is open.

- [ ] **M6.** Default scale overrides in `nolos.toml` `[currencies]` (`01` §3.1: planned)
- [ ] **M6.** Rail binding `idempotency` and `async`: give them an effect (client, simulator, checker)
      or remove them from the grammar; until then a value that differs from the adapter's is
      warning N0919 (ADR-0051)
- [ ] **M6.** Multi-currency test balances: `sim.balance` in the currency the test asks for, not only
      `Amount<XAF, 0>` (ADR-0047) (moved from M4, ADR-0050)
- [ ] **M6.** FX `rate_source` (ADR-0033 decision 18): `[fx] rate_source = "local" | "remote"` in
      `nolos.toml`, so lowering can skip the quote checkpoint for a local rate. Moved out of pilot
      precondition P1 by ADR-0062 (D19/D20): the pilot is XAF only and never quotes. Its place in
      M6 was approved by the user (prompt 51)
- [ ] **M10.** N0110: prove Σ parts ≤ amount statically where possible, otherwise warn N0110 (`01` §3.3,
      §5; today no phase emits it, R4 of the M4 review); then add `// Warnings: N0110` to corpus
      entry 10. Settles open question Q1 (`13-decisions.md`)
- [ ] **M10.** Settlement bounds in `nolos-sim`, checked by the soundness suite (`03` §9; moved
      out of the suite by ADR-0049), with human resolution modelled there (moved from M4,
      ADR-0050). The runtime's resolve API moved to pilot precondition P4 (prompt 43)

## M6 — Kotlin backend (≈4 weeks)

- [ ] `nolos-codegen-kotlin`, `runtime/kotlin`, conformance suite parity

## M7 — Go backend (≈4 weeks)

- [ ] `nolos-codegen-go`, `runtime/go`, conformance suite parity

## M8 — Offline allowances + WASM (≈8 weeks)

- [ ] `Allowance<C>` typestate + escrow sum invariant (G6); allowances return to `01` with
      their own ADR (removed until M8 by ADR-0024)
- [ ] WASM target for the offline subset
- [ ] Secure-element attestation hooks in runtime

## M9 — Choreographies (≈8 weeks)

- [ ] Global multi-party flow syntax `Payer -> Switch -> Payee`
- [ ] Endpoint projection (G7), deadlock-freedom check

## M10 — Hardening and release 1.0

- [ ] External security audit; nightly soundness 1M / fuzz 1 h
- [ ] Merkle/ZK journal export
- [ ] Docs site, `nolos explain` for every code, package registry for adapters
- [ ] 2–3 production adopters

## Chores (unscheduled)

- [ ] Speed up PGlite tests: migrate once into a snapshot and load it in each test, then remove
      the 20 s timeout of `ledger.pglite.test.ts` and `scheduler.pglite.test.ts` (2026-11-15) (moved from M4, ADR-0050)
- [ ] Split `nolos-sim`'s `run.rs` under ~800 lines (M4 review R5)
