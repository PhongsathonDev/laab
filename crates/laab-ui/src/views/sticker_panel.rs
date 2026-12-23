//! Popover panel docked above the composer for picking stickers and LINE basic emoji.
//!
//! Mirrors `desktop/src/components/StickerPanel.tsx`:
//! - Top tabs: สติกเกอร์ / อิโมจิ + Close button
//! - Stickers tab: Recent shelf + sticker packs loaded from `productInfo.meta`
//!   (with built-in demo/starter packs so the grid is usable immediately)
//! - Emoji tab: Recent shelf + 211 built-in LINE emoji from `basicEmoji.json`

use std::collections::HashMap;
use std::sync::OnceLock;

use gpui::{
    AnyElement, Context, EventEmitter, FontWeight, ImageSource, InteractiveElement, IntoElement,
    ObjectFit, ParentElement, SharedString, StatefulInteractiveElement, Styled, StyledImage, div,
    img, prelude::FluentBuilder, px, rgb,
};
use laab_core::model::{Sticker, StickerPack};
use laab_core::service::LaabService;
use serde_json::Value as Json;

use crate::image_cache;
use crate::runtime::TokioBridge;
use crate::theme::Theme;

const RECENT_STICKERS_KEY: &str = "recent_stickers";
const RECENT_EMOJI_KEY: &str = "emoji_recent";
const RECENT_EMOJI_MAX: usize = 35;
const RECENT_PACK_ID: &str = "__recent__";

const BASIC_EMOJI_JSON: &str = include_str!("../../../../desktop/src/lib/basicEmoji.json");

/// Public starter sticker packs shown in the picker when owned packs are not
/// yet synced via `laab-core`.
const STARTER_PACKS: &[(&str, &str)] = &[
    ("11537", "Brown & Cony's Fun"),
    ("11538", "Moon Special"),
    ("11539", "Sally & Friends"),
];

#[derive(Debug, Clone)]
pub struct BasicEmojiCatalog {
    pub product_id: String,
    pub count: u16,
    pub alt_texts: HashMap<String, String>,
}

pub fn basic_emoji_catalog() -> &'static BasicEmojiCatalog {
    static CATALOG: OnceLock<BasicEmojiCatalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let json: Json =
            serde_json::from_str(BASIC_EMOJI_JSON).expect("bundled basicEmoji.json must be valid");
        let product_id = json["productId"]
            .as_str()
            .expect("productId missing")
            .to_string();
        let count = json["count"].as_u64().expect("count missing") as u16;
        let alt_texts = json["altTexts"]
            .as_object()
            .expect("altTexts missing")
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
            .collect();
        BasicEmojiCatalog {
            product_id,
            count,
            alt_texts,
        }
    })
}

pub fn all_emoji_ids() -> Vec<String> {
    let count = basic_emoji_catalog().count;
    (1..=count).map(|i| format!("{i:03}")).collect()
}

pub fn emoji_cdn_url(product_id: &str, emoji_id: &str) -> String {
    format!("https://stickershop.line-scdn.net/sticonshop/v1/sticon/{product_id}/android/{emoji_id}.png")
}

pub fn emoji_pack_tab_url(product_id: &str) -> String {
    format!("https://stickershop.line-scdn.net/sticonshop/v1/sticon/{product_id}/android/tab_on.png")
}

pub fn sticker_cdn_url(sticker_id: &str) -> String {
    format!("https://stickershop.line-scdn.net/stickershop/v1/sticker/{sticker_id}/android/sticker.png")
}

pub fn pack_tab_icon_url(pack_id: &str) -> String {
    format!(
        "https://stickershop.line-scdn.net/stickershop/v1/product/{pack_id}/android/tab_on.png"
    )
}

pub fn product_info_url(pack_id: &str) -> String {
    format!(
        "https://stickershop.line-scdn.net/stickershop/v1/product/{pack_id}/android/productInfo.meta"
    )
}

