# แผนการแปลง LAAB สู่ Windows Native Rust (GPUI) เพื่อความเร็วสูงสุด

> **เป้าหมาย:** แปลงแอป LAAB จาก macOS Tauri + React (`~20.8k LoC Rust + ~15k LoC TS/React`) ไปเป็น **Pure Native Rust บน Windows ด้วย GPUI** (GPU-accelerated DirectX 11 + DirectWrite) โดยยังคงใช้ Backend Logic เดิมใน `laab-core` เพื่อให้ได้ Cold Start ระดับ < 200ms, กิน RAM ต่ำกว่า WebView2 หลายเท่า, และลื่นระดับ 60–120fps
>
> **วิธีใช้แผนนี้กับ AI ขนาดเล็ก:**
> แผนนี้แบ่งออกเป็นเฟสย่อยที่ **1 เฟส = 1 รอบแชท** จบในตัวเอง มีขอบเขตชัดเจน มีไฟล์อ้างอิงจากโค้ดเดิม (`desktop/`) และมีคำสั่งตรวจสอบ (Verification) ท้ายทุกเฟส เมื่อจบแต่ละเฟสให้ **commit แล้วเปิดแชทใหม่** สำหรับเฟสถัดไป

---

## คำสั่งมาตรฐานสำหรับส่งให้ AI ขนาดเล็ก (Copy-Paste ทุกครั้งที่ขึ้นแชทใหม่)

```text
อ่านแผนใน docs/WINDOWS_NATIVE_RUST_PLAN.md และทำเฉพาะ **Phase X** เท่านั้น
กฎเหล็ก:
1. อ่านไฟล์อ้างอิงที่ระบุใน Phase X ก่อนเริ่มเขียนโค้ด
2. แก้ไขหรือสร้างเฉพาะไฟล์ที่อยู่ในขอบเขตของ Phase X ห้ามแตะโฟลเดอร์ desktop/ เดิมเด็ดขาด
3. สำหรับไฟล์ Rust ขนาดใหญ่ที่ย้ายมาจาก desktop/src-tauri/src/ ให้ใช้คำสั่ง PowerShell `Copy-Item` ก๊อปมาทั้งไฟล์ก่อน แล้วค่อยแก้เฉพาะจุดที่ผูกกับ Tauri/macOS ห้ามพิมพ์เขียนไฟล์ใหม่ตั้งแต่ต้นเพื่อป้องกันโค้ดตกหล่น
4. ห้ามทำข้ามไป Phase ถัดไป
5. เมื่อทำเสร็จ ให้รันคำสั่ง Verification ทุกข้อใน Phase X จนผ่านทั้งหมด แล้วสรุปสั้นๆ ว่าทำอะไรไปบ้างและผลเทสต์เป็นอย่างไร
```

---

## สถาปัตยกรรมเป้าหมาย (Target Architecture)

```text
laab/
├── Cargo.toml                    # Root Cargo Workspace (members: crates/laab-core, crates/laab-ui)
├── crates/
│   ├── laab-core/                # Pure Rust Headless Core (ดึงจาก desktop/src-tauri/src, ไม่มี Tauri)
│   │   └── src/
│   │       ├── events.rs         # CoreEvent enum + EventSink trait (แทน tauri::AppHandle::emit)
│   │       ├── service.rs        # LaabService facade (แทน commands.rs)
│   │       ├── keychain.rs       # Windows Credential Manager (แทน macOS Keychain)
│   │       ├── notify.rs         # Windows Native Toast (แทน mac-notification-sys)
│   │       ├── probe.rs          # Pure Rust image/audio probe (แทน afinfo/AVFoundation)
│   │       └── ...               # store, vault, line, actions, demo, cache, media, etc.
│   └── laab-ui/                  # Pure Native Rust GUI (GPUI + DirectX 11 + DirectWrite)
│       └── src/
│           ├── main.rs           # Entry point + GPUI App
│           ├── runtime.rs        # TokioBridge (เชื่อม tokio ของ laab-core เข้ากับ GPUI AsyncApp)
│           ├── theme.rs          # Color tokens จาก desktop/src/index.css (Light/Dark)
│           ├── image_cache.rs    # ถอดรหัสสื่อจาก vault -> GPUI RenderImage + LRU Cache
│           └── views/            # Rail, Login, ChatList, Timeline, Composer, Search, Viewer, Sheets
├── desktop/                      # แอป Tauri + React เดิม (เก็บไว้เป็น Reference ห้ามแก้ไข)
└── docs/
    └── WINDOWS_NATIVE_RUST_PLAN.md
```

### หลักการออกแบบสำคัญ (Key Design Decisions)
1. **ไม่ใช้ WebView2 ในหน้าแชทหลัก:** ลด overhead ของ Chromium/JS/IPC เหลือ 0%
2. **ไม่ต้องมี Custom Protocol `media://`:** `laab-ui` อ่านและถอดรหัสไฟล์จาก `laab_core::vault` เป็น bytes ใน RAM โดยตรงแล้วส่งให้ GPU (`RenderImage`)
3. **ใช้ `LAAB_DEMO=1` ทดสอบได้ทุกเฟส:** ไม่ต้องใช้บัญชี LINE จริงในการพัฒนาและทดสอบ UI
4. **Tokio ↔ GPUI Bridge:** `laab-core` รัน async บน `tokio` ส่วน `gpui` รันบน executor ของตัวเอง ให้เชื่อมผ่าน `TokioBridge` (`tokio::runtime::Runtime` + `tokio::sync::broadcast::Receiver<CoreEvent>`)
5. **กฎความปลอดภัยจาก `AGENTS.md`:** ห้าม log ข้อมูลผู้ใช้/ข้อความแชท/คีย์ฐานข้อมูลใน analytics หรือ crash report และไม่แตะ database จริงของผู้ใช้ระหว่างพัฒนา (ใช้ `LAAB_DEMO=1` หรือ `LAAB_DATA_DIR`)

---

## ภาพรวมเฟสทั้งหมด (Phase Roadmap)

