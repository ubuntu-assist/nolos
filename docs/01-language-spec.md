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
| `flow` | An effectful money-moving procedure; entry point exposed to the host. Its parameters and result are Copy (ADR-0023, N0309) |
| `fn` | A helper function (may be pure or effectful; cannot be exported to the host) |
| `tariff` | A named fee table (see §8) |
| `account` | A house account, `account revenue: Account<XAF>`, mapped to a ledger id in `nolos.toml` (ADR-0026) |

Only `flow`s are exported to the host language by code generation.

**Modules and imports (ADR-0026).** A module's path is its file path relative to the package
root (the directory of `nolos.toml`), with `::` for `/` and no extension. `import a::b` binds
a module (`import fx`, then `fx::quote`) or an item of one (`import cash_out::cash_out`).
The built-in packages are `fx` and the rail packages `rails::gsma`, `rails::mojaloop` and
`rails::aggregator`. In `rail X : A`, an unqualified adapter `A` is looked up in the rail
packages the module imports. A `fn` is private to its module (N0003). Every other item is
visible to the package's modules. House account names are unique in the package.

**House accounts (ADR-0026).** An account is declared in source and mapped in `nolos.toml`:
`[accounts] revenue = "acct:revenue"`. Using an undeclared name is N0001. A declaration with
no entry is N0907, and an entry with no declaration is N0908 (build errors). A
`nolos.toml` that is not valid TOML, or whose `[accounts]` is not a table of strings, is
N0909.

## 2. Values and kinds

Every type has a **kind**:

- **Copy** — may be duplicated and dropped freely: `Int`, `Decimal`, `Bool`, `String`,
  `Duration`, `Percent`, `Msisdn`, `Currency`, `Reason`, `Insufficient`, `Amount<C,S>`,
  records of Copy fields.
- **Linear** — must be used **exactly once**: `Money<C,S>`, `Hold<C,ι>`, `Collection<R,C,ι>`,
  `Remainder<C>`, `Probe` / `Probe<ι>`, the rail evidence `Receipt<ι>` and `Abort<ι>`
  (ADR-0021, ADR-0022), and any record or enum containing a linear field. A plain `Probe<T>` (from
  an outcome not tied to a hold) carries **no money**; it only lets the program ask again.
  (`Allowance<C>` returns with M8 and its own ADR; ADR-0024.)
- **Affine** — may be used **at most once**, and may be dropped unused: `Quote<C1,C2>`
  (ADR-0025) and `Pin` (ADR-0026). A quote holds no money, so dropping it loses nothing; using it twice (N0101)
  would convert twice at one rate. Its `@copy` fields and `quote.apply` are reads.

- **Handle** — opaque references to host-provided resources, Copy but effect-gated:
  `Wallet`, `Account`, `Device`, `Customer`, `Merchant`, `Agent`, and `CollectionAccount`
  (§11), which is deliberately *not* a `Wallet` or `Account`.
- **Key** — `IdemKey`: Copy, but may only be *consumed by a rail call* once per derivation
  path (see §7).

"Use" of a linear value means: passing it to a function or method that takes it by value,
returning it, storing it into a linear field that is itself used, or destructuring it.
Reading a field marked `@copy` (e.g. `hold.expiry`, `hold.amount`, `m.amount`) does not
consume. A **rail call borrows** its hold argument: the hold stays usable afterwards, in state
`Pending` (§5, ADR-0021).

**No silent discard (ADR-0024).** Binding a linear value to `_` (`let _ = m`, or a `_` in any
pattern) does not use it, and neither does leaving it as the value of an expression statement
(e.g. `c.post(r)` on a `Collection`, which returns `Money`). Both are **N0102**.

**Hold names.** `ι` is a hold name. Every `Hold` or `Collection` gets a fresh one each time it
is created at runtime: each execution of `reserve`, `hold_funds`, `R::expect`, and each
part of `split_by`, even from the same source line (freshness is **per evaluation**). Evidence
and outcomes from a rail operation on that hold carry the same name, so they can only settle
that hold.
- Hold names are inferred and never written: `Hold<XAF>` in a signature means "a hold with
  some name". Each elided name in a parameter is separate; an elided name in a result is a
  fresh rigid name at each call (`03-type-system.md` §2.2, ADR-0023). Explicit hold-name
  parameters (ADR-0022) were withdrawn by ADR-0023.
- A list of holds, `[Hold<C>]` or `[(T, Hold<C>)]` with `T` Copy, packs each element's name
  existentially. There are no lists of `Collection` for now (ADR-0024). `for` opens a fresh name for each element. Any other element access
  (`get`, `first`, `last`, …) is **N0109**. Lists of linear values do not nest (**N0112**).

**Pending holds stay local (ADR-0023).** `Hold` or `Collection` in any written type (a `fn`
parameter or result, a list element, a tuple or record field, a `let` annotation) means a hold
in state **`Reserved`**. Once a rail call has made a hold `Pending`, it cannot be moved,
stored, passed or returned. It can only be posted with its `Receipt`, voided with its `Abort`
or escalated, in the body that made the call, either directly or in the arms of a
`defer reconcile` written in that body. Hold-bound evidence (`Receipt<ι>`, `Abort<ι>`,
`Probe<ι>`, `Outcome<ι>`) follows the same rule, and may also be matched (an `Outcome<ι>`),
asked again (`R::status(p)` / `p.status()`) or given to a `defer reconcile(p, …)` header
(ADR-0041). Values bound in match arms are evidence too. A violation is **N0111**.

**Flow signatures are Copy (ADR-0023).** A `flow` is called by host code, which has no
linearity checker, so flow parameters and results must be Copy: no linear or affine type
(**N0309**).
A flow that can fail returns `Result<T, Reason>`; a flow whose result type contains `Outcome`
is also N0309. Helper `fn`s may take and return linear values.

### 2.1 The prelude (ADR-0026)

Every module sees these names without importing them, below its own items:
- **Types:**
  - `Int`, `Decimal`, `Bool`, `String`, `Duration`, `Instant` (ADR-0027), `Percent`,
    `Msisdn`, `Currency`, `Reason`, `Insufficient`;
  - `Amount`, `Money`, `Remainder`, `Hold`, `Collection`, `IdemKey`, `Quote`;
  - `Receipt`, `Abort`, `Probe`, `Outcome`, `Result`, `Option`;
  - the handles `Wallet`, `Account`, `Customer`, `Merchant`, `Agent`, `Device`,
    `CollectionAccount` and `Sender`;
  - the session input types `MerchantCode` (Copy) and `Pin` (secret, §2.2).
