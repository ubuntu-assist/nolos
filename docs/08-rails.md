# 08 — Rails, Adapters and the Simulator

A **rail** is any external system that moves money and may answer late or not at all:
an MNO wallet API, a switch, a bank, an aggregator.

## 1. Adapter definition (`*.rail.nolos`)

Adapters are declared in a restricted Nolos sub-language that describes operations, their
outcome semantics and their protocol — not their implementation.

```nolos
/// GSMA Mobile Money API v1.2 (subset)
adapter GsmaMM_v1_2 {
  idempotency = reject            // duplicate correlation id → rejected
  async       = callback | poll
  timeout     = 3s                // worst-case synchronous latency per call
  max_status_polls = 20
  collection_account = "collections:gsma"   // where internal-custody funds arrive (ADR-0021)
  aborts_final = true             // a reported failure is final (default; ADR-0022)

  op debit(c: Collection<C,h>, payer: Msisdn) -> Outcome<Receipt,h>
     custody = internal            // Committed: funds deposited in the collection account; post() yields Money
     http POST "/transactions/type/merchantpay"
     status   GET "/requeststates/{serverCorrelationId}"
     lookup   GET "/responses/{clientCorrelationId}"
     map_state { "completed" => Committed, "failed" => Aborted, "pending" => Unknown }

  op credit(hold: Hold<C,h>, to: Msisdn) -> Outcome<Receipt,h>
     custody = outbound            // funds leave to the rail: post() yields ()
     http POST "/transactions/type/disbursement"
     status   GET "/requeststates/{serverCorrelationId}"
     lookup   GET "/responses/{clientCorrelationId}"
     map_state { "completed" => Committed, "failed" => Aborted, "pending" => Unknown }
}
```

```nolos
/// Mojaloop FSPIOP v1.1 (subset)
adapter Mojaloop_FSPIOP_v1_1 {
  idempotency = replay            // duplicate POST → same callback re-sent
  async       = callback
  timeout     = 2s
  op transfer(hold: Hold<C,h>, payee: Msisdn) -> Outcome<Receipt,h>
     custody = outbound
     http POST "/transfers"
     status   GET "/transfers/{transferId}"
     map_state { "COMMITTED" => Committed, "ABORTED" => Aborted,
                 "RECEIVED" => Unknown, "RESERVED" => Unknown }
}
```

**Hold identity (ADR-0021, ADR-0022).** An operation that takes a `Hold` or `Collection`
borrows it and returns an outcome indexed by it, written with a hold-name parameter:
`op credit(hold: Hold<C,h>, to: Msisdn) -> Outcome<Receipt,h>`. The arms bind linear
`Receipt<h>`, `Abort<h>` (carrying the rail's `Reason`) and `Probe<h>`. The loader checks:
- an operation that takes a `Hold` or `Collection` must return `Outcome<…, h>` for that
  parameter, not a plain `Outcome` (**N0902**);
- `custody = outbound` operations take a `Hold`, and `custody = internal` operations take a
  `Collection` (**N0903**).

**Abort finality (ADR-0022).** Agreement with the rail rests on assumption A1 (`01` §4): a
rail's reports agree with one fate that never changes once final. An adapter declares
`aborts_final`:
- `true` (default): a reported failure is final;
- `false`: the rail may report a failure and succeed later. The runtime delivers a non-final
  failure as `Unknown(p)`. Reconciliation reports `Aborted` only when the failure is final (a
  final status, or `abort_final_after = D` elapsed); otherwise the block reaches `Timeout`.

**Custody.**
- `custody = outbound`: on `Committed` the funds have left through the rail, and
  `post(receipt)` returns `()`.
- `custody = internal`: on `Committed` the rail has deposited the funds into the adapter's
  `collection_account` in our ledger, and `post(receipt)` returns them as `Money`. The hold
  for such an operation comes from `Rail::expect(amount, expires = D)`: it records the
  *expected* amount on the collection account and reserves nothing from the payer.
  `void(abort)` cancels the expectation.

**Collection accounts** (`01` §11). A program sees `Rail::collection` as a
`CollectionAccount` with no money operations (N0307). The runtime may **settle** a collection
account outside flows, e.g. sweep it to a bank account. Settlement withdraws at most the
**free** balance: the balance minus the amounts of committed collections not yet posted. So
every `post` on an internal-custody hold can always be paid.

The compiler reads adapters for **types, latency, idempotency and custody**; the codegen reads
them to emit HTTP clients. Any field the compiler cannot statically validate (paths,
headers) is checked against an optional OpenAPI file.

## 2. MVP adapters (M3–M4)

1. `GsmaMM_v1_2` (MTN MoMo / Orange Money style)
2. `Mojaloop_FSPIOP_v1_1`
3. `Aggregator_Generic` (Paystack/PawaPay-style: create → webhook → status)
4. `InternalLedger` (same-ledger transfers; always `Committed` or `Aborted`, never `Unknown`)

## 3. Simulator (`nolos-sim`)

Executes Nolos IR directly with an in-memory ledger and scripted rails.

Fault vocabulary (CLI `--simulate` and `simulate()` in tests):

| Fault | Behaviour |
|---|---|
| `ok` | immediate Committed |
| `fail(reason)` | immediate Aborted |
| `timeout` | no response within adapter timeout → Unknown |
| `late_success(after=D)` | Unknown now, status reports Committed after D |
| `late_failure(after=D)` | Unknown now, Aborted after D |
| `duplicate_callback` | callback delivered twice |
| `lost_callback` | callback never arrives; only polling works |
| `stuck_pending` | status stays pending forever (exercises Timeout arm) |
| `http_5xx_but_done` | 5xx returned but rail committed (GSMA lookup case) |
| `crash_after(n)` | process crashes after n effects; restart and resume defers |
| `late_success_after_abort` | the rail reports a failure, then commits. With `aborts_final = false` the program must reconcile and settles correctly. With `true`, A1 is broken: the runtime must journal and escalate the contradiction (ADR-0022) |

The simulator checks the **soundness invariants** of `03-type-system.md` §9 after every
scenario, and fails loudly on violation:
- conservation, including inbound deposits on collection accounts;
- agreement with the rail: a posted hold's rail committed it, and a hold voided after a call
  was aborted;
- no orphan holds, also after a failed runtime assertion;
- totality.

Also exposed as an HTTP server (`nolos sim serve`) so generated TS/Kotlin/Go code can be tested
against the same scripted rails (differential testing).
