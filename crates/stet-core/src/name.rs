// stet - A PostScript Interpreter
// Copyright (c) 2026 Scott Bowman
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Name interning table.
//!
//! Maps byte sequences to `NameId` values. Names persist forever
//! (not subject to save/restore or GC).

use rustc_hash::FxHashMap as HashMap;

use crate::object::NameId;

/// Interning table: maps byte sequences to unique `NameId` values.
pub struct NameTable {
    names: Vec<Vec<u8>>,
    lookup: HashMap<Vec<u8>, NameId>,
    /// The bytes of every name's text, once.
    text: usize,
}

impl NameTable {
    pub fn new() -> Self {
        Self {
            names: Vec::new(),
            lookup: HashMap::default(),
            text: 0,
        }
    }

    /// Get or create a `NameId` for the given byte sequence.
    pub fn intern(&mut self, name: &[u8]) -> NameId {
        if let Some(&id) = self.lookup.get(name) {
            return id;
        }
        let id = NameId(self.names.len() as u32);
        self.text += name.len();
        self.names.push(name.to_vec());
        self.lookup.insert(name.to_vec(), id);
        id
    }

    /// An estimate of the bytes the table holds. Names are never released,
    /// so a program making them without end is stopped only by a host's
    /// [`Context::max_job_bytes`](crate::context::Context::max_job_bytes).
    pub fn held_bytes(&self) -> usize {
        // Each name is held twice, in the list and as the lookup's key.
        2 * self.text
            + self.names.capacity() * std::mem::size_of::<Vec<u8>>()
            + self.lookup.capacity() * std::mem::size_of::<(Vec<u8>, NameId)>()
    }

    /// Get the byte sequence for a `NameId`.
    pub fn get_bytes(&self, id: NameId) -> &[u8] {
        &self.names[id.0 as usize]
    }

    /// Look up a name without creating it.
    pub fn find(&self, name: &[u8]) -> Option<NameId> {
        self.lookup.get(name).copied()
    }
}

impl Default for NameTable {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_intern_and_lookup() {
        let mut table = NameTable::new();
        let id1 = table.intern(b"add");
        let id2 = table.intern(b"sub");
        let id3 = table.intern(b"add"); // same as id1

        assert_eq!(id1, id3);
        assert_ne!(id1, id2);
        assert_eq!(table.get_bytes(id1), b"add");
        assert_eq!(table.get_bytes(id2), b"sub");
    }

    #[test]
    fn test_find() {
        let mut table = NameTable::new();
        assert_eq!(table.find(b"foo"), None);
        let id = table.intern(b"foo");
        assert_eq!(table.find(b"foo"), Some(id));
    }
}
