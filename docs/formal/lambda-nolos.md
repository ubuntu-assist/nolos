# λ-Nolos — the formal core

This document defines **λ-Nolos**, a minimal calculus for the part of Nolos that the core
guarantees depend on:

- `Amount` (copy) and `Money` (linear);
- `Hold` (linear, with typestate and a hold name);
- `Outcome` with `Committed`, `Aborted` and `Unknown`, and linear rail evidence;
- `defer reconcile`.

It gives the syntax, the typing rules, a small-step semantics, and proof sketches of
**progress**, **preservation**, **conservation**, **agreement with the rail** and **no orphaned
holds**. Section 7 lists the issues the first version of this calculus found in
`docs/03-type-system.md` (F1–F10), and how ADR-0021 resolves each.

It was written for milestone M2 (`docs/11-roadmap.md`) and is referenced from
`docs/03-type-system.md` §10. It has not been mechanised; a Lean 4 version is optional future
work.

**Scope.** Left out on purpose, because each is orthogonal to the guarantees studied here:
- currencies and scales (index `Amt` and `Money` by `C, S`; the rules are unchanged);
- idempotency keys (G5) and time budgets (G4);
- sessions, tariffs and FX conversion;
- functions and loops;
- `split_by` on holds (modelled through `Money` splits, whose failure behaves the same way).

Both custodies are modelled: outbound transfers, and internal-custody collections through a
collection account `K`. There is one currency, and amounts are natural numbers of minor
units, so no floats appear anywhere.

---

## 1. Syntax

### 1.1 Types

```
σ ::= R | P                                  hold typestates: Reserved, Pending
κ ::= out | in                               custody: outbound transfer, internal collection
τ ::= Amt | Unit | Wallet | Insufficient     copy
    | Money | Hold[ι, σ, κ] | Probe[ι]       linear
    | Rcpt[ι] | Abrt[ι]                      linear evidence about hold ι
    | Outcome[ι] | τ ⊗ τ                     linear
```

- `ι` ranges over **hold names**. Statically, a name is introduced fresh when a hold is
  created. At runtime it is the hold's identity in the ledger.
- `Rcpt[ι]` is evidence that the rail **committed** the operation on hold `ι`. `Abrt[ι]` is
  evidence that it **aborted** it. Both are **linear** (ADR-0021): each must be used exactly
  once, by `post`, `void` or `escalate`, and only for hold `ι`.
- `Hold[ι, P, κ]` (**Pending**) is a hold that has been sent to a rail and is not yet settled.
- `κ` records the custody. An outbound hold (`out`, from `reserve`) sets aside a wallet's
  funds to send out. An internal-custody hold (`in`, from `expect`) records an *expected*
  deposit on the collection account `K` and sets aside nothing.
- The terminal states (Posted, Voided, Escalated, Captured, Expired) have no type. A hold in a
  terminal state has been consumed and no longer exists as a value, so the typestate is
  carried by linearity.

`copy(τ)` holds for `Amt`, `Unit`, `Wallet` and `Insufficient`. Every other type is linear. A
copy type never contains `Money`, a hold or evidence (Lemma 3).

**The collection account is not a wallet.** Wallet constants `w` range over a set `𝒲` with
`K ∉ 𝒲`. No term denotes `K`, so `reserve`, `void`, `capture` and `credit` can never touch it.
Only `expect`, `call` and `post` on an `in` hold reach it, implicitly. This is the calculus
counterpart of the surface type `CollectionAccount` (`01-language-spec.md` §11), which is not
a `Wallet` or `Account` and has no money operations (N0307).

### 1.2 Expressions

```
e ::= x | n | () | w | ins                   variables, amounts (n ∈ ℕ), unit, wallets,
                                             the Insufficient value
    | e + e                                  amount arithmetic
    | (e, e) | let (x, y) = e in e           linear pairs
    | let x = e in e | e ; e
    | case reserve(w, e) of { Ok(x) ⇒ e | Err(y) ⇒ e }    reserve: may fail
    | let x = expect(e) in e                 expectation on the collection account
    | call(e)                                rail call (borrows the hold)
    | post(e, e) | void(e) | void(e, e)      settle a hold
    | escalate(e) | escalate(e, e) | capture(e)
    | split(e, e) | merge(e, e) | credit(w, e)
    | case e of { Committed(r) ⇒ e | Aborted(a) ⇒ e | Unknown(p) ⇒ e }
    | defer(e) { Committed(r) ⇒ e | Aborted(a) ⇒ e | Timeout ⇒ e }
```

Runtime values (they never appear in source programs):

```
v ::= n | () | w | ins | (v, v) | money n | hold ι | probe ι | rcpt ι | abrt ι
    | Committed(rcpt ι) | Aborted(abrt ι) | Unknown(probe ι)
```

### 1.3 How surface Nolos maps to λ-Nolos

