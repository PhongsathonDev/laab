//! Timeline row models, grouping/read-mark logic, and native GPUI rendering
//! for text bubbles, notices, date dividers, timestamps, and `ReadMark`.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use gpui::{
    AnyElement, App, FontWeight, ImageSource, InteractiveElement, IntoElement, MouseButton,
    ObjectFit, ParentElement, Pixels, Point, StatefulInteractiveElement, Styled, StyledImage,
    Window, div, hsla, img, prelude::FluentBuilder, px, rgb,
};
use laab_core::model::Message;
use laab_core::reads::{compare_ids, is_numeric_id};

use crate::components::audio_player::{AudioToggleCallback, render_audio_player};
use crate::components::avatar::{AvatarProps, render_avatar};
use crate::components::flex_card::{FlexActionCallback, parse_flex, render_flex_card};
use crate::components::icons::{IconName, icon};
use crate::components::link_card::{self, preview_url, render_link_card};
use crate::components::reactions::render_reaction_badge;
use crate::components::rich_text::{MentionCallback, render_rich_text_with_search};
use crate::image_cache;
use crate::runtime::TokioBridge;
use crate::theme::Theme;
use crate::util::time::{clock, day_header, same_day};

/// Reader identity attached to a message's `ReadMark`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReaderInfo {
    pub mid: String,
    pub name: String,
}

/// Centered system/event notice metadata parsed from a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeInfo {
    pub time: Option<String>,
    pub text: String,
    pub link_text: Option<String>,
}

/// Shared UI callback carrying a string payload (notice text or message ID).
pub type StringCallback = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// Shared UI callback with no payload.
pub type UnitCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// A single virtualized item inside [`crate::views::timeline::TimelineView`].
#[derive(Debug, Clone)]
pub enum TimelineRow {
    DateDivider {
        label: String,
    },
    UnreadDivider,
    Notice {
        info: NoticeInfo,
    },
    Message {
        message: Box<Message>,
        run_start: bool,
        readers: Vec<ReaderInfo>,
    },
    PhotoGroup {
        photos: Vec<Message>,
        run_start: bool,
        readers: Vec<ReaderInfo>,
    },
}

/// Parsed album card details from a `POSTNOTIFICATION` message's metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct AlbumCardInfo {
    pub title: String,
    pub oid: Option<String>,
    pub video: bool,
    pub count: usize,
    pub aspect: f32,
}

/// Extracts album card info from `POSTNOTIFICATION` metadata, matching `desktop/src/lib/links.ts`.
pub fn album_card_info(meta: &BTreeMap<String, String>) -> Option<AlbumCardInfo> {
    let is_album = meta
        .get("postEndUrl")
        .is_some_and(|u| u.contains("/album"))
        || meta.contains_key("albumName");
    if !is_album {
        return None;
    }
    let name = meta.get("albumName").map(String::as_str).unwrap_or("");
    let quoted = if name.is_empty() {
        String::new()
    } else {
        format!(" \"{name}\"")
    };
    let title = if meta.get("locKey").map(String::as_str) == Some("BA") {
        format!("สร้างอัลบั้ม{quoted}")
    } else {
        format!("เพิ่มรูปในอัลบั้ม{quoted}")
    };
    let oid = meta
        .get("mediaOid")
        .filter(|s| !s.is_empty())
        .cloned();
    let extra = meta
        .get("mediaCount")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let count = if oid.is_some() { 1 + extra } else { 0 };
    let w = meta.get("width").and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
    let h = meta.get("height").and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
    let aspect = if w > 0.0 && h > 0.0 {
        (w / h).clamp(0.45, 2.2)
    } else {
        0.75
    };
    Some(AlbumCardInfo {
        title,
        oid,
        video: meta.get("mediaType").map(String::as_str) == Some("V"),
        count,
        aspect,
    })
}

/// Parsed location card details from a `LOCATION` message.
#[derive(Debug, Clone, PartialEq)]
pub struct LocationInfo {
    pub title: String,
    pub address: Option<String>,
    pub maps_url: Option<String>,
}

/// Extracts display text and Google Maps link from a `LOCATION` message.
pub fn location_info(m: &Message) -> LocationInfo {
    let meta = &m.metadata;
    let title = meta
        .get("TITLE")
        .or_else(|| meta.get("title"))
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .or_else(|| {
            let t = m.text.trim();
            (!t.is_empty()).then(|| t.to_string())
        })
        .unwrap_or_else(|| "ตำแหน่งที่ตั้ง".into());
    let address = meta
        .get("ADDRESS")
        .or_else(|| meta.get("address"))
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);
    let lat = meta.get("LATITUDE").or_else(|| meta.get("latitude")).map(String::as_str);
    let lng = meta.get("LONGITUDE").or_else(|| meta.get("longitude")).map(String::as_str);
    let maps_url = match (lat, lng) {
        (Some(la), Some(lo)) if !la.is_empty() && !lo.is_empty() => {
            Some(format!("https://www.google.com/maps?q={la},{lo}"))
        }
        _ => meta
            .get("URL")
            .or_else(|| meta.get("url"))
            .filter(|s| s.starts_with("http"))
            .cloned(),
    };
    LocationInfo {
        title,
        address,
        maps_url,
    }
}

/// Formats byte counts for file attachment cards (e.g. `"245 KB"`, `"3.2 MB"`).
pub fn format_file_size(bytes: i64) -> String {
    if bytes <= 0 {
        return String::new();
    }
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn call_kind_is_video(m: &Message) -> bool {
    m.metadata
        .get("TYPE")
        .or_else(|| m.metadata.get("voipType"))
        .map(String::as_str)
        == Some("V")
        || m.metadata
            .get("GC_MEDIA_TYPE")
            .map(String::as_str)
            == Some("VIDEO")
}

/// Opens a file with the OS default application (non-blocking).
pub fn open_local_path(path: &Path) -> std::io::Result<()> {
    open::that_detached(path)
}

/// Reveals a file in Windows Explorer (`explorer /select,<path>`).
pub fn reveal_in_explorer(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn()
            .map(|_| ())
    }
    #[cfg(not(target_os = "windows"))]
    {
        open::that_detached(path.parent().unwrap_or(path))
    }
}

/// Call content summary for Phase 8 text-level fallback bubbles.
fn call_bubble_label(m: &Message) -> String {
    let meta = &m.metadata;
    let get = |k: &str, legacy: &str| meta.get(k).or_else(|| meta.get(legacy)).map(String::as_str);
    let is_group = get("TYPE", "voipType") == Some("G")
        || get("GC_EVT_TYPE", "voipGcEventType").is_some();
    let phase = get("GC_EVT_TYPE", "voipGcEventType");
    if is_group && phase == Some("S") {
        return "เริ่มการโทรแบบกลุ่มแล้ว".into();
    }
    if is_group && phase == Some("I") {
        return "เชิญเข้าร่วมการโทรแบบกลุ่ม".into();
    }
    match get("RESULT", "voipResult").unwrap_or("") {
        "NORMAL" => {
            let ms = get("DURATION", "voipDuration")
                .and_then(|s| s.parse::<i64>().ok())
                .or(m.duration_ms)
                .unwrap_or(0);
            format_duration(ms)
        }
        "NO_RESPONSE" => {
            if m.mine {
                "ไม่มีผู้รับสาย".into()
            } else {
                "สายที่ไม่ได้รับ".into()
            }
        }
        "REJECTED" => {
            if m.mine {
                "สายถูกปฏิเสธ".into()
            } else {
                "ปฏิเสธสาย".into()
            }
        }
        "CANCELED" => {
            if m.mine {
                "ยกเลิก".into()
            } else {
                "สายที่ไม่ได้รับ".into()
            }
        }
        "BUSY" => {
            if m.mine {
                "สายไม่ว่าง".into()
            } else {
                "สายที่ไม่ได้รับ".into()
            }
        }
        "FAIL" => "โทรไม่สำเร็จ".into(),
        _ => "การโทร".into(),
    }
}

