#![windows_subsystem = "windows"]

use chrono::{Duration as ChronoDuration, Utc};
use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use verbacore::i18n::{format_two, LocalizationService};
use verbacore::models::UpdateInfo;
use verbacore::platform::hooks::CapsLockService;
use verbacore::platform::hotkey::{HotkeyService, GLOBAL_HOTKEY_ID};
use verbacore::platform::selection::CursorTextService;
use verbacore::platform::win32::{
    apply_start_with_windows, cached_module_handle, enable_per_monitor_v2_dpi,
    is_start_with_windows_in_registry, show_info_box, show_warning_box, show_yes_no_box,
    SingleInstanceGuard,
};
use verbacore::services::ai::OpenAiService;
use verbacore::services::cache::LookupCacheService;
use verbacore::services::history::HistoryService;
use verbacore::services::settings::SettingsService;
use verbacore::services::updater::{UpdateService, CURRENT_VERSION};
use verbacore::services::winhttp::CancelToken;
use verbacore::ui::d2d::D2dEngine;
use verbacore::ui::overlay::OverlayWindow;
use verbacore::ui::settings_window::{SettingsCallbacks, SettingsViewModel, SettingsWindow};
use verbacore::ui::tray::{
    TrayIcon, CMD_TRAY_ABOUT, CMD_TRAY_CHECK_UPDATE, CMD_TRAY_EXIT, CMD_TRAY_SETTINGS, WM_APP_TRAY,
};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowLongPtrW, PostMessageW, PostQuitMessage, RegisterClassW, SetWindowLongPtrW,
    TranslateMessage, GWLP_USERDATA, HWND_MESSAGE, MSG, WINDOW_EX_STYLE, WINDOW_STYLE, WM_HOTKEY,
    WM_LBUTTONDBLCLK, WM_RBUTTONUP, WNDCLASSW,
};

const WM_APP_UPDATE_RESULT: u32 = 0x8030;
const WM_APP_EXIT_NOW: u32 = 0x8031;

struct UpdateCheckOutcome {
    info: Option<UpdateInfo>,
    available: bool,
    silent_if_none: bool,
}

struct HostAppState {
    host_hwnd: HWND,
    ai: Arc<OpenAiService>,
    settings: Arc<SettingsService>,
    loc: Arc<LocalizationService>,
    updater: Arc<UpdateService>,
    hotkey: HotkeyService,
    tray: Option<TrayIcon>,
    overlay: OverlayWindow,
    settings_win: Option<SettingsWindow>,
    d2d: Rc<D2dEngine>,
    cache: Arc<LookupCacheService>,
    history: Arc<HistoryService>,
    pending_updates: Arc<Mutex<Vec<UpdateCheckOutcome>>>,
}

