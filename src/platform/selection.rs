use crate::platform::uia::{
    candidate_windows, create_uia_instance, try_read_accessible_selection,
    try_read_office_selection, uia_element_from_point, uia_element_name,
    uia_try_get_selection_text, window_class_name, SelectionTarget,
};
use crate::services::winhttp::CancelToken;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::UI::Accessibility::{IUIAutomation, IUIAutomationElement};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

pub const SELECTION_TIMEOUT_MS: u64 = 2000;

type WorkItem = Box<dyn FnOnce(Option<&IUIAutomation>) + Send + 'static>;

pub struct CursorTextService {
    state: Arc<WorkerQueue>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

struct WorkerQueue {
    disposed: AtomicBool,
    active_request: Mutex<Option<CancelToken>>,
    queue: Mutex<Vec<WorkItem>>,
    cv: Condvar,
}

pub struct SelectionHandle {
    rx: mpsc::Receiver<Option<String>>,
    token: CancelToken,
    deadline: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaitTimeoutError;

impl SelectionHandle {
    pub fn cancel(&self) {
        self.token.cancel();
    }

    /// Waits up to the remaining 2s deadline (or immediate return if cancelled).
    pub fn wait(&self) -> Option<String> {
        if self.token.is_cancelled() {
            return None;
        }
        let now = Instant::now();
        if now >= self.deadline {
            self.token.cancel();
            return None;
        }
        match self.rx.recv_timeout(self.deadline - now) {
            Ok(res) => {
                if self.token.is_cancelled() {
                    None
                } else {
                    res
                }
            }
            Err(_) => {
                self.token.cancel();
                None
            }
        }
    }

    pub fn wait_with_timeout(
        &self,
        max_wait: Duration,
    ) -> Result<Option<String>, WaitTimeoutError> {
        if self.token.is_cancelled() {
            return Ok(None);
        }
        let rem = self.deadline.saturating_duration_since(Instant::now());
        let wait_dur = rem.min(max_wait);
        match self.rx.recv_timeout(wait_dur) {
            Ok(res) => Ok(if self.token.is_cancelled() { None } else { res }),
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(None),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if Instant::now() >= self.deadline || self.token.is_cancelled() {
                    self.token.cancel();
                    Ok(None)
                } else {
                    Err(WaitTimeoutError)
                }
            }
        }
    }
}

impl Default for CursorTextService {
    fn default() -> Self {
        Self::new()
    }
}

impl CursorTextService {
    pub fn new() -> Self {
        let state = Arc::new(WorkerQueue {
            disposed: AtomicBool::new(false),
            active_request: Mutex::new(None),
            queue: Mutex::new(Vec::new()),
            cv: Condvar::new(),
        });

        let worker_state = Arc::clone(&state);
        let handle = thread::Builder::new()
            .name("VerbaCore.Uia".to_string())
            .spawn(move || worker_main(worker_state))
            .expect("Failed to spawn VerbaCore.Uia MTA thread");

        Self {
            state,
            worker: Mutex::new(Some(handle)),
        }
    }

    pub fn pre_warm(&self) {
        let _ = self.enqueue(|uia| {
            if let Some(u) = uia {
                unsafe {
                    let _ = u.GetFocusedElement();
                }
            }
        });
    }

