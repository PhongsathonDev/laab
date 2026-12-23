//! Link preview card (`OG` title, description, domain, thumbnail) with a
//! global GPUI cache and safe fallback in demo mode. Ported from
//! `desktop/src/components/LinkCard.tsx`.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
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

const MAX_OG_HEAD_BYTES: usize = 64 * 1024;
const MAX_PREVIEW_BYTES: usize = 128 * 1024;
const MAX_REDIRECTS: usize = 5;

/// Truncates `s` to at most `max_bytes` on a valid UTF-8 character boundary.
fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    let mut end = s.len().min(max_bytes);
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Parses Open Graph (`og:title`, `og:description`, `og:image`) and `<title>`
/// tags from an HTML document head.
pub fn parse_og_meta(html: &str, url: &str) -> Option<LinkPreview> {
    let slice = truncate_utf8(html, MAX_OG_HEAD_BYTES);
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

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    let is_cgnat = o[0] == 100 && (64..=127).contains(&o[1]);
    let is_this_network = o[0] == 0;
    let is_reserved = o[0] >= 240;
    let is_benchmark = o[0] == 198 && (o[1] == 18 || o[1] == 19);
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_cgnat
        || is_this_network
        || is_reserved
        || is_benchmark)
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_ipv4(v4);
    }
    let s = ip.segments();
    let is_ula = (s[0] & 0xfe00) == 0xfc00;
    let is_link_local = (s[0] & 0xffc0) == 0xfe80;
    let is_documentation = s[0] == 0x2001 && s[1] == 0x0db8;
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_ula
        || is_link_local
        || is_documentation)
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

fn is_blocked_hostname(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    h.is_empty()
        || h == "localhost"
        || h.ends_with(".localhost")
        || h.ends_with(".local")
        || h.ends_with(".internal")
}

/// Validates that `raw` is an `http`/`https` URL that does not directly target
/// a local/private/reserved host or IP address.
fn validate_preview_url(raw: &str) -> Option<url::Url> {
    let parsed = url::Url::parse(raw).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    match parsed.host()? {
        url::Host::Ipv4(v4) => is_public_ipv4(v4).then_some(parsed),
        url::Host::Ipv6(v6) => is_public_ipv6(v6).then_some(parsed),
        url::Host::Domain(domain) => (!is_blocked_hostname(domain)).then_some(parsed),
    }
}

/// Resolves a validated preview URL to public socket addresses so callers can
/// pin the resolved IPs in `reqwest` and prevent DNS rebinding.
async fn resolve_public_addrs(parsed: &url::Url) -> Option<Vec<SocketAddr>> {
    let port = parsed.port_or_known_default()?;
    match parsed.host()? {
        url::Host::Ipv4(v4) => is_public_ipv4(v4).then(|| vec![SocketAddr::new(IpAddr::V4(v4), port)]),
        url::Host::Ipv6(v6) => is_public_ipv6(v6).then(|| vec![SocketAddr::new(IpAddr::V6(v6), port)]),
        url::Host::Domain(domain) => {
            if is_blocked_hostname(domain) {
                return None;
            }
            let host = domain.to_string();
            let addrs: Vec<SocketAddr> = tokio::task::spawn_blocking(move || {
                (host.as_str(), port).to_socket_addrs().ok().map(Iterator::collect)
            })
            .await
            .ok()??;
            if addrs.is_empty() || !addrs.iter().all(|a| is_public_ip(a.ip())) {
                return None;
            }
            Some(addrs)
        }
    }
}

/// Reads at most `limit` bytes from a streaming `reqwest::Response`.
async fn read_body_limited(mut res: reqwest::Response, limit: usize) -> Option<Vec<u8>> {
    let mut buf = Vec::with_capacity(limit.min(8192));
    while buf.len() < limit {
        match res.chunk().await.ok()? {
            Some(chunk) => {
                let remaining = limit - buf.len();
                let take = chunk.len().min(remaining);
                buf.extend_from_slice(&chunk[..take]);
            }
            None => break,
        }
    }
    Some(buf)
}

