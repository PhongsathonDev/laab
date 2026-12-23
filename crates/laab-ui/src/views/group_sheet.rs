//! Modal sheet for creating a group and inspecting/managing group members,
//! invitations, rename, and room settings.
//!
//! Mirrors `desktop/src/components/GroupSheets.tsx`.

use std::collections::HashSet;

use gpui::{
    AnyElement, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, anchored, deferred, div, hsla, point,
    prelude::FluentBuilder, px, rgb,
};
use laab_core::actions::{
    cancel_invitation, create_group, invite_members, remove_member, rename_group,
};
use laab_core::model::{Chat, ChatMember, Friend};
use laab_core::now_ms;
use laab_core::service::LaabService;

use crate::components::avatar::{AvatarProps, render_avatar};
use crate::components::text_input::{TextInput, TextInputEvent};
use crate::runtime::TokioBridge;
use crate::theme::Theme;

/// Mode displayed inside [`GroupSheetView`].
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum GroupSheetMode {
    Create,
    Members(Box<Chat>),
}

/// Events emitted by [`GroupSheetView`] up to [`crate::app::LaabApp`].
#[derive(Debug, Clone)]
pub enum GroupSheetEvent {
    Close,
    Notice(String),
    OpenChat(String),
    OpenProfile {
        mid: String,
        name: String,
        picture: Option<String>,
    },
}

/// Filters friends eligible for creating or inviting into a group.
pub fn filter_friends(
    friends: &[Friend],
    my_mid: &str,
    exclude: &HashSet<String>,
    query: &str,
) -> Vec<Friend> {
    let term = query.trim().to_lowercase();
    friends
        .iter()
        .filter(|f| {
            f.kind == "dm"
                && f.mid != my_mid
                && !exclude.contains(&f.mid)
                && (term.is_empty() || f.name.to_lowercase().contains(&term))
        })
        .cloned()
        .collect()
}

/// Returns `true` when `next_name` is a valid rename of `current_name`.
pub fn can_rename_group(current_name: &str, next_name: &str) -> bool {
    let trimmed = next_name.trim();
    !trimmed.is_empty() && trimmed != current_name
}

/// Returns `true` when a new group can be created with the given name and picks.
pub fn can_create_group(name: &str, picked_count: usize) -> bool {
    !name.trim().is_empty() && picked_count > 0
}

/// Returns `true` when an async mutation callback still matches the open group sheet.
fn is_current_group_sheet(
    current_seq: u64,
    captured_seq: u64,
    mode: Option<&GroupSheetMode>,
    expected_chat_id: &str,
) -> bool {
    current_seq == captured_seq
        && matches!(mode, Some(GroupSheetMode::Members(c)) if c.id == expected_chat_id)
}

/// Modal view for group creation and member management.
pub struct GroupSheetView {
    service: LaabService,
    bridge: TokioBridge,
    focus_handle: FocusHandle,
    mode: Option<GroupSheetMode>,
    members: Vec<ChatMember>,
    invitees: Vec<ChatMember>,
    friends: Vec<Friend>,
    picked: HashSet<String>,
    inviting: bool,
    loading: bool,
    busy: bool,
    confirm_remove: Option<ChatMember>,
    name_input: Entity<TextInput>,
    search_input: Entity<TextInput>,
    request_seq: u64,
}

impl EventEmitter<GroupSheetEvent> for GroupSheetView {}

