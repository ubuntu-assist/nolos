# Pilot readiness — phase 1, MTN MoMo Open API direct (prompt 43)

Status on 2026-12-08: **not ready for real traffic.** The money-safety guarantees held everywhere
they were tested, on the simulator and against the MTN sandbox. Two findings mean the pilot would
still send most payments to a person (§4, R1 and R2), and the production settings are still
placeholders. Nothing here starts the pilot or sets a production value.

What was run:
- the pilot (`examples/pilot`, XAF) 1,000 times on the simulator under random faults (§1);
- its sandbox-only EUR copy (`examples/pilot-sandbox`, never deployed) 60 times against the MTN
  sandbox (§2).

The plan this serves is `docs/pilot-plan.md`; the adapter is ADR-0072, its callbacks ADR-0071.

## 1. Simulator: 1,000 random runs

`crates/nolos-sim/tests/pilot_campaign.rs` (`cargo test -p nolos-sim --test pilot_campaign`; seed
`0x4391707a110001`, `NOLOS_PILOT_RUNS` and `NOLOS_PILOT_SEED` to change it). Each run is one of the
pilot's four rail flows or its two USSD sessions. Its faults are drawn at random on every facet at
once:
- every fault kind of `08` §3;
- a crash at any effect, or a host retry;
- callbacks of every kind: lost, duplicated, late, early, on time, and the four forgeries.

A draw the run cannot meet (for example a crash before the request, so no rail fault applies) is
drawn again; 169 were.

**Result: 1,000 runs, 0 failed.** Every run ended; broke no invariant of ADR-0046 other than the A1
the rail was made to break; recorded no forged callback; and left every hold Posted, Voided or
Escalated. 6,098 owned-list comparisons ran (ADR-0060).

| Flow | Runs | Outcome | Escalations | A1 reported |
|---|---|---|---|---|
| `merchant_pay::PayMerchant` (session) | 179 | paid 92, escalated 87 | collection 87; exceptions: no deposit by `until` 87, short deposit 13, commit amount mismatch 6 | 1 |
| `merchant_pay::PayMerchant$execute` | 160 | paid 76, escalated 84 | collection 84; exceptions: no deposit by `until` 84, short deposit 11, commit amount mismatch 3 | 1 |
| `merchant_pay::pay` | 170 | paid 78, escalated 92 | collection 92; exceptions: no deposit by `until` 92, short deposit 10, commit amount mismatch 11 | 0 |
| `p2p::SendMoney` (session) | 165 | paid 71, escalated 94 | hold 94; exceptions: commit amount mismatch 7 | 1 |
| `p2p::SendMoney$execute` | 163 | paid 76, escalated 87 | hold 87; exceptions: commit amount mismatch 12 | 5 |
| `p2p::p2p` | 163 | paid 70, escalated 93 | hold 93; exceptions: commit amount mismatch 15 | 2 |

- **Callbacks, by kind**, in runs that sent a request:
  - on time 303, late 332, early 135;
  - duplicated 161, lost 93;
  - forged 227: wrong signature 60, wrong key 76, other binding 55, replay 36.

  Every forgery was refused or deduplicated (`url_token`), and none moved money.
- **Contradictions:** A1 was reported 10 times, each a `late_success_after_abort` past the
  adapter's 24 h `abort_final_after`. None needed a `rail_contradiction` exception, because in
  each case the ledger had not voided the hold: it had escalated it first (next point).
- **No run ended "not paid (voided)".** A failure from MTN is not final under the provisional
  `aborts_final = false`, so the flow waits for `abort_final_after` (24 h). The hold's `until`
  (120 s) comes first, so the runtime escalates and journals `until_before_abort_final`.

  The faults are deliberately heavy, so the escalation rate here is not a forecast. The cause
  is: see R2.

## 2. MTN sandbox: 60 runs

`runtime/ts/test/mtn-sandbox.test.ts`, run with `NOLOS_MTN_SANDBOX=1 npx vitest run
test/mtn-sandbox.test.ts` from `runtime/ts`. It is skipped otherwise, and CI only typechecks it.