fn format_duration(ms: i64) -> String {
    let total_secs = (ms / 1000).max(0);
    let h = total_secs / 3600;
    let mm = (total_secs % 3600) / 60;
    let ss = total_secs % 60;
    if h > 0 {
        format!("{h}:{mm:02}:{ss:02}")
    } else {
        format!("{mm:02}:{ss:02}")
    }
}

fn is_group_call_end(m: &Message) -> bool {
    if m.content_type != "CALL" {
        return false;
    }
    let meta = &m.metadata;
    let ty = meta
        .get("TYPE")
        .or_else(|| meta.get("voipType"))
        .map(String::as_str);
    let evt = meta
        .get("GC_EVT_TYPE")
        .or_else(|| meta.get("voipGcEventType"))
        .map(String::as_str);
    (ty == Some("G") || evt.is_some()) && evt == Some("E")
}

/// Returns `true` when `m` is an undecrypted Letter Sealing message.
pub fn is_sealed_unreadable(m: &Message) -> bool {
    m.unsent == 0 && (m.undecrypted || (is_blank_text(m) && m.metadata.contains_key("e2eeVersion")))
}

fn is_blank_text(m: &Message) -> bool {
    m.unsent == 0
        && m.content_type == "NONE"
        && m.image_path.is_none()
        && m.text.trim().is_empty()
}

/// Converts unsent, group-call-end, and `CHATEVENT` rows into centered notices.
pub fn notice_for(m: &Message, name: &dyn Fn(&str) -> String) -> Option<NoticeInfo> {
    if m.unsent == 1 {
        let text = if m.mine {
            "ยกเลิกข้อความแล้ว".into()
        } else {
            let who = m
                .sender_id
                .as_deref()
                .map(name)
                .unwrap_or_else(|| "สมาชิก".into());
            format!("{who} ยกเลิกข้อความ")
        };
        return Some(NoticeInfo {
            time: None,
            text,
            link_text: None,
        });
    }
    if is_group_call_end(m) {
        return Some(NoticeInfo {
            time: Some(clock(m.created_time)),
            text: "สิ้นสุดการโทรแบบกลุ่มแล้ว".into(),
            link_text: None,
        });
    }
    if m.content_type == "CHATEVENT" {
        let key = m.metadata.get("LOC_KEY").map(String::as_str).unwrap_or("");
        let args: Vec<&str> = m
            .metadata
            .get("LOC_ARGS")
            .map(String::as_str)
            .unwrap_or("")
            .split('\u{1e}')
            .filter(|s| !s.is_empty())
            .collect();
        if key == "C_MA" && !args.is_empty() {
            return Some(NoticeInfo {
                time: Some(clock(m.created_time)),
                text: format!("{} เพิ่ม", name(args[0])),
                link_text: Some("ประกาศ".into()),
            });
        }
        let text = match args.first().copied() {
            None => "มีการเปลี่ยนแปลงในกลุ่ม".into(),
            Some(actor) => match key {
                "C_MI" | "A_MI" if args.len() > 1 => {
                    let rest: Vec<String> = args[1..].iter().map(|id| name(id)).collect();
                    format!("{} เพิ่ม {} เข้ากลุ่ม", name(actor), rest.join(", "))
                }
                "A_MC" => format!("{} สร้างกลุ่มนี้", name(actor)),
                "C_MJ" => format!("{} เข้าร่วมกลุ่ม", name(actor)),
                "C_ML" => format!("{} ออกจากกลุ่ม", name(actor)),
                "C_MA" => format!("{} เพิ่มประกาศ", name(actor)),
                _ => "มีการเปลี่ยนแปลงในกลุ่ม".into(),
            },
        };
        return Some(NoticeInfo {
            time: None,
            text,
            link_text: None,
        });
    }
    None
}

fn minute_bucket(t: f64) -> i64 {
    let ms = if t > 1e11 { t } else { t * 1000.0 };
    (ms / 60_000.0).floor() as i64
}

fn is_standalone_type(content_type: &str) -> bool {
    matches!(content_type, "IMAGE" | "VIDEO" | "CALL")
}

fn same_group(prev: &Message, curr: &Message) -> bool {
    prev.mine == curr.mine
        && (curr.mine || prev.sender_id == curr.sender_id)
        && minute_bucket(prev.created_time) == minute_bucket(curr.created_time)
        && !is_standalone_type(&prev.content_type)
        && !is_standalone_type(&curr.content_type)
}

/// Computes which other users have read at least up to each of your messages.
/// Ported from `desktop/src/lib/reads.ts`, handling both numeric 64-bit IDs
/// and non-numeric demo IDs (`"m11"`).
pub fn readers_of(
    messages: &[Message],
    reads: &HashMap<String, String>,
    me: &str,
) -> HashMap<String, Vec<String>> {
    let mut reached: Vec<(String, usize)> = Vec::new();
    for (user, cursor) in reads {
        if user == me || cursor.is_empty() {
            continue;
        }
        let pos = if is_numeric_id(cursor) {
            let mut best: Option<(usize, &str)> = None;
            for (idx, m) in messages.iter().enumerate() {
                let Some(ord) = compare_ids(&m.id, cursor) else {
                    continue;
                };
                if ord == Ordering::Greater {
                    continue;
                }
                if best.is_none_or(|(_, b_id)| compare_ids(b_id, &m.id) == Some(Ordering::Less)) {
                    best = Some((idx, &m.id));
                }
            }
            best.map(|(idx, _)| idx)
        } else {
            messages.iter().rposition(|m| m.id == *cursor)
        };
        if let Some(pos) = pos {
            reached.push((user.clone(), pos));
        }
    }

    reached.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

    let mut out = HashMap::new();
    for (idx, m) in messages.iter().enumerate() {
        if !m.mine {
            continue;
        }
        let start = reached.partition_point(|(_, pos)| *pos < idx);
        if start < reached.len() {
            let list: Vec<String> = reached[start..].iter().map(|(u, _)| u.clone()).collect();
            out.insert(m.id.clone(), list);
        }
    }
    out
}

/// Builds chronological virtualized rows with date chips, unread divider,
/// sender run grouping, notices, and read marks.
pub fn build_rows(
    messages: &[Message],
    reads: &HashMap<String, String>,
    me: &str,
    unread_from: Option<&str>,
    name: &dyn Fn(&str) -> String,
) -> Vec<TimelineRow> {
    let marks = readers_of(messages, reads, me);
    let mut rows = Vec::with_capacity(messages.len() + 8);
    let mut prev: Option<&Message> = None;
    let mut prev_notice = false;
    let mut unread_placed = false;

    for m in messages {
        if m.unsent == 2 {
            continue;
        }
        let day_start = match prev {
            None => true,
            Some(p) => !same_day(p.created_time, m.created_time),
        };
        if day_start {
            rows.push(TimelineRow::DateDivider {
                label: day_header(m.created_time),
            });
        }
        if !unread_placed && unread_from == Some(m.id.as_str()) {
            rows.push(TimelineRow::UnreadDivider);
            unread_placed = true;
        }
        if let Some(info) = notice_for(m, name) {
            rows.push(TimelineRow::Notice { info });
            prev = Some(m);
            prev_notice = true;
            continue;
        }
        let run_start = match prev {
            None => true,
            Some(p) => day_start || prev_notice || !same_group(p, m),
        };
        let mut readers: Vec<ReaderInfo> = marks
            .get(&m.id)
            .map(|ids| {
                ids.iter()
                    .map(|mid| ReaderInfo {
                        mid: mid.clone(),
                        name: name(mid),
                    })
                    .collect()
            })
            .unwrap_or_default();
        readers.sort_by(|a, b| a.name.cmp(&b.name));

        // Group consecutive IMAGE messages from the same sender within the same minute
        // into a 2-column PhotoGrid, matching LINE's timeline behavior.
        if m.content_type == "IMAGE"
            && m.unsent == 0
            && !day_start
            && !prev_notice
            && let Some(prev_msg) = prev
            && prev_msg.content_type == "IMAGE"
            && prev_msg.mine == m.mine
            && (m.mine || prev_msg.sender_id == m.sender_id)
            && minute_bucket(prev_msg.created_time) == minute_bucket(m.created_time)
            && unread_from != Some(m.id.as_str())
        {
            match rows.last_mut() {
                Some(TimelineRow::PhotoGroup {
                    photos,
                    readers: group_readers,
                    ..
                }) => {
                    photos.push(m.clone());
                    *group_readers = readers;
                }
                Some(TimelineRow::Message {
                    message,
                    run_start: first_run,
                    readers: _,
                }) => {
                    let first = (**message).clone();
                    let rs = *first_run;
                    rows.pop();
                    rows.push(TimelineRow::PhotoGroup {
                        photos: vec![first, m.clone()],
                        run_start: rs,
                        readers,
                    });
                }
                _ => {
                    rows.push(TimelineRow::Message {
                        message: Box::new(m.clone()),
                        run_start,
                        readers,
                    });
                }
            }
            prev = Some(m);
            prev_notice = false;
            continue;
        }

        rows.push(TimelineRow::Message {
            message: Box::new(m.clone()),
            run_start,
            readers,
        });
        prev = Some(m);
        prev_notice = false;
    }

    rows
}

