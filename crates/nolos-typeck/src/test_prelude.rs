//! The test prelude, typed (ADR-0047 decision 2): `simulate(R, [Fault]) -> Sim`, the fault
//! constructors of `08` §3, the fixtures, `ledger`, and the members `sim.balance(x)`,
//! `sim.run_until_idle()` and `ledger.balanced()`. Only inside `@test` functions (name
//! resolution reports N0001 elsewhere).

use nolos_hir::{Arg, ExprId, ExprKind, PreludeValue as V, Res};
use nolos_span::Span;
use nolos_syntax::sig::SigReceiver;
use nolos_types::{Cur, CurrencyCode, Handle, Scale, Ty, TyId};

use crate::builtins::P;
use crate::expr::Bx;
use crate::Checker;

/// A fault constructor's parameter, if it takes one: its name and type.
enum FaultParam {
    None,
    Duration(&'static str),
    Int(&'static str),
    Amount(&'static str),
    Reason(&'static str),
}

fn fault_param(v: V) -> Option<FaultParam> {
    Some(match v {
        V::FaultOk
        | V::FaultTimeout
        | V::FaultDuplicateCallback
        | V::FaultLostCallback
        | V::FaultStuckPending
        | V::FaultHttp5xxButDone
        | V::FaultReuseKey
        | V::FaultDuplicateRejected => FaultParam::None,
        V::FaultFail => FaultParam::Reason("reason"),
        V::FaultForgedCallback => FaultParam::Reason("kind"),
        V::FaultLateSuccess
        | V::FaultLateFailure
        | V::FaultNotFound
        | V::FaultLateSuccessAfterAbort => FaultParam::Duration("after"),
        V::FaultCrashAfter | V::FaultHostRetry => FaultParam::Int("n"),
        V::FaultExcessDeposit | V::FaultCommitAmount | V::FaultDepositMismatch => {
            FaultParam::Amount("n")
        }
        _ => return None,
    })
}

impl<'p> Checker<'p> {
    fn handle(&mut self, h: Handle) -> TyId {
        self.intern(Ty::Handle(h))
    }

    /// `Amount<XAF, 0>`: what `sim.balance` gives (ADR-0047 decision 9).
    fn xaf(&mut self) -> TyId {
        match CurrencyCode::new("XAF", self.currencies) {
            Some(c) => self.intern(Ty::Amount(Cur::Const(c), Scale::Const(0))),
            None => self.error_ty(),
        }
    }

    /// A test-prelude value used without arguments, if `v` is one.
    pub(crate) fn test_value(&mut self, v: V, span: Span) -> Option<TyId> {
        Some(match v {
            V::Ledger => self.handle(Handle::TestLedger),
            V::TestCustomer => self.handle(Handle::Customer),
            V::TestAgent => self.handle(Handle::Agent),
            V::TestMerchant => self.handle(Handle::Merchant),
            V::TestWallet => self.handle(Handle::Wallet),
            V::Simulate => {
                self.mismatch(span, "a value", "simulate without its arguments");
                self.error_ty()
            }
            _ => match fault_param(v)? {
                FaultParam::None => self.handle(Handle::Fault),
                _ => {
                    self.mismatch(
                        span,
                        "Fault",
                        &format!("{} without its argument", v.as_str()),
                    );
                    self.error_ty()
                }
            },
        })
    }

    /// A test-prelude call, if `v` is one: `simulate(R, faults)` or a fault with its argument.
    pub(crate) fn test_call(
        &mut self,
        bx: &mut Bx<'p>,
        v: V,
        args: &[Arg],
        span: Span,
    ) -> Option<TyId> {
        if v == V::Simulate {
            let s = self.bind_args(
                bx,
                "simulate",
                span,
                args,
                &[P::pos("rail"), P::pos("faults")],
            );
            // The rail binding is a name, not a value.
            if let Some(r) = s[0] {
                let is_rail = matches!(
                    &bx.b.exprs[r].kind,
                    ExprKind::Path { res: Res::Def(d), tail } if tail.is_empty()
                        && matches!(self.p.defs[*d].kind, nolos_hir::DefKind::Rail { .. })
                );
                if !is_rail {
                    let at = bx.b.exprs[r].span;
                    let t = self.infer(bx, r, None);
                    let found = self.show(t);
                    self.mismatch(at, "a rail binding", &found);
                }
            }
            let fault = self.handle(Handle::Fault);
            let faults = self.intern(Ty::List(fault));
            self.arg(bx, s[1], faults);
            return Some(self.handle(Handle::Sim));
        }
        let (name, ty) = match fault_param(v)? {
            FaultParam::None => {
                for a in args {
                    self.infer(bx, a.value, None);
                }
                self.mismatch(
                    span,
                    "Fault",
                    &format!("{} with an argument it does not take", v.as_str()),
                );
                return Some(self.error_ty());
            }
            FaultParam::Duration(n) => (n, self.intern(Ty::Duration)),
            FaultParam::Int(n) => (n, self.intern(Ty::Int)),
            FaultParam::Reason(n) => (n, self.intern(Ty::String)),
            FaultParam::Amount(n) => {
                let c = self.inf.cur_var();
                let s = self.inf.scale_var();
                (n, self.intern(Ty::Amount(c, s)))
            }
        };
        // `late_success(after = 75s)` or `late_success(75s)`.
        let param = if args.iter().any(|a| a.name.is_some()) {
            P::named(name)
        } else {
            P::pos(name)
        };
        let s = self.bind_args(bx, v.as_str(), span, args, &[param]);
        self.arg(bx, s[0], ty);
        Some(self.handle(Handle::Fault))
    }

    /// A member of `Sim` or `TestLedger`, if `t` is one of them.
    pub(crate) fn test_member(
        &mut self,
        bx: &mut Bx<'p>,
        id: ExprId,
        t: &Ty,
        name: &str,
        args: &[Arg],
        span: Span,
    ) -> Option<TyId> {
        let h = match t {
            Ty::Handle(h @ (Handle::Sim | Handle::TestLedger)) => *h,
            _ => return None,
        };
        bx.types.receivers.insert(id, SigReceiver::Borrow);
        Some(match (h, name) {
            (Handle::Sim, "balance") => {
                let s = self.bind_args(bx, "balance", span, args, &[P::pos("of")]);
                if let Some(e) = s[0] {
                    let of = self.infer(bx, e, None);
                    let of = self.resolve(of);
                    let ok = matches!(
                        self.tcx.get(of),
                        Ty::Handle(
                            Handle::Customer | Handle::Agent | Handle::Merchant | Handle::Wallet
                        ) | Ty::Error
                    );
                    if !ok {
                        let at = bx.b.exprs[e].span;
                        let found = self.show(of);
                        self.mismatch(at, "Customer, Agent, Merchant or Wallet", &found);
                    }
                }
                self.xaf()
            }
            (Handle::Sim, "run_until_idle") => {
                self.bind_args(bx, "run_until_idle", span, args, &[]);
                self.intern(Ty::Tuple(Vec::new()))
            }
            (Handle::TestLedger, "balanced") => {
                self.bind_args(bx, "balanced", span, args, &[]);
                self.intern(Ty::Bool)
            }
            (_, other) => {
                let on = if h == Handle::Sim {
                    "`Sim`"
                } else {
                    "`ledger`"
                };
                self.no_member(span, other, on);
                for a in args {
                    self.infer(bx, a.value, None);
                }
                self.error_ty()
            }
        })
    }
}
