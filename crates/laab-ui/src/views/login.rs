//! Sign-in view with native GPU-drawn QR code and email/phone + password tabs.

use gpui::{
    AppContext, Bounds, Context, Entity, Focusable, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, StatefulInteractiveElement, Styled, Window, canvas, div, fill,
    point, px, rgb, size,
};
use laab_core::model::Session;
use laab_core::service::LaabService;
use qrcode::{Color, EcLevel, QrCode};

use crate::components::icons::{IconName, icon};
use crate::components::text_input::{TextInput, TextInputEvent};
use crate::runtime::TokioBridge;
use crate::theme::{Theme, ThemeMode};

/// Size of the rendered QR canvas in logical pixels.
const QR_SIZE_PX: f32 = 220.0;
/// Quiet-zone border around the QR code, in modules.
const QR_QUIET_MODULES: usize = 2;

/// Active login tab in [`LoginView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LoginMethod {
    #[default]
    Qr,
    Password,
}

/// Pure-Rust QR module matrix ready for GPUI canvas rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrMatrix {
    /// Total width/height in modules, including quiet zone on both sides.
    pub dim: usize,
    /// Row-major module grid (`true` = dark module).
    pub modules: Vec<bool>,
}

impl QrMatrix {
    /// Encodes `data` as a QR matrix using error-correction level M.
    pub fn encode(data: &str) -> Result<Self, qrcode::types::QrError> {
        let code = QrCode::with_error_correction_level(data.as_bytes(), EcLevel::M)?;
        let inner = code.width();
        let dim = inner + QR_QUIET_MODULES * 2;
        let mut modules = vec![false; dim * dim];
        for y in 0..inner {
            for x in 0..inner {
                if code[(x, y)] == Color::Dark {
                    modules[(y + QR_QUIET_MODULES) * dim + (x + QR_QUIET_MODULES)] = true;
                }
            }
        }
        Ok(Self { dim, modules })
    }
}

/// Returns `true` when the session is authenticated (or running in demo mode).
pub fn is_authenticated_state(state: &str) -> bool {
    matches!(state, "signed_in" | "demo")
}

/// Returns `true` when the QR scan hint below the code is not redundant with `status`.
pub fn should_show_qr_hint(status: &str) -> bool {
    !status.contains("สแกน QR")
}

/// Returns `true` when login controls should block starting a new attempt.
/// Waiting for the user to scan a displayed QR code does not lock out refreshing
/// the QR code or switching to password sign-in.
pub fn is_login_busy(session: &Session, method: LoginMethod, sending: bool) -> bool {
    if sending {
        return true;
    }
    match session.state.as_str() {
        "starting" => true,
        "logging_in" => {
            if method == LoginMethod::Password {
                session.qr_url.is_none()
            } else {
                session.qr_url.is_none() && session.pin.is_none()
            }
        }
        _ => false,
    }
}

/// Stateful login view rendered whenever the user is not signed in.
pub struct LoginView {
    service: LaabService,
    bridge: TokioBridge,
    pub session: Session,
    pub method: LoginMethod,
    pub sending: bool,
    pub error: Option<String>,
    qr_cache: Option<(String, QrMatrix)>,
    identifier_input: Entity<TextInput>,
    password_input: Entity<TextInput>,
}

impl LoginView {
    pub fn new(
        service: LaabService,
        bridge: TokioBridge,
        session: Session,
        cx: &mut Context<Self>,
    ) -> Self {
        let identifier_input = cx.new(|cx| {
            TextInput::new(cx)
                .with_placeholder("อีเมล หรือเบอร์โทร (+66…)")
                .with_font_size(14.0)
                .with_line_height(20.0)
                .with_padding(12.0, 9.0)
        });
        let password_input = cx.new(|cx| {
            TextInput::new(cx)
                .with_placeholder("รหัสผ่าน")
                .with_password(true)
                .with_font_size(14.0)
                .with_line_height(20.0)
                .with_padding(12.0, 9.0)
        });

        cx.subscribe(&identifier_input, |this, _, event: &TextInputEvent, cx| match event {
            TextInputEvent::Changed(_) => {
                if this.error.is_some() {
                    this.error = None;
                    cx.notify();
                }
            }
            TextInputEvent::Submit(_) => {
                this.submit_password(cx);
            }
            TextInputEvent::ArrowUp | TextInputEvent::ArrowDown => {}
        })
        .detach();

        cx.subscribe(&password_input, |this, _, event: &TextInputEvent, cx| match event {
            TextInputEvent::Changed(_) => {
                if this.error.is_some() {
                    this.error = None;
                    cx.notify();
                }
            }
            TextInputEvent::Submit(_) => {
                this.submit_password(cx);
            }
            TextInputEvent::ArrowUp | TextInputEvent::ArrowDown => {}
        })
        .detach();

        let mut view = Self {
            service,
            bridge,
            session,
            method: LoginMethod::Qr,
            sending: false,
            error: None,
            qr_cache: None,
            identifier_input,
            password_input,
        };
        view.sync_qr_cache();
        view
    }

