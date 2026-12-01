//! The loaded prelude: a validated table of member signatures (ADR-0028).
//!
//! [`Signatures::load`] turns the dialect's AST into templates ([`Tpl`]), rejecting any name
//! the compiler does not know, so a broken prelude fails at load and never in a user's
//! program. `members.rs` instantiates the templates at each use.

use std::collections::BTreeMap;
use std::fmt::Write;

use nolos_syntax::sig::{SigFile, SigFn, SigParam, SigParamMode, SigReceiver, SigTy};
use nolos_types::{Handle, Ty};

/// A scale in a template.
#[derive(Clone, Debug)]
pub(crate) enum ScaleTpl {
    /// `S`.
    Var(String),
    /// `D(C)`.
    Default(String),
}

/// A type in a signature; variables are filled in at each use.
#[derive(Clone, Debug)]
pub(crate) enum Tpl {
    /// A type with no variables.
    Plain(Ty),
    /// `T`.
    Var(String),
    Amount(String, ScaleTpl),
    Money(String, ScaleTpl),
    Hold(String, String),
    Remainder(String),
    Account(String),
    Quote(String, String),
    Receipt(String),
    Abort(String),
    HoldProbe(String),
    Probe(Box<Tpl>),
    HoldOutcome(String),
    Outcome(Box<Tpl>),
    Result(Box<Tpl>, Box<Tpl>),
    Option(Box<Tpl>),
    List(Box<Tpl>),
    Tuple(Vec<Tpl>),
    Fn(Vec<Tpl>, Box<Tpl>),
}

impl Tpl {
    /// Whether a value of type `t` has this template's head (for unions).
    pub(crate) fn same_head(&self, t: &Ty) -> bool {
        match (self, t) {
            (Tpl::Money(..), Ty::Money(..))
            | (Tpl::Remainder(_), Ty::Remainder(_))
            | (Tpl::Abort(_), Ty::Abort(_)) => true,
            (Tpl::Plain(p), t) => p == t,
            _ => false,
        }
    }

    /// The name of this head in a diagnostic.
    pub(crate) fn head(&self) -> &'static str {
        match self {
            Tpl::Money(..) => "Money",
            Tpl::Remainder(_) => "Remainder",
            Tpl::Abort(_) => "Abort",
            Tpl::Plain(Ty::Reason) => "Reason",
            _ => "a value",
        }
    }
}

/// What a parameter accepts.
#[derive(Clone, Debug)]
pub(crate) enum Accepts {
    /// One type.
    One(Tpl),
    /// A union; the argument chooses by its head.
    Union(Vec<Tpl>),
    /// `Copy`: any Copy value.
    CopyValue,
    /// `Rounding`: a rounding mode.
    Rounding,
}

/// A parameter.
#[derive(Clone, Debug)]
pub(crate) struct Param {
    pub(crate) mode: SigParamMode,
    pub(crate) name: String,
    pub(crate) accepts: Accepts,
}

/// A method or free function.
#[derive(Clone, Debug)]
pub(crate) struct Method {
    pub(crate) receiver: SigReceiver,
    pub(crate) params: Vec<Param>,
    pub(crate) ret: Option<Tpl>,
    text: String,
}

/// The members of one type.
#[derive(Clone, Debug)]
pub(crate) struct Block {
    name: String,
    pub(crate) params: Vec<String>,
    pub(crate) fields: BTreeMap<String, (Tpl, String)>,
    pub(crate) methods: BTreeMap<String, Method>,
}

/// The standard signatures of `01` §3.6.
#[derive(Clone, Debug, Default)]
pub struct Signatures {
    pub(crate) blocks: BTreeMap<(String, usize), Block>,
    pub(crate) fns: BTreeMap<String, Method>,
}

/// The types a `sig` block may describe, with their numbers of header names. `List` stands
/// for `[T]`. A block for anything else is an error: types are the compiler's (ADR-0028).
const BLOCK_TYPES: &[(&str, usize)] = &[
    ("Wallet", 0),
    ("Account", 1),
    ("Customer", 0),
    ("Merchant", 0),
    ("Agent", 0),
    ("Sender", 0),
    ("Hold", 2),
    ("Collection", 3),
    ("Amount", 2),
    ("Money", 2),
    ("Remainder", 1),
    ("Quote", 2),
    ("IdemKey", 0),
    ("Receipt", 1),
    ("Abort", 1),
    ("Probe", 1),
    ("HoldProbe", 1),
    ("Insufficient", 0),
    ("List", 1),
];

/// The free functions the checker calls by name.
const REQUIRED_FNS: &[&str] = &["convert", "sum", "sms", "assert"];

fn is_upper_var(name: &str) -> bool {
    name.len() == 1 && name.bytes().all(|b| b.is_ascii_uppercase())
}

fn is_hold_var(name: &str) -> bool {
    name.len() == 1 && name.bytes().all(|b| b.is_ascii_lowercase())
}

