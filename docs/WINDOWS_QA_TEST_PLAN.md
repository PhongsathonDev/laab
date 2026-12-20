# แผนการทดสอบและตรวจจับบั๊กจริงบน Windows (LAAB Native Rust / GPUI)

> **เป้าหมาย:** ให้ AI อีกตัว (เช่น Helium High) รันแอปจริงบน Windows, กดใช้งานจริง, แคปภาพหน้าต่างมาดูด้วยตา (`read_file` บนไฟล์ `.png`), ตรวจ log + crash report, และ **แก้บั๊กที่เจอให้จบในแต่ละเฟส** ก่อนออก Release `windows-v0.1.1`
>
> **กฎความปลอดภัยสำคัญ (`AGENTS.md` + เงื่อนไขผู้ใช้):**
> - การทดสอบอัตโนมัติทั่วไปให้ใช้ `$env:LAAB_DEMO="1"` (ข้อมูลจำลองใน temp) หรือ `$env:LAAB_DATA_DIR="$env:TEMP\laab-qa-scratch"` เป็นหลัก
> - **หากต้องทดสอบส่งข้อความ/รูป/ไฟล์/สติกเกอร์/รีแอคชันกับบัญชี LINE จริง:** อนุญาตให้ทำ **เฉพาะในห้อง `Keep Memo` (LINE Keep) หรือห้องกลุ่มที่สร้างขึ้นใหม่ที่มีสมาชิกแค่ตัวผู้ใช้คนเดียวเท่านั้น** — **ห้ามส่ง ตอบกลับ รีแอค ยกเลิก ปิดเสียง หรือแก้ไขข้อความในห้องแชทของคนอื่นหรือกลุ่มอื่นเด็ดขาด**
> - ก่อนเริ่มรัน ให้ตั้ง `$env:RUSTUP_HOME="C:\Users\paper\.rustup"; $env:CARGO_HOME="C:\Users\paper\.cargo"` และตรวจสอบว่าไม่มี `laab.exe` ตัวจริงค้างอยู่ (กรณีทดสอบ demo จะใช้ mutex แยก `Local\tech.softnetics.laab.single.demo` ไม่ชนกับตัวจริง)

---

## คำสั่งมาตรฐานสำหรับส่งให้ AI ตรวจ (Copy-Paste ทุกครั้งที่ขึ้นแชทใหม่)

```text
อ่านแผนใน docs/WINDOWS_QA_TEST_PLAN.md และทำเฉพาะ **QA Phase X** เท่านั้น
กฎเหล็ก:
1. ใช้ LAAB_DEMO=1 หรือ LAAB_DATA_DIR ชั่วคราวเป็นหลัก; หากต้องเทสพิมพ์หรือส่งข้อความใน LINE จริง อนุญาตให้ทำเฉพาะในห้อง Keep Memo (LINE Keep) หรือกลุ่มใหม่ที่มีสมาชิกแค่เราคนเดียวเท่านั้น ห้ามยุ่งกับแชทคนอื่นเด็ดขาด
2. รันแอปจริง เก็บ screenshot (PNG) และเปิดดูด้วย read_file เพื่อตรวจความเรียบร้อยของ UI ทุกจุดในเฟส
3. เช็ก crash log และ stderr ทุกครั้งหลังทดสอบ
4. ถ้าเจอบั๊ก (panic, ค้าง, UI ซ้อนทับ, ปุ่มกดไม่ติด, warning) ให้แก้โค้ดทันที + เพิ่ม/รัน cargo test --workspace จนผ่านหมด แล้ว commit แยกชัดเจน
5. สรุปผลการทดสอบทุกข้อ (PASS / FIXED / ISSUE) พร้อมชี้ไฟล์ screenshot ที่แคปไว้
```

---

## เครื่องมือช่วยรันแอป + แคปหน้าจอหน้าต่าง LAAB อัตโนมัติ (ใช้ได้ทุก QA Phase)

AI สามารถรันสคริปต์ PowerShell นี้เพื่อเปิด `laab.exe --demo`, รอหน้าต่างขึ้น, แคปภาพเฉพาะหน้าต่าง LAAB ลง `%TEMP%\laab-qa\shot.png` แล้วใช้ `read_file` เปิดดูภาพจริงได้ทันที:

