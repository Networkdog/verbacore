use serde_json::Value;
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use verbacore::i18n::{LocalizationService, ALL_STRING_KEYS};
use verbacore::models::{
    ApiProvider, AppSettings, AzureAuthMode, InferenceProtocol, InstructionRole, LookupMode,
    OutputTokenParameter, ReasoningMode, UiLanguage,
};
use verbacore::platform::hooks::CapsLockService;
use verbacore::platform::uia::{
    normalize_selected_text, read_excel_from_model, read_powerpoint_from_model,
    read_word_from_model, OfficeObjectModel,
};
use verbacore::services::ai::{AiError, HttpTransport, OpenAiService};
use verbacore::services::cache::LookupCacheService;
use verbacore::services::dpapi;
use verbacore::services::history::HistoryService;
use verbacore::services::markdown::{
    blocks_to_plain_text, normalize_markdown, parse_markdown_blocks, strip_echoed_title, MdBlock,
};
use verbacore::services::prompt::PromptBuilder;
use verbacore::services::settings::SettingsService;
use verbacore::services::updater::is_newer;
use verbacore::services::winhttp::{CancelToken, HttpError};
use verbacore::ui::d2d::D2dEngine;
use verbacore::ui::settings_window::{render_settings_offscreen, SettingsViewModel};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

#[derive(Default)]
struct RecordedRequest {
    url: String,
    key_header: String,
    anthropic_version: Option<String>,
    body_json: String,
}

struct MockCompletionTransport {
    recorded: Mutex<Option<RecordedRequest>>,
    request_count: AtomicUsize,
    response_body: Option<String>,
    response_status: u16,
}

impl MockCompletionTransport {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            recorded: Mutex::new(None),
            request_count: AtomicUsize::new(0),
            response_body: None,
            response_status: 200,
        })
    }

    fn with_body(body: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            recorded: Mutex::new(None),
            request_count: AtomicUsize::new(0),
            response_body: Some(body.into()),
            response_status: 200,
        })
    }

    fn with_status(status: u16, body: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            recorded: Mutex::new(None),
            request_count: AtomicUsize::new(0),
            response_body: Some(body.into()),
            response_status: status,
        })
    }

    fn count(&self) -> usize {
        self.request_count.load(Ordering::SeqCst)
    }

    fn last_request(&self) -> RecordedRequest {
        let guard = self.recorded.lock().unwrap();
        let r = guard.as_ref().expect("No request recorded");
        RecordedRequest {
            url: r.url.clone(),
            key_header: r.key_header.clone(),
            anthropic_version: r.anthropic_version.clone(),
            body_json: r.body_json.clone(),
        }
    }
}

impl HttpTransport for MockCompletionTransport {
    fn post(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: &[u8],
        cancel: &CancelToken,
    ) -> Result<Box<dyn Read + Send>, HttpError> {
        if cancel.is_cancelled() {
            return Err(HttpError::Cancelled);
        }
        self.request_count.fetch_add(1, Ordering::SeqCst);
        let body_json = String::from_utf8_lossy(body).into_owned();
        let key_header = if headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("x-api-key"))
        {
            "x-api-key"
        } else if headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("api-key"))
        {
            "api-key"
        } else {
            "Authorization"
        }
        .to_string();
        let anthropic_version = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("anthropic-version"))
            .map(|(_, v)| v.clone());

        *self.recorded.lock().unwrap() = Some(RecordedRequest {
            url: url.to_string(),
            key_header,
            anthropic_version,
            body_json: body_json.clone(),
        });

        if !(200..300).contains(&self.response_status) {
            return Err(HttpError::Status {
                status: self.response_status,
                body: self.response_body.clone().unwrap_or_default(),
            });
        }

        let payload: Value = serde_json::from_str(&body_json).unwrap();
        let is_stream = payload
            .get("stream")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let is_messages = url.ends_with("/messages");

        let default_body = if is_messages {
            if is_stream {
                "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n"
            } else {
                r#"{"type":"message","content":[{"type":"thinking","thinking":"not displayed"},{"type":"text","text":"o"},{"type":"text","text":"k"}]}"#
            }
        } else if is_stream {
            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n"
        } else {
            r#"{"choices":[{"message":{"content":"ok"}}]}"#
        };

        let out = self
            .response_body
            .clone()
            .unwrap_or_else(|| default_body.to_string());
        Ok(Box::new(Cursor::new(out.into_bytes())))
    }
}

