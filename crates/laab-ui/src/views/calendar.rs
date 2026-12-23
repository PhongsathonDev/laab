//! Standalone GPUI calendar window for a chat's LINE Calendar or all calendars.
//!
//! Mirrors `desktop/src/components/CalendarWindow.tsx`: month grid, day agenda,
//! event detail (with RSVP), and create/edit form.

use std::collections::HashMap;

use chrono::{Datelike, Local};
use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, Entity, FontWeight, Global,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, TitlebarOptions, WeakEntity, Window, WindowBounds,
    WindowOptions, div, hsla, prelude::FluentBuilder, px, rgb, size,
};
use laab_core::actions::{AllCalendars, CalendarEvent, CalendarInfo};
use laab_core::service::LaabService;

use crate::components::text_input::TextInput;
use crate::runtime::TokioBridge;
use crate::theme::{Theme, ThemeMode};
use crate::util::calendar::{
    ALL_CALENDARS, DOW_CODES, EventFormState, REMINDER_OPTIONS, THAI_MONTHS, WEEKDAY_LETTERS,
    agenda_times, calendar_name, expand, grid_range, group_by_day, long_day_label, month_grid,
    occurrence_key, parse_day_key, recurrence_label, reminder_label, step_month, time_label,
    today_key,
};

pub const CALENDAR_WIDTH: f32 = 420.0;
pub const CALENDAR_HEIGHT: f32 = 680.0;
pub const CALENDAR_MIN_WIDTH: f32 = 340.0;
pub const CALENDAR_MIN_HEIGHT: f32 = 480.0;

#[derive(Debug, Clone)]
pub struct CalendarPayload {
    /// Chat mid or [`ALL_CALENDARS`].
    pub chat_id: String,
    pub chat_name: String,
    pub day: Option<String>,
    pub theme_mode: ThemeMode,
}

#[derive(Default)]
struct CalendarWindowSlot {
    handle: Option<AnyWindowHandle>,
    view: Option<WeakEntity<CalendarView>>,
}

impl Global for CalendarWindowSlot {}

/// Opens the standalone calendar window, reusing it if one is already open.
pub fn open_calendar_window(
    service: LaabService,
    bridge: TokioBridge,
    payload: CalendarPayload,
    cx: &mut App,
) {
    let existing = cx
        .try_global::<CalendarWindowSlot>()
        .and_then(|slot| Some((slot.handle?, slot.view.clone()?)));
    if let Some((handle, weak_view)) = existing {
        let updated = handle.update(cx, |_, window, cx| {
            let title = window_title(&payload);
            window.set_window_title(&title);
            let _ = weak_view.update(cx, |view, cx| {
                view.set_payload(payload.clone(), cx);
            });
            window.activate_window();
        });
        if updated.is_ok() {
            return;
        }
    }

    let bounds = Bounds::centered(None, size(px(CALENDAR_WIDTH), px(CALENDAR_HEIGHT)), cx);
    let title = window_title(&payload);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(CALENDAR_MIN_WIDTH), px(CALENDAR_MIN_HEIGHT))),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        ..Default::default()
    };

    let open_task = cx.open_window(options, move |_window, cx| {
        cx.new(|cx| CalendarView::new(service, bridge, payload, cx))
    });
    cx.spawn(async move |cx| match open_task.await {
        Ok(window_handle) => {
            cx.update(|cx| {
                let weak_view = window_handle
                    .entity(cx)
                    .ok()
                    .map(|entity| entity.downgrade());
                cx.set_global(CalendarWindowSlot {
                    handle: Some(window_handle.into()),
                    view: weak_view,
                });
            });
        }
        Err(err) => {
            tracing::error!("failed to open calendar window: {err:#}");
        }
    })
    .detach();
}

fn window_title(payload: &CalendarPayload) -> String {
    if payload.chat_id == ALL_CALENDARS || payload.chat_name.is_empty() {
        "ปฏิทิน".to_string()
    } else {
        format!("ปฏิทิน · {}", payload.chat_name)
    }
}

#[derive(Debug, Clone)]
enum CalendarPane {
    Month,
    Detail(CalendarEvent),
    Edit {
        original: Option<CalendarEvent>,
        target_chat_id: String,
    },
}

struct EditorInputs {
    title: Entity<TextInput>,
    location: Entity<TextInput>,
    start_date: Entity<TextInput>,
    start_time: Entity<TextInput>,
    end_date: Entity<TextInput>,
    end_time: Entity<TextInput>,
    url: Entity<TextInput>,
    description: Entity<TextInput>,
}

impl EditorInputs {
    fn new(form: &EventFormState, theme: Theme, cx: &mut Context<CalendarView>) -> Self {
        let mk = |placeholder: &'static str, text: &str, multiline: bool, cx: &mut Context<CalendarView>| {
            cx.new(|cx| {
                let mut input = TextInput::new(cx)
                    .with_placeholder(placeholder)
                    .with_text(text.to_string())
                    .with_theme(theme)
                    .with_font_size(13.0)
                    .with_padding(8.0, 6.0);
                if multiline {
                    input = input.with_multiline(true).with_submit_on_enter(false);
                } else {
                    input = input.with_submit_on_enter(false);
                }
                input
            })
        };
        Self {
            title: mk("ชื่อนัดหมาย", &form.title, false, cx),
            location: mk("สถานที่", &form.location, false, cx),
            start_date: mk("YYYY-MM-DD", &form.start_date, false, cx),
            start_time: mk("09:00", &form.start_time, false, cx),
            end_date: mk("YYYY-MM-DD", &form.end_date, false, cx),
            end_time: mk("10:00", &form.end_time, false, cx),
            url: mk("https://...", &form.url, false, cx),
            description: mk("รายละเอียด", &form.description, true, cx),
        }
    }

    fn read_into(&self, form: &mut EventFormState, cx: &App) {
        form.title = self.title.read(cx).text().to_string();
        form.location = self.location.read(cx).text().to_string();
        form.start_date = self.start_date.read(cx).text().to_string();
        form.start_time = self.start_time.read(cx).text().to_string();
        form.end_date = self.end_date.read(cx).text().to_string();
        form.end_time = self.end_time.read(cx).text().to_string();
        form.url = self.url.read(cx).text().to_string();
        form.description = self.description.read(cx).text().to_string();
    }
}

fn event_link_chat_id(chat_id: &str) -> Option<String> {
    (!chat_id.is_empty() && !chat_id.starts_with("cal:")).then(|| chat_id.to_string())
}