| Nolos | λ-Nolos |
|---|---|
| `let hold = from.reserve(amt, expires = D)?` | `case reserve(from, amt) of { Ok(hold) ⇒ … ∣ Err(y) ⇒ (return Err(y)) }` (expiry left out) |
| `let hold = Rail::expect(amt, expires = D)` | `let hold = expect(amt) in …` |
| `match R::op(hold, …) { … }` | `let (hold, o) = call(hold) in case o of { … }` (the borrow, threaded) |
| `hold.post(r)` | `post(hold, r)`: `Unit` for outbound, `Money` for internal custody |
| `hold.void(why)` in an `Aborted(why)` arm | `void(hold, why)` |
| `hold.void(reason)` before any rail call | `void(hold)` |
| `hold.capture()` | `capture(hold)` |
| `escalate(hold)`, `escalate(hold, e)`, `escalate(p)` | `escalate(hold)`, `escalate(hold, e)`, `escalate(p)` |
| `defer reconcile(p, every = …, until = …) { … }` | `defer(p) { … }` (header read first; the schedule becomes nondeterminism, §3.3) |
| `split(m, [a])` | `split(m, a)`, giving the part and the remainder |
| `account.credit(m)` | `credit(account, m)` |

The `Err` branch returning from the flow is outside the calculus (no functions). Any
continuation that consumes nothing linear fits the rule.

---

## 2. Typing

The judgement is `Γ; Δ ⊢ e : τ`:
- `Γ` is the **copy** context. It allows weakening and contraction.
- `Δ` is the **linear** context. Every variable in it must be used exactly once.
- `Δ₁ ⊎ Δ₂` splits a linear context into two disjoint parts.
- `copy(τ)` is the predicate from §1.1.

### 2.1 Structural rules

$$
\frac{x : \tau \in \Gamma}{\Gamma;\ \cdot \vdash x : \tau}\;\text{(T-Var-Copy)}
\qquad
\frac{}{\Gamma;\ x{:}\tau \vdash x : \tau}\;\text{(T-Var-Lin)}
$$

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

When a pair has a linear component, both components are linear (`τ₁ ⊗ τ₂` is never copy).
There is **no weakening and no contraction for `Δ`**. That alone gives G1: `Money` cannot be
dropped or duplicated, and neither can a hold or a piece of evidence.

### 2.2 Creating holds

$$
\frac{\Gamma;\Delta_1 \vdash e_a : \mathsf{Amt} \quad
      \Gamma;\Delta_2, x{:}\mathsf{Hold}[\iota, R, \mathit{out}] \vdash e_1 : \tau \quad
      \Gamma, y{:}\mathsf{Insufficient};\Delta_2 \vdash e_2 : \tau \quad
      \iota \notin \mathrm{names}(\Gamma, \Delta_2, \tau)}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{case}\ \mathsf{reserve}(w, e_a)\ \mathsf{of}\ \{\mathsf{Ok}(x) \Rightarrow e_1 \mid \mathsf{Err}(y) \Rightarrow e_2\} : \tau}\;\text{(T-Reserve)}
$$

$$
\frac{\Gamma;\Delta_1 \vdash e_a : \mathsf{Amt} \quad \Gamma;\Delta_2, x{:}\mathsf{Hold}[\iota, R, \mathit{in}] \vdash e : \tau \quad \iota \notin \mathrm{names}(\Gamma, \Delta_2, \tau)}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{let}\ x = \mathsf{expect}(e_a)\ \mathsf{in}\ e : \tau}\;\text{(T-Expect)}
$$

The two branches of T-Reserve are additive. The fresh name `ι` exists only in the `Ok` branch.

### 2.3 Rail calls and settling holds (typestate)

$$
\frac{\Gamma;\Delta \vdash e : \mathsf{Hold}[\iota, R, \kappa]}
     {\Gamma;\Delta \vdash \mathsf{call}(e) : \mathsf{Hold}[\iota, P, \kappa] \otimes \mathsf{Outcome}[\iota]}\;\text{(T-Call)}
$$

$$
\frac{\Gamma;\Delta_1 \vdash e_1 : \mathsf{Hold}[\iota, P, \mathit{out}] \quad \Gamma;\Delta_2 \vdash e_2 : \mathsf{Rcpt}[\iota]}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{post}(e_1, e_2) : \mathsf{Unit}}\;\text{(T-Post-Out)}
\qquad
\frac{\Gamma;\Delta_1 \vdash e_1 : \mathsf{Hold}[\iota, P, \mathit{in}] \quad \Gamma;\Delta_2 \vdash e_2 : \mathsf{Rcpt}[\iota]}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{post}(e_1, e_2) : \mathsf{Money}}\;\text{(T-Post-In)}
$$

$$
\frac{\Gamma;\Delta_1 \vdash e_1 : \mathsf{Hold}[\iota, P, \kappa] \quad \Gamma;\Delta_2 \vdash e_2 : \mathsf{Abrt}[\iota]}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{void}(e_1, e_2) : \mathsf{Unit}}\;\text{(T-Void-P)}
\qquad
\frac{\Gamma;\Delta \vdash e : \mathsf{Hold}[\iota, R, \kappa]}
     {\Gamma;\Delta \vdash \mathsf{void}(e) : \mathsf{Unit}}\;\text{(T-Void-R)}
$$

