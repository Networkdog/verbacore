use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use verbacore::i18n::LocalizationService;
use verbacore::models::{AppSettings, LookupMode, OverlayMonitor, OverlaySize, UiLanguage};
use verbacore::platform::hooks::{CapsLockService, HookEvent};
use verbacore::platform::selection::{CursorTextService, SELECTION_TIMEOUT_MS};
use verbacore::platform::win32::{
    dpi_scale_for_hwnd, enable_per_monitor_v2_dpi, overlay_monitor_geometry, overlay_rect,
    primary_monitor_geometry,
};
use verbacore::services::ai::{AiError, OpenAiService};
use verbacore::services::cache::LookupCacheService;
use verbacore::services::dpapi;
use verbacore::services::history::HistoryService;
use verbacore::services::markdown::{
    normalize_markdown, parse_markdown_blocks, strip_echoed_title,
};
use verbacore::services::settings::SettingsService;
use verbacore::services::winhttp::CancelToken;
use verbacore::ui::d2d::D2dEngine;
use verbacore::ui::overlay::{LookupBackend, OverlayWindow};
use verbacore::ui::settings_window::{render_settings_offscreen, SettingsViewModel};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::DataExchange::GetClipboardSequenceNumber;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, LoadLibraryW};
use windows::Win32::System::ProcessStatus::{
    EmptyWorkingSet, GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
use windows::Win32::UI::Input::KeyboardAndMouse::{mouse_event, SetFocus, MOUSEEVENTF_MOVE};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DestroyWindow, DispatchMessageW, GetWindowRect, PeekMessageW,
    SendMessageW, SetForegroundWindow, SetWindowsHookExW, ShowWindow, TranslateMessage,
    UnhookWindowsHookEx, HHOOK, MSG, PM_REMOVE, SW_SHOWNOACTIVATE, WH_MOUSE_LL, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_MOUSEMOVE, WM_SETTINGCHANGE, WS_CHILD,
    WS_POPUP, WS_VISIBLE,
};

struct NoNetworkBackend {
    last_input: Mutex<Option<String>>,
    call_count: AtomicUsize,
    prewarm_count: AtomicUsize,
}

impl NoNetworkBackend {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            last_input: Mutex::new(None),
            call_count: AtomicUsize::new(0),
            prewarm_count: AtomicUsize::new(0),
        })
    }

    fn last_input(&self) -> Option<String> {
        self.last_input.lock().unwrap().clone()
    }

    fn count(&self) -> usize {
        self.call_count.load(Ordering::SeqCst)
    }

    fn prewarms(&self) -> usize {
        self.prewarm_count.load(Ordering::SeqCst)
    }
}

impl LookupBackend for NoNetworkBackend {
    fn stream(
        &self,
        input: &str,
        _mode: LookupMode,
        _native_language: &str,
        _foreign_language: &str,
        _cancel: &CancelToken,
        _on_chunk: &mut dyn FnMut(&str),
    ) -> Result<String, AiError> {
        *self.last_input.lock().unwrap() = Some(input.to_string());
        self.call_count.fetch_add(1, Ordering::SeqCst);
        Err(AiError::Validation(
            "Network calls are forbidden in popup tests.".to_string(),
        ))
    }

    fn prewarm(self: Arc<Self>) {
        self.prewarm_count.fetch_add(1, Ordering::SeqCst);
    }
}