| Track | Phase | หัวข้อ | ผลลัพธ์ที่ได้เมื่อจบเฟส |
| :--- | :--- | :--- | :--- |
| **A: Core** | Phase 0 ✅ | Windows Rust Toolchain & Cargo Workspace | `cargo check --workspace` + SQLCipher vendored OpenSSL ผ่านบน Windows |
| **A: Core** | Phase 1 | Core Domain, SQLCipher Store & EventSink | `laab-core` เปิด DB เข้ารหัส + schema + tests ผ่าน |
| **A: Core** | Phase 2 | Windows Native OS Integrations | Keychain, Toast, Media Probe, Crash/Analytics ทำงานบน Windows |
| **A: Core** | Phase 3A | Port LINE Engine, Sync, Cache, Media Bytes & Demo | ย้าย engine + ตัด Tauri + ถอดรหัสสื่อเป็น bytes ผ่านคอมไพล์ |
| **A: Core** | Phase 3B | `LaabService` Facade & Headless Demo Smoke Test | ห่อคำสั่งทั้งหมดเป็น typed API + integration test demo ผ่าน |
| **B: UI** | Phase 4 | GPUI Shell, Theme, Thai Fonts & TokioBridge | เปิดหน้าต่าง GPUI ภาษาไทยคมชัด โครง 3 คอลัมน์ |
| **B: UI** | Phase 5 | Navigation Rail & Login / QR Code View | หน้า Login (QR Native + Email/Phone) และแถบซ้าย |
| **B: UI** | Phase 6 | Virtualized Chat List & Chat Folders | รายการแชทลื่น 120fps พร้อมโฟลเดอร์และ Badge |
| **B: UI** | Phase 7 | Native Image Cache & Avatars | โหลดรูปโปรไฟล์จาก Vault ขึ้น GPU โดยตรง + LRU |
| **B: UI** | Phase 8 | Virtualized Timeline (Text, RichText, ReadMark) | หน้าต่างแชทอ่านข้อความ บับเบิล ลิงก์ @mention อ่านแล้ว |
| **B: UI** | Phase 9 | Media Messages (Photo, Sticker, File, Audio, Flex) | แสดงรูป สติกเกอร์ การ์ดไฟล์ เล่นเสียง FlexCard |
| **B: UI** | Phase 10A | Reusable GPUI `TextInput` & Windows Thai IME | ช่องพิมพ์ multi-line รองรับ Thai IME, selection, copy/paste |
| **B: UI** | Phase 10B | Composer, Paste Image, Drag-Drop & Stickers | พิมพ์ส่งข้อความ วางรูป ลากไฟล์ @mention เลือกสติกเกอร์ |
| **B: UI** | Phase 11 | Message Actions, Reactions, Forward & Bookmarks | คลิกขวา รีแอคชัน ตอบกลับ ยกเลิก ส่งต่อ บุ๊กมาร์ก |
| **B: UI** | Phase 12 | Global Search (`Ctrl+K`) & In-Chat Search (`Ctrl+F`) | ค้นหาทั้งแอปผ่าน FTS5 และค้นหาในห้องแชท |
| **B: UI** | Phase 13 | Media Viewer Window & Profile / Group Sheets | หน้าต่างดูรูปซูมได้ + หน้าต่างข้อมูลโปรไฟล์/กลุ่ม |
| **B: UI** | Phase 14 | Windows Polish, System Tray, Deep Link & Profiling | Tray icon, Taskbar badge, `laab://`, จูนความเร็ว |
| **C: เสริม** | Phase 15 | Windows Installer & Release CI (Optional) | `.exe` / Installer + GitHub Actions Windows build |
| **C: เสริม** | Phase 16 | MCP Server via Windows Named Pipe (Optional) | เชื่อมต่อ MCP บน Windows ผ่าน `\\.\pipe\laab-mcp` |
| **C: เสริม** | Phase 17 | Calendar Window (Optional) | หน้าต่างปฏิทินแยกใน GPUI |
| **C: เสริม** | Phase 18 | LIFF (On-Demand WebView2) & Updater (Optional) | เปิด LIFF เฉพาะตอนกดใช้ + Auto-update |

---

## Track A: Foundation & Windows Core (`laab-core`)

### Phase 0: Windows Rust Toolchain & Cargo Workspace Bootstrap ✅ (เสร็จแล้ว)
**เป้าหมาย:** ตั้งค่าสภาพแวดล้อม Rust บน Windows (MSVC) และสร้างโครงสร้าง Cargo Workspace พร้อมทดสอบคอมไพล์ `rusqlite` (`bundled-sqlcipher-vendored-openssl`) บน Windows ให้ผ่านตั้งแต่ต้น

- **ไฟล์อ้างอิงที่ต้องอ่าน:**
  - `desktop/src-tauri/Cargo.toml`
  - `AGENTS.md`
- **ไฟล์ที่ต้องสร้าง/แก้ไข:**
  - `Cargo.toml` (Root workspace: `members = ["crates/laab-core", "crates/laab-ui"]`, `resolver = "2"`, `edition = "2024"`)
  - `crates/laab-core/Cargo.toml` และ `crates/laab-core/src/lib.rs` (ใส่ dependency พื้นฐาน + `rusqlite = { version = "0.37", features = ["bundled-sqlcipher"] }`)
  - `crates/laab-ui/Cargo.toml` และ `crates/laab-ui/src/main.rs` (Hello world ชั่วคราวที่เรียกฟังก์ชันจาก `laab-core`)
- **ขั้นตอนการทำงาน:**
  1. ตรวจสอบและตั้งค่า default toolchain: `rustup default stable-x86_64-pc-windows-msvc`
  2. สร้าง Root `Cargo.toml` แบบ workspace โดยใส่ `[workspace.package]` (`edition = "2024"`, `license = "GPL-3.0-or-later"`) และ `[profile.release]` (`lto = true`, `codegen-units = 1`, `opt-level = 3`, `strip = "debuginfo"`)
  3. สร้าง crate เปล่า `laab-core` และ `laab-ui` โดยให้ `laab-core` ทดลองเปิด in-memory SQLCipher connection ใน unit test เพื่อยืนยันว่า C compiler / OpenSSL / SQLCipher บน Windows คอมไพล์ผ่าน
- **ห้ามทำในเฟสนี้:** ห้ามเพิ่ม `gpui` หรือย้ายโค้ด business logic ใดๆ และห้ามแก้ `desktop/`
- **Verification (Definition of Done):**
  ```powershell
  rustc --version
  cargo test --workspace
  ```

---

### Phase 1: Extract Core Domain, SQLCipher Store & EventSink into `laab-core`
**เป้าหมาย:** ดึงโมดูลแกนหลักที่ไม่มี dependency กับ Tauri ออกมาไว้ใน `crates/laab-core` พร้อมสร้างระบบ `CoreEvent` + `EventSink` เพื่อตัดขาดจาก `tauri::AppHandle`

- **ไฟล์อ้างอิงที่ต้องอ่าน:**
  - `desktop/src-tauri/src/model.rs`
  - `desktop/src-tauri/src/paths.rs`
  - `desktop/src-tauri/src/vault.rs`
  - `desktop/src-tauri/src/store.rs`
  - `desktop/src-tauri/src/session.rs`
  - `desktop/src-tauri/src/reads.rs`
  - `desktop/src-tauri/src/emoji.rs`
  - `desktop/src-tauri/src/stickers.rs`
  - `desktop/src-tauri/src/richmenu.rs`
  - `desktop/src-tauri/src/convert.rs`
  - `desktop/src-tauri/src/preview.rs`
  - `desktop/src-tauri/src/logfile.rs`
  - `desktop/src-tauri/src/state.rs` (ดูเฉพาะ event ที่ emit)
- **ไฟล์ที่ต้องสร้าง:**
  - `crates/laab-core/src/events.rs` — กำหนด `pub enum CoreEvent { Session(Session), ChatsChanged, BookmarksChanged, MessagesChanged { chat_id: String }, ReadsChanged { chat_id: String }, MembersChanged { chat_id: String }, OpenChat { chat_id: String, message_id: Option<String> } }` และ `EventBus` ที่ห่อ `tokio::sync::broadcast::Sender<CoreEvent>`
  - คัดลอกและปรับโมดูลทั้ง 12 ไฟล์ข้างต้นมาไว้ใน `crates/laab-core/src/`
