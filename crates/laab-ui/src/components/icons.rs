//! Monochrome vector SVG icons embedded in the binary for crisp GPUI rendering.
//!
//! Paths mirror `desktop/src/components/Icons.tsx` so Windows matches macOS tone.
//! GPUI tints `svg()` output with `.text_color(color)`, so every SVG stays single-color.

use std::borrow::Cow;

use gpui::{AssetSource, Hsla, Result, SharedString, Styled, Svg, px, svg};

/// Embedded SVG asset source registered on the GPUI application.
#[derive(Default)]
pub struct EmbeddedAssets;

impl AssetSource for EmbeddedAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(IconName::from_path(path).map(|name| Cow::Borrowed(name.svg_bytes())))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        if path.is_empty() || path == "icons" || path == "icons/" {
            return Ok(IconName::ALL
                .iter()
                .map(|icon| SharedString::from(icon.path()))
                .collect());
        }
        Ok(Vec::new())
    }
}

/// Logical identifier for a monochrome UI chrome icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconName {
    Bubble,
    Bookmark,
    BookmarkFilled,
    Calendar,
    Search,
    Sun,
    Moon,
    More,
    Pin,
    Bell,
    BellSlash,
    Folder,
    FolderOpen,
    Sort,
    Megaphone,
    ChevronDown,
    ChevronUp,
    ChevronRight,
    ChevronLeft,
    Close,
    Check,
    Info,
    Paperclip,
    Smile,
    Doc,
    Photo,
    Play,
    Pause,
    Phone,
    Video,
    Lock,
    Place,
    Mail,
    ArrowUp,
    ArrowDown,
}

