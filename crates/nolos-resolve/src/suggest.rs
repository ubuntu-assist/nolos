//! "Did you mean …?" suggestions for unknown names.

/// The candidate closest to `name` by edit distance, if it is close enough: at most one edit
/// for names of up to four characters, else at most a third of the length.
pub(crate) fn closest<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> Option<String> {
    let limit = (name.chars().count() / 3).max(1);
    candidates
        .filter(|c| *c != name)
        .map(|c| (distance(name, c), c))
        .filter(|(d, _)| *d <= limit)
        .min_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)))
        .map(|(_, c)| c.to_owned())
}

/// Levenshtein distance, by characters.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = if ca == cb {
                prev
            } else {
                1 + prev.min(row[j]).min(row[j + 1])
            };
            prev = cur;
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_close_names_only() {
        let names = ["Timeout", "hold", "Committed"];
        assert_eq!(
            closest("Timout", names.into_iter()).as_deref(),
            Some("Timeout")
        );
        assert_eq!(closest("hld", names.into_iter()).as_deref(), Some("hold"));
        assert_eq!(closest("xyz", names.into_iter()), None);
        assert_eq!(distance("kitten", "sitting"), 3);
    }
}
