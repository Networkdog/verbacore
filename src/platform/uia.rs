use std::ffi::c_void;
use windows::core::{Interface, BSTR, GUID, HRESULT, PCWSTR, VARIANT};
use windows::Win32::Foundation::{SysFreeString, HWND, LPARAM, POINT, RECT};
use windows::Win32::System::Com::{
    CoCreateInstance, IDispatch, IServiceProvider, CLSCTX_INPROC_SERVER, DISPATCH_METHOD,
    DISPATCH_PROPERTYGET, DISPPARAMS,
};
use windows::Win32::UI::Accessibility::{
    AccessibleChildren, AccessibleObjectFromWindow, CUIAutomation, CUIAutomation8, IAccessible,
    IUIAutomation, IUIAutomationElement, IUIAutomationTextPattern, TextPatternRangeEndpoint_End,
    TextPatternRangeEndpoint_Start, UIA_IsPasswordPropertyId, UIA_NamePropertyId,
    UIA_TextPatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, GetAncestor, GetClassNameW, GetGUIThreadInfo, GetWindowThreadProcessId,
    IsChild, GA_ROOT, GUITHREADINFO, OBJID_CLIENT, OBJID_NATIVEOM,
};

pub const MAX_SELECTION_UTF16_UNITS: usize = 2000;

pub const IID_IACCESSIBLE: GUID = GUID::from_u128(0x618736e0_3c3d_11cf_810c_00aa00389b71);
pub const IID_IACCESSIBLE2: GUID = GUID::from_u128(0xe89f726e_c4f4_4c19_bb19_b647d7fa8478);
pub const IID_IACCESSIBLE_TEXT: GUID = GUID::from_u128(0x24fd2ffb_3aad_4a08_8335_a3ad89c0fb4b);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SelectionTarget {
    pub window: isize,
    pub focus_window: isize,
    pub caret_window: isize,
    pub process_id: u32,
}

impl SelectionTarget {
    pub fn capture(raw_hwnd: isize) -> Self {
        unsafe {
            let mut hwnd = if raw_hwnd == 0 {
                windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow()
            } else {
                HWND(raw_hwnd as *mut c_void)
            };
            if hwnd.0.is_null() {
                return Self::default();
            }
            hwnd = GetAncestor(hwnd, GA_ROOT);
            if hwnd.0.is_null() {
                return Self::default();
            }
            let mut pid: u32 = 0;
            let tid = GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if tid == 0 {
                return Self::default();
            }
            let mut info = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            let _ = GetGUIThreadInfo(tid, &mut info);
            let focus = if contains_window(hwnd, info.hwndFocus) {
                info.hwndFocus
            } else {
                hwnd
            };
            let caret = if contains_window(hwnd, info.hwndCaret) {
                info.hwndCaret
            } else {
                HWND::default()
            };
            Self {
                window: hwnd.0 as isize,
                focus_window: focus.0 as isize,
                caret_window: caret.0 as isize,
                process_id: pid,
            }
        }
    }

    pub fn is_valid(&self) -> bool {
        if self.window == 0 {
            return false;
        }
        unsafe {
            let mut pid: u32 = 0;
            let tid = GetWindowThreadProcessId(HWND(self.window as *mut c_void), Some(&mut pid));
            tid != 0 && pid == self.process_id
        }
    }
}

pub fn contains_window(root: HWND, candidate: HWND) -> bool {
    !root.0.is_null()
        && !candidate.0.is_null()
        && (root == candidate || unsafe { IsChild(root, candidate).as_bool() })
}

