//! Native GPUI renderer for LINE Flex Messages (`bubble`, `carousel`, `box`,
//! `text`, `span`, `image`, `button`, `icon`, `separator`, `spacer`, `filler`,
//! `video`). Ported from `desktop/src/components/FlexCard.tsx`.

use std::rc::Rc;

use gpui::{
    AnyElement, App, FontWeight, Hsla, ImageSource, InteractiveElement, IntoElement, ObjectFit,
    ParentElement, StatefulInteractiveElement, Styled, StyledImage, Window, div, hsla, img, px,
    rgb, rgba,
};
use serde_json::Value;

use crate::image_cache;

/// Parsed action attached to a Flex bubble, box, image, text, or button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlexAction {
    pub kind: String,
    pub label: Option<String>,
    pub uri: Option<String>,
    pub data: Option<String>,
    pub text: Option<String>,
    pub display_text: Option<String>,
    pub clipboard_text: Option<String>,
}

/// Callback invoked when the user activates a Flex element's action.
pub type FlexActionCallback = Rc<dyn Fn(FlexAction, &mut Window, &mut App)>;

/// Parses a LINE Flex JSON payload and returns the root `bubble` or `carousel`.
pub fn parse_flex(json: Option<&str>) -> Option<Value> {
    let raw = json?.trim();
    if raw.is_empty() {
        return None;
    }
    let root: Value = serde_json::from_str(raw).ok()?;
    match root.get("type").and_then(Value::as_str) {
        Some("bubble" | "carousel") => Some(root),
        _ => None,
    }
}

/// Parses a Flex `action` object into a typed [`FlexAction`].
pub fn parse_flex_action(val: &Value) -> Option<FlexAction> {
    let obj = val.as_object()?;
    let kind = obj.get("type").and_then(Value::as_str).unwrap_or("").to_string();
    let label = obj.get("label").and_then(Value::as_str).map(str::to_string);
    let uri = obj
        .get("altUri")
        .and_then(|a| a.get("desktop"))
        .and_then(Value::as_str)
        .or_else(|| obj.get("uri").and_then(Value::as_str))
        .map(str::to_string);
    let data = obj.get("data").and_then(Value::as_str).map(str::to_string);
    let text = obj.get("text").and_then(Value::as_str).map(str::to_string);
    let display_text = obj
        .get("displayText")
        .and_then(Value::as_str)
        .map(str::to_string);
    let clipboard_text = obj
        .get("clipboardText")
        .and_then(Value::as_str)
        .map(str::to_string);
    Some(FlexAction {
        kind,
        label,
        uri,
        data,
        text,
        display_text,
        clipboard_text,
    })
}

fn space_size(v: Option<&Value>) -> Option<f32> {
    let s = v?.as_str()?;
    match s {
        "none" => Some(0.0),
        "xs" => Some(2.0),
        "sm" => Some(4.0),
        "md" => Some(8.0),
        "lg" => Some(12.0),
        "xl" => Some(16.0),
        "xxl" => Some(20.0),
        other => parse_px(other),
    }
}

fn border_size(v: Option<&Value>) -> Option<f32> {
    let s = v?.as_str()?;
    match s {
        "none" => Some(0.0),
        "light" => Some(0.5),
        "normal" => Some(1.0),
        "medium" => Some(2.0),
        "semi-bold" => Some(3.0),
        "bold" => Some(4.0),
        other => parse_px(other),
    }
}

fn text_size(v: Option<&Value>) -> Option<f32> {
    let s = v?.as_str()?;
    match s {
        "xxs" => Some(11.0),
        "xs" => Some(13.0),
        "sm" => Some(14.0),
        "md" => Some(16.0),
        "lg" => Some(19.0),
        "xl" => Some(22.0),
        "xxl" => Some(29.0),
        "3xl" => Some(35.0),
        "4xl" => Some(48.0),
        "5xl" => Some(74.0),
        other => parse_px(other),
    }
}

fn image_size(v: Option<&Value>) -> Option<f32> {
    let s = v?.as_str()?;
    match s {
        "xxs" => Some(40.0),
        "xs" => Some(60.0),
        "sm" => Some(80.0),
        "md" => Some(100.0),
        "lg" => Some(120.0),
        "xl" => Some(140.0),
        "xxl" => Some(160.0),
        "3xl" => Some(180.0),
        "4xl" => Some(200.0),
        "5xl" => Some(220.0),
        other => parse_px(other),
    }
}

