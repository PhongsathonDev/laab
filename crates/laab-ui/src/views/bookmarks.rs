//! Personal local bookmarks: both the global `BookmarksView` (Rail page)
//! and the collapsible in-chat `render_bookmarks_bar` strip above the timeline.
//!
//! Mirrors `desktop/src/components/Bookmarks.tsx`.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use laab_core::model::Message;
use laab_core::service::LaabService;
use laab_core::store::Bookmark;

use crate::components::icons::{IconName, icon};
use crate::theme::Theme;
use crate::util::time::list_label;

/// Builds a readable bookmark snapshot text for any message type.
pub fn bookmark_snippet(m: &Message) -> String {
    let trimmed = m.text.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    match m.content_type.as_str() {
        "IMAGE" => "[รูปภาพ]".into(),
        "VIDEO" => "[วิดีโอ]".into(),
        "STICKER" => "[สติกเกอร์]".into(),
        "AUDIO" => "[ข้อความเสียง]".into(),
        "FILE" => format!(
            "[ไฟล์] {}",
            m.file_name.as_deref().unwrap_or("ไฟล์แนบ")
        ),
        "CONTACT" => format!(
            "[ผู้ติดต่อ] {}",
            m.metadata.get("displayName").map(String::as_str).unwrap_or("")
        ),
        "LOCATION" => format!(
            "[ตำแหน่งที่ตั้ง] {}",
            m.metadata.get("TITLE").map(String::as_str).unwrap_or("")
        ),
        "FLEX" => m
            .metadata
            .get("ALT_TEXT")
            .cloned()
            .unwrap_or_else(|| "[ข้อความ Flex]".into()),
        _ => "[ข้อความ]".into(),
    }
}

/// Callback invoked when the user clicks a bookmark to jump to its message.
pub type BookmarkJumpCallback = Rc<dyn Fn(Bookmark, &mut Window, &mut App)>;

/// Callbacks wired into [`render_bookmarks_bar`].
pub struct BookmarksBarCallbacks {
    pub on_toggle_open: Rc<dyn Fn(bool, &mut Window, &mut App)>,
    pub on_jump: BookmarkJumpCallback,
    pub on_remove: BookmarkJumpCallback,
    pub on_show_all: Rc<dyn Fn(&mut Window, &mut App)>,
}