$$
\frac{\Gamma;\Delta \vdash e : \mathsf{Hold}[\iota, R, \mathit{out}]}
     {\Gamma;\Delta \vdash \mathsf{capture}(e) : \mathsf{Money}}\;\text{(T-Capture)}
\qquad
\frac{\Gamma;\Delta \vdash e : \mathsf{Hold}[\iota, \sigma, \kappa]}
     {\Gamma;\Delta \vdash \mathsf{escalate}(e) : \mathsf{Unit}}\;\text{(T-Esc-Hold)}
\qquad
\frac{\Gamma;\Delta \vdash e : \mathsf{Probe}[\iota]}
     {\Gamma;\Delta \vdash \mathsf{escalate}(e) : \mathsf{Unit}}\;\text{(T-Esc-Probe)}
$$

$$
\frac{\Gamma;\Delta_1 \vdash e_1 : \mathsf{Hold}[\iota, \sigma, \kappa] \quad \Gamma;\Delta_2 \vdash e_2 : \varepsilon \quad \varepsilon \in \{\mathsf{Rcpt}[\iota], \mathsf{Abrt}[\iota], \mathsf{Probe}[\iota]\}}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{escalate}(e_1, e_2) : \mathsf{Unit}}\;\text{(T-Esc-With)}
$$

These rules encode the typestate automaton of ADR-0021:

```
Reserved --call-------------------> Pending      (borrow)
Reserved --void-------------------> Voided       (voluntary, no rail involved)
Reserved --capture (out only)-----> Captured     (funds become Money)
Pending  --post(Rcpt[ι])----------> Posted       (out: Unit; in: Money from K)
Pending  --void(Abrt[ι])----------> Voided
Reserved, Pending --escalate[ ,ev]-> Escalated   (ev of the same ι, stored in the record)
```

Once a hold has been sent to a rail, it can be posted only with that rail's receipt **for this
hold**, and voided only with that rail's abort **for this hold**. Every rule that takes
evidence requires the evidence's `ι` to equal the hold's `ι`: this is N0107 in the
implementation. There is **no implicit consumption**: `escalate(hold)` consumes only the hold,
so evidence bound in the same arm must be passed as `escalate(hold, r)` or used otherwise.

### 2.4 Money

$$
\frac{\Gamma;\Delta_1 \vdash e_1 : \mathsf{Money} \quad \Gamma;\Delta_2 \vdash e_2 : \mathsf{Amt}}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{split}(e_1, e_2) : \mathsf{Money} \otimes \mathsf{Money}}\;\text{(T-Split)}
\qquad
\frac{\Gamma;\Delta_1 \vdash e_1 : \mathsf{Money} \quad \Gamma;\Delta_2 \vdash e_2 : \mathsf{Money}}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{merge}(e_1, e_2) : \mathsf{Money}}\;\text{(T-Merge)}
$$

$$
\frac{\Gamma;\Delta \vdash e : \mathsf{Money}}
     {\Gamma;\Delta \vdash \mathsf{credit}(w, e) : \mathsf{Unit}}\;\text{(T-Credit)}
$$

`split(m, a)` returns the part `a` and the remainder. Both are `Money`, so the remainder must
be used (G1, N0102).

### 2.5 Outcomes and deferred reconciliation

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

- **G2 (outcome totality) is syntactic.** `case` has exactly the three arms, and every arm
  binds **linear** evidence for `ι`, which the arm must consume. A `Committed` arm that does
  not post (or escalate with) its receipt is ill-typed. There is no wildcard (N0202) and no
  way to drop the probe.
- **The branches are additive.** Each arm is checked against the *same* `Δ₂` and must consume
  all of it, plus its own evidence.
- **Capture by `defer`.** In T-Defer, `Δ₂` is exactly the set of linear values the reconcile
  block captures (it "moves into" the block, N0104). Every arm, including `Timeout`, must
  consume all of them (N0204, N0102). The header (`every`, `until`) is evaluated before the
  capture (ADR-0021, F10); it is abstracted away in §3.3.

---

## 3. Small-step semantics

### 3.1 Configurations

A configuration is `C = ⟨W ; H ; F ; I ; X ; S ; Q ; T⟩`:

| Part | Meaning |
|---|---|
| `W : Wallet → ℕ` | balances, including the collection account `K` |
| `H : ι ↦ (w, n, s, κ)` | the hold ledger: account (`K` for `in` holds), amount, state `s ∈ {R, P, Posted, Voided, Escalated, Captured, Expired}`, custody |
| `F : ι ↦ f`, `f ∈ {C, A}` | the rail's **true** fate for each called hold, fixed at call time and hidden from the program unless reported |
| `I ∈ ℕ` | inbound: the total the rails deposited into `K` for internal-custody holds |
| `X ∈ ℕ` | escalated `Money`: funds parked in the escalation queue by a flow abort |
| `S ∈ ℕ` | settled: the total the runtime has swept out of `K` (e.g. to a bank), outside flows |
| `Q` | multiset of deferred reconciliations `⟨ι; e_c; e_a; e_t⟩` (the outbox, `07-runtime.md` §3) |
| `T` | multiset of threads (closed terms) |

