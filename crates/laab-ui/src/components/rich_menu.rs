//! Official Account (OA) rich menu popover anchored above the composer bar.
//!
//! Mirrors `desktop/src/components/RichMenu.tsx` and fetches menu definitions
//! via `laab_core::richmenu::demo()` (demo mode) or `getBuddyChatBarV2` (live).

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{
    AnyElement, App, ClipboardItem, Context, EventEmitter, FontWeight, ImageSource,
    InteractiveElement, IntoElement, ObjectFit, ParentElement, RenderImage,
    StatefulInteractiveElement, Styled, StyledImage, Window, div, hsla, img,
    prelude::FluentBuilder, px, rgb,
};
use laab_core::richmenu::{RichMenu, RichMenuAction};
use laab_core::service::LaabService;

use crate::image_cache;
use crate::runtime::TokioBridge;
use crate::theme::Theme;

/// Events emitted by [`RichMenuView`] up to [`crate::views::chat_view::ChatView`].
#[derive(Debug, Clone)]
pub enum RichMenuEvent {
    Notice(String),
}

/// Decodes a `data:<mime>;base64,<payload>` URL into raw bytes without extra deps.
pub fn decode_data_url_base64(url: &str) -> Option<Vec<u8>> {
    let rest = url.strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    if !meta.ends_with(";base64") {
        return None;
    }
    decode_base64(payload)
}

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !matches!(b, b' ' | b'\n' | b'\r' | b'\t'))
        .collect();
    if clean.is_empty() || !clean.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    for chunk in clean.as_chunks::<4>().0 {
        let a = b64_val(chunk[0])?;
        let b = b64_val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = b64_val(chunk[2])?;
            out.push(((b & 0x0f) << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = b64_val(chunk[3])?;
                out.push(((c & 0x03) << 6) | d);
            }
        }
    }
    Some(out)
}

/// Computes popover `(width, height)` clamped to `max_w` and `40%` of viewport height.
pub fn menu_popover_size(menu_w: f64, menu_h: f64, viewport_w: f32, viewport_h: f32) -> (f32, f32) {
    if menu_w <= 0.0 || menu_h <= 0.0 {
        return (320.0, 180.0);
    }
    let aspect = (menu_w / menu_h) as f32;
    let max_h = (viewport_h * 0.40).clamp(120.0, 340.0);
    let max_w = (viewport_w - 64.0).clamp(240.0, 640.0);
    let mut h = max_h;
    let mut w = h * aspect;
    if w > max_w {
        w = max_w;
        h = (w / aspect).max(80.0);
    }
    (w, h)
}

/// Fetches the rich menu for `chat_id` via [`LaabService::rich_menu`].
pub async fn load_rich_menu(service: &LaabService, chat_id: &str) -> Option<RichMenu> {
    service.rich_menu(chat_id).await.ok().flatten()
}

/// Stateful controller + renderer for an OA chat's rich menu chip & popover.
pub struct RichMenuView {
    service: LaabService,
    bridge: TokioBridge,
    chat_id: Option<String>,
    menu: Option<RichMenu>,
    scene_name: String,
    open: bool,
    decoded_data_urls: HashMap<String, Arc<RenderImage>>,
    request_seq: u64,
}

impl EventEmitter<RichMenuEvent> for RichMenuView {}

impl RichMenuView {
    pub fn new(service: LaabService, bridge: TokioBridge, _cx: &mut Context<Self>) -> Self {
        Self {
            service,
            bridge,
            chat_id: None,
            menu: None,
            scene_name: String::new(),
            open: false,
            decoded_data_urls: HashMap::new(),
            request_seq: 0,
        }
    }

    #[allow(dead_code)]
    pub fn has_menu(&self) -> bool {
        self.menu.is_some()
    }