- **ขั้นตอนการทำงาน:**
  1. **ใช้ `Copy-Item` ใน PowerShell** ก๊อปไฟล์ทั้ง 12 ไฟล์จาก `desktop/src-tauri/src/` มาวางที่ `crates/laab-core/src/` ก่อน (ห้ามพิมพ์เขียนไฟล์ใหญ่อย่าง `store.rs`, `vault.rs`, `convert.rs` ใหม่ตั้งแต่ต้น) แล้วค่อยแก้เฉพาะจุดที่จำเป็น
  2. ปรับ `paths.rs` ให้ใช้ `dirs::data_dir()` บน Windows (`%APPDATA%\Laab`) และรองรับ `LAAB_DATA_DIR` + `demo` mode (`std::env::temp_dir().join("laab-demo")`)
  3. ปรับ `vault.rs` และ `logfile.rs` ให้ส่วน `#[cfg(unix)]` (chmod 0600/0700) คอมไพล์ผ่านบน Windows อย่างสะอาดโดยไม่มี warning
  4. ปรับ `write_private` ใน `paths.rs` ให้รองรับการเขียนทับไฟล์เดิมบน Windows (บน Windows `fs::rename` อาจ fail ถ้าปลายทางมีอยู่แล้ว ให้ลบปลายทางก่อนหรือใช้ atomic replace ที่ปลอดภัย)
  5. ย้าย unit tests ทั้งหมดใน `store.rs`, `vault.rs`, `convert.rs`, `reads.rs` มาให้รันผ่านใน `laab-core`
- **ห้ามทำในเฟสนี้:** ห้ามย้าย `line.rs`, `actions.rs`, `commands.rs`, `notify.rs`, `keychain.rs`
- **Verification (Definition of Done):**
  ```powershell
  cargo test -p laab-core
  cargo clippy -p laab-core -- -D warnings
  ```

---

### Phase 2: Windows Native OS Integrations (`keychain`, `notify`, `probe`, `analytics`, `crash`)
**เป้าหมาย:** แทนที่ macOS-only APIs (`security-framework`, `mac-notification-sys`, `afinfo`, `AVFoundation`, `ImageIO`, `NSProcessInfo`) ด้วย Windows Native / Pure Rust implementation ทั้งหมด

- **ไฟล์อ้างอิงที่ต้องอ่าน:**
  - `desktop/src-tauri/src/keychain.rs`
  - `desktop/src-tauri/src/notify.rs`
  - `desktop/src-tauri/src/probe.rs`
  - `desktop/src-tauri/src/analytics.rs`
  - `desktop/src-tauri/src/crash.rs`
  - `desktop/src-tauri/src/usage.rs`
  - `desktop/src-tauri/src/report.rs`
- **ไฟล์ที่ต้องสร้าง/แก้ไข:**
  - `crates/laab-core/Cargo.toml` — เพิ่ม `windows` (หรือ `keyring`), `winrt-notification` (หรือ `tauri-winrt-notification`), `image`, `symphonia`, `getrandom`
  - `crates/laab-core/src/keychain.rs` — เก็บ/อ่านคีย์ SQLCipher 32 bytes (64 hex chars) ใน **Windows Credential Manager** (`tech.softnetics.laab` / `database-key`) ใช้ `getrandom` สร้างคีย์ใหม่เมื่อยังไม่มี
  - `crates/laab-core/src/notify.rs` — ส่ง **Windows Toast Notification** (ชื่อผู้ส่ง, ข้อความ, ชื่อห้อง) พร้อม callback เปิดห้องแชทผ่าน `EventBus::emit(CoreEvent::OpenChat { ... })`
  - `crates/laab-core/src/probe.rs` — ใช้ `image` crate หาขนาดภาพ (width/height) และสร้าง thumbnail JPEG/PNG และใช้ `symphonia` หาความยาวคลิปเสียง (แทน `afinfo` บน macOS)
  - `crates/laab-core/src/analytics.rs`, `usage.rs`, `crash.rs`, `report.rs` — ดึงเวอร์ชัน Windows (`os_version()`) และติดตั้ง Rust panic hook บันทึก crash log ลง `%APPDATA%\Laab\crashes\` (ยังคงกฎ opt-in และห้ามเก็บข้อมูลผู้ใช้ตาม `AGENTS.md`)
- **ห้ามทำในเฟสนี้:** ห้ามทำ `scan.rs` (Screen QR capture) หรือ `liff_*.rs`
- **Verification (Definition of Done):**
  ```powershell
  cargo test -p laab-core
  ```
  - ต้องมี unit test สำหรับ `probe.rs` (ทดสอบกับไฟล์ PNG/WAV จำลองใน memory) และ `keychain` (ทดสอบ encode/validate 64-char hex key โดยไม่ไปทับ credential จริงของผู้ใช้)

---

### Phase 3A: Port LINE Engine, Sync, Cache, Media Bytes & Demo into `laab-core`
**เป้าหมาย:** ย้าย `state.rs`, `line.rs`, `actions.rs`, `cache.rs`, `media.rs`, และ `demo.rs` เข้า `laab-core` โดยตัด dependency ของ Tauri ออกทั้งหมด และแปลง `media.rs` ให้คืน decrypted bytes โดยตรง

- **ไฟล์อ้างอิงที่ต้องอ่าน:**
  - `desktop/src-tauri/src/state.rs`
  - `desktop/src-tauri/src/line.rs`
  - `desktop/src-tauri/src/actions.rs`
  - `desktop/src-tauri/src/cache.rs`
  - `desktop/src-tauri/src/media.rs`
  - `desktop/src-tauri/src/demo.rs`
- **ไฟล์ที่ต้องสร้าง/แก้ไข:**
  - `crates/laab-core/Cargo.toml` — เพิ่ม `line-rs` (rev เดียวกับ `desktop/src-tauri/Cargo.toml`), `reqwest`, `url`, `mime_guess`, `base64`, `async-trait`, `tempfile`, `chrono`
  - `crates/laab-core/src/state.rs` — เปลี่ยนจาก `app: AppHandle` เป็น `events: EventBus`
  - `crates/laab-core/src/line.rs`, `actions.rs`, `cache.rs`, `demo.rs` — **ใช้ `Copy-Item` ก๊อปมาจาก `desktop/src-tauri/src/` ก่อน** แล้วแก้เฉพาะจุดที่เรียก `tauri::AppHandle` / `app.emit(...)` ให้เรียก `state.events` แทน
  - `crates/laab-core/src/media.rs` — แปลงจาก HTTP Response ของ Tauri เป็นฟังก์ชัน Rust ตรงๆ: `load_avatar_bytes(&state, mid) -> Result<Vec<u8>>`, `load_media_bytes(&state, msg_id, thumb: bool) -> Result<Vec<u8>>`, `load_sticker_bytes(&state, sticker_id) -> Result<Vec<u8>>`
- **ห้ามทำในเฟสนี้:** ห้ามสร้าง `service.rs` (ทำใน Phase 3B) และห้ามแตะ `laab-ui`
- **Verification (Definition of Done):**
  ```powershell
  cargo test -p laab-core
  cargo clippy -p laab-core -- -D warnings
  ```

---

### Phase 3B: `LaabService` Facade & Headless Demo Integration Test
**เป้าหมาย:** สร้าง `LaabService` ที่รวบรวมคำสั่งทั้งหมด (แทน `commands.rs` ของ Tauri) เป็น typed Rust API ที่สะอาด พร้อม integration test พิสูจน์ว่า demo mode ทำงานครบ end-to-end บน Windows

- **ไฟล์อ้างอิงที่ต้องอ่าน:**
  - `desktop/src-tauri/src/commands.rs` (ดูเฉพาะ signature และ logic ของคำสั่งหลักๆ)
  - `crates/laab-core/src/state.rs`, `actions.rs`, `demo.rs`, `media.rs`
- **ไฟล์ที่ต้องสร้าง/แก้ไข:**
  - `crates/laab-core/src/service.rs` — `pub struct LaabService { pub state: Arc<AppState> }` มีเมธอด typed สำหรับ:
    - Session & Auth: `boot()`, `subscribe_events()`, `session()`, `login_qr()`, `login_email()`, `logout()`
    - Chats & Folders: `list_chats()`, `list_folders()`, `manage_folder()`, `pin_chat()`, `mute_chat()`, `mark_read()`, `chat_members()`
    - Messages & Media: `list_messages()`, `send_text()`, `send_image()`, `send_file()`, `send_sticker()`, `react()`, `unsend()`, `forward()`, `bookmarks()`, `toggle_bookmark()`
    - Search & Media Load: `search()`, `search_in_chat()`, `load_avatar_bytes()`, `load_media_bytes()`, `load_sticker_bytes()`
  - `crates/laab-core/tests/demo_smoke.rs` — Integration test ที่เปิด `LaabService::new(demo = true)` → `boot()` → ตรวจสอบว่า:
    1. ได้รายชื่อแชท demo > 0
    2. ดึงข้อความในแชทแรกได้ > 0
    3. ส่งข้อความใหม่ (ภาษาไทย + อังกฤษ) แล้วจำนวนข้อความเพิ่มขึ้น และได้รับ `CoreEvent::MessagesChanged`
    4. ค้นหาคำใน FTS5 เจอข้อความที่เพิ่งส่ง
- **ห้ามทำในเฟสนี้:** ห้ามเขียนโค้ด UI ใดๆ ใน `laab-ui`
- **Verification (Definition of Done):**
  ```powershell
  cargo test -p laab-core
  cargo test -p laab-core --test demo_smoke
  ```

---

## Track B: GPUI Native Windows Shell & Core UI (`laab-ui`)

### Phase 4: GPUI App Shell, Theme Tokens, Thai Fonts & TokioBridge
**เป้าหมาย:** สร้างหน้าต่าง GPUI ตัวจริงบน Windows พร้อม `TokioBridge`, ระบบสี Light/Dark เหมือน LINE 100%, ฟอนต์ภาษาไทยคมชัด, และโครง Layout 3 คอลัมน์ (`Rail | ChatList | ChatView`)

- **ไฟล์อ้างอิงที่ต้องอ่าน:**
  - `desktop/src/index.css` (Color tokens ทั้งหมด)
  - `desktop/src/components/MainLayout.tsx` (สัดส่วนคอลัมน์และความกว้างขั้นต่ำ)
  - `crates/laab-core/src/service.rs` และ `events.rs`
- **ไฟล์ที่ต้องสร้าง/แก้ไข:**
  - `crates/laab-ui/Cargo.toml` — เพิ่ม `gpui`, `tokio`, `tracing`, `tracing-subscriber`, `anyhow`, `laab-core` (pin เวอร์ชัน `gpui` ให้ชัดเจน)
  - `crates/laab-ui/src/runtime.rs` — `TokioBridge`: สร้าง `tokio::runtime::Runtime` สำหรับรัน `laab-core` async tasks + task ฝั่ง GPUI ที่คอยฟัง `broadcast::Receiver<CoreEvent>` แล้วแจ้งเตือน Entity ใน GPUI
  - `crates/laab-ui/src/theme.rs` — `Theme` struct ที่ถอดสีทั้งหมดจาก `desktop/src/index.css` (`rail`, `list`, `row_selected`, `row_hover`, `field`, `chat`, `separator`, `incoming`, `outgoing` `#67dd71`, `outgoing_text` `#111a11`, `primary`, `secondary`, `line_green` `#06c755`, `badge_red` `#ff334b`, `pin`, `bookmark`, `mention`, `menu`) ทั้งโหมด Light และ Dark
  - `crates/laab-ui/src/app.rs` และ `main.rs` — เปิดหน้าต่าง GPUI ขนาดเริ่มต้น `1100x720` (min `760x480`), รองรับ flag `--demo` / env `LAAB_DEMO=1`, ตั้งฟอนต์ `"Segoe UI"` / `"Leelawadee UI"`, แสดง 3-pane layout เปล่าพร้อมข้อความภาษาไทยทดสอบ ("ลาบ — LINE สำหรับ Windows") และปุ่มสลับ Light/Dark theme