```powershell
# สร้างโฟลเดอร์เก็บภาพทดสอบ
$qaDir = "$env:TEMP\laab-qa"
New-Item -ItemType Directory -Force -Path $qaDir | Out-Null

# ฟังก์ชันแคปภาพหน้าต่างตาม Process ID
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class WinCap {
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int X, int Y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint dwFlags, uint dx, uint dy, uint dwData, UIntPtr dwExtraInfo);
    public static void Click(int x, int y) {
        SetCursorPos(x, y);
        System.Threading.Thread.Sleep(60);
        mouse_event(0x0002, 0, 0, 0, UIntPtr.Zero); // LEFTDOWN
        mouse_event(0x0004, 0, 0, 0, UIntPtr.Zero); // LEFTUP
    }
    public static void RightClick(int x, int y) {
        SetCursorPos(x, y);
        System.Threading.Thread.Sleep(60);
        mouse_event(0x0008, 0, 0, 0, UIntPtr.Zero); // RIGHTDOWN
        mouse_event(0x0010, 0, 0, 0, UIntPtr.Zero); // RIGHTUP
    }
}
"@

function Capture-AppWindow($proc, $outPng) {
    $proc.Refresh()
    $hwnd = $proc.MainWindowHandle
    if ($hwnd -eq [IntPtr]::Zero) { throw "Window handle not found" }
    [WinCap]::SetForegroundWindow($hwnd) | Out-Null
    Start-Sleep -Milliseconds 300
    $r = New-Object WinCap+RECT
    [WinCap]::GetWindowRect($hwnd, [ref]$r) | Out-Null
    $w = $r.Right - $r.Left
    $h = $r.Bottom - $r.Top
    $bmp = New-Object System.Drawing.Bitmap($w, $h)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($r.Left, $r.Top, 0, 0, $bmp.Size)
    $g.Dispose()
    $bmp.Save($outPng, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    return $r
}
```

> **ทิป:** หลังคลิกแต่ละจุดให้เช็ก `$proc.HasExited` (ถ้า `True` แปลว่าแอป crash!) และอ่านไฟล์ stderr log ที่ redirect ไว้ (`-RedirectStandardError "$qaDir\stderr.log"`) เพื่อดู panic message แบบเต็มๆ

---

## ภาพรวมเฟสการตรวจสอบ (6 QA Phases)

| QA Phase | ขอบเขตที่ตรวจ | วิธีตรวจหลัก |
| :--- | :--- | :--- |
| **QA Phase 1** | Static GPUI Safety Audit (Double-Lease, Overflow, UTF-8) | ตรวจโค้ดทั้ง 27 ไฟล์ใน `laab-ui` หาจุดเสี่ยง panic/ล้นกรอบ |
| **QA Phase 2** | App Boot, Login/QR View, Theme Light/Dark & Rail | รันแอปจริง + แคปภาพ + ตรวจสี/ฟอนต์ไทย/เมนู Rail |
| **QA Phase 3** | Chat List, Folders, Context Menu & Bookmarks | คลิกจริงทุกรายการ/โฟลเดอร์/คลิกขวา/บุ๊กมาร์ก + แคปภาพ |
| **QA Phase 4** | Chat View, Announcements, Timeline, Media & Viewer | เปิดทุกห้อง demo, กางประกาศ, เปิด Viewer, คลิกขวาข้อความ, Reactions, Forward |
| **QA Phase 5** | Composer (Thai/Mention/Stickers) & Search (`Ctrl+K`/`Ctrl+F`) | พิมพ์ส่งข้อความจริง, เปิดสติกเกอร์, ทดสอบค้นหาทั้งแอปและในห้อง |
| **QA Phase 6** | Calendar, Profile/Group Sheets, Tray, Single-Instance & Perf | เปิดหน้าต่างรองทั้งหมด, ทดสอบ Tray/Mutex, วัด RAM/Startup |
| **QA Phase 7** | UI Icon Polish — เปลี่ยน Emoji UI เป็น SVG Vector แบบ LINE | ย้าย SVG จาก `desktop/src/components/Icons.tsx` เข้า GPUI `AssetSource` + แทนที่ emoji ทั่วแอป |