async fn fetch_og_preview(url: &str) -> Option<LinkPreview> {
    let mut current = validate_preview_url(url)?;

    for _hop in 0..=MAX_REDIRECTS {
        let host = current.host_str()?.to_string();
        let addrs = resolve_public_addrs(&current).await?;
        let mut builder = reqwest::Client::builder()
            .timeout(Duration::from_secs(6))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) LAAB/0.1");
        if matches!(current.host(), Some(url::Host::Domain(_))) {
            builder = builder.resolve_to_addrs(&host, &addrs);
        }
        let client = builder.build().ok()?;
        let res = client.get(current.clone()).send().await.ok()?;

        if res.status().is_redirection() {
            let location = res.headers().get(reqwest::header::LOCATION)?.to_str().ok()?;
            let next = current.join(location).ok()?;
            current = validate_preview_url(next.as_str())?;
            continue;
        }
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
        let bytes = read_body_limited(res, MAX_PREVIEW_BYTES).await?;
        let html = String::from_utf8_lossy(&bytes);
        return parse_og_meta(&html, url);
    }

    None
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

    #[test]
    fn parse_og_meta_handles_multibyte_utf8_across_64kb_boundary() {
        let head = r#"<html><head><meta property="og:title" content="สวัสดี">"#;
        let pad_target = MAX_OG_HEAD_BYTES - 1;
        let mut html = String::from(head);
        while html.len() < pad_target {
            html.push('a');
        }
        // 'ก' is 3 UTF-8 bytes, so it straddles byte offset 65536.
        assert_eq!(html.len(), pad_target);
        html.push('ก');
        html.push_str("</head></html>");
        assert!(!html.is_char_boundary(MAX_OG_HEAD_BYTES));

        let preview = parse_og_meta(&html, "https://example.com/th").unwrap();
        assert_eq!(preview.title.as_deref(), Some("สวัสดี"));
    }

    #[test]
    fn parse_og_meta_handles_emoji_across_64kb_boundary() {
        let head = r#"<html><head><title>Emoji</title>"#;
        let pad_target = MAX_OG_HEAD_BYTES - 2;
        let mut html = String::from(head);
        while html.len() < pad_target {
            html.push('x');
        }
        // '😀' is 4 UTF-8 bytes, straddling byte offset 65536.
        html.push('😀');
        html.push_str("</head></html>");
        assert!(!html.is_char_boundary(MAX_OG_HEAD_BYTES));

        let preview = parse_og_meta(&html, "https://example.com/e").unwrap();
        assert_eq!(preview.title.as_deref(), Some("Emoji"));
    }

    #[test]
    fn validate_preview_url_blocks_ssrf_targets() {
        for blocked in [
            "file:///etc/passwd",
            "ftp://example.com/a",
            "http://127.0.0.1/",
            "http://127.1/",
            "http://2130706433/",
            "http://localhost/admin",
            "http://sub.localhost/",
            "http://printer.local/",
            "http://10.0.0.1/",
            "http://172.16.0.1/",
            "http://192.168.1.1/",
            "http://169.254.169.254/latest/meta-data/",
            "http://100.64.0.1/",
            "http://0.0.0.0/",
            "http://224.0.0.1/",
            "http://[::1]/",
            "http://[::]/",
            "http://[fc00::1]/",
            "http://[fe80::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://[::ffff:169.254.169.254]/",
        ] {
            assert!(
                validate_preview_url(blocked).is_none(),
                "expected {blocked} to be blocked"
            );
        }

        for allowed in [
            "https://example.com/post",
            "http://docs.example.org/guide",
            "https://93.184.216.34/",
            "https://[2606:2800:220:1:248:1893:25c8:1946]/",
        ] {
            assert!(
                validate_preview_url(allowed).is_some(),
                "expected {allowed} to be allowed"
            );
        }
    }
}
