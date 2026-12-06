//! The language server driven over the protocol (ADR-0055): `initialize`, `didOpen`,
//! `didChange`, hover, definition and the built-in documents' requests.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{at, repo, temp_package, text_of, uri, Client};
use nolos_currency::CurrencyTable;
use serde_json::{json, Value};

const MAYBE: &str = "import rails::mojaloop
rail Bank : Mojaloop_FSPIOP_v1_1 { idempotency = replay }

fn helper(a: Amount<XAF, 0>) -> Amount<XAF, 0> {
  a
}

flow maybe(from: Wallet, to: Msisdn, amt: Amount<XAF, 0>, key: IdemKey, b: Bool) -> Result<(), Insufficient> {
  let hold = from.reserve(helper(amt), expires = 120s)?
  if b {
    let out = Bank::transfer(hold, to, key)
  }
  escalate(hold)
  Ok(())
}
";

/// `(code, start line, start character, end line, end character)` of a diagnostic.
type Row = (String, u64, u64, u64, u64);

/// The [`Row`] of each diagnostic.
fn summary(ds: &[Value]) -> Vec<Row> {
    ds.iter()
        .map(|d| {
            let r = &d["range"];
            (
                d["code"].as_str().unwrap_or("").to_owned(),
                r["start"]["line"].as_u64().unwrap(),
                r["start"]["character"].as_u64().unwrap(),
                r["end"]["line"].as_u64().unwrap(),
                r["end"]["character"].as_u64().unwrap(),
            )
        })
        .collect()
}

/// The same summary computed by the driver function `nolos check` uses, for every file of the
/// package at `dir`, with UTF-16 columns on ASCII text.
fn driver_summary(dir: &Path) -> Vec<(String, Vec<Row>)> {
    let package = nolos_driver::discover(dir).unwrap();
    let check =
        nolos_driver::check_package(&package, &|p| fs::read_to_string(p), &CurrencyTable::iso())
            .unwrap();
    check
        .files
        .iter()
        .map(|(path, id)| {
            let rows = check
                .all()
                .filter(|d| d.primary.span.file == *id)
                .map(|d| {
                    let s = check.sources.line_col(*id, d.primary.span.start).unwrap();
                    let e = check.sources.line_col(*id, d.primary.span.end).unwrap();
                    (
                        d.code.to_string(),
                        s.line as u64 - 1,
                        s.col as u64 - 1,
                        e.line as u64 - 1,
                        e.col as u64 - 1,
                    )
                })
                .collect();
            (uri(path).to_string(), rows)
        })
        .collect()
}

#[test]
fn initialize_negotiates_positions_and_advertises_capabilities() {
    let dir = temp_package("init");
    let c = Client::start(&[&dir], true);
    let caps = &c.init["capabilities"];
    assert_eq!(caps["positionEncoding"], "utf-8");
    assert_eq!(caps["hoverProvider"], true);
    assert_eq!(caps["definitionProvider"], true);
    assert_eq!(caps["textDocumentSync"], 1, "full sync");
    assert_eq!(c.init["serverInfo"]["name"], "nolos");
    c.shutdown();
    let c = Client::start(&[&dir], false);
    assert_eq!(c.init["capabilities"]["positionEncoding"], "utf-16");
    c.shutdown();
}

/// Every example: the diagnostics published for each file of the examples package are those
/// `nolos check` reports (M5 acceptance: diagnostics live on all examples).
#[test]
fn diagnostics_on_every_example_are_those_of_nolos_check() {
    let examples = repo().join("examples");
    let expected = driver_summary(&examples);
    assert!(expected.iter().any(|(_, rows)| !rows.is_empty()));
    let mut c = Client::start(&[&repo()], false);
    let first = examples.join("p2p.nolos");
    c.open(&first, &fs::read_to_string(&first).unwrap());
    for (file, rows) in &expected {
        let published = c.diagnostics(&file.parse().unwrap());
        assert_eq!(&summary(&published), rows, "{file}");
    }
    c.shutdown();
}

