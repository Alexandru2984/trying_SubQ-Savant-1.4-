//! Background query shared by the workspaces that read the history database.
//!
//! The query runs on a worker thread against a read-only connection; the GUI
//! only renders finished results. A newer request cancels the previous one and
//! drops its channel, so a late result can never replace a newer one.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use hardwarescope::model::unix_millis as now_ms;

/// Age after which displayed data is marked stale.
const STALE_AFTER_MS: u64 = 60_000;

/// Visible state of one workspace query.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum QueryState {
    #[default]
    Idle,
    Loading,
    Ready,
    Empty,
    Failed(String),
}

/// What changed since the last poll.
pub enum Polled<T> {
    Unchanged,
    /// The state now holds the error.
    Failed,
    Loaded(T),
}

pub struct Query<T> {
    pub state: QueryState,
    loaded_at_ms: u64,
    pending: Option<Receiver<Result<T, String>>>,
    cancel: Option<Arc<AtomicBool>>,
    database: Option<PathBuf>,
}

impl<T> Default for Query<T> {
    fn default() -> Self {
        Self {
            state: QueryState::Idle,
            loaded_at_ms: 0,
            pending: None,
            cancel: None,
            database: None,
        }
    }
}

impl<T: Send + 'static> Query<T> {
    /// Run `load` on a worker thread. A repeated request for the same database
    /// is ignored while its result is loading or shown.
    pub fn request(
        &mut self,
        database: PathBuf,
        load: impl FnOnce(&Path, &AtomicBool) -> Result<T, String> + Send + 'static,
    ) {
        if self.database.as_ref() == Some(&database)
            && matches!(self.state, QueryState::Loading | QueryState::Ready)
        {
            return;
        }
        self.cancel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(Arc::clone(&cancel));
        let (sender, receiver) = channel();
        self.pending = Some(receiver);
        self.state = QueryState::Loading;
        self.database = Some(database.clone());
        std::thread::spawn(move || {
            // The receiver is gone when a newer request replaced this one.
            let _ = sender.send(load(&database, &cancel));
        });
    }

    /// Run the query again for the last requested database.
    pub fn refresh(
        &mut self,
        load: impl FnOnce(&Path, &AtomicBool) -> Result<T, String> + Send + 'static,
    ) {
        self.state = QueryState::Idle;
        if let Some(database) = self.database.clone() {
            self.request(database, load);
        }
    }

    pub fn cancel(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::SeqCst);
        }
        self.pending = None;
        self.state = QueryState::Idle;
    }

    /// Take a finished result; `is_empty` decides between `Empty` and `Ready`.
    pub fn poll(&mut self, is_empty: impl FnOnce(&T) -> bool) -> Polled<T> {
        let Some(receiver) = &self.pending else {
            return Polled::Unchanged;
        };
        let result = match receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return Polled::Unchanged,
            Err(TryRecvError::Disconnected) => Err("the query worker exited".to_string()),
        };
        self.pending = None;
        match result {
            Ok(data) => {
                self.loaded_at_ms = now_ms();
                self.state = if is_empty(&data) {
                    QueryState::Empty
                } else {
                    QueryState::Ready
                };
                Polled::Loaded(data)
            }
            Err(error) => {
                self.state = QueryState::Failed(error);
                Polled::Failed
            }
        }
    }

    pub fn is_stale(&self) -> bool {
        self.state == QueryState::Ready
            && now_ms().saturating_sub(self.loaded_at_ms) > STALE_AFTER_MS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn finish(query: &mut Query<u32>) -> Option<u32> {
        for _ in 0..400 {
            match query.poll(|value| *value == 0) {
                Polled::Loaded(value) => return Some(value),
                Polled::Failed => return None,
                Polled::Unchanged => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        panic!("the query did not finish");
    }

    #[test]
    fn a_newer_request_replaces_a_running_one() {
        let mut query = Query::<u32>::default();
        let (release, blocked) = channel::<()>();
        query.request("a".into(), move |_, cancel| {
            let _ = blocked.recv();
            assert!(cancel.load(Ordering::SeqCst), "the old query is cancelled");
            Ok(1)
        });
        query.request("b".into(), |path, _| {
            assert_eq!(path, Path::new("b"));
            Ok(2)
        });
        release.send(()).unwrap();
        assert_eq!(finish(&mut query), Some(2));
        assert_eq!(query.state, QueryState::Ready);
        assert!(matches!(query.poll(|_| false), Polled::Unchanged));
    }

    #[test]
    fn repeated_requests_are_ignored_until_refreshed() {
        let mut query = Query::<u32>::default();
        query.request("a".into(), |_, _| Ok(1));
        query.request("a".into(), |_, _| Ok(2));
        assert_eq!(finish(&mut query), Some(1));
        query.refresh(|_, _| Ok(0));
        assert_eq!(finish(&mut query), Some(0));
        assert_eq!(query.state, QueryState::Empty);
    }

    #[test]
    fn errors_and_dead_workers_are_reported() {
        let mut query = Query::<u32>::default();
        query.request("a".into(), |_, _| Err("no database".into()));
        assert_eq!(finish(&mut query), None);
        assert_eq!(query.state, QueryState::Failed("no database".into()));
        query.request("a".into(), |_, _| panic!("expected by this test"));
        assert_eq!(finish(&mut query), None);
        assert!(matches!(query.state, QueryState::Failed(_)));
        assert!(!query.is_stale());
    }

    #[test]
    fn a_cancelled_query_returns_to_idle() {
        let mut query = Query::<u32>::default();
        query.request("a".into(), |_, _| Ok(1));
        query.cancel();
        assert_eq!(query.state, QueryState::Idle);
        assert!(matches!(query.poll(|_| false), Polled::Unchanged));
    }
}
