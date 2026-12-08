# P1 plan — Adapters (pilot precondition P1)

Status: **decisions answered** (prompt 50) and recorded in ADR-0062: D1–D20 as recommended,
with changes to D6, D11, D13 and D19/D20 (see the summary table at the end). **P1.1 is
implemented** (prompt 50), **P1.2 is implemented** (prompt 51, ADR-0064), **P1.4** (prompt 52,
ADR-0065), **P1.3** (prompt 54, ADR-0068) and **P1.5** (prompt 54). P1 is complete. P1.6 has left P1 for the Post-M5 backlog.

Sources read: ADR-0037 to ADR-0060, `08-rails.md`, `pilot-plan.md`, corpus entry 2, and the
current code. What exists today:
- three built-in adapters (`rails/`), embedded in the compiler;
- `HttpRail`, which sends once and asks `lookup` once (ADR-0039);
- deposits recorded by the host (`recordDeposit`);
- `aborts_final = false` refused by the loader (N0917, ADR-0045) — enforced instead since P1.2;
- no FX adapter at all (`fx::quote` is a host call; `rate_source` is not parsed);
- no callback code anywhere (`http-rail.ts`: "callbacks are M4").

The pilot runs GSMA (`GsmaMM_v1_2`) for merchant payment and P2P, XAF only, one operator.

## Order and sizes

