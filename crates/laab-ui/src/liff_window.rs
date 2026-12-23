//! On-demand LIFF window hosted in a dedicated child process (`laab.exe liff-window`).
//!
//! Running WebView2 in a short-lived subprocess means:
//! - Normal chatting in GPUI never loads WebView2 DLLs or spawns `msedgewebview2.exe`.
//! - Closing the LIFF window terminates the child process and immediately frees all WebView2 RAM.
//! - Launch payloads (including LIFF tokens) are passed via stdin, never on the command line.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::{Context, Result};
use gpui::{App, Global};
use laab_core::liff::LiffView;
use laab_core::service::LaabService;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::runtime::TokioBridge;

/// Global handle allowing any GPUI component to route LIFF links to the on-demand
/// WebView2 subprocess while opening regular URLs in the system browser.
#[derive(Clone)]
pub struct LiffOpener {
    service: LaabService,
    bridge: TokioBridge,
}

impl Global for LiffOpener {}

/// Registers the global [`LiffOpener`] on the GPUI `App`.
pub fn init(service: LaabService, bridge: TokioBridge, cx: &mut App) {
    cx.set_global(LiffOpener { service, bridge });
}

/// Returns true only for external URI schemes safe to hand off to the OS shell.
pub fn is_safe_external_url(raw: &str) -> bool {
    let Ok(u) = url::Url::parse(raw.trim()) else {
        return false;
    };
    matches!(u.scheme(), "http" | "https" | "mailto" | "tel")
}

/// Returns true if [`open_url`] will accept `raw` (either a recognized LIFF
/// link or a safe external URI scheme).
pub fn is_allowed_open_url(raw: &str) -> bool {
    laab_core::liff::parse_link(raw).is_some() || is_safe_external_url(raw)
}

/// Opens `url` in an on-demand LIFF WebView2 window if it is a LIFF link,
/// otherwise delegates safe URLs to `cx.open_url`.
pub fn open_url(url: &str, chat_id: Option<String>, cx: &mut App) {
    if laab_core::liff::parse_link(url).is_none() {
        if is_safe_external_url(url) {
            cx.open_url(url);
        } else {
            tracing::warn!("blocked unsafe external url scheme: {url}");
        }
        return;
    }
    let Some(opener) = cx.try_global::<LiffOpener>().cloned() else {
        if is_safe_external_url(url) {
            cx.open_url(url);
        } else {
            tracing::warn!("blocked unsafe external url scheme: {url}");
        }
        return;
    };
    let target = url.to_string();
    let state = opener.service.state.clone();
    opener.bridge.spawn(async move {
        match laab_core::liff::issue(&state, &target, chat_id, false).await {
            Ok(view) if view.mode == "client" => {
                if let Err(err) = spawn_liff_window(&view) {
                    tracing::error!("failed to spawn LIFF window: {err:#}");
                    let _ = open::that_detached(&view.url);
                }
            }
            Ok(view) => {
                let _ = open::that_detached(&view.url);
            }
            Err(err) => {
                tracing::warn!("LIFF issue failed ({err}); opening in browser");
                if let Some(link) = laab_core::liff::parse_link(&target) {
                    let _ = open::that_detached(link.web_url());
                } else {
                    let _ = open::that_detached(&target);
                }
            }
        }
    });
}

/// Launch payload written as JSON to the `liff-window` subprocess stdin.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiffLaunchPayload {
    pub liff_id: String,
    pub url: String,
    pub mode: String,
    pub user_agent: String,
    #[serde(default)]
    pub scopes: Json,
}

impl LiffLaunchPayload {
    pub fn from_view(view: &LiffView) -> Self {
        let client = view.mode == "client";
        let scopes = view
            .info
            .get("scopes")
            .cloned()
            .unwrap_or_else(|| Json::Array(vec![]));
        Self {
            liff_id: view.liff_id.clone(),
            url: view.url.clone(),
            mode: view.mode.clone(),
            user_agent: laab_core::liff::user_agent(client),
            scopes,
        }
    }
}

/// Spawns `laab.exe liff-window` to display `view` in an isolated WebView2 window.
pub fn spawn_liff_window(view: &LiffView) -> Result<()> {
    let payload = LiffLaunchPayload::from_view(view);
    let json = serde_json::to_vec(&payload).context("serialize LIFF payload")?;
    let exe = std::env::current_exe().context("resolve current executable")?;

    let mut child = Command::new(exe)
        .arg("liff-window")
        .stdin(Stdio::piped())
        .spawn()
        .context("spawn liff-window subprocess")?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&json)
            .context("write LIFF payload to subprocess stdin")?;
    }
    Ok(())
}