- **ห้ามทำในเฟสนี้:** ห้ามทำรายการแชทจริงหรือข้อความจริง (ใส่ placeholder ก่อน)
- **Verification (Definition of Done):**
  ```powershell
  cargo check -p laab-ui
  $env:LAAB_DEMO="1"; cargo run -p laab-ui
  ```
  - ตรวจด้วยตา: หน้าต่างเปิดเร็ว, ภาษาไทยสระ/วรรณยุกต์ไม่ลอยหรือขาด, สลับ Light/Dark แล้วสีเปลี่ยนทันที

---

### Phase 5: Navigation Rail & Login / QR Code View
**เป้าหมาย:** สร้างแถบ Navigation ด้านซ้าย (`Rail`) และหน้าจอ Login (QR Code แบบวาด Native ด้วย GPUI + Email/Phone + PIN verification)

- **ไฟล์อ้างอิงที่ต้องอ่าน:**
  - `desktop/src/components/Rail.tsx`
  - `desktop/src/components/LoginView.tsx`
  - `crates/laab-core/src/service.rs` (เมธอด login & session state)
- **ไฟล์ที่ต้องสร้าง/แก้ไข:**
  - `crates/laab-ui/Cargo.toml` — เพิ่ม `qrcode` crate (สำหรับสร้าง QR matrix แบบ pure Rust)
  - `crates/laab-ui/src/views/rail.rs` — แถบซ้ายกว้าง `62px`: Avatar ผู้ใช้, ปุ่ม Chats (พร้อม total unread badge), ปุ่ม Bookmarks, ปุ่ม Search (`Ctrl+K`), ปุ่มสลับ Theme, เมนู `⋯` (Clear cache, Sign out)
  - `crates/laab-ui/src/views/login.rs` — แสดงเมื่อ `session.state != "ready"`:
    - แท็บ QR Code: วาด QR matrix ลงบน GPUI canvas/div grid คมกริบ + แสดง PIN 6 หลักเมื่อสแกนแล้ว + ปุ่ม Refresh QR
    - แท็บ Email / Phone: ช่องกรอก email/phone + password (mask `*`) + ปุ่มเข้าสู่ระบบ + แสดงสถานะ error
  - อัปเดต `crates/laab-ui/src/app.rs` ให้สลับระหว่าง `LoginView` กับ `MainWorkspace` ตาม `CoreEvent::Session`
- **ห้ามทำในเฟสนี้:** ห้ามทำ ChatList หรือ Timeline
- **Verification (Definition of Done):**
  ```powershell
  cargo check -p laab-ui
  cargo test -p laab-ui
  ```
  - รัน `LAAB_DEMO=1 cargo run -p laab-ui` -> เข้าหน้า Main เห็น Rail ด้านซ้ายครบ; รันแบบไม่มี `LAAB_DEMO` -> เห็นหน้า LoginView พร้อม QR Code วาดคมชัด

