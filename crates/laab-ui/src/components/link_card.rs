//! Link preview card (`OG` title, description, domain, thumbnail) with a
//! global GPUI cache and safe fallback in demo mode. Ported from
//! `desktop/src/components/LinkCard.tsx`.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use gpui::{
    AnyElement, App, BorrowAppContext, FontWeight, Global, ImageSource, InteractiveElement,
    IntoElement, ObjectFit, ParentElement, StatefulInteractiveElement, Styled, StyledImage, div,
    hsla, img, px,
};

use crate::components::rich_text::linkify;
use crate::image_cache;
use crate::runtime::TokioBridge;
use crate::theme::Theme;

/// Metadata rendered inside a [`render_link_card`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkPreview {
    pub url: String,
    pub title: Option<String>,
    pub summary: Option<String>,
    pub domain: Option<String>,
    pub image: Option<String>,
    pub warning: Option<String>,
}

/// Returns the first `http://` or `https://` URL found inside `text`.
pub fn preview_url(text: &str) -> Option<String> {
    linkify(text).into_iter().find_map(|seg| {
        let url = seg.url?;
        if url.starts_with("https://") || url.starts_with("http://") {
            Some(url)
        } else {
            None
        }
    })
}

/// Extracts the host/domain portion of an `http(s)` URL without a leading `www.`.
pub fn extract_domain(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let host = rest.split(['/', '?', '#']).next()?.trim();
    if host.is_empty() {
        return None;
    }
    Some(host.strip_prefix("www.").unwrap_or(host).to_string())
}

/// Builds a lightweight demo/fallback preview card from a URL path.
pub fn fallback_preview(url: &str) -> LinkPreview {
    let domain = extract_domain(url);
    let path_label = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .and_then(|rest| rest.split_once('/').map(|(_, p)| p))
        .map(|p| p.split(['?', '#']).next().unwrap_or(p))
        .filter(|p| !p.is_empty())
        .map(|p| p.replace(['-', '_', '/'], " "));

    let title = match (&path_label, &domain) {
        (Some(p), _) => Some(p.trim().to_string()),
        (None, Some(d)) => Some(d.clone()),
        _ => Some(url.to_string()),
    };

    LinkPreview {
        url: url.to_string(),
        title,
        summary: Some(url.to_string()),
        domain,
        image: None,
        warning: None,
    }
}

/// Parses Open Graph (`og:title`, `og:description`, `og:image`) and `<title>`
/// tags from an HTML document head.
pub fn parse_og_meta(html: &str, url: &str) -> Option<LinkPreview> {
    let head_end = html.len().min(64 * 1024);
    let slice = &html[..head_end];
    let mut title = find_meta_content(slice, "og:title")
        .or_else(|| find_meta_content(slice, "twitter:title"))
        .or_else(|| find_title_tag(slice));
    let summary = find_meta_content(slice, "og:description")
        .or_else(|| find_meta_content(slice, "description"));
    let image = find_meta_content(slice, "og:image")
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"));

    if title.is_none() && summary.is_none() && image.is_none() {
        return None;
    }
    if let Some(t) = &mut title {
        *t = decode_html_entities(t);
    }
    Some(LinkPreview {
        url: url.to_string(),
        title,
        summary: summary.map(|s| decode_html_entities(&s)),
        domain: extract_domain(url),
        image,
        warning: None,
    })
}

