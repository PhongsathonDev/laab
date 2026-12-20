//! Chat detail pane combining the chat header (`Avatar`, name, member count,
//! mute/search/info controls) and the virtualized [`TimelineView`].

use gpui::{
    AnyElement, AppContext, Context, Entity, EventEmitter, ExternalPaths, FontWeight,
    InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Window,
    div, prelude::FluentBuilder, px, rgb,
};
use laab_core::model::Chat;
use laab_core::service::LaabService;

use crate::app::MIN_DETAIL_WIDTH;
use crate::components::avatar::{AvatarProps, render_avatar};
use crate::runtime::TokioBridge;
use crate::theme::Theme;
use crate::views::composer::{ComposerEvent, ComposerView};
use crate::views::message_row::{StringCallback, UnitCallback};
use crate::views::sticker_panel::{StickerPanelEvent, StickerPanelView};
use crate::views::timeline::TimelineView;

/// Events emitted by [`ChatView`] up to [`crate::app::LaabApp`].
#[derive(Debug, Clone)]
pub enum ChatViewEvent {
    Notice(String),
}

/// Right-hand chat view holding the header, virtualized timeline, sticker panel, and composer.
pub struct ChatView {
    service: LaabService,
    bridge: TokioBridge,
    chat: Option<Chat>,
    my_mid: Option<String>,
    timeline: Entity<TimelineView>,
    composer: Entity<ComposerView>,
    sticker_panel: Entity<StickerPanelView>,
    sticker_open: bool,
    info_open: bool,
}

impl EventEmitter<ChatViewEvent> for ChatView {}

impl ChatView {
    pub fn new(
        service: LaabService,
        bridge: TokioBridge,
        my_mid: Option<String>,
        my_name: Option<String>,
        on_notice: StringCallback,
        cx: &mut Context<Self>,
    ) -> Self {
        let timeline = {
            let s = service.clone();
            let b = bridge.clone();
            let mid = my_mid.clone();
            cx.new(|cx| TimelineView::new(s, b, mid, my_name, on_notice, cx))
        };
        let composer = {
            let s = service.clone();
            let b = bridge.clone();
            cx.new(|cx| ComposerView::new(s, b, cx))
        };
        let sticker_panel = {
            let s = service.clone();
            let b = bridge.clone();
            cx.new(|cx| StickerPanelView::new(s, b, cx))
        };

        cx.subscribe(&composer, |this, _, event: &ComposerEvent, cx| match event {
            ComposerEvent::ToggleStickers => {
                this.toggle_stickers(cx);
            }
            ComposerEvent::Notice(msg) => {
                cx.emit(ChatViewEvent::Notice(msg.clone()));
            }
        })
        .detach();

        cx.subscribe(&sticker_panel, |this, _, event: &StickerPanelEvent, cx| {
            match event {
                StickerPanelEvent::Close => {
                    this.sticker_open = false;
                    this.composer.update(cx, |c, cx| c.set_sticker_open(false, cx));
                    cx.notify();
                }
                StickerPanelEvent::Notice(msg) => {
                    cx.emit(ChatViewEvent::Notice(msg.clone()));
                }
            }
        })
        .detach();

        Self {
            service,
            bridge,
            chat: None,
            my_mid,
            timeline,
            composer,
            sticker_panel,
            sticker_open: false,
            info_open: false,
        }
    }

    pub fn set_identity(&mut self, mid: Option<String>, name: Option<String>, cx: &mut Context<Self>) {
        self.my_mid = mid.clone();
        self.timeline.update(cx, |tl, _| {
            tl.set_identity(mid, name);
        });
    }

    pub fn active_chat_id(&self) -> Option<&str> {
        self.chat.as_ref().map(|c| c.id.as_str())
    }

    /// Selects a chat, displays its timeline immediately, and calls `open_chat`
    /// (plus `mark_read` when the window is currently active).
    pub fn set_chat(
        &mut self,
        chat: Option<Chat>,
        window_active: bool,
        cx: &mut Context<Self>,
    ) {
        let prev_id = self.chat.as_ref().map(|c| c.id.clone());
        let next_id = chat.as_ref().map(|c| c.id.clone());
        self.chat = chat.clone();

        if prev_id != next_id {
            self.info_open = false;
            self.sticker_open = false;
            let is_group = chat.as_ref().is_some_and(|c| c.kind == "group");
            let session_state = self.service.session().state;
            let disabled = !matches!(session_state.as_str(), "ready" | "demo")
                || chat.as_ref().is_some_and(|c| c.invited);

            self.timeline.update(cx, |tl, cx| {
                tl.set_chat(chat, cx);
            });
            self.composer.update(cx, |c, cx| {
                c.set_chat(next_id.clone(), is_group, disabled, None, cx);
                c.set_sticker_open(false, cx);
            });
            self.sticker_panel.update(cx, |sp, cx| {
                sp.set_chat_id(next_id.clone(), cx);
            });

            if let Some(chat_id) = next_id {
                self.open_and_mark_read(chat_id, window_active, cx);
            }
        } else if let Some(chat) = chat {
            self.timeline.update(cx, |tl, _| {
                tl.update_chat_meta(chat);
            });
        }
        cx.notify();
    }