---

### Phase 6: Virtualized Chat List & Chat Folders
**เป้าหมาย:** สร้างคอลัมน์รายชื่อแชทด้วย GPUI `uniform_list` (รองรับแชทนับพันห้องแบบไม่กระตุก) พร้อมระบบโฟลเดอร์แชท (Chat Folders), ปักหมุด, ปิดเสียง, และค้นหากรองห้อง

- **ไฟล์อ้างอิงที่ต้องอ่าน:**
  - `desktop/src/components/ChatList.tsx`
  - `desktop/src/components/FolderDialog.tsx`
  - `desktop/src/lib/chatList.ts`
  - `desktop/src/lib/time.ts`
- **ไฟล์ที่ต้องสร้าง/แก้ไข:**
  - `crates/laab-ui/src/views/chat_list.rs`:
    - แถบช่องค้นหากรองรายชื่อแชทด้านบน
    - แถบ Chat Folders (All + โฟลเดอร์ที่ผู้ใช้สร้าง เช่น Work, Friends) + ปุ่มสร้าง/ลบโฟลเดอร์
    - ใช้ `gpui::uniform_list` วาดแต่ละแถว (ความสูงคงที่ ~64px): Avatar placeholder, ชื่อห้อง (พร้อมไอคอน Pin / Mute / OA verified), ข้อความล่าสุด (ตัดบรรทัด 1 บรรทัด), เวลาภาษาไทย (`เมื่อกี้`, `14:20`, `เมื่อวาน`), Unread badge สีแดง `#ff334b`
    - คลิกเลือกแชทแล้วอัปเดต `selected_chat_id` และส่งให้ pane ขวา
    - ฟัง `CoreEvent::ChatsChanged` เพื่อรีโหลดรายการอัตโนมัติ
  - `crates/laab-ui/src/util/time.rs` — แปลง timestamp เป็นรูปแบบเวลาไทย/สั้นเหมือน `desktop/src/lib/time.ts`
- **ห้ามทำในเฟสนี้:** ห้ามโหลดรูป Avatar จริงจากดิสก์ (ใช้วงกลมตัวอักษรย่อก่อน ทำรูปจริงใน Phase 7)
- **Verification (Definition of Done):**
  ```powershell
  cargo test -p laab-ui
  $env:LAAB_DEMO="1"; cargo run -p laab-ui
  ```
  - ตรวจด้วยตา: เห็นรายการแชท Demo ครบ, สลับโฟลเดอร์ Work/All ได้, พิมพ์กรองชื่อแชทได้, คลิกเลือกแชทแล้ว highlight แถวถูกต้อง

---

### Phase 7: Native In-Memory Image Cache & Avatars
**เป้าหมาย:** สร้างระบบโหลดและถอดรหัสรูปภาพจาก `laab-core` vault ขึ้น GPU (`gpui::RenderImage`) แบบ Background Async + LRU Memory Cache และนำไปใช้กับ `Avatar` ทั่วแอป

- **ไฟล์อ้างอิงที่ต้องอ่าน:**
  - `crates/laab-core/src/media.rs`
  - `crates/laab-core/src/vault.rs`
  - `desktop/src/components/Avatar.tsx`
- **ไฟล์ที่ต้องสร้าง/แก้ไข:**
  - `crates/laab-ui/Cargo.toml` — เพิ่ม `image` (PNG/JPEG/WebP/GIF), `lru`
  - `crates/laab-ui/src/image_cache.rs`:
    - `ImageCache` (Global GPUI state): เก็บ `LruCache<ImageKey, Arc<RenderImage>>` (จำกัดขนาดเช่น ~128 MB)
    - `ImageKey`: `Avatar(String)`, `MediaThumb(String)`, `MediaFull(String)`, `Sticker(String)`
    - เมื่อ miss: สั่ง background task ไปเรียก `laab_core::media` -> decode เป็น RGBA8 (BGRA สำหรับ GPUI) -> แปลงเป็น `Arc<RenderImage>` -> ใส่ cache -> `cx.notify()`
    - ป้องกัน duplicate in-flight requests ด้วย `HashSet<ImageKey>`
  - `crates/laab-ui/src/components/avatar.rs` — วาด Avatar ทรงกลม (รองรับรูปจริง, fallback ตัวอักษรย่อ + สีคงที่ตาม id, badge OA verified)
  - นำ `Avatar` ไปใส่ใน `Rail` และ `ChatList`
- **ห้ามทำในเฟสนี้:** ห้ามทำ Timeline
- **Verification (Definition of Done):**
  ```powershell
  cargo test -p laab-ui
  $env:LAAB_DEMO="1"; cargo run -p laab-ui
  ```
  - ตรวจด้วยตา: รูป Avatar โหลดขึ้นมาใน ChatList และ Rail โดยไม่กระตุก UI thread, เลื่อนขึ้นลงซ้ำๆ ไม่โหลดใหม่จากดิสก์

---

### Phase 8: Virtualized Message Timeline (Text, RichText, Dates & Read Marks)
**เป้าหมาย:** สร้างหน้าต่างแสดงข้อความแชท (`Timeline` + `ChatHeader`) ด้วย GPUI `list` (variable-height virtualized list) แสดงข้อความ บับเบิล วันที่ ลิงก์ `@mention` และเครื่องหมายอ่านแล้ว

- **ไฟล์อ้างอิงที่ต้องอ่าน:**
  - `desktop/src/components/ChatView.tsx`
  - `desktop/src/components/Timeline.tsx`
  - `desktop/src/components/MessageRow.tsx` (เฉพาะส่วน text, date chip, grouping, read mark)
  - `desktop/src/components/RichText.tsx`
  - `desktop/src/components/ReadMark.tsx`
  - `desktop/src/lib/mentions.ts` และ `desktop/src/lib/links.ts`
- **ไฟล์ที่ต้องสร้าง/แก้ไข:**
  - `crates/laab-ui/src/views/chat_view.rs` — Header (Avatar, ชื่อห้อง, จำนวนสมาชิก, ปุ่ม Search ในห้อง, ปุ่ม Info) + Container ของ Timeline
  - `crates/laab-ui/src/views/timeline.rs` — ใช้ `gpui::list` จัดเรียงข้อความจากเก่าไปใหม่ ชิดล่างอัตโนมัติเมื่อเปิดห้องหรือมีข้อความใหม่, โหลดข้อความเก่าเพิ่มเมื่อเลื่อนถึงด้านบน
  - `crates/laab-ui/src/views/message_row.rs` — แสดงบับเบิลฝั่งซ้าย (`incoming`) / ฝั่งขวา (`outgoing` สีเขียว `#67dd71`), date divider chip, ชื่อผู้ส่ง + Avatar (จัดกลุ่มข้อความติดกันจากคนเดียวกัน), เวลาส่ง, `ReadMark` ("อ่านแล้ว" / "อ่านแล้ว N")
  - `crates/laab-ui/src/components/rich_text.rs` — แยก URL (คลิกเปิดใน browser ผ่าน `open` crate หรือ `ShellExecuteW`), `@mention` (สี `mention`), และ text selection/copy
  - เชื่อม `CoreEvent::MessagesChanged` และ `CoreEvent::ReadsChanged` + เรียก `mark_read` เมื่อเปิดห้องและหน้าต่าง active