fn find_title_tag(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let after_open = html[start..].find('>')? + start + 1;
    let end = lower[after_open..].find("</title>")? + after_open;
    let text = html[after_open..end].trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn find_meta_content(html: &str, key: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let key_lower = key.to_ascii_lowercase();
    let mut pos = 0usize;

    while let Some(rel) = lower[pos..].find("<meta") {
        let start = pos + rel;
        let Some(tag_len) = html[start..].find('>') else {
            break;
        };
        let tag = &html[start..start + tag_len + 1];
        let tag_lower = &lower[start..start + tag_len + 1];
        let prop_match = extract_attr(tag, tag_lower, "property")
            .or_else(|| extract_attr(tag, tag_lower, "name"))
            .is_some_and(|v| v.eq_ignore_ascii_case(&key_lower));
        if prop_match
            && let Some(content) = extract_attr(tag, tag_lower, "content")
        {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
        pos = start + tag_len + 1;
    }
    None
}

fn extract_attr(tag: &str, tag_lower: &str, attr: &str) -> Option<String> {
    let needle = format!("{attr}=");
    let idx = tag_lower.find(&needle)?;
    let rest = tag[idx + needle.len()..].trim_start();
    let (quote, after_q) = if let Some(r) = rest.strip_prefix('"') {
        ('"', r)
    } else {
        let r = rest.strip_prefix('\'')?;
        ('\'', r)
    };
    let end = after_q.find(quote)?;
    Some(after_q[..end].to_string())
}

fn decode_html_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

/// Global cache for fetched Open Graph link previews.
pub struct LinkPreviewCache {
    demo: bool,
    entries: HashMap<String, Option<LinkPreview>>,
    in_flight: HashSet<String>,
}

impl Global for LinkPreviewCache {}

impl LinkPreviewCache {
    pub fn new(demo: bool) -> Self {
        Self {
            demo,
            entries: HashMap::new(),
            in_flight: HashSet::new(),
        }
    }
}

/// Returns a cached preview for `url`, or triggers an async fetch (or instant
/// fallback card in demo mode).
pub fn get_or_fetch(
    url: &str,
    demo: bool,
    bridge: Option<&TokioBridge>,
    cx: &mut App,
) -> Option<LinkPreview> {
    if !cx.has_global::<LinkPreviewCache>() {
        cx.set_global(LinkPreviewCache::new(demo));
    }

    if demo {
        return Some(cx.update_global::<LinkPreviewCache, _>(|cache, _| {
            cache
                .entries
                .entry(url.to_string())
                .or_insert_with(|| Some(fallback_preview(url)))
                .clone()
                .unwrap_or_else(|| fallback_preview(url))
        }));
    }

    let hit = cx.update_global::<LinkPreviewCache, _>(|cache, _| {
        if let Some(entry) = cache.entries.get(url) {
            return Some(entry.clone());
        }
        if cache.in_flight.contains(url) {
            return Some(None);
        }
        if !cache.demo {
            cache.in_flight.insert(url.to_string());
        }
        None
    });

    if let Some(cached) = hit {
        return cached;
    }

    let bridge = bridge?;
    let fetch_url = url.to_string();
    let task = bridge.spawn(async move { fetch_og_preview(&fetch_url).await });
    let cache_key = url.to_string();

    cx.spawn(async move |cx| {
        let preview = task.await.ok().flatten();
        cx.update(|cx| {
            if cx.has_global::<LinkPreviewCache>() {
                cx.update_global::<LinkPreviewCache, _>(|cache, _| {
                    cache.in_flight.remove(&cache_key);
                    cache.entries.insert(cache_key, preview);
                });
                cx.refresh_windows();
            }
        });
    })
    .detach();

    None
}

async fn fetch_og_preview(url: &str) -> Option<LinkPreview> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(6))
        .redirect(reqwest::redirect::Policy::limited(5))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) LAAB/0.1")
        .build()
        .ok()?;
    let res = client.get(url).send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    let content_type = res
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !content_type.contains("text/html") && !content_type.is_empty() {
        return None;
    }
    let bytes = res.bytes().await.ok()?;
    let limited = &bytes[..bytes.len().min(128 * 1024)];
    let html = String::from_utf8_lossy(limited);
    parse_og_meta(&html, url)
}

