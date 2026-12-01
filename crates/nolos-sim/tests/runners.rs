//! Every simulator runner rejects a fault it does not apply, naming the fault and the runner,
//! instead of ignoring it (prompt 41). The flow, test and session runners check after a run that
//! each fault they were given was used; the durable runner (`run_case`) and the defer runner (the
//! scheduler) check that each fault is on the side that applies it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use nolos_sim::faults::FaultSet;
use nolos_sim::testing::{run_case, run_flow, run_session, run_test, Store};
use nolos_sim::{Sabotage, Sim, SimError, Value};

mod common;
use common::*;

fn set(name: &str, args: &[Value]) -> FaultSet {
    let mut s = FaultSet::default();
    s.add(name, args).unwrap();
    s
}

fn loud(result: &Result<(), SimError>, want: &str) {
    match result {
        Err(SimError::Fault(m)) => assert!(m.contains(want), "{m}"),
        other => panic!("expected a loud fault error ({want}), got {other:?}"),
    }
}

/// A deposit fault on a payout: no collection, so no deposit for it to change.
#[test]
fn the_flow_runner_rejects_a_fault_the_flow_never_meets() {
    let p = program(examples(), Sabotage::default());
    let xaf = Value::Amount(nolos_sim::Amount::of(50, "XAF", 0).unwrap());
    let r = run_flow(&p, "p2p::p2p", &set("excess_deposit", &[xaf]), None);
    loud(&r.result, "the flow runner did not apply `excess_deposit`");
}

/// `crash_after(n)` past the test's last effect never crashes.
#[test]
fn the_test_runner_rejects_a_crash_that_never_happens() {
    let p = program(examples(), Sabotage::default());
    let r = run_test(
        &p,
        "tests::cash_out_survives_late_success",
        &set("crash_after", &[Value::Int(500)]),
        None,
    );
    loud(
        &r.result,
        "the test runner did not apply `crash_after(500)`",
    );
}

/// A wrong PIN: the body makes no request, so the rail fault has nothing to change.
#[test]
fn the_session_runner_rejects_a_fault_no_request_meets() {
    let p = program(examples(), Sabotage::default());
    let r = run_session(
        &p,
        "merchant_pay::PayMerchant",
        &["M1", "5000", "0000"],
        &set("timeout", &[]),
        None,
        Store::Durable,
        None,
    );
    loud(&r.run.result, "the session runner did not apply `timeout`");
}

/// A process fault given to a binding, which the rails never apply.
#[test]
fn the_durable_runner_rejects_a_fault_on_the_wrong_side() {
    let p = program(examples(), Sabotage::default());
    let prepare = |_: &mut nolos_sim::world::World| nolos_sim::diff::fixture_args(&p, "p2p::p2p");
    let mut faults = BTreeMap::new();
    faults.insert(
        "p2p::Switch".to_owned(),
        set("crash_after", &[Value::Int(1)]),
    );
    let r = run_case(&p, "p2p::p2p", &prepare, &faults, &FaultSet::default());
    loud(
        &r.result,
        "the durable runner does not apply `crash_after` on binding `p2p::Switch`",
    );
    // And a rail fault in the process set.
    let r = run_case(
        &p,
        "p2p::p2p",
        &prepare,
        &BTreeMap::new(),
        &set("timeout", &[]),
    );
    loud(
        &r.result,
        "the durable runner does not apply `timeout` in `process`",
    );
}

/// A program fault left on a binding, which the scheduler's arms never apply.
#[test]
fn the_defer_runner_rejects_a_host_fault_on_a_binding() {
    let p = program(examples(), Sabotage::default());
    let mut sim = Sim::with_fixtures(&p).unwrap();
    sim.w
        .rails
        .faults
        .insert("p2p::Switch".to_owned(), set("reuse_key", &[]));
    loud(
        &sim.settle(),
        "the defer runner does not apply `reuse_key` on binding `p2p::Switch`",
    );
}
