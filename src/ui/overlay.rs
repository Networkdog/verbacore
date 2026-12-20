use crate::i18n::{format_one, LocalizationService};
use crate::models::{LookupHistoryItem, LookupMode, OverlayMonitor, OverlaySize};
use crate::platform::hooks::{CapsLockService, HookEvent};
use crate::platform::selection::CursorTextService;
use crate::platform::win32::{
    cached_module_handle, copy_text_to_clipboard, dpi_scale_for_hwnd, is_input_desktop_current,
    is_window_shell_cloaked, overlay_monitor_geometry, overlay_rect, primary_monitor_geometry,
    show_warning_box, try_unlock_foreground_for_quick_tap,
};
use crate::services::ai::{AiError, OpenAiService};
use crate::services::cache::LookupCacheService;
use crate::services::history::HistoryService;
use crate::services::markdown::{
    blocks_to_plain_text, normalize_markdown, parse_markdown_blocks, strip_echoed_title, MdBlock,
};
use crate::services::prompt::PromptBuilder;
use crate::services::settings::SettingsService;
use crate::services::winhttp::CancelToken;
use crate::ui::d2d::{
    argb_hex, draw_gradient_rounded_card, draw_soft_drop_shadow, draw_spinner_arc,
    draw_text_simple, measure_text_size, point_in_rect, rect_f, render_markdown_document,
    rounded_rect, solid_brush, D2dEngine, DibSurface,
};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use windows::core::PCWSTR;
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D_POINT_2F, D2D_RECT_F};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_WEIGHT_LIGHT, DWRITE_FONT_WEIGHT_REGULAR, DWRITE_FONT_WEIGHT_SEMI_BOLD,
};
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::UI::Input::Ime::{
    ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext, ImmSetCompositionWindow, CFS_POINT,
    COMPOSITIONFORM, GCS_COMPSTR, GCS_RESULTSTR,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, GetKeyState, SetFocus, VK_CONTROL};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetForegroundWindow, GetWindowLongPtrW,
    GetWindowRect, IsWindowVisible, KillTimer, LoadCursorW, PostMessageW, RegisterClassW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, CS_HREDRAW,
    CS_VREDRAW, GWLP_USERDATA, IDC_ARROW, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE,
    SW_SHOWNOACTIVATE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CHAR, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_KILLFOCUS,
    WM_LBUTTONDOWN, WM_MOUSEWHEEL, WM_SETFOCUS, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

pub const WM_APP_HOOK_QUEUE: u32 = 0x8020;
pub const WM_APP_WORKER_QUEUE: u32 = 0x8021;
const WM_APP_GEOMETRY: u32 = 0x8022;

const TIMER_ANIM: usize = 1;
const TIMER_AUTOHIDE: usize = 2;
const TIMER_IDLE_WARMUP: usize = 3;
const TIMER_QUICKTAP_FOCUS: usize = 4;

const ENTRANCE_DURATION_MS: f32 = 220.0;
const EXIT_DURATION_MS: f32 = 180.0;
const RENDER_THROTTLE_MS: u128 = 200;
const AUTO_HIDE_MS: u32 = 120_000;
const IDLE_WARMUP_MS: u32 = 30_000;

