//! `nolos test <files> [--simulate faults]` (ADR-0047 decision 11): checks the requested modules
//! and the modules they import, lowers them to verified IR, and runs each `@test` function on
//! `nolos-sim`, once per `--simulate` fault. A module without `@test` functions has each of its
//! flows run with fixture arguments. One line per test and fault; exit 1 on any failure.

use std::fs;
use std::path::{Path, PathBuf};

use nolos_currency::CurrencyTable;
use nolos_driver::{discover, Config, SourceModule};
use nolos_hir::{DefKind, TariffValue};
use nolos_sim::faults::FaultSet;
use nolos_sim::json::Json;
use nolos_sim::testing::{run_flow, run_test, TestRun};
use nolos_sim::value::{Decimal, Rounding};
use nolos_sim::{Amount, Program, SimError, Value};
use nolos_span::SourceMap;
use nolos_types::Ty;

use crate::{collect_sources, EXIT_ERRORS, EXIT_ICE, EXIT_OK};

/// `--simulate a,b(75s),c(5 XAF)`: each fault as its own set (ADR-0047 decision 11).
fn parse_faults(text: &str, currencies: &CurrencyTable) -> Result<Vec<(String, FaultSet)>, String> {
    let mut out = Vec::new();
    for item in text.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (name, arg) = match item.split_once('(') {
            Some((n, rest)) => (n.trim(), Some(rest.trim_end_matches(')').trim())),
            None => (item, None),
        };
        let value = match (name, arg) {
            ("late_success" | "late_failure" | "not_found" | "late_success_after_abort", a) => {
                Some(Value::Int(
                    nolos_sim::value::millis(a.unwrap_or("60s")).map_err(|e| e.to_string())?,
                ))
            }
            ("crash_after" | "host_retry", a) => Some(Value::Int(
                a.unwrap_or("1")
                    .parse()
                    .map_err(|_| format!("`{item}`: not a count"))?,
            )),
            ("excess_deposit" | "deposit_mismatch" | "commit_amount", a) => {
                let text = a.unwrap_or("1 XAF");
                let (n, c) = text
                    .rsplit_once(' ')
                    .ok_or_else(|| format!("`{item}`: not an amount"))?;
                let scale = currencies
                    .scale(c)
                    .ok_or_else(|| format!("`{item}`: unknown currency"))?;
                let d = Decimal::parse(n).map_err(|e| e.to_string())?;
                let minor = d.digits * 10i128.pow(u32::from(scale).saturating_sub(d.exp));
                Some(Value::Amount(
                    Amount::of(minor, c, scale).map_err(|e| e.to_string())?,
                ))
            }
            ("fail", a) => Some(Value::Str(a.unwrap_or("failed").to_owned())),
            _ => None,
        };
        let mut set = FaultSet::default();
        set.add(name, value.as_slice()).map_err(|e| e.to_string())?;
        out.push((item.to_owned(), set));
    }
    Ok(out)
}

/// The modules `text` imports: the longest package module path that prefixes each `import`.
fn imports(text: &str, modules: &[(String, PathBuf)]) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("import ") else {
            continue;
        };
        let path = rest.split_whitespace().next().unwrap_or("");
        let best = modules
            .iter()
            .map(|(m, _)| m)
            .filter(|m| path == m.as_str() || path.starts_with(&format!("{m}::")))
            .max_by_key(|m| m.len());
        if let Some(m) = best {
            out.push(m.clone());
        }
    }
    out
}

/// A tariff row: from, up to (inclusive, or open), and a fixed fee or a rounded percentage.
type Row = (i128, Option<i128>, Result<i128, (Decimal, Rounding)>);

