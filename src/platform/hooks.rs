use crate::platform::win32::{cached_module_handle, toggle_caps_lock_off};
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::{
    GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetForegroundWindow, GetMessageW, PostThreadMessageW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT,
    LLKHF_INJECTED, MSG, MSLLHOOKSTRUCT, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP,
    WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_NCLBUTTONDOWN, WM_QUIT, WM_RBUTTONDOWN, WM_SYSKEYDOWN,
    WM_SYSKEYUP,
};

pub const LONG_PRESS_THRESHOLD_MS: u128 = 500;
const WM_APP_REARM: u32 = 0x8001;
const WM_APP_MOUSE_MONITORING: u32 = 0x8002;
const REARM_INTERVAL: Duration = Duration::from_secs(45);
const VK_CAPITAL_CODE: u32 = 0x14;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookEvent {
    CapsLockPressed { foreground_hwnd: isize },
    QuickTapReleased,
    LongPressReleased,
    HoldCancelled,
    BufferChanged(String),
    CharTyped(char),
    ModeSwitchRequested,
    EnterPressed,
    MousePressed { x: i32, y: i32 },
}

pub type HookCallbackFn = Box<dyn Fn(HookEvent) + Send + Sync + 'static>;

/// Internal mutable state accessed exclusively on the hook thread (or single-threaded unit tests).
#[derive(Default)]
struct HookMachine {
    caps_down: bool,
    buffer: String,
    caps_down_at: Option<Instant>,
    typed_while_held: bool,
    escape_cancelled_hold: bool,
    foreground_at_press: isize,
}

pub struct CapsLockService {
    inner: Arc<CapsLockInner>,
    hook_thread: Mutex<Option<JoinHandle<()>>>,
    rearm_stop: Option<mpsc::Sender<()>>,
}

struct CapsLockInner {
    disposed: AtomicBool,
    hook_thread_id: AtomicU32,
    kb_hook_id: AtomicIsize,
    mouse_hook_id: AtomicIsize,
    mouse_monitoring: AtomicBool,
    persistent_mode_active: AtomicBool,
    caps_down_flag: AtomicBool,
    typed_while_held_flag: AtomicBool,
    foreground_at_press: AtomicIsize,
    text_input_window: AtomicIsize,
    buffer_snapshot: Mutex<String>,
    machine: UnsafeCell<HookMachine>,
    listeners: Mutex<Vec<HookCallbackFn>>,
}

// Safety: `machine` is mutated exclusively on the dedicated hook thread (or single-threaded test harness).
unsafe impl Sync for CapsLockInner {}
unsafe impl Send for CapsLockInner {}

static ACTIVE_HOOK_INNER: AtomicIsize = AtomicIsize::new(0);

impl Default for CapsLockService {
    fn default() -> Self {
        Self::new()
    }
}

