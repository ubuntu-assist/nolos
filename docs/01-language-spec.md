# 01 — Language Specification (v0.1 draft)

This document defines Nolos's semantics. Syntax is defined in `02-grammar.md`; typing rules in
`03-type-system.md`. When this document and the code disagree, this document wins until an ADR
changes it.

## 1. Program structure

A Nolos program is a set of **modules**, one per `.nolos` file. A module contains top-level items:

| Item | Purpose |
|---|---|
| `import` | Bring names from another module or rail package into scope |
| `type` | Record (struct) or enum declaration |
| `rail` | Bind a name to a rail adapter and its semantics |
| `session` | Declare an interactive channel session (USSD) with budgets |
| `flow` | An effectful money-moving procedure; entry point exposed to the host |
| `fn` | A helper function (may be pure or effectful; cannot be exported to the host) |
| `tariff` | A named fee table (see §8) |

Only `flow`s are exported to the host language by code generation.

## 2. Values and kinds

Every type has a **kind**:

- **Copy** — may be duplicated and dropped freely: `Int`, `Decimal`, `Bool`, `String`,
  `Duration`, `Percent`, `Msisdn`, `Currency`, `Reason`, `Receipt`, `Amount<C,S>`,
  records of Copy fields.
- **Linear** — must be used **exactly once**: `Money<C,S>`, `Hold<C>`, `Remainder<C>`,
  `Allowance<C>`, `Probe`, and any record or enum containing a linear field.
- **Handle** — opaque references to host-provided resources, Copy but effect-gated:
  `Wallet`, `Account`, `Device`, `Customer`, `Merchant`, `Agent`.
- **Key** — `IdemKey`: Copy, but may only be *consumed by a rail call* once per derivation
  path (see §7).

"Use" of a linear value means: passing it to a function or method that takes it by value,
returning it, storing it into a linear field that is itself used, or destructuring it.
Reading a field marked `@copy` (e.g. `hold.expiry`, `hold.amount`) does not consume.

## 3. Amounts and Money

Nolos separates **how much** from **the funds themselves**:

| Type | Kind | Meaning |
|---|---|---|
| `Amount<C,S>` | Copy | A quantity: a price, a fee, a requested amount, a limit. Freely computed with. Cannot be credited. |
| `Money<C,S>` | Linear | Real funds in the program's custody. Created **only** by `hold.post(...)`, a rail receipt for inbound funds, or `allowance.spend(...)`. Must end in a `credit`, a split, a conversion or a return. |

`C` is an ISO 4217 currency code (type-level constant); `S` is the scale (minor-unit digits,
`0..=6`). Representation of both: integer minor units, ≥ 128-bit at runtime.

This split is what makes conservation provable: a program can compute any amount it likes,
but it can only *move* funds it actually holds, and must account for all of them.

### 3.1 Literals

`5000 XAF` has type `Amount<XAF, default_scale(XAF)>`; `12.50 USD` has type `Amount<USD,2>`.
Fractional digits beyond the scale → N0011. Default scales come from a built-in ISO 4217
table, overridable in `nolos.toml`. There is no way to write a `Money` literal.

### 3.2 Amount operations (pure, Copy)

| Expression | Result | Notes |
|---|---|---|
| `a + b` | `Amount<C,S>` | Same `C` and `S` (N0301/N0302) |
| `a - b` | `Amount<C,S>` | Only when provably `a >= b` (else N0305; use `a.checked_sub(b)` → `Option`) |
| `a * n` | `Amount<C,S>` | `n: Int`; `n: Decimal` requires `round = R` (N0304) |
| `a.percent(p, round = R)` | `Amount<C,S>` | Rounding mandatory |
| `quote.apply(a, round = R)` | `Amount<C2,S2>` | FX on quantities |
| `sum(list)` | `Amount<C,S>` | |
| `==`, `<`, … | `Bool` | |

### 3.3 Money operations (consume their linear operands)

| Expression | Result | Notes |
|---|---|---|
| `m1 + m2` | `Money<C,S>` | Merges funds |
| `split(m, [a1, a2, ...])` | `(Money, Money, ..., Remainder<C>)` | Parts are `Amount`s or `Percent`s; checker proves `Σ parts ≤ m.amount` when possible, else inserts a runtime check (N0110 warning) |
| `convert(m, quote, round = R)` | `(Money<C2,S2>, Money<C1,S1>)` | Converted funds and dust |
| `account.credit(m)` | `()` | Consumes `m` |
| `m.amount` | `Amount<C,S>` | `@copy` read |

