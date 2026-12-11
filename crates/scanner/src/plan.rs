use crate::catalog::{BookRow, Library, SeriesRow, Snapshot};
use crate::tree::{ScanTree, ScannedBook, ScannedSeries, discover_reporting, updated_time};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, SecondsFormat, Utc};
use komga_archive::{
    FILE_FINGERPRINT_VERSION, FileFingerprint, fingerprint_file, hash_file, probe_image,
};
use komga_core::events::ScanProgress;
use komga_metadata::{Artwork, LocalArtworkProvider};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub(crate) enum ScanPlan {
    Unavailable(io::Error),
    Available(Reconciliation),
}

pub(crate) struct ExtraBookHash {
    pub book_id: String,
    pub path: String,
    pub file_size: i64,
    pub file_last_modified: String,
    pub hash: String,
}

pub(crate) struct Reconciliation {
    pub series: Vec<SeriesPlan>,
    pub missing_books: Vec<BookRow>,
    pub incomplete: bool,
    pub extra_hashes: Vec<ExtraBookHash>,
}

pub(crate) struct SeriesPlan {
    pub disk: ScannedSeries,
    pub old: Option<SeriesRow>,
    pub artwork: Option<Artwork>,
    pub books: Vec<BookPlan>,
    incomplete: bool,
}

pub(crate) struct BookPlan {
    pub disk: ScannedBook,
    pub old: Option<BookRow>,
    pub hash: String,
    pub fingerprint: String,
    pub fingerprint_version: String,
    pub content_changed: bool,
    pub analyze: bool,
    pub preserve_ready: bool,
    pub artwork: Option<Artwork>,
}

impl ScanPlan {
    pub fn build(
        library: &Library,
        snapshot: &Snapshot,
        deep: bool,
        report: &mut dyn FnMut(ScanProgress),
    ) -> Self {
        let found = &mut |found| report(ScanProgress::Discovering { found });
        let root = Path::new(&library.root);
        let tree = match check_scan_marker(root, library.scan_require_marker)
            .and_then(|()| discover_reporting(root, &library.options, found))
        {
            Ok(tree) => tree,
            Err(error) => return Self::Unavailable(error),
        };
        for path in &tree.unreadable {
            tracing::warn!(path = %path.display(), "skipping unverified library path");
        }
        let scan = reconcile(library, snapshot, tree, deep, report);
        match check_scan_marker(root, library.scan_require_marker) {
            Ok(()) => Self::Available(scan),
            Err(error) => Self::Unavailable(error),
        }
    }
}

