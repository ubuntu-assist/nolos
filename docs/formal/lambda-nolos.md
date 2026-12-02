# λ-Nolos — the formal core

This document defines **λ-Nolos**, a minimal calculus for the part of Nolos that the core
guarantees depend on:

- `Amount` (copy) and `Money` (linear);
- outbound `Hold`s and internal-custody `Collection`s (linear, with typestate and a hold name);
- `Outcome` with `Committed`, `Aborted` and `Unknown`, and linear rail evidence;
- `defer reconcile`.

It gives the syntax, the typing rules, a small-step semantics, and proof sketches of:
- **preservation** and **progress**;
- **erasure**: the runtime needs no oracle;
- **termination** and **liveness**;
- **crash equivalence**: crashes do not change the outcome, up to renaming (ADR-0024,
  ADR-0025);
- **conservation**;
- **agreement with the rail**;
- **no orphaned holds**.

§7 records how ADR-0021 resolved the issues the first version found in
`docs/03-type-system.md` (F1–F10). §8 records how ADR-0022 resolved the independent review
(items 1–8, R1–R7, M4–M7). §9 records how ADR-0023 resolved the second review (C1, H1–H4,
M1–M7 and the low-severity items). §10 records how ADR-0024 resolved the third review (model
versus reality: keys, durability, probes, suspense, human resolution). §11 records how
ADR-0025 resolved the runtime-layer review (invocations, resume without resend, deposits,
per-record suspense).

It was written for milestone M2 (`docs/11-roadmap.md`) and is referenced from
`docs/03-type-system.md` §10. It has not been mechanised; a Lean 4 version is optional future
work.

**Scope.** Left out on purpose, because each is orthogonal to the guarantees studied here:
- scales (index `Amt` and `Money` by `S`; the rules are unchanged). Currencies appear only
  where `convert` needs two of them (§2.5); every other rule uses one currency;
- time budgets (G4), sessions and tariffs;
- allowances (until M8, ADR-0024);
- functions and loops;
- lists, except through the packing rules of §2.6, which are what `split_by` produces and
  what `for` over a list of holds uses.

Leaving out functions and lists is sound because of a surface rule (ADR-0023, C1, N0111): a
`Hold` or `Collection` in any written type is `Reserved`, and a `Pending` hold or its
evidence never crosses a call, a `return` or an aggregate. So a function or a list only ever
sees `Θ[ι, R]` values, which T-Pack/T-Unpack and ordinary substitution already cover. All
`Pending` reasoning happens inside one term, which the calculus models in full.

Amounts are natural numbers of minor units, so no floats appear anywhere. `Account` is
modelled as `Wallet` (the calculus only needs `credit` and `hold_funds` on it). A plain
`Probe` (from an outcome not tied to a hold) carries no money and is not modelled: every
probe here is hold-bound.

**Assumptions.**
- **A1 (rail honesty), per key (ADR-0024).** Every report a rail makes about the operation
  bound to an idempotency key (immediate result, status, callback, retry, lookup) agrees with
  one fate `F(ι)` that never changes once final. The model
  builds A1 in: every rule that reports a fate reports `F(ι)` or `Unknown`. Rails with
  `aborts_final = false` meet A1 because the runtime delivers their non-final failures as
  `Unknown` (`08-rails.md`). A rail that breaks A1 anyway is detected at runtime and escalated
  (`07-runtime.md`); agreement (§5.6) is guaranteed only under A1.
- **A1′ (time-based finality, ADR-0023).** For a rail with `aborts_final = false`, a failure
  becomes final `abort_final_after` after it is reported, and the rail never commits after
  that. The runtime reports `Aborted` only once the failure is final, so in the model the
  fate is `A` exactly when `Aborted` is reported. A later commit breaks A1′ and is escalated
  at runtime.
- **Amounts (ADR-0023, M1).** A rail may commit an amount other than the hold's. The model
  gives such an operation the fate `M(n′)`. It is never reported as committed: only
  `Unknown`, and then `Timeout` (§3).
- **A2 (fairness).** The runtime eventually processes every deferred entry, by resolving it
  or timing it out by its `until`, and eventually delivers every sent request (§3.2). A2 is
  needed only to map real executions onto the finite executions of the model (§5.4).
- **A3 (finite environment, ADR-0024).** Environment events are finite in any execution:
  crashes (R-Crash), deposits (R-Deposit, ADR-0025), and human actions. A rail
  that deposits forever, or a runtime that crashes forever, makes no execution terminate, so
  termination is stated under A3.
- **A4 (honest "not found", ADR-0025).** A rail that answers "not found" for a key
  `not_found_final_after` or more after its request was checkpointed never received that
  request and never will. The model gives such a request the fate `N`, reported only as
  `Unknown` (§3.2); the runtime never resends it, and a human refunds it with "never sent"
  evidence.
- **Invocations (ADR-0025).** A host retry with the same invocation id never starts a second
  thread: the runtime returns the first invocation's result. The model therefore has one
  thread per invocation, and host retries need no rule.

---

## 1. Syntax

### 1.1 Types

```
σ ::= R | P                                  typestates: Reserved, Pending
Θ ::= Hold | Coll_ρ                          the two custody type constructors
τ ::= Amt | Unit | Wallet | Insufficient     copy
    | Key                                    copy: idempotency keys (ADR-0024)
    | Quote[c₁, c₂]                          affine: FX quotes (ADR-0025)
    | Money | Hold[ι, σ] | Coll[ρ, ι, σ]     linear
    | Probe[ι] | Rcpt[ι] | Abrt[ι]           linear evidence about hold ι
    | Outcome[ι] | τ ⊗ τ                     linear
    | ∃ι. Hold[ι, R]                         linear, packed (§2.6)
```

- `ι` ranges over **hold names**. Statically, a name is introduced fresh when a hold or
  collection is created or unpacked. At runtime every creation allocates a new name
  (**per evaluation**).
- `Hold[ι, σ]` is an **outbound** hold: it sets aside a wallet's funds to send out.
  `Coll[ρ, ι, σ]` is an **internal-custody** collection from `expect_ρ`: it records an
  expected deposit on the collection account `K_ρ` of the rail binding `ρ`, and sets aside
  nothing. Rules written with `Θ[ι, σ]` apply to both. Each binding has its own account
  (ADR-0023, H2), and a collection can be called only through its own binding (N0308).
- `Rcpt[ι]` is evidence that the rail **committed** the operation on `ι`. `Abrt[ι]` is
  evidence that it **aborted** it. `Probe[ι]` lets the program ask again. All three are
  linear and belong to `ι`.
- `Θ[ι, P]` (**Pending**) has been sent to a rail and is not settled. The terminal states
  (Posted, Voided, Escalated, Captured, Expired) have no type: a settled hold no longer exists
  as a value.

`copy(τ)` holds exactly for `Amt`, `Unit`, `Wallet`, `Insufficient` and `Key`. `aff(τ)` holds
exactly for `Quote[c₁, c₂]` (ADR-0025): an affine value is used at most once and may be
dropped. Every other type is linear.

**Currencies (ADR-0024).** `Amt` and `Money` carry an implicit currency `c`. Every rule except
T-Convert relates values of one currency, and we omit `c` there. A quote `q : Quote[c₁, c₂]` is
a value with a rate function `q(n) = (u, v)` (of `n` units of `c₁` it uses `u ≤ n` and yields
`v` units of `c₂`; rounding is part of the quote) and a maximum `max(q)` (ADR-0025). Its expiry
is a point in time, which the model abstracts (§3.2).

**Accounts are per currency (ADR-0025).** Every account holds one currency. Collection
accounts, the suspense account, `U`, `I` and `S` exist per currency: `K_ρ` stands for
`K_{ρ,c}`, `Z` for `Z_c`, and so on, for the currency `c` of the rule at hand.

**Accounts that are not wallets.** Wallet constants `w` range over a set `𝒲`. Three kinds of
ledger account are **not** in `𝒲`, so no term denotes them:
- the collection accounts `K_ρ` of every binding `ρ`;
- the **suspense account** `Z`, which holds escalated `Money` (ADR-0024; it replaces the
  former counter `X`), one record per escalation (ADR-0025);
- the **FX desk** accounts `FX_c`, one per currency (ADR-0024).

They are balances in `W` like any account; only the rules that name them change them.

**The collection accounts.** `K_ρ ∉ 𝒲` for every binding `ρ`. No term denotes a `K_ρ`; only `expect_ρ`, `call_ρ` and
`post` on a `Coll[ρ, …]` reach it, implicitly. Where a statement concerns one binding, `K`
stands for `K_ρ`. This is the calculus side of `CollectionAccount` (`01-language-spec.md` §11,
N0307).

**`Remainder` (M4).** The spec's `split` returns `(Money, …, Remainder<C>)`. `Remainder` is
`Money` restricted to `credit`, `into_money` and `absorb_into`, so the calculus's
`split : Money ⊗ Money` models it without loss: every rule that consumes the remainder
consumes `Money`.

### 1.2 Expressions

```
e ::= x | n | () | w | ins                   variables, amounts (n ∈ ℕ), unit, wallets,
                                             the Insufficient value
    | e + e                                  amount arithmetic
    | (e, e) | let (x, y) = e in e           linear pairs
    | let x = e in e | e ; e
    | case reserve(w, e) of { Ok(x) ⇒ e | Err(y) ⇒ e }    may fail
    | let x = expect_ρ(e) in e               a collection on K_ρ
    | let x = hold_funds(w, e) in e          deposit Money into w and reserve it at once
    | call_ρ(e, k) | status(e)               rail call through binding ρ with key k (borrows);
                                             status poll at the probe's own binding
    | peek(e)                                @copy read of the amount of a hold or Money (borrows)
    | case convert(e, q) of { Ok(x, d) ⇒ e | Err(y, m) ⇒ e }   FX against the desk (ADR-0024)
    | post(e, e) | void(e) | void(e, e)      settle
    | escalate(e) | escalate(e, e) | capture(e)
    | pack(e) | let x = unpack(e) in e       existential packing of holds (§2.6)
    | split_by(e, [e, …, e])                 split a hold into packed parts (§2.6)
    | split(e, e) | merge(e, e) | credit(w, e)
    | case e of { Committed(r) ⇒ e | Aborted(a) ⇒ e | Unknown(p) ⇒ e }
    | defer(e) { Committed(r) ⇒ e | Aborted(a) ⇒ e | Timeout ⇒ e }
```

Runtime values (they never appear in source programs):

```
v ::= n | () | w | ins | k | q | (v, v) | money n | hold ι | coll_ρ ι | pack(hold ι)
    | probe ι | rcpt ι | abrt ι | Committed(rcpt ι) | Aborted(abrt ι) | Unknown(probe ι)
```

and one runtime term that is not a value: **`⟦θ ι, k⟧`**, a thread waiting for the rail's
report on the request sent under key `k`. This is the checkpoint of the durable flow
(§3.2, ADR-0024).

### 1.3 How surface Nolos maps to λ-Nolos

