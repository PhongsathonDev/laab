//! Typed headless facade over `laab-core`, replacing Tauri's `commands.rs`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use line_rs::client::{MessageInput, ReactionType};
use line_rs::obs::{MediaOptions, ObjType, ObsFile};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::actions;
use crate::analytics;
use crate::cache;
use crate::convert;
use crate::demo;
use crate::events::{CoreEvent, EventBus};
use crate::keychain;
use crate::line;
use crate::media;
use crate::model::{
    Chat, ChatMember, MentionSpan, Message, Profile, SearchHit, SearchKind, Session, Sticker,
    Workspace,
};
use crate::now_ms;
use crate::paths::Paths;
use crate::probe;
use crate::reads;
use crate::state::AppState;
use crate::store::{Bookmark, Store};
use crate::usage;
use crate::vault;

/// Chats, user folders (workspaces), and pin mappings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatList {
    pub chats: Vec<Chat>,
    pub workspaces: Vec<Workspace>,
    pub pins: HashMap<String, Vec<String>>,
}

/// Operations supported by [`LaabService::manage_folder`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum FolderAction {
    Add {
        name: String,
    },
    Create {
        name: String,
        chat_ids: Vec<String>,
        from: Option<String>,
    },
    Rename {
        id: String,
        name: String,
    },
    Delete {
        id: String,
    },
    MoveChat {
        chat_id: String,
        from: Option<String>,
        to: Option<String>,
    },
}

/// A chat that a forward operation could not reach, and why.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendFailure {
    pub chat_id: String,
    pub error: String,
}

/// Result returned when opening a chat, for positioning an unread divider.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenChatResult {
    pub unread_from: Option<String>,
    pub from_anchor: bool,
}

/// Main service entry point shared by `laab-ui` and headless tests.
#[derive(Clone)]
pub struct LaabService {
    pub state: Arc<AppState>,
}

impl LaabService {
    /// Opens the core service using the default data directory (or a fresh
    /// temporary demo folder when `demo` is `true`).
    pub fn new(demo: bool) -> Result<Self> {
        let paths = Paths::resolve(demo)?;
        Self::with_paths(paths, demo)
    }

    /// Opens the core service against an explicit `paths` root.
    /// Useful for tests and `LAAB_DATA_DIR` overrides without colliding on
    /// the shared demo folder.
    pub fn with_paths(paths: Paths, demo: bool) -> Result<Self> {
        let key = if demo {
            None
        } else {
            Some(keychain::database_key()?)
        };
        vault::init(key.as_deref());
        let db = paths.database();
        let mut store = match Store::open(&db, key.as_deref()) {
            Err(e) if !demo && crate::store::is_wrong_key(&e) => {
                // The key that wrote this database is gone. Keep the file in case
                // the key comes back and start empty; chats sync again from LINE.
                let aside = db.with_extension(format!("sqlite.unreadable-{}", now_ms() as u64));
                tracing::warn!(
                    "database key does not match; moved it to {}",
                    aside.display()
                );
                std::fs::rename(&db, &aside)?;
                for suffix in ["-wal", "-shm"] {
                    let mut side = db.as_os_str().to_owned();
                    side.push(suffix);
                    let _ = std::fs::remove_file(side);
                }
                Store::open(&db, key.as_deref())?
            }
            result => result?,
        };
        if demo {
            demo::seed(&mut store, &paths)?;
        } else {
            crate::session::import_files(&store, &paths)?;
        }
        let events = EventBus::default();
        let state = AppState::new(events, paths, demo, store);
        Ok(Self { state })
    }

    // -----------------------------------------------------------------------
    // Session & Auth
    // -----------------------------------------------------------------------

    /// Initializes the session. In demo mode, sets the mock profile and emits
    /// `CoreEvent::Session`. In live mode, starts cache maintenance and the
    /// LINE session loop.
    pub async fn boot(&self) -> Result<()> {
        if self.state.demo {
            self.state.update_session(|s| {
                s.state = "demo".into();
                s.status = "โหมด demo".into();
                s.profile = Some(Profile {
                    mid: "me".into(),
                    display_name: "Nara".into(),
                    picture: None,
                    device: "DEMO".into(),
                });
            });
            return Ok(());
        }
        cache::startup(self.state.clone());
        let s = self.state.clone();
        tokio::spawn(async move {
            line::start(s).await;
        });
        Ok(())
    }

    /// Subscribes to live [`CoreEvent`] updates emitted by `laab-core`.
    pub fn subscribe_events(&self) -> broadcast::Receiver<CoreEvent> {
        self.state.events.subscribe()
    }

    /// Returns a snapshot of the current session state.
    pub fn session(&self) -> Session {
        self.state.session()
    }

    /// Starts the QR-code login flow in the background, cancelling any prior attempt.
    pub async fn login_qr(&self) -> Result<()> {
        let s = self.state.clone();
        let attempt_id = s.begin_login_attempt();
        let handle = tokio::spawn({
            let s = s.clone();
            async move {
                let _ = line::login_qr_attempt(s, attempt_id).await;
            }
        });
        s.set_login_abort_handle(attempt_id, handle.abort_handle());
        Ok(())
    }

    /// Starts the email/phone + password login flow in the background, cancelling any prior attempt.
    pub async fn login_email(&self, identifier: String, password: String) -> Result<()> {
        let s = self.state.clone();
        let attempt_id = s.begin_login_attempt();
        let handle = tokio::spawn({
            let s = s.clone();
            async move {
                let _ = line::login_password_attempt(s, identifier, password, attempt_id).await;
            }
        });
        s.set_login_abort_handle(attempt_id, handle.abort_handle());
        Ok(())
    }

    /// Cancels any in-flight login attempt and returns the session to signed-out if not yet signed in.
    pub fn cancel_login(&self) {
        if self.state.cancel_login_attempt() {
            self.state.update_session(|s| {
                if !matches!(s.state.as_str(), "signed_in" | "demo") {
                    s.state = "signed_out".into();
                    s.qr_url = None;
                    s.pin = None;
                    s.status = "ยังไม่ได้เข้าสู่ระบบ".into();
                }
            });
        }
    }

