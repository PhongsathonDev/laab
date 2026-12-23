//! Pure-Rust audio playback controller (`rodio`) and inline GPUI player widget.
//!
//! Decodes audio bytes loaded from `laab_core::media` on a background thread so
//! the WASAPI `OutputStream` never blocks or moves across threads.

use std::io::Cursor;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, BorrowAppContext, FontWeight, Global, Hsla, InteractiveElement, IntoElement,
    ParentElement, StatefulInteractiveElement, Styled, div, px, rgb,
};
use laab_core::service::LaabService;
use rodio::{Decoder, OutputStream, Sink, Source};

use crate::components::icons::{IconName, icon};
use crate::runtime::TokioBridge;
use crate::theme::Theme;

/// Current playback state for an audio message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioStatus {
    Idle,
    Loading,
    Playing,
    Paused,
    Error(String),
}

/// Thread-safe snapshot exposed to GPUI rendering.
#[derive(Debug, Clone)]
pub struct AudioSnapshot {
    pub msg_id: Option<String>,
    pub status: AudioStatus,
    pub position_ms: u64,
    pub duration_ms: Option<u64>,
    started_at: Option<Instant>,
    accumulated_ms: u64,
}

impl Default for AudioSnapshot {
    fn default() -> Self {
        Self {
            msg_id: None,
            status: AudioStatus::Idle,
            position_ms: 0,
            duration_ms: None,
            started_at: None,
            accumulated_ms: 0,
        }
    }
}

impl AudioSnapshot {
    fn current_position_ms(&self) -> u64 {
        let base = if self.status == AudioStatus::Playing {
            self.started_at
                .map(|t| self.accumulated_ms.saturating_add(t.elapsed().as_millis() as u64))
                .unwrap_or(self.accumulated_ms)
        } else {
            self.position_ms
        };
        match self.duration_ms {
            Some(dur) if dur > 0 => base.min(dur),
            _ => base,
        }
    }
}

enum AudioCommand {
    Play {
        msg_id: String,
        bytes: Vec<u8>,
        fallback_duration_ms: Option<u64>,
    },
    Pause,
    Resume,
    Stop,
}

/// Global audio playback controller backed by a dedicated `rodio` worker thread.
pub struct AudioPlayer {
    tx: mpsc::Sender<AudioCommand>,
    snapshot: Arc<Mutex<AudioSnapshot>>,
    ticker_running: bool,
}

impl Global for AudioPlayer {}

impl AudioPlayer {
    /// Spawns the dedicated audio output thread and returns a controller handle.
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::channel::<AudioCommand>();
        let snapshot = Arc::new(Mutex::new(AudioSnapshot::default()));
        let worker_snap = snapshot.clone();

        std::thread::Builder::new()
            .name("laab-audio".into())
            .spawn(move || audio_worker(rx, worker_snap))
            .expect("spawn audio worker thread");

        Self {
            tx,
            snapshot,
            ticker_running: false,
        }
    }

    pub fn snapshot(&self) -> AudioSnapshot {
        self.snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn status_for(&self, msg_id: &str, fallback_duration_ms: Option<u64>) -> (AudioStatus, u64, Option<u64>) {
        let snap = self.snapshot();
        if snap.msg_id.as_deref() == Some(msg_id) {
            let pos = snap.current_position_ms();
            let dur = snap.duration_ms.or(fallback_duration_ms);
            (snap.status, pos, dur)
        } else {
            (AudioStatus::Idle, 0, fallback_duration_ms)
        }
    }

    fn set_loading(&self, msg_id: &str, duration_ms: Option<u64>) {
        let mut s = self.snapshot.lock().unwrap_or_else(|e| e.into_inner());
        s.msg_id = Some(msg_id.to_string());
        s.status = AudioStatus::Loading;
        s.position_ms = 0;
        s.duration_ms = duration_ms;
        s.started_at = None;
        s.accumulated_ms = 0;
    }

    fn set_error(&self, msg_id: &str, error: String) {
        let mut s = self.snapshot.lock().unwrap_or_else(|e| e.into_inner());
        if s.msg_id.as_deref() == Some(msg_id) {
            s.status = AudioStatus::Error(error);
            s.started_at = None;
        }
    }

    fn send(&self, cmd: AudioCommand) {
        let _ = self.tx.send(cmd);
    }
}

