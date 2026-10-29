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
- **termination**;
- **conservation**;
- **agreement with the rail**;
- **no orphaned holds**.

§7 records how ADR-0021 resolved the issues the first version found in
`docs/03-type-system.md` (F1–F10). §8 records how ADR-0022 resolved the independent review
(items 1–8, R1–R7, M4–M7). §9 records how ADR-0023 resolved the second review (C1, H1–H4,
M1–M7 and the low-severity items).

It was written for milestone M2 (`docs/11-roadmap.md`) and is referenced from
`docs/03-type-system.md` §10. It has not been mechanised; a Lean 4 version is optional future
work.

**Scope.** Left out on purpose, because each is orthogonal to the guarantees studied here:
- currencies and scales (index `Amt` and `Money` by `C, S`; the rules are unchanged);
- idempotency keys (G5) and time budgets (G4);
- sessions, tariffs and FX conversion (conservation is stated per currency, §5.5);
- functions and loops;
- lists, except through the packing rules of §2.6, which are what `split_by` produces and
  what `for` over a list of holds uses.

Leaving out functions and lists is sound because of a surface rule (ADR-0023, C1, N0111): a
`Hold` or `Collection` in any written type is `Reserved`, and a `Pending` hold or its
evidence never crosses a call, a `return` or an aggregate. So a function or a list only ever
sees `Θ[ι, R]` values, which T-Pack/T-Unpack and ordinary substitution already cover. All
`Pending` reasoning happens inside one term, which the calculus models in full.

There is one currency, and amounts are natural numbers of minor units, so no floats appear
anywhere.

**Assumptions.**
- **A1 (rail honesty).** Every report a rail makes about an operation (immediate result,
  status, callback) agrees with one fate `F(ι)` that never changes once final. The model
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
  or timing it out by its `until`. A2 is needed only to map real executions onto the finite
  executions of the model (§5.4).

---

## 1. Syntax

### 1.1 Types

```
σ ::= R | P                                  typestates: Reserved, Pending
Θ ::= Hold | Coll_ρ                          the two custody type constructors
τ ::= Amt | Unit | Wallet | Insufficient     copy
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

`copy(τ)` holds exactly for `Amt`, `Unit`, `Wallet` and `Insufficient`.

**The collection accounts are not wallets.** Wallet constants `w` range over a set `𝒲` with
`K_ρ ∉ 𝒲` for every binding `ρ`. No term denotes a `K_ρ`; only `expect_ρ`, `call_ρ` and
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
    | call_ρ(e) | status(e)                  rail call through binding ρ (borrows); status poll
    | peek(e)                                @copy read of the amount (borrows)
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
v ::= n | () | w | ins | (v, v) | money n | hold ι | coll_ρ ι | pack(hold ι)
    | probe ι | rcpt ι | abrt ι | Committed(rcpt ι) | Aborted(abrt ι) | Unknown(probe ι)
```

### 1.3 How surface Nolos maps to λ-Nolos

| Nolos | λ-Nolos |
|---|---|
| `let hold = from.reserve(amt, expires = D)?` | `case reserve(from, amt) of { Ok(hold) ⇒ … ∣ Err(y) ⇒ (return Err(y)) }` (expiry left out) |
| `let c = R::expect(amt, expires = D)` | `let c = expect_R(amt) in …` |
| `let h = acct.hold_funds(m, expires = D)` | `let h = hold_funds(acct, m) in …` |
| `let parts = h.split_by(list, f)` | `split_by(h, [f(x₁), …, f(x_k)])` (`f` pure, so each `f(xᵢ)` is an `Amt` term) |
| `match R::op(hold, …) { … }` | `let (hold, o) = call_R(hold) in case o of { … }` (the borrow, threaded) |
| `R::status(p)` | `status(p)` |
| `hold.amount`, `until = hold.expiry` | `let (n, hold) = peek(hold) in …` (the `@copy` read, threaded) |
| `hold.post(r)` | `post(hold, r)`: `Unit` for a `Hold`, `Money` for a `Coll` |
| `hold.void(why)` in an `Aborted(why)` arm | `void(hold, why)` |
| `hold.void(reason)` before any rail call | `void(hold)` |
| `hold.capture()` | `capture(hold)` (`Hold` only) |
| `escalate(hold)`, `escalate(hold, e)` | `escalate(hold)`, `escalate(hold, e)` |
| `for (x, part) in parts { … }` | one `let part = unpack(packed) in …` per element |
| `defer reconcile(p, every = …, until = …) { … }` | `defer(p) { … }` (header read first; schedule abstracted, §3.3) |
| `split(m, [a])` | `split(m, a)` |
| `account.credit(m)` | `credit(account, m)` |

