//! Azure CLI sign-in reuse: obtains Microsoft Entra ID access tokens from
//! `az account get-access-token` so a signed-in user needs no stored secret.

use crate::services::winhttp::CancelToken;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde_json::Value;
use std::io::{self, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_CAPTURE_BYTES: usize = 64 * 1024;
const MAX_STDERR_CHARS: usize = 600;
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const READER_GRACE: Duration = Duration::from_secs(2);
const DEFAULT_DEADLINE: Duration = Duration::from_secs(30);

/// Access token issued by the Azure CLI together with its remaining lifetime.
#[derive(Clone, PartialEq, Eq)]
pub struct AzureCliToken {
    pub access_token: String,
    /// Seconds until expiry, measured when the CLI output was parsed.
    pub expires_in_secs: u64,
}

impl std::fmt::Debug for AzureCliToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AzureCliToken")
            .field("access_token", &"<redacted>")
            .field("expires_in_secs", &self.expires_in_secs)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AzureCliError {
    /// No Azure CLI executable could be located or launched.
    NotFound,
    Spawn(String),
    Cancelled,
    Timeout,
    /// The CLI ran but exited unsuccessfully, for example when `az login` is required.
    Failed {
        exit_code: Option<i32>,
        stderr: String,
    },
    Parse(String),
    InvalidArgument(String),
}

impl std::fmt::Display for AzureCliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("Azure CLI (az) was not found."),
            Self::Spawn(msg) | Self::Parse(msg) | Self::InvalidArgument(msg) => f.write_str(msg),
            Self::Cancelled => f.write_str("Operation cancelled."),
            Self::Timeout => f.write_str("Azure CLI timed out."),
            Self::Failed { exit_code, stderr } => match exit_code {
                Some(code) => write!(f, "Azure CLI failed (exit {code}): {stderr}"),
                None => write!(f, "Azure CLI failed: {stderr}"),
            },
        }
    }
}

impl std::error::Error for AzureCliError {}

/// Pluggable token source so contract tests never need a real Azure CLI installation.
pub trait AzureCliTokenSource: Send + Sync {
    fn access_token(
        &self,
        resource: &str,
        tenant: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<AzureCliToken, AzureCliError>;
}

/// Runs the installed Azure CLI without a console window and reads its signed-in user token.
pub struct AzureCliClient {
    executable: Option<PathBuf>,
    deadline: Duration,
}

impl Default for AzureCliClient {
    fn default() -> Self {
        Self::new()
    }
}

impl AzureCliClient {
    pub fn new() -> Self {
        Self {
            executable: None,
            deadline: DEFAULT_DEADLINE,
        }
    }

    pub fn with_executable(path: impl Into<PathBuf>) -> Self {
        Self {
            executable: Some(path.into()),
            deadline: DEFAULT_DEADLINE,
        }
    }

    pub fn with_deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }

    fn resolve_executable(&self) -> Result<PathBuf, AzureCliError> {
        match &self.executable {
            Some(path) if path.is_file() => Ok(path.clone()),
            Some(_) => Err(AzureCliError::NotFound),
            None => locate_azure_cli().ok_or(AzureCliError::NotFound),
        }
    }
}

impl AzureCliTokenSource for AzureCliClient {
    fn access_token(
        &self,
        resource: &str,
        tenant: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<AzureCliToken, AzureCliError> {
        if !is_safe_cli_argument(resource) {
            return Err(AzureCliError::InvalidArgument(
                "Azure CLI resource is not a plain URL.".to_string(),
            ));
        }
        if let Some(tenant) = tenant {
            if !is_safe_cli_argument(tenant) || tenant.chars().any(|c| matches!(c, ':' | '/')) {
                return Err(AzureCliError::InvalidArgument(
                    "Azure CLI tenant must contain only letters, digits, '-', '.' and '_'."
                        .to_string(),
                ));
            }
        }
        if cancel.is_cancelled() {
            return Err(AzureCliError::Cancelled);
        }

        let executable = self.resolve_executable()?;
        let mut args = vec![
            "account",
            "get-access-token",
            "--resource",
            resource,
            "--output",
            "json",
        ];
        if let Some(tenant) = tenant {
            args.push("--tenant");
            args.push(tenant);
        }

        let output = run_captured(&executable, &args, cancel, self.deadline)?;
        if !output.success {
            return Err(AzureCliError::Failed {
                exit_code: output.exit_code,
                stderr: stderr_excerpt(&output.stderr),
            });
        }
        parse_token_output(&String::from_utf8_lossy(&output.stdout), now_epoch_secs())
    }
}

/// Finds the Azure CLI launcher: the MSI install location first, then absolute `PATH` entries.
pub fn locate_azure_cli() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(root) = std::env::var_os(var) {
            candidates.push(Path::new(&root).join(r"Microsoft SDKs\Azure\CLI2\wbin\az.cmd"));
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path).filter(|d| d.is_absolute()) {
            for name in ["az.cmd", "az.exe", "az.bat"] {
                candidates.push(dir.join(name));
            }
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Parses `az account get-access-token --output json`. The expiry comes from `expires_on`
/// (epoch seconds) and falls back to the JWT `exp` claim. Errors never echo the output,
/// because it contains the access token.
pub fn parse_token_output(
    stdout: &str,
    now_epoch_secs: u64,
) -> Result<AzureCliToken, AzureCliError> {
    let text = stdout.trim_start_matches('\u{feff}').trim();
    let json = match (text.find('{'), text.rfind('}')) {
        (Some(start), Some(end)) if start < end => &text[start..=end],
        _ => {
            return Err(AzureCliError::Parse(
                "Azure CLI returned no JSON token response.".to_string(),
            ))
        }
    };
    let value: Value = serde_json::from_str(json).map_err(|_| {
        AzureCliError::Parse("Azure CLI returned an unreadable token response.".to_string())
    })?;
    let token = value
        .get("accessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| {
            AzureCliError::Parse("Azure CLI token response is missing accessToken.".to_string())
        })?;
    let expires_on = value
        .get("expires_on")
        .and_then(json_epoch_secs)
        .or_else(|| jwt_expiry_epoch_secs(token))
        .ok_or_else(|| {
            AzureCliError::Parse("Azure CLI token response is missing an expiry time.".to_string())
        })?;
    Ok(AzureCliToken {
        access_token: token.to_string(),
        expires_in_secs: expires_on.saturating_sub(now_epoch_secs),
    })
}

fn json_epoch_secs(value: &Value) -> Option<u64> {
    match value {
        Value::Number(n) => n.as_u64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && *f > 0.0)
                .map(|f| f as u64)
        }),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
    .filter(|secs| *secs > 0)
}

