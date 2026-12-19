use std::ffi::c_void;
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use url::Url;
use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::{
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_DECOMPRESSION_FLAG_DEFLATE,
    WINHTTP_DECOMPRESSION_FLAG_GZIP, WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS,
    WINHTTP_OPTION_DECOMPRESSION, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE,
};

/// Lightweight thread-safe cancellation token that can also immediately close an in-flight WinHTTP request handle.
#[derive(Clone, Default)]
pub struct CancelToken {
    inner: Arc<CancelTokenInner>,
}

#[derive(Default)]
struct CancelTokenInner {
    cancelled: AtomicBool,
    on_cancel: Mutex<Vec<Box<dyn FnOnce() + Send + 'static>>>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        if !self.inner.cancelled.swap(true, Ordering::SeqCst) {
            let callbacks = std::mem::take(&mut *self.inner.on_cancel.lock().unwrap());
            for cb in callbacks {
                cb();
            }
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    pub fn on_cancel<F: FnOnce() + Send + 'static>(&self, f: F) {
        let mut guard = self.inner.on_cancel.lock().unwrap();
        if self.is_cancelled() {
            drop(guard);
            f();
        } else {
            guard.push(Box::new(f));
        }
    }
}

#[derive(Debug, Clone)]
pub enum HttpError {
    Cancelled,
    Timeout,
    Status { status: u16, body: String },
    Transport(String),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Operation cancelled."),
            Self::Timeout => f.write_str("Request timed out."),
            Self::Status { status, body } => write!(f, "HTTP {status}: {body}"),
            Self::Transport(msg) => f.write_str(msg),
        }
    }
}

struct SharedHandle(AtomicUsize);

impl SharedHandle {
    fn new(ptr: *mut c_void) -> Self {
        Self(AtomicUsize::new(ptr as usize))
    }

    fn raw(&self) -> *mut c_void {
        self.0.load(Ordering::SeqCst) as *mut c_void
    }

    fn close_now(&self) {
        let old = self.0.swap(0, Ordering::SeqCst);
        if old != 0 {
            unsafe {
                let _ = WinHttpCloseHandle(old as *mut c_void);
            }
        }
    }
}

impl Drop for SharedHandle {
    fn drop(&mut self) {
        self.close_now();
    }
}

pub struct WinHttpResponse {
    req: Arc<SharedHandle>,
    conn: SharedHandle,
    session: SharedHandle,
    cancel: CancelToken,
    pub status: u16,
    pub content_length: Option<u64>,
}

impl Read for WinHttpResponse {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        if buf.is_empty() {
            return Ok(0);
        }
        let h = self.req.raw();
        if h.is_null() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let mut bytes_read = 0u32;
        let res = unsafe {
            WinHttpReadData(
                h,
                buf.as_mut_ptr() as *mut c_void,
                buf.len().min(u32::MAX as usize) as u32,
                &mut bytes_read,
            )
        };
        if self.cancel.is_cancelled() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        if let Err(err) = res {
            let code = (err.code().0 as u32) & 0xFFFF;
            if code == 12002 {
                return Err(io::Error::new(io::ErrorKind::TimedOut, err.to_string()));
            }
            return Err(io::Error::other(err.to_string()));
        }
        Ok(bytes_read as usize)
    }
}