fn reconcile(
    library: &Library,
    snapshot: &Snapshot,
    tree: ScanTree,
    deep: bool,
    report: &mut dyn FnMut(ScanProgress),
) -> Reconciliation {
    let total = tree
        .series
        .iter()
        .map(|series| series.books.len() as u64)
        .sum();
    let mut done = 0;
    report(ScanProgress::Processing { done, total });
    let on_disk: HashSet<_> = tree
        .series
        .iter()
        .flat_map(|s| &s.books)
        .map(|b| b.path.clone())
        .collect();
    let local_books: HashMap<_, _> = snapshot
        .books
        .iter()
        .filter(|b| b.library_id == library.id && b.deleted_at.is_none())
        .map(|b| (Path::new(&b.path), b))
        .collect();
    let local_series: HashMap<_, _> = snapshot
        .series
        .iter()
        .filter(|s| s.library_id == library.id)
        .fold(HashMap::new(), |mut by_path, series| {
            // Prefer an active series when an older trashed record has the same path.
            if series.deleted_at.is_none() || !by_path.contains_key(Path::new(&series.path)) {
                by_path.insert(Path::new(&series.path), series);
            }
            by_path
        });
    let reserved: HashSet<_> = tree
        .series
        .iter()
        .filter_map(|series| {
            local_series
                .get(series.path.as_path())
                .map(|old| old.id.as_str())
        })
        .collect();
    let mut missing_books: Vec<_> = local_books
        .values()
        .copied()
        .filter(|b| {
            !on_disk.contains(Path::new(&b.path))
                && !tree
                    .unreadable
                    .iter()
                    .any(|p| Path::new(&b.path).starts_with(p))
        })
        .collect();
    missing_books.sort_by_key(|book| &book.id);
    let missing_ids: HashSet<_> = missing_books.iter().map(|book| book.id.as_str()).collect();
    let new_sizes: HashSet<_> = tree
        .series
        .iter()
        .flat_map(|s| &s.books)
        .filter(|book| !local_books.contains_key(book.path.as_path()))
        .map(|book| book.size)
        .collect();
    let mut candidates: HashMap<(u64, &str), Vec<_>> = HashMap::new();
    let mut members: HashMap<&str, Vec<_>> = HashMap::new();
    let mut movable = HashSet::new();
    for book in &snapshot.books {
        members.entry(&book.series_id).or_default().push(book);
        if book.fingerprint.is_empty()
            || book.fingerprint_version.as_deref() != Some(FILE_FINGERPRINT_VERSION)
            || !new_sizes.contains(&book.size())
        {
            continue;
        }
        let absent = if book.library_id == library.id {
            let path = Path::new(&book.path);
            (book.deleted_at.is_some() || missing_ids.contains(book.id.as_str()))
                && !tree
                    .unreadable
                    .iter()
                    .any(|prefix| path.starts_with(prefix))
        } else {
            // Query only matching sizes, and treat absence as evidence only while
            // the source library and nearest existing parent are readable.
            snapshot
                .roots
                .get(&book.library_id)
                .is_some_and(|(root, require_marker)| {
                    source_is_missing(Path::new(root), Path::new(&book.path), *require_marker)
                })
        };
        if absent {
            // A trashed book can reappear at its own path, but that path
            // cannot be the source of a move to another series.
            if book.library_id != library.id || !on_disk.contains(Path::new(&book.path)) {
                movable.insert(book.id.as_str());
            }
            candidates
                .entry((book.size(), &book.fingerprint))
                .or_default()
                .push(book);
        }
    }

    let mut plans = Vec::with_capacity(tree.series.len());
    for mut disk in tree.series {
        let local = local_series.get(disk.path.as_path()).copied();
        let artwork = inspect_artwork(&disk, library.import_local_artwork);
        let mut series_cover = LocalArtworkProvider::series_cover(&artwork).cloned();
        if disk.oneshot {
            series_cover = None;
        }
        let mut books = Vec::with_capacity(disk.books.len());
        let mut series_incomplete = false;
        for book in std::mem::take(&mut disk.books) {
            report(ScanProgress::Processing { done, total });
            done += 1;
            let old = local_books.get(book.path.as_path()).copied();
            let scan_changed = old.is_none_or(|old| {
                old.file_size != book.size as i64
                    || old.file_last_modified != stamp(book.modified)
                    // Imported page indexes have no local archive revision yet.
                    || (old.archive_revision == 0 && old.fingerprint.is_empty())
            });
            let needs_fingerprint = old.is_none_or(|old| {
                scan_changed
                    || deep
                    || old.fingerprint.is_empty()
                    || old.fingerprint_version.as_deref() != Some(FILE_FINGERPRINT_VERSION)
            });
            let (fingerprint, fingerprint_version) = if needs_fingerprint {
                let fp = match fingerprint_scanned(&book) {
                    Ok(fp) => fp,
                    Err(error) => {
                        skip_unverified_book(&book, &error);
                        series_incomplete = true;
                        continue;
                    }
                };
                (fp.digest, fp.version.to_owned())
            } else {
                let old = old.expect("checked above");
                (
                    old.fingerprint.clone(),
                    old.fingerprint_version
                        .clone()
                        .unwrap_or_else(|| FILE_FINGERPRINT_VERSION.to_owned()),
                )
            };
            let cover = LocalArtworkProvider::book_cover(&artwork, &book.name).cloned();
            let unchanged_bytes = old.is_some_and(|old| {
                old.file_size == book.size as i64
                    && !old.fingerprint.is_empty()
                    && old.fingerprint_version.as_deref() == Some(FILE_FINGERPRINT_VERSION)
                    && old.fingerprint == fingerprint
            });
            let content_changed = old.is_some() && (scan_changed || deep) && !unchanged_bytes;
            let mut hash = if old.is_some() && !content_changed {
                old.map(|old| old.hash.clone()).unwrap_or_default()
            } else {
                String::new()
            };
            if old.is_none()
                && hash.is_empty()
                && candidates
                    .get(&(book.size, fingerprint.as_str()))
                    .is_some_and(|list| list.iter().any(|candidate| !candidate.hash.is_empty()))
            {
                hash = match hash_scanned(&book) {
                    Ok(hash) => hash,
                    Err(error) => {
                        skip_unverified_book(&book, &error);
                        series_incomplete = true;
                        continue;
                    }
                };
            }
            let analyze = deep
                || (scan_changed && !unchanged_bytes)
                || old.is_some_and(|row| {
                    matches!(row.status.as_deref(), None | Some("UNKNOWN" | "OUTDATED"))
                });
            books.push(BookPlan {
                disk: book,
                old: old.cloned(),
                hash,
                fingerprint,
                fingerprint_version,
                content_changed,
                analyze,
                preserve_ready: deep && unchanged_bytes && old.is_some_and(is_ready),
                artwork: cover,
            });
        }

        plans.push(SeriesPlan {
            disk,
            old: local.cloned(),
            artwork: series_cover,
            books,
            incomplete: series_incomplete,
        });
    }

    // Drop failed reads before assigning book or series moves. Keep their paths
    // in on_disk so an old record there cannot be treated as absent.
    let extra_hashes =
        resolve_fingerprint_collisions(&mut plans, &snapshot.books, &movable, &library.id);
    let incomplete = !tree.unreadable.is_empty() || plans.iter().any(|plan| plan.incomplete);
    plans.retain(|plan| !plan.books.is_empty());
    let whole_series = match_series(&plans, &snapshot.series, &members, &movable, &reserved);
    let used_books = assign_book_moves(
        &mut plans,
        &candidates,
        &on_disk,
        &members,
        whole_series,
        &library.id,
        deep,
    );
    missing_books.retain(|book| !used_books.contains(book.id.as_str()));

    Reconciliation {
        series: plans,
        missing_books: missing_books.into_iter().cloned().collect(),
        incomplete,
        extra_hashes,
    }
}