fn apply_reload_if_current(
    current_seq: u64,
    captured_seq: u64,
    loading: &mut bool,
    calendars: &mut Vec<CalendarInfo>,
    events: &mut Vec<CalendarEvent>,
    error: &mut Option<String>,
    result: Result<anyhow::Result<AllCalendars>, impl std::fmt::Display>,
) -> bool {
    if current_seq != captured_seq {
        return false;
    }
    *loading = false;
    match result {
        Ok(Ok(data)) => {
            if !data.calendars.is_empty() {
                *calendars = data.calendars;
            }
            *events = data.events;
            *error = None;
        }
        Ok(Err(err)) => *error = Some(err.to_string()),
        Err(err) => *error = Some(format!("โหลดปฏิทินไม่สำเร็จ: {err}")),
    }
    true
}

fn apply_rsvp_outcome(
    pane: &mut CalendarPane,
    event_id: &str,
    accept: bool,
    result: Result<anyhow::Result<()>, impl std::fmt::Display>,
) -> Result<(), String> {
    match result {
        Ok(Ok(())) => {
            if let CalendarPane::Detail(cur) = pane
                && cur.id == event_id
            {
                let status = if accept { "accepted" } else { "declined" };
                for inv in cur.invitees.iter_mut().filter(|i| i.me) {
                    inv.status = status;
                }
            }
            Ok(())
        }
        Ok(Err(err)) => Err(err.to_string()),
        Err(err) => Err(format!("ตอบรับนัดไม่สำเร็จ: {err}")),
    }
}

pub struct CalendarView {
    service: LaabService,
    bridge: TokioBridge,
    chat_id: String,
    chat_name: String,
    theme_mode: ThemeMode,
    calendars: Vec<CalendarInfo>,
    events: Vec<CalendarEvent>,
    chat_names: HashMap<String, String>,
    loading: bool,
    busy: bool,
    error: Option<String>,
    form_error: Option<String>,
    confirm_delete: bool,
    selected_day: String,
    shown_year: i32,
    shown_month: u32,
    pane: CalendarPane,
    form: Option<EventFormState>,
    editor_inputs: Option<EditorInputs>,
    request_seq: u64,
}

impl CalendarView {
    pub fn new(
        service: LaabService,
        bridge: TokioBridge,
        payload: CalendarPayload,
        cx: &mut Context<Self>,
    ) -> Self {
        let day = payload
            .day
            .filter(|d| parse_day_key(d).is_some())
            .unwrap_or_else(today_key);
        let parsed = parse_day_key(&day).unwrap_or_else(|| Local::now().date_naive());
        let mut this = Self {
            service,
            bridge,
            chat_id: payload.chat_id,
            chat_name: payload.chat_name,
            theme_mode: payload.theme_mode,
            calendars: Vec::new(),
            events: Vec::new(),
            chat_names: HashMap::new(),
            loading: true,
            busy: false,
            error: None,
            form_error: None,
            confirm_delete: false,
            selected_day: day,
            shown_year: parsed.year(),
            shown_month: parsed.month(),
            pane: CalendarPane::Month,
            form: None,
            editor_inputs: None,
            request_seq: 0,
        };
        this.load_chat_names();
        this.reload(cx);
        this
    }

    pub fn set_payload(&mut self, payload: CalendarPayload, cx: &mut Context<Self>) {
        let chat_changed = self.chat_id != payload.chat_id;
        self.request_seq = self.request_seq.wrapping_add(1);
        self.chat_id = payload.chat_id;
        self.chat_name = payload.chat_name;
        self.theme_mode = payload.theme_mode;
        if chat_changed {
            self.calendars.clear();
            self.events.clear();
        }
        let day = payload
            .day
            .filter(|d| parse_day_key(d).is_some())
            .unwrap_or_else(today_key);
        let parsed = parse_day_key(&day).unwrap_or_else(|| Local::now().date_naive());
        self.selected_day = day;
        self.shown_year = parsed.year();
        self.shown_month = parsed.month();
        self.pane = CalendarPane::Month;
        self.form = None;
        self.editor_inputs = None;
        self.form_error = None;
        self.confirm_delete = false;
        self.load_chat_names();
        self.reload(cx);
    }

    fn theme(&self) -> Theme {
        Theme::for_mode(self.theme_mode)
    }

    fn is_all(&self) -> bool {
        self.chat_id == ALL_CALENDARS
    }

    fn load_chat_names(&mut self) {
        if let Ok(list) = self.service.list_chats() {
            self.chat_names = list.chats.into_iter().map(|c| (c.id, c.name)).collect();
        }
    }