    #[allow(dead_code)]
    pub fn is_open(&self) -> bool {
        self.open && self.menu.is_some()
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.open = false;
            cx.notify();
        }
    }

    pub fn set_chat(&mut self, chat_id: Option<String>, is_bot: bool, cx: &mut Context<Self>) {
        if self.chat_id == chat_id {
            return;
        }
        self.request_seq = self.request_seq.wrapping_add(1);
        let seq = self.request_seq;
        self.chat_id = chat_id.clone();
        self.menu = None;
        self.scene_name.clear();
        self.open = false;
        self.decoded_data_urls.clear();

        let Some(cid) = chat_id.filter(|_| is_bot) else {
            cx.notify();
            return;
        };

        let service = self.service.clone();
        let bridge = self.bridge.clone();
        let svg_renderer = cx.svg_renderer();
        cx.spawn(async move |this, cx| {
            let loaded = bridge
                .spawn(async move {
                    let menu = load_rich_menu(&service, &cid).await?;
                    let mut decoded = HashMap::new();
                    for scene in menu.scenes.values() {
                        for img_item in &scene.images {
                            if img_item.url.starts_with("data:")
                                && !decoded.contains_key(&img_item.url)
                                && let Some(bytes) = decode_data_url_base64(&img_item.url)
                                && let Ok(ri) =
                                    image_cache::decode_to_render_image(bytes, &svg_renderer)
                            {
                                decoded.insert(img_item.url.clone(), ri);
                            }
                        }
                    }
                    Some((menu, decoded))
                })
                .await
                .ok()
                .flatten();

            let _ = this.update(cx, |view, cx| {
                if view.request_seq != seq {
                    return;
                }
                if let Some((menu, decoded)) = loaded {
                    view.scene_name = menu.initial_scene.clone();
                    view.menu = Some(menu);
                    view.decoded_data_urls = decoded;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn perform_action(&mut self, action: RichMenuAction, cx: &mut Context<Self>) {
        let Some(chat_id) = self.chat_id.clone() else {
            return;
        };
        match action.kind.as_str() {
            "transition" => {
                if let Some(next) = action.scene
                    && self
                        .menu
                        .as_ref()
                        .is_some_and(|m| m.scenes.contains_key(&next))
                {
                    self.scene_name = next;
                    cx.notify();
                    return;
                }
                self.open = false;
                cx.notify();
            }
            "sendMessage" => {
                self.open = false;
                cx.notify();
                if let Some(text) = action.text {
                    let service = self.service.clone();
                    let bridge = self.bridge.clone();
                    cx.spawn(async move |this, cx| {
                        let res = bridge
                            .spawn(async move {
                                service
                                    .send_text(&chat_id, &text, vec![], None, None, false)
                                    .await
                            })
                            .await
                            .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                            .and_then(|r| r);
                        if let Err(err) = res {
                            tracing::warn!("rich menu sendMessage failed: {err:#}");
                            let _ = this.update(cx, |_, cx| {
                                cx.emit(RichMenuEvent::Notice(format!(
                                    "ส่งข้อความไม่สำเร็จ: {err}"
                                )));
                            });
                        }
                    })
                    .detach();
                }
            }
            "clipboard" => {
                self.open = false;
                if let Some(text) = action.clipboard_text {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    cx.emit(RichMenuEvent::Notice("คัดลอกแล้ว".into()));
                }
                cx.notify();
            }
            "postback" => {
                self.open = false;
                let label = action.label.unwrap_or_else(|| "Postback".into());
                if let Some(data) = action.data.filter(|d| !d.is_empty()) {
                    let service = self.service.clone();
                    let bridge = self.bridge.clone();
                    cx.spawn(async move |this, cx| {
                        let res = bridge
                            .spawn(async move {
                                service.send_postback(&chat_id, None, &data, None).await
                            })
                            .await
                            .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                            .and_then(|r| r);
                        let notice = match res {
                            Ok(()) => format!("ส่งคำสั่งเมนู \"{label}\" แล้ว"),
                            Err(err) => {
                                tracing::warn!("rich menu postback failed: {err:#}");
                                format!("ส่งคำสั่งเมนูไม่สำเร็จ: {err}")
                            }
                        };
                        let _ = this.update(cx, |_, cx| {
                            cx.emit(RichMenuEvent::Notice(notice));
                        });
                    })
                    .detach();
                } else {
                    cx.emit(RichMenuEvent::Notice(format!(
                        "ปุ่มเมนู \"{label}\" ไม่มีข้อมูลคำสั่ง"
                    )));
                }
                cx.notify();
            }
            _ => {
                self.open = false;
                if let Some(uri) = action.uri {
                    if crate::liff_window::is_allowed_open_url(&uri) {
                        crate::liff_window::open_url(&uri, Some(chat_id), cx);
                        cx.emit(RichMenuEvent::Notice(format!("เปิดลิงก์: {uri}")));
                    } else {
                        tracing::warn!("rich menu blocked unsafe uri: {uri}");
                        cx.emit(RichMenuEvent::Notice("ลิงก์นี้ไม่ปลอดภัยจึงไม่ได้เปิด".into()));
                    }
                } else {
                    cx.emit(RichMenuEvent::Notice(format!(
                        "ยังไม่รองรับปุ่มเมนูแบบ {}",
                        if action.kind.is_empty() {
                            "?"
                        } else {
                            &action.kind
                        }
                    )));
                }
                cx.notify();
            }
        }
    }

    fn resolve_image(&self, url: &str, cx: &mut App) -> Option<Arc<RenderImage>> {
        if let Some(ri) = self.decoded_data_urls.get(url) {
            return Some(ri.clone());
        }
        image_cache::get_remote_url(url, cx)
    }

    /// Renders the compact toolbar toggle chip (`เมนู`).
    pub fn render_chip(&self, theme: Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let open = self.open;
        let mut active_bg = theme.line_green;
        active_bg.a = 0.16;

        Some(
            div()
                .id("rich-menu-chip")
                .h(px(28.0))
                .px(px(12.0))
                .rounded_full()
                .cursor_pointer()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .bg(if open { active_bg } else { theme.field })
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if open {
                    theme.line_green
                } else {
                    theme.primary
                })
                .hover(|s| s.opacity(0.9))
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.open = !this.open;
                    cx.notify();
                }))
                .child(div().text_size(px(12.0)).child("⊞"))
                .child(menu.label.clone())
                .into_any_element(),
        )
    }

    /// Renders the floating rich menu popover above the composer when open.
    pub fn render_popover(
        &self,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.open {
            return None;
        }
        let menu = self.menu.as_ref()?;
        let scene = menu
            .scenes
            .get(&self.scene_name)
            .or_else(|| menu.scenes.get(&menu.initial_scene))?;

        let viewport = window.viewport_size();
        let (pw, ph) = menu_popover_size(
            menu.width,
            menu.height,
            viewport.width.into(),
            viewport.height.into(),
        );
        let scale_x = pw / menu.width.max(1.0) as f32;
        let scale_y = ph / menu.height.max(1.0) as f32;

        let mut canvas = div()
            .relative()
            .w(px(pw))
            .h(px(ph))
            .rounded(px(8.0))
            .overflow_hidden()
            .bg(theme.field);

        for item in &scene.images {
            let left = item.x as f32 * scale_x;
            let top = item.y as f32 * scale_y;
            let w = item.w as f32 * scale_x;
            let h = item.h as f32 * scale_y;
            if let Some(ri) = self.resolve_image(&item.url, cx) {
                canvas = canvas.child(
                    img(ImageSource::Render(ri))
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .w(px(w))
                        .h(px(h))
                        .object_fit(ObjectFit::Fill),
                );
            }
        }

        for (idx, area) in scene.areas.iter().enumerate() {
            let left = area.x as f32 * scale_x;
            let top = area.y as f32 * scale_y;
            let w = area.w as f32 * scale_x;
            let h = area.h as f32 * scale_y;
            let action = area.action.clone();
            let show_label = scene.images.iter().all(|im| self.resolve_image(&im.url, cx).is_none());
            canvas = canvas.child(
                div()
                    .id(("rich-menu-area", idx))
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(w))
                    .h(px(h))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(hsla(0.0, 0.0, 1.0, 0.14)))
                    .when(show_label, |el| {
                        el.border_1()
                            .border_color(hsla(0.0, 0.0, 1.0, 0.2))
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(0xffffff))
                            .child(action.label.clone().unwrap_or_default())
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.perform_action(action.clone(), cx);
                    })),
            );
        }

        Some(
            div()
                .id("rich-menu-popover")
                .w_full()
                .px(px(12.0))
                .pb(px(6.0))
                .flex()
                .justify_end()
                .child(
                    div()
                        .p(px(6.0))
                        .rounded(px(14.0))
                        .bg(theme.popover)
                        .border_1()
                        .border_color(theme.separator)
                        .shadow_lg()
                        .child(canvas),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_data_url_base64_decodes_svg() {
        let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>";
        let encoded = "PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciPjwvc3ZnPg==";
        let url = format!("data:image/svg+xml;base64,{encoded}");
        assert_eq!(decode_data_url_base64(&url).as_deref(), Some(&svg[..]));
        assert!(decode_data_url_base64("https://example.com/menu.png").is_none());
    }

    #[test]
    fn menu_popover_size_respects_aspect_and_bounds() {
        let (w, h) = menu_popover_size(2500.0, 843.0, 1100.0, 720.0);
        assert!(w <= 640.0 && h <= 340.0);
        let ratio = w / h;
        let expected = (2500.0 / 843.0) as f32;
        assert!((ratio - expected).abs() < 0.05);
    }

    #[test]
    fn allowed_open_url_accepts_safe_and_liff_and_blocks_unsafe_schemes() {
        assert!(crate::liff_window::is_allowed_open_url("https://example.com"));
        assert!(crate::liff_window::is_allowed_open_url("line://app/123456-abc123"));
        assert!(!crate::liff_window::is_allowed_open_url("javascript:alert(1)"));
        assert!(!crate::liff_window::is_allowed_open_url("file:///C:/Windows/System32/calc.exe"));
    }
}