---

## รายละเอียดแต่ละเฟส

### QA Phase 1: Static GPUI Safety & Layout Audit (กวาดจุดเสี่ยง Crash ทั้งหมดก่อน)
**เป้าหมาย:** ตรวจโค้ดฝั่ง `crates/laab-ui/src/` ทั้งหมดเพื่อกำจัดบั๊ก 3 ประเภทที่มักเจอใน GPUI ก่อนเริ่มคลิกจริง

- **จุดที่ต้องตรวจทุกไฟล์ใน `crates/laab-ui/src/`:**
  1. **GPUI Double-Lease (`entity_map.rs:192`):** หาทุกจุดที่ Parent Entity (กำลังถูก lease อยู่ในเมธอด `&mut self` หรือ `cx.listener`) เรียก `child.update(cx, ...)` แล้ว `child` ดันเรียก `cx.emit(...)` กลับมาที่ Parent หรือเรียก `Rc` callback ที่ไป `.update()` ซ้ำบน entity เดิม
     - ตรวจเฉพาะเจาะจงใน: `views/chat_list.rs`, `views/chat_view.rs`, `views/timeline.rs`, `views/composer.rs`, `views/search_palette.rs`, `views/forward_sheet.rs`, `views/profile_sheet.rs`, `views/group_sheet.rs`, `views/calendar.rs`, `views/viewer.rs`, `components/in_chat_search.rs`, `components/rich_menu.rs`
  2. **UI Overflow / ข้อความหลายบรรทัดล้นกรอบ:** หาทุกแถบที่กำหนดความสูงคงที่ (`.h(px(...))`) แต่แสดงข้อความผู้ใช้ที่อาจมี `\n` โดยยังไม่มี `.overflow_hidden()` หรือยังไม่รวมบรรทัด (เช่น `bookmarks.rs` collapsed bar, `chat_list.rs` preview, `chat_view.rs` header, `message_row.rs` reply quote, `forward_sheet.rs`)
  3. **UTF-8 / Thai String Slicing & `.unwrap()`:** หา `&s[..n]` หรือ `split_at(n)` ที่ไม่ได้เช็ก `is_char_boundary` (เสี่ยง panic กับภาษาไทย) และ `.unwrap()` ในโค้ด non-test
- **Verification:**
  ```powershell
  $env:RUSTUP_HOME = "C:\Users\paper\.rustup"; $env:CARGO_HOME = "C:\Users\paper\.cargo"
  cargo test --workspace
  cargo clippy --workspace --all-targets
  ```

---

### QA Phase 2: App Boot, Login/QR View, Theme Toggle & Navigation Rail
**เป้าหมาย:** รันแอปจริง 2 โหมด (ยังไม่ login + โหมด Demo) เพื่อตรวจการเปิดแอป, หน้า Login, แถบ Rail และโหมด Light/Dark ด้วยภาพจริง

- **รายการทดสอบจริง (พร้อมแคปภาพเปิดดูด้วย `read_file`):**
  1. **Login View:** รันแอปด้วย `$env:LAAB_DATA_DIR="$env:TEMP\laab-qa-login"` (ไม่ใส่ `LAAB_DEMO`) → แคป `01-login-qr.png` → ตรวจว่า QR Code วาดคมชัด ไม่เบี้ยว, สลับไปแท็บ Email/Phone ได้ (`02-login-email.png`), กดสลับ Light/Dark ได้, ไม่มี panic
  2. **Demo Main Dark & Light:** รัน `target\debug\laab.exe --demo` → แคป `03-main-dark.png` → คลิกปุ่มสลับโหมดสว่าง → แคป `04-main-light.png` → ตรวจความคมชัดของสี, ตัวอักษรไทย, unread badge บน Rail
  3. **Rail Menu (`⋯`):** คลิกปุ่ม `⋯` ด้านล่าง Rail → แคป `05-rail-menu.png` → ตรวจว่าเมนูไม่โดนตัดขอบ, แสดงขนาด cache ได้, คลิกด้านนอกแล้วเมนูปิด
