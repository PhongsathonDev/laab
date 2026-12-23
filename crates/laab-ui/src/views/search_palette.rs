//! Global search palette (`Ctrl+K`) backed by SQLite FTS5 in `laab-core`.
//!
//! Mirrors `desktop/src/components/SearchPalette.tsx` with async debounced
//! queries (80ms), grouped result sections (แชท / ข้อความ / ไฟล์), filter
//! chips, and `Up` / `Down` / `Enter` / `Esc` keyboard navigation.

use std::collections::HashMap;
use std::time::Duration;

use gpui::{
    AnyElement, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, ScrollHandle,
    StatefulInteractiveElement, Styled, Window, anchored, deferred, div, hsla, point,
    prelude::FluentBuilder, px, rgb,
};
use laab_core::model::{Chat, SearchHit, SearchKind};
use laab_core::service::LaabService;

use crate::components::avatar::{AvatarProps, render_avatar};
use crate::components::icons::{IconName, icon};
use crate::components::text_input::{TextInput, TextInputEvent};
use crate::runtime::TokioBridge;
use crate::theme::Theme;

/// Async debounce delay before dispatching an FTS5 search query.
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(80);

/// Events emitted by [`SearchPaletteView`] up to [`crate::app::LaabApp`].
#[derive(Debug, Clone)]
pub enum SearchPaletteEvent {
    Close,
    OpenChat {
        chat_id: String,
        message_id: Option<String>,
    },
}

/// Filterable result categories in the search palette.
const KINDS: [(SearchKind, &str); 3] = [
    (SearchKind::Chat, "แชท"),
    (SearchKind::Message, "ข้อความ"),
    (SearchKind::File, "ไฟล์"),
];

/// A display row in the palette: either a group header or a selectable hit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupedSearchRow {
    Header { kind: SearchKind, count: usize },
    Item { hit_index: usize, scroll_index: usize },
}

/// Returns the Thai display label for a [`SearchKind`].
pub fn kind_label(kind: SearchKind) -> &'static str {
    match kind {
        SearchKind::Chat => "แชท",
        SearchKind::Message => "ข้อความ",
        SearchKind::File => "ไฟล์",
    }
}

/// Groups hits into `[Chats, Messages, Files]` order and returns both the
/// ordered hit list (so `Up`/`Down` follows visual order) and the display rows
/// with optional section headers.
pub fn order_and_group_hits(
    hits: Vec<SearchHit>,
    show_headers: bool,
) -> (Vec<SearchHit>, Vec<GroupedSearchRow>) {
    let mut chats = Vec::new();
    let mut messages = Vec::new();
    let mut files = Vec::new();

    for hit in hits {
        match hit.kind {
            SearchKind::Chat => chats.push(hit),
            SearchKind::Message => messages.push(hit),
            SearchKind::File => files.push(hit),
        }
    }

    let buckets = [
        (SearchKind::Chat, chats),
        (SearchKind::Message, messages),
        (SearchKind::File, files),
    ];

    let non_empty_groups = buckets.iter().filter(|(_, v)| !v.is_empty()).count();
    let emit_headers = show_headers && non_empty_groups > 0;

    let mut ordered = Vec::new();
    let mut rows = Vec::new();

    for (kind, group) in buckets {
        if group.is_empty() {
            continue;
        }
        if emit_headers {
            rows.push(GroupedSearchRow::Header {
                kind,
                count: group.len(),
            });
        }
        for hit in group {
            let hit_index = ordered.len();
            let scroll_index = rows.len();
            ordered.push(hit);
            rows.push(GroupedSearchRow::Item {
                hit_index,
                scroll_index,
            });
        }
    }

    (ordered, rows)
}

/// Moves the selected index up or down clamped to `[0, len - 1]`.
pub fn move_selection(current: usize, len: usize, delta: isize) -> usize {
    if len == 0 {
        return 0;
    }
    let next = current as isize + delta;
    next.clamp(0, (len - 1) as isize) as usize
}

/// Stateful global search modal triggered by `Ctrl+K` or the rail button.
pub struct SearchPaletteView {
    service: LaabService,
    bridge: TokioBridge,
    open: bool,
    query: String,
    kinds: Vec<SearchKind>,
    hits: Vec<SearchHit>,
    rows: Vec<GroupedSearchRow>,
    selected_index: usize,
    loading: bool,
    error: Option<String>,
    request_seq: u64,
    chat_map: HashMap<String, Chat>,
    input: Entity<TextInput>,
    focus_handle: FocusHandle,
    scroll_handle: ScrollHandle,
}

impl EventEmitter<SearchPaletteEvent> for SearchPaletteView {}

