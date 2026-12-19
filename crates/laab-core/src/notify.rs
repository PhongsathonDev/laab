//! Windows toast notifications for new messages and unread badge formatting.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use crate::events::EventBus;
use crate::model::{Chat, Message};
use crate::store::Store;

/// Which chat (if any) the user currently has focused in the UI.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Focus {
    pub chat: Option<String>,
    pub active: bool,
}

/// Notification preferences mirrored from LINE's account settings.
/// Replaced or bridged with `line_rs::client::settings::NotificationSettings` in Phase 3A.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotificationSettings {
    pub enabled: Option<bool>,
    pub mute_expiration: i64,
    pub new_message: Option<bool>,
    pub mention: Option<bool>,
    pub reaction: Option<bool>,
    pub show_message: Option<bool>,
}

impl NotificationSettings {
    pub fn on(setting: Option<bool>) -> bool {
        setting.unwrap_or(true)
    }

    pub fn paused_at(&self, now_ms: i64) -> bool {
        self.mute_expiration > now_ms
    }
}

/// The account's notification settings as LINE last sent them (LINE's
/// ตั้งค่า > การแจ้งเตือน, shared by every device). Empty until read: every
/// switch then counts as on.
static SETTINGS: Mutex<Option<NotificationSettings>> = Mutex::new(None);
/// AppUserModelID used for Windows toast notifications.
static APP_ID: OnceLock<String> = OnceLock::new();

pub fn set_settings(settings: Option<NotificationSettings>) {
    *SETTINGS.lock().unwrap_or_else(|e| e.into_inner()) = settings;
}

fn settings() -> NotificationSettings {
    SETTINGS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default()
}

/// The account lets banners through: notifications on, not paused.
fn account_allows(s: &NotificationSettings, now_ms: f64) -> bool {
    NotificationSettings::on(s.enabled) && !s.paused_at(now_ms as i64)
}

fn flag(msg: &Message, key: &str) -> bool {
    msg.metadata.get(key).map(String::as_str) == Some("true")
}

/// A banner is posted when the message is not ours, arrived after launch (30 s
/// grace), was not already shown, is not in the chat the user is looking at,
/// is not a group event (someone joined or left) or one sent silently, the
/// account has notifications on and not paused, and the chat is not muted
/// unless it mentions us and mentions are on.
pub fn should_notify(
    msg: &Message,
    chat: &Chat,
    launched_ms: f64,
    focus: &Focus,
    already: bool,
    settings: &NotificationSettings,
    now_ms: f64,
) -> bool {
    if msg.mine || already || msg.unsent > 0 {
        return false;
    }
    // No banner for these. PREMIUM_MUTE_MESSAGE is LINE Premium's "send
    // without a sound" (NOTIFICATION_DISABLED comes with it).
    if msg.content_type == "CHATEVENT"
        || flag(msg, "NOTIFICATION_DISABLED")
        || flag(msg, "PREMIUM_MUTE_MESSAGE")
    {
        return false;
    }
    if msg.created_time > 0.0 && msg.created_time < launched_ms - 30_000.0 {
        return false;
    }
    if focus.active && focus.chat.as_deref() == Some(chat.id.as_str()) {
        return false;
    }
    if !account_allows(settings, now_ms) || !NotificationSettings::on(settings.new_message) {
        return false;
    }
    !chat.muted || (msg.mentions_me && NotificationSettings::on(settings.mention))
}

/// What a banner says when it can't or mustn't show the message.
const NEW_MESSAGE: &str = "ส่งข้อความถึงคุณ";

