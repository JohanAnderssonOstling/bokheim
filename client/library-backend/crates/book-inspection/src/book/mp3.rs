//! MP3 track metadata shared by archive imports and native folder inspection.

use super::{AudiobookMetadata, cue, decode_sidecar, nfo, recording_book};
use book_content::MetadataCredit;
use crate::MetadataResult;
use audiobook_archive::ArchivedTrack;
#[cfg(not(target_arch = "wasm32"))]
use audiobook_archive::SourceFile;
use audiobook_folder::Mp3Facts;
use book_model::{AudiobookChapter, AudiobookTrack, BookDetails, BookRecord, ChapterOrigin};
use metadata_contract::audible::{LookupRequest, RecordingEvidence};
#[cfg(not(target_arch = "wasm32"))]
use std::collections::HashMap;
#[cfg(target_arch = "wasm32")]
use std::io::Cursor;
use std::io::{Read, Seek};
use std::path::Path;

pub(super) fn inspect_archive<R: Read + Seek>(source_name: &Path, reader: R) -> MetadataResult<(BookRecord, AudiobookMetadata)> {
    inspect(source_name, reader, |archive, index, _| {
        #[cfg(not(target_arch = "wasm32"))]
        let facts = {
            let mut audio = tempfile::tempfile()?;
            std::io::copy(&mut archive.by_index(index)?, &mut audio)?;
            audio.rewind()?;
            audiobook_folder::inspect_mp3(audio, false)?
        };
        #[cfg(target_arch = "wasm32")]
        let facts = {
            let mut bytes = Vec::new();
            archive.by_index(index)?.read_to_end(&mut bytes)?;
            audiobook_folder::inspect_mp3(Cursor::new(bytes), false)?
        };
        Ok(facts)
    })
}

/// Read native tracks directly. The archive supplies only the canonical
/// playback order, byte offsets and sidecars, preserving transfer identity.
#[cfg(not(target_arch = "wasm32"))]
pub fn inspect_folder_reader<R: Read + Seek, M: Read + Seek + Send + Sync + 'static>(
    source_name: &Path, reader: R, tracks: &[SourceFile], mut open: impl FnMut(&Path) -> std::io::Result<M>,
) -> MetadataResult<super::InspectedBook> {
    let paths = tracks.iter().map(|track| (track.name.as_str(), track.path.as_path())).collect::<HashMap<_, _>>();
    let (mut metadata, audiobook) = inspect(source_name, reader, |_, _, track| {
        let path = paths.get(track.name.as_str()).ok_or("archived MP3 is missing from the native folder")?;
        Ok(audiobook_folder::inspect_mp3_reader(open(path)?, track.length, false)?)
    })?;
    crate::normalize_with_filename(&mut metadata, &source_name.to_string_lossy())?;
    Ok(super::InspectedBook { metadata, audiobook: Some(audiobook), toc: Vec::new(), pdf: None })
}

