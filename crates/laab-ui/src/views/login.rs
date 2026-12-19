//! Sign-in view with native GPU-drawn QR code and email/phone + password tabs.

use gpui::{
    Bounds, Context, FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyDownEvent,
    ParentElement, StatefulInteractiveElement, Styled, Window, canvas, div, fill, point, px,
    rgb, size,
};
use laab_core::model::Session;
use laab_core::service::LaabService;
use qrcode::{Color, EcLevel, QrCode};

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

/// Focused field within the email/phone login form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LoginField {
    #[default]
    Identifier,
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

/// Masks a password string with `*` characters, preserving char count.
pub fn mask_password(password: &str) -> String {
    password.chars().map(|_| '*').collect()
}

/// Stateful login view rendered whenever the user is not signed in.
pub struct LoginView {
    service: LaabService,
    bridge: TokioBridge,
    pub session: Session,
    pub method: LoginMethod,
    pub active_field: LoginField,
    pub identifier: String,
    pub password: String,
    pub sending: bool,
    pub error: Option<String>,
    qr_cache: Option<(String, QrMatrix)>,
    root_focus: FocusHandle,
}

impl LoginView {
    pub fn new(
        service: LaabService,
        bridge: TokioBridge,
        session: Session,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            service,
            bridge,
            session,
            method: LoginMethod::Qr,
            active_field: LoginField::Identifier,
            identifier: String::new(),
            password: String::new(),
            sending: false,
            error: None,
            qr_cache: None,
            root_focus: cx.focus_handle(),
        };
        view.sync_qr_cache();
        view
    }

    /// Updates the session snapshot pushed from `LaabApp`.
    pub fn set_session(&mut self, session: Session, cx: &mut Context<Self>) {
        self.session = session;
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

    fn start_qr_login(&mut self, cx: &mut Context<Self>) {
        if self.sending {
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
        let id = self.identifier.trim().to_string();
        let pw = self.password.clone();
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
        matches!(self.session.state.as_str(), "starting" | "logging_in")
    }

    fn active_buffer_mut(&mut self) -> &mut String {
        match self.active_field {
            LoginField::Identifier => &mut self.identifier,
            LoginField::Password => &mut self.password,
        }
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.method != LoginMethod::Password
            || self.session.qr_url.is_some()
            || self.session.pin.is_some()
        {
            return;
        }

        let ks = &event.keystroke;
        match ks.key.as_str() {
            "tab" => {
                self.active_field = match self.active_field {
                    LoginField::Identifier => LoginField::Password,
                    LoginField::Password => LoginField::Identifier,
                };
                cx.notify();
            }
            "enter" => {
                if self.active_field == LoginField::Identifier && self.password.is_empty() {
                    self.active_field = LoginField::Password;
                    cx.notify();
                } else {
                    self.submit_password(cx);
                }
            }
            "backspace" => {
                self.active_buffer_mut().pop();
                cx.notify();
            }
            "escape" => {
                self.active_buffer_mut().clear();
                cx.notify();
            }
            "v" if ks.modifiers.control || ks.modifiers.platform => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    let sanitized: String = text.chars().filter(|c| *c != '\r' && *c != '\n').collect();
                    self.active_buffer_mut().push_str(&sanitized);
                    self.error = None;
                    cx.notify();
                }
            }
            _ => {
                if ks.modifiers.control || ks.modifiers.platform || ks.modifiers.alt {
                    return;
                }
                if let Some(ch) = ks.key_char.as_deref()
                    && !ch.chars().any(char::is_control)
                {
                    self.active_buffer_mut().push_str(ch);
                    self.error = None;
                    cx.notify();
                }
            }
        }
    }

    fn render_tabs(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let qr_active = self.method == LoginMethod::Qr;
        div()
            .p(px(3.0))
            .rounded(px(10.0))
            .bg(theme.field)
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
                        theme.secondary
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.method = LoginMethod::Qr;
                        this.error = None;
                        cx.notify();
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
                        theme.secondary
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.method = LoginMethod::Password;
                        this.error = None;
                        window.focus(&this.root_focus, cx);
                        cx.notify();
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

    fn render_password_form(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.is_busy() || self.sending;
        let can_submit = !busy && !self.identifier.trim().is_empty() && !self.password.is_empty();
        let id_focused = self.active_field == LoginField::Identifier;
        let pw_focused = self.active_field == LoginField::Password;

        let id_display = if self.identifier.is_empty() {
            "อีเมล หรือเบอร์โทร (+66…)".to_string()
        } else {
            self.identifier.clone()
        };
        let pw_display = if self.password.is_empty() {
            "รหัสผ่าน".to_string()
        } else {
            mask_password(&self.password)
        };

        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.0))
            .child(
                div()
                    .id("login-input-identifier")
                    .w(px(272.0))
                    .h(px(40.0))
                    .px(px(12.0))
                    .rounded(px(8.0))
                    .bg(theme.field)
                    .border_1()
                    .border_color(if id_focused {
                        theme.line_green
                    } else {
                        theme.separator
                    })
                    .cursor_text()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .text_size(px(14.0))
                    .text_color(if self.identifier.is_empty() {
                        theme.secondary
                    } else {
                        theme.primary
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.active_field = LoginField::Identifier;
                        window.focus(&this.root_focus, cx);
                        cx.notify();
                    }))
                    .child(id_display),
            )
            .child(
                div()
                    .id("login-input-password")
                    .w(px(272.0))
                    .h(px(40.0))
                    .px(px(12.0))
                    .rounded(px(8.0))
                    .bg(theme.field)
                    .border_1()
                    .border_color(if pw_focused {
                        theme.line_green
                    } else {
                        theme.separator
                    })
                    .cursor_text()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .text_size(px(14.0))
                    .text_color(if self.password.is_empty() {
                        theme.secondary
                    } else {
                        theme.primary
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.active_field = LoginField::Password;
                        window.focus(&this.root_focus, cx);
                        cx.notify();
                    }))
                    .child(pw_display),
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
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let busy = self.is_busy() || self.sending;
        let has_pin = self.session.pin.is_some();
        let has_qr = self.qr_cache.is_some();
        let mode_icon = match theme.mode {
            ThemeMode::Light => "☾",
            ThemeMode::Dark => "☀",
        };

        let mut root = div()
            .id("login-view-root")
            .track_focus(&self.root_focus)
            .relative()
            .size_full()
            .bg(theme.chat)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px(px(32.0))
            .gap(px(14.0))
            .on_key_down(cx.listener(Self::handle_key_down));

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
                .text_size(px(16.0))
                .text_color(theme.primary)
                .hover(|h| h.bg(theme.row_hover))
                .on_click(move |_, window, cx| {
                    on_toggle_theme(window, cx);
                })
                .child(mode_icon),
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

        // Tabs when neither QR nor PIN confirmation is active
        if !has_qr && !has_pin {
            root = root.child(self.render_tabs(theme, cx));
        }

        // Body state machine: PIN > QR matrix > QR button / Password form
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
        } else if let Some((_, matrix)) = self.qr_cache.clone() {
            root = root.child(
                div()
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
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(theme.secondary)
                            .child("เปิด LINE บนโทรศัพท์ แล้วสแกน QR Code นี้"),
                    )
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
                                this.start_qr_login(cx);
                            }))
                            .child("รีเฟรช QR Code"),
                    ),
            );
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
                        this.start_qr_login(cx);
                    }))
                    .child(if busy {
                        "กำลังเตรียม QR Code…"
                    } else {
                        "เข้าสู่ระบบด้วย QR Code"
                    }),
            );
        } else {
            root = root.child(self.render_password_form(theme, cx));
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
    fn mask_password_preserves_char_count() {
        assert_eq!(mask_password(""), "");
        assert_eq!(mask_password("abc123"), "******");
        assert_eq!(mask_password("รหัส"), "****");
    }
}