| Nolos | λ-Nolos |
|---|---|
| `let hold = from.reserve(amt, expires = D)?` | `case reserve(from, amt) of { Ok(hold) ⇒ … ∣ Err(y) ⇒ (return Err(y)) }` (expiry left out) |
| `let c = R::expect(amt, expires = D)` | `let c = expect_R(amt) in …` |
| `let h = acct.hold_funds(m, expires = D)` | `let h = hold_funds(acct, m) in …` |
| `let parts = h.split_by(list, f)` | `split_by(h, [f(x₁), …, f(x_k)])` (`f` pure, so each `f(xᵢ)` is an `Amt` term) |
| `match R::op(hold, …, key) { … }` | `let (hold, o) = call_R(hold, key) in case o of { … }` (the borrow, threaded) |
| `p.status()` | `status(p)` (asks the probe's own binding; `R::status(p)` across bindings is N0207, not a term) |
| `m.amount` | `let (n, m) = peek(m) in …` |
| `convert(m, quote, round = R)` | `case convert(m, q) of { Ok(x, dust) ⇒ … ∣ Err(y, m) ⇒ … }` |
| `hold.amount`, `until = hold.expiry` | `let (n, hold) = peek(hold) in …` (the `@copy` read, threaded) |
| `hold.post(r)` | `post(hold, r)`: `Unit` for a `Hold`, `Money` for a `Coll` |
| `hold.void(why)` in an `Aborted(why)` arm | `void(hold, why)` |
| `hold.void(reason)` before any rail call | `void(hold)` |
| `hold.capture()` | `capture(hold)` (`Hold` only) |
| `escalate(hold)`, `escalate(hold, e)` | `escalate(hold)`, `escalate(hold, e)` |
| `for (x, part) in parts { … }` | one `let part = unpack(packed) in …` per element |
| `defer reconcile(p, every = …, until = …) { … }` | `defer(p) { … }` (header read first; schedule abstracted, §3.3) |
| `split(m, [a])`, `split(m, [10%], round = R)` | `split(m, a)` (a `Percent` part is turned into an `Amt` by its rounding mode at the surface, N0304) |
| `acct.credit(m)` | `credit(acct, m)` (`Account` as `Wallet`) |

---

## 2. Typing

The judgement is `Γ; Δ ⊢ e : τ`:
- `Γ` is the **copy** context. It allows weakening and contraction.
- `Δ` is the **linear** context. Every variable in it must be used exactly once, except
  that a variable of affine type may be left unused (T-Weaken-Aff below, ADR-0025).
- `Δ₁ ⊎ Δ₂` splits a linear context into two disjoint parts.

### 2.1 Constants and variables

Every constant is typed with an **empty linear context** (review item 7):

$$
\frac{n \in \mathbb{N}}{\Gamma;\ \cdot \vdash n : \mathsf{Amt}}\;\text{(T-Num)}
\qquad
\frac{}{\Gamma;\ \cdot \vdash () : \mathsf{Unit}}\;\text{(T-Unit)}
\qquad
\frac{w \in \mathcal{W}}{\Gamma;\ \cdot \vdash w : \mathsf{Wallet}}\;\text{(T-Wallet)}
\qquad
\frac{}{\Gamma;\ \cdot \vdash \mathsf{ins} : \mathsf{Insufficient}}\;\text{(T-Ins)}
$$

$$
\frac{x : \tau \in \Gamma}{\Gamma;\ \cdot \vdash x : \tau}\;\text{(T-Var-Copy)}
\qquad
\frac{}{\Gamma;\ x{:}\tau \vdash x : \tau}\;\text{(T-Var-Lin)}
$$

Runtime values are typed the same way with a hold typing `Σ : ι ↦ (σ, Θ)`:
`money n : Money`, `hold ι : Hold[ι, σ]` or `coll_ρ ι : Coll[ρ, ι, σ]` when `Σ(ι) = (σ, Θ)`,
`probe ι : Probe[ι]`, `rcpt ι : Rcpt[ι]`, `abrt ι : Abrt[ι]`, and `pack(hold ι) : ∃ι.Hold[ι, R]`.
Each also has an empty `Δ` (§4, invariant 1).

### 2.2 Structural rules

$$
\frac{\Gamma;\Delta_1 \vdash e_1 : \tau_1 \quad \mathrm{copy}(\tau_1) \quad \Gamma, x{:}\tau_1;\Delta_2 \vdash e_2 : \tau}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{let}\ x = e_1\ \mathsf{in}\ e_2 : \tau}\;\text{(T-Let-Copy)}
\qquad
\frac{\Gamma;\Delta_1 \vdash e_1 : \tau_1 \quad \neg\mathrm{copy}(\tau_1) \quad \Gamma;\Delta_2, x{:}\tau_1 \vdash e_2 : \tau}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{let}\ x = e_1\ \mathsf{in}\ e_2 : \tau}\;\text{(T-Let-Lin)}
$$

$$
\frac{\Gamma;\Delta_1 \vdash e_1 : \tau_1 \quad \Gamma;\Delta_2 \vdash e_2 : \tau_2}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash (e_1, e_2) : \tau_1 \otimes \tau_2}\;\text{(T-Pair)}
\qquad
\frac{\Gamma;\Delta_1 \vdash e_1 : \tau_1 \otimes \tau_2 \quad \Gamma;\Delta_2, x{:}\tau_1, y{:}\tau_2 \vdash e_2 : \tau}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{let}\ (x, y) = e_1\ \mathsf{in}\ e_2 : \tau}\;\text{(T-LetPair)}
$$

$$
\frac{\Gamma;\Delta_1 \vdash e_1 : \mathsf{Unit} \quad \Gamma;\Delta_2 \vdash e_2 : \tau}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash e_1 ; e_2 : \tau}\;\text{(T-Seq)}
\qquad
\frac{\Gamma;\Delta_1 \vdash e_1 : \mathsf{Amt} \quad \Gamma;\Delta_2 \vdash e_2 : \mathsf{Amt}}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash e_1 + e_2 : \mathsf{Amt}}\;\text{(T-Add)}
$$

$$
\frac{\Gamma;\Delta \vdash e : \tau \quad \mathrm{aff}(\tau')}
     {\Gamma;\Delta, x{:}\tau' \vdash e : \tau}\;\text{(T-Weaken-Aff)}
$$

There is **no contraction for `Δ`**, and **no weakening except of affine variables**
(T-Weaken-Aff, ADR-0025). That gives G1 for `Money`, holds, collections and evidence alike,
and makes a quote usable at most once. Affine variables are bound by T-Let-Lin, since
`¬copy(Quote)`. It is also why `let _ = e` and an expression statement whose
value is linear are rejected (ADR-0024, M-5, N0102). A wildcard binder never uses the
variable, and T-Var-Lin is the only way to use it, so the program would need weakening.

### 2.3 Creating holds and collections

$$
\frac{\Gamma;\Delta_1 \vdash e_a : \mathsf{Amt} \quad
      \Gamma;\Delta_2, x{:}\mathsf{Hold}[\iota, R] \vdash e_1 : \tau \quad
      \Gamma, y{:}\mathsf{Insufficient};\Delta_2 \vdash e_2 : \tau \quad
      \iota \notin \mathrm{names}(\Gamma, \Delta_2, \tau)}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{case}\ \mathsf{reserve}(w, e_a)\ \mathsf{of}\ \{\mathsf{Ok}(x) \Rightarrow e_1 \mid \mathsf{Err}(y) \Rightarrow e_2\} : \tau}\;\text{(T-Reserve)}
$$

$$
\frac{\Gamma;\Delta_1 \vdash e_a : \mathsf{Amt} \quad \Gamma;\Delta_2, x{:}\mathsf{Coll}[\rho, \iota, R] \vdash e : \tau \quad \iota \notin \mathrm{names}(\Gamma, \Delta_2, \tau)}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{let}\ x = \mathsf{expect}_\rho(e_a)\ \mathsf{in}\ e : \tau}\;\text{(T-Expect)}
$$

$$
\frac{\Gamma;\Delta_1 \vdash e_m : \mathsf{Money} \quad \Gamma;\Delta_2, x{:}\mathsf{Hold}[\iota, R] \vdash e : \tau \quad \iota \notin \mathrm{names}(\Gamma, \Delta_2, \tau)}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{let}\ x = \mathsf{hold\_funds}(w, e_m)\ \mathsf{in}\ e : \tau}\;\text{(T-HoldFunds)}
$$

The two branches of T-Reserve are additive. The fresh name exists only in the `Ok` branch.

**`Δ₁` and freshness (ADR-0023, M6).** The side conditions mention `Δ₂` but not `Δ₁`. In
T-Reserve and T-Expect, `Δ₁ ⊢ e_a : Amt`, and no rule produces an `Amt` while consuming a
linear value, so `Δ₁ = ·`. In T-HoldFunds, `Δ₁` is consumed by `e_m` before the name exists.
So freshness with respect to `Δ₁` is automatic in all three rules.

### 2.4 Rail calls, reads and settling (typestate)

$$
\frac{\Gamma;\Delta \vdash e : \Theta[\iota, R] \quad \Theta = \mathsf{Hold} \text{ or } \Theta = \mathsf{Coll}_\rho \quad \Gamma;\cdot \vdash k : \mathsf{Key}}
     {\Gamma;\Delta \vdash \mathsf{call}_\rho(e, k) : \Theta[\iota, P] \otimes \mathsf{Outcome}[\iota]}\;\text{(T-Call)}
\qquad
\frac{\Gamma;\Delta \vdash e : \mathsf{Probe}[\iota]}
     {\Gamma;\Delta \vdash \mathsf{status}(e) : \mathsf{Outcome}[\iota]}\;\text{(T-Status)}
\qquad
\frac{\Gamma;\Delta \vdash e : \tau \quad \tau \in \{\Theta[\iota, \sigma], \mathsf{Money}\}}
     {\Gamma;\Delta \vdash \mathsf{peek}(e) : \mathsf{Amt} \otimes \tau}\;\text{(T-Read)}
$$

The awaiting term of a durable flow is typed like the call it replaced:

$$
\frac{\Sigma(\iota) = (P, \Theta) \quad \Gamma;\cdot \vdash k : \mathsf{Key}}
     {\Gamma;\cdot \vdash_\Sigma \llbracket \theta\,\iota, k \rrbracket : \Theta[\iota, P] \otimes \mathsf{Outcome}[\iota]}\;\text{(T-Await)}
$$

$$
\frac{\Gamma;\Delta_1 \vdash e_1 : \mathsf{Hold}[\iota, P] \quad \Gamma;\Delta_2 \vdash e_2 : \mathsf{Rcpt}[\iota]}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{post}(e_1, e_2) : \mathsf{Unit}}\;\text{(T-Post-Hold)}
\qquad
\frac{\Gamma;\Delta_1 \vdash e_1 : \mathsf{Coll}[\rho, \iota, P] \quad \Gamma;\Delta_2 \vdash e_2 : \mathsf{Rcpt}[\iota]}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{post}(e_1, e_2) : \mathsf{Money}}\;\text{(T-Post-Coll)}
$$

$$
\frac{\Gamma;\Delta_1 \vdash e_1 : \Theta[\iota, P] \quad \Gamma;\Delta_2 \vdash e_2 : \mathsf{Abrt}[\iota]}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{void}(e_1, e_2) : \mathsf{Unit}}\;\text{(T-Void-P)}
\qquad
\frac{\Gamma;\Delta \vdash e : \Theta[\iota, R]}
     {\Gamma;\Delta \vdash \mathsf{void}(e) : \mathsf{Unit}}\;\text{(T-Void-R)}
\qquad
\frac{\Gamma;\Delta \vdash e : \mathsf{Hold}[\iota, R]}
     {\Gamma;\Delta \vdash \mathsf{capture}(e) : \mathsf{Money}}\;\text{(T-Capture)}
$$

$$
\frac{\Gamma;\Delta \vdash e : \Theta[\iota, \sigma]}
     {\Gamma;\Delta \vdash \mathsf{escalate}(e) : \mathsf{Unit}}\;\text{(T-Esc-Hold)}
\qquad
\frac{\Gamma;\Delta_1 \vdash e_1 : \Theta[\iota, \sigma] \quad \Gamma;\Delta_2 \vdash e_2 : \varepsilon \quad \varepsilon \in \{\mathsf{Rcpt}[\iota], \mathsf{Abrt}[\iota], \mathsf{Probe}[\iota]\}}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{escalate}(e_1, e_2) : \mathsf{Unit}}\;\text{(T-Esc-With)}
$$

T-Call through binding `ρ` accepts any outbound `Hold`, but a collection only if it belongs to
`ρ` (`Coll_ρ`): a call through another binding has no rule (N0308, ADR-0023).

