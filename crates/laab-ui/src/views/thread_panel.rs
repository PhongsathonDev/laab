//! Side panel for viewing and replying inside an OpenChat (Square) thread.

use std::collections::HashMap;

use gpui::{
    AnyElement, Context, Entity, EventEmitter, FontWeight, SharedString, div, prelude::*, px,
    rgb,
};
use laab_core::events::CoreEvent;
use laab_core::model::{ChatMember, Message};
use laab_core::service::LaabService;

use crate::components::avatar::{AvatarProps, render_avatar};
use crate::components::icons::{IconName, icon};
use crate::components::text_input::{TextInput, TextInputEvent};
use crate::runtime::TokioBridge;
use crate::theme::Theme;
use crate::util::time::clock;

/// Events emitted by [`ThreadPanelView`] up to [`super::chat_view::ChatView`].
#[derive(Debug, Clone)]
pub enum ThreadPanelEvent {
    Close,
    Notice(String),
}

fn message_summary(m: &Message) -> String {
    if m.unsent > 0 {
        return "ยกเลิกข้อความแล้ว".into();
    }
    if !m.text.is_empty() {
        return m.text.clone();
    }
    match m.content_type.as_str() {
        "IMAGE" => "[รูปภาพ]".into(),
        "VIDEO" => "[วิดีโอ]".into(),
        "AUDIO" => "[ข้อความเสียง]".into(),
        "STICKER" => "[สติกเกอร์]".into(),
        "FILE" => m
            .file_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|n| format!("[ไฟล์] {n}"))
            .unwrap_or_else(|| "[ไฟล์]".into()),
        other => format!("[{}]", other.to_lowercase()),
    }
}

/// Right-hand panel displaying replies for a single OpenChat root message.
pub struct ThreadPanelView {
    service: LaabService,
    bridge: TokioBridge,
    chat_id: String,
    root_message: Message,
    thread_mid: Option<String>,
    my_mid: String,
    my_name: String,
    replies: Vec<Message>,
    people: HashMap<String, (String, Option<String>)>,
    members: HashMap<String, String>,
    limit: usize,
    opening: bool,
    open_error: Option<String>,
    sending: bool,
    loading_older: bool,
    has_older: bool,
    input: Entity<TextInput>,
    _events_task: gpui::Task<()>,
}

impl EventEmitter<ThreadPanelEvent> for ThreadPanelView {}

