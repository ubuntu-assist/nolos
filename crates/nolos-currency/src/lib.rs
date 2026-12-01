//! The ISO 4217 currency table: currency code → default scale (minor-unit digits).
//!
//! A leaf crate (ADR-0012) so that the lexer can recognise money literals (N0012) and check
//! their decimals (N0011) without depending on the type system. The type checker uses the same
//! [`CurrencyTable`] to give `5000 XAF` the type `Amount<XAF, scale>` (`docs/01-language-spec.md`
//! §3.1). Both receive it from the driver, so scale overrides from `nolos.toml` apply equally.

#![deny(unsafe_code)]

/// The largest scale a Nolos currency may have (`docs/01-language-spec.md` §3).
pub const MAX_SCALE: u8 = 6;

/// One row of the ISO 4217 table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CurrencyInfo {
    /// The three-letter uppercase code, e.g. `XAF`.
    pub code: &'static str,
    /// Number of minor-unit digits: 0 for XAF, 2 for USD, 3 for KWD.
    pub scale: u8,
}

const fn c(code: &'static str, scale: u8) -> CurrencyInfo {
    CurrencyInfo { code, scale }
}

/// The built-in rows, sorted by code so lookups can binary-search.
static ISO_4217: &[CurrencyInfo] = &[
    c("AED", 2),
    c("AOA", 2),
    c("AUD", 2),
    c("BHD", 3),
    c("BIF", 0),
    c("BWP", 2),
    c("CAD", 2),
    c("CDF", 2),
    c("CHF", 2),
    c("CLF", 4),
    c("CLP", 0),
    c("CNY", 2),
    c("CVE", 2),
    c("DJF", 0),
    c("DZD", 2),
    c("EGP", 2),
    c("ERN", 2),
    c("ETB", 2),
    c("EUR", 2),
    c("GBP", 2),
    c("GHS", 2),
    c("GMD", 2),
    c("GNF", 0),
    c("INR", 2),
    c("IQD", 3),
    c("ISK", 0),
    c("JOD", 3),
    c("JPY", 0),
    c("KES", 2),
    c("KMF", 0),
    c("KRW", 0),
    c("KWD", 3),
    c("LRD", 2),
    c("LSL", 2),
    c("LYD", 3),
    c("MAD", 2),
    c("MGA", 2),
    c("MRU", 2),
    c("MUR", 2),
    c("MWK", 2),
    c("MZN", 2),
    c("NAD", 2),
    c("NGN", 2),
    c("OMR", 3),
    c("PYG", 0),
    c("RWF", 0),
    c("SAR", 2),
    c("SCR", 2),
    c("SDG", 2),
    c("SLE", 2),
    c("SOS", 2),
    c("SSP", 2),
    c("STN", 2),
    c("SZL", 2),
    c("TND", 3),
    c("TZS", 2),
    c("UGX", 0),
    c("USD", 2),
    c("UYW", 4),
    c("VND", 0),
    c("VUV", 0),
    c("XAF", 0),
    c("XOF", 0),
    c("XPF", 0),
    c("ZAR", 2),
    c("ZMW", 2),
];

/// The currencies a compilation knows, with the scale of each.
///
/// [`CurrencyTable::iso`] (also the [`Default`]) holds the built-in ISO 4217 scales. Overrides
/// from `nolos.toml` will be applied on top of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CurrencyTable {
    /// Sorted by code.
    rows: Vec<CurrencyInfo>,
}

impl CurrencyTable {
    /// The built-in ISO 4217 table.
    pub fn iso() -> Self {
        Self {
            rows: ISO_4217.to_vec(),
        }
    }

    /// The row for `code`, or `None` if it is not a known currency. Codes are case-sensitive:
    /// `xaf` is not a currency.
    pub fn lookup(&self, code: &str) -> Option<CurrencyInfo> {
        self.rows
            .binary_search_by(|row| row.code.cmp(code))
            .ok()
            .and_then(|i| self.rows.get(i).copied())
    }

    /// The scale of `code`, or `None` if it is not a known currency.
    pub fn scale(&self, code: &str) -> Option<u8> {
        self.lookup(code).map(|row| row.scale)
    }

    /// Every known currency, sorted by code.
    pub fn iter(&self) -> impl Iterator<Item = CurrencyInfo> + '_ {
        self.rows.iter().copied()
    }
}

impl Default for CurrencyTable {
    fn default() -> Self {
        Self::iso()
    }
}

/// The text of `minor` minor units of `currency` at `scale` in `locale` (`en`: `1,234.50 USD`;
/// `fr`: `1 234,50 EUR`), exactly as the runtime's `formatMinor` renders it (ADR-0034 decision
/// 4). `None` for an unknown locale.
pub fn format_minor(minor: u128, currency: &str, scale: u8, locale: &str) -> Option<String> {
    let (group, decimal) = match locale {
        "en" => (',', '.'),
        "fr" => (' ', ','),
        _ => return None,
    };
    let scale = usize::from(scale);
    let digits = format!("{minor:0>width$}", width = scale + 1);
    let (int, frac) = digits.split_at(digits.len() - scale);
    let mut grouped = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            grouped.push(group);
        }
        grouped.push(c);
    }
    if !frac.is_empty() {
        grouped.push(decimal);
        grouped.push_str(frac);
    }
    Some(format!("{grouped} {currency}"))
}

