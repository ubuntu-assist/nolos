//! `nolos.toml`'s `[escalation]` (ADR-0058): the maker-checker threshold per currency and the
//! policy destinations a resolution releases money to. The approver never names either.
//!
//! ```toml
//! [escalation]
//! second_approver_above = { XAF = "1000000 XAF" }
//!
//! [escalation.destinations]
//! suspense = { XAF = "acct:suspense-release" }
//! unattributed = { XAF = "acct:unattributed-release" }
//! collection_received = { XAF = "acct:collections" }
//! ```

use std::collections::BTreeMap;

use nolos_currency::{minor_units, CurrencyTable};
use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_span::{FileId, Span};
use toml::de::{DeTable, DeValue};

use crate::config::{malformed, span};

/// The kinds of money a resolution releases to a destination.
pub const DESTINATION_KINDS: [&str; 3] = ["suspense", "unattributed", "collection_received"];

/// `[escalation]`, as written; [`check`] validates the values.
#[derive(Clone, Debug)]
pub struct EscalationConfig {
    /// The `escalation` key.
    pub span: Span,
    /// `second_approver_above`: each currency and its amount, as written.
    pub thresholds: Vec<Entry>,
    /// `[escalation.destinations]`: each kind, currency and ledger id.
    pub destinations: Vec<(String, Entry)>,
}

/// `XAF = "…"`.
#[derive(Clone, Debug)]
pub struct Entry {
    /// The currency code, the key.
    pub currency: String,
    /// The value.
    pub value: String,
    /// The value in `nolos.toml`.
    pub span: Span,
}

fn table_at<'a>(
    table: &'a DeTable<'a>,
    key: &str,
) -> Option<(
    &'a toml::Spanned<std::borrow::Cow<'a, str>>,
    &'a toml::Spanned<DeValue<'a>>,
)> {
    table.iter().find(|(k, _)| k.get_ref().as_ref() == key)
}

/// `{ XAF = "…", … }`, each value a string; anything else is N0909.
fn currency_map(
    file: FileId,
    what: &str,
    value: &toml::Spanned<DeValue<'_>>,
    help: &str,
) -> Result<Vec<Entry>, Box<Diagnostic>> {
    let DeValue::Table(entries) = value.get_ref() else {
        return Err(malformed(
            file,
            Some(value.span()),
            format!("`{what}` in nolos.toml must be a table of currencies"),
            help,
        ));
    };
    let mut out = Vec::new();
    for (code, v) in entries {
        let DeValue::String(text) = v.get_ref() else {
            return Err(malformed(
                file,
                Some(v.span()),
                format!("`{what}.{}` in nolos.toml must be a string", code.get_ref()),
                help,
            ));
        };
        out.push(Entry {
            currency: code.get_ref().to_string(),
            value: text.to_string(),
            span: span(file, v.span()),
        });
    }
    Ok(out)
}

/// The shape of `[escalation]`; `None` when there is none.
pub(crate) fn parse(
    file: FileId,
    table: &toml::Spanned<DeTable<'_>>,
) -> Result<Option<EscalationConfig>, Box<Diagnostic>> {
    let Some((key, sec)) = table_at(table.get_ref(), "escalation") else {
        return Ok(None);
    };
    let DeValue::Table(sec) = sec.get_ref() else {
        return Err(malformed(
            file,
            Some(key.span()),
            "`escalation` in nolos.toml must be a table".to_owned(),
            "write `[escalation]` with `second_approver_above`, then `[escalation.destinations]` (ADR-0058)",
        ));
    };
    let mut config = EscalationConfig {
        span: span(file, key.span()),
        thresholds: Vec::new(),
        destinations: Vec::new(),
    };
    for (k, v) in sec {
        match k.get_ref().as_ref() {
            "second_approver_above" => {
                config.thresholds = currency_map(
                    file,
                    "escalation.second_approver_above",
                    v,
                    "give an amount per currency, e.g. `second_approver_above = { XAF = \"1000000 XAF\" }`",
                )?;
            }
            "destinations" => {
                let DeValue::Table(kinds) = v.get_ref() else {
                    return Err(malformed(
                        file,
                        Some(v.span()),
                        "`escalation.destinations` in nolos.toml must be a table".to_owned(),
                        "write `[escalation.destinations]` with `suspense`, `unattributed` and `collection_received`",
                    ));
                };
                for (kind, accounts) in kinds {
                    let kind = kind.get_ref().to_string();
                    if !DESTINATION_KINDS.contains(&kind.as_str()) {
                        return Err(malformed(
                            file,
                            Some(accounts.span()),
                            format!("`escalation.destinations.{kind}` is not a kind of money a resolution releases"),
                            "the kinds are `suspense`, `unattributed` and `collection_received` (ADR-0058)",
                        ));
                    }
                    let what = format!("escalation.destinations.{kind}");
                    for e in currency_map(
                        file,
                        &what,
                        accounts,
                        "map each currency to a ledger id, e.g. `suspense = { XAF = \"acct:suspense-release\" }`",
                    )? {
                        config.destinations.push((kind.clone(), e));
                    }
                }
            }
            other => {
                return Err(malformed(
                    file,
                    Some(k.span()),
                    format!("`escalation.{other}` is not an `[escalation]` setting"),
                    "the settings are `second_approver_above` and `destinations` (ADR-0058)",
                ));
            }
        }
    }
    Ok(Some(config))
}

