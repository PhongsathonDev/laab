//! Reusable native GPUI text input component with Windows Thai IME support,
//! UTF-16 <-> UTF-8 offset conversion, grapheme-cluster navigation/deletion,
//! single-line and soft-wrapped multi-line modes, mouse selection, clipboard
//! actions, blinking caret, placeholder text, and password masking.

use std::borrow::Cow;
use std::ops::Range;
use std::time::Duration;

use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    GlobalElementId, KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PaintQuad, Pixels, Point, ScrollDelta, ScrollEvent, SharedString, Style,
    Task, TextAlign, TextInputAction, TextInputConfiguration, TextRun, UTF16Selection,
    UnderlineStyle, Window, WrappedLine, actions, div, fill, point, prelude::*, px, relative,
    size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::theme::Theme;

/// GPUI key context attached to every [`TextInput`] root element.
pub const KEY_CONTEXT: &str = "LaabTextInput";

/// Caret blink half-period (matches Windows default ~530 ms).
const CURSOR_BLINK_INTERVAL: Duration = Duration::from_millis(530);
/// Default font size in logical pixels when not overridden.
const DEFAULT_FONT_SIZE: f32 = 14.0;
/// Default line height in logical pixels when not overridden.
const DEFAULT_LINE_HEIGHT: f32 = 20.0;
/// Caret stroke width in logical pixels.
const CARET_WIDTH_PX: f32 = 1.5;
/// Extra highlight width rendered for a selected line break.
const NEWLINE_SELECTION_WIDTH_PX: f32 = 4.0;
/// Small horizontal inset so a caret at the far edge is not clipped.
const CARET_SCROLL_MARGIN_PX: f32 = 2.0;

actions!(
    laab_text_input,
    [
        Backspace,
        Delete,
        DeleteWordBackward,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        MoveWordLeft,
        MoveWordRight,
        SelectWordLeft,
        SelectWordRight,
        Home,
        End,
        SelectHome,
        SelectEnd,
        MoveToStart,
        MoveToEnd,
        SelectAll,
        Copy,
        Cut,
        Paste,
        Enter,
        Newline,
    ]
);

/// Registers global key bindings for [`TextInput`] scoped to [`KEY_CONTEXT`].
pub fn init(cx: &mut App) {
    let ctx = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, ctx),
        KeyBinding::new("delete", Delete, ctx),
        KeyBinding::new("left", Left, ctx),
        KeyBinding::new("right", Right, ctx),
        KeyBinding::new("up", Up, ctx),
        KeyBinding::new("down", Down, ctx),
        KeyBinding::new("shift-left", SelectLeft, ctx),
        KeyBinding::new("shift-right", SelectRight, ctx),
        KeyBinding::new("shift-up", SelectUp, ctx),
        KeyBinding::new("shift-down", SelectDown, ctx),
        KeyBinding::new("home", Home, ctx),
        KeyBinding::new("end", End, ctx),
        KeyBinding::new("shift-home", SelectHome, ctx),
        KeyBinding::new("shift-end", SelectEnd, ctx),
        KeyBinding::new("enter", Enter, ctx),
        KeyBinding::new("shift-enter", Newline, ctx),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-a", SelectAll, ctx),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-a", SelectAll, ctx),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-c", Copy, ctx),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-c", Copy, ctx),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-x", Cut, ctx),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-x", Cut, ctx),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-v", Paste, ctx),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-v", Paste, ctx),
        #[cfg(target_os = "macos")]
        KeyBinding::new("alt-left", MoveWordLeft, ctx),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-left", MoveWordLeft, ctx),
        #[cfg(target_os = "macos")]
        KeyBinding::new("alt-right", MoveWordRight, ctx),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-right", MoveWordRight, ctx),
        #[cfg(target_os = "macos")]
        KeyBinding::new("alt-shift-left", SelectWordLeft, ctx),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, ctx),
        #[cfg(target_os = "macos")]
        KeyBinding::new("alt-shift-right", SelectWordRight, ctx),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-right", SelectWordRight, ctx),
        #[cfg(target_os = "macos")]
        KeyBinding::new("alt-backspace", DeleteWordBackward, ctx),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-backspace", DeleteWordBackward, ctx),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-up", MoveToStart, ctx),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-home", MoveToStart, ctx),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-down", MoveToEnd, ctx),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-end", MoveToEnd, ctx),
    ]);
}

/// Events emitted by [`TextInput`] via GPUI's `EventEmitter`.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextInputEvent {
    /// Emitted whenever the input text changes.
    Changed(SharedString),
    /// Emitted when Enter triggers submission.
    Submit(SharedString),
    /// Emitted on Up arrow when `intercept_arrows` is enabled.
    ArrowUp,
    /// Emitted on Down arrow when `intercept_arrows` is enabled.
    ArrowDown,
}

/// A logical line slice (excluding its trailing `'\n'`) inside a display string.
#[derive(Debug, Clone, PartialEq, Eq)]
struct LogicalLineSpan {
    /// Start byte offset in the display string.
    start: usize,
    /// End byte offset (exclusive of `'\n'`) in the display string.
    end: usize,
}

/// Pure-Rust text editing state decoupled from GPUI rendering so UTF-16,
/// Thai grapheme clustering, IME composition, and password masking can be
/// unit-tested directly without a window.
#[derive(Debug, Clone)]
struct TextBuffer {
    content: String,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    multiline: bool,
    password: bool,
}

