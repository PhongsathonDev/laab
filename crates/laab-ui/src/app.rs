//! Root GPUI application shell (Phase 6: LoginView + Rail + Virtualized ChatList).

use std::rc::Rc;

use gpui::{
    App, AppContext, Context, Entity, FontFallbacks, FontWeight, InteractiveElement, IntoElement,
    ParentElement, Render, StatefulInteractiveElement, Styled, Window, div, px, rgb,
};
use laab_core::events::CoreEvent;
use laab_core::model::{Chat, Session};
use laab_core::service::LaabService;

use crate::image_cache;
use crate::runtime::TokioBridge;
use crate::theme::{Theme, ThemeMode};
use crate::util::time::list_label;
use crate::views::chat_list::ChatListView;
use crate::views::login::{LoginView, is_authenticated_state};
use crate::views::rail::{RailPage, render_rail, render_rail_menu, unread_badge_count};

/// Default chat list column width, matching `MainLayout.tsx`.
pub const DEFAULT_LIST_WIDTH: f32 = 320.0;
/// Minimum chat list column width, matching `MainLayout.tsx`.
pub const MIN_LIST_WIDTH: f32 = 240.0;
/// Minimum detail (chat) pane width, matching `MainLayout.tsx`.
pub const MIN_DETAIL_WIDTH: f32 = 360.0;

/// Root view switching between [`LoginView`] and the 3-column workspace shell.
pub struct LaabApp {
    pub service: LaabService,
    pub bridge: TokioBridge,
    pub demo: bool,
    pub session: Session,
    pub theme_mode: ThemeMode,
    pub active_page: RailPage,
    pub total_unread: i64,
    pub rail_menu_open: bool,
    pub cache_bytes: Option<u64>,
    pub status_notice: Option<String>,
    pub last_event: Option<String>,
    pub selected_chat_id: Option<String>,
    selected_chat: Option<Chat>,
    login_view: Entity<LoginView>,
    chat_list_view: Entity<ChatListView>,
}

impl LaabApp {
    pub fn new(
        service: LaabService,
        bridge: TokioBridge,
        demo: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let session = service.session();
        let total_unread = Self::compute_total_unread(&service);
        let rx = service.subscribe_events();
        let weak = cx.entity().downgrade();

        let login_view = {
            let s = service.clone();
            let b = bridge.clone();
            let sess = session.clone();
            cx.new(|cx| LoginView::new(s, b, sess, cx))
        };

        let my_mid = session.profile.as_ref().map(|p| p.mid.clone());
        let weak_for_select = weak.clone();
        let chat_list_view = {
            let s = service.clone();
            cx.new(|cx| {
                let mut view = ChatListView::new(s, my_mid, cx);
                view.set_on_select(Rc::new(move |chat, _window, cx| {
                    let _ = weak_for_select.update(cx, |app, cx| {
                        app.select_chat(chat, cx);
                    });
                }));
                view
            })
        };

        // Forward core events onto the GPUI foreground executor.
        let bridge_clone = bridge.clone();
        cx.spawn(async move |_, cx| {
            bridge_clone.bridge_events(rx, weak, cx, |app, event, cx| {
                app.handle_core_event(event, cx);
            });
        })
        .detach();

        // Boot the core service on the Tokio runtime.
        let boot_service = service.clone();
        bridge.spawn(async move {
            if let Err(err) = boot_service.boot().await {
                tracing::error!("failed to boot laab-core service: {err:#}");
            }
        });

        Self {
            service,
            bridge,
            demo,
            session,
            theme_mode: ThemeMode::Dark,
            active_page: RailPage::Chats,
            total_unread,
            rail_menu_open: false,
            cache_bytes: None,
            status_notice: None,
            last_event: None,
            selected_chat_id: None,
            selected_chat: None,
            login_view,
            chat_list_view,
        }
    }

    fn compute_total_unread(service: &LaabService) -> i64 {
        service
            .list_chats()
            .map(|list| list.chats.iter().map(unread_badge_count).sum())
            .unwrap_or(0)
    }

    pub fn select_chat(&mut self, chat: Chat, cx: &mut Context<Self>) {
        self.selected_chat_id = Some(chat.id.clone());
        self.selected_chat = Some(chat);
        self.status_notice = None;
        cx.notify();
    }

