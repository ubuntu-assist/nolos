//! Interning and kinds (§2.1, §2.3).

use la_arena::{Idx, RawIdx};
use nolos_hir::DefId;

use crate::currency::CurrencyTable;
use crate::*;

fn def(n: u32) -> DefId {
    Idx::from_raw(RawIdx::from(n))
}

fn xaf() -> Cur {
    Cur::Const(CurrencyCode::new("XAF", &CurrencyTable::iso()).unwrap())
}

fn usd() -> Cur {
    Cur::Const(CurrencyCode::new("USD", &CurrencyTable::iso()).unwrap())
}

fn scale(n: u8) -> Scale {
    Scale::new(n).unwrap()
}

/// Commonly used types.
struct T {
    int: TyId,
    reason: TyId,
    amount: TyId,
    money: TyId,
    hold: TyId,
    quote: TyId,
}

fn common(cx: &mut TyCtxt) -> T {
    T {
        int: cx.intern(Ty::Int),
        reason: cx.intern(Ty::Reason),
        amount: cx.intern(Ty::Amount(xaf(), scale(0))),
        money: cx.intern(Ty::Money(xaf(), scale(0))),
        hold: cx.intern(Ty::Hold(xaf(), HoldName::Rigid(0))),
        quote: cx.intern(Ty::Quote(usd(), xaf())),
    }
}

#[test]
fn interning_is_structural() {
    let mut cx = TyCtxt::new();
    let a = cx.intern(Ty::Amount(xaf(), scale(0)));
    assert_eq!(cx.intern(Ty::Amount(xaf(), scale(0))), a);
    // Currency and scale are part of the type.
    assert_ne!(cx.intern(Ty::Amount(xaf(), scale(2))), a);
    assert_ne!(cx.intern(Ty::Amount(usd(), scale(0))), a);
    assert_ne!(cx.intern(Ty::Money(xaf(), scale(0))), a);
    assert_eq!(cx.get(a), &Ty::Amount(xaf(), scale(0)));
    // Effect rows are normalised before interning.
    let unit = cx.unit();
    let f1 = cx.intern(Ty::Fn {
        params: vec![],
        ret: unit,
        effects: vec![Effect::Notify, Effect::Ledger, Effect::Notify],
    });
    let f2 = cx.intern(Ty::Fn {
        params: vec![],
        ret: unit,
        effects: vec![Effect::Ledger, Effect::Notify],
    });
    assert_eq!(f1, f2);
}

#[test]
fn type_level_constants_are_validated() {
    let iso = CurrencyTable::iso();
    assert_eq!(
        CurrencyCode::new("XAF", &iso)
            .map(|c| c.as_str().to_owned())
            .as_deref(),
        Some("XAF")
    );
    assert!(CurrencyCode::new("XYZ", &iso).is_none());
    assert!(CurrencyCode::new("xaf", &iso).is_none());
    assert_eq!(Scale::new(6), Some(Scale::Const(6)));
    assert!(Scale::new(7).is_none(), "scales are 0..=6 (01 §3)");
}

#[test]
fn scalars_and_handles_are_copy_money_and_evidence_linear_quotes_affine() {
    let mut cx = TyCtxt::new();
    let t = common(&mut cx);
    for ty in [
        Ty::Int,
        Ty::Decimal,
        Ty::Bool,
        Ty::String,
        Ty::Duration,
        Ty::Percent,
        Ty::Msisdn,
        Ty::Currency,
        Ty::Reason,
        Ty::Insufficient,
        Ty::MerchantCode,
        Ty::IdemKey,
        Ty::Instant,
        Ty::Account(xaf()),
        Ty::Handle(Handle::Wallet),
        Ty::Handle(Handle::CollectionAccount),
        Ty::Error,
    ] {
        let id = cx.intern(ty.clone());
        assert_eq!(cx.kind(id), Kind::Copy, "{ty:?}");
    }
    assert_eq!(cx.kind(t.amount), Kind::Copy);
    assert_eq!(cx.kind(t.quote), Kind::Affine);
    // A PIN may reach at most one operation, and may go unused (ADR-0026 (g)).
    let pin = cx.intern(Ty::Pin);
    assert_eq!(cx.kind(pin), Kind::Affine);
    let pin_and_code = cx.intern(Ty::Tuple(vec![pin, t.int]));
    assert_eq!(cx.kind(pin_and_code), Kind::Affine);
    // Functions are Copy: no closure captures a linear value (ADR-0026 (h)).
    let f = cx.intern(Ty::Fn {
        params: vec![pin],
        ret: t.money,
        effects: vec![],
    });
    assert_eq!(cx.kind(f), Kind::Copy);
    let k = HoldName::Rigid(1);
    let unit = cx.unit();
    for ty in [
        Ty::Money(xaf(), scale(0)),
        Ty::Hold(xaf(), k),
        Ty::Collection(def(9), xaf(), k),
        Ty::Remainder(xaf()),
        Ty::Receipt(k),
        Ty::Abort(k),
        Ty::HoldProbe(k),
        Ty::Probe(unit),
        Ty::Infer(0),
    ] {
        let id = cx.intern(ty.clone());
        assert_eq!(cx.kind(id), Kind::Linear, "{ty:?}");
    }
}