- **Values:**
  - `Committed`, `Aborted`, `Unknown`, `Ok`, `Err`, `Some` and `None`;
  - `split`, `convert`, `sum` and `sms`;
  - `Merchant::find(code: MerchantCode) -> Option<Merchant>`, and the `Customer` method
    `c.verify_pin(pin: Pin) -> Result<(), Reason>`, which consumes the PIN: internal lookups,
    each one ledger instruction (ADR-0052);
  - `Timeout`, only inside reconcile arms (§6; else N0001);
  - `assert`, only in `@test` fns (else N0702).
- **Test prelude**, only inside `@test` fns (else N0001): `simulate`, `ledger`, the fault
  constructors of `08-rails.md` §3, and the fixtures `test_customer`, `test_agent`,
  `test_merchant` and `test_wallet`.
- **Currency codes** (`XAF`, `USD`, …) as type arguments and as values. They cannot be
  bound: a local, parameter, lambda parameter, item, variant, generic parameter or import
  alias named like an ISO 4217 code is **N0005**, so a currency always means itself.
- **Rounding modes** `up`, `down`, `half_up` and `half_even`, only as the value of
  `round = …` (or a tariff's `round`). A local named `up` cannot capture them.

Enum variants of a module's types are bare names of that module, like `Committed`, and may
also be written `Enum::Variant`. Methods, fields, the segments of a path after its head
(`Switch::transfer`) and named-argument names are resolved by the type checker.

### 2.2 `Pin` is secret (ADR-0026)

A `Pin` (a session input) must never leak. It has no `Display` and cannot be interpolated
into a string. It has no equality (`==`, `!=`). It cannot be a record field. It is never
journaled: an `@audit` entry omits it. An enum payload or a generic argument counts as a
record field. Only an operation that declares a `Pin` parameter may
consume it. A violation is **N0311**. `Pin` is **affine** (§2): passing one PIN to two
operations is N0101. So a PIN reaches at most one `Pin`-accepting operation. No rail operation
takes one: a PIN is checked by `customer.verify_pin(pin)` (ADR-0052). A PIN may go unused, except
one a session step collects: it must be verified on every path of the session, else **N0609**.

## 3. Amounts and Money

Nolos separates **how much** from **the funds themselves**:

| Type | Kind | Meaning |
|---|---|---|
| `Amount<C,S>` | Copy | A quantity: a price, a fee, a requested amount, a limit. Freely computed with. Cannot be credited. |
| `Money<C,S>` | Linear | Real funds in the program's custody. Created **only** by `collection.post(receipt)` (funds a rail deposited on the collection account), `hold.capture()` and `convert(...)` (funds from the FX desk); `+` and `split` only rearrange existing `Money`. Must end in a `credit`, a split, a merge, a conversion, `hold_funds`, or a return from a `fn`. (`allowance.spend` returns with M8, ADR-0024.) |

`C` is an ISO 4217 currency code (type-level constant); `S` is the scale (minor-unit digits,
`0..=6`). Representation of both: integer minor units, ≥ 128-bit at runtime.

This split is what makes conservation provable: a program can compute any amount it likes,
but it can only *move* funds it actually holds, and must account for all of them.

### 3.1 Literals

`5000 XAF` has type `Amount<XAF, default_scale(XAF)>`; `12.50 USD` has type `Amount<USD,2>`.
Fractional digits beyond the scale → N0011. Default scales come from a built-in ISO 4217
table. Overriding them in `nolos.toml` is *planned* (M6, in the roadmap's Post-M5 backlog); until
then the table is fixed. There
is no way to write a `Money` literal. `nolos.toml` may give a currency a largest amount,
`[currencies] XAF = { max = "10000000" }` in minor units, which only screen-length checks read
(§9, ADR-0052); without one they assume the largest `i64`.

### 3.2 Amount operations (pure, Copy)

| Expression | Result | Notes |
|---|---|---|
| `a + b` | `Amount<C,S>` | Same `C` and `S` (N0301/N0302) |
| `a - b` | `Amount<C,S>` | Only when provably `a >= b`: both sides are literals, or sums of literals, and the left is not smaller (ADR-0027). Else N0305; use `a.checked_sub(b)` → `Option` |
| `a * n` | `Amount<C,S>` | `n: Int`. `a * d` with `d: Decimal`, and any `a / x`, is N0304 (an operator cannot take `round`) |
| `a.times(d, round = R)` | `Amount<C,S>` | `d: Decimal`; rounding mandatory (ADR-0027) |
| `a.divided_by(n, round = R)` | `Amount<C,S>` | `n: Int`; rounding mandatory (ADR-0027) |
| `a.percent(p, round = R)` | `Amount<C,S>` | Rounding mandatory |
| `quote.apply(a, round = R)` | `Amount<C2,S2>` | FX on quantities |
| `sum(list)` | `Amount<C,S>` | |
| `==`, `<`, … | `Bool` | Same `C` and `S`. A bare number next to an amount is N0303 |
| `a * b`, `m * n` | | N0306: money × money is not defined |

`Money` supports only `m1 + m2` (a merge). Other arithmetic on `Money`, and comparing it, is
an error: compare `m.amount`, which is a `@copy` read (ADR-0027).

### 3.3 Money operations (consume their linear operands)

| Expression | Result | Notes |
|---|---|---|
| `m1 + m2` | `Money<C,S>` | Merges funds |
| `split(m, [a1, a2, ...])` | `(Money, Money, ..., Remainder<C>)` | Parts are `Amount`s or `Percent`s. A `Percent` part needs `round = R` (N0304, ADR-0024). The checker proves `Σ parts ≤ m.amount` when possible, else inserts a runtime check (N0110 warning); if it fails, see §5 |
| `convert(m, quote, round = R)` | `Result<(Money<C2,S2>, Money<C1,S1>), (Insufficient, Money<C1,S1>)>` | A ledger operation against the **FX desk account** at the explicit `quote` (ADR-0024), which it consumes in both branches (affine, ADR-0025): `Ok` gives the converted funds and the dust; `Err` gives the input `Money` back, which must still be used. `.reason` says why: `fx_desk_short` (the desk lacks `C2`), `quote_expired`, or `quote_max_exceeded` (`m.amount` above the quote's `max`) |
| `acct.credit(m)` | `()` | Consumes `m` |
| `m.amount` | `Amount<C,S>` | `@copy` read |

A quote comes from `fx::quote(C1, C2, valid = D, max = Amount<C1,S1>)`, a
`Result<Quote<C1,C2>, Reason>` (ADR-0032) whose `Ok` value is an affine `Quote<C1,C2>` with
`@copy` fields `.expiry` and `.max` (ADR-0025).

### 3.4 Remainder

`Remainder<C>` is linear. It must be credited somewhere (`fees.credit(rem)`), added to a
part (`part + rem.into_money()`), or explicitly absorbed with `rem.absorb_into(account)`.

### 3.5 Rounding

Rounding modes `R` ∈ `{ up, down, half_even, half_up }` and are **mandatory** wherever
precision can be lost. There is no implicit rounding.

### 3.6 Standard signatures (ADR-0027)

The signatures below live in `crates/nolos-driver/prelude/prelude.sig.nolos`, embedded in the
compiler (ADR-0028); that file is what the type checker reads. `C` and `S` are inferred. `D` is
`default_scale(C)`: holds and collections always use their
currency's default scale, so `reserve`, `hold_funds` and `R::expect` take an
`Amount<C, D>` (N0302 otherwise).

| Receiver or function | Member | Type |
|---|---|---|
| `Wallet` (multi-currency) | `reserve(a: Amount<C,D>, expires = Duration)` | `Result<Hold<C>, Insufficient>` |
| `Wallet`, `Account<C>` | `credit(m: Money<C,S> \| Remainder<C>)` | `()` |
| `Account<C>` | `hold_funds(m: Money<C,D>, expires = Duration)` | `Hold<C>` |
| `Hold<C,ι>` | `post(r: Receipt<ι>)` | `()` |
| `Collection<R,C,ι>` | `post(r: Receipt<ι>)` | `Money<C,D>` |
| both | `void(why: Abort<ι>)`, `void(reason: Reason)` (a string literal is a `Reason`) | `()` |
| `Hold<C,ι>` | `capture()` | `Money<C,D>` |
| `Hold<C,ι>` | `split_by(xs: [T], f: T -> Amount<C,D>)`, `T` Copy | `[(T, Hold<C>)]` |
| both | `.amount: Amount<C,D>`, `.expiry: Instant` (`@copy`); a `split_by` part also has `.id: Int` | |
| `Money<C,S>` | `.amount: Amount<C,S>` (`@copy`) | |
| `Remainder<C>` | `into_money()` | `Money<C,D>` |
| `Remainder<C>` | `absorb_into(acct: Account<C>)` | `()` |
| `Amount<C,S>` | `percent(p: Percent, round = R)` | `Amount<C,S>` |
| `Amount<C,S>` | `checked_sub(b: Amount<C,S>)` | `Option<Amount<C,S>>` |
| `Amount<C,S>` | `times(d: Decimal, round = R)`, `divided_by(n: Int, round = R)` | `Amount<C,S>` |
| `Quote<C1,C2>` | `apply(a: Amount<C1,S>, round = R)` | `Amount<C2, default_scale(C2)>` |
| `Quote<C1,C2>` | `.expiry: Instant`, `.max: Amount<C1, default_scale(C1)>` (`@copy`) | |
| `IdemKey` | `IdemKey::from(x)`, `IdemKey::new()`, `k.derive(x)`; `x` Copy | `IdemKey` |
| `Probe<ι>` / `Probe<T>` | `status()` | `Outcome<ι>` / `Outcome<T>` |
| `[T]` | `map(f: T -> U)` | `[U]` |
| `[T]` | `len()` | `Int` |
| | `split(m: Money<C,S>, [parts], round = R)`; parts are `Amount<C,S>` or `Percent`, written as a list | `(Money<C,S>, …, Remainder<C>)`, one `Money` per part |
| | `convert(m, q: Quote<C1,C2>, round = R)` | as §3.3 |
| | `sum(xs: [Amount<C,S>])` | `Amount<C,S>` |
| | `sms(to: Msisdn, text: String)` | `()` |
| `fx` | `quote(FROM, TO, valid = Duration, max = Amount<FROM,S>)`; `FROM`, `TO` currency codes | `Outcome<Quote<FROM,TO>>` |
| `R` (rail binding) | `R::expect(a: Amount<C,D>, expires = Duration)` | `Collection<R,C>` |
| `R` | `R::collection` | `CollectionAccount` |
| `R` | `R::op(hold, counterparty: Msisdn, key: IdemKey)` from the adapter | `Outcome<ι>` |

- **Handle fields** (`@copy`):
  - `Customer { msisdn, wallet: Wallet }`: `wallet` is the subscriber's wallet in our ledger
    (ADR-0067);
  - `Merchant { msisdn, wallet: Wallet, name: String }`;
  - `Agent { msisdn, float: Wallet }`;
  - `Sender { msisdn, wallet: Wallet }`.
- **Evidence fields** (`@copy`): `Receipt<ι>` has `.reference: String` and `.amount`.
  `Abort<ι>` has `.reason: Reason`. `Insufficient` has `.reason`, `.requested` and
  `.available`.
- **Built-in adapters** are loaded from `rails/*.rail.nolos` (`08` §1, ADR-0037), and each rail
  call is typed from its operation's parameters and custody:
  - `GsmaMM_v1_2`: `debit` (a `Collection`) and `credit` (a `Hold`);
  - `Mojaloop_FSPIOP_v1_1`: `transfer` (a `Hold`);
  - `Aggregator_Generic`: `payout` (a `Hold`) and `charge` (a `Collection`) (ADR-0045).
- **Comparisons** need Copy operands (N0312), because a comparison consumes them. Compare
  `@copy` fields instead.
- **Records.** `@copy` is allowed only on a field of a Copy type (**N0318**). Reading a field of a
  Copy record, or an `@copy` field, is a read. Any other
  field of a non-Copy record moves the whole record: there are no partial moves.
- **The test prelude** is typed (ADR-0047): `simulate(R, [Fault]) -> Sim` (`R` a rail
  binding), the fault constructors of `08` §3 as values of the prelude enum `Fault`
  (`late_success(after = D)`, `crash_after(n)`, `excess_deposit(amount)`, `fail(reason)`, …),
  `sim.balance(x) -> Amount<XAF, 0>` for a `Customer`, `Agent`, `Merchant` or `Wallet`,
  `sim.run_until_idle()`, `ledger.balanced() -> Bool`, and the fixtures `test_customer:
  Customer`, `test_agent: Agent`, `test_merchant: Merchant`, `test_wallet: Wallet`. `@test`
  bodies go through the whole checker. (N0006, the note for the unchecked prelude, is retired.)
- **Strings.** An interpolated value must be Copy (N0312), and a `Pin` is N0311 first.
- **Lambdas** cannot capture a linear or affine value (**N0317**), which is why a function type
  can be Copy (ADR-0026 (h), ADR-0029).
- **General type errors:**
  - N0312 mismatched types;
  - N0313 no such method, field or rail operation;
  - N0314 wrong arguments;
  - N0315 a type that cannot be inferred.

## 4. Outcomes

```
enum Outcome<ι> { Committed(Receipt<ι>), Aborted(Abort<ι>), Unknown(Probe<ι>) }   // rail op on hold ι
enum Outcome<T> { Committed(T),          Aborted(Reason),   Unknown(Probe<T>) }   // everything else
```

- `Committed`, `Aborted` and `Unknown` are prelude names for `Outcome`'s variants, not
  keywords (ADR-0015); the rules below apply to them as resolved names.
- A **rail operation on a hold** returns `Outcome<ι>`, indexed by that hold's name. Its arms
  bind *evidence* for that hold: a linear `Receipt<ι>` (the rail committed; the rail's data,
  such as its transaction reference, are `@copy` fields), a linear `Abort<ι>` (the rail
  aborted; `.reason` is an `@copy` read), or a linear `Probe<ι>`. (`Outcome<ι>` had an unused
  `T` parameter before ADR-0023.)
- Other outcomes are plain `Outcome<T>` (ADR-0021). Flows do not return
  outcomes: they return `Result<T, Reason>` (§2, ADR-0023).
- **Evidence is abstract (ADR-0023).** `Receipt<ι>`, `Abort<ι>`, `Probe<ι>` and `Outcome<ι>`
  have no constructors: only rail operations and `p.status()` produce them. A `Probe<ι>`
  never converts to a plain `Probe<T>`. Constructing or converting one is **N0310**.
- A `match` on an `Outcome` must cover all three variants (N0201). Neither `_` nor a binder may
  cover `Unknown` (N0202) — it must be named. Binding a whole outcome inside another pattern, as
  in `Ok(o) => …`, is not covering it (ADR-0032).
- `Probe` is linear. It can be consumed only by:
  - `defer reconcile(probe, every = D, until = T) { ... }` (§6), or
  - `probe.status()`, which asks the rail the probe came from and returns the same kind of
    outcome again (bounded: at most N nested status calls, N = the adapter's
    `max_status_polls`). A probe carries its rail binding. `R::status(p)` with a probe from
    another binding is **N0207** (ADR-0024). Or
  - escalation: a hold-bound `Probe<ι>` only together with its hold, `escalate(hold, probe)`
    (N0108 otherwise). A plain `Probe<T>` can be escalated alone, `escalate(probe)`.
- A plain `Probe<T>` knows what its outcome carries (ADR-0031): `p.status()` returns
  `Outcome<T>`, and in a `defer` on it, `Committed(r)` binds `r: T`.
- **Rail honesty (assumption A1), per key (ADR-0024).** Every report a rail makes about the
  operation bound to an idempotency key (immediate result, callback, status, retry, lookup)
  agrees with one fate that never changes once reported as final.
  Agreement with the rail (`formal/lambda-nolos.md` §5.6) holds under A1 and A1′.
  - An adapter declares **`aborts_final`** (default `true`). If `false`, the rail may report a
    failure and succeed later, and the adapter must declare **`abort_final_after = D`**
    (N0904, ADR-0023). The runtime delivers a non-final failure as `Unknown(p)`, so the
    program must reconcile. Reconciliation reports `Aborted` only once the failure is final
    (a final status, or `D` elapsed since the failure report); otherwise the block reaches
    `Timeout`.
  - **A1′ (time-based finality).** A rail with `aborts_final = false` never commits more than
    `D` after reporting a failure.
  - **A4 (honest "not found", ADR-0025).** Every adapter declares a key-addressable `lookup`
    and `not_found_final_after = D` (N0905, N0906). A rail that answers "not found" for a
    key `D` or more after its request was checkpointed never received that request and never
    will. Before `D`, "not found" is `Unknown`. After it, the request is final as **never
    received**: still delivered as `Unknown` (the program reaches `Timeout` and escalates),
    and usable as "never sent" evidence (§11).
  - A report that contradicts a final one (A1, A1′ or A4 broken) is journaled and escalated
    as a reconciliation exception (`07-runtime.md`). The program may already have voided, so
    this is a case for humans.
  - **A rail's duplicate-key rejection** (e.g. GSMA with `idempotency = reject`) means the
    rail has the key. It is delivered as `Unknown`, never `Aborted`, and the runtime looks
    the key up (ADR-0025). `Aborted(DuplicateKey)` is only the runtime's own refusal, which
    never reaches the rail (§7).
- **Committed amount ≠ requested amount (ADR-0023).** If a rail reports that it committed an
  amount other than the hold's, the runtime never delivers `Committed`. It journals the
  report, opens a reconciliation exception, and delivers `Unknown` (status reports stay
  `Unknown`), so the program reaches `Timeout` and escalates the hold itself. The runtime does
  not change a hold the program owns.
- `expr?` on a plain `Outcome<T>` is **N0203**: an `Outcome` has three results and `?` handles
  two, and whether a value is `Unknown` is known only at run time (ADR-0032). Match it instead.
- `expr?` on a hold-bound `Outcome<ι>` is **N0205**: it would drop the `Abort` evidence and
  leave the hold `Pending`. Match it instead.
- `expr?` on a `Result<T, E>` (ADR-0021, ADR-0023): in a function returning `Result<_, E>` it
  propagates `Err(e)`; in one returning `Result<_, Reason>`, where `E` has a `.reason` (e.g.
  `Insufficient`), it propagates `Err(e.reason)`.

## 5. Holds and collections (typestate)

There are two linear types of hold, distinguished by **custody** (ADR-0022). `ι` is the hold
name (§2):

| | `Hold<C,ι>` (outbound) | `Collection<R,C,ι>` (internal custody) |
|---|---|---|
| Created by | `wallet.reserve(…)`, `acct.hold_funds(…)`, `split_by` | `R::expect(amount, expires = D)` only; `R` is the rail binding |
| Sets aside | the payer's funds in our ledger | nothing: records an *expected* deposit on the rail's collection account |
| `post(Receipt<ι>)` | returns `()` (the funds left through the rail) | returns `Money<C,S>` taken from the collection account (linear, must be used) |
| `capture()` | yes, from `Reserved` | **no** |
| `void` | returns the funds to the wallet | cancels the expectation |

A rail operation declares which one it takes: an operation with `custody = outbound` takes a
`Hold`, and one with `custody = internal` takes a `Collection` (N0903 if an adapter disagrees,
`08-rails.md`). A `Collection<R,…>` belongs to the rail binding `R` that created it: passing it
to an operation of another binding is **N0308** (ADR-0023). Both share one typestate, tracked
statically:

```
Reserved --rail call (borrow)---> Pending
Reserved --void(reason)---------> Voided     (terminal; voluntary, before any rail call)
Reserved --capture()------------> Captured   (terminal; Hold only; funds become Money)
Reserved --split_by(…)----------> Split      (terminal; Hold only; the parts are new holds)
Pending  --post(Receipt<ι>)-----> Posted     (terminal)
Pending  --void(Abort<ι>)-------> Voided     (terminal)
Reserved, Pending --escalate----> Escalated  (terminal from the program's view; human queue)
```

There is no program-level `expire` (ADR-0022, R3): expiry is a runtime action on unowned holds
only (see **Expiry** below). Any operation not listed for the current state is **N0103**,
including a second rail call on a `Pending` hold (ADR-0023). `@copy` reads (`.amount`,
`.expiry`) are allowed in `Reserved` and `Pending`.

- `wallet.reserve(amount: Amount<C,S>, expires = Duration)` returns
  `Result<Hold<C,ι>, Insufficient>` with a fresh `ι`: reserving fails when the balance is too
  low. `Insufficient` is copy (`.reason`, `.requested`, `.available`).
- A rail operation borrows its hold or collection and moves it to `Pending`. From `Pending`
  it can only be settled with evidence **for the same hold** (N0107 otherwise), as the rail
  decided:
  - `post(r: Receipt<ι>)` consumes `r` and returns `()` for a `Hold`, or `Money` for a
    `Collection` (see the table);
  - `void(why: Abort<ι>)` consumes the evidence.
- `void(reason)` with a plain `Reason` is a **voluntary** void, allowed only from `Reserved`
  (N0103 from `Pending`).
- `escalate(hold)` (any non-terminal state) routes the hold to the human queue and consumes
  only the hold. `escalate(hold, e)`, where `e` is a `Receipt<ι>`, `Abort<ι>` or `Probe<ι>` of
  the same hold (N0107), also consumes `e`, and the escalation record stores it. There is no
  implicit consumption: evidence that is neither used nor escalated is N0102. A hold-bound
  probe can only be escalated this way (N0108).
- `hold.capture() -> Money<C,S>` (`Hold` only) captures the reserved funds inside our own
  ledger, with no rail involved (e.g. the sender's balance in a remittance).
- `acct.hold_funds(m: Money<C,S>, expires = D) -> Hold<C,ι>` deposits linear funds into an
  account and immediately reserves them (fresh `ι`), so they can be sent out through a rail.
- `hold.split_by(list, f) -> [(T, Hold<C>)]` pairs each element of `list` with a new hold of
  amount `f(element)`, each with a fresh `ι` packed in the list (ADR-0022), and moves the
  parent to `Split`. `f` must be pure (**N0606**), and `T` must be Copy (**N0112**)
  (ADR-0023). Each part has a unique `@copy` **`id`**: derive per-part idempotency keys from
  it, `batch.derive(part.id)` (ADR-0024). The parts sum to the parent (checked statically
  when amounts are literal/derived, else dynamically with a generated assertion + N0110
  warning).
- **A failed split assertion** (a `split_by` of a hold, or a `split` of `Money`) stops the flow
  and atomically escalates **everything the flow owns**: the parent hold, every other hold,
  all `Money` (to the suspense account, §11) and all evidence. No parts are created
  (ADR-0021, ADR-0024). The stopped flow's checkpoints are deleted in the same transaction,
  so no resume can revive it (ADR-0025). Values owned by a scheduled `defer` are not the
  flow's and are untouched. Inside a `defer` arm, the failure stops that arm and escalates
  everything the arm owns.
- Lists of holds are used with `for` only: `for (e, part) in parts { … }` gives each
  iteration a fresh hold name. Any other element access is **N0109**. Inside such a loop,
  `return` and `?` are **N0102**: the elements not yet visited would be dropped. Settle the
  current element (void or escalate it) instead, and do any `?` before the loop (ADR-0023).
- `hold.amount` and `hold.expiry` are `@copy` reads.
- **Expiry (ADR-0024).** The runtime auto-expires only a hold or collection that is
  `Reserved` and was **never sent** to a rail. Expiry is atomic with **aborting the flow that
  owns it**: the hold returns to its wallet (no rail was ever asked, so this is safe),
  everything else the flow owns is escalated, its checkpoints are deleted in the same
  transaction, and the flow is not resumed (ADR-0025). A `Pending` hold
  never expires; a `defer … until = hold.expiry` reaches its `Timeout` arm instead. Values moved
  into a scheduled `defer` are owned by the runtime scheduler, not by the flow (ADR-0023), and
  expiry never touches them.
- A hold or collection in state `Reserved` or `Pending` at the end of any path → **N0102**.
- Using a hold after a terminal transition, or an operation not allowed in its state or type
  (e.g. a voluntary `void` from `Pending`, `capture` on a `Collection`) → **N0103**, naming the
  state; such a use is never also N0101 (ADR-0042). A hold enters each arm of a
  `defer reconcile` in its state at the `defer`.
- Moving a `Pending` hold or its evidence anywhere but `post`, `void`, `escalate` or a
  `defer reconcile` in the same body → **N0111**.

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
- Compiles to a **durable state machine** persisted by the runtime (`07-runtime.md`). Each arm
  is **segmented and checkpointed like a flow** (§16, ADR-0024): it resumes after a crash, and
  a failed split assertion in an arm stops that arm only (§5).
- **Arms never re-run (ADR-0025).** The arm's first segment commits in the same transaction
  that marks the defer as running that arm. Every checkpoint stores its segment index, and a
  resumed arm continues from its last checkpoint, never from its beginning.
- The runtime calls the rail's status endpoint every `every`, until a definitive outcome or
  `until` elapses, then runs the matching arm exactly once. The runtime clamps `until` to the
  request's send time plus the adapter's `idempotency_retention`, because the rail's answers
  about the key mean nothing after that; each clamp is journaled (ADR-0025).
- All three arms are mandatory (N0204). For a probe `Probe<ι>`, the `Committed` and `Aborted`
  arms bind `Receipt<ι>` and `Abort<ι>` for the same hold. The `Timeout` arm must leave every
  captured linear value in a terminal state; `escalate(x)` is the usual choice.
- `until` is mandatory and must be a finite `Duration` or instant (**N0206**, ADR-0023): the
  termination of every flow with its defers depends on it.
- Header arguments (`every`, `until`) are evaluated first, as `@copy` reads, **before** the
  block captures anything, so `until = hold.expiry` reads the hold before it moves
  (ADR-0021).
- Captured variables: linear values used in the arms are **moved into** the deferred block.
  They are unusable after the `defer` statement (N0104 if used). Once scheduled, they are owned
  by the runtime scheduler, not by the flow (ADR-0023).
- `return` and `?` inside an arm are **N0316** (ADR-0029): an arm runs after the flow has
  returned, so there is nothing to return to.
- Inside the block, only effects allowed in reconciliation context may be used: no `session`
  steps, and no `reserve`, `hold_funds` or `expect` (N0603, `03-type-system.md` §7.1).

## 7. Idempotency

- `IdemKey` values are created only by `IdemKey::from(<stable business id>)`,
  `IdemKey::new()` (tests only; N0401 in non-test code), or `key.derive(<Copy value>)`.
- **The bytes of a key are fixed (ADR-0050)**, so every runtime sends the same key to a rail:
  - `IdemKey::from(v)` is `k:` followed by the first 32 hex characters (lowercase) of
    SHA-256 of the RFC 8785 (JCS) text of `v`'s journal value;
  - `k.derive(v)` is `k`, then `/`, then the same 32 hex characters for `v`;
  - the journal value is the runtime's: an `Int` is its decimal string, an `Amount` is
    `{ currency, minor, scale }` with `minor` a decimal string, a record is an object of its
    fields, a list an array, a hold `{ "hold": id }`, a `Result`'s `Err` payload sits under
    `error` and any other variant's under `value` (a variant with no payload is its tag
    alone, except `Ok`/`Err`, which carry `null`). `07` §1 says the same, and
    `tests/vectors/idemkey.json` is normative: every runtime must produce its keys exactly.
- Each effectful rail call requires an `IdemKey` argument.
- The same `IdemKey` value may not be passed to two different rail calls on the same path
  (N0402); use `key.derive("step")`.
- **A request is never sent twice (ADR-0039).** The rail adapter declares
  `idempotency = replay | reject`, which only says how a duplicate submission reads:
  - `replay` (Mojaloop): a repeated key gets the first request's result;
  - `reject` (GSMA MM): a repeated key is rejected, and a 409 is `Unknown`.
  Under both, recovery is only by the adapter's own `lookup` under the same key. After a
  timeout, a network error or a 5xx, the generated client asks it once; any further polling is
  the program's `defer reconcile`. The compiler selects the protocol from the adapter; the
  programmer never writes retry loops.
- **Flow invocations (ADR-0025).** The host starts a flow with an **invocation id**. The
  runtime records the invocation (id, flow, argument hash) in the transaction of the flow's
  first segment, and its result when it ends. A retry with the same id **never re-runs the
  flow**: it returns the recorded result, or awaits it while the flow runs. The same id with
  different arguments is refused to the host (`InvocationMismatch`). Host retries are
  therefore deduplicated per invocation, before any rail key is involved.
- **Keys bind holds (ADR-0024, ADR-0025).** On first use, the runtime binds
  `(rail binding, key)` to one hold. A hold makes at most one rail call (N0103), so the hold
  fixes the operation, amount and counterparty.
  - Reusing the key for **another hold** is never sent to the rail. It returns
    `Aborted(DuplicateKey)` for the new hold. That is a true abort, because the rail did
    nothing for that hold, so voiding it is safe. Such a hold has no bound key, and if it is
    escalated it can only be resolved as refunded (§11).
  - The only reuse for the **same** hold is a resume after a crash (§16). It never resends:
    it returns the original result, or the rail's current status for the key (by lookup or
    status): `Committed` or `Aborted` if final by then, else `Unknown` with the same probe
    binding.

## 8. Tariffs

```
tariff cash_out: Amount<XAF,0> -> Amount<XAF,0> {
  0 XAF ..= 5000 XAF       => 100 XAF
  5001 XAF ..= 50000 XAF   => 1.5% round up
  50001 XAF ..             => 750 XAF
}
```

- The domain is every `Amount ≥ 0` at the tariff's scale. Bands may not share an amount
  (**N0501**, the first such pair) and must leave none uncovered (**N0502**, the first amount
  missing): the first band starts at 0 and the last is open (`a ..`).
- A row's fee is an `Amount` of the tariff's currency and scale (N0301, N0302), or a percentage
  of the input with an explicit rounding. There are no floats.
- A tariff application `cash_out(amt)` returns an `Amount` (the fee) computed from a
  `@copy` read of `amt`. It is a pure function, compiled like one (ADR-0052). The fee must be
  funded — typically reserved together with `amt`.

## 9. Sessions (USSD)

```
session ussd PayMerchant(180s, 182 chars) {
  step ask_code   within 20s screen "Merchant code:" -> MerchantCode
  step ask_amount within 20s screen "Amount to pay merchant {ask_code}:" -> Amount<XAF,0>
  step confirm    within 30s screen "Pay {ask_amount} + 1% fee to {ask_code}? PIN:" -> Pin
  step execute    within 4s  screen "Request received. You will get an SMS." {
    match customer.verify_pin(confirm) {
      Ok(_)  => match Merchant::find(ask_code) {
        Some(m) => pay(customer, m, ask_amount, key)
        None    => sms(customer.msisdn, "Unknown merchant {ask_code}")
      }
      Err(_) => sms(customer.msisdn, "Wrong PIN, nothing was paid")
    }
  }
}
```

- Parameters: the total session budget and the screen size, in characters (ADR-0052).
- A session is a sequence of steps. Each `step` has a worst-case `within` budget, and the
  sum of the steps' budgets must be ≤ the session budget (**N0601**).
- A step `s … -> T` waits for an input of type `T`, which must be one the runtime reads from the
  subscriber's text (`MerchantCode`, `Pin`, `Msisdn`, `Int`, `String` or `Amount<C, S>`; else
  N0312), and binds it as `s` for the bodies and screens of the steps after it. Every session also binds `customer: Customer`, the subscriber
  who dialled, and `key: IdemKey`, fresh per USSD session. A step body sees nothing else.
- A step may have a body, checked like the body of `flow … within d` with `d` the step's
  budget: types, linearity, typestate, outcomes, idempotency, effects, and its worst case
  (**N0604** on the step). A flow it calls costs its own worst case.
- `screen "…"` is the text a step shows: an input step's prompt when it starts, or, for a step
  without `-> T`, the session's last screen once its body ends. Its worst-case length must fit
  the screen size (**N0602**, which reports the length and the limit). A screen is GSM-7 or
  UCS-2 (ADR-0057):
  - **GSM-7:** literal text counts in septets (the extension characters `€ [ ] { } \ ^ ~ |`
    count 2), against the session's `chars`.
  - **UCS-2**, when a literal has a character outside GSM-7 or a `String` is interpolated (it
    may hold any text): everything counts in UTF-16 code units, a character outside the BMP
    (an emoji) counting 2, against ⌊chars/2⌋.
  An interpolated value counts its maximum rendered length: `Msisdn` 16, `MerchantCode` 12,
  `Int` 20, and an amount the longest rendering over `[build] locale` up to its currency's
  `max` (§3.1), the largest `i64` without one; these render GSM-7 only. A `String` field counts
  its `@max_len(n)` characters, 2n code units; any other `String` is unbounded, so N0602.
- A `Pin` a step collects must be consumed, by `customer.verify_pin`, on every path (**N0609**).
- When a step exceeds its budget the USSD session ends. A body that has started runs to the end,
  or defers, exactly as a flow would, and its screen goes to the customer by SMS instead: the
  body's final segment writes it to the outbox in its own transaction, so a crash cannot lose it
  or send it twice.
  An input step that times out ends the session with nothing done.

## 10. Deadlines and effects

- `flow f(...) within 4s { ... }` declares a worst-case budget. It bounds an **uncrashed** run,
  from the invocation to its last segment commit. `defer` arms and crash recovery are outside
  it: arms run later, and recovery waits on a lease (ADR-0051 decision D7).
- Rail operations declare their own worst-case latency (`timeout`) in the adapter; a binding
  may tighten it (§11, N0918).
- The checker computes each path's worst case (`03-type-system.md` §7.2): a rail call costs
  twice its binding's timeout (the request, then the one lookup a lost answer gets, ADR-0039),
  `p.status()` one timeout, each ledger instruction the ledger latency, `fx::quote` the quote
  latency, a durable callee its own worst case; `journal` and `sms` cost nothing. Over the
  deadline → N0604; a loop over a list of unknown length whose body costs time → N0605.
- Effects are inferred, never declared: there is no syntax for an effect row (ADR-0051
  decision D5). A `defer reconcile` arm may not `reserve`, `hold_funds` or `expect`, directly
  or through a callee (N0603).

## 11. Rails

```
rail MTN_MoMo : GsmaMM_v1_2 { idempotency = reject, async = callback|poll, timeout = 3s }
```

Binds a local name to an adapter package (`08-rails.md`). A binding's `timeout` tightens the
adapter's, and may not exceed it (N0918): the checker's budgets, the generated client's
`connect` and the simulator use it (ADR-0051). Its `idempotency` and `async` are parsed but have
no effect yet: the adapter's values are used, and a value that differs from them is warned about
(N0919). A decimal duration does not lex (N0020): write `1500ms`, not `1.5s`.
Adapter operations are called with
`::` — `MTN_MoMo::debit(collection, payer, key)`. An operation that takes a `Hold` or
`Collection` borrows it (§2) and returns `Outcome<ι>` for it; the adapter loader rejects a
plain `Outcome` there (N0902). `custody = outbound` operations take a `Hold`, and
`custody = internal` operations take a `Collection` from the same binding's
`R::expect(amount, expires = D)` (§5, N0903, N0308).

**Collection accounts.** Each rail binding `R` has its own collection account (ADR-0023); two
bindings of the same adapter never share one. `nolos.toml` will configure it per binding,
`[rails.MTN_MoMo] collection_account = "…"`; until then the runtime derives the account from the
binding, `K:${binding}`. A package's own adapter files are listed beside it, as
`[rails] adapters = ["rails/mtn_cm.rail.nolos"]`, and imported as `rails::mtn_cm` (ADR-0062). The runtime keeps one sub-account per currency (`K_{R,c}`), and
`owed`, `U` and settlement are per currency (ADR-0025). `R::collection` has type `CollectionAccount`, a handle distinct
from `Wallet` and `Account`. Programs can name it (for example in journal entries) but cannot
move money in or out of it:
- it has no `reserve`, `credit`, `debit`, `hold_funds` or `capture` (**N0307**);
- it is not accepted where a `Wallet` or `Account` is expected (N0307).

Money enters it only through **deposit events** `Deposit(binding, rail ref, amount, key)`,
recorded from callbacks, statement imports or account notifications, separately from outcome
reports; a report never moves money (ADR-0025). A deposit is matched **only by the
idempotency key** of the request it settles (ADR-0049): it counts for the open collection sent
under `key` on that binding, up to its **expected amount**, as that collection's recorded
deposit. The excess, a deposit with no key, a deposit whose key names no open collection, and a
deposit for a collection already closed go to the binding's **unattributed** bucket `U(K)`, one
record each (ADR-0024, ADR-0025). A deposit is never attributed by amount, order or any other
guess. A collection is
delivered `Committed` only when the rail reports a commit **and** its recorded deposit equals
the expected amount; until both agree it is `Unknown`, and any mismatch (a deposit with an
abort, a commit with no deposit by `until`, a short or long deposit) is journaled and opens a
reconciliation exception. `U(K)` is owed and cannot be settled until a human attributes it from rail
statements. Money leaves only through `post(receipt)` on a `Collection`, which returns that
amount as `Money`, through attribution, or through runtime settlement outside flows.
Settlement may withdraw only `W(K) − owed(K) − U(K)`, where
`owed(K)` is the total expected amount of **every** collection of that binding in `Pending`
or `Escalated`, whatever the rail's outcome (ADR-0022, ADR-0025). The runtime can compute that without knowing the
rail's answers. This keeps every committed collection postable: invariant 6 of
`formal/lambda-nolos.md`. When a human resolves an escalated collection (received: the funds
are moved to the policy's `collection_received` destination and journaled; or not received: it
is closed), it leaves
`owed(K)` (ADR-0023). *Received* moves the collection's **recorded** deposit (ADR-0025). The runtime ledger enforces the same rule for hosts, which could
otherwise pass a collection account's ID as a `Wallet`.

**Escalation and human resolution (ADR-0024, ADR-0058).**
The runtime's `EscalationQueue` (`list`, `show`, `resolve`, `approve`) and the
`nolos escalations` command implement these rules (`07` §1). A person names the evidence; the
evidence decides the outcome, and an outcome other than the one the person expects is refused.
A resolved hold is `Delivered` or `Refunded`, and a resolved collection `Resolved`.
- Escalated `Money` (from a stopped flow, or `escalate` of money parked by the runtime) moves
  to a durable **suspense account** (one per currency), in the same ledger transaction as the
  escalation, as one **suspense record** (currency, amount, origin) per escalation
  (ADR-0025). Like a collection account, it is not a `Wallet`.
- An escalation is closed only by a human recording **evidence** (ADR-0024, ADR-0025). The
  escalation record stores the evidence and the approvers' identities, and a close without
  evidence is refused. Evidence is one of:
  - a **final rail outcome**: a status for the key, fetched by the runtime, or a rail
    statement line referencing it. It must name the escalation's `(key, hold)`, with the key
    bound to that hold, and be final under the runtime's own rule (`aborts_final`,
    `abort_final_after`, the amount match, `not_found_final_after`): a raw `"failed"` from a
    rail with `aborts_final = false` before `abort_final_after` is not evidence, and a failed
    statement line is final only `abort_final_after` after its own time (ADR-0058 Q-R2). A
    person names the evidence by reference; nobody types a status or an amount;
  - **never sent**: a final "not found" (A4, §4), or the runtime's own record of an
    `Aborted(DuplicateKey)`. It allows only *refunded* or *not received*;
  - **internal origin**: for a suspense record whose money came from our own ledger
    (capture, convert, merge), the journal entries showing that origin.

  Each deposit (rail reference) and each statement line justifies **at most one**
  resolution. The resolutions are:
  - an outbound `Hold` with a final commit for its amount is resolved **delivered** (as if
    posted);
  - one with a final commit for `n′ < n` is resolved **partially delivered**: `n′` delivered,
    `n − n′` refunded. A commit above `n` is resolved delivered, and the excess is journaled
    as a rail dispute (it is not money of our ledger);
  - one with a final abort, or never sent, is resolved **refunded** (funds back to the source
    wallet). A hold aborted with `Aborted(DuplicateKey)` can only be refunded;
  - an escalated `Collection` is resolved received (its recorded deposit, to the
    `collection_received` destination) or not received (ADR-0023). A deposit recorded for it
    with failure evidence is refused: it is a reconciliation exception;
  - a reconciliation exception is closed once its hold is resolved, on evidence about its key;
  - a **suspense record** or an **unattributed record** is released **in full**, never in
    part, to the destination set for its kind and currency in `nolos.toml`
    (`[escalation.destinations]`), not chosen by the approver. A kind with no destination
    cannot be released, and config validation reports it.
