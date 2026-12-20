//! Reusable native floating context menu popover (`theme.menu` / `theme.menu_hover`).
//!
//! Mirrors `desktop/src/components/kit.tsx` (`Ctx` / `popupClass` / `itemClass`).

use std::rc::Rc;

use gpui::{
    AnyElement, App, FontWeight, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Pixels, Point, StatefulInteractiveElement, Styled, Window, anchored, deferred, div, hsla,
    point, prelude::FluentBuilder, px,
};

use crate::theme::Theme;

/// Callback invoked when a context menu item is clicked.
pub type MenuAction = Rc<dyn Fn(&mut Window, &mut App)>;

/// Single entry inside a [`ContextMenuState`].
#[derive(Clone)]
pub enum ContextMenuItem {
    Action {
        label: String,
        shortcut: Option<String>,
        danger: bool,
        disabled: bool,
        on_click: MenuAction,
    },
    Checkbox {
        label: String,
        checked: bool,
        on_click: MenuAction,
    },
    Header(String),
    Separator,
}

impl ContextMenuItem {
    pub fn action(label: impl Into<String>, on_click: MenuAction) -> Self {
        Self::Action {
            label: label.into(),
            shortcut: None,
            danger: false,
            disabled: false,
            on_click,
        }
    }

    pub fn danger(label: impl Into<String>, on_click: MenuAction) -> Self {
        Self::Action {
            label: label.into(),
            shortcut: None,
            danger: true,
            disabled: false,
            on_click,
        }
    }

    #[allow(dead_code)]
    pub fn action_with_shortcut(
        label: impl Into<String>,
        shortcut: impl Into<String>,
        on_click: MenuAction,
    ) -> Self {
        Self::Action {
            label: label.into(),
            shortcut: Some(shortcut.into()),
            danger: false,
            disabled: false,
            on_click,
        }
    }

    pub fn checkbox(label: impl Into<String>, checked: bool, on_click: MenuAction) -> Self {
        Self::Checkbox {
            label: label.into(),
            checked,
            on_click,
        }
    }

    pub fn header(label: impl Into<String>) -> Self {
        Self::Header(label.into())
    }
}

/// Active floating context menu positioned in window coordinates.
#[derive(Clone)]
pub struct ContextMenuState {
    pub position: Point<Pixels>,
    pub items: Vec<ContextMenuItem>,
}

impl ContextMenuState {
    pub fn new(position: Point<Pixels>, items: Vec<ContextMenuItem>) -> Self {
        Self { position, items }
    }
}

/// Clamps a menu origin so it stays comfortably inside the viewport.
pub fn clamp_menu_origin(
    pos: Point<Pixels>,
    menu_width: f32,
    menu_height: f32,
    viewport_width: f32,
    viewport_height: f32,
) -> (f32, f32) {
    let margin = 8.0;
    let x: f32 = pos.x.into();
    let y: f32 = pos.y.into();
    let max_x = (viewport_width - menu_width - margin).max(margin);
    let max_y = (viewport_height - menu_height - margin).max(margin);
    (x.clamp(margin, max_x), y.clamp(margin, max_y))
}

/// Estimates menu height for viewport clamping.
pub fn estimate_menu_height(items: &[ContextMenuItem]) -> f32 {
    let mut h = 10.0; // vertical padding
    for item in items {
        h += match item {
            ContextMenuItem::Separator => 9.0,
            ContextMenuItem::Header(_) => 24.0,
            ContextMenuItem::Action { .. } | ContextMenuItem::Checkbox { .. } => 30.0,
        };
    }
    h
}

