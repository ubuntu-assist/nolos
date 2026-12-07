//! Callbacks in the simulator (P1.3, ADR-0068 decision 6), on `tests/packages/callbacks`: a rail
//! that calls back reports each decision once, and the runtime records it and makes its key's
//! reconciliation due at once. A lost callback leaves the poll to settle it; a duplicate one is
//! recorded once. A callback is a hint: the lookup still decides.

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
/// The flows' `every`.
const EVERY: i128 = 30_000;

fn program() -> Program {
    let (module, rails) = common::package("tests/packages/callbacks");
    let mut p = Program::new(module);
    p.rails = rails;
    p
}

/// `pay::<flow>_<binding>` (`send` or `collect`; `hm`, `jw` or `mt`) under `fault`.
fn run(flow: &str, binding: &str, fault: &str, arg: Option<i128>) -> TestRun {
    run_with(flow, binding, fault, arg, &FaultSet::default())
}

/// [`run`], with the process's faults.
fn run_with(
    flow: &str,
    binding: &str,
    fault: &str,
    arg: Option<i128>,
    process: &FaultSet,
) -> TestRun {
    let p = program();
    let mut set = FaultSet::default();
    let args: Vec<Value> = arg.map(Value::Int).into_iter().collect();
    set.add(fault, &args).unwrap();
    let name = match binding {
        "hm" => "Hm",
        "jw" => "Jw",
        _ => "Mt",
    };
    let faults = BTreeMap::from([(format!("pay::{name}"), set)]);
    let send = flow == "send";
    let prepare = move |w: &mut World| -> Result<Vec<Value>, SimError> {
        let xaf = Value::Amount(Amount::of(3_000, "XAF", 0)?);
        let shop = w.ledger.open_wallet("shop", &[])?;
        if send {
            let wallet = w
                .ledger
                .open_wallet("w", &[Amount::of(10_000, "XAF", 0)?])?;
            Ok(vec![
                wallet,
                Value::Str("+237670000050".into()),
                xaf,
                Value::Str("k-cb".into()),
            ])
        } else {
            Ok(vec![
                Value::Str("+237670000051".into()),
                shop,
                xaf,
                Value::Str("k-cb".into()),
            ])
        }
    };
    run_case(
        &p,
        &format!("pay::{flow}_{binding}"),
        &prepare,
        &faults,
        process,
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
fn a_decision_is_called_back_once_on_every_scheme() {
    for b in ["hm", "jw", "mt"] {
        for flow in ["send", "collect"] {
            let w = world(&run(flow, b, "ok", None)).clone();
            assert_eq!(w.callbacks.len(), 1, "{flow}_{b}");
            assert!(w.callbacks.iter().all(|c| c.acted), "{flow}_{b}");
            assert_eq!(w.callbacks[0].event.fate, "Committed", "{flow}_{b}");
            let failed = world(&run(flow, b, "fail", None)).clone();
            assert_eq!(failed.callbacks.len(), 1, "{flow}_{b}");
            assert_eq!(failed.callbacks[0].event.fate, "Aborted", "{flow}_{b}");
        }
    }
}

#[test]
fn a_callback_makes_the_reconciliation_due_before_its_next_poll() {
    for flow in ["send", "collect"] {
        // The rail decides 10 s after the request; the row would poll at 30 s.
        let r = run(flow, "hm", "late_success", Some(10_000));
        let w = world(&r);
        assert_eq!(w.callbacks.len(), 1, "{flow}");
        assert_eq!(only_hold(w), HoldState::Posted, "{flow}");
        // Settled when the callback came, not at the poll; and by a lookup.
        assert!(w.now < START + EVERY, "{flow}: settled at {}", w.now);
        assert_eq!(w.rails.lookups.len(), 1, "{flow}");
    }
}

#[test]
fn a_lost_callback_leaves_the_poll_to_settle_it() {
    for flow in ["send", "collect"] {
        let w = world(&run(flow, "jw", "lost_callback", None)).clone();
        assert!(w.callbacks.is_empty(), "{flow}");
        assert_eq!(only_hold(&w), HoldState::Posted, "{flow}");
        assert!(w.now >= START + EVERY, "{flow}: settled at {}", w.now);
    }
}

#[test]
fn a_duplicate_callback_is_recorded_once_on_payouts_too() {
    for flow in ["send", "collect"] {
        let r = run(flow, "mt", "duplicate_callback", None);
        let w = world(&r);
        assert_eq!(w.callbacks.len(), 1, "{flow}");
        assert!(
            w.rails
                .used
                .contains(&("pay::Mt".to_owned(), "duplicate_callback")),
            "{flow}"
        );
        assert_eq!(w.rails.posts.len(), 1, "{flow}");
    }
}

#[test]
fn a_crash_at_any_point_of_receiving_a_callback_settles_once() {
    for flow in ["send", "collect"] {
        let mut k = 1;
        loop {
            let mut crash = FaultSet::default();
            crash.add("crash_after", &[Value::Int(k)]).unwrap();
            let r = run_with(flow, "hm", "late_success", Some(10_000), &crash);
            let w = world(&r);
            // Past the run's last effect: no process crashed.
            if w.restarts == 0 {
                break;
            }
            // A crash before the request left the write-ahead unsent: it is never resent, and
            // the hold is escalated (ADR-0046). Once sent, the rail calls back once, and it is
            // recorded and acted on once.
            let sent = w.rails.posts.len();
            assert!(sent <= 1, "{flow} crash_after({k})");
            let want = if sent == 1 {
                HoldState::Posted
            } else {
                HoldState::Escalated
            };
            assert_eq!(only_hold(w), want, "{flow} crash_after({k})");
            assert_eq!(w.callbacks.len(), sent, "{flow} crash_after({k})");
            assert!(
                w.callbacks.iter().all(|c| c.acted),
                "{flow} crash_after({k})"
            );
            k += 1;
            assert!(k < 200, "{flow}: the sweep did not end");
        }
        // Every point of a run that receives a callback, `commit:callback` among them.
        assert!(k > 3, "{flow}: {k}");
    }
}
