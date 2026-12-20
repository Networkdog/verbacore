use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashMap;
use std::fmt;

macro_rules! csharp_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $($variant:ident = $val:expr => $str_name:literal),+ $(,)?
        }
        default = $default_variant:ident
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name {
            $($variant),+,
            Invalid(i32),
        }

        impl Default for $name {
            fn default() -> Self {
                Self::$default_variant
            }
        }

        impl $name {
            pub const fn to_i32(self) -> i32 {
                match self {
                    $(Self::$variant => $val,)+
                    Self::Invalid(raw) => raw,
                }
            }

            pub const fn from_i32(value: i32) -> Self {
                match value {
                    $($val => Self::$variant,)+
                    other => Self::Invalid(other),
                }
            }

            pub const fn is_valid(self) -> bool {
                !matches!(self, Self::Invalid(_))
            }

            pub const fn as_csharp_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $str_name,)+
                    Self::Invalid(_) => "Invalid",
                }
            }

            pub fn from_name(s: &str) -> Option<Self> {
                match s {
                    $(s if s.eq_ignore_ascii_case($str_name) => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                match self {
                    Self::Invalid(v) => write!(f, "{v}"),
                    other => f.write_str(other.as_csharp_str()),
                }
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_i32(self.to_i32())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                #[derive(Deserialize)]
                #[serde(untagged)]
                enum Repr {
                    Int(i32),
                    Str(String),
                }
                match Repr::deserialize(deserializer)? {
                    Repr::Int(v) => Ok(Self::from_i32(v)),
                    Repr::Str(s) => Self::from_name(s.trim())
                        .or_else(|| s.trim().parse::<i32>().ok().map(Self::from_i32))
                        .ok_or_else(|| serde::de::Error::custom(format!("invalid {}: {s}", stringify!($name)))),
                }
            }
        }
    };
}

csharp_enum! {
    pub enum ApiProvider {
        OpenAI = 0 => "OpenAI",
        AzureOpenAI = 1 => "AzureOpenAI",
        Anthropic = 2 => "Anthropic",
        Google = 3 => "Google",
        OpenRouter = 4 => "OpenRouter",
        Custom = 5 => "Custom",
        Foundry = 6 => "Foundry",
    }
    default = OpenAI
}

csharp_enum! {
    pub enum AzureAuthMode {
        ApiKey = 0 => "ApiKey",
        EntraServicePrincipal = 1 => "EntraServicePrincipal",
        EntraAzureCli = 2 => "EntraAzureCli",
    }
    default = ApiKey
}

csharp_enum! {
    pub enum InferenceProtocol {
        ChatCompletions = 0 => "ChatCompletions",
        AnthropicMessages = 1 => "AnthropicMessages",
    }
    default = ChatCompletions
}

csharp_enum! {
    pub enum ReasoningMode {
        ModelDefault = 0 => "ModelDefault",
        OpenAiEffort = 1 => "OpenAiEffort",
        ThinkingEnabled = 2 => "ThinkingEnabled",
        ThinkingDisabled = 3 => "ThinkingDisabled",
        AnthropicAdaptive = 4 => "AnthropicAdaptive",
        AnthropicBudgeted = 5 => "AnthropicBudgeted",
    }
    default = ModelDefault
}

csharp_enum! {
    pub enum InstructionRole {
        System = 0 => "System",
        Developer = 1 => "Developer",
        User = 2 => "User",
    }
    default = System
}

csharp_enum! {
    pub enum OutputTokenParameter {
        ModelDefault = 0 => "ModelDefault",
        MaxCompletionTokens = 1 => "MaxCompletionTokens",
        MaxTokens = 2 => "MaxTokens",
    }
    default = ModelDefault
}

csharp_enum! {
    pub enum OverlayPosition {
        TopLeft = 0 => "TopLeft",
        TopCenter = 1 => "TopCenter",
        TopRight = 2 => "TopRight",
        CenterLeft = 3 => "CenterLeft",
        CenterCenter = 4 => "CenterCenter",
        CenterRight = 5 => "CenterRight",
        BottomLeft = 6 => "BottomLeft",
        BottomCenter = 7 => "BottomCenter",
        BottomRight = 8 => "BottomRight",
    }
    default = CenterCenter
}

csharp_enum! {
    pub enum ThemeMode {
        System = 0 => "System",
        Light = 1 => "Light",
        Dark = 2 => "Dark",
    }
    default = System
}

csharp_enum! {
    pub enum OverlaySize {
        Small = 0 => "Small",
        Medium = 1 => "Medium",
        Large = 2 => "Large",
    }
    default = Medium
}