/// Compare series fingerprints as multisets and require one source and one destination.
fn match_series<'a>(
    plans: &[SeriesPlan],
    old_series: &'a [SeriesRow],
    members: &HashMap<&str, Vec<&BookRow>>,
    movable: &HashSet<&str>,
    reserved: &HashSet<&str>,
) -> Vec<Option<&'a SeriesRow>> {
    if movable.is_empty() {
        return vec![None; plans.len()];
    }
    let mut sources = HashMap::<_, Vec<_>>::new();
    for old in old_series
        .iter()
        .filter(|old| !reserved.contains(old.id.as_str()))
    {
        let Some(books) = members.get(old.id.as_str()) else {
            continue;
        };
        let books = former_members(books);
        if books.iter().all(|book| movable.contains(book.id.as_str())) {
            let fingerprint = fingerprint(
                books
                    .iter()
                    .map(|book| (book.size(), book.fingerprint.as_str())),
            );
            sources.entry(fingerprint).or_default().push(old);
        }
    }
    let prospective: Vec<_> = plans
        .iter()
        .map(|plan| {
            (!plan.incomplete
                && plan.old.is_none()
                && plan
                    .books
                    .iter()
                    .all(|book| !book.fingerprint.is_empty() && book.old.is_none()))
            .then(|| {
                fingerprint(
                    plan.books
                        .iter()
                        .map(|book| (book.disk.size, book.fingerprint.as_str())),
                )
            })
        })
        .collect();
    let mut counts = HashMap::new();
    for key in prospective.iter().flatten() {
        *counts.entry(key.as_slice()).or_insert(0) += 1;
    }
    prospective
        .iter()
        .map(|key| {
            let key = key.as_ref()?;
            if let [source] = sources.get(key)?.as_slice()
                && counts[key.as_slice()] == 1
            {
                Some(*source)
            } else {
                None
            }
        })
        .collect()
}