---

## 2. Typing

The judgement is `Γ; Δ ⊢ e : τ`:
- `Γ` is the **copy** context. It allows weakening and contraction.
- `Δ` is the **linear** context. Every variable in it must be used exactly once.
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

There is **no weakening and no contraction for `Δ`**. That gives G1 for `Money`, holds,
collections and evidence alike.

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
\frac{\Gamma;\Delta \vdash e : \Theta[\iota, R] \quad \Theta = \mathsf{Hold} \text{ or } \Theta = \mathsf{Coll}_\rho}
     {\Gamma;\Delta \vdash \mathsf{call}_\rho(e) : \Theta[\iota, P] \otimes \mathsf{Outcome}[\iota]}\;\text{(T-Call)}
\qquad
\frac{\Gamma;\Delta \vdash e : \mathsf{Probe}[\iota]}
     {\Gamma;\Delta \vdash \mathsf{status}(e) : \mathsf{Outcome}[\iota]}\;\text{(T-Status)}
\qquad
\frac{\Gamma;\Delta \vdash e : \Theta[\iota, \sigma]}
     {\Gamma;\Delta \vdash \mathsf{peek}(e) : \mathsf{Amt} \otimes \Theta[\iota, \sigma]}\;\text{(T-Read)}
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

A configuration is `C = ⟨W ; H ; F ; I ; X ; S ; Q ; T⟩`:

| Part | Meaning |
|---|---|
| `W : Wallet → ℕ` | balances, including the collection account `K` |
| `H : ι ↦ (w, n, s, Θ)` | the hold ledger: account (`K_ρ` for a `Coll_ρ`), amount, state `s ∈ {R, P, Posted, Voided, Escalated, Captured, Split, Expired, Resolved}`, constructor |
| `F : ι ↦ f`, `f ∈ {C, A, M(n′)}` | the rail's fate for each called hold, fixed at call time; `M(n′)`: committed for `n′ ≠ n` (M1) |
| `I ∈ ℕ` | inbound: the total the rails deposited into the collection accounts |
| `X ∈ ℕ` | escalated `Money` from flow aborts |
| `S ∈ ℕ` | settled: the total the runtime swept out of `K`, outside flows |
| `Q` | multiset of deferred reconciliations `⟨ι; e_c; e_a; e_t⟩` |
| `T` | multiset of threads (closed terms) |

A flow starts as `⟨W₀ ; ∅ ; ∅ ; 0 ; 0 ; 0 ; ∅ ; {e}⟩` with `⊢ e : Unit`. There is no error
state.

Two derived quantities on each `K = K_ρ`:
- `owed(K) = Σ { n̂_ι : Θ_ι = Coll_ρ, s_ι ∈ {P, Escalated} }`, every collection that may
  still be owed money, **regardless of `F`**: what the runtime can compute (review item 2).
  `n̂_ι` is `max(n, n′)` if the rail reported a commit for `n′` (fate `M(n′)`, which the
  runtime journals), and `n` otherwise. A collection a human has resolved is `Resolved` and no
  longer counts (ADR-0023);
- `committed(K) = Σ { n_ι : Θ_ι = Coll_ρ, F(ι) = C, s_ι ∈ {P, Escalated} }`, the subset the
  rail committed for the right amount. Note that `committed(K) ≤ owed(K)`.

