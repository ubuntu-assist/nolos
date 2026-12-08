//! `tests/rails/`: the adapter loader end to end (ADR-0037).
//!
//! - `pass/`: each `.rail.nolos` file loads.
//! - `fail/`: each file is rejected with every `N####` code in its name; the snapshot is the
//!   rendered diagnostics.
//! - `amounts.json`: the shared amount vectors, written from [`nolos_rails::parse_major`] and
//!   checked by the runtime's `parseMajor` (decision 11). `NOLOS_UPDATE_GOLDEN=1` rewrites them.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};

use nolos_diagnostics::Severity;
use nolos_span::SourceMap;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn cases(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().ends_with(".rail.nolos"))
        .collect();
    out.sort();
    out
}

fn stem(p: &Path) -> String {
    let name = p.file_name().unwrap().to_string_lossy();
    name.trim_end_matches(".rail.nolos").to_owned()
}

fn codes_in(name: &str) -> Vec<String> {
    name.split('_')
        .filter(|w| {
            w.len() == 5 && w.starts_with('N') && w[1..].bytes().all(|b| b.is_ascii_digit())
        })
        .map(str::to_owned)
        .collect()
}

/// Loads `path`; returns the error codes and the rendered diagnostics.
fn load(path: &Path) -> (Vec<String>, String) {
    let text = fs::read_to_string(path).unwrap();
    let mut sources = SourceMap::new();
    let name = path
        .strip_prefix(root())
        .unwrap_or(path)
        .display()
        .to_string()
        .replace('\\', "/");
    let file = sources.add(name, text.clone()).unwrap();
    match nolos_rails::load(file, &text) {
        Ok(_) => (Vec::new(), String::new()),
        Err(diags) => {
            assert!(diags.iter().all(|d| d.severity == Severity::Error));
            let codes = diags.iter().map(|d| d.code.to_string()).collect();
            let rendered = diags
                .iter()
                .map(|d| d.render(&sources).unwrap())
                .collect::<Vec<_>>()
                .join("\n");
            (codes, rendered)
        }
    }
}

#[test]
fn pass_cases_load() {
    for case in cases(&root().join("tests/rails/pass")) {
        let (codes, rendered) = load(&case);
        assert!(codes.is_empty(), "{}:\n{rendered}", case.display());
    }
}

#[test]
fn fail_cases_report_their_codes() {
    let all = cases(&root().join("tests/rails/fail"));
    assert!(!all.is_empty());
    for case in all {
        let name = stem(&case);
        let want = codes_in(&name);
        assert!(!want.is_empty(), "{name}: a fail case names its code");
        let (codes, rendered) = load(&case);
        assert!(!codes.is_empty(), "{name}: loaded without errors");
        for c in &want {
            assert!(codes.contains(c), "{name}: {c} not reported:\n{rendered}");
        }
        insta::with_settings!({
            snapshot_path => root().join("tests/rails/snapshots"),
            prepend_module_to_snapshot => false,
            omit_expression => true,
        }, {
            insta::assert_snapshot!(format!("fail@{name}"), rendered);
        });
    }
}

/// Every loader code has a failing case, a registry row and a long-form explanation.
#[test]
fn loader_codes_are_covered() {
    let names: Vec<String> = cases(&root().join("tests/rails/fail"))
        .iter()
        .map(|p| stem(p))
        .collect();
    let registry = fs::read_to_string(root().join("docs/09-diagnostics.md")).unwrap();
    for n in [902, 903, 904, 905, 906, 911, 912, 913, 914, 923, 924, 925] {
        let code = format!("N{n:04}");
        assert!(
            names.iter().any(|c| codes_in(c).contains(&code)),
            "{code} has no case in tests/rails/fail"
        );
        assert!(
            registry.contains(&format!("| {code} |")),
            "{code} is not registered in 09-diagnostics.md"
        );
        assert!(
            root().join(format!("docs/diagnostics/{code}.md")).is_file(),
            "{code} has no docs/diagnostics/{code}.md"
        );
    }
}

/// ADR-0064 (P1.2): the runtime enforces `aborts_final = false`, so the loader accepts it and
/// N0917 is retired. No case reports it, its old case loads, and `09` keeps its row so the code
/// is never reused.
#[test]
fn aborts_not_final_loads_and_n0917_is_retired() {
    let (codes, rendered) = load(&root().join("tests/rails/pass/aborts_not_final.rail.nolos"));
    assert!(codes.is_empty(), "{rendered}");
    for case in cases(&root().join("tests/rails/fail")) {
        let (codes, _) = load(&case);
        assert!(!codes.contains(&"N0917".to_owned()), "{}", case.display());
    }
    let registry = fs::read_to_string(root().join("docs/09-diagnostics.md")).unwrap();
    let row = registry
        .lines()
        .find(|l| l.starts_with("| N0917 |"))
        .expect("09 keeps N0917's row, so the code is never reused");
    assert!(row.contains("retired (ADR-0064)"), "{row}");
}

