//! Modal sheet for forwarding a message to one or more chats.
//!
//! Mirrors `desktop/src/components/ForwardSheet.tsx`.

use std::collections::HashSet;

use gpui::{
    AnyElement, AppContext, Context, Entity, EventEmitter, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, anchored, deferred, div, hsla, point,
    prelude::FluentBuilder, px, rgb,
};
use laab_core::model::{Chat, Message};
use laab_core::service::LaabService;

use crate::components::avatar::{AvatarProps, render_avatar};
use crate::components::text_input::{TextInput, TextInputEvent};
use crate::runtime::TokioBridge;
use crate::theme::Theme;

/// Events emitted by [`ForwardSheetView`] up to [`crate::app::LaabApp`].
#[derive(Debug, Clone)]
pub enum ForwardSheetEvent {
    Close,
    Notice(String),
}

/// Human-readable description of a forwarded message.
pub fn describe_forward_message(m: &Message) -> String {
    if m.content_type == "FILE"
        && let Some(name) = m.file_name.as_deref().filter(|s| !s.is_empty())
    {
        return name.to_string();
    }
    if m.content_type == "CONTACT" {
        return format!(
            "ผู้ติดต่อ: {}",
            m.metadata.get("displayName").map(String::as_str).unwrap_or("")
        );
    }
    match m.content_type.as_str() {
        "IMAGE" => "รูปภาพ".into(),
        "VIDEO" => "วิดีโอ".into(),
        "AUDIO" => "ข้อความเสียง".into(),
        "STICKER" => "สติกเกอร์".into(),
        "FILE" => "ไฟล์".into(),
        "LOCATION" => "ตำแหน่งที่ตั้ง".into(),
        "FLEX" => m
            .metadata
            .get("ALT_TEXT")
            .cloned()
            .unwrap_or_else(|| "ข้อความ Flex".into()),
        _ => m.text.split_whitespace().collect::<Vec<_>>().join(" "),
    }
}

