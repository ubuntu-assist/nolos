//! `nolos.toml`: the `[accounts]` table and its check against `account` declarations
//! (ADR-0026, N0907, N0908). Other tables are read by later milestones.

use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_hir::{DefId, Package};
use nolos_span::{FileId, Span};
use toml::de::{DeTable, DeValue};

/// The parts of `nolos.toml` the driver uses.
#[derive(Clone, Debug)]
pub struct Config {
    /// The `nolos.toml` file.
    pub file: FileId,
    /// `[accounts]`: each house account name and its ledger id.
    pub accounts: Vec<AccountEntry>,
}

/// One `[accounts]` entry: `revenue = "acct:revenue"`.
#[derive(Clone, Debug)]
pub struct AccountEntry {
    /// The account name.
    pub name: String,
    /// Its ledger id.
    pub ledger: String,
    /// The key in `nolos.toml`.
    pub span: Span,
}

fn span(file: FileId, range: std::ops::Range<usize>) -> Span {
    let start = u32::try_from(range.start).unwrap_or(u32::MAX);
    let end = u32::try_from(range.end).unwrap_or(u32::MAX);
    Span::new(file, start, end)
}

/// N0909: `nolos.toml` is not valid TOML, or `[accounts]` has the wrong shape (ADR-0026).
fn malformed(
    file: FileId,
    range: Option<std::ops::Range<usize>>,
    message: String,
    help: &str,
) -> Box<Diagnostic> {
    let at = range.map_or(Span::new(file, 0, 0), |r| span(file, r));
    Box::new(Diagnostic::error(
        codes::N0909,
        message,
        Label::new(at, "here"),
        help.to_owned(),
    ))
}

impl Config {
    /// Parses `text`, the contents of `file`. A malformed file is N0909.
    pub fn parse(file: FileId, text: &str) -> Result<Config, Box<Diagnostic>> {
        let table = DeTable::parse(text).map_err(|e| {
            malformed(
                file,
                e.span(),
                format!("nolos.toml is not valid TOML: {}", e.message().trim_end()),
                "fix the TOML syntax (https://toml.io); the package cannot be checked until then",
            )
        })?;
        let mut accounts = Vec::new();
        let section = table
            .get_ref()
            .iter()
            .find(|(k, _)| k.get_ref().as_ref() == "accounts");
        if let Some((key, value)) = section {
            let DeValue::Table(entries) = value.get_ref() else {
                return Err(malformed(
                    file,
                    Some(key.span()),
                    "`accounts` in nolos.toml must be a table".to_owned(),
                    "write `[accounts]` followed by `name = \"ledger id\"` lines",
                ));
            };
            for (name, ledger) in entries {
                let DeValue::String(id) = ledger.get_ref() else {
                    return Err(malformed(
                        file,
                        Some(ledger.span()),
                        format!(
                            "`accounts.{}` in nolos.toml must be a string",
                            name.get_ref()
                        ),
                        "map each account to its ledger id, e.g. `revenue = \"acct:revenue\"`",
                    ));
                };
                accounts.push(AccountEntry {
                    name: name.get_ref().to_string(),
                    ledger: id.to_string(),
                    span: span(file, name.span()),
                });
            }
        }
        Ok(Config { file, accounts })
    }
}

/// N0907 for each declared account missing from `[accounts]`, and N0908 for each entry no
/// module declares. Both are build errors (ADR-0026).
pub fn check_accounts(package: &Package, accounts: &[DefId], config: &Config) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for &account in accounts {
        let name = package.defs[account].name;
        let text = package.text(name.symbol);
        if !config.accounts.iter().any(|e| e.name == text) {
            out.push(Diagnostic::error(
                codes::N0907,
                format!("house account `{text}` is not mapped in nolos.toml"),
                Label::new(name.span, "declared here"),
                format!("add `{text} = \"<ledger id>\"` under `[accounts]` in nolos.toml"),
            ));
        }
    }
    for entry in &config.accounts {
        let declared = accounts
            .iter()
            .any(|&a| package.text(package.defs[a].name.symbol) == entry.name);
        if !declared {
            out.push(Diagnostic::error(
                codes::N0908,
                format!(
                    "nolos.toml maps account `{}`, which no module declares",
                    entry.name
                ),
                Label::new(entry.span, "no `account` declaration with this name"),
                format!(
                    "declare it with `account {}: Account<…>`, or remove the entry",
                    entry.name
                ),
            ));
        }
    }
    out
}