impl CapsLockService {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(CapsLockInner {
                disposed: AtomicBool::new(false),
                hook_thread_id: AtomicU32::new(0),
                kb_hook_id: AtomicIsize::new(0),
                mouse_hook_id: AtomicIsize::new(0),
                mouse_monitoring: AtomicBool::new(false),
                persistent_mode_active: AtomicBool::new(false),
                caps_down_flag: AtomicBool::new(false),
                typed_while_held_flag: AtomicBool::new(false),
                foreground_at_press: AtomicIsize::new(0),
                text_input_window: AtomicIsize::new(0),
                buffer_snapshot: Mutex::new(String::new()),
                machine: UnsafeCell::new(HookMachine::default()),
                listeners: Mutex::new(Vec::new()),
            }),
            hook_thread: Mutex::new(None),
            rearm_stop: None,
        }
    }

    pub fn subscribe<F>(&self, listener: F)
    where
        F: Fn(HookEvent) + Send + Sync + 'static,
    {
        self.inner
            .listeners
            .lock()
            .unwrap()
            .push(Box::new(listener));
    }

    pub fn is_caps_down(&self) -> bool {
        self.inner.caps_down_flag.load(Ordering::Acquire)
    }

    pub fn typed_while_held(&self) -> bool {
        self.inner.typed_while_held_flag.load(Ordering::Acquire)
    }

    pub fn foreground_window_at_press(&self) -> isize {
        self.inner.foreground_at_press.load(Ordering::Acquire)
    }

    pub fn set_foreground_window_at_press_for_test(&self, hwnd: isize) {
        self.inner
            .foreground_at_press
            .store(hwnd, Ordering::Release);
    }

    pub fn buffer(&self) -> String {
        self.inner.buffer_snapshot.lock().unwrap().clone()
    }

    pub fn clear_buffer(&self) {
        self.inner.buffer_snapshot.lock().unwrap().clear();
        self.inner.emit(HookEvent::BufferChanged(String::new()));
    }

    pub fn update_text_input(&self, value: &str) {
        *self.inner.buffer_snapshot.lock().unwrap() = value.to_string();
        if !value.is_empty() {
            self.inner
                .typed_while_held_flag
                .store(true, Ordering::Release);
        }
    }

    pub fn text_input_window(&self) -> isize {
        self.inner.text_input_window.load(Ordering::Acquire)
    }

    pub fn set_text_input_window(&self, hwnd: isize) {
        self.inner.text_input_window.store(hwnd, Ordering::Release);
    }

    pub fn set_persistent_mode_active(&self, active: bool) {
        self.inner
            .persistent_mode_active
            .store(active, Ordering::Release);
    }

    pub fn hook_thread_id(&self) -> u32 {
        self.inner.hook_thread_id.load(Ordering::Acquire)
    }

    pub fn is_mouse_hook_installed(&self) -> bool {
        self.inner.mouse_hook_id.load(Ordering::Acquire) != 0
    }

    pub fn install(&mut self) {
        if self.hook_thread.lock().unwrap().is_some() {
            return;
        }

        let (ready_tx, ready_rx) = mpsc::channel::<()>();
        let inner = Arc::clone(&self.inner);

        let handle = thread::Builder::new()
            .name("VerbaCore.InputHooks".to_string())
            .spawn(move || {
                hook_thread_main(inner, ready_tx);
            })
            .expect("Failed to spawn VerbaCore.InputHooks thread");

        let _ = ready_rx.recv_timeout(Duration::from_secs(5));
        *self.hook_thread.lock().unwrap() = Some(handle);

        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let rearm_inner = Arc::clone(&self.inner);
        thread::Builder::new()
            .name("VerbaCore.HookWatchdog".to_string())
            .spawn(move || {
                while stop_rx.recv_timeout(REARM_INTERVAL).is_err() {
                    if rearm_inner.disposed.load(Ordering::Acquire) {
                        break;
                    }
                    let tid = rearm_inner.hook_thread_id.load(Ordering::Acquire);
                    if tid != 0 {
                        unsafe {
                            let _ = PostThreadMessageW(tid, WM_APP_REARM, WPARAM(0), LPARAM(0));
                        }
                    }
                }
            })
            .ok();
        self.rearm_stop = Some(stop_tx);
    }

    pub fn set_mouse_monitoring(&self, enabled: bool) {
        if self.inner.disposed.load(Ordering::Acquire) {
            return;
        }
        self.inner
            .mouse_monitoring
            .store(enabled, Ordering::Release);
        let tid = self.inner.hook_thread_id.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_APP_MOUSE_MONITORING, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// Direct hook-machine invocation for deterministic unit & regression testing without global OS hooks.
    pub fn simulate_key_event(&self, msg: u32, vk_code: u32, injected: bool) -> isize {
        self.inner.process_key_event(msg, vk_code, injected).0
    }

    /// Synthetic event emitter used by isolated popup tests.
    pub fn emit_synthetic(&self, event: HookEvent) {
        self.inner.emit(event);
    }

    pub fn shutdown(&mut self) {
        if self.inner.disposed.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(tx) = self.rearm_stop.take() {
            let _ = tx.send(());
        }
        let tid = self.inner.hook_thread_id.swap(0, Ordering::AcqRel);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(join) = self.hook_thread.lock().unwrap().take() {
            let _ = join.join();
        }
    }
}

