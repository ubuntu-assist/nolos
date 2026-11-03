---
description: Start or continue the next unfinished milestone from the roadmap
---
1. Read `CLAUDE.md`, then `docs/11-roadmap.md`. Find the first milestone with unchecked items.
2. Read the docs that milestone depends on (spec, grammar, type system, architecture, IR, codegen, rails, diagnostics, testing).
3. Propose a short plan (files to create/change, tests to add) and wait for my approval.
4. Implement item by item. After each item: run `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and tick the checkbox.
5. When every acceptance criterion passes, add a `CHANGELOG.md` entry and summarise what was done and what's next.
Never weaken a core guarantee to make a test pass. If the spec doesn't answer a question, stop and ask me.
