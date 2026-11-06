//! Prelude functions with special typing: plain outcome constructors, `split` (one `Money`
//! per written part), `convert`, and `fx::quote` (currency codes become type-level).

use nolos_diagnostics::codes;
use nolos_hir::{Arg, ExprKind, PreludeValue as V, Res};
use nolos_span::Span;
use nolos_types::{Cur, CurrencyCode, Ty, TyId};

use crate::builtins::P;
use crate::expr::Bx;
use crate::Checker;

impl<'p> Checker<'p> {
    /// `Committed(x)`, `Aborted(why)`, `Unknown(p)` build a **plain** `Outcome<T>`. At a
    /// hold-bound type, or from hold-bound evidence, they would forge or convert evidence:
    /// N0310 (ADR-0023).
    pub(crate) fn outcome_value(
        &mut self,
        bx: &mut Bx<'p>,
        v: V,
        args: &[Arg],
        span: Span,
        expected: Option<Ty>,
    ) -> TyId {
        let s = self.bind_args(bx, v.as_str(), span, args, &[P::pos("value")]);
        let inner = match &expected {
            Some(Ty::Outcome(t)) => *t,
            _ => self.inf.ty_var(self.tcx),
        };
        let x = self.synth_arg(bx, s[0]);
        let at_hold = matches!(expected, Some(Ty::HoldOutcome(_)));
        let from_evidence = matches!(
            self.tcx.get(x),
            Ty::Receipt(_) | Ty::Abort(_) | Ty::HoldProbe(_)
        );
        if at_hold || from_evidence {
            let what = if at_hold {
                "Outcome".to_owned()
            } else {
                self.show(x)
            };
            self.evidence_error(span, &what);
            return self.error_ty();
        }
        if let Some(e) = s[0] {
            let espan = bx.b.exprs[e].span;
            let want = match v {
                V::Committed => inner,
                V::Aborted => self.intern(Ty::Reason),
                _ => self.intern(Ty::Probe),
            };
            self.expect(espan, want, x);
        }
        self.intern(Ty::Outcome(inner))
    }

    /// `split(m, [parts], round = R)`: one `Money` per part, then the `Remainder` (`01` §3.3).
    pub(crate) fn split(&mut self, bx: &mut Bx<'p>, args: &[Arg], span: Span) -> TyId {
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
    pub(crate) fn convert(&mut self, bx: &mut Bx<'p>, args: &[Arg], span: Span) -> TyId {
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
    pub(crate) fn fx_quote(&mut self, bx: &mut Bx<'p>, args: &[Arg], span: Span) -> TyId {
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
}
