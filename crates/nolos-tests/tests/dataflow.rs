//! The framework on real MIR: every program of the test corpus reaches a true fixed point, and
//! reaching definitions gives the expected answers on the shapes that matter.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::PathBuf;

use nolos_check::dataflow::{edges, solve, Analysis, Lattice};
use nolos_check::reaching::ReachingDefs;
use nolos_currency::CurrencyTable;
use nolos_driver::{Checked, SourceModule};
use nolos_mir::{BlockId, Body, Local, Place, TerminatorKind};
use nolos_span::SourceMap;

fn compile(name: &str, text: String) -> Checked {
    let mut sources = SourceMap::new();
    let id = sources.add(name.to_owned(), text).unwrap();
    let inputs = [SourceModule {
        path: name.to_owned(),
        file: id,
    }];
    nolos_driver::check(&sources, &inputs, None, &CurrencyTable::iso()).unwrap()
}

fn the_body(checked: &Checked) -> &Body {
    let (_, body) = checked.mir.as_ref().unwrap().bodies.iter().next().unwrap();
    body
}

fn named(body: &Body, name: &str) -> Local {
    body.locals
        .iter()
        .find(|(_, d)| d.name.as_deref() == Some(name))
        .map(|(l, _)| l)
        .unwrap()
}

/// Every edge's state is already included in its target: nothing is left to propagate.
fn assert_fixed_point(body: &Body) {
    let analysis = ReachingDefs::new(body);
    let results = solve(body, &analysis);
    for block in body.reachable() {
        let Some(exit) = results.exit(body, &analysis, block) else {
            panic!("reachable block with no state");
        };
        for (edge, target) in edges(body, &body.blocks[block].terminator.kind) {
            let mut out = exit.clone();
            analysis.edge(body, &mut out, &edge);
            let mut merged = results.entry(target).unwrap().clone();
            assert!(
                !merged.join(&out),
                "edge {edge:?} is not at its fixed point"
            );
        }
    }
}

#[test]
fn every_program_reaches_a_fixed_point() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut count = 0;
    for dir in ["tests/mir", "tests/check/pass"] {
        for entry in fs::read_dir(root.join(dir)).unwrap().flatten() {
            let path = entry.path();
            if !path.extension().is_some_and(|e| e == "nolos") {
                continue;
            }
            let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
            let checked = compile(&stem, fs::read_to_string(&path).unwrap());
            for (_, body) in checked.mir.as_ref().unwrap().bodies.iter() {
                assert_fixed_point(body);
                count += 1;
            }
        }
    }
    assert!(count > 30, "only {count} bodies");
}

fn block_with(body: &Body, test: impl Fn(&TerminatorKind) -> bool) -> BlockId {
    body.reachable()
        .into_iter()
        .find(|&b| test(&body.blocks[b].terminator.kind))
        .unwrap()
}

#[test]
fn both_branches_of_an_if_reach_its_join() {
    let checked = compile(
        "t",
        "fn f(c: Bool) -> Int {\n  let x = if c { 1 } else { 2 }\n  x\n}\n".to_owned(),
    );
    let body = the_body(&checked);
    let analysis = ReachingDefs::new(body);
    let results = solve(body, &analysis);
    let exit = block_with(body, |t| matches!(t, TerminatorKind::Return));
    let x = Place::local(named(body, "x"));
    assert_eq!(analysis.of(results.entry(exit).unwrap(), &x).len(), 2);
}

#[test]
fn a_loop_body_reaches_its_header_through_the_back_edge() {
    let checked = compile(
        "t",
        "fn f(xs: [Int]) {\n  for x in xs {\n    let y = x\n  }\n}\n".to_owned(),
    );
    let body = the_body(&checked);
    let analysis = ReachingDefs::new(body);
    let results = solve(body, &analysis);
    let header = block_with(body, |t| {
        matches!(
            t,
            TerminatorKind::Call {
                callee: nolos_mir::Callee::ListNext,
                ..
            }
        )
    });
    let y = Place::local(named(body, "y"));
    assert!(analysis
        .of(results.entry(body.entry).unwrap(), &y)
        .is_empty());
    assert_eq!(analysis.of(results.entry(header).unwrap(), &y).len(), 1);
}

#[test]
fn a_defer_arm_sees_definitions_from_before_the_defer() {
    let checked = compile(
        "t",
        "import rails::mojaloop\nrail Switch : Mojaloop_FSPIOP_v1_1 { idempotency = replay }\nfn f(h: Hold<XAF>, to: Msisdn, key: IdemKey) {\n  let n = 1\n  match Switch::transfer(h, to, key) {\n    Committed(r) => h.post(r)\n    Aborted(why) => h.void(why)\n    Unknown(p) => defer reconcile(p, every = 1s, until = h.expiry) {\n      Committed(r) => h.post(r)\n      Aborted(a) => h.void(a)\n      Timeout => escalate(h)\n    }\n  }\n}\n"
            .to_owned(),
    );
    let errors: Vec<_> = checked
        .diagnostics
        .iter()
        .filter(|d| d.is_error())
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    let body = the_body(&checked);
    let analysis = ReachingDefs::new(body);
    let results = solve(body, &analysis);
    let arm = results.entry(body.defers[0].entry).unwrap();
    assert_eq!(analysis.of(arm, &Place::local(named(body, "n"))).len(), 1);
    assert_eq!(analysis.of(arm, &Place::local(named(body, "h"))).len(), 1);
}
