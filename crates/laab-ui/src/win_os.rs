//! Windows native desktop integration (Phase 14):
//! - System tray icon (`Shell_NotifyIconW`) with left-click show/hide and Thai right-click menu
//! - Single-instance lock (`Local\tech.softnetics.laab.single`) + `WM_COPYDATA` URI forwarding
//! - `laab://chat/<id>?message=<msg>` deep-link parsing and `HKCU\Software\Classes\laab` registration
//! - Taskbar unread badge overlay (`ITaskbarList3::SetOverlayIcon`)
//! - Window size/position/maximized persistence in SQLite `kv` table

use gpui::{App, Bounds, WindowBounds, point, px, size};
use laab_core::store::Store;
use serde::{Deserialize, Serialize};

/// SQLite `kv` key for the persisted main window bounds.
pub const WINDOW_STATE_KV_KEY: &str = "ui_window_state";
/// SQLite `kv` key controlling whether closing the main window hides it to tray.
pub const CLOSE_TO_TRAY_KV_KEY: &str = "ui_close_to_tray";

/// Named mutex preventing multiple live instances of LAAB on Windows.
pub const SINGLE_INSTANCE_MUTEX: &str = "Local\\tech.softnetics.laab.single";
/// Separate mutex for `--demo` so demo runs don't collide with a live instance.
pub const SINGLE_INSTANCE_MUTEX_DEMO: &str = "Local\\tech.softnetics.laab.single.demo";

/// Commands delivered from the Win32 tray / single-instance IPC thread to GPUI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WinOsCommand {
    Show,
    ToggleShowHide,
    OpenDeepLink(String),
    Quit,
}

/// Parsed `laab://chat/<chat_id>?message=<message_id>` deep link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepLink {
    pub chat_id: String,
    pub message_id: Option<String>,
}

/// Persisted logical window bounds stored in SQLite `kv`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedWindowState {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
}

/// Parses `laab://chat/<chatId>?message=<messageId>` matching `desktop/src-tauri/src/lib.rs`.
pub fn parse_deep_link(raw: &str) -> Option<DeepLink> {
    let url = url::Url::parse(raw.trim()).ok()?;
    if url.scheme() != "laab" || url.host_str() != Some("chat") {
        return None;
    }
    let chat_id = url
        .path_segments()
        .and_then(|mut s| s.next())
        .filter(|s| !s.is_empty())
        .map(laab_core::media::decode)
        .filter(|s| !s.is_empty())?;
    let message_id = url
        .query_pairs()
        .find(|(k, _)| k == "message")
        .map(|(_, v)| v.to_string())
        .filter(|v| !v.is_empty());
    Some(DeepLink {
        chat_id,
        message_id,
    })
}

/// Extracts the first `laab://...` URI from command-line arguments.
pub fn extract_deep_link_arg(args: impl IntoIterator<Item = String>) -> Option<String> {
    args.into_iter()
        .find(|arg| arg.to_ascii_lowercase().starts_with("laab://"))
}

/// Formats the tray hover tooltip with the unread count.
pub fn format_tray_tooltip(unread: i64) -> String {
    if unread <= 0 {
        "LAAB".to_string()
    } else if unread > 999 {
        "LAAB (999+ ข้อความยังไม่อ่าน)".to_string()
    } else {
        format!("LAAB ({unread} ข้อความยังไม่อ่าน)")
    }
}

/// Formats the compact unread badge label drawn onto the 16×16 taskbar overlay icon.
pub fn format_overlay_label(unread: i64) -> Option<String> {
    if unread <= 0 {
        None
    } else if unread > 9 {
        Some("9+".to_string())
    } else {
        Some(unread.to_string())
    }
}

/// Loads persisted main window geometry from SQLite `kv`.
pub fn load_window_state(store: &Store) -> Option<SavedWindowState> {
    let raw = store.get_kv(WINDOW_STATE_KV_KEY).ok().flatten()?;
    let state: SavedWindowState = serde_json::from_str(&raw).ok()?;
    sanitize_window_state(state)
}

/// Saves main window geometry to SQLite `kv`.
pub fn save_window_state(store: &Store, state: &SavedWindowState) {
    if let Some(clean) = sanitize_window_state(state.clone())
        && let Ok(json) = serde_json::to_string(&clean)
    {
        let _ = store.set_kv(WINDOW_STATE_KV_KEY, &json);
    }
}

/// Rejects invalid, minimized (`-32000`), or absurdly large saved bounds.
pub fn sanitize_window_state(state: SavedWindowState) -> Option<SavedWindowState> {
    if !state.x.is_finite()
        || !state.y.is_finite()
        || !state.width.is_finite()
        || !state.height.is_finite()
    {
        return None;
    }
    if state.width < 200.0 || state.height < 200.0 || state.width > 16_000.0 || state.height > 16_000.0
    {
        return None;
    }
    if state.x < -16_000.0 || state.y < -16_000.0 || state.x > 16_000.0 || state.y > 16_000.0 {
        return None;
    }
    Some(state)
}

