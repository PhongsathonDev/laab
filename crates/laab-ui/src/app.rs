//! Root GPUI application shell (Phase 4: 3-pane layout, theme toggle, Thai fonts).

use gpui::{
    App, Context, FontFallbacks, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, StatefulInteractiveElement, Styled, Window, div, px,
};
use laab_core::events::CoreEvent;
use laab_core::model::Session;
use laab_core::service::LaabService;

use crate::runtime::TokioBridge;
use crate::theme::{Theme, ThemeMode};

/// Left navigation rail width, matching `desktop/src/components/MainLayout.tsx`.
pub const RAIL_WIDTH: f32 = 63.0;
/// Default chat list column width, matching `MainLayout.tsx`.
pub const DEFAULT_LIST_WIDTH: f32 = 320.0;
/// Minimum chat list column width, matching `MainLayout.tsx`.
pub const MIN_LIST_WIDTH: f32 = 240.0;
/// Minimum detail (chat) pane width, matching `MainLayout.tsx`.
pub const MIN_DETAIL_WIDTH: f32 = 360.0;

/// Root view hosting the 3-column LAAB shell (`Rail | ChatList | ChatView`).
pub struct LaabApp {
    #[allow(dead_code)]
    pub service: LaabService,
    #[allow(dead_code)]
    pub bridge: TokioBridge,
    pub demo: bool,
    pub session: Session,
    pub theme_mode: ThemeMode,
    pub last_event: Option<String>,
}