A flow starts as `⟨W₀ ; ∅ ; ∅ ; 0 ; 0 ; 0 ; ∅ ; {e}⟩` with `⊢ e : Unit`. There is **no error
state**: every failure mode is a step (§3.2).

### 3.2 Thread rules

Evaluation contexts are left to right:
`E ::= [] | E + e | v + E | (E, e) | (v, E) | let x = E in e | let (x,y) = E in e | E ; e |
op(v…, E, e…) | case E of {…} | defer(E){…}`.

The rules below rewrite one thread `E[r] ↦ E[r']` and update the other components. Unchanged
components are omitted, and `H(ι) = (w, n, s, κ)`.

| Rule | Redex and side condition | Result and state change |
|---|---|---|
| R-Reserve-Ok | `case reserve(w, n) of {Ok(x) ⇒ e₁ ∣ Err(y) ⇒ e₂}`, `W(w) ≥ n`, `ι` fresh | `e₁[hold ι/x]`; `W(w) −= n`; `H(ι) := (w, n, R, out)` |
| R-Reserve-Err | same, `W(w) < n` | `e₂[ins/y]` |
| R-Expect | `let x = expect(n) in e`, `ι` fresh | `e[hold ι/x]`; `H(ι) := (K, n, R, in)` |
| R-Call-C | `call(hold ι)`, `s = R` | `(hold ι, Committed(rcpt ι))`; `s := P`; `F(ι) := C`; if `κ = in`: `W(K) += n`, `I += n` |
| R-Call-A | `call(hold ι)`, `s = R` | `(hold ι, Aborted(abrt ι))`; `s := P`; `F(ι) := A` |
| R-Call-U | `call(hold ι)`, `s = R`, any `f ∈ {C, A}` | `(hold ι, Unknown(probe ι))`; `s := P`; `F(ι) := f`; if `f = C` and `κ = in`: `W(K) += n`, `I += n` |
| R-Post-Out | `post(hold ι, rcpt ι)`, `s = P`, `κ = out`, `F(ι) = C` | `()`; `s := Posted` |
| R-Post-In | `post(hold ι, rcpt ι)`, `s = P`, `κ = in`, `F(ι) = C` | `money n`; `W(K) −= n`; `s := Posted` |
| R-Void-R | `void(hold ι)`, `s = R` | `()`; if `κ = out`: `W(w) += n`; `s := Voided` |
| R-Void-P | `void(hold ι, abrt ι)`, `s = P`, `F(ι) = A` | `()`; if `κ = out`: `W(w) += n`; `s := Voided` |
| R-Esc-Hold | `escalate(hold ι)`, `s ∈ {R, P}` | `()`; `s := Escalated` |
| R-Esc-With | `escalate(hold ι, ε)`, `ε ∈ {rcpt ι, abrt ι, probe ι}`, `s ∈ {R, P}` | `()`; `s := Escalated` (the record stores `ε`) |
| R-Esc-Probe | `escalate(probe ι)` | `()` (recorded for humans; no money moves) |
| R-Capture | `capture(hold ι)`, `s = R`, `κ = out` | `money n`; `s := Captured` |
| R-Split | `split(money n, a)`, `a ≤ n` | `(money a, money (n − a))` |
| R-Split-Abort | `t = E[split(money n, a)]`, `a > n` | thread `t` is removed and **everything it owns is escalated atomically**: every `hold ι` in `t` gets `s := Escalated`, and `X += μ(t)` |
| R-Merge | `merge(money m, money n)` | `money (m + n)` |
| R-Credit | `credit(w, money n)` | `()`; `W(w) += n` |
| R-Defer | `defer(probe ι){r ⇒ e_c ∣ a ⇒ e_a ∣ Timeout ⇒ e_t}` | `()`; `Q += ⟨ι; e_c; e_a; e_t⟩` |

The pure rules (`R-Let`, `R-LetPair`, `R-Seq`, `R-Add`, and `R-Case-C`, `R-Case-A`, `R-Case-U`
selecting the arm and substituting `rcpt ι`, `abrt ι` or `probe ι`) are standard.

R-Split-Abort is ADR-0021 decision 7 with open point (e). In the implementation, a failed
`split_by` escalates its parent hold together with everything else the flow owns. The
calculus has no `split_by`, and the failing `Money` itself is escalated as part of `μ(t)`.
Holds and money in `Q` belong to deferred reconciliations, not to the stopped flow, and run
as usual.

Linear values captured by a `defer` have already been substituted into `e_c`, `e_a` and
`e_t` by the enclosing `let`s. So they live in `Q`, not in any thread.

### 3.3 Scheduler and runtime rules

| Rule | Condition | Effect |
|---|---|---|
| R-Resolve-C | `⟨ι; e_c; e_a; e_t⟩ ∈ Q`, `F(ι) = C` | remove it; `T += e_c[rcpt ι / r]` |
| R-Resolve-A | `⟨ι; e_c; e_a; e_t⟩ ∈ Q`, `F(ι) = A` | remove it; `T += e_a[abrt ι / a]` |
| R-Timeout | `⟨ι; e_c; e_a; e_t⟩ ∈ Q` | remove it; `T += e_t` |
| R-Expire | `H(ι).s = R` and `own(C, ι) = 0` | `s := Expired`; if `κ = out`: `W(w) += n` |
| R-Settle | `m ≤ free(K)` | `W(K) −= m`; `S += m` (runtime settlement outside flows) |
| R-Done | `() ∈ T` | remove it |