- **Verification:**
  - เปิดดูภาพทั้ง 5 ภาพด้วย `read_file` ยืนยันไม่มีข้อความซ้อน/ล้น/สีอ่านไม่ออก
  - เช็ก `stderr.log` ไม่มี Rust panic และ `$proc.HasExited` เป็น `False` ตลอดการทดสอบ

---

### QA Phase 3: Chat List, Folders, Right-Click Menu & Bookmarks
**เป้าหมาย:** ทดสอบทุกการโต้ตอบในคอลัมน์รายชื่อแชทและหน้า Bookmarks

- **รายการทดสอบจริง (โหมด `--demo`):**
  1. **แท็บและโฟลเดอร์:** คลิกสลับแท็บ `ทั้งหมด` / `เพื่อน` / `กลุ่ม` / `บัญชีทางการ` และโฟลเดอร์ `Work` → แคป `06-folder-work.png`
  2. **สร้าง/ลบโฟลเดอร์:** คลิก `+ โฟลเดอร์` → ตรวจ dialog สร้างโฟลเดอร์ไม่ซ้อนทับและปิดได้ (`07-folder-dialog.png`)
  3. **ค้นหากรองห้อง:** คลิกช่องค้นหาใน ChatList พิมพ์ภาษาไทย/อังกฤษ → รายการกรองถูกต้องและลบคำแล้วกลับมาครบ
  4. **เมนูคลิกขวาแชท:** คลิกขวาบนแถวแชท → แคป `08-chat-context-menu.png` → ทดสอบ ปักหมุด / ปิดเสียง / ทำเครื่องหมายยังไม่อ่าน → ตรวจว่าเมนูไม่ล้นขอบหน้าต่างและ state อัปเดตทันที
  5. **หน้า Bookmarks:** คลิกไอคอนดาวบน Rail → แคป `09-bookmarks.png` → คลิกบุ๊กมาร์กเพื่อกระโดดไปยังห้องแชทและข้อความต้นทาง → ตรวจว่าไม่ crash และเปิดห้องถูก
- **Verification:**
  - ไม่มี crash/panic ใน `stderr.log`, ภาพทั้งหมดสะอาด, แก้จุดผิดปกติที่เจอ + `cargo test -p laab-ui` ผ่าน

---

### QA Phase 4: Chat View, Announcements, Timeline, Media Messages & Viewer
**เป้าหมาย:** เปิดไล่ดูทุกห้องแชทในโหมด Demo เพื่อตรวจ Timeline, แถบประกาศ, สื่อทุกชนิด, เมนูคลิกขวาข้อความ, Reactions, Forward Sheet และหน้าต่าง Viewer

- **รายการทดสอบจริง (โหมด `--demo`):**
  1. **เปิดไล่ครบทุกห้องแชทใน Demo** (แชทส่วนตัว, แชทกลุ่มที่มีประกาศ+รูป+ไฟล์+สติกเกอร์+การโทร+Flex, แชท OA ที่มี Rich Menu) → แคป `10-chat-group.png` และ `11-chat-oa.png`
  2. **แถบประกาศ (Announcements):** ตรวจว่าแถบพับเป็น 1 บรรทัดไม่ล้นทับ Header/Timeline → คลิกกางออก → แคป `12-announcements-open.png` → คลิกพับกลับ
  3. **คลิกขวาข้อความ & Reactions:** คลิกขวาบนข้อความ → แคป `13-msg-context-menu.png` → ทดสอบ Reply (แถบ Reply ขึ้นใน Composer), React (popover เลือกรีแอคชัน + badge ขึ้นใต้ข้อความ), Bookmark, Forward (`14-forward-sheet.png` เปิด/ปิดได้ไม่ crash)
  4. **Media Viewer:** คลิกรูปภาพใน Timeline → ตรวจว่าหน้าต่าง Viewer เปิดขึ้นจริง → แคป `15-viewer.png` → กดปุ่ม Zoom / ซ้าย-ขวา / ปิด `Esc` → ตรวจว่าไม่ crash
  5. **Rich Menu (ห้อง OA):** ตรวจการแสดงผลและคลิกปุ่มใน Rich Menu ไม่ crash