impl TextBuffer {
    fn new() -> Self {
        Self {
            content: String::new(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            multiline: false,
            password: false,
        }
    }

    /// Clamps `byte_offset` to `0..=text.len()` on a valid UTF-8 char boundary
    /// (rounding down when in the middle of a multi-byte sequence).
    fn clamp_char_boundary(text: &str, byte_offset: usize) -> usize {
        let mut idx = byte_offset.min(text.len());
        while idx > 0 && !text.is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    /// Clamps and orders a UTF-8 range onto valid char boundaries of `text`.
    fn clamp_char_range(text: &str, range: &Range<usize>) -> Range<usize> {
        let start = Self::clamp_char_boundary(text, range.start);
        let end = Self::clamp_char_boundary(text, range.end);
        if start <= end {
            start..end
        } else {
            end..start
        }
    }

    /// Converts a UTF-16 code-unit offset inside `text` to a safe UTF-8 byte offset.
    /// If `utf16_offset` lands inside a surrogate pair, rounds down to the start
    /// of that scalar value instead of splitting it or overshooting.
    fn utf16_to_utf8_in(text: &str, utf16_offset: usize) -> usize {
        let mut utf8_count = 0usize;
        let mut utf16_count = 0usize;

        for ch in text.chars() {
            let ch_u16 = ch.len_utf16();
            if utf16_count + ch_u16 > utf16_offset {
                break;
            }
            utf16_count += ch_u16;
            utf8_count += ch.len_utf8();
        }

        utf8_count
    }

    /// Converts a UTF-8 byte offset inside `text` to a UTF-16 code-unit offset.
    fn utf8_to_utf16_in(text: &str, utf8_offset: usize) -> usize {
        let clamped = Self::clamp_char_boundary(text, utf8_offset);
        text[..clamped].encode_utf16().count()
    }

    fn offset_from_utf16(&self, utf16_offset: usize) -> usize {
        Self::utf16_to_utf8_in(&self.content, utf16_offset)
    }

    fn offset_to_utf16(&self, utf8_offset: usize) -> usize {
        Self::utf8_to_utf16_in(&self.content, utf8_offset)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        let start = self.offset_from_utf16(range_utf16.start);
        let end = self.offset_from_utf16(range_utf16.end);
        if start <= end {
            start..end
        } else {
            end..start
        }
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        let clamped = Self::clamp_char_range(&self.content, range);
        self.offset_to_utf16(clamped.start)..self.offset_to_utf16(clamped.end)
    }

    fn text_length_utf16(&self) -> usize {
        self.content.encode_utf16().count()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn previous_grapheme(&self, offset: usize) -> usize {
        let clamped = Self::clamp_char_boundary(&self.content, offset);
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < clamped).then_some(idx))
            .unwrap_or(0)
    }

    fn next_grapheme(&self, offset: usize) -> usize {
        let clamped = Self::clamp_char_boundary(&self.content, offset);
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > clamped).then_some(idx))
            .unwrap_or(self.content.len())
    }

    /// Snaps a UTF-8 byte offset within `text` to the nearest extended grapheme
    /// cluster boundary (never splitting Thai combining vowels/tone marks).
    fn snap_to_grapheme_boundary_in(text: &str, byte_offset: usize) -> usize {
        if text.is_empty() {
            return 0;
        }
        let clamped = Self::clamp_char_boundary(text, byte_offset);
        if clamped == text.len() {
            return text.len();
        }
        let mut prev = 0usize;
        for (idx, _) in text.grapheme_indices(true) {
            if idx == clamped {
                return idx;
            }
            if idx > clamped {
                return if clamped - prev <= idx - clamped {
                    prev
                } else {
                    idx
                };
            }
            prev = idx;
        }
        if clamped - prev <= text.len() - clamped {
            prev
        } else {
            text.len()
        }
    }

    fn previous_word_boundary(&self, offset: usize) -> usize {
        let clamped = Self::clamp_char_boundary(&self.content, offset);
        if clamped == 0 {
            return 0;
        }
        let mut prev = 0usize;
        for (idx, seg) in self.content.split_word_bound_indices() {
            if idx >= clamped {
                break;
            }
            if !seg.chars().all(char::is_whitespace) {
                prev = idx;
            }
        }
        prev
    }

    fn next_word_boundary(&self, offset: usize) -> usize {
        let clamped = Self::clamp_char_boundary(&self.content, offset);
        if clamped >= self.content.len() {
            return self.content.len();
        }
        for (idx, seg) in self.content.split_word_bound_indices() {
            let end = idx + seg.len();
            if end > clamped && !seg.chars().all(char::is_whitespace) {
                return end;
            }
        }
        self.content.len()
    }

    fn word_range_at(&self, offset: usize) -> Range<usize> {
        let clamped = Self::clamp_char_boundary(&self.content, offset);
        for (idx, seg) in self.content.split_word_bound_indices() {
            let end = idx + seg.len();
            if clamped >= idx && clamped < end {
                return idx..end;
            }
        }
        // Caret is at EOF: select the last segment if any.
        if let Some((idx, seg)) = self.content.split_word_bound_indices().next_back() {
            return idx..(idx + seg.len());
        }
        0..0
    }

    fn line_bounds_at(&self, offset: usize) -> Range<usize> {
        let clamped = Self::clamp_char_boundary(&self.content, offset);
        let start = self.content[..clamped]
            .rfind('\n')
            .map(|idx| idx + 1)
            .unwrap_or(0);
        let end = self.content[clamped..]
            .find('\n')
            .map(|rel| clamped + rel)
            .unwrap_or(self.content.len());
        start..end
    }

    /// Normalizes line endings (`\r\n` / `\r` -> `\n`), and converts newlines
    /// to spaces when in single-line mode.
    fn normalize_input(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            let ch = if ch == '\r' {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                '\n'
            } else {
                ch
            };
            if ch == '\n' && !self.multiline {
                out.push(' ');
            } else {
                out.push(ch);
            }
        }
        out
    }

    fn set_content(&mut self, text: impl Into<String>) {
        let raw = text.into();
        let normalized = self.normalize_input(&raw);
        let len = normalized.len();
        self.content = normalized;
        self.selected_range = len..len;
        self.selection_reversed = false;
        self.marked_range = None;
    }

    fn set_multiline(&mut self, multiline: bool) {
        self.multiline = multiline;
        if !multiline && self.content.contains('\n') {
            self.set_content(self.content.clone());
        }
    }

    fn move_to(&mut self, offset: usize) {
        let clamped = Self::clamp_char_boundary(&self.content, offset);
        self.selected_range = clamped..clamped;
        self.selection_reversed = false;
        self.marked_range = None;
    }

    fn select_to(&mut self, offset: usize) {
        let clamped = Self::clamp_char_boundary(&self.content, offset);
        if self.selection_reversed {
            self.selected_range.start = clamped;
        } else {
            self.selected_range.end = clamped;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.marked_range = None;
    }

    fn select_range(&mut self, range: Range<usize>) {
        let clamped = Self::clamp_char_range(&self.content, &range);
        self.selected_range = clamped;
        self.selection_reversed = false;
        self.marked_range = None;
    }

    fn set_selected_range_utf16(&mut self, range_utf16: Range<usize>) {
        let range = self.range_from_utf16(&range_utf16);
        self.selected_range = range;
        self.selection_reversed = false;
    }

    fn selected_text(&self) -> &str {
        let range = Self::clamp_char_range(&self.content, &self.selected_range);
        &self.content[range]
    }

    fn resolve_target_range(&self, range_utf16: Option<Range<usize>>) -> Range<usize> {
        if let Some(ref r) = range_utf16 {
            self.range_from_utf16(r)
        } else if let Some(ref marked) = self.marked_range {
            Self::clamp_char_range(&self.content, marked)
        } else {
            Self::clamp_char_range(&self.content, &self.selected_range)
        }
    }

    /// Commits `new_text` over `range_utf16` (or active marked/selected range)
    /// and clears any active IME composition mark.
    fn replace_text_in_range(&mut self, range_utf16: Option<Range<usize>>, new_text: &str) {
        let range = self.resolve_target_range(range_utf16);
        let normalized = self.normalize_input(new_text);

        let mut updated = String::with_capacity(
            self.content.len().saturating_sub(range.len()) + normalized.len(),
        );
        updated.push_str(&self.content[..range.start]);
        updated.push_str(&normalized);
        updated.push_str(&self.content[range.end..]);

        let caret = range.start + normalized.len();
        self.content = updated;
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        self.marked_range = None;
    }

    /// Updates IME composition text and keeps `marked_range` underlined.
    /// `new_selected_range_utf16` is relative to the newly inserted text.
    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
    ) {
        let range = self.resolve_target_range(range_utf16);
        let normalized = self.normalize_input(new_text);

        let mut updated = String::with_capacity(
            self.content.len().saturating_sub(range.len()) + normalized.len(),
        );
        updated.push_str(&self.content[..range.start]);
        updated.push_str(&normalized);
        updated.push_str(&self.content[range.end..]);

        let inserted_end = range.start + normalized.len();
        self.marked_range = if normalized.is_empty() {
            None
        } else {
            Some(range.start..inserted_end)
        };

        self.selected_range = if let Some(sel_u16) = new_selected_range_utf16 {
            let rel_start = Self::utf16_to_utf8_in(&normalized, sel_u16.start);
            let rel_end = Self::utf16_to_utf8_in(&normalized, sel_u16.end);
            let (lo, hi) = if rel_start <= rel_end {
                (rel_start, rel_end)
            } else {
                (rel_end, rel_start)
            };
            (range.start + lo)..(range.start + hi)
        } else {
            inserted_end..inserted_end
        };

        self.content = updated;
        self.selection_reversed = false;
    }

    fn replace_selected_range(&mut self, new_text: &str) {
        self.marked_range = None;
        self.replace_text_in_range(None, new_text);
    }

    fn backspace(&mut self) -> bool {
        if self.selected_range.is_empty() {
            let cursor = self.cursor_offset();
            let prev = self.previous_grapheme(cursor);
            if prev == cursor {
                return false;
            }
            self.select_to(prev);
        }
        self.replace_selected_range("");
        true
    }

    fn delete(&mut self) -> bool {
        if self.selected_range.is_empty() {
            let cursor = self.cursor_offset();
            let next = self.next_grapheme(cursor);
            if next == cursor {
                return false;
            }
            self.select_to(next);
        }
        self.replace_selected_range("");
        true
    }

    fn delete_word_backward(&mut self) -> bool {
        if self.selected_range.is_empty() {
            let cursor = self.cursor_offset();
            let prev = self.previous_word_boundary(cursor);
            if prev == cursor {
                return false;
            }
            self.select_to(prev);
        }
        self.replace_selected_range("");
        true
    }

    fn display_text(&self) -> Cow<'_, str> {
        if !self.password {
            return Cow::Borrowed(&self.content);
        }
        let mut out = String::with_capacity(self.content.chars().count());
        for ch in self.content.chars() {
            if ch == '\n' {
                out.push('\n');
            } else {
                out.push('*');
            }
        }
        Cow::Owned(out)
    }

    /// Maps a byte offset in `content` to the matching byte offset in `display_text()`.
    fn content_to_display_offset(&self, byte_offset: usize) -> usize {
        let clamped = Self::clamp_char_boundary(&self.content, byte_offset);
        if !self.password {
            return clamped;
        }
        self.content[..clamped].chars().count()
    }

    /// Maps a byte offset in `display_text()` back to the matching byte offset in `content`.
    fn display_to_content_offset(&self, display_offset: usize) -> usize {
        if !self.password {
            return Self::clamp_char_boundary(&self.content, display_offset);
        }
        self.content
            .char_indices()
            .nth(display_offset)
            .map(|(byte_idx, _)| byte_idx)
            .unwrap_or(self.content.len())
    }

    fn display_selected_range(&self) -> Range<usize> {
        let start = self.content_to_display_offset(self.selected_range.start);
        let end = self.content_to_display_offset(self.selected_range.end);
        if start <= end {
            start..end
        } else {
            end..start
        }
    }

    fn display_marked_range(&self) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|r| {
            let start = self.content_to_display_offset(r.start);
            let end = self.content_to_display_offset(r.end);
            if start <= end {
                start..end
            } else {
                end..start
            }
        })
    }

    fn text_for_range_utf16(
        &self,
        range_utf16: Range<usize>,
    ) -> (String, Range<usize>) {
        let range = self.range_from_utf16(&range_utf16);
        let actual_utf16 = self.range_to_utf16(&range);
        let text = if self.password {
            self.content[range]
                .chars()
                .map(|c| if c == '\n' { '\n' } else { '*' })
                .collect()
        } else {
            self.content[range].to_string()
        };
        (text, actual_utf16)
    }

    fn logical_lines_in(display_text: &str) -> Vec<LogicalLineSpan> {
        let mut lines = Vec::new();
        let mut start = 0usize;
        for (idx, ch) in display_text.char_indices() {
            if ch == '\n' {
                lines.push(LogicalLineSpan { start, end: idx });
                start = idx + 1;
            }
        }
        lines.push(LogicalLineSpan {
            start,
            end: display_text.len(),
        });
        lines
    }
}

/// Geometry of a single wrapped visual row inside a shaped logical line.
#[derive(Debug, Clone)]
struct VisualRowLayout {
    /// Display-text byte range covered by this row (within its logical line's span).
    display_start: usize,
    display_end: usize,
    /// Unwrapped x position corresponding to `local_start`.
    unwrapped_start_x: Pixels,
    /// Rendered pixel width of this row.
    width: Pixels,
    /// Top y offset relative to the un-scrolled content origin.
    y: Pixels,
    /// Index of the owning logical line inside `CachedLayout::lines`.
    logical_line_ix: usize,
}

/// Shaped layout for one logical line (excluding its trailing `'\n'`).
struct ShapedLogicalLine {
    span: LogicalLineSpan,
    wrapped: Option<WrappedLine>,
}

/// Cached text shaping metadata used for hit-testing, IME bounds, caret
/// positioning, vertical arrow navigation, and selection painting.
struct CachedLayout {
    content_snapshot: String,
    password: bool,
    display_text: SharedString,
    line_height: Pixels,
    lines: Vec<ShapedLogicalLine>,
    visual_rows: Vec<VisualRowLayout>,
    total_height: Pixels,
    max_width: Pixels,
}

impl CachedLayout {
    fn visual_row_count(&self) -> usize {
        self.visual_rows.len().max(1)
    }

