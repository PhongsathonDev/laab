//! Virtualized message timeline backed by `gpui::list` (`ListAlignment::Bottom`).
//!
//! Renders messages oldest-to-newest, auto-sticks to the bottom on open and on
//! own new messages, pages older messages when scrolled to the top, and keeps
//! read marks / group members updated via `CoreEvent`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use gpui::{
    AnyElement, ClipboardItem, Context, EventEmitter, FollowMode, InteractiveElement,
    IntoElement, ListAlignment, ListState, ParentElement, Pixels, Point,
    StatefulInteractiveElement, Styled, Window, div, list, px,
};
use laab_core::model::{Chat, ChatMember, Message};
use laab_core::service::LaabService;

use crate::components::audio_player::{self, AudioToggleCallback};
use crate::components::context_menu::{
    ContextMenuItem, ContextMenuState, MenuAction, render_context_menu,
};
use crate::components::flex_card::FlexActionCallback;
use crate::components::reactions::{my_reaction, render_reaction_picker};
use crate::components::rich_text::{MentionCallback, TextSpanAction};
use crate::runtime::TokioBridge;
use crate::theme::Theme;
use crate::views::bookmarks::bookmark_snippet;
use crate::views::message_row::{
    FileOpenCallback, MessageMenuCallback, RowCallbacks, RowRenderContext, StringCallback,
    TimelineRow, build_rows, copyable_text, open_local_path, render_timeline_row,
    reveal_in_explorer,
};

/// Initial message limit loaded per chat.
const DEFAULT_MESSAGE_LIMIT: usize = 200;
/// Additional messages requested each time the user scrolls to the top.
const OLDER_PAGE_STEP: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OlderState {
    Idle,
    Loading,
    End,
}

/// Events emitted by [`TimelineView`] up to [`crate::views::chat_view::ChatView`].
#[derive(Debug, Clone)]
pub enum TimelineEvent {
    Reply {
        message: Message,
        sender_name: String,
    },
    OpenThread(Message),
    Forward(Message),
    Notice(String),
    AnnouncementsChanged,
}

#[derive(Debug, Clone)]
struct ReactionPickerState {
    message_id: String,
    position: Point<Pixels>,
    current: Option<String>,
}

/// Virtualized timeline view for a single active chat.
pub struct TimelineView {
    service: LaabService,
    bridge: TokioBridge,
    chat: Option<Chat>,
    my_mid: String,
    my_name: String,
    messages: Vec<Message>,
    reads: HashMap<String, String>,
    members: Vec<ChatMember>,
    people: HashMap<String, (String, Option<String>)>,
    chat_names: HashMap<String, String>,
    bookmarked_ids: HashSet<String>,
    rows: Vec<TimelineRow>,
    limit: usize,
    older_state: OlderState,
    unread_from: Option<String>,
    open_readers_msg_id: Option<String>,
    open_reactions_msg_id: Option<String>,
    focused_msg_id: Option<String>,
    search_query: Option<String>,
    context_menu: Option<ContextMenuState>,
    reaction_picker: Option<ReactionPickerState>,
    away_from_bottom: bool,
    list_state: ListState,
    on_notice: StringCallback,
}

impl EventEmitter<TimelineEvent> for TimelineView {}

