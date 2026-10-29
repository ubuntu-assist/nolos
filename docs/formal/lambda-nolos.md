# λ-Nolos — the formal core

This document defines **λ-Nolos**, a minimal calculus for the part of Nolos that the core
guarantees depend on:

- `Amount` (copy) and `Money` (linear);
- `Hold` (linear, with typestate);
- `Outcome` with `Committed`, `Aborted` and `Unknown`;
- `defer reconcile`.

It gives the syntax, the typing rules, a small-step semantics, and proof sketches of
**progress**, **preservation** and **conservation**. Section 7 lists the rules in
`docs/03-type-system.md` that the calculus shows to be **unsound** or **ambiguous**.

It was written for milestone M2 (`docs/11-roadmap.md`) and is referenced from
`docs/03-type-system.md` §10. It has not been mechanised; a Lean 4 version is optional future
work.

**Scope.** Left out on purpose, because each is orthogonal to the guarantees studied here:
- currencies and scales (index `Amt` and `Money` by `C, S`; the rules are unchanged);
- idempotency keys (G5) and time budgets (G4);
- sessions, tariffs and FX conversion;
- functions and loops;
- internal-custody rail debits (see finding F6);
- hold expiry (see finding F5).

There is one currency, and amounts are natural numbers of minor units, so no floats appear
anywhere.

---

## 1. Syntax

### 1.1 Types

```
σ ::= R | P                                  hold typestates: Reserved, Pending
τ ::= Amt | Unit | Wallet                    copy
    | Rcpt[ι] | Abrt[ι]                      copy evidence about hold ι
    | Money | Hold[ι, σ] | Probe[ι]          linear
    | Outcome[ι] | τ ⊗ τ                     linear
```

- `ι` ranges over **hold names**. Statically, a name is introduced fresh when a hold is
  reserved. At runtime it is the hold's identity in the ledger.
- `Rcpt[ι]` is evidence that the rail **committed** the transfer of hold `ι`. `Abrt[ι]` is
  evidence that it **aborted** it. Both are copy, but they are indexed: they say something
  about one hold only.
- `Hold[ι, P]` (**Pending**) is a hold that has been sent to a rail and is not yet settled.
  §5 of `03-type-system.md` has no such state (finding F1).
- The terminal states (Posted, Voided, Escalated, Captured) have no type. A hold in a
  terminal state has been consumed and no longer exists as a value, so the typestate is
  carried by linearity.

`copy(τ)` holds for `Amt`, `Unit`, `Wallet`, `Rcpt[ι]` and `Abrt[ι]`. Every other type is
linear. A copy type never contains `Money`. This matters for conservation (Lemma 3).

### 1.2 Expressions

```
e ::= x | n | () | w                         variables, amounts (n ∈ ℕ), unit, wallets
    | e + e                                  amount arithmetic
    | (e, e) | let (x, y) = e in e           linear pairs
    | let x = e in e | e ; e
    | let x = reserve(w, e) in e             reserve: binds a fresh hold name
    | call(e)                                rail call (outbound transfer of a hold)
    | post(e, e) | void(e) | void(e, e)      settle a hold
    | escalate(e) | capture(e)
    | split(e, e) | merge(e, e) | credit(w, e)
    | case e of { Committed(r) ⇒ e | Aborted(a) ⇒ e | Unknown(p) ⇒ e }
    | defer(e) { Committed(r) ⇒ e | Aborted(a) ⇒ e | Timeout ⇒ e }
```

Runtime values (they never appear in source programs):

```
v ::= n | () | w | (v, v) | money n | hold ι | probe ι | rcpt ι | abrt ι
    | Committed(rcpt ι) | Aborted(abrt ι) | Unknown(probe ι)
```

### 1.3 How surface Nolos maps to λ-Nolos

| Nolos | λ-Nolos |
|---|---|
| `let hold = from.reserve(amt, expires = D)` | `let hold = reserve(from, amt) in …` (expiry left out) |
| `match R::transfer(hold, to, key) { … }` | `let (hold, o) = call(hold) in case o of { … }` |
| `hold.post(r)` (outbound) | `post(hold, r)` |
| `hold.void(why)` in an `Aborted(why)` arm | `void(hold, why)` |
| `hold.void(reason)` before any rail call | `void(hold)` |
| `hold.capture()` | `capture(hold)` |
| `escalate(hold)`, `escalate_probe(p)` | `escalate(hold)`, `escalate(p)` |
| `defer reconcile(p, every = …, until = …) { … }` | `defer(p) { … }` (the schedule becomes nondeterminism, §3.3) |
| `split(m, [a])` | `split(m, a)`, giving the part and the remainder |
| `account.credit(m)` | `credit(account, m)` |