/// A tariff table as a function, from its rows: the fee of the first row the amount falls in.
fn tariff(rows: Vec<Row>, currency: String, scale: u8) -> nolos_sim::Tariff {
    Box::new(move |args: &[Value]| {
        let Some(Value::Amount(a)) = args.first() else {
            return Err(SimError::Runtime("a tariff takes an amount".into()));
        };
        for (lo, hi, fee) in &rows {
            if a.minor >= *lo && hi.map_or(true, |h| a.minor <= h) {
                let minor = match fee {
                    Ok(m) => *m,
                    Err((p, round)) => a.percent(p, *round)?.minor,
                };
                return Ok(Value::Amount(Amount::of(minor, &currency, scale)?));
            }
        }
        Err(SimError::Runtime(format!("no tariff row for {}", a.show())))
    })
}

/// `5000 XAF` in minor units.
fn money(text: &str, currencies: &CurrencyTable) -> Option<(i128, String, u8)> {
    let (n, c) = text.rsplit_once(' ')?;
    let scale = currencies.scale(c)?;
    let d = Decimal::parse(n).ok()?;
    Some((
        d.digits * 10i128.pow(u32::from(scale).saturating_sub(d.exp)),
        c.to_owned(),
        scale,
    ))
}

/// A checked package as the simulator runs it: its program, and the modules asked for.
pub(crate) struct Loaded {
    /// Verified IR with the package's accounts and tariffs.
    pub program: Program,
    /// The modules named on the command line.
    pub requested: Vec<String>,
    /// Each tariff's rows, for a host that evaluates them itself (`nolos sim serve`):
    /// `[from, to or null, {"fee": minor} or {"percent": "1.5", "round": "up"}]`, in minor units
    /// of the tariff's currency.
    pub tariffs: Vec<(String, Json)>,
}

/// Runs `nolos test`.
pub fn test(paths: &[PathBuf], simulate: Option<&str>) -> u8 {
    let currencies = CurrencyTable::iso();
    let Loaded {
        program, requested, ..
    } = match load(paths) {
        Ok(l) => l,
        Err(code) => return code,
    };
    let faults = match simulate.map(|s| parse_faults(s, &currencies)).transpose() {
        Ok(f) => f.unwrap_or_default(),
        Err(e) => {
            eprintln!("error: --simulate: {e}");
            return EXIT_ERRORS;
        }
    };
    let runs_of = |label: Option<&str>, set: &FaultSet| -> Vec<TestRun> {
        let mut out = Vec::new();
        for module in &requested {
            let prefix = format!("{module}::");
            let fns: Vec<&nolos_ir::Function> = program
                .module
                .functions
                .iter()
                .filter(|f| f.name.starts_with(&prefix))
                .collect();
            let tests: Vec<&str> = fns
                .iter()
                .filter(|f| f.kind == nolos_ir::FnKind::Test)
                .map(|f| f.name.as_str())
                .collect();
            if tests.is_empty() {
                for f in fns.iter().filter(|f| f.kind == nolos_ir::FnKind::Flow) {
                    out.push(run_flow(&program, &f.name, set, label));
                }
            } else {
                for t in tests {
                    out.push(run_test(&program, t, set, label));
                }
            }
        }
        out
    };
    let mut runs = Vec::new();
    if faults.is_empty() {
        runs.extend(runs_of(None, &FaultSet::default()));
    }
    for (label, set) in &faults {
        runs.extend(runs_of(Some(label), set));
    }
    let mut failed = 0;
    for r in &runs {
        let at = r
            .fault
            .as_ref()
            .map_or(String::new(), |f| format!(" [{f}]"));
        if r.passed() {
            println!("PASS {}{at}", r.name);
            continue;
        }
        failed += 1;
        let mut why: Vec<String> = r
            .violations
            .iter()
            .map(|v| format!("{}: {}", v.invariant, v.detail))
            .collect();
        if let Err(e) = &r.result {
            why.insert(0, e.to_string());
        }
        println!("FAIL {}{at}: {}", r.name, why.join("; "));
    }
    println!("{} passed, {failed} failed", runs.len() - failed);
    if failed == 0 && !runs.is_empty() {
        EXIT_OK
    } else {
        EXIT_ERRORS
    }
}

