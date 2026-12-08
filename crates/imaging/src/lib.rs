//! CBZ image delivery, priority scheduling and disk-backed derived images.

mod cache;
mod decode;
mod queue;
mod render;
mod source;

pub use komga_core::HeavyWorkGate;
pub use queue::Priority;
pub use render::{
    ART_MAX_PAGE_BYTES, BarcodeLuma, MAX_TILED_PIXELS, PageArtMetrics, ReencodedWebp, barcode_luma,
};
pub use source::{ArchivePage, FileStamp, ImageSource, PageLocator};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Jpeg,
    Png,
}

use bytes::Bytes;
use cache::DiskCache;
use komga_archive::pdf::{self, Pdfium};
use queue::{Queue, Rendered, Reply, Work};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::{Mutex, Notify, OwnedSemaphorePermit, Semaphore, mpsc, oneshot};
use tokio::time::timeout;

const COVER_CAPACITY_WAIT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, thiserror::Error)]
pub enum ImageError {
    #[error("the source file no longer agrees with the catalog")]
    Changed,
    #[error("image source unavailable: {0}")]
    Source(String),
    #[error("image queue is busy")]
    Busy,
    #[error("unsupported image width, use 1–2048 pixels")]
    Width,
    #[error("image exceeds rendering size limit")]
    TooLarge,
    #[error("image renderer unavailable: {0}")]
    RendererUnavailable(String),
    #[error("image rendering failed: {0}")]
    Render(String),
}

impl From<pdf::Error> for ImageError {
    fn from(error: pdf::Error) -> Self {
        match error {
            pdf::Error::Unavailable | pdf::Error::Invalid => Self::Changed,
            pdf::Error::TooLarge => Self::TooLarge,
            pdf::Error::Timeout => Self::Busy,
            pdf::Error::Io(error) => error.into(),
        }
    }
}

impl From<io::Error> for ImageError {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::NotFound {
            Self::Changed
        } else if error.kind() == io::ErrorKind::FileTooLarge {
            Self::TooLarge
        } else {
            Self::Source(error.to_string())
        }
    }
}

#[derive(Clone)]
pub struct Imaging(Arc<Inner>);

struct Inner {
    cache: DiskCache,
    queue: Mutex<Queue>,
    queue_slot: Notify,
    page_queue_wait: Duration,
    raw_permits: Arc<Semaphore>,
    raw_permits_limit: usize,
    theme_image_slot: Arc<Semaphore>,
    heavy: HeavyWorkGate,
    pdfium: Pdfium,
    cache_hits: AtomicU64,
    cache_misses: AtomicU64,
}

impl Imaging {
    pub fn new(cache_dir: PathBuf, cache_max_bytes: u64, heavy: HeavyWorkGate) -> Self {
        Self::with_pdfium(
            cache_dir,
            cache_max_bytes,
            heavy,
            Pdfium::default(),
            Duration::from_millis(komga_core::config::WorkerConfig::default().image_queue_wait_ms),
        )
    }

    pub fn with_pdfium(
        cache_dir: PathBuf,
        cache_max_bytes: u64,
        heavy: HeavyWorkGate,
        pdfium: Pdfium,
        page_queue_wait: Duration,
    ) -> Self {
        Self::with_limits(
            cache_dir,
            cache_max_bytes,
            heavy,
            pdfium,
            page_queue_wait,
            4,
        )
    }

    pub fn with_limits(
        cache_dir: PathBuf,
        cache_max_bytes: u64,
        heavy: HeavyWorkGate,
        pdfium: Pdfium,
        page_queue_wait: Duration,
        raw_image_permits: usize,
    ) -> Self {
        let raw_permits_limit = raw_image_permits.max(1);
        Self(Arc::new(Inner {
            cache: DiskCache::new(cache_dir.join("images-v1"), cache_max_bytes),
            queue: Mutex::new(Queue::default()),
            queue_slot: Notify::new(),
            page_queue_wait,
            raw_permits: Arc::new(Semaphore::new(raw_permits_limit)),
            raw_permits_limit,
            theme_image_slot: Arc::new(Semaphore::new(1)),
            heavy,
            pdfium,
            cache_hits: AtomicU64::new(0),
            cache_misses: AtomicU64::new(0),
        }))
    }

    pub fn raw_image_permits(&self) -> usize {
        self.0.raw_permits_limit
    }

    pub async fn has_pending_image_requests(&self) -> bool {
        if self.0.raw_permits.available_permits() < self.0.raw_permits_limit {
            return true;
        }
        self.0.queue.lock().await.is_busy()
    }