    pub fn handle_core_event(&mut self, event: CoreEvent, cx: &mut Context<Self>) {
        match event {
            CoreEvent::Session(session) => {
                self.last_event = Some(format!("Session({})", session.state));
                let became_authed = !is_authenticated_state(&self.session.state)
                    && is_authenticated_state(&session.state);
                let my_mid = session.profile.as_ref().map(|p| p.mid.clone());
                self.session = session.clone();
                if !is_authenticated_state(&session.state) {
                    self.rail_menu_open = false;
                    self.selected_chat_id = None;
                    self.selected_chat = None;
                    self.chat_list_view.update(cx, |view, cx| {
                        view.set_selected_chat(None, cx);
                    });
                }
                self.login_view.update(cx, |view, cx| {
                    view.set_session(session, cx);
                });
                self.chat_list_view.update(cx, |view, cx| {
                    view.set_my_mid(my_mid);
                    if became_authed {
                        view.reload(cx);
                    }
                });
                if became_authed {
                    self.total_unread = Self::compute_total_unread(&self.service);
                }
            }
            CoreEvent::ChatsChanged => {
                self.last_event = Some("ChatsChanged".into());
                self.total_unread = Self::compute_total_unread(&self.service);
                let updated_selected = self.chat_list_view.update(cx, |view, cx| {
                    view.reload(cx);
                    view.selected_chat()
                });
                if self.selected_chat_id.is_some() {
                    self.selected_chat = updated_selected;
                }
            }
            CoreEvent::BookmarksChanged => {
                self.last_event = Some("BookmarksChanged".into());
            }
            CoreEvent::MessagesChanged { chat_id } => {
                self.last_event = Some(format!("MessagesChanged({chat_id})"));
            }
            CoreEvent::ReadsChanged { chat_id } => {
                self.last_event = Some(format!("ReadsChanged({chat_id})"));
            }
            CoreEvent::MembersChanged { chat_id } => {
                self.last_event = Some(format!("MembersChanged({chat_id})"));
            }
            CoreEvent::OpenChat { chat_id, .. } => {
                self.last_event = Some(format!("OpenChat({chat_id})"));
            }
        }
    }