/// Converts a GPUI [`WindowBounds`] into [`SavedWindowState`], skipping fullscreen
/// or minimized states so the previous usable geometry is preserved.
pub fn saved_state_from_gpui(bounds: WindowBounds) -> Option<SavedWindowState> {
    let (rect, maximized) = match bounds {
        WindowBounds::Windowed(b) => (b, false),
        WindowBounds::Maximized(b) => (b, true),
        WindowBounds::Fullscreen(_) => return None,
    };
    let state = SavedWindowState {
        x: f32::from(rect.origin.x),
        y: f32::from(rect.origin.y),
        width: f32::from(rect.size.width),
        height: f32::from(rect.size.height),
        maximized,
    };
    sanitize_window_state(state)
}

/// Builds initial GPUI [`WindowBounds`] from saved state, clamping to minimum dimensions
/// and falling back to centered defaults when absent or invalid.
pub fn initial_window_bounds(
    saved: Option<&SavedWindowState>,
    default_width: f32,
    default_height: f32,
    min_width: f32,
    min_height: f32,
    cx: &App,
) -> WindowBounds {
    if let Some(s) = saved.cloned().and_then(sanitize_window_state) {
        let w = s.width.max(min_width);
        let h = s.height.max(min_height);
        let rect = Bounds::new(point(px(s.x), px(s.y)), size(px(w), px(h)));
        return if s.maximized {
            WindowBounds::Maximized(rect)
        } else {
            WindowBounds::Windowed(rect)
        };
    }
    let bounds = Bounds::centered(None, size(px(default_width), px(default_height)), cx);
    WindowBounds::Windowed(bounds)
}

/// Reads the `close_to_tray` setting from SQLite `kv` (defaults to `true`).
pub fn load_close_to_tray(store: &Store) -> bool {
    match store.get_kv(CLOSE_TO_TRAY_KV_KEY).ok().flatten().as_deref() {
        Some("0") | Some("false") => false,
        Some("1") | Some("true") => true,
        _ => true,
    }
}

/// Persists the `close_to_tray` setting to SQLite `kv`.
pub fn save_close_to_tray(store: &Store, enabled: bool) {
    let _ = store.set_kv(CLOSE_TO_TRAY_KV_KEY, if enabled { "1" } else { "0" });
}

/// Embedded application icon bytes from `desktop/src-tauri/icons/icon.ico`.
pub const APP_ICON_ICO: &[u8] = include_bytes!("../../../desktop/src-tauri/icons/icon.ico");

/// Selects the best matching image payload from an `.ico` file for `desired_px`.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub fn select_ico_frame(ico: &[u8], desired_px: u32) -> Option<&[u8]> {
    if ico.len() < 6 {
        return None;
    }
    let reserved = u16::from_le_bytes([ico[0], ico[1]]);
    let ico_type = u16::from_le_bytes([ico[2], ico[3]]);
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    if reserved != 0 || ico_type != 1 || count == 0 {
        return None;
    }
    let dir_end = 6usize.checked_add(count.checked_mul(16)?)?;
    if ico.len() < dir_end {
        return None;
    }

    let mut best: Option<(u32, bool, &[u8])> = None;
    for i in 0..count {
        let off = 6 + i * 16;
        let raw_w = ico[off] as u32;
        let raw_h = ico[off + 1] as u32;
        let w = if raw_w == 0 { 256 } else { raw_w };
        let h = if raw_h == 0 { 256 } else { raw_h };
        let size = u32::from_le_bytes([ico[off + 8], ico[off + 9], ico[off + 10], ico[off + 11]])
            as usize;
        let img_offset =
            u32::from_le_bytes([ico[off + 12], ico[off + 13], ico[off + 14], ico[off + 15]])
                as usize;
        let Some(end) = img_offset.checked_add(size) else {
            continue;
        };
        if end > ico.len() || size == 0 {
            continue;
        }
        let dim = w.max(h);
        let diff = dim.abs_diff(desired_px);
        let is_upscale = dim < desired_px;
        let slice = &ico[img_offset..end];
        let replace = match best {
            None => true,
            Some((best_diff, best_upscale, _)) => {
                // Prefer exact or downscaling over upscaling, then closest dimension.
                (best_upscale && !is_upscale) || (best_upscale == is_upscale && diff < best_diff)
            }
        };
        if replace {
            best = Some((diff, is_upscale, slice));
        }
    }
    best.map(|(_, _, slice)| slice)
}