fn former_members<'a>(books: &[&'a BookRow]) -> Vec<&'a BookRow> {
    let active = books.iter().any(|book| book.deleted_at.is_none());
    let last_deleted = books
        .iter()
        .filter_map(|book| book.deleted_at.as_deref())
        .max();
    books
        .iter()
        .copied()
        .filter(|book| {
            if active {
                book.deleted_at.is_none()
            } else {
                book.deleted_at.as_deref() == last_deleted
            }
        })
        .collect()
}

fn assign_book_moves<'a>(
    plans: &mut [SeriesPlan],
    candidates: &HashMap<(u64, &str), Vec<&'a BookRow>>,
    on_disk: &HashSet<std::path::PathBuf>,
    members: &HashMap<&str, Vec<&'a BookRow>>,
    whole_series: Vec<Option<&SeriesRow>>,
    library_id: &str,
    deep: bool,
) -> HashSet<&'a str> {
    let mut used = HashSet::new();
    if candidates.is_empty() {
        return used;
    }
    let reserved_series: HashSet<_> = whole_series
        .iter()
        .flatten()
        .map(|series| series.id.as_str())
        .collect();
    let mut counts: HashMap<u64, HashMap<String, usize>> = HashMap::new();
    for book in plans
        .iter()
        .flat_map(|plan| &plan.books)
        .filter(|book| book.old.is_none())
    {
        *counts
            .entry(book.disk.size)
            .or_default()
            .entry(book.fingerprint.clone())
            .or_insert(0) += 1;
    }
    for (plan, whole) in plans.iter_mut().zip(whole_series) {
        let series_matches = whole.and_then(|old| {
            let mut source = former_members(&members[old.id.as_str()]);
            source.retain(|book| !used.contains(book.id.as_str()));
            if !series_move_compatible(&plan.books, &source) {
                return None;
            }
            plan.old = Some(old.clone());
            let mut matches = vec![None; plan.books.len()];
            match_unique_series_books(&plan.books, &source, on_disk, true, &mut matches);
            match_unique_series_books(&plan.books, &source, on_disk, false, &mut matches);
            Some(matches)
        });
        for (index, book) in plan.books.iter_mut().enumerate() {
            if book.old.is_some() || book.fingerprint.is_empty() {
                continue;
            }
            let Some(matches) = candidates.get(&(book.disk.size, book.fingerprint.as_str())) else {
                continue;
            };
            let matching = matches
                .iter()
                .copied()
                .filter(|old| !used.contains(old.id.as_str()))
                .filter(|old| move_compatible(book, old))
                .filter(|old| {
                    !on_disk.contains(Path::new(&old.path))
                        || Path::new(&old.path) == book.disk.path
                });
            let old = if let Some(series_matches) = &series_matches {
                series_matches[index]
            } else if let Some(same_path) = matching
                .clone()
                .find(|old| Path::new(&old.path) == book.disk.path)
            {
                Some(same_path)
            } else if counts[&book.disk.size][&book.fingerprint] == 1 {
                unique(matching.filter(|old| !reserved_series.contains(old.series_id.as_str())))
            } else {
                None
            };
            if let Some(old) = old {
                used.insert(old.id.as_str());
                if book.hash.is_empty() && !old.hash.is_empty() {
                    book.hash = old.hash.clone();
                }
                book.analyze = deep
                    || old.library_id != library_id
                    || matches!(old.status.as_deref(), None | Some("UNKNOWN" | "OUTDATED"));
                book.preserve_ready = deep && is_ready(old);
                book.old = Some(old.clone());
            }
        }
    }
    used
}

fn is_ready(book: &BookRow) -> bool {
    book.status.as_deref() == Some("READY")
}

fn series_move_compatible(books: &[BookPlan], source: &[&BookRow]) -> bool {
    if books.len() != source.len() {
        return false;
    }
    let mut used = vec![false; source.len()];
    books.iter().all(|book| {
        if let Some(pos) = source
            .iter()
            .enumerate()
            .position(|(i, old)| !used[i] && move_compatible(book, old))
        {
            used[pos] = true;
            true
        } else {
            false
        }
    })
}

