use crate::{Format, ImageError, ImageSource};
use bytes::Bytes;
use std::collections::VecDeque;
use tokio::sync::watch;

const MAX_PENDING: usize = 64;
const MAX_CONSECUTIVE_COVERS: u8 = 4;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Priority {
    PageThumbnail,
    ReadingPage,
    Cover,
}

#[derive(Clone)]
pub(crate) struct Rendered {
    pub bytes: Bytes,
    pub luma_stddev: Option<f64>,
}

#[derive(Clone)]
pub(crate) enum Reply {
    Pending,
    Running,
    Finished(Result<Rendered, ImageError>),
}

pub(crate) struct Work {
    pub key: String,
    pub source: ImageSource,
    pub width: u32,
    pub priority: Priority,
    reading_requested: bool,
    pub format: Format,
    pub reply: watch::Sender<Reply>,
}

#[derive(Default)]
pub(crate) struct Queue {
    pending: VecDeque<Work>,
    active: Option<(String, watch::Sender<Reply>)>,
    running: bool,
    consecutive_covers: u8,
}

impl Queue {
    pub fn enqueue(
        &mut self,
        key: String,
        source: ImageSource,
        width: u32,
        priority: Priority,
        format: Format,
    ) -> Result<(watch::Receiver<Reply>, bool), ImageError> {
        if let Some((current, result)) = &self.active
            && *current == key
        {
            return Ok((result.subscribe(), false));
        }
        if let Some(work) = self.pending.iter_mut().find(|work| work.key == key) {
            work.priority = work.priority.max(priority);
            work.reading_requested |= priority == Priority::ReadingPage;
            return Ok((work.reply.subscribe(), false));
        }
        self.pending.retain(|work| work.reply.receiver_count() > 0);
        // Reserve capacity for covers during a thumbnail burst, and one slot
        // for an active reader even when the rest of the queue is all covers.
        let limit = match priority {
            Priority::PageThumbnail => MAX_PENDING - 4,
            Priority::Cover => MAX_PENDING - 1,
            Priority::ReadingPage => MAX_PENDING,
        };
        if self.pending.len() >= limit {
            return Err(ImageError::Busy);
        }
        let (reply, receiver) = watch::channel(Reply::Pending);
        self.pending.push_back(Work {
            key,
            source,
            width,
            priority,
            reading_requested: priority == Priority::ReadingPage,
            format,
            reply,
        });
        let start_worker = !std::mem::replace(&mut self.running, true);
        Ok((receiver, start_worker))
    }

    pub fn has_work(&mut self) -> bool {
        self.pending.retain(|work| work.reply.receiver_count() > 0);
        if self.pending.is_empty() {
            self.running = false;
            return false;
        }
        true
    }

    pub fn pop(&mut self) -> Option<Work> {
        let favor_reader = self.consecutive_covers >= MAX_CONSECUTIVE_COVERS;
        let (index, _) = self
            .pending
            .iter()
            .enumerate()
            .filter(|(_, work)| work.reply.receiver_count() > 0)
            .max_by_key(|(index, work)| {
                let reading_turn = favor_reader && work.reading_requested;
                // Coalesced reading requests share the same FIFO on a reading turn.
                (
                    reading_turn,
                    (!reading_turn).then_some(work.priority),
                    std::cmp::Reverse(*index),
                )
            })?;
        let work = self.pending.remove(index)?;
        if work.priority == Priority::Cover && !(favor_reader && work.reading_requested) {
            self.consecutive_covers = (self.consecutive_covers + 1).min(MAX_CONSECUTIVE_COVERS);
        } else {
            self.consecutive_covers = 0;
        }
        self.active = Some((work.key.clone(), work.reply.clone()));
        work.reply.send_replace(Reply::Running);
        Some(work)
    }

    pub fn finished(&mut self) {
        self.active = None;
    }

    pub fn is_busy(&self) -> bool {
        self.active.is_some()
            || self
                .pending
                .iter()
                .any(|work| work.reply.receiver_count() > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FileStamp, HeavyWorkGate, Imaging};
    use std::time::Duration;

    #[test]
    fn reading_page_has_capacity_and_runs_after_four_covers() {
        let source = ImageSource::sidecar(
            "fixture.png".into(),
            FileStamp {
                size: 1,
                modified_ms: 0,
            },
            "image/png".into(),
        );
        let mut queue = Queue::default();
        let mut waits = fill_with_covers(&mut queue, &source);
        waits.push(
            queue
                .enqueue(
                    "page".into(),
                    source,
                    300,
                    Priority::ReadingPage,
                    Format::Jpeg,
                )
                .unwrap()
                .0,
        );
        for id in 0..4 {
            assert_eq!(queue.pop().unwrap().key, format!("cover-{id}"));
            queue.finished();
        }
        assert_eq!(queue.pop().unwrap().key, "page");
        queue.finished();
        assert_eq!(queue.pop().unwrap().key, "cover-4");
    }

    #[tokio::test]
    async fn cover_waits_for_capacity_and_resumes_when_a_slot_opens() {
        let (_temp, imaging, source) = cover_fixture();
        let mut queue = imaging.0.queue.lock().await;
        let _waiting = fill_with_covers(&mut queue, &source);
        drop(queue);
        let key = source.key_as(Some(300), Format::Jpeg);
        let mut request = std::pin::pin!(imaging.derived(source, 300, Priority::Cover));
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut request)
                .await
                .is_err()
        );
        let mut queue = imaging.0.queue.lock().await;
        assert!(queue.pending.iter().all(|work| work.key != key));
        queue.pop().unwrap();
        queue.finished();
        drop(queue);
        imaging.0.queue_slot.notify_waiters();