impl IconName {
    pub const ALL: &'static [IconName] = &[
        Self::Bubble,
        Self::Bookmark,
        Self::BookmarkFilled,
        Self::Calendar,
        Self::Search,
        Self::Sun,
        Self::Moon,
        Self::More,
        Self::Pin,
        Self::Bell,
        Self::BellSlash,
        Self::Folder,
        Self::FolderOpen,
        Self::Sort,
        Self::Megaphone,
        Self::ChevronDown,
        Self::ChevronUp,
        Self::ChevronRight,
        Self::ChevronLeft,
        Self::Close,
        Self::Check,
        Self::Info,
        Self::Paperclip,
        Self::Smile,
        Self::Doc,
        Self::Photo,
        Self::Play,
        Self::Pause,
        Self::Phone,
        Self::Video,
        Self::Lock,
        Self::Place,
        Self::Mail,
        Self::ArrowUp,
        Self::ArrowDown,
    ];

    /// Asset path passed to `gpui::svg().path(...)`.
    pub const fn path(self) -> &'static str {
        match self {
            Self::Bubble => "icons/bubble.svg",
            Self::Bookmark => "icons/bookmark.svg",
            Self::BookmarkFilled => "icons/bookmark-filled.svg",
            Self::Calendar => "icons/calendar.svg",
            Self::Search => "icons/search.svg",
            Self::Sun => "icons/sun.svg",
            Self::Moon => "icons/moon.svg",
            Self::More => "icons/more.svg",
            Self::Pin => "icons/pin.svg",
            Self::Bell => "icons/bell.svg",
            Self::BellSlash => "icons/bell-slash.svg",
            Self::Folder => "icons/folder.svg",
            Self::FolderOpen => "icons/folder-open.svg",
            Self::Sort => "icons/sort.svg",
            Self::Megaphone => "icons/megaphone.svg",
            Self::ChevronDown => "icons/chevron-down.svg",
            Self::ChevronUp => "icons/chevron-up.svg",
            Self::ChevronRight => "icons/chevron-right.svg",
            Self::ChevronLeft => "icons/chevron-left.svg",
            Self::Close => "icons/close.svg",
            Self::Check => "icons/check.svg",
            Self::Info => "icons/info.svg",
            Self::Paperclip => "icons/paperclip.svg",
            Self::Smile => "icons/smile.svg",
            Self::Doc => "icons/doc.svg",
            Self::Photo => "icons/photo.svg",
            Self::Play => "icons/play.svg",
            Self::Pause => "icons/pause.svg",
            Self::Phone => "icons/phone.svg",
            Self::Video => "icons/video.svg",
            Self::Lock => "icons/lock.svg",
            Self::Place => "icons/place.svg",
            Self::Mail => "icons/mail.svg",
            Self::ArrowUp => "icons/arrow-up.svg",
            Self::ArrowDown => "icons/arrow-down.svg",
        }
    }

    pub fn from_path(path: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|i| i.path() == path)
    }

    /// Raw UTF-8 SVG bytes for this icon.
    pub const fn svg_bytes(self) -> &'static [u8] {
        match self {
            Self::Bubble => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M12 3C6.5 3 2 6.6 2 11c0 2.5 1.4 4.7 3.6 6.2L5 21l4-2.2c1 .3 2 .4 3 .4 5.5 0 10-3.6 10-8.1S17.5 3 12 3Z"/></svg>"##,
            Self::Bookmark => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linejoin="round"><path d="M6.5 3.5h11a1 1 0 0 1 1 1V20l-6.5-4.2L5.5 20V4.5a1 1 0 0 1 1-1Z"/></svg>"##,
            Self::BookmarkFilled => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M6.5 3.5h11a1 1 0 0 1 1 1V20l-6.5-4.2L5.5 20V4.5a1 1 0 0 1 1-1Z"/></svg>"##,
            Self::Calendar => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="5.5" width="16" height="15" rx="3"/><path d="M8 3.5v4M16 3.5v4M4 10.5h16"/></svg>"##,
            Self::Search => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"><circle cx="10.5" cy="10.5" r="6.5"/><path d="m20 20-4.6-4.6"/></svg>"##,
            Self::Sun => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="12" cy="12" r="4.2"/><path d="M12 2.8v2.2M12 19v2.2M4.8 4.8l1.6 1.6M17.6 17.6l1.6 1.6M2.8 12H5M19 12h2.2M4.8 19.2l1.6-1.6M17.6 6.4l1.6-1.6"/></svg>"##,
            Self::Moon => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20.2 14.4A8.4 8.4 0 0 1 9.6 3.8a8.5 8.5 0 1 0 10.6 10.6Z"/></svg>"##,
            Self::More => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><circle cx="5" cy="12" r="2"/><circle cx="12" cy="12" r="2"/><circle cx="19" cy="12" r="2"/></svg>"##,
            Self::Pin => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M14.8 2.6a1 1 0 0 1 1.4 0l5.2 5.2a1 1 0 0 1 0 1.4l-1.3 1.3a1 1 0 0 1-1.1.2l-.9-.4-3.6 3.6.3 2.6a1 1 0 0 1-.3.8l-1.2 1.2a1 1 0 0 1-1.4 0l-2.8-2.8-4.4 4.4a1 1 0 1 1-1.4-1.4l4.4-4.4-2.8-2.8a1 1 0 0 1 0-1.4l1.2-1.2a1 1 0 0 1 .8-.3l2.6.3 3.6-3.6-.4-.9a1 1 0 0 1 .2-1.1l1.3-1.3Z"/></svg>"##,
            Self::Bell => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M6 16.5V10.5a6 6 0 0 1 12 0v6l1.5 2h-15L6 16.5Z"/><path d="M10 21h4"/></svg>"##,
            Self::BellSlash => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M3.3 2.3a1 1 0 0 0-1.4 1.4l18.4 18.4a1 1 0 0 0 1.4-1.4l-2.4-2.4h.2a1 1 0 0 0 .8-1.6L19 15.2V10a7 7 0 0 0-10.9-5.8L3.3 2.3ZM5.1 8.3A7 7 0 0 0 5 10v5.2l-1.3 1.9a1 1 0 0 0 .8 1.6h10.3L5.1 8.3ZM9.5 20a2.5 2.5 0 0 0 5 0h-5Z"/></svg>"##,
            Self::Folder => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M3 6.5A2.5 2.5 0 0 1 5.5 4h3.6c.6 0 1.2.3 1.6.7L12 6h6.5A2.5 2.5 0 0 1 21 8.5v9a2.5 2.5 0 0 1-2.5 2.5h-13A2.5 2.5 0 0 1 3 17.5v-11Z"/></svg>"##,
            Self::FolderOpen => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linejoin="round"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v1H5.5a2 2 0 0 0-1.9 1.4L3 14V7Z"/><path d="M3 18.5 4.8 11.4A1.8 1.8 0 0 1 6.5 10H20a1.5 1.5 0 0 1 1.4 1.9l-1.7 5.7A2 2 0 0 1 17.8 19H4.2A1.2 1.2 0 0 1 3 18.5Z" fill="currentColor" stroke="none"/></svg>"##,
            Self::Sort => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M7 4v16M3.5 7.5 7 4l3.5 3.5M17 20V4M13.5 16.5 17 20l3.5-3.5"/></svg>"##,
            Self::Megaphone => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 10v4a1 1 0 0 0 1 1H7l9 4.5v-15L7 9H4.5a1 1 0 0 0-1 1Z"/><path d="M7 15l1.2 4.5a1 1 0 0 0 1 .7h1.3M19 9.5a3 3 0 0 1 0 5"/></svg>"##,
            Self::ChevronDown => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="m6 9 6 6 6-6"/></svg>"##,
            Self::ChevronUp => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="m6 15 6-6 6 6"/></svg>"##,
            Self::ChevronRight => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="m9 6 6 6-6 6"/></svg>"##,
            Self::ChevronLeft => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round"><path d="m15 6-6 6 6 6"/></svg>"##,
            Self::Close => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"><path d="M6 6l12 12M18 6 6 18"/></svg>"##,
            Self::Check => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"><path d="m5 12.5 4.5 4.5L19 7.5"/></svg>"##,
            Self::Info => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M12 11v5"/><circle cx="12" cy="7.8" r="0.8" fill="currentColor" stroke="none"/></svg>"##,
            Self::Paperclip => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="m20 11.5-8.1 8.1a5 5 0 0 1-7.1-7.1l8.5-8.5a3.3 3.3 0 0 1 4.7 4.7l-8.5 8.5a1.7 1.7 0 0 1-2.4-2.4l7.8-7.8"/></svg>"##,
            Self::Smile => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="12" cy="12" r="9"/><path d="M8.5 14.5a4.5 4.5 0 0 0 7 0"/><circle cx="9" cy="10" r="0.9" fill="currentColor" stroke="none"/><circle cx="15" cy="10" r="0.9" fill="currentColor" stroke="none"/></svg>"##,
            Self::Doc => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M6.5 2A2.5 2.5 0 0 0 4 4.5v15A2.5 2.5 0 0 0 6.5 22h11a2.5 2.5 0 0 0 2.5-2.5V9h-5.5A2.5 2.5 0 0 1 12 6.5V2H6.5ZM14 2.5v4c0 .3.2.5.5.5h4.9L14 2.5Z"/></svg>"##,
            Self::Photo => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M5 4a3 3 0 0 0-3 3v10a3 3 0 0 0 3 3h14a3 3 0 0 0 3-3V7a3 3 0 0 0-3-3H5Zm3.5 3.5a2 2 0 1 1 0 4 2 2 0 0 1 0-4ZM4 17l4.5-4.5 3 3 4-5L20 16v1a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1Z"/></svg>"##,
            Self::Play => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M8 5.1v13.8a1 1 0 0 0 1.5.8l11-6.9a1 1 0 0 0 0-1.6l-11-6.9a1 1 0 0 0-1.5.8Z"/></svg>"##,
            Self::Pause => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><rect x="6" y="4.5" width="4" height="15" rx="1"/><rect x="14" y="4.5" width="4" height="15" rx="1"/></svg>"##,
            Self::Phone => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M6.6 2.6a1.5 1.5 0 0 1 1.9.5l2 3.2a1.5 1.5 0 0 1-.3 1.9l-1.4 1.2a12 12 0 0 0 5.8 5.8l1.2-1.4a1.5 1.5 0 0 1 1.9-.3l3.2 2a1.5 1.5 0 0 1 .5 1.9l-1 2.1A2.5 2.5 0 0 1 18 21C10.3 21 3 13.7 3 6a2.5 2.5 0 0 1 1.5-2.4l2.1-1Z"/></svg>"##,
            Self::Video => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M4.5 5A2.5 2.5 0 0 0 2 7.5v9A2.5 2.5 0 0 0 4.5 19h9a2.5 2.5 0 0 0 2.5-2.5v-1.8l4.4 3a1 1 0 0 0 1.6-.8V6.1a1 1 0 0 0-1.6-.8l-4.4 3V7.5A2.5 2.5 0 0 0 13.5 5h-9Z"/></svg>"##,
            Self::Lock => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor"><path d="M7 10V7.5a5 5 0 0 1 10 0V10h.5A1.5 1.5 0 0 1 19 11.5v8a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 5 19.5v-8A1.5 1.5 0 0 1 6.5 10H7Zm2 0h6V7.5a3 3 0 0 0-6 0V10Z"/></svg>"##,
            Self::Place => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M12 21s-6.5-5.6-6.5-11a6.5 6.5 0 0 1 13 0c0 5.4-6.5 11-6.5 11Z"/><circle cx="12" cy="10" r="2.3"/></svg>"##,
            Self::Mail => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="5" width="18" height="14" rx="2.5"/><path d="m4 7 8 6 8-6"/></svg>"##,
            Self::ArrowUp => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 19V5M6 11l6-6 6 6"/></svg>"##,
            Self::ArrowDown => br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5v14M6 13l6 6 6-6"/></svg>"##,
        }
    }
}

/// Renders a monochrome embedded SVG icon sized in logical pixels and tinted with `color`.
pub fn icon(name: IconName, size: f32, color: Hsla) -> Svg {
    svg()
        .path(name.path())
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_embedded_icons_load_valid_svg() {
        let assets = EmbeddedAssets;
        let listed = assets.list("icons").expect("list icons");
        assert_eq!(listed.len(), IconName::ALL.len());

        for name in IconName::ALL {
            let bytes = assets
                .load(name.path())
                .expect("load result")
                .expect("icon bytes");
            let text = std::str::from_utf8(&bytes).expect("utf-8 svg");
            assert!(text.starts_with("<svg "), "missing <svg> for {:?}", name);
            assert!(text.ends_with("</svg>"), "missing </svg> for {:?}", name);
        }
    }

    #[test]
    fn unknown_asset_path_returns_none() {
        let assets = EmbeddedAssets;
        assert!(assets.load("icons/does-not-exist.svg").unwrap().is_none());
    }
}
