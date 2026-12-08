//! TypeScript golden tests (`docs/10-testing.md`, ADR-0036): the examples and
//! `tests/codegen/ts/*.nolos` generate exactly the committed files in `tests/codegen/ts/out/`.
//! `npm test` in `runtime/ts` type-checks those files with `tsc --strict`. Regenerate them with
//! `NOLOS_UPDATE_GOLDEN=1 cargo test -p nolos-driver --test codegen`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use nolos_currency::CurrencyTable;
use nolos_driver::{discover, SourceModule};
use nolos_span::SourceMap;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn out_dir() -> PathBuf {
    root().join("tests/codegen/ts/out")
}

/// Generates `modules` (module path, file) as one package; files carry repo-relative sources.
fn generate(modules: &[(String, PathBuf)]) -> Vec<nolos_codegen_ts::File> {
    let mut sources = SourceMap::new();
    let mut inputs = Vec::new();
    for (path, file) in modules {
        let id = sources
            .add(
                file.display().to_string(),
                fs::read_to_string(file).unwrap(),
            )
            .unwrap();
        inputs.push(SourceModule {
            path: path.clone(),
            file: id,
        });
    }
    let currencies = CurrencyTable::iso();
    // The package's keyword tables (ADR-0056: `examples/` allows French) and its own adapter
    // files (ADR-0062), from its `nolos.toml`.
    let config = modules.first().and_then(|(_, f)| {
        let package = discover(f).unwrap();
        let path = package.config?;
        let text = fs::read_to_string(&path).unwrap();
        let id = sources
            .add(path.display().to_string(), text.clone())
            .unwrap();
        let mut config = nolos_driver::Config::parse(id, &text).unwrap();
        nolos_driver::read_adapters(&mut config, &package.root, &mut sources, &|p| {
            fs::read_to_string(p)
        });
        Some(config)
    });
    let checked =
        nolos_driver::check_with_adapters(&sources, &inputs, config.as_ref(), &currencies).unwrap();
    let errors: Vec<_> = checked
        .diagnostics
        .iter()
        .filter(|d| d.is_error())
        .collect();
    assert!(errors.is_empty(), "{modules:?} has errors: {errors:?}");
    let ir = nolos_driver::lower_ir(&checked, &currencies).unwrap_or_else(|e| panic!("{e}"));
    let named: Vec<(String, String)> = modules
        .iter()
        .map(|(path, file)| {
            let file = file.canonicalize().unwrap();
            let rel = file.strip_prefix(root().canonicalize().unwrap()).unwrap();
            (path.clone(), rel.display().to_string())
        })
        .collect();
    let files = nolos_codegen_ts::package(&ir, &named, "0.0.0", &checked.package.rails)
        .unwrap_or_else(|e| panic!("{e}"));
    // Deterministic: generating again gives the same bytes.
    let again = nolos_codegen_ts::package(&ir, &named, "0.0.0", &checked.package.rails).unwrap();
    assert_eq!(files, again, "TypeScript generation is not deterministic");
    for (path, _) in modules {
        let file = files
            .iter()
            .find(|f| f.path == nolos_codegen_ts::file_of(path))
            .unwrap();
        let hash = nolos_codegen_ts::sha256(&nolos_ir::print(&ir.only(path)));
        assert!(
            file.text.contains(&format!("nolos-ir-hash: {hash}")),
            "{path}: wrong IR hash"
        );
    }
    // ADR-0043: segments are atomic, so no file carries ADR-0036's warning any more.
    for f in &files {
        assert!(
            !f.text.contains("NOT CRASH-SAFE"),
            "{}: a stale warning",
            f.path
        );
        if f.path.ends_with(".json") {
            assert!(
                f.text.contains("\"crashSafe\": true"),
                "{}: not crash-safe",
                f.path
            );
        }
    }
    files
}

/// Compares `files` with what is committed under `dir`, or writes them.
fn golden(dir: &Path, files: &[nolos_codegen_ts::File]) {
    let update = std::env::var_os("NOLOS_UPDATE_GOLDEN").is_some();
    if update {
        let _ = fs::remove_dir_all(dir);
    }
    let mut wanted = BTreeSet::new();
    for f in files {
        let path = dir.join(&f.path);
        wanted.insert(path.clone());
        if update {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, &f.text).unwrap();
        } else {
            let found = fs::read_to_string(&path).unwrap_or_default();
            assert!(
                found == f.text,
                "{} is out of date: run `NOLOS_UPDATE_GOLDEN=1 cargo test -p nolos-driver --test codegen`",
                path.display()
            );
        }
    }
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                assert!(
                    wanted.contains(&p),
                    "{} is not generated any more: delete it",
                    p.display()
                );
            }
        }
    }
}

#[test]
fn the_examples_generate_their_golden_files() {
    let package = discover(&root().join("examples")).unwrap();
    // `offline.nolos` is skipped until M8 (ADR-0023 H4), as everywhere else.
    let modules: Vec<_> = package
        .modules
        .into_iter()
        .filter(|(p, _)| p != "offline")
        .collect();
    let files = generate(&modules);
    golden(&out_dir().join("examples"), &files);
}

