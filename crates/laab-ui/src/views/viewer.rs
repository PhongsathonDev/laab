//! Native GPUI media viewer window for inspecting chat photos and videos.
//!
//! Mirrors `desktop/src/components/Viewer.tsx` with a separate native window
//! (reused across clicks), zoom/pan/rotate, keyboard & wheel navigation,
//! collapsible thumbnail strip, grid overview, copy image (`arboard`), and
//! Save As (`rfd`).

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use gpui::{
    AnyElement, AnyWindowHandle, App, AppContext, Bounds, Context, FocusHandle, Focusable,
    FontWeight, Global, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, ObjectFit, ParentElement, Pixels, Point, Render, RenderImage,
    ScrollEvent, StatefulInteractiveElement, Styled, StyledImage, TitlebarOptions, WeakEntity,
    Window, WindowBounds, WindowOptions, div, hsla, img, prelude::FluentBuilder, px, rgb, size,
};
use image::{Frame, ImageBuffer, Rgba};
use laab_core::model::Message;
use laab_core::service::LaabService;

use crate::image_cache;
use crate::runtime::TokioBridge;
use crate::theme::Theme;
use crate::util::time::full_stamp;

/// Minimum allowed zoom factor.
pub const MIN_ZOOM: f32 = 0.25;
/// Maximum allowed zoom factor.
pub const MAX_ZOOM: f32 = 8.0;
/// Default viewer window size.
const VIEWER_WIDTH: f32 = 1040.0;
const VIEWER_HEIGHT: f32 = 740.0;
const VIEWER_MIN_WIDTH: f32 = 520.0;
const VIEWER_MIN_HEIGHT: f32 = 400.0;

/// Callback invoked when the user clicks the timestamp caption to jump to the message.
pub type JumpToMessageCallback = Rc<dyn Fn(String, String, &mut App)>;

/// Single photo or video shown in the media viewer gallery.
#[derive(Debug, Clone)]
pub struct ViewerItem {
    pub chat_id: String,
    pub message_id: String,
    pub sender_id: Option<String>,
    pub sender_name: String,
    pub created_time: f64,
    pub mine: bool,
    pub image_path: Option<String>,
    pub file_name: Option<String>,
    pub video: bool,
}

impl ViewerItem {
    /// Builds a lightweight [`Message`] stub for looking up cached textures via [`image_cache`].
    fn as_message(&self) -> Message {
        Message {
            id: self.message_id.clone(),
            chat_id: self.chat_id.clone(),
            content_type: if self.video {
                "VIDEO".into()
            } else {
                "IMAGE".into()
            },
            image_path: self.image_path.clone(),
            file_name: self.file_name.clone(),
            sender_id: self.sender_id.clone(),
            created_time: self.created_time,
            mine: self.mine,
            ..Default::default()
        }
    }
}

/// Payload passed when opening or updating the viewer window.
#[derive(Clone)]
pub struct ViewerPayload {
    pub chat_title: String,
    pub items: Vec<ViewerItem>,
    pub index: usize,
    pub on_jump: Option<JumpToMessageCallback>,
}

/// Global handle so clicking another photo reuses the existing viewer window.
#[derive(Default)]
struct ViewerWindowSlot {
    handle: Option<AnyWindowHandle>,
    view: Option<WeakEntity<ViewerView>>,
}

impl Global for ViewerWindowSlot {}

/// Clamps zoom factor into `[MIN_ZOOM, MAX_ZOOM]`.
pub fn clamp_zoom(zoom: f32) -> f32 {
    if !zoom.is_finite() {
        return 1.0;
    }
    zoom.clamp(MIN_ZOOM, MAX_ZOOM)
}

/// Computes the next clamped gallery index.
pub fn step_index(current: usize, delta: isize, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let next = current as isize + delta;
    next.clamp(0, len as isize - 1) as usize
}

/// Advances counter-clockwise 90° quarter turns in `0..4`.
pub fn next_quarter_turn(current: u8) -> u8 {
    (current + 1) % 4
}

/// Computes fitted display dimensions for an image inside a viewport box.
pub fn fit_dimensions(
    img_w: f32,
    img_h: f32,
    box_w: f32,
    box_h: f32,
    zoom: f32,
) -> (f32, f32) {
    if img_w <= 0.0 || img_h <= 0.0 || box_w <= 0.0 || box_h <= 0.0 {
        return (box_w.max(0.0), box_h.max(0.0));
    }
    let scale = (box_w / img_w).min(box_h / img_h);
    let z = clamp_zoom(zoom);
    (img_w * scale * z, img_h * scale * z)
}

/// Converts BGRA pixels (from GPUI `RenderImage`) to RGBA pixels (for `arboard` clipboard).
pub fn bgra_to_rgba(bgra: &[u8]) -> Vec<u8> {
    let mut rgba = bgra.to_vec();
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    rgba
}