A reconciliation leaves `Q` exactly once, so **exactly one arm runs** (`07-runtime.md` §3).

The polling schedule (`every`, `until`) is abstracted away: at any time the status poll may
reveal the fate (Resolve), or the deadline may pass (Timeout). Every behaviour of the real
scheduler is one of these interleavings.

Here `free(K) = W(K) − owed(K)`, and
`owed(K) = Σ { n_ι : κ_ι = in, F(ι) = C, H(ι).s ∈ {P, Escalated} }`: the committed
collections not yet posted. Escalated ones stay in `K` until a human resolves them, so
settlement never sweeps money a `post` or an escalation still needs.

R-Expire is ADR-0021 decision 4: only holds no thread or deferred block owns can expire.
By invariant 4 below, every `R` or `P` hold is owned in a well-typed configuration, so
R-Expire never fires there. It exists for crash recovery, which is outside the model, and it
can never race with a program that owns the hold.

---

## 4. Invariants

Write `own(C, ι)` for the number of occurrences of `hold ι` in `T ∪ Q`. Arms of a `case` or
`defer`, and the two branches of `case reserve`, are **additive**: a value occurring in all
of them counts once (Lemma 1). Similarly `μ(e)` is the sum of the `money n` values in `e`,
counting additive branches once.

**Configuration typing `⊢ C`.** There is a hold typing `Σ : ι ↦ (σ, κ)` such that:

1. **Threads.** Every thread `t ∈ T` satisfies `·;· ⊢_Σ t : Unit`. Runtime values are typed
   by `Σ`: `hold ι : Hold[ι, Σ(ι)]`, `money n : Money`, `probe ι : Probe[ι]`,
   `rcpt ι : Rcpt[ι]`, `abrt ι : Abrt[ι]`, `ins : Insufficient`.
2. **Deferred blocks.** Every `⟨ι; e_c; e_a; e_t⟩ ∈ Q` has its arms typed as in T-Defer,
   with `r`/`a` linear.
3. **Store agreement.** If `Σ(ι) = (R, κ)` then `H(ι) = (_, _, R, κ)`. If `Σ(ι) = (P, κ)`
   then `H(ι) = (_, _, P, κ)` and `F(ι)` is defined.
4. **Ownership.** If `H(ι).s ∈ {R, P}` then `own(C, ι) = 1`. Otherwise `own(C, ι) = 0`.
   Each of `rcpt ι`, `abrt ι` and `probe ι` occurs **at most once** in `T ∪ Q`, and none of
   them occurs once `H(ι).s` is terminal.
5. **Evidence.** If `rcpt ι` occurs in `C` then `F(ι) = C`. If `abrt ι` occurs then
   `F(ι) = A`. `probe ι` occurs only while `H(ι).s = P`, or as the probe of an entry in `Q`.
6. **Collection account.** `W(K) ≥ owed(K)`, where
   `owed(K) = Σ { n_ι : κ_ι = in, F(ι) = C, H(ι).s ∈ {P, Escalated} }`. The committed
   collections that have not been posted are always covered by `K`.

**Lemma 1 (additive branches).** In a well-typed term, every arm of a `case` or `defer`, and
both branches of `case reserve`, contain the same multiset of linear runtime values, apart
from what each arm binds itself.

*Sketch.* By T-Case, T-Defer and T-Reserve, every branch is checked against the same `Δ₂`
and must consume it exactly. Substitution replaces each variable of `Δ₂` by the same value
in every branch. The binders (`r`, `a`, `p`, `x`, `y`) are bound by the branch itself.

**Lemma 2 (substitution).** If `Γ, x:τ'; Δ ⊢ e : τ` with `copy(τ')`, or `Γ; Δ, x:τ' ⊢ e : τ`,
and `·;Δ' ⊢ v : τ'`, then `Γ; Δ ⊎ Δ' ⊢ e[v/x] : τ`. In the linear case, `x` occurs exactly
once along every path, counting additive branches once.

*Sketch.* Standard, by induction on the typing derivation.

**Lemma 4 (only three rules touch `K`).** The only rules that change `W(K)` are:
- R-Call-C/U on an `in` hold with fate `C`, which adds `n`;
- R-Post-In, which subtracts `n`;
- R-Settle, which subtracts `m ≤ free(K)`.

Each preserves invariant 6.

*Sketch.* `K ∉ 𝒲`, so no `reserve(w, …)`, `void` of an `out` hold, `capture` or
`credit(w, …)` names `K`. R-Void-R/P, R-Esc and R-Expire on an `in` hold leave `W` unchanged.
For the three rules that do touch `K`:
- **R-Call-C/U** adds `n` to both `W(K)` and `owed(K)`.
- **R-Post-In** subtracts `n` from both: `ι` leaves `owed(K)` as `s` becomes `Posted`.
- **R-Settle** subtracts at most `W(K) − owed(K)`.