    pub async fn analyze_page_art(
        &self,
        source: ImageSource,
    ) -> Result<PageArtMetrics, ImageError> {
        if source.size() > ART_MAX_PAGE_BYTES {
            return Err(ImageError::TooLarge);
        }
        let root = self.0.cache.root().to_path_buf();
        tokio::fs::create_dir_all(&root).await?;
        let permit = Arc::clone(self.0.heavy.semaphore())
            .acquire_owned()
            .await
            .map_err(|_| ImageError::Busy)?;
        let pdfium = self.0.pdfium.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            render::analyze_page_art(&root, &source, &pdfium)
        })
        .await
        .map_err(|error| ImageError::Render(error.to_string()))?
    }

    pub fn cache_stats(&self) -> (u64, u64) {
        (
            self.0.cache_hits.load(Ordering::Relaxed),
            self.0.cache_misses.load(Ordering::Relaxed),
        )
    }

    pub async fn cached_bytes(&self, key: &str) -> Option<Bytes> {
        self.cached(key).await
    }

    pub async fn luma_stddev_bytes(&self, data: Bytes) -> Result<f64, ImageError> {
        let root = self.0.cache.root().to_path_buf();
        tokio::fs::create_dir_all(&root).await?;
        let permit = Arc::clone(self.0.heavy.semaphore())
            .acquire_owned()
            .await
            .map_err(|_| ImageError::Busy)?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            render::luma_stddev_bytes(&root, &data)
        })
        .await
        .map_err(|error| ImageError::Render(error.to_string()))?
    }

    pub async fn pdf_page(
        &self,
        source: ImageSource,
        export: bool,
    ) -> Result<tokio::fs::File, ImageError> {
        Ok(tokio::fs::File::from_std(
            self.pdf_work(!export, move |pdfium| source.open_pdf(pdfium, export))
                .await?,
        ))
    }

    pub async fn pdf_png(&self, source: ImageSource) -> Result<Bytes, ImageError> {
        let root = self.0.cache.root().to_path_buf();
        tokio::fs::create_dir_all(&root).await?;
        self.pdf_work(true, move |pdfium| {
            render::thumbnail(&root, &source, None, Format::Png, pdfium)
        })
        .await
    }

    pub async fn resize_bounded(
        &self,
        data: Vec<u8>,
        max_edge: u32,
        format: Format,
    ) -> Result<Bytes, ImageError> {
        if !(1..=2048).contains(&max_edge) {
            return Err(ImageError::Width);
        }
        let root = self.0.cache.root().to_path_buf();
        tokio::fs::create_dir_all(&root).await?;
        let permit = Arc::clone(self.0.heavy.semaphore())
            .acquire_owned()
            .await
            .map_err(|_| ImageError::Busy)?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            render::thumbnail_bytes(&root, &data, max_edge, max_edge, format)
        })
        .await
        .map_err(|error| ImageError::Render(error.to_string()))?
    }

    /// Rebuilds a scrambled page from its tile map; see `render::compose_tiles`.
    pub async fn compose_tiles(
        &self,
        data: Vec<u8>,
        tiles: Vec<[u32; 6]>,
    ) -> Result<Bytes, ImageError> {
        let root = self.0.cache.root().to_path_buf();
        tokio::fs::create_dir_all(&root).await?;
        let permit = Arc::clone(self.0.heavy.semaphore())
            .acquire_owned()
            .await
            .map_err(|_| ImageError::Busy)?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            render::compose_tiles(&root, &data, &tiles)
        })
        .await
        .map_err(|error| ImageError::Render(error.to_string()))?
    }

    /// A static WebP no larger than `max_edge` on either side.
    pub async fn thumbnail_webp(&self, data: Vec<u8>, max_edge: u32) -> Result<Bytes, ImageError> {
        if !(1..=2048).contains(&max_edge) {
            return Err(ImageError::Width);
        }
        let root = self.0.cache.root().to_path_buf();
        tokio::fs::create_dir_all(&root).await?;
        let permit = Arc::clone(self.0.heavy.semaphore())
            .acquire_owned()
            .await
            .map_err(|_| ImageError::Busy)?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            render::thumbnail_webp_bytes(&root, &data, max_edge)
        })
        .await
        .map_err(|error| ImageError::Render(error.to_string()))?
    }

    /// Re-encode a theme/appearance background image into a static WebP (max edge 2560, metadata stripped).
    /// Globally serializes decoding to one image at a time (slot = 1) alongside the heavy work gate.
    pub async fn reencode_theme_webp(&self, data: Vec<u8>) -> Result<ReencodedWebp, ImageError> {
        let root = self.0.cache.root().to_path_buf();
        tokio::fs::create_dir_all(&root).await?;
        let slot_permit = Arc::clone(&self.0.theme_image_slot)
            .acquire_owned()
            .await
            .map_err(|_| ImageError::Busy)?;
        let heavy_permit = Arc::clone(self.0.heavy.semaphore())
            .acquire_owned()
            .await
            .map_err(|_| ImageError::Busy)?;
        tokio::task::spawn_blocking(move || {
            let _slot = slot_permit;
            let _heavy = heavy_permit;
            render::reencode_theme_webp(&root, &data)
        })
        .await
        .map_err(|error| ImageError::Render(error.to_string()))?
    }

    async fn pdf_work<T: Send + 'static>(
        &self,
        page: bool,
        work: impl FnOnce(&Pdfium) -> Result<T, ImageError> + Send + 'static,
    ) -> Result<T, ImageError> {
        let semaphore = self.0.heavy.semaphore();
        let permit = if page {
            self.wait_for_permit(semaphore).await?
        } else {
            Arc::clone(semaphore)
                .acquire_owned()
                .await
                .map_err(|_| ImageError::Busy)?
        };
        let pdfium = self.0.pdfium.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work(&pdfium)
        })
        .await
        .map_err(|error| ImageError::Render(error.to_string()))?
    }

    async fn wait_for_permit(
        &self,
        semaphore: &Arc<Semaphore>,
    ) -> Result<OwnedSemaphorePermit, ImageError> {
        timeout(
            self.0.page_queue_wait,
            Arc::clone(semaphore).acquire_owned(),
        )
        .await
        .map_err(|_| ImageError::Busy)?
        .map_err(|_| ImageError::Busy)
    }

    /// Opens and checks the entry before returning the bounded byte stream.
    pub async fn raw(
        &self,
        source: ImageSource,
    ) -> Result<mpsc::Receiver<Result<Bytes, ImageError>>, ImageError> {
        let permit = self.wait_for_permit(&self.0.raw_permits).await?;
        let (output, stream) = mpsc::channel(4);
        let (ready, opened) = oneshot::channel();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let mut ready = Some(ready);
            let result = source.read(|reader| {
                let sender = ready.take().expect("one source per stream");
                if sender.send(Ok(())).is_err() {
                    return Ok(());
                }
                copy_exact(reader, &mut StreamWriter(&output), source.size())
            });
            if let Some(ready) = ready {
                let _ = ready.send(result);
            } else if let Err(error) = result {
                let _ = output.blocking_send(Err(error));
            }
        });
        opened.await.map_err(|_| ImageError::Busy)??;
        Ok(stream)
    }

    pub async fn derived(
        &self,
        source: ImageSource,
        width: u32,
        priority: Priority,
    ) -> Result<Bytes, ImageError> {
        self.derived_as(source, width, priority, Format::Jpeg).await
    }

    pub async fn derived_as(
        &self,
        source: ImageSource,
        width: u32,
        priority: Priority,
        format: Format,
    ) -> Result<Bytes, ImageError> {
        self.derived_as_tracked(source, width, priority, format)
            .await
            .map(|(bytes, _)| bytes)
    }

    /// Returns rendered bytes plus `Some(luma_stddev)` only when a cover JPEG was
    /// freshly rendered (not served from the disk cache).
    pub async fn derived_as_tracked(
        &self,
        source: ImageSource,
        width: u32,
        priority: Priority,
        format: Format,
    ) -> Result<(Bytes, Option<f64>), ImageError> {
        if !(1..=2048).contains(&width) {
            return Err(ImageError::Width);
        }
        source.verify().await?;
        let key = source.key_as(Some(width), format);
        if format == Format::Jpeg
            && let Some(data) = self.cached(&key).await
        {
            self.0.cache_hits.fetch_add(1, Ordering::Relaxed);
            return Ok((data, None));
        }
        self.0.cache_misses.fetch_add(1, Ordering::Relaxed);
        let enqueue = async {
            loop {
                // Observe a freed slot even if it is signalled before we await it.
                let capacity = self.0.queue_slot.notified();
                let result = self.0.queue.lock().await.enqueue(
                    key.clone(),
                    source.clone(),
                    width,
                    priority,
                    format,
                );
                match result {
                    Ok((wait, start_worker)) => {
                        if start_worker {
                            let worker = self.clone();
                            tokio::spawn(async move { worker.drain().await });
                        }
                        return Ok(wait);
                    }
                    Err(ImageError::Busy) => capacity.await,
                    Err(error) => return Err(error),
                }
            }
        };
        let mut wait = if priority == Priority::Cover {
            timeout(COVER_CAPACITY_WAIT, enqueue)
                .await
                .map_err(|_| ImageError::Busy)??
        } else {
            timeout(self.0.page_queue_wait, async {
                let mut wait = enqueue.await?;
                wait.wait_for(|reply| !matches!(reply, Reply::Pending))
                    .await
                    .map_err(|_| ImageError::Busy)?;
                Ok::<_, ImageError>(wait)
            })
            .await
            .map_err(|_| ImageError::Busy)??
        };
        let reply = wait
            .wait_for(|reply| matches!(reply, Reply::Finished(_)))
            .await
            .map_err(|_| ImageError::Busy)?;
        match &*reply {
            Reply::Finished(Ok(rendered)) => Ok((rendered.bytes.clone(), rendered.luma_stddev)),
            Reply::Finished(Err(error)) => Err(error.clone()),
            _ => unreachable!("waiting for a finished render"),
        }
    }

    pub async fn regenerate_cover(
        &self,
        source: ImageSource,
        width: u32,
        for_bigger_result_only: bool,
        original_width: Option<u32>,
    ) -> Result<bool, ImageError> {
        self.regenerate_cover_tracked(source, width, for_bigger_result_only, original_width)
            .await
            .map(|(changed, _)| changed)
    }

    pub async fn regenerate_cover_tracked(
        &self,
        source: ImageSource,
        width: u32,
        for_bigger_result_only: bool,
        original_width: Option<u32>,
    ) -> Result<(bool, Option<f64>), ImageError> {
        if for_bigger_result_only {
            let desired = original_width.unwrap_or(width).min(width);
            for previous in [300, 480, 600, 900, 1200] {
                if previous >= desired && self.cached(&source.key(Some(previous))).await.is_some() {
                    return Ok((false, None));
                }
            }
        } else if let Err(error) = self.0.cache.discard(&source.key(Some(width))).await {
            tracing::warn!(%error, "could not invalidate cached book poster");
        }
        let (_, stddev) = self
            .derived_as_tracked(source, width, Priority::Cover, Format::Jpeg)
            .await?;
        Ok((true, stddev))
    }

    pub async fn remove_cached_sources(&self, paths: &[String]) {
        if let Err(error) = self.0.cache.remove_sources(paths).await {
            tracing::warn!(%error, "could not remove library image cache entries");
        }
    }

    async fn cached(&self, key: &str) -> Option<Bytes> {
        match self.0.cache.get(key).await {
            Ok(data) => data,
            Err(error) => {
                tracing::warn!(%error, "image cache read failed");
                None
            }
        }
    }

    async fn drain(&self) {
        loop {
            if !self.0.queue.lock().await.has_work() {
                self.0.queue_slot.notify_waiters();
                return;
            }
            // Do not pick the next job until scanner/renderer capacity is available.
            // A cover arriving while the gate is occupied can still go first.
            let permit = Arc::clone(self.0.heavy.semaphore())
                .acquire_owned()
                .await
                .expect("the shared heavy work gate is never closed");
            let next = self.0.queue.lock().await.pop();
            self.0.queue_slot.notify_waiters();
            let Some(work) = next else {
                continue;
            };
            let result = self.generate(&work, permit).await;
            work.reply.send_replace(Reply::Finished(result));
            self.0.queue.lock().await.finished();
        }
    }

    async fn generate(
        &self,
        work: &Work,
        permit: tokio::sync::OwnedSemaphorePermit,
    ) -> Result<Rendered, ImageError> {
        if work.format == Format::Jpeg
            && let Some(data) = self.cached(&work.key).await
        {
            return Ok(Rendered {
                bytes: data,
                luma_stddev: None,
            });
        }
        let root = self.0.cache.root().to_path_buf();
        tokio::fs::create_dir_all(&root).await?;
        let source = work.source.clone();
        let width = work.width;
        let format = work.format;
        let check_blank = work.priority == Priority::Cover && format == Format::Jpeg;
        let pdfium = self.0.pdfium.clone();
        let (bytes, luma_stddev) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let bytes = render::thumbnail(&root, &source, Some(width), format, &pdfium)?;
            let luma_stddev = if check_blank {
                match render::luma_stddev_bytes(&root, &bytes) {
                    Ok(stddev) => Some(stddev),
                    Err(error) => {
                        tracing::warn!(%error, "blank poster luma check failed");
                        None
                    }
                }
            } else {
                None
            };
            Ok::<_, ImageError>((bytes, luma_stddev))
        })
        .await
        .map_err(|error| ImageError::Render(error.to_string()))??;
        work.source.verify().await?;
        if format == Format::Jpeg
            && let Err(error) = self
                .0
                .cache
                .put(&work.key, &bytes, work.source.path())
                .await
        {
            tracing::warn!(%error, "image cache write failed");
        }
        Ok(Rendered { bytes, luma_stddev })
    }
}

struct StreamWriter<'a>(&'a mpsc::Sender<Result<Bytes, ImageError>>);

impl Write for StreamWriter<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0
            .blocking_send(Ok(Bytes::copy_from_slice(data)))
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn copy_exact(reader: &mut dyn Read, output: &mut dyn Write, bytes: u64) -> Result<(), ImageError> {
    if io::copy(&mut reader.take(bytes.saturating_add(1)), output)? != bytes {
        return Err(ImageError::Changed);
    }
    Ok(())
}
