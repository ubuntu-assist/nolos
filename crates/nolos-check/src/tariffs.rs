//! Tariffs (ADR-0052 S8): a tariff's bands cover every `Amount ≥ 0` at its scale exactly once.
//! Two bands that share an amount are **N0501**, and an amount no band covers is **N0502**.

use nolos_currency::{minor_units, CurrencyTable};
use nolos_diagnostics::{codes, Diagnostic, Label};
use nolos_hir::{DefKind, Package, ScalarLit};
use nolos_span::Span;

/// `minor` minor units at `scale`, written as a literal: `5001 XAF`, `0.01 USD`.
fn show(minor: u128, code: &str, scale: u8) -> String {
    let scale = usize::from(scale);
    if scale == 0 {
        return format!("{minor} {code}");
    }
    let digits = format!("{minor:0>width$}", width = scale + 1);
    let (int, frac) = digits.split_at(digits.len() - scale);
    format!("{int}.{frac} {code}")
}

/// One band: its bounds in minor units and where it is written.
struct Band {
    lo: u128,
    hi: Option<u128>,
    span: Span,
}

/// N0501 and N0502 for every tariff of `package`.
pub fn check(package: &Package, currencies: &CurrencyTable) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for (_, def) in package.defs.iter() {
        let DefKind::Tariff { rows, .. } = &def.kind else {
            continue;
        };
        let name = package.text(def.name.symbol).to_owned();
        let parse = |lit: &ScalarLit| minor_units(package.text(lit.text), currencies);
        let mut bands = Vec::new();
        let mut unit: Option<(String, u8)> = None;
        let mut ok = true;
        for row in rows {
            let Some((lo, code, scale)) = parse(&row.lo) else {
                ok = false;
                continue;
            };
            let hi = match &row.hi {
                Some(h) => match parse(h) {
                    Some((h, _, _)) => Some(h),
                    None => {
                        ok = false;
                        continue;
                    }
                },
                None => None,
            };
            unit.get_or_insert((code, scale));
            let span = row.hi.as_ref().map_or(row.lo.span, |h| {
                Span::new(row.lo.span.file, row.lo.span.start, h.span.end)
            });
            bands.push(Band { lo, hi, span });
        }
        // A literal the lexer or type checker rejected leaves nothing sound to compare.
        let (Some((code, scale)), true) = (unit, ok) else {
            continue;
        };
        bands.sort_by_key(|b| b.lo);
        let gap = |at: u128, span: Span, what: &str| {
            Diagnostic::error(
                codes::N0502,
                format!("tariff ranges leave a gap at {}", show(at, &code, scale)),
                Label::new(span, what.to_owned()),
                format!(
                    "every amount from 0 up must fall in exactly one band of `{name}`: start the \
                     first band at 0, make each band start right after the previous one ends, \
                     and leave the last one open (`a ..`) (ADR-0052)"
                ),
            )
        };
        let Some(first) = bands.first() else { continue };
        if first.lo > 0 {
            out.push(gap(0, first.span, "the first band starts above 0"));
        }
        for pair in bands.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            match a.hi {
                Some(h) if b.lo > h + 1 => {
                    out.push(gap(h + 1, b.span, "the band before this one ends lower"));
                }
                Some(h) if b.lo <= h => out.push(overlap(&name, a, b, b.lo, &code, scale)),
                None => out.push(overlap(&name, a, b, b.lo, &code, scale)),
                Some(_) => {}
            }
        }
        if let Some(last) = bands.last() {
            if let Some(h) = last.hi {
                out.push(gap(h + 1, last.span, "the last band is closed"));
            }
        }
    }
    out
}

fn overlap(name: &str, a: &Band, b: &Band, at: u128, code: &str, scale: u8) -> Diagnostic {
    Diagnostic::error(
        codes::N0501,
        "tariff ranges overlap".to_owned(),
        Label::new(
            b.span,
            format!("{} is also in this band", show(at, code, scale)),
        ),
        format!(
            "each amount must fall in exactly one band of `{name}`, or its fee would depend on \
             the order of the bands; make each band start right after the previous one ends \
             (ADR-0052)"
        ),
    )
    .with_secondary(Label::new(a.span, "the other band"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_literals_in_minor_units() {
        let t = CurrencyTable::iso();
        assert_eq!(minor_units("5_000 XAF", &t), Some((5000, "XAF".into(), 0)));
        assert_eq!(minor_units("12.5 USD", &t), Some((1250, "USD".into(), 2)));
        assert_eq!(minor_units("0.001 USD", &t), None);
        assert_eq!(show(1, "USD", 2), "0.01 USD");
        assert_eq!(show(5001, "XAF", 0), "5001 XAF");
    }
}