        // The seeded queue owns the worker flag. Complete this request without libvips.
        let complete = async {
            loop {
                if let Some(work) = imaging
                    .0
                    .queue
                    .lock()
                    .await
                    .pending
                    .iter()
                    .find(|work| work.key == key)
                {
                    work.reply.send_replace(Reply::Finished(Ok(Rendered {
                        bytes: Bytes::from_static(b"cover"),
                        luma_stddev: None,
                    })));
                    break;
                }
                tokio::task::yield_now().await;
            }
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(request, complete)
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap().as_ref(), b"cover");
    }

    #[tokio::test]
    async fn cover_capacity_wait_times_out_as_busy() {
        let (_temp, imaging, source) = cover_fixture();
        let mut queue = imaging.0.queue.lock().await;
        let _waiting = fill_with_covers(&mut queue, &source);
        drop(queue);
        let started = std::time::Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(12),
            imaging.derived(source, 300, Priority::Cover),
        )
        .await
        .unwrap();
        assert!(matches!(result, Err(ImageError::Busy)));
        assert!(started.elapsed() >= Duration::from_secs(10));
    }

    fn cover_fixture() -> (tempfile::TempDir, Imaging, ImageSource) {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("fixture.png");
        std::fs::write(&path, b"fixture").unwrap();
        let stamp = FileStamp::observed(&std::fs::metadata(&path).unwrap()).unwrap();
        let source = ImageSource::sidecar(path, stamp, "image/png".into());
        let imaging = Imaging::new(temp.path().join("cache"), 0, HeavyWorkGate::new(1));
        (temp, imaging, source)
    }

    fn fill_with_covers(queue: &mut Queue, source: &ImageSource) -> Vec<watch::Receiver<Reply>> {
        (0..MAX_PENDING - 1)
            .map(|id| {
                queue
                    .enqueue(
                        format!("cover-{id}"),
                        source.clone(),
                        300,
                        Priority::Cover,
                        Format::Jpeg,
                    )
                    .unwrap()
                    .0
            })
            .collect()
    }

    #[tokio::test]
    #[ignore = "requires the actual libvips shared library"]
    async fn render_worker_completes_cover_before_twenty_waiting_thumbnails() {
        use crate::{HeavyWorkGate, Imaging};
        use std::time::Duration;

        let temp = tempfile::tempdir().unwrap();
        let gate = HeavyWorkGate::new(1);
        let blocked = gate.semaphore().acquire().await.unwrap();
        let imaging = Imaging::new(temp.path().join("cache"), 0, gate.clone());
        let (complete, mut done) = tokio::sync::mpsc::channel(21);
        for id in 0..21 {
            let path = temp.path().join(format!("{id}.png"));
            std::fs::write(
                &path,
                hex::decode(concat!(
                    "89504e470d0a1a0a0000000d49484452000000010000000108000000003a7e9b55",
                    "0000000a49444154789c636000000002000148afa4710000000049454e44ae426082"
                ))
                .unwrap(),
            )
            .unwrap();
            let source = ImageSource::sidecar(
                path.clone(),
                FileStamp::observed(&std::fs::metadata(path).unwrap()).unwrap(),
                "image/png".into(),
            );
            let priority = if id == 20 {
                Priority::Cover
            } else {
                Priority::PageThumbnail
            };
            let service = imaging.clone();
            let complete = complete.clone();
            tokio::spawn(async move {
                let result = service.derived(source, 300, priority).await;
                complete.send((id, result)).await.unwrap();
            });
        }
        drop(complete);
        tokio::time::timeout(Duration::from_secs(5), async {
            while imaging.0.queue.lock().await.pending.len() != 21 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap();
        drop(blocked);
        tokio::time::timeout(Duration::from_secs(10), async {
            let (first, jpeg) = done.recv().await.unwrap();
            assert_eq!(first, 20);
            assert!(jpeg.unwrap().starts_with(&[0xff, 0xd8]));
            let mut count = 1;
            while let Some((_, jpeg)) = done.recv().await {
                assert!(jpeg.unwrap().starts_with(&[0xff, 0xd8]));
                count += 1;
            }
            assert_eq!(count, 21);
        })
        .await
        .unwrap();
    }

    #[test]
    fn cover_overtakes_twenty_queued_thumbnails_and_preserves_fifo() {
        let source = ImageSource::sidecar(
            "fixture.png".into(),
            FileStamp {
                size: 1,
                modified_ms: 0,
            },
            "image/png".into(),
        );
        let mut queue = Queue::default();
        let mut waits = Vec::new();
        for page in 0..20 {
            let (wait, starts) = queue
                .enqueue(
                    page.to_string(),
                    source.clone(),
                    300,
                    Priority::PageThumbnail,
                    Format::Jpeg,
                )
                .unwrap();
            waits.push(wait);
            assert_eq!(starts, page == 0);
        }
        waits.push(
            queue
                .enqueue(
                    "cover".into(),
                    source.clone(),
                    480,
                    Priority::Cover,
                    Format::Jpeg,
                )
                .unwrap()
                .0,
        );
        waits.push(
            queue
                .enqueue("5".into(), source, 300, Priority::ReadingPage, Format::Jpeg)
                .unwrap()
                .0,
        );
        assert_eq!(queue.pop().unwrap().key, "cover");
        assert_eq!(queue.pop().unwrap().key, "5");
        for page in (0..20).filter(|&page| page != 5) {
            assert_eq!(queue.pop().unwrap().key, page.to_string());
        }
        assert!(!queue.has_work());
    }
}
