use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN,
};

pub const GLOBAL_HOTKEY_ID: i32 = 0x5643; // 'VC'

pub struct HotkeyService {
    registered_hwnd: Option<isize>,
}

impl Default for HotkeyService {
    fn default() -> Self {
        Self::new()
    }
}

impl HotkeyService {
    pub const fn new() -> Self {
        Self {
            registered_hwnd: None,
        }
    }

    pub fn register(&mut self, hwnd: HWND, hotkey: &str) -> bool {
        self.unregister();
        if hotkey.trim().is_empty() || hwnd.0.is_null() {
            return false;
        }
        let (mods, vk) = parse_hotkey(hotkey);
        unsafe {
            if RegisterHotKey(hwnd, GLOBAL_HOTKEY_ID, mods | MOD_NOREPEAT, vk).is_ok() {
                self.registered_hwnd = Some(hwnd.0 as isize);
                true
            } else {
                false
            }
        }
    }

    pub fn unregister(&mut self) {
        if let Some(raw) = self.registered_hwnd.take() {
            unsafe {
                let _ = UnregisterHotKey(HWND(raw as *mut _), GLOBAL_HOTKEY_ID);
            }
        }
    }
}

impl Drop for HotkeyService {
    fn drop(&mut self) {
        self.unregister();
    }
}

pub fn parse_hotkey(hotkey: &str) -> (HOT_KEY_MODIFIERS, u32) {
    let mut mods = HOT_KEY_MODIFIERS(0);
    let mut vk: u32 = b'V' as u32;

    for part in hotkey.split('+') {
        let trimmed = part.trim().to_ascii_uppercase();
        match trimmed.as_str() {
            "CTRL" | "CONTROL" => mods |= MOD_CONTROL,
            "ALT" => mods |= MOD_ALT,
            "SHIFT" => mods |= MOD_SHIFT,
            "WIN" | "WINDOWS" => mods |= MOD_WIN,
            "" => {}
            key => {
                if let Some(parsed) = parse_virtual_key(key) {
                    vk = parsed;
                }
            }
        }
    }

    (mods, vk)
}

fn parse_virtual_key(key: &str) -> Option<u32> {
    if key.len() == 1 {
        let b = key.as_bytes()[0];
        if b.is_ascii_uppercase() || b.is_ascii_digit() {
            return Some(b as u32);
        }
    }
    if let Some(num_str) = key.strip_prefix('F') {
        if let Ok(n) = num_str.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some(0x70 + (n - 1));
            }
        }
    }
    match key {
        "SPACE" => Some(0x20),
        "TAB" => Some(0x09),
        "ENTER" | "RETURN" => Some(0x0D),
        "ESC" | "ESCAPE" => Some(0x1B),
        "BACK" | "BACKSPACE" => Some(0x08),
        "INSERT" | "INS" => Some(0x2D),
        "DELETE" | "DEL" => Some(0x2E),
        "HOME" => Some(0x24),
        "END" => Some(0x23),
        "PGUP" | "PAGEUP" => Some(0x21),
        "PGDN" | "PAGEDOWN" => Some(0x22),
        "OEMTILDE" | "`" | "~" => Some(0xC0),
        _ => None,
    }
}
