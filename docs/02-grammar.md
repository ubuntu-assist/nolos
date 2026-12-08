# 02 — Lexical Structure and Grammar (v0.1)

Source of truth for syntax. The parser in `crates/nolos-parser` must accept exactly this
language. Changes require an ADR in `13-decisions.md`.

## 1. Source text

- UTF-8. Line endings `\n` or `\r\n`. Tabs count as one column in spans.
- File extension `.nolos`. Rail adapter definitions use `.rail.nolos`.

## 2. Tokens (lexical analysis)

The lexer is a hand-written DFA. It never fails hard: invalid input yields an `Error` token
plus a diagnostic, and lexing continues.

### 2.1 Whitespace and comments

```
WS            = ( " " | "\t" | "\r" | "\n" )+          ; skipped
LINE_COMMENT  = "//" { any - "\n" }                     ; skipped, unless it is a DOC_COMMENT
DOC_COMMENT   = "///" (not "/") { any - "\n" }          ; kept, attached to next item
BLOCK_COMMENT = "/*" { any } "*/"                       ; nestable, skipped
```

Four or more slashes (`////`) start an ordinary line comment, as in Rust. Whitespace and
comments produce no tokens, but the lexer records on each token whether a line break occurred
before it (§2.6).

### 2.2 Keywords (reserved, case-sensitive)

```
flow rail session step screen let type fn import tariff account match if else return for in
defer reconcile escalate within true false
```

`account` became a keyword with ADR-0026, and `screen` with ADR-0052.

**French keywords** (`01` §15, ADR-0056), reserved only in packages with `[package] keywords =
"fr"`. Each is lexed as the canonical token of its English twin:

| English | French | English | French | English | French |
|---|---|---|---|---|---|
| flow | flux | import | importe | for | pour |
| let | soit | tariff | tarif | in | dans |
| fn | fonction | account | compte | defer | differe |
| step | etape | match | selon | reconcile | rapproche |
| screen | ecran | if | si | escalate | escalade |
| within | sous | else | sinon | true | vrai |
| return | renvoie | false | faux | | |

`rail`, `session` and `type` are the same in both languages. Under `"fr"` both tables are
reserved; a module whose keywords come from both languages is N0017 (shared words do not count).
The adapter dialect (§7.2) has no French keywords.

These are **not** keywords; they are ordinary names resolved in the prelude (ADR-0015):
`Committed Aborted Unknown Timeout` (outcome variants and reconcile arms), `Reserved Pending
Posted Voided Captured Split Expired Escalated` (hold typestates), `assert`. `expires`, `every` and `until` are plain
identifiers, used as named arguments.

### 2.3 Identifiers

```
IDENT        = ( letter | "_" ) { letter | digit | "_" }   ; ASCII only in v0.1
CURRENCY     = upper upper upper                            ; contextual, see 2.5
```

### 2.4 Operators and punctuation

```
+  -  *  /  ==  !=  <  >  <=  >=  &&  ||  !  =
->  =>  .  ::  ?  ..  ..=
{  }  (  )  [  ]  <  >  ,  :  ;  |  @
```

Longest match: `..=` before `..` before `.`; `=>` and `==` before `=`; `->` before `-`.
`<` / `>` are lexed once; the parser disambiguates generics vs comparison by context
(generic arguments only appear in type position).

### 2.5 Literals

```
INT        = digit { digit | "_" }
DECIMAL    = INT "." digit { digit | "_" }
PERCENT    = ( INT | DECIMAL ) "%"
DURATION   = INT ( "ms" | "s" | "m" | "h" | "d" )
SIZE       = INT BLANK? "chars"
MONEY      = ( INT | DECIMAL ) BLANK CURRENCY            ; e.g. 5000 XAF, 12.50 USD
BLANK      = ( " " | "\t" )+                              ; never a line break
MSISDN     = "+" digit{8,15}
STRING     = '"' { char | escape | "{" interp "}" } '"' ; char: any except " \ { }
escape     = "\\" ( "n" | "t" | "\\" | '"' | "{" | "}" | "u{" hex{1,6} "}" )
interp     = { token }                ; ordinary tokens, braces balanced (ADR-0014)
```

