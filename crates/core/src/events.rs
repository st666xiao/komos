//! Process-local delivery of committed catalog and account events.

use crate::AuthUser;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};

pub const CAPACITY: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Added,
    Changed,
    Deleted,
}

enum Audience {
    Everyone,
    Admin,
    Library(String),
    User(String),
    ExpiredUser {
        user: String,
        session: Option<String>,
    },
}

pub struct Event {
    pub name: &'static str,
    pub data: Value,
    audience: Audience,
}

impl Event {
    fn new(name: &'static str, data: Value, audience: Audience) -> Self {
        Self {
            name,
            data,
            audience,
        }
    }

    pub fn library(change: Change, library: &str) -> Self {
        Self::new(
            match change {
                Change::Added => "LibraryAdded",
                Change::Changed => "LibraryChanged",
                Change::Deleted => "LibraryDeleted",
            },
            json!({"libraryId": library}),
            Audience::Library(library.into()),
        )
    }

    pub fn series(change: Change, series: &str, library: &str) -> Self {
        Self::new(
            match change {
                Change::Added => "SeriesAdded",
                Change::Changed => "SeriesChanged",
                Change::Deleted => "SeriesDeleted",
            },
            json!({"seriesId": series, "libraryId": library}),
            Audience::Library(library.into()),
        )
    }

    pub fn book(change: Change, book: &str, series: &str, library: &str) -> Self {
        Self::new(
            match change {
                Change::Added => "BookAdded",
                Change::Changed => "BookChanged",
                Change::Deleted => "BookDeleted",
            },
            json!({"bookId": book, "seriesId": series, "libraryId": library}),
            Audience::Library(library.into()),
        )
    }

    pub fn book_imported(
        book: Option<&str>,
        source: &str,
        success: bool,
        message: Option<&str>,
    ) -> Self {
        Self::new(
            "BookImported",
            json!({"bookId": book, "sourceFile": source, "success": success, "message": message}),
            Audience::Admin,
        )
    }

    pub fn group(change: Change, collection: bool, id: &str, members: &[String]) -> Self {
        let (name, data) = if collection {
            (
                match change {
                    Change::Added => "CollectionAdded",
                    Change::Changed => "CollectionChanged",
                    Change::Deleted => "CollectionDeleted",
                },
                json!({"collectionId": id, "seriesIds": members}),
            )
        } else {
            (
                match change {
                    Change::Added => "ReadListAdded",
                    Change::Changed => "ReadListChanged",
                    Change::Deleted => "ReadListDeleted",
                },
                json!({"readListId": id, "bookIds": members}),
            )
        };
        Self::new(name, data, Audience::Everyone)
    }

    pub fn progress(book: &str, user: &str, deleted: bool) -> Self {
        Self::new(
            if deleted {
                "ReadProgressDeleted"
            } else {
                "ReadProgressChanged"
            },
            json!({"bookId": book, "userId": user}),
            Audience::User(user.into()),
        )
    }

    pub fn series_progress(series: &str, user: &str, deleted: bool) -> Self {
        Self::new(
            if deleted {
                "ReadProgressSeriesDeleted"
            } else {
                "ReadProgressSeriesChanged"
            },
            json!({"seriesId": series, "userId": user}),
            Audience::User(user.into()),
        )
    }

    pub fn book_thumbnail(book: &str, series: &str, selected: bool, deleted: bool) -> Self {
        Self::new(
            if deleted {
                "ThumbnailBookDeleted"
            } else {
                "ThumbnailBookAdded"
            },
            json!({"bookId": book, "seriesId": series, "selected": selected}),
            Audience::Everyone,
        )
    }

    pub fn series_thumbnail(series: &str, selected: bool, deleted: bool) -> Self {
        Self::new(
            if deleted {
                "ThumbnailSeriesDeleted"
            } else {
                "ThumbnailSeriesAdded"
            },
            json!({"seriesId": series, "selected": selected}),
            Audience::Everyone,
        )
    }

    pub fn group_thumbnail(collection: bool, id: &str, selected: bool, deleted: bool) -> Self {
        let (name, data) = if collection {
            (
                if deleted {
                    "ThumbnailSeriesCollectionDeleted"
                } else {
                    "ThumbnailSeriesCollectionAdded"
                },
                json!({"collectionId": id, "selected": selected}),
            )
        } else {
            (
                if deleted {
                    "ThumbnailReadListDeleted"
                } else {
                    "ThumbnailReadListAdded"
                },
                json!({"readListId": id, "selected": selected}),
            )
        };
        Self::new(name, data, Audience::Everyone)
    }

    pub fn session_expired(user: &str, session: Option<&str>) -> Self {
        Self::new(
            "SessionExpired",
            json!({"userId": user}),
            Audience::ExpiredUser {
                user: user.into(),
                session: session.map(str::to_owned),
            },
        )
    }

    /// `progress` is null once the scan has ended.
    pub fn library_scan(library: &str, progress: Option<ScanProgress>) -> Self {
        Self::new(
            "LibraryScanProgress",
            json!({"libraryId": library, "progress": progress.map(ScanProgress::json)}),
            Audience::Admin,
        )
    }

