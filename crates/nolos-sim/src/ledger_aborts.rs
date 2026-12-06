//! A1′ (ADR-0064): the first failure report of each key, kept on its write-ahead record.

use super::Ledger;

impl Ledger {
    /// A1′ (ADR-0064): a failure reported under `key` at `at`. Records the first report's time
    /// once; returns the hold, the first report's time, and whether this call recorded it. `None`
    /// when no write-ahead bound the key.
    pub fn abort_reported(
        &mut self,
        binding: &str,
        key: &str,
        at: i128,
    ) -> Option<(String, i128, bool)> {
        let k = self.keys.get_mut(&(binding.to_owned(), key.to_owned()))?;
        Some(match k.first_abort_at {
            Some(first) => (k.hold.clone(), first, false),
            None => {
                k.first_abort_at = Some(at);
                (k.hold.clone(), at, true)
            }
        })
    }

    /// When a failure was first reported under `key`, if one was (ADR-0064).
    pub fn first_abort_at(&self, binding: &str, key: &str) -> Option<i128> {
        self.keys
            .get(&(binding.to_owned(), key.to_owned()))
            .and_then(|k| k.first_abort_at)
    }
}
