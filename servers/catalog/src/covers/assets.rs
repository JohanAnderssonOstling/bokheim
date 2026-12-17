//! One adjusted JPEG per catalog cover.
use std::{
    fs,
    io::{Cursor, ErrorKind},
    path::{Path, PathBuf},
};

pub(crate) struct CoverAssets<'a> {
    directory: &'a Path,
    key: &'a str,
}

impl<'a> CoverAssets<'a> {
    pub fn new(directory: &'a Path, key: &'a str) -> Self {
        Self { directory, key }
    }

    fn path(&self) -> PathBuf {
        self.directory.join("covers").join(format!("{}.jpg", self.key))
    }

    pub fn exists(&self) -> bool {
        self.path().is_file()
    }

    pub fn store(&self, bytes: Vec<u8>) -> Result<(), String> {
        fs::write(self.path(), bytes).map_err(|error| error.to_string())
    }

    pub fn store_image(&self, bytes: &[u8]) -> Result<(), String> {
        let format = image::guess_format(bytes).map_err(|error| error.to_string())?;
        let decoded = thumbnail::decode_cover_image(bytes, format).map_err(|error| error.to_string())?;
        self.store(thumbnail::thumbnail_from_image(&decoded).map_err(|error| error.to_string())?)
    }

    pub fn extract_book(&self, bytes: &[u8]) -> Result<bool, String> {
        let cover = thumbnail::generate_thumbnail_with_pdf_renderer("epub", Cursor::new(bytes.to_vec()), thumbnail::render_pdf_cover).map_err(|error| error.to_string())?;
        let Some(cover) = cover else { return Ok(false) };
        self.store(cover)?;
        Ok(true)
    }

    pub fn copy_missing_from(&self, source: &Self) -> Result<(), String> {
        if source.exists() && !self.exists() {
            fs::copy(source.path(), self.path()).map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    pub fn publish(&self, destination: &Path) -> Result<(), String> {
        CoverAssets::new(destination, self.key).copy_missing_from(self)
    }

    pub fn remove(&self) -> Result<(), String> {
        match fs::remove_file(self.path()) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.to_string()),
        }
    }
}
