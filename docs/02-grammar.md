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
LINE_COMMENT  = "//" (not "/") { any - "\n" }          ; skipped
DOC_COMMENT   = "///" { any - "\n" }                    ; kept, attached to next item
BLOCK_COMMENT = "/*" { any } "*/"                       ; nestable, skipped
```

### 2.2 Keywords (reserved, case-sensitive)

```
flow rail session step let type fn import tariff match if else return for in
defer reconcile escalate within until every expires true false
Committed Aborted Unknown Timeout
```

`Reserved Posted Voided Expired Escalated` are **not** keywords; they are built-in typestate
names resolved in the prelude.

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
SIZE       = INT WS? "chars"
MONEY      = ( INT | DECIMAL ) WS+ CURRENCY              ; e.g. 5000 XAF, 12.50 USD
MSISDN     = "+" digit{8,15}
STRING     = '"' { char | escape | "{" expr_src "}" } '"' ; interpolation re-lexed by parser
escape     = "\\" ( "n" | "t" | "\\" | '"' | "{" | "}" )
```

Rules:
- `MONEY` is recognised when a numeric literal is followed by whitespace and three ASCII
  uppercase letters forming a currency in the ISO 4217 table. Unknown code → N0012.
- Fractional digits beyond the currency's scale → N0011 (reported by the lexer).
- A money literal never becomes a float at any stage.

### 2.6 Token type (Rust)

```rust
pub struct Token { pub kind: TokenKind, pub span: Span }
pub enum TokenKind {
    Ident, Keyword(Kw), Int, Decimal, Percent, Duration, Size, Money, Msisdn,
    StringStart, StringText, InterpStart, InterpEnd, StringEnd,
    Punct(P), DocComment, Eof, Error,
}
```

## 3. Grammar (syntax analysis) — EBNF

Notation: `{ x }` = zero or more, `[ x ]` = optional, `|` = choice. Terminals in quotes.

```ebnf
module        = { item } EOF ;
item          = { annotation } [ DOC ] ( import | type_decl | rail_decl | session_decl
                                          | flow_decl | fn_decl | tariff_decl ) ;

annotation    = "@" IDENT [ "(" anno_args ")" ] ;
anno_args     = anno_arg { "," anno_arg } ;
anno_arg      = IDENT | STRING | INT ;

import        = "import" path [ "as" IDENT ] ;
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
step          = "step" IDENT "within" DURATION [ "->" type ] [ block ] ;

flow_decl     = "flow" IDENT "(" [ params ] ")" [ "->" type ] [ "within" DURATION ] block ;
fn_decl       = "fn"   IDENT "(" [ params ] ")" [ "->" type ] block ;
params        = param { "," param } [ "," ] ;
param         = IDENT ":" type ;

tariff_decl   = "tariff" IDENT ":" type "->" type "{" { tariff_row } "}" ;
tariff_row    = range "=>" tariff_val ;
range         = MONEY ( "..=" MONEY | ".." [ MONEY ] ) ;
tariff_val    = MONEY | PERCENT "round" IDENT ;

type          = path [ "<" type_arg { "," type_arg } ">" ]
              | "[" type "]"
              | "(" type { "," type } ")" ;
type_arg      = type | INT | CURRENCY ;

block         = "{" { stmt } [ expr ] "}" ;
stmt          = let_stmt | defer_stmt | for_stmt | return_stmt | expr_stmt ;
let_stmt      = "let" pattern [ ":" type ] "=" expr [ ";" ] ;
return_stmt   = "return" [ expr ] [ ";" ] ;
for_stmt      = "for" pattern "in" expr block ;
defer_stmt    = "defer" "reconcile" "(" expr { "," named_arg } ")" "{" { arm } "}" ;
expr_stmt     = expr [ ";" ] ;

pattern       = IDENT | "_" | "(" pattern { "," pattern } ")"
              | path [ "(" pattern { "," pattern } ")" ] ;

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
named_arg     = IDENT "=" ( expr | IDENT IDENT ) ;      ; e.g. round = up
primary       = literal | path | "(" expr { "," expr } ")" | "[" [ expr { "," expr } ] "]"
              | block | if_expr | match_expr | lambda | "escalate" "(" expr ")" ;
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

Newlines terminate statements when the expression is complete; `;` is optional. The parser
treats a newline as a terminator unless the previous token is a binary operator, `(`, `[`,
`{`, `,`, `=`, `=>` or `->`.

## 4. Error recovery

- Synchronisation tokens: `}`, and keywords that start an item or statement
  (`flow fn rail session type tariff import let match defer for return`).
- On error, produce an `Error` node with the consumed span, emit a diagnostic, resync.
- The parser must always return a `Module` (possibly with error nodes) so the LSP works on
  broken code.

## 5. AST (shape)

Arena-allocated, ID-indexed. Every node has a `Span`. Key nodes:

```
Module { items }
Item::{Import, Type, Rail, Session, Flow, Fn, Tariff}
Flow { name, params, ret, within, body }
Stmt::{Let, Defer, For, Return, Expr}
Expr::{Lit, Path, Call, Method, Field, Binary, Unary, Try, Tuple, List, Block, If, Match,
       Lambda, Escalate, Error}
Pattern::{Bind, Wild, Tuple, Variant}
TypeExpr::{Path{args}, List, Tuple}
```

## 6. Conformance tests

- `tests/lexer/*.nolos` → token-stream snapshot.
- `tests/parser/ok/*.nolos` → AST snapshot (pretty-printed S-expression form).
- `tests/parser/err/*.nolos` → diagnostics snapshot; parser must not panic.
- Round-trip: `format(parse(src))` parses to the same AST (once the formatter exists).
