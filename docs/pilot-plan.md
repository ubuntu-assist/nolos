# Pilot plan — USSD P2P and merchant payment in XAF

The pilot gate of `11-roadmap.md` (after M5): run Nolos on real traffic behind a feature flag,
next to the legacy implementation, and decide on pilot data whether Nolos continues.

## 1. Preconditions

The pilot does not start until all four are done. P1–P3 are the open M5 items marked "before
the pilot gate", moved here by prompt 42; P4 moved here from the M10 backlog by prompt 43. They
are tracked as checkboxes under the pilot gate in `11-roadmap.md`.

| # | Precondition | Why the pilot needs it |
|---|---|---|
| P1 | **Adapters:** callbacks in the generated clients (G5, ADR-0037); user adapters named in `nolos.toml` `[rails]`; `aborts_final = false` enforced in `HttpRail`, then N0917 lifted (ADR-0022, ADR-0045). With callbacks, the runtime journals and escalates a rail that contradicts a final answer (ADR-0047), and corpus entry 2 is revisited with real callbacks (ADR-0050). | The operator's GSMA endpoint answers by callback, and its real timeouts and finality windows must be configured in our own adapter file, not the built-in one. Without the contradiction journal, A1 cannot be monitored (§6). Plan: `docs/p1-plan.md` (prompt 49). Decisions answered and recorded in ADR-0062 (prompt 50); FX `rate_source` moved to the Post-M5 backlog. **P1.1 (user adapters) implemented** (prompt 50); **P1.2 (`aborts_final = false` enforced, N0917 retired) implemented** (prompt 51, ADR-0064); **P1.4 (a rail contradicting a final answer journaled, escalated and paged) implemented** (prompt 52, ADR-0065), reached today through lookups and the host's `ReportLog`; **P1.3 (callbacks in the generated clients) implemented** (prompt 54, ADR-0068), with the pilot adapter's `callback_auth` and `callback_header` left `undecided` until the operator answers the open items below: `connect()` refuses to start in production until they are set; **P1.5 (corpus entry 2 with real callbacks) done** (prompt 54). P1 is complete. In prompt 56 the pilot moved to the MTN MoMo Open API, with `callback_auth = url_token` and `callback_header = "X-Callback-Url"` set (ADR-0071, ADR-0072). |
| P2 | **Differential testing on PGlite and Postgres**, not only the in-memory ledger (M4 review R5). Implemented (prompt 47): `diff.test.ts` runs every program on the in-memory store, PGlite and Postgres 16 (CI job `differential`, with a Postgres service and `NOLOS_REQUIRE_PG`). It found three bugs in the Postgres stores, now fixed with regression tests on all three stores. **Done:** CI green on `ec0dc4d` (2026-12-05). | The pilot runs on `PostgresLedger`. The simulator and the generated code must agree on the store the pilot actually uses. |
| P3 | **Independent owned-list check:** at every stop and checkpoint, `nolos-sim` compares the IR's `live` and `owned` lists with its own live-token tracking; any difference is a P0, and the soundness suite runs it (M4 review R5). Implemented (prompt 48, ADR-0060): an independent witness in `nolos-sim` compares after every commit and crash recovery, at every run's end and after each resolution; a difference is the invariant `owned-list mismatch`, in every simulator test and the soundness suite. **Done:** CI green on `a0cad3a` (2026-12-06). | A wrong `owned` list after a crash would lose or double a hold on restart. This is the check that the compiler's ownership bookkeeping, which recovery trusts, is right. |
| P4 | **Escalation resolution:** the `EscalationQueue` resolve API, with evidence that names the key and the hold and is final under the finality rule, "never sent" and "internal origin" evidence, one resolution per piece of evidence, policy destinations, and per-record maker-checker (`01` §11, λ-Nolos R-Human-\*). ADR-0058, **accepted** (prompt 44): implemented on the three stores, in the simulator and its soundness suite, with `nolos escalations list\|show\|resolve\|approve` for operations. **Done:** CI and Nightly green on `0e627a3` (2026-12-05). | Every pilot escalation (M3) must be closed inside Nolos, with evidence, or the ledger Nolos guarantees is changed by hand. Without it `owed(K)` only grows and suspense money never leaves. Settlement bounds stay in M10. |