pub fn window_class_name(hwnd: isize) -> String {
    if hwnd == 0 {
        return String::new();
    }
    let mut buf = [0u16; 256];
    let len = unsafe { GetClassNameW(HWND(hwnd as *mut c_void), &mut buf) };
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

pub fn candidate_windows(target: SelectionTarget) -> Vec<isize> {
    let mut list = Vec::with_capacity(32);
    if target.focus_window != 0 {
        list.push(target.focus_window);
    }
    if target.window != 0 && target.window != target.focus_window {
        list.push(target.window);
    }
    if target.window != 0 {
        unsafe extern "system" fn enum_cb(
            hwnd: HWND,
            lparam: LPARAM,
        ) -> windows::Win32::Foundation::BOOL {
            let vec = unsafe { &mut *(lparam.0 as *mut Vec<isize>) };
            let raw = hwnd.0 as isize;
            if !vec.contains(&raw) {
                vec.push(raw);
            }
            windows::Win32::Foundation::BOOL::from(vec.len() < 128)
        }
        unsafe {
            let _ = EnumChildWindows(
                HWND(target.window as *mut c_void),
                Some(enum_cb),
                LPARAM(&mut list as *mut Vec<isize> as isize),
            );
        }
    }
    // Prioritize Chromium render widgets just like C# SelectionInterop
    list.sort_by_key(|&h| {
        if window_class_name(h).starts_with("Chrome_RenderWidgetHostHWND") {
            0usize
        } else {
            1usize
        }
    });
    list
}

/// Normalizes CRLF/CR/bell, trims whitespace, and caps at 2,000 UTF-16 code units without splitting surrogate pairs.
pub fn normalize_selected_text(raw: Option<&str>) -> Option<String> {
    let text = raw?;
    if text.trim().is_empty() {
        return None;
    }
    let cleaned = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\x07', "\t");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut out = String::with_capacity(trimmed.len().min(MAX_SELECTION_UTF16_UNITS * 3));
    let mut used_utf16 = 0usize;
    for ch in trimmed.chars() {
        let len16 = ch.len_utf16();
        if used_utf16 + len16 > MAX_SELECTION_UTF16_UNITS {
            break;
        }
        used_utf16 += len16;
        out.push(ch);
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

pub fn create_uia_instance() -> Option<IUIAutomation> {
    unsafe {
        CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
            .or_else(|_| CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER))
            .ok()
    }
}

pub fn uia_try_get_selection_text(element: &IUIAutomationElement) -> Option<String> {
    unsafe {
        if let Ok(is_pwd) = element.GetCurrentPropertyValue(UIA_IsPasswordPropertyId) {
            let raw = is_pwd.as_raw();
            if raw.Anonymous.Anonymous.vt == 11 && raw.Anonymous.Anonymous.Anonymous.boolVal != 0 {
                return None;
            }
        }
        let Ok(unk) = element.GetCurrentPattern(UIA_TextPatternId) else {
            return None;
        };
        let Ok(tp) = unk.cast::<IUIAutomationTextPattern>() else {
            return None;
        };
        let Ok(ranges) = tp.GetSelection() else {
            return None;
        };
        let Ok(len) = ranges.Length() else {
            return None;
        };
        if len <= 0 {
            return None;
        }

        let mut acc = String::new();
        let mut used_utf16 = 0usize;
        for idx in 0..len.min(32) {
            if used_utf16 >= MAX_SELECTION_UTF16_UNITS {
                break;
            }
            let Ok(range) = ranges.GetElement(idx) else {
                continue;
            };
            let Ok(cmp) = range.CompareEndpoints(
                TextPatternRangeEndpoint_Start,
                &range,
                TextPatternRangeEndpoint_End,
            ) else {
                continue;
            };
            if cmp == 0 {
                continue;
            }
            if !acc.is_empty() {
                acc.push('\n');
                used_utf16 += 1;
            }
            let remaining = (MAX_SELECTION_UTF16_UNITS.saturating_sub(used_utf16)) as i32;
            if remaining > 0 {
                if let Ok(bstr) = range.GetText(remaining) {
                    let s = bstr.to_string();
                    used_utf16 += s.encode_utf16().count();
                    acc.push_str(&s);
                }
            }
        }

        normalize_selected_text(Some(&acc))
    }
}

pub fn uia_element_name(element: &IUIAutomationElement) -> Option<String> {
    unsafe {
        let var = element.GetCurrentPropertyValue(UIA_NamePropertyId).ok()?;
        let bstr = BSTR::try_from(&var).ok()?;
        let s = bstr.to_string();
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }
}

pub fn uia_element_from_point(uia: &IUIAutomation, pt: POINT) -> Option<IUIAutomationElement> {
    unsafe { uia.ElementFromPoint(pt).ok() }
}

// ─── Office Native Object Model (OBJID_NATIVEOM -> IDispatch) ────────────────

pub trait OfficeObjectModel {
    fn get_obj(&mut self, obj: usize, prop: &str, args: &[i32]) -> Option<usize>;
    fn get_int(&mut self, obj: usize, prop: &str) -> Option<i32>;
    fn get_str(&mut self, obj: usize, prop: &str) -> Option<String>;
}

pub fn read_word_from_model<M: OfficeObjectModel>(model: &mut M, root: usize) -> Option<String> {
    let sel = model.get_obj(root, "Selection", &[])?;
    let start = model.get_int(sel, "Start")?;
    let end = model.get_int(sel, "End")?;
    if start >= end {
        return None;
    }
    let text = model.get_str(sel, "Text")?;
    normalize_selected_text(Some(&text))
}

pub fn read_powerpoint_from_model<M: OfficeObjectModel>(
    model: &mut M,
    root: usize,
) -> Option<String> {
    let sel = model.get_obj(root, "Selection", &[])?;
    if model.get_int(sel, "Type")? != 3 {
        return None;
    }
    let range = model.get_obj(sel, "TextRange", &[])?;
    let text = model.get_str(range, "Text")?;
    normalize_selected_text(Some(&text))
}

pub fn read_excel_from_model<M: OfficeObjectModel>(
    model: &mut M,
    root: usize,
    expected_window: isize,
    is_cancelled: &dyn Fn() -> bool,
) -> Option<String> {
    let app = model.get_obj(root, "Application", &[])?;
    let active = model.get_obj(app, "ActiveWindow", &[])?;
    let hwnd_i32 = model.get_int(active, "Hwnd")?;
    let active_hwnd = (hwnd_i32 as u32 as usize) as isize;
    if active_hwnd != expected_window {
        return None;
    }

    let sel = model.get_obj(app, "Selection", &[])?;
    let areas = model.get_obj(sel, "Areas", &[])?;
    let area_count = model.get_int(areas, "Count")?.clamp(0, 16);

    let mut out = String::new();
    let mut used_utf16 = 0usize;
    let mut remaining_cells = 256i32;

    for area_idx in 1..=area_count {
        if is_cancelled() || used_utf16 >= MAX_SELECTION_UTF16_UNITS || remaining_cells <= 0 {
            break;
        }
        let Some(area) = model.get_obj(areas, "Item", &[area_idx]) else {
            continue;
        };
        let rows_obj = model.get_obj(area, "Rows", &[])?;
        let cols_obj = model.get_obj(area, "Columns", &[])?;
        let rows = model.get_int(rows_obj, "Count")?.max(0);
        let cols = model.get_int(cols_obj, "Count")?.max(0);
        let cells = model.get_obj(area, "Cells", &[])?;

        if !out.is_empty() {
            out.push('\n');
            used_utf16 += 1;
        }
        for r in 1..=rows {
            if remaining_cells <= 0 || used_utf16 >= MAX_SELECTION_UTF16_UNITS {
                break;
            }
            if r > 1 {
                out.push('\n');
                used_utf16 += 1;
            }
            for c in 1..=cols {
                if remaining_cells <= 0 || used_utf16 >= MAX_SELECTION_UTF16_UNITS {
                    break;
                }
                remaining_cells -= 1;
                if is_cancelled() {
                    return None;
                }
                if c > 1 {
                    out.push('\t');
                    used_utf16 += 1;
                }
                if let Some(cell) = model.get_obj(cells, "Item", &[r, c]) {
                    if let Some(val) = model.get_str(cell, "Text") {
                        for ch in val.chars() {
                            let l = ch.len_utf16();
                            if used_utf16 + l > MAX_SELECTION_UTF16_UNITS {
                                break;
                            }
                            used_utf16 += l;
                            out.push(ch);
                        }
                    }
                }
            }
        }
    }

    normalize_selected_text(Some(&out))
}

struct DispatchArena {
    objects: Vec<IDispatch>,
}

impl DispatchArena {
    fn new(root: IDispatch) -> Self {
        Self {
            objects: vec![root],
        }
    }

    fn invoke_prop(&self, idx: usize, name: &str, args_in_order: &[i32]) -> Option<VARIANT> {
        let disp = self.objects.get(idx)?;
        let wide_name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let name_ptrs = [PCWSTR(wide_name.as_ptr())];
        let mut dispid: i32 = 0;
        unsafe {
            disp.GetIDsOfNames(&GUID::zeroed(), name_ptrs.as_ptr(), 1, 0x0409, &mut dispid)
                .ok()?;

            // IDispatch::Invoke passes arguments in reverse order inside rgvarg!
            let mut rev_args: Vec<VARIANT> = args_in_order
                .iter()
                .rev()
                .map(|&v| VARIANT::from(v))
                .collect();

            let params = DISPPARAMS {
                rgvarg: if rev_args.is_empty() {
                    std::ptr::null_mut()
                } else {
                    rev_args.as_mut_ptr()
                },
                rgdispidNamedArgs: std::ptr::null_mut(),
                cArgs: rev_args.len() as u32,
                cNamedArgs: 0,
            };

            let mut result = VARIANT::default();
            let hr = disp.Invoke(
                dispid,
                &GUID::zeroed(),
                0x0409,
                DISPATCH_PROPERTYGET | DISPATCH_METHOD,
                &params,
                Some(&mut result),
                None,
                None,
            );
            hr.ok()?;
            Some(result)
        }
    }
}

impl OfficeObjectModel for DispatchArena {
    fn get_obj(&mut self, obj: usize, prop: &str, args: &[i32]) -> Option<usize> {
        let var = self.invoke_prop(obj, prop, args)?;
        unsafe {
            let raw = var.as_raw();
            if raw.Anonymous.Anonymous.vt == 9 {
                // VT_DISPATCH = 9
                let pdisp = raw.Anonymous.Anonymous.Anonymous.pdispVal;
                if !pdisp.is_null() {
                    let borrowed: &IDispatch = std::mem::transmute(&pdisp);
                    self.objects.push(borrowed.clone());
                    return Some(self.objects.len() - 1);
                }
            }
        }
        None
    }

    fn get_int(&mut self, obj: usize, prop: &str) -> Option<i32> {
        let var = self.invoke_prop(obj, prop, &[])?;
        i32::try_from(&var)
            .or_else(|_| i16::try_from(&var).map(i32::from))
            .or_else(|_| u32::try_from(&var).map(|v| v as i32))
            .ok()
    }

    fn get_str(&mut self, obj: usize, prop: &str) -> Option<String> {
        let var = self.invoke_prop(obj, prop, &[])?;
        BSTR::try_from(&var).ok().map(|b| b.to_string())
    }
}

pub fn try_read_office_selection(
    target: SelectionTarget,
    is_cancelled: &dyn Fn() -> bool,
) -> Option<String> {
    for hwnd_raw in candidate_windows(target) {
        if is_cancelled() || !target.is_valid() {
            return None;
        }
        let class = window_class_name(hwnd_raw);
        if !matches!(class.as_str(), "_WwG" | "EXCEL7" | "paneClassDC") {
            continue;
        }
        let win_hwnd = HWND(hwnd_raw as *mut c_void);
        if target.focus_window != target.window
            && !contains_window(win_hwnd, HWND(target.focus_window as *mut c_void))
        {
            continue;
        }
        if class == "EXCEL7"
            && target.caret_window != 0
            && window_class_name(target.caret_window) != "EXCEL7"
        {
            continue;
        }

        unsafe {
            let mut ptr: *mut c_void = std::ptr::null_mut();
            if AccessibleObjectFromWindow(
                win_hwnd,
                OBJID_NATIVEOM.0 as u32,
                &IDispatch::IID,
                &mut ptr,
            )
            .is_err()
                || ptr.is_null()
            {
                continue;
            }
            let disp: IDispatch = IDispatch::from_raw(ptr);
            let mut arena = DispatchArena::new(disp);
            let text = match class.as_str() {
                "_WwG" => read_word_from_model(&mut arena, 0),
                "paneClassDC" => read_powerpoint_from_model(&mut arena, 0),
                "EXCEL7" => read_excel_from_model(&mut arena, 0, target.window, is_cancelled),
                _ => None,
            };
            if text.is_some() {
                return text;
            }
        }
    }
    None
}

// ─── MSAA + IAccessible2 (IAccessibleText) for Chromium / Electron / VS Code ──

#[repr(C)]
struct IAccessibleTextVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    add_selection: unsafe extern "system" fn(*mut c_void, i32, i32) -> HRESULT,
    get_attributes:
        unsafe extern "system" fn(*mut c_void, i32, *mut i32, *mut i32, *mut *mut u16) -> HRESULT,
    get_caret_offset: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT,
    get_character_extents: unsafe extern "system" fn(
        *mut c_void,
        i32,
        i32,
        *mut i32,
        *mut i32,
        *mut i32,
        *mut i32,
    ) -> HRESULT,
    get_n_selections: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT,
    get_offset_at_point: unsafe extern "system" fn(*mut c_void, i32, i32, i32, *mut i32) -> HRESULT,
    get_selection: unsafe extern "system" fn(*mut c_void, i32, *mut i32, *mut i32) -> HRESULT,
    get_text: unsafe extern "system" fn(*mut c_void, i32, i32, *mut *mut u16) -> HRESULT,
}

#[repr(C)]
struct RawIAccessibleText {
    vtbl: *const IAccessibleTextVtbl,
}

pub fn try_read_accessible_selection(
    target: SelectionTarget,
    is_cancelled: &dyn Fn() -> bool,
) -> Option<String> {
    let mut remaining = 128i32;
    for hwnd_raw in candidate_windows(target) {
        if is_cancelled() || remaining <= 0 || !target.is_valid() {
            return None;
        }
        let class = window_class_name(hwnd_raw);
        if hwnd_raw != target.focus_window
            && hwnd_raw != target.window
            && !class.starts_with("Chrome_RenderWidgetHostHWND")
        {
            continue;
        }
        let hwnd = HWND(hwnd_raw as *mut c_void);
        unsafe {
            if class.starts_with("Chrome") {
                let mut probe: *mut c_void = std::ptr::null_mut();
                if AccessibleObjectFromWindow(hwnd, 1, &IID_IACCESSIBLE, &mut probe).is_ok()
                    && !probe.is_null()
                {
                    let _drop_probe = IAccessible::from_raw(probe);
                }
            }
            let mut root_ptr: *mut c_void = std::ptr::null_mut();
            if AccessibleObjectFromWindow(
                hwnd,
                OBJID_CLIENT.0 as u32,
                &IID_IACCESSIBLE,
                &mut root_ptr,
            )
            .is_err()
                || root_ptr.is_null()
            {
                continue;
            }
            let root = IAccessible::from_raw(root_ptr);
            let mut stack: Vec<IAccessible> = vec![root];
            let mut visited_ptrs: Vec<usize> = Vec::new();

            while let Some(curr) = stack.pop() {
                if remaining <= 0 || is_cancelled() {
                    break;
                }
                remaining -= 1;
                let raw_id = curr.as_raw() as usize;
                if visited_ptrs.contains(&raw_id) {
                    continue;
                }
                visited_ptrs.push(raw_id);

                // Check STATE_SYSTEM_PROTECTED (0x20000000) on CHILDID_SELF (0)
                let child_self = VARIANT::from(0i32);
                if let Ok(state_var) = curr.get_accState(&child_self) {
                    let is_protected = i32::try_from(&state_var)
                        .map(|s| (s & 0x2000_0000) != 0)
                        .unwrap_or(false);
                    if is_protected {
                        continue;
                    }
                }

                if let Some(txt) = read_ia2_text(&curr, is_cancelled) {
                    return Some(txt);
                }

                if let Ok(child_count) = curr.accChildCount() {
                    let max_fetch =
                        child_count.clamp(0, 64.min((remaining - stack.len() as i32).max(0)));
                    if max_fetch > 0 {
                        let mut children: Vec<VARIANT> =
                            (0..max_fetch).map(|_| VARIANT::default()).collect();
                        let mut obtained = 0i32;
                        if AccessibleChildren(&curr, 0, &mut children, &mut obtained).is_ok() {
                            for idx in (0..obtained.min(max_fetch) as usize).rev() {
                                push_variant_accessible(&children[idx], &curr, &mut stack);
                            }
                        }
                    }
                }

                if let Ok(focus_var) = curr.accFocus() {
                    push_variant_accessible(&focus_var, &curr, &mut stack);
                }
            }
        }
    }
    None
}

unsafe fn push_variant_accessible(
    var: &VARIANT,
    parent: &IAccessible,
    stack: &mut Vec<IAccessible>,
) {
    let raw = var.as_raw();
    let vt = unsafe { raw.Anonymous.Anonymous.vt };
    if vt == 9 {
        // VT_DISPATCH = 9
        let pdisp = unsafe { raw.Anonymous.Anonymous.Anonymous.pdispVal };
        if !pdisp.is_null() {
            let disp: &IDispatch = unsafe { std::mem::transmute(&pdisp) };
            if let Ok(acc) = disp.cast::<IAccessible>() {
                stack.push(acc);
            }
        }
    } else if let Ok(child_id) = i32::try_from(var) {
        if child_id != 0 {
            let id_var = VARIANT::from(child_id);
            if let Ok(disp) = unsafe { parent.get_accChild(&id_var) } {
                if let Ok(acc) = disp.cast::<IAccessible>() {
                    stack.push(acc);
                }
            }
        }
    }
}

#[repr(C)]
struct RawServiceProviderVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    query_service: unsafe extern "system" fn(
        *mut c_void,
        *const GUID,
        *const GUID,
        *mut *mut c_void,
    ) -> HRESULT,
}

