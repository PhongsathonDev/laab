//! Left navigation rail (`62px`) and its `⋯` overflow menu.

use gpui::{
    Context, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, deferred, div, hsla, px, rgb,
    prelude::FluentBuilder,
};
use laab_core::model::{Chat, Session};

use crate::app::LaabApp;
use crate::components::avatar::{AvatarProps, render_avatar};
use crate::theme::{Theme, ThemeMode};

/// Left navigation rail width, matching `desktop/src/components/Rail.tsx`.
pub const RAIL_WIDTH: f32 = 62.0;

/// Active section selected on the left navigation rail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RailPage {
    #[default]
    Chats,
    Bookmarks,
}

impl RailPage {
    /// Thai display label for the selected rail section.
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::Chats => "แชท",
            Self::Bookmarks => "บุ๊กมาร์ก",
        }
    }
}

/// Computes the unread badge count for a single chat, matching
/// `unreadBadgeCount` in `desktop/src/lib/chatList.ts`.
pub fn unread_badge_count(chat: &Chat) -> i64 {
    if chat.unread > 0 {
        chat.unread
    } else if chat.unread_from_count > 0 {
        chat.unread_from_count
    } else if chat.marked_unread || chat.unread_from.is_some() {
        1
    } else {
        0
    }
}

/// Formats total unread count for the red badge, capping at `999+`.
pub fn unread_badge_label(total: i64) -> Option<String> {
    if total <= 0 {
        None
    } else if total > 999 {
        Some("999+".into())
    } else {
        Some(total.to_string())
    }
}

/// Formats cache byte counts like `Rail.tsx` (`MB` / `GB`).
pub fn format_bytes(bytes: u64) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= GB {
        format!("{:.1} GB", bytes as f64 / GB)
    } else {
        format!("{} MB", (bytes as f64 / MB).round() as u64)
    }
}

/// Picks a single display initial for the user's avatar circle.
pub fn user_initial(session: &Session) -> String {
    session
        .profile
        .as_ref()
        .and_then(|p| p.display_name.trim().chars().next())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "ล".into())
}

