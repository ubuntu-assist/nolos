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

  op debit(hold: Hold<C>, payer: Msisdn) -> Outcome<Receipt>
     custody = internal            // collected funds arrive in our ledger: post() yields Money
     http POST "/transactions/type/merchantpay"
     status   GET "/requeststates/{serverCorrelationId}"
     lookup   GET "/responses/{clientCorrelationId}"
     map_state { "completed" => Committed, "failed" => Aborted, "pending" => Unknown }

  op credit(hold: Hold<C>, to: Msisdn) -> Outcome<Receipt>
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
  op transfer(hold: Hold<C>, payee: Msisdn) -> Outcome<Receipt>
     custody = outbound
     http POST "/transfers"
     status   GET "/transfers/{transferId}"
     map_state { "COMMITTED" => Committed, "ABORTED" => Aborted,
                 "RECEIVED" => Unknown, "RESERVED" => Unknown }
}
```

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

The simulator checks the **soundness invariants** after every scenario (conservation, no
orphan holds, totality) and fails loudly on violation.

Also exposed as an HTTP server (`nolos sim serve`) so generated TS/Kotlin/Go code can be tested
against the same scripted rails (differential testing).
