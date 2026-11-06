//! `.kir` parser fuzz target: the parser must never panic, and whatever it accepts must print
//! to text that parses back to the same text (`docs/05-ir.md` §5, `docs/10-testing.md`).

#![no_main]
#![deny(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use nolos_ir::{parse, print};

fuzz_target!(|data: &[u8]| {
    let src = String::from_utf8_lossy(data);
    let Ok(module) = parse(&src) else {
        return;
    };
    let text = print(&module);
    let again = parse(&text).unwrap_or_else(|e| panic!("printed text does not parse: {e}\n{text}"));
    assert_eq!(print(&again), text);
});
