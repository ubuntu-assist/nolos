//! The signature dialect of `*.sig.nolos` files (`docs/02-grammar.md` §7, ADR-0028).
//!
//! This is a separate entry point: [`crate::parse`] never reaches this code, so a program
//! cannot use bodyless functions, hold names or `sig` blocks. The caller chooses the dialect
//! by file extension. The only file ever parsed this way is the compiler's own prelude.

use nolos_diagnostics::Diagnostic;
use nolos_span::{FileId, Span};
use nolos_syntax::ast::Module;
use nolos_syntax::sig::*;
use nolos_syntax::{Kw, Token, TokenKind, P};

use crate::Parser;

/// The result of [`parse_signatures`].
#[derive(Debug)]
pub struct ParsedSignatures {
    /// What was parsed, up to the first error.
    pub signatures: SigFile,
    /// Syntax errors.
    pub diagnostics: Vec<Diagnostic>,
}

/// Parses a `*.sig.nolos` file: `sig_file = { sig_block | sig_fn } EOF`. There is no error
/// recovery: the file ships with the compiler, and any error in it is an internal one.
pub fn parse_signatures(file: FileId, src: &str, tokens: &[Token]) -> ParsedSignatures {
    let len = u32::try_from(src.len()).unwrap_or(u32::MAX);
    let mut parser = Parser::new(file, src, tokens, Module::new(Span::new(file, 0, len)));
    parser.context = "signature file";
    let mut signatures = SigFile::default();
    parser.sig_file(&mut signatures);
    ParsedSignatures {
        signatures,
        diagnostics: parser.diags,
    }
}

impl Parser<'_> {
    fn sig_file(&mut self, out: &mut SigFile) -> Option<()> {
        while !self.at(TokenKind::Eof) {
            if self.at_contextual("sig") {
                let block = self.sig_block()?;
                out.blocks.push(block);
            } else {
                let f = self.sig_fn(SigReceiver::Consume)?;
                out.fns.push(f);
            }
        }
        Some(())
    }

    fn sig_name(&mut self, what: &str) -> Option<(String, Span)> {
        let name = self.ident(what)?;
        Some((self.m.text(name.symbol).to_owned(), name.span))
    }

    /// `sig_block = "sig" sig_type "{" { sig_field | sig_method } "}"`,
    /// `sig_type = IDENT [ "<" IDENT { "," IDENT } ">" ]`.
    fn sig_block(&mut self) -> Option<SigBlock> {
        self.bump();
        let (name, span) = self.sig_name("a type name")?;
        let mut params = Vec::new();
        if self.eat_p(P::Lt).is_some() {
            loop {
                params.push(self.sig_name("a parameter name")?.0);
                if self.eat_p(P::Comma).is_none() {
                    break;
                }
            }
            self.expect_p(P::Gt)?;
        }
        self.expect_p(P::LBrace)?;
        let (mut fields, mut methods) = (Vec::new(), Vec::new());
        while self.eat_p(P::RBrace).is_none() {
            if self.eat_p(P::At).is_some() {
                let (annotation, _) = self.sig_name("`copy`, `borrow` or `static`")?;
                match annotation.as_str() {
                    "copy" => {
                        let (name, _) = self.sig_name("a field name")?;
                        self.expect_p(P::Colon)?;
                        let ty = self.sig_ty()?;
                        fields.push(SigField { name, ty });
                    }
                    "borrow" => methods.push(self.sig_fn(SigReceiver::Borrow)?),
                    "static" => methods.push(self.sig_fn(SigReceiver::Static)?),
                    _ => {
                        self.error_expected("`@copy`, `@borrow` or `@static`");
                        return None;
                    }
                }
            } else {
                methods.push(self.sig_fn(SigReceiver::Consume)?);
            }
        }
        Some(SigBlock {
            name,
            params,
            fields,
            methods,
            span,
        })
    }

    /// `"fn" IDENT "(" [ sig_params ] ")" [ "->" type ]`.
    fn sig_fn(&mut self, receiver: SigReceiver) -> Option<SigFn> {
        self.expect_kw(Kw::Fn)?;
        let (name, _) = self.sig_name("a function name")?;
        self.expect_p(P::LParen)?;
        let mut params = Vec::new();
        while self.eat_p(P::RParen).is_none() {
            params.push(self.sig_param()?);
            if self.eat_p(P::Comma).is_none() {
                self.expect_p(P::RParen)?;
                break;
            }
        }
        let ret = match self.eat_p(P::Arrow) {
            Some(_) => Some(self.sig_ty()?),
            None => None,
        };
        Some(SigFn {
            receiver,
            name,
            params,
            ret,
        })
    }

    /// `sig_param = [ "named" | "optional" ] IDENT ":" type { "|" type }`.
    fn sig_param(&mut self) -> Option<SigParam> {
        let mode = if self.at_contextual("named") {
            self.bump();
            SigParamMode::Named
        } else if self.at_contextual("optional") {
            self.bump();
            SigParamMode::Optional
        } else {
            SigParamMode::Positional
        };
        let (name, _) = self.sig_name("a parameter name")?;
        self.expect_p(P::Colon)?;
        let mut alternatives = vec![self.sig_ty()?];
        while self.eat_p(P::Pipe).is_some() {
            alternatives.push(self.sig_ty()?);
        }
        Some(SigParam {
            mode,
            name,
            alternatives,
        })
    }

    fn sig_ty_list(&mut self, close: P) -> Option<Vec<SigTy>> {
        let mut tys = Vec::new();
        while self.eat_p(close).is_none() {
            tys.push(self.sig_ty()?);
            if self.eat_p(P::Comma).is_none() {
                self.expect_p(close)?;
                break;
            }
        }
        Some(tys)
    }

    /// `Name [ "<" args ">" ] | "D" "(" IDENT ")" | "[" type "]" | "(" types ")"
    /// | "fn" "(" types ")" "->" type`.
    fn sig_ty(&mut self) -> Option<SigTy> {
        if self.eat_p(P::LBracket).is_some() {
            let inner = self.sig_ty()?;
            self.expect_p(P::RBracket)?;
            return Some(SigTy::List(Box::new(inner)));
        }
        if self.eat_p(P::LParen).is_some() {
            return Some(SigTy::Tuple(self.sig_ty_list(P::RParen)?));
        }
        if self.at_kw(Kw::Fn) {
            self.bump();
            self.expect_p(P::LParen)?;
            let params = self.sig_ty_list(P::RParen)?;
            self.expect_p(P::Arrow)?;
            let ret = self.sig_ty()?;
            return Some(SigTy::Fn(params, Box::new(ret)));
        }
        let (name, _) = self.sig_name("a type")?;
        if name == "D" && self.eat_p(P::LParen).is_some() {
            let (currency, _) = self.sig_name("a currency variable")?;
            self.expect_p(P::RParen)?;
            return Some(SigTy::DefaultScale(currency));
        }
        let args = match self.eat_p(P::Lt) {
            Some(_) => self.sig_ty_list(P::Gt)?,
            None => Vec::new(),
        };
        Some(SigTy::Named { name, args })
    }
}
