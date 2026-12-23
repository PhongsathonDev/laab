//! Virtualized chat list column with chat folders, search filter, pin/mute
//! indicators, vault-backed avatars, and Thai relative timestamps.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui::{
    AnyElement, AppContext, Context, Entity, Focusable, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, ParentElement, StatefulInteractiveElement, Styled,
    UniformListScrollHandle, Window, anchored, deferred, div, hsla, point,
    prelude::FluentBuilder, px, rgb, uniform_list,
};
use laab_core::model::{Chat, Workspace};
use laab_core::service::{ChatList, FolderAction, LaabService};

use crate::components::avatar::{AvatarProps, render_avatar};
#[cfg(test)]
use crate::components::avatar::{color_for as avatar_color, initial_for as avatar_initial};
use crate::components::context_menu::{
    ContextMenuItem, ContextMenuState, MenuAction, render_context_menu,
};
use crate::components::icons::{IconName, icon};
use crate::components::text_input::{TextInput, TextInputEvent};
use crate::runtime::TokioBridge;
use crate::theme::Theme;
use crate::util::time::list_label;
use crate::views::rail::unread_badge_label;

/// Fixed row height used by `gpui::uniform_list`.
pub const ROW_HEIGHT: f32 = 66.0;
/// Avatar placeholder diameter in logical pixels.
const AVATAR_SIZE: f32 = 46.0;

/// Active tab / folder filter above the chat list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ChatFilter {
    #[default]
    All,
    Friends,
    Groups,
    Square,
    Official,
    Folder(String),
    Requests,
}

/// Sort order for chats within the active filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChatSort {
    #[default]
    Recent,
    Unread,
}

impl ChatSort {
    pub fn toggled(self) -> Self {
        match self {
            Self::Recent => Self::Unread,
            Self::Unread => Self::Recent,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Recent => "เวลา",
            Self::Unread => "ยังไม่อ่าน",
        }
    }
}

/// A single row in the virtualized chat list.
#[derive(Debug, Clone)]
pub enum ListRow {
    Chat {
        chat: Chat,
        folder: Option<String>,
    },
    Folder {
        folder: Workspace,
        chats: Vec<Chat>,
        open: bool,
    },
}

/// Create or rename folder dialog state.
#[derive(Debug, Clone)]
pub struct FolderDialogState {
    pub rename_id: Option<String>,
    pub name: String,
    pub error: Option<String>,
}

