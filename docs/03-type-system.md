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

- Scopes, innermost first (ADR-0026): block-local `let`s; `match`, `defer` and `for`
  bindings and lambda parameters; function params; imports; module items (house accounts
  included); the prelude (`01` §2.1). Currency codes come last, and since they can never be
  bound (N0005), nothing hides them.
- Two namespaces: types and values. A value path's head is looked up among values first,
  then types (`IdemKey::new`); a single name in value position is never a type.
- The prelude includes `Committed`, `Aborted`, `Unknown` (variants of `Outcome`), `Timeout`
  (in scope only inside reconcile arms) and `assert` (only callable in `@test` functions,
  else N0702). These are names, not keywords (ADR-0015). The test prelude exists only in
  `@test` fns.
- Modules, imports, visibility (`fn` is module-private, N0003) and house accounts follow
  `01` §1.
- In patterns, a bare identifier starting with an uppercase letter must resolve to a variant;
  otherwise N0001. It never becomes a binding, so a misspelled `Timout` or an out-of-scope
  `Timeout` cannot silently match everything.
- Shadowing allowed for Copy values; shadowing a live linear binding is N0105
  (the old binding would be silently dropped). The resolver cannot know kinds or liveness,
  so it records every shadowing in the HIR (`Local::shadows`), and the linearity check
  (§4) reports N0105 when the hidden binding is linear and `Unmoved` or `MaybeMoved`
  (ADR-0026).
- Output: HIR (`nolos-hir`) where every path head is resolved to a `DefId`, a `LocalId`, a
  prelude name, a currency, a rounding mode, a module or an adapter. Unresolvable names
  become `Res::Err` after one diagnostic.
- Errors: N0001 unknown name, N0002 duplicate definition, N0003 private item, N0005 a currency
  code bound as a name (currencies cannot be shadowed), N0702 `assert` outside a test. Session step bodies are resolved like flow bodies, in the scope of `01` §9 (ADR-0052).

## 2. Types

### 2.1 Type grammar (internal)

```
τ ::= Int | Decimal | Bool | String | Duration | Percent | Msisdn | Reason | Insufficient
    | Currency | MerchantCode | Pin                     (ADR-0026)
    | Instant | Account<C>                             (ADR-0027)
    | Amount<C,S> | Money<C,S> | Hold<C,ι> | Collection<R,C,ι> | Remainder<C> | Allowance<C>
    | IdemKey | Quote<C,C> | ∃ι.τ                                  (∃ only as list elements, ADR-0022)
    | Receipt<ι> | Abort<ι> | Probe<ι> | Probe<τ>             (Probe<τ>: ADR-0031)
    | Outcome<ι> | Outcome<τ> | Result<τ,τ> | Option<τ> | [τ] | (τ, …) | ()
    | Record(DefId, [τ]) | Enum(DefId, [τ])
    | Handle(Wallet|Customer|Merchant|Agent|Device|Sender|CollectionAccount)
    | Fn([τ] → τ, effects)
    | Param(i) | α | Error                            (internal: generic parameter, inference
                                                       variable, error type, `04` §3)
C ::= currency constant | currency variable
S ::= 0..=6 | scale variable
R ::= rail binding                                    (ADR-0023)
ι ::= hold name (rigid) | hold-name variable          (ADR-0021; never written by users)
```

Implemented in `nolos-types` (`Ty`, interned in a `TyCtxt`). `Account<C>` carries its currency,
so `credit` checks it (N0301). `Wallet` is multi-currency (ADR-0027). The type checker
(`nolos-typeck`) uses the standard signatures of `01` §3.6. Currency and scale are
type-level constants, so `Amount<XAF, 0>`, `Amount<XAF, 2>` and `Amount<USD, 2>` are three
types. `Param(i)` is the `i`-th generic parameter of a record or enum definition, replaced
by the arguments of each use.

`Handle(CollectionAccount)` never unifies with `Wallet` or `Account`, and has no money
operations (N0307, `01-language-spec.md` §11).

