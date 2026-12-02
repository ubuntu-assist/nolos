//! Methods and fields, from the prelude's signatures (`01` §3.6, ADR-0028), and whether a
//! field access reads or moves its base. A signature is a template: each use fills its
//! variables from the receiver and the arguments.

use std::collections::HashMap;

use nolos_hir::{Arg, ExprId, Name};
use nolos_span::Span;
use nolos_syntax::sig::{SigParamMode, SigReceiver};
use nolos_types::{Cur, Handle, HoldName, Kind, Scale, Ty, TyId};

use crate::builtins::P;
use crate::expr::Bx;
use crate::signatures::{Accepts, Block, Method, ScaleTpl, Tpl};
use crate::{Access, Checker};

/// What the variables of a signature mean at one use.
#[derive(Debug, Default)]
pub(crate) struct Env {
    curs: HashMap<String, Cur>,
    scales: HashMap<String, Scale>,
    holds: HashMap<String, HoldName>,
    tys: HashMap<String, TyId>,
    /// A `D(C)` met a currency not known yet, so it became a variable.
    unresolved_default: bool,
    /// Instantiating a result: an unbound hold name is a fresh rigid one.
    pub(crate) in_result: bool,
}

/// A receiver's type-level argument, for the block header's name in that position.
enum Bound {
    Cur(Cur),
    Scale(Scale),
    Hold(HoldName),
    Ty(TyId),
    /// Not used by members (a collection's rail binding).
    Skip,
}

impl<'p> Checker<'p> {
    // --- signatures -------------------------------------------------------------------------

    /// The prelude block of a receiver of type `t`, with its header names bound.
    pub(crate) fn receiver_block(&self, t: &Ty) -> Option<(&'p Block, Env)> {
        let (name, bound): (String, Vec<Bound>) = match t {
            Ty::Handle(h) => (format!("{h:?}"), Vec::new()),
            Ty::Account(c) => ("Account".into(), vec![Bound::Cur(*c)]),
            Ty::Hold(c, h) => ("Hold".into(), vec![Bound::Cur(*c), Bound::Hold(*h)]),
            Ty::Collection(_, c, h) => (
                "Collection".into(),
                vec![Bound::Skip, Bound::Cur(*c), Bound::Hold(*h)],
            ),
            Ty::Amount(c, s) => ("Amount".into(), vec![Bound::Cur(*c), Bound::Scale(*s)]),
            Ty::Money(c, s) => ("Money".into(), vec![Bound::Cur(*c), Bound::Scale(*s)]),
            Ty::Remainder(c) => ("Remainder".into(), vec![Bound::Cur(*c)]),
            Ty::Quote(a, b) => ("Quote".into(), vec![Bound::Cur(*a), Bound::Cur(*b)]),
            Ty::IdemKey => ("IdemKey".into(), Vec::new()),
            Ty::Receipt(h) => ("Receipt".into(), vec![Bound::Hold(*h)]),
            Ty::Abort(h) => ("Abort".into(), vec![Bound::Hold(*h)]),
            Ty::HoldProbe(h) => ("HoldProbe".into(), vec![Bound::Hold(*h)]),
            Ty::Probe(t) => ("Probe".into(), vec![Bound::Ty(*t)]),
            Ty::Insufficient => ("Insufficient".into(), Vec::new()),
            Ty::List(elem) => ("List".into(), vec![Bound::Ty(*elem)]),
            _ => return None,
        };
        let prelude = self.prelude;
        let block = prelude.blocks.get(&(name, bound.len()))?;
        let mut env = Env::default();
        for (header, value) in block.params.iter().zip(bound) {
            match value {
                Bound::Cur(c) => {
                    env.curs.insert(header.clone(), c);
                }
                Bound::Scale(s) => {
                    env.scales.insert(header.clone(), s);
                }
                Bound::Hold(h) => {
                    env.holds.insert(header.clone(), h);
                }
                Bound::Ty(t) => {
                    env.tys.insert(header.clone(), t);
                }
                Bound::Skip => {}
            }
        }
        Some((block, env))
    }

    fn env_cur(&mut self, name: &str, env: &mut Env) -> Cur {
        if let Some(&c) = env.curs.get(name) {
            return c;
        }
        let c = self.inf.cur_var();
        env.curs.insert(name.to_owned(), c);
        c
    }