There is **no rule escalating a `Probe[ι]` alone** (review item 5). Every probe in the calculus
belongs to a hold, so it is escalated only together with it (N0108). There is also no
constructor for `Rcpt`, `Abrt`, `Probe` or `Outcome`: only T-Call and T-Status produce them
(N0310). The automaton:

```
Reserved --call----------------------> Pending        (borrow)
Reserved --void----------------------> Voided         (voluntary)
Reserved --capture (Hold only)-------> Captured
Reserved --split_by (Hold only)------> Split          (parts are new Reserved holds)
Pending  --post(Rcpt[ι])-------------> Posted         (Hold: Unit; Coll: Money from K)
Pending  --void(Abrt[ι])-------------> Voided
Reserved, Pending --escalate[, ev]---> Escalated      (ev of the same ι, stored in the record)
```

Every rule taking evidence requires the evidence's `ι` to equal the hold's: N0107 in the
implementation. There is no implicit consumption.

### 2.5 Money

$$
\frac{\Gamma;\Delta_1 \vdash e_1 : \mathsf{Money} \quad \Gamma;\Delta_2 \vdash e_2 : \mathsf{Amt}}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{split}(e_1, e_2) : \mathsf{Money} \otimes \mathsf{Money}}\;\text{(T-Split)}
\qquad
\frac{\Gamma;\Delta_1 \vdash e_1 : \mathsf{Money} \quad \Gamma;\Delta_2 \vdash e_2 : \mathsf{Money}}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{merge}(e_1, e_2) : \mathsf{Money}}\;\text{(T-Merge)}
\qquad
\frac{\Gamma;\Delta \vdash e : \mathsf{Money}}
     {\Gamma;\Delta \vdash \mathsf{credit}(w, e) : \mathsf{Unit}}\;\text{(T-Credit)}
$$

$$
\frac{\begin{array}{c}\Gamma;\Delta_1 \vdash e : \mathsf{Money}_{c_1} \quad \Gamma;\Delta_q \vdash q : \mathsf{Quote}[c_1, c_2] \\
      \Gamma;\Delta_2, x{:}\mathsf{Money}_{c_2}, d{:}\mathsf{Money}_{c_1} \vdash e_1 : \tau \quad
      \Gamma, y{:}\mathsf{Insufficient};\Delta_2, m{:}\mathsf{Money}_{c_1} \vdash e_2 : \tau\end{array}}
     {\Gamma;\Delta_1 \uplus \Delta_q \uplus \Delta_2 \vdash \mathsf{case}\ \mathsf{convert}(e, q)\ \mathsf{of}\ \{\mathsf{Ok}(x, d) \Rightarrow e_1 \mid \mathsf{Err}(y, m) \Rightarrow e_2\} : \tau}\;\text{(T-Convert)}
$$

The two branches of T-Convert are additive. On `Err`, the input `Money` comes back as `m` and
must be used (ADR-0024, settled point c). The quote is consumed in both branches (`Δ_q`), so
it cannot be used again (ADR-0025). `y` says why: the desk is short, the quote expired, or
`n > max(q)`.

### 2.6 Packed holds (lists, `for`)

$$
\frac{\Gamma;\Delta \vdash e : \mathsf{Hold}[\iota, R]}
     {\Gamma;\Delta \vdash \mathsf{pack}(e) : \exists\iota.\,\mathsf{Hold}[\iota, R]}\;\text{(T-Pack)}
\qquad
\frac{\Gamma;\Delta_1 \vdash e_1 : \exists\iota.\,\mathsf{Hold}[\iota, R] \quad \Gamma;\Delta_2, x{:}\mathsf{Hold}[\iota', R] \vdash e_2 : \tau \quad \iota' \notin \mathrm{names}(\Gamma, \Delta_2, \tau)}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{let}\ x = \mathsf{unpack}(e_1)\ \mathsf{in}\ e_2 : \tau}\;\text{(T-Unpack)}
$$

$$
\frac{\Gamma;\Delta \vdash e : \mathsf{Hold}[\iota, R] \quad \Gamma;\cdot \vdash e_i : \mathsf{Amt}\ (1 \le i \le k)}
     {\Gamma;\Delta \vdash \mathsf{split\_by}(e, [e_1, \dots, e_k]) : (\exists\iota.\,\mathsf{Hold}[\iota, R])^{\otimes k}}\;\text{(T-SplitBy)}
$$

A list of holds (the parts of `split_by`) is a sequence of packed values. `for` over it is one
`unpack` per element, each with a **fresh rigid** name `ι'` scoped to that iteration. Unpacking
is the *only* elimination for `∃`: there is no rule giving direct access to a packed element,
which is why element access is N0109.

T-SplitBy relies on three surface rules (ADR-0023, M5):
- `f` is pure (N0606), so each part `eᵢ = f(xᵢ)` is an `Amt` term with an empty `Δ`;
- the list's other components are Copy (N0112), so they live in `Γ` and the parts are the only
  linear values in the list;
- lists of linear values do not nest (N0112), so one level of packing suffices.

`for` over the parts may not `return` or use `?` (H1, N0102): in the calculus, every
`unpack`ed part must be consumed, and an early exit would skip the remaining `unpack`s.

### 2.7 Outcomes and deferred reconciliation

$$
\frac{\begin{array}{c}\Gamma;\Delta_1 \vdash e : \mathsf{Outcome}[\iota] \\
      \Gamma;\Delta_2, r{:}\mathsf{Rcpt}[\iota] \vdash e_c : \tau \quad
      \Gamma;\Delta_2, a{:}\mathsf{Abrt}[\iota] \vdash e_a : \tau \quad
      \Gamma;\Delta_2, p{:}\mathsf{Probe}[\iota] \vdash e_u : \tau\end{array}}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{case}\ e\ \mathsf{of}\ \{\mathsf{Committed}(r) \Rightarrow e_c \mid \mathsf{Aborted}(a) \Rightarrow e_a \mid \mathsf{Unknown}(p) \Rightarrow e_u\} : \tau}\;\text{(T-Case)}
$$

$$
\frac{\begin{array}{c}\Gamma;\Delta_1 \vdash e : \mathsf{Probe}[\iota] \\
      \Gamma;\Delta_2, r{:}\mathsf{Rcpt}[\iota] \vdash e_c : \mathsf{Unit} \quad
      \Gamma;\Delta_2, a{:}\mathsf{Abrt}[\iota] \vdash e_a : \mathsf{Unit} \quad
      \Gamma;\Delta_2 \vdash e_t : \mathsf{Unit}\end{array}}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{defer}(e)\ \{\mathsf{Committed}(r) \Rightarrow e_c \mid \mathsf{Aborted}(a) \Rightarrow e_a \mid \mathsf{Timeout} \Rightarrow e_t\} : \mathsf{Unit}}\;\text{(T-Defer)}
$$

- **G2 is syntactic.** `case` has exactly three arms. Each binds linear evidence for `ι`,
  which the arm must consume.
- **The arms are additive.** Each is checked against the same `Δ₂` and must consume all of it.
- `Δ₂` in T-Defer is what the reconcile block captures (N0104). The header is evaluated before
  the capture (ADR-0021, F10), using T-Read.

---

## 3. Small-step semantics

### 3.1 Configurations

A configuration is `C = ⟨W ; H ; F ; D ; Dp ; I ; U ; Zr ; Rf ; S ; Q ; T⟩`:

| Part | Meaning |
|---|---|
| `W : Account → ℕ` | balances: wallets, the collection accounts `K_ρ`, the suspense account `Z` and the FX desk accounts `FX_c`, each in one currency (ADR-0025) |
| `H : ι ↦ (w, n, s, Θ)` | the hold ledger: account (`K_ρ` for a `Coll_ρ`), amount, state `s ∈ {R, P, Posted, Voided, Escalated, Captured, Split, Expired, Resolved, Delivered, Refunded}`, constructor |
| `F : ι ↦ f`, `f ∈ {C, A, M(n′), N}` | the rail's fate for each called hold, fixed at call time; `M(n′)`: committed for `n′ ≠ n` (M1); `N`: never received (A4, ADR-0025) |
| `D : k ↦ (ρ, ι)` | the key table: the hold each idempotency key is bound to, per binding (ADR-0024, ADR-0025) |
| `Dp : ι ↦ ℕ` | recorded deposit of each collection, `Dp(ι) ≤ n`, `0` by default (ADR-0025) |
| `I ∈ ℕ` | inbound: the total the rails deposited into the collection accounts, expected or not |
| `U : u ↦ (ρ, m)` | unattributed records: deposits, or excess parts of deposits, for no open collection (ADR-0024, ADR-0025). `U(ρ)` is the sum of `ρ`'s records |
| `Zr : z ↦ m` | suspense records, one per escalation of money; `W(Z)` is their sum (ADR-0025) |
| `Rf` | references already used: each deposit reference is recorded once, and each piece of evidence justifies one resolution (ADR-0025) |
| `S ∈ ℕ` | settled: the total the runtime swept out of `K`, outside flows |
| `Q` | multiset of deferred reconciliations `⟨ι; e_c; e_a; e_t⟩` |
| `T` | multiset of threads (closed terms) |

A flow starts as `⟨W₀ ; ∅ ; ∅ ; ∅ ; ∅ ; 0 ; ∅ ; ∅ ; ∅ ; 0 ; ∅ ; {e}⟩` with `⊢ e : Unit`, where `W₀`
gives the wallets and the FX desk accounts their opening balances and `W₀(K_ρ) = W₀(Z) = 0`.
There is no error state. Escalated `Money` is a balance of `Z` (ADR-0024; the former counter
`X`), recorded in `Zr` one escalation at a time (ADR-0025). A thread's **checkpoint** is
durable; the abort rules (R-Split-Abort, R-SplitBy-Abort, R-Expire-Abort) delete it in the
same step (ADR-0025).

**Durable segments (ADR-0024).** A thread's steps between two rail requests form a
**segment**. All of a segment's ledger effects, and the checkpoint that ends it, are **one
atomic ledger transaction**. The transaction commits when the segment reaches its rail
request (R-Send), an awaiting term, or `()`. In the model, the thread rules of one segment
therefore run as one indivisible step. Interleaving happens only between segments, as with
serializable transactions. Rail requests are R-Send and R-Status, which the runtime
writes ahead. A `defer` arm is a thread like any other, so it is segmented the same way
(M-8).

Two derived quantities on each `K = K_ρ`:
- `owed(K) = Σ { n_ι : Θ_ι = Coll_ρ, s_ι ∈ {P, Escalated} }`, the expected amount of every
  collection that may still be owed money, **regardless of `F`**: what the runtime can compute
  (review item 2). A collection a human has resolved is `Resolved` and no longer counts
  (ADR-0023). Since a collection counts at most its expected amount (ADR-0025), ADR-0023's
  `max(n, n′)` is no longer needed;
- `recorded(K) = Σ { Dp(ι) : Θ_ι = Coll_ρ, s_ι ∈ {P, Escalated} }`, what has been deposited
  for them. Since `Dp(ι) ≤ n_ι`, `recorded(K) ≤ owed(K)`.

**Deposits are events (ADR-0025).** Only R-Deposit credits a `K`. A rail's report never moves
money; its fate `F` says what the rail decided, and the deposits it makes are recorded in `Dp`
and `U` as they arrive.

### 3.2 Thread rules

Evaluation contexts are left to right:
`E ::= [] | E + e | v + E | (E, e) | (v, E) | let x = E in e | let (x,y) = E in e | E ; e |
op(v…, E, e…) | case E of {…} | defer(E){…}`.

Each rule rewrites one thread `E[r] ↦ E[r']`. Unchanged components are omitted, and
`H(ι) = (w, n, s, Θ)`.