`Hold<C,ι>` is an outbound hold; `Collection<R,C,ι>` is an internal-custody hold from
`R::expect` (ADR-0022). They never unify with each other. Two `Collection`s unify only if
their rail bindings `R` are equal; an operation of binding `R'` applied to a
`Collection<R,…>` is **N0308** (ADR-0023).

`Outcome<ι>` is the result of a rail operation on hold `ι`:
`Committed(Receipt<ι>) | Aborted(Abort<ι>) | Unknown(Probe<ι>)`. The rail's data are `@copy`
fields of `Receipt<ι>`. The plain `Outcome<τ>` is `Committed(τ) | Aborted(Reason) |
Unknown(Probe<τ>)`, for outcomes not tied to a hold. A rail operation that takes a `Hold` or
`Collection` can never return a plain `Outcome<τ>`: the adapter loader rejects it (N0902,
ADR-0022, review R7).

**Evidence is abstract (ADR-0023).** `Receipt<ι>`, `Abort<ι>`, `Probe<ι>` and `Outcome<ι>`
have no constructors in programs; only rail operations and `p.status()` produce them.
`Probe<ι>` never unifies with or coerces to plain `Probe<τ>`, so `escalate(p)` cannot bypass
N0108. Writing `Committed(x)` at type `Outcome<ι>`, or any conversion, is **N0310**.

### 2.2 Inference

- **Bidirectional** type checking: check mode for annotated `let`s, params, returns and
  arguments; synthesis mode elsewhere.
- **Never type (ADR-0027).** A block whose last statement is `return` and which has no tail
  expression never produces a value. Its type is the never type, which fits any expected
  type, so a `match` arm such as `Err((why, back)) => { …; return Err(why.reason) }` unifies
  with the other arms. The checker implements it as a fresh type variable that nothing
  constrains.
- Local inference only: function and flow signatures are always fully annotated.
- Currency and scale are **type-level constants**, unified like types. A mismatch is N0301
  (currency) or N0302 (scale).
- Numeric literals without a unit default to `Int`/`Decimal`; they are **never** coerced to
  `Amount` (N0303: "a bare number is not money; write `5000 XAF`").
- **Hold names** (ADR-0021, ADR-0022) are unified like currencies. `reserve` (in its `Ok`
  result), `hold_funds` and `R::expect` introduce a **fresh rigid** `ι`, fresh per
  evaluation. A rail operation on a hold with name `ι` returns `Outcome<ι>`. `post`, `void`
  and `escalate(hold, e)` unify the evidence's `ι` with the hold's `ι`; a mismatch is
  **N0107**.
- **Elision** in signatures, like lifetimes: each elided hold name in a parameter type is a
  separate universally quantified name (`fn pay_one(part: Hold<XAF>)` accepts any hold). In a
  result type it is a **fresh rigid name at each call** (ADR-0023, M2). A hold name never
  escapes the scope that introduced it. Hold names are never written: the explicit `fn`
  hold-name parameters of ADR-0022 were withdrawn by ADR-0023, because C1 (below) leaves them
  no use.
- **Written types mean `Reserved` (ADR-0023, C1).** `Hold` or `Collection` in any written type
  (`fn` parameter or result, list element, tuple or record field, `let` annotation) denotes a
  hold in state `Reserved`. A `Pending` hold, and hold-bound evidence (`Receipt<ι>`, `Abort<ι>`,
  `Probe<ι>`, `Outcome<ι>`), never appears in a written type and never crosses a call or a
  `return` (**N0111**, see §4).
- **Packed lists** (ADR-0022). `[Hold<C>]` and lists of tuples containing holds have elements
  of type `∃ι.Hold<C,ι>`. There are no lists of `Collection` for now (ADR-0024).
  `split_by` returns `[(T, Hold<C>)]`, and each part has a unique `@copy` field `id`
  (ADR-0024).
  `for pat in list { … }` unpacks each element with a fresh rigid `ι` scoped to that
  iteration. Any other element access (`get`, `first`, `last`, …) is **N0109**, because it
  could alias or drop holds. The non-hold components of an element must be Copy, and a list
  of linear values may not contain another (**N0112**, ADR-0023).
