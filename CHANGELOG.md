# Changelog

All notable changes per milestone. Format: `## Mx — title (date)` then bullet points.

## Unreleased
- **The merchant payment's approval window (ADR-0074).** The pilot's merchant payment holds for 20
  minutes, past MTN's approval window, and reconciles until then. The USSD session ends once the
  request is sent. The customer gets the result by SMS: paid, not made, or being checked.
- **MTN collections post on our own lookup (ADR-0073, R1).** An adapter may set
  `deposit_evidence = lookup`. A `Committed` answer to our own authenticated lookup is then the
  collection's deposit, recorded for the whole amount under the rail's reference. The request's
  answer and callbacks are never evidence. `Ledger.settledCollections` (all three stores) and
  `reconcileCollections` compare each day's settled collections with the rail's record, opening
  a `collection_reconciliation` exception on any mismatch. The pilot's MTN adapter sets it, and
  `examples/pilot/host/reconcile.ts` runs the daily check. The simulator records the deposit the
  same way.
- **Pilot readiness, phase 1 (prompt 43; `docs/pilot-readiness.md`).** The pilot runs 1,000
  times on the simulator under random faults, crashes and callbacks of every kind
  (`tests/pilot_campaign.rs`): 0 failed. `examples/pilot-sandbox` is the pilot in EUR for the
  MTN sandbox, never deployed, checked to differ only in currency (`tests/pilot_sandbox.rs`),
  with goldens and `tsc --strict`. `runtime/ts/test/mtn-sandbox.test.ts` drives it against the
  MTN sandbox (only with `NOLOS_MTN_SANDBOX=1`): 60 runs, every hold final, conservation, no
  request sent twice; the record is in `docs/pilot-readiness/`. Found: collections have no
  deposit source, every MTN failure escalates under the provisional finality, and the sandbox
  recognizes its test numbers only without `+`.
- **The MTN sandbox setup.** `scripts/mtn-sandbox.mjs provision` creates the sandbox API users
  and keys for Collection and Disbursement, and fills the gitignored `.env.mtn-sandbox`;
  `check` fetches a token and reads the balance for each product. The pilot host's `mtnRail()`
  loads that file for the sandbox only (`examples/pilot/host/env-file.ts`), filling what the
  environment leaves unset. No value is ever printed. Steps are in `docs/pilot-plan.md` §2.
- **The pilot on MTN directly (phase 1).** `examples/pilot` now uses `MtnMomo_v1`: `p2p` on
  `transfer`, `merchant_pay` on `requesttopay`. `PayMerchant` asks for a yes/no confirmation
  instead of a PIN, because the customer approves with their PIN on the handset. The GSMA pilot
  adapter, `host/sandbox.ts` and its test are removed. The simulator's flow runner has an `Int`
  fixture (1). `nolos sim serve` records a `uuid_v4` lookup under our key even when a fault lost
  the request. `docs/pilot-plan.md` covers phase 2 (our own MTN aggregator), compares phase 1
  with legacy on customer outcomes only, and lists the open questions for MTN.
- **The MTN MoMo Open API adapter (ADR-0072).** `examples/pilot/rails/mtn_momo.rail.nolos`
  (`MtnMomo_v1`) has a Disbursement `transfer` and a Collection `requesttopay`.
  - Adapters may write `key_format = uuid_v4`. The rail then sees a UUID v4 derived from our key
    (`X-Reference-Id`), with shared vectors, and our key travels in the body. A missing key in a
    request, or an unknown format, is N0925.
  - `timeout`, `aborts_final`, `abort_final_after`, `not_found_final_after` and
    `idempotency_retention` may be written `undecided(<value>)`. That is a provisional value,
    used as written, which a production `connect()` refuses.
  - `connect()` takes `auth(op)` for per-operation credentials, and the runtime has
    `bearerToken` for client-credentials tokens.
  - The pilot host `examples/pilot/host/mtn.ts` reads every MTN credential from the
    environment.
- **`callback_auth = url_token` (ADR-0071).** For rails that sign nothing but call back on the
  URL they were given (MTN MoMo Open API). Each request's callback URL ends with a token derived
  from `callbackSecret`, the binding and the key, secret per transaction and stable across
  retries; the handler compares it in constant time. Such a callback only wakes its key's
  reconciliation and is never evidence. It needs `callback_header` (N0923), and production
  `connect()` accepts it with its secret and URL; `none` stays test-only. `forged_callback`,
  the callbacks package, the differential suite and the soundness generator cover it.
- **The `forged_callback` fault (ADR-0069).** `forged_callback("wrong_signature" | "wrong_key" |
  "other_binding" | "replay")`, on a new forgery facet, in the test prelude, `--simulate`, the
  simulator and the differential suite. On `hmac_sha256`, `jws` and `mtls` each forgery is
  refused and journaled, records nothing, wakes no row, causes no lookup and moves no money; on
  an adapter that does not sign its callbacks the fault fails loudly.
  - A callback already recorded is now journaled `callback_repeated { binding, key }`, so an
    `mtls` replay, which only the dedupe stops, leaves a trace.
  - Two bindings must not share callback credentials (`08` §1).
- **The soundness generator draws callbacks (ADR-0070).** `Momo` may run one of three GSMA
  copies that call back (`tests/packages/soundness/`), one per signing scheme, with callbacks on
  time, early, late, duplicated, lost and forged. Every invariant, crash equivalence and the
  owned-list check hold; no forgery is ever recorded, each is refused with its scheme's reason,
  and from 1,000 cases every kind must have run.
- **Local Postgres gate.** `scripts/pg-test.sh` runs `npm test` against a throwaway Postgres 16
  container, the differential suite included, before every commit.
- **Corpus entry 2 with real callbacks (P1.5, ADR-0062 D18).** The entry is still rejected
  with N0102: waiting for a webhook is still an `Unknown` arm that neither settles nor
  reconciles. Its corrected program, `tests/corpus/02_fixed/`, reconciles on an aggregator
  whose webhook is real, and the simulator settles it with the webhook lost, delivered twice
  and late, and escalates it when the rail never decides. P1 is complete.
- **Callbacks in the generated clients (P1.3, ADR-0068).**
  - Adapter files declare `callback_auth` (`hmac_sha256(header, timestamp)`, `jws(header)`,
    `mtls(header)`, `none` or `undecided`), an optional `callback_header`, and a
    `callback { key, status, reference, amount, reason }` block per operation. New loader
    errors N0923 (callback settings) and N0924 (callback blocks).
  - `rt.callbacks.handle(binding, req)` checks, reads and records a callback, answers the rail,
    then acts with lookups only. `callbackListener` mounts it on `node:http` at
    `/nolos/callbacks/<binding>`.
  - Recording dedupes on `callback_events` (migration `0013`) and makes the key's scheduled
    reconciliation due now, in the same transaction; a row scheduled after a callback is due at
    once. New on all three stores: `DeferStore.recordCallback`, `unactedCallbacks`,
    `markCallbackActed`, and `Ledger.depositRecorded`; `Ledger.keyHold` also returns the
    hold's kind and amount.
  - `connect()` takes the callback credentials, `callbackUrl` and `testing`. **Breaking for
    the pilot:** in production it refuses a binding whose adapter has an `undecided` setting
    or `none`, naming the binding and the setting. The pilot adapter's two settings are
    `undecided` until the operator answers.
  - The simulator's rails call back when they decide; `lost_callback` delivers none and
    `duplicate_callback` delivers each twice, payouts included. `nolos sim serve` hands them
    to the differential harness, which signs them and calls the real handler.
- **The pilot program (ADR-0067).** `examples/pilot/` is its own package, on the operator's own
  GSMA adapter file (`GsmaMM_v1_2_Pilot`):
  - `merchant_pay`, with its `PayMerchant` session;
  - `p2p` on GSMA `credit`, with a new USSD session, `SendMoney`.
  - It is built under `tsc --strict`, simulated with every fault and a crash at every effect,
    and is in the differential suite and the codegen goldens.
  - The sandbox host (`host/sandbox.ts`) reads its endpoint and credentials only from
    environment variables.
  - **Breaking:** `Customer` has a `wallet: Wallet`, the subscriber's wallet in our ledger. A
    TS host builds `Customer` with `wallet: WalletRef`.
  - A directory with its own `nolos.toml` inside a package is a separate package, and is no
    longer part of the outer one.
- **Contradiction pages are delivered exactly once through the outbox (ADR-0065, amended).**
  - The page is written to the outbox in the same transaction as the `rail_contradiction`
    exception and entry: an `outbox` row owned by the exception, migration `0012`.
  - It is sent after commit under `page:<escalation id>`.
  - **Breaking:** `ledgerReports(ledger, journal, clock, pager)` takes a `Pager` that dedupes on
    the id, instead of the optional `page` callback.
  - A page a crashed process left is sent by the `DeferScheduler`'s next pass
    (`SchedulerOptions.pager`).
  - New on all three stores: `Ledger.writePage`, `unsentPages`, `markPageSent`.
  - Tests cover a crash at every point (the entry, the page write, before and after delivery)
    on memory, PGlite and Postgres, and a crash sweep in the simulator with the new `page once`
    check. The differential suite compares pages.