fn move_compatible(book: &BookPlan, old: &BookRow) -> bool {
    old.size() == book.disk.size
        && !book.fingerprint.is_empty()
        && old.fingerprint == book.fingerprint
        && old.fingerprint_version.as_deref() == Some(FILE_FINGERPRINT_VERSION)
        && (old.hash.is_empty() || book.hash == old.hash)
}

fn resolve_fingerprint_collisions(
    plans: &mut [SeriesPlan],
    snapshot_books: &[BookRow],
    movable: &HashSet<&str>,
    library_id: &str,
) -> Vec<ExtraBookHash> {
    let mut fp_counts: HashMap<(u64, String), usize> = HashMap::new();
    for book in plans.iter().flat_map(|plan| &plan.books) {
        if !book.fingerprint.is_empty() {
            *fp_counts
                .entry((book.disk.size, book.fingerprint.clone()))
                .or_insert(0) += 1;
        }
    }
    let mut cross_library_live = Vec::new();
    for other in snapshot_books {
        if other.library_id != library_id
            && other.deleted_at.is_none()
            && !movable.contains(other.id.as_str())
            && !other.fingerprint.is_empty()
            && other.fingerprint_version.as_deref() == Some(FILE_FINGERPRINT_VERSION)
        {
            *fp_counts
                .entry((other.size(), other.fingerprint.clone()))
                .or_insert(0) += 1;
            cross_library_live.push(other);
        }
    }

    for plan in plans {
        let incomplete = &mut plan.incomplete;
        plan.books.retain_mut(|book| {
            let check = if book.hash.is_empty()
                && fp_counts
                    .get(&(book.disk.size, book.fingerprint.clone()))
                    .is_some_and(|count| *count > 1)
            {
                hash_scanned(&book.disk).map(|hash| book.hash = hash)
            } else {
                verify_file(&book.disk.path, book.disk.size, &stamp(book.disk.modified))
            };
            if let Err(error) = check {
                skip_unverified_book(&book.disk, &error);
                *incomplete = true;
                return false;
            }
            true
        });
    }

    let mut extra_hashes = Vec::new();
    for other in cross_library_live {
        if other.hash.is_empty()
            && fp_counts
                .get(&(other.size(), other.fingerprint.clone()))
                .is_some_and(|count| *count > 1)
        {
            let path = Path::new(&other.path);
            if verify_file(path, other.size(), &other.file_last_modified).is_ok()
                && let Ok(hash) = hash_file(path)
                && verify_file(path, other.size(), &other.file_last_modified).is_ok()
            {
                extra_hashes.push(ExtraBookHash {
                    book_id: other.id.clone(),
                    path: other.path.clone(),
                    file_size: other.file_size,
                    file_last_modified: other.file_last_modified.clone(),
                    hash,
                });
            }
        }
    }
    extra_hashes
}

fn skip_unverified_book(book: &ScannedBook, error: &anyhow::Error) {
    tracing::warn!(path = %book.path.display(), %error, "skipping unverified library book");
}

// Match all distinct filenames before a renamed copy can claim an old ID.
// When neither the filename nor the remaining fingerprint is unique, leave it unmatched.
fn match_unique_series_books<'a>(
    books: &[BookPlan],
    source: &[&'a BookRow],
    on_disk: &HashSet<std::path::PathBuf>,
    by_filename: bool,
    matches: &mut [Option<&'a BookRow>],
) {
    let used: HashSet<_> = matches
        .iter()
        .filter_map(|entry| entry.map(|book| book.id.as_str()))
        .collect();
    let mut source_groups = HashMap::<_, Vec<_>>::new();
    for &old in source {
        let path = Path::new(&old.path);
        if !used.contains(old.id.as_str()) {
            let name = if by_filename { path.file_name() } else { None };
            source_groups
                .entry((old.size(), old.fingerprint.as_str(), name))
                .or_default()
                .push(old);
        }
    }
    let mut target_groups = HashMap::<_, Vec<_>>::new();
    for (index, book) in books.iter().enumerate() {
        if matches[index].is_none() {
            let name = if by_filename {
                book.disk.path.file_name()
            } else {
                None
            };
            target_groups
                .entry((book.disk.size, book.fingerprint.as_str(), name))
                .or_default()
                .push(index);
        }
    }
    for (key, targets) in target_groups {
        if let [index] = targets.as_slice()
            && let Some([old]) = source_groups.get(&key).map(Vec::as_slice)
        {
            let old_path = Path::new(&old.path);
            if move_compatible(&books[*index], old)
                && (!on_disk.contains(old_path) || old_path == books[*index].disk.path)
            {
                matches[*index] = Some(*old);
            }
        }
    }
}

fn unique<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

fn fingerprint<'a>(items: impl Iterator<Item = (u64, &'a str)>) -> Vec<(u64, &'a str)> {
    let mut fingerprint: Vec<_> = items.collect();
    fingerprint.sort_unstable();
    fingerprint
}