fn pump_messages_for(dur: Duration) {
    let deadline = Instant::now() + dur;
    let mut msg = MSG::default();
    unsafe {
        loop {
            while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    }
}

fn pump_until<F: FnMut() -> bool>(mut cond: F, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    let mut msg = MSG::default();
    unsafe {
        loop {
            while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if cond() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
    }
}

fn measure_current_process_memory() -> (f64, f64, u32) {
    unsafe {
        let proc = GetCurrentProcess();
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        let _ = GetProcessMemoryInfo(
            proc,
            &mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX as *mut _,
            pmc.cb,
        );
        let mut handles = 0u32;
        let _ = GetProcessHandleCount(proc, &mut handles);
        let ws_mb = (pmc.WorkingSetSize as f64) / (1024.0 * 1024.0);
        let priv_mb = (pmc.PrivateUsage as f64) / (1024.0 * 1024.0);
        (ws_mb, priv_mb, handles)
    }
}

fn run_offscreen_popup_suite() -> Result<(), String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let t0 = Instant::now();
    let d2d = Rc::new(D2dEngine::new()?);
    let settings = Arc::new(SettingsService::in_memory());
    let history = Arc::new(HistoryService::in_memory());
    let cache = LookupCacheService::in_memory(Arc::clone(&settings));
    let loc = Arc::new(LocalizationService::new(UiLanguage::Korean));
    let caps = Arc::new(CapsLockService::new());
    let cursor = Arc::new(CursorTextService::new());
    let ai = NoNetworkBackend::new();

    let overlay = OverlayWindow::new(
        Rc::clone(&d2d),
        ai.clone(),
        Arc::clone(&settings),
        Arc::clone(&history),
        Arc::clone(&cache),
        Arc::clone(&loc),
        Arc::clone(&caps),
        Arc::clone(&cursor),
    )?;

    overlay.pre_warm();
    pump_messages_for(Duration::from_millis(16));
    let startup_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t_first = Instant::now();
    caps.emit_synthetic(HookEvent::CapsLockPressed { foreground_hwnd: 0 });
    pump_until(|| overlay.is_shown(), Duration::from_secs(1));
    let first_ui_ready_ms = t_first.elapsed().as_secs_f64() * 1000.0;
    if ai.prewarms() == 0 {
        return Err("Opening the popup did not hint the backend to prewarm.".to_string());
    }

    overlay.set_input_text_for_test("한글");
    let snap_input_path = std::env::temp_dir().join("VerbaCore-rust-popup-input.png");
    let snap_path = std::env::temp_dir().join("VerbaCore-rust-popup-test.png");
    let non_zero_pixels = overlay.render_snapshot_png(&snap_input_path)?;
    if non_zero_pixels <= 10_000 {
        return Err(format!(
            "Popup rendered a blank surface ({non_zero_pixels} non-zero channels)."
        ));
    }
    let first_offscreen_ms = t_first.elapsed().as_secs_f64() * 1000.0;
    println!("startup-to-prewarm: {startup_ms:.2} ms");
    println!("first-after-prewarm: UI-ready={first_ui_ready_ms:.2} ms");
    println!("first-after-prewarm: offscreen-render={first_offscreen_ms:.2} ms");
    println!("Snapshot (input): {}", snap_input_path.display());

    overlay.hide_overlay();
    pump_until(|| overlay.alpha() == 0, Duration::from_secs(2));
    let pos_before = overlay.position();
    let t_warm = Instant::now();
    overlay.warm_up_for_test();
    println!(
        "idle-layout: {:.2} ms",
        t_warm.elapsed().as_secs_f64() * 1000.0
    );
    if overlay.position() != pos_before {
        return Err("Idle preparation moved the popup.".to_string());
    }

    for iter in 1..=5 {
        overlay.hide_overlay();
        pump_until(|| overlay.alpha() == 0, Duration::from_secs(2));
        unsafe {
            let _ = EmptyWorkingSet(GetCurrentProcess());
        }
        let t_trim = Instant::now();
        let prewarms_before = ai.prewarms();
        caps.emit_synthetic(HookEvent::CapsLockPressed { foreground_hwnd: 0 });
        pump_until(|| overlay.is_shown(), Duration::from_secs(1));
        if ai.prewarms() <= prewarms_before {
            return Err("Reopening the popup did not hint the backend to prewarm.".to_string());
        }
        let ui_ms = t_trim.elapsed().as_secs_f64() * 1000.0;
        let _ = overlay.render_snapshot_png(&snap_path)?;
        let render_ms = t_trim.elapsed().as_secs_f64() * 1000.0;
        println!("trimmed-{iter}: UI-ready={ui_ms:.2} ms, offscreen-render={render_ms:.2} ms");
    }
    if overlay.hide_call_count() != 0 {
        return Err("Ordinary popup reuse hid the native window.".to_string());
    }

    overlay.hide_overlay();
    caps.emit_synthetic(HookEvent::CapsLockPressed { foreground_hwnd: 0 });
    pump_messages_for(Duration::from_millis(260));
    if !overlay.is_shown() || overlay.position().0 < -1000 {
        return Err("An old hide completion hid the reopened popup.".to_string());
    }

    settings.update(|s| s.api_key = "popup-test-placeholder".to_string());
    let hold_sel = "한글 first paragraph.\n\nSecond paragraph.\n\nThird paragraph.";
    overlay.set_input_text_for_test(hold_sel);
    caps.emit_synthetic(HookEvent::LongPressReleased);
    pump_until(
        || ai.last_input().as_deref() == Some(hold_sel),
        Duration::from_secs(2),
    );
    if ai.last_input().as_deref() != Some(hold_sel) {
        return Err("Hold release did not submit multi-paragraph text.".to_string());
    }
    if caps.text_input_window() != 0 {
        return Err("Hold release retained native input routing.".to_string());
    }

    overlay.hide_overlay();
    pump_until(|| overlay.alpha() == 0, Duration::from_secs(2));
    caps.emit_synthetic(HookEvent::CapsLockPressed { foreground_hwnd: 0 });
    pump_until(|| overlay.is_shown(), Duration::from_secs(1));
    let prev_calls = ai.count();
    overlay.set_grabbed_selection_for_test(Some("selected text".to_string()));
    caps.emit_synthetic(HookEvent::HoldCancelled);
    pump_messages_for(Duration::from_millis(50));
    if overlay.is_shown() || ai.count() != prev_calls {
        return Err("Cancelling a hold triggered a lookup or left the popup open.".to_string());
    }

    caps.emit_synthetic(HookEvent::CapsLockPressed { foreground_hwnd: 0 });
    pump_until(|| overlay.is_shown(), Duration::from_secs(1));
    let (ox, oy) = overlay.position();
    let (ow, oh) = overlay.dimensions();
    caps.emit_synthetic(HookEvent::MousePressed {
        x: ox + ow / 2,
        y: oy + oh / 2,
    });
    pump_messages_for(Duration::from_millis(40));
    if !overlay.is_shown() {
        return Err("A click inside the popup dismissed it.".to_string());
    }
    caps.emit_synthetic(HookEvent::MousePressed {
        x: -32000,
        y: -32000,
    });
    pump_messages_for(Duration::from_millis(40));
    if overlay.is_shown() {
        return Err("An outside click did not dismiss the popup.".to_string());
    }
    if !history.is_empty() {
        return Err("Popup tests unexpectedly wrote history.".to_string());
    }

    let (ws_mb, priv_mb, handles) = measure_current_process_memory();
    println!(
        "MEMORY_ACTIVE: WorkingSet={ws_mb:.2} MB, PrivateCommit={priv_mb:.2} MB, Handles={handles}"
    );

    // Verify cached rich Markdown rendering + IgnoreCacheButton layout
    let sample_md = "```markdown\n## serendipity\n\n`/ˌser.ənˈdɪp.ə.t̬i/` `세런디피티`\n**명사** 뜻밖의 발견; 우연한 행운\n\n> 📌 **Serendip** (스리랑카의 옛 이름) + **-ity** (명사형 접미사): 옛 페르시아 동화 *세렌디프의 세 왕자*에서 유래한 단어입니다.\n\n일상에서 **의도하지 않았는데 우연히 마주친 귀중한 발견**을 뜻하며, 긍정적이고 따뜻한 뉘앙스를 담고 있습니다.\n\n---\n\n## 활용 예시\n* **Meeting her was pure serendipity.** — 그녀를 만난 건 순전한 행운이었다. *(낭만적 우연)*\n* **Penicillin was a famous serendipity.** — 페니실린은 유명한 우연한 발견이었다. *(과학적 발견)*\n```";
    let cache_key = LookupCacheService::make_key(
        &settings.get(),
        LookupMode::Dictionary,
        "Korean",
        "English",
        "serendipity",
    );
    cache.put(&cache_key, sample_md);
    overlay.open_persistent_and_query(Some("serendipity"));
    pump_messages_for(Duration::from_millis(30));
    let snap_md_path = std::env::temp_dir().join("VerbaCore-rust-popup-markdown.png");
    let md_pixels = overlay.render_snapshot_png(&snap_md_path)?;
    if md_pixels <= 20_000 {
        return Err("Markdown result snapshot rendered insufficient pixels.".to_string());
    }
    println!("Snapshot (markdown): {}", snap_md_path.display());
    let _ = history.clear();

    let original_hwnd = overlay.hwnd();
    for policy in [
        OverlayMonitor::Primary,
        OverlayMonitor::Foreground,
        OverlayMonitor::Cursor,
    ] {
        for preset in [OverlaySize::Small, OverlaySize::Medium, OverlaySize::Large] {
            overlay.hide_overlay();
            if !pump_until(|| overlay.alpha() == 0, Duration::from_secs(2)) {
                return Err("Overlay geometry test timed out hiding popup.".to_string());
            }
            settings.update(|s| {
                s.overlay_monitor = policy;
                s.overlay_size = preset;
            });
            overlay.open_persistent_and_query(None);
            let target = overlay_monitor_geometry(policy, overlay.hwnd())?;
            let primary = primary_monitor_geometry()?;
            let expected = overlay_rect(
                primary,
                target,
                preset,
                settings.get().popup_position,
                dpi_scale_for_hwnd(overlay.hwnd()),
            );
            let expected_size = (
                expected.right - expected.left,
                expected.bottom - expected.top,
            );
            if overlay.dimensions() != expected_size
                || overlay.position() != (expected.left, expected.top)
            {
                return Err(format!(
                    "Overlay primary-relative geometry mismatch for {policy:?}/{preset:?}."
                ));
            }
            let before = overlay.dimensions();
            let suggestion = RECT {
                left: expected.left,
                top: expected.top,
                right: expected.left + 5000,
                bottom: expected.top + 4000,
            };
            unsafe {
                SendMessageW(
                    overlay.hwnd(),
                    WM_DPICHANGED,
                    WPARAM(192 | (192 << 16)),
                    LPARAM(&suggestion as *const RECT as isize),
                );
            }
            pump_messages_for(Duration::from_millis(24));
            let during = overlay.dimensions();
            unsafe {
                SendMessageW(overlay.hwnd(), WM_DISPLAYCHANGE, WPARAM(0), LPARAM(0));
                SendMessageW(overlay.hwnd(), WM_SETTINGCHANGE, WPARAM(0), LPARAM(0));
            }
            pump_messages_for(Duration::from_millis(24));
            let after = overlay.dimensions();
            let mut native = RECT::default();
            unsafe { GetWindowRect(overlay.hwnd(), &mut native) }.map_err(|e| e.to_string())?;
            if before != during
                || before != after
                || overlay.hwnd() != original_hwnd
                || (native.right - native.left, native.bottom - native.top) != expected_size
            {
                return Err(format!(
                    "DPI/display messages changed fixed popup size for {policy:?}/{preset:?}."
                ));
            }
            println!("GEOMETRY {policy:?}/{preset:?}: before={before:?}, during={during:?}, after={after:?}");
        }
    }
    println!("PASS: three monitor policies, primary-relative presets, DPI/display/work-area messages, and fixed native HWND size");
    overlay.hide_overlay();
    if !pump_until(|| overlay.alpha() == 0, Duration::from_secs(2)) {
        return Err("Overlay source-monitor test timed out hiding popup.".to_string());
    }
    let cursor_monitor = overlay_monitor_geometry(OverlayMonitor::Cursor, HWND::default())?;
    let source = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            windows::core::w!("STATIC"),
            windows::core::w!("VerbaCore monitor probe"),
            WS_POPUP,
            cursor_monitor.work.left + 40,
            cursor_monitor.work.top + 40,
            100,
            100,
            HWND::default(),
            None,
            verbacore::platform::win32::cached_module_handle(),
            None,
        )
    }
    .map_err(|e| format!("CreateWindowExW monitor probe failed: {e}"))?;
    let source_check = (|| -> Result<(), String> {
        settings.update(|s| {
            s.overlay_monitor = OverlayMonitor::Foreground;
            s.overlay_size = OverlaySize::Medium;
        });
        caps.emit_synthetic(HookEvent::CapsLockPressed {
            foreground_hwnd: source.0 as isize,
        });
        if !pump_until(|| overlay.is_shown(), Duration::from_secs(1)) {
            return Err("Overlay source-monitor test timed out opening popup.".to_string());
        }
        let expected = overlay_rect(
            primary_monitor_geometry()?,
            cursor_monitor,
            OverlaySize::Medium,
            settings.get().popup_position,
            dpi_scale_for_hwnd(source),
        );
        let expected_size = (
            expected.right - expected.left,
            expected.bottom - expected.top,
        );
        if overlay.position() != (expected.left, expected.top)
            || overlay.dimensions() != expected_size
            || dpi_scale_for_hwnd(overlay.hwnd()) != dpi_scale_for_hwnd(source)
        {
            return Err("Overlay did not use the captured source monitor and DPI.".to_string());
        }
        caps.emit_synthetic(HookEvent::QuickTapReleased);
        pump_messages_for(Duration::from_millis(24));
        if overlay.dimensions() != expected_size {
            return Err("QuickTap changed the captured monitor's popup size.".to_string());
        }
        println!("PASS: captured source monitor at ({}, {}), DPI={}, Hold/QuickTap size={expected_size:?}",
            cursor_monitor.work.left, cursor_monitor.work.top, dpi_scale_for_hwnd(source));
        Ok(())
    })();
    unsafe { DestroyWindow(source) }
        .map_err(|e| format!("DestroyWindow monitor probe failed: {e}"))?;
    source_check?;
    overlay.close_for_shutdown();
    println!(
        "PASS: hold text submission, cancellation, native HWND reuse, and outside-click dismissal"
    );
    Ok(())
}