/// Renders the private per-chat collapsible bookmarks bar above the timeline.
pub fn render_bookmarks_bar(
    bookmarks: &[Bookmark],
    open: bool,
    theme: Theme,
    callbacks: BookmarksBarCallbacks,
) -> Option<AnyElement> {
    let top = bookmarks.first()?;

    let container = div()
        .id("bookmarks-bar")
        .flex_shrink_0()
        .w_full()
        .overflow_hidden()
        .bg(theme.field)
        .text_color(theme.primary)
        .border_b_1()
        .border_color(theme.separator);

    if !open {
        let on_open = callbacks.on_toggle_open.clone();
        let preview_text = top.text.split_whitespace().collect::<Vec<_>>().join(" ");
        return Some(
            container
                .child(
                    div()
                        .id("bookmarks-bar-collapsed")
                        .h(px(42.0))
                        .w_full()
                        .overflow_hidden()
                        .px(px(18.0))
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .hover(|s| s.bg(theme.row_hover))
                        .on_click(move |_, window, cx| {
                            on_open(true, window, cx);
                        })
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(5.0))
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.bookmark)
                                .child(icon(IconName::BookmarkFilled, 12.0, theme.bookmark))
                                .child("บุ๊กมาร์ก"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .truncate()
                                .text_size(px(13.0))
                                .child(preview_text),
                        )
                        .when(bookmarks.len() > 1, |el| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.5))
                                    .text_color(theme.secondary)
                                    .child(bookmarks.len().to_string()),
                            )
                        })
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .child(icon(IconName::ChevronDown, 12.0, theme.secondary)),
                        ),
                )
                .into_any_element(),
        );
    }

    let mut list_el = div()
        .id("bookmarks-bar-list")
        .max_h(px(220.0))
        .overflow_y_scroll()
        .flex()
        .flex_col();

    for (ix, b) in bookmarks.iter().enumerate() {
        let b_jump = b.clone();
        let b_rm = b.clone();
        let on_jump = callbacks.on_jump.clone();
        let on_rm = callbacks.on_remove.clone();

        list_el = list_el.child(
            div()
                .id(("bookmark-bar-row", ix))
                .w_full()
                .px(px(18.0))
                .py(px(10.0))
                .cursor_pointer()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(10.0))
                .hover(|s| s.bg(theme.row_hover))
                .on_click(move |_, window, cx| {
                    on_jump(b_jump.clone(), window, cx);
                })
                .child(
                    div()
                        .flex_shrink_0()
                        .pt(px(2.0))
                        .child(icon(IconName::BookmarkFilled, 13.0, theme.bookmark)),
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
                                .text_size(px(13.0))
                                .line_height(px(18.0))
                                .child(b.text.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(12.0))
                                .text_size(px(11.5))
                                .text_color(theme.secondary)
                                .child(list_label(b.created_at))
                                .child(
                                    div()
                                        .id(("bookmark-bar-remove", ix))
                                        .cursor_pointer()
                                        .hover(|s| s.text_color(theme.badge_red))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(move |_, window, cx| {
                                            on_rm(b_rm.clone(), window, cx);
                                        })
                                        .child("ลบ"),
                                ),
                        ),
                ),
        );
    }

    let on_show_all = callbacks.on_show_all;
    let on_collapse = callbacks.on_toggle_open.clone();
    let on_collapse_chev = callbacks.on_toggle_open;

    Some(
        container
            .child(
                div()
                    .px(px(18.0))
                    .pt(px(10.0))
                    .pb(px(6.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.bookmark)
                    .child(icon(IconName::BookmarkFilled, 12.0, theme.bookmark))
                    .child("บุ๊กมาร์ก · ส่วนตัว"),
            )
            .child(list_el)
            .child(
                div()
                    .h(px(34.0))
                    .px(px(18.0))
                    .border_t_1()
                    .border_color(theme.separator)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(16.0))
                    .text_size(px(12.0))
                    .text_color(theme.secondary)
                    .child(
                        div()
                            .id("bookmarks-bar-all")
                            .cursor_pointer()
                            .hover(|s| s.text_color(theme.primary))
                            .on_click(move |_, window, cx| {
                                on_show_all(window, cx);
                            })
                            .child("ทั้งหมด"),
                    )
                    .child(
                        div()
                            .id("bookmarks-bar-collapse")
                            .cursor_pointer()
                            .hover(|s| s.text_color(theme.primary))
                            .on_click(move |_, window, cx| {
                                on_collapse(false, window, cx);
                            })
                            .child("ย่อ"),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("bookmarks-bar-collapse-chev")
                            .size(px(26.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(theme.row_hover))
                            .on_click(move |_, window, cx| {
                                on_collapse_chev(false, window, cx);
                            })
                            .child(icon(IconName::ChevronUp, 12.0, theme.secondary)),
                    ),
            )
            .into_any_element(),
    )
}

/// Global bookmarks panel shown in the list pane when Rail page is `Bookmarks`.
pub struct BookmarksView {
    service: LaabService,
    bookmarks: Vec<Bookmark>,
    chat_names: HashMap<String, String>,
    error: Option<String>,
    on_jump: Option<BookmarkJumpCallback>,
    on_notice: Option<Rc<dyn Fn(String, &mut Window, &mut App)>>,
}

impl BookmarksView {
    pub fn new(service: LaabService) -> Self {
        let mut this = Self {
            service,
            bookmarks: Vec::new(),
            chat_names: HashMap::new(),
            error: None,
            on_jump: None,
            on_notice: None,
        };
        this.reload_sync();
        this
    }

    pub fn set_on_jump(&mut self, cb: BookmarkJumpCallback) {
        self.on_jump = Some(cb);
    }

    pub fn set_on_notice(&mut self, cb: Rc<dyn Fn(String, &mut Window, &mut App)>) {
        self.on_notice = Some(cb);
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.reload_sync();
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.bookmarks.clear();
        self.chat_names.clear();
        self.error = None;
        cx.notify();
    }

    fn reload_sync(&mut self) {
        if let Ok(list) = self.service.list_chats() {
            self.chat_names = list.chats.into_iter().map(|c| (c.id, c.name)).collect();
        }
        match self.service.bookmarks(None) {
            Ok(list) => {
                self.bookmarks = list;
                self.error = None;
            }
            Err(err) => {
                self.error = Some(format!("โหลดบุ๊กมาร์กไม่สำเร็จ: {err}"));
            }
        }
    }