impl Focusable for GroupSheetView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl GroupSheetView {
    pub fn new(service: LaabService, bridge: TokioBridge, cx: &mut Context<Self>) -> Self {
        let name_input = cx.new(|cx| {
            TextInput::new(cx)
                .with_placeholder("ชื่อกลุ่ม")
                .with_padding(0.0, 0.0)
                .with_chromeless(true)
        });
        let search_input = cx.new(|cx| {
            TextInput::new(cx)
                .with_placeholder("ค้นหาด้วยชื่อ")
                .with_padding(0.0, 0.0)
                .with_chromeless(true)
        });
        cx.subscribe(&name_input, |_, _, ev: &TextInputEvent, cx| {
            if matches!(ev, TextInputEvent::Changed(_)) {
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&search_input, |_, _, ev: &TextInputEvent, cx| {
            if matches!(ev, TextInputEvent::Changed(_)) {
                cx.notify();
            }
        })
        .detach();

        Self {
            service,
            bridge,
            focus_handle: cx.focus_handle(),
            mode: None,
            members: Vec::new(),
            invitees: Vec::new(),
            friends: Vec::new(),
            picked: HashSet::new(),
            inviting: false,
            loading: false,
            busy: false,
            confirm_remove: None,
            name_input,
            search_input,
            request_seq: 0,
        }
    }

    #[allow(dead_code)]
    pub fn is_open(&self) -> bool {
        self.mode.is_some()
    }

    #[allow(dead_code)]
    pub fn open_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.request_seq = self.request_seq.wrapping_add(1);
        self.mode = Some(GroupSheetMode::Create);
        self.members.clear();
        self.invitees.clear();
        self.picked.clear();
        self.inviting = false;
        self.loading = false;
        self.busy = false;
        self.confirm_remove = None;
        self.friends = self.service.state.store().friends().unwrap_or_default();
        self.name_input.update(cx, |i, cx| i.clear(window, cx));
        self.search_input.update(cx, |i, cx| i.clear(window, cx));
        let fh = self.name_input.focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    pub fn open_members(&mut self, chat: Chat, window: &mut Window, cx: &mut Context<Self>) {
        self.request_seq = self.request_seq.wrapping_add(1);
        let chat_id = chat.id.clone();
        let initial_name = chat.name.clone();
        self.mode = Some(GroupSheetMode::Members(Box::new(chat)));
        self.picked.clear();
        self.inviting = false;
        self.busy = false;
        self.confirm_remove = None;
        self.friends = self.service.state.store().friends().unwrap_or_default();
        self.name_input
            .update(cx, |i, cx| i.set_text(initial_name, window, cx));
        self.search_input.update(cx, |i, cx| i.clear(window, cx));
        window.focus(&self.focus_handle, cx);
        self.reload_members(chat_id, cx);
    }

    pub fn sync_chat_meta(&mut self, chat: &Chat, cx: &mut Context<Self>) {
        if let Some(GroupSheetMode::Members(current)) = &mut self.mode
            && current.id == chat.id
        {
            current.muted = chat.muted;
            current.name = chat.name.clone();
            current.member_count = chat.member_count;
            cx.notify();
        }
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.request_seq = self.request_seq.wrapping_add(1);
        self.mode = None;
        self.members.clear();
        self.invitees.clear();
        self.friends.clear();
        self.picked.clear();
        self.inviting = false;
        self.loading = false;
        self.busy = false;
        self.confirm_remove = None;
        cx.emit(GroupSheetEvent::Close);
        cx.notify();
    }

    fn reload_members(&mut self, chat_id: String, cx: &mut Context<Self>) {
        let seq = self.request_seq;
        // Show locally cached members immediately so the modal feels instant.
        {
            let store = self.service.state.store();
            self.members = store.members(&chat_id).unwrap_or_default();
            self.invitees = store.invitees(&chat_id).unwrap_or_default();
        }
        if self.service.state.demo || laab_core::line::is_square_chat(&chat_id) {
            self.invitees.clear();
            if self.service.state.demo {
                self.loading = false;
                cx.notify();
                return;
            }
        }
        self.loading = self.members.is_empty();
        cx.notify();

        let service = self.service.clone();
        let bridge = self.bridge.clone();
        let cid = chat_id.clone();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move {
                    let members = service.chat_members(&cid, false).await?;
                    let invitees = service.state.store().invitees(&cid).unwrap_or_default();
                    Ok::<_, anyhow::Error>((members, invitees))
                })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                if view.request_seq != seq {
                    return;
                }
                view.loading = false;
                if let Ok((members, invitees)) = res {
                    view.members = members;
                    view.invitees = invitees;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_pick(&mut self, mid: &str, cx: &mut Context<Self>) {
        if !self.picked.remove(mid) {
            self.picked.insert(mid.to_string());
        }
        cx.notify();
    }

    fn do_create_group(&mut self, cx: &mut Context<Self>) {
        let name = self.name_input.read(cx).text().trim().to_string();
        let mids: Vec<String> = self.picked.iter().cloned().collect();
        if !can_create_group(&name, mids.len()) || self.busy {
            return;
        }
        if self.service.state.demo {
            let id = format!("c_demo_{}", now_ms() as u64);
            let chat = Chat {
                id: id.clone(),
                name: name.clone(),
                kind: "group".into(),
                member_count: Some((mids.len() + 1) as i64),
                last_activity: now_ms(),
                ..Default::default()
            };
            let members: Vec<ChatMember> = mids
                .iter()
                .filter_map(|mid| {
                    let f = self.friends.iter().find(|f| &f.mid == mid)?;
                    Some(ChatMember {
                        mid: f.mid.clone(),
                        name: f.name.clone(),
                        picture: f.picture.clone(),
                        all: false,
                        invited: false,
                    })
                })
                .collect();
            {
                let mut store = self.service.state.store();
                let _ = store.upsert_chats(&[chat]);
                let _ = store.upsert_members(&id, &members);
            }
            self.service.state.chats_changed();
            self.service.state.members_changed(&id);
            cx.emit(GroupSheetEvent::Notice("สร้างกลุ่มแล้ว (โหมด Demo)".into()));
            self.close(cx);
            cx.emit(GroupSheetEvent::OpenChat(id));
            return;
        }

        self.busy = true;
        let seq = self.request_seq;
        cx.notify();
        let state = self.service.state.clone();
        let bridge = self.bridge.clone();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move { create_group(&state, &name, &mids).await })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                if view.request_seq != seq {
                    return;
                }
                view.busy = false;
                match res {
                    Ok(id) => {
                        cx.emit(GroupSheetEvent::Notice("สร้างกลุ่มแล้ว".into()));
                        view.close(cx);
                        cx.emit(GroupSheetEvent::OpenChat(id));
                    }
                    Err(err) => {
                        cx.emit(GroupSheetEvent::Notice(format!("สร้างกลุ่มไม่สำเร็จ: {err}")));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn do_rename(&mut self, cx: &mut Context<Self>) {
        let Some(GroupSheetMode::Members(chat)) = self.mode.clone() else {
            return;
        };
        let next_name = self.name_input.read(cx).text().trim().to_string();
        if !can_rename_group(&chat.name, &next_name) || self.busy {
            return;
        }
        if self.service.state.demo {
            let mut updated = chat.clone();
            updated.name = next_name.clone();
            let _ = self.service.state.store().upsert_chats(&[*updated.clone()]);
            self.service.state.chats_changed();
            self.mode = Some(GroupSheetMode::Members(updated));
            cx.emit(GroupSheetEvent::Notice("เปลี่ยนชื่อกลุ่มแล้ว (โหมด Demo)".into()));
            cx.notify();
            return;
        }

        self.busy = true;
        let seq = self.request_seq;
        cx.notify();
        let state = self.service.state.clone();
        let bridge = self.bridge.clone();
        let cid = chat.id.clone();
        let expected_cid = chat.id.clone();
        let rename_to = next_name.clone();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move { rename_group(&state, &cid, &rename_to).await })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                if !is_current_group_sheet(
                    view.request_seq,
                    seq,
                    view.mode.as_ref(),
                    &expected_cid,
                ) {
                    return;
                }
                view.busy = false;
                match res {
                    Ok(()) => {
                        if let Some(GroupSheetMode::Members(c)) = &mut view.mode {
                            c.name = next_name;
                        }
                        cx.emit(GroupSheetEvent::Notice("เปลี่ยนชื่อกลุ่มแล้ว".into()));
                    }
                    Err(err) => {
                        cx.emit(GroupSheetEvent::Notice(format!("เปลี่ยนชื่อไม่สำเร็จ: {err}")));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn do_invite(&mut self, cx: &mut Context<Self>) {
        let Some(GroupSheetMode::Members(chat)) = self.mode.clone() else {
            return;
        };
        let mids: Vec<String> = self.picked.iter().cloned().collect();
        if mids.is_empty() || self.busy {
            return;
        }
        if self.service.state.demo {
            let mut all = self.members.clone();
            all.extend(self.invitees.clone());
            for mid in &mids {
                if let Some(f) = self.friends.iter().find(|f| &f.mid == mid) {
                    all.push(ChatMember {
                        mid: f.mid.clone(),
                        name: f.name.clone(),
                        picture: f.picture.clone(),
                        all: false,
                        invited: true,
                    });
                }
            }
            let _ = self.service.state.store().upsert_members(&chat.id, &all);
            self.service.state.members_changed(&chat.id);
            self.picked.clear();
            self.inviting = false;
            self.reload_members(chat.id, cx);
            cx.emit(GroupSheetEvent::Notice("เชิญแล้ว (โหมด Demo)".into()));
            return;
        }

        self.busy = true;
        let seq = self.request_seq;
        cx.notify();
        let state = self.service.state.clone();
        let bridge = self.bridge.clone();
        let cid = chat.id.clone();
        let expected_cid = chat.id.clone();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move { invite_members(&state, &cid, &mids).await })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                if !is_current_group_sheet(
                    view.request_seq,
                    seq,
                    view.mode.as_ref(),
                    &expected_cid,
                ) {
                    return;
                }
                view.busy = false;
                match res {
                    Ok(()) => {
                        view.picked.clear();
                        view.inviting = false;
                        cx.emit(GroupSheetEvent::Notice("เชิญแล้ว".into()));
                        view.reload_members(chat.id, cx);
                    }
                    Err(err) => {
                        cx.emit(GroupSheetEvent::Notice(format!("เชิญไม่สำเร็จ: {err}")));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn do_remove_member(&mut self, member: ChatMember, cx: &mut Context<Self>) {
        let Some(GroupSheetMode::Members(chat)) = self.mode.clone() else {
            return;
        };
        if self.busy {
            return;
        }
        self.confirm_remove = None;
        if self.service.state.demo {
            let mut all = self.members.clone();
            all.retain(|m| m.mid != member.mid);
            all.extend(self.invitees.clone());
            let _ = self.service.state.store().upsert_members(&chat.id, &all);
            self.service.state.members_changed(&chat.id);
            self.reload_members(chat.id, cx);
            cx.emit(GroupSheetEvent::Notice("ลบสมาชิกแล้ว (โหมด Demo)".into()));
            return;
        }

        self.busy = true;
        let seq = self.request_seq;
        cx.notify();
        let state = self.service.state.clone();
        let bridge = self.bridge.clone();
        let cid = chat.id.clone();
        let expected_cid = chat.id.clone();
        let mid = member.mid;
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move { remove_member(&state, &cid, &mid).await })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                if !is_current_group_sheet(
                    view.request_seq,
                    seq,
                    view.mode.as_ref(),
                    &expected_cid,
                ) {
                    return;
                }
                view.busy = false;
                match res {
                    Ok(()) => {
                        cx.emit(GroupSheetEvent::Notice("ลบสมาชิกแล้ว".into()));
                        view.reload_members(chat.id, cx);
                    }
                    Err(err) => {
                        cx.emit(GroupSheetEvent::Notice(format!("ลบสมาชิกไม่สำเร็จ: {err}")));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn do_cancel_invitation(&mut self, mid: String, cx: &mut Context<Self>) {
        let Some(GroupSheetMode::Members(chat)) = self.mode.clone() else {
            return;
        };
        if self.busy {
            return;
        }
        if self.service.state.demo {
            let mut all = self.members.clone();
            all.extend(self.invitees.iter().filter(|m| m.mid != mid).cloned());
            let _ = self.service.state.store().upsert_members(&chat.id, &all);
            self.service.state.members_changed(&chat.id);
            self.reload_members(chat.id, cx);
            cx.emit(GroupSheetEvent::Notice("ยกเลิกคำเชิญแล้ว (โหมด Demo)".into()));
            return;
        }

        self.busy = true;
        let seq = self.request_seq;
        cx.notify();
        let state = self.service.state.clone();
        let bridge = self.bridge.clone();
        let cid = chat.id.clone();
        let expected_cid = chat.id.clone();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move { cancel_invitation(&state, &cid, &[mid]).await })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                if !is_current_group_sheet(
                    view.request_seq,
                    seq,
                    view.mode.as_ref(),
                    &expected_cid,
                ) {
                    return;
                }
                view.busy = false;
                match res {
                    Ok(()) => {
                        cx.emit(GroupSheetEvent::Notice("ยกเลิกคำเชิญแล้ว".into()));
                        view.reload_members(chat.id, cx);
                    }
                    Err(err) => {
                        cx.emit(GroupSheetEvent::Notice(format!(
                            "ยกเลิกคำเชิญไม่สำเร็จ: {err}"
                        )));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        let Some(GroupSheetMode::Members(chat)) = self.mode.clone() else {
            return;
        };
        let seq = self.request_seq;
        let next = !chat.muted;
        let service = self.service.clone();
        let bridge = self.bridge.clone();
        let cid = chat.id.clone();
        let expected_cid = chat.id.clone();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move { service.mute_chat(&cid, next).await })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                if !is_current_group_sheet(
                    view.request_seq,
                    seq,
                    view.mode.as_ref(),
                    &expected_cid,
                ) {
                    return;
                }
                match res {
                    Ok(()) => {
                        if let Some(GroupSheetMode::Members(c)) = &mut view.mode {
                            c.muted = next;
                        }
                        cx.notify();
                    }
                    Err(err) => {
                        cx.emit(GroupSheetEvent::Notice(err.to_string()));
                    }
                }
            });
        })
        .detach();
    }

    fn render_friend_picker(
        &self,
        exclude: &HashSet<String>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let my_mid = self.service.state.my_mid();
        let query = self.search_input.read(cx).text().to_string();
        let shown = filter_friends(&self.friends, &my_mid, exclude, &query);

        let mut list = div()
            .id("group-friend-list")
            .flex_1()
            .min_h(px(140.0))
            .max_h(px(280.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0));

        if shown.is_empty() {
            list = list.child(
                div()
                    .px(px(6.0))
                    .py(px(12.0))
                    .text_size(px(12.5))
                    .text_color(theme.secondary)
                    .child("ไม่พบเพื่อน"),
            );
        } else {
            for (idx, f) in shown.into_iter().enumerate() {
                let checked = self.picked.contains(&f.mid);
                let mid = f.mid.clone();
                list = list.child(
                    div()
                        .id(("group-friend-row", idx))
                        .h(px(46.0))
                        .px(px(6.0))
                        .rounded(px(8.0))
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .hover(|s| s.bg(theme.row_hover))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_pick(&mid, cx);
                        }))
                        .child(
                            div()
                                .w(px(18.0))
                                .h(px(18.0))
                                .rounded(px(4.0))
                                .border_1()
                                .border_color(if checked {
                                    theme.line_green
                                } else {
                                    theme.secondary
                                })
                                .bg(if checked {
                                    theme.line_green
                                } else {
                                    hsla(0.0, 0.0, 0.0, 0.0)
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.0))
                                .text_color(rgb(0xffffff))
                                .child(if checked { "✓" } else { "" }),
                        )
                        .child(render_avatar(AvatarProps::new(&f.mid, &f.name, 32.0), theme, cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.5))
                                .text_color(theme.primary)
                                .child(f.name),
                        ),
                );
            }
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .h(px(36.0))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .bg(theme.field)
                    .flex()
                    .items_center()
                    .child(self.search_input.clone()),
            )
            .child(list)
            .into_any_element()
    }

    pub fn render_themed(
        &self,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let mode = self.mode.as_ref()?;
        let viewport = window.viewport_size();
        let vh: f32 = viewport.height.into();
        let max_h = (vh - 64.0).clamp(320.0, 620.0);

        let title = match mode {
            GroupSheetMode::Create => "สร้างกลุ่ม".to_string(),
            GroupSheetMode::Members(_) if self.inviting => "เชิญเพื่อนเข้ากลุ่ม".to_string(),
            GroupSheetMode::Members(_) => "ข้อมูลกลุ่ม".to_string(),
        };

        let body: AnyElement = match mode {
            GroupSheetMode::Create => {
                let name_val = self.name_input.read(cx).text().to_string();
                let picked_count = self.picked.len();
                let enabled = can_create_group(&name_val, picked_count) && !self.busy;
                let none = HashSet::new();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .h(px(38.0))
                            .px(px(12.0))
                            .rounded(px(8.0))
                            .bg(theme.field)
                            .flex()
                            .items_center()
                            .child(self.name_input.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.secondary)
                            .child(if picked_count > 0 {
                                format!("เชิญเพื่อน ({picked_count})")
                            } else {
                                "เชิญเพื่อน".into()
                            }),
                    )
                    .child(self.render_friend_picker(&none, theme, cx))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("group-create-cancel")
                                    .h(px(34.0))
                                    .px(px(14.0))
                                    .rounded(px(8.0))
                                    .bg(theme.field)
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(13.0))
                                    .text_color(theme.primary)
                                    .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                                    .child("ยกเลิก"),
                            )
                            .child(
                                div()
                                    .id("group-create-submit")
                                    .h(px(34.0))
                                    .px(px(16.0))
                                    .rounded(px(8.0))
                                    .bg(theme.line_green)
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(0xffffff))
                                    .when(!enabled, |el| el.opacity(0.45))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.do_create_group(cx);
                                    }))
                                    .child(if self.busy { "…" } else { "สร้าง" }),
                            ),
                    )
                    .into_any_element()
            }
            GroupSheetMode::Members(_) if self.inviting => {
                let mut exclude: HashSet<String> =
                    self.members.iter().map(|m| m.mid.clone()).collect();
                exclude.extend(self.invitees.iter().map(|m| m.mid.clone()));
                let count = self.picked.len();
                let enabled = count > 0 && !self.busy;
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(self.render_friend_picker(&exclude, theme, cx))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("group-invite-back")
                                    .h(px(34.0))
                                    .px(px(14.0))
                                    .rounded(px(8.0))
                                    .bg(theme.field)
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(13.0))
                                    .text_color(theme.primary)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.inviting = false;
                                        this.picked.clear();
                                        cx.notify();
                                    }))
                                    .child("ย้อนกลับ"),
                            )
                            .child(
                                div()
                                    .id("group-invite-submit")
                                    .h(px(34.0))
                                    .px(px(16.0))
                                    .rounded(px(8.0))
                                    .bg(theme.line_green)
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(0xffffff))
                                    .when(!enabled, |el| el.opacity(0.45))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.do_invite(cx);
                                    }))
                                    .child(if self.busy {
                                        "…".into()
                                    } else if count > 0 {
                                        format!("เชิญ ({count})")
                                    } else {
                                        "เชิญ".into()
                                    }),
                            ),
                    )
                    .into_any_element()
            }
            GroupSheetMode::Members(chat) => {
                let is_square =
                    chat.kind == "square" || laab_core::line::is_square_chat(&chat.id);
                let next_name = self.name_input.read(cx).text().to_string();
                let renamed = can_rename_group(&chat.name, &next_name) && !self.busy;
                let me = self.service.session().profile;
                let total_members = self.members.len() + usize::from(me.is_some());

                let mut members_scroll = div()
                    .id("group-members-scroll")
                    .min_h(px(140.0))
                    .max_h(px(290.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .px(px(4.0))
                            .pb(px(4.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.secondary)
                            .child(format!("สมาชิก {total_members}"))
                            .when(!is_square, |el| {
                                el.child(
                                    div()
                                        .id("group-invite-btn")
                                        .cursor_pointer()
                                        .text_color(theme.line_green)
                                        .hover(|s| s.opacity(0.85))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.inviting = true;
                                            this.picked.clear();
                                            this.search_input
                                                .update(cx, |i, cx| i.clear(window, cx));
                                            let fh = this.search_input.focus_handle(cx);
                                            window.focus(&fh, cx);
                                            cx.notify();
                                        }))
                                        .child("+ เชิญ"),
                                )
                            }),
                    );

                if self.loading {
                    members_scroll = members_scroll.child(
                        div()
                            .px(px(6.0))
                            .py(px(10.0))
                            .text_size(px(12.5))
                            .text_color(theme.secondary)
                            .child("กำลังโหลดรายชื่อสมาชิก…"),
                    );
                }

                if let Some(me) = me {
                    members_scroll = members_scroll.child(
                        div()
                            .h(px(46.0))
                            .px(px(6.0))
                            .rounded(px(8.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .child(render_avatar(
                                AvatarProps::new(&me.mid, &me.display_name, 34.0),
                                theme,
                                cx,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.5))
                                    .text_color(theme.primary)
                                    .child(format!("{} (คุณ)", me.display_name)),
                            ),
                    );
                }

                for (idx, m) in self.members.iter().enumerate() {
                    let profile_m = m.clone();
                    let rm_m = m.clone();
                    members_scroll = members_scroll.child(
                        div()
                            .id(("group-member-row", idx))
                            .h(px(46.0))
                            .px(px(6.0))
                            .rounded(px(8.0))
                            .cursor_pointer()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .hover(|s| s.bg(theme.row_hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let m = profile_m.clone();
                                this.close(cx);
                                cx.emit(GroupSheetEvent::OpenProfile {
                                    mid: m.mid,
                                    name: m.name,
                                    picture: m.picture,
                                });
                            }))
                            .child(render_avatar(AvatarProps::new(&m.mid, &m.name, 34.0), theme, cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.5))
                                    .text_color(theme.primary)
                                    .child(m.name.clone()),
                            )
                            .when(!is_square, |el| {
                                el.child(
                                    div()
                                        .id(("group-member-remove", idx))
                                        .h(px(26.0))
                                        .px(px(10.0))
                                        .rounded(px(6.0))
                                        .bg(theme.field)
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .text_size(px(11.5))
                                        .text_color(theme.badge_red)
                                        .hover(|s| s.opacity(0.85))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.confirm_remove = Some(rm_m.clone());
                                            cx.notify();
                                        }))
                                        .child("ลบ"),
                                )
                            }),
                    );
                }

                if !self.invitees.is_empty() {
                    members_scroll = members_scroll.child(
                        div()
                            .px(px(4.0))
                            .pt(px(10.0))
                            .pb(px(4.0))
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.secondary)
                            .child(format!("เชิญแล้ว {}", self.invitees.len())),
                    );
                    for (idx, m) in self.invitees.iter().enumerate() {
                        let cancel_mid = m.mid.clone();
                        members_scroll = members_scroll.child(
                            div()
                                .id(("group-invitee-row", idx))
                                .h(px(46.0))
                                .px(px(6.0))
                                .rounded(px(8.0))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(10.0))
                                .child(render_avatar(
                                    AvatarProps::new(&m.mid, &m.name, 34.0),
                                    theme,
                                    cx,
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(13.5))
                                        .text_color(theme.primary)
                                        .child(m.name.clone()),
                                )
                                .child(
                                    div()
                                        .id(("group-invitee-cancel", idx))
                                        .h(px(26.0))
                                        .px(px(10.0))
                                        .rounded(px(6.0))
                                        .bg(theme.field)
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .text_size(px(11.5))
                                        .text_color(theme.primary)
                                        .hover(|s| s.opacity(0.85))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.do_cancel_invitation(cancel_mid.clone(), cx);
                                        }))
                                        .child("ยกเลิกคำเชิญ"),
                                ),
                        );
                    }
                }

                let mut panel = div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .child(render_avatar(
                                AvatarProps::new(&chat.id, &chat.name, 40.0),
                                theme,
                                cx,
                            ))
                            .when(!is_square, |el| {
                                el.child(
                                    div()
                                        .flex_1()
                                        .h(px(36.0))
                                        .px(px(10.0))
                                        .rounded(px(8.0))
                                        .bg(theme.field)
                                        .flex()
                                        .items_center()
                                        .child(self.name_input.clone()),
                                )
                                .child(
                                    div()
                                        .id("group-rename-save")
                                        .h(px(36.0))
                                        .px(px(14.0))
                                        .rounded(px(8.0))
                                        .bg(theme.line_green)
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(0xffffff))
                                        .when(!renamed, |el| el.opacity(0.45))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.do_rename(cx);
                                        }))
                                        .child("บันทึก"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(10.0))
                            .bg(theme.row_hover)
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .text_size(px(12.5))
                            .child(
                                div()
                                    .text_color(theme.secondary)
                                    .child(format!("ID ห้อง: {}", chat.id)),
                            )
                            .child(
                                div()
                                    .id("group-mute-toggle")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(theme.field)
                                    .cursor_pointer()
                                    .text_color(if chat.muted {
                                        theme.badge_red
                                    } else {
                                        theme.primary
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_mute(cx);
                                    }))
                                    .child(if chat.muted {
                                        "🔇 ปิดการแจ้งเตือนอยู่"
                                    } else {
                                        "🔔 เปิดการแจ้งเตือน"
                                    }),
                            ),
                    )
                    .child(members_scroll);

                if let Some(target) = self.confirm_remove.clone() {
                    panel = panel.child(
                        div()
                            .p(px(12.0))
                            .rounded(px(10.0))
                            .bg(theme.row_hover)
                            .border_1()
                            .border_color(theme.badge_red)
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.5))
                                    .text_color(theme.primary)
                                    .child(format!("ลบ {} ออกจากกลุ่มหรือไม่?", target.name)),
                            )
                            .child(
                                div()
                                    .id("group-rm-cancel")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(theme.field)
                                    .cursor_pointer()
                                    .text_size(px(12.0))
                                    .text_color(theme.primary)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.confirm_remove = None;
                                        cx.notify();
                                    }))
                                    .child("ยกเลิก"),
                            )
                            .child(
                                div()
                                    .id("group-rm-confirm")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(theme.badge_red)
                                    .cursor_pointer()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(0xffffff))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.do_remove_member(target.clone(), cx);
                                    }))
                                    .child("ลบ"),
                            ),
                    );
                }

                panel
                    .child(
                        div().flex().justify_end().child(
                            div()
                                .id("group-members-close")
                                .h(px(32.0))
                                .px(px(16.0))
                                .rounded(px(8.0))
                                .bg(theme.field)
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .text_size(px(13.0))
                                .text_color(theme.primary)
                                .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                                .child("ปิด"),
                        ),
                    )
                    .into_any_element()
            }
        };

        let card = div()
            .id("group-sheet-card")
            .w(px(420.0))
            .max_h(px(max_h))
            .rounded(px(16.0))
            .bg(theme.popover)
            .border_1()
            .border_color(theme.separator)
            .shadow_lg()
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .h(px(50.0))
                    .px(px(20.0))
                    .border_b_1()
                    .border_color(theme.separator)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.primary)
                            .child(title),
                    )
                    .child(
                        div()
                            .id("group-sheet-x")
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(17.0))
                            .text_color(theme.secondary)
                            .hover(|s| s.bg(theme.row_hover).text_color(theme.primary))
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                            .child("×"),
                    ),
            )
            .child(div().p(px(18.0)).child(body));

        let overlay = div()
            .id("group-sheet-backdrop")
            .track_focus(&self.focus_handle)
            .w(viewport.width)
            .h(viewport.height)
            .bg(hsla(0.0, 0.0, 0.0, 0.48))
            .flex()
            .items_center()
            .justify_center()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.close(cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.close(cx);
                }),
            )
            .child(card);

        Some(deferred(anchored().position(point(px(0.0), px(0.0))).child(overlay)).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn friend(mid: &str, name: &str, kind: &str) -> Friend {
        Friend {
            mid: mid.into(),
            name: name.into(),
            picture: None,
            kind: kind.into(),
        }
    }

    #[test]
    fn filter_friends_excludes_self_bots_and_existing_members() {
        let list = vec![
            friend("me", "Nara", "dm"),
            friend("u1", "Arm", "dm"),
            friend("u2", "Kanya Design", "dm"),
            friend("b1", "Official", "bot"),
        ];
        let mut exclude = HashSet::new();
        exclude.insert("u1".into());
        let out = filter_friends(&list, "me", &exclude, "kanya");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].mid, "u2");
    }

    #[test]
    fn rename_and_create_validation() {
        assert!(!can_rename_group("ทีม Harvest", "  "));
        assert!(!can_rename_group("ทีม Harvest", "ทีม Harvest"));
        assert!(can_rename_group("ทีม Harvest", "ทีม Harvest 2"));
        assert!(!can_create_group("  ", 2));
        assert!(!can_create_group("กลุ่มใหม่", 0));
        assert!(can_create_group("กลุ่มใหม่", 1));
    }

    #[test]
    fn group_sheet_token_rejects_stale_or_mismatched_chat() {
        let mode = GroupSheetMode::Members(Box::new(Chat {
            id: "c_new".into(),
            ..Default::default()
        }));
        assert!(is_current_group_sheet(3, 3, Some(&mode), "c_new"));
        assert!(!is_current_group_sheet(3, 2, Some(&mode), "c_new"));
        assert!(!is_current_group_sheet(3, 3, Some(&mode), "c_old"));
        assert!(!is_current_group_sheet(3, 3, None, "c_new"));
        assert!(!is_current_group_sheet(
            3,
            3,
            Some(&GroupSheetMode::Create),
            "c_new"
        ));
    }
}