/// Rotates a packed 4-byte pixel buffer by `quarter_turns` counter-clockwise 90° steps.
pub fn rotate_pixels_ccw(
    src: &[u8],
    width: u32,
    height: u32,
    quarter_turns: u8,
) -> Option<(u32, u32, Vec<u8>)> {
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if src.len() != expected {
        return None;
    }
    let turns = quarter_turns % 4;
    if turns == 0 {
        return Some((width, height, src.to_vec()));
    }
    let w = width as usize;
    let h = height as usize;
    let (out_w, out_h) = if turns % 2 == 1 { (h, w) } else { (w, h) };
    let mut out = vec![0u8; expected];
    for y in 0..h {
        for x in 0..w {
            let (nx, ny) = match turns {
                1 => (y, w - 1 - x),
                2 => (w - 1 - x, h - 1 - y),
                3 => (h - 1 - y, x),
                _ => unreachable!(),
            };
            let s = (y * w + x) * 4;
            let d = (ny * out_w + nx) * 4;
            out[d..d + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
    Some((out_w as u32, out_h as u32, out))
}

/// Produces a rotated [`RenderImage`] without modifying the cached original.
fn rotated_render_image(base: &Arc<RenderImage>, quarter_turns: u8) -> Arc<RenderImage> {
    let turns = quarter_turns % 4;
    if turns == 0 || base.frame_count() == 0 {
        return base.clone();
    }
    let sz = base.size(0);
    let w = sz.width.0.max(0) as u32;
    let h = sz.height.0.max(0) as u32;
    let Some(bytes) = base.as_bytes(0) else {
        return base.clone();
    };
    let Some((rw, rh, rotated)) = rotate_pixels_ccw(bytes, w, h, turns) else {
        return base.clone();
    };
    let Some(buf) = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(rw, rh, rotated) else {
        return base.clone();
    };
    Arc::new(RenderImage::new([Frame::new(buf)]))
}

/// Strips path separators, traversal sequences, and Windows-forbidden characters
/// so untrusted sender filenames can never escape the target temp directory.
pub fn sanitize_file_name(name: &str) -> String {
    let base = name
        .rsplit(['/', '\\'])
        .find(|seg| !seg.trim().is_empty() && *seg != "." && *seg != "..")
        .unwrap_or("file");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_control()
                || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "file".into()
    } else {
        trimmed.to_string()
    }
}

/// Chooses a friendly filename for the Save As dialog.
pub fn suggested_save_name(item: &ViewerItem) -> String {
    if let Some(name) = item
        .file_name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        return sanitize_file_name(name);
    }
    if let Some(path) = item.image_path.as_deref().filter(|p| !p.is_empty())
        && let Some(ext) = Path::new(path).extension().and_then(|e| e.to_str())
        && !ext.is_empty()
    {
        return format!("LINE_{}.{}", item.message_id, ext.to_ascii_lowercase());
    }
    if item.video {
        format!("LINE_{}.mp4", item.message_id)
    } else {
        format!("LINE_{}.jpg", item.message_id)
    }
}

/// Collects all IMAGE/VIDEO messages in a chat into [`ViewerItem`]s and finds
/// the index matching `target_msg_id`.
pub fn build_viewer_items(
    messages: &[Message],
    chat_title_fallback: &str,
    target_msg_id: &str,
    resolve_name: impl Fn(&str) -> String,
    my_name: &str,
) -> (Vec<ViewerItem>, usize) {
    let mut items = Vec::new();
    let mut index = 0usize;
    for m in messages {
        if m.unsent != 0 || (m.content_type != "IMAGE" && m.content_type != "VIDEO") {
            continue;
        }
        if m.id == target_msg_id {
            index = items.len();
        }
        let sender_name = if m.mine {
            my_name.to_string()
        } else if let Some(sid) = m.sender_id.as_deref() {
            let resolved = resolve_name(sid);
            if resolved.is_empty() {
                chat_title_fallback.to_string()
            } else {
                resolved
            }
        } else {
            chat_title_fallback.to_string()
        };
        items.push(ViewerItem {
            chat_id: m.chat_id.clone(),
            message_id: m.id.clone(),
            sender_id: m.sender_id.clone(),
            sender_name,
            created_time: m.created_time,
            mine: m.mine,
            image_path: m.image_path.clone(),
            file_name: m.file_name.clone(),
            video: m.content_type == "VIDEO",
        });
    }
    (items, index)
}

/// Opens the native media viewer window, or updates & focuses the existing one.
pub fn open_viewer_window(
    service: LaabService,
    bridge: TokioBridge,
    payload: ViewerPayload,
    cx: &mut App,
) {
    if payload.items.is_empty() {
        return;
    }

    // Reuse existing viewer window if it is still alive.
    let existing = cx
        .try_global::<ViewerWindowSlot>()
        .and_then(|slot| Some((slot.handle?, slot.view.clone()?)));
    if let Some((handle, weak_view)) = existing {
        let updated = handle.update(cx, |_, window, cx| {
            let title = if payload.chat_title.is_empty() {
                "ดูรูปภาพ".to_string()
            } else {
                payload.chat_title.clone()
            };
            window.set_window_title(&title);
            let _ = weak_view.update(cx, |view, cx| {
                view.set_payload(payload.clone(), window, cx);
            });
            window.activate_window();
        });
        if updated.is_ok() {
            return;
        }
    }

    let bounds = Bounds::centered(None, size(px(VIEWER_WIDTH), px(VIEWER_HEIGHT)), cx);
    let title = if payload.chat_title.is_empty() {
        "ดูรูปภาพ".to_string()
    } else {
        payload.chat_title.clone()
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(VIEWER_MIN_WIDTH), px(VIEWER_MIN_HEIGHT))),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        ..Default::default()
    };

    let open_task = cx.open_window(options, move |window, cx| {
        cx.new(|cx| ViewerView::new(service, bridge, payload, window, cx))
    });
    cx.spawn(async move |cx| match open_task.await {
        Ok(window_handle) => {
            cx.update(|cx| {
                let weak_view = window_handle
                    .entity(cx)
                    .ok()
                    .map(|entity| entity.downgrade());
                cx.set_global(ViewerWindowSlot {
                    handle: Some(window_handle.into()),
                    view: weak_view,
                });
            });
        }
        Err(err) => {
            tracing::error!("failed to open media viewer window: {err:#}");
        }
    })
    .detach();
}

