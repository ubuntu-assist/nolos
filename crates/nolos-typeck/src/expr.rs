//! Bodies: statements, expressions and patterns, checked against an expected type where one
//! is known and synthesised otherwise (`03` §2.2).

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_hir::{
    Arm, Block, BlockId, Body, BodyId, DefId, DefKind, ExprId, ExprKind, LocalId, PatId, PatKind,
    PreludeValue as V, Res, StmtKind, StrPart,
};
use nolos_span::Span;
use nolos_types::{Kind, Ty, TyId};

use crate::lower::Holds;
use crate::{BodyTypes, Checker};

/// The state of the body being checked.
pub(crate) struct Bx<'p> {
    pub(crate) b: &'p Body,
    /// The declared result type.
    pub(crate) ret: TyId,
    /// Whether a test-prelude value was used, for the N0006 note.
    pub(crate) used_test_prelude: bool,
    /// The pattern of the reconcile arm being checked: the only place for `Timeout`.
    pub(crate) reconcile_arm: Option<PatId>,
    /// How many `defer` arms enclose this point (N0316).
    pub(crate) defer_depth: u32,
    /// The parameter of the innermost lambda: a local older than it is a capture.
    pub(crate) lambda_param: Option<LocalId>,
    /// The locals lambdas capture, first use only, checked once all types are known (N0317).
    pub(crate) captures: Vec<(LocalId, Span)>,
    pub(crate) types: BodyTypes,
}

impl<'p> Checker<'p> {
    pub(crate) fn body(&mut self, owner: DefId, id: BodyId) {
        let p = self.p;
        let b = &p.bodies[id];
        let Some(sig) = self.sigs.get(&owner).cloned() else {
            return;
        };
        // Inside the body, result holds are flexible; callers get fresh rigid names.
        let mut map: Vec<_> = Vec::new();
        for &h in &sig.holds_out {
            map.push((h, self.inf.hold_var()));
        }
        let ret = self.map_holds(sig.ret, &mut |h| {
            map.iter().find(|(a, _)| *a == h).map_or(h, |(_, v)| *v)
        });
        let mut bx = Bx {
            b,
            ret,
            used_test_prelude: false,
            reconcile_arm: None,
            defer_depth: 0,
            lambda_param: None,
            captures: Vec::new(),
            types: BodyTypes::default(),
        };
        for (&local, &ty) in b.params.iter().zip(&sig.params) {
            bx.types.locals.insert(local, ty);
        }
        let found = self.block(&mut bx, b.root, Some(ret));
        let span = b.blocks[b.root].span;
        self.expect_at_tail(&bx, b.root, span, ret, found);
        self.check_captures(&bx);
        if bx.used_test_prelude {
            let name = p.text(p.defs[owner].name.symbol).to_owned();
            self.out.diagnostics.push(Diagnostic::note(
                codes::N0006,
                format!("the test prelude in `{name}` is not type-checked until M4"),
                Label::new(
                    p.defs[owner].name.span,
                    "uses `simulate`, `ledger` or fixtures",
                ),
                "expressions typed through the test prelude are not checked until the simulator \
                 milestone M4 (ADR-0027); until then, type errors in them are not reported",
            ));
        }
        // Store fully resolved types.
        let mut types = std::mem::take(&mut bx.types);
        for (_, t) in types.exprs.iter_mut() {
            *t = self.resolve(*t);
        }
        for (_, t) in types.pats.iter_mut() {
            *t = self.resolve(*t);
        }
        for (_, t) in types.locals.iter_mut() {
            *t = self.resolve(*t);
        }
        self.out.bodies.insert(id, types);
    }

    /// Unifies a block's type with its expected type, pointing at the tail if there is one.
    fn expect_at_tail(
        &mut self,
        bx: &Bx<'_>,
        block: BlockId,
        span: Span,
        expected: TyId,
        found: TyId,
    ) {
        let b: &Block = &bx.b.blocks[block];
        let at = b.tail.map_or(span, |t| bx.b.exprs[t].span);
        self.expect(at, expected, found);
    }