Rules:
- Units are whole words: `ms s m h d`, `chars` and currency codes must not be followed by
  `[A-Za-z0-9_]`. Otherwise the number is a plain `INT`/`DECIMAL` followed by an identifier
  (`30sec`, `182 charset`, `5000 XAFX`), and the parser reports it.
- A number followed by `BLANK` and a word of exactly three ASCII uppercase letters is a money
  literal candidate; the currency table decides. A known code gives `Money`; an unknown one
  gives an `Error` token spanning the literal plus N0012 (`10 ABC`). Lowercase codes are not
  candidates.
- Fractional digits beyond the currency's scale → N0011 and an `Error` token. Digits are
  counted as written (`12.500 USD` is rejected); `_` separators do not count.
- `DURATION` and `SIZE` take integers only: `1.5s` is `1.5` followed by `s`.
- `+` followed by 8–15 digits is an `MSISDN` when the previous token cannot end an
  expression (an identifier, a literal, `)`, `]`, `}` or a postfix `?`), or when a line
  break precedes it and the innermost open delimiter is a block `{` or there is none
  (ADR-0018–ADR-0020). A string interpolation counts like `(`. This rule must treat
  newlines exactly as §3.2 does; a property test checks that they agree:
  `pay(+237676000000)`, a line starting `+237676000000`, and the same line inside `f({ … })`
  are MSISDNs; inside an interpolation such a line is an addition; `x+12345678`,
  `r? +12345678`, `{ a } +12345678`, and `(fee` followed by a line starting `+12345678)`, are
  additions.
- A money literal never becomes a float at any stage: tokens carry no value, only a span.

See ADR-0013.

Strings (ADR-0014):
- The lexer emits `StringStart`, then `StringText` for runs of text (raw source, escapes
  undecoded), and for each interpolation `InterpStart`, the ordinary tokens inside, and the
  `InterpEnd` that balances it; nested braces and nested strings are allowed. Then `StringEnd`.
