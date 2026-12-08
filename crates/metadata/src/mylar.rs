use crate::applier::SeriesPatch;
use serde::Deserialize;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

const MAX_SERIES_JSON_BYTES: u64 = 1024 * 1024;

pub struct MylarPatch(SeriesPatch);

impl MylarPatch {
    pub(crate) fn fields(&self) -> &SeriesPatch {
        &self.0
    }
}

/// Read the series sidecar outside SQLite's write transaction.
pub fn read_mylar_series(directory: &Path) -> Option<MylarPatch> {
    let path = directory.join("series.json");
    match read(&path) {
        Ok(patch) => Some(MylarPatch(patch)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "could not read Mylar series metadata");
            None
        }
    }
}

fn read(path: &Path) -> io::Result<SeriesPatch> {
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_SERIES_JSON_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid Mylar file or size",
        ));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_SERIES_JSON_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SERIES_JSON_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Mylar byte limit",
        ));
    }
    let sidecar: Sidecar = serde_json::from_slice(&bytes)?;
    Ok(sidecar.metadata.into())
}

#[derive(Deserialize)]
struct Sidecar {
    metadata: Metadata,
}

#[derive(Deserialize)]
struct Metadata {
    #[serde(rename = "type")]
    _kind: String,
    publisher: String,
    name: String,
    #[serde(rename = "comicid", alias = "cid")]
    _comic_id: String,
    year: i32,
    description_text: Option<String>,
    description_formatted: Option<String>,
    volume: Option<i32>,
    #[serde(rename = "booktype")]
    _book_type: String,
    age_rating: Option<AgeRating>,
    #[serde(rename = "comic_image", alias = "ComicImage")]
    _comic_image: String,
    total_issues: i32,
    #[serde(rename = "publication_run")]
    _publication_run: String,
    status: Status,
}

#[derive(Deserialize)]
enum Status {
    Ended,
    Continuing,
}

#[derive(Deserialize)]
enum AgeRating {
    All,
    #[serde(rename = "9+")]
    Nine,
    #[serde(rename = "12+")]
    Twelve,
    #[serde(rename = "15+")]
    Fifteen,
    #[serde(rename = "17+")]
    Seventeen,
    Adult,
}

impl From<Metadata> for SeriesPatch {
    fn from(metadata: Metadata) -> Self {
        let title = match metadata.volume {
            None | Some(1) => metadata.name,
            Some(_) => format!("{} ({})", metadata.name, metadata.year),
        };
        Self {
            title: Some(title),
            publisher: Some(metadata.publisher),
            summary: metadata.description_formatted.or(metadata.description_text),
            status: Some(match metadata.status {
                Status::Ended => "ENDED",
                Status::Continuing => "ONGOING",
            }),
            age_rating: metadata.age_rating.map(|age| match age {
                AgeRating::All => 0,
                AgeRating::Nine => 9,
                AgeRating::Twelve => 12,
                AgeRating::Fifteen => 15,
                AgeRating::Seventeen => 17,
                AgeRating::Adult => 18,
            }),
            total_book_count: Some(metadata.total_issues),
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_an_oversized_valid_sidecar() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("series.json");
        let json = br#"{"metadata":{"type":"comic","publisher":"Press","name":"Fixture","cid":"123","year":2024,"booktype":"Print","ComicImage":"fixture.png","total_issues":8,"publication_run":"2024","status":"Ended"}}"#;
        std::fs::write(&path, json).unwrap();
        let patch = read(&path).unwrap();
        assert_eq!(patch.title.as_deref(), Some("Fixture"));
        assert_eq!(patch.status, Some("ENDED"));

        let mut oversized = json.to_vec();
        oversized.resize(MAX_SERIES_JSON_BYTES as usize + 1, b' ');
        std::fs::write(&path, oversized).unwrap();
        assert_eq!(
            read(&path).err().unwrap().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(read_mylar_series(directory.path()).is_none());
    }
}
