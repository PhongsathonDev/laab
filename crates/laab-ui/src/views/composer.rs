//! Native GPUI message composer with multi-line [`TextInput`], reply preview,
//! file attachment dialog (`rfd`), clipboard image paste (`arboard`), Explorer
//! drag-and-drop tray (`DropDock` + `DropTray`), `@mention` autocomplete, and
//! sticker panel toggle.
//!
//! Mirrors `desktop/src/components/Composer.tsx`, `DropTray.tsx`,
//! `desktop/src/lib/clipboardImage.ts`, and `desktop/src/lib/mentions.ts`.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    ImageSource, InteractiveElement, IntoElement, KeyDownEvent, ObjectFit, ParentElement,
    RenderImage, SharedString, StatefulInteractiveElement, Styled, StyledImage, Window, div, hsla,
    img, prelude::FluentBuilder, px, rgb,
};
use image::{ImageBuffer, ImageFormat, Rgba};
use laab_core::model::{ChatMember, MentionSpan, Message};
use laab_core::service::LaabService;

use crate::components::avatar::{AvatarProps, render_avatar};
use crate::components::icons::{IconName, icon};
use crate::components::text_input::{self, TextInput, TextInputEvent};
use crate::image_cache;
use crate::runtime::TokioBridge;
use crate::theme::Theme;

// ---------------------------------------------------------------------------
// Mention logic (ported from desktop/src/lib/mentions.ts using UTF-8 offsets)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftMention {
    pub mid: String,
    pub all: bool,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocatedMention {
    /// UTF-8 byte start offset in the composer text.
    pub start: usize,
    /// UTF-8 byte end offset in the composer text.
    pub end: usize,
    pub mid: String,
    pub all: bool,
}

pub fn all_member() -> ChatMember {
    ChatMember {
        mid: "all".into(),
        name: "All".into(),
        all: true,
        picture: None,
        invited: false,
    }
}

pub fn member_label(member: &ChatMember) -> String {
    if member.all {
        "@All".into()
    } else {
        format!("@{}", member.name.replace('\n', " "))
    }
}

pub fn member_title(member: &ChatMember) -> String {
    if member.all {
        "ทั้งหมด".into()
    } else {
        member.name.clone()
    }
}

fn is_token_start(text: &str, byte_idx: usize) -> bool {
    if byte_idx == 0 {
        return true;
    }
    text[..byte_idx]
        .chars()
        .next_back()
        .is_some_and(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
}

fn clamp_char_boundary(text: &str, byte_idx: usize) -> usize {
    let mut i = byte_idx.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Finds where each draft mention sits in `text` (non-overlapping, token-start).
pub fn locate_mentions(text: &str, mentions: &[DraftMention]) -> Vec<LocatedMention> {
    let mut used: Vec<(usize, usize)> = Vec::new();
    let mut found: Vec<LocatedMention> = Vec::new();

    for m in mentions {
        if m.label.is_empty() {
            continue;
        }
        let mut from = 0usize;
        while from <= text.len() {
            let Some(rel) = text[from..].find(&m.label) else {
                break;
            };
            let at = from + rel;
            let end = at + m.label.len();
            let overlaps = used.iter().any(|&(a, b)| at < b && end > a);
            if !overlaps && is_token_start(text, at) {
                used.push((at, end));
                found.push(LocatedMention {
                    start: at,
                    end,
                    mid: m.mid.clone(),
                    all: m.all,
                });
                break;
            }
            // Advance safely by one char from `at`.
            let step = text[at..].chars().next().map_or(1, char::len_utf8);
            from = at + step;
        }
    }

    found.sort_by_key(|m| m.start);
    found
}

/// Returns the text after an active `@` being typed before `caret_byte`.
/// A completed mention span is not treated as a query.
pub fn composing_query(text: &str, caret_byte: usize, mentions: &[DraftMention]) -> Option<String> {
    let caret = clamp_char_boundary(text, caret_byte);
    let spans = locate_mentions(text, mentions);
    for (idx, ch) in text[..caret].char_indices().rev() {
        if ch == '\n' || ch == '\r' {
            return None;
        }
        if ch == '@' && is_token_start(text, idx) {
            if spans.iter().any(|s| s.start <= idx && idx < s.end) {
                return None;
            }
            return Some(text[idx + 1..caret].to_string());
        }
    }
    None
}

/// Replaces the `@query` ending at `caret_byte` with the member's label + space.
pub fn insert_mention(
    text: &str,
    caret_byte: usize,
    member: &ChatMember,
    mentions: &[DraftMention],
) -> Option<(String, usize, Vec<DraftMention>)> {
    let caret = clamp_char_boundary(text, caret_byte);
    let query = composing_query(text, caret, mentions)?;
    let start = caret.checked_sub(query.len() + 1)?;
    let label = member_label(member);
    if label.len() <= 1 || label.contains('\n') {
        return None;
    }
    let before = format!("{}{} ", &text[..start], label);
    let next_caret = before.len();
    let mut next_text = before;
    next_text.push_str(&text[caret..]);
    let mut next_mentions = mentions.to_vec();
    next_mentions.push(DraftMention {
        mid: member.mid.clone(),
        all: member.all,
        label,
    });
    let kept = present_mentions(&next_text, &next_mentions);
    Some((next_text, next_caret, kept))
}

/// Drops draft mentions whose label is no longer present in `text`.
pub fn present_mentions(text: &str, mentions: &[DraftMention]) -> Vec<DraftMention> {
    let mut kept: Vec<DraftMention> = Vec::new();
    for m in mentions {
        let before = locate_mentions(text, &kept).len();
        kept.push(m.clone());
        if locate_mentions(text, &kept).len() <= before {
            kept.pop();
        }
    }
    kept
}

/// Converts located draft mentions into LINE `MentionSpan`s (UTF-16 offsets).
pub fn mention_spans_utf16(text: &str, mentions: &[DraftMention]) -> Vec<MentionSpan> {
    locate_mentions(text, mentions)
        .into_iter()
        .map(|l| {
            let start = text[..l.start].encode_utf16().count() as i64;
            let end = text[..l.end].encode_utf16().count() as i64;
            if l.all {
                MentionSpan {
                    start,
                    end,
                    mid: None,
                    all: true,
                }
            } else {
                MentionSpan {
                    start,
                    end,
                    mid: Some(l.mid),
                    all: false,
                }
            }
        })
        .collect()
}

/// If the caret sits immediately after a mention tag, removes the entire tag.
pub fn backspace_mention(
    text: &str,
    caret_byte: usize,
    mentions: &[DraftMention],
) -> Option<(String, usize, Vec<DraftMention>)> {
    let caret = clamp_char_boundary(text, caret_byte);
    let hit = locate_mentions(text, mentions)
        .into_iter()
        .find(|s| s.end == caret)?;
    let mut next = String::with_capacity(text.len().saturating_sub(hit.end - hit.start));
    next.push_str(&text[..hit.start]);
    next.push_str(&text[hit.end..]);
    let kept = present_mentions(&next, mentions);
    Some((next, hit.start, kept))
}

/// Filters candidate members matching `query` (max 8 entries).
pub fn matching_members(members: &[ChatMember], query: &str) -> Vec<ChatMember> {
    let q = query.trim().to_lowercase();
    members
        .iter()
        .filter(|m| {
            if q.is_empty() {
                return true;
            }
            if m.all {
                return "all".contains(&q) || "ทั้งหมด".contains(&q);
            }
            m.name.to_lowercase().contains(&q)
        })
        .take(8)
        .cloned()
        .collect()
}

// ---------------------------------------------------------------------------
// File tray & clipboard helpers (ported from DropTray.tsx / clipboardImage.ts)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DroppedFileKind {
    Image,
    Video,
    File,
}

#[derive(Debug, Clone)]
pub struct DroppedFile {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub kind: DroppedFileKind,
}

pub fn format_file_size(bytes: u64) -> String {
    if bytes < 1_000 {
        format!("{bytes} B")
    } else if bytes < 1_000_000 {
        format!("{} KB", (bytes as f64 / 1_000.0).round() as u64)
    } else if bytes < 1_000_000_000 {
        let mb = bytes as f64 / 1_000_000.0;
        if bytes < 10_000_000 {
            format!("{mb:.1} MB")
        } else {
            format!("{mb:.0} MB")
        }
    } else {
        format!("{:.1} GB", bytes as f64 / 1_000_000_000.0)
    }
}

/// Splits a filename into `(head, tail)` so middle truncation preserves the extension.
pub fn middle_truncate_name(name: &str) -> (String, String) {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= 12 {
        return (name.to_string(), String::new());
    }
    let tail_start = if let Some(dot_byte) = name.rfind('.') {
        let dot_char = name[..dot_byte].chars().count();
        if dot_char > 0 {
            dot_char.saturating_sub(4)
        } else {
            chars.len().saturating_sub(6)
        }
    } else {
        chars.len().saturating_sub(6)
    };
    let head: String = chars[..tail_start].iter().collect();
    let tail: String = chars[tail_start..].iter().collect();
    (head, tail)
}

fn classify_extension(path: &Path) -> DroppedFileKind {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "heic") => DroppedFileKind::Image,
        Some("mp4" | "mov" | "m4v" | "avi" | "mkv" | "webm") => DroppedFileKind::Video,
        _ => DroppedFileKind::File,
    }
}

