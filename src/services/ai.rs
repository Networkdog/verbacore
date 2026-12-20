use crate::models::{
    ApiProvider, AppSettings, InferenceProtocol, InstructionRole, LookupMode, OutputTokenParameter,
    ReasoningMode,
};
use crate::services::azcli::{AzureCliClient, AzureCliError, AzureCliTokenSource};
use crate::services::prompt::PromptBuilder;
use crate::services::settings::SettingsService;
use crate::services::winhttp::{send_winhttp, CancelToken, HttpError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Read};
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant, SystemTime};
use url::Url;

/// After a failed background token warm-up, the next one waits this long so a missing or
/// signed-out Azure CLI is not launched on every overlay activation.
const TOKEN_PREWARM_BACKOFF: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub enum AiError {
    Validation(String),
    Cancelled,
    Timeout,
    Http {
        status: Option<u16>,
        message: String,
    },
    Parse(String),
}

impl std::fmt::Display for AiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Validation(msg) | Self::Parse(msg) => f.write_str(msg),
            Self::Cancelled => f.write_str("Operation cancelled."),
            Self::Timeout => f.write_str("Request timed out."),
            Self::Http { message, .. } => f.write_str(message),
        }
    }
}

impl std::error::Error for AiError {}

/// Pluggable HTTP transport for deterministic offline contract tests and native WinHTTP execution.
pub trait HttpTransport: Send + Sync {
    fn post(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: &[u8],
        cancel: &CancelToken,
    ) -> Result<Box<dyn Read + Send>, HttpError>;
}

#[derive(Default)]
pub struct WinHttpTransport {
    timeout_ms: i32,
}

impl WinHttpTransport {
    pub fn new(timeout_ms: i32) -> Self {
        Self { timeout_ms }
    }
}

impl HttpTransport for WinHttpTransport {
    fn post(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: &[u8],
        cancel: &CancelToken,
    ) -> Result<Box<dyn Read + Send>, HttpError> {
        let timeout = if self.timeout_ms > 0 {
            self.timeout_ms
        } else {
            60_000
        };
        let resp = send_winhttp("POST", url, headers, Some(body), timeout, cancel)?;
        Ok(Box::new(resp))
    }
}

struct CachedEntraToken {
    cache_key: [u8; 32],
    access_token: String,
    expires_at_mono: Instant,
    expires_at_wall: SystemTime,
}

pub struct OpenAiService {
    transport: Arc<dyn HttpTransport>,
    azure_cli: Arc<dyn AzureCliTokenSource>,
    settings: Arc<SettingsService>,
    prompt_builder: PromptBuilder,
    entra_token_cache: Mutex<Option<CachedEntraToken>>,
    /// Held while a token is being acquired so a warm-up and a lookup never run it twice.
    entra_token_flight: Mutex<()>,
    prewarm_running: AtomicBool,
    prewarm_retry_after: Mutex<Option<Instant>>,
}

/// Clears the warm-up flag even if the warm-up thread panics.
struct PrewarmGuard<'a>(&'a AtomicBool);

impl Drop for PrewarmGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl OpenAiService {
    pub fn new(settings: Arc<SettingsService>) -> Arc<Self> {
        Self::with_transport_and_azure_cli(
            Arc::new(WinHttpTransport::new(60_000)),
            Arc::new(AzureCliClient::new()),
            settings,
        )
    }

    pub fn with_transport(
        transport: Arc<dyn HttpTransport>,
        settings: Arc<SettingsService>,
    ) -> Arc<Self> {
        Self::with_transport_and_azure_cli(transport, Arc::new(AzureCliClient::new()), settings)
    }

    pub fn with_transport_and_azure_cli(
        transport: Arc<dyn HttpTransport>,
        azure_cli: Arc<dyn AzureCliTokenSource>,
        settings: Arc<SettingsService>,
    ) -> Arc<Self> {
        Arc::new(Self {
            transport,
            azure_cli,
            settings,
            prompt_builder: PromptBuilder,
            entra_token_cache: Mutex::new(None),
            entra_token_flight: Mutex::new(()),
            prewarm_running: AtomicBool::new(false),
            prewarm_retry_after: Mutex::new(None),
        })
    }

    pub fn get_protocol(settings: &AppSettings) -> InferenceProtocol {
        match settings.provider {
            ApiProvider::Anthropic => InferenceProtocol::AnthropicMessages,
            ApiProvider::Foundry | ApiProvider::Custom => settings.protocol,
            _ => InferenceProtocol::ChatCompletions,
        }
    }

    pub fn get_reasoning_mode(settings: &AppSettings) -> ReasoningMode {
        settings.reasoning_mode.unwrap_or_else(|| {
            let effort = settings.reasoning_effort.as_str();
            if Self::get_protocol(settings) == InferenceProtocol::ChatCompletions
                && !effort.is_empty()
                && effort != "none"
                && effort != "default"
            {
                ReasoningMode::OpenAiEffort
            } else {
                ReasoningMode::ModelDefault
            }
        })
    }

