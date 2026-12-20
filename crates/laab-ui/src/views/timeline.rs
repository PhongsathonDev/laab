//! Virtualized message timeline backed by `gpui::list` (`ListAlignment::Bottom`).
//!
//! Renders messages oldest-to-newest, auto-sticks to the bottom on open and on
//! own new messages, pages older messages when scrolled to the top, and keeps
//! read marks / group members updated via `CoreEvent`.

use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use gpui::{
    AnyElement, ClipboardItem, Context, FollowMode, InteractiveElement, IntoElement, ListAlignment,
    ListState, ParentElement, StatefulInteractiveElement, Styled, div, list, px,
};
use laab_core::model::{Chat, ChatMember, Message};
use laab_core::service::LaabService;

use crate::components::audio_player::{self, AudioToggleCallback};
use crate::components::flex_card::FlexActionCallback;
use crate::components::rich_text::{MentionCallback, TextSpanAction};
use crate::runtime::TokioBridge;
use crate::theme::Theme;
use crate::views::message_row::{
    FileOpenCallback, RowCallbacks, RowRenderContext, StringCallback, TimelineRow, build_rows,
    open_local_path, render_timeline_row, reveal_in_explorer,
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
    rows: Vec<TimelineRow>,
    limit: usize,
    older_state: OlderState,
    unread_from: Option<String>,
    open_readers_msg_id: Option<String>,
    away_from_bottom: bool,
    list_state: ListState,
    on_notice: StringCallback,
}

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
            rows: Vec::new(),
            limit: DEFAULT_MESSAGE_LIMIT,
            older_state: OlderState::Idle,
            unread_from: None,
            open_readers_msg_id: None,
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

    pub fn is_group(&self) -> bool {
        self.chat
            .as_ref()
            .is_some_and(|c| c.kind == "group" || c.id.starts_with('c') || c.id.starts_with('r'))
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
        self.away_from_bottom = false;
        self.members.clear();
        self.reads.clear();
        self.messages.clear();
        self.rows.clear();

        if self.chat.is_some() {
            self.refresh_people();
            self.load_members_local();
            self.load_reads_local();
            self.load_messages_local(true);
            self.ensure_members_loaded(cx);
        } else {
            self.list_state.reset(0);
        }
        cx.notify();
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
        let last_same = prev_last_id.is_some() && prev_last_id == next_msgs.last().map(|m| m.id.clone());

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
            let should_stick = self.list_state.is_following_tail() || last_is_mine;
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
                .spawn(async move { laab_core::line::fetch_history(&state, &cid).await })
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or(0);
            let _ = this.update(cx, |view, cx| {
                if view.active_chat_id() != Some(chat_id.as_str()) {
                    return;
                }
                if fetched > 0 {
                    view.limit = view.limit.max(prev_len) + fetched;
                    view.older_state = OlderState::Idle;
                    view.load_messages_local(false);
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

    pub fn render_themed(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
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
        let open_readers = self.open_readers_msg_id.clone();
        let name_map = Rc::new(self.build_name_resolver_map());
        let my_mid = self.my_mid.clone();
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

        let on_notice_viewer = self.on_notice.clone();
        let on_open_viewer: StringCallback = Rc::new(move |msg_id, window, cx| {
            on_notice_viewer(
                format!("กำลังดูรูป {msg_id} (หน้าต่างดูรูปเต็มจอจะมาใน Phase 13)"),
                window,
                cx,
            );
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
                    let res = if reveal {
                        reveal_in_explorer(&path)
                    } else {
                        open_local_path(&path)
                    };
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
                    laab_core::media::download_file(&state, &chat_id, &msg_id, file_name).await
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
        let on_flex_action: FlexActionCallback = Rc::new(move |action, window, cx| {
            match action.kind.as_str() {
                "uri" => {
                    if let Some(uri) = &action.uri {
                        cx.open_url(uri);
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
                        flex_bridge.spawn(async move {
                            let _ = s.send_text(&cid, &send_text, vec![], None, None, false).await;
                        });
                        flex_notice(format!("ส่งข้อความ: {text}"), window, cx);
                    }
                }
                "postback" => {
                    let label = action
                        .display_text
                        .as_deref()
                        .or(action.label.as_deref())
                        .unwrap_or("postback");
                    flex_notice(format!("ดำเนินการ: {label}"), window, cx);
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

        let callbacks = Rc::new(RowCallbacks {
            on_copy,
            on_mention,
            on_toggle_readers,
            on_open_viewer,
            on_open_file,
            on_audio_toggle,
            on_flex_action,
            on_focus_message,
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
                is_group,
                demo: is_demo,
                bridge: Some(&bridge_for_rows),
                media_dir: Some(&media_dir),
                open_readers_msg_id: open_readers.as_deref(),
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

        container.into_any_element()
    }
}