/// Returns a Phase 8 copyable text string for any message type.
pub fn copyable_text(m: &Message) -> String {
    if !m.text.is_empty() {
        return m.text.clone();
    }
    match m.content_type.as_str() {
        "FLEX" => m.metadata.get("ALT_TEXT").cloned().unwrap_or_default(),
        "CONTACT" => m.metadata.get("displayName").cloned().unwrap_or_default(),
        "POSTNOTIFICATION" => m
            .metadata
            .get("albumName")
            .cloned()
            .or_else(|| m.metadata.get("text").cloned())
            .unwrap_or_default(),
        _ => String::new(),
    }
}

/// Shared UI callback for opening or revealing a file attachment (`reveal = true` for Explorer).
pub type FileOpenCallback = Rc<dyn Fn(Message, bool, &mut Window, &mut App)>;

/// Shared UI callback for opening a message context menu at a window position.
pub type MessageMenuCallback = Rc<dyn Fn(Message, Point<Pixels>, &mut Window, &mut App)>;

/// Shared UI callback for opening an OpenChat thread panel for a root message.
pub type OpenThreadCallback = Rc<dyn Fn(Message, &mut Window, &mut App)>;

/// Callbacks for interactive elements inside a message row.
#[derive(Clone)]
pub struct RowCallbacks {
    pub on_copy: StringCallback,
    pub on_mention: MentionCallback,
    pub on_toggle_readers: StringCallback,
    pub on_toggle_reactions: StringCallback,
    pub on_context_menu: MessageMenuCallback,
    pub on_open_viewer: StringCallback,
    pub on_open_file: FileOpenCallback,
    pub on_audio_toggle: AudioToggleCallback,
    pub on_flex_action: FlexActionCallback,
    pub on_focus_message: StringCallback,
    pub on_open_thread: OpenThreadCallback,
}

/// Context passed when rendering a single [`TimelineRow`].
pub struct RowRenderContext<'a> {
    pub theme: Theme,
    pub my_mid: &'a str,
    pub is_group: bool,
    pub demo: bool,
    pub bridge: Option<&'a TokioBridge>,
    pub media_dir: Option<&'a Path>,
    pub bookmarked_ids: &'a HashSet<String>,
    pub open_readers_msg_id: Option<&'a str>,
    pub open_reactions_msg_id: Option<&'a str>,
    pub focused_msg_id: Option<&'a str>,
    pub search_query: Option<&'a str>,
    pub name_for: &'a dyn Fn(&str) -> String,
    pub find_message: &'a dyn Fn(&str) -> Option<Message>,
    pub callbacks: &'a RowCallbacks,
}

/// Renders one row in the timeline `gpui::list`.
pub fn render_timeline_row(row: &TimelineRow, ctx: &RowRenderContext<'_>, cx: &mut App) -> AnyElement {
    match row {
        TimelineRow::DateDivider { label, .. } => div()
            .w_full()
            .flex()
            .justify_center()
            .pt(px(16.0))
            .pb(px(4.0))
            .child(
                div()
                    .px(px(12.0))
                    .py(px(4.0))
                    .rounded_full()
                    .bg(ctx.theme.date_chip)
                    .text_size(px(12.0))
                    .line_height(px(15.0))
                    .text_color(ctx.theme.chip_text)
                    .child(label.clone()),
            )
            .into_any_element(),

        TimelineRow::UnreadDivider => div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(18.0))
            .pt(px(14.0))
            .pb(px(2.0))
            .child(div().flex_1().h(px(1.0)).bg(ctx.theme.separator))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(ctx.theme.secondary)
                    .child("ข้อความที่ยังไม่ได้อ่าน"),
            )
            .child(div().flex_1().h(px(1.0)).bg(ctx.theme.separator))
            .into_any_element(),

        TimelineRow::Notice { info, .. } => {
            let mut inner = div()
                .px(px(12.0))
                .py(px(if info.time.is_some() { 5.5 } else { 4.0 }))
                .rounded(px(10.0))
                .bg(ctx.theme.date_chip)
                .flex()
                .flex_col()
                .items_center()
                .text_size(px(12.0))
                .line_height(px(15.0))
                .text_color(ctx.theme.chip_text);
            if let Some(t) = &info.time {
                inner = inner.child(t.clone());
            }
            let line = match &info.link_text {
                Some(link) => format!("{} {link}", info.text),
                None => info.text.clone(),
            };
            inner = inner.child(line);
            div()
                .w_full()
                .flex()
                .justify_center()
                .px(px(18.0))
                .pt(px(10.0))
                .child(inner)
                .into_any_element()
        }

        TimelineRow::Message {
            message,
            run_start,
            readers,
        } => render_message_row(message, *run_start, readers, ctx, cx),

        TimelineRow::PhotoGroup {
            photos,
            run_start,
            readers,
        } => render_photo_group_row(photos, *run_start, readers, ctx, cx),
    }
}

fn is_standalone_surface(m: &Message) -> bool {
    if is_sealed_unreadable(m) {
        return false;
    }
    match m.content_type.as_str() {
        "STICKER" | "IMAGE" | "VIDEO" | "FILE" | "CONTACT" => true,
        "FLEX" => parse_flex(m.metadata.get("FLEX_JSON").map(String::as_str)).is_some(),
        "RICH" => m
            .metadata
            .get("DOWNLOAD_URL")
            .is_some_and(|u| u.starts_with("http")),
        _ => false,
    }
}

