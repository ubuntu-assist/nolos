# 13 — Architecture Decision Records

Append new ADRs at the end. Never edit an accepted ADR; supersede it with a new one.
Format: context → decision → consequences. Status: Proposed | Accepted | Superseded by ADR-N.

---

## ADR-0001 — Nolos is a compile-to-host DSL, not a new platform
**Status:** Accepted
**Context:** Adoption is the main risk. Teams will not replace their stacks.
**Decision:** Nolos generates TypeScript, Kotlin and Go source plus a thin runtime. No VM.
**Consequences:** Easy pilots; codegen must produce idiomatic, readable code. If the pilot
fails to reduce incidents, the fallback is a TS linter + SDK enforcing a subset of the rules.

## ADR-0002 — Compiler written in Rust; no self-hosting
**Status:** Accepted
**Decision:** Rust stable, Cargo workspace, hand-written lexer and parser.
**Consequences:** Good error recovery and LSP; WASM build of the checker for a web playground.

## ADR-0003 — Separate `Amount` (Copy) from `Money` (Linear)
**Status:** Accepted
**Context:** Early drafts used one `Money` type for both prices and funds, which made fees,
comparisons and tariffs either impossible (linear) or unsound (copyable).
**Decision:** `Amount<C,S>` is a Copy quantity; `Money<C,S>` is linear funds, obtainable only
from internal-custody `post`, `capture`, conversion, or allowance spends.
**Consequences:** Conservation is provable; literals are always `Amount`.

## ADR-0004 — Three-valued `Outcome`, with `Unknown` never coverable by `_`
**Status:** Accepted
**Decision:** See spec §4. `?` cannot propagate `Unknown`.

## ADR-0005 — Typestate and linearity share one dataflow framework on MIR
**Status:** Accepted
**Decision:** Analyses run on a CFG (MIR), not the AST, and are re-verified on Nolos IR.

## ADR-0006 — No unbounded loops or recursion
**Status:** Accepted
**Decision:** Only `for` over finite lists; recursion is N0701.
**Consequences:** Budget analysis is a longest-path computation on a DAG.

## ADR-0007 — Rail semantics live in adapters, not the core language
**Status:** Accepted
**Context:** Mojaloop replays duplicates; GSMA rejects them; versions differ (PATCH vs PUT).
**Decision:** `idempotency`, `custody`, `timeout`, status/lookup endpoints are adapter fields.

## ADR-0008 — Durable defers use the outbox pattern in the ledger database
**Status:** Accepted
**Decision:** Defer state is written in the same transaction as the hold state change.

## ADR-0009 — License
**Status:** Proposed
**Options:** Apache-2.0 for compiler + runtimes (adoption), with commercial hosted runtime
and certified adapters. Decide before first public release.

## ADR-0010 — Rounding is always explicit
**Status:** Accepted
**Decision:** Any operation that can lose precision requires `round = up|down|half_even|half_up`.

## ADR-0011 — Tokens record preceding newlines; `////` is a plain comment
**Status:** Accepted
**Context:** `02-grammar.md` §3.2 makes newlines statement terminators, but §2.1 skips `\n` as
whitespace and the §2.6 `Token` has no way to say a line break came before it, so the parser
cannot apply §3.2. Separately, §2.1 defined `DOC_COMMENT = "///" …`, which makes `////…` a doc
comment; in Rust (and most C-family languages) four or more slashes are an ordinary comment,
often used for banner lines, and users will expect that.
**Decision:**
1. `Token` gains `preceded_by_newline: bool`: true when at least one `\n` occurs in the
   whitespace and comments between the previous token and this one, including inside block
   comments; false for the first token. Newlines are still not tokens.
2. A doc comment is exactly three slashes not followed by a fourth: `DOC_COMMENT = "///"
   (not "/") …`. `////…` is an ordinary, skipped line comment.
3. Statement termination (`02-grammar.md` §3.2) uses the flag: a newline before a token ends
   the statement unless the previous token is a binary operator, `(`, `[`, `{`, `,`, `=`,
   `=>` or `->`, **or the next token is `else`, `.`, `)`, `]` or `}`**. This lets
   `}` + newline + `else {` and leading-dot method chains span lines.

**Guarantees affected:** none (G1–G7 are unaffected; this is lexical only).
**Consequences:** The parser decides statement boundaries from token flags alone, without
re-scanning source. Lexer golden snapshots show the flag. Any `////` comment that was meant as
documentation stops being attached to the next item.

## ADR-0012 — The ISO 4217 table lives in a leaf crate, `nolos-currency`
**Status:** Accepted
**Context:** The lexer must recognise money literals and check their decimals (N0011, N0012),
which needs the currency table. `04-compiler-architecture.md` placed the table in
`nolos-types`, which comes after `nolos-lexer` in the pipeline; a lexer → types dependency
would break "each stage depends only on earlier stages" and CLAUDE.md rule 7.
**Decision:** A new leaf crate `nolos-currency` (no dependencies) owns the ISO 4217 table and
a `CurrencyTable` type: ISO default scales, overridable from `nolos.toml` later. `lex()` takes
a `&CurrencyTable` parameter. `nolos-types` re-exports the crate as `nolos_types::currency`.
**Consequences:** The lexer never sees types. Projects with scale overrides lex with the same
table the type checker uses, because both receive it from the driver.

## ADR-0013 — Lexing rules for unit-suffixed literals
**Status:** Accepted; rule 5 amended by ADR-0018
**Context:** `02-grammar.md` §2.5 leaves three gaps. (1) `MONEY = number WS+ CURRENCY` and
`SIZE = INT WS? "chars"` allow a newline before the unit, so `let n = 5` followed by a line
starting `MTN::debit(…)` would lex as the money literal `5 MTN`. (2) Money is "recognised when
… a currency in the ISO 4217 table", yet "unknown code → N0012" requires recognising
non-currencies too. (3) Nothing says what happens when the unit is followed by more letters
(`30sec`, `182 charset`, `5000 XAFX`). (4) `MSISDN = "+" digit{8,15}` makes `x+12345678`
an MSISDN instead of an addition.
**Decision:**
1. The whitespace inside a `MONEY` or `SIZE` literal is spaces and tabs only, never a line
   break.
2. A number followed by spaces/tabs and a word of exactly three ASCII uppercase letters is a
   money literal candidate. The currency table decides: a known code gives `Money`; an unknown
   one gives an `Error` token spanning the whole literal plus N0012.
3. Units are whole words: `s`, `ms`, `m`, `h`, `d`, `chars` and currency codes must not be
   followed by `[A-Za-z0-9_]`. Otherwise the number lexes as a plain `INT`/`DECIMAL` followed by
   an identifier, and the parser reports it.
4. N0011 (too many decimals) also yields an `Error` token spanning the literal, so later phases
   never see a money value the currency cannot represent. Fractional digits are counted
   literally, so `12.500 USD` is rejected even though the last digit is zero; `_` separators
   do not count.
5. `+` followed by 8–15 digits is an MSISDN only when the previous token cannot end an
   expression. Tokens that can end one are identifiers, literals (including `true`/`false`),
   `)`, `]`, `}` (blocks are expressions) and a postfix `?`. So `x+12345678` is an addition and `pay(+237676000000)` is an MSISDN.

**Guarantees affected:** none directly. This supports G1 (no ambiguous money amounts) and the
"no floats for money" rule: literals stay as source text, and no numeric value is computed.
**Consequences:** `5000\nXAF` is two tokens. `1.5s` and `1.5 chars` are not literals, because
durations and sizes are integers. The lexer looks at one previous token to classify `+`;
this is the only place it uses context.

## ADR-0014 — String literals: interpolation tokens, multi-line text, lone `}`, Unicode escapes
**Status:** Accepted
**Context:** `02-grammar.md` §2.5 says interpolation is "re-lexed by parser", but `TokenKind`
(§2.6) has `InterpStart`/`InterpEnd` and no token for raw expression source. §2.5 does not say
whether strings may span lines, what a lone `}` in string text means, or how an invalid escape
is reported.
**Decision:**
1. The lexer tokenizes interpolations itself: `{` in string text emits `InterpStart`, the
   contents lex as ordinary tokens (nested braces and nested strings included), and the `}`
   that balances it emits `InterpEnd`. The parser does not re-lex. `StringText` spans raw source;
   the parser decodes escapes.
2. Strings may span lines, as in Rust. An unclosed string runs to end of input → N0013 at the
   opening `"`.
3. A lone `}` in string text (one that does not close an interpolation) is an `Error` token
   plus N0016 ("unescaped `}` in string"); write `\}` for a literal brace. The string continues.
4. Valid escapes are `\n \t \\ \" \{ \}` and `\u{h…}` with 1 to 6 hex digits naming a Unicode
   scalar value (not a surrogate, at most U+10FFFF). Anything else is an `Error` token plus
   N0015, and the string continues. An invalid `\u` escape extends through its closing `}`, or
   stops before the next `"`, `\`, `{` or line break, so it never starts an interpolation or
   leaves a stray `}` (no cascade into N0016).

**Guarantees affected:** none (G4 screen checks will measure decoded text).
**Consequences:** The §2.5 comment "interpolation re-lexed by parser" is replaced by a reference
to this ADR. `{` and `}` always need escaping in string text, so braces in a string are
unambiguous to readers and to the screen-length check.

## ADR-0015 — Grammar fixes so the canonical examples parse
**Status:** Accepted
**Context:** With the grammar as written, none of the canonical examples parse. Every example
uses `defer reconcile` as a match-arm body, but it is a statement. `expires`, `every` and
`until` are keywords, but they are used as named arguments. `Committed`, `Aborted`, `Unknown`
and `Timeout` are keywords, but patterns and paths accept only identifiers. `cash_out.nolos`
puts its doc comment before `@audit`, but the grammar requires the reverse. `assert` has no
syntax. `fx::quote(USD -> XAF, …)` parses as a lambda. `named_arg`'s `IDENT IDENT` alternative
has no defined meaning.
**Decision:**
1. `defer reconcile(probe, named_args) { arms }` is an **expression** of type `()`. It can be a
   match-arm body or a statement. `defer` and `reconcile` stay keywords.
2. `expires`, `every` and `until` are ordinary identifiers. `within` stays a keyword, because
   it is part of `flow` and `step` syntax.
3. `Committed`, `Aborted`, `Unknown` and `Timeout` are prelude names, not keywords. They parse
   as ordinary paths in patterns (`Committed(r)`, `Timeout`) and expressions
   (`Committed(())`). The checker enforces the rules on resolved names: N0202 (`Unknown` must
   be named, never `_`), N0204 (reconcile arms are exactly `Committed`, `Aborted`, `Timeout`),
   and `Timeout` being valid only in a reconcile block.
   - **3a (needed by 3).** In a pattern, a bare identifier that starts with an uppercase letter
     is a variant pattern with no fields; one that starts with a lowercase letter or `_` is a
     binding. Without this, `Timeout => …` would be a binding that matches everything, a
     silent catch-all that defeats G2. It also means a prelude name can never be bound by
     mistake (`let Committed = x` is a variant pattern, a type error). An uppercase
     identifier in a pattern that does not resolve to a variant is an error (N0001 unknown
     name), never a binding.
4. Annotations and doc comments may appear in any order before an item:
   `item = { annotation | DOC } item_body`.
   - **4a (needed by 4).** Every `///` line before an item, interleaved with annotations or
     not, forms that item's one doc comment, joined in order.
5. `assert(cond)` is a prelude function, allowed only in `@test` functions. Elsewhere it is
   the new error **N0702** "`assert` is only allowed in @test functions" (control-flow
   range). `tests.nolos` changes `assert x` to `assert(x)`, and states its balance check as
   `assert(sim.balance(test_customer) + 5100 XAF == before)`, which cannot underflow (N0305). `named_arg` becomes
   `IDENT "=" expr`, without the `IDENT IDENT` alternative.
6. FX quotes take currencies as arguments: `fx::quote(USD, XAF, valid = 60s)`, not
   `fx::quote(USD -> XAF, …)`. `->` in an expression always means a lambda.

**Guarantees affected:** G2. It no longer comes from keywords in the parser. It comes from the
checker resolving `Committed`/`Aborted`/`Unknown`/`Timeout` to the prelude's `Outcome`
variants and to reconcile arms, plus rule 3a, which stops an uppercase name becoming a
catch-all binding. No guarantee is weakened: N0201, N0202 and N0204 keep their meaning.
**Consequences:** All canonical examples are valid under the grammar. Keywords shrink to
`flow rail session step let type fn import tariff match if else return for in defer reconcile
escalate within true false`. The lexer, its goldens and the AST change: `Defer` moves from
`Stmt` to `Expr`, and `Item::doc` spans every doc line. Localised keyword tables (§15) cannot
translate the prelude names; that would need prelude aliases.

## ADR-0016 — Unit, grouping and tuples in types and expressions
**Status:** Accepted; extended to patterns by ADR-0017
**Context:** `02-grammar.md` §3 wrote both tuple rules as `"(" x { "," x } ")"`. That
requires at least one element, so the unit type `()` (used by `Outcome<()>` in
`remittance.nolos`) and the unit value `Committed(())` could not be written. It also made
`(x)` a 1-tuple, so parentheses could not group an expression such as `(a + b) * 2`.
**Decision:** In both `type` and `primary` (expressions):
- `()` is the unit type and the unit value.
- `(x)` is grouping: exactly the inner type or expression. There are no 1-tuples.
- A tuple has 2 or more elements: `(a, b)`, `(a, b, c)`.

The AST represents unit as `Tuple([])`; grouping produces no node.
**Guarantees affected:** none.
**Consequences:** `Outcome<()>` and `Committed(())` parse. Patterns are unchanged: `(p)` is
still a one-element tuple pattern and there is no `()` pattern. They could follow the same
rule in a later ADR.

## ADR-0017 — Unit, grouping and tuples in patterns (extends ADR-0016)
**Status:** Accepted
**Context:** ADR-0016 settled `()`, `(x)` and tuples for types and expressions but left patterns
as before: `(p)` was a one-element tuple pattern and there was no `()` pattern. Patterns should
mirror the values they match.
**Decision:** In `pattern`:
- `()` is the unit pattern; it matches the unit value.
- `(p)` is grouping: exactly the inner pattern. There are no 1-tuple patterns.
- A tuple pattern has 2 or more elements: `(a, b)`, `(to_agent, commission)`.

A variant's payload in parentheses (`Committed(r)`, `Failed(why, code)`) is not a tuple. It
keeps 1 or more sub-patterns, so `Committed(())` is the variant `Committed` with a unit
payload.
**Guarantees affected:** none.
**Consequences:** Types, expressions and patterns now share one rule for parentheses. The AST
represents the unit pattern as `Tuple([])`; grouping produces no node.

## ADR-0018 — An MSISDN may start a line (amends ADR-0013 rule 5)
**Status:** Accepted; refined by ADR-0019
**Context:** ADR-0013 rule 5 makes `+` an addition after any token that can end an expression,
even across a line break. Under §3.2 that line break has already ended the statement, so a
line starting with a phone number after a complete expression (`5000 XAF`, then
`+237670000000` on the next line) lexed as `+` at the start of a statement, a syntax error.
**Decision:** `+` followed by 8–15 digits is an MSISDN when either:
1. the previous token cannot end an expression (ADR-0013 rule 5, unchanged), or
2. a line break precedes the `+` **and** the lexer is not inside `(` or `[`.

The lexer tracks the depth of unclosed `(` and `[`. Braces, including string interpolation
braces, do not count. Inside brackets, newlines do not end statements (§3.2), so rule 5 alone
applies there: `(fee` followed by a line starting `+12345678)` is an addition.
**Guarantees affected:** none.
**Consequences:** The lexer and the parser agree on where a line break ends a statement.
Inside a `{ }` block nested in brackets (`f({` … newline … `+237…`), the `+` is still an
addition, because bracket depth counts only `(` and `[`.

## ADR-0019 — The MSISDN line-start rule follows the innermost delimiter (refines ADR-0018)
**Status:** Accepted; interpolation mismatch fixed by ADR-0020
**Context:** ADR-0018 counted only `(` and `[`. A block inside brackets, such as `f({` followed
by a line starting `+237670000000`, was treated as "inside brackets". The `+` lexed as an
addition, although the parser treats newlines in that block as significant.
**Decision:** The lexer keeps a stack of open delimiters `(`, `[` and `{`. A line-start `+`
followed by 8–15 digits is an MSISDN when the innermost open delimiter is `{`, or nothing is
open. Inside `(` or `[` it stays an addition (ADR-0013 rule 5). Interpolation braces do not
push. Block braces inside an interpolation do, and an interpolation's closing `}` restores the
stack to its height at the opening `{`, so delimiters left unclosed inside a broken
interpolation cannot affect later lines.
**Guarantees affected:** none.
**Consequences:** The lexer's view matches the parser's: newlines are significant in blocks
and at top level, and insignificant in `( )` and `[ ]`. One mismatch remains: the parser also
treats newlines inside a string interpolation as insignificant, but an interpolation does not
push. So in `{ "{a` followed by a line starting `+237670000000}" }`, the `+` lexes as an
MSISDN, and the parser then reports a syntax error inside the interpolation.

## ADR-0020 — Interpolations count as brackets for the MSISDN rule; lexer and parser must agree
**Status:** Accepted
**Context:** ADR-0019 left one mismatch. The parser treats newlines inside a string
interpolation as insignificant, but interpolations did not push onto the lexer's delimiter
stack. So inside a block, `"{a` followed by a line starting `+12345678}"` lexed as an MSISDN,
and the parser then rejected it.
**Decision:**
1. An interpolation pushes an `interp` marker onto the delimiter stack. For the MSISDN
   line-start rule it behaves like `(`: a line-start `+` inside it stays an addition. The
   interpolation's closing `}` pops back to the height below the marker (ADR-0019).
2. **Principle:** the lexer's MSISDN rule must treat newlines exactly as the parser's §3.2
   rule does. Wherever the parser treats a line break as ending a statement (top level,
   blocks, arm lists), a line-start `+` + 8–15 digits is an MSISDN. Wherever line breaks are
   insignificant to the parser (`( )`, `[ ]`, call arguments, interpolations), it is an
   addition. Any future mismatch between the two is a bug to fix, not a reason for a new
   ADR.
3. A property test (`crates/nolos-parser/tests/newline_agreement.rs`) enforces the principle.
   It generates random programs that nest blocks, brackets, calls and interpolations, places a
   line-start `+…` in each, and requires them to parse with no diagnostics. A wrong choice
   either way makes the parser report an error.

**Guarantees affected:** none.
**Consequences:** The lexer's delimiter stack now mirrors exactly where the parser treats
newlines as significant. If the parser gains another newline-insensitive context, the lexer
must push for it, and the property test must generate it.

## ADR-0021 — Hold identity, Pending typestate and the λ-Nolos findings (F1–F10)
**Status:** Accepted; amended by ADR-0022 (Collection type, written `fn` hold names, packed lists)
**Context:** `docs/formal/lambda-nolos.md` §7 found that the rules in `03-type-system.md` are
**unsound** for G2's purpose:
- **F1:** `void` is allowed after a rail call, so `Committed(r) => hold.void(…)` refunds money
  the rail delivered (corpus item 1).
- **F2, F3:** receipts and outcomes are not tied to their hold.

They are **ambiguous** in seven more places (F4–F10). This ADR settles all ten so that M3 can
implement §4–§6.

**Decision:**
1. **Pending state; rail calls borrow (F1, F7).** A rail call on a hold *borrows* it (it is
   not a move) and moves it from `Reserved` to `Pending`. From `Pending`:
   - `post` requires that hold's `Receipt`;
   - `void` requires that hold's `Abort` evidence;
   - `escalate` is always allowed.

   A voluntary `void(reason)` is allowed only from `Reserved`, before any rail call.
2. **Type-level hold identity (F2, F3).** Holds carry a hold name `ι`: `Hold<C, ι>`.
   - `ι` is fresh for every `reserve` (and `hold_funds`, and each part of `split_by`).
   - It is inferred and never written by users.
   - A rail operation on a hold returns `Outcome<T, ι>` with
     `Committed(Receipt<ι>)`, `Aborted(Abort<ι>)`, `Unknown(Probe<ι>)`.
   - `Receipt<ι>` and `Abort<ι>` are **linear**.
   - `post` and `void` check that the evidence's `ι` equals the hold's `ι` (new N0107).
3. **`reserve` can fail (F4).** `wallet.reserve(…)` returns `Result<Hold<C, ι>, Insufficient>`.
4. **Expiry (F5).** The runtime auto-expires only holds that no live flow or pending `defer`
   owns, i.e. holds orphaned by a crash. A hold owned by a program is never changed behind
   its back.
5. **Internal custody (F6).** For `custody = internal`, `Committed` means the rail has
   deposited the funds into our **collection account** (configured per rail).
   `post(receipt)` then returns `Money` drawn from that account.
6. **Conservation (F8).** §9 of `03-type-system.md` uses the corrected formula of
   `lambda-nolos.md` §5.3, plus the Agreement property (§5.4):
   balances + reserved/pending holds + live `Money` + delivered + escalated = initial
   balances + inbound (funds the rails deposited for internal-custody operations).
7. **Failed split assertions (F9).** When the runtime assertion for an unprovable split
   (N0110) fails, the parent hold is escalated atomically, and no parts are created.
8. **`defer` header arguments (F10)** are evaluated, as `@copy` reads, before the block
   captures any linear value. So `until = hold.expiry` reads the hold before it moves.

**Settled points** (needed by the decisions above; (a) as amended at acceptance, (b)–(e) as
proposed):
- **(a) Escalating evidence.** Because `Receipt` and `Abort` are linear, an arm such as
  `Committed(r) => escalate(hold)` would drop `r` (N0102). There is **no implicit
  consumption**: `escalate(hold)` consumes only the hold. To escalate with evidence, write
  `escalate(hold, e)`. The optional second argument is a `Receipt`, `Abort` or `Probe` of the
  same `ι` (checked with N0107), and the escalation record stores it. The grammar allows
  `"escalate" "(" expr [ "," expr ] ")"`.
- **(b) Outcomes without a hold.** `fx::quote(…)` and a flow's own `-> Outcome<T>` are not
  tied to a hold. *Decided:* plain `Outcome<T>` = `Committed(T) | Aborted(Reason) |
  Unknown(Probe)` stays for those. Only rail operations on a hold return `Outcome<T, ι>`.
  `Abort<ι>` exposes `.reason` as an `@copy` read.
- **(c) `?` on `Result`.** *Decided:* `?` also applies to `Result<T, E>`. In a function
  returning `Result<_, E>` it propagates `Err`. In a flow returning a plain `Outcome<_>` it
  becomes `Aborted(e.reason)`. Flows that reserve then return `Result<(), Insufficient>`
  (or `Outcome<_>`) and write `from.reserve(…)?`.
- **(d) The payer-side hold of an internal-custody debit.** `cash_out` and `merchant_pay`
  reserve the *payer's* wallet in our ledger before a `custody = internal` debit. Under
  decision 5 the posted `Money` comes from the collection account, so posting that hold
  would debit the payer twice. An internal-custody operation takes a hold on the rail's
  collection account for the *expected* amount, created by `Rail::expect(amount,
  expires = D)`, and reserves nothing from the payer. `post` turns the deposited amount into
  `Money`; `void` cancels the expectation. The two examples change accordingly. The name
  `expect` was preferred to `collect`: the next line performs the collection
  (`Rail::debit(hold, …)`), and `collect` would read as if it took the money itself.
- **(e) Scope of a failed split assertion.** Escalating only the parent hold leaves the
  flow's other linear values (other holds, `Money`, probes) live, so G3 still fails after an
  assertion failure. *Decided:* the flow stops and the runtime atomically escalates the
  parent hold **and every linear value the flow owns**. A failed `Money` split, which has no
  parent hold, escalates the `Money` itself.

**Guarantees affected:**
- **G2 is strengthened.** Every outcome is handled, *and* each arm can only settle the hold
  that was called, in the way the rail decided.
- **G1/G3 hold on every execution**, not just those without runtime errors: λ-Nolos loses its
  `err` state.
- **G5 is unaffected.**

**Consequences:**
- M3 implements hold names in the type checker (unification of `ι`, like lifetimes with
  elision: an elided `ι` in a parameter is universally quantified, and in a result it is
  fresh).
- The examples change: every `reserve` gains `?` or a `match`, and so do the signatures of
  flows that reserve.
- New code N0107. N0103 covers `void`/`post` in the wrong state, including `Pending`. The
  negative examples in `12-examples.md` include F1, corpus item 1 and N0107.
- `lambda-nolos.md` is updated so that `p2p` still type-checks and corpus item 1 and the F1
  example are rejected.

## ADR-0022 — Review fixes: Collection type, packed holds, erasure, termination, rail honesty
**Status:** Accepted; amended by ADR-0023 (explicit `fn` hold-name parameters withdrawn)
**Context:** An independent review of ADR-0021 and `formal/lambda-nolos.md` found eight issues.
The review also listed mismatches between `03-type-system.md` and the calculus (R1–R7).
These were merged with a separate audit (M1–M7); the mismatches the audit found that the
review did not are kept as M4–M7.

**Decision:**
1. **Two custody types.**
   - `Hold<C,ι>` is outbound: created by `reserve`, `hold_funds` and `split_by`; it has
     `capture`; `post(receipt)` returns `()`.
   - `Collection<C,ι>` is internal custody: created only by `Rail::expect`; it has no
     `capture`; `post(receipt)` returns `Money` from the collection account.
   - Both share the typestate (`Reserved → Pending → …`), evidence and escalation rules.
   - A rail operation's custody follows from its parameter type, so the adapter `custody`
     field must agree with it (new **N0903**).
   - The calculus replaces the custody index `κ` with two type constructors, `Hold[ι,σ]` and
     `Coll[ι,σ]`.
2. **`owed(K)` needs no oracle.** It is the sum of every `Collection` in `Pending` or
   `Escalated`, **regardless of the rail's outcome**. That is what the runtime can compute
   itself. Settlement may sweep only `W(K) − owed(K)`, a conservative bound. Invariant 6
   (`K` covers the *committed* subset) follows, because the committed subset is part of
   `owed(K)`.
3. **Erasure theorem.** On well-typed configurations, the side conditions on `F` in the thread
   rules (`F(ι) = C` for post, `F(ι) = A` for void-with-abort) always hold, because the
   evidence present implies them (invariant 5). So the erased semantics, without those side
   conditions, has exactly the same steps. `F` then appears only where the rail itself
   speaks (call results, status reports), so the runtime needs no oracle.
4. **Lists of holds are existentially packed.**
   - `[Hold<C>]` and `[Collection<C>]` are lists of `∃ι. Hold<C,ι>`.
   - `for x in list { … }` opens a fresh rigid `ι` for `x` in each iteration.
   - Any access to an element other than `for` is an error (new **N0109**): `get`, `first`,
     `last` or similar. The grammar has no `[i]` indexing.
   - Hold-name freshness is **per evaluation**: each runtime execution of `reserve`,
     `expect`, `split_by` or a loop iteration yields a distinct name, even from the same
     source location.
5. **A hold-bound probe is escalated only with its hold:** `escalate(hold, p)`.
   `escalate(p)` alone on a `Probe<ι>` is an error (new **N0108**). Plain `Probe` from an
   outcome without a hold (e.g. `fx::quote`) can still be escalated alone.
6. **Termination.**
   - The calculus gets a termination theorem with an explicit measure: the term size of
     threads plus the arm sizes of `Q` entries, the remaining status-poll budget, then
     `W(K)`, ordered lexicographically.
   - **R-Settle requires `m > 0`**, so settlement cannot loop without effect.
   - Assumption **A2 (fairness):** the runtime eventually processes every deferred entry, by
     resolving or timing out by `until`. This maps real executions onto the finite
     executions of the model.
7. **Typing rules for constants** (`n`, `()`, `w`, `ins`, and the runtime values), each with
   an empty `Δ`, are written out. Lemmas are reordered so each depends only on earlier ones:
   1. additive branches;
   2. copy values carry nothing linear;
   3. substitution;
   4. only three rules touch `K`.
8. **Rail honesty is an explicit assumption.**
   - **A1:** every report a rail makes about an operation (immediate result, callback,
     status) agrees with one fate that never changes once reported as final.
   - Adapters get a flag **`aborts_final`** (default `true`). When `false`, the rail may report
     a failure and later succeed. The runtime then delivers a non-final failure as
     `Unknown(p)`, so the program must reconcile. Reconciliation reports `Aborted` only once
     the adapter's finality condition holds (a final status, or `abort_final_after = D`);
     otherwise the block reaches `Timeout`.
   - If a rail breaks A1 anyway (a success after a final abort), the runtime journals the
     contradiction and escalates it as a reconciliation exception.
   - New simulator fault **`late_success_after_abort`**.

**Also:**
- **Explicit hold-name parameters for helpers.** A `fn` may declare hold-name parameters to
  relate a hold to its evidence or outcome, e.g.
  `fn settle<h>(x: Hold<XAF,h>, o: Outcome<Receipt,h>)`. Written names are rigid inside the
  body and instantiated per call. Elided names keep the ADR-0021 elision rule. Flows (exported
  to the host) cannot declare hold-name parameters. Grammar:
  `fn_decl = "fn" IDENT [ generics ] "(" …`. This amends ADR-0021's "never written by users"
  to "never written by users except as `fn` hold-name parameters".
- **The adapter loader rejects a plain `Outcome` on a hold operation.** An operation with a
  `Hold` or `Collection` parameter must return `Outcome<…, h>` indexed by that parameter's
  hold name (new **N0902**).
- **03-vs-calculus mismatches** (review R1–R7, merged with the audit M1–M7):

  | # | Mismatch | Fix |
  |---|---|---|
  | R1 (= M3) | §9 conservation omits settled `S`; escalated money `X` not explicit | both listed as buckets in §9 and in the calculus `Total` |
  | R2 | §9 says unknown fates end `Escalated`; the calculus says settled after reconciliation *or* escalated | §9 aligned with the calculus |
  | R3 (= M1) | §5 lists `δ(Reserved, expire)` as a program transition | removed; expiry is runtime-only, for unowned holds |
  | R4 (= M2) | `Split` is called terminal but is missing from the accepting states | added to the automaton and the accepting set |
  | R5 | `Capture` not restricted to outbound holds | decision 1: `capture` on `Hold` only |
  | R6 | elision quantifies each hold name separately, so helpers cannot link a hold to its outcome | explicit `fn` hold-name parameters |
  | R7 | nothing stops a hold operation from using plain `Outcome<τ>` | N0902 |
  | M4 | `split` returns `Remainder<C>` in the spec, `Money ⊗ Money` in the calculus | calculus remark: `Remainder` is `Money` restricted to `credit`/`into_money`/`absorb_into` |
  | M5 | `rail::status(probe)` has no calculus rule | T-Status / R-Status |
  | M6 | `@copy` reads have no typing rule | T-Read / R-Read |
  | M7 | 01 §4 allows `escalate(probe)` for a hold-bound probe | decision 5, N0108 |

  Also from the review: typing rules for the constants `n`, `()`, `w` and `ins` with an empty
  `Δ`, and Lemma 4 appearing before Lemma 3 (both covered by decision 7).

**Guarantees affected:** none weakened.
- **G1/G3:** packed lists close a gap in `split_by` loops (indexing could alias or drop
  holds).
- **G2:** A1 makes explicit what agreement depends on, and `aborts_final = false` protects
  rails that break it in the "failed then succeeded" way.
- **Termination** becomes a theorem, under A2.

**Consequences:**
- New codes: N0108, N0109, N0902, N0903.
- The parser accepts `fn` hold-name generics.
- The simulator gains one fault.
- `lambda-nolos.md` changes in every section.
- The examples need no text changes: `Rail::expect` already yields what is now a
  `Collection`. New negative examples cover N0108 and N0109.

## ADR-0023 — Second review: keep surface programs inside λ-Nolos
**Status:** Accepted
**Context:** A second independent review compared the surface language (`01`, `03`, `08`)
with `formal/lambda-nolos.md`. The calculus leaves out functions and lists, which is sound only
if they never carry a `Pending` hold. Nothing in the spec enforced that. The review also found
places where the surface language allows programs the calculus has no rule for, and places
where the documents disagree. Severity: critical (C), high (H), medium (M), low.

**Decision:**
1. **Pending holds stay where they became Pending (C1).**
   - `Hold` or `Collection` in any written type means **`Reserved`**. This covers `fn`
     parameters and results, list elements, tuple and record fields, and `let` annotations.
   - A `Pending` hold cannot be moved, stored, passed or returned. It can only be posted with
     its `Receipt`, voided with its `Abort`, or escalated. That must happen in the body that made
     the rail call, either directly or in the arms of a `defer reconcile` written in that body
     (the block captures it, as today).
   - Hold-bound evidence (`Receipt<ι>`, `Abort<ι>`, `Probe<ι>`, `Outcome<…, ι>`) follows the
     same rule. Without its `Pending` hold, nothing could consume it.
   - Violations are new **N0111**.
   - The calculus may then model functions and lists with `Reserved` holds only, which is what
     §2.6 already does.
2. **No early exit from a loop over a list of holds (H1).** Inside `for` over a list
   containing linear values, `return` and `?` are **N0102**: the elements not yet visited would
   be dropped. The help text says to settle the current element (void or escalate) and move
   any `?` before the loop. The grammar has no `break` or `continue`; if they are added, they
   follow the same rule.
3. **A collection belongs to one rail binding (H2).**
   - The type becomes `Collection<R, C, ι>`, where `R` is the rail binding inferred from
     `R::expect`. Written form: `Collection<Orange_Money, XAF>` (`ι` elided).
   - Passing it to an operation of another binding is new **N0308**. (N0903 is already the
     adapter custody mismatch, and codes are never reused.)
   - The collection account is **per rail binding**, configured in `nolos.toml`
     (`[rails.<Binding>] collection_account = "…"`), not in the adapter. Before this, two
     bindings of `GsmaMM_v1_2` shared one account.
   - `owed`, `committed` and settlement are computed per account `K_R`.
4. **Settlement text (H3).** `08-rails.md` uses `owed(K)` (ADR-0022 decision 2), not
   "committed collections not yet posted".
5. **Flow signatures are Copy (H4).**
   - Flow parameters and results may not contain a linear type (new **N0309**). The host has no
     linearity checker, so a `Money`, hold or piece of evidence crossing the boundary could be
     dropped or duplicated there.
   - A flow that can fail returns **`Result<T, Reason>`** (Copy), never an `Outcome`. A flow
     whose result type contains `Outcome` is N0309 (settled point b).
   - `offline.nolos` passes `Allowance` across the boundary. It stays an M8 example, not
     compiled before M8, until an M8 ADR decides how allowances cross the boundary.
6. **Committed amount ≠ requested amount (M1).** The runtime never delivers such a report as
   `Committed`.
   - It journals the report and opens a reconciliation exception in the `EscalationQueue`.
   - It delivers `Unknown` to the program, and status reports stay `Unknown`, so the program
     reaches `Timeout` and escalates the hold itself.
   - The runtime does not change the program-owned hold (ADR-0021 decision 4).
   - For a `Collection`, `owed(K)` counts the **larger of the expected and the reported
     amount** until a human resolves it (settled point f).
7. **Elided result names (M2).** An elided hold name in a result type is a **fresh rigid name
   at each call**, not an existential.
8. **Evidence is abstract (M3).**
   - `Probe<ι>` never coerces to or unifies with plain `Probe`. Otherwise `escalate(p)` would
     bypass N0108.
   - `Receipt`, `Abort`, `Probe` and `Outcome<…, ι>` have no constructors: only rail
     operations and `status` produce them.
   - Constructing or converting one is new **N0310**.
