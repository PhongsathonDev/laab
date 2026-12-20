//! Rich text rendering with URL linkification, UTF-16 `@mention` spans,
//! search highlights, click-to-open links, and clipboard copy support.

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, ElementId, HighlightStyle, InteractiveText, IntoElement, StyledText,
    UnderlineStyle, hsla, rgb,
};
use laab_core::model::MentionSpan;

use crate::components::in_chat_search::highlight_ranges;
use crate::theme::Theme;

/// A contiguous segment of message text after linkification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkSegment {
    pub range: Range<usize>,
    pub text: String,
    pub url: Option<String>,
}

/// Interactive span inside a rich text run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextSpanAction {
    Url(String),
    Mention {
        mid: Option<String>,
        all: bool,
        label: String,
    },
}

/// Precomputed highlight runs and click targets for a message string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RichTextLayout {
    pub highlights: Vec<(Range<usize>, SpanKind)>,
    pub clickable: Vec<(Range<usize>, TextSpanAction)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanKind {
    Link,
    Mention,
}

/// Converts a UTF-16 code-unit offset (as used by LINE's `MENTION` metadata)
/// into a valid UTF-8 byte offset within `text`.
pub fn utf16_to_byte_index(text: &str, utf16_offset: i64) -> Option<usize> {
    if utf16_offset < 0 {
        return None;
    }
    let target = utf16_offset as usize;
    let mut u16_pos = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if u16_pos == target {
            return Some(byte_idx);
        }
        u16_pos += ch.len_utf16();
        if u16_pos > target {
            return None;
        }
    }
    if u16_pos == target {
        Some(text.len())
    } else {
        None
    }
}

fn is_url_delimiter(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '\'' | '`')
}

fn is_trailing_punct(ch: char) -> bool {
    matches!(ch, '.' | ',' | '!' | '?' | ';' | ':' | ')' | ']' | '}' | '>')
}

fn is_word_boundary_before(text: &str, byte_idx: usize) -> bool {
    if byte_idx == 0 {
        return true;
    }
    text[..byte_idx]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_alphanumeric() && c != '_')
}

fn match_url_prefix(slice: &str) -> Option<&'static str> {
    const PREFIXES: [&str; 4] = ["https://", "http://", "line://", "www."];
    for prefix in PREFIXES {
        if slice.len() >= prefix.len()
            && slice.is_char_boundary(prefix.len())
            && slice[..prefix.len()].eq_ignore_ascii_case(prefix)
        {
            return Some(prefix);
        }
    }
    None
}