impl LaabApp {
    pub fn new(
        service: LaabService,
        bridge: TokioBridge,
        demo: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let session = service.session();
        let rx = service.subscribe_events();
        let weak = cx.entity().downgrade();

        // Forward core events onto the GPUI foreground executor.
        let bridge_clone = bridge.clone();
        cx.spawn(async move |_, cx| {
            bridge_clone.bridge_events(rx, weak, cx, |app, event, _cx| {
                app.handle_core_event(event);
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
            last_event: None,
        }
    }

    pub fn handle_core_event(&mut self, event: CoreEvent) {
        match event {
            CoreEvent::Session(session) => {
                self.last_event = Some(format!("Session({})", session.state));
                self.session = session;
            }
            CoreEvent::ChatsChanged => {
                self.last_event = Some("ChatsChanged".into());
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

    fn theme(&self) -> Theme {
        Theme::for_mode(self.theme_mode)
    }

    fn render_rail(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let mode_icon = match theme.mode {
            ThemeMode::Light => "☾",
            ThemeMode::Dark => "☀",
        };
        let mode_short = match theme.mode {
            ThemeMode::Light => "Light",
            ThemeMode::Dark => "Dark",
        };

        div()
            .id("rail-pane")
            .w(px(RAIL_WIDTH))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_between()
            .py(px(14.0))
            .bg(theme.rail)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .size(px(36.0))
                            .rounded_full()
                            .bg(theme.line_green)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(gpui::rgb(0xffffff))
                            .text_size(px(15.0))
                            .font_weight(FontWeight::BOLD)
                            .child("ล"),
                    )
                    .child(
                        div()
                            .size(px(34.0))
                            .rounded(px(8.0))
                            .bg(theme.subtle_accent())
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(theme.rail_icon_active)
                            .text_size(px(12.0))
                            .child("แชท"),
                    )
                    .child(
                        div()
                            .size(px(34.0))
                            .rounded(px(8.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(theme.rail_icon)
                            .text_size(px(12.0))
                            .child("★"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("theme-toggle-rail")
                            .size(px(36.0))
                            .rounded(px(8.0))
                            .bg(theme.subtle_accent())
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(theme.rail_icon_active)
                            .text_size(px(16.0))
                            .hover(|s| s.bg(theme.row_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_theme(cx);
                            }))
                            .child(mode_icon),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.secondary)
                            .child(mode_short),
                    ),
            )
    }

    fn render_chat_list_placeholder(&self, theme: Theme) -> impl IntoElement {
        div()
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
                    .h(px(56.0))
                    .px(px(16.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.separator)
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.primary)
                            .child("รายการแชท"),
                    )
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded_full()
                            .bg(theme.badge_red)
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(gpui::rgb(0xffffff))
                            .child("Phase 4"),
                    ),
            )
            .child(
                div()
                    .px(px(12.0))
                    .py(px(10.0))
                    .child(
                        div()
                            .h(px(34.0))
                            .px(px(12.0))
                            .rounded(px(8.0))
                            .bg(theme.field)
                            .flex()
                            .items_center()
                            .text_size(px(13.0))
                            .text_color(theme.secondary)
                            .child("ค้นหาแชท (ยังไม่เปิดใช้งาน)"),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .p(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .p(px(12.0))
                            .rounded(px(10.0))
                            .bg(theme.row_selected)
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.primary)
                                    .child("โครงร่าง 3 คอลัมน์"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.secondary)
                                    .child("รายการแชทจริงจะถูกเพิ่มใน Phase 6"),
                            ),
                    )
                    .child(
                        div()
                            .p(px(12.0))
                            .rounded(px(10.0))
                            .bg(theme.row_hover)
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.primary)
                                    .child("สถานะ Core"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.secondary)
                                    .child(format!(
                                        "mode: {} | state: {}",
                                        if self.demo { "demo" } else { "live" },
                                        self.session.state
                                    )),
                            ),
                    ),
            )
    }

    fn render_chat_view_placeholder(
        &self,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let next_mode_label = theme.mode.toggled().label();
        let last_event = self.last_event.as_deref().unwrap_or("ยังไม่มีอีเวนต์");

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
                                    .child("ลาบ — LINE สำหรับ Windows"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.secondary)
                                    .child(format!("{} • {}", theme.mode.label(), last_event)),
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
                            .text_color(gpui::rgb(0xffffff))
                            .hover(|s| s.opacity(0.9))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_theme(cx);
                            }))
                            .child(format!("สลับเป็น{next_mode_label}")),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .p(px(24.0))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(16.0))
                    .child(
                        div()
                            .self_center()
                            .px(px(12.0))
                            .py(px(4.0))
                            .rounded_full()
                            .bg(theme.date_chip)
                            .text_size(px(11.0))
                            .text_color(theme.chip_text)
                            .child("วันนี้ • ทดสอบฟอนต์ภาษาไทย (Segoe UI / Leelawadee UI)"),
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
                            .child(
                                "ทดสอบภาษาไทย: ก็แค่ลองน้ำปั่นแก้วนี้ อร่อยดีนะ อยู่ที่ชั้น 2 สระบนล่างและวรรณยุกต์ต้องไม่ลอย",
                            ),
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
                            .child(
                                "ลาบ — LINE สำหรับ Windows พร้อมใช้งานแล้วบน GPUI + DirectX 11",
                            ),
                    )
                    .child(
                        div()
                            .self_center()
                            .mt(px(8.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().size(px(8.0)).rounded_full().bg(theme.pin))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.mention)
                                    .child("@mention"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.bookmark)
                                    .child("บุ๊กมาร์ก"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.oa_verified)
                                    .child("OA Verified"),
                            ),
                    ),
            )
    }
}

impl Render for LaabApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme();
        let fallbacks = FontFallbacks::from_fonts(vec!["Leelawadee UI".to_string()]);

        let mut root = div()
            .id("laab-root")
            .size_full()
            .flex()
            .flex_row()
            .overflow_hidden()
            .bg(theme.chat)
            .text_color(theme.primary)
            .font_family("Segoe UI");
        root.text_style().font_fallbacks = Some(fallbacks);

        root.child(self.render_rail(theme, cx))
            .child(div().w(px(1.0)).h_full().flex_shrink_0().bg(theme.separator))
            .child(self.render_chat_list_placeholder(theme))
            .child(div().w(px(1.0)).h_full().flex_shrink_0().bg(theme.separator))
            .child(self.render_chat_view_placeholder(theme, cx))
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