    pub fn validate_request_options(settings: &AppSettings) -> Result<(), String> {
        let protocol = Self::get_protocol(settings);
        let messages_api = protocol == InferenceProtocol::AnthropicMessages;
        let reasoning = Self::get_reasoning_mode(settings);

        if !settings.protocol.is_valid()
            || !settings.instruction_role.is_valid()
            || !settings.token_limit_parameter.is_valid()
            || !reasoning.is_valid()
        {
            return Err("Select valid API request options.".to_string());
        }
        if settings.max_output_tokens < 1 {
            return Err("The output token limit must be positive.".to_string());
        }
        if messages_api
            && settings.token_limit_parameter == OutputTokenParameter::MaxCompletionTokens
        {
            return Err("Messages API requires max_tokens, not max_completion_tokens.".to_string());
        }
        if messages_api
            && matches!(
                reasoning,
                ReasoningMode::OpenAiEffort | ReasoningMode::ThinkingEnabled
            )
        {
            return Err(
                "Messages API uses adaptive or budgeted thinking, not reasoning_effort."
                    .to_string(),
            );
        }
        if !messages_api
            && matches!(
                reasoning,
                ReasoningMode::AnthropicAdaptive | ReasoningMode::AnthropicBudgeted
            )
        {
            return Err("Anthropic thinking options require Messages API.".to_string());
        }
        if reasoning == ReasoningMode::AnthropicBudgeted
            && (settings.thinking_budget_tokens < 1024
                || settings.thinking_budget_tokens >= settings.max_output_tokens)
        {
            return Err("Thinking budget must be at least 1024 and below max_tokens.".to_string());
        }

        let effort = settings.reasoning_effort.as_str();
        if reasoning == ReasoningMode::OpenAiEffort
            && !matches!(
                effort,
                "default" | "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
            )
        {
            return Err("Select a supported reasoning_effort value.".to_string());
        }
        if reasoning == ReasoningMode::AnthropicAdaptive
            && !matches!(
                effort,
                "default" | "low" | "medium" | "high" | "xhigh" | "max"
            )
        {
            return Err("Select a supported output_config.effort value.".to_string());
        }
        Ok(())
    }

    pub fn validate_configuration(settings: &AppSettings) -> Result<(), String> {
        if !settings.provider.is_valid() || settings.model.trim().is_empty() {
            return Err("Select a provider and enter a model or deployment name.".to_string());
        }
        Self::validate_entra_settings(settings)?;
        Self::validate_request_options(settings)?;
        let _ = Self::get_api_url(settings)?;
        Ok(())
    }

