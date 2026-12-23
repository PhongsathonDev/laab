//! Root GPUI application shell (Phase 8: LoginView + Rail + ChatList + Virtualized Timeline).

use std::rc::Rc;

use gpui::{
    App, AppContext, Context, Entity, FocusHandle, FontFallbacks, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, Render, StatefulInteractiveElement, Styled, Window, div, px,
};
use laab_core::events::CoreEvent;
use laab_core::model::{Chat, Session};
use laab_core::service::LaabService;

use crate::image_cache;
use crate::runtime::TokioBridge;
use crate::theme::{Theme, ThemeMode};
use crate::views::bookmarks::BookmarksView;
use crate::views::chat_list::ChatListView;
use crate::views::chat_view::{ChatView, ChatViewEvent};
use crate::views::forward_sheet::{ForwardSheetEvent, ForwardSheetView};
use crate::views::group_sheet::{GroupSheetEvent, GroupSheetView};
use crate::views::login::{LoginView, is_authenticated_state};
use crate::views::message_row::{StringCallback, UnitCallback};
use crate::views::profile_sheet::{ProfileSheetEvent, ProfileSheetView, ProfileTarget};
use crate::views::rail::{RailPage, render_rail, render_rail_menu, unread_badge_count};
use crate::views::search_palette::{SearchPaletteEvent, SearchPaletteView};
use crate::win_os::{
    self, DeepLink, SavedWindowState, WinOsCommand, WinOsHandle, hide_window, is_window_visible,
    parse_deep_link, save_close_to_tray, save_window_state, saved_state_from_gpui,
    set_window_dark_mode, show_and_focus_window,
};

/// Default chat list column width, matching `MainLayout.tsx`.
pub const DEFAULT_LIST_WIDTH: f32 = 320.0;
/// Minimum chat list column width, matching `MainLayout.tsx`.
pub const MIN_LIST_WIDTH: f32 = 240.0;
/// Minimum detail (chat) pane width, matching `MainLayout.tsx`.
pub const MIN_DETAIL_WIDTH: f32 = 360.0;

/// Root view switching between [`LoginView`] and the 3-column workspace shell.
pub struct LaabApp {
    pub service: LaabService,
    pub bridge: TokioBridge,
    #[allow(dead_code)]
    pub demo: bool,
    pub session: Session,
    pub theme_mode: ThemeMode,
    pub active_page: RailPage,
    pub total_unread: i64,
    pub rail_menu_open: bool,
    pub cache_bytes: Option<u64>,
    pub status_notice: Option<String>,
    pub last_event: Option<String>,
    pub selected_chat_id: Option<String>,
    selected_chat: Option<Chat>,
    pub close_to_tray: bool,
    pub ready_update: Option<laab_core::updater::DownloadedUpdate>,
    pub checking_update: bool,
    quitting: bool,
    focus_handle: FocusHandle,
    main_hwnd: Option<isize>,
    last_saved_window: Option<SavedWindowState>,
    pending_deep_link: Option<DeepLink>,
    win_os: Option<WinOsHandle>,
    login_view: Entity<LoginView>,
    chat_list_view: Entity<ChatListView>,
    bookmarks_view: Entity<BookmarksView>,
    chat_view: Entity<ChatView>,
    forward_sheet: Entity<ForwardSheetView>,
    profile_sheet: Entity<ProfileSheetView>,
    group_sheet: Entity<GroupSheetView>,
    search_palette: Entity<SearchPaletteView>,
}

