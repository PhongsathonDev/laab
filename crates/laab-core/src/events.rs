//! Core events emitted by `laab-core` instead of `tauri::AppHandle::emit`.

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::model::Session;

/// Default buffer size for [`EventBus`]. Large enough to absorb initial LINE sync bursts.
pub const DEFAULT_CAPACITY: usize = 2048;

/// Events pushed from `laab-core` to any UI or headless consumer.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum CoreEvent {
    Session(Session),
    ChatsChanged,
    BookmarksChanged,
    MessagesChanged {
        #[serde(rename = "chatId")]
        chat_id: String,
    },
    ReadsChanged {
        #[serde(rename = "chatId")]
        chat_id: String,
    },
    MembersChanged {
        #[serde(rename = "chatId")]
        chat_id: String,
    },
    OpenChat {
        #[serde(rename = "chatId")]
        chat_id: String,
        #[serde(rename = "messageId")]
        message_id: Option<String>,
    },
}

/// Abstract receiver for [`CoreEvent`] notifications.
pub trait EventSink: Send + Sync {
    fn emit(&self, event: CoreEvent);
}

/// Broadcast event bus wrapping `tokio::sync::broadcast::Sender<CoreEvent>`.
#[derive(Debug, Clone)]
pub struct EventBus {
    tx: broadcast::Sender<CoreEvent>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(DEFAULT_CAPACITY)
    }
}

impl EventBus {
    /// Creates a new event bus with the given channel capacity.
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity.max(1));
        Self { tx }
    }

    /// Subscribes to future events emitted on this bus.
    pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent> {
        self.tx.subscribe()
    }

    /// Emits an event to all active subscribers. Silently ignored if none exist.
    pub fn emit(&self, event: CoreEvent) {
        let _ = self.tx.send(event);
    }

    pub fn session(&self, session: Session) {
        self.emit(CoreEvent::Session(session));
    }

    pub fn chats_changed(&self) {
        self.emit(CoreEvent::ChatsChanged);
    }

    pub fn bookmarks_changed(&self) {
        self.emit(CoreEvent::BookmarksChanged);
    }

    pub fn messages_changed(&self, chat_id: impl Into<String>) {
        self.emit(CoreEvent::MessagesChanged {
            chat_id: chat_id.into(),
        });
    }

    pub fn reads_changed(&self, chat_id: impl Into<String>) {
        self.emit(CoreEvent::ReadsChanged {
            chat_id: chat_id.into(),
        });
    }

    pub fn members_changed(&self, chat_id: impl Into<String>) {
        self.emit(CoreEvent::MembersChanged {
            chat_id: chat_id.into(),
        });
    }

    pub fn open_chat(&self, chat_id: impl Into<String>, message_id: Option<String>) {
        self.emit(CoreEvent::OpenChat {
            chat_id: chat_id.into(),
            message_id,
        });
    }
}

impl EventSink for EventBus {
    fn emit(&self, event: CoreEvent) {
        EventBus::emit(self, event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emit_without_subscribers_does_not_panic() {
        let bus = EventBus::default();
        bus.chats_changed();
        bus.bookmarks_changed();
    }

    #[test]
    fn broadcasts_events_to_multiple_subscribers() {
        let bus = EventBus::new(16);
        let mut rx1 = bus.subscribe();
        let mut rx2 = bus.subscribe();

        bus.messages_changed("c1");
        bus.open_chat("u2", Some("99".into()));
        let session = Session {
            state: "demo".into(),
            status: "พร้อมใช้งาน".into(),
            ..Default::default()
        };
        bus.session(session.clone());

        for rx in [&mut rx1, &mut rx2] {
            assert_eq!(
                rx.try_recv().unwrap(),
                CoreEvent::MessagesChanged {
                    chat_id: "c1".into()
                }
            );
            assert_eq!(
                rx.try_recv().unwrap(),
                CoreEvent::OpenChat {
                    chat_id: "u2".into(),
                    message_id: Some("99".into()),
                }
            );
            assert_eq!(rx.try_recv().unwrap(), CoreEvent::Session(session.clone()));
        }
    }

    #[test]
    fn works_through_event_sink_trait_object() {
        let bus = EventBus::default();
        let mut rx = bus.subscribe();
        let sink: &dyn EventSink = &bus;
        sink.emit(CoreEvent::ReadsChanged {
            chat_id: "c7".into(),
        });
        assert_eq!(
            rx.try_recv().unwrap(),
            CoreEvent::ReadsChanged {
                chat_id: "c7".into()
            }
        );
    }
}