In surface Nolos the rail call **borrows** the hold, and the arms use `hold` afterwards. The
calculus makes the borrow explicit by threading the hold through `call` (finding F7).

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
dropped or duplicated.

### 2.2 Holds and typestate

$$
\frac{\Gamma;\Delta_1 \vdash e_a : \mathsf{Amt} \quad \Gamma;\Delta_2, x{:}\mathsf{Hold}[\iota, R] \vdash e : \tau \quad \iota \notin \mathrm{names}(\Gamma, \Delta_2, \tau)}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{let}\ x = \mathsf{reserve}(w, e_a)\ \mathsf{in}\ e : \tau}\;\text{(T-Reserve)}
$$

$$
\frac{\Gamma;\Delta \vdash e : \mathsf{Hold}[\iota, R]}
     {\Gamma;\Delta \vdash \mathsf{call}(e) : \mathsf{Hold}[\iota, P] \otimes \mathsf{Outcome}[\iota]}\;\text{(T-Call)}
$$

$$
\frac{\Gamma;\Delta_1 \vdash e_1 : \mathsf{Hold}[\iota, P] \quad \Gamma;\Delta_2 \vdash e_2 : \mathsf{Rcpt}[\iota]}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{post}(e_1, e_2) : \mathsf{Unit}}\;\text{(T-Post)}
\qquad
\frac{\Gamma;\Delta_1 \vdash e_1 : \mathsf{Hold}[\iota, P] \quad \Gamma;\Delta_2 \vdash e_2 : \mathsf{Abrt}[\iota]}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{void}(e_1, e_2) : \mathsf{Unit}}\;\text{(T-Void-P)}
$$

$$
\frac{\Gamma;\Delta \vdash e : \mathsf{Hold}[\iota, R]}
     {\Gamma;\Delta \vdash \mathsf{void}(e) : \mathsf{Unit}}\;\text{(T-Void-R)}
\qquad
\frac{\Gamma;\Delta \vdash e : \mathsf{Hold}[\iota, R]}
     {\Gamma;\Delta \vdash \mathsf{capture}(e) : \mathsf{Money}}\;\text{(T-Capture)}
$$

$$
\frac{\Gamma;\Delta \vdash e : \mathsf{Hold}[\iota, \sigma]}
     {\Gamma;\Delta \vdash \mathsf{escalate}(e) : \mathsf{Unit}}\;\text{(T-Esc-Hold)}
\qquad
\frac{\Gamma;\Delta \vdash e : \mathsf{Probe}[\iota]}
     {\Gamma;\Delta \vdash \mathsf{escalate}(e) : \mathsf{Unit}}\;\text{(T-Esc-Probe)}
$$

These rules encode the typestate automaton:

```
Reserved --call-------------> Pending
Reserved --void-------------> Voided      (no rail involved)
Reserved --capture----------> Captured    (funds become Money)
Pending  --post(Rcpt[ι])----> Posted
Pending  --void(Abrt[ι])----> Voided
Reserved, Pending --escalate-> Escalated
```

Once a hold has been sent to a rail, it can be posted only with that rail's receipt **for this
hold**, and voided only with that rail's abort **for this hold**.

### 2.3 Money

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

### 2.4 Outcomes and deferred reconciliation

$$
\frac{\begin{array}{c}\Gamma;\Delta_1 \vdash e : \mathsf{Outcome}[\iota] \\
      \Gamma, r{:}\mathsf{Rcpt}[\iota];\Delta_2 \vdash e_c : \tau \quad
      \Gamma, a{:}\mathsf{Abrt}[\iota];\Delta_2 \vdash e_a : \tau \quad
      \Gamma;\Delta_2, p{:}\mathsf{Probe}[\iota] \vdash e_u : \tau\end{array}}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{case}\ e\ \mathsf{of}\ \{\mathsf{Committed}(r) \Rightarrow e_c \mid \mathsf{Aborted}(a) \Rightarrow e_a \mid \mathsf{Unknown}(p) \Rightarrow e_u\} : \tau}\;\text{(T-Case)}
