//! Resolving escalations in the simulator (ADR-0058, Q-R4): after a run, the simulated
//! operations team resolves what it left, and conservation, agreement, evidence once,
//! maker-checker and no orphan hold across the resolutions. One deliberately broken scenario per
//! new invariant shows that each check can fail.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use nolos_currency::CurrencyTable;
use nolos_driver::SourceModule;
use nolos_sim::check::{after, unresolved, Violation};
use nolos_sim::faults::FaultSet;
use nolos_sim::ledger::HoldState;
use nolos_sim::resolve::{resolve_all, RECEIVED_DESTINATION, SUSPENSE_DESTINATION};
use nolos_sim::testing::{run_case, CUSTOMER};
use nolos_sim::world::World;
use nolos_sim::{Amount, Program, Sabotage, SimError, Value};
use nolos_span::SourceMap;

const SOURCE: &str = r#"import rails::mojaloop
import rails::gsma
rail Switch : Mojaloop_FSPIOP_v1_1 { idempotency = replay }
rail Momo : GsmaMM_v1_2 { idempotency = reject }

flow pay(w: Wallet, to: Msisdn, key: IdemKey) {
  match w.reserve(3000 XAF, expires = 10m) {
    Ok(h) => match Switch::transfer(h, to, key.derive("a")) {
      Committed(r) => h.post(r)
      Aborted(a) => h.void(a)
      Unknown(q) => escalate(h, q)
    }
    Err(_) => sms(to, "no funds a")
  }
  match w.reserve(1000 XAF, expires = 10m) {
    Ok(g) => match Switch::transfer(g, to, key.derive("b")) {
      Committed(r) => g.post(r)
      Aborted(a) => g.void(a)
      Unknown(q) => escalate(g, q)
    }
    Err(_) => sms(to, "no funds b")
  }
  match w.reserve(200 XAF, expires = 2m) {
    Ok(k) => escalate(k.capture())
    Err(_) => sms(to, "no funds c")
  }
  let c = Momo::expect(500 XAF, expires = 2m)
  match Momo::debit(c, to, key.derive("c")) {
    Committed(rc) => w.credit(c.post(rc))
    Aborted(ac) => c.void(ac)
    Unknown(qc) => escalate(c, qc)
  }
}
"#;

const SWITCH: &str = "res::Switch";
const MOMO: &str = "res::Momo";

fn program(sabotage: Sabotage) -> Program {
    let mut sources = SourceMap::new();
    let file = sources
        .add("res.nolos".to_owned(), SOURCE.to_owned())
        .unwrap();
    let inputs = [SourceModule {
        path: "res".into(),
        file,
    }];
    let currencies = CurrencyTable::iso();
    let checked = nolos_driver::check(&sources, &inputs, None, &currencies).unwrap();
    let errors: Vec<_> = checked
        .diagnostics
        .iter()
        .filter(|d| d.is_error())
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    let ir = nolos_driver::lower_ir(&checked, &currencies).unwrap();
    nolos_driver::verify_ir(&ir).unwrap();
    let mut p = Program::new(ir);
    p.sabotage = sabotage;
    p.step_limit = Some(200_000);
    p
}

fn faults(list: &[(&str, Option<Value>)]) -> FaultSet {
    let mut set = FaultSet::default();
    for (name, arg) in list {
        let args: Vec<Value> = arg.iter().cloned().collect();
        set.add(name, &args).unwrap();
    }
    set
}

/// Runs `pay` with `switch` and `momo` faults, then resolves with `threshold` per currency.
fn resolved(
    sabotage: Sabotage,
    switch: &[(&str, Option<Value>)],
    momo: &[(&str, Option<Value>)],
    threshold: Option<i128>,
) -> (World, Vec<Violation>) {
    let p = program(sabotage);
    let prepare = |w: &mut World| -> Result<Vec<Value>, SimError> {
        let wallet = w
            .ledger
            .open_wallet("w", &[Amount::of(100_000, "XAF", 0)?])?;
        Ok(vec![
            wallet,
            Value::Str(CUSTOMER.into()),
            Value::Str("k-res".into()),
        ])
    };
    let mut by = BTreeMap::new();
    by.insert(SWITCH.to_owned(), faults(switch));
    by.insert(MOMO.to_owned(), faults(momo));
    let r = run_case(&p, "res::pay", &prepare, &by, &FaultSet::default());
    assert!(r.result.is_ok(), "{:?}", r.result);
    assert!(
        r.violations.is_empty(),
        "before resolution: {:?}",
        r.violations
    );
    let mut w = *r.world.unwrap();
    if let Some(t) = threshold {
        w.ledger.second_approver_above.insert("XAF".into(), t);
    }
    resolve_all(&mut w, &p).unwrap();
    let mut v = after(&w);
    v.extend(unresolved(&w));
    (w, v)
}

const fn ms(n: i128) -> Option<Value> {
    Some(Value::Int(n))
}

fn states(w: &World) -> Vec<HoldState> {
    w.ledger
        .order
        .iter()
        .filter_map(|id| w.ledger.holds.get(id).map(|h| h.state))
        .collect()
}

fn has(v: &[Violation], invariant: &str) -> bool {
    v.iter().any(|x| x.invariant == invariant)
}