#[test]
fn outcomes_are_linear_because_of_probe() {
    let mut cx = TyCtxt::new();
    let t = common(&mut cx);
    let unit = cx.unit();
    let plain = cx.intern(Ty::Outcome(unit));
    let of_int = cx.intern(Ty::Outcome(t.int));
    let held = cx.intern(Ty::HoldOutcome(HoldName::Rigid(3)));
    assert_eq!(cx.kind(plain), Kind::Linear);
    assert_eq!(cx.kind(of_int), Kind::Linear);
    assert_eq!(cx.kind(held), Kind::Linear);
    // `Result<T, Reason>` with T Copy is Copy (§2.3); with T Linear it is Linear.
    let ok_unit = cx.intern(Ty::Result(unit, t.reason));
    let ok_money = cx.intern(Ty::Result(t.money, t.reason));
    let ok_quote = cx.intern(Ty::Result(t.quote, t.reason));
    assert_eq!(cx.kind(ok_unit), Kind::Copy);
    assert_eq!(cx.kind(ok_money), Kind::Linear);
    assert_eq!(cx.kind(ok_quote), Kind::Affine);
}

#[test]
fn tuples_take_the_greatest_kind() {
    let mut cx = TyCtxt::new();
    let t = common(&mut cx);
    let unit = cx.unit();
    let copy = cx.intern(Ty::Tuple(vec![t.int, t.amount]));
    let affine = cx.intern(Ty::Tuple(vec![t.int, t.quote]));
    let linear = cx.intern(Ty::Tuple(vec![t.amount, t.quote, t.money]));
    assert_eq!(cx.kind(unit), Kind::Copy);
    assert_eq!(cx.kind(copy), Kind::Copy);
    assert_eq!(cx.kind(affine), Kind::Affine);
    assert_eq!(cx.kind(linear), Kind::Linear);
}

#[test]
fn lists_take_their_element_kind() {
    let mut cx = TyCtxt::new();
    let t = common(&mut cx);
    let ints = cx.intern(Ty::List(t.int));
    let quotes = cx.intern(Ty::List(t.quote));
    let packed = cx.intern(Ty::Exists(t.hold));
    let holds = cx.intern(Ty::List(packed));
    let pair = cx.intern(Ty::Tuple(vec![t.int, packed]));
    let parts = cx.intern(Ty::List(pair)); // `[(T, Hold<C>)]` from `split_by`
    let some_money = cx.intern(Ty::Option(t.money));
    assert_eq!(cx.kind(ints), Kind::Copy);
    assert_eq!(cx.kind(quotes), Kind::Affine);
    assert_eq!(cx.kind(packed), Kind::Linear);
    assert_eq!(cx.kind(holds), Kind::Linear);
    assert_eq!(cx.kind(parts), Kind::Linear);
    assert_eq!(cx.kind(some_money), Kind::Linear);
}

#[test]
fn records_and_enums_take_the_greatest_field_kind() {
    let mut cx = TyCtxt::new();
    let t = common(&mut cx);
    let string = cx.intern(Ty::String);
    let msisdn = cx.intern(Ty::Msisdn);

    // type Employee = { id: String, msisdn: Msisdn, salary: Amount<XAF,0> }
    let employee = def(0);
    cx.define_adt(employee, AdtDef::Record(vec![string, msisdn, t.amount]));
    let employee_ty = cx.intern(Ty::Record(employee, vec![]));
    assert_eq!(cx.kind(employee_ty), Kind::Copy);

    // type Payout = { to: Msisdn, funds: Money<XAF,0> }
    let payout = def(1);
    cx.define_adt(payout, AdtDef::Record(vec![msisdn, t.money]));
    let payout_ty = cx.intern(Ty::Record(payout, vec![]));
    assert_eq!(cx.kind(payout_ty), Kind::Linear);

    // type Pair<A, B> = { first: A, second: B }: the kind depends on the arguments.
    let pair = def(2);
    let (a, b) = (cx.intern(Ty::Param(0)), cx.intern(Ty::Param(1)));
    cx.define_adt(pair, AdtDef::Record(vec![a, b]));
    let copy_pair = cx.intern(Ty::Record(pair, vec![t.int, employee_ty]));
    let affine_pair = cx.intern(Ty::Record(pair, vec![t.int, t.quote]));
    let linear_pair = cx.intern(Ty::Record(pair, vec![t.quote, payout_ty]));
    assert_eq!(cx.kind(copy_pair), Kind::Copy);
    assert_eq!(cx.kind(affine_pair), Kind::Affine);
    assert_eq!(cx.kind(linear_pair), Kind::Linear);

    // type Status = Pending | Done(Amount<XAF,0>)
    let status = def(3);
    cx.define_adt(status, AdtDef::Enum(vec![vec![], vec![t.amount]]));
    let status_ty = cx.intern(Ty::Enum(status, vec![]));
    assert_eq!(cx.kind(status_ty), Kind::Copy);
    // type Payment = Pending | Done(Amount<XAF,0>) | Paid(Money<XAF,0>)
    let paid = def(4);
    cx.define_adt(
        paid,
        AdtDef::Enum(vec![vec![], vec![t.amount], vec![t.money]]),
    );
    let paid_ty = cx.intern(Ty::Enum(paid, vec![]));
    assert_eq!(cx.kind(paid_ty), Kind::Linear);
}

#[test]
fn recursive_types_terminate() {
    let mut cx = TyCtxt::new();
    let t = common(&mut cx);
    // type Tree = Leaf(Amount<XAF,0>) | Node([Tree])
    let tree = def(0);
    let tree_ty = cx.intern(Ty::Enum(tree, vec![]));
    let forest = cx.intern(Ty::List(tree_ty));
    cx.define_adt(tree, AdtDef::Enum(vec![vec![t.amount], vec![forest]]));
    assert_eq!(cx.kind(tree_ty), Kind::Copy);
    // type Chain = Link(Money<XAF,0>, [Chain]) | End
    let chain = def(1);
    let chain_ty = cx.intern(Ty::Enum(chain, vec![]));
    let chains = cx.intern(Ty::List(chain_ty));
    cx.define_adt(chain, AdtDef::Enum(vec![vec![t.money, chains], vec![]]));
    assert_eq!(cx.kind(chain_ty), Kind::Linear);
}