fn audio_worker(rx: mpsc::Receiver<AudioCommand>, snapshot: Arc<Mutex<AudioSnapshot>>) {
    let mut output: Option<(OutputStream, rodio::OutputStreamHandle)> = None;
    let mut sink: Option<Sink> = None;

    loop {
        match rx.recv_timeout(Duration::from_millis(120)) {
            Ok(AudioCommand::Play {
                msg_id,
                bytes,
                fallback_duration_ms,
            }) => {
                if let Some(old) = sink.take() {
                    old.stop();
                }

                if output.is_none() {
                    match OutputStream::try_default() {
                        Ok(pair) => output = Some(pair),
                        Err(err) => {
                            let mut s = snapshot.lock().unwrap_or_else(|e| e.into_inner());
                            s.msg_id = Some(msg_id);
                            s.status = AudioStatus::Error(format!("ไม่พบอุปกรณ์เสียง: {err}"));
                            s.started_at = None;
                            continue;
                        }
                    }
                }

                let decoder = match Decoder::new(Cursor::new(bytes)) {
                    Ok(dec) => dec,
                    Err(err) => {
                        let mut s = snapshot.lock().unwrap_or_else(|e| e.into_inner());
                        s.msg_id = Some(msg_id);
                        s.status = AudioStatus::Error(format!("เล่นไฟล์เสียงไม่ได้: {err}"));
                        s.started_at = None;
                        continue;
                    }
                };

                let total_ms = decoder
                    .total_duration()
                    .map(|d| d.as_millis() as u64)
                    .or(fallback_duration_ms);

                let Some((_, handle)) = output.as_ref() else {
                    continue;
                };
                match Sink::try_new(handle) {
                    Ok(new_sink) => {
                        new_sink.append(decoder);
                        new_sink.play();
                        sink = Some(new_sink);
                        let mut s = snapshot.lock().unwrap_or_else(|e| e.into_inner());
                        s.msg_id = Some(msg_id);
                        s.status = AudioStatus::Playing;
                        s.position_ms = 0;
                        s.duration_ms = total_ms;
                        s.started_at = Some(Instant::now());
                        s.accumulated_ms = 0;
                    }
                    Err(err) => {
                        let mut s = snapshot.lock().unwrap_or_else(|e| e.into_inner());
                        s.msg_id = Some(msg_id);
                        s.status = AudioStatus::Error(format!("เปิดเสียงไม่สำเร็จ: {err}"));
                        s.started_at = None;
                    }
                }
            }
            Ok(AudioCommand::Pause) => {
                if let Some(active) = &sink {
                    active.pause();
                }
                let mut s = snapshot.lock().unwrap_or_else(|e| e.into_inner());
                if s.status == AudioStatus::Playing {
                    let pos = s.current_position_ms();
                    s.position_ms = pos;
                    s.accumulated_ms = pos;
                    s.started_at = None;
                    s.status = AudioStatus::Paused;
                }
            }
            Ok(AudioCommand::Resume) => {
                if let Some(active) = &sink {
                    active.play();
                }
                let mut s = snapshot.lock().unwrap_or_else(|e| e.into_inner());
                if s.status == AudioStatus::Paused {
                    s.started_at = Some(Instant::now());
                    s.status = AudioStatus::Playing;
                }
            }
            Ok(AudioCommand::Stop) => {
                if let Some(old) = sink.take() {
                    old.stop();
                }
                let mut s = snapshot.lock().unwrap_or_else(|e| e.into_inner());
                *s = AudioSnapshot::default();
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(active) = &sink
                    && active.empty()
                {
                    sink = None;
                    let mut s = snapshot.lock().unwrap_or_else(|e| e.into_inner());
                    if s.status == AudioStatus::Playing {
                        s.status = AudioStatus::Idle;
                        s.position_ms = 0;
                        s.accumulated_ms = 0;
                        s.started_at = None;
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if let Some(old) = sink.take() {
                    old.stop();
                }
                break;
            }
        }
    }
}

/// Initializes the global [`AudioPlayer`] once at startup (or on first use).
pub fn ensure_init(cx: &mut App) {
    if !cx.has_global::<AudioPlayer>() {
        cx.set_global(AudioPlayer::spawn());
    }
}

/// Stops any currently playing audio message.
#[allow(dead_code)]
pub fn stop(cx: &mut App) {
    if cx.has_global::<AudioPlayer>() {
        cx.update_global::<AudioPlayer, _>(|player, _| player.send(AudioCommand::Stop));
        cx.refresh_windows();
    }
}

fn is_active_loading(snap: &AudioSnapshot, msg_id: &str) -> bool {
    snap.msg_id.as_deref() == Some(msg_id) && snap.status == AudioStatus::Loading
}

/// Toggles playback for `msg_id`, loading decrypted audio bytes on `bridge`
/// when starting a new message.
pub fn toggle(
    msg_id: String,
    fallback_duration_ms: Option<u64>,
    service: LaabService,
    bridge: TokioBridge,
    cx: &mut App,
) {
    ensure_init(cx);
    let current = cx.update_global::<AudioPlayer, _>(|player, _| player.snapshot());

    if current.msg_id.as_deref() == Some(msg_id.as_str()) {
        match current.status {
            AudioStatus::Playing => {
                cx.update_global::<AudioPlayer, _>(|player, _| player.send(AudioCommand::Pause));
                cx.refresh_windows();
                return;
            }
            AudioStatus::Paused => {
                cx.update_global::<AudioPlayer, _>(|player, _| player.send(AudioCommand::Resume));
                ensure_ticker(bridge, cx);
                cx.refresh_windows();
                return;
            }
            AudioStatus::Loading => return,
            AudioStatus::Idle | AudioStatus::Error(_) => {}
        }
    }

    cx.update_global::<AudioPlayer, _>(|player, _| {
        player.set_loading(&msg_id, fallback_duration_ms);
    });
    cx.refresh_windows();

    let load_id = msg_id.clone();
    let task = bridge.spawn(async move { service.load_media_bytes(&load_id, false).await });
    let tick_bridge = bridge.clone();

    cx.spawn(async move |cx| {
        let result = match task.await {
            Ok(inner) => inner,
            Err(err) => Err(anyhow::anyhow!("audio load task failed: {err}")),
        };
        cx.update(|cx| {
            if !cx.has_global::<AudioPlayer>() {
                return;
            }
            let still_loading = cx.update_global::<AudioPlayer, _>(|player, _| {
                is_active_loading(&player.snapshot(), &msg_id)
            });
            if !still_loading {
                return;
            }
            match result {
                Ok(bytes) => {
                    cx.update_global::<AudioPlayer, _>(|player, _| {
                        player.send(AudioCommand::Play {
                            msg_id,
                            bytes,
                            fallback_duration_ms,
                        });
                    });
                    ensure_ticker(tick_bridge, cx);
                }
                Err(err) => {
                    cx.update_global::<AudioPlayer, _>(|player, _| {
                        player.set_error(&msg_id, format!("โหลดเสียงไม่สำเร็จ: {err}"));
                    });
                }
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

fn ensure_ticker(bridge: TokioBridge, cx: &mut App) {
    let start = cx.update_global::<AudioPlayer, _>(|player, _| {
        if player.ticker_running {
            false
        } else {
            player.ticker_running = true;
            true
        }
    });
    if !start {
        return;
    }

    cx.spawn(async move |cx| {
        loop {
            let _ = bridge
                .spawn(async { tokio::time::sleep(Duration::from_millis(250)).await })
                .await;
            let keep_going = cx.update(|cx| {
                if !cx.has_global::<AudioPlayer>() {
                    return false;
                }
                let status = cx.update_global::<AudioPlayer, _>(|player, _| {
                    player.snapshot().status
                });
                cx.refresh_windows();
                if matches!(status, AudioStatus::Playing | AudioStatus::Loading) {
                    true
                } else {
                    cx.update_global::<AudioPlayer, _>(|player, _| {
                        player.ticker_running = false;
                    });
                    false
                }
            });
            if !keep_going {
                break;
            }
        }
    })
    .detach();
}

/// Formats an audio duration in milliseconds (`"0:07"`, `"1:23"`, `"1:02:03"`).
pub fn format_audio_duration(ms: u64) -> String {
    let total_secs = ms / 1000;
    let h = total_secs / 3600;
    let mm = (total_secs % 3600) / 60;
    let ss = total_secs % 60;
    if h > 0 {
        format!("{h}:{mm:02}:{ss:02}")
    } else {
        format!("{mm}:{ss:02}")
    }
}

/// Computes normalized progress `[0.0, 1.0]` for the audio progress bar.
pub fn progress_ratio(position_ms: u64, duration_ms: Option<u64>) -> f32 {
    let Some(dur) = duration_ms.filter(|d| *d > 0) else {
        return 0.0;
    };
    (position_ms as f32 / dur as f32).clamp(0.0, 1.0)
}

/// Callback invoked when the user clicks the play/pause button.
pub type AudioToggleCallback = std::rc::Rc<dyn Fn(String, Option<u64>, &mut gpui::Window, &mut App)>;

/// Renders an inline native audio message player inside a chat bubble.
pub fn render_audio_player(
    msg_id: &str,
    duration_ms: Option<u64>,
    mine: bool,
    theme: Theme,
    on_toggle: AudioToggleCallback,
    cx: &mut App,
) -> AnyElement {
    let (status, pos_ms, total_ms) = if cx.has_global::<AudioPlayer>() {
        cx.update_global::<AudioPlayer, _>(|player, _| {
            player.status_for(msg_id, duration_ms)
        })
    } else {
        (AudioStatus::Idle, 0, duration_ms)
    };

    let fg: Hsla = if mine {
        theme.outgoing_text
    } else {
        theme.primary
    };
    let track_bg = if mine {
        gpui::hsla(0.0, 0.0, 0.0, 0.16)
    } else {
        theme.field
    };
    let fill_bg = if mine {
        rgb(0x111a11).into()
    } else {
        theme.line_green
    };
    let btn_bg = if mine {
        gpui::hsla(0.0, 0.0, 0.0, 0.14)
    } else {
        theme.line_green
    };
    let btn_fg = if mine { fg } else { rgb(0xffffff).into() };

    let btn_content: AnyElement = match &status {
        AudioStatus::Playing => icon(IconName::Pause, 13.0, btn_fg).into_any_element(),
        AudioStatus::Loading => div().text_size(px(12.0)).text_color(btn_fg).child("…").into_any_element(),
        _ => icon(IconName::Play, 13.0, btn_fg).into_any_element(),
    };
    let ratio = progress_ratio(pos_ms, total_ms);
    let label = match &status {
        AudioStatus::Error(err) => err.clone(),
        AudioStatus::Loading => "กำลังโหลดเสียง…".into(),
        AudioStatus::Playing | AudioStatus::Paused => match total_ms {
            Some(dur) if dur > 0 => {
                format!("{} / {}", format_audio_duration(pos_ms), format_audio_duration(dur))
            }
            _ => format_audio_duration(pos_ms),
        },
        AudioStatus::Idle => total_ms
            .filter(|d| *d > 0)
            .map(format_audio_duration)
            .unwrap_or_else(|| "ข้อความเสียง".into()),
    };

    let id_owned = msg_id.to_string();
    let toggle_btn = div()
        .id(format!("audio-btn-{msg_id}"))
        .size(px(32.0))
        .flex_shrink_0()
        .rounded_full()
        .bg(btn_bg)
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.0))
        .font_weight(FontWeight::BOLD)
        .text_color(btn_fg)
        .hover(|s| s.opacity(0.88))
        .on_click(move |_, window, cx| {
            on_toggle(id_owned.clone(), duration_ms, window, cx);
        })
        .child(btn_content);

    let bar_width = 148.0;
    let fill_width = (bar_width * ratio).clamp(0.0, bar_width);

    div()
        .w(px(212.0))
        .py(px(3.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(toggle_btn)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(
                    div()
                        .w(px(bar_width))
                        .h(px(4.0))
                        .rounded_full()
                        .bg(track_bg)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(px(fill_width))
                                .rounded_full()
                                .bg(fill_bg),
                        ),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.0))
                        .text_color(fg)
                        .opacity(0.78)
                        .child(label),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_audio_durations() {
        assert_eq!(format_audio_duration(0), "0:00");
        assert_eq!(format_audio_duration(7_400), "0:07");
        assert_eq!(format_audio_duration(83_000), "1:23");
        assert_eq!(format_audio_duration(3_723_000), "1:02:03");
    }

    #[test]
    fn computes_clamped_progress_ratio() {
        assert_eq!(progress_ratio(0, None), 0.0);
        assert_eq!(progress_ratio(500, Some(0)), 0.0);
        assert!((progress_ratio(500, Some(1000)) - 0.5).abs() < 1e-4);
        assert_eq!(progress_ratio(2500, Some(1000)), 1.0);
    }

    #[test]
    fn ignores_stale_audio_load_completions() {
        let mut snap = AudioSnapshot {
            msg_id: Some("m2".into()),
            status: AudioStatus::Loading,
            ..AudioSnapshot::default()
        };
        assert!(!is_active_loading(&snap, "m1"));
        assert!(is_active_loading(&snap, "m2"));
        snap.status = AudioStatus::Paused;
        assert!(!is_active_loading(&snap, "m2"));
    }
}