9. **Time-based abort finality (M4).**
   - An adapter with `aborts_final = false` must declare `abort_final_after = D` (new loader
     code **N0904**).
   - New assumption **A1′**: such a rail never commits more than `D` after reporting a
     failure. The runtime reports `Aborted` only after `D`.
   - A commit after `D` breaks A1′. It is journaled and escalated as a reconciliation
     exception; the program may already have voided.
   - `late_success_after_abort` gains `after = D`, and `08` states the two cases.
10. **`split_by` in the calculus (M5).**
    - New rules T-SplitBy, R-SplitBy and R-SplitBy-Abort.
    - The surface rules the calculus relies on become explicit:
      - `f` is pure (new **N0606**);
      - the element type `T` is Copy, and lists of linear values do not nest (new **N0112**).
    - Conservation gains rows for `hold_funds` (live money to held), `convert` (per-currency
      exchange buckets, like `I`) and `spend` (escrow to live money; placeholder until M8).
11. **Proof completeness (M6).**
    - Every preservation case is written out.
    - New **co-location** lemma: evidence for `ι` lives in the same thread or `Q` entry as
      hold `ι`.
    - New **renaming** lemma: consistent renaming of hold names preserves typing. It is used by
      R-Unpack and per-evaluation freshness.
    - New invariant 7: a hold in `R` has no evidence anywhere.
    - A note that `Δ₁` in T-Reserve and T-Expect is empty (an `Amt` term consumes nothing
      linear), so freshness with respect to `Δ₁` is automatic.
12. **Write-ahead and defer ownership (M7).**
    - The runtime persists the hold's `Pending` state, the idempotency key and the request
      hash **before** sending the rail request, in one transaction. After a crash it resumes by
      status or lookup, never by a new request.
    - Linear values moved into a scheduled `defer` are owned by the scheduler, not the flow. A
      later flow stop (failed split assertion) does not escalate them, and expiry never touches
      them.
13. **Low-severity fixes.**
    - Cross-references corrected (see Consequences).
    - The duplicate `01` §3.4 is removed.
    - One list of the ways `Money` is created.
    - `?` on `Outcome<…, ι>` is new **N0205**: it would drop the `Abort` and leave the hold
      `Pending`.
    - Typestate states an every-state rule: any operation not listed for the current state is
      N0103, including a second rail call on a `Pending` hold.
    - `defer reconcile` requires a finite `until` (new **N0206**); A2 and termination rely on it.
    - Human resolution of an escalated `Collection` (received, or not received) removes it
      from `owed(K)`. New runtime rules in the calculus.
    - Adapter operations declare their `IdemKey` parameter.
    - The unused `T` in `Outcome<T, ι>` is dropped: hold-bound outcomes are `Outcome<ι>`, and
      receipt data are `@copy` fields of `Receipt<ι>`.
    - N0603 also covers `expect` and `hold_funds` inside reconcile.

**Settled points** ((a), (c), (d), (e) as proposed; (b) changed at acceptance; the second
bullet of (b), and (f), approved after acceptance):
- **(a) Explicit `fn` hold-name parameters (ADR-0022).** Their only use was relating a hold to
  its outcome, which C1 now forbids across a call. *Proposed:* withdraw them: remove
  `generics` from `fn_decl` and `Fn` in `02`.
- **(b) Flow results.** `remit` returned a plain `Outcome<()>`, which is linear because of
  `Probe`. *Decided:* flows return `Result<T, Reason>`, which is Copy; a flow whose result type
  contains `Outcome` is N0309. In a flow returning `Result<_, Reason>`:
  - `?` on a plain `Outcome` maps `Aborted(why)` to `Err(why)`; on `Unknown` it is still N0203;
  - `?` on a `Result<_, E>` whose `E` is not `Reason` (e.g. `Insufficient`) propagates
    `Err(e.reason)`. This replaces ADR-0021 point (c)'s "becomes `Aborted(e.reason)`".
    *Approved after acceptance:* without it, `remit`'s `reserve(…)?` would not type-check
    under (b).

  `remit` becomes `-> Result<(), Reason>` and ends in `Ok(())`.
- **(c) N0308 for the other-rail call,** instead of reusing N0903.
- **(d) Collection account configured in `nolos.toml`,** so the grammar (`rail_val` has no
  `STRING`) and the examples stay unchanged.
- **(e) Hold-bound outcomes become `Outcome<ι>`** (adapters write `-> Outcome<h>`), rather than
  `Committed(Receipt<T, ι>)`.
- **(f) `owed(K)` and amount mismatches.** *Approved after acceptance.* When a rail reports a
  commit for `n′ ≠ n` (M1), `owed(K)` counts `max(n, n′)` for that collection until a human
  resolves it. If it counted only `n`, settlement could sweep part of an oversized deposit
  before resolution. The runtime knows `n′` because the rail reported it, so this needs no
  oracle (`formal/lambda-nolos.md` §3.1, Lemma 4; `07`, `08`).

**Guarantees affected:** none weakened.
- **G1:** H4 closes the host boundary; C1 and H1 close function, list and early-exit gaps.
- **G2:** M3, N0205 and N0206.
- **G3:** C1, H1 and M7.
- **G5:** write-ahead (M7).
- **Agreement** gains M1 and A1′ (M4).

**Consequences:**
- New codes: N0111, N0112, N0205, N0206, N0308, N0309, N0310, N0606, N0904.
- Text changes in `00`, `01`, `02`, `03`, `05`, `06`, `07`, `08`, `09`, `10`, `11`, `12` and
  `formal/lambda-nolos.md` (new §9 records this review).
- Canonical examples: `remittance.nolos` returns `Result<(), Reason>` (point b);
  `offline.nolos` is deferred to M8 (H4). No other example changes.
- ADR-0022's explicit hold-name parameters are withdrawn (point a). The parser rejects
  `fn f<h>(…)` with N0020, as it already did for flows.

## ADR-0024 — Model vs. reality: keys, durability, probes, suspense, human resolution
**Status:** Accepted
**Context:** A third review compared λ-Nolos and the spec, as amended by ADR-0023, with how
money actually moves.
The calculus assumed things the spec does not guarantee:
- a flow never crashes between a rail request and its response;
- an idempotency key is used for only one operation;
- every deposit on a collection account matches an expectation;
- escalations end somewhere defined.

It also found leftovers that contradict the current model (`InternalLedger`,
`allowance.spend`, `debit`, the `Money` split rule in `01`).

**Decision:**
1. **C-1, keys bind operations.**
   - The runtime binds each `IdemKey`, on first use, to one operation:
     `(rail, op, hold name, amount, counterparty)`.
   - The same key with a *different* operation is never sent to the rail: it returns
     `Aborted(DuplicateKey)` for the new hold. This is a true abort, because the rail did
     nothing for that hold, so voiding it is safe.
   - The same key with the *same* operation (a host or resume retry) returns the original
     result, or the current status if the original was `Unknown` (open point b).
   - The calculus models keys (a key table `D`), and **A1 is restated per key**: all the
     rail's reports for a key agree with one fate.
   - Each `split_by` part gets a unique `@copy` `id`, and the docs and examples derive keys
     from it: `batch.derive(part.id)`.
2. **H-1, durable flows.**
   - Every flow is a durable state machine split into **segments** at rail calls.
   - A segment's ledger effects form **one atomic ledger transaction**.
   - A **checkpoint** (continuation, linear state, key, hold) is written in that transaction
     *before* each rail request.
   - After a crash the flow **resumes** from its last checkpoint. A pending request is resumed
     by status or lookup, as in ADR-0023 decision 12. Only if the rail has no record of the
     key does the runtime send the request, with the same key; C-1 makes that safe.
   - **Auto-expiry** applies only to `Reserved` holds that were never sent to a rail, and
     what it does to the owning flow is open point (a).
   - The calculus splits the rail call into R-Send (checkpoint, key binding, fate decided)
     and R-Deliver (the report). R-Crash loses an undelivered report, and R-Resume
     re-delivers one from the key table.
   - New theorem: **crash equivalence**. Every execution with crashes ends in the same ledger
     state as one without.
   - The simulator's `crash_after(n)` must restore an equivalent state, which the
     differential tests check.
3. **H-2, probes know their rail.** A probe carries its rail binding. The status call is
   `p.status()`. `R::status(p)` with a probe from another binding is the new error **N0207**
   (N0205 and N0206 belong to ADR-0023).
4. **H-3, unattributed deposits.**
   - A deposit on a collection account `K_R` that matches no `Pending` collection, or
     exceeds it, goes to that binding's **unattributed** suspense bucket `U(K_R)`.
   - `U` is owed and **not settleable**: `free(K_R) = W(K_R) − owed(K_R) − U(K_R)`.
   - Only a human, using rail statements, attributes it (decision 6).
5. **M-2, escalated money.** Escalated `Money` (`X` in the calculus) goes to a durable
   **suspense account**, in the same ledger transaction as the escalation. Like `K`, it is
   not a wallet.
6. **M-1, M-4, human resolution.** An escalation is closed only by a human recording a
   **final rail outcome** with evidence (open point d):
   - an outbound hold with a final **commit** is resolved *delivered* (counted as posted);
   - an outbound hold with a final **abort** is resolved *refunded* (funds back to the
     source wallet);
   - an escalated collection is closed as in ADR-0023: received (its deposit moves from
     `K_R` to a designated account) or not received;
   - escalated money is credited from suspense to a designated account;
   - **attribution** moves `U` to a designated account.
   - Above a configurable amount, closing needs a second approver (maker-checker, settled
     point d).

   A deposit that arrives after a collection was closed goes to `U` (M-4). The calculus gains
   human rules `R-Human-*`, each requiring the final fate. Conservation and Agreement extend
   to them.
7. **M-3, failed split.** 01 is aligned with the calculus: a failed split (of a hold or of
   `Money`) stops the flow and escalates **everything it owns**. Inside a `defer` arm, it
   stops that arm and escalates everything the arm owns (Low).
8. **M-5, no silent discard.** Binding a linear value to `_` (`let _ = m`, a `_` pattern), or
   leaving a linear value as the value of an expression statement (e.g. `c.post(r)` on a
   `Collection`, which returns `Money`), is **N0102**.
9. **M-6:** the `InternalLedger` adapter is removed. Internal transfers are `capture` +
   `credit`.
10. **M-7:** `allowance.spend` and `debit` are removed from `01` until M8. `convert` becomes a
    ledger operation against an **FX desk account** (not a wallet) with an explicit quote:
    `convert(m, quote, round = R) -> Result<(Money<C2,S2>, Money<C1,S1>), (Insufficient, Money<C1,S1>)>`.
    `Err` hands the input `Money` back, so the money stays explicit (settled point c). It
    gets a calculus rule: two currencies and the desk's balance per currency. This replaces
    ADR-0023's per-currency exchange buckets: the desk *is* the exchange bucket, as an
    account.
11. **M-8:** `defer` arms are segmented and checkpointed like flows, and resume after a crash.
12. **Low-severity fixes:**
    - no lists of `Collection` for now (`[Hold<C>]` and `[(T, Hold<C>)]` only);
    - `spend` (ADR-0023's placeholder row) leaves the calculus until M8;
    - a plain `Probe` (from an outcome without a hold) is documented as carrying no money;
    - a `Percent` part in `split` requires `round = R` (N0304);
    - T-Read also reads `Money.amount`;
    - `Account` maps to `Wallet` in the calculus (`credit`, `hold_funds`);
    - every cross-reference is checked;
    - `03` §10 lists every theorem.

**Settled points** ((a), (b), (d) as proposed, (d) extended; (c) changed at acceptance; (e)
and (f) approved after acceptance):
- **(a) Expiry of a never-sent hold owned by a suspended flow.** Expiry is atomic with
  **aborting that flow**. The hold returns to its wallet (safe: no rail was ever asked),
  everything else the flow owns is escalated, and the flow is not resumed. Values owned by a
  scheduled `defer` are not the flow's (ADR-0023) and are untouched.
- **(b) Retry of a key whose original result was `Unknown`.** The retry returns the rail's
  current status for that key: `Committed` or `Aborted` if final by then, else `Unknown` with
  the same probe binding.
- **(c) FX desk liquidity.** `convert` returns
  `Result<(Money<C2,S2>, Money<C1,S1>), (Insufficient, Money<C1,S1>)>`. On `Err` the input
  `Money` comes back explicitly, next to the reason, and must be used (linear), so nothing is
  lost or hidden.
- **(d) Evidence for closing an escalation.** A final rail status for the key (fetched by the
  runtime), or a rail statement line referencing the key, stored in the escalation record with
  the human's identity. A close without either is refused.
  - **Maker-checker (added at acceptance).** Optionally, above a configured amount per
    currency (`nolos.toml`: `[escalation] second_approver_above = { XAF = "1000000 XAF" }`),
    closing an escalation needs a **second approver** different from the first. Both
    identities are stored. Below the amount, or when the setting is absent, one approver
    suffices.

- **(e) Assumption A3, finite environment** (*approved after acceptance*). Environment
  events are finite in any execution: crashes, deposits nobody expected, and human actions.
  The termination theorem of `formal/lambda-nolos.md` §5.4 is stated under A3. Without it the
  theorem would be false: a rail that deposits forever, or a runtime that crashes forever,
  makes no execution terminate.
- **(f) Simulator faults `excess_deposit` and `reuse_key`** (*approved after acceptance*).
  `excess_deposit(n)` exercises decision 4: the excess goes to `U(K)` and is never settled.
  `reuse_key` exercises decision 1: a key reused for a different operation is never sent and
  returns `Aborted(DuplicateKey)`. Both are listed in `08-rails.md` §3 and `10-testing.md`.

**Guarantees affected:** none weakened.
- Conservation gains the buckets `U` (unattributed) and suspense (replacing `X`), plus human
  rules that move between buckets.
- Agreement extends to human resolutions.
- Crash equivalence lifts every theorem to executions with crashes.
- G5 (idempotency) gets a runtime meaning and a calculus model.

**Consequences:**
- `payroll.nolos` changes to `part.id`.
- The roadmap's M3 adapter list drops `InternalLedger`.
- `offline.nolos` stays an M8 example (as in ADR-0023), while `01` drops allowances until
  then.
- One new code, N0207.
- The calculus changes substantially: keys, send/deliver, crash/resume, human rules, `U`,
  suspense, `convert`.

## ADR-0025 — Runtime layer: invocations, resume without resend, deposits, per-record suspense
**Status:** Accepted
**Context:** A narrow review of ADR-0024 found gaps between the calculus and the runtime it
promises:
- host retries were deduplicated per rail key, so a retried flow still re-ran its ledger
  effects;
- a resume could resend a request the rail had already received, if the rail's lookup said
  "not found" too early;
- a collection's deposit was inferred from the rail's report, so excess money existed both in
  the collection and in `U`;
- `defer` arms ran their first segment outside the `defers` row's transaction;
- human evidence was not tied to a hold, and suspense money was released in arbitrary amounts.

The `07` schema no longer matched the model.

**Decision:**
1. **C1, host retries are deduplicated per flow invocation.**
   - The host starts a flow with an **invocation id**. The runtime records the invocation
     (id, flow, argument hash) in the transaction of the flow's first segment, and its result
     when it ends.
   - A retry with the same id **never re-runs the flow**: it returns the recorded result, or
     awaits it if the flow is still running.
   - The same id with different arguments is refused to the host (`InvocationMismatch`),
     and the flow is not run (settled point d).
   - A rail key then binds `(rail binding, key) → hold id`. Since a hold makes at most one
     rail call (N0103), the hold fixes the operation, amount and counterparty.
   - "A host retry" is removed from `01` §7: the only same-operation reuse of a key is a
     resume after a crash. `idem_keys` stores the hold id.
2. **H1, a resume never resends.**
   - After a crash, a request whose checkpoint was written is resumed **only by lookup or
     status**, never by sending it again. This holds even if the request was never
     transmitted.
   - A lookup that finds nothing is `Unknown`. Once the adapter's `not_found_final_after`
     has elapsed since the checkpoint, "not found" is final: the rail never received the
     request and never will (assumption **A4**). That is reported as `Unknown`, and the
     program reaches `Timeout` and escalates. A human then resolves it with "never sent"
     evidence (decision 9).
   - Adapters must declare, per operation, a **key-addressable `lookup`**, and per adapter
     `not_found_final_after = D` and `idempotency_retention = D`. The loader rejects an
     adapter without them: **N0905** (no key lookup on an operation) and **N0906** (no
     `not_found_final_after` or `idempotency_retention`).
   - A reconciliation of a request older than `idempotency_retention` reaches `Timeout`: the
     runtime clamps `until` to `sent_at + idempotency_retention`, because the rail's answers
     about the key stop meaning anything after that (settled point c).
   - A rail's **duplicate-key rejection** (e.g. GSMA `idempotency = reject`) means the rail
     has the key. It is delivered as `Unknown`, never `Aborted`, and the program reconciles.
     `Aborted(DuplicateKey)` stays reserved for the runtime's own refusal (ADR-0024 decision
     1), which never reaches the rail.
3. **H2, excess lives only in `U`.**
   - A collection counts at most its **expected amount**. A deposit for it is split: up to
     what is still expected goes to the collection's recorded deposit `dep(ι)`, and the rest
     goes to `U(K)` as its own record.
   - `owed(K)` therefore counts the expected amount `n`; ADR-0023's `max(n, n′)` is no
     longer needed.
   - Each deposit (rail reference) and each statement line justifies **at most one**
     resolution. This is a unique constraint in the schema.
4. **H3, defer arms never re-run.**
   - The first segment of an arm commits in the **same transaction** that advances the
     `defers` row (state `running`, the arm chosen, segment index 1).
   - Every checkpoint stores its **segment index**.
   - A resumed arm continues from its last checkpoint. It is never started again from its
     beginning. This replaces `07` §3 step 3 ("runs the arm and marks the row done in one
     transaction"), which is impossible for an arm that makes rail calls.
5. **H4, deposits are events, separate from reports.**
   - The runtime records `Deposit(rail binding, rail ref, amount)` events, from callbacks,
     statement imports or account notifications, separately from outcome reports.
   - **Only deposits credit `K`.** A report never moves money.
   - A collection is delivered `Committed` only when the report says committed **and** its
     recorded deposit equals the expected amount. Otherwise it is `Unknown` until both
     agree, or until `Timeout` (settled point b).
   - A human "received" moves the **recorded** deposit `dep(ι)` (runtime-known), not an
     amount read from rail records.
   - Any mismatch between deposit and report (a deposit with an abort report, a commit
     without a deposit by `until`, a short or long deposit) is escalated as a reconciliation
     exception.
6. **H5, evidence names its key and hold.**
   - Evidence for closing an escalation must reference `(key, hold)`, with the key bound to
     that hold in `idem_keys`.
   - A hold aborted with `Aborted(DuplicateKey)` has no bound key: the key's evidence belongs
     to another hold. It resolves **only as refunded**.
7. **H6, suspense and unattributed money are per record.**
   - Each escalation of `Money` creates a **suspense record** (currency, amount, origin).
   - Each unattributed deposit, or excess part of a deposit, creates an **unattributed
     record** (binding, currency, amount, rail ref).
   - A record is released **in full**, never in part, to a **destination set by policy** in
     `nolos.toml` (per record kind and currency), not chosen by the approver (settled point e).
   - The maker-checker threshold applies **per record**, so splitting cannot avoid it.
8. **M1, more evidence kinds and partial delivery.** Besides a final rail status and a
   statement line, evidence may be:
   - **"never sent"**: a final "not found" lookup per decision 2, or the runtime's own record
     of an `Aborted(DuplicateKey)`. It allows only *refunded* or *not received*.
   - **"internal origin"**: for a suspense record whose money came from our own ledger
     (capture, convert, merge), the journal entries showing that origin. No rail outcome
     exists for such money.
   - **Partial delivery**: an outbound hold whose rail committed `n′ < n` resolves as
     delivered `n′` and refunded `n − n′`. A commit above `n` is resolved as delivered `n`,
     and the excess is journaled as a rail dispute: it is not money of our ledger.
9. **M2, finality uses the runtime's rule.** Evidence of a final outcome must be final under
   the same rule the rail-report checker uses:
   - `aborts_final`;
   - `abort_final_after`;
   - the amount match (ADR-0023);
   - `not_found_final_after`.

   A raw `"failed"` status from a rail with `aborts_final = false`, before `abort_final_after`
   has elapsed, is not evidence.
10. **M3, the `07` schema is rewritten.** The rewrite adds:
    - the `flows` (invocations) and `checkpoints` tables;
    - the binding and hold id in `idem_keys`, with key `(binding, key)`;
    - the key and binding on `holds`;
    - `deposits`, with unique `(binding, rail_ref)`;
    - per-record `suspense` and `unattributed`;
    - evidence (kind, reference, unique) and both approvers on `escalations`;
    - an account `kind` (`wallet`, `collection`, `suspense`, `fx_desk`, `designated`).
11. **M4, `Quote` is affine and single-use** (*changed at acceptance*: affine, not linear).
    - A quote carries an **expiry** and a **maximum amount**:
      `fx::quote(C1, C2, valid = D, max = Amount<C1>)`.
    - `Quote` is the first **affine** type: used **at most once**, and it may be dropped
      unused (weakening allowed, contraction not). A quote holds no money, so dropping it
      loses nothing; using it twice would let one rate convert twice. A second use is N0104.
      There is no `quote.cancel()`.
    - `convert` consumes it in both branches.
    - `convert` returns `Err` with the input `Money` when the desk lacks `C2`, when the quote
      has expired, or when the amount is above its maximum (settled point a).
    - `quote.apply(a, round = R)` remains a `@copy` read.
12. **Low-severity fixes.**
    - **Per-currency accounts:** `K` and `Z` are per currency. The calculus writes
      `K_{ρ,c}`, `Z_c` and `U(ρ, c)`. At runtime, a binding's collection account in
      `nolos.toml` names one sub-account per currency.
    - **Lemma 2:** the copy values are `n`, `()`, `w`, `ins` **and keys `k`**. Quotes are no
      longer copy (decision 11); being affine, they also carry no money.
    - **Crash equivalence holds up to renaming:** `dur(C_n) = π(dur(C′_m))` for a bijection
      `π` on hold names (Lemma 6). The simulator compares runs modulo generated ids.
    - **An abort invalidates the thread's checkpoints:** R-Expire-Abort, R-Split-Abort and
      R-SplitBy-Abort delete the stopped thread's checkpoints in the same transaction, so a
      later resume cannot revive it.

**Settled points** (all as recommended):
- **(a) `convert`'s error type.** Keep `(Insufficient, Money<C1,S1>)` and distinguish the
  three causes by `.reason` (`fx_desk_short`, `quote_expired`, `quote_max_exceeded`).
  `Insufficient` already has `.reason`, `.requested` and `.available`, so ADR-0024's settled
  point (c) keeps its shape.
- **(b) Report before deposit.** A `Committed` report for a collection whose deposit has not
  arrived is delivered as `Unknown`. The program's reconcile block receives `Committed` once
  the deposit is recorded, or reaches `Timeout`. There is no separate grace setting:
  `until` is the grace.
- **(c) Retention.** Clamp `until` at run time (decision 2) rather than reject statically,
  because `until` is usually a run-time value (`hold.expiry`). Each clamp is journaled.
- **(d) Same invocation id, different arguments.** Refused (`InvocationMismatch`), never
  treated as a new invocation.
- **(e) Policy destinations.** `[escalation.destinations]` in `nolos.toml`, keyed by record
  kind (`suspense`, `unattributed`, `refund_failed`) and currency. A record whose kind has no
  destination cannot be released, and config validation reports it.

**Guarantees affected:** none weakened. The changes to each guarantee:
- **Conservation:**
  - `K`, `Z` and `U` become per currency;
  - deposits become events (R-Deposit);
  - releases move whole records;
  - partial delivery splits a hold into delivered and refunded.
- **Agreement:**
  - gains A4 (honest "not found");
  - evidence must name `(key, hold)`;
  - a duplicate-key hold can only be refunded.
- **Crash equivalence:** holds up to renaming, and now without any resend.
- **G5 (idempotency):** gains flow-level deduplication.

**Consequences:**
- Two new codes: N0905 and N0906.
- The adapters in `08` gain `lookup`, `not_found_final_after` and `idempotency_retention`.
- `remittance.nolos` passes `max = usd`; an unused quote on its early return is dropped
  (affine).
- `03` §2.3 gains the affine kind.
- The calculus gains:
  - the fate `N` (never received);
  - R-Deposit, replacing deposits inside R-Send;
  - per-record `Z` and `U`;
  - affine entries in `Δ` for quotes: T-Weaken-Aff (weakening for affine types only, no
    contraction);
  - R-Human-Partial;
  - per-currency accounts.

## ADR-0026 — Name resolution: namespaces, prelude, modules, visibility, N0105
**Status:** Accepted
**Context:** M3 starts with name resolution (`03-type-system.md` §1). The spec lists the
scopes but leaves open what the resolver needs to decide:
- **Undeclared names in the examples.** `revenue`, `fees`, `fx_dust` and `payout_pool` (house
  accounts), `sms`, `sum`, `split`, `convert`, `Ok`, `Err`, the types `Sender`, `MerchantCode`
  and `Pin`, the rounding modes in `round = up`, and `simulate`, `ledger`, `test_customer` and
  the fault names in `tests.nolos`.
- **Imports.** `tests.nolos` uses `cash_out` and `Orange_Money` from another file with no
  import. `import rails::gsma` acts as a glob (its adapters are used bare), while `import fx`
  acts as a qualifier (`fx::quote`).
- **N0003** ("private to module") cannot occur: the grammar has no visibility.
- **N0105** ("shadowing a *live linear* binding") needs a binding's kind and whether it was
  moved, which are not known until type checking and the linearity dataflow.
- **Session step bodies** use `customer`, `merchant`, `amount` and `key`, which nothing binds.

**Decision:**
1. **Two namespaces.**
   - **Types:** `type` declarations, generic parameters and prelude types.
   - **Values:** flows, fns, rail bindings, tariffs, sessions, enum variants, house accounts,
     module aliases, params and locals.

   The same name may be both a type and a value (e.g. `type Employee` and a param
   `employee`, or a hypothetical value `Employee`). A path head in an expression (`X::y`)
   is looked up among values first (rail bindings, module aliases), then types
   (`IdemKey::from`). A path head in a type position is looked up among types, then module
   aliases.
2. **Scopes**, innermost first, as `03` §1:
   1. block-local `let`s;
   2. pattern bindings of `match`, `defer` and `for`, and lambda parameters;
   3. `flow`/`fn` parameters;
   4. imports;
   5. the module's items, house accounts included (decision 5);
   6. the prelude.

   An inner name hides an outer one. Within one block, a later `let` may rebind a name
   (shadowing, decision 9).
3. **Enum variants** are bare names in the module's value namespace, like the prelude's
   `Committed`. They may also be written `Enum::Variant`. Two variants with one name in one
   module are N0002.
4. **The prelude** (types and values every module sees) is listed in `01` §2.1, new:
   - **Types:**
     - `Int`, `Decimal`, `Bool`, `String`, `Duration`, `Percent`, `Msisdn`, `Currency`,
       `Reason`, `Insufficient`;
     - `Amount`, `Money`, `Remainder`, `Hold`, `Collection`, `IdemKey`, `Quote`;
     - `Receipt`, `Abort`, `Probe`, `Outcome`, `Result`, `Option`;
     - the handles `Wallet`, `Account`, `Customer`, `Merchant`, `Agent`, `Device`,
       `CollectionAccount` and **`Sender`** (new handle, used by `remittance.nolos`);
     - the session input types **`MerchantCode`** (Copy) and **`Pin`** (secret, settled
       point b);
     - the **currency codes** of the currency table (`XAF`, `USD`, …), as type arguments
       (`Amount<XAF, 0>`) and as values (`fx::quote(USD, XAF, …)`). They have the lowest
       priority, so any declared name hides them.
   - **Values:**
     - `Committed`, `Aborted`, `Unknown`, `Ok`, `Err`, `Some` and `None`;
     - `split`, `convert`, `sum` and `sms`;
     - `Timeout`, only inside reconcile arms (else N0001, `01` §6);
     - `assert`, only in `@test` fns (else N0702).
   - **Test prelude**, only inside `@test` fns: `simulate`, `ledger`, the fault constructors
     of `08` §3 (`ok`, `fail`, `timeout`, `late_success`, …), and the fixtures
     `test_customer`, `test_agent`, `test_merchant` and `test_wallet`, which the simulator
     creates. Elsewhere they are N0001.
   - **Rounding modes** `up`, `down`, `half_up` and `half_even` are resolved only as the
     value of a `round = …` argument. A bare identifier there is looked up among rounding
     modes alone, so a local named `up` cannot capture it.
5. **House accounts are declared in source** (*changed at acceptance*).
   - A module-level item `account revenue: Account<XAF>` declares a house account. `account`
     becomes a reserved keyword and an item keyword (`02` §2.2, §3). The grammar adds
     `account_decl = "account" IDENT ":" type ;`.
   - An account is a value in its module's namespace, public like other non-`fn` items.
     Account names are **unique in the package**, because `nolos.toml` keys them by name:
     the same name declared in two modules is N0002.
   - `nolos.toml` only **maps** declared names to ledger ids:
     `[accounts] revenue = "acct:revenue"`.
   - Using an undeclared name is N0001 at compile time.
   - A declaration with no `[accounts]` entry is **N0907**, and an entry with no declaration
     is **N0908**. Both are build errors, reported by `nolos check` and `nolos build`
     whenever the package has a `nolos.toml`. `nolos build` requires one.
   - The examples declare `revenue`, `fees`, `fx_dust` and `payout_pool` where they use
     them, and `examples/` gains a `nolos.toml`. Spec prose that used `account` as a
     variable (`account.credit(m)`) now says `acct`.
6. **Modules and imports.**
   - A module is a file. Its path is the file's path relative to the package root (the
     directory of `nolos.toml`), with `/` written `::` and the extension dropped:
     `examples/cash_out.nolos` is `cash_out`.
   - `import a::b` resolves `a::b` to a module or to an item of a module. It binds the last
     segment (or the `as` alias):
     - for a **module**, the alias qualifies its items (`fx::quote`);
     - for an **item**, the alias names that item (`import cash_out::cash_out`).
   - **Built-in packages:** `fx` (exporting `quote`) and the rail packages `rails::gsma`,
     `rails::mojaloop` and `rails::aggregator`.
   - **Adapters.** In `rail X : A`, an unqualified `A` is looked up among the adapters of the
     rail packages the module imports; `rail X : gsma::GsmaMM_v1_2` also works. That is the
     only place adapters are named, so `import rails::gsma` needs no glob.
   - An unresolved import is N0001 at the import. Two imports binding one alias, or an alias
     equal to a module item, are N0002.
   - `tests.nolos` gains `import cash_out::cash_out` and `import cash_out::Orange_Money`.
7. **Visibility (N0003).** A `fn` is **private to its module**: `fn`s are helpers, which
   `01` §1 already keeps from the host. Flows, types, rail bindings, tariffs and sessions are
   public to other modules of the package. Importing or naming another module's `fn` is
   N0003. There is no `pub` keyword (open point c).
8. **N0002, defined more than once.** It applies to:
   - two items of one namespace in a module;
   - two params of one flow or fn;
   - two bindings of one name in one pattern (`let (x, x) = …`);
   - two fields of one record, two variants of one enum (decision 3), two generic parameters
     of one declaration, or two steps of one session;
   - import aliases (decision 6).

   A later `let` with the same name in a block is shadowing, not N0002.
9. **`Pin` is a secret type** (*settled point b, changed at acceptance*).
   - A `Pin` has no `Display` and cannot be interpolated into a string.
   - It is never journaled: an `@audit` journal entry omits it.
   - It has no equality (`==`, `!=`).
   - It cannot be a record field.
   - Only an operation that declares a `Pin` parameter may consume it.

   A violation is the new code **N0311** (typeck). `MerchantCode` is an ordinary Copy type.
   The negative test for interpolation is written now, as a **pending** test: it must
   report N0311 once the type checker exists. It turns into a failure as soon as the
   roadmap's type-checker item is ticked without it.
10. **N0105 moves to the linearity check.**
   - The resolver records every shadowing in the HIR (each local knows the local it hides).
   - **nolos-check** reports N0105 when the hidden binding is linear and live (`Unmoved` or
     `MaybeMoved`) at the shadowing point. A shadowed binding that was already moved is fine:
     nothing is dropped.
   - `03` §1 and the `09` phase column change from *resolve* to *linearity*. Its test is
     added with the linearity check (M3, G1).
11. **Not resolved here:**
    - methods and fields (`x.f`, `x.f()`), because they are type-directed (nolos-typeck);
    - the tail of a path after its head (`Switch::transfer`, `IdemKey::from`), which the
      typeck and the rails loader resolve against the binding's adapter or the type;
    - named-argument names (`expires =`, `every =`), which are matched against the callee;
    - annotations;
    - **session step bodies**, until sessions get their own ADR at M5 (settled point a).
      Step result types are resolved. Each step body is reported by the new note
      **N0004** ("not checked until M5"), so the gap shows in every `nolos check` run. A
      test fails as soon as any M5 roadmap item is ticked while N0004 is still reported.

**Settled points:**
- **(a) Session step bodies** stay unresolved until M5, with the N0004 note and the
  tripwire test of decision 11 (*changed at acceptance*).
- **(b) `MerchantCode` and `Pin`** are prelude types. `MerchantCode` is Copy. `Pin` is
  secret, as decision 9 says (*changed at acceptance*).
- **(c) Visibility:** `fn` is private, and there is no `pub` (as proposed).
- **(d) `offline.nolos`** is skipped by `nolos check` tests until **M8**, because of
  **ADR-0023 H4**: its flows take and return the linear `Allowance`, and flow signatures must
  be Copy (N0309). `Allowance` itself returns at M8 with its own ADR (ADR-0024). The skip
  cites both, as proposed.

**Approved after acceptance:**
- **(e) Currency codes cannot be bound.** A local, parameter, lambda parameter, item, variant,
  generic parameter or import alias whose name is an ISO 4217 currency code is **N0005**.
  So currency names can never be shadowed: `XAF` always means the currency. `let USD = …`
  parses as a variant pattern (ADR-0015) and is reported as N0005, not N0001.
- **(f) A malformed `nolos.toml` is a diagnostic**, **N0909**. That covers invalid TOML and an
  `[accounts]` that is not a table of strings. It is reported at the offending span, and the
  rest of the package is not checked until it is fixed.
- **(g) `Pin` is affine** (at most once, may be dropped). With N0311, a PIN can therefore
  reach at most one operation that declares a `Pin` parameter. Passing one PIN to two
  operations is N0101. The test is pending in `tests/check/pending/` until the linearity
  check exists.
- **(h) Function types are Copy**, because no closure captures a linear value. Revisit this
  if closures are added.

**Guarantees affected:** none weakened. Resolution is a prerequisite for G1–G5. N0105 is
checked where its condition (linear, live) is decidable. A `Pin` cannot leak through
strings, journals, comparisons or records.

**Consequences:**
- Changes to:
  - `01`: §1 (accounts, modules), the new §2.1 prelude, the new §2.2 `Pin`, §6, and
    `account` → `acct` in prose;
  - `02`: the `account` keyword, `account_decl`, `import` semantics;
  - `03` §1;
  - `04` §6 (`[accounts]`);
  - `09`: N0105's phase and the new codes;
  - `12` and `examples/`: account declarations, the `tests.nolos` imports, a `nolos.toml`,
    and a negative example for N0311.
- New codes: N0004 (note), N0005, N0311, N0907, N0908, N0909.

## ADR-0027 — Type checker: built-in signatures, operator rules and general type errors
**Status:** Accepted
**Context:** M3's type checker (`03-type-system.md` §2) needs a signature for every method,
field and built-in that programs use. The spec gives most only in prose (`01` §3, §5) or not
at all:
- **Handle fields** (`c.msisdn`, `m.wallet`, `m.name`, `a.float`, `s.wallet`) and the
  methods of `Wallet`, `Account`, `IdemKey`, lists and `Probe` are not specified.
