// stet - A PostScript Interpreter
// Copyright (c) 2026 Scott Bowman
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! PostScript dictionary storage.
//!
//! Dictionaries are backed by `HashMap` and identified by `EntityId`.
//! An entity table provides indirection for save/restore COW semantics.

use rustc_hash::FxHashMap as HashMap;

use crate::entity_table::EntityTable;
use crate::object::{EntityId, NameId, ObjFlags, PsObject};

/// Key type for PostScript dictionary entries.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum DictKey {
    Name(NameId),
    Int(i64),
    Real(u64), // f64 bits for hashable comparison
    Bool(bool),
    String(Vec<u8>), // String keys are copied (per PLRM)
    Operator(u16),   // Operator opcode
    /// Identity key for composite objects (array, packedarray, dict).
    /// Uses (entity_id, start, len) for arrays, (entity_id, 0, 0) for dicts.
    Identity(u32, u32, u32),
}

/// A single dictionary with its metadata.
pub struct DictEntry {
    pub max_length: usize,
    pub entries: HashMap<DictKey, PsObject>,
    pub access: u8,
    pub name: Vec<u8>,
    /// The bytes of its string keys' text.
    key_text: usize,
}

impl DictEntry {
    /// An estimate of the bytes the dictionary holds: its table, with the
    /// room it has grown to, and its string keys' text, but not what its
    /// values refer to. Its name is short and left out.
    fn weight(&self) -> usize {
        std::mem::size_of::<Self>() + Self::table(&self.entries) + self.key_text
    }

    fn table(entries: &HashMap<DictKey, PsObject>) -> usize {
        entries.capacity() * std::mem::size_of::<(DictKey, PsObject)>()
    }
}

/// The text a key holds outside its table.
fn key_text(key: &DictKey) -> usize {
    match key {
        DictKey::String(text) => text.len(),
        _ => 0,
    }
}

/// Storage for all PostScript dictionaries.
///
/// The entity table maps EntityId → index into `dicts`. For Phase 2 this is
/// a 1:1 mapping (entity N → dicts\[N\]), but the indirection enables
/// save_level tracking and future COW.
pub struct DictStore {
    dicts: Vec<DictEntry>,
    /// The sum of [`DictEntry::weight`] over `dicts`.
    held: usize,
    pub entities: EntityTable,
}

impl DictStore {
    pub fn new() -> Self {
        Self {
            dicts: Vec::new(),
            held: 0,
            entities: EntityTable::new(),
        }
    }

    /// An estimate of the bytes of every dictionary in the store. A host
    /// bounds it with [`Context::max_job_bytes`](crate::context::Context::max_job_bytes).
    #[inline]
    pub fn held_bytes(&self) -> usize {
        self.held
    }

    /// Count the dictionary just pushed.
    fn count_last(&mut self) {
        self.held += self.dicts.last().map_or(0, DictEntry::weight);
    }

    /// Number of dict slots handed out so far; the store's high-water mark.
    pub fn dict_slots(&self) -> usize {
        self.dicts.len()
    }

    /// Release every dict slot and entity from the given marks onward.
    ///
    /// Used by `restore` to reclaim the objects a save level created. See
    /// [`crate::entity_table::EntityTable::truncate`] for the safety argument
    /// and the `EntityId`-reuse caveat.
    pub fn truncate_to(&mut self, dicts_len: usize, entity_len: usize) {
        let released = self.dicts.get(dicts_len..).unwrap_or_default();
        let bytes = released.iter().map(DictEntry::weight).sum::<usize>();
        // Not below what `entry_mut` may have left uncounted.
        self.held = self.held.saturating_sub(bytes);
        self.dicts.truncate(dicts_len);
        self.entities.truncate(entity_len);
    }

    pub fn allocate(&mut self, max_length: usize, name: &[u8]) -> EntityId {
        let index = self.dicts.len() as u32;
        self.dicts.push(DictEntry {
            max_length,
            entries: HashMap::with_capacity_and_hasher(max_length.min(64), Default::default()),
            access: ObjFlags::ACCESS_UNLIMITED,
            name: name.to_vec(),
            key_text: 0,
        });
        self.count_last();
        // Entity offset = index into dicts vec
        self.entities.allocate(index, 0, 0, false, 0)
    }

    /// Allocate with a specific save level and global flag.
    pub fn allocate_with(
        &mut self,
        max_length: usize,
        name: &[u8],
        save_level: u16,
        global: bool,
        created_after_save: u32,
    ) -> EntityId {
        let index = self.dicts.len() as u32;
        self.dicts.push(DictEntry {
            max_length,
            entries: HashMap::with_capacity_and_hasher(max_length.min(64), Default::default()),
            access: ObjFlags::ACCESS_UNLIMITED,
            name: name.to_vec(),
            key_text: 0,
        });
        self.count_last();
        self.entities
            .allocate(index, 0, save_level, global, created_after_save)
    }