fn main() {
    enable_per_monitor_v2_dpi();

    let cli_args: Vec<String> = std::env::args().skip(1).collect();
    let no_hook = cli_args.iter().any(|a| a == "--no-hook")
        || std::env::var("VERBACORE_NO_HOOK").as_deref() == Ok("1");
    let show_overlay_on_start = cli_args.iter().any(|a| a == "--show-overlay");
    let show_settings_on_start = cli_args.iter().any(|a| a == "--show-settings");

    let Some(_instance_guard) = SingleInstanceGuard::acquire() else {
        show_info_box(
            "VerbaCore",
            "VerbaCore is already running.\nVerbaCore가 이미 실행 중입니다.",
        );
        return;
    };

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let settings = SettingsService::new_default();
    settings.load();

    let history = HistoryService::new_default();
    history.load();

    let cache = LookupCacheService::new_default(Arc::clone(&settings));
    cache.load();

    let cur_settings = settings.get();
    let loc = Arc::new(LocalizationService::new(cur_settings.ui_language));

    if settings.is_first_run() {
        let in_reg = is_start_with_windows_in_registry();
        settings.update(|s| s.start_with_windows = in_reg);
    } else {
        apply_start_with_windows(cur_settings.start_with_windows);
    }

    let Ok(d2d_raw) = D2dEngine::new() else {
        show_warning_box("VerbaCore", "Failed to initialize Direct2D/DirectWrite.");
        return;
    };
    let d2d = Rc::new(d2d_raw);

    let ai = OpenAiService::new(Arc::clone(&settings));
    let updater = UpdateService::new(Arc::clone(&settings));

    let mut caps_service = CapsLockService::new();
    if !no_hook {
        caps_service.install();
    }
    let caps_lock = Arc::new(caps_service);

    let cursor_text = Arc::new(CursorTextService::new());

    let Ok(overlay) = OverlayWindow::new(
        Rc::clone(&d2d),
        Arc::clone(&ai) as Arc<dyn verbacore::ui::overlay::LookupBackend>,
        Arc::clone(&settings),
        Arc::clone(&history),
        Arc::clone(&cache),
        Arc::clone(&loc),
        Arc::clone(&caps_lock),
        Arc::clone(&cursor_text),
    ) else {
        show_warning_box("VerbaCore", "Failed to create VerbaCore overlay window.");
        return;
    };

    overlay.pre_warm();
    cursor_text.pre_warm();

    let host_hwnd = create_host_message_window();
    let mut hotkey = HotkeyService::new();
    let _ = hotkey.register(host_hwnd, &settings.get().global_hotkey);

    let tray = TrayIcon::new(host_hwnd, Arc::clone(&loc));
    let pending_updates = Arc::new(Mutex::new(Vec::<UpdateCheckOutcome>::new()));

    let app_state = Rc::new(RefCell::new(HostAppState {
        host_hwnd,
        ai: Arc::clone(&ai),
        settings: Arc::clone(&settings),
        loc: Arc::clone(&loc),
        updater: Arc::clone(&updater),
        hotkey,
        tray: Some(tray),
        overlay,
        settings_win: None,
        d2d: Rc::clone(&d2d),
        cache: Arc::clone(&cache),
        history: Arc::clone(&history),
        pending_updates: Arc::clone(&pending_updates),
    }));

    unsafe {
        let raw = Rc::into_raw(Rc::clone(&app_state));
        SetWindowLongPtrW(host_hwnd, GWLP_USERDATA, raw as isize);
    }

    if show_settings_on_start {
        app_state.borrow_mut().open_settings_window(&app_state);
    }
    if show_overlay_on_start {
        app_state.borrow().overlay.open_persistent_and_query(None);
    }

    // Background 24h auto-update check (5s after startup)
    if settings.get().auto_check_update {
        let settings_bg = Arc::clone(&settings);
        let updater_bg = Arc::clone(&updater);
        let pending_bg = Arc::clone(&pending_updates);
        let hwnd_int = host_hwnd.0 as isize;
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(5));
            let s = settings_bg.get();
            if Utc::now().signed_duration_since(s.last_update_check_utc) < ChronoDuration::hours(24)
            {
                return;
            }
            let cancel = CancelToken::new();
            let (info, available) = updater_bg.check(&cancel);
            pending_bg.lock().unwrap().push(UpdateCheckOutcome {
                info,
                available,
                silent_if_none: true,
            });
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_int as *mut c_void),
                    WM_APP_UPDATE_RESULT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });
    }

    // Main Windows message pump (consumes 0% CPU when idle!)
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Graceful cleanup
    {
        let mut st = app_state.borrow_mut();
        st.hotkey.unregister();
        if let Some(mut t) = st.tray.take() {
            t.remove();
        }
        if let Some(sw) = st.settings_win.take() {
            sw.destroy();
        }
        st.overlay.close_for_shutdown();
    }
    unsafe {
        if !host_hwnd.0.is_null() {
            let ptr = SetWindowLongPtrW(host_hwnd, GWLP_USERDATA, 0);
            if ptr != 0 {
                let _ = Rc::from_raw(ptr as *const RefCell<HostAppState>);
            }
            let _ = DestroyWindow(host_hwnd);
        }
        CoUninitialize();
    }
}

impl HostAppState {
    fn open_settings_window(&mut self, self_rc: &Rc<RefCell<HostAppState>>) {
        if self.settings_win.is_none() {
            let vm = SettingsViewModel::new(
                Arc::clone(&self.settings),
                Arc::clone(&self.loc),
                Arc::clone(&self.cache),
                Arc::clone(&self.history),
            )
            .with_ai(Arc::clone(&self.ai));

            let rc_save = Rc::downgrade(self_rc);
            let rc_upd = Rc::downgrade(self_rc);
            let rc_req = Rc::downgrade(self_rc);

            let callbacks = SettingsCallbacks {
                on_saved: Box::new(move |saved| {
                    if let Some(app) = rc_save.upgrade() {
                        if let Ok(mut st) = app.try_borrow_mut() {
                            if let Some(ref tray) = st.tray {
                                tray.refresh_tooltip();
                            }
                            let h = st.host_hwnd;
                            let _ = st.hotkey.register(h, &saved.global_hotkey);
                        }
                    }
                }),
                on_check_update: Box::new(move || {
                    if let Some(app) = rc_upd.upgrade() {
                        if let Ok(st) = app.try_borrow() {
                            st.spawn_update_check(false);
                        }
                    }
                }),
                on_requery: Box::new(move |query| {
                    if let Some(app) = rc_req.upgrade() {
                        if let Ok(st) = app.try_borrow() {
                            st.overlay.open_persistent_and_query(Some(&query));
                        }
                    }
                }),
            };

            if let Ok(win) = SettingsWindow::new(Rc::clone(&self.d2d), vm, callbacks) {
                self.settings_win = Some(win);
            }
        }
        if let Some(ref win) = self.settings_win {
            win.show();
        }
    }

