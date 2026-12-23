//! Chat detail pane combining the chat header (`Avatar`, name, member count,
//! mute/search/info controls) and the virtualized [`TimelineView`].

use std::rc::Rc;

use gpui::{
    AnyElement, AppContext, Context, Entity, EventEmitter, ExternalPaths, FontWeight,
    InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Window,
    div, prelude::FluentBuilder, px, rgb,
};
use laab_core::model::{Chat, Message};
use laab_core::service::LaabService;
use laab_core::store::Bookmark;

use crate::app::MIN_DETAIL_WIDTH;
use crate::components::announcements::{
    Announcement, AnnouncementCallbacks, load_announcements, message_id_from_link,
    render_announcements_bar,
};
use crate::components::avatar::{AvatarProps, render_avatar};
use crate::components::context_menu::{
    ContextMenuItem, ContextMenuState, MenuAction, render_context_menu,
};
use crate::components::icons::{IconName, icon};
use crate::components::in_chat_search::{InChatSearchBar, InChatSearchEvent};
use crate::components::rich_menu::{RichMenuEvent, RichMenuView};
use crate::runtime::TokioBridge;
use crate::theme::Theme;
use crate::views::bookmarks::{BookmarksBarCallbacks, render_bookmarks_bar};
use crate::views::composer::{ComposerEvent, ComposerView};
use crate::views::thread_panel::{ThreadPanelEvent, ThreadPanelView};
use crate::views::login::is_authenticated_state;
use crate::views::message_row::{StringCallback, UnitCallback};
use crate::views::sticker_panel::{StickerPanelEvent, StickerPanelView};
use crate::views::timeline::{TimelineEvent, TimelineView};

fn composer_disabled_for(session_state: &str, chat: Option<&Chat>) -> bool {
    !is_authenticated_state(session_state) || chat.is_some_and(|c| c.invited)
}

fn is_square_chat(chat: &Chat) -> bool {
    chat.kind == "square" || laab_core::line::is_square_chat(&chat.id)
}

fn is_group_chat(chat: &Chat) -> bool {
    chat.kind == "group"
        || is_square_chat(chat)
        || chat.id.starts_with('c')
        || chat.id.starts_with('r')
}

/// Events emitted by [`ChatView`] up to [`crate::app::LaabApp`].
#[derive(Debug, Clone)]
pub enum ChatViewEvent {
    Notice(String),
    Forward(Message),
    OpenAllBookmarks,
    OpenInfo(Chat),
    OpenCalendar(Chat),
}

/// Right-hand chat view holding the header, announcements/bookmarks bars,
/// virtualized timeline, sticker panel, and composer.
pub struct ChatView {
    service: LaabService,
    bridge: TokioBridge,
    chat: Option<Chat>,
    my_mid: Option<String>,
    timeline: Entity<TimelineView>,
    in_chat_search: Entity<InChatSearchBar>,
    composer: Entity<ComposerView>,
    sticker_panel: Entity<StickerPanelView>,
    rich_menu: Entity<RichMenuView>,
    announcements: Vec<Announcement>,
    announcement_dismissed: Option<String>,
    announcements_open: bool,
    announcement_menu: Option<ContextMenuState>,
    chat_bookmarks: Vec<Bookmark>,
    bookmarks_open: bool,
    sticker_open: bool,
    thread_panel: Option<(String, Entity<ThreadPanelView>)>,
}

impl EventEmitter<ChatViewEvent> for ChatView {}