- **ห้ามทำในเฟสนี้:** ห้ามทำสื่อ Photo/Sticker/Audio/Flex หรือ Composer (ทำใน Phase 9–10)
- **Verification (Definition of Done):**
  ```powershell
  cargo test -p laab-ui
  $env:LAAB_DEMO="1"; cargo run -p laab-ui
  ```
  - ตรวจด้วยตา: คลิกเลือกแต่ละแชทใน Demo แล้วข้อความแสดงครบ จัดฝั่งซ้าย/ขวาถูกต้อง ภาษาไทยตัดบรรทัดสวย และแสดง "อ่านแล้ว"

---

### Phase 9: Media Messages (Photos, Stickers, Files, Audio, Link & Flex Cards)
**เป้าหมาย:** ต่อยอด `MessageRow` ให้แสดงข้อความประเภทสื่อทั้งหมดได้ครบถ้วนและรวดเร็ว

- **ไฟล์อ้างอิงที่ต้องอ่าน:**
  - `desktop/src/components/MessageRow.tsx` (ส่วน image, video, audio, file, sticker, location, call)
  - `desktop/src/components/LinkCard.tsx`
  - `desktop/src/components/FlexCard.tsx`
  - `desktop/src/components/RichMenu.tsx`
- **ไฟล์ที่ต้องสร้าง/แก้ไข:**
  - `crates/laab-ui/Cargo.toml` — เพิ่ม `rodio` (เล่นเสียงแบบ pure Rust บน Windows WASAPI) และ `open` (เปิดไฟล์ด้วยแอปเริ่มต้นของ Windows)
  - `crates/laab-ui/src/components/audio_player.rs` — ตัวเล่นข้อความเสียง (Play/Pause, progress bar, duration) โดยถอดรหัสจาก `laab-core::media` แล้วเล่นผ่าน `rodio`
  - `crates/laab-ui/src/components/flex_card.rs` — เรนเดอร์ Flex Message JSON (box, text, image, button, separator) เป็น GPUI flex layout
  - `crates/laab-ui/src/components/link_card.rs` — การ์ดพรีวิวลิงก์ (OG title, description, thumbnail)
  - อัปเดต `crates/laab-ui/src/views/message_row.rs` ให้รองรับ:
    - รูปภาพ & อัลบั้ม (ใช้ `ImageCache` โหลด thumbnail + กดแล้วส่ง event เปิด Viewer)
    - วิดีโอ (แสดง thumbnail + ปุ่ม play + ความยาว; กดแล้วเปิดใน default player หรือ Viewer)
    - สติกเกอร์ (โหลดผ่าน `ImageCache::Sticker`)
    - ไฟล์แนบ (ชื่อไฟล์, ขนาด, ปุ่มเปิดไฟล์ / เปิดใน Explorer `explorer /select,<path>`)
    - ข้อความโทร (Call notice), Location card, Quoted Reply preview
- **ห้ามทำในเฟสนี้:** ห้ามทำหน้าต่าง Media Viewer เต็มจอ (ทำใน Phase 13)
- **Verification (Definition of Done):**
  ```powershell
  cargo test -p laab-ui
  $env:LAAB_DEMO="1"; cargo run -p laab-ui
  ```
  - ตรวจด้วยตา: ใน Demo chat เห็นรูปภาพ สติกเกอร์ การ์ดไฟล์ ลิงก์ และ Flex card แสดงผลครบ

---

### Phase 10A: Reusable GPUI `TextInput` & Windows Thai IME Support
**เป้าหมาย:** สร้างคอมโพเนนต์ `TextInput` แบบ Native GPUI ที่สมบูรณ์และนำกลับมาใช้ซ้ำได้ทั่วแอป (Composer, Search, Login, FolderDialog) โดยเน้นความถูกต้องของ UTF-8 / ภาษาไทย (Grapheme & Windows IME) เป็นหลัก

- **ไฟล์อ้างอิงที่ต้องอ่าน:**
  - เอกสาร/ตัวอย่าง `EntityInputHandler` ของ `gpui` เวอร์ชันที่ pin ไว้ใน `crates/laab-ui/Cargo.toml`
  - `crates/laab-ui/src/theme.rs`
- **ไฟล์ที่ต้องสร้าง/แก้ไข:**
  - `crates/laab-ui/Cargo.toml` — เพิ่ม `unicode-segmentation` (สำหรับเลื่อนเคอร์เซอร์ทีละ grapheme cluster เพื่อไม่ให้ตัดกลางสระ/วรรณยุกต์ภาษาไทย)
  - `crates/laab-ui/src/components/text_input.rs`:
    - Implement `gpui::EntityInputHandler` (รองรับ UTF-16 ↔ UTF-8 offset conversion สำหรับ Windows IME, composition/marked text, Backspace/Delete ทีละ grapheme cluster)
    - รองรับทั้งโหมด Single-line และ Multi-line (`Enter` emit submit event, `Shift+Enter` ขึ้นบรรทัดใหม่ในโหมด multi-line)
    - รองรับ Cursor blinking, Mouse click/drag selection, `Ctrl+A` / `Ctrl+C` / `Ctrl+X` / `Ctrl+V` (ข้อความ), `Home`/`End`/`Left`/`Right`
    - แสดง placeholder text และรองรับ password masking (`*`)
  - Unit tests สำหรับ UTF-16 ↔ UTF-8 index conversion และ grapheme cursor movement กับข้อความภาษาไทยที่มีสระบน/ล่างและวรรณยุกต์ (เช่น `"ก็แค่ทดสอบภาษาไทย น้ำปั่น"`)
- **ห้ามทำในเฟสนี้:** ห้ามทำ Composer, Clipboard Image Paste, Drag-Drop หรือ StickerPanel (ทำใน Phase 10B)
- **Verification (Definition of Done):**
  ```powershell
  cargo test -p laab-ui
  $env:LAAB_DEMO="1"; cargo run -p laab-ui
  ```
  - ทดสอบจริง: พิมพ์ภาษาไทยผสมอังกฤษ, ลบทีละตัวอักษรไม่ panic UTF-8 boundary, ลากคลุมเลือกข้อความ/Copy/Paste ทำงานเป๊ะ

---

### Phase 10B: Composer, Clipboard Image Paste, Drag-and-Drop & Sticker Picker
**เป้าหมาย:** ประกอบช่องส่งข้อความเต็มรูปแบบ (`Composer`) โดยใช้ `TextInput` จาก Phase 10A พร้อมวางรูปจาก Clipboard (`Ctrl+V`), ลากไฟล์มาวาง (`DropTray`), แนบไฟล์, `@mention`, และเลือกสติกเกอร์

- **ไฟล์อ้างอิงที่ต้องอ่าน:**
  - `desktop/src/components/Composer.tsx`
  - `desktop/src/components/StickerPanel.tsx`
  - `desktop/src/components/DropTray.tsx`
  - `desktop/src/lib/clipboardImage.ts`
  - `crates/laab-ui/src/components/text_input.rs`