#[derive(Debug)]
enum WorkerMsg {
    SelectionReady {
        session: u64,
        gesture: u64,
        text: Option<String>,
        auto_submit_quick_tap: bool,
    },
    HoldReleaseSelectionReady {
        session: u64,
        gesture: u64,
        text: Option<String>,
    },
    StreamChunk {
        lookup_id: u64,
        chunk: String,
    },
    StreamDone {
        lookup_id: u64,
        full_text: String,
        cache_key: String,
        input: String,
    },
    StreamError {
        lookup_id: u64,
        error: AiError,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum AnimPhase {
    None,
    Entering { started: Instant },
    Exiting { started: Instant },
}

pub trait LookupBackend: Send + Sync {
    fn stream(
        &self,
        input: &str,
        mode: LookupMode,
        native_language: &str,
        foreign_language: &str,
        cancel: &CancelToken,
        on_chunk: &mut dyn FnMut(&str),
    ) -> Result<String, AiError>;

    /// Hint that a lookup is probably coming: lets the backend do slow, non-essential setup (such
    /// as acquiring an Entra token) in the background. Must not block.
    fn prewarm(self: Arc<Self>) {}
}

impl LookupBackend for OpenAiService {
    fn stream(
        &self,
        input: &str,
        mode: LookupMode,
        native_language: &str,
        foreign_language: &str,
        cancel: &CancelToken,
        on_chunk: &mut dyn FnMut(&str),
    ) -> Result<String, AiError> {
        self.stream_completion(
            input,
            mode,
            native_language,
            foreign_language,
            cancel,
            |c| on_chunk(c),
        )
    }

    fn prewarm(self: Arc<Self>) {
        self.prewarm_credentials();
    }
}

pub struct OverlayWindow {
    inner: Rc<RefCell<OverlayState>>,
}

struct OverlayState {
    hwnd: HWND,
    d2d: Rc<D2dEngine>,
    surface: DibSurface,

    ai: Arc<dyn LookupBackend>,
    settings: Arc<SettingsService>,
    history: Arc<HistoryService>,
    cache: Arc<LookupCacheService>,
    loc: Arc<LocalizationService>,
    caps_lock: Arc<CapsLockService>,
    cursor_text: Arc<CursorTextService>,

    hook_queue: Arc<Mutex<VecDeque<HookEvent>>>,
    worker_queue: Arc<Mutex<VecDeque<WorkerMsg>>>,
    gesture_counter: Arc<AtomicU64>,

    // Window & mode state
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    source_hwnd: HWND,
    alpha: u8,
    scale: f32,
    translate_y: f32,
    anim: AnimPhase,

    is_shown: bool,
    is_closing: bool,
    just_opened: bool,
    input_prepared: bool,
    persistent_mode: bool,
    hold_input_mode: bool,
    focusable_for_test: bool,
    hide_call_count: usize,

    current_mode: LookupMode,
    user_explicitly_set_mode: bool,

    // Input & IME state
    input_text: String,
    ime_comp: String,
    select_all: bool,
    input_compacted: bool,
    caret_dip_pt: (f32, f32),

    // Selection state
    selected_text_session: u64,
    selection_cancel: Option<CancelToken>,
    grabbed_selected_text: Option<String>,
    selection_ready: bool,

    // Focus recovery state
    focus_gesture: u64,
    focus_attempt: u32,
    focus_origin_hwnd: isize,

    // Lookup & Markdown result state
    lookup_seq: u64,
    is_lookup_in_progress: bool,
    lookup_cancel: Option<CancelToken>,
    loading_visible: bool,
    spinner_started: Instant,
    last_render_time: Option<Instant>,

    result_visible: bool,
    raw_markdown: String,
    parsed_blocks: Vec<MdBlock>,
    result_scroll_y: f32,
    result_total_h: f32,
    result_viewport_h: f32,

    status_text: String,
    ignore_cache_visible: bool,
    ignore_cache_for_next_lookup: bool,
    ignore_cache_rect: D2D_RECT_F,
    last_lookup_input: Option<String>,
}

impl OverlayWindow {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        d2d: Rc<D2dEngine>,
        ai: Arc<dyn LookupBackend>,
        settings: Arc<SettingsService>,
        history: Arc<HistoryService>,
        cache: Arc<LookupCacheService>,
        loc: Arc<LocalizationService>,
        caps_lock: Arc<CapsLockService>,
        cursor_text: Arc<CursorTextService>,
    ) -> Result<Self, String> {
        register_overlay_class();

        let surface = DibSurface::new(&d2d)?;
        let hook_queue = Arc::new(Mutex::new(VecDeque::new()));
        let worker_queue = Arc::new(Mutex::new(VecDeque::new()));
        let gesture_counter = Arc::new(AtomicU64::new(0));

        let hwnd = unsafe {
            let cls: Vec<u16> = "VerbaCoreOverlayWindow\0".encode_utf16().collect();
            let title: Vec<u16> = "VerbaCore Overlay\0".encode_utf16().collect();
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                PCWSTR(cls.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_POPUP,
                -32000,
                -32000,
                700,
                600,
                HWND::default(),
                None,
                cached_module_handle(),
                None,
            )
            .map_err(|e| format!("CreateWindowExW overlay failed: {e}"))?
        };

        let status_default = loc.get("Overlay_StatusDefault").to_string();
        let inner = Rc::new(RefCell::new(OverlayState {
            hwnd,
            d2d,
            surface,
            ai,
            settings,
            history,
            cache,
            loc,
            caps_lock: Arc::clone(&caps_lock),
            cursor_text,
            hook_queue: Arc::clone(&hook_queue),
            worker_queue,
            gesture_counter: Arc::clone(&gesture_counter),
            left: -32000,
            top: -32000,
            width: 700,
            height: 600,
            source_hwnd: HWND::default(),
            alpha: 0,
            scale: 1.0,
            translate_y: 0.0,
            anim: AnimPhase::None,
            is_shown: false,
            is_closing: false,
            just_opened: false,
            input_prepared: false,
            persistent_mode: false,
            hold_input_mode: false,
            focusable_for_test: true,
            hide_call_count: 0,
            current_mode: LookupMode::Dictionary,
            user_explicitly_set_mode: false,
            input_text: String::new(),
            ime_comp: String::new(),
            select_all: false,
            input_compacted: false,
            caret_dip_pt: (32.0, 88.0),
            selected_text_session: 0,
            selection_cancel: None,
            grabbed_selected_text: None,
            selection_ready: false,
            focus_gesture: 0,
            focus_attempt: 0,
            focus_origin_hwnd: 0,
            lookup_seq: 0,
            is_lookup_in_progress: false,
            lookup_cancel: None,
            loading_visible: false,
            spinner_started: Instant::now(),
            last_render_time: None,
            result_visible: false,
            raw_markdown: String::new(),
            parsed_blocks: Vec::new(),
            result_scroll_y: 0.0,
            result_total_h: 0.0,
            result_viewport_h: 360.0,
            status_text: status_default,
            ignore_cache_visible: false,
            ignore_cache_for_next_lookup: false,
            ignore_cache_rect: rect_f(0.0, 0.0, 0.0, 0.0),
            last_lookup_input: None,
        }));

        unsafe {
            let raw_rc = Rc::into_raw(Rc::clone(&inner));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_rc as isize);
        }

        // Subscribe non-blockingly to CapsLockService
        let h_int = hwnd.0 as isize;
        let q_clone = Arc::clone(&hook_queue);
        let g_clone = Arc::clone(&gesture_counter);
        caps_lock.subscribe(move |ev| {
            if matches!(ev, HookEvent::CapsLockPressed { .. }) {
                g_clone.fetch_add(1, Ordering::SeqCst);
            }
            q_clone.lock().unwrap().push_back(ev);
            unsafe {
                let _ = PostMessageW(
                    HWND(h_int as *mut c_void),
                    WM_APP_HOOK_QUEUE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });

        Ok(Self { inner })
    }

    pub fn hwnd(&self) -> HWND {
        self.inner.borrow().hwnd
    }

    /// Realizes the layered surface and lays out both input modes without stealing focus.
    pub fn pre_warm(&self) {
        let mut st = self.inner.borrow_mut();
        if let Err(err) = st.update_overlay_size() {
            show_warning_box("VerbaCore", &err);
            return;
        }
        st.left = -32000;
        st.top = -32000;
        st.alpha = 0;
        unsafe {
            let _ = ShowWindow(st.hwnd, SW_SHOWNOACTIVATE);
            let _ = SetTimer(st.hwnd, TIMER_IDLE_WARMUP, IDLE_WARMUP_MS, None);
        }
        st.warm_up_input_surface();
    }

    /// Opens the overlay in persistent mode and optionally executes `query` immediately (used by GlobalHotkey & History Re-query).
    pub fn open_persistent_and_query(&self, query: Option<&str>) {
        let mut st = self.inner.borrow_mut();
        if !st.is_shown {
            let source = unsafe { GetForegroundWindow() };
            if source != st.hwnd {
                st.source_hwnd = source;
            }
        }
        let gesture = st.gesture_counter.fetch_add(1, Ordering::SeqCst) + 1;
        st.enter_persistent_mode(gesture, false);
        if let Some(q) = query {
            let trimmed = q.trim().to_string();
            if !trimmed.is_empty() {
                st.input_text = trimmed.clone();
                st.select_all = false;
                st.repaint_and_present();
                st.perform_lookup(trimmed);
            }
        }
    }

    pub fn hide_overlay(&self) {
        self.inner.borrow_mut().hide_overlay();
    }

    pub fn close_for_shutdown(&self) {
        let hwnd = {
            let mut st = self.inner.borrow_mut();
            st.close_for_shutdown_core()
        };
        if !hwnd.0.is_null() {
            unsafe {
                let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                if ptr != 0 {
                    let _ = Rc::from_raw(ptr as *const RefCell<OverlayState>);
                }
                let _ = DestroyWindow(hwnd);
            }
        }
    }

    // ─── Inspection & Test Helpers ───────────────────────────────────────────

    pub fn is_shown(&self) -> bool {
        self.inner.borrow().is_shown
    }

    pub fn alpha(&self) -> u8 {
        self.inner.borrow().alpha
    }

    pub fn position(&self) -> (i32, i32) {
        let st = self.inner.borrow();
        (st.left, st.top)
    }

    pub fn dimensions(&self) -> (i32, i32) {
        let st = self.inner.borrow();
        (st.width, st.height)
    }

    pub fn input_text(&self) -> String {
        self.inner.borrow().input_text.clone()
    }

    pub fn set_input_text_for_test(&self, text: &str) {
        let mut st = self.inner.borrow_mut();
        st.input_text = text.to_string();
        st.select_all = false;
        if st.hold_input_mode {
            st.caps_lock.update_text_input(text);
        }
        st.repaint_and_present();
    }

    pub fn set_grabbed_selection_for_test(&self, text: Option<String>) {
        let mut st = self.inner.borrow_mut();
        st.grabbed_selected_text = text;
        st.selection_ready = true;
    }

    pub fn current_gesture(&self) -> u64 {
        self.inner.borrow().gesture_counter.load(Ordering::SeqCst)
    }

    pub fn set_focusable_for_test(&self, focusable: bool) {
        self.inner.borrow_mut().focusable_for_test = focusable;
    }

    pub fn set_lookup_in_progress_for_test(&self, in_progress: bool) {
        self.inner.borrow_mut().is_lookup_in_progress = in_progress;
    }

    pub fn run_quick_tap_focus_step_for_test(&self, gesture: u64) -> bool {
        let mut st = self.inner.borrow_mut();
        st.start_quick_tap_focus(gesture);
        st.tick_quick_tap_focus()
    }

    pub fn warm_up_for_test(&self) {
        self.inner.borrow_mut().warm_up_input_surface();
    }

    pub fn hide_call_count(&self) -> usize {
        self.inner.borrow().hide_call_count
    }

    pub fn render_snapshot_png(&self, path: &Path) -> Result<usize, String> {
        let mut st = self.inner.borrow_mut();
        st.scale = 1.0;
        st.translate_y = 0.0;
        st.render_surface()?;
        let non_zero = st.surface.pixels().iter().filter(|&&b| b != 0).count();
        st.surface.save_png(path)?;
        Ok(non_zero)
    }
}

impl OverlayState {
    fn update_overlay_size(&mut self) -> Result<(), String> {
        let primary = primary_monitor_geometry()?;
        let settings = self.settings.get();
        let rect = overlay_rect(
            primary,
            primary,
            settings.overlay_size,
            settings.popup_position,
            dpi_scale_for_hwnd(self.hwnd),
        );
        self.width = rect.right - rect.left;
        self.height = rect.bottom - rect.top;
        Ok(())
    }

    fn update_geometry(&mut self, current_monitor: bool) -> Result<(), String> {
        let primary = primary_monitor_geometry()?;
        let settings = self.settings.get();
        let target = if current_monitor {
            overlay_monitor_geometry(OverlayMonitor::Foreground, self.hwnd)?
        } else {
            overlay_monitor_geometry(settings.overlay_monitor, self.source_hwnd)?
        };
        let initial = overlay_rect(
            primary,
            target,
            settings.overlay_size,
            settings.popup_position,
            dpi_scale_for_hwnd(self.hwnd),
        );
        // Move the reused HWND before querying its DPI; offscreen warm-up may use another monitor.
        unsafe {
            SetWindowPos(
                self.hwnd,
                HWND::default(),
                initial.left,
                initial.top,
                initial.right - initial.left,
                initial.bottom - initial.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
            .map_err(|e| format!("SetWindowPos overlay failed: {e}"))?;
        }
        let rect = overlay_rect(
            primary,
            target,
            settings.overlay_size,
            settings.popup_position,
            dpi_scale_for_hwnd(self.hwnd),
        );
        self.left = rect.left;
        self.top = rect.top;
        self.width = rect.right - rect.left;
        self.height = rect.bottom - rect.top;
        Ok(())
    }

    fn font_scale(&self) -> f32 {
        match self.settings.get().overlay_size {
            OverlaySize::Small => 0.75,
            OverlaySize::Large => 1.15,
            OverlaySize::Medium | OverlaySize::Invalid(_) => 1.0,
        }
    }

    fn input_font_size(&self) -> f32 {
        let len = self.input_text.chars().count() + self.ime_comp.chars().count();
        let (disp_font, box_font) = match len {
            0..=20 => (72.0, 64.0),
            21..=60 => (40.0, 36.0),
            61..=150 => (28.0, 26.0),
            _ => (20.0, 18.0),
        };
        let base = if self.hold_input_mode {
            disp_font
        } else {
            box_font
        };
        base * self.font_scale()
    }

    fn prepare_input(&mut self) {
        self.hold_input_mode = false;
        self.caps_lock.set_text_input_window(0);
        self.input_text.clear();
        self.ime_comp.clear();
        self.select_all = false;
        self.input_compacted = false;
        self.result_visible = false;
        self.raw_markdown.clear();
        self.parsed_blocks.clear();
        self.result_scroll_y = 0.0;
        self.result_total_h = 0.0;
        self.loading_visible = false;
        self.status_text = self.loc.get("Overlay_StatusDefault").to_string();
        self.ignore_cache_visible = false;
        self.input_prepared = true;
    }

    fn warm_up_input_surface(&mut self) {
        if self.is_closing || self.is_shown || self.alpha != 0 {
            return;
        }
        if !self.input_prepared {
            self.prepare_input();
        }
        if let Err(err) = self.update_overlay_size() {
            show_warning_box("VerbaCore", &err);
            return;
        }
        let prev_hold = self.hold_input_mode;
        self.hold_input_mode = true;
        let _ = self.render_surface();
        self.hold_input_mode = prev_hold;
        let _ = self.render_surface();
    }

    fn show_overlay(&mut self) {
        if let Err(err) = self.update_geometry(false) {
            show_warning_box("VerbaCore", &err);
            return;
        }
        self.is_shown = true;

        unsafe {
            if IsWindowVisible(self.hwnd).as_bool() && is_window_shell_cloaked(self.hwnd) {
                self.hide_call_count += 1;
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            if !IsWindowVisible(self.hwnd).as_bool() {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
        }

        self.alpha = 20;
        self.scale = 0.92;
        self.translate_y = 18.0;
        self.anim = AnimPhase::Entering {
            started: Instant::now(),
        };
        self.repaint_and_present();

        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
            if self.focusable_for_test && GetForegroundWindow() == self.hwnd {
                let _ = SetFocus(self.hwnd);
                self.caps_lock.set_text_input_window(self.hwnd.0 as isize);
            }
            let _ = SetTimer(self.hwnd, TIMER_ANIM, 16, None);
        }
        self.caps_lock.set_mouse_monitoring(true);
        // MUTATION-CHECK Arc::clone(&self.ai).prewarm();
    }

    fn hide_overlay(&mut self) {
        self.cancel_quick_tap_focus();
        self.cancel_selection();
        if !self.is_shown {
            return;
        }

        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_AUTOHIDE);
        }
        if let Some(cancel) = self.lookup_cancel.take() {
            cancel.cancel();
        }
        self.is_lookup_in_progress = false;
        self.loading_visible = false;
        self.is_shown = false;
        self.persistent_mode = false;
        self.hold_input_mode = false;
        self.caps_lock.set_text_input_window(0);
        self.caps_lock.set_persistent_mode_active(false);
        self.caps_lock.set_mouse_monitoring(false);
        self.user_explicitly_set_mode = false;
        self.last_lookup_input = None;
        self.ignore_cache_for_next_lookup = false;
        self.ignore_cache_visible = false;

        self.anim = AnimPhase::Exiting {
            started: Instant::now(),
        };
        unsafe {
            let _ = SetTimer(self.hwnd, TIMER_ANIM, 16, None);
        }
    }

    fn finish_hide_now(&mut self) {
        self.anim = AnimPhase::None;
        self.alpha = 0;
        self.scale = 1.0;
        self.translate_y = 0.0;
        if !self.is_shown {
            self.left = -9999;
            self.top = -9999;
            self.prepare_input();
            self.repaint_and_present();
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND::default(),
                    self.left,
                    self.top,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }

    fn close_for_shutdown_core(&mut self) -> HWND {
        self.cancel_quick_tap_focus();
        self.cancel_selection();
        self.is_closing = true;
        self.is_shown = false;
        self.caps_lock.set_text_input_window(0);
        self.caps_lock.set_mouse_monitoring(false);
        if let Some(c) = self.lookup_cancel.take() {
            c.cancel();
        }
        let hwnd = self.hwnd;
        if !hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(hwnd, TIMER_ANIM);
                let _ = KillTimer(hwnd, TIMER_AUTOHIDE);
                let _ = KillTimer(hwnd, TIMER_IDLE_WARMUP);
                let _ = KillTimer(hwnd, TIMER_QUICKTAP_FOCUS);
            }
        }
        self.hwnd = HWND::default();
        hwnd
    }

    fn cancel_selection(&mut self) {
        self.selected_text_session = self.selected_text_session.wrapping_add(1);
        if let Some(c) = self.selection_cancel.take() {
            c.cancel();
        }
        self.grabbed_selected_text = None;
        self.selection_ready = false;
    }

    fn start_selection_grab(&mut self, fg_hwnd: isize, gesture: u64, auto_submit_quick_tap: bool) {
        self.cancel_selection();
        let session = self.selected_text_session;
        let cancel = CancelToken::new();
        self.selection_cancel = Some(cancel.clone());

        let handle = self.cursor_text.request_selected_text(fg_hwnd, &cancel);
        let wq = Arc::clone(&self.worker_queue);
        let hwnd_int = self.hwnd.0 as isize;
        std::thread::spawn(move || {
            let text = handle.wait();
            if !cancel.is_cancelled() {
                wq.lock().unwrap().push_back(WorkerMsg::SelectionReady {
                    session,
                    gesture,
                    text,
                    auto_submit_quick_tap,
                });
                unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd_int as *mut c_void),
                        WM_APP_WORKER_QUEUE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        });
    }

    fn cancel_quick_tap_focus(&mut self) {
        self.focus_gesture = 0;
        self.focus_attempt = 0;
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_QUICKTAP_FOCUS);
            }
        }
    }

    fn can_focus_quick_tap(&self, gesture: u64) -> bool {
        !self.is_closing
            && self.is_shown
            && self.persistent_mode
            && !self.result_visible
            && gesture != 0
            && gesture == self.gesture_counter.load(Ordering::SeqCst)
    }

    fn start_quick_tap_focus(&mut self, gesture: u64) {
        if !self.can_focus_quick_tap(gesture) {
            return;
        }
        self.cancel_quick_tap_focus();
        self.focus_gesture = gesture;
        self.focus_attempt = 0;
        let mut origin = self.caps_lock.foreground_window_at_press();
        if origin == 0 {
            origin = unsafe { GetForegroundWindow().0 as isize };
        }
        self.focus_origin_hwnd = origin;

        if !self.tick_quick_tap_focus() {
            unsafe {
                let _ = SetTimer(self.hwnd, TIMER_QUICKTAP_FOCUS, 40, None);
            }
        }
    }

    /// Performs one quick-tap focus attempt. Returns `true` if focus succeeded or aborted.
    fn tick_quick_tap_focus(&mut self) -> bool {
        let gesture = self.focus_gesture;
        if !self.can_focus_quick_tap(gesture) || self.focus_attempt >= 6 {
            self.cancel_quick_tap_focus();
            return true;
        }
        let attempt = self.focus_attempt;
        self.focus_attempt += 1;

        let my_hwnd = self.hwnd.0 as isize;
        let fg = unsafe { GetForegroundWindow().0 as isize };
        if fg != 0 && fg != my_hwnd && fg != self.focus_origin_hwnd {
            self.cancel_quick_tap_focus();
            return true;
        }
        if !is_input_desktop_current() {
            self.cancel_quick_tap_focus();
            return true;
        }

        unsafe {
            if fg != my_hwnd {
                let _ = SetForegroundWindow(self.hwnd);
            }
            if GetForegroundWindow().0 as isize == my_hwnd {
                if self.focusable_for_test {
                    let _ = SetFocus(self.hwnd);
                    self.caps_lock.set_text_input_window(my_hwnd);
                    if GetFocus().0 as isize == my_hwnd {
                        self.cancel_quick_tap_focus();
                        return true;
                    }
                }
            } else if attempt == 1 && fg != 0 && try_unlock_foreground_for_quick_tap() {
                let _ = SetForegroundWindow(self.hwnd);
                if self.focusable_for_test && GetForegroundWindow().0 as isize == my_hwnd {
                    let _ = SetFocus(self.hwnd);
                    self.caps_lock.set_text_input_window(my_hwnd);
                    if GetFocus().0 as isize == my_hwnd {
                        self.cancel_quick_tap_focus();
                        return true;
                    }
                }
            }
        }

        if self.focus_attempt >= 6 {
            self.cancel_quick_tap_focus();
            true
        } else {
            false
        }
    }

    fn drain_hook_events(&mut self) {
        loop {
            let ev = { self.hook_queue.lock().unwrap().pop_front() };
            let Some(ev) = ev else { break };
            self.handle_hook_event(ev);
        }
    }

    fn handle_hook_event(&mut self, ev: HookEvent) {
        if self.is_closing {
            return;
        }
        let gesture = self.gesture_counter.load(Ordering::SeqCst);

        match ev {
            HookEvent::CapsLockPressed { foreground_hwnd } => {
                self.cancel_quick_tap_focus();
                if self.is_shown {
                    self.just_opened = false;
                    return;
                }
                self.just_opened = true;
                if let Some(c) = self.lookup_cancel.take() {
                    c.cancel();
                }
                self.is_lookup_in_progress = false;
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_AUTOHIDE);
                }

                let fg = if foreground_hwnd != 0 {
                    foreground_hwnd
                } else {
                    self.caps_lock.foreground_window_at_press()
                };
                let fg = if fg == self.hwnd.0 as isize {
                    self.source_hwnd.0 as isize
                } else {
                    self.source_hwnd = HWND(fg as *mut c_void);
                    fg
                };
                self.start_selection_grab(fg, gesture, false);

                if self.input_prepared {
                    self.status_text = self.loc.get("Overlay_StatusDefault").to_string();
                } else {
                    self.prepare_input();
                }
                self.input_prepared = false;
                self.hold_input_mode = true;
                self.persistent_mode = false;
                self.show_overlay();
            }
            HookEvent::QuickTapReleased => {
                self.hold_input_mode = false;
                if self.is_shown && !self.just_opened {
                    self.hide_overlay();
                    return;
                }
                self.enter_persistent_mode(gesture, true);
            }
            HookEvent::LongPressReleased => {
                if !self.is_shown {
                    return;
                }
                self.persistent_mode = false;
                self.caps_lock.set_persistent_mode_active(false);
                let use_text = self.hold_input_mode;
                self.hold_input_mode = false;
                self.caps_lock.set_text_input_window(0);

                let mut input = if use_text {
                    format!("{}{}", self.input_text, self.ime_comp)
                        .trim()
                        .to_string()
                } else {
                    self.caps_lock.buffer().trim().to_string()
                };
                self.ime_comp.clear();

                if input.is_empty() && !self.caps_lock.typed_while_held() {
                    if self.selection_ready {
                        input = self
                            .grabbed_selected_text
                            .as_deref()
                            .unwrap_or("")
                            .trim()
                            .to_string();
                    } else if let Some(sel_cancel) = self.selection_cancel.clone() {
                        // Selection still in flight — wait asynchronously on worker thread
                        let session = self.selected_text_session;
                        let fg = self.caps_lock.foreground_window_at_press();
                        let handle = self.cursor_text.request_selected_text(fg, &sel_cancel);
                        let wq = Arc::clone(&self.worker_queue);
                        let hwnd_int = self.hwnd.0 as isize;
                        std::thread::spawn(move || {
                            let text = handle.wait();
                            wq.lock()
                                .unwrap()
                                .push_back(WorkerMsg::HoldReleaseSelectionReady {
                                    session,
                                    gesture,
                                    text,
                                });
                            unsafe {
                                let _ = PostMessageW(
                                    HWND(hwnd_int as *mut c_void),
                                    WM_APP_WORKER_QUEUE,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        });
                        return;
                    }
                }

                if input.is_empty() {
                    self.hide_overlay();
                } else {
                    self.perform_lookup(input);
                }
            }
            HookEvent::HoldCancelled => {
                self.hide_overlay();
            }
            HookEvent::BufferChanged(buf) => {
                if !self.is_shown {
                    return;
                }
                self.input_text = buf;
                self.select_all = false;
                self.repaint_and_present();
            }
            HookEvent::CharTyped(_) => {}
            HookEvent::ModeSwitchRequested => {
                self.cycle_mode();
            }
            HookEvent::EnterPressed => {
                let text = format!("{}{}", self.input_text, self.ime_comp)
                    .trim()
                    .to_string();
                self.ime_comp.clear();
                if !text.is_empty() {
                    self.perform_lookup(text);
                }
            }
            HookEvent::MousePressed { x, y } => {
                if !self.is_shown {
                    return;
                }
                let mut rect = RECT::default();
                unsafe {
                    if GetWindowRect(self.hwnd, &mut rect).is_ok()
                        && (x < rect.left || x >= rect.right || y < rect.top || y >= rect.bottom)
                    {
                        self.hide_overlay();
                    }
                }
            }
        }
    }

    fn enter_persistent_mode(&mut self, gesture: u64, reuse_in_flight_selection: bool) {
        self.just_opened = false;
        self.persistent_mode = true;
        self.hold_input_mode = false;
        self.caps_lock.set_persistent_mode_active(false);

        self.input_text.clear();
        self.ime_comp.clear();
        self.select_all = false;
        self.input_compacted = false;
        self.result_visible = false;
        self.raw_markdown.clear();
        self.parsed_blocks.clear();
        self.loading_visible = false;
        self.ignore_cache_visible = false;
        self.status_text = self.loc.get("Overlay_StatusInputPrompt").to_string();

        if !self.is_shown {
            self.show_overlay();
        } else {
            self.repaint_and_present();
        }

        self.start_quick_tap_focus(gesture);

        if reuse_in_flight_selection {
            if self.selection_ready {
                if let Some(sel) = self.grabbed_selected_text.clone() {
                    let trimmed = sel.trim().to_string();
                    if !trimmed.is_empty() && self.input_text.is_empty() {
                        self.input_text = trimmed.clone();
                        self.repaint_and_present();
                        self.perform_lookup(trimmed);
                    }
                }
            } else {
                let fg = self.caps_lock.foreground_window_at_press();
                self.start_selection_grab(fg, gesture, true);
            }
        }
    }

    fn drain_worker_messages(&mut self) {
        loop {
            let msg = { self.worker_queue.lock().unwrap().pop_front() };
            let Some(msg) = msg else { break };
            self.handle_worker_msg(msg);
        }
    }

    fn handle_worker_msg(&mut self, msg: WorkerMsg) {
        if self.is_closing {
            return;
        }
        match msg {
            WorkerMsg::SelectionReady {
                session,
                gesture,
                text,
                auto_submit_quick_tap,
            } => {
                if session != self.selected_text_session
                    || gesture != self.gesture_counter.load(Ordering::SeqCst)
                {
                    return;
                }
                self.selection_ready = true;
                self.grabbed_selected_text = text.clone();
                let Some(sel) = text else { return };
                let trimmed = sel.trim().to_string();
                if trimmed.is_empty() || !self.is_shown || self.result_visible {
                    return;
                }

                if self.persistent_mode && (auto_submit_quick_tap || !self.hold_input_mode) {
                    if self.input_text.is_empty() && self.ime_comp.is_empty() {
                        self.input_text = trimmed.clone();
                        self.repaint_and_present();
                        self.perform_lookup(trimmed);
                    }
                } else if self.hold_input_mode
                    && !self.caps_lock.typed_while_held()
                    && self.caps_lock.buffer().is_empty()
                    && self.input_text.is_empty()
                {
                    self.input_text = sel;
                    self.select_all = true;
                    self.repaint_and_present();
                }
            }
            WorkerMsg::HoldReleaseSelectionReady {
                session,
                gesture,
                text,
            } => {
                if session != self.selected_text_session
                    || !self.is_shown
                    || gesture != self.gesture_counter.load(Ordering::SeqCst)
                {
                    return;
                }
                self.selection_ready = true;
                self.grabbed_selected_text = text.clone();
                let input = text.unwrap_or_default().trim().to_string();
                if input.is_empty() {
                    self.hide_overlay();
                } else {
                    self.perform_lookup(input);
                }
            }
            WorkerMsg::StreamChunk { lookup_id, chunk } => {
                if lookup_id != self.lookup_seq || !self.is_shown {
                    return;
                }
                let first_chunk = self.raw_markdown.is_empty();
                self.raw_markdown.push_str(&chunk);
                if first_chunk {
                    self.loading_visible = false;
                    if matches!(
                        self.current_mode,
                        LookupMode::Translate | LookupMode::Assist
                    ) {
                        self.input_compacted = true;
                    }
                    self.result_visible = true;
                }
                let should_render = self
                    .last_render_time
                    .map(|t| t.elapsed().as_millis() >= RENDER_THROTTLE_MS)
                    .unwrap_or(true);
                if should_render {
                    self.last_render_time = Some(Instant::now());
                    self.rebuild_markdown_blocks();
                    self.repaint_and_present();
                }
            }
            WorkerMsg::StreamDone {
                lookup_id,
                full_text,
                cache_key,
                input,
            } => {
                if lookup_id != self.lookup_seq || !self.is_shown {
                    return;
                }
                self.is_lookup_in_progress = false;
                self.loading_visible = false;
                if matches!(
                    self.current_mode,
                    LookupMode::Translate | LookupMode::Assist
                ) {
                    self.input_compacted = true;
                }
                self.result_visible = true;
                self.raw_markdown = full_text.clone();
                self.rebuild_markdown_blocks();
                self.status_text = self.loc.get("Overlay_StatusDone").to_string();
                self.ignore_cache_visible = false;
                self.repaint_and_present();

                if self.settings.get().enable_lookup_cache && !full_text.is_empty() {
                    self.cache.put(&cache_key, &full_text);
                }
                self.history.add(LookupHistoryItem::new(input));
                self.reset_auto_hide_timer();
            }
            WorkerMsg::StreamError { lookup_id, error } => {
                if lookup_id != self.lookup_seq || !self.is_shown {
                    return;
                }
                self.is_lookup_in_progress = false;
                self.loading_visible = false;
                match error {
                    AiError::Cancelled => {
                        self.repaint_and_present();
                    }
                    AiError::Timeout => {
                        self.result_visible = true;
                        self.raw_markdown = self.loc.get("Overlay_TimeoutMarkdown").to_string();
                        self.rebuild_markdown_blocks();
                        self.status_text = self.loc.get("Overlay_StatusTimeout").to_string();
                        self.ignore_cache_visible = false;
                        self.repaint_and_present();
                        self.reset_auto_hide_timer();
                    }
                    other => {
                        self.result_visible = true;
                        self.raw_markdown =
                            format_one(self.loc.get("Overlay_ErrorMarkdown"), &other.to_string());
                        self.rebuild_markdown_blocks();
                        self.status_text = self.loc.get("Overlay_StatusError").to_string();
                        self.ignore_cache_visible = false;
                        self.repaint_and_present();
                        self.reset_auto_hide_timer();
                    }
                }
            }
        }
    }

    fn rebuild_markdown_blocks(&mut self) {
        let norm = normalize_markdown(&self.raw_markdown);
        let stripped = if self.current_mode == LookupMode::Dictionary {
            strip_echoed_title(&norm, self.last_lookup_input.as_deref())
        } else {
            norm.as_str()
        };
        self.parsed_blocks = parse_markdown_blocks(stripped);
    }

    fn cycle_mode(&mut self) {
        self.current_mode = self.current_mode.next();
        self.user_explicitly_set_mode = true;
        if let Some(last) = self.last_lookup_input.clone() {
            if self.is_lookup_in_progress {
                if let Some(c) = self.lookup_cancel.take() {
                    c.cancel();
                }
                self.is_lookup_in_progress = false;
            }
            self.perform_lookup(last);
        } else {
            self.repaint_and_present();
        }
    }

    fn perform_lookup(&mut self, input: String) {
        if self.is_lookup_in_progress {
            return;
        }
        let settings_snap = self.settings.get();
        if !settings_snap.has_configured_credentials() {
            let msg_key = if settings_snap.uses_entra_service_principal() {
                "Overlay_StatusNoEntraCredentials"
            } else {
                "Overlay_StatusNoApiKey"
            };
            self.status_text = self.loc.get(msg_key).to_string();
            self.ignore_cache_visible = false;
            self.repaint_and_present();
            self.reset_auto_hide_timer();
            return;
        }

        self.last_lookup_input = Some(input.clone());
        if !self.user_explicitly_set_mode {
            self.current_mode = PromptBuilder::auto_select_mode(&input);
        }

        if let Some(prev) = self.lookup_cancel.take() {
            prev.cancel();
        }
        let cancel = CancelToken::new();
        self.lookup_cancel = Some(cancel.clone());
        self.lookup_seq = self.lookup_seq.wrapping_add(1);
        let lookup_id = self.lookup_seq;

        let src = settings_snap.native_language.clone();
        let tgt = settings_snap.foreign_language.clone();
        let bypass_cache = self.ignore_cache_for_next_lookup;
        self.ignore_cache_for_next_lookup = false;

        let cache_key =
            LookupCacheService::make_key(&settings_snap, self.current_mode, &src, &tgt, &input);

        if settings_snap.enable_lookup_cache && !bypass_cache {
            if let Some(cached) = self.cache.try_get(&cache_key) {
                self.loading_visible = false;
                if matches!(
                    self.current_mode,
                    LookupMode::Translate | LookupMode::Assist
                ) {
                    self.input_compacted = true;
                }
                self.result_visible = true;
                self.result_scroll_y = 0.0;
                self.raw_markdown = cached;
                self.rebuild_markdown_blocks();
                self.status_text = self.loc.get("Overlay_StatusCached").to_string();
                self.ignore_cache_visible = true;
                self.repaint_and_present();
                self.history.add(LookupHistoryItem::new(input));
                self.reset_auto_hide_timer();
                return;
            }
        }

        self.is_lookup_in_progress = true;
        self.result_visible = false;
        self.raw_markdown.clear();
        self.parsed_blocks.clear();
        self.result_scroll_y = 0.0;
        self.loading_visible = true;
        self.spinner_started = Instant::now();
        self.last_render_time = None;
        self.status_text.clear();
        self.ignore_cache_visible = false;
        self.repaint_and_present();

        unsafe {
            let _ = SetTimer(self.hwnd, TIMER_ANIM, 16, None);
        }

        let ai = Arc::clone(&self.ai);
        let mode = self.current_mode;
        let wq = Arc::clone(&self.worker_queue);
        let hwnd_int = self.hwnd.0 as isize;

        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // In popup tests (`NoNetworkService`), stream() may return an immediate synchronous error or run on a worker thread.
        }));
        let _ = res;

        std::thread::spawn(move || {
            let mut on_chunk = |chunk: &str| {
                wq.lock().unwrap().push_back(WorkerMsg::StreamChunk {
                    lookup_id,
                    chunk: chunk.to_string(),
                });
                unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd_int as *mut c_void),
                        WM_APP_WORKER_QUEUE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            };

            match ai.stream(&input, mode, &src, &tgt, &cancel, &mut on_chunk) {
                Ok(full_text) => {
                    wq.lock().unwrap().push_back(WorkerMsg::StreamDone {
                        lookup_id,
                        full_text,
                        cache_key,
                        input,
                    });
                }
                Err(error) => {
                    wq.lock()
                        .unwrap()
                        .push_back(WorkerMsg::StreamError { lookup_id, error });
                }
            }
            unsafe {
                let _ = PostMessageW(
                    HWND(hwnd_int as *mut c_void),
                    WM_APP_WORKER_QUEUE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });
    }

    fn reset_auto_hide_timer(&self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = SetTimer(self.hwnd, TIMER_AUTOHIDE, AUTO_HIDE_MS, None);
            }
        }
    }

    fn on_timer(&mut self, timer_id: usize) {
        match timer_id {
            TIMER_ANIM => {
                let mut need_more = self.loading_visible;
                match self.anim {
                    AnimPhase::Entering { started } => {
                        let t = (started.elapsed().as_secs_f32() * 1000.0 / ENTRANCE_DURATION_MS)
                            .clamp(0.0, 1.0);
                        let eased = 1.0 - (1.0 - t).powi(3);
                        self.alpha = (eased * 255.0).round() as u8;
                        self.scale = 0.92 + 0.08 * eased;
                        self.translate_y = 18.0 * (1.0 - eased);
                        if t >= 1.0 {
                            self.alpha = 255;
                            self.scale = 1.0;
                            self.translate_y = 0.0;
                            self.anim = AnimPhase::None;
                        } else {
                            need_more = true;
                        }
                    }
                    AnimPhase::Exiting { started } => {
                        let t = (started.elapsed().as_secs_f32() * 1000.0 / EXIT_DURATION_MS)
                            .clamp(0.0, 1.0);
                        let eased = t.powi(3);
                        self.alpha = ((1.0 - eased) * 255.0).round() as u8;
                        self.scale = 1.0 - 0.05 * eased;
                        self.translate_y = 10.0 * eased;
                        if t >= 1.0 {
                            self.finish_hide_now();
                        } else {
                            need_more = true;
                        }
                    }
                    AnimPhase::None => {}
                }
                if self.anim != AnimPhase::None || self.loading_visible {
                    self.repaint_and_present();
                }
                if !need_more && !self.hwnd.0.is_null() {
                    unsafe {
                        let _ = KillTimer(self.hwnd, TIMER_ANIM);
                    }
                }
            }
            TIMER_AUTOHIDE => {
                unsafe {
                    let _ = KillTimer(self.hwnd, TIMER_AUTOHIDE);
                }
                self.hide_overlay();
            }
            TIMER_IDLE_WARMUP => {
                self.warm_up_input_surface();
            }
            TIMER_QUICKTAP_FOCUS => {
                self.tick_quick_tap_focus();
            }
            _ => {}
        }
    }

    fn repaint_and_present(&mut self) {
        if self.hwnd.0.is_null() {
            return;
        }
        if self.render_surface().is_ok() {
            self.surface
                .present_layered(self.hwnd, self.left, self.top, self.alpha);
        }
    }

    fn render_surface(&mut self) -> Result<(), String> {
        let dpi = dpi_scale_for_hwnd(self.hwnd);
        self.surface.begin_draw(self.width, self.height, dpi)?;

        let dip_w = (self.width as f32) / dpi;
        let dip_h = (self.height as f32) / dpi;
        let fscale = self.font_scale();

        let cx = dip_w * 0.5;
        let cy = dip_h * 0.5;
        let transform = Matrix3x2 {
            M11: self.scale,
            M12: 0.0,
            M21: 0.0,
            M22: self.scale,
            M31: cx - cx * self.scale,
            M32: cy - cy * self.scale + self.translate_y,
        };
        unsafe {
            self.surface.rt.SetTransform(&transform);
        }

        let card = rect_f(18.0, 18.0, dip_w - 18.0, dip_h - 18.0);
        draw_soft_drop_shadow(&self.surface.rt, card, 16.0, 16.0);
        draw_gradient_rounded_card(
            &self.surface.rt,
            card,
            16.0,
            argb_hex(0xEB1A_1A2E),
            argb_hex(0xEB14_1420),
        )?;

        if let Ok(inner_border) = solid_brush(&self.surface.rt, argb_hex(0x22FF_FFFF)) {
            let ib = rect_f(
                card.left + 0.5,
                card.top + 0.5,
                card.right - 0.5,
                card.bottom - 0.5,
            );
            unsafe {
                self.surface.rt.DrawRoundedRectangle(
                    &rounded_rect(ib, 15.5),
                    &inner_border,
                    1.0,
                    None,
                );
            }
        }

        let pad_x = 32.0;
        let pad_y = 24.0;
        let content_l = card.left + pad_x;
        let content_r = card.right - pad_x;
        let content_w = (content_r - content_l).max(60.0);
        let footer_h = 32.0;
        let footer_top = card.bottom - pad_y - footer_h;

        let mut body_top = card.top + pad_y;

        // Row 0: Input display / IME text box (hidden when compacted for Translate/Assist results)
        if !self.input_compacted {
            let in_font = self.input_font_size();
            let combined = format!("{}{}", self.input_text, self.ime_comp);
            let max_in_h = 220.0 * fscale;

            let (_, measured_h) = measure_text_size(
                &self.d2d,
                if combined.is_empty() { "A" } else { &combined },
                in_font,
                DWRITE_FONT_WEIGHT_LIGHT,
                content_w,
                true,
            );
            let input_h = measured_h.min(max_in_h);
            let input_rect = rect_f(content_l, body_top, content_r, body_top + input_h + 4.0);

            if self.select_all && !self.input_text.is_empty() {
                let (sel_w, sel_h) = measure_text_size(
                    &self.d2d,
                    &self.input_text,
                    in_font,
                    DWRITE_FONT_WEIGHT_LIGHT,
                    content_w,
                    true,
                );
                if let Ok(sel_b) = solid_brush(&self.surface.rt, argb_hex(0x5500_AAFF)) {
                    let sr = rect_f(
                        content_l - 2.0,
                        body_top,
                        (content_l + sel_w + 4.0).min(content_r),
                        body_top + sel_h.min(max_in_h),
                    );
                    unsafe {
                        self.surface
                            .rt
                            .FillRoundedRectangle(&rounded_rect(sr, 6.0), &sel_b);
                    }
                }
            }

            let drawn_w = draw_text_simple(
                &self.d2d,
                &self.surface.rt,
                &combined,
                input_rect,
                in_font,
                DWRITE_FONT_WEIGHT_LIGHT,
                argb_hex(0xFFFF_FFFF),
                false,
                true,
            );

            // Caret when waiting for input
            if !self.result_visible && !self.loading_visible {
                let caret_x = (content_l + drawn_w + 2.0).min(content_r - 4.0);
                let caret_h = (in_font * 1.12).min(input_h);
                let caret_y = body_top + (input_h - caret_h).max(0.0);
                self.caret_dip_pt = (caret_x, caret_y + caret_h);
                if let Ok(cb) = solid_brush(&self.surface.rt, argb_hex(0xD8FF_FFFF)) {
                    unsafe {
                        self.surface.rt.FillRectangle(
                            &rect_f(caret_x, caret_y, caret_x + 2.5, caret_y + caret_h),
                            &cb,
                        );
                    }
                }
            }

            body_top += input_h + 14.0;
        }

        // Row 1: Loading spinner OR Markdown ResultViewer
        let body_bottom = (footer_top - 12.0).max(body_top + 20.0);
        self.result_viewport_h = body_bottom - body_top;

        if self.loading_visible {
            let phase = self.spinner_started.elapsed().as_secs_f32() * 6.5;
            let mid_x = (content_l + content_r) * 0.5;
            let mid_y = (body_top + body_bottom) * 0.5 - 12.0;
            draw_spinner_arc(
                &self.surface.rt,
                mid_x,
                mid_y,
                16.0,
                phase,
                argb_hex(0xCCFF_FFFF),
            );
            let loading_lbl = self.loc.get("Overlay_Loading");
            let (lw, _) = measure_text_size(
                &self.d2d,
                loading_lbl,
                13.0,
                DWRITE_FONT_WEIGHT_REGULAR,
                300.0,
                false,
            );
            draw_text_simple(
                &self.d2d,
                &self.surface.rt,
                loading_lbl,
                rect_f(
                    mid_x - lw * 0.5,
                    mid_y + 26.0,
                    mid_x + lw * 0.5 + 8.0,
                    mid_y + 50.0,
                ),
                13.0,
                DWRITE_FONT_WEIGHT_REGULAR,
                argb_hex(0x70FF_FFFF),
                false,
                false,
            );
        } else if self.result_visible {
            let viewport = rect_f(content_l, body_top, content_r, body_bottom);
            let text_w = (content_w - 10.0).max(40.0);
            self.result_total_h = render_markdown_document(
                &self.d2d,
                None,
                &self.parsed_blocks,
                content_l,
                0.0,
                text_w,
                fscale,
            );
            let max_scroll = (self.result_total_h - self.result_viewport_h).max(0.0);
            self.result_scroll_y = self.result_scroll_y.clamp(0.0, max_scroll);

            unsafe {
                self.surface
                    .rt
                    .PushAxisAlignedClip(&viewport, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE_CONST);
            }
            let _ = render_markdown_document(
                &self.d2d,
                Some(&self.surface.rt),
                &self.parsed_blocks,
                content_l,
                body_top - self.result_scroll_y,
                text_w,
                fscale,
            );
            unsafe {
                self.surface.rt.PopAxisAlignedClip();
            }

            if max_scroll > 1.0 {
                let ratio = (self.result_viewport_h / self.result_total_h).clamp(0.08, 1.0);
                let thumb_h = (self.result_viewport_h * ratio).max(24.0);
                let track_avail = (self.result_viewport_h - thumb_h).max(1.0);
                let thumb_y = body_top + (self.result_scroll_y / max_scroll) * track_avail;
                if let Ok(sb) = solid_brush(&self.surface.rt, argb_hex(0x40FF_FFFF)) {
                    let sr = rect_f(content_r - 4.0, thumb_y, content_r, thumb_y + thumb_h);
                    unsafe {
                        self.surface
                            .rt
                            .FillRoundedRectangle(&rounded_rect(sr, 2.0), &sb);
                    }
                }
            }
        }

        // Row 2: Mode pill + Hint + Status + IgnoreCacheButton
        let mode_str = match self.current_mode {
            LookupMode::Dictionary | LookupMode::Invalid(_) => self.loc.get("Overlay_ModeDict"),
            LookupMode::Translate => self.loc.get("Overlay_ModeTrans"),
            LookupMode::Assist => self.loc.get("Overlay_ModeAssist"),
        };
        let (mode_w, _) = measure_text_size(
            &self.d2d,
            mode_str,
            13.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            240.0,
            false,
        );
        let pill_w = mode_w + 20.0;
        let pill_rect = rect_f(
            content_l,
            footer_top + 2.0,
            content_l + pill_w,
            footer_top + 30.0,
        );
        if let Ok(pill_bg) = solid_brush(&self.surface.rt, argb_hex(0x22FF_FFFF)) {
            unsafe {
                self.surface
                    .rt
                    .FillRoundedRectangle(&rounded_rect(pill_rect, 8.0), &pill_bg);
            }
        }
        draw_text_simple(
            &self.d2d,
            &self.surface.rt,
            mode_str,
            rect_f(
                pill_rect.left + 10.0,
                pill_rect.top,
                pill_rect.right,
                pill_rect.bottom,
            ),
            13.5,
            DWRITE_FONT_WEIGHT_SEMI_BOLD,
            argb_hex(0xC8FF_FFFF),
            true,
            false,
        );

        if !self.result_visible && !self.loading_visible {
            let hint = self.loc.get("Overlay_HintModeSwitch");
            draw_text_simple(
                &self.d2d,
                &self.surface.rt,
                hint,
                rect_f(
                    pill_rect.right + 2.0,
                    footer_top + 2.0,
                    content_r * 0.55,
                    footer_top + 30.0,
                ),
                12.5,
                DWRITE_FONT_WEIGHT_REGULAR,
                argb_hex(0x45FF_FFFF),
                true,
                true,
            );
        }

        let mut right_edge = content_r;
        self.ignore_cache_rect = rect_f(0.0, 0.0, 0.0, 0.0);
        if self.ignore_cache_visible {
            let btn_lbl = self.loc.get("Overlay_IgnoreCacheAndRetry");
            let (bw, _) = measure_text_size(
                &self.d2d,
                btn_lbl,
                12.0,
                DWRITE_FONT_WEIGHT_REGULAR,
                260.0,
                false,
            );
            let btn_w = bw + 20.0;
            let btn_rect = rect_f(
                right_edge - btn_w,
                footer_top + 3.0,
                right_edge,
                footer_top + 29.0,
            );
            self.ignore_cache_rect = btn_rect;
            if let Ok(bbg) = solid_brush(&self.surface.rt, argb_hex(0x30FF_FFFF)) {
                unsafe {
                    self.surface
                        .rt
                        .FillRoundedRectangle(&rounded_rect(btn_rect, 6.0), &bbg);
                }
            }
            if let Ok(bbr) = solid_brush(&self.surface.rt, argb_hex(0x55FF_FFFF)) {
                unsafe {
                    self.surface.rt.DrawRoundedRectangle(
                        &rounded_rect(btn_rect, 6.0),
                        &bbr,
                        1.0,
                        None,
                    );
                }
            }
            draw_text_simple(
                &self.d2d,
                &self.surface.rt,
                btn_lbl,
                rect_f(
                    btn_rect.left + 10.0,
                    btn_rect.top,
                    btn_rect.right,
                    btn_rect.bottom,
                ),
                12.0,
                DWRITE_FONT_WEIGHT_REGULAR,
                argb_hex(0xDDFF_FFFF),
                true,
                false,
            );
            right_edge = btn_rect.left - 10.0;
        }

        if !self.status_text.is_empty() {
            let (sw, _) = measure_text_size(
                &self.d2d,
                &self.status_text,
                12.5,
                DWRITE_FONT_WEIGHT_REGULAR,
                (right_edge - pill_rect.right - 16.0).max(40.0),
                false,
            );
            let sx = (right_edge - sw - 2.0).max(pill_rect.right + 12.0);
            draw_text_simple(
                &self.d2d,
                &self.surface.rt,
                &self.status_text,
                rect_f(sx, footer_top + 2.0, right_edge, footer_top + 30.0),
                12.5,
                DWRITE_FONT_WEIGHT_REGULAR,
                argb_hex(0x55FF_FFFF),
                true,
                true,
            );
        }

        unsafe {
            self.surface.rt.SetTransform(&Matrix3x2::identity());
        }
        self.surface.end_draw()
    }

    fn on_key_down(&mut self, vk: u32) -> bool {
        let ctrl = unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 };

        if vk == 0x09 {
            self.cycle_mode();
            return true;
        }
        if vk == 0x1B {
            self.hide_overlay();
            return true;
        }

        if ctrl {
            match vk {
                0x43 => {
                    // Ctrl+C
                    if self.result_visible {
                        let plain = blocks_to_plain_text(&self.parsed_blocks);
                        if !plain.is_empty() && copy_text_to_clipboard(self.hwnd, &plain) {
                            self.status_text = self.loc.get("Overlay_StatusCopied").to_string();
                            self.ignore_cache_visible = false;
                            self.repaint_and_present();
                        }
                    } else if !self.input_text.is_empty() {
                        let _ = copy_text_to_clipboard(self.hwnd, &self.input_text);
                    }
                    self.reset_auto_hide_timer();
                    return true;
                }
                0x41 => {
                    // Ctrl+A
                    if !self.result_visible && !self.input_text.is_empty() {
                        self.select_all = true;
                        self.repaint_and_present();
                    }
                    return true;
                }
                0x56 => {
                    // Ctrl+V
                    if !self.result_visible {
                        if let Some(clip) = read_clipboard_unicode(self.hwnd) {
                            if self.select_all {
                                self.input_text.clear();
                                self.select_all = false;
                            }
                            self.input_text.push_str(&clip);
                            if self.hold_input_mode {
                                self.caps_lock.update_text_input(&self.input_text);
                            }
                            self.repaint_and_present();
                        }
                    }
                    return true;
                }
                _ => {}
            }
        }

        if self.result_visible {
            match vk {
                0x26 => self.scroll_by(-48.0),                          // Up
                0x28 => self.scroll_by(48.0),                           // Down
                0x21 => self.scroll_by(-self.result_viewport_h * 0.85), // PgUp
                0x22 => self.scroll_by(self.result_viewport_h * 0.85),  // PgDn
                0x24 => self.scroll_by(-100_000.0),                     // Home
                0x23 => self.scroll_by(100_000.0),                      // End
                _ => {}
            }
            self.reset_auto_hide_timer();
            return true;
        }

        match vk {
            0x0D => {
                // Enter submits in persistent mode
                if !self.hold_input_mode {
                    let input = format!("{}{}", self.input_text, self.ime_comp)
                        .trim()
                        .to_string();
                    self.ime_comp.clear();
                    if !input.is_empty() {
                        self.perform_lookup(input);
                    }
                }
                true
            }
            0x08 | 0x2E => {
                // Backspace / Delete
                if self.select_all {
                    self.input_text.clear();
                    self.select_all = false;
                } else {
                    self.input_text.pop();
                }
                if self.hold_input_mode {
                    self.caps_lock.update_text_input(&self.input_text);
                }
                self.repaint_and_present();
                true
            }
            _ => false,
        }
    }

    fn on_char(&mut self, ch: char) {
        if self.result_visible || ch.is_control() {
            return;
        }
        if self.select_all {
            self.input_text.clear();
            self.select_all = false;
        }
        self.input_text.push(ch);
        if self.hold_input_mode {
            self.caps_lock.update_text_input(&self.input_text);
        }
        self.repaint_and_present();
    }

    fn on_ime_start_composition(&self) {
        unsafe {
            let himc = ImmGetContext(self.hwnd);
            if !himc.0.is_null() {
                let dpi = dpi_scale_for_hwnd(self.hwnd);
                let cf = COMPOSITIONFORM {
                    dwStyle: CFS_POINT,
                    ptCurrentPos: windows::Win32::Foundation::POINT {
                        x: (self.caret_dip_pt.0 * dpi) as i32,
                        y: (self.caret_dip_pt.1 * dpi) as i32,
                    },
                    rcArea: RECT::default(),
                };
                let _ = ImmSetCompositionWindow(himc, &cf);
                let _ = ImmReleaseContext(self.hwnd, himc);
            }
        }
    }

    fn on_ime_composition(&mut self, lparam: isize) -> bool {
        if self.result_visible {
            return false;
        }
        let flags = lparam as u32;
        let mut handled = false;
        unsafe {
            let himc = ImmGetContext(self.hwnd);
            if !himc.0.is_null() {
                if (flags & GCS_RESULTSTR.0) != 0 {
                    if let Some(committed) = read_imm_string(himc, GCS_RESULTSTR) {
                        if self.select_all {
                            self.input_text.clear();
                            self.select_all = false;
                        }
                        self.input_text.push_str(&committed);
                        self.ime_comp.clear();
                        if self.hold_input_mode {
                            self.caps_lock.update_text_input(&self.input_text);
                        }
                    }
                    handled = true;
                }
                if (flags & GCS_COMPSTR.0) != 0 {
                    if self.select_all {
                        self.input_text.clear();
                        self.select_all = false;
                    }
                    self.ime_comp = read_imm_string(himc, GCS_COMPSTR).unwrap_or_default();
                    handled = true;
                }
                let _ = ImmReleaseContext(self.hwnd, himc);
            }
        }
        if handled {
            self.repaint_and_present();
        }
        handled
    }

    fn on_ime_end_composition(&mut self) {
        if !self.ime_comp.is_empty() {
            self.ime_comp.clear();
            self.repaint_and_present();
        }
    }

    fn scroll_by(&mut self, delta_dip: f32) {
        let max_scroll = (self.result_total_h - self.result_viewport_h).max(0.0);
        let next = (self.result_scroll_y + delta_dip).clamp(0.0, max_scroll);
        if (next - self.result_scroll_y).abs() > 0.1 {
            self.result_scroll_y = next;
            self.repaint_and_present();
        }
    }

    fn on_mouse_down(&mut self, px_x: i32, px_y: i32) {
        self.reset_auto_hide_timer();
        if self.ignore_cache_visible && !self.is_lookup_in_progress {
            let dpi = dpi_scale_for_hwnd(self.hwnd);
            let dip_x = (px_x as f32) / dpi;
            let dip_y = (px_y as f32) / dpi;
            if point_in_rect(dip_x, dip_y, self.ignore_cache_rect) {
                if let Some(last) = self.last_lookup_input.clone() {
                    self.ignore_cache_for_next_lookup = true;
                    self.ignore_cache_visible = false;
                    self.status_text = self.loc.get("Overlay_Loading").to_string();
                    self.perform_lookup(last);
                }
            }
        }
    }
}