- **Verification:**
  - ไม่มี double-lease panic, ไม่มีข้อความ/การ์ดทับกัน, `cargo test -p laab-ui` ผ่านหมด

---

### QA Phase 5: Composer (Thai Input, Mentions, Stickers) & Search (`Ctrl+K` / `Ctrl+F`)
**เป้าหมาย:** ทดสอบการพิมพ์ส่งข้อความภาษาไทย, `@mention`, สติกเกอร์, และระบบค้นหาทั้งสองแบบ

- **รายการทดสอบจริง (โหมด `--demo` และหากทดสอบส่งบน LINE จริงให้ทำเฉพาะใน `Keep Memo` หรือกลุ่มที่มีแค่เราคนเดียวเท่านั้น):**
  1. **พิมพ์และส่งข้อความ:** คลิกช่อง `พิมพ์ข้อความ` → พิมพ์ข้อความภาษาไทย+อังกฤษ → กด `Shift+Enter` ขึ้นบรรทัดใหม่ → กด `Enter` ส่ง → แคป `16-sent-message.png` → ยืนยันว่าบับเบิลใหม่สีเขียว `#67dd71` ขึ้นด้านขวาสุดของ Timeline ทันทีและช่องพิมพ์ถูกล้างว่าง
  2. **@mention ในแชทกลุ่ม:** พิมพ์ `@` ในห้องกลุ่ม → แคป `17-mention-popup.png` → เลือกสมาชิกแล้วตรวจว่าแทรกชื่อถูกต้องและกด Backspace ลบทั้งแท็กได้
  3. **Sticker Panel:** คลิกไอคอนสติกเกอร์ใน Composer → แคป `18-sticker-panel.png` → สลับแพ็กและปิดได้ไม่ crash
  4. **Global Search (`Ctrl+K`):** กด `Ctrl+K` → แคป `19-search-palette.png` → พิมพ์คำค้น → กด `Down` / `Enter` กระโดดไปยังห้องและข้อความเป้าหมาย → กด `Esc` ปิดได้
  5. **In-Chat Search (`Ctrl+F`):** กด `Ctrl+F` ในห้องแชท → แคป `20-in-chat-search.png` → พิมพ์คำค้น → กดปุ่มถัดไป/ก่อนหน้า → กด `Esc` ปิดได้โดยไม่ crash (ตรวจจุด `close_search` ที่เคยแก้)
- **Verification:**
  - ไม่มี panic/ค้าง, `cargo test --workspace` ผ่านหมด

---

### QA Phase 6: Secondary Windows (Calendar, Profile/Group), Tray, Single-Instance & Performance Check
**เป้าหมาย:** ทดสอบหน้าต่างรองทั้งหมด, ฟีเจอร์ระดับ Windows OS, และวัดประสิทธิภาพจริงก่อนออก Release `windows-v0.1.1`

- **รายการทดสอบจริง:**
  1. **Calendar Window:** คลิกไอคอนปฏิทินบน Rail (และในหัวแชท) → แคป `21-calendar-window.png` → สลับเดือน / คลิกดูรายละเอียดอีเวนต์ / ปิดหน้าต่าง → แอปหลักยังอยู่ปกติ
  2. **Profile & Group Info Sheet:** คลิกปุ่ม `ⓘ` บนหัวแชทส่วนตัวและแชทกลุ่ม → แคป `22-group-sheet.png` → ตรวจรายชื่อสมาชิกและปิดได้ไม่ crash
  3. **Single-Instance:** ขณะที่ `laab.exe --demo` เปิดอยู่ สั่งรัน `laab.exe --demo` ซ้ำอีกครั้ง → ยืนยันว่าตัวที่ 2 ปิดตัวลงเองทันที (`another LAAB instance is already running`) และดึงหน้าต่างแรกขึ้นมาหน้าสุด
  4. **Deep Link:** ส่ง `laab.exe --demo "laab://chat/<demo-chat-id>"` → ยืนยันว่าตัวแรกเปิดไปยังห้องนั้นจริง
  5. **วัดประสิทธิภาพ (Release build หรือ Debug baseline):** บันทึกค่า Cold startup time (ms), Working Set RAM (MB) จาก `(Get-Process laab).WorkingSet64 / 1MB`, และยืนยันว่าไม่มีไฟล์ใหม่ในโฟลเดอร์ `crashes/`