- **Flow signatures are Copy (ADR-0023, H4).** A `flow`'s parameter and result types must be
  Copy; a flow whose result type contains `Outcome` is also rejected (**N0309**). Flows that can
  fail return `Result<T, Reason>`.

### 2.3 Kinds

`kind(τ) ∈ { Copy, Affine, Linear }`, ordered `Copy < Affine < Linear`. A
record/enum/tuple/list has the greatest kind of its components.

- **Copy** values may be used any number of times, including zero.
- **Affine** values (ADR-0025) may be used **at most once**: they may be dropped unused
  (weakening), but never duplicated (contraction). A second use is N0101. The affine types:
  - `Quote<C1,C2>` carries an expiry and a maximum amount, holds no money, and is consumed by
    `convert`. `quote.apply(a, round = R)` and the `@copy` fields are reads.
  - `Pin` (ADR-0026 (g)): combined with N0311, a PIN can reach **at most one** operation
    that declares a `Pin` parameter. A PIN a session step collects must reach
    `customer.verify_pin` on every path of the session (**N0609**, ADR-0052).

  A record, enum, tuple or list containing an affine value is affine too, unless it also
  contains a linear one.
- **Linear** values must be used exactly once.

Function types are Copy, because no lambda captures a linear or affine value: that is
**N0317** (ADR-0026 (h), ADR-0029). Reading a `@copy` field of such a value still captures it.

`Outcome<T>` and `Outcome<ι>` are Linear (because of `Probe`). `Receipt<ι>` and `Abort<ι>` are
Linear: rail evidence must be used exactly once, by `post`, `void` or `escalate(hold, e)`
(ADR-0021), in the body where its hold became `Pending` (ADR-0023). `Insufficient`, `Reason`
and `Result<T, Reason>` with `T` Copy are Copy.

## 3. MIR (control-flow graph)

Each `flow`/`fn` body is lowered into a CFG of basic blocks with explicit places
(`nolos-mir`, ADR-0029), if the package has no errors:

```
BasicBlock { stmts: [MirStmt], terminator }
MirStmt ::= place = rvalue | Use(place, Move|Copy|Read) | StorageDead(local)
Terminator ::= Goto | Branch(cond) | Switch(place, arms) | Return | Defer(id) | Call(..)
             | DeferEnd | ClosureEnd(value) | Unreachable
Operand ::= Move place | Copy place | Read place | constant
place ::= local { .field | .0 | .Variant.0 }
```

Every linear use is recorded as `Move`. `@copy` field reads are `Read`. A use is an operand
where it happens; the `Use` statement is for a use with no value.

- **Move paths.** Destructuring moves each part, and `_` moves nothing, so a part never moved
  is live at `StorageDead` or `Return`. A variant part exists only on its own `Switch` arm.
- `StorageDead` is emitted only for non-Copy locals, at scope end. An expression statement has
  its own scope.
- All calls are terminators. A rail call `Read`s its hold, and a method's receiver follows its
  prelude mode.
- `for` lowers to `list.next` and a `Switch`; the list is moved only on `None`, so leaving the
  loop early leaves it live (§4).
- `Defer(id)` continues in the flow. Its arms are blocks of the same body, entered by a `Switch`
  on a fresh outcome local, and they end in `DeferEnd`. Lambdas are sub-CFGs too.

## 4. Linearity check (G1)

Data-flow analysis over the CFG. State per program point: for each **move path** (a place
with its projections, §3, ADR-0029), `{Unmoved, Moved, MaybeMoved}`. Moving a path moves its
parts, and a part left unmoved stays live, so "every linear local" below means every path.