- **The verifier's key check is bounded (ADR-0066).** A fuzz input whose key read its own result
  (`%id = idem.derive %b, %id`) made rule 10's term fixpoint grow forever. CI hit a 1,522 s
  timeout on it.
  - Key terms never mention their own value, have at most 256 nodes, and settle within
    `values + 2` rounds; anything else is a rule-10 error.
  - The input is kept in `fuzz/regressions/verifier/` and must verify in under a second.
- **M5 done (2026-12-06).**
  - Built in M5:
    - effects and budgets (G4, N0603–N0606, ADR-0051);
    - USSD sessions, with screen-length, PIN and budget checks (ADR-0052), and tariffs
      (N0501, N0502);
    - `nolos fmt` (ADR-0054);
    - the language server and VS Code extension (ADR-0055, ADR-0061, ADR-0063);
    - the French keyword table (ADR-0056).
  - `salsa` is deferred by ADR-0053.
  - The Accept line is met: corpus items 7 and 8 are rejected. The user confirmed by hand in
    VS Code: no false diagnostics on the examples, hover types and hold states, live
    diagnostics, and go-to-definition into the adapter.
  - Moved out of M5 (prompt 42): adapters, differential testing on PGlite and Postgres, and the
    owned-list check, to the pilot gate's preconditions; the rest to the Post-M5 backlog.
