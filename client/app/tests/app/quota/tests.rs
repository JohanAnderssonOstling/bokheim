use super::*;
use crate::Failure;
use operation_failure::Classified;
use crate::app::data::{AppDataLocation, BackendContext};
use crate::host::BackendLaunch;
use account_contract::{AccountIdentity, AccountSnapshotResponse, AuthResponse, PasswordCredentials, StorageUsage};
use library_backend::LibraryClient;
use library_model::{LibraryId, ROOT_DIR_ID};
use std::fs;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub(in crate::app) struct QuotaServer {
    usage: Arc<Mutex<StorageUsage>>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for QuotaServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(in crate::app) async fn quota_backend(context: BackendContext) -> (Arc<AppBackend>, QuotaServer) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url: account_client::Url = format!("http://{}/", listener.local_addr().unwrap()).parse().unwrap();
    let usage = Arc::new(Mutex::new(StorageUsage { used_bytes: 0, reserved_bytes: 0, quota_bytes: u64::MAX }));
    let remote = usage.clone();
    let task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let usage = remote.clone();
            tokio::spawn(async move {
                let mut header = Vec::new();
                while !header.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    if stream.read_exact(&mut byte).await.is_err() {
                        return;
                    }
                    header.push(byte[0]);
                    if header.len() > 65536 {
                        return;
                    }
                }
                let request = String::from_utf8(header).unwrap();
                let length = request.lines().find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length: ").and_then(|value| value.parse::<usize>().ok())).unwrap_or(0);
                let mut body = vec![0; length];
                if stream.read_exact(&mut body).await.is_err() {
                    return;
                }
                let (status, body) = if request.starts_with("POST /api/auth/login ") {
                    let login: PasswordCredentials = sync_common::http::decode(&body, 8 * 1024 * 1024).unwrap();
                    let user = login.email.split('@').next().unwrap().to_owned();
                    let response = AuthResponse { token: login.password, expires_at: i64::MAX - 1, refresh_token: "r".repeat(43), refresh_expires_at: i64::MAX, user: AccountIdentity { user_id: user, email: login.email } };
                    ("200 OK", sync_common::http::encode(&response).unwrap())
                } else if request.starts_with("GET /api/account/snapshot ") {
                    let storage = *usage.lock().unwrap();
                    ("200 OK", sync_common::http::encode(&AccountSnapshotResponse { libraries: Vec::new(), deleted_library_ids: Vec::new(), storage, library_storage: Vec::new() }).unwrap())
                } else {
                    ("503 Service Unavailable", Vec::new())
                };
                let header = format!("HTTP/1.1 {status}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", sync_common::http::MEDIA_TYPE, body.len());
                if stream.write_all(header.as_bytes()).await.is_ok() {
                    let _ = stream.write_all(&body).await;
                }
            });
        }
    });
    let backend = AppBackend::account_test_backend(context, url.clone()).await;
    (backend, QuotaServer { usage, task })
}