Rules:
- **Use after move** → N0101, also after a *maybe*-move, for a whole value after a part of it
  moved, and for a `@copy` read of a moved value (ADR-0030). A value moved into a `defer` is
  N0104.
- At `Return` (and at `StorageDead`), every linear local must be `Moved` → else **N0102**
  ("dropped"). The message names the path that drops it.
- At a join, `Unmoved ⊔ Moved = MaybeMoved`; `MaybeMoved` at exit → N0102 with
  "moved on some paths but not others".
- A **rail call borrows** its hold argument: it is a `Read`, not a `Move`, and it advances the
  hold's typestate to `Pending` (§5, ADR-0021). Every other by-value argument is a `Move`.
- A `Pending` hold, or hold-bound evidence, may be `Move`d only into `post`, `void`,
  `escalate`, a `defer reconcile` capture, a hold-bound probe's `R::status(p)` / `p.status()`,
  a `defer reconcile(p, …)` header, or a `match` on an `Outcome<ι>`, in the same body, or into
  another local of that body (ADR-0041). Values bound in match arms stay local too. Any other
  move (an argument to a `fn` or `flow`, a `return`, a tuple, record, list or variant) →
  **N0111** (ADR-0023). "May be `Pending`" is tracked by the typestate analysis of §5: a rail
  call makes its hold `Pending` on that path, and a `defer` arm starts from the state at its
  `defer`.
- **Shadowing (N0105, ADR-0026).** At a `let` or pattern binding whose `Local::shadows` is
  set, the hidden local must be `Moved` if it is linear; `Unmoved` or `MaybeMoved` → N0105.
- Moving a linear value into a `defer` block marks it `Moved` at the defer site (N0104 if
  used later). The `defer` header arguments are evaluated first, as `@copy` reads, so
  `until = hold.expiry` is a `Read` that happens before the capture.
- Linear values in a `for` loop body must be consumed every iteration; moving a value
  declared outside the loop inside it → N0106.
- Inside `for` over a list containing linear values, `return` and `?` → **N0102**, because
  the elements not yet visited would be dropped. The help says to settle the current element
  (void or escalate it) and to move any `?` before the loop (ADR-0023, H1).
- **Affine values (ADR-0025)** follow the same `Move` tracking: a use after move is N0101, a
  move inside a loop of a value declared outside it is N0106, and a capture by `defer` makes a
  later use N0104. They are exempt from the drop checks: an affine local that is `Unmoved`
  or `MaybeMoved` at `Return` or `StorageDead`, bound to `_`, or discarded by an expression
  statement is **not** an error.
- **No silent discard (ADR-0024, M-5).** A linear value bound to `_` (in `let _ = e` or any
  `_` sub-pattern) is never `Move`d, and neither is a linear value left as the value of an
  expression statement. Both are dropped at that point → **N0102**.

A value is tracked by its **units**: a tuple or record is its parts, and an enum is one unit
until a `Switch` arm opens it into that variant's parts. Paths are expanded from types, so a `_`
or the other fields of a moved record are tracked (ADR-0030). An arm owns its captures and its
outcome, and nothing else of the flow. Each N0102 names its branch path. N0105 applies to linear
values only.

Implementation: standard forward may-analysis, worklist algorithm, bitsets per block
(`nolos-check`: `dataflow`, `paths`, `bitset`). The two "maybe" bits of each path make
`Unmoved ⊔ Moved = MaybeMoved`. The solver gives each analysis the edge control takes:

- a `Switch` arm, so a variant part exists only on its own arm;
- `DeferContinue`, where a `defer` moves its captures, and `DeferEntry`, where its arms start
  from the state at the defer site;
- lambdas are separate roots, since they capture only Copy values (N0317).

## 5. Typestate check (G3)

Typestate for `Hold<C,ι>` and `Collection<R,C,ι>` (and later `Allowance<C>`, `Session`) as a
finite automaton (ADR-0021, ADR-0022):

