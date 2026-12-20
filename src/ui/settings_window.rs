use crate::i18n::LocalizationService;
use crate::models::{
    ApiProvider, AppSettings, AzureAuthMode, InferenceProtocol, InstructionRole, LookupHistoryItem,
    OutputTokenParameter, OverlayMonitor, OverlayPosition, OverlaySize, ReasoningMode, ThemeMode,
    UiLanguage,
};
use crate::platform::win32::{
    apply_fluent_window_attributes, apply_start_with_windows, cached_module_handle,
    copy_text_to_clipboard, dpi_scale_for_hwnd, primary_monitor_geometry, resolve_is_dark_theme,
    show_warning_box,
};
use crate::services::ai::OpenAiService;
use crate::services::cache::LookupCacheService;
use crate::services::history::HistoryService;
use crate::services::settings::SettingsService;
use crate::services::updater::CURRENT_VERSION;
use crate::services::winhttp::CancelToken;
use crate::ui::d2d::{
    argb_hex, draw_text_simple, measure_text_size, point_in_rect, rect_f, rounded_rect,
    solid_brush, D2dEngine, DibSurface,
};
use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_POINT_2F, D2D_RECT_F};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FONT_WEIGHT_REGULAR, DWRITE_FONT_WEIGHT_SEMI_BOLD,
};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::UI::Input::Ime::{
    ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext, GCS_COMPSTR, GCS_RESULTSTR,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowLongPtrW,
    IsWindowVisible, LoadCursorW, PostMessageW, RegisterClassW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, CS_HREDRAW, CS_VREDRAW,
    GWLP_USERDATA, IDC_ARROW, SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE, SW_RESTORE, SW_SHOW,
    WINDOW_EX_STYLE, WM_CHAR, WM_CLOSE, WM_DPICHANGED, WM_ERASEBKGND, WM_IME_COMPOSITION,
    WM_IME_ENDCOMPOSITION, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEWHEEL, WM_PAINT, WM_SIZE, WNDCLASSW,
    WS_CAPTION, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU,
};

const WM_APP_ENTRA_TEST_DONE: u32 = 0x8040;

pub const PROVIDERS: &[&str] = &[
    "OpenAI",
    "Anthropic",
    "Google Gemini",
    "OpenRouter",
    "Azure OpenAI",
    "Microsoft Foundry",
    "Custom",
];

pub const AVAILABLE_THEMES: &[&str] = &["System", "Light", "Dark"];
pub const AVAILABLE_UI_LANGUAGES: &[&str] = &["한국어", "English", "中文", "日本語"];
pub const AVAILABLE_LANGUAGES: &[&str] = &[
    "Korean",
    "English",
    "Japanese",
    "Chinese",
    "Spanish",
    "French",
    "German",
    "Portuguese",
    "Russian",
    "Arabic",
    "Italian",
    "Dutch",
    "Vietnamese",
    "Thai",
    "Indonesian",
    "Hindi",
    "Turkish",
    "Polish",
    "Swedish",
    "Czech",
];

pub fn model_catalog_for(provider: &str) -> &'static [&'static str] {
    match provider {
        "OpenAI" => &[
            "gpt-4o-mini",
            "gpt-4o",
            "gpt-4.1-mini",
            "gpt-4.1",
            "gpt-4.1-nano",
            "o1-mini",
            "o1",
            "o3-mini",
            "o3",
            "o4-mini",
            "gpt-4-turbo",
            "gpt-3.5-turbo",
        ],
        "Anthropic" => &[
            "claude-sonnet-4-20250514",
            "claude-3-7-sonnet-20250219",
            "claude-3-5-haiku-20241022",
            "claude-3-5-sonnet-20241022",
            "claude-3-opus-20240229",
        ],
        "Google Gemini" => &[
            "gemini-2.5-pro",
            "gemini-2.5-flash",
            "gemini-2.0-flash",
            "gemini-2.0-flash-lite",
            "gemini-1.5-pro",
            "gemini-1.5-flash",
        ],
        "OpenRouter" => &[
            "openai/gpt-4o-mini",
            "openai/gpt-4o",
            "anthropic/claude-sonnet-4-20250514",
            "anthropic/claude-3.5-sonnet",
            "google/gemini-2.5-pro",
            "google/gemini-2.5-flash",
            "meta-llama/llama-4-maverick",
            "deepseek/deepseek-r1",
            "deepseek/deepseek-chat-v3-0324",
            "qwen/qwen3-235b-a22b",
        ],
        _ => &[],
    }
}

pub fn provider_to_display(p: ApiProvider) -> &'static str {
    match p {
        ApiProvider::AzureOpenAI => "Azure OpenAI",
        ApiProvider::Foundry => "Microsoft Foundry",
        ApiProvider::Anthropic => "Anthropic",
        ApiProvider::Google => "Google Gemini",
        ApiProvider::OpenRouter => "OpenRouter",
        ApiProvider::Custom => "Custom",
        ApiProvider::OpenAI | ApiProvider::Invalid(_) => "OpenAI",
    }
}