#[test]
fn api_model_default_temperature_and_heuristics_parity() {
    let models = [
        "gpt-6",
        "gpt-6-mini",
        "gpt-6.1",
        "GPT-6",
        "gpt-5.2",
        "o3-mini",
        "gpt-4o-mini",
        "custom-model",
        "production-deployment",
        "DeepSeek-R1",
        "Kimi-K2.5",
    ];
    let mut checked = 0usize;

    for model in models {
        for effort in ["none", "", "low"] {
            for stream in [false, true] {
                let settings = Arc::new(SettingsService::in_memory());
                settings.update(|s| {
                    s.model = model.to_string();
                    s.reasoning_effort = effort.to_string();
                });
                let transport = MockCompletionTransport::new();
                let svc = OpenAiService::with_transport(transport.clone(), settings);
                let cancel = CancelToken::new();

                let text = if stream {
                    let mut buf = String::new();
                    let full = svc
                        .stream_completion(
                            "hello",
                            LookupMode::Dictionary,
                            "Korean",
                            "English",
                            &cancel,
                            |c| buf.push_str(c),
                        )
                        .unwrap();
                    assert_eq!(buf, full);
                    full
                } else {
                    svc.get_completion(
                        "hello",
                        LookupMode::Dictionary,
                        "Korean",
                        "English",
                        &cancel,
                    )
                    .unwrap()
                };

                assert_eq!(text, "ok");
                assert_eq!(transport.count(), 1);
                let req = transport.last_request();
                let root: Value = serde_json::from_str(&req.body_json).unwrap();

                assert!(root.get("temperature").is_none());
                assert!(root.get("max_tokens").is_none());
                assert!(root.get("max_completion_tokens").is_none());
                assert_eq!(root["model"].as_str(), Some(model));
                assert_eq!(root["stream"].as_bool(), Some(stream));
                assert_eq!(root["messages"][0]["role"].as_str(), Some("system"));

                let is_reasoning = !effort.is_empty() && effort != "none";
                if is_reasoning {
                    assert_eq!(root["reasoning_effort"].as_str(), Some(effort));
                } else {
                    assert!(root.get("reasoning_effort").is_none());
                }
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 66);
}

#[test]
fn api_protocol_endpoint_and_auth_parity() {
    let cases = [
        (
            ApiProvider::OpenAI,
            InferenceProtocol::ChatCompletions,
            "",
            "https://api.openai.com/v1/chat/completions",
            "Authorization",
        ),
        (
            ApiProvider::Google,
            InferenceProtocol::ChatCompletions,
            "",
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions",
            "Authorization",
        ),
        (
            ApiProvider::OpenRouter,
            InferenceProtocol::ChatCompletions,
            "",
            "https://openrouter.ai/api/v1/chat/completions",
            "Authorization",
        ),
        (
            ApiProvider::AzureOpenAI,
            InferenceProtocol::ChatCompletions,
            "https://sample.openai.azure.com",
            "https://sample.openai.azure.com/openai/deployments/production/chat/completions?api-version=2024-10-21",
            "api-key",
        ),
        (
            ApiProvider::Anthropic,
            InferenceProtocol::ChatCompletions,
            "",
            "https://api.anthropic.com/v1/messages",
            "x-api-key",
        ),
        (
            ApiProvider::Foundry,
            InferenceProtocol::ChatCompletions,
            "https://sample.services.ai.azure.com/",
            "https://sample.services.ai.azure.com/openai/v1/chat/completions",
            "api-key",
        ),
        (
            ApiProvider::Foundry,
            InferenceProtocol::ChatCompletions,
            "https://sample.openai.azure.com/openai/v1/",
            "https://sample.openai.azure.com/openai/v1/chat/completions",
            "api-key",
        ),
        (
            ApiProvider::Foundry,
            InferenceProtocol::AnthropicMessages,
            "https://sample.services.ai.azure.com",
            "https://sample.services.ai.azure.com/anthropic/v1/messages",
            "x-api-key",
        ),
        (
            ApiProvider::Foundry,
            InferenceProtocol::AnthropicMessages,
            "https://sample.services.ai.azure.com/anthropic",
            "https://sample.services.ai.azure.com/anthropic/v1/messages",
            "x-api-key",
        ),
        (
            ApiProvider::Custom,
            InferenceProtocol::ChatCompletions,
            "http://localhost:8080/v1/chat/completions",
            "http://localhost:8080/v1/chat/completions",
            "Authorization",
        ),
        (
            ApiProvider::Custom,
            InferenceProtocol::AnthropicMessages,
            "https://proxy.example.com/anthropic/v1/messages",
            "https://proxy.example.com/anthropic/v1/messages",
            "x-api-key",
        ),
    ];

    for (provider, protocol, endpoint, expected_url, expected_header) in cases {
        for stream in [false, true] {
            let settings = Arc::new(SettingsService::in_memory());
            settings.update(|s| {
                s.provider = provider;
                s.protocol = protocol;
                s.azure_endpoint = endpoint.to_string();
                s.custom_endpoint = endpoint.to_string();
                s.model = "production".to_string();
                s.api_key = "test-key".to_string();
            });
            let transport = MockCompletionTransport::new();
            let svc = OpenAiService::with_transport(transport.clone(), settings);
            let cancel = CancelToken::new();

            let out = if stream {
                svc.stream_completion(
                    "hello",
                    LookupMode::Dictionary,
                    "Korean",
                    "English",
                    &cancel,
                    |_| {},
                )
                .unwrap()
            } else {
                svc.get_completion(
                    "hello",
                    LookupMode::Dictionary,
                    "Korean",
                    "English",
                    &cancel,
                )
                .unwrap()
            };

            let req = transport.last_request();
            let root: Value = serde_json::from_str(&req.body_json).unwrap();
            assert_eq!(req.url, expected_url);
            assert_eq!(req.key_header, expected_header);
            assert_eq!(out, "ok");
            assert_eq!(root["model"].as_str(), Some("production"));

            if expected_url.ends_with("/messages") {
                assert_eq!(req.anthropic_version.as_deref(), Some("2023-06-01"));
                assert!(root.get("system").is_some());
                assert!(root.get("max_tokens").is_some());
                assert!(root.get("max_completion_tokens").is_none());
                assert_eq!(root["messages"].as_array().unwrap().len(), 1);
            }
        }
    }
}

#[test]
fn api_explicit_options_and_preflight_rejections_parity() {
    let valid_cases = [
        (
            InferenceProtocol::ChatCompletions,
            ReasoningMode::ModelDefault,
            "high",
            OutputTokenParameter::ModelDefault,
            InstructionRole::System,
        ),
        (
            InferenceProtocol::ChatCompletions,
            ReasoningMode::OpenAiEffort,
            "none",
            OutputTokenParameter::MaxCompletionTokens,
            InstructionRole::Developer,
        ),
        (
            InferenceProtocol::ChatCompletions,
            ReasoningMode::OpenAiEffort,
            "low",
            OutputTokenParameter::MaxCompletionTokens,
            InstructionRole::System,
        ),
        (
            InferenceProtocol::ChatCompletions,
            ReasoningMode::ThinkingEnabled,
            "default",
            OutputTokenParameter::MaxTokens,
            InstructionRole::User,
        ),
        (
            InferenceProtocol::ChatCompletions,
            ReasoningMode::ThinkingDisabled,
            "default",
            OutputTokenParameter::MaxTokens,
            InstructionRole::System,
        ),
        (
            InferenceProtocol::AnthropicMessages,
            ReasoningMode::ModelDefault,
            "default",
            OutputTokenParameter::ModelDefault,
            InstructionRole::System,
        ),
        (
            InferenceProtocol::AnthropicMessages,
            ReasoningMode::AnthropicAdaptive,
            "high",
            OutputTokenParameter::MaxTokens,
            InstructionRole::System,
        ),
        (
            InferenceProtocol::AnthropicMessages,
            ReasoningMode::AnthropicBudgeted,
            "default",
            OutputTokenParameter::MaxTokens,
            InstructionRole::System,
        ),
        (
            InferenceProtocol::AnthropicMessages,
            ReasoningMode::ThinkingDisabled,
            "default",
            OutputTokenParameter::ModelDefault,
            InstructionRole::System,
        ),
    ];

    for (proto, mode, effort, limit, role) in valid_cases {
        for stream in [false, true] {
            let settings = Arc::new(SettingsService::in_memory());
            settings.update(|s| {
                s.provider = ApiProvider::Foundry;
                s.azure_endpoint = "https://sample.services.ai.azure.com".to_string();
                s.protocol = proto;
                s.reasoning_mode = Some(mode);
                s.reasoning_effort = effort.to_string();
                s.token_limit_parameter = limit;
                s.instruction_role = role;
            });
            let transport = MockCompletionTransport::new();
            let svc = OpenAiService::with_transport(transport.clone(), settings);
            let cancel = CancelToken::new();

            if stream {
                svc.stream_completion(
                    "hello",
                    LookupMode::Dictionary,
                    "Korean",
                    "English",
                    &cancel,
                    |_| {},
                )
                .unwrap();
            } else {
                svc.get_completion(
                    "hello",
                    LookupMode::Dictionary,
                    "Korean",
                    "English",
                    &cancel,
                )
                .unwrap();
            }

            let root: Value = serde_json::from_str(&transport.last_request().body_json).unwrap();
            let messages_api = proto == InferenceProtocol::AnthropicMessages;
            assert!(root.get("temperature").is_none());
            assert_eq!(
                root.get("max_tokens").is_some(),
                messages_api || limit == OutputTokenParameter::MaxTokens
            );
            assert_eq!(
                root.get("max_completion_tokens").is_some(),
                !messages_api && limit == OutputTokenParameter::MaxCompletionTokens
            );
            assert_eq!(
                root.get("reasoning_effort").is_some(),
                mode == ReasoningMode::OpenAiEffort
            );
            assert_eq!(
                root.get("output_config").is_some(),
                mode == ReasoningMode::AnthropicAdaptive
            );
            if !messages_api {
                assert_eq!(
                    root["messages"][0]["role"].as_str(),
                    Some(role.to_string().to_lowercase().as_str())
                );
            }
            if role == InstructionRole::User {
                assert_eq!(root["messages"].as_array().unwrap().len(), 1);
            }
        }
    }

    type SettingsMutator = fn(&mut AppSettings);
    let invalid_mutators: &[SettingsMutator] = &[
        |s| {
            s.provider = ApiProvider::Anthropic;
            s.reasoning_mode = Some(ReasoningMode::OpenAiEffort);
        },
        |s| {
            s.provider = ApiProvider::Anthropic;
            s.reasoning_mode = Some(ReasoningMode::ThinkingEnabled);
        },
        |s| {
            s.reasoning_mode = Some(ReasoningMode::AnthropicAdaptive);
        },
        |s| {
            s.reasoning_mode = Some(ReasoningMode::AnthropicBudgeted);
        },
        |s| {
            s.provider = ApiProvider::Anthropic;
            s.token_limit_parameter = OutputTokenParameter::MaxCompletionTokens;
        },
        |s| {
            s.provider = ApiProvider::Anthropic;
            s.reasoning_mode = Some(ReasoningMode::AnthropicBudgeted);
            s.thinking_budget_tokens = 10;
        },
        |s| {
            s.provider = ApiProvider::Anthropic;
            s.reasoning_mode = Some(ReasoningMode::AnthropicBudgeted);
            s.thinking_budget_tokens = s.max_output_tokens;
        },
        |s| {
            s.max_output_tokens = 0;
        },
        |s| {
            s.protocol = InferenceProtocol::from_i32(999);
        },
        |s| {
            s.provider = ApiProvider::Foundry;
            s.azure_endpoint =
                "https://sample.services.ai.azure.com/api/projects/project".to_string();
        },
        |s| {
            s.provider = ApiProvider::Foundry;
            s.azure_endpoint =
                "https://sample.services.ai.azure.com/anthropic/v1/messages".to_string();
        },
        |s| {
            s.provider = ApiProvider::Custom;
            s.custom_endpoint = "http://example.com".to_string();
        },
        |s| {
            s.provider = ApiProvider::Custom;
            s.custom_endpoint = "https://user:secret@example.com".to_string();
        },
        |s| {
            s.provider = ApiProvider::Custom;
            s.custom_endpoint = "https://example.com?api-key=secret".to_string();
        },
        |s| {
            s.provider = ApiProvider::Custom;
            s.custom_endpoint = "https://example.com#fragment".to_string();
        },
        |s| {
            s.model = " ".to_string();
        },
    ];

    assert_eq!(invalid_mutators.len(), 16);
    for mutate in invalid_mutators {
        let settings = Arc::new(SettingsService::in_memory());
        settings.update(mutate);
        let transport = MockCompletionTransport::new();
        let svc = OpenAiService::with_transport(transport.clone(), settings);
        let res = svc.get_completion(
            "hello",
            LookupMode::Dictionary,
            "Korean",
            "English",
            &CancelToken::new(),
        );
        assert!(matches!(res, Err(AiError::Validation(_))));
        assert_eq!(transport.count(), 0);
    }
}

#[test]
fn api_sse_streaming_errors_and_cancellation_parity() {
    let cases: &[(InferenceProtocol, bool, &str, Option<&str>)] = &[
        (
            InferenceProtocol::ChatCompletions,
            true,
            "data:{\"choices\":[{\"delta\":{\"reasoning_content\":\"hidden\"}}]}\n\ndata: {\"metadata\":{\"content\":\"not an answer\"},\ndata: \"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata:[DONE]\n\n",
            Some("ok"),
        ),
        (
            InferenceProtocol::AnthropicMessages,
            true,
            "event: content_block_delta\ndata: {\"delta\":{\"text\":\"o\",\"type\":\"text_delta\"},\"type\":\"content_block_delta\"}\n\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"hidden\"}}\n\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{}\",\"text\":\"not an answer\"}}\n\ndata: {\"type\":\"ping\"}\n\ndata: {\"type\":\"future_event\",\"content\":\"not an answer\"}\n\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"k\"}}\n\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n",
            Some("ok"),
        ),
        (
            InferenceProtocol::ChatCompletions,
            false,
            r#"{"choices":[{"message":{"content":"","reasoning_content":"hidden"},"finish_reason":"stop"}]}"#,
            None,
        ),
        (
            InferenceProtocol::AnthropicMessages,
            false,
            r#"{"type":"message","content":[{"type":"thinking","thinking":"hidden"}],"stop_reason":"end_turn"}"#,
            None,
        ),
        (
            InferenceProtocol::ChatCompletions,
            false,
            r#"{"choices":[{"message":{"content":"partial"},"finish_reason":"length"}]}"#,
            None,
        ),
        (
            InferenceProtocol::AnthropicMessages,
            false,
            r#"{"content":[{"type":"text","text":"partial"}],"stop_reason":"max_tokens"}"#,
            None,
        ),
        (
            InferenceProtocol::AnthropicMessages,
            false,
            r#"{"content":[{"type":"text","text":"partial"}],"stop_reason":"tool_use"}"#,
            None,
        ),
        (
            InferenceProtocol::ChatCompletions,
            true,
            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
            None,
        ),
        (
            InferenceProtocol::ChatCompletions,
            true,
            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n",
            None,
        ),
        (
            InferenceProtocol::AnthropicMessages,
            true,
            "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n",
            None,
        ),
        (
            InferenceProtocol::ChatCompletions,
            true,
            "data: {\"error\":{\"code\":400,\"message\":\"unsupported parameter\",\"param\":\"thinking\"}}\n\n",
            None,
        ),
        (InferenceProtocol::ChatCompletions, true, "data: [DONE]\n\n", None),
        (
            InferenceProtocol::AnthropicMessages,
            true,
            "data: {\"type\":\"message_stop\"}\n\n",
            None,
        ),
        (
            InferenceProtocol::ChatCompletions,
            true,
            "data: {invalid}\n\ndata: [DONE]\n\n",
            None,
        ),
    ];

    for &(proto, stream, body, expected) in cases {
        let settings = Arc::new(SettingsService::in_memory());
        settings.update(|s| {
            s.provider = ApiProvider::Foundry;
            s.azure_endpoint = "https://sample.services.ai.azure.com".to_string();
            s.protocol = proto;
        });
        let transport = MockCompletionTransport::with_body(body);
        let svc = OpenAiService::with_transport(transport.clone(), settings);
        let cancel = CancelToken::new();

        let res = if stream {
            svc.stream_completion(
                "hello",
                LookupMode::Dictionary,
                "Korean",
                "English",
                &cancel,
                |_| {},
            )
        } else {
            svc.get_completion(
                "hello",
                LookupMode::Dictionary,
                "Korean",
                "English",
                &cancel,
            )
        };

        assert_eq!(transport.count(), 1);
        match expected {
            Some(exp) => assert_eq!(res.unwrap(), exp),
            None => assert!(res.is_err()),
        }
    }

    // Structured HTTP 400 error check
    let err_transport = MockCompletionTransport::with_status(
        400,
        r#"{"error":{"message":"Unsupported value","type":"invalid_request_error","param":"thinking","code":"unsupported_value"}}"#,
    );
    let err_svc = OpenAiService::with_transport(
        err_transport.clone(),
        Arc::new(SettingsService::in_memory()),
    );
    let err = err_svc
        .get_completion(
            "hello",
            LookupMode::Dictionary,
            "Korean",
            "English",
            &CancelToken::new(),
        )
        .unwrap_err();
    match err {
        AiError::Http {
            status: Some(400),
            message,
        } => {
            assert!(message.contains("thinking"));
            assert!(!message.contains("API Key"));
        }
        other => panic!("Expected HTTP 400 error, got {other:?}"),
    }
    assert_eq!(err_transport.count(), 1);

    // Pre-cancelled token check
    for stream in [false, true] {
        let cancel = CancelToken::new();
        cancel.cancel();
        let transport = MockCompletionTransport::new();
        let svc = OpenAiService::with_transport(
            transport.clone(),
            Arc::new(SettingsService::in_memory()),
        );
        let res = if stream {
            svc.stream_completion(
                "hello",
                LookupMode::Dictionary,
                "Korean",
                "English",
                &cancel,
                |_| {},
            )
        } else {
            svc.get_completion(
                "hello",
                LookupMode::Dictionary,
                "Korean",
                "English",
                &cancel,
            )
        };
        assert!(matches!(res, Err(AiError::Cancelled)));
        assert_eq!(transport.count(), 0);
    }
}

#[test]
fn settings_dpapi_and_cache_boundaries_parity() {
    // DPAPI round-trip
    let secret = "sk-live-secret-키-🔐-1234567890";
    let enc = dpapi::protect_string(secret).expect("DPAPI protect failed");
    assert_ne!(enc, secret);
    assert_eq!(dpapi::unprotect_string(&enc), secret);
    assert_eq!(dpapi::unprotect_string("not-valid-base64!!!"), "");

    // Settings snapshot secrecy & round-trip
    let svc = SettingsService::in_memory();
    svc.update(|s| {
        s.provider = ApiProvider::Foundry;
        s.protocol = InferenceProtocol::AnthropicMessages;
        s.reasoning_mode = Some(ReasoningMode::AnthropicBudgeted);
        s.reasoning_effort = "default".to_string();
        s.max_output_tokens = 16384;
        s.thinking_budget_tokens = 2048;
        s.token_limit_parameter = OutputTokenParameter::MaxTokens;
        s.instruction_role = InstructionRole::User;
        s.model = "production".to_string();
        s.azure_endpoint = "https://sample.services.ai.azure.com".to_string();
        s.api_key = "never-persist-this".to_string();
    });

    let current = svc.get();
    let snapshot = svc.create_save_snapshot();
    let json = serde_json::to_string_pretty(&snapshot).unwrap();
    assert!(!json.contains("never-persist-this"));
    assert!(!snapshot.api_key_protected.is_empty());

    let restored: AppSettings = serde_json::from_str(&json).unwrap();
    assert_eq!(restored.protocol, current.protocol);
    assert_eq!(restored.provider, current.provider);
    assert_eq!(restored.reasoning_mode, current.reasoning_mode);
    assert_eq!(
        restored.token_limit_parameter,
        current.token_limit_parameter
    );
    assert_eq!(restored.thinking_budget_tokens, 2048);
    assert_eq!(restored.max_output_tokens, 16384);
    assert_eq!(restored.instruction_role, current.instruction_role);
    assert_eq!(restored.model, "production");

    // Legacy C# integer-enum JSON compatibility
    let legacy: AppSettings = serde_json::from_str(
        r#"{"provider":1,"model":"existing-deployment","reasoningEffort":"low"}"#,
    )
    .unwrap();
    assert_eq!(legacy.provider, ApiProvider::AzureOpenAI);
    assert_eq!(legacy.reasoning_mode, None);
    assert_eq!(legacy.protocol, InferenceProtocol::ChatCompletions);
    assert_eq!(
        OpenAiService::get_reasoning_mode(&legacy),
        ReasoningMode::OpenAiEffort
    );

    // 8 cache boundary checks
    let orig_key = LookupCacheService::make_key(
        &current,
        LookupMode::Dictionary,
        "Korean",
        "English",
        "Hello",
    );
    assert_eq!(
        orig_key,
        LookupCacheService::make_key(
            &restored,
            LookupMode::Dictionary,
            "Korean",
            "English",
            " hello "
        )
    );

    type MutFn = fn(&mut AppSettings);
    let mutations: &[MutFn] = &[
        |o| o.azure_endpoint = "https://another.services.ai.azure.com".to_string(),
        |o| o.protocol = InferenceProtocol::ChatCompletions,
        |o| o.instruction_role = InstructionRole::Developer,
        |o| o.reasoning_mode = Some(ReasoningMode::ModelDefault),
        |o| o.reasoning_effort = "high".to_string(),
        |o| o.token_limit_parameter = OutputTokenParameter::MaxCompletionTokens,
        |o| o.max_output_tokens = 32768,
        |o| o.thinking_budget_tokens = 4096,
    ];
    for m in mutations {
        let mut changed = restored.clone();
        m(&mut changed);
        assert_ne!(
            LookupCacheService::make_key(
                &changed,
                LookupMode::Dictionary,
                "Korean",
                "English",
                "Hello"
            ),
            orig_key
        );
    }
}

#[test]
fn prompt_markdown_updater_and_i18n_parity() {
    assert_eq!(
        PromptBuilder::auto_select_mode("serendipity"),
        LookupMode::Dictionary
    );
    assert_eq!(
        PromptBuilder::auto_select_mode("break the ice"),
        LookupMode::Dictionary
    );
    assert_eq!(
        PromptBuilder::auto_select_mode("This sentence has more than three words."),
        LookupMode::Translate
    );
    assert_eq!(
        PromptBuilder::auto_select_mode("https://github.com/Networkdog/verbacore"),
        LookupMode::Assist
    );
    assert_eq!(
        PromptBuilder::auto_select_mode(r"C:\Windows\System32\drivers\etc\hosts"),
        LookupMode::Assist
    );
    assert_eq!(
        PromptBuilder::auto_select_mode("fn main() { let x = 1; println!(\"{x}\"); }"),
        LookupMode::Assist
    );
    assert_eq!(
        PromptBuilder::auto_select_mode("{\"provider\": 0, \"model\": \"gpt-4o\"}"),
        LookupMode::Assist
    );

    // Markdown fence unwrapping & echoed title stripping
    let wrapped = "```markdown\n## intrusion\n\n`/ɪnˈtruːʒən/` **명사** 침입\n```";
    let unwrapped = normalize_markdown(wrapped);
    assert!(unwrapped.starts_with("## intrusion"));
    let stripped = strip_echoed_title(&unwrapped, Some("Intrusion"));
    assert_eq!(stripped, "`/ɪnˈtruːʒən/` **명사** 침입\n");

    // Mid-stream echoed heading prefix stripping
    assert_eq!(strip_echoed_title("## intr", Some("intrusion")), "");

    // Code block language preserved
    let py = "```python\ndef hello():\n    return 42\n```";
    assert_eq!(normalize_markdown(py), py);
    let blocks = parse_markdown_blocks(py);
    assert!(matches!(&blocks[0], MdBlock::CodeBlock { lang, .. } if lang == "python"));
    assert!(blocks_to_plain_text(&blocks).contains("def hello():"));

    // Semver updater check
    assert!(is_newer("0.3.0", "0.2.0"));
    assert!(is_newer("v1.0.0-beta1", "0.9.9"));
    assert!(!is_newer("0.2.0", "0.2.0"));

    // All 4 UI languages have non-empty strings for every key
    for lang in [
        UiLanguage::Korean,
        UiLanguage::English,
        UiLanguage::Chinese,
        UiLanguage::Japanese,
    ] {
        let loc = LocalizationService::new(lang);
        for &key in ALL_STRING_KEYS {
            let val = loc.get(key);
            assert!(
                !val.is_empty() && val != key,
                "Missing translation for {lang:?} / {key}"
            );
        }
    }
}

#[test]
fn office_selection_contracts_and_unicode_truncation() {
    // 2000 UTF-16 surrogate pair safety: 1999 BMP chars + 😀 (2 UTF-16 code units = 2001 total) -> truncates to 1999!
    let long = format!("{}😀tail", "x".repeat(1999));
    assert_eq!(
        normalize_selected_text(Some(&long)).as_deref(),
        Some("x".repeat(1999).as_str())
    );

    #[derive(Default)]
    struct MockOffice {
        ints: HashMap<(usize, &'static str), i32>,
        strs: HashMap<(usize, &'static str), String>,
        objs: HashMap<(usize, &'static str, Vec<i32>), usize>,
    }
    impl OfficeObjectModel for MockOffice {
        fn get_obj(&mut self, obj: usize, prop: &str, args: &[i32]) -> Option<usize> {
            self.objs
                .iter()
                .find(|((o, p, a), _)| *o == obj && *p == prop && a.as_slice() == args)
                .map(|(_, &v)| v)
        }
        fn get_int(&mut self, obj: usize, prop: &str) -> Option<i32> {
            self.ints
                .iter()
                .find(|((o, p), _)| *o == obj && *p == prop)
                .map(|(_, &v)| v)
        }
        fn get_str(&mut self, obj: usize, prop: &str) -> Option<String> {
            self.strs
                .iter()
                .find(|((o, p), _)| *o == obj && *p == prop)
                .map(|(_, v)| v.clone())
        }
    }

    // PowerPoint Type=3 (text) vs Type=2 (shape)
    let mut ppt_text = MockOffice::default();
    ppt_text.objs.insert((0, "Selection", vec![]), 1);
    ppt_text.ints.insert((1, "Type"), 3);
    ppt_text.objs.insert((1, "TextRange", vec![]), 2);
    ppt_text
        .strs
        .insert((2, "Text"), "Selected PPT 한글".to_string());
    assert_eq!(
        read_powerpoint_from_model(&mut ppt_text, 0).as_deref(),
        Some("Selected PPT 한글")
    );

    let mut ppt_shape = MockOffice::default();
    ppt_shape.objs.insert((0, "Selection", vec![]), 1);
    ppt_shape.ints.insert((1, "Type"), 2);
    assert_eq!(read_powerpoint_from_model(&mut ppt_shape, 0), None);

    // Word Start < End vs collapsed
    let mut word = MockOffice::default();
    word.objs.insert((0, "Selection", vec![]), 1);
    word.ints.insert((1, "Start"), 7);
    word.ints.insert((1, "End"), 20);
    word.strs
        .insert((1, "Text"), "Para 1\r\rPara 2\x07cell".to_string());
    assert_eq!(
        read_word_from_model(&mut word, 0).as_deref(),
        Some("Para 1\n\nPara 2\tcell")
    );
    word.ints.insert((1, "End"), 7);
    assert_eq!(read_word_from_model(&mut word, 0), None);

    // Excel 2x2 TSV rectangle
    let mut xl = MockOffice::default();
    xl.objs.insert((0, "Application", vec![]), 1);
    xl.objs.insert((1, "ActiveWindow", vec![]), 2);
    xl.ints.insert((2, "Hwnd"), 0x1234);
    xl.objs.insert((1, "Selection", vec![]), 3);
    xl.objs.insert((3, "Areas", vec![]), 4);
    xl.ints.insert((4, "Count"), 1);
    xl.objs.insert((4, "Item", vec![1]), 5);
    xl.objs.insert((5, "Rows", vec![]), 6);
    xl.ints.insert((6, "Count"), 2);
    xl.objs.insert((5, "Columns", vec![]), 7);
    xl.ints.insert((7, "Count"), 2);
    xl.objs.insert((5, "Cells", vec![]), 8);
    xl.objs.insert((8, "Item", vec![1, 1]), 11);
    xl.objs.insert((8, "Item", vec![1, 2]), 12);
    xl.objs.insert((8, "Item", vec![2, 1]), 21);
    xl.objs.insert((8, "Item", vec![2, 2]), 22);
    xl.strs.insert((11, "Text"), "first".to_string());
    xl.strs.insert((12, "Text"), "second".to_string());
    xl.strs.insert((21, "Text"), "third".to_string());
    xl.strs.insert((22, "Text"), "fourth".to_string());
    assert_eq!(
        read_excel_from_model(&mut xl, 0, 0x1234, &|| false).as_deref(),
        Some("first\tsecond\nthird\tfourth")
    );
}

#[test]
fn capslock_hook_state_machine_repeats_and_cancel_latch() {
    let caps = CapsLockService::new();
    let pressed = Arc::new(AtomicUsize::new(0));
    let released = Arc::new(AtomicUsize::new(0));
    let cancelled = Arc::new(AtomicUsize::new(0));

    let p = Arc::clone(&pressed);
    let r = Arc::clone(&released);
    let c = Arc::clone(&cancelled);
    caps.subscribe(move |ev| match ev {
        verbacore::platform::hooks::HookEvent::CapsLockPressed { .. } => {
            p.fetch_add(1, Ordering::SeqCst);
        }
        verbacore::platform::hooks::HookEvent::QuickTapReleased
        | verbacore::platform::hooks::HookEvent::LongPressReleased => {
            r.fetch_add(1, Ordering::SeqCst);
        }
        verbacore::platform::hooks::HookEvent::HoldCancelled => {
            c.fetch_add(1, Ordering::SeqCst);
        }
        _ => {}
    });

    for _ in 0..200 {
        assert_eq!(caps.simulate_key_event(0x0100, 0x14, false), 1);
    }
    assert_eq!(pressed.load(Ordering::SeqCst), 1);
    assert!(caps.is_caps_down());

    assert_eq!(caps.simulate_key_event(0x0101, 0x14, false), 1);
    assert_eq!(released.load(Ordering::SeqCst), 1);
    assert!(!caps.is_caps_down());

    // Escape cancel latch suppresses auto-repeats and release lookup
    assert_eq!(caps.simulate_key_event(0x0100, 0x14, false), 1);
    assert_eq!(caps.simulate_key_event(0x0100, 0x1B, false), 1);
    for _ in 0..200 {
        assert_eq!(caps.simulate_key_event(0x0100, 0x14, false), 1);
    }
    assert_eq!(caps.simulate_key_event(0x0101, 0x14, false), 1);

    assert_eq!(pressed.load(Ordering::SeqCst), 2);
    assert_eq!(released.load(Ordering::SeqCst), 1);
    assert_eq!(cancelled.load(Ordering::SeqCst), 1);
    assert!(!caps.is_caps_down());
}

#[test]
fn settings_offscreen_render_4_languages_and_state_transitions() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let d2d = D2dEngine::new().expect("D2DEngine init failed");

    for (code, lang) in [
        ("ko", UiLanguage::Korean),
        ("en", UiLanguage::English),
        ("ja", UiLanguage::Japanese),
        ("zh", UiLanguage::Chinese),
    ] {
        let settings = Arc::new(SettingsService::in_memory());
        settings.update(|s| {
            s.provider = ApiProvider::Foundry;
            s.protocol = InferenceProtocol::AnthropicMessages;
            s.model = "my-production-deployment".to_string();
            s.azure_endpoint = "https://sample.services.ai.azure.com".to_string();
            s.reasoning_mode = Some(ReasoningMode::AnthropicBudgeted);
            s.thinking_budget_tokens = 2048;
            s.ui_language = lang;
        });
        let loc = Arc::new(LocalizationService::new(lang));
        let cache = LookupCacheService::in_memory(Arc::clone(&settings));
        let history = Arc::new(HistoryService::in_memory());

        let mut vm = SettingsViewModel::new(
            Arc::clone(&settings),
            Arc::clone(&loc),
            Arc::clone(&cache),
            Arc::clone(&history),
        );
        assert!(
            vm.is_azure() && vm.is_messages() && !vm.is_legacy_azure() && vm.show_thinking_budget()
        );
        assert!(!vm.advanced_expanded);
        vm.advanced_expanded = true;

        // Protocol switch resets incompatible reasoning mode
        vm.set_protocol(InferenceProtocol::ChatCompletions);
        assert!(!vm.is_messages());
        assert_eq!(vm.selected_reasoning_mode, ReasoningMode::ModelDefault);

        // Deployment change resets model-specific overrides
        vm.set_reasoning_mode(ReasoningMode::OpenAiEffort);
        vm.reasoning_effort = "high".to_string();
        vm.set_model("another-deployment".to_string());
        assert_eq!(vm.selected_reasoning_mode, ReasoningMode::ModelDefault);
        assert_eq!(vm.reasoning_effort, "default");

        // Arbitrary custom model preserved on reopen
        vm.set_provider("OpenAI");
        vm.set_model("custom-model-not-in-the-list".to_string());
        let mut copied = AppSettings::default();
        vm.apply_request_settings_to(&mut copied);
        let copied_svc = Arc::new(SettingsService::in_memory());
        copied_svc.update(|s| s.model = copied.model.clone());
        let reopened = SettingsViewModel::new(
            Arc::clone(&copied_svc),
            Arc::clone(&loc),
            LookupCacheService::in_memory(Arc::clone(&copied_svc)),
            Arc::clone(&history),
        );
        assert_eq!(reopened.selected_model, "custom-model-not-in-the-list");

        // Invalid thinking budget rejected without mutating active settings
        vm.set_provider("Microsoft Foundry");
        vm.set_model("my-production-deployment".to_string());
        vm.set_protocol(InferenceProtocol::AnthropicMessages);
        vm.set_reasoning_mode(ReasoningMode::AnthropicBudgeted);
        vm.max_output_tokens = 1000;
        vm.thinking_budget_tokens = 2048;
        assert!(vm.save_settings().is_err());
        assert!(!vm.status_message.is_empty());
        assert_eq!(settings.get().max_output_tokens, 8192);
        vm.status_message.clear();
        vm.max_output_tokens = 8192;

        for width in [480i32, 760i32] {
            let (surface, metrics) =
                render_settings_offscreen(&d2d, &mut vm, width, 900, true).unwrap();
            assert_eq!(surface.pixel_bgra(50, 80)[3], 255);
            assert!(!metrics.is_empty());
            for m in &metrics {
                assert!(
                    m.left >= -1.0 && m.right <= m.view_width + 1.0,
                    "Label overflowed in {code}/{width}: {} ({}..{} > {})",
                    m.text,
                    m.left,
                    m.right,
                    m.view_width
                );
            }
            let out_png =
                std::env::temp_dir().join(format!("VerbaCore-rust-settings-{code}-{width}.png"));
            surface.save_png(&out_png).unwrap();
            assert!(out_png.is_file());
        }
    }
}

#[derive(Clone, Debug)]
struct EntraRecordedCall {
    url: String,
    headers: Vec<(String, String)>,
    body: String,
}

struct MockEntraAndInferenceTransport {
    calls: Mutex<Vec<EntraRecordedCall>>,
    token_calls: AtomicUsize,
    inference_calls: AtomicUsize,
    fail_next_inference_401: std::sync::atomic::AtomicBool,
    token_value: Mutex<String>,
}

impl MockEntraAndInferenceTransport {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            token_calls: AtomicUsize::new(0),
            inference_calls: AtomicUsize::new(0),
            fail_next_inference_401: std::sync::atomic::AtomicBool::new(false),
            token_value: Mutex::new("entra-token-v1".to_string()),
        })
    }

    fn set_token(&self, tok: &str) {
        *self.token_value.lock().unwrap() = tok.to_string();
    }

    fn token_count(&self) -> usize {
        self.token_calls.load(Ordering::SeqCst)
    }

    fn inference_count(&self) -> usize {
        self.inference_calls.load(Ordering::SeqCst)
    }

    fn take_calls(&self) -> Vec<EntraRecordedCall> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }
}