- **Maker-checker.** Above an amount configured per currency in `nolos.toml`
  (`[escalation] second_approver_above = { XAF = "1000000 XAF" }`), closing needs a second
  approver different from the first: the first stores a proposal, which moves nothing, and the
  second approves it after the evidence is validated again. The threshold applies **per
  record**, so splitting cannot avoid it (ADR-0025). A currency with no threshold always needs
  two approvers.
- A deposit that arrives after its collection was closed goes to `U(K)`.

## 12. Control flow

- `if/else`, `match`, `let`, `return`, `for x in list { ... }` over **finite** lists
  (lists come from flow arguments, which are Copy, or `split_by`; no ranges without literal
  bounds). `return` and `?` inside a loop over a list of holds are N0102 (§5).
- No `while`, no recursion (N0701 on a call cycle).
- Blocks are expressions; the last expression is the value.

## 13. Audit

Every ledger effect (`reserve`, `post`, `void`, `credit`, `capture`, `convert`, `escalate`,
`hold_funds`, `expect`, `split_by`, `absorb_into`) and every rail call emits a journal entry automatically, in
any flow, `fn` or `defer` arm (ADR-0033). `@audit` is the default. `@audit(off, "reason")` turns
this off for one item and its arms, and a missing or empty reason is **N0703**. An entry never
contains a `Pin` (ADR-0026).

