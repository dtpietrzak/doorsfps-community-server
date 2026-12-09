//! Insertion-ordered string → f64 map mirroring a JS `Record<string, number>`
//! whose keys are never array indices (pole keys contain a comma), so JS
//! iteration order is insertion order. Iteration order feeds bot RNG draws and
//! tie-breaks, so a `HashMap` would break TS parity.

use std::collections::HashMap;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OrderedF64Map {
    entries: Vec<(String, f64)>,
    index: HashMap<String, usize>,
}

impl OrderedF64Map {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, key: &str) -> Option<f64> {
        self.index.get(key).map(|&i| self.entries[i].1)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.index.contains_key(key)
    }

    /// JS `obj[key] = value`: overwrite in place, else append.
    pub fn set(&mut self, key: &str, value: f64) {
        if let Some(&i) = self.index.get(key) {
            self.entries[i].1 = value;
        } else {
            self.index.insert(key.to_owned(), self.entries.len());
            self.entries.push((key.to_owned(), value));
        }
    }

    /// JS `delete obj[key]`.
    pub fn remove(&mut self, key: &str) -> Option<f64> {
        let i = self.index.remove(key)?;
        let (_, v) = self.entries.remove(i);
        for (j, (k, _)) in self.entries.iter().enumerate().skip(i) {
            self.index.insert(k.clone(), j);
        }
        Some(v)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.index.clear();
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, f64)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), *v))
    }
}