csharp_enum! {
    pub enum OverlayMonitor {
        Primary = 0 => "Primary",
        Foreground = 1 => "Foreground",
        Cursor = 2 => "Cursor",
    }
    default = Foreground
}

csharp_enum! {
    pub enum UiLanguage {
        Korean = 0 => "Korean",
        English = 1 => "English",
        Chinese = 2 => "Chinese",
        Japanese = 3 => "Japanese",
    }
    default = Korean
}

csharp_enum! {
    pub enum LookupMode {
        Dictionary = 0 => "Dictionary",
        Translate = 1 => "Translate",
        Assist = 2 => "Assist",
    }
    default = Dictionary
}

impl LookupMode {
    pub const ALL: [LookupMode; 3] = [
        LookupMode::Dictionary,
        LookupMode::Translate,
        LookupMode::Assist,
    ];

    pub const fn next(self) -> Self {
        match self {
            Self::Dictionary => Self::Translate,
            Self::Translate => Self::Assist,
            Self::Assist | Self::Invalid(_) => Self::Dictionary,
        }
    }
}

/// Compatible with .NET System.Text.Json DateTime formats (with or without Z/offset, including DateTime.MinValue).
pub mod dotnet_datetime {
    use super::*;

    pub fn default_min_utc() -> DateTime<Utc> {
        DateTime::<Utc>::UNIX_EPOCH
    }

    pub fn now_utc() -> DateTime<Utc> {
        Utc::now()
    }

    pub fn serialize<S: Serializer>(dt: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&dt.to_rfc3339())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<DateTime<Utc>, D::Error> {
        let s = String::deserialize(deserializer)?;
        parse_dotnet_datetime(&s)
            .ok_or_else(|| serde::de::Error::custom(format!("invalid datetime: {s}")))
    }

    pub fn parse_dotnet_datetime(raw: &str) -> Option<DateTime<Utc>> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("0001-01-01") {
            return Some(DateTime::<Utc>::UNIX_EPOCH);
        }
        if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
            return Some(dt.with_timezone(&Utc));
        }
        for fmt in [
            "%Y-%m-%dT%H:%M:%S%.f",
            "%Y-%m-%dT%H:%M:%S",
            "%Y-%m-%d %H:%M:%S%.f",
            "%Y-%m-%d %H:%M:%S",
        ] {
            if let Ok(naive) = NaiveDateTime::parse_from_str(trimmed, fmt) {
                return Some(Utc.from_utc_datetime(&naive));
            }
        }
        None
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppSettings {
    pub provider: ApiProvider,
    #[serde(default)]
    pub api_key: String,
    pub api_key_protected: String,
    pub azure_auth_mode: AzureAuthMode,
    pub azure_tenant_id: String,
    pub azure_client_id: String,
    #[serde(default)]
    pub azure_client_secret: String,
    pub azure_client_secret_protected: String,
    pub model: String,
    pub reasoning_effort: String,
    pub protocol: InferenceProtocol,
    pub reasoning_mode: Option<ReasoningMode>,
    pub instruction_role: InstructionRole,
    pub token_limit_parameter: OutputTokenParameter,
    pub max_output_tokens: i32,
    pub thinking_budget_tokens: i32,
    pub azure_endpoint: String,
    pub azure_api_version: String,
    pub custom_endpoint: String,
    pub native_language: String,
    pub foreign_language: String,
    pub global_hotkey: String,
    pub start_with_windows: bool,
    pub theme: ThemeMode,
    pub ui_language: UiLanguage,
    pub window_width: f64,
    pub window_height: f64,
    pub popup_position: OverlayPosition,
    pub overlay_size: OverlaySize,
    pub overlay_monitor: OverlayMonitor,
    pub auto_check_update: bool,
    #[serde(with = "dotnet_datetime")]
    pub last_update_check_utc: DateTime<Utc>,
    pub skipped_update_version: String,
    pub enable_lookup_cache: bool,
    pub cache_ttl_days: i32,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            provider: ApiProvider::OpenAI,
            api_key: String::new(),
            api_key_protected: String::new(),
            azure_auth_mode: AzureAuthMode::ApiKey,
            azure_tenant_id: String::new(),
            azure_client_id: String::new(),
            azure_client_secret: String::new(),
            azure_client_secret_protected: String::new(),
            model: "gpt-4o-mini".to_string(),
            reasoning_effort: "none".to_string(),
            protocol: InferenceProtocol::ChatCompletions,
            reasoning_mode: None,
            instruction_role: InstructionRole::System,
            token_limit_parameter: OutputTokenParameter::ModelDefault,
            max_output_tokens: 8192,
            thinking_budget_tokens: 4096,
            azure_endpoint: String::new(),
            azure_api_version: "2024-10-21".to_string(),
            custom_endpoint: String::new(),
            native_language: "Korean".to_string(),
            foreign_language: "English".to_string(),
            global_hotkey: "Ctrl+Alt+V".to_string(),
            start_with_windows: false,
            theme: ThemeMode::System,
            ui_language: UiLanguage::Korean,
            window_width: 520.0,
            window_height: 680.0,
            popup_position: OverlayPosition::CenterCenter,
            overlay_size: OverlaySize::Medium,
            overlay_monitor: OverlayMonitor::Foreground,
            auto_check_update: true,
            last_update_check_utc: dotnet_datetime::default_min_utc(),
            skipped_update_version: String::new(),
            enable_lookup_cache: true,
            cache_ttl_days: 7,
        }
    }
}

