//! [`LookupMap`]: a hash map the rules can look things up in but never walk.
//!
//! A `HashMap` visits its entries in an order that changes from run to run (its hasher is seeded
//! randomly), so a rule that walked one could decide differently on two machines given the same
//! commands. This is the one module that may name it (see `clippy.toml`); maps the rules walk are
//! `BTreeMap`s keyed by something stable, such as a `SimId`.
#![allow(clippy::disallowed_types)]

use std::borrow::Borrow;
use std::collections::HashMap;
use std::hash::Hash;

/// A map for lookups only: no iteration, so no order to depend on.
#[derive(Debug, Clone)]
pub struct LookupMap<K, V>(HashMap<K, V>);

impl<K, V> Default for LookupMap<K, V> {
    fn default() -> Self {
        LookupMap(HashMap::new())
    }
}

impl<K: Eq + Hash, V> LookupMap<K, V> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(capacity: usize) -> Self {
        LookupMap(HashMap::with_capacity(capacity))
    }

    /// Sets `key`'s value, returning the one it replaced.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        self.0.insert(key, value)
    }

    pub fn get<Q: Eq + Hash + ?Sized>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
    {
        self.0.get(key)
    }

    pub fn get_mut<Q: Eq + Hash + ?Sized>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: Borrow<Q>,
    {
        self.0.get_mut(key)
    }

    /// `key`'s value, set from `make` first if it has none.
    pub fn get_or_insert_with(&mut self, key: K, make: impl FnOnce() -> V) -> &mut V {
        self.0.entry(key).or_insert_with(make)
    }

    pub fn remove<Q: Eq + Hash + ?Sized>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
    {
        self.0.remove(key)
    }

    pub fn contains_key<Q: Eq + Hash + ?Sized>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
    {
        self.0.contains_key(key)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

impl<K: Eq + Hash, V> FromIterator<(K, V)> for LookupMap<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(entries: I) -> Self {
        LookupMap(entries.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_find_their_latest_values() {
        let mut map: LookupMap<String, u32> = [("a".to_owned(), 1), ("b".to_owned(), 2), ("a".to_owned(), 3)].into_iter().collect();
        assert_eq!((map.get("a"), map.get("b"), map.get("c")), (Some(&3), Some(&2), None));
        assert_eq!(map.len(), 2);
        assert_eq!(map.insert("b".into(), 4), Some(2), "replaced");
        *map.get_mut("b").unwrap() += 1;
        assert_eq!(map.get("b"), Some(&5));
        assert_eq!(*map.get_or_insert_with("c".into(), || 7), 7, "made when missing");
        assert_eq!(*map.get_or_insert_with("c".into(), || 9), 7, "kept when present");
        assert_eq!(map.remove("a"), Some(3));
        assert!(!map.contains_key("a") && map.contains_key("c"));
        assert_eq!(map.len(), 2);
        map.clear();
        assert!(map.is_empty() && map.get("b").is_none());
    }
}