$$

$$
\frac{\begin{array}{c}\Gamma;\Delta_1 \vdash e : \mathsf{Probe}[\iota] \\
      \Gamma, r{:}\mathsf{Rcpt}[\iota];\Delta_2 \vdash e_c : \mathsf{Unit} \quad
      \Gamma, a{:}\mathsf{Abrt}[\iota];\Delta_2 \vdash e_a : \mathsf{Unit} \quad
      \Gamma;\Delta_2 \vdash e_t : \mathsf{Unit}\end{array}}
     {\Gamma;\Delta_1 \uplus \Delta_2 \vdash \mathsf{defer}(e)\ \{\mathsf{Committed}(r) \Rightarrow e_c \mid \mathsf{Aborted}(a) \Rightarrow e_a \mid \mathsf{Timeout} \Rightarrow e_t\} : \mathsf{Unit}}\;\text{(T-Defer)}
$$

- **G2 (outcome totality) is syntactic.** `case` has exactly the three arms, and `Unknown`
  binds a linear `Probe[ι]`, which must be consumed by `defer` or `escalate`. There is no
  wildcard (N0202) and no way to drop the probe.
- **The branches are additive.** Each arm is checked against the *same* `Δ₂` and must consume
  all of it.
- **Capture by `defer`.** In T-Defer, `Δ₂` is exactly the set of linear values the reconcile
  block captures (it "moves into" the block, N0104). Every arm, including `Timeout`, must
  consume all of them (N0204, N0102).

---

## 3. Small-step semantics

### 3.1 Configurations

A configuration is `C = ⟨W ; H ; F ; Q ; T⟩`, or the error state `err`:

| Part | Meaning |
|---|---|
| `W : Wallet → ℕ` | wallet balances |
| `H : ι ↦ (w, n, s)` | the hold ledger: source wallet, amount, state `s ∈ {R, P, Posted, Voided, Escalated, Captured}` |
| `F : ι ↦ f`, `f ∈ {C, A}` | the rail's **true** fate for each called hold, fixed at call time and hidden from the program unless reported |
| `Q` | multiset of deferred reconciliations `⟨ι; e_c; e_a; e_t⟩` (the outbox, `07-runtime.md` §3) |
| `T` | multiset of threads (closed terms) |

A flow starts as `⟨W₀ ; ∅ ; ∅ ; ∅ ; {e}⟩` with `⊢ e : Unit`.

### 3.2 Thread rules

Evaluation contexts are left to right:
`E ::= [] | E + e | v + E | (E, e) | (v, E) | let x = E in e | let (x,y) = E in e | E ; e |
op(v…, E, e…) | case E of {…} | defer(E){…}`.

The rules below rewrite one thread `E[r] ↦ E[r']` and update `W, H, F, Q`. Unchanged
components are omitted, and `H(ι) = (w, n, s)`.

| Rule | Redex and side condition | Result and state change |
|---|---|---|
| R-Reserve | `let x = reserve(w, n) in e`, `W(w) ≥ n`, `ι` fresh | `e[hold ι/x]`; `W(w) −= n`; `H(ι) := (w, n, R)` |
| R-Reserve-Fail | `reserve(w, n)`, `W(w) < n` | `err` (finding F4) |
| R-Call-C | `call(hold ι)`, `s = R` | `(hold ι, Committed(rcpt ι))`; `s := P`; `F(ι) := C` |
| R-Call-A | `call(hold ι)`, `s = R` | `(hold ι, Aborted(abrt ι))`; `s := P`; `F(ι) := A` |
| R-Call-U | `call(hold ι)`, `s = R`, any `f ∈ {C, A}` | `(hold ι, Unknown(probe ι))`; `s := P`; `F(ι) := f` |
| R-Post | `post(hold ι, rcpt ι)`, `s = P`, `F(ι) = C` | `()`; `s := Posted` |
| R-Void-R | `void(hold ι)`, `s = R` | `()`; `W(w) += n`; `s := Voided` |
| R-Void-P | `void(hold ι, abrt ι)`, `s = P`, `F(ι) = A` | `()`; `W(w) += n`; `s := Voided` |
| R-Esc-Hold | `escalate(hold ι)`, `s ∈ {R, P}` | `()`; `s := Escalated` |
| R-Esc-Probe | `escalate(probe ι)` | `()` (recorded for humans; no money moves) |
| R-Capture | `capture(hold ι)`, `s = R` | `money n`; `s := Captured` |
| R-Split | `split(money n, a)`, `a ≤ n` | `(money a, money (n − a))` |
| R-Split-Fail | `split(money n, a)`, `a > n` | `err` (the N0110 runtime assertion) |
| R-Merge | `merge(money m, money n)` | `money (m + n)` |
| R-Credit | `credit(w, money n)` | `()`; `W(w) += n` |
| R-Defer | `defer(probe ι){r ⇒ e_c ∣ a ⇒ e_a ∣ Timeout ⇒ e_t}` | `()`; `Q += ⟨ι; e_c; e_a; e_t⟩` |

