---
description: Verify every canonical example still matches the docs and compiles
---
1. Compare each code block in `docs/12-examples.md` with its file in `examples/`; fix drift so both are identical.
2. Run `cargo run -p nolos-cli -- check examples/` for every example whose milestone is reached (see the table in 12-examples.md).
3. Confirm each "Negative example" is rejected with the documented code.
4. Report any mismatch between examples and `docs/01-language-spec.md` / `docs/02-grammar.md`.