- **Verification (Final Gate ก่อนออก `windows-v0.1.1`):**
  ```powershell
  $env:RUSTUP_HOME = "C:\Users\paper\.rustup"; $env:CARGO_HOME = "C:\Users\paper\.cargo"
  cargo test --workspace
  ```
  - ทุก test ผ่าน 100%, 0 warnings, 0 crash reports ในโหมด demo!

---

### QA Phase 7: UI Icon Polish — เปลี่ยน Emoji UI เป็น Monochrome SVG Vector (ให้ตรงโทน LINE)
**เป้าหมาย:** แทนที่ Windows Color Emoji ที่ดูฉูดฉาดผิดโทน (เช่น 💬, ⭐, 📅, 🔍, ☀️, 🔕, 📢, 📎, 😊, ⓘ) ด้วย **Monochrome SVG Vector Icons** ชุดเดียวกับ `desktop/src/components/Icons.tsx` ผ่าน `gpui::svg()` + `AssetSource` เพื่อให้คมชัดทุก DPI และปรับสีตาม Light/Dark theme (`theme.rail_icon`, `theme.rail_icon_active`, `theme.secondary`, `theme.pin`) เหมือน LINE ตัวจริง

- **ไฟล์อ้างอิงที่ต้องอ่าน:**
  - `desktop/src/components/Icons.tsx` (มี SVG `<path>` ครบทุกไอคอนของ LAAB อยู่แล้ว!)
  - `crates/laab-ui/src/main.rs` (ลงทะเบียน `.with_assets(...)` ใน `gpui_platform::application()`)
- **ไฟล์ที่ต้องสร้าง/แก้ไข:**
  - `crates/laab-ui/src/components/icons.rs` — สร้าง `EmbeddedAssets` (`impl gpui::AssetSource`) ที่เก็บไฟล์ `.svg` แบบฝังใน binary (`&'static [u8]` หรือ `include_bytes!`) + helper `pub fn icon(name: IconName, size: f32, color: Hsla) -> impl IntoElement` ใช้ `gpui::svg().path(...).size(px(size)).text_color(color)`
  - ลงทะเบียน `.with_assets(EmbeddedAssets)` ใน `crates/laab-ui/src/main.rs`
  - แทนที่ Emoji UI ด้วย `icon(...)` ในทุกจุดหลัก:
    - `views/rail.rs` (Chats, Bookmarks, Calendar, Search, Sun/Moon Theme, More `⋯`)
    - `views/chat_list.rs` (Search, Pin, BellSlash/Mute, Folder, FolderPlus, Sort)
    - `views/chat_view.rs` (Mute, Search, Calendar, Info `ⓘ`)
    - `components/announcements.rs` (Megaphone/Pin, Chevron)
    - `views/composer.rs` (Attach Paperclip, Sticker Smile, Send)
    - `views/message_row.rs` (File attachment icon, Audio Play/Pause, Video Play)
  - **หมายเหตุ:** ห้ามเปลี่ยน Emoji ที่อยู่ในข้อความแชทจริงของ LINE หรือ Reaction Emoji (Like/Love/Haha) — เปลี่ยนเฉพาะ UI Chrome Icons เท่านั้น
- **Verification:**
  ```powershell
  $env:RUSTUP_HOME = "C:\Users\paper\.rustup"; $env:CARGO_HOME = "C:\Users\paper\.cargo"
  cargo test --workspace
  ```
  - รัน `target\debug\laab.exe --demo` แคปภาพทั้ง Dark Mode (`23-icons-dark.png`) และ Light Mode (`24-icons-light.png`) เปิดดูด้วย `read_file` ยืนยันว่าไอคอนทั้งหมดเป็น vector โทนเดียวกับ LINE คมชัด ไม่เหลือสี emoji ฉูดฉาดในแถบ UI!
