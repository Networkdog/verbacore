use crate::models::{LookupHistory, LookupHistoryItem};
use crate::services::settings::app_data_dir;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

pub const MAX_HISTORY_ITEMS: usize = 200;

pub struct HistoryService {
    path: Option<PathBuf>,
    history: RwLock<LookupHistory>,
    debounce_seq: Arc<AtomicU64>,
}

impl Default for HistoryService {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl HistoryService {
    pub fn new_default() -> Arc<Self> {
        Self::with_path(app_data_dir().join("history.json"))
    }

    pub fn with_path(path: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            path: Some(path),
            history: RwLock::new(LookupHistory::default()),
            debounce_seq: Arc::new(AtomicU64::new(0)),
        })
    }

    pub fn in_memory() -> Self {
        Self {
            path: None,
            history: RwLock::new(LookupHistory::default()),
            debounce_seq: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn items(&self) -> Vec<LookupHistoryItem> {
        self.history.read().unwrap().items.clone()
    }

    pub fn len(&self) -> usize {
        self.history.read().unwrap().items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn load(&self) {
        let Some(path) = &self.path else {
            return;
        };
        if !path.exists() {
            *self.history.write().unwrap() = LookupHistory::default();
            return;
        }
        let parsed = match fs::read_to_string(path) {
            Ok(json) => {
                let trimmed = json.trim_start_matches('\u{feff}');
                serde_json::from_str::<LookupHistory>(trimmed).unwrap_or_default()
            }
            Err(_) => LookupHistory::default(),
        };
        *self.history.write().unwrap() = parsed;
    }

    pub fn add(self: &Arc<Self>, item: LookupHistoryItem) {
        {
            let mut guard = self.history.write().unwrap();
            guard.items.insert(0, item);
            if guard.items.len() > MAX_HISTORY_ITEMS {
                guard.items.truncate(MAX_HISTORY_ITEMS);
            }
        }
        self.queue_save();
    }

    pub fn delete_by_id(&self, id: &str) -> Result<(), String> {
        {
            let mut guard = self.history.write().unwrap();
            guard.items.retain(|i| i.id != id);
        }
        self.save_now()
    }

    pub fn clear(&self) -> Result<(), String> {
        {
            let mut guard = self.history.write().unwrap();
            guard.items.clear();
        }
        self.save_now()
    }

    pub fn save_now(&self) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = {
            let guard = self.history.read().unwrap();
            serde_json::to_string(&*guard).map_err(|e| e.to_string())?
        };
        fs::write(path, json).map_err(|e| e.to_string())
    }

    fn queue_save(self: &Arc<Self>) {
        if self.path.is_none() {
            return;
        }
        let seq = self.debounce_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let svc = Arc::clone(self);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            if svc.debounce_seq.load(Ordering::SeqCst) == seq {
                let _ = svc.save_now();
            }
        });
    }
}