/// Check the mount marker for a library that has opted in to NAS mount verification.
pub fn check_scan_marker(root: &Path, required: bool) -> io::Result<()> {
    if required
        && !fs::symlink_metadata(root.join(".komos-library")).is_ok_and(|file| file.is_file())
    {
        return Err(io::Error::other(
            "required .komos-library marker is missing, inaccessible or not a regular file",
        ));
    }
    Ok(())
}

fn source_is_missing(root: &Path, path: &Path, require_marker: bool) -> bool {
    if !path.starts_with(root)
        || check_scan_marker(root, require_marker).is_err()
        || !readable_directory(root)
    {
        return false;
    }
    // Do not infer absence when an intermediate directory is unreadable.
    let mut cursor = path;
    loop {
        match fs::symlink_metadata(cursor) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let Some(parent) = cursor.parent() else {
                    return false;
                };
                cursor = parent;
            }
            Ok(_) if cursor != path => return readable_directory(cursor),
            _ => return false,
        }
    }
}

fn readable_directory(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = fs::metadata(path) {
            let mode = metadata.permissions().mode();
            if mode & 0o444 == 0 || mode & 0o111 == 0 {
                return false;
            }
        }
    }
    fs::read_dir(path).is_ok()
}

fn inspect_artwork(series: &ScannedSeries, enabled: bool) -> Vec<Artwork> {
    if !enabled {
        return Vec::new();
    }
    inspect_artwork_paths(series.artwork.iter().cloned())
}

pub(crate) fn inspect_artwork_paths(paths: impl IntoIterator<Item = PathBuf>) -> Vec<Artwork> {
    paths
        .into_iter()
        .filter_map(|path| {
            let metadata = fs::symlink_metadata(&path).ok()?;
            if !metadata.is_file() {
                return None;
            }
            let header = probe_image(&path).ok()??;
            Some(Artwork {
                path,
                file_size: metadata.len().try_into().ok()?,
                media_type: header.image.media_type.into(),
                width: header.width.map(i64::from),
                height: header.height.map(i64::from),
            })
        })
        .collect()
}

fn fingerprint_scanned(book: &ScannedBook) -> Result<FileFingerprint> {
    verify_file(&book.path, book.size, &stamp(book.modified))?;
    let fp = fingerprint_file(&book.path)
        .with_context(|| format!("fingerprinting {}", book.path.display()))?;
    verify_file(&book.path, book.size, &stamp(book.modified))?;
    Ok(fp)
}

fn hash_scanned(book: &ScannedBook) -> Result<String> {
    verify_file(&book.path, book.size, &stamp(book.modified))?;
    let hash = hash_file(&book.path).with_context(|| format!("hashing {}", book.path.display()))?;
    verify_file(&book.path, book.size, &stamp(book.modified))?;
    Ok(hash)
}

pub(crate) fn verify_file(path: &Path, size: u64, modified: &str) -> Result<()> {
    let metadata =
        fs::symlink_metadata(path).with_context(|| format!("stat {}", path.display()))?;
    ensure!(
        metadata.is_file() && metadata.len() == size && stamp(updated_time(&metadata)?) == modified,
        "book changed while scanning: {}",
        path.display()
    );
    Ok(())
}

