//! `nolos.toml`: the `[accounts]` table and its check against `account` declarations
//! (ADR-0026, N0907, N0908), and the package's own adapter files (`[rails] adapters`,
//! ADR-0062). Other tables are read by later milestones.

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
    /// `[build] locale`: the locales amounts render in, `["en"]` unless it says otherwise
    /// (ADR-0034). N0602 measures an amount over all of them.
    pub locales: Vec<String>,
    /// The budget analysis's latencies (ADR-0051): `[ledger] latency` and `[fx] quote_latency`.
    pub latencies: nolos_check::budgets::Latencies,
    /// `[currencies] C = { max = "…" }`: each currency's largest amount in minor units, which
    /// only N0602 reads (ADR-0052 S6).
    pub amount_max: std::collections::BTreeMap<String, u128>,
    /// `[package] keywords`: `"en"` (the default) or `"fr"`, the keyword tables its modules may
    /// use (`01` §15, ADR-0056).
    pub keywords: nolos_syntax::Keywords,
    /// `[escalation]`: maker-checker thresholds and policy destinations (ADR-0058), validated
    /// by [`crate::escalation::check`].
    pub escalation: Option<crate::escalation::EscalationConfig>,
    /// `[rails] adapters`: the package's own adapter files, in order (ADR-0062). Each one's
    /// text is read into the package's sources by [`crate::read_adapters`] before the check.
    pub adapters: Vec<AdapterEntry>,
}

/// One `[rails] adapters` entry: `"rails/mtn_cm.rail.nolos"`, relative to `nolos.toml`.
#[derive(Clone, Debug)]
pub struct AdapterEntry {
    /// The path as written.
    pub path: String,
    /// The string in `nolos.toml`.
    pub span: Span,
    /// The file once read: its id in the sources, or why it could not be read (N0922).
    pub file: Option<Result<FileId, String>>,
}

/// The locales the runtime renders amounts in (ADR-0034 decision 4).
pub const LOCALES: &[&str] = &["en", "fr"];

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

pub(crate) fn span(file: FileId, range: std::ops::Range<usize>) -> Span {
    let start = u32::try_from(range.start).unwrap_or(u32::MAX);
    let end = u32::try_from(range.end).unwrap_or(u32::MAX);
    Span::new(file, start, end)
}

/// N0909: `nolos.toml` is not valid TOML, or `[accounts]` has the wrong shape (ADR-0026).
pub(crate) fn malformed(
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
        let locales = locales(file, &table)?;
        let defaults = nolos_check::budgets::Latencies::default();
        let latencies = nolos_check::budgets::Latencies {
            ledger_ms: duration_setting(file, &table, "ledger", "latency")?
                .unwrap_or(defaults.ledger_ms),
            fx_quote_ms: duration_setting(file, &table, "fx", "quote_latency")?
                .unwrap_or(defaults.fx_quote_ms),
        };
        let amount_max = amount_max(file, &table)?;
        let keywords = keywords(file, &table)?;
        let escalation = crate::escalation::parse(file, &table)?;
        let adapters = adapters(file, &table)?;
        Ok(Config {
            file,
            accounts,
            locales,
            latencies,
            amount_max,
            keywords,
            escalation,
            adapters,
        })
    }
}

/// `[rails] adapters = ["rails/mtn_cm.rail.nolos", …]` (ADR-0062). Another shape is N0909. The
/// `[rails.<Binding>]` tables beside it are left alone.
fn adapters(
    file: FileId,
    table: &toml::Spanned<DeTable<'_>>,
) -> Result<Vec<AdapterEntry>, Box<Diagnostic>> {
    let help = "list the package's adapter files, relative to nolos.toml: \
                `[rails]` then `adapters = [\"rails/mtn_cm.rail.nolos\"]` (ADR-0062)";
    let Some((key, rails)) = table
        .get_ref()
        .iter()
        .find(|(k, _)| k.get_ref().as_ref() == "rails")
    else {
        return Ok(Vec::new());
    };
    let DeValue::Table(rails) = rails.get_ref() else {
        return Err(malformed(
            file,
            Some(key.span()),
            "`rails` in nolos.toml must be a table".to_owned(),
            help,
        ));
    };
    let Some((_, list)) = rails
        .iter()
        .find(|(k, _)| k.get_ref().as_ref() == "adapters")
    else {
        return Ok(Vec::new());
    };
    let DeValue::Array(items) = list.get_ref() else {
        return Err(malformed(
            file,
            Some(list.span()),
            "`rails.adapters` in nolos.toml must be a list of paths".to_owned(),
            help,
        ));
    };
    let mut out = Vec::new();
    for item in items {
        let DeValue::String(path) = item.get_ref() else {
            return Err(malformed(
                file,
                Some(item.span()),
                "each `rails.adapters` entry in nolos.toml must be a path string".to_owned(),
                help,
            ));
        };
        out.push(AdapterEntry {
            path: path.to_string(),
            span: span(file, item.span()),
            file: None,
        });
    }
    Ok(out)
}