/// Renders a floating context menu overlay using `deferred(...)` so it floats
/// above scrolling lists and sibling panes.
pub fn render_context_menu(
    id_prefix: &'static str,
    state: &ContextMenuState,
    theme: Theme,
    viewport_size: gpui::Size<Pixels>,
    on_dismiss: MenuAction,
) -> AnyElement {
    let menu_width = 212.0;
    let menu_height = estimate_menu_height(&state.items);
    let vw: f32 = viewport_size.width.into();
    let vh: f32 = viewport_size.height.into();
    let (left, top) = clamp_menu_origin(state.position, menu_width, menu_height, vw, vh);

    let mut panel = div()
        .id((id_prefix, 0usize))
        .w(px(menu_width))
        .py(px(5.0))
        .rounded(px(10.0))
        .bg(theme.menu)
        .border_1()
        .border_color(theme.separator)
        .shadow_lg()
        .flex()
        .flex_col()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

    for (ix, item) in state.items.iter().enumerate() {
        match item {
            ContextMenuItem::Separator => {
                panel = panel.child(
                    div()
                        .mx(px(10.0))
                        .my(px(4.0))
                        .h(px(1.0))
                        .bg(theme.separator),
                );
            }
            ContextMenuItem::Header(text) => {
                panel = panel.child(
                    div()
                        .px(px(12.0))
                        .pt(px(5.0))
                        .pb(px(3.0))
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.secondary)
                        .child(text.clone()),
                );
            }
            ContextMenuItem::Action {
                label,
                shortcut,
                danger,
                disabled,
                on_click,
            } => {
                let text_color = if *disabled {
                    theme.secondary
                } else if *danger {
                    theme.badge_red
                } else {
                    theme.menu_text
                };
                let dismiss = on_dismiss.clone();
                let action = on_click.clone();
                let is_disabled = *disabled;

                let mut row = div()
                    .id((id_prefix, ix + 1))
                    .mx(px(4.0))
                    .px(px(9.0))
                    .h(px(29.0))
                    .rounded(px(6.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .text_size(px(12.5))
                    .text_color(text_color)
                    .when(is_disabled, |el| el.opacity(0.5))
                    .when(!is_disabled, |el| {
                        el.cursor_pointer()
                            .hover(|s| s.bg(theme.menu_hover))
                            .on_click(move |_, window, cx| {
                                dismiss(window, cx);
                                action(window, cx);
                            })
                    })
                    .child(div().min_w_0().truncate().child(label.clone()));

                if let Some(sc) = shortcut {
                    row = row.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.0))
                            .text_color(theme.secondary)
                            .child(sc.clone()),
                    );
                }
                panel = panel.child(row);
            }
            ContextMenuItem::Checkbox {
                label,
                checked,
                on_click,
            } => {
                let dismiss = on_dismiss.clone();
                let action = on_click.clone();
                let check = if *checked { "✓" } else { "" };

                let row = div()
                    .id((id_prefix, ix + 1))
                    .mx(px(4.0))
                    .px(px(9.0))
                    .h(px(29.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(12.5))
                    .text_color(theme.menu_text)
                    .hover(|s| s.bg(theme.menu_hover))
                    .on_click(move |_, window, cx| {
                        dismiss(window, cx);
                        action(window, cx);
                    })
                    .child(
                        div()
                            .w(px(14.0))
                            .flex_shrink_0()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme.line_green)
                            .child(check),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(label.clone()));

                panel = panel.child(row);
            }
        }
    }

    let dismiss_left = on_dismiss.clone();
    let dismiss_right = on_dismiss;
    deferred(
        anchored()
            .position(point(px(0.0), px(0.0)))
            .child(
                div()
                    .id((id_prefix, 10_000usize))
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
                    .child(div().absolute().left(px(left)).top(px(top)).child(panel)),
            ),
    )
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::point;

    #[test]
    fn clamps_menu_inside_viewport() {
        let (x, y) = clamp_menu_origin(point(px(1050.0), px(700.0)), 212.0, 200.0, 1100.0, 720.0);
        assert_eq!(x, 880.0);
        assert_eq!(y, 512.0);

        let (x2, y2) = clamp_menu_origin(point(px(-20.0), px(2.0)), 212.0, 100.0, 800.0, 600.0);
        assert_eq!(x2, 8.0);
        assert_eq!(y2, 8.0);
    }

    #[test]
    fn estimates_height_for_mixed_items() {
        let noop: MenuAction = Rc::new(|_, _| {});
        let items = vec![
            ContextMenuItem::header("โฟลเดอร์"),
            ContextMenuItem::action("ปักหมุด", noop.clone()),
            ContextMenuItem::Separator,
            ContextMenuItem::checkbox("งาน", true, noop),
        ];
        assert_eq!(estimate_menu_height(&items), 10.0 + 24.0 + 30.0 + 9.0 + 30.0);
    }
}
