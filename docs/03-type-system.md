# 03 — Type System and Static Analyses

Semantic analysis runs in this order. Each pass consumes the output of the previous one and
may add diagnostics; later passes run even if earlier ones report errors (on error-tolerant
data) so the user sees as many real problems as possible.

```
AST → (1) name resolution → HIR
    → (2) type inference & checking
    → (3) MIR (control-flow graph per body)
    → (4) linearity check            G1
    → (5) typestate check            G3
    → (6) exhaustiveness check       G2
    → (7) effect & budget analysis   G4
    → (8) idempotency check          G5
```

Passes 4–8 run on the **MIR CFG**, not on the tree, because they are path-sensitive.

## 1. Name resolution

- Scopes: prelude → module items → imports → function params → block-local `let`s.
- The prelude includes `Committed`, `Aborted`, `Unknown` (variants of `Outcome`), `Timeout`
  (in scope only inside reconcile arms) and `assert` (only callable in `@test` functions,
  else N0702). These are names, not keywords (ADR-0015).
- In patterns, a bare identifier starting with an uppercase letter must resolve to a variant;
  otherwise N0001. It never becomes a binding, so a misspelled `Timout` or an out-of-scope
  `Timeout` cannot silently match everything.
- Shadowing allowed for Copy values; shadowing a live linear binding is N0105
  (the old binding would be silently dropped).
- Output: HIR where every path is resolved to a `DefId` or `LocalId`.
- Errors: N0001 unknown name, N0002 duplicate definition, N0003 private item, N0702 `assert`
  outside a test.

## 2. Types

### 2.1 Type grammar (internal)

```
τ ::= Int | Decimal | Bool | String | Duration | Percent | Msisdn | Reason | Insufficient
    | Amount<C,S> | Money<C,S> | Hold<C,ι> | Remainder<C> | Allowance<C> | IdemKey
    | Receipt<ι> | Abort<ι> | Probe<ι> | Probe
    | Outcome<τ,ι> | Outcome<τ> | Result<τ,τ> | [τ] | (τ, …) | Record(DefId, [τ]) | Enum(DefId, [τ])
    | Handle(Wallet|Account|Customer|Merchant|Agent|Device|CollectionAccount) | Fn([τ] → τ, effects)
C ::= currency constant | currency variable
S ::= 0..=6 | scale variable
ι ::= hold name (rigid) | hold-name variable          (ADR-0021; never written by users)
```

`Handle(CollectionAccount)` never unifies with `Wallet` or `Account`, and has no money
operations (N0307, `01-language-spec.md` §11).

`Outcome<τ,ι>` is the result of a rail operation on hold `ι`:
`Committed(Receipt<ι>) | Aborted(Abort<ι>) | Unknown(Probe<ι>)`. The plain `Outcome<τ>` is
`Committed(τ) | Aborted(Reason) | Unknown(Probe)`, for outcomes not tied to a hold.

### 2.2 Inference

- **Bidirectional** type checking: check mode for annotated `let`s, params, returns and
  arguments; synthesis mode elsewhere.
- Local inference only: function and flow signatures are always fully annotated.
- Currency and scale are **type-level constants**, unified like types. A mismatch is N0301
  (currency) or N0302 (scale).
- Numeric literals without a unit default to `Int`/`Decimal`; they are **never** coerced to
  `Amount` (N0303: "a bare number is not money; write `5000 XAF`").
- **Hold names** (ADR-0021) are unified like currencies, but never written. `reserve` (in its
  `Ok` result), `hold_funds`, `Rail::expect` and each `split_by` part introduce a **fresh rigid**
  `ι`. A rail operation on a hold with name `ι` returns `Outcome<T,ι>`. `post` and `void` unify
  the evidence's `ι` with the hold's `ι`; a mismatch is **N0107**.
- **Elision** in signatures, like lifetimes: each elided hold name in a parameter type is a
  separate universally quantified name (`fn pay_one(part: Hold<XAF>)` accepts any hold). In a
  result type it is fresh (existential). A hold name never escapes the scope that introduced
  it.

### 2.3 Kinds

`kind(τ) ∈ { Copy, Linear }`. A record/enum/tuple/list is Linear if any component is Linear.
`Outcome<T>` and `Outcome<T,ι>` are Linear (because of `Probe`). `Receipt<ι>` and `Abort<ι>` are
Linear: rail evidence must be used exactly once, by `post`, `void` or `escalate(hold, e)`
(ADR-0021). `Insufficient` is Copy.

## 3. MIR (control-flow graph)

Each `flow`/`fn` body is lowered into a CFG of basic blocks with explicit places:

```
BasicBlock { stmts: [MirStmt], terminator }
MirStmt ::= place = rvalue | Use(place, Move|Copy|Read) | StorageDead(local)
Terminator ::= Goto | Branch(cond) | Switch(place, arms) | Return | Defer(id) | Call(..)
```

Every linear use is recorded as `Move`. `@copy` field reads are `Read`.

## 4. Linearity check (G1)

Data-flow analysis over the CFG. State per program point: for each linear local,
`{Unmoved, Moved, MaybeMoved}`.

Rules:
- **Use after move** → N0101.
- At `Return` (and at `StorageDead`), every linear local must be `Moved` → else **N0102**
  ("dropped"). The message names the path that drops it.
- At a join, `Unmoved ⊔ Moved = MaybeMoved`; `MaybeMoved` at exit → N0102 with
  "moved on some paths but not others".
- A **rail call borrows** its hold argument: it is a `Read`, not a `Move`, and it advances the
  hold's typestate to `Pending` (§5, ADR-0021). Every other by-value argument is a `Move`.
