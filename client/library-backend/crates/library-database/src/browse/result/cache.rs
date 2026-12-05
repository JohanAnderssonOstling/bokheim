//! Retention policy for prepared browse results.
//! Revision keys enforce freshness; entry count and memory alone bound retention.
use super::BrowseResult;
use super::key::ResultKey;
use std::collections::{VecDeque, hash_map::RandomState};
use std::hash::BuildHasher;
use std::sync::Arc;

pub(super) const MAX_RESULTS: usize = 8;
pub(super) const MAX_CACHED_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct BrowseResults {
    revisions: RandomState,
    pub(super) entries: VecDeque<Entry>,
    #[cfg(test)]
    pub(super) preparations: usize,
}

pub(super) struct Entry {
    key: ResultKey,
    pub(super) result: Arc<BrowseResult>,
}

impl BrowseResults {
    pub(super) fn revision(&self, key: &ResultKey) -> String {
        format!("{:016x}", self.revisions.hash_one(key))
    }

    pub(super) fn get(&mut self, key: &ResultKey) -> Option<Arc<BrowseResult>> {
        let index = self.entries.iter().position(|entry| entry.key == *key)?;
        let entry = self.entries.remove(index)?;
        let result = Arc::clone(&entry.result);
        self.entries.push_back(entry);
        Some(result)
    }

    pub(super) fn get_revision(&mut self, revision: &str, visibility: i64) -> Option<Arc<BrowseResult>> {
        let key = self.entries.iter().find(|entry| entry.result.revision == revision && entry.key.library.visibility == visibility)?.key.clone();
        self.get(&key)
    }

    pub(super) fn insert(&mut self, key: ResultKey, result: Arc<BrowseResult>) {
        #[cfg(test)]
        {
            self.preparations += 1;
        }
        self.entries.push_back(Entry { key, result });
        self.trim();
    }

    pub(super) fn trim(&mut self) {
        // Retain one oversized snapshot so its later match pages remain usable.
        while self.entries.len() > 1 && (self.entries.len() > MAX_RESULTS || self.entries.iter().map(|entry| entry.result.estimated_bytes()).sum::<usize>() > MAX_CACHED_BYTES) {
            self.entries.pop_front();
        }
    }
}