/// `[package] keywords = "en" | "fr"` (ADR-0056); any other value is N0909.
fn keywords(
    file: FileId,
    table: &toml::Spanned<DeTable<'_>>,
) -> Result<nolos_syntax::Keywords, Box<Diagnostic>> {
    let value = table
        .get_ref()
        .iter()
        .find(|(k, _)| k.get_ref().as_ref() == "package")
        .and_then(|(_, sec)| match sec.get_ref() {
            DeValue::Table(sec) => sec
                .iter()
                .find(|(k, _)| k.get_ref().as_ref() == "keywords")
                .map(|(_, v)| v),
            _ => None,
        });
    let Some(value) = value else {
        return Ok(nolos_syntax::Keywords::English);
    };
    match value.get_ref() {
        DeValue::String(s) if s.as_ref() == "en" => Ok(nolos_syntax::Keywords::English),
        DeValue::String(s) if s.as_ref() == "fr" => Ok(nolos_syntax::Keywords::EnglishAndFrench),
        _ => Err(malformed(
            file,
            Some(value.span()),
            "`package.keywords` in nolos.toml must be \"en\" or \"fr\"".to_owned(),
            "write `keywords = \"fr\"` to allow French keywords (`01` §15), or leave it out for English",
        )),
    }
}

/// `[section] key = "50ms"`, in milliseconds; `None` when it is not set. Anything but a
/// duration string such as `"50ms"`, `"1s"` or `"2m"` is N0909.
fn duration_setting(
    file: FileId,
    table: &toml::Spanned<DeTable<'_>>,
    section: &str,
    key: &str,
) -> Result<Option<u64>, Box<Diagnostic>> {
    let Some((_, sec)) = table
        .get_ref()
        .iter()
        .find(|(k, _)| k.get_ref().as_ref() == section)
    else {
        return Ok(None);
    };
    let DeValue::Table(sec) = sec.get_ref() else {
        return Ok(None);
    };
    let Some((_, value)) = sec.iter().find(|(k, _)| k.get_ref().as_ref() == key) else {
        return Ok(None);
    };
    let bad = || {
        malformed(
            file,
            Some(value.span()),
            format!("`{section}.{key}` in nolos.toml must be a duration such as \"50ms\""),
            "write a whole number with `ms`, `s` or `m`, e.g. `latency = \"50ms\"` (ADR-0051)",
        )
    };
    let DeValue::String(text) = value.get_ref() else {
        return Err(bad());
    };
    let text: &str = text.as_ref();
    let i = text.find(|c: char| !c.is_ascii_digit()).ok_or_else(bad)?;
    let (num, unit) = text.split_at(i);
    let n: u64 = num.parse().map_err(|_| bad())?;
    let unit_ms = match unit {
        "ms" => 1,
        "s" => 1_000,
        "m" => 60_000,
        _ => return Err(bad()),
    };
    Ok(Some(n.saturating_mul(unit_ms)))
}

/// `[currencies] C = { …, max = "10000000" }`: the largest amount of `C` in minor units, a string
/// of digits (ADR-0052 S6). Other keys, such as the planned `scale`, are not read here. A `max`
/// that is not a string of digits is N0909.
fn amount_max(
    file: FileId,
    table: &toml::Spanned<DeTable<'_>>,
) -> Result<std::collections::BTreeMap<String, u128>, Box<Diagnostic>> {
    let mut out = std::collections::BTreeMap::new();
    let Some((_, sec)) = table
        .get_ref()
        .iter()
        .find(|(k, _)| k.get_ref().as_ref() == "currencies")
    else {
        return Ok(out);
    };
    let DeValue::Table(sec) = sec.get_ref() else {
        return Ok(out);
    };
    for (code, entry) in sec {
        let DeValue::Table(entry) = entry.get_ref() else {
            continue;
        };
        let Some((_, value)) = entry.iter().find(|(k, _)| k.get_ref().as_ref() == "max") else {
            continue;
        };
        let parsed = match value.get_ref() {
            DeValue::String(t) if !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()) => {
                t.parse::<u128>().ok()
            }
            _ => None,
        };
        let Some(n) = parsed else {
            return Err(malformed(
                file,
                Some(value.span()),
                format!(
                    "`currencies.{}.max` in nolos.toml must be a string of digits",
                    code.get_ref()
                ),
                "give the largest amount in minor units, e.g. `XAF = { max = \"10000000\" }` \
                 (ADR-0052)",
            ));
        };
        out.insert(code.get_ref().to_string(), n);
    }
    Ok(out)
}