/// ADR-0072: provisional settings load with their values, listed as undecided, and a
/// `uuid_v4` adapter keeps its key format.
#[test]
fn provisional_settings_load_and_are_listed() {
    let path = root().join("tests/rails/pass/provisional.rail.nolos");
    let text = fs::read_to_string(&path).unwrap();
    let mut sources = SourceMap::new();
    let file = sources
        .add(path.display().to_string(), text.clone())
        .unwrap();
    let a = nolos_rails::load(file, &text).expect("it loads");
    assert_eq!(a.timeout_ms, Some(5_000));
    assert!(!a.aborts_final);
    assert_eq!(a.abort_final_after_ms, Some(86_400_000));
    assert_eq!(a.not_found_final_after_ms, 900_000);
    assert_eq!(a.idempotency_retention_ms, 7 * 86_400_000);
    assert_eq!(
        a.undecided,
        [
            "timeout",
            "aborts_final",
            "abort_final_after",
            "not_found_final_after",
            "idempotency_retention"
        ]
    );
    assert_eq!(a.key_format, nolos_rails::KeyFormat::UuidV4);
}

/// The resolver's adapter names (`nolos_hir::BUILTIN_PACKAGES`) are exactly the loaded built-ins
/// (ADR-0037 decision 8, ADR-0045).
#[test]
fn resolver_adapters_are_the_builtins() {
    let mut resolver: Vec<&str> = nolos_hir::BUILTIN_PACKAGES
        .iter()
        .flat_map(|p| p.adapters.iter().copied())
        .collect();
    resolver.sort_unstable();
    let mut loaded: Vec<&str> = nolos_rails::builtins()
        .unwrap()
        .iter()
        .map(|b| b.adapter.name.as_str())
        .collect();
    loaded.sort_unstable();
    assert_eq!(resolver, loaded);
}

/// The shared amount vectors (decision 11): parse cases, then format cases.
fn vectors() -> String {
    let mut parse: Vec<(String, u8)> = Vec::new();
    for s in [
        "0",
        "0.0",
        "0.00",
        "1",
        "1.5",
        "1.50",
        "1.505",
        "1234.56",
        "1234",
        "007",
        "00.01",
        "999999999999999999999999.99",
        "170141183460469231731687303715884105727",
        "170141183460469231731687303715884105728",
        "",
        ".",
        "1.",
        ".5",
        "-1",
        "+1",
        "-0",
        "1e3",
        "1E-2",
        " 1",
        "1 ",
        "1,000.00",
        "1_000",
        "0x10",
        "1.2.3",
        "NaN",
        "Infinity",
        "12a",
        "١٢",
        "1.0e0",
        "１",
    ] {
        for scale in [0u8, 2, 3] {
            parse.push((s.to_owned(), scale));
        }
    }
    // A deterministic spread of well-formed and malformed decimals.
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    for _ in 0..200 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let int = x % 10_000_000;
        let digits = (x >> 32) % 5;
        let frac = (x >> 40) % 10_000;
        let scale = ((x >> 56) % 4) as u8;
        let text = if digits == 0 {
            int.to_string()
        } else {
            let f = format!("{frac:0>4}");
            format!("{int}.{}", &f[..digits as usize])
        };
        parse.push((text, scale));
    }
    let mut out = String::from("{\n  \"parse\": [\n");
    let lines: Vec<String> = parse
        .iter()
        .map(|(s, scale)| {
            let minor = nolos_rails::parse_major(s, *scale)
                .map_or("null".to_owned(), |m| format!("\"{m}\""));
            format!(
                "    {{ \"text\": {}, \"scale\": {scale}, \"minor\": {minor} }}",
                json_str(s)
            )
        })
        .collect();
    out.push_str(&lines.join(",\n"));
    out.push_str("\n  ],\n  \"format\": [\n");
    let mut fmt = Vec::new();
    for minor in [0i128, 1, 5, 10, 99, 100, 123_450, 1_000_000, i128::MAX] {
        for scale in [0u8, 2, 3] {
            let text = nolos_rails::format_major(minor, scale).unwrap();
            fmt.push(format!(
                "    {{ \"minor\": \"{minor}\", \"scale\": {scale}, \"text\": {} }}",
                json_str(&text)
            ));
        }
    }
    out.push_str(&fmt.join(",\n"));
    out.push_str("\n  ]\n}\n");
    out
}

fn json_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            c => {
                let mut buf = [0u16; 2];
                for u in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{u:04x}"));
                }
            }
        }
    }
    out.push('"');
    out
}

#[test]
fn amount_vectors_are_current() {
    let path = root().join("tests/rails/amounts.json");
    let want = vectors();
    if std::env::var_os("NOLOS_UPDATE_GOLDEN").is_some() {
        fs::write(&path, &want).unwrap();
    }
    let have = fs::read_to_string(&path).unwrap_or_default();
    assert!(
        have == want,
        "tests/rails/amounts.json is stale: run with NOLOS_UPDATE_GOLDEN=1"
    );
}

/// `08` §1 shows the built-in adapters as they are: its adapter blocks are the files in `rails/`.
#[test]
fn rails_doc_shows_the_builtin_files() {
    let doc = fs::read_to_string(root().join("docs/08-rails.md")).unwrap();
    let mut blocks = Vec::new();
    let mut rest = doc.as_str();
    while let Some(i) = rest.find("```nolos\n") {
        let body = &rest[i + "```nolos\n".len()..];
        let end = body.find("```").unwrap();
        if body[..end].lines().any(|l| l.starts_with("adapter ")) {
            blocks.push(body[..end].to_owned());
        }
        rest = &body[end + 3..];
    }
    let files: Vec<String> = nolos_rails::BUILTIN_FILES
        .iter()
        .map(|(_, text)| (*text).to_owned())
        .collect();
    assert_eq!(
        blocks, files,
        "08 §1's adapters differ from rails/*.rail.nolos"
    );
}
