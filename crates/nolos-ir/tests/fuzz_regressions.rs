//! Inputs the fuzzers found slow or crashing (`fuzz/regressions/`): each must parse and verify,
//! or be refused, quickly. A regression here is a hang the CI fuzz smoke would hit again.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

/// Every verifier regression input finishes in under a second (release or debug).
#[test]
fn verifier_regressions_finish_in_under_a_second() {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fuzz/regressions/verifier"
    );
    let mut n = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let bytes = std::fs::read(&path).unwrap();
        let src = String::from_utf8_lossy(&bytes);
        let start = Instant::now();
        if let Ok(module) = nolos_ir::parse(&src) {
            let _ = nolos_ir::verify::verify(&module);
        }
        let took = start.elapsed();
        assert!(
            took < Duration::from_secs(1),
            "{} took {took:?}",
            path.display()
        );
        n += 1;
    }
    assert!(n > 0, "no regression inputs in {dir}");
}