    fn env_scale(&mut self, s: &ScaleTpl, env: &mut Env) -> Scale {
        match s {
            ScaleTpl::Var(name) => {
                if let Some(&s) = env.scales.get(name) {
                    return s;
                }
                let s = self.inf.scale_var();
                env.scales.insert(name.clone(), s);
                s
            }
            ScaleTpl::Default(c) => {
                let c = self.env_cur(c, env);
                self.default_scale(c).unwrap_or_else(|| {
                    env.unresolved_default = true;
                    self.inf.scale_var()
                })
            }
        }
    }

    fn env_hold(&mut self, name: &str, env: &mut Env) -> HoldName {
        if name == "p" {
            return HoldName::BOUND;
        }
        if let Some(&h) = env.holds.get(name) {
            return h;
        }
        let h = if env.in_result {
            self.inf.rigid()
        } else {
            self.inf.hold_var()
        };
        env.holds.insert(name.to_owned(), h);
        h
    }

    /// The type a template denotes under `env`.
    pub(crate) fn instantiate_tpl(&mut self, t: &Tpl, env: &mut Env) -> TyId {
        let ty = match t {
            Tpl::Plain(ty) => ty.clone(),
            Tpl::Var(name) => {
                if let Some(&t) = env.tys.get(name) {
                    return t;
                }
                let t = self.inf.ty_var(self.tcx);
                env.tys.insert(name.clone(), t);
                return t;
            }
            Tpl::Amount(c, s) => Ty::Amount(self.env_cur(c, env), self.env_scale(s, env)),
            Tpl::Money(c, s) => Ty::Money(self.env_cur(c, env), self.env_scale(s, env)),
            Tpl::Hold(c, h) => Ty::Hold(self.env_cur(c, env), self.env_hold(h, env)),
            Tpl::Remainder(c) => Ty::Remainder(self.env_cur(c, env)),
            Tpl::Account(c) => Ty::Account(self.env_cur(c, env)),
            Tpl::Quote(a, b) => Ty::Quote(self.env_cur(a, env), self.env_cur(b, env)),
            Tpl::Receipt(h) => Ty::Receipt(self.env_hold(h, env)),
            Tpl::Abort(h) => Ty::Abort(self.env_hold(h, env)),
            Tpl::HoldProbe(h) => Ty::HoldProbe(self.env_hold(h, env)),
            Tpl::Probe(t) => Ty::Probe(self.instantiate_tpl(t, env)),
            Tpl::HoldOutcome(h) => Ty::HoldOutcome(self.env_hold(h, env)),
            Tpl::Outcome(t) => Ty::Outcome(self.instantiate_tpl(t, env)),
            Tpl::Result(a, b) => {
                let a = self.instantiate_tpl(a, env);
                Ty::Result(a, self.instantiate_tpl(b, env))
            }
            Tpl::Option(t) => Ty::Option(self.instantiate_tpl(t, env)),
            Tpl::List(t) => {
                let elem = self.instantiate_tpl(t, env);
                if self.mentions_bound(elem) {
                    Ty::List(self.intern(Ty::Exists(elem)))
                } else {
                    Ty::List(elem)
                }
            }
            Tpl::Tuple(ts) => Ty::Tuple(ts.iter().map(|t| self.instantiate_tpl(t, env)).collect()),
            Tpl::Fn(params, ret) => Ty::Fn {
                params: params
                    .iter()
                    .map(|t| self.instantiate_tpl(t, env))
                    .collect(),
                ret: self.instantiate_tpl(ret, env),
                effects: Vec::new(),
            },
        };
        self.intern(ty)
    }

    /// Checks a call against a signature, in parameter order, and returns its result.
    pub(crate) fn call_signature(
        &mut self,
        bx: &mut Bx<'p>,
        what: &str,
        m: &'p Method,
        env: &mut Env,
        args: &[Arg],
        span: Span,
    ) -> TyId {
        let params: Vec<P> = m
            .params
            .iter()
            .map(|p| match p.mode {
                SigParamMode::Positional => P::pos(&p.name),
                SigParamMode::Named => P::named(&p.name),
                SigParamMode::Optional => P::optional(&p.name),
            })
            .collect();
        let slots = self.bind_args(bx, what, span, args, &params);
        for (slot, param) in slots.into_iter().zip(&m.params) {
            match &param.accepts {
                Accepts::One(t) => self.signature_arg(bx, slot, t, env),
                Accepts::Union(alternatives) => self.union_arg(bx, slot, alternatives, env),
                Accepts::CopyValue => self.copy_arg(bx, slot),
                Accepts::Rounding => self.round_arg(bx, slot),
            }
        }
        env.in_result = true;
        match &m.ret {
            Some(t) => self.instantiate_tpl(t, env),
            None => self.unit(),
        }
    }

