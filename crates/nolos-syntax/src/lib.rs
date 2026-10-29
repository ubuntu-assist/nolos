//! Tokens, `TokenKind`, AST definitions and the AST pretty-printer.
//!
//! See `docs/04-compiler-architecture.md` §2.

#![deny(unsafe_code)]

mod token;

pub use token::{newline_ends_statement, Kw, Token, TokenKind, P};
