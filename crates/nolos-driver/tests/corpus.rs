//! `tests/corpus/`: the bug corpus (`docs/10-testing.md` §2). Each file reproduces a real
//! incident pattern and must be rejected with exactly the codes on its `// Expected:` line. Each
//! file is checked as a package of one, so one entry's errors never hide another's. The snapshot
//! is the rendered diagnostics.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use nolos_currency::CurrencyTable;
use nolos_driver::SourceModule;
use nolos_span::SourceMap;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn entries() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(root().join("tests/corpus"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "nolos"))
        .collect();
    out.sort();
    out
}

/// The codes on the `// Expected:` line.
fn expected(text: &str) -> BTreeSet<String> {
    let line = text
        .lines()
        .find_map(|l| l.strip_prefix("// Expected:"))
        .expect("a corpus entry has an `// Expected:` line");
    codes(line)
}

/// The codes on the optional `// Warnings:` line (ADR-0050 decision 5), if there is one.
fn warnings(text: &str) -> Option<BTreeSet<String>> {
    text.lines()
        .find_map(|l| l.strip_prefix("// Warnings:"))
        .map(codes)
}

fn codes(line: &str) -> BTreeSet<String> {
    line.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| {
            w.len() == 5 && w.starts_with('N') && w[1..].bytes().all(|b| b.is_ascii_digit())
        })
        .map(str::to_owned)
        .collect()
}

#[test]
fn corpus_entries_are_rejected_with_their_codes() {
    let all = entries();
    // M3's gate (`11-roadmap.md`): entries 1, 3, 5, 6 and 9; M4's: 2, 4 and 10.
    let numbers: Vec<String> = all
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy()[..2].to_owned())
        .collect();
    for n in ["01", "02", "03", "04", "05", "06", "09", "10"] {
        assert!(
            numbers.iter().any(|x| x == n),
            "corpus entry {n} is missing"
        );
    }
    let readme = fs::read_to_string(root().join("tests/corpus/README.md")).unwrap();
    for path in all {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            readme.contains(&name),
            "{name} has no line in tests/corpus/README.md"
        );
        let text = fs::read_to_string(&path).unwrap();
        let want = expected(&text);
        assert!(!want.is_empty(), "{name}: no expected code");
        let mut sources = SourceMap::new();
        let warned = warnings(&text);
        let file = sources.add(format!("tests/corpus/{name}"), text).unwrap();
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        let modules = [SourceModule {
            path: stem.clone(),
            file,
        }];
        let checked = nolos_driver::check(&sources, &modules, None, &CurrencyTable::iso()).unwrap();
        let errors: Vec<_> = checked
            .diagnostics
            .iter()
            .filter(|d| d.is_error())
            .collect();
        let got: BTreeSet<String> = errors.iter().map(|d| d.code.to_string()).collect();
        let rendered = checked
            .diagnostics
            .iter()
            .map(|d| d.render(&sources).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(got, want, "{name}: wrong codes\n{rendered}");
        if let Some(want) = warned {
            let got: BTreeSet<String> = checked
                .diagnostics
                .iter()
                .filter(|d| !d.is_error())
                .map(|d| d.code.to_string())
                .collect();
            assert_eq!(got, want, "{name}: wrong warnings\n{rendered}");
        }
        insta::with_settings!({
            snapshot_path => root().join("tests/corpus/snapshots"),
            prepend_module_to_snapshot => false,
            omit_expression => true,
        }, {
            insta::assert_snapshot!(format!("corpus@{stem}"), rendered);
        });
    }
}
