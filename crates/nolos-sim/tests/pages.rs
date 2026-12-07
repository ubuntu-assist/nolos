//! ADR-0065: a rail contradiction's page is written to the outbox with its exception and entry,
//! sent after that step commits, and exactly once, under `page:<escalation id>`, whatever point
//! the process crashes at.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use nolos_sim::faults::FaultSet;
use nolos_sim::testing::{run_flow, TestRun};
use nolos_sim::{Sabotage, Value};

mod common;
use common::*;

const P2P: &str = "p2p::p2p";

/// `p2p` whose rail commits 30 s after reporting a failure, crashing after effect `crash`.
fn run(crash: Option<usize>, sabotage: Sabotage) -> TestRun {
    let p = program(examples(), sabotage);
    let mut set = FaultSet::default();
    set.add("late_success_after_abort", &[Value::Int(30_000)])
        .unwrap();
    if let Some(n) = crash {
        set.add("crash_after", &[Value::Int(n as i128)]).unwrap();
    }
    run_flow(&p, P2P, &set, Some("late_success_after_abort"))
}

/// The pages the run sent, by id.
fn pages(r: &TestRun) -> Vec<String> {
    let w = r.world.as_deref().expect("a world");
    w.sent
        .iter()
        .filter(|s| s.starts_with("page:"))
        .map(|s| s.split('|').next().unwrap().to_owned())
        .collect()
}

fn program_faults(r: &TestRun) -> Vec<String> {
    r.violations
        .iter()
        .filter(|v| v.invariant != "rail honesty (A1)")
        .map(|v| format!("{}: {}", v.invariant, v.detail))
        .collect()
}

#[test]
fn the_page_is_sent_once_after_the_contradiction_commits() {
    let r = run(None, Sabotage::default());
    assert!(r.result.is_ok(), "{:?}", r.result);
    assert!(program_faults(&r).is_empty(), "{:?}", r.violations);
    let w = r.world.as_deref().unwrap();
    let e = w
        .ledger
        .escalations
        .iter()
        .find(|e| e.context.contains("rail_contradiction"))
        .expect("the exception");
    assert_eq!(pages(&r), [format!("page:{}", e.id)]);
    let page = &w.pages[0];
    assert!(page.sent);
    assert!(
        page.text.contains(r#""reported":"Committed""#),
        "{}",
        page.text
    );
}

/// The contradiction exceptions of the run.
fn contradictions(r: &TestRun) -> usize {
    let w = r.world.as_deref().expect("a world");
    w.ledger
        .escalations
        .iter()
        .filter(|e| e.context.contains("rail_contradiction"))
        .count()
}

/// Whether the run ended, or ended without meeting the fault: a crash right after the
/// write-ahead loses the request (ADR-0025 H1), so the rail never fails it.
fn ended(r: &TestRun) -> bool {
    match &r.result {
        Ok(()) => true,
        Err(e) => e.to_string().contains("did not apply"),
    }
}

/// A crash at every effect of the run, the contradiction's commit included: each contradiction
/// it records is paged exactly once, and nothing but the rail's own A1 break is reported.
#[test]
fn a_crash_at_every_point_sends_the_page_exactly_once() {
    let base = run(None, Sabotage::default());
    assert_eq!(contradictions(&base), 1);
    let mut failed = Vec::new();
    let mut paged_after_restart = 0;
    for n in 1..=base.effects {
        let r = run(Some(n), Sabotage::default());
        let faults = program_faults(&r);
        let sent = pages(&r);
        if !ended(&r) || !faults.is_empty() || sent.len() != contradictions(&r) {
            failed.push(format!(
                "crash_after({n}): {:?} {faults:?} {sent:?}",
                r.result
            ));
        }
        if !sent.is_empty() {
            paged_after_restart += 1;
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
    assert!(
        paged_after_restart > 0,
        "no crash point reached the contradiction"
    );
}

/// The sweep reaches the crash between the contradiction's commit and its page: a process that
/// does not send the outbox its predecessor left breaks `page once` there, and only there.
#[test]
fn page_once_fails_when_a_restarted_process_forgets_the_outbox() {
    let s = Sabotage {
        pages_not_resent: true,
        ..Sabotage::default()
    };
    let base = run(None, s);
    assert!(program_faults(&base).is_empty(), "{:?}", base.violations);
    let broken: Vec<usize> = (1..=base.effects)
        .filter(|&n| {
            run(Some(n), s)
                .violations
                .iter()
                .any(|v| v.invariant == "page once")
        })
        .collect();
    assert_eq!(
        broken.len(),
        1,
        "crash points that lost the page: {broken:?}"
    );
}