fn render_bubble_content(
    m: &Message,
    ctx: &RowRenderContext<'_>,
    cx: &mut App,
) -> AnyElement {
    let theme = ctx.theme;
    let text_color = if m.mine {
        theme.outgoing_text
    } else {
        theme.primary
    };

    if is_sealed_unreadable(m) {
        return div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .text_size(px(13.0))
            .text_color(text_color)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(icon(IconName::Lock, 13.0, text_color))
                    .child("Letter Sealing"),
            )
            .child(
                div()
                    .opacity(0.8)
                    .child("ไม่สามารถแสดงข้อความได้ เนื่องจากถอดรหัสไม่สำเร็จ"),
            )
            .into_any_element();
    }

    match m.content_type.as_str() {
        "CALL" => {
            let call_icon = if call_kind_is_video(m) {
                IconName::Video
            } else {
                IconName::Phone
            };
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .px(px(2.0))
                .py(px(2.0))
                .text_size(px(13.5))
                .text_color(text_color)
                .child(icon(call_icon, 15.0, text_color))
                .child(call_bubble_label(m))
                .into_any_element()
        }
        "IMAGE" => render_media_image(m, ctx, cx),
        "VIDEO" => render_media_video(m, ctx, cx),
        "AUDIO" => {
            let dur = m
                .duration_ms
                .filter(|d| *d > 0)
                .map(|d| d as u64);
            render_audio_player(
                &m.id,
                dur,
                m.mine,
                theme,
                ctx.callbacks.on_audio_toggle.clone(),
                cx,
            )
        }
        "STICKER" => render_sticker(m, theme, cx),
        "FILE" => render_file_card(m, ctx),
        "LOCATION" => render_location_card(m, text_color, theme),
        "FLEX" => {
            if let Some(root) = parse_flex(m.metadata.get("FLEX_JSON").map(String::as_str)) {
                return render_flex_card(&m.id, &root, ctx.callbacks.on_flex_action.clone(), cx);
            }
            let alt = m
                .metadata
                .get("ALT_TEXT")
                .map(String::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("ข้อความ Flex");
            placeholder_line(&format!("▤ {alt}"), text_color)
        }
        "POSTNOTIFICATION" => render_post_notification(m, text_color, ctx, cx),
        "CONTACT" => render_contact_card(m, theme, cx),
        "RICH" => {
            if let Some(url) = m
                .metadata
                .get("DOWNLOAD_URL")
                .filter(|u| u.starts_with("http"))
            {
                let on_copy = ctx.callbacks.on_copy.clone();
                let open_url = m
                    .metadata
                    .get("LINK_URL")
                    .cloned()
                    .unwrap_or_else(|| url.clone());
                let body: AnyElement = if let Some(ri) = image_cache::get_remote_url(url, cx) {
                    img(ImageSource::Render(ri))
                        .max_w(px(300.0))
                        .max_h(px(300.0))
                        .object_fit(ObjectFit::Contain)
                        .rounded(px(8.0))
                        .into_any_element()
                } else {
                    let alt = m
                        .metadata
                        .get("ALT_TEXT")
                        .map(String::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("ข้อความรูปภาพ");
                    div()
                        .w(px(220.0))
                        .h(px(120.0))
                        .rounded(px(8.0))
                        .bg(theme.incoming)
                        .flex()
                        .items_center()
                        .justify_center()
                        .px(px(12.0))
                        .text_size(px(12.5))
                        .text_color(theme.secondary)
                        .child(alt.to_string())
                        .into_any_element()
                };
                return div()
                    .id(format!("rich-{}", m.id))
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        if open_url.starts_with("http") {
                            crate::liff_window::open_url(&open_url, None, cx);
                        } else {
                            on_copy("ไม่มีลิงก์ปลายทาง".into(), window, cx);
                        }
                    })
                    .child(body)
                    .into_any_element();
            }
            let alt = m
                .metadata
                .get("ALT_TEXT")
                .map(String::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("ข้อความ");
            placeholder_line(alt, text_color)
        }
        _ => {
            if is_blank_text(m) {
                return div()
                    .text_size(px(13.0))
                    .italic()
                    .text_color(text_color)
                    .opacity(0.75)
                    .child("ไม่สามารถแสดงข้อความนี้ใน LAAB")
                    .into_any_element();
            }
            let mut col = div().flex().flex_col().min_w_0();
            if let Some(reply_id) = m.reply_to.as_deref() {
                col = col.child(render_reply_quote(reply_id, m.mine, text_color, ctx, cx));
            }
            let body = if m.text.is_empty() {
                m.content_type.to_lowercase()
            } else {
                m.text.clone()
            };
            let rt_id = format!("rt-{}", m.id);
            let is_active_match = ctx.focused_msg_id == Some(m.id.as_str())
                && ctx.search_query.is_some_and(|q| !q.is_empty());
            col = col.child(
                div()
                    .text_size(px(13.5))
                    .line_height(px(19.0))
                    .text_color(text_color)
                    .child(render_rich_text_with_search(
                        rt_id,
                        &body,
                        &m.mentions,
                        m.mine,
                        ctx.search_query,
                        is_active_match,
                        theme,
                        Some(ctx.callbacks.on_mention.clone()),
                    )),
            );
            if m.content_type == "NONE"
                && m.unsent == 0
                && let Some(url) = preview_url(&m.text)
                && let Some(preview) = link_card::get_or_fetch(&url, ctx.demo, ctx.bridge, cx)
            {
                col = col.child(render_link_card(&m.id, &preview, m.mine, theme, cx));
            }
            col.into_any_element()
        }
    }
}

/// Computes aspect-ratio-preserving display dimensions that fit inside
/// `(max_w, max_h)` without distorting or over-cropping the image.
fn fit_media_bubble_size(nat_w: f32, nat_h: f32, max_w: f32, max_h: f32) -> (f32, f32) {
    if nat_w <= 0.0 || nat_h <= 0.0 || max_w <= 0.0 || max_h <= 0.0 {
        return (200.0, 140.0);
    }
    let scale = (max_w / nat_w).min(max_h / nat_h).min(1.0);
    let w = (nat_w * scale).max(64.0);
    let h = (nat_h * scale).max(64.0);
    (w, h)
}

fn render_media_image(m: &Message, ctx: &RowRenderContext<'_>, cx: &mut App) -> AnyElement {
    let theme = ctx.theme;
    let msg_id = m.id.clone();
    let on_open = ctx.callbacks.on_open_viewer.clone();
    let body: AnyElement = if let Some(render_image) = image_cache::get_message_bubble_image(m, cx)
    {
        let sz = render_image.size(0);
        let (w, h) = fit_media_bubble_size(
            sz.width.0 as f32,
            sz.height.0 as f32,
            340.0,
            380.0,
        );
        img(ImageSource::Render(render_image))
            .w(px(w.round()))
            .h(px(h.round()))
            .object_fit(ObjectFit::Contain)
            .rounded(px(4.0))
            .bg(theme.incoming)
            .into_any_element()
    } else {
        div()
            .w(px(200.0))
            .h(px(140.0))
            .rounded(px(4.0))
            .bg(theme.incoming)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(4.0))
            .text_color(theme.secondary)
            .child(icon(IconName::Photo, 26.0, theme.secondary))
            .child(div().text_size(px(12.0)).child("รูปภาพ"))
            .into_any_element()
    };

    div()
        .id(format!("media-img-{}", m.id))
        .overflow_hidden()
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(|s| s.opacity(0.92))
        .on_click(move |_, window, cx| {
            on_open(msg_id.clone(), window, cx);
        })
        .child(body)
        .into_any_element()
}

fn render_media_video(m: &Message, ctx: &RowRenderContext<'_>, cx: &mut App) -> AnyElement {
    let theme = ctx.theme;
    let msg = m.clone();
    let on_open_file = ctx.callbacks.on_open_file.clone();
    let thumb = image_cache::get_message_image(m, false, cx);

    let bg_el: AnyElement = if let Some(ri) = thumb {
        img(ImageSource::Render(ri))
            .w(px(240.0))
            .h(px(160.0))
            .object_fit(ObjectFit::Cover)
            .into_any_element()
    } else {
        div()
            .w(px(220.0))
            .h(px(140.0))
            .bg(theme.incoming)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(4.0))
            .text_color(theme.secondary)
            .child(icon(IconName::Video, 26.0, theme.secondary))
            .child(div().text_size(px(12.0)).child("วิดีโอ"))
            .into_any_element()
    };

    let mut frame = div()
        .id(format!("media-vid-{}", m.id))
        .relative()
        .overflow_hidden()
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(|s| s.opacity(0.92))
        .on_click(move |_, window, cx| {
            on_open_file(msg.clone(), false, window, cx);
        })
        .child(bg_el)
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .size(px(44.0))
                        .rounded_full()
                        .bg(hsla(0.0, 0.0, 0.0, 0.5))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(IconName::Play, 18.0, rgb(0xffffff).into())),
                ),
        );

    if let Some(ms) = m.duration_ms.filter(|d| *d > 0) {
        frame = frame.child(
            div()
                .absolute()
                .right(px(6.0))
                .bottom(px(6.0))
                .px(px(6.0))
                .py(px(2.0))
                .rounded(px(4.0))
                .bg(hsla(0.0, 0.0, 0.0, 0.65))
                .text_size(px(11.0))
                .text_color(rgb(0xffffff))
                .child(format_duration(ms)),
        );
    }

    frame.into_any_element()
}

fn render_sticker(m: &Message, theme: Theme, cx: &mut App) -> AnyElement {
    if let Some(sid) = m.sticker_id.as_deref()
        && !sid.is_empty()
        && let Some(ri) = image_cache::get_sticker(sid, cx)
    {
        return img(ImageSource::Render(ri))
            .max_w(px(140.0))
            .max_h(px(140.0))
            .object_fit(ObjectFit::Contain)
            .into_any_element();
    }
    div()
        .px(px(12.0))
        .py(px(16.0))
        .rounded(px(12.0))
        .bg(theme.incoming)
        .flex()
        .flex_col()
        .items_center()
        .gap(px(2.0))
        .text_color(theme.secondary)
        .child(icon(IconName::Smile, 26.0, theme.secondary))
        .child(div().text_size(px(11.5)).child("สติกเกอร์"))
        .into_any_element()
}