    /// Signs out of the current LINE session.
    pub async fn logout(&self) -> Result<()> {
        line::logout(self.state.clone()).await;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Chats & Folders
    // -----------------------------------------------------------------------

    /// Lists all chats, folders (workspaces), and pin lists.
    pub fn list_chats(&self) -> Result<ChatList> {
        let mut store = self.state.store();
        let mut chats = store.chats()?;
        // Old rows stored "(LINE emoji)" as plain text; redraw from the last message.
        for chat in &mut chats {
            if !chat.preview.contains("(LINE emoji)") {
                continue;
            }
            let Some(last) = store.messages(&chat.id, 1).ok().and_then(|mut m| m.pop()) else {
                continue;
            };
            let next = convert::preview_line(&last);
            if next == chat.preview {
                continue;
            }
            chat.preview = next;
            let _ = store.upsert_chats(std::slice::from_ref(chat));
        }
        Ok(ChatList {
            chats,
            workspaces: store.workspaces()?,
            pins: store.pins()?,
        })
    }

    /// Lists all chat folders (workspaces).
    pub fn list_folders(&self) -> Result<Vec<Workspace>> {
        self.state.store().workspaces()
    }

    /// Creates, renames, deletes, or moves chats across folders.
    pub fn manage_folder(&self, action: FolderAction) -> Result<Option<Workspace>> {
        let mut store = self.state.store();
        let result = match action {
            FolderAction::Add { name } => Some(store.add_workspace(name.trim())?),
            FolderAction::Create {
                name,
                chat_ids,
                from,
            } => {
                usage::hit(usage::Action::CreatedFolder);
                Some(store.create_folder(name.trim(), &chat_ids, from.as_deref())?)
            }
            FolderAction::Rename { id, name } => {
                store.rename_workspace(&id, name.trim())?;
                None
            }
            FolderAction::Delete { id } => {
                store.delete_workspace(&id)?;
                None
            }
            FolderAction::MoveChat { chat_id, from, to } => {
                store.move_to_folder(&chat_id, from.as_deref(), to.as_deref())?;
                None
            }
        };
        drop(store);
        self.state.chats_changed();
        Ok(result)
    }

    /// Pins or unpins a chat within a workspace/folder.
    pub async fn pin_chat(&self, chat_id: &str, workspace_id: &str, pinned: bool) -> Result<()> {
        self.state
            .store()
            .set_pinned(pinned, chat_id, workspace_id)?;
        self.state.chats_changed();
        if workspace_id == "main" && !self.state.demo {
            let s = self.state.clone();
            let chat_id = chat_id.to_string();
            tokio::spawn(async move {
                if let Err(e) = actions::set_server_pin(&s, &chat_id, pinned).await {
                    tracing::warn!("server pin {chat_id}: {e}");
                }
            });
        }
        Ok(())
    }

    /// Mutes or unmutes notifications for a chat.
    pub async fn mute_chat(&self, chat_id: &str, muted: bool) -> Result<()> {
        let before = self
            .state
            .store()
            .chat(chat_id)
            .ok()
            .flatten()
            .map(|c| c.muted)
            .unwrap_or(false);
        self.state.store().set_muted(chat_id, muted)?;
        self.state.chats_changed();
        if self.state.demo {
            return Ok(());
        }
        let Some(l) = self.state.line().await else {
            return Ok(());
        };
        let result = if line::is_square_chat(chat_id) {
            match l
                .client
                .base
                .square()
                .call("getSquareChat", line_rs::tv!({"request": {"squareChatMid": chat_id}}))
                .await
            {
                Ok(res) => {
                    let mut member = res["squareChatMember"].clone();
                    member.insert("notificationForMessage", !muted);
                    let mut req = line_rs::tv!({"updatedAttrs": ["NOTIFICATION_MESSAGE"]});
                    req.insert("chatMember", member);
                    let mut args = line_rs::thrift::Value::object();
                    args.insert("request", req);
                    l.client
                        .base
                        .square()
                        .update_square_chat_member(args)
                        .await
                        .map(|_| ())
                }
                Err(e) => Err(e),
            }
        } else if chat_id.starts_with('u') {
            match l
                .client
                .base
                .talk()
                .update_notification_setting(chat_id, muted)
                .await
            {
                Ok(_) => Ok(()),
                Err(e) => {
                    tracing::warn!("updateNotificationSetting: {e}");
                    match l.client.get_user(chat_id).await {
                        Ok(u) => u.set_notification_disabled(muted).await,
                        Err(e) => Err(e),
                    }
                }
            }
        } else {
            l.chat(chat_id).set_muted(muted).await.map(|_| ())
        };
        if let Err(e) = result {
            self.state.store().set_muted(chat_id, before)?;
            self.state.chats_changed();
            bail!("ตั้งค่าการแจ้งเตือนไม่สำเร็จ: {e}");
        }
        Ok(())
    }

    /// Opens a chat, clears its unread count, and (in live mode) fetches
    /// recent history and read status in the background.
    pub async fn open_chat(&self, chat_id: &str) -> Result<OpenChatResult> {
        usage::hit(usage::Action::OpenedChat);
        let row = self.state.store().chat(chat_id).ok().flatten();
        let unread = row.as_ref().map_or(0, |c| c.unread);
        let had_unread = unread > 0;
        let (target, from_anchor) = match row.and_then(|c| c.unread_from) {
            Some(id) => (Some(id), true),
            None => (self.state.store().first_unread(chat_id, unread)?, false),
        };
        let unmarked = self.state.store().set_marked_unread(chat_id, false)?;
        if had_unread {
            self.state.store().set_unread(chat_id, 0)?;
        }
        if had_unread || unmarked {
            self.state.chats_changed();
        }
        if self.state.demo {
            return Ok(OpenChatResult {
                unread_from: target,
                from_anchor,
            });
        }
        let s = self.state.clone();
        let cid = chat_id.to_string();
        tokio::spawn(async move {
            let _ = line::fetch_history(&s, &cid).await;
            if let Some(l) = s.line().await {
                line::retry_undecrypted(&s, &l, Some(&cid)).await;
            }
            acknowledge(&s, &cid).await;
            let _ = line::read_status(&s, &cid).await;
            actions::prefetch_calendars(&s, Some(&cid)).await;
            if cid.starts_with('c') || cid.starts_with('r') {
                let _ = line::load_members(&s, &cid, false).await;
            }
        });
        Ok(OpenChatResult {
            unread_from: target,
            from_anchor,
        })
    }

    /// Marks a chat as read and sends a read receipt when live.
    pub async fn mark_read(&self, chat_id: &str, keep_unread_from: bool) -> Result<()> {
        let _ = self.state.store().set_unread(chat_id, 0);
        let _ = self.state.store().set_marked_unread(chat_id, false);
        if !keep_unread_from {
            let _ = self.state.store().set_unread_from(chat_id, None);
        }
        self.state.chats_changed();
        if !self.state.demo {
            acknowledge(&self.state, chat_id).await;
            let _ = line::read_status(&self.state, chat_id).await;
        }
        Ok(())
    }

    /// Lists members of a group or room chat.
    pub async fn chat_members(&self, chat_id: &str, force: bool) -> Result<Vec<ChatMember>> {
        if self.state.demo {
            return self.state.store().members(chat_id);
        }
        line::load_members(&self.state, chat_id, force).await
    }

    /// Loads the rich menu of an official account, or `None` if it has none.
    pub async fn rich_menu(&self, chat_id: &str) -> Result<Option<crate::richmenu::RichMenu>> {
        if self.state.demo {
            return Ok((chat_id == "b_parcel").then(crate::richmenu::demo));
        }
        let Some(l) = self.state.line().await else {
            return Ok(None);
        };
        let buddy = l.client.base.buddy();
        let detail = buddy
            .get_buddy_detail_with_personal(
                line_rs::tv!({ "buddyMid": chat_id.to_string(), "attributeSet": [0] }),
            )
            .await
            .map_err(|e| anyhow!("{e}"))?
            .to_json();
        let Some(menu_id) = detail["personalDetail"]["richMenuId"]
            .as_str()
            .filter(|id| !id.is_empty())
        else {
            return Ok(None);
        };
        let bar = buddy
            .call(
                "getBuddyChatBarV2",
                line_rs::tv!({
                    "request": {
                        "buddyMid": chat_id.to_string(),
                        "chatBarRevision": 0,
                        "richMenuId": menu_id,
                    }
                }),
            )
            .await
            .map_err(|e| anyhow!("{e}"))?;
        Ok(crate::richmenu::from_chat_bar(&bar.to_json()))
    }

    // -----------------------------------------------------------------------
    // Messages & Media
    // -----------------------------------------------------------------------

    /// Lists messages in a chat, oldest to newest, with `mentions_me` filled.
    pub fn list_messages(&self, chat_id: &str, limit: Option<usize>) -> Result<Vec<Message>> {
        let me = self.state.my_mid();
        let mut list = self.state.store().messages(chat_id, limit.unwrap_or(400))?;
        for m in &mut list {
            m.mentions_me = m
                .mentions
                .iter()
                .any(|s| s.all || s.mid.as_deref() == Some(me.as_str()));
        }
        Ok(list)
    }

    /// Sends a text message. In demo mode it is stored locally and emits
    /// `CoreEvent::MessagesChanged`.
    pub async fn send_text(
        &self,
        chat_id: &str,
        text: &str,
        mentions: Vec<MentionSpan>,
        reply_to: Option<String>,
        req_seq: Option<i64>,
        silent: bool,
    ) -> Result<Message> {
        if self.state.demo {
            let mut m = local_message(&self.state, chat_id, text, mentions);
            if let Ok(existing) = self.state.store().messages(chat_id, 1)
                && let Some(last) = existing.last()
                && m.created_time <= last.created_time
            {
                m.created_time = last.created_time + 1.0;
            }
            m.reply_to = reply_to;
            store_sent(&self.state, &m);
            return Ok(m);
        }
        let l = self
            .state
            .line()
            .await
            .ok_or_else(|| anyhow!("not_logged_in"))?;
        let mut input = MessageInput::text(text.to_string());
        if let Some(id) = reply_to.clone() {
            input = input.reply_to(id);
        }
        if let Some(meta) = convert::mention_metadata(&mentions) {
            input = input.metadata("MENTION", meta);
        }
        if let Some(seq) = req_seq {
            input = input.req_seq(seq);
        }
        input = input.silent(silent);
        let mut m = if line::is_square_chat(chat_id) {
            let my_member_mid = line::resolve_my_member_mid(&self.state, &l, chat_id).await;
            let sent = l
                .client
                .send_square_message(chat_id, input)
                .await
                .map_err(|e| anyhow!("{}", send_failed(&self.state, usage::Action::SentText, e)))?;
            usage::hit(usage::Action::SentText);
            let raw_msg = sent["createdSquareMessage"].get("message").unwrap_or(&sent);
            line::square_message_from_value(raw_msg, chat_id, my_member_mid.as_deref())
                .unwrap_or_else(|| {
                    let mut lm = local_message(&self.state, chat_id, text, mentions.clone());
                    if let Some(me) = my_member_mid {
                        lm.sender_id = Some(me);
                    }
                    lm
                })
        } else {
            let sent = l
                .client
                .send_message(chat_id, input)
                .await
                .map_err(|e| anyhow!("{}", send_failed(&self.state, usage::Action::SentText, e)))?;
            usage::hit(usage::Action::SentText);
            convert::message_from_json(&line::message_json(&sent.raw), &l.me, true)
                .unwrap_or_else(|| local_message(&self.state, chat_id, text, mentions.clone()))
        };
        m.chat_id = chat_id.to_string();
        m.mine = true;
        if m.text.is_empty() {
            m.text = text.to_string();
        }
        if m.mentions.is_empty() {
            m.mentions = mentions;
        }
        if m.reply_to.is_none() {
            m.reply_to = reply_to;
        }
        if m.created_time <= 0.0 {
            m.created_time = now_ms();
        }
        store_sent(&self.state, &m);
        Ok(m)
    }

    /// Sends raw image bytes (e.g. from clipboard paste).
    pub async fn send_image(&self, chat_id: &str, data: Vec<u8>, name: Option<&str>) -> Result<()> {
        if self.state.demo {
            bail!("ต้องเข้าสู่ระบบ LINE ก่อนส่งรูป");
        }
        let l = self
            .state
            .line()
            .await
            .ok_or_else(|| anyhow!("not_logged_in"))?;
        let file_name = name.filter(|n| !n.is_empty()).unwrap_or("paste.png");
        self.state.status(format!("กำลังส่ง {file_name}"));
        if line::is_square_chat(chat_id) {
            l.client
                .base
                .obs()
                .upload_obj_talk(chat_id, ObjType::Image, ObsFile::new(data).name(file_name), None, None)
                .await
                .map_err(|e| anyhow!("{}", send_failed(&self.state, usage::Action::SentFile, e)))?;
        } else {
            l.chat(chat_id)
                .send_image(data, Some(file_name))
                .await
                .map_err(|e| anyhow!("{}", send_failed(&self.state, usage::Action::SentFile, e)))?;
        }
        usage::hit(usage::Action::SentFile);
        self.state.status("เชื่อม LINE แล้ว");
        let _ = line::fetch_history(&self.state, chat_id).await;
        Ok(())
    }

    /// Sends a local file, image, GIF, video, or audio clip.
    pub async fn send_file(&self, chat_id: &str, path: &str, silent: bool) -> Result<()> {
        if self.state.demo {
            bail!("ต้องเข้าสู่ระบบ LINE ก่อนส่งไฟล์");
        }
        let l = self
            .state
            .line()
            .await
            .ok_or_else(|| anyhow!("not_logged_in"))?;
        if line::is_square_chat(chat_id) {
            let p = std::path::Path::new(path);
            let name = file_name(path).to_string();
            let kind = file_kind(path);
            if let Ok(meta) = tokio::fs::metadata(p).await
                && line_rs::obs::check_media_size(kind, meta.len() as usize).is_err()
            {
                bail!("{name}: {}", too_large(kind));
            }
            let data = tokio::fs::read(p).await.map_err(|e| anyhow!("เปิด {name} ไม่ได้: {e}"))?;
            let duration_ms = match kind {
                ObjType::Video => crate::probe::video(p).await.duration_ms,
                ObjType::Audio => crate::probe::audio(p).await.duration_ms,
                _ => None,
            };
            l.client
                .base
                .obs()
                .upload_obj_talk(chat_id, kind, ObsFile::new(data).name(name.clone()), None, duration_ms)
                .await
                .map_err(|e| anyhow!("ส่ง {name} ไม่สำเร็จ: {}", send_failed(&self.state, usage::Action::SentFile, e)))?;
            usage::hit(usage::Action::SentFile);
            let _ = line::fetch_history(&self.state, chat_id).await;
            return Ok(());
        }
        let f = prepare_file(&self.state, path, silent).await?;
        let res = l.chat(chat_id).send_media_with(f.kind, f.file, f.opts).await;
        sent_result(&self.state, &f.name, f.kind, res)?;
        let _ = line::fetch_history(&self.state, chat_id).await;
        Ok(())
    }

    /// Sends a sticker to `chat_id`.
    pub async fn send_sticker(&self, chat_id: &str, sticker: Sticker, silent: bool) -> Result<()> {
        if self.state.demo {
            bail!("ต้องเข้าสู่ระบบ LINE ก่อนส่งสติกเกอร์");
        }
        let l = self
            .state
            .line()
            .await
            .ok_or_else(|| anyhow!("not_logged_in"))?;
        let version = sticker.version.clone().unwrap_or_else(|| "1".into());
        let input = MessageInput::sticker(&sticker.package_id, &sticker.sticker_id, &version)
            .e2ee(false)
            .silent(silent);
        let sent_msg = if line::is_square_chat(chat_id) {
            let my_member_mid = line::resolve_my_member_mid(&self.state, &l, chat_id).await;
            let sent = l.client.send_square_message(chat_id, input).await.map_err(|e| {
                let owned = e.error_code() != Some(line_rs::ErrorCode::UserNotStickerOwner);
                let text = send_failed(&self.state, usage::Action::SentSticker, e);
                if owned {
                    anyhow!(text)
                } else {
                    anyhow!("sticker_not_owned")
                }
            })?;
            usage::hit(usage::Action::SentSticker);
            remember_sticker(&self.state, &sticker);
            let raw_msg = sent["createdSquareMessage"].get("message").unwrap_or(&sent);
            line::square_message_from_value(raw_msg, chat_id, my_member_mid.as_deref())
        } else {
            let sent = l.client.send_message(chat_id, input).await.map_err(|e| {
                let owned = e.error_code() != Some(line_rs::ErrorCode::UserNotStickerOwner);
                let text = send_failed(&self.state, usage::Action::SentSticker, e);
                if owned {
                    anyhow!(text)
                } else {
                    anyhow!("sticker_not_owned")
                }
            })?;
            usage::hit(usage::Action::SentSticker);
            remember_sticker(&self.state, &sticker);
            convert::message_from_json(&line::message_json(&sent.raw), &l.me, true)
        };
        if let Some(mut m) = sent_msg {
            m.chat_id = chat_id.to_string();
            m.mine = true;
            m.content_type = "STICKER".into();
            m.sticker_id = Some(sticker.sticker_id);
            m.sticker_package = Some(sticker.package_id);
            if m.created_time <= 0.0 {
                m.created_time = now_ms();
            }
            store_sent(&self.state, &m);
        }
        Ok(())
    }

    /// Sends a built-in LINE emoji (sticon) message to `chat_id`.
    pub async fn send_emoji(&self, chat_id: &str, emoji_id: &str) -> Result<Message> {
        let input = crate::emoji::input(emoji_id).map_err(|e| anyhow!(e))?;
        let text = input.text.clone().unwrap_or_default();
        let metadata = input.content_metadata.clone();
        let mut m = if self.state.demo {
            local_message(&self.state, chat_id, &text, Vec::new())
        } else if line::is_square_chat(chat_id) {
            let l = self
                .state
                .line()
                .await
                .ok_or_else(|| anyhow!("not_logged_in"))?;
            let my_member_mid = line::resolve_my_member_mid(&self.state, &l, chat_id).await;
            let sent = l
                .client
                .send_square_message(chat_id, input)
                .await
                .map_err(|e| anyhow!("{}", send_failed(&self.state, usage::Action::SentText, e)))?;
            usage::hit(usage::Action::SentText);
            let raw_msg = sent["createdSquareMessage"].get("message").unwrap_or(&sent);
            line::square_message_from_value(raw_msg, chat_id, my_member_mid.as_deref())
                .unwrap_or_else(|| {
                    let mut lm = local_message(&self.state, chat_id, &text, Vec::new());
                    if let Some(me) = my_member_mid {
                        lm.sender_id = Some(me);
                    }
                    lm
                })
        } else {
            let l = self
                .state
                .line()
                .await
                .ok_or_else(|| anyhow!("not_logged_in"))?;
            let sent = l
                .client
                .send_message(chat_id, input)
                .await
                .map_err(|e| anyhow!("{}", send_failed(&self.state, usage::Action::SentText, e)))?;
            usage::hit(usage::Action::SentText);
            convert::message_from_json(&line::message_json(&sent.raw), &l.me, true)
                .unwrap_or_else(|| local_message(&self.state, chat_id, &text, Vec::new()))
        };
        // Send responses can omit text/metadata. Preserve the native emoji locally.
        m.chat_id = chat_id.to_string();
        m.mine = true;
        m.text = text;
        m.content_type = "NONE".into();
        m.metadata.extend(metadata);
        if m.created_time <= 0.0 {
            m.created_time = now_ms();
        }
        store_sent(&self.state, &m);
        Ok(m)
    }

    /// Sends a bot/rich-menu postback action to `chat_id`.
    pub async fn send_postback(
        &self,
        chat_id: &str,
        message_id: Option<&str>,
        data: &str,
        display_text: Option<&str>,
    ) -> Result<()> {
        if self.state.demo {
            bail!("ต้องเข้าสู่ระบบ LINE ก่อน");
        }
        let l = self
            .state
            .line()
            .await
            .ok_or_else(|| anyhow!("not_logged_in"))?;
        let url = if line_rs::client::postback::is_postback_url(data) {
            data.to_string()
        } else {
            let mut p = line_rs::client::postback::Postback::new(data);
            p.display_text = display_text.map(str::to_string);
            p.url()
        };
        l.client
            .base
            .talk()
            .send_postback(line_rs::tv!({
                "request": {
                    "to": chat_id,
                    "messageId": message_id,
                    "url": url,
                }
            }))
            .await
            .map_err(|e| anyhow!("{e}"))?;
        Ok(())
    }

    /// Resolves (or fetches) the `threadMid` for a root message and loads its replies.
    pub async fn open_thread(
        &self,
        chat_id: &str,
        root_message_id: &str,
        thread_mid: Option<String>,
    ) -> Result<String> {
        if self.state.demo {
            let tid = thread_mid.unwrap_or_else(|| format!("t_demo_{root_message_id}"));
            let _ = self
                .state
                .store()
                .upsert_thread(&tid, chat_id, root_message_id, None);
            self.state.messages_changed(chat_id);
            return Ok(tid);
        }
        line::open_thread(&self.state, chat_id, root_message_id, thread_mid).await
    }

    /// Sends a text message inside an OpenChat thread.
    pub async fn send_thread_text(
        &self,
        chat_id: &str,
        thread_mid: &str,
        text: &str,
        mentions: Vec<MentionSpan>,
        reply_to: Option<String>,
    ) -> Result<Message> {
        if self.state.demo {
            let mut m = local_message(&self.state, thread_mid, text, mentions);
            m.reply_to = reply_to;
            m.thread_mid = Some(thread_mid.to_string());
            let mut store = self.state.store();
            let _ = store.upsert_messages(std::slice::from_ref(&m));
            let _ = store.bump_thread_count(thread_mid, None);
            drop(store);
            self.state.messages_changed(thread_mid);
            self.state.messages_changed(chat_id);
            return Ok(m);
        }
        let l = self
            .state
            .line()
            .await
            .ok_or_else(|| anyhow!("not_logged_in"))?;
        let my_member_mid = line::resolve_my_member_mid(&self.state, &l, chat_id).await;
        let seq = l.client.base.get_reqseq("sq").await?;
        let mut message = line_rs::tv!({
            "to": chat_id,
            "text": text,
            "contentType": "NONE",
            "toType": "SQUARE_THREAD",
        });
        let mut meta = line_rs::thrift::Map::new();
        if let Some(m) = convert::mention_metadata(&mentions) {
            meta.insert("MENTION".into(), line_rs::thrift::Value::String(m));
        }
        if !meta.is_empty() {
            message.insert("contentMetadata", line_rs::thrift::Value::Struct(meta));
        }
        if let Some(ref rel) = reply_to {
            message.insert("relatedMessageId", rel.clone());
            message.insert("relatedMessageServiceCode", "SQUARE");
            message.insert("messageRelationType", "REPLY");
        }
        let mut thread_message = line_rs::thrift::Value::object();
        thread_message.insert("message", message);
        let mut req = line_rs::tv!({
            "reqSeq": seq,
            "chatMid": chat_id,
            "threadMid": thread_mid,
        });
        req.insert("threadMessage", thread_message);
        let mut args = line_rs::thrift::Value::object();
        args.insert("request", req);
        let sent = l
            .client
            .base
            .square()
            .send_square_thread_message(args)
            .await
            .map_err(|e| anyhow!("{}", send_failed(&self.state, usage::Action::SentText, e)))?;
        usage::hit(usage::Action::SentText);
        let raw_msg = sent["createdThreadMessage"].get("message").unwrap_or(&sent);
        let mut m = line::square_message_from_value(raw_msg, thread_mid, my_member_mid.as_deref())
            .unwrap_or_else(|| {
                let mut lm = local_message(&self.state, thread_mid, text, mentions.clone());
                if let Some(me) = my_member_mid {
                    lm.sender_id = Some(me);
                }
                lm
            });
        m.chat_id = thread_mid.to_string();
        m.thread_mid = Some(thread_mid.to_string());
        m.mine = true;
        if m.text.is_empty() {
            m.text = text.to_string();
        }
        if m.mentions.is_empty() {
            m.mentions = mentions;
        }
        if m.reply_to.is_none() {
            m.reply_to = reply_to;
        }
        if m.created_time <= 0.0 {
            m.created_time = now_ms();
        }
        {
            let mut store = self.state.store();
            let _ = store.upsert_messages(std::slice::from_ref(&m));
            let _ = store.bump_thread_count(thread_mid, None);
        }
        self.state.messages_changed(thread_mid);
        self.state.messages_changed(chat_id);
        Ok(m)
    }

    /// Marks an OpenChat thread as read up to `message_id`.
    pub async fn mark_thread_read(
        &self,
        chat_id: &str,
        thread_mid: &str,
        message_id: &str,
    ) -> Result<()> {
        if self.state.demo {
            return Ok(());
        }
        let Some(l) = self.state.line().await else {
            return Ok(());
        };
        let _ = l
            .client
            .base
            .square()
            .mark_as_read(line_rs::tv!({
                "request": {
                    "squareChatMid": chat_id,
                    "threadMid": thread_mid,
                    "messageId": message_id,
                }
            }))
            .await;
        Ok(())
    }

    /// Sets (`Some`) or removes (`None`) the current user's reaction.
    pub async fn react(
        &self,
        chat_id: &str,
        message_id: &str,
        reaction: Option<&str>,
    ) -> Result<()> {
        usage::hit(usage::Action::Reacted);
        let is_thread = line::is_square_thread(chat_id);
        let is_square = line::is_square_chat(chat_id);
        let parent_chat_id = if is_thread {
            self.state
                .store()
                .thread_parent(chat_id)
                .ok()
                .flatten()
                .map(|(p, _)| p)
        } else {
            None
        };
        let square_chat_mid = parent_chat_id.as_deref().unwrap_or(chat_id).to_string();
        let me = if is_square {
            self.state
                .store()
                .my_member_mid(&square_chat_mid)
                .ok()
                .flatten()
                .unwrap_or_else(|| self.state.my_mid())
        } else {
            self.state.my_mid()
        };
        let previous = self
            .state
            .store()
            .message(message_id)
            .ok()
            .flatten()
            .and_then(|m| {
                m.reactions
                    .into_iter()
                    .find(|r| r.user_id == me)
                    .map(|r| r.reaction)
            });
        let kind = match reaction {
            Some(name) => Some(
                ReactionType::from_name(name).ok_or_else(|| anyhow!("bad_reaction: {name}"))?,
            ),
            None => None,
        };
        line::apply_reaction(&self.state, message_id, &me, reaction);
        if self.state.demo {
            let _ = chat_id;
            return Ok(());
        }
        let result: Result<()> = async {
            let l = self
                .state
                .line()
                .await
                .ok_or_else(|| anyhow!("not_logged_in"))?;
            if !reads::is_numeric_id(message_id) {
                bail!("bad_message_id");
            }
            if is_square {
                let reaction_type = match kind {
                    Some(k) => k as i64,
                    None => ReactionType::Undo as i64,
                };
                let mut req = line_rs::tv!({
                    "reqSeq": 0,
                    "squareChatMid": square_chat_mid,
                    "messageId": message_id,
                    "reactionType": reaction_type,
                });
                if is_thread {
                    req.insert("threadMid", chat_id);
                }
                let mut args = line_rs::thrift::Value::object();
                args.insert("request", req);
                return l
                    .client
                    .base
                    .square()
                    .react_to_message(args)
                    .await
                    .map(|_| ())
                    .map_err(|e| anyhow!("{e}"));
            }
            let msg = l.talk_message(message_id);
            match kind {
                Some(k) => msg.react(k).await.map_err(|e| anyhow!("{e}")),
                None => msg.cancel_reaction().await.map_err(|e| anyhow!("{e}")),
            }
        }
        .await;
        if let Err(e) = result {
            line::apply_reaction(&self.state, message_id, &me, previous.as_deref());
            bail!("ส่ง reaction ไม่สำเร็จ: {e}");
        }
        Ok(())
    }

    /// Unsends a message. In demo mode it marks the message unsent locally.
    pub async fn unsend(&self, message_id: &str) -> Result<()> {
        if self.state.demo {
            line::apply_unsend(&self.state, message_id);
            return Ok(());
        }
        actions::unsend(&self.state, message_id)
            .await
            .map_err(|e| anyhow!("ยกเลิกข้อความไม่สำเร็จ: {e}"))
    }

    /// Forwards a message to one or more chats, returning any failures.
    pub async fn forward(
        &self,
        chat_id: &str,
        message_id: &str,
        to: &[String],
    ) -> Result<Vec<SendFailure>> {
        if self.state.demo {
            bail!("ต้องเข้าสู่ระบบ LINE ก่อน");
        }
        let failed = actions::forward(&self.state, chat_id, message_id, to).await;
        Ok(failed
            .into_iter()
            .map(|(chat_id, error)| SendFailure { chat_id, error })
            .collect())
    }

    /// Shares a contact card with one or more chats, returning any failures.
    pub async fn share_contact(
        &self,
        mid: &str,
        name: &str,
        to: &[String],
    ) -> Result<Vec<SendFailure>> {
        if self.state.demo {
            bail!("ต้องเข้าสู่ระบบ LINE ก่อน");
        }
        let failed = actions::share_contact(&self.state, mid, name, to).await;
        Ok(failed
            .into_iter()
            .map(|(chat_id, error)| SendFailure { chat_id, error })
            .collect())
    }

    /// Lists bookmarks for `chat_id`, or all bookmarks when `None`.
    pub fn bookmarks(&self, chat_id: Option<&str>) -> Result<Vec<Bookmark>> {
        self.state.store().bookmarks(chat_id)
    }

    /// Adds or removes a private local bookmark on a message.
    pub fn toggle_bookmark(
        &self,
        chat_id: &str,
        message_id: &str,
        text: &str,
        bookmarked: bool,
    ) -> Result<bool> {
        let on = self
            .state
            .store()
            .set_bookmark(chat_id, message_id, text, bookmarked)?;
        self.state.bookmarks_changed();
        Ok(on)
    }

    // -----------------------------------------------------------------------
    // Search & Media Load
    // -----------------------------------------------------------------------

    /// Searches chats, messages (via FTS5), and files across the store.
    pub fn search(&self, query: &str, kinds: &[SearchKind]) -> Result<Vec<SearchHit>> {
        usage::hit(usage::Action::Searched);
        self.state.store().search(query, kinds)
    }

    /// Searches messages within a single chat.
    pub fn search_in_chat(&self, chat_id: &str, query: &str) -> Result<Vec<SearchHit>> {
        let hits = self.search(query, &[SearchKind::Message])?;
        Ok(hits
            .into_iter()
            .filter(|h| h.chat_id == chat_id)
            .collect())
    }

    /// Loads decrypted avatar image bytes for `mid`.
    pub async fn load_avatar_bytes(&self, mid: &str) -> Result<Vec<u8>> {
        media::load_avatar_bytes(&self.state, mid).await
    }

    /// Loads decrypted media bytes for a message (`thumb = true` for preview).
    pub async fn load_media_bytes(&self, msg_id: &str, thumb: bool) -> Result<Vec<u8>> {
        media::load_media_bytes(&self.state, msg_id, thumb).await
    }

    /// Loads sticker image bytes.
    pub async fn load_sticker_bytes(&self, sticker_id: &str) -> Result<Vec<u8>> {
        media::load_sticker_bytes(&self.state, sticker_id).await
    }

    // -- Calendar -----------------------------------------------------------

    /// Returns the last cached calendar payload for `key` (`chat_id` or `"all"`).
    pub fn cached_calendar(&self, key: &str) -> Option<actions::AllCalendars> {
        if self.state.demo {
            return None;
        }
        actions::cached_calendar(&self.state, key)
    }

    /// Loads events for a single chat's calendar.
    pub async fn calendar_events(&self, chat_id: &str) -> Result<Vec<actions::CalendarEvent>> {
        usage::hit(usage::Action::OpenedCalendar);
        if self.state.demo {
            return Ok(demo::calendar_events(chat_id));
        }
        actions::mark_calendar_used(&self.state);
        actions::calendar_events(&self.state, chat_id).await
    }

    /// Loads every visible calendar and its events at once.
    pub async fn all_calendar_events(&self) -> Result<actions::AllCalendars> {
        usage::hit(usage::Action::OpenedCalendar);
        if self.state.demo {
            return Ok(demo::all_calendar_events());
        }
        actions::mark_calendar_used(&self.state);
        actions::all_calendar_events(&self.state).await
    }

    /// Creates a new event on a chat's (or personal `cal:`) calendar.
    pub async fn create_calendar_event(
        &self,
        chat_id: &str,
        event: &actions::CalendarEventInput,
        notify: bool,
    ) -> Result<()> {
        if self.state.demo {
            demo::save_calendar_event(chat_id, None, event);
            return Ok(());
        }
        actions::create_calendar_event(&self.state, chat_id, event, notify).await
    }

    /// Updates an existing event on a calendar.
    pub async fn update_calendar_event(
        &self,
        chat_id: &str,
        event_id: &str,
        updated_at: i64,
        event: &actions::CalendarEventInput,
        notify: bool,
    ) -> Result<()> {
        if self.state.demo {
            demo::save_calendar_event(chat_id, Some(event_id), event);
            return Ok(());
        }
        actions::update_calendar_event(&self.state, chat_id, event_id, updated_at, event, notify)
            .await
    }

    /// Deletes an event from a calendar.
    pub async fn delete_calendar_event(
        &self,
        chat_id: &str,
        event_id: &str,
        updated_at: i64,
        notify: bool,
    ) -> Result<()> {
        if self.state.demo {
            demo::delete_calendar_event(chat_id, event_id);
            return Ok(());
        }
        actions::delete_calendar_event(&self.state, chat_id, event_id, updated_at, notify).await
    }

    /// Accepts or declines an invitation to a calendar event (or one occurrence).
    pub async fn respond_calendar_invitation(
        &self,
        chat_id: &str,
        event_id: &str,
        recur_id: Option<i64>,
        accept: bool,
        updated_at: i64,
    ) -> Result<()> {
        if self.state.demo {
            demo::respond_calendar_invitation(chat_id, event_id, accept);
            return Ok(());
        }
        actions::respond_calendar_invitation(
            &self.state,
            chat_id,
            event_id,
            recur_id,
            accept,
            updated_at,
        )
        .await
    }
}

// ---------------------------------------------------------------------------
// Internal helpers
// ---------------------------------------------------------------------------

async fn acknowledge(state: &Arc<AppState>, chat_id: &str) {
    let Some(l) = state.line().await else { return };
    let last = state
        .store()
        .messages(chat_id, 1)
        .ok()
        .and_then(|mut m| m.pop());
    if let Some(last) = last {
        if line::is_square_chat(chat_id) {
            let _ = l
                .client
                .base
                .square()
                .mark_as_read(line_rs::tv!({"request": {"squareChatMid": chat_id, "messageId": last.id}}))
                .await;
        } else {
            let _ = l.chat(chat_id).mark_as_read(&last.id).await;
        }
    }
}

fn send_failed(state: &AppState, action: usage::Action, e: impl Into<line_rs::Error>) -> String {
    let e = e.into();
    tracing::warn!("{} failed: {}", action.name(), e.full_message());
    analytics::failed_with(
        &state.store(),
        state.demo,
        analytics::Failure::Send(action),
        &e,
    );
    if matches!(&e, line_rs::Error::Crypto(m) if m.contains("E2EE self-check failed")) {
        return "ผู้รับจะเปิดข้อความที่เข้ารหัสนี้ไม่ได้ จึงยังไม่ได้ส่ง ลองออกจากระบบแล้วเข้าสู่ระบบใหม่"
            .into();
    }
    e.to_string()
}

fn local_message(
    state: &AppState,
    chat_id: &str,
    text: &str,
    mentions: Vec<MentionSpan>,
) -> Message {
    let ms = now_ms();
    Message {
        id: format!("local-{}", ms as u64),
        chat_id: chat_id.into(),
        text: text.into(),
        content_type: "NONE".into(),
        created_time: ms,
        mine: true,
        sender_id: Some(state.my_mid()),
        mentions,
        ..Default::default()
    }
}

fn store_sent(state: &AppState, msg: &Message) {
    let _ = state.store().upsert_messages(std::slice::from_ref(msg));
    line::refresh_preview(state, &msg.chat_id);
    state.messages_changed(&msg.chat_id);
}

fn remember_sticker(state: &AppState, sticker: &Sticker) {
    const RECENT_KEY: &str = "recent_stickers";
    const RECENT_LIMIT: usize = 24;
    let store = state.store();
    let mut list: Vec<Sticker> = store
        .get_kv(RECENT_KEY)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    list.retain(|s| s.sticker_id != sticker.sticker_id);
    list.insert(0, sticker.clone());
    list.truncate(RECENT_LIMIT);
    if let Ok(json) = serde_json::to_string(&list) {
        let _ = store.set_kv(RECENT_KEY, &json);
    }
}

fn media_kind(ext: &str) -> ObjType {
    match ext {
        "jpg" | "jpeg" | "png" | "webp" | "heic" => ObjType::Image,
        "gif" => ObjType::Gif,
        "mp4" | "mov" | "m4v" => ObjType::Video,
        "m4a" | "aac" | "mp3" => ObjType::Audio,
        _ => ObjType::File,
    }
}

fn file_kind(path: &str) -> ObjType {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    media_kind(&ext)
}

fn file_name(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
}

fn too_large(kind: ObjType) -> String {
    match kind {
        ObjType::Video => "วิดีโอใหญ่เกิน 200MB ส่งเป็นวิดีโอไม่ได้".into(),
        _ => "ไฟล์ใหญ่เกิน 1GB ส่งไม่ได้".into(),
    }
}

struct Prepared {
    name: String,
    kind: ObjType,
    file: ObsFile,
    opts: MediaOptions,
}

async fn prepare_file(s: &AppState, path: &str, silent: bool) -> Result<Prepared> {
    let p = Path::new(path);
    let name = file_name(path).to_string();
    let kind = file_kind(path);
    if let Ok(meta) = tokio::fs::metadata(p).await
        && line_rs::obs::check_media_size(kind, meta.len() as usize).is_err()
    {
        analytics::failed(
            &s.store(),
            s.demo,
            analytics::Failure::Send(usage::Action::SentFile),
            "too large",
        );
        bail!("{name}: {}", too_large(kind));
    }
    let data = tokio::fs::read(p).await.map_err(|e| {
        let text = send_failed(s, usage::Action::SentFile, e);
        anyhow!("เปิด {name} ไม่ได้: {text}")
    })?;
    let mut opts = MediaOptions::new().silent(silent);
    match kind {
        ObjType::Gif => opts = opts.animated(true),
        ObjType::Image => {
            let p = probe::image(p).await;
            if let (Some(w), Some(h)) = (p.width, p.height) {
                opts = opts.size(w, h);
            }
            if let Some(jpeg) = p.preview {
                opts = opts.preview(jpeg);
            }
        }
        ObjType::Video => {
            let p = probe::video(p).await;
            if let Some(ms) = p.duration_ms {
                opts = opts.duration_ms(ms);
            }
            if let Some(jpeg) = p.preview {
                opts = opts.preview(jpeg);
            }
        }
        ObjType::Audio => {
            let p = probe::audio(p).await;
            if let Some(ms) = p.duration_ms {
                opts = opts.duration_ms(ms);
            }
        }
        ObjType::File => {}
    }
    let file = ObsFile::new(data).name(name.clone());
    Ok(Prepared {
        name,
        kind,
        file,
        opts,
    })
}

fn sent_result(
    s: &AppState,
    name: &str,
    kind: ObjType,
    res: line_rs::Result<line_rs::obs::SentMedia>,
) -> Result<()> {
    match res {
        Ok(_) => {
            usage::hit(usage::Action::SentFile);
            Ok(())
        }
        Err(e) => {
            let large = matches!(&e, line_rs::Error::Internal { kind, .. } if kind == "MediaTooLarge");
            let text = send_failed(s, usage::Action::SentFile, e);
            if large {
                bail!("{name}: {}", too_large(kind));
            }
            bail!("ส่ง {name} ไม่สำเร็จ: {text}");
        }
    }
}