A voided `in` hold has fate `A` (Agreement), so it was never in `owed(K)`.

**Lemma 3 (copy values carry nothing linear).** If `copy(τ)` and `⊢ v : τ`, then `v` contains
no `money n`, no `hold ι` and no evidence.

*Sketch.* By inspecting the copy types (`Amt`, `Unit`, `Wallet`, `Insufficient`).

---

## 5. Theorems

### 5.1 Preservation

> If `⊢ C` and `C → C'`, then `⊢ C'`.

*Sketch.* Induction on the evaluation context, then case analysis on the rule.

- **R-Reserve-Ok, R-Expect.** Extend `Σ` with `ι ↦ (R, κ)`. `ι` is fresh, so the side
  condition of T-Reserve or T-Expect guarantees that `ι` does not escape. Ownership: exactly
  one occurrence is substituted for `x`.
- **R-Reserve-Err.** Substitutes `ins` (copy); no hold is created.
- **R-Call-\*.** Update `Σ(ι) := (P, κ)`. The `hold ι` keeps its single occurrence. New
  evidence `rcpt ι` or `abrt ι`, or a `probe ι`, is created exactly once, and only when
  `F(ι)` is set to match (invariants 4, 5). For `in` holds committed by the rail, `W(K)` grows
  by `n` together with `I`, and `owed(K)` by the same `n` (Lemma 4).
- **R-Post-Out, R-Post-In, R-Void-P.** Typing gives `Hold[ι, P, κ]` and the matching evidence.
  Invariant 3 gives `s = P`, and invariant 5 gives the required `F(ι)`. Both the hold and the
  evidence are consumed (`own` drops to 0, the evidence disappears), and `s` becomes
  terminal. For R-Post-In, invariant 6 gives `W(K) ≥ n`, and it still holds afterwards
  because `ι` leaves `owed(K)` (Lemma 4).
- **R-Void-R, R-Capture, R-Esc-\*.** Similar. R-Esc-With removes the evidence of the same `ι`.
- **R-Split-Abort.** Removes the thread. Every hold it owned becomes `Escalated` (`own` drops
  to 0), and its evidence and probes disappear with it.
- **R-Defer.** Moves the arms into `Q` unchanged; typing transfers from T-Defer to invariant 2.
- **R-Resolve-\*, R-Timeout.** Remove an entry and type the chosen arm by invariant 2 and
  Lemma 2, instantiating `r`/`a` with the single piece of evidence that invariant 5 justifies.
  Lemma 1 keeps the ownership counts unchanged.
- **R-Expire.** Never applies to a well-typed configuration (invariant 4).
- **R-Settle.** Changes only `W(K)` and `S`, and keeps `W(K) ≥ owed(K)` by its side
  condition (Lemma 4).
- **Pure rules.** Lemma 2.

### 5.2 Progress

> If `⊢ C`, then either `C` is **final** (`Q = ∅` and every thread is `()`), or `C → C'` for
> some `C'`.

Progress is now unconditional: there is no error state.

*Sketch.*

- If `Q ≠ ∅`, R-Timeout applies.
- Otherwise pick a thread `t ≠ ()`. By canonical forms, `t = E[r]` with `r` a redex, and every
  well-typed redex can step:
  - `post(hold ι, rcpt ι)`: typing gives `Σ(ι) = (P, κ)`, so `s = P` (invariant 3), and
    `F(ι) = C` (invariant 5). For `κ = in`, `W(K) ≥ n` (invariant 6). R-Post-Out or R-Post-In
    applies.
  - `void(hold ι, abrt ι)`: likewise, R-Void-P applies.
  - `void(hold ι)`, or `capture(hold ι)` (only `out`): `Σ(ι) = (R, _)` gives `s = R`.
  - `call(hold ι)`: one of R-Call-C/A/U applies.
  - `case reserve(…)`: Ok or Err applies.
  - `split`: R-Split or R-Split-Abort applies.
  - `escalate(…)`: applies by typing and invariants 3–5.
  - Everything else is total.

### 5.3 Conservation

Define the **total** of a configuration over **outbound** holds (an `in` hold sets aside
nothing; its funds are counted in `W(K)` once deposited):

$$
\mathrm{Total}(C) \;=\; \sum_{w} W(w)
\;+\; \sum_{\kappa_\iota = \mathit{out},\ s_\iota \in \{R,P\}} n_\iota
\;+\; \sum_{t \in T} \mu(t) \;+\; \sum_{q \in Q} \mu(q)
\;+\; \sum_{\kappa_\iota = \mathit{out},\ s_\iota = \mathrm{Posted}} n_\iota
\;+\; \sum_{\kappa_\iota = \mathit{out},\ s_\iota = \mathrm{Escalated}} n_\iota
\;+\; X \;+\; S
$$

The terms are, in order:
- **balances**, including the collection account `K`;
- **held**: reserved or pending outbound holds, i.e. funds set aside, possibly at a rail;
- **live `Money`** in program custody, including money captured by pending `defer`s;
- **delivered**: posted outbound holds;
- **escalated**: escalated outbound holds plus escalated `Money` `X`;
- **settled**: swept out of `K` by the runtime, `S`.