Also required before the first transaction, though not new work: M5 accepted (the user's
manual LSP check in VS Code), and the full CI green on the commit that is deployed.

**Open items for P1** (ADR-0062) were answered in prompt 56 by the choice of operator API
(§2): MTN's callbacks are unsigned and not retried, so the pilot adapter uses
`callback_auth = url_token` (ADR-0071), where a callback only wakes the status lookup and is
never evidence (D12). The callback URL goes in `X-Callback-Url` on each request
(`callback_header`), on a host registered in advance with MTN.

## 2. What is piloted

| Flow | Source | Rail binding | Channel |
|---|---|---|---|
| Merchant payment | `examples/pilot/merchant_pay.nolos`: the `PayMerchant` USSD session and the `pay` flow (1% fee to the `fees` house account) | MTN MoMo Open API, Collection `requesttopay` (`MtnMomo_v1::requesttopay`): the customer approves on their handset | USSD, 182 characters, 180 s session |
| P2P transfer | `examples/pilot/p2p.nolos`: the `SendMoney` USSD session and the `p2p` flow, from the subscriber's wallet in our ledger to an MTN number | MTN MoMo Open API, Disbursement `transfer` (`MtnMomo_v1::transfer`) | USSD, 182 characters, 180 s session |

### Phases

- **Phase 1: MTN directly** (prompt 56, ADR-0072). The pilot calls the MTN MoMo Open API
  itself, through the adapter `examples/pilot/rails/mtn_momo.rail.nolos`.
- **Phase 2: our own MTN aggregator**, later. The adapter then points at the aggregator, which
  must:
  - pass our key through to MTN as `X-Reference-Id`, unchanged;
  - look up by our key against MTN;
  - report an MTN timeout or 5xx as pending, never as failed;
  - sign its callbacks with HMAC (`callback_auth = hmac_sha256`), so they become evidence.

**Comparison with legacy in phase 1.** Legacy runs through the aggregator, and the Nolos arm
does not, so the two arms do not see the same rail. In phase 1 they are compared on customer
outcomes only: M2 and M4, with M1 and M3 reported for each arm but not compared. The full
comparison (§4) starts with phase 2.

**Pilot work, built in prompts 53 and 56 (ADR-0067, ADR-0071, ADR-0072)** (it is not a
precondition, but no traffic moves without it). The pilot program is `examples/pilot/`, its own
package:
- `rails/mtn_momo.rail.nolos` is the operator's adapter, `MtnMomo_v1`, named in the package's
  `nolos.toml` `[rails]`:
  - `X-Reference-Id` is a UUID v4 derived from our key (`key_format = uuid_v4`, ADR-0072):
    the same key always gives the same UUID, and the body carries our key as `externalId`;
  - status comes from `GET …/transfer/{id}` and `GET …/requesttopay/{id}` (`PENDING`,
    `SUCCESSFUL`, `FAILED`);
  - callbacks use `url_token` (ADR-0071);
  - `timeout`, `aborts_final`, `abort_final_after`, `not_found_final_after` and
    `idempotency_retention` are `undecided(…)` with `TODO(operator)`. A production `connect()`
    refuses to start until each is set.
- `merchant_pay.nolos` is `examples/merchant_pay.nolos` on `requesttopay`. The session asks
  for a yes/no confirmation instead of a PIN, because MTN asks the customer for their PIN on
  the handset (ADR-0072 §5).
- `p2p.nolos` is the `p2p` flow on `transfer`, with a USSD session for it, `SendMoney`, on
  the model of `PayMerchant`. It asks for the recipient, the amount and the PIN (it pays from
  our ledger wallet, so the PIN stays), then its `execute` step calls `p2p(customer.wallet, …)`.
  A `Customer` has a wallet in our ledger (ADR-0067). Both sessions' budgets pass N0601 and
  N0602.