- **`Hold<C,ι>` has no scale**, yet `capture()` returns `Money<C,S>`.
- **`hold.expiry`** is passed as `until =`, which takes "a Duration or an instant", but there
  is no instant type.
- **`Account<XAF>`** (ADR-0026) has a currency, while `Handle(Account)` in §2.1 does not.
- **`a * n` with `n: Decimal`** "requires `round = R`", which a binary operator cannot take.
- **`a - b`** must be "provably `a >= b`", and the spec does not say what counts as a proof.
- **There are no codes for ordinary type errors:** a mismatch, an unknown method, a wrong
  argument count, or a type that cannot be inferred. N0301–N0306 cover only money rules.
- **The test prelude** (`simulate`, `sim.balance`) has no types. `tests.nolos` is an M4
  example.
- **Rail operations** need adapter signatures, and the adapter loader arrives at M4.

**Decision:**
1. **Output.** `nolos-typeck` produces, per body:
   - the type of every expression, pattern and local;
   - for each field or method access, whether it is a **read** (`@copy`, or a Copy value) or a
     **move**, for the MIR builder.

   It consumes only HIR and `nolos-types`, never the AST (rule 7).
2. **Literals.**
   - `42` is `Int`, `1.5` is `Decimal`, `1.5%` is `Percent`, `30s` is `Duration`,
     `+237…` is `Msisdn`, `true` is `Bool`, and a string is `String`.
   - `5000 XAF` is `Amount<XAF, default_scale(XAF)>`.
   - A `Size` literal (`182 chars`) is valid only in a session header.
   - A string literal also checks against `Reason`, so `void("failed")` works.
   - Interpolation needs `Display`, which every Copy type except `Pin` has (N0311).
3. **New general codes** (N03xx, typeck):
   - **N0312** mismatched types: expected `{a}`, found `{b}`. It also covers "not callable" and
     a non-`Bool` condition.
   - **N0313** no method, field or rail operation `{x}` on `{ty}`.
   - **N0314** wrong arguments to `{f}`: a count, or a missing, unknown or duplicate named
     argument.
   - **N0315** the type of `{e}` cannot be inferred; annotate it. This covers `[]` with no
     expected type, and a lambda outside check mode.
4. **Scales of holds.** A hold or collection always has its currency's **default scale**.
   `reserve`, `hold_funds` and `R::expect` take an `Amount<C, default_scale(C)>` (N0302
   otherwise), so `capture()` and a collection's `post` return `Money<C, default_scale(C)>`.
   `Hold<C>` stays one-argument in source.
5. **A new prelude type `Instant`** (Copy) for points in time. `hold.expiry: Instant`.
   `until =` takes `Duration` or `Instant`; `expires =`, `every =` and `valid =` take
   `Duration`.
6. **`Account<C>` has a currency**, so `credit` checks it (N0301). `Wallet` is
   multi-currency: `reserve` on a currency the wallet does not hold is a runtime
   `Insufficient`. In `03` §2.1, `Handle(Account)` becomes `Account<C>`.
7. **Amount operators** (`01` §3.2), by operand types:
   - `Amount + Amount`: the same `C` (N0301) and `S` (N0302).
   - `Amount - Amount`: **N0305 unless both operands are literals, or sums of literals, and
     the left one is not smaller**. Otherwise use `a.checked_sub(b) -> Option<Amount>`.
   - `Amount * Int`.
   - `Amount * Decimal`, and any `Amount / x`: always **N0304**. The help points to
     `a.times(d, round = R)` and `a.divided_by(n, round = R)`, two new methods.
   - `Amount * Amount`, `Money * Money` and `Money * Amount`: **N0306**.
   - An `Amount` combined with a bare `Int` or `Decimal` in `+`, `-`, comparison or a call
     argument expecting an `Amount`: **N0303**.
   - Comparisons need the same `C` and `S`.
   - `Int` and `Decimal` arithmetic is as usual, with no implicit conversion between them.
     `Decimal / Decimal` is allowed (it is not money).
   - Anything else is N0312.
8. **Money operators** (`01` §3.3):
   - `Money + Money` is a merge (same `C`, `S`).
   - Every other arithmetic on `Money` is N0306 (`*`), or N0312.
   - Comparison of `Money` is N0312: compare `.amount`, which is a read.
9. **The built-in signatures** are listed in `01`'s new §3.6, "Standard signatures" (`C`, `S`
   inferred; `D` = `default_scale(C)`):

   | Receiver or function | Member | Type |
   |---|---|---|
   | `Wallet` | `reserve(a: Amount<C,D>, expires: Duration)` | `Result<Hold<C>, Insufficient>` |
   | `Wallet`, `Account<C>` | `credit(m: Money<C,S> \| Remainder<C>)` | `()` |
   | `Account<C>` | `hold_funds(m: Money<C,D>, expires: Duration)` | `Hold<C>` |
   | `Hold<C,ι>` | `post(r: Receipt<ι>)` | `()` |
   | `Collection<R,C,ι>` | `post(r: Receipt<ι>)` | `Money<C,D>` |
   | both | `void(why: Abort<ι>)`, `void(reason: Reason)` | `()` |
   | `Hold<C,ι>` | `capture()` | `Money<C,D>` |
   | `Hold<C,ι>` | `split_by(xs: [T], f: T -> Amount<C,D>)`, `T` Copy | `[(T, Hold<C>)]` |
   | both | `.amount: Amount<C,D>`, `.expiry: Instant` (`@copy`); `Hold` from `split_by` also `.id: Int` (`@copy`) | |
   | `Money<C,S>` | `.amount: Amount<C,S>` (`@copy`) | |
   | `Remainder<C>` | `into_money()` | `Money<C,D>` |
   | `Remainder<C>` | `absorb_into(acct: Account<C>)` | `()` |
   | `Amount<C,S>` | `percent(p: Percent, round)` | `Amount<C,S>` |
   | `Amount<C,S>` | `checked_sub(b)` | `Option<Amount<C,S>>` |
   | `Amount<C,S>` | `times(d: Decimal, round)`, `divided_by(n: Int, round)` | `Amount<C,S>` |
   | `Quote<C1,C2>` | `apply(a: Amount<C1,S1>, round)` | `Amount<C2, default_scale(C2)>` |
   | `Quote<C1,C2>` | `.expiry: Instant`, `.max: Amount<C1,·>` (`@copy`) | |
   | `IdemKey` | `IdemKey::from(x)`, `IdemKey::new()`, `k.derive(x)`, `x` Copy | `IdemKey` |
   | `Probe<ι>` / `Probe` | `status()` | `Outcome<ι>` / `Outcome<T>` |
   | `[T]` | `map(f: T -> U)` | `[U]` |
   | `[T]` | `len()` | `Int` |
   | | `split(m: Money<C,S>, parts: [Amount<C,S> \| Percent], round?)` | `(Money<C,S>, …, Remainder<C>)`, one `Money` per part |
   | | `convert(m, q: Quote<C1,C2>, round)` | as `01` §3.3 |
   | | `sum(xs: [Amount<C,S>])` | `Amount<C,S>` |
   | | `sms(to: Msisdn, text: String)` | `()` |
   | `fx` | `quote(from, to, valid: Duration, max: Amount<C1,S>)`, `from` and `to` currency codes | `Outcome<Quote<C1,C2>>` |
   | `R` (rail binding) | `R::expect(a: Amount<C,D>, expires: Duration)` | `Collection<R,C>` |
   | `R` | `R::collection` | `CollectionAccount` |
   | `R` | `R::op(…)`, from the adapter table below | `Outcome<ι>` |

   - **Handle fields** (`@copy`):
     - `Customer { msisdn: Msisdn }`;
     - `Merchant { msisdn: Msisdn, wallet: Wallet, name: String }`;
     - `Agent { msisdn: Msisdn, float: Wallet }`;
     - `Sender { msisdn: Msisdn, wallet: Wallet }`.

     `Device` and `CollectionAccount` have none.
   - **`Receipt<ι>`** has `@copy` fields `.reference: String` and `.amount: Amount<C,D>`.
     **`Abort<ι>`** has `.reason: Reason`. **`Insufficient`** has `.reason`, `.requested` and
     `.available`.
   - **The adapter table** is built in until the M4 loader replaces it. It mirrors `08` §1:
     - `GsmaMM_v1_2`: `debit(c: Collection, payer: Msisdn, key: IdemKey)` and
       `credit(h: Hold, to: Msisdn, key: IdemKey)`;
     - `Mojaloop_FSPIOP_v1_1`: `transfer(h: Hold, payee: Msisdn, key: IdemKey)`;
     - `Aggregator_Generic` has no operations until M4: using one is N0313.
   - A **tariff** is a function from its input to its output type. Its rows' money literals
     must match its currency (N0301) and scale (N0302).
10. **Fields of user records.** Reading a field of a Copy record, or an `@copy` field, is a
    read. Reading any other field of a non-Copy record moves the whole record: there are no
    partial moves.
11. **`?`, `match`, `if`, `defer`, `escalate`** follow `01` §4–§6:
    - `if` needs a `Bool` (N0312); without `else` it is `()`.
    - Arms unify with the first arm's type, or with the expected type.
    - `defer`: `probe` is a `Probe<ι>` or `Probe`. The arms bind `Receipt<ι>` and `Abort<ι>`.
      The defer has type `()`.
    - `escalate(v [, e])` has type `()`, and `e` must belong to `v`'s hold.
    - Hold names unify as `03` §2.2 says, and a mismatch is N0107. This is reported here,
      because a skipped check would silently accept the mismatch.
12. **The test prelude is not type-checked until M4**, like session bodies until M5. An
    expression typed through a test-prelude value has an unchecked type. Each `@test` fn
    using one gets the note **N0006**, and a test fails once an M4 box is ticked while N0006
    remains.
13. **Scope.** This ADR covers N0301–N0306, N0107 and the new N0312–N0315. N0307–N0311 are the
    rest of the roadmap item, and the item is ticked only when they are done too. Ticking it
    turns the pending N0311 test into a failure.
14. **Test layout.** `tests/check/ok` and `err` are renamed `pass` and `fail`, the names in
    the request and in `10-testing.md`'s original plan. The snapshots are renamed with them.

**Settled points** (all as recommended):
- **(a)** Subtraction is provable only for literals, or sums of literals, with the left side
  not smaller. Anything else is N0305 (use `checked_sub`).
- **(b)** `times(d, round = R)` and `divided_by(n, round = R)` are methods, and `round` is
  mandatory.
- **(c)** The new prelude type `Instant` is the type of `.expiry`.
- **(d)** The test prelude stays unchecked until M4, with the N0006 note and a tripwire.
  *Amended 2026-11-09:* while N0006 is present (the test prelude is unchecked), the
  `nolos test --simulate` roadmap item may not be ticked; other M4 items may be. The simulator
  and `@test` scenarios are what need a type-checked test prelude; compile-time guarantees
  checked by UI tests and the IR verifier do not. The tripwire guards that item only.

**Guarantees affected:** none weakened. N0303–N0306 enforce the money arithmetic of `01` §3.
Rejecting every unproven subtraction is conservative.

**Consequences:**
- Changes to `01` (new §3.6, §3.2 `times`/`divided_by`, `Instant` in §2.1), `03` §2.1
  (`Account<C>`, `Instant`), `09` (N0006, N0312–N0315), `10` and `11`.
- New codes: N0006 (note) and N0312–N0315.
- `tests/check/{ok,err}` are renamed `pass` and `fail`.
- *Found while implementing:* `remittance.nolos` destructured `convert`'s `Result` as a pair
  (`let (xaf, dust) = convert(…)`), which ADR-0024 (c) made ill-typed. It now matches on the
  result, and on `Err` it refunds the sender and returns `Err(why.reason)`. A block that ends
  in `return` has a type that fits any arm.

## ADR-0028 — The prelude as a signature file
**Status:** Accepted
**Context:** ADR-0027 put the standard signatures of `01` §3.6 in Rust match arms
(`nolos-typeck`: `builtins.rs`, `members.rs`, `prelude_fns.rs`). They should live in one
readable `.nolos` file that the driver loads. The language cannot express that file today:
- `fn_decl` requires a block, and there is no way to declare a method on a type.
- Signatures need hold names (`post(r: Receipt<h>)` on `Hold<C,h>`), and ADR-0023 withdrew
  them from programs.
- Signatures need the default scale (`reserve` takes `Amount<C, default_scale(C)>`),
  named-only parameters (`expires =`) and fresh result hold names.
- Linearity needs to know whether a method consumes or borrows its receiver. Only rail calls
  and `@copy` reads borrow, and no written form says so.
- Some members are overloaded or have a union parameter: `void(Abort | Reason)`, and
  `credit(Money | Remainder)`.
- `Hold`, `Money`, `Outcome` and the other core types are `Ty` variants with typestate or
  type-level constants, so they cannot be ordinary records.

**Decision:**
1. **A restricted dialect, like adapters.** The prelude is written in a signature dialect in
   the spirit of `*.rail.nolos` (`08` §1), which already has hold-name parameters. It is
   accepted **only** in the prelude file. Programs keep ADR-0023's rule, and using the
   dialect in a program is N0020.
2. **One embedded file**, `crates/nolos-driver/prelude/prelude.sig.nolos`, compiled in with
   `include_str!`, so users cannot edit it and the binary needs no install path. The driver
   parses and resolves it before any module. A problem in it is an internal compiler error,
   and a test loads it on every run.
3. **Grammar (dialect only):**
   ```ebnf
   sig_file   = { sig_block | sig_fn } EOF ;
   sig_block  = "sig" sig_type "{" { sig_field | sig_method } "}" ;
   sig_type   = IDENT [ "<" IDENT { "," IDENT } ">" ] ;
   sig_field  = "@copy" IDENT ":" type ;
   sig_method = [ "@borrow" | "@static" ] sig_fn ;
   sig_fn     = "fn" IDENT "(" [ sig_params ] ")" [ "->" type ] ;
   sig_params = sig_param { "," sig_param } ;
   sig_param  = [ "named" | "optional" ] IDENT ":" type { "|" type } ;
   ```
   `sig` becomes a contextual word, not a keyword, so no program changes. `02` §7 has the
   final grammar, with the dialect's own `sig_ty`: `@static`, `fn(T) -> U` and `D(C)` were
   added while implementing, because `IdemKey::new`, `map` and `split_by` need them.
4. **Conventions in a signature:**
   - A lowercase single letter in a hold position (`h`) is a hold-name variable, and a name
     that appears only in the result is a **fresh rigid** name per call.
   - `C` and `S` are currency and scale variables, and `D(C)` is `default_scale(C)`.
   - A method **consumes** its receiver unless marked `@borrow`, matching `01` §2.
   - `type { "|" type }` is a union, accepted only in parameters.
   - `p` is the packed hold name of a `split_by` part, `Copy` accepts any Copy value, and
     `Rounding` is a rounding mode. `List<T>` in a header stands for `[T]`.
5. **Types stay in the compiler.** The file declares **members**, not types: `PreludeType`
   and `Ty` remain the list of types, and a `sig` block for an unknown type is an ICE.
   Typestate stays in `03` §5. Handles get their fields here (`Customer`, `Merchant`,
   `Agent`, `Sender`).
6. **Stays in Rust.** Four things cannot be a signature, and the file lists them in a comment:
   - `escalate` is a keyword with its own expression (`02` §3);
   - `split` returns one `Money` per written part;
   - `fx::quote` turns currency codes into type-level constants;
   - variant constructors and rail operations (the adapter table until M4).

   `convert`, `sum`, `sms`, and all methods and fields move to the file.
7. **Soundness.** A wrong signature could weaken G1, so the file is trusted input:
   - every existing `tests/check/` snapshot must stay byte-identical across the move, which
     is the proof that behaviour did not change;
   - a new snapshot lists every member with its receiver mode (consume, borrow, read);
   - N0307's rule, N0308 and the N0310 checks stay in the checker, not in signatures.

**Settled points:**
- **(a)** A separate signature dialect. The program parser does not accept it.
- **(b)** The file declares members only. Types and typestate stay in the compiler.
- **(c)** The file is `prelude.sig.nolos`. The dialect is chosen by extension, like
  `*.rail.nolos`: `discover` never treats a `.sig.nolos` file as a module.

**Approved after acceptance:**
- **(d) N0910, the extra dialect syntax, the `acct` rename, and `assert` in the file**, as
  listed under Consequences and in `02` §7.
- **(e) An unknown type at a union parameter is N0315.** At `credit` and `void`, the
  argument's own type chooses the alternative, so a type still unknown cannot choose one.
  Binding it to the first alternative would hide an error.
- **(f) `quote.apply` borrows.** It only prices: it computes an `Amount` and moves no money,
  so it can be called any number of times. `convert` still consumes the affine quote in both
  branches (ADR-0025) and enforces its expiry and `max`, returning `Err` with the input
  `Money`. So a quote can price many times but convert at most once.

**Guarantees affected:** none weakened, if decision 7's snapshots stay identical.

**Consequences:**
- Changes to `01` §3.6 (points to the file), `02` (the dialect), `04`, `10` and `11`.
- `members.rs` shrinks to a generic member lookup, and `builtins.rs` keeps decision 6's cases.
- One new code, **N0910**: a `.sig.nolos` file in a package is reported instead of being
  silently ignored. The other errors in user programs keep their N03xx codes.
- `absorb_into`'s parameter is `acct`, as in `01` §3.6, because `account` is a keyword.
- `nolos_driver::check` returns `Result`: a broken prelude is an internal compiler error, and
  `nolos check` exits 2.

## ADR-0029 — MIR shape
**Status:** Accepted
**Context:** `03` §3 gives an outline of the MIR. The linearity, typestate and budget checks
need decisions it leaves open.

**Decision:**
1. **Uses are operands.** `Operand ::= move place | copy place | read place | const`. A use
   appears where it happens: in an rvalue, a call argument or a `Branch`. The statement
   `Use(place, mode)` remains for a use with no value, such as the end of a loop. The mode
   follows the kind: Copy is `copy`, Linear and Affine are `move`, and `@copy` fields and
   borrowing methods are `read`.
2. **Places have projections:** `.field`, `.0` and `.Variant.0`. Destructuring moves each part
   (`a = move t.0`), and a `_` moves nothing. So the linearity check tracks move paths: a part
   never moved is still live at `StorageDead` or `Return`, which is N0102. A variant part exists
   only on its own arm of a `Switch`. A move of a non-`@copy` field moves the whole record first
   (ADR-0027 decision 10).
3. **`StorageDead` is emitted only for non-Copy locals**, at scope end. An expression statement
   has its own scope, so a linear value left there is dead at once (ADR-0024 M-5).
4. **Calls are terminators**, all of them: flows, fns, tariffs, rail operations, methods and
   prelude functions. `R::op` reads its hold argument (rail calls borrow), and a method's
   receiver follows its prelude mode (ADR-0028). `escalate` is a call that moves its arguments.
   Variant constructors are rvalues.
5. **Loops:** `for` lowers to `o = list.next(read iter)` and a `Switch` on `Some`/`None`.
   `iter` is moved only on the `None` arm, so `return` or `?` inside the loop leaves it live,
   which is exactly N0102 (ADR-0023). The back edge is the CFG's only cycle.
6. **`match`** is one `Switch` on the top-level variants, with an `otherwise` for a catch-all.
   Nested patterns add further `Switch`es. Which arms are missing is not MIR's concern (`03`
   §6 runs on HIR), so a failed test with no next arm goes to `Unreachable`.
7. **`Defer(id)`** has the block's control continue at its target. The defer's record holds the
   moved probe, the header operands (evaluated first), the captures and an `entry` block that
   `Switch`es on a fresh `outcome` local. Arms are blocks of the same body ending in `DeferEnd`,
   which keeps their dataflow in one CFG.
8. **Lambdas** are sub-CFGs ending in `ClosureEnd`, built by `Rvalue::Closure`, with captures.
9. **MIR is built only for a package with no errors**, because later checks need its types.

**Settled points** (language questions the spec did not answer):
- **(a) `return` or `?` inside a `defer` arm is a new error, N0316.** The flow has already
  returned, so there is nobody to return to, and a discarded `Err` would hide a failure.
- **(b) A lambda capturing a linear or affine value is a new type-checker error, N0317.** This
  makes ADR-0026 (h) true: a function can be Copy because it holds nothing that must not be
  duplicated. Reading a `@copy` field of such a value still captures it.
- **(c) Interpolating a non-Copy value is N0312**, as ADR-0027 decision 2 implies. N0311 still
  takes priority for a `Pin`, also inside another type. A value of unknown type is N0315.

**Guarantees affected:** none weakened. MIR adds no check of its own, and N0316 and N0317
strengthen G1 and G2.

**Consequences:**
- `03` §3 is updated, `nolos-typeck` records each method's receiver mode, and the driver builds
  MIR after type checking.
- `tests/mir/` holds MIR snapshots, next to one per example.
- New codes: N0316 and N0317.

## ADR-0030 — Linearity: closing G1 holes, type-driven move paths, use rules
**Status:** Accepted
**Context:** Checking the linearity prompt against the spec found two programs that defeat G1
whatever the linearity check does, and gaps in the framework and the rules.

**Decision:**
1. **`@copy` on a non-Copy field is N0318.** A `@copy` read moves nothing, so `@copy funds:
   Money<XAF, 0>` duplicated money. A generic parameter counts as non-Copy.
2. **Comparing non-Copy values is N0312.** A comparison consumes its operands, so `a == b` on
   two records holding money lost the money with no N0102.
3. **Move paths are expanded from types.** A path with any part has all its parts, and a
   switched path has every variant's parts, so a part the MIR never mentions (a `_`, the other
   fields of a moved record) is tracked. `nolos-check` depends on `nolos-types` and `nolos-hir`.
4. **`Edge::Arm` carries the switched place**, so an analysis can open a value on its arm.
5. **Use rules:**
   - a use after a maybe-move is N0101;
   - using a whole value after moving a part of it is N0101;
   - an `@copy` read of a moved value is N0101;
   - affine values are exempt from N0105, as from the drop checks.
6. **Tests:** diagnostics are tested in `tests/check/fail/`; `tests/ui/` is dropped from `09`,
   `10` and `/add-diagnostic`. Invalid programs in `tests/mir/` declare their exact expected
   diagnostics in a header comment, and the harness fails on any other.
7. **N0111 and N0112** come in a later change, so the roadmap's linearity box stays unticked.

**Guarantees affected:** G1 strengthened. No check is weakened.

**Consequences:**
- New code: N0318.
- Programs that only type-checked are corrected where they break a linearity rule, such as
  `tests/check/pass/reconcile_timeout.nolos`.

## ADR-0031 — A plain probe knows its payload: `Probe<T>`
**Status:** Accepted
**Context:** A plain `Outcome<T>` yielded a `Probe` with no type. `p.status()` and `defer` arms
then had a payload of unknown type, so a `Committed(r)` could not be used: `r` was N0315 or
N0313 when used, and N0102 with type `_` when not.

**Decision:**
1. `Outcome<T>` is `Committed(T) | Aborted(Reason) | Unknown(Probe<T>)`.
2. `Probe<T>` is written with its payload type, and `Probe` alone is N0312. `p.status()` returns
   `Outcome<T>`, and a `defer` on it binds `Committed(r)` with `r: T`.
3. `Probe<T>` and hold-bound `Probe<ι>` stay different types. Hold names are never written, so
   `Probe<X>` in a program is always the plain one. In the signature dialect, a lowercase header
   name is a hold name: `sig Probe<h>` is hold-bound and `sig Probe<T>` is plain.

**Guarantees affected:** none weakened. `Probe<T>` is linear and carries no money itself, as
before; what `T` holds arrives only through the rail's answer.

**Consequences:** changes to `01` §3.6 and §4, `03` §2.1, and the prelude.

## ADR-0032 — Exhaustiveness and the Outcome rules
**Status:** Accepted
**Context:** Checking the exhaustiveness prompt against the spec found a rule that could not be
implemented, a program accepted silently, and cases nothing covered.

**Decision:**
1. **`?` on any plain `Outcome` is N0203.** "A compile error on `Unknown`" could not be checked:
   whether a value is `Unknown` is known only at run time, and any `Outcome<T>` can be. So an
   `Outcome` always has three results, and `?` handles two.
2. **`fx::quote` returns `Result<Quote<C1,C2>, Reason>`**, so `remittance.nolos` keeps its `?`.
3. **N0205, N0206 and N0207 are part of G2.** `?` on a hold-bound outcome is N0205 (it was
   accepted silently), a `defer` with no `until` is N0206 (it was N0314), and `R::status(p)`
   through another binding is N0207 (it was N0313). `R::status(p)` on the probe's own binding is
   allowed and means `p.status()`. The type checker records which binding each hold was called
   through.
4. **Only N0202 for a covered `Unknown`.** When `_` or a lowercase binder covers `Unknown`, the
   match is exhaustive, so the error is N0202 alone. A column counts when the match tests it, or
   when it is the scrutinee or a tuple element of it: `Ok(o) => …` binds an outcome to handle
   later, which is not covering it.
5. **`Timeout` outside a top-level reconcile arm is N0312.** Name resolution still scopes it to
   reconcile arms (N0001 outside them, `01` §6), and the type checker now rejects it anywhere else
   inside one.
6. **Refutable `let` and `for` patterns are N0201.** They used to lower to `Unreachable`.
7. **Exhaustiveness runs in `nolos-check`, with linearity**, on typed HIR (`03` §6) for a package
   with no earlier errors, so a missing arm does not hide a linearity error. Linearity skips only
   a body with an N0202 or N0204: an arm that should have named a result drops what that result
   carries, and reporting N0102 for it would be the same mistake twice.
8. **An unreachable match arm is the warning N0208.** Usefulness gives it for free.

**Guarantees affected:** G2 strengthened: N0205 and refutable patterns were holes.

**Consequences:**
- New code: N0208.
- Changes to `01` §3.6 and §4, `03` §6, `09`, `11` (N0207 joins the G2 item), `12` and the
  examples.

## ADR-0033 — Nolos IR: durable frames, audit scope, and what the verifier checks now
**Status:** Accepted
**Context:** Checking `05` against ADRs 0021-0032 before building `nolos-ir` found that it could
not express `payroll.nolos`, that its own `.kir` example broke rule 11, and that some verifier
rules depend on front-end checks that do not exist yet. It also found that N0701 (ADR-0006) was
specified but enforced nowhere, and that HIR dropped annotation arguments.

**Decision:**
1. **A `fn` that reaches a rail call is durable.** `payroll.nolos` calls a rail from `fn pay_one`
   inside a loop, so "flows and defer arms" (ADR-0024) was too narrow.
   - A flow or arm is always durable. A `fn` is durable if it contains a `checkpoint` or calls a
     durable function, which lowering computes.
   - A checkpoint's continuation is a **stack of frames**: each caller's call site and live
     values, then the function's own. Recursion stays forbidden, so the stack has a static bound.
     Frames are needed for call depth, and inlining would hide function boundaries from the
     journal and from backends.
   - A call to a durable function names its frame: `call @f(…), frame=#seg_2, live=[…]`. It does
     not end the segment.
   - A closure is never durable. A rail call or `probe.status` inside one is rejected by the
     verifier, because `list.map` has no frame to resume. N0603 and N0606 report this as a user
     error at M5.
2. **N0701 is enforced.** `nolos-check` builds the call graph from MIR. A call and a function
   used as a value are both edges, including inside lambdas and `defer` arms. Each cycle is one
   N0701, at the call that closes it.
3. **`checkpoint` also precedes `probe.status`.** A ledger transaction cannot stay open across a
   network wait. Repeating a status after a crash is safe, so this checkpoint has no key or hold.
4. **`checkpoint` carries what `01` §16 requires:**
   `checkpoint #seg_4, live=[…], key=%k, hold=%h, request=[…]`. `#seg_n` identifies a program
   point in its function, numbered from 1, because a loop reaches the same point many times.
   `live` is every value used after the rail call, so the verifier can recompute it. The `return`
   of a durable function commits its last segment. Backends derive the request hash from
   `request`.
5. **`@audit` covers every body with ledger effects**, `fn`s and defer arms as well as flows.
   Before this, `part.post(r)` in `pay_one` would never have been journaled.
   - The audited operations are `reserve`, `post`, `void`, `credit`, `capture`, `convert`,
     `escalate`, `hold_funds`, `expect`, `split_by`, `absorb_into` and rail calls.
   - `@audit(off, "reason")` turns it off for one item and its arms. HIR keeps the arguments
     (`Def::audit`). Anything else after `@audit(`, such as `off` with no reason or an empty
     reason, is the new error **N0703**.
   - `journal.emit` borrows its operands and comes before the operation, inside the segment, so
     before a rail call it comes before the `checkpoint`. `reserve` and `convert` emit after,
     with their `Result`, so a refused operation is not journaled as a success.
   - A value that is or contains a `Pin` is never an operand of `journal.emit` (ADR-0026).
6. **The instruction set covers what MIR produces.** `05` §2 gains calls, closures, aggregates,
   scalar operations, money arithmetic, `capture`, `hold_funds`, `split_by`, `absorb`, `fx.quote`
   and list operations. The pure `convert` is removed (ADR-0024 decision 10). `fx.quote` has the
   `ledger` effect and no checkpoint: it reads the desk's rates. Whether a rate source is a
   network wait is decided with the FX adapter.
7. **Switches consume their value and bind payloads as the target block's first parameters.**
   `otherwise: bb` passes the whole value, unconsumed by any arm, as the first parameter. A
   nested test that fails rebuilds what earlier tests took apart, so `(Some(a), Some(b))` lowers
   without keeping a borrow across tests. `unreachable` ends blocks that exhaustiveness proves
   dead. There is no IR never type: a diverging block ends in `return`, and dead merges are not
   emitted.
8. **`for` lowers to `switch.list %l, cons: bb, nil: bb`**: `list.unpack` had no empty case.
9. **A failed `split` or `split_by` stops the function**, so each names what it owns:
   `owned=[…]`, the linear values live after it (ADR-0024 decision 7). There is no CFG edge,
   because nothing in the program runs next.
10. **`defer.schedule` names its header:** `defer.schedule #0, probe=%p, every=%e, until=%u,
    captured=[%h]`. A `Defer` declares only its captured types and three arm functions. An arm
    takes the captures, then its payload, and ends in `return`.
11. **Plain `Outcome`s are ordinary linear values.** Rule 5 applies to hold-bound outcomes, which
    are only ever switched on. Rule 8 already keeps them local.
12. **`idem.derive` takes any Copy value.** `idem.new` and `idem.from` are added. Keys are bound
    at run time, so the IR only exposes the binding and the key.
13. **Deposits are not instructions.** They are runtime events (ADR-0025), and `ledger.post` on a
    `Collection` yields the recorded deposit.
14. **The IR owns its types.** `.kir` has a grammar (`05` §5), and types are named and structural,
    so a `.kir` file parses without a `TyCtxt` or a `Package`. Spans are kept in memory, left out
    of `.kir`, and ignored by round-trip equality, so a moved comment changes no snapshot.
15. **Effects are computed.** Until G4, lowering derives each `EffectSet` from instructions,
    callees and defer arms.
16. **The verifier builds in stages.** Rules 1, 2, 3, 5, 6, 7, 11 and the new rule 12 (audit) run
    now. The others would report an internal compiler error on programs the front end does not
    reject yet: rule 8 needs N0111 and N0112, rules 4 and 10 need M4, and rule 9 needs M5. Each
    has a tripwire test that fails once its roadmap item is ticked while the rule is missing.
17. **What has no IR yet.** Session bodies wait for M5. `@test` bodies wait for M4 (N0006).
    `offline.nolos` waits for M8. A tariff is an `extern` signature until M5, so `cash_out` can
    call one.

**Guarantees affected:** G1 and G5 strengthened (durable `fn`s; N0701 keeps the call graph
acyclic, which G4's budgets assume). Audit coverage widens. None weakened.

**Consequences:**
- New code: N0703. N0701 gets a constant, a check, a long-form doc and tests.
- `05` is rewritten. Changes to `01` §13, §14 and §16, `03` §7, `07`, `10`, `11` and `CLAUDE.md`.
- Two new fuzz targets, `kir_parser` and `verifier`, add ten minutes to the fuzz job.

**Amendment (prompt 25, accepted).** These follow decisions 1 to 17, and override decision 1's
last point and decision 6's "no checkpoint" where they differ:

18. **`fx.quote` gets a checkpoint by default.** A rate source may be a network wait, so a quote
    ends the segment like `probe.status`, with only `live`. An FX adapter that declares its rate
    local (`rate_source = local`, `08` §1) opts out: lowering then emits
    `fx.quote …, rate=local` with no checkpoint, and rule 11 accepts that. No FX adapter exists
    before the M4 loader, so every quote has a checkpoint until then. A `fn` that quotes is
    durable.
19. **A request inside a lambda is the user error N0607, never an internal error.** It covers a
    rail call, a status request or an FX quote in a lambda, a lambda calling a durable function,
    and a durable function used as a value: `list.map` and `split_by` call their function with no
    frame to resume. Flows are durable. The verifier keeps its closure check as a backstop.
20. **Linearity forgets payloads that cannot exist.** On a `Switch` edge where the place is known
    not to be a variant, that variant's payload is dead: taking an arm rules out the others, and
    `otherwise` rules out the arms. An edge that an earlier test on the same path decided against
    is not followed. A path-insensitive join used to keep a payload alive on paths where the value
    was another variant, a false N0102. Every real execution that takes such an edge has no such
    payload, so no guarantee is weakened.
21. **Rule 2 covers every instruction**, with a breaking test per opcode. Two corrections came
    with it: a list literal has its elements' type (`[10%, 20%]` is `[Percent]`, not the union
    `split` accepts), and a tuple field is read as `field=0`, an integer.
22. **A deferred rule has a breaking module in `tests/ir/pending/`.** While the rule is deferred,
    the verifier must accept it; once the rule is implemented, it must reject it.
23. **N0111, N0112 and verifier rule 8 move to M4**, as its first item, before typestate. The
    M3 gate does not depend on the linearity box, and rule 8's tripwire is tied to the new item.
24. **Rule 9 runs now, except its reconciliation-context part.** Lowering computes effect sets, so
    the verifier recomputes them: a function's set must include its instructions', its callees'
    and its arms'. A finite `until` is guaranteed by N0206. Which effects an arm may have waits
    for N0603 at M5.
25. **The verifier runs after lowering in every build.** Backends consume only verified IR
    (CLAUDE.md rule 7). Running it in debug builds only applies to optimization passes (`05` §6).

## ADR-0034 — The TypeScript runtime: values, evidence, ledger, journal
**Status:** Accepted
**Context:** Building `@nolos/runtime` (prompt 26) against the spec found a stale `06` example, a
`07` ledger interface missing operations the IR emits, no runtime rule for `Pin`, and no
definition of rendering, `Decimal`, `Percent`, rounding modes or the journal's hash.

**Decision:**
1. **`06` §2 follows ADRs 0021-0033.** `reserve` returns `Result<Hold, Insufficient>`, `Aborted`
   carries `Abort` evidence, and write-ahead (`markPending`) precedes the rail call. Every
   variant of `Outcome` and `Result` carries one field: `{ tag: "Committed", value }`,
   `{ tag: "Aborted", value }`, `{ tag: "Unknown", value }`, `{ tag: "Ok", value }`,
   `{ tag: "Err", error }`. A hold-bound outcome is `Outcome<Receipt, Abort, HoldProbe>`, and a
   plain one `Outcome<T, Reason, Probe<T>>`.
