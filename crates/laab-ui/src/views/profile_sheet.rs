//! Modal profile card matching `desktop/src/components/ProfileSheet.tsx`.
//!
//! Displays a dark full-bleed cover/blurred-avatar card with the contact's
//! avatar, display name, status message, scam warning for strangers, and
//! actions (`แชท`, `แชร์`, `เพิ่มเพื่อน`, `บล็อก` / `ปลดบล็อก`).

use std::path::PathBuf;

use gpui::{
    AnyElement, Context, EventEmitter, FocusHandle, Focusable, FontWeight, ImageSource,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ObjectFit, ParentElement,
    StatefulInteractiveElement, Styled, StyledImage, Window, anchored, deferred, div, hsla, img,
    point, prelude::FluentBuilder, px, rgb,
};
use laab_core::actions::{FoundVia, add_friend, contact_profile, cover_file, set_blocked};
use laab_core::service::LaabService;

use crate::components::avatar::{AvatarProps, render_avatar};
use crate::image_cache;
use crate::runtime::TokioBridge;
use crate::theme::Theme;

/// Target user to display inside [`ProfileSheetView`].
#[derive(Debug, Clone)]
pub struct ProfileTarget {
    pub mid: String,
    pub name: String,
    pub picture: Option<String>,
    pub via: Option<FoundVia>,
}

/// Loaded profile details shown in the card.
#[derive(Debug, Clone)]
pub struct ProfileCardData {
    #[allow(dead_code)]
    pub mid: String,
    pub name: String,
    #[allow(dead_code)]
    pub picture: Option<String>,
    pub status_message: Option<String>,
    pub cover_path: Option<PathBuf>,
    pub friend: bool,
    pub blocked: bool,
    pub is_self: bool,
}

/// Which action buttons should appear on a profile card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileActionKind {
    Chat,
    Share,
    AddFriend,
    Block,
    Unblock,
}

/// Determines the ordered action buttons for a profile card.
pub fn profile_actions(
    data: &ProfileCardData,
    has_via: bool,
    allow_open_chat: bool,
) -> Vec<ProfileActionKind> {
    if data.is_self {
        return Vec::new();
    }
    if data.blocked {
        return vec![ProfileActionKind::Unblock];
    }
    if data.friend {
        let mut out = Vec::new();
        if allow_open_chat {
            out.push(ProfileActionKind::Chat);
        }
        out.push(ProfileActionKind::Share);
        return out;
    }
    let mut out = Vec::new();
    if has_via {
        out.push(ProfileActionKind::AddFriend);
    }
    out.push(ProfileActionKind::Block);
    out
}

/// Returns `true` when LINE's stranger scam warning should be displayed.
pub fn show_stranger_warning(data: &ProfileCardData) -> bool {
    !data.is_self && !data.friend && !data.blocked
}

/// Events emitted by [`ProfileSheetView`] up to [`crate::app::LaabApp`].
#[derive(Debug, Clone)]
pub enum ProfileSheetEvent {
    Close,
    OpenChat(String),
    ShareContact { mid: String, name: String },
    Notice(String),
}

/// Returns `true` when an async mutation callback still matches the open profile sheet.
fn is_current_profile_sheet(
    current_seq: u64,
    captured_seq: u64,
    target: Option<&ProfileTarget>,
    expected_mid: &str,
) -> bool {
    current_seq == captured_seq && target.is_some_and(|t| t.mid == expected_mid)
}

/// Modal profile card view.
pub struct ProfileSheetView {
    service: LaabService,
    bridge: TokioBridge,
    focus_handle: FocusHandle,
    target: Option<ProfileTarget>,
    data: Option<ProfileCardData>,
    loading: bool,
    busy: bool,
    confirm_block: bool,
    error: Option<String>,
    request_seq: u64,
}

impl EventEmitter<ProfileSheetEvent> for ProfileSheetView {}

impl Focusable for ProfileSheetView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ProfileSheetView {
    pub fn new(service: LaabService, bridge: TokioBridge, cx: &mut Context<Self>) -> Self {
        Self {
            service,
            bridge,
            focus_handle: cx.focus_handle(),
            target: None,
            data: None,
            loading: false,
            busy: false,
            confirm_block: false,
            error: None,
            request_seq: 0,
        }
    }

    #[allow(dead_code)]
    pub fn is_open(&self) -> bool {
        self.target.is_some()
    }