impl HttpTransport for MockEntraAndInferenceTransport {
    fn post(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: &[u8],
        cancel: &CancelToken,
    ) -> Result<Box<dyn Read + Send>, HttpError> {
        if cancel.is_cancelled() {
            return Err(HttpError::Cancelled);
        }
        let body_str = String::from_utf8_lossy(body).into_owned();
        self.calls.lock().unwrap().push(EntraRecordedCall {
            url: url.to_string(),
            headers: headers.to_vec(),
            body: body_str.clone(),
        });

        if url.contains("/oauth2/v2.0/token") {
            self.token_calls.fetch_add(1, Ordering::SeqCst);
            let tok = self.token_value.lock().unwrap().clone();
            let resp =
                format!(r#"{{"token_type":"Bearer","expires_in":3600,"access_token":"{tok}"}}"#);
            return Ok(Box::new(Cursor::new(resp.into_bytes())));
        }

        self.inference_calls.fetch_add(1, Ordering::SeqCst);
        if self.fail_next_inference_401.swap(false, Ordering::SeqCst) {
            return Err(HttpError::Status {
                status: 401,
                body: r#"{"error":{"code":"Unauthorized","message":"Token revoked"}}"#.to_string(),
            });
        }

        let payload: Value = serde_json::from_str(&body_str).unwrap();
        let is_stream = payload
            .get("stream")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let is_messages = url.ends_with("/messages");

        let out = if is_messages {
            if is_stream {
                "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"entra-claude-ok\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n"
            } else {
                r#"{"type":"message","content":[{"type":"text","text":"entra-claude-ok"}]}"#
            }
        } else if is_stream {
            "data: {\"choices\":[{\"delta\":{\"content\":\"entra-aoai-ok\"}}]}\n\ndata: [DONE]\n\n"
        } else {
            r#"{"choices":[{"message":{"content":"entra-aoai-ok"}}]}"#
        };

        Ok(Box::new(Cursor::new(out.as_bytes().to_vec())))
    }
}

#[test]
fn entra_service_principal_auth_token_cache_dpapi_and_ui_parity() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    // 1. Preflight validation rejects missing/unsafe Entra fields before making any network call
    let bad_cases = [
        ("", "245325cc-c15d-465c-af5c-2123a4182661", "sec"),
        ("common", "245325cc-c15d-465c-af5c-2123a4182661", "sec"),
        (
            "organizations",
            "245325cc-c15d-465c-af5c-2123a4182661",
            "sec",
        ),
        ("../evil", "245325cc-c15d-465c-af5c-2123a4182661", "sec"),
        ("f5dba041-0afe-4136-b859-9450eba31ec1", "", "sec"),
        ("f5dba041-0afe-4136-b859-9450eba31ec1", "bad id!", "sec"),
        (
            "f5dba041-0afe-4136-b859-9450eba31ec1",
            "245325cc-c15d-465c-af5c-2123a4182661",
            "   ",
        ),
    ];
    for (tid, cid, sec) in bad_cases {
        let transport = MockEntraAndInferenceTransport::new();
        let settings = Arc::new(SettingsService::in_memory());
        settings.update(|s| {
            s.provider = ApiProvider::AzureOpenAI;
            s.azure_auth_mode = AzureAuthMode::EntraServicePrincipal;
            s.azure_tenant_id = tid.to_string();
            s.azure_client_id = cid.to_string();
            s.azure_client_secret = sec.to_string();
            s.azure_endpoint = "https://aoai.openai.azure.com".to_string();
            s.model = "gpt-5.6-luna".to_string();
        });
        let svc = OpenAiService::with_transport(transport.clone(), settings);
        let err = svc
            .get_completion(
                "hello",
                LookupMode::Dictionary,
                "Korean",
                "English",
                &CancelToken::new(),
            )
            .unwrap_err();
        assert!(matches!(err, AiError::Validation(_)));
        assert_eq!(transport.token_count(), 0);
        assert_eq!(transport.inference_count(), 0);
    }