```
δ(Reserved, rail call)            = Pending      (borrow)
δ(Reserved, void(Reason))         = Voided       (voluntary void)
δ(Reserved, capture)              = Captured     (Hold only)
δ(Reserved, split_by)             = Split        (Hold only; the parts are new holds)
δ(Pending,  post(Receipt<ι>))     = Posted       (Hold: returns (); Collection: returns Money)
δ(Pending,  void(Abort<ι>))       = Voided
δ(Reserved | Pending, escalate)   = Escalated
accepting = { Posted, Voided, Captured, Split, Escalated }
```

There is **no program transition to `Expired`** (review R3). Expiry is a runtime action on
holds no flow or defer owns (ADR-0021 decision 4), so it never appears in a program's
typestate. `capture` and `split_by` exist only on `Hold` (review R5): a `Collection` sets
nothing aside, so there is nothing to capture or split.

The evidence must carry the hold's own name `ι` (N0107). `post` from `Reserved` and a voluntary
`void(Reason)` from `Pending` are N0103: once a hold has been sent to a rail, only the rail's
answer for that hold (or escalation) can settle it.

- State is tracked per hold-local along the CFG (forward analysis, lattice = powerset of
  states).
- **Every-state rule (ADR-0023).** For each state, the operations allowed are exactly those
  in the automaton above, plus `@copy` reads (`.amount`, `.expiry`) in `Reserved` and
  `Pending`. Anything else → N0103: a method not defined in the current state, one on the other
  custody type (e.g. `capture` on a `Collection`), and a second rail call on a `Pending` hold.
- `escalate(p)` alone on a hold-bound `Probe<ι>` → **N0108**: write `escalate(hold, p)`, so
  the hold and its evidence go to the human queue together (ADR-0022).
- At exit, the state set must be ⊆ accepting → else **N0102** (orphaned hold; `Reserved` or
  `Pending`), naming the states it may end in, with the witness path (sequence of branch arms)
  in the diagnostic notes.
- Holds produced by `split_by` start in `Reserved`, each with its own packed name; the parent
  hold becomes `Split` (accepting, review R4) once all parts exist.
- **One code per mistake (ADR-0042).** A use of a hold after a terminal transition is N0103,
  naming the state, never also N0101. A hold that is linearity's mistake (moved inside a loop,
  or used after a move that is not a transition) gets no N0103 for it. A hold enters each arm
  of a `defer reconcile` in its state at the `defer` (`Pending` after `Unknown`). `capture`
  and `split_by` on a `Collection` are N0103 from the type checker. `post` and `void(Abort)`
  from `Reserved` cannot be written: their evidence exists only for a hold already sent
  (N0107).

Linearity and typestate share infrastructure; implement typestate as an extension of the
linearity lattice (`Unmoved(state)`).

## 6. Exhaustiveness (G2)