Write `dep(ι)` for what the rail deposited for a collection: `n` if `F(ι) = C`, `n′` if
`F(ι) = M(n′)`, and `0` otherwise.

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
| R-Call-C | `call_ρ(θ ι)`, `s = R` | `(θ ι, Committed(rcpt ι))`; `s := P`; `F(ι) := C`; if `Θ = Coll_ρ`: `W(K_ρ) += n`, `I += n` |
| R-Call-A | `call_ρ(θ ι)`, `s = R` | `(θ ι, Aborted(abrt ι))`; `s := P`; `F(ι) := A` |
| R-Call-U | `call_ρ(θ ι)`, `s = R`, any `f ∈ {C, A, M(n′)}` | `(θ ι, Unknown(probe ι))`; `s := P`; `F(ι) := f`; if `Θ = Coll_ρ`: `W(K_ρ) += dep(ι)`, `I += dep(ι)` |
| R-Status | `status(probe ι)` | one of `Committed(rcpt ι)` if `F(ι) = C`, `Aborted(abrt ι)` if `F(ι) = A`, or `Unknown(probe ι)` (always, if `F(ι) = M(n′)`) |
| R-Read | `peek(θ ι)` | `(n, θ ι)` |
| R-Post-Hold | `post(hold ι, rcpt ι)`, `s = P`, `F(ι) = C` | `()`; `s := Posted` |
| R-Post-Coll | `post(coll ι, rcpt ι)`, `s = P`, `F(ι) = C` | `money n`; `W(K) −= n`; `s := Posted` |
| R-Void-R | `void(θ ι)`, `s = R` | `()`; if `Θ = Hold`: `W(w) += n`; `s := Voided` |
| R-Void-P | `void(θ ι, abrt ι)`, `s = P`, `F(ι) = A` | `()`; if `Θ = Hold`: `W(w) += n`; `s := Voided` |
| R-Esc-Hold | `escalate(θ ι)`, `s ∈ {R, P}` | `()`; `s := Escalated` |
| R-Esc-With | `escalate(θ ι, ε)`, `ε ∈ {rcpt ι, abrt ι, probe ι}`, `s ∈ {R, P}` | `()`; `s := Escalated` (the record stores `ε`) |
| R-Capture | `capture(hold ι)`, `s = R` | `money n`; `s := Captured` |
| R-Unpack | `let x = unpack(pack(hold ι)) in e` | `e[hold ι/x]` |
| R-SplitBy | `split_by(hold ι, [a₁, …, a_k])`, `s = R`, `Σ aᵢ = n`, `ι₁ … ι_k` fresh | `(pack(hold ι₁), …, pack(hold ι_k))`; `H(ιᵢ) := (w, aᵢ, R, Hold)`; `s := Split` |
| R-SplitBy-Abort | `t = E[split_by(hold ι, [a₁, …, a_k])]`, `Σ aᵢ ≠ n` | as R-Split-Abort: thread `t` is removed; every hold or collection in `t`, including `ι`, gets `s := Escalated`; `X += μ(t)` (ADR-0021 decision 7) |
| R-Split | `split(money n, a)`, `a ≤ n` | `(money a, money (n − a))` |
| R-Split-Abort | `t = E[split(money n, a)]`, `a > n` | thread `t` is removed; every hold or collection in `t` gets `s := Escalated`; `X += μ(t)` |
| R-Merge | `merge(money m, money n)` | `money (m + n)` |
| R-Credit | `credit(w, money n)` | `()`; `W(w) += n` |
| R-Defer | `defer(probe ι){r ⇒ e_c ∣ a ⇒ e_a ∣ Timeout ⇒ e_t}` | `()`; `Q += ⟨ι; e_c; e_a; e_t⟩` |

Here `θ ι` stands for `hold ι` or `coll_ρ ι` as `Θ` says. The pure rules (`let`, `let (x,y)`,
`;`, `+`, and `case` on an outcome value) are standard.

### 3.3 Scheduler and runtime rules

| Rule | Condition | Effect |
|---|---|---|
| R-Resolve-C | `⟨ι; e_c; e_a; e_t⟩ ∈ Q`, `F(ι) = C` | remove it; `T += e_c[rcpt ι / r]` |
| R-Resolve-A | `⟨ι; e_c; e_a; e_t⟩ ∈ Q`, `F(ι) = A` | remove it; `T += e_a[abrt ι / a]` |
| R-Timeout | `⟨ι; e_c; e_a; e_t⟩ ∈ Q` | remove it; `T += e_t` |
| R-Expire | `H(ι).s = R` and `own(C, ι) = 0` | `s := Expired`; if `Θ = Hold`: `W(w) += n` |
| R-Settle | `0 < m ≤ W(K) − owed(K)` | `W(K) −= m`; `S += m` |
| R-Human-Recv | `H(ι) = (K, n, Escalated, Coll_ρ)`, `dep(ι) > 0`, a wallet `w_h` | `W(K) −= dep(ι)`; `W(w_h) += dep(ι)`; `s := Resolved` |
| R-Human-Close | `H(ι) = (K, n, Escalated, Coll_ρ)`, `dep(ι) = 0` | `s := Resolved` |
| R-Done | `() ∈ T` | remove it |

- **Exactly one arm runs.** A reconciliation leaves `Q` exactly once.
- **Polling is abstracted** (`every`, `until`, `max_status_polls`): the fate may be revealed at
  any time (Resolve), or the deadline may pass (Timeout).