How it runs:
- **Code under test:** the generated code of `examples/pilot-sandbox` goes through `HttpRail`,
  the runtime and its scheduler, with the pilot host's settings (`mtnRail`, credentials from
  `.env.mtn-sandbox`).
- **Placeholders:** `testing` lets the adapter's `undecided(…)` placeholders run as written.
- **Time:** the runtime's clock is jumped to each row's next run, with 1.5 s of real time
  between lookups.
- **Record:** every run's key, MTN reference (`X-Reference-Id`), the statuses seen, the callback
  and the outcome are in `docs/pilot-readiness/sandbox-run-2026-12-08.md`.

**The sandbox package.** The sandbox takes only EUR, so `examples/pilot-sandbox` is the pilot
with XAF (scale 0) replaced by EUR (scale 2). Each file carries a `SANDBOX-ONLY: NEVER DEPLOYED`
banner and the package has its own name. `crates/nolos-sim/tests/pilot_sandbox.rs` fails if
anything else differs. The pilot stays `examples/pilot`, in XAF.

**partyId.** The sandbox accepts `partyId` with the `+` our `Msisdn` always carries (202, then
SUCCESSFUL), so the run went ahead. But it recognizes its test numbers (`46733123450`–`454`) only
without the `+`; with it they are ordinary numbers and succeed.

So there are two batches:
- 40 runs as the adapter sends them, with `+`: 20 `transfer` and 20 `requesttopay`, each 10
  ordinary numbers and each test number twice;
- 20 runs where the runner takes the `+` off on the wire (a harness transform, not the adapter),
  so the test numbers force failure and pending.

**Result: 60 runs, every hold Posted, Voided or Escalated, conservation holds, no request sent
twice.**

| Flow | Batch | MTN said | Outcome |
|---|---|---|---|
| `p2p::p2p` (`transfer`) | with `+`, 20 | SUCCESSFUL (all 20, test numbers included) | paid 20 |
| `merchant_pay::pay` (`requesttopay`) | with `+`, 20 | SUCCESSFUL (all 20) | escalated 20: no deposit (R1) |
| `p2p::p2p` | without `+`, 10 | FAILED 6 (`INTERNAL_PROCESSING_ERROR`, `APPROVAL_REJECTED`, `EXPIRED`); PENDING 4 | escalated 10: failures not final (R2); pending past `until` |
| `merchant_pay::pay` | without `+`, 10 | FAILED 6 (same reasons); PENDING 2; CREATED 2 | escalated 10 |

- **Every POST was sent once.** One `requesttopay` POST got no answer within the binding's
  1.5 s timeout; the runtime only looked it up after that (MTN: `CREATED`), and never resent it.
- **Callbacks:** none was received. MTN calls back to the callback host registered on the API
  user (`sendsasa.com`), which this run does not serve. `url_token` callbacks were tested on the
  simulator and in the differential suite, not live (R8).
- **Amounts:** MTN echoes `"1"` for a request of `"1.00"`, and the adapter reads both.

### Sandbox error statistics

| Where | Calls | Answered as expected | Errors |
|---|---|---|---|
| Payment calls in the campaign (`POST transfer`, `POST requesttopay`) | 59 | 58 × 202 | 1 no answer within 1.5 s |
| Status lookups in the campaign (`GET …/{id}`) | 141 | 138 × 200: SUCCESSFUL 80, FAILED 36, PENDING 18, CREATED 4 | 3 no answer within 1.5 s |
| Tokens (`POST /<product>/token/`), setup and campaign | every one | 200 | none seen |
| Collection balance (`GET /collection/v1_0/account/balance`), setup | 6 | 1 × 200 | 404 `RESOURCE_NOT_FOUND` × 2, 503 `SERVICE_UNAVAILABLE`, 500 `NOT_ALLOWED_TARGET_ENVIRONMENT`, 500 `NOT_ALLOWED` |
| Disbursement balance, setup | 1 | 1 × 200 | none |
| Hand-made probes without `X-Callback-Url` (ordinary numbers, no `+`) | 3 | 202 | then FAILED with `NOT_ALLOWED_TARGET_ENVIRONMENT`, `INVALID_CALLBACK_URL_HOST`, `INVALID_CURRENCY` |