fn run_selection_suite() -> Result<(), String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let msftedit: Vec<u16> = "Msftedit.dll\0".encode_utf16().collect();
        let _ = LoadLibraryW(PCWSTR(msftedit.as_ptr()));
    }

    const EM_SETSEL: u32 = 0x00B1;
    const ES_MULTILINE: u32 = 0x0004;
    const ES_PASSWORD: u32 = 0x0020;
    const ES_NOHIDESEL: u32 = 0x0100;

    let selected =
        "selected text 한글\n\nSecond paragraph with multiple words.\n\nThird paragraph.";
    let full_doc = format!("before {selected} after");

    let await_selection =
        |handle: verbacore::platform::selection::SelectionHandle| -> Option<String> {
            loop {
                pump_messages_for(Duration::from_millis(8));
                match handle.wait_with_timeout(Duration::from_millis(4)) {
                    Ok(res) => return res,
                    Err(_) => continue,
                }
            }
        };

    unsafe {
        let hinst = GetModuleHandleW(PCWSTR::null()).unwrap_or_default();
        let host_cls: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let edit_cls: Vec<u16> = "RICHEDIT50W\0".encode_utf16().collect();
        let pwd_cls: Vec<u16> = "EDIT\0".encode_utf16().collect();

        let host = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(host_cls.as_ptr()),
            PCWSTR(host_cls.as_ptr()),
            WS_POPUP,
            -32000,
            -32000,
            360,
            180,
            HWND::default(),
            None,
            hinst,
            None,
        )
        .map_err(|e| e.to_string())?;

        let full_w: Vec<u16> = full_doc.encode_utf16().chain(std::iter::once(0)).collect();
        let richedit = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR(full_w.as_ptr()),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_MULTILINE | ES_NOHIDESEL),
            0,
            0,
            360,
            180,
            host,
            None,
            hinst,
            None,
        )
        .map_err(|e| e.to_string())?;

        let unrelated = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(host_cls.as_ptr()),
            PCWSTR(host_cls.as_ptr()),
            WS_POPUP,
            -32000,
            -32000,
            360,
            180,
            HWND::default(),
            None,
            hinst,
            None,
        )
        .map_err(|e| e.to_string())?;
        let unrel_txt: Vec<u16> = "selection in another window\0".encode_utf16().collect();
        let unrel_edit = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(edit_cls.as_ptr()),
            PCWSTR(unrel_txt.as_ptr()),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_MULTILINE | ES_NOHIDESEL),
            0,
            0,
            360,
            180,
            unrelated,
            None,
            hinst,
            None,
        )
        .map_err(|e| e.to_string())?;

        let _ = ShowWindow(host, SW_SHOWNOACTIVATE);
        let start_idx = "before ".encode_utf16().count();
        let sel_len = selected.encode_utf16().count();
        SendMessageW(
            richedit,
            EM_SETSEL,
            WPARAM(start_idx),
            LPARAM((start_idx + sel_len) as isize),
        );
        pump_messages_for(Duration::from_millis(30));

        let clip_seq = GetClipboardSequenceNumber();
        let svc = CursorTextService::new();
        let cancel = CancelToken::new();

        let got = await_selection(svc.request_selected_text(host.0 as isize, &cancel));
        if got.as_deref() != Some(selected) {
            let _ = DestroyWindow(unrelated);
            let _ = DestroyWindow(host);
            return Err(format!(
                "UIA selection mismatch: got={got:?}, expected={selected:?}"
            ));
        }

        let _ = ShowWindow(unrelated, SW_SHOWNOACTIVATE);
        let _ = SetForegroundWindow(unrelated);
        let _ = SetFocus(unrel_edit);
        SendMessageW(unrel_edit, EM_SETSEL, WPARAM(0), LPARAM(-1));
        pump_messages_for(Duration::from_millis(30));

        let got_after_focus_steal =
            await_selection(svc.request_selected_text(host.0 as isize, &cancel));
        if got_after_focus_steal.as_deref() != Some(selected) {
            let _ = DestroyWindow(unrelated);
            let _ = DestroyWindow(host);
            return Err("Selection lookup followed focus into a different window.".to_string());
        }

        SendMessageW(richedit, EM_SETSEL, WPARAM(0), LPARAM(0));
        pump_messages_for(Duration::from_millis(20));
        if await_selection(svc.request_selected_text(host.0 as isize, &cancel)).is_some() {
            let _ = DestroyWindow(unrelated);
            let _ = DestroyWindow(host);
            return Err("Caret-only range returned document text.".to_string());
        }

        let _ = DestroyWindow(richedit);
        let pwd_val: Vec<u16> = "never-extract-this\0".encode_utf16().collect();
        let pwd_hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(pwd_cls.as_ptr()),
            PCWSTR(pwd_val.as_ptr()),
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_PASSWORD | ES_NOHIDESEL),
            0,
            0,
            360,
            40,
            host,
            None,
            hinst,
            None,
        )
        .map_err(|e| e.to_string())?;
        SendMessageW(pwd_hwnd, EM_SETSEL, WPARAM(0), LPARAM(-1));
        pump_messages_for(Duration::from_millis(20));
        if await_selection(svc.request_selected_text(host.0 as isize, &cancel)).is_some() {
            let _ = DestroyWindow(unrelated);
            let _ = DestroyWindow(host);
            return Err("Password control exposed selected text!".to_string());
        }

        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        svc.enqueue_for_test(move || {
            let _ = started_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
        });
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        let pre_cancel = CancelToken::new();
        let pending = svc.request_selected_text(host.0 as isize, &pre_cancel);
        pre_cancel.cancel();
        if pending
            .wait_with_timeout(Duration::from_millis(500))
            .unwrap()
            .is_some()
        {
            return Err("Cancelled selection returned data.".to_string());
        }

        let stale = svc.request_selected_text(host.0 as isize, &cancel);
        let latest = svc.request_selected_text(host.0 as isize, &cancel);
        if stale
            .wait_with_timeout(Duration::from_millis(500))
            .unwrap()
            .is_some()
        {
            return Err("Supersession did not cancel stale selection request.".to_string());
        }
        if latest
            .wait_with_timeout(Duration::from_millis(SELECTION_TIMEOUT_MS + 800))
            .unwrap()
            .is_some()
        {
            return Err("Blocked provider did not respect 2s request deadline.".to_string());
        }

        let disp_pending = svc.request_selected_text(host.0 as isize, &cancel);
        let t_disp = Instant::now();
        svc.dispose_nonblocking();
        if t_disp.elapsed() >= Duration::from_millis(250) {
            return Err("Disposal blocked the caller.".to_string());
        }
        if disp_pending
            .wait_with_timeout(Duration::from_millis(500))
            .unwrap()
            .is_some()
        {
            return Err("Disposal left pending request alive.".to_string());
        }

        let _ = release_tx.send(());
        if !svc.join_worker_for_test(Duration::from_secs(2)) {
            return Err("Selection MTA worker did not exit cleanly.".to_string());
        }

        if GetClipboardSequenceNumber() != clip_seq {
            let _ = DestroyWindow(unrelated);
            let _ = DestroyWindow(host);
            return Err("Clipboard was modified during selection tests!".to_string());
        }

        let _ = DestroyWindow(unrelated);
        let _ = DestroyWindow(host);
    }

    println!("PASS: UIA RichEdit multi-paragraph selection, focus-steal isolation, password exclusion, cancellation, supersession, 2s deadline, and clipboard integrity");
    Ok(())
}

