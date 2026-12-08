# 08 — Rails, Adapters and the Simulator

A **rail** is any external system that moves money and may answer late or not at all:
an MNO wallet API, a switch, a bank, an aggregator.

## 1. Adapter definition (`*.rail.nolos`)

Adapters are declared in a restricted dialect (`02` §7.2, ADR-0037) that describes operations,
their outcome semantics and their protocol: what to send, and how to read the answer. The
built-in adapters live in `rails/` and are embedded in the compiler; the three blocks below are
those files, byte for byte (a test checks it). An error in a built-in is an internal compiler
error. `Aggregator_Generic` is built in (ADR-0045).

**A package's own adapter files (ADR-0062).** `nolos.toml` lists them, relative to itself:
`[rails] adapters = ["rails/gsma_cm.rail.nolos"]`. A program imports one by its file name,
`import rails::gsma_cm`. Such a file goes through the same loader and checks as the built-ins,
and its errors are the package's, with spans in the file. It may not take a built-in's import
path or a name already used (N0921, N0920), and a file that cannot be read is N0922. Its
client is `rails/<stem>.ts`. The pilot copies the built-in GSMA file under its own name
(`GsmaMM_v1_2_CM`) with the operator's timeouts and finality windows. A binding's base URL,
secrets and callback URL are never in `nolos.toml`: they are given to `connect()` at
deployment (ADR-0062 D3).

```nolos
/// A generic payment aggregator (PawaPay or Paystack style: create, then a callback or a status):
/// `import rails::aggregator` (`08` §1, ADR-0045). Our key is the aggregator's id for the request.
adapter Aggregator_Generic {
  idempotency = reject // a repeated id is refused (409): delivered as Unknown, no lookup
  async = callback | poll
  timeout = 5s
  aborts_final = true // a reported failure is final (ADR-0022)
  not_found_final_after = 120s // a lookup "not found" this long after the request is final (A4)
  idempotency_retention = 30d // how long the aggregator remembers an id

  op payout(hold: Hold<C, h>, to: Msisdn, key: IdemKey) -> Outcome<h>
    custody = outbound // Committed: the funds have left through the aggregator
    http POST "/payouts"
    status GET "/payouts/{key}"
    lookup GET "/payouts/{key}" // id = key: key-addressable (ADR-0025)
    request {
      id: key,
      amount: hold.amount,
      currency: hold.amount.currency,
      recipient: { type: "MSISDN", address: to },
    }
    response {
      status = $.status,
      reference = $.providerReference,
      key = $.id, // our key, echoed: an answer about another request is Unknown
      amount = $.amount,
      reason = $.failureReason,
    }
    map_state {
      "COMPLETED" => Committed,
      "FAILED" => Aborted,
      "ACCEPTED" => Unknown,
      "SUBMITTED" => Unknown,
      "ENQUEUED" => Unknown,
      _ => Unknown,
    }

  op charge(c: Collection<R, C, h>, payer: Msisdn, key: IdemKey) -> Outcome<h>
    custody = internal // Committed: the funds are deposited in our collection account
    http POST "/charges"
    status GET "/charges/{key}"
    lookup GET "/charges/{key}" // id = key: key-addressable (ADR-0025)
    request {
      id: key,
      amount: c.amount,
      currency: c.amount.currency,
      payer: { type: "MSISDN", address: payer },
    }
    response {
      status = $.status,
      reference = $.providerReference,
      key = $.id,
      amount = $.amount,
      reason = $.failureReason,
    }
    map_state {
      "COMPLETED" => Committed,
      "FAILED" => Aborted,
      "ACCEPTED" => Unknown,
      "SUBMITTED" => Unknown,
      "ENQUEUED" => Unknown,
      _ => Unknown,
    }
}
```

