//! Message reaction chips, "who reacted" popover, and 6-reaction picker.
//!
//! Mirrors `desktop/src/components/Reactions.tsx` and `desktop/src/lib/reactions.ts`.
//! Embeds LINE's bundled Moon reaction PNG art directly with emoji fallback.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, FontWeight, ImageSource, InteractiveElement, IntoElement, MouseButton,
    ObjectFit, ParentElement, Pixels, Point, RenderImage, StatefulInteractiveElement, Styled,
    StyledImage, Window, anchored, deferred, div, hsla, img, point, prelude::FluentBuilder, px,
};
use laab_core::model::Reaction;

use crate::components::avatar::{AvatarProps, render_avatar};
use crate::components::context_menu::clamp_menu_origin;
use crate::image_cache;
use crate::theme::Theme;

/// Metadata for one of the 6 predefined LINE reactions.
#[derive(Debug, Clone, Copy)]
pub struct PredefinedReaction {
    pub name: &'static str,
    pub emoji: &'static str,
    png_bytes: &'static [u8],
}

/// Ordered predefined reaction set matching `desktop/src/lib/reactions.ts`.
pub const PREDEFINED: &[PredefinedReaction] = &[
    PredefinedReaction {
        name: "NICE",
        emoji: "👍",
        png_bytes: include_bytes!("../../../../desktop/src/assets/reactions/NICE.png"),
    },
    PredefinedReaction {
        name: "LOVE",
        emoji: "❤️",
        png_bytes: include_bytes!("../../../../desktop/src/assets/reactions/LOVE.png"),
    },
    PredefinedReaction {
        name: "FUN",
        emoji: "😆",
        png_bytes: include_bytes!("../../../../desktop/src/assets/reactions/FUN.png"),
    },
    PredefinedReaction {
        name: "AMAZING",
        emoji: "😮",
        png_bytes: include_bytes!("../../../../desktop/src/assets/reactions/AMAZING.png"),
    },
    PredefinedReaction {
        name: "SAD",
        emoji: "😢",
        png_bytes: include_bytes!("../../../../desktop/src/assets/reactions/SAD.png"),
    },
    PredefinedReaction {
        name: "OMG",
        emoji: "😱",
        png_bytes: include_bytes!("../../../../desktop/src/assets/reactions/OMG.png"),
    },
];

thread_local! {
    static REACTION_ART_CACHE: RefCell<HashMap<&'static str, Option<Arc<RenderImage>>>> =
        RefCell::new(HashMap::new());
}

fn reaction_art(name: &str, cx: &mut App) -> Option<Arc<RenderImage>> {
    let spec = PREDEFINED.iter().find(|r| r.name == name)?;
    REACTION_ART_CACHE.with(|cache| {
        let mut map = cache.borrow_mut();
        if let Some(cached) = map.get(spec.name) {
            return cached.clone();
        }
        let decoded =
            image_cache::decode_to_render_image(spec.png_bytes.to_vec(), &cx.svg_renderer()).ok();
        map.insert(spec.name, decoded.clone());
        decoded
    })
}

/// Emoji fallback for any reaction string (predefined or `PAID:...`).
pub fn emoji_for(reaction: &str) -> &'static str {
    PREDEFINED
        .iter()
        .find(|r| r.name == reaction)
        .map(|r| r.emoji)
        .unwrap_or("✨")
}

/// Returns up to three most-used reaction names, ordered by frequency descending.
pub fn top_types(list: &[Reaction]) -> Vec<String> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for r in list {
        if let Some(entry) = counts.iter_mut().find(|(k, _)| k == &r.reaction) {
            entry.1 += 1;
        } else {
            counts.push((r.reaction.clone(), 1));
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1));
    counts.into_iter().take(3).map(|(k, _)| k).collect()
}

/// Picking the same reaction again cancels it (`None`).
pub fn next_reaction(current: Option<&str>, picked: &str) -> Option<String> {
    if current == Some(picked) {
        None
    } else {
        Some(picked.to_string())
    }
}