    /// Updates the session snapshot pushed from `LaabApp`.
    pub fn set_session(&mut self, session: Session, cx: &mut Context<Self>) {
        let was_authed = is_authenticated_state(&self.session.state);
        let now_authed = is_authenticated_state(&session.state);
        self.session = session;
        if now_authed || was_authed {
            self.password_input.update(cx, |inp, cx| {
                inp.clear_silent(cx);
            });
            if now_authed {
                self.error = None;
            }
        }
        self.sync_qr_cache();
        cx.notify();
    }

    fn sync_qr_cache(&mut self) {
        let Some(url) = self.session.qr_url.as_deref() else {
            self.qr_cache = None;
            return;
        };
        if self.qr_cache.as_ref().map(|(u, _)| u.as_str()) == Some(url) {
            return;
        }
        match QrMatrix::encode(url) {
            Ok(matrix) => {
                self.qr_cache = Some((url.to_string(), matrix));
            }
            Err(err) => {
                tracing::warn!("failed to encode QR matrix: {err}");
                self.error = Some(format!("สร้าง QR Code ไม่สำเร็จ: {err}"));
                self.qr_cache = None;
            }
        }
    }

    fn switch_method(&mut self, method: LoginMethod, cx: &mut Context<Self>) {
        if self.method == LoginMethod::Password && method != LoginMethod::Password {
            self.password_input.update(cx, |inp, cx| {
                inp.clear_silent(cx);
            });
        }
        if self.method != method
            && self.session.state == "logging_in"
            && self.session.pin.is_none()
        {
            self.service.cancel_login();
        }
        self.method = method;
        self.error = None;
        cx.notify();
    }