impl LaabApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        service: LaabService,
        bridge: TokioBridge,
        demo: bool,
        close_to_tray: bool,
        main_hwnd: Option<isize>,
        saved_window: Option<SavedWindowState>,
        initial_deep_link: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        cx.observe_window_activation(window, |app, window, cx| {
            app.on_window_active_changed(window.is_window_active(), cx);
        })
        .detach();

        cx.observe_window_bounds(window, |app, window, _cx| {
            app.persist_window_bounds(window);
        })
        .detach();

        let session = service.session();
        let total_unread = Self::compute_total_unread(&service);
        let rx = service.subscribe_events();
        let weak = cx.entity().downgrade();

        let (win_os, mut win_os_rx) =
            WinOsHandle::start(demo, main_hwnd.unwrap_or(0), total_unread);
        let weak_os = weak.clone();
        cx.spawn(async move |_, cx| {
            while let Some(cmd) = win_os_rx.recv().await {
                let alive = weak_os
                    .update(cx, |app, cx| {
                        app.handle_win_os_command(cmd, cx);
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();

        let pending_deep_link = initial_deep_link.as_deref().and_then(parse_deep_link);

        let login_view = {
            let s = service.clone();
            let b = bridge.clone();
            let sess = session.clone();
            cx.new(|cx| LoginView::new(s, b, sess, cx))
        };

        let my_mid = session.profile.as_ref().map(|p| p.mid.clone());
        let my_name = session.profile.as_ref().map(|p| p.display_name.clone());
        let weak_for_notice = weak.clone();
        let on_notice: StringCallback =
            Rc::new(move |msg, _window, cx| {
                let _ = weak_for_notice.update(cx, |app, cx| {
                    app.notify_status(msg, cx);
                });
            });
        let chat_view = {
            let s = service.clone();
            let b = bridge.clone();
            let mid = my_mid.clone();
            cx.new(|cx| ChatView::new(s, b, mid, my_name, on_notice, window, cx))
        };
        cx.subscribe_in(&chat_view, window, |app, _, event: &ChatViewEvent, window, cx| match event {
            ChatViewEvent::Notice(msg) => app.notify_status(msg.clone(), cx),
            ChatViewEvent::Forward(msg) => {
                let chat_id = msg.chat_id.clone();
                let msg = msg.clone();
                app.forward_sheet.update(cx, |sheet, cx| {
                    sheet.open(chat_id, msg, window, cx);
                });
                cx.notify();
            }
            ChatViewEvent::OpenAllBookmarks => {
                app.active_page = RailPage::Bookmarks;
                app.bookmarks_view.update(cx, |view, cx| view.reload(cx));
                cx.notify();
            }
            ChatViewEvent::OpenInfo(chat) => {
                app.open_chat_info(chat.clone(), window, cx);
            }
            ChatViewEvent::OpenCalendar(chat) => {
                app.open_calendar(chat.id.clone(), chat.name.clone(), None, cx);
            }
        })
        .detach();

        let forward_sheet = {
            let s = service.clone();
            let b = bridge.clone();
            cx.new(|cx| ForwardSheetView::new(s, b, cx))
        };
        cx.subscribe(&forward_sheet, |app, _, event: &ForwardSheetEvent, cx| match event {
            ForwardSheetEvent::Close => cx.notify(),
            ForwardSheetEvent::Notice(msg) => app.notify_status(msg.clone(), cx),
        })
        .detach();

        let profile_sheet = {
            let s = service.clone();
            let b = bridge.clone();
            cx.new(|cx| ProfileSheetView::new(s, b, cx))
        };
        cx.subscribe_in(
            &profile_sheet,
            window,
            |app, _, event: &ProfileSheetEvent, window, cx| match event {
                ProfileSheetEvent::Close => cx.notify(),
                ProfileSheetEvent::Notice(msg) => app.notify_status(msg.clone(), cx),
                ProfileSheetEvent::OpenChat(mid) => {
                    app.open_chat_by_id(mid, None, window.is_window_active(), cx);
                }
                ProfileSheetEvent::ShareContact { mid, name } => {
                    let mid = mid.clone();
                    let name = name.clone();
                    app.forward_sheet.update(cx, |sheet, cx| {
                        sheet.open_contact(mid, name, window, cx);
                    });
                    cx.notify();
                }
            },
        )
        .detach();

        let group_sheet = {
            let s = service.clone();
            let b = bridge.clone();
            cx.new(|cx| GroupSheetView::new(s, b, cx))
        };
        cx.subscribe_in(
            &group_sheet,
            window,
            |app, _, event: &GroupSheetEvent, window, cx| match event {
                GroupSheetEvent::Close => cx.notify(),
                GroupSheetEvent::Notice(msg) => app.notify_status(msg.clone(), cx),
                GroupSheetEvent::OpenChat(cid) => {
                    app.open_chat_by_id(cid, None, window.is_window_active(), cx);
                }
                GroupSheetEvent::OpenProfile { mid, name, picture } => {
                    let target = ProfileTarget {
                        mid: mid.clone(),
                        name: name.clone(),
                        picture: picture.clone(),
                        via: None,
                    };
                    app.profile_sheet.update(cx, |sheet, cx| {
                        sheet.open(target, window, cx);
                    });
                    cx.notify();
                }
            },
        )
        .detach();

        let search_palette = {
            let s = service.clone();
            let b = bridge.clone();
            cx.new(|cx| SearchPaletteView::new(s, b, cx))
        };
        cx.subscribe_in(
            &search_palette,
            window,
            |app, _, event: &SearchPaletteEvent, window, cx| match event {
                SearchPaletteEvent::Close => {
                    window.focus(&app.focus_handle, cx);
                    cx.notify();
                }
                SearchPaletteEvent::OpenChat {
                    chat_id,
                    message_id,
                } => {
                    app.open_chat_by_id(
                        chat_id,
                        message_id.as_deref(),
                        window.is_window_active(),
                        cx,
                    );
                    window.focus(&app.focus_handle, cx);
                }
            },
        )
        .detach();

        let weak_for_bm_jump = weak.clone();
        let weak_for_bm_notice = weak.clone();
        let bookmarks_view = {
            let s = service.clone();
            cx.new(|_| {
                let mut view = BookmarksView::new(s);
                view.set_on_jump(Rc::new(move |bookmark, window, cx| {
                    let window_active = window.is_window_active();
                    let weak = weak_for_bm_jump.clone();
                    cx.defer(move |cx| {
                        let _ = weak.update(cx, |app, cx| {
                            app.open_chat_by_id(
                                &bookmark.chat_id,
                                Some(&bookmark.message_id),
                                window_active,
                                cx,
                            );
                        });
                    });
                }));
                view.set_on_notice(Rc::new(move |msg, _, cx| {
                    let weak = weak_for_bm_notice.clone();
                    cx.defer(move |cx| {
                        let _ = weak.update(cx, |app, cx| {
                            app.notify_status(msg, cx);
                        });
                    });
                }));
                view
            })
        };

        let weak_for_select = weak.clone();
        let chat_list_view = {
            let s = service.clone();
            let b = bridge.clone();
            cx.new(|cx| {
                let mut view = ChatListView::new(s, b, my_mid, cx);
                view.set_on_select(Rc::new(move |chat, window, cx| {
                    let window_active = window.is_window_active();
                    let weak = weak_for_select.clone();
                    // Defer so ChatListView releases its mutable lease before LaabApp::select_chat
                    // updates chat_list_view (prevents GPUI re-entrant Entity::update panic).
                    cx.defer(move |cx| {
                        let _ = weak.update(cx, |app, cx| {
                            app.select_chat(chat, window_active, cx);
                        });
                    });
                }));
                view
            })
        };

        // Observe inline child entities so async loads and internal state
        // updates repaint the root window without requiring a user click.
        cx.observe(&login_view, |_, _, cx| cx.notify()).detach();
        cx.observe(&chat_view, |_, _, cx| cx.notify()).detach();
        cx.observe(&forward_sheet, |_, _, cx| cx.notify()).detach();
        cx.observe(&profile_sheet, |_, _, cx| cx.notify()).detach();
        cx.observe(&group_sheet, |_, _, cx| cx.notify()).detach();
        cx.observe(&search_palette, |_, _, cx| cx.notify()).detach();
        cx.observe(&bookmarks_view, |_, _, cx| cx.notify()).detach();
        cx.observe(&chat_list_view, |_, _, cx| cx.notify()).detach();

        // Forward core events onto the GPUI foreground executor.
        let bridge_clone = bridge.clone();
        cx.spawn(async move |_, cx| {
            bridge_clone.bridge_events(rx, weak, cx, |app, event, cx| {
                app.handle_core_event(event, cx);
            });
        })
        .detach();

        // Boot the core service on the Tokio runtime.
        let boot_service = service.clone();
        bridge.spawn(async move {
            if let Err(err) = boot_service.boot().await {
                tracing::error!("failed to boot laab-core service: {err:#}");
            }
        });

        if let Some(hwnd) = main_hwnd {
            set_window_dark_mode(hwnd, true);
        }

        Self {
            service,
            bridge,
            demo,
            session,
            theme_mode: ThemeMode::Dark,
            active_page: RailPage::Chats,
            total_unread,
            rail_menu_open: false,
            cache_bytes: None,
            status_notice: None,
            last_event: None,
            selected_chat_id: None,
            selected_chat: None,
            close_to_tray,
            ready_update: None,
            checking_update: false,
            quitting: false,
            focus_handle,
            main_hwnd,
            last_saved_window: saved_window,
            pending_deep_link,
            win_os: Some(win_os),
            login_view,
            chat_list_view,
            bookmarks_view,
            chat_view,
            forward_sheet,
            profile_sheet,
            group_sheet,
            search_palette,
        }
    }

    fn compute_total_unread(service: &LaabService) -> i64 {
        service
            .list_chats()
            .map(|list| list.chats.iter().map(unread_badge_count).sum())
            .unwrap_or(0)
    }

    pub fn open_chat_info(&mut self, chat: Chat, window: &mut Window, cx: &mut Context<Self>) {
        let is_group = chat.kind == "group" || chat.id.starts_with('c') || chat.id.starts_with('r');
        if is_group {
            self.profile_sheet.update(cx, |p, cx| p.close(cx));
            self.group_sheet.update(cx, |g, cx| g.open_members(chat, window, cx));
        } else {
            self.group_sheet.update(cx, |g, cx| g.close(cx));
            let target = ProfileTarget {
                mid: chat.id,
                name: chat.name,
                picture: chat.avatar,
                via: None,
            };
            self.profile_sheet.update(cx, |p, cx| p.open(target, window, cx));
        }
        cx.notify();
    }

    pub fn open_chat_by_id(
        &mut self,
        chat_id: &str,
        message_id: Option<&str>,
        window_active: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(chat) = resolve_chat_for_open(&self.service, chat_id) else {
            self.notify_status("ไม่พบแชทนี้", cx);
            return;
        };
        self.active_page = RailPage::Chats;
        self.select_chat(chat, window_active, cx);
        if let Some(mid) = message_id {
            self.chat_view.update(cx, |view, cx| {
                view.focus_message(mid, cx);
            });
        }
    }

    fn reset_session_ui(&mut self, cx: &mut Context<Self>) {
        self.rail_menu_open = false;
        self.selected_chat_id = None;
        self.selected_chat = None;
        self.active_page = RailPage::Chats;
        self.set_total_unread(0);
        self.cache_bytes = None;
        self.status_notice = None;
        {
            let mut focus = self
                .service
                .state
                .focus
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            focus.chat = None;
        }
        self.chat_list_view.update(cx, |view, cx| {
            view.set_selected_chat(None, cx);
        });
        self.chat_view.update(cx, |view, cx| {
            view.set_chat(None, false, cx);
        });
        self.search_palette.update(cx, |view, cx| {
            view.reset(cx);
        });
        self.forward_sheet.update(cx, |view, cx| {
            view.close(cx);
        });
        self.profile_sheet.update(cx, |view, cx| {
            view.close(cx);
        });
        self.group_sheet.update(cx, |view, cx| {
            view.close(cx);
        });
        self.bookmarks_view.update(cx, |view, cx| {
            view.clear(cx);
        });
        image_cache::clear_global(cx);
    }

    pub fn select_chat(&mut self, chat: Chat, window_active: bool, cx: &mut Context<Self>) {
        self.selected_chat_id = Some(chat.id.clone());
        self.selected_chat = Some(chat.clone());
        self.status_notice = None;
        {
            let mut focus = self
                .service
                .state
                .focus
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            focus.chat = Some(chat.id.clone());
            focus.active = window_active;
        }
        self.chat_list_view.update(cx, |view, cx| {
            view.set_selected_chat(Some(chat.id.clone()), cx);
        });
        self.chat_view.update(cx, |view, cx| {
            view.set_chat(Some(chat), window_active, cx);
        });
        cx.notify();
    }

    pub fn on_window_active_changed(&mut self, active: bool, cx: &mut Context<Self>) {
        {
            let mut focus = self
                .service
                .state
                .focus
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            focus.active = active;
        }
        if active {
            self.chat_view.update(cx, |view, cx| {
                view.mark_active_read(cx);
            });
        }
    }

    pub fn handle_core_event(&mut self, event: CoreEvent, cx: &mut Context<Self>) {
        match event {
            CoreEvent::Session(session) => {
                self.last_event = Some(format!("Session({})", session.state));
                let became_authed = !is_authenticated_state(&self.session.state)
                    && is_authenticated_state(&session.state);
                let my_mid = session.profile.as_ref().map(|p| p.mid.clone());
                let my_name = session.profile.as_ref().map(|p| p.display_name.clone());
                self.session = session.clone();
                if !is_authenticated_state(&session.state) {
                    self.reset_session_ui(cx);
                }
                self.login_view.update(cx, |view, cx| {
                    view.set_session(session, cx);
                });
                self.chat_view.update(cx, |view, cx| {
                    view.set_identity(my_mid.clone(), my_name, cx);
                });
                self.chat_list_view.update(cx, |view, cx| {
                    view.set_my_mid(my_mid);
                    if became_authed {
                        view.reload(cx);
                    }
                });
                if became_authed {
                    self.bookmarks_view.update(cx, |view, cx| {
                        view.reload(cx);
                    });
                    self.set_total_unread(Self::compute_total_unread(&self.service));
                    if let Some(link) = self.pending_deep_link.take() {
                        laab_core::usage::hit(laab_core::usage::Action::OpenedDeepLink);
                        self.open_chat_by_id(&link.chat_id, link.message_id.as_deref(), true, cx);
                    }
                }
            }
            CoreEvent::ChatsChanged => {
                self.last_event = Some("ChatsChanged".into());
                self.set_total_unread(Self::compute_total_unread(&self.service));
                let updated_selected = self.chat_list_view.update(cx, |view, cx| {
                    view.reload(cx);
                    view.selected_chat()
                });
                if self.selected_chat_id.is_some() {
                    self.selected_chat = updated_selected.clone();
                    if let Some(chat) = updated_selected {
                        self.chat_view.update(cx, |view, cx| {
                            view.update_chat_meta(chat.clone(), cx);
                        });
                        self.group_sheet.update(cx, |sheet, cx| {
                            sheet.sync_chat_meta(&chat, cx);
                        });
                    }
                }
            }
            CoreEvent::BookmarksChanged => {
                self.last_event = Some("BookmarksChanged".into());
                self.bookmarks_view.update(cx, |view, cx| view.reload(cx));
                self.chat_view.update(cx, |view, cx| view.on_bookmarks_changed(cx));
            }
            CoreEvent::MessagesChanged { chat_id } => {
                self.last_event = Some(format!("MessagesChanged({chat_id})"));
                self.chat_view.update(cx, |view, cx| {
                    view.on_messages_changed(&chat_id, cx);
                });
            }
            CoreEvent::ReadsChanged { chat_id } => {
                self.last_event = Some(format!("ReadsChanged({chat_id})"));
                self.chat_view.update(cx, |view, cx| {
                    view.on_reads_changed(&chat_id, cx);
                });
            }
            CoreEvent::MembersChanged { chat_id } => {
                self.last_event = Some(format!("MembersChanged({chat_id})"));
                self.chat_view.update(cx, |view, cx| {
                    view.on_members_changed(&chat_id, cx);
                });
            }
            CoreEvent::OpenChat { chat_id, message_id } => {
                self.last_event = Some(format!("OpenChat({chat_id})"));
                self.open_chat_by_id(&chat_id, message_id.as_deref(), true, cx);
            }
        }
    }

    pub fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        self.theme_mode = self.theme_mode.toggled();
        if let Some(hwnd) = self.main_hwnd {
            set_window_dark_mode(hwnd, self.theme_mode == ThemeMode::Dark);
        }
        cx.notify();
    }

    pub fn select_rail_page(&mut self, page: RailPage, cx: &mut Context<Self>) {
        self.active_page = page;
        self.status_notice = None;
        if page == RailPage::Bookmarks {
            self.bookmarks_view.update(cx, |view, cx| view.reload(cx));
        }
        cx.notify();
    }

    pub fn notify_status(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.status_notice = Some(message.into());
        cx.notify();
    }

    /// Opens the global search palette (`Ctrl+K`).
    pub fn open_search_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rail_menu_open = false;
        self.search_palette.update(cx, |p, cx| p.open(window, cx));
        cx.notify();
    }

    pub fn open_calendar(
        &mut self,
        chat_id: String,
        chat_name: String,
        day: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.rail_menu_open = false;
        let payload = crate::views::calendar::CalendarPayload {
            chat_id,
            chat_name,
            day,
            theme_mode: self.theme_mode,
        };
        crate::views::calendar::open_calendar_window(
            self.service.clone(),
            self.bridge.clone(),
            payload,
            cx,
        );
    }

    fn handle_capture_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !is_authenticated_state(&self.session.state) {
            return;
        }
        let mods = &event.keystroke.modifiers;
        let ctrl_or_cmd = (mods.control || mods.platform) && !mods.alt && !mods.shift;
        if !ctrl_or_cmd {
            return;
        }
        match event.keystroke.key.as_str() {
            "k" => {
                window.prevent_default();
                cx.stop_propagation();
                self.rail_menu_open = false;
                self.search_palette.update(cx, |p, cx| p.toggle(window, cx));
                cx.notify();
            }
            "f" => {
                window.prevent_default();
                cx.stop_propagation();
                self.search_palette.update(cx, |p, cx| p.close(cx));
                self.chat_view.update(cx, |view, cx| {
                    view.open_search(window, cx);
                });
                cx.notify();
            }
            _ => {}
        }
    }

    pub fn toggle_rail_menu(&mut self, cx: &mut Context<Self>) {
        self.rail_menu_open = !self.rail_menu_open;
        if self.rail_menu_open {
            let service = self.service.clone();
            let bridge = self.bridge.clone();
            cx.spawn(async move |this, cx| {
                let bytes = bridge
                    .spawn(async move { laab_core::cache::usage(&service.state) })
                    .await
                    .ok();
                let _ = this.update(cx, |app, cx| {
                    app.cache_bytes = bytes;
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub fn close_rail_menu(&mut self, cx: &mut Context<Self>) {
        if self.rail_menu_open {
            self.rail_menu_open = false;
            cx.notify();
        }
    }

    pub fn refresh_chats(&mut self, cx: &mut Context<Self>) {
        self.rail_menu_open = false;
        self.status_notice = Some("กำลังรีเฟรชรายการแชท…".into());
        cx.notify();

        let state = self.service.state.clone();
        let bridge = self.bridge.clone();
        cx.spawn(async move |this, cx| {
            let result = bridge
                .spawn(async move { laab_core::line::refresh_chats(&state, true).await })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                app.status_notice = match result {
                    Ok(()) => Some("รีเฟรชแชทแล้ว".into()),
                    Err(err) => Some(format!("รีเฟรชไม่สำเร็จ: {err}")),
                };
                app.set_total_unread(Self::compute_total_unread(&app.service));
                cx.notify();
            });
        })
        .detach();
    }

    fn set_total_unread(&mut self, unread: i64) {
        self.total_unread = unread;
        if let Some(win_os) = &self.win_os {
            win_os.set_unread(unread);
        }
    }

    pub fn persist_window_bounds(&mut self, window: &Window) {
        let Some(next) = saved_state_from_gpui(window.window_bounds()) else {
            return;
        };
        if self.last_saved_window.as_ref() == Some(&next) {
            return;
        }
        let store = self.service.state.store();
        save_window_state(&store, &next);
        self.last_saved_window = Some(next);
    }

    pub fn handle_window_should_close(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        self.persist_window_bounds(window);
        if self.quitting || !self.close_to_tray {
            if let Some(mut win_os) = self.win_os.take() {
                win_os.shutdown();
            }
            laab_core::cache::clear_open_copies();
            return true;
        }
        if let Some(hwnd) = self.main_hwnd {
            hide_window(hwnd);
            self.on_window_active_changed(false, cx);
            return false;
        }
        true
    }

    pub fn handle_win_os_command(&mut self, cmd: WinOsCommand, cx: &mut Context<Self>) {
        match cmd {
            WinOsCommand::Show => {
                if let Some(hwnd) = self.main_hwnd {
                    show_and_focus_window(hwnd);
                }
                self.on_window_active_changed(true, cx);
            }
            WinOsCommand::ToggleShowHide => {
                if let Some(hwnd) = self.main_hwnd {
                    if is_window_visible(hwnd) {
                        hide_window(hwnd);
                        self.on_window_active_changed(false, cx);
                    } else {
                        show_and_focus_window(hwnd);
                        self.on_window_active_changed(true, cx);
                    }
                }
            }
            WinOsCommand::OpenDeepLink(raw) => {
                if let Some(hwnd) = self.main_hwnd {
                    show_and_focus_window(hwnd);
                }
                if let Some(link) = win_os::parse_deep_link(&raw) {
                    laab_core::usage::hit(laab_core::usage::Action::OpenedDeepLink);
                    if is_authenticated_state(&self.session.state) {
                        self.open_chat_by_id(&link.chat_id, link.message_id.as_deref(), true, cx);
                    } else {
                        self.pending_deep_link = Some(link);
                    }
                }
                self.on_window_active_changed(true, cx);
            }
            WinOsCommand::Quit => {
                self.request_quit(cx);
            }
        }
    }

    pub fn toggle_close_to_tray(&mut self, cx: &mut Context<Self>) {
        self.close_to_tray = !self.close_to_tray;
        let store = self.service.state.store();
        save_close_to_tray(&store, self.close_to_tray);
        cx.notify();
    }

    pub fn request_quit(&mut self, cx: &mut Context<Self>) {
        self.rail_menu_open = false;
        self.quitting = true;
        if let Some(mut win_os) = self.win_os.take() {
            win_os.shutdown();
        }
        laab_core::cache::clear_open_copies();
        cx.quit();
    }

    pub fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        self.rail_menu_open = false;
        if self.ready_update.is_some() {
            if let Some(u) = &self.ready_update {
                self.status_notice = Some(format!("LAAB {} พร้อมติดตั้งแล้ว", u.version));
            }
            cx.notify();
            return;
        }
        if self.checking_update {
            return;
        }
        if cfg!(debug_assertions) && !self.demo {
            self.status_notice = Some("รุ่นพัฒนาไม่ตรวจหาอัปเดต".into());
            cx.notify();
            return;
        }
        self.checking_update = true;
        self.status_notice = Some("กำลังตรวจหาอัปเดต…".into());
        cx.notify();

        let bridge = self.bridge.clone();
        let current = env!("CARGO_PKG_VERSION").to_string();
        cx.spawn(async move |this, cx| {
            let check_res = bridge
                .spawn({
                    let current = current.clone();
                    async move {
                        laab_core::updater::check_for_update(
                            &current,
                            laab_core::updater::UPDATE_ENDPOINT,
                        )
                        .await
                    }
                })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);

            let info = match check_res {
                Ok(Some(info)) => info,
                Ok(None) => {
                    let _ = this.update(cx, |app, cx| {
                        app.checking_update = false;
                        app.status_notice =
                            Some(format!("LAAB {current} เป็นเวอร์ชันล่าสุดแล้ว"));
                        cx.notify();
                    });
                    return;
                }
                Err(err) => {
                    let _ = this.update(cx, |app, cx| {
                        app.checking_update = false;
                        app.status_notice = Some(format!("ตรวจหาอัปเดตไม่ได้: {err}"));
                        cx.notify();
                    });
                    return;
                }
            };

            let version = info.version.clone();
            let _ = this.update(cx, |app, cx| {
                app.status_notice = Some(format!("กำลังดาวน์โหลด LAAB {version}…"));
                cx.notify();
            });

            let dl_res = bridge
                .spawn(async move {
                    laab_core::updater::download_and_verify(
                        &info,
                        laab_core::updater::UPDATE_PUBKEY,
                    )
                    .await
                })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);

            let _ = this.update(cx, |app, cx| {
                app.checking_update = false;
                match dl_res {
                    Ok(downloaded) => {
                        app.status_notice =
                            Some(format!("LAAB {} พร้อมติดตั้งแล้ว", downloaded.version));
                        app.ready_update = Some(downloaded);
                    }
                    Err(err) => {
                        app.status_notice = Some(format!("ดาวน์โหลดอัปเดตไม่สำเร็จ: {err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn install_update_and_restart(&mut self, cx: &mut Context<Self>) {
        self.rail_menu_open = false;
        let Some(update) = self.ready_update.clone() else {
            return;
        };
        match laab_core::updater::apply_update_and_spawn(&update) {
            Ok(()) => self.request_quit(cx),
            Err(err) => {
                self.status_notice = Some(format!("ติดตั้งอัปเดตไม่สำเร็จ: {err}"));
                cx.notify();
            }
        }
    }

    pub fn clear_cache(&mut self, cx: &mut Context<Self>) {
        self.rail_menu_open = false;
        self.status_notice = Some("กำลังล้าง cache…".into());
        cx.notify();

        let state = self.service.state.clone();
        let bridge = self.bridge.clone();
        cx.spawn(async move |this, cx| {
            let result = bridge
                .spawn(async move { laab_core::cache::clear(&state) })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                match result {
                    Ok(()) => {
                        image_cache::clear_global(cx);
                        app.cache_bytes = Some(0);
                        app.status_notice = Some("ล้าง cache เรียบร้อยแล้ว".into());
                    }
                    Err(err) => {
                        app.status_notice = Some(format!("ล้าง cache ไม่สำเร็จ: {err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn sign_out(&mut self, cx: &mut Context<Self>) {
        self.rail_menu_open = false;
        self.pending_deep_link = None;
        self.status_notice = Some("กำลังออกจากระบบ…".into());
        cx.notify();

        let service = self.service.clone();
        let bridge = self.bridge.clone();
        cx.spawn(async move |this, cx| {
            let result = bridge
                .spawn(async move { service.logout().await })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                if let Err(err) = result {
                    app.status_notice = Some(format!("ออกจากระบบไม่สำเร็จ: {err}"));
                } else {
                    app.status_notice = None;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn theme(&self) -> Theme {
        Theme::for_mode(self.theme_mode)
    }

    fn render_list_pane(
        &self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if self.active_page == RailPage::Bookmarks {
            let bm_el = self
                .bookmarks_view
                .update(cx, |view, cx| view.render_themed(theme, cx));
            return div()
                .id("chat-list-pane")
                .w(px(DEFAULT_LIST_WIDTH))
                .min_w(px(MIN_LIST_WIDTH))
                .h_full()
                .flex_shrink_0()
                .overflow_hidden()
                .bg(theme.list)
                .child(bm_el)
                .into_any_element();
        }

        let list_el = self
            .chat_list_view
            .update(cx, |view, cx| view.render_themed(theme, window, cx).into_any_element());

        div()
            .id("chat-list-pane")
            .w(px(DEFAULT_LIST_WIDTH))
            .min_w(px(MIN_LIST_WIDTH))
            .h_full()
            .flex_shrink_0()
            .overflow_hidden()
            .bg(theme.list)
            .child(list_el)
            .into_any_element()
    }

    fn render_chat_pane(
        &self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let weak_toggle = cx.entity().downgrade();
        let on_toggle_theme: UnitCallback = Rc::new(move |_, cx| {
            let _ = weak_toggle.update(cx, |app, cx| {
                app.toggle_theme(cx);
            });
        });

        let weak_notice = cx.entity().downgrade();
        let on_notice: StringCallback =
            Rc::new(move |msg, _, cx| {
                let _ = weak_notice.update(cx, |app, cx| {
                    app.notify_status(msg, cx);
                });
            });

        self.chat_view.update(cx, |view, cx| {
            view.render_themed(theme, on_toggle_theme, on_notice, window, cx)
        })
    }

    fn render_workspace(
        &self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut workspace = div()
            .relative()
            .size_full()
            .flex()
            .flex_row()
            .overflow_hidden()
            .child(render_rail(
                &self.session,
                self.active_page,
                self.total_unread,
                self.rail_menu_open,
                theme,
                cx,
            ))
            .child(div().w(px(1.0)).h_full().flex_shrink_0().bg(theme.separator))
            .child(self.render_list_pane(theme, window, cx))
            .child(div().w(px(1.0)).h_full().flex_shrink_0().bg(theme.separator))
            .child(self.render_chat_pane(theme, window, cx));

        if let Some(note) = &self.status_notice {
            workspace = workspace.child(
                div()
                    .id("status-notice-toast")
                    .absolute()
                    .bottom(px(18.0))
                    .right(px(20.0))
                    .max_w(px(420.0))
                    .overflow_hidden()
                    .px(px(14.0))
                    .py(px(8.0))
                    .rounded(px(10.0))
                    .bg(theme.popover)
                    .border_1()
                    .border_color(theme.separator)
                    .shadow_md()
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .text_color(theme.primary)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.status_notice = None;
                        cx.notify();
                    }))
                    .child(note.clone()),
            );
        }

        if self.rail_menu_open {
            workspace = workspace.child(render_rail_menu(
                &self.session,
                self.cache_bytes,
                self.close_to_tray,
                self.ready_update.as_ref().map(|u| u.version.as_str()),
                theme,
                cx,
            ));
        }

        if let Some(sheet) = self
            .forward_sheet
            .update(cx, |view, cx| view.render_themed(theme, window, cx))
        {
            workspace = workspace.child(sheet);
        }

        if let Some(sheet) = self
            .profile_sheet
            .update(cx, |view, cx| view.render_themed(theme, window, cx))
        {
            workspace = workspace.child(sheet);
        }

        if let Some(sheet) = self
            .group_sheet
            .update(cx, |view, cx| view.render_themed(theme, window, cx))
        {
            workspace = workspace.child(sheet);
        }

        if let Some(palette) = self
            .search_palette
            .update(cx, |view, cx| view.render_themed(theme, window, cx))
        {
            workspace = workspace.child(palette);
        }

        workspace
    }
}

impl Render for LaabApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme();
        let fallbacks = FontFallbacks::from_fonts(vec!["Leelawadee UI".to_string()]);

        let mut root = div()
            .id("laab-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .overflow_hidden()
            .bg(theme.chat)
            .text_color(theme.primary)
            .font_family("Segoe UI")
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                this.handle_capture_key_down(ev, window, cx);
            }));
        root.text_style().font_fallbacks = Some(fallbacks);

        if is_authenticated_state(&self.session.state) {
            root.child(self.render_workspace(theme, window, cx))
        } else {
            let weak_app = cx.entity().downgrade();
            let login_el = self.login_view.update(cx, |login, cx| {
                login
                    .render_themed(
                        theme,
                        move |_, cx| {
                            let _ = weak_app.update(cx, |app, cx| app.toggle_theme(cx));
                        },
                        window,
                        cx,
                    )
                    .into_any_element()
            });
            root.child(login_el)
        }
    }
}

/// Returns `true` when `id` has the shape of a LINE user mid (`u` + 32 hex chars).
pub fn is_line_user_mid(id: &str) -> bool {
    id.starts_with('u') && id.len() == 33 && id[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

/// Resolves `chat_id` to an existing chat row, or synthesizes a DM chat for a known
/// user/friend (or LINE user mid) that does not yet have a row in `chats`.
pub fn resolve_chat_for_open(service: &LaabService, chat_id: &str) -> Option<Chat> {
    let store = service.state.store();
    if let Ok(Some(chat)) = store.chat(chat_id) {
        return Some(chat);
    }
    if let Ok(Some(user)) = store.user(chat_id) {
        return Some(Chat {
            id: user.mid,
            name: if user.name.is_empty() {
                chat_id.to_string()
            } else {
                user.name
            },
            kind: user.kind,
            picture: user.picture,
            ..Default::default()
        });
    }
    if is_line_user_mid(chat_id) {
        return Some(Chat {
            id: chat_id.to_string(),
            name: chat_id.to_string(),
            kind: "dm".into(),
            ..Default::default()
        });
    }
    None
}

/// Checks whether demo mode is enabled via `--demo` CLI flag or `LAAB_DEMO=1`.
pub fn is_demo_mode(args: impl IntoIterator<Item = String>, env_val: Option<&str>) -> bool {
    if args.into_iter().any(|arg| arg == "--demo") {
        return true;
    }
    matches!(env_val, Some("1") | Some("true") | Some("TRUE"))
}

/// Sets up global GPUI app state and key bindings.
pub fn init(cx: &mut App) {
    crate::components::text_input::init(cx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_mode_detects_flag_and_env() {
        assert!(is_demo_mode(["laab-ui".into(), "--demo".into()], None));
        assert!(is_demo_mode(["laab-ui".into()], Some("1")));
        assert!(is_demo_mode(["laab-ui".into()], Some("true")));
        assert!(!is_demo_mode(["laab-ui".into()], None));
        assert!(!is_demo_mode(["laab-ui".into()], Some("0")));
    }

    #[test]
    fn resolve_chat_for_open_handles_existing_friend_mid_and_unknown() {
        let dir = std::env::temp_dir().join(format!(
            "laab-app-resolve-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let paths = laab_core::paths::Paths { root: dir.clone() };
        for sub in [dir.clone(), paths.avatars(), paths.media(), paths.stickers()] {
            std::fs::create_dir_all(sub).unwrap();
        }
        let service = LaabService::with_paths(paths, true).unwrap();
        {
            let mut store = service.state.store();
            store
                .upsert_users(&[(
                    "u_friend_only".into(),
                    "Friend Only".into(),
                    Some("/f.png".into()),
                    Some("dm".into()),
                )])
                .unwrap();
        }

        // Existing chat resolves directly.
        let existing = resolve_chat_for_open(&service, "c_harvest").unwrap();
        assert_eq!(existing.id, "c_harvest");

        // Friend without a row in `chats` synthesizes a DM chat.
        let friend = resolve_chat_for_open(&service, "u_friend_only").unwrap();
        assert_eq!(friend.id, "u_friend_only");
        assert_eq!(friend.name, "Friend Only");
        assert_eq!(friend.kind, "dm");
        assert_eq!(friend.picture.as_deref(), Some("/f.png"));

        // Valid LINE user mid synthesizes a DM chat even if not cached.
        let valid_mid = "u0123456789abcdef0123456789abcdef";
        assert!(is_line_user_mid(valid_mid));
        let synth = resolve_chat_for_open(&service, valid_mid).unwrap();
        assert_eq!(synth.id, valid_mid);
        assert_eq!(synth.kind, "dm");

        // Unknown non-mid ID returns None.
        assert!(!is_line_user_mid("unknown_chat"));
        assert!(resolve_chat_for_open(&service, "unknown_chat").is_none());

        let _ = std::fs::remove_dir_all(dir);
    }
}