| Rule | Redex and side condition | Result and state change |
|---|---|---|
| R-Reserve-Ok | `case reserve(w, n) of {Ok(x) ⇒ e₁ ∣ Err(y) ⇒ e₂}`, `W(w) ≥ n`, `ι` fresh | `e₁[hold ι/x]`; `W(w) −= n`; `H(ι) := (w, n, R, Hold)` |
| R-Reserve-Err | same, `W(w) < n` | `e₂[ins/y]` |
| R-Expect | `let x = expect_ρ(n) in e`, `ι` fresh | `e[coll_ρ ι/x]`; `H(ι) := (K_ρ, n, R, Coll_ρ)` |
| R-HoldFunds | `let x = hold_funds(w, money n) in e`, `ι` fresh | `e[hold ι/x]`; `H(ι) := (w, n, R, Hold)` (deposit and reserve in one step: `W(w)` unchanged) |
| R-Send | `call_ρ(θ ι, k)`, `s = R`, `k ∉ dom D`, any `f ∈ {C, A, M(n′), N}` | `⟦θ ι, k⟧` (the checkpoint); `D(k) := (ρ, ι)`; `s := P`; `F(ι) := f`. No money moves (ADR-0025) |
| R-Dup | `call_ρ(θ ι, k)`, `s = R`, `D(k) = (ρ′, ι′) ≠ (ρ, ι)` | `(θ ι, Aborted(abrt ι))`; `s := P`; `F(ι) := A`. The request never reaches a rail: `Aborted(DuplicateKey)` |
| R-Deliver-C | `⟦θ ι, k⟧`, `F(ι) = C`, and `Dp(ι) = n` if `Θ = Coll_ρ` | `(θ ι, Committed(rcpt ι))` |
| R-Deliver-A | `⟦θ ι, k⟧`, `F(ι) = A` | `(θ ι, Aborted(abrt ι))` |
| R-Deliver-U | `⟦θ ι, k⟧` | `(θ ι, Unknown(probe ι))` (always, if `F(ι) ∈ {M(n′), N}`, or for a `Coll` whose `Dp(ι) ≠ n`) |
| R-Status | `status(probe ι)` | one of `Committed(rcpt ι)` if `F(ι) = C` (and `Dp(ι) = n` for a `Coll`), `Aborted(abrt ι)` if `F(ι) = A`, or `Unknown(probe ι)` (always, if `F(ι) ∈ {M(n′), N}`) |
| R-Read | `peek(θ ι)`, or `peek(money n)` | `(n, θ ι)`, or `(n, money n)` |
| R-Convert-Ok | `case convert(money_{c₁} n, q) of {Ok(x, d) ⇒ e₁ ∣ Err(y, m) ⇒ e₂}`, `q(n) = (u, v)`, `W(FX_{c₂}) ≥ v`, `n ≤ max(q)`, `q` not expired | `e₁[money_{c₂} v / x, money_{c₁} (n − u) / d]`; `W(FX_{c₁}) += u`; `W(FX_{c₂}) −= v`; `q` is consumed |
| R-Convert-Err | same, and `W(FX_{c₂}) < v`, or `n > max(q)`, or `q` expired | `e₂[ins / y, money_{c₁} n / m]` (the input comes back; `q` is consumed) |
| R-Post-Hold | `post(hold ι, rcpt ι)`, `s = P`, `F(ι) = C` | `()`; `s := Posted` |
| R-Post-Coll | `post(coll ι, rcpt ι)`, `s = P`, `F(ι) = C` | `money n`; `W(K) −= n`; `s := Posted` |
| R-Void-R | `void(θ ι)`, `s = R` | `()`; if `Θ = Hold`: `W(w) += n`; `s := Voided` |
| R-Void-P | `void(θ ι, abrt ι)`, `s = P`, `F(ι) = A` | `()`; if `Θ = Hold`: `W(w) += n`; `s := Voided` |
| R-Esc-Hold | `escalate(θ ι)`, `s ∈ {R, P}` | `()`; `s := Escalated` |
| R-Esc-With | `escalate(θ ι, ε)`, `ε ∈ {rcpt ι, abrt ι, probe ι}`, `s ∈ {R, P}` | `()`; `s := Escalated` (the record stores `ε`) |
| R-Capture | `capture(hold ι)`, `s = R` | `money n`; `s := Captured` |
| R-Unpack | `let x = unpack(pack(hold ι)) in e` | `e[hold ι/x]` |
| R-SplitBy | `split_by(hold ι, [a₁, …, a_k])`, `s = R`, `Σ aᵢ = n`, `ι₁ … ι_k` fresh | `(pack(hold ι₁), …, pack(hold ι_k))`; `H(ιᵢ) := (w, aᵢ, R, Hold)`; `s := Split` |
| R-SplitBy-Abort | `t = E[split_by(hold ι, [a₁, …, a_k])]`, `Σ aᵢ ≠ n` | as R-Split-Abort: thread `t` and its checkpoint are removed; every hold or collection in `t`, including `ι`, gets `s := Escalated`; if `μ(t) > 0`, a fresh record `Zr(z) := μ(t)` and `W(Z) += μ(t)` (ADR-0021 decision 7, ADR-0024, ADR-0025) |
| R-Split | `split(money n, a)`, `a ≤ n` | `(money a, money (n − a))` |
| R-Split-Abort | `t = E[split(money n, a)]`, `a > n` | thread `t` and its checkpoint are removed; every hold or collection in `t` gets `s := Escalated`; a fresh record `Zr(z) := μ(t)` and `W(Z) += μ(t)`, in the same transaction (ADR-0024, M-2; ADR-0025). A `defer` arm is a thread, so a failure in an arm stops that arm only |
| R-Merge | `merge(money m, money n)` | `money (m + n)` |
| R-Credit | `credit(w, money n)` | `()`; `W(w) += n` |
| R-Defer | `defer(probe ι){r ⇒ e_c ∣ a ⇒ e_a ∣ Timeout ⇒ e_t}` | `()`; `Q += ⟨ι; e_c; e_a; e_t⟩` |

Here `θ ι` stands for `hold ι` or `coll_ρ ι` as `Θ` says. The pure rules (`let`, `let (x,y)`,
`;`, `+`, and `case` on an outcome value) are standard.

**Quote expiry (ADR-0025).** Time is abstracted, so "`q` expired" is a nondeterministic
choice of the environment, as with R-Timeout. This over-approximates the real executions;
every expired-quote step is an R-Convert-Err, which moves no money.

### 3.3 Scheduler and runtime rules

| Rule | Condition | Effect |
|---|---|---|
| R-Resolve-C | `⟨ι; e_c; e_a; e_t⟩ ∈ Q`, `F(ι) = C` (and `Dp(ι) = n` for a `Coll`) | remove it; `T += e_c[rcpt ι / r]` |
| R-Resolve-A | `⟨ι; e_c; e_a; e_t⟩ ∈ Q`, `F(ι) = A` | remove it; `T += e_a[abrt ι / a]` |
| R-Timeout | `⟨ι; e_c; e_a; e_t⟩ ∈ Q` | remove it; `T += e_t` |
| R-Expire-Abort | `t ∈ T` owns `θ ι` with `H(ι).s = R` and `F(ι)` undefined (never sent) | thread `t` and its checkpoint are removed; `ι` gets `s := Expired` and, if `Θ = Hold`, `W(w) += n`; every other hold in `t` gets `s := Escalated`; if `μ(t) > 0`, a fresh record `Zr(z) := μ(t)` and `W(Z) += μ(t)`. Entries of `Q` are untouched (ADR-0024, settled point a; ADR-0025) |
| R-Settle | `0 < m ≤ W(K) − owed(K) − U(ρ)` | `W(K) −= m`; `S += m` |
| R-Deposit | the rail deposits `m > 0` on `K_ρ` under a reference `r ∉ Rf` (environment event, ADR-0025) | `W(K_ρ) += m`; `I += m`; `Rf += {r}`. If `r` names a key `k` with `D(k) = (ρ, ι)`, `Θ_ι = Coll_ρ` and `s_ι ∈ {P, Escalated}`: with `a = min(m, n_ι − Dp(ι))`, `Dp(ι) += a`, and if `m > a` a fresh record `U(u) := (ρ, m − a)`. Otherwise a fresh record `U(u) := (ρ, m)` |
| R-Human-Recv | `H(ι) = (K, n, Escalated, Coll_ρ)`, `Dp(ι) > 0`, `ok(ι)` | `W(K) −= Dp(ι)`; `W(dest(ι)) += Dp(ι)`; `s := Resolved` |
| R-Human-Close | `H(ι) = (K, n, Escalated, Coll_ρ)`, `Dp(ι) = 0`, `ok(ι)` | `s := Resolved` |
| R-Human-Delivered | `H(ι) = (w, n, Escalated, Hold)`, `F(ι) = C`, or `F(ι) = M(n′)` with `n′ > n` (the excess is a rail dispute outside our ledger), `ok(ι)` | `s := Delivered` (counted as posted) |
| R-Human-Partial | `H(ι) = (w, n, Escalated, Hold)`, `F(ι) = M(n′)` with `n′ < n`, `ok(ι)` (ADR-0025) | `W(w) += n − n′`; `H(ι) := (w, n′, Delivered, Hold)` |
| R-Human-Refunded | `H(ι) = (w, n, Escalated, Hold)`, `F(ι) ∈ {A, N}` or undefined, `ok(ι)` | `W(w) += n`; `s := Refunded` |
| R-Human-Release | `Zr(z) = m`, `ok(z)` (ADR-0025) | `W(Z) −= m`; `W(dest(z)) += m`; `z` is removed from `Zr` |
| R-Human-Attribute | `U(u) = (ρ, m)`, `ok(u)` (ADR-0025) | `W(K_ρ) −= m`; `W(dest(u)) += m`; `u` is removed from `U` |
| R-Crash | any | volatile state is lost; durable state (`W, H, F, D, Dp, I, U, Zr, Rf, S, Q` and every live thread's last checkpoint) is unchanged (environment event) |
| R-Done | `() ∈ T` | remove it |

- **Exactly one arm runs.** A reconciliation leaves `Q` exactly once.
- **Polling is abstracted** (`every`, `until`, `max_status_polls`): the fate may be revealed at
  any time (Resolve), or the deadline may pass (Timeout).
- **R-Expire-Abort** applies only to a hold that was never sent, so no rail can disagree:
  returning its funds is safe. The flow that owned it stops, and everything else it owned is
  escalated, as for a failed split.
- **Human rules and `ok` (ADR-0024, ADR-0025).** `ok(ι)` for a hold or collection, and `ok(z)`,
  `ok(u)` for a record, mean that the resolution carries **evidence** and the required
  **approvals**. Evidence is:
  - a final rail outcome naming `(k, ι)` with `D(k) = (ρ, ι)`, final under the runtime's
    finality rule (`aborts_final`, `abort_final_after`, the amount match,
    `not_found_final_after`);
  - **never sent**: fate `N` shown final under A4, or the runtime's own record of R-Dup
    (a hold R-Dup aborted has `F(ι) = A` and no key bound to it, so only R-Human-Refunded
    applies);
  - **internal origin**, for a suspense record: the journal entries of the escalation.

  Each piece of evidence has a reference `r ∉ Rf`, and the rule adds it to `Rf`, so it
  justifies one resolution. Above the configured threshold for the currency, **per record or
  hold**, two different approvers are required (maker-checker, ADR-0024 settled point d).
  The side conditions on `F` are what the evidence shows: out-of-band knowledge supplied
  with it, not a runtime oracle (§5.3). `Dp(ι)` and the records are runtime state.
  `dest(z)` and `dest(u)` are set by policy for the record's kind and currency, not chosen
  by the approver.
- **R-Deposit and R-Crash** are environment events: a rail paying, expectedly or not, and the
  process dying. Assumption A3 makes them finite.
- **R-Crash and resume (ADR-0025).** Segments are atomic (§3.1), so a crash loses only
  volatile state: a report delivered but not yet processed, or a segment that had not
  committed. Resuming means taking the thread's checkpoint again. For an awaiting term
  `⟦θ ι, k⟧` that is **only** a status or lookup at the rail under `k`: R-Deliver again, with a
  report consistent with `F(ι)` (A1 per key). The request is **never sent again**, even if the
  rail never received it: that case is the fate `N`, reported as `Unknown` (A4), and the
  program escalates. No rule ever sends a second request for one key (`k ∉ dom D` in R-Send).
  The checkpoints of a thread removed by an abort rule are gone, so no resume revives it.
- **R-Settle** needs no oracle and makes progress (`m > 0`, review item 6).
- **R-Human-\*** model a person resolving an escalated collection from the rail's own records
  (ADR-0023): *received* moves the recorded deposit `Dp(ι)` to `dest(ι)`, the policy's
  destination for received collections in its currency, never an approver's choice (ADR-0058
  Q-R1); *not received* closes it. Either way the collection leaves `owed(K)`. Since ADR-0025,
  `Dp(ι)` is runtime state recorded by R-Deposit, so the side condition needs no out-of-band
  knowledge.