    // 2. Azure OpenAI OAuth2 client_credentials + token caching + 401 cache eviction + credential rotation
    let transport = MockEntraAndInferenceTransport::new();
    let settings = Arc::new(SettingsService::in_memory());
    settings.update(|s| {
        s.provider = ApiProvider::AzureOpenAI;
        s.azure_auth_mode = AzureAuthMode::EntraServicePrincipal;
        s.azure_tenant_id = "f5dba041-0afe-4136-b859-9450eba31ec1".to_string();
        s.azure_client_id = "245325cc-c15d-465c-af5c-2123a4182661".to_string();
        s.azure_client_secret = "s3cr3t+with/special&chars=1~".to_string();
        s.azure_endpoint = "https://aoai-eus2-poc2.openai.azure.com".to_string();
        s.azure_api_version = "2024-12-01-preview".to_string();
        s.model = "gpt-5.6-luna".to_string();
    });
    assert!(settings.get().has_configured_credentials());

    let svc = OpenAiService::with_transport(transport.clone(), Arc::clone(&settings));
    let cancel = CancelToken::new();

    // First lookup acquires token + calls AOAI with Authorization: Bearer (and NO api-key header)
    let out1 = svc
        .stream_completion(
            "hello",
            LookupMode::Dictionary,
            "Korean",
            "English",
            &cancel,
            |_| {},
        )
        .unwrap();
    assert_eq!(out1, "entra-aoai-ok");
    assert_eq!(transport.token_count(), 1);
    assert_eq!(transport.inference_count(), 1);

