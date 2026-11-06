//! Verifier fuzz target: the verifier must never panic or hang on any module the parser accepts,
//! however invalid (`docs/05-ir.md` §4, `docs/10-testing.md`).

#![no_main]
#![deny(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use nolos_ir::{parse, verify::verify};

fuzz_target!(|data: &[u8]| {
    let src = String::from_utf8_lossy(data);
    if let Ok(module) = parse(&src) {
        let _ = verify(&module);
    }
});