/// Finds `http://`, `https://`, `www.`, and `line://` links in `text`, matching
/// `desktop/src/lib/links.ts`.
pub fn linkify(text: &str) -> Vec<LinkSegment> {
    let mut out = Vec::new();
    let mut last = 0usize;
    let mut i = 0usize;

    while i < text.len() {
        if is_word_boundary_before(text, i)
            && let Some(prefix) = match_url_prefix(&text[i..])
        {
            let mut end = i + prefix.len();
            while end < text.len() {
                let ch = text[end..].chars().next().unwrap();
                if is_url_delimiter(ch) {
                    break;
                }
                end += ch.len_utf8();
            }

            // Trim trailing punctuation like ".", ")", "," outside the URL.
            while end > i + prefix.len() {
                let ch = text[..end].chars().next_back().unwrap();
                if is_trailing_punct(ch) {
                    end -= ch.len_utf8();
                } else {
                    break;
                }
            }

            if end > i + prefix.len() {
                if i > last {
                    out.push(LinkSegment {
                        range: last..i,
                        text: text[last..i].to_string(),
                        url: None,
                    });
                }
                let raw = &text[i..end];
                let url = if prefix.eq_ignore_ascii_case("www.") {
                    format!("https://{raw}")
                } else {
                    raw.to_string()
                };
                out.push(LinkSegment {
                    range: i..end,
                    text: raw.to_string(),
                    url: Some(url),
                });
                last = end;
                i = end;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap();
        i += ch.len_utf8();
    }

    if last < text.len() {
        out.push(LinkSegment {
            range: last..text.len(),
            text: text[last..].to_string(),
            url: None,
        });
    }
    out
}

/// Builds sorted, non-overlapping highlight and clickable spans for `text`.
pub fn build_rich_text_layout(text: &str, mentions: &[MentionSpan]) -> RichTextLayout {
    let mut mention_spans: Vec<(Range<usize>, TextSpanAction)> = mentions
        .iter()
        .filter_map(|m| {
            let start = utf16_to_byte_index(text, m.start)?;
            let end = utf16_to_byte_index(text, m.end)?;
            if start >= end || end > text.len() {
                return None;
            }
            Some((
                start..end,
                TextSpanAction::Mention {
                    mid: m.mid.clone(),
                    all: m.all,
                    label: text[start..end].to_string(),
                },
            ))
        })
        .collect();
    mention_spans.sort_by_key(|(r, _)| (r.start, r.end));

    let mut highlights = Vec::new();
    let mut clickable = Vec::new();
    let mut cursor = 0usize;

    for (range, action) in mention_spans {
        if range.start < cursor {
            continue;
        }
        if range.start > cursor {
            for seg in linkify(&text[cursor..range.start]) {
                if let Some(url) = seg.url {
                    let abs = (cursor + seg.range.start)..(cursor + seg.range.end);
                    highlights.push((abs.clone(), SpanKind::Link));
                    clickable.push((abs, TextSpanAction::Url(url)));
                }
            }
        }
        highlights.push((range.clone(), SpanKind::Mention));
        clickable.push((range.clone(), action));
        cursor = range.end;
    }

    if cursor < text.len() {
        for seg in linkify(&text[cursor..]) {
            if let Some(url) = seg.url {
                let abs = (cursor + seg.range.start)..(cursor + seg.range.end);
                highlights.push((abs.clone(), SpanKind::Link));
                clickable.push((abs, TextSpanAction::Url(url)));
            }
        }
    }

    RichTextLayout {
        highlights,
        clickable,
    }
}

/// Callback invoked when a clickable `@mention` span is pressed.
pub type MentionCallback = Rc<dyn Fn(TextSpanAction, &mut gpui::Window, &mut gpui::App)>;

/// Merges base rich-text highlight spans (links, mentions) with search-match
/// background spans into a strictly sorted, non-overlapping list required by
/// `StyledText::with_highlights`.
pub fn merge_search_highlights(
    base: Vec<(Range<usize>, HighlightStyle)>,
    matches: &[Range<usize>],
    match_style: HighlightStyle,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if matches.is_empty() {
        return base;
    }

    let mut cuts: Vec<usize> = Vec::with_capacity((base.len() + matches.len()) * 2);
    for (r, _) in &base {
        cuts.push(r.start);
        cuts.push(r.end);
    }
    for r in matches {
        cuts.push(r.start);
        cuts.push(r.end);
    }
    cuts.sort_unstable();
    cuts.dedup();

    let mut out = Vec::new();
    for pair in cuts.windows(2) {
        let s = pair[0];
        let e = pair[1];
        if s >= e {
            continue;
        }
        let in_match = matches.iter().any(|r| r.start <= s && e <= r.end);
        let base_style = base
            .iter()
            .find(|(r, _)| r.start <= s && e <= r.end)
            .map(|(_, st)| *st);
        let combined = match (base_style, in_match) {
            (Some(mut st), true) => {
                st.background_color = match_style.background_color;
                st.color = match_style.color.or(st.color);
                Some(st)
            }
            (Some(st), false) => Some(st),
            (None, true) => Some(match_style),
            (None, false) => None,
        };
        if let Some(style) = combined {
            out.push((s..e, style));
        }
    }
    out
}

/// Renders message text with clickable URLs and styled `@mention` spans.
///
/// Clicking a URL opens it via the OS default handler (`ShellExecuteW` on
/// Windows through GPUI's `cx.open_url`). Clicking a mention invokes
/// `on_mention` when supplied.
#[allow(dead_code)]
pub fn render_rich_text(
    id: impl Into<ElementId>,
    text: &str,
    mentions: &[MentionSpan],
    mine: bool,
    theme: Theme,
    on_mention: Option<MentionCallback>,
) -> AnyElement {
    render_rich_text_with_search(id, text, mentions, mine, None, false, theme, on_mention)
}

/// Renders rich text and highlights any case-insensitive matches of `search_query`.
#[allow(clippy::too_many_arguments)]
pub fn render_rich_text_with_search(
    id: impl Into<ElementId>,
    text: &str,
    mentions: &[MentionSpan],
    mine: bool,
    search_query: Option<&str>,
    is_active_match: bool,
    theme: Theme,
    on_mention: Option<MentionCallback>,
) -> AnyElement {
    let layout = build_rich_text_layout(text, mentions);
    let link_color = if mine { rgb(0x0b4f8a).into() } else { theme.mention };
    let mention_color = if mine { rgb(0x0b3d91).into() } else { theme.mention };

    let base_styles: Vec<(Range<usize>, HighlightStyle)> = layout
        .highlights
        .into_iter()
        .map(|(range, kind)| {
            let style = match kind {
                SpanKind::Link => HighlightStyle {
                    color: Some(link_color),
                    underline: Some(UnderlineStyle {
                        thickness: gpui::px(1.0),
                        color: Some(link_color),
                        wavy: false,
                    }),
                    ..Default::default()
                },
                SpanKind::Mention => HighlightStyle {
                    color: Some(mention_color),
                    ..Default::default()
                },
            };
            (range, style)
        })
        .collect();

    let match_ranges = search_query
        .map(|q| highlight_ranges(text, q))
        .unwrap_or_default();
    let match_style = HighlightStyle {
        background_color: Some(if is_active_match {
            hsla(0.11, 0.96, 0.52, 0.65)
        } else {
            hsla(0.13, 0.95, 0.55, 0.38)
        }),
        color: if is_active_match {
            Some(rgb(0x111111).into())
        } else {
            None
        },
        ..Default::default()
    };
    let highlight_styles = merge_search_highlights(base_styles, &match_ranges, match_style);

    let styled = if highlight_styles.is_empty() {
        StyledText::new(text.to_string())
    } else {
        StyledText::new(text.to_string()).with_highlights(highlight_styles)
    };

    if layout.clickable.is_empty() {
        return styled.into_any_element();
    }

    let ranges: Vec<Range<usize>> = layout.clickable.iter().map(|(r, _)| r.clone()).collect();
    let actions: Vec<TextSpanAction> = layout.clickable.into_iter().map(|(_, a)| a).collect();

    InteractiveText::new(id, styled)
        .on_click(ranges, move |ix, window, cx| {
            let Some(action) = actions.get(ix) else {
                return;
            };
            match action {
                TextSpanAction::Url(url) => {
                    crate::liff_window::open_url(url, None, cx);
                }
                TextSpanAction::Mention { .. } => {
                    if let Some(cb) = &on_mention {
                        cb(action.clone(), window, cx);
                    }
                }
            }
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_offsets_handle_thai_and_emoji() {
        let s = "🙏 @Arm สวัสดี";
        // 🙏 is 2 UTF-16 units (4 UTF-8 bytes), space is 1, @Arm is 4.
        assert_eq!(utf16_to_byte_index(s, 0), Some(0));
        assert_eq!(utf16_to_byte_index(s, 1), None); // inside surrogate pair
        assert_eq!(utf16_to_byte_index(s, 3), Some(5)); // '@'
        assert_eq!(utf16_to_byte_index(s, 7), Some(9)); // after '@Arm'
        let start = utf16_to_byte_index(s, 3).unwrap();
        let end = utf16_to_byte_index(s, 7).unwrap();
        assert_eq!(&s[start..end], "@Arm");
        assert_eq!(utf16_to_byte_index(s, -1), None);
        assert_eq!(utf16_to_byte_index(s, 999), None);
    }

    #[test]
    fn linkify_detects_urls_and_strips_trailing_punctuation() {
        let s = "สเปก API อยู่ที่นี่ครับ https://docs.example.com/harvest-api, และ www.example.org)!";
        let segs = linkify(s);
        let urls: Vec<&str> = segs.iter().filter_map(|x| x.url.as_deref()).collect();
        assert_eq!(
            urls,
            vec!["https://docs.example.com/harvest-api", "https://www.example.org"]
        );
    }

    #[test]
    fn rich_text_layout_combines_mentions_and_links_without_overlap() {
        let text = "@Arm ดู https://docs.example.com/a ด้วยครับ";
        let mentions = vec![MentionSpan {
            start: 0,
            end: 4,
            mid: Some("u_arm".into()),
            all: false,
        }];
        let layout = build_rich_text_layout(text, &mentions);
        assert_eq!(layout.highlights.len(), 2);
        assert_eq!(layout.highlights[0].1, SpanKind::Mention);
        assert_eq!(&text[layout.highlights[0].0.clone()], "@Arm");
        assert_eq!(layout.highlights[1].1, SpanKind::Link);
        assert_eq!(
            &text[layout.highlights[1].0.clone()],
            "https://docs.example.com/a"
        );
        // Ensure strictly non-overlapping and sorted.
        assert!(layout.highlights[0].0.end <= layout.highlights[1].0.start);
    }

    #[test]
    fn merge_search_highlights_splits_overlapping_spans_cleanly() {
        let base = vec![(
            0..10,
            HighlightStyle {
                color: Some(rgb(0x1f5fd1).into()),
                ..Default::default()
            },
        )];
        let matches = vec![4..7, 12..15];
        let match_style = HighlightStyle {
            background_color: Some(hsla(0.13, 0.95, 0.55, 0.38)),
            ..Default::default()
        };
        let merged = merge_search_highlights(base, &matches, match_style);
        assert_eq!(merged.len(), 4);
        assert_eq!(merged[0].0, 0..4);
        assert_eq!(merged[1].0, 4..7);
        assert!(merged[1].1.color.is_some() && merged[1].1.background_color.is_some());
        assert_eq!(merged[2].0, 7..10);
        assert_eq!(merged[3].0, 12..15);
        for w in merged.windows(2) {
            assert!(w[0].0.end <= w[1].0.start);
        }
    }
}