| # | Sub-item | Size | Depends on |
|---|---|---|---|
| P1.1 | User adapters from `nolos.toml` `[rails]` | M | — |
| P1.2 | `aborts_final = false` enforced in `HttpRail`, then N0917 lifted | M | — |
| P1.3 | Callbacks in the generated clients (**done**, prompt 54, ADR-0068) | L | P1.1 (the pilot's own GSMA file declares its callback) |
| P1.4 | Journal and escalate a rail that contradicts a final answer (**done**, prompt 52, ADR-0065) | M | P1.2, P1.3 (built first: callbacks will call the same `ReportLog`) |
| P1.5 | Corpus entry 2 with real callbacks (**done**, prompt 54) | S | P1.3 |
| ~~P1.6~~ | FX `rate_source`: moved to the Post-M5 backlog, under M6 (D20; M6 approved in prompt 51) | S | — |

P1.1 comes first because the pilot needs the operator's real timeouts and finality windows in
its own adapter file. P1.2 does not need callbacks, and changes what a failure means everywhere
after it. P1.3 is the large one. P1.4 is the A1 monitor of the pilot plan §7: it needs a place
where late reports arrive (P1.3) and a finality rule to break (P1.2). P1.6 has left P1 (D20).

---

## P1.1 User adapters from `nolos.toml` `[rails]` (M) — done (prompt 50, ADR-0062)

**As built.**
- `[rails] adapters` is loaded beside the built-ins, with codes N0920–N0922.
- The fixture `tests/packages/user_adapter` is checked, built and type-checked by `npm test`,
  run by `nolos test`, and served to the differential suite.
- Every `tests/rails/fail` case is rerun as a package adapter
  (`crates/nolos-driver/tests/adapters.rs`).
- An LSP protocol test covers diagnostics, edits, hover and definition in the package's file.

**What.** A package names its own `*.rail.nolos` files. The loader reads them with the same
parser and checks as the built-ins. An error in them is a user diagnostic with a span in the
adapter file, not an internal compiler error. `nolos build` writes their clients, and the
type checker, the budgets and the simulator use them as they use the built-ins.

**Tests.**
- Loader tests: a user adapter loads, and each of N0902–N0914 fires with a span in the user's
  file. Snapshots, one failing file per code.
- A package with a user adapter (a fixture in `tests/packages/`) checks, builds and
  type-checks its client under `tsc --strict`. It runs in `nolos test` and `nolos sim serve`,
  and the differential suite covers it.
- The name and import rules of D1 and D2, each with a failing case.
- LSP: diagnostics in a `.rail.nolos` file are published to it.

**Decisions.**
- **D1 — How the table names files, and how programs import them.** Options:
  - (a) `[rails] adapters = ["rails/mtn_cm.rail.nolos"]`, imported as `import rails::mtn_cm`
    (the file stem), as the built-ins are;
  - (b) one entry per adapter name, `[rails.adapters] MtnCm = "rails/mtn_cm.rail.nolos"`.

  **Recommend (a):** one way to import, the built-ins' way. A stem that collides with a
  built-in's (`gsma`, `mojaloop`, `aggregator`) is an error.
- **D2 — May a user adapter shadow a built-in name** (`adapter GsmaMM_v1_2 { … }`)?
  **Recommend no:** a new code (N0920, "adapter name already built in"). The pilot copies the
  built-in GSMA file under another name (`GsmaMM_v1_2_CM`), so it is clear which one runs.
- **D3 — Where a binding's deployment settings live** (base URL, credentials, callback URL).
  `nolos.toml` already has `[rails.<Binding>] collection_account`.
  **Recommend:** the base URL and secrets stay out of `nolos.toml` (it is checked in). They
  are given to `connect(binding, options)` at deployment, from the environment or a secret
  store, as today. `nolos.toml` keeps only what the compiler or the ledger needs.
- **D4 — Does the `.rail.nolos` file get `nolos fmt` and LSP support?**
  **Recommend:** diagnostics only in P1, with formatting later. The dialect has its own
  lexer, and formatting it is a separate piece of work.

## P1.2 `aborts_final = false` enforced in `HttpRail`, then N0917 lifted (M) — done (prompt 51, ADR-0064)

**As built.**
- `HttpRail` delivers a failure from such a rail as `Unknown` until `abort_final_after` after
  its first report. The report is kept on the key (`first_abort_at`) and journaled as
  `abort_reported` (D5), through the `aborts` log that `connect()` requires.
- The scheduler journals `until_before_abort_final` when a row reaches `Timeout` first (D7).
  Resolution measures from the first report.
- The simulator does the same. N0917 is retired.
- Tests:
  - `test/http-rail-aborts.test.ts`;
  - ledger conformance and `test/non-final.ts` on memory, PGlite and Postgres;
  - `crates/nolos-sim/tests/non_final.rs`;
  - the fixture `tests/packages/non_final_abort` in the differential suite;
  - the soundness generator binding `Momo` to its adapter;
  - `tests/rails/pass/aborts_not_final.rail.nolos`.

**What.** `08` §1 already specifies this:
- a mapped failure from a rail with `aborts_final = false` is delivered as `Unknown(p)`;
- reconciliation reports `Aborted` only once the failure is final, which is either a final
  status or `abort_final_after` elapsed since the failure report;
- otherwise the block reaches `Timeout`.

The generated spec carries `abortFinalAfterMs` (resolution already reads
`RailFinality.abortFinalAfterMs`, ADR-0058). `HttpRail`, `p.status()` and the scheduler apply
it on all three stores, and the simulator does the same. N0917 is retired (never reused), and
its doc says why.

**Tests.**
- `HttpRail` unit tests:
  - a failure before `D` is `Unknown`, and after `D` it is `Aborted`;
  - a failure then a commit within `D` is `Committed`;
  - the same holds across a crash (the failure time survives a restart).
- Conformance on memory, PGlite and Postgres for the stored failure time.
- Simulator: `late_success_after_abort(after < D)` on an `aborts_final = false` adapter
  settles correctly and reports no A1 break. With `after > D` it breaks A1′, and P1.4
  journals and escalates it (ADR-0065).
- Differential: a fixture adapter with `aborts_final = false` runs every fault.
- The soundness generator draws such a binding.
- N0917's failing loader case becomes a passing one.

**Decisions.**
- **D5 — Where "the time of the failure report" is kept.** It must be durable, the first one
  per key, and survive a crash, or a restart would restart the clock.
  **Recommend:** on the key's record, beside A4's `never_received_at`: `first_abort_at`,
  written once by the first mapped failure (from an answer, a lookup or a callback), and
  journaled `abort_reported { binding, key, holdId, at }`. ADR-0058's resolution already
  measures from the write-ahead time. It should switch to this time when it exists, which
  is later and therefore safer.
- **D6 — Can a status be final in itself?** `08` says "a final status, or `D` elapsed", but
  the dialect has no way to mark a failure state final.
  **Recommend:** time only in P1, which needs no dialect change, and record "final states"
  as a possible later addition. Under time-only, a rail that is sure still waits `D`, which is
  slower but never wrong.
- **D7 — A `defer reconcile` whose `until` comes before the failure is final.** It reaches
  `Timeout` and escalates a hold whose failure would have become final. That is correct, only
  slower.
  **Recommend:** no new check. Document it in `08`, and have the runtime journal
  `until_before_abort_final` once per row, so the pilot can tune its `until`s.

## P1.3 Callbacks in the generated clients (L)

**What.** A rail's asynchronous report (a GSMA `PUT` to our callback URL, a Mojaloop
`PUT /transfers/{id}`, an aggregator webhook) reaches the runtime through one handler. The
generated client knows how to read it, and the runtime turns it into its effects:
- it wakes the reconciliation of a `Pending` hold;
- it records a deposit for a collection (ADR-0025, ADR-0049);
- it detects a contradiction (P1.4).