- **Implementation (ADR-0058).** The runtime's `EscalationQueue.resolve` derives the rule from
  the evidence and refuses an outcome the caller did not expect. `ok` is its validation: the
  key bound to the hold, finality, `never_sent` from the A4 record or R-Dup, and the
  `resolutions` table for `Rf`. `approve` is the second approver. R-Human-Delivered, -Partial
  and -Refunded leave `Delivered` or `Refunded`, R-Human-Recv and -Close leave `Resolved`, and
  R-Human-Release and -Attribute release a suspense or unattributed record to
  `[escalation.destinations]`. `nolos-sim` (`resolve.rs`) applies the same rules after a run,
  and checks conservation, agreement, no orphan, evidence once and maker-checker across them.
- **Amount mismatch (M1).** `F(ι) = M(n′)` is never reported as committed: R-Deliver-U is
  the only delivery rule for it, and R-Status reports `Unknown`, so no R-Resolve applies and the entry
  reaches R-Timeout. The program escalates the hold; the runtime has journaled the report.
- **`aborts_final = false`.** For such adapters the runtime never reports a non-final
  failure as `Aborted`. In the model that is just R-Deliver-U or R-Status choosing `Unknown`, so
  it needs no extra rule.

---

## 4. Invariants and lemmas

Write `own(C, ι)` for the number of occurrences of `hold ι`, `coll_ρ ι` or `pack(hold ι)` in
`T ∪ Q`. Arms of a `case` or `defer`, and the branches of `case reserve`, are **additive**:
a value occurring in all of them counts once. `μ(e)` is the sum of the `money n` in `e`, with
the same convention.

**Configuration typing `⊢ C`.** There is a hold typing `Σ : ι ↦ (σ, Θ)` such that:

1. **Threads.** Every thread `t ∈ T` satisfies `·;· ⊢_Σ t : Unit`.
2. **Deferred blocks.** Every `⟨ι; e_c; e_a; e_t⟩ ∈ Q` has its arms typed as in T-Defer,
   with `r`/`a` linear.
3. **Store agreement.** If `Σ(ι) = (R, Θ)` then `H(ι) = (_, _, R, Θ)`. If `Σ(ι) = (P, Θ)`
   then `H(ι) = (_, _, P, Θ)` and `F(ι)` is defined.
4. **Ownership.** If `H(ι).s ∈ {R, P}` then `own(C, ι) = 1`, otherwise `own(C, ι) = 0`. Each
   of `rcpt ι`, `abrt ι` and `probe ι` occurs at most once in `T ∪ Q`, and none once `H(ι).s`
   is terminal.
5. **Evidence.** If `rcpt ι` occurs then `F(ι) = C`, and `Dp(ι) = n_ι` if `Θ_ι = Coll_ρ`. If
   `abrt ι` occurs then `F(ι) = A`. `probe ι` occurs only while `H(ι).s = P`.
6. **Collection accounts.** For every binding and currency, `W(K) ≥ recorded(K) + U(ρ)`, that
   is `W(K) ≥ Σ { Dp(ι) : Θ_ι = Coll_ρ, s_ι ∈ {P, Escalated} } + U(ρ)`, and `Dp(ι) ≤ n_ι` for
   every collection (ADR-0025).
7. **Reserved holds have no evidence (ADR-0023).** If `H(ι).s = R` then none of `rcpt ι`,
   `abrt ι`, `probe ι` occurs in `T ∪ Q`.
8. **Keys and checkpoints (ADR-0024).** Each `k ∈ dom D` is bound to exactly one hold, and
   `D(k) = (ρ, ι)` implies `F(ι)` is defined. An awaiting term `⟦θ ι, k⟧` occurs only if
   `D(k) = (_, ι)` and `H(ι).s = P`, and at most once. Every hold that was sent to a rail has
   exactly one key (`D` is injective on holds).
9. **Records and checkpoints (ADR-0025).** For every currency, `W(Z) = Σ_z Zr(z)` and
   `U(ρ) = Σ { m : U(u) = (ρ, m) }`, with every record positive. Every checkpoint belongs to a
   live thread: a thread removed by an abort rule has none.

The lemmas are ordered so that each depends only on earlier ones (review item 7).

**Lemma 1 (additive branches).** In a well-typed term, every arm of a `case` or `defer`, and
both branches of `case reserve`, contain the same multiset of linear runtime values, apart
from what each binds itself.

*Sketch.* Each branch is checked against the same `Δ₂` and must consume it exactly.

**Lemma 2 (copy values carry nothing linear).** If `copy(τ)` and `⊢ v : τ`, then `v` contains
no `money n`, no hold, collection or packed hold, and no evidence.

*Sketch.* By T-Num, T-Unit, T-Wallet and T-Ins, and the key constants, the only values of
copy types are `n`, `()`, `w`, `ins` and keys `k` (ADR-0025). Quotes are not copy; they are
affine, and a quote value `q` contains no money either.

**Lemma 3 (substitution).** If `Γ, x:τ'; Δ ⊢ e : τ` with `copy(τ')`, or `Γ; Δ, x:τ' ⊢ e : τ`,
and `·;Δ' ⊢ v : τ'`, then `Γ; Δ ⊎ Δ' ⊢ e[v/x] : τ`. In the linear case, `x` occurs exactly
once on every path, counting additive branches once. In the affine case (ADR-0025), it occurs
at most once, and a dropped `v` is a quote, which carries no money. In the copy case, the
duplicated `v` carries nothing linear (Lemma 2).

*Sketch.* Induction on the typing derivation, using T-Var-Copy and T-Var-Lin with empty `Δ`.

**Lemma 4 (only five rules touch `K`).** `W(K)` changes only by:
- R-Deposit (`+m`; `Dp(ι)` grows by `a` and `U(ρ)` by `m − a`, or `U(ρ)` by `m`, so the
  right-hand side of invariant 6 grows by exactly `m`; `Dp(ι) ≤ n_ι` by the choice of `a`,
  ADR-0025);
- R-Human-Attribute (`−m`, and one record of `U(ρ)` worth `m` is removed);
- R-Post-Coll (`−n`; by invariant 5 that collection has `Dp(ι) = n`, and it leaves the sum);
- R-Human-Recv (`−Dp(ι)`, and that collection leaves the sum as it becomes `Resolved`);
- R-Settle (`−m`, with `m ≤ W(K) − owed(K) − U(ρ)`). Since `Dp(ι) ≤ n_ι` for every
  collection, `owed(K) ≥ recorded(K)`, so `W(K) − m ≥ owed(K) + U(ρ)` keeps the sum
  covered.

Each preserves invariant 6.

*Sketch.* `K_ρ ∉ 𝒲`, so `reserve`, `hold_funds`, `void` of a `Hold`, `capture`, `credit` and
`convert` never name a `K_ρ`, and R-Human-Release and R-Expire-Abort touch only `Z` and
wallets. R-Send moves no money (ADR-0025). Rules on a `Coll` other than post and human
resolution leave `W` unchanged. A collection escalated after the rail committed stays in `owed(K)` until a human
resolves it, so settlement cannot sweep money that resolution still needs.

**Lemma 5 (co-location, ADR-0023).** In a well-typed configuration, for every `ι` with
`H(ι).s = P`, the value `θ ι` and every piece of evidence for `ι` occur in the same thread or
in the same entry of `Q`.

*Sketch.* R-Send replaces `call_ρ(θ ι, k)` by `⟦θ ι, k⟧` in the same thread, R-Deliver turns
it into `θ ι` and its outcome there, and R-Dup creates both in one thread. Evidence can only be consumed by
a rule that also takes `θ ι` (T-Post, T-Void-P, T-Esc-With); R-Status keeps it in place. A
`defer(probe ι)` entry's `Committed` arm binds `Rcpt[ι]`, which only `θ ι` can consume, so `θ ι`
is in the captured `Δ₂`: the hold moves into the same entry as its probe. R-Resolve and
R-Timeout move an entry into one thread. Every other rule leaves both where they are.

Lemma 5 is why R-Split-Abort can escalate a hold together with its evidence, and it is the
calculus side of N0111: evidence never travels without its hold.

**Lemma 6 (renaming, ADR-0023).** If `π` is a bijection on hold names, and
`Γ; Δ ⊢_Σ e : τ`, then `π(Γ); π(Δ) ⊢_{Σ∘π⁻¹} π(e) : π(τ)`.

*Sketch.* Induction on the derivation. The freshness side conditions are preserved because `π`
is injective.

Lemma 6 connects static and runtime names. R-Reserve-Ok, R-Expect, R-HoldFunds and R-SplitBy
pick a runtime name fresh for the whole configuration, while the typing rule chose a static
name fresh only for its context. Renaming the static one to the runtime one keeps the
derivation (Lemma 6), and the freshness condition stops a clash. R-Unpack uses it the same
way for `ι'`. That is why names are fresh **per evaluation** (ADR-0022).

---

## 5. Theorems

### 5.1 Preservation

> If `⊢ C` and `C → C'`, then `⊢ C'`.

*Sketch.* Induction on the evaluation context, then case analysis on every rule (ADR-0023,
M6). For each, we give the new `Σ` and the invariants that need an argument; invariants not
mentioned are untouched because the rule does not change the parts they constrain.
- **R-Reserve-Ok, R-Expect, R-HoldFunds.** Extend `Σ` with the fresh runtime name at `R`
  (Lemma 6 renames the static name to it). Lemma 3 types the substitution. Invariant 4: one
  occurrence. Invariant 7: the name is fresh, so no evidence exists. R-HoldFunds consumes the
  `money n`; R-Reserve-Ok and R-HoldFunds touch no `K` (invariant 6).
- **R-Reserve-Err.** Substitutes `ins`, which is copy (Lemmas 2, 3). `Σ` unchanged.
- **R-Send.** `Σ(ι) := (P, Θ)`; invariant 3 holds since `F(ι)` is set. `⟦θ ι, k⟧` is typed by
  T-Await, and `D(k) := (ρ, ι)` with `k` fresh in `D` keeps invariant 8. No evidence yet. No
  money moves, so invariant 6 is untouched.
- **R-Deliver-C/A/U.** Replaces `⟦θ ι, k⟧` by `θ ι` and exactly one piece of evidence or one
  probe matching `F` (invariants 4, 5), with the same type (T-Await, T-Call). R-Deliver-C on
  a `Coll` requires `Dp(ι) = n`, which invariant 5 records.
- **R-Dup.** As R-Send then R-Deliver-A: `F(ι) := A` and one `abrt ι`. `D` is unchanged, and
  invariant 8 holds because `ι` is never sent.
