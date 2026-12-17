//! Native file observation shared by ingestion and local reader opening.
use client_platform_runtime_core::filesystem as fs;
use client_platform_runtime_core::filesystem::File;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::{io, path::Path, time::UNIX_EPOCH};

pub fn file_fingerprint(path: impl AsRef<Path>) -> io::Result<u64> {
    crate::filesystem::retry_transient(|| fingerprint_once(path.as_ref()))
}

fn fingerprint_once(path: &Path) -> io::Result<u64> {
    #[cfg(windows)]
    let file = open_observed_entry(path)?;
    #[cfg(windows)]
    let metadata = file.metadata()?;
    #[cfg(all(not(windows), not(target_os = "android")))]
    let metadata = fs::metadata(path)?;
    #[cfg(target_os = "android")]
    let metadata = if fs::is_document_path(path) && fs::is_file(path) { fs::Metadata::Native(fs::open(path)?.metadata()?) } else { fs::metadata(path)? };
    let hasher = fingerprint_hasher(&metadata)?;
    #[cfg(windows)]
    let hasher = {
        let mut hasher = hasher;
        hash_windows_revision(&file, &mut hasher)?;
        hasher
    };
    Ok(finish_fingerprint(hasher))
}

/// Observe an already opened file without resolving its provider path again.
pub fn open_file_fingerprint(file: &File) -> io::Result<u64> {
    let metadata = file.metadata()?;
    #[cfg(target_os = "android")]
    let metadata = fs::Metadata::Native(metadata);
    let hasher = fingerprint_hasher(&metadata)?;
    #[cfg(windows)]
    let hasher = {
        let mut hasher = hasher;
        hash_windows_revision(file, &mut hasher)?;
        hasher
    };
    Ok(finish_fingerprint(hasher))
}

fn fingerprint_hasher(metadata: &fs::Metadata) -> io::Result<blake3::Hasher> {
    let modified = metadata.modified()?.duration_since(UNIX_EPOCH).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(&modified.as_nanos().to_le_bytes());
    hasher.update(&metadata.len().to_le_bytes());
    #[cfg(unix)]
    {
        hasher.update(&metadata.ino().to_le_bytes());
        hasher.update(&metadata.dev().to_le_bytes());
        // A copier can replace bytes in place and restore the original mtime.
        // Unix ctime still changes, so the scanner must inspect that file again.
        hasher.update(&metadata.ctime().to_le_bytes());
        hasher.update(&metadata.ctime_nsec().to_le_bytes());
    }
    Ok(hasher)
}

fn finish_fingerprint(hasher: blake3::Hasher) -> u64 {
    let [a, b, c, d, e, f, g, h, ..] = *hasher.finalize().as_bytes();
    u64::from_le_bytes([a, b, c, d, e, f, g, h])
}

#[cfg(windows)]
fn open_observed_entry(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
    // Directory observations require the same handle metadata as regular files.
    fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(path)
}

