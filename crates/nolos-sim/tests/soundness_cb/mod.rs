//! The soundness suite's callbacks (P1.3, ADR-0070): the adapter `Momo` runs, the forgery facet,
//! and the evidence that each kind of callback was exercised. A run on an adapter that calls back
//! is classed by what its faults make of its callbacks:
//!
//! - **on time**: the rail decides at once, and its callback follows its answer;
//! - **early**: the answer is lost (`timeout`, `http_5xx_but_done`), so the callback arrives
//!   before the runtime learns the request's fate from its own answer or a poll (D15);
//! - **late**: the rail decides later (`late_success`, `late_failure`,
//!   `late_success_after_abort`) and calls back then;
//! - **duplicated** (`duplicate_callback`), **lost** (`lost_callback`) and **forged**
//!   (`forged_callback`, ADR-0069).

use std::collections::BTreeMap;
use std::sync::Mutex;

use nolos_sim::callbacks::{refusal, REJECTED, REPEATED};
use nolos_sim::faults::Forgery;
use nolos_sim::world::World;
use proptest::prelude::*;

use super::{Arg, Fault, MOMO};

/// The adapter the generated module binds `Momo` to.
#[derive(Clone, Copy, Debug)]
pub enum MomoRail {
    /// The built-in `GsmaMM_v1_2`, which does not call back.
    Builtin,
    /// `GsmaMM_v1_2_NF`, whose failures are final only `abort_final_after` (2 min) after their
    /// first report (A1′, ADR-0064).
    NonFinal,
    /// `GsmaMM_v1_2_Cb*`: the built-in's copy that calls back, signed with this scheme.
    Calls(&'static str),
}

/// The package adapters a case may bind `Momo` to, from `tests/packages`.
pub const ADAPTERS: &str = "[rails]\nadapters = [\
    \"non_final_abort/rails/gsma_nf.rail.nolos\", \
    \"soundness/rails/gsma_cb_hmac.rail.nolos\", \
    \"soundness/rails/gsma_cb_jws.rail.nolos\", \
    \"soundness/rails/gsma_cb_mtls.rail.nolos\", \
    \"soundness/rails/gsma_cb_url.rail.nolos\"]\n";

pub fn momo_rail() -> impl Strategy<Value = MomoRail> {
    prop_oneof![
        6 => Just(MomoRail::Builtin),
        2 => Just(MomoRail::NonFinal),
        1 => Just(MomoRail::Calls("hmac")),
        1 => Just(MomoRail::Calls("jws")),
        1 => Just(MomoRail::Calls("mtls")),
        1 => Just(MomoRail::Calls("url")),
    ]
}

/// A forgery, drawn for a binding whose adapter signs its callbacks.
pub fn forgery() -> impl Strategy<Value = Option<Fault>> {
    let kinds: Vec<_> = Forgery::ALL
        .iter()
        .map(|k| Just(Some(Fault("forged_callback", Some(Arg::Kind(k.name()))))))
        .collect();
    prop_oneof![
        4 => Just(None),
        1 => proptest::strategy::Union::new(kinds),
    ]
}

impl MomoRail {
    /// `prelude` with `Momo` bound to this adapter.
    pub fn bind(self, prelude: &str) -> String {
        let (import, adapter) = match self {
            MomoRail::Builtin => return prelude.to_owned(),
            MomoRail::NonFinal => ("gsma_nf".to_owned(), "GsmaMM_v1_2_NF".to_owned()),
            MomoRail::Calls(s) => {
                let mut name = s.to_owned();
                name[..1].make_ascii_uppercase();
                (format!("gsma_cb_{s}"), format!("GsmaMM_v1_2_Cb{name}"))
            }
        };
        prelude
            .replacen(
                "import rails::gsma\n",
                &format!("import rails::{import}\n"),
                1,
            )
            .replacen(
                "rail Momo : GsmaMM_v1_2 {",
                &format!("rail Momo : {adapter} {{"),
                1,
            )
    }
}

/// Runs on a calling-back `Momo` that a request reached, by the kind of callback they exercised.
static KINDS: Mutex<BTreeMap<&'static str, usize>> = Mutex::new(BTreeMap::new());
/// The same runs, by the scheme `Momo` signs with.
static SCHEMES: Mutex<BTreeMap<&'static str, usize>> = Mutex::new(BTreeMap::new());

/// What the run's callbacks on `Momo` show: an error if one the runtime should have refused, or
/// not heard, reached it. Counts the run by kind.
pub fn check(w: &World, momo: &[Fault]) -> Result<(), String> {
    if w.rails.callback_scheme(MOMO).is_none() || !w.rails.posts.iter().any(|(b, _)| b == MOMO) {
        return Ok(());
    }
    // What applied: a fault drawn may not (a request lost before the rail is never called back).
    let has = |names: &[&str]| {
        names
            .iter()
            .any(|n| w.rails.used.iter().any(|(b, u)| b == MOMO && u == n))
    };
    let heard = w
        .callbacks
        .iter()
        .filter(|r| r.event.binding == MOMO)
        .count();
    if let Some(r) = w.callbacks.iter().find(|r| r.event.forged.is_some()) {
        return Err(format!("a forged callback was recorded: {:?}", r.event));
    }
    let mut kinds = Vec::new();
    if has(&["lost_callback"]) {
        if heard > 0 {
            return Err(format!(
                "lost_callback, and {heard} callbacks on Momo were recorded"
            ));
        }
        kinds.push("lost");
    }
    let forged = momo.iter().find_map(|f| match (f.0, &f.1) {
        ("forged_callback", Some(Arg::Kind(k))) => {
            Forgery::ALL.into_iter().find(|g| g.name() == *k)
        }
        _ => None,
    });
    if let Some(kind) = forged.filter(|_| has(&["forged_callback"])) {
        let scheme = w.rails.callback_scheme(MOMO).unwrap_or("none");
        // ADR-0069 decision 3: refused with the scheme's reason, or an mTLS replay deduped.
        let seen = match refusal(scheme, kind) {
            Some(reason) => w
                .journal
                .iter()
                .any(|e| e.kind == REJECTED && e.payload.contains(reason)),
            None => w.journal.iter().any(|e| e.kind == REPEATED),
        };
        if !seen {
            return Err(format!(
                "forged_callback({}) reached Momo ({scheme}), and was not refused as ADR-0069 says",
                kind.name()
            ));
        }
        kinds.push("forged");
    }
    if heard > 0 {
        if has(&["duplicate_callback"]) {
            kinds.push("duplicated");
        }
        if has(&["late_success", "late_failure", "late_success_after_abort"]) {
            kinds.push("late");
        } else if has(&["timeout", "http_5xx_but_done"]) {
            kinds.push("early");
        } else {
            kinds.push("on time");
        }
    }
    if let Some(s) = w.rails.callback_scheme(MOMO) {
        *SCHEMES.lock().unwrap().entry(s).or_default() += 1;
    }
    let mut all = KINDS.lock().unwrap();
    for k in kinds {
        *all.entry(k).or_default() += 1;
    }
    Ok(())
}

/// The runs by kind; with `every`, an error unless each kind ran.
pub fn report(every: bool) -> Result<(), String> {
    let all = KINDS.lock().unwrap().clone();
    let schemes = SCHEMES.lock().unwrap().clone();
    println!("soundness: runs on a calling-back Momo by kind of callback (ADR-0070): {all:?}");
    println!("soundness: the same runs by scheme (ADR-0070, ADR-0071): {schemes:?}");
    let unused: Vec<_> = ["hmac_sha256", "jws", "mtls", "url_token"]
        .into_iter()
        .filter(|s| schemes.get(s).copied().unwrap_or(0) == 0)
        .collect();
    if every && !unused.is_empty() {
        return Err(format!(
            "no run reached a Momo signing with {unused:?}: {schemes:?}"
        ));
    }
    let missing: Vec<_> = ["on time", "early", "late", "duplicated", "lost", "forged"]
        .into_iter()
        .filter(|k| all.get(k).copied().unwrap_or(0) == 0)
        .collect();
    if every && !missing.is_empty() {
        return Err(format!("no run exercised callbacks {missing:?}: {all:?}"));
    }
    if all.is_empty() {
        return Err("no run reached a calling-back Momo".into());
    }
    Ok(())
}
