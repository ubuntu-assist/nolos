//! The signature dialect of `*.sig.nolos` files (`docs/02-grammar.md` §7, ADR-0028).
//!
//! Signatures are not programs: they have no bodies, and they may name hold names, which
//! programs never do (ADR-0023). So they have their own small AST, produced only by
//! `nolos_parser::parse_signatures`.

use std::fmt;

use nolos_span::Span;

/// A parsed signature file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SigFile {
    /// `sig Type { … }` blocks.
    pub blocks: Vec<SigBlock>,
    /// Free functions.
    pub fns: Vec<SigFn>,
}

/// `sig Name<A, b> { fields and methods }`: the members of a compiler-known type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SigBlock {
    /// The type.
    pub name: String,
    /// Names for its type-level arguments, used by the members.
    pub params: Vec<String>,
    /// `@copy name: Type` fields.
    pub fields: Vec<SigField>,
    /// Methods.
    pub methods: Vec<SigFn>,
    /// The header.
    pub span: Span,
}

/// `@copy name: Type`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SigField {
    /// Field name.
    pub name: String,
    /// Field type.
    pub ty: SigTy,
}

/// What a method does with its receiver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SigReceiver {
    /// The default: the receiver is moved (`01` §2).
    Consume,
    /// `@borrow`: the receiver stays usable.
    Borrow,
    /// `@static`: no receiver, called as `Type::name(…)`.
    Static,
}

impl fmt::Display for SigReceiver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SigReceiver::Consume => "consume",
            SigReceiver::Borrow => "borrow",
            SigReceiver::Static => "static",
        })
    }
}

/// A method or free function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SigFn {
    /// Its receiver mode; [`SigReceiver::Consume`] for a free function.
    pub receiver: SigReceiver,
    /// Its name.
    pub name: String,
    /// Parameters.
    pub params: Vec<SigParam>,
    /// Result type; `()` when absent.
    pub ret: Option<SigTy>,
}

/// How a parameter is passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SigParamMode {
    /// Positional.
    Positional,
    /// `named`: `name = value`, required.
    Named,
    /// `optional`: `name = value`, may be left out.
    Optional,
}

/// `[named | optional] name: A | B`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SigParam {
    /// How it is passed.
    pub mode: SigParamMode,
    /// Its name.
    pub name: String,
    /// The accepted types; more than one is a union.
    pub alternatives: Vec<SigTy>,
}

/// A type in a signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SigTy {
    /// `Name` or `Name<args>`; also variables such as `C`, `S`, `T` and `h`.
    Named {
        /// The name.
        name: String,
        /// Its arguments.
        args: Vec<SigTy>,
    },
    /// `D(C)`: the default scale of currency `C`.
    DefaultScale(String),
    /// `[T]`.
    List(Box<SigTy>),
    /// `(A, B)`, or `()` when empty.
    Tuple(Vec<SigTy>),
    /// `fn(A) -> B`.
    Fn(Vec<SigTy>, Box<SigTy>),
}

fn comma_list(f: &mut fmt::Formatter<'_>, tys: &[SigTy]) -> fmt::Result {
    for (i, t) in tys.iter().enumerate() {
        if i > 0 {
            f.write_str(", ")?;
        }
        write!(f, "{t}")?;
    }
    Ok(())
}

impl fmt::Display for SigTy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SigTy::Named { name, args } if args.is_empty() => f.write_str(name),
            SigTy::Named { name, args } => {
                write!(f, "{name}<")?;
                comma_list(f, args)?;
                f.write_str(">")
            }
            SigTy::DefaultScale(c) => write!(f, "D({c})"),
            SigTy::List(t) => write!(f, "[{t}]"),
            SigTy::Tuple(ts) => {
                f.write_str("(")?;
                comma_list(f, ts)?;
                f.write_str(")")
            }
            SigTy::Fn(params, ret) => {
                f.write_str("fn(")?;
                comma_list(f, params)?;
                write!(f, ") -> {ret}")
            }
        }
    }
}