#[cfg(windows)]
fn hash_windows_revision(file: &File, hasher: &mut blake3::Hasher) -> io::Result<()> {
    use std::mem::{size_of, MaybeUninit};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{FileBasicInfo, GetFileInformationByHandle, GetFileInformationByHandleEx, BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO};

    let mut basic = MaybeUninit::<FILE_BASIC_INFO>::uninit();
    // SAFETY: the live file owns the handle; the writable buffer has the size
    // and alignment required by FileBasicInfo. Success initializes the buffer.
    if unsafe { GetFileInformationByHandleEx(file.as_raw_handle(), FileBasicInfo, basic.as_mut_ptr().cast(), size_of::<FILE_BASIC_INFO>() as u32) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: GetFileInformationByHandleEx succeeded above.
    let basic = unsafe { basic.assume_init() };
    let mut identity = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: the same live handle and a correctly sized, aligned output buffer.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), identity.as_mut_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: GetFileInformationByHandle succeeded above.
    let identity = unsafe { identity.assume_init() };
    // ChangeTime catches in-place edits with a restored LastWriteTime; file
    // identity catches replacement files with copied timestamps. Access time
    // is deliberately excluded so reading a book never invalidates its revision.
    hasher.update(&basic.ChangeTime.to_le_bytes());
    hasher.update(&basic.CreationTime.to_le_bytes());
    hasher.update(&identity.dwVolumeSerialNumber.to_le_bytes());
    hasher.update(&identity.nFileIndexHigh.to_le_bytes());
    hasher.update(&identity.nFileIndexLow.to_le_bytes());
    Ok(())
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;
    use std::fs::{self, File};

    #[test]
    fn detects_in_place_replacement_with_restored_mtime() {
        let file = tempfile::NamedTempFile::new().unwrap();
        fs::write(file.path(), b"first").unwrap();
        let before = fs::metadata(file.path()).unwrap();
        let fingerprint = file_fingerprint(file.path()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(file.path(), b"other").unwrap();
        File::options().write(true).open(file.path()).unwrap().set_modified(before.modified().unwrap()).unwrap();
        let after = fs::metadata(file.path()).unwrap();
        assert_eq!(before.len(), after.len());
        assert_eq!(before.modified().unwrap(), after.modified().unwrap());
        #[cfg(unix)]
        assert_eq!(before.ino(), after.ino());
        assert_ne!(fingerprint, file_fingerprint(file.path()).unwrap());
    }

    #[test]
    fn detects_replacement_with_matching_size_and_mtime() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("book.epub");
        fs::write(&path, b"first").unwrap();
        // Keep the old identity alive while the replacement is created.
        let original = File::open(&path).unwrap();
        let before = original.metadata().unwrap();
        let fingerprint = file_fingerprint(&path).unwrap();
        let replacement = directory.path().join("replacement.epub");
        fs::write(&replacement, b"other").unwrap();
        File::options().write(true).open(&replacement).unwrap().set_modified(before.modified().unwrap()).unwrap();
        // Windows cannot replace the old destination while this handle is
        // open. The replacement already exists with its own distinct identity.
        drop(original);
        fs::rename(&replacement, &path).unwrap();
        let after = fs::metadata(&path).unwrap();
        assert_eq!(before.len(), after.len());
        assert_eq!(before.modified().unwrap(), after.modified().unwrap());
        assert_ne!(fingerprint, file_fingerprint(&path).unwrap());
    }

    #[test]
    fn reading_an_unchanged_file_keeps_its_fingerprint() {
        let file = tempfile::NamedTempFile::new().unwrap();
        fs::write(file.path(), b"book").unwrap();
        let fingerprint = file_fingerprint(file.path()).unwrap();
        assert_eq!(fs::read(file.path()).unwrap(), b"book");
        assert_eq!(fingerprint, file_fingerprint(file.path()).unwrap());
    }
}

/// Stable file or directory identity across native renames, without timestamps.
/// Used to verify that publication moved the observed source.
pub fn file_identity(path: &Path) -> io::Result<[u64; 2]> {
    #[cfg(target_os = "android")]
    if fs::is_document_path(path) {
        // Provider document IDs may contain the pathname. The owned descriptor
        // supplies the underlying identity, which survives a local folder rename.
        let metadata = fs::open(path)?.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::other("move recovery requires a regular file"));
        }
        return Ok([metadata.dev(), metadata.ino()]);
    }
    #[cfg(unix)]
    {
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_file() && !metadata.is_dir() {
            return Err(io::Error::other("publication requires a regular file or folder"));
        }
        Ok([metadata.dev(), metadata.ino()])
    }
    #[cfg(windows)]
    {
        use std::mem::MaybeUninit;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_file() && !metadata.is_dir() {
            return Err(io::Error::other("publication requires a regular file or folder"));
        }
        let file = open_observed_entry(path)?;
        let mut identity = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        // SAFETY: the live handle and correctly sized writable output remain
        // valid for the call; success initializes the complete structure.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), identity.as_mut_ptr()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let identity = unsafe { identity.assume_init() };
        Ok([u64::from(identity.dwVolumeSerialNumber), (u64::from(identity.nFileIndexHigh) << 32) | u64::from(identity.nFileIndexLow)])
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err(io::Error::other("stable file identity is unavailable"))
    }
}