/// The pilot package (`docs/pilot-plan.md` §2, ADR-0067): merchant payment and P2P with their
/// USSD sessions, on the MTN MoMo Open API adapter file (ADR-0072).
#[test]
fn the_pilot_generates_its_golden_files() {
    let package = discover(&root().join("examples/pilot")).unwrap();
    let files = generate(&package.modules);
    let client = files
        .iter()
        .find(|f| f.path == "rails/mtn_momo.ts")
        .expect("the pilot adapter's client");
    assert!(client.text.contains("adapter: \"MtnMomo_v1\""));
    // ADR-0072: the UUID request id and the placeholders that keep production from starting.
    assert!(client.text.contains("keyFormat: \"uuid_v4\""));
    assert!(client
        .text
        .contains("undecided: [\"timeout\", \"aborts_final\""));
    assert!(client
        .text
        .contains("callbackAuth: { scheme: \"url_token\" }"));
    golden(&out_dir().join("pilot"), &files);
}

/// The sandbox-only copy of the pilot in EUR (`docs/pilot-readiness.md`), never deployed: the
/// MTN sandbox runner (`runtime/ts/test/mtn-sandbox.test.ts`) drives its generated code.
#[test]
fn the_pilot_sandbox_copy_generates_its_golden_files() {
    let package = discover(&root().join("examples/pilot-sandbox")).unwrap();
    let files = generate(&package.modules);
    assert!(files.iter().any(|f| f.path == "rails/mtn_momo.ts"));
    golden(&out_dir().join("pilot-sandbox"), &files);
}

/// A package whose adapters call back (P1.3, ADR-0068): each client's spec carries its scheme and
/// its operations' `callback` clauses, and `connect()` hands the runtime its callback reader.
#[test]
fn callback_adapters_generate_their_callback_specs() {
    let package = discover(&root().join("tests/packages/callbacks")).unwrap();
    let files = generate(&package.modules);
    let hmac = files
        .iter()
        .find(|f| f.path == "rails/cb_hmac.ts")
        .expect("the hmac adapter's client");
    assert!(hmac.text.contains(
        "callbackAuth: { scheme: \"hmac_sha256\", header: \"X-Signature\", timestamp: \"X-Timestamp\" },"
    ));
    assert!(hmac
        .text
        .contains("callbackUrl: { mode: \"header\", header: \"X-Callback-URL\" },"));
    assert!(hmac.text.contains("callbacks: rail.callbackReader(),"));
    golden(&out_dir().join("callbacks"), &files);
}

/// A package with its own adapter file (ADR-0062): its client is generated from that file, and
/// `npm test` type-checks it with the rest of `tests/codegen/ts/out/`.
#[test]
fn a_package_adapter_generates_its_client() {
    let package = discover(&root().join("tests/packages/user_adapter")).unwrap();
    let files = generate(&package.modules);
    let client = files
        .iter()
        .find(|f| f.path == "rails/gsma_cm.ts")
        .expect("the package adapter's client");
    assert!(client.text.contains("adapter: \"GsmaMM_v1_2_CM\""));
    assert!(client.text.contains("notFoundFinalAfterMs: 90000"));
    assert!(
        !files.iter().any(|f| f.path == "rails/gsma_mm_v1_2.ts"),
        "only the adapters the bindings use get a client"
    );
    golden(&out_dir().join("user_adapter"), &files);
}

/// An adapter whose failures are not final at once (A1′, ADR-0064): its spec carries
/// `abortFinalAfterMs`, and its client's finality says it, for resolution and the scheduler.
#[test]
fn a_non_final_adapter_generates_its_abort_finality() {
    let package = discover(&root().join("tests/packages/non_final_abort")).unwrap();
    let files = generate(&package.modules);
    let client = files
        .iter()
        .find(|f| f.path == "rails/gsma_nf.ts")
        .expect("the package adapter's client");
    assert!(client.text.contains("  abortFinalAfterMs: 120000,"));
    assert!(client.text.contains(", abortFinalAfterMs: 120000 },"));
    let final_one = generate(
        &discover(&root().join("tests/packages/user_adapter"))
            .unwrap()
            .modules,
    );
    assert!(
        !final_one
            .iter()
            .any(|f| f.text.contains("abortFinalAfterMs")),
        "an adapter whose failures are final has no abortFinalAfterMs"
    );
    golden(&out_dir().join("non_final_abort"), &files);
}

#[test]
fn each_codegen_program_generates_its_golden_files() {
    let mut programs: Vec<PathBuf> = fs::read_dir(root().join("tests/codegen/ts"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "nolos"))
        .collect();
    programs.sort();
    assert!(!programs.is_empty());
    for file in programs {
        let stem = file.file_stem().unwrap().to_string_lossy().into_owned();
        let files = generate(&[(stem.clone(), file.canonicalize().unwrap())]);
        golden(&out_dir().join(&stem), &files);
    }
}