The pure rules (`R-Let`, `R-LetPair`, `R-Seq`, `R-Add`, and `R-Case-C`, `R-Case-A`, `R-Case-U`
selecting the arm and substituting `rcpt ι`, `abrt ι` or `probe ι`) are standard.

Linear values captured by a `defer` have already been substituted into `e_c`, `e_a` and
`e_t` by the enclosing `let`s. So they live in `Q`, not in any thread.

### 3.3 Scheduler rules

| Rule | Condition | Effect |
|---|---|---|
| R-Resolve-C | `⟨ι; e_c; e_a; e_t⟩ ∈ Q`, `F(ι) = C` | remove it; `T += e_c[rcpt ι / r]` |
| R-Resolve-A | `⟨ι; e_c; e_a; e_t⟩ ∈ Q`, `F(ι) = A` | remove it; `T += e_a[abrt ι / a]` |
| R-Timeout | `⟨ι; e_c; e_a; e_t⟩ ∈ Q` | remove it; `T += e_t` |
| R-Done | `() ∈ T` | remove it |

A reconciliation leaves `Q` exactly once, so **exactly one arm runs** (`07-runtime.md` §3).

The polling schedule (`every`, `until`) is abstracted away: at any time the status poll may
reveal the fate (Resolve), or the deadline may pass (Timeout). Every behaviour of the real
scheduler is one of these interleavings, so the theorems below cover it.

---

## 4. Invariants

Write `own(C, ι)` for the number of occurrences of `hold ι` in `T ∪ Q`. Arms of a `case` or
`defer` are **additive**: a value occurring in all arms counts once (Lemma 1).

**Configuration typing `⊢ C`.** There is a hold typing `Σ : ι ↦ σ` such that:

1. **Threads.** Every thread `t ∈ T` satisfies `·;· ⊢_Σ t : Unit`. Runtime values are typed
   by `Σ`: `hold ι : Hold[ι, Σ(ι)]`, `money n : Money`, `probe ι : Probe[ι]`,
   `rcpt ι : Rcpt[ι]`, `abrt ι : Abrt[ι]`.
2. **Deferred blocks.** Every `⟨ι; e_c; e_a; e_t⟩ ∈ Q` has its arms typed as in T-Defer,
   with empty contexts plus `r`/`a`.
3. **Store agreement.** If `Σ(ι) = R` then `H(ι).s = R`. If `Σ(ι) = P` then `H(ι).s = P`
   and `F(ι)` is defined.
4. **Ownership.** If `H(ι).s ∈ {R, P}` then `own(C, ι) = 1`. Otherwise `own(C, ι) = 0`.
5. **Evidence.** If `rcpt ι` occurs in `C` then `F(ι) = C`. If `abrt ι` occurs then
   `F(ι) = A`. If `probe ι` occurs, at most once, then `H(ι).s ∈ {P, Escalated}`, or it is
   the probe of an entry already in `Q`.

**Lemma 1 (additive branches).** In a well-typed term, every arm of a `case` or `defer`
contains the same multiset of linear runtime values.

*Sketch.* By T-Case and T-Defer, every arm is checked against the same `Δ₂` and must consume
it exactly. Substitution replaces each variable of `Δ₂` by the same value in every arm. The
arm binders (`r`, `a`, `p`) are bound by the arm itself.

**Lemma 2 (substitution).** If `Γ, x:τ'; Δ ⊢ e : τ` with `copy(τ')`, or `Γ; Δ, x:τ' ⊢ e : τ`,
and `·;Δ' ⊢ v : τ'`, then `Γ; Δ ⊎ Δ' ⊢ e[v/x] : τ`. In the linear case, `x` occurs exactly
once along every path, counting additive arms once.