`lost_callback` and `duplicate_callback` (ADR-0047 decision 6) stop being modelled without
callbacks.

**Built** (prompt 54, ADR-0068). The handler, the three schemes and both URL modes; the record
and its wake-up on all three stores, with a crash at every point of handling; callbacks as rail
events in the simulator and in the differential suite. The `forged_callback` simulator fault
followed (prompt 55, ADR-0069), and the soundness generator draws callbacks on time, early,
late, duplicated, lost and forged (prompt 55, ADR-0070). A forged callback is also covered by
the handler's tampered, replayed, expired and unknown-key tests on each scheme, and can do no
more than one extra lookup (D12).

**Tests.**
- Unit tests of the handler:
  - a valid signature is accepted, and an invalid or missing one is refused;
  - a replay changes nothing;
  - an unknown key is accepted and journaled, and changes nothing;
  - a callback that comes before the request's own answer;
  - a callback for a hold already settled.
- Conformance on three stores for the callback record and its dedupe.
- Simulator: callbacks as events on the shared clock. `lost_callback` means no event,
  `duplicate_callback` means two, and a new fault `forged_callback` is a callback with a bad
  signature. Every existing invariant holds, and the soundness generator draws them.
- Differential: `nolos sim serve` delivers its callbacks to the TypeScript handler.
- A pilot-shaped test: GSMA merchant payment whose answer is "pending" and whose outcome
  arrives only by callback settles before the next poll.

**Decisions.**
- **D8 — Which endpoint receives callbacks.**
  **Recommend:**
  - The runtime exports a framework-free handler,
    `rt.callbacks.handle(binding, { method, path, headers, body })`, which returns the status
    to answer.
  - `@nolos/runtime` ships a small `node:http` adapter that mounts it at
    `POST|PUT /nolos/callbacks/<binding>`.
  - One path per binding, so the binding, and with it the adapter and secret, is known
    before the body is read.
  - The host owns the HTTP server, TLS and routing. The runtime never opens a port itself.
- **D9 — How a request tells the rail where to call back.** GSMA takes the URL in a request
  header (`X-Callback-URL`); Mojaloop and many aggregators use a URL registered out of band.
  **Recommend:** an adapter setting, `callback_header = "X-Callback-URL"`, optional. The URL
  itself comes from `connect(binding, { callbackUrl })` (D3), never from the adapter or
  `nolos.toml`. Without `callback_header`, the URL is registered with the rail out of band.
- **D10 — How the adapter reads a callback.** **Recommend:** one block per operation,
  `callback { key = …, status = …, reference = …, amount = … }`, with the same dotted paths and
  rules as `response`, the same `map_state`, and `key` required. `key` may be read from a header
  (`key = header("X-CorrelationID")`), because GSMA echoes the correlation id there. A callback
  with no readable key is refused (400) and journaled. Matching a callback by amount or order is
  never done (ADR-0049).
- **D11 — Signature verification.** **Recommend:**
  - The adapter declares `callback_auth` from a closed set:
    - `hmac_sha256(header = "…", over = body)`, for aggregators;
    - `jws(header = "FSPIOP-Signature")`, for Mojaloop;
    - `mtls`: the host's TLS terminator checks the client certificate, and the runtime only
      reads a header it is configured to trust;
    - `none`.
  - Secrets come from `connect(binding, { callbackSecret })` (D3), never from source or
    `nolos.toml`.
  - The comparison is constant-time. A failure answers 401, is journaled
    `callback_rejected { binding, reason }`, and changes nothing.
  - `none` is allowed only together with D12.