fn jwt_expiry_epoch_secs(token: &str) -> Option<u64> {
    let payload = token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    claims.get("exp").and_then(json_epoch_secs)
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Arguments reach `az.cmd` through cmd.exe, so only a conservative character set is allowed.
fn is_safe_cli_argument(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'/' | b'.' | b'-' | b'_'))
}

fn stderr_excerpt(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let trimmed = text.trim();
    let mut excerpt: String = trimmed.chars().take(MAX_STDERR_CHARS).collect();
    if trimmed.chars().count() > MAX_STDERR_CHARS {
        excerpt.push('…');
    }
    excerpt
}

struct Captured {
    success: bool,
    exit_code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Collects a child's output pipe on its own thread so a full pipe can never stall the child.
struct StreamCapture {
    buffer: Arc<Mutex<Vec<u8>>>,
    finished: mpsc::Receiver<()>,
}

impl StreamCapture {
    fn spawn<R: Read + Send + 'static>(stream: Option<R>) -> Self {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&buffer);
        let (tx, finished) = mpsc::channel();
        std::thread::spawn(move || {
            if let Some(mut stream) = stream {
                let mut chunk = [0u8; 4096];
                while let Ok(n) = stream.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    let mut guard = sink.lock().unwrap();
                    let room = MAX_CAPTURE_BYTES.saturating_sub(guard.len());
                    guard.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
            let _ = tx.send(());
        });
        Self { buffer, finished }
    }

    /// Waits briefly for end-of-stream, then returns whatever was captured. A grandchild process
    /// that inherited the pipe must not be able to hang the caller.
    fn finish(self) -> Vec<u8> {
        let _ = self.finished.recv_timeout(READER_GRACE);
        std::mem::take(&mut *self.buffer.lock().unwrap())
    }
}

fn run_captured(
    executable: &Path,
    args: &[&str],
    cancel: &CancelToken,
    deadline: Duration,
) -> Result<Captured, AzureCliError> {
    let mut child = Command::new(executable)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                AzureCliError::NotFound
            } else {
                AzureCliError::Spawn(format!("Azure CLI could not be started: {e}"))
            }
        })?;
    let stdout = StreamCapture::spawn(child.stdout.take());
    let stderr = StreamCapture::spawn(child.stderr.take());

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => {
                terminate_process_tree(&mut child);
                return Err(AzureCliError::Spawn(format!(
                    "Azure CLI could not be monitored: {e}"
                )));
            }
        }
        if cancel.is_cancelled() {
            terminate_process_tree(&mut child);
            return Err(AzureCliError::Cancelled);
        }
        if started.elapsed() >= deadline {
            terminate_process_tree(&mut child);
            return Err(AzureCliError::Timeout);
        }
        std::thread::sleep(POLL_INTERVAL);
    };

    Ok(Captured {
        success: status.success(),
        exit_code: status.code(),
        stdout: stdout.finish(),
        stderr: stderr.finish(),
    })
}

/// `az.cmd` runs Python as a child of cmd.exe, so killing only the direct child would orphan it.
fn terminate_process_tree(child: &mut Child) {
    let system_root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let _ = Command::new(Path::new(&system_root).join(r"System32\taskkill.exe"))
        .args(["/PID", &child.id().to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    let _ = child.kill();
    let _ = child.wait();
}