    pub fn oauth_scope_for_provider(provider: ApiProvider) -> &'static str {
        match provider {
            ApiProvider::Foundry => "https://ai.azure.com/.default",
            _ => "https://cognitiveservices.azure.com/.default",
        }
    }

    pub fn entra_authority_for_endpoint(azure_endpoint: &str) -> &'static str {
        if let Ok(url) = Url::parse(azure_endpoint.trim()) {
            if let Some(host) = url.host_str() {
                let lower = host.to_ascii_lowercase();
                if lower.ends_with(".azure.us") {
                    return "https://login.microsoftonline.us";
                }
                if lower.ends_with(".azure.cn") || lower.ends_with(".chinacloudapi.cn") {
                    return "https://login.partner.microsoftonline.cn";
                }
            }
        }
        "https://login.microsoftonline.com"
    }

    pub fn get_entra_token_url(settings: &AppSettings) -> Result<String, String> {
        let tenant = settings.azure_tenant_id.trim();
        if !is_valid_entra_tenant(tenant) {
            return Err(
                "Enter a valid Microsoft Entra Tenant ID (GUID or verified tenant domain)."
                    .to_string(),
            );
        }
        let authority = Self::entra_authority_for_endpoint(&settings.azure_endpoint);
        Ok(format!("{authority}/{tenant}/oauth2/v2.0/token"))
    }

    fn validate_entra_settings(settings: &AppSettings) -> Result<(), String> {
        if !matches!(
            settings.provider,
            ApiProvider::AzureOpenAI | ApiProvider::Foundry
        ) {
            return Ok(());
        }
        if !settings.azure_auth_mode.is_valid() {
            return Err("Select a valid Azure authentication method.".to_string());
        }
        if settings.uses_entra_service_principal() {
            let tenant = settings.azure_tenant_id.trim();
            if tenant.is_empty() || !is_valid_entra_tenant(tenant) {
                return Err(
                    "Enter a valid Microsoft Entra Tenant ID (GUID or verified tenant domain)."
                        .to_string(),
                );
            }
            let client_id = settings.azure_client_id.trim();
            if client_id.is_empty() || !is_valid_entra_client_id(client_id) {
                return Err("Enter a valid Microsoft Entra Application (Client) ID.".to_string());
            }
            if settings.azure_client_secret.trim().is_empty() {
                return Err("Enter a Microsoft Entra Client Secret.".to_string());
            }
        } else if settings.uses_entra_azure_cli() {
            let tenant = settings.azure_tenant_id.trim();
            if !tenant.is_empty() && !is_valid_entra_tenant(tenant) {
                return Err(
                    "Enter a valid Microsoft Entra Tenant ID (GUID or verified tenant domain), or leave it empty to use the Azure CLI default tenant."
                        .to_string(),
                );
            }
        }
        Ok(())
    }

    pub fn get_api_url(s: &AppSettings) -> Result<String, String> {
        match s.provider {
            ApiProvider::AzureOpenAI => Self::build_azure_url(s),
            ApiProvider::Foundry => Self::build_inference_url(&s.azure_endpoint, s.protocol, true),
            ApiProvider::Custom => Self::build_inference_url(&s.custom_endpoint, s.protocol, false),
            ApiProvider::Google => Ok(
                "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
                    .to_string(),
            ),
            ApiProvider::Anthropic => Ok("https://api.anthropic.com/v1/messages".to_string()),
            ApiProvider::OpenRouter => {
                Ok("https://openrouter.ai/api/v1/chat/completions".to_string())
            }
            ApiProvider::OpenAI => Ok("https://api.openai.com/v1/chat/completions".to_string()),
            ApiProvider::Invalid(_) => {
                Err("Select a provider and enter a model or deployment name.".to_string())
            }
        }
    }

    fn build_azure_url(s: &AppSettings) -> Result<String, String> {
        if s.azure_api_version.trim().is_empty() {
            return Err("Enter an Azure OpenAI API version.".to_string());
        }
        let uri = Self::validate_endpoint(&s.azure_endpoint, false)?;
        let base = uri.as_str().trim_end_matches('/');
        let model_enc = percent_encode_component(&s.model);
        let ver_enc = percent_encode_component(&s.azure_api_version);
        Ok(format!(
            "{base}/openai/deployments/{model_enc}/chat/completions?api-version={ver_enc}"
        ))
    }

    fn validate_endpoint(endpoint: &str, allow_local_http: bool) -> Result<Url, String> {
        let err_msg = "Enter an HTTPS API endpoint without credentials, query parameters, or a fragment. HTTP is allowed only for a local custom server.";
        let trimmed = endpoint.trim();
        let Ok(url) = Url::parse(trimmed) else {
            return Err(err_msg.to_string());
        };
        let is_https = url.scheme() == "https";
        let is_local_http = allow_local_http && url.scheme() == "http" && is_loopback_url(&url);
        if (!is_https && !is_local_http)
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.host_str().is_none()
        {
            return Err(err_msg.to_string());
        }
        Ok(url)
    }

    fn build_inference_url(
        endpoint: &str,
        protocol: InferenceProtocol,
        foundry: bool,
    ) -> Result<String, String> {
        if !protocol.is_valid() {
            return Err("Select a supported API protocol.".to_string());
        }
        let mut uri = Self::validate_endpoint(endpoint, !foundry)?;
        let raw_path = uri.path().trim_end_matches('/').to_string();
        let messages = protocol == InferenceProtocol::AnthropicMessages;
        let operation = if messages {
            "/messages"
        } else {
            "/chat/completions"
        };

        let new_path = if foundry {
            let base_path = if messages {
                "/anthropic/v1"
            } else {
                "/openai/v1"
            };
            let full_op = format!("{base_path}{operation}");
            let ok = raw_path.is_empty()
                || raw_path.eq_ignore_ascii_case(base_path)
                || raw_path.eq_ignore_ascii_case(&full_op)
                || (messages && raw_path.eq_ignore_ascii_case("/anthropic"));
            if !ok {
                return Err("The Foundry resource endpoint does not match the selected API protocol. Use the resource root, not a project endpoint.".to_string());
            }
            full_op
        } else if !ends_with_ignore_ascii_case(&raw_path, operation) {
            if ends_with_ignore_ascii_case(&raw_path, "/messages")
                || ends_with_ignore_ascii_case(&raw_path, "/chat/completions")
            {
                return Err(
                    "The custom endpoint does not match the selected API protocol.".to_string(),
                );
            }
            if ends_with_ignore_ascii_case(&raw_path, "/v1") {
                format!("{raw_path}{operation}")
            } else {
                format!("{raw_path}/v1{operation}")
            }
        } else {
            raw_path
        };

        uri.set_path(&new_path);
        Ok(uri.into())
    }

    pub fn build_headers(settings: &AppSettings) -> Vec<(String, String)> {
        Self::build_headers_with_bearer(settings, None)
    }

    pub fn build_headers_with_bearer(
        settings: &AppSettings,
        bearer_token: Option<&str>,
    ) -> Vec<(String, String)> {
        let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
        if Self::get_protocol(settings) == InferenceProtocol::AnthropicMessages {
            if let Some(token) = bearer_token {
                headers.push(("Authorization".to_string(), format!("Bearer {token}")));
            } else {
                headers.push(("x-api-key".to_string(), settings.api_key.clone()));
            }
            headers.push(("anthropic-version".to_string(), "2023-06-01".to_string()));
            return headers;
        }
        if let Some(token) = bearer_token {
            headers.push(("Authorization".to_string(), format!("Bearer {token}")));
            return headers;
        }
        match settings.provider {
            ApiProvider::AzureOpenAI | ApiProvider::Foundry => {
                headers.push(("api-key".to_string(), settings.api_key.clone()));
            }
            _ => {
                headers.push((
                    "Authorization".to_string(),
                    format!("Bearer {}", settings.api_key),
                ));
            }
        }
        headers
    }

    fn evict_entra_token_cache(&self) {
        *self.entra_token_cache.lock().unwrap() = None;
    }

    /// Validates Entra ID settings and performs a live token acquisition, caching the resulting
    /// Bearer token on success: OAuth 2.0 `client_credentials` for a Service Principal, or
    /// `az account get-access-token` for the user signed in to the Azure CLI.
    pub fn verify_entra_credentials(
        &self,
        settings: &AppSettings,
        cancel: &CancelToken,
    ) -> Result<(), AiError> {
        if !settings.uses_entra_bearer() {
            return Err(AiError::Validation(
                "Select Microsoft Entra ID authentication for Azure OpenAI or Microsoft Foundry."
                    .to_string(),
            ));
        }
        Self::validate_entra_settings(settings).map_err(AiError::Validation)?;
        if !settings.azure_endpoint.trim().is_empty() {
            let _ = Self::validate_endpoint(&settings.azure_endpoint, false)
                .map_err(AiError::Validation)?;
        }
        let _ = self.acquire_entra_bearer_token_inner(settings, cancel, true)?;
        Ok(())
    }

    fn cached_entra_token(&self, cache_key: &[u8; 32]) -> Option<String> {
        let guard = self.entra_token_cache.lock().unwrap();
        let entry = guard.as_ref()?;
        (entry.cache_key == *cache_key
            && Instant::now() < entry.expires_at_mono
            && SystemTime::now() < entry.expires_at_wall)
            .then(|| entry.access_token.clone())
    }

    /// Keeps a token only while a safe margin of its lifetime remains.
    fn store_entra_token(&self, cache_key: [u8; 32], access_token: &str, ttl_secs: u64) {
        if ttl_secs < 2 {
            return;
        }
        let usable_secs = if ttl_secs > 360 {
            ttl_secs - 300
        } else {
            (ttl_secs / 2).max(1)
        };
        let usable = Duration::from_secs(usable_secs);
        *self.entra_token_cache.lock().unwrap() = Some(CachedEntraToken {
            cache_key,
            access_token: access_token.to_string(),
            expires_at_mono: Instant::now() + usable,
            expires_at_wall: SystemTime::now() + usable,
        });
    }

    /// Cache key for the credentials in `settings`. The Azure CLI domain tag keeps those keys
    /// disjoint from Service Principal keys.
    fn entra_cache_key(settings: &AppSettings) -> Result<[u8; 32], AiError> {
        let mut hasher = Sha256::new();
        if settings.uses_entra_azure_cli() {
            let resource =
                Self::oauth_scope_for_provider(settings.provider).trim_end_matches("/.default");
            hasher.update(b"azure-cli");
            hasher.update([0u8]);
            hasher.update(resource.as_bytes());
            hasher.update([0u8]);
            hasher.update(settings.azure_tenant_id.trim().as_bytes());
        } else {
            let token_url = Self::get_entra_token_url(settings).map_err(AiError::Validation)?;
            let scope = Self::oauth_scope_for_provider(settings.provider);
            hasher.update(token_url.as_bytes());
            hasher.update([0u8]);
            hasher.update(settings.azure_client_id.trim().as_bytes());
            hasher.update([0u8]);
            hasher.update(settings.azure_client_secret.trim().as_bytes());
            hasher.update([0u8]);
            hasher.update(scope.as_bytes());
        }
        Ok(hasher.finalize().into())
    }

    /// Waits for the token acquisition currently in flight, honouring `cancel` so an abandoned
    /// lookup does not stall behind a slow warm-up.
    fn lock_token_flight(&self, cancel: &CancelToken) -> Result<MutexGuard<'_, ()>, AiError> {
        loop {
            match self.entra_token_flight.try_lock() {
                Ok(guard) => return Ok(guard),
                Err(TryLockError::Poisoned(poisoned)) => return Ok(poisoned.into_inner()),
                Err(TryLockError::WouldBlock) => {}
            }
            if cancel.is_cancelled() {
                return Err(AiError::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Starts acquiring the Entra token in the background so the first lookup after startup or
    /// after the cached token expired does not wait for `az account get-access-token` (about
    /// 1.5 s) or the token endpoint. Never blocks and never reports errors: a failed warm-up is
    /// retried by the lookup itself, and the next warm-up waits `TOKEN_PREWARM_BACKOFF`.
    pub fn prewarm_credentials(self: &Arc<Self>) {
        let settings = self.settings.get();
        if !settings.uses_entra_bearer() || Self::validate_entra_settings(&settings).is_err() {
            return;
        }
        let Ok(cache_key) = Self::entra_cache_key(&settings) else {
            return;
        };
        if self.cached_entra_token(&cache_key).is_some() {
            return;
        }
        let backoff = *self.prewarm_retry_after.lock().unwrap();
        if backoff.is_some_and(|until| Instant::now() < until) {
            return;
        }
        if self
            .prewarm_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }

        let service = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("VerbaCore.TokenWarm".to_string())
            .spawn(move || {
                let _running = PrewarmGuard(&service.prewarm_running);
                let outcome =
                    service.acquire_entra_bearer_token_inner(&settings, &CancelToken::new(), false);
                *service.prewarm_retry_after.lock().unwrap() = outcome
                    .err()
                    .map(|_| Instant::now() + TOKEN_PREWARM_BACKOFF);
            });
        if spawned.is_err() {
            self.prewarm_running.store(false, Ordering::SeqCst);
        }
    }

    fn request_azure_cli_token(
        &self,
        settings: &AppSettings,
        cancel: &CancelToken,
        cache_key: [u8; 32],
    ) -> Result<String, AiError> {
        let resource =
            Self::oauth_scope_for_provider(settings.provider).trim_end_matches("/.default");
        let tenant = Some(settings.azure_tenant_id.trim()).filter(|t| !t.is_empty());
        let issued = self
            .azure_cli
            .access_token(resource, tenant, cancel)
            .map_err(map_azure_cli_error)?;
        if cancel.is_cancelled() {
            return Err(AiError::Cancelled);
        }
        self.store_entra_token(cache_key, &issued.access_token, issued.expires_in_secs);
        Ok(issued.access_token)
    }

    fn acquire_entra_bearer_token(
        &self,
        settings: &AppSettings,
        cancel: &CancelToken,
    ) -> Result<String, AiError> {
        self.acquire_entra_bearer_token_inner(settings, cancel, false)
    }

    /// `force_fresh` drops the cached token and always asks the identity provider (the settings
    /// "Test" button must prove the credentials work right now).
    fn acquire_entra_bearer_token_inner(
        &self,
        settings: &AppSettings,
        cancel: &CancelToken,
        force_fresh: bool,
    ) -> Result<String, AiError> {
        if cancel.is_cancelled() {
            return Err(AiError::Cancelled);
        }
        let cache_key = Self::entra_cache_key(settings)?;
        if !force_fresh {
            if let Some(token) = self.cached_entra_token(&cache_key) {
                return Ok(token);
            }
        }

        let _in_flight = self.lock_token_flight(cancel)?;
        if force_fresh {
            self.evict_entra_token_cache();
        } else if let Some(token) = self.cached_entra_token(&cache_key) {
            // A warm-up finished while this call was waiting for it.
            return Ok(token);
        }

        if settings.uses_entra_azure_cli() {
            self.request_azure_cli_token(settings, cancel, cache_key)
        } else {
            self.request_service_principal_token(settings, cancel, cache_key)
        }
    }

    fn request_service_principal_token(
        &self,
        settings: &AppSettings,
        cancel: &CancelToken,
        cache_key: [u8; 32],
    ) -> Result<String, AiError> {
        let token_url = Self::get_entra_token_url(settings).map_err(AiError::Validation)?;
        let scope = Self::oauth_scope_for_provider(settings.provider);
        let client_id = settings.azure_client_id.trim();
        let client_secret = settings.azure_client_secret.trim();

        let headers = vec![(
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        )];
        let form_body = format!(
            "grant_type=client_credentials&client_id={}&client_secret={}&scope={}",
            percent_encode_component(client_id),
            percent_encode_component(client_secret),
            percent_encode_component(scope),
        );

        let mut reader = self
            .transport
            .post(&token_url, &headers, form_body.as_bytes(), cancel)
            .map_err(map_entra_token_error)?;

        let mut raw = String::new();
        reader.read_to_string(&mut raw).map_err(|e| {
            if cancel.is_cancelled() || e.kind() == std::io::ErrorKind::Interrupted {
                AiError::Cancelled
            } else if e.kind() == std::io::ErrorKind::TimedOut {
                AiError::Timeout
            } else {
                AiError::Http {
                    status: None,
                    message: e.to_string(),
                }
            }
        })?;

        if cancel.is_cancelled() {
            return Err(AiError::Cancelled);
        }

        let parsed: EntraTokenResponse =
            serde_json::from_str(&raw).map_err(|e| AiError::Parse(e.to_string()))?;
        if let Some(err_code) = parsed.error {
            let desc = parsed.error_description.unwrap_or_default();
            return Err(AiError::Http {
                status: None,
                message: format!("Entra ID 인증 오류 ({err_code})\n\n{desc}")
                    .trim()
                    .to_string(),
            });
        }

        let token = parsed
            .access_token
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                AiError::Parse("Entra ID token response is missing access_token.".to_string())
            })?;

        let ttl_secs = parsed.expires_in.unwrap_or(3600);
        self.store_entra_token(cache_key, &token, ttl_secs);

        Ok(token)
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    fn create_request_json(
        &self,
        settings: &AppSettings,
        bearer_token: Option<&str>,
        input: &str,
        mode: LookupMode,
        native_language: &str,
        foreign_language: &str,
        stream: bool,
    ) -> Result<(String, Vec<(String, String)>, Vec<u8>, bool), AiError> {
        Self::validate_configuration(settings).map_err(AiError::Validation)?;
        let url = Self::get_api_url(settings).map_err(AiError::Validation)?;
        let headers = Self::build_headers_with_bearer(settings, bearer_token);
        let reasoning = Self::get_reasoning_mode(settings);
        let effort = settings.reasoning_effort.as_str();
        let messages_api = Self::get_protocol(settings) == InferenceProtocol::AnthropicMessages;

        let sys_msg =
            self.prompt_builder
                .get_system_message(mode, native_language, foreign_language);
        let user_msg = self
            .prompt_builder
            .build(input, mode, native_language, foreign_language);

        let mut req = ChatCompletionRequest {
            model: settings.model.clone(),
            messages: Vec::with_capacity(2),
            stream,
            system: None,
            reasoning_effort: None,
            max_completion_tokens: None,
            max_tokens: None,
            thinking: None,
            output_config: None,
        };

        if messages_api {
            req.system = Some(sys_msg);
            req.messages.push(ChatMessage {
                role: "user".to_string(),
                content: user_msg,
            });
            req.max_tokens = Some(settings.max_output_tokens);
        } else {
            if settings.instruction_role == InstructionRole::User {
                req.messages.push(ChatMessage {
                    role: "user".to_string(),
                    content: format!("{sys_msg}\n\n{user_msg}"),
                });
            } else {
                let role = match settings.instruction_role {
                    InstructionRole::Developer => "developer",
                    _ => "system",
                };
                req.messages.push(ChatMessage {
                    role: role.to_string(),
                    content: sys_msg,
                });
                req.messages.push(ChatMessage {
                    role: "user".to_string(),
                    content: user_msg,
                });
            }
            match settings.token_limit_parameter {
                OutputTokenParameter::MaxCompletionTokens => {
                    req.max_completion_tokens = Some(settings.max_output_tokens);
                }
                OutputTokenParameter::MaxTokens => {
                    req.max_tokens = Some(settings.max_output_tokens);
                }
                OutputTokenParameter::ModelDefault | OutputTokenParameter::Invalid(_) => {}
            }
        }

        match reasoning {
            ReasoningMode::OpenAiEffort if effort != "default" => {
                req.reasoning_effort = Some(effort.to_string());
            }
            ReasoningMode::ThinkingEnabled => {
                req.thinking = Some(ThinkingOptions {
                    r#type: "enabled".to_string(),
                    budget_tokens: None,
                });
            }
            ReasoningMode::ThinkingDisabled => {
                req.thinking = Some(ThinkingOptions {
                    r#type: "disabled".to_string(),
                    budget_tokens: None,
                });
            }
            ReasoningMode::AnthropicAdaptive => {
                req.thinking = Some(ThinkingOptions {
                    r#type: "adaptive".to_string(),
                    budget_tokens: None,
                });
                if effort != "default" {
                    req.output_config = Some(OutputOptions {
                        effort: effort.to_string(),
                    });
                }
            }
            ReasoningMode::AnthropicBudgeted => {
                req.thinking = Some(ThinkingOptions {
                    r#type: "enabled".to_string(),
                    budget_tokens: Some(settings.thinking_budget_tokens),
                });
            }
            _ => {}
        }

        let body = serde_json::to_vec(&req).map_err(|e| AiError::Parse(e.to_string()))?;
        Ok((url, headers, body, messages_api))
    }

    pub fn get_completion(
        &self,
        input: &str,
        mode: LookupMode,
        native_language: &str,
        foreign_language: &str,
        cancel: &CancelToken,
    ) -> Result<String, AiError> {
        if cancel.is_cancelled() {
            return Err(AiError::Cancelled);
        }
        let settings = self.settings.get();
        Self::validate_configuration(&settings).map_err(AiError::Validation)?;
        let bearer = if settings.uses_entra_bearer() {
            Some(self.acquire_entra_bearer_token(&settings, cancel)?)
        } else {
            None
        };
        let (url, headers, body, messages_api) = self.create_request_json(
            &settings,
            bearer.as_deref(),
            input,
            mode,
            native_language,
            foreign_language,
            false,
        )?;

        let mut reader = self
            .transport
            .post(&url, &headers, &body, cancel)
            .map_err(|err| {
                if matches!(err, HttpError::Status { status: 401, .. }) && bearer.is_some() {
                    self.evict_entra_token_cache();
                }
                map_http_error(err)
            })?;

        let mut response_json = String::new();
        reader.read_to_string(&mut response_json).map_err(|e| {
            if cancel.is_cancelled() || e.kind() == std::io::ErrorKind::Interrupted {
                AiError::Cancelled
            } else if e.kind() == std::io::ErrorKind::TimedOut {
                AiError::Timeout
            } else {
                AiError::Http {
                    status: None,
                    message: e.to_string(),
                }
            }
        })?;

        if cancel.is_cancelled() {
            return Err(AiError::Cancelled);
        }

        if messages_api {
            let parsed: AnthropicResponse =
                serde_json::from_str(&response_json).map_err(|e| AiError::Parse(e.to_string()))?;
            if let Some(err) = parsed.error {
                return Err(AiError::Http {
                    status: None,
                    message: format_api_error(&err),
                });
            }
            validate_finish_reason(parsed.stop_reason.as_deref())?;
            let text: String = parsed
                .content
                .unwrap_or_default()
                .into_iter()
                .filter(|b| b.r#type.as_deref() == Some("text"))
                .filter_map(|b| b.text)
                .collect();
            require_text(Some(text))
        } else {
            let parsed: ChatCompletionResponse =
                serde_json::from_str(&response_json).map_err(|e| AiError::Parse(e.to_string()))?;
            if let Some(err) = parsed.error {
                return Err(AiError::Http {
                    status: None,
                    message: format_api_error(&err),
                });
            }
            let choice = parsed.choices.and_then(|mut c| {
                if c.is_empty() {
                    None
                } else {
                    Some(c.swap_remove(0))
                }
            });
            validate_finish_reason(choice.as_ref().and_then(|c| c.finish_reason.as_deref()))?;
            require_text(choice.and_then(|c| c.message).and_then(|m| m.content))
        }
    }

    pub fn stream_completion<F>(
        &self,
        input: &str,
        mode: LookupMode,
        native_language: &str,
        foreign_language: &str,
        cancel: &CancelToken,
        mut on_chunk: F,
    ) -> Result<String, AiError>
    where
        F: FnMut(&str),
    {
        if cancel.is_cancelled() {
            return Err(AiError::Cancelled);
        }
        let settings = self.settings.get();
        Self::validate_configuration(&settings).map_err(AiError::Validation)?;
        let bearer = if settings.uses_entra_bearer() {
            Some(self.acquire_entra_bearer_token(&settings, cancel)?)
        } else {
            None
        };
        let (url, headers, body, messages_api) = self.create_request_json(
            &settings,
            bearer.as_deref(),
            input,
            mode,
            native_language,
            foreign_language,
            true,
        )?;

        let stream = self
            .transport
            .post(&url, &headers, &body, cancel)
            .map_err(|err| {
                if matches!(err, HttpError::Status { status: 401, .. }) && bearer.is_some() {
                    self.evict_entra_token_cache();
                }
                map_http_error(err)
            })?;

        let mut reader = BufReader::with_capacity(4096, stream);
        let mut full_text = String::with_capacity(1024);
        let mut saw_text = false;
        let mut completed = false;
        let mut data_buf = String::new();
        let mut line = String::new();

        loop {
            if cancel.is_cancelled() {
                return Err(AiError::Cancelled);
            }
            line.clear();
            let bytes = reader.read_line(&mut line).map_err(|e| {
                if cancel.is_cancelled() || e.kind() == std::io::ErrorKind::Interrupted {
                    AiError::Cancelled
                } else if e.kind() == std::io::ErrorKind::TimedOut {
                    AiError::Timeout
                } else {
                    AiError::Http {
                        status: None,
                        message: e.to_string(),
                    }
                }
            })?;

            let is_eof = bytes == 0;
            let trimmed_line = line.trim_end_matches(['\r', '\n']);

            let flush_event = if is_eof || trimmed_line.is_empty() {
                !data_buf.is_empty()
            } else {
                if let Some(rest) = trimmed_line.strip_prefix("data:") {
                    if !data_buf.is_empty() {
                        data_buf.push('\n');
                    }
                    data_buf.push_str(rest.strip_prefix(' ').unwrap_or(rest));
                }
                false
            };

            if flush_event {
                let frame = std::mem::take(&mut data_buf);
                if !messages_api && frame.trim() == "[DONE]" {
                    completed = true;
                    break;
                }
                let part = extract_stream_content(&frame, messages_api)?;
                validate_finish_reason(part.finish_reason.as_deref())?;
                completed |= part.completed || (!messages_api && part.finish_reason.is_some());
                if let Some(chunk) = part.text {
                    if !chunk.is_empty() {
                        if !chunk.trim().is_empty() {
                            saw_text = true;
                        }
                        full_text.push_str(&chunk);
                        on_chunk(&chunk);
                    }
                }
                if part.completed {
                    break;
                }
            }

            if is_eof {
                break;
            }
        }

        if cancel.is_cancelled() {
            return Err(AiError::Cancelled);
        }
        if !completed {
            return Err(AiError::Http {
                status: None,
                message: "The stream ended before its completion event. The incomplete response was not saved.".to_string(),
            });
        }
        if !saw_text {
            return Err(AiError::Validation(
                "The API returned no final text. Check the API protocol and output/thinking token limits."
                    .to_string(),
            ));
        }

        Ok(full_text)
    }
}

struct StreamPart {
    text: Option<String>,
    finish_reason: Option<String>,
    completed: bool,
}

fn extract_stream_content(json_str: &str, messages_api: bool) -> Result<StreamPart, AiError> {
    let val: Value = serde_json::from_str(json_str).map_err(|e| AiError::Parse(e.to_string()))?;
    let obj = val
        .as_object()
        .ok_or_else(|| AiError::Parse("Expected an SSE object.".to_string()))?;

    let event_type = obj.get("type").and_then(|v| v.as_str());
    if let Some(err_val) = obj.get("error") {
        if !err_val.is_null() {
            let err: ApiError = serde_json::from_value(err_val.clone()).unwrap_or_default();
            return Err(AiError::Http {
                status: None,
                message: format_api_error(&err),
            });
        }
    }
    if event_type == Some("error") {
        return Err(AiError::Http {
            status: None,
            message: "The API reported a streaming error.".to_string(),
        });
    }

    if messages_api {
        let mut text: Option<String> = None;
        let mut delta_type: Option<&str> = None;
        let mut finish_reason: Option<String> = None;

        if let Some(block) = obj
            .get("delta")
            .or_else(|| obj.get("content_block"))
            .and_then(|v| v.as_object())
        {
            text = block
                .get("text")
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned);
            delta_type = block.get("type").and_then(|v| v.as_str());
            finish_reason = block
                .get("stop_reason")
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned);
        }

        let keep_text = (event_type == Some("content_block_delta")
            && delta_type == Some("text_delta"))
            || (event_type == Some("content_block_start") && delta_type == Some("text"));

        Ok(StreamPart {
            text: if keep_text { text } else { None },
            finish_reason,
            completed: event_type == Some("message_stop"),
        })
    } else {
        let mut text: Option<String> = None;
        let mut finish_reason: Option<String> = None;

        if let Some(choices) = obj.get("choices") {
            let arr = choices
                .as_array()
                .ok_or_else(|| AiError::Parse("Expected choices array.".to_string()))?;
            if let Some(first) = arr.first() {
                let choice_obj = first
                    .as_object()
                    .ok_or_else(|| AiError::Parse("Expected choice object.".to_string()))?;
                finish_reason = choice_obj
                    .get("finish_reason")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned);
                if let Some(delta) = choice_obj.get("delta") {
                    let delta_obj = delta
                        .as_object()
                        .ok_or_else(|| AiError::Parse("Expected delta object.".to_string()))?;
                    text = delta_obj
                        .get("content")
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned);
                }
            }
        }

        Ok(StreamPart {
            text,
            finish_reason,
            completed: false,
        })
    }
}