impl Drop for WinHttpResponse {
    fn drop(&mut self) {
        self.req.close_now();
        self.conn.close_now();
        self.session.close_now();
    }
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn send_winhttp(
    method: &str,
    url_str: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout_ms: i32,
    cancel: &CancelToken,
) -> Result<WinHttpResponse, HttpError> {
    if cancel.is_cancelled() {
        return Err(HttpError::Cancelled);
    }

    let parsed =
        Url::parse(url_str).map_err(|e| HttpError::Transport(format!("Invalid URL: {e}")))?;
    let is_https = parsed.scheme().eq_ignore_ascii_case("https");
    let host = parsed
        .host_str()
        .ok_or_else(|| HttpError::Transport("Missing URL host.".to_string()))?;
    let port = parsed
        .port_or_known_default()
        .unwrap_or(if is_https { 443 } else { 80 });
    let mut path_and_query = parsed.path().to_string();
    if path_and_query.is_empty() {
        path_and_query.push('/');
    }
    if let Some(q) = parsed.query() {
        path_and_query.push('?');
        path_and_query.push_str(q);
    }

    let ua = wide_null("VerbaCore/0.2.0");
    let session_ptr = unsafe {
        WinHttpOpen(
            PCWSTR(ua.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    };
    if session_ptr.is_null() {
        return Err(HttpError::Transport("WinHttpOpen failed.".to_string()));
    }
    let session = SharedHandle::new(session_ptr);

    unsafe {
        let _ = WinHttpSetTimeouts(
            session.raw(),
            timeout_ms.min(15_000),
            timeout_ms.min(15_000),
            timeout_ms,
            timeout_ms,
        );
        let decomp: u32 = WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE;
        let _ = WinHttpSetOption(
            Some(session.raw()),
            WINHTTP_OPTION_DECOMPRESSION,
            Some(std::slice::from_raw_parts(
                (&decomp as *const u32) as *const u8,
                std::mem::size_of::<u32>(),
            )),
        );
    }

    let host_w = wide_null(host);
    let conn_ptr = unsafe { WinHttpConnect(session.raw(), PCWSTR(host_w.as_ptr()), port, 0) };
    if conn_ptr.is_null() {
        return Err(HttpError::Transport("WinHttpConnect failed.".to_string()));
    }
    let conn = SharedHandle::new(conn_ptr);

    let method_w = wide_null(method);
    let path_w = wide_null(&path_and_query);
    let flags = if is_https {
        WINHTTP_FLAG_SECURE
    } else {
        WINHTTP_OPEN_REQUEST_FLAGS(0)
    };
    let req_ptr = unsafe {
        WinHttpOpenRequest(
            conn.raw(),
            PCWSTR(method_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        )
    };
    if req_ptr.is_null() {
        return Err(HttpError::Transport(
            "WinHttpOpenRequest failed.".to_string(),
        ));
    }
    let req = Arc::new(SharedHandle::new(req_ptr));

    let req_for_cancel = Arc::clone(&req);
    cancel.on_cancel(move || {
        req_for_cancel.close_now();
    });
    if cancel.is_cancelled() {
        return Err(HttpError::Cancelled);
    }

    for (k, v) in headers {
        let line = format!("{k}: {v}\r\n");
        let line_w: Vec<u16> = line.encode_utf16().collect();
        unsafe {
            WinHttpAddRequestHeaders(
                req.raw(),
                &line_w,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            )
            .map_err(|e| HttpError::Transport(format!("WinHttpAddRequestHeaders failed: {e}")))?;
        }
    }

    let body_bytes = body.unwrap_or(&[]);
    let send_res = unsafe {
        WinHttpSendRequest(
            req.raw(),
            None,
            if body_bytes.is_empty() {
                None
            } else {
                Some(body_bytes.as_ptr() as *const c_void)
            },
            body_bytes.len() as u32,
            body_bytes.len() as u32,
            0,
        )
    };
    if cancel.is_cancelled() {
        return Err(HttpError::Cancelled);
    }
    if let Err(err) = send_res {
        let code = (err.code().0 as u32) & 0xFFFF;
        if code == 12002 {
            return Err(HttpError::Timeout);
        }
        return Err(HttpError::Transport(format!(
            "Network request failed: {err}"
        )));
    }

    let recv_res = unsafe { WinHttpReceiveResponse(req.raw(), std::ptr::null_mut()) };
    if cancel.is_cancelled() {
        return Err(HttpError::Cancelled);
    }
    if let Err(err) = recv_res {
        let code = (err.code().0 as u32) & 0xFFFF;
        if code == 12002 {
            return Err(HttpError::Timeout);
        }
        return Err(HttpError::Transport(format!(
            "Failed receiving HTTP response: {err}"
        )));
    }

    let mut status_code: u32 = 0;
    let mut status_len = std::mem::size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            req.raw(),
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .map_err(|e| HttpError::Transport(format!("WinHttpQueryHeaders failed: {e}")))?;
    }

    let mut content_len_u32: u32 = 0;
    let mut cl_len = std::mem::size_of::<u32>() as u32;
    let content_length = unsafe {
        if WinHttpQueryHeaders(
            req.raw(),
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut content_len_u32 as *mut u32 as *mut c_void),
            &mut cl_len,
            std::ptr::null_mut(),
        )
        .is_ok()
        {
            Some(content_len_u32 as u64)
        } else {
            None
        }
    };

    let mut resp = WinHttpResponse {
        req,
        conn,
        session,
        cancel: cancel.clone(),
        status: status_code as u16,
        content_length,
    };

    if !(200..300).contains(&resp.status) {
        let mut err_body = String::new();
        let _ = resp.read_to_string(&mut err_body);
        return Err(HttpError::Status {
            status: resp.status,
            body: err_body,
        });
    }

    Ok(resp)
}