- **D12 — What a callback is allowed to change, and so what a forged one could do.**
  **Recommend: a callback is a hint, never evidence on its own.**
  - For a `Pending` hold, it makes the reconciliation due now. The outcome then comes from
    the adapter's `lookup` under the key, through the rules that already hold (ADR-0038,
    ADR-0039), so a forged callback can cause at most one extra lookup.
  - For a deposit, it is recorded only when `callback_auth` is not `none` **and** the
    lookup confirms the key committed with that amount. Otherwise the deposit waits for the
    statement import.
  - This keeps one path to every state change, the lookup. GSMA operators often sign
    nothing, and unsigned callbacks stay safe under this rule.
- **D13 — Replay protection.** **Recommend both of the following:**
  - (a) A durable `callback_events` table keyed by
    `(binding, key, status, reference, body hash)`. A repeat answers 200 and does nothing,
    on all three stores.
  - (b) When the scheme signs a timestamp (JWS, many HMAC schemes), a callback older than a
    configurable skew (default 5 minutes) is refused.

  Every effect is idempotent anyway: a lookup under the key, and a deposit recorded once per
  `(binding, railRef)` (ADR-0025). So a replay that passes both checks is still harmless.
- **D14 — The answer to the rail.** **Recommend:**
  - 200 once the callback is durably recorded (and before acting on it), so the rail's
    at-least-once delivery stops;
  - 401 for a bad signature, and 400 for an unreadable body or no key;
  - 200 for a key we do not know, journaled `callback_unknown_key`, so a scanner learns
    nothing.
- **D15 — A callback that arrives while the request is still in flight**, before its own
  answer, or with no `defer` row yet. **Recommend:** record it (D13) and act on nothing.
  - The request's own answer, or the one lookup after a timeout, decides as today.
  - If the program then schedules a `defer reconcile`, the row's first run checks for a
    recorded callback under its key and runs at once.
  - Nothing is ever delivered to a program outside a segment.

## P1.4 Journal and escalate a rail that contradicts a final answer (M)

**Done** (prompt 52, ADR-0065). Built before P1.3: the check is `ledgerReports(...)`, a
`ReportLog` that `HttpRail.status()` calls on every final answer and that P1.3's callback
handler will call. The TypeScript tests cover a report and a lookup; "from a callback" waits
for P1.3.

**What.** A report whose key's hold is already `Posted` or `Voided` with the other fate, or a
commit more than `abort_final_after` after a failure report (A1′), is journaled and escalated
(ADR-0022, ADR-0023, ADR-0047 decision 4). Such a report can come from a callback (P1.3), a
lookup during reconciliation, or a resolution's lookup. The simulator then expects the runtime's
journal entry and escalation instead of only reporting `rail honesty (A1)`.

**Tests.**
- Simulator: `late_success_after_abort` with `after` past the window, or on an
  `aborts_final = true` rail, produces exactly one `rail_contradiction` entry and one
  escalation. The soundness verdict changes from "A1 reported" to "contradiction journaled and
  escalated".
- TypeScript on three stores: the same from a callback and from a lookup. Differential.
- A test that two reports of the same contradiction open one escalation.

**Decisions.**
- **D16 — What it opens, and whether money moves.** The hold is terminal. A voided hold whose
  rail later committed means the funds left twice, once back to the sender and once to the
  payee.
  **Recommend:**
  - a reconciliation exception (`kind = "exception"`, `cause = "rail_contradiction"`, context
    `{ binding, key, holdId, final, reported, at }`), journaled `rail_contradiction`;
  - no automatic money movement: a person resolves it through ADR-0058, with the statement
    line as evidence;
  - each one pages the pilot owner (pilot plan §7).
- **D17 — Dedupe.** **Recommend:** one exception per `(binding, key, reported fate)`.

## P1.5 Corpus entry 2 with real callbacks (S)

**What.** Entry 2 was ported without callbacks (ADR-0050 decision 5). With callbacks, the
incident's pattern ("wait for the webhook") has a Nolos shape: an `Unknown` arm that neither
settles nor reconciles is still N0102, and the right program reconciles with `defer reconcile`,
which callbacks only wake early.

**Tests.** The entry stays a failing compile with `Expected: N0102`, and its comment is
updated. A new simulator test runs the corrected program under `lost_callback`, where polling
alone settles it, and under `duplicate_callback`, where it settles once.

**Built** (prompt 54). The entry is unchanged but for its comment. The corrected program is the
package `tests/corpus/02_fixed/`, on its own copy of the aggregator with a webhook signed by
`hmac_sha256`; `crates/nolos-sim/tests/corpus_02.rs` runs it with the webhook lost, delivered
twice (at once and late), late, and never decided (the hold is escalated at its expiry).