*Sketch.* Standard, by induction on the typing derivation.

**Lemma 3 (copy values carry no money).** If `copy(τ)` and `⊢ v : τ`, then `v` contains no
`money n` and no `hold ι`.

*Sketch.* By inspecting the copy types.

---

## 5. Theorems

### 5.1 Preservation

> If `⊢ C` and `C → C'` with `C' ≠ err`, then `⊢ C'`.

*Sketch.* Induction on the evaluation context, then case analysis on the rule.

- **R-Reserve.** Extends `Σ` with `ι ↦ R`. `ι` is fresh, so the side condition of T-Reserve
  guarantees `ι` does not escape. Ownership: one occurrence is substituted for `x`.
- **R-Call-\*.** Updates `Σ(ι) := P`. The `hold ι` keeps its single occurrence. New evidence
  `rcpt ι` or `abrt ι` is created only when `F(ι)` is set to match, so invariant 5 holds.
  `probe ι` is created once.
- **R-Post, R-Void-P.** Typing gives `Hold[ι, P]` and the matching evidence. Invariant 3 gives
  `s = P`, and invariant 5 gives the required `F(ι)`. The hold is consumed: `own` drops to 0
  and `s` becomes terminal.
- **R-Void-R, R-Capture, R-Esc-Hold.** Similar.
- **R-Defer.** Moves the arms into `Q` unchanged; typing transfers from T-Defer to invariant 2.
- **R-Resolve-\*, R-Timeout.** Remove an entry and type the chosen arm by invariant 2 and
  Lemma 2, instantiating `r`/`a` with evidence that invariant 5 justifies. Lemma 1 keeps
  ownership counts unchanged.
- **Pure rules.** Lemma 2.

### 5.2 Progress

> If `⊢ C`, then either `C` is **final** (`Q = ∅` and every thread is `()`), or `C → C'` for
> some `C'` (possibly `err`).

*Sketch.*

- If `Q ≠ ∅`, R-Timeout applies.
- Otherwise pick a thread `t ≠ ()`. By canonical forms, `t = E[r]` with `r` a redex, and every
  well-typed redex can step:
  - `post(hold ι, rcpt ι)`: typing gives `Σ(ι) = P`, so `s = P` (invariant 3), and
    `F(ι) = C` (invariant 5). R-Post applies.
  - `void(hold ι, abrt ι)`: likewise, R-Void-P applies.
  - `void(hold ι)` or `capture(hold ι)`: `Σ(ι) = R` gives `s = R`.
  - `call(hold ι)`: one of R-Call-C/A/U applies.
  - `reserve` and `split`: step either normally or to `err`.
  - Everything else is total.

Without the `Pending` state and the indexed evidence, `post` could meet a hold whose rail
aborted, and `void` a hold whose rail committed. The calculus would then either get stuck or
create money (findings F1–F3).

### 5.3 Conservation

Define the **total** of a configuration as

$$
\mathrm{Total}(C) \;=\; \sum_{w} W(w)
\;+\; \sum_{s_\iota \in \{R,P\}} n_\iota
\;+\; \sum_{t \in T} \mu(t) \;+\; \sum_{q \in Q} \mu(q)
\;+\; \sum_{s_\iota = \mathrm{Posted}} n_\iota
\;+\; \sum_{s_\iota = \mathrm{Escalated}} n_\iota
$$

- `μ(e)` is the sum of the `money n` values in `e`, counting the arms of a `case` or `defer`
  once (well-defined by Lemma 1).
- The terms are, in order: **balances**; **reserved and pending holds** (funds set aside,
  possibly at a rail); **live `Money` in program custody**, including money captured by
  pending `defer`s; **delivered** (posted outbound); **escalated**.

> **Theorem (Conservation).** If `⊢ C` and `C → C'` with `C' ≠ err`, then
> `Total(C') = Total(C)`.

*Sketch.* Every rule moves an amount between buckets without changing the sum.

| Rule | Moves |
|---|---|
| R-Reserve | `n` from balance to reserved |
| R-Call | reserved to pending (same bucket) |
| R-Post | pending to delivered |
| R-Void-R/P | held to balance |
| R-Esc-Hold | held to escalated |
| R-Capture | held to live money |
| R-Split | `n = a + (n − a)` |
| R-Merge | `m + n` |
| R-Credit | live money to balance |
| R-Defer, R-Resolve, R-Timeout | money moves between `T` and `Q` (equal `μ` by Lemma 1) |
| pure rules | substitution moves linear values exactly once (Lemma 2); copy substitutions duplicate nothing (Lemma 3) |

