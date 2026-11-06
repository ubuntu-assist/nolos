//! The IR's types: named and structural, so that `.kir` parses without a type context
//! (ADR-0033 decision 14). The text is the one `nolos_typeck::type_text` prints.

use std::collections::HashMap;
use std::fmt;

use crate::{Module, TypeBody};

/// `ι*`: the name a packed list element binds (ADR-0022).
pub const BOUND: u32 = u32::MAX;

/// How deep a type's expansion goes, and how many types it visits, before the walk stops. Only
/// a `.kir` file can reach them, with a generic type that grows forever.
const MAX_DEPTH: u32 = 16;
const MAX_SEEN: usize = 1024;

/// A type.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Ty {
    /// `Int`, `XAF`, `Hold<XAF, ι3>`, `Employee`.
    Con(String, Vec<TyArg>),
    /// `(A, B)`; `()` when empty.
    Tuple(Vec<Ty>),
    /// `[T]`.
    List(Box<Ty>),
    /// `fn(A) -> B`.
    Fn(Vec<Ty>, Box<Ty>),
    /// `∃ι*.T`: a packed element.
    Exists(Box<Ty>),
    /// `$0`: a generic parameter of a type declaration.
    Param(u32),
}

/// An argument of [`Ty::Con`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TyArg {
    /// A type or a currency.
    Ty(Ty),
    /// A scale.
    Int(u32),
    /// A hold name; [`BOUND`] prints as `ι*`.
    Hold(u32),
}

/// How a value may be used (`03` §2.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// Any number of times.
    Copy,
    /// At most once.
    Affine,
    /// Exactly once.
    Linear,
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn list<T: fmt::Display>(f: &mut fmt::Formatter<'_>, xs: &[T]) -> fmt::Result {
            for (i, x) in xs.iter().enumerate() {
                if i > 0 {
                    f.write_str(", ")?;
                }
                write!(f, "{x}")?;
            }
            Ok(())
        }
        match self {
            Ty::Con(name, args) => {
                f.write_str(name)?;
                if !args.is_empty() {
                    f.write_str("<")?;
                    list(f, args)?;
                    f.write_str(">")?;
                }
                Ok(())
            }
            Ty::Tuple(ts) => {
                f.write_str("(")?;
                list(f, ts)?;
                f.write_str(")")
            }
            Ty::List(t) => write!(f, "[{t}]"),
            Ty::Fn(ps, r) => {
                f.write_str("fn(")?;
                list(f, ps)?;
                write!(f, ") -> {r}")
            }
            Ty::Exists(t) => write!(f, "∃ι*.{t}"),
            Ty::Param(i) => write!(f, "${i}"),
        }
    }
}

impl fmt::Display for TyArg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TyArg::Ty(t) => write!(f, "{t}"),
            TyArg::Int(i) => write!(f, "{i}"),
            TyArg::Hold(BOUND) => f.write_str("ι*"),
            TyArg::Hold(h) => write!(f, "ι{h}"),
        }
    }
}

impl Ty {
    /// `()`.
    pub fn unit() -> Ty {
        Ty::Tuple(Vec::new())
    }

    /// A type with no arguments.
    pub fn name(name: &str) -> Ty {
        Ty::Con(name.to_owned(), Vec::new())
    }

    /// The name of a [`Ty::Con`].
    pub fn head(&self) -> Option<&str> {
        match self {
            Ty::Con(name, _) => Some(name),
            _ => None,
        }
    }

    /// The hold name in this type's own arguments, e.g. `3` for `Receipt<ι3>`.
    pub fn hold(&self) -> Option<u32> {
        match self {
            Ty::Con(_, args) => args.iter().find_map(|a| match a {
                TyArg::Hold(h) => Some(*h),
                _ => None,
            }),
            _ => None,
        }
    }

    /// The first type argument, e.g. `T` in `Option<T>`.
    fn arg(&self, i: usize) -> Option<&Ty> {
        match self {
            Ty::Con(_, args) => args
                .iter()
                .filter_map(|a| match a {
                    TyArg::Ty(t) => Some(t),
                    _ => None,
                })
                .nth(i),
            _ => None,
        }
    }

    /// Calls `f` on each name of a [`Ty::Con`] in this type.
    pub fn names(&self, f: &mut dyn FnMut(&str)) {
        match self {
            Ty::Con(name, args) => {
                f(name);
                for a in args {
                    if let TyArg::Ty(t) = a {
                        t.names(f);
                    }
                }
            }
            Ty::Tuple(ts) => ts.iter().for_each(|t| t.names(f)),
            Ty::List(t) | Ty::Exists(t) => t.names(f),
            Ty::Fn(ps, r) => {
                ps.iter().for_each(|t| t.names(f));
                r.names(f);
            }
            Ty::Param(_) => {}
        }
    }