    /// Resolve entity to dict index.
    fn dict_index(&self, entity: EntityId) -> usize {
        self.entities.get(entity).offset as usize
    }

    /// Iterate every allocated dictionary in this store as
    /// `(EntityId, &DictEntry)`.
    ///
    /// Used by the VM audit (see [`crate::vm_audit`]) to sweep global VM for
    /// PLRM 3.7.2 violations. Iterating entities rather than following
    /// references from a root set is deliberate: it catches dictionaries that
    /// nothing reachable points at, and it does not depend on writes having
    /// gone through [`DictStore::put`].
    pub fn iter_entities(&self) -> impl Iterator<Item = (EntityId, &DictEntry)> {
        (0..self.entities.len()).map(|i| {
            let id = if self.entities.get_by_index(i).is_global() {
                EntityId::global(i as u32)
            } else {
                EntityId::local(i as u32)
            };
            (id, &self.dicts[self.dict_index(id)])
        })
    }

    /// Look up a key in a dictionary.
    #[inline]
    pub fn get(&self, entity: EntityId, key: &DictKey) -> Option<PsObject> {
        self.dicts[self.dict_index(entity)]
            .entries
            .get(key)
            .copied()
    }

    /// Insert or update a key-value pair.
    pub fn put(&mut self, entity: EntityId, key: DictKey, value: PsObject) {
        let idx = self.dict_index(entity);
        let dict = &mut self.dicts[idx];
        let (before, text) = (dict.weight(), key_text(&key));
        if dict.entries.insert(key, value).is_none() {
            dict.key_text += text;
        }
        self.held = (self.held + dict.weight()).saturating_sub(before);
    }

    /// Check if a key exists.
    pub fn known(&self, entity: EntityId, key: &DictKey) -> bool {
        self.dicts[self.dict_index(entity)]
            .entries
            .contains_key(key)
    }

    /// Get the dict's name.
    pub fn get_name(&self, entity: EntityId) -> &[u8] {
        &self.dicts[self.dict_index(entity)].name
    }

    /// Set the dict's name.
    pub fn set_name(&mut self, entity: EntityId, name: &[u8]) {
        let idx = self.dict_index(entity);
        self.dicts[idx].name.clear();
        self.dicts[idx].name.extend_from_slice(name);
    }

    /// Current number of entries.
    pub fn length(&self, entity: EntityId) -> usize {
        self.dicts[self.dict_index(entity)].entries.len()
    }

    /// Maximum capacity.
    pub fn max_length(&self, entity: EntityId) -> usize {
        self.dicts[self.dict_index(entity)].max_length
    }

    /// Remove a key.
    pub fn remove(&mut self, entity: EntityId, key: &DictKey) {
        let idx = self.dict_index(entity);
        let dict = &mut self.dicts[idx];
        let before = dict.weight();
        if dict.entries.remove(key).is_some() {
            // Not below zero: `entry_mut` may have added the key uncounted.
            dict.key_text = dict.key_text.saturating_sub(key_text(key));
        }
        self.held = (self.held + dict.weight()).saturating_sub(before);
    }

    /// Borrow the dict entry.
    pub fn entry(&self, entity: EntityId) -> &DictEntry {
        &self.dicts[self.dict_index(entity)]
    }

    /// Mutably borrow the dict entry. What is added to its `entries` here,
    /// rather than with [`Self::put`], is not in [`Self::held_bytes`].
    pub fn entry_mut(&mut self, entity: EntityId) -> &mut DictEntry {
        let idx = self.dict_index(entity);
        &mut self.dicts[idx]
    }

    /// Iterate over keys of a dictionary.
    pub fn keys(&self, entity: EntityId) -> impl Iterator<Item = &DictKey> {
        self.dicts[self.dict_index(entity)].entries.keys()
    }

    /// Get the access level of a dictionary.
    pub fn access(&self, entity: EntityId) -> u8 {
        self.dicts[self.dict_index(entity)].access
    }

    /// Require read access on a dict. Returns InvalidAccess if access < READ_ONLY.
    #[inline]
    pub fn require_read(&self, entity: EntityId) -> Result<(), crate::error::PsError> {
        if self.access(entity) >= ObjFlags::ACCESS_READ_ONLY {
            Ok(())
        } else {
            Err(crate::error::PsError::InvalidAccess)
        }
    }

    /// Require write access on a dict. Returns InvalidAccess if access < UNLIMITED.
    #[inline]
    pub fn require_write(&self, entity: EntityId) -> Result<(), crate::error::PsError> {
        if self.access(entity) >= ObjFlags::ACCESS_UNLIMITED {
            Ok(())
        } else {
            Err(crate::error::PsError::InvalidAccess)
        }
    }

    /// Set the access level of a dictionary.
    pub fn set_access(&mut self, entity: EntityId, access: u8) {
        let idx = self.dict_index(entity);
        self.dicts[idx].access = access;
    }