fn validate_finish_reason(reason: Option<&str>) -> Result<(), AiError> {
    match reason {
        Some("length" | "max_tokens" | "model_context_window_exceeded") => Err(AiError::Validation(
            "The response reached a token limit. Review the output-token parameter, token limit, and thinking budget; the incomplete response was not saved."
                .to_string(),
        )),
        Some("tool_calls" | "function_call" | "tool_use" | "pause_turn") => Err(AiError::Validation(
            "The model requested tools or another turn instead of completing a text response."
                .to_string(),
        )),
        Some("content_filter") => Err(AiError::Validation(
            "The response was blocked by the model's content filter.".to_string(),
        )),
        _ => Ok(()),
    }
}

fn require_text(text: Option<String>) -> Result<String, AiError> {
    match text {
        Some(t) if !t.trim().is_empty() => Ok(t),
        _ => Err(AiError::Validation(
            "The API returned no final text. Check the API protocol and output/thinking token limits."
                .to_string(),
        )),
    }
}

fn map_http_error(err: HttpError) -> AiError {
    match err {
        HttpError::Cancelled => AiError::Cancelled,
        HttpError::Timeout => AiError::Timeout,
        HttpError::Transport(msg) => AiError::Http {
            status: None,
            message: msg,
        },
        HttpError::Status { status, body } => {
            let parsed_err = serde_json::from_str::<ApiErrorEnvelope>(&body)
                .ok()
                .and_then(|env| env.error);
            let detail = match parsed_err {
                Some(ref api_err) => format_api_error(api_err),
                None => body,
            };
            let message = match status {
                400 => format!(
                    "요청 설정 오류 (400) — 모델의 API 형식과 지원 옵션을 확인해주세요.\n\n{detail}"
                ),
                401 => format!(
                    "인증 실패 (401) — API Key 또는 Microsoft Entra ID 인증 설정을 확인해주세요. (로컬 키 인증이 비활성화된 리소스는 Entra ID를 선택하세요.)\n\n{detail}"
                ),
                403 => format!(
                    "접근 거부 (403) — 리소스 RBAC 역할(Cognitive Services OpenAI User / Foundry User) 및 모델 사용 권한을 확인해주세요.\n\n{detail}"
                ),
                404 => format!(
                    "배포 또는 엔드포인트 오류 (404) — API 형식과 배포 이름을 확인해주세요.\n\n{detail}"
                ),
                429 => format!("요청 한도 초과 (429) — 잠시 후 다시 시도해주세요.\n\n{detail}"),
                s if s >= 500 => {
                    format!("서버 오류 ({s}) — 잠시 후 다시 시도해주세요.\n\n{detail}")
                }
                s => format!("API 오류 ({s})\n\n{detail}"),
            };
            AiError::Http {
                status: Some(status),
                message,
            }
        }
    }
}