    pub(crate) fn block(&mut self, bx: &mut Bx<'p>, id: BlockId, expected: Option<TyId>) -> TyId {
        let block = &bx.b.blocks[id];
        for &s in &block.stmts {
            let stmt = &bx.b.stmts[s];
            match &stmt.kind {
                StmtKind::Let { pat, ty, init } => {
                    let declared = ty.map(|t| self.lower(t, Holds::Var, &[], &mut Vec::new()));
                    let t = match declared {
                        Some(d) => self.check(bx, *init, d),
                        None => self.infer(bx, *init, None),
                    };
                    self.pat(bx, *pat, t);
                }
                StmtKind::For { pat, iter, body } => {
                    let t = self.infer(bx, *iter, None);
                    let t = self.inf.shallow(self.tcx, t);
                    let elem = match self.tcx.get(t).clone() {
                        Ty::List(elem) => self.unpack(elem),
                        Ty::Error => t,
                        _ => {
                            let found = self.show(t);
                            self.mismatch(bx.b.exprs[*iter].span, "a list", &found);
                            self.error_ty()
                        }
                    };
                    self.pat(bx, *pat, elem);
                    self.block(bx, *body, None);
                }
                StmtKind::Return(value) => {
                    if bx.defer_depth > 0 {
                        self.exit_in_defer(stmt.span, "`return`");
                        if let Some(v) = value {
                            self.infer(bx, *v, None);
                        }
                        continue;
                    }
                    let ret = bx.ret;
                    match value {
                        Some(v) => {
                            self.check(bx, *v, ret);
                        }
                        None => {
                            let unit = self.unit();
                            self.expect(stmt.span, ret, unit);
                        }
                    }
                }
                StmtKind::Expr(e) => {
                    self.infer(bx, *e, None);
                }
                StmtKind::Error => {}
            }
        }
        let diverges = block
            .stmts
            .last()
            .is_some_and(|&s| matches!(bx.b.stmts[s].kind, StmtKind::Return(_)));
        match block.tail {
            Some(t) => self.infer(bx, t, expected),
            // A block that ends in `return` never produces a value, so it fits any type.
            None if diverges => self.inf.ty_var(self.tcx),
            None => self.unit(),
        }
    }

    /// Checks `id` against `expected`, reporting a mismatch at its span.
    pub(crate) fn check(&mut self, bx: &mut Bx<'p>, id: ExprId, expected: TyId) -> TyId {
        let found = self.infer(bx, id, Some(expected));
        self.expect(bx.b.exprs[id].span, expected, found);
        found
    }

    /// The type of `id`. `expected` guides lambdas, empty lists, constructors and literals; the
    /// caller still unifies the result with it.
    pub(crate) fn infer(&mut self, bx: &mut Bx<'p>, id: ExprId, expected: Option<TyId>) -> TyId {
        let ty = self.infer_inner(bx, id, expected);
        bx.types.exprs.insert(id, ty);
        ty
    }

