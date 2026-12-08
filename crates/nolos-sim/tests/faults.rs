//! The fault vocabulary of `08` §3 on the simulator (ADR-0047): each fault runs on an example
//! flow with fixture arguments, holds every invariant of ADR-0046, and differs from `ok` in what
//! it is for. `examples/tests.nolos` passes unchanged.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use nolos_sim::faults::FaultSet;
use nolos_sim::ledger::HoldState;
use nolos_sim::testing::{run_flow, run_test, TestRun};
use nolos_sim::world::{RowState, World};
use nolos_sim::{Sabotage, Value};

mod common;
use common::*;

/// `flow` of the examples with `fault` (and its argument) on every binding.
fn with(flow: &str, fault: &str, args: &[Value]) -> TestRun {
    let p = program(examples(), Sabotage::default());
    let mut set = FaultSet::default();
    if fault != "none" {
        set.add(fault, args).unwrap();
    }
    run_flow(&p, flow, &set, Some(fault))
}

fn world(r: &TestRun) -> &World {
    r.world.as_deref().expect("the run left a world")
}

/// Every invariant held.
fn clean(r: &TestRun) {
    assert!(
        r.passed(),
        "{} [{:?}]: {:?} {:?}",
        r.name,
        r.fault,
        r.result,
        r.violations
    );
}

/// The state of the run's only hold (the flow's own).
fn hold(r: &TestRun) -> HoldState {
    let w = world(r);
    let id = w.ledger.order.first().expect("a hold");
    w.ledger.state(id).unwrap()
}

fn kinds(r: &TestRun) -> Vec<String> {
    world(r).journal.iter().map(|e| e.kind.clone()).collect()
}

fn ms(n: i128) -> Value {
    Value::Int(n * 1_000)
}

const P2P: &str = "p2p::p2p";
const PAY: &str = "merchant_pay::pay";

#[test]
fn tests_nolos_passes_unchanged() {
    let p = program(examples(), Sabotage::default());
    let r = run_test(
        &p,
        "tests::cash_out_survives_late_success",
        &FaultSet::default(),
        None,
    );
    clean(&r);
    // The customer was charged 5,100 XAF once, at the rail.
    let w = world(&r);
    assert_eq!(
        w.rails.balances.get(nolos_sim::testing::CUSTOMER),
        Some(&(100_000 - 5_100))
    );
}

#[test]
fn ok_is_the_baseline() {
    let r = with(P2P, "ok", &[]);
    clean(&r);
    assert_eq!(hold(&r), HoldState::Posted);
    assert_eq!(world(&r).rails.posts.len(), 1);
    assert!(world(&r).rails.lookups.is_empty());
    assert!(world(&r).defers.is_empty());
}

#[test]
fn fail_voids_the_hold() {
    let r = with(P2P, "fail", &[Value::Str("declined".into())]);
    clean(&r);
    assert_eq!(hold(&r), HoldState::Voided);
}

#[test]
fn timeout_and_http_5xx_but_done_are_followed_by_exactly_one_lookup() {
    for fault in ["timeout", "http_5xx_but_done"] {
        let r = with(P2P, fault, &[]);
        clean(&r);
        assert_eq!(world(&r).rails.lookups.len(), 1, "{fault}");
        assert_eq!(world(&r).rails.posts.len(), 1, "{fault}");
        assert_eq!(hold(&r), HoldState::Posted, "{fault}");
    }
}

#[test]
fn duplicate_rejected_is_unknown_with_no_lookup_and_reconciled_by_polling() {
    let r = with(P2P, "duplicate_rejected", &[]);
    clean(&r);
    assert_eq!(world(&r).rails.posts.len(), 1);
    assert_eq!(
        world(&r).defers.len(),
        1,
        "the 409 is Unknown: a defer reconciles it"
    );
    assert_eq!(world(&r).defers[0].arm.as_deref(), Some("committed"));
    assert_eq!(hold(&r), HoldState::Posted);
}

#[test]
fn late_success_and_late_failure_are_settled_by_the_defer() {
    let r = with(P2P, "late_success", &[ms(30)]);
    clean(&r);
    assert_eq!(world(&r).defers[0].arm.as_deref(), Some("committed"));
    assert_eq!(hold(&r), HoldState::Posted);
    let r = with(P2P, "late_failure", &[ms(30)]);
    clean(&r);
    assert_eq!(world(&r).defers[0].arm.as_deref(), Some("aborted"));
    assert_eq!(hold(&r), HoldState::Voided);
}

#[test]
fn stuck_pending_times_out_and_escalates() {
    let r = with(P2P, "stuck_pending", &[]);
    clean(&r);
    assert_eq!(world(&r).defers[0].arm.as_deref(), Some("timeout"));
    assert_eq!(hold(&r), HoldState::Escalated);
}

