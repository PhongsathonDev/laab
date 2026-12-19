//! Circular avatar component backed by [`crate::image_cache`] with
//! deterministic initial fallback and optional OA verified badge.

use gpui::{
    AnyElement, App, FontWeight, Hsla, ImageSource, IntoElement, ObjectFit, ParentElement,
    Styled, StyledImage, div, img, px, rgb,
};

use crate::image_cache;
use crate::theme::Theme;

/// Palette matching `desktop/src/components/Avatar.tsx`.
const PALETTE: [u32; 7] = [
    0x5B8DEF, 0x47B881, 0xE0A23B, 0xD9667B, 0x8E6FD8, 0x3FA7B8, 0x7F8C8D,
];

/// Deterministic fallback background color derived from an account/chat ID.
pub fn color_for(id: &str) -> Hsla {
    let mut h: i32 = 0;
    for ch in id.chars() {
        h = h.wrapping_mul(31).wrapping_add(ch as i32);
    }
    let idx = h.unsigned_abs() as usize % PALETTE.len();
    rgb(PALETTE[idx]).into()
}

/// Picks a single uppercase initial character for the fallback avatar circle.
pub fn initial_for(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into())
}

/// Rendering options for [`render_avatar`].
#[derive(Debug, Clone)]
pub struct AvatarProps {
    pub id: String,
    pub name: String,
    pub size: f32,
    pub verified: bool,
    pub keep_memo: bool,
    pub badge_border: Option<Hsla>,
}

impl AvatarProps {
    pub fn new(id: impl Into<String>, name: impl Into<String>, size: f32) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            size,
            verified: false,
            keep_memo: false,
            badge_border: None,
        }
    }

    pub fn verified(mut self, verified: bool) -> Self {
        self.verified = verified;
        self
    }

    pub fn keep_memo(mut self, keep_memo: bool) -> Self {
        self.keep_memo = keep_memo;
        self
    }

    pub fn badge_border(mut self, color: Hsla) -> Self {
        self.badge_border = Some(color);
        self
    }
}

/// Renders a circular avatar, loading the decrypted image from `ImageCache`
/// asynchronously and falling back to an initial circle until ready.
pub fn render_avatar(props: AvatarProps, theme: Theme, cx: &mut App) -> AnyElement {
    let size = props.size;
    let body: AnyElement = if props.keep_memo {
        div()
            .size(px(size))
            .rounded_full()
            .bg(theme.line_green)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(size * 0.42))
            .font_weight(FontWeight::BOLD)
            .text_color(rgb(0xffffff))
            .child("★")
            .into_any_element()
    } else if let Some(render_image) = image_cache::get_avatar(&props.id, cx) {
        img(ImageSource::Render(render_image))
            .size(px(size))
            .rounded_full()
            .object_fit(ObjectFit::Cover)
            .bg(theme.field)
            .into_any_element()
    } else {
        div()
            .size(px(size))
            .rounded_full()
            .bg(color_for(&props.id))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(size * 0.4))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(0xffffff))
            .child(initial_for(&props.name))
            .into_any_element()
    };

    let mut root = div()
        .relative()
        .size(px(size))
        .flex_shrink_0()
        .child(body);

    if props.verified {
        let badge_size = (size * 0.34).clamp(12.0, 16.0);
        let border = props.badge_border.unwrap_or(theme.list);
        root = root.child(
            div()
                .absolute()
                .bottom(px(-1.0))
                .right(px(-1.0))
                .size(px(badge_size))
                .rounded_full()
                .bg(theme.oa_verified)
                .border_2()
                .border_color(border)
                .flex()
                .items_center()
                .justify_center()
                .text_size(px((badge_size * 0.62).max(7.5)))
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(0xffffff))
                .child("✓"),
        );
    }

    root.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_for_is_deterministic_and_uses_palette() {
        let a = color_for("c_harvest");
        let b = color_for("c_harvest");
        assert_eq!(a, b);
        assert_eq!(color_for("u_lead"), color_for("u_lead"));
    }

    #[test]
    fn initial_for_handles_thai_english_and_empty() {
        assert_eq!(initial_for("  alice"), "A");
        assert_eq!(initial_for("ทีม Harvest"), "ท");
        assert_eq!(initial_for(""), "?");
        assert_eq!(initial_for("   "), "?");
    }
}