- The house account `fees` is mapped in the package's `nolos.toml`.
- Checks:
  - it is built under `tsc --strict` (`scripts/tsc-examples.sh`);
  - it is simulated with every fault and a crash at every effect (`nolos-sim` `tests/pilot.rs`);
  - it is in the differential suite (`tests/diff/scenarios.json`) and the codegen goldens
    (`tests/codegen/ts/out/pilot`).
- `host/mtn.ts` reads the base URL, the target environment, the subscription key, API user and
  API key for each product (Collection, Disbursement), the callback base URL and the callback
  secret only from environment variables (`NOLOS_MTN_*`). None is committed. It fetches a
  Bearer token per product with Basic(api_user:api_key) and refreshes it before it expires.

**MTN sandbox setup** (phase 1). Credentials live only in `.env.mtn-sandbox` at the repository
root. It is gitignored (`.env.*`), must be mode 600, and is never committed or printed:
1. Subscribe to the Collection and Disbursement products on the MTN MoMo developer portal, and
   put the two subscription keys in the file as `NOLOS_MTN_COLLECTION_SUBSCRIPTION_KEY` and
   `NOLOS_MTN_DISBURSEMENT_SUBSCRIPTION_KEY`. Then run `chmod 600 .env.mtn-sandbox`.
2. Run `node scripts/mtn-sandbox.mjs provision`. For each product it creates a sandbox API user
   (a UUID v4, `providerCallbackHost = sendsasa.com`) with `POST /v1_0/apiuser`, and its API key
   with `POST /v1_0/apiuser/{id}/apikey`. It appends `NOLOS_MTN_<PRODUCT>_API_USER` and
   `NOLOS_MTN_<PRODUCT>_API_KEY`, and fills `NOLOS_MTN_TARGET_ENVIRONMENT=sandbox`,
   `NOLOS_MTN_BASE_URL`, `NOLOS_MTN_CALLBACK_BASE_URL` and a random `NOLOS_MTN_CALLBACK_SECRET`
   when missing. It skips what is already set and prints only names and lengths.
3. Run `node scripts/mtn-sandbox.mjs check`. It fetches one token per product and reads that
   product's account balance. It prints statuses and MTN's errors with every secret redacted.
4. The pilot host's `mtnRail()` (`examples/pilot/host/mtn.ts`) loads the file by itself
   (`env-file.ts`): the file named by `NOLOS_MTN_ENV_FILE`, or the nearest `.env.mtn-sandbox`
   in or above the working directory. The file only fills variables the environment leaves
   unset. It is ignored unless it says `NOLOS_MTN_TARGET_ENVIRONMENT=sandbox` and the process
   names no other target, and it is refused if group or others can read it. A production host
   therefore never picks up a sandbox credential.

The sandbox's callback host is `sendsasa.com`; production registers its host on the MTN
merchant portal.

**Open questions for MTN** (phase 1):
- the real timeouts, and the finality windows (`abort_final_after`, `not_found_final_after`,
  `idempotency_retention`);
- whether `FAILED` is final (`aborts_final`);
- whether production can use a second API user under our existing MTN contract;
- whether `partyId` takes the MSISDN with or without its leading `+`.

Currency: XAF only, scale 0. Market: Cameroon, one operator.

## 3. Metrics

Collected for both implementations, over the same weeks, from the same sources (the ledger,
the rail statements and the support ticket system), and reported weekly.