fn render_file_card(m: &Message, ctx: &RowRenderContext<'_>) -> AnyElement {
    let theme = ctx.theme;
    let name = m.file_name.as_deref().unwrap_or("ไฟล์แนบ").to_string();
    let size_text = m.file_size.map(format_file_size).unwrap_or_default();
    let has_local = m
        .file_path
        .as_deref()
        .is_some_and(|p| Path::new(p).exists());
    let status = if has_local {
        "คลิกเพื่อเปิด"
    } else {
        "คลิกเพื่อดาวน์โหลด"
    };
    let caption = if size_text.is_empty() {
        status.to_string()
    } else {
        format!("{size_text} • {status}")
    };

    let msg_open = m.clone();
    let on_open = ctx.callbacks.on_open_file.clone();
    let mut card = div()
        .id(format!("file-card-{}", m.id))
        .w(px(260.0))
        .p(px(12.0))
        .rounded(px(14.0))
        .bg(theme.incoming)
        .cursor_pointer()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .hover(|s| s.opacity(0.92))
        .on_click(move |_, window, cx| {
            on_open(msg_open.clone(), false, window, cx);
        })
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .size(px(40.0))
                        .flex_shrink_0()
                        .rounded(px(8.0))
                        .bg(theme.chat)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(IconName::Doc, 20.0, theme.secondary)),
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
                                .text_size(px(13.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.primary)
                                .truncate()
                                .child(name),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(theme.secondary)
                                .child(caption),
                        ),
                ),
        );

    if has_local {
        let msg_reveal = m.clone();
        let on_reveal = ctx.callbacks.on_open_file.clone();
        card = card.child(
            div()
                .id(format!("file-reveal-{}", m.id))
                .self_start()
                .px(px(10.0))
                .py(px(4.0))
                .rounded_full()
                .bg(theme.chat)
                .cursor_pointer()
                .text_size(px(11.5))
                .text_color(theme.primary)
                .hover(|s| s.opacity(0.85))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    on_reveal(msg_reveal.clone(), true, window, cx);
                })
                .child("แสดงใน Explorer"),
        );
    }

    card.into_any_element()
}

fn render_location_card(m: &Message, text_color: gpui::Hsla, theme: Theme) -> AnyElement {
    let info = location_info(m);
    let maps_url = info.maps_url.clone();
    let mut card = div()
        .id(format!("loc-{}", m.id))
        .w(px(240.0))
        .flex()
        .flex_row()
        .items_start()
        .gap(px(10.0))
        .child(
            div()
                .size(px(36.0))
                .flex_shrink_0()
                .rounded(px(8.0))
                .bg(if m.mine {
                    hsla(0.0, 0.0, 0.0, 0.1)
                } else {
                    theme.chat
                })
                .flex()
                .items_center()
                .justify_center()
                .child(icon(IconName::Place, 18.0, text_color)),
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
                        .text_size(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(text_color)
                        .truncate()
                        .child(info.title),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(text_color)
                        .opacity(0.75)
                        .truncate()
                        .child(info.address.unwrap_or_else(|| "เปิดดูในแผนที่".into())),
                ),
        );

    if let Some(url) = maps_url {
        card = card.cursor_pointer().on_click(move |_, _window, cx| {
            crate::liff_window::open_url(&url, None, cx);
        });
    }
    card.into_any_element()
}