- Moving a linear value into a `defer` block marks it `Moved` at the defer site (N0104 if
  used later). The `defer` header arguments are evaluated first, as `@copy` reads, so
  `until = hold.expiry` is a `Read` that happens before the capture.
- Linear values in a `for` loop body must be consumed every iteration; moving a value
  declared outside the loop inside it → N0106.

Implementation: standard forward may-analysis, worklist algorithm, bitsets per block.

## 5. Typestate check (G3)

Typestate for `Hold<C,ι>` (and later `Allowance<C>`, `Session`) as a finite automaton
(ADR-0021):

```
δ(Reserved, rail call)         = Pending      (borrow)
δ(Reserved, void(Reason))      = Voided       (voluntary void)
δ(Reserved, capture)           = Captured
δ(Reserved, expire)            = Expired
δ(Pending,  post(Receipt<ι>))  = Posted
δ(Pending,  void(Abort<ι>))    = Voided
δ(Reserved | Pending, escalate)= Escalated
accepting = { Posted, Voided, Captured, Expired, Escalated }
```

The evidence must carry the hold's own name `ι` (N0107). `post` from `Reserved` and a voluntary
`void(Reason)` from `Pending` are N0103: once a hold has been sent to a rail, only the rail's
answer for that hold (or escalation) can settle it.

- State is tracked per hold-local along the CFG (forward analysis, lattice = powerset of
  states).
- Calling a method not defined in the current state → N0103.
- At exit, the state set must be ⊆ accepting → else **N0102** (orphaned hold; `Reserved` or
  `Pending`) with the witness path (sequence of branch arms) in the diagnostic notes.
- Holds produced by `split_by` start in `Reserved`; the parent hold becomes `Split` (terminal,
  internal) once all parts exist.

Linearity and typestate share infrastructure; implement typestate as an extension of the
linearity lattice (`Unmoved(state)`).

## 6. Exhaustiveness (G2)

- Match exhaustiveness uses the usefulness algorithm (Maranget, "Warnings for pattern
  matching") on HIR patterns.
- These rules apply to **resolved** names (prelude `Outcome` variants and reconcile arms),
  not to keywords (ADR-0015).
- Special rules for `Outcome`: `Unknown` must be matched by a pattern that names it
  (`Unknown(p)`), never by `_` → N0202.
- `defer reconcile` must have exactly the arms `Committed`, `Aborted`, `Timeout` → N0204.
- Missing arm → **N0201** with the missing variant listed.

## 7. Effect and budget analysis (G4)

### 7.1 Effects

Each function has an effect row:

```
ε ⊆ { rail(R), ledger, session(S), notify, journal, time, reconcile }
```

- `flow` may have any effects. `fn` effects are inferred and must be a subset of the caller's
  allowed effects.
- Inside `defer reconcile` arms: `session(_)` and new `reserve` are forbidden (N0603).
- Pure `fn`s (no effects) may be called anywhere, including tariffs.

### 7.2 Budgets

- Each rail operation has worst-case latency `lat(op)` from its adapter.
- Ledger ops have a configured latency (default 50 ms, `nolos.toml`).
- For a body, compute `WCET(path) = Σ lat(op)` for every CFG path from entry to exit
  (CFG is acyclic except `for` loops over lists; a loop over a list of static max length `n`
  multiplies its body by `n`; unknown length → N0605 unless the loop body has zero latency
  or is inside `defer`).
- Since the CFG is a DAG after loop bounding, compute the longest path with a topological
  pass (linear time).
- `flow f() within D`: `max WCET > D` → **N0604**.
- `session`: Σ step budgets along each path ≤ session budget → **N0601**; a flow called from
  `step execute within d` must have `WCET ≤ d` → N0604.
- Screen size: each step's rendered text length is bounded using literal lengths plus
  `@max_len` of interpolated values (`Money` renders to a computed max length) → **N0602**.

## 8. Idempotency (G5)

- Each rail call site requires an `IdemKey` argument (N0403 missing).
- Forward analysis of key *usage* per path: the same key value (by provenance: same local and
  same derivation chain) used twice on one path → **N0402**.
- `IdemKey::new()` outside `@test` → N0401.

## 9. Soundness obligations

The property-based soundness suite (`10-testing.md`) must check, for random well-typed
programs run on the simulator:

- **Conservation** (ADR-0021, `formal/lambda-nolos.md` §5.3): at every point,
  Σ balances (wallets and collection accounts) + Σ held (`Reserved` and `Pending` holds)
  + Σ live `Money` (including money captured by pending `defer`s) + Σ delivered (posted
  outbound) + Σ escalated
  = Σ initial balances + Σ inbound (funds the rails deposited for internal-custody
  operations).
- **Agreement with the rail** (§5.4): every posted hold's rail committed it, and every hold
  voided after a rail call was aborted by its rail. Unknown fates end `Escalated`.
- **No orphan:** when a flow and its defers have finished, no hold is `Reserved` or
  `Pending`. This includes flows stopped by a failed runtime assertion, because the runtime
  escalates everything the flow owns (ADR-0021).
- **Totality:** the runtime never encounters an unhandled outcome variant.

A violation found by the suite is a P0 bug.

## 10. Formal core (M2)

`docs/formal/lambda-nolos.md` defines **λ-Nolos**, a small calculus with linear money,
`Outcome`, `Hold` typestate and `defer`, with typing rules, small-step semantics, and proof
sketches of progress, preservation, conservation and agreement with the rail. Its §7 lists
rules in this document that the calculus shows to be unsound (F1–F3: no `Pending` state, and
receipts and outcomes not tied to their hold) or ambiguous (F4–F10). **ADR-0021 resolves all
ten**; §2, §4, §5 and §9 above include its rules (hold names, `Pending`, linear evidence,
borrowing rail calls). Mechanisation in Lean 4 is optional.