- Match exhaustiveness uses the usefulness algorithm (Maranget, "Warnings for pattern
  matching") on HIR patterns.
- These rules apply to **resolved** names (prelude `Outcome` variants and reconcile arms),
  not to keywords (ADR-0015).
- Special rules for `Outcome`: `Unknown` must be matched by a pattern that names it
  (`Unknown(p)`), never by `_` or a binder → N0202, alone (ADR-0032). A column counts when the
  match tests it, or when it is the scrutinee or a tuple element of it.
- `?` on a plain `Outcome` → **N0203** (ADR-0032). `?` on a hold-bound `Outcome<ι>` → **N0205**
  (ADR-0023).
- `defer reconcile` must have exactly the arms `Committed`, `Aborted`, `Timeout` → N0204, and
  a finite `until` → else **N0206** (ADR-0023).
- A probe carries its rail binding: `p.status()` asks that binding, and so does `R::status(p)`
  on that binding. On another binding → **N0207** (ADR-0024, ADR-0032).
- `Timeout` anywhere inside a reconcile block but its top-level arm → **N0312** (ADR-0032).
- Missing arm → **N0201** with the missing variant listed. A refutable `let` or `for` pattern is
  N0201 too: it has no other arm (ADR-0032).
- An arm earlier arms already cover is the warning **N0208** (ADR-0032).

## 7. Effect and budget analysis (G4)

### 7.1 Effects

Each function has an effect row:

```
ε ⊆ { rail(R), ledger, session(S), notify, journal, time, reconcile }
```

- `flow` may have any effects. `fn` effects are inferred and must be a subset of the caller's
  allowed effects. A `fn` that reaches a rail call is durable (ADR-0033).
- Rows are inferred by `nolos-check` over each body and its callees; there is no syntax to
  declare one (ADR-0051 decision D5). A `defer`'s arms belong to the function that schedules it.
- Inside `defer reconcile` arms: `session(_)`, `reserve`, `hold_funds` and `expect` are
  forbidden, directly or through a callee (N0603, ADR-0023). Verifier rule 9 re-checks the
  ledger part on the IR (ADR-0051). Only a session's step bodies have `session(S)`, and nothing
  calls a session, so no arm can reach one (ADR-0052).
- The function given to `split_by` must have no effects → **N0606** (ADR-0023).
- A lambda has no durable frame: a rail call, status request or FX quote in one, a call from one
  to a durable function, and a durable function used as a value → **N0607** (ADR-0033).
- Pure `fn`s (no effects) may be called anywhere, including tariffs.

### 7.2 Budgets

- Costs (ADR-0051 decisions D2, D3). Let `t(R)` be binding `R`'s timeout: its own `timeout`,
  else its adapter's, else `HttpRail`'s default, 30 s.
  - `lat(R::op(…))` = `2 × t(R)`: the request, then the one lookup a lost answer or 5xx gets
    (ADR-0039). `R::expect` is a ledger instruction.
  - `lat(p.status())` = one `t(R)` of the probe's binding; where the binding is not known
    statically, the largest `t` of the package's bindings.
  - Each ledger instruction (`reserve`, `expect`, `post`, `void`, `credit`, `capture`,
    `hold_funds`, `split_by`, `convert`, `absorb_into`, `escalate`) costs `[ledger] latency`
    (default 50 ms, `nolos.toml`); `fx::quote` costs `[fx] quote_latency` (default 1 s).
  - `journal.emit` and `sms` cost 0: they are sent after the segment commits.
  - A call to a durable `fn` or flow costs the callee's own worst case; `map` costs its
    function's cost times the list's length.
  - `defer` arms cost nothing to the function that schedules them (decision D7).
- For a body, compute `WCET(path) = Σ lat(op)` for every CFG path from entry to exit
  (CFG is acyclic except `for` loops over lists; a loop over a **literal** list of length `n`
  multiplies its body by `n`; any other list → N0605 unless the loop body has zero latency
  or is inside `defer`, decision D4. Bounded list types are possible future spec work).
- Since the CFG is a DAG after loop bounding, compute the longest path with a topological
  pass (linear time).
- `flow f() within D`: `max WCET > D` → **N0604**. The deadline bounds an uncrashed run from
  invocation to its last segment commit; crash recovery is outside it (decision D7). The IR
  carries the result as `wcet` on the flow, and the simulator checks every run against it
  (`10`, the deadline invariant).
- `session` (ADR-0052 S1): a step counts for its declared `within`, and Σ of the step budgets
  ≤ the session budget, else **N0601**. A step body is costed like a flow body (a call to
  `Merchant::find` or `verify_pin` is one ledger latency, a flow it calls its own worst case),
  and its worst case must fit the step's `within`, else **N0604** on the step.
- Screen size (ADR-0052 S6, ADR-0057): each `screen` template's worst-case length is its
  literal text plus each interpolation's maximum rendered length: `Msisdn` 16, `MerchantCode`
  12, `Int` 20, an amount `maxRenderedLength(currency, scale, max, locales)` (all GSM-7), a
  `String` field's `@max_len(n)` characters; any other `String` is unbounded. A screen whose
  literals are GSM-7 and which interpolates no `String` counts septets (extension characters
  2) against `chars`. Otherwise it may be UCS-2 and counts UTF-16 code units (a character
  outside the BMP 2, a `String` field 2n) against ⌊chars/2⌋. Over the limit → **N0602**, with
  the length and the limit. The worst case is never below the length of any rendering
  (`crates/nolos-tests/tests/screens.rs`).

## 8. Idempotency (G5)

- Each rail call site requires an `IdemKey` argument (**N0403** when it is missing, not N0314).
- Forward analysis of key *usage* per path: the same key value by **provenance** (a term of what
  it was computed from) used twice on one path → **N0402** (ADR-0039):
  - (a) Nolos has no reassignment, so a value is redefined only when a loop runs again, and a
    redefinition forgets the uses that depended on its earlier value. A derivation from a `for`
    binding is a fresh provenance on each iteration; a loop-invariant key used in a loop body
    is N0402.
  - (b) A call whose parameter reaches a rail call counts as a use, through a per-function
    summary of the callee's key terms over its parameters (no recursion, N0701).
  - (c) `IdemKey::from(x)` twice with the same `x` is the same key; `derive` with different
    literals gives different keys; copying a key into another local keeps its provenance.
  - (d) Uses in different match arms are different paths; a use on one arm and another after
    the join is N0402.
  - (e) A rail call in a `defer` arm with the same key as the call it reconciles is N0402.
- `IdemKey::new()` outside `@test` → **N0401** (reported by name resolution).
- Verifier rule 10 re-checks N0402 and N0403 on the IR (`05` §4).
- At run time a key binds `(rail binding, key) → hold` (ADR-0025): the hold fixes the
  operation. Host retries are deduplicated one level up, per **flow invocation id**: a retried
  invocation returns the recorded result and never re-runs the flow (`01` §7).

## 9. Soundness obligations

The property-based soundness suite (`10-testing.md`) must check, for random well-typed
programs run on the simulator, the obligations below. Today (ADR-0049) it checks conservation,
agreement with the rail as far as the simulator models it, termination (as a step bound per
case), no orphan, crash equivalence and totality; **settlement bounds and evidence-based
closing of escalations (human resolution included) are not yet checked**: they wait for their
own roadmap item, before the pilot gate.

- **Conservation** (ADR-0021, ADR-0022, `formal/lambda-nolos.md` §5.3, review R1): at every
  point, the sum of these buckets is constant:

  | Bucket | What it counts |
  |---|---|
  | balances | wallets and collection accounts, per currency (ADR-0025) |
  | held | `Reserved` and `Pending` outbound `Hold`s (a `Collection` sets nothing aside) |
  | live money | `Money` in program custody, including money captured by pending `defer`s |
  | delivered | posted outbound `Hold`s |
  | escalated | escalated outbound `Hold`s not yet resolved |
  | suspense | escalated `Money`, held in the durable suspense account per currency, one record per escalation (ADR-0024, ADR-0025; was `X`) |
  | unattributed | per collection account and currency, deposits or excess parts of deposits that match no open collection, one record each, `U(K)` (ADR-0024, ADR-0025) |
  | settled | swept out of collection accounts by the runtime (`S`) |
  | FX desk | per currency, the FX desk account's balance; `convert` moves money between the program and the desk (ADR-0024; replaces ADR-0023's exchange buckets) |

  Their sum equals Σ initial balances (wallets and the FX desk) + Σ inbound (all funds the
  rails deposited on collection accounts, attributed or not). The check runs per currency.
  Only **deposit events** add to inbound; an outcome report never moves money, and a
  collection counts at most its expected amount, the excess going to `U(K)` (ADR-0025).
  Human resolutions only move amounts between buckets: delivered, refunded to a balance,
  partially delivered (`n′` delivered, `n − n′` refunded), received (the recorded deposit),
  or a whole suspense or unattributed record released to its policy destination (ADR-0024,
  ADR-0025). Allowances (escrow) return with M8.