| # | Metric | Definition | Source |
|---|---|---|---|
| M1 | **Reconciliation exceptions per 10,000 transactions** | Daily statement reconciliation: each line where our ledger and the operator's statement disagree on a transaction's fate or amount, after the rail's own finality windows have passed. Divided by transactions started, times 10,000. | Nolos: the reconciliation exceptions the runtime opens (`kind = "exception"`) plus the daily statement comparison. Legacy: its reconciliation report. |
| M2 | **"Debited but not received" tickets** | Support tickets where the sender was debited and the recipient or merchant did not receive the funds, confirmed by support after investigation. Per 10,000 transactions as well as absolute. | Ticket system, tagged by the implementation that processed the transaction. |
| M3 | **Escalations per 10,000 transactions** | Holds, collections and suspense records escalated to humans (`escalate`, or a stopped flow), per 10,000 transactions started; with the median time to close. | Nolos: escalation records. Legacy: its manual-review queue. |
| M4 | **USSD session time, median and p95** | From the first screen to the last screen (or the session's end), per completed session. | USSD gateway logs, for both implementations. |

M1–M3 are incidents. M4 is a guardrail: Nolos must not make the subscriber wait longer.

## 4. Comparison with the legacy implementation

- **Assignment:** a feature flag at the USSD gateway routes each **new** session to Nolos or to
  legacy by a stable hash of the subscriber's MSISDN. A subscriber stays on one implementation
  for the whole pilot, and a session never switches midway.
- **Same population:** the hash is uniform, both arms see the same hours, merchants and amounts,
  and the weekly report compares the arms on transaction count, amount distribution and
  merchant mix before comparing the metrics.
- **Same measurement:** M1 runs the same statement comparison on both arms' transactions; M2 is
  tagged by the routing decision, not by guessing from symptoms.

## 5. Duration, traffic share and rollback

**Duration:** 10 weeks.

| Weeks | Nolos share | Purpose |
|---|---|---|
| 1 | staff and friendly merchants only (allow-list) | End-to-end check on real money, small amounts |
| 2 | 1% of subscribers | First production traffic |
| 3 | 5% | |
| 4–10 | 10% | The measurement window for the go/no-go decision |

The ramp moves up only if the previous step had no P0 (money lost, created or duplicated, or a
hold left unreconciled past its `until`), and no M1–M3 rate above legacy's by more than its own
week-to-week variation. The decision is taken on weeks 4–10. If those weeks hold fewer than
100,000 Nolos transactions, the window is extended until they do, because M1 is a rate per
10,000 and a smaller sample cannot separate the arms.

**Rollback:** turning the flag off routes new sessions to legacy at once. It never abandons
work in flight: the Nolos runtime, its scheduler and its durable store keep running until every
hold, collection and `defer reconcile` opened under Nolos is settled or escalated, and the
escalations are closed. Rollback is automatic on any P0, and manual on a decision by the pilot's
owner.

## 6. Go / no-go

Unchanged from `11-roadmap.md`:

> **Go/no-go**: if Nolos does not reduce incidents, fall back to a TS linter + SDK (see
> ADR-0001).

Incidents are M1–M3 (§3), measured on weeks 4–10 (§5) against legacy over the same weeks.

## 7. Assumptions the pilot relies on, and how each is monitored

Nolos's guarantee that the ledger agrees with the rail holds under these assumptions
(`01` §4, `03` §9). The pilot does not assume they hold: it watches them.

| Assumption | What it says | How it is monitored |
|---|---|---|
| **A1** (rail honesty per key, ADR-0024; with A1′ for rails whose failures are not final) | Every report the rail makes about one idempotency key agrees with one fate, and a final report never changes. | Precondition P1 gives the runtime's journal entry and escalation for every report that contradicts a final one. Each such entry is a page to the pilot owner and the operator's contact. The daily statement comparison (M1) also counts commits on keys we hold as finally failed. Any breach is reported to the operator; the pilot continues only if it was a one-off. |
| **A4** (honest "not found", ADR-0025) | A lookup that answers "not found" `not_found_final_after` after the request means the request never arrived, and the rail will not commit it later. | Each escalation closed as "never sent" or "not received" is checked against the next statements for the same key. A later commit for such a key is an A4 breach: same paging and reporting as A1. The number of "not found" answers per day is charted, because a jump means the rail's lookup is failing, not that requests are lost. |
| **A durable store for sessions** (ADR-0052) | A session whose steps move money runs only on a durable store. `createRuntime` refuses to start without one (`SessionNeedsDurableStore`). | The service fails closed: a deployment without the Postgres store does not start, and the deployment check asserts that it started with `segments` and `durable`. In operation: Postgres availability and replication lag, the scheduler's lease age, and the outbox backlog (screens and SMS written but not sent) are alerted on. An outbox item older than its session's budget is a P1. |

Each breach found during the pilot is written up as a corpus entry with `/corpus-case`.