- **A rail that contradicts a final answer is journaled, escalated and paged (pilot precondition
  P1.4, ADR-0065).**
  - **Breaking:** `connect()` and `HttpRail` require
    `reports: ledgerReports(ledger, journal, clock, pager)`.
    `HttpRail.status()` passes every final answer through it, and callbacks (P1.3) will too.
  - A `Committed` report on a `Voided` or `Refunded` hold, or an `Aborted` one on a `Posted`
    or `Delivered` hold, does three things:
    - it opens one reconciliation exception with `cause = "rail_contradiction"` (once per
      binding, key and reported fate);
    - it journals `rail_contradiction` in the same transaction;
    - it pages the pilot owner (exactly once through the outbox since prompt 53).
  - No money moves; a person closes it with the statement line.
  - New `Ledger.keyHold` on all three stores.
  - In the simulator, the rails' reports reach the runtime, and the new `contradiction
    escalated` invariant requires exactly one exception and one entry.
  - `nolos sim serve` delivers the reports in `/clock` and `x-sim-reports`.
- **`aborts_final = false` is enforced; N0917 is retired (pilot precondition P1.2, ADR-0064).**
  - A failure reported by such a rail is `Unknown` until `abort_final_after` after its first
    report. `HttpRail`, `p.status()`, the scheduler, resolution and the simulator all apply it.
  - The first report is kept on the key (`idem_keys.first_abort_at`, migration `0011`) and
    journaled as `abort_reported`, so a restart does not restart the clock. `connect()` of such
    an adapter needs `aborts: ledgerAborts(ledger, journal, clock)`.
  - A defer whose `until` comes first reaches `Timeout` and is journaled
    `until_before_abort_final`.
  - The generated spec carries `abortFinalAfterMs`.
  - In the simulator, a rail that commits within `abort_final_after` of its failure breaks
    nothing; later, it breaks A1′.
  - The loader accepts such adapters, and N0917 is never reused.
  - The fixture `tests/packages/non_final_abort` is in the codegen goldens and the
    differential suite, and the soundness generator binds `Momo` to its adapter.
- **The editor checks a file with no `nolos.toml` above it on its own (ADR-0063).** Opening a
  file in `tests/soundness/` no longer reports N0002 for every file of the folder. The embedded
  prelude under `crates/` is never checked, so there is no N0910 in the editor.
  `nolos --version` now names the commit it was built from. N0920–N0922 have `nolos explain`
  pages.
- **A package's own adapter files (pilot precondition P1.1, ADR-0062).**
  - `nolos.toml` `[rails] adapters = ["rails/gsma_cm.rail.nolos"]` names the files, and
    `import rails::gsma_cm` imports one.
  - Each file goes through the built-ins' loader and checks, and its errors (N0902–N0914, and
    N0917 until ADR-0064) point into that file.
  - New codes:
    - N0920: an adapter name that is already taken;
    - N0921: a bad file name, or an import path that is already taken;
    - N0922: a file that cannot be read.
  - The type checker, budgets, TypeScript backend, simulator, `nolos build`/`test`/`ir`/`sim
    serve` and the language server use the package's adapters.
  - The fixture `tests/packages/user_adapter` is in the codegen goldens, under `tsc --strict`
    and in the differential suite.
- **P1 decisions recorded (ADR-0062).** D1–D20 are as recommended, with the user's changes:
  - D6: `abort_final_after` is per adapter, with no runtime-wide default;
  - D11: `callback_auth = none` is accepted only under `@test` and the simulator;
  - D13: the dedupe applies to every auth method, and the timestamp window only to signed
    timestamps;
  - D20: FX `rate_source` moves to the Post-M5 backlog.

  The operator's GSMA callback authentication and callback-URL style are open items in the
  pilot plan.
- **Hover hold states while the package has errors elsewhere (ADR-0061).** Hovering `hold` in
  `examples/p2p.nolos` used to say "not computed while the package has errors (N0916)" on every
  line, because `offline.nolos` keeps its M8 errors. The driver now lowers each flow and fn that
  has no error and names nothing with one (`Checked::flow_mir`, for the editor only). A flow
  with an error, or calling something with one, still shows N0916. Linearity and the other MIR
  checks still need the whole package to compile.
- P3 (independent owned-list check) is done: CI green on `a0cad3a`. All four pilot
  preconditions but P1 are done.
- `nolos-sim`'s `run.rs` is split below 800 lines. The network steps between segments (a
  request, a status lookup, an FX quote) and their deposit checks moved to `network.rs`. No
  behaviour changed: the soundness results
  at three seeds of 10k cases each are identical to before the split.
- P1 plan (`docs/p1-plan.md`): the adapters precondition in six ordered sub-items with sizes,
  tests and twenty design decisions with recommendations, callback security among them.
  Waiting for answers. No P1 code yet.
- **Independent owned-list check (pilot precondition P3, ADR-0060).** `nolos-sim` now has a
  witness (`ownership.rs`). It works out what each run owns from the instructions it executes:
  what each operation creates, moves to a defer row or the escalation queue, and consumes. It
  does not use the interpreter's bookkeeping or the type checker. It compares that list with
  the IR's `live` lists after every segment commit and after crash recovery, and requires it
  to be empty at the end of every run. After each resolution, and at every one of those points,
  the escalation queue must equal the ledger's open escalations of holds and collections.
  - A difference is the new soundness invariant `owned-list mismatch`. It reports the token,
    where it was created, the last instruction that touched it, and both lists.
  - Every simulator test reports it, and so does the soundness suite, through the usual shrink
    and Nightly alert. The suite also fails if a compare point never ran.
  - Tokens are the linear kinds of `01` §2. `Pin` and `Quote` are affine and are not tokens.
  - `crates/nolos-sim/tests/owned.rs` breaks each compare point once and shows the check fires.
  - The first finding was in the check itself: at a `probe.status` the probe is the pending
    step, not in `live`, so the interpreter's view includes it. No compiler or runtime
    difference has been found so far.
- Differential testing on PGlite and Postgres (P2) is done: CI green on `ec0dc4d`.
- **Differential testing on PGlite and Postgres (pilot precondition P2, ADR-0050 note).**
  `runtime/ts/test/diff.test.ts` now runs every program on three stores, the in-memory one,
  PGlite and Postgres 16, against `nolos sim serve`. The CI `differential` job has a Postgres
  service and requires it. P2 is ticked once that job is green. It found three bugs in the
  Postgres stores, each fixed with a regression test on memory, PGlite and Postgres:
  - **Captured values lost their class.** A `defer` arm on Postgres got a captured `Amount`,
    `Decimal` or `Percent` as a plain object, because the `JSON.stringify` replacer sees an
    `Amount` only after its `toJSON` has run. `cash_out`'s arm failed mixing BigInt, and the
    aggregator's SMS read "received [object Object]". The defer store now encodes each value
    itself.
  - **The journal broke at its twelfth entry.** The head query `SELECT seq::text AS seq ...
    ORDER BY seq` sorted by the text alias, so "9" came after "10", and the next entry collided
    on `journal_pkey`. This was confirmed on Postgres 16. Any Postgres deployment past eleven
    journal entries was affected. It now orders by `journal.seq`.
  - **Hold lists in text id order.** A run's or an arm's holds came back as `h10` before `h2`.
    They are now in creation order.
  - The harness renames a key derived from a split part's `id` with its hold, because each store
    numbers holds its own way (`payroll`).
- **Incident: Nightly soundness failed for two weeks, unseen (ADR-0059).** From 2026-11-19, the
  100k-case Nightly run failed on crash equivalence on most nights (on `81cdd58`, `a82c5bd` and
  `a518321`), and no one was told.
  - Seeds `0xb00ce1b6a` and `0xaf1b97888`, shrunk: after a crash in a scheduler pass, rows that
    came due together were journaled, and escalated, in another order than in the run compared
    with.
  - The cause was that reference run. It pauses where the crashed run crashes, but on a
    `duplicate_callback`'s second status, or an arm's commit, it went on with its old pass
    instead of starting a new one as the restarted process does. It judged rows due at the
    clock before the pause and ran them at the clock after it.
  - No ledger state, money or rail request differed, and λ-Nolos's crash-equivalence theorem
    holds. The simulator's check compared the crashed run with the wrong uncrashed run. The
    bug dates from `eabafc5` (ADR-0047); the generator reaches it from `bbd6658` (ADR-0049).
  - Fix: a pause ends its pass in `nolos-sim`, and a new pass starts at once. The comparison
    stays strict and ordered. Both cases are regressions in `tests/soundness/`.
  - Also found: the runtime ran a pass's rows in id string order, `d10` before `d2`. Both
    stores now run them in scheduling order (`byScheduling`), with a scheduler-suite case on
    memory, PGlite and Postgres.
- **Nightly failures are now visible (ADR-0059).** A failure on `main` opens the issue labelled
  `nightly`, or comments on the open one, with the run link, the seed, the failing invariant, a
  replay command and the shrunk case. The next green run closes it
  (`.github/scripts/nightly-issue.sh`). A manual run's `force_failure` input (default off, never
  on schedule) fails the suite with a synthetic invariant, to check the alert on GitHub.
  ADR-0059's Q6 is answered: escalations stay compared by raw hold id.
- Escalation resolution (P4) is done: CI and Nightly green on `0e627a3`.
- Escalation resolution (ADR-0058, accepted, pilot precondition P4). A person closes an
  escalation inside the ledger, with evidence that decides the outcome.
  - Runtime: `EscalationQueue` `list`, `show`, `resolve` and `approve` on `InMemoryLedger` and
    `PostgresLedger`. A hold ends `Delivered` (in full or in part) or `Refunded`, and a
    collection `Resolved` (received or not). Suspense and unattributed records are released in
    full to `[escalation.destinations]`, and exceptions close once their hold is resolved.
  - Evidence is named by reference (`final_status`, `statement_line`, `never_sent`, `deposit`,
    `internal_origin`), must name a key bound to the hold, and must be final under the
    adapter's rule. A failed statement line is final only after `abort_final_after`. Each piece
    resolves once (the `resolutions` table).
  - Above `second_approver_above` a proposal waits for a second, different approver, who
    validates the evidence again. Migration `0010_resolution.sql`; the suite runs on memory,
    PGlite and Postgres 16.
  - `nolos.toml` `[escalation]`: thresholds per currency and destinations per kind, checked as
    N0909. `nolos escalations list|show|resolve|approve --host <module.js>` runs the runtime's
    command (`@nolos/runtime/cli`) with that policy. It never takes a typed status, amount,
    destination or approver: the host says who the operator is.
  - `nolos-sim` resolves what a run left (`resolve.rs`). Conservation, agreement, evidence
    once, maker-checker and no orphan hold across resolutions, with a broken scenario for each,
    and the soundness generator resolves its cases.
  - Found while implementing: a deposit for an escalated collection went to `U(K)`, so the
    collection could never be resolved *received*. `01` §11 and λ-Nolos's R-Deposit count an
    escalated collection as open, and now all three stores and the simulator do too. Regression
    `tests/soundness/resolve_escalated_collection_deposit.nolos`.
- Language server: a protocol test opens the repository root as the workspace and expects no
  diagnostics on every example, `p2p_fr.nolos` included, except `offline.nolos` (M8). Each file
  is checked with its nearest `nolos.toml`. The errors seen on `p2p_fr.nolos` came from a
  `nolos` binary built before French keywords.
- N0602 counts UTF-16 code units on screens that are not GSM-7 (ADR-0057): a character outside
  the BMP, such as an emoji, takes 2, against half the screen. An interpolated `@max_len(n)`
  `String` may hold any text, so it makes the screen UCS-2 and counts 2n. Pass and fail cases
  sit exactly at the limit. A property test checks that no rendering of a random screen is longer
  than the computed worst case, and it fails with the old rules restored.
- Escalation resolution is pilot precondition P4 (moved from the M10 backlog). Its design is the
  proposed ADR-0058: the resolve API, evidence that names the key and the hold, maker-checker
  and policy destinations. It is not implemented, pending approval. Settlement bounds stay in M10.
- French keywords (ADR-0056). `[package] keywords = "fr"` in `nolos.toml` (default `"en"`,
  anything else N0909) reserves the French table of `02` §2.2 (`flux`, `soit`, `selon`,
  `differe rapproche`, `escalade`, …) next to the English one.
  - Each module is English or French, set by its first keyword of one language. A keyword of the
    other language is the new N0017, once per module. Prelude names, named arguments and
    adapters stay English. In English packages French words are still names.
  - The AST is canonical: a French module has the same tree, types, MIR and IR as its English
    twin. Found while implementing: boolean literals kept their source text, so `vrai` reached
    HIR as `bool:vrai`. The parser now stores `true` or `false`.
  - The driver reads the keywords before lexing. `nolos fmt` prints each module in its own
    language, the language server checks with the package's tables, and the VS Code grammar
    highlights both.
  - `examples/p2p_fr.nolos` is `p2p.nolos` in French, and a test checks they parse to the same
    tree. It is built, type-checked by `tsc`, simulated under every fault and diffed like the
    other examples. The lexer and parser fuzz targets lex with French on odd first bytes.
- M5 review (R4, R5). Element access on a list of holds (`parts.first()`) is now N0109, as
  `01` §2 and `03` §3 have said since ADR-0022, instead of N0313 (drift recorded by the M4
  review). `01` marks escalation resolution as M10 work and scale overrides as M6.
- Roadmap: M5 is judged by its Accept line, with salsa satisfied by its deferral (ADR-0053). It
  is not ticked until the LSP is confirmed by hand in VS Code. Three open M5 items became
  preconditions of the pilot gate; the other five moved to a Post-M5 backlog under M6 and M10.
- `docs/pilot-plan.md`: USSD P2P and merchant payment in XAF on GSMA, behind a feature flag.
  It covers the metrics, the comparison with legacy, a 10-week ramp to 10%, rollback, the
  go/no-go rule, how A1, A4 and the durable store are monitored, and the three preconditions.
- `nolos lsp`, the language server (ADR-0055), built on `lsp-server` 0.7.8 + `lsp-types` 0.95,
  which a new CI job builds with Rust 1.75.
  - Diagnostics are those of `nolos check`, which now shares `nolos_driver::check_package` with
    the server. Each change re-checks the package after a 150 ms debounce, unsaved text included,
    for `.nolos` files and `nolos.toml`.
  - An open `.rail.nolos` gets the adapter loader's diagnostics, outside the package check.
  - Hover shows types, and for holds and collections the typestate at that point
    (`Reserved or Pending` where paths meet).
  - Go-to-definition covers locals, items, prelude types, adapters and rail operations. Built-in
    adapters open in the workspace's `rails/` or as read-only `nolos-rail:` documents
    (`nolos/railSource`), and the prelude as `nolos-prelude:` (`nolos/preludeSource`).
  - Latency on the 50-flow synthetic package is 198 ms p95 from edit to diagnostics, debounce
    included.
  - `editors/vscode`: TextMate grammars for `.nolos` and `.rail.nolos`, and a client that runs
    `nolos lsp`. CI builds it and tests the grammars; it is not published.
  - Found: the workspace does not build on its declared Rust 1.75 (`clap_lex` 1.1.1, `toml` 1.x);
    this is open question Q5.
- `nolos fmt [--check]` (ADR-0054): programs are printed from the syntax tree, comments and doc
  comments kept, blank lines between constructs kept; adapters are re-indented line by line.
  Every file of `examples/`, `rails/` and `tests/` that parses, and every `docs/12` snippet,
  keeps its tree and comments and formats idempotently. `examples/`, `rails/` and the `docs/12`
  snippets are reformatted (only the lexer's example snapshots change); CI runs
  `nolos fmt --check examples rails`.
- Salsa is deferred (ADR-0053, prompt 40). A criterion benchmark of the full check and the full
  build (`cargo bench -p nolos-driver --bench pipeline`, report by `scripts/bench-report.py`)
  covers each example, the examples package and a synthetic package of 50 flows, 20 fns,
  5 sessions, 5 tariffs and 3 adapters: the synthetic full check is 21.8 ms median, 23.8 ms p95,
  under the 100 ms that would call for an incremental driver. CI runs the benchmark in a
  non-blocking job and keeps its report.
- Crash tests sweep each flow's own effects (`docs/10-testing.md` §2): `n` is counted from a
  run with no fault, `crash_after(k)` runs for every `k` in `1..=n`, and `crash_after(n + 1)`
  must fail loudly. The fixed `crash_after(1..=6)` of the fault matrix is gone; the simulator's
  crash-equivalence test also sweeps the session step bodies, and the TypeScript crash suite counts
  commits and sends as one sequence. Each sweep prints a table (flow, `n`, crash points run, all
  passed) and keeps it in `target/crash-sweeps/`.
- A session whose step body moves money needs a durable store (ADR-0052, prompt 41):
  `createRuntime` throws `SessionNeedsDurableStore` naming the session and step, and the
  simulator's session runner takes `Store::Durable` or `Store::None` and refuses the same.
  **Generated interface change:** each body in `sessions` carries its `effects`.
- Every simulator runner applies a fault or rejects it, naming the fault and the runner (`08` §3):
  the flow, test and session runners reject a fault the run never used; the durable and defer
  runners a fault on the wrong side. The audit found faults that had passed without effect:
  every rail fault on `remittance::remit` (its fixtures never reached the rail: the `Sender`
  fixture now has a USD wallet, the desk is funded when the program has FX rates, and
  `nolos sim serve` quotes USD→XAF, so the differential test compares `remit` for real), deposit
  faults on payouts, `crash_after(n)` past a run's end, and the session runner's process faults.
- The screen of a session step that outlived its budget goes through the outbox (ADR-0052,
  prompt 40): the body's final segment writes it, in its own transaction, under id
  `ussd:<session id>:<step>:screen`. `rt.invoke` takes an optional `note` (`FinalNote`); outbox
  rows may carry a `send_id` (migration `0009_outbox_send_id.sql`). Crash tests at every effect
  of a timed-out step, on the simulator and on the in-memory, PGlite and Postgres stores.
- M5, sessions and tariffs (ADR-0052): session step bodies are resolved and checked as synthetic
  flows `<Session>$<step>` with the step's `within` (N0604 names the step), with `customer`,
  `key` and earlier inputs in scope; N0004 is retired. N0601 (the steps' budgets against the
  session's), N0602 (each new `screen "…"` template's worst-case length: GSM-7 septets, UCS-2
  halving, `Msisdn` 16, `MerchantCode` 12, `@max_len(n)`, amounts up to the new
  `[currencies] C = { max = "…" }`) and N0609 (a collected PIN not verified on every path). New
  prelude `Merchant::find(code)` and `customer.verify_pin(pin)`, one ledger latency each; no rail
  takes a PIN. Tariffs: N0501 (overlapping bands), N0502 (a gap), and a tariff is now a pure IR
  function `<tariff>$fee`. `screen` is a keyword. Corpus 7 (N0601) and 8 (N0602).
- IR: a `session` item and verifier rule 14; `directory.verify_pin` and
  `directory.find_merchant`; `extern tariff` is gone.
- **Generated interface change:** a module with sessions exports `sessions` for `rt.session(name,
  gateway, { sessionId, customer })` over a host `UssdGateway`; `createRuntime` takes `directory`
  (`Directory`, `InMemoryDirectory`) and `sessions`, and no longer `tariffs`: a tariff is a
  generated function. A step body that outlives its step ends the USSD session, runs on, and its
  screen goes by SMS. A `Pin` argument of `rt.invoke` is hashed as `<pin>` and never recorded.
- **Example change:** `merchant_pay`'s steps have screens, and its `execute` step verifies the PIN,
  finds the merchant and calls `pay`.
- `nolos-sim` plays sessions (`testing::run_session`); `nolos sim serve` returns a `Pin` argument
  as `{"pin": …}` and the directory's merchant, so the differential test covers step bodies.
- M5, effects and budgets (G4, ADR-0051): effect rows are inferred in `nolos-check`; a `defer
  reconcile` arm that reserves, holds or expects, directly or through a callee, is N0603, and
  verifier rule 9 re-checks it on the IR (no verifier rule is deferred any more); an effectful
  `split_by` function is N0606. A `within D` flow's worst case is computed on the costs of
  ADR-0051 (a rail call twice its binding's timeout, `status` one, ledger work
  `[ledger] latency`, `fx::quote` the new `[fx] quote_latency`) and checked against `D` (N0604);
  a loop over a non-literal list in such a flow is N0605. N0601 and N0602 move to the Sessions
  item. The IR prints a flow's `wcet` and a binding's `timeout`. `nolos-sim` meters each
  invocation at the same costs, and the new deadline invariant (charged ≤ `D` and ≤ `wcet`, no
  process fault) runs in every simulator test and the soundness suite, with the sabotage
  `wait_twice` showing it can fail.
- A rail binding's `timeout` now has an effect (ADR-0051): above its adapter's it is N0918; the
  checker, the simulator and the generated client use it. A binding's `idempotency` or `async`
  that differs from its adapter's is the warning N0919 (still without effect, an open roadmap
  item).
- **Generated interface change:** a package with rails gets `rails/bindings.ts`, exporting
  `timeouts` (each binding's timeout in ms); each generated `connect(binding, options)` passes it
  to `HttpRail` as `timeoutMs` unless `options.timeoutMs` is set; each generated module exports
  `bindings`, its own bindings' `timeoutMs`.
- **Example change:** `merchant_pay`'s binding is `rail MTN_MoMo : GsmaMM_v1_2 { idempotency =
  reject, timeout = 1500ms }` (it keeps `within 4s`; its worst case is 3200 ms, 6200 ms with the
  adapter's 3 s). `1500ms`, because a decimal duration does not lex (N0020).
- Programs that reserve in a defer arm no longer compile, as ADR-0023 said: the codegen program
  `arms` and the soundness regression `every_construct` reserve their spare hold in the flow, and
  the soundness generator's arms only `sms` after settling.
- **M4 done (2026-11-16).** Typestate (G3) and Pending stays local (G1) for holds and
  collections, idempotency (G5) with never-resend and one lookup, atomic segments and durable
  defer arms on memory, PGlite and Postgres, Aggregator_Generic, `nolos-sim` with the full fault
  vocabulary and `nolos test --simulate`, split failure that stops and escalates (ADR-0048), the
  soundness property suite (10k in CI, 100k nightly, ADR-0049) with deposits matched by key, and
  differential testing of the generated TypeScript against `nolos sim serve` (ADR-0050). The
  gate's criteria, with evidence, were reviewed at the M4 review (R5): every example passes every
  fault, the soundness suite and differential testing are green, and corpus entries 2, 4 and 10
  are rejected. Moved out of M4: Adapters and the `EscalationQueue` resolve API (before the pilot
  gate), multi-currency test balances (M5), the PGlite speed-up (chore).
- M4 review follow-ups: `01` §11 matches a deposit only by its key (ADR-0049) and `01` §7 gives
  the bytes of an `IdemKey`, normative with `tests/vectors/idemkey.json` (ADR-0050). Element
  access on a list of holds is N0313 today, not N0109 (`tests/check/fail/N0313_list_of_holds_
  element_access.nolos`; R4 item 2, the language unchanged). Roadmap: N0110 in M5 (with Q1 and
  corpus entry 10's warning), differential testing on PGlite and Postgres and an independent
  owned-list check in the simulator before the pilot gate, and splitting `nolos-sim`'s `run.rs`
  as a chore.
- M4, differential testing (ADR-0050): `nolos sim serve <files>` serves each rail binding over
  HTTP from the simulator's scripted rails, with control endpoints for a scenario, the shared
  clock and what the rails saw. `runtime/ts/test/diff.test.ts` runs the generated TypeScript of
  the examples and the codegen programs through their real HTTP clients against it, every flow
  with a rail call, with no fault and each fault of `08` §3, and finds the same balances, holds,
  journal (byte for byte), escalations, outbox and rail requests as the simulator's own run.
  P0s it found, all in the simulator, all fixed: journal values and `IdemKey` bytes were not the
  runtime's (now RFC 8785 of `journalValue`; `tests/vectors/idemkey.json` is checked by both),
  and runtime-emitted journal entries and escalation contexts had other shapes. CI job
  `differential`.
- M4 gate evidence: every example flow against every fault of `08` §3 on the simulator, and
  bug-corpus entries 2 (ported without callbacks), 4 and 10, each rejected with its codes. The
  corpus harness checks an optional `// Warnings:` line. N0110 is registered but not emitted by
  the compiler yet (ADR-0050's note).
- Roadmap (ADR-0050): the full fault vocabulary is ticked; Adapters and the `EscalationQueue`
  resolve API move before the pilot gate; multi-currency test balances to M5; the PGlite
  speed-up to the chores.
- M4, soundness property suite (ADR-0049): `crates/nolos-sim/tests/soundness.rs` renders random
  flows (reserve, expect, split, split_by, hold_funds, capture, convert, rail calls on two
  bindings, status, defer reconcile, escalate, credit, durable and frameless fn calls, sms)
  through the whole checker, with faults drawn per binding by facet plus `crash_after`,
  `host_retry` and `reuse_key`, and checks every ADR-0046 invariant, crash equivalence and
  termination (a step bound, `SimError::Termination`). 10k cases with the recorded seed
  `0x4e4f4c4f5336` in the CI job `soundness`, 100k nightly with a new seed; the discard rate is
  printed (0%). Shrunk regressions in `tests/soundness/` run on every `cargo test`. Settlement
  bounds and evidence-based closing move to their own item before the pilot gate.
- **P0 found by the soundness suite: deposits credited to the wrong collection** (ADR-0049). The
  in-memory and Postgres ledgers and the simulator credited a deposit to the oldest open
  collection of its binding, so with two open collections a deposit for the second counted for
  the first and its `Committed` report opened a spurious `committed_without_deposit` exception.
  `recordDeposit(binding, railRef, amount, key)` now credits only the open collection sent under
  `key`; no key, or one naming no open collection, goes to `U(K)`. Migration
  `0008_deposit_key.sql`; a conformance case on memory, PGlite and Postgres with two collections
  and deposits in reverse order.
- P0s found by the soundness suite in the simulator: a crash in a `host_retry` or `reuse_key`
  invocation escaped instead of being retried; the run a crash is compared with kept network
  answers a crash loses (it now drops them and asks again by lookup, ends the scheduler's pass,
  and loses no request after a `DuplicateKey` write-ahead); the scheduler processed a duplicate
  event from a stale row and refused a row whose arm had run. `run_flow` reports conservation
  after each commit, as `run_test` does.
- M4, split failure (ADR-0048, a67906f): a `split` or `split_by` whose parts do not fit stops the
  flow and, in the failing segment's transaction, escalates everything it owns, its callers'
  frames included: holds and collections still `Reserved` or `Pending` with their evidence,
  `Money` and `Remainder` to suspense, plain probes, each with `reason: "split_failed"`, and one
  `split_failed` journal entry. No part is created and the checkpoint is deleted. `rt.invoke`
  returns `Stopped` and a retry the same; `rt.run` rejects with `FlowStopped`; in a defer arm only
  that arm stops, and its row ends `done` and `stopped` (migration `0007_stopped.sql`). Frameless
  calls to a function a split can stop carry `owned` (verifier rule 11). `nolos-sim` returns the
  same `stop` step instead of `SimError::SplitFailed`. Tested by
  `tests/codegen/ts/split_failure.nolos` on memory, PGlite, Postgres and the simulator, with
  `crash_after(n)` at every effect. Ticked with a67906f fully green, fuzz and Postgres 16
  included.
- M4, `nolos test --simulate` (ADR-0047): every fault of `08` §3 in `nolos-sim`, composed by facet
  (two on one facet are an error), with rail-side balances per MSISDN, time-based fates, the
  deposit facet, and a rail that contradicts a final abort reported as breaking A1. The test
  prelude is typed (`simulate`, `Fault`, `Sim`, `balance`, `run_until_idle`, `ledger.balanced`,
  the fixtures) and `@test` bodies go through the whole checker; in IR they are `test` functions
  calling built-in `test::` externs (verifier rule 13), left out of `nolos build`. N0006 is
  retired. `nolos test <file> --simulate <faults>` runs `@test` functions, or a file's flows with
  fixture arguments, one line per test and fault, exit 1 on a failure. `examples/tests.nolos`
  passes unchanged. A committed amount other than the hold's opens a `commit_amount_mismatch`
  exception, in the runtime and the simulator alike. The soundness property suite and
  multi-currency test balances are their own roadmap items.
- M4, nolos-sim core (ADR-0046): an interpreter for verified IR with the TypeScript runtime's
  contracts (one transaction per segment, resume by lookup, the outbox, the defer scheduler with
  refusal and the arm fallback, `DuplicateKey`, deposits, A4 evidence, the `until` clamp), a Rust
  port of `InMemoryLedger`, and scripted rails read through each adapter's mapping. It checks
  conservation after every committed segment, no orphan, totality, agreement with the rail,
  crash equivalence and no request, segment or SMS twice. `p2p`, `cash_out`, `merchant_pay`,
  `remittance`, `payroll` and the `durable`, `arms` and `aggregator` programs run with no faults
  and with `crash_after(n)` at every effect; one sabotaged case per invariant shows each check
  can fail. The roadmap's simulator item is split: the full fault vocabulary is prompt 35.
  Ticked with fcd7734 and f4b0317 fully green, fuzz included.
- The defer scheduler leases a scheduled row at `until` as well as at its next run, in memory and
  on Postgres: a timeout whose `until` fell between two runs ran at the next run (ADR-0046's
  note, found by the simulator).
- M4, Aggregator_Generic (ADR-0045): a built-in adapter (`import rails::aggregator`) with
  `payout` (outbound) and `charge` (internal), `idempotency = reject`, final aborts, the key
  echoed. N0917 rejects `aborts_final = false` until `HttpRail` enforces non-final failures. The
  roadmap's Adapters item is split, and "resending under `replay`" and "status polling" are
  struck (ADR-0039). Tests against mocked HTTP and a crash-and-resume under `crash_after(n)` on
  memory, PGlite and Postgres. Ticked with 25af78c fully green, fuzz included.
- M4, Durable segmented flows (ADR-0044): defer arms compile into segments and run through the
  dispatcher over their row, so an arm's first segment commits with the row's move to `running`
  and a crashed arm resumes from its checkpoint by lookup only (ADR-0025 H3). `DeferScheduler`
  is one core over `InMemoryDeferStore` and `PostgresDeferStore`. The outbox has one owner per
  row, ids `inv:<id>:<n>:<i>` and `defer:<row>:<n>:<i>`. A reused key is
  `Aborted(DuplicateKey)`, never sent. A collection is `Committed` only with its whole deposit,
  otherwise `Unknown` and a reconciliation exception (`Ledger.exception`). The rail spec carries
  `notFoundFinalAfterMs` and `idempotencyRetentionMs`, and `until` is clamped at the write-ahead
  time plus retention. A4 is evidence only: a final "not found" is journaled `never_received`
  and stays `Unknown`. Migration `0006_arms.sql`. `crash_after(n)` is a fault of the test
  harness; arm crash tests on memory, PGlite and Postgres. An opt-in `not_found_aborts` was not
  approved and is a post-pilot candidate. Ticked with ce32efe and d0eee28 fully green, fuzz
  included.
- M4, Atomic segments (ADR-0043): generated durable flows and fns are one function per segment
  plus the runtime's dispatcher. Each segment is one ledger transaction: the invocation is
  recorded in the first; each writes its checkpoint (frames, live values by amount or id, the
  pending step) or the result. A retry after a crash resumes from the last checkpoint, a rail
  call's outcome by lookup only, never a resend. `sms` goes through an outbox, sent after commit
  once per (invocation, segment, index). N0608 rejects a `Pin` live across a checkpoint.
  `Interrupted` remains only when the IR hash changed, journaled with both hashes.
  `allowNonDurable`, the NOT CRASH-SAFE header, `flows`, `invocations`, `InMemoryInvocations`
  and `PostgresInvocations` are gone (`segments`, `durable`, `InMemoryDurable`,
  `PostgresDurable`, migration `0005_segments.sql`). Arms run by the scheduler journal in their
  own transaction. Crash tests cover every checkpoint of every example with rail calls, on
  memory, PGlite and Postgres. Ticked with 0cb1434 fully green, fuzz included.
- M4, Typestate (G3, ADR-0042): the `03` §5 automaton for holds and collections; N0103 for a
  transition from the wrong state, a use after settling (never also N0101) and `capture` or
  `split_by` on a collection; N0108; N0102 names the state; verifier rule 4. Ticked with 148cef9
  fully green.
- M4, Pending stays local (G1, ADR-0041): N0111 (a `Pending` hold or hold-bound evidence passed
  on, returned or stored, on the first element of the typestate lattice), N0112 (lists pairing a
  hold with a non-Copy value, or nesting lists of linear values) and verifier rule 8. Ticked with
  c9f2f53 fully green.
- **M3 done (2026-11-15).** Its last item, flow invocations (ADR-0040): `rt.invoke(flow, args,
  { invocationId })` runs a generated flow once, with a lease. A retry returns the recorded
  result, waits for a run in progress, or, after a crash, returns `Interrupted` and escalates
  every hold the run left `Reserved` or `Pending`, without running the flow or sending again.
  Generated modules export a `flows` table. The defer scheduler closes, once and journaled, a
  row whose hold was escalated in the window after its defer was scheduled. Every M3 item and
  its acceptance criterion are ticked.
- M4, Idempotency (G5, ADR-0039): N0401 (`IdemKey::new()` outside `@test`, from name
  resolution), N0403 (a rail call without its key, instead of N0314), and N0402: a key compared
  by provenance used twice on one path, through callees and into `defer` arms, fresh per `for`
  item and invariant otherwise. Verifier rule 10 re-checks it on the IR and leaves `DEFERRED`. A
  request is never sent twice: after a timeout, a network error or a 5xx, `HttpRail` asks the
  adapter's own `lookup` once under the same key, under `replay` and `reject` alike, and further
  polling is the program's `defer reconcile`. `01` §7 is corrected accordingly.
- ADR-0027 (d) amended: the unchecked test prelude (N0006) blocks only the `nolos test
  --simulate` roadmap item, and its tripwire guards that item alone. The Idempotency (G5) item
  is ticked.
- M3 review follow-ups (ADR-0038):
  - `nolos check` and `nolos build` never exit 0 with checks skipped. When an error anywhere
    stops MIR, they print the note N0916, naming the modules with errors, and exit 1.
    `nolos check examples/p2p.nolos` therefore exits 1 until `offline.nolos` compiles (M8).
  - `nolos build` compiles exactly the modules it is given, and requires a `nolos.toml` (N0915);
    the fallback that built without one is gone. N0908 is reported only when every module is
    given. The CI script names the M3 examples one by one.
  - `HttpRail`: an answer about another request is `Unknown`, never `Committed` or `Aborted`.
    That covers a mapped `key` echo that is not the request's key (Mojaloop maps
    `key = $.transferId`), and a reference other than the one an earlier `Unknown` answer gave,
    which the `HoldProbe` now keeps. 4xx handling is unchanged.
  - Docs: the scale override is marked planned, with an M5 item. `[rails]` in `nolos.toml`
    follows ADR-0037's shape, with an optional `collection_account`. The adapter dialect's
    string escapes are documented. M3's Linearity box is ticked; its remaining codes moved to M4.
    The M4 typestate decisions are recorded on the roadmap.
