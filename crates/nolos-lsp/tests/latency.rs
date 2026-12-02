//! The server's diagnostic latency on the ADR-0053 synthetic package (50 flows, 20 fns,
//! 5 sessions, 5 tariffs, 3 adapters): from a `didChange` sent to its `publishDiagnostics`
//! received, debounce included. It prints the median and p95; the figures in ADR-0055 come from
//! `cargo test --release -p nolos-lsp --test latency -- --nocapture`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::fs;
use std::io::Write;
use std::time::{Duration, Instant};

use common::{temp_package, uri, Client};

#[path = "../../nolos-driver/benches/synthetic.rs"]
mod synthetic;

const EDITS: usize = 30;

#[test]
fn edit_to_diagnostics_latency_on_the_synthetic_package() {
    let dir = temp_package("latency");
    for (path, text) in synthetic::modules() {
        fs::write(dir.join(format!("{path}.nolos")), text).unwrap();
    }
    let file = dir.join("synth_0.nolos");
    let text = fs::read_to_string(&file).unwrap();
    let mut c = Client::start(&[&dir], false);
    c.open(&file, &text);
    assert_eq!(c.diagnostics(&uri(&file)), Vec::<serde_json::Value>::new());

    // Microseconds: integers only, like everything in the compiler (CLAUDE.md rule 6).
    let mut us: Vec<u128> = Vec::new();
    for i in 0..EDITS {
        // A one-line edit that keeps the package clean, so every check runs every phase.
        let edited = format!("{text}// edit {i}\n");
        let sent = Instant::now();
        c.change(&file, i as i32 + 2, &edited);
        let ds = c.diagnostics(&uri(&file));
        us.push(sent.elapsed().as_micros());
        assert!(ds.is_empty(), "{ds:?}");
    }
    us.sort_unstable();
    // Nearest rank: the smallest sample with at least `pct` % of the samples at or below it.
    let rank = |pct: usize| us[(us.len() * pct).div_ceil(100).max(1) - 1];
    let ms = |v: u128| format!("{}.{}", v / 1000, v % 1000 / 100);
    let debounce = nolos_lsp::Options::default().debounce;
    let line = format!(
        "\nlsp latency, synthetic package ({EDITS} edits): edit → diagnostics median {} ms, \
         p95 {} ms (debounce {} ms included)\n",
        ms(rank(50)),
        ms(rank(95)),
        debounce.as_millis()
    );
    // Straight to stdout, past the test harness's capture.
    let _ = std::io::stdout().write_all(line.as_bytes());
    // A loose bound, for unoptimised CI builds: the debounce plus two seconds.
    assert!(
        rank(95) < (debounce + Duration::from_secs(2)).as_micros(),
        "{line}"
    );
    c.shutdown();
}