    /// One argument. A `D(C)` whose currency only this argument reveals is checked after it:
    /// the argument fixes `C`, then its scale must be `C`'s default (ADR-0027 decision 4).
    fn signature_arg(&mut self, bx: &mut Bx<'p>, slot: Option<ExprId>, t: &Tpl, env: &mut Env) {
        env.unresolved_default = false;
        let first = self.instantiate_tpl(t, env);
        self.arg(bx, slot, first);
        if env.unresolved_default {
            if let Some(e) = slot {
                let want = self.instantiate_tpl(t, env);
                self.expect(bx.b.exprs[e].span, want, first);
            }
        }
    }

    /// A union parameter: the argument's own type chooses the alternative, and an argument of
    /// unknown type is N0315. A `Reason` alternative is the expected type, so a string literal
    /// can be a reason.
    fn union_arg(
        &mut self,
        bx: &mut Bx<'p>,
        slot: Option<ExprId>,
        alternatives: &[Tpl],
        env: &mut Env,
    ) {
        let Some(e) = slot else { return };
        let hint = alternatives
            .iter()
            .any(|a| matches!(a, Tpl::Plain(Ty::Reason)))
            .then(|| self.intern(Ty::Reason));
        let t = self.infer(bx, e, hint);
        let t = self.resolve(t);
        let span = bx.b.exprs[e].span;
        let found = self.tcx.get(t).clone();
        let chosen = match found {
            Ty::Error => return,
            // The alternative cannot be chosen, and guessing one would hide an error.
            Ty::Infer(_) => {
                self.cannot_infer(span, "this argument");
                return;
            }
            _ => alternatives.iter().find(|a| a.same_head(&found)),
        };
        match chosen {
            Some(alternative) => {
                let want = self.instantiate_tpl(alternative, env);
                // A free scale takes the argument's, so a currency clash shows both types.
                if let (Ty::Money(_, a), Ty::Money(_, b)) = (self.tcx.get(want), &found) {
                    let (a, b) = (*a, *b);
                    let _ = self.inf.unify_scale(a, b);
                }
                self.expect(span, want, t);
            }
            None => {
                let heads: Vec<&str> = alternatives.iter().map(Tpl::head).collect();
                let found = self.show(t);
                self.mismatch(span, &heads.join(" or "), &found);
            }
        }
    }

    // --- methods ----------------------------------------------------------------------------

