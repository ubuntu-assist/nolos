//! Types (`docs/02-grammar.md` §3):
//!
//! ```ebnf
//! type     = path [ "<" type_arg { "," type_arg } ">" ]
//!          | "[" type "]"
//!          | "(" ")"                                 (* unit *)
//!          | "(" type ")"                            (* grouping *)
//!          | "(" type "," type { "," type } ")" ;   (* tuple, ADR-0016 *)
//! type_arg = type | INT | CURRENCY ;
//! path     = IDENT { "::" IDENT } ;
//! ```
//!
//! A currency (`XAF`) lexes as an identifier, so it parses as a type path; name resolution
//! tells the two apart.

use nolos_syntax::ast::{Path, TypeArg, TypeExpr, TypeExprKind, TypeId};
use nolos_syntax::{TokenKind, P};

use crate::Parser;

impl Parser<'_> {
    /// `type`. On failure reports N0020 and returns a `TypeExprKind::Error` node.
    pub(crate) fn ty(&mut self) -> TypeId {
        if self.at_p(P::LParen) {
            return self.paren_ty();
        }
        let start = self.current().span.start;
        let kind = self.ty_kind().unwrap_or(TypeExprKind::Error);
        let span = if kind == TypeExprKind::Error && self.prev_end <= start {
            self.here()
        } else {
            self.span_from(start)
        };
        self.m.type_arena.alloc(TypeExpr { kind, span })
    }

    fn ty_kind(&mut self) -> Option<TypeExprKind> {
        match self.kind() {
            TokenKind::Ident => {
                let path = self.path()?;
                let mut args = Vec::new();
                if self.eat_p(P::Lt).is_some() {
                    loop {
                        args.push(self.type_arg()?);
                        if self.eat_p(P::Comma).is_none() {
                            break;
                        }
                    }
                    self.expect_p(P::Gt)?;
                }
                Some(TypeExprKind::Path { path, args })
            }
            TokenKind::Punct(P::LBracket) => {
                self.bump();
                let elem = self.ty();
                self.expect_p(P::RBracket)?;
                Some(TypeExprKind::List(elem))
            }
            _ => {
                self.error_expected("a type");
                None
            }
        }
    }

    /// `( … )` in type position (ADR-0016): `()` is the unit type (an empty tuple), `(T)` is
    /// just `T` (no node of its own), and `(A, B, …)` is a tuple of 2 or more.
    fn paren_ty(&mut self) -> TypeId {
        let start = self.bump().span.start;
        if self.eat_p(P::RParen).is_some() {
            return self.alloc_ty(TypeExprKind::Tuple(Vec::new()), start);
        }
        let first = self.ty();
        if self.eat_p(P::Comma).is_none() {
            if self.expect_p(P::RParen).is_none() {
                return self.alloc_ty(TypeExprKind::Error, start);
            }
            return first;
        }
        let mut elems = vec![first, self.ty()];
        while self.eat_p(P::Comma).is_some() {
            elems.push(self.ty());
        }
        let kind = match self.expect_p(P::RParen) {
            Some(_) => TypeExprKind::Tuple(elems),
            None => TypeExprKind::Error,
        };
        self.alloc_ty(kind, start)
    }

    fn alloc_ty(&mut self, kind: TypeExprKind, start: u32) -> TypeId {
        let span = self.span_from(start);
        self.m.type_arena.alloc(TypeExpr { kind, span })
    }

    /// `type_arg = type | INT | CURRENCY`.
    fn type_arg(&mut self) -> Option<TypeArg> {
        if self.at(TokenKind::Int) {
            let token = self.bump();
            return Some(TypeArg::Lit(self.scalar_from(token)));
        }
        let ty = self.ty();
        (self.m[ty].kind != TypeExprKind::Error).then_some(TypeArg::Type(ty))
    }

    /// `path = IDENT { "::" IDENT }`.
    pub(crate) fn path(&mut self) -> Option<Path> {
        let start = self.current().span.start;
        let mut segments = vec![self.ident("an identifier")?];
        while self.eat_p(P::ColonColon).is_some() {
            segments.push(self.ident("an identifier after `::`")?);
        }
        Some(Path {
            segments,
            span: self.span_from(start),
        })
    }
}
