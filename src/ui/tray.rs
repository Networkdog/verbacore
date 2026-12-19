use crate::i18n::LocalizationService;
use crate::platform::win32::cached_module_handle;
use std::sync::Arc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos, LoadIconW, LoadImageW,
    SetForegroundWindow, TrackPopupMenu, HICON, IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTSIZE,
    MF_SEPARATOR, MF_STRING, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD,
};

pub const WM_APP_TRAY: u32 = 0x8010;
pub const TRAY_ICON_ID: u32 = 1;

pub const CMD_TRAY_SETTINGS: usize = 1001;
pub const CMD_TRAY_CHECK_UPDATE: usize = 1002;
pub const CMD_TRAY_ABOUT: usize = 1003;
pub const CMD_TRAY_EXIT: usize = 1004;

pub struct TrayIcon {
    hwnd: HWND,
    icon: HICON,
    owns_icon: bool,
    loc: Arc<LocalizationService>,
    added: bool,
}

impl TrayIcon {
    pub fn new(hwnd: HWND, loc: Arc<LocalizationService>) -> Self {
        let (icon, owns_icon) = load_embedded_or_default_icon();
        let mut tray = Self {
            hwnd,
            icon,
            owns_icon,
            loc,
            added: false,
        };
        tray.install();
        tray
    }

    fn build_nid(&self) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY,
            hIcon: self.icon,
            ..Default::default()
        };
        let tip = self.loc.get("Tray_Tooltip");
        let utf16: Vec<u16> = tip.encode_utf16().collect();
        let copy_len = utf16.len().min(nid.szTip.len().saturating_sub(1));
        nid.szTip[..copy_len].copy_from_slice(&utf16[..copy_len]);
        nid
    }

    fn install(&mut self) {
        let nid = self.build_nid();
        unsafe {
            self.added = Shell_NotifyIconW(NIM_ADD, &nid).as_bool();
        }
    }

    pub fn refresh_tooltip(&self) {
        if !self.added {
            return;
        }
        let nid = self.build_nid();
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    /// Displays the localized right-click tray menu and returns the selected command ID (if any).
    pub fn show_context_menu(&self) -> Option<usize> {
        unsafe {
            let menu = CreatePopupMenu().ok()?;
            let s_settings = wide_null(self.loc.get("Tray_Settings"));
            let s_update = wide_null(self.loc.get("Tray_CheckUpdate"));
            let s_about = wide_null(self.loc.get("Tray_About"));
            let s_exit = wide_null(self.loc.get("Tray_Exit"));

            let _ = AppendMenuW(
                menu,
                MF_STRING,
                CMD_TRAY_SETTINGS,
                PCWSTR(s_settings.as_ptr()),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                CMD_TRAY_CHECK_UPDATE,
                PCWSTR(s_update.as_ptr()),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, CMD_TRAY_ABOUT, PCWSTR(s_about.as_ptr()));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, CMD_TRAY_EXIT, PCWSTR(s_exit.as_ptr()));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
            if cmd.0 > 0 {
                Some(cmd.0 as usize)
            } else {
                None
            }
        }
    }

    pub fn remove(&mut self) {
        if self.added {
            let nid = self.build_nid();
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            self.added = false;
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.remove();
        if self.owns_icon && !self.icon.0.is_null() {
            unsafe {
                let _ = DestroyIcon(self.icon);
            }
        }
    }
}

const EMBEDDED_ICO: &[u8] = include_bytes!("../../res/icons/verbacore.ico");

pub fn load_embedded_or_default_icon() -> (HICON, bool) {
    unsafe {
        if let Ok(handle) = LoadImageW(
            cached_module_handle(),
            PCWSTR(1usize as *const u16),
            IMAGE_ICON,
            32,
            32,
            LR_DEFAULTSIZE,
        ) {
            if !handle.0.is_null() {
                return (HICON(handle.0), true);
            }
        }
        // Fallback: decode directly from embedded verbacore.ico bytes (works even without windres!)
        let offset = windows::Win32::UI::WindowsAndMessaging::LookupIconIdFromDirectoryEx(
            EMBEDDED_ICO.as_ptr(),
            true,
            32,
            32,
            LR_DEFAULTSIZE,
        );
        if offset > 0 && (offset as usize) < EMBEDDED_ICO.len() {
            let slice = &EMBEDDED_ICO[offset as usize..];
            if let Ok(hicon) = windows::Win32::UI::WindowsAndMessaging::CreateIconFromResourceEx(
                slice,
                true,
                0x0003_0000,
                32,
                32,
                LR_DEFAULTSIZE,
            ) {
                if !hicon.0.is_null() {
                    return (hicon, true);
                }
            }
        }
        let fallback = LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
        (fallback, false)
    }
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