#[test]
fn late_commits_are_delivered_and_received() {
    let (w, v) = resolved(
        Sabotage::default(),
        &[("timeout", None), ("late_success", ms(5_000))],
        &[("timeout", None), ("late_success", ms(5_000))],
        Some(1_000_000),
    );
    assert!(v.is_empty(), "{v:?}");
    use HoldState::*;
    assert_eq!(states(&w), [Delivered, Delivered, Captured, Resolved]);
    assert_eq!(w.ledger.raw("outbound:res::Switch", "XAF"), 4_000);
    assert_eq!(w.ledger.raw(RECEIVED_DESTINATION, "XAF"), 500);
    assert_eq!(w.ledger.raw("suspense", "XAF"), 0);
    assert_eq!(w.ledger.raw(SUSPENSE_DESTINATION, "XAF"), 200);
    let outcomes: Vec<&str> = w.ledger.resolutions.iter().map(|r| r.outcome).collect();
    assert_eq!(outcomes, ["delivered", "delivered", "received", "released"]);
}

#[test]
fn late_failures_and_lost_requests_are_refunded_and_not_received() {
    for fate in [("late_failure", ms(5_000)), ("not_found", ms(1_000))] {
        let (w, v) = resolved(
            Sabotage::default(),
            &[("timeout", None), fate.clone()],
            &[("timeout", None), fate.clone()],
            Some(1_000_000),
        );
        assert!(v.is_empty(), "{fate:?}: {v:?}");
        use HoldState::*;
        assert_eq!(
            states(&w),
            [Refunded, Refunded, Captured, Resolved],
            "{fate:?}"
        );
        assert_eq!(
            w.ledger.balance(&Value::Wallet("w".into()), "XAF").unwrap(),
            100_000 - 200
        );
    }
}

#[test]
fn a_smaller_commit_is_delivered_in_part_from_the_statement() {
    let (w, v) = resolved(
        Sabotage::default(),
        &[(
            "commit_amount",
            Some(Value::Amount(Amount::of(700, "XAF", 0).unwrap())),
        )],
        &[],
        Some(1_000_000),
    );
    assert!(v.is_empty(), "{v:?}");
    let partial: Vec<_> = w
        .ledger
        .resolutions
        .iter()
        .filter(|r| r.outcome == "partially_delivered")
        .map(|r| r.evidence.0)
        .collect();
    assert_eq!(partial, ["statement_line", "statement_line"]);
    assert_eq!(w.ledger.raw("outbound:res::Switch", "XAF"), 1_400);
}

#[test]
fn a_request_the_rail_never_decides_stays_open() {
    let (w, v) = resolved(
        Sabotage::default(),
        &[("timeout", None), ("stuck_pending", None)],
        &[],
        Some(1_000_000),
    );
    assert!(v.is_empty(), "{v:?}");
    use HoldState::*;
    assert_eq!(states(&w)[..2], [Escalated, Escalated]);
}

#[test]
fn above_the_threshold_two_people_approve() {
    let (w, v) = resolved(
        Sabotage::default(),
        &[("timeout", None), ("late_success", ms(5_000))],
        &[],
        Some(1_500),
    );
    assert!(v.is_empty(), "{v:?}");
    let approvers: Vec<usize> = w
        .ledger
        .resolutions
        .iter()
        .map(|r| r.approvers.len())
        .collect();
    // 3 000 needs two; 1 000 and the 200 in suspense need one.
    assert_eq!(approvers, [2, 1, 1]);
}

// --- each new check can fail -----------------------------------------------------------------

const LATE_COMMIT: &[(&str, Option<Value>)] = &[("timeout", None), ("late_success", ms(5_000))];

#[test]
fn agreement_fails_when_the_team_resolves_against_the_evidence() {
    let s = Sabotage {
        resolve_against_evidence: true,
        ..Sabotage::default()
    };
    let (_, v) = resolved(s, LATE_COMMIT, &[], Some(1_000_000));
    assert!(has(&v, "agreement"), "{v:?}");
}

#[test]
fn evidence_once_fails_when_evidence_is_reused() {
    let s = Sabotage {
        reuse_evidence: true,
        ..Sabotage::default()
    };
    let (_, v) = resolved(s, LATE_COMMIT, &[], Some(1_000_000));
    assert!(has(&v, "evidence once"), "{v:?}");
}

#[test]
fn maker_checker_fails_with_a_single_approver() {
    let s = Sabotage {
        single_approver: true,
        ..Sabotage::default()
    };
    let (_, v) = resolved(s, LATE_COMMIT, &[], Some(100));
    assert!(has(&v, "maker-checker"), "{v:?}");
}

#[test]
fn conservation_fails_when_a_refund_moves_nothing() {
    let s = Sabotage {
        refund_without_moving: true,
        ..Sabotage::default()
    };
    let (_, v) = resolved(
        s,
        &[("timeout", None), ("late_failure", ms(5_000))],
        &[],
        Some(1_000_000),
    );
    assert!(has(&v, "conservation"), "{v:?}");
}

#[test]
fn no_orphan_fails_when_escalations_are_left_open() {
    let s = Sabotage {
        leave_escalations_open: true,
        ..Sabotage::default()
    };
    let (_, v) = resolved(s, LATE_COMMIT, &[], Some(1_000_000));
    assert!(has(&v, "no orphan"), "{v:?}");
}
