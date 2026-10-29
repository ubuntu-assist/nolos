//! Interned strings (`docs/04-compiler-architecture.md` §3).

use std::collections::HashMap;

/// An interned string: identifier names and literal source text. Compare symbols, not strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Symbol(u32);

/// Owns the text of every [`Symbol`]. Interning the same text twice yields the same symbol.
#[derive(Debug, Default)]
pub struct Interner {
    ids: HashMap<Box<str>, Symbol>,
    texts: Vec<Box<str>>,
}

impl Interner {
    /// Creates an empty interner.
    pub fn new() -> Self {
        Self::default()
    }

    /// The symbol for `text`, adding it if it is new.
    pub fn intern(&mut self, text: &str) -> Symbol {
        if let Some(&symbol) = self.ids.get(text) {
            return symbol;
        }
        // Source files are limited to u32 offsets, so a module never holds u32::MAX symbols.
        let symbol = Symbol(u32::try_from(self.texts.len()).unwrap_or(u32::MAX));
        self.texts.push(text.into());
        self.ids.insert(text.into(), symbol);
        symbol
    }

    /// The text of `symbol`; empty if it came from another interner.
    pub fn resolve(&self, symbol: Symbol) -> &str {
        self.texts.get(symbol.0 as usize).map_or("", |text| text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interning_is_idempotent_and_reversible() {
        let mut interner = Interner::new();
        let hold = interner.intern("hold");
        let xaf = interner.intern("5000 XAF");
        assert_eq!(interner.intern("hold"), hold);
        assert_ne!(hold, xaf);
        assert_eq!(interner.resolve(hold), "hold");
        assert_eq!(interner.resolve(xaf), "5000 XAF");
        assert_eq!(Interner::new().resolve(hold), "");
    }
}
