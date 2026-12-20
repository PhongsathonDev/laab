//! In-chat search bar (`Ctrl+F`) and pure matching/highlighting helpers.
//!
//! Mirrors `desktop/src/lib/inChatSearch.ts` for searching loaded messages in
//! the active timeline.

use std::ops::Range;

use gpui::{
    AnyElement, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, StatefulInteractiveElement,
    Styled, Window, div, prelude::FluentBuilder, px,
};
use laab_core::model::Message;

use crate::components::text_input::{TextInput, TextInputEvent};
use crate::theme::Theme;

/// Content types skipped by in-chat text search, matching `inChatSearch.ts`.
const SKIP_TYPES: [&str; 5] = ["IMAGE", "VIDEO", "STICKER", "FILE", "AUDIO"];

/// Events emitted by [`InChatSearchBar`] up to [`crate::views::chat_view::ChatView`].
#[derive(Debug, Clone)]
pub enum InChatSearchEvent {
    /// Emitted when the query or hit list changes.
    Changed {
        query: String,
        active_msg_id: Option<String>,
        focus: bool,
    },
    /// Emitted when stepping to a matching message.
    FocusMessage(String),
    /// Emitted when closing the search bar (`Esc` or `×`).
    Close,
}

/// Returns `true` when `m` participates in in-chat text search.
pub fn is_searchable_message(m: &Message) -> bool {
    m.unsent == 0 && !SKIP_TYPES.contains(&m.content_type.as_str())
}

/// Case-insensitive match helper mapping every lowered byte position back to
/// its enclosing original char byte range so highlighting can never split UTF-8
/// boundaries even when `char::to_lowercase()` expands a character's length.
pub fn highlight_ranges(text: &str, query: &str) -> Vec<Range<usize>> {
    let q = query.trim().to_lowercase();
    if q.is_empty() || text.is_empty() {
        return Vec::new();
    }

    let mut folded = String::with_capacity(text.len());
    // For each byte in `folded`, store the original `(start, end)` char span.
    let mut byte_map: Vec<(usize, usize)> = Vec::with_capacity(text.len());
    for (orig_start, ch) in text.char_indices() {
        let orig_end = orig_start + ch.len_utf8();
        for lower_ch in ch.to_lowercase() {
            let mut buf = [0u8; 4];
            let s = lower_ch.encode_utf8(&mut buf);
            folded.push_str(s);
            for _ in 0..s.len() {
                byte_map.push((orig_start, orig_end));
            }
        }
    }

    let mut out = Vec::new();
    let mut from = 0usize;
    while from <= folded.len() {
        let Some(rel) = folded[from..].find(&q) else {
            break;
        };
        let match_start = from + rel;
        let match_end = match_start + q.len();
        if let (Some(&(orig_s, _)), Some(&(_, orig_e))) =
            (byte_map.get(match_start), byte_map.get(match_end.saturating_sub(1)))
            && orig_s < orig_e
        {
            out.push(orig_s..orig_e);
        }
        from = match_end;
    }
    out
}

/// Finds IDs of messages matching `query`, ordered **newest first** (matching
/// `findHits` in `desktop/src/lib/inChatSearch.ts`).
pub fn find_hits(messages: &[Message], query: &str) -> Vec<String> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for m in messages.iter().rev() {
        if !is_searchable_message(m) {
            continue;
        }
        if m.text.to_lowercase().contains(&q) {
            hits.push(m.id.clone());
        }
    }
    hits
}

/// Steps through search hit indices with wrap-around.
pub fn step_hit_index(current: usize, total: usize, delta: isize) -> usize {
    if total == 0 {
        return 0;
    }
    let total_i = total as isize;
    let cur = (current % total) as isize;
    (((cur + delta) % total_i) + total_i) as usize % total
}

/// Formats the result counter displayed inside the search bar (`"1 / 12"`).
pub fn counter_label(current_index: usize, total: usize, query: &str) -> String {
    if query.trim().is_empty() {
        return String::new();
    }
    if total == 0 {
        return "ไม่พบ".into();
    }
    format!("{} / {total}", current_index.min(total - 1) + 1)
}

/// Stateful in-chat search bar rendered below the chat header (`Ctrl+F`).
pub struct InChatSearchBar {
    input: Entity<TextInput>,
    focus_handle: FocusHandle,
    open: bool,
    query: String,
    hits: Vec<String>,
    index: usize,
    snapshot: Vec<Message>,
    needs_clear: bool,
    needs_focus: bool,
}

impl EventEmitter<InChatSearchEvent> for InChatSearchBar {}