    /// Starts an asynchronous selection read on the dedicated MTA worker.
    /// Newer requests supersede older in-flight requests; caller cancellation unblocks immediately.
    pub fn request_selected_text(
        &self,
        foreground_window: isize,
        caller_cancel: &CancelToken,
    ) -> SelectionHandle {
        let target = SelectionTarget::capture(foreground_window);
        let req_cancel = CancelToken::new();
        let deadline = Instant::now() + Duration::from_millis(SELECTION_TIMEOUT_MS);
        let (tx, rx) = mpsc::channel::<Option<String>>();

        let tx_on_cancel = tx.clone();
        req_cancel.on_cancel(move || {
            let _ = tx_on_cancel.send(None);
        });

        let req_for_caller = req_cancel.clone();
        caller_cancel.on_cancel(move || {
            req_for_caller.cancel();
        });

        if self.state.disposed.load(Ordering::Acquire)
            || caller_cancel.is_cancelled()
            || !target.is_valid()
        {
            req_cancel.cancel();
            return SelectionHandle {
                rx,
                token: req_cancel,
                deadline,
            };
        }

        {
            let mut active = self.state.active_request.lock().unwrap();
            if let Some(prev) = active.replace(req_cancel.clone()) {
                prev.cancel();
            }
        }

        let worker_token = req_cancel.clone();
        let state_ref = Arc::clone(&self.state);
        let enqueued = self.enqueue(move |uia| {
            let res = if worker_token.is_cancelled() {
                None
            } else {
                read_selected_text_sync(uia, target, &worker_token)
            };
            if !worker_token.is_cancelled() {
                let _ = tx.send(res);
            }
            let mut active = state_ref.active_request.lock().unwrap();
            if active
                .as_ref()
                .is_some_and(|cur| std::ptr::eq(cur as *const _, &worker_token as *const _))
            {
                *active = None;
            }
        });

        if !enqueued {
            req_cancel.cancel();
        }

        SelectionHandle {
            rx,
            token: req_cancel,
            deadline,
        }
    }

    pub fn get_selected_text_sync(
        &self,
        foreground_window: isize,
        caller_cancel: &CancelToken,
    ) -> Option<String> {
        self.request_selected_text(foreground_window, caller_cancel)
            .wait()
    }

    pub fn get_text_under_cursor(&self) -> Option<String> {
        let (tx, rx) = mpsc::channel();
        if !self.enqueue(move |uia| {
            let res = read_text_under_cursor_core(uia);
            let _ = tx.send(res);
        }) {
            return None;
        }
        rx.recv_timeout(Duration::from_millis(SELECTION_TIMEOUT_MS))
            .ok()
            .flatten()
    }

    /// Enqueues an arbitrary task onto the MTA worker (used by tests to simulate blocked providers).
    pub fn enqueue_for_test<F>(&self, f: F) -> bool
    where
        F: FnOnce() + Send + 'static,
    {
        self.enqueue(move |_| f())
    }

    fn enqueue<F>(&self, work: F) -> bool
    where
        F: FnOnce(Option<&IUIAutomation>) + Send + 'static,
    {
        let mut q = self.state.queue.lock().unwrap();
        if self.state.disposed.load(Ordering::Acquire) {
            return false;
        }
        q.push(Box::new(work));
        self.state.cv.notify_one();
        true
    }

    /// Non-blocking disposal: cancels active requests and signals worker exit without blocking UI.
    pub fn dispose_nonblocking(&self) {
        if self.state.disposed.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(active) = self.state.active_request.lock().unwrap().take() {
            active.cancel();
        }
        self.state.cv.notify_all();
    }

    pub fn join_worker_for_test(&self, timeout: Duration) -> bool {
        self.dispose_nonblocking();
        let Some(handle) = self.worker.lock().unwrap().take() else {
            return true;
        };
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = handle.join();
            let _ = tx.send(());
        });
        rx.recv_timeout(timeout).is_ok()
    }
}

impl Drop for CursorTextService {
    fn drop(&mut self) {
        self.dispose_nonblocking();
    }
}

fn worker_main(state: Arc<WorkerQueue>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let uia = create_uia_instance();

    loop {
        let next_item = {
            let mut q = state.queue.lock().unwrap();
            while q.is_empty() && !state.disposed.load(Ordering::Acquire) {
                q = state.cv.wait(q).unwrap();
            }
            if state.disposed.load(Ordering::Acquire) && q.is_empty() {
                break;
            }
            q.remove(0)
        };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            next_item(uia.as_ref());
        }));
    }

    drop(uia);
    unsafe {
        CoUninitialize();
    }
}