/// Native GPUI view rendered inside the standalone media viewer window.
pub struct ViewerView {
    service: LaabService,
    bridge: TokioBridge,
    focus_handle: FocusHandle,
    items: Vec<ViewerItem>,
    index: usize,
    zoom: f32,
    pan_x: f32,
    pan_y: f32,
    quarter_turns: u8,
    grid_mode: bool,
    strip_open: bool,
    dragging: Option<(Point<Pixels>, f32, f32)>,
    rotated_cache: Option<(String, u8, Arc<RenderImage>)>,
    toast: Option<String>,
    toast_seq: u64,
    on_jump: Option<JumpToMessageCallback>,
}

impl Focusable for ViewerView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ViewerView {
    pub fn new(
        service: LaabService,
        bridge: TokioBridge,
        payload: ViewerPayload,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        let index = payload
            .index
            .min(payload.items.len().saturating_sub(1));
        Self {
            service,
            bridge,
            focus_handle,
            items: payload.items,
            index,
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            quarter_turns: 0,
            grid_mode: false,
            strip_open: true,
            dragging: None,
            rotated_cache: None,
            toast: None,
            toast_seq: 0,
            on_jump: payload.on_jump,
        }
    }

    pub fn set_payload(
        &mut self,
        payload: ViewerPayload,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.items = payload.items;
        self.index = payload
            .index
            .min(self.items.len().saturating_sub(1));
        self.on_jump = payload.on_jump;
        self.grid_mode = false;
        self.reset_transform();
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn current_item(&self) -> Option<&ViewerItem> {
        self.items.get(self.index)
    }

    fn reset_transform(&mut self) {
        self.zoom = 1.0;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.quarter_turns = 0;
        self.dragging = None;
        self.rotated_cache = None;
    }

    fn go_to(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            return;
        }
        let next = index.min(self.items.len() - 1);
        if next != self.index || self.grid_mode {
            self.index = next;
            self.grid_mode = false;
            self.reset_transform();
            cx.notify();
        }
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let next = step_index(self.index, delta, self.items.len());
        self.go_to(next, cx);
    }

    fn zoom_by(&mut self, factor: f32, cx: &mut Context<Self>) {
        let next = clamp_zoom(self.zoom * factor);
        if (next - 1.0).abs() < 0.01 {
            self.zoom = 1.0;
            self.pan_x = 0.0;
            self.pan_y = 0.0;
        } else {
            self.zoom = next;
        }
        cx.notify();
    }

    fn fit_zoom(&mut self, cx: &mut Context<Self>) {
        self.zoom = 1.0;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.dragging = None;
        cx.notify();
    }

    fn rotate_ccw(&mut self, cx: &mut Context<Self>) {
        self.quarter_turns = next_quarter_turn(self.quarter_turns);
        self.rotated_cache = None;
        cx.notify();
    }