const D2D1_ANTIALIAS_MODE_PER_PRIMITIVE_CONST:
    windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE =
    windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE(0);

unsafe fn read_imm_string(
    himc: windows::Win32::UI::Input::Ime::HIMC,
    flag: windows::Win32::UI::Input::Ime::IME_COMPOSITION_STRING,
) -> Option<String> {
    let byte_len = unsafe { ImmGetCompositionStringW(himc, flag, None, 0) };
    if byte_len <= 0 {
        return Some(String::new());
    }
    let u16_len = (byte_len as usize) / 2;
    let mut buf = vec![0u16; u16_len];
    let read = unsafe {
        ImmGetCompositionStringW(
            himc,
            flag,
            Some(buf.as_mut_ptr() as *mut c_void),
            byte_len as u32,
        )
    };
    if read < 0 {
        None
    } else {
        Some(String::from_utf16_lossy(&buf[..(read as usize) / 2]))
    }
}

fn read_clipboard_unicode(hwnd: HWND) -> Option<String> {
    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        OpenClipboard(hwnd).ok()?;
        let res = (|| {
            let hdata = GetClipboardData(CF_UNICODETEXT).ok()?;
            let hmem = windows::Win32::Foundation::HGLOBAL(hdata.0);
            let ptr = GlobalLock(hmem) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while len < 4096 && *ptr.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            let _ = GlobalUnlock(hmem);
            Some(s)
        })();
        let _ = CloseClipboard();
        res
    }
}