fn format_api_error(err: &ApiError) -> String {
    let msg = err.message.as_deref().unwrap_or("");
    let ty = err.r#type.as_deref().unwrap_or("");
    let code = match &err.code {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(other) if !other.is_null() => other.to_string(),
        _ => String::new(),
    };
    let param = err.param.as_deref().unwrap_or("");
    format!("{msg}\n{ty} {code}\n{param}").trim().to_string()
}

fn map_entra_token_error(err: HttpError) -> AiError {
    match err {
        HttpError::Cancelled => AiError::Cancelled,
        HttpError::Timeout => AiError::Timeout,
        HttpError::Transport(msg) => AiError::Http {
            status: None,
            message: format!("Entra ID 토큰 요청 실패 — 네트워크 연결을 확인해주세요.\n\n{msg}"),
        },
        HttpError::Status { status, body } => {
            let detail = serde_json::from_str::<EntraTokenResponse>(&body)
                .ok()
                .and_then(|r| match (r.error, r.error_description) {
                    (Some(code), Some(desc)) => Some(format!("{code}: {desc}")),
                    (Some(code), None) => Some(code),
                    (None, Some(desc)) => Some(desc),
                    (None, None) => None,
                })
                .unwrap_or(body);
            AiError::Http {
                status: Some(status),
                message: format!(
                    "Entra ID 토큰 발급 실패 ({status}) — Tenant ID, Client ID, Client Secret을 확인해주세요.\n\n{detail}"
                ),
            }
        }
    }
}