- **R-Expire** never fires on well-typed configurations (invariant 4). It exists for crash
  recovery.
- **R-Settle** needs no oracle and makes progress (`m > 0`, review item 6).
- **R-Human-\*** model a person resolving an escalated collection from the rail's own records
  (ADR-0023): *received* moves what the rail actually deposited to a named account; *not
  received* closes it. Either way the collection leaves `owed(K)`. The person reads the rail's
  records, so the side condition on `dep(ι)` is out-of-band knowledge, not a runtime oracle.
- **Amount mismatch (M1).** `F(ι) = M(n′)` is never reported as committed: R-Call-U is the
  only call rule for it, and R-Status reports `Unknown`, so no R-Resolve applies and the entry
  reaches R-Timeout. The program escalates the hold; the runtime has journaled the report.
- **`aborts_final = false`.** For such adapters the runtime never reports a non-final
  failure as `Aborted`. In the model that is just R-Call-U or R-Status choosing `Unknown`, so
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
5. **Evidence.** If `rcpt ι` occurs then `F(ι) = C`. If `abrt ι` occurs then `F(ι) = A`.
   `probe ι` occurs only while `H(ι).s = P`.
6. **Collection accounts.** For every binding, `W(K) ≥ committed(K)`; more precisely
   `W(K) ≥ Σ { dep(ι) : Θ_ι = Coll_ρ, s_ι ∈ {P, Escalated} }`.
7. **Reserved holds have no evidence (ADR-0023).** If `H(ι).s = R` then none of `rcpt ι`,
   `abrt ι`, `probe ι` occurs in `T ∪ Q`.

The lemmas are ordered so that each depends only on earlier ones (review item 7).

**Lemma 1 (additive branches).** In a well-typed term, every arm of a `case` or `defer`, and
both branches of `case reserve`, contain the same multiset of linear runtime values, apart
from what each binds itself.

*Sketch.* Each branch is checked against the same `Δ₂` and must consume it exactly.

**Lemma 2 (copy values carry nothing linear).** If `copy(τ)` and `⊢ v : τ`, then `v` contains
no `money n`, no hold, collection or packed hold, and no evidence.

*Sketch.* By T-Num, T-Unit, T-Wallet and T-Ins, the only values of copy types are `n`, `()`,
`w` and `ins`.

**Lemma 3 (substitution).** If `Γ, x:τ'; Δ ⊢ e : τ` with `copy(τ')`, or `Γ; Δ, x:τ' ⊢ e : τ`,
and `·;Δ' ⊢ v : τ'`, then `Γ; Δ ⊎ Δ' ⊢ e[v/x] : τ`. In the linear case, `x` occurs exactly
once on every path, counting additive branches once. In the copy case, the duplicated `v`
carries nothing linear (Lemma 2).

*Sketch.* Induction on the typing derivation, using T-Var-Copy and T-Var-Lin with empty `Δ`.

**Lemma 4 (only four rules touch `K`).** `W(K)` changes only by:
- R-Call-C/U on a `Coll_ρ` with `dep(ι) > 0` (`+dep(ι)`, and the right-hand side of
  invariant 6 grows by the same amount);
- R-Post-Coll (`−n`; that collection has `F(ι) = C`, so `dep(ι) = n`, and it leaves the sum);
- R-Human-Recv (`−dep(ι)`, and that collection leaves the sum as it becomes `Resolved`);
- R-Settle (`−m`, with `m ≤ W(K) − owed(K)`). Since `dep(ι) ≤ n̂_ι` for every collection,
  `owed(K) ≥ Σ dep(ι)` over those in `P` or `Escalated`, so `W(K) − m ≥ owed(K)` keeps the
  sum covered.

Each preserves invariant 6.

*Sketch.* `K_ρ ∉ 𝒲`, so `reserve`, `hold_funds`, `void` of a `Hold`, `capture` and `credit`
never name a `K_ρ`. Rules on a `Coll` other than call, post and human resolution leave `W`
unchanged. A collection escalated after the rail committed stays in `owed(K)` until a human
resolves it, so settlement cannot sweep money that resolution still needs.

**Lemma 5 (co-location, ADR-0023).** In a well-typed configuration, for every `ι` with
`H(ι).s = P`, the value `θ ι` and every piece of evidence for `ι` occur in the same thread or
in the same entry of `Q`.

