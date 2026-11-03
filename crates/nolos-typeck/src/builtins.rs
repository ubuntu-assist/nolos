//! Paths, calls, methods and fields: the standard signatures of `01` §3.6 (ADR-0027), the
//! built-in rail adapter table, and `?`.

use nolos_diagnostics::codes;
use nolos_hir::{
    Arg, Availability, DefId, DefKind, ExprId, ExprKind, Name, PreludeType, PreludeValue as V, Res,
};
use nolos_span::Span;
use nolos_types::{Cur, CurrencyCode, Handle, Kind, Ty, TyId};

use crate::expr::Bx;
use crate::Checker;

/// A parameter of a built-in: positional or named-only, required or not.
#[derive(Clone, Debug)]
pub(crate) struct P {
    name: String,
    named: bool,
    required: bool,
}

impl P {
    pub(crate) fn pos(name: &str) -> P {
        P {
            name: name.to_owned(),
            named: false,
            required: true,
        }
    }

    pub(crate) fn named(name: &str) -> P {
        P {
            name: name.to_owned(),
            named: true,
            required: true,
        }
    }

    pub(crate) fn optional(name: &str) -> P {
        P {
            name: name.to_owned(),
            named: true,
            required: false,
        }
    }
}

/// The operations of the built-in adapters (`08` §1), until the M4 loader reads them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Custody {
    Outbound,
    Internal,
}