fn plain(name: &str) -> Option<Ty> {
    Some(match name {
        "Int" => Ty::Int,
        "Decimal" => Ty::Decimal,
        "Bool" => Ty::Bool,
        "String" => Ty::String,
        "Duration" => Ty::Duration,
        "Instant" => Ty::Instant,
        "Percent" => Ty::Percent,
        "Msisdn" => Ty::Msisdn,
        "Reason" => Ty::Reason,
        "Insufficient" => Ty::Insufficient,
        "IdemKey" => Ty::IdemKey,
        "Wallet" => Ty::Handle(Handle::Wallet),
        "Merchant" => Ty::Handle(Handle::Merchant),
        "MerchantCode" => Ty::MerchantCode,
        "Pin" => Ty::Pin,
        _ => return None,
    })
}

fn cur(t: &SigTy) -> Result<String, String> {
    match t {
        SigTy::Named { name, args } if args.is_empty() && is_upper_var(name) => Ok(name.clone()),
        _ => Err(format!("`{t}` is not a currency variable")),
    }
}

fn hold(t: &SigTy) -> Result<String, String> {
    match t {
        SigTy::Named { name, args } if args.is_empty() && is_hold_var(name) => Ok(name.clone()),
        _ => Err(format!("`{t}` is not a hold name")),
    }
}

fn scale(t: &SigTy) -> Result<ScaleTpl, String> {
    match t {
        SigTy::Named { name, args } if args.is_empty() && is_upper_var(name) => {
            Ok(ScaleTpl::Var(name.clone()))
        }
        SigTy::DefaultScale(c) if is_upper_var(c) => Ok(ScaleTpl::Default(c.clone())),
        _ => Err(format!("`{t}` is not a scale")),
    }
}

fn boxed(t: &SigTy) -> Result<Box<Tpl>, String> {
    tpl(t).map(Box::new)
}

fn tpl(t: &SigTy) -> Result<Tpl, String> {
    Ok(match t {
        SigTy::DefaultScale(_) => return Err(format!("`{t}` is not a type")),
        SigTy::List(inner) => Tpl::List(boxed(inner)?),
        SigTy::Tuple(ts) => Tpl::Tuple(ts.iter().map(tpl).collect::<Result<_, _>>()?),
        SigTy::Fn(params, ret) => Tpl::Fn(
            params.iter().map(tpl).collect::<Result<_, _>>()?,
            boxed(ret)?,
        ),
        SigTy::Named { name, args } => match (name.as_str(), args.as_slice()) {
            (n, []) if is_upper_var(n) => Tpl::Var(n.to_owned()),
            (n, []) if plain(n).is_some() => plain(n).map_or(Tpl::Tuple(Vec::new()), Tpl::Plain),
            ("Amount", [c, s]) => Tpl::Amount(cur(c)?, scale(s)?),
            ("Money", [c, s]) => Tpl::Money(cur(c)?, scale(s)?),
            ("Hold", [c, h]) => Tpl::Hold(cur(c)?, hold(h)?),
            ("Remainder", [c]) => Tpl::Remainder(cur(c)?),
            ("Account", [c]) => Tpl::Account(cur(c)?),
            ("Quote", [a, b]) => Tpl::Quote(cur(a)?, cur(b)?),
            ("Receipt", [h]) => Tpl::Receipt(hold(h)?),
            ("Abort", [h]) => Tpl::Abort(hold(h)?),
            ("Probe", [a]) => match hold(a) {
                Ok(h) => Tpl::HoldProbe(h),
                Err(_) => Tpl::Probe(boxed(a)?),
            },
            ("Outcome", [a]) => match hold(a) {
                Ok(h) => Tpl::HoldOutcome(h),
                Err(_) => Tpl::Outcome(boxed(a)?),
            },
            ("Result", [a, b]) => Tpl::Result(boxed(a)?, boxed(b)?),
            ("Option", [a]) => Tpl::Option(boxed(a)?),
            _ => return Err(format!("unknown type `{t}`")),
        },
    })
}

fn is_named(t: &SigTy, expected: &str) -> bool {
    matches!(t, SigTy::Named { name, args } if name == expected && args.is_empty())
}

fn param(p: &SigParam) -> Result<Param, String> {
    let accepts = match p.alternatives.as_slice() {
        [t] if is_named(t, "Copy") => Accepts::CopyValue,
        [t] if is_named(t, "Rounding") => Accepts::Rounding,
        [t] => Accepts::One(tpl(t)?),
        ts => Accepts::Union(ts.iter().map(tpl).collect::<Result<_, _>>()?),
    };
    Ok(Param {
        mode: p.mode,
        name: p.name.clone(),
        accepts,
    })
}

fn signature_text(f: &SigFn) -> String {
    let params: Vec<String> = f
        .params
        .iter()
        .map(|p| {
            let mode = match p.mode {
                SigParamMode::Positional => "",
                SigParamMode::Named => "named ",
                SigParamMode::Optional => "optional ",
            };
            let alts: Vec<String> = p.alternatives.iter().map(ToString::to_string).collect();
            format!("{mode}{}: {}", p.name, alts.join(" | "))
        })
        .collect();
    let ret = f
        .ret
        .as_ref()
        .map_or_else(String::new, |t| format!(" -> {t}"));
    format!("{}({}){ret}", f.name, params.join(", "))
}

