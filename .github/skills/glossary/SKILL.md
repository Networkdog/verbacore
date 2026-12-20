# VerbaCore — Element Glossary

This document defines the official names for all features, windows, modules, and shortcuts in the VerbaCore project.
Use these names when communicating. When adding new elements, always assign a name and register it here.

## Windows & Overlays
| Name | Type / Module | Description |
|------|---------------|-------------|
| **Overlay** | `ui::overlay::OverlayWindow` | Transparent per-pixel-alpha Direct2D/DirectWrite layered overlay for input & results |
| **SettingsPanel** | `ui::settings_window::SettingsWindow` | Fluent Direct2D/Mica settings + history window (trims bitmap memory when hidden) |

## Input Modes
| Name | Description |
|------|-------------|
| **EnsoMode** | Hold CapsLock + type through native IMM32 IME on the Overlay HWND → lookup on release. Ephemeral mode |
| **PersistentMode** | Quick-tap CapsLock (<0.5s) to open input + Enter to look up. Stays open until dismissed |

## Lookup Modes
| Name | Enum | Description |
|------|------|-------------|
| **DictMode** | `LookupMode::Dictionary` | Word dictionary — etymology, IPA, pronunciation, examples |
| **TransMode** | `LookupMode::Translate` | Translation — translation + nuance notes |
| **AssistMode** | `LookupMode::Assist` | Assistant — explains code/URL/formula/non-language content |
| **AutoMode** | `PromptBuilder::auto_select_mode()` | ≤3 words → Dict, >3 words → Trans, non-language → Assist |

## Keyboard Shortcuts
| Name | Key | Action |
|------|-----|--------|
| **EnsoHold** | `CapsLock` (hold ≥0.5s) | Open Overlay + EnsoMode, Lookup on release |
| **QuickTap** | `CapsLock` (tap <0.5s) | Toggle PersistentMode |
| **ImeSwitch** | Right `Alt` / Hangul key (Windows keyboard layout) | Korean/English switching in EnsoMode and PersistentMode |
| **ModeSwitch** | `Tab` | Cycle DictMode → TransMode → AssistMode |
| **DeleteChar** | `Backspace` | Delete last character from input buffer |
| **Dismiss** | `Escape` | Close Overlay / cancel lookup |
| **SubmitInput** | `Enter` | Execute lookup in PersistentMode |
| **CopyResult** | `Ctrl+C` | Copy result text to clipboard |
| **GlobalHotkey** | `Ctrl+Alt+V` (customizable) | Open PersistentMode from any app |

## Services
| Name | Type / Module | Description |
|------|---------------|-------------|
| **KeyHook** | `platform::hooks::CapsLockService` | Dedicated keyboard/mouse hook thread, EnsoHold/QuickTap detection, pre-focus buffer management |
| **AiEngine** | `services::ai::OpenAiService` | 7-provider protocol-aware requests, validation, responses, and SSE parsing over WinHTTP |
| **AzureCliTokenSource** | `services::azcli::AzureCliClient` | Entra ID token from the signed-in Azure CLI (`az account get-access-token`), with validated arguments, 30s deadline, and `CancelToken` process-tree termination |
| **PromptEngine** | `services::prompt::PromptBuilder` | Mode-specific prompt generation + zero-regex AutoMode selection |
| **ConfigStore** | `services::settings::SettingsService` | JSON settings + Win32 DPAPI encryption (`serde`) |
| **HistoryStore** | `services::history::HistoryService` | JSON history (200 items) + 500ms debounced save |
| **CacheStore** | `services::cache::LookupCacheService` | 500-entry LRU + TTL lookup cache with `request-v2` SHA-256 identity |
| **UpdateEngine** | `services::updater::UpdateService` | GitHub `latest.json` update check, SHA-256 verified download, and silent Inno Setup launcher |
| **Localization** | `i18n::LocalizationService` | Zero-allocation runtime UI language switching (`ko`, `en`, `zh`, `ja`) |
| **TextGrabber** | `platform::selection::CursorTextService` | Clipboard-free captured-window selection with UIA3, native Office, and IAccessible2 on a bounded MTA worker |
| **OfficeSelection** | `platform::uia::try_read_office_selection` | Native `OBJID_NATIVEOM` `IDispatch` selection for Word/Outlook editor, Excel cells, and PowerPoint text |
| **AccessibleSelection** | `platform::uia::try_read_accessible_selection` | MSAA/IAccessible2 selected ranges, including Chromium renderer discovery |
| **GlobalHotkeyService** | `platform::hotkey::HotkeyService` | Win32 `RegisterHotKey` / `UnregisterHotKey` lifecycle |

## Models
| Name | Struct | Description |
|------|--------|-------------|
| **Config** | `models::AppSettings` | App-wide settings (provider, key, model, theme, position, size, cache, update) |
| **LookupResult** | `models::LookupResult` | Single lookup result + `LookupMode` enum |
| **HistoryItem** | `models::LookupHistoryItem` | History entry (ID, input, timestamp) |
| **LookupCache** | `models::LookupCache` | Persisted SHA-256 keyed response cache |
| **UpdateInfo** | `models::UpdateInfo` | Auto-update release manifest (`latest.json`) |

