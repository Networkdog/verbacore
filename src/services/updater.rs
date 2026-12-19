use crate::models::UpdateInfo;
use crate::services::settings::SettingsService;
use crate::services::winhttp::{send_winhttp, CancelToken};
use chrono::Utc;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use windows::core::PCWSTR;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub const MANIFEST_URL: &str =
    "https://github.com/Networkdog/verbacore/releases/latest/download/latest.json";

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

pub struct UpdateService {
    settings: Arc<SettingsService>,
}

impl UpdateService {
    pub fn new(settings: Arc<SettingsService>) -> Arc<Self> {
        Arc::new(Self { settings })
    }

    pub fn current_version() -> &'static str {
        CURRENT_VERSION
    }

    pub fn check(&self, cancel: &CancelToken) -> (Option<UpdateInfo>, bool) {
        let headers = vec![(
            "User-Agent".to_string(),
            format!("VerbaCore-Updater/{CURRENT_VERSION}"),
        )];
        let Ok(mut resp) = send_winhttp("GET", MANIFEST_URL, &headers, None, 30_000, cancel) else {
            return (None, false);
        };
        let mut json = String::new();
        if resp.read_to_string(&mut json).is_err() {
            return (None, false);
        }
        let Ok(info) = serde_json::from_str::<UpdateInfo>(json.trim_start_matches('\u{feff}'))
        else {
            return (None, false);
        };

        self.settings.update(|s| {
            s.last_update_check_utc = Utc::now();
        });
        let _ = self.settings.save();

        if info.version.trim().is_empty() {
            return (None, false);
        }
        let available = is_newer(&info.version, CURRENT_VERSION);
        (Some(info), available)
    }

    pub fn download(&self, info: &UpdateInfo, cancel: &CancelToken) -> Result<PathBuf, String> {
        if info.url.trim().is_empty() {
            return Err("Manifest has no download URL.".to_string());
        }
        let temp_dir = std::env::temp_dir().join("VerbaCore");
        fs::create_dir_all(&temp_dir).map_err(|e| e.to_string())?;
        let dest = temp_dir.join(format!("VerbaCore-Setup-{}.exe", info.version));

        if dest.is_file() && !info.sha256.is_empty() {
            if let Ok(existing_hash) = compute_sha256_hex(&dest) {
                if existing_hash.eq_ignore_ascii_case(&info.sha256) {
                    return Ok(dest);
                }
            }
        }

        let headers = vec![(
            "User-Agent".to_string(),
            format!("VerbaCore-Updater/{CURRENT_VERSION}"),
        )];
        let mut resp = send_winhttp("GET", &info.url, &headers, None, 120_000, cancel)
            .map_err(|e| e.to_string())?;
        let mut file = File::create(&dest).map_err(|e| e.to_string())?;

        let mut buf = vec![0u8; 81_920];
        let mut hasher = Sha256::new();
        loop {
            if cancel.is_cancelled() {
                let _ = fs::remove_file(&dest);
                return Err("Download cancelled.".to_string());
            }
            let n = resp.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            hasher.update(&buf[..n]);
        }
        file.flush().map_err(|e| e.to_string())?;
        drop(file);

        if !info.sha256.is_empty() {
            let actual = hex_lower(&hasher.finalize());
            if !actual.eq_ignore_ascii_case(&info.sha256) {
                let _ = fs::remove_file(&dest);
                return Err(format!(
                    "SHA-256 mismatch. expected={} actual={actual}",
                    info.sha256
                ));
            }
        }

        Ok(dest)
    }

    pub fn launch_installer(installer_path: &std::path::Path) -> Result<(), String> {
        let op: Vec<u16> = "open\0".encode_utf16().collect();
        let file: Vec<u16> = installer_path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let params: Vec<u16> =
            "/SILENT /CLOSEAPPLICATIONS /RESTARTAPPLICATIONS /NORESTART /SUPPRESSMSGBOXES\0"
                .encode_utf16()
                .collect();

        let res = unsafe {
            ShellExecuteW(
                None,
                PCWSTR(op.as_ptr()),
                PCWSTR(file.as_ptr()),
                PCWSTR(params.as_ptr()),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if (res.0 as isize) <= 32 {
            Err(format!("Failed to launch installer (code {:?})", res.0))
        } else {
            Ok(())
        }
    }
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    parse_semver(candidate) > parse_semver(current)
}

fn parse_semver(raw: &str) -> (u32, u32, u32) {
    let s = raw.trim().trim_start_matches(['v', 'V']);
    let core = s.split('-').next().unwrap_or(s);
    let mut nums = core.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    (
        nums.next().unwrap_or(0),
        nums.next().unwrap_or(0),
        nums.next().unwrap_or(0),
    )
}

fn compute_sha256_hex(path: &std::path::Path) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 81_920];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}
