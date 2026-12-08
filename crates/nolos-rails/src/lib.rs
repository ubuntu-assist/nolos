//! Rail adapters (`08` §1, ADR-0037): the `*.rail.nolos` loader and the built-in adapters.
//!
//! [`load`] lexes, parses and checks one adapter file (`02` §7.2). The built-in adapters in
//! `rails/` are embedded like the prelude; [`builtins`] loads them once, and an error in one is
//! an internal compiler error. The type checker reads each operation's parameters and custody
//! from here, and the TypeScript backend generates a client from the same [`Adapter`].
//!
//! See `docs/04-compiler-architecture.md` §2.

#![deny(unsafe_code)]

mod amount;
mod check;
mod lex;
mod model;
mod parse;
mod registry;

use std::sync::{Arc, OnceLock};

use nolos_diagnostics::Diagnostic;
use nolos_span::{FileId, SourceMap};

pub use amount::{format_major, parse_major};
pub use check::RESERVED_OPS;
pub use model::{
    reference_id, Adapter, AsyncMode, CallbackAuth, CallbackDef, CallbackKey, CallbackUrl, Custody,
    DepositEvidence, Endpoint, Field, Idempotency, Json, KeyFormat, Method, OpDef, Param, ParamTy,
    Response, Variant,
};
pub use registry::{declaration, intern, RailFile, Rails};

/// Loads the adapter in `text`, the contents of `file`.
pub fn load(file: FileId, text: &str) -> Result<Adapter, Vec<Diagnostic>> {
    let tokens = lex::lex(file, text).map_err(|d| vec![*d])?;
    let raw = parse::parse(&tokens).map_err(|d| vec![*d])?;
    check::check(raw)
}

/// A built-in adapter and the file it came from.
#[derive(Debug)]
pub struct Builtin {
    /// The file name in `rails/`, e.g. `gsma_mm_v1_2.rail.nolos`.
    pub file: &'static str,
    /// The loaded adapter.
    pub adapter: Arc<Adapter>,
}

impl Builtin {
    /// The file name without `.rail.nolos`, e.g. `gsma_mm_v1_2`: the generated client's name.
    pub fn stem(&self) -> &'static str {
        self.file.strip_suffix(".rail.nolos").unwrap_or(self.file)
    }
}

/// The built-in adapter files, embedded (ADR-0037 decision 8).
pub const BUILTIN_FILES: &[(&str, &str)] = &[
    (
        "aggregator_generic.rail.nolos",
        include_str!("../../../rails/aggregator_generic.rail.nolos"),
    ),
    (
        "gsma_mm_v1_2.rail.nolos",
        include_str!("../../../rails/gsma_mm_v1_2.rail.nolos"),
    ),
    (
        "mojaloop_fspiop_v1_1.rail.nolos",
        include_str!("../../../rails/mojaloop_fspiop_v1_1.rail.nolos"),
    ),
];

/// The built-in adapters, loaded once. `Err` is the rendered diagnostics of a broken built-in:
/// an internal compiler error.
pub fn builtins() -> Result<&'static [Builtin], String> {
    static LOADED: OnceLock<Result<Vec<Builtin>, String>> = OnceLock::new();
    LOADED
        .get_or_init(|| {
            let mut sources = SourceMap::new();
            let mut out = Vec::new();
            for (name, text) in BUILTIN_FILES {
                let file = sources
                    .add(format!("rails/{name}"), (*text).to_owned())
                    .map_err(|e| e.to_string())?;
                match load(file, text) {
                    Ok(adapter) => out.push(Builtin {
                        file: name,
                        adapter: Arc::new(adapter),
                    }),
                    Err(diags) => {
                        let mut text = format!("the built-in adapter `rails/{name}` is broken:\n");
                        for d in diags {
                            text.push_str(&d.render(&sources).map_err(|e| e.to_string())?);
                        }
                        return Err(text);
                    }
                }
            }
            Ok(out)
        })
        .as_ref()
        .map(Vec::as_slice)
        .map_err(Clone::clone)
}

/// The built-in adapter called `name`, if it exists and the built-ins load.
pub fn find(name: &str) -> Option<&'static Builtin> {
    builtins().ok()?.iter().find(|b| b.adapter.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_load() {
        let b = builtins().unwrap_or_else(|e| panic!("{e}"));
        let names: Vec<_> = b.iter().map(|b| b.adapter.name.as_str()).collect();
        assert_eq!(
            names,
            ["Aggregator_Generic", "GsmaMM_v1_2", "Mojaloop_FSPIOP_v1_1"]
        );
        let gsma = find("GsmaMM_v1_2").map(|b| &b.adapter);
        let debit = gsma.and_then(|a| a.op("debit"));
        assert_eq!(debit.map(|o| o.custody), Some(Custody::Internal));
        assert_eq!(debit.map(|o| o.params[0].ty), Some(ParamTy::Collection));
        assert_eq!(debit.map(OpDef::key_index), Some(2));
        let credit = gsma.and_then(|a| a.op("credit"));
        assert_eq!(credit.map(|o| o.custody), Some(Custody::Outbound));
        assert_eq!(
            gsma.and_then(|a| a.key_header.as_deref()),
            Some("X-CorrelationID")
        );
        let mojaloop = find("Mojaloop_FSPIOP_v1_1").map(|b| &b.adapter);
        assert_eq!(mojaloop.map(|a| a.idempotency), Some(Idempotency::Replay));
        assert_eq!(mojaloop.map(|a| a.not_found_final_after_ms), Some(30_000));
        assert_eq!(
            mojaloop.map(|a| a.idempotency_retention_ms),
            Some(30 * 86_400_000)
        );
        // ADR-0038: the switch echoes the key, so an answer about another transfer is Unknown.
        let transfer = mojaloop.and_then(|a| a.op("transfer"));
        assert_eq!(
            transfer.and_then(|o| o.response.key.clone()),
            Some(vec!["transferId".to_owned()])
        );
        // ADR-0045: payout is outbound, charge internal; reject, final aborts, the key echoed.
        let agg = find("Aggregator_Generic").map(|b| &b.adapter);
        assert_eq!(agg.map(|a| a.idempotency), Some(Idempotency::Reject));
        assert_eq!(agg.map(|a| a.aborts_final), Some(true));
        assert_eq!(agg.map(|a| a.not_found_final_after_ms), Some(120_000));
        assert_eq!(
            agg.map(|a| a.idempotency_retention_ms),
            Some(30 * 86_400_000)
        );
        let payout = agg.and_then(|a| a.op("payout"));
        assert_eq!(payout.map(|o| o.custody), Some(Custody::Outbound));
        assert_eq!(
            payout.map(|o| o.lookup.path.as_str()),
            Some("/payouts/{key}")
        );
        assert_eq!(
            payout.and_then(|o| o.response.key.clone()),
            Some(vec!["id".to_owned()])
        );
        let charge = agg.and_then(|a| a.op("charge"));
        assert_eq!(charge.map(|o| o.custody), Some(Custody::Internal));
        assert_eq!(charge.map(|o| o.params[0].ty), Some(ParamTy::Collection));
    }
}