    /// This type with `$i` replaced by `args[i]`.
    fn subst(&self, args: &[TyArg]) -> Ty {
        let go = |t: &Ty| t.subst(args);
        match self {
            Ty::Con(n, xs) => Ty::Con(
                n.clone(),
                xs.iter()
                    .map(|a| match a {
                        TyArg::Ty(t) => TyArg::Ty(go(t)),
                        other => other.clone(),
                    })
                    .collect(),
            ),
            Ty::Tuple(ts) => Ty::Tuple(ts.iter().map(go).collect()),
            Ty::List(t) => Ty::List(Box::new(go(t))),
            Ty::Exists(t) => Ty::Exists(Box::new(go(t))),
            Ty::Fn(ps, r) => Ty::Fn(ps.iter().map(go).collect(), Box::new(go(r))),
            Ty::Param(i) => match args.get(*i as usize) {
                Some(TyArg::Ty(t)) => t.clone(),
                _ => self.clone(),
            },
        }
    }

    /// Whether two types are equal, apart from hold names: a function is generic in them
    /// (ADR-0021), and a packed element unpacks to a fresh one.
    pub fn same_shape(&self, other: &Ty) -> bool {
        match (self, other) {
            (Ty::Exists(a), b) | (b, Ty::Exists(a)) => a.same_shape(b),
            (Ty::Con(a, xs), Ty::Con(b, ys)) => {
                a == b
                    && xs.len() == ys.len()
                    && xs.iter().zip(ys).all(|(x, y)| match (x, y) {
                        (TyArg::Hold(_), TyArg::Hold(_)) => true,
                        (TyArg::Ty(p), TyArg::Ty(q)) => p.same_shape(q),
                        (p, q) => p == q,
                    })
            }
            (Ty::Tuple(xs), Ty::Tuple(ys)) => {
                xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| x.same_shape(y))
            }
            (Ty::List(a), Ty::List(b)) => a.same_shape(b),
            (Ty::Fn(xs, r), Ty::Fn(ys, s)) => {
                xs.len() == ys.len()
                    && xs.iter().zip(ys).all(|(x, y)| x.same_shape(y))
                    && r.same_shape(s)
            }
            (a, b) => a == b,
        }
    }
}