/// With the repository root as the workspace (no `nolos.toml` there), each file is checked in
/// the package of its nearest `nolos.toml`, with that package's keyword tables: every file of
/// `examples/` but `offline.nolos` has no diagnostic, `p2p_fr.nolos` included, whichever file is
/// opened. `offline.nolos` is skipped until M8 (ADR-0026) and keeps its own errors.
#[test]
fn the_repository_root_checks_each_file_in_its_own_package() {
    let examples = repo().join("examples");
    let mut files: Vec<PathBuf> = fs::read_dir(&examples)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "nolos"))
        .collect();
    files.sort();
    assert!(files.iter().any(|f| f.ends_with("p2p_fr.nolos")));
    for opened in ["p2p_fr.nolos", "p2p.nolos"] {
        let mut c = Client::start(&[&repo()], false);
        let path = examples.join(opened);
        c.open(&path, &fs::read_to_string(&path).unwrap());
        for f in &files {
            let published = c.diagnostics(&uri(f));
            if f.ends_with("offline.nolos") {
                assert!(!published.is_empty(), "offline.nolos is skipped until M8");
                continue;
            }
            assert_eq!(
                summary(&published),
                Vec::<Row>::new(),
                "{} (opened {opened})",
                f.display()
            );
        }
        c.shutdown();
    }
}

#[test]
fn edits_are_checked_live_after_a_debounce() {
    let dir = temp_package("live");
    let p2p = dir.join("p2p.nolos");
    let text = fs::read_to_string(repo().join("examples/p2p.nolos")).unwrap();
    fs::write(&p2p, &text).unwrap();
    let mut c = Client::start(&[&dir], false);
    c.open(&p2p, &text);
    assert_eq!(c.diagnostics(&uri(&p2p)), Vec::<Value>::new());

    // A burst of edits is one check, of the last text: the `Aborted` arm removed.
    let broken = text.replace("    Aborted(why) => hold.void(why)\n", "");
    for v in 2..6 {
        c.change(&p2p, v, &format!("{broken}{}", "\n".repeat(v as usize)));
    }
    let ds = c.diagnostics(&uri(&p2p));
    assert_eq!(
        c.diagnostics_within(&uri(&p2p), Duration::from_millis(600)),
        None,
        "one check per burst"
    );
    // The unsaved text is checked, exactly as `nolos check` checks it once saved.
    fs::write(&p2p, format!("{broken}{}", "\n".repeat(5))).unwrap();
    let expected = driver_summary(&dir);
    assert_eq!(expected[0].1, summary(&ds));
    assert!(!ds.is_empty());
    let d = &ds[0];
    assert_eq!(d["source"], "nolos");
    assert!(d["message"].as_str().unwrap().contains("\nhelp: "), "{d}");

    // Fixed: the diagnostics are cleared.
    c.change(&p2p, 9, &text);
    assert_eq!(c.diagnostics(&uri(&p2p)), Vec::<Value>::new());
    c.shutdown();
}

#[test]
fn nolos_toml_changes_recheck_the_package() {
    let dir = temp_package("toml");
    let p2p = dir.join("p2p.nolos");
    let toml = dir.join("nolos.toml");
    fs::copy(repo().join("examples/p2p.nolos"), &p2p).unwrap();
    let good = "[package]\nname = \"t\"\nversion = \"0.1.0\"\n";
    fs::write(&toml, good).unwrap();
    let mut c = Client::start(&[&dir], false);
    c.open(&toml, good);
    assert_eq!(c.diagnostics(&uri(&toml)), Vec::<Value>::new());
    c.change(&toml, 2, "[package\n");
    let ds = c.diagnostics(&uri(&toml));
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0]["code"], "N0909");
    c.change(&toml, 3, good);
    assert_eq!(c.diagnostics(&uri(&toml)), Vec::<Value>::new());
    c.shutdown();
}

