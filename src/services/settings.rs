use crate::models::AppSettings;
use crate::services::dpapi;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

pub fn app_data_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("VerbaCore")
}

pub struct SettingsService {
    path: Option<PathBuf>,
    current: RwLock<AppSettings>,
    is_first_run: AtomicBool,
    debounce_seq: Arc<AtomicU64>,
}

impl Default for SettingsService {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl SettingsService {
    /// Creates a disk-backed SettingsService at `%AppData%\VerbaCore\settings.json`.
    pub fn new_default() -> Arc<Self> {
        Self::with_path(app_data_dir().join("settings.json"))
    }

    /// Creates a SettingsService backed by a custom file path.
    pub fn with_path(path: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            path: Some(path),
            current: RwLock::new(AppSettings::default()),
            is_first_run: AtomicBool::new(false),
            debounce_seq: Arc::new(AtomicU64::new(0)),
        })
    }

    /// Creates an isolated in-memory SettingsService that never touches user files.
    pub fn in_memory() -> Self {
        Self {
            path: None,
            current: RwLock::new(AppSettings::default()),
            is_first_run: AtomicBool::new(false),
            debounce_seq: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn is_first_run(&self) -> bool {
        self.is_first_run.load(Ordering::Relaxed)
    }

    pub fn get(&self) -> AppSettings {
        self.current.read().unwrap().clone()
    }

    pub fn update<F: FnOnce(&mut AppSettings)>(&self, f: F) {
        let mut guard = self.current.write().unwrap();
        f(&mut guard);
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn load(&self) {
        let Some(path) = &self.path else {
            return;
        };
        if !path.exists() {
            self.is_first_run.store(true, Ordering::Relaxed);
            *self.current.write().unwrap() = AppSettings::default();
            return;
        }
        let mut loaded = match fs::read_to_string(path) {
            Ok(json) => {
                let trimmed = json.trim_start_matches('\u{feff}');
                serde_json::from_str::<AppSettings>(trimmed).unwrap_or_default()
            }
            Err(_) => AppSettings::default(),
        };
        if !loaded.api_key_protected.is_empty() {
            loaded.api_key = dpapi::unprotect_string(&loaded.api_key_protected);
        }
        if !loaded.azure_client_secret_protected.is_empty() {
            loaded.azure_client_secret =
                dpapi::unprotect_string(&loaded.azure_client_secret_protected);
        }
        *self.current.write().unwrap() = loaded;
    }

    pub fn create_save_snapshot(&self) -> AppSettings {
        let mut guard = self.current.write().unwrap();
        if !guard.api_key.is_empty() {
            if let Ok(enc) = dpapi::protect_string(&guard.api_key) {
                guard.api_key_protected = enc;
            }
        } else {
            guard.api_key_protected.clear();
        }
        if !guard.azure_client_secret.is_empty() {
            if let Ok(enc) = dpapi::protect_string(&guard.azure_client_secret) {
                guard.azure_client_secret_protected = enc;
            }
        } else {
            guard.azure_client_secret_protected.clear();
        }
        guard.to_save_snapshot()
    }

    pub fn save(&self) -> Result<(), String> {
        let snapshot = self.create_save_snapshot();
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(&snapshot).map_err(|e| e.to_string())?;
        fs::write(path, json).map_err(|e| e.to_string())
    }

    pub fn queue_save(self: &Arc<Self>) {
        if self.path.is_none() {
            return;
        }
        let seq = self.debounce_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let svc = Arc::clone(self);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            if svc.debounce_seq.load(Ordering::SeqCst) == seq {
                let _ = svc.save();
            }
        });
    }
}