fn str_of(v: &Json) -> Option<String> {
    match v {
        Json::String(s) if !s.is_empty() => Some(s.clone()),
        Json::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// Parses a LINE `productInfo.meta` JSON document into a [`StickerPack`].
pub fn parse_product_info_meta(
    id: &str,
    fallback_name: &str,
    version: &str,
    meta: &Json,
) -> Option<StickerPack> {
    let name = match &meta["title"] {
        Json::String(s) if !s.trim().is_empty() => s.trim().to_string(),
        Json::Object(t) => ["th", "en", "ja"]
            .iter()
            .find_map(|k| t.get(*k).and_then(Json::as_str).filter(|s| !s.is_empty()))
            .unwrap_or(fallback_name)
            .to_string(),
        _ => fallback_name.to_string(),
    };
    let version = str_of(&meta["version"]).unwrap_or_else(|| version.to_string());
    let stickers: Vec<Sticker> = meta["stickers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            Some(Sticker {
                sticker_id: str_of(&s["id"])?,
                package_id: id.to_string(),
                version: Some(version.clone()),
            })
        })
        .collect();
    if stickers.is_empty() {
        return None;
    }
    Some(StickerPack {
        id: id.to_string(),
        name,
        version: Some(version),
        recent: false,
        stickers,
    })
}

