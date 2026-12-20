use crate::models::{OverlayMonitor, OverlayPosition, OverlaySize, ThemeMode};
use std::ffi::c_void;
use std::sync::OnceLock;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, POINT, RECT,
};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_CLOAKED, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DWM_CLOAKED_SHELL,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop, UOI_NAME,
};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentThreadId, ReleaseMutex};
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, GetAsyncKeyState, GetKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD,
    KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_CAPITAL,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, MessageBoxW, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK, MB_YESNO,
};

pub const SINGLE_INSTANCE_MUTEX_NAME: &str = "VerbaCore_B3F8A2E1-7C4D-4E5A-9B2F-1A3C5D7E9F0B";

pub struct SingleInstanceGuard {
    handle: HANDLE,
}

impl SingleInstanceGuard {
    pub fn acquire() -> Option<Self> {
        let wide: Vec<u16> = SINGLE_INSTANCE_MUTEX_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let handle = CreateMutexW(None, true, PCWSTR(wide.as_ptr())).ok()?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                return None;
            }
            Some(Self { handle })
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.handle);
            let _ = CloseHandle(self.handle);
        }
    }
}

pub fn enable_per_monitor_v2_dpi() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub fn dpi_scale_for_hwnd(hwnd: HWND) -> f32 {
    unsafe {
        let dpi = if !hwnd.0.is_null() {
            let d = GetDpiForWindow(hwnd);
            if d > 0 {
                d
            } else {
                GetDpiForSystem()
            }
        } else {
            GetDpiForSystem()
        };
        if dpi == 0 {
            1.0
        } else {
            dpi as f32 / 96.0
        }
    }
}

pub fn cached_module_handle() -> windows::Win32::Foundation::HMODULE {
    static CACHED: OnceLock<usize> = OnceLock::new();
    let ptr = *CACHED.get_or_init(|| unsafe {
        GetModuleHandleW(PCWSTR::null())
            .map(|h| h.0 as usize)
            .unwrap_or(0)
    });
    windows::Win32::Foundation::HMODULE(ptr as *mut c_void)
}

pub fn is_caps_lock_on() -> bool {
    unsafe { (GetKeyState(VK_CAPITAL.0 as i32) & 0x0001) != 0 }
}

pub fn toggle_caps_lock_off() {
    if !is_caps_lock_on() {
        return;
    }
    unsafe {
        keybd_event(VK_CAPITAL.0 as u8, 0x45, Default::default(), 0);
        keybd_event(VK_CAPITAL.0 as u8, 0x45, KEYEVENTF_KEYUP, 0);
    }
}

pub fn is_input_desktop_current() -> bool {
    unsafe {
        let Ok(desktop) = OpenInputDesktop(
            windows::Win32::System::StationsAndDesktops::DESKTOP_CONTROL_FLAGS(0),
            false,
            windows::Win32::System::StationsAndDesktops::DESKTOP_ACCESS_FLAGS(0x0001),
        ) else {
            return false;
        };
        let mut input_name = [0u16; 256];
        let mut current_name = [0u16; 256];
        let mut req1 = 0u32;
        let mut req2 = 0u32;

        let ok = if let Ok(thread_desk) = GetThreadDesktop(GetCurrentThreadId()) {
            let r1 = GetUserObjectInformationW(
                HANDLE(desktop.0),
                UOI_NAME,
                Some(input_name.as_mut_ptr() as *mut c_void),
                (input_name.len() * 2) as u32,
                Some(&mut req1),
            );
            let r2 = GetUserObjectInformationW(
                HANDLE(thread_desk.0),
                UOI_NAME,
                Some(current_name.as_mut_ptr() as *mut c_void),
                (current_name.len() * 2) as u32,
                Some(&mut req2),
            );
            r1.is_ok()
                && r2.is_ok()
                && wide_slice_to_str(&input_name) == wide_slice_to_str(&current_name)
        } else {
            false
        };
        let _ = CloseDesktop(desktop);
        ok
    }
}

