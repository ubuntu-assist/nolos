//! A fixed-size set of small integers, the usual dataflow state.

use crate::dataflow::Lattice;

const WORD: usize = u64::BITS as usize;

/// A set over the domain `0..len`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BitSet {
    words: Vec<u64>,
    len: usize,
}

impl BitSet {
    /// The empty set over `0..len`.
    pub fn new(len: usize) -> Self {
        Self {
            words: vec![0; len.div_ceil(WORD)],
            len,
        }
    }

    /// The size of the domain.
    pub fn domain(&self) -> usize {
        self.len
    }

    /// Adds `i`; returns whether it was missing. An `i` outside the domain is ignored.
    pub fn insert(&mut self, i: usize) -> bool {
        if i >= self.len {
            return false;
        }
        let (word, bit) = (i / WORD, 1u64 << (i % WORD));
        let missing = self.words[word] & bit == 0;
        self.words[word] |= bit;
        missing
    }

    /// Removes `i`; returns whether it was there.
    pub fn remove(&mut self, i: usize) -> bool {
        if i >= self.len {
            return false;
        }
        let (word, bit) = (i / WORD, 1u64 << (i % WORD));
        let present = self.words[word] & bit != 0;
        self.words[word] &= !bit;
        present
    }

    /// Whether `i` is in the set.
    pub fn contains(&self, i: usize) -> bool {
        i < self.len && self.words[i / WORD] & (1u64 << (i % WORD)) != 0
    }

    /// Adds every element of `other`; returns whether the set grew.
    pub fn union(&mut self, other: &BitSet) -> bool {
        let mut grew = false;
        for (a, b) in self.words.iter_mut().zip(&other.words) {
            let joined = *a | *b;
            grew |= joined != *a;
            *a = joined;
        }
        grew
    }

    /// Whether every element is also in `other`.
    pub fn is_subset(&self, other: &BitSet) -> bool {
        self.words
            .iter()
            .zip(&other.words)
            .all(|(a, b)| a & !b == 0)
    }

    /// The elements, in increasing order.
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        (0..self.len).filter(|&i| self.contains(i))
    }

    /// How many elements it has.
    pub fn count(&self) -> usize {
        self.words.iter().map(|w| w.count_ones() as usize).sum()
    }
}

/// Join is union, so this is a "may" analysis: a bit means "on some path".
impl Lattice for BitSet {
    fn join(&mut self, other: &Self) -> bool {
        self.union(other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_remove_and_union_across_words() {
        let mut a = BitSet::new(130);
        assert!(a.insert(0) && a.insert(64) && a.insert(129));
        assert!(!a.insert(64), "already there");
        assert!(!a.insert(130), "outside the domain");
        assert_eq!(a.iter().collect::<Vec<_>>(), [0, 64, 129]);
        assert_eq!(a.count(), 3);

        let mut b = BitSet::new(130);
        b.insert(1);
        assert!(b.union(&a), "grew");
        assert!(!b.union(&a), "a second union adds nothing");
        assert!(a.is_subset(&b) && !b.is_subset(&a));
        assert!(b.remove(1) && !b.remove(1));
        assert_eq!(a, b);
    }

    #[test]
    fn the_empty_domain_is_fine() {
        let mut a = BitSet::new(0);
        assert!(!a.insert(0) && !a.contains(0));
        assert_eq!(a.iter().count(), 0);
    }
}
