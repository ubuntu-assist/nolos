# 09 — Diagnostics

## 1. Format

```
error[N0102]: Hold<XAF> `hold` may reach end of flow in state Reserved
  --> flows/p2p.nolos:14:9
   |
 9 |   let hold = from.reserve(amt, expires = 120s)
   |       ---- hold created here
...
14 |       Timeout => notify_ops(hold.amount)
   |       ^^^^^^^ on this path `hold` is never posted, voided or escalated
   |
   = path: Switch::transfer → Unknown → reconcile → Timeout
   = help: add `escalate(hold)` to the Timeout arm
```

Every diagnostic has: severity (`error`, `warning` or `note`), code, message, primary span +
label, optional secondary
spans, optional `path` note (for path-sensitive errors), and a `help`. `nolos explain N0102`
prints the long-form entry from `docs/diagnostics/N0102.md`.

## 2. Code ranges

| Range | Phase |
|---|---|
| N00xx | Lexing, parsing, resolution |
| N01xx | Linearity and typestate (G1, G3) |
| N02xx | Outcome exhaustiveness (G2) |
| N03xx | Types, currency, scale, money arithmetic |
| N04xx | Idempotency (G5) |
| N05xx | Tariffs |
| N06xx | Effects, budgets, sessions (G4) |
| N07xx | Control flow restrictions |
| N09xx | Project / build / backend |

## 3. Registry

