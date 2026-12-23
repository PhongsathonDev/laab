//! Shared app state and the events pushed to the frontend.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::events::EventBus;
use crate::line::Line;
use crate::model::Session;
use crate::notify::Focus;
use crate::paths::Paths;
use crate::store::Store;

pub use crate::now_ms;

pub struct AppState {
    pub events: EventBus,
    pub paths: Paths,
    pub demo: bool,
    pub launched_ms: f64,
    store: Mutex<Store>,
    session: Mutex<Session>,
    pub line: tokio::sync::RwLock<Option<Arc<Line>>>,
    /// The chat the main window shows, and whether the app is in front.
    pub focus: Mutex<Focus>,
    pub notified: Mutex<HashSet<String>>,
    /// Members are loaded at most once per chat per run unless forced.
    pub members_loaded: Mutex<HashMap<String, f64>>,
    /// What the photo/video viewer window shows: `{ items, index }`.
    pub viewer: Mutex<serde_json::Value>,
    /// Files dragged onto a chat, which dropped media loading may show.
    pub dropped: Mutex<HashSet<std::path::PathBuf>>,
    /// The last events loaded for each calendar window (a chat id, or `all`)
    /// and when, so a window opens on them while it loads fresh ones.
    pub calendars: Mutex<HashMap<String, (f64, crate::actions::AllCalendars)>>,
    /// Sequence counter and abort handle for the active login attempt.
    login_attempt: Mutex<(u64, Option<tokio::task::AbortHandle>)>,
}

impl AppState {
    pub fn new(events: EventBus, paths: Paths, demo: bool, store: Store) -> Arc<Self> {
        Arc::new(Self {
            events,
            paths,
            demo,
            launched_ms: now_ms(),
            store: Mutex::new(store),
            session: Mutex::new(Session {
                state: "starting".into(),
                ..Default::default()
            }),
            line: tokio::sync::RwLock::new(None),
            focus: Mutex::new(Focus {
                chat: None,
                active: true,
            }),
            notified: Mutex::new(HashSet::new()),
            members_loaded: Mutex::new(HashMap::new()),
            viewer: Mutex::new(serde_json::Value::Null),
            dropped: Mutex::default(),
            calendars: Mutex::new(HashMap::new()),
            login_attempt: Mutex::new((0, None)),
        })
    }

    /// Begins a new login attempt, aborting any previous in-flight login task.
    pub fn begin_login_attempt(&self) -> u64 {
        let mut guard = self.login_attempt.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(handle) = guard.1.take() {
            handle.abort();
        }
        guard.0 = guard.0.wrapping_add(1);
        guard.0
    }

    /// Registers the abort handle for `attempt_id` if it is still active.
    /// If superseded already, aborts `handle` immediately.
    pub fn set_login_abort_handle(&self, attempt_id: u64, handle: tokio::task::AbortHandle) {
        let mut guard = self.login_attempt.lock().unwrap_or_else(|e| e.into_inner());
        if guard.0 == attempt_id {
            guard.1 = Some(handle);
        } else {
            handle.abort();
        }
    }

    /// Returns `true` if `attempt_id` is still the active login attempt.
    pub fn is_login_attempt_current(&self, attempt_id: u64) -> bool {
        let guard = self.login_attempt.lock().unwrap_or_else(|e| e.into_inner());
        guard.0 == attempt_id
    }

    /// Clears the abort handle for `attempt_id` if it is still active.
    pub fn finish_login_attempt(&self, attempt_id: u64) {
        let mut guard = self.login_attempt.lock().unwrap_or_else(|e| e.into_inner());
        if guard.0 == attempt_id {
            guard.1.take();
        }
    }

    /// Cancels any in-flight login attempt so subsequent callbacks are ignored.
    /// Returns `true` if an active attempt was cancelled.
    pub fn cancel_login_attempt(&self) -> bool {
        let mut guard = self.login_attempt.lock().unwrap_or_else(|e| e.into_inner());
        guard.0 = guard.0.wrapping_add(1);
        if let Some(handle) = guard.1.take() {
            handle.abort();
            true
        } else {
            false
        }
    }

    pub fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn session(&self) -> Session {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn update_session(&self, f: impl FnOnce(&mut Session)) {
        let snapshot = {
            let mut s = self.session.lock().unwrap_or_else(|e| e.into_inner());
            f(&mut s);
            s.clone()
        };
        self.events.session(snapshot);
    }

    pub fn status(&self, text: impl Into<String>) {
        let text = text.into();
        self.update_session(|s| s.status = text);
    }

    pub async fn line(&self) -> Option<Arc<Line>> {
        self.line.read().await.clone()
    }

    pub fn my_mid(&self) -> String {
        self.session().profile.map(|p| p.mid).unwrap_or_default()
    }

    pub fn chats_changed(&self) {
        self.events.chats_changed();
    }

    pub fn bookmarks_changed(&self) {
        self.events.bookmarks_changed();
    }

    pub fn messages_changed(&self, chat_id: &str) {
        self.events.messages_changed(chat_id);
    }

    pub fn reads_changed(&self, chat_id: &str) {
        self.events.reads_changed(chat_id);
    }

    pub fn members_changed(&self, chat_id: &str) {
        self.events.members_changed(chat_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state() -> Arc<AppState> {
        let dir = std::env::temp_dir().join(format!("laab-state-test-{}", now_ms() as u64));
        let paths = Paths { root: dir };
        let store = Store::memory().unwrap();
        AppState::new(EventBus::default(), paths, true, store)
    }

    #[tokio::test]
    async fn login_attempts_supersede_and_cancel_prior_task() {
        let state = test_state();
        let a1 = state.begin_login_attempt();
        assert!(state.is_login_attempt_current(a1));

        let t1 = tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });
        let t1_abort = t1.abort_handle();
        state.set_login_abort_handle(a1, t1_abort);

        let a2 = state.begin_login_attempt();
        assert_ne!(a1, a2);
        assert!(!state.is_login_attempt_current(a1));
        assert!(state.is_login_attempt_current(a2));
        assert!(t1.await.unwrap_err().is_cancelled());

        let stale = tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });
        state.set_login_abort_handle(a1, stale.abort_handle());
        assert!(stale.await.unwrap_err().is_cancelled());

        assert!(!state.cancel_login_attempt());
        assert!(!state.is_login_attempt_current(a2));

        let a3 = state.begin_login_attempt();
        let t3 = tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });
        state.set_login_abort_handle(a3, t3.abort_handle());
        assert!(state.cancel_login_attempt());
        assert!(!state.is_login_attempt_current(a3));
        assert!(t3.await.unwrap_err().is_cancelled());
    }
}