- **Agreement with the rail** (§5.6), under assumptions **A1 per key**, **A1′** and **A4**
  (rail honesty, time-based finality and honest "not found", `01` §4, §7):
  - every posted hold's rail committed it, for the hold's amount (ADR-0023, M1);
  - every hold voided after a rail call was aborted by its rail;
  - a key reused for a different operation never reaches the rail (`Aborted(DuplicateKey)`);
  - a hold whose fate the program never learned ends **settled correctly after
    reconciliation, or `Escalated`** (review R2);
  - an escalation is closed only with evidence naming its `(key, hold)` and final under the
    runtime's finality rule (or "never sent" / "internal origin" evidence), and its
    resolution (delivered, partially delivered, refunded, received, not received) agrees
    with that evidence (ADR-0024, ADR-0025);
  - a hold aborted with `Aborted(DuplicateKey)` resolves only as refunded (ADR-0025);
  - a resume never resends a request: it only looks up or asks the status (ADR-0025);
  - each deposit or statement line justifies at most one resolution (ADR-0025).
- **Settlement** never takes more than `W(K) − owed(K) − U(K)`, per rail binding, and always a
  positive amount. `owed(K)` is every
  `Collection` of that binding in `Pending` or `Escalated` and not yet resolved by a human,
  whatever the rail's outcome (ADR-0022, ADR-0023), so the runtime computes it without knowing
  the rail's answers.