    /// Returns the visual row index and local pixel position for `display_offset`.
    fn caret_position_for_display_offset(&self, display_offset: usize) -> (usize, Point<Pixels>) {
        if self.visual_rows.is_empty() {
            return (0, point(Pixels::ZERO, Pixels::ZERO));
        }

        let target = display_offset.min(self.display_text.len());
        let mut chosen_ix = self.visual_rows.len() - 1;
        for (ix, row) in self.visual_rows.iter().enumerate() {
            if target < row.display_start {
                chosen_ix = ix.saturating_sub(1);
                break;
            }
            if target <= row.display_end {
                chosen_ix = ix;
                break;
            }
        }

        let row = &self.visual_rows[chosen_ix];
        let x = self.x_for_display_offset_in_row(row, target);
        (chosen_ix, point(x, row.y))
    }

    fn x_for_display_offset_in_row(&self, row: &VisualRowLayout, display_offset: usize) -> Pixels {
        let Some(logical) = self.lines.get(row.logical_line_ix) else {
            return Pixels::ZERO;
        };
        let Some(wrapped) = logical.wrapped.as_ref() else {
            return Pixels::ZERO;
        };
        let local = display_offset
            .clamp(row.display_start, row.display_end)
            .saturating_sub(logical.span.start);
        (wrapped.unwrapped_layout.x_for_index(local) - row.unwrapped_start_x).max(Pixels::ZERO)
    }

    /// Returns per-visual-row local rectangles covering `display_range`.
    fn selection_rects_for_display_range(&self, display_range: Range<usize>) -> Vec<Bounds<Pixels>> {
        if self.visual_rows.is_empty() {
            return Vec::new();
        }
        let start = display_range.start.min(display_range.end);
        let end = display_range.start.max(display_range.end);
        if start == end {
            let (_, pos) = self.caret_position_for_display_offset(start);
            return vec![Bounds::new(pos, size(px(CARET_WIDTH_PX), self.line_height))];
        }

        let mut rects = Vec::new();
        for row in &self.visual_rows {
            let spans_newline = end > row.display_end;
            let intersects = (start < row.display_end && end > row.display_start)
                || (start <= row.display_end && spans_newline && row.display_start == row.display_end)
                || (start == row.display_end && spans_newline);
            if !intersects {
                continue;
            }
            let rs = start.max(row.display_start);
            let re = end.min(row.display_end);
            let x0 = self.x_for_display_offset_in_row(row, rs);
            let mut x1 = self.x_for_display_offset_in_row(row, re);
            if spans_newline {
                x1 += px(NEWLINE_SELECTION_WIDTH_PX);
            }
            let w = (x1 - x0).max(px(1.0));
            rects.push(Bounds::new(point(x0, row.y), size(w, self.line_height)));
        }
        rects
    }

    /// Hit-tests a local (un-scrolled) point to the closest grapheme boundary in `display_text`.
    fn display_index_for_local_point(&self, local: Point<Pixels>) -> usize {
        if self.visual_rows.is_empty() || self.display_text.is_empty() {
            return 0;
        }
        let row_ix = if local.y < Pixels::ZERO {
            0
        } else {
            let raw = (local.y / self.line_height) as usize;
            raw.min(self.visual_rows.len() - 1)
        };
        let row = &self.visual_rows[row_ix];
        let raw_idx = self.display_index_for_x_in_row(row, local.x);
        TextBuffer::snap_to_grapheme_boundary_in(&self.display_text, raw_idx)
    }

    fn display_index_for_x_in_row(&self, row: &VisualRowLayout, x: Pixels) -> usize {
        if x <= Pixels::ZERO {
            return row.display_start;
        }
        if x >= row.width {
            return row.display_end;
        }
        let Some(logical) = self.lines.get(row.logical_line_ix) else {
            return row.display_start;
        };
        let Some(wrapped) = logical.wrapped.as_ref() else {
            return row.display_start;
        };
        let local = wrapped
            .unwrapped_layout
            .closest_index_for_x(x + row.unwrapped_start_x);
        (logical.span.start + local).clamp(row.display_start, row.display_end)
    }
}

/// Computes an updated scroll offset so `caret_pos` (in un-scrolled local coords)
/// stays visible inside a viewport of size `viewport`.
fn adjust_scroll_offset(
    current: Point<Pixels>,
    caret_pos: Point<Pixels>,
    line_height: Pixels,
    viewport: gpui::Size<Pixels>,
    content_width: Pixels,
    content_height: Pixels,
    multiline: bool,
) -> Point<Pixels> {
    let mut scroll = current;
    let margin = px(CARET_SCROLL_MARGIN_PX);

    if multiline {
        scroll.x = Pixels::ZERO;
        if caret_pos.y < scroll.y {
            scroll.y = caret_pos.y;
        } else if caret_pos.y + line_height > scroll.y + viewport.height {
            scroll.y = caret_pos.y + line_height - viewport.height;
        }
        let max_scroll_y = (content_height - viewport.height).max(Pixels::ZERO);
        scroll.y = scroll.y.clamp(Pixels::ZERO, max_scroll_y);
    } else {
        scroll.y = Pixels::ZERO;
        if caret_pos.x < scroll.x + margin {
            scroll.x = (caret_pos.x - margin).max(Pixels::ZERO);
        } else if caret_pos.x + px(CARET_WIDTH_PX) + margin > scroll.x + viewport.width {
            scroll.x = caret_pos.x + px(CARET_WIDTH_PX) + margin - viewport.width;
        }
        let max_scroll_x = (content_width + px(CARET_WIDTH_PX) + margin - viewport.width)
            .max(Pixels::ZERO);
        scroll.x = scroll.x.clamp(Pixels::ZERO, max_scroll_x);
    }

    scroll
}

/// Clamps `current` scroll offset to valid bounds without snapping to the caret.
fn clamp_scroll_offset(
    current: Point<Pixels>,
    viewport: gpui::Size<Pixels>,
    content_width: Pixels,
    content_height: Pixels,
    multiline: bool,
) -> Point<Pixels> {
    let mut scroll = current;
    if multiline {
        scroll.x = Pixels::ZERO;
        let max_scroll_y = (content_height - viewport.height).max(Pixels::ZERO);
        scroll.y = scroll.y.clamp(Pixels::ZERO, max_scroll_y);
    } else {
        scroll.y = Pixels::ZERO;
        let margin = px(CARET_SCROLL_MARGIN_PX);
        let max_scroll_x =
            (content_width + px(CARET_WIDTH_PX) + margin - viewport.width).max(Pixels::ZERO);
        scroll.x = scroll.x.clamp(Pixels::ZERO, max_scroll_x);
    }
    scroll
}

fn scroll_offset_for_frame(
    current: Point<Pixels>,
    caret_pos: Point<Pixels>,
    line_height: Pixels,
    viewport: gpui::Size<Pixels>,
    content_width: Pixels,
    content_height: Pixels,
    multiline: bool,
    reveal_caret: bool,
) -> Point<Pixels> {
    if reveal_caret {
        adjust_scroll_offset(
            current,
            caret_pos,
            line_height,
            viewport,
            content_width,
            content_height,
            multiline,
        )
    } else {
        clamp_scroll_offset(current, viewport, content_width, content_height, multiline)
    }
}

/// Builds non-overlapping `TextRun` slices covering one logical line, applying
/// an underline decoration to any intersection with `marked_range`.
fn build_line_runs(
    line_span: &LogicalLineSpan,
    marked_range: Option<&Range<usize>>,
    base_run: TextRun,
) -> Vec<TextRun> {
    let line_len = line_span.end.saturating_sub(line_span.start);
    if line_len == 0 {
        return Vec::new();
    }
    let Some(marked) = marked_range else {
        return vec![TextRun {
            len: line_len,
            ..base_run
        }];
    };

    let m_start = marked.start.max(line_span.start);
    let m_end = marked.end.min(line_span.end);
    if m_start >= m_end {
        return vec![TextRun {
            len: line_len,
            ..base_run
        }];
    }

    let local_start = m_start - line_span.start;
    let local_end = m_end - line_span.start;

    let mut runs = Vec::with_capacity(3);
    if local_start > 0 {
        runs.push(TextRun {
            len: local_start,
            ..base_run.clone()
        });
    }
    runs.push(TextRun {
        len: local_end - local_start,
        underline: Some(UnderlineStyle {
            color: Some(base_run.color),
            thickness: px(1.0),
            wavy: false,
        }),
        ..base_run.clone()
    });
    if local_end < line_len {
        runs.push(TextRun {
            len: line_len - local_end,
            ..base_run
        });
    }
    runs
}

struct ShapeParams<'a> {
    content_snapshot: &'a str,
    password: bool,
    display_text: SharedString,
    font_size: Pixels,
    line_height: Pixels,
    base_run: TextRun,
    marked_range: Option<&'a Range<usize>>,
    wrap_width: Option<Pixels>,
}