/// A French module (ADR-0056) is checked with the package's keyword tables: clean under
/// `keywords = "fr"`, hover gives the same hold states as in English, and dropping the setting
/// from `nolos.toml` makes its keywords plain names again, which do not parse.
#[test]
fn french_modules_follow_the_package_keywords() {
    let dir = temp_package("french");
    let text = fs::read_to_string(repo().join("examples/p2p_fr.nolos")).unwrap();
    let p2p = dir.join("p2p_fr.nolos");
    let toml = dir.join("nolos.toml");
    fs::write(&p2p, &text).unwrap();
    let french = "[package]\nkeywords = \"fr\"\n";
    fs::write(&toml, french).unwrap();
    let mut c = Client::start(&[&dir], false);
    c.open(&p2p, &text);
    assert_eq!(c.diagnostics(&uri(&p2p)), Vec::<Value>::new());
    let (l, ch) = at(&text, "soit hold", 0, 5);
    let h = c.hover(&p2p, l, ch)["contents"]["value"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    assert!(h.contains("Hold state once bound: `Reserved`"), "{h}");
    c.open(&toml, french);
    assert_eq!(c.diagnostics(&uri(&toml)), Vec::<Value>::new());
    c.change(&toml, 2, "[package]\n");
    let ds = c.diagnostics(&uri(&p2p));
    assert!(!ds.is_empty(), "English keywords only: `flux` is a name");
    c.shutdown();
}

#[test]
fn hover_shows_types_and_hold_states() {
    let dir = temp_package("hover");
    let p2p_text = fs::read_to_string(repo().join("examples/p2p.nolos")).unwrap();
    let p2p = dir.join("p2p.nolos");
    let maybe = dir.join("maybe.nolos");
    fs::write(&p2p, &p2p_text).unwrap();
    fs::write(&maybe, MAYBE).unwrap();
    let mut c = Client::start(&[&dir], false);
    c.open(&p2p, &p2p_text);
    let value = |h: &Value| h["contents"]["value"].as_str().unwrap_or("").to_owned();

    // Before the rail call, at it, and in the arms after it.
    let (l, ch) = at(&p2p_text, "let hold", 0, 4);
    let h = value(&c.hover(&p2p, l, ch));
    assert!(h.contains("hold: Hold<XAF>"), "{h}");
    assert!(h.contains("Hold state once bound: `Reserved`"), "{h}");
    let (l, ch) = at(&p2p_text, "transfer(hold", 0, 9);
    let h = value(&c.hover(&p2p, l, ch));
    assert!(h.contains("Hold state here: `Reserved`"), "{h}");
    let (l, ch) = at(&p2p_text, "hold.post", 0, 0);
    let hover = c.hover(&p2p, l, ch);
    assert!(
        value(&hover).contains("Hold state here: `Pending`"),
        "{hover}"
    );
    assert_eq!(text_of(&p2p_text, &hover["range"]), "hold");
    // Where the paths join: either state.
    c.open(&maybe, MAYBE);
    let (l, ch) = at(MAYBE, "escalate(hold)", 0, 9);
    let h = value(&c.hover(&maybe, l, ch));
    assert!(h.contains("Hold state here: `Reserved or Pending`"), "{h}");

    // Types of other expressions and items.
    let (l, ch) = at(&p2p_text, "amt,", 0, 0);
    assert!(value(&c.hover(&p2p, l, ch)).contains("amt: Amount<XAF, 0>"));
    let (l, ch) = at(MAYBE, "helper(amt)", 0, 0);
    let h = value(&c.hover(&maybe, l, ch));
    assert!(h.contains("fn helper: "), "{h}");
    let (l, ch) = at(&p2p_text, "flow p2p", 0, 5);
    assert!(value(&c.hover(&p2p, l, ch)).contains("flow p2p: "));

    // The adapter: its operations, and that edits to its file do not change this check (L4).
    let (l, ch) = at(&p2p_text, "Mojaloop_FSPIOP_v1_1", 0, 2);
    let h = value(&c.hover(&p2p, l, ch));
    assert!(h.contains("adapter Mojaloop_FSPIOP_v1_1"), "{h}");
    assert!(h.contains("`transfer`"), "{h}");
    assert!(h.contains("checked live in its editor"), "{h}");
    assert!(
        h.contains("this package is checked against the built-in adapter"),
        "{h}"
    );

    // A rail operation shows its adapter signature.
    let (l, ch) = at(&p2p_text, "::transfer", 0, 3);
    let h = value(&c.hover(&p2p, l, ch));
    assert!(h.contains("op transfer(hold: Hold<C, h>"), "{h}");

    // A flow with an error of its own has no hold states (ADR-0061); the other module's flow
    // keeps them.
    let broken = p2p_text.replace("amt: Amount<XAF, 0>", "amt: Amount<XAF, 0>, oops: Nope");
    c.change(&p2p, 2, &broken);
    let (l, ch) = at(&broken, "hold.post", 0, 0);
    let h = value(&c.hover(&p2p, l, ch));
    assert!(
        h.contains("not computed while this flow, or something it names, has errors (N0916)"),
        "{h}"
    );
    let (l, ch) = at(MAYBE, "escalate(hold)", 0, 9);
    let h = value(&c.hover(&maybe, l, ch));
    assert!(h.contains("Hold state here: `Reserved or Pending`"), "{h}");
    c.shutdown();
}

/// The hover of `hold` at `(line, character)` of `path`, as Markdown.
fn hover_text(c: &mut Client, path: &Path, line: u32, character: u32) -> String {
    let h = c.hover(path, line, character);
    h["contents"]["value"].as_str().unwrap_or("").to_owned()
}

/// From the repository root, `examples/` has errors only in `offline.nolos` (until M8); each
/// flow of `p2p.nolos` is free of them, so its hold states show on every line (ADR-0061).
#[test]
fn hold_states_show_in_flows_free_of_the_package_errors() {
    let examples = repo().join("examples");
    let package = nolos_driver::discover(&examples).unwrap();
    let check =
        nolos_driver::check_package(&package, &|p| fs::read_to_string(p), &CurrencyTable::iso())
            .unwrap();
    assert!(
        check.skipped.is_some(),
        "offline.nolos still stops the package's checks"
    );
    let p2p = examples.join("p2p.nolos");
    let text = fs::read_to_string(&p2p).unwrap();
    let mut c = Client::start(&[&repo()], false);
    c.open(&p2p, &text);
    // Lines 6, 8 and 11 of the file (from 1): the binding, then `hold.post` in the switch's
    // `Committed` arm and in the deferred reconciliation's.
    let line = |n: usize| text.lines().nth(n - 1).unwrap();
    assert!(line(6).contains("let hold"), "{}", line(6));
    let col = |n: usize| line(n).find("hold").unwrap() as u32;
    let h = hover_text(&mut c, &p2p, 5, col(6));
    assert!(h.contains("Hold state once bound: `Reserved`"), "{h}");
    for n in [8, 11] {
        assert!(line(n).contains("hold.post"), "{}", line(n));
        let h = hover_text(&mut c, &p2p, n as u32 - 1, col(n));
        assert!(h.contains("Hold state here: `Pending`"), "line {n}: {h}");
    }
    c.shutdown();
}

/// A flow that calls a fn with an error has no hold states, like a flow with its own error;
/// a flow beside them that names neither keeps its states (ADR-0061).
#[test]
fn a_flow_naming_something_with_errors_has_no_hold_states() {
    let dir = temp_package("hold-errors");
    let bad = MAYBE.replace(
        "fn helper(a: Amount<XAF, 0>) -> Amount<XAF, 0> {\n  a\n}",
        "fn helper(a: Amount<XAF, 0>) -> Amount<XAF, 0> {\n  nope\n}",
    );
    assert_ne!(bad, MAYBE);
    let maybe = dir.join("maybe.nolos");
    let p2p = dir.join("p2p.nolos");
    let p2p_text = fs::read_to_string(repo().join("examples/p2p.nolos")).unwrap();
    fs::write(&maybe, &bad).unwrap();
    fs::write(&p2p, &p2p_text).unwrap();
    let mut c = Client::start(&[&dir], false);
    c.open(&maybe, &bad);
    let (l, ch) = at(&bad, "escalate(hold)", 0, 9);
    let h = hover_text(&mut c, &maybe, l, ch);
    assert!(h.contains("has errors (N0916)"), "{h}");
    let (l, ch) = at(&p2p_text, "hold.post", 0, 0);
    let h = hover_text(&mut c, &p2p, l, ch);
    assert!(h.contains("Hold state here: `Pending`"), "{h}");
    c.shutdown();
}

#[test]
fn definitions_of_locals_items_prelude_names_adapters_and_ops() {
    let dir = temp_package("definition");
    let p2p_text = fs::read_to_string(repo().join("examples/p2p.nolos")).unwrap();
    let p2p = dir.join("p2p.nolos");
    let maybe = dir.join("maybe.nolos");
    fs::write(&p2p, &p2p_text).unwrap();
    fs::write(&maybe, MAYBE).unwrap();
    let mut c = Client::start(&[&dir], false);
    c.open(&maybe, MAYBE);

    let jump = |c: &mut Client, path: &Path, text: &str, needle: &str, skip: u32| {
        let (l, ch) = at(text, needle, 0, skip);
        c.definition(path, l, ch)
    };
    // A local: its binding.
    let d = jump(&mut c, &maybe, MAYBE, "escalate(hold)", 9);
    assert_eq!(d["uri"], uri(&maybe).as_str());
    assert_eq!(text_of(MAYBE, &d["range"]), "hold");
    assert_eq!(d["range"]["start"]["line"], 8);
    // An item.
    let d = jump(&mut c, &maybe, MAYBE, "helper(amt)", 1);
    assert_eq!(text_of(MAYBE, &d["range"]), "helper");
    assert_eq!(d["range"]["start"]["line"], 3);
    // A prelude type: its `sig` in the prelude's read-only document.
    let d = jump(&mut c, &maybe, MAYBE, "Wallet", 1);
    assert_eq!(d["uri"], "nolos-prelude:/prelude.sig.nolos");
    let prelude = c
        .request("nolos/preludeSource", json!({ "uri": d["uri"] }))
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(text_of(&prelude, &d["range"]), "Wallet");
    assert!(prelude
        .lines()
        .nth(d["range"]["start"]["line"].as_u64().unwrap() as usize)
        .unwrap()
        .starts_with("sig Wallet"));

    // No workspace `rails/`: the adapter is the read-only `nolos-rail:` document (L3).
    let d = jump(&mut c, &maybe, MAYBE, "Mojaloop_FSPIOP_v1_1", 3);
    assert_eq!(d["uri"], "nolos-rail:/mojaloop_fspiop_v1_1.rail.nolos");
    let rail = c
        .request("nolos/railSource", json!({ "uri": d["uri"] }))
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        rail,
        fs::read_to_string(repo().join("rails/mojaloop_fspiop_v1_1.rail.nolos")).unwrap()
    );
    assert_eq!(text_of(&rail, &d["range"]), "Mojaloop_FSPIOP_v1_1");
    let d = jump(&mut c, &maybe, MAYBE, "::transfer", 2);
    assert_eq!(d["uri"], "nolos-rail:/mojaloop_fspiop_v1_1.rail.nolos");
    assert_eq!(text_of(&rail, &d["range"]), "transfer");
    let line = rail
        .lines()
        .nth(d["range"]["start"]["line"].as_u64().unwrap() as usize);
    assert!(line.unwrap().trim_start().starts_with("op transfer("));
    // Anything else is refused.
    let err = c
        .try_request(
            "nolos/railSource",
            json!({ "uri": "nolos-rail:/nope.rail.nolos" }),
        )
        .unwrap_err();
    assert!(err.contains("not a built-in document"), "{err}");
    let err = c
        .try_request(
            "nolos/railSource",
            json!({ "uri": "nolos-prelude:/prelude.sig.nolos" }),
        )
        .unwrap_err();
    assert!(err.contains("not a built-in document"), "{err}");
    c.shutdown();

    // A workspace with `rails/<file>`: the adapter opens there (L3).
    let mut c = Client::start(&[&repo()], false);
    c.open(&maybe, MAYBE);
    let d = jump(&mut c, &maybe, MAYBE, "Mojaloop_FSPIOP_v1_1", 3);
    let file = repo().join("rails/mojaloop_fspiop_v1_1.rail.nolos");
    assert_eq!(d["uri"], uri(&file).as_str());
    let text = fs::read_to_string(&file).unwrap();
    assert_eq!(text_of(&text, &d["range"]), "Mojaloop_FSPIOP_v1_1");
    let d = jump(&mut c, &maybe, MAYBE, "::transfer", 2);
    assert_eq!(d["uri"], uri(&file).as_str());
    assert_eq!(text_of(&text, &d["range"]), "transfer");
    c.shutdown();
}

