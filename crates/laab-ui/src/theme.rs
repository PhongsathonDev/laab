//! Color tokens extracted from `desktop/src/index.css` for Light and Dark modes.

use gpui::{Hsla, Rgba, hsla, rgb};

/// Active appearance mode for the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    Light,
    #[default]
    Dark,
}

impl ThemeMode {
    /// Returns the opposite theme mode.
    pub fn toggled(self) -> Self {
        match self {
            Self::Light => Self::Dark,
            Self::Dark => Self::Light,
        }
    }

    /// Short Thai label for the current mode.
    pub fn label(self) -> &'static str {
        match self {
            Self::Light => "โหมดสว่าง",
            Self::Dark => "โหมดมืด",
        }
    }
}

/// Complete LAAB color palette matching LINE for Mac/Windows.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub mode: ThemeMode,
    pub rail: Hsla,
    pub list: Hsla,
    pub row_selected: Hsla,
    pub row_hover: Hsla,
    pub field: Hsla,
    pub chat: Hsla,
    pub separator: Hsla,
    pub incoming: Hsla,
    pub outgoing: Hsla,
    pub outgoing_text: Hsla,
    pub date_chip: Hsla,
    pub chip_text: Hsla,
    pub primary: Hsla,
    pub secondary: Hsla,
    pub rail_icon: Hsla,
    pub rail_icon_active: Hsla,
    pub line_green: Hsla,
    pub badge_red: Hsla,
    pub pin: Hsla,
    pub bookmark: Hsla,
    pub oa_verified: Hsla,
    pub mention: Hsla,
    pub popover: Hsla,
    pub menu: Hsla,
    pub menu_hover: Hsla,
    pub menu_text: Hsla,
}

fn hex(value: u32) -> Hsla {
    rgb(value).into()
}

fn hexa(value: u32, alpha: f32) -> Hsla {
    let mut color: Rgba = rgb(value);
    color.a = alpha.clamp(0.0, 1.0);
    color.into()
}

impl Theme {
    /// Returns the color palette for the requested mode.
    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self::light(),
            ThemeMode::Dark => Self::dark(),
        }
    }

    /// Light theme palette from `desktop/src/index.css`.
    pub fn light() -> Self {
        Self {
            mode: ThemeMode::Light,
            rail: hex(0xedeef0),
            list: hex(0xffffff),
            row_selected: hex(0xeff0f2),
            row_hover: hex(0xf6f7f8),
            field: hex(0xf0f1f3),
            chat: hex(0xffffff),
            separator: hex(0xe3e4e6),
            incoming: hex(0xedeef0),
            outgoing: hex(0x67dd71),
            outgoing_text: hex(0x111a11),
            date_chip: hexa(0xf0f1f3, 0.70),
            chip_text: hex(0x8a8c90),
            primary: hex(0x111111),
            secondary: hex(0x8a8c90),
            rail_icon: hex(0x8a8c90),
            rail_icon_active: hex(0x111111),
            line_green: hex(0x06c755),
            badge_red: hex(0xff334b),
            pin: hex(0x6489e5),
            bookmark: hex(0xb57a14),
            oa_verified: hex(0x2f6fde),
            mention: hex(0x1f5fd1),
            popover: hex(0xffffff),
            menu: hex(0xffffff),
            menu_hover: hex(0xececec),
            menu_text: hex(0x111111),
        }
    }

    /// Dark theme palette from `desktop/src/index.css`.
    pub fn dark() -> Self {
        Self {
            mode: ThemeMode::Dark,
            rail: hex(0x1f1f1f),
            list: hex(0x2d2f2f),
            row_selected: hex(0x333536),
            row_hover: hex(0x303232),
            field: hex(0x474747),
            chat: hex(0x2c2e2f),
            separator: hex(0x393b3c),
            incoming: hex(0x555555),
            outgoing: hex(0x67dd71),
            outgoing_text: hex(0x111a11),
            date_chip: hexa(0x262729, 0.48),
            chip_text: hex(0x949494),
            primary: hex(0xe6e6e6),
            secondary: hex(0x8e9093),
            rail_icon: hex(0x777777),
            rail_icon_active: hex(0xe6e6e6),
            line_green: hex(0x06c755),
            badge_red: hex(0xff334b),
            pin: hex(0x6489e5),
            bookmark: hex(0xe0b24a),
            oa_verified: hex(0x2f6fde),
            mention: hex(0xa9ccff),
            popover: hex(0x3a3c3d),
            menu: hex(0x3f3f3f),
            menu_hover: hex(0x474747),
            menu_text: hex(0xdfdfdf),
        }
    }

    /// Subtle translucent white/black overlay used for pill highlights.
    pub fn subtle_accent(&self) -> Hsla {
        match self.mode {
            ThemeMode::Light => hsla(0.0, 0.0, 0.0, 0.06),
            ThemeMode::Dark => hsla(0.0, 0.0, 1.0, 0.08),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_switches_between_light_and_dark() {
        assert_eq!(ThemeMode::Light.toggled(), ThemeMode::Dark);
        assert_eq!(ThemeMode::Dark.toggled(), ThemeMode::Light);
    }

    #[test]
    fn shared_brand_colors_match_across_modes() {
        let light = Theme::light();
        let dark = Theme::dark();
        assert_eq!(light.outgoing, dark.outgoing);
        assert_eq!(light.outgoing_text, dark.outgoing_text);
        assert_eq!(light.line_green, dark.line_green);
        assert_eq!(light.badge_red, dark.badge_red);
        assert_eq!(light.pin, dark.pin);
        assert_eq!(light.oa_verified, dark.oa_verified);
        assert_ne!(light.chat, dark.chat);
        assert_ne!(light.rail, dark.rail);
        assert_ne!(light.list, dark.list);
    }
}
