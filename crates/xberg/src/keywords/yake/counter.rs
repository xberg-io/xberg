use std::hash::Hash;

use ahash::AHashMap;

pub(crate) struct Counter<K> {
    counts: AHashMap<K, usize>,
    total: usize,
}

impl<K> Default for Counter<K> {
    fn default() -> Self {
        Self {
            counts: AHashMap::new(),
            total: 0,
        }
    }
}

impl<K: Eq + Hash> Counter<K> {
    #[inline]
    pub(crate) fn inc(&mut self, key: K) {
        *self.counts.entry(key).or_insert(0) += 1;
        self.total += 1;
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.total == 0
    }

    /// The number of unique keys.
    pub(crate) fn distinct(&self) -> usize {
        self.counts.len()
    }

    pub(crate) fn get(&self, key: &K) -> usize {
        self.counts.get(key).copied().unwrap_or(0)
    }

    #[inline]
    pub(crate) fn total(&self) -> usize {
        self.total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_hold_one_entry_for_each_key_however_often_it_is_counted() {
        let mut counter = Counter::default();
        for _ in 0..1000 {
            counter.inc("of");
        }
        counter.inc("the");

        assert_eq!(counter.counts.len(), 2);
        assert_eq!(
            (counter.get(&"of"), counter.get(&"the"), counter.get(&"a")),
            (1000, 1, 0)
        );
        assert_eq!((counter.distinct(), counter.total()), (2, 1001));
    }
}
