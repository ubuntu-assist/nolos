//! Paths and calls: what stays out of the prelude file (ADR-0028 decision 6), namely the
//! built-in rail adapter table, plus calls of flows, fns and variants, and `?`.

use nolos_diagnostics::codes;
use nolos_hir::{
    Arg, Availability, DefId, DefKind, ExprId, ExprKind, Name, PreludeType, PreludeValue as V, Res,
};
use nolos_rails::{Custody, OpDef, ParamTy};
use nolos_span::Span;
use nolos_syntax::sig::SigReceiver;
use nolos_types::{Cur, Handle, Kind, Ty, TyId};

use crate::expr::Bx;
use crate::members::Env;
use crate::Checker;

/// A parameter of a built-in: positional or named-only, required or not.
#[derive(Clone, Debug)]
pub(crate) struct P {
    name: String,
    named: bool,
    required: bool,
    /// A rail call's `IdemKey`: missing, it is N0403, not N0314 (ADR-0039).
    key: bool,
}

impl P {
    pub(crate) fn pos(name: &str) -> P {
        P {
            name: name.to_owned(),
            named: false,
            required: true,
            key: false,
        }
    }

    pub(crate) fn named(name: &str) -> P {
        P {
            name: name.to_owned(),
            named: true,
            required: true,
            key: false,
        }
    }

    pub(crate) fn optional(name: &str) -> P {
        P {
            name: name.to_owned(),
            named: true,
            required: false,
            key: false,
        }
    }
}

/// The operation `op` of adapter `adapter`, as loaded from its `*.rail.nolos` file (ADR-0037):
/// a built-in, or one of the package's own (ADR-0062).
fn adapter_op<'p>(package: &'p nolos_hir::Package, adapter: &str, op: &str) -> Option<&'p OpDef> {
    package.rails.find(adapter)?.adapter.op(op)
}