    pub(crate) fn method(
        &mut self,
        bx: &mut Bx<'p>,
        id: ExprId,
        receiver: ExprId,
        method: Name,
        args: &[Arg],
        span: Span,
    ) -> TyId {
        let r = self.infer(bx, receiver, None);
        let r = self.resolve(r);
        let name = self.p.text(method.symbol).to_owned();
        let t = self.tcx.get(r).clone();
        match &t {
            Ty::Error => {
                for a in args {
                    self.infer(bx, a.value, None);
                }
                return self.error_ty();
            }
            Ty::Infer(_) => {
                self.cannot_infer(bx.b.exprs[receiver].span, "this value");
                return self.error_ty();
            }
            Ty::Handle(Handle::CollectionAccount) => {
                let account = match &bx.b.exprs[receiver].kind {
                    nolos_hir::ExprKind::Path {
                        res: nolos_hir::Res::Def(rail),
                        ..
                    } => format!(
                        "{}::collection",
                        self.p.text(self.p.defs[*rail].name.symbol)
                    ),
                    _ => "a rail's collection".to_owned(),
                };
                self.error(
                    nolos_diagnostics::codes::N0307,
                    method.span,
                    format!("`{name}` is not available on collection account `{account}`"),
                    "not a money operation of a collection account",
                    "money enters a collection account only as deposits for `R::expect`, and \
                     leaves by `post` or settlement outside flows (`01` §11)"
                        .to_owned(),
                );
                for a in args {
                    self.infer(bx, a.value, None);
                }
                return self.error_ty();
            }
            _ => {}
        }
        if let Some(ty) = self.test_member(bx, id, &t, &name, args, span) {
            return ty;
        }
        if let Some((block, mut env)) = self.receiver_block(&t) {
            if let Some(m) = block.methods.get(&name) {
                if m.receiver != SigReceiver::Static {
                    bx.types.receivers.insert(id, m.receiver);
                    return self.call_signature(bx, &name, m, &mut env, args, span);
                }
            }
        }
        let on = format!("`{}`", self.show(r));
        // ADR-0042: `capture` and `split_by` exist only on `Hold` (`03` §5, review R5). On a
        // `Collection` they are typestate errors, not unknown methods.
        if matches!(name.as_str(), "capture" | "split_by") && matches!(t, Ty::Collection(..)) {
            self.error(
                nolos_diagnostics::codes::N0103,
                method.span,
                format!("`{name}` is not allowed on a collection: {on} sets nothing aside"),
                "only a `Hold` can be captured or split",
                "a collection is settled by its rail's answer (`post` gives the deposited \
                 `Money`), `void` or `escalate` (`03` §5, ADR-0042)"
                    .to_owned(),
            );
        } else {
            self.no_member_on(method.span, &name, &on, r);
        }
        // After N0103 on a collection, a lambda argument has no signature to be checked against:
        // inferring it alone would add N0315 to the same mistake.
        let on_collection =
            matches!(name.as_str(), "capture" | "split_by") && matches!(t, Ty::Collection(..));
        for a in args {
            if on_collection
                && matches!(bx.b.exprs[a.value].kind, nolos_hir::ExprKind::Lambda { .. })
            {
                continue;
            }
            self.infer(bx, a.value, None);
        }
        self.error_ty()
    }

    // --- fields -----------------------------------------------------------------------------

    pub(crate) fn field(&mut self, bx: &mut Bx<'p>, id: ExprId, base: ExprId, field: Name) -> TyId {
        let b = self.infer(bx, base, None);
        let b = self.resolve(b);
        let name = self.p.text(field.symbol).to_owned();
        let t = self.tcx.get(b).clone();
        let mut access = Access::Read;
        let ty = match (&t, name.as_str()) {
            (Ty::Error, _) => return self.error_ty(),
            (Ty::Infer(_), _) => {
                self.cannot_infer(bx.b.exprs[base].span, "this value");
                return self.error_ty();
            }
            (Ty::Record(def, args), _) => {
                let Some(f) = self
                    .fields
                    .get(def)
                    .and_then(|fs| fs.iter().find(|f| f.name == name))
                    .cloned()
                else {
                    return self.unknown_field(field.span, &name, b);
                };
                if !f.copy && self.tcx.kind(b) != Kind::Copy {
                    access = Access::Move;
                }
                self.tcx.subst(f.ty, args)
            }
            _ => {
                let declared = self
                    .receiver_block(&t)
                    .and_then(|(block, env)| block.fields.get(&name).map(|(f, _)| (f, env)));
                match declared {
                    Some((f, mut env)) => {
                        env.in_result = true;
                        self.instantiate_tpl(f, &mut env)
                    }
                    None => return self.unknown_field(field.span, &name, b),
                }
            }
        };
        bx.types.access.insert(id, access);
        ty
    }

    fn unknown_field(&mut self, span: Span, name: &str, on: TyId) -> TyId {
        let shown = format!("`{}`", self.show(on));
        self.no_member_on(span, name, &shown, on);
        self.error_ty()
    }

    /// N0313 for an unknown member of `on` (shown as `shown`), except on a list of holds, where
    /// any member but iteration is element access: N0109 (`01` §2, `03` §3, ADR-0022).
    fn no_member_on(&mut self, span: Span, name: &str, shown: &str, on: TyId) {
        let holds = match self.tcx.get(on) {
            Ty::List(e) => Some(*e),
            _ => None,
        }
        .is_some_and(|e| self.tcx.kind(e) != Kind::Copy);
        if !holds {
            self.no_member(span, name, shown);
            return;
        }
        self.error(
            nolos_diagnostics::codes::N0109,
            span,
            format!("cannot access an element of a list of holds: `{name}` on {shown}"),
            "element access",
            "iterate with `for`: it visits each hold exactly once, under a fresh hold name \
             (`03` §3, ADR-0022)"
                .to_owned(),
        );
    }
}