impl Drop for CapsLockService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl CapsLockInner {
    fn emit(&self, event: HookEvent) {
        let listeners = self.listeners.lock().unwrap();
        for cb in listeners.iter() {
            cb(event.clone());
        }
    }

    fn process_key_event(&self, msg: u32, vk_code: u32, is_injected: bool) -> LRESULT {
        let state = unsafe { &mut *self.machine.get() };

        if vk_code == VK_CAPITAL_CODE {
            if is_injected {
                return LRESULT(0);
            }
            if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN {
                if !state.caps_down {
                    state.caps_down = true;
                    state.buffer.clear();
                    state.typed_while_held = false;
                    state.caps_down_at = Some(Instant::now());
                    let fg = unsafe { GetForegroundWindow().0 as isize };
                    state.foreground_at_press = fg;

                    self.caps_down_flag.store(true, Ordering::Release);
                    self.typed_while_held_flag.store(false, Ordering::Release);
                    self.foreground_at_press.store(fg, Ordering::Release);
                    self.buffer_snapshot.lock().unwrap().clear();

                    self.emit(HookEvent::CapsLockPressed {
                        foreground_hwnd: fg,
                    });
                }
                return LRESULT(1);
            }

            if msg == WM_KEYUP || msg == WM_SYSKEYUP {
                if state.escape_cancelled_hold {
                    state.escape_cancelled_hold = false;
                    state.caps_down = false;
                    self.caps_down_flag.store(false, Ordering::Release);
                    toggle_caps_lock_off();
                    return LRESULT(1);
                }

                if state.caps_down {
                    state.caps_down = false;
                    self.caps_down_flag.store(false, Ordering::Release);
                    let elapsed_ms = state
                        .caps_down_at
                        .map(|t| t.elapsed().as_millis())
                        .unwrap_or(0);
                    let typed = state.typed_while_held
                        || self.typed_while_held_flag.load(Ordering::Acquire);

                    if !typed && elapsed_ms < LONG_PRESS_THRESHOLD_MS {
                        self.emit(HookEvent::QuickTapReleased);
                    } else {
                        self.emit(HookEvent::LongPressReleased);
                    }
                }
                toggle_caps_lock_off();
                return LRESULT(1);
            }
        }

        if state.caps_down && state.escape_cancelled_hold {
            return LRESULT(1);
        }

        if state.caps_down && (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN) {
            if vk_code == 0x09 {
                self.emit(HookEvent::ModeSwitchRequested);
                return LRESULT(1);
            }
            if vk_code == 0x1B {
                state.buffer.clear();
                state.escape_cancelled_hold = true;
                self.buffer_snapshot.lock().unwrap().clear();
                self.emit(HookEvent::HoldCancelled);
                return LRESULT(1);
            }

            let input_hwnd = self.text_input_window.load(Ordering::Acquire);
            let fg_hwnd = unsafe { GetForegroundWindow().0 as isize };
            if input_hwnd != 0 && fg_hwnd == input_hwnd {
                if !matches!(vk_code, 0x10 | 0x11 | 0x12 | 0x15 | 0xA0..=0xA5) {
                    state.typed_while_held = true;
                    self.typed_while_held_flag.store(true, Ordering::Release);
                }
                return LRESULT(0);
            }

            if let Some(ch) = vk_code_to_char(vk_code) {
                state.typed_while_held = true;
                self.typed_while_held_flag.store(true, Ordering::Release);
                state.buffer.push(ch);
                let snap = state.buffer.clone();
                *self.buffer_snapshot.lock().unwrap() = snap.clone();
                self.emit(HookEvent::CharTyped(ch));
                self.emit(HookEvent::BufferChanged(snap));
                return LRESULT(1);
            }

            if vk_code == 0x08 {
                if !state.buffer.is_empty() {
                    state.buffer.pop();
                    let snap = state.buffer.clone();
                    *self.buffer_snapshot.lock().unwrap() = snap.clone();
                    self.emit(HookEvent::BufferChanged(snap));
                }
                if !state.buffer.is_empty() || state.typed_while_held {
                    state.typed_while_held = true;
                    self.typed_while_held_flag.store(true, Ordering::Release);
                }
                return LRESULT(1);
            }

            if vk_code == 0x20 {
                state.typed_while_held = true;
                self.typed_while_held_flag.store(true, Ordering::Release);
                state.buffer.push(' ');
                let snap = state.buffer.clone();
                *self.buffer_snapshot.lock().unwrap() = snap.clone();
                self.emit(HookEvent::BufferChanged(snap));
                return LRESULT(1);
            }

            return LRESULT(1);
        }

        if self.persistent_mode_active.load(Ordering::Acquire)
            && !state.caps_down
            && (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN)
        {
            match vk_code {
                0x0D => {
                    self.emit(HookEvent::EnterPressed);
                    return LRESULT(1);
                }
                0x1B => {
                    state.buffer.clear();
                    self.buffer_snapshot.lock().unwrap().clear();
                    self.emit(HookEvent::BufferChanged(String::new()));
                    self.emit(HookEvent::QuickTapReleased);
                    return LRESULT(1);
                }
                0x09 => {
                    self.emit(HookEvent::ModeSwitchRequested);
                    return LRESULT(1);
                }
                0x08 => {
                    if !state.buffer.is_empty() {
                        state.buffer.pop();
                        let snap = state.buffer.clone();
                        *self.buffer_snapshot.lock().unwrap() = snap.clone();
                        self.emit(HookEvent::BufferChanged(snap));
                    }
                    return LRESULT(1);
                }
                0x20 => {
                    state.buffer.push(' ');
                    let snap = state.buffer.clone();
                    *self.buffer_snapshot.lock().unwrap() = snap.clone();
                    self.emit(HookEvent::BufferChanged(snap));
                    return LRESULT(1);
                }
                other => {
                    if let Some(ch) = vk_code_to_char(other) {
                        state.buffer.push(ch);
                        let snap = state.buffer.clone();
                        *self.buffer_snapshot.lock().unwrap() = snap.clone();
                        self.emit(HookEvent::CharTyped(ch));
                        self.emit(HookEvent::BufferChanged(snap));
                        return LRESULT(1);
                    }
                }
            }
        }

        LRESULT(0)
    }
}