## 14. Annotations

`@audit`, `@audit(off, "reason")`, `@test`, `@copy` (on record fields), `@deprecated`,
`@max_len(n)` (on String fields, used by screen checks). Annotations and `///` doc comment
lines may come in any order before an item (ADR-0015).

Inside `@test` functions, the prelude function `assert(cond: Bool)` fails the test when
`cond` is false. Calling it anywhere else is N0702.

## 15. Localized keywords (ADR-0056)

A package may allow French keywords with `[package] keywords = "fr"` in `nolos.toml` (default
`"en"`; any other value is N0909). The French table (`02` §2.2) maps each French keyword to its
canonical token, for example `flux` → `flow` and `soit` → `let`.

- **One language per module.** Under `"fr"` both tables are reserved in every module. Each
  module is English or French, set by its first keyword that belongs to one language only.
  `rail`, `session` and `type` are the same in both and decide nothing. A keyword of the other
  language is N0017, reported once per module.
- **English packages are unchanged.** Without `"fr"`, French words are ordinary names.
- **Names stay English.** Prelude names, named arguments (`expires`, `every`, `until`) and the
  adapter dialect are not keywords and are not translated. The prelude and adapters are English.
- **The AST is canonical.** It holds canonical tokens only, and a boolean literal is `true` or
  `false` whatever its spelling, so a French module and its English twin have the same AST and
  everything after it.