/// The most characters an amount of at most `max_minor` renders to in any of `locales`, for
/// N0602 (ADR-0034 decision 4, ADR-0052 S6): the runtime's `maxRenderedLength`. Rendering only
/// grows with the amount, so the largest one is the longest. `None` for an unknown locale.
pub fn max_rendered_length(
    currency: &str,
    scale: u8,
    max_minor: u128,
    locales: &[String],
) -> Option<usize> {
    locales
        .iter()
        .map(|l| format_minor(max_minor, currency, scale, l).map(|t| t.chars().count()))
        .try_fold(0, |best, n| n.map(|n| best.max(n)))
}

/// `5000 XAF`, `5_000 XAF` or `12.50 USD` in minor units of its currency, with the code and
/// scale. `None` if it is not a money literal of a known currency, or has too many decimals
/// (which the lexer already reported).
pub fn minor_units(text: &str, currencies: &CurrencyTable) -> Option<(u128, String, u8)> {
    let at = text.find(|c: char| c.is_ascii_alphabetic())?;
    let (num, code) = text.split_at(at);
    let code = code.trim();
    let scale = currencies.scale(code)?;
    let num: String = num.trim().chars().filter(|c| *c != '_').collect();
    let (int, frac) = num.split_once('.').unwrap_or((&num, ""));
    if frac.len() > usize::from(scale) || int.is_empty() {
        return None;
    }
    let digits = format!("{int}{frac:0<width$}", width = usize::from(scale));
    Some((digits.parse().ok()?, code.to_owned(), scale))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iso_scale(code: &str) -> Option<u8> {
        CurrencyTable::iso().scale(code)
    }

    #[test]
    fn required_currencies_have_their_iso_scales() {
        let expected = [
            ("XAF", 0),
            ("XOF", 0),
            ("NGN", 2),
            ("KES", 2),
            ("GHS", 2),
            ("ZAR", 2),
            ("USD", 2),
            ("EUR", 2),
            ("GBP", 2),
            ("JPY", 0),
        ];
        for (code, scale) in expected {
            assert_eq!(iso_scale(code), Some(scale), "{code}");
        }
    }

    #[test]
    fn three_and_four_digit_scales() {
        assert_eq!(iso_scale("KWD"), Some(3));
        assert_eq!(iso_scale("TND"), Some(3));
        assert_eq!(iso_scale("CLF"), Some(4));
    }

    #[test]
    fn unknown_or_wrongly_cased_codes_are_none() {
        for code in ["xaf", "Xaf", "XYZ", "US", "USDT", ""] {
            assert_eq!(CurrencyTable::iso().lookup(code), None, "{code:?}");
        }
    }

    #[test]
    fn lookup_returns_the_row() {
        assert_eq!(
            CurrencyTable::default().lookup("XAF"),
            Some(CurrencyInfo {
                code: "XAF",
                scale: 0
            })
        );
    }

    #[test]
    fn table_is_sorted_unique_and_well_formed() {
        for pair in ISO_4217.windows(2) {
            assert!(
                pair[0].code < pair[1].code,
                "{} before {}",
                pair[0].code,
                pair[1].code
            );
        }
        let table = CurrencyTable::iso();
        assert_eq!(table.iter().count(), ISO_4217.len());
        for row in ISO_4217 {
            assert_eq!(row.code.len(), 3, "{}", row.code);
            assert!(
                row.code.bytes().all(|b| b.is_ascii_uppercase()),
                "{}",
                row.code
            );
            assert!(row.scale <= MAX_SCALE, "{}", row.code);
            // Every row is reachable through the binary search.
            assert_eq!(table.lookup(row.code), Some(*row));
        }
    }

    #[test]
    fn amounts_render_as_the_runtime_does() {
        assert_eq!(
            format_minor(123_450, "USD", 2, "en").as_deref(),
            Some("1,234.50 USD")
        );
        assert_eq!(
            format_minor(123_450, "EUR", 2, "fr").as_deref(),
            Some("1 234,50 EUR")
        );
        assert_eq!(
            format_minor(1_234, "XAF", 0, "fr").as_deref(),
            Some("1 234 XAF")
        );
        assert_eq!(format_minor(5, "USD", 2, "en").as_deref(), Some("0.05 USD"));
        assert_eq!(format_minor(0, "XAF", 0, "en").as_deref(), Some("0 XAF"));
        let both = ["en".to_owned(), "fr".to_owned()];
        // i64::MAX XAF: 19 digits, 6 separators, a space and the code.
        let max = u128::try_from(i64::MAX).unwrap_or(0);
        assert_eq!(max_rendered_length("XAF", 0, max, &both), Some(29));
        assert_eq!(max_rendered_length("XAF", 0, 10_000_000, &both), Some(14));
        assert_eq!(max_rendered_length("XAF", 0, 1, &["de".to_owned()]), None);
    }
}