/// Opens a URL: LIFF links spawn the on-demand WebView2 window when `mode == "client"`,
/// otherwise falls back to the system browser.
#[cfg(not(target_os = "windows"))]
pub fn run_subprocess() -> i32 {
    eprintln!("On-demand WebView2 LIFF window is only supported on Windows.");
    1
}

/// Subprocess entry point for `laab.exe liff-window`.
/// Blocks until the LIFF window is closed, then exits with code `0` so all WebView2 memory is freed.
#[cfg(target_os = "windows")]
pub fn run_subprocess() -> i32 {
    if let Err(err) = run_webview2_window() {
        eprintln!("liff-window error: {err:#}");
        return 1;
    }
    0
}

#[cfg(target_os = "windows")]
fn run_webview2_window() -> Result<()> {
    use std::io::Read;
    use tao::dpi::LogicalSize;
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::window::WindowBuilder;
    use url::Url;
    use wry::WebViewBuilder;

    let mut buf = Vec::new();
    std::io::stdin()
        .read_to_end(&mut buf)
        .context("read LIFF payload from stdin")?;
    let payload: LiffLaunchPayload =
        serde_json::from_slice(&buf).context("parse LIFF payload JSON")?;

    let client = payload.mode == "client";
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let title = if client {
        format!("LIFF — {}", payload.liff_id)
    } else {
        "LIFF".to_string()
    };

    let window = WindowBuilder::new()
        .with_title(&title)
        .with_inner_size(LogicalSize::new(420.0, 760.0))
        .with_min_inner_size(LogicalSize::new(320.0, 420.0))
        .build(&event_loop)
        .context("create LIFF window")?;

    let mut builder = WebViewBuilder::new()
        .with_url(&payload.url)
        .with_user_agent(&payload.user_agent)
        .with_initialization_script(laab_core::liff::OPEN_BLANK_LINKS);

    if client {
        let bridge_js = laab_core::liff::bridge(&payload.scopes);
        builder = builder.with_initialization_script(&bridge_js);
    }

    let nav_proxy = proxy.clone();
    builder = builder.with_navigation_handler(move |url_str| {
        let Ok(u) = Url::parse(&url_str) else {
            return false;
        };
        match u.scheme() {
            "liff" if u.host_str() == Some("close") => {
                let _ = nav_proxy.send_event(UserEvent::Close);
                false
            }
            "liff" => false,
            "laab-open" => {
                if let Some((_, target)) = u.query_pairs().find(|(k, _)| k == "url")
                    && is_safe_external_url(target.as_ref())
                {
                    let _ = open::that_detached(target.as_ref());
                }
                false
            }
            "http" | "https" | "about" | "data" | "blob" => true,
            scheme => {
                tracing::warn!("blocked unsafe LIFF navigation scheme: {scheme}");
                false
            }
        }
    });

    let _webview = builder.build(&window).context("create WebView2 instance")?;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            }
            | Event::UserEvent(UserEvent::Close) => {
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}

#[cfg(target_os = "windows")]
#[derive(Debug, Clone, Copy)]
enum UserEvent {
    Close,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_round_trips_from_liff_view() {
        let view = LiffView {
            liff_id: "1234567-AbCdEf12".into(),
            url: "https://example.com/liff#access_token=tok".into(),
            mode: "client".into(),
            reason: None,
            info: serde_json::json!({ "scopes": ["profile"] }),
        };
        let payload = LiffLaunchPayload::from_view(&view);
        assert_eq!(payload.liff_id, "1234567-AbCdEf12");
        assert_eq!(payload.mode, "client");
        assert_eq!(payload.scopes, serde_json::json!(["profile"]));
        assert!(payload.user_agent.contains("LIFF"));

        let json = serde_json::to_string(&payload).unwrap();
        let decoded: LiffLaunchPayload = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded.url, view.url);
    }

    #[test]
    fn allows_only_safe_external_url_schemes() {
        assert!(is_safe_external_url("https://example.com/path?a=1"));
        assert!(is_safe_external_url("http://example.com"));
        assert!(is_safe_external_url("mailto:user@example.com"));
        assert!(is_safe_external_url("tel:+66812345678"));
        assert!(!is_safe_external_url("file:///C:/Windows/System32/cmd.exe"));
        assert!(!is_safe_external_url("javascript:alert(1)"));
        assert!(!is_safe_external_url("ms-msdt:/id PCWDiagnostic"));
        assert!(!is_safe_external_url("search-ms:query=foo"));
        assert!(!is_safe_external_url("not a url"));
    }
}