static PROBE_HOOK: AtomicUsize = AtomicUsize::new(0);
static PROBE_MOVES: AtomicUsize = AtomicUsize::new(0);
const PROBE_MARKER: usize = 0x5643_4254;

unsafe extern "system" fn mouse_probe_proc(
    n_code: i32,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    if n_code >= 0 && w_param.0 as u32 == WM_MOUSEMOVE && l_param.0 != 0 {
        let extra = unsafe { *((l_param.0 as *const u8).add(24) as *const usize) };
        if extra == PROBE_MARKER {
            PROBE_MOVES.fetch_add(1, Ordering::SeqCst);
        }
    }
    let h = HHOOK(PROBE_HOOK.load(Ordering::Acquire) as *mut c_void);
    unsafe { CallNextHookEx(h, n_code, w_param, l_param) }
}

fn run_input_hooks_suite() -> Result<(), String> {
    let mut caps = CapsLockService::new();
    caps.install();
    if caps.hook_thread_id() == unsafe { windows::Win32::System::Threading::GetCurrentThreadId() } {
        return Err("Hooks run on the caller's UI thread!".to_string());
    }

    let (ready_tx, ready_rx) = mpsc::channel();
    let (quit_tid_tx, quit_tid_rx) = mpsc::channel();
    let probe_thread = std::thread::spawn(move || unsafe {
        let tid = windows::Win32::System::Threading::GetCurrentThreadId();
        let _ = quit_tid_tx.send(tid);
        let h = SetWindowsHookExW(
            WH_MOUSE_LL,
            Some(mouse_probe_proc),
            GetModuleHandleW(PCWSTR::null()).unwrap_or_default(),
            0,
        )
        .expect("Failed to install test mouse probe");
        PROBE_HOOK.store(h.0 as usize, Ordering::Release);
        let _ = ready_tx.send(());
        let mut msg = MSG::default();
        while windows::Win32::UI::WindowsAndMessaging::GetMessageW(&mut msg, HWND::default(), 0, 0)
            .0
            > 0
        {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = UnhookWindowsHookEx(h);
    });
    ready_rx
        .recv_timeout(Duration::from_secs(2))
        .map_err(|e| e.to_string())?;
    let probe_tid = quit_tid_rx.recv().unwrap();

    let check_moves = || -> Result<f64, String> {
        let start = Instant::now();
        let expected = PROBE_MOVES.load(Ordering::SeqCst) + 32;
        for i in 0..32 {
            let dx = if i % 2 == 0 { 1 } else { -1 };
            unsafe {
                mouse_event(MOUSEEVENTF_MOVE, dx, 0, 0, PROBE_MARKER);
            }
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while PROBE_MOVES.load(Ordering::SeqCst) < expected {
            if Instant::now() >= deadline {
                return Err(format!(
                    "Mouse moves did not cross hook chain ({}/{expected})",
                    PROBE_MOVES.load(Ordering::SeqCst)
                ));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(start.elapsed().as_secs_f64() * 1000.0)
    };

    let ms_before = check_moves()?;
    caps.set_mouse_monitoring(true);
    let wait_install = Instant::now();
    while !caps.is_mouse_hook_installed() {
        if wait_install.elapsed() > Duration::from_secs(2) {
            return Err("Mouse hook installation needed a UI pump.".to_string());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let ms_during = check_moves()?;
    caps.set_mouse_monitoring(false);
    let wait_remove = Instant::now();
    while caps.is_mouse_hook_installed() {
        if wait_remove.elapsed() > Duration::from_secs(2) {
            return Err("Mouse hook removal needed a UI pump.".to_string());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    caps.shutdown();

    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
            probe_tid,
            0x0012,
            WPARAM(0),
            LPARAM(0),
        );
    }
    let _ = probe_thread.join();

    println!("PASS: dedicated hook thread & 32 paired mouse moves before ({ms_before:.2} ms) and during ({ms_during:.2} ms) WH_MOUSE_LL without UI pump");
    Ok(())
}

fn run_microbenchmarks() -> Result<(), String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let (ws0, priv0, handles0) = measure_current_process_memory();
    println!(
        "BENCH_IDLE_BASE: WorkingSet={ws0:.2} MB, PrivateCommit={priv0:.2} MB, Handles={handles0}"
    );

    let settings = Arc::new(SettingsService::in_memory());
    let cache = LookupCacheService::in_memory(Arc::clone(&settings));
    let s = settings.get();
    let key = LookupCacheService::make_key(
        &s,
        LookupMode::Dictionary,
        "Korean",
        "English",
        "serendipity",
    );
    cache.put(&key, "`/ˌser.ənˈdɪp.ə.t̬i/` **명사** 뜻밖의 행운");

    let t_cache = Instant::now();
    for _ in 0..10_000 {
        let k = LookupCacheService::make_key(
            &s,
            LookupMode::Dictionary,
            "Korean",
            "English",
            "Serendipity",
        );
        let hit = cache.try_get(&k);
        std::hint::black_box(hit);
    }
    let cache_us_per_op = t_cache.elapsed().as_secs_f64() * 1_000_000.0 / 10_000.0;
    println!("BENCH_CACHE_KEY_AND_LOOKUP: {cache_us_per_op:.2} us/op (10,000 ops)");

    let sample_md = "```markdown\n## serendipity\n\n`/ˌser.ənˈdɪp.ə.t̬i/` `세런디피티`\n**명사** 뜻밖의 발견; 우연한 행운\n\n> 📌 **Serendip** (스리랑카의 옛 이름) + **-ity** (명사형 접미사): 옛 페르시아 동화 *세렌디프의 세 왕자*에서 유래했습니다.\n\n일상에서 **의도하지 않았는데 우연히 마주친 귀중한 발견**을 뜻합니다.\n\n---\n\n## 활용 예시\n* **Meeting her was pure serendipity.** — 그녀를 만난 건 순전한 행운이었다.\n* **Penicillin was a famous serendipity in science.** — 페니실린은 과학계의 유명한 우연한 발견이었다.\n```";
    let t_md = Instant::now();
    for _ in 0..1_000 {
        let norm = normalize_markdown(sample_md);
        let stripped = strip_echoed_title(&norm, Some("serendipity"));
        let blocks = parse_markdown_blocks(stripped);
        std::hint::black_box(blocks);
    }
    let md_us_per_op = t_md.elapsed().as_secs_f64() * 1_000_000.0 / 1_000.0;
    println!("BENCH_MARKDOWN_PARSE: {md_us_per_op:.2} us/doc (1,000 docs)");

    let t_settings = Instant::now();
    let d2d = D2dEngine::new()?;
    let loc = Arc::new(LocalizationService::new(UiLanguage::Korean));
    let hist = Arc::new(HistoryService::in_memory());
    let mut vm = SettingsViewModel::new(
        Arc::clone(&settings),
        Arc::clone(&loc),
        Arc::clone(&cache),
        Arc::clone(&hist),
    );
    vm.advanced_expanded = true;
    for lang in [
        UiLanguage::Korean,
        UiLanguage::English,
        UiLanguage::Japanese,
        UiLanguage::Chinese,
    ] {
        loc.apply(lang);
        for w in [480, 760] {
            let _ = render_settings_offscreen(&d2d, &mut vm, w, 900, true)?;
        }
    }
    println!(
        "BENCH_SETTINGS_8_RENDERS_MS={:.2}",
        t_settings.elapsed().as_secs_f64() * 1000.0
    );

    Ok(())
}

fn main() {
    enable_per_monitor_v2_dpi();
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.first().map(|s| s.as_str()) == Some("--decrypt-dpapi") {
        let b64 = args.get(1).map(|s| s.as_str()).unwrap_or("");
        print!("{}", dpapi::unprotect_string(b64));
        return;
    }
    if args.first().map(|s| s.as_str()) == Some("--encrypt-dpapi") {
        let plain = args.get(1).map(|s| s.as_str()).unwrap_or("");
        print!(
            "{}",
            dpapi::protect_string(plain).expect("DPAPI encrypt failed")
        );
        return;
    }
    if args.first().map(|s| s.as_str()) == Some("--cache-key-sample") {
        let s = AppSettings {
            provider: verbacore::models::ApiProvider::Foundry,
            protocol: verbacore::models::InferenceProtocol::AnthropicMessages,
            reasoning_mode: Some(verbacore::models::ReasoningMode::AnthropicBudgeted),
            reasoning_effort: "default".to_string(),
            max_output_tokens: 16384,
            thinking_budget_tokens: 2048,
            token_limit_parameter: verbacore::models::OutputTokenParameter::MaxTokens,
            instruction_role: verbacore::models::InstructionRole::User,
            model: "production".to_string(),
            azure_endpoint: "https://sample.services.ai.azure.com/".to_string(),
            ..Default::default()
        };
        let input = args.get(1).map(|x| x.as_str()).unwrap_or("Hello 한글");
        let _ = OpenAiService::get_protocol(&s);
        print!(
            "{}",
            LookupCacheService::make_key(&s, LookupMode::Dictionary, "Korean", "English", input)
        );
        return;
    }

    if args.first().map(|s| s.as_str()) == Some("--verify-live-entra") {
        let settings = SettingsService::new_default();
        settings.load();
        let snap = settings.get();
        println!(
            "Loaded settings: provider={} authMode={} endpoint={} model={} hasCreds={}",
            snap.provider,
            snap.azure_auth_mode,
            snap.azure_endpoint,
            snap.model,
            snap.has_configured_credentials()
        );
        let svc = OpenAiService::new(Arc::clone(&settings));
        let cancel = CancelToken::new();

        let t1 = Instant::now();
        let mut chunks = 0usize;
        let mut first_chunk_ms = None;
        let res1 = svc
            .stream_completion(
                "serendipity",
                LookupMode::Dictionary,
                &snap.native_language,
                &snap.foreign_language,
                &cancel,
                |_| {
                    first_chunk_ms.get_or_insert_with(|| t1.elapsed().as_secs_f64() * 1000.0);
                    chunks += 1;
                },
            )
            .expect("Live Azure OpenAI stream_completion failed");
        println!(
            "PASS [live-aoai-stream]: chunks={chunks} chars={} first-chunk={:.1}ms elapsed={:.1}ms preview={:?}",
            res1.chars().count(),
            first_chunk_ms.unwrap_or(0.0),
            t1.elapsed().as_secs_f64() * 1000.0,
            res1.lines().next().unwrap_or("")
        );

        let t2 = Instant::now();
        let res2 = svc
            .get_completion(
                "Hold CapsLock and type a word.",
                LookupMode::Translate,
                &snap.native_language,
                &snap.foreign_language,
                &cancel,
            )
            .expect("Live Azure OpenAI cached-token get_completion failed");
        println!(
            "PASS [live-aoai-cached-token]: chars={} elapsed={:.1}ms preview={:?}",
            res2.chars().count(),
            t2.elapsed().as_secs_f64() * 1000.0,
            res2.lines().next().unwrap_or("")
        );

        // Each fresh service starts with an empty token cache, like the app after the cached token
        // expired. "prewarmed" gives the warm-up time to finish (the user holding CapsLock and
        // typing); "prewarm-overlap" starts the lookup at once and must wait for the same `az` run.
        for (label, settle) in [
            ("prewarmed", Duration::from_millis(2500)),
            ("prewarm-overlap", Duration::ZERO),
        ] {
            let warm = OpenAiService::new(Arc::clone(&settings));
            warm.prewarm_credentials();
            std::thread::sleep(settle);
            let tw = Instant::now();
            let mut first_ms = None;
            let text = warm
                .stream_completion(
                    "ubiquitous",
                    LookupMode::Dictionary,
                    &snap.native_language,
                    &snap.foreign_language,
                    &cancel,
                    |_| {
                        first_ms.get_or_insert_with(|| tw.elapsed().as_secs_f64() * 1000.0);
                    },
                )
                .expect("Live warm-up stream_completion failed");
            println!(
                "PASS [live-{label}]: chars={} first-chunk={:.1}ms elapsed={:.1}ms",
                text.chars().count(),
                first_ms.unwrap_or(0.0),
                tw.elapsed().as_secs_f64() * 1000.0
            );
        }

        if let (Some(foundry_ep), Some(foundry_dep)) = (args.get(1), args.get(2)) {
            let mem = Arc::new(SettingsService::in_memory());
            let ep = foundry_ep.clone();
            let dep = foundry_dep.clone();
            mem.update(|s| {
                *s = snap.clone();
                s.provider = verbacore::models::ApiProvider::Foundry;
                s.protocol = verbacore::models::InferenceProtocol::ChatCompletions;
                s.azure_endpoint = ep;
                s.model = dep;
            });
            let fsvc = OpenAiService::new(mem);
            let tf = Instant::now();
            let mut fchunks = 0usize;
            let fres = fsvc
                .stream_completion(
                    "resilience",
                    LookupMode::Dictionary,
                    &snap.native_language,
                    &snap.foreign_language,
                    &cancel,
                    |_| fchunks += 1,
                )
                .expect("Live Foundry stream_completion failed");
            println!(
                "PASS [live-foundry-stream]: chunks={fchunks} chars={} elapsed={:.1}ms preview={:?}",
                fres.chars().count(),
                tf.elapsed().as_secs_f64() * 1000.0,
                fres.lines().next().unwrap_or("")
            );
        }
        return;
    }

    let run_all = args.is_empty() || args.iter().any(|a| a == "--all");
    let mut failed = false;

    if run_all || args.iter().any(|a| a == "--offscreen") {
        if let Err(e) = run_offscreen_popup_suite() {
            eprintln!("FAIL [offscreen]: {e}");
            failed = true;
        }
    }
    if run_all || args.iter().any(|a| a == "--selection") {
        if let Err(e) = run_selection_suite() {
            eprintln!("FAIL [selection]: {e}");
            failed = true;
        }
    }
    if args.iter().any(|a| a == "--input-hooks") {
        if let Err(e) = run_input_hooks_suite() {
            eprintln!("FAIL [input-hooks]: {e}");
            failed = true;
        }
    }
    if run_all || args.iter().any(|a| a == "--benchmark") {
        if let Err(e) = run_microbenchmarks() {
            eprintln!("FAIL [benchmark]: {e}");
            failed = true;
        }
    }

    if failed {
        std::process::exit(1);
    }
}