fn render_post_notification(
    m: &Message,
    text_color: gpui::Hsla,
    ctx: &RowRenderContext<'_>,
    cx: &mut App,
) -> AnyElement {
    let divider_color = if m.mine {
        hsla(0.0, 0.0, 0.0, 0.15)
    } else {
        ctx.theme.separator
    };
    let on_copy = ctx.callbacks.on_copy.clone();

    if let Some(card) = album_card_info(&m.metadata) {
        let mut inner = div()
            .w(px(210.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(text_color)
                    .child(card.title.clone()),
            );

        // In demo mode, album card points at `photo.svg` in media dir.
        let demo_thumb = if ctx.demo && card.oid.as_deref() == Some("demo-whiteboard") {
            ctx.media_dir
                .map(|d| d.join("photo.svg"))
                .and_then(|p| image_cache::get_local_file(&p, cx))
        } else {
            None
        };
        if let Some(ri) = demo_thumb {
            let h = (184.0 / card.aspect).clamp(90.0, 200.0);
            inner = inner.child(
                div()
                    .relative()
                    .w(px(184.0))
                    .h(px(h))
                    .rounded(px(4.0))
                    .overflow_hidden()
                    .bg(hsla(0.0, 0.0, 0.0, 0.1))
                    .child(
                        img(ImageSource::Render(ri))
                            .w_full()
                            .h_full()
                            .object_fit(ObjectFit::Cover),
                    ),
            );
        }

        if card.count > 0 {
            inner = inner.child(
                div()
                    .text_size(px(11.5))
                    .text_color(text_color)
                    .opacity(0.65)
                    .child(format!("ทั้งหมด {} รายการ", card.count)),
            );
        }
        let on_copy_album = on_copy.clone();
        inner = inner.child(
            div()
                .id(format!("album-open-{}", m.id))
                .pt(px(5.0))
                .border_t_1()
                .border_color(divider_color)
                .cursor_pointer()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .text_size(px(12.5))
                .text_color(text_color)
                .on_click(move |_, window, cx| {
                    on_copy_album("หน้าต่างอัลบั้มยังไม่เปิดใช้งานในเวอร์ชัน Windows นี้".into(), window, cx);
                })
                .child("ดูอัลบั้ม")
                .child("›"),
        );
        return inner.into_any_element();
    }

    let text = m
        .metadata
        .get("text")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("โพสต์ในกลุ่ม");
    let mut inner = div()
        .min_w(px(200.0))
        .flex()
        .flex_col()
        .gap(px(5.0))
        .child(div().text_size(px(13.0)).text_color(text_color).child(text.to_string()));
    if m.metadata.contains_key("postEndUrl") {
        inner = inner.child(
            div()
                .id(format!("note-open-{}", m.id))
                .pt(px(5.0))
                .border_t_1()
                .border_color(divider_color)
                .cursor_pointer()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .text_size(px(12.5))
                .text_color(text_color)
                .on_click(move |_, window, cx| {
                    on_copy("หน้าต่างโน้ตยังไม่เปิดใช้งานในเวอร์ชัน Windows นี้".into(), window, cx);
                })
                .child("ดูโน้ต")
                .child("›"),
        );
    }
    inner.into_any_element()
}

fn render_contact_card(m: &Message, theme: Theme, cx: &mut App) -> AnyElement {
    let mid = m.metadata.get("mid").map(String::as_str).unwrap_or("");
    let name = m
        .metadata
        .get("displayName")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("ผู้ติดต่อ");
    div()
        .id(format!("contact-{}", m.id))
        .max_w(px(280.0))
        .py(px(8.0))
        .pl(px(10.0))
        .pr(px(14.0))
        .rounded(px(16.5))
        .bg(theme.incoming)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(render_avatar(
            AvatarProps::new(if mid.is_empty() { &m.id } else { mid }, name, 38.0)
                .badge_border(theme.incoming),
            theme,
            cx,
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(13.5))
                .text_color(theme.primary)
                .child(name.to_string()),
        )
        .child(
            div()
                .text_size(px(16.0))
                .text_color(theme.secondary)
                .child("›"),
        )
        .into_any_element()
}

fn render_reply_quote(
    reply_id: &str,
    mine: bool,
    text_color: gpui::Hsla,
    ctx: &RowRenderContext<'_>,
    cx: &mut App,
) -> AnyElement {
    let border_color = if mine {
        hsla(0.0, 0.0, 0.0, 0.16)
    } else {
        ctx.theme.separator
    };
    let Some(orig) = (ctx.find_message)(reply_id).filter(|o| o.unsent == 0) else {
        return div()
            .mb(px(6.0))
            .pb(px(5.0))
            .border_b_1()
            .border_color(border_color)
            .text_size(px(12.0))
            .text_color(text_color)
            .opacity(0.68)
            .child("(ไม่สามารถโหลดข้อความต้นฉบับได้)")
            .into_any_element();
    };
    let sender_id = orig.sender_id.as_deref().unwrap_or("");
    let who = if orig.mine {
        (ctx.name_for)("me")
    } else if sender_id.is_empty() {
        "สมาชิก".into()
    } else {
        (ctx.name_for)(sender_id)
    };
    let snippet = match orig.content_type.as_str() {
        "IMAGE" => "รูปภาพ".into(),
        "VIDEO" => "วิดีโอ".into(),
        "STICKER" => "สติกเกอร์".into(),
        "FILE" => orig.file_name.clone().unwrap_or_else(|| "ไฟล์".into()),
        "AUDIO" => "ข้อความเสียง".into(),
        "CONTACT" => format!(
            "ผู้ติดต่อ: {}",
            orig.metadata.get("displayName").map(String::as_str).unwrap_or("")
        ),
        _ if is_sealed_unreadable(&orig) => "Letter Sealing".into(),
        _ => orig.text.split_whitespace().collect::<Vec<_>>().join(" "),
    };
    let thumb = match orig.content_type.as_str() {
        "IMAGE" | "VIDEO" => image_cache::get_message_image(&orig, false, cx),
        "STICKER" => orig
            .sticker_id
            .as_deref()
            .and_then(|sid| image_cache::get_sticker(sid, cx)),
        _ => None,
    };

    let focus_id = orig.id.clone();
    let on_focus = ctx.callbacks.on_focus_message.clone();
    let mut row = div()
        .id(format!("reply-quote-{}", orig.id))
        .mb(px(6.0))
        .pb(px(5.0))
        .border_b_1()
        .border_color(border_color)
        .cursor_pointer()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .on_click(move |_, window, cx| {
            on_focus(focus_id.clone(), window, cx);
        })
        .child(render_avatar(
            AvatarProps::new(if orig.mine { "me" } else { sender_id }, &who, 20.0),
            ctx.theme,
            cx,
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(text_color)
                        .child(who),
                )
                .child(
                    div()
                        .overflow_hidden()
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(text_color)
                        .opacity(0.75)
                        .child(snippet),
                ),
        );

    if let Some(ri) = thumb {
        row = row.child(
            img(ImageSource::Render(ri))
                .size(px(34.0))
                .flex_shrink_0()
                .rounded(px(4.0))
                .object_fit(ObjectFit::Cover),
        );
    }

    row.into_any_element()
}

fn render_photo_group_row(
    photos: &[Message],
    run_start: bool,
    readers: &[ReaderInfo],
    ctx: &RowRenderContext<'_>,
    cx: &mut App,
) -> AnyElement {
    let Some(first) = photos.first() else {
        return div().into_any_element();
    };
    let last = photos.last().unwrap_or(first);
    let theme = ctx.theme;
    let time_str = clock(last.created_time);
    let odd = photos.len() % 2 == 1;

    let mut grid = div()
        .w(px(300.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .rounded(px(4.0))
        .overflow_hidden();

    let mut i = 0usize;
    while i < photos.len() {
        let is_last_odd = odd && i == photos.len() - 1;
        if is_last_odd {
            let p = &photos[i];
            let pid = p.id.clone();
            let p_ctx = p.clone();
            let on_open = ctx.callbacks.on_open_viewer.clone();
            let on_menu = ctx.callbacks.on_context_menu.clone();
            let cell = match image_cache::get_message_bubble_image(p, cx) {
                Some(ri) => img(ImageSource::Render(ri))
                    .w(px(300.0))
                    .h(px(150.0))
                    .object_fit(ObjectFit::Cover)
                    .into_any_element(),
                None => div()
                    .w(px(300.0))
                    .h(px(150.0))
                    .bg(theme.incoming)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(theme.secondary)
                    .child("🖼")
                    .into_any_element(),
            };
            grid = grid.child(
                div()
                    .id(format!("grid-img-{}", p.id))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.92))
                    .on_click(move |_, window, cx| {
                        on_open(pid.clone(), window, cx);
                    })
                    .on_mouse_down(MouseButton::Right, move |ev, window, cx| {
                        cx.stop_propagation();
                        on_menu(p_ctx.clone(), ev.position, window, cx);
                    })
                    .child(cell),
            );
            i += 1;
        } else {
            let mut pair = div().flex().flex_row().gap(px(2.0));
            for p in &photos[i..(i + 2).min(photos.len())] {
                let pid = p.id.clone();
                let p_ctx = p.clone();
                let on_open = ctx.callbacks.on_open_viewer.clone();
                let on_menu = ctx.callbacks.on_context_menu.clone();
                let cell = match image_cache::get_message_bubble_image(p, cx) {
                    Some(ri) => img(ImageSource::Render(ri))
                        .w(px(149.0))
                        .h(px(149.0))
                        .object_fit(ObjectFit::Cover)
                        .into_any_element(),
                    None => div()
                        .w(px(149.0))
                        .h(px(149.0))
                        .bg(theme.incoming)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme.secondary)
                        .child("🖼")
                        .into_any_element(),
                };
                pair = pair.child(
                    div()
                        .id(format!("grid-img-{}", p.id))
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.92))
                        .on_click(move |_, window, cx| {
                            on_open(pid.clone(), window, cx);
                        })
                        .on_mouse_down(MouseButton::Right, move |ev, window, cx| {
                            cx.stop_propagation();
                            on_menu(p_ctx.clone(), ev.position, window, cx);
                        })
                        .child(cell),
                );
            }
            grid = grid.child(pair);
            i += 2;
        }
    }

    let mut meta = div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .justify_end()
        .gap(px(1.0))
        .pb(px(2.0));
    meta = if first.mine {
        meta.items_end()
    } else {
        meta.items_start()
    };
    if first.mine
        && let Some(read_el) = render_read_mark(&last.id, readers, ctx, cx)
    {
        meta = meta.child(read_el);
    }
    meta = meta.child(
        div()
            .text_size(px(11.0))
            .text_color(theme.secondary)
            .child(time_str),
    );

    let top_pad = if run_start { 14.0 } else { 6.0 };
    if first.mine {
        div()
            .w_full()
            .px(px(18.0))
            .pl(px(56.0))
            .pt(px(top_pad))
            .flex()
            .flex_row()
            .justify_end()
            .items_end()
            .gap(px(6.0))
            .child(meta)
            .child(grid)
            .into_any_element()
    } else {
        let sender_id = first.sender_id.as_deref().unwrap_or("");
        let sender_name = (ctx.name_for)(sender_id);
        let avatar_slot = if run_start && !sender_id.is_empty() {
            div()
                .w(px(38.0))
                .flex_shrink_0()
                .child(render_avatar(
                    AvatarProps::new(sender_id, &sender_name, 38.0).badge_border(theme.chat),
                    theme,
                    cx,
                ))
        } else {
            div().w(px(38.0)).flex_shrink_0()
        };
        let mut col = div().flex().flex_col().min_w_0();
        if run_start && ctx.is_group && !sender_id.is_empty() {
            col = col.child(
                div()
                    .mb(px(3.0))
                    .text_size(px(12.0))
                    .text_color(theme.secondary)
                    .child(sender_name),
            );
        }
        col = col.child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .gap(px(6.0))
                .child(grid)
                .child(meta),
        );
        div()
            .w_full()
            .px(px(18.0))
            .pr(px(56.0))
            .pt(px(top_pad))
            .flex()
            .flex_row()
            .items_start()
            .gap(px(8.0))
            .child(avatar_slot)
            .child(col)
            .into_any_element()
    }
}

fn placeholder_line(text: &str, color: gpui::Hsla) -> AnyElement {
    div()
        .text_size(px(13.0))
        .line_height(px(18.0))
        .text_color(color)
        .opacity(0.92)
        .child(text.to_string())
        .into_any_element()
}

