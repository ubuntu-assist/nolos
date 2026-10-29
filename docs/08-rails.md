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
  aborts_final = true             // a reported failure is final (default; ADR-0022)

  op debit(c: Collection<R,C,h>, payer: Msisdn, key: IdemKey) -> Outcome<h>
     custody = internal            // Committed: funds deposited in the collection account; post() yields Money
     http POST "/transactions/type/merchantpay"
     status   GET "/requeststates/{serverCorrelationId}"
     lookup   GET "/responses/{clientCorrelationId}"
     map_state { "completed" => Committed, "failed" => Aborted, "pending" => Unknown }

  op credit(hold: Hold<C,h>, to: Msisdn, key: IdemKey) -> Outcome<h>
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
  op transfer(hold: Hold<C,h>, payee: Msisdn, key: IdemKey) -> Outcome<h>
     custody = outbound
     http POST "/transfers"
     status   GET "/transfers/{transferId}"
     map_state { "COMMITTED" => Committed, "ABORTED" => Aborted,
                 "RECEIVED" => Unknown, "RESERVED" => Unknown }
}
```

**Hold identity (ADR-0021, ADR-0022, ADR-0023).** An operation that takes a `Hold` or
`Collection` borrows it and returns an outcome indexed by it, written with a hold-name
parameter in the adapter sub-language (programs never write one):
`op credit(hold: Hold<C,h>, to: Msisdn, key: IdemKey) -> Outcome<h>`. The arms bind linear
`Receipt<h>` (the rail's data as `@copy` fields), `Abort<h>` (carrying the rail's `Reason`)
and `Probe<h>`. Every operation declares its `IdemKey` parameter (`01` §7). In
`Collection<R,C,h>`, `R` is the binding through which the operation is called: a collection
created by another binding is rejected in programs with **N0308**. The loader checks:
- an operation that takes a `Hold` or `Collection` must return `Outcome<h>` for that
  parameter, not a plain `Outcome` (**N0902**);
- `custody = outbound` operations take a `Hold`, and `custody = internal` operations take a
  `Collection` (**N0903**);
- `aborts_final = false` requires `abort_final_after = D` (**N0904**).

**Abort finality (ADR-0022).** Agreement with the rail rests on assumption A1 (`01` §4): a
rail's reports agree with one fate that never changes once final. An adapter declares
`aborts_final`:
- `true` (default): a reported failure is final;
- `false`: the rail may report a failure and succeed later. The adapter must declare
  `abort_final_after = D` (N0904). The runtime delivers a non-final failure as `Unknown(p)`.
  Reconciliation reports `Aborted` only when the failure is final (a final status, or `D`
  elapsed since the failure report); otherwise the block reaches `Timeout`.

**A1′ (time-based finality, ADR-0023).** A rail with `aborts_final = false` never commits more
than `abort_final_after` after reporting a failure. A commit later than that breaks A1′: the
runtime journals it and escalates it as a reconciliation exception, because the program may
already have voided the hold.

**Committed amount (ADR-0023).** A commit for an amount other than the hold's is never
delivered as `Committed`. The runtime journals it, opens a reconciliation exception and
delivers `Unknown`; the program reaches `Timeout` and escalates the hold. For a `Collection`,
`owed(K)` counts the larger of the expected and reported amounts until a human resolves it.

**Custody.**
- `custody = outbound`: on `Committed` the funds have left through the rail, and
  `post(receipt)` returns `()`.
- `custody = internal`: on `Committed` the rail has deposited the funds into the rail
  binding's collection account in our ledger, and `post(receipt)` returns them as `Money`.
  The hold for such an operation comes from `R::expect(amount, expires = D)`, on the same
  binding `R`: it records the *expected* amount on the collection account and reserves
  nothing from the payer. `void(abort)` cancels the expectation.

**Collection accounts** (`01` §11). Each rail binding has its own collection account,
configured in `nolos.toml`, not in the adapter, so two bindings of one adapter (e.g.
`MTN_MoMo` and `Orange_Money` on `GsmaMM_v1_2`) never share one (ADR-0023):

```toml
[rails.Orange_Money]
collection_account = "collections:orange"
```

A program sees `R::collection` as a `CollectionAccount` with no money operations (N0307).
The runtime may **settle** a collection account outside flows, e.g. sweep it to a bank
account. Settlement withdraws at most `W(K) − owed(K)`, where `owed(K)` is every collection
of that binding in `Pending` or `Escalated` and not yet resolved by a human, **whatever the
rail's outcome** (ADR-0022). So every `post` on an internal-custody hold can always be paid,
and the runtime never needs to know an outcome the rail has not reported.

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
| `late_success_after_abort(after=D)` | the rail reports a failure, then commits after D. With `aborts_final = false` and D within `abort_final_after`, the program reconciles and settles correctly. Otherwise (`aborts_final = true`, or D past `abort_final_after`), A1 or A1′ is broken: the runtime must journal and escalate the contradiction (ADR-0022, ADR-0023) |
| `commit_amount(n)` | the rail commits, but for amount n instead of the hold's: delivered as `Unknown`, journaled, reconciliation exception (ADR-0023) |

The simulator checks the **soundness invariants** of `03-type-system.md` §9 after every
scenario, and fails loudly on violation:
- conservation per currency, including inbound deposits on collection accounts;
- agreement with the rail: a posted hold's rail committed it, for its amount, and a hold
  voided after a call was aborted;
- settlement within `W(K) − owed(K)` for every rail binding;
- no orphan holds, also after a failed runtime assertion;
- totality.

Also exposed as an HTTP server (`nolos sim serve`) so generated TS/Kotlin/Go code can be tested
against the same scripted rails (differential testing).
