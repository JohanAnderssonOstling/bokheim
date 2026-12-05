//! Applying a pull page: preparation is pure; all database decisions share one transaction.

use super::*;
use crate::query_methods::query_rows;
use library_replica::storage;
use std::collections::{BTreeMap, HashMap};
use sync_common::{StateAddress, StateKey};

impl Database {
    /// Acknowledges sent mutations and applies a page atomically. Wire decoding,
    /// batch planning and input-only serialization run before reserving the writer.
    /// Invalid payloads are skipped without replacing existing values. The page's
    /// cursor is checkpointed separately after the owning flow finishes its files.
    /// Returns whether accepted changes require a contents refresh.
    pub fn sync_commit_pull_response(&self, ids: &[ReplicaSeq], page: &PullStateResponse) -> Result<bool, DatabaseError> {
        if page.mutations.is_empty() && ids.is_empty() {
            return Ok(false);
        }
        let mut changes = Vec::with_capacity(page.mutations.len());
        for change in &page.mutations {
            match sync_common::state_encoding::decode_known::<LibraryStateEntry>(&change.state) {
                Ok(Some(state)) => changes.push(state),
                Ok(None) => log::debug!("Skipping unknown synchronized state kind {}", change.state.value.address.kind),
                Err(error) => log::warn!("Skipping invalid synchronized state kind {} at revision {}: {}", change.state.value.address.kind, change.revision.get(), error),
            }
        }
        let acknowledgements = if ids.is_empty() { None } else { Some(serde_json::to_string(ids)?) };
        self.write(|tx| {
            tx.pragma_update(None, "defer_foreign_keys", "ON")?;
            let mut confirmed = HashMap::new();
            if let Some(payload) = acknowledgements {
                // An acknowledgement confirms a publication even if its field
                // is on a later pull page. Capture only still-matching queue
                // generations: old acknowledgements cannot confirm new edits.
                let cells = query_rows(|callback| tx.pull_acknowledged_addresses(&(&payload), callback), |r| Ok(StateAddress { kind: r.get(0)?, entity_key: r.get(1)?, entity_subkey: r.get(2)? }))?;
                for cell in cells {
                    if let Some(version) = read_version(tx, &cell.kind, &cell.entity_key, &cell.entity_subkey)? {
                        confirmed.insert(cell, version);
                    }
                }
                tx.outbox_delete_for_ids(&payload)?;
            }
            if page.mutations.is_empty() {
                return Ok(false);
            }
            let mut contents_changed = false;
            {
                // The server delivers a book's lifecycle before any of its
                // fields, so the page's lifecycles are the only book creations.
                let lifecycles = changes.iter().filter_map(|state| match &state.value {
                    LibraryStateEntry::BookLifecycle { book_id, .. } => Some((state, book_id)),
                    _ => None,
                });
                // A still-existing row may have missed a complete purge/readd.
                // Remember its lifecycle before merging this page.
                let mut existing = BTreeMap::new();
                for (_, hash) in lifecycles.clone() {
                    if tx.pull_book_exists(&hash, |r| r.get::<_, bool>(0))? {
                        existing.insert(hash.to_owned(), read_version(tx, "book_lifecycle", &StateKey::Book(*hash), "")?);
                    }
                }
                for (state, _) in lifecycles.clone() {
                    contents_changed |= registers::merge(tx, state, true)?;
                }
                // Apply final lifecycle winners before admitting dependent fields.
                tx.project()?;
                {
                    for (_, hash) in lifecycles {
                        let Some((bytes, _)) = registers::canonical_body(tx, "book_lifecycle", &StateKey::Book(*hash), "")? else { continue };
                        let winner: LibraryStateEntry = storage::decode(&bytes)?;
                        if matches!(winner, LibraryStateEntry::BookLifecycle { value: library_replica::BookLifecycleState::Purged, .. }) {
                            continue;
                        }
                        if tx.pull_ensure_book(&hash, &(crate::browse::text::search_title(None, None)))? != 0 {
                            tx.mark_book(*hash);
                            contents_changed = true;
                        }
                    }
                }
                for state in changes.iter().filter(|state| !matches!(state.value, LibraryStateEntry::BookLifecycle { .. })) {
                    if registers::merge(tx, state, true)? && !matches!(state.value, LibraryStateEntry::ReadingPosition { .. } | LibraryStateEntry::ChapterReadStatus { .. }) {
                        contents_changed = true;
                    }
                }
                tx.project()?;
                {
                    for state in changes {
                        let version = state.version;
                        let address = state.value.address();
                        confirmed
                            .entry(address)
                            .and_modify(|old| {
                                if version > *old {
                                    *old = version.clone();
                                }
                            })
                            .or_insert(version);
                    }
                    for (hash, previous) in existing {
                        if read_version(tx, "book_lifecycle", &StateKey::Book(hash), "")? == previous || !tx.pull_book_exists(&(&hash), |r| r.get::<_, bool>(0))? {
                            continue;
                        }
                        for cell in registers::book_fields(tx, &hash)? {
                            let current = read_version(tx, &cell.kind, &cell.entity_key, &cell.entity_subkey)?;
                            if confirmed.get(&cell).is_some_and(|seen| Some(seen) >= current.as_ref()) {
                                continue;
                            }
                            registers::recover(tx, &cell)?;
                        }
                    }
                };
            }
            Ok(contents_changed)
        })
    }
}
