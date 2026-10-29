# 07 — Runtime Libraries

Generated code depends on a small runtime per host: `runtime/ts` (`@nolos/runtime`),
`runtime/kotlin`, `runtime/go`. The runtime is intentionally thin; all safety comes from the
compiler. The runtime must never contain business logic.

## 1. Components

| Component | Responsibility |
|---|---|
| `Amount`, `Money` | Immutable integer minor units + currency + scale; checked arithmetic; formatting for screens/SMS |
| `Ledger` interface | `reserve`, `post`, `void`, `expire`, `credit`, `debit`, `balance`, `transaction(fn)`. Collection accounts are flagged: every operation except an internal-custody `post` and `settle` refuses them, so a host cannot pass one as a `Wallet` (`01` §11). Each rail binding has its own collection account (`nolos.toml`, ADR-0023). `settle(K, m)` requires `0 < m ≤ W(K) − owed(K)`, where `owed(K)` is every `Collection` of that binding in `Pending` or `Escalated` and not yet resolved by a human, whatever the rail's outcome (ADR-0022) |
| Rail-report checker | Under assumptions A1 and A1′ (`01` §4), a report that contradicts a final one (e.g. success after a final abort, or after `abort_final_after`) is journaled and sent to the `EscalationQueue` as a reconciliation exception. For adapters with `aborts_final = false`, non-final failures are delivered to programs as `Unknown`. A commit for an amount other than the hold's is journaled, opens a reconciliation exception, and is delivered as `Unknown`, never `Committed`; the hold itself is left to the program, and `owed(K)` counts the larger of the two amounts (ADR-0023) |
| Ledger adapters | `PostgresLedger` (double-entry tables, provided migrations), `TigerBeetleLedger`, `FormanceLedger` |
| `Rails` registry | Loads generated rail clients; HTTP, auth, callbacks, signature verification |
| `DeferScheduler` | Durable timers for `defer reconcile`; stores state in the ledger DB (outbox table); at-least-once wake-up, exactly-once arm execution via a per-defer lease + state version. It owns the values a defer captured: a later flow stop does not escalate them, and expiry never touches them (ADR-0023) |
| `Journal` | Append-only, hash-chained audit log; optional Merkle root export |
| `EscalationQueue` | Persists escalated holds/probes and reconciliation exceptions for human review; exposes a list/resolve API. Resolving an escalated `Collection` as *received* moves its amount from the collection account to a named account (journaled); as *not received* it closes it. Either way it leaves `owed(K)` (ADR-0023) |
| `Clock` | Injectable (real / simulated) |
| `Notifier` | SMS/push abstraction (Africa's Talking, Twilio, etc. via plugins) |

## 2. Postgres reference schema (outline)

```
accounts(id, currency, scale, owner_ref, created_at)
entries(id, tx_id, account_id, amount_minor, direction, created_at)    -- double-entry
holds(id, account_id, amount_minor, state, expires_at, version)
defers(id, flow, defer_id, state_json, next_run_at, until_at, lease_until, version)
journal(seq, prev_hash, hash, kind, payload_json, created_at)
escalations(id, kind, ref_id, payload_json, status, created_at, resolved_by)
idem_keys(key, rail, request_hash, response_json, created_at)
```

Invariants enforced by DB constraints where possible (sum of entries per tx = 0; hold state
transitions via a `CHECK` + trigger).

## 3. Defer execution contract

0. **Write-ahead (ADR-0023).** Before any rail request, the hold's `Pending` state, the
   idempotency key and the request hash are written in one transaction. A crash after that
   point is resumed by status or lookup, never by a new request.
1. `schedule` writes a `defers` row inside the same DB transaction as the hold state. From
   then on the scheduler, not the flow, owns the captured values.
2. A worker polls rows where `next_run_at <= now` and acquires a lease.
3. It calls `rail.status(probe)`. On `Committed`/`Aborted`, it runs the arm function and marks
   the row done **in one transaction**. On `Unknown`, reschedules at `now + every`.
4. If `now >= until_at`, runs the `Timeout` arm. `until_at` is always finite (N0206).
5. Crash safety: lease expiry lets another worker resume; state `version` prevents double
   execution.

## 4. Configuration

```ts
const rt = createRuntime({
  ledger: postgresLedger(pool),
  rails: { MTN_MoMo: mtnClient({ baseUrl, apiKey }) },
  scheduler: { workers: 4 },
  journal: { merkle: true },
});
```

## 5. Tests

Each runtime has unit tests plus a **conformance suite** (shared JSON scenarios in
`runtime/conformance/`) that all three host runtimes must pass identically.