/// Filters and sorts destination chats by recent activity.
pub fn filter_forward_chats(chats: &[Chat], query: &str) -> Vec<Chat> {
    let q = query.trim().to_lowercase();
    let mut out: Vec<Chat> = chats
        .iter()
        .filter(|c| !c.request)
        .filter(|c| q.is_empty() || c.name.to_lowercase().contains(&q))
        .cloned()
        .collect();
    out.sort_by(|a, b| {
        b.last_activity
            .partial_cmp(&a.last_activity)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

/// Stateful modal view for picking forward destinations.
pub struct ForwardSheetView {
    service: LaabService,
    bridge: TokioBridge,
    source_chat_id: Option<String>,
    message: Option<Message>,
    chats: Vec<Chat>,
    picked: HashSet<String>,
    search_input: Entity<TextInput>,
    sending: bool,
}

impl EventEmitter<ForwardSheetEvent> for ForwardSheetView {}

impl ForwardSheetView {
    pub fn new(service: LaabService, bridge: TokioBridge, cx: &mut Context<Self>) -> Self {
        let search_input = cx.new(|cx| TextInput::new(cx).with_placeholder("ค้นหาแชท"));
        cx.subscribe(&search_input, |_, _, event: &TextInputEvent, cx| {
            if matches!(event, TextInputEvent::Changed(_)) {
                cx.notify();
            }
        })
        .detach();

        Self {
            service,
            bridge,
            source_chat_id: None,
            message: None,
            chats: Vec::new(),
            picked: HashSet::new(),
            search_input,
            sending: false,
        }
    }

    pub fn open(
        &mut self,
        source_chat_id: String,
        message: Message,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.source_chat_id = Some(source_chat_id);
        self.message = Some(message);
        self.picked.clear();
        self.sending = false;
        self.chats = self
            .service
            .list_chats()
            .map(|l| l.chats)
            .unwrap_or_default();
        self.search_input.update(cx, |input, cx| {
            input.clear(window, cx);
        });
        let handle = self.search_input.focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.source_chat_id = None;
        self.message = None;
        self.picked.clear();
        self.sending = false;
        cx.emit(ForwardSheetEvent::Close);
        cx.notify();
    }

    fn toggle_chat(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        if !self.picked.remove(chat_id) {
            self.picked.insert(chat_id.to_string());
        }
        cx.notify();
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        if self.sending || self.picked.is_empty() {
            return;
        }
        let Some(chat_id) = self.source_chat_id.clone() else {
            return;
        };
        let Some(msg) = self.message.clone() else {
            return;
        };
        let targets: Vec<String> = self.picked.iter().cloned().collect();
        let chat_names: Vec<(String, String)> = self
            .chats
            .iter()
            .map(|c| (c.id.clone(), c.name.clone()))
            .collect();
        let name_of = move |id: &str| {
            chat_names
                .iter()
                .find(|(cid, _)| cid == id)
                .map(|(_, n)| n.clone())
                .unwrap_or_else(|| id.to_string())
        };

        self.sending = true;
        cx.notify();

        let service = self.service.clone();
        let bridge = self.bridge.clone();
        let count = targets.len();
        let first_target = targets[0].clone();

        cx.spawn(async move |this, cx| {
            let result = bridge
                .spawn(async move { service.forward(&chat_id, &msg.id, &targets).await })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);

            let _ = this.update(cx, |view, cx| {
                view.sending = false;
                match result {
                    Ok(failed) if failed.is_empty() => {
                        let note = if count > 1 {
                            format!("ส่งไปยัง {count} แชทแล้ว")
                        } else {
                            format!("ส่งไปยัง {} แล้ว", name_of(&first_target))
                        };
                        cx.emit(ForwardSheetEvent::Notice(note));
                        view.close(cx);
                    }
                    Ok(failed) => {
                        let detail: Vec<String> = failed
                            .into_iter()
                            .map(|f| format!("{} ({})", name_of(&f.chat_id), f.error))
                            .collect();
                        cx.emit(ForwardSheetEvent::Notice(format!(
                            "ส่งไม่สำเร็จ: {}",
                            detail.join(", ")
                        )));
                        view.close(cx);
                    }
                    Err(err) => {
                        cx.emit(ForwardSheetEvent::Notice(err.to_string()));
                        view.close(cx);
                    }
                }
            });
        })
        .detach();
    }

    pub fn render_themed(
        &self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let msg = self.message.as_ref()?;
        let desc = describe_forward_message(msg);
        let query = self.search_input.read(cx).text().to_string();
        let shown = filter_forward_chats(&self.chats, &query);
        let picked_count = self.picked.len();
        let sending = self.sending;
        let can_send = picked_count > 0 && !sending;

        let submit_label = if sending {
            "กำลังส่ง…".to_string()
        } else if picked_count > 1 {
            format!("ส่ง ({picked_count})")
        } else {
            "ส่ง".to_string()
        };

        let mut list_el = div()
            .id("forward-sheet-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .py(px(6.0))
            .gap(px(2.0));

        if shown.is_empty() {
            list_el = list_el.child(
                div()
                    .px(px(20.0))
                    .py(px(24.0))
                    .text_size(px(12.5))
                    .text_color(theme.secondary)
                    .child("ไม่พบแชทที่ตรงกับคำค้นหา"),
            );
        } else {
            for (ix, chat) in shown.iter().enumerate() {
                let on = self.picked.contains(&chat.id);
                let cid = chat.id.clone();
                list_el = list_el.child(
                    div()
                        .id(("forward-chat-row", ix))
                        .mx(px(10.0))
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(8.0))
                        .cursor_pointer()
                        .bg(if on {
                            theme.row_selected
                        } else {
                            hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .hover(|s| s.bg(theme.row_hover))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_chat(&cid, cx);
                        }))
                        .child(render_avatar(
                            AvatarProps::new(&chat.id, &chat.name, 32.0),
                            theme,
                            cx,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.0))
                                .text_color(theme.primary)
                                .child(chat.name.clone()),
                        )
                        .child(
                            div()
                                .size(px(20.0))
                                .flex_shrink_0()
                                .rounded_full()
                                .border_1()
                                .border_color(if on {
                                    theme.line_green
                                } else {
                                    theme.secondary
                                })
                                .bg(if on {
                                    theme.line_green
                                } else {
                                    hsla(0.0, 0.0, 0.0, 0.0)
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(rgb(0xffffff))
                                .when(on, |el| el.child("✓")),
                        ),
                );
            }
        }

        let card = div()
            .id("forward-sheet-card")
            .w(px(360.0))
            .h(px(480.0))
            .rounded(px(14.0))
            .bg(theme.popover)
            .border_1()
            .border_color(theme.separator)
            .shadow_lg()
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape" {
                    this.close(cx);
                }
            }))
            .child(
                div()
                    .px(px(18.0))
                    .pt(px(16.0))
                    .pb(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(15.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.primary)
                            .child("ส่งต่อ"),
                    )
                    .child(
                        div()
                            .overflow_hidden()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(theme.secondary)
                            .child(desc),
                    ),
            )
            .child(
                div()
                    .mx(px(18.0))
                    .mb(px(8.0))
                    .px(px(10.0))
                    .h(px(34.0))
                    .rounded(px(8.0))
                    .bg(theme.field)
                    .flex()
                    .items_center()
                    .child(
                        self.search_input.update(cx, |input, cx| {
                            input.render_themed(theme, window, cx).into_any_element()
                        }),
                    ),
            )
            .child(list_el)
            .child(
                div()
                    .px(px(18.0))
                    .py(px(12.0))
                    .border_t_1()
                    .border_color(theme.separator)
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("forward-sheet-cancel")
                            .px(px(14.0))
                            .py(px(7.0))
                            .rounded(px(8.0))
                            .bg(theme.field)
                            .cursor_pointer()
                            .text_size(px(12.5))
                            .text_color(theme.primary)
                            .hover(|s| s.opacity(0.85))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close(cx);
                            }))
                            .child("ยกเลิก"),
                    )
                    .child(
                        div()
                            .id("forward-sheet-send")
                            .px(px(16.0))
                            .py(px(7.0))
                            .rounded(px(8.0))
                            .bg(theme.line_green)
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(0xffffff))
                            .when(!can_send, |el| el.opacity(0.45))
                            .when(can_send, |el| {
                                el.cursor_pointer()
                                    .hover(|s| s.opacity(0.9))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.send(cx);
                                    }))
                            })
                            .child(submit_label),
                    ),
            );

        let viewport = window.viewport_size();
        Some(
            deferred(
                anchored()
                    .position(point(px(0.0), px(0.0)))
                    .child(
                        div()
                            .id("forward-sheet-backdrop")
                            .w(viewport.width)
                            .h(viewport.height)
                            .bg(hsla(0.0, 0.0, 0.0, 0.45))
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                                this.close(cx);
                            }))
                            .child(card),
                    ),
            )
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(id: &str, name: &str, activity: f64, request: bool) -> Chat {
        Chat {
            id: id.into(),
            name: name.into(),
            last_activity: activity,
            request,
            ..Default::default()
        }
    }

    #[test]
    fn filters_and_sorts_forward_chats() {
        let chats = vec![
            chat("1", "Alpha", 10.0, false),
            chat("2", "Beta Team", 30.0, false),
            chat("3", "Spam Req", 50.0, true),
            chat("4", "beta ops", 20.0, false),
        ];
        let all = filter_forward_chats(&chats, "");
        assert_eq!(all.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec!["2", "4", "1"]);
        let beta = filter_forward_chats(&chats, "beta");
        assert_eq!(beta.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec!["2", "4"]);
    }

    #[test]
    fn describes_forwarded_message_kinds() {
        let text = Message {
            content_type: "NONE".into(),
            text: "สวัสดี".into(),
            ..Default::default()
        };
        assert_eq!(describe_forward_message(&text), "สวัสดี");

        let file = Message {
            content_type: "FILE".into(),
            file_name: Some("spec.pdf".into()),
            ..Default::default()
        };
        assert_eq!(describe_forward_message(&file), "spec.pdf");

        let img = Message {
            content_type: "IMAGE".into(),
            ..Default::default()
        };
        assert_eq!(describe_forward_message(&img), "รูปภาพ");

        let multiline = Message {
            content_type: "NONE".into(),
            text: "แถว 1\nแถว 2\r\nแถว 3".into(),
            ..Default::default()
        };
        assert_eq!(describe_forward_message(&multiline), "แถว 1 แถว 2 แถว 3");
    }
}