| Code | Message | Phase |
|---|---|---|
| N0001 | unknown name `{name}` | resolve |
| N0002 | `{name}` is defined more than once | resolve |
| N0003 | `{name}` is private to module `{m}` | resolve |
| N0004 | retired (ADR-0052): was "the body of session step `{s}` is not checked until M5"; step bodies are checked, and the code is never reused | — |
| N0005 | `{name}` is a currency code and cannot be used as a name (ADR-0026) | resolve |
| N0006 | retired (ADR-0047): was "the test prelude in `{f}` is not type-checked until M4"; the test prelude is type-checked, and the code is never reused | — |
| N0010 | unexpected character | lexer |
| N0011 | money literal has more decimals than {cur} scale {s} | lexer |
| N0012 | unknown currency code `{code}` | lexer |
| N0013 | unterminated string | lexer |
| N0014 | unterminated block comment | lexer |
| N0015 | unknown or invalid escape sequence `{seq}` | lexer |
| N0016 | unescaped `}` in string | lexer |
| N0017 | a module mixes English and French keywords (`01` §15, ADR-0056) | lexer |
| N0020 | expected {expected}, found {found} | parser |
| N0021 | comparison operators cannot be chained | parser |
| N0022 | {construct} arm has no body | parser |
| N0101 | use of moved value `{x}` | linearity |
| N0102 | linear value `{x}` dropped / hold not resolved on some path (including binding it to `_` or discarding it as an expression statement, ADR-0024) | linearity / typestate |
| N0103 | `{method}` not allowed: `{x}` is in state {state} (e.g. a voluntary `void` of a `Pending` hold), a use after a terminal transition (`{x}` is Posted), or `capture`/`split_by` on a collection (ADR-0042) | typestate |
| N0104 | `{x}` was moved into a defer block | linearity |
| N0105 | shadowing live linear binding `{x}` (reported by the linearity check, ADR-0026) | linearity |
| N0106 | linear value moved inside loop | linearity |
| N0107 | `{op}` needs evidence for hold `{x}`, found evidence for hold `{y}` | typestate |
| N0108 | probe for hold `{x}` must be escalated with its hold: `escalate({x}, {p})` | typestate |
| N0109 | cannot access an element of a list of holds; iterate with `for` (any member of a list of holds, reported by the type checker; it stops linearity, N0916) | typeck |
| N0110 | split sum could not be proven equal (runtime assertion inserted; on failure the flow stops and everything it owns is escalated) | linearity (warning) |
| N0111 | `Pending` hold or its evidence `{x}` cannot be {moved/passed/stored/returned}; settle it here with `post`, `void`, `escalate` or `defer reconcile` (ADR-0023) | linearity |
| N0112 | list `{x}` may only pair holds with Copy values, and lists of linear values cannot nest | linearity |
| N0201 | match is not exhaustive: missing {variants}; for a `let` or `for`, the pattern of this {statement} does not cover {variants} | exhaustiveness |
| N0202 | `Unknown` must be handled explicitly, not by `_` | exhaustiveness |
| N0203 | `?` cannot propagate `Unknown` (on any plain `Outcome`, ADR-0032) | exhaustiveness |
| N0204 | reconcile block must have arms Committed, Aborted, Timeout | exhaustiveness |
| N0205 | `?` cannot be used on the outcome of a rail operation on a hold | exhaustiveness |
| N0206 | reconcile block needs a finite `until` | exhaustiveness |
| N0207 | probe from rail `{a}` used with `{b}::status` | exhaustiveness |
| N0208 | this match arm can never run | exhaustiveness (warning) |
| N0301 | currency mismatch: {a} vs {b} | typeck |
| N0302 | scale mismatch: {a} vs {b} | typeck |
| N0303 | a bare number is not money; write `{n} {cur}` | typeck |
| N0304 | rounding mode required (including a `Percent` part in `split`, ADR-0024) | typeck |
| N0305 | subtraction may underflow; use `checked_sub` | typeck |
| N0306 | money × money is not defined | typeck |
| N0307 | `{op}` is not available on collection account `{rail}::collection` | typeck |
| N0308 | collection `{x}` belongs to rail `{r1}`, not `{r2}` | typeck |
| N0309 | flow `{f}` cannot take or return non-Copy type `{ty}`; flows return `Result<T, Reason>` | typeck |
| N0310 | `{ty}` is rail evidence and cannot be constructed or converted | typeck |
| N0311 | `Pin` is secret: it cannot be {interpolated, compared, stored in a record, journaled} (ADR-0026) | typeck |
| N0312 | mismatched types: expected `{a}`, found `{b}` (ADR-0027) | typeck |
| N0313 | no method, field or operation `{x}` on `{ty}` (ADR-0027) | typeck |
| N0314 | wrong arguments to `{f}`: count, missing, unknown or duplicate named (ADR-0027) | typeck |
| N0315 | the type of `{e}` cannot be inferred; annotate it (ADR-0027; also an argument of unknown type at a union parameter, ADR-0028) | typeck |
| N0316 | {`return`, `?`} cannot be used inside a `defer reconcile` arm (ADR-0029) | typeck |
| N0317 | a lambda cannot capture `{x}`, which has non-Copy type `{ty}` (ADR-0029) | typeck |
| N0318 | `@copy` on field `{f}` of non-Copy type `{ty}` (ADR-0030) | typeck |
| N0401 | `IdemKey::new()` is only allowed in tests | idempotency |
| N0402 | idempotency key `{k}` used for two rail calls on one path | idempotency |
| N0403 | rail call requires an idempotency key | idempotency |
| N0501 | tariff ranges overlap (ADR-0052) | tariffs |
| N0502 | tariff ranges leave a gap at {amount} (ADR-0052) | tariffs |
| N0601 | session `{s}` worst case {t} exceeds budget {b}: the steps' `within` budgets add up to `t` (ADR-0052) | budgets |
| N0602 | screen text at step `{step}` may be {n} chars, or {n} UTF-16 code units on a UCS-2 screen (max {m}), or has no maximum length (ADR-0052, ADR-0057) | budgets |
| N0603 | effect `{e}` not allowed inside reconcile (includes `reserve`, `hold_funds`, `expect`, directly or through a callee; ADR-0051) | effects |
| N0604 | flow `{f}` (or step `{s}` of session `{x}`) worst case {t} exceeds deadline {d} (ADR-0051, ADR-0052) | budgets |
| N0605 | loop over list of unknown length in a deadline-bound flow (ADR-0051) | budgets |
| N0606 | the function passed to `split_by` must be pure | effects |
| N0607 | a request cannot run inside a lambda, and a function that needs a durable frame cannot be a value (ADR-0033) | effects |
| N0608 | PIN `{x}` is still needed after a checkpoint, which would persist it (ADR-0043) | effects |
| N0609 | PIN `{s}` is collected but never verified (ADR-0052) | sessions |
| N0701 | recursion is not allowed in Nolos | control flow |
| N0702 | `assert` is only allowed in @test functions | resolve |
| N0703 | `@audit(off)` needs a reason | resolve |
| N0901 | unsupported target `{t}` | driver |
| N0902 | adapter operation `{op}` takes a hold but returns a plain `Outcome`; return `Outcome<…, {h}>` | rails loader |
| N0903 | adapter operation `{op}` has `custody = {c}` but takes a `{ty}` | rails loader |
| N0904 | adapter `{a}` has `aborts_final = false` but no `abort_final_after` | rails loader |
| N0905 | adapter operation `{op}` has no key-addressable `lookup` | rails loader |
| N0906 | adapter `{a}` must declare `{field}` (`not_found_final_after` and `idempotency_retention`) | rails loader |
| N0907 | house account `{a}` is not mapped in nolos.toml (ADR-0026) | driver (config) |
| N0908 | nolos.toml maps account `{a}`, which no module declares (ADR-0026) | driver (config) |
| N0909 | nolos.toml is not valid TOML, `[accounts]` has the wrong shape (ADR-0026), `[build] locale` names an unknown locale (ADR-0034), `[package] keywords` is not `"en"` or `"fr"` (ADR-0056), `[ledger] latency` or `[fx] quote_latency` is not a duration in `ms`, `s` or `m` (ADR-0051), or `[escalation]` has the wrong shape, a `second_approver_above` that is not an amount of its currency, or a currency it names with no `[escalation.destinations]` account for one of `suspense`, `unattributed` and `collection_received` (ADR-0058), or `[rails] adapters` is not a list of path strings (ADR-0062) | driver (config) |
| N0910 | signature files are reserved for the compiler's prelude (ADR-0028) | driver |
| N0911 | the wildcard `_` maps to `{v}`; it may only map to `Unknown` (ADR-0037) | rails loader |
| N0912 | the response of adapter operation `{op}` does not map `{field}` (`status` and `reference` are required, ADR-0037) | rails loader |
| N0913 | malformed adapter file: syntax, a non-dotted response path, an unknown or repeated setting or clause, a missing `http` or `map_state`, a reserved operation name, a hold not first, not exactly one `IdemKey`, an unknown placeholder (ADR-0037) | rails loader |
| N0914 | the request of `{op}` references `{x}`: only parameters, a hold's `amount` and `amount.currency`, and constants (ADR-0037) | rails loader |
| N0915 | `nolos build` needs a `nolos.toml`: none in `{dir}` or above (ADR-0026, ADR-0038) | driver |
| N0916 | note: linearity and exhaustiveness were not checked: {modules} have errors (ADR-0038) | driver |
| N0917 | retired (ADR-0064): was "adapter `{a}` has `aborts_final = false`, which the runtime does not enforce yet"; `HttpRail` and the simulator enforce it, and the code is never reused | — |
| N0918 | rail binding timeout {t} is above the timeout of `{a}`, {limit} (ADR-0051) | resolve |
| N0919 | warning: rail binding option `{o}` has no effect yet; `{a}`'s value is used (ADR-0051) | resolve |
| N0920 | adapter `{a}` is already built into the compiler, or declared by another of the package's adapter files (ADR-0062) | driver (rails) |
| N0921 | `{path}` is not a usable adapter file name (`<name>.rail.nolos`, `<name>` matching `[a-z][a-z0-9_]*`), or its import path `rails::<name>` already exists (ADR-0062) | driver (rails) |
| N0922 | cannot read adapter file `{path}` named in `nolos.toml` `[rails] adapters` (ADR-0062) | driver (rails) |
| N0923 | callback settings of adapter `{a}`: a `callback` clause without `async = callback` or without `callback_auth`, `callback_auth` or `callback_header` with no `callback` clause, an unknown or malformed scheme, or `url_token` without `callback_header` (ADR-0068, ADR-0071) | rails loader |
| N0924 | the callback of `{op}`: no `key` or `status`, an unknown field, a field other than `key` read from a header, or a block that disagrees with another operation's (ADR-0068) | rails loader |
| N0925 | `key_format` of adapter `{a}`: not `as_is` or `uuid_v4`, or `uuid_v4` with an operation whose `request` does not send `key` (ADR-0072) | rails loader |

## 4. Rules for adding a code

1. Pick the next free number in the right range.
2. Add a row above and a long-form file `docs/diagnostics/N####.md` (why, bad example,
   fixed example).
3. Add `tests/check/fail/N####_name.nolos` (a file, or a directory for a package). The harness
   checks that the code in the name is reported, and snapshots the rendered diagnostics.
4. Never reuse or renumber a code.
