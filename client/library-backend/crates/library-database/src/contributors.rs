//! Contributor identity lookups and writes, shared by import and projection.
use crate::query_methods::query_last;
pub(crate) use crate::shared_sql::SharedSql;
use crate::transactions::WriteTransaction;
pub(crate) use crate::{DatabaseError, sync::SyncApplySql};
use book_model::{AgentId, Contributor};
use metadata_contract::matching::author_match_keys;
use std::collections::{BTreeSet, HashMap};

pub(crate) type Identity = (i64, AgentId);
pub(crate) type StoredCredit = (i64, Contributor);

pub(crate) fn resolve_identity(tx: &WriteTransaction<'_>, id: AgentId, name: &str, match_names: bool) -> Result<Identity, DatabaseError> {
    let mut existing: Option<(i64, String)> = query_last(|read| tx.author_identity_by_stable_id(&id.to_string(), read), |row| Ok((row.get(0)?, row.get(1)?)))?;
    // Stable IDs take precedence even when another identity has the same name.
    let keys = if existing.is_none() { author_match_keys(name) } else { BTreeSet::new() };
    if existing.is_none() && match_names {
        for key in &keys {
            tx.contributors_identity_by_name_key(key, |row| {
                let local = row.get(0)?;
                // Keep the first identity in insertion order across all keys.
                if existing.as_ref().is_none_or(|(found, _)| local < *found) {
                    existing = Some((local, row.get(1)?));
                }
                Ok(())
            })?;
        }
    }
    match existing {
        Some((local, stable)) => Ok((local, AgentId::parse_str(&stable).map_err(|e| DatabaseError::from(format!("stored author identity is not readable: {e}")))?)),
        None => {
            tx.shared_authors_insert_author_identity(&id.to_string(), name)?;
            let local = tx.last_insert_rowid();
            for key in &keys {
                tx.contributors_insert_name_key(key, local)?;
            }
            Ok((local, id))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Database;
    use book_model::AUTHOR_MARC_RELATOR_CODE;

    #[test]
    fn indexed_names_reuse_the_first_identity_and_keep_credited_names() {
        let db = Database::open(":memory:").unwrap();
        db.initialize_library().unwrap();
        db.write(|tx| {
            let first = Contributor::new("García, José", AUTHOR_MARC_RELATOR_CODE).unwrap();
            let second = Contributor::new("Jose Garcia", AUTHOR_MARC_RELATOR_CODE).unwrap();
            let identities = tx.resolve_credits(&[first.clone(), second.clone()], false)?;
            let variant = Contributor::new("Dr Jose Garcia", AUTHOR_MARC_RELATOR_CODE).unwrap();
            let matched = tx.resolve_credits(&[variant], true)?;
            assert_eq!(matched[0].0, identities[0].0);
            assert_eq!(matched[0].1.agent_id(), first.agent_id());
            assert_eq!(matched[0].1.name(), "Dr Jose Garcia");
            // An exact stable ID wins over an earlier matching name.
            let exact = tx.resolve_credits(&[second], true)?;
            assert_eq!(exact[0].0, identities[1].0);
            let stored_name: String = tx.query_row("SELECT name FROM author_identity WHERE id=?1", [identities[0].0], |row| row.get(0))?;
            assert_eq!(stored_name, "García, José");
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn indexed_names_include_new_identities_but_exclude_confirmed_ones_and_empty_keys() {
        let db = Database::open(":memory:").unwrap();
        db.initialize_library().unwrap();
        db.write(|tx| {
            let names = ["John Smith", "Smith, John", "...", "---"];
            let credits = names.map(|name| Contributor::new(name, AUTHOR_MARC_RELATOR_CODE).unwrap());
            let stored = tx.resolve_credits(&credits, true)?;
            assert_eq!(stored[0].0, stored[1].0);
            assert_ne!(stored[2].0, stored[3].0);
            tx.execute("UPDATE author_identity SET is_provisional=0 WHERE id=?1", [stored[0].0])?;
            let credit = Contributor::new("Dr John Smith", AUTHOR_MARC_RELATOR_CODE).unwrap();
            let distinct = tx.resolve_credits(&[credit], true)?;
            assert_ne!(distinct[0].0, stored[0].0);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn name_keys_rollback_with_identity_creation() {
        let db = Database::open(":memory:").unwrap();
        db.initialize_library().unwrap();
        let tx = WriteTransaction::new(&db.connection).unwrap();
        let credit = Contributor::new("Rollback Author", AUTHOR_MARC_RELATOR_CODE).unwrap();
        tx.resolve_credits(&[credit], true).unwrap();
        drop(tx);
        let count: i64 = db.connection.query_row("SELECT count(*) FROM author_name_key", [], |row| row.get(0)).unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn normalized_lookup_uses_the_key_index_without_scanning_identities() {
        let db = Database::open(":memory:").unwrap();
        db.initialize_library().unwrap();
        db.write(|tx| {
            for index in 0..256 {
                let credit = Contributor::new(&format!("Unrelated Author {index}"), AUTHOR_MARC_RELATOR_CODE).unwrap();
                tx.resolve_credits(&[credit], false)?;
            }
            let credit = Contributor::new("García, José", AUTHOR_MARC_RELATOR_CODE).unwrap();
            let stored = tx.resolve_credits(&[credit], false)?;
            let mut found = false;
            for key in author_match_keys("Jose Garcia") {
                tx.contributors_identity_by_name_key(&key, |row| {
                    assert_eq!(row.get::<_, i64>(0)?, stored[0].0);
                    assert_eq!(crate::query_methods::active_query_fullscan_steps(tx), 0);
                    found = true;
                    Ok(())
                })?;
            }
            assert!(found);
            Ok(())
        })
        .unwrap();
    }
}

/// Reuse exact identities while admitting and projecting one transaction.
/// Cache only the resolved stable ID: a name match must not turn the supplied
/// provisional ID into an exact match on a later lookup with another rule.
pub(crate) type ContributorCache = HashMap<AgentId, Identity>;

impl WriteTransaction<'_> {
    pub(crate) fn resolve_credits(&self, credits: &[Contributor], match_names: bool) -> Result<Vec<StoredCredit>, DatabaseError> {
        let mut identities = self.contributors.borrow_mut();
        let mut stored = Vec::with_capacity(credits.len());
        for credit in credits {
            let identity = match identities.get(&credit.agent_id()) {
                Some(identity) => *identity,
                None => resolve_identity(self, credit.agent_id(), credit.name(), match_names)?,
            };
            identities.insert(identity.1, identity);
            let credit = Contributor::with_id(identity.1, credit.name(), credit.role_code()).map_err(|e| DatabaseError::from(format!("contributor credit is not writable: {e}")))?;
            stored.push((identity.0, credit));
        }
        Ok(stored)
    }
}

include_sqlite_sql::include_sql!("src/sql/contributors.sql");
#[cfg(test)]
use crate::sql_fixtures::FixturesSql;
