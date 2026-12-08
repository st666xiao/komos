//! PDFium runs in a disposable, single-threaded process. A stalled native
//! call can then be terminated and reaped before the next PDF operation.

mod native;

use serde::{Deserialize, Serialize};
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Seek, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

pub const MIME: &str = "application/pdf";
pub const IMAGE_MIME: &str = "image/jpeg";
pub const RESOLUTION: f32 = 3200.0;
pub const MAX_PIXELS: u64 = 32 * 1024 * 1024;
const DEFAULT_MAX_PAGES: usize = 100_000;
const TIMEOUT: Duration = Duration::from_secs(30);
const LIBRARY_UNAVAILABLE: i32 = 10;
const INVALID: i32 = 11;
const TOO_LARGE: i32 = 12;

/// PDF page DTOs scale the stored, rounded crop box without rotating it.
pub fn scaled_dimensions(width: i64, height: i64) -> Option<(i64, i64)> {
    if width <= 0 || height <= 0 {
        return None;
    }
    let scale = RESOLUTION / (width.min(height) as f32);
    Some((
        (width as f32 * scale).round() as i64,
        (height as f32 * scale).round() as i64,
    ))
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("PDFium is unavailable")]
    Unavailable,
    #[error("PDF could not be opened or processed")]
    Invalid,
    #[error("PDF exceeds the processing size limit")]
    TooLarge,
    #[error("PDF worker timed out")]
    Timeout,
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub(super) struct PageInfo {
    pub(super) width: Option<u32>,
    pub(super) height: Option<u32>,
    pub(super) hash: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Pdfium {
    library: PathBuf,
}

impl Default for Pdfium {
    fn default() -> Self {
        Self::new(std::env::var_os("KOMGA_RS_PDFIUM_LIBRARY").map(PathBuf::from))
    }
}

impl Pdfium {
    pub fn new(library: Option<PathBuf>) -> Self {
        Self {
            library: library.unwrap_or_else(|| libloading::library_filename("pdfium").into()),
        }
    }

    pub(super) fn inspect(
        &self,
        path: &Path,
        dimensions: bool,
        hashes: bool,
        limit: Option<usize>,
    ) -> Result<Vec<PageInfo>, Error> {
        let limit = limit.unwrap_or(DEFAULT_MAX_PAGES).min(DEFAULT_MAX_PAGES);
        let output = self.run(
            "inspect",
            path,
            &[
                if dimensions { "1" } else { "0" },
                if hashes { "1" } else { "0" },
                &limit.to_string(),
            ],
        )?;
        serde_json::from_reader(io::BufReader::new(output)).map_err(|_| Error::Invalid)
    }

    pub fn render(&self, path: &Path, number: u32) -> Result<File, Error> {
        self.run("image", path, &[&number.to_string()])
    }

    pub fn export_page(&self, path: &Path, number: u32) -> Result<File, Error> {
        self.run("pdf", path, &[&number.to_string()])
    }

    fn run(&self, operation: &str, path: &Path, args: &[&str]) -> Result<File, Error> {
        static SERIAL: Mutex<()> = Mutex::new(());
        static LAST_UNAVAILABLE: Mutex<Option<PathBuf>> = Mutex::new(None);
        let _serial = SERIAL.lock().expect("PDF worker lock");
        let mut output = tempfile::tempfile()?;
        let mut child = Command::new(std::env::current_exe()?)
            .args(["--pdf-worker", operation])
            .arg(&self.library)
            .arg(path)
            .args(args)
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .spawn()?;
        let status = wait(&mut child, TIMEOUT)?;
        match status.code() {
            Some(0) => {
                output.rewind()?;
                Ok(output)
            }
            Some(LIBRARY_UNAVAILABLE) => {
                let mut last = LAST_UNAVAILABLE.lock().expect("PDF library warning lock");
                if last.as_ref() != Some(&self.library) {
                    tracing::warn!(library = %self.library.display(), "could not load PDFium");
                    *last = Some(self.library.clone());
                }
                Err(Error::Unavailable)
            }
            Some(TOO_LARGE) => Err(Error::TooLarge),
            _ => Err(Error::Invalid),
        }
    }
}

fn wait(child: &mut Child, timeout: Duration) -> Result<ExitStatus, Error> {
    let start = Instant::now();
    let error = loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if start.elapsed() < timeout => thread::sleep(Duration::from_millis(5)),
            Ok(None) => break Error::Timeout,
            Err(error) => break error.into(),
        }
    };
    let _ = child.kill();
    child.wait()?;
    Err(error)
}

/// Hidden server entry point. Its stdout is reserved for the result payload.
pub fn worker(mut args: impl Iterator<Item = OsString>) -> i32 {
    let result = (|| {
        let operation = args.next().ok_or(Error::Invalid)?;
        let library = args.next().ok_or(Error::Invalid)?;
        let path = args.next().ok_or(Error::Invalid)?;
        let mut output = io::BufWriter::new(io::stdout().lock());
        native::run(
            &operation,
            Path::new(&library),
            Path::new(&path),
            args,
            &mut output,
        )?;
        output.flush()?;
        Ok(())
    })();
    match result {
        Ok(()) => 0,
        Err(Error::Unavailable) => LIBRARY_UNAVAILABLE,
        Err(Error::TooLarge) => TOO_LARGE,
        Err(_) => INVALID,
    }
}

fn number(arg: Option<OsString>) -> Result<usize, Error> {
    arg.as_deref()
        .and_then(OsStr::to_str)
        .and_then(|arg| arg.parse().ok())
        .ok_or(Error::Invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timed_out_child_is_reaped() {
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        assert!(matches!(
            wait(&mut child, Duration::from_millis(20)),
            Err(Error::Timeout)
        ));
        assert!(child.try_wait().unwrap().is_some());
    }
}