#[tokio::test]
async fn quota_admission_counts_pending_books_across_libraries_and_serializes_enabling_cloud() {
    let root = tempfile::tempdir().unwrap();
    let context = BackendLaunch::initialize(AppDataLocation::native_path(root.path())).unwrap().into_context().unwrap();
    let (backend, server) = quota_backend(context).await;
    backend.account_service.login("owner@example.com", &"a".repeat(43)).await.unwrap();
    let first = backend.library_service.create_with_asset_storage("First".into(), false).await.unwrap();
    let second = backend.library_service.create_with_asset_storage("Second".into(), false).await.unwrap();
    let first = LibraryClient::new(backend.library_service.handle(first.library_id()).unwrap(), Arc::new(()));
    let second = LibraryClient::new(backend.library_service.handle(second.library_id()).unwrap(), Arc::new(()));
    let a = include_bytes!("../../../../library-backend/tests/fixtures/cloud-cover.epub");
    let b = include_bytes!("../../../../library-backend/crates/book-inspection/tests/fixtures/malformed-language.epub");
    server.usage.lock().unwrap().quota_bytes = a.len().max(b.len()) as u64;
    let first_source = tempfile::NamedTempFile::new().unwrap();
    let second_source = tempfile::NamedTempFile::new().unwrap();
    fs::write(first_source.path(), a).unwrap();
    fs::write(second_source.path(), b).unwrap();
    let (a_result, b_result) = tokio::join!(first.import_stored_book(ROOT_DIR_ID, "First.epub".into(), first_source.path().to_owned()), second.import_stored_book(ROOT_DIR_ID, "Second.epub".into(), second_source.path().to_owned()));
    // Local imports remain available independently of cloud capacity.
    a_result.unwrap();
    b_result.unwrap();
    let (a_result, b_result) = tokio::join!(backend.library_service.set_library_asset_storage(*first.id(), true), backend.library_service.set_library_asset_storage(*second.id(), true));
    assert_ne!(a_result.is_ok(), b_result.is_ok(), "only one library fits; concurrent libraries must share the quota");
    let rejected = a_result.as_ref().err().or(b_result.as_ref().err()).unwrap();
    assert_eq!(rejected.failure(), Some(Failure::CloudStorageFull));
    // Enabling cloud storage reopens the library; count through current clients.
    let book_count = |id: LibraryId| {
        let backend = backend.clone();
        async move { LibraryClient::new(backend.library_service.handle(&id).unwrap(), Arc::new(())).book_count().await.unwrap() }
    };
    assert_eq!(book_count(*first.id()).await + book_count(*second.id()).await, 2);
    assert_eq!(backend.library_service.library_asset_storage_enabled(first.id()).await.unwrap(), a_result.is_ok());
    assert_eq!(backend.library_service.library_asset_storage_enabled(second.id()).await.unwrap(), b_result.is_ok());

    // A second placement of identical bytes consumes no additional quota.
    let destination = backend.library_service.create_with_asset_storage("Same book".into(), false).await.unwrap();
    let destination = LibraryClient::new(backend.library_service.handle(destination.library_id()).unwrap(), Arc::new(()));
    let bytes = if a_result.is_ok() { a.as_slice() } else { b.as_slice() };
    let import_source = tempfile::NamedTempFile::new().unwrap();
    fs::write(import_source.path(), bytes).unwrap();
    destination.import_stored_book(ROOT_DIR_ID, "Same book.epub".into(), import_source.path().to_owned()).await.unwrap();
    backend.library_service.set_library_asset_storage(*destination.id(), true).await.unwrap();
    assert_eq!(book_count(*destination.id()).await, 1);
    assert_eq!(backend.library_service.storage_usage().await.unwrap().1.unwrap(), bytes.len() as u64);
    // Admission is reconstructed from durable book rows after sessions close.
    for entry in backend.library_service.list().await.unwrap() {
        backend.library_service.retire(entry.library_id());
    }
    backend.library_service.open_registered().await.unwrap();
    assert_eq!(backend.library_service.storage_usage().await.unwrap().1.unwrap(), bytes.len() as u64);
    let quota_bytes = server.usage.lock().unwrap().quota_bytes;
    let error = backend.library_service.admit_cloud_capacity(Vec::new(), quota_bytes).await.err().unwrap();
    assert_eq!(error.failure(), Some(Failure::CloudStorageFull));
}

#[tokio::test]
async fn enabling_cloud_checks_used_and_reserved_quota_without_changing_a_rejected_local_library() {
    let root = tempfile::tempdir().unwrap();
    let context = BackendLaunch::initialize(AppDataLocation::native_path(root.path())).unwrap().into_context().unwrap();
    let (backend, server) = quota_backend(context).await;
    backend.account_service.login("owner@example.com", &"a".repeat(43)).await.unwrap();
    let entry = backend.library_service.create_with_asset_storage("Local".into(), false).await.unwrap();
    let id = *entry.library_id();
    let library = LibraryClient::new(backend.library_service.handle(&id).unwrap(), Arc::new(()));
    let bytes = include_bytes!("../../../../library-backend/tests/fixtures/cloud-cover.epub");
    let import_source = tempfile::NamedTempFile::new().unwrap();
    fs::write(import_source.path(), bytes).unwrap();
    library.import_stored_book(ROOT_DIR_ID, "Book.epub".into(), import_source.path().to_owned()).await.unwrap();
    for (used_bytes, reserved_bytes) in [(1, 0), (0, 1)] {
        *server.usage.lock().unwrap() = StorageUsage { used_bytes, reserved_bytes, quota_bytes: bytes.len() as u64 };
        let error = backend.library_service.set_library_asset_storage(id, true).await.unwrap_err();
        assert_eq!(error.failure(), Some(Failure::CloudStorageFull));
        assert!(backend.registry.device_only(&id).unwrap());
        assert!(!backend.library_service.library_asset_storage_enabled(&id).await.unwrap());
        assert_eq!(library.book_count().await.unwrap(), 1);
    }
    *server.usage.lock().unwrap() = StorageUsage { used_bytes: 0, reserved_bytes: 0, quota_bytes: bytes.len() as u64 };
    backend.library_service.set_library_asset_storage(id, true).await.unwrap();
    assert!(backend.library_service.library_asset_storage_enabled(&id).await.unwrap());
}