/// Renders a 16×16 BGRA (premultiplied-compatible straight alpha) unread badge bitmap.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub fn render_overlay_badge_bgra(label: &str) -> [u8; 16 * 16 * 4] {
    let mut px_buf = [0u8; 16 * 16 * 4];
    // Badge circle centered at (7.5, 7.5), radius 7.2, color #ff334b (LINE unread red).
    let (cr, cg, cb) = (0xffu8, 0x33u8, 0x4bu8);
    let cx = 7.5f32;
    let cy = 7.5f32;
    let radius = 7.2f32;
    let border_outer = 7.8f32;

    for y in 0..16 {
        for x in 0..16 {
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= border_outer {
                let idx = (y * 16 + x) * 4;
                if dist <= radius {
                    let edge = (radius - dist + 0.5).clamp(0.0, 1.0);
                    px_buf[idx] = cb;
                    px_buf[idx + 1] = cg;
                    px_buf[idx + 2] = cr;
                    px_buf[idx + 3] = (edge * 255.0).round() as u8;
                } else {
                    // Thin white ring for legibility on dark/red taskbars.
                    let edge = (border_outer - dist + 0.5).clamp(0.0, 1.0);
                    px_buf[idx] = 255;
                    px_buf[idx + 1] = 255;
                    px_buf[idx + 2] = 255;
                    px_buf[idx + 3] = (edge * 220.0).round() as u8;
                }
            }
        }
    }

    // Minimal 5×7 / 3×5 crisp white glyph rasterizer for "0".."9" and "+".
    let chars: Vec<char> = label.chars().collect();
    let total_w: i32 = match chars.len() {
        1 => 5,
        _ => chars
            .iter()
            .map(|c| if *c == '+' { 3 } else { 4 })
            .sum::<i32>()
            + (chars.len() as i32 - 1),
    };
    let mut ox = (16 - total_w) / 2;
    let oy = 4;

    for (i, ch) in chars.iter().enumerate() {
        let (rows, w): (&[u8], i32) = if chars.len() == 1 {
            (glyph_5x7(*ch), 5)
        } else if *ch == '+' {
            (glyph_plus_3x5(), 3)
        } else {
            (glyph_4x7(*ch), 4)
        };
        let row_offset = if *ch == '+' { oy + 1 } else { oy };
        for (ry, bits) in rows.iter().enumerate() {
            for rx in 0..w {
                if (bits >> (w - 1 - rx)) & 1 == 1 {
                    let px_x = ox + rx;
                    let px_y = row_offset + ry as i32;
                    if (0..16).contains(&px_x) && (0..16).contains(&px_y) {
                        let idx = (px_y as usize * 16 + px_x as usize) * 4;
                        px_buf[idx] = 255;
                        px_buf[idx + 1] = 255;
                        px_buf[idx + 2] = 255;
                        px_buf[idx + 3] = 255;
                    }
                }
            }
        }
        ox += w + if i + 1 < chars.len() { 1 } else { 0 };
    }

    px_buf
}