2. **The `Ledger` interface covers every ledger instruction of the IR** (`05` §2): `reserve`,
   `holdFunds`, `expect`, `markPending`, `post`, `void`, `capture`, `splitBy`, `credit`,
   `convert`, `absorb`, `escalate`, `expire`, `recordDeposit`, `settle`, `balance` and
   `transaction`. Splitting `Money` is a pure function of the values, not a ledger operation.
   - Business failures return a `Result`. A misuse that the compiler should have prevented (a
     wrong state, evidence for another hold, a value used twice) throws `NolosInternalError`,
     the runtime's ICE. A failed split throws `SplitFailed`, which stops the flow (ADR-0024).
3. **A `Pin` never reaches the journal.** `Pin` renders as `<pin>` and refuses `toJSON`. The
   journal rejects a payload that contains one at any depth, and throws.
4. **Rendering is locale-aware.** `nolos.toml` `[build] locale = ["en", "fr"]` lists the locales a
   package renders in; the default is `["en"]`.
   - `en`: `1,234.50 USD`. `fr`: `1 234,50 EUR` and `1 234 XAF`.
   - The separator is a plain ASCII space: a narrow no-break space is not in GSM-7, and would
     halve what fits on a USSD or SMS screen.
   - Digits group by three, with the currency's scale after the decimal sign, then a space and
     the ISO code. An unknown locale in `nolos.toml` is N0909.
   - N0602's maximum length of an amount is the maximum over the configured locales:
     `maxRenderedLength(currency, scale, maxMinor, locales)`, the same function in the runtime and,
     at M5, in the compiler.
5. **Amounts are never negative.** `-` needs a proof, and `checked_sub` returns `Option`
   otherwise (`01` §3.3), so the runtime refuses a negative `Amount`.
6. **`Decimal` and `Percent` are exact:** an integer count of digits and a power of ten, parsed
   from the literal text. `Percent` is a `Decimal` divided by 100.
7. **Rounding modes are defined on non-negative quantities:** `down` toward zero, `up` away from
   zero, `half_up` to nearest with ties away from zero, `half_even` to nearest with ties to the
   even neighbour.
8. **Evidence cannot be forged.** Only the runtime issues a `Receipt`, `Abort` or `Probe`, through
   an entry point generated code and adapters use and programs cannot name (`@nolos/runtime/
   internal`). Each names its hold. The ledger accepts each piece once, for that hold only.
9. **Money is used once.** The runtime refuses a `Money` or `Remainder` used twice, as a backstop
   to G1.
10. **The journal hashes RFC 8785 (JCS) canonical JSON**, so the Kotlin and Go runtimes reproduce
    the same hashes at M6 and M7.
    - Each entry hashes `{ seq, prevHash, kind, payload, createdAt }` with SHA-256, in lowercase
      hex. The first `prevHash` is 64 zeros. `verify` replays the chain.
    - A `bigint` serializes as a decimal string. A `number` must be a safe integer, because JCS
      numbers are IEEE doubles. An `Amount` serializes as `{ currency, minor, scale }`.
    - Merkle export is left for later.
11. **The in-memory ledger is a reference, not a toy.**
    - It has wallets, house accounts and per-binding collection accounts per currency, plus the
      FX desk and suspense.
    - Holds and collections go through `Reserved`, `Pending`, `Posted`, `Voided`, `Captured`,
      `Escalated`, `Expired` and `Split`.
    - `transaction` is atomic, and every operation is double-entry and balances.
    - Deposits count up to their collection's expected amount, and the rest is unattributed
      (`U(K)`). `settle` respects `W(K) − owed(K) − U(K)`. `convert` runs against the desk.
      Escalated money becomes a suspense record.
    - Left for later items: invocations, key binding, defers, the escalation queue, the
      rail-report checker, and Postgres.
12. **The currency table has one source.** `runtime/ts/src/currencies.ts` is generated from
    `nolos-currency`, and a Rust test fails if they differ.
13. **No floats.** Amounts, money, `Decimal` and `Percent` are `bigint`. A `number` is only a
    small integer: a scale, a count, a sequence number, or milliseconds. CI rejects `parseFloat`,
    `toFixed`, `toPrecision`, `Math.round`, `Math.floor`, `Math.ceil` and decimal literals in
    `runtime/ts/src`.
14. **Tooling.** Node 20 or later, ESM, strict `tsc`, vitest, a committed lockfile, and
    `private: true` until release. CI gains a `runtime/ts` job, and CLAUDE.md rule 8 adds
    `npm test` in `runtime/ts` to the commit gate.

**Guarantees affected:** none weakened. Evidence and money gain runtime backstops (G1, G3), and
the journal never holds a `Pin`.

**Consequences:**
- `06` §2's example, `07` §1's components and §4's configuration, `11`'s M3 runtime item (with a
  progress note, unticked), CLAUDE.md, `nolos.toml.example` and N0909's wording change.
- `nolos.toml` gains `[build] locale`.

## ADR-0035 — Postgres ledger, defer scheduler and escalation records
**Status:** Accepted
**Context:** Prompt 27 asked for a Postgres ledger, the defer scheduler, the escalation queue and
integration tests with testcontainers. The `07` §2 schema was an outline, with no types, keys or
triggers, and it did not match the in-memory ledger. Postgres `bigint` is 64-bit, against `01`
§3's 128 bits. The escalation queue's resolve API and multi-segment arms are M4 items, and this
machine has no Docker.

**Decision:**
1. **Only M3's part of the prompt is built** (ground rule 2), which is what the roadmap's M3
   runtime item lists:
   - `PostgresLedger`, a second implementation of `Ledger` (ADR-0034);
   - the `DeferScheduler`, which runs an arm's first segment atomically with the row's update
     (`07` §3). Later segments resume from checkpoints with M4's durable flows;
   - escalation records, persisted and listed. Resolving them stays with the M4
     `EscalationQueue` item.
2. **`07` §2 is complete DDL, and the source of the migrations.** A test fails if
   `runtime/ts/migrations/*.sql` differs from the SQL in `07` §2.
   - Money columns are `numeric(40, 0)`, read into `bigint`: at least 128 bits (`01` §3).
   - Account kinds add `custody`, `hold`, `outbound`, `external` and `seed` to `wallet`,
     `designated`, `collection`, `suspense` and `fx_desk`, so the schema is the in-memory ledger's
     model.
   - Entries are append-only. A trigger applies each entry to `balances`, and a deferred
     constraint trigger checks at commit that every transaction sums to zero per currency.
   - A trigger allows only the hold transitions of `03` §5, and requires each update to bump
     `version`. A `CHECK` makes write-ahead visible: a `Pending` or `Posted` hold has its binding
     and key.
3. **Every ledger transaction runs at `SERIALIZABLE`**, and is retried on a serialization failure
   (`40001`) or a deadlock (`40P01`), up to 8 attempts. A retry undoes the attempt's in-process
   effects: money, evidence and quotes it used.
4. **One conformance suite for every `Ledger`.** The same tests run against `InMemoryLedger`,
   against `PostgresLedger` on PGlite (Postgres in WebAssembly, in `npm test`), and against
   `PostgresLedger` on a real Postgres 16. The suite includes a concurrency test: `expire` and
   `markPending` raced on the same `Reserved` hold always end with exactly one winner, and the
   money is conserved.
5. **The real-Postgres run is a required CI gate.** The `runtime/ts (Postgres 16)` job sets
   `NOLOS_REQUIRE_PG=1`, and the suite fails rather than skips if no database is configured.
   Testcontainers is not used: GitHub's service containers give the same Postgres without Docker
   on developer machines.
6. **The scheduler** (`07` §3):
   - `schedule` writes the row in the caller's ledger transaction, and clamps `until` to
     `sentAt + retention` when both are known, journaling each clamp.
   - A worker leases due rows with `FOR UPDATE SKIP LOCKED` (30 s by default), asks the injected
     status source outside any transaction, then runs the arm and moves the row to `done` (or to
     `running` at segment 1) in one transaction. That transaction checks that the row still has
     the version the lease took, so a worker whose lease expired changes nothing.
   - `Unknown` reschedules at `now + every`. At or after `until`, the `Timeout` arm runs instead
     of a status request.
   - The status source and the arms are injected interfaces until the M3 rails registry and the
     TypeScript backend exist.
7. **Every timestamp comes from the injected `Clock`** (ADR-0034), never from the database's
   `now()`, so tests and the simulator control time.
8. **Key binding starts:** `markPending` records `(binding, key) → hold`. A key already bound to
   another hold throws `NolosInternalError` for now. M4's key-binding item turns that into
   `Aborted(DuplicateKey)` (ADR-0024).
9. **Tooling:** `pg` 8.23.1 with `@types/pg` 8.23.1, `@electric-sql/pglite` 0.5.11, pinned. The
   migrations are numbered `.sql` files, applied once each and recorded in `schema_migrations`.

**Guarantees affected:** none weakened. The database now enforces conservation per transaction,
the hold typestate, and write-ahead before a hold is `Pending`.

**Consequences:**
- `07` §2 and §3 are rewritten, and `10` and `11` updated.
- CI gains a required `runtime/ts (Postgres 16)` job.

## ADR-0036 — TypeScript code generation and the runtime it targets
**Status:** Accepted
**Context:** Prompt 28 asked for `nolos-codegen-ts`. Checking it against `06` (ADR-0034) and `05`
(ADR-0033) found that generated code needed runtime APIs that did not exist: a `Runtime` object,
rail clients, checkpoints, an in-memory scheduler, an encoder for journal values, an FX source
and a notifier. Atomic segments, where a durable callee's checkpoint commits its caller's
effects, need a transaction that crosses function frames, and that is M4 work.

**Decision:**
1. **M3 code is not crash-safe, and says so.** Each ledger instruction is its own transaction.
   Write-ahead (`markPending`, with the request hash) comes immediately before every rail call.
   `checkpoint` records the segment, its live values, key, hold and request, but grouping
   segments into transactions and resuming them is M4. A call with a `frame` is a plain `await`.
   - Every generated file's header says `NOT CRASH-SAFE: segment atomicity arrives in M4`.
   - `createRuntime` refuses to start unless given `allowNonDurable: true`.
   - An M4 roadmap item removes the flag once segments are atomic, and a tripwire test fails if
     that item is ticked while the flag still exists.
2. **The runtime gains what generated code calls** (`07` §1, §4):
   - a `Runtime` (`ledger`, `journal`, `clock`, `rails`, `fx`, `notify`, `defers`, `checkpoints`,
     `accounts`, `tariffs`, `locale`), built by `createRuntime`;
   - a `RailClient` per binding, and `rt.status(probe)` routed by the probe's binding;
   - `requestHash(request)`: the SHA-256 of the request's canonical JSON;
   - `journalValue(v)`, which journals a hold by its id, `Money` by its amount and evidence as
     `{ kind, holdId }`, and throws on a `Pin`;
   - `Defers`, implemented by `DeferScheduler` and a new `InMemoryDefers`;
   - `FxSource`, `Notifier` and a `Checkpoints` log;
   - `Msisdn` and `IdemKey` as branded strings, with `idemNew`, `idemFrom` and `idemDerive`, and
     the host handles `Customer`, `Merchant`, `Agent` and `Sender` as readonly objects with the
     `@copy` fields of `prelude.sig.nolos`.
   - A `HoldProbe` carries the key it was asked with, so the scheduler can ask again.
3. **Types.** `Int` is `bigint`. `Instant` and `Duration` are integer milliseconds. Records are
   readonly interfaces. A variant with no payload is `{ tag }`, one payload is `{ tag, value }`,
   and several are `{ tag, value: [a, b] }`. A flow is `(rt: Runtime<Rails>, ...args) =>
   Promise<Ret>` for its own result type.
   - Each module declares the `Rails` interface its calls need, so `tsc --strict` checks every
     rail call without an adapter.
   - Tariffs and functions of other modules are reached through `rt.tariffs` and imports. House
     accounts are `rt.accounts`.
4. **Control flow is structured from the dominator tree** (Ramsey, "Beyond Relooper"). A merge
   node becomes a labelled block, a loop header a labelled `for (;;)`, a back edge `continue`,
   and a forward edge to a merge `break`. Values and block parameters are declared at the top of
   the function as `let v!: T`. The `switch (state)` fallback of `06` §1 is not needed: lowering
   only produces reducible graphs, and an irreducible one is an internal compiler error.
5. **Output.** One `.ts` per module, an `index.ts` barrel and `nolos.manifest.json`, all
   deterministic.
   - The header's `nolos-ir-hash` is the SHA-256 of the module's printed `.kir`, through the
     `sha2` crate.
   - `nolos build <file> --target ts --out DIR` writes them.
   - A defer's id is its function's name and its index in that function, `p2p::p2p$d0`. A
     scheduled defer's row names it, so adding another module must not renumber it.
6. **Tests.** `tests/codegen/ts/*.nolos` and the examples have committed `.ts` outputs, compared
   byte for byte.
   - `npm test` type-checks those outputs with `tsc --strict` against the runtime's sources
     (`tsconfig.codegen.json`), and runs the generated `p2p` against `InMemoryLedger`.

**Guarantees affected:** none weakened. The code is honest about what it does not guarantee
yet: crash safety arrives in M4, behind a flag that cannot be forgotten.

**Consequences:**
- `06` §1 and §2 and `07` §1 and §4 change. `11` gains an M4 item for atomic segments. CLAUDE.md
  gains `nolos build`.
- New dependency: the `sha2` crate.

## ADR-0037 — Rail adapters: the loader, the HTTP mapping, and generated clients
**Status:** Accepted
**Context:** Prompt 29 asked for `nolos-rails`: parse `*.rail.nolos` files, give the type checker
their types and custody, and generate TypeScript HTTP clients. Checking it found that
`InternalLedger` had been removed (ADR-0024), that the type of `post()` already follows custody
through the hold kind (ADR-0022), that `02` had no grammar for adapters, and that no adapter
said what to send or how to read the answer.

**Decision:**
1. **`InternalLedger` stays removed** (ADR-0024 decision 9). Internal transfers are `capture` and
   `credit`.
2. **Custody types `post()` through the hold kind**, as before: an `internal` operation takes a
   `Collection`, whose `post` gives `Money`, and an `outbound` one a `Hold`, whose `post` gives
   `()` (N0903). The loaded adapters replace the type checker's hard-coded table, and they give
   each operation's parameter types.
3. **The adapter dialect has a grammar** (`02` §7.2), and `nolos-rails` parses it with its own
   hand-written lexer: an adapter's strings have `{key}` placeholders, not interpolation.
4. **Option A: the adapter says what to send and how to read the answer.**
   - `request { … }` is a JSON template. It may only reference op parameters, their `@copy`
     fields (`hold.amount`, `hold.amount.currency`) and constants; anything else is **N0914**.
     An amount is sent as a decimal string in major units.
   - `response { status = $.a, reference = $.b, amount = $.c, reason = $.d, … }` maps the answer.
     Paths are dotted only, `$.a.b`: no filters, indexes or expressions (N0913). `status` and
     `reference` are required (**N0912**). Any other name is a capture, usable as a `{name}`
     placeholder in a path.
   - `map_state { "completed" => Committed, …, _ => Unknown }`. The wildcard `_` may only map to
     `Unknown` (**N0911**).
   - `key_header = "X-CorrelationID"` sends the idempotency key as a header, for a rail that takes
     it there (GSMA) rather than in the body (Mojaloop).
5. **Amounts in responses are decimal strings in major units**, parsed exactly to minor units
   with the currency's exponent, and never through a float. More decimals than the exponent, a
   sign, an exponent or any other character is not an amount.
6. **Anything uncertain is `Unknown`, never `Aborted`:** a missing response field, an
   unparseable amount, an unmapped state, an HTTP timeout or network error, a 5xx, invalid JSON,
   and a duplicate-key rejection (409, ADR-0025). A committed amount other than the hold's is
   `Unknown` too (ADR-0023). Only a mapped `Aborted` state aborts.
7. **The loader checks** N0902 to N0906 (moved here from M4), N0911 to N0914, and that every
   operation declares one `IdemKey`, takes its hold or collection first, and is not named
   `expect`, `status` or `collection`.
8. **Built-in adapters ship in `rails/`**: `gsma_mm_v1_2.rail.nolos` and
   `mojaloop_fspiop_v1_1.rail.nolos`, embedded in the compiler like the prelude. An error in
   one is an internal compiler error. Mojaloop is added now because `p2p` and `payroll` use it.
   Adapter files named in `nolos.toml` `[rails]` come later, and `Aggregator_Generic` stays M4.
9. **Generated clients.** For each adapter a package's bindings use, `nolos build` writes
   `rails/<file>.ts`: a typed client over a declarative spec. The engine, `HttpRail` in
   `@nolos/runtime`, does the mapping, the amount parsing and every rule of decision 6, so each
   rule has one implementation and one set of tests.
   - The client sends the request, and asks `lookup` under the key for `p.status()`.
   - Resending under `replay`, polling and callbacks are M4 (G5).
   - A `HoldProbe` names its operation, so `status` knows which `lookup` to ask.
   - The deposit rule for collections (ADR-0025) belongs to the M4 rail-report checker, not to
     the client.
10. **`timeout` is parsed and kept**, for G4's budgets at M5.
11. **One amount parser, tested twice.** `nolos_rails::parse_major` is the reference, with a
    `proptest`. It writes the shared vectors `tests/rails/amounts.json`, which the runtime's
    `parseMajor` must agree with.

**Guarantees affected:** none weakened. G2: an uncertain answer is never an abort. A rail's
outcome is now typed from its adapter, not from a table.

**Consequences:**
- New codes N0911 to N0914. `02` §7 gains §7.2. `08` §1's adapters are rewritten in the new syntax.
- The roadmap's M3 adapter item gains Mojaloop and the loader checks, and M4's loses them.

**Settled while building:**
- Every operation takes a hold or collection (decision 7), so `02` §7.2 drops `Outcome<T>`
  for an operation without one.
- `idempotency` and `async` are required settings (N0913).
- `lookup` is asked with nothing but the key, possibly long after a crash, so `{key}` is its
  only placeholder. `http` has only `{key}`, and `status` may also use a capture (M4 polls it).
- A `HoldProbe` carries its hold's amount as well as its operation: a `Committed` from
  `lookup` must match the amount and issues a `Receipt` for it. `StoredProbe` keeps both.
- A lookup 404 is `Unknown`; making "not found" final after `not_found_final_after` (A4) is M4's.
- An `Int` parameter is written into the request body as exact JSON digits, never through a
  float.

## ADR-0038 — `nolos build` compiles what it is given; skipped checks are never silent; lookup answers must match
**Status:** Accepted
**Context:** The M3 review (prompt 30, risks 4 and 5, drift item 5) found three gaps:
- `nolos check` and `nolos build` exited 0 when MIR was not built because another module of the
  package had errors, so linearity and exhaustiveness never ran;
- `nolos build` fell back to building the requested files without their package's `nolos.toml`,
  although ADR-0026 decision 5 says it requires one;
- `HttpRail` took a lookup answer as being about the request without checking it.

**Decision:**
1. **`nolos build <files|dir>` compiles exactly the given modules** of one package, with the
   package's `nolos.toml`, which is required: without one it is **N0915**. There is no fallback.
   A directory gives all its modules. N0907 applies to the given modules. N0908 (an entry no
   module declares) is reported only when every module of the package is given, since a subset
   cannot know what the others declare; `nolos check`, which always checks the whole package,
   reports it as before.
2. **Skipped checks are never silent.** When MIR is not built because the checked modules have
   errors, `nolos check` and `nolos build` print the note **N0916**, naming the modules with
   errors, and exit 1, even if none of those errors is in a requested file. `nolos check`
   keeps checking the whole package, so `nolos check examples/p2p.nolos` exits 1 until
   `offline.nolos` compiles (M8); `nolos build` takes the M3 examples as an explicit list.
3. **A lookup answer must be about the request.**
   - An adapter's `response` may map `key = $.…`, the rail's echo of the idempotency key. An
     answer that maps it must carry exactly the request's key. Mojaloop maps
     `key = $.transferId`.
   - A `HoldProbe` keeps the rail's `reference` from an `Unknown` answer, when the answer has one.
     A later answer whose reference differs is about another transaction.
   - Either mismatch is `Unknown`, never `Committed` or `Aborted`. A 4xx is unchanged: it aborts
     only through a state `map_state` maps to `Aborted`.

**Guarantees affected:** none weakened. G1 and G2 checks can no longer be skipped silently. G2: a
lookup answer about another request can no longer settle a hold.

**Consequences:** New codes N0915 and N0916. `02` §7.2 and `08` §1 gain the `key` mapping.
`scripts/tsc-examples.sh` passes the M3 examples by name.

## ADR-0039 — Idempotency (G5): never resend, one lookup, and the provenance rules of N0402
**Status:** Accepted
**Context:** M4's Idempotency item asked for N0401–N0403, and for a retry protocol per adapter:
"replay → resend, reject → lookup via `/responses/{key}`". `01` §7 said that under `replay`
"retries resend the same request". That contradicts ADR-0025 H1 ("a request whose checkpoint
was written is resumed only by lookup or status, even if it was never transmitted") and the
`08` §3 simulator invariant "no request is sent twice for one key": verifier rule 11 puts a
checkpoint before every rail call, so every retry would resend a checkpointed request. `03` §8
also left open how N0402 treats loops, calls and `defer` arms, and `payroll.nolos` passes a key
derived per item to a callee inside a loop.

**Decision:**
1. **Never resend.** Under both `replay` and `reject`, recovery is only by the adapter's own
   `lookup` under the same key. `replay` versus `reject` only changes how a duplicate submission
   is read: under `reject`, a 409 is `Unknown`. ADR-0025 H1 and the `08` §3 invariant are
   unchanged, and `01` §7 is corrected.
2. **The adapter's declared `lookup`** is used, never a hard-coded `/responses/{key}`.
3. **One lookup.** The generated spec selects the protocol and `HttpRail` runs it. After a
   transport-level `Unknown` (a timeout, a network error or a 5xx), it makes exactly one
   immediate `lookup` under the key, with no loop. The answer maps to `Committed`, `Aborted` or
   `Unknown` through the adapter, and an answer about another key is `Unknown` (ADR-0038). All
   further polling is the program's `defer reconcile`. A 409, or any answer the rail did read,
   is not followed by a lookup.
4. **N0403:** a rail call without its `IdemKey` argument is N0403, not N0314.
5. **N0401** is reported by name resolution, like N0702: `IdemKey::new` outside `@test`.
6. **N0402 compares keys by provenance**, a term of what the key was computed from:
   - (a) Nolos has no reassignment, so a value is redefined only when a loop runs again; a
     redefinition forgets the uses that depended on the earlier value. A derivation from a
     `for` binding is therefore a fresh provenance on each iteration, and a loop-invariant key
     used in a loop body is N0402.
   - (b) A call whose parameter reaches a rail call counts as a use, through a per-function
     summary of the callee's key terms over its parameters. Recursion is forbidden (N0701), so
     the summaries are computed callee first.
   - (c) `IdemKey::from(x)` twice with the same `x` is the same key, `derive` with different
     literals gives different keys, and copying a key into another local keeps its provenance.
   - (d) Uses in different match arms are different paths. A key used on one arm and again
     after the join is N0402: one path uses it twice.
   - (e) A `defer` arm continues the path of its `defer`: a rail call in an arm with the key of
     the call it reconciles is N0402.
7. **Verifier rule 10** re-checks the same rules on the IR: every `rail.call` has a key, and no
   provenance is used twice on a path, across `call`s and into defer arms through
   `defer.schedule`'s captured values. A block parameter whose incoming values share one term
   keeps it. Rule 10 leaves `DEFERRED`.

**Guarantees affected:** G5 is now checked (N0401–N0403, rule 10), and no request is ever sent
twice. None weakened.

**Consequences:** `01` §7, `03` §8, `05` §4 and `08` are updated. The roadmap's Idempotency (G5)
item is ticked once ADR-0027 (d) is amended (2026-11-09) so that N0006 blocks only the
`nolos test --simulate` item. Host retries by invocation id remain M3's open runtime item.

## ADR-0040 — Flow invocations in M3: record, lease, never re-run, `Interrupted` until resume
**Status:** Accepted
**Context:** M3's last item is flow invocations and the host retry by invocation id (ADR-0025
C1, `03` §8). ADR-0025 records the invocation "in the transaction of the flow's first segment"
and lets a retry "await it if the flow is still running". In M3 segments are not transactions
and nothing resumes from a checkpoint (ADR-0036): resume is M4's **Atomic segments** and
**Durable segmented flows**. Telling a slow run from a dead one also needs a lease, which
`flows` did not have.

**Decision:**
1. **A retry after a crash never re-runs the flow and never resends** (ADR-0039). In M3 it
   returns `Interrupted`, which is journaled (`invocation_interrupted`). M4's resume replaces
   `Interrupted`.
   - **`Interrupted` is never silent.** The retry escalates every hold or collection the
     crashed run made and still owned, if it is `Reserved` or `Pending`, with its hold id, its
     state and the invocation id in the escalation's context. A hold a scheduled `defer` took
     over is the scheduler's, not the run's.
   - The run releases a hold to its `defer` once `schedule` has returned. A crash in between
     leaves the hold to both: the retry escalates it, and the ledger then refuses the arm's
     `post` or `void` on an escalated hold, so nothing moves twice and a person sees it.
     Releasing before scheduling would instead risk a hold nobody owns.
   - Escalations happen before `Interrupted` is recorded, under the retry's lease: a crash
     during them leaves the row running, and the next retry escalates what is still
     `Reserved` or `Pending`.
2. **The invocation is recorded in its own transaction**, just before the flow's first ledger
   instruction. Recording it in the first segment's transaction comes with M4's Atomic
   segments. A crash between the two leaves an invocation with nothing done, and a retry gets
   `Interrupted` with nothing escalated.
3. **Leases.** `flows` gains `lease_owner` and `lease_until` (migration `0003_invocations`, `07`
   §2), and `flow_holds` records the holds a run made. The run renews its lease before each
   ledger instruction once half of it has passed (5 minutes by default), and stops with
   `LeaseLost` if another owner took it. A retry gets:
   - **done:** the recorded result;
   - **a live lease:** it waits, on a shared promise in the same process, by polling the row
     otherwise;
   - **an expired lease:** it takes the lease over, then `Interrupted` as in 1;
   - **other arguments or another flow:** `InvocationMismatch`, and the flow does not run.
4. **Generated code exports a `flows` table** per module, by full name, and
   `createRuntime({ flows, invocations })` takes it; `rt.invoke(flow, args, { invocationId })`
   runs one. Results are stored as JCS-canonical JSON with bigints, amounts, decimals and
   percents tagged, and decoded back into runtime values (flow results are Copy, H4). The
   argument hash is SHA-256 of the arguments' canonical JSON, like `requestHash`.
5. `Ledger.escalate` takes an optional `context`, stored in the escalation's payload.

**Guarantees affected:** none weakened. A host retry never re-runs a flow, and an interrupted
run's money is always in front of a person until M4 resumes it.

**Consequences:** M3's runtime item is complete. M4's Atomic segments item records the
invocation in the first segment's transaction, and its Durable segmented flows item replaces
`Interrupted` with resume.

*Added 2026-11-15, at the review of the defer window:* the scheduler must close a row whose hold
was escalated in that window, not retry it. Before running an arm, the `DeferScheduler` checks
the captured holds in the row's transaction; if one is `Escalated`, the arm does not run, the
row ends `done` with `refused` (migration `0004_defer_refused`), and a `defer_refused` journal
entry links it to the hold's open escalation. Until this, the ledger's refusal rolled the row
back and it was leased again after every lease, for ever. The scheduler's `journal` is now
required.

## ADR-0041 — Pending stays local: the allowed moves, and the start of the typestate lattice
**Status:** Accepted
**Context:** M4's first item enforces N0111, N0112 and verifier rule 8 (ADR-0023, moved here by
ADR-0033). `03` §4 lists the only moves a `Pending` value may make: into `post`, `void`,
`escalate` or a `defer reconcile` capture. Three uses the language already relies on are not on
that list, and N0111 needs to know a hold is `Pending` before the Typestate item exists.

**Decision:**
1. **Three more allowed moves** keep a `Pending` value in its body:
   - consuming a hold-bound probe through `R::status(p)` / `p.status()` (ADR-0024, ADR-0032);
   - moving a probe into a `defer reconcile(p, …)` header;
   - `match` on an `Outcome<ι>`.
   Values bound in match arms (`r`, `why`, `p`) are hold-bound evidence and stay local: N0111
   applies to them. Evidence types cannot be written (N0312), so a function can neither take nor
   return one; storing one in a tuple, record, list or variant is N0111.
2. **N0111 is reported** where a `Pending` hold or collection, or hold-bound evidence, is passed
   to a `fn` or `flow`, returned, or stored in a tuple, record, list or variant. Moving it into
   another local, or a block parameter in the IR, keeps it here.
3. **"May be `Pending`" is the first element of the typestate lattice**, not a separate pass:
   `nolos-check`'s `typestate` module tracks each hold and collection local as a set of states,
   joined by union. A rail call makes its hold or collection argument `Pending` on that path,
   a written type means `Reserved`, and a `defer` arm starts from the state at its `defer`
   (roadmap decision (g)). The Typestate item extends the set with the automaton's other states.
4. **N0112** is checked in typeck on every expression's resolved type: where a list's element
   holds a hold or collection, its other components must be Copy, and a list of linear values
   may not contain another such list.
5. **Verifier rule 8** re-checks all of `05` §4's clauses: no `Pending` value or hold-bound
   evidence as a `call` argument, a `return` operand or an aggregate component; a `rail.call` on
   a `Collection` names the binding that created it; flow signatures are Copy. It leaves
   `DEFERRED`; its tripwire stays tied to the item. Hand-written `.kir` fixtures that declared a
   flow taking a hold become `fn`s, which is what the language allows.

**Guarantees affected:** G1 is now enforced for `Pending` values (N0111, rule 8) and packed
lists (N0112). None weakened.

**Consequences:** `03` §4 and `01` §5 list the three moves. The roadmap's Typestate item builds
on the `typestate` module.

## ADR-0042 — Typestate: one code per mistake, defer arms, and capture on a collection
**Status:** Accepted
**Context:** M4's Typestate item implements `03` §5 for `Hold` and `Collection` (roadmap
decisions (b)–(i)) on the lattice ADR-0041 started. `01` §5 makes a use after a terminal
transition N0103, while linearity already reported such a use as N0101 (ADR-0030). Two rejected
transitions cannot be written, and `capture` or `split_by` on a collection was N0313.

**Decision:**
1. **One mistake, one code.** For a hold or collection, a use after `post`, `void`, `capture`,
   `split_by` or `escalate` is **N0103**, naming the state ("`hold` is Posted"). Linearity drops
   its N0101 for those uses only; N0101 stays for every other move. The other way round, a hold
   that is linearity's mistake (moved inside a loop, N0106, or used after a move that is not a
   transition, N0101 or N0104) gets no N0103 for the same cause: linearity reports the typestate
   findings and filters them. A test checks that no fail case reports N0101 and N0103 at the same
   place.
2. **Defer arms (decision (g)).** A hold enters each arm of a `defer reconcile` in its state at
   the `defer`: `Pending` after `Unknown`, or `Reserved` for a hold captured unsent. In MIR an
   arm continues its body's path; in the IR an arm's parameter is `Pending` when the value
   captured at its `defer.schedule` was.
3. **`capture` and `split_by` on a `Collection` are N0103**, reported by the type checker
   instead of N0313: a collection sets nothing aside (`03` §5, review R5).
4. **Unwritable transitions.** `post` from `Reserved` and `void(Abort)` from `Reserved` need
   evidence for a hold that was never sent. Evidence exists only in the arms of the rail call
   that made its hold `Pending`, and N0107 ties it to that hold, so these are tested by rule 4's
   `.kir` files and by a source case where posting a `Reserved` hold with another hold's receipt
   is N0107.
5. **The automaton** is `03` §5 exactly: `Reserved`, `Pending`, `Posted`, `Voided`, `Captured`,
   `Split`, `Escalated`, with no `Expired`. A copy of a hold keeps its states, and so does a hold
   taken back out of an aggregate built from holds; a written type means `Reserved`. **N0102**
   names the non-terminal states a hold may end in ("`Hold<XAF>` `hold` may reach end of flow in
   state Reserved"). **N0108** is `escalate(p)` with a hold-bound probe and no hold.
6. **Verifier rule 4** re-checks the automaton on the IR from the `Pending` dataflow of rule 8,
   and leaves `DEFERRED`.

**Guarantees affected:** G3 is now enforced (N0102 with its state, N0103, N0108, rule 4). None
weakened.

**Consequences:** `01` §5 and `03` §5 say how a use after settling is reported. Only rule 9's
reconciliation-context part remains deferred (G4).

## ADR-0043 — Atomic segments: segment functions, resume by lookup, PIN, outbox, fallback
**Status:** Accepted
**Context:** M4's **Atomic segments** item makes generated code crash-safe (ADR-0036): each
segment one ledger transaction, resume from checkpoints, then no `allowNonDurable` and no NOT
CRASH-SAFE header. It overlapped the **Durable segmented flows** item, and left open how code is
shaped, what a checkpoint may hold, what a re-run segment does to notifications, and when a
retry cannot resume.

**Decision:**
1. **The split.** Atomic segments covers flows and durable functions with resume: segment
   transactions, persisted checkpoints with frames, the invocation recorded in the first
   segment's transaction (ADR-0040's note), and removing the flag and the header. Durable
   segmented flows keeps multi-segment defer arms, key binding (`DuplicateKey`), "not found"
   finality (A4), deposits and the simulator's `crash_after(n)` equivalence.
2. **One function per segment, plus a dispatcher.** Segment 0 starts a durable function; segment
   *k* starts after checkpoint *k*'s network step (a rail call, an FX quote or a durable call),
   with that checkpoint's live values and the step's result. A segment runs in one ledger
   transaction, which ends with the write-ahead and the checkpoint row, or with the result. The
   network step happens outside any transaction. After a crash, a rail call's outcome comes from
   the adapter's `lookup` under its key only, never a resend (ADR-0025 H1, ADR-0039); a quote is
   asked again (it moves no money); a durable call starts its callee. Output stays
   deterministic.
3. **What a checkpoint holds.** Linear values by amount (`Money`, `Remainder`) or id (holds and
   collections), re-issued on resume; Copy values as JSON (`encodeValue`). **A `Pin` is never
   persisted:** one live across a checkpoint is **N0608**.
4. **A notification outbox.** `sms` writes to the outbox inside the segment's transaction; sending
   happens after commit, idempotently by (invocation, segment, index). A segment that is run again
   after a crash wrote nothing, so it never sends twice.
5. **The fallback.** `Interrupted` with escalation (ADR-0040) remains only for a retry whose
   recorded IR hash differs from the generated code's: resuming would run other code from saved
   state. It is journaled with both hashes. Every other retry resumes.

**Guarantees affected:** none weakened. A crash at any point now ends in the same ledger state as
the run without it, with no request sent twice.

**Consequences:** `allowNonDurable` and the NOT CRASH-SAFE header are removed; their tripwire now
checks that both are gone. New code N0608.

**Implementation notes** (added with the implementation; the decisions above are unchanged):

- A crash after a rail step's write-ahead commits but before the request leaves is never
  followed by a send: the retry's lookup finds nothing, and the run takes its `Unknown` path,
  exactly as if the request had been lost on the way (decision 2, ADR-0025 H1). The crash tests
  compare that case with a run whose request was dropped.
- A crash after the last segment commits leaves the result recorded and its outbox entries
  unsent. A retry that finds the result sends them first, under the same ids, then returns it.
- `rt.withLedger(tx)` also binds the journal to `tx` when the journal can join it
  (`JournalSink.within`, implemented by `PostgresJournal`). A generated arm run by the
  `DeferScheduler` so journals in the arm's own transaction, as `07` §3 requires. Before this, its
  entries went through a transaction of their own.