fn n0909(at: Span, message: String, help: &str) -> Diagnostic {
    Diagnostic::error(
        codes::N0909,
        message,
        Label::new(at, "here"),
        help.to_owned(),
    )
}

/// The validated policy: thresholds in minor units, and destinations by kind and currency.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    /// Per currency, in minor units: above it, a second approver.
    pub second_approver_above: BTreeMap<String, u128>,
    /// Per kind, then currency: the ledger id of the destination account.
    pub destinations: BTreeMap<String, BTreeMap<String, String>>,
}

impl Policy {
    /// As the runtime's `parsePolicy` reads it: amounts as strings of minor units.
    pub fn to_json(&self) -> String {
        let quote = |s: &str| {
            let mut out = String::from("\"");
            for c in s.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
                    c => out.push(c),
                }
            }
            out.push('"');
            out
        };
        let thresholds: Vec<String> = self
            .second_approver_above
            .iter()
            .map(|(c, n)| format!("{}:{}", quote(c), quote(&n.to_string())))
            .collect();
        let kinds: Vec<String> = self
            .destinations
            .iter()
            .map(|(k, m)| {
                let inner: Vec<String> = m
                    .iter()
                    .map(|(c, id)| format!("{}:{}", quote(c), quote(id)))
                    .collect();
                format!("{}:{{{}}}", quote(k), inner.join(","))
            })
            .collect();
        format!(
            "{{\"secondApproverAbove\":{{{}}},\"destinations\":{{{}}}}}",
            thresholds.join(","),
            kinds.join(",")
        )
    }
}

/// Validates `[escalation]` (ADR-0058 decisions 5 and 6), N0909 for each problem: a threshold
/// that is not an amount of its own currency, an unknown currency, an empty ledger id, and a
/// currency the section names with no destination for one of the three kinds.
pub fn check(
    config: &EscalationConfig,
    currencies: &CurrencyTable,
) -> Result<Policy, Vec<Diagnostic>> {
    let mut errors = Vec::new();
    let mut policy = Policy::default();
    for t in &config.thresholds {
        match minor_units(&t.value, currencies) {
            Some((minor, code, _)) if code == t.currency => {
                policy.second_approver_above.insert(t.currency.clone(), minor);
            }
            _ => errors.push(n0909(
                t.span,
                format!(
                    "`escalation.second_approver_above.{}` must be an amount in {}",
                    t.currency, t.currency
                ),
                "write the amount with its currency, within its scale, e.g. `XAF = \"1000000 XAF\"`",
            )),
        }
    }
    for (kind, d) in &config.destinations {
        if currencies.scale(&d.currency).is_none() {
            errors.push(n0909(
                d.span,
                format!(
                    "`{}` in `escalation.destinations.{kind}` is not a known currency",
                    d.currency
                ),
                "use a currency of the package's currency table, e.g. `XAF`",
            ));
        } else if d.value.trim().is_empty() {
            errors.push(n0909(
                d.span,
                format!(
                    "`escalation.destinations.{kind}.{}` names no account",
                    d.currency
                ),
                "give the ledger id of the house account the money is released to",
            ));
        } else {
            policy
                .destinations
                .entry(kind.clone())
                .or_default()
                .insert(d.currency.clone(), d.value.clone());
        }
    }
    // Every currency the section names is one resolutions happen in: each kind needs a place
    // to release its money to, or a record of that kind could never be closed.
    let mut named: Vec<&str> = config
        .thresholds
        .iter()
        .map(|t| t.currency.as_str())
        .collect();
    named.extend(config.destinations.iter().map(|(_, d)| d.currency.as_str()));
    named.sort_unstable();
    named.dedup();
    for currency in named {
        if currencies.scale(currency).is_none() {
            continue;
        }
        for kind in DESTINATION_KINDS {
            let has = policy
                .destinations
                .get(kind)
                .is_some_and(|m| m.contains_key(currency));
            if !has {
                let help = format!(
                    "add `{kind} = {{ {currency} = \"<ledger id>\" }}` under `[escalation.destinations]`: \
                     a record with no destination can never be released (ADR-0058)"
                );
                errors.push(n0909(
                    config.span,
                    format!("`[escalation.destinations]` has no `{kind}` account for {currency}"),
                    &help,
                ));
            }
        }
    }
    if errors.is_empty() {
        Ok(policy)
    } else {
        Err(errors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_policy_is_json_the_runtime_reads() {
        let mut p = Policy::default();
        p.second_approver_above.insert("XAF".into(), 1_000_000);
        p.destinations
            .entry("suspense".into())
            .or_default()
            .insert("XAF".into(), "acct:\"odd\"".into());
        assert_eq!(
            p.to_json(),
            r#"{"secondApproverAbove":{"XAF":"1000000"},"destinations":{"suspense":{"XAF":"acct:\"odd\""}}}"#
        );
    }
}