/// An open adapter file gets the loader's diagnostics live, and they never reach the package
/// check (L4).
#[test]
fn adapter_files_get_live_loader_diagnostics_only() {
    let dir = temp_package("rails");
    let p2p = dir.join("p2p.nolos");
    fs::copy(repo().join("examples/p2p.nolos"), &p2p).unwrap();
    let rails = dir.join("rails");
    fs::create_dir_all(&rails).unwrap();
    let adapter = rails.join("mojaloop_fspiop_v1_1.rail.nolos");
    let good = fs::read_to_string(repo().join("rails/mojaloop_fspiop_v1_1.rail.nolos")).unwrap();
    fs::write(&adapter, &good).unwrap();
    let mut c = Client::start(&[&dir], false);
    c.open(&adapter, &good);
    assert_eq!(c.diagnostics(&uri(&adapter)), Vec::<Value>::new());
    let broken = good.replace("idempotency = replay", "idempotency = sometimes");
    c.change(&adapter, 2, &broken);
    let ds = c.diagnostics(&uri(&adapter));
    assert!(!ds.is_empty());
    assert!(
        ds[0]["code"].as_str().unwrap().starts_with('N'),
        "{}",
        ds[0]
    );
    // The program that uses the adapter is still clean.
    c.open(&p2p, &fs::read_to_string(&p2p).unwrap());
    assert_eq!(c.diagnostics(&uri(&p2p)), Vec::<Value>::new());
    c.change(&adapter, 3, &good);
    assert_eq!(c.diagnostics(&uri(&adapter)), Vec::<Value>::new());
    c.shutdown();
}

