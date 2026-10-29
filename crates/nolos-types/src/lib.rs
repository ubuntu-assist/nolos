//! `Ty`, `Kind`, the ISO 4217 currency table and unification.
//!
//! See `docs/04-compiler-architecture.md` §2.

#![deny(unsafe_code)]

/// The ISO 4217 table, owned by the leaf crate `nolos-currency` (ADR-0012).
pub use nolos_currency as currency;