/// Renders a link preview card directly underneath a text message's body.
pub fn render_link_card(
    msg_id: &str,
    preview: &LinkPreview,
    mine: bool,
    theme: Theme,
    cx: &mut App,
) -> AnyElement {
    if let Some(warning) = &preview.warning {
        let text = if warning == "phishing" {
            "⚠ LINE เตือนว่าลิงก์นี้อาจเป็นฟิชชิง"
        } else {
            "⚠ LINE ไม่แสดงตัวอย่างของลิงก์นี้"
        };
        return div()
            .mt(px(6.0))
            .text_size(px(12.0))
            .text_color(theme.badge_red)
            .child(text)
            .into_any_element();
    }

    let bg = if mine {
        hsla(0.0, 0.0, 0.0, 0.06)
    } else {
        theme.field
    };
    let fg = if mine {
        theme.outgoing_text
    } else {
        theme.primary
    };
    let url = preview.url.clone();

    let mut card = div()
        .id(format!("link-card-{msg_id}"))
        .mt(px(6.0))
        .w(px(240.0))
        .max_w_full()
        .rounded(px(8.0))
        .bg(bg)
        .overflow_hidden()
        .cursor_pointer()
        .flex()
        .flex_col()
        .hover(|s| s.opacity(0.9))
        .on_click(move |_, _window, cx| {
            crate::liff_window::open_url(&url, None, cx);
        });

    if let Some(img_url) = preview.image.as_deref()
        && let Some(render_image) = image_cache::get_remote_url(img_url, cx)
    {
        card = card.child(
            img(ImageSource::Render(render_image))
                .w_full()
                .h(px(126.0))
                .object_fit(ObjectFit::Cover),
        );
    }

    let mut body = div()
        .px(px(10.0))
        .py(px(8.0))
        .flex()
        .flex_col()
        .gap(px(2.0));

    if let Some(title) = &preview.title {
        body = body.child(
            div()
                .text_size(px(12.5))
                .line_height(px(16.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .truncate()
                .child(title.clone()),
        );
    }
    if let Some(summary) = &preview.summary {
        body = body.child(
            div()
                .text_size(px(11.5))
                .line_height(px(15.0))
                .text_color(fg)
                .opacity(0.72)
                .truncate()
                .child(summary.clone()),
        );
    }
    if let Some(domain) = &preview.domain {
        body = body.child(
            div()
                .mt(px(2.0))
                .text_size(px(10.5))
                .text_color(fg)
                .opacity(0.55)
                .truncate()
                .child(domain.clone()),
        );
    }

    card.child(body).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_url_picks_first_http_link() {
        assert_eq!(
            preview_url("line://app/123456-abc และ https://docs.example.com/harvest-api, ครับ"),
            Some("https://docs.example.com/harvest-api".into())
        );
        assert_eq!(preview_url("no links here"), None);
    }

    #[test]
    fn extract_domain_strips_scheme_path_and_www() {
        assert_eq!(
            extract_domain("https://www.example.org/docs?a=1#top"),
            Some("example.org".into())
        );
        assert_eq!(
            extract_domain("https://docs.example.com/harvest-api"),
            Some("docs.example.com".into())
        );
    }

    #[test]
    fn parse_og_meta_extracts_title_description_and_image() {
        let html = r#"
        <html><head>
          <meta property="og:title" content="LAAB &amp; Friends">
          <meta property='og:description' content='Fast native client'>
          <meta property="og:image" content="https://example.com/cover.png">
        </head></html>"#;
        let preview = parse_og_meta(html, "https://example.com/post").unwrap();
        assert_eq!(preview.title.as_deref(), Some("LAAB & Friends"));
        assert_eq!(preview.summary.as_deref(), Some("Fast native client"));
        assert_eq!(preview.image.as_deref(), Some("https://example.com/cover.png"));
        assert_eq!(preview.domain.as_deref(), Some("example.com"));
    }

    #[test]
    fn fallback_preview_creates_readable_card() {
        let p = fallback_preview("https://docs.example.com/harvest-api");
        assert_eq!(p.domain.as_deref(), Some("docs.example.com"));
        assert_eq!(p.title.as_deref(), Some("harvest api"));
    }
}