> **Theorem (Conservation).** If `⊢ C` and `C → C'`, then `Total(C') − I' = Total(C) − I`.

*Sketch.* Every rule moves an amount between buckets, or adds the same amount to `Total` and
to `I`.

| Rule | Effect on the buckets |
|---|---|
| R-Reserve-Ok | `n` from balance to held |
| R-Reserve-Err, R-Expect | nothing (an `in` hold is not counted) |
| R-Call-C/U, outbound | held to held (state `R` to `P`) |
| R-Call-C/U, inbound committed | `W(K) += n` **and** `I += n`: an external deposit |
| R-Post-Out | held to delivered |
| R-Post-In | `n` from `W(K)` to live money |
| R-Void-R/P, outbound | held to balance |
| R-Void-R/P, inbound | nothing |
| R-Esc-\*, outbound | held to escalated |
| R-Esc-\*, inbound | nothing (any deposit stays in `K`) |
| R-Capture | held to live money |
| R-Split, R-Merge | `n = a + (n − a)`, `m + n` |
| R-Credit | live money to balance |
| R-Split-Abort | the thread's held to escalated (holds); `μ(t)` to `X` |
| R-Defer, R-Resolve, R-Timeout | money moves between `T` and `Q` (equal `μ` by Lemma 1) |
| R-Expire | never fires on well-typed configurations |
| R-Settle | `m` from `W(K)` to settled |
| pure rules | substitution moves linear values exactly once (Lemma 2); copy substitutions duplicate nothing (Lemma 3) |

Linearity is essential. With weakening, a `money n` could be dropped and `μ` would fall. With
contraction, it could be duplicated and `μ` would rise.

Every flow starts with `Total = Σ W₀` and `I = 0`, so in every reachable configuration:

$$
\sum_w W_0(w) + I \;=\; \sum_w W(w) + \text{held} + \text{live money} + \text{delivered} + \text{escalated} + \text{settled}.
$$

This is the conservation obligation of `03-type-system.md` §9 (ADR-0021 decision 6).

### 5.4 Agreement with the rail

