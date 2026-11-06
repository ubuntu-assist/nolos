//! Tests that run a phase on compiled programs. They live here, in `tests/`, because they need
//! both `nolos-driver` and the phase under test: this way the phase crate never depends on the
//! driver, not even as a dev-dependency, and the driver can depend on it freely.
//!
//! See `docs/10-testing.md`.

#![deny(unsafe_code)]