/// The banner's text. `show_message` off (LINE's "แสดงข้อความ") hides what
/// the message says, as LINE does; a message LAAB couldn't decrypt says
/// there is one rather than nothing.
pub fn body(msg: &Message, show_message: bool) -> String {
    if !show_message {
        return if msg.mentions_me {
            "กล่าวถึงคุณ".into()
        } else {
            NEW_MESSAGE.into()
        };
    }
    let base = match msg.content_type.as_str() {
        "CALL" => crate::convert::call_text(msg, "เขา"),
        "IMAGE" | "VIDEO" | "STICKER" | "AUDIO" | "FILE" | "CHATEVENT" | "FLEX" | "RICH"
        | "POSTNOTIFICATION" | "CONTACT" => crate::convert::preview_body(msg),
        _ => {
            let chars: Vec<char> = msg.text.chars().collect();
            if chars.is_empty() {
                NEW_MESSAGE.into()
            } else if chars.len() > 140 {
                format!("{}…", chars[..139].iter().collect::<String>())
            } else {
                msg.text.clone()
            }
        }
    };
    if msg.mentions_me {
        format!("กล่าวถึงคุณ: {base}")
    } else {
        base
    }
}

#[allow(clippy::too_many_arguments)]
pub fn maybe_notify(
    demo: bool,
    store: &Store,
    events: &EventBus,
    launched_ms: f64,
    focus: &Focus,
    notified: &Mutex<HashSet<String>>,
    chat: &Chat,
    msg: &Message,
) {
    if demo {
        return;
    }
    let already = !notified
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(msg.id.clone());
    let settings = settings();
    let now = crate::now_ms();
    if !should_notify(msg, chat, launched_ms, focus, already, &settings, now) {
        return;
    }
    let title = if chat.name.is_empty() || chat.name == chat.id {
        "ข้อความใหม่".to_string()
    } else {
        chat.name.clone()
    };
    let subtitle = if chat.kind == "group" {
        msg.sender_id
            .as_ref()
            .and_then(|s| store.people().ok()?.get(s).map(|p| p.0.clone()))
    } else {
        None
    };
    let text = body(msg, NotificationSettings::on(settings.show_message));
    post(events.clone(), title, subtitle, text, chat.id.clone());
}

/// A banner for someone's reaction to one of our messages, when the
/// account has reaction notifications on (LINE's `notificationReaction`).
/// Not in a muted chat or the chat being looked at, and not in the first
/// 30 s after launch, when the events missed while LAAB was closed arrive.
#[allow(clippy::too_many_arguments)] // one flag per rule keeps the decision table readable
pub fn should_notify_reaction(
    chat: &Chat,
    message_mine: bool,
    by_me: bool,
    focus: &Focus,
    already: bool,
    settings: &NotificationSettings,
    launched_ms: f64,
    now_ms: f64,
) -> bool {
    message_mine
        && !by_me
        && !already
        && !chat.muted
        && now_ms - launched_ms > 30_000.0
        && (!focus.active || focus.chat.as_deref() != Some(chat.id.as_str()))
        && account_allows(settings, now_ms)
        && NotificationSettings::on(settings.reaction)
}

#[allow(clippy::too_many_arguments)]
pub fn maybe_notify_reaction(
    demo: bool,
    store: &Store,
    events: &EventBus,
    launched_ms: f64,
    focus: &Focus,
    notified: &Mutex<HashSet<String>>,
    message_id: &str,
    reactor: &str,
    me: &str,
) {
    if demo {
        return;
    }
    let Some(message) = store.message(message_id).ok().flatten() else {
        return;
    };
    let Some(chat) = store.chat(&message.chat_id).ok().flatten() else {
        return;
    };
    let name = store
        .people()
        .ok()
        .and_then(|p| p.get(reactor).map(|p| p.0.clone()));
    let already = !notified
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(format!("reaction:{message_id}:{reactor}"));
    let settings = settings();
    let now = crate::now_ms();
    if !should_notify_reaction(
        &chat,
        message.mine,
        reactor == me,
        focus,
        already,
        &settings,
        launched_ms,
        now,
    ) {
        return;
    }
    let title = if chat.name.is_empty() || chat.name == chat.id {
        "รีแอคชันใหม่".to_string()
    } else {
        chat.name.clone()
    };
    let who = name.unwrap_or_else(|| "มีคน".into());
    post(
        events.clone(),
        title,
        None,
        format!("{who} รีแอคข้อความของคุณ"),
        chat.id,
    );
}