## Enums
| Name | Enum | Values |
|------|------|--------|
| **Provider** | `ApiProvider` | `OpenAI`, `AzureOpenAI`, `Anthropic`, `Google`, `OpenRouter`, `Custom`, `Foundry` |
| **AzureAuthMode** | `AzureAuthMode` | `ApiKey`, `EntraServicePrincipal`, `EntraAzureCli` |
| **ApiProtocol** | `InferenceProtocol` | `ChatCompletions`, `AnthropicMessages` |
| **ReasoningOptions** | `ReasoningMode` | `ModelDefault`, `OpenAiEffort`, `ThinkingEnabled`, `ThinkingDisabled`, `AnthropicAdaptive`, `AnthropicBudgeted` |
| **InstructionRole** | `InstructionRole` | `System`, `Developer`, `User` |
| **TokenParameter** | `OutputTokenParameter` | `ModelDefault`, `MaxCompletionTokens`, `MaxTokens` |
| **Position** | `OverlayPosition` | `TopLeft` through `BottomRight` (9 positions) |
| **Size** | `OverlaySize` | `Small` (30%), `Medium` (40%), `Large` (50%) of the primary display's physical width and height; proportionally fit smaller work areas |
| **DisplayMonitor** | `OverlayMonitor` | `Primary`, `Foreground` (default), `Cursor` |
| **Theme** | `ThemeMode` | `System`, `Light`, `Dark` |
| **Mode** | `LookupMode` | `Dictionary`, `Translate`, `Assist` |

## API Settings
| Name | Binding | Description |
|------|---------|-------------|
| **ApiProtocol** | `Protocol` | Explicit Foundry/Custom request and response format |
| **AzureAuthMode** | `azure_auth_mode` | Azure OpenAI / Foundry auth mode (`ApiKey`, `EntraServicePrincipal`, or `EntraAzureCli`) |
| **EntraServicePrincipalCredentials** | `azure_tenant_id`, `azure_client_id`, `azure_client_secret` | Entra ID Service Principal OAuth 2.0 client credentials (secret DPAPI-encrypted as `azureClientSecretProtected`) |
| **EntraAzureCliSignIn** | `azure_auth_mode = EntraAzureCli`, optional `azure_tenant_id` | Uses the account signed in with `az login`; no client ID or secret is stored, and an empty tenant means the Azure CLI default |
| **EntraAuthTest** | `HitAction::TestEntraAuth` | Live token acquisition verification button in **SettingsPanel** (OAuth 2.0 `client_credentials` for a Service Principal, `az account get-access-token` for Azure CLI sign-in) |
| **RequestOptions** | Advanced request options Expander | Collapsed by default; model-specific overrides |
| **ReasoningOptions** | `SelectedReasoningMode`, `ReasoningEffort` | Explicit reasoning schema and optional effort |
| **TokenLimit** | `TokenLimitParameter`, `MaxOutputTokens` | Optional Chat limit or required Messages limit |
| **ThinkingBudget** | `ThinkingBudgetTokens` | Budgeted Claude thinking, below the output limit |
| **InstructionRole** | `SelectedInstructionRole` | Independent Chat Completions instruction role |

## UI Regions (Overlay)
| Name | x:Name | Description |
|------|--------|-------------|
| **ModeLabel** | `ModeLabel` | Top — current mode icon + name |
| **HintLabel** | `HintLabel` | "Tab: switch mode" hint text |
| **InputDisplay** | `InputDisplay` | Non-editable input display and layout preparation |
| **InputBox** | `InputTextBox` | Shared EnsoMode/PersistentMode IME TextBox with native caret |
| **BlinkingCursor** | `BlinkingCursor` | Legacy non-editable input cursor; hidden while the IME TextBox is active |
| **ResultViewer** | `ResultViewer` | Markdown result display (FlowDocumentScrollViewer) |
| **StatusBar** | `StatusLabel` | Bottom status message |
| **LoadingSpinner** | `LoadingPanel` | Loading indicator during API calls |

## Appearance Settings
| Name | Binding | Description |
|------|---------|-------------|
| **DisplayMonitor** | `overlay_monitor` | Select the primary display, active window's display, or mouse pointer's display |
| **OverlaySize** | `overlay_size` | Primary-resolution size preset, independent of destination DPI |
| **OverlayPosition** | `popup_position` | Nine anchors within the selected display's work area |

## Tray (System Tray)
| Name | Description |
|------|-------------|
| **TrayIcon** | System tray icon (double-click → SettingsPanel) |
| **TrayMenu** | Right-click context menu |
| **TrayMenu.Settings** | "Settings" → open SettingsPanel |
| **TrayMenu.About** | "About VerbaCore" → about dialog |
| **TrayMenu.Exit** | "Exit" → terminate app |

## Core Actions
| Name | Description |
|------|-------------|
| **Lookup** | Send input to AiEngine and receive SSE streaming result |
| **AutoHide** | Auto-hide Overlay 120s after result display |
| **TextGrab** | Auto-extract selected text from focused app on CapsLock press |
| **StreamRender** | 200ms-throttled plain-text rendering (FlowDocument reuse) → final Markdown render on completion |

## Naming Convention
1. All new elements must be registered in the tables above
2. Use PascalCase English names
3. Reference names in **bold** in conversations (e.g., "In **Overlay**, the **ModeSwitch** action...")
4. Code class names may differ from glossary names — glossary names are for communication