impl Module {
    fn decl_args<'a>(&'a self, ty: &'a Ty) -> Option<(&'a TypeBody, &'a [TyArg])> {
        let Ty::Con(name, args) = ty else {
            return None;
        };
        let decl = self.types.iter().find(|d| d.name == *name)?;
        Some((&decl.body, args))
    }

    /// The field names and types of a tuple or a record.
    pub fn fields(&self, ty: &Ty) -> Option<Vec<(String, Ty)>> {
        if let Ty::Tuple(ts) = ty {
            let numbered = ts.iter().enumerate();
            return Some(numbered.map(|(i, t)| (i.to_string(), t.clone())).collect());
        }
        match self.decl_args(ty)? {
            (TypeBody::Record(fields), args) => Some(
                fields
                    .iter()
                    .map(|(n, t)| (n.clone(), t.subst(args)))
                    .collect(),
            ),
            _ => None,
        }
    }

    /// The payload types of arm `arm` of a value of type `ty`.
    pub fn payload(&self, ty: &Ty, arm: &str) -> Option<Vec<Ty>> {
        if let Ty::List(elem) = ty {
            return match arm {
                "cons" => Some(vec![(**elem).clone(), ty.clone()]),
                "nil" => Some(Vec::new()),
                _ => None,
            };
        }
        let Ty::Con(head, args) = ty else {
            return None;
        };
        let held = |name: &str| Ty::Con(name.to_owned(), args.clone());
        let one = |t: &Ty| Some(vec![t.clone()]);
        match (head.as_str(), ty.hold(), arm) {
            ("Outcome", Some(_), "committed") => Some(vec![held("Receipt")]),
            ("Outcome", Some(_), "aborted") => Some(vec![held("Abort")]),
            ("Outcome", Some(_), "unknown") => Some(vec![held("Probe")]),
            ("Outcome", None, "committed") => one(ty.arg(0)?),
            ("Outcome", None, "aborted") => Some(vec![Ty::name("Reason")]),
            ("Outcome", None, "unknown") => Some(vec![held("Probe")]),
            ("Result", _, "ok" | "Ok") => one(ty.arg(0)?),
            ("Result", _, "err" | "Err") => one(ty.arg(1)?),
            ("Option", _, "Some") => one(ty.arg(0)?),
            ("Option", _, "None") => Some(Vec::new()),
            _ => match self.decl_args(ty)? {
                (TypeBody::Enum(variants), args) => {
                    let (_, payload) = variants.iter().find(|(n, _)| n == arm)?;
                    Some(payload.iter().map(|t| t.subst(args)).collect())
                }
                _ => None,
            },
        }
    }

    /// How `ty` may be used. A type that names nothing known counts as Copy: the verifier's
    /// rule 2 is what rejects it.
    pub fn kind(&self, ty: &Ty) -> Kind {
        self.kind_at(ty, 0, &mut HashMap::new())
    }

    fn kind_at(&self, ty: &Ty, depth: u32, seen: &mut HashMap<Ty, ()>) -> Kind {
        if depth > MAX_DEPTH || seen.len() > MAX_SEEN || seen.insert(ty.clone(), ()).is_some() {
            return Kind::Copy;
        }
        let mut most = |me: &Self, ts: &mut dyn Iterator<Item = &Ty>| {
            ts.map(|t| me.kind_at(t, depth + 1, seen))
                .max()
                .unwrap_or(Kind::Copy)
        };
        match ty {
            Ty::Tuple(ts) => most(self, &mut ts.iter()),
            Ty::List(t) | Ty::Exists(t) => most(self, &mut std::iter::once(&**t)),
            Ty::Fn(..) | Ty::Param(_) => Kind::Copy,
            Ty::Con(head, _) => match head.as_str() {
                "Money" | "Hold" | "Collection" | "Remainder" | "Allowance" | "Receipt"
                | "Abort" | "Probe" | "Outcome" => Kind::Linear,
                "Quote" => Kind::Affine,
                "Option" | "Result" => {
                    let args = [ty.arg(0), ty.arg(1)];
                    most(self, &mut args.iter().flatten().copied())
                }
                _ => match self.decl_args(ty) {
                    Some((TypeBody::Record(fields), args)) => {
                        let ts: Vec<Ty> = fields.iter().map(|(_, t)| t.subst(args)).collect();
                        most(self, &mut ts.iter())
                    }
                    Some((TypeBody::Enum(variants), args)) => {
                        let ts: Vec<Ty> = variants
                            .iter()
                            .flat_map(|(_, p)| p)
                            .map(|t| t.subst(args))
                            .collect();
                        most(self, &mut ts.iter())
                    }
                    None => Kind::Copy,
                },
            },
        }
    }

    /// Whether `ty` is or contains a `Pin`, including through a payload or a generic argument
    /// (ADR-0026).
    pub fn contains_pin(&self, ty: &Ty) -> bool {
        self.pin_at(ty, 0, &mut HashMap::new())
    }

    fn pin_at(&self, ty: &Ty, depth: u32, seen: &mut HashMap<Ty, ()>) -> bool {
        if depth > MAX_DEPTH || seen.len() > MAX_SEEN || seen.insert(ty.clone(), ()).is_some() {
            return false;
        }
        let mut any = |me: &Self, ts: &[Ty]| ts.iter().any(|t| me.pin_at(t, depth + 1, seen));
        match ty {
            Ty::Tuple(ts) => any(self, ts),
            Ty::List(t) | Ty::Exists(t) => any(self, std::slice::from_ref(t)),
            Ty::Fn(..) | Ty::Param(_) => false,
            Ty::Con(head, args) => {
                if head == "Pin" {
                    return true;
                }
                let own: Vec<Ty> = args
                    .iter()
                    .filter_map(|a| match a {
                        TyArg::Ty(t) => Some(t.clone()),
                        _ => None,
                    })
                    .collect();
                if any(self, &own) {
                    return true;
                }
                match self.decl_args(ty) {
                    Some((TypeBody::Record(fields), args)) => {
                        let ts: Vec<Ty> = fields.iter().map(|(_, t)| t.subst(args)).collect();
                        any(self, &ts)
                    }
                    Some((TypeBody::Enum(variants), args)) => {
                        let ts: Vec<Ty> = variants
                            .iter()
                            .flat_map(|(_, p)| p)
                            .map(|t| t.subst(args))
                            .collect();
                        any(self, &ts)
                    }
                    None => false,
                }
            }
        }
    }
}