    fn infer_inner(&mut self, bx: &mut Bx<'p>, id: ExprId, expected: Option<TyId>) -> TyId {
        let expr = &bx.b.exprs[id];
        let span = expr.span;
        let expected = expected.map(|t| self.inf.shallow(self.tcx, t));
        match &expr.kind {
            ExprKind::Lit(lit) => {
                let t = self.literal(lit);
                self.bare_number(span, t, expected)
            }
            ExprKind::Str(parts) => {
                for part in parts {
                    if let StrPart::Interp(e) = part {
                        let t = self.infer(bx, *e, None);
                        self.interpolated(bx.b.exprs[*e].span, t);
                    }
                }
                // A string literal also checks against `Reason` (ADR-0027 decision 2).
                match expected.map(|t| self.tcx.get(t).clone()) {
                    Some(Ty::Reason) => self.intern(Ty::Reason),
                    _ => self.intern(Ty::String),
                }
            }
            ExprKind::Path { res, tail } => self.path_value(bx, *res, tail, span, expected),
            ExprKind::Call { callee, args } => self.call(bx, *callee, args, span, expected),
            ExprKind::Method {
                receiver,
                method,
                args,
            } => self.method(bx, id, *receiver, *method, args, span),
            ExprKind::Field { base, field } => self.field(bx, id, *base, *field),
            ExprKind::Binary { op, lhs, rhs } => self.binary(bx, *op, *lhs, *rhs, span),
            ExprKind::Unary { op, operand } => self.unary(bx, *op, *operand, span),
            ExprKind::Try(e) => self.try_op(bx, *e, span),
            ExprKind::Tuple(es) => {
                let hints: Vec<Option<TyId>> = match expected.map(|t| self.tcx.get(t).clone()) {
                    Some(Ty::Tuple(ts)) if ts.len() == es.len() => {
                        ts.into_iter().map(Some).collect()
                    }
                    _ => vec![None; es.len()],
                };
                let tys = es
                    .iter()
                    .zip(hints)
                    .map(|(&e, h)| match h {
                        Some(h) => self.check(bx, e, h),
                        None => self.infer(bx, e, None),
                    })
                    .collect();
                self.intern(Ty::Tuple(tys))
            }
            ExprKind::List(es) => {
                let elem = match expected.map(|t| self.tcx.get(t).clone()) {
                    Some(Ty::List(t)) => Some(t),
                    _ => None,
                };
                let elem = match (elem, es.first()) {
                    (Some(t), _) => t,
                    (None, Some(&first)) => self.infer(bx, first, None),
                    (None, None) => {
                        self.cannot_infer(span, "this empty list");
                        return self.error_ty();
                    }
                };
                for &e in es {
                    self.check(bx, e, elem);
                }
                self.intern(Ty::List(elem))
            }
            ExprKind::Block(b) => self.block(bx, *b, expected),
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => {
                let bool_ty = self.intern(Ty::Bool);
                self.check(bx, *cond, bool_ty);
                match otherwise {
                    Some(e) => {
                        let t = self.block(bx, *then, expected);
                        let e_span = bx.b.exprs[*e].span;
                        let other = self.infer(bx, *e, Some(t));
                        self.expect(e_span, t, other);
                        t
                    }
                    None => {
                        let unit = self.unit();
                        let t = self.block(bx, *then, Some(unit));
                        let bspan = bx.b.blocks[*then].span;
                        self.expect_at_tail(bx, *then, bspan, unit, t);
                        unit
                    }
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let s = self.infer(bx, *scrutinee, None);
                self.arms(bx, arms, s, expected)
            }
            ExprKind::Lambda { param, body } => {
                let shape = expected.map(|t| self.tcx.get(t).clone());
                let enclosing = bx.lambda_param.replace(*param);
                let ty = match shape {
                    Some(Ty::Fn { params, ret, .. }) if params.len() == 1 => {
                        bx.types.locals.insert(*param, params[0]);
                        self.check(bx, *body, ret);
                        expected.unwrap_or(ret)
                    }
                    _ => {
                        self.cannot_infer(span, "this lambda");
                        let err = self.error_ty();
                        bx.types.locals.insert(*param, err);
                        self.infer(bx, *body, None);
                        err
                    }
                };
                bx.lambda_param = enclosing;
                ty
            }
            ExprKind::Escalate { value, evidence } => {
                let v = self.infer(bx, *value, None);
                if let Some(e) = evidence {
                    let et = self.infer(bx, *e, None);
                    let espan = bx.b.exprs[*e].span;
                    self.same_hold(espan, v, et);
                }
                self.unit()
            }
            ExprKind::Defer { probe, args, arms } => self.defer(bx, *probe, args, arms, span),
            ExprKind::Error => self.error_ty(),
        }
    }

    /// An interpolated value must be Copy, and never a `Pin`, which N0311 reports first
    /// (ADR-0027 decision 2, ADR-0029).
    fn interpolated(&mut self, span: Span, t: TyId) {
        if self.mentions_pin(t) {
            self.pin_error(span, "interpolated into a string");
            return;
        }
        let t = self.resolve(t);
        if matches!(self.tcx.get(t), Ty::Infer(_)) {
            self.cannot_infer(span, "this interpolated value");
        } else if self.tcx.kind(t) != Kind::Copy {
            let found = self.show(t);
            self.mismatch(span, "a Copy value", &found);
        }
    }

    /// N0316: the flow has already returned when an arm runs (ADR-0029).
    pub(crate) fn exit_in_defer(&mut self, span: Span, what: &str) {
        self.error(
            codes::N0316,
            span,
            format!("{what} cannot be used inside a `defer reconcile` arm"),
            "nothing to return to",
            "an arm runs after the flow has returned, so its result would be lost; settle the \
             hold or `escalate` here instead"
                .to_owned(),
        );
    }

    /// N0317 for each local a lambda captured, now that all types are known. A function type
    /// is Copy, which holds only if no lambda captures a non-Copy value (ADR-0026 (h)).
    fn check_captures(&mut self, bx: &Bx<'_>) {
        for &(local, span) in &bx.captures {
            let Some(&t) = bx.types.locals.get(local) else {
                continue;
            };
            let t = self.resolve(t);
            if self.tcx.kind(t) == Kind::Copy {
                continue;
            }
            let name = self.p.text(bx.b.locals[local].name.symbol).to_owned();
            let shown = self.show(t);
            self.error(
                codes::N0317,
                span,
                format!("a lambda cannot capture `{name}`, which has non-Copy type `{shown}`"),
                "captured here",
                "a function is Copy, so it could use a captured value any number of times; to \
                 use a `@copy` field, bind it to a local before the lambda (e.g. `let a = \
                 hold.amount`); otherwise use a `for` loop"
                    .to_owned(),
            );
        }
    }

    /// N0303 for a bare number where an amount is expected (`01` §3.1).
    pub(crate) fn bare_number(&mut self, span: Span, found: TyId, expected: Option<TyId>) -> TyId {
        let Some(expected) = expected else {
            return found;
        };
        let is_number = matches!(self.tcx.get(found), Ty::Int | Ty::Decimal);
        match self.tcx.get(expected).clone() {
            Ty::Amount(c, _) if is_number => {
                let cur = self.show_cur(c);
                self.error(
                    codes::N0303,
                    span,
                    "a bare number is not money".to_owned(),
                    "a number, not an amount",
                    format!("write the currency: `… {cur}` (`01` §3.1)"),
                );
                expected
            }
            _ => found,
        }
    }

    pub(crate) fn cannot_infer(&mut self, span: Span, what: &str) {
        self.error(
            codes::N0315,
            span,
            format!("the type of {what} cannot be inferred"),
            "type needed here",
            "annotate it, e.g. `let parts: [Amount<XAF, 0>] = []`, or use it where its type is \
             known"
                .to_owned(),
        );
    }

    /// `e` must be evidence for the hold of `v` (N0107).
    pub(crate) fn same_hold(&mut self, span: Span, v: TyId, e: TyId) {
        let (v, e) = (self.resolve(v), self.resolve(e));
        let hold = match self.tcx.get(v) {
            Ty::Hold(_, h) | Ty::Collection(_, _, h) => Some(*h),
            _ => None,
        };
        let ev = match self.tcx.get(e) {
            Ty::Receipt(h) | Ty::Abort(h) | Ty::HoldProbe(h) => Some(*h),
            _ => None,
        };
        if let (Some(h), Some(g)) = (hold, ev) {
            if let Err(clash) = self.inf.unify_hold(h, g) {
                self.clash(span, v, e, clash);
            }
        }
    }

    fn arms(
        &mut self,
        bx: &mut Bx<'p>,
        arms: &[Arm],
        scrutinee: TyId,
        expected: Option<TyId>,
    ) -> TyId {
        let mut result = expected;
        for arm in arms {
            self.pat(bx, arm.pat, scrutinee);
            let span = bx.b.exprs[arm.body].span;
            let t = self.infer(bx, arm.body, result);
            match result {
                Some(r) => {
                    self.expect(span, r, t);
                }
                None => result = Some(t),
            }
        }
        result.unwrap_or_else(|| self.unit())
    }

    fn defer(
        &mut self,
        bx: &mut Bx<'p>,
        probe: ExprId,
        args: &[nolos_hir::Arg],
        arms: &[Arm],
        span: Span,
    ) -> TyId {
        let pt = self.infer(bx, probe, None);
        let pt = self.inf.shallow(self.tcx, pt);
        let outcome = match self.tcx.get(pt).clone() {
            Ty::HoldProbe(h) => self.intern(Ty::HoldOutcome(h)),
            Ty::Probe(t) => self.intern(Ty::Outcome(t)),
            Ty::Error | Ty::Infer(_) => self.error_ty(),
            _ => {
                let found = self.show(pt);
                self.mismatch(bx.b.exprs[probe].span, "Probe", &found);
                self.error_ty()
            }
        };
        let params = [
            crate::builtins::P::named("every"),
            crate::builtins::P::optional("until"),
        ];
        let slots = self.bind_args(bx, "defer reconcile", span, args, &params);
        if let Some(e) = slots[0] {
            let d = self.intern(Ty::Duration);
            self.check(bx, e, d);
        }
        match slots[1] {
            Some(e) => self.duration_or_instant(bx, e),
            None => self.error(
                codes::N0206,
                span,
                "reconcile block needs a finite `until`".to_owned(),
                "this could wait forever",
                "add `until = hold.expiry`, or another finite time: termination of every flow \
                 depends on it (ADR-0023)"
                    .to_owned(),
            ),
        }
        let unit = self.unit();
        bx.defer_depth += 1;
        for arm in arms {
            let enclosing = bx.reconcile_arm.replace(arm.pat);
            self.pat(bx, arm.pat, outcome);
            bx.reconcile_arm = enclosing;
            self.check(bx, arm.body, unit);
        }
        bx.defer_depth -= 1;
        unit
    }

    /// `until =` takes a `Duration` or an `Instant` (ADR-0027 decision 5).
    pub(crate) fn duration_or_instant(&mut self, bx: &mut Bx<'p>, e: ExprId) {
        let t = self.infer(bx, e, None);
        let t = self.resolve(t);
        if !matches!(
            self.tcx.get(t),
            Ty::Duration | Ty::Instant | Ty::Error | Ty::Infer(_)
        ) {
            let found = self.show(t);
            self.mismatch(bx.b.exprs[e].span, "Duration or Instant", &found);
        }
    }

    pub(crate) fn pat(&mut self, bx: &mut Bx<'p>, id: PatId, ty: TyId) {
        bx.types.pats.insert(id, ty);
        let pat = &bx.b.pats[id];
        let span = pat.span;
        match &pat.kind {
            PatKind::Bind(local) => {
                bx.types.locals.insert(*local, ty);
            }
            PatKind::Wild | PatKind::Error => {}
            PatKind::Tuple(ps) => {
                let shallow = self.inf.shallow(self.tcx, ty);
                let elems = match self.tcx.get(shallow).clone() {
                    Ty::Tuple(ts) if ts.len() == ps.len() => ts,
                    Ty::Error => vec![shallow; ps.len()],
                    _ => {
                        let fresh: Vec<TyId> =
                            ps.iter().map(|_| self.inf.ty_var(self.tcx)).collect();
                        let tuple = self.intern(Ty::Tuple(fresh.clone()));
                        if self.expect(span, ty, tuple) {
                            fresh
                        } else {
                            // Reported once; the bindings are errors, not new holes.
                            vec![self.error_ty(); ps.len()]
                        }
                    }
                };
                for (&p, t) in ps.iter().zip(elems) {
                    self.pat(bx, p, t);
                }
            }
            PatKind::Variant { res, .. }
                if matches!(res, Res::PreludeValue(V::Timeout)) && bx.reconcile_arm != Some(id) =>
            {
                // Only a top-level reconcile arm can be `Timeout` (ADR-0032).
                let found = self.show(ty);
                self.mismatch(span, &found, "the `Timeout` arm of a reconcile block");
            }
            PatKind::Variant { res, fields } => {
                let n = fields.as_ref().map_or(0, Vec::len);
                let err = self.error_ty();
                // `None`: the scrutinee is an error already reported; accept any shape.
                let payload = self
                    .variant_payload(*res, ty, span)
                    .unwrap_or_else(|| vec![err; n]);
                if payload.len() != n {
                    let name = match res {
                        Res::PreludeValue(v) => v.as_str().to_owned(),
                        Res::Def(d) => self.p.text(self.p.defs[*d].name.symbol).to_owned(),
                        _ => "variant".to_owned(),
                    };
                    if !matches!(res, Res::Err) {
                        self.error(
                            codes::N0314,
                            span,
                            format!(
                                "variant `{name}` has {} field(s), the pattern has {n}",
                                payload.len()
                            ),
                            "wrong number of fields",
                            "bind each field, or use `_` for one you do not need".to_owned(),
                        );
                    }
                }
                for (i, &p) in fields.iter().flatten().enumerate() {
                    let t = payload.get(i).copied().unwrap_or(err);
                    self.pat(bx, p, t);
                }
            }
        }
    }

    /// The payload types of variant `res` when matching a value of type `ty`; `None` when
    /// either is an error already reported.
    fn variant_payload(&mut self, res: Res, ty: TyId, span: Span) -> Option<Vec<TyId>> {
        let shallow = self.inf.shallow(self.tcx, ty);
        let t = self.tcx.get(shallow).clone();
        if matches!(t, Ty::Error) || matches!(res, Res::Err) {
            return None;
        }
        Some(match res {
            Res::PreludeValue(v @ (V::Committed | V::Aborted | V::Unknown)) => match t {
                Ty::HoldOutcome(h) => vec![self.intern(match v {
                    V::Committed => Ty::Receipt(h),
                    V::Aborted => Ty::Abort(h),
                    _ => Ty::HoldProbe(h),
                })],
                Ty::Outcome(inner) => vec![match v {
                    V::Committed => inner,
                    V::Aborted => self.intern(Ty::Reason),
                    _ => self.intern(Ty::Probe(inner)),
                }],
                _ => {
                    self.pattern_mismatch(span, ty, "Outcome");
                    return None;
                }
            },
            Res::PreludeValue(V::Timeout) => Vec::new(),
            Res::PreludeValue(v @ (V::Ok | V::Err)) => {
                let (a, b) = match t {
                    Ty::Result(a, b) => (a, b),
                    _ => {
                        let (a, b) = (self.inf.ty_var(self.tcx), self.inf.ty_var(self.tcx));
                        let r = self.intern(Ty::Result(a, b));
                        if !self.expect(span, ty, r) {
                            return None;
                        }
                        (a, b)
                    }
                };
                vec![if v == V::Ok { a } else { b }]
            }
            Res::PreludeValue(v @ (V::Some | V::None)) => {
                let a = match t {
                    Ty::Option(a) => a,
                    _ => {
                        let a = self.inf.ty_var(self.tcx);
                        let o = self.intern(Ty::Option(a));
                        if !self.expect(span, ty, o) {
                            return None;
                        }
                        a
                    }
                };
                if v == V::Some {
                    vec![a]
                } else {
                    Vec::new()
                }
            }
            Res::Def(variant) => {
                let (parent, n, payload) = self.variants.get(&variant).cloned()?;
                let args: Vec<TyId> = match t {
                    Ty::Enum(d, args) if d == parent => args,
                    _ => {
                        let args: Vec<TyId> = (0..n).map(|_| self.inf.ty_var(self.tcx)).collect();
                        let e = self.intern(Ty::Enum(parent, args.clone()));
                        if !self.expect(span, ty, e) {
                            return None;
                        }
                        args
                    }
                };
                payload.iter().map(|&f| self.tcx.subst(f, &args)).collect()
            }
            _ => return None,
        })
    }

    fn pattern_mismatch(&mut self, span: Span, ty: TyId, expected: &str) {
        let found = self.show(ty);
        self.mismatch(span, expected, &found);
    }

    /// Whether `def` is a fn or flow (for diagnostics).
    pub(crate) fn is_callable(&self, def: DefId) -> bool {
        matches!(self.p.defs[def].kind, DefKind::Flow(_) | DefKind::Fn(_))
    }
}
