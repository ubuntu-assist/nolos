//! Methods and fields: the receiver-based part of the standard signatures (`01` §3.6,
//! ADR-0027), and whether a field access reads or moves its base.

use nolos_hir::{Arg, ExprId, Name};
use nolos_span::Span;
use nolos_types::{Cur, Handle, HoldName, Kind, Ty, TyId};

use crate::builtins::P;
use crate::expr::Bx;
use crate::{Access, Checker};

impl<'p> Checker<'p> {
    // --- methods ----------------------------------------------------------------------------

    pub(crate) fn method(
        &mut self,
        bx: &mut Bx<'p>,
        receiver: ExprId,
        method: Name,
        args: &[Arg],
        span: Span,
    ) -> TyId {
        let r = self.infer(bx, receiver, None);
        let r = self.resolve(r);
        let name = self.p.text(method.symbol).to_owned();
        let t = self.tcx.get(r).clone();
        let unit = self.unit();
        let out = match (&t, name.as_str()) {
            (Ty::Error, _) => {
                for a in args {
                    self.infer(bx, a.value, None);
                }
                return self.error_ty();
            }
            (Ty::Infer(_), _) => {
                self.cannot_infer(bx.b.exprs[receiver].span, "this value");
                return self.error_ty();
            }
            (Ty::Handle(Handle::Wallet), "reserve") => {
                let s = self.bind_args(
                    bx,
                    "reserve",
                    span,
                    args,
                    &[P::pos("amount"), P::named("expires")],
                );
                let c = self.hold_amount(bx, s[0]);
                self.duration(bx, s[1]);
                let h = self.inf.rigid();
                let hold = self.intern(Ty::Hold(c, h));
                let ins = self.intern(Ty::Insufficient);
                self.intern(Ty::Result(hold, ins))
            }
            (Ty::Handle(Handle::Wallet), "credit") => {
                let s = self.bind_args(bx, "credit", span, args, &[P::pos("money")]);
                self.credit_arg(bx, s[0], None);
                unit
            }
            (Ty::Account(c), "credit") => {
                let s = self.bind_args(bx, "credit", span, args, &[P::pos("money")]);
                self.credit_arg(bx, s[0], Some(*c));
                unit
            }
            (Ty::Account(c), "hold_funds") => {
                let s = self.bind_args(
                    bx,
                    "hold_funds",
                    span,
                    args,
                    &[P::pos("money"), P::named("expires")],
                );
                let m = self.default_money(*c);
                self.arg(bx, s[0], m);
                self.duration(bx, s[1]);
                let h = self.inf.rigid();
                self.intern(Ty::Hold(*c, h))
            }
            (Ty::Hold(_, h) | Ty::Collection(_, _, h), "post") => {
                let s = self.bind_args(bx, "post", span, args, &[P::pos("receipt")]);
                let rc = self.intern(Ty::Receipt(*h));
                self.arg(bx, s[0], rc);
                match t {
                    Ty::Collection(_, c, _) => self.default_money(c),
                    _ => unit,
                }
            }
            (Ty::Hold(_, h) | Ty::Collection(_, _, h), "void") => {
                let s = self.bind_args(bx, "void", span, args, &[P::pos("why")]);
                self.void_arg(bx, s[0], *h);
                unit
            }
            (Ty::Hold(c, _), "capture") => {
                self.bind_args(bx, "capture", span, args, &[]);
                self.default_money(*c)
            }
            (Ty::Hold(c, _), "split_by") => self.split_by(bx, *c, args, span),
            (Ty::Remainder(c), "into_money") => {
                self.bind_args(bx, "into_money", span, args, &[]);
                self.default_money(*c)
            }
            (Ty::Remainder(c), "absorb_into") => {
                let s = self.bind_args(bx, "absorb_into", span, args, &[P::pos("account")]);
                let a = self.intern(Ty::Account(*c));
                self.arg(bx, s[0], a);
                unit
            }
            (Ty::Amount(..), "percent") => {
                let s = self.bind_args(
                    bx,
                    "percent",
                    span,
                    args,
                    &[P::pos("percent"), P::named("round")],
                );
                let p = self.intern(Ty::Percent);
                self.arg(bx, s[0], p);
                self.round_arg(bx, s[1]);
                r
            }
            (Ty::Amount(..), "checked_sub") => {
                let s = self.bind_args(bx, "checked_sub", span, args, &[P::pos("amount")]);
                self.arg(bx, s[0], r);
                self.intern(Ty::Option(r))
            }
            (Ty::Amount(..), "times" | "divided_by") => {
                let (pname, pty) = if name == "times" {
                    ("factor", Ty::Decimal)
                } else {
                    ("divisor", Ty::Int)
                };
                let s = self.bind_args(bx, &name, span, args, &[P::pos(pname), P::named("round")]);
                let pt = self.intern(pty);
                self.arg(bx, s[0], pt);
                self.round_arg(bx, s[1]);
                r
            }
            (Ty::Quote(c1, c2), "apply") => {
                let s = self.bind_args(
                    bx,
                    "apply",
                    span,
                    args,
                    &[P::pos("amount"), P::named("round")],
                );
                let sc = self.inf.scale_var();
                let a = self.intern(Ty::Amount(*c1, sc));
                self.arg(bx, s[0], a);
                self.round_arg(bx, s[1]);
                self.default_amount(*c2)
            }
            (Ty::IdemKey, "derive") => {
                let s = self.bind_args(bx, "derive", span, args, &[P::pos("value")]);
                self.copy_arg(bx, s[0]);
                self.intern(Ty::IdemKey)
            }
            (Ty::HoldProbe(h), "status") => {
                self.bind_args(bx, "status", span, args, &[]);
                self.intern(Ty::HoldOutcome(*h))
            }
            (Ty::Probe, "status") => {
                self.bind_args(bx, "status", span, args, &[]);
                let v = self.inf.ty_var(self.tcx);
                self.intern(Ty::Outcome(v))
            }
            (Ty::List(elem), "map") => {
                let s = self.bind_args(bx, "map", span, args, &[P::pos("f")]);
                let u = self.inf.ty_var(self.tcx);
                let f = self.intern(Ty::Fn {
                    params: vec![*elem],
                    ret: u,
                    effects: Vec::new(),
                });
                self.arg(bx, s[0], f);
                self.intern(Ty::List(u))
            }
            (Ty::List(_), "len") => {
                self.bind_args(bx, "len", span, args, &[]);
                self.intern(Ty::Int)
            }
            (Ty::Handle(Handle::CollectionAccount), _) => {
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
            _ => {
                let on = format!("`{}`", self.show(r));
                self.no_member(method.span, &name, &on);
                for a in args {
                    self.infer(bx, a.value, None);
                }
                return self.error_ty();
            }
        };
        out
    }

    /// `credit(m)`: `Money<C, S>` or `Remainder<C>`, in currency `c` for an account.
    fn credit_arg(&mut self, bx: &mut Bx<'p>, slot: Option<ExprId>, c: Option<Cur>) {
        let Some(e) = slot else { return };
        let t = self.synth_arg(bx, Some(e));
        let span = bx.b.exprs[e].span;
        match (self.tcx.get(t).clone(), c) {
            (Ty::Money(mc, ms), Some(c)) => {
                let want = self.intern(Ty::Money(c, ms));
                let found = self.intern(Ty::Money(mc, ms));
                self.expect(span, want, found);
            }
            (Ty::Remainder(mc), Some(c)) => {
                let want = self.intern(Ty::Remainder(c));
                let found = self.intern(Ty::Remainder(mc));
                self.expect(span, want, found);
            }
            (Ty::Money(..) | Ty::Remainder(_) | Ty::Error | Ty::Infer(_), _) => {}
            _ => {
                let found = self.show(t);
                self.mismatch(span, "Money or Remainder", &found);
            }
        }
    }

    /// `void(why)`: the hold's own `Abort`, or a `Reason` for a voluntary void.
    fn void_arg(&mut self, bx: &mut Bx<'p>, slot: Option<ExprId>, h: HoldName) {
        let Some(e) = slot else { return };
        let reason = self.intern(Ty::Reason);
        let t = self.infer(bx, e, Some(reason));
        let t = self.resolve(t);
        let span = bx.b.exprs[e].span;
        match self.tcx.get(t).clone() {
            Ty::Abort(_) => {
                let want = self.intern(Ty::Abort(h));
                self.expect(span, want, t);
            }
            Ty::Reason | Ty::Error => {}
            _ => {
                let found = self.show(t);
                self.mismatch(span, "Abort or Reason", &found);
            }
        }
    }

    /// `hold.split_by(xs, f)`: `[(T, Hold<C>)]`, packed (ADR-0022).
    fn split_by(&mut self, bx: &mut Bx<'p>, c: Cur, args: &[Arg], span: Span) -> TyId {
        let s = self.bind_args(bx, "split_by", span, args, &[P::pos("list"), P::pos("f")]);
        let t = self.inf.ty_var(self.tcx);
        let list = self.intern(Ty::List(t));
        self.arg(bx, s[0], list);
        let amount = self.default_amount(c);
        let f = self.intern(Ty::Fn {
            params: vec![t],
            ret: amount,
            effects: Vec::new(),
        });
        self.arg(bx, s[1], f);
        let hold = self.intern(Ty::Hold(c, HoldName::BOUND));
        let pair = self.intern(Ty::Tuple(vec![t, hold]));
        let packed = self.intern(Ty::Exists(pair));
        self.intern(Ty::List(packed))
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
            (Ty::Hold(c, _) | Ty::Collection(_, c, _), "amount") => self.default_amount(*c),
            (Ty::Hold(..) | Ty::Collection(..) | Ty::Quote(..), "expiry") => {
                self.intern(Ty::Instant)
            }
            (Ty::Hold(..), "id") => self.intern(Ty::Int),
            (Ty::Money(c, s), "amount") => self.intern(Ty::Amount(*c, *s)),
            (Ty::Quote(c1, _), "max") => self.default_amount(*c1),
            (Ty::Receipt(_), "reference") => self.intern(Ty::String),
            (Ty::Receipt(_), "amount") | (Ty::Insufficient, "requested" | "available") => {
                let (c, s) = (self.inf.cur_var(), self.inf.scale_var());
                self.intern(Ty::Amount(c, s))
            }
            (Ty::Abort(_) | Ty::Insufficient, "reason") => self.intern(Ty::Reason),
            (Ty::Handle(h), _) => match (h, name.as_str()) {
                (
                    Handle::Customer | Handle::Merchant | Handle::Agent | Handle::Sender,
                    "msisdn",
                ) => self.intern(Ty::Msisdn),
                (Handle::Merchant | Handle::Sender, "wallet") | (Handle::Agent, "float") => {
                    self.intern(Ty::Handle(Handle::Wallet))
                }
                (Handle::Merchant, "name") => self.intern(Ty::String),
                _ => return self.unknown_field(field.span, &name, b),
            },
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
            _ => return self.unknown_field(field.span, &name, b),
        };
        bx.types.access.insert(id, access);
        ty
    }

    fn unknown_field(&mut self, span: Span, name: &str, on: TyId) -> TyId {
        let on = format!("`{}`", self.show(on));
        self.no_member(span, name, &on);
        self.error_ty()
    }
}
