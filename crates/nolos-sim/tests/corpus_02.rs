//! Corpus entry 2, corrected (P1.5, ADR-0062 D18): `tests/corpus/02_fixed/`, the payout of
//! `02_webhook_lost_hold_kept.nolos` reconciling on an aggregator whose webhook is real
//! (ADR-0068). The failing entry stays N0102; this program settles the hold whether the webhook
//! comes, comes twice or never comes, and escalates it if the rail never decides.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::collections::BTreeMap;

use nolos_sim::faults::FaultSet;
use nolos_sim::ledger::HoldState;
use nolos_sim::testing::{run_case, TestRun};
use nolos_sim::world::World;
use nolos_sim::{Amount, Program, SimError, Value};

/// The simulator's clock at the start of a run.
const START: i128 = 1_000;
/// The program's `every`.
const EVERY: i128 = 60_000;

fn program() -> Program {
    let (module, rails) = common::package("tests/corpus/02_fixed");
    let mut p = Program::new(module);
    p.rails = rails;
    p
}

/// `payout` under `faults` on the aggregator.
fn run(faults: &[(&str, Option<i128>)]) -> TestRun {
    let p = program();
    let mut set = FaultSet::default();
    for (f, arg) in faults {
        let args: Vec<Value> = arg.map(Value::Int).into_iter().collect();
        set.add(f, &args).unwrap();
    }
    let faults = BTreeMap::from([("payout::Pawa".to_owned(), set)]);
    let prepare = |w: &mut World| -> Result<Vec<Value>, SimError> {
        let wallet = w
            .ledger
            .open_wallet("sender", &[Amount::of(50_000, "XAF", 0)?])?;
        Ok(vec![
            wallet,
            Value::Str("+237670000002".into()),
            Value::Amount(Amount::of(20_000, "XAF", 0)?),
            Value::Str("k-corpus-2".into()),
        ])
    };
    run_case(
        &p,
        "payout::payout",
        &prepare,
        &faults,
        &FaultSet::default(),
    )
}

fn world(r: &TestRun) -> &World {
    assert!(r.result.is_ok(), "{:?}", r.result);
    assert!(r.violations.is_empty(), "{:?}", r.violations);
    r.world.as_deref().expect("a world")
}

fn only_hold(w: &World) -> HoldState {
    let states: Vec<HoldState> = w.ledger.holds.values().map(|h| h.state).collect();
    assert_eq!(states.len(), 1, "{states:?}");
    states[0]
}

#[test]
fn the_webhook_lost_the_poll_alone_settles_the_hold() {
    // The incident: the rail paid out, and its webhook never came.
    let w = world(&run(&[("lost_callback", None)])).clone();
    assert!(w.callbacks.is_empty());
    assert_eq!(only_hold(&w), HoldState::Posted);
    assert_eq!(w.rails.posts.len(), 1);
    // Settled by the reconciliation's first poll, not by a webhook.
    assert!(w.now >= START + EVERY, "settled at {}", w.now);
}

#[test]
fn the_webhook_delivered_twice_settles_the_hold_once() {
    for late in [None, Some(10_000)] {
        let mut faults = vec![("duplicate_callback", None)];
        if late.is_some() {
            faults.push(("late_success", late));
        }
        let r = run(&faults);
        let w = world(&r);
        assert_eq!(w.callbacks.len(), 1, "{late:?}");
        assert_eq!(only_hold(w), HoldState::Posted, "{late:?}");
        assert_eq!(w.rails.posts.len(), 1, "{late:?}");
        // One customer debit: the sender's 50,000 less the 20,000 paid out.
        let sender = w
            .ledger
            .balances()
            .filter(|((a, _), _)| a == "wallet:sender")
            .map(|(_, b)| *b)
            .sum::<i128>();
        assert_eq!(sender, 30_000, "{late:?}");
    }
}

#[test]
fn a_late_webhook_settles_the_hold_before_the_next_poll() {
    let w = world(&run(&[("late_success", Some(10_000))])).clone();
    assert_eq!(w.callbacks.len(), 1);
    assert_eq!(only_hold(&w), HoldState::Posted);
    assert!(w.now < START + EVERY, "settled at {}", w.now);
}

#[test]
fn a_rail_that_never_decides_leaves_the_hold_escalated_not_reserved() {
    let w = world(&run(&[("stuck_pending", None)])).clone();
    assert!(w.callbacks.is_empty());
    assert_eq!(only_hold(&w), HoldState::Escalated);
}