- Strings may span lines. An unclosed string → N0013 at its opening `"`.
- A `}` in string text that closes no interpolation → `Error` token + N0016; write `\}`.
- `\u{…}` must have 1 to 6 hex digits and name a Unicode scalar value (no surrogates, at most
  U+10FFFF). Any other escape, or an invalid `\u`, → `Error` token + N0015. An invalid `\u`
  escape extends through its `}` (or stops before `"`, `\`, `{` or a line break), so it never
  starts an interpolation.

### 2.6 Token type (Rust)

```rust
pub struct Token { pub kind: TokenKind, pub span: Span, pub preceded_by_newline: bool }
pub enum TokenKind {
    Ident, Keyword(Kw), Int, Decimal, Percent, Duration, Size, Money, Msisdn,
    StringStart, StringText, InterpStart, InterpEnd, StringEnd,
    Punct(P), DocComment, Eof, Error,
}
```

`preceded_by_newline` is true when at least one `\n` occurs in the whitespace and comments
between the previous token and this one, including inside block comments. It is false for the
first token in a file. The parser uses it for §3.2 (ADR-0011).

## 3. Grammar (syntax analysis) — EBNF

Notation: `{ x }` = zero or more, `[ x ]` = optional, `|` = choice. Terminals in quotes.

```ebnf
module        = { item } EOF ;
item          = { annotation | DOC } ( import | type_decl | rail_decl | session_decl
                                     | flow_decl | fn_decl | tariff_decl | account_decl ) ;
                ; all DOC lines before an item, in any order among the annotations,
                ; form its one doc comment (ADR-0015)

annotation    = "@" IDENT [ "(" anno_args ")" ] ;
anno_args     = anno_arg { "," anno_arg } ;
anno_arg      = IDENT | STRING | INT ;

import        = "import" path [ "as" IDENT ] ;     ; a module or an item of one (`01` §1, ADR-0026)
path          = IDENT { "::" IDENT } ;

type_decl     = "type" IDENT [ generics ] "=" ( record | enum_body ) ;
record        = "{" [ field { "," field } [ "," ] ] "}" ;
field         = { annotation } IDENT ":" type ;
enum_body     = variant { "|" variant } ;
variant       = IDENT [ "(" type { "," type } ")" ] ;
generics      = "<" IDENT { "," IDENT } ">" ;

rail_decl     = "rail" IDENT ":" path "{" [ rail_opt { "," rail_opt } [ "," ] ] "}" ;
rail_opt      = IDENT "=" rail_val ;
rail_val      = IDENT { "|" IDENT } | DURATION | INT ;

session_decl  = "session" IDENT IDENT "(" DURATION "," SIZE ")" "{" { step } "}" ;
step          = "step" IDENT "within" DURATION [ "screen" STRING ] [ "->" type ] [ block ] ;
                ; the screen text a step shows (ADR-0052)

flow_decl     = "flow" IDENT "(" [ params ] ")" [ "->" type ] [ "within" DURATION ] block ;
fn_decl       = "fn"   IDENT "(" [ params ] ")" [ "->" type ] block ;
                ; no hold-name parameters: ADR-0022 added them, ADR-0023 withdrew them
params        = param { "," param } [ "," ] ;
param         = IDENT ":" type ;

tariff_decl   = "tariff" IDENT ":" type "->" type "{" { tariff_row } "}" ;
tariff_row    = range "=>" tariff_val ;
range         = MONEY ( "..=" MONEY | ".." [ MONEY ] ) ;
tariff_val    = MONEY | PERCENT "round" IDENT ;

account_decl  = "account" IDENT ":" type ;           ; a house account (ADR-0026)

type          = path [ "<" type_arg { "," type_arg } ">" ]
              | "[" type "]"
              | "(" ")"                                   ; unit type
              | "(" type ")"                              ; grouping: same as the inner type
              | "(" type "," type { "," type } ")" ;     ; tuple: 2 or more (ADR-0016)
type_arg      = type | INT | CURRENCY ;

block         = "{" { stmt } [ expr ] "}" ;
stmt          = let_stmt | for_stmt | return_stmt | expr_stmt ;
let_stmt      = "let" pattern [ ":" type ] "=" expr [ ";" ] ;
return_stmt   = "return" [ expr ] [ ";" ] ;
for_stmt      = "for" pattern "in" expr block ;
expr_stmt     = expr [ ";" ] ;

pattern       = IDENT | "_"
              | "(" ")"                                   ; unit pattern
              | "(" pattern ")"                           ; grouping: same as the inner pattern
              | "(" pattern "," pattern { "," pattern } ")"   ; tuple: 2 or more (ADR-0017)
              | path [ "(" pattern { "," pattern } ")" ] ;    ; variant payload, 1 or more
                ; a bare IDENT starting with an uppercase letter is a variant pattern
                ; (it must resolve to a variant, else N0001); lowercase or `_` binds
                ; (ADR-0015, rule 3a)

expr          = or_expr ;
or_expr       = and_expr { "||" and_expr } ;
and_expr      = cmp_expr { "&&" cmp_expr } ;
cmp_expr      = add_expr [ ( "==" | "!=" | "<" | ">" | "<=" | ">=" ) add_expr ] ;
add_expr      = mul_expr { ( "+" | "-" ) mul_expr } ;
mul_expr      = unary { ( "*" | "/" ) unary } ;
unary         = [ "!" | "-" ] postfix ;
postfix       = primary { call_suffix | "." IDENT | "?" } ;
call_suffix   = "(" [ arg { "," arg } [ "," ] ] ")" ;
arg           = named_arg | expr ;
named_arg     = IDENT "=" expr ;                        ; e.g. round = up, expires = 120s
primary       = literal | path | "[" [ expr { "," expr } ] "]"
              | "(" ")"                                   ; unit value
              | "(" expr ")"                              ; grouping: same as the inner expr
              | "(" expr "," expr { "," expr } ")"        ; tuple: 2 or more (ADR-0016)
              | block | if_expr | match_expr | lambda | "escalate" "(" expr [ "," expr ] ")"
              | defer_expr ;
defer_expr    = "defer" "reconcile" "(" expr { "," named_arg } ")" "{" { arm } "}" ;
                ; type (); may be a match-arm body or a statement (ADR-0015)
lambda        = IDENT "->" expr ;
if_expr       = "if" expr block [ "else" ( if_expr | block ) ] ;
match_expr    = "match" expr "{" { arm } "}" ;
arm           = pattern "=>" ( expr | block ) [ "," ] ;
literal       = INT | DECIMAL | PERCENT | DURATION | MONEY | MSISDN | STRING
              | "true" | "false" ;
```

### 3.1 Operator precedence (high → low)

| Level | Operators | Assoc |
|---|---|---|
| 1 | `.` call `?` | left |
| 2 | unary `!` `-` | right |
| 3 | `*` `/` | left |
| 4 | `+` `-` | left |
| 5 | `==` `!=` `<` `>` `<=` `>=` | none (chaining is N0021) |
| 6 | `&&` | left |
| 7 | `\|\|` | left |

### 3.2 Statement separators

Newlines terminate statements when the expression is complete; `;` is optional. A token with
`preceded_by_newline` (§2.6) ends the current statement unless the previous token is a binary
operator, `(`, `[`, `{`, `,`, `=`, `=>` or `->`, or the token itself is `else`, `.`, `)`, `]`
or `}`. So `}` followed on the next line by `else {` continues the `if`, and a method chain may
put each `.call()` on its own line.

## 4. Error recovery

- Synchronisation tokens: `}`, and keywords that start an item or statement
  (`flow fn rail session type tariff account import let match defer for return`).
- On error, produce an `Error` node with the consumed span, emit a diagnostic, resync.
- The parser must always return a `Module` (possibly with error nodes) so the LSP works on
  broken code.
- Recovery points as implemented:
  - In an item, recovery skips to the next item keyword or `@`, skipping `{ … }` whole.
  - In a block or arm list, recovery stops at a line break, `;`, `}`, a statement keyword, or
    an item keyword. The sync token is not consumed.
  - An item keyword or `@` inside a body means its `}` is missing. The error is reported and
    the block (or arm list) is kept with the statements parsed so far.
  - A failed expression is never extended by postfix operators.
  - A token the lexer already rejected is not reported again, and at most one diagnostic is
    reported per token.
- Tests: `tests/parser/err/` (37 broken inputs, each must report a diagnostic and still yield
  a module), and the `parser` fuzz target, which checks that every node span lies in the
  source.

## 5. AST (shape)

Arena-allocated, ID-indexed (`crates/nolos-syntax/src/ast.rs`). A `Module` owns one arena per
node kind; nodes refer to each other by typed IDs (`ItemId`, `ExprId`, `StmtId`, `PatId`,
`TypeId`, `BlockId`). Every node has a `Span`. Key nodes:

```
Module { items }
Item::{Import, Type, Rail, Session, Flow, Fn, Tariff, Account, Error}
Flow { name, params, ret, within, body }
Fn   { name, params, ret, body }
Stmt::{Let, For, Return, Expr, Error}
Expr::{Lit, Path, Call, Method, Field, Binary, Unary, Try, Tuple, List, Block, If, Match,
       Lambda, Escalate, Defer, Error}