fn hook_thread_main(inner: Arc<CapsLockInner>, ready: mpsc::Sender<()>) {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
        inner
            .hook_thread_id
            .store(GetCurrentThreadId(), Ordering::Release);
    }

    let raw_ptr = Arc::as_ptr(&inner) as isize;
    ACTIVE_HOOK_INNER.store(raw_ptr, Ordering::SeqCst);

    install_hooks_core(&inner);
    toggle_caps_lock_off();
    let _ = ready.send(());

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            if msg.hwnd.0.is_null() && msg.message == WM_APP_REARM {
                if !inner.disposed.load(Ordering::Acquire)
                    && !inner.caps_down_flag.load(Ordering::Acquire)
                {
                    uninstall_hooks_core(&inner);
                    install_hooks_core(&inner);
                }
                continue;
            }
            if msg.hwnd.0.is_null() && msg.message == WM_APP_MOUSE_MONITORING {
                update_mouse_hook_core(&inner);
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    uninstall_hooks_core(&inner);
    let _ = ACTIVE_HOOK_INNER.compare_exchange(raw_ptr, 0, Ordering::SeqCst, Ordering::SeqCst);
}

fn install_hooks_core(inner: &CapsLockInner) {
    unsafe {
        if let Ok(hhk) = SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(keyboard_hook_proc),
            cached_module_handle(),
            0,
        ) {
            inner.kb_hook_id.store(hhk.0 as isize, Ordering::Release);
        }
    }
    update_mouse_hook_core(inner);
}