**Decision.**
- **D18 — Whether the entry changes code.** **Recommend:** keep the failing program, since
  the bug it shows is still caught the same way, update its comment, and add the corrected
  program as a passing simulator test beside it.

## P1.6 FX `rate_source` (S) — moved to the Post-M5 backlog (D20)

**What.** ADR-0033 decision 18: an FX source that declares its rate local lets lowering emit
`fx.quote …, rate=local` with no checkpoint. No FX adapter exists, so there is nowhere to
declare it.

**Tests.** A lowering snapshot with and without the setting; verifier rule 11 accepts the
quote without a checkpoint; the budgets drop the quote's network cost; `remit` runs both ways in
the simulator and the differential suite.

**Decisions.**
- **D19 — Where it is declared.** There is no FX adapter dialect. Options:
  - (a) `[fx] rate_source = "local" | "remote"` in `nolos.toml`, package-wide, next to
    `[fx] quote_latency` (ADR-0051);
  - (b) an FX adapter dialect.

  **Recommend (a).** One setting, already in the file that holds FX latency.
- **D20 — Does it belong in P1?** The pilot is XAF only and never quotes.
  **Recommend:** move P1.6 out of the pilot gate into the Post-M5 backlog. P1 then becomes
  P1.1–P1.5. If you keep it, (a) is a small change.

## Summary of decisions

Answered in prompt 50 and recorded in ADR-0062. Each row is the decision as taken: the
recommendation, or the user's change where marked.

| # | Decision | Decision (ADR-0062) |
|---|---|---|
| D1 | `[rails]` shape and import name | `adapters = [paths]`, `import rails::<stem>` |
| D2 | Shadowing a built-in adapter name | Refused, new code N0920 |
| D3 | Base URL, secrets, callback URL | `connect()` options at deployment, never `nolos.toml` |
| D4 | Tooling for `.rail.nolos` | Diagnostics in the editor. `nolos fmt` already formats adapter files (ADR-0054) |
| D5 | Failure-report time | Durable `first_abort_at` per key, journaled `abort_reported` |
| D6 | Final failure states | **Changed:** time only; `abort_final_after` is declared per adapter and required when `aborts_final = false`; no runtime-wide default |
| D7 | `until` before the failure is final | No check; journal `until_before_abort_final` |
| D8 | Callback endpoint | Runtime handler plus a `node:http` adapter, one path per binding, host owns the server |
| D9 | Telling the rail the callback URL | Optional `callback_header`, URL from `connect()` |
| D10 | Reading a callback | Per-operation `callback { … }` block, `key` required, may come from a header |
| D11 | Signature verification | `callback_auth`: `hmac_sha256`, `jws`, `mtls` or `none`; constant-time; 401 and journal on failure. **Changed:** `none` only under `@test` and the simulator; a production `connect()` of a `none` binding throws, naming it (both tested). **Added** (ADR-0071): `url_token`, a per-transaction secret in the callback URL, for rails that sign nothing; never evidence |
| D12 | What a callback may change | A hint: it wakes a lookup; a deposit needs signed auth and a confirming lookup |
| D13 | Replay protection | **Changed:** the durable `callback_events` dedupe for every auth method; the 5-minute timestamp window only for `hmac_sha256` and `jws`, not `mtls` |
| D14 | Answer to the rail | 200 after recording, 401 bad signature, 400 unreadable, 200 for unknown keys |
| D15 | Callback before the answer | Record only; a later `defer` row runs at once |
| D16 | Contradiction handling | Reconciliation exception, journal, page, no automatic money movement |
| D17 | Contradiction dedupe | One per `(binding, key, reported fate)` |
| D18 | Corpus entry 2 | Keep the failing program, add the corrected one as a simulator test |
| D19 | Where `rate_source` lives | `[fx] rate_source` in `nolos.toml`, when it is built |
| D20 | `rate_source` in P1 | **Taken:** moved to the Post-M5 backlog; P1 is done without it |

Still open (pilot plan §1), to confirm with the operator before P1.3: how its GSMA endpoint authenticates
callbacks (signature, mTLS or nothing), and whether it sends `X-Callback-URL` callbacks or
needs a URL registered in advance. The recommendations above hold in every case. The
operator's answer decides which `callback_auth` the pilot's adapter declares, and whether its
deposits wait for statements (D12).
