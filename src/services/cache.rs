use crate::models::{ApiProvider, AppSettings, CacheEntry, LookupCache, LookupMode};
use crate::services::ai::OpenAiService;
use crate::services::settings::{app_data_dir, SettingsService};
use chrono::{Duration as ChronoDuration, Utc};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const MAX_CACHE_ENTRIES: usize = 500;

pub struct LookupCacheService {
    path: Option<PathBuf>,
    settings: Arc<SettingsService>,
    cache: Mutex<LookupCache>,
    debounce_seq: Arc<AtomicU64>,
}

impl LookupCacheService {
    pub fn new_default(settings: Arc<SettingsService>) -> Arc<Self> {
        Self::with_path(app_data_dir().join("cache.json"), settings)
    }

    pub fn with_path(path: PathBuf, settings: Arc<SettingsService>) -> Arc<Self> {
        Arc::new(Self {
            path: Some(path),
            settings,
            cache: Mutex::new(LookupCache::default()),
            debounce_seq: Arc::new(AtomicU64::new(0)),
        })
    }

    pub fn in_memory(settings: Arc<SettingsService>) -> Arc<Self> {
        Arc::new(Self {
            path: None,
            settings,
            cache: Mutex::new(LookupCache::default()),
            debounce_seq: Arc::new(AtomicU64::new(0)),
        })
    }

    pub fn count(&self) -> usize {
        self.cache.lock().unwrap().entries.len()
    }

    pub fn load(&self) {
        let Some(path) = &self.path else {
            return;
        };
        if !path.exists() {
            *self.cache.lock().unwrap() = LookupCache::default();
            return;
        }
        let parsed = match fs::read_to_string(path) {
            Ok(json) => {
                let trimmed = json.trim_start_matches('\u{feff}');
                serde_json::from_str::<LookupCache>(trimmed).unwrap_or_default()
            }
            Err(_) => LookupCache::default(),
        };
        *self.cache.lock().unwrap() = parsed;
    }

    pub fn try_get(self: &Arc<Self>, key: &str) -> Option<String> {
        let ttl_days = self.settings.get().cache_ttl_days.max(1) as i64;
        let ttl = ChronoDuration::days(ttl_days);
        let now = Utc::now();

        let result = {
            let mut guard = self.cache.lock().unwrap();
            let entry = guard.entries.get_mut(key)?;
            if now.signed_duration_since(entry.created_utc) > ttl {
                guard.entries.remove(key);
                None
            } else {
                entry.last_access_utc = now;
                entry.hit_count = entry.hit_count.saturating_add(1);
                Some(entry.response.clone())
            }
        };
        self.queue_save();
        result
    }

    pub fn put(self: &Arc<Self>, key: &str, response: &str) {
        if key.is_empty() || response.is_empty() {
            return;
        }
        let ttl_days = self.settings.get().cache_ttl_days.max(1) as i64;
        let ttl = ChronoDuration::days(ttl_days);
        let now = Utc::now();

        {
            let mut guard = self.cache.lock().unwrap();
            guard.entries.insert(
                key.to_string(),
                CacheEntry {
                    response: response.to_string(),
                    created_utc: now,
                    last_access_utc: now,
                    hit_count: 0,
                },
            );
            guard
                .entries
                .retain(|_, v| now.signed_duration_since(v.created_utc) <= ttl);

            if guard.entries.len() > MAX_CACHE_ENTRIES {
                let excess = guard.entries.len() - MAX_CACHE_ENTRIES;
                let mut by_lru: Vec<(String, chrono::DateTime<Utc>)> = guard
                    .entries
                    .iter()
                    .map(|(k, v)| (k.clone(), v.last_access_utc))
                    .collect();
                by_lru.sort_by_key(|(_, ts)| *ts);
                for (victim, _) in by_lru.into_iter().take(excess) {
                    guard.entries.remove(&victim);
                }
            }
        }
        self.queue_save();
    }

    pub fn clear(&self) -> Result<(), String> {
        {
            let mut guard = self.cache.lock().unwrap();
            guard.entries.clear();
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
            let guard = self.cache.lock().unwrap();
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

    pub fn make_legacy_key(
        provider: &str,
        model: &str,
        mode: LookupMode,
        src: &str,
        tgt: &str,
        input: &str,
    ) -> String {
        let trimmed = input.trim();
        let normalized = if mode == LookupMode::Dictionary {
            trimmed.to_lowercase()
        } else {
            trimmed.to_string()
        };
        let raw = format!("{provider}|{model}|{mode}|{src}|{tgt}|{normalized}");
        hex_upper_sha256(raw.as_bytes())
    }

    /// Builds a `request-v2` cache key matching C# `LookupCacheService.MakeKey(AppSettings, ...)`.
    pub fn make_key(
        settings: &AppSettings,
        mode: LookupMode,
        src: &str,
        tgt: &str,
        input: &str,
    ) -> String {
        let trimmed = input.trim();
        let normalized = if mode == LookupMode::Dictionary {
            trimmed.to_lowercase()
        } else {
            trimmed.to_string()
        };
        let endpoint = match settings.provider {
            ApiProvider::AzureOpenAI | ApiProvider::Foundry => settings.azure_endpoint.as_str(),
            ApiProvider::Custom => settings.custom_endpoint.as_str(),
            _ => "",
        };
        let endpoint_norm = endpoint.trim().trim_end_matches('/');
        let max_out = settings.max_output_tokens.to_string();
        let thinking_budget = settings.thinking_budget_tokens.to_string();
        let protocol = OpenAiService::get_protocol(settings).to_string();
        let reasoning_mode = OpenAiService::get_reasoning_mode(settings).to_string();
        let provider_str = settings.provider.to_string();
        let role_str = settings.instruction_role.to_string();
        let token_param_str = settings.token_limit_parameter.to_string();
        let mode_str = mode.to_string();

        let parts: [&str; 16] = [
            "request-v2",
            &provider_str,
            endpoint_norm,
            &settings.azure_api_version,
            &protocol,
            &settings.model,
            &role_str,
            &reasoning_mode,
            &settings.reasoning_effort,
            &token_param_str,
            &max_out,
            &thinking_budget,
            &mode_str,
            src,
            tgt,
            &normalized,
        ];

        let encoded = encode_dotnet_json_string_array(&parts);
        hex_upper_sha256(encoded.as_bytes())
    }
}

fn encode_dotnet_json_string_array(parts: &[&str]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(256);
    out.push('[');
    for (idx, part) in parts.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push('"');
        for ch in part.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\x08' => out.push_str("\\b"),
                '\x0C' => out.push_str("\\f"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '<' | '>' | '&' | '\'' | '+' | '\x00'..='\x1F' | '\x7F' => {
                    let _ = write!(&mut out, "\\u{:04X}", ch as u32);
                }
                c if c.is_ascii() => out.push(c),
                c => {
                    let mut utf16 = [0u16; 2];
                    for unit in c.encode_utf16(&mut utf16) {
                        let _ = write!(&mut out, "\\u{:04X}", *unit);
                    }
                }
            }
        }
        out.push('"');
    }
    out.push(']');
    out
}

fn hex_upper_sha256(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02X}");
    }
    hex
}