    fn spawn_update_check(&self, silent_if_none: bool) {
        let updater = Arc::clone(&self.updater);
        let pending = Arc::clone(&self.pending_updates);
        let hwnd_int = self.host_hwnd.0 as isize;
        std::thread::spawn(move || {
            let cancel = CancelToken::new();
            let (info, available) = updater.check(&cancel);
            pending.lock().unwrap().push(UpdateCheckOutcome {
                info,
                available,
                silent_if_none,
            });
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_int as *mut c_void),
                    WM_APP_UPDATE_RESULT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });
    }

    fn handle_update_outcomes(&mut self) {
        let items: Vec<UpdateCheckOutcome> =
            std::mem::take(&mut *self.pending_updates.lock().unwrap());
        for outcome in items {
            let Some(info) = outcome.info else {
                if !outcome.silent_if_none {
                    show_warning_box("VerbaCore", self.loc.get("Update_Failed"));
                }
                continue;
            };
            if !outcome.available {
                if !outcome.silent_if_none {
                    show_info_box("VerbaCore", self.loc.get("Update_UpToDate"));
                }
                continue;
            }
            if outcome.silent_if_none && info.version == self.settings.get().skipped_update_version
            {
                continue;
            }

            let mut prompt = format_two(
                self.loc.get("Update_Available"),
                &info.version,
                CURRENT_VERSION,
            );
            if !info.release_notes.trim().is_empty() {
                prompt.push_str("\n\n");
                prompt.push_str(&info.release_notes);
            }

            if !show_yes_no_box("VerbaCore", &prompt) {
                if outcome.silent_if_none {
                    let ver = info.version.clone();
                    self.settings.update(|s| s.skipped_update_version = ver);
                    let _ = self.settings.save();
                }
                continue;
            }

            let updater = Arc::clone(&self.updater);
            let loc = Arc::clone(&self.loc);
            let hwnd_int = self.host_hwnd.0 as isize;
            std::thread::spawn(move || {
                let cancel = CancelToken::new();
                match updater.download(&info, &cancel) {
                    Ok(path) => {
                        if UpdateService::launch_installer(&path).is_ok() {
                            unsafe {
                                let _ = PostMessageW(
                                    HWND(hwnd_int as *mut c_void),
                                    WM_APP_EXIT_NOW,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                    }
                    Err(err) => {
                        show_warning_box(
                            "VerbaCore",
                            &format!("{}\n\n{err}", loc.get("Update_Failed")),
                        );
                    }
                }
            });
        }
    }
}

fn create_host_message_window() -> HWND {
    unsafe {
        let cls: Vec<u16> = "VerbaCoreHostMessageWindow\0".encode_utf16().collect();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(host_wnd_proc),
            hInstance: cached_module_handle().into(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(cls.as_ptr()),
            PCWSTR(cls.as_ptr()),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            None,
            cached_module_handle(),
            None,
        )
        .unwrap_or_default()
    }
}

unsafe extern "system" fn host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    if ptr != 0 {
        // Reconstruct a temporary Rc without dropping it so we can pass `&Rc` cleanly
        let rc = unsafe { Rc::from_raw(ptr as *const RefCell<HostAppState>) };
        let result = (|| -> Option<LRESULT> {
            match msg {
                WM_HOTKEY if w_param.0 as i32 == GLOBAL_HOTKEY_ID => {
                    if let Ok(st) = rc.try_borrow() {
                        st.overlay.open_persistent_and_query(None);
                    }
                    Some(LRESULT(0))
                }
                WM_APP_TRAY => {
                    let event = (l_param.0 & 0xFFFF) as u32;
                    if event == WM_LBUTTONDBLCLK {
                        if let Ok(mut st) = rc.try_borrow_mut() {
                            st.open_settings_window(&rc);
                        }
                        return Some(LRESULT(0));
                    }
                    if event == WM_RBUTTONUP {
                        let cmd = rc
                            .try_borrow()
                            .ok()
                            .and_then(|st| st.tray.as_ref().and_then(|t| t.show_context_menu()));
                        if let Some(cmd_id) = cmd {
                            match cmd_id {
                                CMD_TRAY_SETTINGS => {
                                    if let Ok(mut st) = rc.try_borrow_mut() {
                                        st.open_settings_window(&rc);
                                    }
                                }
                                CMD_TRAY_CHECK_UPDATE => {
                                    if let Ok(st) = rc.try_borrow() {
                                        st.spawn_update_check(false);
                                    }
                                }
                                CMD_TRAY_ABOUT => {
                                    let text = rc
                                        .try_borrow()
                                        .map(|st| st.loc.get("Tray_AboutText"))
                                        .unwrap_or("VerbaCore");
                                    show_info_box("VerbaCore", text);
                                }
                                CMD_TRAY_EXIT => unsafe {
                                    PostQuitMessage(0);
                                },
                                _ => {}
                            }
                        }
                        return Some(LRESULT(0));
                    }
                    Some(LRESULT(0))
                }
                WM_APP_UPDATE_RESULT => {
                    if let Ok(mut st) = rc.try_borrow_mut() {
                        st.handle_update_outcomes();
                    }
                    Some(LRESULT(0))
                }
                WM_APP_EXIT_NOW => {
                    unsafe {
                        PostQuitMessage(0);
                    }
                    Some(LRESULT(0))
                }
                _ => None,
            }
        })();
        let _ = Rc::into_raw(rc);
        if let Some(res) = result {
            return res;
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, w_param, l_param) }
}
