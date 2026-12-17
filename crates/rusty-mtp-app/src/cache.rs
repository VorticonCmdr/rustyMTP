use std::collections::HashMap;

use crate::fs_source::FileEntry;

/// In-memory cache of recently listed MTP device directories keyed by `(storage_id, parent_handle)`.
#[derive(Debug, Default)]
pub struct DirCache {
    entries: HashMap<(u32, Option<u32>), Vec<FileEntry>>,
}

impl DirCache {
    pub fn get(&self, storage_id: u32, parent: Option<u32>) -> Option<&[FileEntry]> {
        self.entries.get(&(storage_id, parent)).map(Vec::as_slice)
    }

    pub fn insert(&mut self, storage_id: u32, parent: Option<u32>, items: Vec<FileEntry>) {
        self.entries.insert((storage_id, parent), items);
    }

    pub fn invalidate(&mut self, storage_id: u32, parent: Option<u32>) {
        self.entries.remove(&(storage_id, parent));
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs_source::FileKind;

    fn sample_entry(name: &str) -> FileEntry {
        let (kind, kind_label) = FileKind::from_name(name, false);
        FileEntry {
            id: format!("mtp:{name}"),
            handle: Some(1),
            name: name.to_owned(),
            is_folder: false,
            is_hidden: false,
            size: 42,
            modified: None,
            modified_display: "—".into(),
            kind,
            kind_label,
        }
    }

    #[test]
    fn cache_insert_get_invalidate_and_clear() {
        let mut cache = DirCache::default();
        assert!(cache.get(1, None).is_none());

        cache.insert(1, None, vec![sample_entry("a.jpg")]);
        cache.insert(1, Some(10), vec![sample_entry("b.jpg")]);
        assert_eq!(cache.get(1, None).unwrap().len(), 1);
        assert_eq!(cache.get(1, Some(10)).unwrap()[0].name, "b.jpg");

        cache.invalidate(1, None);
        assert!(cache.get(1, None).is_none());
        assert!(cache.get(1, Some(10)).is_some());

        cache.clear();
        assert!(cache.get(1, Some(10)).is_none());
    }
}
