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
        })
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
