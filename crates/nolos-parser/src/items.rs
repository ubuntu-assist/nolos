//! Items (`docs/02-grammar.md` §3): `import`, `type`, `rail`, `session`, `flow`, `fn` and
//! `tariff` declarations, with their annotations and doc comments.

use nolos_span::Span;
use nolos_syntax::ast::*;
use nolos_syntax::{Kw, TokenKind, P};

use crate::Parser;

impl Parser<'_> {
    /// `item = { annotation | DOC } ( import | type_decl | rail_decl | session_decl
    /// | flow_decl | fn_decl | tariff_decl )`. All doc lines before the item form its doc
    /// comment (ADR-0015).
    pub(crate) fn item(&mut self) -> ItemId {
        let mut start = self.current().span.start;
        let mut doc: Option<Span> = None;
        let mut annotations = Vec::new();
        let mut ok = true;
        loop {
            if let Some(lines) = self.doc_here() {
                start = start.min(lines.start);
                doc = Some(match doc {
                    Some(d) => Span::new(d.file, d.start, lines.end),
                    None => lines,
                });
            }
            if !self.at_p(P::At) {
                break;
            }
            match self.annotation() {
                Some(a) => annotations.push(a),
                None => {
                    ok = false;
                    break;
                }
            }
        }

        let kind = if ok { self.item_kind() } else { None };
        let kind = kind.unwrap_or_else(|| {
            self.recover_to_item();
            ItemKind::Error
        });
        self.context = "module";
        let span = self.span_from(start);
        self.m.item_arena.alloc(Item {
            kind,
            annotations,
            doc,
            span,
        })
    }

    fn item_kind(&mut self) -> Option<ItemKind> {
        match self.kind() {
            TokenKind::Keyword(Kw::Import) => self.import(),
            TokenKind::Keyword(Kw::Type) => self.type_decl(),
            TokenKind::Keyword(Kw::Rail) => self.rail_decl(),
            TokenKind::Keyword(Kw::Session) => self.session_decl(),
            TokenKind::Keyword(Kw::Flow) => self.callable(true).map(ItemKind::Flow),
            TokenKind::Keyword(Kw::Fn) => self.callable(false).map(ItemKind::Fn),
            TokenKind::Keyword(Kw::Tariff) => self.tariff_decl(),
            _ => {
                self.error_expected(
                    "an item (`flow`, `fn`, `rail`, `session`, `type`, `tariff` or `import`)",
                );
                None
            }
        }
    }

    /// `annotation = "@" IDENT [ "(" anno_args ")" ]`, `anno_args = anno_arg { "," anno_arg }`.
    fn annotation(&mut self) -> Option<Annotation> {
        let start = self.bump().span.start;
        let name = self.ident("an annotation name")?;
        let mut args = Vec::new();
        if self.eat_p(P::LParen).is_some() {
            loop {
                args.push(self.anno_arg()?);
                if self.eat_p(P::Comma).is_none() {
                    break;
                }
            }
            self.expect_p(P::RParen)?;
        }
        Some(Annotation {
            name,
            args,
            span: self.span_from(start),
        })
    }

    /// `anno_arg = IDENT | STRING | INT`.
    fn anno_arg(&mut self) -> Option<AnnoArg> {
        match self.kind() {
            TokenKind::Ident => {
                let token = self.bump();
                Some(AnnoArg::Ident(self.name(token)))
            }
            TokenKind::Int => {
                let token = self.bump();
                Some(AnnoArg::Lit(Lit::Scalar(self.scalar_from(token))))
            }
            TokenKind::StringStart => Some(AnnoArg::Lit(self.string_lit())),
            _ => {
                self.error_expected("an annotation argument (identifier, string or integer)");
                None
            }
        }
    }

    /// `import = "import" path [ "as" IDENT ]`. `as` is contextual, not a keyword.
    fn import(&mut self) -> Option<ItemKind> {
        self.context = "import";
        self.bump();
        let path = self.path()?;
        let alias = if self.at_contextual("as") {
            self.bump();
            Some(self.ident("a name after `as`")?)
        } else {
            None
        };
        Some(ItemKind::Import { path, alias })
    }

    /// `type_decl = "type" IDENT [ generics ] "=" ( record | enum_body )`.
    fn type_decl(&mut self) -> Option<ItemKind> {
        self.context = "type declaration";
        self.bump();
        let name = self.ident("a type name")?;
        let mut generics = Vec::new();
        if self.eat_p(P::Lt).is_some() {
            loop {
                generics.push(self.ident("a generic parameter name")?);
                if self.eat_p(P::Comma).is_none() {
                    break;
                }
            }
            self.expect_p(P::Gt)?;
        }
        self.expect_p(P::Eq)?;
        let body = if self.at_p(P::LBrace) {
            TypeBody::Record(self.record()?)
        } else {
            TypeBody::Enum(self.enum_body()?)
        };
        Some(ItemKind::Type {
            name,
            generics,
            body,
        })
    }

    /// `record = "{" [ field { "," field } [ "," ] ] "}"`.
    fn record(&mut self) -> Option<Vec<Field>> {
        self.expect_p(P::LBrace)?;
        let mut fields = Vec::new();
        while !self.at_p(P::RBrace) {
            fields.push(self.field()?);
            if self.eat_p(P::Comma).is_none() {
                break;
            }
        }
        self.expect_p(P::RBrace)?;
        Some(fields)
    }

    /// `field = { annotation } IDENT ":" type`.
    fn field(&mut self) -> Option<Field> {
        let start = self.current().span.start;
        let mut annotations = Vec::new();
        while self.at_p(P::At) {
            annotations.push(self.annotation()?);
        }
        let name = self.ident("a field name")?;
        self.expect_p(P::Colon)?;
        let ty = self.ty_ok()?;
        Some(Field {
            annotations,
            name,
            ty,
            span: self.span_from(start),
        })
    }

    /// `enum_body = variant { "|" variant }`, `variant = IDENT [ "(" type { "," type } ")" ]`.
    fn enum_body(&mut self) -> Option<Vec<Variant>> {
        let mut variants = Vec::new();
        loop {
            let start = self.current().span.start;
            let name = self.ident("a variant name or `{`")?;
            let mut fields = Vec::new();
            if self.eat_p(P::LParen).is_some() {
                loop {
                    fields.push(self.ty_ok()?);
                    if self.eat_p(P::Comma).is_none() {
                        break;
                    }
                }
                self.expect_p(P::RParen)?;
            }
            variants.push(Variant {
                name,
                fields,
                span: self.span_from(start),
            });
            if self.eat_p(P::Pipe).is_none() {
                return Some(variants);
            }
        }
    }

    /// `rail_decl = "rail" IDENT ":" path "{" [ rail_opt { "," rail_opt } [ "," ] ] "}"`.
    fn rail_decl(&mut self) -> Option<ItemKind> {
        self.context = "rail declaration";
        self.bump();
        let name = self.ident("a rail name")?;
        self.expect_p(P::Colon)?;
        let adapter = self.path()?;
        self.expect_p(P::LBrace)?;
        let mut options = Vec::new();
        while !self.at_p(P::RBrace) {
            options.push(self.rail_opt()?);
            if self.eat_p(P::Comma).is_none() {
                break;
            }
        }
        self.expect_p(P::RBrace)?;
        Some(ItemKind::Rail {
            name,
            adapter,
            options,
        })
    }

    /// `rail_opt = IDENT "=" rail_val`, `rail_val = IDENT { "|" IDENT } | DURATION | INT`.
    fn rail_opt(&mut self) -> Option<RailOpt> {
        let start = self.current().span.start;
        let name = self.ident("a rail option name")?;
        self.expect_p(P::Eq)?;
        let value = match self.kind() {
            TokenKind::Ident => {
                let mut names = vec![self.ident("an identifier")?];
                while self.eat_p(P::Pipe).is_some() {
                    names.push(self.ident("an identifier after `|`")?);
                }
                RailVal::Idents(names)
            }
            TokenKind::Duration | TokenKind::Int => {
                let token = self.bump();
                RailVal::Lit(self.scalar_from(token))
            }
            _ => {
                self.error_expected("a rail option value (identifier, duration or integer)");
                return None;
            }
        };
        Some(RailOpt {
            name,
            value,
            span: self.span_from(start),
        })
    }

    /// `session_decl = "session" IDENT IDENT "(" DURATION "," SIZE ")" "{" { step } "}"`.
    fn session_decl(&mut self) -> Option<ItemKind> {
        self.context = "session declaration";
        self.bump();
        let channel = self.ident("a session channel such as `ussd`")?;
        let name = self.ident("a session name")?;
        self.expect_p(P::LParen)?;
        let budget = self.scalar(TokenKind::Duration, "a duration such as `180s`")?;
        self.expect_p(P::Comma)?;
        let screen = self.scalar(TokenKind::Size, "a screen size such as `182 chars`")?;
        self.expect_p(P::RParen)?;
        self.expect_p(P::LBrace)?;
        let mut steps = Vec::new();
        while self.at_kw(Kw::Step) {
            steps.push(self.step()?);
        }
        self.expect(TokenKind::Punct(P::RBrace), "`step` or `}`")?;
        Some(ItemKind::Session {
            channel,
            name,
            budget,
            screen,
            steps,
        })
    }

    /// `step = "step" IDENT "within" DURATION [ "->" type ] [ block ]`.
    fn step(&mut self) -> Option<Step> {
        let start = self.bump().span.start;
        let name = self.ident("a step name")?;
        self.expect_kw(Kw::Within)?;
        let within = self.scalar(TokenKind::Duration, "a duration such as `20s`")?;
        let ret = match self.eat_p(P::Arrow) {
            Some(_) => Some(self.ty_ok()?),
            None => None,
        };
        let body = if self.at_p(P::LBrace) {
            Some(self.block()?)
        } else {
            None
        };
        Some(Step {
            name,
            within,
            ret,
            body,
            span: self.span_from(start),
        })
    }

    /// `flow_decl = "flow" IDENT "(" [ params ] ")" [ "->" type ] [ "within" DURATION ] block`
    /// and `fn_decl = "fn" IDENT "(" [ params ] ")" [ "->" type ] block`.
    fn callable(&mut self, is_flow: bool) -> Option<Callable> {
        self.context = if is_flow {
            "flow declaration"
        } else {
            "fn declaration"
        };
        self.bump();
        let name = self.ident(if is_flow {
            "a flow name"
        } else {
            "a function name"
        })?;
        self.expect_p(P::LParen)?;
        let params = self.params()?;
        self.expect_p(P::RParen)?;
        let ret = match self.eat_p(P::Arrow) {
            Some(_) => Some(self.ty_ok()?),
            None => None,
        };
        let within = if is_flow && self.at_kw(Kw::Within) {
            self.bump();
            Some(self.scalar(TokenKind::Duration, "a duration such as `4s`")?)
        } else {
            None
        };
        let body = self.block()?;
        Some(Callable {
            name,
            params,
            ret,
            within,
            body,
        })
    }

    /// `params = param { "," param } [ "," ]`, `param = IDENT ":" type`; empty before `)`.
    fn params(&mut self) -> Option<Vec<Param>> {
        let mut params = Vec::new();
        while !self.at_p(P::RParen) {
            let start = self.current().span.start;
            let name = self.ident("a parameter name or `)`")?;
            self.expect_p(P::Colon)?;
            let ty = self.ty_ok()?;
            params.push(Param {
                name,
                ty,
                span: self.span_from(start),
            });
            if self.eat_p(P::Comma).is_none() {
                break;
            }
        }
        Some(params)
    }

    /// `tariff_decl = "tariff" IDENT ":" type "->" type "{" { tariff_row } "}"`.
    fn tariff_decl(&mut self) -> Option<ItemKind> {
        self.context = "tariff declaration";
        self.bump();
        let name = self.ident("a tariff name")?;
        self.expect_p(P::Colon)?;
        let input = self.ty_ok()?;
        self.expect_p(P::Arrow)?;
        let output = self.ty_ok()?;
        self.expect_p(P::LBrace)?;
        let mut rows = Vec::new();
        while self.at(TokenKind::Money) {
            rows.push(self.tariff_row()?);
        }
        self.expect(TokenKind::Punct(P::RBrace), "a money range or `}`")?;
        Some(ItemKind::Tariff {
            name,
            input,
            output,
            rows,
        })
    }

    /// `tariff_row = range "=>" tariff_val`,
    /// `range = MONEY ( "..=" MONEY | ".." [ MONEY ] )`,
    /// `tariff_val = MONEY | PERCENT "round" IDENT`.
    fn tariff_row(&mut self) -> Option<TariffRow> {
        let start = self.current().span.start;
        let lo = self.scalar(TokenKind::Money, "a money amount")?;
        let (inclusive, hi) = if self.eat_p(P::DotDotEq).is_some() {
            (true, Some(self.scalar(TokenKind::Money, "a money amount")?))
        } else if self.eat_p(P::DotDot).is_some() {
            let hi = if self.at(TokenKind::Money) {
                Some(self.scalar(TokenKind::Money, "a money amount")?)
            } else {
                None
            };
            (false, hi)
        } else {
            self.error_expected("`..=` or `..`");
            return None;
        };
        self.expect_p(P::FatArrow)?;
        let value = match self.kind() {
            TokenKind::Money => {
                let token = self.bump();
                TariffVal::Money(self.scalar_from(token))
            }
            TokenKind::Percent => {
                let token = self.bump();
                let pct = self.scalar_from(token);
                if !self.at_contextual("round") {
                    self.error_expected("`round` (rounding is never implicit)");
                    return None;
                }
                self.bump();
                let round = self.ident("a rounding mode (`up`, `down`, `half_even`, `half_up`)")?;
                TariffVal::Percent { pct, round }
            }
            _ => {
                self.error_expected("a money amount or a percentage");
                return None;
            }
        };
        Some(TariffRow {
            lo,
            hi,
            inclusive,
            value,
            span: self.span_from(start),
        })
    }

    /// `block = "{" { stmt } [ expr ] "}"`.
    ///
    /// Statements and expressions are the next M2 step. Until then the contents are skipped
    /// (braces balanced) and the block is returned empty.
    pub(crate) fn block(&mut self) -> Option<BlockId> {
        let start = self.current().span.start;
        if !self.at_p(P::LBrace) {
            self.error_expected("`{`");
            return None;
        }
        if !self.skip_group() {
            self.error_expected("`}`");
            return None;
        }
        let span = self.span_from(start);
        Some(self.m.block_arena.alloc(Block {
            stmts: Vec::new(),
            tail: None,
            span,
        }))
    }

    /// A type that must be well-formed for the enclosing construct to continue.
    pub(crate) fn ty_ok(&mut self) -> Option<TypeId> {
        let ty = self.ty();
        (self.m[ty].kind != TypeExprKind::Error).then_some(ty)
    }

    /// `STRING`: text pieces (escapes decoded) and interpolations. Lexer `Error` tokens inside
    /// the string were already reported and are skipped.
    ///
    /// Expressions are the next M2 step: until then each interpolation is skipped and stands
    /// as a placeholder `Error` expression.
    pub(crate) fn string_lit(&mut self) -> Lit {
        self.bump();
        let mut parts = Vec::new();
        loop {
            match self.kind() {
                TokenKind::StringText => {
                    let token = self.bump();
                    let text = decode_escapes(self.text(token));
                    let text = self.m.symbols.intern(&text);
                    parts.push(StrPart::Text {
                        text,
                        span: token.span,
                    });
                }
                TokenKind::InterpStart => {
                    let start = self.bump().span.start;
                    let mut depth = 0u32;
                    loop {
                        match self.kind() {
                            TokenKind::Eof => break,
                            TokenKind::InterpStart => depth += 1,
                            TokenKind::InterpEnd if depth == 0 => {
                                self.bump();
                                break;
                            }
                            TokenKind::InterpEnd => depth -= 1,
                            _ => {}
                        }
                        self.bump();
                    }
                    let span = self.span_from(start);
                    let expr = self.m.expr_arena.alloc(Expr {
                        kind: ExprKind::Error,
                        span,
                    });
                    parts.push(StrPart::Interp(expr));
                }
                TokenKind::Error => {
                    self.bump();
                }
                TokenKind::StringEnd => {
                    self.bump();
                    return Lit::Str(parts);
                }
                // Unterminated: the lexer reported N0013.
                _ => return Lit::Str(parts),
            }
        }
    }
}

/// Decodes the escapes the lexer accepted (`\n \t \\ \" \{ \}` and `\u{…}`). Anything else
/// is kept as written; the lexer has already rejected it.
fn decode_escapes(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(e @ ('\\' | '"' | '{' | '}')) => out.push(e),
            Some('u') if chars.peek() == Some(&'{') => {
                chars.next();
                let hex: String = chars.by_ref().take_while(|&c| c != '}').collect();
                match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    Some(decoded) => out.push(decoded),
                    None => out.push_str(&format!("\\u{{{hex}}}")),
                }
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::decode_escapes;

    #[test]
    fn escapes_decode() {
        assert_eq!(decode_escapes(r"a\nb\tc"), "a\nb\tc");
        assert_eq!(decode_escapes(r#"\\ \" \{ \}"#), "\\ \" { }");
        assert_eq!(decode_escapes(r"caf\u{E9} \u{1F600}"), "café 😀");
        assert_eq!(decode_escapes("plain"), "plain");
    }
}