#[cfg(target_os = "windows")]
fn post(
    events: EventBus,
    title: String,
    subtitle: Option<String>,
    text: String,
    chat_id: String,
) {
    std::thread::spawn(move || {
        use tauri_winrt_notification::{Sound, Toast};

        let app_id = APP_ID
            .get()
            .map(String::as_str)
            .unwrap_or(Toast::POWERSHELL_APP_ID);
        let mut toast = Toast::new(app_id)
            .title(&title)
            .sound(Some(Sound::Default))
            .on_activated(move |_action| {
                events.open_chat(chat_id.clone(), None);
                Ok(())
            });
        toast = match subtitle.as_deref() {
            Some(sub) if !sub.is_empty() => toast.text1(sub).text2(&text),
            _ => toast.text1(&text),
        };
        if let Err(e) = toast.show() {
            tracing::warn!("failed to show Windows toast notification: {e}");
        }
    });
}

#[cfg(not(target_os = "windows"))]
fn post(
    _events: EventBus,
    _title: String,
    _subtitle: Option<String>,
    _text: String,
    _chat_id: String,
) {
}

/// Registers the AppUserModelID used for Windows toast notifications.
pub fn setup(identifier: &str) {
    if !identifier.is_empty() {
        let _ = APP_ID.set(identifier.to_string());
    }
}

/// How many unread a chat contributes to the Taskbar / Rail total: LINE count,
/// else the Discord-style anchor count, else 1 for a mark/anchor with no count.
pub fn badge_unread(c: &Chat) -> i64 {
    if c.unread > 0 {
        c.unread
    } else if c.unread_from_count > 0 {
        c.unread_from_count
    } else if c.marked_unread || c.unread_from.is_some() {
        1
    } else {
        0
    }
}

/// Formats an unread total into a badge label (`None` for 0, `"99+"` above 99).
pub fn format_badge_label(total: i64) -> Option<String> {
    match total {
        n if n <= 0 => None,
        n if n > 99 => Some("99+".to_string()),
        n => Some(n.to_string()),
    }
}