    /// Copy a dictionary's contents to a new dict (for COW). Returns the new EntityId.
    /// The original entity is updated to point at the copy; the returned entity
    /// points at the original data (the backup).
    pub fn cow_copy(&mut self, entity: EntityId) -> EntityId {
        let idx = self.dict_index(entity);
        let meta = self.entities.get(entity);
        let save_level = meta.save_level;
        let is_global = meta.is_global();
        let created_after_save = meta.created_after_save;

        // Clone the dict
        let orig = &self.dicts[idx];
        let copy = DictEntry {
            max_length: orig.max_length,
            entries: orig.entries.clone(),
            access: orig.access,
            name: orig.name.clone(),
            key_text: orig.key_text,
        };

        let new_index = self.dicts.len() as u32;
        self.dicts.push(copy);
        self.count_last();

        // Backup points to original index
        let backup_id = self.entities.allocate(
            idx as u32, // original dict index
            0,
            save_level,
            is_global,
            created_after_save,
        );

        self.entities.get_mut(backup_id).set_cow_backup();

        // Original entity now points to new copy
        self.entities.get_mut(entity).offset = new_index;

        backup_id
    }

    /// Swap indices between two entities (used by restore).
    pub fn swap_offsets(&mut self, a: EntityId, b: EntityId) {
        let off_a = self.entities.get(a).offset;
        let off_b = self.entities.get(b).offset;
        self.entities.get_mut(a).offset = off_b;
        self.entities.get_mut(b).offset = off_a;
    }
}

impl Default for DictStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dict_basic() {
        let mut store = DictStore::new();
        let d = store.allocate(10, b"testdict");
        let key = DictKey::Name(NameId(0));
        assert!(!store.known(d, &key));

        store.put(d, key.clone(), PsObject::int(42));
        assert!(store.known(d, &key));
        assert_eq!(store.get(d, &key).unwrap().as_i32(), Some(42));
        assert_eq!(store.length(d), 1);
        assert_eq!(store.max_length(d), 10);

        store.remove(d, &key);
        assert!(!store.known(d, &key));
    }

    /// A key added past the count takes nothing from it when it goes.
    #[test]
    fn test_removing_an_uncounted_key() {
        let mut store = DictStore::new();
        let d = store.allocate(10, b"testdict");
        let key = |text: &[u8]| DictKey::String(text.to_vec());
        let empty = store.held_bytes();

        let added = store.entry_mut(d);
        added.entries.insert(key(b"uncounted"), PsObject::int(1));
        store.remove(d, &key(b"uncounted"));
        assert_eq!(store.held_bytes(), empty);

        store.put(d, key(b"counted"), PsObject::int(2));
        assert_eq!(store.held_bytes(), empty + 7);
        store.remove(d, &key(b"counted"));
        assert_eq!(store.held_bytes(), empty);
    }

    /// The count stays what the dictionaries weigh, however often keys come
    /// and go in a table nearly full.
    #[test]
    fn test_keys_coming_and_going_do_not_add_up() {
        let mut store = DictStore::new();
        let d = store.allocate(64, b"testdict");
        for i in 0..100_000 {
            store.put(d, DictKey::Int(i), PsObject::int(1));
            store.remove(d, &DictKey::Int(i - 100));
            assert_eq!(store.held_bytes(), store.entry(d).weight());
        }
    }

    #[test]
    fn test_multiple_dicts() {
        let mut store = DictStore::new();
        let d1 = store.allocate(10, b"dict1");
        let d2 = store.allocate(10, b"dict2");
        let key = DictKey::Int(1);

        store.put(d1, key.clone(), PsObject::int(100));
        store.put(d2, key.clone(), PsObject::int(200));

        assert_eq!(store.get(d1, &key).unwrap().as_i32(), Some(100));
        assert_eq!(store.get(d2, &key).unwrap().as_i32(), Some(200));
    }

    #[test]
    fn test_cow_copy() {
        let mut store = DictStore::new();
        let d = store.allocate(10, b"test");
        let key = DictKey::Name(NameId(0));
        store.put(d, key.clone(), PsObject::int(42));

        let backup = store.cow_copy(d);

        // Modify original — should not affect backup
        store.put(d, key.clone(), PsObject::int(99));
        assert_eq!(store.get(d, &key).unwrap().as_i32(), Some(99));
        assert_eq!(store.get(backup, &key).unwrap().as_i32(), Some(42));
    }

    #[test]
    fn test_swap_offsets() {
        let mut store = DictStore::new();
        let d1 = store.allocate(10, b"a");
        let d2 = store.allocate(10, b"b");
        let key = DictKey::Int(0);
        store.put(d1, key.clone(), PsObject::int(1));
        store.put(d2, key.clone(), PsObject::int(2));

        store.swap_offsets(d1, d2);
        assert_eq!(store.get(d1, &key).unwrap().as_i32(), Some(2));
        assert_eq!(store.get(d2, &key).unwrap().as_i32(), Some(1));
    }
}
