//! IR types as TypeScript types (ADR-0036 decision 3).

use std::collections::BTreeSet;

use nolos_ir::{Module, Ty, TyArg, TypeBody};

/// What a generated file imports from `@nolos/runtime`.
#[derive(Default)]
pub(crate) struct Imports {
    pub values: BTreeSet<&'static str>,
    pub types: BTreeSet<&'static str>,
}

impl Imports {
    pub fn ty(&mut self, name: &'static str) -> String {
        self.types.insert(name);
        name.to_owned()
    }

    pub fn value(&mut self, name: &'static str) -> String {
        self.values.insert(name);
        name.to_owned()
    }
}

fn arg_ty(args: &[TyArg], i: usize) -> Option<&Ty> {
    args.iter()
        .filter_map(|a| match a {
            TyArg::Ty(t) => Some(t),
            _ => None,
        })
        .nth(i)
}

fn hold_bound(args: &[TyArg]) -> bool {
    args.iter().any(|a| matches!(a, TyArg::Hold(_)))
}

/// `ty` in TypeScript.
pub(crate) fn ts(m: &Module, ty: &Ty, im: &mut Imports) -> Result<String, String> {
    let sub = |t: &Ty, im: &mut Imports| ts(m, t, im);
    Ok(match ty {
        Ty::Tuple(ts_) if ts_.is_empty() => "void".to_owned(),
        Ty::Tuple(ts_) => {
            let parts: Result<Vec<String>, String> = ts_.iter().map(|t| sub(t, im)).collect();
            format!("readonly [{}]", parts?.join(", "))
        }
        Ty::List(t) => format!("readonly {}[]", wrap(&sub(t, im)?)),
        Ty::Exists(t) => sub(t, im)?,
        Ty::Fn(ps, r) => {
            let mut params = Vec::new();
            for (i, p) in ps.iter().enumerate() {
                params.push(format!("a{i}: {}", sub(p, im)?));
            }
            let ret = sub(r, im)?;
            format!("(({}) => Promise<{ret}>)", params.join(", "))
        }
        Ty::Param(i) => format!("T{i}"),
        Ty::Con(name, args) => {
            let a = |i: usize, im: &mut Imports| -> Result<String, String> {
                arg_ty(args, i)
                    .map(|t| sub(t, im))
                    .unwrap_or_else(|| Err(format!("`{ty}` has no argument {i}")))
            };
            match name.as_str() {
                "Int" => "bigint".to_owned(),
                "Bool" => "boolean".to_owned(),
                "String" | "Reason" | "Currency" => "string".to_owned(),
                "Duration" | "Instant" => "number".to_owned(),
                "Decimal" => im.ty("Decimal"),
                "Percent" => im.ty("Percent"),
                "Msisdn" => im.ty("Msisdn"),
                "IdemKey" => im.ty("IdemKey"),
                "MerchantCode" => im.ty("MerchantCode"),
                "Pin" => im.ty("Pin"),
                "Amount" => im.ty("Amount"),
                "Money" => im.ty("Money"),
                "Remainder" => im.ty("Remainder"),
                "Hold" => im.ty("Hold"),
                "Collection" => im.ty("Collection"),
                "Receipt" => im.ty("Receipt"),
                "Abort" => im.ty("Abort"),
                "Quote" => im.ty("Quote"),
                "Insufficient" => im.ty("Insufficient"),
                "Wallet" => im.ty("WalletRef"),
                "Account" | "CollectionAccount" => im.ty("AccountRef"),
                "Customer" => im.ty("Customer"),
                "Merchant" => im.ty("Merchant"),
                "Agent" => im.ty("Agent"),
                "Sender" => im.ty("Sender"),
                "Probe" if hold_bound(args) => im.ty("HoldProbe"),
                "Probe" => format!("{}<{}>", im.ty("Probe"), a(0, im)?),
                "Outcome" if hold_bound(args) => format!(
                    "{}<{}, {}, {}>",
                    im.ty("Outcome"),
                    im.ty("Receipt"),
                    im.ty("Abort"),
                    im.ty("HoldProbe")
                ),
                "Outcome" => {
                    let t = a(0, im)?;
                    format!("{}<{t}, string, {}<{t}>>", im.ty("Outcome"), im.ty("Probe"))
                }
                "Option" => format!("{}<{}>", im.ty("Option"), a(0, im)?),
                "Result" => format!("{}<{}, {}>", im.ty("Result"), a(0, im)?, a(1, im)?),
                other => {
                    if !m.types.iter().any(|d| d.name == *other) {
                        return Err(format!("no TypeScript type for `{ty}`"));
                    }
                    let mut targs = Vec::new();
                    for x in args {
                        if let TyArg::Ty(t) = x {
                            targs.push(sub(t, im)?);
                        }
                    }
                    if targs.is_empty() {
                        other.to_owned()
                    } else {
                        format!("{other}<{}>", targs.join(", "))
                    }
                }
            }
        }
    })
}

fn wrap(t: &str) -> String {
    if t.contains(' ') {
        format!("({t})")
    } else {
        t.to_owned()
    }
}

/// How many generic parameters a declaration uses.
pub(crate) fn generic_count(body: &TypeBody) -> u32 {
    fn max_param(t: &Ty) -> Option<u32> {
        match t {
            Ty::Param(i) => Some(*i),
            Ty::Con(_, args) => args
                .iter()
                .filter_map(|a| match a {
                    TyArg::Ty(t) => max_param(t),
                    _ => None,
                })
                .max(),
            Ty::Tuple(ts) => ts.iter().filter_map(max_param).max(),
            Ty::List(t) | Ty::Exists(t) => max_param(t),
            Ty::Fn(ps, r) => ps
                .iter()
                .chain(std::iter::once(&**r))
                .filter_map(max_param)
                .max(),
        }
    }
    let all: Vec<&Ty> = match body {
        TypeBody::Record(fields) => fields.iter().map(|(_, t)| t).collect(),
        TypeBody::Enum(vs) => vs.iter().flat_map(|(_, ts)| ts).collect(),
    };
    all.into_iter()
        .filter_map(max_param)
        .max()
        .map_or(0, |m| m + 1)
}