/// A package's own adapter file (`nolos.toml` `[rails] adapters`, ADR-0062) is part of the
/// package: its loader errors are published to it by the package check, editing it re-checks
/// the package, and hover and definition lead into it.
#[test]
fn a_package_adapter_file_is_checked_with_its_package() {
    let fixture = repo().join("tests/packages/user_adapter");
    let dir = temp_package("package-adapter");
    fs::create_dir_all(dir.join("rails")).unwrap();
    for f in ["nolos.toml", "pay.nolos", "rails/gsma_cm.rail.nolos"] {
        fs::copy(fixture.join(f), dir.join(f)).unwrap();
    }
    let pay = dir.join("pay.nolos");
    let adapter = dir.join("rails/gsma_cm.rail.nolos");
    let pay_text = fs::read_to_string(&pay).unwrap();
    let good = fs::read_to_string(&adapter).unwrap();
    let mut c = Client::start(&[&dir], false);
    c.open(&pay, &pay_text);
    assert_eq!(c.diagnostics(&uri(&pay)), Vec::<Value>::new());
    assert_eq!(c.diagnostics(&uri(&adapter)), Vec::<Value>::new());

    // Hover and definition of the adapter and of an operation lead into the package's file.
    let value = |h: &Value| h["contents"]["value"].as_str().unwrap_or("").to_owned();
    let (l, ch) = at(&pay_text, "GsmaMM_v1_2_CM", 0, 2);
    let h = value(&c.hover(&pay, l, ch));
    assert!(
        h.contains("adapter GsmaMM_v1_2_CM // rails::gsma_cm"),
        "{h}"
    );
    assert!(
        h.contains("This package's own adapter, from `rails/gsma_cm.rail.nolos`"),
        "{h}"
    );
    let d = c.definition(&pay, l, ch);
    assert_eq!(d["uri"], uri(&adapter).as_str());
    assert_eq!(text_of(&good, &d["range"]), "GsmaMM_v1_2_CM");
    let (l, ch) = at(&pay_text, "::credit", 0, 3);
    let h = value(&c.hover(&pay, l, ch));
    assert!(h.contains("op credit(hold: Hold<C, h>"), "{h}");
    assert!(h.contains("Defined by `rails/gsma_cm.rail.nolos`"), "{h}");
    let d = c.definition(&pay, l, ch);
    assert_eq!(d["uri"], uri(&adapter).as_str());
    assert_eq!(text_of(&good, &d["range"]), "credit");

    // A broken edit: the loader's error is published to the adapter file, and the program
    // that binds the adapter loses it.
    c.open(&adapter, &good);
    let broken = good.replace(
        "  max_status_polls = 20",
        "  max_status_polls = 20\n  max_status_polls = 30",
    );
    c.change(&adapter, 2, &broken);
    let ds = loop {
        let ds = c.diagnostics(&uri(&adapter));
        if !ds.is_empty() {
            break ds;
        }
    };
    assert_eq!(summary(&ds)[0].0, "N0913", "{ds:?}");
    assert_eq!(summary(&ds)[0].1, 7, "{ds:?}");
    // Fixed again: both files are clean.
    c.change(&adapter, 3, &good);
    loop {
        if c.diagnostics(&uri(&adapter)).is_empty() {
            break;
        }
    }
    let (l, ch) = at(&pay_text, "GsmaMM_v1_2_CM", 0, 2);
    assert!(value(&c.hover(&pay, l, ch)).contains("rails::gsma_cm"));
    c.shutdown();
}