#[repr(C)]
struct RawServiceProvider {
    vtbl: *const RawServiceProviderVtbl,
}

unsafe fn read_ia2_text(
    accessible: &IAccessible,
    is_cancelled: &dyn Fn() -> bool,
) -> Option<String> {
    let provider: IServiceProvider = accessible.cast().ok()?;
    let sp_raw = provider.as_raw();
    let sp_vtbl = unsafe { &*(*(sp_raw as *const RawServiceProvider)).vtbl };

    let mut ia2_ident: *mut c_void = std::ptr::null_mut();
    if unsafe {
        (sp_vtbl.query_service)(sp_raw, &IID_IACCESSIBLE, &IID_IACCESSIBLE2, &mut ia2_ident)
    }
    .is_ok()
        && !ia2_ident.is_null()
    {
        let unk_vtbl = unsafe { &*(*(ia2_ident as *const RawServiceProvider)).vtbl };
        unsafe { (unk_vtbl.release)(ia2_ident) };
    }

    let mut raw_ptr: *mut c_void = std::ptr::null_mut();
    if unsafe {
        (sp_vtbl.query_service)(
            sp_raw,
            &IID_IACCESSIBLE,
            &IID_IACCESSIBLE_TEXT,
            &mut raw_ptr,
        )
    }
    .is_err()
        || raw_ptr.is_null()
    {
        return None;
    }

    let obj = raw_ptr as *mut RawIAccessibleText;
    let vtbl = unsafe { &*(*obj).vtbl };

    let result = (|| {
        let mut n_sel: i32 = 0;
        if unsafe { (vtbl.get_n_selections)(raw_ptr, &mut n_sel) }.is_err() || n_sel <= 0 {
            return None;
        }
        let count = n_sel.clamp(0, 32);
        let mut acc = String::new();
        let mut used_utf16 = 0usize;

        for idx in 0..count {
            if is_cancelled() || used_utf16 >= MAX_SELECTION_UTF16_UNITS {
                break;
            }
            let mut start = 0i32;
            let mut end = 0i32;
            if unsafe { (vtbl.get_selection)(raw_ptr, idx, &mut start, &mut end) }.is_err() {
                continue;
            }
            if start < 0 || end <= start {
                continue;
            }
            if !acc.is_empty() {
                acc.push('\n');
                used_utf16 += 1;
            }
            let len = (end - start).min((MAX_SELECTION_UTF16_UNITS - used_utf16) as i32);
            if len > 0 {
                let mut bstr_raw: *mut u16 = std::ptr::null_mut();
                if unsafe { (vtbl.get_text)(raw_ptr, start, start + len, &mut bstr_raw) }.is_ok()
                    && !bstr_raw.is_null()
                {
                    let bstr = unsafe { BSTR::from_raw(bstr_raw) };
                    let s = bstr.to_string();
                    drop(bstr);
                    if s.contains('\u{FFFC}') {
                        return None;
                    }
                    used_utf16 += s.encode_utf16().count();
                    acc.push_str(&s);
                } else if !bstr_raw.is_null() {
                    unsafe { SysFreeString(&BSTR::from_raw(bstr_raw)) };
                }
            }
        }
        normalize_selected_text(Some(&acc))
    })();

    unsafe {
        (vtbl.release)(raw_ptr);
    }
    let _ = RECT::default();
    result
}