    fn source_name(&self, chat_id: &str) -> String {
        let line_name = self
            .calendars
            .iter()
            .find(|c| c.chat_id == chat_id)
            .map(|c| c.name.as_str());
        let chat_name = self.chat_names.get(chat_id).map(|s| s.as_str());
        calendar_name(chat_id, chat_name, line_name)
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.request_seq = self.request_seq.wrapping_add(1);
        let seq = self.request_seq;
        if let Some(cached) = self.service.cached_calendar(&self.chat_id) {
            if !cached.calendars.is_empty() {
                self.calendars = cached.calendars;
            }
            self.events = cached.events;
        }
        self.loading = true;
        self.error = None;
        let service = self.service.clone();
        let chat_id = self.chat_id.clone();
        let is_all = self.is_all();
        let rx = self.bridge.spawn(async move {
            if is_all {
                service.all_calendar_events().await
            } else {
                service
                    .calendar_events(&chat_id)
                    .await
                    .map(|events| AllCalendars {
                        calendars: Vec::new(),
                        events,
                    })
            }
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let result = rx.await;
            let _ = this.update(cx, |this, cx| {
                if apply_reload_if_current(
                    this.request_seq,
                    seq,
                    &mut this.loading,
                    &mut this.calendars,
                    &mut this.events,
                    &mut this.error,
                    result,
                ) {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn select_day(&mut self, key: String, cx: &mut Context<Self>) {
        if let Some(d) = parse_day_key(&key) {
            self.shown_year = d.year();
            self.shown_month = d.month();
        }
        self.selected_day = key;
        cx.notify();
    }

    fn step_shown_month(&mut self, delta: i32, cx: &mut Context<Self>) {
        let (y, m) = step_month(self.shown_year, self.shown_month, delta);
        self.shown_year = y;
        self.shown_month = m;
        cx.notify();
    }

    fn open_editor(&mut self, original: Option<CalendarEvent>, cx: &mut Context<Self>) {
        let form = match &original {
            Some(e) => EventFormState::from_event(e),
            None => EventFormState::new_for_day(&self.selected_day),
        };
        let target_chat_id = if let Some(e) = &original {
            e.chat_id.clone()
        } else if self.is_all() {
            self.calendars
                .first()
                .map(|c| c.chat_id.clone())
                .unwrap_or_default()
        } else {
            self.chat_id.clone()
        };
        let inputs = EditorInputs::new(&form, self.theme(), cx);
        self.form = Some(form);
        self.editor_inputs = Some(inputs);
        self.form_error = None;
        self.confirm_delete = false;
        self.pane = CalendarPane::Edit {
            original,
            target_chat_id,
        };
        cx.notify();
    }

    fn cancel_editor(&mut self, cx: &mut Context<Self>) {
        let next = match &self.pane {
            CalendarPane::Edit {
                original: Some(e), ..
            } => CalendarPane::Detail(e.clone()),
            _ => CalendarPane::Month,
        };
        self.pane = next;
        self.form = None;
        self.editor_inputs = None;
        self.form_error = None;
        cx.notify();
    }

    fn save_event(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let (original, target_chat_id) = match &self.pane {
            CalendarPane::Edit {
                original,
                target_chat_id,
            } => (original.clone(), target_chat_id.clone()),
            _ => return,
        };
        let Some(mut form) = self.form.clone() else {
            return;
        };
        if let Some(inputs) = &self.editor_inputs {
            inputs.read_into(&mut form, cx);
        }
        self.form = Some(form.clone());

        if target_chat_id.is_empty() {
            self.form_error = Some("เลือกปฏิทินก่อน".into());
            cx.notify();
            return;
        }

        let tz = original
            .as_ref()
            .map(|e| e.timezone.as_str())
            .unwrap_or("Asia/Bangkok");
        let input = match form.to_input(tz) {
            Ok(i) => i,
            Err(msg) => {
                self.form_error = Some(msg);
                cx.notify();
                return;
            }
        };

        let saved_day = form.start_date.clone();
        let notify = form.notify && !target_chat_id.starts_with("cal:");
        let service = self.service.clone();
        self.busy = true;
        self.form_error = None;
        cx.notify();

        let rx = self.bridge.spawn(async move {
            if let Some(orig) = original {
                service
                    .update_calendar_event(&target_chat_id, &orig.id, orig.updated_at, &input, notify)
                    .await
            } else {
                service
                    .create_calendar_event(&target_chat_id, &input, notify)
                    .await
            }
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let result = rx.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(Ok(())) => {
                        if let Some(d) = parse_day_key(&saved_day) {
                            this.shown_year = d.year();
                            this.shown_month = d.month();
                            this.selected_day = saved_day;
                        }
                        this.pane = CalendarPane::Month;
                        this.form = None;
                        this.editor_inputs = None;
                        this.form_error = None;
                        this.reload(cx);
                    }
                    Ok(Err(err)) => {
                        this.form_error = Some(err.to_string());
                        cx.notify();
                    }
                    Err(err) => {
                        this.form_error = Some(format!("บันทึกไม่สำเร็จ: {err}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn delete_event(&mut self, event: CalendarEvent, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.confirm_delete = false;
        let service = self.service.clone();
        cx.notify();
        let rx = self.bridge.spawn(async move {
            service
                .delete_calendar_event(&event.chat_id, &event.id, event.updated_at, false)
                .await
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let result = rx.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(Ok(())) => {
                        this.pane = CalendarPane::Month;
                        this.reload(cx);
                    }
                    Ok(Err(err)) => {
                        this.error = Some(err.to_string());
                        cx.notify();
                    }
                    Err(err) => {
                        this.error = Some(format!("ลบนัดไม่สำเร็จ: {err}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn respond_invitation(&mut self, event: CalendarEvent, accept: bool, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(mine) = event.invitees.iter().find(|i| i.me) else {
            return;
        };
        let event_id = event.id.clone();
        let updated_at = mine.updated_at;
        self.busy = true;
        let service = self.service.clone();
        cx.notify();
        let rx = self.bridge.spawn(async move {
            service
                .respond_calendar_invitation(&event.chat_id, &event.id, None, accept, updated_at)
                .await
        });
        cx.spawn(async move |this: WeakEntity<Self>, cx| {
            let result = rx.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match apply_rsvp_outcome(&mut this.pane, &event_id, accept, result) {
                    Ok(()) => this.reload(cx),
                    Err(msg) => this.error = Some(msg),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_month(&mut self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let today = today_key();
        let this_year = Local::now().year();
        let (from, to) = grid_range(self.shown_year, self.shown_month);
        let expanded = expand(&self.events, from, to);
        let by_day = group_by_day(&expanded);
        let cells = month_grid(self.shown_year, self.shown_month);

        let month_title = format!(
            "{} {}",
            THAI_MONTHS[(self.shown_month - 1) as usize],
            self.shown_year
        );

        let at_today = self.selected_day == today
            && parse_day_key(&today)
                .is_some_and(|d| d.year() == self.shown_year && d.month() == self.shown_month);

        let mut day_events = by_day
            .get(&self.selected_day)
            .cloned()
            .unwrap_or_default();
        day_events.sort_by_key(|e| (!e.all_day, e.start));
        let now_ms = Local::now().timestamp_millis();
        let is_all = self.is_all();

        let header = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(16.0))
            .pt(px(8.0))
            .pb(px(6.0))
            .child(
                div()
                    .flex_1()
                    .text_size(px(18.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.primary)
                    .child(month_title),
            )
            .when(!at_today, |d| {
                let today_clone = today.clone();
                d.child(
                    div()
                        .id("cal-today-btn")
                        .px(px(10.0))
                        .h(px(24.0))
                        .rounded_full()
                        .border_1()
                        .border_color(theme.separator)
                        .flex()
                        .items_center()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.primary)
                        .cursor_pointer()
                        .hover(|h| h.bg(theme.row_hover))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_day(today_clone.clone(), cx);
                        }))
                        .child("วันนี้"),
                )
            })
            .child(
                div()
                    .id("cal-prev-month")
                    .size(px(28.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(theme.secondary)
                    .cursor_pointer()
                    .hover(|h| h.bg(theme.row_hover).text_color(theme.primary))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.step_shown_month(-1, cx);
                    }))
                    .child("‹"),
            )
            .child(
                div()
                    .id("cal-next-month")
                    .size(px(28.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(theme.secondary)
                    .cursor_pointer()
                    .hover(|h| h.bg(theme.row_hover).text_color(theme.primary))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.step_shown_month(1, cx);
                    }))
                    .child("›"),
            );

        let weekdays = div().flex().px(px(8.0)).pb(px(4.0)).children(
            WEEKDAY_LETTERS.iter().enumerate().map(|(i, label)| {
                div()
                    .flex_1()
                    .flex()
                    .justify_center()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if i == 0 {
                        theme.badge_red
                    } else {
                        theme.secondary
                    })
                    .child(*label)
            }),
        );

        let mut weeks = div().flex().flex_col().px(px(8.0)).pb(px(8.0));
        for week in cells.chunks(7) {
            let mut row = div().flex().w_full();
            for cell in week {
                let count = by_day.get(&cell.key).map(|v| v.len()).unwrap_or(0);
                let is_selected = cell.key == self.selected_day;
                let is_today = cell.key == today;
                let key = cell.key.clone();
                let num_bg = if is_selected {
                    if is_today {
                        theme.line_green
                    } else {
                        theme.primary
                    }
                } else {
                    hsla(0.0, 0.0, 0.0, 0.0)
                };
                let num_color = if is_selected {
                    if is_today {
                        rgb(0xffffff).into()
                    } else {
                        theme.chat
                    }
                } else if is_today {
                    theme.line_green
                } else if cell.in_month {
                    theme.primary
                } else {
                    theme.secondary.opacity(0.45)
                };
                let dot_count = count.min(3);
                row = row.child(
                    div()
                        .id(SharedString::from(format!("cal-day-{}", cell.key)))
                        .flex_1()
                        .h(px(38.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(2.0))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_day(key.clone(), cx);
                        }))
                        .child(
                            div()
                                .size(px(26.0))
                                .rounded_full()
                                .bg(num_bg)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(12.5))
                                .font_weight(if is_selected || is_today {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(num_color)
                                .when(!is_selected, |d| d.hover(|h| h.bg(theme.row_hover)))
                                .child(cell.day.to_string()),
                        )
                        .child(
                            div()
                                .h(px(4.0))
                                .flex()
                                .items_center()
                                .gap(px(2.0))
                                .children((0..dot_count).map(|_| {
                                    div().size(px(4.0)).rounded_full().bg(if cell.in_month {
                                        theme.line_green
                                    } else {
                                        theme.line_green.opacity(0.4)
                                    })
                                })),
                        ),
                );
            }
            weeks = weeks.child(row);
        }

        let agenda_header = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(16.0))
            .pt(px(12.0))
            .pb(px(6.0))
            .border_t_1()
            .border_color(theme.separator)
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.primary)
                    .child(long_day_label(&self.selected_day, this_year)),
            )
            .when(self.selected_day == today, |d| {
                d.child(
                    div()
                        .px(px(6.0))
                        .py(px(1.0))
                        .rounded_full()
                        .bg(theme.line_green.opacity(0.14))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.line_green)
                        .child("วันนี้"),
                )
            })
            .when(!day_events.is_empty(), |d| {
                d.child(
                    div()
                        .ml_auto()
                        .text_size(px(11.5))
                        .text_color(theme.secondary)
                        .child(format!("{} นัด", day_events.len())),
                )
            });

        let mut agenda = div()
            .id("cal-agenda-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(8.0))
            .pb(px(72.0))
            .flex()
            .flex_col()
            .gap(px(2.0));

        if self.loading && self.events.is_empty() {
            agenda = agenda.child(
                div()
                    .py(px(24.0))
                    .flex()
                    .justify_center()
                    .text_size(px(12.5))
                    .text_color(theme.secondary)
                    .child("กำลังโหลดปฏิทิน..."),
            );
        } else if let Some(err) = &self.error {
            agenda = agenda.child(
                div()
                    .px(px(12.0))
                    .py(px(16.0))
                    .text_size(px(12.0))
                    .text_color(theme.badge_red)
                    .child(err.clone()),
            );
        } else if day_events.is_empty() {
            agenda = agenda.child(
                div()
                    .pt(px(28.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .size(px(40.0))
                            .rounded_full()
                            .bg(theme.line_green.opacity(0.12))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(18.0))
                            .child("📅"),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.primary)
                            .child(if self.selected_day == today {
                                "วันนี้ยังไม่มีนัด"
                            } else {
                                "ไม่มีนัด"
                            }),
                    )
                    .child(
                        div()
                            .id("cal-empty-add")
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.line_green)
                            .cursor_pointer()
                            .hover(|h| h.underline())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_editor(None, cx);
                            }))
                            .child("เพิ่มนัดหมาย"),
                    ),
            );
        } else {
            for e in day_events {
                let (from_lbl, to_lbl) = agenda_times(&e, &self.selected_day);
                let past = e.end <= now_ms && !(e.all_day && self.selected_day == today);
                let source = is_all.then(|| self.source_name(&e.chat_id));
                let key = occurrence_key(&e);
                let open_event = e.clone();
                let bar_color = if e.all_day {
                    theme.line_green.opacity(0.45)
                } else {
                    theme.line_green
                };
                agenda = agenda.child(
                    div()
                        .id(SharedString::from(format!("cal-ev-{key}")))
                        .flex()
                        .items_stretch()
                        .gap(px(10.0))
                        .px(px(8.0))
                        .py(px(8.0))
                        .rounded(px(10.0))
                        .cursor_pointer()
                        .when(past, |d| d.opacity(0.55))
                        .hover(|h| h.bg(theme.row_hover))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.confirm_delete = false;
                            this.pane = CalendarPane::Detail(open_event.clone());
                            cx.notify();
                        }))
                        .child(
                            div()
                                .w(px(46.0))
                                .flex_shrink_0()
                                .flex()
                                .flex_col()
                                .items_end()
                                .text_size(px(11.5))
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.primary)
                                        .child(from_lbl),
                                )
                                .when(!to_lbl.is_empty(), |d| {
                                    d.child(div().text_color(theme.secondary).child(to_lbl))
                                }),
                        )
                        .child(div().w(px(3.0)).flex_shrink_0().rounded_full().bg(bar_color))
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
                                        .items_center()
                                        .gap(px(4.0))
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.primary)
                                        .child(if e.title.is_empty() {
                                            "(ไม่มีชื่อ)".to_string()
                                        } else {
                                            e.title.clone()
                                        })
                                        .when(e.recurrence.is_some(), |d| {
                                            d.child(
                                                div()
                                                    .text_size(px(11.0))
                                                    .text_color(theme.secondary)
                                                    .child("↻"),
                                            )
                                        }),
                                )
                                .when_some(source, |d, src| {
                                    d.child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(theme.secondary)
                                            .child(format!("💬 {src}")),
                                    )
                                })
                                .when(!e.location.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(theme.secondary)
                                            .child(format!("📍 {}", e.location)),
                                    )
                                }),
                        ),
                );
            }
        }

        let fab = div()
            .id("cal-fab-add")
            .absolute()
            .right(px(16.0))
            .bottom(px(16.0))
            .size(px(44.0))
            .rounded_full()
            .bg(theme.line_green)
            .shadow_md()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(24.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(0xffffff))
            .cursor_pointer()
            .hover(|h| h.opacity(0.92))
            .on_click(cx.listener(|this, _, _, cx| {
                this.open_editor(None, cx);
            }))
            .child("+");

        div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .child(weekdays)
            .child(weeks)
            .child(agenda_header)
            .child(agenda)
            .child(fab)
    }

    fn render_detail(&self, e: CalendarEvent, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let this_year = Local::now().year();
        let first_day = crate::util::calendar::event_days(&e)
            .into_iter()
            .next()
            .unwrap_or_else(|| self.selected_day.clone());
        let first_date = parse_day_key(&first_day);
        let short_month = first_date
            .map(|d| crate::util::calendar::SHORT_MONTHS[(d.month() - 1) as usize])
            .unwrap_or("");
        let day_num = first_date.map(|d| d.day().to_string()).unwrap_or_default();
        let repeats = recurrence_label(&e, this_year);
        let source = self.is_all().then(|| self.source_name(&e.chat_id));
        let mine_status = e.invitees.iter().find(|i| i.me).map(|i| i.status);

        let info_row = |label: &'static str, value: String| {
            div()
                .flex()
                .gap(px(10.0))
                .px(px(12.0))
                .py(px(9.0))
                .border_b_1()
                .border_color(theme.separator)
                .text_size(px(13.0))
                .child(div().w(px(20.0)).text_color(theme.secondary).child(label))
                .child(div().flex_1().min_w_0().text_color(theme.primary).child(value))
        };

        let mut card = div()
            .rounded(px(12.0))
            .bg(theme.field)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(info_row("🕒", time_label(&e, this_year)));

        if !repeats.is_empty() {
            card = card.child(info_row("↻", repeats));
        }
        if let Some(src) = source {
            card = card.child(info_row("💬", format!("ปฏิทินของ {src}")));
        }
        if !e.reminders.is_empty() {
            let labels = e
                .reminders
                .iter()
                .map(|r| reminder_label(*r))
                .collect::<Vec<_>>()
                .join(", ");
            card = card.child(info_row("🔔", format!("เตือน {labels}")));
        }
        if !e.location.is_empty() {
            card = card.child(info_row("📍", e.location.clone()));
        }
        if !e.url.is_empty() {
            let url = e.url.clone();
            let chat_id = event_link_chat_id(&e.chat_id);
            card = card.child(
                div()
                    .flex()
                    .gap(px(10.0))
                    .px(px(12.0))
                    .py(px(9.0))
                    .border_b_1()
                    .border_color(theme.separator)
                    .text_size(px(13.0))
                    .child(div().w(px(20.0)).text_color(theme.secondary).child("🔗"))
                    .child(
                        div()
                            .id("cal-detail-url")
                            .flex_1()
                            .min_w_0()
                            .text_color(theme.mention)
                            .cursor_pointer()
                            .hover(|h| h.underline())
                            .on_click(move |_, _, cx| {
                                crate::liff_window::open_url(&url, chat_id.clone(), cx);
                            })
                            .child(e.url.clone()),
                    ),
            );
        }
        if !e.description.is_empty() {
            card = card.child(info_row("📝", e.description.clone()));
        }
        if !e.invitees.is_empty() {
            let mut list = div().flex().flex_col().gap(px(3.0));
            for inv in &e.invitees {
                let name = if inv.me {
                    "คุณ".to_string()
                } else {
                    inv.mid.clone()
                };
                let status_label = match inv.status {
                    "accepted" => "ไป",
                    "declined" => "ไม่ไป",
                    "needsAction" => "ยังไม่ตอบ",
                    _ => "",
                };
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(12.5))
                        .child(div().text_color(theme.primary).child(name))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(if inv.status == "accepted" {
                                    theme.line_green
                                } else {
                                    theme.secondary
                                })
                                .child(status_label),
                        ),
                );
            }
            card = card.child(
                div()
                    .flex()
                    .gap(px(10.0))
                    .px(px(12.0))
                    .py(px(9.0))
                    .child(div().w(px(20.0)).text_color(theme.secondary).child("👥"))
                    .child(div().flex_1().min_w_0().child(list)),
            );
        }

        let edit_event = e.clone();
        let delete_event = e.clone();
        let accept_event = e.clone();
        let decline_event = e.clone();

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div().flex().px(px(8.0)).pb(px(4.0)).child(
                    div()
                        .id("cal-detail-back")
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .h(px(28.0))
                        .px(px(10.0))
                        .rounded_full()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.line_green)
                        .cursor_pointer()
                        .hover(|h| h.bg(theme.row_hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_delete = false;
                            this.pane = CalendarPane::Month;
                            cx.notify();
                        }))
                        .child("‹ ปฏิทิน"),
                ),
            )
            .child(
                div()
                    .id("cal-detail-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(16.0))
                    .py(px(8.0))
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .w(px(48.0))
                                    .flex_shrink_0()
                                    .rounded(px(10.0))
                                    .overflow_hidden()
                                    .bg(theme.field)
                                    .border_1()
                                    .border_color(theme.separator)
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .child(
                                        div()
                                            .w_full()
                                            .py(px(2.0))
                                            .bg(theme.line_green)
                                            .flex()
                                            .justify_center()
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(0xffffff))
                                            .child(short_month),
                                    )
                                    .child(
                                        div()
                                            .py(px(4.0))
                                            .text_size(px(19.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.primary)
                                            .child(day_num),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(17.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.primary)
                                            .child(if e.title.is_empty() {
                                                "(ไม่มีชื่อ)".to_string()
                                            } else {
                                                e.title.clone()
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(theme.secondary)
                                            .child(long_day_label(&first_day, this_year)),
                                    ),
                            ),
                    )
                    .child(card)
                    .when_some(mine_status, |d, status| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(12.5))
                                        .text_color(theme.secondary)
                                        .child("ไปนัดนี้ไหม"),
                                )
                                .child(
                                    div()
                                        .id("cal-rsvp-yes")
                                        .h(px(28.0))
                                        .px(px(14.0))
                                        .rounded_full()
                                        .flex()
                                        .items_center()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .cursor_pointer()
                                        .when_else(
                                            status == "accepted",
                                            |s| s.bg(theme.line_green).text_color(rgb(0xffffff)),
                                            |s| {
                                                s.border_1()
                                                    .border_color(theme.separator)
                                                    .text_color(theme.primary)
                                                    .hover(|h| h.bg(theme.row_hover))
                                            },
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.respond_invitation(accept_event.clone(), true, cx);
                                        }))
                                        .child("ไป"),
                                )
                                .child(
                                    div()
                                        .id("cal-rsvp-no")
                                        .h(px(28.0))
                                        .px(px(14.0))
                                        .rounded_full()
                                        .flex()
                                        .items_center()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .cursor_pointer()
                                        .when_else(
                                            status == "declined",
                                            |s| s.bg(theme.primary).text_color(theme.chat),
                                            |s| {
                                                s.border_1()
                                                    .border_color(theme.separator)
                                                    .text_color(theme.primary)
                                                    .hover(|h| h.bg(theme.row_hover))
                                            },
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.respond_invitation(decline_event.clone(), false, cx);
                                        }))
                                        .child("ไม่ไป"),
                                ),
                        )
                    }),
            )
            .child(if e.editable {
                if self.confirm_delete {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(16.0))
                        .py(px(12.0))
                        .border_t_1()
                        .border_color(theme.separator)
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(12.5))
                                .text_color(theme.primary)
                                .child("ลบนัดหมายนี้หรือไม่?"),
                        )
                        .child(
                            div()
                                .id("cal-del-cancel")
                                .h(px(32.0))
                                .px(px(12.0))
                                .rounded(px(8.0))
                                .flex()
                                .items_center()
                                .text_size(px(12.5))
                                .text_color(theme.secondary)
                                .cursor_pointer()
                                .hover(|h| h.bg(theme.row_hover))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_delete = false;
                                    cx.notify();
                                }))
                                .child("ยกเลิก"),
                        )
                        .child(
                            div()
                                .id("cal-del-confirm")
                                .h(px(32.0))
                                .px(px(14.0))
                                .rounded(px(8.0))
                                .bg(theme.badge_red)
                                .flex()
                                .items_center()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(0xffffff))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.delete_event(delete_event.clone(), cx);
                                }))
                                .child("ลบ"),
                        )
                        .into_any_element()
                } else {
                    div()
                        .flex()
                        .gap(px(8.0))
                        .px(px(16.0))
                        .py(px(12.0))
                        .border_t_1()
                        .border_color(theme.separator)
                        .child(
                            div()
                                .id("cal-detail-delete")
                                .h(px(36.0))
                                .px(px(14.0))
                                .rounded(px(10.0))
                                .flex()
                                .items_center()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.badge_red)
                                .cursor_pointer()
                                .hover(|h| h.bg(theme.badge_red.opacity(0.1)))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.confirm_delete = true;
                                    cx.notify();
                                }))
                                .child("ลบนัด"),
                        )
                        .child(
                            div()
                                .id("cal-detail-edit")
                                .flex_1()
                                .h(px(36.0))
                                .rounded(px(10.0))
                                .bg(theme.line_green)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(0xffffff))
                                .cursor_pointer()
                                .hover(|h| h.opacity(0.92))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_editor(Some(edit_event.clone()), cx);
                                }))
                                .child("แก้ไข"),
                        )
                        .into_any_element()
                }
            } else {
                div()
                    .px(px(16.0))
                    .py(px(12.0))
                    .flex()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(theme.secondary)
                    .child("นัดนี้แก้ใน LINE Calendar ไม่ได้")
                    .into_any_element()
            })
    }

    fn render_editor(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let (is_edit, target_chat_id) = match &self.pane {
            CalendarPane::Edit {
                original,
                target_chat_id,
            } => (original.is_some(), target_chat_id.clone()),
            _ => (false, String::new()),
        };
        let Some(form) = &self.form else {
            return div().into_any_element();
        };
        let Some(inputs) = &self.editor_inputs else {
            return div().into_any_element();
        };
        let own_calendar = target_chat_id.starts_with("cal:");

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .px(px(10.0))
            .pb(px(6.0))
            .border_b_1()
            .border_color(theme.separator)
            .child(
                div()
                    .id("cal-edit-cancel")
                    .px(px(10.0))
                    .h(px(28.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .text_size(px(13.0))
                    .text_color(theme.secondary)
                    .cursor_pointer()
                    .hover(|h| h.bg(theme.row_hover).text_color(theme.primary))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.cancel_editor(cx);
                    }))
                    .child("ยกเลิก"),
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.primary)
                    .child(if is_edit { "แก้ไขนัดหมาย" } else { "นัดหมายใหม่" }),
            )
            .child(
                div()
                    .id("cal-edit-save")
                    .px(px(12.0))
                    .h(px(28.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.line_green)
                    .cursor_pointer()
                    .when(self.busy, |d| d.opacity(0.5))
                    .hover(|h| h.bg(theme.line_green.opacity(0.12)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.save_event(cx);
                    }))
                    .child(if self.busy {
                        "กำลังบันทึก..."
                    } else if is_edit {
                        "บันทึก"
                    } else {
                        "เพิ่ม"
                    }),
            );

        let group = |children: Vec<gpui::AnyElement>| {
            div()
                .rounded(px(12.0))
                .bg(theme.field)
                .overflow_hidden()
                .flex()
                .flex_col()
                .children(children)
        };

        let mut body = div()
            .id("cal-editor-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(12.0))
            .py(px(10.0))
            .flex()
            .flex_col()
            .gap(px(10.0));

        // Calendar picker when creating from all-calendars view
        if self.is_all() && !is_edit && !self.calendars.is_empty() {
            let chips = self.calendars.iter().map(|c| {
                let selected = c.chat_id == target_chat_id;
                let cid = c.chat_id.clone();
                let label = self.source_name(&c.chat_id);
                div()
                    .id(SharedString::from(format!("cal-target-{cid}")))
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded_full()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .when_else(
                        selected,
                        |s| s.bg(theme.line_green).text_color(rgb(0xffffff)),
                        |s| {
                            s.bg(theme.chat)
                                .text_color(theme.secondary)
                                .hover(|h| h.text_color(theme.primary))
                        },
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let CalendarPane::Edit {
                            ref mut target_chat_id,
                            ..
                        } = this.pane
                        {
                            *target_chat_id = cid.clone();
                            cx.notify();
                        }
                    }))
                    .child(label)
                    .into_any_element()
            });
            body = body.child(group(vec![
                div()
                    .p(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.secondary)
                            .child("ปฏิทิน"),
                    )
                    .child(div().flex().flex_wrap().gap(px(6.0)).children(chips))
                    .into_any_element(),
            ]));
        }

        // Title & Location
        body = body.child(group(vec![
            div()
                .px(px(6.0))
                .py(px(4.0))
                .border_b_1()
                .border_color(theme.separator)
                .child(inputs.title.clone())
                .into_any_element(),
            div()
                .px(px(6.0))
                .py(px(2.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(div().pl(px(4.0)).text_size(px(13.0)).child("📍"))
                .child(div().flex_1().child(inputs.location.clone()))
                .into_any_element(),
        ]));

        // All-day & Dates/Times
        let all_day = form.all_day;
        let mut when_rows = vec![
            div()
                .id("cal-toggle-allday")
                .px(px(12.0))
                .py(px(9.0))
                .border_b_1()
                .border_color(theme.separator)
                .flex()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(f) = &mut this.form {
                        f.all_day = !f.all_day;
                        cx.notify();
                    }
                }))
                .child(div().text_size(px(13.0)).text_color(theme.primary).child("ทั้งวัน"))
                .child(
                    div()
                        .w(px(36.0))
                        .h(px(20.0))
                        .rounded_full()
                        .bg(if all_day {
                            theme.line_green
                        } else {
                            theme.separator
                        })
                        .p(px(2.0))
                        .flex()
                        .when(all_day, |d| d.justify_end())
                        .child(div().size(px(16.0)).rounded_full().bg(rgb(0xffffff))),
                )
                .into_any_element(),
            div()
                .px(px(10.0))
                .py(px(4.0))
                .border_b_1()
                .border_color(theme.separator)
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .w(px(44.0))
                        .text_size(px(12.5))
                        .text_color(theme.secondary)
                        .child("เริ่ม"),
                )
                .child(div().flex_1().child(inputs.start_date.clone()))
                .when(!all_day, |d| d.child(div().w(px(86.0)).child(inputs.start_time.clone())))
                .into_any_element(),
        ];
        when_rows.push(
            div()
                .px(px(10.0))
                .py(px(4.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .w(px(44.0))
                        .text_size(px(12.5))
                        .text_color(theme.secondary)
                        .child("สิ้นสุด"),
                )
                .child(div().flex_1().child(inputs.end_date.clone()))
                .when(!all_day, |d| d.child(div().w(px(86.0)).child(inputs.end_time.clone())))
                .into_any_element(),
        );
        body = body.child(group(when_rows));

        // URL & Description
        body = body.child(group(vec![
            div()
                .px(px(6.0))
                .py(px(2.0))
                .border_b_1()
                .border_color(theme.separator)
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(div().pl(px(4.0)).text_size(px(13.0)).child("🔗"))
                .child(div().flex_1().child(inputs.url.clone()))
                .into_any_element(),
            div()
                .px(px(6.0))
                .py(px(4.0))
                .child(inputs.description.clone())
                .into_any_element(),
        ]));

        // Reminders
        let reminder_chips = REMINDER_OPTIONS.iter().map(|(val, label)| {
            let on = form.reminders.contains(val);
            let value = *val;
            div()
                .id(SharedString::from(format!("cal-rem-{value}")))
                .px(px(9.0))
                .py(px(4.0))
                .rounded_full()
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .when_else(
                    on,
                    |s| s.bg(theme.line_green).text_color(rgb(0xffffff)),
                    |s| {
                        s.bg(theme.chat)
                            .text_color(theme.secondary)
                            .hover(|h| h.text_color(theme.primary))
                    },
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(f) = &mut this.form {
                        if let Some(pos) = f.reminders.iter().position(|x| *x == value) {
                            f.reminders.remove(pos);
                        } else {
                            f.reminders.push(value);
                        }
                        cx.notify();
                    }
                }))
                .child(*label)
                .into_any_element()
        });
        body = body.child(group(vec![
            div()
                .p(px(10.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(theme.primary)
                        .child("🔔 แจ้งเตือน"),
                )
                .child(div().flex().flex_wrap().gap(px(6.0)).children(reminder_chips))
                .into_any_element(),
        ]));

        // Recurrence
        let freq_choices = [
            ("none", "ไม่ซ้ำ"),
            ("daily", "ทุกวัน"),
            ("weekly", "ทุกสัปดาห์"),
            ("monthly", "ทุกเดือน"),
            ("yearly", "ทุกปี"),
        ];
        let mut repeat_rows = vec![
            div()
                .p(px(10.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(theme.primary)
                        .child("↻ ซ้ำ"),
                )
                .child(
                    div().flex().flex_wrap().gap(px(6.0)).children(freq_choices.iter().map(
                        |(val, label)| {
                            let active = form.repeat_freq == *val;
                            let v = (*val).to_string();
                            div()
                                .id(SharedString::from(format!("cal-rep-{val}")))
                                .px(px(9.0))
                                .py(px(4.0))
                                .rounded_full()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .cursor_pointer()
                                .when_else(
                                    active,
                                    |s| s.bg(theme.line_green).text_color(rgb(0xffffff)),
                                    |s| s.bg(theme.chat).text_color(theme.secondary),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(f) = &mut this.form {
                                        f.repeat_freq = v.clone();
                                        cx.notify();
                                    }
                                }))
                                .child(*label)
                        },
                    )),
                )
                .into_any_element(),
        ];
        if form.repeat_freq == "weekly" {
            repeat_rows.push(
                div()
                    .px(px(10.0))
                    .pb(px(10.0))
                    .flex()
                    .justify_between()
                    .children(DOW_CODES.iter().enumerate().map(|(i, code)| {
                        let on = form.repeat_weekdays.iter().any(|w| w == code);
                        let code_s = (*code).to_string();
                        div()
                            .id(SharedString::from(format!("cal-wd-{code}")))
                            .size(px(28.0))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .cursor_pointer()
                            .when_else(
                                on,
                                |s| s.bg(theme.line_green).text_color(rgb(0xffffff)),
                                |s| s.bg(theme.chat).text_color(theme.secondary),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(f) = &mut this.form {
                                    if let Some(pos) =
                                        f.repeat_weekdays.iter().position(|w| w == &code_s)
                                    {
                                        if f.repeat_weekdays.len() > 1 {
                                            f.repeat_weekdays.remove(pos);
                                        }
                                    } else {
                                        f.repeat_weekdays.push(code_s.clone());
                                    }
                                    cx.notify();
                                }
                            }))
                            .child(WEEKDAY_LETTERS[i])
                    }))
                    .into_any_element(),
            );
        }
        body = body.child(group(repeat_rows));

        // Notify in chat
        if !own_calendar {
            let notify = form.notify;
            body = body.child(group(vec![
                div()
                    .id("cal-toggle-notify")
                    .px(px(12.0))
                    .py(px(9.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(f) = &mut this.form {
                            f.notify = !f.notify;
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(theme.primary)
                                    .child("แจ้งในแชท"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.secondary)
                                    .child(if is_edit {
                                        "บอกสมาชิกว่านัดนี้เปลี่ยน"
                                    } else {
                                        "โพสต์การ์ดนัดหมายลงในแชท"
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .w(px(36.0))
                            .h(px(20.0))
                            .rounded_full()
                            .bg(if notify {
                                theme.line_green
                            } else {
                                theme.separator
                            })
                            .p(px(2.0))
                            .flex()
                            .when(notify, |d| d.justify_end())
                            .child(div().size(px(16.0)).rounded_full().bg(rgb(0xffffff))),
                    )
                    .into_any_element(),
            ]));
        }

        if let Some(err) = &self.form_error {
            body = body.child(
                div()
                    .px(px(4.0))
                    .text_size(px(12.0))
                    .text_color(theme.badge_red)
                    .child(err.clone()),
            );
        }

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .child(body)
            .into_any_element()
    }
}

impl Render for CalendarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme();
        let header_title = if self.is_all() {
            "ทุกปฏิทิน".to_string()
        } else if self.chat_name.is_empty() {
            "ปฏิทิน".to_string()
        } else {
            self.chat_name.clone()
        };

        let body = match self.pane.clone() {
            CalendarPane::Month => self.render_month(theme, cx).into_any_element(),
            CalendarPane::Detail(event) => self.render_detail(event, theme, cx).into_any_element(),
            CalendarPane::Edit { .. } => self.render_editor(theme, cx).into_any_element(),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.chat)
            .text_color(theme.primary)
            .font_family(SharedString::from("Segoe UI"))
            .child(
                div()
                    .h(px(30.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_b_1()
                    .border_color(theme.separator)
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.secondary)
                    .child(header_title),
            )
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laab_core::actions::CalendarInvitee;

    fn sample_event(id: &str) -> CalendarEvent {
        CalendarEvent {
            id: id.into(),
            chat_id: "c1".into(),
            title: format!("Event {id}"),
            start: 1_700_000_000_000,
            end: 1_700_000_360_000,
            all_day: false,
            timezone: "Asia/Bangkok".into(),
            location: String::new(),
            description: String::new(),
            url: String::new(),
            creator: "me".into(),
            reminders: Vec::new(),
            recurrence: None,
            overrides: Vec::new(),
            editable: true,
            updated_at: 1,
            invitees: vec![CalendarInvitee {
                mid: "me".into(),
                status: "needsAction",
                me: true,
                updated_at: 1,
            }],
            color_id: 0,
        }
    }

    #[test]
    fn event_link_chat_id_omits_empty_and_personal_calendar_ids() {
        assert_eq!(event_link_chat_id("c123"), Some("c123".into()));
        assert_eq!(event_link_chat_id("cal:personal"), None);
        assert_eq!(event_link_chat_id(""), None);
        assert!(!crate::liff_window::is_safe_external_url(
            r"\\server\share\payload.exe"
        ));
    }

    #[test]
    fn stale_reload_result_is_discarded() {
        let mut loading = true;
        let mut calendars = Vec::new();
        let mut events = vec![sample_event("chat-b")];
        let mut error = None;

        let applied = apply_reload_if_current(
            2,
            1,
            &mut loading,
            &mut calendars,
            &mut events,
            &mut error,
            Ok::<_, &str>(Ok(AllCalendars {
                calendars: vec![CalendarInfo {
                    chat_id: "c_old".into(),
                    name: "Old".into(),
                }],
                events: vec![sample_event("chat-a")],
            })),
        );
        assert!(!applied);
        assert!(loading);
        assert!(calendars.is_empty());
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].id, "chat-b");
        assert!(error.is_none());

        let applied = apply_reload_if_current(
            2,
            2,
            &mut loading,
            &mut calendars,
            &mut events,
            &mut error,
            Ok::<_, &str>(Ok(AllCalendars {
                calendars: Vec::new(),
                events: vec![sample_event("chat-b-fresh")],
            })),
        );
        assert!(applied);
        assert!(!loading);
        assert_eq!(events[0].id, "chat-b-fresh");
    }

    #[test]
    fn rsvp_outcome_handles_bridge_err_and_checks_event_id() {
        let mut pane = CalendarPane::Detail(sample_event("ev-1"));

        // Bridge channel error must not flip invitee status to accepted.
        let res = apply_rsvp_outcome(&mut pane, "ev-1", true, Err("channel closed"));
        assert!(res.is_err());
        if let CalendarPane::Detail(ev) = &pane {
            assert_eq!(ev.invitees[0].status, "needsAction");
        }

        // Service error must not flip invitee status.
        let res = apply_rsvp_outcome(
            &mut pane,
            "ev-1",
            true,
            Ok::<_, &str>(Err(anyhow::anyhow!("network down"))),
        );
        assert!(res.is_err());
        if let CalendarPane::Detail(ev) = &pane {
            assert_eq!(ev.invitees[0].status, "needsAction");
        }

        // Success for a different event must not mutate the currently viewed event.
        let res = apply_rsvp_outcome(&mut pane, "ev-other", true, Ok::<_, &str>(Ok(())));
        assert!(res.is_ok());
        if let CalendarPane::Detail(ev) = &pane {
            assert_eq!(ev.invitees[0].status, "needsAction");
        }

        // Success for the matching event updates the status.
        let res = apply_rsvp_outcome(&mut pane, "ev-1", false, Ok::<_, &str>(Ok(())));
        assert!(res.is_ok());
        if let CalendarPane::Detail(ev) = &pane {
            assert_eq!(ev.invitees[0].status, "declined");
        }
    }
}