Conservation is about **our ledger**. The guarantee users care about ("never debited but not
received", and no double payment) is that the ledger agrees with what the rail actually did.

> **Theorem (Agreement).** In every reachable configuration:
> 1. if `H(ι).s = Posted` then `F(ι) = C`. For an outbound hold, the funds were delivered by
>    the rail. For an inbound hold, the `Money` produced came from a deposit the rail really
>    made;
> 2. if `H(ι).s = Voided` and `F(ι)` is defined, then `F(ι) = A`. A hold is never refunded,
>    and an expectation never cancelled, after its rail committed.

*Sketch.* Posted is only entered by R-Post-Out and R-Post-In, which require `F(ι) = C`.
Voided after a call (so `F` is defined) is only entered by R-Void-P, which requires
`F(ι) = A`. R-Void-R requires `s = R`, so no call has happened. For well-typed programs these
side conditions always hold, by Preservation and invariants 3 and 5.

Holds with an unknown fate end up either settled correctly after reconciliation, or
`Escalated`, with the evidence in the record when the program passed it.

### 5.5 No orphaned holds (G3)

> **Corollary.** If `⊢ C` and `C` is final, then no hold has `s ∈ {R, P}`.

*Sketch.* By invariant 4, a hold in `R` or `P` occurs once in `T ∪ Q`. A final configuration
has `Q = ∅` and threads that are `()`, which contain no holds.

With R-Split-Abort escalating everything a stopped flow owns, and reserve failures handled by
the `Err` branch, **every** execution of a well-typed flow reaches a final configuration
without orphans. There is no "except after a runtime error" any more.

### 5.6 Examples: `p2p` type-checks; the bugs do not

`examples/p2p.nolos` translates to:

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
- In the `Ok` branch, `hold : Hold[ι, R, out]`. After `call`, `hold : Hold[ι, P, out]` is
  in the shared `Δ₂` of the `case`.
- `Committed` consumes `hold` and `r : Rcpt[ι]` with T-Post-Out, and `Aborted` consumes
  `hold` and `a : Abrt[ι]` with T-Void-P.
- In `Unknown`, `defer` captures `hold`. Its `Committed` and `Aborted` arms consume `hold`
  together with their own evidence, and `Timeout` consumes `hold` with T-Esc-Hold. It has no
  evidence to consume.
- The `Err` branch consumes nothing; `Δ₂` is empty there.

The four ADR-0021 negative examples in `docs/12-examples.md` are **rejected**:

1. **F1, refund after the rail committed:** `Committed(r) ⇒ void(hold)`. T-Void-R needs
   `Hold[ι, R, out]`, but `hold : Hold[ι, P, out]`. The other form, T-Void-P, needs an
   `Abrt[ι]`, which only the `Aborted` arms bind. And `r : Rcpt[ι]` is not consumed, which
   violates linearity. In Nolos: N0103 and N0102.
2. **Corpus item 1, timeout treated as failure:** `Unknown(p) ⇒ void(hold)`. This is ill-typed
   for the same reason, and `p : Probe[ι]` is dropped. In Nolos: N0103 and N0102.
3. **Evidence for another hold:** `Committed(r) ⇒ post(h₂, r)` with `r : Rcpt[ι₁]` and
   `h₂ : Hold[ι₂, P, out]`. T-Post-Out requires the two names to be equal. In Nolos: N0107.
4. **Taking money out of the collection account:**
   `Orange_Money::collection.reserve(5000 XAF, …)` would be `reserve(K, 5000)`. That is not
   even a term, because `K ∉ 𝒲`. Were it allowed, it could take money that a committed,
   unposted collection is owed: invariant 6 would fail, and that collection's R-Post-In could
   never step, breaking progress. In Nolos: N0307.

Under the rules of `03-type-system.md` before ADR-0021, the first three were accepted. The
fourth was not ruled out either: nothing stopped a program from holding the collection
account as a `Wallet`.

---

## 6. What carries over to the implementation

| Calculus | `03-type-system.md` |
|---|---|
| no weakening or contraction of `Δ` | linearity check (§4), N0101/N0102; evidence included |
| additive arms and branches with a shared `Δ₂` | join rule `Unmoved ⊔ Moved = MaybeMoved` → N0102 |
| `Hold[ι, σ, κ]` | typestate lattice `Unmoved(state)` (§5) with `Pending`; custody from the adapter |
| hold names `ι` | hold-name unification and elision (§2.2), N0107 |
| T-Call (threaded hold) | rail calls borrow their hold (§4) |
| `case reserve` | `Result<Hold, Insufficient>` and `?` (`01` §4) |
| T-Case / T-Defer arity | exhaustiveness (§6), N0201/N0202/N0204 |
| `K ∉ 𝒲`, Lemma 4, R-Settle bounded by `free(K)` | `CollectionAccount` (`01` §11, N0307); runtime refuses it as a `Wallet` (`07`) |
| `Total − I` and Agreement | soundness obligations (§9) |

---

## 7. Findings in `03-type-system.md` and their resolution

The first version of this calculus found ten issues in the rules of `03-type-system.md`.
"**Unsound**" means a program that the old rules accepted could violate a stated guarantee.
"**Ambiguous**" means the rule admitted more than one reading, or did not determine behaviour
that the guarantees depend on. **ADR-0021 resolves all ten**, and the calculus above is the
resolved version.

| # | Kind | Rule | Finding | Resolution (ADR-0021) |
|---|---|---|---|---|
| F1 | **Unsound** | §5 typestate | No state for "sent to a rail, not settled". `void` was allowed in every non-terminal state, so `Committed(r) => hold.void(why)` passed every check yet refunded money the rail delivered (corpus item 1). §9's conservation check did not catch it, because the ledger still balanced. | Decision 1: `Pending`; post and void from `Pending` need the hold's own evidence; voluntary `void` only from `Reserved`. |
| F2 | **Unsound** | §2.1 types (`Receipt`) | `Receipt` was an unindexed copy type, so `h2.post(r1)` (a receipt from `h1`'s call) was accepted. | Decision 2: `Receipt<ι>`, linear, checked by N0107. |
| F3 | **Unsound** | §6 / §2.1 `Outcome<T>` | An `Outcome` was not tied to the hold that produced it, so an arm could settle a different hold. | Decision 2: `Outcome<T, ι>`, `Abort<ι>`, `Probe<ι>`; plain `Outcome<T>` only for outcomes without a hold (open point b). |
| F4 | Ambiguous | `01` §5, `reserve` | `reserve` returned `Hold<C>` with no failure mode, so the calculus needed an error state. | Decision 3: `Result<Hold, Insufficient>`; `?` on `Result` (open point c). T-Reserve has an `Err` branch. |
| F5 | Ambiguous (broke progress) | `01` §5, automatic expiry | The ledger could expire a hold the program still owned. | Decision 4: only unowned holds expire (R-Expire). |
| F6 | Ambiguous | `01` §5, internal custody | Which balance an inbound hold reserves, and where the money comes from, was undefined. | Decision 5 and open point (d): `Rail::expect` on the collection account `K`; `post` takes `Money` from `K`; inbound `I` in the conservation total. |
| F7 | Ambiguous | `01` §2 "use", `03` §4 | Whether a rail call moves its hold was undefined; as a move, every example failed with N0101. | Decision 1: rail calls borrow (T-Call threads the hold). |
| F8 | Ambiguous | §9 conservation | The formula left out held and live funds, did not define "in-flight", and said nothing about agreement. | Decision 6: `Total − I` invariant (§5.3) plus Agreement (§5.4). |
| F9 | Ambiguous | §9 no-orphan / N0110 | A failed split assertion left holds `Reserved`. | Decision 7 and open point (e): the flow stops and everything it owns is escalated atomically (R-Split-Abort). |
| F10 | Ambiguous | §4 defer capture vs. header | Whether `until = hold.expiry` was read before the capture was unspecified. | Decision 8: header arguments are evaluated first, as `@copy` reads. |

With these resolutions, G2 guarantees its purpose. Every outcome is handled, and each arm
can only settle the hold that was called, in the way the rail decided, or escalate it.