/// Shapes every logical line independently to avoid `gpui 0.3.0`'s multi-line
/// `shape_text` offset bug on 3+ lines while giving exact wrap boundaries.
fn shape_display_text(window: &Window, params: ShapeParams<'_>) -> CachedLayout {
    let ShapeParams {
        content_snapshot,
        password,
        display_text,
        font_size,
        line_height,
        base_run,
        marked_range,
        wrap_width,
    } = params;
    let spans = TextBuffer::logical_lines_in(&display_text);
    let mut lines = Vec::with_capacity(spans.len());
    let mut visual_rows = Vec::with_capacity(spans.len());
    let mut y = Pixels::ZERO;
    let mut max_width = Pixels::ZERO;

    for (logical_line_ix, span) in spans.into_iter().enumerate() {
        let line_slice = &display_text[span.start..span.end];
        if line_slice.is_empty() {
            visual_rows.push(VisualRowLayout {
                display_start: span.start,
                display_end: span.end,
                unwrapped_start_x: Pixels::ZERO,
                width: Pixels::ZERO,
                y,
                logical_line_ix,
            });
            y += line_height;
            lines.push(ShapedLogicalLine {
                span,
                wrapped: None,
            });
            continue;
        }

        let runs = build_line_runs(&span, marked_range, base_run.clone());
        let wrapped = window
            .text_system()
            .shape_text(
                SharedString::new(line_slice),
                font_size,
                &runs,
                wrap_width,
                None,
            )
            .ok()
            .and_then(|mut v| v.pop());

        if let Some(ref w) = wrapped {
            let mut row_local_start = 0usize;
            let mut row_start_x = Pixels::ZERO;

            for boundary in w.wrap_boundaries() {
                let run = &w.unwrapped_layout.runs[boundary.run_ix];
                let glyph = &run.glyphs[boundary.glyph_ix];
                let row_local_end = glyph.index;
                let row_end_x = glyph.position.x;
                let row_width = (row_end_x - row_start_x).max(Pixels::ZERO);
                max_width = max_width.max(row_width);

                visual_rows.push(VisualRowLayout {
                    display_start: span.start + row_local_start,
                    display_end: span.start + row_local_end,
                    unwrapped_start_x: row_start_x,
                    width: row_width,
                    y,
                    logical_line_ix,
                });
                y += line_height;
                row_local_start = row_local_end;
                row_start_x = row_end_x;
            }

            let last_width = (w.unwrapped_layout.width - row_start_x).max(Pixels::ZERO);
            max_width = max_width.max(last_width);
            visual_rows.push(VisualRowLayout {
                display_start: span.start + row_local_start,
                display_end: span.end,
                unwrapped_start_x: row_start_x,
                width: last_width,
                y,
                logical_line_ix,
            });
            y += line_height;
        } else {
            visual_rows.push(VisualRowLayout {
                display_start: span.start,
                display_end: span.end,
                unwrapped_start_x: Pixels::ZERO,
                width: Pixels::ZERO,
                y,
                logical_line_ix,
            });
            y += line_height;
        }

        lines.push(ShapedLogicalLine { span, wrapped });
    }

    CachedLayout {
        content_snapshot: content_snapshot.to_string(),
        password,
        display_text,
        line_height,
        lines,
        visual_rows,
        total_height: y.max(line_height),
        max_width,
    }
}

/// Reusable native GPUI text input supporting Thai IME, multi-line wrapping,
/// clipboard editing, selection, placeholder text, and password masking.
#[allow(dead_code)]
pub struct TextInput {
    focus_handle: FocusHandle,
    buffer: TextBuffer,
    placeholder: SharedString,
    theme: Theme,
    font_size: f32,
    line_height: f32,
    padding_x: f32,
    padding_y: f32,
    min_lines: usize,
    max_lines: usize,
    submit_on_enter: bool,
    intercept_arrows: bool,
    mention_ranges: Vec<Range<usize>>,
    disabled: bool,
    chromeless: bool,
    is_selecting: bool,
    preferred_x: Option<Pixels>,
    scroll_offset: Point<Pixels>,
    reveal_caret: bool,
    last_layout: Option<CachedLayout>,
    last_bounds: Option<Bounds<Pixels>>,
    last_visual_lines: usize,
    last_focused: bool,
    cursor_visible: bool,
    blink_generation: usize,
    blink_task: Option<Task<()>>,
}

