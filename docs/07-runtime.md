# 07 — Runtime Libraries

Generated code depends on a small runtime per host: `runtime/ts` (`@nolos/runtime`),
`runtime/kotlin`, `runtime/go`. The runtime is intentionally thin; all safety comes from the
compiler. The runtime must never contain business logic.

## 1. Components

| Component | Responsibility |
|---|---|
| `Amount`, `Money` | Immutable integer minor units (`bigint`) + currency + scale; never negative; checked arithmetic with explicit rounding (`down`, `up`, `half_up`, `half_even`); `Decimal` and `Percent` exact. `Money` and `Remainder` are issued only by the ledger and used once. Rendering is per locale (ADR-0034): `en` `1,234.50 USD`, `fr` `1 234,50 EUR` with an ASCII space, from `nolos.toml` `[build] locale`; `maxRenderedLength` takes the maximum over the configured locales, for N0602 |
| Evidence | `Receipt`, `Abort`, `HoldProbe` name their hold and are issued only by the runtime (`@nolos/runtime/internal`); the ledger accepts each once, for that hold. A plain `Probe<T>` carries no money (ADR-0031, ADR-0034) |
| `Pin` | Renders as `<pin>`, refuses JSON, is read once by the operation that declares it; the journal rejects any payload that contains one (ADR-0026, ADR-0034) |
| `Ledger` interface | Every ledger instruction of the IR (ADR-0034): `reserve`, `holdFunds`, `expect`, `markPending` (write-ahead), `post`, `void`, `capture`, `splitBy`, `credit`, `convert`, `absorb`, `escalate`, `expire`, `recordDeposit`, `settle`, `balance`, `state`, `transaction(fn)` (no `debit`, ADR-0024). Business failures are a `Result`; a misuse the compiler forbids throws `NolosInternalError`; a failed split throws `SplitFailed`. `InMemoryLedger` is the reference implementation: double-entry, atomic transactions that also undo used money and evidence. Collection accounts are flagged: every operation except an internal-custody `post` and `settle` refuses them, so a host cannot pass one as a `Wallet` (`01` §11). Each rail binding has its own collection account (`nolos.toml`, ADR-0023), with one sub-account per currency (ADR-0025). `settle(K, m)` requires `0 < m ≤ W(K) − owed(K) − U(K)`, per currency, where `owed(K)` is the expected amount of every `Collection` of that binding in `Pending` or `Escalated` and not yet resolved by a human, whatever the rail's outcome (ADR-0022, ADR-0025), and `U(K)` is the unattributed bucket. **Only deposit events credit `K`** (`recordDeposit(binding, railRef, amount)`, unique per `(binding, railRef)`); a report never moves money. A deposit counts up to its collection's expected amount; the excess, deposits matching no open collection, and deposits for closed collections become **unattributed records** in `U(K)` (ADR-0024, ADR-0025). `convert` runs against the **FX desk account** (per currency, not a wallet), consumes the quote, and returns `Err` with the input money when the desk lacks the target currency, the quote has expired, or the amount exceeds its `max`. Escalated money moves to the per-currency **suspense account** in the same transaction as the escalation, as one **suspense record** |
| Invocations (ADR-0025) | `invoke(flow, args, { invocationId })`. The invocation (id, flow, argument hash) is recorded in the transaction of the flow's first segment, and its result when it ends. A retry with the same id returns the recorded result, or awaits it; it never re-runs the flow. The same id with different arguments fails with `InvocationMismatch` |
| Key binding (ADR-0024, ADR-0025) | `idem_keys` binds `(binding, key)` on first use to one hold id. A key reused for another hold is never sent: it returns `Aborted(DuplicateKey)`. A resume of the same hold returns the original result, or the rail's current status (lookup or status) if the original was `Unknown`. A rail's own duplicate-key rejection is delivered as `Unknown`, never `Aborted` |
| Durable flows (ADR-0024, ADR-0025) | Flows and defer arms run as segmented state machines: one atomic ledger transaction per segment, a checkpoint (with its segment index) before each rail request, resume after a crash from the last checkpoint. **A checkpointed request is never resent**: it is resumed only by lookup or status. "Not found" is `Unknown` until the adapter's `not_found_final_after`, then final as never received (A4). A `Reserved` hold that was never sent may expire; expiry aborts the owning flow atomically: the hold returns to its wallet, everything else the flow owns is escalated, and the flow's checkpoints are deleted (as for a failed split) |
| Rail-report checker | Under assumptions A1 and A1′ (`01` §4), a report that contradicts a final one (e.g. success after a final abort, or after `abort_final_after`) is journaled and sent to the `EscalationQueue` as a reconciliation exception. For adapters with `aborts_final = false`, non-final failures are delivered to programs as `Unknown`. A commit for an amount other than the hold's is journaled, opens a reconciliation exception, and is delivered as `Unknown`, never `Committed`; the hold itself is left to the program (ADR-0023). For a `Collection`, `Committed` is delivered only when the report says committed **and** the recorded deposit equals the expected amount; a deposit with an abort report, a commit with no deposit by `until`, or a short or long deposit is journaled and opens a reconciliation exception (ADR-0025). The same **finality rule** (`aborts_final`, `abort_final_after`, the amount match, `not_found_final_after`) decides whether evidence offered to the `EscalationQueue` is final |
| Ledger adapters | `PostgresLedger` (double-entry tables, provided migrations), `TigerBeetleLedger`, `FormanceLedger` |
| `Rails` registry | Loads generated rail clients; HTTP, auth, callbacks, signature verification |
| `DeferScheduler` | Durable timers for `defer reconcile`; stores state in the ledger DB (outbox table); at-least-once wake-up, exactly-once arm execution via a per-defer lease + state version. The arm's first segment commits with the row's move to `running`; a resumed arm continues from its last checkpoint and never restarts (ADR-0025). `until` is clamped to the request's send time plus `idempotency_retention`, and each clamp is journaled. It owns the values a defer captured: a later flow stop does not escalate them, and expiry never touches them (ADR-0023) |
| `Journal` | Append-only, hash-chained audit log: each entry is the SHA-256 of the RFC 8785 (JCS) canonical JSON of `{ seq, prevHash, kind, payload, createdAt }`, from a `prevHash` of 64 zeros, so the Kotlin and Go runtimes reproduce the same hashes. A `bigint` is a decimal string, a `number` must be a safe integer, an `Amount` is `{ currency, minor, scale }`. Merkle root export later (ADR-0034) |
| `EscalationQueue` | Persists escalated holds/probes, suspense and unattributed records, and reconciliation exceptions for human review; exposes a list/resolve API. Resolving an escalated `Collection` as *received* moves its **recorded deposit** from the collection account to a named account (journaled); as *not received* it closes it. Either way it leaves `owed(K)` (ADR-0023, ADR-0025). Resolving an outbound `Hold`: *delivered* (counted as posted), *partially delivered* (`n′ < n` delivered, the rest refunded; a commit above `n` is delivered and the excess journaled as a rail dispute) or *refunded* (back to its wallet). A suspense or unattributed **record** is released **in full** to the destination configured for its kind and currency (`[escalation.destinations]`), never to an approver's choice. **Every close requires evidence** (ADR-0024, ADR-0025): a final rail outcome naming the escalation's `(key, hold)` and final under the finality rule; *never sent* (a final "not found", or the runtime's record of `Aborted(DuplicateKey)`), which allows only refunded or not received; or *internal origin* (journal entries, for suspense money that came from our own ledger). A `DuplicateKey` hold can only be refunded. Each deposit or statement line justifies at most one resolution (unique constraint). Evidence is stored with the approvers' identities. Above `[escalation] second_approver_above` (per currency, `nolos.toml`), a second, different approver is required, **per record**. A deposit arriving after a close goes to `U(K)` (ADR-0024) |
| `Clock` | Injectable (real / simulated) |
| `Notifier` | SMS/push abstraction (Africa's Talking, Twilio, etc. via plugins) |

## 2. Postgres reference schema (outline)

```
accounts(id, kind, currency, scale, owner_ref, binding, created_at)
    -- kind ∈ {wallet, collection, suspense, fx_desk, designated}; binding only for collection
entries(id, tx_id, account_id, amount_minor, direction, created_at)    -- double-entry
flows(invocation_id PK, flow, args_hash, state, result_json, created_at, finished_at)
checkpoints(id, invocation_id, defer_id NULL, segment_index, continuation_json, owned_json,
            binding NULL, idem_key NULL, hold_id NULL, request_hash NULL, sent_at NULL,
            created_at)                                 -- deleted when the flow or arm is aborted
    -- continuation_json is a stack of frames (function, segment, live values), ADR-0033
holds(id, kind, account_id, binding NULL, idem_key NULL, amount_minor, deposited_minor,
      state, expires_at, version)                      -- kind ∈ {hold, collection}
defers(id, invocation_id, defer_id, state, arm NULL, segment_index, next_run_at, until_at,
       lease_until, version)                           -- state ∈ {scheduled, running, done}
idem_keys(binding, key, hold_id, request_hash, response_json, created_at,
          PRIMARY KEY (binding, key))
deposits(id, binding, rail_ref, currency, amount_minor, hold_id NULL, unattributed_id NULL,
         received_at, UNIQUE (binding, rail_ref))
suspense(id, currency, amount_minor, origin_tx_id, escalation_id, destination NULL, status)
unattributed(id, binding, currency, amount_minor, deposit_id, destination NULL, status)
escalations(id, kind, ref_id, payload_json, status, evidence_kind NULL, evidence_ref NULL,
            approver_1 NULL, approver_2 NULL, created_at, resolved_at NULL,
            UNIQUE (evidence_kind, evidence_ref))
    -- evidence_kind ∈ {final_status, statement_line, deposit, never_sent, internal_origin}
journal(seq, prev_hash, hash, kind, payload_json, created_at)
```

Invariants enforced by DB constraints where possible: sum of entries per tx = 0; hold state
transitions via a `CHECK` + trigger; `deposited_minor ≤ amount_minor` for collections; one
resolution per deposit or statement line (the `UNIQUE` on `escalations`); `approver_2 ≠
approver_1`; only `collection` accounts have a `binding` (ADR-0025).

## 3. Defer execution contract

0. **Write-ahead (ADR-0023, ADR-0025).** Before any rail request, the hold's `Pending` state,
   the idempotency key and the request hash are written in one transaction, as a checkpoint
   with its segment index. A crash after that point is resumed by status or lookup, never by
   a new request, even if the request was never transmitted.
1. `schedule` writes a `defers` row inside the same DB transaction as the hold state. From
   then on the scheduler, not the flow, owns the captured values.
2. A worker polls rows where `next_run_at <= now` and acquires a lease.
3. It calls `rail.status(probe)`. On `Committed`/`Aborted`, it runs the **first segment** of
   the arm and, in the same transaction, moves the row to `running` with the arm and segment
   index 1 (ADR-0025). Later segments advance the segment index; the last one marks the row
   `done`. On `Unknown`, reschedules at `now + every`.
4. If `now >= until_at`, runs the `Timeout` arm the same way. `until_at` is always finite
   (N0206), and is clamped to the request's `sent_at + idempotency_retention` (journaled).
5. Crash safety: lease expiry lets another worker resume; state `version` prevents double
   execution. A `running` row resumes its arm from the last checkpoint, never from the
   start: each arm is segmented and checkpointed like a flow (ADR-0024, ADR-0025).

## 4. Configuration

```ts
const rt = createRuntime({
  ledger: postgresLedger(pool),
  rails: { MTN_MoMo: mtnClient({ baseUrl, apiKey }) },
  scheduler: { workers: 4 },
  journal: { merkle: true },
});

// Host retries reuse the invocation id: the flow runs once (ADR-0025).
const result = await rt.invoke("p2p", args, { invocationId: req.headers["idempotency-key"] });
```

## 5. Tests

Each runtime has unit tests plus a **conformance suite** (shared JSON scenarios in
`runtime/conformance/`) that all three host runtimes must pass identically.