fn method(f: &SigFn) -> Result<Method, String> {
    let params = f
        .params
        .iter()
        .map(param)
        .collect::<Result<_, _>>()
        .map_err(|e| format!("in `{}`: {e}", f.name))?;
    let ret = match &f.ret {
        Some(t) => Some(tpl(t).map_err(|e| format!("in `{}`: {e}", f.name))?),
        None => None,
    };
    Ok(Method {
        receiver: f.receiver,
        params,
        ret,
        text: signature_text(f),
    })
}

impl Signatures {
    /// Validates a parsed signature file. An error means the prelude itself is wrong.
    pub fn load(file: &SigFile) -> Result<Signatures, String> {
        let mut out = Signatures::default();
        for b in &file.blocks {
            // A hold name in the header makes it the hold-bound probe (ADR-0031).
            let hold_bound = b.name == "Probe" && b.params.iter().any(|p| is_hold_var(p));
            let name = if hold_bound {
                "HoldProbe"
            } else {
                b.name.as_str()
            };
            let key = (name.to_owned(), b.params.len());
            if !BLOCK_TYPES.contains(&(name, b.params.len())) {
                return Err(format!(
                    "`sig {}` with {} name(s) is not a compiler-known type",
                    b.name,
                    b.params.len()
                ));
            }
            let mut block = Block {
                name: b.name.clone(),
                params: b.params.clone(),
                fields: BTreeMap::new(),
                methods: BTreeMap::new(),
            };
            for f in &b.fields {
                let t = tpl(&f.ty).map_err(|e| format!("in `{}.{}`: {e}", b.name, f.name))?;
                if block
                    .fields
                    .insert(f.name.clone(), (t, f.ty.to_string()))
                    .is_some()
                {
                    return Err(format!("`{}.{}` is declared twice", b.name, f.name));
                }
            }
            for m in &b.methods {
                let parsed = method(m).map_err(|e| format!("in `{}`: {e}", b.name))?;
                if block.methods.insert(m.name.clone(), parsed).is_some() {
                    return Err(format!("`{}.{}` is declared twice", b.name, m.name));
                }
            }
            if out.blocks.insert(key, block).is_some() {
                return Err(format!("`sig {}` is declared twice", b.name));
            }
        }
        for f in &file.fns {
            if out.fns.insert(f.name.clone(), method(f)?).is_some() {
                return Err(format!("`{}` is declared twice", f.name));
            }
        }
        for name in REQUIRED_FNS {
            if !out.fns.contains_key(*name) {
                return Err(format!("the prelude does not declare `{name}`"));
            }
        }
        Ok(out)
    }

    /// Every member with its receiver mode, one per line, for the prelude snapshot: `read`
    /// for a field, otherwise `consume`, `borrow` or `static` (ADR-0028 decision 7).
    pub fn print(&self) -> String {
        let mut out = String::new();
        for block in self.blocks.values() {
            let header = if block.params.is_empty() {
                block.name.clone()
            } else {
                format!("{}<{}>", block.name, block.params.join(", "))
            };
            for (field, (_, ty)) in &block.fields {
                let _ = writeln!(out, "{header}.{field}: {ty} [read]");
            }
            for m in block.methods.values() {
                let _ = writeln!(out, "{header}.{} [{}]", m.text, m.receiver);
            }
        }
        for m in self.fns.values() {
            let _ = writeln!(out, "{}", m.text);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nolos_currency::CurrencyTable;
    use nolos_span::SourceMap;

    fn load(src: &str) -> Result<Signatures, String> {
        let mut sources = SourceMap::new();
        let file = sources.add("t.sig.nolos", src).map_err(|e| e.to_string())?;
        let lexed = nolos_lexer::lex(file, src, &CurrencyTable::iso());
        let parsed = nolos_parser::parse_signatures(file, src, &lexed.tokens);
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        Signatures::load(&parsed.signatures)
    }

    const FNS: &str = "fn convert()\nfn sum()\nfn sms()\nfn assert()\n";

    #[test]
    fn broken_preludes_are_refused() {
        assert!(load(FNS).is_ok());
        let cases = [
            ("sig Sparkle { }", "not a compiler-known type"),
            ("sig Hold<C> { }", "not a compiler-known type"),
            ("sig Wallet { fn a() -> Nope }", "unknown type `Nope`"),
            ("sig Wallet { fn a() -> Hold<C, Z> }", "not a hold name"),
            ("sig Wallet { fn a() fn a() }", "declared twice"),
            ("sig Wallet { } sig Wallet { }", "declared twice"),
            ("fn sms()", "declared twice"),
            ("sig Wallet { fn a(x: Int | Copy) }", "unknown type `Copy`"),
            (
                "sig Wallet { fn a() -> Rounding }",
                "unknown type `Rounding`",
            ),
        ];
        for (src, expected) in cases {
            let error = load(&format!("{src}\n{FNS}")).unwrap_err();
            assert!(error.contains(expected), "{src}: {error}");
        }
        assert!(load("fn sms()").unwrap_err().contains("does not declare"));
    }
}