#[test]
fn lost_callback_is_learned_by_polling_only() {
    let r = with(P2P, "lost_callback", &[]);
    clean(&r);
    let w = world(&r);
    assert_eq!(w.defers.len(), 1);
    assert_eq!(w.defers[0].arm.as_deref(), Some("committed"));
    assert!(
        !w.rails.lookups.is_empty(),
        "the outcome came from a status poll"
    );
}

#[test]
fn not_found_records_a4_evidence_and_escalates() {
    let r = with(P2P, "not_found", &[ms(30)]);
    clean(&r);
    assert!(
        kinds(&r).contains(&"never_received".to_owned()),
        "{:?}",
        kinds(&r)
    );
    assert_eq!(hold(&r), HoldState::Escalated);
    assert!(
        world(&r).rails.requests.is_empty(),
        "the rail never received it"
    );
}

#[test]
fn late_success_after_abort_is_reported_as_the_rail_breaking_a1() {
    let r = with(P2P, "late_success_after_abort", &[ms(30)]);
    assert!(r.result.is_ok(), "{:?}", r.result);
    // The rail's fault, reported as such, and nothing reported as the program's.
    let reported: Vec<&str> = r.violations.iter().map(|v| v.invariant).collect();
    assert_eq!(
        reported,
        ["rail honesty (A1)"],
        "the late commit must be reported: {:?}",
        r.violations
    );
    assert_eq!(hold(&r), HoldState::Voided);
    // P1.4 (ADR-0065): the runtime journaled the contradiction once and opened one exception
    // for it, and moved no money: the hold stays voided and the sender keeps the refund.
    let w = world(&r);
    let entries: Vec<_> = w
        .journal
        .iter()
        .filter(|e| e.kind == "rail_contradiction")
        .collect();
    assert_eq!(entries.len(), 1, "{:?}", kinds(&r));
    let p = &entries[0].payload;
    assert!(
        p.contains(r#""final":"Aborted""#) && p.contains(r#""reported":"Committed""#),
        "{p}"
    );
    let id = w.ledger.order.first().expect("a hold");
    assert!(p.contains(&format!(r#""holdId":"{id}""#)), "{p}");
    let exceptions: Vec<_> = w
        .ledger
        .escalations
        .iter()
        .filter(|e| e.kind == "exception" && e.context.contains("rail_contradiction"))
        .collect();
    assert_eq!(exceptions.len(), 1, "{:?}", w.ledger.escalations);
    assert_eq!(exceptions[0].hold.as_deref(), Some(id.as_str()));
    // Its ledger is the ledger of a plain failure: the contradiction moved nothing.
    let legs = |w: &World| -> Vec<(String, String, i128)> {
        w.ledger
            .entries
            .iter()
            .map(|e| (e.account.clone(), e.currency.clone(), e.delta))
            .collect()
    };
    let failed = with(P2P, "fail", &[Value::Str("declined".into())]);
    assert_eq!(legs(w), legs(world(&failed)));
}

/// The check of P1.4 (ADR-0065) fails a runtime that never escalated the contradiction, and one
/// that escalated a contradiction the rail never made.
#[test]
fn contradiction_escalated_fails_when_the_runtime_misses_or_invents_one() {
    let r = with(P2P, "late_success_after_abort", &[ms(30)]);
    let mut w = world(&r).clone();
    w.journal.retain(|e| e.kind != "rail_contradiction");
    w.ledger
        .escalations
        .retain(|e| !e.context.contains("rail_contradiction"));
    let v = nolos_sim::check::after(&w);
    assert!(
        v.iter().any(|v| v.invariant == "contradiction escalated"),
        "{v:?}"
    );

    let ok = with(P2P, "ok", &[]);
    let mut w = world(&ok).clone();
    let (binding, key) = w.rails.requests.keys().next().cloned().expect("a request");
    w.emit(
        "rail_contradiction",
        format!(r#"{{"binding":"{binding}","key":"{key}"}}"#),
    );
    let v = nolos_sim::check::after(&w);
    assert!(
        v.iter().any(|v| v.invariant == "contradiction escalated"),
        "{v:?}"
    );
}

#[test]
fn commit_amount_is_unknown_with_one_exception() {
    let r = with(P2P, "commit_amount", &[Value::Amount(amt(999, "XAF", 0))]);
    clean(&r);
    let w = world(&r);
    let exceptions: Vec<&str> = w
        .ledger
        .escalations
        .iter()
        .filter(|e| e.kind == "exception")
        .map(|e| e.context.as_str())
        .collect();
    assert_eq!(exceptions.len(), 1, "{exceptions:?}");
    assert!(
        exceptions[0].contains("\"cause\":\"commit_amount_mismatch\""),
        "{exceptions:?}"
    );
    assert_eq!(
        kinds(&r)
            .iter()
            .filter(|k| *k == "commit_amount_mismatch")
            .count(),
        1
    );
    assert_eq!(hold(&r), HoldState::Escalated);
}

#[test]
fn excess_deposit_goes_to_unattributed() {
    let base = with(PAY, "none", &[]);
    let r = with(PAY, "excess_deposit", &[Value::Amount(amt(5, "XAF", 0))]);
    clean(&base);
    clean(&r);
    assert!(world(&base).ledger.unattributed.is_empty());
    let u: i128 = world(&r)
        .ledger
        .unattributed
        .iter()
        .map(|u| u.amount.minor)
        .sum();
    assert_eq!(u, 5);
}

#[test]
fn deposit_mismatch_is_unknown_with_an_exception() {
    let r = with(PAY, "deposit_mismatch", &[Value::Amount(amt(10, "XAF", 0))]);
    clean(&r);
    let w = world(&r);
    assert!(
        w.ledger
            .escalations
            .iter()
            .any(|e| e.kind == "exception" && e.context.contains("\"cause\":\"short_deposit\"")),
        "{:?}",
        w.ledger.escalations
    );
    assert!(kinds(&r).contains(&"deposit_mismatch".to_owned()));
}

#[test]
fn duplicate_callback_delivers_the_event_twice_and_it_counts_once() {
    let base = with(PAY, "none", &[]);
    let r = with(PAY, "duplicate_callback", &[]);
    clean(&r);
    assert_eq!(world(&base).rails.deliveries, 1);
    assert_eq!(world(&r).rails.deliveries, 2, "delivered twice");
    // Recorded once: the collection account holds what one deposit gave.
    let k = |w: &World| {
        w.ledger
            .balances()
            .filter(|((a, _), _)| a.starts_with("K:"))
            .map(|(_, b)| *b)
            .sum::<i128>()
    };
    assert_eq!(k(world(&r)), k(world(&base)));
}

#[test]
fn crash_after_restarts_the_process_and_ends_like_the_run_without_it() {
    for n in 1..=3 {
        let r = with(P2P, "crash_after", &[Value::Int(n)]);
        // Crash equivalence is one of the invariants `run_flow` checks.
        clean(&r);
        assert_eq!(world(&r).restarts, 1, "crash_after({n})");
    }
}

#[test]
fn host_retry_gets_the_recorded_result_and_runs_the_flow_once() {
    let r = with(P2P, "host_retry", &[Value::Int(2)]);
    clean(&r);
    assert_eq!(world(&r).invoked, 3);
    assert_eq!(world(&r).rails.posts.len(), 1);
}

#[test]
fn reuse_key_is_never_sent() {
    let r = with(P2P, "reuse_key", &[]);
    clean(&r);
    assert!(kinds(&r).contains(&"duplicate_key".to_owned()));
    assert_eq!(
        world(&r).rails.posts.len(),
        1,
        "the second hold's request never left"
    );
    assert!(world(&r).defers.iter().all(|d| d.state == RowState::Done));
}

#[test]
fn two_faults_on_one_facet_are_an_error() {
    let mut set = FaultSet::default();
    set.add("timeout", &[]).unwrap();
    assert!(set.add("duplicate_rejected", &[]).is_err());
    let mut more = FaultSet::default();
    more.add("http_5xx_but_done", &[]).unwrap();
    assert!(set.merge(&more).is_err());
}

/// M4's gate, "all examples pass all fault scenarios" (ADR-0050 decision 6): every example flow
/// with a rail call, against every fault of `08` §3 on every binding, holds every invariant of
/// ADR-0046. `late_success_after_abort` must be reported as the rail breaking A1, and nothing
/// else (ADR-0049 decision 3).
#[test]
fn every_example_flow_passes_every_fault() {
    let module = examples();
    let flows = nolos_sim::diff::rail_flows(&module);
    for want in [
        "p2p::p2p",
        "p2p_fr::p2p",
        "cash_out::cash_out",
        "merchant_pay::pay",
        "remittance::remit",
        "payroll::payroll",
    ] {
        assert!(
            flows.iter().any(|f| f == want),
            "{want} is not found: {flows:?}"
        );
    }
    let p = program(module, Sabotage::default());
    let xaf = |n: i128| Value::Amount(nolos_sim::Amount::of(n, "XAF", 0).unwrap());
    let faults: Vec<(&str, Vec<Value>)> = vec![
        ("ok", vec![]),
        ("fail", vec![Value::Str("declined".into())]),
        ("timeout", vec![]),
        ("late_success", vec![ms(30)]),
        ("late_success", vec![ms(400)]),
        ("late_failure", vec![ms(30)]),
        ("duplicate_callback", vec![]),
        ("lost_callback", vec![]),
        ("stuck_pending", vec![]),
        ("http_5xx_but_done", vec![]),
        ("excess_deposit", vec![xaf(50)]),
        ("reuse_key", vec![]),
        ("host_retry", vec![Value::Int(2)]),
        ("not_found", vec![ms(45)]),
        ("duplicate_rejected", vec![]),
        ("deposit_mismatch", vec![xaf(10)]),
        ("late_success_after_abort", vec![ms(60)]),
        ("commit_amount", vec![xaf(1)]),
        (
            "forged_callback",
            vec![Value::Str("wrong_signature".into())],
        ),
    ];
    // Every fault name of `08` §3 is run: `crash_after` by the per-flow sweep below.
    for name in nolos_sim::faults::ALL {
        assert!(
            *name == "crash_after" || faults.iter().any(|(f, _)| f == name),
            "`{name}` is not run"
        );
    }
    // A fault a flow cannot meet fails loudly (no silent pass): a deposit fault on a payout (no
    // collection).
    let payouts = [
        "p2p::p2p",
        "p2p_fr::p2p",
        "payroll::payroll",
        "remittance::remit",
    ];
    let deposit = ["excess_deposit", "deposit_mismatch", "duplicate_callback"];
    let mut failed = Vec::new();
    for flow in &flows {
        for (fault, args) in &faults {
            let mut set = FaultSet::default();
            set.add(fault, args).unwrap();
            let r = nolos_sim::testing::run_flow(&p, flow, &set, Some(fault));
            let not_applied = match &r.result {
                Err(nolos_sim::SimError::Fault(m)) => m.contains("did not apply"),
                _ => false,
            };
            // No built-in adapter calls back (ADR-0068 decision 7): a forged callback has nothing
            // to forge, and fails loudly on every flow (ADR-0069).
            let forged = *fault == "forged_callback";
            if forged || (deposit.contains(fault) && payouts.contains(&flow.as_str())) {
                if !not_applied {
                    failed.push(format!(
                        "{flow} with {fault}: should fail loudly, got {:?}",
                        r.result
                    ));
                }
                continue;
            }
            let a1: Vec<_> = r
                .violations
                .iter()
                .filter(|v| v.invariant == "rail honesty (A1)")
                .collect();
            let others: Vec<_> = r
                .violations
                .iter()
                .filter(|v| v.invariant != "rail honesty (A1)")
                .collect();
            let sent = r
                .world
                .as_deref()
                .is_some_and(|w| !w.rails.posts.is_empty());
            let a1_ok = if *fault == "late_success_after_abort" && sent {
                !a1.is_empty()
            } else {
                a1.is_empty()
            };
            if r.result.is_err() || !others.is_empty() || !a1_ok {
                failed.push(format!(
                    "{flow} with {fault}{args:?}: {:?} {:?}",
                    r.result, r.violations
                ));
            }
        }
    }
    // The per-flow crash sweep (`docs/10-testing.md` §1): `n` is the flow's effects in its run
    // with no fault; `crash_after(k)` for every `k` in `1..=n` passes, and `crash_after(n + 1)`
    // fails loudly. The table is printed and kept in `target/crash-sweeps/faults.md`.
    let mut rows = Vec::new();
    for flow in &flows {
        let n = nolos_sim::testing::run_flow(&p, flow, &FaultSet::default(), None).effects;
        let before = failed.len();
        for k in 1..=n {
            let k = i128::try_from(k).unwrap();
            let mut set = FaultSet::default();
            set.add("crash_after", &[Value::Int(k)]).unwrap();
            let r = nolos_sim::testing::run_flow(&p, flow, &set, Some("crash_after"));
            if r.result.is_err() || !r.violations.is_empty() {
                failed.push(format!(
                    "{flow} with crash_after({k}): {:?} {:?}",
                    r.result, r.violations
                ));
            }
        }
        let past = i128::try_from(n + 1).unwrap();
        let mut set = FaultSet::default();
        set.add("crash_after", &[Value::Int(past)]).unwrap();
        let r = nolos_sim::testing::run_flow(&p, flow, &set, Some("crash_after"));
        match &r.result {
            Err(nolos_sim::SimError::Fault(m)) if m.contains("did not apply `crash_after") => {}
            other => failed.push(format!(
                "{flow} with crash_after({past}): should fail loudly, got {other:?}"
            )),
        }
        rows.push(SweepRow {
            flow: flow.clone(),
            effects: n,
            run: n + 1,
            passed: failed.len() == before,
        });
    }
    record_sweep("faults", &rows);
    assert!(
        failed.is_empty(),
        "{} failed:\n{}",
        failed.len(),
        failed.join("\n")
    );
}