    pub fn task_queue(counts: BTreeMap<&'static str, i64>) -> Self {
        let count: i64 = counts.values().sum();
        Self::new(
            "TaskQueueStatus",
            json!({"count": count, "countByType": counts}),
            Audience::Admin,
        )
    }

    pub fn novel_books_updated(user_id: &str, data: Value) -> Self {
        Self::new("NovelBooksUpdated", data, Audience::User(user_id.into()))
    }

    pub fn novel_verification_required(data: Value) -> Self {
        Self::new("NovelVerificationRequired", data, Audience::Everyone)
    }

    pub fn novel_source_test_progress(data: Value) -> Self {
        Self::new("NovelSourceTestProgress", data, Audience::Admin)
    }

    fn visible_to(&self, client: &Client) -> bool {
        let user = &client.user;
        match &self.audience {
            Audience::Everyone => true,
            Audience::Admin => user.is_admin(),
            Audience::Library(id) => {
                user.is_admin() || user.shared_all_libraries || user.shared_library_ids.contains(id)
            }
            Audience::User(id) => id == &user.id,
            Audience::ExpiredUser { user: id, session } => {
                id == &user.id
                    && session
                        .as_ref()
                        .is_none_or(|hash| client.session.as_ref() == Some(hash))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanProgress {
    /// Walking the folders; the total is not known yet.
    Discovering {
        found: u64,
    },
    Processing {
        done: u64,
        total: u64,
    },
}

impl ScanProgress {
    pub fn json(self) -> Value {
        match self {
            Self::Discovering { found } => {
                json!({"phase": "DISCOVERING", "done": found, "total": null})
            }
            Self::Processing { done, total } => {
                json!({"phase": "PROCESSING", "done": done, "total": total})
            }
        }
    }
}

#[derive(Clone, Default)]
pub struct EventBus(Arc<Mutex<Registry>>);

impl std::fmt::Debug for EventBus {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("EventBus").finish_non_exhaustive()
    }
}

#[derive(Default)]
struct Registry {
    next_id: u64,
    stopped: bool,
    clients: HashMap<u64, Client>,
}

struct Client {
    user: AuthUser,
    session: Option<String>,
    queue: mpsc::Sender<Arc<Event>>,
    close: oneshot::Sender<Arc<Event>>,
}

pub struct Subscription {
    bus: EventBus,
    id: u64,
    queue: mpsc::Receiver<Arc<Event>>,
    close: oneshot::Receiver<Arc<Event>>,
    ended: bool,
}

impl EventBus {
    pub fn subscribe(&self, user: AuthUser, session: Option<String>) -> Option<Subscription> {
        let mut registry = self.0.lock().expect("event registry");
        if registry.stopped {
            return None;
        }
        let (send, queue) = mpsc::channel(CAPACITY);
        let (notify, close) = oneshot::channel();
        let id = registry.next_id;
        registry.next_id += 1;
        registry.clients.insert(
            id,
            Client {
                user,
                session,
                queue: send,
                close: notify,
            },
        );
        Some(Subscription {
            bus: self.clone(),
            id,
            queue,
            close,
            ended: false,
        })
    }

    /// Call only after the operation's database transaction has committed.
    pub fn publish(&self, event: Event) {
        let event = Arc::new(event);
        let mut registry = self.0.lock().expect("event registry");
        if matches!(event.audience, Audience::ExpiredUser { .. }) {
            let expired: Vec<_> = registry
                .clients
                .iter()
                .filter(|(_, client)| event.visible_to(client))
                .map(|(&id, _)| id)
                .collect();
            for id in expired {
                if let Some(client) = registry.clients.remove(&id) {
                    let _ = client.close.send(event.clone());
                }
            }
            return;
        }
        registry.clients.retain(|id, client| {
            if !event.visible_to(client) {
                return true;
            }
            match client.queue.try_send(event.clone()) {
                Ok(()) => true,
                Err(mpsc::error::TrySendError::Closed(_)) => false,
                Err(mpsc::error::TrySendError::Full(_)) => {
                    tracing::warn!(connection_id = id, "disconnecting slow SSE client");
                    false
                }
            }
        });
    }

    pub fn publish_all(&self, events: impl IntoIterator<Item = Event>) {
        for event in events {
            self.publish(event);
        }
    }

    pub fn has_subscribers(&self) -> bool {
        !self.0.lock().expect("event registry").clients.is_empty()
    }

    pub fn shutdown(&self) {
        let mut registry = self.0.lock().expect("event registry");
        registry.stopped = true;
        registry.clients.clear();
    }
}

impl Subscription {
    pub async fn recv(&mut self) -> Option<Arc<Event>> {
        if self.ended {
            return None;
        }
        tokio::select! {
            biased;
            closed = &mut self.close => {
                self.ended = true;
                closed.ok()
            }
            event = self.queue.recv() => event,
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.bus
            .0
            .lock()
            .expect("event registry")
            .clients
            .remove(&self.id);
    }
}
