//! Discover series, books and artwork candidates using filesystem metadata.

use std::collections::HashMap;
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use komga_core::natural::{compare, normalize_book_name};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanOptions {
    pub scan_cbx: bool,
    pub scan_pdf: bool,
    pub scan_epub: bool,
    pub exclusions: Vec<String>,
    pub oneshots_directory: Option<String>,
    pub scan_force_modified_time: bool,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            scan_cbx: true,
            scan_pdf: true,
            scan_epub: true,
            exclusions: Vec::new(),
            oneshots_directory: None,
            scan_force_modified_time: false,
        }
    }
}

#[derive(Debug, Default)]
pub struct ScanTree {
    pub series: Vec<ScannedSeries>,
    /// Unobserved paths. An existing record below one is ineligible for deletion.
    pub unreadable: Vec<PathBuf>,
}

#[derive(Debug)]
pub struct ScannedSeries {
    pub path: PathBuf,
    pub name: String,
    pub modified: SystemTime,
    pub oneshot: bool,
    pub books: Vec<ScannedBook>,
    /// Regular images with potentially applicable names. The artwork provider
    /// decides the exact names, extensions and media types it accepts.
    pub artwork: Vec<PathBuf>,
}

#[derive(Debug)]
pub struct ScannedBook {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub modified: SystemTime,
}

struct ScanRules<'a> {
    options: &'a ScanOptions,
    exclusions: Vec<String>,
    oneshots_directory: Option<String>,
}

struct Directory {
    path: PathBuf,
    metadata: Metadata,
    ancestors: Vec<DirectoryIdentity>,
}

#[cfg(unix)]
type DirectoryIdentity = (u64, u64);

#[cfg(not(unix))]
type DirectoryIdentity = PathBuf;