    fn show_toast(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.toast_seq = self.toast_seq.wrapping_add(1);
        let seq = self.toast_seq;
        self.toast = Some(msg.into());
        cx.notify();

        let bridge = self.bridge.clone();
        cx.spawn(async move |this, cx| {
            let _ = bridge
                .spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.toast_seq == seq {
                    view.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn resolve_rotated(
        &mut self,
        item: &ViewerItem,
        cx: &mut App,
    ) -> Option<Arc<RenderImage>> {
        let stub = item.as_message();
        let base = image_cache::get_message_image(&stub, true, cx)
            .or_else(|| image_cache::get_message_image(&stub, false, cx))?;
        let turns = self.quarter_turns % 4;
        if turns == 0 {
            return Some(base);
        }
        if let Some((ref cached_id, cached_turns, ref ri)) = self.rotated_cache
            && cached_id == &item.message_id
            && cached_turns == turns
        {
            return Some(ri.clone());
        }
        let rotated = rotated_render_image(&base, turns);
        self.rotated_cache = Some((item.message_id.clone(), turns, rotated.clone()));
        Some(rotated)
    }

    fn fetch_raw_bytes(&self, item: ViewerItem) -> impl std::future::Future<Output = Result<Vec<u8>>> + Send + 'static {
        let service = self.service.clone();
        async move {
            if !item.video
                && let Some(path) = item.image_path.as_deref().filter(|p| !p.is_empty())
            {
                let path = PathBuf::from(path);
                return tokio::task::spawn_blocking(move || laab_core::media::read_cached_bytes(&path))
                    .await
                    .map_err(|e| anyhow!("อ่านไฟล์ไม่สำเร็จ: {e}"))?;
            }
            service.load_media_bytes(&item.message_id, false).await
        }
    }

    fn copy_image(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.current_item().cloned() else {
            return;
        };
        if item.video {
            self.show_toast("ไม่สามารถคัดลอกวิดีโอเป็นรูปภาพได้", cx);
            return;
        }
        let rendered = self.resolve_rotated(&item, cx);
        let bridge = self.bridge.clone();
        let fetch = self.fetch_raw_bytes(item);

        cx.spawn(async move |this, cx| {
            let res: Result<()> = bridge
                .spawn(async move {
                    // Prefer the already-decoded RenderImage (supports SVG demo images too).
                    if let Some(ri) = rendered
                        && ri.frame_count() > 0
                        && let Some(bgra) = ri.as_bytes(0)
                    {
                        let sz = ri.size(0);
                        let w = sz.width.0.max(0) as usize;
                        let h = sz.height.0.max(0) as usize;
                        let rgba = bgra_to_rgba(bgra);
                        return tokio::task::spawn_blocking(move || {
                            let mut cb = arboard::Clipboard::new()
                                .map_err(|e| anyhow!("เปิด clipboard ไม่ได้: {e}"))?;
                            cb.set_image(arboard::ImageData {
                                width: w,
                                height: h,
                                bytes: rgba.into(),
                            })
                            .map_err(|e| anyhow!("คัดลอกรูปไม่สำเร็จ: {e}"))
                        })
                        .await
                        .map_err(|e| anyhow!("{e}"))?;
                    }
                    let bytes = fetch.await?;
                    tokio::task::spawn_blocking(move || {
                        let decoded = image::load_from_memory(&bytes)
                            .map_err(|e| anyhow!("ถอดรหัสรูปไม่สำเร็จ: {e}"))?
                            .to_rgba8();
                        let (w, h) = (decoded.width() as usize, decoded.height() as usize);
                        let mut cb = arboard::Clipboard::new()
                            .map_err(|e| anyhow!("เปิด clipboard ไม่ได้: {e}"))?;
                        cb.set_image(arboard::ImageData {
                            width: w,
                            height: h,
                            bytes: decoded.into_raw().into(),
                        })
                        .map_err(|e| anyhow!("คัดลอกรูปไม่สำเร็จ: {e}"))
                    })
                    .await
                    .map_err(|e| anyhow!("{e}"))?
                })
                .await
                .map_err(|e| anyhow!("{e}"))
                .and_then(|r| r);

            let _ = this.update(cx, |view, cx| match res {
                Ok(()) => view.show_toast("คัดลอกรูปภาพแล้ว", cx),
                Err(err) => view.show_toast(format!("คัดลอกรูปไม่สำเร็จ: {err}"), cx),
            });
        })
        .detach();
    }

    fn save_as(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.current_item().cloned() else {
            return;
        };
        let default_name = suggested_save_name(&item);
        let bridge = self.bridge.clone();
        let fetch = self.fetch_raw_bytes(item);

        cx.spawn(async move |this, cx| {
            let dest = bridge
                .spawn(async move {
                    tokio::task::spawn_blocking(move || {
                        rfd::FileDialog::new()
                            .set_title("บันทึกเป็น")
                            .set_file_name(&default_name)
                            .save_file()
                    })
                    .await
                    .ok()
                    .flatten()
                })
                .await
                .ok()
                .flatten();
            let Some(dest) = dest else {
                return;
            };
            let res: Result<()> = bridge
                .spawn(async move {
                    let bytes = fetch.await?;
                    tokio::task::spawn_blocking(move || {
                        std::fs::write(&dest, &bytes)
                            .map_err(|e| anyhow!("บันทึกไฟล์ไม่สำเร็จ: {e}"))
                    })
                    .await
                    .map_err(|e| anyhow!("{e}"))?
                })
                .await
                .map_err(|e| anyhow!("{e}"))
                .and_then(|r| r);

            let _ = this.update(cx, |view, cx| match res {
                Ok(()) => view.show_toast("บันทึกไฟล์แล้ว", cx),
                Err(err) => view.show_toast(format!("บันทึกไม่สำเร็จ: {err}"), cx),
            });
        })
        .detach();
    }

    fn open_external(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.current_item().cloned() else {
            return;
        };
        let bridge = self.bridge.clone();
        let default_name = suggested_save_name(&item);
        let fetch = self.fetch_raw_bytes(item.clone());

        cx.spawn(async move |this, cx| {
            let res: Result<()> = bridge
                .spawn(async move {
                    let target = if let Some(p) = item
                        .image_path
                        .as_deref()
                        .filter(|p| !p.is_empty() && Path::new(p).exists())
                    {
                        let p = Path::new(p);
                        if laab_core::vault::is_encrypted(p) {
                            let bytes = laab_core::media::read_cached_bytes(p)?;
                            let tmp = std::env::temp_dir().join(format!("laab-view-{default_name}"));
                            std::fs::write(&tmp, &bytes)?;
                            tmp
                        } else {
                            p.to_path_buf()
                        }
                    } else {
                        let bytes = fetch.await?;
                        let tmp = std::env::temp_dir().join(format!("laab-view-{default_name}"));
                        std::fs::write(&tmp, &bytes)?;
                        tmp
                    };
                    open::that_detached(&target)
                        .map_err(|e| anyhow!("เปิดด้วยแอปอื่นไม่สำเร็จ: {e}"))
                })
                .await
                .map_err(|e| anyhow!("{e}"))
                .and_then(|r| r);

            if let Err(err) = res {
                let _ = this.update(cx, |view, cx| {
                    view.show_toast(err.to_string(), cx);
                });
            }
        })
        .detach();
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mods = &event.keystroke.modifiers;
        let ctrl_or_cmd = mods.control || mods.platform;
        match event.keystroke.key.as_str() {
            "left" => {
                window.prevent_default();
                self.step(-1, cx);
            }
            "right" => {
                window.prevent_default();
                self.step(1, cx);
            }
            "escape" => {
                window.prevent_default();
                if self.grid_mode {
                    self.grid_mode = false;
                    cx.notify();
                } else {
                    window.remove_window();
                }
            }
            "=" | "+" => {
                if !self.grid_mode {
                    window.prevent_default();
                    self.zoom_by(1.25, cx);
                }
            }
            "-" => {
                if !self.grid_mode {
                    window.prevent_default();
                    self.zoom_by(0.8, cx);
                }
            }
            "0" => {
                if !self.grid_mode {
                    window.prevent_default();
                    self.fit_zoom(cx);
                }
            }
            "r" if !ctrl_or_cmd => {
                if !self.grid_mode {
                    window.prevent_default();
                    self.rotate_ccw(cx);
                }
            }
            "c" if ctrl_or_cmd => {
                window.prevent_default();
                self.copy_image(cx);
            }
            "s" if ctrl_or_cmd => {
                window.prevent_default();
                self.save_as(cx);
            }
            _ => {}
        }
    }

    fn handle_scroll_wheel(&mut self, ev: &ScrollEvent, cx: &mut Context<Self>) {
        if self.grid_mode {
            return;
        }
        let delta = ev.delta.pixel_delta(px(24.0));
        if ev.modifiers.control || ev.modifiers.platform {
            let dy: f32 = delta.y.into();
            if dy.abs() > 0.1 {
                let factor = (-dy / 180.0).exp().clamp(0.7, 1.4);
                self.zoom_by(factor, cx);
            }
        } else if self.zoom > 1.0 {
            let dx: f32 = delta.x.into();
            let dy: f32 = delta.y.into();
            self.pan_x += dx;
            self.pan_y += dy;
            cx.notify();
        }
    }

    fn render_tool_button(
        id: &'static str,
        label: &'static str,
        active: bool,
        green: gpui::Hsla,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(id)
            .w(px(34.0))
            .h(px(34.0))
            .rounded(px(7.0))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(16.0))
            .text_color(if active {
                green
            } else {
                hsla(0.0, 0.0, 1.0, 0.88)
            })
            .hover(|s| s.bg(hsla(0.0, 0.0, 1.0, 0.12)).text_color(rgb(0xffffff)))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                on_click(this, window, cx);
            }))
            .child(label)
            .into_any_element()
    }

    fn render_stage(
        &mut self,
        item: &ViewerItem,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let viewport = window.viewport_size();
        let vw: f32 = viewport.width.into();
        let vh: f32 = viewport.height.into();
        let strip_h = if self.items.len() > 1 {
            if self.strip_open { 86.0 } else { 22.0 }
        } else {
            0.0
        };
        const TOOLBAR_H: f32 = 56.0;
        let stage_w = (vw - 24.0).max(200.0);
        let stage_h = (vh - strip_h - TOOLBAR_H - 24.0).max(160.0);

        if item.video {
            let stub = item.as_message();
            let thumb = image_cache::get_message_image(&stub, false, cx);
            return div()
                .id("viewer-video-stage")
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(12.0))
                .child(if let Some(ri) = thumb {
                    img(gpui::ImageSource::Render(ri))
                        .max_w(px(stage_w))
                        .max_h(px(stage_h - 60.0))
                        .object_fit(ObjectFit::Contain)
                        .rounded(px(8.0))
                        .into_any_element()
                } else {
                    div()
                        .w(px(260.0))
                        .h(px(160.0))
                        .rounded(px(12.0))
                        .bg(hsla(0.0, 0.0, 1.0, 0.08))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(36.0))
                        .text_color(hsla(0.0, 0.0, 1.0, 0.8))
                        .child("🎬")
                        .into_any_element()
                })
                .child(
                    div()
                        .id("viewer-open-video-btn")
                        .px(px(16.0))
                        .py(px(8.0))
                        .rounded(px(999.0))
                        .bg(theme.line_green)
                        .cursor_pointer()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(0xffffff))
                        .hover(|s| s.opacity(0.9))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_external(cx);
                        }))
                        .child("▶ เปิดวิดีโอด้วยแอปเริ่มต้น"),
                )
                .into_any_element();
        }

        let image_opt = self.resolve_rotated(item, cx);
        let zoom = self.zoom;
        let pan_x = self.pan_x;
        let pan_y = self.pan_y;

        let mut stage = div()
            .id("viewer-photo-stage")
            .size_full()
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center()
            .when(zoom > 1.0, |el| el.cursor_grab())
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                this.handle_scroll_wheel(ev, cx);
            }))
            .on_click(cx.listener(|this, ev: &gpui::ClickEvent, _, cx| {
                if ev.click_count() >= 2 {
                    if this.zoom > 1.0 {
                        this.fit_zoom(cx);
                    } else {
                        this.zoom = 2.0;
                        cx.notify();
                    }
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, _| {
                    if this.zoom > 1.0 {
                        this.dragging = Some((ev.position, this.pan_x, this.pan_y));
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if let Some((start, sx, sy)) = this.dragging {
                    let dx: f32 = (ev.position.x - start.x).into();
                    let dy: f32 = (ev.position.y - start.y).into();
                    this.pan_x = sx + dx;
                    this.pan_y = sy + dy;
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.dragging = None;
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.dragging = None;
                }),
            );

        if let Some(ri) = image_opt {
            let sz = ri.size(0);
            let iw = sz.width.0.max(1) as f32;
            let ih = sz.height.0.max(1) as f32;
            let (draw_w, draw_h) = fit_dimensions(iw, ih, stage_w, stage_h, zoom);
            stage = stage.child(
                div()
                    .relative()
                    .w(px(draw_w.round()))
                    .h(px(draw_h.round()))
                    .flex_shrink_0()
                    .left(px(pan_x.round()))
                    .top(px(pan_y.round()))
                    .child(
                        img(gpui::ImageSource::Render(ri))
                            .w_full()
                            .h_full()
                            .object_fit(ObjectFit::Contain),
                    ),
            );
        } else {
            stage = stage.child(
                div()
                    .text_size(px(13.0))
                    .text_color(hsla(0.0, 0.0, 1.0, 0.7))
                    .child("กำลังโหลดรูปภาพ…"),
            );
        }

        stage.into_any_element()
    }

    fn render_grid(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut grid = div()
            .id("viewer-grid")
            .size_full()
            .pt(px(58.0))
            .px(px(20.0))
            .pb(px(20.0))
            .overflow_y_scroll()
            .flex()
            .flex_row()
            .flex_wrap()
            .content_start()
            .gap(px(8.0));

        for (i, item) in self.items.iter().enumerate() {
            let selected = i == self.index;
            let stub = item.as_message();
            let thumb = image_cache::get_message_image(&stub, false, cx);
            grid = grid.child(
                div()
                    .id(("viewer-grid-item", i))
                    .relative()
                    .w(px(140.0))
                    .h(px(140.0))
                    .rounded(px(8.0))
                    .overflow_hidden()
                    .bg(hsla(0.0, 0.0, 1.0, 0.08))
                    .cursor_pointer()
                    .when(selected, |el| el.border_2().border_color(theme.line_green))
                    .hover(|s| s.opacity(0.92))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.go_to(i, cx);
                    }))
                    .child(if let Some(ri) = thumb {
                        img(gpui::ImageSource::Render(ri))
                            .size_full()
                            .object_fit(ObjectFit::Cover)
                            .into_any_element()
                    } else {
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(22.0))
                            .text_color(hsla(0.0, 0.0, 1.0, 0.5))
                            .child(if item.video { "🎬" } else { "🖼" })
                            .into_any_element()
                    })
                    .when(item.video, |el| {
                        el.child(
                            div()
                                .absolute()
                                .bottom(px(6.0))
                                .left(px(6.0))
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(hsla(0.0, 0.0, 0.0, 0.65))
                                .text_size(px(10.5))
                                .text_color(rgb(0xffffff))
                                .child("▶ วิดีโอ"),
                        )
                    }),
            );
        }

        grid.into_any_element()
    }

    fn render_strip(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let mut container = div()
            .id("viewer-strip")
            .w_full()
            .flex_shrink_0()
            .border_t_1()
            .border_color(hsla(0.0, 0.0, 1.0, 0.10))
            .bg(rgb(0x1a1a1a))
            .flex()
            .flex_col()
            .child(
                div()
                    .id("viewer-strip-toggle")
                    .mx_auto()
                    .h(px(20.0))
                    .w(px(56.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.0))
                    .text_color(hsla(0.0, 0.0, 1.0, 0.55))
                    .hover(|s| s.text_color(rgb(0xffffff)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.strip_open = !this.strip_open;
                        cx.notify();
                    }))
                    .child(if self.strip_open { "⌄" } else { "⌃" }),
            );

        if self.strip_open {
            let mut row = div()
                .id("viewer-strip-row")
                .w_full()
                .px(px(10.0))
                .pb(px(8.0))
                .overflow_x_scroll()
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(6.0));
            for (i, item) in self.items.iter().enumerate() {
                let selected = i == self.index;
                let stub = item.as_message();
                let thumb = image_cache::get_message_image(&stub, false, cx);
                row = row.child(
                    div()
                        .id(("viewer-thumb", i))
                        .relative()
                        .w(px(58.0))
                        .h(px(58.0))
                        .flex_shrink_0()
                        .rounded(px(4.0))
                        .overflow_hidden()
                        .bg(hsla(0.0, 0.0, 1.0, 0.08))
                        .cursor_pointer()
                        .when(selected, |el| el.border_2().border_color(theme.line_green))
                        .when(!selected, |el| el.opacity(0.7).hover(|s| s.opacity(1.0)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.go_to(i, cx);
                        }))
                        .child(if let Some(ri) = thumb {
                            img(gpui::ImageSource::Render(ri))
                                .size_full()
                                .object_fit(ObjectFit::Cover)
                                .into_any_element()
                        } else {
                            div()
                                .size_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(16.0))
                                .text_color(hsla(0.0, 0.0, 1.0, 0.5))
                                .child(if item.video { "🎬" } else { "🖼" })
                                .into_any_element()
                        }),
                );
            }
            container = container.child(row);
        }

        container.into_any_element()
    }
}