    let calls = transport.take_calls();
    assert_eq!(
        calls[0].url,
        "https://login.microsoftonline.com/f5dba041-0afe-4136-b859-9450eba31ec1/oauth2/v2.0/token"
    );
    assert!(calls[0]
        .body
        .contains("scope=https%3A%2F%2Fcognitiveservices.azure.com%2F.default"));
    assert!(calls[0]
        .body
        .contains("client_secret=s3cr3t%2Bwith%2Fspecial%26chars%3D1~"));
    assert!(calls[1]
        .headers
        .iter()
        .any(|(k, v)| k == "Authorization" && v == "Bearer entra-token-v1"));
    assert!(!calls[1]
        .headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("api-key")));

    // Second lookup reuses cached token (token_count stays 1!)
    let out2 = svc
        .get_completion(
            "world",
            LookupMode::Dictionary,
            "Korean",
            "English",
            &cancel,
        )
        .unwrap();
    assert_eq!(out2, "entra-aoai-ok");
    assert_eq!(transport.token_count(), 1);
    assert_eq!(transport.inference_count(), 2);
    let _ = transport.take_calls();

    // HTTP 401 evicts cached token so subsequent lookup fetches a fresh token
    transport
        .fail_next_inference_401
        .store(true, Ordering::SeqCst);
    transport.set_token("entra-token-v2");
    let err401 = svc
        .get_completion(
            "world",
            LookupMode::Dictionary,
            "Korean",
            "English",
            &cancel,
        )
        .unwrap_err();
    assert!(matches!(
        err401,
        AiError::Http {
            status: Some(401),
            ..
        }
    ));

    let out3 = svc
        .get_completion(
            "world",
            LookupMode::Dictionary,
            "Korean",
            "English",
            &cancel,
        )
        .unwrap();
    assert_eq!(out3, "entra-aoai-ok");
    assert_eq!(transport.token_count(), 2);
    let refreshed_calls = transport.take_calls();
    assert!(refreshed_calls
        .last()
        .unwrap()
        .headers
        .iter()
        .any(|(k, v)| k == "Authorization" && v == "Bearer entra-token-v2"));

    // 3. Microsoft Foundry + Anthropic Messages uses https://ai.azure.com/.default + Bearer + anthropic-version
    settings.update(|s| {
        s.provider = ApiProvider::Foundry;
        s.protocol = InferenceProtocol::AnthropicMessages;
        s.azure_endpoint = "https://foundry-res.services.ai.azure.com".to_string();
        s.model = "claude-sonnet-4-6".to_string();
    });
    transport.set_token("foundry-claude-token");
    let claude_out = svc
        .stream_completion(
            "hello",
            LookupMode::Dictionary,
            "Korean",
            "English",
            &cancel,
            |_| {},
        )
        .unwrap();
    assert_eq!(claude_out, "entra-claude-ok");
    let fcalls = transport.take_calls();
    assert!(fcalls[0]
        .body
        .contains("scope=https%3A%2F%2Fai.azure.com%2F.default"));
    assert_eq!(
        fcalls[1].url,
        "https://foundry-res.services.ai.azure.com/anthropic/v1/messages"
    );
    assert!(fcalls[1]
        .headers
        .iter()
        .any(|(k, v)| k == "Authorization" && v == "Bearer foundry-claude-token"));
    assert!(fcalls[1]
        .headers
        .iter()
        .any(|(k, v)| k == "anthropic-version" && v == "2023-06-01"));
    assert!(!fcalls[1]
        .headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("x-api-key")));

    // Sovereign US Gov authority routing
    let mut gov = settings.get();
    gov.azure_endpoint = "https://my-gov.openai.azure.us".to_string();
    assert_eq!(
        OpenAiService::get_entra_token_url(&gov).unwrap(),
        "https://login.microsoftonline.us/f5dba041-0afe-4136-b859-9450eba31ec1/oauth2/v2.0/token"
    );

    // 4. DPAPI round-trip ensures azureClientSecret is never persisted in plaintext
    let tmp_path = std::env::temp_dir().join(format!(
        "verbacore-entra-dpapi-test-{}.json",
        std::process::id()
    ));
    let disk_svc = SettingsService::with_path(tmp_path.clone());
    disk_svc.update(|s| {
        s.provider = ApiProvider::AzureOpenAI;
        s.azure_auth_mode = AzureAuthMode::EntraServicePrincipal;
        s.azure_tenant_id = "f5dba041-0afe-4136-b859-9450eba31ec1".to_string();
        s.azure_client_id = "245325cc-c15d-465c-af5c-2123a4182661".to_string();
        s.azure_client_secret = "super-secret-sp-password-한글".to_string();
    });
    disk_svc.save().unwrap();
    let raw_json = std::fs::read_to_string(&tmp_path).unwrap();
    assert!(!raw_json.contains("super-secret-sp-password"));
    assert!(raw_json.contains("\"azureAuthMode\": 1"));
    assert!(raw_json.contains("\"azureClientSecretProtected\": \""));

    let reloaded_svc = SettingsService::with_path(tmp_path.clone());
    reloaded_svc.load();
    let reloaded = reloaded_svc.get();
    assert_eq!(
        reloaded.azure_auth_mode,
        AzureAuthMode::EntraServicePrincipal
    );
    assert_eq!(
        reloaded.azure_client_secret,
        "super-secret-sp-password-한글"
    );
    let _ = std::fs::remove_file(&tmp_path);

    // 5. SettingsViewModel live Entra credential verification forces fresh token check & caches it
    let verify_transport = MockEntraAndInferenceTransport::new();
    verify_transport.set_token("verified-fresh-token");
    let verify_svc =
        OpenAiService::with_transport(verify_transport.clone(), Arc::clone(&reloaded_svc));
    let loc_ko = Arc::new(LocalizationService::new(UiLanguage::Korean));
    let mut verify_vm = SettingsViewModel::new(
        Arc::clone(&reloaded_svc),
        Arc::clone(&loc_ko),
        LookupCacheService::in_memory(Arc::clone(&reloaded_svc)),
        Arc::new(HistoryService::in_memory()),
    )
    .with_ai(Arc::clone(&verify_svc));
    verify_vm.azure_endpoint = "https://aoai-eus2-poc2.openai.azure.com".to_string();
    verify_vm.selected_model = "gpt-5.6-luna".to_string();
    verify_vm.verify_entra_with(&verify_svc).unwrap();
    assert!(!verify_vm.status_is_error);
    assert_eq!(
        verify_vm.status_message,
        loc_ko.get("Settings_EntraTestSuccess")
    );
    assert_eq!(verify_transport.token_count(), 1);
    assert_eq!(verify_transport.inference_count(), 0);

    // Subsequent lookup reuses the token minted during verify_entra_with without a second OAuth call
    reloaded_svc.update(|s| {
        s.azure_endpoint = "https://aoai-eus2-poc2.openai.azure.com".to_string();
        s.model = "gpt-5.6-luna".to_string();
    });
    let reused = verify_svc
        .get_completion(
            "hello",
            LookupMode::Dictionary,
            "Korean",
            "English",
            &cancel,
        )
        .unwrap();
    assert_eq!(reused, "entra-aoai-ok");
    assert_eq!(verify_transport.token_count(), 1);
    assert_eq!(verify_transport.inference_count(), 1);

    // Rejects verify_entra_with when auth mode is ApiKey
    verify_vm.set_azure_auth_mode(AzureAuthMode::ApiKey);
    assert!(verify_vm.verify_entra_with(&verify_svc).is_err());
    assert!(verify_vm.status_is_error);

    // 6. Offscreen Direct2D Settings render in EntraServicePrincipal mode (AOAI & Foundry) across 4 languages x 2 widths
    let d2d = D2dEngine::new().unwrap();
    for lang in [
        UiLanguage::Korean,
        UiLanguage::English,
        UiLanguage::Japanese,
        UiLanguage::Chinese,
    ] {
        for provider_disp in ["Azure OpenAI", "Microsoft Foundry"] {
            let loc = Arc::new(LocalizationService::new(lang));
            let cache = LookupCacheService::in_memory(Arc::clone(&reloaded_svc));
            let hist = Arc::new(HistoryService::in_memory());
            let mut vm = SettingsViewModel::new(Arc::clone(&reloaded_svc), loc, cache, hist);
            vm.set_provider(provider_disp);
            vm.set_azure_auth_mode(AzureAuthMode::EntraServicePrincipal);
            vm.azure_endpoint = if provider_disp == "Microsoft Foundry" {
                "https://sample.services.ai.azure.com".to_string()
            } else {
                "https://aoai-eus2-poc2.openai.azure.com".to_string()
            };
            vm.selected_model = "gpt-5.6-luna".to_string();
            vm.advanced_expanded = true;
            assert!(vm.uses_entra_sp());
            assert!(vm.azure_auth_hint().is_some());

            for width in [480i32, 760i32] {
                let (_, metrics) =
                    render_settings_offscreen(&d2d, &mut vm, width, 1100, true).unwrap();
                for m in &metrics {
                    assert!(
                        m.left >= -1.0 && m.right <= m.view_width + 1.0,
                        "Entra UI label overflowed in {:?}/{provider_disp}/{width}: {} ({}..{} > {})",
                        lang,
                        m.text,
                        m.left,
                        m.right,
                        m.view_width
                    );
                }
            }
        }
    }
}