Pattern::{Bind, Wild, Tuple, Variant, Error}
TypeExpr::{Path{args}, List, Tuple, Error}
```

- Every node family has an `Error` variant, so the parser can always return a full `Module`.
- `Item::doc` spans all the item's `///` lines (ADR-0015).
- Names and literal text are interned symbols. Literals keep their exact source text
  (`5000 XAF`) and are never converted to numbers in the AST.
- A string literal is `Lit::Str(parts)`: decoded text pieces and interpolated `ExprId`s, in
  order.
- `x.f(args)` is `Method`; `x.f` alone is `Field`; `f(args)` is `Call`.
- `escalate(value)` or `escalate(hold, evidence)`: the optional second argument is the
  `Receipt`, `Abort` or `Probe` of the same hold, stored in the escalation record (ADR-0021).
- `()` is `Tuple([])`, the unit type, value or pattern. A tuple has 2 or more elements. `(x)`
  is grouping and produces no node of its own: it is the inner type, expression or pattern
  (ADR-0016, ADR-0017). A variant's parenthesised payload (`Committed(r)`) is not a tuple.
- Snapshot form: `nolos_syntax::print` renders an indented S-expression, with literals as
  `kind:text` (`money:"5000 XAF"`); `print_with_spans` adds `@start..end` to every node.