pub fn stamp(time: SystemTime) -> String {
    DateTime::<Utc>::from(time).to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::catalog::apply_scan;
    use komga_core::{DatabaseConfig, TsidGenerator};
    use komga_db::DbPools;
    use sqlx::Connection;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[tokio::test]
    async fn unreadable_book_preserves_old_row_and_commits_new_book() {
        scan_with_unstable_book(false, false, |path| {
            fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
            // Privileged test runners can open mode-000 files. Use a dangling
            // link after discovery to exercise the same skip path on those runners.
            if fs::File::open(path).is_ok() {
                fs::remove_file(path).unwrap();
                symlink(path.with_extension("missing"), path).unwrap();
            }
        })
        .await;
    }

    #[tokio::test]
    async fn size_change_after_discovery_preserves_old_row_and_commits_new_book() {
        scan_with_unstable_book(false, false, |path| fs::write(path, b"growing").unwrap()).await;
    }

    #[tokio::test]
    async fn size_change_during_collision_hash_preserves_old_row_and_commits_new_book() {
        scan_with_unstable_book(true, true, |path| fs::write(path, b"growing").unwrap()).await;
    }

    #[tokio::test]
    async fn size_change_after_fingerprinting_is_caught_without_a_collision() {
        scan_with_unstable_book(true, false, |path| fs::write(path, b"growing").unwrap()).await;
    }

    async fn scan_with_unstable_book(
        after_first_book: bool,
        collide: bool,
        make_unstable: impl FnOnce(&Path),
    ) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        fs::create_dir(&root).unwrap();
        let bad = root.join("a.cbz");
        fs::write(&bad, b"old").unwrap();
        let pools = DbPools::connect(&DatabaseConfig {
            path: temp.path().join("catalog.sqlite"),
            ..Default::default()
        })
        .await
        .unwrap();
        let mut db = pools.writer.acquire().await.unwrap();
        sqlx::query("INSERT INTO library(id,name,root) VALUES ('lib','Library',?)")
            .bind(root.to_str().unwrap())
            .execute(&mut *db)
            .await
            .unwrap();
        let library = Library::get(&mut db, "lib").await.unwrap().unwrap();
        let tsids = TsidGenerator::default();
        let snapshot = Snapshot::load(&pools.reader).await.unwrap();
        let ScanPlan::Available(scan) = ScanPlan::build(&library, &snapshot, false, &mut |_| {})
        else {
            panic!("expected a readable root");
        };
        let mut tx = db.begin().await.unwrap();
        apply_scan(&mut tx, &library, scan, &tsids).await.unwrap();
        tx.commit().await.unwrap();
        let snapshot = Snapshot::load(&pools.reader).await.unwrap();
        let old = &snapshot.books[0];
        fs::write(root.join("z.cbz"), if collide { b"old" } else { b"new" }).unwrap();
        let mut make_unstable = Some(make_unstable);
        let ScanPlan::Available(scan) = ScanPlan::build(&library, &snapshot, true, &mut |step| {
            if let ScanProgress::Processing { done, .. } = step
                && done == u64::from(after_first_book)
                && let Some(make_unstable) = make_unstable.take()
            {
                make_unstable(&bad);
            }
        }) else {
            panic!("expected a readable root");
        };
        assert!(make_unstable.is_none());
        let mut tx = db.begin().await.unwrap();
        apply_scan(&mut tx, &library, scan, &tsids).await.unwrap();
        tx.commit().await.unwrap();
        let (status, incomplete, completed): (String, bool, i64) = sqlx::query_as(
            "SELECT last_scan_status,last_scan_incomplete,last_complete_scan FROM library WHERE id='lib'",
        )
        .fetch_one(&mut *db)
        .await
        .unwrap();
        assert_eq!(
            (status.as_str(), incomplete, completed),
            ("INCOMPLETE", true, 1)
        );
        let current = Snapshot::load(&pools.reader).await.unwrap();
        assert_eq!(current.books.len(), 2);
        let kept = current.books.iter().find(|book| book.id == old.id).unwrap();
        assert_eq!(kept.file_size, old.file_size);
        assert_eq!(kept.file_last_modified, old.file_last_modified);
        assert_eq!(kept.fingerprint, old.fingerprint);
        assert_eq!(kept.hash, old.hash);
        assert_eq!(kept.deleted_at, None);
        assert_eq!(kept.status, old.status);
        assert!(
            current
                .books
                .iter()
                .any(|book| book.name == "z" && book.deleted_at.is_none())
        );
    }
}
