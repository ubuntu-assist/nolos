//! A1′ in the simulator (ADR-0064, pilot precondition P1.2): on a rail with
//! `aborts_final = false` and `abort_final_after = 2m` (`tests/packages/non_final_abort`), a
//! reported failure is `Unknown` until two minutes after its first report. A rail that undoes it
//! within that time settles correctly and breaks nothing; one that undoes it later breaks A1′.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::BTreeMap;

use nolos_sim::faults::FaultSet;
use nolos_sim::ledger::HoldState;
use nolos_sim::testing::{run_case, TestRun};
use nolos_sim::world::World;
use nolos_sim::{Amount, Program, SimError, Value};

const BINDING: &str = "pay::Momo";
const D: i128 = 120_000;

fn program() -> Program {
    let (module, rails) = common::package("tests/packages/non_final_abort");
    let mut p = Program::new(module);
    p.rails = rails;
    p.accounts
        .insert("pay::revenue".into(), ("revenue".into(), "XAF".into()));
    p
}

/// `flow` (`send` or `collect`) under `fault` on the binding.
fn run(flow: &str, fault: &str, arg: Option<i128>) -> TestRun {
    let p = program();
    let mut set = FaultSet::default();
    let args: Vec<Value> = arg.map(Value::Int).into_iter().collect();
    set.add(fault, &args).unwrap();
    let faults = BTreeMap::from([(BINDING.to_owned(), set)]);
    let send = flow == "send";
    let prepare = move |w: &mut World| -> Result<Vec<Value>, SimError> {
        let xaf = Value::Amount(Amount::of(3_000, "XAF", 0)?);
        if send {
            let wallet = w
                .ledger
                .open_wallet("w", &[Amount::of(10_000, "XAF", 0)?])?;
            Ok(vec![
                wallet,
                Value::Str("+237670000050".into()),
                xaf,
                Value::Str("k-nf".into()),
            ])
        } else {
            Ok(vec![
                Value::Str("+237670000051".into()),
                xaf,
                Value::Str("k-col".into()),
            ])
        }
    };
    run_case(
        &p,
        &format!("pay::{flow}"),
        &prepare,
        &faults,
        &FaultSet::default(),
    )
}

fn world(r: &TestRun) -> &World {
    assert!(r.result.is_ok(), "{:?}", r.result);
    r.world.as_deref().expect("a world")
}

fn kinds(w: &World, kind: &str) -> usize {
    w.journal.iter().filter(|e| e.kind == kind).count()
}

fn only_hold(w: &World) -> HoldState {
    let states: Vec<HoldState> = w.ledger.holds.values().map(|h| h.state).collect();
    assert_eq!(states.len(), 1, "{states:?}");
    states[0]
}

#[test]
fn a_failure_is_final_only_abort_final_after_its_first_report() {
    let r = run("send", "fail", None);
    let w = world(&r);
    assert!(r.violations.is_empty(), "{:?}", r.violations);
    assert_eq!(only_hold(w), HoldState::Voided);
    assert_eq!(kinds(w, "abort_reported"), 1);
    assert_eq!(kinds(w, "until_before_abort_final"), 0);
    let first = w.ledger.first_abort_at(BINDING, "k-nf").expect("recorded");
    // The arm that voided ran no earlier than the failure became final.
    assert!(w.now >= first + D, "now {} first {first}", w.now);
}

#[test]
fn late_success_within_abort_final_after_settles_and_breaks_nothing() {
    let r = run("send", "late_success_after_abort", Some(60_000));
    let w = world(&r);
    assert!(r.violations.is_empty(), "{:?}", r.violations);
    assert!(w.rails.broken_a1.is_empty(), "{:?}", w.rails.broken_a1);
    assert_eq!(only_hold(w), HoldState::Posted);
    // The rail's late report agreed with the answer the ledger came to (ADR-0065).
    assert_eq!(kinds(w, "rail_contradiction"), 0);
}

#[test]
fn late_success_past_abort_final_after_breaks_a1_prime_and_nothing_else() {
    let r = run("send", "late_success_after_abort", Some(D + 80_000));
    world(&r);
    let invariants: Vec<&str> = r.violations.iter().map(|v| v.invariant).collect();
    assert_eq!(invariants, ["rail honesty (A1)"], "{:?}", r.violations);
    assert!(
        r.violations[0].detail.contains("A1′"),
        "{}",
        r.violations[0].detail
    );
    // P1.4 (ADR-0065): past `abort_final_after` the hold was voided, so the commit contradicts a
    // final answer: one entry, one exception, and the hold stays voided.
    let w = r.world.as_deref().expect("a world");
    assert_eq!(only_hold(w), HoldState::Voided);
    assert_eq!(kinds(w, "rail_contradiction"), 1);
    let exceptions = w
        .ledger
        .escalations
        .iter()
        .filter(|e| e.kind == "exception" && e.context.contains("rail_contradiction"))
        .count();
    assert_eq!(exceptions, 1, "{:?}", w.ledger.escalations);
}

#[test]
fn an_until_before_the_failure_is_final_times_out_and_is_journaled_once() {
    let r = run("collect", "fail", None);
    let w = world(&r);
    assert!(r.violations.is_empty(), "{:?}", r.violations);
    assert_eq!(kinds(w, "until_before_abort_final"), 1);
    assert_eq!(only_hold(w), HoldState::Escalated);
}
