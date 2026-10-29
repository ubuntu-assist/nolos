# Changelog

All notable changes per milestone. Format: `## Mx — title (date)` then bullet points.

## Unreleased

## M0 — Workspace skeleton (2026-10-29)
- Cargo workspace with all 22 crates from `docs/04-compiler-architecture.md` §2; every crate
  denies `unsafe_code`, and clippy denies `unwrap`/`expect` outside tests.
- `rust-toolchain.toml` (stable), `rustfmt.toml`, `clippy.toml`.
- `nolos-span`: `FileId`, `Span`, `SourceMap` with 1-based line/column lookup (columns count
  characters, so a tab is one column).
- `nolos-diagnostics`: `Code`, `Severity`, `Label`, `Diagnostic` (code, primary label and help
  are mandatory; secondary labels, notes and a `path` note are optional), rendered with
  codespan-reporting in the format of `docs/09-diagnostics.md` §1; insta snapshot test.
- `nolos` CLI (clap): `check`, `build`, `test`, `fmt`, `ir`, `lsp` print "not implemented" and
  exit 2; `check` reads its files (or directories) first. `explain N####` prints
  `docs/diagnostics/N####.md`, embedded at build time. Usage errors exit 1, not clap's default 2,
  so that 2 keeps meaning "internal compiler error".
- GitHub Actions CI: `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`.
- `examples/` holds every program from `docs/12-examples.md`.
- Project documents and specification v0.1 draft.