Linearity is essential. With weakening, a `money n` could be dropped and `μ` would fall. With
contraction, it could be duplicated and `μ` would rise. `err` steps change nothing, but they
stop the flow.

Every flow starts with `Total = Σ W₀` (no holds, no money, nothing delivered), so in every
reachable configuration:

$$
\sum_w W_0(w) \;=\; \sum_w W(w) + \text{held} + \text{live money} + \text{delivered} + \text{escalated}.
$$

This is the precise form of the obligation in `03-type-system.md` §9 (finding F8).

### 5.4 Agreement with the rail

Conservation is about **our ledger**. The guarantee users care about ("never debited but not
received", and no double payment) is that the ledger agrees with what the rail actually did.

> **Theorem (Agreement).** In every reachable configuration:
> 1. if `H(ι).s = Posted` then `F(ι) = C`;
> 2. if `H(ι).s = Voided` and `F(ι)` is defined, then `F(ι) = A`.

*Sketch.* Posted is only entered by R-Post, which requires `F(ι) = C`. Voided after a call
(so `F` is defined) is only entered by R-Void-P, which requires `F(ι) = A`. R-Void-R requires
`s = R`, so no call has happened. The side conditions are always met for well-typed programs
by Preservation and invariant 5.

Holds with an unknown fate end up either settled correctly after reconciliation, or
`Escalated`. Escalated is the only state where agreement is delegated to humans, and its
amount stays visible in `Total`.

### 5.5 No orphaned holds (G3)

> **Corollary.** If `⊢ C` and `C` is final, then no hold has `s ∈ {R, P}`.

*Sketch.* By invariant 4, a hold in `R` or `P` occurs once in `T ∪ Q`. A final configuration
has `Q = ∅` and threads that are `()`, which contain no holds.

This holds only for executions that **do not reach `err`**. If a flow stops at `err`
(insufficient funds, failed split assertion), live holds may remain (findings F4, F9).

### 5.6 Example: `p2p` and the classic bug

`examples/p2p.nolos` translates to:

```
let hold = reserve(from, amt) in
let (hold, o) = call(hold) in
case o of {
  Committed(r) ⇒ post(hold, r)
| Aborted(a)   ⇒ void(hold, a)
| Unknown(p)   ⇒ defer(p) { Committed(r) ⇒ post(hold, r)
                          | Aborted(a)   ⇒ void(hold, a)
                          | Timeout      ⇒ escalate(hold) } }
```

It is well-typed:
- `hold : Hold[ι, P]` is in the shared `Δ₂` of the `case`;
- each arm consumes it;
- in the `Unknown` arm, `defer` captures it, and its three arms consume it, each with
  evidence for the same `ι`.

Corpus item 1, "timeout treated as failure, so the customer is refunded while the MNO
committed", is the arm `Committed(r) ⇒ void(hold)` or `Unknown(p) ⇒ void(hold)`. **It is
ill-typed in λ-Nolos**:
- `void(hold)` needs `Hold[ι, R]`, but `hold : Hold[ι, P]`;
- `void(hold, a)` needs `a : Abrt[ι]`, which only the `Aborted` arms provide.

Under the rules of `03-type-system.md` as written, the same program **is accepted** (F1).

---

## 6. What carries over to the implementation

| Calculus | `03-type-system.md` |
|---|---|
| no weakening or contraction of `Δ` | linearity check (§4), N0101/N0102 |
| additive arms with a shared `Δ₂` | join rule `Unmoved ⊔ Moved = MaybeMoved` → N0102 |
| `Hold[ι, σ]` | typestate lattice `Unmoved(state)` (§5), plus the missing `Pending` state (F1) |
| `Rcpt[ι]` / `Abrt[ι]` | not present; receipts and reasons are unindexed copy values (F2, F3) |
| T-Case / T-Defer arity | exhaustiveness (§6), N0201/N0202/N0204 |
| `Total` and Agreement | soundness obligations (§9), restated (F8) |

---

## 7. Findings: rules in `03-type-system.md` that are unsound or ambiguous

"**Unsound**" means a program that the rules as written accept can violate a stated
guarantee. "**Ambiguous**" means the rule admits more than one reading, or does not determine
behaviour that the guarantees depend on. Each needs an ADR before the spec changes.

| # | Kind | Rule | Finding | Suggested fix |
|---|---|---|---|---|
| F1 | **Unsound** | §5 typestate | The automaton has no state for "sent to a rail, not settled". `void` is allowed in every non-terminal state, so `Committed(r) => hold.void(why)` and `Unknown(p) => hold.void(...)` pass every check, yet refund money the rail delivered: corpus item 1, the main incident G2 exists for. Conservation (§9) still holds for the ledger, which is why §9 does not catch it (F8). | Add `Pending`: a rail call moves `Reserved → Pending`; in `Pending`, `void` needs abort evidence, `post` needs a receipt, `escalate` is always allowed. |
| F2 | **Unsound** | §2.1 types (`Receipt`) | `Receipt` is an unindexed copy type, so `h2.post(r1)` (a receipt from `h1`'s call) is accepted. That posts a hold whose transfer never happened. | Index receipts by the hold (`Receipt[ι]`), checked as "receipt from a call on this hold" by provenance analysis in MIR. |
| F3 | **Unsound** | §6 exhaustiveness / §2.1 `Outcome<T>` | An `Outcome` is not tied to the hold that produced it, so an arm may settle a different hold than the one called. | Same as F2: outcome and evidence carry the hold's identity. |
| F4 | Ambiguous | `01` §5, `reserve` | `reserve` returns `Hold<C>` with no failure mode, but balances can be insufficient. The calculus needs `err`, so progress and no-orphan hold only up to runtime errors. | Make `reserve` return `Outcome<Hold>` or `Result<Hold, Reason>`, or define a failed reserve as aborting the flow before any effect. |
| F5 | Ambiguous (breaks progress) | `01` §5, automatic expiry | "Expired … also automatic at runtime" lets the ledger change a hold the program still owns as a linear value. A later `post`/`void` would then be stuck. `defer … until = hold.expiry` makes the race routine. | Either expiry is never automatic while a hold is owned (the runtime escalates instead), or `post`/`void` return an outcome that includes "expired". |
| F6 | Ambiguous | `01` §5, internal custody | `custody = internal` debits (`post` yields `Money`) mix a hold in our ledger with funds pulled from an external wallet. Which balance the hold reserves, and where the extra money comes from, is undefined, so conservation cannot be stated for them. Left out of the calculus. | Specify inbound debits as their own operation that creates `Money` from an external source, counted as "inbound" in the conservation total. |
| F7 | Ambiguous | `01` §2 "use" of linear values, applied by `03` §4 | Passing a value to a function or method "that takes it by value" counts as a move. No rule says whether a rail call takes the hold by value, and every example passes `hold` to a rail call and uses it afterwards. If rail calls take it by value, all examples fail with N0101. | Define rail calls as **borrowing** the hold (threaded as in T-Call) and state it in §4. |
| F8 | Ambiguous | §9 conservation | "Σ before = Σ after + in-flight + escalated" leaves out reserved holds, live `Money` and delivered (posted) funds, and "in-flight at rails" is undefined. Read literally, it fails after any successful outbound payment. And it says nothing about agreement with the rail (F1). | Replace it with `Total` (§5.3) plus Agreement (§5.4), and check both in the soundness suite. |
| F9 | Ambiguous | §9 no-orphan / N0110 | A runtime assertion inserted for a split (N0110) can fail in the middle of a flow, leaving holds `Reserved`. "After all defers complete, no hold remains `Reserved`" is then false. | Define what a failed assertion does (escalate every live hold of the flow), or make unprovable splits an error rather than a warning. |
| F10 | Ambiguous | §4 defer capture vs. header arguments | `defer reconcile(p, until = hold.expiry) { … hold … }` reads `hold` in the header and moves it into the block. §4 does not say whether the header is evaluated before the capture. The calculus needs it to be. | State that header arguments are evaluated (as `@copy` reads) before capture. |

F1–F3 show that **G2 as currently checked does not guarantee its own purpose.** Handling all
three outcome variants does not stop an arm from doing the wrong thing with the hold. The
calculus's `Pending` state and indexed evidence close that gap, with a static check of the
same cost as the existing typestate pass.
