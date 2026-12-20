<div align="center">

<img src="res/icons/verbacore.png" alt="VerbaCore" width="128" height="128" />

# VerbaCore

### **Look up anything. Anywhere. Instantly.**

A keystroke-fast AI dictionary, translator, and code explainer that lives in your tray —
**not** in another browser tab.

<p>
  <a href="https://github.com/Networkdog/verbacore/releases/latest">
    <img src="https://img.shields.io/github/v/release/Networkdog/verbacore?style=for-the-badge&label=Download&color=2ea043" alt="Latest Release">
  </a>
  <a href="https://github.com/Networkdog/verbacore/releases">
    <img src="https://img.shields.io/github/downloads/Networkdog/verbacore/total?style=for-the-badge&color=blue" alt="Downloads">
  </a>
  <a href="https://github.com/Networkdog/verbacore/stargazers">
    <img src="https://img.shields.io/github/stars/Networkdog/verbacore?style=for-the-badge&color=yellow" alt="Stars">
  </a>
  <a href="LICENSE">
    <img src="https://img.shields.io/github/license/Networkdog/verbacore?style=for-the-badge&color=lightgrey" alt="License">
  </a>
</p>

<p>
  <img src="https://img.shields.io/badge/Windows-10%2F11-0078D6?style=flat-square&logo=windows&logoColor=white" alt="Windows">
  <img src="https://img.shields.io/badge/Rust-1.80%2B-DEA584?style=flat-square&logo=rust&logoColor=black" alt="Rust">
  <img src="https://img.shields.io/badge/Direct2D-Native-00A4EF?style=flat-square" alt="Direct2D Native">
  <img src="https://img.shields.io/badge/Binary-~1.5%20MB-2ea043?style=flat-square" alt="~1.5 MB Binary">
  <img src="https://img.shields.io/badge/Streaming-SSE-ff6b6b?style=flat-square" alt="SSE Streaming">
</p>

<p>
  <a href="#-quick-start"><b>Quick Start</b></a> ·
  <a href="#-features"><b>Features</b></a> ·
  <a href="#-how-it-works"><b>How It Works</b></a> ·
  <a href="#-providers"><b>Providers</b></a> ·
  <a href="#-faq"><b>FAQ</b></a> ·
  <a href="#-roadmap"><b>Roadmap</b></a>
</p>

<!-- TODO: Replace with the real demo GIF once recorded -->
<!-- <img src="docs/demo.gif" alt="VerbaCore demo" width="720" /> -->

</div>

---

## ✨ Why VerbaCore?

> Every dictionary or translator app forces you to **leave** what you're doing — switch windows, open a browser, paste text, click a button, wait. **VerbaCore deletes all of that.**

Hold **CapsLock**. Type a word. Release. The answer streams onto a transparent overlay above whatever you were reading — code, an email, a paper, a design tool — and disappears the moment you don't need it.

|   | VerbaCore | Browser tab | Built-in OS dictionary | Other AI apps |
|---|:---:|:---:|:---:|:---:|
| **Activate without leaving the app** | ✅ | ❌ | ⚠️ | ❌ |
| **Stream results in real time** | ✅ | ⚠️ | ❌ | ⚠️ |
| **Works on selected text under the cursor** | ✅ | ❌ | ⚠️ | ❌ |
| **Bring your own model (OpenAI, Claude, Gemini, local)** | ✅ | — | ❌ | ⚠️ |
| **No background CPU when idle** | ✅ | ❌ | ✅ | ❌ |
| **Keys never leave your machine (DPAPI)** | ✅ | — | — | ⚠️ |

---

## ⚡ Quick Start

### 1. Install