fn adapter_op(adapter: &str, op: &str) -> Option<Custody> {
    match (adapter, op) {
        ("GsmaMM_v1_2", "debit") => Some(Custody::Internal),
        ("GsmaMM_v1_2", "credit") => Some(Custody::Outbound),
        ("Mojaloop_FSPIOP_v1_1", "transfer") => Some(Custody::Outbound),
        _ => None,
    }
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
                if p.name == "round" {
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

    /// `Amount<C, default_scale(C)>` for a fresh or given currency.
    pub(crate) fn default_amount(&mut self, c: Cur) -> TyId {
        let s = self
            .default_scale(c)
            .unwrap_or_else(|| self.inf.scale_var());
        self.intern(Ty::Amount(c, s))
    }

    pub(crate) fn default_money(&mut self, c: Cur) -> TyId {
        let s = self
            .default_scale(c)
            .unwrap_or_else(|| self.inf.scale_var());
        self.intern(Ty::Money(c, s))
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
        expected: Option<TyId>,
    ) -> TyId {
        match (res, tail) {
            (Res::Local(l), []) => bx
                .types
                .locals
                .get(l)
                .copied()
                .unwrap_or_else(|| self.error_ty()),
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
                // A rail binding alone is only an argument of the test prelude (unchecked).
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
            (Res::PreludeValue(v), _) if v.availability() == Availability::Test => {
                bx.used_test_prelude = true;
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
            (Res::PreludeType(PreludeType::IdemKey), [f]) => {
                let name = self.p.text(f.symbol).to_owned();
                Some(match name.as_str() {
                    "new" => {
                        self.bind_args(bx, "IdemKey::new", span, args, &[]);
                        self.intern(Ty::IdemKey)
                    }
                    "from" => {
                        let s = self.bind_args(bx, "IdemKey::from", span, args, &[P::pos("id")]);
                        self.copy_arg(bx, s[0]);
                        self.intern(Ty::IdemKey)
                    }
                    _ => {
                        self.no_member(f.span, &name, "IdemKey");
                        err
                    }
                })
            }
            (Res::PreludeValue(v), []) => self.call_prelude(bx, v, args, span, expected),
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
            V::Split => self.split(bx, args, span),
            V::Convert => self.convert(bx, args, span),
            V::Sum => {
                let s = self.bind_args(bx, "sum", span, args, &[P::pos("amounts")]);
                let c = self.inf.cur_var();
                let sc = self.inf.scale_var();
                let a = self.intern(Ty::Amount(c, sc));
                let list = self.intern(Ty::List(a));
                self.arg(bx, s[0], list);
                a
            }
            V::Sms => {
                let s = self.bind_args(bx, "sms", span, args, &[P::pos("to"), P::pos("text")]);
                let (m, t) = (self.intern(Ty::Msisdn), self.intern(Ty::String));
                self.arg(bx, s[0], m);
                self.arg(bx, s[1], t);
                self.unit()
            }
            V::Assert => {
                let s = self.bind_args(bx, "assert", span, args, &[P::pos("condition")]);
                let b = self.intern(Ty::Bool);
                self.arg(bx, s[0], b);
                self.unit()
            }
            _ if v.availability() == Availability::Test => {
                bx.used_test_prelude = true;
                for a in args {
                    self.infer(bx, a.value, None);
                }
                self.error_ty()
            }
            _ => return None,
        })
    }

    /// `split(m, [parts], round = R)`: one `Money` per part, then the `Remainder` (`01` §3.3).
    fn split(&mut self, bx: &mut Bx<'p>, args: &[Arg], span: Span) -> TyId {
        let s = self.bind_args(
            bx,
            "split",
            span,
            args,
            &[P::pos("money"), P::pos("parts"), P::optional("round")],
        );
        let m = self.synth_arg(bx, s[0]);
        let (c, sc) = match self.tcx.get(m).clone() {
            Ty::Money(c, sc) => (c, sc),
            Ty::Error => return self.error_ty(),
            _ => {
                let found = self.show(m);
                if let Some(e) = s[0] {
                    self.mismatch(bx.b.exprs[e].span, "Money<C, S>", &found);
                }
                return self.error_ty();
            }
        };
        let amount = self.intern(Ty::Amount(c, sc));
        let money = self.intern(Ty::Money(c, sc));
        self.round_arg(bx, s[2]);
        let Some(parts) = s[1] else {
            return self.error_ty();
        };
        let elems = match &bx.b.exprs[parts].kind {
            ExprKind::List(es) => es.clone(),
            _ => {
                self.infer(bx, parts, None);
                self.cannot_infer(bx.b.exprs[parts].span, "the number of parts");
                return self.error_ty();
            }
        };
        let mut percent = false;
        for &e in &elems {
            let t = self.infer(bx, e, Some(amount));
            let t = self.resolve(t);
            if matches!(self.tcx.get(t), Ty::Percent) {
                percent = true;
            } else {
                self.expect(bx.b.exprs[e].span, amount, t);
            }
        }
        let list_ty = self.intern(Ty::List(amount));
        bx.types.exprs.insert(parts, list_ty);
        if percent && s[2].is_none() {
            self.error(
                codes::N0304,
                bx.b.exprs[parts].span,
                "rounding mode required: a percentage part can lose precision".to_owned(),
                "a `Percent` part",
                "add `round = up`, `down`, `half_up` or `half_even` (`01` §3.3, ADR-0024)"
                    .to_owned(),
            );
        }
        let mut out = vec![money; elems.len()];
        out.push(self.intern(Ty::Remainder(c)));
        self.intern(Ty::Tuple(out))
    }

    /// `convert(m, quote, round = R)` (`01` §3.3, ADR-0024, ADR-0025).
    fn convert(&mut self, bx: &mut Bx<'p>, args: &[Arg], span: Span) -> TyId {
        let s = self.bind_args(
            bx,
            "convert",
            span,
            args,
            &[P::pos("money"), P::pos("quote"), P::named("round")],
        );
        let (c1, s1, c2) = (self.inf.cur_var(), self.inf.scale_var(), self.inf.cur_var());
        let money = self.intern(Ty::Money(c1, s1));
        let quote = self.intern(Ty::Quote(c1, c2));
        self.arg(bx, s[0], money);
        self.arg(bx, s[1], quote);
        self.round_arg(bx, s[2]);
        let out = self.default_money(c2);
        let ins = self.intern(Ty::Insufficient);
        let ok = self.intern(Ty::Tuple(vec![out, money]));
        let err = self.intern(Ty::Tuple(vec![ins, money]));
        self.intern(Ty::Result(ok, err))
    }

    /// `fx::quote(FROM, TO, valid = D, max = a)`: the currencies are codes, so they can become
    /// type-level constants.
    fn fx_quote(&mut self, bx: &mut Bx<'p>, args: &[Arg], span: Span) -> TyId {
        let s = self.bind_args(
            bx,
            "fx::quote",
            span,
            args,
            &[
                P::pos("from"),
                P::pos("to"),
                P::named("valid"),
                P::named("max"),
            ],
        );
        let mut curs = [self.inf.cur_var(), self.inf.cur_var()];
        for (i, slot) in s[..2].iter().enumerate() {
            let Some(e) = *slot else { continue };
            let code = match &bx.b.exprs[e].kind {
                ExprKind::Path {
                    res: Res::Currency(sym),
                    tail,
                } if tail.is_empty() => CurrencyCode::new(self.p.text(*sym), self.currencies),
                _ => None,
            };
            let ty = self.infer(bx, e, None);
            match code {
                Some(code) => curs[i] = Cur::Const(code),
                None => {
                    let found = self.show(ty);
                    self.mismatch(bx.b.exprs[e].span, "a currency code, e.g. `USD`", &found);
                }
            }
        }
        self.duration(bx, s[2]);
        let sc = self.inf.scale_var();
        let max = self.intern(Ty::Amount(curs[0], sc));
        self.arg(bx, s[3], max);
        let q = self.intern(Ty::Quote(curs[0], curs[1]));
        self.intern(Ty::Outcome(q))
    }

    /// `R::op(…)` on rail binding `rail` (decision 9's adapter table), and `R::expect`.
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
            } => *name,
            _ => {
                for a in args {
                    self.infer(bx, a.value, None);
                }
                return self.error_ty();
            }
        };
        let what = format!("{rail_name}::{op_text}");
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
        let Some(custody) = adapter_op(adapter, &op_text) else {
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
        let s = self.bind_args(
            bx,
            &what,
            span,
            args,
            &[P::pos("hold"), P::pos("counterparty"), P::pos("key")],
        );
        let c = self.inf.cur_var();
        let h = self.inf.hold_var();
        let hold = match custody {
            Custody::Outbound => self.intern(Ty::Hold(c, h)),
            Custody::Internal => self.intern(Ty::Collection(rail, c, h)),
        };
        self.arg(bx, s[0], hold);
        let (m, k) = (self.intern(Ty::Msisdn), self.intern(Ty::IdemKey));
        self.arg(bx, s[1], m);
        self.arg(bx, s[2], k);
        self.intern(Ty::HoldOutcome(h))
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
        let ret = self.resolve(bx.ret);
        let ret_err = match self.tcx.get(ret).clone() {
            Ty::Result(_, err) => Some(err),
            Ty::Error => return self.error_ty(),
            _ => None,
        };
        let (ok, err) = match self.tcx.get(t).clone() {
            Ty::Result(ok, err) => (ok, err),
            Ty::Outcome(ok) => (ok, self.intern(Ty::Reason)),
            // `?` on a hold-bound outcome is N0205, reported by the exhaustiveness check.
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