- **Tools.** `nolos fmt` prints each module in its own language. Diagnostics are in English;
  localised diagnostics are open question Q4.

## 16. Durability (ADR-0024)

Every flow, every `defer reconcile` arm, and every `fn` that reaches a rail call is a **durable
segmented state machine** (ADR-0033). A checkpoint's continuation is a stack of frames, whose
depth has a static bound because recursion is forbidden (N0701):
- **Segments** split at rail calls and status requests. All ledger effects of one segment form **one atomic
  ledger transaction**.
- **Write-ahead.** Before each rail request, a **checkpoint** (continuation, the linear values
  the flow owns, the key, the hold and its `Pending` state, the request hash) is written in
  that same transaction (ADR-0023 decision 12).
- **Segment index.** Every checkpoint stores its segment index, so a flow or arm resumes
  from its last checkpoint and never re-runs a committed segment (ADR-0025).
- **Resume never resends (ADR-0025).** After a crash the runtime resumes from the last
  checkpoint. A request whose checkpoint was written is resumed **only by lookup or status**,
  even if it was never transmitted. "Not found" stays `Unknown` until
  `not_found_final_after`, then is final as never received (A4, §4); the program reaches
  `Timeout` and escalates, and a human refunds with "never sent" evidence.
- **Invocations.** A flow invocation is recorded with its first segment; a host retry with
  the same invocation id never re-runs it (§7).
- **Aborts.** A flow stopped by a failed split or an expiry has its checkpoints deleted in the
  stopping transaction (§5).
- **Crash equivalence.** An execution with crashes ends in the same ledger state as one
  without, **up to a renaming of hold names** (`formal/lambda-nolos.md`). The simulator's
  `crash_after(n)` must restore an equivalent state, compared modulo generated ids.

Internal transfers within our ledger involve no rail: `capture` followed by `credit` (the
`InternalLedger` adapter was removed, ADR-0024).