[<kbd> <br> &nbsp;&nbsp; **⬇️&nbsp; Download for Windows** &nbsp;&nbsp; <br> </kbd>](https://github.com/Networkdog/verbacore/releases/latest)

Pick `VerbaCore-Setup-x.x.x.exe` (installer) or `VerbaCore-x.x.x-portable.zip` (single ~1.5 MB native executable, zero runtime dependencies, no admin required).

Or pull directly from **GitHub Packages**:

```powershell
# Via ORAS from GitHub Container / OCI Registry (ghcr.io)
oras pull ghcr.io/networkdog/verbacore:latest

# Or via NuGet from GitHub Packages
dotnet nuget add source https://nuget.pkg.github.com/Networkdog/index.json -n github
nuget install VerbaCore -Source github
```

### 2. Plug in any AI provider

OpenAI, Azure OpenAI, Anthropic, Google Gemini, OpenRouter, or **any OpenAI-compatible local model** (Ollama / LM Studio).
Your key is encrypted at rest with **Windows DPAPI** — bound to your user account, unreadable by any other process.

### 3. Use it

```
   Hold CapsLock  ➜  type a word  ➜  release
```

That's it. The overlay fades in, the AI streams its answer, and the overlay fades back out the moment you click away.

---

## 🚀 Features

### Three modes — auto-selected, or one keystroke away

<table>
<tr>
  <td align="center" width="33%">
    <h4>📖 Dictionary</h4>
    Etymology storytelling, IPA, phonetic guide, a concise meaning and nuance note, and real-world usage examples — kept short so the first words appear in about a quarter of a second.
  </td>
  <td align="center" width="33%">
    <h4>🔄 Translate</h4>
    Context-aware translation across <b>15 languages</b>, with nuance notes, formality levels, and alternatives.
  </td>
  <td align="center" width="33%">
    <h4>💡 Assist</h4>
    Explains code, errors, URLs, regex, formulas, config files — anything that isn't natural language.
  </td>
</tr>
</table>

> **Smart auto-selection:** ≤3 words → Dictionary · longer text → Translate · code/URLs/formulas → Assist.
> Press **`Tab`** to override at any time.

### Multiple ways to invoke

| Method | How it feels |
|---|---|
| 🅰️ **CapsLock Hold** *(EnsoMode)* | Hold → type with native IME support → release to look up. Big, focused overlay. |
| 🅰️ **CapsLock Tap** *(PersistentMode)* | Quick-tap (<0.5s) opens a persistent input box with full IME support. |
| 🔥 **Global Hotkey** | `Ctrl+Alt+V` (customizable) from anywhere. |
| 🖱️ **Cursor Text Grab** | Capture the foreground app's selection without the clipboard using UIA, native Office APIs, and IAccessible2. VS Code may require accessibility support to be On. |

Selection support depends on the source application. Word and Excel have native
document-window readers; PowerPoint text and classic Outlook's Word editor also
have native-object paths. For VS Code, set **Editor: Accessibility Support** to
**On** (`"editor.accessibilitySupport": "on"`). VerbaCore never changes that setting
automatically. See [selection compatibility and verified limits](docs/selected-text-compatibility.md)
for tested apps, unsupported surfaces, and regression commands.

### Keyboard-first by design

| Shortcut | Action |
|---|---|
| `CapsLock` *(hold)* | Open overlay → look up on release |
| `CapsLock` *(tap < 0.5s)* | Toggle PersistentMode |
| Right `Alt` / Hangul key | Korean/English switching in either input mode, according to the installed Windows keyboard layout |
| `Tab` | Cycle Dictionary ↔ Translate ↔ Assist |
| `Backspace` | Delete last character |
| `Esc` | Close overlay / cancel lookup |
| `Enter` | Submit (PersistentMode) |
| `Ctrl+C` | Copy result to clipboard |
| `Ctrl+Alt+V` | Global hotkey *(customizable)* |

### Built for serious daily use

- **🌍 15 languages** — English, Korean, Japanese, Chinese (Simplified & Traditional), Spanish, French, German, Portuguese, Russian, Arabic, Italian, Dutch, Vietnamese, Thai, Indonesian.
- **🎨 Native Fluent UI** — Dark / Light / System theme with **Mica** backdrop, auto-tracking Windows.
- **📐 Stable overlay sizing** — Small / Medium / Large use 30% / 40% / 50% of the primary display's physical width and height, independent of the selected monitor's DPI. Smaller work areas shrink the popup proportionally only when needed.
- **🖥️ Monitor selection** — choose the primary monitor, the active window's monitor (default), or the mouse pointer's monitor; all support 9-point positioning within the selected monitor's work area.
- **🖋️ Typography system** — UI Font, Content Font, and Code Font defined once and shared everywhere.
- **📊 Rich Markdown rendering** — headings, code blocks, blockquotes, lists, tables — all theme-aware.
- **📋 Searchable history** — last 200 lookups, copyable, deletable, re-queryable.
- **🧠 Model-default requests** — no model-name guessing or fixed `temperature`; explicit protocol, reasoning, role, and token options for Foundry and other providers.
- **🔑 Keyless Azure sign-in** — for Azure OpenAI and Microsoft Foundry, use Microsoft Entra ID instead of an API key: a Service Principal, or the account you already signed in with `az login` (no secret stored; cancellable, cached, warmed up in the background when the popup opens, and RBAC-controlled per user or group).
- **🚀 Start with Windows** — opt-in, registry-based, instant.
- **🖥️ Per-Monitor V2 DPI** — text and controls follow the destination monitor's DPI without multiplying the overlay's size; DPI, resolution, and work-area changes refresh its placement. The SettingsPanel also rescales when moved between different-DPI monitors.
- **🔒 Single-instance Mutex** — never two copies of the hook fighting.
- **⚡ Live settings** — theme, hotkey, autostart all apply without restart.
- **✂️ Smart input compaction** — in Translate mode, the input shrinks to a one-line summary so the answer takes center stage.
- **🔄 Smart error handling** — distinct messages for auth (401/403), rate limits (429), timeouts, and network issues.

---

## 🧠 How It Works

```
┌─────────────────────────────────────────────────────────────────────────┐
│  Low-level keyboard hook  ──▶  CapsLock detector  ──▶  Layered Overlay  │
│  (WH_KEYBOARD_LL thread)       (Hold vs Tap + IME)    (Win32 + Direct2D)│
│                                                              │          │
│                                                              ▼          │
│                                              ┌──────────────────────┐   │
│                                              │  Mode auto-selector  │   │
│                                              │  (Dict / Trans / Asst)│  │
│                                              └──────────┬───────────┘   │
│                                                         ▼               │
│  ┌──────────────────────────────────────────────────────────────────┐   │
│  │  WinHTTP (OS TLS) ──▶ SSE stream ──▶ pulldown-cmark ──▶ DirectWrite│ │
│  │  (zero runtime bloat, ~1.5 MB exe, ~18 MB private memory)        │   │
│  └──────────────────────────────────────────────────────────────────┘   │
└─────────────────────────────────────────────────────────────────────────┘
```

Engineered in **pure native Rust** to be **invisible until you need it**:

- **~1.5 MB native executable** — no .NET runtime, no Electron/WebView2, no bundled Chromium.
- **~18 MB private memory** — Direct2D SIMD software rasterizer writes directly into a cached 32-bit premultiplied `DIBSection` without loading 50+ MB of 3D GPU driver rings; closing Settings trims its bitmap surface to 0 KB.
- **OS-native WinHTTP & TLS** — uses Windows `winhttp.dll` (TLS 1.2/1.3, enterprise proxy support, gzip/deflate, instant handle-close cancellation).
- **Sub-15ms popup readiness** — native HWND reuse + pre-warmed DirectWrite layouts.
- **Native IMM32 IME** — full Korean Hangul jamo composition, Japanese/Chinese candidate positioning, and Right-Alt/Hangul switching directly on the layered overlay.
- **Debounced settings/history/cache I/O** — 100% compatible with existing `%AppData%\VerbaCore\` JSON & Windows DPAPI encrypted keys.
- **No accidental CAPS** — dedicated `AboveNormal`-priority hook thread intercepts CapsLock within `<300ms` and forces CAPS back off after every lookup.

---

## 🔌 Providers

| Provider | Auth | Notes |
|---|---|---|
| **OpenAI** | Bearer token | Default. GPT-4o, GPT-4o-mini, o1, o3, o4-mini, GPT-5.x |
| **Azure OpenAI** | `api-key` or **Microsoft Entra ID** (`Bearer` via Service Principal or your `az login` session) | Endpoint + Deployment Name + API Version; supports `disableLocalAuth: true` |
| **Microsoft Foundry** | `api-key` / `x-api-key` or **Microsoft Entra ID** (`Bearer` via Service Principal or your `az login` session) | Resource endpoint + deployment name; Chat Completions or Anthropic Messages |
| **Anthropic** | `x-api-key` | Native Claude API with `content_block_delta` SSE |
| **Google Gemini** | Bearer token | Via OpenAI-compatible `generativelanguage.googleapis.com` |
| **OpenRouter** | Bearer token | 100+ models behind a single key |
| **Custom** | Bearer token or `x-api-key`, by protocol | Chat Completions or Anthropic Messages endpoint |

### Run it fully local

VerbaCore works offline against your own machine — pick **Custom** and point it at:

- **Ollama** → `http://localhost:11434/v1/chat/completions`
- **LM Studio** → `http://localhost:1234/v1/chat/completions`
- Any other OpenAI-compatible local server

> No telemetry. No analytics. No phoning home. Your keys stay in DPAPI; your text goes only to the provider *you* chose.

---

## ⚙️ Configuration

Open **Settings** by double-clicking the tray icon, or right-click → **⚙ Settings**.

| Setting | Default | Notes |
|---|---|---|
| Provider | OpenAI | OpenAI · Azure OpenAI · Microsoft Foundry · Anthropic · Gemini · OpenRouter · Custom |
| Model | `gpt-4o-mini` | Cost-effective; switch to `gpt-4o` or Claude for higher quality |
| API protocol | Chat Completions | Select Anthropic Messages for Claude through Foundry or a compatible custom endpoint |
| Reasoning options | Model defaults | Advanced: explicit `reasoning_effort`, `thinking`, or Claude adaptive/budgeted thinking; verify model/version support |
| Output token parameter | Model defaults | Chat: omit, `max_tokens`, or `max_completion_tokens`; Messages requires `max_tokens` (8192 by default) |
| Instruction role | `system` | Advanced Chat Completions choice; independent of reasoning settings |
| Global Hotkey | `Ctrl+Alt+V` | Anything (e.g., `Shift+F12`, `Win+Z`) |
| Theme | System | Dark / Light / System |
| Popup Position | Center | 9-point grid: corners, edges, center |
| Overlay Size | Medium | Small / Medium / Large — adjusts window + font scaling |
| Start with Windows | Off | Registry: `HKCU\...\Run` |

### Azure OpenAI

Switch the provider to **Azure OpenAI** and fill in:

- **Authentication** — **API Key**, **Microsoft Entra ID (Service Principal)** (`Tenant ID`, `Client ID`, DPAPI-encrypted `Client Secret`, and one-click **Test Auth** using OAuth 2.0 `client_credentials` with scope `https://cognitiveservices.azure.com/.default`; assign `Cognitive Services OpenAI User` on the resource/subscription), or **Microsoft Entra ID (Azure CLI sign-in)** (no secret stored: VerbaCore asks the installed Azure CLI for a token of the account you signed in with `az login`; optional `Tenant ID`; **Test Auth** runs `az account get-access-token`; assign `Cognitive Services OpenAI User` to that user or to a security group they belong to)
- **Endpoint** — e.g. `https://your-resource.openai.azure.com`
- **Deployment Name** — your model deployment name *(reuses the Model field)*
- **API Version** — default `2024-10-21`

### Microsoft Foundry

Choose **Microsoft Foundry**, select **API Key**, **Microsoft Entra ID (Service Principal)**
(`Tenant ID`, `Client ID`, DPAPI-encrypted `Client Secret`, and **Test Auth** with scope `https://ai.azure.com/.default`;
assign `Foundry User` or `Cognitive Services User` on the Foundry resource/subscription), or
**Microsoft Entra ID (Azure CLI sign-in)** (token for `https://ai.azure.com` from your `az login` session, no secret stored;
a Foundry resource also accepts `Cognitive Services OpenAI User` for GPT deployments), and enter your resource
endpoint (for example, `https://your-resource.services.ai.azure.com`) and deployment name.
Select **OpenAI Chat Completions** for compatible GPT/DeepSeek/Kimi deployments or
**Anthropic Messages** for Claude. Leave advanced options at **Model defaults** unless
the deployed model's documentation requires an override. Model defaults do not mean
reasoning is disabled.

See [Foundry API research and compatibility design](docs/foundry-api-compatibility.md)
for protocol differences, parameter constraints, migration behavior, and limitations.

---

## 🛠️ Build From Source

**Prerequisites:** [Rust 1.80+](https://rustup.rs/), Windows 10/11 (x64).

```powershell
git clone https://github.com/Networkdog/verbacore.git
cd verbacore
cargo run --release --bin VerbaCore
```

### Automated contract, UI & parity tests

```powershell
cargo test --release
```

Verifies all 7 provider protocols, model-default requests, explicit reasoning/token/role options,
preflight rejections, SSE streaming edge cases, HTTP error formatting, cancellation, DPAPI round-trips,
Entra ID token flows (Service Principal and Azure CLI sign-in, including fake `az.cmd` process launch, timeout, cancellation, and process-tree termination),
legacy settings compatibility, 8 cache-key boundaries, prompt/Markdown rules, 4-language localization,
Office selection contracts, CapsLock hook state machine, and offscreen Direct2D Settings UI renders
across 4 languages (`ko`, `en`, `ja`, `zh`) and 2 widths (`480`, `760`) with zero network calls or user-file writes.

### Win32 popup, UIA selection, input-hook & performance benchmarks

```powershell
# Offscreen layered popup reuse, working-set eviction, Markdown render & microbenchmarks
cargo run --release --bin verbacore-bench -- --offscreen --selection --benchmark

# Dedicated input-hook & mouse-hook isolation probe (exit running VerbaCore first)
cargo run --release --bin verbacore-bench -- --input-hooks
```

### Building the installer

```powershell
# 1. Build optimized native executable (fat LTO + stripped)
cargo build --release --bin VerbaCore
New-Item -ItemType Directory -Force -Path publish-standalone | Out-Null
Copy-Item target\release\VerbaCore.exe publish-standalone\VerbaCore.exe -Force

# 2. Build installer (requires Inno Setup 6)
iscc installer.iss
```

Output → `installer-output/VerbaCore-Setup-x.x.x.exe`.

> **Tip:** Push a `v*` git tag and GitHub Actions builds, tests, publishes to **GitHub Packages** (`ghcr.io` OCI & GitHub NuGet), and creates the GitHub Release automatically.

---

## 🧱 Tech Stack

| Layer | Technology |
|---|---|
| Language | Rust (Edition 2021, `1.80+`, Windows 10/11 `x86_64`) |
| UI & Graphics | Native Win32 + Direct2D (`ID2D1DCRenderTarget` SIMD software rasterizer + `UpdateLayeredWindow`) + DirectWrite (Color Font/Emoji) + DWM Mica |
| IME | Native Win32 IMM32 (`WM_IME_COMPOSITION` live composition & candidate positioning) |
| AI & HTTP | Windows `WinHTTP` (`winhttp.dll` OS TLS 1.2/1.3, proxy, gzip/deflate) + SSE streaming (7 providers; Chat Completions / Messages); Azure OpenAI / Foundry auth by API key, Entra ID Service Principal (`client_credentials`), or Entra ID Azure CLI sign-in (`az account get-access-token`) |
| Markdown | [`pulldown-cmark`](https://github.com/pulldown-cmark/pulldown-cmark) + custom DirectWrite rich block/span layout |
| Hooks & Hotkeys | Dedicated `WH_KEYBOARD_LL` / `WH_MOUSE_LL` thread + Win32 `RegisterHotKey` |
| Text grab | COM UIA3 + MSAA/IAccessible2 + Office native `OBJID_NATIVEOM` `IDispatch`; clipboard-free |
| DPI | PerMonitorV2 (`SetProcessDpiAwarenessContext` + application manifest) |
| Persistence | `serde` / `serde_json` + Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`) |
| Installer & Packages | [Inno Setup 6](https://jrsoftware.org/isinfo.php) + GitHub Packages (`ghcr.io` OCI & NuGet) |
| CI/CD | GitHub Actions (`ci.yml` + `release.yml`) |

---

<details>
<summary><h2 style="display:inline-block">📁 Project Structure</h2></summary>

```
verbacore/
├── Cargo.toml                  # Rust manifest & release LTO/strip profile
├── build.rs                    # Icon, PerMonitorV2 manifest & PE metadata embedding
├── installer.iss               # Inno Setup 6 installer script
├── packaging/
│   └── VerbaCore.nuspec        # GitHub Packages NuGet specification
├── src/
│   ├── main.rs                 # Tray host, single-instance guard, DPI & auto-update loop
│   ├── lib.rs                  # Crate exports
│   ├── models.rs               # Settings, History, Cache, LookupResult & UpdateInfo DTOs
│   ├── i18n.rs                 # Static ko / en / zh / ja localization tables
│   ├── bin/
│   │   └── verbacore_bench.rs  # Win32 popup, UIA selection, hook & microbenchmark harness
│   ├── services/               # DPAPI, Settings, History, Cache, Prompt, Markdown, WinHTTP, AI, Azure CLI token source, Updater
│   ├── platform/               # Win32 helpers, CapsLock/Mouse hooks, Hotkey, UIA3/Office/IA2 selection
│   └── ui/                     # Direct2D/DirectWrite engine, OverlayWindow, SettingsWindow, TrayIcon
├── tests/
│   └── parity_and_contracts.rs # Offline API, SSE, DPAPI, cache, i18n & Direct2D UI regression suite
└── docs/
    ├── foundry-api-compatibility.md
    └── selected-text-compatibility.md
```

</details>

---

## ❓ FAQ

<details>
<summary><b>Does VerbaCore disable my CapsLock?</b></summary>
<br>
The hook intercepts CapsLock for the duration of a lookup and forces it back off afterwards, so your text stays clean. Outside of lookups CapsLock keeps working — but quick-tapping it (&lt;0.5s) toggles VerbaCore's PersistentMode instead of CAPS. Want classic CapsLock behavior? Unbind it in Settings; any other hotkey works.
</details>

<details>
<summary><b>Is my API key safe?</b></summary>
<br>
Keys are encrypted at rest with <b>Windows DPAPI</b> (CurrentUser scope) — only your Windows user account on this machine can decrypt them. They never leave your device except in outgoing requests to the AI provider <i>you</i> chose.
</details>

<details>
<summary><b>Can I use it without sending data to the cloud?</b></summary>
<br>
Yes — pick the <b>Custom</b> provider and point it at Ollama, LM Studio, llama.cpp, or any OpenAI-compatible local server. Everything stays on your machine.
</details>

<details>
<summary><b>How heavy is it?</b></summary>
<br>
A single <b>~1.5 MB</b> native Rust executable with zero external runtime dependencies. Idle in the tray, it uses ~18 MB of private commit memory and 0% CPU — just a low-level keyboard hook and a tray icon. No background polling, no telemetry.
</details>

<details>
<summary><b>Why CapsLock specifically?</b></summary>
<br>
CapsLock is the most under-utilized prime-real-estate key on the keyboard. Hijacking it gives you a one-handed, modal trigger that doesn't conflict with shortcuts in any IDE, browser, or game. (And if you really want CapsLock as CapsLock, the global hotkey works too.)
</details>

<details>
<summary><b>Does it work with Chromium / Electron / VS Code?</b></summary>
<br>
Yes. Cursor text-grab uses COM UIA3, which works with Chromium-based apps including VS Code, Discord, Slack, Notion, and modern browsers.
</details>

<details>
<summary><b>Will there be a Mac / Linux version?</b></summary>
<br>
Not currently — VerbaCore is deeply tied to Win32 (low-level hooks, UIA3, DPAPI, Mica). A cross-platform version would essentially be a rewrite. PRs welcome if you want to start one.
</details>

---

## 🗺️ Roadmap

- [ ] Animated GIF / video demo in this README
- [ ] Pin-to-screen — keep a result visible while you keep working
- [ ] Custom prompt templates per-mode
- [ ] Offline dictionary fallback (Wiktionary import)
- [ ] Voice input via Whisper / Azure Speech
- [ ] Plugin system for custom modes
- [ ] Cross-platform exploration (macOS / Linux)

Want one of these sooner? **[Open an issue](https://github.com/Networkdog/verbacore/issues)** or 👍 an existing one.

---

## 🤝 Contributing

Contributions of every size are welcome — code, docs, design, screenshots, GIFs, translations, bug reports.

```bash
# 1. Fork → clone
git clone https://github.com/<you>/verbacore.git
cd verbacore

# 2. Branch
git checkout -b feature/your-amazing-idea

# 3. Build & test
cargo test --release
cargo run --release --bin VerbaCore

# 4. Open a PR — describe what & why
```

Especially looking for:

- 🎨 Screenshots & demo GIFs
- 🌍 Prompt-template tuning for under-represented languages
- 🐛 Repro steps for any edge case you hit
- 📖 Tutorials & blog posts (we'll link to yours)

---

## 💖 If VerbaCore saves you time

Please **[⭐ star the repo](https://github.com/Networkdog/verbacore)** — it's the single most effective thing you can do to help the project, and it takes one click. Every star helps a new person discover a faster way to look things up.

[![Star History Chart](https://api.star-history.com/svg?repos=Networkdog/verbacore&type=Date)](https://star-history.com/#Networkdog/verbacore&Date)

---

## 📜 License

Released under the [MIT License](LICENSE). Free for personal and commercial use.
Copyright © 2025–2026 **Networkdog**.

## 🙏 Acknowledgments

Built on the shoulders of great open source:

- [`windows-rs`](https://github.com/microsoft/windows-rs) — Official Rust bindings for Windows Win32, Direct2D, DirectWrite, WinHTTP, UIA3, and DPAPI
- [`pulldown-cmark`](https://github.com/pulldown-cmark/pulldown-cmark) — Fast CommonMark & GFM pull parser
- [`serde`](https://github.com/serde-rs/serde) — Compile-time JSON serialization
- [Inno Setup](https://jrsoftware.org/isinfo.php) — Windows installer toolchain

<div align="center">
<sub>Built with ❤️ for everyone who's tired of context-switching just to look up a word.</sub>
</div>
