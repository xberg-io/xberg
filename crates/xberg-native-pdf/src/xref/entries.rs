//! Object-number-indexed storage for [`super::CrossRefTable`].
//!
//! Real files number their objects densely from 1, so a `Vec` indexed by object number avoids hashing
//! and halves the memory of a million-object table. A hostile file can declare any `u32` number, so
//! the `Vec` only grows while it stays at least half full and below [`MAX_DENSE_OBJECTS`]; any other
//! number goes to a map.

use std::collections::HashMap;

use super::XRefEntry;

/// Largest object number held in the dense `Vec`.
const MAX_DENSE_OBJECTS: usize = 1 << 22;

/// Slots the `Vec` may grow past twice the entry count, so a table starts dense.
const DENSE_GROWTH_SLACK: usize = 4096;

#[derive(Debug, Clone, Default)]
pub(crate) struct XRefEntries {
    dense: Vec<Option<XRefEntry>>,
    dense_len: usize,
    sparse: HashMap<u32, XRefEntry>,
}

impl XRefEntries {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn len(&self) -> usize {
        self.dense_len + self.sparse.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(crate) fn get(&self, object_number: &u32) -> Option<&XRefEntry> {
        match self.dense.get(*object_number as usize) {
            Some(Some(entry)) => Some(entry),
            _ => self.sparse.get(object_number),
        }
    }

    pub(crate) fn contains_key(&self, object_number: &u32) -> bool {
        self.get(object_number).is_some()
    }

    pub(crate) fn insert(&mut self, object_number: u32, entry: XRefEntry) -> Option<XRefEntry> {
        let index = object_number as usize;
        if index >= self.dense.len() {
            let growth_allowed = index < MAX_DENSE_OBJECTS && index <= self.len() * 2 + DENSE_GROWTH_SLACK;
            if !growth_allowed {
                return self.sparse.insert(object_number, entry);
            }
            self.dense.resize(index + 1, None);
        }
        // A number stored sparsely before the `Vec` reached it must not live in both places. ~keep
        let from_sparse = self.sparse.remove(&object_number);
        let from_dense = self.dense[index].replace(entry);
        if from_dense.is_none() {
            self.dense_len += 1;
        }
        from_dense.or(from_sparse)
    }

    #[cfg(test)]
    pub(crate) fn remove(&mut self, object_number: &u32) -> Option<XRefEntry> {
        if let Some(slot) = self.dense.get_mut(*object_number as usize)
            && let Some(entry) = slot.take()
        {
            self.dense_len -= 1;
            return Some(entry);
        }
        self.sparse.remove(object_number)
    }

    /// Object numbers, the dense ones ascending and then the sparse ones in no fixed order.
    pub(crate) fn keys(&self) -> impl Iterator<Item = u32> + '_ {
        self.iter().map(|(number, _)| number)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (u32, &XRefEntry)> + '_ {
        let dense = self
            .dense
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| Some((u32::try_from(index).ok()?, slot.as_ref()?)));
        dense.chain(self.sparse.iter().map(|(number, entry)| (*number, entry)))
    }

    pub(crate) fn values_mut(&mut self) -> impl Iterator<Item = &mut XRefEntry> + '_ {
        self.dense
            .iter_mut()
            .filter_map(Option::as_mut)
            .chain(self.sparse.values_mut())
    }

    pub(crate) fn into_entries(self) -> impl Iterator<Item = (u32, XRefEntry)> {
        let dense = self
            .dense
            .into_iter()
            .enumerate()
            .filter_map(|(index, slot)| Some((u32::try_from(index).ok()?, slot?)));
        dense.chain(self.sparse)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(offset: u64) -> XRefEntry {
        XRefEntry::uncompressed(offset, 0)
    }

    #[test]
    fn a_sequential_table_stays_dense() {
        let mut entries = XRefEntries::new();
        for number in 0..10_000u32 {
            assert!(entries.insert(number, entry(u64::from(number))).is_none());
        }
        assert_eq!(entries.len(), 10_000);
        assert!(entries.sparse.is_empty());
        assert_eq!(entries.get(&9_999), Some(&entry(9_999)));
        assert_eq!(entries.keys().collect::<Vec<_>>(), (0..10_000).collect::<Vec<_>>());
    }

    #[test]
    fn a_huge_object_number_does_not_allocate_a_dense_vec() {
        let mut entries = XRefEntries::new();
        entries.insert(1, entry(1));
        entries.insert(u32::MAX, entry(2));
        entries.insert(MAX_DENSE_OBJECTS as u32, entry(3));
        entries.insert(1 << 20, entry(4));
        assert!(entries.dense.len() <= 2);
        assert_eq!(entries.len(), 4);
        assert_eq!(entries.get(&u32::MAX), Some(&entry(2)));
        assert_eq!(entries.get(&(1 << 20)), Some(&entry(4)));
        assert_eq!(entries.get(&2), None);
    }

    #[test]
    fn a_number_stored_sparsely_is_replaced_once_the_vec_grows_past_it() {
        let mut entries = XRefEntries::new();
        entries.insert(100_000, entry(1));
        assert_eq!(entries.dense.len(), 0);
        for number in 0..60_000u32 {
            entries.insert(number, entry(0));
        }
        assert_eq!(entries.get(&100_000), Some(&entry(1)));
        for number in 60_000..100_001u32 {
            entries.insert(number, entry(0));
        }
        let replaced = entries.insert(100_000, entry(9));
        assert_eq!(replaced, Some(entry(0)));
        assert_eq!(entries.len(), 100_001);
        assert_eq!(entries.keys().filter(|number| *number == 100_000).count(), 1);
        assert_eq!(entries.get(&100_000), Some(&entry(9)));
    }

    #[test]
    fn insert_returns_the_replaced_entry_and_remove_clears_either_store() {
        let mut entries = XRefEntries::new();
        assert!(entries.insert(5, entry(1)).is_none());
        assert_eq!(entries.insert(5, entry(2)), Some(entry(1)));
        assert_eq!(entries.insert(u32::MAX, entry(3)), None);
        assert_eq!(entries.insert(u32::MAX, entry(4)), Some(entry(3)));
        assert_eq!(entries.len(), 2);
        assert_eq!(entries.remove(&5), Some(entry(2)));
        assert_eq!(entries.remove(&5), None);
        assert_eq!(entries.remove(&u32::MAX), Some(entry(4)));
        assert!(entries.is_empty());
    }

    #[test]
    fn iteration_and_mutation_cover_dense_and_sparse_entries() {
        let mut entries = XRefEntries::new();
        entries.insert(1, entry(10));
        entries.insert(u32::MAX, entry(20));
        for value in entries.values_mut() {
            value.offset += 1;
        }
        let mut owned: Vec<(u32, u64)> = entries.into_entries().map(|(number, e)| (number, e.offset)).collect();
        owned.sort_unstable();
        assert_eq!(owned, vec![(1, 11), (u32::MAX, 21)]);
    }
}