fn demo_stickers_for_pack(pack_id: &str) -> Vec<Sticker> {
    match pack_id {
        "11537" => (52002734..=52002773)
            .map(|id| Sticker {
                sticker_id: id.to_string(),
                package_id: "11537".into(),
                version: Some("1".into()),
            })
            .collect(),
        "11538" => (51626494..=51626533)
            .map(|id| Sticker {
                sticker_id: id.to_string(),
                package_id: "11538".into(),
                version: Some("1".into()),
            })
            .collect(),
        "11539" => (52114110..=52114149)
            .map(|id| Sticker {
                sticker_id: id.to_string(),
                package_id: "11539".into(),
                version: Some("1".into()),
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn load_recent_stickers(service: &LaabService) -> Vec<Sticker> {
    service
        .state
        .store()
        .get_kv(RECENT_STICKERS_KEY)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn load_recent_emoji(service: &LaabService) -> Vec<String> {
    let valid_max = basic_emoji_catalog().count;
    service
        .state
        .store()
        .get_kv(RECENT_EMOJI_KEY)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|id| {
            id.len() == 3
                && id
                    .parse::<u16>()
                    .is_ok_and(|n| n >= 1 && n <= valid_max)
        })
        .take(RECENT_EMOJI_MAX)
        .collect()
}

fn remember_recent_emoji(service: &LaabService, emoji_id: &str) -> Vec<String> {
    let mut next = Vec::with_capacity(RECENT_EMOJI_MAX);
    next.push(emoji_id.to_string());
    for old in load_recent_emoji(service) {
        if old != emoji_id {
            next.push(old);
        }
        if next.len() >= RECENT_EMOJI_MAX {
            break;
        }
    }
    if let Ok(json) = serde_json::to_string(&next) {
        let _ = service.state.store().set_kv(RECENT_EMOJI_KEY, &json);
    }
    next
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StickerPanelMode {
    Stickers,
    Emoji,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EmojiShelf {
    Recent,
    Pack,
}

/// Events emitted by [`StickerPanelView`].
#[derive(Debug, Clone)]
pub enum StickerPanelEvent {
    Close,
    Notice(String),
}

/// Returns whether the currently selected pack is the one being fetched.
fn is_selected_pack_loading(loading_pack_id: Option<&str>, selected_pack_id: Option<&str>) -> bool {
    matches!((loading_pack_id, selected_pack_id), (Some(l), Some(s)) if l == s)
}

/// Applies the result of a `fetch_pack_meta` request without clobbering
/// another pack's active loading state or error message.
fn apply_pack_meta_result(
    packs: &mut [StickerPack],
    selected_pack_id: Option<&str>,
    loading_pack_id: &mut Option<String>,
    pack_error: &mut Option<String>,
    pack_id: &str,
    result: anyhow::Result<StickerPack>,
) {
    if loading_pack_id.as_deref() == Some(pack_id) {
        *loading_pack_id = None;
    }
    let is_selected = selected_pack_id == Some(pack_id);
    match result {
        Ok(loaded) => {
            if let Some(slot) = packs.iter_mut().find(|p| p.id == pack_id) {
                *slot = loaded;
            }
            if is_selected {
                *pack_error = None;
            }
        }
        Err(err) => {
            if is_selected {
                *pack_error = Some(err.to_string());
            }
        }
    }
}

/// Interactive sticker & LINE emoji picker docked above the composer.
pub struct StickerPanelView {
    service: LaabService,
    bridge: TokioBridge,
    chat_id: Option<String>,
    mode: StickerPanelMode,
    packs: Vec<StickerPack>,
    selected_pack_id: Option<String>,
    loading_pack_id: Option<String>,
    pack_error: Option<String>,
    sending_sticker: Option<String>,
    emoji_shelf: EmojiShelf,
    recent_emoji: Vec<String>,
    sending_emoji: Option<String>,
}

impl EventEmitter<StickerPanelEvent> for StickerPanelView {}

impl StickerPanelView {
    pub fn new(service: LaabService, bridge: TokioBridge, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            recent_emoji: load_recent_emoji(&service),
            service,
            bridge,
            chat_id: None,
            mode: StickerPanelMode::Stickers,
            packs: Vec::new(),
            selected_pack_id: None,
            loading_pack_id: None,
            pack_error: None,
            sending_sticker: None,
            emoji_shelf: EmojiShelf::Pack,
            sending_emoji: None,
        };
        this.rebuild_packs(cx);
        this
    }

    pub fn set_chat_id(&mut self, chat_id: Option<String>, cx: &mut Context<Self>) {
        if self.chat_id != chat_id {
            self.chat_id = chat_id;
            cx.notify();
        }
    }

    pub fn reload_recent(&mut self, cx: &mut Context<Self>) {
        let recent = load_recent_stickers(&self.service);
        if let Some(pos) = self.packs.iter().position(|p| p.recent) {
            if recent.is_empty() {
                self.packs.remove(pos);
            } else {
                self.packs[pos].stickers = recent;
            }
        } else if !recent.is_empty() {
            self.packs.insert(
                0,
                StickerPack {
                    id: RECENT_PACK_ID.into(),
                    name: "ล่าสุด".into(),
                    version: None,
                    recent: true,
                    stickers: recent,
                },
            );
        }
        self.recent_emoji = load_recent_emoji(&self.service);
        cx.notify();
    }

    fn rebuild_packs(&mut self, cx: &mut Context<Self>) {
        let mut packs = Vec::new();
        let recent = load_recent_stickers(&self.service);
        if !recent.is_empty() {
            packs.push(StickerPack {
                id: RECENT_PACK_ID.into(),
                name: "ล่าสุด".into(),
                version: None,
                recent: true,
                stickers: recent,
            });
        }
        for &(id, name) in STARTER_PACKS {
            packs.push(StickerPack {
                id: id.into(),
                name: name.into(),
                version: Some("1".into()),
                recent: false,
                stickers: demo_stickers_for_pack(id),
            });
        }
        self.selected_pack_id = packs.first().map(|p| p.id.clone());
        self.packs = packs;
        if let Some(pack_id) = self.selected_pack_id.clone()
            && pack_id != RECENT_PACK_ID
            && !self.service.state.demo
        {
            self.fetch_pack_meta(pack_id, cx);
        }
    }

    fn select_pack(&mut self, pack_id: String, cx: &mut Context<Self>) {
        self.selected_pack_id = Some(pack_id.clone());
        self.pack_error = None;
        let should_fetch = pack_id != RECENT_PACK_ID
            && self
                .packs
                .iter()
                .find(|p| p.id == pack_id)
                .is_some_and(|p| p.stickers.is_empty());
        if should_fetch {
            self.fetch_pack_meta(pack_id, cx);
        }
        cx.notify();
    }

    fn fetch_pack_meta(&mut self, pack_id: String, cx: &mut Context<Self>) {
        let Some(pack) = self.packs.iter().find(|p| p.id == pack_id) else {
            return;
        };
        let fallback_name = pack.name.clone();
        let version = pack.version.clone().unwrap_or_else(|| "1".into());
        self.loading_pack_id = Some(pack_id.clone());
        self.pack_error = None;
        let bridge = self.bridge.clone();
        let pid = pack_id.clone();

        cx.spawn(async move |this, cx| {
            let result = bridge
                .spawn(async move {
                    let url = product_info_url(&pid);
                    let client = reqwest::Client::builder()
                        .timeout(std::time::Duration::from_secs(10))
                        .build()?;
                    let res = client.get(&url).send().await?.error_for_status()?;
                    let meta: Json = res.json().await?;
                    parse_product_info_meta(&pid, &fallback_name, &version, &meta)
                        .ok_or_else(|| anyhow::anyhow!("ไม่พบสติกเกอร์ในชุดนี้"))
                })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);

            let _ = this.update(cx, |view, cx| {
                apply_pack_meta_result(
                    &mut view.packs,
                    view.selected_pack_id.as_deref(),
                    &mut view.loading_pack_id,
                    &mut view.pack_error,
                    &pack_id,
                    result,
                );
                cx.notify();
            });
        })
        .detach();
    }

    fn send_sticker(&mut self, sticker: Sticker, silent: bool, cx: &mut Context<Self>) {
        let Some(chat_id) = self.chat_id.clone() else {
            return;
        };
        if self.sending_sticker.is_some() {
            return;
        }
        self.sending_sticker = Some(sticker.sticker_id.clone());
        cx.notify();

        let service = self.service.clone();
        let bridge = self.bridge.clone();

        cx.spawn(async move |this, cx| {
            let result = bridge
                .spawn(async move { service.send_sticker(&chat_id, sticker, silent).await })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);

            let _ = this.update(cx, |view, cx| {
                view.sending_sticker = None;
                match result {
                    Ok(()) => {
                        view.reload_recent(cx);
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        let text = if msg == "sticker_not_owned" {
                            "สติกเกอร์นี้ไม่ได้อยู่ในบัญชีของคุณ".to_string()
                        } else {
                            format!("ส่งสติกเกอร์ไม่สำเร็จ: {msg}")
                        };
                        cx.emit(StickerPanelEvent::Notice(text));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn send_emoji(&mut self, emoji_id: String, cx: &mut Context<Self>) {
        let Some(chat_id) = self.chat_id.clone() else {
            return;
        };
        if self.sending_emoji.is_some() {
            return;
        }

        self.sending_emoji = Some(emoji_id.clone());
        cx.notify();

        let service = self.service.clone();
        let bridge = self.bridge.clone();
        let send_emoji_id = emoji_id.clone();

        cx.spawn(async move |this, cx| {
            let send_service = service.clone();
            let result = bridge
                .spawn(async move { send_service.send_emoji(&chat_id, &send_emoji_id).await })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);

            let _ = this.update(cx, |view, cx| {
                view.sending_emoji = None;
                match result {
                    Ok(_) => {
                        view.recent_emoji = remember_recent_emoji(&view.service, &emoji_id);
                    }
                    Err(err) => {
                        cx.emit(StickerPanelEvent::Notice(format!(
                            "ส่งอิโมจิไม่สำเร็จ: {err}"
                        )));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn render_themed(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let tab_bar = self.render_tabs(theme, cx);
        let body = match self.mode {
            StickerPanelMode::Stickers => self.render_stickers(theme, cx),
            StickerPanelMode::Emoji => self.render_emoji(theme, cx),
        };

        div()
            .id("sticker-panel")
            .h(px(288.0))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme.chat)
            .border_t_1()
            .border_color(theme.separator)
            .child(tab_bar)
            .child(body)
            .into_any_element()
    }

    fn render_tabs(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let tab = |id: &'static str, mode: StickerPanelMode, label: &'static str| {
            let active = self.mode == mode;
            div()
                .id(id)
                .h(px(28.0))
                .px(px(12.0))
                .rounded_full()
                .cursor_pointer()
                .flex()
                .items_center()
                .text_size(px(13.0))
                .when(active, |el| {
                    el.bg(theme.field)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.primary)
                })
                .when(!active, |el| {
                    el.text_color(theme.secondary)
                        .hover(|s| s.text_color(theme.primary))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.mode = mode;
                    cx.notify();
                }))
                .child(label)
        };

        div()
            .h(px(40.0))
            .px(px(10.0))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .border_b_1()
            .border_color(theme.separator)
            .child(tab("sticker-tab-stickers", StickerPanelMode::Stickers, "สติกเกอร์"))
            .child(tab("sticker-tab-emoji", StickerPanelMode::Emoji, "อิโมจิ"))
            .child(div().flex_1())
            .child(
                div()
                    .id("sticker-panel-close")
                    .w(px(28.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(16.0))
                    .text_color(theme.secondary)
                    .hover(|s| s.bg(theme.field).text_color(theme.primary))
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(StickerPanelEvent::Close);
                    }))
                    .child("×"),
            )
            .into_any_element()
    }

    fn render_stickers(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let selected_id = self.selected_pack_id.clone();

        let mut shelf = div()
            .id("sticker-pack-shelf")
            .h(px(44.0))
            .px(px(10.0))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .overflow_x_scroll()
            .border_b_1()
            .border_color(theme.separator);

        for pack in &self.packs {
            let pid = pack.id.clone();
            let active = selected_id.as_deref() == Some(pid.as_str());
            let is_recent = pack.recent;
            let icon_img = if is_recent {
                None
            } else {
                let url = pack_tab_icon_url(&pid);
                image_cache::get_remote_url(&url, cx)
            };

            let mut btn = div()
                .id(SharedString::from(format!("sticker-pack-tab-{pid}")))
                .w(px(34.0))
                .h(px(34.0))
                .flex_shrink_0()
                .rounded(px(9.0))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .when(active, |el| el.bg(theme.field).text_color(theme.primary))
                .when(!active, |el| {
                    el.text_color(theme.secondary)
                        .hover(|s| s.bg(theme.row_hover).text_color(theme.primary))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_pack(pid.clone(), cx);
                }));

            if is_recent {
                btn = btn.text_size(px(15.0)).child("◷");
            } else if let Some(rendered) = icon_img {
                btn = btn.child(
                    img(ImageSource::Render(rendered))
                        .w(px(24.0))
                        .h(px(24.0))
                        .object_fit(ObjectFit::Contain),
                );
            } else {
                btn = btn
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(
                        pack.name
                            .chars()
                            .next()
                            .map(|c| c.to_string())
                            .unwrap_or_else(|| "S".into()),
                    );
            }
            shelf = shelf.child(btn);
        }

        let active_pack = selected_id
            .as_deref()
            .and_then(|id| self.packs.iter().find(|p| p.id == id))
            .cloned();

        let content: AnyElement = if is_selected_pack_loading(
            self.loading_pack_id.as_deref(),
            selected_id.as_deref(),
        ) {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.0))
                .text_color(theme.secondary)
                .child("กำลังโหลดสติกเกอร์…")
                .into_any_element()
        } else if let Some(err) = self.pack_error.clone() {
            let retry_id = selected_id.clone();
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .px(px(16.0))
                .text_size(px(12.5))
                .text_color(theme.secondary)
                .child(format!("โหลดสติกเกอร์ชุดนี้ไม่ได้: {err}"))
                .when_some(retry_id, |el, pid| {
                    el.child(
                        div()
                            .id("sticker-pack-retry")
                            .px(px(12.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .bg(theme.field)
                            .cursor_pointer()
                            .text_color(theme.primary)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.fetch_pack_meta(pid.clone(), cx);
                            }))
                            .child("ลองอีกครั้ง"),
                    )
                })
                .into_any_element()
        } else if let Some(pack) = active_pack {
            if pack.stickers.is_empty() {
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(20.0))
                    .text_size(px(12.5))
                    .text_color(theme.secondary)
                    .child("ยังไม่มีสติกเกอร์ในชุดนี้")
                    .into_any_element()
            } else {
                let mut grid = div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(4.0))
                    .p(px(8.0));

                for sticker in pack.stickers {
                    let sid = sticker.sticker_id.clone();
                    let url = sticker_cdn_url(&sid);
                    let rendered = image_cache::get_remote_url(&url, cx);
                    let is_pending = self.sending_sticker.as_deref() == Some(sid.as_str());
                    let sticker_click = sticker.clone();

                    let cell = div()
                        .id(SharedString::from(format!("sticker-cell-{sid}")))
                        .w(px(76.0))
                        .h(px(76.0))
                        .rounded(px(8.0))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(is_pending, |el| el.opacity(0.45))
                        .hover(|s| s.bg(theme.field))
                        .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                            let silent = ev.modifiers().alt;
                            this.send_sticker(sticker_click.clone(), silent, cx);
                        }))
                        .child(if let Some(tex) = rendered {
                            img(ImageSource::Render(tex))
                                .w(px(64.0))
                                .h(px(64.0))
                                .object_fit(ObjectFit::Contain)
                                .into_any_element()
                        } else {
                            div()
                                .w(px(56.0))
                                .h(px(56.0))
                                .rounded(px(10.0))
                                .bg(theme.row_hover)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(10.0))
                                .text_color(theme.secondary)
                                .child(sid.chars().rev().take(4).collect::<String>().chars().rev().collect::<String>())
                                .into_any_element()
                        });

                    grid = grid.child(cell);
                }

                div()
                    .id("sticker-grid-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(grid)
                    .into_any_element()
            }
        } else {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .px(px(20.0))
                .text_size(px(12.5))
                .text_color(theme.secondary)
                .child("ยังไม่มีสติกเกอร์ในบัญชีนี้ ดาวน์โหลดสติกเกอร์ได้จาก LINE บนโทรศัพท์")
                .into_any_element()
        };

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(shelf)
            .child(content)
            .into_any_element()
    }

    fn render_emoji(&mut self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let catalog = basic_emoji_catalog();
        let tab_url = emoji_pack_tab_url(&catalog.product_id);
        let tab_icon = image_cache::get_remote_url(&tab_url, cx);

        let shelf = div()
            .h(px(44.0))
            .px(px(10.0))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .border_b_1()
            .border_color(theme.separator)
            .child(
                div()
                    .id("emoji-shelf-recent")
                    .w(px(34.0))
                    .h(px(34.0))
                    .rounded(px(9.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(15.0))
                    .when(self.emoji_shelf == EmojiShelf::Recent, |el| {
                        el.bg(theme.field).text_color(theme.primary)
                    })
                    .when(self.emoji_shelf != EmojiShelf::Recent, |el| {
                        el.text_color(theme.secondary)
                            .hover(|s| s.bg(theme.row_hover).text_color(theme.primary))
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.emoji_shelf = EmojiShelf::Recent;
                        cx.notify();
                    }))
                    .child("◷"),
            )
            .child(
                div()
                    .id("emoji-shelf-pack")
                    .w(px(34.0))
                    .h(px(34.0))
                    .rounded(px(9.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(self.emoji_shelf == EmojiShelf::Pack, |el| {
                        el.bg(theme.field).text_color(theme.primary)
                    })
                    .when(self.emoji_shelf != EmojiShelf::Pack, |el| {
                        el.text_color(theme.secondary)
                            .hover(|s| s.bg(theme.row_hover).text_color(theme.primary))
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.emoji_shelf = EmojiShelf::Pack;
                        cx.notify();
                    }))
                    .child(if let Some(icon) = tab_icon {
                        img(ImageSource::Render(icon))
                            .w(px(24.0))
                            .h(px(24.0))
                            .object_fit(ObjectFit::Contain)
                            .into_any_element()
                    } else {
                        div()
                            .text_size(px(16.0))
                            .text_color(rgb(0xf5c542))
                            .child("☺")
                            .into_any_element()
                    }),
            );

        let ids: Vec<String> = match self.emoji_shelf {
            EmojiShelf::Recent => self.recent_emoji.clone(),
            EmojiShelf::Pack => all_emoji_ids(),
        };

        let content: AnyElement = if self.emoji_shelf == EmojiShelf::Recent && ids.is_empty() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .px(px(24.0))
                .text_size(px(12.5))
                .text_color(theme.secondary)
                .child("ยังไม่มีอิโมจิล่าสุด ส่งจากชุดอิโมจิเพื่อเก็บไว้ที่นี่")
                .into_any_element()
        } else {
            let mut grid = div()
                .w_full()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(4.0))
                .px(px(10.0))
                .py(px(8.0));

            for id in ids {
                let url = emoji_cdn_url(&catalog.product_id, &id);
                let rendered = image_cache::get_remote_url(&url, cx);
                let is_pending = self.sending_emoji.as_deref() == Some(id.as_str());
                let click_id = id.clone();

                let cell = div()
                    .id(SharedString::from(format!("emoji-cell-{id}")))
                    .w(px(38.0))
                    .h(px(38.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(is_pending, |el| el.opacity(0.45))
                    .hover(|s| s.bg(theme.field))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send_emoji(click_id.clone(), cx);
                    }))
                    .child(if let Some(tex) = rendered {
                        img(ImageSource::Render(tex))
                            .w(px(26.0))
                            .h(px(26.0))
                            .object_fit(ObjectFit::Contain)
                            .into_any_element()
                    } else {
                        div()
                            .text_size(px(10.0))
                            .text_color(theme.secondary)
                            .child(id)
                            .into_any_element()
                    });

                grid = grid.child(cell);
            }

            div()
                .id("emoji-grid-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(grid)
                .into_any_element()
        };

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(shelf)
            .child(content)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bundled_basic_emoji_catalog_has_all_entries() {
        let cat = basic_emoji_catalog();
        assert_eq!(cat.product_id, "670e0cce840a8236ddd4ee4c");
        assert_eq!(cat.count, 211);
        for n in 1..=cat.count {
            let key = format!("{n:03}");
            assert!(cat.alt_texts.contains_key(&key), "missing altText for {key}");
        }
    }

    #[test]
    fn parse_product_info_prefers_thai_then_english_then_japanese() {
        let meta = json!({
            "title": { "th": "น้องแมว", "en": "Cats", "ja": "猫" },
            "version": 7,
            "stickers": [
                { "id": 1001 },
                { "id": "1002" },
            ]
        });
        let pack = parse_product_info_meta("99", "fallback", "1", &meta).unwrap();
        assert_eq!(pack.id, "99");
        assert_eq!(pack.name, "น้องแมว");
        assert_eq!(pack.version.as_deref(), Some("7"));
        assert_eq!(pack.stickers.len(), 2);
        assert_eq!(pack.stickers[0].sticker_id, "1001");
        assert_eq!(pack.stickers[1].sticker_id, "1002");

        let empty = json!({ "title": "Empty", "stickers": [] });
        assert!(parse_product_info_meta("99", "x", "1", &empty).is_none());
    }

    #[test]
    fn cdn_urls_match_line_format() {
        assert_eq!(
            sticker_cdn_url("52002734"),
            "https://stickershop.line-scdn.net/stickershop/v1/sticker/52002734/android/sticker.png"
        );
        assert_eq!(
            pack_tab_icon_url("11537"),
            "https://stickershop.line-scdn.net/stickershop/v1/product/11537/android/tab_on.png"
        );
        assert_eq!(
            emoji_cdn_url("670e0cce840a8236ddd4ee4c", "001"),
            "https://stickershop.line-scdn.net/sticonshop/v1/sticon/670e0cce840a8236ddd4ee4c/android/001.png"
        );
    }

    #[test]
    fn switching_packs_during_fetch_never_sticks_loading_state() {
        let mut packs = vec![
            StickerPack {
                id: "11537".into(),
                name: "Old 11537".into(),
                version: Some("1".into()),
                recent: false,
                stickers: vec![],
            },
            StickerPack {
                id: "11538".into(),
                name: "11538".into(),
                version: Some("1".into()),
                recent: false,
                stickers: vec![],
            },
        ];
        let mut loading_pack_id = Some("11537".to_string());
        let mut pack_error = None;

        // User switches to 11538 while 11537 is still loading.
        let selected = Some("11538");
        assert!(!is_selected_pack_loading(loading_pack_id.as_deref(), selected));
        assert!(is_selected_pack_loading(loading_pack_id.as_deref(), Some("11537")));

        // 11537 finishes in the background while 11538 is selected.
        let loaded = StickerPack {
            id: "11537".into(),
            name: "Loaded 11537".into(),
            version: Some("2".into()),
            recent: false,
            stickers: vec![Sticker {
                sticker_id: "999".into(),
                package_id: "11537".into(),
                version: Some("2".into()),
            }],
        };
        apply_pack_meta_result(
            &mut packs,
            selected,
            &mut loading_pack_id,
            &mut pack_error,
            "11537",
            Ok(loaded),
        );

        assert_eq!(loading_pack_id, None);
        assert_eq!(packs[0].name, "Loaded 11537");
        assert_eq!(packs[0].stickers.len(), 1);
        assert_eq!(pack_error, None);
        assert!(!is_selected_pack_loading(loading_pack_id.as_deref(), Some("11537")));
    }

    #[test]
    fn stale_pack_fetch_does_not_clear_new_packs_loading_or_error() {
        let mut packs = vec![StickerPack {
            id: "11537".into(),
            name: "Old 11537".into(),
            version: Some("1".into()),
            recent: false,
            stickers: vec![],
        }];
        let mut loading_pack_id = Some("11538".to_string());
        let mut pack_error = None;

        apply_pack_meta_result(
            &mut packs,
            Some("11538"),
            &mut loading_pack_id,
            &mut pack_error,
            "11537",
            Err(anyhow::anyhow!("network timeout")),
        );

        assert_eq!(loading_pack_id.as_deref(), Some("11538"));
        assert_eq!(pack_error, None);
    }
}
