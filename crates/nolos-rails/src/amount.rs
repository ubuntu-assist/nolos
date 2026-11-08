//! Amounts on the wire (ADR-0037 decisions 5 and 11): decimal strings in major units, parsed
//! exactly to integer minor units with the currency's exponent. No float is ever involved.
//!
//! This is the reference implementation. Its vectors, `tests/rails/amounts.json`, are checked
//! against the runtime's `parseMajor` and `formatMajor`.

/// Parses `text`, a non-negative decimal in major units, to minor units at `scale` (the
/// currency's exponent). `"1234.5"` at scale 2 is `123450`; `"1234"` at scale 0 is `1234`.
///
/// Accepted: one or more ASCII digits, then optionally `.` and one to `scale` digits. Rejected:
/// an empty string, a sign, an exponent, spaces, separators, a leading or trailing `.`, more
/// decimals than `scale`, and anything that overflows `i128`.
pub fn parse_major(text: &str, scale: u8) -> Option<i128> {
    let (int, frac) = match text.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (text, None),
    };
    if int.is_empty() || !int.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let frac = match frac {
        None => "",
        Some(f) if !f.is_empty() && f.len() <= usize::from(scale) => f,
        Some(_) => return None,
    };
    if !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut v: i128 = 0;
    for b in int.bytes().chain(frac.bytes()) {
        v = v.checked_mul(10)?.checked_add(i128::from(b - b'0'))?;
    }
    for _ in frac.len()..usize::from(scale) {
        v = v.checked_mul(10)?;
    }
    Some(v)
}

/// Formats non-negative `minor` units at `scale` as the canonical decimal string: exactly
/// `scale` decimals, no separators. `123450` at scale 2 is `"1234.50"`. `None` for a negative
/// amount, which never travels.
pub fn format_major(minor: i128, scale: u8) -> Option<String> {
    if minor < 0 {
        return None;
    }
    let digits = minor.to_string();
    let scale = usize::from(scale);
    if scale == 0 {
        return Some(digits);
    }
    let padded = format!("{digits:0>width$}", width = scale + 1);
    let (int, frac) = padded.split_at(padded.len() - scale);
    Some(format!("{int}.{frac}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn examples() {
        assert_eq!(parse_major("1234.5", 2), Some(123_450));
        assert_eq!(parse_major("1234.50", 2), Some(123_450));
        assert_eq!(parse_major("1234", 2), Some(123_400));
        assert_eq!(parse_major("1234", 0), Some(1234));
        assert_eq!(parse_major("0.001", 3), Some(1));
        assert_eq!(parse_major("007", 0), Some(7));
        for bad in [
            "", ".", "1.", ".5", "-1", "+1", "1e3", "1E3", " 1", "1 ", "1,000", "1_000", "0x10",
            "1.234", "NaN", "Infinity", "1.2.3", "١٢",
        ] {
            assert_eq!(parse_major(bad, 2), None, "{bad:?}");
        }
        assert_eq!(parse_major("1.5", 0), None);
        assert_eq!(format_major(123_450, 2).as_deref(), Some("1234.50"));
        assert_eq!(format_major(5, 2).as_deref(), Some("0.05"));
        assert_eq!(format_major(0, 3).as_deref(), Some("0.000"));
        assert_eq!(format_major(1234, 0).as_deref(), Some("1234"));
        assert_eq!(format_major(-1, 2), None);
    }

    #[test]
    fn overflow_is_rejected() {
        let max = i128::MAX.to_string();
        assert_eq!(parse_major(&max, 0), Some(i128::MAX));
        assert_eq!(parse_major(&format!("{max}0"), 0), None);
        assert_eq!(parse_major(&max, 1), None);
    }

    proptest! {
        /// Formatting then parsing is the identity, at every scale.
        #[test]
        fn format_then_parse(minor in 0i128..=i128::MAX / 1000, scale in 0u8..=4) {
            let text = format_major(minor, scale).unwrap();
            prop_assert_eq!(parse_major(&text, scale), Some(minor));
        }

        /// Fewer decimals than the scale pad with zeros: `"12.3"` is `"12.30"`.
        #[test]
        fn short_decimals_pad(int in 0u64..1_000_000_000, frac in 0u32..1000, digits in 1usize..=3, scale in 3u8..=4) {
            let f = format!("{frac:0>3}");
            let f = &f[..digits];
            let text = format!("{int}.{f}");
            let mut want = i128::from(int);
            for _ in 0..scale { want *= 10; }
            let mut fv: i128 = f.parse().unwrap();
            for _ in digits..usize::from(scale) { fv *= 10; }
            prop_assert_eq!(parse_major(&text, scale), Some(want + fv));
        }

        /// More decimals than the scale never parse: they would be silently rounded.
        #[test]
        fn extra_decimals_reject(int in 0u64..1_000_000, extra in 1usize..4, scale in 0u8..=3) {
            let text = format!("{int}.{}", "1".repeat(usize::from(scale) + extra));
            prop_assert_eq!(parse_major(&text, scale), None);
        }

        /// Any string with a character outside `[0-9.]` is not an amount.
        #[test]
        fn non_numeric_rejects(s in "[0-9]{0,4}[^0-9.][0-9.]{0,4}", scale in 0u8..=3) {
            prop_assert_eq!(parse_major(&s, scale), None);
        }

        /// The parser agrees with a slow reference built from string arithmetic.
        #[test]
        fn agrees_with_reference(s in "[0-9.]{0,8}", scale in 0u8..=3) {
            let reference = (|| {
                let mut parts = s.split('.');
                let int = parts.next()?;
                let frac = parts.next();
                if parts.next().is_some() || int.is_empty() { return None; }
                let frac = match frac { None => String::new(), Some("") => return None, Some(f) => f.to_owned() };
                if frac.len() > usize::from(scale) { return None; }
                let all = format!("{int}{frac:0<width$}", width = usize::from(scale));
                all.parse::<i128>().ok()
            })();
            prop_assert_eq!(parse_major(&s, scale), reference);
        }
    }
}