/// Drops `"เขา: "` / `"คุณ: "` / `"They: "` / `"You: "` prefixes from list previews
/// and replaces raw sticon markers with a readable placeholder.
pub fn list_preview(preview: &str) -> String {
    let trimmed = preview
        .strip_prefix("เขา: ")
        .or_else(|| preview.strip_prefix("คุณ: "))
        .or_else(|| preview.strip_prefix("They: "))
        .or_else(|| preview.strip_prefix("You: "))
        .unwrap_or(preview);

    // Replace `\u{200c}sticon:product:id:ver\u{200c}` with `[emoji]`.
    let out = if !trimmed.contains("\u{200c}sticon:") {
        trimmed.to_string()
    } else {
        let mut buf = String::with_capacity(trimmed.len());
        let mut rest = trimmed;
        while let Some(start) = rest.find("\u{200c}sticon:") {
            buf.push_str(&rest[..start]);
            let after_start = &rest[start + "\u{200c}sticon:".len()..];
            if let Some(end) = after_start.find('\u{200c}') {
                buf.push_str("[emoji]");
                rest = &after_start[end + '\u{200c}'.len_utf8()..];
            } else {
                buf.push_str("[emoji]");
                rest = "";
                break;
            }
        }
        buf.push_str(rest);
        buf
    };
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Returns `true` when the chat has unread messages or a local unread mark.
pub fn looks_unread(chat: &Chat) -> bool {
    chat.unread > 0 || chat.marked_unread || chat.unread_from.is_some()
}

/// Returns `true` if `chat` is the user's own Keep Memo room.
pub fn is_keep_memo(chat: &Chat, my_mid: Option<&str>) -> bool {
    my_mid.is_some_and(|me| !me.is_empty() && chat.id == me)
}

/// Counts chats waiting in the message request box and whether any are unread.
pub fn request_box(list: &ChatList) -> (usize, bool) {
    let mut count = 0;
    let mut unread = false;
    for chat in &list.chats {
        if chat.request {
            count += 1;
            if chat.unread > 0 {
                unread = true;
            }
        }
    }
    (count, unread)
}

/// Filters and sorts chats matching `desktop/src/lib/chatList.ts`.
pub fn filter_chats(list: &ChatList, filter: &ChatFilter, sort: ChatSort, query: &str) -> Vec<Chat> {
    let pinned_ids = list
        .pins
        .get("main")
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let folder_ids: Option<HashSet<&str>> = match filter {
        ChatFilter::Folder(id) => Some(
            list.pins
                .get(id)
                .map(|v| v.iter().map(String::as_str).collect())
                .unwrap_or_default(),
        ),
        _ => None,
    };

    let q = query.trim().to_lowercase();

    let mut filtered: Vec<Chat> = list
        .chats
        .iter()
        .filter(|c| match filter {
            ChatFilter::Requests => c.request,
            _ => !c.request,
        })
        .filter(|c| match filter {
            ChatFilter::Friends => c.kind == "dm",
            ChatFilter::Groups => c.kind == "group",
            ChatFilter::Square => c.kind == "square",
            ChatFilter::Official => c.kind == "bot",
            ChatFilter::Folder(_) => folder_ids.as_ref().is_some_and(|ids| ids.contains(c.id.as_str())),
            ChatFilter::All | ChatFilter::Requests => true,
        })
        .filter(|c| {
            if q.is_empty() {
                true
            } else {
                c.name.to_lowercase().contains(&q) || c.preview.to_lowercase().contains(&q)
            }
        })
        .cloned()
        .collect();

    filtered.sort_by(|a, b| {
        if sort == ChatSort::Unread {
            let ua = looks_unread(a) as u8;
            let ub = looks_unread(b) as u8;
            if ua != ub {
                return ub.cmp(&ua);
            }
        }
        b.last_activity
            .partial_cmp(&a.last_activity)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    if pinned_ids.is_empty() {
        return filtered;
    }

    let rank: HashMap<&str, usize> = pinned_ids
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();

    let mut pinned = Vec::new();
    let mut unpinned = Vec::new();
    for chat in filtered {
        if rank.contains_key(chat.id.as_str()) {
            pinned.push(chat);
        } else {
            unpinned.push(chat);
        }
    }
    pinned.sort_by_key(|c| rank[c.id.as_str()]);
    pinned.extend(unpinned);
    pinned
}

/// Maps each chat id to the first user folder (workspace != `"main"`) containing it.
pub fn folder_of(list: &ChatList) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for w in &list.workspaces {
        if w.id == "main" {
            continue;
        }
        if let Some(ids) = list.pins.get(&w.id) {
            for id in ids {
                out.entry(id.clone()).or_insert_with(|| w.id.clone());
            }
        }
    }
    out
}

/// Display name for a folder; falls back to its first chat names when unnamed.
pub fn folder_name(folder: &Workspace, list: &ChatList) -> String {
    if !folder.name.trim().is_empty() {
        return folder.name.clone();
    }
    let names: Vec<&str> = list
        .pins
        .get(&folder.id)
        .map(Vec::as_slice)
        .unwrap_or(&[])
        .iter()
        .filter_map(|id| list.chats.iter().find(|c| &c.id == id).map(|c| c.name.as_str()))
        .take(3)
        .collect();
    if names.is_empty() {
        "โฟลเดอร์ใหม่".into()
    } else {
        names.join(", ")
    }
}

/// Groups chats under expandable folder rows (matching `ChatList.tsx`).
pub fn group_rows(list: &ChatList, chats: &[Chat], open: &HashSet<String>) -> Vec<ListRow> {
    let of = folder_of(list);
    let mut members: HashMap<&str, Vec<Chat>> = HashMap::new();
    for c in chats {
        if let Some(f) = of.get(&c.id) {
            members.entry(f.as_str()).or_default().push(c.clone());
        }
    }
    let folder_map: HashMap<&str, &Workspace> =
        list.workspaces.iter().map(|w| (w.id.as_str(), w)).collect();

    let mut rows = Vec::new();
    let mut shown = HashSet::new();
    for c in chats {
        let Some(f) = of.get(&c.id) else {
            rows.push(ListRow::Chat {
                chat: c.clone(),
                folder: None,
            });
            continue;
        };
        if !shown.insert(f.as_str()) {
            continue;
        }
        let Some(folder) = folder_map.get(f.as_str()) else {
            rows.push(ListRow::Chat {
                chat: c.clone(),
                folder: None,
            });
            continue;
        };
        let inside = members.remove(f.as_str()).unwrap_or_default();
        let is_open = open.contains(f);
        rows.push(ListRow::Folder {
            folder: (*folder).clone(),
            chats: inside.clone(),
            open: is_open,
        });
        if is_open {
            for m in inside {
                rows.push(ListRow::Chat {
                    chat: m,
                    folder: Some(f.clone()),
                });
            }
        }
    }
    rows
}

/// Splits `text` into `(before, matched, after)` for case-insensitive highlight.
pub fn split_highlight<'a>(text: &'a str, query: &str) -> Option<(&'a str, &'a str, &'a str)> {
    let q = query.trim();
    if q.is_empty() {
        return None;
    }
    let q_lower = q.to_lowercase();
    let text_lower = text.to_lowercase();
    let byte_idx = text_lower.find(&q_lower)?;
    // Map byte index safely only when UTF-8 char boundaries align with the original string.
    if text.is_char_boundary(byte_idx) && text.is_char_boundary(byte_idx + q_lower.len()) {
        Some((
            &text[..byte_idx],
            &text[byte_idx..byte_idx + q_lower.len()],
            &text[byte_idx + q_lower.len()..],
        ))
    } else {
        None
    }
}

/// Callback invoked when a chat row is clicked.
pub type SelectChatCallback = Rc<dyn Fn(Chat, &mut Window, &mut gpui::App)>;

/// Stateful virtualized chat list pane.
pub struct ChatListView {
    service: LaabService,
    bridge: TokioBridge,
    my_mid: Option<String>,
    pub list: Option<ChatList>,
    pub filter: ChatFilter,
    pub sort: ChatSort,
    pub query: String,
    pub collapsed_folders: HashSet<String>,
    pub selected_chat_id: Option<String>,
    pub folder_dialog: Option<FolderDialogState>,
    pub context_menu: Option<ContextMenuState>,
    pub error: Option<String>,
    cached_rows: Vec<ListRow>,
    cached_pinned: HashSet<String>,
    search_input: Entity<TextInput>,
    folder_input: Entity<TextInput>,
    scroll_handle: UniformListScrollHandle,
    on_select: Option<SelectChatCallback>,
}

impl ChatListView {
    pub fn new(
        service: LaabService,
        bridge: TokioBridge,
        my_mid: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input = cx.new(|cx| {
            TextInput::new(cx)
                .with_placeholder("ค้นหาข้อความและห้องแชท")
                .with_font_size(12.5)
                .with_line_height(18.0)
                .with_padding(0.0, 0.0)
                .with_chromeless(true)
                .with_submit_on_enter(false)
        });
        let folder_input = cx.new(|cx| {
            TextInput::new(cx)
                .with_placeholder("ชื่อโฟลเดอร์")
                .with_font_size(13.0)
                .with_line_height(20.0)
                .with_padding(10.0, 8.0)
                .with_submit_on_enter(true)
        });

        cx.subscribe(&search_input, |this, _, event: &TextInputEvent, cx| {
            if let TextInputEvent::Changed(text) = event {
                this.query = text.to_string();
                this.recompute_rows();
                cx.notify();
            }
        })
        .detach();

        cx.subscribe(&folder_input, |this, _, event: &TextInputEvent, cx| {
            match event {
                TextInputEvent::Changed(text) => {
                    if let Some(dialog) = this.folder_dialog.as_mut() {
                        dialog.name = text.to_string();
                        dialog.error = None;
                        cx.notify();
                    }
                }
                TextInputEvent::Submit(text) => {
                    if let Some(dialog) = this.folder_dialog.as_mut() {
                        dialog.name = text.to_string();
                    }
                    this.submit_folder_dialog(cx);
                }
                TextInputEvent::ArrowUp | TextInputEvent::ArrowDown => {}
            }
        })
        .detach();

        let mut view = Self {
            service,
            bridge,
            my_mid,
            list: None,
            filter: ChatFilter::All,
            sort: ChatSort::Recent,
            query: String::new(),
            collapsed_folders: HashSet::new(),
            selected_chat_id: None,
            folder_dialog: None,
            context_menu: None,
            error: None,
            cached_rows: Vec::new(),
            cached_pinned: HashSet::new(),
            search_input,
            folder_input,
            scroll_handle: UniformListScrollHandle::new(),
            on_select: None,
        };
        view.reload_sync();
        view
    }

    pub fn set_on_select(&mut self, cb: SelectChatCallback) {
        self.on_select = Some(cb);
    }

    pub fn close_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.context_menu.is_some() {
            self.context_menu = None;
            cx.notify();
        }
    }

    fn open_chat_context_menu(
        &mut self,
        chat: &Chat,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.entity().downgrade();
        let mut items: Vec<ContextMenuItem> = Vec::new();

        let pinned = self.cached_pinned.contains(&chat.id);
        let pin_label = if pinned {
            "เลิกปักหมุด"
        } else {
            "ปักหมุด"
        };
        {
            let w = weak.clone();
            let cid = chat.id.clone();
            items.push(ContextMenuItem::action(
                pin_label,
                Rc::new(move |_, cx| {
                    let _ = w.update(cx, |this, cx| {
                        this.set_pinned(&cid, "main", !pinned, cx);
                    });
                }),
            ));
        }

        let muted = chat.muted;
        let mute_label = if muted {
            "เปิดแจ้งเตือน"
        } else {
            "ปิดแจ้งเตือน"
        };
        {
            let w = weak.clone();
            let cid = chat.id.clone();
            items.push(ContextMenuItem::action(
                mute_label,
                Rc::new(move |_, cx| {
                    let _ = w.update(cx, |this, cx| {
                        this.set_muted(&cid, !muted, cx);
                    });
                }),
            ));
        }

        if looks_unread(chat) {
            let w = weak.clone();
            let cid = chat.id.clone();
            items.push(ContextMenuItem::action(
                "อ่านทั้งหมด",
                Rc::new(move |_, cx| {
                    let _ = w.update(cx, |this, cx| {
                        this.mark_chat_read(&cid, cx);
                    });
                }),
            ));
        } else {
            let w = weak.clone();
            let cid = chat.id.clone();
            items.push(ContextMenuItem::action(
                "ทำเครื่องหมายว่ายังไม่ได้อ่าน",
                Rc::new(move |_, cx| {
                    let _ = w.update(cx, |this, cx| {
                        this.mark_chat_unread(&cid, cx);
                    });
                }),
            ));
        }

        items.push(ContextMenuItem::Separator);
        items.push(ContextMenuItem::header("ย้ายไปยังโฟลเดอร์"));

        let current_folder = self.list.as_ref().and_then(|l| folder_of(l).get(&chat.id).cloned());
        if let Some(list) = &self.list {
            let folders: Vec<(String, String, bool)> = list
                .workspaces
                .iter()
                .filter(|w| w.id != "main")
                .map(|w| {
                    let inside = list
                        .pins
                        .get(&w.id)
                        .is_some_and(|ids| ids.contains(&chat.id));
                    (w.id.clone(), folder_name(w, list), inside)
                })
                .collect();
            for (fid, fname, inside) in folders {
                let w = weak.clone();
                let cid = chat.id.clone();
                items.push(ContextMenuItem::checkbox(
                    fname,
                    inside,
                    Rc::new(move |_, cx| {
                        let _ = w.update(cx, |this, cx| {
                            this.set_pinned(&cid, &fid, !inside, cx);
                        });
                    }),
                ));
            }
            if let Some(cf) = &current_folder
                && let Some(folder) = list.workspaces.iter().find(|w| &w.id == cf)
            {
                let label = format!("นำออกจาก {}", folder_name(folder, list));
                let w = weak.clone();
                let cid = chat.id.clone();
                let from_id = cf.clone();
                items.push(ContextMenuItem::action(
                    label,
                    Rc::new(move |_, cx| {
                        let _ = w.update(cx, |this, cx| {
                            this.leave_folder(&cid, &from_id, cx);
                        });
                    }),
                ));
            }
        }
        {
            let w = weak.clone();
            items.push(ContextMenuItem::action(
                "สร้างโฟลเดอร์แชท…",
                Rc::new(move |window, cx| {
                    let _ = w.update(cx, |this, cx| {
                        this.open_create_folder_dialog(window, cx);
                    });
                }),
            ));
        }

        items.push(ContextMenuItem::Separator);
        {
            let w = weak.clone();
            let cid = chat.id.clone();
            items.push(ContextMenuItem::danger(
                "ซ่อน",
                Rc::new(move |_, cx| {
                    let _ = w.update(cx, |this, cx| {
                        this.hide_chat(&cid, cx);
                    });
                }),
            ));
        }

        self.context_menu = Some(ContextMenuState::new(position, items));
        cx.notify();
    }

    fn set_pinned(
        &mut self,
        chat_id: &str,
        workspace_id: &str,
        pinned: bool,
        cx: &mut Context<Self>,
    ) {
        let service = self.service.clone();
        let bridge = self.bridge.clone();
        let cid = chat_id.to_string();
        let wid = workspace_id.to_string();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move { service.pin_chat(&cid, &wid, pinned).await })
                .await;
            if let Ok(Err(err)) = res {
                let _ = this.update(cx, |view, cx| {
                    view.error = Some(format!("ปักหมุดไม่สำเร็จ: {err}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn set_muted(&mut self, chat_id: &str, muted: bool, cx: &mut Context<Self>) {
        let service = self.service.clone();
        let bridge = self.bridge.clone();
        let cid = chat_id.to_string();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move { service.mute_chat(&cid, muted).await })
                .await;
            if let Ok(Err(err)) = res {
                let _ = this.update(cx, |view, cx| {
                    view.error = Some(format!("ตั้งค่าการแจ้งเตือนไม่สำเร็จ: {err}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn mark_chat_read(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        let service = self.service.clone();
        let bridge = self.bridge.clone();
        let cid = chat_id.to_string();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move { service.mark_read(&cid, false).await })
                .await;
            if let Ok(Err(err)) = res {
                let _ = this.update(cx, |view, cx| {
                    view.error = Some(format!("ทำเครื่องหมายว่าอ่านแล้วไม่สำเร็จ: {err}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn mark_chat_unread(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        if let Ok(_) = self.service.state.store().set_marked_unread(chat_id, true) {
            self.service.state.chats_changed();
        }
        let _ = cx;
    }

    fn leave_folder(&mut self, chat_id: &str, from_id: &str, cx: &mut Context<Self>) {
        if let Err(err) = self.service.manage_folder(FolderAction::MoveChat {
            chat_id: chat_id.to_string(),
            from: Some(from_id.to_string()),
            to: None,
        }) {
            self.error = Some(format!("ย้ายออกจากโฟลเดอร์ไม่สำเร็จ: {err}"));
            cx.notify();
        }
    }

    fn hide_chat(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        if self.service.state.demo {
            let _ = self.service.state.store().hide_chat(chat_id);
            self.service.state.chats_changed();
            return;
        }
        let state = self.service.state.clone();
        let bridge = self.bridge.clone();
        let cid = chat_id.to_string();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move { laab_core::actions::hide_chat(&state, &cid).await })
                .await;
            if let Ok(Err(err)) = res {
                let _ = this.update(cx, |view, cx| {
                    view.error = Some(format!("ซ่อนแชทไม่สำเร็จ: {err}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn set_my_mid(&mut self, mid: Option<String>) {
        self.my_mid = mid;
    }

    pub fn set_selected_chat(&mut self, chat_id: Option<String>, cx: &mut Context<Self>) {
        self.selected_chat_id = chat_id;
        cx.notify();
    }

    /// Reloads the chat list from `LaabService` and recomputes virtualized rows.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.reload_sync();
        cx.notify();
    }

    fn reload_sync(&mut self) {
        match self.service.list_chats() {
            Ok(list) => {
                self.error = None;
                self.list = Some(list);
                self.recompute_rows();
            }
            Err(err) => {
                tracing::warn!("failed to list chats: {err:#}");
                self.error = Some(format!("โหลดรายชื่อแชทไม่สำเร็จ: {err}"));
            }
        }
    }

    fn recompute_rows(&mut self) {
        let Some(list) = &self.list else {
            self.cached_rows.clear();
            self.cached_pinned.clear();
            return;
        };
        self.cached_pinned = list
            .pins
            .get("main")
            .map(|v| v.iter().cloned().collect())
            .unwrap_or_default();

        let chats = filter_chats(list, &self.filter, self.sort, &self.query);
        let grouped = self.filter == ChatFilter::All && self.query.trim().is_empty();
        if grouped {
            let open: HashSet<String> = list
                .workspaces
                .iter()
                .filter(|w| w.id != "main" && !self.collapsed_folders.contains(&w.id))
                .map(|w| w.id.clone())
                .collect();
            self.cached_rows = group_rows(list, &chats, &open);
        } else {
            self.cached_rows = chats
                .into_iter()
                .map(|chat| ListRow::Chat { chat, folder: None })
                .collect();
        }
    }

    pub fn set_filter(&mut self, filter: ChatFilter, cx: &mut Context<Self>) {
        self.filter = filter;
        self.recompute_rows();
        cx.notify();
    }

    pub fn toggle_sort(&mut self, cx: &mut Context<Self>) {
        self.sort = self.sort.toggled();
        self.recompute_rows();
        cx.notify();
    }

    pub fn toggle_folder(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.collapsed_folders.remove(id) {
            self.collapsed_folders.insert(id.to_string());
        }
        self.recompute_rows();
        cx.notify();
    }

    pub fn clear_query(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.query.clear();
        self.search_input.update(cx, |inp, cx| inp.clear(window, cx));
        self.recompute_rows();
        cx.notify();
    }

    pub fn open_create_folder_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.folder_dialog = Some(FolderDialogState {
            rename_id: None,
            name: String::new(),
            error: None,
        });
        self.folder_input.update(cx, |inp, cx| inp.clear(window, cx));
        let handle = self.folder_input.focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    pub fn open_rename_folder_dialog(
        &mut self,
        folder: &Workspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = folder.name.clone();
        self.folder_dialog = Some(FolderDialogState {
            rename_id: Some(folder.id.clone()),
            name: name.clone(),
            error: None,
        });
        self.folder_input
            .update(cx, |inp, cx| inp.set_text(name, window, cx));
        let handle = self.folder_input.focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    pub fn close_folder_dialog(&mut self, cx: &mut Context<Self>) {
        self.folder_dialog = None;
        cx.notify();
    }

    pub fn submit_folder_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.folder_dialog.as_mut() else {
            return;
        };
        let input_text = self.folder_input.read(cx).text().to_string();
        let name = input_text.trim().to_string();
        dialog.name = input_text;
        if name.is_empty() {
            dialog.error = Some("กรุณาใส่ชื่อโฟลเดอร์".into());
            cx.notify();
            return;
        }
        let rename_id = dialog.rename_id.clone();
        let action = match rename_id {
            Some(id) => FolderAction::Rename { id, name },
            None => FolderAction::Add { name },
        };
        match self.service.manage_folder(action) {
            Ok(created) => {
                self.folder_dialog = None;
                if let Some(workspace) = created {
                    self.filter = ChatFilter::Folder(workspace.id);
                }
                self.reload_sync();
                cx.notify();
            }
            Err(err) => {
                if let Some(dialog) = self.folder_dialog.as_mut() {
                    dialog.error = Some(err.to_string());
                }
                cx.notify();
            }
        }
    }

    pub fn delete_folder(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Err(err) = self
            .service
            .manage_folder(FolderAction::Delete { id: id.to_string() })
        {
            self.error = Some(format!("ลบโฟลเดอร์ไม่สำเร็จ: {err}"));
            cx.notify();
            return;
        }
        if matches!(&self.filter, ChatFilter::Folder(cur) if cur == id) {
            self.filter = ChatFilter::All;
        }
        self.collapsed_folders.remove(id);
        self.reload_sync();
        cx.notify();
    }

    pub fn selected_chat(&self) -> Option<Chat> {
        let id = self.selected_chat_id.as_deref()?;
        self.list
            .as_ref()?
            .chats
            .iter()
            .find(|c| c.id == id)
            .cloned()
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key.as_str() != "escape" {
            return;
        }
        if self.folder_dialog.is_some() {
            self.close_folder_dialog(cx);
            cx.stop_propagation();
        } else if self.context_menu.is_some() {
            self.close_context_menu(cx);
            cx.stop_propagation();
        } else if self.search_input.focus_handle(cx).is_focused(window) || !self.query.is_empty() {
            self.clear_query(window, cx);
            window.blur(cx);
            cx.stop_propagation();
        }
    }

    fn tab_has_unread(&self, filter: &ChatFilter) -> bool {
        let Some(list) = &self.list else {
            return false;
        };
        if matches!(filter, ChatFilter::All) {
            return false;
        }
        filter_chats(list, filter, ChatSort::Recent, "")
            .iter()
            .any(looks_unread)
    }

    fn render_tabs(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut tabs: Vec<(ChatFilter, String)> = vec![
            (ChatFilter::All, "ทั้งหมด".into()),
            (ChatFilter::Friends, "เพื่อน".into()),
        ];
        if let Some(list) = &self.list {
            for w in &list.workspaces {
                if w.id != "main" {
                    tabs.push((ChatFilter::Folder(w.id.clone()), folder_name(w, list)));
                }
            }
        }
        tabs.push((ChatFilter::Groups, "กลุ่ม".into()));
        tabs.push((ChatFilter::Square, "OpenChat".into()));
        tabs.push((ChatFilter::Official, "บัญชีทางการ".into()));

        let mut scroll_tabs = div()
            .id("chat-list-tabs-scroll")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(7.0))
            .overflow_x_scroll();

        for (idx, (filter, label)) in tabs.into_iter().enumerate() {
            let active = self.filter == filter;
            let has_unread = self.tab_has_unread(&filter);
            let target = filter.clone();
            let mut btn = div()
                .id(("chat-tab", idx))
                .relative()
                .flex_shrink_0()
                .h_full()
                .when(has_unread, |el| el.pr(px(6.0)))
                .flex()
                .items_center()
                .cursor_pointer()
                .text_size(px(12.5))
                .font_weight(if active {
                    FontWeight::BOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if active {
                    theme.primary
                } else {
                    theme.secondary
                })
                .hover(|h| h.text_color(theme.primary))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_filter(target.clone(), cx);
                }))
                .child(label);

            if has_unread {
                btn = btn.child(
                    div()
                        .absolute()
                        .top(px(12.0))
                        .right(px(0.0))
                        .size(px(5.0))
                        .rounded_full()
                        .bg(theme.line_green),
                );
            }
            if active {
                btn = btn.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(2.0))
                        .rounded_full()
                        .bg(theme.primary),
                );
            }
            scroll_tabs = scroll_tabs.child(btn);
        }

        div()
            .id("chat-list-tabs")
            .h(px(46.0))
            .px(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .border_b_1()
            .border_color(theme.separator)
            .child(scroll_tabs)
            .child(
                div()
                    .id("chat-tab-add-folder")
                    .flex_shrink_0()
                    .px(px(6.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .text_color(theme.secondary)
                    .hover(|h| h.bg(theme.row_hover).text_color(theme.primary))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_create_folder_dialog(window, cx);
                    }))
                    .child("+ โฟลเดอร์"),
            )
    }

    fn render_folder_toolbar(&self, theme: Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ChatFilter::Folder(folder_id) = &self.filter else {
            return None;
        };
        let list = self.list.as_ref()?;
        let folder = list.workspaces.iter().find(|w| &w.id == folder_id)?.clone();
        let count = list.pins.get(&folder.id).map_or(0, Vec::len);
        let fid_delete = folder.id.clone();

        Some(
            div()
                .id("chat-folder-toolbar")
                .px(px(12.0))
                .py(px(6.0))
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(theme.separator)
                .bg(theme.row_hover)
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.secondary)
                        .child(format!("{} · {count} แชท", folder_name(&folder, list))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .id("chat-folder-rename")
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(theme.primary)
                                .hover(|h| h.bg(theme.field))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_rename_folder_dialog(&folder, window, cx);
                                }))
                                .child("เปลี่ยนชื่อ"),
                        )
                        .child(
                            div()
                                .id("chat-folder-delete")
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(theme.badge_red)
                                .hover(|h| h.bg(theme.field))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.delete_folder(&fid_delete, cx);
                                }))
                                .child("ลบโฟลเดอร์"),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_search_bar(
        &self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let search_focused = self.search_input.focus_handle(cx).is_focused(window);
        let has_query = !self.query.is_empty();
        let search_el = self.search_input.update(cx, |inp, cx| {
            inp.render_themed(theme, window, cx).into_any_element()
        });

        let mut field = div()
            .id("chat-search-field")
            .flex_1()
            .min_w_0()
            .h(px(34.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .bg(theme.field)
            .border_1()
            .border_color(if search_focused {
                theme.line_green
            } else {
                hsla(0.0, 0.0, 0.0, 0.0)
            })
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .cursor_text()
            .on_click(cx.listener(|this, _, window, cx| {
                let handle = this.search_input.focus_handle(cx);
                window.focus(&handle, cx);
                cx.notify();
            }))
            .child(icon(IconName::Search, 14.0, theme.secondary))
            .child(div().flex_1().min_w_0().overflow_hidden().child(search_el));

        if has_query {
            field = field.child(
                div()
                    .id("chat-search-clear")
                    .size(px(16.0))
                    .rounded_full()
                    .bg(theme.secondary)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_size(px(9.5))
                    .text_color(theme.list)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.clear_query(window, cx);
                    }))
                    .child(icon(IconName::Close, 9.5, theme.list)),
            );
        }

        div()
            .px(px(12.0))
            .py(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .child(field)
            .child(
                div()
                    .id("chat-sort-toggle")
                    .h(px(34.0))
                    .px(px(8.0))
                    .rounded(px(8.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .text_color(if self.sort == ChatSort::Unread {
                        theme.line_green
                    } else {
                        theme.secondary
                    })
                    .hover(|h| h.bg(theme.row_hover).text_color(theme.primary))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_sort(cx);
                    }))
                    .child(icon(
                        IconName::Sort,
                        13.0,
                        if self.sort == ChatSort::Unread {
                            theme.line_green
                        } else {
                            theme.secondary
                        },
                    ))
                    .child(self.sort.label()),
            )
    }

    fn render_request_entry(&self, theme: Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let list = self.list.as_ref()?;
        if !self.query.trim().is_empty() {
            return None;
        }
        let (count, unread) = request_box(list);
        if self.filter == ChatFilter::Requests {
            return Some(
                div()
                    .id("chat-requests-back")
                    .px(px(14.0))
                    .pb(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .text_color(theme.secondary)
                    .hover(|h| h.text_color(theme.primary))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_filter(ChatFilter::All, cx);
                    }))
                    .child(icon(IconName::ChevronLeft, 13.0, theme.secondary))
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.primary)
                            .child("คำขอข้อความ"),
                    )
                    .child(count.to_string())
                    .into_any_element(),
            );
        }
        if self.filter != ChatFilter::All || count == 0 {
            return None;
        }
        Some(
            div()
                .id("chat-requests-entry")
                .mx(px(8.0))
                .mb(px(4.0))
                .px(px(8.0))
                .py(px(7.0))
                .rounded(px(8.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                .cursor_pointer()
                .hover(|h| h.bg(theme.row_hover))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.set_filter(ChatFilter::Requests, cx);
                }))
                .child(
                    div()
                        .relative()
                        .size(px(34.0))
                        .rounded_full()
                        .bg(theme.field)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(14.0))
                        .text_color(theme.secondary)
                        .child(icon(IconName::Mail, 16.0, theme.secondary))
                        .when(unread, |s| {
                            s.child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .right_0()
                                    .size(px(8.0))
                                    .rounded_full()
                                    .bg(theme.line_green),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .text_size(px(13.0))
                        .text_color(theme.primary)
                        .child("คำขอข้อความ"),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme.secondary)
                        .child(count.to_string()),
                )
                .into_any_element(),
        )
    }

    fn render_folder_row(
        &self,
        ix: usize,
        folder: &Workspace,
        chats: &[Chat],
        open: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = !open
            && self
                .selected_chat_id
                .as_deref()
                .is_some_and(|sel| chats.iter().any(|c| c.id == sel));
        let unread: i64 = chats
            .iter()
            .filter(|c| !c.muted)
            .map(|c| c.unread.max(0))
            .sum();
        let muted_unread: i64 = chats
            .iter()
            .filter(|c| c.muted)
            .map(|c| c.unread.max(0))
            .sum();
        let latest = chats
            .iter()
            .map(|c| c.last_activity)
            .fold(0.0_f64, f64::max);
        let name = self
            .list
            .as_ref()
            .map(|l| folder_name(folder, l))
            .unwrap_or_else(|| folder.name.clone());
        let subtitle = if folder.name.is_empty() {
            format!("{} แชท", chats.len())
        } else {
            chats
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let fid = folder.id.clone();

        div()
            .id(("folder-row", ix))
            .w_full()
            .h(px(ROW_HEIGHT))
            .overflow_hidden()
            .px(px(12.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .cursor_pointer()
            .bg(if selected {
                theme.row_selected
            } else {
                theme.list
            })
            .hover(|h| h.bg(theme.row_hover))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_folder(&fid, cx);
            }))
            .child(
                div()
                    .size(px(AVATAR_SIZE))
                    .flex_shrink_0()
                    .rounded(px(14.0))
                    .bg(theme.field)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(19.0))
                    .text_color(theme.line_green)
                    .child(icon(
                        if open {
                            IconName::FolderOpen
                        } else {
                            IconName::Folder
                        },
                        20.0,
                        theme.line_green,
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.primary)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(12.5))
                                    .text_color(theme.secondary)
                                    .child(format!("({})", chats.len())),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .child(icon(
                                        if open {
                                            IconName::ChevronDown
                                        } else {
                                            IconName::ChevronRight
                                        },
                                        11.0,
                                        theme.secondary,
                                    )),
                            )
                            .child(
                                div()
                                    .ml_auto()
                                    .flex_shrink_0()
                                    .text_size(px(11.0))
                                    .text_color(theme.secondary)
                                    .child(list_label(latest)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .text_color(theme.secondary)
                                    .child(subtitle),
                            )
                            .when_some(
                                if unread > 0 {
                                    unread_badge_label(unread).map(|l| (l, theme.badge_red))
                                } else {
                                    unread_badge_label(muted_unread).map(|l| (l, theme.secondary))
                                },
                                |el, (label, bg)| {
                                    el.child(
                                        div()
                                            .flex_shrink_0()
                                            .min_w(px(20.0))
                                            .h(px(19.0))
                                            .px(px(6.0))
                                            .rounded_full()
                                            .bg(bg)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(rgb(0xffffff))
                                            .child(label),
                                    )
                                },
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_chat_row(
        &self,
        ix: usize,
        chat: &Chat,
        in_folder: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.selected_chat_id.as_deref() == Some(chat.id.as_str());
        let pinned = self.cached_pinned.contains(&chat.id);
        let keep = is_keep_memo(chat, self.my_mid.as_deref());
        let display_name = if keep {
            "Keep Memo".to_string()
        } else {
            chat.name.clone()
        };
        let preview = list_preview(&chat.preview);
        let time_text = list_label(chat.last_activity);
        let badge_count = if chat.unread > 0 {
            chat.unread
        } else {
            chat.unread_from_count
        };
        let badge_label = unread_badge_label(badge_count);
        let show_dot = badge_label.is_none() && (chat.marked_unread || chat.unread_from.is_some());
        let badge_bg = if chat.muted {
            theme.secondary
        } else {
            theme.badge_red
        };
        let dot_bg = if chat.muted {
            theme.secondary
        } else {
            theme.line_green
        };

        let row_bg = if selected {
            theme.row_selected
        } else if in_folder {
            theme.subtle_accent()
        } else {
            theme.list
        };
        let avatar_border = if selected {
            theme.row_selected
        } else {
            theme.list
        };

        let mut avatar = div()
            .relative()
            .size(px(AVATAR_SIZE))
            .flex_shrink_0()
            .child(render_avatar(
                AvatarProps::new(&chat.id, &display_name, AVATAR_SIZE)
                    .keep_memo(keep)
                    .badge_border(avatar_border),
                theme,
                cx,
            ));

        if pinned {
            avatar = avatar.child(
                div()
                    .absolute()
                    .top(px(-2.0))
                    .left(px(-2.0))
                    .size(px(17.0))
                    .rounded_full()
                    .bg(theme.pin)
                    .border_2()
                    .border_color(avatar_border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(IconName::Pin, 9.0, rgb(0xffffff).into())),
            );
        }

        let name_el: AnyElement = if !keep
            && let Some((before, matched, after)) = split_highlight(&display_name, &self.query)
        {
            div()
                .min_w_0()
                .truncate()
                .flex()
                .flex_row()
                .text_size(px(13.5))
                .font_weight(if selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(theme.primary)
                .child(before.to_string())
                .child(div().text_color(theme.line_green).child(matched.to_string()))
                .child(after.to_string())
                .into_any_element()
        } else {
            div()
                .min_w_0()
                .truncate()
                .text_size(px(13.5))
                .font_weight(if selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(theme.primary)
                .child(display_name)
                .into_any_element()
        };

        let chat_clone = chat.clone();
        let chat_ctx = chat.clone();

        div()
            .id(("chat-row", ix))
            .w_full()
            .h(px(ROW_HEIGHT))
            .overflow_hidden()
            .pl(px(if in_folder { 24.0 } else { 12.0 }))
            .pr(px(12.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .cursor_pointer()
            .bg(row_bg)
            .hover(|h| {
                h.bg(if selected {
                    theme.row_selected
                } else {
                    theme.row_hover
                })
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.selected_chat_id = Some(chat_clone.id.clone());
                if let Some(cb) = this.on_select.clone() {
                    cb(chat_clone.clone(), window, cx);
                }
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.open_chat_context_menu(&chat_ctx, ev.position, cx);
            }))
            .child(avatar)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .child(name_el)
                            .when(chat.kind == "bot", |el| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .size(px(14.0))
                                        .rounded_full()
                                        .bg(theme.oa_verified)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(icon(IconName::Check, 9.0, rgb(0xffffff).into())),
                                )
                            })
                            .when_some(
                                if chat.kind == "group" || chat.kind == "square" {
                                    chat.member_count.filter(|n| *n > 0)
                                } else {
                                    None
                                },
                                |el, n| {
                                    el.child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(12.5))
                                            .text_color(theme.secondary)
                                            .child(format!("({n})")),
                                    )
                                },
                            )
                            .when(chat.muted, |el| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .child(icon(IconName::BellSlash, 12.0, theme.secondary)),
                                )
                            })
                            .child(
                                div()
                                    .ml_auto()
                                    .flex_shrink_0()
                                    .text_size(px(11.0))
                                    .text_color(theme.secondary)
                                    .child(time_text),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .text_color(theme.secondary)
                                    .child(preview),
                            )
                            .when_some(badge_label, |el, label| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .min_w(px(20.0))
                                        .h(px(19.0))
                                        .px(px(6.0))
                                        .rounded_full()
                                        .bg(badge_bg)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgb(0xffffff))
                                        .child(label),
                                )
                            })
                            .when(show_dot, |el| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .size(px(9.0))
                                        .rounded_full()
                                        .bg(dot_bg),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_folder_dialog(
        &self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dialog = self.folder_dialog.as_ref()?;
        let is_rename = dialog.rename_id.is_some();
        let title = if is_rename {
            "เปลี่ยนชื่อโฟลเดอร์"
        } else {
            "สร้างโฟลเดอร์แชท"
        };
        let submit_label = if is_rename { "บันทึก" } else { "สร้าง" };
        let viewport = window.viewport_size();
        let input_el = self.folder_input.update(cx, |inp, cx| {
            inp.render_themed(theme, window, cx).into_any_element()
        });

        let mut card = div()
            .id("folder-dialog-card")
            .w(px(320.0))
            .p(px(18.0))
            .rounded(px(12.0))
            .bg(theme.popover)
            .border_1()
            .border_color(theme.separator)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(px(14.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.primary)
                    .child(title),
            )
            .child(div().id("folder-dialog-input").w_full().child(input_el));

        if let Some(err) = &dialog.error {
            card = card.child(
                div()
                    .text_size(px(11.5))
                    .text_color(theme.badge_red)
                    .child(err.clone()),
            );
        }

        card = card.child(
            div()
                .flex()
                .justify_end()
                .gap(px(8.0))
                .child(
                    div()
                        .id("folder-dialog-cancel")
                        .px(px(12.0))
                        .py(px(6.0))
                        .rounded(px(7.0))
                        .bg(theme.field)
                        .cursor_pointer()
                        .text_size(px(12.5))
                        .text_color(theme.primary)
                        .hover(|h| h.opacity(0.85))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_folder_dialog(cx);
                        }))
                        .child("ยกเลิก"),
                )
                .child(
                    div()
                        .id("folder-dialog-submit")
                        .px(px(14.0))
                        .py(px(6.0))
                        .rounded(px(7.0))
                        .bg(theme.line_green)
                        .cursor_pointer()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(0xffffff))
                        .hover(|h| h.opacity(0.9))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.submit_folder_dialog(cx);
                        }))
                        .child(submit_label),
                ),
        );

        Some(
            deferred(
                anchored().position(point(px(0.0), px(0.0))).child(
                    div()
                        .id("folder-dialog-backdrop")
                        .w(viewport.width)
                        .h(viewport.height)
                        .bg(hsla(0.0, 0.0, 0.0, 0.45))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.close_folder_dialog(cx);
                            }),
                        )
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .child(card),
                ),
            )
            .into_any_element(),
        )
    }

    /// Renders the chat list column with the active [`Theme`].
    pub fn render_themed(
        &self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let row_count = self.cached_rows.len();
        let empty_text = if !self.query.trim().is_empty() {
            "ไม่พบแชทที่ตรงกับคำค้นหา"
        } else {
            match &self.filter {
                ChatFilter::Requests => "ไม่มีคำขอข้อความ",
                ChatFilter::Folder(_) => "ยังไม่มีแชทในโฟลเดอร์นี้",
                _ => "ไม่มีแชท",
            }
        };

        let mut list_area = div().relative().flex_1().min_h_0().w_full();
        if let Some(err) = &self.error {
            list_area = list_area.child(
                div()
                    .px(px(16.0))
                    .pt(px(32.0))
                    .text_size(px(12.5))
                    .text_color(theme.badge_red)
                    .child(err.clone()),
            );
        } else if self.list.is_none() {
            list_area = list_area.child(
                div()
                    .px(px(16.0))
                    .pt(px(32.0))
                    .text_center()
                    .text_size(px(12.5))
                    .text_color(theme.secondary)
                    .child("กำลังโหลดรายชื่อแชท…"),
            );
        } else if row_count == 0 {
            list_area = list_area.child(
                div()
                    .px(px(20.0))
                    .pt(px(40.0))
                    .text_center()
                    .text_size(px(12.5))
                    .text_color(theme.secondary)
                    .child(empty_text),
            );
        } else {
            let list_el = uniform_list(
                "chat-list-uniform",
                row_count,
                cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                    let mut items = Vec::with_capacity(range.len());
                    for ix in range {
                        let Some(row) = this.cached_rows.get(ix) else {
                            continue;
                        };
                        let el = match row {
                            ListRow::Folder {
                                folder,
                                chats,
                                open,
                            } => this.render_folder_row(ix, folder, chats, *open, theme, cx),
                            ListRow::Chat { chat, folder } => {
                                this.render_chat_row(ix, chat, folder.is_some(), theme, cx)
                            }
                        };
                        items.push(el);
                    }
                    items
                }),
            )
            .track_scroll(&self.scroll_handle)
            .size_full();
            list_area = list_area.child(list_el);
        }

        let mut root = div()
            .id("chat-list-view")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme.list)
            .on_key_down(cx.listener(Self::handle_key_down))
            .child(self.render_tabs(theme, cx));

        if let Some(toolbar) = self.render_folder_toolbar(theme, cx) {
            root = root.child(toolbar);
        }

        root = root.child(self.render_search_bar(theme, window, cx));

        if !self.query.trim().is_empty() && row_count > 0 {
            root = root.child(
                div()
                    .px(px(14.0))
                    .pb(px(4.0))
                    .text_size(px(11.5))
                    .text_color(theme.secondary)
                    .child(format!("แชท {row_count}")),
            );
        }

        if let Some(req) = self.render_request_entry(theme, cx) {
            root = root.child(req);
        }

        root = root.child(list_area);

        if let Some(dialog) = self.render_folder_dialog(theme, window, cx) {
            root = root.child(dialog);
        }

        if let Some(menu) = &self.context_menu {
            let weak = cx.entity().downgrade();
            let on_dismiss: MenuAction = Rc::new(move |_, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.close_context_menu(cx);
                });
            });
            root = root.child(render_context_menu(
                "chat-ctx-menu",
                menu,
                theme,
                window.viewport_size(),
                on_dismiss,
            ));
        }

        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_chat_list() -> ChatList {
        let mut pins = HashMap::new();
        pins.insert("main".into(), vec!["c_work".into()]);
        pins.insert("w_work".into(), vec!["c_work".into(), "u_alice".into()]);
        ChatList {
            chats: vec![
                Chat {
                    id: "u_bob".into(),
                    name: "Bob".into(),
                    kind: "dm".into(),
                    preview: "เขา: สวัสดีครับ".into(),
                    last_activity: 300.0,
                    unread: 0,
                    ..Default::default()
                },
                Chat {
                    id: "c_work".into(),
                    name: "ทีมงาน".into(),
                    kind: "group".into(),
                    preview: "คุณ: ประชุมบ่ายสอง".into(),
                    last_activity: 100.0,
                    unread: 2,
                    member_count: Some(5),
                    ..Default::default()
                },
                Chat {
                    id: "u_alice".into(),
                    name: "Alice".into(),
                    kind: "dm".into(),
                    preview: "They: OK".into(),
                    last_activity: 500.0,
                    unread: 5,
                    muted: true,
                    ..Default::default()
                },
                Chat {
                    id: "b_news".into(),
                    name: "LAAB Official".into(),
                    kind: "bot".into(),
                    preview: "ประกาศ".into(),
                    last_activity: 200.0,
                    unread: 0,
                    marked_unread: true,
                    ..Default::default()
                },
                Chat {
                    id: "u_req".into(),
                    name: "Stranger".into(),
                    kind: "dm".into(),
                    preview: "hi".into(),
                    last_activity: 900.0,
                    unread: 1,
                    request: true,
                    ..Default::default()
                },
            ],
            workspaces: vec![
                Workspace {
                    id: "main".into(),
                    name: "Main".into(),
                    position: 0,
                },
                Workspace {
                    id: "w_work".into(),
                    name: "Work".into(),
                    position: 1,
                },
            ],
            pins,
        }
    }

    #[test]
    fn list_preview_strips_prefixes_and_sticons() {
        assert_eq!(list_preview("เขา: สวัสดี"), "สวัสดี");
        assert_eq!(list_preview("คุณ: ครับ"), "ครับ");
        assert_eq!(list_preview("They: hello"), "hello");
        assert_eq!(list_preview("You: ok"), "ok");
        assert_eq!(
            list_preview("เขา: ดีจ้า \u{200c}sticon:5ac1bfd5040ab15980c9b435:001:1\u{200c}!"),
            "ดีจ้า [emoji]!"
        );
    }

    #[test]
    fn filter_chats_respects_pins_tabs_requests_and_query() {
        let list = sample_chat_list();

        // All excludes requests, puts pinned chat first.
        let all = filter_chats(&list, &ChatFilter::All, ChatSort::Recent, "");
        let ids: Vec<&str> = all.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["c_work", "u_alice", "u_bob", "b_news"]);

        // Folder filter matches only Work folder chats.
        let work = filter_chats(
            &list,
            &ChatFilter::Folder("w_work".into()),
            ChatSort::Recent,
            "",
        );
        let work_ids: Vec<&str> = work.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(work_ids, vec!["c_work", "u_alice"]);

        // Requests tab shows only requests.
        let reqs = filter_chats(&list, &ChatFilter::Requests, ChatSort::Recent, "");
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].id, "u_req");

        // Sort unread puts unread/marked chats first while keeping pinned first.
        let by_unread = filter_chats(&list, &ChatFilter::All, ChatSort::Unread, "");
        let unread_ids: Vec<&str> = by_unread.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(unread_ids, vec!["c_work", "u_alice", "b_news", "u_bob"]);

        // Search filters case-insensitively across name & preview.
        let q = filter_chats(&list, &ChatFilter::All, ChatSort::Recent, "บ่ายสอง");
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].id, "c_work");
    }

    #[test]
    fn filter_chats_includes_square_in_all_and_openchat_tab() {
        let mut list = sample_chat_list();
        let mut sq = list.chats[0].clone();
        sq.id = "m_open".into();
        sq.name = "OpenChat Room".into();
        sq.kind = "square".into();
        sq.member_count = Some(42);
        list.chats.push(sq);

        let all = filter_chats(&list, &ChatFilter::All, ChatSort::Recent, "");
        assert!(all.iter().any(|c| c.id == "m_open"));

        let open = filter_chats(&list, &ChatFilter::Square, ChatSort::Recent, "");
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].id, "m_open");

        let groups = filter_chats(&list, &ChatFilter::Groups, ChatSort::Recent, "");
        assert!(!groups.iter().any(|c| c.id == "m_open"));
    }

    #[test]
    fn group_rows_expands_and_collapses_folders() {
        let list = sample_chat_list();
        let chats = filter_chats(&list, &ChatFilter::All, ChatSort::Recent, "");

        let collapsed = group_rows(&list, &chats, &HashSet::new());
        assert!(matches!(
            &collapsed[0],
            ListRow::Folder { folder, chats, open: false }
                if folder.id == "w_work" && chats.len() == 2
        ));
        assert_eq!(collapsed.len(), 3); // folder + u_bob + b_news

        let open: HashSet<String> = ["w_work".into()].into_iter().collect();
        let expanded = group_rows(&list, &chats, &open);
        assert!(matches!(
            &expanded[0],
            ListRow::Folder { folder, open: true, .. } if folder.id == "w_work"
        ));
        assert!(matches!(
            &expanded[1],
            ListRow::Chat { chat, folder: Some(f) } if chat.id == "c_work" && f == "w_work"
        ));
        assert_eq!(expanded.len(), 5); // folder + 2 inside + u_bob + b_news
    }

    #[test]
    fn request_box_counts_and_flags_unread() {
        let list = sample_chat_list();
        assert_eq!(request_box(&list), (1, true));
    }

    #[test]
    fn folder_name_uses_custom_or_fallback() {
        let list = sample_chat_list();
        assert_eq!(folder_name(&list.workspaces[1], &list), "Work");
        let unnamed = Workspace {
            id: "w_work".into(),
            name: "".into(),
            position: 2,
        };
        assert_eq!(folder_name(&unnamed, &list), "ทีมงาน, Alice");
    }

    #[test]
    fn split_highlight_matches_case_insensitively() {
        assert_eq!(
            split_highlight("Kanya Design", "design"),
            Some(("Kanya ", "Design", ""))
        );
        assert_eq!(split_highlight("ทีมงาน", "ไม่มี"), None);
        assert_eq!(split_highlight("Alice", ""), None);
    }

    #[test]
    fn avatar_helpers_are_deterministic() {
        assert_eq!(avatar_color("c_work"), avatar_color("c_work"));
        assert_eq!(avatar_initial("  alice"), "A");
        assert_eq!(avatar_initial("ทีม"), "ท");
        assert_eq!(avatar_initial(""), "?");
    }

    #[test]
    fn list_preview_collapses_newlines_and_replaces_sticons() {
        assert_eq!(list_preview("เขา: บรรทัด 1\nบรรทัด 2\r\nบรรทัด 3"), "บรรทัด 1 บรรทัด 2 บรรทัด 3");
        assert_eq!(list_preview("คุณ: hi \u{200c}sticon:1:2:3\u{200c}\nbye"), "hi [emoji] bye");
    }
}