/// Computes the total unread badge label from the store.
pub fn badge_label(store: &Store) -> Option<String> {
    let total: i64 = store
        .chats()
        .map(|c| c.iter().map(badge_unread).sum())
        .unwrap_or(0);
    format_badge_label(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg() -> Message {
        Message {
            id: "1".into(),
            chat_id: "c1".into(),
            created_time: 10_000_000.0,
            text: "hi".into(),
            ..Default::default()
        }
    }

    #[test]
    fn group_events_and_silent_messages_stay_quiet() {
        let chat = Chat {
            id: "c1".into(),
            ..Default::default()
        };
        let away = Focus {
            chat: Some("c2".into()),
            active: true,
        };
        let left = Message {
            content_type: "CHATEVENT".into(),
            ..msg()
        };
        let on = NotificationSettings::default();
        assert!(!should_notify(&left, &chat, 10_000_000.0, &away, false, &on, 0.0));
        let mut silent = msg();
        silent.metadata.insert("NOTIFICATION_DISABLED".into(), "true".into());
        assert!(!should_notify(&silent, &chat, 10_000_000.0, &away, false, &on, 0.0));
        let mut premium = msg();
        premium.metadata.insert("PREMIUM_MUTE_MESSAGE".into(), "true".into());
        assert!(!should_notify(&premium, &chat, 10_000_000.0, &away, false, &on, 0.0));
    }

    /// The account's settings, over a message that would otherwise notify.
    #[test]
    fn follows_the_account_settings() {
        let chat = Chat {
            id: "c1".into(),
            ..Default::default()
        };
        let muted = Chat {
            muted: true,
            ..chat.clone()
        };
        let away = Focus {
            chat: Some("c2".into()),
            active: true,
        };
        let now = 1_800_000_000_000.0;
        let mention = Message {
            mentions_me: true,
            ..msg()
        };
        let s = |f: fn(&mut NotificationSettings)| {
            let mut s = NotificationSettings::default();
            f(&mut s);
            s
        };
        let ok = |m: &Message, c: &Chat, s: &NotificationSettings| {
            should_notify(m, c, 10_000_000.0, &away, false, s, now)
        };
        // (setting, plain message, mention in a muted chat)
        let table: [(NotificationSettings, bool, bool); 7] = [
            (s(|_| {}), true, true),
            (s(|s| s.enabled = Some(true)), true, true),
            (s(|s| s.enabled = Some(false)), false, false),
            (s(|s| s.mute_expiration = 1_800_000_060_000), false, false),
            (s(|s| s.mute_expiration = 1_700_000_000_000), true, true),
            (s(|s| s.new_message = Some(false)), false, false),
            (s(|s| s.mention = Some(false)), true, false),
        ];
        for (i, (settings, plain, muted_mention)) in table.iter().enumerate() {
            assert_eq!(ok(&msg(), &chat, settings), *plain, "row {i}, plain");
            assert_eq!(ok(&mention, &muted, settings), *muted_mention, "row {i}, mention");
        }
        assert!(!ok(&msg(), &muted, &NotificationSettings::default()));
    }

    #[test]
    fn reactions_notify_only_when_asked() {
        let chat = Chat {
            id: "c1".into(),
            ..Default::default()
        };
        let away = Focus {
            chat: Some("c2".into()),
            active: true,
        };
        let on = NotificationSettings::default();
        let off = NotificationSettings {
            reaction: Some(false),
            ..Default::default()
        };
        let (launched, now) = (1_000_000.0, 1_100_000.0);
        let r = |c: &Chat, mine, by_me, s: &NotificationSettings, now| {
            should_notify_reaction(c, mine, by_me, &away, false, s, launched, now)
        };
        assert!(r(&chat, true, false, &on, now));
        assert!(!r(&chat, true, false, &off, now));
        assert!(!r(&chat, false, false, &on, now));
        assert!(!r(&chat, true, true, &on, now));
        assert!(!r(&chat, true, false, &on, launched + 5_000.0));
        let muted = Chat {
            muted: true,
            ..chat.clone()
        };
        assert!(!r(&muted, true, false, &on, now));
    }

    #[test]
    fn follows_the_banner_rules() {
        let chat = Chat {
            id: "c1".into(),
            ..Default::default()
        };
        let away = Focus {
            chat: Some("c2".into()),
            active: true,
        };
        let on = NotificationSettings::default();
        assert!(should_notify(&msg(), &chat, 10_000_000.0, &away, false, &on, 0.0));
        assert!(!should_notify(&msg(), &chat, 10_000_000.0, &away, true, &on, 0.0));
        let here = Focus {
            chat: Some("c1".into()),
            active: true,
        };
        assert!(!should_notify(&msg(), &chat, 10_000_000.0, &here, false, &on, 0.0));
        let background = Focus {
            chat: Some("c1".into()),
            active: false,
        };
        assert!(should_notify(
            &msg(),
            &chat,
            10_000_000.0,
            &background,
            false,
            &on,
            0.0
        ));
        let muted = Chat {
            muted: true,
            ..chat.clone()
        };
        assert!(!should_notify(&msg(), &muted, 10_000_000.0, &away, false, &on, 0.0));
        assert!(should_notify(
            &Message {
                mentions_me: true,
                ..msg()
            },
            &muted,
            10_000_000.0,
            &away,
            false,
            &on,
            0.0
        ));
        assert!(!should_notify(
            &msg(),
            &chat,
            10_000_000.0 + 31_000.0,
            &away,
            false,
            &on,
            0.0
        ));
    }

    #[test]
    fn words_the_body() {
        let m = Message {
            content_type: "IMAGE".into(),
            mentions_me: true,
            ..msg()
        };
        assert_eq!(body(&m, true), "กล่าวถึงคุณ: รูปภาพ");
        assert_eq!(body(&m, false), "กล่าวถึงคุณ");
        assert_eq!(body(&msg(), false), "ส่งข้อความถึงคุณ");
        // A Letter Sealing message LAAB couldn't decrypt.
        let sealed = Message {
            text: String::new(),
            ..msg()
        };
        assert_eq!(body(&sealed, true), "ส่งข้อความถึงคุณ");
    }
}
