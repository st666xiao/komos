use std::path::{Path, PathBuf};

const EXTENSIONS: &[&str] = &["png", "jpeg", "jpg", "tbn", "webp", "gif"];
const SERIES_STEMS: &[&str] = &["cover", "default", "folder", "poster", "series"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artwork {
    pub path: PathBuf,
    pub file_size: i64,
    pub media_type: String,
    pub width: Option<i64>,
    pub height: Option<i64>,
}

pub struct LocalArtworkProvider;

impl LocalArtworkProvider {
    pub fn is_series_candidate(path: &Path) -> bool {
        artwork_stem(path).is_some_and(|stem| SERIES_STEMS.contains(&stem.as_str()))
    }

    pub fn is_book_candidate(path: &Path, book_name: &str) -> bool {
        let Some(stem) = artwork_stem(path) else {
            return false;
        };
        let book_name = book_name.to_lowercase();
        stem == book_name
            || stem
                .strip_prefix(&book_name)
                .and_then(|suffix| suffix.strip_prefix('-'))
                .is_some_and(|index| !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()))
    }

    /// Upstream selects the first sidecar returned by Files.list. Sort the
    /// eligible candidates so the same contents always produce the same cover.
    pub fn series_cover(candidates: &[Artwork]) -> Option<&Artwork> {
        candidates
            .iter()
            .filter(|entry| {
                entry.media_type.starts_with("image/") && Self::is_series_candidate(&entry.path)
            })
            .min_by(|left, right| left.path.cmp(&right.path))
    }

    pub fn book_cover<'a>(candidates: &'a [Artwork], book_name: &str) -> Option<&'a Artwork> {
        candidates
            .iter()
            .filter(|entry| {
                entry.media_type.starts_with("image/")
                    && Self::is_book_candidate(&entry.path, book_name)
            })
            .min_by(|left, right| left.path.cmp(&right.path))
    }
}

fn artwork_stem(path: &Path) -> Option<String> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    let stem = path.file_stem()?.to_str()?;
    if !EXTENSIONS.contains(&extension.as_str()) || stem.starts_with('.') {
        return None;
    }
    Some(stem.to_lowercase())
}