```nolos
/// GSMA Mobile Money API v1.2 (subset): `import rails::gsma` (`08` §1, ADR-0037).
adapter GsmaMM_v1_2 {
  idempotency = reject // a duplicate correlation id is rejected: delivered as Unknown
  async = callback | poll
  timeout = 3s // worst-case synchronous latency per call (G4, M5)
  max_status_polls = 20
  aborts_final = true // a reported failure is final (ADR-0022)
  not_found_final_after = 60s // a lookup "not found" this long after the request is final (A4)
  idempotency_retention = 7d // how long the rail remembers a correlation id
  key_header = "X-CorrelationID" // the idempotency key travels as a header

  op debit(c: Collection<R, C, h>, payer: Msisdn, key: IdemKey) -> Outcome<h>
    custody = internal // Committed: the funds are deposited in our collection account
    http POST "/transactions/type/merchantpay"
    status GET "/requeststates/{serverCorrelationId}"
    lookup GET "/responses/{key}"
    request {
      amount: c.amount,
      currency: c.amount.currency,
      debitParty: [{ key: "msisdn", value: payer }],
      creditParty: [{ key: "walletid", value: "collection" }],
    }
    response {
      status = $.status,
      reference = $.objectReference,
      amount = $.amount,
      reason = $.errorReason,
      serverCorrelationId = $.serverCorrelationId,
    }
    map_state { "completed" => Committed, "failed" => Aborted, "pending" => Unknown, _ => Unknown }

  op credit(hold: Hold<C, h>, to: Msisdn, key: IdemKey) -> Outcome<h>
    custody = outbound // Committed: the funds have left through the rail
    http POST "/transactions/type/disbursement"
    status GET "/requeststates/{serverCorrelationId}"
    lookup GET "/responses/{key}"
    request {
      amount: hold.amount,
      currency: hold.amount.currency,
      debitParty: [{ key: "walletid", value: "disbursement" }],
      creditParty: [{ key: "msisdn", value: to }],
    }
    response {
      status = $.status,
      reference = $.objectReference,
      amount = $.amount,
      reason = $.errorReason,
      serverCorrelationId = $.serverCorrelationId,
    }
    map_state { "completed" => Committed, "failed" => Aborted, "pending" => Unknown, _ => Unknown }
}
```

```nolos
/// Mojaloop FSPIOP v1.1 (subset): `import rails::mojaloop` (`08` §1, ADR-0037).
adapter Mojaloop_FSPIOP_v1_1 {
  idempotency = replay // a duplicate POST re-sends the same callback
  async = callback
  timeout = 2s
  not_found_final_after = 30s
  idempotency_retention = 30d

  op transfer(hold: Hold<C, h>, payee: Msisdn, key: IdemKey) -> Outcome<h>
    custody = outbound
    http POST "/transfers"
    status GET "/transfers/{key}"
    lookup GET "/transfers/{key}" // transferId = key: key-addressable (ADR-0025)
    request {
      transferId: key,
      payee: { partyIdInfo: { partyIdType: "MSISDN", partyIdentifier: payee } },
      amount: { amount: hold.amount, currency: hold.amount.currency },
    }
    response {
      status = $.transferState,
      reference = $.transferId,
      key = $.transferId, // our key, echoed: an answer about another transfer is Unknown
      amount = $.amount.amount,
    }
    map_state {
      "COMMITTED" => Committed,
      "ABORTED" => Aborted,
      "RECEIVED" => Unknown,
      "RESERVED" => Unknown,
      _ => Unknown,
    }
}
```