fn bubble_width(size: Option<&str>) -> f32 {
    match size.unwrap_or("mega") {
        "nano" => 120.0,
        "micro" => 160.0,
        "deca" => 220.0,
        "hecto" => 241.0,
        "kilo" => 260.0,
        "giga" => 386.0,
        _ => 300.0,
    }
}

/// Parses CSS pixel strings like `"12px"` or `"4.5px"`.
pub fn parse_px(s: &str) -> Option<f32> {
    s.trim().strip_suffix("px")?.trim().parse::<f32>().ok()
}

/// Parses hex colors (`#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA`) into [`Hsla`].
pub fn parse_color(input: &str) -> Option<Hsla> {
    let hex = input.trim().strip_prefix('#')?;
    if !hex.is_ascii() {
        return None;
    }
    match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            Some(rgb(((r as u32) << 16) | ((g as u32) << 8) | b as u32).into())
        }
        4 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            let a = u8::from_str_radix(&hex[3..4], 16).ok()? * 17;
            Some(rgba(((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | a as u32).into())
        }
        6 => {
            let val = u32::from_str_radix(hex, 16).ok()?;
            Some(rgb(val).into())
        }
        8 => {
            let val = u32::from_str_radix(hex, 16).ok()?;
            Some(rgba(val).into())
        }
        _ => None,
    }
}

fn parse_aspect_ratio(s: Option<&str>) -> f32 {
    let Some((w, h)) = s.and_then(|v| v.split_once(':')) else {
        return 1.0;
    };
    let rw = w.trim().parse::<f32>().ok().filter(|v| *v > 0.0).unwrap_or(1.0);
    let rh = h.trim().parse::<f32>().ok().filter(|v| *v > 0.0).unwrap_or(1.0);
    (rw / rh).clamp(0.1, 10.0)
}

/// Renders a parsed LINE Flex message (`bubble` or `carousel`) directly as a
/// light-themed card without wrapping it in a chat bubble.
pub fn render_flex_card(
    msg_id: &str,
    root: &Value,
    on_action: FlexActionCallback,
    cx: &mut App,
) -> AnyElement {
    if root.get("type").and_then(Value::as_str) == Some("carousel") {
        let mut row = div()
            .id(format!("flex-carousel-{msg_id}"))
            .flex()
            .flex_row()
            .gap(px(8.0))
            .max_w(px(560.0))
            .overflow_x_scroll()
            .pb(px(4.0));
        if let Some(items) = root.get("contents").and_then(Value::as_array) {
            for (ix, item) in items.iter().enumerate() {
                let id_prefix = format!("{msg_id}-c{ix}");
                row = row.child(render_bubble(&id_prefix, item, &on_action, cx));
            }
        }
        return row.into_any_element();
    }
    render_bubble(msg_id, root, &on_action, cx)
}

