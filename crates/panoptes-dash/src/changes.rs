//! Lets several processes change one state file: what a save must add to the file, entry by
//! entry, and what it takes over from there.
//!
//! An open dashboard and a command each hold a copy of the same file. A store therefore keeps
//! [`Changes`] for each of its maps. Its save reads the file again under a lock, keeps every entry
//! that was changed there but not here, and only then writes. An entry changed on both sides
//! becomes what the last save says.

use panoptes_dash_core::state_file::StateFileError;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// A store whose file other processes may change too.
pub trait SharedStore: Sized + Send + 'static {
    /// Saves the changes made here, and takes over those made in the file meanwhile.
    ///
    /// # Errors
    /// The file could not be locked or saved; what was in it is then kept.
    fn save(&mut self) -> Result<(), StateFileError>;

    /// The store as it is in the file at `path`, or `None` if there is no file, or none that can
    /// be used.
    fn reload(path: PathBuf) -> Option<Self>;
}

/// What [`SharedStore::reload`] returns for `loaded`. A file that cannot be used is only logged.
pub fn reloaded<S>(loaded: Result<Option<S>, StateFileError>) -> Option<S> {
    loaded.unwrap_or_else(|err| {
        tracing::warn!("reload: {err}");
        None
    })
}

/// The entries of a map that were changed since it was last read or saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changes<K, V> {
    /// The map when [`Self::note`] last compared it.
    known: BTreeMap<K, V>,
    /// Entries set or removed here but not saved yet, with the revision of the last change.
    unsaved: BTreeMap<K, u64>,
}

impl<K: Ord + Clone, V: PartialEq + Clone> Changes<K, V> {
    /// No changes since `map` was read.
    pub fn since(map: &BTreeMap<K, V>) -> Self {
        Self {
            known: map.clone(),
            unsaved: BTreeMap::new(),
        }
    }

    /// Notes what has changed in `map` since the last call as changes of `revision`. Returns
    /// whether there are any.
    pub fn note(&mut self, map: &BTreeMap<K, V>, revision: u64) -> bool {
        let keys = self.known.keys().chain(map.keys());
        let changed: Vec<K> = keys
            .filter(|key| self.known.get(key) != map.get(key))
            .cloned()
            .collect();
        for key in &changed {
            self.unsaved.insert(key.clone(), revision);
        }
        if !changed.is_empty() {
            self.known.clone_from(map);
        }
        !changed.is_empty()
    }

    /// Whether there are unsaved changes after the revision `settled`.
    pub fn any_after(&self, settled: u64) -> bool {
        self.unsaved.values().any(|at| *at > settled)
    }

    /// Whether `key` has an unsaved change after the revision `settled`.
    pub fn is_changed_after(&self, key: &K, settled: u64) -> bool {
        self.unsaved.get(key).is_some_and(|at| *at > settled)
    }

    /// `map` with every entry as in `saved`, except those changed here after the revision
    /// `settled`, which `saved` contains already.
    pub fn merge(
        &self,
        map: &BTreeMap<K, V>,
        saved: &BTreeMap<K, V>,
        settled: u64,
    ) -> BTreeMap<K, V> {
        let ours = |key: &K| self.is_changed_after(key, settled);
        let kept = map.iter().filter(|(key, _)| ours(key));
        let taken = saved.iter().filter(|(key, _)| !ours(key));
        kept.chain(taken)
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect()
    }

    /// Takes `map` as the result of a merge: only changes after the revision `settled` are still
    /// unsaved.
    pub fn settle(&mut self, map: &BTreeMap<K, V>, settled: u64) {
        self.known.clone_from(map);
        self.unsaved.retain(|_, at| *at > settled);
    }
}

/// The values of `merged` as a list: in the order of `first`, then that of `second`.
pub fn in_order<V: Clone>(
    mut merged: BTreeMap<String, V>,
    first: &[V],
    second: &[V],
    key: impl Fn(&V) -> String,
) -> Vec<V> {
    first
        .iter()
        .chain(second)
        .filter_map(|value| merged.remove(&key(value)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    type Map = BTreeMap<u8, u8>;

    #[test]
    fn a_change_made_during_a_save_outlives_its_result() {
        let mut map = Map::from([(1, 0), (2, 0), (3, 0)]);
        let mut changes = Changes::since(&map);
        map.insert(1, 1);
        map.remove(&2);
        assert!(changes.note(&map, 1));
        assert!(!changes.note(&map, 2));
        // Another process has changed 3 and added 4; that save has revision 1.
        let result = Map::from([(1, 1), (3, 9), (4, 9)]);
        // Meanwhile 1 went back to what it was.
        map.insert(1, 0);
        assert!(changes.note(&map, 2));

        map = changes.merge(&map, &result, 1);
        changes.settle(&map, 1);
        assert_eq!(map, Map::from([(1, 0), (3, 9), (4, 9)]));
        // The next save still writes it.
        assert_eq!(
            changes.merge(&map, &result, 0),
            Map::from([(1, 0), (3, 9), (4, 9)])
        );
    }

    #[test]
    fn a_list_keeps_its_order_and_gets_new_entries_last() {
        let names = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (ours, saved) = (names(&["c", "a", "gone"]), names(&["a", "b", "c"]));
        let merged = names(&["a", "b", "c"]).into_iter().map(|s| (s.clone(), s));
        let list = in_order(merged.collect(), &ours, &saved, String::clone);
        assert_eq!(list, ["c", "a", "b"]);
    }

    proptest! {
        #[test]
        fn each_entry_comes_from_whoever_changed_it_last(
            base in proptest::collection::btree_map(0u8..6, 0u8..3, 0..6),
            ours in proptest::collection::btree_map(0u8..6, 0u8..3, 0..6),
            theirs in proptest::collection::btree_map(0u8..6, 0u8..3, 0..6),
        ) {
            let mut changes = Changes::since(&base);
            changes.note(&ours, 1);
            let merged = changes.merge(&ours, &theirs, 0);
            for key in 0..6 {
                let changed_here = ours.get(&key) != base.get(&key);
                let expected = if changed_here { &ours } else { &theirs };
                prop_assert_eq!(merged.get(&key), expected.get(&key));
            }
        }
    }
}