- Generated functions declare only the locals their body reads and name an unread parameter
  `_x`, so every module passes `tsc` with `noUnusedLocals` and `noUnusedParameters` (a segment
  reads only part of its function). The journal records no function values (the `split_by`
  closure): the split is journaled by the holds it makes.

## ADR-0044 — Durable segmented flows: arms as segments, scheduler stores, outbox ids, DuplicateKey, deposits, A4 as evidence
**Status:** Accepted
**Context:** M4's **Durable segmented flows** item, as ADR-0043 decision 1 split it, keeps
multi-segment defer arms, key binding (`DuplicateKey`), "not found" finality (A4), deposits and
the simulator's `crash_after(n)` equivalence. At its check:
- arms with rail calls and SMS already compiled, but ran whole inside the scheduler's
  transaction, with the request inside it, and the scheduler left `running` rows alone, so
  ADR-0025 H3 (an arm's first segment commits with the row's move to `running`, a resumed arm
  continues from its last checkpoint) did not hold;
- an SMS in an arm was sent inside that transaction, so a serialization retry could send it
  twice;
- only Postgres had a scheduler, so arms could not be crash-tested in memory;
- a key bound to another hold, and a collection posted before its deposit, were internal errors
  rather than the outcomes `07` describes;
- `not_found_final_after` and `idempotency_retention` never reached the runtime, so A4 was not
  recorded and `until` was never clamped;
- there is no simulator yet (`nolos test --simulate` is the next item).

**Decision:**
1. **`crash_after(n)` is a fault of the TypeScript test harness** for now: the process crashes
   after its *n*-th effect, counting committed segments and network steps (a request sent, a
   status asked, a quote asked). The run is then retried by another process, and must end as
   the run without the crash, up to generated ids. The simulator item reuses the same fault.
2. **Arms are compiled into segments** and run through the same dispatcher as flows (ADR-0043),
   over the defer row instead of an invocation. This makes ADR-0025 H3 hold:
   - an arm's first segment commits in the transaction that re-checks the row's lease version
     and moves it to `running` with its arm (or to `done`, for an arm of one segment);
   - each later segment keeps the lease, writes the row's checkpoint (one per row), and the
     last one moves the row to `done`;
   - network steps happen after commit, outside any transaction;
   - the scheduler leases `running` rows whose lease has lapsed, as it leases due `scheduled`
     ones, and resumes them from their checkpoint, a pending rail step by lookup only, never a
     resend.
   - **Migration `0006_arms.sql`:** one checkpoint per defer row, the IR hash on `defers` (set
     by the arm's first segment), an `interrupted` flag, and `defer_holds` for the holds an arm
     makes.
   - **The fallback**, as ADR-0043 decision 5 for flows: a running arm whose recorded IR hash
     differs from the generated code's is not resumed. Its captured holds, and holds it made,
     still `Reserved` or `Pending` are escalated, `defer_interrupted` is journaled with both
     hashes, and the row ends `done`, `interrupted`.
   - Generated modules no longer export `defers(rt)`. An arm is the durable function
     `<defer id>$<arm>` of the `segments` table, whose inputs are the captured values, then the
     outcome's payload (none for `timeout`). The scheduler takes the table and a runtime.
3. **The `DeferScheduler` is one core over a `DeferStore`**: `InMemoryDeferStore` beside an
   `InMemoryLedger`, and `PostgresDeferStore`. Both implement the `07` §3 contract, the refusal
   of an escalated capture (ADR-0040) included; `InMemoryDefers` stays as a recording test
   double.
4. **The outbox has exactly one owner per notification**, an invocation or a defer row
   (`outbox.defer_row`, migration `0006`). Notification ids are `inv:<id>:<n>:<i>` and
   `defer:<row>:<n>:<i>`, so a host's invocation id can never collide with a defer row's. This
   replaces the `<invocation>:<n>:<i>` ids of ADR-0043 decision 4; nothing else of it changes.
5. **`DuplicateKey`.** `markPending` reports a key already bound to another hold instead of
   failing: the hold becomes `Pending` under that key without binding it, nothing is sent, and
   the program receives `Aborted(DuplicateKey)`, journaled as `duplicate_key` in the segment's
   transaction (ADR-0024 decision 1, ADR-0025 H1). The checkpoint records it, so a resume
   delivers the same abort and never asks the rail, whose answers under that key are about the
   other hold. N0402 rules out such a reuse on one path, so it arises across invocations.
6. **Deposits against reports** (ADR-0025 H4). For a collection, the runtime delivers
   `Committed` only if its recorded deposit equals the expected amount; otherwise the program
   receives `Unknown` and a reconciliation exception is opened, once per collection and cause,
   through the new `Ledger.exception(...)` (an `exception` escalation). An abort for a
   collection that has a deposit, and a timeout with no full deposit, also open one. The check
   runs in the transaction of the segment (or arm) the outcome is delivered to.
7. **Finality and retention reach the runtime.** The generated rail spec carries
   `notFoundFinalAfterMs` and `idempotencyRetentionMs`. When a segment schedules a `defer` on a
   hold-bound probe, the runtime passes the hold's write-ahead (checkpoint) time as `sentAt`
   and the adapter's retention, so `until` is clamped and the clamp journaled (`07` §3 step 1).
8. **A4 is evidence only.** A lookup's "not found" stays `Unknown` to programs, always (ADR-0025
   H1 unchanged). When a "not found" arrives at or after the key's write-ahead time plus
   `not_found_final_after`, the runtime records it once on the key (`idem_keys.never_received_at`)
   and journals `never_received` in the same transaction: the "never sent" evidence a person
   uses to refund (ADR-0025 decision 8). An opt-in `not_found_aborts` was proposed and **not
   approved**; it is a post-pilot candidate (`11`), only if pilot data shows never-sent
   escalations are frequent.

**Guarantees affected:** none weakened. Arms now run once and never resend across crashes; a
reused key is never sent; a collection is never `Committed` without its deposit.

**Implementation notes** (added with the implementation; the decisions above are unchanged):

- A crash after an arm's last commit leaves its outbox unsent, as for flows (ADR-0043's note).
  The last segment leaves the row `done` with its worker's lease, released once the outbox is
  sent; a lapsed lease on a `done` row is leased again, and the worker sends what is left under
  the same ids.
- The refusal of an escalated capture (ADR-0040) and the deposit check of decision 6 run in one
  transaction that re-checks the lease, just before the arm's first segment. A hold escalated
  between the two makes the arm's `post` or `void` fail and roll back; the row is leased again
  and refused then.
- The arm fallback escalates the holds the arm made as well as those it captured: both would
  otherwise be left `Reserved` or `Pending` with nobody to settle them.