- **R-Convert-Ok/Err.** Consume the input `money` and the quote, and substitute linear
  `money` values of the right currencies, or the input itself back on `Err`, typed by
  T-Convert and Lemma 3. Only `W(FX_c)` changes.
- **R-Status.** Consumes `probe ι` and creates one `rcpt ι`, `abrt ι` or `probe ι`, matching
  `F` (invariant 5), in the same place (Lemma 5).
- **R-Read.** Returns `n` (copy) and the same hold. `Σ` unchanged.
- **R-Post-Hold, R-Post-Coll, R-Void-P.** Typing gives `Θ[ι, P]` and the evidence; invariants
  3 and 5 give `s = P` and the fate. Both are consumed, `s` becomes terminal, and `ι` leaves
  `Σ`: invariant 4 (no occurrences, no evidence). R-Post-Coll yields `money n` of type
  `Money` and keeps invariant 6 by Lemma 4.
- **R-Void-R, R-Capture.** Typing gives `Θ[ι, R]` (`Hold` for capture); invariant 3 gives
  `s = R`, and by invariant 7 no evidence for `ι` exists, so none is left behind when `s`
  becomes terminal. R-Capture yields `money n`.
- **R-Esc-Hold.** The hold is consumed and becomes `Escalated`. If it was `P`, could evidence
  for `ι` be left behind? No well-typed term can hold it: a `Rcpt[ι]` or `Abrt[ι]` is consumed
  only by T-Post, T-Void-P or T-Esc-With, which also consume `θ ι`, and a `Probe[ι]` only by
  T-Esc-With, or by T-Status and T-Defer, which turn it into evidence or arms that bind
  `Rcpt[ι]` and so again need `θ ι`. `θ ι` occurs once (invariant 4) and T-Esc-Hold consumed it,
  so the rest of the thread contains no evidence for `ι`, and invariant 4 holds.
- **R-Esc-With.** Consumes the hold and the evidence of the same `ι`; as R-Esc-Hold otherwise.
- **R-Unpack.** Substitutes the packed hold at a fresh rigid name (Lemma 6, then Lemma 3).
  T-Unpack's side condition stops the name escaping.
- **R-SplitBy.** `Σ(ι)` is removed (`Split`, terminal; invariant 7 gave no evidence) and
  `Σ(ιᵢ) := (R, Hold)` for the fresh parts. Each `pack(hold ιᵢ)` occurs once. Held funds are
  unchanged because `Σ aᵢ = n`.
- **R-Split, R-Merge, R-Credit.** Consume and produce `money` only; `Σ` unchanged.
- **R-Split-Abort, R-SplitBy-Abort.** Remove a thread and its checkpoint (invariant 9). Every
  hold it owned becomes `Escalated`, and by Lemma 5 that thread also held all their evidence,
  which disappears with it (invariant 4). Its money becomes one suspense record. Holds moved into `Q` belong to the scheduler, not to the thread (M7), and
  are untouched.
- **R-Defer.** Moves the probe and the captured `Δ₂` into `Q` (invariant 2, from T-Defer). By
  Lemma 5 the hold of the probe moves too.
- **R-Resolve-C/A, R-Timeout.** Remove an entry and type the chosen arm by invariant 2 and
  Lemma 3, instantiating `r`/`a` with the evidence invariant 5 justifies. Lemma 1 keeps the
  ownership counts.
- **R-Settle, R-Deposit, R-Human-\*.** Change `W`, `S`, `Dp`, `U`, `Zr`, `Rf` and `H` only;
  invariant 6 by Lemma 4, invariant 9 because records are added and removed whole together
  with their balance. Human resolution applies only to `Escalated` holds, collections and
  records, which no term mentions.
- **R-Expire-Abort.** As R-Split-Abort: removes a thread and its checkpoint, makes everything it owned terminal
  (Lemma 5 for its evidence), and leaves `Q` untouched.
- **R-Crash.** Changes no durable component; the thread's checkpoint satisfies invariant 1 by
  the induction hypothesis for the configuration that committed it.
- **R-Done** removes `()`, which owns nothing.
- **The pure rules** follow from Lemma 3.

### 5.2 Progress

> If `⊢ C`, then `C` is **final** (`Q = ∅` and every thread is `()`), or `C → C'`.

*Sketch.* If `Q ≠ ∅`, R-Timeout applies. Otherwise every well-typed redex steps:
- `post`: by typing, invariants 3 and 5 give `s = P` and `F(ι) = C`. For a `Coll`,
  invariant 5 gives `Dp(ι) = n` and invariant 6 gives `W(K) ≥ n`.
- `void(·, abrt ι)`: likewise.
- `status`: R-Status always has a consistent report.
- `unpack(pack(·))`, `peek`, `call`, `capture`, `escalate`, `expect`, `hold_funds`: always
  step.
- `case reserve`, `case convert`, `split` and `split_by`: each has a rule for both outcomes.
- `call_ρ(θ ι, k)`: R-Send if `k ∉ dom D`, else R-Dup (or, if `D(k) = (ρ, ι)`, which invariant 8
  rules out for a `Reserved` hold, nothing to do).
- `⟦θ ι, k⟧`: R-Deliver-U always applies.

There is no error state.

### 5.3 Erasure: the runtime needs no oracle

Let **`→ᵉ`** be the semantics with the side conditions on `F` removed from the *thread* rules:
`F(ι) = C` in R-Post-Hold and R-Post-Coll, and `F(ι) = A` in R-Void-P.

> **Theorem (Erasure, review item 3).** If `⊢ C`, then for every thread rule ρ,
> `C →_ρ C'` iff `C →ᵉ_ρ C'`.

*Sketch.*
- **(⇒)** Removing a premise only enables steps.
- **(⇐)** The redex `post(θ ι, rcpt ι)` contains `rcpt ι`, so invariant 5 gives `F(ι) = C`.
  Likewise `void(θ ι, abrt ι)` contains `abrt ι`, so `F(ι) = A`.

Every reachable configuration is well-typed (Preservation), so the erased and full semantics
agree on all reachable configurations.

**Consequence.** `F` appears only in rules where the *rail* speaks:
- R-Send (the rail's decision) and R-Deliver, R-Status (the rail's answers). R-Dup sets
  `F(ι) = A` itself, because it never asks the rail;
- R-Resolve is a status report delivered by the scheduler.

R-Settle uses `owed(K)` and `U(ρ)`, neither of which depends on `F`. R-Deliver-C on a `Coll`
also needs `Dp(ι) = n`, which is runtime state (ADR-0025). The human rules need a final fate,
but the human supplies it as evidence from the rail's own records (§3.3); R-Human-Recv moves
the recorded `Dp(ι)`, which the runtime knows. So an implementation reacts to rail
reports and keeps the ledger, and never needs to know a fate the rail has not reported. Under
A1 those reports equal `F`.

### 5.4 Termination

Define the size `|e|` of a term as the number of its non-value syntax nodes, with a `defer`
node weighing 3:
- `|defer(e){r ⇒ e_c ∣ a ⇒ e_a ∣ Timeout ⇒ e_t}| = 3 + |e| + |e_c| + |e_a| + |e_t|`;
- values have size 0.

Then:
- the weight of a thread `t` is `1 + |t|`;
- the weight of a deferred entry is `2 + |e_c| + |e_a| + |e_t|`;
- `M₁(C)` is the sum of all thread and entry weights;
- an awaiting term `⟦θ ι, k⟧` has size 1;
- `E(C)` is the number of holds and collections in `Escalated` (not yet resolved);
- `M(C) = (M₁(C), E(C), Σ_ρ W(K_ρ) + W(Z))`, ordered lexicographically on `ℕ × ℕ × ℕ`.

> **Theorem (Termination, review item 6).** There is no infinite sequence `C₀ → C₁ → …` from
> a well-typed configuration that contains finitely many environment events (R-Crash,
> R-Deposit; assumption A3).

*Sketch.* Every step strictly decreases `M`.

| Rule | Effect on `M` |
|---|---|
| thread rules | consume at least one non-value node: `M₁` falls by ≥ 1. Substituting values adds nothing (values have size 0); an escalation raises `E`, but `M₁` falls first. R-SplitBy yields values only |
| R-Split-Abort | removes a thread: `M₁` falls by ≥ 1 |
| R-Defer | the thread loses `3 + arms` and `Q` gains `2 + arms`: `M₁` falls by 1 |
| R-Resolve, R-Timeout | `Q` loses `2 + arms` and `T` gains `1 + |chosen arm|`: `M₁` falls by ≥ 1 |
| R-Done | removes a thread of weight 1 |
| R-Send, R-Deliver | R-Send replaces the `call` node by `⟦·⟧` (size 1); R-Deliver removes `⟦·⟧`: `M₁` falls by ≥ 1 each time. R-Dup is a thread rule |
| R-Human-Recv/Close/Delivered/Partial/Refunded | `M₁` unchanged; `E` falls by 1 |
| R-Human-Release, R-Human-Attribute | `M₁` and `E` unchanged; `W(Z)` or `W(K_ρ)` falls by the record's `m > 0` |
| R-Settle | `M₁` and `E` unchanged; `Σ W(K_ρ)` falls by `m > 0` |
| R-Expire-Abort | removes a thread: `M₁` falls by ≥ 1 |
| R-Crash, R-Deposit | environment events, finitely many by A3; between two of them the measure decreases |

`ℕ × ℕ × ℕ` is well-founded under the lexicographic order.

> **Corollary (Liveness, under A2).** Every real execution of a well-typed flow reaches a
> final configuration.

*Sketch.* By Progress, a non-final configuration always has an enabled step: a thread step,
R-Deliver for an awaiting term, or R-Timeout when `Q ≠ ∅`. A2 guarantees that the runtime
eventually delivers every sent request and processes every deferred entry, and A3 that
crashes and deposits stop. The runtime takes thread steps. A2 guarantees that it eventually
takes the scheduler step for every deferred entry; A2 is reasonable because every `until` is
finite (N0206, ADR-0023). By Termination, it cannot step forever.

### 5.4b Crash equivalence (ADR-0024)

Write `dur(C) = ⟨W, H, F, D, Dp, I, U, Zr, Rf, S, Q⟩` for the durable part of a
configuration, and `T̂` for the multiset of the threads' last checkpoints.

> **Theorem (Crash equivalence).** For every execution `C₀ → … → C_n` that contains R-Crash
> steps, there is an execution `C₀ → … → C′_m` without them and a bijection `π` on hold names
> such that `dur(C_n) = π(dur(C′_m))`, and the two make the same rail requests up to `π`: one
> R-Send per key, with the same binding, `π`-related holds and the same fate (ADR-0025).

The renaming is needed because R-Reserve-Ok, R-Expect, R-HoldFunds and R-SplitBy only require
a fresh name, and a segment re-run after a crash may pick a different one (Lemma 6). Record
names `z` and `u` are fresh in the same way and are renamed alongside.

*Sketch.* Segments are atomic (§3.1), so before and after R-Crash the durable state is the same.
The threads are their checkpoints: either an awaiting term `⟦θ ι, k⟧` or the state at a
committed segment boundary. Delete each R-Crash step:
- **A segment that had committed** before the crash is unaffected.
- **A segment that had not committed** left no durable trace, so the uncrashed execution
  simply runs it once, later.
- **A report delivered but not yet processed** (R-Deliver followed by a crash before the next
  commit) is replaced by the report delivered on resume. Both are R-Deliver steps from the
  same `⟦θ ι, k⟧`, and both are consistent with `F(ι)` (A1 per key), so the uncrashed
  execution can choose the second one directly. That is possible because R-Deliver is
  nondeterministic only among reports consistent with `F(ι)`.
- **No second send (ADR-0025).** R-Send requires `k ∉ dom D`, and the resume path is only
  R-Deliver, so no key is sent twice. A request the rail never received has fate `N` from its
  R-Send, in both executions, and is reported as `Unknown`; it is never resent.