/// Sends a single guarded Left-Alt down/up pair to unlock Win32 foreground activation
/// when QuickTap activation was blocked, only on the active input desktop with no held modifiers.
pub fn try_unlock_foreground_for_quick_tap() -> bool {
    if !is_input_desktop_current() {
        return false;
    }
    unsafe {
        for vk in [0x10i32, 0x11, 0x12, 0x14, 0x5B, 0x5C] {
            if (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 {
                return false;
            }
        }
        let down = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0xA4),
                    wScan: 0x38,
                    dwFlags: Default::default(),
                    time: 0,
                    dwExtraInfo: 0x5643_4647,
                },
            },
        };
        let mut up = down;
        up.Anonymous.ki.dwFlags = KEYEVENTF_KEYUP;

        let inputs = [down, up];
        let sent = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        if sent == 1 {
            let _ = SendInput(&[up], std::mem::size_of::<INPUT>() as i32);
        }
        sent == 2
    }
}

pub fn is_window_shell_cloaked(hwnd: HWND) -> bool {
    unsafe {
        let mut cloaked: u32 = 0;
        let hr = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        );
        hr.is_err() || (cloaked & DWM_CLOAKED_SHELL) != 0
    }
}

pub fn apply_fluent_window_attributes(hwnd: HWND, dark_mode: bool) {
    unsafe {
        let dark: u32 = u32::from(dark_mode);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
        let round: u32 = DWMWCP_ROUND.0 as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &round as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
        // DWMSBT_MAINWINDOW = 2 (Mica on Windows 11 22H2+; benign no-op on Windows 10)
        let mica: u32 = 2;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &mica as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
    }
}

pub fn resolve_is_dark_theme(mode: ThemeMode) -> bool {
    match mode {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::System | ThemeMode::Invalid(_) => !system_uses_light_theme(),
    }
}

pub fn system_uses_light_theme() -> bool {
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
        .encode_utf16()
        .collect();
    let val_name: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut val: u32 = 0;
        let mut cb = std::mem::size_of::<u32>() as u32;
        let ok = RegQueryValueExW(
            hkey,
            PCWSTR(val_name.as_ptr()),
            None,
            None,
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut cb),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        ok && val == 1
    }
}

pub fn is_start_with_windows_in_registry() -> bool {
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0"
        .encode_utf16()
        .collect();
    let val_name: Vec<u16> = "VerbaCore\0".encode_utf16().collect();
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let mut cb: u32 = 0;
        let exists = RegQueryValueExW(
            hkey,
            PCWSTR(val_name.as_ptr()),
            None,
            None,
            None,
            Some(&mut cb),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        exists
    }
}

pub fn apply_start_with_windows(enable: bool) {
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0"
        .encode_utf16()
        .collect();
    let val_name: Vec<u16> = "VerbaCore\0".encode_utf16().collect();
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
        .is_err()
        {
            return;
        }
        if enable {
            if let Ok(exe) = std::env::current_exe() {
                if exe.is_file() {
                    let quoted = format!("\"{}\"\0", exe.display());
                    let wide: Vec<u16> = quoted.encode_utf16().collect();
                    let bytes =
                        std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
                    let _ = RegSetValueExW(hkey, PCWSTR(val_name.as_ptr()), 0, REG_SZ, Some(bytes));
                }
            }
        } else {
            let _ = RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr()));
        }
        let _ = RegCloseKey(hkey);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MonitorGeometry {
    pub bounds: RECT,
    pub work: RECT,
}

fn monitor_geometry(monitor: HMONITOR) -> Result<MonitorGeometry, String> {
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        return Err(format!(
            "GetMonitorInfoW failed: {}",
            windows::core::Error::from_win32()
        ));
    }
    Ok(MonitorGeometry {
        bounds: info.rcMonitor,
        work: info.rcWork,
    })
}

pub fn primary_monitor_geometry() -> Result<MonitorGeometry, String> {
    monitor_geometry(unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) })
}