The payment and status endpoints were stable during the campaign. The account endpoints were
not, and the sandbox gives reasons that do not fit the request.

## 3. What passed, what failed

Passed:
- **The pilot on the simulator:** 1,000 random runs, every invariant, every kind of callback,
  every crash point (§1).
- **The sandbox run's money safety:** 60 runs against MTN. Every hold ends Posted, Voided or
  Escalated, money is conserved, no request is sent twice, and timeouts are looked up, never
  retried (§2).
- **The infrastructure:**
  - `X-Reference-Id` as a UUID v4 derived from our key, accepted by MTN, and the lookup by it
    working;
  - per-product tokens;
  - credentials only from `.env.mtn-sandbox`;
  - `partyId` with `+` accepted.

Failed, as a pilot would see it (none is a safety failure):
- **Merchant payments:** every successful merchant payment was escalated: 20 of 20 (R1).
- **Failures from MTN:** every one was escalated, never voided: 20 of 20 failed or pending runs
  (R2; for merchant payments R1 as well).
- **Test numbers:** with `+`, MTN's test numbers were not recognized, so failure could not be
  forced through the adapter as written (R8).

## 4. Open risks

Blocking for real traffic:

| # | Risk | Evidence | What closes it |
|---|---|---|---|
| R1 | **Collections have no deposit source.** A `requesttopay` that MTN reports SUCCESSFUL is not money in our books until a deposit is recorded (D12, ADR-0044): `Committed` without the whole deposit stays `Unknown`, then escalates at `until` (`no_deposit_by_until`). Nothing in phase 1 records MTN deposits, and a `url_token` callback is never evidence (ADR-0071). | Sandbox 20 of 20 SUCCESSFUL merchant payments escalated; simulator `no_deposit_by_until` in every collection run without a deposit | **Decided: ADR-0073.** `deposit_evidence = lookup`: a SUCCESSFUL from our own authenticated lookup of the `X-Reference-Id` is the deposit, and a daily `reconcileCollections` against MTN's record opens a `collection_reconciliation` exception on any mismatch. The sandbox re-run is in §2. |
| R2 | **Every failure from MTN escalates.** `aborts_final = undecided(false)` with `abort_final_after = undecided(24h)` keeps a FAILED non-final for 24 h. Both flows' holds expired after 120 s (merchant payments now 20 min, ADR-0074), so the reconcile times out first and escalates (`until_before_abort_final`). | Simulator: no run ended voided; sandbox 20 of 20 FAILED or PENDING runs escalated | MTN's answer on FAILED finality. If FAILED is final, `aborts_final = true`. If not, a real `abort_final_after`, with `until`s that reach it. |

Open placeholders: each is `undecided(…)` in `examples/pilot/rails/mtn_momo.rail.nolos`, and a
production `connect()` refuses to start while any is.