Every theorem of this section is invariant under renaming (Lemma 6), so each holds for
executions with crashes. The simulator's `crash_after(n)` checks exactly
`dur(C_n) = π(dur(C′_m))` against the uncrashed run, comparing generated ids through a
bijection (`10-testing.md`).

### 5.5 Conservation

Define, over outbound holds only (a `Coll` sets nothing aside; its money is in `W(K)` once
deposited):

$$
\mathrm{Total}(C) \;=\; \sum_{w} W(w)
\;+\; \sum_{\Theta_\iota = \mathsf{Hold},\ s_\iota \in \{R,P\}} n_\iota
\;+\; \sum_{t \in T} \mu(t) \;+\; \sum_{q \in Q} \mu(q)
\;+\; \sum_{\Theta_\iota = \mathsf{Hold},\ s_\iota \in \{\mathrm{Posted}, \mathrm{Delivered}\}} n_\iota
\;+\; \sum_{\Theta_\iota = \mathsf{Hold},\ s_\iota = \mathrm{Escalated}} n_\iota
\;+\; S
$$

`Σ W(w)` ranges over every account, including `K_ρ`, the suspense account `Z` and the FX desk
accounts `FX_c`. Conservation holds **per currency**: each term counts amounts of one
currency, and every account holds one currency (ADR-0025). For a partially delivered hold,
`n_ι` is the delivered amount `n′` (R-Human-Partial).

The terms are, in order:
- **balances**, including `K`;
- **held**;
- **live money**;
- **delivered**;
- **escalated holds** (escalated money is the balance `W(Z)`, review R1, ADR-0024);
- **settled** `S` (review R1).

`convert` is now modelled (ADR-0024): it moves money between the program and the FX desk
accounts, which are balances in `W`, so per currency it is an ordinary move between buckets.
ADR-0023's separate exchange buckets are no longer needed. Allowances return with M8.

> **Theorem (Conservation).** If `⊢ C` and `C → C'`, then `Total(C') − I' = Total(C) − I`.

*Sketch.*

| Rule | Moves |
|---|---|
| R-Reserve-Ok | balance to held |
| R-HoldFunds | live money to held |
| R-SplitBy | held to held (`Σ aᵢ = n`) |
| R-SplitBy-Abort | as R-Split-Abort |
| R-Send | no money moves (ADR-0025) |
| R-Deposit | `+m` to `W(K)` and to `I` (split between `Dp(ι)` and a `U` record, both part of `W(K)`) |
| R-Deliver, R-Dup | no money moves |
| R-Convert-Ok | `c₁`: live money `n` to `FX_{c₁}` (`u`) and dust (`n − u`); `c₂`: `FX_{c₂}` to live money (`v`) |
| R-Convert-Err | no money moves (the quote carries none) |
| R-Post-Hold | held to delivered |
| R-Post-Coll | `W(K)` to live money |
| R-Void, `Hold` | held to balance |
| R-Esc, `Hold` | held to escalated |
| R-Capture | held to live money |
| R-Split, R-Merge | amounts preserved |
| R-Credit | live money to balance |
| R-Split-Abort, R-Expire-Abort | the thread's held to escalated (and, for the expired hold, held to balance); `μ(t)` to `W(Z)`, as one record |
| R-Human-Delivered | escalated to delivered |
| R-Human-Partial | escalated `n` to delivered `n′` and balance `n − n′` |
| R-Human-Refunded | escalated to balance |
| R-Human-Release, R-Human-Attribute | a whole record of `W(Z)` or `W(K)` to its destination: balance to balance |
| R-Crash | no durable component changes |
| R-Settle | `W(K)` to `S` |
| R-Human-Recv | `W(K)` to `W(w_h)`: balance to balance |
| R-Human-Close | no money moves |
| R-Defer, R-Resolve, R-Timeout | money between `T` and `Q` (Lemma 1) |
| R-Status, R-Read, R-Unpack, R-Expect, R-Reserve-Err, and `Coll` voids and escalations | no money moves |
| pure rules | Lemma 3 (linear values move once; copy values carry no money, Lemma 2) |

Hence, in every reachable configuration:

$$
\sum_w W_0(w) + I \;=\; \sum_w W(w) + \text{held} + \text{live money} + \text{delivered} + \text{escalated} + \text{settled}.
$$

### 5.6 Agreement with the rail (under A1)

> **Theorem (Agreement).** In every reachable configuration:
> 1. if `H(ι).s = Posted` then `F(ι) = C`: the rail committed, for the hold's amount;
> 2. if `H(ι).s = Voided` and `F(ι)` is defined, then `F(ι) = A`;
> 3. if `H(ι).s = Delivered` then `F(ι) = C`, or `F(ι) = M(n′)` and the delivered amount is
>    `min(n, n′)`; if `H(ι).s = Refunded` then `F(ι) ∈ {A, N}` or the hold was never sent, and
>    a hold aborted by R-Dup is never `Delivered`;
> 4. a key is sent to a rail at most once, only for the hold bound to it, and never again
>    after a crash (ADR-0025);
> 5. a collection is `Posted` only if `F(ι) = C` and its recorded deposit equals its expected
>    amount, and each deposit reference and each piece of evidence is used at most once.

*Sketch.* Posted is entered only by R-Post-\*, and Voided after a call only by R-Void-P. Both
require the matching `F`, and well-typed programs always meet those conditions (Erasure). A
fate `M(n′)` is never reported as committed (§3.3), so a hold with the wrong amount is never
posted. A hold whose fate the program never learned ends **settled correctly after
reconciliation, or `Escalated`** (review R2). Real rails meet the model's reporting rules by
A1 (per key), A1′ and A4. Delivered, Partial and Refunded need the matching fate in
R-Human-\*; the evidence the human supplies shows it (ADR-0024), and names the hold's own key
(ADR-0025). Item 4 is R-Send's `k ∉ dom D`, R-Dup, and resume by R-Deliver only. Item 5 is
R-Deliver-C's `Dp(ι) = n` and `Rf`.

### 5.7 No orphaned holds (G3)

> **Corollary.** If `⊢ C` and `C` is final, no hold or collection has `s ∈ {R, P}`. With
> Liveness (§5.4), every real execution of a well-typed flow ends without orphans, under A2.

*Sketch.* By invariant 4, an `R` or `P` hold occurs once in `T ∪ Q`, and a final
configuration contains none. Flows stopped by R-Split-Abort or R-Expire-Abort leave no `R` or
`P` hold behind. By crash equivalence (§5.4b), this also holds for executions with crashes.

### 5.8 Examples

`examples/p2p.nolos`:

```
case reserve(from, amt) of {
  Ok(hold) ⇒
    let (hold, o) = call_Switch(hold, key) in
    case o of {
      Committed(r) ⇒ post(hold, r)
    | Aborted(a)   ⇒ void(hold, a)
    | Unknown(p)   ⇒ defer(p) { Committed(r) ⇒ post(hold, r)
                              | Aborted(a)   ⇒ void(hold, a)
                              | Timeout      ⇒ escalate(hold) } }
| Err(y) ⇒ () }
```

It is well-typed:
- `hold : Hold[ι, R]` in `Ok`, then `Hold[ι, P]` in the shared `Δ₂` after `call`;
- every arm consumes `hold`, plus its own evidence via T-Post-Hold or T-Void-P;
- `Timeout` uses T-Esc-Hold and has no evidence to consume.

`cash_out` has the same shape with `let c = expect_ρ(amt + fee)`, `call_ρ(c, key)` and
T-Post-Coll, which yields the `Money` that `settle` splits (`ρ` = `Orange_Money`).

The negative examples of `docs/12-examples.md` are **rejected**:

1. **F1 (N0103 + N0102)**, `Committed(r) ⇒ void(hold)`: T-Void-R needs `Θ[ι, R]`, but `hold`
   is `Pending`. T-Void-P needs `Abrt[ι]`. `r` is dropped.
2. **Corpus item 1 (N0103 + N0102)**, `Unknown(p) ⇒ void(hold)`: the same, and `p` is dropped.
3. **N0107**, `Committed(r) ⇒ post(h₂, r)`: `Rcpt[ι₁]` against `Hold[ι₂, P]`.
4. **N0307**, `Orange_Money::collection.reserve(…)`: `reserve(K, …)` is not a term, since
   `K ∉ 𝒲`.
5. **N0108 + N0102**, `Unknown(p) ⇒ escalate(p)`: no rule escalates `Probe[ι]` alone, and
   `hold` is dropped.
6. **N0109**, `parts.first()`: `∃ι.Hold[ι, R]` has no elimination except `unpack`, so element
   access is not a term.
7. **N0308**, `MTN_MoMo::debit(c, …)` on `c` from `Orange_Money::expect`: T-Call through
   `ρ′` needs `Coll_ρ′`, but `c : Coll[ρ, ι, R]`.
8. **N0310**, `hold.post(Receipt())`: no rule produces `Rcpt[ι]` except T-Call and T-Status.
9. **N0102**, `let _ = c.post(r)`: binding `Money` to `_` needs weakening, which `Δ` does not
   have (§2.2).
10. **N0207**, `Orange_Money::status(p)` for an `MTN_MoMo` probe: `status(p)` always asks the
    probe's own binding, so a status call through another binding is not a term.
11. **N0304**, `split(funds, [10%])` without `round`: T-Split takes an `Amt`, and a `Percent`
    becomes one only through a rounding mode, so without it there is no term.

N0111, N0112, N0205, N0206, N0309, N0311 and N0606 are surface rules with no calculus counterpart to
reject. They are what keeps surface programs inside the fragment modelled here (scope note,
§2.6).

---

## 6. What carries over to the implementation

| Calculus | `03-type-system.md` / spec |
|---|---|
| no weakening or contraction of `Δ` | linearity check (§4), N0101/N0102; evidence included |
| additive arms and branches | join rule `Unmoved ⊔ Moved = MaybeMoved` → N0102 |
| `Hold[ι, σ]` / `Coll[ι, σ]` | typestate (§5) for `Hold` and `Collection`; `capture`/`split_by` on `Hold` only (R5) |
| hold names `ι`; fresh per creation; Lemma 6 | hold-name unification and elision (§2.2), N0107 |
| only `Θ[ι, R]` outside one term; Lemma 5 | written types mean `Reserved`; Pending holds and evidence stay local (§2.2, §4), N0111 |
| T-Pack / T-Unpack / T-SplitBy | packed lists and `for` (§2.2), N0109; `f` pure (N0606); Copy components, no nesting (N0112); no early exit (N0102) |
| `Coll_ρ`, T-Call through `ρ` | `Collection<R,C,ι>` (§2.1), N0308; one collection account per binding |
| no constructors for evidence | abstract evidence (§2.1), N0310 |
| T-Defer with finite `until` assumed by A2 | N0206 |
| `M(n′)` fate | amount mismatch delivered as `Unknown` (`07`, `08`) |
| R-Human-\* | `EscalationQueue` resolve API (`07`) |
| T-Call, T-Read | rail calls borrow; `@copy` reads (§4) |
| no T-Esc-Probe for `Probe[ι]` | N0108 |
| `case reserve` | `Result<Hold, Insufficient>` and `?` (`01` §4) |
| T-Case / T-Defer | exhaustiveness (§6), N0201/N0202/N0204 |
| `K_ρ ∉ 𝒲`, Lemma 4, R-Settle | `CollectionAccount` (`01` §11), N0307; settlement bound by `owed(K)` per binding (`07`) |
| Erasure | the runtime needs no oracle (`07`) |
| Termination, A2 | §9 termination obligation |
| `Total − I`, Agreement, A1, A1′ | §9 conservation and agreement; `aborts_final`, `abort_final_after` (`08`, N0904) |
| scope note: flows not modelled | flow signatures are Copy (N0309); flows return `Result<T, Reason>` |
| key table `D`, R-Send/R-Dup, A1 per key | keys bind holds per binding; `Aborted(DuplicateKey)` (`01` §7, `07`) |
| one thread per invocation | flow invocation ids; host retries never re-run a flow (`01` §7, `07`) |
| fate `N`, A4, resume by R-Deliver only | key-addressable lookup, `not_found_final_after`, `idempotency_retention` (`08`, N0905, N0906); no resend (`01` §16) |
| R-Deposit, `Dp`, `Rf` | deposit events, `deposits` table with unique `(binding, rail_ref)` (`07`) |
| T-Weaken-Aff, `Quote` affine | affine kind (`03` §2.3); `convert` consumes the quote |
| segments, `⟦θ ι, k⟧`, R-Crash, crash equivalence | durable flows and defer arms (`01` §16); write-ahead; `crash_after(n)` (`08`, `10`) |
| R-Expire-Abort | expiry only of never-sent holds, aborting the flow (`01` §5) |
| `Z`, `Zr`, `FX_c`, T-Convert | suspense account and records; FX desk; `convert` returns `Result<…, (Insufficient, Money)>` (`01` §3) |
| `U`, R-Deposit, R-Human-Attribute | unattributed records, not settleable, released whole (`01` §11, `08`) |
| R-Human-\*, `ok` | escalation resolution with evidence naming `(key, hold)`, never-sent and internal-origin evidence, partial delivery, per-record maker-checker and policy destinations (`07`) |
| `probe ι` asks its own binding | `p.status()`; N0207 |