    /// Updates active chat metadata without resetting the timeline.
    pub fn update_chat_meta(&mut self, chat: Chat, cx: &mut Context<Self>) {
        if self.active_chat_id() == Some(chat.id.as_str()) {
            self.chat = Some(chat.clone());
            self.timeline.update(cx, |tl, _| {
                tl.update_chat_meta(chat);
            });
            cx.notify();
        }
    }

    pub fn on_messages_changed(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        self.timeline.update(cx, |tl, cx| {
            tl.reload_messages(chat_id, cx);
        });
    }

    pub fn on_reads_changed(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        self.timeline.update(cx, |tl, cx| {
            tl.reload_reads(chat_id, cx);
        });
    }

    pub fn on_members_changed(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        self.timeline.update(cx, |tl, cx| {
            tl.reload_members(chat_id, cx);
        });
        cx.notify();
    }

    pub fn mark_active_read(&mut self, cx: &mut Context<Self>) {
        let Some(chat_id) = self.active_chat_id().map(str::to_string) else {
            return;
        };
        let service = self.service.clone();
        self.bridge.spawn(async move {
            if let Err(err) = service.mark_read(&chat_id, false).await {
                tracing::warn!("mark_read failed for {chat_id}: {err:#}");
            }
        });
        let _ = cx;
    }