fn render_read_mark(
    msg_id: &str,
    readers: &[ReaderInfo],
    ctx: &RowRenderContext<'_>,
    cx: &mut App,
) -> Option<AnyElement> {
    if readers.is_empty() {
        return None;
    }
    let theme = ctx.theme;
    if !ctx.is_group {
        return Some(
            div()
                .text_size(px(11.0))
                .text_color(theme.secondary)
                .child("อ่านแล้ว")
                .into_any_element(),
        );
    }

    let is_open = ctx.open_readers_msg_id == Some(msg_id);
    let msg_id_owned = msg_id.to_string();
    let on_toggle = ctx.callbacks.on_toggle_readers.clone();
    let count = readers.len();

    let mut wrapper = div().relative().flex().flex_col().items_end().child(
        div()
            .id(format!("read-mark-{msg_id}"))
            .cursor_pointer()
            .text_size(px(11.0))
            .text_color(theme.secondary)
            .hover(|s| s.text_color(theme.primary))
            .on_click(move |_, window, cx| {
                on_toggle(msg_id_owned.clone(), window, cx);
            })
            .child(format!("อ่านแล้ว {count}")),
    );

    if is_open {
        let mut list = div().flex().flex_col().py(px(4.0)).max_h(px(220.0));
        for r in readers.iter().take(12) {
            list = list.child(
                div()
                    .px(px(12.0))
                    .py(px(4.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(render_avatar(AvatarProps::new(&r.mid, &r.name, 22.0), theme, cx))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(theme.primary)
                            .child(r.name.clone()),
                    ),
            );
        }
        if readers.len() > 12 {
            list = list.child(
                div()
                    .px(px(12.0))
                    .py(px(3.0))
                    .text_size(px(11.0))
                    .text_color(theme.secondary)
                    .child(format!("และอีก {} คน", readers.len() - 12)),
            );
        }
        wrapper = wrapper.child(
            div()
                .mt(px(4.0))
                .w(px(200.0))
                .rounded(px(10.0))
                .bg(theme.popover)
                .border_1()
                .border_color(theme.separator)
                .shadow_md()
                .overflow_hidden()
                .child(
                    div()
                        .px(px(12.0))
                        .py(px(6.0))
                        .border_b_1()
                        .border_color(theme.separator)
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.primary)
                        .child(format!("อ่านแล้ว {count} คน")),
                )
                .child(list),
        );
    }

    Some(wrapper.into_any_element())
}

