//! `nolos escalations list|show|resolve|approve` (ADR-0058, Q-R5): reads `[escalation]` from the
//! package's `nolos.toml`, validates it (N0909), and runs the runtime's escalation command with
//! node, over the host module given with `--host`. The command itself is the runtime's
//! (`@nolos/runtime/cli`): it never accepts a typed status, amount, destination or approver.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use nolos_currency::CurrencyTable;
use nolos_driver::{Config, CONFIG_FILE};
use nolos_span::SourceMap;

use crate::{EXIT_ERRORS, EXIT_ICE};

/// What node runs: the runtime's `main`, given the arguments after the script.
const SCRIPT: &str = r#"import { pathToFileURL } from "node:url";
const spec = process.env.NOLOS_RUNTIME_CLI;
const cli = await import(spec ? pathToFileURL(spec).href : "@nolos/runtime/cli");
process.exitCode = await cli.main(process.argv.slice(1));
"#;

/// The policy JSON the runtime reads (`NOLOS_ESCALATION_POLICY`).
const POLICY_ENV: &str = "NOLOS_ESCALATION_POLICY";

/// Runs the command; `package` is where to look for `nolos.toml` (the current directory and its
/// ancestors by default).
pub(crate) fn escalations(args: &[String], package: Option<&Path>) -> u8 {
    let start = match package {
        Some(p) => p.to_path_buf(),
        None => PathBuf::from("."),
    };
    let start = match start.canonicalize() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error: cannot read `{}`: {e}", start.display());
            return EXIT_ERRORS;
        }
    };
    let Some(config_path) = start
        .ancestors()
        .map(|d| d.join(CONFIG_FILE))
        .find(|p| p.is_file())
    else {
        eprintln!(
            "error: no {CONFIG_FILE} in `{}` or above: `nolos escalations` takes its policy from the package's [escalation]",
            start.display()
        );
        return EXIT_ERRORS;
    };
    let policy = match policy(&config_path) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let (args, cwd) = absolute_host(args);
    let node = std::env::var_os("NOLOS_NODE").unwrap_or_else(|| "node".into());
    let mut cmd = Command::new(&node);
    cmd.arg("--input-type=module")
        .arg("-e")
        .arg(SCRIPT)
        .arg("--")
        .args(&args)
        .env(POLICY_ENV, policy);
    if let Some(dir) = cwd {
        // Where the host module is: its `@nolos/runtime` is the one resolved.
        cmd.current_dir(dir);
    }
    match cmd.status() {
        Ok(status) => match status.code() {
            Some(c) => u8::try_from(c).unwrap_or(EXIT_ICE),
            None => EXIT_ICE,
        },
        Err(e) => {
            eprintln!(
                "error: cannot run `{}`: {e}; `nolos escalations` needs Node.js 20+ (set NOLOS_NODE to its path)",
                Path::new(&node).display()
            );
            EXIT_ICE
        }
    }
}

/// `nolos.toml`'s `[escalation]` as the runtime's policy JSON, or the exit code after printing
/// why there is none.
fn policy(path: &Path) -> Result<String, u8> {
    let text = fs::read_to_string(path).map_err(|e| {
        eprintln!("error: cannot read `{}`: {e}", path.display());
        EXIT_ERRORS
    })?;
    let mut sources = SourceMap::new();
    let id = sources
        .add(path.display().to_string(), text.clone())
        .map_err(|e| {
            eprintln!("error: cannot read `{}`: {e}", path.display());
            EXIT_ERRORS
        })?;
    let print = |d: &nolos_diagnostics::Diagnostic| match d.render(&sources) {
        Ok(t) => eprint!("{t}"),
        Err(e) => eprintln!("error: {e}"),
    };
    let config = Config::parse(id, &text).map_err(|d| {
        print(&d);
        EXIT_ERRORS
    })?;
    let Some(escalation) = &config.escalation else {
        eprintln!(
            "error: `{}` has no [escalation]: add `second_approver_above` and `[escalation.destinations]` (ADR-0058)",
            path.display()
        );
        return Err(EXIT_ERRORS);
    };
    match nolos_driver::escalation::check(escalation, &CurrencyTable::iso()) {
        Ok(policy) => Ok(policy.to_json()),
        Err(errors) => {
            errors.iter().for_each(print);
            Err(EXIT_ERRORS)
        }
    }
}

/// The arguments with `--host`'s module made absolute, and the module's directory.
fn absolute_host(args: &[String]) -> (Vec<String>, Option<PathBuf>) {
    let mut out = Vec::with_capacity(args.len());
    let mut dir = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let (value, inline) = if a == "--host" {
            out.push(a.clone());
            match it.next() {
                Some(v) => (v.clone(), false),
                None => break,
            }
        } else if let Some(v) = a.strip_prefix("--host=") {
            (v.to_owned(), true)
        } else {
            out.push(a.clone());
            continue;
        };
        let path = PathBuf::from(&value);
        let path = path.canonicalize().unwrap_or(path);
        dir = path.parent().map(Path::to_path_buf);
        let shown = path.display().to_string();
        out.push(if inline {
            format!("--host={shown}")
        } else {
            shown
        });
    }
    (out, dir)
}