- **ไฟล์ที่ต้องสร้าง/แก้ไข:**
  - `crates/laab-ui/Cargo.toml` — เพิ่ม `arboard` (อ่านรูปจาก Windows Clipboard) และ `rfd` (Native Windows File Open/Save Dialog)
  - `crates/laab-ui/src/views/composer.rs`:
    - วาง `TextInput` (โหมด multi-line) + ปุ่มส่งข้อความ (`Enter` ส่ง, `Shift+Enter` ขึ้นบรรทัดใหม่)
    - แถบ Reply preview (เมื่อกำลังตอบกลับข้อความ + ปุ่ม `×` ยกเลิก)
    - ปุ่มแนบไฟล์ (เปิด Windows File Dialog ผ่าน `rfd`)
    - รองรับ `Ctrl+V` วางรูปภาพจาก Clipboard → แสดง preview tray ก่อนกดส่ง
    - รองรับ Drag & Drop ไฟล์จาก Windows Explorer ลงในหน้าต่างแชท (`DropTray`)
    - Popup `@mention` เมื่อพิมพ์ `@` ในแชทกลุ่ม
  - `crates/laab-ui/src/views/sticker_panel.rs` — Popover เลือกแพ็กสติกเกอร์ + กริดสติกเกอร์ (คลิกเพื่อส่งทันที)
- **ห้ามทำในเฟสนี้:** ห้ามทำ Context Menu หรือ Reactions (ทำใน Phase 11)
- **Verification (Definition of Done):**
  ```powershell
  cargo test -p laab-ui
  $env:LAAB_DEMO="1"; cargo run -p laab-ui
  ```
  - ทดสอบจริง: พิมพ์ภาษาไทยกด `Enter` ส่งแล้วขึ้นใน Timeline ทันที, กดปุ่มแนบไฟล์, วางรูปด้วย `Ctrl+V`, ลากไฟล์วาง, และส่งสติกเกอร์ได้

---

### Phase 11: Interactive Message Actions (Context Menu, Reactions, Forward, Bookmarks & Announcements)
**เป้าหมาย:** เพิ่มการโต้ตอบครบวงจรบนแชทและข้อความ: เมนูคลิกขวา, รีแอคชัน, ส่งต่อ, ยกเลิกข้อความ, บุ๊กมาร์ก, และแถบประกาศ

- **ไฟล์อ้างอิงที่ต้องอ่าน:**
  - `desktop/src/components/ChatActions.tsx`
  - `desktop/src/components/Reactions.tsx`
  - `desktop/src/components/ForwardSheet.tsx`
  - `desktop/src/components/Bookmarks.tsx`
  - `desktop/src/components/Announcements.tsx`
- **ไฟล์ที่ต้องสร้าง/แก้ไข:**
  - `crates/laab-ui/src/components/context_menu.rs` — เมนูคลิกขวาแบบ native floating popover (สี `menu` / `menu_hover` ตาม `index.css`)
  - เชื่อม Context Menu กับ `ChatList` (ปักหมุด, ปิดเสียง, อ่านทั้งหมด, ย้ายโฟลเดอร์) และ `MessageRow` (ตอบกลับ, คัดลอกข้อความ, รีแอคชัน, ส่งต่อ, บุ๊กมาร์ก, บันทึกไฟล์เป็น..., ยกเลิกข้อความ)
  - `crates/laab-ui/src/components/reactions.rs` — แสดงแถบ reaction ใต้ข้อความ + popover เลือกรีแอคชัน (Like, Love, Haha, Wow, Sad, Angry)
  - `crates/laab-ui/src/views/forward_sheet.rs` — Modal เลือกห้องปลายทางเพื่อส่งต่อข้อความ
  - `crates/laab-ui/src/views/bookmarks.rs` — หน้าแสดงข้อความที่บุ๊กมาร์กไว้ (เข้าจากปุ่มบน Rail) คลิกแล้วกระโดดไปยังข้อความต้นทาง
  - `crates/laab-ui/src/components/announcements.rs` — แถบประกาศด้านบนห้องแชท (พับ/กางได้)
- **ห้ามทำในเฟสนี้:** ห้ามทำ Global Search หรือ Media Viewer
- **Verification (Definition of Done):**
  ```powershell
  cargo test -p laab-ui
  $env:LAAB_DEMO="1"; cargo run -p laab-ui
  ```
  - ทดสอบจริง: คลิกขวาข้อความ -> Reply, React, Bookmark, Copy, Forward และเปิดดูในแท็บ Bookmarks ได้

---

### Phase 12: Global Search Palette (`Ctrl+K`) & In-Chat Search (`Ctrl+F`)
**เป้าหมาย:** สร้างระบบค้นหาความเร็วสูงเชื่อมตรงกับ SQLite FTS5 ใน `laab-core` ทั้งแบบ Global (`Ctrl+K`) และค้นหาในห้องแชท (`Ctrl+F`)

- **ไฟล์อ้างอิงที่ต้องอ่าน:**
  - `desktop/src/components/SearchPalette.tsx`
  - `desktop/src/lib/inChatSearch.ts`
  - `crates/laab-core/src/store.rs` (ฟังก์ชัน FTS5 search)
- **ไฟล์ที่ต้องสร้าง/แก้ไข:**
  - `crates/laab-ui/src/views/search_palette.rs`:
    - Modal กึ่งกลางจอ เรียกด้วย `Ctrl+K` ปิดด้วย `Esc`
    - Debounce ค้นหาแบบ async (50–100ms) แยกกลุ่มผลลัพธ์: ห้องแชท, ข้อความ, ชื่อไฟล์
    - บังคับด้วยคีย์บอร์ด `Up` / `Down` / `Enter` เพื่อกระโดดไปเปิดห้องและเลื่อนไปยังข้อความที่เจอทันที
  - `crates/laab-ui/src/components/in_chat_search.rs`:
    - แถบค้นหาด้านบน Timeline เรียกด้วย `Ctrl+F`
    - แสดงจำนวนผลลัพธ์ (`1 / 12`), ปุ่มก่อนหน้า/ถัดไป (`Shift+Enter` / `Enter`), ไฮไลต์ข้อความที่ตรงกัน
- **ห้ามทำในเฟสนี้:** ห้ามทำ Viewer หรือ Group Sheets
- **Verification (Definition of Done):**
  ```powershell
  cargo test -p laab-ui
  $env:LAAB_DEMO="1"; cargo run -p laab-ui
  ```
  - ทดสอบจริง: กด `Ctrl+K` พิมพ์ค้นหาภาษาไทย/อังกฤษ -> กด Enter กระโดดไปแชทและข้อความเป้าหมาย; กด `Ctrl+F` ในห้องแชทเลื่อนหาคำได้

---

### Phase 13: Native Media Viewer Window & Profile / Group Info Sheets
**เป้าหมาย:** สร้างหน้าต่างดูรูปภาพ/แกลเลอรี (ซูม/เลื่อน/บันทึก/คัดลอก) และหน้าต่างข้อมูลโปรไฟล์/กลุ่ม

- **ไฟล์อ้างอิงที่ต้องอ่าน:**
  - `desktop/src/components/Viewer.tsx`
  - `desktop/src/components/ProfileSheet.tsx`
  - `desktop/src/components/GroupSheets.tsx`
  - `desktop/src/components/RichMenu.tsx`