impl<'p> Checker<'p> {
    /// Matches `args` to `params`: positional ones in order, named ones by name. Reports
    /// N0314 (or N0304 for a missing `round`); arguments that match nothing are still
    /// inferred, so their subexpressions get types.
    pub(crate) fn bind_args(
        &mut self,
        bx: &mut Bx<'p>,
        what: &str,
        span: Span,
        args: &[Arg],
        params: &[P],
    ) -> Vec<Option<ExprId>> {
        let mut slots: Vec<Option<ExprId>> = vec![None; params.len()];
        let mut positional = params
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.named)
            .map(|(i, _)| i);
        for arg in args {
            let slot = match arg.name {
                None => positional.next(),
                Some(n) => {
                    let text = self.p.text(n.symbol);
                    params.iter().position(|p| p.name == text)
                }
            };
            match slot {
                Some(i) if slots[i].is_none() => slots[i] = Some(arg.value),
                _ => {
                    let espan = bx.b.exprs[arg.value].span;
                    let message = match arg.name {
                        Some(n) => format!(
                            "`{what}` has no argument `{}`, or it is given twice",
                            self.p.text(n.symbol)
                        ),
                        None => format!("too many arguments to `{what}`"),
                    };
                    self.error(
                        codes::N0314,
                        espan,
                        message,
                        "unexpected argument",
                        self.signature_help(what, params),
                    );
                    self.infer(bx, arg.value, None);
                }
            }
        }
        for (i, p) in params.iter().enumerate() {
            if p.required && slots[i].is_none() {
                if p.key {
                    self.error(
                        codes::N0403,
                        span,
                        format!("rail call `{what}` requires an idempotency key"),
                        "no `IdemKey` argument",
                        format!(
                            "pass the key as `{}`: `IdemKey::from(<business id>)` or \
                             `key.derive(\"step\")` (`01` §7)",
                            p.name
                        ),
                    );
                } else if p.name == "round" {
                    self.error(
                        codes::N0304,
                        span,
                        format!("rounding mode required: `{what}` can lose precision"),
                        "no `round = …`",
                        "add `round = up`, `down`, `half_up` or `half_even`: there is no implicit \
                         rounding (`01` §3.5)"
                            .to_owned(),
                    );
                } else {
                    self.error(
                        codes::N0314,
                        span,
                        format!("missing argument `{}` to `{what}`", p.name),
                        "argument missing",
                        self.signature_help(what, params),
                    );
                }
            }
        }
        slots
    }

    fn signature_help(&self, what: &str, params: &[P]) -> String {
        let list: Vec<String> = params
            .iter()
            .map(|p| match (p.named, p.required) {
                (false, _) => p.name.to_owned(),
                (true, true) => format!("{} = …", p.name),
                (true, false) => format!("[{} = …]", p.name),
            })
            .collect();
        format!("`{what}` takes ({})", list.join(", "))
    }

    pub(crate) fn arg(&mut self, bx: &mut Bx<'p>, slot: Option<ExprId>, expected: TyId) -> TyId {
        match slot {
            Some(e) => self.check(bx, e, expected),
            None => self.error_ty(),
        }
    }

    pub(crate) fn synth_arg(&mut self, bx: &mut Bx<'p>, slot: Option<ExprId>) -> TyId {
        match slot {
            Some(e) => {
                let t = self.infer(bx, e, None);
                self.resolve(t)
            }
            None => self.error_ty(),
        }
    }

    /// `round = …`: the resolver already allows only rounding modes there.
    pub(crate) fn round_arg(&mut self, bx: &mut Bx<'p>, slot: Option<ExprId>) {
        if let Some(e) = slot {
            self.infer(bx, e, None);
        }
    }

    /// An amount at its currency's default scale, as holds and collections need (decision 4).
    pub(crate) fn hold_amount(&mut self, bx: &mut Bx<'p>, slot: Option<ExprId>) -> Cur {
        let c = self.inf.cur_var();
        let s = self.inf.scale_var();
        let any = self.intern(Ty::Amount(c, s));
        let Some(e) = slot else { return c };
        self.check(bx, e, any);
        if let Some(d) = self.default_scale(c) {
            let want = self.intern(Ty::Amount(c, d));
            self.expect(bx.b.exprs[e].span, want, any);
        }
        c
    }

    pub(crate) fn duration(&mut self, bx: &mut Bx<'p>, slot: Option<ExprId>) {
        let d = self.intern(Ty::Duration);
        self.arg(bx, slot, d);
    }

    pub(crate) fn copy_arg(&mut self, bx: &mut Bx<'p>, slot: Option<ExprId>) {
        let Some(e) = slot else { return };
        let t = self.infer(bx, e, None);
        let t = self.resolve(t);
        if !matches!(self.tcx.get(t), Ty::Error | Ty::Infer(_)) && self.tcx.kind(t) != Kind::Copy {
            let found = self.show(t);
            self.mismatch(bx.b.exprs[e].span, "a Copy value", &found);
        }
    }

    // --- paths ------------------------------------------------------------------------------

    pub(crate) fn path_value(
        &mut self,
        bx: &mut Bx<'p>,
        res: Res,
        tail: &[Name],
        span: Span,
        expected: Option<TyId>,
    ) -> TyId {
        match (res, tail) {
            (Res::Local(l), []) => {
                // Locals are numbered in binding order, so an older one is a capture.
                let older = bx
                    .lambda_param
                    .is_some_and(|p| l.into_raw().into_u32() < p.into_raw().into_u32());
                if older && !bx.captures.iter().any(|(c, _)| *c == l) {
                    bx.captures.push((l, span));
                }
                bx.types
                    .locals
                    .get(l)
                    .copied()
                    .unwrap_or_else(|| self.error_ty())
            }
            (Res::Def(d), []) => match &self.p.defs[d].kind {
                DefKind::Flow(_) | DefKind::Fn(_) => match self.sigs.get(&d).cloned() {
                    Some(sig) => {
                        let (params, ret) = self.instantiate(&sig);
                        self.intern(Ty::Fn {
                            params,
                            ret,
                            effects: Vec::new(),
                        })
                    }
                    None => self.error_ty(),
                },
                DefKind::Account { .. } => self
                    .accounts
                    .get(&d)
                    .copied()
                    .unwrap_or_else(|| self.error_ty()),
                DefKind::Tariff { .. } => self
                    .out
                    .items
                    .get(&d)
                    .copied()
                    .unwrap_or_else(|| self.error_ty()),
                DefKind::Variant { .. } => self.variant_value(d, expected),
                // A rail binding alone is only an argument of `simulate`, which checks it.
                _ => self.error_ty(),
            },
            (Res::Def(d), [field]) if matches!(self.p.defs[d].kind, DefKind::Rail { .. }) => {
                if self.p.text(field.symbol) == "collection" {
                    self.intern(Ty::Handle(Handle::CollectionAccount))
                } else {
                    self.no_member(field.span, self.p.text(field.symbol), "a rail binding");
                    self.error_ty()
                }
            }
            (Res::PreludeValue(V::None), []) => {
                let a = match expected.map(|t| self.tcx.get(t).clone()) {
                    Some(Ty::Option(a)) => a,
                    _ => self.inf.ty_var(self.tcx),
                };
                self.intern(Ty::Option(a))
            }
            (Res::PreludeValue(v), []) if v.availability() == Availability::Test => {
                self.test_value(v, span).unwrap_or_else(|| self.error_ty())
            }
            (Res::PreludeValue(V::Timeout), []) => {
                self.mismatch(span, "a value", "the `Timeout` arm of a reconcile block");
                self.error_ty()
            }
            // `Receipt`, `Abort`, `Probe`, `Outcome` as values: evidence is abstract.
            (Res::PreludeType(t), []) => {
                self.evidence_error(span, t.as_str());
                self.error_ty()
            }
            (Res::Currency(_), []) => self.intern(Ty::Currency),
            _ => self.error_ty(),
        }
    }

    fn variant_value(&mut self, variant: DefId, expected: Option<TyId>) -> TyId {
        let Some((parent, n, payload)) = self.variants.get(&variant).cloned() else {
            return self.error_ty();
        };
        let args = self.enum_args(parent, n, expected);
        let ty = self.intern(Ty::Enum(parent, args.clone()));
        if payload.is_empty() {
            ty
        } else {
            let params = payload.iter().map(|&f| self.tcx.subst(f, &args)).collect();
            self.intern(Ty::Fn {
                params,
                ret: ty,
                effects: Vec::new(),
            })
        }
    }

    fn enum_args(&mut self, parent: DefId, n: usize, expected: Option<TyId>) -> Vec<TyId> {
        match expected.map(|t| self.tcx.get(t).clone()) {
            Some(Ty::Enum(d, args)) if d == parent => args,
            _ => (0..n).map(|_| self.inf.ty_var(self.tcx)).collect(),
        }
    }

    // --- calls ------------------------------------------------------------------------------

    pub(crate) fn call(
        &mut self,
        bx: &mut Bx<'p>,
        callee: ExprId,
        args: &[Arg],
        span: Span,
        expected: Option<TyId>,
    ) -> TyId {
        let (res, tail) = match &bx.b.exprs[callee].kind {
            ExprKind::Path { res, tail } => (*res, tail.clone()),
            _ => (Res::Err, Vec::new()),
        };
        let path_callee = matches!(bx.b.exprs[callee].kind, ExprKind::Path { .. });
        let err = self.error_ty();
        let result = match (res, tail.as_slice()) {
            _ if !path_callee => None,
            (Res::Def(d), []) if self.is_callable(d) => {
                let name = self.p.text(self.p.defs[d].name.symbol).to_owned();
                let sig = self.sigs.get(&d).cloned();
                Some(match sig {
                    Some(sig) => {
                        let (params, ret) = self.instantiate(&sig);
                        let names = self.param_names(d);
                        self.call_fn(bx, &name, &names, span, args, &params);
                        ret
                    }
                    None => err,
                })
            }
            (Res::Def(d), []) if matches!(self.p.defs[d].kind, DefKind::Variant { .. }) => {
                Some(self.call_variant(bx, d, args, span, expected))
            }
            (Res::Def(d), [op]) if matches!(self.p.defs[d].kind, DefKind::Rail { .. }) => {
                Some(self.rail_call(bx, d, *op, args, span))
            }
            (Res::PreludeType(t @ (PreludeType::IdemKey | PreludeType::Merchant)), [f]) => {
                // `IdemKey::from`, `Merchant::find` (ADR-0052): `@static` members.
                let receiver = match t {
                    PreludeType::Merchant => Ty::Handle(nolos_types::Handle::Merchant),
                    _ => Ty::IdemKey,
                };
                let name = self.p.text(f.symbol).to_owned();
                let method = self
                    .receiver_block(&receiver)
                    .and_then(|(block, env)| block.methods.get(&name).map(|m| (m, env)))
                    .filter(|(m, _)| m.receiver == SigReceiver::Static);
                Some(match method {
                    Some((m, mut env)) => {
                        let what = format!("{}::{name}", t.as_str());
                        self.call_signature(bx, &what, m, &mut env, args, span)
                    }
                    None => {
                        self.no_member(f.span, &name, t.as_str());
                        err
                    }
                })
            }
            (Res::PreludeValue(v), []) => self.call_prelude(bx, v, args, span, expected),
            (Res::PreludeType(t), []) => {
                self.evidence_error(bx.b.exprs[callee].span, t.as_str());
                for a in args {
                    self.infer(bx, a.value, None);
                }
                Some(err)
            }
            (
                Res::BuiltinValue {
                    package: "fx",
                    name: "quote",
                },
                [],
            ) => Some(self.fx_quote(bx, args, span)),
            (Res::Err, _) => {
                for a in args {
                    self.infer(bx, a.value, None);
                }
                Some(err)
            }
            _ => None,
        };
        if let Some(ty) = result {
            bx.types.exprs.insert(callee, err);
            return ty;
        }
        // A function value.
        let f = self.infer(bx, callee, None);
        let f = self.resolve(f);
        match self.tcx.get(f).clone() {
            Ty::Fn { params, ret, .. } => {
                self.call_fn(bx, "this function", &[], span, args, &params);
                ret
            }
            Ty::Error => {
                for a in args {
                    self.infer(bx, a.value, None);
                }
                err
            }
            _ => {
                let found = self.show(f);
                self.mismatch(bx.b.exprs[callee].span, "a function", &found);
                for a in args {
                    self.infer(bx, a.value, None);
                }
                err
            }
        }
    }

    /// Positional arguments against parameter types; flows and fns take no named arguments.
    /// `names` are the parameters' names, for diagnostics.
    fn call_fn(
        &mut self,
        bx: &mut Bx<'p>,
        name: &str,
        names: &[String],
        span: Span,
        args: &[Arg],
        params: &[TyId],
    ) {
        let ps: Vec<P> = (0..params.len())
            .map(|i| P::pos(names.get(i).map_or("argument", String::as_str)))
            .collect();
        let slots = self.bind_args(bx, name, span, args, &ps);
        for (slot, &t) in slots.into_iter().zip(params) {
            self.arg(bx, slot, t);
        }
    }

    fn call_variant(
        &mut self,
        bx: &mut Bx<'p>,
        d: DefId,
        args: &[Arg],
        span: Span,
        expected: Option<TyId>,
    ) -> TyId {
        let Some((parent, n, payload)) = self.variants.get(&d).cloned() else {
            return self.error_ty();
        };
        let enum_args = self.enum_args(parent, n, expected);
        let params: Vec<TyId> = payload
            .iter()
            .map(|&f| self.tcx.subst(f, &enum_args))
            .collect();
        let name = self.p.text(self.p.defs[d].name.symbol).to_owned();
        self.call_fn(bx, &name, &[], span, args, &params);
        self.intern(Ty::Enum(parent, enum_args))
    }

    fn call_prelude(
        &mut self,
        bx: &mut Bx<'p>,
        v: V,
        args: &[Arg],
        span: Span,
        expected: Option<TyId>,
    ) -> Option<TyId> {
        let expected = expected.map(|t| self.tcx.get(t).clone());
        Some(match v {
            V::Ok | V::Err => {
                let (a, b) = match expected {
                    Some(Ty::Result(a, b)) => (a, b),
                    _ => (self.inf.ty_var(self.tcx), self.inf.ty_var(self.tcx)),
                };
                let s = self.bind_args(bx, v.as_str(), span, args, &[P::pos("value")]);
                self.arg(bx, s[0], if v == V::Ok { a } else { b });
                self.intern(Ty::Result(a, b))
            }
            V::Some => {
                let a = match expected {
                    Some(Ty::Option(a)) => a,
                    _ => self.inf.ty_var(self.tcx),
                };
                let s = self.bind_args(bx, "Some", span, args, &[P::pos("value")]);
                self.arg(bx, s[0], a);
                self.intern(Ty::Option(a))
            }
            V::Committed | V::Aborted | V::Unknown => {
                self.outcome_value(bx, v, args, span, expected)
            }
            V::Split => self.split(bx, args, span),
            V::Convert | V::Sum | V::Sms | V::Assert => {
                let prelude = self.prelude;
                let m = prelude.fns.get(v.as_str())?;
                self.call_signature(bx, v.as_str(), m, &mut Env::default(), args, span)
            }
            _ if v.availability() == Availability::Test => self.test_call(bx, v, args, span)?,
            _ => return None,
        })
    }

    /// `R::op(…)` on rail binding `rail`, typed from the loaded adapter (ADR-0037), and
    /// `R::expect`.
    fn rail_call(
        &mut self,
        bx: &mut Bx<'p>,
        rail: DefId,
        op: Name,
        args: &[Arg],
        span: Span,
    ) -> TyId {
        let op_text = self.p.text(op.symbol).to_owned();
        let rail_name = self.p.text(self.p.defs[rail].name.symbol).to_owned();
        let adapter = match &self.p.defs[rail].kind {
            DefKind::Rail {
                adapter: Res::Adapter { name, .. },
                ..
            } => *name,
            _ => {
                for a in args {
                    self.infer(bx, a.value, None);
                }
                return self.error_ty();
            }
        };
        let what = format!("{rail_name}::{op_text}");
        if op_text == "status" {
            return self.rail_status(bx, rail, &what, args, span);
        }
        if op_text == "expect" {
            let s = self.bind_args(
                bx,
                &what,
                span,
                args,
                &[P::pos("amount"), P::named("expires")],
            );
            let c = self.hold_amount(bx, s[0]);
            self.duration(bx, s[1]);
            let h = self.inf.rigid();
            return self.intern(Ty::Collection(rail, c, h));
        }
        let Some(def) = adapter_op(self.p, adapter, &op_text) else {
            self.no_member(
                op.span,
                &op_text,
                &format!("rail `{rail_name}` ({adapter})"),
            );
            for a in args {
                self.infer(bx, a.value, None);
            }
            return self.error_ty();
        };
        let custody = def.custody;
        let params: Vec<P> = def
            .params
            .iter()
            .map(|p| P {
                key: p.ty == ParamTy::IdemKey,
                ..P::pos(&p.name)
            })
            .collect();
        let s = self.bind_args(bx, &what, span, args, &params);
        let c = self.inf.cur_var();
        let h = self.inf.hold_var();
        let hold = match custody {
            Custody::Outbound => self.intern(Ty::Hold(c, h)),
            Custody::Internal => self.intern(Ty::Collection(rail, c, h)),
        };
        // A collection of another binding is N0308 (ADR-0023), not a plain mismatch.
        let found = s[0].map(|e| {
            let t = self.infer(bx, e, None);
            (e, self.resolve(t))
        });
        let other_rail = match found {
            Some((e, t)) if custody == Custody::Internal => match self.tcx.get(t) {
                Ty::Collection(r2, ..) if *r2 != rail => Some((e, *r2)),
                _ => None,
            },
            _ => None,
        };
        if let Some((e, r2)) = other_rail {
            let x = match &bx.b.exprs[e].kind {
                ExprKind::Path {
                    res: Res::Local(l), ..
                } => self.p.text(bx.b.locals[*l].name.symbol).to_owned(),
                _ => "this collection".to_owned(),
            };
            let r1 = self.p.text(self.p.defs[r2].name.symbol).to_owned();
            self.error(
                codes::N0308,
                bx.b.exprs[e].span,
                format!("collection `{x}` belongs to rail `{r1}`, not `{rail_name}`"),
                "expected on another rail",
                format!(
                    "a collection is debited through the binding that created it: call \
                     `{r1}::{op_text}`, or create it with `{rail_name}::expect` (ADR-0023)"
                ),
            );
        } else if let Some((e, t)) = found {
            self.expect(bx.b.exprs[e].span, hold, t);
        }
        // The loader puts the hold first, so the rest are plain values.
        for (p, slot) in def.params.iter().zip(&s).skip(1) {
            let t = match p.ty {
                ParamTy::Msisdn => Ty::Msisdn,
                ParamTy::IdemKey => Ty::IdemKey,
                ParamTy::String => Ty::String,
                ParamTy::Int => Ty::Int,
                ParamTy::Bool => Ty::Bool,
                ParamTy::Reason => Ty::Reason,
                ParamTy::Hold | ParamTy::Collection => Ty::Error,
            };
            let t = self.intern(t);
            self.arg(bx, *slot, t);
        }
        let h = self.inf.hold(h);
        self.hold_rails.insert(h, rail);
        self.intern(Ty::HoldOutcome(h))
    }

    /// `R::status(p)`: `p.status()` on the probe's own binding, and N0207 on another
    /// (ADR-0024, ADR-0032).
    fn rail_status(
        &mut self,
        bx: &mut Bx<'p>,
        rail: DefId,
        what: &str,
        args: &[Arg],
        span: Span,
    ) -> TyId {
        let s = self.bind_args(bx, what, span, args, &[P::pos("probe")]);
        let Some(e) = s[0] else {
            return self.error_ty();
        };
        let t = self.synth_arg(bx, s[0]);
        let espan = bx.b.exprs[e].span;
        match self.tcx.get(t).clone() {
            Ty::HoldProbe(h) => {
                let h = self.inf.hold(h);
                if let Some(&issued) = self.hold_rails.get(&h) {
                    if issued != rail {
                        let (a, b) = (
                            self.p.text(self.p.defs[issued].name.symbol).to_owned(),
                            self.p.text(self.p.defs[rail].name.symbol).to_owned(),
                        );
                        self.error(
                            codes::N0207,
                            espan,
                            format!("probe from rail `{a}` used with `{b}::status`"),
                            "asked through another binding",
                            "a probe carries its rail binding: write `p.status()` (ADR-0024)"
                                .to_owned(),
                        );
                    }
                }
                self.intern(Ty::HoldOutcome(h))
            }
            Ty::Error => t,
            _ => {
                let found = self.show(t);
                self.mismatch(espan, "a probe from a rail operation", &found);
                self.error_ty()
            }
        }
    }

    /// The parameter names of flow or fn `d`.
    fn param_names(&self, d: DefId) -> Vec<String> {
        match &self.p.defs[d].kind {
            DefKind::Flow(sig) | DefKind::Fn(sig) => {
                let body = &self.p.bodies[sig.body];
                body.params
                    .iter()
                    .map(|&l| self.p.text(body.locals[l].name.symbol).to_owned())
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    pub(crate) fn no_member(&mut self, span: Span, name: &str, on: &str) {
        self.error(
            codes::N0313,
            span,
            format!("no method, field or operation `{name}` on {on}"),
            "unknown here",
            "see the standard signatures in `01` §3.6".to_owned(),
        );
    }

    // --- `?` --------------------------------------------------------------------------------

    /// `e?` (`01` §4): a `Result` propagates `Err(e)` or `Err(e.reason)`; a plain `Outcome`
    /// propagates `Aborted(why)` as `Err(why)`.
    pub(crate) fn try_op(&mut self, bx: &mut Bx<'p>, e: ExprId, span: Span) -> TyId {
        let t = self.infer(bx, e, None);
        let t = self.resolve(t);
        if bx.defer_depth > 0 {
            self.exit_in_defer(span, "`?`");
            return match self.tcx.get(t).clone() {
                Ty::Result(ok, _) | Ty::Outcome(ok) => ok,
                _ => self.error_ty(),
            };
        }
        let ret = self.resolve(bx.ret);
        let ret_err = match self.tcx.get(ret).clone() {
            Ty::Result(_, err) => Some(err),
            Ty::Error => return self.error_ty(),
            _ => None,
        };
        let (ok, err) = match self.tcx.get(t).clone() {
            Ty::Result(ok, err) => (ok, err),
            Ty::Outcome(ok) => (ok, self.intern(Ty::Reason)),
            // `?` on a hold-bound outcome is N0205, and on a plain one N0203: both are
            // reported by the exhaustiveness check (ADR-0032).
            Ty::HoldOutcome(_) | Ty::Error => return self.error_ty(),
            _ => {
                let found = self.show(t);
                self.mismatch(bx.b.exprs[e].span, "a Result or an Outcome", &found);
                return self.error_ty();
            }
        };
        let Some(ret_err) = ret_err else {
            let found = self.show(ret);
            self.error(
                codes::N0312,
                span,
                format!("`?` needs the function to return a `Result`, but it returns `{found}`"),
                "`?` used here",
                "declare `-> Result<T, Reason>`, or handle the error with `match`".to_owned(),
            );
            return ok;
        };
        let reason = self.intern(Ty::Reason);
        let ret_err = self.resolve(ret_err);
        let err = self.resolve(err);
        let has_reason = matches!(self.tcx.get(err), Ty::Insufficient | Ty::Abort(_));
        if ret_err == reason && has_reason {
            return ok;
        }
        if self.inf.unify(self.tcx, ret_err, err).is_err() {
            let (want, found) = (self.show(ret_err), self.show(err));
            self.error(
                codes::N0312,
                span,
                format!(
                    "`?` cannot propagate `{found}` from a function returning `Result<_, {want}>`"
                ),
                "error type differs",
                "`?` propagates `Err(e)` when the error types agree, or `Err(e.reason)` into a \
                 `Result<_, Reason>` (`01` §4)"
                    .to_owned(),
            );
        }
        ok
    }
}