/// Renders the `62px` left navigation rail.
pub fn render_rail(
    session: &Session,
    active_page: RailPage,
    total_unread: i64,
    menu_open: bool,
    theme: Theme,
    cx: &mut Context<LaabApp>,
) -> impl IntoElement {
    let badge = unread_badge_label(total_unread);
    let (user_mid, user_name) = session
        .profile
        .as_ref()
        .map(|p| (p.mid.as_str(), p.display_name.as_str()))
        .unwrap_or(("", "ลาบ"));
    let mode_icon = match theme.mode {
        ThemeMode::Light => "☾",
        ThemeMode::Dark => "☼",
    };

    let mut rail = div()
        .id("rail-pane")
        .w(px(RAIL_WIDTH))
        .h_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_between()
        .py(px(14.0))
        .bg(theme.rail);

    let avatar_el = if user_mid.is_empty() {
        div()
            .id("rail-avatar")
            .size(px(36.0))
            .rounded_full()
            .bg(theme.line_green)
            .flex()
            .items_center()
            .justify_center()
            .text_color(rgb(0xffffff))
            .text_size(px(15.0))
            .font_weight(FontWeight::BOLD)
            .child(user_initial(session))
            .into_any_element()
    } else {
        div()
            .id("rail-avatar")
            .child(render_avatar(
                AvatarProps::new(user_mid, user_name, 36.0).badge_border(theme.rail),
                theme,
                cx,
            ))
            .into_any_element()
    };

    // Top group: User avatar + primary navigation buttons
    let mut top = div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(10.0))
        .child(avatar_el);

    // Chats button + unread badge
    let mut chats_btn = div()
        .id("rail-btn-chats")
        .relative()
        .w(px(44.0))
        .h(px(40.0))
        .rounded(px(8.0))
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(18.0))
        .text_color(if active_page == RailPage::Chats {
            theme.rail_icon_active
        } else {
            theme.rail_icon
        })
        .when_else(
            active_page == RailPage::Chats,
            |s| {
                s.bg(theme.subtle_accent()).when(theme.mode == ThemeMode::Light, |s| {
                    s.border_1().border_color(theme.separator)
                })
            },
            |s| s.hover(|h| h.bg(theme.subtle_accent()).text_color(theme.rail_icon_active)),
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.select_rail_page(RailPage::Chats, cx);
        }))
        .child("💬");

    if let Some(label) = badge {
        chats_btn = chats_btn.child(
            div()
                .absolute()
                .top(px(0.0))
                .right(px(0.0))
                .min_w(px(18.0))
                .h(px(18.0))
                .px(px(4.0))
                .rounded_full()
                .bg(theme.badge_red)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.0))
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(0xffffff))
                .child(label),
        );
    }

    // Bookmarks button
    let bookmarks_btn = div()
        .id("rail-btn-bookmarks")
        .w(px(44.0))
        .h(px(40.0))
        .rounded(px(8.0))
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(18.0))
        .text_color(if active_page == RailPage::Bookmarks {
            theme.rail_icon_active
        } else {
            theme.rail_icon
        })
        .when_else(
            active_page == RailPage::Bookmarks,
            |s| s.bg(theme.subtle_accent()),
            |s| s.hover(|h| h.bg(theme.subtle_accent()).text_color(theme.rail_icon_active)),
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.select_rail_page(RailPage::Bookmarks, cx);
        }))
        .child("★");

    // Calendar button (opens standalone all-calendars window)
    let calendar_btn = div()
        .id("rail-btn-calendar")
        .w(px(44.0))
        .h(px(40.0))
        .rounded(px(8.0))
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(17.0))
        .text_color(theme.rail_icon)
        .hover(|h| h.bg(theme.subtle_accent()).text_color(theme.rail_icon_active))
        .on_click(cx.listener(|this, _, _, cx| {
            this.open_calendar(
                crate::util::calendar::ALL_CALENDARS.to_string(),
                "ทุกปฏิทิน".to_string(),
                None,
                cx,
            );
        }))
        .child("📅");

    // Search button (Ctrl+K hint)
    let search_btn = div()
        .id("rail-btn-search")
        .w(px(44.0))
        .h(px(40.0))
        .rounded(px(8.0))
        .cursor_pointer()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .text_color(theme.rail_icon)
        .hover(|h| h.bg(theme.subtle_accent()).text_color(theme.rail_icon_active))
        .on_click(cx.listener(|this, _, window, cx| {
            this.open_search_palette(window, cx);
        }))
        .child(div().text_size(px(16.0)).line_height(px(16.0)).child("⌕"))
        .child(div().text_size(px(8.5)).text_color(theme.secondary).child("Ctrl+K"));

    top = top
        .child(div().h(px(2.0)))
        .child(chats_btn)
        .child(bookmarks_btn)
        .child(calendar_btn)
        .child(search_btn);

    // Bottom group: Theme toggle + More (`⋯`) menu button
    let theme_btn = div()
        .id("rail-btn-theme")
        .w(px(44.0))
        .h(px(38.0))
        .rounded(px(8.0))
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(17.0))
        .text_color(theme.rail_icon)
        .hover(|h| h.bg(theme.subtle_accent()).text_color(theme.rail_icon_active))
        .on_click(cx.listener(|this, _, _, cx| {
            this.toggle_theme(cx);
        }))
        .child(mode_icon);

    let more_btn = div()
        .id("rail-btn-more")
        .w(px(44.0))
        .h(px(38.0))
        .rounded(px(8.0))
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(18.0))
        .font_weight(FontWeight::BOLD)
        .text_color(if menu_open {
            theme.rail_icon_active
        } else {
            theme.rail_icon
        })
        .when_else(
            menu_open,
            |s| s.bg(theme.subtle_accent()),
            |s| s.hover(|h| h.bg(theme.subtle_accent()).text_color(theme.rail_icon_active)),
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.toggle_rail_menu(cx);
        }))
        .child("⋯");

    let bottom = div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(6.0))
        .child(theme_btn)
        .child(more_btn);

    rail = rail.child(top).child(bottom);
    rail
}