    fn start_qr_login(&mut self, force_refresh: bool, cx: &mut Context<Self>) {
        if self.sending || (!force_refresh && self.is_busy()) {
            return;
        }
        self.error = None;
        self.sending = true;
        cx.notify();

        let service = self.service.clone();
        let bridge = self.bridge.clone();
        cx.spawn(async move |this, cx| {
            let result = bridge
                .spawn(async move { service.login_qr().await })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                view.sending = false;
                if let Err(err) = result {
                    view.error = Some(err.to_string());
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn submit_password(&mut self, cx: &mut Context<Self>) {
        let id = self.identifier_input.read(cx).text().trim().to_string();
        let pw = self.password_input.read(cx).text().to_string();
        if id.is_empty() || pw.is_empty() {
            self.error = Some("กรุณากรอกอีเมล/เบอร์โทร และรหัสผ่าน".into());
            cx.notify();
            return;
        }
        if self.sending || self.is_busy() {
            return;
        }
        self.error = None;
        self.sending = true;
        cx.notify();

        let service = self.service.clone();
        let bridge = self.bridge.clone();
        cx.spawn(async move |this, cx| {
            let result = bridge
                .spawn(async move { service.login_email(id, pw).await })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                view.sending = false;
                if let Err(err) = result {
                    view.error = Some(err.to_string());
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn is_busy(&self) -> bool {
        is_login_busy(&self.session, self.method, self.sending)
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.method != LoginMethod::Password || self.session.pin.is_some() {
            return;
        }
        if event.keystroke.key == "tab" {
            let id_handle = self.identifier_input.focus_handle(cx);
            let pw_handle = self.password_input.focus_handle(cx);
            if id_handle.is_focused(window) {
                window.focus(&pw_handle, cx);
            } else {
                window.focus(&id_handle, cx);
            }
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn render_tabs(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let qr_active = self.method == LoginMethod::Qr;
        let inactive_color = match theme.mode {
            ThemeMode::Dark => rgb(0xb8babd).into(),
            ThemeMode::Light => theme.secondary,
        };
        div()
            .p(px(3.0))
            .rounded(px(10.0))
            .bg(theme.rail)
            .flex()
            .flex_row()
            .gap(px(4.0))
            .child(
                div()
                    .id("login-tab-qr")
                    .w(px(132.0))
                    .h(px(32.0))
                    .rounded(px(8.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.0))
                    .font_weight(if qr_active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .bg(if qr_active {
                        theme.popover
                    } else {
                        gpui::hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .text_color(if qr_active {
                        theme.primary
                    } else {
                        inactive_color
                    })
                    .hover(|h| h.text_color(theme.primary))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.switch_method(LoginMethod::Qr, cx);
                    }))
                    .child("QR Code"),
            )
            .child(
                div()
                    .id("login-tab-password")
                    .w(px(132.0))
                    .h(px(32.0))
                    .rounded(px(8.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.0))
                    .font_weight(if !qr_active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .bg(if !qr_active {
                        theme.popover
                    } else {
                        gpui::hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .text_color(if !qr_active {
                        theme.primary
                    } else {
                        inactive_color
                    })
                    .hover(|h| h.text_color(theme.primary))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.switch_method(LoginMethod::Password, cx);
                        let handle = this.identifier_input.focus_handle(cx);
                        window.focus(&handle, cx);
                    }))
                    .child("อีเมล / เบอร์โทร"),
            )
    }

    fn render_qr_canvas(matrix: QrMatrix) -> impl IntoElement {
        canvas(
            move |_, _, _| (),
            move |bounds: Bounds<gpui::Pixels>, _, window, _| {
                // Solid white background behind the entire QR code + quiet zone.
                window.paint_quad(fill(bounds, rgb(0xffffff)));
                let dim = matrix.dim as f32;
                let cell_w = bounds.size.width / dim;
                let cell_h = bounds.size.height / dim;
                let dark = rgb(0x111111);

                for y in 0..matrix.dim {
                    for x in 0..matrix.dim {
                        if !matrix.modules[y * matrix.dim + x] {
                            continue;
                        }
                        let x0 = bounds.origin.x + cell_w * x as f32;
                        let y0 = bounds.origin.y + cell_h * y as f32;
                        // Slightly round up cell size by 0.25px to prevent hairline seams on fractional DPI.
                        let rect = Bounds::new(
                            point(x0, y0),
                            size(cell_w + px(0.25), cell_h + px(0.25)),
                        );
                        window.paint_quad(fill(rect, dark));
                    }
                }
            },
        )
        .size(px(QR_SIZE_PX))
    }

    fn render_password_form(
        &self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let busy = self.is_busy();
        let has_id = !self.identifier_input.read(cx).text().trim().is_empty();
        let has_pw = !self.password_input.read(cx).is_empty();
        let can_submit = !busy && has_id && has_pw;

        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.0))
            .child(
                div().id("login-input-identifier").w(px(272.0)).child(
                    self.identifier_input.update(cx, |inp, cx| {
                        inp.render_themed(theme, window, cx).into_any_element()
                    }),
                ),
            )
            .child(
                div().id("login-input-password").w(px(272.0)).child(
                    self.password_input.update(cx, |inp, cx| {
                        inp.render_themed(theme, window, cx).into_any_element()
                    }),
                ),
            )
            .child(
                div()
                    .id("login-submit-password")
                    .mt(px(4.0))
                    .w(px(272.0))
                    .h(px(40.0))
                    .rounded(px(8.0))
                    .bg(theme.line_green)
                    .opacity(if can_submit { 1.0 } else { 0.5 })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xffffff))
                    .hover(|h| if can_submit { h.opacity(0.92) } else { h })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.submit_password(cx);
                    }))
                    .child(if busy {
                        "กำลังเข้าสู่ระบบ…"
                    } else {
                        "เข้าสู่ระบบ"
                    }),
            )
            .child(
                div()
                    .max_w(px(272.0))
                    .text_size(px(11.0))
                    .text_color(theme.secondary)
                    .text_center()
                    .child(
                        "ใช้แบบ LINE for Windows จะทำให้ LINE บน Windows ที่ล็อกอินอยู่ถูกออกจากระบบ (LINE for Mac ไม่กระทบ)",
                    ),
            )
    }

    /// Renders the full-window sign-in experience for the given theme.
    pub fn render_themed(
        &mut self,
        theme: Theme,
        on_toggle_theme: impl Fn(&mut Window, &mut gpui::App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let busy = self.is_busy();
        let has_pin = self.session.pin.is_some();
        let has_qr = self.qr_cache.is_some();
        let mode_icon = match theme.mode {
            ThemeMode::Light => IconName::Moon,
            ThemeMode::Dark => IconName::Sun,
        };

        let mut root = div()
            .id("login-view-root")
            .relative()
            .size_full()
            .bg(theme.chat)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px(px(32.0))
            .gap(px(14.0))
            .capture_key_down(cx.listener(Self::handle_key_down));

        // Top-right theme switcher
        root = root.child(
            div()
                .id("login-theme-toggle")
                .absolute()
                .top(px(16.0))
                .right(px(16.0))
                .size(px(36.0))
                .rounded(px(8.0))
                .bg(theme.subtle_accent())
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .hover(|h| h.bg(theme.row_hover))
                .on_click(move |_, window, cx| {
                    on_toggle_theme(window, cx);
                })
                .child(icon(mode_icon, 18.0, theme.primary)),
        );

        // Brand emblem + title + status
        root = root
            .child(
                div()
                    .size(px(56.0))
                    .rounded(px(16.0))
                    .bg(theme.line_green)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(0xffffff))
                    .text_size(px(28.0))
                    .font_weight(FontWeight::BOLD)
                    .child("ล"),
            )
            .child(
                div()
                    .text_size(px(22.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.primary)
                    .child("เข้าสู่ระบบ LINE"),
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(theme.secondary)
                    .child(if self.session.status.is_empty() {
                        "เลือกวิธีเข้าสู่ระบบด้านล่าง".to_string()
                    } else {
                        self.session.status.clone()
                    }),
            );

        // Error banner if any
        if let Some(err) = &self.error {
            root = root.child(
                div()
                    .max_w(px(360.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .bg(gpui::hsla(0.98, 0.90, 0.55, 0.14))
                    .border_1()
                    .border_color(theme.badge_red)
                    .text_size(px(12.0))
                    .text_color(theme.badge_red)
                    .child(err.clone()),
            );
        }

        // Tabs when PIN confirmation is not active
        if !has_pin && (!has_qr || self.method == LoginMethod::Password) {
            root = root.child(self.render_tabs(theme, cx));
        }

        // Body state machine: PIN > QR matrix (when QR tab active) > QR button / Password form
        if let Some(pin) = self.session.pin.clone() {
            root = root.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .px(px(24.0))
                            .py(px(12.0))
                            .rounded(px(12.0))
                            .bg(theme.field)
                            .border_1()
                            .border_color(theme.separator)
                            .text_size(px(32.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.primary)
                            .child(pin),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(theme.secondary)
                            .child("ใส่รหัส 6 หลักนี้ในแอป LINE บนโทรศัพท์"),
                    ),
            );
        } else if self.method == LoginMethod::Qr
            && let Some((_, matrix)) = self.qr_cache.clone()
        {
            let mut qr_col = div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .p(px(12.0))
                        .rounded(px(16.0))
                        .bg(rgb(0xffffff))
                        .shadow_md()
                        .child(Self::render_qr_canvas(matrix)),
                );

            if should_show_qr_hint(&self.session.status) {
                qr_col = qr_col.child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme.secondary)
                        .child("เปิด LINE บนโทรศัพท์ แล้วสแกน QR Code นี้"),
                );
            }

            qr_col = qr_col.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .id("login-refresh-qr")
                            .px(px(16.0))
                            .py(px(8.0))
                            .rounded(px(8.0))
                            .bg(theme.field)
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.primary)
                            .hover(|h| h.bg(theme.row_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.start_qr_login(true, cx);
                            }))
                            .child("รีเฟรช QR Code"),
                    )
                    .child(
                        div()
                            .id("login-switch-password")
                            .px(px(12.0))
                            .py(px(8.0))
                            .rounded(px(8.0))
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .text_color(theme.secondary)
                            .hover(|h| h.bg(theme.row_hover).text_color(theme.primary))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.switch_method(LoginMethod::Password, cx);
                                let handle = this.identifier_input.focus_handle(cx);
                                window.focus(&handle, cx);
                            }))
                            .child("ใช้อีเมล / เบอร์โทร"),
                    ),
            );
            root = root.child(qr_col);
        } else if self.method == LoginMethod::Qr {
            root = root.child(
                div()
                    .id("login-start-qr")
                    .w(px(260.0))
                    .h(px(44.0))
                    .rounded(px(8.0))
                    .bg(theme.line_green)
                    .opacity(if busy { 0.6 } else { 1.0 })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xffffff))
                    .hover(|h| if !busy { h.opacity(0.92) } else { h })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.start_qr_login(false, cx);
                    }))
                    .child(if busy {
                        "กำลังเตรียม QR Code…"
                    } else {
                        "เข้าสู่ระบบด้วย QR Code"
                    }),
            );
        } else {
            root = root.child(self.render_password_form(theme, window, cx));
        }

        // Unofficial client disclaimer matching LoginView.tsx
        root = root.child(
            div()
                .mt(px(18.0))
                .max_w(px(380.0))
                .text_size(px(11.0))
                .text_color(theme.secondary)
                .text_center()
                .child(
                    "ไคลเอนต์นี้ใช้ line-rs (LINEJS เวอร์ชัน Rust) ซึ่งไม่ใช่ของ LINE อย่างเป็นทางการ การใช้งานอาจขัดกับเงื่อนไขบริการของ LINE",
                ),
        );

        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_matrix_encodes_valid_url_with_quiet_zone() {
        let matrix = QrMatrix::encode("https://line.me/R/au/q/test-token-123").unwrap();
        assert!(matrix.dim >= 21 + QR_QUIET_MODULES * 2);
        assert_eq!(matrix.modules.len(), matrix.dim * matrix.dim);
        // Quiet-zone border cells must all be light (false).
        for x in 0..matrix.dim {
            assert!(!matrix.modules[x]);
            assert!(!matrix.modules[(matrix.dim - 1) * matrix.dim + x]);
        }
        // Payload area must contain dark modules.
        assert!(matrix.modules.iter().any(|&dark| dark));
    }

    #[test]
    fn is_authenticated_state_matches_core_states() {
        assert!(is_authenticated_state("signed_in"));
        assert!(is_authenticated_state("demo"));
        assert!(!is_authenticated_state("starting"));
        assert!(!is_authenticated_state("signed_out"));
        assert!(!is_authenticated_state("logging_in"));
        assert!(!is_authenticated_state(""));
    }

    #[test]
    fn should_show_qr_hint_avoids_duplicate_scan_status() {
        assert!(!should_show_qr_hint("เปิด LINE บนโทรศัพท์ แล้วสแกน QR นี้"));
        assert!(should_show_qr_hint("ยังไม่ได้เข้าสู่ระบบ"));
        assert!(should_show_qr_hint(""));
    }

    #[test]
    fn is_login_busy_does_not_lock_out_qr_refresh_or_password_tab() {
        let mut s = Session {
            state: "starting".into(),
            ..Default::default()
        };
        assert!(is_login_busy(&s, LoginMethod::Qr, false));
        assert!(is_login_busy(&s, LoginMethod::Password, false));

        s.state = "signed_out".into();
        assert!(!is_login_busy(&s, LoginMethod::Qr, false));
        assert!(is_login_busy(&s, LoginMethod::Qr, true));

        // Fetching QR (no qr_url yet) is busy on both tabs.
        s.state = "logging_in".into();
        assert!(is_login_busy(&s, LoginMethod::Qr, false));
        assert!(is_login_busy(&s, LoginMethod::Password, false));

        // Once QR URL is displayed, refresh and password submission are allowed.
        s.qr_url = Some("https://line.me/R/au/q/abc".into());
        assert!(!is_login_busy(&s, LoginMethod::Qr, false));
        assert!(!is_login_busy(&s, LoginMethod::Password, false));
    }
}