fn render_bubble(
    id_prefix: &str,
    node: &Value,
    on_action: &FlexActionCallback,
    cx: &mut App,
) -> AnyElement {
    let width = bubble_width(node.get("size").and_then(Value::as_str));
    let styles = node.get("styles");

    let mut card = div()
        .id(format!("flex-bubble-{id_prefix}"))
        .w(px(width))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .rounded(px(16.0))
        .bg(rgb(0xffffff))
        .text_color(rgb(0x111111))
        .overflow_hidden()
        .shadow_sm();

    if let Some(action) = node.get("action").and_then(parse_flex_action) {
        let cb = on_action.clone();
        card = card.cursor_pointer().on_click(move |_, window, cx| {
            cb(action.clone(), window, cx);
        });
    }

    let present: Vec<(&str, f32, &Value)> = [
        ("header", 20.0),
        ("hero", 0.0),
        ("body", 20.0),
        ("footer", 10.0),
    ]
    .into_iter()
    .filter_map(|(section, default_pad)| {
        node.get(section).map(|child| (section, default_pad, child))
    })
    .collect();
    let last_idx = present.len().saturating_sub(1);

    for (idx, (section, default_pad, child_node)) in present.into_iter().enumerate() {
        let is_first = idx == 0;
        let is_last = idx == last_idx;
        let sec_style = styles.and_then(|s| s.get(section));
        let mut wrapper = div().w_full().flex().flex_col().overflow_hidden();
        if is_first {
            wrapper = wrapper.rounded_t(px(16.0));
        }
        if is_last {
            wrapper = wrapper.rounded_b(px(16.0));
        }
        if let Some(bg) = sec_style
            .and_then(|s| s.get("backgroundColor"))
            .and_then(Value::as_str)
            .and_then(parse_color)
        {
            wrapper = wrapper.bg(bg);
        }
        if sec_style
            .and_then(|s| s.get("separator"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            let sep_color = sec_style
                .and_then(|s| s.get("separatorColor"))
                .and_then(Value::as_str)
                .and_then(parse_color)
                .unwrap_or_else(|| rgb(0xe5e5e5).into());
            wrapper = wrapper.border_t_1().border_color(sep_color);
        }
        let sec_id = format!("{id_prefix}-{section}");
        let child_el = if child_node.get("type").and_then(Value::as_str) == Some("box") {
            render_box_with_edges(
                &sec_id,
                child_node,
                Some(default_pad),
                width,
                (is_first, is_last),
                on_action,
                cx,
            )
        } else {
            render_component(
                &sec_id,
                child_node,
                false,
                None,
                Some(default_pad),
                width,
                on_action,
                cx,
            )
        };
        wrapper = wrapper.child(child_el);
        card = card.child(wrapper);
    }

    card.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_component(
    id_prefix: &str,
    node: &Value,
    horizontal: bool,
    gap: Option<f32>,
    default_pad: Option<f32>,
    available_width: f32,
    on_action: &FlexActionCallback,
    cx: &mut App,
) -> AnyElement {
    let kind = node.get("type").and_then(Value::as_str).unwrap_or("");
    let margin = space_size(node.get("margin")).or(gap);
    let action = node.get("action").and_then(parse_flex_action);

    let mut el: AnyElement = match kind {
        "box" => render_box(
            id_prefix,
            node,
            default_pad,
            available_width,
            on_action,
            cx,
        ),
        "text" => render_text(id_prefix, node, action.clone(), on_action),
        "image" => render_image(id_prefix, node, available_width, action.clone(), on_action, cx),
        "button" => render_button(id_prefix, node, on_action),
        "icon" => render_icon(node, cx),
        "separator" => {
            let color = node
                .get("color")
                .and_then(Value::as_str)
                .and_then(parse_color)
                .unwrap_or_else(|| rgb(0xe5e5e5).into());
            if horizontal {
                div()
                    .w(px(1.0))
                    .self_stretch()
                    .flex_shrink_0()
                    .bg(color)
                    .into_any_element()
            } else {
                div()
                    .h(px(1.0))
                    .w_full()
                    .flex_shrink_0()
                    .bg(color)
                    .into_any_element()
            }
        }
        "spacer" => {
            let s = space_size(node.get("size")).unwrap_or(8.0);
            if horizontal {
                div().w(px(s)).flex_shrink_0().into_any_element()
            } else {
                div().h(px(s)).flex_shrink_0().into_any_element()
            }
        }
        "filler" => div().flex_1().into_any_element(),
        "video" => {
            if let Some(alt) = node.get("altContent") {
                render_component(
                    &format!("{id_prefix}-alt"),
                    alt,
                    horizontal,
                    None,
                    None,
                    available_width,
                    on_action,
                    cx,
                )
            } else {
                div().into_any_element()
            }
        }
        _ => div().into_any_element(),
    };

    // Apply spacing margin, flex sizing, gravity, or absolute positioning wrapper when needed.
    let has_margin = margin.is_some_and(|m| m > 0.0);
    let fixed = if horizontal {
        node.get("width").is_some()
    } else {
        node.get("height").is_some()
    };
    let explicit_flex = node.get("flex").and_then(Value::as_i64);
    let absolute = node.get("position").and_then(Value::as_str) == Some("absolute");
    let gravity = node.get("gravity").and_then(Value::as_str);

    if absolute || has_margin || gravity.is_some() || (horizontal && explicit_flex != Some(0)) || (fixed && !horizontal) {
        let mut wrap = div().min_w_0();
        if absolute {
            wrap = wrap.absolute();
            if let Some(v) = space_size(node.get("offsetTop")) {
                wrap = wrap.top(px(v));
            }
            if let Some(v) = space_size(node.get("offsetStart")) {
                wrap = wrap.left(px(v));
            }
            if let Some(v) = space_size(node.get("offsetEnd")) {
                wrap = wrap.right(px(v));
            }
            if let Some(v) = space_size(node.get("offsetBottom")) {
                wrap = wrap.bottom(px(v));
            }
        } else {
            if let Some(m) = margin
                && m > 0.0
            {
                if horizontal {
                    wrap = wrap.ml(px(m));
                } else {
                    wrap = wrap.mt(px(m));
                }
            }
            if horizontal {
                let no_flex = matches!(kind, "icon" | "spacer" | "separator");
                let f = if fixed {
                    0
                } else if let Some(ef) = explicit_flex {
                    ef
                } else if no_flex {
                    0
                } else {
                    1
                };
                if f <= 0 {
                    wrap = wrap.flex_shrink_0();
                } else {
                    wrap = wrap.flex_1();
                }
            } else if fixed {
                wrap = wrap.flex_shrink_0();
            }
            match gravity {
                Some("center") => wrap = wrap.self_center(),
                Some("bottom") => wrap = wrap.self_end(),
                _ => {}
            }
        }
        el = wrap.child(el).into_any_element();
    }

    el
}

fn render_box(
    id_prefix: &str,
    node: &Value,
    default_pad: Option<f32>,
    available_width: f32,
    on_action: &FlexActionCallback,
    cx: &mut App,
) -> AnyElement {
    render_box_with_edges(
        id_prefix,
        node,
        default_pad,
        available_width,
        (false, false),
        on_action,
        cx,
    )
}

fn render_box_with_edges(
    id_prefix: &str,
    node: &Value,
    default_pad: Option<f32>,
    available_width: f32,
    (round_top, round_bottom): (bool, bool),
    on_action: &FlexActionCallback,
    cx: &mut App,
) -> AnyElement {
    let layout = node.get("layout").and_then(Value::as_str).unwrap_or("vertical");
    let horizontal = layout != "vertical";
    let spacing = space_size(node.get("spacing"));
    let pad = space_size(node.get("paddingAll")).or(default_pad).unwrap_or(0.0);
    let pad_t = space_size(node.get("paddingTop")).unwrap_or(pad);
    let pad_b = space_size(node.get("paddingBottom")).unwrap_or(pad);
    let pad_l = space_size(node.get("paddingStart")).unwrap_or(pad);
    let pad_r = space_size(node.get("paddingEnd")).unwrap_or(pad);

    let mut box_el = div()
        .id(format!("flex-box-{id_prefix}"))
        .relative()
        .flex()
        .overflow_hidden()
        .pt(px(pad_t))
        .pb(px(pad_b))
        .pl(px(pad_l))
        .pr(px(pad_r));

    if horizontal {
        box_el = box_el.flex_row();
    } else {
        box_el = box_el.flex_col();
    }

    if let Some(bg) = node
        .get("backgroundColor")
        .and_then(Value::as_str)
        .and_then(parse_color)
    {
        box_el = box_el.bg(bg);
    }

    if let Some(bw) = border_size(node.get("borderWidth"))
        && bw > 0.0
    {
        let bc = node
            .get("borderColor")
            .and_then(Value::as_str)
            .and_then(parse_color)
            .unwrap_or_else(|| rgb(0xe5e5e5).into());
        box_el = box_el.border(px(bw)).border_color(bc);
    }

    if let Some(r) = space_size(node.get("cornerRadius")) {
        box_el = box_el.rounded(px(r));
    } else {
        if round_top {
            box_el = box_el.rounded_t(px(16.0));
        }
        if round_bottom {
            box_el = box_el.rounded_b(px(16.0));
        }
    }

    if let Some(w) = node.get("width").and_then(Value::as_str).and_then(parse_px) {
        box_el = box_el.w(px(w));
    }
    if let Some(h) = node.get("height").and_then(Value::as_str).and_then(parse_px) {
        box_el = box_el.h(px(h));
    }

    match node.get("justifyContent").and_then(Value::as_str) {
        Some("center") => box_el = box_el.justify_center(),
        Some("flex-end") => box_el = box_el.justify_end(),
        Some("space-between") => box_el = box_el.justify_between(),
        Some("space-around") => box_el = box_el.justify_around(),
        _ => {}
    }

    match node.get("alignItems").and_then(Value::as_str) {
        Some("center") => box_el = box_el.items_center(),
        Some("flex-end") => box_el = box_el.items_end(),
        Some("flex-start") => box_el = box_el.items_start(),
        _ if layout == "baseline" => box_el = box_el.items_end(),
        _ => {}
    }

    if let Some(action) = node.get("action").and_then(parse_flex_action) {
        let cb = on_action.clone();
        box_el = box_el.cursor_pointer().on_click(move |_, window, cx| {
            cb(action.clone(), window, cx);
        });
    }

    let inner_width = (available_width - pad_l - pad_r).max(40.0);
    if let Some(contents) = node.get("contents").and_then(Value::as_array) {
        for (ix, child) in contents.iter().enumerate() {
            let child_gap = if ix == 0 { None } else { spacing };
            let child_id = format!("{id_prefix}-{ix}");
            box_el = box_el.child(render_component(
                &child_id,
                child,
                horizontal,
                child_gap,
                None,
                inner_width,
                on_action,
                cx,
            ));
        }
    }

    box_el.into_any_element()
}

fn render_text(
    id_prefix: &str,
    node: &Value,
    action: Option<FlexAction>,
    on_action: &FlexActionCallback,
) -> AnyElement {
    let size = text_size(node.get("size")).unwrap_or(16.0);
    let line_h = space_size(node.get("lineSpacing"))
        .map(|extra| size + extra)
        .unwrap_or(size * 1.32);
    let color = node
        .get("color")
        .and_then(Value::as_str)
        .and_then(parse_color)
        .unwrap_or_else(|| rgb(0x111111).into());
    let wrap = node.get("wrap").and_then(Value::as_bool).unwrap_or(false);

    let mut el = div()
        .id(format!("flex-txt-{id_prefix}"))
        .min_w_0()
        .text_size(px(size))
        .line_height(px(line_h))
        .text_color(color);

    if node.get("weight").and_then(Value::as_str) == Some("bold") {
        el = el.font_weight(FontWeight::BOLD);
    }
    if node.get("style").and_then(Value::as_str) == Some("italic") {
        el = el.italic();
    }
    match node.get("decoration").and_then(Value::as_str) {
        Some("underline") => el = el.underline(),
        Some("line-through") => el = el.line_through(),
        _ => {}
    }
    match node.get("align").and_then(Value::as_str) {
        Some("center") => el = el.text_center(),
        Some("end") => el = el.text_right(),
        _ => {}
    }
    if !wrap {
        el = el.truncate();
    }

    if let Some(spans) = node
        .get("contents")
        .and_then(Value::as_array)
        .filter(|s| !s.is_empty())
    {
        let mut combined = String::new();
        for sp in spans {
            if let Some(t) = sp.get("text").and_then(Value::as_str) {
                combined.push_str(t);
            }
        }
        el = el.child(combined);
    } else {
        let text = node.get("text").and_then(Value::as_str).unwrap_or("");
        el = el.child(text.to_string());
    }

    if let Some(action) = action {
        let cb = on_action.clone();
        el = el.cursor_pointer().on_click(move |_, window, cx| {
            cb(action.clone(), window, cx);
        });
    }

    el.into_any_element()
}

fn render_image(
    id_prefix: &str,
    node: &Value,
    available_width: f32,
    action: Option<FlexAction>,
    on_action: &FlexActionCallback,
    cx: &mut App,
) -> AnyElement {
    let url = node.get("url").and_then(Value::as_str).unwrap_or("");
    let full = node.get("size").and_then(Value::as_str) == Some("full");
    let width = if full {
        available_width
    } else {
        image_size(node.get("size")).unwrap_or(100.0).min(available_width)
    };
    let aspect = parse_aspect_ratio(node.get("aspectRatio").and_then(Value::as_str));
    let height = (width / aspect).clamp(24.0, 320.0);
    let fit = if node.get("aspectMode").and_then(Value::as_str) == Some("cover") {
        ObjectFit::Cover
    } else {
        ObjectFit::Contain
    };
    let bg = node
        .get("backgroundColor")
        .and_then(Value::as_str)
        .and_then(parse_color)
        .unwrap_or_else(|| hsla(0.0, 0.0, 0.94, 1.0));

    let body: AnyElement = if let Some(render_image) = image_cache::get_remote_url(url, cx) {
        img(ImageSource::Render(render_image))
            .w(px(width))
            .h(px(height))
            .object_fit(fit)
            .bg(bg)
            .into_any_element()
    } else {
        div()
            .w(px(width))
            .h(px(height))
            .bg(bg)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(18.0))
            .text_color(rgb(0x8a8c90))
            .child("🖼")
            .into_any_element()
    };

    let mut wrapper = div()
        .id(format!("flex-img-{id_prefix}"))
        .w_full()
        .flex()
        .child(body);
    wrapper = match node.get("align").and_then(Value::as_str) {
        Some("start") => wrapper.justify_start(),
        Some("end") => wrapper.justify_end(),
        _ => wrapper.justify_center(),
    };
    if let Some(action) = action {
        let cb = on_action.clone();
        wrapper = wrapper.cursor_pointer().on_click(move |_, window, cx| {
            cb(action.clone(), window, cx);
        });
    }
    wrapper.into_any_element()
}

fn render_button(
    id_prefix: &str,
    node: &Value,
    on_action: &FlexActionCallback,
) -> AnyElement {
    let style = node.get("style").and_then(Value::as_str).unwrap_or("link");
    let custom_color = node
        .get("color")
        .and_then(Value::as_str)
        .and_then(parse_color);
    let (bg, fg): (Hsla, Hsla) = match style {
        "primary" => (
            custom_color.unwrap_or_else(|| rgb(0x17c950).into()),
            rgb(0xffffff).into(),
        ),
        "secondary" => (
            custom_color.unwrap_or_else(|| rgb(0xdcdfe5).into()),
            rgb(0x111111).into(),
        ),
        _ => (
            hsla(0.0, 0.0, 0.0, 0.0),
            custom_color.unwrap_or_else(|| rgb(0x42659a).into()),
        ),
    };
    let h = if node.get("height").and_then(Value::as_str) == Some("sm") {
        40.0
    } else {
        52.0
    };
    let action = node.get("action").and_then(parse_flex_action);
    let label = action
        .as_ref()
        .and_then(|a| a.label.clone())
        .unwrap_or_default();

    let mut btn = div()
        .id(format!("flex-btn-{id_prefix}"))
        .w_full()
        .h(px(h))
        .px(px(12.0))
        .rounded(px(8.0))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(15.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(div().truncate().child(label));

    if let Some(action) = action {
        let cb = on_action.clone();
        btn = btn
            .cursor_pointer()
            .hover(|s| s.opacity(0.88))
            .on_click(move |_, window, cx| {
                cb(action.clone(), window, cx);
            });
    }

    btn.into_any_element()
}

fn render_icon(node: &Value, cx: &mut App) -> AnyElement {
    let url = node.get("url").and_then(Value::as_str).unwrap_or("");
    let size = text_size(node.get("size")).unwrap_or(16.0);
    if let Some(render_image) = image_cache::get_remote_url(url, cx) {
        img(ImageSource::Render(render_image))
            .size(px(size))
            .object_fit(ObjectFit::Contain)
            .into_any_element()
    } else {
        div().size(px(size)).flex_shrink_0().into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bubble_and_carousel_only() {
        assert!(parse_flex(None).is_none());
        assert!(parse_flex(Some("not json")).is_none());
        assert!(parse_flex(Some(r#"{"type":"box"}"#)).is_none());
        assert!(parse_flex(Some(r#"{"type":"bubble","body":{"type":"box"}}"#)).is_some());
        assert!(parse_flex(Some(r#"{"type":"carousel","contents":[]}"#)).is_some());
    }

    #[test]
    fn parses_px_and_hex_colors() {
        assert_eq!(parse_px("12px"), Some(12.0));
        assert_eq!(parse_px("4.5px"), Some(4.5));
        assert_eq!(parse_px("10%"), None);
        assert!(parse_color("#06C755").is_some());
        assert!(parse_color("#fff").is_some());
        assert!(parse_color("#11223344").is_some());
        assert!(parse_color("red").is_none());
        // Multi-byte UTF-8 input of byte length 3 or 4 must not panic on slicing.
        assert!(parse_color("#ก").is_none());
        assert!(parse_color("#กa").is_none());
    }

    #[test]
    fn parses_flex_actions_with_alt_desktop_uri() {
        let v: Value = serde_json::from_str(
            r#"{"type":"uri","label":"Open","uri":"https://a.example","altUri":{"desktop":"https://desktop.example"}}"#,
        )
        .unwrap();
        let action = parse_flex_action(&v).unwrap();
        assert_eq!(action.kind, "uri");
        assert_eq!(action.label.as_deref(), Some("Open"));
        assert_eq!(action.uri.as_deref(), Some("https://desktop.example"));
    }
}
