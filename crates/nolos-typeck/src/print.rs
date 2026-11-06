//! Snapshot form of the type checker's results, for `tests/check/pass/`.
//!
//! ```text
//! (module p2p
//!   (flow p2p (fn(Wallet, Msisdn, Amount<XAF, 0>, IdemKey) -> Result<(), Insufficient>)
//!     (from#0 Wallet) (hold#4 Hold<XAF, ι0>) (r#5 Receipt<ι0>) …))
//! ```
//!
//! Each flow and fn lists its type, then every local with its type. Hold names print as
//! `ι0`, `ι1`, … (`ι?` for an unsolved variable), so a snapshot shows which evidence belongs
//! to which hold.

use nolos_hir::{DefKind, Package};
use nolos_syntax::{render_sexp, Sexp};
use nolos_types::{Cur, HoldName, Scale, Ty, TyCtxt, TyId};

use crate::Typeck;

/// Prints the types of every flow and fn of `package`.
pub fn print(package: &Package, results: &Typeck, tcx: &TyCtxt) -> String {
    let mut out = String::new();
    for module in &package.modules {
        let mut items = vec![Sexp::Atom(module.path.clone())];
        for &def in &module.items {
            let d = &package.defs[def];
            let (head, body) = match &d.kind {
                DefKind::Flow(sig) => ("flow", sig.body),
                DefKind::Fn(sig) => ("fn", sig.body),
                _ => continue,
            };
            let mut c = vec![
                Sexp::Atom(head.to_owned()),
                Sexp::Atom(package.text(d.name.symbol).to_owned()),
            ];
            if let Some(&t) = results.items.get(&def) {
                c.push(Sexp::List(vec![Sexp::Atom(display(tcx, package, t, true))]));
            }
            if let (Some(types), b) = (results.bodies.get(body), &package.bodies[body]) {
                for (local, data) in b.locals.iter() {
                    let Some(&t) = types.locals.get(local) else {
                        continue;
                    };
                    let name = format!(
                        "{}#{}",
                        package.text(data.name.symbol),
                        local.into_raw().into_u32()
                    );
                    c.push(Sexp::List(vec![
                        Sexp::Atom(name),
                        Sexp::Atom(display(tcx, package, t, true)),
                    ]));
                }
            }
            items.push(Sexp::List(c));
        }
        let mut module_sexp = vec![Sexp::Atom("module".to_owned())];
        module_sexp.extend(items);
        out.push_str(&render_sexp(&Sexp::List(module_sexp)));
    }
    out
}

/// `ty` as source-like text, with hold names (`Hold<XAF, ι0>`), for debug printers.
pub fn type_text(tcx: &TyCtxt, package: &Package, ty: TyId) -> String {
    display(tcx, package, ty, true)
}

/// `ty` as a program would write it (`Hold<XAF>`), for diagnostics.
pub fn user_type_text(tcx: &TyCtxt, package: &Package, ty: TyId) -> String {
    display(tcx, package, ty, false)
}

fn cur(c: Cur) -> String {
    match c {
        Cur::Const(code) => code.as_str().to_owned(),
        Cur::Var(_) => "?".to_owned(),
    }
}

fn scale(s: Scale) -> String {
    match s {
        Scale::Const(n) => n.to_string(),
        Scale::Var(_) => "?".to_owned(),
    }
}

fn hold(h: HoldName) -> String {
    match h {
        HoldName::BOUND => "ι*".to_owned(),
        HoldName::Rigid(n) => format!("ι{n}"),
        HoldName::Var(_) => "ι?".to_owned(),
    }
}

/// A resolved type as source-like text. With `holds`, hold names are shown (`Hold<XAF, ι0>`,
/// `Receipt<ι0>`); without, they are left out, as in diagnostics.
pub(crate) fn display(tcx: &TyCtxt, p: &Package, ty: TyId, holds: bool) -> String {
    let d = |t: TyId| display(tcx, p, t, holds);
    let list = |ts: &[TyId]| ts.iter().map(|&t| d(t)).collect::<Vec<_>>().join(", ");
    let h = |name: HoldName, prefix: &str| {
        if holds {
            format!("{prefix}<{}>", hold(name))
        } else {
            prefix.to_owned()
        }
    };
    match tcx.get(ty).clone() {
        Ty::Int => "Int".into(),
        Ty::Decimal => "Decimal".into(),
        Ty::Bool => "Bool".into(),
        Ty::String => "String".into(),
        Ty::Duration => "Duration".into(),
        Ty::Instant => "Instant".into(),
        Ty::Percent => "Percent".into(),
        Ty::Msisdn => "Msisdn".into(),
        Ty::Currency => "Currency".into(),
        Ty::Reason => "Reason".into(),
        Ty::Insufficient => "Insufficient".into(),
        Ty::MerchantCode => "MerchantCode".into(),
        Ty::Pin => "Pin".into(),
        Ty::IdemKey => "IdemKey".into(),
        Ty::Amount(c, s) => format!("Amount<{}, {}>", cur(c), scale(s)),
        Ty::Money(c, s) => format!("Money<{}, {}>", cur(c), scale(s)),
        Ty::Hold(c, n) if holds => format!("Hold<{}, {}>", cur(c), hold(n)),
        Ty::Hold(c, _) => format!("Hold<{}>", cur(c)),
        Ty::Collection(r, c, n) => {
            let rail = p.text(p.defs[r].name.symbol);
            if holds {
                format!("Collection<{rail}, {}, {}>", cur(c), hold(n))
            } else {
                format!("Collection<{rail}, {}>", cur(c))
            }
        }
        Ty::Remainder(c) => format!("Remainder<{}>", cur(c)),
        Ty::Allowance(c) => format!("Allowance<{}>", cur(c)),
        Ty::Account(c) => format!("Account<{}>", cur(c)),
        Ty::Quote(a, b) => format!("Quote<{}, {}>", cur(a), cur(b)),
        Ty::Exists(t) if holds => format!("∃ι*.{}", d(t)),
        Ty::Exists(t) => d(t),
        Ty::Receipt(n) => h(n, "Receipt"),
        Ty::Abort(n) => h(n, "Abort"),
        Ty::HoldProbe(n) => h(n, "Probe"),
        Ty::Probe(t) => format!("Probe<{}>", d(t)),
        Ty::HoldOutcome(n) => h(n, "Outcome"),
        Ty::Outcome(t) => format!("Outcome<{}>", d(t)),
        Ty::Result(a, b) => format!("Result<{}, {}>", d(a), d(b)),
        Ty::Option(t) => format!("Option<{}>", d(t)),
        Ty::List(t) => format!("[{}]", d(t)),
        Ty::Tuple(ts) => format!("({})", list(&ts)),
        Ty::Record(def, ts) | Ty::Enum(def, ts) => {
            let name = p.text(p.defs[def].name.symbol).to_owned();
            if ts.is_empty() {
                name
            } else {
                format!("{name}<{}>", list(&ts))
            }
        }
        Ty::Handle(h) => format!("{h:?}"),
        Ty::Fn { params, ret, .. } => format!("fn({}) -> {}", list(&params), d(ret)),
        Ty::Param(i) => format!("T{i}"),
        Ty::Infer(_) => "_".into(),
        Ty::Error => "{unchecked}".into(),
    }
}