    fn remove(&mut self, bookmark: &Bookmark, cx: &mut Context<Self>) -> bool {
        if let Err(err) = self.service.toggle_bookmark(
            &bookmark.chat_id,
            &bookmark.message_id,
            &bookmark.text,
            false,
        ) {
            self.error = Some(format!("ลบบุ๊กมาร์กไม่สำเร็จ: {err}"));
            cx.notify();
            return false;
        }
        self.reload_sync();
        cx.notify();
        true
    }

    pub fn render_themed(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let header = div()
            .h(px(56.0))
            .px(px(16.0))
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme.separator)
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(1.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(icon(IconName::BookmarkFilled, 15.0, theme.bookmark))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.primary)
                            .child("บุ๊กมาร์ก"),
                    )
                    .when(!self.bookmarks.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(px(12.5))
                                .text_color(theme.secondary)
                                .child(format!("({})", self.bookmarks.len())),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(theme.secondary)
                    .child("มีแค่คุณที่เห็น · ไม่ใช่ประกาศ"),
            );

        let body: AnyElement = if let Some(err) = &self.error {
            div()
                .flex_1()
                .p(px(20.0))
                .text_size(px(12.5))
                .text_color(theme.badge_red)
                .child(err.clone())
                .into_any_element()
        } else if self.bookmarks.is_empty() {
            div()
                .flex_1()
                .p(px(24.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .text_color(theme.secondary)
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.primary)
                        .child("ยังไม่มีบุ๊กมาร์ก"),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .child("คลิกขวาที่ข้อความแล้วเลือก บุ๊กมาร์ก"),
                )
                .into_any_element()
        } else {
            let mut list_el = div()
                .id("bookmarks-global-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .py(px(6.0));

            for (ix, b) in self.bookmarks.iter().enumerate() {
                let chat_name = self
                    .chat_names
                    .get(&b.chat_id)
                    .cloned()
                    .unwrap_or_else(|| b.chat_id.clone());
                let b_jump = b.clone();
                let b_rm = b.clone();
                let on_jump = self.on_jump.clone();
                let on_notice = self.on_notice.clone();

                list_el = list_el.child(
                    div()
                        .id(("bookmark-row", ix))
                        .w_full()
                        .px(px(14.0))
                        .py(px(10.0))
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(10.0))
                        .hover(|s| s.bg(theme.row_hover))
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &on_jump {
                                cb(b_jump.clone(), window, cx);
                            }
                        })
                        .child(
                            div()
                                .flex_shrink_0()
                                .pt(px(3.0))
                                .child(icon(IconName::BookmarkFilled, 13.0, theme.bookmark)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(6.0))
                                        .text_size(px(11.5))
                                        .text_color(theme.secondary)
                                        .child(div().min_w_0().truncate().child(chat_name))
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .ml_auto()
                                                .child(list_label(b.created_at)),
                                        ),
                                )
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .text_size(px(13.0))
                                        .line_height(px(18.0))
                                        .text_color(theme.primary)
                                        .truncate()
                                        .child(b.text.split_whitespace().collect::<Vec<_>>().join(" ")),
                                ),
                        )
                        .child(
                            div()
                                .id(("bookmark-rm", ix))
                                .flex_shrink_0()
                                .self_center()
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .text_color(theme.secondary)
                                .hover(|s| s.bg(theme.field).text_color(theme.badge_red))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if this.remove(&b_rm, cx)
                                        && let Some(cb) = &on_notice
                                    {
                                        cb("ลบบุ๊กมาร์กแล้ว".into(), window, cx);
                                    }
                                }))
                                .child("ลบ"),
                        ),
                );
            }
            list_el.into_any_element()
        };

        div()
            .id("bookmarks-page")
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme.list)
            .child(header)
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(content_type: &str, text: &str) -> Message {
        Message {
            id: "m1".into(),
            chat_id: "c1".into(),
            content_type: content_type.into(),
            text: text.into(),
            ..Default::default()
        }
    }

    #[test]
    fn bookmark_snippet_handles_text_and_media() {
        assert_eq!(bookmark_snippet(&msg("NONE", "  ทดสอบภาษาไทย  ")), "ทดสอบภาษาไทย");
        assert_eq!(bookmark_snippet(&msg("IMAGE", "")), "[รูปภาพ]");
        assert_eq!(bookmark_snippet(&msg("STICKER", "")), "[สติกเกอร์]");
        let mut file = msg("FILE", "");
        file.file_name = Some("report.pdf".into());
        assert_eq!(bookmark_snippet(&file), "[ไฟล์] report.pdf");
    }
}