*Sketch.* R-Call creates `θ ι` and its outcome in one thread. Evidence can only be consumed by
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
- **R-Call-C/A/U.** `Σ(ι) := (P, Θ)`; invariant 3 holds since `F(ι)` is set. The hold keeps
  its single occurrence; exactly one piece of evidence or one probe is created, matching `F`
  (invariants 4, 5). Invariant 7 no longer applies to `ι`. Invariant 6 by Lemma 4.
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
- **R-Split-Abort, R-SplitBy-Abort.** Remove a thread. Every hold it owned becomes
  `Escalated`, and by Lemma 5 that thread also held all their evidence, which disappears with
  it (invariant 4). Holds moved into `Q` belong to the scheduler, not to the thread (M7), and
  are untouched.
- **R-Defer.** Moves the probe and the captured `Δ₂` into `Q` (invariant 2, from T-Defer). By
  Lemma 5 the hold of the probe moves too.
- **R-Resolve-C/A, R-Timeout.** Remove an entry and type the chosen arm by invariant 2 and
  Lemma 3, instantiating `r`/`a` with the evidence invariant 5 justifies. Lemma 1 keeps the
  ownership counts.
- **R-Settle, R-Human-Recv, R-Human-Close.** Change `W`, `S` and `H` only; invariant 6 by
  Lemma 4. Human resolution applies only to `Escalated` collections, which no term mentions.
- **R-Expire.** Never applies (invariant 4).
- **R-Done** removes `()`, which owns nothing.
- **The pure rules** follow from Lemma 3.

### 5.2 Progress

> If `⊢ C`, then `C` is **final** (`Q = ∅` and every thread is `()`), or `C → C'`.

*Sketch.* If `Q ≠ ∅`, R-Timeout applies. Otherwise every well-typed redex steps:
- `post`: by typing, invariants 3 and 5 give `s = P` and `F(ι) = C`. For a `Coll`,
  invariant 6 gives `W(K) ≥ n`.
- `void(·, abrt ι)`: likewise.
- `status`: R-Status always has a consistent report.
- `unpack(pack(·))`, `peek`, `call`, `capture`, `escalate`, `expect`, `hold_funds`: always
  step.
- `case reserve`, `split` and `split_by`: each has a rule for both outcomes.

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
- R-Call and R-Status are the rail's answers;
- R-Resolve is a status report delivered by the scheduler.

R-Settle uses `owed(K)`, which does not depend on `F`. So an implementation reacts to rail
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
- `E(C)` is the number of collections in `Escalated` (not yet `Resolved`);
- `M(C) = (M₁(C), E(C), Σ_ρ W(K_ρ))`, ordered lexicographically on `ℕ × ℕ × ℕ`.

> **Theorem (Termination, review item 6).** There is no infinite sequence `C₀ → C₁ → …` from
> a well-typed configuration.

*Sketch.* Every step strictly decreases `M`.

| Rule | Effect on `M` |
|---|---|
| thread rules | consume at least one non-value node: `M₁` falls by ≥ 1. Substituting values adds nothing (values have size 0); R-Call on a committed `Coll` raises `W(K)` and an escalation raises `E`, but `M₁` falls first. R-SplitBy yields values only |
| R-Split-Abort | removes a thread: `M₁` falls by ≥ 1 |
| R-Defer | the thread loses `3 + arms` and `Q` gains `2 + arms`: `M₁` falls by 1 |
| R-Resolve, R-Timeout | `Q` loses `2 + arms` and `T` gains `1 + |chosen arm|`: `M₁` falls by ≥ 1 |
| R-Done | removes a thread of weight 1 |
| R-Human-\* | `M₁` unchanged; `E` falls by 1 |
| R-Settle | `M₁` and `E` unchanged; `Σ W(K_ρ)` falls by `m > 0` |
| R-Expire | never fires on well-typed configurations |

`ℕ × ℕ × ℕ` is well-founded under the lexicographic order.

> **Corollary (Liveness, under A2).** Every real execution of a well-typed flow reaches a
> final configuration.

*Sketch.* By Progress, a non-final configuration always has an enabled step: a thread step,
or R-Timeout when `Q ≠ ∅`. The runtime takes thread steps. A2 guarantees that it eventually
takes the scheduler step for every deferred entry; A2 is reasonable because every `until` is
finite (N0206, ADR-0023). By Termination, it cannot step forever.

### 5.5 Conservation

Define, over outbound holds only (a `Coll` sets nothing aside; its money is in `W(K)` once
deposited):