fn update_mouse_hook_core(inner: &CapsLockInner) {
    let want =
        inner.mouse_monitoring.load(Ordering::Acquire) && !inner.disposed.load(Ordering::Acquire);
    let current = inner.mouse_hook_id.load(Ordering::Acquire);
    unsafe {
        if want {
            if current == 0 {
                if let Ok(hhk) = SetWindowsHookExW(
                    WH_MOUSE_LL,
                    Some(mouse_hook_proc),
                    cached_module_handle(),
                    0,
                ) {
                    inner.mouse_hook_id.store(hhk.0 as isize, Ordering::Release);
                }
            }
        } else if current != 0 {
            let _ = UnhookWindowsHookEx(HHOOK(current as *mut _));
            inner.mouse_hook_id.store(0, Ordering::Release);
        }
    }
}

fn uninstall_hooks_core(inner: &CapsLockInner) {
    let mouse = inner.mouse_hook_id.swap(0, Ordering::AcqRel);
    if mouse != 0 {
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(mouse as *mut _));
        }
    }
    let kb = inner.kb_hook_id.swap(0, Ordering::AcqRel);
    if kb != 0 {
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(kb as *mut _));
        }
    }
}

unsafe extern "system" fn keyboard_hook_proc(
    n_code: i32,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    let ptr = ACTIVE_HOOK_INNER.load(Ordering::Acquire);
    if ptr == 0 {
        return unsafe { CallNextHookEx(HHOOK::default(), n_code, w_param, l_param) };
    }
    let inner = unsafe { &*(ptr as *const CapsLockInner) };
    let hhk = HHOOK(inner.kb_hook_id.load(Ordering::Acquire) as *mut _);

    if n_code >= 0 && l_param.0 != 0 {
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let kb = unsafe { &*(l_param.0 as *const KBDLLHOOKSTRUCT) };
            let is_injected = (kb.flags.0 & LLKHF_INJECTED.0) != 0;
            inner.process_key_event(w_param.0 as u32, kb.vkCode, is_injected)
        }));
        if let Ok(lres) = res {
            if lres.0 != 0 {
                return lres;
            }
        }
    }

    unsafe { CallNextHookEx(hhk, n_code, w_param, l_param) }
}

unsafe extern "system" fn mouse_hook_proc(
    n_code: i32,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    let ptr = ACTIVE_HOOK_INNER.load(Ordering::Acquire);
    if ptr == 0 {
        return unsafe { CallNextHookEx(HHOOK::default(), n_code, w_param, l_param) };
    }
    let inner = unsafe { &*(ptr as *const CapsLockInner) };
    let hhk = HHOOK(inner.mouse_hook_id.load(Ordering::Acquire) as *mut _);

    if n_code >= 0
        && l_param.0 != 0
        && inner.mouse_monitoring.load(Ordering::Acquire)
        && matches!(
            w_param.0 as u32,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_NCLBUTTONDOWN
        )
    {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let ms = unsafe { &*(l_param.0 as *const MSLLHOOKSTRUCT) };
            inner.emit(HookEvent::MousePressed {
                x: ms.pt.x,
                y: ms.pt.y,
            });
        }));
    }

    unsafe { CallNextHookEx(hhk, n_code, w_param, l_param) }
}

fn vk_code_to_char(vk: u32) -> Option<char> {
    match vk {
        0x41..=0x5A => Some((b'a' + (vk - 0x41) as u8) as char),
        0x30..=0x39 => Some((b'0' + (vk - 0x30) as u8) as char),
        0x60..=0x69 => Some((b'0' + (vk - 0x60) as u8) as char),
        0xBD => Some('-'),
        0xBB => Some('='),
        0xDB => Some('['),
        0xDD => Some(']'),
        0xDC => Some('\\'),
        0xBA => Some(';'),
        0xDE => Some('\''),
        0xBC => Some(','),
        0xBE => Some('.'),
        0xBF => Some('/'),
        _ => None,
    }
}
