# VerbaCore — Copilot Instructions

## Project Overview
VerbaCore is an ultra-lightweight Windows 10/11 native AI dictionary, translator, and code explainer rewritten in Rust (~1.5 MB single native executable, ~18 MB private memory). It lives in the system tray with no main window. Hold CapsLock, type a word, release — AI results stream onto a transparent per-pixel-alpha Direct2D/DirectWrite overlay.

## Tech Stack
- **Language**: Rust (Edition 2021, `rust-version = "1.80"`, Windows 10/11 `x86_64`)
- **UI & Graphics**: Native Win32 + Direct2D (`ID2D1DCRenderTarget` SIMD software rasterizer over 32-bit premultiplied `DIBSection` + `UpdateLayeredWindow` for Overlay; DWM Mica/ImmersiveDarkMode + zero-allocation hidden memory trim for SettingsPanel) + DirectWrite (`D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT` for CJK/IPA/Emoji) + WIC (`IWICImagingFactory` for PNG export)
- **IME**: Native Win32 IMM32 (`WM_IME_STARTCOMPOSITION`, `WM_IME_COMPOSITION`, `GCS_COMPSTR`, `GCS_RESULTSTR`, `ImmSetCompositionWindow`)
- **AI & HTTP**: Native Windows `WinHTTP` (`winhttp.dll` OS TLS 1.2/1.3, automatic proxy, gzip/deflate decompression, instant handle-close cancellation) + SSE streaming (7 providers: OpenAI, AzureOpenAI, Anthropic, Google, OpenRouter, Custom, Foundry; AzureOpenAI & Foundry support both API Key and Microsoft Entra ID OAuth 2.0 Service Principal `client_credentials` with in-memory token caching); explicit Chat Completions / Anthropic Messages protocol
- **Markdown**: `pulldown-cmark` pull-parser + custom DirectWrite rich block/span layout engine
- **Input**: CapsLock quasimodal keyboard/mouse hooks (`WH_KEYBOARD_LL` + `WH_MOUSE_LL`) on a dedicated `AboveNormal`-priority message-pump thread + Win32 `RegisterHotKey`
- **Selection**: COM UIA3 (`IUIAutomationTextPattern`) + Office native object model (`OBJID_NATIVEOM` `IDispatch`) + MSAA/IAccessible2 (`IAccessibleText`) on a dedicated MTA worker thread
- **Tray**: Native Win32 `Shell_NotifyIconW`
- **Settings**: `serde` + `serde_json` + Win32 DPAPI (`CryptProtectData` / `CryptUnprotectData`, `%AppData%\VerbaCore\settings.json` — 100% backward-compatible with legacy C# integer-enum JSON & DPAPI blobs)
- **History & Cache**: JSON (`%AppData%\VerbaCore\history.json`, max 200 items; `%AppData%\VerbaCore\cache.json`, max 500 LRU + TTL with exact `request-v2` SHA-256 key parity)
- **Installer & Packages**: Inno Setup (`installer.iss`), GitHub Packages GHCR OCI (`ghcr.io`), and GitHub Packages NuGet (`packaging/VerbaCore.nuspec`)

## Project Structure
```
Cargo.toml                     — Package manifest, release LTO/strip profile, Windows crate features
build.rs                       — Windows icon, PerMonitorV2 manifest, and VERSIONINFO resource compiler
installer.iss                  — Inno Setup Windows installer script
packaging/
└── VerbaCore.nuspec           — GitHub Packages NuGet package specification
res/
├── app.manifest               — PerMonitorV2 DPI & Windows 10/11 compatibility manifest
└── icons/                     — Embedded verbacore.ico & verbacore.png
src/
├── lib.rs                     — Public crate module exports
├── main.rs                    — Windows subsystem entry point, single-instance Mutex, DPI, tray & auto-update loop
├── models.rs                  — AppSettings (integer/string enum serde), LookupMode, LookupResult, LookupHistory, LookupCache, UpdateInfo
├── i18n.rs                    — Zero-allocation static localization tables (ko, en, zh, ja)
├── bin/
│   └── verbacore_bench.rs     — Win32 offscreen popup, UIA selection, input-hook, cross-lang, and microbenchmark runner
├── services/
│   ├── dpapi.rs               — Win32 CryptProtectData / CryptUnprotectData (CurrentUser)
│   ├── settings.rs            — JSON settings load/save + DPAPI + 300ms debounce
│   ├── history.rs             — 200-item history + 500ms debounce
│   ├── cache.rs               — 500-entry LRU + TTL cache + request-v2 SHA-256 key builder
│   ├── prompt.rs              — Zero-regex AutoSelectMode heuristics + Dictionary/Translate/Assist prompts
│   ├── markdown.rs            — Markdown fence unwrapper, echoed-title stripper, and pulldown-cmark block AST
│   ├── winhttp.rs             — Native WinHTTP client with CancelToken handle-close interruption
│   ├── ai.rs                  — 7-provider protocol-aware requests, validation, responses, and SSE parser
│   └── updater.rs             — GitHub latest.json check, SHA-256 verified download, and silent installer launcher
├── platform/
│   ├── win32.rs               — DPI, DWM Mica/Cloak, registry autostart, clipboard, guarded Left-Alt foreground unlock
│   ├── hooks.rs               — Dedicated AboveNormal hook thread (WH_KEYBOARD_LL + WH_MOUSE_LL, 45s rearm)
│   ├── hotkey.rs              — Win32 RegisterHotKey / UnregisterHotKey parser & lifecycle
│   ├── uia.rs                 — COM UIA3, Office IDispatch (OBJID_NATIVEOM), and MSAA/IAccessible2 vtable interop
│   └── selection.rs           — Captured-window selection MTA worker, 2s deadline, supersession, password exclusion
└── ui/
    ├── d2d.rs                 — Direct2D software DIBSection target, DirectWrite rich Markdown layout, WIC PNG encoder
    ├── overlay.rs             — Transparent layered OverlayWindow, IMM32 IME composition, 220ms/180ms animations
    ├── settings_window.rs     — Fluent SettingsWindow + SettingsViewModel + Historytab + memory trim on hide
    └── tray.rs                — Shell_NotifyIconW tray icon & localized popup menu

tests/
└── parity_and_contracts.rs    — 130+ API/protocol/SSE/DPAPI/cache/prompt/markdown/i18n/Office/hook/UI regression tests

docs/
├── foundry-api-compatibility.md # API research, settings, and compatibility boundaries
└── selected-text-compatibility.md # Clipboard-free selection research, app prerequisites, and verified boundaries
```

## Coding Conventions
- Format all Rust code with `cargo fmt --all` and keep `cargo clippy --all-targets -- -D warnings` completely clean (zero warnings)
- Keep `#![windows_subsystem = "windows"]` in `src/main.rs` so `VerbaCore.exe` never spawns a console window
- Maintain 100% JSON & DPAPI backward compatibility in `src/models.rs` and `src/services/` (`camelCase` fields, `csharp_enum!` serializing integers and accepting both integers and strings, `.NET` ISO-8601 timestamps)
- Keep tests completely isolated from `%AppData%\VerbaCore` using `SettingsService::in_memory()`, `HistoryService::in_memory()`, and `LookupCacheService::in_memory()`
- Use `CancelToken` across all blocking WinHTTP and MTA selection operations so cancellation aborts immediately without stalling UI or worker threads
- API options are explicit contracts, not model-name heuristics. Omit optional sampling/reasoning/token overrides by default (Messages still requires `max_tokens`). Keep protocol, instruction role, thinking schema, and output-token parameter independent; validate incompatible combinations before HTTP. Do not automatically retry with altered semantics. See `docs/foundry-api-compatibility.md`

## Performance Patterns
- **Direct2D software DIBSection rasterizer**: `D2D1_RENDER_TARGET_TYPE_SOFTWARE` renders SIMD-accelerated Direct2D/DirectWrite directly into the cached 32-bit premultiplied `DIBSection` used by `UpdateLayeredWindow`, avoiding 50+ MB of 3D GPU user-mode driver commit memory, ~18 GPU driver threads, and PCIe readback stalls
- **Zero-bitmap memory trim on Settings close**: hiding `SettingsWindow` (`WM_CLOSE`) releases its `DibSurface` pixel buffer (`release_pixels()`), keeping idle tray memory minimal (~18 MB private commit)
- **OS-native WinHTTP & WIC**: uses built-in Windows `winhttp.dll` (TLS 1.2/1.3, system proxy, gzip/deflate) and `WindowsCodecs.dll` instead of bundling heavy userland TLS/HTTP/image crates, keeping `VerbaCore.exe` around ~1.5 MB with fat LTO
- **Dedicated hook thread**: `WH_KEYBOARD_LL` and `WH_MOUSE_LL` run on `VerbaCore.InputHooks` (`THREAD_PRIORITY_ABOVE_NORMAL`) with a private `GetMessageW` pump and non-blocking `PostMessageW` notifications, guaranteeing `<300ms` `LowLevelHooksTimeout` compliance
- **Native IMM32 hold & persistent input**: `OverlayWindow` handles `WM_IME_STARTCOMPOSITION`, `WM_IME_COMPOSITION` (`GCS_COMPSTR` / `GCS_RESULTSTR`), and `WM_CHAR` directly on the layered HWND. While focused, `CapsLockService` forwards text, Alt, and Hangul keys natively; Escape latches cancellation until physical CapsLock release
- **Hook re-arm watchdog**: `VerbaCore.HookWatchdog` posts `WM_APP_REARM` every 45s (skipped mid-keystroke) to recover from OS-dropped hooks
- **Async selected-text grab**: `CursorTextService` snapshots source root/focus/caret HWNDs and PID before overlay activation and queries Office `OBJID_NATIVEOM`, UIA3 `TextPattern`, and `IAccessibleText` on `VerbaCore.Uia` (MTA) with a 2s deadline, supersession, password exclusion, and 2,000 UTF-16 code-unit surrogate-safe bound
- **Popup window reuse & idle readiness**: `OverlayWindow::pre_warm()` realizes the HWND and warms both input layouts at `alpha = 0` without stealing focus. Ordinary reactivation reuses the native HWND without `SW_HIDE`, falling back only when shell-cloaked (`DWM_CLOAKED_SHELL`). The 16ms animation timer runs only during active transitions or spinner rotation (`0%` idle CPU)
- **Independent foreground activation**: never uses `AttachThreadInput`. Quick-tap verifies foreground + keyboard focus with up to 6 asynchronous 40ms timer ticks and at most one guarded Left-Alt pair on the active input desktop when no modifiers are held
- **Zero-regex prompt & title processing**: `PromptBuilder::auto_select_mode` and `strip_echoed_title` use direct UTF-8/char scanners without regex engine allocations; live Markdown streaming throttles layout to 200ms and unwraps outer ` ```markdown ` fences

## Key Architecture Decisions
1. **CapsLock quasimodal**: `SetWindowsHookExW` `WH_KEYBOARD_LL` on a dedicated thread distinguishes QuickTap (<0.5s, no typing) from EnsoHold (≥0.5s or typed while held)
2. **7-provider SSE over WinHTTP**: `WinHttpTransport` + line-buffered SSE frame assembler → protocol-aware final-text extraction
3. **3 Lookup Modes**: Dictionary (≤3 words), Translate (>3 words), Assist (code/URL/path/formula/stack trace/JSON) — `PromptBuilder::auto_select_mode()`
4. **Layered Direct2D Overlay**: Per-pixel alpha `WS_EX_LAYERED` popup with 220ms CubicEase-Out entrance and 180ms CubicEase-In exit
5. **System tray**: Native `Shell_NotifyIconW` + hidden `HWND_MESSAGE` host window; only tray Exit terminates the app
6. **Static Localization**: Zero-allocation `LocalizationService` (`src/i18n.rs`) supporting Korean, English, Chinese, and Japanese live at runtime

## Build & Run
```powershell
cargo build --release
cargo run --release --bin VerbaCore
cargo test --release
cargo run --release --bin verbacore-bench -- --offscreen --selection --benchmark
```

## Documentation Sync Rules
When code changes, update these documents accordingly:
- **This file** (`copilot-instructions.md`): Project Structure, Tech Stack, Coding Conventions, Performance Patterns sections
- **`README.md`**: Features, Project Structure, Tech Stack sections
- **`.github/skills/glossary/SKILL.md`**: Element Glossary (when adding/removing/renaming elements)

Look up the row matching your change, then update only the sections named in each column (— means no update needed for that document):

| Change trigger | copilot-instructions.md (this file) | README.md | SKILL.md (glossary) |
|----------------|-------------------------------------|-----------|---------------------|
| New file/service added | Project Structure | Project Structure | — |
| File/service removed or renamed | Project Structure | Project Structure | Element Glossary |
| New Cargo dependency | Tech Stack | Tech Stack | — |
| New performance optimization | Performance Patterns | — | — |
| Coding convention added/changed | Coding Conventions | — | — |
| New UI element/shortcut/mode | — | — | Element Glossary |
| Feature added/removed | — | Features | — |

## Important Notes
- `VerbaCore.exe` uses `#![windows_subsystem = "windows"]` and only exits via the system tray menu (or installer restart)
- `verbacore-bench` is a console binary dedicated to Win32 popup, UIA selection, hook, and microbenchmark verification
- When debugging or running `--input-hooks`, terminate any running `VerbaCore.exe` instance first to avoid `WH_KEYBOARD_LL` hook conflicts