/// Checks the modules of `paths` and what they import, and lowers them for the simulator
/// (`nolos test`, `nolos sim serve`). On failure, the diagnostics are printed and the exit code
/// is returned.
pub(crate) fn load(paths: &[PathBuf]) -> Result<Loaded, u8> {
    let currencies = CurrencyTable::iso();
    let files = collect_sources(paths);
    let Some(first) = files.first() else {
        eprintln!("error: nothing to test");
        return Err(EXIT_ERRORS);
    };
    let package = match discover(first) {
        Ok(p) => p,
        Err(e) => {
            eprintln!(
                "error: cannot read the package of `{}`: {e}",
                first.display()
            );
            return Err(EXIT_ERRORS);
        }
    };
    // The requested modules, then what they import, transitively.
    let canonical: Vec<PathBuf> = files.iter().filter_map(|f| f.canonicalize().ok()).collect();
    let requested: Vec<String> = package
        .modules
        .iter()
        .filter(|(_, f)| f.canonicalize().is_ok_and(|c| canonical.contains(&c)))
        .map(|(m, _)| m.clone())
        .collect();
    if requested.is_empty() {
        eprintln!("error: `{}` is not a module", first.display());
        return Err(EXIT_ERRORS);
    }
    let mut chosen: Vec<String> = requested.clone();
    let mut i = 0;
    while i < chosen.len() {
        let file = package
            .modules
            .iter()
            .find(|(m, _)| *m == chosen[i])
            .map(|(_, f)| f.clone());
        if let Some(text) = file.and_then(|f| fs::read_to_string(f).ok()) {
            for m in imports(&text, &package.modules) {
                if !chosen.contains(&m) {
                    chosen.push(m);
                }
            }
        }
        i += 1;
    }
    let modules: Vec<(String, PathBuf)> = package
        .modules
        .iter()
        .filter(|(m, _)| chosen.contains(m))
        .cloned()
        .collect();
    let mut sources = SourceMap::new();
    let mut inputs = Vec::new();
    for (name, file) in &modules {
        let added = fs::read_to_string(file)
            .map_err(|e| e.to_string())
            .and_then(|t| {
                sources
                    .add(file.display().to_string(), t)
                    .map_err(|e| e.to_string())
            });
        match added {
            Ok(id) => inputs.push(SourceModule {
                path: name.clone(),
                file: id,
            }),
            Err(e) => {
                eprintln!("error: cannot read `{}`: {e}", file.display());
                return Err(EXIT_ERRORS);
            }
        }
    }
    let config = match package
        .config
        .as_deref()
        .map(|c| read_config(c, &mut sources))
    {
        Some(Ok(c)) => Some(c),
        Some(Err(())) => return Err(EXIT_ERRORS),
        None => None,
    };
    let checked =
        match nolos_driver::check_modules(&sources, &inputs, config.as_ref(), false, &currencies) {
            Ok(c) => c,
            Err(ice) => {
                eprintln!("{ice}");
                return Err(EXIT_ICE);
            }
        };
    if checked.diagnostics.iter().any(|d| d.is_error()) {
        for d in checked.diagnostics.iter().filter(|d| d.is_error()) {
            match d.render(&sources) {
                Ok(text) => eprint!("{text}"),
                Err(e) => eprintln!("error: {e}"),
            }
        }
        return Err(EXIT_ERRORS);
    }
    let ir = match nolos_driver::lower_ir(&checked, &currencies) {
        Ok(m) => m,
        Err(ice) => {
            eprintln!("{ice}");
            return Err(EXIT_ICE);
        }
    };
    let mut program = Program::new(ir);
    // The latency meter charges what the budget analysis costs (ADR-0051 decision D6).
    if let Some(c) = &config {
        program.ledger_ms = i128::from(c.latencies.ledger_ms);
        program.fx_quote_ms = i128::from(c.latencies.fx_quote_ms);
    }
    let mut tariffs = Vec::new();
    let p = &checked.package;
    for (id, def) in p.defs.iter() {
        let module = p
            .modules
            .get(def.module.index())
            .map_or("", |m| m.path.as_str());
        let name = p.text(def.name.symbol).to_owned();
        match &def.kind {
            DefKind::Account { .. } => {
                let Some(ty) = checked.types.items.get(&id) else {
                    continue;
                };
                let currency = match checked.tcx.get(*ty) {
                    Ty::Account(nolos_types::Cur::Const(c)) => c.as_str().to_owned(),
                    _ => continue,
                };
                let ledger = config
                    .as_ref()
                    .and_then(|c| c.accounts.iter().find(|a| a.name == name))
                    .map_or_else(|| name.clone(), |a| a.ledger.clone());
                program
                    .accounts
                    .insert(format!("{module}::{name}"), (ledger, currency));
            }
            DefKind::Tariff { rows, .. } => {
                let mut table = Vec::new();
                let mut shown = Vec::new();
                let (mut currency, mut scale) = ("XAF".to_owned(), 0u8);
                for row in rows {
                    let lo = money(p.text(row.lo.text), &currencies);
                    let hi = row
                        .hi
                        .as_ref()
                        .and_then(|h| money(p.text(h.text), &currencies));
                    let Some((lo, c, s)) = lo else { continue };
                    (currency, scale) = (c, s);
                    let fee = match &row.value {
                        TariffValue::Money(m) => match money(p.text(m.text), &currencies) {
                            Some((m, _, _)) => Ok(m),
                            None => continue,
                        },
                        TariffValue::Percent(lit, round) => {
                            let Ok(d) = Decimal::parse(p.text(lit.text)) else {
                                continue;
                            };
                            let round = round
                                .and_then(|r| Rounding::parse(r.as_str()).ok())
                                .unwrap_or(Rounding::Up);
                            Err((d, round))
                        }
                    };
                    let fee_json = match &fee {
                        Ok(m) => Json::Obj(vec![("fee".into(), Json::Str(m.to_string()))]),
                        Err((d, r)) => Json::Obj(vec![
                            ("percent".into(), Json::Str(d.show())),
                            ("round".into(), Json::Str(rounding_name(*r).into())),
                        ]),
                    };
                    shown.push(Json::Arr(vec![
                        Json::Str(lo.to_string()),
                        hi.as_ref()
                            .map_or(Json::Null, |h| Json::Str(h.0.to_string())),
                        fee_json,
                    ]));
                    table.push((lo, hi.map(|h| h.0), fee));
                }
                tariffs.push((
                    format!("{module}::{name}"),
                    Json::Obj(vec![
                        ("currency".into(), Json::Str(currency.clone())),
                        ("scale".into(), Json::Num(scale.to_string())),
                        ("rows".into(), Json::Arr(shown)),
                    ]),
                ));
                program
                    .tariffs
                    .insert(format!("{module}::{name}"), tariff(table, currency, scale));
            }
            _ => {}
        }
    }
    Ok(Loaded {
        program,
        requested,
        tariffs,
    })
}

fn rounding_name(r: Rounding) -> &'static str {
    match r {
        Rounding::Down => "down",
        Rounding::Up => "up",
        Rounding::HalfUp => "half_up",
        Rounding::HalfEven => "half_even",
    }
}

fn read_config(path: &Path, sources: &mut SourceMap) -> Result<Config, ()> {
    let text = fs::read_to_string(path)
        .map_err(|e| eprintln!("error: cannot read `{}`: {e}", path.display()))?;
    let id = sources
        .add(path.display().to_string(), text.clone())
        .map_err(|e| eprintln!("error: {e}"))?;
    Config::parse(id, &text).map_err(|d| match d.render(sources) {
        Ok(t) => eprint!("{t}"),
        Err(e) => eprintln!("error: {e}"),
    })
}