---

## 7. Findings F1–F10 and their resolution (ADR-0021)

The first version of this calculus found ten issues in `03-type-system.md`. "Unsound" means a
program accepted by the old rules could violate a stated guarantee. "Ambiguous" means the
behaviour the guarantees depend on was not determined. ADR-0021 resolved all ten.

| # | Kind | Finding | Resolution |
|---|---|---|---|
| F1 | **Unsound** | No `Pending` state: `void` after a committed rail call type-checked (corpus item 1). | `Pending`; settle only with that hold's evidence; voluntary `void` from `Reserved` only. |
| F2 | **Unsound** | `Receipt` unindexed and copy: `h2.post(r1)` accepted. | `Receipt<ι>`, linear, N0107. |
| F3 | **Unsound** | `Outcome` not tied to its hold. | `Outcome<T, ι>`, `Abort<ι>`, `Probe<ι>`. |
| F4 | Ambiguous | `reserve` had no failure mode. | `Result<Hold, Insufficient>`. |
| F5 | Ambiguous | Automatic expiry raced with owned holds. | Only unowned holds expire. |
| F6 | Ambiguous | Internal custody money flow undefined. | `Rail::expect`, collection account, inbound `I`. |
| F7 | Ambiguous | Rail call: move or borrow? | Borrow. |
| F8 | Ambiguous | §9 conservation imprecise. | `Total − I` and Agreement. |
| F9 | Ambiguous | Failed split assertion left orphans. | Flow abort escalates everything it owns. |
| F10 | Ambiguous | Defer header vs. capture order. | Header first. |

---

## 8. Independent review and its resolution (ADR-0022)

| Item | Finding | Resolution here |
|---|---|---|
| 1 | One hold type for two custodies; `capture` on an inbound hold made no sense. | `Hold[ι, σ]` and `Coll[ι, σ]`; T-Capture on `Hold` only; T-Post-Hold / T-Post-Coll. |
| 2 | `owed(K)` depended on `F`, which the runtime cannot see. | `owed(K)` = all `Coll` in `P`/`Escalated`; invariant 6 uses `committed(K) ≤ owed(K)`. |
| 3 | The runtime seemed to need the fate as an oracle. | Erasure theorem (§5.3). |
| 4 | Lists of holds untyped; names per source location. | `∃ι` packing, T-Pack/T-Unpack; names fresh per evaluation. |
| 5 | A hold's probe could be escalated apart from its hold. | No T-Esc-Probe; `escalate(hold, p)` only (N0108). |
| 6 | No termination argument; `m = 0` settlement could loop. | Termination with measure `M`; A2; `m > 0`. |
| 7 | Constants untyped; lemma order. | T-Num, T-Unit, T-Wallet, T-Ins with empty `Δ`; Lemmas 1–4 in dependency order. |
| 8 | Agreement silently assumed honest rails. | A1 stated; `aborts_final`; contradictions escalated; fault `late_success_after_abort`. |
| R1 | §9 omitted `S`, and `X` was implicit. | Both explicit in `Total` (§5.5) and in `03` §9. |
| R2 | §9 said unknown fates end `Escalated`. | "Settled after reconciliation, or `Escalated`" (§5.6). |
| R3 | §5 had a program `expire` transition. | Removed; R-Expire is runtime-only. |
| R4 | `Split` missing from the accepting states. | Added in `03` §5 (the calculus models `split_by` only through packing and `Money` splits). |
| R5 | `Capture` not restricted to outbound holds. | T-Capture on `Hold` only. |
| R6 | Elision made helpers unable to relate a hold and its outcome. | Explicit `fn` hold-name parameters (spec); in the calculus, ordinary name instantiation. Withdrawn by ADR-0023 (§9). |
| R7 | A hold operation could declare a plain `Outcome`. | Loader rejects it (N0902); the calculus has only `Outcome[ι]`. |
| M4 | `Remainder` vs `Money ⊗ Money`. | Remark in §1.1. |
| M5 | `rail::status` had no rule. | T-Status / R-Status. |
| M6 | `@copy` reads had no rule. | T-Read / R-Read. |
| M7 | `escalate(probe)` allowed for hold-bound probes. | Item 5. |

---

## 9. Second review and its resolution (ADR-0023)

| Item | Finding | Resolution here |
|---|---|---|
| C1 | Functions and lists were left out on the assumption that they only see `Reserved` holds, but nothing enforced it: a `Pending` hold or its evidence could be passed, stored or returned. | Surface rule N0111 (written types mean `Reserved`); scope note; Lemma 5 (co-location). Explicit hold-name parameters withdrawn. |
| H1 | `return` or `?` inside `for` over a list of holds skipped the remaining `unpack`s. | N0102 in the loop (§2.6). |
| H2 | One collection account `K` for all rails; a collection could be called through another binding. | `Coll[ρ, ι, σ]`, `K_ρ`, `call_ρ` (T-Call), N0308. |
| H3 | `08` still bounded settlement by committed collections. | `08` uses `owed(K)`. |
| H4 | Flows exported linear values to a host with no linearity checker. | N0309; flows return `Result<T, Reason>`. |
| M1 | A commit for another amount had no rule. | Fate `M(n′)`, never reported as committed; `dep(ι)`. |
| M2 | Elided result names were called existential. | Fresh rigid name per call (`03` §2.2). |
| M3 | Evidence could be constructed or coerced. | No constructors (§2.4), N0310. |
| M4 | `aborts_final = false` had no time bound on lateness. | A1′; `abort_final_after` required (N0904). |
| M5 | `split_by`, `hold_funds`, `convert` and `spend` had no rules or rows. | T-SplitBy, R-SplitBy(-Abort), T-HoldFunds, R-HoldFunds; per-currency remark (§5.5). |
| M6 | Preservation skipped cases; no co-location or renaming argument; `Δ₁` freshness unexplained. | §5.1 complete; Lemmas 5–6; invariant 7; note in §2.3. |
| M7 | Crash between sending and persisting; defer ownership unclear on flow stop. | Write-ahead (`06`, `07`); `Q` owned by the scheduler (§5.1, R-Split-Abort). |
| Low | Escalated collections stayed in `owed(K)` forever; `until` could be infinite; `?` on `Outcome<ι>`; unused `T`. | R-Human-Recv/Close; N0206; N0205; `Outcome[ι]` (already without `T`). |

---

## 10. Third review and its resolution (ADR-0024)

| Item | Finding | Resolution here |
|---|---|---|
| C-1 | One key could be used for different operations; host retries were unmodelled; A1 was per operation, not per key. | Key table `D`; R-Send needs a fresh key; R-Dup (`Aborted(DuplicateKey)`); A1 per key; `split_by` parts carry an `id` for keys. |
| H-1 | The model assumed no crash between a request and its response. | Atomic segments with a checkpoint before each request; `⟦θ ι, k⟧`; R-Crash; crash equivalence (§5.4b); R-Expire-Abort for never-sent holds only. |
| H-2 | `R::status(p)` could ask the wrong binding. | `status(p)` asks the probe's own binding; N0207. |
| H-3 | Deposits nobody expected had no place. | `U(ρ)`, R-Excess-Deposit, not settleable; R-Human-Attribute. |
| M-1, M-4 | Escalated outbound holds had no resolution; closes did not require a final outcome. | R-Human-Delivered/Refunded/Release/Attribute with `ok` (evidence, maker-checker); late deposits go to `U`. |
| M-2 | Escalated money was a counter. | The suspense account `Z ∉ 𝒲`, credited in the same transaction. |
| M-3 | `01` and the calculus disagreed on a failed `Money` split. | `01` §5: any failed split stops the flow and escalates everything it owns. |
| M-5 | Discarding a linear value through `_` was not ruled out. | No weakening (§2.2); N0102. |
| M-6, M-7 | `InternalLedger`, `allowance.spend` and `debit` contradicted the model; `convert` had no rule. | Removed until M8; T-Convert, R-Convert-Ok/Err against `FX_c`. |
| M-8 | `defer` arms were not durable. | Arms are threads, segmented like flows. |
| Low | Lists of collections; plain probes; Percent split rounding; `Money.amount`; `Account`; failed split in an arm; cross-references; `03` §10. | No lists of `Coll`; plain probes are not modelled and carry no money; Percent needs rounding (N0304); T-Read on `Money`; `Account` as `Wallet`; R-Split-Abort stops only the arm's thread; `03` §10 lists every theorem. |

## 11. Runtime-layer review and its resolution (ADR-0025)

| Item | Finding | Resolution here |
|---|---|---|
| C1 | Host retries were deduplicated per rail key, so a retried flow re-ran its ledger effects. | One thread per invocation (Assumptions); `D(k) = (ρ, ι)` binds keys to holds. |
| H1 | A resume could resend a request the rail had received. | Fate `N` and A4; resume only by R-Deliver; crash equivalence without resend. |
| H2 | Excess deposits counted both in the collection and in `U`. | `Dp(ι) ≤ n`; R-Deposit splits a deposit between `Dp` and a `U` record; `owed` counts `n`. |
| H3 | A `defer` arm could re-run from its start after a crash. | Arms are threads with checkpoints (§3.1); the runtime stores the segment index (`07`). |
| H4 | Deposits were inferred from reports. | R-Deposit is the only rule crediting `K`; R-Deliver-C on a `Coll` needs `Dp(ι) = n`; R-Human-Recv moves `Dp(ι)`. |
| H5 | Evidence was not tied to a hold. | `ok(ι)` needs evidence naming `(k, ι)` with `D(k) = (ρ, ι)`; an R-Dup hold can only be refunded. |
| H6 | Suspense and unattributed money were released in arbitrary amounts. | Records `Zr` and `U`, released whole to `dest`; maker-checker per record. |
| M1 | No "never sent", "internal origin" or partial delivery. | Evidence kinds in `ok`; R-Human-Partial. |
| M2 | Evidence could be a non-final raw status. | `ok` uses the runtime's finality rule. |
| M3 | The `07` schema did not match the model. | Not a calculus item; `07` §2. |
| M4 | A quote could be reused, had no expiry or limit. | `Quote` affine (T-Weaken-Aff, no contraction); R-Convert-Err on expiry or `n > max(q)`. |
| Low | `K`, `Z` not per currency; Lemma 2 missed keys; crash equivalence needed renaming; aborted threads kept checkpoints. | Per-currency accounts (§1.1); Lemma 2; `π` in §5.4b; abort rules delete checkpoints (invariant 9). |