impl SearchPaletteView {
    pub fn new(service: LaabService, bridge: TokioBridge, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextInput::new(cx)
                .with_placeholder("ค้นหาแชท ข้อความ หรือชื่อไฟล์")
                .with_font_size(15.5)
                .with_line_height(21.0)
                .with_padding(10.0, 8.0)
        });

        cx.subscribe(&input, |this, _, event: &TextInputEvent, cx| {
            if let TextInputEvent::Changed(text) = event {
                let next = text.to_string();
                if this.query != next {
                    this.query = next;
                    this.schedule_search(false, cx);
                }
            }
        })
        .detach();

        Self {
            service,
            bridge,
            open: false,
            query: String::new(),
            kinds: vec![SearchKind::Chat, SearchKind::Message, SearchKind::File],
            hits: Vec::new(),
            rows: Vec::new(),
            selected_index: 0,
            loading: false,
            error: None,
            request_seq: 0,
            chat_map: HashMap::new(),
            input,
            focus_handle: cx.focus_handle(),
            scroll_handle: ScrollHandle::new(),
        }
    }

    /// Opens the search palette, refreshes the chat metadata lookup, and focuses the input.
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = true;
        self.selected_index = 0;
        self.error = None;
        self.chat_map = self
            .service
            .list_chats()
            .map(|list| list.chats.into_iter().map(|c| (c.id.clone(), c)).collect())
            .unwrap_or_default();
        self.input.update(cx, |inp, cx| {
            inp.clear(window, cx);
        });
        self.query.clear();
        let handle = self.input.focus_handle(cx);
        window.focus(&handle, cx);
        self.schedule_search(true, cx);
        cx.notify();
    }

    /// Closes the search palette.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.open = false;
        self.request_seq = self.request_seq.wrapping_add(1);
        self.loading = false;
        cx.emit(SearchPaletteEvent::Close);
        cx.notify();
    }

    /// Closes the palette and clears cached chats, query, and hits (used on sign-out).
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.request_seq = self.request_seq.wrapping_add(1);
        self.loading = false;
        self.query.clear();
        self.hits.clear();
        self.rows.clear();
        self.chat_map.clear();
        self.selected_index = 0;
        self.error = None;
        self.input.update(cx, |inp, cx| {
            inp.clear_silent(cx);
        });
        cx.notify();
    }

    /// Toggles the palette open or closed.
    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.close(cx);
        } else {
            self.open(window, cx);
        }
    }

    fn toggle_kind(&mut self, kind: SearchKind, cx: &mut Context<Self>) {
        if let Some(pos) = self.kinds.iter().position(|k| *k == kind) {
            self.kinds.remove(pos);
        } else {
            self.kinds.push(kind);
        }
        self.schedule_search(true, cx);
        cx.notify();
    }

    fn schedule_search(&mut self, immediate: bool, cx: &mut Context<Self>) {
        self.request_seq = self.request_seq.wrapping_add(1);
        let seq = self.request_seq;
        let query = self.query.clone();
        let kinds = self.kinds.clone();
        let service = self.service.clone();
        let bridge = self.bridge.clone();

        if kinds.is_empty() {
            self.hits.clear();
            self.rows.clear();
            self.selected_index = 0;
            self.loading = false;
            self.error = None;
            cx.notify();
            return;
        }

        self.loading = true;
        self.error = None;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = bridge
                .spawn(async move {
                    if !immediate {
                        tokio::time::sleep(SEARCH_DEBOUNCE).await;
                    }
                    service.search(&query, &kinds)
                })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);

            let _ = this.update(cx, |view, cx| {
                if !view.open || view.request_seq != seq {
                    return;
                }
                view.loading = false;
                match result {
                    Ok(raw_hits) => {
                        let show_headers = !view.query.trim().is_empty();
                        let (ordered, rows) = order_and_group_hits(raw_hits, show_headers);
                        view.hits = ordered;
                        view.rows = rows;
                        view.selected_index = 0;
                        view.error = None;
                        view.scroll_handle.scroll_to_item(0);
                    }
                    Err(err) => {
                        view.hits.clear();
                        view.rows.clear();
                        view.selected_index = 0;
                        view.error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn pick(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(hit) = self.hits.get(index).cloned() else {
            return;
        };
        self.open = false;
        self.request_seq = self.request_seq.wrapping_add(1);
        self.loading = false;
        cx.emit(SearchPaletteEvent::OpenChat {
            chat_id: hit.chat_id,
            message_id: hit.message_id,
        });
        cx.notify();
    }

    fn scroll_to_selected(&self) {
        if let Some(GroupedSearchRow::Item { scroll_index, .. }) =
            self.rows.iter().find(|row| {
                matches!(row, GroupedSearchRow::Item { hit_index, .. } if *hit_index == self.selected_index)
            })
        {
            self.scroll_handle.scroll_to_item(*scroll_index);
        }
    }

    fn handle_capture_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.input.read(cx).marked_range().is_some() {
            return;
        }
        let mods = &event.keystroke.modifiers;
        if mods.control || mods.alt || mods.platform || mods.shift {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => {
                window.prevent_default();
                cx.stop_propagation();
                self.close(cx);
            }
            "down" => {
                window.prevent_default();
                cx.stop_propagation();
                if !self.hits.is_empty() {
                    self.selected_index = move_selection(self.selected_index, self.hits.len(), 1);
                    self.scroll_to_selected();
                    cx.notify();
                }
            }
            "up" => {
                window.prevent_default();
                cx.stop_propagation();
                if !self.hits.is_empty() {
                    self.selected_index = move_selection(self.selected_index, self.hits.len(), -1);
                    self.scroll_to_selected();
                    cx.notify();
                }
            }
            "enter" => {
                window.prevent_default();
                cx.stop_propagation();
                self.pick(self.selected_index, cx);
            }
            _ => {}
        }
    }

    pub fn render_themed(
        &self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.open {
            return None;
        }

        let trimmed = self.query.trim();
        let count_text = if trimmed.is_empty() {
            "แชทล่าสุด".to_string()
        } else if self.loading {
            "กำลังค้นหา…".to_string()
        } else {
            format!("{} ผลลัพธ์", self.hits.len())
        };

        let mut chips = div()
            .px(px(18.0))
            .py(px(10.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0));

        for (kind, label) in KINDS {
            let on = self.kinds.contains(&kind);
            let id_str = format!("search-kind-{label}");
            chips = chips.child(
                div()
                    .id(id_str)
                    .h(px(26.0))
                    .px(px(12.0))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(if on { theme.line_green } else { theme.field })
                    .text_size(px(12.0))
                    .font_weight(if on {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if on { rgb(0xffffff).into() } else { theme.primary })
                    .hover(|s| s.opacity(0.9))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_kind(kind, cx);
                    }))
                    .child(label),
            );
        }

        chips = chips.child(
            div()
                .ml_auto()
                .text_size(px(12.0))
                .text_color(theme.secondary)
                .child(count_text),
        );

        let mut list_el = div()
            .id("search-palette-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll_handle)
            .flex()
            .flex_col()
            .pb(px(10.0));

        for row in &self.rows {
            match row {
                GroupedSearchRow::Header { kind, count } => {
                    list_el = list_el.child(
                        div()
                            .px(px(18.0))
                            .pt(px(10.0))
                            .pb(px(4.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.secondary)
                            .child(kind_label(*kind))
                            .child(format!("({count})")),
                    );
                }
                GroupedSearchRow::Item { hit_index, .. } => {
                    let Some(hit) = self.hits.get(*hit_index) else {
                        continue;
                    };
                    let ix = *hit_index;
                    let selected = ix == self.selected_index;
                    let chat = self.chat_map.get(&hit.chat_id);
                    let avatar_name = chat.map(|c| c.name.as_str()).unwrap_or(hit.title.as_str());

                    let leading: AnyElement = if hit.kind == SearchKind::File {
                        div()
                            .size(px(40.0))
                            .flex_shrink_0()
                            .rounded(px(8.0))
                            .bg(theme.field)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(IconName::Doc, 19.0, theme.secondary))
                            .into_any_element()
                    } else {
                        render_avatar(AvatarProps::new(&hit.chat_id, avatar_name, 40.0), theme, cx)
                            .into_any_element()
                    };

                    list_el = list_el.child(
                        div()
                            .id(("search-hit-row", ix))
                            .mx(px(10.0))
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(8.0))
                            .cursor_pointer()
                            .bg(if selected {
                                theme.row_selected
                            } else {
                                hsla(0.0, 0.0, 0.0, 0.0)
                            })
                            .hover(|s| s.bg(theme.row_hover))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(12.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.pick(ix, cx);
                            }))
                            .child(leading)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .overflow_hidden()
                                            .truncate()
                                            .text_size(px(14.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.primary)
                                            .child(hit.title.split_whitespace().collect::<Vec<_>>().join(" ")),
                                    )
                                    .when(!hit.detail.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .overflow_hidden()
                                                .truncate()
                                                .text_size(px(12.0))
                                                .text_color(theme.secondary)
                                                .child(hit.detail.split_whitespace().collect::<Vec<_>>().join(" ")),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.0))
                                    .text_color(theme.secondary)
                                    .child(kind_label(hit.kind)),
                            ),
                    );
                }
            }
        }

        if self.hits.is_empty() {
            let empty_msg = if let Some(err) = &self.error {
                format!("ค้นหาไม่สำเร็จ: {err}")
            } else if self.loading {
                "กำลังค้นหา…".to_string()
            } else if self.kinds.is_empty() {
                "เลือกอย่างน้อยหนึ่งหมวดหมู่เพื่อค้นหา".to_string()
            } else if !trimmed.is_empty() {
                "ไม่พบผลลัพธ์".to_string()
            } else {
                "ยังไม่มีแชทล่าสุด".to_string()
            };
            list_el = list_el.child(
                div()
                    .w_full()
                    .pt(px(56.0))
                    .flex()
                    .justify_center()
                    .text_size(px(13.0))
                    .text_color(if self.error.is_some() {
                        theme.badge_red
                    } else {
                        theme.secondary
                    })
                    .child(empty_msg),
            );
        }

        let card = div()
            .id("search-palette-card")
            .track_focus(&self.focus_handle)
            .w(px(640.0))
            .max_w(px(640.0))
            .h(px(520.0))
            .rounded(px(14.0))
            .bg(theme.popover)
            .border_1()
            .border_color(theme.separator)
            .shadow_lg()
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                this.handle_capture_key_down(ev, window, cx);
            }))
            .child(
                div()
                    .px(px(18.0))
                    .py(px(12.0))
                    .border_b_1()
                    .border_color(theme.separator)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .child(icon(IconName::Search, 16.0, theme.secondary))
                    .child(
                        div().flex_1().min_w_0().child(
                            self.input.update(cx, |inp, cx| {
                                inp.render_themed(theme, window, cx).into_any_element()
                            }),
                        ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(7.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .bg(theme.field)
                            .text_size(px(11.0))
                            .text_color(theme.secondary)
                            .child("Esc"),
                    ),
            )
            .child(chips)
            .child(list_el);

        let viewport = window.viewport_size();
        Some(
            deferred(
                anchored()
                    .position(point(px(0.0), px(0.0)))
                    .child(
                        div()
                            .id("search-palette-backdrop")
                            .w(viewport.width)
                            .h(viewport.height)
                            .bg(hsla(0.0, 0.0, 0.0, 0.45))
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                                this.close(cx);
                            }))
                            .child(card),
                    ),
            )
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(kind: SearchKind, chat_id: &str, msg_id: Option<&str>, title: &str) -> SearchHit {
        SearchHit {
            kind,
            chat_id: chat_id.into(),
            message_id: msg_id.map(str::to_string),
            title: title.into(),
            detail: String::new(),
        }
    }

    #[test]
    fn groups_hits_by_kind_and_tracks_scroll_indices() {
        let input = vec![
            hit(SearchKind::Message, "c1", Some("m1"), "Team"),
            hit(SearchKind::File, "c2", Some("m2"), "spec.pdf"),
            hit(SearchKind::Chat, "c3", None, "Nara"),
            hit(SearchKind::Message, "c1", Some("m3"), "Team"),
        ];
        let (ordered, rows) = order_and_group_hits(input, true);
        assert_eq!(ordered.len(), 4);
        assert_eq!(ordered[0].kind, SearchKind::Chat);
        assert_eq!(ordered[1].kind, SearchKind::Message);
        assert_eq!(ordered[2].kind, SearchKind::Message);
        assert_eq!(ordered[3].kind, SearchKind::File);

        assert_eq!(
            rows,
            vec![
                GroupedSearchRow::Header {
                    kind: SearchKind::Chat,
                    count: 1
                },
                GroupedSearchRow::Item {
                    hit_index: 0,
                    scroll_index: 1
                },
                GroupedSearchRow::Header {
                    kind: SearchKind::Message,
                    count: 2
                },
                GroupedSearchRow::Item {
                    hit_index: 1,
                    scroll_index: 3
                },
                GroupedSearchRow::Item {
                    hit_index: 2,
                    scroll_index: 4
                },
                GroupedSearchRow::Header {
                    kind: SearchKind::File,
                    count: 1
                },
                GroupedSearchRow::Item {
                    hit_index: 3,
                    scroll_index: 6
                },
            ]
        );
    }

    #[test]
    fn omits_headers_when_disabled() {
        let input = vec![hit(SearchKind::Chat, "c1", None, "A")];
        let (ordered, rows) = order_and_group_hits(input, false);
        assert_eq!(ordered.len(), 1);
        assert_eq!(
            rows,
            vec![GroupedSearchRow::Item {
                hit_index: 0,
                scroll_index: 0
            }]
        );
    }

    #[test]
    fn move_selection_clamps_to_bounds() {
        assert_eq!(move_selection(0, 0, 1), 0);
        assert_eq!(move_selection(0, 3, -1), 0);
        assert_eq!(move_selection(0, 3, 1), 1);
        assert_eq!(move_selection(2, 3, 1), 2);
    }
}
