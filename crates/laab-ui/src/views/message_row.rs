//! Timeline row models, grouping/read-mark logic, and native GPUI rendering
//! for text bubbles, notices, date dividers, timestamps, and `ReadMark`.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{
    AnyElement, App, ClipboardItem, FontWeight, InteractiveElement, IntoElement, MouseButton,
    ParentElement, StatefulInteractiveElement, Styled, Window, div, px,
};
use laab_core::model::Message;
use laab_core::reads::{compare_ids, is_numeric_id};

use crate::components::avatar::{AvatarProps, render_avatar};
use crate::components::rich_text::{MentionCallback, render_rich_text};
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

/// Callbacks for interactive elements inside a message row.
#[derive(Clone)]
pub struct RowCallbacks {
    pub on_copy: StringCallback,
    pub on_mention: MentionCallback,
    pub on_toggle_readers: StringCallback,
}

/// Context passed when rendering a single [`TimelineRow`].
pub struct RowRenderContext<'a> {
    pub theme: Theme,
    pub is_group: bool,
    pub open_readers_msg_id: Option<&'a str>,
    pub name_for: &'a dyn Fn(&str) -> String,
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
    }
}

fn render_bubble_content(
    m: &Message,
    ctx: &RowRenderContext<'_>,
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
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("🔒 Letter Sealing"),
            )
            .child(
                div()
                    .opacity(0.8)
                    .child("ไม่สามารถแสดงข้อความได้ เนื่องจากถอดรหัสไม่สำเร็จ"),
            )
            .into_any_element();
    }

    match m.content_type.as_str() {
        "CALL" => div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_size(px(13.5))
            .text_color(text_color)
            .child("📞")
            .child(call_bubble_label(m))
            .into_any_element(),
        "IMAGE" => placeholder_line("🖼 รูปภาพ (จะแสดงรูปจริงใน Phase 9)", text_color),
        "VIDEO" => placeholder_line("🎬 วิดีโอ (จะแสดงใน Phase 9)", text_color),
        "AUDIO" => placeholder_line("🎵 ข้อความเสียง (จะเล่นได้ใน Phase 9)", text_color),
        "STICKER" => placeholder_line("😊 สติกเกอร์ (จะแสดงใน Phase 9)", text_color),
        "FILE" => {
            let label = m.file_name.as_deref().unwrap_or("ไฟล์แนบ");
            placeholder_line(&format!("📄 {label}"), text_color)
        }
        "FLEX" => {
            let alt = m
                .metadata
                .get("ALT_TEXT")
                .map(String::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or("ข้อความ Flex");
            placeholder_line(&format!("▤ {alt}"), text_color)
        }
        "POSTNOTIFICATION" => {
            let label = if let Some(name) = m.metadata.get("albumName") {
                let prefix = if m.metadata.get("locKey").map(String::as_str) == Some("BA") {
                    "สร้างอัลบั้ม"
                } else {
                    "เพิ่มรูปในอัลบั้ม"
                };
                format!("🗂 {prefix} \"{name}\"")
            } else {
                format!(
                    "📝 {}",
                    m.metadata
                        .get("text")
                        .map(String::as_str)
                        .unwrap_or("โพสต์ในกลุ่ม")
                )
            };
            placeholder_line(&label, text_color)
        }
        "CONTACT" => {
            let name = m
                .metadata
                .get("displayName")
                .map(String::as_str)
                .unwrap_or("ผู้ติดต่อ");
            placeholder_line(&format!("👤 ผู้ติดต่อ: {name}"), text_color)
        }
        "RICH" => {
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
            let body = if m.text.is_empty() {
                m.content_type.to_lowercase()
            } else {
                m.text.clone()
            };
            let rt_id = format!("rt-{}", m.id);
            div()
                .text_size(px(13.5))
                .line_height(px(19.0))
                .text_color(text_color)
                .child(render_rich_text(
                    rt_id,
                    &body,
                    &m.mentions,
                    m.mine,
                    theme,
                    Some(ctx.callbacks.on_mention.clone()),
                ))
                .into_any_element()
        }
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
    let copy_text = copyable_text(m);
    let can_copy = !copy_text.is_empty();

    let mut bubble = div()
        .id(format!("bubble-{}", m.id))
        .max_w(px(420.0))
        .min_w_0()
        .px(px(13.0))
        .py(px(7.0))
        .rounded(px(16.5))
        .bg(bg);

    if run_start {
        if m.mine {
            bubble = bubble.rounded_tr(px(4.0));
        } else {
            bubble = bubble.rounded_tl(px(4.0));
        }
    }

    if can_copy {
        let on_copy = ctx.callbacks.on_copy.clone();
        let text_to_copy = copy_text.clone();
        bubble = bubble.on_mouse_down(MouseButton::Right, move |_, window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text_to_copy.clone()));
            on_copy("คัดลอกข้อความแล้ว".into(), window, cx);
        });
    }

    let bubble = bubble.child(render_bubble_content(m, ctx));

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
    meta = meta.child(
        div()
            .text_size(px(11.0))
            .text_color(theme.secondary)
            .child(time_str),
    );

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
            .child(bubble)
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
                .child(bubble)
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
}