fn glyph_5x7(c: char) -> &'static [u8] {
    match c {
        '0' => &[0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => &[0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => &[0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => &[0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => &[0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => &[0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => &[0b01110, 0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => &[0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => &[0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => &[0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110],
        _ => &[0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
    }
}

fn glyph_4x7(c: char) -> &'static [u8] {
    match c {
        '9' => &[0b0110, 0b1001, 0b1001, 0b0111, 0b0001, 0b0001, 0b0110],
        _ => &[0b0110, 0b1001, 0b1001, 0b0110, 0b1001, 0b1001, 0b0110],
    }
}

fn glyph_plus_3x5() -> &'static [u8] {
    &[0b000, 0b010, 0b111, 0b010, 0b000]
}

/// Extracts the raw Win32 `HWND` value as `isize` from a GPUI window.
#[cfg(target_os = "windows")]
pub fn hwnd_from_window(window: &gpui::Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}

#[cfg(not(target_os = "windows"))]
pub fn hwnd_from_window(_window: &gpui::Window) -> Option<isize> {
    None
}

// ---------------------------------------------------------------------------
// Windows implementation
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
mod imp {
    use std::cell::Cell;
    use std::ffi::c_void;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
    use std::thread::{self, JoinHandle};

    use anyhow::{Context, Result};
    use tokio::sync::mpsc;
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT,
        POINT, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{
        CreateBitmap, DeleteObject, HBITMAP, HGDIOBJ,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegSetValueExW,
    };
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::Shell::{
        ITaskbarList3, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NOTIFY_ICON_DATA_FLAGS, NOTIFYICONDATAW, Shell_NotifyIconW, TaskbarList,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, AppendMenuW, CreateIconFromResourceEx, CreateIconIndirect,
        CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow,
        DispatchMessageW, FindWindowExW, GetCursorPos, GetMessageW, HICON,
        ICONINFO, IsIconic, IsWindowVisible, LoadIconW, MF_SEPARATOR, MF_STRING, MSG,
        PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SMTO_ABORTIFHUNG,
        SMTO_NORMAL, SW_HIDE, SW_RESTORE, SW_SHOW, SendMessageTimeoutW, SetForegroundWindow,
        ShowWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON,
        TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_COMMAND,
        WM_COPYDATA, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP,
        WNDCLASSW,
    };
    use windows::core::{PCWSTR, w};

    use super::{
        APP_ICON_ICO, SINGLE_INSTANCE_MUTEX, SINGLE_INSTANCE_MUTEX_DEMO, WinOsCommand,
        format_overlay_label, format_tray_tooltip, render_overlay_badge_bgra, select_ico_frame,
    };

    const IPC_CLASS_LIVE: &str = "LAAB_MessageWindowClass";
    const IPC_CLASS_DEMO: &str = "LAAB_MessageWindowClass_Demo";

    const COPYDATA_MAGIC: usize = 0x4C41_4142; // "LAAB"
    const TRAY_ICON_ID: u32 = 1;
    const WM_TRAY_CALLBACK: u32 = WM_APP + 101;
    const WM_APP_SET_UNREAD: u32 = WM_APP + 102;
    const WM_APP_SHUTDOWN: u32 = WM_APP + 103;
    const ID_TRAY_SHOW: usize = 1001;
    const ID_TRAY_QUIT: usize = 1002;

    static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);

    fn wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn copy_wide_fixed<const N: usize>(dst: &mut [u16; N], s: &str) {
        dst.fill(0);
        for (i, unit) in s.encode_utf16().take(N - 1).enumerate() {
            dst[i] = unit;
        }
    }

    fn ipc_class_name(demo: bool) -> &'static str {
        if demo { IPC_CLASS_DEMO } else { IPC_CLASS_LIVE }
    }

    /// Holds the Windows named mutex for the lifetime of the primary process.
    pub struct SingleInstanceGuard {
        handle: HANDLE,
    }

    impl Drop for SingleInstanceGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }

    /// Acquires the single-instance named mutex. If another instance is already running,
    /// forwards `deep_link` (or a `SHOW` request) to it via `WM_COPYDATA` and returns `None`.
    /// When restarted by the portable self-updater (`LAAB_UPDATE_RESTART_WAIT`), retries
    /// briefly so the exiting older process can release the mutex first.
    pub fn acquire_single_instance(
        demo: bool,
        deep_link: Option<&str>,
    ) -> Option<SingleInstanceGuard> {
        let name = if demo {
            SINGLE_INSTANCE_MUTEX_DEMO
        } else {
            SINGLE_INSTANCE_MUTEX
        };
        let wide = wide_null(name);
        let max_attempts = if std::env::var_os(laab_core::updater::UPDATE_RESTART_WAIT_ENV).is_some()
        {
            60
        } else {
            1
        };

        for attempt in 0..max_attempts {
            let handle = unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) }.ok()?;
            let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            if !already_exists {
                return Some(SingleInstanceGuard { handle });
            }
            unsafe {
                let _ = CloseHandle(handle);
            }
            if attempt + 1 < max_attempts {
                thread::sleep(std::time::Duration::from_millis(50));
            }
        }

        notify_existing_instance(demo, deep_link);
        None
    }

    fn notify_existing_instance(demo: bool, deep_link: Option<&str>) {
        let class_wide = wide_null(ipc_class_name(demo));
        let hwnd = unsafe { FindWindowExW(None, None, PCWSTR(class_wide.as_ptr()), None) };
        let Ok(hwnd) = hwnd else {
            return;
        };
        if hwnd.0.is_null() {
            return;
        }

        // Allow the existing instance to come to the foreground.
        unsafe {
            let _ = AllowSetForegroundWindow(u32::MAX);
        }

        let payload = match deep_link {
            Some(uri) => format!("OPEN:{uri}"),
            None => "SHOW".to_string(),
        };
        let bytes = payload.as_bytes();
        let cds = COPYDATASTRUCT {
            dwData: COPYDATA_MAGIC,
            cbData: bytes.len() as u32,
            lpData: bytes.as_ptr() as *mut c_void,
        };
        let mut result = 0usize;
        unsafe {
            let _ = SendMessageTimeoutW(
                hwnd,
                WM_COPYDATA,
                WPARAM(0),
                LPARAM(&cds as *const COPYDATASTRUCT as isize),
                SMTO_ABORTIFHUNG | SMTO_NORMAL,
                2000,
                Some(&mut result),
            );
        }
    }

    /// Registers `HKCU\Software\Classes\laab` for the current executable.
    pub fn register_deep_link_protocol() -> Result<()> {
        let exe = std::env::current_exe().context("resolve current executable path")?;
        let exe_str = exe.to_string_lossy();
        let command = format!("\"{exe_str}\" \"%1\"");
        let icon = format!("\"{exe_str}\",0");

        set_reg_sz("Software\\Classes\\laab", None, "URL:LAAB Protocol")?;
        set_reg_sz("Software\\Classes\\laab", Some("URL Protocol"), "")?;
        set_reg_sz("Software\\Classes\\laab\\DefaultIcon", None, &icon)?;
        set_reg_sz(
            "Software\\Classes\\laab\\shell\\open\\command",
            None,
            &command,
        )?;
        Ok(())
    }

    fn set_reg_sz(subkey: &str, value_name: Option<&str>, data: &str) -> Result<()> {
        let subkey_w = wide_null(subkey);
        let mut key = HKEY::default();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                Some(0),
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut key,
                None,
            )
        };
        if status.is_err() {
            anyhow::bail!("RegCreateKeyExW({subkey}) failed: {status:?}");
        }
        let val_w = value_name.map(wide_null);
        let data_w = wide_null(data);
        let data_bytes =
            unsafe { std::slice::from_raw_parts(data_w.as_ptr() as *const u8, data_w.len() * 2) };
        let set_res = unsafe {
            RegSetValueExW(
                key,
                val_w
                    .as_ref()
                    .map(|v| PCWSTR(v.as_ptr()))
                    .unwrap_or(PCWSTR::null()),
                Some(0),
                REG_SZ,
                Some(data_bytes),
            )
        };
        unsafe {
            let _ = RegCloseKey(key);
        }
        if set_res.is_err() {
            anyhow::bail!("RegSetValueExW({subkey}) failed: {set_res:?}");
        }
        Ok(())
    }

    pub fn show_and_focus_window(hwnd_isize: isize) {
        let hwnd = HWND(hwnd_isize as *mut c_void);
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }

    pub fn hide_window(hwnd_isize: isize) {
        let hwnd = HWND(hwnd_isize as *mut c_void);
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }

    pub fn is_window_visible(hwnd_isize: isize) -> bool {
        let hwnd = HWND(hwnd_isize as *mut c_void);
        unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() }
    }

    pub fn set_window_dark_mode(hwnd_isize: isize, dark: bool) {
        use windows::Win32::Graphics::Dwm::{
            DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE, DwmSetWindowAttribute,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
        };
        if hwnd_isize == 0 {
            return;
        }
        let hwnd = HWND(hwnd_isize as *mut c_void);
        let value: i32 = if dark { 1 } else { 0 };
        unsafe {
            let hr = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&value as *const i32).cast::<c_void>(),
                std::mem::size_of::<i32>() as u32,
            );
            if hr.is_err() {
                // Older Windows 10 builds (1809/1903/1909) use attribute 19.
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWINDOWATTRIBUTE(19),
                    (&value as *const i32).cast::<c_void>(),
                    std::mem::size_of::<i32>() as u32,
                );
            }
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }

    struct TrayContext {
        tx: mpsc::UnboundedSender<WinOsCommand>,
        main_hwnd: HWND,
        ipc_hwnd: HWND,
        tray_icon: HICON,
        unread: Arc<AtomicI64>,
        taskbar: Option<ITaskbarList3>,
        overlay_icon: HICON,
        tray_added: bool,
    }

    impl TrayContext {
        fn add_tray_icon(&mut self) {
            let mut nid = self.build_nid(NIF_ICON | NIF_MESSAGE | NIF_TIP);
            let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &mut nid) }.as_bool();
            self.tray_added = ok;
            if !ok {
                tracing::warn!("Shell_NotifyIconW(NIM_ADD) failed");
            }
        }

        fn update_tooltip(&self) {
            if !self.tray_added {
                return;
            }
            let mut nid = self.build_nid(NIF_TIP);
            unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &mut nid);
            }
        }

        fn remove_tray_icon(&mut self) {
            if !self.tray_added {
                return;
            }
            let mut nid = self.build_nid(NOTIFY_ICON_DATA_FLAGS(0));
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &mut nid);
            }
            self.tray_added = false;
        }

        fn build_nid(&self, flags: NOTIFY_ICON_DATA_FLAGS) -> NOTIFYICONDATAW {
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.ipc_hwnd,
                uID: TRAY_ICON_ID,
                uFlags: flags,
                uCallbackMessage: WM_TRAY_CALLBACK,
                hIcon: self.tray_icon,
                ..Default::default()
            };
            let tip = format_tray_tooltip(self.unread.load(Ordering::Relaxed));
            copy_wide_fixed(&mut nid.szTip, &tip);
            nid
        }

        fn update_overlay_badge(&mut self) {
            let count = self.unread.load(Ordering::Relaxed);
            self.update_tooltip();
            let Some(taskbar) = self.taskbar.as_ref() else {
                return;
            };
            if self.main_hwnd.0.is_null() {
                return;
            }

            if !self.overlay_icon.0.is_null() {
                unsafe {
                    let _ = DestroyIcon(self.overlay_icon);
                }
                self.overlay_icon = HICON::default();
            }

            if let Some(label) = format_overlay_label(count) {
                let icon = create_badge_hicon(&label);
                let desc = wide_null(&format!("{count} unread"));
                unsafe {
                    let _ = taskbar.SetOverlayIcon(self.main_hwnd, icon, PCWSTR(desc.as_ptr()));
                }
                self.overlay_icon = icon;
            } else {
                unsafe {
                    let _ = taskbar.SetOverlayIcon(self.main_hwnd, HICON::default(), w!(""));
                }
            }
        }

        fn show_context_menu(&self) {
            unsafe {
                let Ok(menu) = CreatePopupMenu() else {
                    return;
                };
                let open_label = wide_null("เปิด LAAB");
                let quit_label = wide_null("ออกจากโปรแกรม");
                let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_SHOW, PCWSTR(open_label.as_ptr()));
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_QUIT, PCWSTR(quit_label.as_ptr()));

                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = SetForegroundWindow(self.ipc_hwnd);
                let _ = TrackPopupMenu(
                    menu,
                    TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN,
                    pt.x,
                    pt.y,
                    Some(0),
                    self.ipc_hwnd,
                    None,
                );
                let _ = PostMessageW(Some(self.ipc_hwnd), WM_NULL, WPARAM(0), LPARAM(0));
                let _ = DestroyMenu(menu);
            }
        }
    }

    impl Drop for TrayContext {
        fn drop(&mut self) {
            self.remove_tray_icon();
            if !self.overlay_icon.0.is_null() {
                unsafe {
                    let _ = DestroyIcon(self.overlay_icon);
                }
                self.overlay_icon = HICON::default();
            }
            if !self.tray_icon.0.is_null() {
                unsafe {
                    let _ = DestroyIcon(self.tray_icon);
                }
                self.tray_icon = HICON::default();
            }
        }
    }

    fn load_tray_hicon() -> HICON {
        if let Some(frame) = select_ico_frame(APP_ICON_ICO, 32) {
            let icon = unsafe {
                CreateIconFromResourceEx(frame, true, 0x0003_0000, 32, 32, Default::default())
            };
            if let Ok(h) = icon
                && !h.0.is_null()
            {
                return h;
            }
        }
        unsafe { LoadIconW(None, windows::Win32::UI::WindowsAndMessaging::IDI_APPLICATION) }
            .unwrap_or_default()
    }

    fn create_badge_hicon(label: &str) -> HICON {
        let bgra = render_overlay_badge_bgra(label);
        let mask = [0u8; 16 * 2]; // 16 rows × 2 bytes per row (AND mask all 0 = use alpha channel)
        unsafe {
            let color_bmp: HBITMAP = CreateBitmap(16, 16, 1, 32, Some(bgra.as_ptr() as *const c_void));
            let mask_bmp: HBITMAP = CreateBitmap(16, 16, 1, 1, Some(mask.as_ptr() as *const c_void));
            let info = ICONINFO {
                fIcon: true.into(),
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: mask_bmp,
                hbmColor: color_bmp,
            };
            let hicon = CreateIconIndirect(&info).unwrap_or_default();
            let _ = DeleteObject(HGDIOBJ(color_bmp.0));
            let _ = DeleteObject(HGDIOBJ(mask_bmp.0));
            hicon
        }
    }

    // Stored per-thread because our IPC window lives on one dedicated Win32 thread.
    thread_local! {
        static ACTIVE_CTX: Cell<*mut TrayContext> = const { Cell::new(std::ptr::null_mut()) };
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let taskbar_created = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);

        let with_ctx = |f: &dyn Fn(&mut TrayContext)| {
            ACTIVE_CTX.with(|cell| {
                let ptr = cell.get();
                if !ptr.is_null() {
                    // SAFETY: `ptr` is valid on this thread while the message loop runs.
                    unsafe { f(&mut *ptr) };
                }
            });
        };

        if taskbar_created != 0 && msg == taskbar_created {
            with_ctx(&|ctx| ctx.add_tray_icon());
            return LRESULT(0);
        }

        match msg {
            WM_TRAY_CALLBACK => {
                let mouse_msg = (lparam.0 & 0xffff) as u32;
                match mouse_msg {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                        with_ctx(&|ctx| {
                            let _ = ctx.tx.send(WinOsCommand::ToggleShowHide);
                        });
                    }
                    WM_RBUTTONUP => {
                        with_ctx(&|ctx| ctx.show_context_menu());
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                let id = wparam.0 & 0xffff;
                with_ctx(&|ctx| match id {
                    ID_TRAY_SHOW => {
                        let _ = ctx.tx.send(WinOsCommand::Show);
                    }
                    ID_TRAY_QUIT => {
                        let _ = ctx.tx.send(WinOsCommand::Quit);
                    }
                    _ => {}
                });
                LRESULT(0)
            }
            WM_COPYDATA => {
                if lparam.0 == 0 {
                    return LRESULT(0);
                }
                let cds = unsafe { &*(lparam.0 as *const COPYDATASTRUCT) };
                if cds.dwData == COPYDATA_MAGIC && !cds.lpData.is_null() && cds.cbData > 0 {
                    let bytes = unsafe {
                        std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize)
                    };
                    if let Ok(text) = std::str::from_utf8(bytes) {
                        with_ctx(&|ctx| {
                            if let Some(uri) = text.strip_prefix("OPEN:") {
                                let _ = ctx.tx.send(WinOsCommand::OpenDeepLink(uri.to_string()));
                            } else if text == "SHOW" {
                                let _ = ctx.tx.send(WinOsCommand::Show);
                            }
                        });
                    }
                }
                LRESULT(1)
            }
            WM_APP_SET_UNREAD => {
                with_ctx(&|ctx| ctx.update_overlay_badge());
                LRESULT(0)
            }
            WM_APP_SHUTDOWN => {
                with_ctx(&|ctx| ctx.remove_tray_icon());
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    /// Background handle owning the Windows System Tray, Taskbar overlay badge,
    /// and single-instance `WM_COPYDATA` receiver window.
    pub struct WinOsHandle {
        ipc_hwnd: isize,
        unread: Arc<AtomicI64>,
        thread: Option<JoinHandle<()>>,
    }

    impl WinOsHandle {
        pub fn start(
            demo: bool,
            main_hwnd: isize,
            initial_unread: i64,
        ) -> (Self, mpsc::UnboundedReceiver<WinOsCommand>) {
            let (tx, rx) = mpsc::unbounded_channel();
            let unread = Arc::new(AtomicI64::new(initial_unread));
            let unread_thread = unread.clone();
            let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<isize>(1);

            let thread = thread::Builder::new()
                .name("laab-win-os".into())
                .spawn(move || {
                    unsafe {
                        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                    }
                    let taskbar_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
                    TASKBAR_CREATED_MSG.store(taskbar_msg, Ordering::Relaxed);

                    let class_w = wide_null(ipc_class_name(demo));
                    let hinstance: HINSTANCE = unsafe { GetModuleHandleW(None) }
                        .map(Into::into)
                        .unwrap_or_default();
                    let wc = WNDCLASSW {
                        lpfnWndProc: Some(wnd_proc),
                        hInstance: hinstance,
                        lpszClassName: PCWSTR(class_w.as_ptr()),
                        ..Default::default()
                    };
                    unsafe {
                        let _ = RegisterClassW(&wc);
                    }

                    // Use a hidden top-level window (parent = None, no WS_VISIBLE) instead of
                    // HWND_MESSAGE so Windows delivers broadcast messages like `TaskbarCreated`
                    // when explorer.exe restarts.
                    let ipc_hwnd = unsafe {
                        CreateWindowExW(
                            WINDOW_EX_STYLE(0),
                            PCWSTR(class_w.as_ptr()),
                            w!("LAAB_IPC"),
                            WINDOW_STYLE(0),
                            0,
                            0,
                            0,
                            0,
                            None,
                            None,
                            Some(hinstance),
                            None,
                        )
                    };
                    let Ok(ipc_hwnd) = ipc_hwnd else {
                        let _ = ready_tx.send(0);
                        unsafe { CoUninitialize() };
                        return;
                    };

                    let taskbar: Option<ITaskbarList3> = unsafe {
                        CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)
                            .ok()
                            .and_then(|t: ITaskbarList3| t.HrInit().ok().map(|_| t))
                    };

                    let ctx = Box::new(TrayContext {
                        tx,
                        main_hwnd: HWND(main_hwnd as *mut c_void),
                        ipc_hwnd,
                        tray_icon: load_tray_hicon(),
                        unread: unread_thread,
                        taskbar,
                        overlay_icon: HICON::default(),
                        tray_added: false,
                    });
                    let ctx_ptr = Box::into_raw(ctx);
                    ACTIVE_CTX.with(|cell| cell.set(ctx_ptr));
                    unsafe {
                        (*ctx_ptr).add_tray_icon();
                        (*ctx_ptr).update_overlay_badge();
                    }

                    let _ = ready_tx.send(ipc_hwnd.0 as isize);

                    let mut msg = MSG::default();
                    unsafe {
                        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }

                    ACTIVE_CTX.with(|cell| cell.set(std::ptr::null_mut()));
                    unsafe {
                        drop(Box::from_raw(ctx_ptr));
                        CoUninitialize();
                    }
                })
                .ok();

            let ipc_hwnd = ready_rx.recv().unwrap_or(0);
            (
                Self {
                    ipc_hwnd,
                    unread,
                    thread,
                },
                rx,
            )
        }

        /// Updates both the system tray tooltip and the taskbar overlay badge icon.
        pub fn set_unread(&self, unread: i64) {
            let prev = self.unread.swap(unread, Ordering::Relaxed);
            if prev == unread || self.ipc_hwnd == 0 {
                return;
            }
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(self.ipc_hwnd as *mut c_void)),
                    WM_APP_SET_UNREAD,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }

        /// Removes the tray icon and cleanly stops the background Win32 thread.
        pub fn shutdown(&mut self) {
            if self.ipc_hwnd != 0 {
                let hwnd = HWND(self.ipc_hwnd as *mut c_void);
                self.ipc_hwnd = 0;
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_APP_SHUTDOWN, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }

    impl Drop for WinOsHandle {
        fn drop(&mut self) {
            self.shutdown();
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use anyhow::Result;
    use tokio::sync::mpsc;

    use super::WinOsCommand;

    pub struct SingleInstanceGuard;

    pub fn acquire_single_instance(
        _demo: bool,
        _deep_link: Option<&str>,
    ) -> Option<SingleInstanceGuard> {
        Some(SingleInstanceGuard)
    }

    pub fn register_deep_link_protocol() -> Result<()> {
        Ok(())
    }

    pub fn show_and_focus_window(_hwnd_isize: isize) {}
    pub fn hide_window(_hwnd_isize: isize) {}
    pub fn is_window_visible(_hwnd_isize: isize) -> bool {
        true
    }
    pub fn set_window_dark_mode(_hwnd_isize: isize, _dark: bool) {}

    pub struct WinOsHandle;

    impl WinOsHandle {
        pub fn start(
            _demo: bool,
            _main_hwnd: isize,
            _initial_unread: i64,
        ) -> (Self, mpsc::UnboundedReceiver<WinOsCommand>) {
            let (_tx, rx) = mpsc::unbounded_channel();
            (Self, rx)
        }

        pub fn set_unread(&self, _unread: i64) {}
        pub fn shutdown(&mut self) {}
    }
}

pub use imp::{
    WinOsHandle, acquire_single_instance, hide_window, is_window_visible,
    register_deep_link_protocol, set_window_dark_mode, show_and_focus_window,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_deep_link_handles_chat_and_message() {
        let link = parse_deep_link("laab://chat/u12345?message=m987").expect("valid link");
        assert_eq!(link.chat_id, "u12345");
        assert_eq!(link.message_id.as_deref(), Some("m987"));

        let link_no_msg = parse_deep_link("laab://chat/room%20A").expect("encoded room");
        assert_eq!(link_no_msg.chat_id, "room A");
        assert_eq!(link_no_msg.message_id, None);

        let link_empty_msg = parse_deep_link("laab://chat/c1?message=").expect("empty msg ignored");
        assert_eq!(link_empty_msg.chat_id, "c1");
        assert_eq!(link_empty_msg.message_id, None);

        assert_eq!(parse_deep_link("https://chat/u1"), None);
        assert_eq!(parse_deep_link("laab://other/u1"), None);
        assert_eq!(parse_deep_link("laab://chat/"), None);
        assert_eq!(parse_deep_link("not a url"), None);
    }

    #[test]
    fn extract_deep_link_arg_finds_laab_uri() {
        let args = vec![
            "laab-ui.exe".to_string(),
            "--demo".to_string(),
            "LAAB://chat/c_design?message=m1".to_string(),
        ];
        assert_eq!(
            extract_deep_link_arg(args).as_deref(),
            Some("LAAB://chat/c_design?message=m1")
        );
        assert_eq!(
            extract_deep_link_arg(["laab-ui.exe".into(), "--demo".into()]),
            None
        );
    }

    #[test]
    fn tray_tooltip_and_overlay_label_format_counts() {
        assert_eq!(format_tray_tooltip(0), "LAAB");
        assert_eq!(format_tray_tooltip(-2), "LAAB");
        assert_eq!(format_tray_tooltip(5), "LAAB (5 ข้อความยังไม่อ่าน)");
        assert_eq!(format_tray_tooltip(1500), "LAAB (999+ ข้อความยังไม่อ่าน)");

        assert_eq!(format_overlay_label(0), None);
        assert_eq!(format_overlay_label(1), Some("1".into()));
        assert_eq!(format_overlay_label(9), Some("9".into()));
        assert_eq!(format_overlay_label(10), Some("9+".into()));
        assert_eq!(format_overlay_label(250), Some("9+".into()));
    }

    #[test]
    fn window_state_sanitizes_and_round_trips_kv() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = dir.path().join("test.sqlite");
        let store = Store::open(&db, None).expect("open store");
        assert_eq!(load_window_state(&store), None);
        assert!(load_close_to_tray(&store));

        let saved = SavedWindowState {
            x: 120.0,
            y: 80.0,
            width: 1280.0,
            height: 800.0,
            maximized: true,
        };
        save_window_state(&store, &saved);
        assert_eq!(load_window_state(&store), Some(saved));

        // Reject minimized / invalid bounds.
        assert_eq!(
            sanitize_window_state(SavedWindowState {
                x: -32000.0,
                y: -32000.0,
                width: 160.0,
                height: 28.0,
                maximized: false,
            }),
            None
        );
        assert_eq!(
            sanitize_window_state(SavedWindowState {
                x: f32::NAN,
                y: 0.0,
                width: 1000.0,
                height: 700.0,
                maximized: false,
            }),
            None
        );

        save_close_to_tray(&store, false);
        assert!(!load_close_to_tray(&store));
        save_close_to_tray(&store, true);
        assert!(load_close_to_tray(&store));
    }

    #[test]
    fn select_ico_frame_reads_embedded_app_icon() {
        let frame = select_ico_frame(APP_ICON_ICO, 32).expect("embedded icon frame");
        assert!(!frame.is_empty());
        assert_eq!(select_ico_frame(&[0, 1, 2], 32), None);
    }

    #[test]
    fn overlay_badge_bitmap_has_opaque_center_and_transparent_corners() {
        let buf = render_overlay_badge_bgra("3");
        // Corner (0, 0) should be fully transparent.
        assert_eq!(buf[3], 0);
        // Center (8, 8) should be opaque.
        let center_idx = (8 * 16 + 8) * 4;
        assert_eq!(buf[center_idx + 3], 255);
    }
}
