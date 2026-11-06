//! Operators on `Amount` and `Money` (`01` §3.2, §3.3, ADR-0027 decisions 7 and 8).

use nolos_diagnostics::codes;
use nolos_hir::{ExprId, ExprKind};
use nolos_span::Span;
use nolos_syntax::ast::{BinOp, LitKind, UnOp};
use nolos_types::{Kind, Ty, TyId};

use crate::expr::Bx;
use crate::Checker;

impl<'p> Checker<'p> {
    pub(crate) fn binary(
        &mut self,
        bx: &mut Bx<'p>,
        op: BinOp,
        lhs: ExprId,
        rhs: ExprId,
        span: Span,
    ) -> TyId {
        let l = self.infer(bx, lhs, None);
        let r = self.infer(bx, rhs, None);
        let (l, r) = (self.resolve(l), self.resolve(r));
        let (lt, rt) = (self.tcx.get(l).clone(), self.tcx.get(r).clone());
        let (ls, rs) = (bx.b.exprs[lhs].span, bx.b.exprs[rhs].span);
        if matches!(lt, Ty::Error) || matches!(rt, Ty::Error) {
            return self.error_ty();
        }
        let bool_ty = self.intern(Ty::Bool);
        let bare_at = self.amount_vs_number(&lt, &rt, ls, rs);
        match op {
            BinOp::And | BinOp::Or => {
                self.expect(ls, bool_ty, l);
                self.expect(rs, bool_ty, r);
                bool_ty
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Gt | BinOp::Le | BinOp::Ge => {
                if self.mentions_pin(l) || self.mentions_pin(r) {
                    self.pin_error(span, "compared");
                } else if matches!(lt, Ty::Money(..)) || matches!(rt, Ty::Money(..)) {
                    self.error(
                        codes::N0312,
                        span,
                        "`Money` cannot be compared".to_owned(),
                        "compares funds",
                        "compare quantities instead: `m.amount` is a `@copy` read (ADR-0027)"
                            .to_owned(),
                    );
                } else if self.compares_non_copy(l) || self.compares_non_copy(r) {
                    let shown = if self.compares_non_copy(l) { l } else { r };
                    let shown = self.show(shown);
                    self.error(
                        codes::N0312,
                        span,
                        format!("`{}` is not defined for non-Copy `{shown}`", op.as_str()),
                        "would consume its operands",
                        "operands of a comparison are consumed, so a non-Copy value would be lost; \
                         compare its `@copy` fields instead"
                            .to_owned(),
                    );
                } else if let Some(at) = bare_at {
                    self.bare(at, l, r);
                } else {
                    self.expect(rs, l, r);
                }
                bool_ty
            }
            BinOp::Add => match (&lt, &rt) {
                (Ty::Amount(..), Ty::Amount(..)) | (Ty::Money(..), Ty::Money(..)) => {
                    self.expect(rs, l, r);
                    l
                }
                _ if bare_at.is_some() => self.bare(bare_at.unwrap_or(span), l, r),
                (Ty::Int, Ty::Int) | (Ty::Decimal, Ty::Decimal) => l,
                _ => self.bad_op(span, op, l, r),
            },
            BinOp::Sub => match (&lt, &rt) {
                (Ty::Amount(..), Ty::Amount(..)) => {
                    self.expect(rs, l, r);
                    let proven = match (self.literal_minor(bx, lhs), self.literal_minor(bx, rhs)) {
                        (Some(a), Some(b)) => a >= b,
                        _ => false,
                    };
                    if !proven {
                        self.underflow(span);
                    }
                    l
                }
                _ if bare_at.is_some() => self.bare(bare_at.unwrap_or(span), l, r),
                (Ty::Int, Ty::Int) | (Ty::Decimal, Ty::Decimal) => l,
                (Ty::Money(..), _) | (_, Ty::Money(..)) => {
                    self.error(
                        codes::N0312,
                        span,
                        "`Money` cannot be subtracted".to_owned(),
                        "subtracts funds",
                        "take part of the funds with `split(m, [part])` (`01` §3.3)".to_owned(),
                    );
                    l
                }
                _ => self.bad_op(span, op, l, r),
            },
            BinOp::Mul => match (&lt, &rt) {
                (Ty::Amount(..), Ty::Int) => l,
                (Ty::Int, Ty::Amount(..)) => r,
                (Ty::Amount(..), Ty::Decimal) | (Ty::Decimal, Ty::Amount(..)) => {
                    self.error(
                        codes::N0304,
                        span,
                        "rounding mode required: multiplying an amount by a decimal can lose \
                         precision"
                            .to_owned(),
                        "no rounding mode",
                        "use `a.times(d, round = …)` (ADR-0027)".to_owned(),
                    );
                    if matches!(lt, Ty::Amount(..)) {
                        l
                    } else {
                        r
                    }
                }
                (Ty::Amount(..) | Ty::Money(..), Ty::Amount(..) | Ty::Money(..)) => {
                    self.error(
                        codes::N0306,
                        span,
                        "money × money is not defined".to_owned(),
                        "multiplies two amounts",
                        "multiply an amount by an `Int`, or use `a.percent(p, round = …)`"
                            .to_owned(),
                    );
                    self.error_ty()
                }
                (Ty::Int, Ty::Int) | (Ty::Decimal, Ty::Decimal) => l,
                _ => self.bad_op(span, op, l, r),
            },
            BinOp::Div => match (&lt, &rt) {
                (Ty::Amount(..), _) => {
                    self.error(
                        codes::N0304,
                        span,
                        "rounding mode required: dividing an amount can lose precision".to_owned(),
                        "no rounding mode",
                        "use `a.divided_by(n, round = …)` (ADR-0027)".to_owned(),
                    );
                    l
                }
                (Ty::Int, Ty::Int) | (Ty::Decimal, Ty::Decimal) => l,
                _ => self.bad_op(span, op, l, r),
            },
        }
    }

    pub(crate) fn unary(&mut self, bx: &mut Bx<'p>, op: UnOp, operand: ExprId, span: Span) -> TyId {
        let t = self.infer(bx, operand, None);
        let t = self.resolve(t);
        match (op, self.tcx.get(t).clone()) {
            (_, Ty::Error) => t,
            (UnOp::Not, Ty::Bool) | (UnOp::Neg, Ty::Int | Ty::Decimal) => t,
            (UnOp::Neg, Ty::Amount(..)) => {
                self.underflow(span);
                t
            }
            _ => {
                let found = self.show(t);
                let want = if op == UnOp::Not {
                    "Bool"
                } else {
                    "Int or Decimal"
                };
                self.mismatch(bx.b.exprs[operand].span, want, &found);
                self.error_ty()
            }
        }
    }

    fn compares_non_copy(&mut self, t: TyId) -> bool {
        !matches!(self.tcx.get(t), Ty::Infer(_)) && self.tcx.kind(t) != Kind::Copy
    }

    /// The span of the bare number, if one side is an `Amount` and the other a number.
    fn amount_vs_number(&self, l: &Ty, r: &Ty, ls: Span, rs: Span) -> Option<Span> {
        match (l, r) {
            (Ty::Amount(..), Ty::Int | Ty::Decimal) => Some(rs),
            (Ty::Int | Ty::Decimal, Ty::Amount(..)) => Some(ls),
            _ => None,
        }
    }

    /// N0303, returning the amount type.
    fn bare(&mut self, at: Span, l: TyId, r: TyId) -> TyId {
        let amount = if matches!(self.tcx.get(l), Ty::Amount(..)) {
            l
        } else {
            r
        };
        let cur = match self.tcx.get(amount) {
            Ty::Amount(c, _) => self.show_cur(*c),
            _ => "XAF".to_owned(),
        };
        self.error(
            codes::N0303,
            at,
            "a bare number is not money".to_owned(),
            "a number, not an amount",
            format!("write the currency: `… {cur}` (`01` §3.1)"),
        );
        amount
    }

    fn underflow(&mut self, span: Span) {
        self.error(
            codes::N0305,
            span,
            "subtraction may underflow".to_owned(),
            "not provably non-negative",
            "only literal amounts are proven (ADR-0027); use `a.checked_sub(b)`, which returns \
             an `Option`"
                .to_owned(),
        );
    }

    fn bad_op(&mut self, span: Span, op: BinOp, l: TyId, r: TyId) -> TyId {
        let (l_text, r_text) = (self.show(l), self.show(r));
        self.error(
            codes::N0312,
            span,
            format!(
                "`{}` is not defined for `{l_text}` and `{r_text}`",
                op.as_str()
            ),
            "no such operation",
            "see the operations on amounts and money in `01` §3.2–§3.3".to_owned(),
        );
        self.error_ty()
    }

    /// The value in minor units of a money literal, or a sum of them (ADR-0027 (a)). Integer
    /// arithmetic only: no floats (CLAUDE.md rule 6).
    fn literal_minor(&self, bx: &Bx<'_>, e: ExprId) -> Option<i128> {
        match &bx.b.exprs[e].kind {
            ExprKind::Lit(lit) if lit.kind == LitKind::Money => {
                let text = self.p.text(lit.text);
                let (number, code) = text.rsplit_once(' ')?;
                let scale = u32::from(self.currencies.scale(code)?);
                let digits = number.replace('_', "");
                let (int, frac) = digits.split_once('.').unwrap_or((&digits, ""));
                let frac_len = u32::try_from(frac.len()).ok()?;
                if frac_len > scale {
                    return None;
                }
                let int: i128 = int.parse().ok()?;
                let frac: i128 = if frac.is_empty() {
                    0
                } else {
                    frac.parse().ok()?
                };
                int.checked_mul(10i128.checked_pow(scale)?)?
                    .checked_add(frac.checked_mul(10i128.checked_pow(scale - frac_len)?)?)
            }
            ExprKind::Binary {
                op: BinOp::Add,
                lhs,
                rhs,
            } => self
                .literal_minor(bx, *lhs)?
                .checked_add(self.literal_minor(bx, *rhs)?),
            _ => None,
        }
    }
}