pub fn overlay_monitor_geometry(
    policy: OverlayMonitor,
    source: HWND,
) -> Result<MonitorGeometry, String> {
    let monitor = unsafe {
        match policy {
            OverlayMonitor::Cursor => {
                let mut pt = POINT::default();
                GetCursorPos(&mut pt).map_err(|e| format!("GetCursorPos failed: {e}"))?;
                MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
            }
            OverlayMonitor::Foreground | OverlayMonitor::Invalid(_) if !source.0.is_null() => {
                MonitorFromWindow(source, MONITOR_DEFAULTTONEAREST)
            }
            _ => MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY),
        }
    };
    monitor_geometry(monitor)
}

/// Size is in physical pixels relative to the primary display, never multiplied by target DPI.
pub fn overlay_rect(
    primary: MonitorGeometry,
    target: MonitorGeometry,
    preset: OverlaySize,
    position: OverlayPosition,
    dpi_scale: f32,
) -> RECT {
    let ratio = match preset {
        OverlaySize::Small => 0.3,
        OverlaySize::Large => 0.5,
        _ => 0.4,
    };
    let work_w = (target.work.right - target.work.left).max(1);
    let work_h = (target.work.bottom - target.work.top).max(1);
    let margin = (20.0 * dpi_scale).round() as i32;
    let margin = margin.clamp(0, ((work_w.min(work_h) - 1) / 2).max(0));
    let base_w = ((primary.bounds.right - primary.bounds.left) as f32 * ratio)
        .round()
        .max(1.0);
    let base_h = ((primary.bounds.bottom - primary.bounds.top) as f32 * ratio)
        .round()
        .max(1.0);
    let fit = ((work_w - 2 * margin) as f32 / base_w)
        .min((work_h - 2 * margin) as f32 / base_h)
        .min(1.0);
    let width = (base_w * fit).round().max(1.0) as i32;
    let height = (base_h * fit).round().max(1.0) as i32;
    let left = match position {
        OverlayPosition::TopLeft | OverlayPosition::CenterLeft | OverlayPosition::BottomLeft => {
            target.work.left + margin
        }
        OverlayPosition::TopRight | OverlayPosition::CenterRight | OverlayPosition::BottomRight => {
            target.work.right - margin - width
        }
        _ => target.work.left + (work_w - width) / 2,
    };
    let top = match position {
        OverlayPosition::TopLeft | OverlayPosition::TopCenter | OverlayPosition::TopRight => {
            target.work.top + margin
        }
        OverlayPosition::BottomLeft
        | OverlayPosition::BottomCenter
        | OverlayPosition::BottomRight => target.work.bottom - margin - height,
        _ => target.work.top + (work_h - height) / 2,
    };
    RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

pub fn copy_text_to_clipboard(hwnd: HWND, text: &str) -> bool {
    const CF_UNICODETEXT: u32 = 13;
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = utf16.len() * 2;
    unsafe {
        if OpenClipboard(hwnd).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, byte_len) else {
            let _ = CloseClipboard();
            return false;
        };
        let locked = GlobalLock(hmem);
        if locked.is_null() {
            let _ = CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(utf16.as_ptr() as *const u8, locked as *mut u8, byte_len);
        let _ = GlobalUnlock(hmem);
        let ok = SetClipboardData(CF_UNICODETEXT, HANDLE(hmem.0)).is_ok();
        let _ = CloseClipboard();
        ok
    }
}

pub fn show_info_box(title: &str, text: &str) {
    let t: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let m: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = MessageBoxW(
            HWND::default(),
            PCWSTR(m.as_ptr()),
            PCWSTR(t.as_ptr()),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

pub fn show_warning_box(title: &str, text: &str) {
    let t: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let m: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = MessageBoxW(
            HWND::default(),
            PCWSTR(m.as_ptr()),
            PCWSTR(t.as_ptr()),
            MB_OK | MB_ICONWARNING,
        );
    }
}

pub fn show_yes_no_box(title: &str, text: &str) -> bool {
    let t: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let m: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let res = MessageBoxW(
            HWND::default(),
            PCWSTR(m.as_ptr()),
            PCWSTR(t.as_ptr()),
            MB_YESNO | MB_ICONQUESTION,
        );
        res.0 == 6 // IDYES
    }
}

fn wide_slice_to_str(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}