### 3.4 Remainder

`Remainder<C>` is linear. It must be credited (`fees.credit(rem)`), merged into a part
(`part + rem.into_money()`), or absorbed with `rem.absorb_into(account)`.

Rounding modes `R` ∈ `{ up, down, half_even, half_up }` and are **mandatory** wherever
precision can be lost. There is no implicit rounding.

### 3.4 Remainder

`Remainder<C>` is linear. It must be credited somewhere (`fees.credit(rem)`), added to a
part (`part + rem.into_money()`), or explicitly absorbed with `rem.absorb_into(account)`.

## 4. Outcomes

```
enum Outcome<T> { Committed(T), Aborted(Reason), Unknown(Probe) }
```

- `Committed`, `Aborted` and `Unknown` are prelude names for `Outcome`'s variants, not
  keywords (ADR-0015); the rules below apply to them as resolved names.
- Every **rail call** returns `Outcome<T>`.
- A `match` on an `Outcome` must cover all three variants (N0201). Wildcards `_` are **not**
  allowed to cover `Unknown` (N0202) — it must be named.
- `Probe` is linear. It can be consumed only by:
  - `defer reconcile(probe, every = D, until = T) { ... }` (§6), or
  - `rail::status(probe)` which returns `Outcome<T>` again (bounded — at most N nested
    status calls, N declared by the rail), or
  - `escalate_probe(probe)` which routes to a human queue.
- `expr?` on an `Outcome`: propagates `Aborted` to the caller (the enclosing flow must itself
  return `Outcome`), and is a compile error on `Unknown` (N0203) — unknown outcomes cannot be
  silently propagated.

## 5. Holds (typestate)

`Hold<C>` represents reserved funds. Its state is tracked statically:

```
Reserved --post(receipt)--> Posted     (terminal)
Reserved --void(reason)---> Voided     (terminal)
Reserved --expire()-------> Expired    (terminal; also automatic at runtime at expiry)
Reserved --escalate()-----> Escalated  (terminal from the program's view; human queue)
```

- Created by `wallet.reserve(amount: Amount<C,S>, expires = Duration) -> Hold<C>`.
- `hold.post(r: Receipt)`:
  - if `r` comes from a rail operation with `custody = outbound` (the funds left to the
    rail), `post` returns `()`;
  - otherwise (`custody = internal`, e.g. a debit that brings funds into our ledger, or an
    internal transfer), `post` returns `Money<C,S>`, which is linear and must be used.
  The checker learns the custody from the rail adapter signature (`08-rails.md`).
