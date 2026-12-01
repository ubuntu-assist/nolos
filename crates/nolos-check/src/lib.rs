//! Dataflow framework and the guarantee analyses (G1-G5).
//!
//! The framework (`docs/03-type-system.md` §4, ADR-0029) is a forward analysis over
//! MIR: [`dataflow`] is the solver, [`bitset`] the state, [`paths`] the move paths that bits
//! stand for, and [`visit`] the walk over a statement's places. [`reaching`] is a small
//! analysis that exercises all of it. [`linearity`] is the check of G1, and [`exhaustive`] the
//! check of G2.
//!
//! See `docs/04-compiler-architecture.md` §2.

#![deny(unsafe_code)]

pub mod bitset;
pub mod budgets;
pub mod dataflow;
pub mod effects;
pub mod exhaustive;
pub mod frames;
pub mod idempotency;
pub mod linearity;
pub mod paths;
pub mod pins;
pub mod reaching;
pub mod recursion;
pub mod sessions;
pub mod tariffs;
pub mod typestate;
pub mod visit;

#[cfg(test)]
mod test_support;