- M3 gate work: `nolos build` lowers the given modules of one package together (before, only
  the last file's IR reached the backend), checks the package's `nolos.toml` (N0907, N0908) as
  `check` does, and refuses files from two packages. A CI job runs the real `nolos build --target
  ts` on every example but `offline.nolos` and `tsc --strict --noEmit` on the output, next to the
  golden-file check. `tests/corpus/` holds bug-corpus entries 1, 3, 5, 6 and 9, each rejected
  with exactly its expected codes and snapshotted. The ledger conformance suite asserts
  wall-clock transaction order only on ledgers that run one transaction at a time, and checks
  on every ledger, real Postgres included, that a call outside a transaction never joins it.
  With both green in CI, the roadmap's M3 acceptance line is ticked; M3 itself stays open for
  the runtime's flow invocations.
- M3, rail adapters (ADR-0037): `nolos-rails` loads `*.rail.nolos` files with their own lexer
  and parser (`02` §7.2) and checks them: N0902–N0906, and the new N0911 (a `map_state` wildcard
  that is not `Unknown`), N0912 (no `status` or `reference` mapping), N0913 (a malformed file,
  including non-dotted response paths) and N0914 (a request that references anything but
  parameters and constants). The built-in `GsmaMM_v1_2` and `Mojaloop_FSPIOP_v1_1` are embedded
  from `rails/`, and the type checker types rail calls from them instead of a hard-coded table.
  `nolos build` writes a typed `rails/<file>.ts` client per adapter used, over the runtime's new
  `HttpRail`: request templates with exact major-unit amounts, `key_header`, dotted response
  paths, `map_state`, and every uncertain answer (timeout, network error, 5xx, 409, invalid
  JSON, missing field, unmapped state, unparseable or mismatched amount) delivered as `Unknown`,
  never `Aborted`. `p.status()` asks `lookup` under the key, and a `HoldProbe` names its
  operation and amount. One amount parser in Rust, with proptests, writes the vectors the
  runtime's `parseMajor` is tested against.
- M3, TypeScript backend (ADR-0036): `nolos build --target ts` writes one module per file, an
  `index.ts` and a manifest, deterministically, with the IR hash in each header. Control flow is
  structured from the dominator tree. Every rail call has write-ahead (`markPending` with the
  request hash) and a checkpoint before it. Defers become a schedule call and an arms factory,
  journal entries never hold a `Pin`, and each module types its rails. The runtime gains
  `Runtime`/`createRuntime`, `InMemoryDefers`, `requestHash`, `journalValue`, rail, FX and
  notifier interfaces, and branded `Msisdn` and `IdemKey`. The code is not crash-safe until M4:
  each header says so, `createRuntime` needs `allowNonDurable: true`, and a tripwire ties the
  flag to the new M4 **Atomic segments** item. Defer ids are numbered per function, so another
  module never renumbers a scheduled defer.
- M3, `@nolos/runtime/postgres` (ADR-0035): `PostgresLedger` over `pg` or PGlite, with the
  complete `07` §2 DDL as migrations. The database enforces conservation per transaction, the
  hold typestate, write-ahead and version bumps. Every transaction is `SERIALIZABLE`, retried on
  a serialization failure. The `DeferScheduler` follows `07` §3 (leases with `SKIP LOCKED`,
  version checks, the arm's first segment with the row, `until` clamped and journaled).
  Escalations are persisted and listed, and the Postgres journal shares the hash chain. One
  conformance suite runs on every ledger, including a race of expiry against write-ahead, and
  the real Postgres 16 run is a required CI job. A fuzzer-found printer bug (a switch with only
  `otherwise`) is fixed.
- M3, `@nolos/runtime` (TS, ADR-0034): `Amount`, `Money` and `Remainder` in `bigint` minor
  units, exact `Decimal` and `Percent`, the four rounding modes, rendering in `en` and `fr`
  (`[build] locale` in `nolos.toml`, N0909 for an unknown one), `Outcome`/`Result`/`Option` with
  `assertNever`, evidence only the runtime issues, a `Pin` the journal refuses, the `Ledger`
  interface, a double-entry in-memory ledger, and a journal hash-chained over RFC 8785. The
  currency table is generated from `nolos-currency`. `06`'s TypeScript example follows ADRs
  0021-0034, and the commit gate includes `npm test`.
- Verifier rule 9 runs, apart from its reconciliation-context part (M5). N0111, N0112 and rule 8
  move to M4's first item, and the M3 gate no longer depends on the linearity box (ADR-0033
  decisions 23 to 25). Each rule's breaking `.kir` is checked through the driver, as an internal
  compiler error.
- IR follow-ups (ADR-0033 decisions 18 to 22): `fx.quote` ends the segment unless the FX adapter
  declares its rate local. A request inside a lambda, and a durable function used as a value, is
  the new user error N0607. Linearity no longer reports a false N0102 when a `match` tests the
  same place twice. Verifier rule 2 covers every opcode, with a breaking test each, and each
  deferred rule has a breaking module in `tests/ir/pending/`.
- M3, Nolos IR (ADR-0033): `nolos-ir` holds SSA with block parameters, lowering from MIR, the
  verifier, and the `.kir` printer and parser. `nolos ir <file>` prints verified IR. Every
  example has a snapshot, and every program that compiles lowers, verifies and round-trips.
  `fn`s that reach a rail call are durable, with a frame stack in each checkpoint. `journal.emit`
  covers every body with ledger effects and never holds a `Pin`. Verifier rules 4, 8, 9 and 10
  are deferred, each with a tripwire on its roadmap item. Two new fuzz targets: `kir_parser` and
  `verifier`.
- N0701 is enforced from the call graph (ADR-0006). HIR keeps `@audit`'s arguments and a flow's
  `within`, and `@audit(off)` without a reason is the new error N0703.
- M3, exhaustiveness (G2, ADR-0032): `nolos-check` runs the usefulness algorithm on typed HIR.
  It reports N0201 (also for refutable `let` and `for`), N0202 alone for a covered `Unknown`,
  N0203 for `?` on any plain `Outcome`, N0204, N0205, and the new warning N0208 for an arm that
  can never run. The type checker reports N0206 for a `defer` with no `until`, N0207 for
  `R::status(p)` through another binding (on the own binding it is `p.status()`), and N0312 for
  `Timeout` anywhere inside a reconcile block but its top-level arm. `fx::quote` returns
  `Result<Quote<C1,C2>, Reason>`.
- ADR-0031: a plain `Outcome<T>` yields `Probe<T>`, so `status()` and reconciled arms know the
  payload type. N0102 inside a `defer` points at the arm, with the path note kept. `CLAUDE.md`
  gains a rule: never commit or push unless the full test run has just passed.
- M3, linearity (G1, ADR-0030): `nolos-check` reports N0101, N0102 (with the branch path), N0104,
  N0105 and N0106 over type-expanded move paths, for linear and affine values. All checked
  examples pass, and the `Remainder` negative example is N0102. The pending `Pin` test is now a
  real `fail/` case. N0111 and N0112 remain, so the roadmap box stays unticked. `tests/mir/`
  programs that are invalid on purpose declare `// expect:` lines. Diagnostics are tested in
  `tests/check/fail/`, and `tests/ui/` is gone from the docs.
- G1 fixes (ADR-0030): `@copy` on a non-Copy field is N0318, because it duplicated money, and
  comparing non-Copy values is N0312, because it lost money silently.
- M3, dataflow framework: `nolos-check` has a generic forward solver over MIR (`Lattice`,
  `Analysis`, worklist in reverse postorder, per-block `BitSet` state). States are indexed by
  `MovePaths`, the tree of places with their projections (ADR-0029). Edges carry their meaning
  (`Switch` arms, `defer` continue and entry), and lambdas are extra roots. A reaching-definitions
  analysis tests it, and every corpus program is checked to reach a true fixed point, in the
  new `crates/nolos-tests`, so no phase crate depends on the driver.
- N0317's help now suggests binding a `@copy` field to a local before the lambda.
- M3, MIR (ADR-0029): `nolos-mir` lowers typed HIR to a CFG with explicit places and
  projections, `move`/`copy`/`read` operands, `Switch` for `match`, `?` and `Outcome`, `Call`
  and `Defer` terminators, sub-CFGs for `defer` arms and lambdas, a verifier and a debug
  printer. The driver builds it for a package with no errors. `tests/mir/` has a snapshot per
  example and per lowering rule. `nolos-typeck` now records each method's receiver mode. New
  type-checker rules: `return` or `?` in a `defer` arm is N0316, a lambda capturing a linear
  or affine value is N0317, and interpolating a non-Copy value is N0312 (N0311 first for a
  `Pin`).
- M3, prelude file (ADR-0028): the standard signatures moved from Rust match arms to
  `crates/nolos-driver/prelude/prelude.sig.nolos`, embedded in the compiler:
  - a signature dialect chosen by extension (`02` §7), with its own parser entry point, so
    the program parser cannot accept it;
  - `Signatures::load` validates the file, and a broken prelude is an internal compiler
    error (exit 2);
  - the file declares members only; `escalate`, `split`, `fx::quote`, variant constructors
    and rail operations stay in the compiler;
  - N0910 reports a `.sig.nolos` file in a package;
  - an argument of unknown type at a union parameter (`credit`, `void`) is N0315;
  - `quote.apply` borrows (it only prices), while `convert` consumes the quote and enforces
    its expiry and `max`;
  - a snapshot pins every member with its receiver mode. All earlier `tests/check`
    snapshots stayed byte-identical.
- M3, type checker (ADR-0027): `nolos-typeck` checks bidirectionally:
  - literals, paths, calls, methods, fields (`@copy` reads, moves of non-Copy records),
    tuples, lists, lambdas, `if`, `match`, `defer`, `escalate` and `?`;
  - currency, scale and hold-name unification (N0301, N0302, N0107);
  - the money arithmetic of `01` §3 (N0303–N0306; subtraction provable only for
    literals);
  - the standard signatures of `01` §3.6 and the built-in adapter table;
  - general errors N0312–N0315; the note N0006 for the test prelude, unchecked until M4,
    with a tripwire.

  - the rest of the item:
    - N0307: a collection account has no money operations and is not a `Wallet`;
    - N0308: a collection used through another rail binding;
    - N0309: flow signatures are Copy and hold no `Outcome`;
    - N0310: rail evidence is abstract: no constructors, no hold-bound to plain conversion;
      plain `Outcome<T>` can still be built;
    - N0311: a `Pin` is never interpolated, compared or stored in a record.

    The pending N0308 and N0311 tests are now real `fail/` cases. The roadmap item is ticked.

  New prelude type `Instant`; `Account<C>`; `times`/`divided_by`. `remittance.nolos` now
  matches on `convert`'s `Result`. `tests/check/{ok,err}` are renamed `pass` and `fail`.
- M3, types: `nolos-types` has `Ty` for every type of `03` §2.1, with currency and scale as
  type-level constants (`Cur`, `Scale` up to 6) and hold names. Types are interned in a
  `TyCtxt`, record and enum definitions use `Param(i)` substitution, and `kind(ty)` returns
  Copy, Affine or Linear (§2.3), recursive types included. `Pin` is affine, so a PIN reaches
  at most one operation (ADR-0026 (g)). The pending test `N0101_pin_used_twice` becomes a
  failure when the linearity check is ticked. Function types are Copy (ADR-0026 (h)).
- M3, name resolution (ADR-0026):
  - **`nolos-hir`:** `ModuleId`, `DefId`, `LocalId`, `Res` (definition, local, prelude,
    currency, rounding mode, module, built-in value, adapter, `Err`); item definitions with
    visibility; per-body arenas; paths as a resolved head plus an unresolved tail; locals
    record the local they shadow; an S-expression printer.
  - **`nolos-resolve`:** three passes (collect, imports, items and bodies); two namespaces;
    the prelude and test prelude of `01` §2.1; modules and imports; module-private `fn`s;
    "did you mean" suggestions. Codes N0001, N0002, N0003, N0005, N0702, and the note N0004 for
    session step bodies (unchecked until M5).
  - **`account` items:** `account` is a keyword; house accounts are declared in source and
    mapped in `nolos.toml` (N0907, N0908). A malformed `nolos.toml` is N0909.
  - **Currency codes cannot be bound** (N0005), so they cannot be shadowed.
  - **`nolos-driver`:** package discovery (module paths, `nolos.toml`) and the pipeline;
    **`nolos check`** now lexes, parses and resolves (exit 0 or 1).
  - **`Pin`** is secret (N0311, typeck). Its negative test is pending in
    `tests/check/pending/` and becomes a failure once the type checker is ticked.
  - **N0105** moves to the linearity check, which reads `Local::shadows`.
  - **Examples:** account declarations, `examples/nolos.toml`, imports in `tests.nolos`.
    `offline.nolos` is skipped until M8 (ADR-0023 H4).
  - **Tests:** `tests/check/` (`ok/`, `err/`, `pending/`, the examples), plus tripwires for
    M5 sessions and pending codes.
- ADR-0025 (runtime-layer review):
  - **Invocations:** host retries are deduplicated per flow invocation id; a retry never
    re-runs a flow. Keys bind `(binding, key)` to one hold.
  - **No resend:** a resume only looks up or asks the status. Adapters declare a
    key-addressable `lookup`, `not_found_final_after` and `idempotency_retention` (new
    N0905, N0906); assumption A4 (honest "not found"). A rail's duplicate-key rejection is
    `Unknown`.
  - **Deposits** are events separate from reports; only they credit collection accounts, a
    collection counts at most its expected amount, and the excess goes to `U(K)`.
  - **Defer arms** commit their first segment with the `defers` row and never re-run.
  - **Escalations:** evidence names `(key, hold)` and is final under the runtime's rule;
    "never sent" and "internal origin" evidence; partial delivery; suspense and
    unattributed money released per record, in full, to policy destinations; maker-checker
    per record; one resolution per deposit or statement line.
  - **`Quote`** is affine (at most once, may be dropped), with an expiry and a `max`
    (`remittance.nolos` passes `max = usd`). New affine kind in `03` §2.3.
  - **`07` schema** rewritten (invocations, checkpoints, deposits, records, evidence,
    account kinds); accounts are per currency.
  - **λ-Nolos:** fate `N`, R-Deposit, `Dp`, records `Zr` and `U`, R-Human-Partial,
    T-Weaken-Aff, abort rules delete checkpoints, crash equivalence up to renaming, Lemma 2
    with keys; §11 records the review.
- ADR-0024 (third review, model vs. reality):
  - **Keys:** each idempotency key binds one operation; a different operation under the same
    key gets `Aborted(DuplicateKey)`, and retries return the original result. `split_by`
    parts have an `@copy` `id` (`payroll.nolos` uses `batch.derive(part.id)`).
  - **Durability:** flows and `defer` arms are durable segmented state machines (`01` §16),
    with atomic segment transactions, a checkpoint before each rail request, and resume
    after a crash. Expiry applies only to never-sent holds and aborts the owning flow.
  - **Probes** carry their rail binding: `p.status()`, and a mismatch is new N0207.
  - **Unattributed deposits** go to `U(K)`, which is owed and not settleable. Escalated
    money goes to a suspense account.
  - **Human resolution** of escalations requires final-outcome evidence, with an optional
    maker-checker threshold in `nolos.toml`.
  - **Removed:** `InternalLedger`, plus `allowance.spend` and `debit` until M8.
  - **`convert`** runs against the FX desk and returns
    `Result<(Money, Money), (Insufficient, Money)>`.
  - **Discarding** a linear value via `_` or an expression statement is N0102. A `Percent`
    split part needs `round` (N0304).
  - **λ-Nolos:**
    - key table, R-Send/R-Deliver/R-Dup, atomic segments, R-Crash, and the **crash
      equivalence** theorem;
    - R-Expire-Abort, `U` with R-Excess-Deposit, suspense `Z`, FX desk with T-Convert;
    - human rules with `ok` (evidence + approvals);
    - assumption A3 (finite environment) for termination, and Agreement extended to keys
      and human resolution;
    - §10 records the review.
  - New negative examples 20–22. `03` §10 lists every theorem.
- ADR-0022 (independent review):
  - **Custody types:** `Hold` (outbound, `capture`, `post` → `()`) is now separate from
    `Collection` (`Rail::expect`, no `capture`, `post` → `Money`).
  - **`owed(K)`** counts every Pending or Escalated collection, without knowing the rail's
    outcome.
  - **Lists of holds** are existentially packed: `split_by` returns `[(T, Hold<C>)]` and
    `for` opens a fresh hold name each iteration. Element access is N0109.
  - **A hold-bound probe** can only be escalated as `escalate(hold, p)` (N0108).
  - **Explicit `fn` hold-name parameters**: `fn f<h>(x: Hold<XAF,h>, o: Outcome<Receipt,h>)`,
    with grammar, AST, parser and goldens. Flows reject them.
  - **The adapter loader** rejects a plain `Outcome` on hold operations (N0902) and a
    `custody` that disagrees with the parameter type (N0903).
  - **Rails:** honesty is assumption A1; adapter flag `aborts_final`; simulator fault
    `late_success_after_abort`; contradictions are escalated.
  - **Spec mismatches** R1–R7 and M4–M7 are fixed in 01/03/05/07/08/09/10.
  - **λ-Nolos** rewritten:
    - `Hold`/`Coll` constructors; T-Num, T-Unit, T-Wallet and T-Ins; T-Status, T-Read,
      T-Pack and T-Unpack;
    - no probe-only escalation, and R-Settle with `m > 0`;
    - lemmas reordered;
    - new Erasure and Termination theorems, plus Liveness under A2;
    - Agreement under A1.
  - New negative examples 9 (N0108) and 10 (N0109).
- Collection accounts can no longer be debited by programs.
  - `Rail::collection` has the distinct handle type `CollectionAccount`, with no
    reserve/credit/debit/hold_funds/capture, and is not accepted as a `Wallet` or `Account`
    (new N0307, negative example 8).
  - The runtime ledger refuses collection accounts passed by hosts, and settlement outside
    flows may only sweep the free balance.
  - λ-Nolos: `K ∉ 𝒲`, Lemma 4 (only R-Call, R-Post-In and R-Settle touch `K`, each
    preserving invariant 6), R-Settle, and a settled bucket `S` in conservation.
- ADR-0021 (resolves λ-Nolos findings F1–F10):
  - **Hold names:** `Hold<C,ι>`, `Outcome<T,ι>`, linear `Receipt<ι>`/`Abort<ι>`/`Probe<ι>`;
    `ι` fresh per hold, inferred, never written; evidence for another hold is new N0107.
  - **`Pending` typestate:** a rail call borrows its hold and moves it Reserved→Pending.
    From Pending, `post` needs that hold's receipt and `void` its abort; a voluntary `void`
    is only allowed from Reserved.
  - **`escalate(hold[, evidence])`** with no implicit consumption; the grammar and parser
    accept the optional second argument.
  - **`reserve`** returns `Result<Hold, Insufficient>`; `?` works on `Result`.
  - **Internal custody** uses `Rail::expect` on the collection account; `post` yields
    `Money` from it.
  - **Expiry** applies only to unowned holds.
  - **A failed split assertion** escalates everything the flow owns.
  - **`defer` headers** are evaluated before capture.
  - **Conservation** becomes `Total − inbound` invariant, plus Agreement with the rail.
  - Updated: `01`, `02` §3/§5, `03`, `05`, `08`, `09`, `12-examples.md` and `examples/`
    (`reserve(…)?` and `-> Result<(), Insufficient>`, `Rail::expect` in cash_out and
    merchant_pay, three new negative examples), and `formal/lambda-nolos.md` (custody index,
    linear evidence, no error state, unconditional progress, inbound-aware conservation).

## M2 — Parser + AST + formal core (2026-10-29)
- Formal core `docs/formal/lambda-nolos.md`: λ-Nolos, a minimal calculus with `Amount`
  (copy), `Money` and `Hold` (linear), hold typestate (Reserved/Pending), `Outcome` with
  hold-indexed evidence, and `defer`. Typing rules, small-step semantics (rail fate and
  reconciliation timing as nondeterminism), proof sketches of progress, preservation,
  conservation (balances + held + live money + delivered + escalated is invariant),
  agreement with the rail, and no orphaned holds. §7 flags 10 issues in
  `03-type-system.md`: F1–F3 unsound (no `Pending` state, so `void` after a committed rail
  call type-checks; receipts and outcomes not tied to their hold), F4–F10 ambiguous.
- AST in `nolos-syntax` (arena-allocated, typed IDs, a span on every node, an
  `Error` variant in every node family), a symbol interner, and an S-expression printer for
  parser snapshots (`docs/02-grammar.md` §5 updated).
- ADR-0015: grammar fixes so the examples parse. `defer reconcile` is an expression;
  `expires`/`every`/`until` and `Committed`/`Aborted`/`Unknown`/`Timeout` are no longer
  keywords (the latter are prelude names; an uppercase pattern name must resolve to a variant,
  else N0001); annotations and doc comments in any order; `assert(cond)` is a test-only
  prelude function (new N0702); `named_arg = IDENT "=" expr`; `fx::quote(USD, XAF, …)`.
- Parser (`nolos-parser`, partial M2): recursive descent for module, items (import, type,
  rail, session, flow, fn, tariff), annotations, doc comments and types, following
  `02-grammar.md` §3; N0020 with item-level error recovery; never panics. Block contents are
  skipped until statements/expressions land. Goldens in `tests/parser/{ok,err}/`.
- ADR-0016: `()` is the unit type and value, `(x)` is grouping, tuples have 2+ elements (types
  and expressions). `Outcome<()>` parses; all examples parse at item level with no
  diagnostics.
- Parser: statements (`let`, `return`, `for`, expression statements, block tails), patterns,
  and expressions with the §3.1 precedence (non-chaining comparisons, N0021), postfix calls,
  methods, fields and `?`, named arguments, lambdas, `if`/`else if`, `match`,
  `defer reconcile`, `escalate`, tuples, lists, unit and grouping, and string interpolation.
  The §3.2 newline rule decides where expressions end. Statement-level error recovery resumes
  on the next line. All seven examples parse with no diagnostics (snapshots in
  `tests/parser/snapshots/example@*.snap`).
- ADR-0018: `+` + 8–15 digits at the start of a line is an MSISDN outside `(`/`[` (the lexer
  tracks bracket depth); inside brackets ADR-0013 rule 5 still makes it an addition.
- ADR-0019: the lexer tracks a stack of open `(`, `[`, `{` instead of a bracket count; a
  line-start `+` + 8–15 digits is an MSISDN when the innermost delimiter is `{` or none.
  Interpolations restore the stack when they close.
- ADR-0020: an interpolation pushes an `interp` marker that acts like `(` for the MSISDN
  rule. Principle: the lexer's MSISDN rule must treat newlines exactly as the parser's §3.2
  does; mismatches are bugs. Enforced by the `newline_agreement` property test (512 cases
  in CI; it found the interpolation case before the fix; 200k cases pass).
- Parser error recovery per §4: statement recovery also syncs on statement and item keywords;
  an item keyword or `@` ends an unclosed block; blocks and arm lists with a missing `}` are
  kept. `tests/parser/err/` now has 32 broken inputs. New `parser` fuzz target (also checks
  every node span); 5 minutes locally ran 537k executions with no failures; added to CI.
- N0022 "match arm has no body": `=>` followed by `}` or by a line that is itself an arm (it
  has a top-level `=>`) is reported at the empty arm, and the next line is parsed as its own
  arm instead of being taken as the body. A body on the line after `=>` stays valid.
  Goldens: `err/arm_without_body.nolos`, `ok/arm_body_next_line.nolos`.
- `docs_examples` test: every negative example in `12-examples.md` parses with no
  diagnostics (AST snapshots `negative@N….snap`) and cites only registered codes; every
  `## name.nolos` block equals `examples/name.nolos`. Mutation-checked: each check fails
  when its input is broken.
- Test harness: insta `glob!` tests in one binary hold a lock (insta's glob state is
  process-wide, so parallel glob tests could blame failures on each other).
- ADR-0017: the same rule for patterns: `()` is the unit pattern, `(p)` is grouping, tuple
  patterns have 2+ elements; variant payloads (`Committed(r)`) are not tuples.

## M1 — Lexer (2026-10-29)
- Hand-written lexer (`nolos-lexer`) for every token in `02-grammar.md` §2: whitespace,
  nested block comments, doc comments, identifiers, keywords, all operators with longest
  match, `INT`, `DECIMAL`, `PERCENT`, `DURATION`, `SIZE`, `MSISDN`, `MONEY` (checked against
  the currency table), and strings with escapes, `\u{…}` and nested `{expr}` interpolation.
  It never panics: invalid input yields an `Error` token plus a diagnostic, and lexing goes on.
- Diagnostics N0010–N0013, plus new N0014 (unterminated block comment), N0015 (unknown or
  invalid escape) and N0016 (unescaped `}` in string), each with a long-form doc.
- `nolos-syntax`: `Token` (with `preceded_by_newline`), `TokenKind`, `Kw`, `P`, and
  `newline_ends_statement` for the parser's §3.2 rule.
- ADR-0011: tokens record preceding newlines; `////` is a plain comment; newline handling
  for `else`, `.`, `)`, `]`, `}`.
- ADR-0012: leaf crate `nolos-currency` owns the ISO 4217 table (`CurrencyTable`); the lexer
  takes a `&CurrencyTable`; `nolos-types` re-exports it.
- ADR-0013: lexing rules for unit-suffixed literals (same-line units, whole-word units,
  N0011/N0012 as `Error` tokens, context-sensitive MSISDN).
- ADR-0014: string literals (lexer-tokenized interpolation, multi-line strings, lone `}` is
  N0016, `\u{…}` escapes).
- Tests: golden token streams for 11 targeted files and all 7 examples (`tests/lexer/`); a
  test that every example lexes without errors; no-panic unit tests over every ASCII byte and
  every prefix of a tricky input.
- `fuzz/`: cargo-fuzz target `lexer` that also checks token-stream invariants (ordered,
  non-overlapping, on char boundaries, one Eof, one diagnostic per Error token). A 5-minute
  local run did 293k executions with no failures; CI runs a 5-minute smoke on every push.
- CI fails if any Rust source mentions `f32`/`f64` (CLAUDE.md rule 6).

## M0 — Workspace skeleton (2026-10-29)
- Cargo workspace with all 22 crates from `docs/04-compiler-architecture.md` §2; every crate
  denies `unsafe_code`, and clippy denies `unwrap`/`expect` outside tests.
- `rust-toolchain.toml` (stable), `rustfmt.toml`, `clippy.toml`.
- `nolos-span`: `FileId`, `Span`, `SourceMap` with 1-based line/column lookup (columns count
  characters, so a tab is one column).
- `nolos-diagnostics`: `Code`, `Severity`, `Label`, `Diagnostic` (code, primary label and help
  are mandatory; secondary labels, notes and a `path` note are optional), rendered with
  codespan-reporting in the format of `docs/09-diagnostics.md` §1; insta snapshot test.
- `nolos` CLI (clap): `check`, `build`, `test`, `fmt`, `ir`, `lsp` print "not implemented" and
  exit 2; `check` reads its files (or directories) first. `explain N####` prints
  `docs/diagnostics/N####.md`, embedded at build time. Usage errors exit 1, not clap's default 2,
  so that 2 keeps meaning "internal compiler error".
- GitHub Actions CI: `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`.
- `examples/` holds every program from `docs/12-examples.md`.
- Project documents and specification v0.1 draft.