    fn open_and_mark_read(&self, chat_id: String, window_active: bool, cx: &mut Context<Self>) {
        let service = self.service.clone();
        let bridge = self.bridge.clone();
        let timeline = self.timeline.downgrade();

        cx.spawn(async move |_this, cx| {
            let cid = chat_id.clone();
            let opened = bridge
                .spawn(async move {
                    let res = service.open_chat(&cid).await;
                    if window_active {
                        let _ = service.mark_read(&cid, false).await;
                    }
                    res
                })
                .await
                .ok()
                .and_then(|r| r.ok());

            if let Some(result) = opened {
                let _ = timeline.update(cx, |tl, cx| {
                    tl.set_unread_from(&chat_id, result.unread_from, cx);
                });
            }
        })
        .detach();
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        let Some(chat) = self.chat.clone() else {
            return;
        };
        let next_muted = !chat.muted;
        let service = self.service.clone();
        let bridge = self.bridge.clone();
        let cid = chat.id.clone();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move { service.mute_chat(&cid, next_muted).await })
                .await
                .ok()
                .and_then(|r| r.ok());
            if res.is_some() {
                let _ = this.update(cx, |view, cx| {
                    if let Some(c) = &mut view.chat
                        && c.id == chat.id
                    {
                        c.muted = next_muted;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn is_keep_memo(&self, chat: &Chat) -> bool {
        self.my_mid.as_deref() == Some(chat.id.as_str())
    }

    fn toggle_stickers(&mut self, cx: &mut Context<Self>) {
        self.sticker_open = !self.sticker_open;
        let open = self.sticker_open;
        self.composer.update(cx, |c, cx| {
            c.set_sticker_open(open, cx);
        });
        if open {
            self.sticker_panel.update(cx, |sp, cx| {
                sp.reload_recent(cx);
            });
        }
        cx.notify();
    }

    pub fn render_themed(
        &mut self,
        theme: Theme,
        on_toggle_theme: UnitCallback,
        on_notice: StringCallback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(chat) = self.chat.clone() else {
            return self.render_empty(theme, on_toggle_theme);
        };

        let title = if self.is_keep_memo(&chat) {
            "Keep Memo".to_string()
        } else {
            chat.name.clone()
        };
        let member_count = self.timeline.read(cx).member_count();
        let is_bot = chat.kind == "bot";
        let muted = chat.muted;
        let next_mode_label = theme.mode.toggled().label();

        let header = div()
            .h(px(56.0))
            .px(px(16.0))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .border_b_1()
            .border_color(theme.separator)
            .child(render_avatar(
                AvatarProps::new(&chat.id, &title, 34.0)
                    .verified(is_bot)
                    .keep_memo(self.is_keep_memo(&chat))
                    .badge_border(theme.chat),
                theme,
                cx,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.primary)
                            .child(title.clone()),
                    )
                    .when_some(member_count, |el, count| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(14.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.secondary)
                                .child(format!("({count})")),
                        )
                    }),
            )
            .child(
                div()
                    .id("chat-header-mute")
                    .w(px(30.0))
                    .h(px(30.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.5))
                    .text_color(if muted { theme.badge_red } else { theme.secondary })
                    .hover(|s| s.bg(theme.subtle_accent()).text_color(theme.primary))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_mute(cx);
                    }))
                    .child(if muted { "🔇" } else { "🔔" }),
            )
            .child({
                let notify = on_notice.clone();
                div()
                    .id("chat-header-search")
                    .w(px(30.0))
                    .h(px(30.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(14.0))
                    .text_color(theme.secondary)
                    .hover(|s| s.bg(theme.subtle_accent()).text_color(theme.primary))
                    .on_click(move |_, window, cx| {
                        notify("ค้นหาในห้องแชท (Ctrl+F) จะถูกเพิ่มใน Phase 12".into(), window, cx);
                    })
                    .child("🔍")
            })
            .child(
                div()
                    .id("chat-header-info")
                    .w(px(30.0))
                    .h(px(30.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(14.0))
                    .text_color(if self.info_open {
                        theme.line_green
                    } else {
                        theme.secondary
                    })
                    .hover(|s| s.bg(theme.subtle_accent()).text_color(theme.primary))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.info_open = !this.info_open;
                        cx.notify();
                    }))
                    .child("ⓘ"),
            )
            .child(
                div()
                    .id("theme-toggle-btn")
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(7.0))
                    .bg(theme.line_green)
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(0xffffff))
                    .hover(|s| s.opacity(0.9))
                    .on_click(move |_, window, cx| {
                        on_toggle_theme(window, cx);
                    })
                    .child(next_mode_label),
            );

        let timeline_el = self
            .timeline
            .update(cx, |tl, cx| tl.render_themed(theme, cx));

        let sticker_el = if self.sticker_open {
            Some(
                self.sticker_panel
                    .update(cx, |sp, cx| sp.render_themed(theme, cx)),
            )
        } else {
            None
        };

        let composer_el = self
            .composer
            .update(cx, |c, cx| c.render_themed(theme, window, cx));

        let mut pane = div()
            .id("chat-view-pane")
            .flex_1()
            .min_w(px(MIN_DETAIL_WIDTH))
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme.chat)
            .on_drag_move::<ExternalPaths>(cx.listener(|this, ev: &gpui::DragMoveEvent<ExternalPaths>, _, cx| {
                let count = ev.drag(cx).paths().len();
                this.composer.update(cx, |c, cx| {
                    c.set_dragging_count(Some(count), cx);
                });
            }))
            .on_drop::<ExternalPaths>(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                let owned: Vec<_> = paths.paths().to_vec();
                this.composer.update(cx, |c, cx| {
                    c.stage_dropped_paths(&owned, cx);
                });
            }))
            .child(header);

        if self.info_open {
            let kind_label = match chat.kind.as_str() {
                "group" => "แชทกลุ่ม",
                "bot" => "บัญชีทางการ (OA)",
                _ => "แชทส่วนตัว",
            };
            let members_text = member_count
                .map(|n| format!(" • สมาชิก {n} คน"))
                .unwrap_or_default();
            pane = pane.child(
                div()
                    .px(px(16.0))
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(theme.separator)
                    .bg(theme.row_hover)
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(12.0))
                    .text_color(theme.secondary)
                    .child(format!("{kind_label}{members_text} • ID: {}", chat.id))
                    .child("หน้าต่างข้อมูลโปรไฟล์/กลุ่มเต็มรูปแบบจะมาใน Phase 13"),
            );
        }

        pane = pane.child(timeline_el);
        if let Some(sp) = sticker_el {
            pane = pane.child(sp);
        }
        pane.child(composer_el).into_any_element()
    }

    fn render_empty(&self, theme: Theme, on_toggle_theme: UnitCallback) -> AnyElement {
        let next_mode_label = theme.mode.toggled().label();
        div()
            .id("chat-view-pane")
            .flex_1()
            .min_w(px(MIN_DETAIL_WIDTH))
            .h_full()
            .flex()
            .flex_col()
            .bg(theme.chat)
            .child(
                div()
                    .h(px(56.0))
                    .px(px(20.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.separator)
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.primary)
                            .child("ลาบ — LINE สำหรับ Windows"),
                    )
                    .child(
                        div()
                            .id("theme-toggle-btn")
                            .px(px(12.0))
                            .py(px(5.0))
                            .rounded(px(7.0))
                            .bg(theme.line_green)
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(0xffffff))
                            .hover(|s| s.opacity(0.9))
                            .on_click(move |_, window, cx| {
                                on_toggle_theme(window, cx);
                            })
                            .child(format!("สลับเป็น{next_mode_label}")),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(8.0))
                    .text_color(theme.secondary)
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.primary)
                            .child("เลือกแชทเพื่อเริ่มดูข้อความ"),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .child("คลิกรายการแชททางซ้ายเพื่อเปิด Virtualized Timeline"),
                    ),
            )
            .into_any_element()
    }
}