impl EventEmitter<TextInputEvent> for TextInput {}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[allow(dead_code)]
impl TextInput {
    /// Creates a single-line empty text input with dark theme defaults.
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            buffer: TextBuffer::new(),
            placeholder: SharedString::default(),
            theme: Theme::dark(),
            font_size: DEFAULT_FONT_SIZE,
            line_height: DEFAULT_LINE_HEIGHT,
            padding_x: 10.0,
            padding_y: 8.0,
            min_lines: 1,
            max_lines: 1,
            submit_on_enter: true,
            intercept_arrows: false,
            mention_ranges: Vec::new(),
            disabled: false,
            chromeless: false,
            is_selecting: false,
            preferred_x: None,
            scroll_offset: Point::default(),
            reveal_caret: true,
            last_layout: None,
            last_bounds: None,
            last_visual_lines: 1,
            last_focused: false,
            cursor_visible: true,
            blink_generation: 0,
            blink_task: None,
        }
    }

    pub fn with_placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    pub fn with_text(mut self, text: impl Into<SharedString>) -> Self {
        let s = text.into();
        self.buffer.set_content(s.as_ref());
        self.last_visual_lines = self.estimated_visual_lines();
        self
    }

    /// Enables or disables multi-line mode. Enabling multi-line sets `max_lines`
    /// to at least 5 unless already raised.
    pub fn with_multiline(mut self, multiline: bool) -> Self {
        self.buffer.set_multiline(multiline);
        if multiline && self.max_lines < 2 {
            self.max_lines = 5;
        } else if !multiline {
            self.min_lines = 1;
            self.max_lines = 1;
        }
        self.last_visual_lines = self.estimated_visual_lines();
        self
    }

    pub fn set_intercept_arrows(&mut self, intercept: bool) {
        self.intercept_arrows = intercept;
    }

    pub fn set_mention_ranges(&mut self, ranges: Vec<Range<usize>>) {
        self.mention_ranges = ranges;
    }

    pub fn set_text_and_cursor(
        &mut self,
        text: impl Into<SharedString>,
        cursor_byte: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s: SharedString = text.into();
        self.buffer.set_content(s.as_ref());
        let clamped = TextBuffer::clamp_char_boundary(&self.buffer.content, cursor_byte);
        self.buffer.selected_range = clamped..clamped;
        self.buffer.selection_reversed = false;
        self.preferred_x = None;
        self.scroll_offset = Point::default();
        self.reveal_caret = true;
        self.last_layout = None;
        window.notify_text_input_changed(&self.focus_handle);
        self.emit_changed(cx);
        self.reset_blink(cx);
        cx.notify();
    }

    pub fn with_submit_on_enter(mut self, submit_on_enter: bool) -> Self {
        self.submit_on_enter = submit_on_enter;
        self
    }

    pub fn with_min_lines(mut self, min_lines: usize) -> Self {
        self.min_lines = min_lines.max(1);
        self.max_lines = self.max_lines.max(self.min_lines);
        self
    }

    pub fn with_max_lines(mut self, max_lines: usize) -> Self {
        self.max_lines = max_lines.max(self.min_lines);
        self
    }

    pub fn with_password(mut self, password: bool) -> Self {
        self.buffer.password = password;
        self
    }

    pub fn with_disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn with_chromeless(mut self, chromeless: bool) -> Self {
        self.chromeless = chromeless;
        self
    }

    pub fn with_font_size(mut self, font_size: f32) -> Self {
        self.font_size = font_size.max(8.0);
        self
    }

    pub fn with_line_height(mut self, line_height: f32) -> Self {
        self.line_height = line_height.max(10.0);
        self
    }

    pub fn with_padding(mut self, horizontal: f32, vertical: f32) -> Self {
        self.padding_x = horizontal.max(0.0);
        self.padding_y = vertical.max(0.0);
        self
    }

    pub fn with_theme(mut self, theme: Theme) -> Self {
        self.theme = theme;
        self
    }

    pub fn text(&self) -> &str {
        &self.buffer.content
    }

    pub fn shared_text(&self) -> SharedString {
        SharedString::from(self.buffer.content.clone())
    }

    pub fn is_empty(&self) -> bool {
        self.buffer.content.is_empty()
    }

    pub fn selected_range(&self) -> Range<usize> {
        self.buffer.selected_range.clone()
    }

    pub fn marked_range(&self) -> Option<Range<usize>> {
        self.buffer.marked_range.clone()
    }

    pub fn cursor_offset(&self) -> usize {
        self.buffer.cursor_offset()
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    pub fn set_placeholder(&mut self, placeholder: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.placeholder = placeholder.into();
        cx.notify();
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        if self.theme.mode != theme.mode {
            self.theme = theme;
            cx.notify();
        }
    }

    pub fn set_password(&mut self, password: bool, window: &Window, cx: &mut Context<Self>) {
        if self.buffer.password != password {
            self.buffer.password = password;
            self.last_layout = None;
            window.notify_text_input_changed(&self.focus_handle);
            cx.notify();
        }
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled != disabled {
            self.disabled = disabled;
            if disabled {
                self.stop_blink();
                self.is_selecting = false;
            }
            cx.notify();
        }
    }

    pub fn set_multiline(&mut self, multiline: bool, cx: &mut Context<Self>) {
        self.buffer.set_multiline(multiline);
        if multiline && self.max_lines < 2 {
            self.max_lines = 5;
        } else if !multiline {
            self.min_lines = 1;
            self.max_lines = 1;
            self.scroll_offset.y = Pixels::ZERO;
        }
        self.last_layout = None;
        self.last_visual_lines = self.estimated_visual_lines();
        cx.notify();
    }

    pub fn set_text(
        &mut self,
        text: impl Into<SharedString>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let s = text.into();
        self.buffer.set_content(s.as_ref());
        self.preferred_x = None;
        self.last_layout = None;
        self.scroll_offset = Point::default();
        self.reveal_caret = true;
        self.last_visual_lines = self.estimated_visual_lines();
        window.notify_text_input_changed(&self.focus_handle);
        self.reset_blink(cx);
        cx.notify();
    }

    pub fn clear(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.mention_ranges.clear();
        self.intercept_arrows = false;
        self.set_text("", window, cx);
    }

    /// Clears the text buffer and cached layout without requiring a `&Window`.
    /// Useful when wiping credentials or overlays on background session transitions.
    pub fn clear_silent(&mut self, cx: &mut Context<Self>) {
        self.mention_ranges.clear();
        self.intercept_arrows = false;
        self.buffer.set_content("");
        self.preferred_x = None;
        self.last_layout = None;
        self.scroll_offset = Point::default();
        self.reveal_caret = true;
        self.last_visual_lines = self.estimated_visual_lines();
        cx.notify();
    }

    /// Inserts `text` at the current selection/caret (useful for `@mention` insertion).
    pub fn insert_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(None, text, window, cx);
    }

    fn estimated_visual_lines(&self) -> usize {
        if !self.buffer.multiline {
            return 1;
        }
        let logical = self.buffer.content.split('\n').count().max(1);
        logical.clamp(self.min_lines, self.max_lines)
    }

    fn start_blink(&mut self, cx: &mut Context<Self>) {
        self.blink_generation = self.blink_generation.wrapping_add(1);
        let generation = self.blink_generation;
        self.cursor_visible = true;

        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(CURSOR_BLINK_INTERVAL).await;
                let keep_going = this
                    .update(cx, |input, cx| {
                        if input.blink_generation != generation
                            || !input.last_focused
                            || input.disabled
                        {
                            return false;
                        }
                        input.cursor_visible = !input.cursor_visible;
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        });
        self.blink_task = Some(task);
    }

    fn stop_blink(&mut self) {
        self.blink_generation = self.blink_generation.wrapping_add(1);
        self.blink_task = None;
        self.cursor_visible = false;
    }

    fn reset_blink(&mut self, cx: &mut Context<Self>) {
        if self.last_focused && !self.disabled {
            self.start_blink(cx);
        }
    }

    fn sync_focus_state(&mut self, focused: bool, cx: &mut Context<Self>) {
        if focused == self.last_focused {
            return;
        }
        self.last_focused = focused;
        if focused && !self.disabled {
            self.start_blink(cx);
        } else {
            self.stop_blink();
            self.is_selecting = false;
        }
    }

    fn emit_changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(TextInputEvent::Changed(SharedString::from(
            self.buffer.content.clone(),
        )));
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let had_mark = self.buffer.marked_range.is_some();
        self.buffer.move_to(offset);
        self.preferred_x = None;
        self.reveal_caret = true;
        self.reset_blink(cx);
        if had_mark {
            window.notify_text_input_changed(&self.focus_handle);
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let had_mark = self.buffer.marked_range.is_some();
        self.buffer.select_to(offset);
        self.preferred_x = None;
        self.reveal_caret = true;
        self.reset_blink(cx);
        if had_mark {
            window.notify_text_input_changed(&self.focus_handle);
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn vertical_target(&mut self, delta: isize) -> Option<usize> {
        if !self.buffer.multiline {
            return None;
        }
        let layout = self.last_layout.as_ref()?;
        if layout.content_snapshot != self.buffer.content || layout.password != self.buffer.password
        {
            return None;
        }

        let display_cursor = self
            .buffer
            .content_to_display_offset(self.buffer.cursor_offset());
        let (row_ix, caret_pos) = layout.caret_position_for_display_offset(display_cursor);
        let preferred_x = *self.preferred_x.get_or_insert(caret_pos.x);

        let target_row_ix = if delta < 0 {
            if row_ix == 0 {
                return Some(0);
            }
            row_ix - 1
        } else {
            if row_ix + 1 >= layout.visual_rows.len() {
                return Some(self.buffer.content.len());
            }
            row_ix + 1
        };

        let target_row = &layout.visual_rows[target_row_ix];
        let raw_display_idx = layout.display_index_for_x_in_row(target_row, preferred_x);
        let snapped_display =
            TextBuffer::snap_to_grapheme_boundary_in(&layout.display_text, raw_display_idx);
        Some(self.buffer.display_to_content_offset(snapped_display))
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.buffer.content.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(layout)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return 0;
        };
        if layout.content_snapshot != self.buffer.content || layout.password != self.buffer.password
        {
            return self.buffer.content.len();
        }
        let local = point(
            position.x - bounds.left() + self.scroll_offset.x,
            position.y - bounds.top() + self.scroll_offset.y,
        );
        let display_idx = layout.display_index_for_local_point(local);
        self.buffer.display_to_content_offset(display_idx)
    }

    // ---- Action handlers ----

    fn on_left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.selected_range.is_empty() {
            let prev = self.buffer.previous_grapheme(self.buffer.cursor_offset());
            self.move_to(prev, window, cx);
        } else {
            self.move_to(self.buffer.selected_range.start, window, cx);
        }
    }

    fn on_right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.selected_range.is_empty() {
            let next = self.buffer.next_grapheme(self.buffer.cursor_offset());
            self.move_to(next, window, cx);
        } else {
            self.move_to(self.buffer.selected_range.end, window, cx);
        }
    }

    fn on_up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        if self.intercept_arrows {
            cx.emit(TextInputEvent::ArrowUp);
            return;
        }
        if !self.buffer.multiline {
            self.move_to(0, window, cx);
            return;
        }
        if let Some(target) = self.vertical_target(-1) {
            let saved_x = self.preferred_x;
            self.move_to(target, window, cx);
            self.preferred_x = saved_x;
        }
    }

    fn on_down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        if self.intercept_arrows {
            cx.emit(TextInputEvent::ArrowDown);
            return;
        }
        if !self.buffer.multiline {
            self.move_to(self.buffer.content.len(), window, cx);
            return;
        }
        if let Some(target) = self.vertical_target(1) {
            let saved_x = self.preferred_x;
            self.move_to(target, window, cx);
            self.preferred_x = saved_x;
        }
    }

    fn on_select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        let prev = self.buffer.previous_grapheme(self.buffer.cursor_offset());
        self.select_to(prev, window, cx);
    }

    fn on_select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.buffer.next_grapheme(self.buffer.cursor_offset());
        self.select_to(next, window, cx);
    }

    fn on_select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        if !self.buffer.multiline {
            self.select_to(0, window, cx);
            return;
        }
        if let Some(target) = self.vertical_target(-1) {
            let saved_x = self.preferred_x;
            self.select_to(target, window, cx);
            self.preferred_x = saved_x;
        }
    }

    fn on_select_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        if !self.buffer.multiline {
            self.select_to(self.buffer.content.len(), window, cx);
            return;
        }
        if let Some(target) = self.vertical_target(1) {
            let saved_x = self.preferred_x;
            self.select_to(target, window, cx);
            self.preferred_x = saved_x;
        }
    }

    fn on_move_word_left(
        &mut self,
        _: &MoveWordLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self
            .buffer
            .previous_word_boundary(self.buffer.cursor_offset());
        self.move_to(target, window, cx);
    }

    fn on_move_word_right(
        &mut self,
        _: &MoveWordRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.buffer.next_word_boundary(self.buffer.cursor_offset());
        self.move_to(target, window, cx);
    }

    fn on_select_word_left(
        &mut self,
        _: &SelectWordLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self
            .buffer
            .previous_word_boundary(self.buffer.cursor_offset());
        self.select_to(target, window, cx);
    }

    fn on_select_word_right(
        &mut self,
        _: &SelectWordRight,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.buffer.next_word_boundary(self.buffer.cursor_offset());
        self.select_to(target, window, cx);
    }

    fn on_home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        let target = if self.buffer.multiline {
            self.buffer.line_bounds_at(self.buffer.cursor_offset()).start
        } else {
            0
        };
        self.move_to(target, window, cx);
    }

    fn on_end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        let target = if self.buffer.multiline {
            self.buffer.line_bounds_at(self.buffer.cursor_offset()).end
        } else {
            self.buffer.content.len()
        };
        self.move_to(target, window, cx);
    }

    fn on_select_home(&mut self, _: &SelectHome, window: &mut Window, cx: &mut Context<Self>) {
        let target = if self.buffer.multiline {
            self.buffer.line_bounds_at(self.buffer.cursor_offset()).start
        } else {
            0
        };
        self.select_to(target, window, cx);
    }

    fn on_select_end(&mut self, _: &SelectEnd, window: &mut Window, cx: &mut Context<Self>) {
        let target = if self.buffer.multiline {
            self.buffer.line_bounds_at(self.buffer.cursor_offset()).end
        } else {
            self.buffer.content.len()
        };
        self.select_to(target, window, cx);
    }

    fn on_move_to_start(&mut self, _: &MoveToStart, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn on_move_to_end(&mut self, _: &MoveToEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.buffer.content.len(), window, cx);
    }

    fn on_select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        let had_mark = self.buffer.marked_range.is_some();
        self.buffer.select_range(0..self.buffer.content.len());
        self.preferred_x = None;
        self.reveal_caret = true;
        self.reset_blink(cx);
        if had_mark {
            window.notify_text_input_changed(&self.focus_handle);
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn on_backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        if self.buffer.selected_range.is_empty() {
            let caret = self.buffer.cursor_offset();
            if let Some(hit) = self
                .mention_ranges
                .iter()
                .find(|r| r.end == caret && r.start < r.end && r.end <= self.buffer.content.len())
                .cloned()
            {
                self.buffer.select_range(hit);
            }
        }
        if self.buffer.backspace() {
            self.preferred_x = None;
            self.reveal_caret = true;
            window.notify_text_input_changed(&self.focus_handle);
            self.emit_changed(cx);
            self.reset_blink(cx);
            cx.notify();
        } else {
            window.play_system_bell();
        }
    }

    fn on_delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        if self.buffer.delete() {
            self.preferred_x = None;
            self.reveal_caret = true;
            window.notify_text_input_changed(&self.focus_handle);
            self.emit_changed(cx);
            self.reset_blink(cx);
            cx.notify();
        } else {
            window.play_system_bell();
        }
    }

    fn on_delete_word_backward(
        &mut self,
        _: &DeleteWordBackward,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        if self.buffer.delete_word_backward() {
            self.preferred_x = None;
            self.reveal_caret = true;
            window.notify_text_input_changed(&self.focus_handle);
            self.emit_changed(cx);
            self.reset_blink(cx);
            cx.notify();
        }
    }

    fn on_copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.password || self.buffer.selected_range.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(
            self.buffer.selected_text().to_string(),
        ));
    }

    fn on_cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled || self.buffer.password || self.buffer.selected_range.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(
            self.buffer.selected_text().to_string(),
        ));
        self.buffer.marked_range = None;
        self.replace_text_in_range(None, "", window, cx);
    }

    fn on_paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn on_enter(&mut self, _: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        // While an IME composition is active, let the IME finish committing first.
        if self.buffer.marked_range.is_some() {
            self.unmark_text(window, cx);
            return;
        }
        if self.buffer.multiline && !self.submit_on_enter {
            self.replace_text_in_range(None, "\n", window, cx);
        } else {
            cx.emit(TextInputEvent::Submit(SharedString::from(
                self.buffer.content.clone(),
            )));
        }
    }

    fn on_newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        if self.buffer.multiline {
            self.replace_text_in_range(None, "\n", window, cx);
        } else {
            cx.emit(TextInputEvent::Submit(SharedString::from(
                self.buffer.content.clone(),
            )));
        }
    }

    // ---- Mouse handlers ----

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        window.focus(&self.focus_handle, cx);
        window.request_virtual_keyboard();

        let idx = self.index_for_mouse_position(event.position);
        if event.click_count >= 3 {
            self.is_selecting = false;
            let range = if self.buffer.multiline {
                self.buffer.line_bounds_at(idx)
            } else {
                0..self.buffer.content.len()
            };
            let had_mark = self.buffer.marked_range.is_some();
            self.buffer.select_range(range);
            self.preferred_x = None;
            self.reveal_caret = true;
            self.reset_blink(cx);
            if had_mark {
                window.notify_text_input_changed(&self.focus_handle);
            }
            window.notify_text_selection_changed(&self.focus_handle);
            cx.notify();
        } else if event.click_count == 2 {
            self.is_selecting = false;
            let range = self.buffer.word_range_at(idx);
            let had_mark = self.buffer.marked_range.is_some();
            self.buffer.select_range(range);
            self.preferred_x = None;
            self.reveal_caret = true;
            self.reset_blink(cx);
            if had_mark {
                window.notify_text_input_changed(&self.focus_handle);
            }
            window.notify_text_selection_changed(&self.focus_handle);
            cx.notify();
        } else {
            self.is_selecting = true;
            if event.modifiers.shift {
                self.select_to(idx, window, cx);
            } else {
                self.move_to(idx, window, cx);
            }
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting && !self.disabled {
            let idx = self.index_for_mouse_position(event.position);
            self.select_to(idx, window, cx);
        }
    }

    fn on_scroll(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.buffer.multiline {
            return;
        }
        let (Some(bounds), Some(layout)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return;
        };
        let dy = match event.delta {
            ScrollDelta::Pixels(p) => p.y,
            ScrollDelta::Lines(l) => px(l.y * self.line_height),
        };
        let max_scroll_y = (layout.total_height - bounds.size.height).max(Pixels::ZERO);
        let next_y = (self.scroll_offset.y - dy).clamp(Pixels::ZERO, max_scroll_y);
        if next_y != self.scroll_offset.y {
            self.scroll_offset.y = next_y;
            self.reveal_caret = false;
            cx.notify();
        }
    }

    /// Renders this input styled with `theme`.
    pub fn render_themed(
        &mut self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.theme = theme;
        let focused = self.focus_handle.is_focused(window);
        self.sync_focus_state(focused, cx);

        let border_color = if focused && !self.disabled {
            theme.line_green
        } else {
            theme.separator
        };

        div()
            .id(format!("laab-text-input-{}", cx.entity_id().as_u64()))
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .when(!self.disabled, |d| d.cursor(CursorStyle::IBeam))
            .when(self.disabled, |d| d.opacity(0.6))
            .w_full()
            .px(px(self.padding_x))
            .py(px(self.padding_y))
            .when(!self.chromeless, |d| {
                d.rounded(px(8.0))
                    .bg(theme.field)
                    .border_1()
                    .border_color(border_color)
            })
            .text_size(px(self.font_size))
            .line_height(px(self.line_height))
            .text_color(theme.primary)
            .on_action(cx.listener(Self::on_backspace))
            .on_action(cx.listener(Self::on_delete))
            .on_action(cx.listener(Self::on_delete_word_backward))
            .on_action(cx.listener(Self::on_left))
            .on_action(cx.listener(Self::on_right))
            .on_action(cx.listener(Self::on_up))
            .on_action(cx.listener(Self::on_down))
            .on_action(cx.listener(Self::on_select_left))
            .on_action(cx.listener(Self::on_select_right))
            .on_action(cx.listener(Self::on_select_up))
            .on_action(cx.listener(Self::on_select_down))
            .on_action(cx.listener(Self::on_move_word_left))
            .on_action(cx.listener(Self::on_move_word_right))
            .on_action(cx.listener(Self::on_select_word_left))
            .on_action(cx.listener(Self::on_select_word_right))
            .on_action(cx.listener(Self::on_home))
            .on_action(cx.listener(Self::on_end))
            .on_action(cx.listener(Self::on_select_home))
            .on_action(cx.listener(Self::on_select_end))
            .on_action(cx.listener(Self::on_move_to_start))
            .on_action(cx.listener(Self::on_move_to_end))
            .on_action(cx.listener(Self::on_select_all))
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_cut))
            .on_action(cx.listener(Self::on_paste))
            .on_action(cx.listener(Self::on_enter))
            .on_action(cx.listener(Self::on_newline))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_scroll(cx.listener(Self::on_scroll))
            .child(TextElement {
                input: cx.entity(),
                theme,
            })
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        self.render_themed(theme, window, cx)
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let (text, actual) = self.buffer.text_for_range_utf16(range_utf16);
        actual_range.replace(actual);
        Some(text)
    }

    fn selected_text_range(
        &mut self,
        ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        if self.disabled && !ignore_disabled_input {
            return None;
        }
        Some(UTF16Selection {
            range: self.buffer.range_to_utf16(&self.buffer.selected_range),
            reversed: self.buffer.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.set_selected_range_utf16(range_utf16);
        self.preferred_x = None;
        self.reveal_caret = true;
        self.reset_blink(cx);
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.buffer.text_length_utf16())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.buffer
            .marked_range
            .as_ref()
            .map(|r| self.buffer.range_to_utf16(r))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.buffer.marked_range.take().is_some() {
            window.notify_text_input_changed(&self.focus_handle);
            self.emit_changed(cx);
            self.reset_blink(cx);
            cx.notify();
        }
    }

    fn paste(&mut self, item: ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        if self.disabled {
            return;
        }
        if let Some(text) = item.text() {
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        self.buffer.replace_text_in_range(range_utf16, new_text);
        self.preferred_x = None;
        self.reveal_caret = true;
        window.notify_text_input_changed(&self.focus_handle);
        self.emit_changed(cx);
        self.reset_blink(cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.disabled {
            return;
        }
        self.buffer
            .replace_and_mark_text_in_range(range_utf16, new_text, new_selected_range_utf16);
        self.preferred_x = None;
        self.reveal_caret = true;
        window.notify_text_input_changed(&self.focus_handle);
        self.emit_changed(cx);
        self.reset_blink(cx);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.last_layout.as_ref()?;
        if layout.content_snapshot != self.buffer.content || layout.password != self.buffer.password
        {
            return None;
        }
        let range = self.buffer.range_from_utf16(&range_utf16);
        let display_range = self.buffer.content_to_display_offset(range.start)
            ..self.buffer.content_to_display_offset(range.end);
        let rects = layout.selection_rects_for_display_range(display_range);
        let first = rects.into_iter().next()?;
        Some(Bounds::new(
            point(
                bounds.left() + first.left() - self.scroll_offset.x,
                bounds.top() + first.top() - self.scroll_offset.y,
            ),
            first.size,
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        let Some(layout) = self.last_layout.as_ref() else {
            return Vec::new();
        };
        if layout.content_snapshot != self.buffer.content || layout.password != self.buffer.password
        {
            return Vec::new();
        }
        let range = self.buffer.range_from_utf16(&range_utf16);
        let display_range = self.buffer.content_to_display_offset(range.start)
            ..self.buffer.content_to_display_offset(range.end);
        layout
            .selection_rects_for_display_range(display_range)
            .into_iter()
            .map(|r| {
                Bounds::new(
                    point(
                        bounds.left() + r.left() - self.scroll_offset.x,
                        bounds.top() + r.top() - self.scroll_offset.y,
                    ),
                    r.size,
                )
            })
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        point_in_window: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.last_bounds?;
        let layout = self.last_layout.as_ref()?;
        if layout.content_snapshot != self.buffer.content || layout.password != self.buffer.password
        {
            return None;
        }
        let line_point = bounds.localize(&point_in_window)?;
        let local = point(
            line_point.x + self.scroll_offset.x,
            line_point.y + self.scroll_offset.y,
        );
        let display_idx = layout.display_index_for_local_point(local);
        let content_idx = self.buffer.display_to_content_offset(display_idx);
        Some(self.buffer.offset_to_utf16(content_idx))
    }

    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        !self.disabled
    }

    fn text_input_configuration(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> TextInputConfiguration {
        if self.buffer.password {
            TextInputConfiguration {
                autocorrect: false,
                suggestions: false,
                input_action: TextInputAction::Done,
                ..Default::default()
            }
        } else {
            TextInputConfiguration {
                input_action: if self.submit_on_enter {
                    TextInputAction::Send
                } else {
                    TextInputAction::Done
                },
                ..Default::default()
            }
        }
    }
}

struct TextElement {
    input: Entity<TextInput>,
    theme: Theme,
}

struct PrepaintState {
    layout: CachedLayout,
    is_placeholder: bool,
    scroll_offset: Point<Pixels>,
    selection_quads: Vec<PaintQuad>,
    cursor_quad: Option<PaintQuad>,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let input = self.input.read(cx);
        let line_height = px(input.line_height);
        let lines = if input.buffer.multiline {
            input
                .last_visual_lines
                .clamp(input.min_lines, input.max_lines)
        } else {
            1
        };

        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = (lines as f32 * line_height).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let text_style = window.text_style();
        let font_size = px(input.font_size);
        let line_height = px(input.line_height);
        let multiline = input.buffer.multiline;
        let wrap_width = multiline.then_some(bounds.size.width.max(px(1.0)));

        let is_placeholder = input.buffer.content.is_empty();
        let (display_text, text_color) = if is_placeholder {
            (input.placeholder.clone(), self.theme.secondary)
        } else {
            (
                SharedString::from(input.buffer.display_text().into_owned()),
                self.theme.primary,
            )
        };

        let base_run = TextRun {
            len: display_text.len(),
            font: text_style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };

        let display_marked = if is_placeholder {
            None
        } else {
            input.buffer.display_marked_range()
        };

        let layout = shape_display_text(
            window,
            ShapeParams {
                content_snapshot: &input.buffer.content,
                password: input.buffer.password,
                display_text,
                font_size,
                line_height,
                base_run,
                marked_range: display_marked.as_ref(),
                wrap_width,
            },
        );

        let display_cursor = input
            .buffer
            .content_to_display_offset(input.buffer.cursor_offset());
        let (_, caret_local) = layout.caret_position_for_display_offset(display_cursor);
        let viewport_shrunk = input.last_bounds.is_some_and(|prev| {
            bounds.size.height < prev.size.height || bounds.size.width < prev.size.width
        });
        let scroll_offset = scroll_offset_for_frame(
            input.scroll_offset,
            caret_local,
            line_height,
            bounds.size,
            layout.max_width,
            layout.total_height,
            multiline,
            input.reveal_caret || viewport_shrunk,
        );

        let mut selection_color = self.theme.mention;
        selection_color.a = 0.28;

        let display_sel = input.buffer.display_selected_range();
        let (selection_quads, cursor_quad) = if display_sel.is_empty() {
            let caret_bounds = Bounds::new(
                point(
                    bounds.left() + caret_local.x - scroll_offset.x,
                    bounds.top() + caret_local.y - scroll_offset.y,
                ),
                size(px(CARET_WIDTH_PX), line_height),
            );
            (Vec::new(), Some(fill(caret_bounds, self.theme.primary)))
        } else {
            let quads = layout
                .selection_rects_for_display_range(display_sel)
                .into_iter()
                .map(|r| {
                    fill(
                        Bounds::new(
                            point(
                                bounds.left() + r.left() - scroll_offset.x,
                                bounds.top() + r.top() - scroll_offset.y,
                            ),
                            r.size,
                        ),
                        selection_color,
                    )
                })
                .collect();
            (quads, None)
        };

        PrepaintState {
            layout,
            is_placeholder,
            scroll_offset,
            selection_quads,
            cursor_quad,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (focus_handle, cursor_visible, disabled) = {
            let input = self.input.read(cx);
            (
                input.focus_handle.clone(),
                input.cursor_visible,
                input.disabled,
            )
        };

        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );

        let scroll_offset = prepaint.scroll_offset;
        let line_height = prepaint.layout.line_height;

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for quad in prepaint.selection_quads.drain(..) {
                window.paint_quad(quad);
            }

            let mut y = bounds.top() - scroll_offset.y;
            for logical in &prepaint.layout.lines {
                if let Some(ref wrapped) = logical.wrapped {
                    let line_origin = point(bounds.left() - scroll_offset.x, y);
                    let _ = wrapped.paint(
                        line_origin,
                        line_height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                    let rows = wrapped.wrap_boundaries().len() + 1;
                    y += rows as f32 * line_height;
                } else {
                    y += line_height;
                }
            }

            if !disabled
                && focus_handle.is_focused(window)
                && cursor_visible
                && let Some(cursor) = prepaint.cursor_quad.take()
            {
                window.paint_quad(cursor);
            }
        });

        let new_visual_lines = if prepaint.is_placeholder {
            1
        } else {
            prepaint.layout.visual_row_count()
        };
        let layout = std::mem::replace(
            &mut prepaint.layout,
            CachedLayout {
                content_snapshot: String::new(),
                password: false,
                display_text: SharedString::default(),
                line_height,
                lines: Vec::new(),
                visual_rows: Vec::new(),
                total_height: line_height,
                max_width: Pixels::ZERO,
            },
        );
        self.input.update(cx, |input, _cx| {
            input.scroll_offset = scroll_offset;
            input.reveal_caret = false;
            input.last_bounds = Some(bounds);
            input.last_layout = Some(layout);
            input.last_visual_lines = new_visual_lines;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_roundtrip_thai_mixed_and_emoji() {
        let sample = "ก็แค่ทดสอบภาษาไทย น้ำปั่น Hello 🙏😀";
        let mut buf = TextBuffer::new();
        buf.set_content(sample);

        // Every valid UTF-8 char boundary must round-trip cleanly through UTF-16.
        for (byte_idx, _) in sample.char_indices() {
            let u16_idx = buf.offset_to_utf16(byte_idx);
            let back = buf.offset_from_utf16(u16_idx);
            assert_eq!(back, byte_idx, "mismatch at byte {byte_idx} (u16 {u16_idx})");
            assert!(buf.content.is_char_boundary(back));
        }

        // End of string.
        let total_u16 = buf.text_length_utf16();
        assert_eq!(total_u16, sample.encode_utf16().count());
        assert_eq!(buf.offset_to_utf16(sample.len()), total_u16);
        assert_eq!(buf.offset_from_utf16(total_u16), sample.len());

        // Past-end and mid-surrogate offsets must never panic or split UTF-8.
        assert_eq!(buf.offset_from_utf16(total_u16 + 50), sample.len());
        let emoji_start_byte = sample.find('🙏').unwrap();
        let emoji_start_u16 = buf.offset_to_utf16(emoji_start_byte);
        assert_eq!(buf.offset_from_utf16(emoji_start_u16 + 1), emoji_start_byte);
        assert_eq!(
            buf.offset_from_utf16(emoji_start_u16 + 2),
            emoji_start_byte + '🙏'.len_utf8()
        );
    }

    #[test]
    fn grapheme_cursor_movement_and_deletion_on_thai_clusters() {
        let sample = "ก็แค่ทดสอบภาษาไทย น้ำปั่น";
        let mut buf = TextBuffer::new();
        buf.set_content(sample);

        let expected: Vec<usize> = sample
            .grapheme_indices(true)
            .map(|(idx, _)| idx)
            .chain(std::iter::once(sample.len()))
            .collect();

        // Walk backward from end to start.
        let mut backward = vec![buf.cursor_offset()];
        while buf.cursor_offset() > 0 {
            let prev = buf.previous_grapheme(buf.cursor_offset());
            assert!(prev < buf.cursor_offset());
            assert!(buf.content.is_char_boundary(prev));
            buf.move_to(prev);
            backward.push(buf.cursor_offset());
        }
        backward.reverse();
        assert_eq!(backward, expected);

        // Walk forward from start to end.
        let mut forward = vec![buf.cursor_offset()];
        while buf.cursor_offset() < buf.content.len() {
            let next = buf.next_grapheme(buf.cursor_offset());
            assert!(next > buf.cursor_offset());
            assert!(buf.content.is_char_boundary(next));
            buf.move_to(next);
            forward.push(buf.cursor_offset());
        }
        assert_eq!(forward, expected);

        // First grapheme cluster is "ก็" (ก + ็ = 2 chars, 6 UTF-8 bytes).
        assert_eq!(&sample[expected[0]..expected[1]], "ก็");
        // Verify "ปั่น" keeps ป + ั + ่ together as one grapheme cluster.
        assert!(
            sample
                .graphemes(true)
                .any(|g| g == "ปั่"),
            "expected ปั่ to stay combined"
        );

        // Backspace deletes one full grapheme cluster ("ก็") at a time without panicking.
        buf.move_to(expected[1]);
        assert!(buf.backspace());
        assert_eq!(buf.content, "แค่ทดสอบภาษาไทย น้ำปั่น");
        assert_eq!(buf.cursor_offset(), 0);

        // Delete removes the next full grapheme cluster ("แค่" starts with "แค" -> "แ").
        buf.move_to(0);
        let first_after = buf.next_grapheme(0);
        let remainder = buf.content[first_after..].to_string();
        assert!(buf.delete());
        assert_eq!(buf.content, remainder);

        // Backspace through the entire Thai string down to empty must never panic.
        buf.move_to(buf.content.len());
        while buf.backspace() {
            assert!(buf.content.is_char_boundary(buf.cursor_offset()));
        }
        assert!(buf.content.is_empty());
        assert!(!buf.backspace());
        assert!(!buf.delete());
    }

    #[test]
    fn snap_to_grapheme_boundary_never_splits_thai_combining_marks() {
        let sample = "ก็ทดสอบ ปั่น";
        let ko_end = "ก็".len();
        // Byte offset 3 sits between ก and ็ (mid-grapheme).
        let mid_ko = 'ก'.len_utf8();
        let snapped = TextBuffer::snap_to_grapheme_boundary_in(sample, mid_ko);
        assert!(snapped == 0 || snapped == ko_end);
        assert_eq!(
            TextBuffer::snap_to_grapheme_boundary_in(sample, ko_end),
            ko_end
        );
        // Mid-UTF-8 byte offset must clamp safely without panicking.
        let snapped_mid_utf8 = TextBuffer::snap_to_grapheme_boundary_in(sample, 1);
        assert!(sample.is_char_boundary(snapped_mid_utf8));
    }

    #[test]
    fn ime_composition_and_commit_with_thai_and_emoji() {
        let mut buf = TextBuffer::new();
        buf.set_content("สวัสดี ");

        // Start composition with "ก" -> "ก็" and caret at end of composition.
        buf.replace_and_mark_text_in_range(None, "ก", Some(1..1));
        assert_eq!(buf.content, "สวัสดี ก");
        assert_eq!(buf.marked_range, Some("สวัสดี ".len().."สวัสดี ก".len()));

        // Update composition with "ก็" and caret between ก and ็ (UTF-16 relative 1..1).
        buf.replace_and_mark_text_in_range(None, "ก็", Some(1..1));
        assert_eq!(buf.content, "สวัสดี ก็");
        let start = "สวัสดี ".len();
        assert_eq!(buf.marked_range, Some(start..start + "ก็".len()));
        assert_eq!(
            buf.selected_range,
            (start + 'ก'.len_utf8())..(start + 'ก'.len_utf8())
        );

        // Relative UTF-16 caret landing inside an emoji surrogate pair stays valid.
        buf.replace_and_mark_text_in_range(None, "🙏ก", Some(1..3));
        assert_eq!(buf.content, "สวัสดี 🙏ก");
        assert_eq!(buf.selected_range, start..(start + "🙏ก".len()));

        // Commit final text replaces active marked range and clears mark.
        buf.replace_text_in_range(None, "ครับ 🙏");
        assert_eq!(buf.content, "สวัสดี ครับ 🙏");
        assert_eq!(buf.marked_range, None);
        assert_eq!(buf.selected_range, buf.content.len()..buf.content.len());

        // Cancel empty composition clears marked range.
        buf.replace_and_mark_text_in_range(None, "ท", None);
        assert!(buf.marked_range.is_some());
        buf.replace_and_mark_text_in_range(None, "", None);
        assert_eq!(buf.marked_range, None);
        assert_eq!(buf.content, "สวัสดี ครับ 🙏");
    }

    #[test]
    fn line_ending_normalization_single_and_multiline() {
        let mut single = TextBuffer::new();
        single.set_multiline(false);
        single.replace_text_in_range(None, "บรรทัด 1\r\nบรรทัด 2\rบรรทัด 3\nจบ");
        assert_eq!(single.content, "บรรทัด 1 บรรทัด 2 บรรทัด 3 จบ");

        let mut multi = TextBuffer::new();
        multi.set_multiline(true);
        multi.replace_text_in_range(None, "บรรทัด 1\r\nบรรทัด 2\rบรรทัด 3\n");
        assert_eq!(multi.content, "บรรทัด 1\nบรรทัด 2\nบรรทัด 3\n");

        let lines = TextBuffer::logical_lines_in(&multi.content);
        assert_eq!(lines.len(), 4);
        assert_eq!(&multi.content[lines[0].start..lines[0].end], "บรรทัด 1");
        assert_eq!(&multi.content[lines[1].start..lines[1].end], "บรรทัด 2");
        assert_eq!(&multi.content[lines[2].start..lines[2].end], "บรรทัด 3");
        assert_eq!(&multi.content[lines[3].start..lines[3].end], "");

        let second_bounds = multi.line_bounds_at(lines[1].start + 3);
        assert_eq!(second_bounds, lines[1].start..lines[1].end);
    }

    #[test]
    fn password_masking_maps_offsets_and_text_for_range_safely() {
        let mut buf = TextBuffer::new();
        buf.password = true;
        buf.set_content("กข🙏a");
        assert_eq!(buf.display_text().as_ref(), "****");
        assert_eq!(buf.content_to_display_offset(0), 0);
        assert_eq!(buf.content_to_display_offset("ก".len()), 1);
        assert_eq!(buf.content_to_display_offset("กข".len()), 2);
        assert_eq!(buf.content_to_display_offset("กข🙏".len()), 3);
        assert_eq!(buf.content_to_display_offset(buf.content.len()), 4);

        assert_eq!(buf.display_to_content_offset(0), 0);
        assert_eq!(buf.display_to_content_offset(1), "ก".len());
        assert_eq!(buf.display_to_content_offset(2), "กข".len());
        assert_eq!(buf.display_to_content_offset(3), "กข🙏".len());
        assert_eq!(buf.display_to_content_offset(4), buf.content.len());

        // text_for_range must mask characters in password mode.
        let (masked, actual) = buf.text_for_range_utf16(0..5);
        assert_eq!(masked, "****");
        assert_eq!(actual, 0..5);
    }

    #[test]
    #[allow(clippy::reversed_empty_ranges)]
    fn reversed_utf16_ranges_and_selection_flip_stay_consistent() {
        let mut buf = TextBuffer::new();
        buf.set_content("ทดสอบ Thai 123");

        let (text, actual) = buf.text_for_range_utf16(10..6);
        assert_eq!(text, "Thai");
        assert_eq!(actual, 6..10);

        // Mid-UTF-8 byte offset (5 inside "ด" at 3..6) clamps down cleanly to 3.
        buf.move_to(5);
        assert_eq!(buf.cursor_offset(), 3);

        buf.move_to(6);
        buf.select_to(0);
        assert!(buf.selection_reversed);
        assert_eq!(buf.selected_range, 0..6);
        assert_eq!(buf.cursor_offset(), 0);
        buf.select_to(12);
        assert!(!buf.selection_reversed);
        assert_eq!(buf.selected_range, 6..12);
        assert_eq!(buf.selected_text(), "สอ");
    }

    #[test]
    fn word_navigation_and_double_click_word_range() {
        let mut buf = TextBuffer::new();
        buf.set_content("hello world ทดสอบ 123");
        let range = buf.word_range_at(7);
        assert_eq!(&buf.content[range], "world");

        buf.move_to(buf.content.len());
        let prev = buf.previous_word_boundary(buf.cursor_offset());
        assert_eq!(&buf.content[prev..], "123");

        buf.move_to(0);
        let next = buf.next_word_boundary(0);
        assert_eq!(&buf.content[..next], "hello");

        buf.move_to(buf.content.len());
        assert!(buf.delete_word_backward());
        assert_eq!(buf.content, "hello world ทดสอบ ");
    }

    #[test]
    fn scroll_offset_keeps_caret_visible_in_both_modes() {
        // Single-line scrolls horizontally to reveal caret past the right edge.
        let single = adjust_scroll_offset(
            point(px(0.0), px(0.0)),
            point(px(260.0), px(0.0)),
            px(20.0),
            size(px(200.0), px(20.0)),
            px(300.0),
            px(20.0),
            false,
        );
        assert!(single.x > px(60.0));
        assert_eq!(single.y, px(0.0));

        // Multi-line scrolls vertically and clamps x to zero.
        let multi = adjust_scroll_offset(
            point(px(40.0), px(0.0)),
            point(px(20.0), px(100.0)),
            px(20.0),
            size(px(200.0), px(60.0)),
            px(200.0),
            px(160.0),
            true,
        );
        assert_eq!(multi.x, px(0.0));
        assert_eq!(multi.y, px(60.0));
    }

    #[test]
    fn set_content_empty_drops_sensitive_buffer_and_selection() {
        let mut buf = TextBuffer::new();
        buf.password = true;
        buf.set_content("s3cr3t-password");
        buf.marked_range = Some(0..4);
        assert!(!buf.content.is_empty());

        buf.set_content("");
        assert_eq!(buf.content, "");
        assert_eq!(buf.content.capacity(), 0);
        assert_eq!(buf.selected_range, 0..0);
        assert!(buf.marked_range.is_none());
    }

    #[test]
    fn marked_range_cleared_on_navigation_and_ignored_by_deletes() {
        let mut buf = TextBuffer::new();
        buf.set_content("abcdef");
        buf.marked_range = Some(0..3);
        buf.selected_range = 5..5;

        // Backspace must delete the grapheme before the caret ("e"), not marked_range ("abc").
        assert!(buf.backspace());
        assert_eq!(buf.content, "abcdf");
        assert_eq!(buf.selected_range, 4..4);
        assert!(buf.marked_range.is_none());

        // Delete must delete the grapheme at the caret ("d"), not marked_range ("abc").
        buf.marked_range = Some(0..3);
        buf.selected_range = 3..3;
        assert!(buf.delete());
        assert_eq!(buf.content, "abcf");
        assert_eq!(buf.selected_range, 3..3);
        assert!(buf.marked_range.is_none());

        // Word-backward delete must respect selected_range, not marked_range.
        buf.set_content("one two three");
        buf.marked_range = Some(0..3);
        buf.selected_range = buf.content.len()..buf.content.len();
        assert!(buf.delete_word_backward());
        assert_eq!(buf.content, "one two ");
        assert!(buf.marked_range.is_none());

        // Caret/selection moves must clear any active marked_range.
        buf.marked_range = Some(0..3);
        buf.move_to(2);
        assert!(buf.marked_range.is_none());

        buf.marked_range = Some(0..3);
        buf.select_to(5);
        assert!(buf.marked_range.is_none());

        buf.marked_range = Some(0..3);
        buf.select_range(1..4);
        assert!(buf.marked_range.is_none());
    }

    #[test]
    fn multiline_scroll_persists_when_reveal_caret_is_false() {
        // Caret is at the bottom (y=140), user scrolled up to y=20.
        let scrolled = scroll_offset_for_frame(
            point(px(0.0), px(20.0)),
            point(px(10.0), px(140.0)),
            px(20.0),
            size(px(200.0), px(60.0)),
            px(200.0),
            px(160.0),
            true,
            false,
        );
        assert_eq!(scrolled.y, px(20.0));

        // Still clamps to max_scroll_y (160 - 60 = 100) when reveal_caret is false.
        let clamped = scroll_offset_for_frame(
            point(px(0.0), px(180.0)),
            point(px(10.0), px(0.0)),
            px(20.0),
            size(px(200.0), px(60.0)),
            px(200.0),
            px(160.0),
            true,
            false,
        );
        assert_eq!(clamped.y, px(100.0));

        // When reveal_caret is true, snaps back to keep caret visible.
        let revealed = scroll_offset_for_frame(
            point(px(0.0), px(20.0)),
            point(px(10.0), px(140.0)),
            px(20.0),
            size(px(200.0), px(60.0)),
            px(200.0),
            px(160.0),
            true,
            true,
        );
        assert_eq!(revealed.y, px(100.0));
    }
}