pub fn display_to_provider(s: &str) -> ApiProvider {
    match s {
        "Azure OpenAI" => ApiProvider::AzureOpenAI,
        "Microsoft Foundry" => ApiProvider::Foundry,
        "Anthropic" => ApiProvider::Anthropic,
        "Google Gemini" => ApiProvider::Google,
        "OpenRouter" => ApiProvider::OpenRouter,
        "Custom" => ApiProvider::Custom,
        _ => ApiProvider::OpenAI,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Settings,
    History,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditField {
    ApiKey,
    AzureTenantId,
    AzureClientId,
    AzureClientSecret,
    Model,
    AzureEndpoint,
    AzureApiVersion,
    CustomEndpoint,
    MaxOutputTokens,
    ThinkingBudgetTokens,
    NativeLanguage,
    ForeignLanguage,
    GlobalHotkey,
    CacheTtlDays,
    HistorySearch,
}

#[derive(Debug, Clone)]
enum HitAction {
    SwitchTab(ActiveTab),
    FocusField(EditField),
    ToggleShowApiKey,
    ToggleShowClientSecret,
    TestEntraAuth,
    ToggleAdvanced,
    OpenDropdown {
        anchor: D2D_RECT_F,
        kind: DropdownKind,
    },
    StepNumber {
        field: EditField,
        delta: i32,
    },
    ToggleStartWithWindows,
    ToggleAutoCheckUpdate,
    CheckUpdateNow,
    ToggleEnableCache,
    ClearCache,
    SaveSettings,
    ClearHistory,
    RequeryHistory(String),
    DeleteHistory(String),
}

#[derive(Debug, Clone, Copy)]
enum DropdownKind {
    Provider,
    AzureAuthMode,
    Protocol,
    ModelCatalog,
    InstructionRole,
    TokenParameter,
    ReasoningMode,
    ReasoningEffort,
    NativeLanguage,
    ForeignLanguage,
    Theme,
    UiLanguage,
    Position,
    Size,
    Monitor,
}

#[derive(Debug, Clone)]
struct OpenMenu {
    rect: D2D_RECT_F,
    kind: DropdownKind,
    items: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct LabelMetric {
    pub text: String,
    pub left: f32,
    pub right: f32,
    pub view_width: f32,
}

/// Complete ViewModel state machine with 100% parity with C# `SettingsViewModel`.
pub struct SettingsViewModel {
    pub settings: Arc<SettingsService>,
    pub loc: Arc<LocalizationService>,
    pub cache: Arc<LookupCacheService>,
    pub history: Arc<HistoryService>,
    pub ai: Option<Arc<OpenAiService>>,

    pub selected_provider: String,
    pub api_key: String,
    pub show_api_key: bool,
    pub azure_auth_mode: AzureAuthMode,
    pub azure_tenant_id: String,
    pub azure_client_id: String,
    pub azure_client_secret: String,
    pub show_client_secret: bool,
    pub entra_test_in_progress: bool,
    pub selected_model: String,
    pub protocol: InferenceProtocol,
    pub selected_reasoning_mode: ReasoningMode,
    pub reasoning_effort: String,
    pub selected_instruction_role: InstructionRole,
    pub token_limit_parameter: OutputTokenParameter,
    pub max_output_tokens: i32,
    pub thinking_budget_tokens: i32,
    pub azure_endpoint: String,
    pub azure_api_version: String,
    pub custom_endpoint: String,
    pub advanced_expanded: bool,

    pub native_language: String,
    pub foreign_language: String,
    pub global_hotkey: String,
    pub selected_theme: ThemeMode,
    pub selected_ui_language: UiLanguage,
    pub popup_position: OverlayPosition,
    pub overlay_size: OverlaySize,
    pub overlay_monitor: OverlayMonitor,
    pub start_with_windows: bool,
    pub auto_check_update: bool,
    pub enable_lookup_cache: bool,
    pub cache_ttl_days: i32,
    pub cache_entry_count: usize,

    pub status_message: String,
    pub status_is_error: bool,

    pub history_search: String,
    pub filtered_history: Vec<LookupHistoryItem>,
}

impl SettingsViewModel {
    pub fn new(
        settings: Arc<SettingsService>,
        loc: Arc<LocalizationService>,
        cache: Arc<LookupCacheService>,
        history: Arc<HistoryService>,
    ) -> Self {
        let mut vm = Self {
            settings,
            loc,
            cache,
            history,
            ai: None,
            selected_provider: "OpenAI".to_string(),
            api_key: String::new(),
            show_api_key: false,
            azure_auth_mode: AzureAuthMode::ApiKey,
            azure_tenant_id: String::new(),
            azure_client_id: String::new(),
            azure_client_secret: String::new(),
            show_client_secret: false,
            entra_test_in_progress: false,
            selected_model: "gpt-4o-mini".to_string(),
            protocol: InferenceProtocol::ChatCompletions,
            selected_reasoning_mode: ReasoningMode::ModelDefault,
            reasoning_effort: "default".to_string(),
            selected_instruction_role: InstructionRole::System,
            token_limit_parameter: OutputTokenParameter::ModelDefault,
            max_output_tokens: 8192,
            thinking_budget_tokens: 4096,
            azure_endpoint: String::new(),
            azure_api_version: "2024-10-21".to_string(),
            custom_endpoint: String::new(),
            advanced_expanded: false,
            native_language: "Korean".to_string(),
            foreign_language: "English".to_string(),
            global_hotkey: "Ctrl+Alt+V".to_string(),
            selected_theme: ThemeMode::System,
            selected_ui_language: UiLanguage::Korean,
            popup_position: OverlayPosition::CenterCenter,
            overlay_size: OverlaySize::Medium,
            overlay_monitor: OverlayMonitor::Foreground,
            start_with_windows: false,
            auto_check_update: true,
            enable_lookup_cache: true,
            cache_ttl_days: 7,
            cache_entry_count: 0,
            status_message: String::new(),
            status_is_error: false,
            history_search: String::new(),
            filtered_history: Vec::new(),
        };
        vm.load_from_settings();
        vm.refresh_history();
        vm
    }

    pub fn with_ai(mut self, ai: Arc<OpenAiService>) -> Self {
        self.ai = Some(ai);
        self
    }

    pub fn load_from_settings(&mut self) {
        let s = self.settings.get();
        self.selected_provider = provider_to_display(s.provider).to_string();
        self.api_key = s.api_key.clone();
        self.azure_auth_mode = s.azure_auth_mode;
        self.azure_tenant_id = s.azure_tenant_id.clone();
        self.azure_client_id = s.azure_client_id.clone();
        self.azure_client_secret = s.azure_client_secret.clone();
        self.selected_model = s.model.clone();
        self.protocol = s.protocol;
        self.selected_reasoning_mode = OpenAiService::get_reasoning_mode(&s);
        self.reasoning_effort = if self.selected_reasoning_mode == ReasoningMode::ModelDefault {
            "default".to_string()
        } else {
            s.reasoning_effort.clone()
        };
        self.selected_instruction_role = s.instruction_role;
        self.token_limit_parameter = s.token_limit_parameter;
        self.max_output_tokens = s.max_output_tokens;
        self.thinking_budget_tokens = s.thinking_budget_tokens;
        self.azure_endpoint = s.azure_endpoint;
        self.azure_api_version = s.azure_api_version;
        self.custom_endpoint = s.custom_endpoint;
        self.native_language = s.native_language;
        self.foreign_language = s.foreign_language;
        self.global_hotkey = s.global_hotkey;
        self.selected_theme = s.theme;
        self.selected_ui_language = s.ui_language;
        self.popup_position = s.popup_position;
        self.overlay_size = s.overlay_size;
        self.overlay_monitor = s.overlay_monitor;
        self.start_with_windows = s.start_with_windows;
        self.auto_check_update = s.auto_check_update;
        self.enable_lookup_cache = s.enable_lookup_cache;
        self.cache_ttl_days = s.cache_ttl_days;
        self.cache_entry_count = self.cache.count();
    }

    pub fn refresh_history(&mut self) {
        let all = self.history.items();
        if self.history_search.trim().is_empty() {
            self.filtered_history = all;
        } else {
            let needle = self.history_search.to_lowercase();
            self.filtered_history = all
                .into_iter()
                .filter(|i| i.input.to_lowercase().contains(&needle))
                .collect();
        }
    }

    pub fn is_azure(&self) -> bool {
        matches!(
            self.selected_provider.as_str(),
            "Azure OpenAI" | "Microsoft Foundry"
        )
    }

    pub fn uses_entra_sp(&self) -> bool {
        self.is_azure() && self.azure_auth_mode == AzureAuthMode::EntraServicePrincipal
    }

    pub fn uses_entra_cli(&self) -> bool {
        self.is_azure() && self.azure_auth_mode == AzureAuthMode::EntraAzureCli
    }

    pub fn uses_entra(&self) -> bool {
        self.uses_entra_sp() || self.uses_entra_cli()
    }

    pub fn set_azure_auth_mode(&mut self, mode: AzureAuthMode) {
        self.azure_auth_mode = mode;
    }

    /// Both Entra ID modes authorize through the same RBAC role on the resource.
    pub fn azure_auth_hint(&self) -> Option<&'static str> {
        if !self.uses_entra() {
            return None;
        }
        if self.is_foundry() {
            Some(self.loc.get("Settings_AzureAuthFoundryHint"))
        } else {
            Some(self.loc.get("Settings_AzureAuthAoaiHint"))
        }
    }

    pub fn verify_entra_with(&mut self, ai: &OpenAiService) -> Result<(), String> {
        let mut candidate = AppSettings::default();
        self.apply_request_settings_to(&mut candidate);
        match ai.verify_entra_credentials(&candidate, &CancelToken::new()) {
            Ok(()) => {
                self.status_message = self.loc.get("Settings_EntraTestSuccess").to_string();
                self.status_is_error = false;
                Ok(())
            }
            Err(err) => {
                let msg = err.to_string();
                self.status_message = msg.clone();
                self.status_is_error = true;
                Err(msg)
            }
        }
    }

    pub fn is_legacy_azure(&self) -> bool {
        self.selected_provider == "Azure OpenAI"
    }

    pub fn is_foundry(&self) -> bool {
        self.selected_provider == "Microsoft Foundry"
    }

    pub fn is_custom(&self) -> bool {
        self.selected_provider == "Custom"
    }

    pub fn show_protocol(&self) -> bool {
        self.is_foundry() || self.is_custom()
    }

    pub fn is_messages(&self) -> bool {
        self.selected_provider == "Anthropic"
            || (self.show_protocol() && self.protocol == InferenceProtocol::AnthropicMessages)
    }

    pub fn show_reasoning_effort(&self) -> bool {
        matches!(
            self.selected_reasoning_mode,
            ReasoningMode::OpenAiEffort | ReasoningMode::AnthropicAdaptive
        )
    }

    pub fn show_thinking_budget(&self) -> bool {
        self.selected_reasoning_mode == ReasoningMode::AnthropicBudgeted
    }

    pub fn show_token_limit(&self) -> bool {
        self.is_messages() || self.token_limit_parameter != OutputTokenParameter::ModelDefault
    }

    pub fn azure_endpoint_placeholder(&self) -> &'static str {
        if self.is_foundry() {
            "https://your-resource.services.ai.azure.com"
        } else {
            "https://your-resource.openai.azure.com"
        }
    }

    pub fn set_provider(&mut self, provider: &str) {
        if self.selected_provider == provider {
            return;
        }
        self.selected_provider = provider.to_string();
        let cat = model_catalog_for(provider);
        self.selected_model = cat.first().copied().unwrap_or("").to_string();
        self.protocol = InferenceProtocol::ChatCompletions;
        self.reset_request_options();
    }

    pub fn set_protocol(&mut self, protocol: InferenceProtocol) {
        if self.protocol == protocol {
            return;
        }
        self.protocol = protocol;
        self.reset_request_options();
    }

    pub fn set_model(&mut self, model: String) {
        if self.selected_model == model {
            return;
        }
        self.selected_model = model;
        self.reset_request_options();
    }

    pub fn set_reasoning_mode(&mut self, mode: ReasoningMode) {
        if self.selected_reasoning_mode == mode {
            return;
        }
        self.selected_reasoning_mode = mode;
        self.reasoning_effort = "default".to_string();
    }

    pub fn reset_request_options(&mut self) {
        self.selected_reasoning_mode = ReasoningMode::ModelDefault;
        self.reasoning_effort = "default".to_string();
        self.selected_instruction_role = InstructionRole::System;
        self.token_limit_parameter = OutputTokenParameter::ModelDefault;
    }

    pub fn available_reasoning_modes(&self) -> Vec<(ReasoningMode, String)> {
        let def_lbl = self.loc.get("Settings_ModelDefaults").to_string();
        if self.is_messages() {
            vec![
                (ReasoningMode::ModelDefault, def_lbl),
                (
                    ReasoningMode::ThinkingDisabled,
                    "thinking: disabled".to_string(),
                ),
                (
                    ReasoningMode::AnthropicAdaptive,
                    "Claude: adaptive thinking".to_string(),
                ),
                (
                    ReasoningMode::AnthropicBudgeted,
                    "Claude: budgeted thinking".to_string(),
                ),
            ]
        } else {
            vec![
                (ReasoningMode::ModelDefault, def_lbl),
                (ReasoningMode::OpenAiEffort, "reasoning_effort".to_string()),
                (
                    ReasoningMode::ThinkingEnabled,
                    "thinking: enabled".to_string(),
                ),
                (
                    ReasoningMode::ThinkingDisabled,
                    "thinking: disabled".to_string(),
                ),
            ]
        }
    }

    pub fn available_reasoning_efforts(&self) -> Vec<(String, String)> {
        let mut out = vec![(
            "default".to_string(),
            self.loc.get("Settings_ModelDefaults").to_string(),
        )];
        let list: &[&str] = if self.selected_reasoning_mode == ReasoningMode::OpenAiEffort {
            &["none", "minimal", "low", "medium", "high", "xhigh", "max"]
        } else {
            &["low", "medium", "high", "xhigh", "max"]
        };
        for &e in list {
            out.push((e.to_string(), e.to_string()));
        }
        out
    }

    pub fn apply_request_settings_to(&self, target: &mut AppSettings) {
        target.provider = display_to_provider(&self.selected_provider);
        target.api_key = self.api_key.clone();
        target.azure_auth_mode = self.azure_auth_mode;
        target.azure_tenant_id = self.azure_tenant_id.clone();
        target.azure_client_id = self.azure_client_id.clone();
        target.azure_client_secret = self.azure_client_secret.clone();
        target.model = self.selected_model.clone();
        target.reasoning_effort = self.reasoning_effort.clone();
        target.protocol = self.protocol;
        target.reasoning_mode = Some(self.selected_reasoning_mode);
        target.instruction_role = self.selected_instruction_role;
        target.token_limit_parameter = self.token_limit_parameter;
        target.max_output_tokens = self.max_output_tokens;
        target.thinking_budget_tokens = self.thinking_budget_tokens;
        target.azure_endpoint = self.azure_endpoint.clone();
        target.azure_api_version = self.azure_api_version.clone();
        target.custom_endpoint = self.custom_endpoint.clone();
    }

    pub fn save_settings(&mut self) -> Result<(), String> {
        let mut candidate = AppSettings::default();
        self.apply_request_settings_to(&mut candidate);
        if let Err(err) = OpenAiService::validate_configuration(&candidate) {
            self.status_message = err.clone();
            self.status_is_error = true;
            return Err(err);
        }

        self.settings.update(|s| {
            self.apply_request_settings_to(s);
            s.start_with_windows = self.start_with_windows;
            s.global_hotkey = self.global_hotkey.clone();
            s.native_language = self.native_language.clone();
            s.foreign_language = self.foreign_language.clone();
            s.theme = self.selected_theme;
            s.popup_position = self.popup_position;
            s.overlay_size = self.overlay_size;
            s.overlay_monitor = self.overlay_monitor;
            s.ui_language = self.selected_ui_language;
            s.auto_check_update = self.auto_check_update;
            s.enable_lookup_cache = self.enable_lookup_cache;
            s.cache_ttl_days = self.cache_ttl_days.clamp(1, 365);
        });

        self.settings.save()?;
        self.loc.apply(self.selected_ui_language);
        if self.settings.path().is_some() {
            apply_start_with_windows(self.start_with_windows);
        }

        self.status_message = self.loc.get("Settings_SavedMessage").to_string();
        self.status_is_error = false;
        Ok(())
    }
}

// ─── Fluent Direct2D Theme Palette ──────────────────────────────────────────

#[derive(Clone, Copy)]
struct FluentPalette {
    bg: D2D1_COLOR_F,
    card_bg: D2D1_COLOR_F,
    card_border: D2D1_COLOR_F,
    input_bg: D2D1_COLOR_F,
    input_border: D2D1_COLOR_F,
    input_focus: D2D1_COLOR_F,
    text_primary: D2D1_COLOR_F,
    text_secondary: D2D1_COLOR_F,
    text_hint: D2D1_COLOR_F,
    accent: D2D1_COLOR_F,
    accent_text: D2D1_COLOR_F,
    danger: D2D1_COLOR_F,
    divider: D2D1_COLOR_F,
}

impl FluentPalette {
    fn for_dark(dark: bool) -> Self {
        if dark {
            Self {
                bg: argb_hex(0xFF1E_1E22),
                card_bg: argb_hex(0xFF2B_2B31),
                card_border: argb_hex(0xFF3A_3A42),
                input_bg: argb_hex(0xFF22_2227),
                input_border: argb_hex(0xFF46_4650),
                input_focus: argb_hex(0xFF4C_C2FF),
                text_primary: argb_hex(0xFFF5_F5F8),
                text_secondary: argb_hex(0xFFB8_B8C2),
                text_hint: argb_hex(0xFF88_8894),
                accent: argb_hex(0xFF2B_99FF),
                accent_text: argb_hex(0xFFFF_FFFF),
                danger: argb_hex(0xFFD8_3B01),
                divider: argb_hex(0xFF34_343C),
            }
        } else {
            Self {
                bg: argb_hex(0xFFF4_F4F7),
                card_bg: argb_hex(0xFFFF_FFFF),
                card_border: argb_hex(0xFFE2_E2EA),
                input_bg: argb_hex(0xFFF9_F9FC),
                input_border: argb_hex(0xFFD0_D0DA),
                input_focus: argb_hex(0xFF00_67C0),
                text_primary: argb_hex(0xFF1A_1A1E),
                text_secondary: argb_hex(0xFF55_5560),
                text_hint: argb_hex(0xFF7A_7A86),
                accent: argb_hex(0xFF00_67C0),
                accent_text: argb_hex(0xFFFF_FFFF),
                danger: argb_hex(0xFFC4_2B1C),
                divider: argb_hex(0xFFE2_E2EA),
            }
        }
    }
}

pub struct SettingsCallbacks {
    pub on_saved: Box<dyn Fn(&AppSettings)>,
    pub on_check_update: Box<dyn Fn()>,
    pub on_requery: Box<dyn Fn(String)>,
}

pub struct SettingsWindow {
    inner: Rc<RefCell<SettingsWinState>>,
}

struct SettingsWinState {
    hwnd: HWND,
    d2d: Rc<D2dEngine>,
    surface: DibSurface,
    vm: SettingsViewModel,
    callbacks: SettingsCallbacks,

    tab: ActiveTab,
    scroll_y: f32,
    content_h: f32,
    focused_field: Option<EditField>,
    select_all: bool,
    ime_comp: String,
    open_menu: Option<OpenMenu>,
    hits: Vec<(D2D_RECT_F, HitAction)>,
    pending_entra_test: Arc<Mutex<Option<Result<(), String>>>>,
}

impl SettingsWindow {
    pub fn new(
        d2d: Rc<D2dEngine>,
        vm: SettingsViewModel,
        callbacks: SettingsCallbacks,
    ) -> Result<Self, String> {
        register_settings_class();
        let surface = DibSurface::new(&d2d)?;

        let title_str = vm.loc.get("Settings_Title");
        let work = primary_monitor_geometry()?.work;
        let (work_l, work_t) = (work.left, work.top);
        let (work_w, work_h) = (work.right - work.left, work.bottom - work.top);
        let dpi = dpi_scale_for_hwnd(HWND::default());
        let win_w = ((500.0 * dpi).round() as i32).min(work_w);
        let win_h = ((660.0 * dpi).round() as i32).min(work_h);
        let x = work_l + (work_w - win_w) / 2;
        let y = work_t + (work_h - win_h) / 2;

        let hwnd = unsafe {
            let cls: Vec<u16> = "VerbaCoreSettingsWindow\0".encode_utf16().collect();
            let title: Vec<u16> = title_str.encode_utf16().chain(std::iter::once(0)).collect();
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(cls.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
                x,
                y,
                win_w,
                win_h,
                HWND::default(),
                None,
                cached_module_handle(),
                None,
            )
            .map_err(|e| format!("CreateWindowExW settings failed: {e}"))?
        };

        let dark = resolve_is_dark_theme(vm.selected_theme);
        apply_fluent_window_attributes(hwnd, dark);

        let inner = Rc::new(RefCell::new(SettingsWinState {
            hwnd,
            d2d,
            surface,
            vm,
            callbacks,
            tab: ActiveTab::Settings,
            scroll_y: 0.0,
            content_h: 0.0,
            focused_field: None,
            select_all: false,
            ime_comp: String::new(),
            open_menu: None,
            hits: Vec::new(),
            pending_entra_test: Arc::new(Mutex::new(None)),
        }));

        unsafe {
            let raw = Rc::into_raw(Rc::clone(&inner));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
        }

        Ok(Self { inner })
    }

    pub fn show(&self) {
        let mut st = self.inner.borrow_mut();
        st.vm.load_from_settings();
        st.vm.refresh_history();
        let dark = resolve_is_dark_theme(st.vm.selected_theme);
        apply_fluent_window_attributes(st.hwnd, dark);
        st.update_window_title();
        unsafe {
            if !IsWindowVisible(st.hwnd).as_bool() {
                let _ = ShowWindow(st.hwnd, SW_SHOW);
            } else {
                let _ = ShowWindow(st.hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(st.hwnd);
            let _ = InvalidateRect(st.hwnd, None, false);
        }
    }

    pub fn hide_and_trim_memory(&self) {
        let mut st = self.inner.borrow_mut();
        st.open_menu = None;
        st.focused_field = None;
        st.select_all = false;
        st.ime_comp.clear();
        unsafe {
            let _ = ShowWindow(st.hwnd, SW_HIDE);
        }
        // Release bitmap memory so closed SettingsWindow occupies 0 bytes of pixel buffers!
        st.surface.release_pixels();
    }

    pub fn destroy(&self) {
        let hwnd = {
            let mut st = self.inner.borrow_mut();
            let h = st.hwnd;
            st.hwnd = HWND::default();
            st.surface.release_pixels();
            h
        };
        if !hwnd.0.is_null() {
            unsafe {
                let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                if ptr != 0 {
                    let _ = Rc::from_raw(ptr as *const RefCell<SettingsWinState>);
                }
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}

/// Renders the Settings UI offscreen for automated regression testing (`--settings`),
/// returning the rendered `DibSurface` and every rendered label's horizontal bounds!
pub fn render_settings_offscreen(
    d2d: &D2dEngine,
    vm: &mut SettingsViewModel,
    width: i32,
    height: i32,
    dark: bool,
) -> Result<(DibSurface, Vec<LabelMetric>), String> {
    let mut surface = DibSurface::new(d2d)?;
    let mut hits = Vec::new();
    let mut metrics = Vec::new();
    let mut content_h = 0.0;
    paint_settings_frame(
        d2d,
        &mut surface,
        vm,
        ActiveTab::Settings,
        0.0,
        None,
        "",
        None,
        width,
        height,
        1.0,
        dark,
        &mut hits,
        &mut content_h,
        Some(&mut metrics),
    )?;
    Ok((surface, metrics))
}

#[allow(clippy::too_many_arguments)]
fn paint_settings_frame(
    d2d: &D2dEngine,
    surface: &mut DibSurface,
    vm: &SettingsViewModel,
    tab: ActiveTab,
    scroll_y: f32,
    focused_field: Option<EditField>,
    ime_comp: &str,
    open_menu: Option<&OpenMenu>,
    px_w: i32,
    px_h: i32,
    dpi: f32,
    dark: bool,
    hits: &mut Vec<(D2D_RECT_F, HitAction)>,
    out_content_h: &mut f32,
    mut label_metrics: Option<&mut Vec<LabelMetric>>,
) -> Result<(), String> {
    surface.begin_draw(px_w, px_h, dpi)?;
    hits.clear();

    let dip_w = (px_w as f32) / dpi;
    let dip_h = (px_h as f32) / dpi;
    let pal = FluentPalette::for_dark(dark);

    if let Ok(bg_b) = solid_brush(&surface.rt, pal.bg) {
        unsafe {
            surface
                .rt
                .FillRectangle(&rect_f(0.0, 0.0, dip_w, dip_h), &bg_b);
        }
    }

    // Top Tab Bar
    let tab_bar_h = 44.0;
    let tab_s_lbl = vm.loc.get("Settings_TabSettings");
    let tab_h_lbl = vm.loc.get("Settings_TabHistory");
    let (ts_w, _) = measure_text_size(
        d2d,
        tab_s_lbl,
        13.5,
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        200.0,
        false,
    );
    let (th_w, _) = measure_text_size(
        d2d,
        tab_h_lbl,
        13.5,
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        200.0,
        false,
    );

    let t1_rect = rect_f(16.0, 6.0, 16.0 + ts_w + 28.0, tab_bar_h - 4.0);
    let t2_rect = rect_f(
        t1_rect.right + 8.0,
        6.0,
        t1_rect.right + 8.0 + th_w + 28.0,
        tab_bar_h - 4.0,
    );

    for (t_rect, t_lbl, t_val) in [
        (t1_rect, tab_s_lbl, ActiveTab::Settings),
        (t2_rect, tab_h_lbl, ActiveTab::History),
    ] {
        let active = tab == t_val;
        if active {
            if let Ok(cb) = solid_brush(&surface.rt, pal.card_bg) {
                unsafe {
                    surface
                        .rt
                        .FillRoundedRectangle(&rounded_rect(t_rect, 6.0), &cb);
                }
            }
            if let Ok(ab) = solid_brush(&surface.rt, pal.accent) {
                let ind = rect_f(
                    t_rect.left + 12.0,
                    t_rect.bottom - 3.0,
                    t_rect.right - 12.0,
                    t_rect.bottom,
                );
                unsafe {
                    surface
                        .rt
                        .FillRoundedRectangle(&rounded_rect(ind, 1.5), &ab);
                }
            }
        }
        draw_text_simple(
            d2d,
            &surface.rt,
            t_lbl,
            rect_f(t_rect.left + 14.0, t_rect.top, t_rect.right, t_rect.bottom),
            13.5,
            if active {
                DWRITE_FONT_WEIGHT_SEMI_BOLD
            } else {
                DWRITE_FONT_WEIGHT_REGULAR
            },
            if active {
                pal.text_primary
            } else {
                pal.text_secondary
            },
            true,
            false,
        );
        hits.push((t_rect, HitAction::SwitchTab(t_val)));
    }

    let footer_h = if tab == ActiveTab::Settings {
        68.0
    } else {
        0.0
    };
    let body_top = tab_bar_h;
    let body_bottom = (dip_h - footer_h).max(body_top + 40.0);
    let body_rect = rect_f(0.0, body_top, dip_w, body_bottom);

    unsafe {
        surface.rt.PushAxisAlignedClip(
            &body_rect,
            windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE(0),
        );
    }

    let pad_x = 16.0;
    let card_l = pad_x;
    let card_r = (dip_w - pad_x).max(card_l + 120.0);
    let mut y = body_top + 8.0 - scroll_y;

    let mut record_label = |txt: &str, l: f32, r: f32| {
        if let Some(m) = label_metrics.as_deref_mut() {
            let (tw, _) = measure_text_size(
                d2d,
                txt,
                12.0,
                DWRITE_FONT_WEIGHT_REGULAR,
                (r - l).max(10.0),
                false,
            );
            m.push(LabelMetric {
                text: txt.to_string(),
                left: l,
                right: l + tw.min(r - l),
                view_width: dip_w,
            });
        }
    };

    if tab == ActiveTab::Settings {
        // Section: API Settings
        draw_section_header(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_ApiSection"),
            card_l,
            &mut y,
            pal,
        );

        draw_combo_card(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_ApiProvider"),
            &vm.selected_provider,
            None,
            card_l,
            card_r,
            &mut y,
            pal,
            DropdownKind::Provider,
            None,
            focused_field,
            ime_comp,
            hits,
            &mut record_label,
        );

        if vm.show_protocol() {
            let proto_lbl = match vm.protocol {
                InferenceProtocol::AnthropicMessages => "Anthropic Messages",
                _ => "OpenAI Chat Completions",
            };
            draw_combo_card(
                d2d,
                &surface.rt,
                vm.loc.get("Settings_ApiProtocol"),
                proto_lbl,
                None,
                card_l,
                card_r,
                &mut y,
                pal,
                DropdownKind::Protocol,
                None,
                focused_field,
                ime_comp,
                hits,
                &mut record_label,
            );
        }

        if vm.is_azure() {
            let auth_lbl = match vm.azure_auth_mode {
                AzureAuthMode::EntraServicePrincipal => vm.loc.get("Settings_AzureAuthEntraSp"),
                AzureAuthMode::EntraAzureCli => vm.loc.get("Settings_AzureAuthEntraCli"),
                _ => vm.loc.get("Settings_AzureAuthApiKey"),
            };
            draw_combo_card(
                d2d,
                &surface.rt,
                vm.loc.get("Settings_AzureAuthMode"),
                auth_lbl,
                vm.azure_auth_hint(),
                card_l,
                card_r,
                &mut y,
                pal,
                DropdownKind::AzureAuthMode,
                None,
                focused_field,
                ime_comp,
                hits,
                &mut record_label,
            );
        }

        if vm.uses_entra() {
            let tenant_hint = vm
                .uses_entra_cli()
                .then(|| vm.loc.get("Settings_AzureCliTenantHint"));
            draw_text_input_card(
                d2d,
                &surface.rt,
                vm.loc.get("Settings_AzureTenantId"),
                &vm.azure_tenant_id,
                "xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx",
                tenant_hint,
                EditField::AzureTenantId,
                focused_field,
                ime_comp,
                card_l,
                card_r,
                &mut y,
                pal,
                hits,
            );
            if vm.uses_entra_sp() {
                draw_text_input_card(
                    d2d,
                    &surface.rt,
                    vm.loc.get("Settings_AzureClientId"),
                    &vm.azure_client_id,
                    "xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx",
                    None,
                    EditField::AzureClientId,
                    focused_field,
                    ime_comp,
                    card_l,
                    card_r,
                    &mut y,
                    pal,
                    hits,
                );
                draw_secret_card(
                    d2d,
                    &surface.rt,
                    vm.loc.get("Settings_AzureClientSecret"),
                    &vm.azure_client_secret,
                    vm.show_client_secret,
                    vm.loc.get("Settings_AzureClientSecretPlaceholder"),
                    EditField::AzureClientSecret,
                    HitAction::ToggleShowClientSecret,
                    focused_field == Some(EditField::AzureClientSecret),
                    ime_comp,
                    card_l,
                    card_r,
                    &mut y,
                    pal,
                    hits,
                    &mut record_label,
                );
            }
            let test_left = if vm.entra_test_in_progress {
                vm.loc.get("Settings_EntraTesting")
            } else if vm.uses_entra_cli() {
                vm.loc.get("Settings_EntraCliTestLabel")
            } else {
                vm.loc.get("Settings_EntraTestLabel")
            };
            draw_action_row_card(
                d2d,
                &surface.rt,
                test_left,
                vm.loc.get("Settings_EntraTestButton"),
                HitAction::TestEntraAuth,
                card_l,
                card_r,
                &mut y,
                pal,
                hits,
            );
        } else {
            // API Key Card with eye toggle
            draw_secret_card(
                d2d,
                &surface.rt,
                "API Key",
                &vm.api_key,
                vm.show_api_key,
                if vm.is_azure() {
                    vm.loc.get("AzureKeyPlaceholder_True")
                } else {
                    vm.loc.get("AzureKeyPlaceholder_False")
                },
                EditField::ApiKey,
                HitAction::ToggleShowApiKey,
                focused_field == Some(EditField::ApiKey),
                ime_comp,
                card_l,
                card_r,
                &mut y,
                pal,
                hits,
                &mut record_label,
            );
        }

        // Editable Model + Catalog Dropdown Card
        let model_lbl = if vm.is_azure() {
            vm.loc.get("Settings_ModelAzure")
        } else {
            vm.loc.get("Settings_Model")
        };
        let model_hint = if vm.is_azure() {
            vm.loc.get("Settings_ModelAzureHint")
        } else {
            vm.loc.get("Settings_ModelHint")
        };
        draw_combo_card(
            d2d,
            &surface.rt,
            model_lbl,
            &vm.selected_model,
            Some(model_hint),
            card_l,
            card_r,
            &mut y,
            pal,
            DropdownKind::ModelCatalog,
            Some(EditField::Model),
            focused_field,
            ime_comp,
            hits,
            &mut record_label,
        );

        if vm.is_azure() {
            draw_text_input_card(
                d2d,
                &surface.rt,
                vm.loc.get("Settings_AzureEndpoint"),
                &vm.azure_endpoint,
                vm.azure_endpoint_placeholder(),
                None,
                EditField::AzureEndpoint,
                focused_field,
                ime_comp,
                card_l,
                card_r,
                &mut y,
                pal,
                hits,
            );
            if vm.is_legacy_azure() {
                draw_text_input_card(
                    d2d,
                    &surface.rt,
                    vm.loc.get("Settings_AzureApiVersion"),
                    &vm.azure_api_version,
                    "2024-10-21",
                    None,
                    EditField::AzureApiVersion,
                    focused_field,
                    ime_comp,
                    card_l,
                    card_r,
                    &mut y,
                    pal,
                    hits,
                );
            }
        }

        if vm.is_custom() {
            draw_text_input_card(
                d2d,
                &surface.rt,
                vm.loc.get("Settings_CustomEndpoint"),
                &vm.custom_endpoint,
                vm.loc.get("Settings_CustomEndpointPlaceholder"),
                Some(vm.loc.get("Settings_CustomEndpointHint")),
                EditField::CustomEndpoint,
                focused_field,
                ime_comp,
                card_l,
                card_r,
                &mut y,
                pal,
                hits,
            );
        }

        // Collapsible Advanced Request Options Card (zero clipping!)
        draw_advanced_options_card(
            d2d,
            &surface.rt,
            vm,
            focused_field,
            ime_comp,
            card_l,
            card_r,
            &mut y,
            pal,
            hits,
            &mut record_label,
        );

        // Section: Language Settings
        y += 8.0;
        draw_section_header(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_LanguageSection"),
            card_l,
            &mut y,
            pal,
        );
        draw_inline_combo_row_card(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_NativeLanguage"),
            Some(vm.loc.get("Settings_NativeLanguageHint")),
            &vm.native_language,
            DropdownKind::NativeLanguage,
            Some(EditField::NativeLanguage),
            focused_field,
            ime_comp,
            card_l,
            card_r,
            &mut y,
            pal,
            hits,
        );
        draw_inline_combo_row_card(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_ForeignLanguage"),
            Some(vm.loc.get("Settings_ForeignLanguageHint")),
            &vm.foreign_language,
            DropdownKind::ForeignLanguage,
            Some(EditField::ForeignLanguage),
            focused_field,
            ime_comp,
            card_l,
            card_r,
            &mut y,
            pal,
            hits,
        );

        // Section: Input Settings
        y += 8.0;
        draw_section_header(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_InputSection"),
            card_l,
            &mut y,
            pal,
        );
        draw_inline_combo_row_card(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_GlobalHotkey"),
            Some(vm.loc.get("Settings_GlobalHotkeyHint")),
            &vm.global_hotkey,
            DropdownKind::Size, // unused when only EditField
            Some(EditField::GlobalHotkey),
            focused_field,
            ime_comp,
            card_l,
            card_r,
            &mut y,
            pal,
            hits,
        );

        // Section: Appearance
        y += 8.0;
        draw_section_header(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_AppearanceSection"),
            card_l,
            &mut y,
            pal,
        );
        let theme_disp = match vm.selected_theme {
            ThemeMode::Light => "Light",
            ThemeMode::Dark => "Dark",
            _ => "System",
        };
        draw_inline_combo_row_card(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_Theme"),
            None,
            theme_disp,
            DropdownKind::Theme,
            None,
            focused_field,
            ime_comp,
            card_l,
            card_r,
            &mut y,
            pal,
            hits,
        );
        let ui_lang_disp = match vm.selected_ui_language {
            UiLanguage::English => "English",
            UiLanguage::Chinese => "中文",
            UiLanguage::Japanese => "日本語",
            _ => "한국어",
        };
        draw_inline_combo_row_card(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_UiLanguage"),
            Some(vm.loc.get("Settings_UiLanguageHint")),
            ui_lang_disp,
            DropdownKind::UiLanguage,
            None,
            focused_field,
            ime_comp,
            card_l,
            card_r,
            &mut y,
            pal,
            hits,
        );
        let pos_disp = vm.loc.position_label(vm.popup_position);
        draw_inline_combo_row_card(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_OverlayMonitor"),
            Some(vm.loc.get("Settings_OverlayMonitorHint")),
            vm.loc.monitor_label(vm.overlay_monitor),
            DropdownKind::Monitor,
            None,
            focused_field,
            ime_comp,
            card_l,
            card_r,
            &mut y,
            pal,
            hits,
        );
        draw_inline_combo_row_card(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_OverlayPosition"),
            Some(vm.loc.get("Settings_OverlayPositionHint")),
            pos_disp,
            DropdownKind::Position,
            None,
            focused_field,
            ime_comp,
            card_l,
            card_r,
            &mut y,
            pal,
            hits,
        );
        let size_disp = vm.loc.size_label(vm.overlay_size);
        draw_inline_combo_row_card(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_OverlaySize"),
            Some(vm.loc.get("Settings_OverlaySizeHint")),
            size_disp,
            DropdownKind::Size,
            None,
            focused_field,
            ime_comp,
            card_l,
            card_r,
            &mut y,
            pal,
            hits,
        );

        // Section: System
        y += 8.0;
        draw_section_header(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_SystemSection"),
            card_l,
            &mut y,
            pal,
        );
        draw_toggle_card(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_StartWithWindows"),
            Some(vm.loc.get("Settings_StartWithWindowsHint")),
            vm.start_with_windows,
            HitAction::ToggleStartWithWindows,
            card_l,
            card_r,
            &mut y,
            pal,
            hits,
        );

        // Section: Update
        y += 8.0;
        draw_section_header(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_UpdateSection"),
            card_l,
            &mut y,
            pal,
        );
        draw_toggle_card(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_AutoCheckUpdate"),
            Some(vm.loc.get("Settings_AutoCheckUpdateHint")),
            vm.auto_check_update,
            HitAction::ToggleAutoCheckUpdate,
            card_l,
            card_r,
            &mut y,
            pal,
            hits,
        );
        draw_action_row_card(
            d2d,
            &surface.rt,
            &format!(
                "{} {CURRENT_VERSION}",
                vm.loc.get("Settings_CurrentVersion")
            ),
            vm.loc.get("Settings_CheckUpdateButton"),
            HitAction::CheckUpdateNow,
            card_l,
            card_r,
            &mut y,
            pal,
            hits,
        );

        // Section: Cache
        y += 8.0;
        draw_section_header(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_CacheSection"),
            card_l,
            &mut y,
            pal,
        );
        draw_toggle_card(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_EnableCache"),
            Some(vm.loc.get("Settings_EnableCacheHint")),
            vm.enable_lookup_cache,
            HitAction::ToggleEnableCache,
            card_l,
            card_r,
            &mut y,
            pal,
            hits,
        );
        draw_number_row_card(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_CacheTtlDays"),
            vm.cache_ttl_days,
            EditField::CacheTtlDays,
            focused_field,
            card_l,
            card_r,
            &mut y,
            pal,
            hits,
        );
        draw_action_row_card(
            d2d,
            &surface.rt,
            &format!(
                "{} {}",
                vm.loc.get("Settings_CacheEntryCount"),
                vm.cache_entry_count
            ),
            vm.loc.get("Settings_ClearCache"),
            HitAction::ClearCache,
            card_l,
            card_r,
            &mut y,
            pal,
            hits,
        );
    } else {
        // History Tab
        let search_r = (card_r - 96.0).max(card_l + 80.0);
        let s_rect = rect_f(card_l, y, search_r, y + 36.0);
        draw_input_box(
            d2d,
            &surface.rt,
            s_rect,
            &vm.history_search,
            vm.loc.get("History_SearchPlaceholder"),
            focused_field == Some(EditField::HistorySearch),
            ime_comp,
            false,
            pal,
        );
        hits.push((s_rect, HitAction::FocusField(EditField::HistorySearch)));

        let clr_rect = rect_f(search_r + 8.0, y, card_r, y + 36.0);
        if let Ok(db) = solid_brush(&surface.rt, pal.danger) {
            unsafe {
                surface
                    .rt
                    .FillRoundedRectangle(&rounded_rect(clr_rect, 6.0), &db);
            }
        }
        draw_centered_button_text(
            d2d,
            &surface.rt,
            vm.loc.get("History_ClearAll"),
            clr_rect,
            12.0,
            pal.accent_text,
        );
        hits.push((clr_rect, HitAction::ClearHistory));
        y += 48.0;

        if vm.filtered_history.is_empty() {
            let empty_rect = rect_f(card_l, body_top + 120.0, card_r, body_top + 160.0);
            draw_centered_button_text(
                d2d,
                &surface.rt,
                vm.loc.get("History_Empty"),
                empty_rect,
                14.0,
                pal.text_hint,
            );
        } else {
            for item in &vm.filtered_history {
                let ch = 66.0;
                let crect = rect_f(card_l, y, card_r, y + ch);
                draw_card_frame(&surface.rt, crect, pal);
                draw_text_simple(
                    d2d,
                    &surface.rt,
                    &item.input,
                    rect_f(
                        crect.left + 12.0,
                        crect.top + 8.0,
                        crect.right - 12.0,
                        crect.top + 32.0,
                    ),
                    13.0,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    pal.text_primary,
                    true,
                    true,
                );
                let ts_str = item.timestamp.format("%Y-%m-%d %H:%M").to_string();
                draw_text_simple(
                    d2d,
                    &surface.rt,
                    &ts_str,
                    rect_f(
                        crect.left + 12.0,
                        crect.top + 36.0,
                        crect.right - 140.0,
                        crect.bottom - 6.0,
                    ),
                    11.0,
                    DWRITE_FONT_WEIGHT_REGULAR,
                    pal.text_hint,
                    true,
                    true,
                );

                let del_r = rect_f(
                    crect.right - 40.0,
                    crect.top + 34.0,
                    crect.right - 10.0,
                    crect.bottom - 6.0,
                );
                let req_r = rect_f(
                    del_r.left - 82.0,
                    crect.top + 34.0,
                    del_r.left - 6.0,
                    crect.bottom - 6.0,
                );

                draw_small_btn(d2d, &surface.rt, req_r, vm.loc.get("History_Requery"), pal);
                draw_small_btn(d2d, &surface.rt, del_r, "🗑", pal);

                hits.push((req_r, HitAction::RequeryHistory(item.input.clone())));
                hits.push((del_r, HitAction::DeleteHistory(item.id.clone())));
                y += ch + 6.0;
            }
        }
    }

    *out_content_h = (y + scroll_y - body_top + 16.0).max(0.0);

    unsafe {
        surface.rt.PopAxisAlignedClip();
    }

    // Sticky Footer Save Button (Settings Tab)
    if tab == ActiveTab::Settings {
        let foot_top = dip_h - footer_h;
        if let Ok(bg_b) = solid_brush(&surface.rt, pal.bg) {
            unsafe {
                surface
                    .rt
                    .FillRectangle(&rect_f(0.0, foot_top, dip_w, dip_h), &bg_b);
            }
        }
        if let Ok(div) = solid_brush(&surface.rt, pal.divider) {
            unsafe {
                surface.rt.DrawLine(
                    D2D_POINT_2F {
                        x: 0.0,
                        y: foot_top,
                    },
                    D2D_POINT_2F {
                        x: dip_w,
                        y: foot_top,
                    },
                    &div,
                    1.0,
                    None,
                );
            }
        }
        let save_rect = rect_f(card_l, foot_top + 10.0, card_r, foot_top + 46.0);
        if let Ok(ab) = solid_brush(&surface.rt, pal.accent) {
            unsafe {
                surface
                    .rt
                    .FillRoundedRectangle(&rounded_rect(save_rect, 6.0), &ab);
            }
        }
        draw_centered_button_text(
            d2d,
            &surface.rt,
            vm.loc.get("Settings_SaveButton"),
            save_rect,
            14.0,
            pal.accent_text,
        );
        hits.push((save_rect, HitAction::SaveSettings));

        if !vm.status_message.is_empty() {
            let color = if vm.status_is_error {
                pal.danger
            } else {
                argb_hex(0xFF2E_A043)
            };
            draw_centered_button_text(
                d2d,
                &surface.rt,
                &vm.status_message,
                rect_f(card_l, foot_top + 47.0, card_r, dip_h - 2.0),
                11.5,
                color,
            );
        }
    }

    // Open Dropdown Menu Popup Overlay
    if let Some(menu) = open_menu {
        if let Ok(shadow) = solid_brush(&surface.rt, argb_hex(0x5500_0000)) {
            let sr = rect_f(
                menu.rect.left - 2.0,
                menu.rect.top + 2.0,
                menu.rect.right + 2.0,
                menu.rect.bottom + 4.0,
            );
            unsafe {
                surface
                    .rt
                    .FillRoundedRectangle(&rounded_rect(sr, 8.0), &shadow);
            }
        }
        draw_card_frame(&surface.rt, menu.rect, pal);
        let item_h = 30.0;
        for (idx, item) in menu.items.iter().enumerate() {
            let iy = menu.rect.top + 4.0 + (idx as f32) * item_h;
            if iy + item_h > menu.rect.bottom {
                break;
            }
            draw_text_simple(
                d2d,
                &surface.rt,
                item,
                rect_f(
                    menu.rect.left + 12.0,
                    iy,
                    menu.rect.right - 8.0,
                    iy + item_h,
                ),
                12.5,
                DWRITE_FONT_WEIGHT_REGULAR,
                pal.text_primary,
                true,
                true,
            );
        }
    }

    surface.end_draw()
}

// ─── Card Drawing Building Blocks ────────────────────────────────────────────

fn draw_card_frame(
    rt: &windows::Win32::Graphics::Direct2D::ID2D1DCRenderTarget,
    rect: D2D_RECT_F,
    pal: FluentPalette,
) {
    if let Ok(bg) = solid_brush(rt, pal.card_bg) {
        unsafe {
            rt.FillRoundedRectangle(&rounded_rect(rect, 8.0), &bg);
        }
    }
    if let Ok(br) = solid_brush(rt, pal.card_border) {
        unsafe {
            rt.DrawRoundedRectangle(&rounded_rect(rect, 8.0), &br, 1.0, None);
        }
    }
}

fn draw_section_header(
    d2d: &D2dEngine,
    rt: &windows::Win32::Graphics::Direct2D::ID2D1DCRenderTarget,
    title: &str,
    x: f32,
    y: &mut f32,
    pal: FluentPalette,
) {
    draw_text_simple(
        d2d,
        rt,
        title,
        rect_f(x, *y, x + 400.0, *y + 24.0),
        15.5,
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        pal.text_primary,
        true,
        false,
    );
    *y += 30.0;
}

#[allow(clippy::too_many_arguments)]
fn draw_input_box(
    d2d: &D2dEngine,
    rt: &windows::Win32::Graphics::Direct2D::ID2D1DCRenderTarget,
    rect: D2D_RECT_F,
    value: &str,
    placeholder: &str,
    focused: bool,
    ime_comp: &str,
    masked: bool,
    pal: FluentPalette,
) {
    if let Ok(bg) = solid_brush(rt, pal.input_bg) {
        unsafe {
            rt.FillRoundedRectangle(&rounded_rect(rect, 5.0), &bg);
        }
    }
    let border_c = if focused {
        pal.input_focus
    } else {
        pal.input_border
    };
    if let Ok(br) = solid_brush(rt, border_c) {
        unsafe {
            rt.DrawRoundedRectangle(
                &rounded_rect(rect, 5.0),
                &br,
                if focused { 1.5 } else { 1.0 },
                None,
            );
        }
    }
    let display = if value.is_empty() && (!focused || ime_comp.is_empty()) {
        placeholder.to_string()
    } else if masked {
        "•".repeat(value.chars().count())
    } else if focused && !ime_comp.is_empty() {
        format!("{value}{ime_comp}")
    } else {
        value.to_string()
    };
    let color = if value.is_empty() && (!focused || ime_comp.is_empty()) {
        pal.text_hint
    } else {
        pal.text_primary
    };
    let drawn = draw_text_simple(
        d2d,
        rt,
        &display,
        rect_f(rect.left + 10.0, rect.top, rect.right - 10.0, rect.bottom),
        13.0,
        DWRITE_FONT_WEIGHT_REGULAR,
        color,
        true,
        true,
    );
    if focused {
        let cx = (rect.left
            + 10.0
            + if value.is_empty() && ime_comp.is_empty() {
                0.0
            } else {
                drawn
            })
        .min(rect.right - 8.0);
        if let Ok(cb) = solid_brush(rt, pal.input_focus) {
            unsafe {
                rt.FillRectangle(
                    &rect_f(cx, rect.top + 7.0, cx + 1.5, rect.bottom - 7.0),
                    &cb,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_combo_card<F: FnMut(&str, f32, f32)>(
    d2d: &D2dEngine,
    rt: &windows::Win32::Graphics::Direct2D::ID2D1DCRenderTarget,
    label: &str,
    value: &str,
    hint: Option<&str>,
    card_l: f32,
    card_r: f32,
    y: &mut f32,
    pal: FluentPalette,
    kind: DropdownKind,
    editable: Option<EditField>,
    focused_field: Option<EditField>,
    ime_comp: &str,
    hits: &mut Vec<(D2D_RECT_F, HitAction)>,
    record_label: &mut F,
) {
    let ch = if hint.is_some() { 86.0 } else { 70.0 };
    let crect = rect_f(card_l, *y, card_r, *y + ch);
    draw_card_frame(rt, crect, pal);

    record_label(label, crect.left + 12.0, crect.right - 12.0);
    draw_text_simple(
        d2d,
        rt,
        label,
        rect_f(
            crect.left + 12.0,
            crect.top + 8.0,
            crect.right - 12.0,
            crect.top + 26.0,
        ),
        12.0,
        DWRITE_FONT_WEIGHT_REGULAR,
        pal.text_secondary,
        true,
        true,
    );

    let box_r = rect_f(
        crect.left + 12.0,
        crect.top + 30.0,
        crect.right - 12.0,
        crect.top + 62.0,
    );
    let is_focused = editable.is_some() && editable == focused_field;
    draw_input_box(d2d, rt, box_r, value, "", is_focused, ime_comp, false, pal);

    let chev_r = rect_f(box_r.right - 30.0, box_r.top, box_r.right, box_r.bottom);
    draw_centered_button_text(d2d, rt, "▾", chev_r, 12.0, pal.text_secondary);

    if let Some(field) = editable {
        hits.push((
            rect_f(box_r.left, box_r.top, chev_r.left, box_r.bottom),
            HitAction::FocusField(field),
        ));
        hits.push((
            chev_r,
            HitAction::OpenDropdown {
                anchor: box_r,
                kind,
            },
        ));
    } else {
        hits.push((
            box_r,
            HitAction::OpenDropdown {
                anchor: box_r,
                kind,
            },
        ));
    }

    if let Some(h) = hint {
        draw_text_simple(
            d2d,
            rt,
            h,
            rect_f(
                crect.left + 12.0,
                crect.top + 64.0,
                crect.right - 12.0,
                crect.bottom - 4.0,
            ),
            10.5,
            DWRITE_FONT_WEIGHT_REGULAR,
            pal.text_hint,
            true,
            true,
        );
    }

    *y += ch + 8.0;
}

#[allow(clippy::too_many_arguments)]
fn draw_secret_card<F: FnMut(&str, f32, f32)>(
    d2d: &D2dEngine,
    rt: &windows::Win32::Graphics::Direct2D::ID2D1DCRenderTarget,
    label: &str,
    value: &str,
    show_secret: bool,
    placeholder: &str,
    field: EditField,
    toggle_action: HitAction,
    focused: bool,
    ime_comp: &str,
    card_l: f32,
    card_r: f32,
    y: &mut f32,
    pal: FluentPalette,
    hits: &mut Vec<(D2D_RECT_F, HitAction)>,
    record_label: &mut F,
) {
    let ch = 70.0;
    let crect = rect_f(card_l, *y, card_r, *y + ch);
    draw_card_frame(rt, crect, pal);

    record_label(label, crect.left + 12.0, crect.right - 12.0);
    draw_text_simple(
        d2d,
        rt,
        label,
        rect_f(
            crect.left + 12.0,
            crect.top + 8.0,
            crect.right - 12.0,
            crect.top + 26.0,
        ),
        12.0,
        DWRITE_FONT_WEIGHT_REGULAR,
        pal.text_secondary,
        true,
        true,
    );

    let box_r = rect_f(
        crect.left + 12.0,
        crect.top + 30.0,
        crect.right - 12.0,
        crect.top + 62.0,
    );
    draw_input_box(
        d2d,
        rt,
        box_r,
        value,
        placeholder,
        focused,
        ime_comp,
        !show_secret,
        pal,
    );
    let eye_r = rect_f(box_r.right - 34.0, box_r.top, box_r.right, box_r.bottom);
    draw_centered_button_text(
        d2d,
        rt,
        if show_secret { "🙈" } else { "👁" },
        eye_r,
        12.0,
        pal.text_secondary,
    );

    hits.push((
        rect_f(box_r.left, box_r.top, eye_r.left, box_r.bottom),
        HitAction::FocusField(field),
    ));
    hits.push((eye_r, toggle_action));
    *y += ch + 8.0;
}

#[allow(clippy::too_many_arguments)]
fn draw_text_input_card(
    d2d: &D2dEngine,
    rt: &windows::Win32::Graphics::Direct2D::ID2D1DCRenderTarget,
    label: &str,
    value: &str,
    placeholder: &str,
    hint: Option<&str>,
    field: EditField,
    focused_field: Option<EditField>,
    ime_comp: &str,
    card_l: f32,
    card_r: f32,
    y: &mut f32,
    pal: FluentPalette,
    hits: &mut Vec<(D2D_RECT_F, HitAction)>,
) {
    let ch = if hint.is_some() { 86.0 } else { 70.0 };
    let crect = rect_f(card_l, *y, card_r, *y + ch);
    draw_card_frame(rt, crect, pal);

    draw_text_simple(
        d2d,
        rt,
        label,
        rect_f(
            crect.left + 12.0,
            crect.top + 8.0,
            crect.right - 12.0,
            crect.top + 26.0,
        ),
        12.0,
        DWRITE_FONT_WEIGHT_REGULAR,
        pal.text_secondary,
        true,
        true,
    );

    let box_r = rect_f(
        crect.left + 12.0,
        crect.top + 30.0,
        crect.right - 12.0,
        crect.top + 62.0,
    );
    draw_input_box(
        d2d,
        rt,
        box_r,
        value,
        placeholder,
        focused_field == Some(field),
        ime_comp,
        false,
        pal,
    );
    hits.push((box_r, HitAction::FocusField(field)));

    if let Some(h) = hint {
        draw_text_simple(
            d2d,
            rt,
            h,
            rect_f(
                crect.left + 12.0,
                crect.top + 64.0,
                crect.right - 12.0,
                crect.bottom - 4.0,
            ),
            10.5,
            DWRITE_FONT_WEIGHT_REGULAR,
            pal.text_hint,
            true,
            true,
        );
    }

    *y += ch + 8.0;
}

#[allow(clippy::too_many_arguments)]
fn draw_advanced_options_card<F: FnMut(&str, f32, f32)>(
    d2d: &D2dEngine,
    rt: &windows::Win32::Graphics::Direct2D::ID2D1DCRenderTarget,
    vm: &SettingsViewModel,
    focused_field: Option<EditField>,
    ime_comp: &str,
    card_l: f32,
    card_r: f32,
    y: &mut f32,
    pal: FluentPalette,
    hits: &mut Vec<(D2D_RECT_F, HitAction)>,
    record_label: &mut F,
) {
    let mut rows = 0usize;
    if vm.advanced_expanded {
        if !vm.is_messages() {
            rows += 2; // InstructionRole + TokenParameter
        }
        if vm.show_token_limit() {
            rows += 1;
        }
        rows += 1; // ReasoningMode
        if vm.show_reasoning_effort() {
            rows += 1;
        }
        if vm.show_thinking_budget() {
            rows += 1;
        }
    }
    let header_h = 44.0;
    let body_h = if vm.advanced_expanded {
        (rows as f32) * 62.0 + 10.0
    } else {
        0.0
    };
    let crect = rect_f(card_l, *y, card_r, *y + header_h + body_h);
    draw_card_frame(rt, crect, pal);

    let hdr_lbl = vm.loc.get("Settings_RequestOptions");
    record_label(hdr_lbl, crect.left + 12.0, crect.right - 36.0);
    draw_text_simple(
        d2d,
        rt,
        hdr_lbl,
        rect_f(
            crect.left + 12.0,
            crect.top,
            crect.right - 36.0,
            crect.top + header_h,
        ),
        13.0,
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        pal.text_primary,
        true,
        true,
    );
    draw_centered_button_text(
        d2d,
        rt,
        if vm.advanced_expanded { "▴" } else { "▾" },
        rect_f(
            crect.right - 36.0,
            crect.top,
            crect.right,
            crect.top + header_h,
        ),
        13.0,
        pal.text_secondary,
    );
    hits.push((
        rect_f(crect.left, crect.top, crect.right, crect.top + header_h),
        HitAction::ToggleAdvanced,
    ));

    if vm.advanced_expanded {
        let mut ry = crect.top + header_h + 4.0;
        let rl = crect.left + 12.0;
        let rr = crect.right - 12.0;

        if !vm.is_messages() {
            let role_lbl = vm.loc.get("Settings_InstructionRole");
            let role_val = match vm.selected_instruction_role {
                InstructionRole::Developer => "developer",
                InstructionRole::User => "user",
                _ => "system",
            };
            draw_sub_combo(
                d2d,
                rt,
                role_lbl,
                role_val,
                DropdownKind::InstructionRole,
                rl,
                rr,
                &mut ry,
                pal,
                hits,
                record_label,
            );

            let tp_lbl = vm.loc.get("Settings_TokenParameter");
            let tp_val = match vm.token_limit_parameter {
                OutputTokenParameter::MaxCompletionTokens => "max_completion_tokens",
                OutputTokenParameter::MaxTokens => "max_tokens",
                _ => vm.loc.get("Settings_ModelDefaults"),
            };
            draw_sub_combo(
                d2d,
                rt,
                tp_lbl,
                tp_val,
                DropdownKind::TokenParameter,
                rl,
                rr,
                &mut ry,
                pal,
                hits,
                record_label,
            );
        }

        if vm.show_token_limit() {
            let ml_lbl = vm.loc.get("Settings_MaxOutputTokens");
            draw_sub_number(
                d2d,
                rt,
                ml_lbl,
                vm.max_output_tokens,
                EditField::MaxOutputTokens,
                focused_field,
                ime_comp,
                rl,
                rr,
                &mut ry,
                pal,
                hits,
                record_label,
            );
        }

        let rm_lbl = vm.loc.get("Settings_ReasoningMode");
        let rm_modes = vm.available_reasoning_modes();
        let rm_val = rm_modes
            .iter()
            .find(|(m, _)| *m == vm.selected_reasoning_mode)
            .map(|(_, s)| s.as_str())
            .unwrap_or_else(|| vm.loc.get("Settings_ModelDefaults"));
        draw_sub_combo(
            d2d,
            rt,
            rm_lbl,
            rm_val,
            DropdownKind::ReasoningMode,
            rl,
            rr,
            &mut ry,
            pal,
            hits,
            record_label,
        );

        if vm.show_reasoning_effort() {
            let re_lbl = vm.loc.get("Settings_ReasoningEffort");
            let re_val = if vm.reasoning_effort == "default" {
                vm.loc.get("Settings_ModelDefaults")
            } else {
                vm.reasoning_effort.as_str()
            };
            draw_sub_combo(
                d2d,
                rt,
                re_lbl,
                re_val,
                DropdownKind::ReasoningEffort,
                rl,
                rr,
                &mut ry,
                pal,
                hits,
                record_label,
            );
        }

        if vm.show_thinking_budget() {
            let tb_lbl = vm.loc.get("Settings_ThinkingBudget");
            draw_sub_number(
                d2d,
                rt,
                tb_lbl,
                vm.thinking_budget_tokens,
                EditField::ThinkingBudgetTokens,
                focused_field,
                ime_comp,
                rl,
                rr,
                &mut ry,
                pal,
                hits,
                record_label,
            );
        }
    }

    *y += header_h + body_h + 8.0;
}

#[allow(clippy::too_many_arguments)]
fn draw_sub_combo<F: FnMut(&str, f32, f32)>(
    d2d: &D2dEngine,
    rt: &windows::Win32::Graphics::Direct2D::ID2D1DCRenderTarget,
    label: &str,
    value: &str,
    kind: DropdownKind,
    l: f32,
    r: f32,
    y: &mut f32,
    pal: FluentPalette,
    hits: &mut Vec<(D2D_RECT_F, HitAction)>,
    record_label: &mut F,
) {
    record_label(label, l, r);
    draw_text_simple(
        d2d,
        rt,
        label,
        rect_f(l, *y, r, *y + 20.0),
        12.0,
        DWRITE_FONT_WEIGHT_REGULAR,
        pal.text_secondary,
        true,
        true,
    );
    let box_r = rect_f(l, *y + 22.0, r, *y + 54.0);
    draw_input_box(d2d, rt, box_r, value, "", false, "", false, pal);
    draw_centered_button_text(
        d2d,
        rt,
        "▾",
        rect_f(box_r.right - 30.0, box_r.top, box_r.right, box_r.bottom),
        12.0,
        pal.text_secondary,
    );
    hits.push((
        box_r,
        HitAction::OpenDropdown {
            anchor: box_r,
            kind,
        },
    ));
    *y += 62.0;
}

#[allow(clippy::too_many_arguments)]
fn draw_sub_number<F: FnMut(&str, f32, f32)>(
    d2d: &D2dEngine,
    rt: &windows::Win32::Graphics::Direct2D::ID2D1DCRenderTarget,
    label: &str,
    val: i32,
    field: EditField,
    focused_field: Option<EditField>,
    ime_comp: &str,
    l: f32,
    r: f32,
    y: &mut f32,
    pal: FluentPalette,
    hits: &mut Vec<(D2D_RECT_F, HitAction)>,
    record_label: &mut F,
) {
    record_label(label, l, r);
    draw_text_simple(
        d2d,
        rt,
        label,
        rect_f(l, *y, r, *y + 20.0),
        12.0,
        DWRITE_FONT_WEIGHT_REGULAR,
        pal.text_secondary,
        true,
        true,
    );
    let box_r = rect_f(l, *y + 22.0, r, *y + 54.0);
    let val_str = val.to_string();
    draw_input_box(
        d2d,
        rt,
        box_r,
        &val_str,
        "",
        focused_field == Some(field),
        ime_comp,
        false,
        pal,
    );
    let up_r = rect_f(
        box_r.right - 56.0,
        box_r.top,
        box_r.right - 28.0,
        box_r.bottom,
    );
    let dn_r = rect_f(box_r.right - 28.0, box_r.top, box_r.right, box_r.bottom);
    draw_centered_button_text(d2d, rt, "▴", up_r, 11.0, pal.text_secondary);
    draw_centered_button_text(d2d, rt, "▾", dn_r, 11.0, pal.text_secondary);
    hits.push((
        rect_f(box_r.left, box_r.top, up_r.left, box_r.bottom),
        HitAction::FocusField(field),
    ));
    let step = if matches!(
        field,
        EditField::MaxOutputTokens | EditField::ThinkingBudgetTokens
    ) {
        512
    } else {
        1
    };
    hits.push((up_r, HitAction::StepNumber { field, delta: step }));
    hits.push((
        dn_r,
        HitAction::StepNumber {
            field,
            delta: -step,
        },
    ));
    *y += 62.0;
}

#[allow(clippy::too_many_arguments)]
fn draw_inline_combo_row_card(
    d2d: &D2dEngine,
    rt: &windows::Win32::Graphics::Direct2D::ID2D1DCRenderTarget,
    label: &str,
    hint: Option<&str>,
    value: &str,
    kind: DropdownKind,
    editable: Option<EditField>,
    focused_field: Option<EditField>,
    ime_comp: &str,
    card_l: f32,
    card_r: f32,
    y: &mut f32,
    pal: FluentPalette,
    hits: &mut Vec<(D2D_RECT_F, HitAction)>,
) {
    let ch = if hint.is_some() { 58.0 } else { 48.0 };
    let crect = rect_f(card_l, *y, card_r, *y + ch);
    draw_card_frame(rt, crect, pal);

    let box_w = 142.0;
    let box_r = rect_f(
        crect.right - 12.0 - box_w,
        crect.top + (ch - 32.0) * 0.5,
        crect.right - 12.0,
        crect.top + (ch + 32.0) * 0.5,
    );

    let txt_r = box_r.left - 10.0;
    if let Some(h) = hint {
        draw_text_simple(
            d2d,
            rt,
            label,
            rect_f(crect.left + 12.0, crect.top + 8.0, txt_r, crect.top + 28.0),
            13.0,
            DWRITE_FONT_WEIGHT_REGULAR,
            pal.text_primary,
            true,
            true,
        );
        draw_text_simple(
            d2d,
            rt,
            h,
            rect_f(
                crect.left + 12.0,
                crect.top + 30.0,
                txt_r,
                crect.bottom - 6.0,
            ),
            10.5,
            DWRITE_FONT_WEIGHT_REGULAR,
            pal.text_hint,
            true,
            true,
        );
    } else {
        draw_text_simple(
            d2d,
            rt,
            label,
            rect_f(crect.left + 12.0, crect.top, txt_r, crect.bottom),
            13.0,
            DWRITE_FONT_WEIGHT_REGULAR,
            pal.text_primary,
            true,
            true,
        );
    }

    let is_focused = editable.is_some() && editable == focused_field;
    draw_input_box(d2d, rt, box_r, value, "", is_focused, ime_comp, false, pal);

    let has_dropdown = !matches!(editable, Some(EditField::GlobalHotkey));
    if has_dropdown {
        let chev = rect_f(box_r.right - 26.0, box_r.top, box_r.right, box_r.bottom);
        draw_centered_button_text(d2d, rt, "▾", chev, 11.5, pal.text_secondary);
        if let Some(field) = editable {
            hits.push((
                rect_f(box_r.left, box_r.top, chev.left, box_r.bottom),
                HitAction::FocusField(field),
            ));
            hits.push((
                chev,
                HitAction::OpenDropdown {
                    anchor: box_r,
                    kind,
                },
            ));
        } else {
            hits.push((
                box_r,
                HitAction::OpenDropdown {
                    anchor: box_r,
                    kind,
                },
            ));
        }
    } else if let Some(field) = editable {
        hits.push((box_r, HitAction::FocusField(field)));
    }

    *y += ch + 8.0;
}

#[allow(clippy::too_many_arguments)]
fn draw_toggle_card(
    d2d: &D2dEngine,
    rt: &windows::Win32::Graphics::Direct2D::ID2D1DCRenderTarget,
    label: &str,
    hint: Option<&str>,
    checked: bool,
    action: HitAction,
    card_l: f32,
    card_r: f32,
    y: &mut f32,
    pal: FluentPalette,
    hits: &mut Vec<(D2D_RECT_F, HitAction)>,
) {
    let ch = if hint.is_some() { 58.0 } else { 48.0 };
    let crect = rect_f(card_l, *y, card_r, *y + ch);
    draw_card_frame(rt, crect, pal);

    let sw_w = 42.0;
    let sw_h = 22.0;
    let sw_r = rect_f(
        crect.right - 14.0 - sw_w,
        crect.top + (ch - sw_h) * 0.5,
        crect.right - 14.0,
        crect.top + (ch + sw_h) * 0.5,
    );
    let txt_r = sw_r.left - 12.0;

    if let Some(h) = hint {
        draw_text_simple(
            d2d,
            rt,
            label,
            rect_f(crect.left + 12.0, crect.top + 8.0, txt_r, crect.top + 28.0),
            13.0,
            DWRITE_FONT_WEIGHT_REGULAR,
            pal.text_primary,
            true,
            true,
        );
        draw_text_simple(
            d2d,
            rt,
            h,
            rect_f(
                crect.left + 12.0,
                crect.top + 30.0,
                txt_r,
                crect.bottom - 6.0,
            ),
            10.5,
            DWRITE_FONT_WEIGHT_REGULAR,
            pal.text_hint,
            true,
            true,
        );
    } else {
        draw_text_simple(
            d2d,
            rt,
            label,
            rect_f(crect.left + 12.0, crect.top, txt_r, crect.bottom),
            13.0,
            DWRITE_FONT_WEIGHT_REGULAR,
            pal.text_primary,
            true,
            true,
        );
    }

    if checked {
        if let Ok(ab) = solid_brush(rt, pal.accent) {
            unsafe {
                rt.FillRoundedRectangle(&rounded_rect(sw_r, 11.0), &ab);
            }
        }
    } else if let Ok(bb) = solid_brush(rt, pal.input_border) {
        unsafe {
            rt.DrawRoundedRectangle(&rounded_rect(sw_r, 11.0), &bb, 1.2, None);
        }
    }
    let knob_x = if checked {
        sw_r.right - 11.0
    } else {
        sw_r.left + 11.0
    };
    let knob_c = if checked {
        pal.accent_text
    } else {
        pal.text_secondary
    };
    if let Ok(kb) = solid_brush(rt, knob_c) {
        unsafe {
            rt.FillEllipse(
                &windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: knob_x,
                        y: (sw_r.top + sw_r.bottom) * 0.5,
                    },
                    radiusX: 7.0,
                    radiusY: 7.0,
                },
                &kb,
            );
        }
    }

    hits.push((sw_r, action));
    *y += ch + 8.0;
}

#[allow(clippy::too_many_arguments)]
fn draw_number_row_card(
    d2d: &D2dEngine,
    rt: &windows::Win32::Graphics::Direct2D::ID2D1DCRenderTarget,
    label: &str,
    val: i32,
    field: EditField,
    focused_field: Option<EditField>,
    card_l: f32,
    card_r: f32,
    y: &mut f32,
    pal: FluentPalette,
    hits: &mut Vec<(D2D_RECT_F, HitAction)>,
) {
    let ch = 48.0;
    let crect = rect_f(card_l, *y, card_r, *y + ch);
    draw_card_frame(rt, crect, pal);

    let box_r = rect_f(
        crect.right - 132.0,
        crect.top + 8.0,
        crect.right - 12.0,
        crect.bottom - 8.0,
    );
    draw_text_simple(
        d2d,
        rt,
        label,
        rect_f(
            crect.left + 12.0,
            crect.top,
            box_r.left - 10.0,
            crect.bottom,
        ),
        13.0,
        DWRITE_FONT_WEIGHT_REGULAR,
        pal.text_primary,
        true,
        true,
    );
    draw_input_box(
        d2d,
        rt,
        box_r,
        &val.to_string(),
        "",
        focused_field == Some(field),
        "",
        false,
        pal,
    );
    let up_r = rect_f(
        box_r.right - 48.0,
        box_r.top,
        box_r.right - 24.0,
        box_r.bottom,
    );
    let dn_r = rect_f(box_r.right - 24.0, box_r.top, box_r.right, box_r.bottom);
    draw_centered_button_text(d2d, rt, "▴", up_r, 11.0, pal.text_secondary);
    draw_centered_button_text(d2d, rt, "▾", dn_r, 11.0, pal.text_secondary);
    hits.push((
        rect_f(box_r.left, box_r.top, up_r.left, box_r.bottom),
        HitAction::FocusField(field),
    ));
    hits.push((up_r, HitAction::StepNumber { field, delta: 1 }));
    hits.push((dn_r, HitAction::StepNumber { field, delta: -1 }));
    *y += ch + 8.0;
}

#[allow(clippy::too_many_arguments)]
fn draw_action_row_card(
    d2d: &D2dEngine,
    rt: &windows::Win32::Graphics::Direct2D::ID2D1DCRenderTarget,
    left_text: &str,
    btn_text: &str,
    action: HitAction,
    card_l: f32,
    card_r: f32,
    y: &mut f32,
    pal: FluentPalette,
    hits: &mut Vec<(D2D_RECT_F, HitAction)>,
) {
    let ch = 48.0;
    let crect = rect_f(card_l, *y, card_r, *y + ch);
    draw_card_frame(rt, crect, pal);

    let (bw, _) = measure_text_size(
        d2d,
        btn_text,
        12.0,
        DWRITE_FONT_WEIGHT_REGULAR,
        200.0,
        false,
    );
    let btn_w = (bw + 24.0).max(88.0);
    let btn_r = rect_f(
        crect.right - 12.0 - btn_w,
        crect.top + 9.0,
        crect.right - 12.0,
        crect.bottom - 9.0,
    );
    draw_text_simple(
        d2d,
        rt,
        left_text,
        rect_f(
            crect.left + 12.0,
            crect.top,
            btn_r.left - 10.0,
            crect.bottom,
        ),
        12.5,
        DWRITE_FONT_WEIGHT_REGULAR,
        pal.text_secondary,
        true,
        true,
    );
    draw_small_btn(d2d, rt, btn_r, btn_text, pal);
    hits.push((btn_r, action));
    *y += ch + 8.0;
}

fn draw_small_btn(
    d2d: &D2dEngine,
    rt: &windows::Win32::Graphics::Direct2D::ID2D1DCRenderTarget,
    rect: D2D_RECT_F,
    text: &str,
    pal: FluentPalette,
) {
    if let Ok(bg) = solid_brush(rt, pal.input_bg) {
        unsafe {
            rt.FillRoundedRectangle(&rounded_rect(rect, 5.0), &bg);
        }
    }
    if let Ok(br) = solid_brush(rt, pal.input_border) {
        unsafe {
            rt.DrawRoundedRectangle(&rounded_rect(rect, 5.0), &br, 1.0, None);
        }
    }
    draw_centered_button_text(d2d, rt, text, rect, 12.0, pal.text_primary);
}

fn draw_centered_button_text(
    d2d: &D2dEngine,
    rt: &windows::Win32::Graphics::Direct2D::ID2D1DCRenderTarget,
    text: &str,
    rect: D2D_RECT_F,
    size: f32,
    color: D2D1_COLOR_F,
) {
    let w = (rect.right - rect.left).max(4.0);
    let (tw, _) = measure_text_size(d2d, text, size, DWRITE_FONT_WEIGHT_SEMI_BOLD, w, false);
    let sx = rect.left + ((w - tw).max(0.0)) * 0.5;
    draw_text_simple(
        d2d,
        rt,
        text,
        rect_f(sx, rect.top, rect.right, rect.bottom),
        size,
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        color,
        true,
        true,
    );
}

// ─── SettingsWindow Win32 Interaction & Event Dispatch ───────────────────────

impl SettingsWinState {
    fn update_window_title(&self) {
        if self.hwnd.0.is_null() {
            return;
        }
        let title = self.vm.loc.get("Settings_Title");
        let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let _ = SetWindowTextW(self.hwnd, PCWSTR(wide.as_ptr()));
        }
    }

    fn invalidate(&self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(self.hwnd, None, false);
            }
        }
    }

    fn on_paint(&mut self) {
        let mut ps = PAINTSTRUCT::default();
        unsafe {
            let hdc = BeginPaint(self.hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(self.hwnd, &mut rc);
            let w = (rc.right - rc.left).max(1);
            let h = (rc.bottom - rc.top).max(1);
            let dpi = dpi_scale_for_hwnd(self.hwnd);
            let dark = resolve_is_dark_theme(self.vm.selected_theme);

            if paint_settings_frame(
                &self.d2d,
                &mut self.surface,
                &self.vm,
                self.tab,
                self.scroll_y,
                self.focused_field,
                &self.ime_comp,
                self.open_menu.as_ref(),
                w,
                h,
                dpi,
                dark,
                &mut self.hits,
                &mut self.content_h,
                None,
            )
            .is_ok()
            {
                self.surface.blit_to_hdc(hdc);
            }
            let _ = EndPaint(self.hwnd, &ps);
        }
    }

    fn on_click(&mut self, px_x: i32, px_y: i32) {
        let dpi = dpi_scale_for_hwnd(self.hwnd);
        let x = (px_x as f32) / dpi;
        let y = (px_y as f32) / dpi;

        if let Some(menu) = self.open_menu.take() {
            if point_in_rect(x, y, menu.rect) {
                let idx = ((y - menu.rect.top - 4.0) / 30.0).floor() as isize;
                if idx >= 0 && (idx as usize) < menu.items.len() {
                    self.apply_dropdown_choice(menu.kind, idx as usize, &menu.items[idx as usize]);
                }
            }
            self.invalidate();
            return;
        }

        let matched = self
            .hits
            .iter()
            .rev()
            .find(|(r, _)| point_in_rect(x, y, *r))
            .map(|(_, a)| a.clone());

        self.focused_field = None;
        self.select_all = false;
        self.ime_comp.clear();

        if let Some(action) = matched {
            match action {
                HitAction::SwitchTab(t) => {
                    self.tab = t;
                    self.scroll_y = 0.0;
                    if t == ActiveTab::History {
                        self.vm.refresh_history();
                    }
                }
                HitAction::FocusField(f) => {
                    self.focused_field = Some(f);
                }
                HitAction::ToggleShowApiKey => {
                    self.vm.show_api_key = !self.vm.show_api_key;
                }
                HitAction::ToggleShowClientSecret => {
                    self.vm.show_client_secret = !self.vm.show_client_secret;
                }
                HitAction::TestEntraAuth => {
                    self.start_entra_auth_test();
                }
                HitAction::ToggleAdvanced => {
                    self.vm.advanced_expanded = !self.vm.advanced_expanded;
                }
                HitAction::OpenDropdown { anchor, kind } => {
                    let items = self.dropdown_items(kind);
                    if !items.is_empty() {
                        let menu_h = (items.len() as f32 * 30.0 + 8.0).min(260.0);
                        let mut top = anchor.bottom + 2.0;
                        let mut rc = RECT::default();
                        unsafe {
                            let _ = GetClientRect(self.hwnd, &mut rc);
                        }
                        let dip_h = (rc.bottom - rc.top) as f32 / dpi;
                        if top + menu_h > dip_h - 8.0 {
                            top = (anchor.top - menu_h - 2.0).max(8.0);
                        }
                        self.open_menu = Some(OpenMenu {
                            rect: rect_f(anchor.left, top, anchor.right, top + menu_h),
                            kind,
                            items,
                        });
                    }
                }
                HitAction::StepNumber { field, delta } => match field {
                    EditField::MaxOutputTokens => {
                        self.vm.max_output_tokens =
                            (self.vm.max_output_tokens + delta).clamp(1, 1_048_576);
                    }
                    EditField::ThinkingBudgetTokens => {
                        self.vm.thinking_budget_tokens =
                            (self.vm.thinking_budget_tokens + delta).clamp(1024, 1_048_575);
                    }
                    EditField::CacheTtlDays => {
                        self.vm.cache_ttl_days = (self.vm.cache_ttl_days + delta).clamp(1, 365);
                    }
                    _ => {}
                },
                HitAction::ToggleStartWithWindows => {
                    self.vm.start_with_windows = !self.vm.start_with_windows;
                }
                HitAction::ToggleAutoCheckUpdate => {
                    self.vm.auto_check_update = !self.vm.auto_check_update;
                }
                HitAction::CheckUpdateNow => {
                    (self.callbacks.on_check_update)();
                }
                HitAction::ToggleEnableCache => {
                    self.vm.enable_lookup_cache = !self.vm.enable_lookup_cache;
                }
                HitAction::ClearCache => {
                    let _ = self.vm.cache.clear();
                    self.vm.cache_entry_count = self.vm.cache.count();
                }
                HitAction::SaveSettings => {
                    if self.vm.save_settings().is_ok() {
                        let s = self.vm.settings.get();
                        let dark = resolve_is_dark_theme(s.theme);
                        apply_fluent_window_attributes(self.hwnd, dark);
                        self.update_window_title();
                        (self.callbacks.on_saved)(&s);
                    }
                }
                HitAction::ClearHistory => {
                    let _ = self.vm.history.clear();
                    self.vm.refresh_history();
                }
                HitAction::RequeryHistory(query) => {
                    (self.callbacks.on_requery)(query);
                }
                HitAction::DeleteHistory(id) => {
                    let _ = self.vm.history.delete_by_id(&id);
                    self.vm.refresh_history();
                }
            }
        }
        self.invalidate();
    }

    fn dropdown_items(&self, kind: DropdownKind) -> Vec<String> {
        match kind {
            DropdownKind::Provider => PROVIDERS.iter().map(|s| (*s).to_string()).collect(),
            DropdownKind::AzureAuthMode => vec![
                self.vm.loc.get("Settings_AzureAuthApiKey").to_string(),
                self.vm.loc.get("Settings_AzureAuthEntraSp").to_string(),
                self.vm.loc.get("Settings_AzureAuthEntraCli").to_string(),
            ],
            DropdownKind::Protocol => vec![
                "OpenAI Chat Completions".to_string(),
                "Anthropic Messages".to_string(),
            ],
            DropdownKind::ModelCatalog => model_catalog_for(&self.vm.selected_provider)
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            DropdownKind::InstructionRole => {
                vec![
                    "system".to_string(),
                    "developer".to_string(),
                    "user".to_string(),
                ]
            }
            DropdownKind::TokenParameter => vec![
                self.vm.loc.get("Settings_ModelDefaults").to_string(),
                "max_completion_tokens".to_string(),
                "max_tokens".to_string(),
            ],
            DropdownKind::ReasoningMode => self
                .vm
                .available_reasoning_modes()
                .into_iter()
                .map(|(_, l)| l)
                .collect(),
            DropdownKind::ReasoningEffort => self
                .vm
                .available_reasoning_efforts()
                .into_iter()
                .map(|(_, l)| l)
                .collect(),
            DropdownKind::NativeLanguage | DropdownKind::ForeignLanguage => AVAILABLE_LANGUAGES
                .iter()
                .take(8)
                .map(|s| (*s).to_string())
                .collect(),
            DropdownKind::Theme => AVAILABLE_THEMES.iter().map(|s| (*s).to_string()).collect(),
            DropdownKind::UiLanguage => AVAILABLE_UI_LANGUAGES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            DropdownKind::Position => [
                OverlayPosition::TopLeft,
                OverlayPosition::TopCenter,
                OverlayPosition::TopRight,
                OverlayPosition::CenterLeft,
                OverlayPosition::CenterCenter,
                OverlayPosition::CenterRight,
                OverlayPosition::BottomLeft,
                OverlayPosition::BottomCenter,
                OverlayPosition::BottomRight,
            ]
            .iter()
            .map(|p| self.vm.loc.position_label(*p).to_string())
            .collect(),
            DropdownKind::Size => [OverlaySize::Small, OverlaySize::Medium, OverlaySize::Large]
                .iter()
                .map(|s| self.vm.loc.size_label(*s).to_string())
                .collect(),
            DropdownKind::Monitor => [
                OverlayMonitor::Primary,
                OverlayMonitor::Foreground,
                OverlayMonitor::Cursor,
            ]
            .iter()
            .map(|m| self.vm.loc.monitor_label(*m).to_string())
            .collect(),
        }
    }

    fn apply_dropdown_choice(&mut self, kind: DropdownKind, idx: usize, text: &str) {
        match kind {
            DropdownKind::Provider => self.vm.set_provider(text),
            DropdownKind::AzureAuthMode => {
                let mode = match idx {
                    1 => AzureAuthMode::EntraServicePrincipal,
                    2 => AzureAuthMode::EntraAzureCli,
                    _ => AzureAuthMode::ApiKey,
                };
                self.vm.set_azure_auth_mode(mode);
            }
            DropdownKind::Protocol => {
                let p = if idx == 1 {
                    InferenceProtocol::AnthropicMessages
                } else {
                    InferenceProtocol::ChatCompletions
                };
                self.vm.set_protocol(p);
            }
            DropdownKind::ModelCatalog => self.vm.set_model(text.to_string()),
            DropdownKind::InstructionRole => {
                self.vm.selected_instruction_role = match idx {
                    1 => InstructionRole::Developer,
                    2 => InstructionRole::User,
                    _ => InstructionRole::System,
                };
            }
            DropdownKind::TokenParameter => {
                self.vm.token_limit_parameter = match idx {
                    1 => OutputTokenParameter::MaxCompletionTokens,
                    2 => OutputTokenParameter::MaxTokens,
                    _ => OutputTokenParameter::ModelDefault,
                };
            }
            DropdownKind::ReasoningMode => {
                let modes = self.vm.available_reasoning_modes();
                if let Some((m, _)) = modes.get(idx) {
                    self.vm.set_reasoning_mode(*m);
                }
            }
            DropdownKind::ReasoningEffort => {
                let efforts = self.vm.available_reasoning_efforts();
                if let Some((k, _)) = efforts.get(idx) {
                    self.vm.reasoning_effort = k.clone();
                }
            }
            DropdownKind::NativeLanguage => self.vm.native_language = text.to_string(),
            DropdownKind::ForeignLanguage => self.vm.foreign_language = text.to_string(),
            DropdownKind::Theme => {
                self.vm.selected_theme = match idx {
                    1 => ThemeMode::Light,
                    2 => ThemeMode::Dark,
                    _ => ThemeMode::System,
                };
            }
            DropdownKind::UiLanguage => {
                self.vm.selected_ui_language = match idx {
                    1 => UiLanguage::English,
                    2 => UiLanguage::Chinese,
                    3 => UiLanguage::Japanese,
                    _ => UiLanguage::Korean,
                };
            }
            DropdownKind::Position => {
                self.vm.popup_position = OverlayPosition::from_i32(idx as i32);
            }
            DropdownKind::Size => {
                self.vm.overlay_size = OverlaySize::from_i32(idx as i32);
            }
            DropdownKind::Monitor => {
                self.vm.overlay_monitor = OverlayMonitor::from_i32(idx as i32);
            }
        }
    }

    fn edit_target_mut(&mut self, field: EditField) -> Option<String> {
        Some(match field {
            EditField::ApiKey => self.vm.api_key.clone(),
            EditField::AzureTenantId => self.vm.azure_tenant_id.clone(),
            EditField::AzureClientId => self.vm.azure_client_id.clone(),
            EditField::AzureClientSecret => self.vm.azure_client_secret.clone(),
            EditField::Model => self.vm.selected_model.clone(),
            EditField::AzureEndpoint => self.vm.azure_endpoint.clone(),
            EditField::AzureApiVersion => self.vm.azure_api_version.clone(),
            EditField::CustomEndpoint => self.vm.custom_endpoint.clone(),
            EditField::MaxOutputTokens => self.vm.max_output_tokens.to_string(),
            EditField::ThinkingBudgetTokens => self.vm.thinking_budget_tokens.to_string(),
            EditField::NativeLanguage => self.vm.native_language.clone(),
            EditField::ForeignLanguage => self.vm.foreign_language.clone(),
            EditField::GlobalHotkey => self.vm.global_hotkey.clone(),
            EditField::CacheTtlDays => self.vm.cache_ttl_days.to_string(),
            EditField::HistorySearch => self.vm.history_search.clone(),
        })
    }

    fn write_edit_target(&mut self, field: EditField, val: String) {
        match field {
            EditField::ApiKey => self.vm.api_key = val,
            EditField::AzureTenantId => self.vm.azure_tenant_id = val,
            EditField::AzureClientId => self.vm.azure_client_id = val,
            EditField::AzureClientSecret => self.vm.azure_client_secret = val,
            EditField::Model => self.vm.set_model(val),
            EditField::AzureEndpoint => self.vm.azure_endpoint = val,
            EditField::AzureApiVersion => self.vm.azure_api_version = val,
            EditField::CustomEndpoint => self.vm.custom_endpoint = val,
            EditField::MaxOutputTokens => {
                self.vm.max_output_tokens = val.parse::<i32>().unwrap_or(0).max(0);
            }
            EditField::ThinkingBudgetTokens => {
                self.vm.thinking_budget_tokens = val.parse::<i32>().unwrap_or(0).max(0);
            }
            EditField::NativeLanguage => self.vm.native_language = val,
            EditField::ForeignLanguage => self.vm.foreign_language = val,
            EditField::GlobalHotkey => self.vm.global_hotkey = val,
            EditField::CacheTtlDays => {
                self.vm.cache_ttl_days = val.parse::<i32>().unwrap_or(1).clamp(1, 365);
            }
            EditField::HistorySearch => {
                self.vm.history_search = val;
                self.vm.refresh_history();
            }
        }
    }

    fn start_entra_auth_test(&mut self) {
        if self.vm.entra_test_in_progress {
            return;
        }
        let Some(ref ai_ref) = self.vm.ai else {
            return;
        };
        let ai = Arc::clone(ai_ref);
        let mut candidate = AppSettings::default();
        self.vm.apply_request_settings_to(&mut candidate);

        self.vm.entra_test_in_progress = true;
        self.vm.status_message = self.vm.loc.get("Settings_EntraTesting").to_string();
        self.vm.status_is_error = false;

        let slot = Arc::clone(&self.pending_entra_test);
        let hwnd_int = self.hwnd.0 as isize;
        std::thread::spawn(move || {
            let outcome = ai
                .verify_entra_credentials(&candidate, &CancelToken::new())
                .map_err(|e| e.to_string());
            *slot.lock().unwrap() = Some(outcome);
            if hwnd_int != 0 {
                unsafe {
                    let _ = PostMessageW(
                        HWND(hwnd_int as *mut c_void),
                        WM_APP_ENTRA_TEST_DONE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        });
    }

    fn finish_entra_auth_test(&mut self) {
        let Some(outcome) = self.pending_entra_test.lock().unwrap().take() else {
            return;
        };
        self.vm.entra_test_in_progress = false;
        match outcome {
            Ok(()) => {
                self.vm.status_message = self.vm.loc.get("Settings_EntraTestSuccess").to_string();
                self.vm.status_is_error = false;
            }
            Err(err) => {
                self.vm.status_message = err;
                self.vm.status_is_error = true;
            }
        }
        self.invalidate();
    }

    fn on_key_down(&mut self, vk: u32) -> bool {
        if vk == 0x1B && (self.open_menu.take().is_some() || self.focused_field.take().is_some()) {
            self.select_all = false;
            self.ime_comp.clear();
            self.invalidate();
            return true;
        }
        let Some(field) = self.focused_field else {
            return false;
        };
        let ctrl = unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 };
        if ctrl && vk == 0x41 {
            let cur = self.edit_target_mut(field).unwrap_or_default();
            self.select_all = !cur.is_empty();
            self.invalidate();
            return true;
        }
        if ctrl && vk == 0x43 {
            let masked = (field == EditField::ApiKey && !self.vm.show_api_key)
                || (field == EditField::AzureClientSecret && !self.vm.show_client_secret);
            if !masked {
                let cur = self.edit_target_mut(field).unwrap_or_default();
                if !cur.is_empty() {
                    let _ = copy_text_to_clipboard(self.hwnd, &cur);
                }
            }
            return true;
        }
        if ctrl && vk == 0x56 {
            if let Some(clip) = read_clipboard(self.hwnd) {
                let mut cur = if self.select_all {
                    self.select_all = false;
                    String::new()
                } else {
                    self.edit_target_mut(field).unwrap_or_default()
                };
                cur.push_str(clip.trim());
                self.write_edit_target(field, cur);
                self.invalidate();
            }
            return true;
        }
        if vk == 0x08 || vk == 0x2E {
            if self.select_all || (ctrl && vk == 0x08) {
                self.select_all = false;
                self.write_edit_target(field, String::new());
                self.invalidate();
                return true;
            }
            if vk == 0x08 {
                let mut cur = self.edit_target_mut(field).unwrap_or_default();
                cur.pop();
                self.write_edit_target(field, cur);
                self.invalidate();
                return true;
            }
            return true;
        }
        if vk == 0x0D {
            self.focused_field = None;
            self.select_all = false;
            self.ime_comp.clear();
            self.invalidate();
            return true;
        }
        false
    }

    fn on_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        let Some(field) = self.focused_field else {
            return;
        };
        if matches!(
            field,
            EditField::MaxOutputTokens | EditField::ThinkingBudgetTokens | EditField::CacheTtlDays
        ) && !ch.is_ascii_digit()
        {
            return;
        }
        let mut cur = if self.select_all {
            self.select_all = false;
            String::new()
        } else {
            self.edit_target_mut(field).unwrap_or_default()
        };
        cur.push(ch);
        self.write_edit_target(field, cur);
        self.invalidate();
    }

    fn on_ime_composition(&mut self, lparam: isize) -> bool {
        let Some(field) = self.focused_field else {
            return false;
        };
        let flags = lparam as u32;
        let mut handled = false;
        unsafe {
            let himc = ImmGetContext(self.hwnd);
            if !himc.0.is_null() {
                if (flags & GCS_RESULTSTR.0) != 0 {
                    let bytes = ImmGetCompositionStringW(himc, GCS_RESULTSTR, None, 0);
                    if bytes > 0 {
                        let mut buf = vec![0u16; (bytes as usize) / 2];
                        let read = ImmGetCompositionStringW(
                            himc,
                            GCS_RESULTSTR,
                            Some(buf.as_mut_ptr() as *mut c_void),
                            bytes as u32,
                        );
                        if read > 0 {
                            let s = String::from_utf16_lossy(&buf[..(read as usize) / 2]);
                            let mut cur = if self.select_all {
                                self.select_all = false;
                                String::new()
                            } else {
                                self.edit_target_mut(field).unwrap_or_default()
                            };
                            cur.push_str(&s);
                            self.write_edit_target(field, cur);
                        }
                    }
                    self.ime_comp.clear();
                    handled = true;
                }
                if (flags & GCS_COMPSTR.0) != 0 {
                    let bytes = ImmGetCompositionStringW(himc, GCS_COMPSTR, None, 0);
                    if bytes > 0 {
                        let mut buf = vec![0u16; (bytes as usize) / 2];
                        let read = ImmGetCompositionStringW(
                            himc,
                            GCS_COMPSTR,
                            Some(buf.as_mut_ptr() as *mut c_void),
                            bytes as u32,
                        );
                        if read > 0 {
                            self.ime_comp = String::from_utf16_lossy(&buf[..(read as usize) / 2]);
                        }
                    } else {
                        self.ime_comp.clear();
                    }
                    handled = true;
                }
                let _ = ImmReleaseContext(self.hwnd, himc);
            }
        }
        if handled {
            self.invalidate();
        }
        handled
    }

    fn scroll_by(&mut self, delta: f32) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        let dpi = dpi_scale_for_hwnd(self.hwnd);
        let view_h = ((rc.bottom - rc.top) as f32 / dpi - 112.0).max(60.0);
        let max_scroll = (self.content_h - view_h).max(0.0);
        self.scroll_y = (self.scroll_y + delta).clamp(0.0, max_scroll);
        self.open_menu = None;
        self.invalidate();
    }
}

fn read_clipboard(hwnd: HWND) -> Option<String> {
    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        OpenClipboard(hwnd).ok()?;
        let out = (|| {
            let h = GetClipboardData(CF_UNICODETEXT).ok()?;
            let hmem = windows::Win32::Foundation::HGLOBAL(h.0);
            let p = GlobalLock(hmem) as *const u16;
            if p.is_null() {
                return None;
            }
            let mut n = 0usize;
            while n < 4096 && *p.add(n) != 0 {
                n += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            let _ = GlobalUnlock(hmem);
            Some(s)
        })();
        let _ = CloseClipboard();
        out
    }
}

fn register_settings_class() {
    use std::sync::Once;
    static REG: Once = Once::new();
    REG.call_once(|| unsafe {
        let cls: Vec<u16> = "VerbaCoreSettingsWindow\0".encode_utf16().collect();
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(settings_wnd_proc),
            hInstance: cached_module_handle().into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
    });
}

unsafe extern "system" fn settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) };
    if ptr != 0 {
        let rc_ref = unsafe { &*(ptr as *const RefCell<SettingsWinState>) };
        match msg {
            WM_DPICHANGED => {
                if l_param.0 != 0 {
                    let rect = unsafe { *(l_param.0 as *const RECT) };
                    if let Err(err) = unsafe {
                        SetWindowPos(
                            hwnd,
                            HWND::default(),
                            rect.left,
                            rect.top,
                            rect.right - rect.left,
                            rect.bottom - rect.top,
                            SWP_NOACTIVATE | SWP_NOZORDER,
                        )
                    } {
                        show_warning_box(
                            "VerbaCore",
                            &format!("SetWindowPos settings failed: {err}"),
                        );
                    }
                }
                if let Ok(mut st) = rc_ref.try_borrow_mut() {
                    st.open_menu = None;
                    st.invalidate();
                }
                return LRESULT(0);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                if let Ok(mut st) = rc_ref.try_borrow_mut() {
                    st.on_paint();
                }
                return LRESULT(0);
            }
            WM_SIZE => {
                if let Ok(st) = rc_ref.try_borrow() {
                    st.invalidate();
                }
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let x = (l_param.0 & 0xFFFF) as i16 as i32;
                let y = ((l_param.0 >> 16) & 0xFFFF) as i16 as i32;
                if let Ok(mut st) = rc_ref.try_borrow_mut() {
                    st.on_click(x, y);
                }
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                let delta = ((w_param.0 >> 16) & 0xFFFF) as i16;
                if let Ok(mut st) = rc_ref.try_borrow_mut() {
                    let notches = (delta as f32) / 120.0;
                    st.scroll_by(-notches * 48.0);
                }
                return LRESULT(0);
            }
            WM_KEYDOWN => {
                if let Ok(mut st) = rc_ref.try_borrow_mut() {
                    if st.on_key_down(w_param.0 as u32) {
                        return LRESULT(0);
                    }
                }
            }
            WM_CHAR => {
                if let Some(ch) = char::from_u32(w_param.0 as u32) {
                    if let Ok(mut st) = rc_ref.try_borrow_mut() {
                        st.on_char(ch);
                    }
                }
                return LRESULT(0);
            }
            WM_IME_COMPOSITION => {
                let handled = if let Ok(mut st) = rc_ref.try_borrow_mut() {
                    st.on_ime_composition(l_param.0)
                } else {
                    false
                };
                if handled {
                    return LRESULT(0);
                }
            }
            WM_IME_ENDCOMPOSITION => {
                if let Ok(mut st) = rc_ref.try_borrow_mut() {
                    st.ime_comp.clear();
                    st.invalidate();
                }
                return LRESULT(0);
            }
            WM_APP_ENTRA_TEST_DONE => {
                if let Ok(mut st) = rc_ref.try_borrow_mut() {
                    st.finish_entra_auth_test();
                }
                return LRESULT(0);
            }
            WM_CLOSE => {
                // Hide and release pixel buffer instead of destroying, matching C# SettingsWindow.OnClosing + memory trim!
                if let Ok(mut st) = rc_ref.try_borrow_mut() {
                    st.open_menu = None;
                    st.focused_field = None;
                    st.select_all = false;
                    st.ime_comp.clear();
                    unsafe {
                        let _ = ShowWindow(st.hwnd, SW_HIDE);
                    }
                    st.surface.release_pixels();
                }
                return LRESULT(0);
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, w_param, l_param) }
}