**The HTTP mapping (ADR-0037).**
- `request { … }` is a JSON template. It may only use the operation's parameters, a hold's
  `amount` (sent as a decimal string in major units, at the currency's exponent) and
  `amount.currency`, and constants (**N0914**). `key_header` sends the key as a header.
- `response { … }` maps dotted paths (`$.a.b`, no filters or indexes, N0913) in the answer.
  `status` and `reference` are required (**N0912**); `amount`, `reason` and `key` are optional;
  any other name is a capture, usable as a `{name}` placeholder in `status`. `key` is the rail's
  echo of the idempotency key: an answer that maps it must carry exactly the request's key.
- **An answer about another request is `Unknown` (ADR-0038):** a mapped `key` that differs from
  the request's, or a `reference` that differs from the one an earlier `Unknown` answer gave
  (the `HoldProbe` keeps it), never commits or aborts.
- `map_state` maps rail states to outcomes. The wildcard `_` may only map to `Unknown`
  (**N0911**).
- **Anything uncertain is `Unknown`, never `Aborted`:** a timeout or network error, a 5xx, a 409
  duplicate-key rejection, invalid JSON, a missing field, an unmapped state, an amount that does
  not parse exactly, and a committed amount other than the hold's. Only a mapped `Aborted`
  state aborts.
- Amounts in answers are decimal strings in major units, parsed exactly to minor units: a sign,
  an exponent, a separator or more decimals than the currency has is not an amount.
- `nolos build` writes `rails/<file>.ts` for each adapter a package uses: a typed client over
  `HttpRail` (`07`). It sends the request once, and never again (ADR-0039): under `replay` and
  `reject` alike, recovery is only by the adapter's own `lookup` under the same key. After a
  timeout, a network error or a 5xx it asks `lookup` once, and `p.status()` asks it too; any
  further polling is the program's `defer reconcile`. `idempotency` only says how a duplicate
  submission reads: under `reject`, a 409 is `Unknown`. Callbacks are M4. `timeout` is the
  worst-case latency of one call: G4's budgets cost a call `2 × timeout` (the request and its
  one lookup) and a `status` one timeout (ADR-0051). A binding may tighten it,
  `rail X : Adapter { timeout = 1500ms }`, never loosen it (N0918). The package's generated
  `rails/bindings.ts` exports each binding's timeout, and `connect(binding, options)` uses it
  unless `options.timeoutMs` is given. A binding's `idempotency` and `async` are not used yet
  (N0919 when they differ from the adapter's).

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
- `aborts_final = false` requires `abort_final_after = D` (**N0904**);
- every operation declares a **key-addressable** `lookup`: its path uses `{key}` and no other
  placeholder, with "not found" as a defined answer (**N0905**, ADR-0025);
- the adapter declares `not_found_final_after = D` and `idempotency_retention = D`
  (**N0906**, ADR-0025).
- a `map_state` wildcard maps only to `Unknown` (**N0911**); a response maps `status` and
  `reference` (**N0912**); a request uses only parameters and constants (**N0914**);
- anything else malformed is **N0913**: a syntax error, a non-dotted path, an unknown or
  repeated setting or clause, a missing `idempotency`, `async`, `http` or `map_state`, an
  operation named `expect`, `status` or `collection`, a hold that is not the first parameter,
  not exactly one `IdemKey`, or an unknown placeholder (ADR-0037).

**FX rates (ADR-0033).** A rate source is either `remote` (the default) or `local`. A remote
rate may be a network wait, so `fx::quote` ends the segment with a checkpoint. A local one, read
from the ledger's own rate table, does not. No FX adapter exists: the setting will be
`[fx] rate_source` in `nolos.toml`, and it is in the Post-M5 backlog (ADR-0062 D19/D20). Until
then every quote has a checkpoint.

**Abort finality (ADR-0022).** Agreement with the rail rests on assumption A1 (`01` §4): a
rail's reports agree with one fate that never changes once final. An adapter declares
`aborts_final`:
- `true` (default): a reported failure is final;
- `false`: the rail may report a failure and succeed later. The adapter must declare
  `abort_final_after = D` (N0904). The runtime delivers a non-final failure as `Unknown(p)`.
  Reconciliation reports `Aborted` only when the failure is final, that is when `D` has
  elapsed since the first failure report (time only: the dialect marks no status final, and
  there is no runtime-wide default, ADR-0062 D6). Otherwise the block reaches `Timeout`.

  How the runtime does it (ADR-0064, P1.2):
  - The generated spec carries `abortFinalAfterMs`. `connect()` needs `aborts`, where the
    first failure report of each key is kept (`ledgerAborts(ledger, journal, clock)`); without
    it, it throws, naming the binding.
  - The first report is written once on the key (`idem_keys.first_abort_at`) and journaled as
    `abort_reported { binding, key, holdId, at }` in the same transaction, so a restart does
    not restart the clock. Each later report, by a request, `p.status()`, the scheduler or a
    resolution, is measured from it.
  - An `until` that comes before the failure is final is not an error (ADR-0062 D7). The row
    reaches `Timeout` and escalates, which is correct, only slower. The scheduler journals
    `until_before_abort_final { defer, deferId, binding, key, until, abortFinalAt }` when it
    does, so a pilot can tune its `until`s.

**A rail that contradicts a final answer (P1.4, ADR-0065).** `connect()` also needs `reports`,
where every final answer a rail gives about a key is checked against the ledger
(`ledgerReports(ledger, journal, clock, pager)`). `p.status()`, the scheduler's polls and a
resolution's `final_status` lookup go through it, and callbacks (P1.3) will too.
- A report of `Committed` for a key whose hold is `Voided` or `Refunded`, or of `Aborted` for
  one whose hold is `Posted` or `Delivered`, opens a reconciliation exception with
  `cause = "rail_contradiction"` and detail `{ binding, key, final, reported, at }`. In the
  same transaction it is journaled as
  `rail_contradiction { binding, key, holdId, final, reported, at }`.
- No money moves. A person resolves it (ADR-0058), with the rail's statement line as
  evidence.
- It is recorded once per `(binding, key, reported fate)`. Its page is written to the outbox
  in the same transaction and sent after commit under `page:<escalation id>`. The scheduler
  sends a page a crashed process left, so the pager, which dedupes on the id, delivers it
  exactly once.
- A report on a hold that is not final yet is the normal answer, and records nothing.

**Request ids, placeholders and credentials (ADR-0072).**
- **`key_format = uuid_v4`.** The rail sees a UUID v4 derived from our key in `key_header` and
  in `{key}` in paths: the first 16 bytes of SHA-256(`"nolos-reference-id"` NUL key), version 4,
  variant `10` (`referenceId` in the runtime; vectors in `tests/vectors/reference_id.json`).
  The same key gives the same UUID, so a retry and a lookup after a restart name the same
  request. In bodies, `key` is still our key, which the rail echoes (MTN's `externalId`). Every
  operation's `request` must send it (N0925).
- **`undecided(<value>)`.** `timeout`, `aborts_final`, `abort_final_after`,
  `not_found_final_after` and `idempotency_retention` may hold a provisional value until the
  operator answers. The checker, the simulator and the client use it as written. The spec
  lists the settings as `undecided`, and a production `connect()` throws, naming the binding
  and each of them. Provisional values must be conservative.
- **Credentials per operation.** `connect()` takes `auth(op)`, called for every request and
  lookup, whose headers are merged over `headers`. A failure there sends nothing and is
  `Unknown` (`network`). `bearerToken({ url, user, password, headers, clock })` fetches a
  client-credentials token with `Basic(user:password)`, caches it until 60 s before
  `expires_in`, and shares one fetch between callers. A token is never logged. A 401 is not
  sent again (ADR-0039): it is `Unknown`, and the reconciliation looks the request up with a
  fresh token.
- **MTN MoMo Open API** (pilot phase 1): `examples/pilot/rails/mtn_momo.rail.nolos`,
  `MtnMomo_v1`.
  - Operations: `transfer` (Disbursement, `outbound`) and `requesttopay` (Collection,
    `internal`).
  - Request ids: `key_header = "X-Reference-Id"`, `key_format = uuid_v4`, and `externalId: key`
    in every request.
  - Callbacks: `callback_auth = url_token`, with `callback_header = "X-Callback-Url"`.
  - Answers: `SUCCESSFUL`, `FAILED` and `PENDING` map to `Committed`, `Aborted` and `Unknown`.
    The request's `202` with no body is `Unknown`.
  - Its timing and finality settings are `undecided` until MTN answers.
  - `deposit_evidence = lookup` (ADR-0073). A `SUCCESSFUL` from our own authenticated lookup of
    the `X-Reference-Id` records the collection's deposit, for the whole amount, under MTN's
    reference. The request's answer and callbacks never do. `reconcileCollections` compares
    each day's settled collections with MTN's record again, and opens a
    `collection_reconciliation` exception on any mismatch (`examples/pilot/host/reconcile.ts`).
  - `examples/pilot/host/mtn.ts` reads the credentials from environment variables: one
    subscription key, API user and API key per product, the target environment, the callback
    host and a callback secret. Each binding's secret is derived from that one.

**Callbacks (pilot precondition P1.3; ADR-0062 D8–D15, ADR-0068).**
- **Endpoint.** The runtime exports the handler `rt.callbacks.handle(binding, req)`.
  `@nolos/runtime` ships a `node:http` adapter, `callbackListener`, that mounts it at
  `POST|PUT /nolos/callbacks/<binding>`, one path per binding; a `url_token` binding's token is
  one more segment. The host owns the server and TLS.
- **The callback URL.** It comes from `connect()` (`callbackUrl`). An adapter that declares
  `callback_header = "X-Callback-URL"` sends it with each request; without that setting, the
  URL is registered with the rail out of band.
- **Reading a callback.** Each operation has a `callback { key = …, status = …, … }` block,
  read like `response`, through the operation's `map_state`. `key` and `status` are required,
  and `key` may come from a header (`header("X-CorrelationID")`). Every block of an adapter has
  the same `key`, and the blocks of one custody are the same, so the key and its hold's kind
  name the block (N0924). A callback without a key is refused (400).
- **Authentication.** `callback_auth` is one of:
  - `hmac_sha256(header = "…", timestamp = "…")`: lowercase hex HMAC-SHA256 of
    `<timestamp>.<body>` with `callbackSecret`, the timestamp in epoch seconds;
  - `jws(header = "…")`: a compact JWS with a detached payload, `RS256`, `PS256` or `ES256`,
    whose protected header names a `kid` in `callbackKeys` and an `iat`;
  - `mtls(header = "…")`: the TLS terminator puts the verified client identity in the header,
    and the runtime accepts the ones in `callbackClients`;
  - `url_token`, for a rail that signs nothing but calls back on the URL it was given (ADR-0071).
    Each request's URL ends with a token derived from `callbackSecret`, the binding and the key,
    so it is secret per transaction and the same for a retry. The handler compares it, in
    constant time, with the token for the key the callback names. It needs `callback_header`
    (N0923). It authenticates the URL, not the body, so such a callback only wakes its key's
    reconciliation and is never evidence: it never causes a deposit lookup;
  - `none`, accepted only under `@test` and the simulator;
  - `undecided`, a placeholder until the operator answers.
  - Secrets come from `connect()`, and comparisons are constant-time.
  - A failure answers 401, is journaled as `callback_rejected { binding, reason }`, and
    changes nothing.
  - In production, `connect()` throws, naming the binding and the setting, for an `undecided`
    setting, for `none`, for a scheme without its credentials, and for `callback_header`
    without `callbackUrl`. Tests and simulator hosts pass `testing: true`.
- **Credentials per binding.** Two bindings must not share a callback secret, signing key or
  client identity: a callback signed for one would be accepted by the other (ADR-0069).
- **Replay protection.** A durable `callback_events` dedupe (migration `0013`) covers every
  auth method; a repeat answers 200 and is journaled `callback_repeated { binding, key }`. A
  5-minute skew window (`callbackSkewMs`) on the signed timestamp applies to `hmac_sha256` and
  `jws`, not to `mtls` or `url_token`.
- **What a callback changes.** It is a hint, never evidence:
  - recording it makes its key's scheduled reconciliation due now, in the same transaction,
    and the adapter's `lookup` decides;
  - one that contradicts a final answer causes one lookup, which goes to the report log;
  - a deposit is recorded only from an authenticated callback (not `url_token`) that a lookup
    confirms;
  - an event recorded but not acted on, after a crash, is acted on by the scheduler's next pass.
- **Answers to the rail.**
  - 200 once recorded (or a repeat), and 200 for an unknown key (journaled
    `callback_unknown_key`);
  - 401 for a failed check;
  - 400 for an unreadable body or no key;
  - 404 for a binding with no callbacks.
- **Early callbacks.** A callback that arrives before the request's own answer is only
  recorded, and a later `defer` row of its key is due at once (D15).
- **The pilot adapter** leaves `callback_auth` and `callback_header` `undecided`, marked
  `TODO(operator)`, so the pilot cannot start in production until the operator answers.

**A1′ (time-based finality, ADR-0023).** A rail with `aborts_final = false` never commits more
than `abort_final_after` after reporting a failure. A commit later than that breaks A1′: the
runtime journals it and escalates it as a reconciliation exception, because the program may
already have voided the hold.

**Committed amount (ADR-0023).** A commit for an amount other than the hold's is never
delivered as `Committed`. The runtime journals it, opens a reconciliation exception and
delivers `Unknown`; the program reaches `Timeout` and escalates the hold. For a `Collection`,
`owed(K)` counts the larger of the expected and reported amounts until a human resolves it.

**Lookup, "not found" and retention (ADR-0025).** After a crash a checkpointed request is
never resent: the runtime asks `lookup` (or `status`) under the key.
- "Not found" less than `not_found_final_after` after the checkpoint is `Unknown`: the request
  may still be in flight.
- After that it is final as **never received** (assumption A4, `01` §4): still `Unknown` to
  the program, which reaches `Timeout` and escalates, and "never sent" evidence for the human
  who refunds it. The runtime records it once on the key and journals `never_received`
  (ADR-0044 decision 8).
- A reconciliation never runs past `idempotency_retention` after the request: the runtime
  clamps `until` and journals the clamp, since the rail's answers about the key stop meaning
  anything after that.
- A rail's **duplicate-key rejection** (GSMA with `idempotency = reject`) means the rail has
  the key: it is delivered as `Unknown`, never `Aborted`, and resolved by lookup.

**Custody.**
- `custody = outbound`: on `Committed` the funds have left through the rail, and
  `post(receipt)` returns `()`.
- `custody = internal`: on `Committed` the rail has deposited the funds into the rail
  binding's collection account in our ledger, and `post(receipt)` returns them as `Money`.
  **Deposits are events** (ADR-0025): `Deposit(binding, rail ref, amount)`, recorded from
  callbacks, statement imports or account notifications, separately from outcome reports.
  Only deposits credit the collection account. A collection counts up to its expected
  amount, and the runtime delivers `Committed` only when the report says committed and the
  recorded deposit equals that amount; a mismatch is a reconciliation exception.
  The hold for such an operation comes from `R::expect(amount, expires = D)`, on the same
  binding `R`: it records the *expected* amount on the collection account and reserves
  nothing from the payer. `void(abort)` cancels the expectation.

**Collection accounts** (`01` §11). Each rail binding has its own collection account,
configured in `nolos.toml`, not in the adapter, so two bindings of one adapter (e.g.
`MTN_MoMo` and `Orange_Money` on `GsmaMM_v1_2`) never share one (ADR-0023). The runtime keeps
one sub-account per currency under it (ADR-0025):

```toml
[rails.Orange_Money]
collection_account = "collections:orange"
```

A program sees `R::collection` as a `CollectionAccount` with no money operations (N0307).
The runtime may **settle** a collection account outside flows, e.g. sweep it to a bank
account. Settlement withdraws at most `W(K) − owed(K) − U(K)`, where `owed(K)` is every collection
of that binding in `Pending` or `Escalated` and not yet resolved by a human, **whatever the
rail's outcome** (ADR-0022). So every `post` on an internal-custody hold can always be paid,
and the runtime never needs to know an outcome the rail has not reported.

**Deposits are matched by key (ADR-0049).** A deposit event carries the idempotency key of the
request it settles, and counts only for the open collection sent under that key on that binding.
An adapter's callback must pass the key (or the correlation id the rail echoes it as); a deposit
without one is unattributed. Matching by amount, order or any other guess is never done.

**Unattributed deposits (ADR-0024, ADR-0025).** A deposit with no key or one that matches no open collection, the
part of a deposit above its collection's expected amount, and a deposit for a collection a
human already closed go to the binding's **unattributed** bucket `U(K)`, one record each.
`U(K)` is never settled automatically: a human releases each record in full, from rail
statements, to the destination configured for unattributed money in that currency.

**Probes and keys (ADR-0024).** A probe records the rail binding that issued it, so
`p.status()` always asks the right rail (`R::status(p)` across bindings is N0207). Each
idempotency key is bound to one hold (`01` §7, ADR-0025): another hold under the same key is
never sent, and host retries are deduplicated per flow invocation, not per key.

The compiler reads adapters for **types, latency, idempotency and custody**; the codegen reads
them to emit HTTP clients. Any field the compiler cannot statically validate (paths,
headers) is checked against an optional OpenAPI file.

## 2. MVP adapters (M3–M4)

1. `GsmaMM_v1_2` (MTN MoMo / Orange Money style)
2. `Mojaloop_FSPIOP_v1_1`
3. `Aggregator_Generic` (Paystack/PawaPay-style: create → webhook → status), built in (ADR-0045)

Internal transfers within our ledger use no adapter: `capture` then `credit` (`InternalLedger`
was removed, ADR-0024).

No adapter operation takes a `Pin`. A session checks a customer's PIN with the prelude's
`customer.verify_pin(pin)`, against the host's `Directory`, before it reserves anything
(ADR-0052).

## 3. Simulator (`nolos-sim`)

Executes Nolos IR directly with an in-memory ledger and scripted rails (ADR-0046). Its core
follows the TypeScript runtime's contracts (segments, resume by lookup, the outbox, the
scheduler, `DuplicateKey`, deposits, A4 evidence, the `until` clamp), reads each scripted answer
back through the adapter's mapping, and runs `crash_after(n)` as the TypeScript harness counts
it. The rest of the fault vocabulary below is prompt 35's.

**Sessions (ADR-0052).** The simulator plays a `session` with scripted inputs, one per input
step, and a scripted gateway: a step's screen is recorded, an input step's answer is the next
scripted input, and a step body runs as its synthetic flow under the binding's faults, so every
fault of the vocabulary applies to it. A step past its `within` ends the USSD session on the
simulated clock; a body that has started runs on, and its screen is sent by SMS through the
outbox. `Merchant::find` finds the fixture `test_merchant` under any code but `"0"`, and
`verify_pin` accepts any PIN but `"0000"`. No fault is added for sessions.

Fault vocabulary (CLI `--simulate` and `simulate()` in tests). Faults **compose by facet**, and
two faults on one facet are an error (ADR-0047 decision 7): the *answer* (`timeout`,
`http_5xx_but_done`, `duplicate_rejected`, `commit_amount`), the *fate* (`ok`, `fail`,
`late_success`, `late_failure`, `stuck_pending`, `not_found`, `late_success_after_abort`,
`lost_callback`), the *deposit* (`excess_deposit`, `deposit_mismatch`, `duplicate_callback`), the
*forgery* (`forged_callback`), the *process* (`crash_after`, `host_retry`) and the *program*
(`reuse_key`). `simulate(R, faults)`
sets them on binding `R`; `--simulate F1,F2` runs each test once per fault, added to every
binding. A request with no fault on its fate commits. The scripted rails keep a balance per
MSISDN, which `sim.balance(customer)` reads.

**A fault is applied or rejected, never ignored.** The flow, test and session runners check,
after a run, that each fault they were given changed something: a rail fault some request met
(a deposit fault needs a collection's committed request, so a payout rejects one), and
`crash_after(n)` a crash (past a run's last effect it never fires). Otherwise the run fails with
an error naming the fault and the runner. The durable runner (`run_case`, the soundness suite's)
rejects a process or program fault in a binding's set and a rail fault in the process set, and
the defer runner (the scheduler) a process or program fault left on a binding. The fixtures give
a `Sender` a USD wallet, and with FX rates fund the FX desk, so `remit` reaches its rail call.

| Fault | Behaviour |
|---|---|
| `ok` | immediate Committed |
| `fail(reason)` | immediate Aborted |
| `timeout` | no response within adapter timeout → Unknown. The rail has the request, whose fate facet decides it; one lookup follows (ADR-0039) |
| `late_success(after=D)` | Unknown now, status reports Committed after D |
| `late_failure(after=D)` | Unknown now, Aborted after D |
| `duplicate_callback` | callback delivered twice. On an adapter with `callback` clauses (ADR-0068), each callback is delivered twice, payouts included, and the runtime records it once. On every adapter, a collection's deposit event is delivered twice and recorded once (ADR-0025), and an outbound hold's late answer comes twice and runs no arm twice (ADR-0047) |
| `forged_callback(kind)` | someone other than the rail calls back (ADR-0069), on an adapter that authenticates its callbacks (`hmac_sha256`, `jws`, `mtls`, `url_token`: a token corrupted, derived with another secret, or another binding's); elsewhere it fails loudly. `"wrong_signature"`, `"wrong_key"` and `"other_binding"` send, when the rail receives the request, a callback claiming it committed, signed and corrupted, signed with a key the binding was never given, or signed with another binding's valid credentials; `"replay"` sends the rail's own callback again 6 minutes later with its original signature. Each is refused (401, `callback_rejected` with `bad_signature`, `unknown_signing_key` or `expired_timestamp`), except an `mtls` or `url_token` replay, which the dedupe stops and journals as `callback_repeated`. None is recorded, wakes a row, causes a lookup or moves money |
| `lost_callback` | callback never arrives; only polling works. The answer says "pending", no callback follows (ADR-0068), and only the program's `defer reconcile` learns the outcome |
| `stuck_pending` | status stays pending forever (exercises Timeout arm) |
| `http_5xx_but_done` | 5xx returned but rail committed (GSMA lookup case) |
| `crash_after(n)` | process crashes after n effects (committed segments and network steps; a fault of the TypeScript test harness until the simulator exists, ADR-0044); restart and resume flows and defers from their checkpoints. The run must end in the same ledger state, up to a renaming of hold names (generated ids), with the same rail effects, as without the crash, and no request is ever sent twice (ADR-0024, ADR-0025) |
| `excess_deposit(n)` | the rail deposits `n` more than the collection expected, or deposits for no open collection: the excess goes to `U(K)` and is not settled (ADR-0024) |
| `reuse_key` | the program reuses a key for another hold: never sent, `Aborted(DuplicateKey)` (ADR-0024) |
| `host_retry(n)` | the host re-invokes the flow `n` times with the same invocation id: the flow runs once and every retry gets its result (ADR-0025) |
| `not_found(after=D)` | the request is lost before the rail: lookup answers "not found"; past `not_found_final_after` it is final as never received; the program escalates and the hold can only be refunded (ADR-0025) |
| `duplicate_rejected` | the rail rejects a request as a duplicate key: delivered as `Unknown`, resolved by lookup (ADR-0025) |
| `deposit_mismatch(n)` | the rail reports a commit but deposits `n` (short, long or none), or deposits for an aborted collection: never `Committed`, reconciliation exception, excess to `U(K)` (ADR-0025) |
| `late_success_after_abort(after=D)` | the rail reports a failure, then commits after D. With `aborts_final = false` and D within `abort_final_after`, the program reconciles and settles correctly. Otherwise (`aborts_final = true`, or D past `abort_final_after`), A1 or A1′ is broken: the runtime must journal and escalate the contradiction (ADR-0022, ADR-0023). The runtime delivers the failure as `Unknown` until `abort_final_after` after its first report (ADR-0064), so a commit within it settles. The simulator reports a later commit as the rail breaking A1 or A1′ (the `rail honesty (A1)` invariant), not as the program's disagreement. The rail's report of it reaches the runtime, which opens one `rail_contradiction` exception and journals it once (the `contradiction escalated` invariant, ADR-0065) |
| `commit_amount(n)` | the rail commits, but for amount n instead of the hold's: delivered as `Unknown`, journaled, reconciliation exception (ADR-0023) |

The simulator checks the **soundness invariants** of `03-type-system.md` §9 after every
scenario, and fails loudly on violation:
- conservation per currency, including inbound deposits on collection accounts;
- agreement with the rail: a posted hold's rail committed it, for its amount, and a hold
  voided after a call was aborted;
- settlement within `W(K) − owed(K) − U(K)` for every rail binding and currency, and never
  of `U(K)`;
- only deposit events credit a collection account, and a collection never counts more than
  its expected amount (ADR-0025);
- no request is sent twice for one key, and a host retry never re-runs a flow (ADR-0025);
- each deposit or statement line justifies at most one resolution (ADR-0025);
- no orphan holds, also after a failed runtime assertion or an expiry abort;
- crash equivalence for `crash_after(n)` against the same run without the crash, up to
  renaming;
- totality.

Also exposed as an HTTP server, `nolos sim serve <files> [--port N]` (ADR-0050), so generated
code can be tested against the same scripted rails (differential testing). Each binding is
served at `/rail/<binding>` as its adapter describes it; `POST /scenario`, `POST /clock`,
`GET /next`, `GET /flows` and `GET /seen` load a scenario (with the simulator's own trace of
it), move the shared clock, and report what the rails saw. The deposits the rails make and the
reports they make by themselves (ADR-0065) come back in `POST /clock`'s `deposits` and
`reports`, and on rail answers in `x-sim-deposits` and `x-sim-reports`. TypeScript only until the Kotlin
and Go backends (M6, M7).