    pub fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        self.theme_mode = self.theme_mode.toggled();
        cx.notify();
    }

    pub fn select_rail_page(&mut self, page: RailPage, cx: &mut Context<Self>) {
        self.active_page = page;
        self.status_notice = None;
        cx.notify();
    }

    pub fn notify_status(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.status_notice = Some(message.into());
        cx.notify();
    }

    pub fn toggle_rail_menu(&mut self, cx: &mut Context<Self>) {
        self.rail_menu_open = !self.rail_menu_open;
        if self.rail_menu_open {
            let service = self.service.clone();
            let bridge = self.bridge.clone();
            cx.spawn(async move |this, cx| {
                let bytes = bridge
                    .spawn(async move { laab_core::cache::usage(&service.state) })
                    .await
                    .ok();
                let _ = this.update(cx, |app, cx| {
                    app.cache_bytes = bytes;
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub fn close_rail_menu(&mut self, cx: &mut Context<Self>) {
        if self.rail_menu_open {
            self.rail_menu_open = false;
            cx.notify();
        }
    }

    pub fn refresh_chats(&mut self, cx: &mut Context<Self>) {
        self.rail_menu_open = false;
        self.status_notice = Some("กำลังรีเฟรชรายการแชท…".into());
        cx.notify();

        let state = self.service.state.clone();
        let bridge = self.bridge.clone();
        cx.spawn(async move |this, cx| {
            let result = bridge
                .spawn(async move { laab_core::line::refresh_chats(&state, true).await })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                app.status_notice = match result {
                    Ok(()) => Some("รีเฟรชแชทแล้ว".into()),
                    Err(err) => Some(format!("รีเฟรชไม่สำเร็จ: {err}")),
                };
                app.total_unread = Self::compute_total_unread(&app.service);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn clear_cache(&mut self, cx: &mut Context<Self>) {
        self.rail_menu_open = false;
        self.status_notice = Some("กำลังล้าง cache…".into());
        cx.notify();

        let state = self.service.state.clone();
        let bridge = self.bridge.clone();
        cx.spawn(async move |this, cx| {
            let result = bridge
                .spawn(async move { laab_core::cache::clear(&state) })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                match result {
                    Ok(()) => {
                        image_cache::clear_global(cx);
                        app.cache_bytes = Some(0);
                        app.status_notice = Some("ล้าง cache เรียบร้อยแล้ว".into());
                    }
                    Err(err) => {
                        app.status_notice = Some(format!("ล้าง cache ไม่สำเร็จ: {err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn sign_out(&mut self, cx: &mut Context<Self>) {
        self.rail_menu_open = false;
        self.status_notice = Some("กำลังออกจากระบบ…".into());
        cx.notify();

        let service = self.service.clone();
        let bridge = self.bridge.clone();
        cx.spawn(async move |this, cx| {
            let result = bridge
                .spawn(async move { service.logout().await })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                if let Err(err) = result {
                    app.status_notice = Some(format!("ออกจากระบบไม่สำเร็จ: {err}"));
                } else {
                    app.status_notice = None;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn theme(&self) -> Theme {
        Theme::for_mode(self.theme_mode)
    }

    fn render_list_pane(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        if self.active_page == RailPage::Bookmarks {
            return div()
                .id("chat-list-pane")
                .w(px(DEFAULT_LIST_WIDTH))
                .min_w(px(MIN_LIST_WIDTH))
                .h_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .bg(theme.list)
                .child(
                    div()
                        .h(px(46.0))
                        .px(px(16.0))
                        .flex()
                        .items_center()
                        .border_b_1()
                        .border_color(theme.separator)
                        .text_size(px(15.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.primary)
                        .child("บุ๊กมาร์ก"),
                )
                .child(
                    div()
                        .flex_1()
                        .p(px(20.0))
                        .text_size(px(12.5))
                        .text_color(theme.secondary)
                        .child("รายการบุ๊กมาร์กจะถูกเพิ่มใน Phase 11"),
                )
                .into_any_element();
        }

        let list_el = self
            .chat_list_view
            .update(cx, |view, cx| view.render_themed(theme, cx).into_any_element());

        div()
            .id("chat-list-pane")
            .w(px(DEFAULT_LIST_WIDTH))
            .min_w(px(MIN_LIST_WIDTH))
            .h_full()
            .flex_shrink_0()
            .overflow_hidden()
            .bg(theme.list)
            .child(list_el)
            .into_any_element()
    }

    fn render_chat_view_placeholder(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let next_mode_label = theme.mode.toggled().label();
        let last_event = self.last_event.as_deref().unwrap_or("ยังไม่มีอีเวนต์");
        let display_name = self
            .session
            .profile
            .as_ref()
            .map(|p| p.display_name.as_str())
            .unwrap_or("ผู้ใช้");

        let header_title = self
            .selected_chat
            .as_ref()
            .map(|c| c.name.clone())
            .unwrap_or_else(|| "ลาบ — LINE สำหรับ Windows".into());
        let header_subtitle = match &self.selected_chat {
            Some(c) => {
                let kind_label = match c.kind.as_str() {
                    "group" => "กลุ่ม",
                    "bot" => "บัญชีทางการ",
                    _ => "แชทส่วนตัว",
                };
                format!("{kind_label} • {} • {}", list_label(c.last_activity), theme.mode.label())
            }
            None => format!(
                "{} • {} • {}",
                if self.demo { "demo" } else { "live" },
                theme.mode.label(),
                last_event
            ),
        };

        let mut body = div()
            .flex_1()
            .p(px(24.0))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(14.0));

        if let Some(chat) = &self.selected_chat {
            body = body
                .child(
                    div()
                        .self_center()
                        .px(px(12.0))
                        .py(px(4.0))
                        .rounded_full()
                        .bg(theme.date_chip)
                        .text_size(px(11.0))
                        .text_color(theme.chip_text)
                        .child(format!(
                            "เลือกแชท: {} ({}) • Timeline จริงจะมาใน Phase 8",
                            chat.name, chat.id
                        )),
                )
                .child(
                    div()
                        .max_w(px(460.0))
                        .self_start()
                        .px(px(14.0))
                        .py(px(10.0))
                        .rounded(px(14.0))
                        .bg(theme.incoming)
                        .text_size(px(14.0))
                        .text_color(theme.primary)
                        .child(if chat.preview.is_empty() {
                            "ยังไม่มีข้อความ".into()
                        } else {
                            chat.preview.clone()
                        }),
                );
        } else {
            body = body
                .child(
                    div()
                        .self_center()
                        .px(px(12.0))
                        .py(px(4.0))
                        .rounded_full()
                        .bg(theme.date_chip)
                        .text_size(px(11.0))
                        .text_color(theme.chip_text)
                        .child(format!(
                            "เข้าสู่ระบบแล้วในชื่อ {display_name} • เลือกแชททางซ้ายเพื่อดูรายละเอียด"
                        )),
                )
                .child(
                    div()
                        .max_w(px(460.0))
                        .self_start()
                        .px(px(14.0))
                        .py(px(10.0))
                        .rounded(px(14.0))
                        .bg(theme.incoming)
                        .text_size(px(14.0))
                        .text_color(theme.primary)
                        .child("รายการแชทแบบ Virtualized และโฟลเดอร์แชทพร้อมใช้งานแล้ว (Phase 6)"),
                )
                .child(
                    div()
                        .max_w(px(460.0))
                        .self_end()
                        .px(px(14.0))
                        .py(px(10.0))
                        .rounded(px(14.0))
                        .bg(theme.outgoing)
                        .text_size(px(14.0))
                        .text_color(theme.outgoing_text)
                        .child("กดปุ่ม + โฟลเดอร์ ด้านบน หรือพิมพ์ค้นหากรองแชทได้ทันที"),
                );
        }

        if let Some(note) = &self.status_notice {
            body = body.child(
                div()
                    .self_center()
                    .mt(px(8.0))
                    .px(px(14.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(theme.field)
                    .text_size(px(12.0))
                    .text_color(theme.primary)
                    .child(note.clone()),
            );
        }

        div()
            .id("chat-view-pane")
            .flex_1()
            .min_w(px(MIN_DETAIL_WIDTH))
            .h_full()
            .flex()
            .flex_col()
            .bg(theme.chat)
            .child(
                div()
                    .h(px(56.0))
                    .px(px(20.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.separator)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.primary)
                                    .child(header_title),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.secondary)
                                    .child(header_subtitle),
                            ),
                    )
                    .child(
                        div()
                            .id("theme-toggle-btn")
                            .px(px(14.0))
                            .py(px(6.0))
                            .rounded(px(8.0))
                            .bg(theme.line_green)
                            .cursor_pointer()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(0xffffff))
                            .hover(|s| s.opacity(0.9))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_theme(cx);
                            }))
                            .child(format!("สลับเป็น{next_mode_label}")),
                    ),
            )
            .child(body)
    }

    fn render_workspace(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut workspace = div()
            .relative()
            .size_full()
            .flex()
            .flex_row()
            .overflow_hidden()
            .child(render_rail(
                &self.session,
                self.active_page,
                self.total_unread,
                self.rail_menu_open,
                theme,
                cx,
            ))
            .child(div().w(px(1.0)).h_full().flex_shrink_0().bg(theme.separator))
            .child(self.render_list_pane(theme, cx))
            .child(div().w(px(1.0)).h_full().flex_shrink_0().bg(theme.separator))
            .child(self.render_chat_view_placeholder(theme, cx));

        if self.rail_menu_open {
            workspace = workspace.child(render_rail_menu(
                &self.session,
                self.cache_bytes,
                theme,
                cx,
            ));
        }

        workspace
    }
}

impl Render for LaabApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme();
        let fallbacks = FontFallbacks::from_fonts(vec!["Leelawadee UI".to_string()]);

        let mut root = div()
            .id("laab-root")
            .size_full()
            .overflow_hidden()
            .bg(theme.chat)
            .text_color(theme.primary)
            .font_family("Segoe UI");
        root.text_style().font_fallbacks = Some(fallbacks);

        if is_authenticated_state(&self.session.state) {
            root.child(self.render_workspace(theme, cx))
        } else {
            let weak_app = cx.entity().downgrade();
            let login_el = self.login_view.update(cx, |login, cx| {
                login
                    .render_themed(
                        theme,
                        move |_, cx| {
                            let _ = weak_app.update(cx, |app, cx| app.toggle_theme(cx));
                        },
                        cx,
                    )
                    .into_any_element()
            });
            root.child(login_el)
        }
    }
}

/// Checks whether demo mode is enabled via `--demo` CLI flag or `LAAB_DEMO=1`.
pub fn is_demo_mode(args: impl IntoIterator<Item = String>, env_val: Option<&str>) -> bool {
    if args.into_iter().any(|arg| arg == "--demo") {
        return true;
    }
    matches!(env_val, Some("1") | Some("true") | Some("TRUE"))
}

/// Sets up global GPUI app state if needed.
pub fn init(_cx: &mut App) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_mode_detects_flag_and_env() {
        assert!(is_demo_mode(["laab-ui".into(), "--demo".into()], None));
        assert!(is_demo_mode(["laab-ui".into()], Some("1")));
        assert!(is_demo_mode(["laab-ui".into()], Some("true")));
        assert!(!is_demo_mode(["laab-ui".into()], None));
        assert!(!is_demo_mode(["laab-ui".into()], Some("0")));
    }
}