- **ไฟล์ที่ต้องสร้าง/แก้ไข:**
  - `crates/laab-ui/src/views/viewer.rs`:
    - เปิดเป็นหน้าต่าง GPUI แยก (หรือ overlay) เมื่อคลิกรูปใน Timeline
    - รองรับ Zoom in/out (`Ctrl+Wheel`, `+`/`-`, `0` reset), ลากเลื่อนภาพ, กดซ้าย/ขวา (`Left`/`Right`) ดูรูปอื่นในห้องเดียวกัน
    - ปุ่ม Copy Image (ลง Windows Clipboard ผ่าน `arboard`) และปุ่ม Save As (ผ่าน `rfd`)
  - `crates/laab-ui/src/views/profile_sheet.rs` — Modal/Drawer แสดงข้อมูลผู้ใช้ (รูปใหญ่, ชื่อ, สถานะ, ปุ่มเปิดแชท)
  - `crates/laab-ui/src/views/group_sheet.rs` — Modal/Drawer แสดงรายชื่อสมาชิกกลุ่ม (โหลดจาก `laab-core`), แก้ชื่อกลุ่ม, เชิญ/ลบสมาชิก, และตั้งค่าห้อง
  - `crates/laab-ui/src/components/rich_menu.rs` — แสดง Rich Menu ด้านล่างห้องแชท Official Account (OA)
- **ห้ามทำในเฟสนี้:** ห้ามทำ System Tray หรือ Packaging
- **Verification (Definition of Done):**
  ```powershell
  cargo test -p laab-ui
  $env:LAAB_DEMO="1"; cargo run -p laab-ui
  ```
  - ทดสอบจริง: คลิกรูปในแชท -> หน้าต่าง Viewer เปิดขึ้น ซูม/สลับรูป/Save As ได้; คลิกหัวแชทกลุ่ม -> เห็นรายชื่อสมาชิก

---

### Phase 14: Windows Native Polish, System Tray, Deep Link & Performance Profiling
**เป้าหมาย:** เก็บงาน Windows Desktop ให้สมบูรณ์พร้อมใช้งานจริงทุกวัน: System Tray, Taskbar Unread Badge, `laab://` Deep Link, บันทึกขนาด/ตำแหน่งหน้าต่าง, และวัดประสิทธิภาพ

- **ไฟล์อ้างอิงที่ต้องอ่าน:**
  - `desktop/src-tauri/src/lib.rs` (ส่วน `open_deep_link` และ window state)
  - `desktop/src-tauri/icons/icon.ico`
- **ไฟล์ที่ต้องสร้าง/แก้ไข:**
  - `crates/laab-ui/Cargo.toml` — เพิ่ม `tray-icon` (หรือ Win32 `Shell_NotifyIconW`) และ `windows` features สำหรับ Taskbar/Registry
  - `crates/laab-ui/src/win_os.rs`:
    - **System Tray:** ไอคอนบน Taskbar Tray + คลิกซ้ายเปิด/ซ่อนหน้าต่าง + คลิกขวาเมนู (เปิด LAAB, ออกจากโปรแกรม) + กดปุ่ม `×` ซ่อนลง Tray แทนการปิด (ตั้งค่าได้)
    - **Single Instance:** ใช้ Windows Named Mutex (`Local\tech.softnetics.laab.single`) ป้องกันเปิดซ้อน 2 หน้าต่าง และส่ง `laab://` URI จาก instance ที่ 2 มายังหน้าต่างหลัก
    - **Deep Link:** ลงทะเบียน `HKCU\Software\Classes\laab` เพื่อเปิด `laab://chat/<id>?message=<msg>`
    - **Window State:** จำขนาดและตำแหน่งหน้าต่างล่าสุดลง SQLite `kv` table
  - Build release (`cargo build --release -p laab-ui`) และวัดค่า:
    - Cold start time (เป้า: < 200ms)
    - Idle RAM working set (เป้า: < 60–80 MB)
    - Scroll FPS ใน Timeline ที่มีข้อความเยอะ
- **ห้ามทำในเฟสนี้:** ห้ามทำ Installer หรือ LIFF
- **Verification (Definition of Done):**
  ```powershell
  cargo build --release -p laab-ui
  cargo test --workspace
  ```
  - ทดสอบเปิด `.exe` ซ้อนกัน -> โฟกัสหน้าต่างเดิมไม่เปิดซ้ำ, ปิดลง Tray แล้วคลิก Tray กลับมาได้, วัด RAM ใน Task Manager

---

## Track C: Optional Trailing Parity Phases (ทำหลัง Core ใช้งานจริงได้แล้ว)

### Phase 15 (Optional): Windows Packaging, App Icon & GitHub Actions Release
- ฝัง `desktop/src-tauri/icons/icon.ico` และ version metadata ลงใน `laab.exe` ผ่าน `build.rs` (`winresource` crate)
- ตั้งค่า `#![windows_subsystem = "windows"]` ใน release build (ไม่ให้มีหน้าต่าง console ดำโผล่)
- สร้าง `scripts/build-windows.ps1` สำหรับสร้างทั้ง Portable `.exe` และ NSIS/WiX Installer
- เพิ่ม `.github/workflows/release-windows.yml` สำหรับ build บน `windows-latest`

### Phase 16 (Optional): MCP Server over Windows Named Pipes
- อ้างอิง `desktop/src-tauri/src/mcp.rs`, `mcp_bridge.rs`, `mcp_tools.rs`
- เปลี่ยน transport จาก Unix Domain Socket (`mcp.sock`) เป็น **Windows Named Pipe** (`\\.\pipe\laab-mcp`) ด้วย `tokio::net::windows::named_pipe`
- รองรับคำสั่ง `laab.exe mcp` ทำหน้าที่ stdio bridge เหมือนบน macOS

### Phase 17 (Optional): Calendar Window
- อ้างอิง `desktop/src/components/CalendarWindow.tsx` และ `desktop/src/lib/calendar.ts`
- สร้างหน้าต่าง GPUI แยกสำหรับดูปฏิทินรายเดือน, รายละเอียดอีเวนต์, และการสร้าง/แก้ไขอีเวนต์จากห้องแชท

### Phase 18 (Optional): On-Demand LIFF (WebView2) & Self-Updater
- **LIFF:** ใช้ `wry` / `webview2-com` เปิดหน้าต่าง WebView2 **เฉพาะตอนผู้ใช้กดเปิดลิงก์ LIFF** และทำลาย process ทันทีเมื่อปิดหน้าต่าง (ทำให้การแชทปกติไม่กิน RAM ของ WebView2 เลย)
- **Self-Updater:** เช็ก `latest.json` จาก GitHub Releases, ตรวจสอบลายเซ็น Minisign (public key เดิมจาก `tauri.conf.json`), ดาวน์โหลดและอัปเดตตัว `.exe` อัตโนมัติ

---

## เช็กลิสต์ก่อนเริ่มแต่ละเฟส (Quick Checklist สำหรับผู้ใช้)
- [ ] Git working tree สะอาด (commit เฟสก่อนหน้าเรียบร้อยแล้ว)
- [ ] เปิดแชทใหม่เพื่อล้าง context ให้ AI ขนาดเล็กทำงานได้เต็มประสิทธิภาพ
- [ ] ส่งคำสั่งมาตรฐานโดยระบุเลข **Phase X** ให้ชัดเจน
- [ ] เมื่อ AI ทำเสร็จ ตรวจสอบว่าคำสั่ง Verification ในเฟสนั้นผ่านจริงก่อน commit