/// Renders the floating `⋯` menu overlay anchored beside the bottom of the rail.
pub fn render_rail_menu(
    session: &Session,
    cache_bytes: Option<u64>,
    close_to_tray: bool,
    ready_update_version: Option<&str>,
    theme: Theme,
    cx: &mut Context<LaabApp>,
) -> impl IntoElement {
    let signed_in = session.state == "signed_in";
    let profile_line = session
        .profile
        .as_ref()
        .map(|p| format!("{} · {}", p.display_name, p.device))
        .unwrap_or_default();
    let cache_label = cache_bytes.map(format_bytes).unwrap_or_default();

    let mut menu = div()
        .id("rail-more-menu")
        .w(px(232.0))
        .py(px(6.0))
        .rounded(px(10.0))
        .bg(theme.menu)
        .border_1()
        .border_color(theme.separator)
        .shadow_lg()
        .flex()
        .flex_col()
        .child(
            div()
                .px(px(14.0))
                .py(px(8.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.menu_text)
                        .child(if profile_line.is_empty() {
                            "LAAB".to_string()
                        } else {
                            profile_line
                        }),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme.secondary)
                        .child(session.status.clone()),
                ),
        )
        .child(div().h(px(1.0)).my(px(4.0)).bg(theme.separator));

    if signed_in {
        menu = menu.child(
            div()
                .id("rail-menu-refresh")
                .mx(px(6.0))
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .text_size(px(13.0))
                .text_color(theme.menu_text)
                .hover(|h| h.bg(theme.menu_hover))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.refresh_chats(cx);
                }))
                .child("รีเฟรชแชท"),
        );
    }

    menu = menu.child(
        div()
            .id("rail-menu-clear-cache")
            .mx(px(6.0))
            .px(px(10.0))
            .py(px(7.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .text_size(px(13.0))
            .text_color(theme.menu_text)
            .hover(|h| h.bg(theme.menu_hover))
            .on_click(cx.listener(|this, _, _, cx| {
                this.clear_cache(cx);
            }))
            .child("ล้าง cache")
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.secondary)
                    .child(cache_label),
            ),
    );

    menu = menu.child(
        div()
            .id("rail-menu-close-to-tray")
            .mx(px(6.0))
            .px(px(10.0))
            .py(px(7.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .text_size(px(13.0))
            .text_color(theme.menu_text)
            .hover(|h| h.bg(theme.menu_hover))
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_close_to_tray(cx);
            }))
            .child("ซ่อนลง Tray เมื่อกดปิด")
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(if close_to_tray {
                        theme.line_green
                    } else {
                        theme.secondary
                    })
                    .child(if close_to_tray { "✓" } else { "" }),
            ),
    );

    menu = menu.child(div().h(px(1.0)).my(px(4.0)).bg(theme.separator));

    if let Some(version) = ready_update_version {
        menu = menu.child(
            div()
                .id("rail-menu-install-update")
                .mx(px(6.0))
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.line_green)
                .hover(|h| h.bg(theme.menu_hover))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.install_update_and_restart(cx);
                }))
                .child(format!("ติดตั้ง LAAB {version} และเริ่มใหม่")),
        );
    } else {
        menu = menu.child(
            div()
                .id("rail-menu-check-update")
                .mx(px(6.0))
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .text_size(px(13.0))
                .text_color(theme.menu_text)
                .hover(|h| h.bg(theme.menu_hover))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.check_for_updates(cx);
                }))
                .child("ตรวจหาอัปเดต"),
        );
    }

    if signed_in {
        menu = menu.child(
            div()
                .id("rail-menu-signout")
                .mx(px(6.0))
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .text_size(px(13.0))
                .text_color(theme.badge_red)
                .hover(|h| h.bg(theme.menu_hover))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sign_out(cx);
                }))
                .child("ออกจากระบบ"),
        );
    }

    menu = menu.child(
        div()
            .id("rail-menu-quit")
            .mx(px(6.0))
            .px(px(10.0))
            .py(px(7.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .text_size(px(13.0))
            .text_color(theme.menu_text)
            .hover(|h| h.bg(theme.menu_hover))
            .on_click(cx.listener(|this, _, _, cx| {
                this.request_quit(cx);
            }))
            .child("ออก"),
    );

    deferred(
        div()
            .id("rail-menu-backdrop")
            .absolute()
            .inset_0()
            .bg(hsla(0.0, 0.0, 0.0, 0.01))
            .on_click(cx.listener(|this, _, _, cx| {
                this.close_rail_menu(cx);
            }))
            .child(
                div()
                    .absolute()
                    .left(px(RAIL_WIDTH + 6.0))
                    .bottom(px(12.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(menu),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use laab_core::model::Profile;

    #[test]
    fn unread_badge_label_formats_and_caps() {
        assert_eq!(unread_badge_label(0), None);
        assert_eq!(unread_badge_label(-3), None);
        assert_eq!(unread_badge_label(1), Some("1".into()));
        assert_eq!(unread_badge_label(999), Some("999".into()));
        assert_eq!(unread_badge_label(1000), Some("999+".into()));
    }

    #[test]
    fn unread_badge_count_matches_desktop_logic() {
        let mut chat = Chat::default();
        assert_eq!(unread_badge_count(&chat), 0);

        chat.marked_unread = true;
        assert_eq!(unread_badge_count(&chat), 1);

        chat.unread_from = Some("m1".into());
        chat.unread_from_count = 4;
        assert_eq!(unread_badge_count(&chat), 4);

        chat.unread = 9;
        assert_eq!(unread_badge_count(&chat), 9);
    }

    #[test]
    fn format_bytes_shows_mb_and_gb() {
        assert_eq!(format_bytes(0), "0 MB");
        assert_eq!(format_bytes(12 * 1024 * 1024), "12 MB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.0 GB");
    }

    #[test]
    fn user_initial_uses_profile_or_fallback() {
        let mut session = Session::default();
        assert_eq!(user_initial(&session), "ล");

        session.profile = Some(Profile {
            mid: "me".into(),
            display_name: "nara".into(),
            picture: None,
            device: "DEMO".into(),
        });
        assert_eq!(user_initial(&session), "N");
    }
}