/// `[build] locale`: one locale or a list of them, each in [`LOCALES`].
fn locales(
    file: FileId,
    table: &toml::Spanned<DeTable<'_>>,
) -> Result<Vec<String>, Box<Diagnostic>> {
    let build = table
        .get_ref()
        .iter()
        .find(|(k, _)| k.get_ref().as_ref() == "build");
    let Some((_, build)) = build else {
        return Ok(vec!["en".to_owned()]);
    };
    let DeValue::Table(build) = build.get_ref() else {
        return Ok(vec!["en".to_owned()]);
    };
    let Some((_, value)) = build.iter().find(|(k, _)| k.get_ref().as_ref() == "locale") else {
        return Ok(vec!["en".to_owned()]);
    };
    let help =
        "write `locale = \"en\"` or a list such as `locale = [\"en\", \"fr\"]`; the runtime \
                renders amounts in `en` and `fr` (ADR-0034)";
    let items: Vec<&toml::Spanned<DeValue<'_>>> = match value.get_ref() {
        DeValue::String(_) => vec![value],
        DeValue::Array(list) if !list.is_empty() => list.iter().collect(),
        _ => {
            return Err(malformed(
                file,
                Some(value.span()),
                "`build.locale` in nolos.toml must be a locale or a non-empty list of them"
                    .to_owned(),
                help,
            ))
        }
    };
    let mut out = Vec::new();
    for item in items {
        let DeValue::String(name) = item.get_ref() else {
            return Err(malformed(
                file,
                Some(item.span()),
                "a locale in nolos.toml must be a string".to_owned(),
                help,
            ));
        };
        if !LOCALES.contains(&name.as_ref()) {
            return Err(malformed(
                file,
                Some(item.span()),
                format!("unknown locale `{name}` in nolos.toml"),
                help,
            ));
        }
        if !out.iter().any(|l: &String| l == name.as_ref()) {
            out.push(name.to_string());
        }
    }
    Ok(out)
}

/// N0907 for each declared account missing from `[accounts]`, and N0908 for each entry no
/// module declares. Both are build errors (ADR-0026).
///
/// `whole_package` is false when only some of the package's modules are compiled (`nolos build`
/// with a list, ADR-0038): an entry no given module declares may be declared by another, so N0908
/// is not reported.
pub fn check_accounts(
    package: &Package,
    accounts: &[DefId],
    config: &Config,
    whole_package: bool,
) -> Vec<Diagnostic> {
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
    for entry in config.accounts.iter().filter(|_| whole_package) {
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use nolos_span::SourceMap;

    fn locales_of(text: &str) -> Result<Vec<String>, String> {
        let mut sources = SourceMap::new();
        let file = sources.add("nolos.toml", text).unwrap();
        Config::parse(file, text)
            .map(|c| c.locales)
            .map_err(|d| d.message.clone())
    }

    #[test]
    fn locales_default_to_english() {
        assert_eq!(locales_of("").unwrap(), ["en"]);
        assert_eq!(locales_of("[build]\ntargets = [\"ts\"]\n").unwrap(), ["en"]);
    }

    #[test]
    fn a_locale_or_a_list_of_them() {
        assert_eq!(locales_of("[build]\nlocale = \"fr\"\n").unwrap(), ["fr"]);
        assert_eq!(
            locales_of("[build]\nlocale = [\"fr\", \"en\", \"fr\"]\n").unwrap(),
            ["fr", "en"]
        );
    }

    #[test]
    fn anything_else_is_n0909() {
        for bad in [
            "[build]\nlocale = []\n",
            "[build]\nlocale = 3\n",
            "[build]\nlocale = [\"en\", 1]\n",
            "[build]\nlocale = \"de\"\n",
        ] {
            assert!(locales_of(bad).is_err(), "{bad}");
        }
    }
}
