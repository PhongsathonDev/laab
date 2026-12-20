//! Collapsible pinned announcement bar shown over the timeline in group/room chats.
//!
//! Mirrors `desktop/src/components/Announcements.tsx` (`bg-menu`, `text-menu-text`).

use std::rc::Rc;

use gpui::{
    AnyElement, App, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Pixels, Point, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use laab_core::convert;
use laab_core::now_ms;
use laab_core::service::LaabService;

use crate::theme::Theme;

/// Single pinned group/room announcement.
#[derive(Debug, Clone, PartialEq)]
pub struct Announcement {
    pub seq: String,
    pub text: String,
    pub link: Option<String>,
    pub creator: Option<String>,
    pub created_time: f64,
}

/// Loads announcements for `chat_id` (demo fixture matches `commands.rs`).
pub async fn load_announcements(service: &LaabService, chat_id: &str) -> Vec<Announcement> {
    if service.state.demo {
        return if chat_id == "c_harvest" {
            vec![Announcement {
                seq: "1".into(),
                text: "เดโมให้ลูกค้าพรุ่งนี้ 14:00 ห้องประชุมใหญ่".into(),
                link: None,
                creator: Some("me".into()),
                created_time: now_ms(),
            }]
        } else {
            vec![]
        };
    }
    if chat_id.starts_with('u') {
        return vec![];
    }
    let Some(l) = service.state.line().await else {
        return vec![];
    };
    let Ok(list) = l.chat(chat_id).announcements().await else {
        return vec![];
    };
    let mut out: Vec<Announcement> = list
        .iter()
        .map(|v| v.to_json())
        .filter_map(|j| {
            Some(Announcement {
                seq: convert::str_of(&j["announcementSeq"])?,
                text: j["contents"]["text"].as_str().unwrap_or("").to_string(),
                link: convert::str_of(&j["contents"]["link"]),
                creator: convert::str_of(&j["creatorMid"]),
                created_time: convert::num_of(&j["createdTime"]).unwrap_or(0.0),
            })
        })
        .collect();
    out.sort_by(|a, b| b.created_time.total_cmp(&a.created_time));
    out
}

/// Extracts a `messageId` from `line://nv/chatMsg?messageId=...` announcement links.
pub fn message_id_from_link(link: &str) -> Option<String> {
    let rest = link.strip_prefix("line://nv/chatMsg?")?;
    for pair in rest.split('&') {
        if let Some(val) = pair.strip_prefix("messageId=")
            && !val.is_empty()
        {
            return Some(val.to_string());
        }
    }
    None
}

/// Callbacks wired into [`render_announcements_bar`].
pub struct AnnouncementCallbacks {
    pub on_toggle_open: Rc<dyn Fn(bool, &mut Window, &mut App)>,
    pub on_dismiss: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_remove: Rc<dyn Fn(Announcement, &mut Window, &mut App)>,
    pub on_jump: Rc<dyn Fn(Announcement, &mut Window, &mut App)>,
    pub on_context_menu: Rc<dyn Fn(Point<Pixels>, Announcement, &mut Window, &mut App)>,
}

/// Renders the collapsible announcement strip, or `None` if there is no visible announcement.
pub fn render_announcements_bar(
    announcements: &[Announcement],
    dismissed_seq: Option<&str>,
    open: bool,
    name_for: &dyn Fn(&str) -> String,
    theme: Theme,
    callbacks: AnnouncementCallbacks,
) -> Option<AnyElement> {
    let top = announcements.first()?;
    if dismissed_seq == Some(top.seq.as_str()) {
        return None;
    }

    let container = div()
        .id("announcements-bar")
        .flex_shrink_0()
        .w_full()
        .overflow_hidden()
        .bg(theme.menu)
        .text_color(theme.menu_text)
        .border_b_1()
        .border_color(theme.separator);

    if !open {
        let toggle = callbacks.on_toggle_open.clone();
        let top_ctx = top.clone();
        let on_ctx = callbacks.on_context_menu.clone();
        let preview_text = top
            .text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        return Some(
            container
                .child(
                    div()
                        .id("announcements-collapsed")
                        .h(px(46.0))
                        .w_full()
                        .overflow_hidden()
                        .px(px(18.0))
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .hover(|s| s.bg(theme.menu_hover))
                        .on_click(move |_, window, cx| {
                            toggle(true, window, cx);
                        })
                        .on_mouse_down(MouseButton::Right, move |ev, window, cx| {
                            cx.stop_propagation();
                            on_ctx(ev.position, top_ctx.clone(), window, cx);
                        })
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(15.0))
                                .text_color(theme.pin)
                                .child("📢"),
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
                        .when(announcements.len() > 1, |el| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.5))
                                    .text_color(theme.secondary)
                                    .child(announcements.len().to_string()),
                            )
                        })
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(14.0))
                                .text_color(theme.menu_text)
                                .opacity(0.8)
                                .child("▾"),
                        ),
                )
                .into_any_element(),
        );
    }

    let mut list_el = div()
        .id("announcements-list")
        .max_h(px(220.0))
        .overflow_y_scroll()
        .flex()
        .flex_col();

    for (ix, a) in announcements.iter().enumerate() {
        let a_jump = a.clone();
        let a_ctx = a.clone();
        let on_jump = callbacks.on_jump.clone();
        let on_ctx = callbacks.on_context_menu.clone();
        let has_link = a.link.is_some();

        let mut row = div()
            .id(("announcement-row", ix))
            .w_full()
            .px(px(18.0))
            .py(px(11.0))
            .flex()
            .flex_row()
            .items_start()
            .gap(px(10.0))
            .when(ix > 0, |el| el.border_t_1().border_color(theme.separator))
            .when(has_link, |el| {
                el.cursor_pointer()
                    .hover(|s| s.bg(theme.menu_hover))
                    .on_click(move |_, window, cx| {
                        on_jump(a_jump.clone(), window, cx);
                    })
            })
            .on_mouse_down(MouseButton::Right, move |ev, window, cx| {
                cx.stop_propagation();
                on_ctx(ev.position, a_ctx.clone(), window, cx);
            })
            .child(
                div()
                    .flex_shrink_0()
                    .pt(px(1.0))
                    .text_size(px(15.0))
                    .text_color(theme.pin)
                    .child("📢"),
            );

        let mut body = div().flex_1().min_w_0().flex().flex_col().gap(px(3.0)).child(
            div()
                .text_size(px(13.0))
                .line_height(px(18.0))
                .child(a.text.clone()),
        );
        if let Some(creator) = &a.creator {
            body = body.child(
                div()
                    .text_size(px(11.5))
                    .text_color(theme.secondary)
                    .child(name_for(creator)),
            );
        }
        row = row.child(body);
        if announcements.len() > 1 {
            let a_rm = a.clone();
            let on_rm = callbacks.on_remove.clone();
            row = row.child(
                div()
                    .id(("announcement-remove", ix))
                    .flex_shrink_0()
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .text_color(theme.secondary)
                    .hover(|s| s.bg(theme.menu_hover).text_color(theme.badge_red))
                    .on_click(move |_, window, cx| {
                        on_rm(a_rm.clone(), window, cx);
                    })
                    .child("เลิกประกาศ"),
            );
        }
        list_el = list_el.child(row);
    }

    let on_dismiss = callbacks.on_dismiss.clone();
    let on_collapse_text = callbacks.on_toggle_open.clone();
    let on_collapse_chev = callbacks.on_toggle_open;

    let footer = div()
        .h(px(36.0))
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
                .id("announcements-dismiss")
                .cursor_pointer()
                .hover(|s| s.text_color(theme.menu_text))
                .on_click(move |_, window, cx| {
                    on_dismiss(window, cx);
                })
                .child("ไม่แสดงอีก"),
        )
        .child(
            div()
                .id("announcements-collapse")
                .cursor_pointer()
                .hover(|s| s.text_color(theme.menu_text))
                .on_click(move |_, window, cx| {
                    on_collapse_text(false, window, cx);
                })
                .child("ย่อ"),
        )
        .child(div().flex_1())
        .child(
            div()
                .id("announcements-collapse-chev")
                .size(px(26.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(14.0))
                .text_color(theme.menu_text)
                .opacity(0.8)
                .font_weight(FontWeight::BOLD)
                .hover(|s| s.bg(theme.menu_hover).opacity(1.0))
                .on_click(move |_, window, cx| {
                    on_collapse_chev(false, window, cx);
                })
                .child("▴"),
        );

    Some(container.child(list_el).child(footer).into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_message_id_from_announcement_link() {
        assert_eq!(
            message_id_from_link("line://nv/chatMsg?chatId=c123&messageId=998877"),
            Some("998877".into())
        );
        assert_eq!(
            message_id_from_link("line://nv/chatMsg?messageId=42"),
            Some("42".into())
        );
        assert_eq!(message_id_from_link("https://example.com"), None);
    }
}