- `hold.void(reason) -> ()` returns funds to the source wallet.
- `hold.capture() -> Money<C,S>` captures the reserved funds inside our own ledger, with no
  rail involved (e.g. the sender's balance in a remittance). Never returns `Unknown`.
- `account.hold_funds(m: Money<C,S>, expires = D) -> Hold<C>` deposits linear funds into an
  account and immediately reserves them, so they can be sent out through a rail.
- `hold.split_by(list, f)` and `pool.split_by(...)` produce `[Hold<C>]` whose sum equals the
  original (checked statically when amounts are literal/derived, else dynamically with a
  generated assertion + N0110 warning).
- `hold.amount` and `hold.expiry` are `@copy` reads.
- A `Hold` in state `Reserved` at the end of any path → **N0102**.
- Using a hold after a terminal transition → **N0103**.

## 6. Deferred reconciliation

```
defer reconcile(probe, every = 30s, until = hold.expiry) {
  Committed(r) => ...
  Aborted(r)   => ...
  Timeout      => ...
}
```

Semantics:
- `defer reconcile(…) { … }` is an **expression** of type `()` (ADR-0015). It may stand as a
  statement or as a match-arm body, as in `Unknown(p) => defer reconcile(p, …) { … }`.
- `Timeout` is a prelude name in scope only inside a reconcile block's arms; elsewhere it does
  not resolve (N0001).
- Compiles to a **durable state machine** persisted by the runtime (`07-runtime.md`).
- The runtime calls the rail's status endpoint every `every`, until a definitive outcome or
  `until` elapses, then runs the matching arm exactly once.
- All three arms are mandatory (N0204). The `Timeout` arm must leave every captured linear
  value in a terminal state; `escalate(x)` is the usual choice.
- Captured variables: linear values used in the arms are **moved into** the deferred block.
  They are unusable after the `defer` statement (N0104 if used).
- Inside the block, only effects allowed in reconciliation context may be used
  (no `session` steps, no new reservations > 0 — see effect rules in `03-type-system.md`).

## 7. Idempotency

- `IdemKey` values are created only by `IdemKey::from(<stable business id>)`,
  `IdemKey::new()` (tests only; N0401 in non-test code), or `key.derive(<Copy value>)`.
- Each effectful rail call requires an `IdemKey` argument.
- The same `IdemKey` value may not be passed to two different rail calls on the same path
  (N0402); use `key.derive("step")`.
- The rail adapter declares `idempotency = replay | reject`:
  - `replay` (Mojaloop): retries resend the same request; the rail replays the result.
  - `reject` (GSMA MM): a retry with the same correlation ID is rejected; the generated code
    instead queries `/responses/{id}` (lookup protocol).
  The compiler selects the retry protocol; the programmer never writes retry loops.

## 8. Tariffs

```
tariff cash_out: Amount<XAF,0> -> Amount<XAF,0> {
  0 XAF ..= 5000 XAF       => 100 XAF
  5001 XAF ..= 50000 XAF   => 1.5% round up
  50001 XAF ..             => 750 XAF
}
```

- Ranges must be contiguous and non-overlapping, covering the whole domain (N0501/N0502).
- A tariff application `cash_out(amt)` returns an `Amount` (the fee) computed from a
  `@copy` read of `amt`. The fee must be funded — typically reserved together with `amt`.

## 9. Sessions (USSD)

```
session ussd PayMerchant(180s, 182 chars) {
  step ask_code   within 20s -> MerchantCode
  step ask_amount within 20s -> Amount<XAF,0>
  step confirm    within 30s -> Pin
  step execute    within 4s
}
```

- Parameters: total session budget and maximum screen size.
- Each `step` has a worst-case `within` budget. The sum along any path through the session
  (including branches and bounded retries) must be ≤ the session budget (N0601).
- Screen text produced in a step (string templates with interpolations) must fit in the
  screen size, using declared max lengths of interpolated values (N0602).
- The `execute` step may call flows. A flow called from `execute` inherits the step budget as
  its deadline.

## 10. Deadlines and effects

- `flow f(...) within 4s { ... }` declares a worst-case budget.
- Rail operations declare their own worst-case latency (`timeout`) in the adapter.
- `defer` blocks do not count toward the enclosing deadline (they run later).
- The checker sums latencies along each CFG path (`03-type-system.md` §6).

## 11. Rails

```
rail MTN_MoMo : GsmaMM_v1_2 { idempotency = reject, async = callback|poll, timeout = 3s }
```

Binds a local name to an adapter package (`08-rails.md`). Adapter operations are called with
`::` — `MTN_MoMo::debit(hold, key)`.

## 12. Control flow

- `if/else`, `match`, `let`, `return`, `for x in list { ... }` over **finite** lists
  (lists come from flow arguments or `split_by`; no ranges without literal bounds).
- No `while`, no recursion (N0701 on a call cycle).
- Blocks are expressions; the last expression is the value.

## 13. Audit

Any statement that changes a balance (`reserve`, `post`, `void`, `credit`, `debit`,
`escalate`) emits a journal entry automatically when the enclosing flow or module is
annotated `@audit` (default on for `flow`s; `@audit(off)` requires a justification string).

## 14. Annotations

`@audit`, `@audit(off, "reason")`, `@test`, `@copy` (on record fields), `@deprecated`,
`@max_len(n)` (on String fields, used by screen checks). Annotations and `///` doc comment
lines may come in any order before an item (ADR-0015).

Inside `@test` functions, the prelude function `assert(cond: Bool)` fails the test when
`cond` is false. Calling it anywhere else is N0702.

## 15. Localized keywords

The lexer may load a keyword table (`nolos.toml: keywords = "fr"`) mapping localized keywords
to canonical tokens (e.g. `flux` → `flow`, `soit` → `let`). The AST and all diagnostics use
canonical tokens; diagnostics are printed in the configured language when translations exist.