$$
\mathrm{Total}(C) \;=\; \sum_{w} W(w)
\;+\; \sum_{\Theta_\iota = \mathsf{Hold},\ s_\iota \in \{R,P\}} n_\iota
\;+\; \sum_{t \in T} \mu(t) \;+\; \sum_{q \in Q} \mu(q)
\;+\; \sum_{\Theta_\iota = \mathsf{Hold},\ s_\iota = \mathrm{Posted}} n_\iota
\;+\; \sum_{\Theta_\iota = \mathsf{Hold},\ s_\iota = \mathrm{Escalated}} n_\iota
\;+\; X \;+\; S
$$

The terms are, in order:
- **balances**, including `K`;
- **held**;
- **live money**;
- **delivered**;
- **escalated holds**, then **escalated money** `X` (review R1);
- **settled** `S` (review R1).

Two surface operations are outside the calculus and add buckets of their own (ADR-0023, M5):
- **`convert`** moves `Money` in currency `C₁` to an FX counterparty and receives `Money` in
  `C₂`. Conservation is stated per currency: `Total_C − I_C − Xin_C + Xout_C` is invariant,
  where `Xout_C` and `Xin_C` are the amounts handed to and received from the counterparty in
  `C`, exactly as `I` treats rail deposits.
- **`allowance.spend`** (M8) moves funds from an **escrowed** bucket, set aside when the
  allowance was granted, to live money.

> **Theorem (Conservation).** If `⊢ C` and `C → C'`, then `Total(C') − I' = Total(C) − I`.

*Sketch.*

| Rule | Moves |
|---|---|
| R-Reserve-Ok | balance to held |
| R-HoldFunds | live money to held |
| R-SplitBy | held to held (`Σ aᵢ = n`) |
| R-SplitBy-Abort | as R-Split-Abort |
| R-Call, `Coll` with a deposit | `+dep(ι)` to `W(K)` and to `I` |
| R-Post-Hold | held to delivered |
| R-Post-Coll | `W(K)` to live money |
| R-Void, `Hold` | held to balance |
| R-Esc, `Hold` | held to escalated |
| R-Capture | held to live money |
| R-Split, R-Merge | amounts preserved |
| R-Credit | live money to balance |
| R-Split-Abort | the thread's held to escalated; `μ(t)` to `X` |
| R-Settle | `W(K)` to `S` |
| R-Human-Recv | `W(K)` to `W(w_h)`: balance to balance |
| R-Human-Close | no money moves |
| R-Defer, R-Resolve, R-Timeout | money between `T` and `Q` (Lemma 1) |
| R-Status, R-Read, R-Unpack, R-Expect, R-Reserve-Err, and `Coll` voids and escalations | no money moves |
| pure rules | Lemma 3 (linear values move once; copy values carry no money, Lemma 2) |

Hence, in every reachable configuration:

$$
\sum_w W_0(w) + I \;=\; \sum_w W(w) + \text{held} + \text{live money} + \text{delivered} + \text{escalated} + X + \text{settled}.
$$

### 5.6 Agreement with the rail (under A1)

> **Theorem (Agreement).** In every reachable configuration:
> 1. if `H(ι).s = Posted` then `F(ι) = C`: the rail committed, for the hold's amount;
> 2. if `H(ι).s = Voided` and `F(ι)` is defined, then `F(ι) = A`.

*Sketch.* Posted is entered only by R-Post-\*, and Voided after a call only by R-Void-P. Both
require the matching `F`, and well-typed programs always meet those conditions (Erasure). A
fate `M(n′)` is never reported as committed (§3.3), so a hold with the wrong amount is never
posted. A hold whose fate the program never learned ends **settled correctly after
reconciliation, or `Escalated`** (review R2). Real rails meet the model's reporting rules by
A1 and A1′.

### 5.7 No orphaned holds (G3)

> **Corollary.** If `⊢ C` and `C` is final, no hold or collection has `s ∈ {R, P}`. With
> Liveness (§5.4), every real execution of a well-typed flow ends without orphans, under A2.

*Sketch.* By invariant 4, an `R` or `P` hold occurs once in `T ∪ Q`, and a final
configuration contains none.

### 5.8 Examples

`examples/p2p.nolos`:

```
case reserve(from, amt) of {
  Ok(hold) ⇒
    let (hold, o) = call(hold) in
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

`cash_out` has the same shape with `let c = expect_ρ(amt + fee)`, `call_ρ(c)` and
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

N0111, N0112, N0205, N0206, N0309 and N0606 are surface rules with no calculus counterpart to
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