impl ChatView {
    pub fn new(
        service: LaabService,
        bridge: TokioBridge,
        my_mid: Option<String>,
        my_name: Option<String>,
        on_notice: StringCallback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let timeline = {
            let s = service.clone();
            let b = bridge.clone();
            let mid = my_mid.clone();
            cx.new(|cx| TimelineView::new(s, b, mid, my_name, on_notice, cx))
        };
        let in_chat_search = cx.new(InChatSearchBar::new);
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
        let rich_menu = {
            let s = service.clone();
            let b = bridge.clone();
            cx.new(|cx| RichMenuView::new(s, b, cx))
        };
        // Observe inline child entities that do not implement `Render`: calling
        // `cx.notify()` on them after async loads (e.g. rich menu or sticker
        // packs) will not repaint `ChatView` unless observed.
        cx.observe(&rich_menu, |_, _, cx| cx.notify()).detach();
        cx.observe(&timeline, |_, _, cx| cx.notify()).detach();
        cx.observe(&composer, |_, _, cx| cx.notify()).detach();
        cx.observe(&sticker_panel, |_, _, cx| cx.notify()).detach();
        cx.observe(&in_chat_search, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&rich_menu, |_, _, event: &RichMenuEvent, cx| match event {
            RichMenuEvent::Notice(msg) => cx.emit(ChatViewEvent::Notice(msg.clone())),
        })
        .detach();

        cx.subscribe_in(&timeline, window, |this, _, event: &TimelineEvent, window, cx| {
            match event {
                TimelineEvent::Reply {
                    message,
                    sender_name,
                } => {
                    this.composer.update(cx, |c, cx| {
                        c.set_reply_to(Some(message.clone()), Some(sender_name.clone()), cx);
                        c.focus(window, cx);
                    });
                }
                TimelineEvent::OpenThread(msg) => {
                    this.open_thread(msg.clone(), cx);
                }
                TimelineEvent::Forward(msg) => {
                    cx.emit(ChatViewEvent::Forward(msg.clone()));
                }
                TimelineEvent::Notice(msg) => {
                    cx.emit(ChatViewEvent::Notice(msg.clone()));
                }
                TimelineEvent::AnnouncementsChanged => {
                    this.reload_announcements(cx);
                }
            }
        })
        .detach();

        cx.subscribe(&in_chat_search, |this, _, event: &InChatSearchEvent, cx| {
            match event {
                InChatSearchEvent::Changed {
                    query,
                    active_msg_id,
                    focus,
                } => {
                    this.timeline.update(cx, |tl, cx| {
                        tl.set_search_highlight(
                            Some(query.clone()),
                            active_msg_id.clone(),
                            *focus,
                            cx,
                        );
                    });
                }
                InChatSearchEvent::FocusMessage(msg_id) => {
                    let query = this
                        .in_chat_search
                        .read(cx)
                        .active_query()
                        .map(str::to_string);
                    this.timeline.update(cx, |tl, cx| {
                        tl.set_search_highlight(query, Some(msg_id.clone()), true, cx);
                    });
                }
                InChatSearchEvent::Close => {
                    this.timeline.update(cx, |tl, cx| {
                        tl.set_search_highlight(None, None, false, cx);
                    });
                    cx.notify();
                }
            }
        })
        .detach();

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
            in_chat_search,
            composer,
            sticker_panel,
            rich_menu,
            announcements: Vec::new(),
            announcement_dismissed: None,
            announcements_open: false,
            announcement_menu: None,
            chat_bookmarks: Vec::new(),
            bookmarks_open: false,
            sticker_open: false,
            thread_panel: None,
        }
    }

    pub fn set_identity(&mut self, mid: Option<String>, name: Option<String>, cx: &mut Context<Self>) {
        self.my_mid = mid.clone();
        self.timeline.update(cx, |tl, _| {
            tl.set_identity(mid, name);
        });
        let session_state = self.service.session().state;
        let disabled = composer_disabled_for(&session_state, self.chat.as_ref());
        if disabled && self.sticker_open {
            self.sticker_open = false;
        }
        self.composer.update(cx, |c, cx| {
            c.set_disabled(disabled, cx);
            if disabled {
                c.set_sticker_open(false, cx);
            }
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
            self.sticker_open = false;
            self.announcements.clear();
            self.announcement_dismissed = None;
            self.announcements_open = false;
            self.announcement_menu = None;
            self.chat_bookmarks.clear();
            self.bookmarks_open = false;
            self.thread_panel = None;
            let is_group = chat.as_ref().is_some_and(is_group_chat);
            let is_bot = chat.as_ref().is_some_and(|c| c.kind == "bot");
            let session_state = self.service.session().state;
            let disabled = composer_disabled_for(&session_state, chat.as_ref());

            self.timeline.update(cx, |tl, cx| {
                tl.set_chat(chat, cx);
            });
            self.in_chat_search.update(cx, |bar, cx| {
                bar.reset_for_chat(cx);
            });
            self.composer.update(cx, |c, cx| {
                c.set_chat(next_id.clone(), is_group, disabled, None, cx);
                c.set_sticker_open(false, cx);
            });
            self.sticker_panel.update(cx, |sp, cx| {
                sp.set_chat_id(next_id.clone(), cx);
            });
            self.rich_menu.update(cx, |rm, cx| {
                rm.set_chat(next_id.clone(), is_bot, cx);
            });

            if let Some(chat_id) = next_id {
                self.load_bookmarks_local(&chat_id);
                self.load_announcements_async(chat_id.clone(), cx);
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
    fn open_thread(&mut self, root_message: Message, cx: &mut Context<Self>) {
        let Some(chat) = self.chat.clone() else {
            return;
        };
        let chat_id = chat.id.clone();
        let initial_thread_mid = root_message.thread_mid.clone();
        let my_mid = chat
            .my_member_mid
            .clone()
            .or_else(|| self.my_mid.clone())
            .unwrap_or_else(|| "me".into());
        let my_name = self
            .service
            .session()
            .profile
            .map(|p| p.display_name)
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "คุณ".into());
        let service = self.service.clone();
        let bridge = self.bridge.clone();
        let root_id = root_message.id.clone();
        let panel = cx.new(|cx| {
            ThreadPanelView::new(
                service,
                bridge,
                chat_id,
                root_message,
                initial_thread_mid,
                my_mid,
                my_name,
                cx,
            )
        });
        cx.subscribe(&panel, |this, _, ev: &ThreadPanelEvent, cx| match ev {
            ThreadPanelEvent::Close => {
                this.thread_panel = None;
                cx.notify();
            }
            ThreadPanelEvent::Notice(msg) => {
                cx.emit(ChatViewEvent::Notice(msg.clone()));
            }
        })
        .detach();
        self.thread_panel = Some((root_id, panel));
        cx.notify();
    }

    pub fn update_chat_meta(&mut self, chat: Chat, cx: &mut Context<Self>) {
        if self.active_chat_id() == Some(chat.id.as_str()) {
            let session_state = self.service.session().state;
            let disabled = composer_disabled_for(&session_state, Some(&chat));
            if disabled && self.sticker_open {
                self.sticker_open = false;
            }
            self.chat = Some(chat.clone());
            self.timeline.update(cx, |tl, _| {
                tl.update_chat_meta(chat);
            });
            self.composer.update(cx, |c, cx| {
                c.set_disabled(disabled, cx);
                if disabled {
                    c.set_sticker_open(false, cx);
                }
            });
            cx.notify();
        }
    }

    pub fn on_messages_changed(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        self.timeline.update(cx, |tl, cx| {
            tl.reload_messages(chat_id, cx);
        });
        if self.in_chat_search.read(cx).is_open() {
            let msgs = self.timeline.read(cx).messages().to_vec();
            let search = self.in_chat_search.clone();
            // Spawn on AsyncApp (no ChatView lease held) so InChatSearchBar::update_messages
            // can emit InChatSearchEvent::Changed back to ChatView without double-leasing.
            cx.spawn(async move |_, cx| {
                let _ = search.update(cx, |bar, cx| {
                    bar.update_messages(&msgs, cx);
                });
            })
            .detach();
        }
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

    pub fn on_bookmarks_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(chat_id) = self.active_chat_id().map(str::to_string) {
            self.load_bookmarks_local(&chat_id);
        }
        self.timeline.update(cx, |tl, cx| {
            tl.reload_bookmarks(cx);
        });
        cx.notify();
    }

    pub fn focus_message(&mut self, msg_id: &str, cx: &mut Context<Self>) {
        let found = self.timeline.update(cx, |tl, cx| tl.focus_message(msg_id, cx));
        if !found {
            cx.spawn(async move |this, cx| {
                let _ = this.update(cx, |_, cx| {
                    cx.emit(ChatViewEvent::Notice(
                        "ไม่พบข้อความต้นฉบับในรายการที่โหลดแล้ว".into(),
                    ));
                });
            })
            .detach();
        }
    }

    /// Opens the `Ctrl+F` in-chat search bar and focuses its input.
    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.chat.is_none() {
            cx.spawn(async move |this, cx| {
                let _ = this.update(cx, |_, cx| {
                    cx.emit(ChatViewEvent::Notice("กรุณาเลือกแชทก่อนค้นหาข้อความ".into()));
                });
            })
            .detach();
            return;
        }
        let msgs = self.timeline.read(cx).messages().to_vec();
        self.in_chat_search.update(cx, |bar, cx| {
            bar.open(&msgs, window, cx);
        });
        cx.notify();
    }

    /// Closes the in-chat search bar if it is currently open.
    #[allow(dead_code)]
    pub fn close_search(&mut self, cx: &mut Context<Self>) -> bool {
        let open = self.in_chat_search.read(cx).is_open();
        if open {
            let search = self.in_chat_search.clone();
            cx.spawn(async move |_, cx| {
                let _ = search.update(cx, |bar, cx| bar.close(cx));
            })
            .detach();
        }
        open
    }

    fn load_bookmarks_local(&mut self, chat_id: &str) {
        self.chat_bookmarks = self.service.bookmarks(Some(chat_id)).unwrap_or_default();
        if self.chat_bookmarks.is_empty() {
            self.bookmarks_open = false;
        }
    }

    fn reload_announcements(&mut self, cx: &mut Context<Self>) {
        if let Some(chat_id) = self.active_chat_id().map(str::to_string) {
            let key = format!("announcementDismissed:{chat_id}");
            let _ = self.service.state.store().set_kv(&key, "");
            self.announcement_dismissed = None;
            self.load_announcements_async(chat_id, cx);
        }
    }

    fn load_announcements_async(&mut self, chat_id: String, cx: &mut Context<Self>) {
        let key = format!("announcementDismissed:{chat_id}");
        self.announcement_dismissed = self
            .service
            .state
            .store()
            .get_kv(&key)
            .ok()
            .flatten()
            .filter(|s| !s.is_empty());

        let service = self.service.clone();
        let bridge = self.bridge.clone();
        cx.spawn(async move |this, cx| {
            let cid = chat_id.clone();
            let list = bridge
                .spawn(async move { load_announcements(&service, &cid).await })
                .await
                .unwrap_or_default();
            let _ = this.update(cx, |view, cx| {
                if view.active_chat_id() == Some(chat_id.as_str()) {
                    view.announcements = list;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn dismiss_announcement(&mut self, cx: &mut Context<Self>) {
        let Some(chat_id) = self.active_chat_id().map(str::to_string) else {
            return;
        };
        let Some(top) = self.announcements.first() else {
            return;
        };
        let seq = top.seq.clone();
        let key = format!("announcementDismissed:{chat_id}");
        let _ = self.service.state.store().set_kv(&key, &seq);
        self.announcement_dismissed = Some(seq);
        self.announcements_open = false;
        cx.notify();
    }

    fn remove_announcement(&mut self, announcement: Announcement, cx: &mut Context<Self>) {
        let Some(chat_id) = self.active_chat_id().map(str::to_string) else {
            return;
        };
        if self.service.state.demo {
            self.announcements.retain(|a| a.seq != announcement.seq);
            if self.announcements.is_empty() {
                self.announcements_open = false;
            }
            cx.emit(ChatViewEvent::Notice("เลิกประกาศแล้ว (โหมด Demo)".into()));
            cx.notify();
            return;
        }
        let Ok(seq_num) = announcement.seq.parse::<i64>() else {
            return;
        };
        let state = self.service.state.clone();
        let bridge = self.bridge.clone();
        let cid = chat_id.clone();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move {
                    laab_core::actions::remove_announcement(&state, &cid, seq_num).await
                })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                if view.active_chat_id() != Some(chat_id.as_str()) {
                    return;
                }
                match res {
                    Ok(()) => {
                        view.announcements.retain(|a| a.seq != announcement.seq);
                        if view.announcements.is_empty() {
                            view.announcements_open = false;
                        }
                        cx.emit(ChatViewEvent::Notice("เลิกประกาศแล้ว".into()));
                        cx.notify();
                    }
                    Err(err) => {
                        cx.emit(ChatViewEvent::Notice(format!("เลิกประกาศไม่สำเร็จ: {err}")));
                    }
                }
            });
        })
        .detach();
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
        if open {
            self.rich_menu.update(cx, |rm, cx| rm.close(cx));
        }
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
        _on_notice: StringCallback,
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
            .overflow_hidden()
            .px(px(16.0))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .border_b_1()
            .border_color(theme.separator)
            .child(
                div()
                    .id("chat-header-info-trigger")
                    .flex_1()
                    .min_w_0()
                    .py(px(4.0))
                    .pr(px(6.0))
                    .rounded(px(8.0))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .hover(|s| s.bg(theme.subtle_accent()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(chat) = this.chat.clone() {
                            cx.emit(ChatViewEvent::OpenInfo(chat));
                        }
                    }))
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
                    ),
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
                    .hover(|s| s.bg(theme.subtle_accent()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_mute(cx);
                    }))
                    .child(icon(
                        if muted {
                            IconName::BellSlash
                        } else {
                            IconName::Bell
                        },
                        16.0,
                        if muted { theme.badge_red } else { theme.secondary },
                    )),
            )
            .child({
                let search_open = self.in_chat_search.read(cx).is_open();
                div()
                    .id("chat-header-search")
                    .w(px(30.0))
                    .h(px(30.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.bg(theme.subtle_accent()))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_search(window, cx);
                    }))
                    .child(icon(
                        IconName::Search,
                        16.0,
                        if search_open {
                            theme.line_green
                        } else {
                            theme.secondary
                        },
                    ))
            })
            .when(!is_square_chat(&chat), |el| {
                el.child(
                    div()
                        .id("chat-header-calendar")
                        .w(px(30.0))
                        .h(px(30.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|s| s.bg(theme.subtle_accent()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(chat) = this.chat.clone() {
                                cx.emit(ChatViewEvent::OpenCalendar(chat));
                            }
                        }))
                        .child(icon(IconName::Calendar, 16.0, theme.secondary)),
                )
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
                    .hover(|s| s.bg(theme.subtle_accent()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(chat) = this.chat.clone() {
                            cx.emit(ChatViewEvent::OpenInfo(chat));
                        }
                    }))
                    .child(icon(IconName::Info, 16.0, theme.secondary)),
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
            .update(cx, |tl, cx| tl.render_themed(theme, window, cx));

        let weak_ann = cx.entity().downgrade();
        let name_lookup = self.timeline.read(cx);
        let name_for = |mid: &str| name_lookup.resolve_name(mid);
        let announcements_el = render_announcements_bar(
            &self.announcements,
            self.announcement_dismissed.as_deref(),
            self.announcements_open,
            &name_for,
            theme,
            AnnouncementCallbacks {
                on_toggle_open: {
                    let w = weak_ann.clone();
                    Rc::new(move |open, _, cx| {
                        let _ = w.update(cx, |this, cx| {
                            this.announcements_open = open;
                            if open {
                                this.bookmarks_open = false;
                            }
                            cx.notify();
                        });
                    })
                },
                on_dismiss: {
                    let w = weak_ann.clone();
                    Rc::new(move |_, cx| {
                        let _ = w.update(cx, |this, cx| {
                            this.dismiss_announcement(cx);
                        });
                    })
                },
                on_remove: {
                    let w = weak_ann.clone();
                    Rc::new(move |a, _, cx| {
                        let _ = w.update(cx, |this, cx| {
                            this.remove_announcement(a, cx);
                        });
                    })
                },
                on_jump: {
                    let w = weak_ann.clone();
                    Rc::new(move |a, _, cx| {
                        if let Some(link) = a.link {
                            if let Some(msg_id) = message_id_from_link(&link) {
                                let _ = w.update(cx, |this, cx| {
                                    this.announcements_open = false;
                                    this.focus_message(&msg_id, cx);
                                    cx.notify();
                                });
                            } else {
                                crate::liff_window::open_url(&link, None, cx);
                            }
                        }
                    })
                },
                on_context_menu: {
                    let w = weak_ann.clone();
                    Rc::new(move |pos, a, _, cx| {
                        let _ = w.update(cx, |this, cx| {
                            let w_dismiss = w.clone();
                            let w_rm = w.clone();
                            let items = vec![
                                ContextMenuItem::action(
                                    "ไม่แสดงอีก",
                                    Rc::new(move |_, cx| {
                                        let _ = w_dismiss.update(cx, |this, cx| {
                                            this.dismiss_announcement(cx);
                                        });
                                    }),
                                ),
                                ContextMenuItem::danger(
                                    "เลิกประกาศ",
                                    Rc::new(move |_, cx| {
                                        let _ = w_rm.update(cx, |this, cx| {
                                            this.remove_announcement(a.clone(), cx);
                                        });
                                    }),
                                ),
                            ];
                            this.announcement_menu = Some(ContextMenuState::new(pos, items));
                            cx.notify();
                        });
                    })
                },
            },
        );

        let weak_bm = cx.entity().downgrade();
        let bookmarks_el = render_bookmarks_bar(
            &self.chat_bookmarks,
            self.bookmarks_open,
            theme,
            BookmarksBarCallbacks {
                on_toggle_open: {
                    let w = weak_bm.clone();
                    Rc::new(move |open, _, cx| {
                        let _ = w.update(cx, |this, cx| {
                            this.bookmarks_open = open;
                            if open {
                                this.announcements_open = false;
                            }
                            cx.notify();
                        });
                    })
                },
                on_jump: {
                    let w = weak_bm.clone();
                    Rc::new(move |b, _, cx| {
                        let _ = w.update(cx, |this, cx| {
                            this.bookmarks_open = false;
                            this.focus_message(&b.message_id, cx);
                            cx.notify();
                        });
                    })
                },
                on_remove: {
                    let w = weak_bm.clone();
                    Rc::new(move |b, _, cx| {
                        let _ = w.update(cx, |this, cx| {
                            let _ = this.service.toggle_bookmark(
                                &b.chat_id,
                                &b.message_id,
                                &b.text,
                                false,
                            );
                            this.on_bookmarks_changed(cx);
                        });
                    })
                },
                on_show_all: {
                    let w = weak_bm;
                    Rc::new(move |_, cx| {
                        let _ = w.update(cx, |this, cx| {
                            this.bookmarks_open = false;
                            cx.emit(ChatViewEvent::OpenAllBookmarks);
                            cx.notify();
                        });
                    })
                },
            },
        );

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

        if let Some(ann) = announcements_el {
            pane = pane.child(ann);
        }
        if let Some(bm) = bookmarks_el {
            pane = pane.child(bm);
        }
        if let Some(search_bar) = self
            .in_chat_search
            .update(cx, |bar, cx| bar.render_themed(theme, window, cx))
        {
            pane = pane.child(search_bar);
        }

        let rich_menu_popover = self
            .rich_menu
            .update(cx, |rm, cx| rm.render_popover(theme, window, cx));
        let rich_menu_chip = self
            .rich_menu
            .update(cx, |rm, cx| rm.render_chip(theme, cx));

        pane = pane.child(timeline_el);
        if let Some(sp) = sticker_el {
            pane = pane.child(sp);
        }
        if let Some(pop) = rich_menu_popover {
            pane = pane.child(pop);
        }
        if let Some(chip) = rich_menu_chip {
            pane = pane.child(
                div()
                    .w_full()
                    .px(px(12.0))
                    .pt(px(4.0))
                    .pb(px(2.0))
                    .flex()
                    .flex_row()
                    .justify_end()
                    .child(chip),
            );
        }
        pane = pane.child(composer_el);
        if let Some(menu) = &self.announcement_menu {
            let weak = cx.entity().downgrade();
            let on_dismiss: MenuAction = Rc::new(move |_, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.announcement_menu = None;
                    cx.notify();
                });
            });
            pane = pane.child(render_context_menu(
                "ann-ctx-menu",
                menu,
                theme,
                window.viewport_size(),
                on_dismiss,
            ));
        }
        if let Some((_, ref panel)) = self.thread_panel {
            let panel_el = panel.update(cx, |p, cx| p.render_themed(theme, cx));
            return div()
                .flex_1()
                .min_w(px(MIN_DETAIL_WIDTH))
                .h_full()
                .flex()
                .flex_row()
                .child(pane)
                .child(panel_el)
                .into_any_element();
        }
        pane.into_any_element()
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_chat(invited: bool) -> Chat {
        Chat {
            id: "c1".into(),
            kind: "dm".into(),
            name: "Test".into(),
            invited,
            ..Chat::default()
        }
    }

    #[test]
    fn composer_enabled_for_signed_in_and_demo_sessions() {
        let chat = sample_chat(false);
        assert!(!composer_disabled_for("signed_in", Some(&chat)));
        assert!(!composer_disabled_for("demo", Some(&chat)));
    }

    #[test]
    fn composer_disabled_for_unauthenticated_or_invited_chats() {
        let normal = sample_chat(false);
        let invited = sample_chat(true);
        assert!(composer_disabled_for("starting", Some(&normal)));
        assert!(composer_disabled_for("signed_out", Some(&normal)));
        assert!(composer_disabled_for("logging_in", Some(&normal)));
        assert!(composer_disabled_for("signed_in", Some(&invited)));
        assert!(composer_disabled_for("demo", Some(&invited)));
    }

    #[test]
    fn group_chat_detection_matches_timeline_rules() {
        let dm = Chat {
            id: "u123".into(),
            kind: "dm".into(),
            ..Chat::default()
        };
        let group_by_kind = Chat {
            id: "g_custom".into(),
            kind: "group".into(),
            ..Chat::default()
        };
        let group_by_prefix = Chat {
            id: "c123".into(),
            kind: "dm".into(),
            ..Chat::default()
        };
        let room_by_prefix = Chat {
            id: "r456".into(),
            kind: "dm".into(),
            ..Chat::default()
        };
        assert!(!is_group_chat(&dm));
        assert!(is_group_chat(&group_by_kind));
        assert!(is_group_chat(&group_by_prefix));
        assert!(is_group_chat(&room_by_prefix));
    }
}
