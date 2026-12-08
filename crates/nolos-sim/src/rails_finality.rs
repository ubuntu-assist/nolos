//! A1′ in the simulated client (ADR-0064): a failure from a rail with `aborts_final = false` is
//! `Unknown` until `abort_final_after` after its first report, which is kept on the key.

use crate::ledger::Ledger;
use crate::value::{HoldRef, Value};

use super::{Marks, Rails};

impl Rails {
    /// Whether `binding`'s adapter takes our own lookup's `Committed` as a collection's deposit
    /// (`deposit_evidence = lookup`, ADR-0073): its rail then reports no deposit by itself.
    pub fn deposit_by_lookup(&self, binding: &str) -> bool {
        self.adapters
            .get(binding)
            .is_some_and(|a| a.deposit_evidence == nolos_rails::DepositEvidence::Lookup)
    }

    /// The adapter's `abort_final_after`, in milliseconds, when its failures are not final at once
    /// (`aborts_final = false`, A1′).
    pub fn abort_final_after(&self, binding: &str) -> Option<i128> {
        self.adapters
            .get(binding)
            .filter(|a| !a.aborts_final)
            .and_then(|a| a.abort_final_after_ms)
            .map(i128::from)
    }

    /// As `HttpRail` with an abort log (ADR-0064): an `Aborted` answer from a rail with
    /// `aborts_final = false` records its first report on the key, and is `Unknown` until
    /// `abort_final_after` after it. `reference` is the answer's.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn non_final(
        &self,
        ledger: &mut Ledger,
        binding: &str,
        key: &str,
        op: &str,
        hold: &HoldRef,
        reference: Option<String>,
        read: (Value, Marks),
        now: i128,
    ) -> (Value, Marks) {
        let (v, mut marks) = read;
        let Some(after) = self.abort_final_after(binding) else {
            return (v, marks);
        };
        if !matches!(&v, Value::Enum(tag, _) if tag == "Aborted") {
            return (v, marks);
        }
        let first = match ledger.abort_reported(binding, key, now) {
            Some((hold_id, first, recorded)) => {
                if recorded {
                    marks.abort_reported = Some((hold_id, now));
                }
                first
            }
            None => now,
        };
        if now >= first + after {
            return (v, marks);
        }
        marks.abort_final_at = Some(first + after);
        let probe = Value::HoldProbe {
            hold: hold.id.clone(),
            binding: binding.to_owned(),
            key: key.to_owned(),
            op: op.to_owned(),
            amount: hold.amount.clone(),
            reference,
        };
        (Value::Enum("Unknown".into(), vec![probe]), marks)
    }
}