    pub fn open(&mut self, target: ProfileTarget, window: &mut Window, cx: &mut Context<Self>) {
        self.request_seq = self.request_seq.wrapping_add(1);
        let seq = self.request_seq;
        let my_mid = self.service.state.my_mid();
        let is_self = !my_mid.is_empty() && target.mid == my_mid;

        self.target = Some(target.clone());
        self.confirm_block = false;
        self.busy = false;
        self.error = None;
        self.data = None;
        window.focus(&self.focus_handle, cx);

        if is_self {
            let profile = self.service.session().profile;
            self.data = Some(ProfileCardData {
                mid: target.mid,
                name: profile
                    .as_ref()
                    .map(|p| p.display_name.clone())
                    .unwrap_or(target.name),
                picture: profile.and_then(|p| p.picture).or(target.picture),
                status_message: None,
                cover_path: None,
                friend: false,
                blocked: false,
                is_self: true,
            });
            self.loading = false;
            cx.notify();
            return;
        }

        if self.service.state.demo {
            let local = self.load_demo_profile(&target);
            self.data = Some(local);
            self.loading = false;
            cx.notify();
            return;
        }

        self.loading = true;
        cx.notify();

        let state = self.service.state.clone();
        let bridge = self.bridge.clone();
        let mid = target.mid.clone();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move {
                    let card = contact_profile(&state, &mid).await?;
                    let cover_path = match card.cover.as_deref() {
                        Some(obs) => cover_file(&state, obs).await.ok(),
                        None => None,
                    };
                    Ok::<_, anyhow::Error>(ProfileCardData {
                        mid: card.mid,
                        name: card.name,
                        picture: card.picture,
                        status_message: card.status_message,
                        cover_path,
                        friend: card.friend,
                        blocked: card.blocked,
                        is_self: false,
                    })
                })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);

            let _ = this.update(cx, |view, cx| {
                if view.request_seq != seq {
                    return;
                }
                view.loading = false;
                match res {
                    Ok(card) => {
                        view.error = None;
                        view.data = Some(card);
                    }
                    Err(err) => {
                        view.error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.request_seq = self.request_seq.wrapping_add(1);
        self.target = None;
        self.data = None;
        self.loading = false;
        self.busy = false;
        self.confirm_block = false;
        self.error = None;
        cx.emit(ProfileSheetEvent::Close);
        cx.notify();
    }

    fn load_demo_profile(&self, target: &ProfileTarget) -> ProfileCardData {
        let store = self.service.state.store();
        let friends = store.friends().unwrap_or_default();
        let people = store.people().unwrap_or_default();
        let chat = store.chat(&target.mid).ok().flatten();
        let is_friend = friends.iter().any(|f| f.mid == target.mid);
        let name = chat
            .as_ref()
            .map(|c| c.name.clone())
            .or_else(|| people.get(&target.mid).map(|(n, _)| n.clone()))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| target.name.clone());
        let picture = target
            .picture
            .clone()
            .or_else(|| people.get(&target.mid).and_then(|(_, p)| p.clone()));
        let status_message = if target.mid.starts_with('b') {
            Some("บัญชีทางการ (Official Account)".into())
        } else if is_friend {
            Some("พร้อมคุยงานและแชตได้ตลอดเวลา ✨".into())
        } else {
            None
        };
        ProfileCardData {
            mid: target.mid.clone(),
            name,
            picture,
            status_message,
            cover_path: None,
            friend: is_friend || target.mid.starts_with('b'),
            blocked: false,
            is_self: false,
        }
    }

    fn handle_action(&mut self, action: ProfileActionKind, cx: &mut Context<Self>) {
        let Some(target) = self.target.clone() else {
            return;
        };
        let name = self
            .data
            .as_ref()
            .map(|d| d.name.clone())
            .unwrap_or_else(|| target.name.clone());
        match action {
            ProfileActionKind::Chat => {
                let mid = target.mid;
                self.close(cx);
                cx.emit(ProfileSheetEvent::OpenChat(mid));
            }
            ProfileActionKind::Share => {
                let mid = target.mid;
                self.close(cx);
                cx.emit(ProfileSheetEvent::ShareContact { mid, name });
            }
            ProfileActionKind::Block => {
                self.confirm_block = true;
                cx.notify();
            }
            ProfileActionKind::Unblock => {
                self.run_set_blocked(target.mid, false, cx);
            }
            ProfileActionKind::AddFriend => {
                if self.busy {
                    return;
                }
                let Some(via) = target.via else {
                    return;
                };
                if self.service.state.demo {
                    if let Some(d) = &mut self.data {
                        d.friend = true;
                    }
                    cx.emit(ProfileSheetEvent::Notice("เพิ่มเพื่อนแล้ว (โหมด Demo)".into()));
                    cx.notify();
                    return;
                }
                self.busy = true;
                let seq = self.request_seq;
                cx.notify();
                let state = self.service.state.clone();
                let bridge = self.bridge.clone();
                let mid = target.mid;
                let expected_mid = mid.clone();
                cx.spawn(async move |this, cx| {
                    let res = bridge
                        .spawn(async move { add_friend(&state, &mid, via).await })
                        .await
                        .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                        .and_then(|r| r);
                    let _ = this.update(cx, |view, cx| {
                        if !is_current_profile_sheet(
                            view.request_seq,
                            seq,
                            view.target.as_ref(),
                            &expected_mid,
                        ) {
                            return;
                        }
                        view.busy = false;
                        match res {
                            Ok(()) => {
                                if let Some(d) = &mut view.data {
                                    d.friend = true;
                                }
                                cx.emit(ProfileSheetEvent::Notice("เพิ่มเพื่อนแล้ว".into()));
                            }
                            Err(err) => {
                                cx.emit(ProfileSheetEvent::Notice(format!(
                                    "เพิ่มเพื่อนไม่สำเร็จ: {err}"
                                )));
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    fn run_set_blocked(&mut self, mid: String, blocked: bool, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.confirm_block = false;
        if self.service.state.demo {
            if let Some(d) = &mut self.data {
                d.blocked = blocked;
            }
            let msg = if blocked {
                "บล็อกผู้ใช้แล้ว (โหมด Demo)"
            } else {
                "ปลดบล็อกผู้ใช้แล้ว (โหมด Demo)"
            };
            cx.emit(ProfileSheetEvent::Notice(msg.into()));
            cx.notify();
            return;
        }
        self.busy = true;
        let seq = self.request_seq;
        let expected_mid = mid.clone();
        cx.notify();
        let state = self.service.state.clone();
        let bridge = self.bridge.clone();
        cx.spawn(async move |this, cx| {
            let res = bridge
                .spawn(async move { set_blocked(&state, &mid, blocked).await })
                .await
                .map_err(|e| anyhow::anyhow!("task failed: {e}"))
                .and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                if !is_current_profile_sheet(
                    view.request_seq,
                    seq,
                    view.target.as_ref(),
                    &expected_mid,
                ) {
                    return;
                }
                view.busy = false;
                match res {
                    Ok(()) => {
                        if let Some(d) = &mut view.data {
                            d.blocked = blocked;
                        }
                        let msg = if blocked {
                            "บล็อกผู้ใช้แล้ว"
                        } else {
                            "ปลดบล็อกผู้ใช้แล้ว"
                        };
                        cx.emit(ProfileSheetEvent::Notice(msg.into()));
                    }
                    Err(err) => {
                        cx.emit(ProfileSheetEvent::Notice(format!(
                            "ดำเนินการไม่สำเร็จ: {err}"
                        )));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn render_themed(
        &self,
        _theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let target = self.target.as_ref()?;
        let viewport = window.viewport_size();
        let vh: f32 = viewport.height.into();
        let card_h = (vh - 48.0).clamp(360.0, 620.0);

        let name = self
            .data
            .as_ref()
            .map(|d| d.name.clone())
            .unwrap_or_else(|| target.name.clone());
        let status = self
            .data
            .as_ref()
            .and_then(|d| d.status_message.clone());
        let is_self = self.data.as_ref().is_some_and(|d| d.is_self);
        let stranger = self.data.as_ref().is_some_and(show_stranger_warning);
        let actions = self
            .data
            .as_ref()
            .map(|d| profile_actions(d, target.via.is_some(), true))
            .unwrap_or_default();

        let cover_img = self
            .data
            .as_ref()
            .and_then(|d| d.cover_path.as_deref())
            .and_then(|p| image_cache::get_local_file(p, cx))
            .or_else(|| image_cache::get_avatar(&target.mid, cx));

        let mut backdrop = div()
            .absolute()
            .inset_0()
            .overflow_hidden()
            .bg(rgb(0x2a2a2a));
        if let Some(ri) = cover_img {
            backdrop = backdrop.child(
                img(ImageSource::Render(ri))
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .opacity(0.45),
            );
        }
        backdrop = backdrop.child(
            div()
                .absolute()
                .inset_0()
                .bg(hsla(0.0, 0.0, 0.0, 0.42)),
        );

        let mut action_row = div()
            .min_h(px(92.0))
            .px(px(20.0))
            .pb(px(24.0))
            .flex()
            .flex_row()
            .items_start()
            .justify_around();
        if self.loading {
            action_row = action_row.child(
                div()
                    .pt(px(16.0))
                    .text_size(px(12.5))
                    .text_color(hsla(0.0, 0.0, 1.0, 0.78))
                    .child("กำลังโหลดข้อมูล…"),
            );
        } else {
            for (idx, act) in actions.into_iter().enumerate() {
                let (icon, label) = match act {
                    ProfileActionKind::Chat => ("💬", "แชท"),
                    ProfileActionKind::Share => ("↗", "แชร์"),
                    ProfileActionKind::AddFriend => ("➕", "เพิ่มเพื่อน"),
                    ProfileActionKind::Block => ("⊘", "บล็อก"),
                    ProfileActionKind::Unblock => ("↺", "ปลดบล็อก"),
                };
                let busy = self.busy;
                action_row = action_row.child(
                    div()
                        .id(("profile-action", idx))
                        .min_w(px(76.0))
                        .py(px(6.0))
                        .rounded(px(10.0))
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(6.0))
                        .text_color(rgb(0xffffff))
                        .when(busy, |el| el.opacity(0.55))
                        .hover(|s| s.bg(hsla(0.0, 0.0, 1.0, 0.12)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if !this.busy {
                                this.handle_action(act, cx);
                            }
                        }))
                        .child(div().text_size(px(22.0)).child(icon))
                        .child(div().text_size(px(13.0)).child(label)),
                );
            }
        }

        let mut content = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .px(px(28.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(render_avatar(
                        AvatarProps::new(&target.mid, &name, 120.0)
                            .verified(target.mid.starts_with('b')),
                        Theme::dark(),
                        cx,
                    ))
                    .child(
                        div()
                            .mt(px(18.0))
                            .max_w_full()
                            .truncate()
                            .text_size(px(24.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(0xffffff))
                            .child(name.clone()),
                    )
                    .when(is_self, |el| {
                        el.child(
                            div()
                                .mt(px(4.0))
                                .text_size(px(12.5))
                                .text_color(hsla(0.0, 0.0, 1.0, 0.7))
                                .child("(คุณ)"),
                        )
                    })
                    .when_some(status, |el, s| {
                        el.child(
                            div()
                                .mt(px(8.0))
                                .max_w_full()
                                .text_center()
                                .text_size(px(14.0))
                                .text_color(hsla(0.0, 0.0, 1.0, 0.88))
                                .child(s),
                        )
                    })
                    .when_some(self.error.clone(), |el, err| {
                        el.child(
                            div()
                                .mt(px(10.0))
                                .text_size(px(12.0))
                                .text_color(hsla(0.0, 0.0, 1.0, 0.75))
                                .child(err),
                        )
                    }),
            );

        if stranger {
            content = content.child(
                div()
                    .mx(px(24.0))
                    .mb(px(18.0))
                    .px(px(14.0))
                    .py(px(12.0))
                    .rounded(px(12.0))
                    .bg(rgb(0xffffff))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .text_size(px(13.5))
                    .text_color(rgb(0x111111))
                    .child(
                        div()
                            .text_size(px(20.0))
                            .text_color(rgb(0xff334b))
                            .child("⚠"),
                    )
                    .child("โปรดระวังมิจฉาชีพหลอกลวงผ่าน LINE"),
            );
        }

        if self.confirm_block {
            let mid = target.mid.clone();
            content = content.child(
                div()
                    .mx(px(24.0))
                    .mb(px(16.0))
                    .p(px(14.0))
                    .rounded(px(12.0))
                    .bg(hsla(0.0, 0.0, 0.1, 0.92))
                    .border_1()
                    .border_color(hsla(0.0, 0.0, 1.0, 0.16))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(0xffffff))
                            .child(format!("บล็อก {name} หรือไม่?")),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(hsla(0.0, 0.0, 1.0, 0.78))
                            .child("คุณจะไม่ได้รับข้อความจากผู้ใช้นี้ ปลดบล็อกได้จากโปรไฟล์"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("profile-block-cancel")
                                    .px(px(12.0))
                                    .py(px(5.0))
                                    .rounded(px(7.0))
                                    .bg(hsla(0.0, 0.0, 1.0, 0.14))
                                    .cursor_pointer()
                                    .text_size(px(12.5))
                                    .text_color(rgb(0xffffff))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.confirm_block = false;
                                        cx.notify();
                                    }))
                                    .child("ยกเลิก"),
                            )
                            .child(
                                div()
                                    .id("profile-block-confirm")
                                    .px(px(12.0))
                                    .py(px(5.0))
                                    .rounded(px(7.0))
                                    .bg(rgb(0xff334b))
                                    .cursor_pointer()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(0xffffff))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.run_set_blocked(mid.clone(), true, cx);
                                    }))
                                    .child("บล็อก"),
                            ),
                    ),
            );
        } else {
            content = content.child(action_row);
        }

        let card = div()
            .id("profile-sheet-card")
            .relative()
            .w(px(360.0))
            .h(px(card_h))
            .rounded(px(18.0))
            .overflow_hidden()
            .bg(rgb(0x2a2a2a))
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(backdrop)
            .child(
                div()
                    .id("profile-sheet-close")
                    .absolute()
                    .top(px(12.0))
                    .right(px(12.0))
                    .w(px(34.0))
                    .h(px(34.0))
                    .rounded_full()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(20.0))
                    .text_color(hsla(0.0, 0.0, 1.0, 0.85))
                    .hover(|s| s.bg(hsla(0.0, 0.0, 1.0, 0.14)).text_color(rgb(0xffffff)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close(cx);
                    }))
                    .child("×"),
            )
            .child(content);

        let overlay = div()
            .id("profile-sheet-backdrop")
            .track_focus(&self.focus_handle)
            .w(viewport.width)
            .h(viewport.height)
            .bg(hsla(0.0, 0.0, 0.0, 0.55))
            .flex()
            .items_center()
            .justify_center()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.close(cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.close(cx);
                }),
            )
            .child(card);

        Some(deferred(anchored().position(point(px(0.0), px(0.0))).child(overlay)).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(friend: bool, blocked: bool, is_self: bool) -> ProfileCardData {
        ProfileCardData {
            mid: "u1".into(),
            name: "Kanya".into(),
            picture: None,
            status_message: None,
            cover_path: None,
            friend,
            blocked,
            is_self,
        }
    }

    #[test]
    fn actions_match_relationship_state() {
        assert!(profile_actions(&sample(false, false, true), true, true).is_empty());
        assert_eq!(
            profile_actions(&sample(false, true, false), true, true),
            vec![ProfileActionKind::Unblock]
        );
        assert_eq!(
            profile_actions(&sample(true, false, false), false, true),
            vec![ProfileActionKind::Chat, ProfileActionKind::Share]
        );
        assert_eq!(
            profile_actions(&sample(false, false, false), true, true),
            vec![ProfileActionKind::AddFriend, ProfileActionKind::Block]
        );
        assert_eq!(
            profile_actions(&sample(false, false, false), false, true),
            vec![ProfileActionKind::Block]
        );
    }

    #[test]
    fn stranger_warning_only_for_non_friend_non_blocked_others() {
        assert!(show_stranger_warning(&sample(false, false, false)));
        assert!(!show_stranger_warning(&sample(true, false, false)));
        assert!(!show_stranger_warning(&sample(false, true, false)));
        assert!(!show_stranger_warning(&sample(false, false, true)));
    }

    #[test]
    fn profile_sheet_token_rejects_stale_or_mismatched_target() {
        let target = ProfileTarget {
            mid: "u_new".into(),
            name: "New".into(),
            picture: None,
            via: None,
        };
        assert!(is_current_profile_sheet(5, 5, Some(&target), "u_new"));
        assert!(!is_current_profile_sheet(5, 4, Some(&target), "u_new"));
        assert!(!is_current_profile_sheet(5, 5, Some(&target), "u_old"));
        assert!(!is_current_profile_sheet(5, 5, None, "u_new"));
    }
}