| # | Setting | Provisional value | Open question for MTN |
|---|---|---|---|
| R3 | `timeout` | 5 s (the pilot's bindings set 1.5 s) | MTN's worst-case synchronous latency. 1 of 59 sandbox POSTs and 3 of 141 lookups took longer than 1.5 s. |
| R4 | `aborts_final` | `false` | Is FAILED final? (R2) |
| R5 | `abort_final_after` | 24 h | If not, how long may MTN still commit after a FAILED? (R2) |
| R6 | `not_found_final_after` | 15 min | After how long is a 404 on `GET …/{id}` final, i.e. the request never arrived? (A4) |
| R7 | `idempotency_retention` | 7 days | How long does MTN remember an `X-Reference-Id`? |

Other open questions and risks:

| # | Risk | Evidence | What closes it |
|---|---|---|---|
| R8 | **`partyId` with or without `+`.** Our `Msisdn` is E.164 with `+`. The sandbox accepts it, but matches its own numbers only without it, so production may also expect digits only. | §2: test numbers ignored with `+`, recognized without | MTN's answer. If digits only, the adapter needs a way to send an MSISDN without `+`: a spec change (ADR) and the adapter's `partyId` mapping. |
| R9 | **The production API user** under our existing MTN contract: can production use a second API user for the pilot, beside the aggregator's? | Not testable in the sandbox | MTN's answer and the production onboarding (merchant portal: the callback host and the API user). |
| R10 | **XAF untested.** The sandbox takes only EUR, so XAF at scale 0 (`"amount": "5000"`) has never been sent to MTN. | `examples/pilot-sandbox` is EUR by necessity | The first allow-listed transactions in week 1 (`docs/pilot-plan.md` §5), small amounts, watched. |
| R11 | **Callbacks not exercised live.** The callback host `sendsasa.com` does not serve `/nolos/callbacks/…` yet, so no MTN callback reached our runtime. A lost callback only delays the lookup, so this is latency, not safety. | §2 | Serve the callback route on the registered host; then check that MTN's callbacks reach it and carry the URL token. |
| R12 | **Statuses beyond the map.** MTN also answers `CREATED` (and its documentation names others). The adapter maps them to `Unknown` (`_ => Unknown`), so they are looked up again; that is safe. | 4 `CREATED` lookups in §2 | MTN's full list of statuses, to map any that is final. |
| R13 | **The sandbox's account endpoints are erratic.** | 5 of 6 Collection balance reads failed (§2) | None needed for the flows; do not use balance reads as a health check. |

## 5. Rollback plan

As `docs/pilot-plan.md` §5: rollback routes **new** sessions back to legacy and lets the Nolos
runtime **drain**. It never abandons work in flight.

1. **Trigger.** Automatic on any P0 (money lost, created or duplicated, or a hold unreconciled
   past its `until`). Manual on the pilot owner's decision.
2. **Flip the flag** at the USSD gateway: every new session goes to legacy at once. A session
   already on Nolos finishes on Nolos (a session never switches midway).
3. **Keep the Nolos runtime running**, with its scheduler, durable store (Postgres) and
   `.env`/secret-store settings, until it is drained:
   - every `defer reconcile` row is done;
   - every hold and collection is Posted, Voided or Escalated;
   - the SMS and page outbox is empty.

   Do not stop the service, delete the store, or rotate or remove the MTN credentials or
   `NOLOS_MTN_CALLBACK_SECRET` before then. Lookups need the credentials, and callbacks for
   requests in flight carry tokens derived from that secret.
4. **Close the escalations** (`nolos escalations list|show|resolve|approve`, ADR-0058),
   including any opened during the drain, with evidence from MTN's portal or statements for each
   key's `X-Reference-Id`.
5. **Reconcile once more:** the daily statement comparison (M1) over the Nolos arm's
   transactions, after the windows above, before the runtime is stopped.
6. **Then stop the runtime.** Keep the store and journal for the post-mortem; write each P0 up
   as a corpus entry (`/corpus-case`).

Nothing is needed on MTN's side: the API user can stay, unused, until the pilot resumes or is
abandoned.

## 6. How to run it again

- Simulator: `cargo test -p nolos-sim --test pilot_campaign -- --nocapture`; the table is also
  written to `target/pilot-campaign/report.md`.
- Sandbox:
  1. Follow the setup in `docs/pilot-plan.md` §2 (`scripts/mtn-sandbox.mjs provision`, then
     `check`).
  2. Run `scripts/tsc-examples.sh` or `NOLOS_UPDATE_GOLDEN=1 cargo test -p nolos-driver --test
     codegen` so `tests/codegen/ts/out/pilot-sandbox` is current.
  3. Then, from `runtime/ts`, run `NOLOS_MTN_SANDBOX=1 npx vitest run test/mtn-sandbox.test.ts`.
     The record is written to `target/mtn-sandbox/`.