impl InChatSearchBar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextInput::new(cx)
                .with_placeholder("ค้นหาในแชทนี้")
                .with_font_size(13.0)
                .with_line_height(18.0)
                .with_padding(8.0, 5.0)
        });

        cx.subscribe(&input, |this, _, event: &TextInputEvent, cx| {
            if let TextInputEvent::Changed(text) = event {
                let next = text.to_string();
                if this.query != next {
                    this.query = next;
                    this.recompute_hits(true, cx);
                }
            }
        })
        .detach();

        Self {
            input,
            focus_handle: cx.focus_handle(),
            open: false,
            query: String::new(),
            hits: Vec::new(),
            index: 0,
            snapshot: Vec::new(),
            needs_clear: false,
            needs_focus: false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn active_query(&self) -> Option<&str> {
        if self.open && !self.query.trim().is_empty() {
            Some(self.query.trim())
        } else {
            None
        }
    }

    /// Opens the search bar against `messages` and focuses its input.
    pub fn open(&mut self, messages: &[Message], window: &mut Window, cx: &mut Context<Self>) {
        self.snapshot = messages.to_vec();
        if self.needs_clear {
            self.needs_clear = false;
            self.query.clear();
            self.input.update(cx, |inp, cx| inp.clear(window, cx));
        }
        let was_open = self.open;
        self.open = true;
        self.needs_focus = true;
        if was_open {
            let handle = self.input.focus_handle(cx);
            window.focus(&handle, cx);
            cx.notify();
            return;
        }
        self.recompute_hits(true, cx);
        let handle = self.input.focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// Closes the search bar and clears highlights.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        self.open = false;
        self.hits.clear();
        self.index = 0;
        cx.emit(InChatSearchEvent::Close);
        cx.notify();
    }

    /// Refreshes hits after messages reload while keeping the current match when possible.
    pub fn update_messages(&mut self, messages: &[Message], cx: &mut Context<Self>) {
        self.snapshot = messages.to_vec();
        if self.open && !self.query.trim().is_empty() {
            self.recompute_hits(false, cx);
        }
    }

    /// Resets state when switching to a different chat.
    pub fn reset_for_chat(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        self.query.clear();
        self.hits.clear();
        self.index = 0;
        self.snapshot.clear();
        self.needs_clear = true;
        cx.notify();
    }

    /// Moves selection forward (`delta = 1`, older) or backward (`delta = -1`, newer).
    pub fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.hits.is_empty() {
            return;
        }
        self.index = step_hit_index(self.index, self.hits.len(), delta);
        if let Some(msg_id) = self.hits.get(self.index).cloned() {
            cx.emit(InChatSearchEvent::FocusMessage(msg_id));
        }
        cx.notify();
    }

    fn recompute_hits(&mut self, focus_first: bool, cx: &mut Context<Self>) {
        let prev_active = self.hits.get(self.index).cloned();
        self.hits = find_hits(&self.snapshot, &self.query);
        if focus_first || self.hits.is_empty() {
            self.index = 0;
        } else if let Some(prev) = prev_active
            && let Some(pos) = self.hits.iter().position(|id| id == &prev)
        {
            self.index = pos;
        } else if self.index >= self.hits.len() {
            self.index = 0;
        }
        let active_msg_id = self.hits.get(self.index).cloned();
        cx.emit(InChatSearchEvent::Changed {
            query: self.query.trim().to_string(),
            active_msg_id,
            focus: focus_first,
        });
        cx.notify();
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
        if mods.control || mods.alt || mods.platform {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => {
                window.prevent_default();
                cx.stop_propagation();
                self.close(cx);
            }
            "enter" => {
                window.prevent_default();
                cx.stop_propagation();
                if mods.shift {
                    self.step(-1, cx);
                } else {
                    self.step(1, cx);
                }
            }
            _ => {}
        }
    }

    pub fn render_themed(
        &mut self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.open {
            return None;
        }
        if self.needs_focus {
            self.needs_focus = false;
            let handle = self.input.focus_handle(cx);
            window.focus(&handle, cx);
        }
        let total = self.hits.len();
        let has_hits = total > 0;
        let label = counter_label(self.index, total, &self.query);

        let bar = div()
            .id("in-chat-search-bar")
            .track_focus(&self.focus_handle)
            .px(px(14.0))
            .py(px(7.0))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .border_b_1()
            .border_color(theme.separator)
            .bg(theme.list)
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                this.handle_capture_key_down(ev, window, cx);
            }))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(13.0))
                    .text_color(theme.secondary)
                    .child("🔍"),
            )
            .child(
                div().flex_1().min_w_0().child(
                    self.input.update(cx, |inp, cx| {
                        inp.render_themed(theme, window, cx).into_any_element()
                    }),
                ),
            )
            .when(!label.is_empty(), |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .min_w(px(44.0))
                        .text_size(px(12.0))
                        .text_color(if has_hits {
                            theme.secondary
                        } else {
                            theme.badge_red
                        })
                        .child(label),
                )
            })
            .child(
                div()
                    .id("in-chat-search-prev")
                    .w(px(26.0))
                    .h(px(26.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.0))
                    .text_color(theme.secondary)
                    .when(!has_hits, |el| el.opacity(0.35))
                    .when(has_hits, |el| {
                        el.cursor_pointer()
                            .hover(|s| s.bg(theme.subtle_accent()).text_color(theme.primary))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.step(-1, cx);
                            }))
                    })
                    .child("↑"),
            )
            .child(
                div()
                    .id("in-chat-search-next")
                    .w(px(26.0))
                    .h(px(26.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.0))
                    .text_color(theme.secondary)
                    .when(!has_hits, |el| el.opacity(0.35))
                    .when(has_hits, |el| {
                        el.cursor_pointer()
                            .hover(|s| s.bg(theme.subtle_accent()).text_color(theme.primary))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.step(1, cx);
                            }))
                    })
                    .child("↓"),
            )
            .child(
                div()
                    .id("in-chat-search-close")
                    .w(px(26.0))
                    .h(px(26.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.secondary)
                    .hover(|s| s.bg(theme.subtle_accent()).text_color(theme.primary))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close(cx);
                    }))
                    .child("×"),
            );

        Some(bar.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(id: &str, ct: &str, text: &str, unsent: i64) -> Message {
        Message {
            id: id.into(),
            content_type: ct.into(),
            text: text.into(),
            unsent,
            ..Default::default()
        }
    }

    #[test]
    fn find_hits_skips_media_and_unsent_and_orders_newest_first() {
        let messages = vec![
            msg("m1", "NONE", "สวัสดีทีมงาน", 0),
            msg("m2", "IMAGE", "สวัสดี", 0),
            msg("m3", "NONE", "HELLO team", 0),
            msg("m4", "NONE", "hello hidden", 1),
            msg("m5", "FILE", "hello.pdf", 0),
            msg("m6", "NONE", "Say Hello again!", 0),
        ];
        assert_eq!(find_hits(&messages, "hello"), vec!["m6", "m3"]);
        assert_eq!(find_hits(&messages, "สวัสดี"), vec!["m1"]);
        assert!(find_hits(&messages, "   ").is_empty());
    }

    #[test]
    fn highlight_ranges_handles_thai_and_case_folding_safely() {
        let text = "ทดสอบภาษาไทย Hello hello ก็แค่ทดสอบ";
        let r_en = highlight_ranges(text, "HELLO");
        assert_eq!(r_en.len(), 2);
        assert_eq!(&text[r_en[0].clone()], "Hello");
        assert_eq!(&text[r_en[1].clone()], "hello");

        let r_th = highlight_ranges(text, "ทดสอบ");
        assert_eq!(r_th.len(), 2);
        assert_eq!(&text[r_th[0].clone()], "ทดสอบ");
        assert_eq!(&text[r_th[1].clone()], "ทดสอบ");

        assert!(highlight_ranges(text, "").is_empty());
        assert!(highlight_ranges("", "test").is_empty());
    }

    #[test]
    fn highlight_ranges_handles_utf8_expanding_lowercase() {
        // 'İ' (U+0130, 2 bytes) lowercases to 'i' + combining dot (3 bytes).
        let text = "İstanbul hello İSTANBUL";
        let r = highlight_ranges(text, "i\u{0307}stanbul");
        assert_eq!(r.len(), 2);
        assert_eq!(&text[r[0].clone()], "İstanbul");
        assert_eq!(&text[r[1].clone()], "İSTANBUL");
    }

    #[test]
    fn step_hit_index_wraps_both_directions() {
        assert_eq!(step_hit_index(0, 0, 1), 0);
        assert_eq!(step_hit_index(0, 3, 1), 1);
        assert_eq!(step_hit_index(2, 3, 1), 0);
        assert_eq!(step_hit_index(0, 3, -1), 2);
        assert_eq!(step_hit_index(1, 3, -1), 0);
    }

    #[test]
    fn counter_label_formats_states() {
        assert_eq!(counter_label(0, 0, ""), "");
        assert_eq!(counter_label(0, 0, "abc"), "ไม่พบ");
        assert_eq!(counter_label(0, 12, "abc"), "1 / 12");
        assert_eq!(counter_label(11, 12, "abc"), "12 / 12");
    }
}