fn render_message_row(
    m: &Message,
    run_start: bool,
    readers: &[ReaderInfo],
    ctx: &RowRenderContext<'_>,
    cx: &mut App,
) -> AnyElement {
    let theme = ctx.theme;
    let time_str = clock(m.created_time);
    let bg = if m.mine { theme.outgoing } else { theme.incoming };
    let is_bookmarked = ctx.bookmarked_ids.contains(&m.id);
    let is_focused = ctx.focused_msg_id == Some(m.id.as_str());
    let content = render_bubble_content(m, ctx, cx);
    let on_menu = ctx.callbacks.on_context_menu.clone();
    let msg_for_menu = m.clone();

    let bubble: AnyElement = if is_standalone_surface(m) {
        div()
            .id(format!("bubble-{}", m.id))
            .min_w_0()
            .when(is_focused, |el| {
                el.rounded(px(10.0))
                    .border_2()
                    .border_color(theme.line_green)
            })
            .on_mouse_down(MouseButton::Right, move |ev, window, cx| {
                cx.stop_propagation();
                on_menu(msg_for_menu.clone(), ev.position, window, cx);
            })
            .child(content)
            .into_any_element()
    } else {
        let mut el = div()
            .id(format!("bubble-{}", m.id))
            .max_w(px(420.0))
            .min_w_0()
            .px(px(13.0))
            .py(px(7.0))
            .rounded(px(16.5))
            .bg(bg)
            .when(is_focused, |el| {
                el.border_2().border_color(theme.line_green)
            });

        if run_start {
            if m.mine {
                el = el.rounded_tr(px(4.0));
            } else {
                el = el.rounded_tl(px(4.0));
            }
        }

        el = el.on_mouse_down(MouseButton::Right, move |ev, window, cx| {
            cx.stop_propagation();
            on_menu(msg_for_menu.clone(), ev.position, window, cx);
        });

        el.child(content).into_any_element()
    };

    let reaction_el = render_reaction_badge(
        &m.id,
        &m.reactions,
        ctx.my_mid,
        ctx.name_for,
        ctx.open_reactions_msg_id == Some(m.id.as_str()),
        theme,
        ctx.callbacks.on_toggle_reactions.clone(),
        cx,
    );

    let thread_pill: Option<AnyElement> = if (m.thread_count > 0 || m.thread_mid.is_some())
        && m.chat_id.starts_with('m')
    {
        let label = if m.thread_count > 0 {
            format!("{} ข้อความในเธรด ›", m.thread_count)
        } else {
            "ดูเธรด ›".to_string()
        };
        let root_msg = m.clone();
        let on_thread = ctx.callbacks.on_open_thread.clone();
        Some(
            div()
                .id(format!("thread-pill-{}", m.id))
                .px(px(10.0))
                .py(px(3.0))
                .rounded_full()
                .bg(theme.field)
                .text_size(px(11.5))
                .text_color(theme.line_green)
                .cursor_pointer()
                .hover(|s| s.opacity(0.85))
                .on_click(move |_, window, cx| {
                    on_thread(root_msg.clone(), window, cx);
                })
                .child(label)
                .into_any_element(),
        )
    } else {
        None
    };

    let bubble_stack: AnyElement = if reaction_el.is_some() || thread_pill.is_some() {
        let mut stack = div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap(px(2.0))
            .when(m.mine, |el| el.items_end())
            .when(!m.mine, |el| el.items_start())
            .child(bubble);
        if let Some(rx_el) = reaction_el {
            stack = stack.child(rx_el);
        }
        if let Some(tp_el) = thread_pill {
            stack = stack.child(tp_el);
        }
        stack.into_any_element()
    } else {
        bubble
    };

    // Read mark & timestamp column beside the bubble.
    let mut meta = div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .justify_end()
        .gap(px(1.0))
        .pb(px(2.0));
    meta = if m.mine {
        meta.items_end()
    } else {
        meta.items_start()
    };
    if m.mine
        && let Some(read_el) = render_read_mark(&m.id, readers, ctx, cx)
    {
        meta = meta.child(read_el);
    }
    let mut time_row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(3.0));
    if is_bookmarked && m.mine {
        time_row = time_row.child(icon(IconName::BookmarkFilled, 10.0, theme.bookmark));
    }
    time_row = time_row.child(
        div()
            .text_size(px(11.0))
            .text_color(theme.secondary)
            .child(time_str),
    );
    if is_bookmarked && !m.mine {
        time_row = time_row.child(icon(IconName::BookmarkFilled, 10.0, theme.bookmark));
    }
    meta = meta.child(time_row);

    let top_pad = if run_start { 14.0 } else { 6.0 };

    if m.mine {
        div()
            .w_full()
            .px(px(18.0))
            .pl(px(56.0))
            .pt(px(top_pad))
            .flex()
            .flex_row()
            .justify_end()
            .items_end()
            .gap(px(6.0))
            .child(meta)
            .child(bubble_stack)
            .into_any_element()
    } else {
        let sender_id = m.sender_id.as_deref().unwrap_or("");
        let sender_name = (ctx.name_for)(sender_id);
        let avatar_slot = if run_start && !sender_id.is_empty() {
            div()
                .w(px(38.0))
                .flex_shrink_0()
                .child(render_avatar(
                    AvatarProps::new(sender_id, &sender_name, 38.0).badge_border(theme.chat),
                    theme,
                    cx,
                ))
        } else {
            div().w(px(38.0)).flex_shrink_0()
        };

        let mut col = div().flex().flex_col().min_w_0();
        if run_start && ctx.is_group && !sender_id.is_empty() {
            col = col.child(
                div()
                    .mb(px(3.0))
                    .text_size(px(12.0))
                    .text_color(theme.secondary)
                    .child(sender_name),
            );
        }
        col = col.child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .gap(px(6.0))
                .min_w_0()
                .child(bubble_stack)
                .child(meta),
        );

        div()
            .w_full()
            .px(px(18.0))
            .pr(px(56.0))
            .pt(px(top_pad))
            .flex()
            .flex_row()
            .items_start()
            .gap(px(8.0))
            .child(avatar_slot)
            .child(col)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn make_msg(id: &str, sender: &str, text: &str, time_ms: f64) -> Message {
        Message {
            id: id.into(),
            chat_id: "c1".into(),
            text: text.into(),
            content_type: "NONE".into(),
            created_time: time_ms,
            mine: sender == "me",
            sender_id: Some(sender.into()),
            ..Default::default()
        }
    }

    #[test]
    fn groups_same_sender_within_same_minute_and_splits_days() {
        let day1 = 1_760_000_000_000.0;
        let same_min = day1 + 10_000.0;
        let next_min = day1 + 120_000.0;
        let day2 = day1 + 86_400_000.0;

        let msgs = vec![
            make_msg("1", "u1", "hi", day1),
            make_msg("2", "u1", "again", same_min),
            make_msg("3", "u1", "later", next_min),
            make_msg("4", "me", "hello", next_min),
            make_msg("5", "me", "tomorrow", day2),
        ];

        let rows = build_rows(&msgs, &HashMap::new(), "me", None, &|_| "Alice".into());
        let flags: Vec<(Option<&str>, Option<bool>)> = rows
            .iter()
            .map(|r| match r {
                TimelineRow::DateDivider { .. } => (Some("date"), None),
                TimelineRow::Message {
                    message, run_start, ..
                } => (Some(message.id.as_str()), Some(*run_start)),
                _ => (None, None),
            })
            .collect();

        assert_eq!(
            flags,
            vec![
                (Some("date"), None),
                (Some("1"), Some(true)),
                (Some("2"), Some(false)),
                (Some("3"), Some(true)),
                (Some("4"), Some(true)),
                (Some("date"), None),
                (Some("5"), Some(true)),
            ]
        );
    }

    #[test]
    fn readers_of_handles_numeric_and_demo_ids() {
        let base = 1_760_000_000_000.0;
        let msgs = vec![
            make_msg("m1", "me", "first", base),
            make_msg("m2", "u1", "reply", base + 1000.0),
            make_msg("m3", "me", "second", base + 2000.0),
        ];
        let mut reads = HashMap::new();
        reads.insert("u1".into(), "m3".into());
        reads.insert("u2".into(), "m1".into());
        reads.insert("me".into(), "m3".into());

        let marks = readers_of(&msgs, &reads, "me");
        // Ordered by (furthest read index ascending, user id), matching `reads.ts`.
        assert_eq!(marks.get("m1"), Some(&vec!["u2".to_string(), "u1".to_string()]));
        assert_eq!(marks.get("m3"), Some(&vec!["u1".to_string()]));
        assert!(!marks.contains_key("m2"));

        // Numeric 64-bit ids past 2^53.
        let nmsgs = vec![
            make_msg("9007199254740992", "me", "a", base),
            make_msg("9007199254740994", "me", "b", base + 1000.0),
        ];
        let mut nreads = HashMap::new();
        nreads.insert("u1".into(), "9007199254740993".into());
        let nmarks = readers_of(&nmsgs, &nreads, "me");
        assert_eq!(nmarks.get("9007199254740992"), Some(&vec!["u1".to_string()]));
        assert!(!nmarks.contains_key("9007199254740994"));
    }

    #[test]
    fn notice_for_handles_unsent_call_end_and_chat_events() {
        let mut unsent = make_msg("1", "u1", "secret", 1_760_000_000_000.0);
        unsent.unsent = 1;
        let info = notice_for(&unsent, &|_| "อาร์ม".into()).unwrap();
        assert_eq!(info.text, "อาร์ม ยกเลิกข้อความ");

        let mut silent = unsent.clone();
        silent.unsent = 2;
        let rows = build_rows(&[silent], &HashMap::new(), "me", None, &|_| "อาร์ม".into());
        assert!(rows.is_empty());

        let mut meta = BTreeMap::new();
        meta.insert("LOC_KEY".into(), "C_MI".into());
        meta.insert("LOC_ARGS".into(), "me\u{1e}u2\u{1e}u3".into());
        let ev = Message {
            content_type: "CHATEVENT".into(),
            metadata: meta,
            ..make_msg("2", "me", "", 1_760_000_000_000.0)
        };
        let ev_info = notice_for(&ev, &|id| match id {
            "me" => "เรา".into(),
            "u2" => "นนท์".into(),
            _ => "ขิม".into(),
        })
        .unwrap();
        assert_eq!(ev_info.text, "เรา เพิ่ม นนท์, ขิม เข้ากลุ่ม");
    }

    #[test]
    fn groups_consecutive_images_within_same_minute() {
        let t = 1_760_000_000_000.0;
        let mut img1 = make_msg("i1", "u1", "", t);
        img1.content_type = "IMAGE".into();
        let mut img2 = make_msg("i2", "u1", "", t + 5_000.0);
        img2.content_type = "IMAGE".into();
        let mut img3 = make_msg("i3", "u1", "", t + 10_000.0);
        img3.content_type = "IMAGE".into();

        let rows = build_rows(&[img1, img2, img3], &HashMap::new(), "me", None, &|_| "A".into());
        assert_eq!(rows.len(), 2);
        match &rows[1] {
            TimelineRow::PhotoGroup { photos, .. } => assert_eq!(photos.len(), 3),
            other => panic!("expected PhotoGroup, got {other:?}"),
        }
    }

    #[test]
    fn formats_file_sizes_and_location_and_album_cards() {
        assert_eq!(format_file_size(0), "");
        assert_eq!(format_file_size(512), "512 B");
        assert_eq!(format_file_size(2048), "2 KB");
        assert_eq!(format_file_size(3 * 1024 * 1024 + 200_000), "3.2 MB");

        let mut loc_meta = BTreeMap::new();
        loc_meta.insert("TITLE".into(), "Siam Paragon".into());
        loc_meta.insert("ADDRESS".into(), "Bangkok".into());
        loc_meta.insert("LATITUDE".into(), "13.746".into());
        loc_meta.insert("LONGITUDE".into(), "100.534".into());
        let loc_msg = Message {
            content_type: "LOCATION".into(),
            metadata: loc_meta,
            ..make_msg("l1", "u1", "", 1_760_000_000_000.0)
        };
        let loc = location_info(&loc_msg);
        assert_eq!(loc.title, "Siam Paragon");
        assert_eq!(loc.maps_url.as_deref(), Some("https://www.google.com/maps?q=13.746,100.534"));

        let mut album_meta = BTreeMap::new();
        album_meta.insert("albumName".into(), "Workshop".into());
        album_meta.insert("locKey".into(), "BA".into());
        album_meta.insert("mediaOid".into(), "demo-whiteboard".into());
        album_meta.insert("mediaCount".into(), "3".into());
        album_meta.insert("width".into(), "520".into());
        album_meta.insert("height".into(), "340".into());
        let album = album_card_info(&album_meta).unwrap();
        assert_eq!(album.title, "สร้างอัลบั้ม \"Workshop\"");
        assert_eq!(album.count, 4);
    }

    #[test]
    fn fit_media_bubble_size_preserves_aspect_ratio() {
        let (w, h) = fit_media_bubble_size(520.0, 340.0, 260.0, 280.0);
        assert!((w - 260.0).abs() < 0.01);
        assert!((h - 170.0).abs() < 0.01);

        let (pw, ph) = fit_media_bubble_size(400.0, 800.0, 260.0, 280.0);
        assert!((pw - 140.0).abs() < 0.01);
        assert!((ph - 280.0).abs() < 0.01);

        let (sw, sh) = fit_media_bubble_size(120.0, 90.0, 260.0, 280.0);
        assert!((sw - 120.0).abs() < 0.01);
        assert!((sh - 90.0).abs() < 0.01);

        assert_eq!(fit_media_bubble_size(0.0, 100.0, 260.0, 280.0), (200.0, 140.0));
    }
}