pub fn classify_dropped_paths(paths: &[PathBuf]) -> Vec<DroppedFile> {
    let mut out = Vec::new();
    for path in paths {
        let Ok(meta) = std::fs::metadata(path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();
        out.push(DroppedFile {
            path: path.clone(),
            name,
            size: meta.len(),
            kind: classify_extension(path),
        });
    }
    out
}

/// Encodes raw RGBA8 pixels into PNG bytes.
pub fn encode_rgba_to_png(width: u32, height: u32, rgba: Vec<u8>) -> Result<Vec<u8>> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| anyhow::anyhow!("invalid image dimensions"))?;
    if rgba.len() < expected {
        return Err(anyhow::anyhow!("clipboard image buffer too short"));
    }
    let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
        ImageBuffer::from_raw(width, height, rgba[..expected].to_vec())
            .ok_or_else(|| anyhow::anyhow!("failed to build image buffer"))?;
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), ImageFormat::Png)?;
    Ok(out)
}

/// Reads an image from the Windows clipboard when present (and skips when plain
/// text is also present so Office/browser text copies paste as text).
fn read_clipboard_image_png() -> Result<Option<Vec<u8>>> {
    let mut clipboard = arboard::Clipboard::new()?;
    let has_text = clipboard
        .get_text()
        .is_ok_and(|t| !t.is_empty());
    if has_text {
        return Ok(None);
    }
    match clipboard.get_image() {
        Ok(img) => {
            if img.width == 0 || img.height == 0 {
                return Ok(None);
            }
            let png = encode_rgba_to_png(
                img.width as u32,
                img.height as u32,
                img.bytes.into_owned(),
            )?;
            Ok(Some(png))
        }
        Err(arboard::Error::ContentNotAvailable) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

#[derive(Debug, Clone)]
struct PendingImage {
    id: u64,
    bytes: Vec<u8>,
    name: String,
    preview: Option<Arc<RenderImage>>,
}

#[derive(Debug, Clone)]
enum RetryKind {
    SendMessage {
        chat_id: String,
        text: String,
        mentions: Vec<DraftMention>,
        reply_to: Option<String>,
        images: Vec<PendingImage>,
        silent: bool,
    },
    SendFiles {
        chat_id: String,
        paths: Vec<String>,
        silent: bool,
    },
}

fn should_apply_send_completion(
    active_chat_id: Option<&str>,
    current_gen: u64,
    origin_chat_id: &str,
    origin_gen: u64,
) -> bool {
    active_chat_id == Some(origin_chat_id) && current_gen == origin_gen
}

#[derive(Debug, Clone)]
struct SendFailure {
    title: String,
    detail: String,
    retry: Option<RetryKind>,
}

/// Events emitted by [`ComposerView`] to its owning [`crate::views::chat_view::ChatView`].
#[derive(Debug, Clone)]
pub enum ComposerEvent {
    ToggleStickers,
    Notice(String),
}

/// Message composer view embedded at the bottom of the active chat pane.
pub struct ComposerView {
    service: LaabService,
    bridge: TokioBridge,
    chat_id: Option<String>,
    is_group: bool,
    disabled: bool,
    members: Option<Vec<ChatMember>>,
    members_loading: bool,
    input: Entity<TextInput>,
    focus_handle: FocusHandle,
    mentions: Vec<DraftMention>,
    pick_index: usize,
    dismissed_at: Option<String>,
    reply_to: Option<Message>,
    reply_sender_name: Option<String>,
    pending_images: Vec<PendingImage>,
    pending_seq: u64,
    dropped_files: Vec<DroppedFile>,
    dragging_count: Option<usize>,
    sticker_open: bool,
    sending: bool,
    send_gen: u64,
    failure: Option<SendFailure>,
    clear_input_on_next_frame: bool,
    restore_text: Option<String>,
    pending_mention_pick: Option<ChatMember>,
}

impl EventEmitter<ComposerEvent> for ComposerView {}

impl ComposerView {
    pub fn new(service: LaabService, bridge: TokioBridge, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextInput::new(cx)
                .with_placeholder("พิมพ์ข้อความ")
                .with_multiline(true)
                .with_min_lines(1)
                .with_max_lines(6)
                .with_font_size(14.0)
                .with_line_height(20.0)
                .with_padding(0.0, 2.0)
                .with_submit_on_enter(true)
        });

        cx.subscribe(&input, |this, inp, event: &TextInputEvent, cx| match event {
            TextInputEvent::Changed(text) => {
                this.mentions = present_mentions(text.as_ref(), &this.mentions);
                this.pick_index = 0;
                let caret = inp.read(cx).cursor_offset();
                let query_open = this.active_mention_query_with(text.as_ref(), caret).is_some();
                if query_open {
                    this.ensure_members_loaded(cx);
                }
                let ranges: Vec<std::ops::Range<usize>> = locate_mentions(text.as_ref(), &this.mentions)
                    .into_iter()
                    .map(|m| m.start..m.end)
                    .collect();
                inp.update(cx, |i, _| {
                    i.set_intercept_arrows(query_open);
                    i.set_mention_ranges(ranges);
                });
                cx.notify();
            }
            TextInputEvent::ArrowDown => {
                let (text, caret) = {
                    let i = inp.read(cx);
                    (i.text().to_string(), i.cursor_offset())
                };
                if let Some((q, _)) = this.active_mention_query_with(&text, caret) {
                    let len = this.mention_candidates(&q).len();
                    if len > 0 {
                        this.pick_index = (this.pick_index + 1) % len;
                        cx.notify();
                    }
                }
            }
            TextInputEvent::ArrowUp => {
                let (text, caret) = {
                    let i = inp.read(cx);
                    (i.text().to_string(), i.cursor_offset())
                };
                if let Some((q, _)) = this.active_mention_query_with(&text, caret) {
                    let len = this.mention_candidates(&q).len();
                    if len > 0 {
                        this.pick_index = (this.pick_index + len - 1) % len;
                        cx.notify();
                    }
                }
            }
            TextInputEvent::Submit(_) => {
                let (text, caret) = {
                    let i = inp.read(cx);
                    (i.text().to_string(), i.cursor_offset())
                };
                if let Some((q, _)) = this.active_mention_query_with(&text, caret) {
                    let candidates = this.mention_candidates(&q);
                    if let Some(member) = candidates
                        .get(this.pick_index)
                        .or_else(|| candidates.first())
                        .cloned()
                    {
                        this.pending_mention_pick = Some(member);
                        cx.notify();
                        return;
                    }
                }
                this.send_current(false, cx);
            }
        })
        .detach();

        let focus_handle = cx.focus_handle();

        Self {
            service,
            bridge,
            chat_id: None,
            is_group: false,
            disabled: false,
            members: None,
            members_loading: false,
            input,
            focus_handle,
            mentions: Vec::new(),
            pick_index: 0,
            dismissed_at: None,
            reply_to: None,
            reply_sender_name: None,
            pending_images: Vec::new(),
            pending_seq: 0,
            dropped_files: Vec::new(),
            dragging_count: None,
            sticker_open: false,
            sending: false,
            send_gen: 0,
            failure: None,
            clear_input_on_next_frame: false,
            restore_text: None,
            pending_mention_pick: None,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        let handle = self.input.read(cx).focus_handle(cx);
        handle.focus(window, cx);
    }

    pub fn set_chat(
        &mut self,
        chat_id: Option<String>,
        is_group: bool,
        disabled: bool,
        window: Option<&Window>,
        cx: &mut Context<Self>,
    ) {
        let changed = self.chat_id != chat_id;
        self.chat_id = chat_id;
        self.is_group = is_group;
        self.disabled = disabled;
        self.input.update(cx, |inp, cx| {
            inp.set_disabled(disabled, cx);
            if changed {
                if let Some(w) = window {
                    inp.clear(w, cx);
                } else {
                    self.clear_input_on_next_frame = true;
                }
            }
        });
        if changed {
            self.mentions.clear();
            self.pick_index = 0;
            self.dismissed_at = None;
            self.reply_to = None;
            self.reply_sender_name = None;
            self.pending_images.clear();
            self.dropped_files.clear();
            self.dragging_count = None;
            self.sending = false;
            self.send_gen = self.send_gen.wrapping_add(1);
            self.failure = None;
            self.restore_text = None;
            self.pending_mention_pick = None;
            self.members = None;
            self.members_loading = false;
            if is_group {
                self.ensure_members_loaded(cx);
            }
        }
        cx.notify();
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled != disabled {
            self.disabled = disabled;
            self.input.update(cx, |inp, cx| {
                inp.set_disabled(disabled, cx);
            });
            cx.notify();
        }
    }

    pub fn set_sticker_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.sticker_open != open {
            self.sticker_open = open;
            cx.notify();
        }
    }

    #[allow(dead_code)]
    pub fn set_reply_to(
        &mut self,
        message: Option<Message>,
        sender_name: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.reply_to = message;
        self.reply_sender_name = sender_name;
        cx.notify();
    }

    pub fn set_dragging_count(&mut self, count: Option<usize>, cx: &mut Context<Self>) {
        if self.dragging_count != count {
            self.dragging_count = count;
            cx.notify();
        }
    }

    pub fn stage_dropped_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        self.dragging_count = None;
        if self.disabled || self.chat_id.is_none() {
            return;
        }
        let files = classify_dropped_paths(paths);
        if files.is_empty() {
            cx.emit(ComposerEvent::Notice(
                "ไม่พบไฟล์ที่รองรับสำหรับแนบส่ง".into(),
            ));
            cx.notify();
            return;
        }
        self.dropped_files = files;
        cx.notify();
    }

    pub fn clear_dropped_files(&mut self, cx: &mut Context<Self>) {
        if !self.dropped_files.is_empty() {
            self.dropped_files.clear();
            cx.notify();
        }
    }

    fn ensure_members_loaded(&mut self, cx: &mut Context<Self>) {
        if !self.is_group || self.members.is_some() || self.members_loading {
            return;
        }
        let Some(chat_id) = self.chat_id.clone() else {
            return;
        };
        self.members_loading = true;
        let service = self.service.clone();
        let bridge = self.bridge.clone();
        let target_chat = chat_id.clone();

        cx.spawn(async move |this, cx| {
            let result = bridge
                .spawn(async move { service.chat_members(&chat_id, false).await })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);

            let _ = this.update(cx, |view, cx| {
                if view.chat_id.as_deref() == Some(target_chat.as_str()) {
                    view.members_loading = false;
                    match result {
                        Ok(list) => view.members = Some(list),
                        Err(err) => {
                            tracing::debug!("failed to load members for {target_chat}: {err:#}");
                            view.members = Some(Vec::new());
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn active_mention_query_with(&self, text: &str, caret: usize) -> Option<(String, String)> {
        if !self.is_group || self.disabled {
            return None;
        }
        let query = composing_query(text, caret, &self.mentions)?;
        let key = format!("{caret}:{query}");
        if self.dismissed_at.as_deref() == Some(key.as_str()) {
            return None;
        }
        Some((query, key))
    }

    fn mention_candidates(&self, query: &str) -> Vec<ChatMember> {
        let mut pool = Vec::with_capacity(1 + self.members.as_ref().map_or(0, Vec::len));
        pool.push(all_member());
        if let Some(members) = &self.members {
            pool.extend(members.iter().cloned());
        }
        matching_members(&pool, query)
    }

    fn pick_mention(
        &mut self,
        member: &ChatMember,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (text, caret) = {
            let inp = self.input.read(cx);
            (inp.text().to_string(), inp.cursor_offset())
        };
        let Some((next_text, next_caret, next_mentions)) =
            insert_mention(&text, caret, member, &self.mentions)
        else {
            return;
        };
        let ranges: Vec<std::ops::Range<usize>> = locate_mentions(&next_text, &next_mentions)
            .into_iter()
            .map(|m| m.start..m.end)
            .collect();
        self.mentions = next_mentions;
        self.dismissed_at = None;
        self.pick_index = 0;
        self.input.update(cx, |inp, cx| {
            inp.set_intercept_arrows(false);
            inp.set_mention_ranges(ranges);
            inp.set_text_and_cursor(SharedString::from(next_text), next_caret, window, cx);
            inp.focus(window, cx);
        });
        cx.notify();
    }

    fn open_file_dialog(&mut self, cx: &mut Context<Self>) {
        if self.disabled || self.chat_id.is_none() {
            return;
        }
        let bridge = self.bridge.clone();
        cx.spawn(async move |this, cx| {
            let picked = bridge
                .spawn(async move { rfd::AsyncFileDialog::new().pick_files().await })
                .await
                .ok()
                .flatten();

            let Some(handles) = picked else {
                return;
            };
            let paths: Vec<String> = handles
                .into_iter()
                .map(|h| h.path().to_string_lossy().into_owned())
                .collect();
            if paths.is_empty() {
                return;
            }
            let _ = this.update(cx, |view, cx| {
                view.send_files(paths, false, cx);
            });
        })
        .detach();
    }

    fn try_paste_clipboard_image(&mut self, cx: &mut Context<Self>) -> bool {
        if self.disabled || self.chat_id.is_none() {
            return false;
        }
        let png = match read_clipboard_image_png() {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return false,
            Err(err) => {
                self.failure = Some(SendFailure {
                    title: "วางรูปไม่สำเร็จ".into(),
                    detail: err.to_string(),
                    retry: None,
                });
                cx.notify();
                return true;
            }
        };

        let svg_renderer = cx.svg_renderer();
        let preview = image_cache::decode_to_render_image(png.clone(), &svg_renderer).ok();
        self.pending_seq += 1;
        let id = self.pending_seq;
        self.pending_images.push(PendingImage {
            id,
            bytes: png,
            name: if id == 1 {
                "paste.png".into()
            } else {
                format!("paste-{id}.png")
            },
            preview,
        });
        cx.notify();
        true
    }

    fn send_files(&mut self, paths: Vec<String>, silent: bool, cx: &mut Context<Self>) {
        let Some(chat_id) = self.chat_id.clone() else {
            return;
        };
        self.dispatch_send_files(chat_id, paths, silent, cx);
    }

    fn dispatch_send_files(
        &mut self,
        chat_id: String,
        paths: Vec<String>,
        silent: bool,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() || self.sending || self.disabled {
            return;
        }
        self.send_gen = self.send_gen.wrapping_add(1);
        let origin_gen = self.send_gen;
        let origin_chat = chat_id.clone();

        self.sending = true;
        self.failure = None;
        cx.notify();

        let service = self.service.clone();
        let bridge = self.bridge.clone();
        let total = paths.len();

        cx.spawn(async move |this, cx| {
            let failed = bridge
                .spawn(async move {
                    let mut failures: Vec<(String, String)> = Vec::new();
                    for path in paths {
                        if let Err(err) = service.send_file(&chat_id, &path, silent).await {
                            failures.push((path, err.to_string()));
                        }
                    }
                    failures
                })
                .await
                .unwrap_or_default();

            let _ = this.update(cx, |view, cx| {
                if !should_apply_send_completion(
                    view.chat_id.as_deref(),
                    view.send_gen,
                    &origin_chat,
                    origin_gen,
                ) {
                    return;
                }
                view.sending = false;
                if failed.is_empty() {
                    view.failure = None;
                } else {
                    let sent_ok = total.saturating_sub(failed.len());
                    let title = if total > 1 {
                        format!("ส่งแล้ว {sent_ok} จาก {total} ไฟล์")
                    } else {
                        "ยังไม่ได้ส่งไฟล์นี้".into()
                    };
                    let detail = failed
                        .iter()
                        .map(|(_, err)| err.as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    let retry_paths = failed.into_iter().map(|(p, _)| p).collect();
                    view.failure = Some(SendFailure {
                        title,
                        detail,
                        retry: Some(RetryKind::SendFiles {
                            chat_id: origin_chat,
                            paths: retry_paths,
                            silent,
                        }),
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn send_dropped_tray(&mut self, cx: &mut Context<Self>) {
        if self.dropped_files.is_empty() {
            return;
        }
        let paths: Vec<String> = self
            .dropped_files
            .drain(..)
            .map(|f| f.path.to_string_lossy().into_owned())
            .collect();
        self.send_files(paths, false, cx);
    }

    fn send_current(&mut self, silent: bool, cx: &mut Context<Self>) {
        let Some(chat_id) = self.chat_id.clone() else {
            return;
        };
        if self.sending || self.disabled {
            return;
        }

        let raw_text = self.input.read(cx).text().to_string();
        let trimmed_end = raw_text.trim_end().to_string();
        let has_text = !trimmed_end.trim().is_empty();
        let has_images = !self.pending_images.is_empty();

        if !has_text && !has_images {
            return;
        }

        let reply_to = self.reply_to.as_ref().map(|m| m.id.clone());
        let saved_mentions = self.mentions.clone();
        let images = self.pending_images.clone();

        // Clear on the next paint frame immediately (before async send finishes)
        // so typing a follow-up message while the request is in flight is not wiped.
        self.clear_input_on_next_frame = true;
        self.dispatch_send_message(
            chat_id,
            trimmed_end,
            saved_mentions,
            reply_to,
            images,
            silent,
            cx,
        );
    }

    fn send_current_with_window(
        &mut self,
        silent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(chat_id) = self.chat_id.clone() else {
            return;
        };
        if self.sending || self.disabled {
            return;
        }

        let raw_text = self.input.read(cx).text().to_string();
        let trimmed_end = raw_text.trim_end().to_string();
        let has_text = !trimmed_end.trim().is_empty();
        let has_images = !self.pending_images.is_empty();

        if !has_text && !has_images {
            return;
        }

        let reply_to = self.reply_to.as_ref().map(|m| m.id.clone());
        let saved_mentions = self.mentions.clone();
        let images = self.pending_images.clone();

        self.input.update(cx, |inp, cx| inp.clear(window, cx));
        self.dispatch_send_message(
            chat_id,
            trimmed_end,
            saved_mentions,
            reply_to,
            images,
            silent,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_send_message(
        &mut self,
        chat_id: String,
        trimmed_end: String,
        saved_mentions: Vec<DraftMention>,
        reply_to: Option<String>,
        images: Vec<PendingImage>,
        silent: bool,
        cx: &mut Context<Self>,
    ) {
        if self.sending || self.disabled {
            return;
        }

        let has_text = !trimmed_end.trim().is_empty();
        let has_images = !images.is_empty();
        if !has_text && !has_images {
            return;
        }

        let spans = mention_spans_utf16(&trimmed_end, &saved_mentions);
        let had_images = has_images;

        self.send_gen = self.send_gen.wrapping_add(1);
        let origin_gen = self.send_gen;
        let origin_chat = chat_id.clone();

        self.sending = true;
        self.failure = None;
        self.mentions.clear();
        self.pick_index = 0;
        self.dismissed_at = None;
        self.restore_text = None;
        cx.notify();

        let service = self.service.clone();
        let bridge = self.bridge.clone();
        let reply_for_send = reply_to.clone();

        cx.spawn(async move |this, cx| {
            let text_for_send = trimmed_end.clone();
            let result = bridge
                .spawn(async move {
                    let mut sent_ids = Vec::new();
                    let mut first_err: Option<anyhow::Error> = None;
                    for img in &images {
                        if first_err.is_some() {
                            break;
                        }
                        match service
                            .send_image(&chat_id, img.bytes.clone(), Some(&img.name))
                            .await
                        {
                            Ok(()) => sent_ids.push(img.id),
                            Err(err) => first_err = Some(err),
                        }
                    }
                    if let Some(err) = first_err {
                        return (sent_ids, images, Err(err));
                    }
                    if has_text {
                        if let Err(err) = service
                            .send_text(
                                &chat_id,
                                &text_for_send,
                                spans,
                                reply_for_send,
                                None,
                                silent,
                            )
                            .await
                        {
                            return (sent_ids, images, Err(err));
                        }
                    }
                    (sent_ids, images, Ok(()))
                })
                .await
                .unwrap_or_else(|e| {
                    (
                        Vec::new(),
                        Vec::new(),
                        Err(anyhow::anyhow!("task failed: {e}")),
                    )
                });

            let _ = this.update(cx, |view, cx| {
                if !should_apply_send_completion(
                    view.chat_id.as_deref(),
                    view.send_gen,
                    &origin_chat,
                    origin_gen,
                ) {
                    return;
                }
                view.sending = false;
                let (sent_ids, images, outcome) = result;
                if !sent_ids.is_empty() {
                    view.pending_images.retain(|i| !sent_ids.contains(&i.id));
                }
                match outcome {
                    Ok(()) => {
                        view.reply_to = None;
                        view.reply_sender_name = None;
                        view.failure = None;
                    }
                    Err(err) => {
                        let remaining_images: Vec<PendingImage> = images
                            .into_iter()
                            .filter(|i| !sent_ids.contains(&i.id))
                            .collect();
                        view.mentions = saved_mentions.clone();
                        view.restore_text = if has_text {
                            Some(trimmed_end.clone())
                        } else {
                            None
                        };
                        view.failure = Some(SendFailure {
                            title: if had_images {
                                "ส่งรูปหรือข้อความไม่สำเร็จ".into()
                            } else {
                                "ยังไม่ได้ส่งข้อความนี้".into()
                            },
                            detail: err.to_string(),
                            retry: Some(RetryKind::SendMessage {
                                chat_id: origin_chat,
                                text: trimmed_end,
                                mentions: saved_mentions,
                                reply_to,
                                images: remaining_images,
                                silent,
                            }),
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn handle_retry(&mut self, retry: RetryKind, cx: &mut Context<Self>) {
        match retry {
            RetryKind::SendMessage {
                chat_id,
                text,
                mentions,
                reply_to,
                images,
                silent,
            } => {
                if self.chat_id.as_deref() != Some(chat_id.as_str()) {
                    return;
                }
                if !text.is_empty() && self.input.read(cx).text().trim_end() == text.as_str() {
                    self.clear_input_on_next_frame = true;
                }
                self.dispatch_send_message(chat_id, text, mentions, reply_to, images, silent, cx);
            }
            RetryKind::SendFiles {
                chat_id,
                paths,
                silent,
            } => {
                if self.chat_id.as_deref() != Some(chat_id.as_str()) {
                    return;
                }
                self.dispatch_send_files(chat_id, paths, silent, cx);
            }
        }
    }

    fn handle_capture_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let mods = &event.keystroke.modifiers;
        let plain = !mods.control && !mods.alt && !mods.platform && !mods.shift;
        let alt_only = mods.alt && !mods.control && !mods.platform && !mods.shift;

        let (text, caret, sel_empty, has_marked) = {
            let inp = self.input.read(cx);
            let sel = inp.selected_range();
            (
                inp.text().to_string(),
                inp.cursor_offset(),
                sel.is_empty(),
                inp.marked_range().is_some(),
            )
        };
        if has_marked {
            return;
        }

        let mention_state = self.active_mention_query_with(&text, caret);
        let candidates = mention_state
            .as_ref()
            .map(|(q, _)| self.mention_candidates(q))
            .unwrap_or_default();
        let picker_open = mention_state.is_some();

        if picker_open && !candidates.is_empty() && plain {
            match key {
                "down" => {
                    self.pick_index = (self.pick_index + 1) % candidates.len();
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "up" => {
                    self.pick_index = (self.pick_index + candidates.len() - 1) % candidates.len();
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "enter" | "tab" => {
                    let chosen = candidates
                        .get(self.pick_index)
                        .or_else(|| candidates.first())
                        .cloned();
                    if let Some(member) = chosen {
                        self.pick_mention(&member, window, cx);
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }

        if key == "escape" {
            if picker_open && let Some((_, dismiss_key)) = mention_state {
                self.dismissed_at = Some(dismiss_key);
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if !self.dropped_files.is_empty() {
                self.dropped_files.clear();
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if self.reply_to.is_some() {
                self.reply_to = None;
                self.reply_sender_name = None;
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }

        if key == "enter" && (plain || alt_only) && !picker_open {
            let has_images = !self.pending_images.is_empty();
            let has_text = !text.trim().is_empty();
            if has_images || has_text {
                window.prevent_default();
                cx.stop_propagation();
                self.send_current_with_window(alt_only, window, cx);
                return;
            }
        }

        if key == "backspace" && plain && sel_empty {
            if let Some((next_text, next_caret, next_mentions)) =
                backspace_mention(&text, caret, &self.mentions)
            {
                self.mentions = next_mentions;
                self.input.update(cx, |inp, cx| {
                    inp.set_text_and_cursor(SharedString::from(next_text), next_caret, window, cx);
                });
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
            }
        }
    }

    pub fn render_themed(
        &mut self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(member) = self.pending_mention_pick.take() {
            self.pick_mention(&member, window, cx);
        }
        if self.clear_input_on_next_frame {
            self.clear_input_on_next_frame = false;
            self.input.update(cx, |inp, cx| inp.clear(window, cx));
        }
        if let Some(restore) = self.restore_text.take() {
            let empty = self.input.read(cx).text().is_empty();
            if empty {
                self.input.update(cx, |inp, cx| {
                    inp.set_text_and_cursor(SharedString::from(restore), usize::MAX, window, cx);
                });
            }
        }

        let (text, caret) = {
            let inp = self.input.read(cx);
            (inp.text().to_string(), inp.cursor_offset())
        };
        let has_sendable = !text.trim().is_empty() || !self.pending_images.is_empty();
        let mention_query = self.active_mention_query_with(&text, caret);
        let mention_candidates = mention_query
            .as_ref()
            .map(|(q, _)| self.mention_candidates(q))
            .unwrap_or_default();

        let mut root = div()
            .id("composer-root")
            .track_focus(&self.focus_handle)
            .relative()
            .flex_shrink_0()
            .bg(theme.chat)
            .border_t_1()
            .border_color(theme.separator)
            .px(px(14.0))
            .pt(px(10.0))
            .pb(px(8.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                this.handle_capture_key_down(ev, window, cx);
            }))
            .capture_action(cx.listener(|this, _: &text_input::Paste, _, cx| {
                if this.try_paste_clipboard_image(cx) {
                    cx.stop_propagation();
                }
            }))
            .on_click(cx.listener(|this, _, window, cx| {
                this.focus(window, cx);
            }));

        if let Some(count) = self.dragging_count {
            root = root.child(self.render_drop_dock(count, theme));
        }

        if !self.dropped_files.is_empty() {
            root = root.child(self.render_drop_tray(theme, cx));
        }

        if mention_query.is_some() {
            root = root.child(self.render_mention_popup(mention_candidates, theme, cx));
        }

        if let Some(failure) = self.failure.clone() {
            root = root.child(self.render_failure_banner(failure, theme, cx));
        }

        if let Some(reply) = self.reply_to.clone() {
            root = root.child(self.render_reply_bar(&reply, theme, cx));
        }

        if !self.pending_images.is_empty() {
            root = root.child(self.render_pending_images(theme, cx));
        }

        // Input field (rendered inline so `composer-root`'s `capture_key_down`
        // intercepts Enter / Down / Up / Esc / Backspace ahead of TextInput).
        root = root.child(
            div()
                .w_full()
                .min_h(px(26.0))
                .max_h(px(124.0))
                .child(
                    self.input.update(cx, |inp, cx| {
                        inp.render_themed(theme, window, cx).into_any_element()
                    }),
                ),
        );

        // Bottom toolbar
        let sending = self.sending;
        let disabled = self.disabled;
        let sticker_open = self.sticker_open;

        let toolbar = div()
            .mt(px(2.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .id("composer-attach-btn")
                    .w(px(32.0))
                    .h(px(32.0))
                    .rounded(px(8.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(disabled, |el| el.opacity(0.4))
                    .hover(|s| s.bg(theme.row_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_file_dialog(cx);
                    }))
                    .child(icon(IconName::Paperclip, 18.0, theme.secondary)),
            )
            .child(div().flex_1())
            .when(has_sendable, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .mr(px(4.0))
                        .text_size(px(11.0))
                        .text_color(theme.secondary)
                        .child("Enter ส่ง")
                        .child(div().w(px(1.0)).h(px(10.0)).bg(theme.separator))
                        .child("Alt+Enter ส่งเงียบ"),
                )
            })
            .child(
                div()
                    .id("composer-sticker-btn")
                    .w(px(32.0))
                    .h(px(32.0))
                    .rounded(px(8.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(disabled, |el| el.opacity(0.4))
                    .hover(|s| s.bg(theme.row_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.disabled {
                            return;
                        }
                        cx.stop_propagation();
                        cx.emit(ComposerEvent::ToggleStickers);
                    }))
                    .child(icon(
                        IconName::Smile,
                        19.0,
                        if sticker_open {
                            theme.line_green
                        } else {
                            theme.secondary
                        },
                    )),
            )
            .when(has_sendable, |el| {
                el.child(
                    div()
                        .id("composer-send-btn")
                        .h(px(30.0))
                        .px(px(12.0))
                        .rounded(px(8.0))
                        .bg(theme.line_green)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(0xffffff))
                        .when(sending || disabled, |b| b.opacity(0.5))
                        .hover(|s| s.opacity(0.9))
                        .on_click(cx.listener(|this, ev: &gpui::ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.send_current_with_window(ev.modifiers().alt, window, cx);
                        }))
                        .child(if sending { "กำลังส่ง…" } else { "ส่ง" }),
                )
            });

        root.child(toolbar).into_any_element()
    }

    fn render_mention_popup(
        &self,
        candidates: Vec<ChatMember>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut box_el = div()
            .id("composer-mention-popup")
            .absolute()
            .left(px(12.0))
            .right(px(12.0))
            .bottom_full()
            .mb(px(4.0))
            .max_h(px(216.0))
            .overflow_y_scroll()
            .rounded(px(12.0))
            .bg(theme.popover)
            .border_1()
            .border_color(theme.separator)
            .shadow_lg()
            .py(px(4.0));

        if self.members.is_none() {
            box_el = box_el.child(
                div()
                    .px(px(14.0))
                    .py(px(10.0))
                    .text_size(px(13.0))
                    .text_color(theme.secondary)
                    .child("กำลังโหลดสมาชิก…"),
            );
        } else if candidates.is_empty() {
            box_el = box_el.child(
                div()
                    .px(px(14.0))
                    .py(px(10.0))
                    .text_size(px(13.0))
                    .text_color(theme.secondary)
                    .child("ไม่พบสมาชิก"),
            );
        } else {
            for (idx, member) in candidates.into_iter().enumerate() {
                let selected = idx == self.pick_index;
                let title = member_title(&member);
                let click_member = member.clone();
                let row = div()
                    .id(("mention-candidate", idx))
                    .h(px(40.0))
                    .px(px(14.0))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .when(selected, |el| el.bg(theme.field))
                    .hover(|s| s.bg(theme.row_hover))
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |this, _, window, cx| {
                        this.pick_mention(&click_member, window, cx);
                    }))
                    .child(if member.all {
                        div()
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded_full()
                            .bg(theme.line_green)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0xffffff))
                            .child("@")
                            .into_any_element()
                    } else {
                        render_avatar(AvatarProps::new(&member.mid, &title, 28.0), theme, cx)
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.0))
                            .text_color(theme.primary)
                            .child(title),
                    );
                box_el = box_el.child(row);
            }
        }

        box_el.into_any_element()
    }

    fn render_failure_banner(
        &self,
        failure: SendFailure,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut bg = theme.badge_red;
        bg.a = 0.12;
        let mut border = theme.badge_red;
        border.a = 0.30;

        div()
            .id("composer-failure-banner")
            .mx(px(-14.0))
            .mt(px(-10.0))
            .mb(px(4.0))
            .px(px(14.0))
            .py(px(8.0))
            .bg(bg)
            .border_b_1()
            .border_color(border)
            .flex()
            .flex_row()
            .items_start()
            .gap(px(10.0))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.badge_red)
                            .child(failure.title),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.primary)
                            .child(failure.detail),
                    ),
            )
            .when_some(failure.retry, |el, retry| {
                el.child(
                    div()
                        .id("composer-failure-retry")
                        .h(px(28.0))
                        .px(px(10.0))
                        .rounded(px(6.0))
                        .bg(theme.badge_red)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(0xffffff))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.handle_retry(retry.clone(), cx);
                        }))
                        .child("ลองอีกครั้ง"),
                )
            })
            .child(
                div()
                    .id("composer-failure-close")
                    .w(px(24.0))
                    .h(px(28.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(15.0))
                    .text_color(theme.secondary)
                    .hover(|s| s.text_color(theme.primary))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.failure = None;
                        cx.notify();
                    }))
                    .child("×"),
            )
            .into_any_element()
    }

    fn render_reply_bar(
        &self,
        reply: &Message,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let sender = self
            .reply_sender_name
            .clone()
            .unwrap_or_else(|| if reply.mine { "คุณ".into() } else { "ข้อความ".into() });
        let snippet = if !reply.text.is_empty() {
            reply.text.split_whitespace().collect::<Vec<_>>().join(" ")
        } else {
            match reply.content_type.as_str() {
                "IMAGE" => "รูปภาพ".into(),
                "VIDEO" => "วิดีโอ".into(),
                "STICKER" => "สติกเกอร์".into(),
                "FILE" => reply.file_name.clone().unwrap_or_else(|| "ไฟล์".into()),
                "AUDIO" => "ข้อความเสียง".into(),
                _ => "ข้อความ".into(),
            }
        };
        let avatar_id = if reply.mine {
            reply.sender_id.clone().unwrap_or_else(|| "me".into())
        } else {
            reply.sender_id.clone().unwrap_or_default()
        };

        div()
            .id("composer-reply-bar")
            .mx(px(-14.0))
            .mt(px(-10.0))
            .mb(px(4.0))
            .px(px(14.0))
            .py(px(8.0))
            .border_b_1()
            .border_color(theme.separator)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(render_avatar(AvatarProps::new(&avatar_id, &sender, 24.0), theme, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.primary)
                            .child(sender),
                    )
                    .child(
                        div()
                            .overflow_hidden()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(theme.secondary)
                            .child(snippet),
                    ),
            )
            .child(
                div()
                    .id("composer-reply-cancel")
                    .w(px(24.0))
                    .h(px(24.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(15.0))
                    .text_color(theme.secondary)
                    .hover(|s| s.bg(theme.row_hover).text_color(theme.primary))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.reply_to = None;
                        this.reply_sender_name = None;
                        cx.notify();
                    }))
                    .child("×"),
            )
            .into_any_element()
    }

    fn render_pending_images(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let count = self.pending_images.len();
        let mut strip = div()
            .id("composer-pending-images-strip")
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .overflow_x_scroll();

        for img_item in &self.pending_images {
            let id = img_item.id;
            let card = div()
                .relative()
                .flex_shrink_0()
                .rounded(px(6.0))
                .overflow_hidden()
                .bg(theme.chat)
                .child(if let Some(tex) = img_item.preview.clone() {
                    img(ImageSource::Render(tex))
                        .max_w(px(112.0))
                        .max_h(px(80.0))
                        .object_fit(ObjectFit::Contain)
                        .into_any_element()
                } else {
                    div()
                        .w(px(80.0))
                        .h(px(64.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(11.0))
                        .text_color(theme.secondary)
                        .child(img_item.name.clone())
                        .into_any_element()
                })
                .child(
                    div()
                        .id(("remove-pending-img", id))
                        .absolute()
                        .top(px(3.0))
                        .right(px(3.0))
                        .w(px(20.0))
                        .h(px(20.0))
                        .rounded_full()
                        .bg(hsla(0.0, 0.0, 0.0, 0.6))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.0))
                        .text_color(rgb(0xffffff))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.pending_images.retain(|i| i.id != id);
                            cx.notify();
                        }))
                        .child("×"),
                );
            strip = strip.child(card);
        }

        div()
            .id("composer-pending-images")
            .p(px(8.0))
            .rounded(px(8.0))
            .bg(theme.field)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(strip)
            .child(
                div()
                    .id("composer-clear-images")
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .text_color(theme.secondary)
                    .hover(|s| s.text_color(theme.primary))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.pending_images.clear();
                        cx.notify();
                    }))
                    .child("ลบ"),
            )
            .child(
                div()
                    .id("composer-send-images")
                    .px(px(12.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .bg(theme.line_green)
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xffffff))
                    .on_click(cx.listener(|this, ev: &gpui::ClickEvent, window, cx| {
                        this.send_current_with_window(ev.modifiers().alt, window, cx);
                    }))
                    .child(if count > 1 {
                        format!("ส่ง {count} รูป")
                    } else {
                        "ส่งรูป".into()
                    }),
            )
            .into_any_element()
    }

    fn render_drop_dock(&self, count: usize, theme: Theme) -> AnyElement {
        let mut tint = theme.line_green;
        tint.a = 0.14;
        div()
            .absolute()
            .left(px(8.0))
            .right(px(8.0))
            .bottom_full()
            .h(px(56.0))
            .px(px(16.0))
            .rounded_t(px(16.0))
            .bg(tint)
            .border_2()
            .border_color(theme.line_green)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.line_green)
                    .child(icon(IconName::Paperclip, 16.0, theme.line_green))
                    .child("ปล่อยเพื่อแนบไฟล์"),
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.line_green)
                    .child(if count > 0 {
                        format!("{count} ไฟล์")
                    } else {
                        String::new()
                    }),
            )
            .into_any_element()
    }

    fn render_drop_tray(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let total_bytes: u64 = self.dropped_files.iter().map(|f| f.size).sum();
        let count = self.dropped_files.len();

        let mut list = div()
            .id("drop-tray-list")
            .w_full()
            .flex()
            .flex_row()
            .gap(px(8.0))
            .overflow_x_scroll()
            .pb(px(2.0));

        for (idx, file) in self.dropped_files.iter().enumerate() {
            let remove_path = file.path.clone();
            let (head, tail) = middle_truncate_name(&file.name);
            let thumb = match file.kind {
                DroppedFileKind::Image => {
                    if let Some(rendered) = image_cache::get_local_file(&file.path, cx) {
                        img(ImageSource::Render(rendered))
                            .w(px(84.0))
                            .h(px(84.0))
                            .rounded(px(6.0))
                            .object_fit(ObjectFit::Cover)
                            .into_any_element()
                    } else {
                        div()
                            .w(px(84.0))
                            .h(px(84.0))
                            .rounded(px(6.0))
                            .bg(theme.field)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(IconName::Photo, 24.0, theme.secondary))
                            .into_any_element()
                    }
                }
                DroppedFileKind::Video => div()
                    .w(px(84.0))
                    .h(px(84.0))
                    .rounded(px(6.0))
                    .bg(hsla(0.68, 0.65, 0.6, 0.16))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(IconName::Play, 22.0, rgb(0x6c5ce7).into()))
                    .into_any_element(),
                DroppedFileKind::File => div()
                    .w(px(84.0))
                    .h(px(84.0))
                    .rounded(px(6.0))
                    .bg(hsla(0.40, 0.90, 0.40, 0.14))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(IconName::Doc, 24.0, theme.line_green))
                    .into_any_element(),
            };

            let card = div()
                .relative()
                .w(px(100.0))
                .flex_shrink_0()
                .p(px(8.0))
                .rounded(px(10.0))
                .bg(theme.row_hover)
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(thumb)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .text_size(px(11.0))
                        .text_color(theme.primary)
                        .child(div().min_w_0().truncate().child(head))
                        .when(!tail.is_empty(), |el| el.child(div().flex_shrink_0().child(tail))),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme.secondary)
                        .child(format_file_size(file.size)),
                )
                .child(
                    div()
                        .id(("drop-tray-remove", idx))
                        .absolute()
                        .top(px(4.0))
                        .right(px(4.0))
                        .w(px(20.0))
                        .h(px(20.0))
                        .rounded_full()
                        .bg(hsla(0.0, 0.0, 0.0, 0.6))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.0))
                        .text_color(rgb(0xffffff))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.dropped_files.retain(|f| f.path != remove_path);
                            cx.notify();
                        }))
                        .child("×"),
                );
            list = list.child(card);
        }

        div()
            .id("composer-drop-tray")
            .absolute()
            .left(px(12.0))
            .right(px(12.0))
            .bottom_full()
            .mb(px(8.0))
            .p(px(10.0))
            .rounded(px(14.0))
            .bg(theme.popover)
            .border_1()
            .border_color(theme.separator)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.primary)
                            .child(format!("{count} ไฟล์ · {}", format_file_size(total_bytes))),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("drop-tray-cancel")
                            .h(px(28.0))
                            .px(px(10.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .text_size(px(12.5))
                            .text_color(theme.secondary)
                            .hover(|s| s.bg(theme.row_hover).text_color(theme.primary))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.clear_dropped_files(cx);
                            }))
                            .child("ยกเลิก"),
                    )
                    .child(
                        div()
                            .id("drop-tray-send")
                            .h(px(28.0))
                            .px(px(12.0))
                            .rounded(px(6.0))
                            .bg(theme.line_green)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(0xffffff))
                            .hover(|s| s.opacity(0.9))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.send_dropped_tray(cx);
                            }))
                            .child(format!("ส่ง {count} ไฟล์")),
                    ),
            )
            .child(list)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(mid: &str, name: &str) -> ChatMember {
        ChatMember {
            mid: mid.into(),
            name: name.into(),
            all: false,
            picture: None,
            invited: false,
        }
    }

    #[test]
    fn composing_query_detects_at_mentions_with_thai_text() {
        assert_eq!(composing_query("สวัสดี @อร", "สวัสดี @อร".len(), &[]), Some("อร".into()));
        assert_eq!(composing_query("@", 1, &[]), Some("".into()));
        assert_eq!(composing_query("foo@bar", "foo@bar".len(), &[]), None);
        assert_eq!(composing_query("สวัสดี @All\n@", "สวัสดี @All\n@".len(), &[]), Some("".into()));

        // Completed mention should not reopen as a query.
        let inserted = insert_mention("สวัสดี @อ", "สวัสดี @อ".len(), &member("u1", "อาร์ม"), &[])
            .unwrap();
        assert_eq!(inserted.0, "สวัสดี @อาร์ม ");
        assert_eq!(composing_query(&inserted.0, inserted.1, &inserted.2), None);
    }

    #[test]
    fn mention_utf16_spans_match_thai_and_emoji_offsets() {
        let text = "😀 @อาร์ม ดีครับ";
        let mentions = vec![DraftMention {
            mid: "u1".into(),
            all: false,
            label: "@อาร์ม".into(),
        }];
        let spans = mention_spans_utf16(text, &mentions);
        assert_eq!(spans.len(), 1);
        // "😀 " is 2 + 1 = 3 UTF-16 units; "@อาร์ม" is 6 UTF-16 units.
        assert_eq!(spans[0].start, 3);
        assert_eq!(spans[0].end, 9);
        assert_eq!(spans[0].mid.as_deref(), Some("u1"));
    }

    #[test]
    fn backspace_mention_removes_entire_tag() {
        let text = "สวัสดี @อาร์ม ครับ";
        let mentions = vec![DraftMention {
            mid: "u1".into(),
            all: false,
            label: "@อาร์ม".into(),
        }];
        let end = text.find(" ครับ").unwrap();
        let (next, caret, kept) = backspace_mention(text, end, &mentions).unwrap();
        assert_eq!(next, "สวัสดี  ครับ");
        assert_eq!(caret, "สวัสดี ".len());
        assert!(kept.is_empty());
    }

    #[test]
    fn matching_members_filters_all_and_thai_names() {
        let list = vec![
            all_member(),
            member("u1", "อาร์ม"),
            member("u2", "กันยา"),
            member("u3", "Nara"),
        ];
        assert_eq!(matching_members(&list, "ทั้ง").len(), 1);
        assert_eq!(matching_members(&list, "all").len(), 1);
        assert_eq!(matching_members(&list, "อาร์").len(), 1);
        assert_eq!(matching_members(&list, "nara").len(), 1);
    }

    #[test]
    fn format_size_and_middle_truncate_work() {
        assert_eq!(format_file_size(512), "512 B");
        assert_eq!(format_file_size(12_400), "12 KB");
        assert_eq!(format_file_size(2_340_000), "2.3 MB");
        assert_eq!(format_file_size(15_000_000), "15 MB");
        assert_eq!(format_file_size(1_500_000_000), "1.5 GB");

        let (head, tail) = middle_truncate_name("สรุปรายงานประชุมประจำเดือน.pdf");
        assert!(tail.ends_with(".pdf"));
        assert!(!head.is_empty());
    }

    #[test]
    fn encode_rgba_to_png_roundtrips_dimensions() {
        let rgba = vec![255, 0, 128, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255];
        let png = encode_rgba_to_png(2, 2, rgba).unwrap();
        let decoded = image::load_from_memory(&png).unwrap();
        assert_eq!(decoded.width(), 2);
        assert_eq!(decoded.height(), 2);
    }

    #[test]
    fn backspace_mention_in_middle_preserves_caret_position() {
        let mentions = vec![DraftMention {
            mid: "u1".into(),
            all: false,
            label: "@อาร์ม".into(),
        }];
        let text = "สวัสดี @อาร์ม ไปกินข้าว";
        let caret = text.find(" ไปกินข้าว").unwrap();
        let (next, next_caret, kept) = backspace_mention(text, caret, &mentions).unwrap();
        assert_eq!(next, "สวัสดี  ไปกินข้าว");
        assert_eq!(next_caret, "สวัสดี ".len());
        assert_eq!(&next[..next_caret], "สวัสดี ");
        assert!(kept.is_empty());
    }

    #[test]
    fn send_completion_guard_rejects_other_chat_or_stale_generation() {
        assert!(should_apply_send_completion(Some("c1"), 3, "c1", 3));
        assert!(!should_apply_send_completion(Some("c2"), 3, "c1", 3));
        assert!(!should_apply_send_completion(None, 3, "c1", 3));
        assert!(!should_apply_send_completion(Some("c1"), 4, "c1", 3));
    }
}