impl ThreadPanelView {
    pub fn new(
        service: LaabService,
        bridge: TokioBridge,
        chat_id: String,
        root_message: Message,
        initial_thread_mid: Option<String>,
        my_mid: String,
        my_name: String,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            let mut ti = TextInput::new(cx);
            ti.set_placeholder("ตอบในเธรด…", cx);
            ti
        });
        cx.subscribe(&input, |this, _, event: &TextInputEvent, cx| {
            if let TextInputEvent::Submit(_) = event {
                this.send_reply(cx);
            }
        })
        .detach();

        let mut rx = service.state.events.subscribe();
        let events_task = cx.spawn(async move |this, cx| {
            loop {
                let ev = match rx.recv().await {
                    Ok(ev) => ev,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                };
                if let CoreEvent::MessagesChanged { chat_id: changed } = ev {
                    let keep = this
                        .update(cx, |view, cx| {
                            if view.thread_mid.as_deref() == Some(changed.as_str()) {
                                view.reload_local(cx);
                            } else if view.chat_id == changed {
                                if let Ok(Some(fresh)) =
                                    view.service.state.store().message(&view.root_message.id)
                                {
                                    view.root_message = fresh;
                                    cx.notify();
                                }
                            }
                        })
                        .is_ok();
                    if !keep {
                        break;
                    }
                }
            }
        });

        let mut view = Self {
            service,
            bridge,
            chat_id,
            root_message,
            thread_mid: initial_thread_mid.clone(),
            my_mid,
            my_name,
            replies: Vec::new(),
            people: HashMap::new(),
            members: HashMap::new(),
            limit: 100,
            opening: true,
            open_error: None,
            sending: false,
            loading_older: false,
            has_older: true,
            input,
            _events_task: events_task,
        };
        view.refresh_names();
        if initial_thread_mid.is_some() {
            view.reload_local(cx);
        }
        view.resolve_and_load(initial_thread_mid, cx);
        view
    }

    fn refresh_names(&mut self) {
        if let Ok(p) = self.service.state.store().people() {
            self.people = p;
        }
        if let Ok(list) = self.service.state.store().members(&self.chat_id) {
            self.members = list
                .into_iter()
                .map(|m: ChatMember| (m.mid, m.name))
                .collect();
        }
    }

    fn name_for(&self, mid: &str) -> String {
        if mid == self.my_mid || mid == "me" {
            self.my_name.clone()
        } else if let Some(n) = self.members.get(mid) {
            n.clone()
        } else if let Some((n, _)) = self.people.get(mid) {
            n.clone()
        } else {
            "สมาชิก".into()
        }
    }

    fn resolve_and_load(&mut self, initial_thread_mid: Option<String>, cx: &mut Context<Self>) {
        let service = self.service.clone();
        let bridge = self.bridge.clone();
        let chat_id = self.chat_id.clone();
        let root_id = self.root_message.id.clone();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move {
                    service
                        .open_thread(&chat_id, &root_id, initial_thread_mid)
                        .await
                })
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                view.opening = false;
                match res {
                    Ok(tid) => {
                        view.thread_mid = Some(tid);
                        view.open_error = None;
                        view.refresh_names();
                        view.reload_local(cx);
                    }
                    Err(e) => {
                        view.open_error = Some(e.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn reload_local(&mut self, cx: &mut Context<Self>) {
        let Some(tid) = self.thread_mid.clone() else {
            return;
        };
        if let Ok(list) = self.service.list_messages(&tid, Some(self.limit)) {
            let last_id = list.last().map(|m| m.id.clone());
            self.replies = list;
            if let Some(mid) = last_id {
                let service = self.service.clone();
                let bridge = self.bridge.clone();
                let cid = self.chat_id.clone();
                cx.spawn(async move |_, _| {
                    let _ = bridge
                        .spawn(async move { service.mark_thread_read(&cid, &tid, &mid).await })
                        .await;
                })
                .detach();
            }
        }
        self.refresh_names();
        cx.notify();
    }

    fn load_older(&mut self, cx: &mut Context<Self>) {
        let Some(tid) = self.thread_mid.clone() else {
            return;
        };
        if self.loading_older || !self.has_older {
            return;
        }
        self.loading_older = true;
        cx.notify();
        let state = self.service.state.clone();
        let bridge = self.bridge.clone();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move { laab_core::line::fetch_older(&state, &tid).await })
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                view.loading_older = false;
                match res {
                    Ok(0) => view.has_older = false,
                    Ok(n) => {
                        view.limit = view.limit.saturating_add(n);
                        view.reload_local(cx);
                    }
                    Err(e) => {
                        cx.emit(ThreadPanelEvent::Notice(format!(
                            "โหลดข้อความเก่าไม่สำเร็จ: {e}"
                        )));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn send_reply(&mut self, cx: &mut Context<Self>) {
        let Some(tid) = self.thread_mid.clone() else {
            return;
        };
        let text = self.input.read(cx).text().trim().to_string();
        if text.is_empty() || self.sending || self.opening {
            return;
        }
        self.sending = true;
        cx.notify();
        let service = self.service.clone();
        let bridge = self.bridge.clone();
        let chat_id = self.chat_id.clone();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move {
                    service
                        .send_thread_text(&chat_id, &tid, &text, Vec::new(), None)
                        .await
                })
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                view.sending = false;
                match res {
                    Ok(_) => {
                        view.input.update(cx, |ti, cx| {
                            ti.clear_silent(cx);
                        });
                        view.reload_local(cx);
                    }
                    Err(e) => {
                        cx.emit(ThreadPanelEvent::Notice(format!(
                            "ส่งข้อความในเธรดไม่สำเร็จ: {e}"
                        )));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn unsend_reply(&mut self, message_id: String, cx: &mut Context<Self>) {
        let service = self.service.clone();
        let bridge = self.bridge.clone();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move { service.unsend(&message_id).await })
                .await
                .map_err(|e| anyhow::anyhow!("{e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                match res {
                    Ok(()) => view.reload_local(cx),
                    Err(e) => cx.emit(ThreadPanelEvent::Notice(e.to_string())),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn render_themed(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let root_sender = if self.root_message.mine {
            self.my_mid.as_str()
        } else {
            self.root_message.sender_id.as_deref().unwrap_or("")
        };
        let root_name = self.name_for(root_sender);
        let root_time = clock(self.root_message.created_time);
        let root_text = message_summary(&self.root_message);

        let mut list = div()
            .id("thread-replies-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(14.0))
            .py(px(12.0))
            .flex()
            .flex_col()
            .gap(px(10.0));

        if self.opening {
            list = list.child(
                div()
                    .py(px(20.0))
                    .flex()
                    .justify_center()
                    .text_size(px(12.5))
                    .text_color(theme.secondary)
                    .child("กำลังโหลดเธรด…"),
            );
        } else if let Some(err) = &self.open_error {
            list = list.child(
                div()
                    .py(px(16.0))
                    .text_size(px(12.5))
                    .text_color(theme.badge_red)
                    .child(format!("เปิดเธรดไม่สำเร็จ: {err}")),
            );
        } else {
            if self.has_older && self.replies.len() >= 20 {
                let label = if self.loading_older {
                    "กำลังโหลด…"
                } else {
                    "โหลดข้อความเก่า"
                };
                list = list.child(
                    div().flex().justify_center().pb(px(4.0)).child(
                        div()
                            .id("thread-load-older")
                            .px(px(12.0))
                            .py(px(4.0))
                            .rounded_full()
                            .bg(theme.field)
                            .cursor_pointer()
                            .text_size(px(11.5))
                            .text_color(theme.secondary)
                            .hover(|s| s.text_color(theme.primary))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.load_older(cx);
                            }))
                            .child(label),
                    ),
                );
            }

            if self.replies.is_empty() {
                list = list.child(
                    div()
                        .py(px(24.0))
                        .flex()
                        .justify_center()
                        .text_size(px(12.5))
                        .text_color(theme.secondary)
                        .child("ยังไม่มีข้อความในเธรดนี้"),
                );
            }

            for m in &self.replies {
                let sender = if m.mine {
                    self.my_mid.as_str()
                } else {
                    m.sender_id.as_deref().unwrap_or("")
                };
                let sender_name = self.name_for(sender);
                let ts = clock(m.created_time);
                let body = message_summary(m);
                let msg_id = m.id.clone();
                let can_unsend = m.mine && m.unsent == 0;
                list = list.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(8.0))
                        .child(render_avatar(
                            AvatarProps::new(sender, &sender_name, 28.0),
                            theme,
                            cx,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.primary)
                                                .child(sender_name),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .text_size(px(10.5))
                                                .text_color(theme.secondary)
                                                .child(ts),
                                        )
                                        .when(can_unsend, |el| {
                                            el.child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "thread-unsend-{msg_id}"
                                                    )))
                                                    .ml_auto()
                                                    .cursor_pointer()
                                                    .text_size(px(10.5))
                                                    .text_color(theme.secondary)
                                                    .hover(|s| s.text_color(theme.badge_red))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.unsend_reply(msg_id.clone(), cx);
                                                    }))
                                                    .child("ยกเลิก"),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .text_color(if m.unsent > 0 {
                                            theme.secondary
                                        } else {
                                            theme.primary
                                        })
                                        .child(body),
                                )
                                .when(!m.reactions.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.secondary)
                                            .child(format!("{} reaction", m.reactions.len())),
                                    )
                                }),
                        ),
                );
            }
        }

        let can_send = self.thread_mid.is_some()
            && !self.opening
            && !self.sending
            && !self.input.read(cx).text().trim().is_empty();

        div()
            .id("thread-panel")
            .w(px(340.0))
            .flex_shrink_0()
            .h_full()
            .border_l_1()
            .border_color(theme.separator)
            .bg(theme.chat)
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(56.0))
                    .px(px(14.0))
                    .border_b_1()
                    .border_color(theme.separator)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.primary)
                            .child("เธรด"),
                    )
                    .child(
                        div()
                            .id("thread-panel-close")
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(theme.row_hover))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(ThreadPanelEvent::Close);
                            }))
                            .child(icon(IconName::Close, 16.0, theme.secondary)),
                    ),
            )
            .child(
                div()
                    .px(px(14.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(theme.separator)
                    .bg(theme.field)
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(8.0))
                    .child(render_avatar(
                        AvatarProps::new(root_sender, &root_name, 30.0),
                        theme,
                        cx,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.primary)
                                            .child(root_name),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(11.0))
                                            .text_color(theme.secondary)
                                            .child(root_time),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme.primary)
                                    .child(root_text),
                            ),
                    ),
            )
            .child(list)
            .child(
                div()
                    .p(px(10.0))
                    .border_t_1()
                    .border_color(theme.separator)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h(px(36.0))
                            .px(px(10.0))
                            .rounded(px(8.0))
                            .bg(theme.field)
                            .flex()
                            .items_center()
                            .child(self.input.clone()),
                    )
                    .child(
                        div()
                            .id("thread-send-btn")
                            .h(px(34.0))
                            .px(px(12.0))
                            .rounded(px(8.0))
                            .bg(theme.line_green)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(0xffffff))
                            .when(!can_send, |el| el.opacity(0.45))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.send_reply(cx);
                            }))
                            .child(if self.sending { "…" } else { "ส่ง" }),
                    ),
            )
            .into_any_element()
    }
}