- **Termination** (§5.7 of the calculus): every execution of a well-typed flow, with its
  defers, terminates under assumption **A2** (fairness: the runtime eventually processes every
  deferred entry, by resolving or timing out by its finite `until`, N0206).
- **No orphan:** when a flow and its defers have finished, no hold is `Reserved` or
  `Pending`. This includes flows stopped by a failed runtime assertion or by expiry of a
  never-sent hold, because the runtime escalates everything the flow owns (ADR-0021,
  ADR-0024).
- **Crash equivalence** (ADR-0024, ADR-0025): an execution with crashes (simulator
  `crash_after(n)`) ends in the same ledger state, **up to a renaming of hold names**, with
  the same rail effects, as one without. Flows and defer
  arms are durable segmented state machines (`01` §16).
- **Totality:** the runtime never encounters an unhandled outcome variant.

A violation found by the suite is a P0 bug.

## 10. Formal core (M2)

`docs/formal/lambda-nolos.md` defines **λ-Nolos**, a small calculus with linear money,
`Outcome`, `Hold` and `Collection` typestate, idempotency keys, durable segments, the FX desk,
suspense and human resolution, and `defer`. It has typing rules, a small-step semantics, and
proof sketches of these theorems:
- **Preservation**: typing is kept by every step;
- **Progress**: a well-typed configuration is final or can step;
- **Erasure**: the runtime needs no oracle for the rail's fate;
- **Termination**: every execution is finite;
- **Liveness**: under A2, every real execution ends;
- **Crash equivalence**: crashes do not change the outcome, up to renaming;
- **Conservation**: the bucket identity of §9;
- **Agreement**: the ledger agrees with the rail, under A1 per key, A1′ and A4;
- **No orphaned holds**.

Its §7 lists
rules in this document that the calculus shows to be unsound (F1–F3: no `Pending` state, and
receipts and outcomes not tied to their hold) or ambiguous (F4–F10). **ADR-0021 resolves all
ten**; §2, §4, §5 and §9 above include its rules (hold names, `Pending`, linear evidence,
borrowing rail calls). Its §8, §9 and §10 record the three independent reviews and their
resolution (ADR-0022, ADR-0023, ADR-0024), and its §11 the runtime-layer review
(ADR-0025), whose rules are also included above. Mechanisation in Lean 4 is
optional.