fn read_selected_text_sync(
    uia: Option<&IUIAutomation>,
    target: SelectionTarget,
    cancel: &CancelToken,
) -> Option<String> {
    let is_cancelled = || cancel.is_cancelled();

    for attempt in 0..4 {
        if is_cancelled() || !target.is_valid() {
            return None;
        }

        if let Some(office) = try_read_office_selection(target, &is_cancelled) {
            return Some(office);
        }

        if let Some(u) = uia {
            if let Some(focused_txt) = try_read_focused_uia(u, target, &is_cancelled) {
                return Some(focused_txt);
            }

            let mut remaining = 384i32;
            for win_raw in candidate_windows(target) {
                if is_cancelled() || remaining <= 0 {
                    break;
                }
                let class = window_class_name(win_raw);
                if win_raw != target.window
                    && win_raw != target.focus_window
                    && !class.starts_with("Chrome_RenderWidgetHostHWND")
                {
                    continue;
                }
                if let Ok(root) = unsafe { u.ElementFromHandle(HWND(win_raw as *mut c_void)) } {
                    if let Some(txt) =
                        search_descendants(u, &root, 0, &mut remaining, &is_cancelled)
                    {
                        return Some(txt);
                    }
                }
            }
        }

        if let Some(acc_txt) = try_read_accessible_selection(target, &is_cancelled) {
            return Some(acc_txt);
        }

        if attempt < 3 && !is_cancelled() {
            thread::sleep(Duration::from_millis(60));
        }
    }

    None
}

fn try_read_focused_uia(
    uia: &IUIAutomation,
    target: SelectionTarget,
    is_cancelled: &dyn Fn() -> bool,
) -> Option<String> {
    if is_cancelled() {
        return None;
    }
    unsafe {
        let root = uia
            .ElementFromHandle(HWND(target.window as *mut c_void))
            .ok()?;
        let focused = uia.GetFocusedElement().ok()?;
        let walker = uia.RawViewWalker().ok()?;

        let mut ancestors: Vec<IUIAutomationElement> = Vec::with_capacity(16);
        let mut cur: Option<IUIAutomationElement> = Some(focused);
        while let Some(elem) = cur {
            if ancestors.len() >= 48 || is_cancelled() {
                break;
            }
            let matches_root = uia
                .CompareElements(&elem, &root)
                .ok()
                .unwrap_or_default()
                .as_bool();
            ancestors.push(elem.clone());
            if matches_root {
                for anc in ancestors.iter().rev() {
                    if let Some(txt) = uia_try_get_selection_text(anc) {
                        return Some(txt);
                    }
                }
                return None;
            }
            cur = walker.GetParentElement(&elem).ok();
        }
        None
    }
}

fn search_descendants(
    uia: &IUIAutomation,
    element: &IUIAutomationElement,
    depth: usize,
    remaining: &mut i32,
    is_cancelled: &dyn Fn() -> bool,
) -> Option<String> {
    if is_cancelled() || *remaining <= 0 {
        return None;
    }
    *remaining -= 1;

    if let Some(txt) = uia_try_get_selection_text(element) {
        return Some(txt);
    }
    if depth >= 32 {
        return None;
    }

    unsafe {
        let walker = uia.RawViewWalker().ok()?;
        let mut child = walker.GetFirstChildElement(element).ok();
        while let Some(c) = child {
            if *remaining <= 0 || is_cancelled() {
                break;
            }
            if let Some(txt) = search_descendants(uia, &c, depth + 1, remaining, is_cancelled) {
                return Some(txt);
            }
            child = walker.GetNextSiblingElement(&c).ok();
        }
    }
    None
}

fn read_text_under_cursor_core(uia: Option<&IUIAutomation>) -> Option<String> {
    let u = uia?;
    let mut pt = POINT::default();
    unsafe {
        GetCursorPos(&mut pt).ok()?;
    }
    let elem = uia_element_from_point(u, pt)?;
    if let Some(sel) = uia_try_get_selection_text(&elem) {
        return Some(sel);
    }
    uia_element_name(&elem)
}