fn register_overlay_class() {
    use std::sync::Once;
    static REG: Once = Once::new();
    REG.call_once(|| unsafe {
        let cls: Vec<u16> = "VerbaCoreOverlayWindow\0".encode_utf16().collect();
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: cached_module_handle().into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    });
}

unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    if ptr != 0 {
        let rc_ref = unsafe { &*(ptr as *const RefCell<OverlayState>) };
        match msg {
            WM_DPICHANGED | WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
                // SetWindowPos/UpdateLayeredWindow can deliver DPI messages while state is borrowed.
                let _ = unsafe {
                    PostMessageW(
                        hwnd,
                        WM_APP_GEOMETRY,
                        WPARAM(usize::from(msg == WM_DPICHANGED)),
                        LPARAM(0),
                    )
                };
                return LRESULT(0);
            }
            WM_APP_GEOMETRY => {
                if let Ok(mut st) = rc_ref.try_borrow_mut() {
                    if st.is_shown && !st.is_closing {
                        match st.update_geometry(w_param.0 != 0) {
                            Ok(()) => {
                                st.repaint_and_present();
                                if !st.ime_comp.is_empty() {
                                    st.on_ime_start_composition();
                                }
                            }
                            Err(err) => show_warning_box("VerbaCore", &err),
                        }
                    }
                }
                return LRESULT(0);
            }
            WM_APP_HOOK_QUEUE => {
                if let Ok(mut st) = rc_ref.try_borrow_mut() {
                    st.drain_hook_events();
                }
                return LRESULT(0);
            }
            WM_APP_WORKER_QUEUE => {
                if let Ok(mut st) = rc_ref.try_borrow_mut() {
                    st.drain_worker_messages();
                }
                return LRESULT(0);
            }
            WM_TIMER => {
                if let Ok(mut st) = rc_ref.try_borrow_mut() {
                    st.on_timer(w_param.0);
                }
                return LRESULT(0);
            }
            WM_SETFOCUS => {
                if let Ok(st) = rc_ref.try_borrow() {
                    if st.focusable_for_test {
                        st.caps_lock.set_text_input_window(hwnd.0 as isize);
                    }
                }
                return LRESULT(0);
            }
            WM_KILLFOCUS => {
                if let Ok(st) = rc_ref.try_borrow() {
                    st.caps_lock.set_text_input_window(0);
                }
                return LRESULT(0);
            }
            WM_KEYDOWN => {
                if let Ok(mut st) = rc_ref.try_borrow_mut() {
                    if st.on_key_down(w_param.0 as u32) {
                        return LRESULT(0);
                    }
                }
            }
            WM_CHAR => {
                if let Some(ch) = char::from_u32(w_param.0 as u32) {
                    if let Ok(mut st) = rc_ref.try_borrow_mut() {
                        st.on_char(ch);
                    }
                }
                return LRESULT(0);
            }
            WM_IME_STARTCOMPOSITION => {
                if let Ok(st) = rc_ref.try_borrow() {
                    st.on_ime_start_composition();
                }
                return LRESULT(0);
            }
            WM_IME_COMPOSITION => {
                let handled = if let Ok(mut st) = rc_ref.try_borrow_mut() {
                    st.on_ime_composition(l_param.0)
                } else {
                    false
                };
                if handled {
                    return LRESULT(0);
                }
            }
            WM_IME_ENDCOMPOSITION => {
                if let Ok(mut st) = rc_ref.try_borrow_mut() {
                    st.on_ime_end_composition();
                }
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                let delta = ((w_param.0 >> 16) & 0xFFFF) as i16;
                if let Ok(mut st) = rc_ref.try_borrow_mut() {
                    st.reset_auto_hide_timer();
                    if st.result_visible {
                        let notches = (delta as f32) / 120.0;
                        st.scroll_by(-notches * 56.0);
                    }
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let x = (l_param.0 & 0xFFFF) as i16 as i32;
                let y = ((l_param.0 >> 16) & 0xFFFF) as i16 as i32;
                if let Ok(mut st) = rc_ref.try_borrow_mut() {
                    st.on_mouse_down(x, y);
                }
                return LRESULT(0);
            }
            _ => {}
        }
    }
    let _ = (
        WINDOW_STYLE::default(),
        WINDOW_EX_STYLE::default(),
        D2D_POINT_2F::default(),
    );
    unsafe { DefWindowProcW(hwnd, msg, w_param, l_param) }
}