/// Returns the current user's reaction on a message, if any.
pub fn my_reaction<'a>(list: &'a [Reaction], me: &str) -> Option<&'a str> {
    list.iter()
        .find(|r| r.user_id == me || (me == "me" && r.user_id == "me"))
        .map(|r| r.reaction.as_str())
}

/// Callback invoked when the user picks a reaction (`None` removes current).
pub type ReactionPickCallback = Rc<dyn Fn(Option<String>, &mut Window, &mut App)>;

/// Renders a single reaction glyph (Moon PNG art when available, else emoji).
pub fn render_glyph(reaction: &str, size: f32, cx: &mut App) -> AnyElement {
    if let Some(ri) = reaction_art(reaction, cx) {
        img(ImageSource::Render(ri))
            .size(px(size))
            .object_fit(ObjectFit::Contain)
            .into_any_element()
    } else {
        div()
            .text_size(px((size * 0.85).max(12.0)))
            .line_height(px(size))
            .child(emoji_for(reaction))
            .into_any_element()
    }
}

/// Renders the compact reaction badge below a message bubble, plus an optional
/// "who reacted" popover when `open` is true.
pub fn render_reaction_badge(
    msg_id: &str,
    list: &[Reaction],
    me: &str,
    name_for: &dyn Fn(&str) -> String,
    open: bool,
    theme: Theme,
    on_toggle: Rc<dyn Fn(String, &mut Window, &mut App)>,
    cx: &mut App,
) -> Option<AnyElement> {
    if list.is_empty() {
        return None;
    }
    let types = top_types(list);
    let mut chip = div()
        .id(format!("reaction-badge-{msg_id}"))
        .px(px(5.0))
        .py(px(2.0))
        .rounded_full()
        .bg(theme.popover)
        .border_1()
        .border_color(theme.separator)
        .shadow_sm()
        .cursor_pointer()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .hover(|s| s.border_color(theme.line_green));

    let msg_id_owned = msg_id.to_string();
    chip = chip.on_click(move |_, window, cx| {
        on_toggle(msg_id_owned.clone(), window, cx);
    });

    for t in &types {
        chip = chip.child(render_glyph(t, 16.0, cx));
    }
    if list.len() > 1 {
        chip = chip.child(
            div()
                .pl(px(2.0))
                .pr(px(1.0))
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.secondary)
                .child(list.len().to_string()),
        );
    }

    let mut wrapper = div().relative().flex().flex_col().child(chip);

    if open {
        let mut people = list.to_vec();
        people.sort_by(|a, b| {
            let a_me = a.user_id == me;
            let b_me = b.user_id == me;
            match (a_me, b_me) {
                (true, false) => std::cmp::Ordering::Less,
                (false, true) => std::cmp::Ordering::Greater,
                _ => name_for(&a.user_id).cmp(&name_for(&b.user_id)),
            }
        });

        let mut rows = div()
            .id(("reaction-popover-list", list.len()))
            .flex()
            .flex_col()
            .py(px(4.0))
            .max_h(px(220.0))
            .overflow_y_scroll();
        for r in &people {
            let display_name = if r.user_id == me {
                "คุณ".to_string()
            } else {
                name_for(&r.user_id)
            };
            rows = rows.child(
                div()
                    .px(px(12.0))
                    .py(px(5.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(render_avatar(
                        AvatarProps::new(&r.user_id, &display_name, 26.0),
                        theme,
                        cx,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(theme.primary)
                            .child(display_name),
                    )
                    .child(render_glyph(&r.reaction, 18.0, cx)),
            );
        }

        wrapper = wrapper.child(
            div()
                .mt(px(4.0))
                .w(px(220.0))
                .rounded(px(10.0))
                .bg(theme.popover)
                .border_1()
                .border_color(theme.separator)
                .shadow_lg()
                .overflow_hidden()
                .child(
                    div()
                        .px(px(12.0))
                        .py(px(7.0))
                        .border_b_1()
                        .border_color(theme.separator)
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.primary)
                        .child(format!("รีแอคชัน {}", list.len())),
                )
                .child(rows),
        );
    }

    Some(wrapper.into_any_element())
}

/// Renders the floating 6-reaction picker bar anchored near `position`.
pub fn render_reaction_picker(
    position: Point<Pixels>,
    current: Option<&str>,
    theme: Theme,
    viewport_size: gpui::Size<Pixels>,
    on_pick: ReactionPickCallback,
    on_dismiss: Rc<dyn Fn(&mut Window, &mut App)>,
    cx: &mut App,
) -> AnyElement {
    let width = 264.0;
    let height = 50.0;
    let vw: f32 = viewport_size.width.into();
    let vh: f32 = viewport_size.height.into();
    let (left, top) = clamp_menu_origin(position, width, height, vw, vh);

    let mut bar = div()
        .id("reaction-picker-bar")
        .h(px(height))
        .px(px(8.0))
        .rounded_full()
        .bg(theme.menu)
        .border_1()
        .border_color(theme.separator)
        .shadow_lg()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

    for spec in PREDEFINED {
        let active = current == Some(spec.name);
        let next = next_reaction(current, spec.name);
        let pick = on_pick.clone();
        let dismiss = on_dismiss.clone();
        let glyph = render_glyph(spec.name, 26.0, cx);

        bar = bar.child(
            div()
                .id(format!("reaction-opt-{}", spec.name))
                .size(px(36.0))
                .rounded_full()
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .when(active, |el| {
                    el.bg(theme.menu_hover)
                        .border_1()
                        .border_color(theme.line_green)
                })
                .hover(|s| s.bg(theme.menu_hover))
                .on_click(move |_, window, cx| {
                    dismiss(window, cx);
                    pick(next.clone(), window, cx);
                })
                .child(glyph),
        );
    }

    let dismiss_left = on_dismiss.clone();
    let dismiss_right = on_dismiss;
    deferred(
        anchored()
            .position(point(px(0.0), px(0.0)))
            .child(
                div()
                    .id("reaction-picker-backdrop")
                    .relative()
                    .w(viewport_size.width)
                    .h(viewport_size.height)
                    .bg(hsla(0.0, 0.0, 0.0, 0.0))
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        dismiss_left(window, cx);
                    })
                    .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                        cx.stop_propagation();
                        dismiss_right(window, cx);
                    })
                    .child(div().absolute().left(px(left)).top(px(top)).child(bar)),
            ),
    )
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rx(user_id: &str, reaction: &str) -> Reaction {
        Reaction {
            user_id: user_id.into(),
            reaction: reaction.into(),
        }
    }

    #[test]
    fn top_types_orders_by_frequency_and_caps_at_three() {
        let list = vec![
            rx("u1", "FUN"),
            rx("u2", "LOVE"),
            rx("u3", "LOVE"),
            rx("u4", "NICE"),
            rx("u5", "SAD"),
            rx("u6", "LOVE"),
            rx("u7", "NICE"),
        ];
        assert_eq!(top_types(&list), vec!["LOVE", "NICE", "FUN"]);
    }

    #[test]
    fn next_reaction_toggles_off_when_same() {
        assert_eq!(next_reaction(Some("LOVE"), "LOVE"), None);
        assert_eq!(next_reaction(Some("LOVE"), "NICE"), Some("NICE".into()));
        assert_eq!(next_reaction(None, "AMAZING"), Some("AMAZING".into()));
    }

    #[test]
    fn emoji_for_handles_predefined_and_paid() {
        assert_eq!(emoji_for("NICE"), "👍");
        assert_eq!(emoji_for("OMG"), "😱");
        assert_eq!(emoji_for("PAID:5ac1:001:1:0"), "✨");
    }
}
