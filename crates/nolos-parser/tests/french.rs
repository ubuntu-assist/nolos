//! French keywords (`01` §15, ADR-0056): `examples/p2p_fr.nolos` is `examples/p2p.nolos` in
//! French and parses to the same tree; every French keyword lexes to its English token; a
//! module that mixes the two is N0017; and without `keywords = "fr"` French words are names.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;

use nolos_currency::CurrencyTable;
use nolos_diagnostics::Diagnostic;
use nolos_lexer::lex_with;
use nolos_parser::parse;
use nolos_span::SourceMap;
use nolos_syntax::{print, Keywords, Kw, Lang, TokenKind};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The tree of `src` (spans left out), its language and its diagnostics.
fn parsed(src: &str, keywords: Keywords) -> (String, Option<Lang>, Vec<Diagnostic>) {
    let mut map = SourceMap::new();
    let file = map.add("x.nolos", src).unwrap();
    let lexed = lex_with(file, src, &CurrencyTable::iso(), keywords);
    let p = parse(file, src, &lexed.tokens);
    let mut ds = lexed.diagnostics;
    ds.extend(p.diagnostics);
    (print(&p.module), lexed.language, ds)
}

#[test]
fn the_french_p2p_has_the_english_tree() {
    let fr = Keywords::EnglishAndFrench;
    let en = fs::read_to_string(root().join("examples/p2p.nolos")).unwrap();
    let fr_src = fs::read_to_string(root().join("examples/p2p_fr.nolos")).unwrap();
    let (e, e_lang, e_ds) = parsed(&en, fr);
    let (f, f_lang, f_ds) = parsed(&fr_src, fr);
    assert!(e_ds.is_empty() && f_ds.is_empty(), "{e_ds:?} {f_ds:?}");
    assert_eq!(e, f);
    assert_eq!((e_lang, f_lang), (Some(Lang::En), Some(Lang::Fr)));
    // The French file really is French.
    for word in [
        "importe",
        "flux",
        "soit",
        "selon",
        "differe",
        "rapproche",
        "escalade",
    ] {
        assert!(fr_src.contains(word), "{word}");
    }
}

#[test]
fn every_french_keyword_is_its_english_token() {
    let mut map = SourceMap::new();
    for kw in Kw::ALL {
        let src = kw.french();
        let file = map.add("k.nolos", src).unwrap();
        let lexed = lex_with(file, src, &CurrencyTable::iso(), Keywords::EnglishAndFrench);
        assert_eq!(lexed.tokens[0].kind, TokenKind::Keyword(*kw), "{src}");
        let shared = kw.as_str() == kw.french();
        assert_eq!(lexed.language, (!shared).then_some(Lang::Fr), "{src}");
        // ASCII only, like every identifier (`02` §2.3), and never another keyword's English.
        assert!(src.bytes().all(|b| b.is_ascii_lowercase()), "{src}");
        assert!(
            Kw::from_ident(src).is_none_or(|k| k == *kw),
            "{src} is another English keyword"
        );
    }
    let shared: Vec<&str> = Kw::ALL
        .iter()
        .filter(|k| k.as_str() == k.french())
        .map(|k| k.as_str())
        .collect();
    assert_eq!(shared, ["rail", "session", "type"]);
}

#[test]
fn mixing_languages_is_n0017_once() {
    let src = "flux f() {\n  let x = 1\n  if vrai { }\n  return\n}\n";
    let (_, lang, ds) = parsed(src, Keywords::EnglishAndFrench);
    assert_eq!(lang, Some(Lang::Fr));
    let codes: Vec<String> = ds.iter().map(|d| d.code.to_string()).collect();
    assert_eq!(codes, ["N0017"], "{ds:?}");
    let d = &ds[0];
    assert_eq!(&src[d.primary.span.range()], "let");
    assert_eq!(&src[d.secondary[0].span.range()], "flux");
    assert!(d.help.contains("`soit`"), "{}", d.help);
    // Shared words decide nothing: `rail` and `type` go with either language.
    let ok = "type T = { a: Int }\nflux f() { soit x = 1 }\n";
    assert!(parsed(ok, Keywords::EnglishAndFrench).2.is_empty());
}

#[test]
fn without_french_keywords_french_words_are_names() {
    let src = "flow f() {\n  let soit = 1\n  let si = soit\n}\n";
    let (_, lang, ds) = parsed(src, Keywords::English);
    assert!(ds.is_empty(), "{ds:?}");
    assert_eq!(lang, Some(Lang::En));
    // Under `keywords = "fr"` they are reserved.
    assert!(!parsed(src, Keywords::EnglishAndFrench).2.is_empty());
}
