//! N0602's worst case is sound (ADR-0057): for random screen templates (GSM-7 text, GSM-7
//! extension characters, other BMP text, characters outside the BMP) with every kind of
//! bounded interpolation, no rendering of the screen is longer than the computed worst case.
//! The real length is the rendered text's UTF-16 code units, and also its GSM-7 septets when the
//! check measured the screen as GSM-7. A screen that passes N0602 fits whatever it renders.
//! `PROPTEST_CASES` scales the run.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use nolos_check::sessions::{screen_measures, septets, ScreenConfig, ScreenMeasure};
use nolos_currency::{format_minor, CurrencyTable};
use nolos_driver::{Checked, SourceModule};
use nolos_span::SourceMap;
use proptest::prelude::*;

/// Characters a literal or a `String` may hold: GSM-7 basic, GSM-7 extension (2 septets), BMP
/// outside GSM-7, and outside the BMP (2 code units). No `"`, `\`, `{` or `}`, which a literal
/// would have to escape.
const POOL: &[char] = &[
    'a', 'Z', '0', ' ', '!', ':', 'é', 'Ä', 'ñ', '€', '[', ']', '~', '|', '^', '中', 'ш', '✓',
    '😀', '𝄞', '🇨',
];

/// What a screen interpolates.
#[derive(Clone, Copy, Debug)]
enum Interp {
    Msisdn,
    Code,
    Amount,
    Int,
    Name,
}

impl Interp {
    fn source(self) -> &'static str {
        match self {
            Interp::Msisdn => "{customer.msisdn}",
            Interp::Code => "{ask}",
            Interp::Amount => "{amt}",
            Interp::Int => "{n}",
            Interp::Name => "{shop(ask).name}",
        }
    }
}

fn text(max: usize) -> impl Strategy<Value = String> {
    proptest::collection::vec(proptest::sample::select(POOL), 0..=max)
        .prop_map(|cs| cs.into_iter().collect())
}

fn interp() -> impl Strategy<Value = Interp> {
    prop_oneof![
        Just(Interp::Msisdn),
        Just(Interp::Code),
        Just(Interp::Amount),
        Just(Interp::Int),
        Just(Interp::Name),
    ]
}

/// A value of each kind, as the runtime renders it: the longest ones often.
fn value(kind: Interp, max_len: usize) -> BoxedStrategy<String> {
    let digits = |lo: usize, hi: usize| {
        proptest::collection::vec(proptest::sample::select(&['0', '7', '9'][..]), lo..=hi)
            .prop_map(|d| d.into_iter().collect::<String>())
    };
    match kind {
        Interp::Msisdn => digits(1, 15).prop_map(|d| format!("+{d}")).boxed(),
        Interp::Code => {
            proptest::collection::vec(proptest::sample::select(&['A', 'z', '0', '9'][..]), 1..=12)
                .prop_map(|c| c.into_iter().collect())
                .boxed()
        }
        Interp::Amount => prop_oneof![Just(i64::MAX as u128), 0..=i64::MAX as u128]
            .prop_map(|m| format_minor(m, "XAF", 0, "en").unwrap())
            .boxed(),
        Interp::Int => prop_oneof![Just(i64::MIN), any::<i64>()]
            .prop_map(|n| n.to_string())
            .boxed(),
        Interp::Name => text(max_len).boxed(),
    }
}

/// A template: literal pieces around up to four interpolations, and a rendering of it.
fn case() -> impl Strategy<Value = (usize, Vec<String>, Vec<Interp>, Vec<String>)> {
    (0usize..=12, proptest::collection::vec(interp(), 0..=4)).prop_flat_map(|(max_len, kinds)| {
        let n = kinds.len();
        let values: Vec<BoxedStrategy<String>> = kinds.iter().map(|k| value(*k, max_len)).collect();
        (
            Just(max_len),
            proptest::collection::vec(text(6), n + 1),
            Just(kinds),
            values,
        )
    })
}

fn compile(src: &str) -> Checked {
    let mut sources = SourceMap::new();
    let id = sources.add("screens.nolos", src).unwrap();
    let inputs = [SourceModule {
        path: "screens".to_owned(),
        file: id,
    }];
    nolos_driver::check(&sources, &inputs, None, &CurrencyTable::iso()).unwrap()
}

/// The worst case the checker computes for step `show`.
fn measured(max_len: usize, template: &str) -> ScreenMeasure {
    let src = format!(
        "type Shop = {{ @max_len({max_len}) name: String }}\n\
         fn shop(code: MerchantCode) -> Shop {{\n  shop(code)\n}}\n\
         session ussd P(600s, 1000 chars) {{\n\
         \x20 step ask within 20s screen \"c\" -> MerchantCode\n\
         \x20 step amt within 20s screen \"a\" -> Amount<XAF, 0>\n\
         \x20 step n within 20s screen \"n\" -> Int\n\
         \x20 step show within 4s screen \"{template}\"\n}}\n"
    );
    let checked = compile(&src);
    // Only N0701 is expected (no record literals: the `Shop` comes from a recursive fn).
    let others: Vec<String> = checked
        .diagnostics
        .iter()
        .map(|d| d.code.to_string())
        .filter(|c| c != "N0701" && c != "N0916")
        .collect();
    assert!(others.is_empty(), "{others:?} in\n{src}");
    let measures = screen_measures(
        &checked.package,
        &checked.types,
        &checked.tcx,
        &ScreenConfig::default(),
    );
    measures
        .into_iter()
        .find(|(_, step, _)| step == "show")
        .map(|(_, _, m)| m)
        .expect("the screen of `show` is measured")
}

proptest! {
    #[test]
    fn the_worst_case_is_never_below_a_rendering((max_len, lits, kinds, values) in case()) {
        let mut template = lits[0].clone();
        let mut rendered = lits[0].clone();
        for (i, k) in kinds.iter().enumerate() {
            template.push_str(k.source());
            template.push_str(&lits[i + 1]);
            rendered.push_str(&values[i]);
            rendered.push_str(&lits[i + 1]);
        }
        let m = measured(max_len, &template);
        prop_assert!(m.unbounded.is_none());
        let units = rendered.encode_utf16().count();
        prop_assert!(units <= m.len, "{rendered:?}: {units} code units, worst case {m:?}");
        if !m.ucs2 {
            let s = septets(&rendered);
            prop_assert!(s.is_some_and(|s| s <= m.len), "{rendered:?} is not GSM-7 within {m:?}");
        }
        // A screen that passes N0602 fits, whatever it renders: as GSM-7 or as UCS-2.
        let chars = 1000;
        if m.len <= m.limit {
            let fits = septets(&rendered).is_some_and(|s| s <= chars) || units <= chars / 2;
            prop_assert!(fits, "{rendered:?} passed N0602 but does not fit");
        }
    }
}

/// The measure on fixed screens at the limit: emoji and other characters outside the BMP count
/// 2 code units, BMP text outside GSM-7 1, and a `String` field 2 per character.
#[test]
fn utf16_units_at_the_limit() {
    let m = measured(3, "Paid 😀😀!");
    assert_eq!((m.ucs2, m.len), (true, 10));
    let m = measured(3, "中文 𝄞𝄞 ok");
    assert_eq!((m.ucs2, m.len), (true, 10));
    let m = measured(3, "€[ ok");
    assert_eq!((m.ucs2, m.len), (false, 7));
    let m = measured(3, "Shop {shop(ask).name}");
    assert_eq!((m.ucs2, m.len), (true, 11));
    let m = measured(3, "{ask} {n}");
    assert_eq!((m.ucs2, m.len), (false, 33));
}
