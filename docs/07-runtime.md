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
| `Ledger` interface | Every ledger instruction of the IR (ADR-0034): `reserve`, `holdFunds`, `expect`, `markPending` (write-ahead), `post`, `void`, `capture`, `splitBy`, `credit`, `convert`, `absorb`, `escalate`, `expire`, `recordDeposit`, `settle`, `balance`, `state`, `transaction(fn)` (no `debit`, ADR-0024). Business failures are a `Result`; a misuse the compiler forbids throws `NolosInternalError`; a failed split throws `SplitFailed`. `InMemoryLedger` is the reference implementation: double-entry, atomic transactions that also undo used money and evidence. Collection accounts are flagged: every operation except an internal-custody `post` and `settle` refuses them, so a host cannot pass one as a `Wallet` (`01` §11). Each rail binding has its own collection account (`nolos.toml`, ADR-0023), with one sub-account per currency (ADR-0025). `settle(K, m)` requires `0 < m ≤ W(K) − owed(K) − U(K)`, per currency, where `owed(K)` is the expected amount of every `Collection` of that binding in `Pending` or `Escalated` and not yet resolved by a human, whatever the rail's outcome (ADR-0022, ADR-0025), and `U(K)` is the unattributed bucket. **Only deposit events credit `K`** (`recordDeposit(binding, railRef, amount, key)`, unique per `(binding, railRef)`); a report never moves money. A deposit counts **only** for the open collection whose request was sent under `key` on that binding (ADR-0049), up to its expected amount; the excess, a deposit with no key or a key naming no open collection, and deposits for closed collections become **unattributed records** in `U(K)` (ADR-0024, ADR-0025). The runtime never guesses a collection, such as the oldest open one. `convert` runs against the **FX desk account** (per currency, not a wallet), consumes the quote, and returns `Err` with the input money when the desk lacks the target currency, the quote has expired, or the amount exceeds its `max`. Escalated money moves to the per-currency **suspense account** in the same transaction as the escalation, as one **suspense record** |
| Invocations (ADR-0025, ADR-0040, ADR-0043) | `rt.invoke(flow, args, { invocationId })`, over `createRuntime({ segments, durable })` (`InMemoryDurable` or `PostgresDurable`). The invocation (id, flow, argument hash, IR hash) is recorded with a lease in the first segment's transaction, and each later segment's transaction writes the checkpoint (the frames, their live values, the pending step) or the result, as JCS-canonical JSON. A retry with the same id never runs a committed segment again: it returns the recorded result (sending any outbox entries a crash left first), waits while the lease is live, or, once it has lapsed, takes it over and **resumes from the last checkpoint**. A pending rail step's outcome comes from the adapter's lookup under its key, never a resend; a quote is asked again; a durable call starts its callee. Only when the recorded IR hash differs from the generated code's does it return `Interrupted`, after escalating every hold the run left `Reserved` or `Pending`, journaled as `invocation_interrupted` with both hashes. A failed split stops the run (`01` §5, ADR-0048): in the failing segment's transaction, everything it owns (its frames' and every caller frame's linear values: holds and collections still `Reserved` or `Pending` with their evidence, `Money` and `Remainder` to suspense, plain probes) is escalated with `{ reason: "split_failed", invocationId, holdId, state }`, one `split_failed` entry is journaled, and the invocation ends `aborted` with `{ tag: "Stopped", invocationId, reason: "split_failed", escalated }`, which a retry returns again; `rt.run` rejects with `FlowStopped`. The same id with different arguments fails with `InvocationMismatch`. A run whose lease was taken over stops with `LeaseLost` |
| Notification outbox (ADR-0043) | `rt.notify.sms` inside a segment writes an `outbox` row in the segment's transaction; after commit the dispatcher sends it with id `inv:<invocation>:<segment>:<index>`, or `defer:<row>:<segment>:<index>` for an arm, and marks it sent. Each row has exactly one owner, an invocation or a defer row (ADR-0044 decision 4). A `Notifier` dedupes by that id, so a crash between sending and marking never sends twice to the user |
| Key binding (ADR-0024, ADR-0025) | `idem_keys` binds `(binding, key)` on first use to one hold id. A key reused for another hold is never sent: `markPending` reports `"duplicate"` and does not bind it, the hold is `Pending` under the key, the segment journals `duplicate_key`, and the program receives `Aborted(DuplicateKey)`, also after a crash, without asking the rail (ADR-0044 decision 5). A resume of the same hold returns the original result, or the rail's current status (lookup or status) if the original was `Unknown`. A rail's own duplicate-key rejection is delivered as `Unknown`, never `Aborted` |
| Durable flows (ADR-0024, ADR-0025) | Flows and defer arms run as segmented state machines: one atomic ledger transaction per segment, a checkpoint (with its segment index) before each rail request, resume after a crash from the last checkpoint. **A checkpointed request is never resent**: it is resumed only by lookup or status. "Not found" is `Unknown` to the program, always. Once it arrives at least the adapter's `not_found_final_after` after the key's write-ahead, it is final as never received (A4): `rt.status` records it once on the key (`idem_keys.never_received_at`) and journals `never_received` in the same transaction, the "never sent" evidence a person refunds with (ADR-0044 decision 8). A `Reserved` hold that was never sent may expire; expiry aborts the owning flow atomically: the hold returns to its wallet, everything else the flow owns is escalated, and the flow's checkpoints are deleted (as for a failed split) |
| Rail-report checker | Under assumptions A1 and A1′ (`01` §4), a report that contradicts a final one (e.g. success after a final abort, or after `abort_final_after`) is journaled and sent to the `EscalationQueue` as a reconciliation exception. For adapters with `aborts_final = false`, non-final failures are delivered to programs as `Unknown`. A commit for an amount other than the hold's is journaled, opens a reconciliation exception, and is delivered as `Unknown`, never `Committed`; the hold itself is left to the program (ADR-0023). For a `Collection`, `Committed` is delivered only when the report says committed **and** the recorded deposit equals the expected amount; a deposit with an abort report, a commit with no deposit by `until`, or a short or long deposit is journaled and opens a reconciliation exception (ADR-0025). The check runs in the transaction of the segment the outcome is delivered to: a `Committed` without the whole deposit is delivered as `Unknown`, and `Ledger.exception(holdId, cause)` opens an `exception` escalation once per collection and cause (`committed_without_deposit`, `short_deposit`, `deposit_with_abort`, `no_deposit_by_until`), journaled as `deposit_mismatch` (ADR-0044 decision 6). The same **finality rule** (`aborts_final`, `abort_final_after`, the amount match, `not_found_final_after`) decides whether evidence offered to the `EscalationQueue` is final |
| Ledger adapters | `PostgresLedger` (`@nolos/runtime/postgres`, ADR-0035): the §2 schema and its migrations, every transaction `SERIALIZABLE` and retried on a serialization failure, through `pg` or PGlite. It passes the same conformance suite as `InMemoryLedger`, including a race of expiry against write-ahead. `TigerBeetleLedger`, `FormanceLedger` later |
| `Rails` registry | `nolos build` writes `rails/<file>.ts` for each adapter a package's bindings use: a `RailSpec` literal and `connect(binding, options)`, a typed client over the runtime's `HttpRail` (ADR-0037). The spec carries the adapter's `notFoundFinalAfterMs` and `idempotencyRetentionMs`, and the client exposes them as `finality` (ADR-0044 decision 7). The package's `rails/bindings.ts` exports `timeouts`, each binding's timeout in milliseconds (its own `timeout`, else its adapter's), and `connect` passes it to `HttpRail` as `timeoutMs` unless the host gives `options.timeoutMs`; each generated module also exports its own bindings as `bindings: Record<string, { timeoutMs }>` (ADR-0051). `HttpRail` sends the request template (amounts as decimal strings in major units, the key in `key_header` when the adapter has one), reads the dotted response paths, and maps the state through `map_state`. Anything uncertain is `Unknown`, never `Aborted`: a timeout or network error, a 5xx, a 409 duplicate-key rejection, invalid JSON, a missing field, an unmapped state, an amount that does not parse exactly (`parseMajor`), and a committed amount other than the hold's. A mapped failure from an adapter with `aborts_final = false` is `Unknown` (marked `abortFinalAt`) until `abort_final_after` after the key's first failure report, which `connect()`'s required `aborts` log (`ledgerAborts(ledger, journal, clock)`) records once on the key (`idem_keys.first_abort_at`) and journals as `abort_reported`; the spec carries `abortFinalAfterMs`, and the client's `finality` too (ADR-0064). `connect()` also requires `reports` (`ledgerReports(ledger, journal, clock, pager)`): every final answer `p.status()` gets is checked against the ledger, and one that contradicts the key's final hold (`Committed` on `Voided`/`Refunded`, `Aborted` on `Posted`/`Delivered`) opens one `rail_contradiction` reconciliation exception and journals `rail_contradiction { binding, key, holdId, final, reported, at }` in the same transaction, moves no money, and writes its page to the outbox in the same transaction (`Ledger.writePage`, an `outbox` row owned by the exception, migration `0012`). After commit `sendPages` sends it through the host's `Pager` under `page:<escalation id>`, which the pager dedupes on. The `DeferScheduler`, given the same `pager`, sends a page a crashed process left on its next pass, so each page is delivered exactly once (`Ledger.keyHold` reads the key's hold; ADR-0065). `p.status()` asks `lookup` under the key; a lookup 404 is `Unknown`, marked `notFound` for the A4 evidence below, and a committed amount other than the hold's is `Unknown`, marked `amountMismatch`: the deposit check opens a `commit_amount_mismatch` exception, once, and journals it (ADR-0023, ADR-0047 decision 5). A `HoldProbe` names its operation and its hold's amount, and keeps the rail's reference from an `Unknown` answer. An answer about another request is `Unknown`: a mapped `key` echo that is not the request's key, or a reference other than the one kept (ADR-0038). A request is never sent twice (ADR-0039): after a timeout, a network error or a 5xx, `HttpRail` asks the adapter's `lookup` once under the same key, with no loop; further polling is the program's `defer reconcile`. Callbacks (P1.3, ADR-0068): an adapter with `callback_auth` gets `callbackAuth`, `callbackUrl` and per-operation `callback` paths in its spec, and its client a `callbacks` reader. An adapter with `key_format = uuid_v4` gets `keyFormat` in its spec, and `HttpRail` sends `referenceId(key)` in `keyHeader` and `{key}` (ADR-0072). Settings written `undecided(<value>)` are listed in the spec's `undecided`, and a production `connect()` throws, naming the binding and each of them. `connect()` takes `auth(op)`, per-operation headers for every request and lookup (a failure there is `Unknown`, nothing sent); `bearerToken(…)` is a cached, single-flight client-credentials token for it. `connect()` takes `callbackSecret` (`hmac_sha256`, and `url_token`'s per-transaction tokens, `urlToken(secret, binding, key)`, sent as one more segment of the callback URL: ADR-0071), `callbackKeys` (`jws`, by `kid`), `callbackClients` (`mtls`), `callbackSkewMs` (5 minutes by default), `callbackUrl` (sent in `callback_header` when the adapter has one) and `testing`; without `testing: true` it throws, naming the binding and the setting, for an `undecided` setting, for `none`, for missing credentials and for a header URL mode without `callbackUrl`. `rt.callbacks.handle(binding, { method, path, headers, body })` checks the signature (401, `callback_rejected { binding, reason }`), reads the body and the key (400), answers 200 for an unknown key (`callback_unknown_key`), and otherwise records the event with `DeferStore.recordCallback`, which dedupes it on `(binding, key, status, reference, sha256(body))` (a repeat answers 200 and is journaled `callback_repeated { binding, key }`, ADR-0069) and makes the key's scheduled rows due now in the same transaction; a row inserted under a key with a recorded event is due at once (D15). Acting, after the answer, makes only lookups: one for a callback contradicting a final hold (its answer goes to the report log), and one for an authenticated `Committed` callback of a collection (never `url_token`'s, which only wakes rows) whose deposit is not recorded (`Ledger.depositRecorded`), recording the deposit only if the lookup confirms it. `markCallbackActed` follows; the scheduler's pass acts on what a crash left (`rt.callbacks.resume`). On an adapter with `deposit_evidence = lookup` (ADR-0073), the client has `depositEvidence: "lookup"`. A `Committed` receipt from the scheduler's own lookup records the collection's deposit in the arm's transaction (`recordDeposit`, whole amount, under the rail's reference or `lookup:<key>`, only when none is recorded). A direct `Committed` without a deposit stays `Unknown`, with no `committed_without_deposit` exception. `Ledger.settledCollections(binding, from, to)` lists posted collections by when their deposit was recorded. `reconcileCollections(…)` asks the rail's record (a host report, or the lookup again) for each one: a mismatch opens one `collection_reconciliation` exception and journals `collection_reconciliation_mismatch`, and `Unknown` is reported unconfirmed. `callbackListener(rt.callbacks)` is the `node:http` adapter at `POST|PUT /nolos/callbacks/<binding>[/<token>]`, refusing bodies over 1 MB (413) |
| `DeferScheduler` | Durable timers for `defer reconcile`, one core over a `DeferStore` (`PostgresDeferStore`, `InMemoryDeferStore`, ADR-0044); arms run through the dispatcher as segments, over their row; at-least-once wake-up, exactly-once arm execution via a per-defer lease + state version. The arm's first segment commits with the row's move to `running`; a resumed arm continues from its last checkpoint and never restarts (ADR-0025). `until` is clamped to the request's send time plus `idempotency_retention`, and each clamp is journaled. It owns the values a defer captured: a later flow stop does not escalate them, and expiry never touches them (ADR-0023) |
| `Journal` | Append-only, hash-chained audit log: each entry is the SHA-256 of the RFC 8785 (JCS) canonical JSON of `{ seq, prevHash, kind, payload, createdAt }`, from a `prevHash` of 64 zeros, so the Kotlin and Go runtimes reproduce the same hashes. A `bigint` is a decimal string, a `number` must be a safe integer, an `Amount` is `{ currency, minor, scale }`. Merkle root export later (ADR-0034) |
| `EscalationQueue` | `list`, `show`, `resolve` and `approve` over a `ResolvingLedger` (`InMemoryLedger`, `PostgresLedger`), with the rail clients, the host's `StatementSource` and `nolos.toml`'s `[escalation]` policy (ADR-0058). It lists escalated holds, collections, probes, suspense records, reconciliation exceptions and unattributed records (`u<id>`). `resolve({ target, evidence: { kind, ref }, expect, approver })`: **the evidence decides the outcome**, and an outcome other than `expect` is refused (`ResolutionRefused`, with a code), so nothing moves. Evidence is named by reference, never typed: `final_status` (`binding#key`: the runtime asks the lookup now), `statement_line` (`binding#lineRef`, read from the host's statements), `never_sent` (`binding#key`: the A4 record, recorded now if the rail's "not found" is final; or `hold:<id>`: no write-ahead, or `DuplicateKey`), `deposit` (`binding#railRef`) and `internal_origin` (`<origin tx>:<escalation>`). The key must be bound to the escalated hold by its write-ahead, and the evidence final under the **finality rule** (`aborts_final`, `abort_final_after` timed from the line or the write-ahead, the amount match, `not_found_final_after`). Outcomes: an outbound `Hold` is *delivered* (to `outbound:<binding>`), *partially delivered* (`n′ < n` out, the rest back to its source, `n′` from the rail's `committedAmount` or a statement line; a commit above `n` is delivered and journaled as `rail_dispute`) or *refunded* (failure or never sent; a `DuplicateKey` hold only refunded): `Delivered` or `Refunded`. An escalated `Collection` is *received* (its **recorded deposit**, from `K` to the `collection_received` destination) or *not received*: `Resolved`, out of `owed(K)`; a deposit with failure evidence is refused. A suspense or unattributed **record** is released **in full** to its kind's destination in `[escalation.destinations]`, never an approver's choice; a missing one is refused, and N0909 in config validation. A probe or exception is *closed*, an exception only once its hold is resolved. **One resolution per piece of evidence** (the `resolutions` table). Above `second_approver_above` for the currency, **per record**, `resolve` stores a proposal that moves nothing, and `approve` by a different person validates the evidence again and applies it. Each resolution is one ledger transaction with its `escalation_resolved` journal entry; a retry with the same evidence returns the record. An escalated collection is still open: a deposit for it counts, and one after the close goes to `U(K)` (ADR-0024). `nolos escalations list|show|resolve|approve --host <module.js>` runs this API through `@nolos/runtime/cli`: the host module exports `escalations(policy)`, returning `{ queue, identity() }`, and the command reads the policy from `nolos.toml`. It never accepts a typed status, amount, destination or approver |
| `Runtime` (ADR-0036) | What generated code reaches through `rt`: `ledger`, `journal`, `clock`, `rails` (one `RailClient` per binding, typed by the module's `Rails`), `fx` (`FxSource`), `notify` (`Notifier`), `defers` (`DeferScheduler`, or `InMemoryDefers` in tests), `checkpoints`, `accounts`, `directory` (`Directory`), `locale`; `session(name, gateway, opts)` over the generated `sessions` tables given to `createRuntime({ sessions })`; `status(probe)` asks the probe's binding; `withLedger(tx)` gives a transaction's handle. Helpers: `requestHash`, `journalValue` (a `Pin` throws), `storedProbe`, `idemNew`, `idemFrom` (`k:` and the first 32 hex characters of sha256(JCS(journalValue(v))), ADR-0050), `idemDerive` (`k/` and the same digest of `v`; test vectors in `tests/vectors/idemkey.json`), `msisdn`, `mapAsync`, `equal`, `holdNumber`. `Msisdn` and `IdemKey` are branded strings; `Customer` (`msisdn`, and `wallet`, the subscriber's wallet in our ledger, ADR-0067), `Merchant`, `Agent` and `Sender` readonly objects |
| Sessions (ADR-0052) | Each generated `session` is a state machine run by `rt.session(name, gateway, { sessionId, customer })` over a host's `UssdGateway`: `ask(screen, timeoutMs)` shows a prompt and resolves with the subscriber's text or `undefined` on timeout, and `end(screen)` closes the session with a last screen. The runtime parses each input to its step's type (a bad input asks again within the same budget), binds `customer` and `key = idemFrom(sessionId)`, and runs each step body as invocation `ussd:<session id>:<step>` of its synthetic flow `<Session>$<step>` when the runtime has a durable store (else directly), with any `Pin` passed in memory: the invocation's argument hash counts it as `<pin>`, and nothing records it. A step past its `within` ends the USSD session; a body that has started runs on, as a flow would, and its screen is written to the outbox by the body's final segment, in that segment's transaction, as the invocation's final note (`rt.invoke(…, { invocationId, note })`, `FinalNote`), under id `ussd:<session id>:<step>:screen`: a crash after that commit leaves it for the retry to send, once. The final segment decides whether the step is over; the session's timer only ends the USSD session while that is undecided. An input step that times out ends the session with nothing done. `rt.session` returns `Done`, `NoAnswer(step)` or `TimedOut(step, result)`. A session whose step body moves money (`ledger`, `reconcile` or `rail(…)` among the body's `effects` in the generated table) needs a durable store: `createRuntime` given it in `sessions` without both `segments` and `durable` throws `SessionNeedsDurableStore`, naming the session and the step. A session whose bodies move no money may run without one; then its late screen goes through the notifier, with the same id |
| `Directory` (ADR-0052) | Host lookups the prelude reaches: `findMerchant(code)` for `Merchant::find` (`undefined` is `None`) and `verifyPin(customer, pin)` for `customer.verify_pin`, which reads the `Pin` once and returns `Ok` or `Err(reason)`. `InMemoryDirectory` is the reference implementation |
| Tariffs (ADR-0052) | A tariff is generated as a pure function of its module: band lookup, then a fixed fee or a percentage with its rounding, on `bigint` minor units. There is no `rt.tariffs` |
| `Clock` | Injectable (real / simulated): every timestamp, in the ledger, the scheduler and the journal, comes from it, never from the database (ADR-0035) |
| `Notifier` | SMS/push abstraction (Africa's Talking, Twilio, etc. via plugins) |

## 2. Postgres schema (ADR-0035)

This is the DDL of `PostgresLedger`, and the source of `runtime/ts/migrations/`: a test fails if
the two differ. Every runtime's Postgres backend uses it.

- Money is `numeric(40, 0)`: at least 128 bits of minor units (`01` §3). Times are epoch
  milliseconds from the runtime's `Clock`, never the database's `now()`.
- Every transaction runs at `SERIALIZABLE`, and is retried on a serialization failure or a
  deadlock.
- The database enforces conservation per transaction, the hold typestate and write-ahead: a
  deferred constraint trigger sums every transaction to zero per currency at commit; a trigger
  allows only the transitions of `03` §5 and requires each update to bump `version`; a `CHECK`
  requires a `Pending` or `Posted` hold to name its binding and key.

`0001_ledger.sql`:

```sql
-- Accounts, double-entry, holds, deposits, suspense, escalations and the journal (ADR-0035).
-- Money is numeric(40, 0): at least 128 bits of minor units (`01` §3). Times are epoch
-- milliseconds from the runtime's Clock, never the database's now().

CREATE SEQUENCE ids;

CREATE TABLE accounts (
  id          text PRIMARY KEY,
  kind        text NOT NULL CHECK (kind IN ('wallet', 'designated', 'collection', 'suspense',
                                            'fx_desk', 'custody', 'hold', 'outbound',
                                            'external', 'seed')),
  binding     text,
  created_at  bigint NOT NULL,
  CHECK ((binding IS NOT NULL) = (kind IN ('collection', 'outbound', 'external')))
);

-- One row per account and currency. Only accounts outside the ledger may go negative.
CREATE TABLE balances (
  account_id  text NOT NULL REFERENCES accounts (id),
  currency    char(3) NOT NULL,
  minor       numeric(40, 0) NOT NULL DEFAULT 0,
  outside     boolean NOT NULL,
  PRIMARY KEY (account_id, currency),
  CHECK (outside OR minor >= 0)
);

CREATE TABLE transactions (
  id          bigserial PRIMARY KEY,
  created_at  bigint NOT NULL
);

CREATE TABLE entries (
  id          bigserial PRIMARY KEY,
  tx_id       bigint NOT NULL REFERENCES transactions (id),
  account_id  text NOT NULL REFERENCES accounts (id),
  currency    char(3) NOT NULL,
  delta       numeric(40, 0) NOT NULL CHECK (delta <> 0)
);

CREATE FUNCTION append_only() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  RAISE EXCEPTION '% is append-only', TG_TABLE_NAME;
END $$;

CREATE TRIGGER entries_append_only BEFORE UPDATE OR DELETE ON entries
  FOR EACH ROW EXECUTE FUNCTION append_only();

-- Each entry moves its account's balance. The row is created at zero, then updated, because
-- Postgres checks a CHECK on the row an INSERT proposes before it resolves ON CONFLICT: a debit
-- proposed as a new row would fail even when the existing balance covers it.
CREATE FUNCTION apply_entry() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO balances (account_id, currency, minor, outside)
  SELECT NEW.account_id, NEW.currency, 0, kind IN ('outbound', 'external', 'seed')
  FROM accounts WHERE id = NEW.account_id
  ON CONFLICT (account_id, currency) DO NOTHING;
  UPDATE balances SET minor = minor + NEW.delta
  WHERE account_id = NEW.account_id AND currency = NEW.currency;
  RETURN NEW;
END $$;

CREATE TRIGGER entries_apply AFTER INSERT ON entries
  FOR EACH ROW EXECUTE FUNCTION apply_entry();

-- Conservation: at commit, every transaction sums to zero in every currency.
CREATE FUNCTION check_balanced() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF (SELECT sum(delta) FROM entries
      WHERE tx_id = NEW.tx_id AND currency = NEW.currency) <> 0 THEN
    RAISE EXCEPTION 'transaction % does not balance in %', NEW.tx_id, NEW.currency;
  END IF;
  RETURN NULL;
END $$;

CREATE CONSTRAINT TRIGGER entries_balanced AFTER INSERT ON entries
  DEFERRABLE INITIALLY DEFERRED
  FOR EACH ROW EXECUTE FUNCTION check_balanced();

CREATE TABLE holds (
  id               text PRIMARY KEY,
  seq              bigint NOT NULL UNIQUE,
  kind             text NOT NULL CHECK (kind IN ('hold', 'collection')),
  state            text NOT NULL CHECK (state IN ('Reserved', 'Pending', 'Posted', 'Voided',
                                                  'Captured', 'Escalated', 'Expired', 'Split')),
  currency         char(3) NOT NULL,
  scale            smallint NOT NULL CHECK (scale BETWEEN 0 AND 6),
  amount_minor     numeric(40, 0) NOT NULL CHECK (amount_minor >= 0),
  deposited_minor  numeric(40, 0) NOT NULL DEFAULT 0,
  source           text NOT NULL,
  binding          text,
  idem_key         text,
  request_hash     text,
  parent_id        text REFERENCES holds (id),
  expires_at       bigint NOT NULL,
  version          integer NOT NULL DEFAULT 0,
  CHECK (deposited_minor >= 0 AND deposited_minor <= amount_minor),
  CHECK (kind = 'collection' OR deposited_minor = 0),
  CHECK (kind = 'hold' OR binding IS NOT NULL),
  -- Write-ahead (ADR-0024): a hold sent to a rail names the binding and key it was sent with.
  CHECK (state NOT IN ('Pending', 'Posted') OR (binding IS NOT NULL AND idem_key IS NOT NULL))
);

-- The typestate of `03` §5, and optimistic concurrency: every update bumps the version.
CREATE FUNCTION hold_transition() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.version <> OLD.version + 1 THEN
    RAISE EXCEPTION 'hold % updated without bumping its version', OLD.id;
  END IF;
  IF NEW.kind <> OLD.kind OR NEW.currency <> OLD.currency OR NEW.scale <> OLD.scale
     OR NEW.amount_minor <> OLD.amount_minor OR NEW.seq <> OLD.seq THEN
    RAISE EXCEPTION 'hold % changed what it holds', OLD.id;
  END IF;
  IF NEW.state <> OLD.state AND (OLD.state, NEW.state) NOT IN (
       ('Reserved', 'Pending'), ('Reserved', 'Voided'), ('Reserved', 'Captured'),
       ('Reserved', 'Expired'), ('Reserved', 'Split'), ('Reserved', 'Escalated'),
       ('Pending', 'Posted'), ('Pending', 'Voided'), ('Pending', 'Escalated')) THEN
    RAISE EXCEPTION 'hold %: % to % is not a transition', OLD.id, OLD.state, NEW.state;
  END IF;
  RETURN NEW;
END $$;

CREATE TRIGGER holds_transition BEFORE UPDATE ON holds
  FOR EACH ROW EXECUTE FUNCTION hold_transition();

-- A key binds to one hold (ADR-0024, ADR-0025).
CREATE TABLE idem_keys (
  binding        text NOT NULL,
  key            text NOT NULL,
  hold_id        text NOT NULL REFERENCES holds (id),
  request_hash   text NOT NULL,
  response_json  text,
  created_at     bigint NOT NULL,
  PRIMARY KEY (binding, key)
);

-- Only deposits credit a collection account (ADR-0025).
CREATE TABLE deposits (
  id                bigserial PRIMARY KEY,
  binding           text NOT NULL,
  rail_ref          text NOT NULL,
  currency          char(3) NOT NULL,
  amount_minor      numeric(40, 0) NOT NULL CHECK (amount_minor > 0),
  hold_id           text REFERENCES holds (id),
  attributed_minor  numeric(40, 0) NOT NULL,
  received_at       bigint NOT NULL,
  UNIQUE (binding, rail_ref),
  CHECK (attributed_minor >= 0 AND attributed_minor <= amount_minor)
);

CREATE TABLE unattributed (
  id            bigserial PRIMARY KEY,
  binding       text NOT NULL,
  currency      char(3) NOT NULL,
  amount_minor  numeric(40, 0) NOT NULL CHECK (amount_minor > 0),
  deposit_id    bigint REFERENCES deposits (id),
  rail_ref      text NOT NULL,
  destination   text,
  status        text NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'released'))
);

CREATE TABLE escalations (
  id             text PRIMARY KEY,
  kind           text NOT NULL CHECK (kind IN ('hold', 'collection', 'suspense', 'probe',
                                               'exception')),
  ref_id         text,
  payload_json   text NOT NULL,
  status         text NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'resolved')),
  evidence_kind  text CHECK (evidence_kind IN ('final_status', 'statement_line', 'deposit',
                                               'never_sent', 'internal_origin')),
  evidence_ref   text,
  approver_1     text,
  approver_2     text,
  created_at     bigint NOT NULL,
  resolved_at    bigint,
  -- One resolution per deposit or statement line (ADR-0025).
  UNIQUE (evidence_kind, evidence_ref),
  CHECK (approver_2 IS NULL OR approver_2 <> approver_1),
  CHECK ((status = 'resolved') = (resolved_at IS NOT NULL))
);

-- One record per escalation of money, released in full (ADR-0025).
CREATE TABLE suspense (
  id             bigserial PRIMARY KEY,
  currency       char(3) NOT NULL,
  amount_minor   numeric(40, 0) NOT NULL CHECK (amount_minor > 0),
  origin_tx_id   bigint NOT NULL REFERENCES transactions (id),
  escalation_id  text NOT NULL REFERENCES escalations (id),
  destination    text,
  status         text NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'released'))
);

CREATE TABLE journal (
  seq           bigint PRIMARY KEY CHECK (seq >= 0),
  prev_hash     char(64) NOT NULL,
  hash          char(64) NOT NULL UNIQUE,
  kind          text NOT NULL,
  payload_json  text NOT NULL,
  created_at    bigint NOT NULL
);

CREATE TRIGGER journal_append_only BEFORE UPDATE OR DELETE ON journal
  FOR EACH ROW EXECUTE FUNCTION append_only();
```

`0002_flows.sql`:

```sql
-- Invocations, defers and checkpoints (ADR-0025, ADR-0033, ADR-0035).

CREATE TABLE flows (
  invocation_id  text PRIMARY KEY,
  flow           text NOT NULL,
  args_hash      text NOT NULL,
  state          text NOT NULL CHECK (state IN ('running', 'done', 'aborted')),
  result_json    text,
  created_at     bigint NOT NULL,
  finished_at    bigint,
  CHECK ((state = 'running') = (finished_at IS NULL))
);

-- The outbox of `defer reconcile` (`07` §3).
CREATE TABLE defers (
  id             text PRIMARY KEY,
  invocation_id  text REFERENCES flows (invocation_id),
  defer_id       text NOT NULL,
  state          text NOT NULL CHECK (state IN ('scheduled', 'running', 'done')),
  arm            text CHECK (arm IN ('committed', 'aborted', 'timeout')),
  segment_index  integer NOT NULL DEFAULT 0 CHECK (segment_index >= 0),
  probe_json     text NOT NULL,
  captured_json  text NOT NULL,
  every_ms       bigint NOT NULL CHECK (every_ms > 0),
  next_run_at    bigint NOT NULL,
  until_at       bigint NOT NULL,
  lease_owner    text,
  lease_until    bigint,
  version        integer NOT NULL DEFAULT 0,
  created_at     bigint NOT NULL,
  CHECK ((state = 'scheduled') = (arm IS NULL)),
  CHECK ((state = 'scheduled') = (segment_index = 0)),
  CHECK ((lease_owner IS NULL) = (lease_until IS NULL))
);

CREATE INDEX defers_due ON defers (next_run_at) WHERE state = 'scheduled';

CREATE FUNCTION bump_version() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.version <> OLD.version + 1 THEN
    RAISE EXCEPTION '% % updated without bumping its version', TG_TABLE_NAME, OLD.id;
  END IF;
  RETURN NEW;
END $$;

CREATE TRIGGER defers_version BEFORE UPDATE ON defers
  FOR EACH ROW EXECUTE FUNCTION bump_version();

-- A checkpoint belongs to one flow invocation or one defer arm, and stores its frames (ADR-0033).
CREATE TABLE checkpoints (
  id                 bigserial PRIMARY KEY,
  invocation_id      text REFERENCES flows (invocation_id) ON DELETE CASCADE,
  defer_row          text REFERENCES defers (id) ON DELETE CASCADE,
  segment_index      integer NOT NULL CHECK (segment_index >= 1),
  continuation_json  text NOT NULL,
  owned_json         text NOT NULL,
  binding            text,
  idem_key           text,
  hold_id            text REFERENCES holds (id),
  request_hash       text,
  sent_at            bigint,
  created_at         bigint NOT NULL,
  CHECK (num_nonnulls(invocation_id, defer_row) = 1)
);
```

`0003_invocations.sql` (ADR-0040):

```sql
-- Invocation leases, and the holds an invocation made (ADR-0040).
ALTER TABLE flows ADD COLUMN lease_owner text;
ALTER TABLE flows ADD COLUMN lease_until bigint;
ALTER TABLE flows ADD CONSTRAINT flows_running_has_lease
  CHECK (state <> 'running' OR (lease_owner IS NOT NULL AND lease_until IS NOT NULL));

-- Every hold or collection a flow made, until a scheduled `defer` takes it over. A retry that
-- finds the flow interrupted escalates those still `Reserved` or `Pending`.
CREATE TABLE flow_holds (
  invocation_id  text NOT NULL REFERENCES flows (invocation_id) ON DELETE CASCADE,
  hold_id        text NOT NULL,
  hold_json      text NOT NULL,
  released       boolean NOT NULL DEFAULT false,
  PRIMARY KEY (invocation_id, hold_id)
);
```

`0004_defer_refused.sql` (ADR-0040):

```sql
-- A defer whose hold was escalated before its arm ran ends without running it (ADR-0040).
ALTER TABLE defers ADD COLUMN refused boolean NOT NULL DEFAULT false;
ALTER TABLE defers DROP CONSTRAINT defers_check1;
ALTER TABLE defers ADD CONSTRAINT defers_segment_or_refused
  CHECK (((state = 'scheduled') = (segment_index = 0) AND NOT refused)
         OR (state = 'done' AND refused AND segment_index = 0));
```

`0005_segments.sql` (ADR-0043):

```sql
-- Atomic segments (ADR-0043): the code a run started with, one checkpoint per run, the outbox.
ALTER TABLE flows ADD COLUMN ir_hash text;
CREATE UNIQUE INDEX checkpoints_one_per_invocation ON checkpoints (invocation_id)
  WHERE invocation_id IS NOT NULL;

-- SMS written by a segment, sent after it commits, once per (invocation, segment, index).
CREATE TABLE outbox (
  invocation_id  text NOT NULL REFERENCES flows (invocation_id) ON DELETE CASCADE,
  segment_n      integer NOT NULL CHECK (segment_n >= 0),
  idx            integer NOT NULL CHECK (idx >= 0),
  recipient      text NOT NULL,
  body           text NOT NULL,
  sent_at        bigint,
  PRIMARY KEY (invocation_id, segment_n, idx)
);
```

`0006_arms.sql` (ADR-0044):

```sql
-- Durable segmented flows (ADR-0044): A4 as evidence.
-- When a lookup's "not found" for the key became final (A4): "never sent" evidence, never an abort.
ALTER TABLE idem_keys ADD COLUMN never_received_at bigint;

-- Arms as segments (ADR-0044 decision 2): the code an arm started with, the fallback's end, one
-- checkpoint per running arm, and the holds an arm makes.
ALTER TABLE defers ADD COLUMN ir_hash text;
ALTER TABLE defers ADD COLUMN interrupted boolean NOT NULL DEFAULT false;
ALTER TABLE defers ADD CONSTRAINT defers_interrupted_is_done CHECK (NOT interrupted OR state = 'done');
CREATE UNIQUE INDEX checkpoints_one_per_defer ON checkpoints (defer_row)
  WHERE defer_row IS NOT NULL;
CREATE TABLE defer_holds (
  defer_row  text NOT NULL REFERENCES defers (id) ON DELETE CASCADE,
  hold_id    text NOT NULL,
  hold_json  text NOT NULL,
  released   boolean NOT NULL DEFAULT false,
  PRIMARY KEY (defer_row, hold_id)
);

-- The outbox has exactly one owner per notification, an invocation or a defer row
-- (ADR-0044 decision 4).
ALTER TABLE outbox ADD COLUMN defer_row text REFERENCES defers (id) ON DELETE CASCADE;
ALTER TABLE outbox DROP CONSTRAINT outbox_pkey;
ALTER TABLE outbox ALTER COLUMN invocation_id DROP NOT NULL;
ALTER TABLE outbox ADD CONSTRAINT outbox_one_owner CHECK (num_nonnulls(invocation_id, defer_row) = 1);
CREATE UNIQUE INDEX outbox_per_invocation ON outbox (invocation_id, segment_n, idx)
  WHERE invocation_id IS NOT NULL;
CREATE UNIQUE INDEX outbox_per_defer ON outbox (defer_row, segment_n, idx)
  WHERE defer_row IS NOT NULL;
```

`0007_stopped.sql` (ADR-0048):

```sql
-- A failed split stops a defer arm (ADR-0048): its row ends `done` and `stopped`.
ALTER TABLE defers ADD COLUMN stopped boolean NOT NULL DEFAULT false;
ALTER TABLE defers ADD CONSTRAINT defers_stopped_is_done CHECK (NOT stopped OR state = 'done');
```

`0008_deposit_key.sql` (ADR-0049):

```sql
-- A deposit counts only for the collection its idempotency key names (ADR-0049): the key it
-- arrived with is recorded; none means it was never attributed.
ALTER TABLE deposits ADD COLUMN idem_key text;
```

`0009_outbox_send_id.sql` (ADR-0052):

```sql
-- Sessions (ADR-0052): an outbox row may carry the id its notifier dedupes on, when it is not the
-- default `inv:<invocation>:<segment>:<index>`. A timed-out session step's screen is written with
-- `ussd:<session id>:<step>:screen`, in its body's final segment.
ALTER TABLE outbox ADD COLUMN send_id text;
```

`0010_resolution.sql` (ADR-0058):

```sql
-- Resolving escalations (ADR-0058): a person closes an escalation with evidence. A hold leaves
-- `Escalated` only for `Delivered`, `Refunded` or `Resolved`, and nothing leaves those.
ALTER TABLE holds DROP CONSTRAINT holds_state_check;
ALTER TABLE holds ADD CONSTRAINT holds_state_check CHECK (state IN (
  'Reserved', 'Pending', 'Posted', 'Voided', 'Captured', 'Escalated', 'Expired', 'Split',
  'Delivered', 'Refunded', 'Resolved'));

CREATE OR REPLACE FUNCTION hold_transition() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.version <> OLD.version + 1 THEN
    RAISE EXCEPTION 'hold % updated without bumping its version', OLD.id;
  END IF;
  IF NEW.kind <> OLD.kind OR NEW.currency <> OLD.currency OR NEW.scale <> OLD.scale
     OR NEW.amount_minor <> OLD.amount_minor OR NEW.seq <> OLD.seq THEN
    RAISE EXCEPTION 'hold % changed what it holds', OLD.id;
  END IF;
  IF NEW.state <> OLD.state AND (OLD.state, NEW.state) NOT IN (
       ('Reserved', 'Pending'), ('Reserved', 'Voided'), ('Reserved', 'Captured'),
       ('Reserved', 'Expired'), ('Reserved', 'Split'), ('Reserved', 'Escalated'),
       ('Pending', 'Posted'), ('Pending', 'Voided'), ('Pending', 'Escalated'),
       ('Escalated', 'Delivered'), ('Escalated', 'Refunded'), ('Escalated', 'Resolved')) THEN
    RAISE EXCEPTION 'hold %: % to % is not a transition', OLD.id, OLD.state, NEW.state;
  END IF;
  RETURN NEW;
END $$;

ALTER TABLE escalations ADD COLUMN outcome text;
ALTER TABLE escalations ADD COLUMN evidence_json text;
ALTER TABLE unattributed ADD COLUMN created_at bigint;

-- One resolution per piece of evidence, and per escalation or unattributed record (the `Rf` of
-- λ-Nolos): a closing that moves nothing records its reference prefixed with its target.
CREATE TABLE resolutions (
  evidence_kind  text NOT NULL CHECK (evidence_kind IN ('final_status', 'statement_line',
                                                       'deposit', 'never_sent',
                                                       'internal_origin')),
  evidence_ref   text NOT NULL,
  target         text NOT NULL UNIQUE,
  outcome        text NOT NULL CHECK (outcome IN ('delivered', 'partially_delivered',
                                                 'refunded', 'received', 'not_received',
                                                 'released', 'attributed', 'closed')),
  evidence_json  text NOT NULL,
  currency       char(3),
  moved_minor    numeric(40, 0),
  approver_1     text NOT NULL,
  approver_2     text,
  resolved_at    bigint NOT NULL,
  PRIMARY KEY (evidence_kind, evidence_ref),
  CHECK (approver_2 IS NULL OR approver_2 <> approver_1),
  CHECK ((currency IS NULL) = (moved_minor IS NULL))
);

-- Maker-checker: above `second_approver_above`, `resolve` stores a proposal and moves nothing.
CREATE TABLE escalation_proposals (
  id             text PRIMARY KEY,
  target         text NOT NULL,
  outcome        text NOT NULL,
  evidence_kind  text NOT NULL,
  evidence_ref   text NOT NULL,
  maker          text NOT NULL,
  checker        text,
  status         text NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'approved')),
  created_at     bigint NOT NULL,
  CHECK (checker IS NULL OR checker <> maker),
  CHECK ((status = 'approved') = (checker IS NOT NULL))
);

-- At most one open proposal per target.
CREATE UNIQUE INDEX escalation_proposals_open ON escalation_proposals (target)
  WHERE status = 'open';
```

`0011_first_abort.sql` (ADR-0064):

```sql
-- A1′ enforced (ADR-0064, P1.2): when a rail with `aborts_final = false` first reported a failure
-- under a key. Written once; its failure is final `abort_final_after` later, and not before.
ALTER TABLE idem_keys ADD COLUMN first_abort_at bigint;
```

`0012_pages.sql` (ADR-0065):

```sql
-- Pages (ADR-0065): a rail contradiction's page to the pilot owner is written to the outbox in the
-- transaction that opens its exception, and sent after commit under `page:<escalation id>`, which
-- the pager dedupes on. Its owner is the exception: one page each.
ALTER TABLE outbox ADD COLUMN escalation_id text REFERENCES escalations (id);
ALTER TABLE outbox DROP CONSTRAINT outbox_one_owner;
ALTER TABLE outbox ADD CONSTRAINT outbox_one_owner
  CHECK (num_nonnulls(invocation_id, defer_row, escalation_id) = 1);
CREATE UNIQUE INDEX outbox_per_escalation ON outbox (escalation_id) WHERE escalation_id IS NOT NULL;
```

`0013_callbacks.sql` (ADR-0068):

```sql
-- Callbacks (ADR-0062 D12–D15, ADR-0068): each one the handler accepted, deduped on its binding,
-- key, raw status, reference and the sha256 of its body (D13). Recording one makes the scheduled
-- defer rows of its key due at once, in the same transaction, and a row scheduled later under a
-- key with a recorded callback is due at once (D15). `acted` is set once the lookups it causes
-- are done: an event left unacted by a crash is acted on by the scheduler's next pass.
CREATE TABLE callback_events (
  id             bigserial PRIMARY KEY,
  binding        text NOT NULL,
  key            text NOT NULL,
  status         text NOT NULL,
  reference      text NOT NULL,
  body_hash      text NOT NULL,
  fate           text NOT NULL CHECK (fate IN ('Committed', 'Aborted', 'Unknown')),
  amount         text,
  authenticated  boolean NOT NULL,
  received_at    bigint NOT NULL,
  acted          boolean NOT NULL DEFAULT false,
  UNIQUE (binding, key, status, reference, body_hash)
);

CREATE INDEX callback_events_key ON callback_events (binding, key);
CREATE INDEX callback_events_unacted ON callback_events (id) WHERE NOT acted;
```

## 3. Defer execution contract

The `DeferScheduler` (ADR-0035) runs this over the `defers` table of §2. Its collaborators are
injected: a **status source** that asks a binding about a probe, the **arms** of each defer as
generated code, a `Clock`, and a journal.

0. **Write-ahead (ADR-0023, ADR-0025).** Before any rail request, the hold's `Pending` state,
   the idempotency key and the request hash are written in one transaction (`markPending`,
   with a checkpoint and its segment index once durable flows exist, M4). A crash after that
   point is resumed by status or lookup, never by a new request, even if the request was never
   transmitted.
1. **Schedule.** `schedule` inserts a `scheduled` row (`segment_index` 0, `next_run_at = now +
   every`) inside the caller's ledger transaction, the one that leaves the hold `Pending`. From
   then on the scheduler, not the flow, owns the captured values.
   - `until_at` is always finite (N0206). If the request's send time and the adapter's
     `idempotency_retention` are known, it is clamped to `sent_at + idempotency_retention`, and
     the clamp is journaled.
2. **Lease.** A worker selects due rows (`state = 'scheduled' AND (next_run_at <= now OR
   until_at <= now)`, with no lease or an expired one: a row whose `until` comes before its next
   run is due at `until`, so its timeout never runs late, ADR-0046), and `running` rows whose lease lapsed (step 5), `FOR UPDATE SKIP
   LOCKED`, sets `lease_owner` and `lease_until =
   now + lease` (30 s by default) and bumps `version`, in one transaction. Two workers never
   lease the same row. Rows are taken by `next_run_at`, then in the order they were scheduled,
   and a pass runs the rows it leased in that order, which the journal records. Ids are `d<n>`
   from one counter, so that order is `length(id), id`, not the ids' string order
   (`byScheduling`, ADR-0059).
3. **Ask.** At or after `until_at` the row takes the `timeout` arm without asking. Otherwise
   the worker asks the status source, outside any transaction (a network wait). `Unknown`
   releases the lease and reschedules at `now + every`.
4. **Run the arm.** On `Committed`, `Aborted` or the timeout, the worker runs the arm through the
   dispatcher (ADR-0043, ADR-0044 decision 2): the arm is the durable function `<defer id>$<arm>`
   of the generated `segments` table, with the captured values and the outcome's payload. Its
   **first segment** commits in the `SERIALIZABLE` transaction that moves the row to `running`
   with the arm, the IR hash and `segment_index` 1 (ADR-0025), and its last moves it to `done`
   (both at once for an arm of one segment). Every write to the row requires the version and
   owner its lease set, so a worker whose lease expired, and whose row another worker took,
   changes nothing. Each later segment renews the lease and writes the row's checkpoint (one per
   row); its network step (a request, a status, a quote, a durable call) happens after commit,
   and an SMS goes through the row's outbox, id `defer:<row>:<n>:<i>`.
   - **Deposits (ADR-0044 decision 6).** For a collection, `Committed` without its whole recorded
     deposit is `Unknown`: an exception is opened and the row is rescheduled. An abort with a
     deposit, and a timeout without the whole deposit, open one and run their arm.
   - **A hold escalated before its arm (ADR-0040).** If a captured hold or collection is already
     `Escalated` (an interrupted invocation's retry escalated it, in the window after this
     defer was scheduled), the arm does not run: the ledger would refuse its `post` or `void`.
     In a transaction that re-checks the lease, before any segment, the row ends `done` with
     `refused`, and a `defer_refused` journal entry names the row, the arm and each hold with its
     open escalation. It is never leased again.
   - **An `until` before the failure is final (ADR-0064, ADR-0062 D7).** When the row reaches
     `Timeout` while its rail's first failure report is not final yet (`until < first +
     abort_final_after`), the same transaction journals `until_before_abort_final` with the
     row, its binding and key, its `until` and when the failure becomes final. The arm runs as
     usual. A crash before the arm's first commit can journal it again.
5. **Crash safety.** A crash before step 4 commits leaves the row `scheduled`. Its lease expires,
   and another worker repeats steps 2 to 4, so the arm's effects happen once. A `running` row
   whose lease lapsed is leased again and resumes its arm from its last checkpoint, never from
   the start (ADR-0024, ADR-0025 H3, ADR-0044): a pending request by lookup only, never a
   resend; unsent outbox entries first. A `done` row keeps its worker's lease until the arm's
   outbox is sent; after a crash in between, the lease lapses and another worker leases the row,
   sends what is left under the same ids, and releases it. If the arm's recorded IR hash differs from the generated
   code's, it is not resumed: its captured holds and the holds it made, still `Reserved` or
   `Pending`, are escalated, `defer_interrupted` is journaled with both hashes, and the row ends
   `done` with `interrupted`.
   - **A failed split in an arm (ADR-0048)** stops that arm only: what the arm's run owns is
     escalated with `{ reason: "split_failed", defer }`, `split_failed` is journaled, and the row
     ends `done` with `stopped` in the same transaction (`0007_stopped.sql`). `runDue` counts it
     as `stopped`.
6. **Stores (ADR-0044 decision 3).** `DeferScheduler` is one core over a `DeferStore`:
   `PostgresDeferStore` on the §2 tables, `InMemoryDeferStore` beside an `InMemoryLedger`. Both
   pass the same suite.

## 4. Configuration

```ts
const db = pgDb(pool);
const ledger = new PostgresLedger(db, clock);
const journal = new PostgresJournal(db, clock);
const rt = createRuntime<Rails>({
  ledger,
  journal,
  // `connect` from the generated `rails/mojaloop_fspiop_v1_1.ts` (ADR-0037).
  rails: { "p2p::Switch": mojaloop.connect("p2p::Switch", { baseUrl, headers: { authorization } }) },
  // The arms are the generated `segments` tables' `<defer id>$<arm>` functions (ADR-0044).
  defers: new DeferScheduler({ store: new PostgresDeferStore(db, ledger, journal), segments: p2p.segments, runtime: () => rt, workerId: "w1" }),
  clock,
  // The generated `segments` tables, and where invocations, checkpoints and the outbox live
  // (ADR-0043).
  segments: { ...p2p.segments },
  durable: new PostgresDurable(db, ledger, journal),
});

// Host retries reuse the invocation id: the flow runs once, and a retry after a crash resumes
// from its last checkpoint (ADR-0025, ADR-0043). `Done` with the flow's result; `Interrupted`,
// its holds escalated, only if the code changed between the crash and the retry; `Stopped`,
// everything it owned escalated, if a split's parts did not fit (ADR-0048).
const result = await rt.invoke("p2p::p2p", args, { invocationId: req.headers["idempotency-key"] });
```

Operations resolve escalations with `nolos escalations … --host ops/escalations.js` (ADR-0058).
The host module builds the queue over the same ledger, the rail clients and the statement
import, and says who is running the command:

```ts
// ops/escalations.js: what `nolos escalations` loads.
export async function escalations(policy) {
  const queue = new EscalationQueue({ ledger, journal, policy, rails, statements, clock });
  return { queue, identity: async () => authenticatedOperator(), close: () => pool.end() };
}
```

## 5. Tests

Each runtime has unit tests plus a **conformance suite** (shared JSON scenarios in
`runtime/conformance/`) that all three host runtimes must pass identically.