/// A `.nolos` file with no `nolos.toml` above it is a package of its own (ADR-0063): the
/// independent programs of `tests/soundness/`, which declare the same accounts, do not clash,
/// and a deliberately failing case still shows its code. The compiler's embedded prelude under
/// `crates/` is never checked.
#[test]
fn a_file_without_a_package_is_checked_alone() {
    let mut c = Client::start(&[&repo()], false);
    let soundness = repo().join("tests/soundness");
    let mut files: Vec<PathBuf> = fs::read_dir(&soundness)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "nolos"))
        .collect();
    files.sort();
    assert!(files.len() > 1);
    for f in &files {
        c.open(f, &fs::read_to_string(f).unwrap());
        let ds = c.diagnostics(&uri(f));
        assert!(
            !summary(&ds).iter().any(|r| r.0 == "N0002"),
            "{}: {ds:?}",
            f.display()
        );
        assert!(
            !ds.iter().any(|d| d["severity"] == 1),
            "{}: {ds:?}",
            f.display()
        );
    }

    // A failing case shows its own code, and nothing is published for its neighbours.
    let fail = repo().join("tests/check/fail/N0001_unknown_names.nolos");
    c.open(&fail, &fs::read_to_string(&fail).unwrap());
    let ds = c.diagnostics(&uri(&fail));
    assert!(summary(&ds).iter().any(|r| r.0 == "N0001"), "{ds:?}");
    let neighbour = repo().join("tests/check/fail/N0001_patterns.nolos");
    assert!(c
        .diagnostics_within(&uri(&neighbour), Duration::from_millis(500))
        .is_none());

    // The embedded prelude: no N0910, nothing at all.
    let prelude = repo().join("crates/nolos-driver/prelude/prelude.sig.nolos");
    c.open(&prelude, &fs::read_to_string(&prelude).unwrap());
    assert!(c
        .diagnostics_within(&uri(&prelude), Duration::from_millis(500))
        .is_none());
    c.shutdown();
}

#[test]
fn unknown_requests_are_method_not_found() {
    let dir = temp_package("unknown");
    let mut c = Client::start(&[&dir], false);
    let err = c.try_request("textDocument/rename", json!({})).unwrap_err();
    assert!(err.contains("not supported"), "{err}");
    c.shutdown();
}
