//! Serialize quota admission with local commits across every open library.
use operation_failure::{Failure, OperationError};
use std::collections::{HashMap, HashSet};

use super::LibraryService;
use crate::ManagementError;
use content_address::{BookId, ContentHash};
use library_model::CloudQuotaBook;
use std::sync::Arc;
use tokio::sync::OwnedMutexGuard;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ContentBudgetKey {
    Bytes(ContentHash),
    Book(BookId),
}

impl ContentBudgetKey {
    fn new(book: BookId, checksum: Option<ContentHash>) -> Self {
        checksum.map(Self::Bytes).unwrap_or(Self::Book(book))
    }
}

impl LibraryService {
    pub async fn admit_cloud_capacity(self: &Arc<Self>, books: Vec<CloudQuotaBook>, additional_bytes: u64) -> Result<OwnedMutexGuard<()>, ManagementError> {
        let permit = self.config.cloud_quota_lock.clone().lock_owned().await;
        let session = self.require_account().await?;
        let identity = (session.server_url().clone(), session.user_id().to_owned());
        let mut inventory = Vec::new();
        for entry in self.list().await? {
            if self.library_asset_storage_enabled(entry.library_id()).await? {
                inventory.extend(self.handle(entry.library_id())?.cloud_quota_books().await?);
            }
        }
        let (mut pending, owned) = cloud_book_budget(inventory);
        for book in books {
            pending.entry(ContentBudgetKey::new(book.book_id, book.byte_checksum)).and_modify(|(_, size)| *size = (*size).max(book.size_bytes)).or_insert((book.book_id, book.size_bytes));
        }
        // Known server books cost no further capacity, including another
        // placement of the same book in a different library.
        let required = pending
            .into_iter()
            .filter(|(hash, _)| !owned.contains(hash))
            .try_fold(additional_bytes, |total, (_, (_, bytes))| total.checked_add(bytes))
            .ok_or_else(|| ManagementError::from(OperationError::classified(Failure::CloudStorageFull, "the books exceed the cloud storage quota")))?;
        let snapshot = self
            .config
            .account
            .request(|session| {
                let matches = session.server_url() == &identity.0 && session.user_id() == identity.1;
                Box::pin(async move {
                    if !matches {
                        return Err(account_client::AuthError::SignInRequired("the account changed while checking cloud storage"));
                    }
                    account_client::account_snapshot(&session).await
                })
            })
            .await?;
        if required > snapshot.storage.available_bytes() {
            return Err(ManagementError::from(OperationError::classified(Failure::CloudStorageFull, "not enough cloud storage for these books; free space or use a local-only library")));
        }
        Ok(permit)
    }
}

pub(super) fn pending_cloud_bytes(books: impl IntoIterator<Item = CloudQuotaBook>) -> Option<u64> {
    let (mut pending, owned) = cloud_book_budget(books);
    pending.retain(|hash, _| !owned.contains(hash));
    pending.into_values().collect::<HashMap<_, _>>().values().try_fold(0_u64, |bytes, book| bytes.checked_add(*book))
}

fn cloud_book_budget(books: impl IntoIterator<Item = CloudQuotaBook>) -> (HashMap<ContentBudgetKey, (BookId, u64)>, HashSet<ContentBudgetKey>) {
    let mut pending = HashMap::new();
    let mut owned = HashSet::new();
    for book in books {
        let key = ContentBudgetKey::new(book.book_id, book.byte_checksum);
        if book.server_has_book {
            owned.insert(key);
        }
        pending.entry(key).and_modify(|(_, size): &mut (BookId, u64)| *size = (*size).max(book.size_bytes)).or_insert((book.book_id, book.size_bytes));
    }
    (pending, owned)
}