impl AppSettings {
    /// Returns true when the selected provider is Azure OpenAI or Microsoft Foundry
    /// and Microsoft Entra ID Service Principal authentication is active.
    pub fn uses_entra_service_principal(&self) -> bool {
        matches!(
            self.provider,
            ApiProvider::AzureOpenAI | ApiProvider::Foundry
        ) && self.azure_auth_mode == AzureAuthMode::EntraServicePrincipal
    }

    /// Returns true when the selected provider is Azure OpenAI or Microsoft Foundry
    /// and the Microsoft Entra ID user signed in to the Azure CLI (`az login`) is used.
    pub fn uses_entra_azure_cli(&self) -> bool {
        matches!(
            self.provider,
            ApiProvider::AzureOpenAI | ApiProvider::Foundry
        ) && self.azure_auth_mode == AzureAuthMode::EntraAzureCli
    }

    /// Returns true when requests carry a Microsoft Entra ID bearer token instead of an API key.
    pub fn uses_entra_bearer(&self) -> bool {
        self.uses_entra_service_principal() || self.uses_entra_azure_cli()
    }

    /// Returns true when the required authentication credentials for the active mode are present.
    /// Azure CLI sign-in needs no stored secret; its availability is checked when the token is requested.
    pub fn has_configured_credentials(&self) -> bool {
        if self.uses_entra_service_principal() {
            !self.azure_tenant_id.trim().is_empty()
                && !self.azure_client_id.trim().is_empty()
                && !self.azure_client_secret.trim().is_empty()
        } else if self.uses_entra_azure_cli() {
            true
        } else {
            !self.api_key.is_empty()
        }
    }

    /// Creates a snapshot suitable for saving to disk without plaintext secrets.
    pub fn to_save_snapshot(&self) -> Self {
        let mut clone = self.clone();
        clone.api_key.clear();
        clone.azure_client_secret.clear();
        clone
    }
}

#[derive(Debug, Clone)]
pub struct LookupResult {
    pub input: String,
    pub mode: LookupMode,
    pub response: String,
    pub timestamp: DateTime<Utc>,
    pub source_language: String,
    pub target_language: String,
    pub is_streaming: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LookupHistory {
    pub items: Vec<LookupHistoryItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LookupHistoryItem {
    pub id: String,
    pub input: String,
    #[serde(with = "dotnet_datetime")]
    pub timestamp: DateTime<Utc>,
}

impl Default for LookupHistoryItem {
    fn default() -> Self {
        Self {
            id: generate_hex_id(),
            input: String::new(),
            timestamp: Utc::now(),
        }
    }
}

impl LookupHistoryItem {
    pub fn new(input: impl Into<String>) -> Self {
        Self {
            id: generate_hex_id(),
            input: input.into(),
            timestamp: Utc::now(),
        }
    }
}

fn generate_hex_id() -> String {
    use sha2::{Digest, Sha256};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let mut hasher = Sha256::new();
    hasher.update(nanos.to_le_bytes());
    hasher.update(seq.to_le_bytes());
    hasher.update(pid.to_le_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(32);
    for byte in &digest[..16] {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LookupCache {
    pub entries: HashMap<String, CacheEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CacheEntry {
    pub response: String,
    #[serde(with = "dotnet_datetime")]
    pub created_utc: DateTime<Utc>,
    #[serde(with = "dotnet_datetime")]
    pub last_access_utc: DateTime<Utc>,
    pub hit_count: i32,
}

impl Default for CacheEntry {
    fn default() -> Self {
        let now = Utc::now();
        Self {
            response: String::new(),
            created_utc: now,
            last_access_utc: now,
            hit_count: 0,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UpdateInfo {
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub release_date: String,
    pub release_notes: String,
    pub mandatory: bool,
}
