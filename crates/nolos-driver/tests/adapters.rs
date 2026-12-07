//! A package's own adapter files (ADR-0062, pilot precondition P1.1): the loader's errors are
//! the package's, with spans in the adapter file, and programs import an adapter by its file's
//! name. `tests/check/fail/N092*` snapshots the codes of `nolos.toml` `[rails] adapters`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use nolos_currency::CurrencyTable;
use nolos_driver::{check_package, discover, PackageCheck};
use nolos_span::SourceMap;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A fresh package at a temporary directory (outside the repository, where an editor watching
/// it would check it): `files` are `(path, text)`.
fn package(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nolos-adapters-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (path, text) in files {
        let p = dir.join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    dir
}

fn check(dir: &Path) -> PackageCheck {
    let package = discover(dir).unwrap();
    check_package(&package, &|p| fs::read_to_string(p), &CurrencyTable::iso()).unwrap()
}

const MAIN: &str = "fn id(a: Amount<XAF, 0>) -> Amount<XAF, 0> {\n  a\n}\n";
const TOML: &str = "[rails]\nadapters = [\"rails/bad.rail.nolos\"]\n";

/// Each failing loader case of `tests/rails/fail`, as a package's own adapter file, reports
/// what the loader reports on its own, at the same place in that file: every loader code,
/// N0902 to N0914 (N0917 is retired, ADR-0064).
#[test]
fn loader_errors_in_a_package_adapter_point_into_its_file() {
    let mut cases: Vec<PathBuf> = fs::read_dir(root().join("tests/rails/fail"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().ends_with(".rail.nolos"))
        .collect();
    cases.sort();
    let mut seen = BTreeSet::new();
    for case in cases {
        let text = fs::read_to_string(&case).unwrap();
        let mut sources = SourceMap::new();
        let alone = sources.add("bad.rail.nolos", text.clone()).unwrap();
        let expected: Vec<(String, u32, u32)> = nolos_rails::load(alone, &text)
            .expect_err("a failing case")
            .iter()
            .map(|d| (d.code.to_string(), d.primary.span.start, d.primary.span.end))
            .collect();
        let dir = package(
            "loader",
            &[
                ("nolos.toml", TOML),
                ("main.nolos", MAIN),
                ("rails/bad.rail.nolos", &text),
            ],
        );
        let checked = check(&dir);
        let file = checked
            .file_id(&dir.join("rails/bad.rail.nolos"))
            .expect("the adapter file is one of the package's files");
        let found: Vec<(String, u32, u32)> = checked
            .all()
            .filter(|d| d.is_error())
            .map(|d| {
                assert_eq!(d.primary.span.file, file, "{}: {d:?}", case.display());
                (d.code.to_string(), d.primary.span.start, d.primary.span.end)
            })
            .collect();
        assert_eq!(found, expected, "{}", case.display());
        seen.extend(found.into_iter().map(|(c, _, _)| c));
    }
    for code in [
        "N0902", "N0903", "N0904", "N0905", "N0906", "N0911", "N0912", "N0913", "N0914", "N0923",
        "N0924",
    ] {
        assert!(seen.contains(code), "no case reports {code}: {seen:?}");
    }
}

/// `import rails::<stem>` names a package adapter only when `nolos.toml` lists its file
/// (ADR-0062 decision 1); the adapter's name is not an import path.
#[test]
fn a_package_adapter_is_imported_by_its_file_name_only() {
    let adapter =
        fs::read_to_string(root().join("tests/packages/user_adapter/rails/gsma_cm.rail.nolos"))
            .unwrap();
    let uses = "import rails::gsma_cm\nrail Momo : GsmaMM_v1_2_CM {}\n";
    let listed = package(
        "listed",
        &[
            (
                "nolos.toml",
                "[rails]\nadapters = [\"rails/gsma_cm.rail.nolos\"]\n",
            ),
            ("main.nolos", uses),
            ("rails/gsma_cm.rail.nolos", &adapter),
        ],
    );
    let errors: Vec<_> = check(&listed)
        .all()
        .filter(|d| d.is_error())
        .cloned()
        .collect();
    assert!(errors.is_empty(), "{errors:?}");

    // The same file, not listed: no such package.
    let unlisted = package(
        "unlisted",
        &[
            ("nolos.toml", "[package]\nname = \"x\"\n"),
            ("main.nolos", uses),
            ("rails/gsma_cm.rail.nolos", &adapter),
        ],
    );
    let codes: Vec<String> = check(&unlisted)
        .all()
        .filter(|d| d.is_error())
        .map(|d| d.code.to_string())
        .collect();
    assert!(codes.contains(&"N0001".to_owned()), "{codes:?}");

    // Listed, but imported by its adapter's name.
    let by_name = package(
        "by-name",
        &[
            (
                "nolos.toml",
                "[rails]\nadapters = [\"rails/gsma_cm.rail.nolos\"]\n",
            ),
            (
                "main.nolos",
                "import rails::GsmaMM_v1_2_CM\nrail Momo : GsmaMM_v1_2_CM {}\n",
            ),
            ("rails/gsma_cm.rail.nolos", &adapter),
        ],
    );
    let codes: Vec<String> = check(&by_name)
        .all()
        .filter(|d| d.is_error())
        .map(|d| d.code.to_string())
        .collect();
    assert!(codes.contains(&"N0001".to_owned()), "{codes:?}");
}

/// The package adapter's own settings are the ones that count: the budget analysis reads its
/// `timeout` (5 s, the built-in GSMA's is 3 s).
#[test]
fn a_package_adapter_settings_reach_the_budgets() {
    let checked = check(&root().join("tests/packages/user_adapter"));
    let package = &checked.checked.as_ref().unwrap().package;
    let timeouts = nolos_check::budgets::binding_timeouts(package);
    assert_eq!(timeouts.values().copied().collect::<Vec<_>>(), [5_000]);
}