fn inspect<R: Read + Seek>(source_name: &Path, mut reader: R, mut inspect_track: impl FnMut(&mut zip::ZipArchive<R>, usize, &ArchivedTrack) -> MetadataResult<Mp3Facts>) -> MetadataResult<(BookRecord, AudiobookMetadata)> {
    let tracks = audiobook_archive::archived_tracks(&mut reader)?;
    let mut archive = zip::ZipArchive::new(reader)?;
    let facts = tracks.iter().enumerate().map(|(index, track)| inspect_track(&mut archive, index, track)).collect::<MetadataResult<Vec<_>>>()?;
    let mut sidecars = Vec::new();
    for index in tracks.len()..archive.len() {
        let entry = archive.by_index(index)?;
        let name = entry.name().to_ascii_lowercase();
        let maximum = if name.ends_with(".nfo") {
            audiobook_archive::MAX_NFO_BYTES
        } else if name.ends_with(".cue") {
            audiobook_archive::MAX_CUE_BYTES
        } else {
            continue;
        };
        let mut bytes = Vec::new();
        entry.take(maximum + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > maximum {
            return Err("audiobook sidecar exceeds byte limit".into());
        }
        sidecars.push((name, bytes));
    }
    assemble(source_name, &tracks, facts, sidecars)
}

/// Inspect original files using the content manifest's inexpensive layout.
#[cfg(not(target_arch = "wasm32"))]
pub fn inspect_folder_content<M: Read + Seek + Send + Sync + 'static>(
    source_name: &Path, folder: &Path, members: &[ArchivedTrack], tracks: &[SourceFile], mut open: impl FnMut(&Path) -> std::io::Result<M>,
) -> MetadataResult<super::InspectedBook> {
    let paths = tracks.iter().map(|track| (track.name.as_str(), track.path.as_path())).collect::<HashMap<_, _>>();
    let facts = members
        .iter()
        .map(|track| {
            let path = paths.get(track.name.as_str()).ok_or("MP3 is missing from the native folder")?;
            Ok(audiobook_folder::inspect_mp3_reader(open(path)?, track.length, false)?)
        })
        .collect::<MetadataResult<Vec<_>>>()?;
    let mut sidecars = Vec::new();
    for sidecar in audiobook_folder::metadata_sidecars(folder)? {
        let maximum = if sidecar.name.to_ascii_lowercase().ends_with(".nfo") { audiobook_archive::MAX_NFO_BYTES } else { audiobook_archive::MAX_CUE_BYTES };
        let mut bytes = Vec::new();
        open(&sidecar.path)?.take(maximum + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > maximum {
            return Err("audiobook sidecar exceeds byte limit".into());
        }
        sidecars.push((sidecar.name.to_ascii_lowercase(), bytes));
    }
    let (mut metadata, audiobook) = assemble(source_name, members, facts, sidecars)?;
    crate::normalize_with_filename(&mut metadata, &source_name.to_string_lossy())?;
    Ok(super::InspectedBook { metadata, audiobook: Some(audiobook), toc: Vec::new(), pdf: None })
}

fn assemble(source_name: &Path, tracks: &[ArchivedTrack], facts: Vec<Mp3Facts>, sidecars: Vec<(String, Vec<u8>)>) -> MetadataResult<(BookRecord, AudiobookMetadata)> {
    let mut chapters = Vec::with_capacity(tracks.len());
    let mut track_index = Vec::with_capacity(tracks.len());
    let mut embedded = Vec::with_capacity(tracks.len());
    let mut total = 0u64;
    for (index, (track, facts)) in tracks.iter().zip(facts).enumerate() {
        let duration = facts.duration_ms;
        let stem = Path::new(&track.name).file_stem().and_then(|value| value.to_str()).unwrap_or(&track.name);
        let title = facts.track_title.as_deref().filter(|title| !title.trim().is_empty()).map(str::to_owned).unwrap_or_else(|| book_model::audiobook_chapter_display_title(stem, index + 1));
        let end = total.checked_add(duration).ok_or("audiobook duration overflow")?;
        chapters.push(AudiobookChapter { title, start_ms: total, end_ms: end });
        track_index.push(AudiobookTrack { name: track.name.clone(), start_ms: total, end_ms: end, offset: track.offset, length: track.length });
        embedded.push(facts);
        total = end;
    }
    let default_title = source_name.file_stem().and_then(|value| value.to_str()).unwrap_or("Untitled").to_owned();
    let mut metadata = BookRecord { metadata: BookDetails { title: default_title, ..Default::default() }, description: String::new() };
    let mut recording = RecordingEvidence::default();
    let mut chapter_origin = ChapterOrigin::TrackFiles;
    if let Some(album) = embedded.iter().find_map(|facts| facts.album.as_deref()) {
        metadata.title = album.to_owned();
    }
    // Tags, then an NFO, then a CUE sheet state the credits; they are
    // interpreted once all sources have been read.
    let mut credits = embedded.iter().find_map(|facts| facts.album_artist.as_deref()).or_else(|| embedded.iter().find_map(|facts| facts.artist.as_deref())).map(|author| MetadataCredit::author(author.to_owned())).into_iter().collect::<Vec<_>>();
    if let Some(description) = embedded.iter().find_map(|facts| facts.description.as_deref()) {
        metadata.description = description.to_owned();
    }
    if let Some(narrator) = embedded.iter().find_map(|facts| facts.narrator.as_deref()) {
        recording.narrators.push(narrator.to_owned());
    }
    if let Some(publisher) = embedded.iter().find_map(|facts| facts.publisher.as_deref()) {
        recording.publishers.push(publisher.to_owned());
    }
    if let Some(asin) = embedded.iter().find_map(|facts| facts.asin.as_deref()).filter(|value| value.len() == 10 && value.bytes().all(|byte| byte.is_ascii_alphanumeric())) {
        recording.asins.push(asin.to_ascii_uppercase());
    }
    if let Some(isbn) = embedded.iter().find_map(|facts| facts.isbn.as_deref()).and_then(book_model::from_metadata_value) {
        recording.isbns.push(isbn);
    }
    if let Some(date) = embedded.iter().find_map(|facts| facts.release_date.as_deref()) {
        if date.len() == 4 && date.bytes().all(|byte| byte.is_ascii_digit()) {
            recording.recording_release_year = date.parse::<i32>().ok().filter(|year| (1000..=2100).contains(year));
        } else {
            recording.recording_release_date = Some(date.to_owned());
        }
    }
    metadata.book = recording_book(&recording)?;
    for (name, bytes) in sidecars {
        if name.ends_with(".nfo") {
            if bytes.len() as u64 > audiobook_archive::MAX_NFO_BYTES {
                return Err("audiobook NFO is too large".into());
            }
            nfo::apply(&decode_sidecar(&bytes), &mut metadata, &mut credits, &mut recording)?;
        } else if name.ends_with(".cue") {
            if bytes.len() as u64 > audiobook_archive::MAX_CUE_BYTES {
                return Err("audiobook CUE is too large".into());
            }
            let text = decode_sidecar(&bytes);
            cue::apply_credits(&text, &mut credits, &mut recording);
            match cue::chapters(&text, &track_index) {
                Ok(entries) => {
                    chapters = entries;
                    chapter_origin = ChapterOrigin::CueSheet;
                }
                Err(error) => log::warn!("ignoring invalid audiobook CUE: {error}"),
            }
        }
    }
    metadata.contributors = crate::contributors_from_credits(credits);
    metadata.subtitle = recording.subtitle.clone();
    let audiobook = AudiobookMetadata {
        lookup: LookupRequest { title: metadata.title.clone(), authors: metadata.authors().map(|author| author.name().to_owned()).collect(), duration_ms: total, chapters, recording },
        tracks: track_index,
        chapter_origin,
    };
    Ok((metadata, audiobook))
}