- Generated code leaves out a copy into a block parameter that nobody reads (a match payload
  bound to `_`), as it already left out unread locals (ADR-0043's note).

**Consequences:** `07` §2 (migration `0006`), §3 (steps 4 and 5), its table rows and §4; `06`
(arms as segments, the rail spec); `10` (the arm crash tests). `tests/codegen/ts/arms.nolos`
exercises arms with rail calls, SMS and a durable call.

## ADR-0045 — `Aggregator_Generic`: a built-in adapter, and N0917 until non-final aborts are enforced
**Status:** Accepted
**Context:** Prompt 33 asked for more adapters. ADR-0037 already ships `Mojaloop_FSPIOP_v1_1`,
and `payroll` and `remittance` already build to TypeScript. `Aggregator_Generic` was a name in
the prelude (`rails::aggregator`) with no operations (`01` §4, `08` §2). The roadmap's M4 Adapters
item still listed "resending under `replay`" and "status polling in the generated clients",
which ADR-0039 superseded. Checking also found that `aborts_final = false` was parsed but never
enforced: the generated spec does not carry it, and `HttpRail` delivers any mapped failure as
`Aborted` at once, so an adapter that declared it would abort before the failure is final
(ADR-0022, `08` §1).

**Decision:**
1. **The roadmap item is corrected and split.** "Resending under `replay`" and "status polling"
   are struck (ADR-0039: never resend, one lookup, polling is the program's `defer reconcile`).
   `Aggregator_Generic` is its own item; callbacks, `nolos.toml` `[rails]` user adapters, an FX
   adapter's `rate_source`, and enforcing `aborts_final = false` (then lifting N0917) stay in a
   later one.
2. **`Aggregator_Generic` is built in** (ADR-0037 decision 8): `rails/aggregator_generic.rail.nolos`,
   embedded like the other two, copied byte for byte into `08` §1. `import rails::aggregator`.
3. **Its operations** are `payout(hold: Hold, to: Msisdn, key)`, outbound, and
   `charge(c: Collection, payer: Msisdn, key)`, internal. Our key is the aggregator's id for the
   request, so `lookup GET "/payouts/{key}"` (and `/charges/{key}`) is key-addressable, and the
   response echoes it: an answer about another key is `Unknown` (ADR-0038). `COMPLETED` maps to
   `Committed`, `FAILED` to `Aborted`, and `ACCEPTED`, `SUBMITTED`, `ENQUEUED` and `_` to
   `Unknown`.
4. **Finality:** `aborts_final = true`, `not_found_final_after = 120s`,
   `idempotency_retention = 30d`.
5. **`idempotency = reject`:** a 409 is `Unknown`, and is not followed by a lookup (ADR-0039
   decision 3).
6. **N0917.** Until `HttpRail` enforces non-final failures, the loader rejects
   `aborts_final = false` (with `abort_final_after` declared; without it, N0904 as before), so no
   adapter can be loaded whose failures would be delivered as final too early.

**Guarantees affected:** none weakened; G2 is strengthened: an adapter whose failures are not
final cannot be loaded until the runtime honours it.

**Consequences:** New code N0917 (`09`, `docs/diagnostics/N0917.md`, a loader fail case). `01`
§4 lists the operations; `08` §1 gains the file; the loader test no longer excludes the adapter.

## ADR-0046 — `nolos-sim` core: the runtime's contracts over verified IR, and the invariants it checks
**Status:** Accepted
**Context:** Prompt 34 asked for the simulator's core: an interpreter for verified IR with an
in-memory ledger, a virtual clock, scripted rails, the defer scheduler, segments and the outbox,
following the TypeScript runtime's contracts, with the invariants of `03` §9 checked after each
scenario. The crate was an empty stub. The roadmap item bundled the core with `08` §3's full
fault vocabulary (prompt 35). The prompt's text predates segments, the outbox and never-resend.

**Decision:**
1. **The roadmap item is split:** "nolos-sim core" (this prompt) and "the full fault vocabulary of
   `08` §3" (prompt 35). `nolos test --simulate`, differential testing and `nolos sim serve` stay
   where they are.
2. **Invariants.** After every scenario, and conservation after every committed segment:
   - **conservation** per currency, in `03` §9's buckets: the ledger's double entry balances, the
     program's custody equals the live `Money` and `Remainder` (in frames, stored checkpoints and
     defer captures), and a hold's account holds its amount exactly while it is `Reserved`,
     `Pending` or `Escalated`;
   - **no orphan:** once a flow and its defers are done, no hold is `Reserved` or `Pending`;
   - **totality:** no switch meets a variant it has no arm for;
   - **agreement with the rail:** a posted hold's rail committed it for its amount; a hold voided
     with a rail's abort was aborted by that rail, or never reached it (`DuplicateKey`);
   - **crash equivalence:** a run with a crash ends with the same ledger and journal, up to a
     renaming of hold ids, and the same rail effects, as the run without it (or, for a crash
     between a write-ahead and its request, as the run whose request was lost, ADR-0025 H1);
   - **no request sent twice for one key, no segment applied twice, no SMS sent twice.**

   Settlement, evidence-based closing and the 10k-case property suite are out of scope.
3. **The ledger is a Rust port of `InMemoryLedger`,** tested against the cases of
   `runtime/ts/test/conformance.ts`. It must also pass the shared JSON conformance suite once
   prompt 45 creates it; differential testing (prompt 37) is the drift check.
4. **Segments come from the IR's suspension points,** exactly those of `nolos-codegen-ts`'s
   `segment.rs` (a checkpoint followed by `rail.call`, `probe.status` or `fx.quote`, or a durable
   `call` with a frame). A segment's effects apply at its commit or not at all. `crash_after(n)`
   (ADR-0044 decision 1) counts what the TypeScript harness counts, `commit:<step>` per segment
   and `rail`, `status`, `quote` per network step, in flows and in arms alike. A crash discards
   the frames in memory and keeps the durable state; a retry resumes like the dispatcher: a
   pending request by lookup only, unsent outbox entries first, `Interrupted` only on another IR
   hash.
5. **Scripted rails** render an outcome into an answer through the adapter's `response` paths and
   `map_state`, and read it back with a Rust port of `HttpRail`'s rules: an exact amount, the key
   echo, a missing field or unmapped state as `Unknown`, one lookup after a transport `Unknown`.
   Transport faults belong to prompt 35.
6. **The runtime contracts are ported as they are:** `DuplicateKey` never sent, deposits recorded
   by the rail and checked against reports, A4 as `never_received` evidence, the `until` clamp,
   the scheduler with its refusal and the arm fallback, and the outbox with `inv:` and `defer:`
   ids.
7. **The programs:** `p2p`, `cash_out`, `merchant_pay`, `remittance` and `payroll`, and the codegen
   programs `durable`, `arms` and `aggregator`, with inputs set up in the Rust tests.
   `offline.nolos` (M8) and `tests.nolos` (`nolos test`, prompt 35) are not run.
8. **A violation fails loudly,** naming the scenario, the effect number and the invariant. Each
   invariant has a deliberately broken case proving its check can fail.

**Guarantees affected:** none weakened; the simulator checks them.

**Consequences:** `nolos-sim` gains its core. `10` describes its tests; `08` §3 says which faults it
runs now.

**Implementation notes** (added with the implementation; the decisions above are unchanged):

- A crash once a request was sent is compared with the run whose rail answered its decision at
  once: the retry learns a "not yet" request's fate by lookup, after the rail decided, so the
  program takes the decided path directly (the TypeScript harness's fake rails always answer
  final, so it never meets this).
- Crash equivalence leaves out of the journals it compares exactly one kind of entry,
  `never_received` (A4 evidence, ADR-0044 decision 8), and nothing else: every other entry, its
  kind and its payload (hold ids renamed), is compared in order. `never_received` records when a
  lookup happened, and a retry's later lookup may cross `not_found_final_after` where the run
  without the crash did not. The filter is the single `kind != "never_received"` in
  `nolos-sim`'s `check::snapshot`.
- A scheduled defer row is due at its next run or at `until`, whichever comes first, so a
  timeout is never later than `until`. The TypeScript scheduler had the same bug: both
  `InMemoryDeferStore` and `PostgresDeferStore` leased a scheduled row only at `next_run_at`, so
  when `until` fell between two runs, the timeout arm ran at the next run instead. Both now lease
  it at `until` too (`07` §3 step 2), and the scheduler suite tests it on memory, PGlite and
  Postgres.
- A `split` whose parts do not fit stops the simulation with `SimError::SplitFailed`: `05` §2's
  "the function stops and what it owns is escalated" is not in the TypeScript runtime either,
  and no program the simulator runs can fail a split.
- `IdemKey::from` and `key.derive` digest the simulator's own canonical text of the value: keys
  are deterministic in the simulator, but not yet byte-identical with the runtime's, which is
  differential testing's to check (prompt 37).

## ADR-0047 — The fault vocabulary, a typed test prelude, and `nolos test`
**Status:** Accepted
**Context:** Prompt 35 asked for every fault of `08` §3 in `nolos-sim` and for `nolos test <file>
--simulate <faults>`, with `@test` functions using `simulate()`, `run_until_idle()`,
`balance()` and `assert` run on the simulator, and `examples/tests.nolos` passing. The test prelude
had names but no types (the N0006 note, ADR-0027 (d)), `@test` bodies had no IR, callbacks are
not built (they are in the later Adapters item), and the runtime did not open the exception
ADR-0023 requires for a committed amount other than the hold's.

**Decision:**
1. **The roadmap item is split:** the soundness property suite (10k cases) is its own item.
2. **A typed test prelude, with no new opcode.**
   - `simulate(R, [Fault]) -> Sim`, `sim.balance(x) -> Amount<XAF, 0>`, `sim.run_until_idle()`,
     `ledger.balanced() -> Bool`, `assert(Bool)`, the fixtures (`test_customer: Customer`,
     `test_agent: Agent`, `test_merchant: Merchant`, `test_wallet: Wallet`), and `Fault`, a
     prelude enum whose values are `08` §3's constructors.
   - `@test` bodies go through the full checker: types, linearity, typestate and idempotency.
   - In IR, a `@test` function is its own kind (`test`), never durable. The test prelude is
     built-in externs (`test::simulate`, `test::balance`, `test::run_until_idle`,
     `test::assert`, `test::balanced`, one `test::<fault>` per fault constructor with
     arguments, and the fixtures); a fault without arguments and `ledger` are words. A call
     from a test to a flow or durable fn is the host invoking it, with no frame.
   - **Verifier rule 13:** a `test::` extern, and a durable call without a frame, appear only
     in a `test` function.
   - `nolos build` leaves `@test` functions out; `05` describes all of this.
3. **N0006 is retired**, never to be reused: `09` and its doc say "retired (ADR-0047)", and its
   tripwire and the `mir.rs` note filter are updated.
4. **`late_success_after_abort(after = D)`:** the rail reports a failure, then commits after `D`.
   With `aborts_final = true` (every loadable adapter, N0917), that breaks A1, and the simulator
   reports it as the rail contradicting itself, not as a program bug. A test fails if the late
   commit is not reported. The runtime's journal entry and escalation for it wait for the
   callbacks item, which is where a late report can arrive.
5. **`commit_amount(n)`:** the `Unknown` answer is marked as an amount mismatch
   (`amountMismatch`, beside `notFound`), and the deposit check opens a
   `commit_amount_mismatch` exception and journals it, in the TypeScript runtime and the
   simulator alike (ADR-0023).
6. **Callbacks, modelled without them** until the callbacks item revisits them:
   `lost_callback` is an answer that says "pending" and no event after it, so only the program's
   polling (`defer reconcile`) learns the outcome; `duplicate_callback` is the rail's event
   delivered twice: a collection's deposit twice, recorded once (ADR-0025), and an outbound
   hold's late answer twice, which runs no arm twice.
7. **Faults compose by facet,** and two faults on one facet are an error:
   - **answer:** `timeout`, `http_5xx_but_done`, `duplicate_rejected`, `commit_amount`;
   - **fate:** `ok`, `fail`, `late_success`, `late_failure`, `stuck_pending`, `not_found`,
     `late_success_after_abort`, `lost_callback`;
   - **deposit:** `excess_deposit`, `deposit_mismatch`, `duplicate_callback`;
   - **process:** `crash_after`, `host_retry`;
   - **program:** `reuse_key`.
8. **What the faults mean** where `08` §3 leaves it open: `timeout` loses the answer while the
   rail has the request, whose fate facet decides it, and one lookup follows (ADR-0039);
   `not_found(after = D)` is a request the rail never received, lookups saying "pending" before
   `D` and "not found" after, with A4 evidence once final and the program reaching `Timeout`;
   `reuse_key` is a second invocation with the same key (`Aborted(DuplicateKey)`);
   `host_retry(n)` is n more invocations with the same id (the flow runs once);
   `crash_after(n)` keeps ADR-0044's meaning, and the simulator restarts the process and the host
   retries, so the test goes on.
9. **Rail-side balances.** The scripted rails keep a balance per MSISDN: a `charge` or `debit`
   takes from the payer when the rail executes it, a `payout` or `credit` pays the payee.
   `balance` of a `Customer` reads its rail balance, of a `Wallet` its ledger balance, of an
   `Agent` or `Merchant` its wallet. It returns `Amount<XAF, 0>`; multi-currency test balances
   are a later roadmap item.
10. **Fixtures:** `test_customer` is `+237670000100` with 100,000 XAF at every rail;
    `test_agent` has its own MSISDN and a float wallet with 0 XAF; `test_merchant` its own
    MSISDN, a shop wallet and a name; `test_wallet` holds 100,000 XAF.
11. **`nolos test <file> --simulate F1,F2`** runs each `@test` once per listed fault, added to
    every binding beside the test's own `simulate`. For a file without `@test` functions, it
    runs each flow with fixture arguments chosen by parameter type (an amount defaults to 1,000
    units of its currency).
12. **Every scenario checks every invariant of ADR-0046;** a scenario with `crash_after` is
    compared with the same one without it; each fault has a test showing its run differs from
    `ok`. `nolos test` prints one line per test and fault, with any violation, and exits 1 on
    any failure.

**Guarantees affected:** none weakened. The test prelude is now type-checked, so the
`nolos test --simulate` item's blocker (ADR-0027 (d), amended) is gone.

**Consequences:** `01` §4 (the test prelude's types), `05` (§7, tests in IR, rule 13), `08` §3
(facets and meanings), `09` (N0006 retired), `10`, `11`.

**Implementation notes** (added with the implementation; the decisions above are unchanged):

- **Crash equivalence under time-based faults.** The run a crash is compared with pauses, at the
  same effect, for as long as the restart takes, instead of crashing, so `late_success(after =
  D)` and the defers see the same clock in both runs; a pause right after a write-ahead loses
  that request, which a crashed process never sent (ADR-0025 H1). Comparing with a run that
  never paused would compare different times, not a crash.
- **`run_until_idle` waits for the rails too:** it returns once no defer row is open and no rail
  has an event still due (a late fate, or the late commit of `late_success_after_abort`).
- **Tariffs have no IR until M5,** and `cash_out`'s fee is one. `nolos test` reads each tariff's
  rows from the checked package and gives the simulator a function over them; the simulator's
  own tests give it a fixed fee.
- **Durations in test calls** (`late_success(after = 75s)`) are `const.dur` values, and
  `simulate`'s rail binding a `const.item` of type `Rail`, so the calls verify under rule 2.
- **Fixtures by type** cover records of the program and lists too (`[Employee]`: two elements,
  each string distinct, so keys derived from them differ).
- `examples/tests.nolos` passes, and fails its own `assert` under `crash_after(1)`, as it should: a
  crash right after the write-ahead means the request is never sent, the customer is never
  charged, and the hold is escalated.

## ADR-0048 — A failed split stops the flow and escalates everything it owns
**Status:** Accepted
**Context:** `01` §5 says a failed split assertion (a `split_by` of a hold, or a `split` of
`Money`, whose parts the checker could not prove, N0110) stops the flow and atomically escalates
everything it owns, creates no parts, and deletes the flow's checkpoints in the same
transaction; inside a defer arm it stops that arm only. Neither side did it: the TypeScript
runtime threw `SplitFailed` to the host, and `nolos-sim` stopped with `SimError::SplitFailed`
(ADR-0046's note).

**Decision:**
1. **Everything the flow owns, per `01` §5:** every hold and collection, every piece of evidence
   with its hold (a plain `Probe` alone), all `Money` and `Remainder` to suspense, one record
   each. No part is created. The run's checkpoint is deleted in the same transaction.
2. **"The flow" includes its caller frames:** what is escalated is the failing frame's `owned`
   list (verifier rule 11), the split's own input (the parent hold, or the `Money` split), and
   the live linear values of every caller frame. In a defer arm, the same within the arm's run.
   Values a scheduled `defer` owns are not the flow's.
3. **One transaction:** the failing segment's work before the split, the escalations, the
   journal entry and the end of the run commit together.
4. **A `stop` step.** Code generation wraps each runtime-checked `split` and `split_by`; a
   `SplitFailed` becomes `{ tag: "stop", reason: "split_failed", owned }`, which the dispatcher
   handles in the segment's transaction. The simulator's interpreter returns the same step, and
   `crash_after(n)` counts `commit:stop` the same way on both sides.
5. **What the host sees:** `rt.invoke` returns `{ tag: "Stopped", invocationId, reason:
   "split_failed", escalated }`, and a retry returns the same result; `rt.run` rejects with
   `FlowStopped`, never `NolosInternalError`; a defer arm's row ends `done` with `stopped`
   (migration `0007_stopped.sql`).
6. **Escalation context and journal:** each escalation carries `{ reason: "split_failed",
   invocationId or defer, holdId, state }`; one `split_failed` entry names the function, the
   amount, the parts' total and every escalation.
7. **Tests:** `tests/codegen/ts/split_failure.nolos`, with a flow whose `split` does not fit, a
   defer arm whose `split` does not fit, a `split` failing inside a `for` over `split_by` parts,
   and a `split_by` whose parts do not add up; on memory, PGlite, Postgres and the simulator,
   each asserting a balanced ledger, no orphan holds, the expected escalations, one POST per key,
   and crash equivalence under `crash_after(n)` at every effect.

**Guarantees affected:** none weakened: a failed assertion now leaves nothing orphaned and no
money unaccounted for, instead of an error the host had to handle.

**Consequences:** `07` §2 (migration `0007`), §3 and the invocation row; `06` (the `stop` step);
`10`; the roadmap's split-failure item.

## ADR-0049 — The soundness property suite: scope, generator, faults and CI
**Status:** Accepted
**Context:** Prompt 36 asked for the soundness property suite of `03` §9 and `10` §3: random
well-typed flows × random fault scripts on `nolos-sim`, 10k cases in CI. The prompt's text
predates ADR-0046–0048. `03` §9 lists settlement bounds and evidence-based closing of
escalations, which the simulator does not model (ADR-0046 left them out); `10` §3 and the prompt
list different constructs; `10` §3 draws `late_success_after_abort`, which breaks A1 on purpose;
`10` §4 says 1M nightly while the roadmap puts that in M10; `10` names `tests/soundness/`, which
is not a crate.

**Decision:**
1. **What the suite checks:** every invariant of ADR-0046 (conservation after every committed
   segment, no orphan, totality, agreement with the rail, no request, segment or SMS twice),
   crash equivalence, and **termination as a step bound per case** (`Program::step_limit`: a
   case that executes more instructions, or whose scheduler does not settle, fails with
   `SimError::Termination`). Settlement bounds and evidence-based closing of escalations, human
   resolution included, are a new roadmap item before the pilot gate; `03` §9 and `10` §3 say
   so.
2. **The generator** draws a recipe and renders it as Nolos source, from the union of `10` §3's
   list and the prompt's: `reserve`, `expect`, `split` (literal parts, or a flow parameter, so
   the runtime check can fail, ADR-0048), `split_by` over a list parameter (whose total can
   differ), `hold_funds`, `capture`, `convert` (at the simulator's fixed FX rate), rail calls on
   two bindings (`replay` and `reject`), `match` on `Outcome`, `p.status()`, `defer reconcile`
   with its three arms, `escalate`, `credit`, a durable fn call, a frameless fn call and `sms`,
   nested up to depth 2. Every recipe goes through the whole checker and lowering; one the
   checker rejects is discarded.
3. **Faults** are drawn per binding by facet (ADR-0047 decision 7): answer, fate and deposit;
   then the process facet (`crash_after(n)`, `host_retry(n)`) and the program facet
   (`reuse_key`) for the case. `late_success_after_abort` is drawn too: such a case passes only
   when a request reached that binding and the simulator reported the A1 contradiction, and
   nothing else is violated; with no request on that binding, nothing may be violated.
4. **Case counts:** few cases locally (`PROPTEST_CASES`, default 64); a separate CI job runs
   10k with a fixed seed, `NOLOS_SOUNDNESS_SEED`, set in the workflow and printed by the
   suite; a scheduled nightly workflow runs 100k, the count a workflow variable. 1M stays with
   its M10 item.
5. **The suite lives in `crates/nolos-sim/tests/soundness.rs`;** its committed regression cases
   live in `tests/soundness/` and run on every `cargo test`.
6. **Discards:** proptest's reject limit is raised to twice the case count; the suite prints
   the discard rate on every run and fails above 50%.
7. **A failure is a P0** (`03` §9): it is shrunk, the shrunk case is committed to
   `tests/soundness/` as a regression test, the checker or runtime is fixed, and the CHANGELOG
   records it.

**Guarantees affected:** none weakened; the suite checks them. Settlement and evidence-based
closing are not yet checked by a property suite, and the roadmap says so.

**Consequences:** `03` §9, `10` §1, §3 and §4, `11` (the new item), `.github/workflows/ci.yml`
and a nightly workflow, `nolos-sim` (`run_case`, `Program::step_limit`,
`SimError::Termination`).

**Implementation notes** (added with the implementation; the decisions above are unchanged).
The suite's P0s, each shrunk, committed to `tests/soundness/` and fixed:

- **A deposit is matched only by the key of the request it settles** (approved). The in-memory
  and Postgres ledgers and the simulator's credited a deposit to the oldest open collection of
  its binding with room left, so with two open collections a deposit for the second counted for
  the first, its `Committed` report opened a spurious `committed_without_deposit` exception, and
  which collection got which money depended on processing order. `recordDeposit(binding,
  railRef, amount, key)` now credits only the open collection sent under `key` on `binding`; a
  deposit with no key, or a key naming no open collection, goes to `U(K)`; the excess rule is
  unchanged. Migration `0008_deposit_key.sql` records the key. `07` §1 and `08` say so.
  (`late_success_exception.nolos`; the conformance suite's "in any order" case.)
- **A crash in a host retry or a reused-key invocation was not survived** (approved): the host
  restarted and retried only the first invocation, so `crash_after(n)` landing in a
  `host_retry` or `reuse_key` invocation escaped the run. Every host invocation is now retried
  after a crash. (`crash_in_reused_invocation.nolos`.)
- **The run a crash is compared with now loses what a crash loses** (the lost answer approved;
  the pass and `DuplicateKey` rules found by the suite after it; extending ADR-0047's note): a pause right after a network read (a request's answer, a flow's `status`,
  a defer's status) drops that answer and asks again the way the retry does, by lookup; in the
  scheduler, such a pause leaves the row as it was and ends the pass, and a new pass starts at
  once over every due row in order, as the restarted process's does; a pause after the
  write-ahead of a `DuplicateKey` request, which is never sent, loses no request.
  (`late_failure_crash_equivalence.nolos`, `late_success_order.nolos`,
  `crash_in_reused_invocation_collect.nolos`.)
- **The simulator's scheduler processed a duplicate event from a stale copy of its row,** so a
  row whose arm had already run and escalated its hold was marked refused. A row is now re-read,
  and processed only while `scheduled`, as the runtime's lease re-check ensures.
  (`defer_refused_after_crash.nolos`.)
- `run_flow` (`nolos test` on a file without `@test` functions) now reports the conservation
  violations found after each commit, as `run_test` does.
- With the recorded seed, 10k cases pass with a 0% discard rate: the generator renders only
  shapes the checker accepts, so discards measure drift between the generator and the checker.

## ADR-0050 — Differential testing: `nolos sim serve`, exact traces, and the bytes of an IdemKey
**Status:** Accepted
**Context:** Prompt 37 asked for differential testing of the generated TypeScript against
`nolos-sim` through `nolos sim serve`, the bug-corpus entries 2, 4 and 10, and the M4 gate review.
`10` §1 names `tests/diff/` but not how a Rust interpreter and generated TypeScript meet;
ADR-0046 noted that the simulator's `IdemKey` bytes were not yet the runtime's, and nothing
specifies them; the corpus harness compares errors only, while entry 10 names a warning; and the
gate's "all examples pass all fault scenarios" had no test behind it.

**Decision:**
1. **`nolos sim serve <file|package>`** serves each binding's adapter over HTTP from the
   simulator's scripted rails, plus control endpoints: load a scenario, move the shared virtual
   clock, read what the rails saw, and return the simulator's own IR-interpreter trace of the
   same scenario. A vitest harness (`runtime/ts/test/diff.test.ts`) starts it, runs the
   generated code through its real HTTP rail clients with a `ManualClock` kept in step, and
   compares the traces. Scenarios live in `tests/diff/`. A CI job has both Rust and Node.
2. **The comparison is exact after renaming hold ids through a bijection:** balances per
   account, hold states, journal kinds and payloads byte for byte, escalations (kind, hold,
   context), outbox ids and texts, and rail requests (binding, operation, key bytes). Any
   difference is a P0, fixed on the side that contradicts the spec.
3. **The bytes of an `IdemKey`** (`07` §1): `IdemKey::from(v)` is `k:` followed by the first 32
   hex characters of sha256(JCS(journalValue(v))); `k.derive(v)` is `k`, `/`, and the same digest
   of `v`. The simulator matches the runtime. `tests/vectors/idemkey.json` (inputs and expected
   keys) is checked by the TypeScript runtime and the simulator, for Kotlin and Go later.
4. **Scenarios:** every flow with a rail call of every example and codegen program, with
   fixture arguments by type (ADR-0047 decision 11), with no fault and with each fault of `08`
   §3 on every binding, one at a time, `reuse_key` included. `crash_after` and `host_retry` are
   left out: each side already checks crash equivalence against itself.
5. **The corpus harness reads an optional `// Warnings:` line** and checks the warnings exactly,
   as `// Expected:` does the errors. Entry 10 is `Expected: N0102`, `Warnings: N0110`. Entry 2 is
   ported without callbacks, which are not built: a hold whose outcome is never handled, N0102,
   to revisit in the callbacks item.
6. **"All examples pass all fault scenarios"** (the M4 gate) is a simulator test: every example
   flow against every fault of `08` §3, every invariant of ADR-0046.
7. **The roadmap:** "full fault vocabulary" is ticked (ADR-0047 did it); Adapters goes before the
   pilot gate; the `EscalationQueue` resolve API joins ADR-0049's settlement and
   evidence-closing item before the pilot gate; multi-currency test balances go to M5; the
   PGlite speed-up becomes a later chore; differential testing blocks the M4 gate.
8. **TypeScript only.** `08`'s Kotlin and Go clients against `nolos sim serve` wait for M6 and M7.

**Guarantees affected:** none weakened.

**Consequences:** `07` §1 (key bytes), `08` §3 (`nolos sim serve`), `10` §1 and §2, `11`,
`tests/corpus/README.md`, the CI workflow.

**Implementation notes** (added with the implementation; the decisions above are unchanged):

- **What the differences were.** Every one was the simulator writing a value or record otherwise
  than the runtime, which `07` and generated code define; each was fixed in the simulator:
  `Value::journal` is now RFC 8785 of the runtime's `journalValue` (an `Int` is a decimal
  string, a `Result`'s `Err` payload is under `error`, a variant without a payload is its tag
  alone, strings escaped as `JSON.stringify` does, keys sorted by UTF-16 code units), so
  `IdemKey` bytes match the vectors; the runtime-emitted journal entries (`duplicate_key`,
  `defer_refused`, `deposit_mismatch`, `commit_amount_mismatch`, `split_failed`,
  `never_received`, `*_interrupted`) have the runtime's payloads; escalation contexts are the
  runtime's JSON (none for a program's own `escalate`, `{ cause, holdId, detail? }` for an
  exception, ADR-0048's for a stop); and a name operand of `journal.emit`
  (`cash_out::revenue`) is journaled as written, as generated code does. No difference was in
  the ledger, the holds, the outbox or the rail requests.
- **The served rails** take the rail's side only (`Rails::serve`): an answer that never comes
  is status 599 with `x-sim-no-answer`, and the harness's `fetch` waits for `HttpRail`'s own
  timeout; a request's deposits come in `x-sim-deposits` and are recorded before the answer is
  read, as a rail's deposit arrives before its report. The harness drives the scheduler as the
  simulator's `settle` does.
- **N0110 is not emitted.** `01` §3.3 and `09` say the checker proves `Σ parts ≤ m.amount` when
  it can and otherwise warns N0110, but no compiler phase does either: every `split` and
  `split_by` is checked at run time, silently. So corpus entry 10 has `Expected: N0102` and no
  `// Warnings:` line yet; decision 5's harness support is in place for when N0110 exists. What
  counts as provable is a spec decision left open.
- **On PGlite and Postgres (pilot precondition P2, prompt 47; decisions unchanged).** The harness
  runs every program on the in-memory store, PGlite and Postgres. Decision 2's bijection also
  renames a key derived from a hold's number. A `split_by` part's `id` is its hold's number
  (`holdNumber`), and `01` §3.3 only requires it to be unique. The in-memory store and the
  simulator number holds from the counter that wallets and accounts also use; Postgres numbers
  them from its `ids` sequence. So `batch.derive(part.id)` has other bytes on each store, and
  `X/<digest>` is compared as `X/derive(h#n)` when the digest is that of a hold number in the
  trace. A part keyed with the wrong hold's number still differs. The run found three bugs in the
  Postgres stores, none in the simulator:
  - captured `Amount`s, `Decimal`s and `Percent`s lost their class through the defer store;
  - the journal's head query sorted `seq` as text, so the twelfth entry collided;
  - a run's or arm's hold list was sorted by text id.

## ADR-0051 — Effects and budgets (G4): inferred rows, costs, deadlines, and a binding's timeout
**Status:** Accepted
**Context:** Prompt 38 implements M5's **Effects + budgets (G4)** item. `03` §7 names the effect
row and N0601–N0606 but not what an operation costs, how a rail call's lost answer counts, what
`within D` measures, or how the checker learns a loop's length. Checking the prompt against the
docs also found that a rail binding's options (`timeout`, `idempotency`, `async`) were parsed and
then dropped: nothing used them. Decisions D1–D7 and A were approved before any code.

**Decision:**
- **D1 (scope).** This item is effect inference and N0603, N0604, N0605 and N0606. Session
  budgets (N0601) and screen length (N0602) move to the Sessions item, where sessions get
  bodies.
- **D2 (rail cost).** `lat(R::op(…))` = `2 × t(R)`, where `t(R)` is the binding's own `timeout`
  if it has one, else its adapter's: the request waits at most `t(R)`, and a lost answer or 5xx
  gets exactly one lookup (ADR-0039), which waits as long again. `merchant_pay`'s binding gets
  `timeout = 1500ms` and keeps `within 4s` (the checker's worst case is 3200 ms); with the
  adapter's 3 s it would be 6200 ms, over the deadline.
- **D3 (other costs).** Each ledger instruction (`reserve`, `expect`, `post`, `void`, `credit`,
  `capture`, `hold_funds`, `split_by`, `convert`, `absorb_into`, `escalate`) costs `[ledger]
  latency` from `nolos.toml` (default 50 ms). `journal.emit` and `sms` cost nothing: they leave
  after the commit. `p.status()` costs one timeout of its binding; when the checker cannot tell
  the probe's binding, it charges the largest timeout of the package's bindings, a sound
  over-approximation. A call to a durable `fn` or flow costs the callee's own worst case.
  `defer` arms cost nothing to the function that schedules them. `fx::quote` costs the new key
  `[fx] quote_latency` (default 1 s), documented in `nolos.toml.example`. A malformed latency is
  N0909.
- **D4 (loops).** Only a literal list has a known length. A `for` over any other list in a
  `within` flow whose body costs time is N0605. Bounded list types are possible future spec
  work, not planned.
- **D5 (inference).** Effect rows are inferred in `nolos-check`, over each body and its callees,
  so N0603 and N0606 are ordinary diagnostics with spans. There is no syntax to declare a row.
  N0603 follows calls: an arm may not call a function that reaches `reserve`, `hold_funds` or
  `expect`. Verifier rule 9's reconciliation part runs on the IR (an `arm` function may not reach
  `ledger.reserve`, `ledger.hold_funds` or `ledger.expect`, through any callee), so `DEFERRED`
  is empty and `tests/ir/pending/rule9_reconcile_context.kir` moved to `tests/ir/verify/`.
- **D6 (the meter).** The simulator keeps a latency meter per invocation (`World::charged`),
  charging the same costs: each ledger instruction and `escalate` the ledger latency, `fx.quote`
  the quote latency, a `rail.call` its binding's timeout plus one more for the lookup after a
  timeout or 5xx, a `probe.status` one timeout. It never moves the simulator's clock and
  charges nothing to defer arms. New invariant **deadline**: for every invocation of a `within D`
  flow in a run with no process fault, charged ≤ `D` and charged ≤ the checker's worst case,
  which the IR carries as `wcet` on the flow. Crash runs (`crash_after`, `host_retry`) are
  excluded. The sabotage `wait_twice` (a client that waits out a timeout once more than
  ADR-0039 allows) proves the check can fail. The soundness generator gives two flows in five a
  generous `within`. `nolos test` and `nolos sim serve` take the latencies from `nolos.toml`.
- **D7 (what `within` bounds).** `within D` bounds an uncrashed run from the invocation to its
  last segment commit. Defer arms and crash recovery are outside it (`01` §10, `03` §7.2).
- **A (binding timeout).** A binding's `timeout` is real end to end: HIR carries it
  (`DefKind::Rail { timeout_ms }`), the checker costs it, the IR prints it (`rail … timeout
  1500ms`), the generated package has `rails/bindings.ts` exporting `timeouts` by binding and
  each generated `connect` defaults `HttpRail`'s `timeoutMs` to it (a host's `options.timeoutMs`
  still wins), each generated module exports its own `bindings`, and the simulator charges it.
  A binding timeout above its adapter's (or above `HttpRail`'s 30 s default when the adapter has
  none) is **N0918**. A binding's `idempotency` and `async` stay without effect, a drift from
  `01` §11's example: a value that differs from the adapter's is the warning **N0919**; one that
  restates it changes nothing and is not warned, so the examples, which all restate their
  adapter, stay quiet. Giving them an effect or removing them is an open roadmap item.

**Consequences:**
- Programs that reserved, held or expected in a defer arm no longer compile: the codegen
  program `tests/codegen/ts/arms.nolos` and the soundness regression `every_construct.nolos` now
  reserve their spare hold in the flow, and the soundness generator's arms only `sms` after
  settling. That is the rule ADR-0023 already stated; nothing enforced it.
- Decimal durations do not lex (`1.5s` is N0020), so the example writes `1500ms`.
- Ticking this item trips `session_bodies_are_checked_once_m5_starts` (ADR-0026) while N0004
  remains: the first M5 tick needs session bodies checked, or that test revisited.
- Generated interface change: `rails/bindings.ts`, a `bindings` export per module, and
  `connect`'s default timeout (`CHANGELOG`).

## ADR-0052 — Sessions and tariffs: step bodies, budgets, screens, the PIN, and their IR
**Status:** Accepted
**Context:** Prompt 39 implements M5's **Sessions** and **Tariffs** items and closes G4, whose
N0601 and N0602 moved there (ADR-0051 D1). Checking the prompt against the docs found that
N0601 was defined two ways (the sum of declared step budgets in `01` §9 and `03` §7.2, a computed
worst case in the prompt), that `01` §9 named session branches and retries the grammar does not
have, that a step had no syntax for its screen text, and that `merchant_pay`'s step body used
four names nothing binds (ADR-0026 deferred them) and collected a PIN it never checked.
Decisions S1–S9 were approved before any code.

**Decision:**
- **S1 (session budget).** A step counts for its declared `within`. Σ of the step budgets ≤ the
  session budget, else **N0601** ("session `{s}` worst case {t} exceeds budget {b}", where `t` is
  that sum). A step with a body is also checked like `flow … within d`: the body's worst case,
  on ADR-0051's costs, must fit the step's `d`, else **N0604**, on the step. A session is a
  straight sequence of steps: `01` §9's "branches and bounded retries" is dropped, and a path is
  the step sequence.
- **S2 (names in a step body).** A step `s … -> T` binds its input under the name `s`, visible
  to the bodies of the steps after it. Every session also binds `customer: Customer` (the
  subscriber who dialled) and `key: IdemKey`, fresh per USSD session: the runtime makes it from
  the gateway's session id (`idemFrom`), so each session is a new provenance for N0402
  (ADR-0039). A step body sees these and nothing else of the session.
- **S3 (finding the merchant).** New prelude function `Merchant::find(code: MerchantCode) ->
  Option<Merchant>`. It is an internal lookup with the effect `ledger` and costs one `[ledger]
  latency`. A step takes `MerchantCode`, never a handle: ADR-0026 (b) stands.
- **S4 (the PIN).** No rail operation takes a `Pin`. New prelude method
  `customer.verify_pin(pin: Pin) -> Result<(), Reason>`: an internal check, effect `ledger`, one
  `[ledger] latency`, which consumes the `Pin` (it declares a `Pin` parameter, `01` §2.2). A
  `Pin` a step collects must be consumed on every path of the session, else **N0609** ("PIN
  `{s}` is collected but never verified"): a session that asks for a PIN and drops it gives the
  customer a false sense of protection. `Pin` stays affine everywhere else. `merchant_pay`
  verifies the PIN before reserving anything.
- **S5 (screen text).** A step may declare its screen: `step s within d screen "…" [-> T]
  [body]`. `screen` is a new keyword. The template may interpolate the names of S2 that are in
  scope at that step (an input step's own result is not). An input step shows its screen when it
  starts and waits for the input. A step without `-> T` shows its screen as the session's last
  screen, after its body ends.
- **S6 (screen length, N0602).** The worst-case length of each screen must fit the session's
  `chars`, else **N0602**, which reports the worst-case length and the limit. Literal text counts
  in GSM-7 septets; the GSM-7 extension characters (`€ [ ] { } \ ^ ~ |` and form feed) count 2. A
  literal with a character outside GSM-7 makes the screen UCS-2, and the limit halves to
  ⌊chars/2⌋. An interpolated value counts its maximum rendered length: `Msisdn` 16 (E.164 and
  `+`); `MerchantCode` 12; `Int` 20; a `String` field its `@max_len(n)`, and any other `String`
  is unbounded, so N0602; `Amount`/`Money` `maxRenderedLength(currency, scale, max, locales)`
  over `[build] locale` (ADR-0034), where `max` is the new optional `[currencies] C = { …, max =
  "…" }` (in minor units), else the largest `i64`. This answers open question Q2.
- **S7 (running a session).** Each step body lowers to a synthetic flow `<Session>$<step>`
  whose parameters are the names in scope and whose deadline is the step's `within`, so types,
  linearity, typestate, outcomes, idempotency, effects and N0604 check it unchanged. A synthetic
  flow may take a `Pin` (the N0309 rule for flow signatures does not apply), which is passed in
  memory and never written to the invocation record; N0608 already forbids a `Pin` live across a
  checkpoint. A crash before the step's first checkpoint has moved nothing, and the resume ends
  the invocation `Interrupted` with nothing to escalate. The session lowers to an IR `session`
  item, generated as a TypeScript state machine over a new runtime interface `UssdGateway`
  (show a screen and read the answer; end the session with a last screen). When a step exceeds
  its `within`, the USSD session ends; an `execute` body that has started runs to completion, or
  defers, exactly as a flow would, and the step's screen, which can no longer be shown, is sent
  to the customer by SMS through the outbox (ADR-0043). An input step that times out ends the
  session with nothing done. The simulator plays sessions with scripted inputs and runs every
  rail fault on the step bodies; a session test covers a session that times out after the rail
  request was sent, and the hold still settles. No new fault is added.
- **S8 (tariffs).** A tariff lowers to a pure IR function: find the band, then a fixed fee or
  `percent(…, round)` of the amount. TypeScript output and the simulator use it; `nolos test`
  no longer reads tariff rows itself (ADR-0047), and `rt.tariffs` is gone. A tariff's domain is
  every `Amount ≥ 0` at its scale: bands that share an amount are **N0501** (the first such
  pair), and an amount no band covers is **N0502** (the first one: the first band must start at
  0 and the last be open, `a ..`). The fee is an `Amount` of the tariff's currency and scale
  (N0301, N0302); there are no floats.
- **S9 (roadmap).** G4, Sessions and Tariffs are ticked together, with N0004 gone.

**Consequences:**
- N0004 and its tripwire test `session_bodies_are_checked_once_m5_starts` are removed; real pass
  and fail tests replace them. New codes N0609; N0501, N0502, N0601, N0602 are implemented.
- `merchant_pay.nolos`: the `execute` body verifies the PIN, finds the merchant and calls `pay`
  with the session's names; each step has a `screen`.
- Corpus entries 7 (four prompts and a slow MNO, N0601) and 8 (a confirmation screen over 182
  characters, N0602) join `tests/corpus/`.
- Generated interface change: a `UssdGateway` in the runtime, a session export per module, and
  tariffs as generated functions instead of `rt.tariffs` (`CHANGELOG`).
- Implementation notes (prompt 39's second commit): a step's input must be a type the runtime reads
  from text (`MerchantCode`, `Pin`, `Msisdn`, `Int`, `String`, `Amount<C, S>`), else N0312. A
  `Pin` in an invocation's arguments is hashed as `<pin>`. The IR gains
  a `session` item and verifier rule 14; `extern tariff` is gone. `nolos sim serve` gives a
  `Pin` argument as `{"pin": …}` and the directory's merchant, so the differential test covers
  step bodies.
- Implementation notes (prompt 40): the screen of a body that outlived its step goes through the
  outbox, not the notifier directly. The session runner gives the body's invocation a final
  note (`FinalNote`: recipient, text, id `ussd:<session id>:<step>:screen`, and a condition);
  the body's final segment evaluates the condition once and, if the step is over, writes the
  outbox row in that segment's own transaction, under that id (a new `outbox.send_id` column,
  migration `0009`). A crash after that commit leaves the row for the retry to send, so the SMS is
  never lost and never sent twice; the gateway dedupes on the id. The decision is taken in one
  place: the session's timer ends the USSD session only while the final segment has not decided,
  and the session reports `TimedOut` exactly when the row was written. A retrying host passes
  the same note with the same `invocationId`. Without a durable store there is no outbox, and the
  notifier sends the screen with the same id. The simulator writes the row the same way (its
  meter against the step's budget), and both test a crash at every effect of a timed-out step.
- Implementation notes (prompt 41): a session whose step body moves money (its IR effects include
  `ledger`, `reconcile` or `rail(…)`) is played only with a durable store. `createRuntime`
  refuses one in `sessions` without both `segments` and `durable`, throwing
  `SessionNeedsDurableStore` naming the session and the step, and `runSession` called directly
  without one refuses it too; the generated `sessions` table gives each body its `effects`. A
  session whose bodies move no money (an SMS only) may still run without one, its late screen
  through the notifier. The simulator's session runner takes the same choice (`Store::Durable`
  or `Store::None`) and refuses the same sessions.

## ADR-0053 — Salsa is deferred: the full check is fast enough, measured
**Status:** Accepted
**Context:** Prompt 40 planned to migrate `nolos-driver` to a `salsa` database (`04` §4, the
M5 roadmap item). Checking the plan found that the query list predates sessions, tariffs,
binding options, effects and budgets, and that the compiler is not ready for one: the current
stable salsa (0.28.7) needs Rust 1.95, and several structures defeat incrementality. A proposal
to migrate (Q1–Q7) was not approved: measure first.

**Decision:**
- **Measured.** A criterion benchmark (`crates/nolos-driver/benches/pipeline.rs`) times the
  full check (source text → lex, parse → resolve → typeck → MIR checks → effects and budgets →
  verified IR, no code generation) and the full build (the same, then TypeScript), from source
  text each time, on each example, on the examples package, and on a synthetic package of 50
  flows, 20 fns, 5 sessions, 5 tariffs and 3 adapters in 5 modules
  (`benches/synthetic.rs`, kept compiling by `tests/synthetic.rs`). `scripts/bench-report.py`
  gives the median and p95 of one run from criterion's samples. On an Intel i9-9980HK
  (2.4 GHz, 16 threads), release build, 50 samples:

  | case | check median | check p95 | build median | build p95 |
  |---|---|---|---|---|
  | p2p | 0.67 ms | 0.72 ms | 0.91 ms | 0.96 ms |
  | cash_out | 0.93 ms | 1.01 ms | 1.29 ms | 1.38 ms |
  | merchant_pay | 1.18 ms | 1.25 ms | 1.70 ms | 1.80 ms |
  | payroll | 1.04 ms | 1.09 ms | 1.50 ms | 1.58 ms |
  | remittance | 1.08 ms | 1.14 ms | 1.56 ms | 1.68 ms |
  | examples package | 3.87 ms | 4.16 ms | 5.91 ms | 6.59 ms |
  | synthetic package | 21.84 ms | 23.78 ms | 36.35 ms | 77.85 ms |

  The synthetic build's p95 is the outliers of a shared laptop; its median is 36 ms.
- **Deferred.** The full check of the synthetic package is under 100 ms at p95, so salsa is not
  introduced now. The driver stays a plain function pipeline. Prompt 41's language server re-runs
  the full check on each change, after a debounce.
- **Trigger to revisit:** the full check's p95 over 100 ms on a real package (the benchmark's
  method, on that package), or complaints about the language server's latency.
- **Known prerequisites** for an incremental driver, found while planning it:
  - **Absolute spans.** Every HIR, typeck, MIR and diagnostic node carries file offsets, so any
    edit, a whitespace one too, changes everything after it. Position ids with per-item span
    tables, resolved only when diagnostics are rendered, would be needed first.
  - **Positional ids.** `DefId`s and bodies are arena indices of the whole package: adding an
    item renumbers those after it. Ids keyed by module, name and kind would be needed.
  - **A global adapter lookup.** The built-in adapters are `include_str!`ed and found through a
    process-wide table (`nolos_rails::find`) from typeck, the budgets, codegen and the
    simulator, which no query engine can track. They would have to become inputs.
  - **Package-wide type checking.** Typeck runs over the whole package with one mutable
    `TyCtxt`; checking one body alone needs signatures as their own results and an interned,
    shared type table.
  - **Recursive analyses.** Effects and worst cases follow callees; as queries they need cycle
    recovery for programs N0701 rejects.
  - **The query list** of `04` §4 must gain sessions, tariffs, binding options, `nolos.toml`,
    adapters, effects and budgets; and salsa 0.28 needs the MSRV raised to 1.95.
- **The benchmark stays.** CI runs it in a job that never blocks, and keeps the report
  (`target/bench-report.md`) as an artifact, so the trigger can be seen when it is reached.

**Consequences:**
- The M5 item "Migrate driver to `salsa`" is deferred by this ADR, not done.
- `criterion` (=0.8.2, without plots or rayon) is a dev-dependency of `nolos-driver`.

## ADR-0054 — The formatter: one layout from the tree, comments kept, examples reformatted
**Status:** Accepted
**Context:** Prompt 41 adds `nolos fmt [--check]` and runs `--check` on `examples/` and `rails/`
in CI. The examples were hand-aligned (`step ask_code   within 20s`, `let fee  =`, trailing
comments in a column), which no formatter produces, and they feed span-carrying snapshots. Of
three options (reformat them once; check only `rails/`; keep alignment in the formatter), option
(a) was approved (L2).

**Decision:**
- **Programs** are printed from the syntax tree (`nolos-fmt`): two spaces per level, one
  statement, match or defer arm, session step, tariff row or record field per line, a single
  space around binary operators and `=>`, after commas and colons, and none inside brackets.
  Parentheses are put back exactly where precedence needs them (the tree does not keep them): a
  lambda as an operand, a lower-binding operand, either operand of a comparison. Literals keep
  their source text, and string text its escapes. The last expression statement of a block with
  no value keeps its `;` (`02` §3.2). A record type stays on one line up to 100 characters.
- **Comments** are not in the tree; they are what lies between tokens (`//` lines and nestable
  `/* */` blocks), and a doc comment attached to no item. Each is put back: a trailing one at the
  end of the line its construct prints on, an own-line one before the construct that follows it.
  One blank line is kept where the source had at least one between items, statements, arms,
  steps or rows; none at the start of a block or before its `}`. Doc lines and annotations keep
  their order, even interleaved.
- **Adapters** (`.rail.nolos`) are line-oriented: each line keeps its tokens and comments; only
  indentation (two spaces per brace, two more inside an `op` section) and spacing change.
- **Broken code is refused.** A file that does not lex, parse or load is reported and left alone.
- **Guarantees, tested** (`crates/nolos-fmt/tests/roundtrip.rs`): on every file of `examples/`,
  `rails/` and `tests/` that parses, and every snippet of `docs/12`, the formatted text parses to
  the same syntax tree (an adapter loads to the same adapter), keeps every comment, and is a
  fixed point (`format(format(x)) == format(x)`).
- **L2:** `examples/`, `rails/` and the `docs/12` snippets are reformatted once; `tests/`
  inputs are not touched. Only the lexer's example snapshots change (token spans); the parser,
  check, MIR, IR and codegen snapshots of the examples are byte-identical, which shows the trees
  are unchanged. `08` §1 shows the reformatted adapters. CI runs
  `nolos fmt --check examples rails`.

**Consequences:**
- `nolos fmt` is implemented; `nolos lsp` comes with the language server (prompt 41).

## ADR-0055 — The language server: lsp-server, the full check on each change, built-in documents
**Status:** Accepted
**Context:** Prompt 41 asks for `nolos-lsp` (live diagnostics, hover with types and hold state,
go-to-definition) and a VS Code extension. ADR-0053 deferred salsa, so each change re-runs the
full check. Four choices were approved as L1–L4.

**Decision:**
- **L1, libraries.** `lsp-server` + `lsp-types` (one thread, no async runtime), not
  `tower-lsp`: the server's work is a synchronous check, and tokio's current releases need Rust
  1.85. `lsp-server` is pinned to `=0.7.8`, because 0.7.9 is edition 2024 (Rust 1.85);
  `lsp-types` is 0.95. The CI job `LSP libraries on Rust 1.75` builds them with toolchain 1.75
  through `ci/msrv-lsp/`, a probe outside the workspace with its own lockfile resolved for 1.75
  (`url` with `idna` on `icu` 1.5, the same versions as the workspace lockfile). The tower-lsp
  fallback (0.20, tokio 1.38) was not needed. The minimum Rust version is not raised.
  **Found while checking:** the workspace itself does not build on 1.75 today, and did not before
  this change: `clap = "4.5.61"` resolves `clap_lex` 1.1.1 (edition 2024) and `toml = "1.1.2"`
  needs Rust 1.85. Nothing in CI built with 1.75. This ADR does not fix it, because restoring
  1.75 means lowering those requirements and raising the MSRV is not allowed. It is left as an
  open question (Q5).
- **Diagnostics are `nolos check`'s.** `nolos_driver::check_package` is the one function both
  `nolos check` and the server call. Each change to a `.nolos` file or `nolos.toml` (an open
  document's unsaved text, or a watched file on disk) re-checks the whole package. The check
  starts after a trailing debounce of 150 ms, so a burst of edits is one check. Every file of the
  package gets the result (empty to clear it), so the editor shows what the command prints:
  - the same codes, severities and primary spans;
  - a message made of the rendered text without the excerpt (message, primary label, notes,
    witness path, help);
  - secondary labels as related information;
  - N0910 and N0916 included.
  Positions are UTF-8 when the client offers it, UTF-16 otherwise.
- **Hover** shows the type of the innermost expression, local, item, type name or pattern name
  at the cursor.
  - For a hold or collection local it adds the typestate. At a use it is the state just before
    that use, joined over every path that reaches it, e.g. `Pending`, or `Reserved or Pending`
    where paths meet. At a binding it is the state just after (a parameter is `Reserved`).
  - The states come from the typestate analysis (`nolos_check::typestate::states_at`), so they
    exist only when MIR does. While an earlier phase has errors, hover says the state is not
    computed (N0916).
  - A rail operation (`Switch::transfer`) shows its adapter signature.
- **Go-to-definition** covers locals, items, variants, modules, prelude types (their `sig` block)
  and, through a rail binding, adapters and their operations.
- **L3, built-in documents.** An adapter opens at the workspace's `rails/<file>` when a workspace
  folder has one. Otherwise it opens as the read-only virtual document `nolos-rail:/<file>`,
  whose text the client asks for with the custom request `nolos/railSource` (`{ uri }` → text).
  The prelude has no workspace copy, so it is always `nolos-prelude:/prelude.sig.nolos`, served
  by `nolos/preludeSource` in the same way. This extends L3, which named adapters only. The VS
  Code extension registers a content provider for both schemes, and the protocol tests cover
  both requests.
- **L4, adapter files.** An open `.rail.nolos` file gets the adapter loader's diagnostics live.
  They never enter a package check, because adapters are built into `nolos`: an edit takes
  effect only in a `nolos` built from it. The hover on an adapter name says so.
- **The VS Code extension** (`editors/vscode`):
  - TextMate grammars for `.nolos` and `.rail.nolos`;
  - a `vscode-languageclient` client that runs `nolos lsp` (setting `nolos.server.path`);
  - the content provider for the read-only documents.
  CI compiles it and tokenizes every example and adapter with `vscode-textmate`. A Rust test
  keeps the grammar's keywords equal to the lexer's table. It is never published.
- **Latency** on ADR-0053's synthetic package, from `didChange` sent to `publishDiagnostics`
  received, debounce included (`crates/nolos-lsp/tests/latency.rs`, 30 one-line edits, release
  build): median 193.8 ms, p95 198.2 ms, of which 150 ms is the debounce. That leaves about
  45 ms for discovery, reading, the full check and publishing 5 files; the full check alone is
  about 22 ms (ADR-0053).

**Consequences:**
- `nolos lsp` is implemented; the roadmap's LSP and `nolos fmt` items are done. M5's acceptance
  criterion "diagnostics live in VS Code on all examples" is tested over the protocol: every
  example file gets `nolos check`'s diagnostics. It has not been tried by hand in VS Code.
- The latency stays far below ADR-0053's trigger. A slower package shows first in the
  latency test.

## ADR-0056 — French keywords: one table, one language per module, canonical AST
**Status:** Accepted
**Context:** `01` §15 promised a localised keyword table (`keywords = "fr"`) without saying
which words, how a package opts in, whether a module may mix languages, or what the formatter,
the editor and the diagnostics do with it. The roadmap's M5 item "Localised keyword table
(French)" needed those answers. Five choices were approved as K1–K5 (prompt 42).

**Decision:**
- **K1, the table.** ASCII only, like every identifier (`02` §2.3):

  | English | French | English | French | English | French |
  |---|---|---|---|---|---|
  | flow | flux | import | importe | for | pour |
  | let | soit | tariff | tarif | in | dans |
  | fn | fonction | account | compte | defer | differe |
  | step | etape | match | selon | reconcile | rapproche |
  | screen | ecran | if | si | escalate | escalade |
  | within | sous | else | sinon | true | vrai |
  | return | renvoie | false | faux | | |

  `rail`, `session` and `type` are spelled the same in both. Prelude names (`Wallet`,
  `reserve`, `Committed`, `Timeout`), named arguments (`expires`, `every`, `until`) and the
  adapter dialect (`*.rail.nolos`) stay English: they are names, not keywords, and translating
  them would split the prelude and the adapters in two.
- **K2, one language per module.** Under `keywords = "fr"` both tables are reserved, in every
  module of the package. Each module is English or French, set by its first keyword that belongs
  to one language only; the three shared words decide nothing. A keyword of the other language is
  N0017, reported once per module at its first occurrence, with the first keyword as a secondary
  label and the right spelling in the help. English packages are unchanged: there French words
  are ordinary names.
- **K3, the setting.** `[package] keywords = "en" | "fr"` in `nolos.toml`, default `"en"`. Any
  other value is N0909.
- **K4, the tools.**
  - The driver reads `nolos.toml` before lexing and lexes every module with the package's tables
    (`nolos_lexer::lex_with`, `Lexed::language`). The prelude and the adapters are always
    English. `nolos_driver::check_with_keywords` checks with given tables and no config, for
    test harnesses; `package_keywords(path)` reads them from the nearest `nolos.toml`.
  - `nolos fmt` reads the package's `nolos.toml` and prints each module in its own language,
    boolean literals included (`nolos_fmt::format_with`).
  - The VS Code grammar highlights both tables. It cannot read `nolos.toml`, so French words are
    highlighted as keywords in English packages too. A Rust test keeps the grammar equal to
    both tables; the extension's test tokenizes `p2p_fr.nolos`.
  - Diagnostics stay in English; Q4 stays open.
- **K5, the example.** `examples/p2p_fr.nolos` is `p2p.nolos` in French, in the examples
  package, whose `nolos.toml` now sets `keywords = "fr"`. `docs/12` lists it, and a test
  (`crates/nolos-parser/tests/french.rs`) checks that it parses to the same tree as `p2p.nolos`.
- **The AST is canonical** (`01` §15): a keyword token is its English `Kw` whatever its spelling,
  and a boolean literal's text is `true` or `false`. **Found while implementing:** the parser
  first kept a literal's source text, so `vrai` reached HIR as `bool:vrai`, and anything reading
  the text (the simulator compares it with `"true"`) would have read it as false. The parser now
  stores the canonical word, and the formatter respells it in the module's language.

**Consequences:**
- A French module and its English twin have the same AST, HIR, types, MIR and IR; only the IR
  hash of the package changes, because the package has one more module.
- `examples/p2p_fr.nolos` goes through every example test: lexer and parser snapshots, check,
  MIR, IR, TypeScript codegen and `tsc`, the simulator's fault matrix, `nolos fmt --check`, the
  grammar and the language server.
- The lexer, parser and formatter test harnesses cannot depend on the driver, so they read
  `examples/` with both tables. A driver test pins that `examples/nolos.toml` allows French.
- A package that switches from `fr` to `en` turns every French keyword back into a name, and its
  French modules stop parsing. The language server shows that as soon as `nolos.toml` changes.

## ADR-0057 — N0602 counts UTF-16 code units on UCS-2 screens; an interpolated `String` makes a screen UCS-2
**Status:** Accepted
**Context:** The M5 review (prompt 42, R5) found that N0602 counted characters on a screen that
is not GSM-7. USSD sends such a screen as UCS-2, which is measured in UTF-16 code units, so a
character outside the BMP (an emoji, `𝄞`) takes two. A screen of 8 characters with three emoji
was accepted on a 10-unit screen and is 11 units long. Prompt 43 decided to count UTF-16 code
units. Writing the property it asked for (the worst case is never below the real length of a
rendered screen) showed a second gap. A `@max_len(n)` `String` field may hold any text, and
nothing checks its content at runtime. One emoji in it makes a screen with GSM-7 literals UCS-2
at runtime, which halves the limit, and its n characters may take 2n code units. The user chose
to assume UCS-2 for such screens.

**Decision:**
- A screen is measured as **GSM-7** when every literal character is in GSM-7 and it
  interpolates no `String`: septets, extension characters 2, against the session's `chars`.
- Otherwise it **may be UCS-2**: UTF-16 code units, a character outside the BMP 2, against
  ⌊chars/2⌋. A `String` field counts 2 × its `@max_len(n)`. `@max_len(n)` counts characters
  (Unicode scalar values).
- `Msisdn` 16, `MerchantCode` 12, `Int` 20, `Bool` 5 and amounts render GSM-7 basic characters
  only, so each counts the same in either unit. An amount without a `[currencies]` max is still
  measured up to the largest `i64`.
- N0602's message names the unit: `chars` on a GSM-7 screen, `UTF-16 code units` on a UCS-2 one.
- `nolos_check::sessions::screen_measures` exposes each screen's worst case for tests.

**Consequences:**
- No example changes. `tests/check/pass/screens_utf16.nolos` and `fail/N0602_utf16.nolos` sit
  exactly at the limit and one unit over. Each fail screen has fewer characters than its limit,
  so the old rule accepted them. `fail/N0602_N0701_string_field.nolos` shows a `String` field
  (85 units against 50; the old rule counted 45 against 100). It needs a recursive `fn`, because
  Nolos has no record literals, so it also reports N0701.
- `crates/nolos-tests/tests/screens.rs` generates random screens: GSM-7, extension, BMP and
  non-BMP text, and every bounded interpolation rendered as the runtime renders it. It checks
  that no rendering exceeds the worst case, in code units and, on a GSM-7 screen, in septets,
  and that a screen that passes fits. Run with the old counting rules restored, it fails both
  ways.
- A `String` interpolation now costs a screen half its size. A team that needs longer names on
  GSM-7 screens needs a GSM-7-only string type, enforced at runtime. That is not designed.

## ADR-0058 — Escalation resolution: the `EscalationQueue` resolve API, with evidence and maker-checker
**Status:** Accepted (prompt 44), with the answers to Q-R1 to Q-R5 below; implemented on
`InMemoryLedger`, `PostgresLedger` on PGlite and Postgres 16, and in `nolos-sim`. Proposed in
prompt 43. It is pilot precondition P4 (`docs/pilot-plan.md`), ticked once CI is green.
**Context:** `01` §11, ADR-0023, ADR-0024 (decision 6, settled point d) and ADR-0025 define how
a person closes an escalation, and λ-Nolos models it as R-Human-Recv, -Close, -Delivered,
-Partial, -Refunded, -Release and -Attribute under the side condition `ok`. The runtime
persists escalations and lists them (`EscalationQueue.list`, ADR-0035). It cannot resolve
them: nothing leaves `Escalated`, `owed(K)` only grows, and suspense money never leaves. During
a pilot that means operations closing escalations outside Nolos, by hand, in the ledger that
Nolos guarantees. Prompt 43 makes resolution a pilot precondition. Settlement bounds and their
simulation stay in M10.

**Decision** (as proposed, with the answers and the implementation notes below):
1. **Evidence decides the outcome, not the approver.** `resolve` takes an escalation id and
   evidence. The runtime validates the evidence and derives the outcome, the λ-Nolos rule
   whose side condition holds. The caller also states the outcome it expects, and a mismatch
   is refused, so nobody approves a surprise.

   | Escalated | Evidence | Outcome (rule) | Ledger effect |
   |---|---|---|---|
   | outbound `Hold` | final commit for `n` | delivered (R-Human-Delivered) | `Escalated → Delivered`, funds to the binding's outbound account, as `post` |
   | outbound `Hold` | final commit for `n′ < n` | partially delivered (R-Human-Partial) | `n′` out, `n − n′` back to the source wallet |
   | outbound `Hold` | final commit for `n′ > n` | delivered, `rail_dispute` journaled | as delivered; the excess is not our money |
   | outbound `Hold` | final failure, never sent, or the runtime's `DuplicateKey` record | refunded (R-Human-Refunded) | `n` back to the source wallet |
   | `Collection` | final commit, recorded deposit `Dp > 0` | received (R-Human-Recv) | `Dp` from `K` to the received-collections destination; leaves `owed(K)` |
   | `Collection` | final failure or never sent, `Dp = 0` | not received (R-Human-Close) | none; leaves `owed(K)` |
   | suspense record | internal origin, or a final outcome for its hold | released (R-Human-Release) | in full to `dest(kind, currency)` |
   | unattributed record | a statement line naming its `rail_ref` | attributed (R-Human-Attribute) | in full to `dest(kind, currency)` |
   | plain probe, exception | a final outcome for its key | closed | none |

   A `Collection` with `Dp > 0` and failure evidence is refused: the deposit contradicts the
   evidence, which is itself a reconciliation exception.
2. **Evidence kinds** (the existing `escalations.evidence_kind`):
   - `final_status`: the runtime asks the adapter's `lookup` under the escalation's key **at
     resolve time**. A person never types a status in. The finality rule (`aborts_final`,
     `abort_final_after`, the amount match) decides whether the answer is final; "not found" is
     never a failure.
   - `statement_line`: a line of the rail's statement, `{ binding, lineRef, key, state, amount,
     statementId }`. A committed line is final. A failed line is final only under the same
     finality rule, timed from the line's own timestamp.
   - `never_sent`: the runtime's own `idem_keys.never_received_at` (A4, ADR-0044 decision 8) or
     its `DuplicateKey` record. Supplied by reference only. Allows refunded or not received only.
   - `deposit`: the recorded deposit row of a received collection.
   - `internal_origin`: the journal entries of the escalation's origin transaction, for suspense
     money that came from our own ledger.
3. **Naming `(key, hold)`.** Every evidence except `internal_origin` names a binding and a key.
   The key must be bound by a write-ahead to the escalated hold itself (`idem_keys.hold_id`, the
   `D(k) = (ρ, ι)` of λ-Nolos), or the evidence is refused.
4. **One resolution per piece of evidence.** `evidence_ref` is `binding:key` for `final_status`
   and `never_sent`, `binding:lineRef` for a statement line, the deposit id, and the origin
   transaction id. The existing `UNIQUE (evidence_kind, evidence_ref)` enforces it (the `Rf` of
   λ-Nolos).
5. **Maker-checker.** `[escalation] second_approver_above = { XAF = "1000000 XAF" }` in
   `nolos.toml`, per currency, compared **per record** with the amount the resolution moves (`n`
   for a hold, `Dp` for a collection, the record's amount). For a resolution that moves nothing,
   the hold's expected amount is used. Above the threshold, `resolve` stores a **proposal** (maker,
   evidence, derived outcome) and moves nothing. `approve(proposalId, checker)` re-validates the
   evidence, requires a different identity (the existing `approver_2 <> approver_1` check) and
   applies the proposal. At or below it, one approver applies it directly. Identities come from
   the host, which authenticates them; the runtime stores them.
6. **Destinations.** Policy, never the approver's choice: `[escalation.destinations]` names an
   account per kind (`suspense`, `unattributed`, `collection_received`) and currency. Config
   validation (N0909) reports a kind used by the package with no destination. A record with none
   cannot be released.
7. **Atomicity.** One ledger transaction per resolution: the state change, the money movement,
   the escalation row (`status`, `evidence_*`, approvers, `resolved_at`, the outcome) and a
   journal entry `escalation_resolved`. The hold row is locked first, so a concurrent
   `recordDeposit` sees either an open collection or a closed one. A deposit after the close
   goes to `U(K)`, as today. Retrying `resolve` or `approve` with the same id returns the
   recorded result.
8. **Schema.** `holds.state` gains `Delivered`, `Refunded` and `Resolved`. The transition trigger
   allows `Escalated → Delivered | Refunded | Resolved` and nothing out of them. `escalations`
   gains `outcome` and `evidence_json`. A new table `escalation_proposals` holds pending
   maker-checker proposals. `owed(K)` stops counting `Resolved` collections.
9. **Both ledgers.** `InMemoryLedger` and `PostgresLedger` implement it, and the conformance
   suite runs on in-memory, PGlite and Postgres 16:
   - every outcome of the table, and every refusal: wrong key, key bound to another hold,
     non-final evidence, `never_sent` for delivered, reused evidence, maker = checker, a
     `Collection` with `Dp > 0` and failure evidence, a missing destination;
   - conservation over random resolution sequences, and agreement with the evidence.

**Answers (prompt 44):**
- **Q-R1:** received collections go to the policy destination (`collection_received`); the
  approver never names an account. `01` §11's "a named account" now says so.
- **Q-R2:** a failed statement line is final only under the adapter's finality rule (A1′):
  at once when `aborts_final = true`, else `abort_final_after` after the line's own time.
- **Q-R3:** closing an exception escalation waits until its hold is resolved (no longer
  `Reserved`, `Pending` or `Escalated`).
- **Q-R4:** resolution is modelled in the simulator now: the states `Delivered`, `Refunded` and
  `Resolved`, maker-checker, evidence and one resolution per piece of evidence. The soundness
  generator resolves what each run left, and conservation, no orphan and agreement must hold
  across resolutions, with a deliberately broken scenario per new invariant.
- **Q-R5:** a runtime API (`EscalationQueue`: `list`, `show`, `resolve`, `approve`) and a
  `nolos escalations list|show|resolve|approve` command that uses it. The command never
  accepts a typed status or destination.

**Implementation notes** (choices the design left open, made while implementing):
- **References.** `final_status`, `never_sent` and `statement_line` are `binding#key` or
  `binding#lineRef`: bindings never contain `#`, while keys may contain `:`. `never_sent` is
  also `hold:<id>`, for a hold that never had a write-ahead or whose key belonged to another
  hold (`DuplicateKey`). `deposit` is `binding#railRef`. `internal_origin` is
  `<origin tx>:<escalation id>`, and `show` gives the origin. An unattributed record is a target
  of its own, `u<id>`, listed with the escalations.
- **One resolution per piece of evidence** is a new table, `resolutions`, keyed by
  `(evidence_kind, evidence_ref)`, with each target unique. It covers unattributed records,
  which have no escalation row. A closing (a probe or an exception) moves nothing, so its
  reference is recorded prefixed with its target (`e7/mtn#k1`): an exception closes on the
  same evidence that resolved its hold.
- **`final_status`** asks the lookup of the operation the escalation's probe recorded, now
  stored in the escalation payload (`op`, `reference`). Without one, it asks the adapter's only
  operation (`RailClient.operations()`) and refuses when there are several. "Not found" is
  refused under `final_status`. `never_sent` with `binding#key` uses the runtime's A4 record.
  When there is none yet, the runtime asks the rail itself, and records and journals a final
  "not found" (`never_received`) as it always does. A failure answered by a lookup is final under
  `abort_final_after` from the key's write-ahead. `RailFinality.abortFinalAfterMs` is
  optional: absent means `aborts_final = true`.
- **Partial delivery.** An `Unknown` with `amountMismatch` carries the rail's
  `committedAmount`, which only resolution reads.
- **Maker-checker** compares the amount moved (the hold's `n`, a collection's deposit or
  expected amount, a record's amount) with the currency's threshold. A currency with no
  threshold always needs two approvers. A plain probe moves nothing and needs one.
  `approve` validates the evidence again and refuses an outcome that changed
  (`evidence_changed`). One proposal per target is open at a time.
- **Destinations** are ledger ids. In config validation, "a kind used by the package" is
  every currency `[escalation]` names: each currency needs all three kinds, or N0909. A
  package without `[escalation]` cannot use `nolos escalations`, which says so.
- **Identities.** The host module gives `identity()`, the person it authenticated. The
  command has no `--approver`, `--status`, `--amount` or `--destination`.
- **Suspense** takes only `internal_origin`: every suspense record the runtime makes comes
  from money in custody.
- **An escalated collection is still open.** A deposit for it counts as its recorded deposit,
  and only one after the close goes to `U(K)`, as `01` §11 says. The ledgers had counted only
  `Pending` and `Reserved` collections, so a deposit after the escalation went to `U(K)`, and
  the collection could never be resolved *received*. The simulator's soundness suite found it.
  `owed(K)` already counted `Escalated` collections.

**Consequences:** `01` §11's status note is replaced; λ-Nolos R-Human-\* gets its
implementation reference; `07` §1's `EscalationQueue` row and §2's schema (`0010_resolution.sql`)
change; the roadmap's precondition P4 is ticked when CI is green on the commit.

## ADR-0059 — The run a crash is compared with restarts its scheduler pass; due rows run in scheduling order; Nightly failures open an issue
**Status:** Accepted (prompt 45; Q6 answered in prompt 46: keep the stricter check)
**Context:** Nightly soundness (ADR-0049 decision 4) failed on crash equivalence on most nights
from 2026-11-19, on `81cdd58`, `a82c5bd` and `a518321`, and nobody saw it: a scheduled run's
failure notifies no one. Two seeds, shrunk:
- `0xb00ce1b6a` (run 47258147690): two reconciliations, `duplicate_callback`, `crash_after(14)`.
  The crashed run journaled `post h0` before `escalate h1`, the run it is compared with the
  other way round.
- `0xaf1b97888` (run 47005137032): three reconciliations timing out together, `crash_after(9)`.
  The two escalations came in the other order.

ADR-0047's note makes the run a crash is compared with **pause** at the same effect, for as long
as the restart takes. When the effect falls in a scheduler pass, the crashed process's pass ends
there, and the restarted process starts a new pass, at the clock after the restart, over every
row then due, in order. The paused run went on with its old pass instead: after a pause on a
`duplicate_callback`'s second status (the lost-answer check ran only after the first), and after
a pause on an arm's commit (no check at all), it judged the next rows due at the clock before the
pause and ran them at the clock after it. That is an interleaving the runtime can also produce,
but not the run without the crash that the crashed run corresponds to, so the strict, ordered
comparison failed. λ-Nolos §5.4b is existential: there is an execution without the crash ending
in the same durable state. Here it is the one whose scheduler is idle for as long as the
restart, then runs one pass, exactly what the restarted process does. No ledger state, money or
rail request differed. Only the order of entries for different rows did, and the journal and
the escalation list are observable, so the order stays compared.

The two seeds fail at `bbd6658`, the first commit with the generator (ADR-0049). The pause and
the second `process` for `duplicate_callback` date from `eabafc5` (ADR-0047).

Looking at how the runtime orders a pass, a second divergence came up. Defer row ids are `d<n>`
from one counter, and both stores sorted the rows of a pass by the id string, so `d10` ran
before `d2`. The simulator runs them in the order they were scheduled. With fewer than ten rows
the two agree, which every test had.

**Decision:**
1. **A pause in a scheduler pass ends that pass, and a new pass starts at once,** over every row
   due at the clock after the pause, in order, whatever the effect: a status, an arm's commit, a
   resumed arm's segment, a duplicate event. `nolos-sim` sets `Sim::paused` when the pause
   fires. `run_due` checks it after every row it handles and starts again. This replaces
   `pass_lost`, which covered a lost status answer only. The run compared with is the
   execution λ-Nolos's proof builds: the crash deleted, the work it interrupted run once, later.
2. **The comparison is unchanged.** Ledger, holds, escalations, journal (in order, without
   `never_received` alone, ADR-0046's note), rail effects, defer rows and SMS.
3. **A pass runs its rows in the order they were scheduled.** `byScheduling` in
   `runtime/ts/src/scheduler.ts` compares ids by length, then as strings. Both stores lease
   rows ordered by `next_run_at`, then by that order (`ORDER BY next_run_at, length(id), id` on
   PGlite and Postgres), and return a lease's rows in it. `07` §3 step 2 says so.
4. **A Nightly failure on `main` is an issue.** `.github/scripts/nightly-issue.sh` opens the
   issue labelled `nightly`, or comments on the open one, with the run link, the seed, the case
   count, the failing invariant, a replay command and the shrunk case. The next green run on
   `main` closes it. A run cancelled at its time limit counts as a failure. A manual run's
   `force_failure` input (default off, and a scheduled run has no inputs) sets
   `NOLOS_SOUNDNESS_FORCE_FAILURE=1`, so the suite fails its first case with the synthetic
   invariant `synthetic (force_failure)` through the usual path: seed, shrunk case and alert
   (prompt 46).

**Guarantees affected:** none weakened. The comparison is as strict as before. The run it
compares with is now the one the theorem names.

**Consequences:** two regressions in `tests/soundness/`
(`crash_reconcile_order_late_success.nolos` and `crash_reconcile_order_timeouts.nolos`), and a
scheduler-suite case run on memory, PGlite and Postgres (twelve rows due together run in
scheduling order). `07` §3, `10` and the CHANGELOG change.

**Implementation notes:**
- Escalations in `check::snapshot` keep their raw hold ids: `rename` matches quoted ids and
  `hold:` references, and an escalation's hold is neither. They are compared without the
  renaming the rest gets. This is stricter than `01` §11 asks: it can fail on ids that differ
  only by renaming, never pass a difference. It was recorded as Q6. **Answer (prompt 46): keep
  the stricter check.** Escalations stay compared by raw hold id. They are renamed through the
  same bijection only if the strict comparison ever raises a false alarm, that is, a failure
  where the ids differ only by renaming. That change would then get its own note here.

## ADR-0060 — The independent owned-list check (pilot precondition P3)
**Status:** Accepted (prompt 48; the user's decisions, with four conflicts settled by the user)
**Context:** Recovery trusts the compiler's ownership bookkeeping: a checkpoint's `live` list
(verifier rule 11) is all the TypeScript runtime persists of a frame, and a stop escalates what
the `owned` lists name (ADR-0048). The simulator keeps every frame's whole environment, so a
wrong list never shows in its runs. A wrong list after a crash would lose or double a hold on
restart. P3 (M4 review R5) asks for a check that does not trust that bookkeeping. The user's
decisions (prompt 48) conflicted with the spec in four places, which the user then settled:
`escalate` consumes a hold (`01` §3.5), so the IR never lists an escalated hold; `Pin` is
affine and the IR's lists carry linear values only (`01` §2); values captured by a `defer` are
the defer's, not the flow's (`01` §5, ADR-0048); and no IR list exists at a resolution
(ADR-0058).

**Decision:**
1. **Tokens.** A live token is a value of a linear kind of `01` §2 that was created and not yet
   consumed: `Money`, `Remainder`, a `Hold` or `Collection`, a `Probe`/`Probe<ι>`, a `Receipt<ι>`
   or `Abort<ι>`, also inside tuples, lists, records, enums and closures. `Amount`s and other
   Copy values are not tokens, and neither are affine values (`Quote`, `Pin`).
2. **Independence.** `nolos-sim`'s witness (`ownership.rs`) derives each owner's list from the
   effects of the instructions executed: a result's unknown token is **created** there; the
   operands an operation consumes by its own table (`post`, `void`, `credit`, `absorb`,
   `capture`, `hold_funds`, `split`, `split_by`, `merge`, `into_money`, `convert`, `escalate`,
   `probe.status`) are **consumed**, unless the result gives them back; `defer.schedule`
   **moves** its captured values and probe to the row; a rail call's outcome creates its
   evidence. It shares no code with the interpreter's bookkeeping (`RunRec::holds`, the
   ledger's live set, `stop.rs`'s `linear`) or the type checker. The runtime's own moves are
   effects too: a stop (ADR-0048) and the fallback (ADR-0043 decision 5) move the run's holds
   to the queue, a stop consumes the rest into suspense, an arm's start consumes its row's
   probe and creates its evidence, a resolution takes its hold off the queue. Its state is
   durable, and commits or rolls back with the segment, as the ledger does.
3. **Owners.** Each invocation and each defer row has its own list; `escalate`, a stop and the
   fallback move holds and collections to one **escalation queue** list. Money, a `Remainder`
   or a probe escalated is consumed (into suspense, or closed).
4. **Compare points and rules.**
   - After every segment commit: the run's list equals the interpreter's view, the linear
     values its frames name in the IR: the waiting checkpoint's `live`, each caller's durable
     call's `live`, a pending durable call's arguments, a returned value its caller has not
     taken yet.
   - After crash recovery: the same, against the checkpoint the restarted process loads.
   - At the end of a run (an invocation or an arm, also a stop or the fallback): its list is
     empty.
   - After each escalation resolution, and at every point above: the queue equals the ledger's
     open escalation records for holds and collections (no resolution recorded).
   - A token used after it was consumed is a mismatch too.
5. **Reporting.** A difference is the soundness invariant **`owned-list mismatch`**: the point
   and owner, each token that differs with its creation site and the last instruction that
   touched it, and both lists. It is a P0, reported by `check::after` like every invariant, so it
   goes through the soundness suite's shrink, `tests/soundness/` and Nightly's alert
   (ADR-0059).
6. **Its own tests.** The simulator tests break one compare point each and show the check
   fires: a checkpoint `live` list missing a hold (commit), a dropped `credit` (run end), a
   resume that loses a live value (`Sabotage::resume_loses_live_value`, recovery), and a
   resolution applied without its record (`Sabotage::resolve_unrecorded`, resolution).

**Guarantees affected:** none weakened. The check adds an independent witness of linearity at
run time.

**Consequences:** `nolos-sim` (`ownership.rs`, hooks in the interpreter, segments, resume,
stop, fallback, scheduler and resolution; `check::after`), `10-testing.md` §3, the pilot plan
(P3), `11-roadmap.md`, the CHANGELOG.

## ADR-0061 — Hover hold states per flow while the package has errors elsewhere
**Status:** Accepted (prompt 50; the user's decision)
**Context:** ADR-0055 builds hold states for hover from MIR, which exists only when the whole
package has no errors (ADR-0029). `examples/` keeps `offline.nolos`'s errors until M8
(ADR-0026), so hovering `hold` anywhere in `examples/p2p.nolos` said "not computed while the
package has errors (N0916)" on every line, from the repository root as from `examples/`. That
blocks M5's Accept line ("LSP shows diagnostics live in VS Code on all examples"), whose hover
includes hold states (ADR-0055).

**Decision:**
1. **Clean definitions.** When the package has errors, the driver works out which definitions
   are clean. A definition is clean when:
   - no error diagnostic's primary span lies inside it;
   - no local or pattern of its body is typed as an error;
   - every definition it names is clean too, transitively: types, calls, rails, accounts and
     variants.

   Expressions are left out of the second rule, because a callee path such as
   `Switch::transfer` or `Ok` is typed as an error on purpose.
2. **Per-flow MIR, for the editor only.** `Checked::flow_mir` is the MIR of each clean flow and
   fn (`nolos_mir::build_some`). It is built only when `Checked::mir` is not. Hover reads
   `mir`, else `flow_mir`. No check runs on `flow_mir` and no backend sees it. Linearity,
   exhaustiveness and the other MIR checks still need the whole package to compile, and N0916
   still says they did not run (ADR-0038).
3. **What hover says.** A flow that is not clean shows "Hold state: not computed while this
   flow, or something it names, has errors (N0916)". Hover in a clean flow shows its states as
   it does in a package with no errors.

**Guarantees affected:** none. Hover is advice, and no check or backend reads `flow_mir`.

**Consequences:** `nolos-mir` (`build_some`), `nolos-driver` (`clean.rs`,
`Checked::flow_mir`), `nolos-lsp` (hover). Protocol tests:
- from the repository root, `hold` in `examples/p2p.nolos` on lines 6, 8 and 11 is
  `Reserved`, `Pending` and `Pending`;
- a flow with its own error shows N0916;
- a flow calling a fn with an error shows N0916, and the clean flow beside it keeps its states.

This supersedes the last sentence of ADR-0055's hover decision ("While an earlier phase has
errors, hover says the state is not computed").

## ADR-0062 — Pilot precondition P1: the adapter decisions (D1–D20), and a package's own adapter files (P1.1)
**Status:** Accepted (prompt 50: the user's answers to `docs/p1-plan.md`, which approve D1–D20
as recommended, with changes to D6, D11, D13 and D19/D20)
**Context:** `docs/p1-plan.md` (prompt 49) breaks pilot precondition P1 into sub-items and
lists twenty decisions that no ADR settled. This ADR records the answers. It also records how
P1.1 (a package's own adapter files) is built, because that work made design choices of its
own.

**Decision, part A: the answers.**
- **D1.** `nolos.toml` lists the package's adapter files as `[rails] adapters = ["rails/mtn_cm.rail.nolos"]`,
  with paths relative to `nolos.toml`. A program imports one as `import rails::<stem>`, where
  the stem is the file name without `.rail.nolos`, as for the built-ins. This supersedes
  ADR-0037's planned shape, `[rails] mtn = { path = …, collection_account = … }`. The
  collection account stays planned under `[rails.<Binding>] collection_account`.
- **D2.** A package adapter may not reuse a built-in adapter's name, or the name of another of
  the package's adapters (N0920).
- **D3.** A binding's base URL, secrets and callback URL are given to `connect(binding, options)`
  at deployment, never in source or `nolos.toml`.
- **D4.** Adapter files get diagnostics in the editor. The recommendation said formatting
  would come later, but `nolos fmt` already formats any adapter file (ADR-0054), so nothing is
  deferred.
- **D5.** The time of the first failure report is durable per key (`first_abort_at`) and
  journaled as `abort_reported`.
- **D6 (changed).** A failure becomes final by time only. The delay, `abort_final_after`, is
  declared per adapter and is required whenever `aborts_final = false`. There is no
  runtime-wide default.
- **D7.** No new check for an `until` that comes before a failure is final. The runtime
  journals `until_before_abort_final` once per row.
- **D8.** Callbacks reach the framework-free handler `rt.callbacks.handle(binding, req)`.
  `@nolos/runtime` ships a `node:http` adapter at `POST|PUT /nolos/callbacks/<binding>`, one
  path per binding. The host owns the server.
- **D9.** The optional adapter setting `callback_header` (for example `X-Callback-URL`) sends
  the callback URL, which comes from `connect()`. Without it, the URL is registered with the
  rail out of band.
- **D10.** Each operation has a `callback { key = …, status = …, … }` block, read like
  `response`. `key` is required and may be read from a header. A callback without a key is
  refused (400).
- **D11 (changed).** `callback_auth` is one of `hmac_sha256(header, over = body)`,
  `jws(header)`, `mtls` or `none`.
  - Secrets come from `connect()`, and signatures are compared in constant time.
  - A failed check answers 401, is journaled as `callback_rejected`, and changes nothing.
  - `none` is accepted only under `@test` and the simulator. A production `connect()` of a
    binding whose adapter declares `none` throws at construction, naming the binding. Both
    paths are tested.
- **D12.** A callback is a hint, never evidence.
  - For a `Pending` hold, it makes the reconciliation due now.
  - A deposit is recorded only when the callback is authenticated (not `none`) and a lookup
    confirms the key with that amount.
- **D13 (changed).** The durable `callback_events` dedupe applies to every auth method. The
  5-minute timestamp window applies only to methods that sign a timestamp (`hmac_sha256`,
  `jws`), not to `mtls`.
- **D14.** The answer to the rail:
  - 200 once the callback is recorded;
  - 401 for a bad signature;
  - 400 for an unreadable body or a missing key;
  - 200, journaled `callback_unknown_key`, for a key we do not know.
- **D15.** A callback that arrives before the request's own answer is recorded and acted on
  later. A later `defer` row then runs at once.
- **D16.** A report that contradicts a final answer opens a reconciliation exception
  (`cause = "rail_contradiction"`), is journaled and pages the pilot owner. No money moves
  automatically.
- **D17.** One contradiction per `(binding, key, reported fate)`.
- **D18.** Corpus entry 2 keeps its failing program. The corrected program becomes a passing
  simulator test beside it.
- **D19/D20 (changed).** FX `rate_source` moves to the Post-M5 backlog, and P1 is done without
  it (P1 is P1.1–P1.5). When it is built, it is `[fx] rate_source` in `nolos.toml`.
- **Open with the operator** (pilot plan §1):
  - how its GSMA endpoint authenticates callbacks;
  - whether it sends `X-Callback-URL` callbacks or needs a URL registered in advance.

**Decision, part B: a package's own adapter files (P1.1).**
1. **Loading.** Each file in `[rails] adapters` is read into the package's sources and loaded
   with the built-ins' loader and checks. Its errors (N0902–N0914, N0917) are the package's
   diagnostics, with spans in that file; a broken built-in is still an internal error.
   - Another shape of `[rails] adapters` is N0909.
   - A file that cannot be read is N0922, at its entry in `nolos.toml`.
   - A file name that is not `<name>.rail.nolos` with `<name>` matching `[a-z][a-z0-9_]*`, or
     whose import path another file already has (a built-in's included), is N0921.
   - A repeated adapter name is N0920 (D2).
2. **One table per package.** `nolos_rails::Rails` holds the built-ins, then the package's own
   files.
   - Resolution builds the HIR `Package::rails` from it. Imports, the type checker, the budget
     analysis and the language server read adapters there.
   - The IR still names an adapter by its import path, `rails::<stem>::<Name>`. The TypeScript
     backend (`package`, `module`) and the simulator (`Program::rails`) take the table beside
     the IR, as they read the built-ins before. An adapter is an external schema, not the AST,
     so ground rule 7 holds.
   - A `.kir` file alone knows only the built-ins.
3. **Names.** Resolution names adapters as `&'static str`. A package adapter's name and import
   path are interned once per distinct text for the life of the process.
4. **Generated code.**
   - A package adapter's client is `rails/<stem>.ts`.
   - Its manifest `source` is the path as `nolos.toml` writes it.
   - The differential harness finds each binding's client through the manifest, not by
     guessing a file name from the adapter name.
5. **Commands.** `nolos check`, `build`, `test`, `sim serve` and `ir` read the files. `nolos ir`
   also uses the package's keyword tables now; it used English before.
6. **Language server.** A package adapter file is part of its package:
   - the package check publishes its diagnostics, unsaved text included, and editing it
     re-checks the package;
   - hover on the adapter says which file it comes from;
   - go-to-definition of the adapter or of an operation opens that file.

   Built-in files keep ADR-0055 L4: they are loaded on their own, and editing them does not
   change the package check.

**Guarantees affected:** none weakened. A package adapter passes every loader check a built-in
does. A broken one stops the package from compiling, like any error.

**Consequences:**
- Code: `nolos-rails` (`registry.rs`), `nolos-hir` (`Package::rails`), `nolos-resolve`
  (`resolve_with`), the type checker, budgets, `nolos-driver` (`adapters.rs`, `Config::adapters`,
  `check_with_adapters`), `nolos-codegen-ts`, `nolos-sim`, the CLI, `nolos-lsp` and `diff.test.ts`.
- Codes N0920, N0921 and N0922.
- Docs: `01` §11 (collection accounts), `04` §6, `08` §1, `09`, `docs/p1-plan.md`, the pilot
  plan and the roadmap.
- Tests:
  - `tests/packages/user_adapter` is checked, built, type-checked under `tsc --strict`, run by
    `nolos test` and served to the differential suite;
  - `tests/check/fail/N092*` and `N0913_package_adapter`;
  - `crates/nolos-driver/tests/adapters.rs`, which runs every loader case as a package adapter;
  - an LSP protocol test.

## ADR-0063 — The editor checks a file with no `nolos.toml` above it on its own; the embedded prelude is skipped; `nolos --version` names its commit
**Status:** Accepted (prompt 51; the user's decision)
**Context:** `discover` (ADR-0026 decision 6) makes a folder with no `nolos.toml` one package
of every `.nolos` file below it. In the repository those folders are independent test
programs. `tests/soundness/` declares the same accounts in every file, and
`tests/check/pass/` and `tests/parser/ok/` reuse names. Opening any one file in the editor
therefore showed N0002 and other errors in all of them. The compiler's embedded prelude
(`crates/nolos-driver/prelude/prelude.sig.nolos`) showed N0910, as if it were a user's
signature file. An installed `nolos` printed only `0.0.0`, so it could not be matched to a
commit.

**Decision:**
1. **One file, one package, in the editor.** The language server checks a `.nolos` file with
   no `nolos.toml` above it as a package of that file alone (`nolos_driver::discover_file`).
   Its checks are keyed by the file, not the folder. Files under a `nolos.toml` are grouped as
   before. `nolos check` and the other commands keep ADR-0026's folder rule. This narrows
   ADR-0055's "the editor shows what `nolos check` prints" to packages with a `nolos.toml`.
   A folder of modules that import each other needs a `nolos.toml` to be checked together in
   the editor; for example, `tests/check/fail/N0003_private_fn` shows its import as unknown
   there.
2. **The embedded prelude is not a package.** The server ignores files under
   `crates/**/prelude/`: it checks nothing and publishes nothing for them. Go-to-definition
   still shows the prelude as `nolos-prelude:` (ADR-0055 L3).
3. **`nolos --version` names its commit.** The CLI's build script embeds `git rev-parse HEAD`
   (`unknown` outside a checkout): `nolos 0.0.0 (<sha>)`. Generated code still says
   `Generated by nolos 0.0.0`, so the golden files do not depend on the commit.

**Guarantees affected:** none. Only what the editor groups and shows changes.

**Consequences:** `nolos-driver` (`discover_file`), `nolos-lsp` (package keys, the prelude
skip), `nolos-cli/build.rs`, and a protocol test that opens every `tests/soundness` file (no
N0002, no error), a failing `tests/check/fail` file (its code, nothing for its neighbours) and
the prelude (nothing).

## ADR-0064 — `aborts_final = false` enforced: a failure is `Unknown` until `abort_final_after` after its first report; N0917 retired (P1.2)
**Status:** Accepted (prompt 51; implements ADR-0062 decisions D5, D6 and D7)
**Context:** ADR-0045 made the loader refuse `aborts_final = false` (N0917), because `HttpRail`
delivered every mapped failure as `Aborted` at once. Assumption A1′ (ADR-0023) holds only if
the runtime waits `abort_final_after` before it treats such a failure as final.
ADR-0062 settled how long the wait is and where it is kept:
- D6: the wait is per adapter, measured by time only, with no runtime-wide default;
- D5: it is measured from the first failure report, kept durably on the key and journaled;
- D7: an `until` that comes first is journaled, with no new check.

**Decision:**
1. **The generated spec carries the delay.** An adapter with `aborts_final = false` gets
   `abortFinalAfterMs` in its `RailSpec`, and in its client's `finality`. Resolution
   (ADR-0058) and the scheduler read it from there. An adapter whose failures are final gets
   neither.
2. **`HttpRail` delivers a non-final failure as `Unknown(p)`.**
   - A mapped `Aborted` answer from such a rail is first recorded in the binding's abort log.
     The answer may come from a request, `p.status()`, the scheduler's poll or a resolution.
   - It is `Unknown` until `abort_final_after` has passed since the key's first failure
     report. It is `Aborted` from then on: `now >= first + D`.
   - `lastUnknown` is `abort_not_final`, and the outcome is marked
     `abortFinalAt = first + D`. The probe keeps the answer's reference.
   - A failure answer `HttpRail` cannot read (e.g. a missing mapped reason) stays `Unknown`
     for its own cause and records nothing.
3. **The first report is durable (D5).**
   - It is written once on the key's write-ahead record: `idem_keys.first_abort_at`
     (migration `0011`), or the in-memory key.
   - In the same transaction it is journaled as `abort_reported { binding, key, holdId, at }`.
   - `ledgerAborts(ledger, journal, clock)` is that log. `HttpRail` takes it as `aborts`.
   - A client of such an adapter constructed without `aborts` throws, naming the binding. A
     restarted process therefore cannot restart the clock.
   - A key with no write-ahead has nothing to record on. Its report counts from now each
     time, so it is never final early.
4. **Resolution measures from the first report.** When `first_abort_at` exists, ADR-0058's
   "a failure is final only `abort_final_after` after" counts from it, not from the
   write-ahead. It is later, and therefore safer.
5. **D7: `until_before_abort_final`.**
   - When a defer row reaches `Timeout` while its rail's first failure report is not final yet
     (`until < first + D`), the scheduler journals
     `until_before_abort_final { defer, deferId, binding, key, until, abortFinalAt }`. It does
     so in the transaction that checks the row, before the arm runs.
   - The arm still runs: `Timeout` escalates. That is correct, only slower, and the entry lets
     a pilot tune its `until`s.
   - The entry is written once per row. A crash after that transaction and before the arm's
     first commit can write it again. It is advice, not evidence.
6. **The simulator does the same.**
   - Its client reads a non-final failure the same way: `first_abort_at` on the key, the
     `abort_reported` and `until_before_abort_final` entries, and the same payloads, so the
     differential suite compares them.
   - `late_success_after_abort(after)` on such a rail is allowed within `abort_final_after` of
     the rail's report, and breaks nothing.
   - At or after that time it breaks A1′. It is reported under the invariant `rail honesty
     (A1)`, and its detail names A1′.
   - The simulated resolution waits until a non-final failure is final, then asks again.
   - The crash-equivalence snapshot leaves out `abort_reported` and
     `until_before_abort_final`, as it leaves out `never_received` (ADR-0046): they record when
     a lookup happened, not what the program did.
7. **N0917 is retired and never reused.** The loader accepts `aborts_final = false` with
   `abort_final_after` (N0904 still requires the delay). The old failing case is now a passing
   one (`tests/rails/pass/aborts_not_final.rail.nolos`), and `09` keeps the code's row.

**Guarantees affected:** none weakened. A1′ is now enforced by the runtime rather than
assumed away by refusing such adapters. Agreement holds on a rail that undoes a failure within
`abort_final_after`.

**Consequences:**
- Compiler: `nolos-rails` (no N0917), `nolos-codegen-ts` (`abortFinalAfterMs`).
- Runtime: `runtime/ts` (`aborts.ts`, `HttpRail`, `Ledger.abortReported`/`firstAbortAt` on all
  three stores, `KeyRecord.firstAbortAt`, the scheduler, resolution).
- Simulator: `nolos-sim` (rails, ledger, scheduler, resolution, crash projection).
- Tests: the fixture package `tests/packages/non_final_abort` (in the differential suite and
  with a golden client); `HttpRail` unit tests; ledger conformance and a scheduler suite on
  memory, PGlite and Postgres; simulator tests; the soundness generator drawing such a
  binding.

## ADR-0065 — A rail that contradicts a final answer: one `rail_contradiction` exception, journaled and paged, no money moved (P1.4)
**Status:** Accepted (prompt 52; implements ADR-0062 decisions D16 and D17)
**Context:** A rail that breaks A1 (or A1′ past `abort_final_after`) reports a fate for a key
whose hold the ledger already holds as final with the other one. Until now only the simulator
saw it, as the rail's fault `rail honesty (A1)`. The pilot plan §7 relies on the runtime
journaling and escalating it, and on each one paging the pilot owner. Callbacks (P1.3) are not
built yet, and after a hold is final nothing looks its key up again. So the check needs an
entry point that callbacks, lookups and the host can all reach.

**Decision:**
1. **One entry point: the report log.**
   - `ledgerReports(ledger, journal, clock, page?)` returns a `ReportLog`. Its method
     `reported(binding, key, fate)` checks a report against the ledger.
   - `HttpRail` takes it as `reports`, which is required for every binding, like `aborts` for
     non-final ones. `status()` passes every final answer through it. That covers the
     scheduler's polls, `p.status()` and a resolution's `final_status` lookup.
   - P1.3's callback handler will call the same method. A host that reads statements can call
     it too.
2. **What contradicts.**
   - `Posted` and `Delivered` are a final commit. `Voided` and `Refunded` are a final failure
     (`finalFate`).
   - A report of the other fate is a contradiction.
   - A key no write-ahead bound, a hold in any other state, or a report that agrees records
     nothing.
   - A report on a hold that is not final yet is the normal answer, and the program's own
     reconciliation reads it.
3. **What it records (D16).**
   - It records, in one transaction:
     - the key's row is locked (`Ledger.keyHold`);
     - a reconciliation exception opens, `kind = "exception"`, with context
       `{ cause: "rail_contradiction", holdId, detail: { binding, key, final, reported, at } }`;
     - a journal entry is written: `rail_contradiction { binding, key, holdId, final, reported, at }`.
   - No money moves, and the hold keeps its state. A person resolves the exception through
     ADR-0058 (it closes once its hold is terminal), with the rail's statement line as
     evidence.
4. **Dedupe (D17).**
   - The exception is deduplicated on `(hold, cause)`, as every reconciliation exception is
     (ADR-0044 decision 6).
   - A hold has one key, and a final state contradicts exactly one fate. So this is the same
     as one per `(binding, key, reported fate)`.
   - A second report returns `undefined`, and writes no entry and no page.
5. **Paging (amended in prompt 53: exactly-once delivery through the outbox).**
   - The page is written to the outbox in the same transaction as the exception and the entry.
     It is an `outbox` row whose owner is the exception (`escalation_id`, migration `0012`, a
     third owner beside an invocation and a defer row), or the in-memory ledger's page list.
     Its id is `page:<escalation id>`, and its text is the entry's payload as canonical JSON.
   - After the commit, `sendPages(ledger, pager)` sends every unsent page through the host's
     `Pager` (`page(id, text)`), then records each sent.
   - The `DeferScheduler`, given the same `pager`, sends the unsent pages at the start of each
     pass. So a page a crashed process left is sent by the next pass of any worker.
   - **Exactly once, like an outbox SMS (ADR-0043 decision 4, ADR-0052).** The pager must
     deduplicate on the id.
     - A crash before the commit writes nothing; the next report records and pages it once.
     - A crash after the commit and before delivery leaves the page unsent, and the next pass
       sends it.
     - A crash after delivery and before it is recorded sent sends it again, under the same id,
       and the pager delivers it once.
     - Two workers that both find a page unsent send it under the same id.
   - `ledgerReports(ledger, journal, clock, pager)` takes the pager instead of the earlier
     optional `page` callback. The entry is written last in the transaction, so a journal that
     cannot join it (in memory) emits only once the page is written.
   - In the simulator, the page is written with the exception and sent after the effect
     `commit:contradiction`, a crash point. A restarted process sends what its predecessor
     left. A new check, `page once`, holds that each contradiction's page is written once and
     sent once. The sabotage `pages_not_resent` breaks it at exactly one crash point, which
     shows the crash sweep reaches it.
6. **The simulator does the same.**
   - A rail that commits what it reported aborted queues a `RailReport`.
   - The simulator's runtime settles the queue each time the rails move. A report whose hold
     is still open is kept and tried again, as a recorded callback is (D15).
   - `nolos sim serve` delivers the reports in `POST /clock`'s `reports` and in the
     `x-sim-reports` header. The differential harness settles them with `ledgerReports`, at the
     same points.
   - A new check, `contradiction escalated`, holds that for a request the rail flipped, if the
     hold is `Voided` or `Refunded`, there is exactly one `rail_contradiction` exception and
     one entry, and that no entry names a rail that kept its answer.
   - `rail honesty (A1)` is still reported, as the rail's fault.
   - The simulated team closes such an exception with a statement line.
   - The crash-equivalence snapshot leaves out `rail_contradiction`, which records when the
     runtime next read the rails, not what the program did.

**Guarantees affected:** none weakened. A1 is still an assumption. Its breach is now recorded,
escalated and paged by the runtime instead of only being seen by the simulator.

**Consequences:**
- Runtime:
  - `contradictions.ts`;
  - `Ledger.keyHold` on all three stores;
  - `HttpRailOptions.reports`, which is required;
  - the page outbox: `Ledger.writePage`, `unsentPages` and `markPageSent`, migration `0012`,
    `sendPages`, `Pager`, and `SchedulerOptions.pager` (amendment, prompt 53).
- Simulator: `contradiction.rs`, `Rails::reports`, the `contradiction escalated` check, and
  the resolution's evidence.
- CLI: `nolos sim serve` reports.
- Tests:
  - TS: `test/contradiction.ts` on memory, PGlite and Postgres, covering a report, a lookup,
    dedupe, the crash before recording, and no money moved;
  - simulator: a fault test, the non-final tests, and a negative test of the check;
  - soundness: the property counts its contradiction runs and requires some;
  - the differential suite.
  - The differential harness now renames ids walking keys in sorted order, as the simulator's
    canonical JSON has them. An exception context that names a hold had made the two sides
    number holds differently.

## ADR-0066 — The idempotency check's key terms are bounded; a key made from itself is refused
**Status:** Accepted (prompt 53)
**Context:** On commit 936e490 the CI fuzz smoke ran the verifier on one input for 1,522 s.
In the input, `%id = idem.derive %batch.1, %id` reads its own result. That is not SSA, but the
IR parser accepts it.

Rule 10's term fixpoint (`idem.rs`) rebuilt that value's term from its own previous term each
round, so the term grew one `Derive` deeper every round and never settled. The cost was
quadratic in the rounds, from cloning and comparing ever deeper terms. A debug build overflows
its stack.

**Decision:**
1. A key term never mentions its own value. An `idem.from` or `idem.derive` whose term would
   mention it is given its opaque term, and rule 10 reports `%v is a key made from itself`.
2. A key term has at most 256 nodes (`MAX_TERM`). A larger term is replaced the same way and
   reported. Without this cap, valid SSA could still build exponential terms, as in
   `%k2 = idem.derive %k1, %k1`, repeated.
3. The fixpoint runs at most `values + 2` rounds. Each round propagates terms one more step
   along an acyclic definition chain, so a valid function settles within that bound. One that
   has not settled by then is a rule-10 error.
4. A function with any of these errors has no key summary. Its callers check nothing through
   it, and the module is refused anyway.

**The bound:** O((values + 2) × (instructions + edges) × 256) per function for the terms, then
the unchanged path walk over terms of at most 256 nodes.

**Guarantees affected:** none weakened. Every case that changes now refuses the module; none
accepts something it refused before. The compiler's own IR has key terms of a few nodes.

**Consequences:**
- `nolos-ir` (`idem.rs`).
- `tests/ir/verify/rule10_key_made_from_itself.kir`.
- The input is kept in `fuzz/regressions/verifier/`. It is part of the verifier's fuzz smoke
  corpus, and `crates/nolos-ir/tests/fuzz_regressions.rs` requires it to finish in under a
  second.

## ADR-0067 — A `Customer` has a wallet in our ledger; the pilot's P2P session pays from it
**Status:** Accepted (prompt 53)
**Context:** The pilot (`docs/pilot-plan.md` §2) adds a USSD session for P2P on the model of
`PayMerchant`. It calls `p2p(from: Wallet, to, amt, key)` in its `execute` step. But a session
binds only `customer: Customer`, and a `Customer` had only an `msisdn`, so the session had no
wallet to pay from. Merchant payment pulls from the customer's rail wallet by `debit`. P2P instead
reserves on our ledger and pushes with `credit`, so it needs the subscriber's wallet in our
ledger. The user chose between giving `Customer` a wallet and other ways of funding the session,
and chose the wallet.

**Decision:**
1. `Customer { msisdn, wallet: Wallet }`. Both fields are `@copy`. `wallet` is the subscriber's
   wallet in our ledger, resolved by the host's directory as `Merchant.wallet` is. The TS runtime's
   `Customer` gets `readonly wallet: WalletRef`. The host builds it when the gateway opens a
   session.
2. The simulator's `test_customer` fixture names `test_wallet` as its wallet. `sim.balance` of a
   `Customer` still reads its rail balance (ADR-0047 decision 9).
3. The pilot's `P2P` session calls the unchanged `p2p(customer.wallet, to, amt, key)` flow on the
   GSMA binding's `credit`.
4. The pilot binds its own adapter file, `examples/pilot/rails/gsma_pilot.rail.nolos`. It is a
   copy of `GsmaMM_v1_2` under the name `GsmaMM_v1_2_Pilot`, named in the package's
   `nolos.toml` `[rails] adapters` (ADR-0062). It keeps the built-in's timeouts and finality
   windows until the operator gives the real ones.
5. The sandbox host reads its endpoint and credentials only from environment variables. None is
   committed.

**Guarantees affected:** none. A wallet is a Copy handle like `Merchant.wallet`. Reserving from it
goes through the same linear `Hold` and the same rail rules.

6. A directory below a package's root that has its own `nolos.toml` is a separate package, and
   is not part of the outer one. Without this, `examples/` would take in `examples/pilot/`'s
   modules, and their `pay`, `p2p` and `PayMerchant` would clash with its own.

**Consequences:**
- `01` §5 (handle fields), the prelude signature, `values.ts`, the simulator's fixtures.
- `nolos-driver`'s package discovery skips nested packages.
- `examples/pilot/`: built under `tsc --strict`, simulated with every fault, in the differential
  suite and the codegen goldens.

## ADR-0068 — Callbacks in the generated clients (P1.3): the adapter syntax, the auth schemes, placeholders, and where a callback is recorded
**Status:** Accepted (prompt 54)
**Context:** ADR-0062 D8–D15 decide what a callback may do. Building P1.3 needs answers that
D8–D15 do not give:
- how the adapter file writes `callback_auth`, `callback_header` and `callback { … }`;
- exactly what HMAC and JWS sign, given that D13 needs a signed timestamp;
- how the pilot adapter marks the settings the operator has not answered yet;
- how a callback, which names only a binding and a key, finds its operation;
- where callbacks are recorded so that the wake-up is atomic with the record.

**Decision:**
1. **Adapter syntax** (`02` §7.2, `08` §1). A setting's value may be a call,
   `IDENT "(" [ IDENT "=" STRING { "," … } ] ")"`, and an operation may have a
   `callback { … }` clause.
   - `callback_auth` is one of:
     - `hmac_sha256(header = "…", timestamp = "…")`;
     - `jws(header = "…")`;
     - `mtls(header = "…")`;
     - `none`;
     - `undecided`.

     D11's `over = body` is replaced by the `timestamp` header. Per D13, the HMAC is over the
     timestamp as well as the body.
   - `callback_header` is a string, the request header that carries our callback URL, or
     `undecided`. Without it, the URL is registered with the rail out of band (D9).
   - `callback { key = …, status = …, reference = …, amount = …, reason = … }` reads a callback
     with `response`'s rules and the operation's `map_state`. `key` and `status` are required.
     `key` may be `header("X-CorrelationID")`; every other field is a dotted path.
2. **Loader checks.**
   - **N0923** (callback settings):
     - a `callback` clause in an adapter without `async = callback`, or without
       `callback_auth`;
     - `callback_auth` or `callback_header` in an adapter with no `callback` clause;
     - an unknown scheme, or a scheme with missing or extra arguments.
   - **N0924** (callback blocks):
     - a block without `key` or `status`, or with any other field name;
     - blocks whose `key` differs;
     - two blocks of the same custody that are not the same.

   With these rules, the key and the hold's kind (a `Hold` is the outbound operation, a
   `Collection` the internal one) always name one block. So the handler always knows how to
   read a callback, without storing the operation per key.
3. **The schemes.** Each secret or key comes from `connect()` (D3), and every comparison is
   constant-time.
   - **`hmac_sha256`:** the header holds the lowercase hex HMAC-SHA256 of
     `<timestamp>.<body>`, with `callbackSecret`. The timestamp header holds epoch seconds.
   - **`jws`:** the header holds a compact JWS with a detached payload,
     `<protected>..<signature>` (RFC 7515 appendix F), over `<protected>.<base64url(body)>`.
     - The protected header names `alg` (`RS256`, `PS256` or `ES256`), `kid` (a key in
       `callbackKeys`) and `iat` (epoch seconds).
     - Any other `alg`, `HS256` included, is refused.
   - **`mtls`:** the host's TLS terminator checks the client certificate and puts the client's
     identity in the declared header. The runtime accepts the identities in `callbackClients`.
     The host must strip that header from every request it did not authenticate. `mtls` has no
     timestamp window (D13).
   - **Timestamps:** a signed timestamp more than `callbackSkewMs` (default 5 minutes) from the
     runtime's clock, in either direction, is refused.
   - **Failures:** a failed check answers 401 and is journaled
     `callback_rejected { binding, reason }`, with no secret or signature in it. Missing auth is
     `missing_signature`. A wrong signature, a wrong client identity, or a tampered body is
     `bad_signature`. A JWS key we do not have is `unknown_signing_key`. An `alg` we do not take
     is `bad_algorithm`. A timestamp outside the window is `expired_timestamp`.
4. **Placeholders and production.** `undecided` marks a setting the operator has not answered.
   - The pilot adapter has `callback_auth = undecided` and `callback_header = undecided`.
   - `connect()` refuses to build a binding in production when its adapter has an `undecided`
     setting. The error names the binding and the setting.
   - `connect()` also refuses, in production:
     - `none`, naming the binding (D11);
     - a scheme without its secret, keys or client list;
     - `callback_header` without `callbackUrl`.
   - Production is the default. Tests and the simulator's hosts pass `testing: true`, which
     treats `undecided` as `none`.
5. **The handler.** `rt.callbacks.handle(binding, { method, path, headers, body })` answers a
   status. The `node:http` adapter (`callbackListener`) mounts it at
   `POST|PUT /nolos/callbacks/<binding>`.
   1. It checks auth (401), reads the body as JSON (400) and reads the key (400). Both 400s are
      journaled `callback_rejected` with reason `unreadable` or `no_key`.
   2. A key with no write-ahead answers 200 and is journaled `callback_unknown_key` (D14).
   3. Otherwise the event is recorded and the answer is 200.
   4. After the answer, the runtime acts on the event and marks it acted.
5a. **Recording** is one transaction on the `DeferStore`. It does two things:
   - inserts into `callback_events`, keyed by binding, key, status, reference and the body's
     sha256 (D13 a). A repeat changes nothing;
   - makes every scheduled `defer` row of that binding and key due now (D12).

   A row scheduled later under a key with a recorded event is due at once (D15). Migration
   `0013`.
5b. **Acting** (D12) does nothing but lookups. A callback is a hint, never evidence.
   - **A contradiction:** a callback that contradicts the final answer of its hold causes one
     lookup. The lookup's answer goes to the `ReportLog` (P1.4).
   - **A deposit:** an authenticated `Committed` callback of an internal operation, whose
     deposit is not recorded yet, causes one lookup. If the lookup confirms the key committed
     that amount, the deposit is recorded.
   - **After a crash:** an event not marked acted is acted on again by the scheduler's next
     pass. Every step of acting is idempotent.
6. **The simulator.** A binding whose adapter has `callback` clauses delivers a callback when
   the rail decides a request, whether at once or late.
   - `lost_callback` delivers none.
   - `duplicate_callback` delivers each callback twice, on payouts too.
   - The simulator's runtime receives the callbacks each time the rails move, after their
     reports, and records each one as the TS runtime does: the dedupe, the wake-up and D15. The
     record is a crash point (`commit:callback`); an event recorded and not acted on is acted
     on when the rails next move.
   - Acting in the simulator makes the contradiction lookup. It never makes the deposit
     lookup: the simulated rail's deposit event arrives with its decision, so the deposit is
     already recorded when the callback comes. The harness records `x-sim-deposits` before it
     hands over callbacks, so the TS runtime makes no deposit lookup either.
   - A rail breaking A1 (`late_success_after_abort`) is still reported as before (ADR-0065),
     not as a callback.
   - In the differential suite, `nolos sim serve` hands its callbacks to the harness, which
     signs them for the adapter's scheme with test credentials and gives them to the
     generated runtime's handler.
7. **Built-in adapters are unchanged:** they declare no `callback` clause. How each operator
   signs is not knowable in advance, so callbacks are configured in a package's own adapter
   file.

**Guarantees affected:** none weakened. A callback changes no hold and moves no money by
itself. Its effects are a wake-up and lookups, whose answers go through the rules that already
hold (ADR-0038, ADR-0039, ADR-0065).

**Consequences:**
- `nolos-rails`: model, parser and checks; codes N0923 and N0924.
- `nolos-codegen-ts`: the spec's callback fields.
- Runtime:
  - `HttpRail`: the callback header, production checks, and verifying and reading a callback;
  - `callbacks.ts`, the handler, and the `node:http` adapter;
  - `callback_events` on the three stores;
  - `Ledger.depositRecorded`.
- `nolos-sim` and `nolos sim serve`: callbacks as events; the differential harness signs and
  delivers them.
- The pilot adapter: `callback` clauses, with the auth scheme and URL mode left `undecided`.

## ADR-0069 — The `forged_callback` fault, and repeated callbacks journaled
**Status:** Accepted (prompt 55)
**Context:** ADR-0068 tests forged callbacks only in the handler's unit tests. Prompt 55 asks for
a simulator fault, `forged_callback`, with four forgeries: a wrong signature, a wrong key, a
valid signature for another binding, and the replay of an old valid callback. Each must be
rejected and journaled, move no money and wake no lookup, on every `callback_auth` method.
Three points are not settled by ADR-0062 or ADR-0068:
- `mtls` signs no timestamp. A replay of a callback already recorded is deduplicated
  (D13 a): it answers 200 and is not journaled, so it would leave no trace;
- a signature "for another binding" is refused only if that binding's credentials differ;
- `none` and `undecided` authenticate nothing, so no forgery can be refused on them.

**Decision:**
1. **The fault.** `forged_callback(kind)` is on a new facet of its own, the *forgery* facet,
   so it composes with every fate and deposit fault. `kind` is one of `"wrong_signature"`,
   `"wrong_key"`, `"other_binding"` and `"replay"`; any other is an error. It is in the test
   prelude (`simulate(R, [forged_callback("replay")])`) and in `--simulate`.
2. **What the rail does.** It applies only to a binding whose adapter calls back with
   `hmac_sha256`, `jws` or `mtls`. On any other binding, the run fails: the fault did not apply.
   - The first three kinds are sent when the rail receives a request. Each claims that the
     request committed the hold's amount, under the request's own key, signed:
     - `wrong_signature`: with the binding's credentials, then corrupted (for `mtls`, an
       identity the binding does not trust);
     - `wrong_key`: with a key the binding was never given (a JWS `kid` it does not have, an
       HMAC secret it does not hold, an untrusted client);
     - `other_binding`: with another binding's valid credentials.
   - `replay`: the rail's own callback about a decision is sent again 6 minutes later, past the
     5-minute window, with its original signature and timestamp. It applies only when the rail
     called back about the request.
3. **What the runtime does.** No forgery is ever recorded. A forgery records no event, wakes no
   row, and causes no lookup or deposit.
   - `hmac_sha256`: every forgery answers 401 and is journaled `callback_rejected` with reason
     `bad_signature`, except the replay, whose reason is `expired_timestamp`.
   - `jws`: the reason is `bad_signature` for a wrong signature, `unknown_signing_key` for a
     wrong key or another binding's key, and `expired_timestamp` for the replay.
   - `mtls`: the reason is `bad_signature` for the first three kinds. A replay cannot be told
     apart from the rail's own retry, so it is deduplicated and answered 200 (decision 4).
4. **Repeated callbacks are journaled.** A callback the handler already recorded answers 200 as
   before, records nothing and wakes nothing, and is now journaled
   `callback_repeated { binding, key }`, on every scheme. So an `mtls` replay leaves a trace,
   and so does `duplicate_callback`'s second delivery.
5. **Credentials per binding.** `other_binding` is refused only because each binding has its own
   credentials. `08` §1 now says so: two bindings must not share a callback secret, signing key
   or client identity. A rail that signs for every binding with one key cannot tell its
   bindings apart, and neither can the runtime. The differential harness gives each binding its
   own test credentials.
6. **`none` and `undecided`.** No forgery can be refused on them, which is why production
   refuses them (ADR-0062 D11, ADR-0068 decision 4). The handler's tests show a forgery
   accepted under `testing: true`, as the reason for that refusal.

**Guarantees affected:** none weakened. A forgery changes nothing but the journal.

## ADR-0070 — The soundness generator draws callbacks
**Status:** Accepted (prompt 55)
**Context:** P1.3 asks that the soundness generator draw callbacks, and prompt 55 names six
kinds: on time, late, early, duplicated, lost and forged. The generated module binds `Momo` to
the built-in `GsmaMM_v1_2`, which does not call back, or to its non-final copy (ADR-0064).
"Early" is not a fault: it is a callback that arrives before the request's own answer (D15).

**Decision:**
1. **Adapters that call back.** `tests/packages/soundness/rails/` holds three copies of the
   built-in GSMA adapter, `GsmaMM_v1_2_CbHmac`, `GsmaMM_v1_2_CbJws` and `GsmaMM_v1_2_CbMtls`,
   each with a `callback` clause on both operations (key in `X-CorrelationID`) and signed with
   one scheme. A case binds `Momo` to the built-in (6 in 11), the non-final copy (2 in 11), or
   one of the three (1 in 11 each). `Switch` (Mojaloop) does not call back.
2. **The six kinds.** They come from the faults the generator already draws, plus one facet:
   - on time: the rail decides at once, and its callback follows its answer;
   - early: the answer is lost (`timeout`, `http_5xx_but_done`) while the rail decides, so the
     callback arrives before the runtime learns the fate from an answer or a poll;
   - late: `late_success`, `late_failure` or `late_success_after_abort`;
   - duplicated: `duplicate_callback`; lost: `lost_callback`;
   - forged: `forged_callback` with any of its four kinds, on the forgery facet (ADR-0069),
     drawn only when `Momo` calls back (1 in 5).
   Crashes at `commit:callback` come from `crash_after`, as for every other effect.
3. **What is checked.** Every invariant, crash equivalence and the owned-list check, as for
   every case (ADR-0049, ADR-0060). On top of them, for a run whose request reached a
   calling-back `Momo`:
   - no forged callback was ever recorded;
   - a forgery that applied was journaled with the reason ADR-0069 gives for its scheme and
     kind (`callback_repeated` for an `mtls` replay);
   - under `lost_callback`, no callback on `Momo` was recorded.
   A run is counted under each kind that applied (from the rail's applied faults, not those
   drawn). At 1,000 cases or more, a kind no run exercised fails the property; below that, the
   property fails only if no run reached a calling-back `Momo`.

**Guarantees affected:** none weakened. The property now covers the callback path.

## ADR-0071 — `callback_auth = url_token`
**Status:** Accepted (prompt 56)
**Context:** The pilot's first operator is the MTN MoMo Open API, used directly. Its callbacks
are not signed and not retried. The callback URL is sent with each request in `X-Callback-Url`,
and must be on a host registered in advance. None of `hmac_sha256`, `jws` or `mtls` applies,
and `none` is refused in production (ADR-0062 D11). A secret the rail only echoes back is the
one thing such a rail can carry.

**Decision:**
1. **The scheme.** `callback_auth = url_token` takes no argument. It needs `callback_header`:
   the token is per transaction, so the URL is sent with each request. Without it the loader
   reports N0923. `callback_header = undecided` is allowed, and refused by a production
   `connect()` as before.
2. **The token.** For binding `b` and key `k`, the token is the base64url form, without padding,
   of HMAC-SHA256(`callbackSecret`, `"nolos-callback-token" NUL b NUL k`). It is 43 characters.
   - It is derived, so it needs no storage and survives a restart.
   - The same key gives the same token, so a retried request sends the same URL.
   - It is secret per transaction: one transaction's token says nothing about another's.
   - It is per binding: another binding's token for the same key differs, even under a shared
     secret, which ADR-0069 decision 5 forbids anyway.
3. **The URL.** A request carries `callbackUrl + "/" + token` in `callback_header`.
   `callbackListener` takes the binding from the first path segment after `/nolos/callbacks/`
   and gives the rest of the path to the handler.
4. **The check.** The handler reads the key the way the `callback` clause says. It then
   compares the path's last segment with the token for that key, in constant time.
   - A callback with no token in its path, or no key, is refused with `missing_signature`.
   - A wrong token is refused with `bad_signature`.
   - Either answers 401 and is journaled `callback_rejected`, as for every scheme.
   - A valid token for a key the runtime does not know is journaled `callback_unknown_key`
     and answered 200 (D14). Only a token for that key can get this far.
   - Nothing is signed with a time, so there is no skew window. A replay of a callback already
     recorded is stopped by the dedupe and journaled `callback_repeated`, as with `mtls`
     (ADR-0069 decision 4).
5. **Never evidence.** The token shows that the sender knew the URL, not that the rail wrote
   the body. A `url_token` binding counts as unauthenticated for D12's deposit rule, so its
   callbacks are never evidence.
   - A callback only makes its key's reconciliation due now. The adapter's `lookup` decides,
     as it does for every scheme.
   - A `Committed` callback about a collection never causes a deposit lookup.
   - One that contradicts a final answer still causes one lookup (P1.4).
6. **Production.** `connect()` accepts `url_token` with a non-empty `callbackSecret` and
   `callbackUrl`, and throws otherwise, naming the binding. `none` stays test-only.
7. **The simulator.** `url_token` is a signed scheme for `forged_callback`.
   - `wrong_signature` corrupts the token, `wrong_key` derives it with a secret the binding
     does not hold, and `other_binding` uses another binding's token. All three are refused
     with `bad_signature`.
   - `replay` is deduplicated and journaled `callback_repeated`, as for `mtls`.
   - The soundness generator draws a `url_token` copy of the GSMA adapter.

**Guarantees affected:** none weakened. A `url_token` callback can cause at most the lookups any
callback can (D12). It never records a deposit, and production still refuses `none`.

## ADR-0072 — The MTN MoMo Open API adapter: `key_format`, placeholder settings, per-operation credentials
**Status:** Accepted (prompt 56)
**Context:** Phase 1 of the pilot talks to the MTN MoMo Open API directly (pilot plan §1). Per MTN's
public documentation:
- every request names itself with `X-Reference-Id`, which must be a UUID v4;
- the result is read with `GET /collection/v1_0/requesttopay/{id}` or
  `GET /disbursement/v1_0/transfer/{id}`, whose `status` is `PENDING`, `SUCCESSFUL` or `FAILED`;
- the request itself is answered `202 Accepted` with no body;
- each product (Collection, Disbursement) has its own subscription key
  (`Ocp-Apim-Subscription-Key`) and API user. A bearer token comes from
  `POST /<product>/token/` with `Basic(api_user:api_key)`, and it expires;
- callbacks are not signed and not retried (ADR-0071).
The operator has not yet given its timeouts, or said whether `FAILED` is final. Three things
were missing from the adapter language and runtime: a rail-side id derived from our key, a way to
mark a setting provisional, and credentials that differ by operation.

**Decision:**
1. **`key_format = uuid_v4`.** The id the rail sees is a UUID derived from our key, wherever the
   adapter names the key on the wire: in `key_header` and in `{key}` in `http`, `status` and
   `lookup` paths.
   - The UUID is the first 16 bytes of SHA-256(`"nolos-reference-id" NUL key`), with the version
     nibble set to 4 and the variant bits to `10`, written lowercase and hyphenated (8-4-4-4-12).
     The same key always gives the same UUID, so a lookup after a restart finds the request.
     It is a valid v4 UUID, derived rather than random.
   - Vectors are in `tests/vectors/reference_id.json`. The runtime and the simulator must agree
     on every one.
   - In request, response and `callback` bodies, `key` is still our key. That is how the rail
     echoes it (MTN's `externalId`), and how a callback or a lookup names its request.
   - The loader requires every operation's `request` to carry `key` under `key_format = uuid_v4`
     (N0925), since nothing else on the wire names our key. Any other `key_format` value is also
     N0925. Without the setting, `key_format` is `as_is`, today's behaviour.
2. **`undecided(<value>)`.** `timeout`, `aborts_final`, `abort_final_after`,
   `not_found_final_after` and `idempotency_retention` may be written `undecided(<value>)`.
   - The value is a provisional answer. The checker, the simulator and the generated client use
     it exactly as if it were written plainly.
   - The adapter's spec lists the settings as `undecided`. A production `connect()` throws,
     naming the binding and every undecided setting, together with an `undecided`
     `callback_auth` or `callback_header`. Tests and simulator hosts pass `testing: true`.
   - Any other setting written `undecided(…)` is an error (N0913, a malformed adapter).
   - The bare `undecided` of `callback_auth` and `callback_header` (ADR-0068) is unchanged.
   - Provisional values must be conservative, and the MTN adapter's are:
     - `aborts_final = undecided(false)`: a failure may still be undone until
       `abort_final_after`;
     - `abort_final_after = undecided(24h)`;
     - `not_found_final_after = undecided(15m)`;
     - `idempotency_retention = undecided(7d)`;
     - `timeout = undecided(5s)`. The pilot bindings set their own `timeout = 1500ms`, which
       the deadline checks use.
3. **Per-operation credentials.** `HttpRailOptions.auth(op)` is called for every request and
   every lookup, with the operation's name. It returns headers to merge into the request.
   - A host maps each operation to its product's credentials.
   - The runtime's `bearerToken({ url, user, password, headers, fetch, clock })` fetches a
     client-credentials token with `Basic(user:password)` and caches it. It fetches a new one
     60 seconds before `expires_in` runs out, and one fetch serves every caller waiting for it.
   - A token is never logged or journaled.
   - A request answered 401 is not sent again (ADR-0039). It is `Unknown`, and the program's
     reconciliation looks it up with a fresh token.
4. **The MTN adapter**, `examples/pilot/rails/mtn_momo.rail.nolos`, is `MtnMomo_v1`:
   - `transfer` (Disbursement, `custody = outbound`) for P2P;
   - `requesttopay` (Collection, `custody = internal`) for merchant payment;
   - `key_header = "X-Reference-Id"`, `key_format = uuid_v4`, `externalId: key`;
   - `callback_auth = url_token` and `callback_header = "X-Callback-Url"`;
   - `map_state { "SUCCESSFUL" => Committed, "FAILED" => Aborted, "PENDING" => Unknown,
     _ => Unknown }`.
   The 202 with no body is `Unknown`, as any unreadable answer is, so every request is settled
   by its callback or by `defer reconcile`.
   The pilot host reads every credential from environment variables. None is committed.
5. **Merchant payment confirms instead of asking for our PIN.** With `requesttopay`, the
   customer approves the debit on their handset with their MoMo PIN. That is the authorization
   of a debit from their MTN wallet, so `PayMerchant`'s own PIN step was redundant. It becomes
   a yes/no confirmation (`1` to pay), as the user decided (prompt 56). P2P keeps its PIN,
   because it pays from the customer's wallet in our ledger.

**Guarantees affected:** none weakened.
- A `uuid_v4` key is a function of our key, so idempotency and lookups after a restart hold
  (A3, ADR-0039).
- Provisional settings are conservative and refused in production.
- A 401 or a 202 without a body is `Unknown`, never `Aborted`.

## ADR-0073 — MTN collections: our own lookup is the deposit evidence, reconciled daily
**Status:** Accepted (pilot readiness follow-ups, R1)
**Context:** A collection is `Committed` only once its whole deposit is recorded (ADR-0025 H4,
ADR-0044 decision 6). MTN's Open API has nothing that reports a deposit into our Collection
account apart from the request's own status. So in the sandbox, 20 of 20 SUCCESSFUL merchant
payments escalated with `no_deposit_by_until` (`docs/pilot-readiness.md` R1). A `url_token`
callback is not signed, so it is never evidence (ADR-0071).

MTN's public documentation says:
- `POST /collection/v1_0/requesttopay` is answered `202 Accepted`. The result is read with
  `GET /collection/v1_0/requesttopay/{X-Reference-Id}`, and that request carries our
  subscription key and our own bearer token (momodeveloper.mtn.com, API documentation, Collection).
- A request to pay stays `PENDING` until the payer approves or declines it, or it times out
  (`EXPIRED`). The callback is sent once, when the request reaches a final state (`SUCCESSFUL` or
  `FAILED`), and is never retried; a partner that misses it polls the status
  (https://momodeveloper.mtn.com/api-documentation/callback,
  https://momoapi.mtn.co.rw/api-documentation/use-cases/).

The user gave a documented 5-minute approval window (MTN Rwanda), and 5 to 15 minutes reported
across countries. A web search on 2026-12-08 found no page stating either figure, so they are
recorded here as the user's report. They set the merchant hold expiry (ADR-0074).

**Decision:**
1. **`deposit_evidence = lookup`.** This adapter setting (`deposit` by default) may be given
   only to an adapter with a collection (`custody = internal`); otherwise it is N0913. With
   `lookup`:
   - a `Committed` answer to our own authenticated lookup is the collection's deposit. The
     lookup is the reconciliation's `status`, under our key (`X-Reference-Id`), answering about
     that key's hold (ADR-0038).
   - The deposit is recorded in the transaction that applies the arm, with `recordDeposit`. It
     is recorded for the hold's whole amount, under the rail's reference (`lookup:<key>` when
     there is none), and bound to the key and the hold. It is recorded only if nothing is
     deposited yet.
   - A committed amount other than the hold's is still `Unknown` (`amountMismatch`, ADR-0047
     decision 5). It is never a deposit.
2. **Direct answers and callbacks are not evidence.** The answer to the request itself, and any
   callback, never record a deposit. On such an adapter, a `Committed` request answer without a
   deposit stays `Unknown`, as before. It opens no `committed_without_deposit` exception,
   because the lookup that follows is expected to settle it. If nothing confirms by `until`,
   the escalation is unchanged (`no_deposit_by_until`). `url_token` callbacks stay wake-ups
   only (ADR-0071).
3. **Daily reconciliation.** `reconcileCollections({ ledger, journal, rails, binding, from, to,
   records? })` compares every collection the ledger settled in a window
   (`Ledger.settledCollections`, on all three stores) with the rail's own record. That record
   is the host's statement where the rail has one. Otherwise it is the same lookup, asked
   again.
   - A record that disagrees (`Aborted`, or another amount) opens one `collection_reconciliation`
     exception on the collection and journals `collection_reconciliation_mismatch` once.
   - `Unknown` opens nothing, and the collection is reported unconfirmed.
   - No money moves.
   - `examples/pilot/host/reconcile.ts` runs it each day for the UTC day before. MTN has no
     Collection transaction report, and the account balance moves with sweeps, so the pilot
     compares by lookup.
4. **A lookup that later contradicts** (MTN says `FAILED` for a posted collection) is a rail
   contradiction: a `rail_contradiction` exception with one page (ADR-0065). The daily run opens
   its own `collection_reconciliation` exception as well.
5. **The simulator** records the deposit the same way, emits no deposit events for such an
   adapter, and reports the deposit faults (`excess_deposit`, `deposit_mismatch`) as not applied
   to it.

**Guarantees affected:** A collection is still never `Committed` without evidence of its whole
deposit. What counts as that evidence on a `lookup` adapter is now the rail's authenticated
answer about our own request. The risk is a rail that says SUCCESSFUL and does not credit our
account. The daily reconciliation and contradiction detection exist to find that case, and
until pilot data shows it does not happen, it is accepted for MTN.

## ADR-0074 — The merchant payment's approval window
**Status:** Accepted (pilot readiness follow-ups, item 3)
**Context:** A `requesttopay` stays `PENDING` until the payer approves or declines it on the
handset, or MTN times it out (`EXPIRED`) (ADR-0073 gives the sources). The approval window is
not published by MTN for Cameroon. The user reports 5 minutes documented by MTN Rwanda and 5 to
15 minutes across countries. The pilot's merchant hold lasted 120 s, so a customer who approved
after two minutes was escalated.

**Decision:**
1. `merchant_pay`'s collection expires after **20 minutes** (`expires = 20m`), past the longest
   approval window reported. Its `defer reconcile` runs `until = hold.expiry`, so it looks the
   request up every 30 s while the customer may still approve.
2. **The USSD session does not wait for the approval.** `execute` (within 4 s) sends the request
   and ends. MTN's `202` is `Unknown`, so the outcome is left to the reconciliation. The screen
   says "Approve the payment on your phone. You will get an SMS."
3. **The result goes by SMS** from the arm that settles the payment: paid; not made, nothing
   taken; or, on escalation, being checked by our team.
4. The window applies to every hold sent to MTN: a hold must outlive the adapter's finality
   windows (ADR-0075).

**Guarantees affected:** none. A longer hold keeps the customer's funds unclaimed for longer
only on our side of a collection. Nothing is debited until MTN commits.

## Open questions

- Q1: Should `split` with non-literal parts be allowed outside `split_by` (runtime check N0110)?
- Q2: Static max length for `Msisdn`/`String` in screen checks — annotate or infer? *Answered
  by ADR-0052 S6.*
- Q3: How should refunds after `Aborted` on a payout (remittance) be modelled — a standard
  library flow, or a required `on_abort` clause?
- Q4: Localised diagnostics — ship French at M5 or later?
- Q5: The workspace's declared minimum Rust is 1.75, but it builds only from 1.85
  (`clap_lex` 1.1.1 is edition 2024; `toml` 1.x needs 1.85), and no CI job built it with 1.75
  before ADR-0055. Lower `clap` and `toml` until 1.75 builds and add a workspace MSRV job, or
  record the real minimum in an ADR?
- Q6: Escalations in `nolos-sim`'s crash-equivalence snapshot keep their raw hold ids (ADR-0059
  note): rename them as the journal's are, through the same bijection, or keep the stricter
  comparison? *Answered in ADR-0059: keep the stricter check; rename only after a false alarm.*