impl TimelineView {
    pub fn new(
        service: LaabService,
        bridge: TokioBridge,
        my_mid: Option<String>,
        my_name: Option<String>,
        on_notice: StringCallback,
        cx: &mut Context<Self>,
    ) -> Self {
        let list_state = ListState::new(0, ListAlignment::Bottom, px(320.0));
        list_state.set_follow_mode(FollowMode::Tail);

        let weak = cx.entity().downgrade();
        list_state.set_scroll_handler(move |event, _window, cx| {
            let away = !event.is_following_tail && event.visible_range.end < event.count;
            let hit_top = event.is_scrolled && event.visible_range.start == 0 && event.count > 0;
            let weak = weak.clone();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |this, cx| {
                    if this.away_from_bottom != away {
                        this.away_from_bottom = away;
                        cx.notify();
                    }
                    if hit_top {
                        this.load_older(cx);
                    }
                });
            });
        });

        let mut this = Self {
            service,
            bridge,
            chat: None,
            my_mid: my_mid.unwrap_or_else(|| "me".into()),
            my_name: my_name.unwrap_or_else(|| "คุณ".into()),
            messages: Vec::new(),
            reads: HashMap::new(),
            members: Vec::new(),
            people: HashMap::new(),
            chat_names: HashMap::new(),
            bookmarked_ids: HashSet::new(),
            rows: Vec::new(),
            limit: DEFAULT_MESSAGE_LIMIT,
            older_state: OlderState::Idle,
            unread_from: None,
            open_readers_msg_id: None,
            open_reactions_msg_id: None,
            focused_msg_id: None,
            search_query: None,
            context_menu: None,
            reaction_picker: None,
            away_from_bottom: false,
            list_state,
            on_notice,
        };
        this.refresh_people();
        this
    }

    pub fn set_identity(&mut self, mid: Option<String>, name: Option<String>) {
        self.my_mid = mid.unwrap_or_else(|| "me".into());
        self.my_name = name.unwrap_or_else(|| "คุณ".into());
    }

    pub fn active_chat_id(&self) -> Option<&str> {
        self.chat.as_ref().map(|c| c.id.as_str())
    }

    pub fn member_count(&self) -> Option<i64> {
        let chat = self.chat.as_ref()?;
        if !self.is_group() {
            return None;
        }
        chat.member_count.or(if self.members.is_empty() {
            None
        } else {
            Some(self.members.len() as i64)
        })
    }

    pub fn is_square(&self) -> bool {
        self.chat
            .as_ref()
            .is_some_and(|c| c.kind == "square" || laab_core::line::is_square_chat(&c.id))
    }

    pub fn is_group(&self) -> bool {
        self.chat.as_ref().is_some_and(|c| {
            c.kind == "group"
                || c.kind == "square"
                || c.id.starts_with('c')
                || c.id.starts_with('r')
                || laab_core::line::is_square_chat(&c.id)
        })
    }

    /// Switches the timeline to a new chat (or clears it when `None`).
    pub fn set_chat(&mut self, chat: Option<Chat>, cx: &mut Context<Self>) {
        let changed = self.chat.as_ref().map(|c| c.id.as_str()) != chat.as_ref().map(|c| c.id.as_str());
        self.chat = chat;
        if !changed {
            return;
        }

        self.limit = DEFAULT_MESSAGE_LIMIT;
        self.older_state = OlderState::Idle;
        self.unread_from = None;
        self.open_readers_msg_id = None;
        self.open_reactions_msg_id = None;
        self.focused_msg_id = None;
        self.search_query = None;
        self.context_menu = None;
        self.reaction_picker = None;
        self.away_from_bottom = false;
        self.members.clear();
        self.reads.clear();
        self.messages.clear();
        self.bookmarked_ids.clear();
        self.rows.clear();

        if self.chat.is_some() {
            self.refresh_people();
            self.load_members_local();
            self.load_reads_local();
            self.load_bookmarks_local();
            self.load_messages_local(true);
            self.ensure_members_loaded(cx);
        } else {
            self.list_state.reset(0);
        }
        cx.notify();
    }

    /// Reloads bookmarked message IDs for the active chat.
    pub fn reload_bookmarks(&mut self, cx: &mut Context<Self>) {
        self.load_bookmarks_local();
        cx.notify();
    }

    fn load_bookmarks_local(&mut self) {
        let Some(chat_id) = self.active_chat_id() else {
            self.bookmarked_ids.clear();
            return;
        };
        self.bookmarked_ids = self
            .service
            .bookmarks(Some(chat_id))
            .map(|list| list.into_iter().map(|b| b.message_id).collect())
            .unwrap_or_default();
    }

    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// Updates the in-chat search highlight query and optionally focuses the active match.
    pub fn set_search_highlight(
        &mut self,
        query: Option<String>,
        active_msg_id: Option<String>,
        scroll_to_active: bool,
        cx: &mut Context<Self>,
    ) {
        self.search_query = query.filter(|q| !q.trim().is_empty());
        if scroll_to_active {
            if let Some(mid) = active_msg_id.as_deref() {
                self.focus_message(mid, cx);
                return;
            }
            self.focused_msg_id = None;
        } else if active_msg_id.is_none() {
            self.focused_msg_id = None;
        }
        cx.notify();
    }

    /// Scrolls to and highlights a specific message inside the active chat.
    pub fn focus_message(&mut self, msg_id: &str, cx: &mut Context<Self>) -> bool {
        let Some(ix) = self.rows.iter().position(|row| match row {
            TimelineRow::Message { message, .. } => message.id == msg_id,
            TimelineRow::PhotoGroup { photos, .. } => photos.iter().any(|p| p.id == msg_id),
            _ => false,
        }) else {
            return false;
        };
        self.focused_msg_id = Some(msg_id.to_string());
        self.list_state.scroll_to_reveal_item(ix);
        cx.notify();
        true
    }

    pub fn resolve_name(&self, mid: &str) -> String {
        if mid == self.my_mid || mid == "me" {
            return self.my_name.clone();
        }
        if let Some(m) = self.members.iter().find(|m| m.mid == mid)
            && !m.name.is_empty()
        {
            return m.name.clone();
        }
        if let Some((name, _)) = self.people.get(mid)
            && !name.is_empty()
        {
            return name.clone();
        }
        if let Some(name) = self.chat_names.get(mid)
            && !name.is_empty()
        {
            return name.clone();
        }
        "สมาชิก".into()
    }

    fn open_message_menu(&mut self, msg: Message, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.reaction_picker = None;
        let weak = cx.entity().downgrade();
        let mut items: Vec<ContextMenuItem> = Vec::new();
        let copy_text = copyable_text(&msg);
        let can_copy = !copy_text.is_empty();
        let is_bookmarked = self.bookmarked_ids.contains(&msg.id);
        let is_group = self.is_group();
        let can_save = matches!(
            msg.content_type.as_str(),
            "IMAGE" | "VIDEO" | "FILE" | "AUDIO"
        );
        let can_unsend = msg.mine && msg.unsent == 0;

        // Reply
        {
            let w = weak.clone();
            let m = msg.clone();
            items.push(ContextMenuItem::action(
                "ตอบกลับ",
                Rc::new(move |_, cx| {
                    let _ = w.update(cx, |this, cx| {
                        let sender = if m.mine {
                            this.my_name.clone()
                        } else {
                            m.sender_id
                                .as_deref()
                                .map(|id| this.resolve_name(id))
                                .unwrap_or_else(|| "สมาชิก".into())
                        };
                        cx.emit(TimelineEvent::Reply {
                            message: m.clone(),
                            sender_name: sender,
                        });
                    });
                }),
            ));
        }

        // Copy text
        if can_copy {
            let w = weak.clone();
            let text = copy_text.clone();
            items.push(ContextMenuItem::action(
                "คัดลอกข้อความ",
                Rc::new(move |_, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    let _ = w.update(cx, |_, cx| {
                        cx.emit(TimelineEvent::Notice("คัดลอกข้อความแล้ว".into()));
                    });
                }),
            ));
        }

        // Reactions
        {
            let w = weak.clone();
            let msg_id = msg.id.clone();
            let current = my_reaction(&msg.reactions, &self.my_mid).map(str::to_string);
            items.push(ContextMenuItem::action(
                "รีแอคชัน",
                Rc::new(move |_, cx| {
                    let _ = w.update(cx, |this, cx| {
                        this.reaction_picker = Some(ReactionPickerState {
                            message_id: msg_id.clone(),
                            position,
                            current: current.clone(),
                        });
                        cx.notify();
                    });
                }),
            ));
        }

        // Forward
        {
            let w = weak.clone();
            let m = msg.clone();
            items.push(ContextMenuItem::action(
                "ส่งต่อ",
                Rc::new(move |_, cx| {
                    let _ = w.update(cx, |_, cx| {
                        cx.emit(TimelineEvent::Forward(m.clone()));
                    });
                }),
            ));
        }

        // Bookmark
        {
            let w = weak.clone();
            let m = msg.clone();
            let label = if is_bookmarked {
                "ลบบุ๊กมาร์ก"
            } else {
                "บุ๊กมาร์ก"
            };
            items.push(ContextMenuItem::action(
                label,
                Rc::new(move |_, cx| {
                    let _ = w.update(cx, |this, cx| {
                        this.toggle_bookmark(&m, !is_bookmarked, cx);
                    });
                }),
            ));
        }

        // OpenChat Thread
        if self.is_square() && msg.unsent == 0 {
            let w = weak.clone();
            let m = msg.clone();
            items.push(ContextMenuItem::action(
                "ตอบในเธรด",
                Rc::new(move |_, cx| {
                    let _ = w.update(cx, |_, cx| {
                        cx.emit(TimelineEvent::OpenThread(m.clone()));
                    });
                }),
            ));
        }

        // Announce (Talk groups only, text messages)
        if is_group
            && !self.is_square()
            && msg.content_type == "NONE"
            && !msg.text.trim().is_empty()
            && msg.unsent == 0
        {
            let w = weak.clone();
            let m = msg.clone();
            items.push(ContextMenuItem::action(
                "ประกาศ",
                Rc::new(move |_, cx| {
                    let _ = w.update(cx, |this, cx| {
                        this.announce_message(&m, cx);
                    });
                }),
            ));
        }

        // Save file as...
        if can_save {
            let w = weak.clone();
            let m = msg.clone();
            items.push(ContextMenuItem::action(
                "บันทึกไฟล์เป็น…",
                Rc::new(move |_, cx| {
                    let _ = w.update(cx, |this, cx| {
                        this.save_file_as(m.clone(), cx);
                    });
                }),
            ));
        }

        // Unsend
        if can_unsend {
            items.push(ContextMenuItem::Separator);
            let w = weak;
            let msg_id = msg.id.clone();
            items.push(ContextMenuItem::danger(
                "ยกเลิกข้อความ",
                Rc::new(move |_, cx| {
                    let _ = w.update(cx, |this, cx| {
                        this.unsend_message(&msg_id, cx);
                    });
                }),
            ));
        }

        self.context_menu = Some(ContextMenuState::new(position, items));
        cx.notify();
    }

    fn react_to_message(
        &mut self,
        msg_id: &str,
        reaction: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(chat_id) = self.active_chat_id().map(str::to_string) else {
            return;
        };
        let service = self.service.clone();
        let bridge = self.bridge.clone();
        let mid = msg_id.to_string();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move {
                    service.react(&chat_id, &mid, reaction.as_deref()).await
                })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            if let Err(err) = res {
                let _ = this.update(cx, |_, cx| {
                    cx.emit(TimelineEvent::Notice(err.to_string()));
                });
            }
        })
        .detach();
    }

    fn toggle_bookmark(&mut self, msg: &Message, bookmarked: bool, cx: &mut Context<Self>) {
        let snippet = bookmark_snippet(msg);
        match self
            .service
            .toggle_bookmark(&msg.chat_id, &msg.id, &snippet, bookmarked)
        {
            Ok(_) => {
                self.load_bookmarks_local();
                cx.emit(TimelineEvent::Notice(if bookmarked {
                    "เพิ่มบุ๊กมาร์กแล้ว".into()
                } else {
                    "ลบบุ๊กมาร์กแล้ว".into()
                }));
                cx.notify();
            }
            Err(err) => {
                cx.emit(TimelineEvent::Notice(format!("บันทึกบุ๊กมาร์กไม่สำเร็จ: {err}")));
            }
        }
    }

    fn unsend_message(&mut self, msg_id: &str, cx: &mut Context<Self>) {
        let service = self.service.clone();
        let bridge = self.bridge.clone();
        let mid = msg_id.to_string();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move { service.unsend(&mid).await })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |_, cx| match res {
                Ok(()) => cx.emit(TimelineEvent::Notice("ยกเลิกข้อความแล้ว".into())),
                Err(err) => cx.emit(TimelineEvent::Notice(err.to_string())),
            });
        })
        .detach();
    }

    fn announce_message(&mut self, msg: &Message, cx: &mut Context<Self>) {
        if self.service.state.demo {
            cx.emit(TimelineEvent::Notice(
                "โหมด Demo ยังไม่รองรับการสร้างประกาศใหม่".into(),
            ));
            return;
        }
        let state = self.service.state.clone();
        let bridge = self.bridge.clone();
        let chat_id = msg.chat_id.clone();
        let msg_id = msg.id.clone();
        let text = msg.text.clone();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move {
                    laab_core::actions::announce(&state, &chat_id, &msg_id, &text).await
                })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |_, cx| match res {
                Ok(()) => {
                    cx.emit(TimelineEvent::AnnouncementsChanged);
                    cx.emit(TimelineEvent::Notice("เพิ่มประกาศแล้ว".into()));
                }
                Err(err) => cx.emit(TimelineEvent::Notice(format!("เพิ่มประกาศไม่สำเร็จ: {err}"))),
            });
        })
        .detach();
    }

    fn save_file_as(&mut self, msg: Message, cx: &mut Context<Self>) {
        let default_name = msg
            .file_name
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| match msg.content_type.as_str() {
                "IMAGE" => format!("{}.jpg", msg.id),
                "VIDEO" => format!("{}.mp4", msg.id),
                "AUDIO" => format!("{}.m4a", msg.id),
                _ => format!("file-{}", msg.id),
            });
        let Some(dest) = rfd::FileDialog::new()
            .set_file_name(&default_name)
            .save_file()
        else {
            return;
        };

        let local_existing = msg
            .file_path
            .as_deref()
            .filter(|p| Path::new(p).exists())
            .map(std::path::PathBuf::from)
            .or_else(|| {
                msg.image_path
                    .as_deref()
                    .filter(|p| Path::new(p).exists())
                    .map(std::path::PathBuf::from)
            });

        if let Some(src) = local_existing {
            let bridge = self.bridge.clone();
            cx.spawn(async move |this, cx| {
                let res = bridge
                    .spawn(async move {
                        tokio::task::spawn_blocking(move || export_local_file(&src, &dest))
                            .await
                            .map_err(|e| anyhow::anyhow!("task failed: {e}"))?
                    })
                    .await
                    .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                    .and_then(|r| r);
                let _ = this.update(cx, |_, cx| match res {
                    Ok(()) => cx.emit(TimelineEvent::Notice("บันทึกไฟล์แล้ว".into())),
                    Err(err) => {
                        cx.emit(TimelineEvent::Notice(format!("บันทึกไฟล์ไม่สำเร็จ: {err}")))
                    }
                });
            })
            .detach();
            return;
        }

        if self.service.state.demo {
            cx.emit(TimelineEvent::Notice("ไฟล์นี้เป็นข้อมูลจำลองในโหมด Demo".into()));
            return;
        }

        let service = self.service.clone();
        let bridge = self.bridge.clone();
        let msg_id = msg.id.clone();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move {
                    let bytes = service.load_media_bytes(&msg_id, false).await?;
                    std::fs::write(&dest, bytes)?;
                    anyhow::Ok(())
                })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |_, cx| match res {
                Ok(()) => cx.emit(TimelineEvent::Notice("บันทึกไฟล์แล้ว".into())),
                Err(err) => cx.emit(TimelineEvent::Notice(format!("บันทึกไฟล์ไม่สำเร็จ: {err}"))),
            });
        })
        .detach();
    }

    /// Updates the unread divider anchor after `open_chat()` resolves.
    pub fn set_unread_from(&mut self, chat_id: &str, unread_from: Option<String>, cx: &mut Context<Self>) {
        if self.active_chat_id() != Some(chat_id) {
            return;
        }
        if self.unread_from != unread_from {
            self.unread_from = unread_from;
            self.rebuild_rows();
            self.list_state.reset(self.rows.len());
            if !self.away_from_bottom {
                self.list_state.scroll_to_end();
            }
            cx.notify();
        }
    }

    /// Updates the chat metadata without resetting scroll position.
    pub fn update_chat_meta(&mut self, chat: Chat) {
        if self.active_chat_id() == Some(chat.id.as_str()) {
            self.chat = Some(chat);
        }
    }

    /// Reloads messages for `chat_id` if it is currently displayed.
    pub fn reload_messages(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        if self.active_chat_id() != Some(chat_id) {
            return;
        }
        self.refresh_people();
        self.load_reads_local();
        self.load_messages_local(false);
        cx.notify();
    }

    /// Reloads read cursors for `chat_id` if it is currently displayed.
    pub fn reload_reads(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        if self.active_chat_id() != Some(chat_id) {
            return;
        }
        self.load_reads_local();
        self.rebuild_rows();
        self.list_state.remeasure();
        cx.notify();
    }

    /// Reloads group members for `chat_id` if it is currently displayed.
    pub fn reload_members(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        if self.active_chat_id() != Some(chat_id) {
            return;
        }
        self.refresh_people();
        self.load_members_local();
        self.rebuild_rows();
        self.list_state.remeasure();
        cx.notify();
    }

    pub fn jump_to_bottom(&mut self, cx: &mut Context<Self>) {
        self.away_from_bottom = false;
        self.list_state.set_follow_mode(FollowMode::Tail);
        self.list_state.scroll_to_end();
        cx.notify();
    }

    fn refresh_people(&mut self) {
        if let Ok(p) = self.service.state.store().people() {
            self.people = p;
        }
        if let Ok(list) = self.service.list_chats() {
            self.chat_names = list
                .chats
                .into_iter()
                .filter(|c| !c.name.is_empty() && c.name != c.id)
                .map(|c| (c.id, c.name))
                .collect();
        }
    }

    fn load_members_local(&mut self) {
        let Some(chat_id) = self.active_chat_id() else {
            return;
        };
        if let Ok(members) = self.service.state.store().members(chat_id) {
            self.members = members;
        }
    }

    fn load_reads_local(&mut self) {
        let Some(chat_id) = self.active_chat_id() else {
            return;
        };
        if let Ok(reads) = self.service.state.store().reads(chat_id) {
            self.reads = reads;
        }
    }

    fn ensure_members_loaded(&mut self, cx: &mut Context<Self>) {
        if !self.is_group() || !self.members.is_empty() {
            return;
        }
        let Some(chat_id) = self.active_chat_id().map(str::to_string) else {
            return;
        };
        let service = self.service.clone();
        let bridge = self.bridge.clone();
        cx.spawn(async move |this, cx| {
            let cid = chat_id.clone();
            let result = bridge
                .spawn(async move { service.chat_members(&cid, false).await })
                .await
                .ok()
                .and_then(|r| r.ok());
            if let Some(members) = result {
                let _ = this.update(cx, |view, cx| {
                    if view.active_chat_id() == Some(chat_id.as_str()) {
                        view.members = members;
                        view.rebuild_rows();
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn load_messages_local(&mut self, reset_scroll: bool) {
        let Some(chat_id) = self.active_chat_id().map(str::to_string) else {
            return;
        };
        let prev_rows_len = self.rows.len();
        let prev_first_id = self.messages.first().map(|m| m.id.clone());
        let prev_last_id = self.messages.last().map(|m| m.id.clone());

        let next_msgs = match self.service.list_messages(&chat_id, Some(self.limit)) {
            Ok(msgs) => msgs,
            Err(err) => {
                tracing::warn!("failed to load messages for {chat_id}: {err:#}");
                return;
            }
        };

        let last_is_mine = next_msgs.last().is_some_and(|m| m.mine);
        let first_changed = prev_first_id != next_msgs.first().map(|m| m.id.clone());
        let last_changed = prev_last_id != next_msgs.last().map(|m| m.id.clone());
        let last_same = prev_last_id.is_some() && !last_changed;

        self.messages = next_msgs;
        self.rebuild_rows();

        if reset_scroll {
            self.list_state.reset(self.rows.len());
            self.list_state.set_follow_mode(FollowMode::Tail);
            self.list_state.scroll_to_end();
        } else if last_same && first_changed && self.rows.len() > prev_rows_len {
            // Older messages were prepended: splice at 0 so the viewport stays anchored.
            let added = self.rows.len() - prev_rows_len;
            self.list_state.splice(0..0, added);
        } else {
            let should_stick = should_stick_to_tail(
                self.list_state.is_following_tail(),
                last_is_mine,
                last_changed,
            );
            self.list_state.reset(self.rows.len());
            if should_stick {
                self.list_state.set_follow_mode(FollowMode::Tail);
                self.list_state.scroll_to_end();
            }
        }
    }

    fn load_older(&mut self, cx: &mut Context<Self>) {
        if self.older_state != OlderState::Idle || self.messages.is_empty() {
            return;
        }
        let Some(chat_id) = self.active_chat_id().map(str::to_string) else {
            return;
        };

        // If the local DB already has more rows than `self.limit`, just expand the window.
        if self.messages.len() >= self.limit {
            self.limit += OLDER_PAGE_STEP;
            self.load_messages_local(false);
            cx.notify();
            return;
        }

        // In demo mode everything lives in SQLite already.
        if self.service.state.demo {
            self.older_state = OlderState::End;
            return;
        }

        self.older_state = OlderState::Loading;
        cx.notify();

        let state = self.service.state.clone();
        let bridge = self.bridge.clone();
        let prev_len = self.messages.len();
        cx.spawn(async move |this, cx| {
            let cid = chat_id.clone();
            let fetched = bridge
                .spawn(async move { laab_core::line::fetch_older(&state, &cid).await })
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or(0);
            let _ = this.update(cx, |view, cx| {
                if view.active_chat_id() != Some(chat_id.as_str()) {
                    return;
                }
                if fetched > 0 {
                    let before_len = view.messages.len();
                    let before_first = view.messages.first().map(|m| m.id.clone());
                    view.limit = view.limit.max(prev_len) + fetched;
                    view.load_messages_local(false);
                    let after_first = view.messages.first().map(|m| m.id.as_str());
                    view.older_state = next_older_state(
                        fetched,
                        before_len,
                        view.messages.len(),
                        before_first.as_deref(),
                        after_first,
                    );
                } else {
                    view.older_state = OlderState::End;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn rebuild_rows(&mut self) {
        let name_map = self.build_name_resolver_map();
        let me = self.my_mid.clone();
        let my_name = self.my_name.clone();
        let unread_from = self.unread_from.as_deref();
        self.rows = build_rows(&self.messages, &self.reads, &me, unread_from, &|mid| {
            if mid == me || mid == "me" {
                my_name.clone()
            } else {
                name_map
                    .get(mid)
                    .cloned()
                    .unwrap_or_else(|| "สมาชิก".into())
            }
        });
    }

    fn build_name_resolver_map(&self) -> HashMap<String, String> {
        let mut map = HashMap::new();
        for (mid, (name, _)) in &self.people {
            if !name.is_empty() {
                map.insert(mid.clone(), name.clone());
            }
        }
        for member in &self.members {
            if !member.name.is_empty() {
                map.insert(member.mid.clone(), member.name.clone());
            }
        }
        for (id, name) in &self.chat_names {
            if !name.is_empty() {
                map.insert(id.clone(), name.clone());
            }
        }
        map
    }

    pub fn render_themed(
        &mut self,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.rows.is_empty() {
            return div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.0))
                .text_color(theme.secondary)
                .child("ยังไม่มีข้อความในแชทนี้")
                .into_any_element();
        }

        let rows = Rc::new(self.rows.clone());
        let is_group = self.is_group();
        let is_square = self.is_square();
        let my_mid = if is_square {
            self.chat
                .as_ref()
                .and_then(|c| c.my_member_mid.clone())
                .unwrap_or_else(|| self.my_mid.clone())
        } else {
            self.my_mid.clone()
        };
        let open_readers = self.open_readers_msg_id.clone();
        let open_reactions = self.open_reactions_msg_id.clone();
        let focused_msg_id = self.focused_msg_id.clone();
        let search_query = self.search_query.clone();
        let bookmarked_ids = Rc::new(self.bookmarked_ids.clone());
        let name_map = Rc::new(self.build_name_resolver_map());
        let my_name = self.my_name.clone();
        let weak = cx.entity().downgrade();

        let on_copy = self.on_notice.clone();
        let on_notice_mention = self.on_notice.clone();
        let on_mention: MentionCallback =
            Rc::new(move |action, window, cx| {
                if let TextSpanAction::Mention { label, .. } = action {
                    on_notice_mention(format!("กล่าวถึง {label}"), window, cx);
                }
            });
        let weak_readers = weak.clone();
        let on_toggle_readers: StringCallback =
            Rc::new(move |msg_id, _window, cx| {
                let _ = weak_readers.update(cx, |this, cx| {
                    if this.open_readers_msg_id.as_deref() == Some(msg_id.as_str()) {
                        this.open_readers_msg_id = None;
                    } else {
                        this.open_readers_msg_id = Some(msg_id);
                    }
                    cx.notify();
                });
            });
        let weak_reactions = weak.clone();
        let on_toggle_reactions: StringCallback =
            Rc::new(move |msg_id, _window, cx| {
                let _ = weak_reactions.update(cx, |this, cx| {
                    if this.open_reactions_msg_id.as_deref() == Some(msg_id.as_str()) {
                        this.open_reactions_msg_id = None;
                    } else {
                        this.open_reactions_msg_id = Some(msg_id);
                    }
                    cx.notify();
                });
            });
        let weak_menu = weak.clone();
        let on_context_menu: MessageMenuCallback =
            Rc::new(move |msg, pos, _window, cx| {
                let _ = weak_menu.update(cx, |this, cx| {
                    this.open_message_menu(msg, pos, cx);
                });
            });

        let weak_viewer = weak.clone();
        let viewer_service = self.service.clone();
        let viewer_bridge = self.bridge.clone();
        let on_open_viewer: StringCallback = Rc::new(move |msg_id, window, cx| {
            let main_window = window.window_handle();
            let weak_for_jump = weak_viewer.clone();
            let payload_opt = weak_viewer
                .read_with(cx, |this, _| {
                    let chat_title = this
                        .chat
                        .as_ref()
                        .map(|c| c.name.clone())
                        .unwrap_or_default();
                    let (items, index) = crate::views::viewer::build_viewer_items(
                        &this.messages,
                        &chat_title,
                        &msg_id,
                        |sid| this.resolve_name(sid),
                        &this.my_name,
                    );
                    if items.is_empty() {
                        return None;
                    }
                    let on_jump: crate::views::viewer::JumpToMessageCallback =
                        Rc::new(move |_chat_id, target_msg_id, cx| {
                            let weak_tl = weak_for_jump.clone();
                            let _ = main_window.update(cx, |_, win, cx| {
                                let _ = weak_tl.update(cx, |tl, cx| {
                                    tl.focus_message(&target_msg_id, cx);
                                });
                                win.activate_window();
                            });
                        });
                    Some(crate::views::viewer::ViewerPayload {
                        chat_title,
                        items,
                        index,
                        on_jump: Some(on_jump),
                    })
                })
                .ok()
                .flatten();

            if let Some(payload) = payload_opt {
                crate::views::viewer::open_viewer_window(
                    viewer_service.clone(),
                    viewer_bridge.clone(),
                    payload,
                    cx,
                );
            }
        });

        let file_service = self.service.clone();
        let file_bridge = self.bridge.clone();
        let file_notice = self.on_notice.clone();
        let on_open_file: FileOpenCallback =
            Rc::new(move |msg, reveal, window, cx| {
                let local_existing = msg
                    .file_path
                    .as_deref()
                    .filter(|p| Path::new(p).exists())
                    .map(std::path::PathBuf::from)
                    .or_else(|| {
                        if msg.content_type == "VIDEO" {
                            msg.image_path
                                .as_deref()
                                .filter(|p| Path::new(p).exists())
                                .map(std::path::PathBuf::from)
                        } else {
                            None
                        }
                    });
                if let Some(path) = local_existing {
                    let res = prepare_cached_for_open(&path, reveal).and_then(|target| {
                        if reveal {
                            reveal_in_explorer(&target).map_err(anyhow::Error::from)
                        } else {
                            open_local_path(&target).map_err(anyhow::Error::from)
                        }
                    });
                    if let Err(err) = res {
                        file_notice(format!("เปิดไฟล์ไม่สำเร็จ: {err}"), window, cx);
                    }
                    return;
                }
                if file_service.state.demo {
                    file_notice("ไฟล์นี้เป็นข้อมูลจำลองในโหมด Demo".into(), window, cx);
                    return;
                }
                let state = file_service.state.clone();
                let bridge = file_bridge.clone();
                let notify = file_notice.clone();
                let chat_id = msg.chat_id.clone();
                let msg_id = msg.id.clone();
                let file_name = msg.file_name.clone();
                notify("กำลังดาวน์โหลดไฟล์…".into(), window, cx);
                let task = bridge.spawn(async move {
                    let path =
                        laab_core::media::download_file(&state, &chat_id, &msg_id, file_name)
                            .await?;
                    prepare_cached_for_open(&path, reveal)
                });
                cx.spawn(async move |cx| {
                    let res = task.await;
                    cx.update(|cx| {
                        let msg_text = match res {
                            Ok(Ok(path)) => {
                                let open_res = if reveal {
                                    reveal_in_explorer(&path)
                                } else {
                                    open_local_path(&path)
                                };
                                cx.refresh_windows();
                                match open_res {
                                    Ok(()) => return,
                                    Err(err) => format!("เปิดไฟล์ไม่สำเร็จ: {err}"),
                                }
                            }
                            Ok(Err(err)) => format!("ดาวน์โหลดไม่สำเร็จ: {err}"),
                            Err(err) => format!("ดาวน์โหลดล้มเหลว: {err}"),
                        };
                        tracing::warn!("{msg_text}");
                        let _ = notify;
                    });
                })
                .detach();
            });

        let audio_service = self.service.clone();
        let audio_bridge = self.bridge.clone();
        let on_audio_toggle: AudioToggleCallback =
            Rc::new(move |msg_id, dur, _window, cx| {
                audio_player::toggle(msg_id, dur, audio_service.clone(), audio_bridge.clone(), cx);
            });

        let flex_notice = self.on_notice.clone();
        let flex_service = self.service.clone();
        let flex_bridge = self.bridge.clone();
        let flex_chat_id = self.active_chat_id().map(str::to_string);
        let weak_flex = weak.clone();
        let on_flex_action: FlexActionCallback = Rc::new(move |action, window, cx| {
            match action.kind.as_str() {
                "uri" => {
                    if let Some(uri) = &action.uri {
                        crate::liff_window::open_url(uri, flex_chat_id.clone(), cx);
                    }
                }
                "clipboard" => {
                    if let Some(text) = &action.clipboard_text {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                        flex_notice("คัดลอกแล้ว".into(), window, cx);
                    }
                }
                "message" => {
                    let text = action
                        .text
                        .clone()
                        .or_else(|| action.display_text.clone())
                        .unwrap_or_default();
                    if let Some(cid) = flex_chat_id.clone()
                        && !text.is_empty()
                    {
                        let s = flex_service.clone();
                        let send_text = text.clone();
                        let b = flex_bridge.clone();
                        let w = weak_flex.clone();
                        cx.spawn(async move |cx| {
                            let res = b
                                .spawn(async move {
                                    s.send_text(&cid, &send_text, vec![], None, None, false)
                                        .await
                                })
                                .await;
                            let notice = match res {
                                Ok(Ok(_)) => None,
                                Ok(Err(err)) => Some(format!("ส่งข้อความไม่สำเร็จ: {err}")),
                                Err(err) => Some(format!("ส่งข้อความไม่สำเร็จ: {err}")),
                            };
                            if let Some(msg) = notice {
                                let _ = w.update(cx, |_, cx| {
                                    cx.emit(TimelineEvent::Notice(msg));
                                });
                            }
                        })
                        .detach();
                    }
                }
                "postback" => {
                    let label = action
                        .display_text
                        .clone()
                        .or_else(|| action.label.clone())
                        .unwrap_or_else(|| "postback".into());
                    let data = action.data.clone().unwrap_or_default();
                    if let Some(cid) = flex_chat_id.clone()
                        && !data.is_empty()
                    {
                        let s = flex_service.clone();
                        let b = flex_bridge.clone();
                        let w = weak_flex.clone();
                        let display = action.display_text.clone();
                        cx.spawn(async move |cx| {
                            let res = b
                                .spawn(async move {
                                    s.send_postback(&cid, None, &data, display.as_deref()).await
                                })
                                .await;
                            let msg = match res {
                                Ok(Ok(())) => format!("ดำเนินการแล้ว: {label}"),
                                Ok(Err(err)) => format!("ดำเนินการไม่สำเร็จ: {err}"),
                                Err(err) => format!("ดำเนินการไม่สำเร็จ: {err}"),
                            };
                            let _ = w.update(cx, |_, cx| {
                                cx.emit(TimelineEvent::Notice(msg));
                            });
                        })
                        .detach();
                    }
                }
                other => {
                    flex_notice(format!("ยังไม่รองรับปุ่ม Flex แบบ {other}"), window, cx);
                }
            }
        });

        let weak_focus = weak.clone();
        let on_focus_notice = self.on_notice.clone();
        let on_focus_message: StringCallback = Rc::new(move |msg_id, window, cx| {
            let mut found = false;
            let _ = weak_focus.update(cx, |this, cx| {
                if let Some(ix) = this.rows.iter().position(|row| match row {
                    TimelineRow::Message { message, .. } => message.id == msg_id,
                    TimelineRow::PhotoGroup { photos, .. } => photos.iter().any(|p| p.id == msg_id),
                    _ => false,
                }) {
                    this.list_state.scroll_to_reveal_item(ix);
                    found = true;
                    cx.notify();
                }
            });
            if !found {
                on_focus_notice("ไม่พบข้อความต้นฉบับในรายการที่โหลดแล้ว".into(), window, cx);
            }
        });

        let weak_thread = weak.clone();
        let on_open_thread: crate::views::message_row::OpenThreadCallback =
            Rc::new(move |msg, _window, cx| {
                let _ = weak_thread.update(cx, |_, cx| {
                    cx.emit(TimelineEvent::OpenThread(msg));
                });
            });

        let callbacks = Rc::new(RowCallbacks {
            on_copy,
            on_mention,
            on_toggle_readers,
            on_toggle_reactions,
            on_context_menu,
            on_open_viewer,
            on_open_file,
            on_audio_toggle,
            on_flex_action,
            on_focus_message,
            on_open_thread,
        });

        let msg_lookup: Rc<HashMap<String, Message>> = Rc::new(
            self.messages
                .iter()
                .map(|m| (m.id.clone(), m.clone()))
                .collect(),
        );
        let is_demo = self.service.state.demo;
        let bridge_for_rows = self.bridge.clone();
        let media_dir = self.service.state.paths.media();

        let list_el = list(self.list_state.clone(), move |ix, _window, cx| {
            let Some(row) = rows.get(ix) else {
                return div().into_any_element();
            };
            let name_for = |mid: &str| {
                if mid == my_mid || mid == "me" {
                    my_name.clone()
                } else {
                    name_map
                        .get(mid)
                        .cloned()
                        .unwrap_or_else(|| "สมาชิก".into())
                }
            };
            let find_message = |id: &str| msg_lookup.get(id).cloned();
            let ctx = RowRenderContext {
                theme,
                my_mid: &my_mid,
                is_group,
                demo: is_demo,
                bridge: Some(&bridge_for_rows),
                media_dir: Some(&media_dir),
                bookmarked_ids: &bookmarked_ids,
                open_readers_msg_id: open_readers.as_deref(),
                open_reactions_msg_id: open_reactions.as_deref(),
                focused_msg_id: focused_msg_id.as_deref(),
                search_query: search_query.as_deref(),
                name_for: &name_for,
                find_message: &find_message,
                callbacks: &callbacks,
            };
            render_timeline_row(row, &ctx, cx)
        })
        .flex_1()
        .min_h_0()
        .w_full()
        .pb(px(16.0));

        let mut container = div()
            .id("timeline-container")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(list_el);

        if self.older_state == OlderState::Loading {
            container = container.child(
                div()
                    .absolute()
                    .top(px(10.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px(px(12.0))
                            .py(px(4.0))
                            .rounded_full()
                            .bg(theme.popover)
                            .border_1()
                            .border_color(theme.separator)
                            .shadow_sm()
                            .text_size(px(11.5))
                            .text_color(theme.secondary)
                            .child("กำลังโหลดข้อความเก่า…"),
                    ),
            );
        }

        if self.away_from_bottom {
            let weak = cx.entity().downgrade();
            container = container.child(
                div()
                    .id("timeline-jump-bottom")
                    .absolute()
                    .right(px(20.0))
                    .bottom(px(16.0))
                    .size(px(36.0))
                    .rounded_full()
                    .bg(theme.popover)
                    .border_1()
                    .border_color(theme.separator)
                    .shadow_md()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(15.0))
                    .text_color(theme.secondary)
                    .hover(|s| s.text_color(theme.primary))
                    .on_click(move |_, _window, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.jump_to_bottom(cx);
                        });
                    })
                    .child("↓"),
            );
        }

        if let Some(menu) = &self.context_menu {
            let weak = cx.entity().downgrade();
            let on_dismiss: MenuAction = Rc::new(move |_, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.context_menu = None;
                    cx.notify();
                });
            });
            container = container.child(render_context_menu(
                "msg-ctx-menu",
                menu,
                theme,
                window.viewport_size(),
                on_dismiss,
            ));
        }

        if let Some(picker) = &self.reaction_picker {
            let weak_pick = cx.entity().downgrade();
            let msg_id = picker.message_id.clone();
            let weak_dismiss = cx.entity().downgrade();
            container = container.child(render_reaction_picker(
                picker.position,
                picker.current.as_deref(),
                theme,
                window.viewport_size(),
                Rc::new(move |picked, _, cx| {
                    let _ = weak_pick.update(cx, |this, cx| {
                        this.react_to_message(&msg_id, picked, cx);
                    });
                }),
                Rc::new(move |_, cx| {
                    let _ = weak_dismiss.update(cx, |this, cx| {
                        this.reaction_picker = None;
                        cx.notify();
                    });
                }),
                cx,
            ));
        }

        container.into_any_element()
    }
}

/// Return a plaintext path safe to hand to OS apps or Explorer.
/// Encrypted cache files are decrypted via `cache::plain_copy` for open, or
/// exported via `cache::export_to_downloads` for reveal.
fn prepare_cached_for_open(path: &Path, reveal: bool) -> anyhow::Result<std::path::PathBuf> {
    if reveal {
        if laab_core::vault::is_encrypted(path) {
            laab_core::cache::export_to_downloads(path)
        } else {
            Ok(path.to_path_buf())
        }
    } else {
        laab_core::cache::plain_copy(path)
    }
}

fn export_local_file(src: &Path, dest: &Path) -> anyhow::Result<()> {
    if laab_core::vault::is_encrypted(src) {
        laab_core::vault::export(src, dest)
    } else {
        std::fs::copy(src, dest)?;
        Ok(())
    }
}

fn next_older_state(
    fetched: usize,
    before_len: usize,
    after_len: usize,
    before_first: Option<&str>,
    after_first: Option<&str>,
) -> OlderState {
    if fetched == 0 {
        OlderState::End
    } else if after_len > before_len || after_first != before_first {
        OlderState::Idle
    } else {
        OlderState::End
    }
}

fn should_stick_to_tail(following_tail: bool, last_is_mine: bool, last_changed: bool) -> bool {
    following_tail || (last_changed && last_is_mine)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stick_to_tail_only_when_following_or_new_own_message() {
        assert!(should_stick_to_tail(true, false, false));
        assert!(should_stick_to_tail(true, true, true));
        assert!(should_stick_to_tail(false, true, true));
        // Scrolled up reading history: reactions/reads on old messages must not yank scroll.
        assert!(!should_stick_to_tail(false, true, false));
        assert!(!should_stick_to_tail(false, false, true));
        assert!(!should_stick_to_tail(false, false, false));
    }

    #[test]
    fn older_state_stops_when_no_rows_added() {
        assert_eq!(
            next_older_state(0, 100, 100, Some("m1"), Some("m1")),
            OlderState::End
        );
        // fetched > 0 but filtered out before storing: avoid looping forever.
        assert_eq!(
            next_older_state(5, 100, 100, Some("m1"), Some("m1")),
            OlderState::End
        );
        assert_eq!(
            next_older_state(50, 100, 150, Some("m51"), Some("m1")),
            OlderState::Idle
        );
        assert_eq!(
            next_older_state(10, 100, 100, Some("m10"), Some("m1")),
            OlderState::Idle
        );
    }

    #[test]
    fn export_local_file_copies_plaintext() {
        let dir = std::env::temp_dir().join(format!(
            "laab-timeline-export-test-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let src = dir.join("src.bin");
        let dest = dir.join("dest.bin");
        let data = b"hello plaintext attachment";
        std::fs::write(&src, data).unwrap();

        export_local_file(&src, &dest).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), data);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