impl Directory {
    fn identity(&self) -> io::Result<DirectoryIdentity> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Ok((self.metadata.dev(), self.metadata.ino()))
        }
        #[cfg(not(unix))]
        {
            self.path.canonicalize()
        }
    }

    fn check_readable(&self) -> io::Result<()> {
        if !self.metadata.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = self.metadata.permissions().mode();
            if mode & 0o444 == 0 || mode & 0o111 == 0 {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct DirectoryContents {
    books: Vec<ScannedBook>,
    artwork: Vec<PathBuf>,
    directories: Vec<Directory>,
    unreadable: Vec<PathBuf>,
}

/// Walk directory links with ancestor-cycle detection. File links, hidden
/// entries and excluded directory paths do not produce books.
pub fn discover(root: &Path, options: &ScanOptions) -> io::Result<ScanTree> {
    discover_reporting(root, options, &mut |_| {})
}

/// `found` receives the number of books found so far after each directory.
pub(crate) fn discover_reporting(
    root: &Path,
    options: &ScanOptions,
    found: &mut dyn FnMut(u64),
) -> io::Result<ScanTree> {
    let mut books_found = 0;
    if root.to_str().is_none() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let root_metadata = fs::metadata(root)?;
    let rules = ScanRules {
        options,
        exclusions: options
            .exclusions
            .iter()
            .map(|p| p.to_lowercase())
            .collect(),
        oneshots_directory: options
            .oneshots_directory
            .as_ref()
            .filter(|rule| !rule.trim().is_empty())
            .map(|rule| rule.to_lowercase()),
    };
    let first = Directory {
        path: root.to_path_buf(),
        metadata: root_metadata,
        ancestors: Vec::new(),
    };
    first.check_readable()?;
    let mut pending = vec![first];
    let mut tree = ScanTree::default();
    while let Some(dir) = pending.pop() {
        let observation = read_directory(&dir, &rules)
            .and_then(|contents| Ok((contents, updated_time(&dir.metadata)?)));
        let (contents, modified) = match observation {
            Ok(result) => result,
            Err(error) if dir.path == root => return Err(error),
            Err(_) => {
                tree.unreadable.push(dir.path);
                continue;
            }
        };
        let DirectoryContents {
            books,
            artwork,
            directories,
            unreadable,
        } = contents;
        pending.extend(directories);
        tree.unreadable.extend(unreadable);
        books_found += books.len() as u64;
        found(books_found);
        if !books.is_empty() {
            collect_series(dir.path, modified, books, artwork, &rules, &mut tree);
        }
    }
    tree.series.sort_by(|a, b| a.path.cmp(&b.path));
    tree.unreadable.sort();
    tree.unreadable.dedup();
    Ok(tree)
}

fn read_directory(dir: &Directory, rules: &ScanRules<'_>) -> io::Result<DirectoryContents> {
    let mut contents = DirectoryContents::default();
    if hidden(&dir.path)
        || dir.path.to_str().is_some_and(|path| {
            let folded = path.to_lowercase();
            rules.exclusions.iter().any(|rule| folded.contains(rule))
        })
    {
        if dir.ancestors.is_empty() {
            // An inaccessible root cannot establish absence, even if excluded.
            fs::read_dir(&dir.path)?;
        }
        return Ok(contents);
    }

    dir.check_readable()?;
    let identity = dir.identity()?;
    if dir.ancestors.contains(&identity) {
        return Ok(contents);
    }

    let mut ancestors = dir.ancestors.clone();
    ancestors.push(identity);

    for entry in fs::read_dir(&dir.path)? {
        let entry = entry?;
        let path = entry.path();
        if hidden(&path) {
            continue;
        }
        if let Err(error) = collect_entry(entry, &ancestors, rules.options, &mut contents)
            && error.kind() != io::ErrorKind::NotFound
        {
            contents.unreadable.push(path);
        }
    }
    Ok(contents)
}

fn collect_entry(
    entry: fs::DirEntry,
    ancestors: &[DirectoryIdentity],
    options: &ScanOptions,
    contents: &mut DirectoryContents,
) -> io::Result<()> {
    let path = entry.path();
    if path.to_str().is_none() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // DirEntry metadata does not dereference links.
    let metadata = entry.metadata()?;
    if metadata.is_dir() {
        contents.directories.push(Directory {
            path,
            metadata,
            ancestors: ancestors.to_vec(),
        });
    } else if metadata.is_symlink() {
        let target = match fs::metadata(&path) {
            Ok(target) => target,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // Distinguish a removed link from one whose target may be offline.
                if !matches!(fs::symlink_metadata(&path), Err(err) if err.kind() == io::ErrorKind::NotFound)
                {
                    contents.unreadable.push(path);
                }
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        if target.is_dir() {
            contents.directories.push(Directory {
                path,
                metadata: target,
                ancestors: ancestors.to_vec(),
            });
        }
    } else if metadata.is_file() {
        match extension(&path).as_str() {
            ext if (options.scan_cbx && komga_archive::SUPPORTED_EXTENSIONS.contains(&ext))
                || (options.scan_pdf && ext == "pdf")
                || (options.scan_epub && ext == "epub") =>
            {
                let name = path.file_stem().unwrap().to_string_lossy().into_owned();
                contents.books.push(ScannedBook {
                    name,
                    path,
                    size: metadata.len(),
                    modified: updated_time(&metadata)?,
                });
            }
            "png" | "jpg" | "jpeg" | "tbn" | "webp" | "gif" => contents.artwork.push(path),
            _ => {}
        }
    }
    Ok(())
}

fn collect_series(
    path: PathBuf,
    modified: SystemTime,
    books: Vec<ScannedBook>,
    mut artwork: Vec<PathBuf>,
    rules: &ScanRules<'_>,
    tree: &mut ScanTree,
) {
    artwork.sort();
    let oneshot = rules.oneshots_directory.as_ref().is_some_and(|rule| {
        path.to_str()
            .is_some_and(|path| path.to_lowercase().contains(rule))
    });
    if oneshot {
        let artwork = index_book_artwork(artwork);
        tree.series.extend(books.into_iter().map(|book| {
            ScannedSeries {
                path: book.path.clone(),
                name: book.name.clone(),
                modified: book.modified,
                oneshot: true,
                artwork: artwork
                    .get(&book.name.to_lowercase())
                    .cloned()
                    .unwrap_or_default(),
                books: vec![book],
            }
        }));
        return;
    }

    let mut book_keys: Vec<_> = books
        .into_iter()
        .map(|book| (normalize_book_name(&book.name), book))
        .collect();
    // Use a deterministic path order when the filesystem does not define ties.
    book_keys.sort_unstable_by(|(a_key, a), (b_key, b)| {
        compare(a_key, b_key).then_with(|| a.path.cmp(&b.path))
    });
    let books: Vec<_> = book_keys.into_iter().map(|(_, book)| book).collect();
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned();
    let modified = if rules.options.scan_force_modified_time {
        books
            .iter()
            .fold(modified, |latest, book| latest.max(book.modified))
    } else {
        modified
    };
    tree.series.push(ScannedSeries {
        path,
        name,
        modified,
        oneshot: false,
        books,
        artwork,
    });
}

fn index_book_artwork(artwork: Vec<PathBuf>) -> HashMap<String, Vec<PathBuf>> {
    let mut by_stem = HashMap::<String, Vec<PathBuf>>::new();
    for path in artwork {
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let stem = stem.to_lowercase();
        if let Some((base, suffix)) = stem.rsplit_once('-')
            && !suffix.is_empty()
            && suffix.bytes().all(|digit| digit.is_ascii_digit())
        {
            by_stem
                .entry(base.to_owned())
                .or_default()
                .push(path.clone());
        }
        by_stem.entry(stem).or_default().push(path);
    }
    by_stem
}

fn hidden(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."))
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// Komga compares the later of creation and last-modified times.
pub fn updated_time(metadata: &Metadata) -> io::Result<SystemTime> {
    let modified = metadata.modified()?;
    Ok(metadata
        .created()
        .map_or(modified, |created| created.max(modified)))
}

/// Select the fallback cover book from the caller's number-sort ordered books.
/// Read state is specific to the requesting user.
pub fn select_series_cover<'a, T>(
    books: &'a [T],
    preference: &str,
    mut is_read: impl FnMut(&T) -> bool,
) -> Option<&'a T> {
    let fallback = if matches!(preference, "LAST" | "FIRST_UNREAD_OR_LAST") {
        books.last()
    } else {
        books.first()
    };
    if matches!(preference, "FIRST_UNREAD_OR_FIRST" | "FIRST_UNREAD_OR_LAST") {
        books.iter().find(|book| !is_read(book)).or(fallback)
    } else {
        fallback
    }
}