fn map_azure_cli_error(err: AzureCliError) -> AiError {
    match err {
        AzureCliError::Cancelled => AiError::Cancelled,
        AzureCliError::Timeout => AiError::Timeout,
        AzureCliError::NotFound => AiError::Validation(
            "Azure CLI(az)를 찾을 수 없습니다 — Azure CLI를 설치한 뒤 `az login`으로 로그인해주세요."
                .to_string(),
        ),
        AzureCliError::InvalidArgument(msg) => AiError::Validation(msg),
        AzureCliError::Spawn(msg) => AiError::Http {
            status: None,
            message: format!("Azure CLI 실행 실패 — {msg}"),
        },
        AzureCliError::Failed { stderr, .. } => AiError::Http {
            status: None,
            message: format!(
                "Azure CLI 토큰 발급 실패 — `az login`으로 다시 로그인하고 테넌트 접근 권한을 확인해주세요.\n\n{stderr}"
            )
            .trim()
            .to_string(),
        },
        AzureCliError::Parse(msg) => AiError::Parse(msg),
    }
}

fn is_valid_entra_tenant(tenant: &str) -> bool {
    if tenant.is_empty() || tenant.len() > 128 {
        return false;
    }
    if matches!(
        tenant.to_ascii_lowercase().as_str(),
        "common" | "consumers" | "organizations"
    ) {
        return false;
    }
    !tenant.starts_with('.')
        && !tenant.ends_with('.')
        && !tenant.contains("..")
        && tenant
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
}