impl Render for ViewerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::dark();
        let current = self.current_item().cloned();
        let is_photo = current.as_ref().is_some_and(|i| !i.video) && !self.grid_mode;
        let can_prev = !self.grid_mode && self.index > 0;
        let can_next = !self.grid_mode && self.index + 1 < self.items.len();
        let zoom_pct = format!("{}%", (self.zoom * 100.0).round() as i32);

        let main_area = if self.grid_mode {
            self.render_grid(theme, cx)
        } else if let Some(item) = current.as_ref() {
            self.render_stage(item, theme, window, cx)
        } else {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.0))
                .text_color(hsla(0.0, 0.0, 1.0, 0.6))
                .child("ไม่มีรูปภาพ")
                .into_any_element()
        };

        let mut left_tools = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .child(Self::render_tool_button(
                "viewer-grid-btn",
                "⊞",
                self.grid_mode,
                theme.line_green,
                |this, _, cx| {
                    this.grid_mode = !this.grid_mode;
                    cx.notify();
                },
                cx,
            ));
        if is_photo {
            left_tools = left_tools
                .child(div().w(px(1.0)).h(px(18.0)).mx(px(4.0)).bg(hsla(0.0, 0.0, 1.0, 0.28)))
                .child(Self::render_tool_button(
                    "viewer-zoom-out",
                    "−",
                    false,
                    theme.line_green,
                    |this, _, cx| this.zoom_by(0.8, cx),
                    cx,
                ))
                .child(
                    div()
                        .min_w(px(44.0))
                        .text_center()
                        .text_size(px(12.0))
                        .text_color(hsla(0.0, 0.0, 1.0, 0.85))
                        .child(zoom_pct),
                )
                .child(Self::render_tool_button(
                    "viewer-zoom-in",
                    "+",
                    false,
                    theme.line_green,
                    |this, _, cx| this.zoom_by(1.25, cx),
                    cx,
                ))
                .child(Self::render_tool_button(
                    "viewer-zoom-fit",
                    "⊡",
                    false,
                    theme.line_green,
                    |this, _, cx| this.fit_zoom(cx),
                    cx,
                ))
                .child(Self::render_tool_button(
                    "viewer-rotate",
                    "↺",
                    false,
                    theme.line_green,
                    |this, _, cx| this.rotate_ccw(cx),
                    cx,
                ));
        }

        let caption = if let Some(item) = current.as_ref().filter(|_| !self.grid_mode) {
            let stamp = full_stamp(item.created_time);
            let on_jump = self.on_jump.clone();
            let jump_chat = item.chat_id.clone();
            let jump_msg = item.message_id.clone();
            let has_jump = on_jump.is_some();
            div()
                .flex()
                .flex_col()
                .items_center()
                .text_size(px(12.5))
                .when(!item.sender_name.is_empty(), |el| {
                    el.child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(0xffffff))
                            .child(item.sender_name.clone()),
                    )
                })
                .when(!stamp.is_empty(), |el| {
                    el.child(
                        div()
                            .id("viewer-caption-jump")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(px(11.5))
                            .text_color(hsla(0.0, 0.0, 1.0, 0.82))
                            .when(has_jump, |b| {
                                b.cursor_pointer()
                                    .hover(|s| s.text_color(rgb(0xffffff)))
                                    .on_click(move |_, _, cx| {
                                        if let Some(ref cb) = on_jump {
                                            cb(jump_chat.clone(), jump_msg.clone(), cx);
                                        }
                                    })
                            })
                            .child(stamp)
                            .when(has_jump, |b| b.child("›")),
                    )
                })
                .into_any_element()
        } else {
            div().into_any_element()
        };

        let right_tools = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .child(Self::render_tool_button(
                "viewer-open-external",
                "↗",
                false,
                theme.line_green,
                |this, _, cx| this.open_external(cx),
                cx,
            ))
            .when(is_photo, |el| {
                el.child(Self::render_tool_button(
                    "viewer-copy-image",
                    "📋",
                    false,
                    theme.line_green,
                    |this, _, cx| this.copy_image(cx),
                    cx,
                ))
            })
            .child(Self::render_tool_button(
                "viewer-save-as",
                "⬇",
                false,
                theme.line_green,
                |this, _, cx| this.save_as(cx),
                cx,
            ));

        let top_bar = div()
            .flex_shrink_0()
            .w_full()
            .h(px(56.0))
            .px(px(16.0))
            .bg(rgb(0x161616))
            .border_b_1()
            .border_color(hsla(0.0, 0.0, 1.0, 0.08))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(left_tools)
            .child(caption)
            .child(right_tools);

        let mut viewport_box = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(main_area);

        if can_prev {
            viewport_box = viewport_box.child(
                div()
                    .id("viewer-prev")
                    .absolute()
                    .left(px(10.0))
                    .top(px(120.0))
                    .bottom(px(120.0))
                    .w(px(44.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(36.0))
                    .text_color(hsla(0.0, 0.0, 1.0, 0.78))
                    .hover(|s| s.text_color(rgb(0xffffff)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.step(-1, cx);
                    }))
                    .child("‹"),
            );
        }
        if can_next {
            viewport_box = viewport_box.child(
                div()
                    .id("viewer-next")
                    .absolute()
                    .right(px(10.0))
                    .top(px(120.0))
                    .bottom(px(120.0))
                    .w(px(44.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(36.0))
                    .text_color(hsla(0.0, 0.0, 1.0, 0.78))
                    .hover(|s| s.text_color(rgb(0xffffff)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.step(1, cx);
                    }))
                    .child("›"),
            );
        }
        if let Some(msg) = &self.toast {
            viewport_box = viewport_box.child(
                div()
                    .absolute()
                    .top(px(12.0))
                    .left(px(0.0))
                    .right(px(0.0))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px(px(16.0))
                            .py(px(6.0))
                            .rounded(px(999.0))
                            .bg(hsla(0.0, 0.0, 0.0, 0.75))
                            .text_size(px(12.5))
                            .text_color(rgb(0xffffff))
                            .child(msg.clone()),
                    ),
            );
        }

        let mut root = div()
            .id("media-viewer-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(rgb(0x111111))
            .text_color(rgb(0xffffff))
            .font_family("Segoe UI")
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                this.handle_key_down(ev, window, cx);
            }))
            .child(top_bar)
            .child(viewport_box);

        if self.items.len() > 1 {
            root = root.child(self.render_strip(theme, cx));
        }

        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_msg(id: &str, content_type: &str, mine: bool, sender: Option<&str>) -> Message {
        Message {
            id: id.into(),
            chat_id: "c1".into(),
            content_type: content_type.into(),
            mine,
            sender_id: sender.map(str::to_string),
            created_time: 1_760_000_000_000.0,
            image_path: Some(format!("C:/demo/{id}.png")),
            ..Default::default()
        }
    }

    #[test]
    fn clamp_zoom_bounds_and_handles_nan() {
        assert_eq!(clamp_zoom(0.01), MIN_ZOOM);
        assert_eq!(clamp_zoom(25.0), MAX_ZOOM);
        assert_eq!(clamp_zoom(1.5), 1.5);
        assert_eq!(clamp_zoom(f32::NAN), 1.0);
    }

    #[test]
    fn step_index_clamps_within_gallery() {
        assert_eq!(step_index(0, -1, 3), 0);
        assert_eq!(step_index(1, 1, 3), 2);
        assert_eq!(step_index(2, 1, 3), 2);
        assert_eq!(step_index(0, 1, 0), 0);
    }

    #[test]
    fn fit_dimensions_preserves_aspect_ratio_and_zoom() {
        let (w, h) = fit_dimensions(2000.0, 1000.0, 800.0, 600.0, 1.0);
        assert!((w - 800.0).abs() < 0.01);
        assert!((h - 400.0).abs() < 0.01);
        let (wz, hz) = fit_dimensions(2000.0, 1000.0, 800.0, 600.0, 2.0);
        assert!((wz - 1600.0).abs() < 0.01);
        assert!((hz - 800.0).abs() < 0.01);
    }

    #[test]
    fn bgra_to_rgba_swaps_red_and_blue() {
        let bgra = [0x11, 0x22, 0x33, 0xFF, 0xAA, 0xBB, 0xCC, 0x80];
        assert_eq!(
            bgra_to_rgba(&bgra),
            vec![0x33, 0x22, 0x11, 0xFF, 0xCC, 0xBB, 0xAA, 0x80]
        );
    }

    #[test]
    fn rotate_pixels_ccw_rotates_2x2_image_correctly() {
        // Row 0: [R, G], Row 1: [B, W]
        let r = [255, 0, 0, 255];
        let g = [0, 255, 0, 255];
        let b = [0, 0, 255, 255];
        let w = [255, 255, 255, 255];
        let mut src = Vec::new();
        for p in [r, g, b, w] {
            src.extend_from_slice(&p);
        }
        // CCW 90°: Row 0 = [G, W], Row 1 = [R, B]
        let (rw, rh, out) = rotate_pixels_ccw(&src, 2, 2, 1).unwrap();
        assert_eq!((rw, rh), (2, 2));
        assert_eq!(&out[0..4], &g);
        assert_eq!(&out[4..8], &w);
        assert_eq!(&out[8..12], &r);
        assert_eq!(&out[12..16], &b);
        // 4 turns returns identity
        let (_, _, back) = rotate_pixels_ccw(&src, 2, 2, 4).unwrap();
        assert_eq!(back, src);
    }

    #[test]
    fn build_viewer_items_filters_media_and_finds_index() {
        let msgs = vec![
            sample_msg("t1", "NONE", false, Some("u1")),
            sample_msg("m1", "IMAGE", false, Some("u1")),
            sample_msg("m2", "VIDEO", true, Some("me")),
            sample_msg("m3", "IMAGE", false, Some("u2")),
        ];
        let (items, idx) = build_viewer_items(&msgs, "Chat", "m3", |id| format!("Name-{id}"), "Me");
        assert_eq!(items.len(), 3);
        assert_eq!(idx, 2);
        assert_eq!(items[0].sender_name, "Name-u1");
        assert_eq!(items[1].sender_name, "Me");
        assert!(items[1].video);
    }

    #[test]
    fn suggested_save_name_respects_file_name_and_extension() {
        let mut item = ViewerItem {
            chat_id: "c1".into(),
            message_id: "m99".into(),
            sender_id: None,
            sender_name: String::new(),
            created_time: 0.0,
            mine: false,
            image_path: Some("C:/tmp/photo.svg".into()),
            file_name: None,
            video: false,
        };
        assert_eq!(suggested_save_name(&item), "LINE_m99.svg");
        item.file_name = Some("whiteboard.png".into());
        assert_eq!(suggested_save_name(&item), "whiteboard.png");
    }

    #[test]
    fn sanitize_file_name_blocks_traversal_and_invalid_chars() {
        assert_eq!(sanitize_file_name("../../evil.bat"), "evil.bat");
        assert_eq!(sanitize_file_name(r"a\b\c:d?.png"), "c_d_.png");
        assert_eq!(sanitize_file_name("สรุปรายงาน.pdf"), "สรุปรายงาน.pdf");
        assert_eq!(sanitize_file_name("..."), "file");
        assert_eq!(sanitize_file_name(""), "file");
        assert_eq!(sanitize_file_name("report.txt. "), "report.txt");
    }
}
