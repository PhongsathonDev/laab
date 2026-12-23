//! Types shared with the React frontend. Field names are camelCase on the wire.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

fn i64_is_zero(n: &i64) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Chat {
    pub id: String,
    pub name: String,
    /// `dm`, `group`, `bot`, or `square`.
    pub kind: String,
    pub preview: String,
    /// Milliseconds.
    pub last_activity: f64,
    pub unread: i64,
    /// Local file path of the cached avatar.
    pub avatar: Option<String>,
    pub muted: bool,
    /// LINE `picturePath` (e.g. `/0h...`), used to fetch the avatar.
    pub picture: Option<String>,
    pub member_count: Option<i64>,
    /// Marked unread in LAAB. Display only: LINE has no such state, so it is
    /// never sent, leaves `unread` alone, and clears when the chat is opened.
    #[serde(default)]
    pub marked_unread: bool,
    /// Discord-style local unread: first unread message id. Survives reopen
    /// until the user catches up; never sent to LINE.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unread_from: Option<String>,
    /// How many messages from others sit at/after `unread_from` (list badge).
    #[serde(default, skip_serializing_if = "i64_is_zero")]
    pub unread_from_count: i64,
    /// A group we are invited to and have not joined.
    #[serde(default)]
    pub invited: bool,
    /// In LINE's message request box: started by someone who is not a
    /// friend, and not accepted yet.
    #[serde(default)]
    pub request: bool,
    /// Our `squareMemberMid` inside an OpenChat room (used to identify our own reactions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub my_member_mid: Option<String>,
}

/// A friend or an official account the user added.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Friend {
    pub mid: String,
    pub name: String,
    pub picture: Option<String>,
    /// `dm` or `bot`.
    pub kind: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ChatMember {
    pub mid: String,
    pub name: String,
    #[serde(default)]
    pub all: bool,
    pub picture: Option<String>,
    /// Invited, not joined yet.
    #[serde(default)]
    pub invited: bool,
}

/// UTF-16 offsets into the message text, as LINE's `MENTION` metadata uses.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MentionSpan {
    pub start: i64,
    pub end: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mid: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Reaction {
    pub user_id: String,
    /// `NICE`, `LOVE`, `FUN`, `AMAZING`, `SAD`, `OMG`, or for a paid one
    /// (a LINE emoji) `PAID:<productId>:<emojiId>:<version>:<1|0 animated>`,
    /// plain `PAID` when its emoji is unknown.
    pub reaction: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub chat_id: String,
    pub text: String,
    pub file_name: Option<String>,
    pub file_path: Option<String>,
    pub image_path: Option<String>,
    pub content_type: String,
    /// Milliseconds.
    pub created_time: f64,
    pub mine: bool,
    pub sender_id: Option<String>,
    pub sticker_id: Option<String>,
    pub sticker_package: Option<String>,
    pub sticker_version: Option<String>,
    pub mentions: Vec<MentionSpan>,
    pub mentions_me: bool,
    pub metadata: BTreeMap<String, String>,
    pub reply_to: Option<String>,
    /// 0 = not unsent, 1 = unsent with a notice row, 2 = silently unsent.
    pub unsent: i64,
    pub edited: bool,
    pub file_size: Option<i64>,
    pub duration_ms: Option<i64>,
    pub reactions: Vec<Reaction>,
    /// The raw LINE message as JSON, for the developer inspector. Not sent
    /// with message lists.
    #[serde(skip)]
    pub raw: Option<String>,
    /// A Letter Sealing (E2EE) text or location LAAB could not decrypt yet;
    /// its raw message is kept to try again when keys change. The chat
    /// shows it as a Letter Sealing message it couldn't open.
    #[serde(default)]
    pub undecrypted: bool,
    /// OpenChat thread id (`t...`), if this message is a thread root or lives inside a thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_mid: Option<String>,
    /// Number of replies in the thread attached to this root message.
    #[serde(default, skip_serializing_if = "i64_is_zero")]
    pub thread_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    pub id: String,
    pub name: String,
    pub position: i64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum SearchKind {
    Chat,
    Message,
    File,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub kind: SearchKind,
    pub chat_id: String,
    pub message_id: Option<String>,
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Sticker {
    pub sticker_id: String,
    pub package_id: String,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StickerPack {
    pub id: String,
    pub name: String,
    pub version: Option<String>,
    pub recent: bool,
    pub stickers: Vec<Sticker>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub mid: String,
    pub display_name: String,
    pub picture: Option<String>,
    pub device: String,
}

/// Login and sync state shown in the UI.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    /// `starting`, `signed_out`, `logging_in`, `signed_in`, `demo`.
    pub state: String,
    pub status: String,
    pub qr_url: Option<String>,
    pub pin: Option<String>,
    pub profile: Option<Profile>,
    pub sync_done: usize,
    pub sync_total: usize,
    /// Whether the account has LINE Premium; `None` until LINE says.
    /// Editing a message needs it.
    pub premium: Option<bool>,
    /// Whether this Mac holds the account's newest Letter Sealing key;
    /// `None` until LINE says.
    pub letter_sealing: Option<LetterSealing>,
}

/// This Mac's Letter Sealing key against the account's keys on LINE.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LetterSealing {
    /// `current`: LAAB holds the newest key. `stale`: LINE lists a newer key
    /// than LAAB holds, so messages sealed to it won't open here until the
    /// user scans a QR code again. `off`: the account has no key.
    pub state: String,
    pub held_key_id: Option<i64>,
    pub newest_key_id: Option<i64>,
    /// LAAB already signed out once for this newest key and the sign-in
    /// after it still brought no such key: scanning again won't help.
    pub relogin_tried: bool,
}