fn is_valid_entra_client_id(client_id: &str) -> bool {
    !client_id.is_empty()
        && client_id.len() <= 128
        && client_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

fn is_loopback_url(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    bare.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn ends_with_ignore_ascii_case(haystack: &str, suffix: &str) -> bool {
    haystack.len() >= suffix.len()
        && haystack[haystack.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

fn percent_encode_component(input: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

#[derive(Serialize)]
struct ChatCompletionRequest {
    model: String,
    messages: Vec<ChatMessage>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_completion_tokens: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<ThinkingOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_config: Option<OutputOptions>,
}

#[derive(Serialize)]
struct ThinkingOptions {
    r#type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    budget_tokens: Option<i32>,
}

#[derive(Serialize)]
struct OutputOptions {
    effort: String,
}

#[derive(Serialize, Deserialize)]
struct ChatMessage {
    role: String,
    content: String,
}

#[derive(Deserialize)]
struct ChatCompletionResponse {
    choices: Option<Vec<Choice>>,
    error: Option<ApiError>,
}

#[derive(Deserialize)]
struct Choice {
    message: Option<ChatMessageResponse>,
    finish_reason: Option<String>,
}

#[derive(Deserialize)]
struct ChatMessageResponse {
    content: Option<String>,
}

#[derive(Deserialize)]
struct AnthropicResponse {
    content: Option<Vec<ContentBlock>>,
    stop_reason: Option<String>,
    error: Option<ApiError>,
}

#[derive(Deserialize)]
struct ContentBlock {
    r#type: Option<String>,
    text: Option<String>,
}

#[derive(Deserialize)]
struct ApiErrorEnvelope {
    error: Option<ApiError>,
}

#[derive(Default, Deserialize)]
struct ApiError {
    message: Option<String>,
    r#type: Option<String>,
    param: Option<String>,
    code: Option<Value>,
}

#[derive(Default, Deserialize)]
struct EntraTokenResponse {
    access_token: Option<String>,
    expires_in: Option<u64>,
    error: Option<String>,
    error_description: Option<String>,
}