## 6. Conformance tests

- `tests/lexer/*.nolos` → token-stream snapshot.
- `tests/parser/ok/*.nolos` → AST snapshot (pretty-printed S-expression form).
- `tests/parser/err/*.nolos` → diagnostics snapshot; parser must not panic.
- Round-trip: `format(parse(src))` parses to the same AST (once the formatter exists).

## 7. Restricted dialects

### 7.1 The signature dialect (`*.sig.nolos`)

The compiler's prelude is written in a separate dialect (ADR-0028). The extension selects it.
`nolos_parser::parse` never accepts it: `sig` blocks, bodyless `fn`s and `named` parameters are
N0020 in a program, and a hold name in a program's type is N0001. A `.sig.nolos` file in a
package is N0910.

```ebnf
sig_file   = { sig_block | sig_fn } EOF ;
sig_block  = "sig" sig_type "{" { sig_field | sig_method } "}" ;
sig_type   = IDENT [ "<" IDENT { "," IDENT } ">" ] ;
sig_field  = "@copy" IDENT ":" sig_ty ;
sig_method = [ "@borrow" | "@static" ] sig_fn ;
sig_fn     = "fn" IDENT "(" [ sig_params ] ")" [ "->" sig_ty ] ;
sig_params = sig_param { "," sig_param } [ "," ] ;
sig_param  = [ "named" | "optional" ] IDENT ":" sig_ty { "|" sig_ty } ;
sig_ty     = IDENT [ "<" sig_ty { "," sig_ty } ">" ]
           | "D" "(" IDENT ")"
           | "[" sig_ty "]"
           | "(" [ sig_ty { "," sig_ty } ] ")"
           | "fn" "(" [ sig_ty { "," sig_ty } ] ")" "->" sig_ty ;
```

- `sig`, `named` and `optional` are contextual words, not keywords.
- A single uppercase letter is a variable; its position says whether it is a currency, a scale
  or a type. `D(C)` is the default scale of `C`.
- A single lowercase letter is a hold name. One bound by the block header is the receiver's; one
  that appears only in a result is a fresh rigid name per call. `p` is the packed name: in a list
  element it makes the element `∃ι.τ`.
- A method consumes its receiver unless marked `@borrow`. `@static` has no receiver.
- `|` makes a union, accepted only in parameters. The argument's own type chooses, so an
  argument of unknown type is N0315.
- `Copy` (any Copy value) and `Rounding` (a rounding mode) are accepted only as a whole parameter
  type. `List<T>` in a block header stands for `[T]`.

### 7.2 The adapter dialect (`*.rail.nolos`, ADR-0037)

A rail adapter file describes one adapter: its protocol and, for each operation, what to send
and how to read the answer (`08` §1). It has its own lexer: strings have `{name}` placeholders,
not interpolation, and `//` starts a comment. A string's only escapes are `\"`, `\\`, `\n` and
`\t`; any other escape, and a line break inside a string, is N0913.

```ebnf
rail_file  = "adapter" IDENT "{" { setting | op } "}" EOF ;
setting    = IDENT "=" setting_v ;
setting_v  = IDENT { "|" IDENT } | DURATION | INT | STRING | "true" | "false"
           | "undecided" "(" ( DURATION | INT | "true" | "false" ) ")"
           | IDENT "(" [ IDENT "=" STRING { "," IDENT "=" STRING } [ "," ] ] ")" ;
op         = "op" IDENT "(" param { "," param } ")" "->" "Outcome" "<" IDENT ">" { clause } ;
param      = IDENT ":" IDENT [ "<" IDENT { "," IDENT } ">" ] ;
clause     = "custody" "=" ( "outbound" | "internal" )
           | ( "http" | "status" | "lookup" ) METHOD STRING
           | "request" object
           | "response" "{" [ mapping { "," mapping } [ "," ] ] "}"
           | "map_state" "{" [ state { "," state } [ "," ] ] "}"
           | "callback" "{" [ cb_field { "," cb_field } [ "," ] ] "}" ;
cb_field   = IDENT "=" ( PATH | "header" "(" STRING ")" ) ;
object     = "{" [ member { "," member } [ "," ] ] "}" ;
member     = ( IDENT | STRING ) ":" value ;
value      = object | "[" [ value { "," value } [ "," ] ] "]"
           | STRING | INT | "true" | "false" | "null" | ref ;
ref        = IDENT { "." IDENT } ;
mapping    = IDENT "=" PATH ;
state      = ( STRING | "_" ) "=>" ( "Committed" | "Aborted" | "Unknown" ) ;
METHOD     = "GET" | "POST" | "PUT" | "PATCH" ;
PATH       = "$" { "." IDENT } ;
DURATION   = DIGIT { DIGIT | "_" } ( "ms" | "s" | "m" | "h" | "d" ) ;
```

- **Settings:** `idempotency` (`replay` or `reject`), `async` (`callback`, `poll`, or both with
  `|`), `timeout`, `max_status_polls`, `aborts_final` (`true` by default),
  `abort_final_after`, `not_found_final_after`, `idempotency_retention`, `key_header`,
  `key_format` (`as_is` or `uuid_v4`, N0925), `callback_auth`, `callback_header`,
  `deposit_evidence` (`deposit` or `lookup`, only with a `custody = internal` operation;
  ADR-0073). Any other
  name, or one given twice, is N0913. `timeout`, `aborts_final`, `abort_final_after`,
  `not_found_final_after` and `idempotency_retention` may be written `undecided(<value>)`: a
  provisional value, used as written, that a production `connect()` refuses; any other setting
  written so is N0913 (ADR-0072). `idempotency` and `async` are required (N0913).
  `aborts_final = false` needs `abort_final_after` (N0904); `not_found_final_after` and
  `idempotency_retention` are required (N0906).
- **Parameters:** `Hold<C, h>`, `Collection<R, C, h>`, `Msisdn`, `IdemKey`, `String`, `Int`,
  `Bool`, `Reason`. Every operation takes a hold or collection first, and exactly one `IdemKey`
  (N0913). The result is `Outcome<h>`, naming the hold's `h`; anything else is a plain `Outcome`
  (N0902).
- **`custody`** is required on an operation that takes a hold: `outbound` for a `Hold`,
  `internal` for a `Collection` (N0903).
- **`lookup`** is required, and its path must contain `{key}` (N0905). It is asked with nothing
  but the key, so `{key}` is its only placeholder; `http` has only `{key}` too, and `status`
  may also use a capture of `response`. Any other placeholder is N0913.
- **`request`** may only reference a parameter and its `@copy` fields (`hold.amount`,
  `hold.amount.currency`) or a constant (N0914). An amount is sent as a decimal string in major
  units.
- **`response`** maps `status` and `reference`, both required (N0912), and optionally `amount`,
  `reason` and `key`, the rail's echo of the idempotency key (ADR-0038); any other name is a
  capture. A path is dotted only: no filters, indexes or expressions (N0913).
- **`map_state`** maps rail states to outcomes. The wildcard `_` may only map to `Unknown`
  (N0911). An answer that is missing a field, has an unmapped state or an amount that does not
  parse is `Unknown`, never `Aborted` (ADR-0037).
- **Callbacks** (ADR-0068). `callback_auth` is `hmac_sha256(header = "…", timestamp = "…")`,
  `jws(header = "…")`, `mtls(header = "…")`, `url_token` (ADR-0071), `none` or `undecided`;
  `callback_header` is a header name or `undecided`. `url_token` needs `callback_header`
  (N0923). A `callback` clause needs `async = callback` and `callback_auth`,
  and either setting needs a `callback` clause; an unknown scheme or a wrong argument is N0923.
  A `callback` block has `key` and `status`, and may have `reference`, `amount` and `reason`;
  only `key` may be `header("…")`. A missing or unknown field, blocks whose `key` differs, and
  two different blocks of the same custody are N0924.
- An operation may not be named `expect`, `status` or `collection`, which every binding already
  has. Any other error in the file is N0913.

