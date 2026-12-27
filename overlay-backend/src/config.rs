//! User config persisted as JSON in OS data dir.
//! Path: %APPDATA%\suflyor\config.json

use anyhow::{Context, Result};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

pub use crate::ai::AiEndpoint;
use crate::ai::AiProtocol;
use crate::credentials::SecretSlot;

mod repair;
/// The curated `/key` snippet pack.
mod snippets;
use snippets::default_snippets;

/// Current on-disk config schema version. Bumped only on a BREAKING layout
/// change (a field renamed/removed/re-typed in a way serde defaults can't
/// paper over). [`load`] stamps any older/unstamped file up to this number and
/// is the single place a number-keyed migration would run. Additive fields do
/// NOT need a bump — `#[serde(default)]` already loads old files.
const CURRENT_CONFIG_VERSION: u32 = 2;

pub const MACOS_MIC_UID_PREFIX: &str = "macos-uid:";
#[cfg(target_os = "macos")]
pub(crate) const MACOS_MIC_FALLBACK_PREFIX: &str = "macos-uid-fallback:";
pub const SUBSCRIPTION_TTS_ENGINE: &str = "subscription";

/// Explicit ownership mode for the `local` AI route (`ai_local_base_url`).
///
/// Prevents port collisions from making Suflyor treat a user-run external server
/// (e.g. llama-swap / Maya on :8080, Strata on :8090, Basalt on :8092) as an
/// app-managed engine to kill, restart, or replace on boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalServerOwnership {
    /// Legacy configs created before explicit ownership was persisted: preserve
    /// port-based inference for bundled `:8080` / `:8090` routes.
    #[default]
    Auto,
    /// Explicitly launched and owned by Suflyor (bundled llama.cpp, Strata, or
    /// managed catalog engine).
    Managed,
    /// Explicitly attached to an external local server. Suflyor never stops,
    /// restarts, frees the port of, or replaces this process.
    External,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Config {
    /// On-disk schema version (see [`CURRENT_CONFIG_VERSION`]). 0 = a file
    /// written before versioning existed; [`load`] stamps it to the current
    /// number on first read. Serialized first so it's visible at the top of
    /// config.json.
    pub config_version: u32,

    /// Pre-meeting context (system prompt prefix), free-form.
    /// e.g. "Это собеседование на Senior SRE position. Мой опыт: 7 лет K8s..."
    pub meeting_context: String,

    /// Named profiles for meeting_context (swap quickly).
    pub context_profiles: Vec<ContextProfile>,

    /// Newest first. Never mixed into the live prompt or server-only export.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted_profiles: Vec<ContextProfile>,

    /// Active profile name (matches one of context_profiles[].name), or None.
    pub active_profile: Option<String>,

    /// Audio device names (exact match against WASAPI enumeration).
    pub mic_device: Option<String>, // e.g. "Headset Microphone (A50 Mic)"
    pub system_audio_device: Option<String>, // e.g. "Line (A50 Stream Out)"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub macos_system_output_uid: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub macos_mic_fallback: bool,

    /// AI proxy (OpenAI-compatible) — your Linux bridge.
    pub ai_base_url: String, // e.g. "http://192.168.0.142:18902/v1"
    pub ai_bearer: String, // BRIDGE_SECRET
    /// A completed, unauthenticated bridge probe applies only to this API base.
    pub ai_keyless_bridge_url: String,
    pub ai_model: String,   // Live answers — fast, default claude-haiku-4-5
    pub prep_model: String, // Pre-meeting context structuring.
    /// Explicit declaration (verified by synthetic image probe) that the cloud
    /// OpenAI-compatible bridge model accepts screenshot images. Default OFF
    /// (fail-closed) so text-only bridges never claim image support implicitly.
    pub ai_cloud_vision: bool,

    /// EXPERIMENTAL — when true, the system prompt is sent with Anthropic
    /// `cache_control: ephemeral` so a pass-through bridge can prompt-cache
    /// it (faster repeat/follow-up asks). Default OFF: some OpenAI-compat
    /// bridges reject the unknown field, so enable + test against YOUR
    /// bridge. `#[serde(default)]` keeps old config.json files loading.
    pub ai_prompt_cache: bool,

    /// AI provider for live answers: "cloud" (default — the bridge above),
    /// "local" (an OpenAI-compatible local server like Ollama / llama-server),
    /// a direct API profile ("openai", "anthropic", "codex"), "mlx", or
    /// "p100" (the verified Ninitux P100 gateway, see
    /// [`Config::set_p100_route`]), or "subscription" (scoped answers).
    /// Lets a local or subscription model fully
    /// REPLACE Claude. (Auto-fallback is a later phase.) `#[serde(default)]` →
    /// old configs default to "cloud".
    #[serde(default = "default_ai_provider")]
    pub ai_provider: String,
    /// Explicit answer alias from the subscription catalogue, not a credential or URL.
    pub subscription_answer_id: String,
    /// Direct OpenAI Responses API profile. The API key is intentionally not
    /// serialized; it lives in Windows Credential Manager.
    #[serde(default = "default_openai_base_url")]
    pub openai_base_url: String,
    #[serde(default = "default_openai_model")]
    pub openai_model: String,
    /// Reasoning level sent with each request to the cloud bridge
    /// (`reasoning_effort`) and to the OpenAI Responses profile
    /// (`reasoning.effort`): `none`, `minimal`, `low`, `medium`, `high`.
    /// Empty sends nothing and keeps the model's own default.
    pub ai_reasoning_effort: String,
    pub openai_reasoning_effort: String,
    /// Direct Anthropic Messages API profile. The API key is intentionally not
    /// serialized; it lives in Windows Credential Manager.
    #[serde(default = "default_anthropic_base_url")]
    pub anthropic_base_url: String,
    #[serde(default = "default_anthropic_model")]
    pub anthropic_model: String,
    /// Exact account-managed model id selected from the official Codex
    /// app-server catalog. No credential or endpoint is persisted alongside it.
    pub codex_model: String,
    /// Empty means the selected model's app-server default.
    pub codex_reasoning_effort: String,
    /// Image-capable Codex model selected independently for F8. The Settings
    /// picker fills this only from catalog entries advertising `image` input.
    pub codex_vision_model: String,
    /// Managed macOS MLX text model. Runtime endpoint/token are process-local.
    #[serde(default = "default_ai_mlx_model")]
    pub ai_mlx_model: String,
    /// Independently selected image-capable managed macOS MLX model.
    #[serde(default = "default_vision_mlx_model")]
    pub vision_mlx_model: String,
    /// Local server base URL (OpenAI-compatible). Default is llama.cpp's
    /// "http://127.0.0.1:8080/v1" (the shipped setup pipeline); Ollama uses
    /// "http://127.0.0.1:11434/v1".
    #[serde(default = "default_ai_local_base_url")]
    pub ai_local_base_url: String,
    /// Bearer for the local server (Ollama ignores it; some servers want one).
    pub ai_local_bearer: String,
    /// Local model id for live answers, e.g. "qwen2.5:7b-instruct". Empty
    /// until the user sets it.
    pub ai_local_model: String,
    /// Explicit ownership of the local server (`auto`, `managed`, `external`).
    /// When `external`, Suflyor never kills, restarts, or replaces the server
    /// even if it shares a default port such as `:8080` or `:8090`.
    #[serde(default)]
    pub ai_local_ownership: LocalServerOwnership,
    /// User-selected GGUF file for Suflyor's managed llama.cpp server.
    /// Empty keeps the pinned 4B/12B/26B profiles. This path is machine-local.
    pub ai_local_custom_gguf: String,
    /// Local model for prep/structuring; empty → falls back to ai_local_model.
    pub ai_local_prep_model: String,
    /// True if the local model can accept screenshots (a vision model). When
    /// false, screenshots are dropped for local asks (a text model would error).
    pub ai_local_vision: bool,
    /// When the LOCAL AI model is a hybrid "thinking" model (e.g. Gemma 4
    /// E4B), `false` (default) makes us send `chat_template_kwargs.enable_thinking
    /// = false` so it answers directly instead of emitting long hidden
    /// reasoning (≈5× faster for interview answers). Set `true` to allow the
    /// model to think. Only affects the LOCAL provider.
    pub ai_local_thinking: bool,
    /// Selected catalog recipe ID for the local provider (e.g.
    /// `"basalt-swift-qwen4-35b-a3b"`). Absent in legacy configs.
    #[serde(default)]
    pub ai_local_recipe: Option<String>,
    /// Machine-local data file chosen from the detected Basalt packs.
    pub ai_local_basalt_file: String,
    /// Explicit local reasoning override (`auto`, `off`, `on`). Absent in legacy
    /// configs, preserving historical `ai_local_thinking` semantics until a
    /// catalog recipe or override is chosen.
    #[serde(default)]
    pub ai_local_thinking_override: Option<crate::local_ai::catalog::ThinkingOverride>,
    /// The local model may call read-only tools while it answers: the
    /// knowledge base and personal memory, and the web when `ai_web_search`
    /// is on (ADR-003). On by default: these tools never leave the PC.
    #[serde(default = "default_true")]
    pub ai_agent_tools: bool,
    /// With `ai_agent_tools`: web search (DuckDuckGo) and page reading. The
    /// model's queries leave the PC, so this is a separate opt-in.
    pub ai_web_search: bool,
    /// A Strata folder the user installed before Suflyor, and the run config
    /// in it to start (`strata-<model>.json`). Empty: Suflyor's own install.
    pub ai_strata_dir: String,
    pub ai_strata_config: String,
    /// Backwards-compatible 26B flag for the bundled local LLM. `true` selects
    /// the owner-approved Gemma 4 26B-A4B primary; `false` uses the explicit
    /// 4B/12B filename in `ai_local_model`. A missing or invalid target falls
    /// back to an installed managed model.
    pub ai_local_quality: bool,
    /// Managed llama.cpp context preset: "auto", "8k", "16k", "32k",
    /// "64k", or "96k". Auto uses a compact 16K context (8K on unknown
    /// hardware); manual values are clamped to the safe hardware ceiling.
    #[serde(default = "default_ai_local_context")]
    pub ai_local_context: String,

    /// Ninitux P100 gateway route activated by guided setup after a real model
    /// answer from the candidate endpoint. This is an ordinary OpenAI-compatible
    /// REMOTE route (`is_local = false`), never local inference. It is kept in
    /// its own fields so switching to P100 never rewrites the person's
    /// `ai_local_*`, `ai_*` (cloud bridge) or vision credentials. Only the
    /// fixed [`P100_RELEASE_BASE_URL`] (plus the debug fixture under
    /// `setup-ui-test`) is ever used; any other address resolves to an empty,
    /// fail-closed endpoint.
    pub ai_p100_base_url: String,
    pub ai_p100_model: String,
    /// Personal gateway access token. [`Config::ai_endpoint`] attaches it only
    /// while [`Self::ai_p100_base_url`] is still EXACTLY the address the token
    /// was issued for (`ai_p100_bearer_url`); editing or importing a different
    /// address withholds the credential instead of forwarding it there.
    pub ai_p100_bearer: String,
    /// The exact base URL the P100 token belongs to. Not a secret by itself.
    pub ai_p100_bearer_url: String,

    /// Screenshot/vision channel — resolved INDEPENDENTLY of the text AI (via
    /// [`Config::vision_endpoint`]) so a local text model can keep answering
    /// while screenshots go to a vision-capable model. Provider: "off",
    /// "cloud" (custom OpenAI-compatible bridge), "local", "openai",
    /// "anthropic", or "codex". Legacy "same" configs remain readable.
    /// Default "cloud" keeps F8 working through the configured bridge.
    #[serde(default = "default_vision_provider")]
    pub vision_provider: String,
    /// Cloud vision endpoint. Empty `base_url`/`bearer` fall back to the text
    /// bridge (`ai_base_url`/`ai_bearer`); empty `model` falls back to Sonnet
    /// (`DEFAULT_VISION_MODEL`).
    pub vision_base_url: String,
    pub vision_bearer: String,
    pub vision_model: String,
    /// Local vision endpoint — a 2nd OpenAI-compatible server running a vision
    /// model (e.g. Qwen2-VL on another port) while text stays on the primary
    /// local model. Empty fields fall back to the text-local ones (`ai_local_*`).
    pub vision_local_base_url: String,
    pub vision_local_bearer: String,
    pub vision_local_model: String,

    /// Feature #4 — append an IPA transcription to each non-trivial word in the
    /// F8 TRANSLATE-mode output (e.g. schedule [ˈʃedjuːl]). OFF by default: it's a
    /// power feature and keeps short subtitles clean. Only affects translate-mode
    /// captures, never the normal describe prompt.
    pub vision_phonetics: bool,

    /// Test Practice mode for the F8 capture (v0.11.0). When ON, plain F8 (NOT
    /// Shift+F8, which stays translate) treats the screenshot as a PRACTICE quiz
    /// question and returns the answer + a short explanation, for study /
    /// self-check. OFF by default = F8 keeps the normal Describe behaviour. A
    /// deliberate, persisted, non-hidden opt-in (it is NOT for graded exams).
    pub vision_test_practice: bool,

    /// Read-aloud (TTS, read-aloud feature): the voice to speak with, as a
    /// NAMESPACED reference — `piper:<voice-dir>` or `tera:<style>` (RC17).
    /// Subscription TTS stores the server-issued voice ID without namespacing.
    /// Legacy bare local ids resolve to Piper. Empty = auto-pick
    /// within the selected engine. A machine-local OUTPUT preference (like
    /// `vision_phonetics`) — deliberately NOT transferred on a server-settings
    /// import.
    pub tts_voice: String,

    pub tts_previous_local_voice: String,

    /// Local read-aloud defaults to Tera. Legacy unknown engines fall back to
    /// Piper. Diarization always stays on the separate Piper sidecar.
    pub tts_engine: String,

    /// Confirmed processor for the subscription voice. Machine-local; never inferred.
    pub subscription_tts_processor: String,

    /// Read-aloud speech rate (range −10…+10, 0 = normal). Machine-local.
    pub tts_rate: i32,

    /// Language tag (ISO 639-1) the assistant should ALWAYS respond in.
    /// Injected into the system prompt at runtime.
    pub response_language: String, // e.g. "ru"

    /// Groq Whisper STT.
    pub groq_api_key: String,
    pub stt_language: Option<String>, // None = auto-detect, "ru" = forced Russian
    /// Groq Whisper model: "whisper-large-v3" (most accurate, slower) vs
    /// "whisper-large-v3-turbo" (~3× faster, slightly less accurate).
    /// Default: large-v3 — accuracy beats latency for interview use.
    pub stt_model: String,

    /// STT provider: "cloud" (Groq Whisper), "gigaam" (local in-process
    /// GigaAM-v3 via ONNX — the macOS default), or
    /// "whisper" (local whisper.cpp server, OpenAI-compatible — multilingual,
    /// best for mixed RU+EN). Missing fields follow the platform default.
    #[serde(default = "default_stt_provider")]
    pub stt_provider: String,

    /// Public catalogue grant and processor confirmed for subscription speech.
    pub subscription_stt_id: String,
    pub subscription_stt_processor: String,
    /// Directory holding the selected local GigaAM ONNX package.
    /// Defaults to the same `~/suflyor-local-ai/gigaam-v3` path the installer uses.
    #[serde(default = "default_stt_gigaam_dir")]
    pub stt_gigaam_dir: String,
    /// Last custom v3 folder on this machine while a v4 package is selected.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stt_gigaam_v3_custom_dir: String,
    /// Run GigaAM through DirectML on Windows or Core ML on macOS. DirectML is
    /// the Windows default; Core ML is macOS opt-in because short utterances
    /// measured slower with substantially higher RSS. Both fall back to CPU
    /// when the platform provider cannot load the model.
    #[serde(default = "default_stt_gigaam_gpu")]
    pub stt_gigaam_gpu: bool,
    /// Local whisper.cpp server base URL (OpenAI-compatible), e.g.
    /// "http://127.0.0.1:8081/v1". Used when `stt_provider == "whisper"`.
    #[serde(default = "default_stt_whisper_url")]
    pub stt_whisper_url: String,
    /// Bearer for the local whisper server (usually empty; whisper.cpp ignores it).
    pub stt_whisper_bearer: String,
    /// Model id sent to the local whisper server. whisper.cpp serves the loaded
    /// model regardless of this, but OpenAI-compat clients require the field.
    #[serde(default = "default_stt_whisper_model")]
    pub stt_whisper_model: String,

    /// Preferred monitor name for tile windows. None = first non-primary, fallback to primary.
    pub tile_monitor_name: Option<String>,

    /// Whitespace-separated trigger keywords for auto-tile spawn (case-insensitive).
    /// Example: "kubernetes etcd terraform postgres". Plus any "?" sentence.
    pub trigger_keywords: String,

    #[serde(default = "default_semantic_detector_mode")]
    pub semantic_detector_mode: String,
    #[serde(default = "default_semantic_output_mode")]
    pub semantic_output_mode: String,
    #[serde(default = "default_semantic_model_tier")]
    pub semantic_model_tier: String,
    #[serde(default = "default_semantic_gpu_mode")]
    pub semantic_gpu_mode: String,

    /// Enable auto-detect of questions/keywords in transcript → spawn tiles.
    pub auto_tiles_enabled: bool,

    /// When true, overlay + tile windows call set_content_protected(true) and
    /// become invisible to screen-share / capture APIs. OFF by default for
    /// easier debugging and use cases where stealth is not needed.
    pub stealth_enabled: bool,

    /// When true, on session stop the full mic transcript is sent to the
    /// prep_model (Sonnet by default) for a 3-point coaching debrief, which
    /// spawns as a Manual tile. Costs ~1 Sonnet call per session. Skipped
    /// when the session was shorter than 30s or had fewer than 5 mic lines.
    ///
    /// Default is OFF (opt-in via Settings). A privacy/cost-conscious tool
    /// shouldn't silently start spending money on Sonnet just because the
    /// user upgraded.
    #[serde(default = "default_post_meeting_debrief_enabled")]
    pub post_meeting_debrief_enabled: bool,

    /// When true, LIVE auto-tile hints are phrased as ready-to-read-aloud lines
    /// (no filler words, confident/assertive, short) so the user can voice them
    /// verbatim during a call. Independent of `post_meeting_debrief_enabled`.
    /// Default OFF — opt-in via the Coaching tab (Фича1).
    pub live_coaching_tiles_enabled: bool,

    /// v0.13.0 — record the raw session audio (mic + system, separate 16 kHz
    /// mono WAVs) under `%APPDATA%\suflyor\recordings\<session_id>\`. Kept
    /// locally; nothing is uploaded. Enables a future "re-transcribe + re-summary
    /// from the archive" flow (the live STT transcript is real-time-bounded;
    /// re-running offline over the saved audio yields a better transcript).
    /// Default ON — the recordings power the "re-summary from the archive"
    /// flow, so they should accumulate by default. The Settings → Audio toggle
    /// and the retention bound let a user turn it off or cap disk use.
    /// See `default_record_audio_enabled`.
    #[serde(default = "default_record_audio_enabled")]
    pub record_audio_enabled: bool,

    /// v0.13.0 — how many of the most-recent recorded sessions to keep on disk
    /// (older `recordings\<id>\` dirs are pruned at session start). ~230 MB/hr
    /// for both channels, so a bound matters. 0 = keep everything (unbounded).
    #[serde(default = "default_record_retention_sessions")]
    pub record_retention_sessions: u32,

    /// v0.15.0 — age-based retention for recorded audio: `recordings\<id>\`
    /// dirs older than this many days are pruned at session start. 0 = no age
    /// limit (default — old configs behave exactly as before). Combines with
    /// `record_retention_sessions`: when both are non-zero BOTH bounds apply.
    pub record_retention_days: u32,

    /// v0.15.0 — how many session JOURNALS (`sessions\*.jsonl` — the
    /// transcripts + AI turns behind the 🗄 archive) to keep on disk. Was a
    /// hard-coded 100, which a 10-calls-a-day user exhausts in two weeks.
    /// 0 = unlimited. Pruned at the NEXT session start.
    #[serde(default = "default_journal_retention_sessions")]
    pub journal_retention_sessions: u32,

    /// v0.15.0 — total disk budget for session journals, in MB (was a
    /// hard-coded 500). After the count prune, oldest journals are deleted
    /// until under this budget. 0 = unlimited.
    #[serde(default = "default_journal_max_total_mb")]
    pub journal_max_total_mb: u32,

    /// fs-audit #5 — total disk budget for raw audio recordings, in MB. After
    /// the count/age prunes, oldest `recordings\<id>\` dirs are deleted until the
    /// recordings tree is under this budget. Applies REGARDLESS of the count/age
    /// policy (mirrors `journal_max_total_mb`, which caps journals even in
    /// "keep all" mode), so even the "all (no limit)" retention choice can't fill
    /// the disk. 0 = truly unlimited. Default 20 GB (~87 h of dual-channel audio)
    /// — a safety backstop a normal user never reaches.
    #[serde(default = "default_record_max_total_mb")]
    pub record_max_total_mb: u32,

    /// P2 — index finished JSONL sessions into the local SQLite archive
    /// (searchable interview history). ON by default; the JSONL journals stay the
    /// source of truth either way, and the catalog can be deleted + rebuilt.
    /// Disabling stops the startup indexing. Old configs without this key default
    /// ON.
    #[serde(default = "default_session_archive_enabled")]
    pub session_archive_enabled: bool,

    /// v0.0.73: when true, `quit_app` exports the most recent session's
    /// JSONL journal to a Markdown file on the user's Desktop right
    /// before exiting. Filename: `suflyor-session-YYYY-MM-DD-HHmm.md`.
    /// Same rendering as the Replay viewer's "📥 Export markdown" button
    /// — only Q+A pairs + final summary, no raw transcript clutter.
    ///
    /// Default OFF (opt-in). Users who want every session captured
    /// without thinking enable it once and forget. Failure to write is
    /// logged but never blocks the quit (avoids "I want to leave but
    /// the app won't let me" UX nightmares).
    pub auto_export_on_quit: bool,

    /// Soft budget hint per session, in USD. When session cost crosses
    /// this number, a yellow "💰 over $X budget" chip appears in the
    /// overlay — but AI calls still go through. Blocking mid-interview
    /// would be terrible UX (you can't get help precisely when you need
    /// it). The rate-limit (15 auto-tiles/min) already prevents real
    /// runaway-spend scenarios.
    ///
    /// The default (0) disables the warning. The counter resets on start_session.
    ///
    /// Live regression 2026-05-25: original v0.0.2 design was a HARD
    /// block, which user rightfully called "странное решение" — pivoted
    /// to soft warning in v0.0.5.
    #[serde(default = "default_max_session_cost_usd")]
    pub max_session_cost_usd: f64,

    /// When true, the auto-tile detector ignores transcript lines that
    /// came from the MICROPHONE (your own voice). Only system-audio lines
    /// (interviewer questions) can trigger an auto-tile. Live regression
    /// 2026-05-25: detector kept firing on the candidate's own statements
    /// ("Я работал с Kubernetes …") and spawned redundant explanation tiles.
    ///
    /// Default ON — interview use-case is "they ask, I answer; AI helps
    /// the answer." If you want both sides considered, turn this off.
    #[serde(default = "default_detector_skip_mic")]
    pub detector_skip_mic: bool,

    /// **AGGRESSIVE MODE** (v0.0.18). When true, `maybe_spawn_tile` skips
    /// the question/keyword detector entirely and treats EVERY transcript
    /// line as a trigger. Combined with `detector_skip_mic=false` this
    /// effectively spawns a tile for every audio chunk Whisper produces.
    ///
    /// Use cases:
    ///   - You're paying for AI and want maximum coverage regardless of
    ///     whether the line "sounds like a question"
    ///   - You're testing the pipeline end-to-end
    ///   - Whisper is dropping `?` and the candidate's monologue is what
    ///     you actually want suggestions on
    ///
    /// Trade-off: cost. With this on, expect 30-50 tiles per minute of
    /// continuous speech, each = one Haiku call. Soft cost cap chip still
    /// fires but doesn't block. Also bumps internal MAX_TILES_PER_MIN from
    /// 15 to 60 so the rate-limiter doesn't strangle aggressive mode.
    ///
    /// Default OFF — out of the box behaviour stays the same.
    pub auto_tile_every_line: bool,

    /// Fast answers for calls and interviews: auto tiles use a short prompt
    /// (one-line answer first, then two or three points, up to ~70 words)
    /// with a smaller token limit, and a local server keeps that prompt
    /// cached. Off = the detailed prompt. Not used by the managed MLX
    /// server, which has its own compact prompt.
    #[serde(default = "default_true")]
    pub ai_fast_answers: bool,

    /// "Reader mode" tile mute — suppress AUTO-detected AI tiles (the
    /// `TileKind::Ai` answers the detector spawns on each transcript line) so
    /// the user can record + just listen without tiles popping up. Manual asks
    /// (F6/F9/PTT), KB/snippets, summaries, and error tiles are NOT affected.
    /// Default OFF.
    pub suppress_tiles: bool,

    /// Deep lock — the bar lock chip's third state, ONLY for the app-managed
    /// local server (loopback llama-server on :8080). Persisted half of the
    /// state machine in [`crate::deep_lock`]: while true the managed server is
    /// deliberately UNLOADED to free RAM/VRAM and every managed-local request
    /// is refused until the user clicks the chip to start the model back up.
    /// Machine-local runtime state — deliberately NOT carried by server-settings
    /// import/export (see [`merge_server_settings`]), like `tts_voice`.
    /// Default OFF.
    pub deep_lock: bool,

    /// Collapse the wide (~1200px) overlay bar to a compact read-aloud pill
    /// (read-aloud status + Stop + Expand). For using the app purely as a
    /// text-to-speech reader. Persisted so the bar reopens in the chosen size.
    /// Default OFF (full bar).
    pub compact_bar: bool,

    // NOTE: the legacy `hotkey_*` (F9/F10/F11/F12) and `manual_ask_mode` and
    // `custom_css` fields were REMOVED (P1.3). They were dead config that never
    // matched runtime behaviour — the app uses FIXED hotkeys (F1/F3/F4/F6/F8/F9/
    // Shift+F8/Shift+F9), push-to-talk is hard-wired, and there is no CSS surface
    // in the Slint build. `#[serde(default)]` on the struct means old config.json
    // files carrying these keys still load fine (serde ignores the unknown keys).
    /// UI language for Settings + Overlay + Tile chrome strings (NOT
    /// AI response language — that's `response_language` above). v0.0.42.
    /// Supported: "ru" (default, current primary), "en". Anything else
    /// falls back to "ru" at the t() lookup level.
    ///
    /// The tray context menu also reads this field for its RU/EN labels.
    /// NOTE: the hidden-to-tray STATE is deliberately NOT a config field —
    /// it is explicit-only, process-local, and never persisted.
    #[serde(default = "default_ui_language")]
    pub ui_language: String,

    /// ТЗ 2026-07-06 (C) — last user-dragged position of the text-ask input
    /// window (physical px, top-left). `None` = never dragged → centered as
    /// before. Validated against visible monitors on restore (a stale position
    /// from an unplugged monitor falls back to center).
    pub text_ask_pos: Option<(i32, i32)>,

    /// Hermes-интеграция (ТЗ 2026-07-09, docs/goal-hermes-integration-2026-07-09.md).
    /// Мост: loopback-only HTTP API, по которому ЛОКАЛЬНЫЙ Hermes-агент читает
    /// созвоны/память/профили suflyor. ВЫКЛЮЧЕН по умолчанию; без токена не
    /// стартует. Токен — секрет уровня `ai_bearer` (никогда не логировать).
    pub hermes_bridge_enabled: bool,
    #[serde(default = "default_hermes_bridge_port")]
    pub hermes_bridge_port: u16,
    pub hermes_bridge_token: String,
    /// Bind host for the bridge. Default `127.0.0.1` (loopback — Hermes on the
    /// SAME machine). For a REMOTE Hermes over Tailscale, set this machine's
    /// Tailscale IP (100.x.y.z) or `0.0.0.0`. Non-loopback exposes the token-gated
    /// API on that interface (Settings warns).
    #[serde(default = "default_hermes_bridge_host")]
    pub hermes_bridge_host: String,

    /// Hermes API-сервер (обратное направление: suflyor как клиент агента —
    /// подготовка профиля созвона). Дефолт — локальный Hermes gateway.
    #[serde(default = "default_hermes_api_url")]
    pub hermes_api_url: String,
    pub hermes_api_key: String,

    /// Active colour scheme for the Slint design tokens (`theme.slint`).
    /// 0 = Glacier (default, cool graphite + blue accent), 1 = Graphite
    /// (warm charcoal + teal), 2 = Obsidian (blue-black + violet), 3 =
    /// Light Frost (daytime light mode). Out-of-range values clamp to 0
    /// at the `Theme.scheme` set site. `#[serde(default)]` → old configs
    /// land on Glacier. v0.1.2.
    pub color_scheme: i32,

    /// Machine-local overrides only. Missing actions use the platform defaults.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub shortcut_overrides: std::collections::BTreeMap<String, String>,

    /// Tile body font size in px. Default 12. Reasonable range 11-18.
    #[serde(default = "default_tile_font_size")]
    pub tile_font_size: u32,

    /// Pre-written answer snippets. Each snippet has a short trigger key
    /// (e.g. "k8s", "pg") that the user can invoke via the palette to
    /// instantly spawn a tile with the body text — zero AI latency,
    /// zero cost. Great for the 5-6 "give me the template" questions
    /// that come up every interview (incident-response framework, SLI
    /// design, postgres tuning checklist, etc.).
    pub snippets: Vec<Snippet>,

    /// Phase E6 v20 — tile body opacity (0.5..1.0). Lets the user see
    /// THROUGH tiles to the meeting window underneath. Default 1.0 =
    /// opaque (current behaviour). Cherry-picked from the design
    /// bundle 2 `body-opacity` prop; only this one design change was
    /// adopted — see cycle 26 chat thread for risk-analysis rationale.
    #[serde(default = "default_tile_body_opacity")]
    pub tile_body_opacity: f32,

    /// Windows and Omarchy tile inactivity timeout in seconds. Zero disables automatic closing.
    /// The persisted field keeps its original name for compatibility.
    #[serde(default = "default_omarchy_tile_idle_seconds")]
    pub omarchy_tile_idle_seconds: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Snippet {
    /// Short trigger key, case-insensitive (e.g. "k8s", "pg-tune").
    pub key: String,
    /// Human-readable title shown as the tile's question text.
    pub title: String,
    /// Body — full markdown rendered in the tile.
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextProfile {
    pub name: String,
    pub context: String,
}

/// Name given to the auto-migrated profile seeded from a pre-profiles
/// `meeting_context` (see `load`).
pub const DEFAULT_PROFILE_NAME: &str = "Основной";

/// Fall back to a saved bearer only for the API it belongs to.
fn inherited_endpoint_bearer(explicit: &str, url: &str, saved: &str, saved_url: &str) -> String {
    if !explicit.trim().is_empty() {
        return explicit.to_owned();
    }
    if url.trim().is_empty()
        || crate::ai::normalize_compatible_base_url(saved_url).is_ok_and(|base| {
            crate::ai::normalize_compatible_base_url(url).as_ref().ok() == Some(&base)
        })
    {
        return saved.to_owned();
    }
    String::new()
}

/// Whether two resolved endpoints would send the same request to the same
/// place with the same credential and model.
fn endpoint_route_eq(left: &AiEndpoint, right: &AiEndpoint) -> bool {
    left.protocol == right.protocol
        && left.base_url == right.base_url
        && left.bearer == right.bearer
        && left.model == right.model
        && left.reasoning_effort == right.reasoning_effort
        && left.is_local == right.is_local
}

impl Config {
    pub fn remember_local_voice(&mut self) {
        // ZONOS has one fixed voice. Preserve the last configurable voice
        // across a switch from ZONOS to an online provider and back.
        if matches!(self.tts_engine.as_str(), "piper" | "tera") && !self.tts_voice.is_empty() {
            self.tts_previous_local_voice.clone_from(&self.tts_voice);
        }
    }

    pub fn restore_local_voice(&mut self, engine: &str) {
        if engine.trim().eq_ignore_ascii_case(crate::zonos::ENGINE) {
            self.tts_voice = crate::zonos::VOICE.into();
            return;
        }
        let previous = crate::tts::parse_voice_ref(&self.tts_previous_local_voice);
        if !self.tts_previous_local_voice.starts_with("zonos:")
            && !previous.id.is_empty()
            && previous.engine == crate::tts::parse_engine(engine)
        {
            self.tts_voice.clone_from(&self.tts_previous_local_voice);
        } else {
            self.tts_voice.clear();
        }
    }

    #[must_use]
    pub fn uses_subscription_tts(&self) -> bool {
        self.tts_engine == SUBSCRIPTION_TTS_ENGINE
    }

    #[must_use]
    pub fn uses_zonos_tts(&self) -> bool {
        self.tts_engine == crate::zonos::ENGINE
    }

    /// Whether deterministic application chrome and notices should use Russian.
    /// AI answer language is a separate `response_language` preference.
    #[must_use]
    pub fn ui_is_ru(&self) -> bool {
        self.ui_language == "ru"
    }

    /// Index of the active profile within `context_profiles`, if one is set and
    /// still present.
    #[must_use]
    pub fn active_profile_index(&self) -> Option<usize> {
        let name = self.active_profile.as_deref()?;
        self.context_profiles.iter().position(|p| p.name == name)
    }

    /// Select a profile by index: make it active and load its context into the
    /// live `meeting_context`. No-op if `idx` is out of range.
    pub fn select_profile(&mut self, idx: usize) {
        if let Some(p) = self.context_profiles.get(idx) {
            self.active_profile = Some(p.name.clone());
            self.meeting_context = p.context.clone();
        }
    }

    /// Add a new BLANK profile and make it active, clearing the live
    /// `meeting_context` so the editor starts empty. Rejects a blank or
    /// duplicate name; returns the new index on success.
    ///
    /// NOTE: a new profile deliberately does NOT inherit the previously-active
    /// profile's context. Before, it cloned `self.meeting_context` (which held
    /// the active profile's text), so creating "FOOT" while "ninitux" was
    /// active silently copied ninitux's description into FOOT — surprising and
    /// reported as a bug. Clearing `meeting_context` also keeps it in sync with
    /// the new (empty) active profile, so the next AI call doesn't use the old
    /// profile's context while a fresh profile is "active".
    pub fn add_profile(&mut self, name: &str) -> Option<usize> {
        let name = name.trim();
        if name.is_empty() || self.context_profiles.iter().any(|p| p.name == name) {
            return None;
        }
        self.context_profiles.push(ContextProfile {
            name: name.to_string(),
            context: String::new(),
        });
        self.active_profile = Some(name.to_string());
        self.meeting_context = String::new();
        Some(self.context_profiles.len() - 1)
    }

    /// Rename the active profile. Rejects a blank or duplicate name; returns
    /// whether a rename happened.
    pub fn rename_active_profile(&mut self, new_name: &str) -> bool {
        let new_name = new_name.trim();
        if new_name.is_empty() || self.context_profiles.iter().any(|p| p.name == new_name) {
            return false;
        }
        if let Some(idx) = self.active_profile_index() {
            self.context_profiles[idx].name = new_name.to_string();
            self.active_profile = Some(new_name.to_string());
            return true;
        }
        false
    }

    /// Delete the active profile. The profile that slides into its slot (or the
    /// first remaining one) becomes active and loads into `meeting_context`; if
    /// none remain, clear the live text so legacy migration cannot resurrect it.
    pub fn delete_active_profile(&mut self) {
        if let Some(idx) = self.active_profile_index() {
            self.deleted_profiles
                .insert(0, self.context_profiles.remove(idx));
            let next = self
                .context_profiles
                .get(idx)
                .or_else(|| self.context_profiles.first())
                .map(|p| (p.name.clone(), p.context.clone()));
            match next {
                Some((name, ctx)) => {
                    self.active_profile = Some(name);
                    self.meeting_context = ctx;
                }
                None => {
                    self.active_profile = None;
                    self.meeting_context.clear();
                }
            }
        }
    }

    /// Keep both copies when a profile name is already in use.
    #[must_use]
    pub fn unique_profile_name(&self, base: &str) -> String {
        let mut name = base.to_owned();
        let mut suffix = 2;
        while self.context_profiles.iter().any(|p| p.name == name) {
            name = format!("{base} ({suffix})");
            suffix += 1;
        }
        name
    }

    /// Restoring never replaces a newer profile that reused the name.
    pub fn restore_profile(&mut self, index: usize) -> bool {
        let Some(profile) = self.deleted_profiles.get(index) else {
            return false;
        };
        let name = self.unique_profile_name(&profile.name);
        let mut restored = self.deleted_profiles.remove(index);
        restored.name = name;
        self.context_profiles.push(restored);
        self.select_profile(self.context_profiles.len() - 1);
        true
    }

    /// Permanently remove one profile from the trash.
    pub fn purge_deleted_profile(&mut self, index: usize) -> bool {
        if index < self.deleted_profiles.len() {
            self.deleted_profiles.remove(index);
            true
        } else {
            false
        }
    }

    /// Permanently remove every profile from the trash. Returns how many were removed.
    pub fn clear_deleted_profiles(&mut self) -> usize {
        let count = self.deleted_profiles.len();
        self.deleted_profiles.clear();
        count
    }

    /// Materialize unnamed notes on the first save, before another profile
    /// can replace the live field. Old configurations use the same migration.
    fn retain_unnamed_context(&mut self) -> bool {
        if self.active_profile_index().is_some() {
            return false;
        }
        if self.meeting_context.trim().is_empty() {
            // Do not leave a dangling selection that no picker row can match.
            return self.active_profile.take().is_some();
        }
        let name = if let Some(profile) = self
            .context_profiles
            .iter()
            .find(|p| p.context == self.meeting_context)
        {
            profile.name.clone()
        } else {
            let name = self.unique_profile_name(if self.ui_is_ru() {
                DEFAULT_PROFILE_NAME
            } else {
                "Main"
            });
            self.context_profiles.push(ContextProfile {
                name: name.clone(),
                context: self.meeting_context.clone(),
            });
            name
        };
        self.active_profile = Some(name);
        true
    }

    pub fn save_active_context(&mut self, text: &str) {
        self.meeting_context = text.to_string();
        if let Some(idx) = self.active_profile_index() {
            self.context_profiles[idx].context = text.to_string();
        } else {
            self.retain_unnamed_context();
        }
    }
}

const FACTORY_BRIDGE_URL: &str = "http://192.168.0.142:18902/v1";
const FACTORY_BRIDGE_MODEL: &str = "claude-haiku-4-5";

/// Provider id for the verified Ninitux P100 gateway route.
pub const P100_PROVIDER: &str = "p100";

/// The one fixed release base URL of the Ninitux P100 gateway. The token is
/// only ever attached to exactly this origin (or the debug fixture below).
/// Reuses the sibling guided-setup contract constant so the route and the
/// resolver cannot drift.
pub const P100_RELEASE_BASE_URL: &str = crate::guided_setup::p100::BASE_URL;

/// The isolated vpnctld base used by the debug-only synthetic loopback
/// fixture. It is not a production route.
#[cfg(all(debug_assertions, feature = "setup-ui-test"))]
pub const P100_LOOPBACK_BASE_URL: &str = "http://127.0.0.1:19404/api/v1/suflyor/p100/v1";

/// Exact-origin allowlist for the P100 text route. A saved or imported
/// base_url alone never authorizes a credential: both the address and its
/// binding must be one of these fixed origins. Also used by
/// [`crate::ai::AiEndpoint::is_unmetered_remote`] so the owner's subscription
/// gateway is never billed at the cloud fallback rate.
pub(crate) fn p100_origin_allowed(base_url: &str) -> bool {
    let base_url = base_url.trim();
    if base_url == P100_RELEASE_BASE_URL {
        return true;
    }
    #[cfg(all(debug_assertions, feature = "setup-ui-test"))]
    {
        if base_url == P100_LOOPBACK_BASE_URL {
            return true;
        }
    }
    false
}

impl Config {
    /// The historical sample is not a user-selected connection until it has a
    /// saved credential or has successfully answered a keyless probe.
    pub fn has_factory_bridge_example(&self) -> bool {
        self.ai_bearer.is_empty()
            && self.ai_keyless_bridge_url.is_empty()
            && self.ai_base_url.trim_end_matches('/') == FACTORY_BRIDGE_URL
            && self.ai_model == FACTORY_BRIDGE_MODEL
    }

    /// True only when both the factory sample bridge AND every Vision (F8) field
    /// remain completely untouched defaults. Used to suggest enabling F8 on a
    /// newly chosen image-capable provider without ever overriding an explicit
    /// `off` or custom Vision setup.
    #[must_use]
    pub fn vision_is_unconfigured_factory(&self) -> bool {
        self.has_factory_bridge_example()
            && self.vision_provider == "cloud"
            && self.vision_base_url.trim().is_empty()
            && self.vision_bearer.trim().is_empty()
            && self.vision_model.trim().is_empty()
            && self.ai_bearer.trim().is_empty()
    }

    pub fn defaults() -> Self {
        Self {
            config_version: CURRENT_CONFIG_VERSION,
            meeting_context: String::new(),
            context_profiles: vec![],
            deleted_profiles: vec![],
            active_profile: None,
            mic_device: None,
            system_audio_device: None,
            macos_system_output_uid: None,
            macos_mic_fallback: false,
            ai_base_url: FACTORY_BRIDGE_URL.into(),
            ai_bearer: String::new(),
            ai_keyless_bridge_url: String::new(),
            ai_model: FACTORY_BRIDGE_MODEL.into(),
            prep_model: "claude-sonnet-4-6".into(),
            ai_cloud_vision: false,
            ai_prompt_cache: false,
            ai_provider: default_ai_provider(),
            subscription_answer_id: String::new(),
            openai_base_url: default_openai_base_url(),
            openai_model: default_openai_model(),
            ai_reasoning_effort: String::new(),
            openai_reasoning_effort: String::new(),
            anthropic_base_url: default_anthropic_base_url(),
            anthropic_model: default_anthropic_model(),
            codex_model: String::new(),
            codex_reasoning_effort: String::new(),
            codex_vision_model: String::new(),
            ai_mlx_model: default_ai_mlx_model(),
            vision_mlx_model: default_vision_mlx_model(),
            ai_local_base_url: default_ai_local_base_url(),
            ai_local_bearer: String::new(),
            ai_local_model: String::new(),
            ai_local_ownership: LocalServerOwnership::Auto,
            ai_local_custom_gguf: String::new(),
            ai_local_prep_model: String::new(),
            ai_local_vision: false,
            ai_local_thinking: false,
            ai_local_recipe: None,
            ai_local_basalt_file: String::new(),
            ai_local_thinking_override: None,
            ai_agent_tools: true,
            ai_web_search: false,
            ai_strata_dir: String::new(),
            ai_strata_config: String::new(),
            ai_local_quality: false,
            ai_local_context: default_ai_local_context(),
            ai_p100_base_url: String::new(),
            ai_p100_model: String::new(),
            ai_p100_bearer: String::new(),
            ai_p100_bearer_url: String::new(),
            vision_provider: default_vision_provider(),
            vision_base_url: String::new(),
            vision_bearer: String::new(),
            vision_model: String::new(),
            vision_local_base_url: String::new(),
            vision_local_bearer: String::new(),
            vision_local_model: String::new(),
            vision_phonetics: false,
            vision_test_practice: false,
            tts_voice: "tera:ru_f1".into(),
            tts_previous_local_voice: String::new(),
            tts_engine: "tera".into(),
            subscription_tts_processor: String::new(),
            tts_rate: 0,
            response_language: "ru".into(),
            groq_api_key: String::new(),
            stt_language: Some("ru".into()),
            stt_model: "whisper-large-v3".into(),
            stt_provider: default_stt_provider(),
            subscription_stt_id: String::new(),
            subscription_stt_processor: String::new(),
            stt_gigaam_dir: default_stt_gigaam_dir(),
            stt_gigaam_v3_custom_dir: String::new(),
            stt_gigaam_gpu: default_stt_gigaam_gpu(),
            stt_whisper_url: default_stt_whisper_url(),
            stt_whisper_bearer: String::new(),
            stt_whisper_model: default_stt_whisper_model(),
            tile_monitor_name: None,
            stealth_enabled: false, // OFF by default — easier to debug & not every use case needs stealth
            trigger_keywords: default_trigger_keywords(),
            semantic_detector_mode: default_semantic_detector_mode(),
            semantic_output_mode: default_semantic_output_mode(),
            semantic_model_tier: default_semantic_model_tier(),
            semantic_gpu_mode: default_semantic_gpu_mode(),
            auto_tiles_enabled: true,
            ui_language: default_ui_language(),
            text_ask_pos: None,
            hermes_bridge_enabled: false,
            hermes_bridge_port: default_hermes_bridge_port(),
            hermes_bridge_token: String::new(),
            hermes_bridge_host: default_hermes_bridge_host(),
            hermes_api_url: default_hermes_api_url(),
            hermes_api_key: String::new(),
            color_scheme: 0,
            shortcut_overrides: Default::default(),
            tile_font_size: default_tile_font_size(),
            snippets: default_snippets(),
            post_meeting_debrief_enabled: default_post_meeting_debrief_enabled(),
            live_coaching_tiles_enabled: false,
            record_audio_enabled: default_record_audio_enabled(),
            record_retention_sessions: default_record_retention_sessions(),
            record_retention_days: 0,
            journal_retention_sessions: default_journal_retention_sessions(),
            journal_max_total_mb: default_journal_max_total_mb(),
            record_max_total_mb: default_record_max_total_mb(),
            session_archive_enabled: default_session_archive_enabled(),
            auto_export_on_quit: false,
            max_session_cost_usd: default_max_session_cost_usd(),
            detector_skip_mic: default_detector_skip_mic(),
            auto_tile_every_line: false,
            ai_fast_answers: true,
            suppress_tiles: false,
            deep_lock: false,
            compact_bar: false,
            tile_body_opacity: default_tile_body_opacity(),
            omarchy_tile_idle_seconds: default_omarchy_tile_idle_seconds(),
        }
    }
}

/// Default cloud vision model when `vision_model` is unset — Sonnet (strong
/// vision + present in the ai.rs pricing table).
pub const DEFAULT_VISION_MODEL: &str = "claude-sonnet-4-6";

/// One subsystem's config-only readiness for the diagnostics panel (#131).
/// `detail` carries only NEUTRAL values (provider tag, URL, model, device) —
/// never a bearer / API-key value.
#[derive(Debug, Clone)]
pub struct ReadinessItem {
    /// True if the active config for this subsystem is complete enough to use.
    pub configured: bool,
    /// Short neutral detail (e.g. "local · http://… · gemma-4"); may be empty.
    pub detail: String,
}

/// Config-only (no network / no audio) readiness snapshot for the diagnostics
/// panel. Built by [`Config::readiness`]; the live AI/STT pings are layered on
/// top by the UI via the existing test handlers.
#[derive(Debug, Clone)]
pub struct ReadinessReport {
    pub ai: ReadinessItem,
    pub stt: ReadinessItem,
    pub mic: ReadinessItem,
    pub sys: ReadinessItem,
    /// Separate vision channel (F8 screenshots). `configured` is false when the
    /// provider is "off" (feature intentionally disabled) — the UI renders that
    /// as a neutral "off", not an error.
    pub vision: ReadinessItem,
    pub stealth_on: bool,
}

impl Config {
    pub fn system_capture_device(&self) -> Option<String> {
        #[cfg(target_os = "macos")]
        {
            self.macos_system_output_uid.clone()
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.system_audio_device.clone()
        }
    }

    pub fn mic_capture_device(&self) -> Option<String> {
        #[cfg(target_os = "macos")]
        {
            let uid = self
                .mic_device
                .as_deref()?
                .strip_prefix(MACOS_MIC_UID_PREFIX)?;
            if self.macos_mic_fallback {
                Some(format!("{MACOS_MIC_FALLBACK_PREFIX}{uid}"))
            } else {
                self.mic_device.clone()
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.mic_device.clone()
        }
    }

    pub fn semantic_uses_local_model(&self) -> bool {
        self.semantic_detector_mode == "local_model"
    }

    pub fn semantic_uses_question_queue(&self) -> bool {
        self.semantic_output_mode == "question_queue"
    }

    pub fn ai_is_local(&self) -> bool {
        matches!(self.ai_provider.as_str(), "local" | "mlx")
    }

    pub fn semantic_resolved_gpu_offload(&self) -> bool {
        self.semantic_gpu_mode == "auto" && !self.ai_is_local()
    }

    pub fn same_local_route(&self, before: &Self) -> bool {
        self.ai_provider == before.ai_provider
            && self.ai_local_base_url == before.ai_local_base_url
            && self.ai_local_model == before.ai_local_model
            && self.ai_local_ownership == before.ai_local_ownership
            && self.ai_local_bearer == before.ai_local_bearer
            && self.ai_strata_dir == before.ai_strata_dir
            && self.ai_strata_config == before.ai_strata_config
    }

    /// Activate the verified Ninitux P100 gateway as the text-answer route.
    ///
    /// Guided setup calls this on a private CLONE only after the candidate
    /// endpoint returned a real completion, then persists it with the usual
    /// race and deep-lock checks. Only the P100 fields and `ai_provider`
    /// change: the person's existing cloud bridge, local model and screenshot
    /// credentials stay untouched. A "same as the answer model" screenshot
    /// route is turned off because the gateway is text-only; an explicitly
    /// chosen screenshot route is preserved.
    ///
    /// The access token is bound to the canonical gateway address confirmed by
    /// guided setup. The resolver ([`Self::ai_endpoint`]) attaches it only
    /// while the saved address still equals that binding AND is one of the
    /// fixed [`P100_RELEASE_BASE_URL`] / debug-fixture origins, so a later
    /// edit or import cannot forward the token to another server.
    pub fn set_p100_route(&mut self, base_url: &str, model: &str, access_token: &str) {
        // Match the sibling guided-setup contract: strip a trailing slash or a
        // `/chat/completions`-style request suffix before the fixed-origin
        // allowlist is applied. A foreign host or path is still rejected by
        // the resolver.
        let base_url = crate::ai::normalize_compatible_base_url(base_url)
            .unwrap_or_else(|_| base_url.trim().trim_end_matches('/').to_string());
        self.ai_provider = P100_PROVIDER.to_string();
        self.ai_p100_model = model.trim().to_string();
        self.ai_p100_bearer = access_token.trim().to_string();
        self.ai_p100_base_url.clone_from(&base_url);
        self.ai_p100_bearer_url = base_url;
        if self.vision_provider == "same" {
            self.vision_provider = "off".into();
        }
    }

    /// True when the active answer and screenshot routes are still the ones a
    /// guided P100 probe started from. Unrelated drafts (devices, profiles,
    /// language) may change while the probe runs; editing either active route
    /// must discard the probe's result instead of overwriting the newer edit.
    #[must_use]
    pub fn same_p100_route(&self, before: &Self) -> bool {
        self.same_answer_and_vision_routes(before)
    }

    pub(crate) fn same_answer_and_vision_routes(&self, before: &Self) -> bool {
        // Resolution can map two different saved models to the same live model.
        if (self.ai_provider == P100_PROVIDER || self.vision_provider == P100_PROVIDER)
            && (self.ai_p100_model != before.ai_p100_model
                || self.ai_p100_base_url != before.ai_p100_base_url
                || self.ai_p100_bearer_url != before.ai_p100_bearer_url
                || self.ai_p100_bearer != before.ai_p100_bearer)
        {
            return false;
        }
        if self.ai_provider != before.ai_provider
            || self.vision_provider != before.vision_provider
            || !endpoint_route_eq(&self.ai_endpoint(false), &before.ai_endpoint(false))
        {
            return false;
        }
        match (self.vision_endpoint(), before.vision_endpoint()) {
            (None, None) => true,
            (Some(left), Some(right)) => endpoint_route_eq(&left, &right),
            _ => false,
        }
    }

    fn preserve_shared_vision(&mut self) -> Result<()> {
        if self.vision_provider == "same" {
            if let Some(previous) = self.vision_endpoint() {
                match self.ai_provider.as_str() {
                    "cloud" => {
                        self.vision_base_url.clone_from(&previous.base_url);
                        self.vision_bearer.clone_from(&previous.bearer);
                        self.vision_model.clone_from(&previous.model);
                    }
                    "local" => {
                        self.vision_local_base_url.clone_from(&previous.base_url);
                        self.vision_local_bearer.clone_from(&previous.bearer);
                        self.vision_local_model.clone_from(&previous.model);
                    }
                    "mlx" => self.vision_mlx_model.clone_from(&previous.model),
                    "codex" if previous.reasoning_effort.is_none() => {}
                    _ => anyhow::bail!("Choose an independent screenshot model first"),
                }
                self.vision_provider.clone_from(&self.ai_provider);
                if !self
                    .vision_endpoint()
                    .is_some_and(|endpoint| endpoint_route_eq(&endpoint, &previous))
                {
                    anyhow::bail!("Choose an independent screenshot model first");
                }
            }
        }
        Ok(())
    }

    pub fn set_guided_p100_route(
        &mut self,
        base_url: &str,
        model: &str,
        token: &str,
    ) -> Result<()> {
        let mut next = self.clone();
        next.preserve_shared_vision()?;
        next.set_p100_route(base_url, model, token);
        *self = next;
        Ok(())
    }

    pub(crate) fn set_subscription_answer_route(&mut self, alias: &str) -> Result<()> {
        self.preserve_shared_vision()?;
        self.ai_provider = "subscription".into();
        self.subscription_answer_id = alias.into();
        Ok(())
    }

    /// Subscription answer routes never take an automatic screenshot.
    /// The separate `vision_provider` route is unaffected.
    #[must_use]
    pub fn text_route_rejects_screenshots(&self) -> bool {
        matches!(self.ai_provider.as_str(), P100_PROVIDER | "subscription")
    }

    /// F8 requires its own explicit selection. Never infer permission to send
    /// screenshots from the active text route, or reuse a bridge credential.
    pub fn p100_vision_endpoint(&self) -> Option<AiEndpoint> {
        let bearer = self.p100_scoped_bearer();
        let base_url = self.p100_endpoint_base();
        let model = if base_url == P100_RELEASE_BASE_URL {
            crate::guided_setup::p100::live_model_or(&self.ai_p100_model)
        } else {
            self.ai_p100_model.clone()
        };
        if bearer.is_empty() || model.trim().is_empty() {
            return None;
        }
        Some(AiEndpoint {
            protocol: AiProtocol::OpenAiCompatible,
            base_url,
            bearer,
            model,
            reasoning_effort: None,
            is_local: false,
            local_policy: None,
        })
    }

    /// The token for the P100 route, or an empty string when the route address
    /// no longer matches the address the token was issued for or is not one of
    /// the fixed gateway origins.
    fn p100_scoped_bearer(&self) -> String {
        let base = self.ai_p100_base_url.trim();
        let bound = self.ai_p100_bearer_url.trim();
        if base.is_empty() || bound.is_empty() || base != bound || !p100_origin_allowed(base) {
            return String::new();
        }
        self.ai_p100_bearer.trim().to_string()
    }

    /// The P100 base URL, or empty when it is not one of the fixed origins.
    /// An empty base makes the resolver fail closed: no request is formed and
    /// no credential can be attached to a foreign address.
    fn p100_endpoint_base(&self) -> String {
        let base = self.ai_p100_base_url.trim();
        if p100_origin_allowed(base) {
            base.to_string()
        } else {
            String::new()
        }
    }

    fn resolve_local_policy(
        &self,
        model: &str,
        recipe_id: Option<&str>,
        external: bool,
    ) -> crate::local_ai::catalog::LocalRequestPolicy {
        let mut policy = if let Some(catalog) = crate::local_ai::catalog::active_catalog() {
            catalog.local_request_policy(
                recipe_id,
                self.ai_local_thinking_override,
                self.ai_local_thinking,
                model,
            )
        } else {
            crate::local_ai::catalog::LocalRequestPolicy::legacy(self.ai_local_thinking)
        };
        if external {
            policy.is_external = true;
        }
        policy
    }

    /// Resolve the structuring model for `prep=true`, otherwise the live model.
    /// An empty local prep model falls back to the local live model.
    #[must_use]
    pub fn ai_endpoint(&self, prep: bool) -> AiEndpoint {
        match self.ai_provider.as_str() {
            "mlx" => {
                let endpoint = crate::mlx_runtime::active_endpoint_for_model(&self.ai_mlx_model);
                AiEndpoint {
                    protocol: AiProtocol::OpenAiCompatible,
                    base_url: endpoint
                        .as_ref()
                        .map_or_else(String::new, |e| e.base_url.clone()),
                    bearer: endpoint
                        .as_ref()
                        .map_or_else(String::new, |e| e.bearer.clone()),
                    model: self.ai_mlx_model.clone(),
                    reasoning_effort: None,
                    is_local: true,
                    local_policy: Some(crate::local_ai::catalog::LocalRequestPolicy::legacy(
                        self.ai_local_thinking,
                    )),
                }
            }
            "local" => {
                let distinct_prep = prep
                    && !self.ai_local_prep_model.trim().is_empty()
                    && self.ai_local_prep_model != self.ai_local_model;
                let model = if prep && !self.ai_local_prep_model.trim().is_empty() {
                    self.ai_local_prep_model.clone()
                } else {
                    self.ai_local_model.clone()
                };
                let recipe_id = if distinct_prep {
                    None
                } else {
                    self.ai_local_recipe.as_deref()
                };
                let is_external = self.ai_local_ownership == LocalServerOwnership::External;
                let local_policy = Some(self.resolve_local_policy(&model, recipe_id, is_external));
                AiEndpoint {
                    protocol: AiProtocol::OpenAiCompatible,
                    base_url: self.ai_local_base_url.clone(),
                    bearer: self.ai_local_bearer.clone(),
                    model,
                    reasoning_effort: None,
                    is_local: true,
                    local_policy,
                }
            }
            P100_PROVIDER => {
                let base_url = self.p100_endpoint_base();
                let model = if base_url == P100_RELEASE_BASE_URL {
                    crate::guided_setup::p100::live_model_or(&self.ai_p100_model)
                } else {
                    self.ai_p100_model.clone()
                };
                AiEndpoint {
                    protocol: AiProtocol::OpenAiCompatible,
                    base_url,
                    bearer: self.p100_scoped_bearer(),
                    model,
                    reasoning_effort: None,
                    // An ordinary remote OpenAI-compatible endpoint: metered,
                    // bearer-gated, and never mistaken for local inference.
                    is_local: false,
                    local_policy: None,
                }
            }
            "subscription" => AiEndpoint {
                protocol: AiProtocol::SubscriptionAnswers,
                base_url: String::new(),
                bearer: String::new(),
                model: if prep {
                    String::new()
                } else {
                    self.subscription_answer_id.clone()
                },
                reasoning_effort: None,
                is_local: false,
                local_policy: None,
            },
            "openai" => AiEndpoint {
                protocol: AiProtocol::OpenAiResponses,
                base_url: self.openai_base_url.clone(),
                bearer: protected_provider_secret(SecretSlot::OpenAi),
                model: self.openai_model.clone(),
                reasoning_effort: None,
                is_local: false,
                local_policy: None,
            },
            "anthropic" => AiEndpoint {
                protocol: AiProtocol::AnthropicMessages,
                base_url: self.anthropic_base_url.clone(),
                bearer: protected_provider_secret(SecretSlot::Anthropic),
                model: self.anthropic_model.clone(),
                reasoning_effort: None,
                is_local: false,
                local_policy: None,
            },
            "codex" if cfg!(any(windows, target_os = "linux")) => AiEndpoint {
                protocol: AiProtocol::CodexSubscription,
                base_url: String::new(),
                bearer: String::new(),
                model: self.codex_model.clone(),
                reasoning_effort: (!self.codex_reasoning_effort.trim().is_empty())
                    .then(|| self.codex_reasoning_effort.clone()),
                is_local: false,
                local_policy: None,
            },
            // The subscription adapter supports native Windows and Linux.
            // Keep unsupported platforms fail-closed rather than silently
            // billing the configured cloud bridge.
            "codex" => AiEndpoint {
                protocol: AiProtocol::OpenAiCompatible,
                base_url: String::new(),
                bearer: String::new(),
                model: String::new(),
                reasoning_effort: None,
                is_local: false,
                local_policy: None,
            },
            _ => AiEndpoint {
                protocol: AiProtocol::OpenAiCompatible,
                base_url: self.ai_base_url.clone(),
                bearer: self.ai_bearer.clone(),
                model: if prep {
                    self.prep_model.clone()
                } else {
                    self.ai_model.clone()
                },
                reasoning_effort: None,
                is_local: false,
                local_policy: None,
            },
        }
    }

    /// V0.8.0 (Поток D) — one-shot CLOUD escalation endpoint. A local provider
    /// escalates through the legacy cloud bridge; a direct cloud provider stays
    /// on its native API. Used when the user escalates a single hard question (a
    /// Shift+F9 ask, a per-tile "↑ ask the smart model", or a 🧠 follow-up)
    /// without flipping the persistent provider — so the default stays local
    /// (free, private) and there is no "forgot to switch back" trap.
    ///
    /// NOTE this gives a STRONGER model (deeper reasoning), NOT live web access —
    /// the cloud model still has a training cutoff. Live "2026 facts" would need
    /// a separate web-search / tool-use feature (out of scope here).
    ///
    /// `is_local` is forced false so callers bill it + allow screenshots as for
    /// any cloud call. Existing local + bridge configurations retain their exact
    /// routing, including Hermes as an OpenAI-compatible bridge.
    #[must_use]
    pub fn ai_endpoint_cloud(&self) -> AiEndpoint {
        if matches!(
            self.ai_provider.as_str(),
            "openai" | "anthropic" | "codex" | "subscription"
        ) {
            self.ai_endpoint(true)
        } else {
            AiEndpoint {
                protocol: AiProtocol::OpenAiCompatible,
                base_url: self.ai_base_url.clone(),
                bearer: self.ai_bearer.clone(),
                model: self.prep_model.clone(),
                reasoning_effort: None,
                is_local: false,
                local_policy: None,
            }
        }
    }

    /// Can the configured text route also accept images in "same" mode?
    #[must_use]
    pub fn same_text_model_accepts_images_declared(&self) -> bool {
        match self.ai_provider.as_str() {
            "cloud" => self.ai_cloud_vision,
            "mlx" => crate::mlx_install::catalog_model(&self.ai_mlx_model)
                .is_some_and(|model| model.supports_images),
            "local" => self.ai_local_vision,
            "codex" if cfg!(any(windows, target_os = "linux")) => {
                !self.codex_model.trim().is_empty() && self.codex_model == self.codex_vision_model
            }
            // "p100" (separate opt-in), "subscription" and unknown
            // providers never declare image input; an explicit vision route
            // stays independent.
            _ => false,
        }
    }

    /// The reasoning level per remote profile, for
    /// [`crate::ai::set_reasoning_efforts`]: the bridge speaks Chat
    /// Completions, the OpenAI profile the Responses API.
    #[must_use]
    pub fn reasoning_efforts(&self) -> Vec<(AiProtocol, String, String)> {
        [
            (
                AiProtocol::OpenAiCompatible,
                &self.ai_base_url,
                &self.ai_reasoning_effort,
            ),
            (
                AiProtocol::OpenAiResponses,
                &self.openai_base_url,
                &self.openai_reasoning_effort,
            ),
        ]
        .into_iter()
        .filter(|(_, url, effort)| !url.trim().is_empty() && !effort.trim().is_empty())
        .map(|(protocol, url, effort)| {
            (protocol, url.trim().to_string(), effort.trim().to_string())
        })
        .collect()
    }

    /// A bridge that answered a real unauthenticated request may be used again.
    /// Native provider keys and unrelated bridge addresses remain independent.
    pub fn endpoint_has_auth(&self, endpoint: &AiEndpoint) -> bool {
        if endpoint.protocol == AiProtocol::SubscriptionAnswers {
            return !endpoint.model.trim().is_empty();
        }
        !endpoint.requires_bearer()
            || !endpoint.bearer.trim().is_empty()
            || (endpoint.protocol == AiProtocol::OpenAiCompatible
                && !self.ai_keyless_bridge_url.is_empty()
                && crate::ai::normalize_compatible_base_url(&endpoint.base_url)
                    .is_ok_and(|base| base == self.ai_keyless_bridge_url))
    }

    /// Resolve the F8 route. Cloud and local fields fall back to their
    /// respective text endpoints. The cloud model defaults to [`DEFAULT_VISION_MODEL`].
    #[must_use]
    pub fn vision_endpoint(&self) -> Option<AiEndpoint> {
        let mut endpoint = self.resolve_vision_endpoint()?;
        if !endpoint.bearer.is_empty()
            && crate::local_ai::port_auth::credential(&endpoint.base_url, &endpoint.bearer)
                .value
                .is_empty()
        {
            endpoint.bearer.clear();
        }
        Some(endpoint)
    }

    fn resolve_vision_endpoint(&self) -> Option<AiEndpoint> {
        let pick = |specific: &str, fallback: &str| {
            if specific.trim().is_empty() {
                fallback.to_string()
            } else {
                specific.to_string()
            }
        };
        match self.vision_provider.as_str() {
            // macOS settings have no P100 vision selector; fail closed rather
            // than routing F8 silently after a portable config import.
            P100_PROVIDER if !cfg!(target_os = "macos") => self.p100_vision_endpoint(),
            P100_PROVIDER => None,
            "same" if !self.same_text_model_accepts_images_declared() => None,
            "same" => Some(self.ai_endpoint(false)),
            "cloud" => Some(AiEndpoint {
                protocol: AiProtocol::OpenAiCompatible,
                base_url: pick(&self.vision_base_url, &self.ai_base_url),
                bearer: inherited_endpoint_bearer(
                    &self.vision_bearer,
                    &self.vision_base_url,
                    &self.ai_bearer,
                    &self.ai_base_url,
                ),
                model: pick(&self.vision_model, DEFAULT_VISION_MODEL),
                reasoning_effort: None,
                is_local: false,
                local_policy: None,
            }),
            "mlx" => {
                let selected = crate::mlx_install::catalog_model(&self.vision_mlx_model)
                    .filter(|model| model.supports_images)?;
                let endpoint = crate::mlx_runtime::active_endpoint_for_model(selected.id);
                Some(AiEndpoint {
                    protocol: AiProtocol::OpenAiCompatible,
                    base_url: endpoint
                        .as_ref()
                        .map_or_else(String::new, |endpoint| endpoint.base_url.clone()),
                    bearer: endpoint
                        .as_ref()
                        .map_or_else(String::new, |endpoint| endpoint.bearer.clone()),
                    model: selected.id.to_string(),
                    reasoning_effort: None,
                    is_local: true,
                    local_policy: Some(crate::local_ai::catalog::LocalRequestPolicy::legacy(
                        self.ai_local_thinking,
                    )),
                })
            }
            "local" => {
                let base_url = pick(&self.vision_local_base_url, &self.ai_local_base_url);
                let model = pick(&self.vision_local_model, &self.ai_local_model);
                let inherits_text =
                    base_url == self.ai_local_base_url && model == self.ai_local_model;
                let recipe_id = inherits_text
                    .then_some(self.ai_local_recipe.as_deref())
                    .flatten();
                let is_external = self.ai_local_ownership == LocalServerOwnership::External
                    && base_url == self.ai_local_base_url;
                let local_policy = Some(self.resolve_local_policy(&model, recipe_id, is_external));
                Some(AiEndpoint {
                    protocol: AiProtocol::OpenAiCompatible,
                    base_url,
                    bearer: inherited_endpoint_bearer(
                        &self.vision_local_bearer,
                        &self.vision_local_base_url,
                        &self.ai_local_bearer,
                        &self.ai_local_base_url,
                    ),
                    model,
                    reasoning_effort: None,
                    is_local: true,
                    local_policy,
                })
            }
            "openai" => Some(AiEndpoint {
                protocol: AiProtocol::OpenAiResponses,
                base_url: self.openai_base_url.clone(),
                bearer: protected_provider_secret(SecretSlot::OpenAi),
                model: self.openai_model.clone(),
                reasoning_effort: None,
                is_local: false,
                local_policy: None,
            }),
            "anthropic" => Some(AiEndpoint {
                protocol: AiProtocol::AnthropicMessages,
                base_url: self.anthropic_base_url.clone(),
                bearer: protected_provider_secret(SecretSlot::Anthropic),
                model: self.anthropic_model.clone(),
                reasoning_effort: None,
                is_local: false,
                local_policy: None,
            }),
            "codex"
                if cfg!(any(windows, target_os = "linux"))
                    && !self.codex_vision_model.trim().is_empty() =>
            {
                Some(AiEndpoint {
                    protocol: AiProtocol::CodexSubscription,
                    base_url: String::new(),
                    bearer: String::new(),
                    model: self.codex_vision_model.clone(),
                    reasoning_effort: None,
                    is_local: false,
                    local_policy: None,
                })
            }
            _ => None, // "off" (or unknown) → feature disabled
        }
    }

    /// Readiness snapshot for the diagnostics panel (#131). It performs no
    /// network or audio work; direct providers may read their protected key
    /// from Windows Credential Manager. `detail` strings carry NO secrets.
    #[must_use]
    pub fn readiness(&self) -> ReadinessReport {
        // AI — resolve the ACTIVE provider (local vs cloud) via the resolver.
        let ep = self.ai_endpoint(false);
        let account_route = matches!(
            ep.protocol,
            AiProtocol::CodexSubscription | AiProtocol::SubscriptionAnswers
        );
        let ai_configured = if ep.protocol == AiProtocol::SubscriptionAnswers {
            !ep.model.trim().is_empty() && crate::guided_setup::has_identity()
        } else if account_route {
            !ep.model.trim().is_empty()
        } else {
            !ep.base_url.trim().is_empty()
                && !ep.model.trim().is_empty()
                && self.endpoint_has_auth(&ep)
        };
        let ai_detail = if ai_configured {
            let provider = match ep.protocol {
                AiProtocol::OpenAiCompatible if ep.is_local => "local",
                AiProtocol::OpenAiCompatible if self.ai_provider == P100_PROVIDER => "Ninitux AI",
                AiProtocol::OpenAiCompatible => "cloud",
                AiProtocol::OpenAiResponses => "openai",
                AiProtocol::AnthropicMessages => "anthropic",
                AiProtocol::CodexSubscription => "codex-subscription",
                AiProtocol::SubscriptionAnswers => "subscription",
            };
            if account_route {
                format!("{} · {}", provider, ep.model)
            } else {
                format!("{} · {} · {}", provider, ep.base_url, ep.model)
            }
        } else {
            String::new()
        };

        // STT — the active backend, keyed by `stt_provider`.
        let (stt_configured, stt_detail) = match self.stt_provider.as_str() {
            "gigaam" => {
                let ok = !self.stt_gigaam_dir.trim().is_empty();
                let d = if ok {
                    format!("gigaam · {}", self.stt_gigaam_dir)
                } else {
                    String::new()
                };
                (ok, d)
            }
            "whisper" => {
                let ok = !self.stt_whisper_url.trim().is_empty();
                let d = if ok {
                    format!("whisper · {}", self.stt_whisper_url)
                } else {
                    String::new()
                };
                (ok, d)
            }
            "subscription" => {
                let ok = self.has_subscription_stt_consent();
                (
                    ok,
                    if ok {
                        "subscription".into()
                    } else {
                        String::new()
                    },
                )
            }
            _ => {
                let ok = !self.groq_api_key.trim().is_empty();
                let d = if ok {
                    "groq cloud".to_string()
                } else {
                    String::new()
                };
                (ok, d)
            }
        };

        // Mic / system audio — a None / empty device means "system default",
        // a valid config (configured = true); the live signal check lives on
        // the Audio tab. Empty detail → the UI renders the localized "default".
        let device_detail = |d: &Option<String>| match d.as_deref() {
            Some(name) if name.starts_with(MACOS_MIC_UID_PREFIX) => if self.ui_is_ru() {
                "Выбранный микрофон"
            } else {
                "Selected microphone"
            }
            .into(),
            Some(_) if cfg!(target_os = "macos") => String::new(),
            Some(name) if !name.trim().is_empty() => name.to_string(),
            _ => String::new(),
        };

        // Vision (F8) — resolve the SEPARATE vision channel. "off" → not
        // configured (intentional). detail carries provider + url + model only,
        // never a bearer (mirrors the AI line).
        let (vision_configured, vision_detail) = match self.vision_endpoint() {
            Some(ep) => {
                let is_codex = ep.protocol == AiProtocol::CodexSubscription;
                let auth_ok = self.endpoint_has_auth(&ep);
                let ok = !ep.model.trim().is_empty()
                    && (is_codex || (!ep.base_url.trim().is_empty() && auth_ok));
                let d = if ok {
                    if is_codex {
                        format!("codex · account · {}", ep.model)
                    } else {
                        format!("{} · {} · {}", self.vision_provider, ep.base_url, ep.model)
                    }
                } else {
                    String::new()
                };
                (ok, d)
            }
            None => (false, String::new()),
        };

        ReadinessReport {
            ai: ReadinessItem {
                configured: ai_configured,
                detail: ai_detail,
            },
            stt: ReadinessItem {
                configured: stt_configured,
                detail: stt_detail,
            },
            mic: ReadinessItem {
                configured: true,
                detail: device_detail(&self.mic_device),
            },
            sys: ReadinessItem {
                configured: true,
                detail: if cfg!(target_os = "macos") && self.macos_system_output_uid.is_some() {
                    if self.ui_is_ru() {
                        "Выбранный выход"
                    } else {
                        "Selected output"
                    }
                    .into()
                } else {
                    device_detail(&self.system_audio_device)
                },
            },
            vision: ReadinessItem {
                configured: vision_configured,
                detail: vision_detail,
            },
            stealth_on: self.stealth_enabled,
        }
    }
}

fn default_semantic_detector_mode() -> String {
    "rules".into()
}

fn default_semantic_output_mode() -> String {
    "auto_tiles".into()
}

fn default_semantic_model_tier() -> String {
    "0.8b".into()
}

fn default_semantic_gpu_mode() -> String {
    "auto".into()
}

/// Resolved STT backend for a session. Mirrors [`AiEndpoint`]: the config's
/// `stt_provider` string selects which transcription engine `stt::spawn` uses.
/// "cloud" (Groq) is the default so existing configs are unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SttBackendCfg {
    /// Groq Whisper cloud API.
    Cloud { api_key: String, model: String },
    /// Subscription speech, pinned to the catalogue processor the user accepted.
    Subscription { id: String, processor: String },
    /// Local whisper.cpp server (OpenAI-compatible `/audio/transcriptions`).
    Whisper {
        base_url: String,
        bearer: String,
        model: String,
    },
    /// Local in-process GigaAM (ONNX). The package directory selects the model.
    Gigaam { model_dir: String },
}

impl Config {
    /// Resolve which STT backend to use from `stt_provider`. Unknown / "cloud"
    /// → Groq, so old configs behave exactly as before.
    #[must_use]
    pub fn stt_backend(&self) -> SttBackendCfg {
        match self.stt_provider.as_str() {
            "subscription" => SttBackendCfg::Subscription {
                id: self.subscription_stt_id.clone(),
                processor: self.subscription_stt_processor.clone(),
            },
            "gigaam" => SttBackendCfg::Gigaam {
                model_dir: self.stt_gigaam_dir.clone(),
            },
            "whisper" => SttBackendCfg::Whisper {
                base_url: self.stt_whisper_url.clone(),
                bearer: self.stt_whisper_bearer.clone(),
                model: self.stt_whisper_model.clone(),
            },
            _ => SttBackendCfg::Cloud {
                api_key: self.groq_api_key.clone(),
                model: self.stt_model.clone(),
            },
        }
    }

    /// True when STT runs locally (GigaAM or local Whisper).
    #[must_use]
    pub fn stt_is_local(&self) -> bool {
        matches!(self.stt_provider.as_str(), "gigaam" | "whisper")
    }

    /// A choice to preserve during setup even if its recognizer is unavailable.
    #[must_use]
    pub fn has_selected_stt(&self) -> bool {
        match self.stt_provider.as_str() {
            "gigaam" | "whisper" => true,
            "subscription" => self.has_subscription_stt_consent(),
            _ => !self.groq_api_key.trim().is_empty(),
        }
    }

    #[must_use]
    pub fn has_subscription_stt_consent(&self) -> bool {
        self.stt_provider == "subscription"
            && !self.subscription_stt_id.trim().is_empty()
            && !self.subscription_stt_processor.trim().is_empty()
    }
}

const fn default_true() -> bool {
    true
}

fn default_ai_provider() -> String {
    "cloud".into()
}

fn default_ai_mlx_model() -> String {
    crate::mlx_install::DEFAULT_TEXT_MODEL.to_string()
}

fn default_vision_mlx_model() -> String {
    crate::mlx_install::DEFAULT_VISION_MODEL.to_string()
}

fn default_openai_base_url() -> String {
    "https://api.openai.com/v1".into()
}

fn default_openai_model() -> String {
    "gpt-5.2".into()
}

fn default_anthropic_base_url() -> String {
    "https://api.anthropic.com/v1".into()
}

fn default_anthropic_model() -> String {
    "claude-sonnet-4-6".into()
}

fn protected_provider_secret(slot: SecretSlot) -> String {
    match crate::credentials::read(slot) {
        Ok(Some(secret)) => secret,
        Ok(None) | Err(_) => String::new(),
    }
}

fn default_vision_provider() -> String {
    "cloud".into()
}

fn default_ai_local_base_url() -> String {
    // llama.cpp (the shipped setup-local-ai.ps1 pipeline) serves on :8080.
    // Ollama users can change this to :11434 in Settings.
    "http://127.0.0.1:8080/v1".into()
}

fn default_ai_local_context() -> String {
    "auto".into()
}

fn default_stt_provider() -> String {
    if cfg!(target_os = "macos") {
        "gigaam".into()
    } else {
        "cloud".into()
    }
}

fn default_stt_gigaam_dir() -> String {
    crate::local_ai::gigaam_default_dir(&crate::local_ai::default_root())
        .to_string_lossy()
        .into_owned()
}

fn default_stt_gigaam_gpu() -> bool {
    !cfg!(target_os = "macos")
}

fn default_stt_whisper_url() -> String {
    "http://127.0.0.1:8081/v1".into()
}

fn default_stt_whisper_model() -> String {
    "whisper-large-v3-turbo".into()
}

fn default_omarchy_tile_idle_seconds() -> u32 {
    30
}

fn default_tile_body_opacity() -> f32 {
    1.0
}

fn default_post_meeting_debrief_enabled() -> bool {
    false // opt-in — surprise Sonnet calls are bad UX
}

fn default_record_audio_enabled() -> bool {
    // ON by default — the saved audio is what a later "re-transcribe + re-summary
    // from the archive" flow needs; every un-recorded call is lost to it. The
    // Settings toggle + retention give the user control over privacy + disk.
    true
}

fn default_record_retention_sessions() -> u32 {
    10 // ~ last 10 sessions; user-adjustable, 0 = unbounded
}

fn default_journal_retention_sessions() -> u32 {
    100 // matches the pre-v0.15 hard-coded journal::KEEP_LAST_SESSIONS
}

fn default_journal_max_total_mb() -> u32 {
    500 // matches the pre-v0.15 hard-coded journal::MAX_TOTAL_BYTES
}

fn default_record_max_total_mb() -> u32 {
    20_000 // ~20 GB backstop on raw audio even in "keep all" mode; 0 = unlimited
}

fn default_session_archive_enabled() -> bool {
    true // the JSONL journals already exist; the catalog just indexes them
}

fn default_max_session_cost_usd() -> f64 {
    // v0.0.28: flipped 1.00 → 0.0 (chip disabled by default). Pet-project
    // user explicitly opted out of cost guard rails — said «по костам не
    // важно, у меня безлимитные деньги». Old installs keep their existing
    // value (serde reads from file); the chip only stops appearing for
    // fresh installs OR users who explicitly set 0. The cost-cap field
    // remains in Settings for users who DO want it.
    //
    // The hard-block path was already removed in v0.0.5 (soft warning
    // only), so this is purely a UX guilt-trip removal, not a behaviour
    // change for live AI calls.
    0.0
}

fn default_detector_skip_mic() -> bool {
    true // candidate's own voice shouldn't trigger explanation tiles
}

fn default_ui_language() -> String {
    // v0.0.42: default RU because that's the current primary language
    // (user is Russian-speaking; original Settings copy is Russian).
    // EN is opt-in via Settings → Interface → Язык интерфейса.
    "ru".into()
}

fn default_hermes_bridge_port() -> u16 {
    // Off the app's other local ports (llama.cpp 8080, Hermes API 8642,
    // e5-sidecar 8082 из ADR) — deliberately distinct.
    8654
}

fn default_hermes_bridge_host() -> String {
    // Loopback-only by default — safe; Hermes on the same machine reaches it.
    "127.0.0.1".into()
}

fn default_hermes_api_url() -> String {
    // The local Hermes gateway API server (gateway/platforms/api_server.py
    // DEFAULT_HOST/PORT). OpenAI-совместимый /v1.
    "http://127.0.0.1:8642/v1".into()
}

fn default_tile_font_size() -> u32 {
    // v0.0.55: default 12 matches the historic `--fs-12` CSS var that
    // .tile-body.markdown had previously hardcoded. Range 11-18 keeps
    // tiles readable without breaking grid math.
    12
}

/// Massive default trigger-keyword pool — 250+ DevOps/SRE/Cloud/Linux
/// terms across every common interview domain. Detector fires on any
/// whole-word match. User-configurable in Settings.
///
/// Note: this string also feeds Whisper's bias prompt (alongside
/// CANONICAL_TECH_VOCAB) — heavy users on the 800-char prompt budget
/// may want to trim. The detector ignores prompt budget — match against
/// the full list always.
///
/// Curated 2026-05-25 by domain (line-grouped for readability).
fn default_trigger_keywords() -> String {
    "\
        kubernetes k8s k3s etcd helm kustomize argocd flux istio linkerd cilium calico \
        kubectl kubeadm kubelet ingress configmap daemonset statefulset deployment \
        \
        docker containerd podman runc crio buildkit dockerfile compose multistage \
        registry distroless oci namespace cgroup \
        \
        linux bash zsh systemd journalctl strace ltrace lsof tcpdump iptables \
        nftables ufw firewalld selinux apparmor iotop htop dstat sar perf flamegraph \
        \
        postgres pgbouncer mysql mariadb mongo mongodb redis memcached rabbitmq \
        kafka nats activemq pulsar cassandra clickhouse cockroachdb elasticsearch \
        influxdb timescaledb prometheus opensearch \
        \
        grafana loki tempo jaeger zipkin opentelemetry alertmanager fluentd \
        fluentbit vector datadog newrelic splunk pagerduty observability tracing \
        sli slo sla errorbudget runbook postmortem chaos \
        \
        terraform ansible puppet chef saltstack pulumi crossplane vagrant packer \
        consul vault nomad opa rego sentinel \
        \
        jenkins gitlab github bitbucket teamcity bamboo circleci travis drone \
        argo flux helm tekton skaffold spinnaker gitops cicd pipeline \
        \
        aws gcp azure ec2 s3 rds eks gke aks lambda dynamodb sqs sns kinesis \
        cloudwatch cloudfront route53 elb alb nlb vpc subnet iam sts kms \
        bigquery pubsub cloudsql functions appengine cloudrun \
        eventhub servicebus cosmosdb storage blob queues vmss aks app-service \
        \
        nginx haproxy envoy traefik caddy apache varnish istio linkerd \
        gateway service-mesh sidecar canary blue-green rolling \
        \
        tcp udp http https grpc rest graphql websocket dns bgp ospf vpn vxlan \
        mpls nat dhcp dhcpv6 ipv4 ipv6 mtu mss tls ssl mtls handshake \
        certificate ca pki acme letsencrypt \
        \
        load balancer latency throughput jitter packet-loss bandwidth pps \
        connection pool keepalive timeout retry backoff circuit-breaker \
        ratelimit deadlock contention concurrency parallelism \
        \
        cpu memory disk ram nvme ssd hdd iops queue swap ballooning hugepages \
        oom segfault corefile coredump panic kernel module driver \
        \
        ci cd cicd devops sre devsecops gitops trunk-based mvc microservices \
        monolith serverless event-driven cqrs saga eventsourcing \
        \
        python golang rust java kotlin scala swift typescript javascript \
        nodejs npm pnpm yarn cargo maven gradle webpack vite esbuild \
        \
        oauth oidc jwt saml sso mtls rbac abac ldap kerberos zerotrust \
        encryption hashing bcrypt argon2 hmac signing certificate-pinning \
        secrets rotation \
        \
        cache invalidation cdn write-through write-back write-around eviction \
        lru lfu ttl stampede coherence consistency partition replication sharding \
        \
        scaling autoscaling vertical horizontal hpa vpa keda spot-instance \
        capacity provisioning forecasting throughput-test \
        \
        backup snapshot restore disaster-recovery rto rpo failover failback \
        active-passive active-active region availability-zone\
    "
    .into()
}

pub fn config_path() -> Result<PathBuf> {
    let dir = crate::paths::data_root().context("no config dir")?;
    config_path_in(&dir)
}

fn config_path_in(dir: &std::path::Path) -> Result<PathBuf> {
    crate::paths::ensure_private_dir(dir)
        .with_context(|| format!("create config dir {}", dir.display()))?;
    Ok(dir.join("config.json"))
}

/// Parse config bytes, tolerating a leading UTF-8 BOM. Notepad's "UTF-8 with
/// BOM" and PowerShell JSON round-trips prepend EF BB BF, which
/// serde_json::from_slice rejects; without stripping it we'd fall back to
/// defaults and silently wipe the user's hand-edited config (profiles /
/// devices / keys). Shared by load() AND both import paths so a BOM-prefixed
/// export imports identically (audit: import_* used to reject what load() took).
fn parse_config_bytes(raw: &[u8]) -> Result<Config> {
    parse_json_bytes(raw)
}

fn parse_json_bytes<T: serde::de::DeserializeOwned>(raw: &[u8]) -> Result<T> {
    let bytes = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
    serde_json::from_slice(bytes).map_err(|e| {
        // SECURITY: do NOT surface serde_json's Display — on an `invalid type` /
        // trailing-garbage error it echoes the offending TOKEN verbatim, and
        // config.json interleaves live secrets (ai_bearer / groq_api_key /
        // ai_base_url) with the numeric/bool fields. Keep only the secret-free
        // location so a bad hand-edit is still locatable. Shared by load() AND
        // the import paths, so every parse error is sanitised at the root.
        anyhow::anyhow!(
            "config JSON is not valid (line {}, column {})",
            e.line(),
            e.column()
        )
    })
}

/// P1.4 — best-effort preserve an unparseable config.json before [`load`] falls
/// back to defaults. A corrupt file, a bad hand-edit, or a truncated write from
/// an old pre-atomic-save build must never silently destroy the user's live
/// keys / profiles / devices: we RENAME the bytes aside to
/// `config.json.broken-<unix_secs>` (off the load path but recoverable) and only
/// then continue with defaults. All failures are logged and swallowed — load()
/// must still return so the app can start.
fn preserve_corrupt_config(path: &std::path::Path) {
    preserve_corrupt_config_with_restriction(path, crate::paths::restrict_to_owner);
}

fn preserve_corrupt_config_with_restriction(
    path: &std::path::Path,
    restrict: impl FnOnce(&std::path::Path) -> std::io::Result<()>,
) {
    // Rename preserves mode: tighten the original before publishing a backup.
    // If this fails, leave its name and bytes intact rather than a public backup.
    if let Err(e) = restrict(path) {
        log::warn!("could not restrict corrupt config before preservation ({e})");
        return;
    }
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let backup = path.with_extension(format!("json.broken-{ts}"));
    match std::fs::rename(path, &backup) {
        Ok(()) => log::warn!("preserved corrupt config as {}", backup.display()),
        Err(e) => log::warn!("could not preserve corrupt config ({e})"),
    }
}

pub fn load() -> Config {
    let path = match config_path() {
        Ok(p) => p,
        Err(e) => {
            log::warn!("config dir unavailable ({e}), using defaults");
            return Config::defaults();
        }
    };
    let mut cfg = match std::fs::read(&path) {
        Ok(raw) => match parse_config_bytes(&raw) {
            Ok(cfg) => cfg,
            Err(_) => {
                // The file exists but won't parse. Preserve it (P1.4) instead of
                // letting the next save() overwrite the user's keys / profiles.
                // SECURITY: the error is intentionally dropped, not logged — even
                // post-sanitisation we keep the corrupt-path log (emitted by
                // preserve_corrupt_config) as the only breadcrumb, so no config
                // byte can ever reach the log on this secrets-bearing file.
                preserve_corrupt_config(&path);
                log::warn!("config parse failed; using defaults");
                Config::defaults()
            }
        },
        // Fresh install — no config yet. Expected, so don't cry wolf.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::defaults(),
        Err(e) => {
            log::warn!("config read failed ({e}), using defaults");
            Config::defaults()
        }
    };
    let mut dirty = false;
    for url in [&mut cfg.ai_base_url, &mut cfg.ai_local_base_url] {
        if ["/chat/completions", "/models"]
            .iter()
            .any(|suffix| url.trim_end_matches('/').ends_with(suffix))
        {
            if let Ok(base) = crate::ai::normalize_compatible_base_url(url) {
                *url = base;
                dirty = true;
            }
        }
    }
    // Heal an externally-mangled config: a non-UTF-8 tool (Notepad "ANSI" save,
    // PowerShell without -Encoding utf8, a cp1252 paste) can round-trip
    // config.json through Windows-1252, leaving the profile context as
    // valid-UTF-8 mojibake ("**Ð Ð¾Ð»ÑŒ:**" = "**Роль:**") that strict-UTF-8 load
    // then accepts. Detect that exact signature and reverse it so the user never
    // sees garbled Cyrillic. Conservative — only repairs strings that reconstruct
    // to valid UTF-8 GAINING Cyrillic, so legitimate text is untouched.
    if let Some(fixed) = repair::repair_cp1252_mojibake(&cfg.meeting_context) {
        log::warn!("config: repaired cp1252-mojibaked meeting_context on load");
        cfg.meeting_context = fixed;
        dirty = true;
    }
    for prof in &mut cfg.context_profiles {
        if let Some(fixed) = repair::repair_cp1252_mojibake(&prof.context) {
            log::warn!("config: repaired cp1252-mojibaked context for a profile");
            prof.context = fixed;
            dirty = true;
        }
    }
    // NB: we deliberately do NOT re-seed default snippets when the list is
    // empty. A fresh install already gets them via Config::defaults() on the
    // error arms above; re-seeding on every empty list clobbered a user who had
    // intentionally deleted all their snippets (and rewrote config.json on
    // every launch). To restore the canned set, use Settings → reset. (#134)
    dirty |= cfg.retain_unnamed_context();
    // RC3: the former implicit empty selection meant Piper. A user who made
    // an explicit choice already has at least one of these fields populated,
    // so migrate only the untouched legacy state.
    dirty |= migrate_legacy_tts_default(&mut cfg);
    dirty |= migrate_legacy_vision_same(&mut cfg);
    let managed_gigaam_ready = cfg!(target_os = "macos")
        && crate::local_ai::gigaam_model_present(&crate::local_ai::gigaam_default_dir(
            &crate::local_ai::default_root(),
        ));
    dirty |= migrate_macos_gigaam_default(&mut cfg, managed_gigaam_ready);
    if cfg.stt_provider == "gigaam" {
        let managed = crate::local_ai::gigaam_default_dir(&crate::local_ai::default_root());
        dirty |= repair_gigaam_dir(
            &mut cfg,
            crate::local_ai::gigaam_model_present(&managed).then_some(managed.as_path()),
        );
    }
    // v2: CoreML was slower and retained substantially more RSS than CPU on
    // Apple Silicon. Migrate the former implicit-on default once; users can
    // still opt back in through Settings after this version is stamped.
    dirty |= migrate_macos_gigaam_cpu_default(&mut cfg);
    // Stamp after all migrations have had a chance to see the old version.
    if cfg.config_version < CURRENT_CONFIG_VERSION {
        cfg.config_version = CURRENT_CONFIG_VERSION;
        dirty = true;
    }
    if dirty {
        // v0.17.1 (мега-аудит): was a silent `let _` — a failed migration save
        // (full disk, permissions, AV lock) lost the stamped changes with zero
        // trace. Non-fatal either way (the in-memory cfg is correct for this
        // run), but now the tester log says WHY settings didn't persist.
        if let Err(e) = save(&cfg) {
            log::warn!("config migration save failed (changes not persisted): {e:#}");
        }
    }
    cfg
}

fn migrate_legacy_tts_default(cfg: &mut Config) -> bool {
    if cfg.tts_engine.trim().is_empty() && cfg.tts_voice.trim().is_empty() {
        cfg.tts_engine = "tera".into();
        cfg.tts_voice = "tera:ru_f1".into();
        true
    } else {
        false
    }
}

fn migrate_legacy_vision_same(cfg: &mut Config) -> bool {
    if cfg.vision_provider != "same" {
        return false;
    }
    let replacement = match cfg.ai_provider.as_str() {
        "cloud" if cfg.ai_cloud_vision => return false,
        "cloud" => "cloud",
        "openai" => "openai",
        "anthropic" => "anthropic",
        "local" | "codex" | "mlx" if cfg.same_text_model_accepts_images_declared() => {
            return false;
        }
        // P100 answers text only: "same" would send photos to the personal
        // gateway, so it takes the explicit-off fallback.
        _ => "off",
    };
    cfg.vision_provider = replacement.to_string();
    true
}

fn migrate_macos_gigaam_cpu_default(cfg: &mut Config) -> bool {
    if !cfg!(target_os = "macos") || cfg.config_version >= 2 || !cfg.stt_gigaam_gpu {
        return false;
    }
    cfg.stt_gigaam_gpu = false;
    true
}

/// Point GigaAM STT at the complete managed install when the saved folder has
/// no model file. Settings already shows the managed folder in that case, so
/// the check and the session load the folder the person sees.
fn repair_gigaam_dir(cfg: &mut Config, managed_complete: Option<&std::path::Path>) -> bool {
    let saved = std::path::Path::new(cfg.stt_gigaam_dir.trim());
    let saved_has_model = crate::local_ai::gigaam_model_file_exists(saved);
    match managed_complete {
        Some(managed) if cfg.stt_provider == "gigaam" && !saved_has_model => {
            cfg.stt_gigaam_dir = managed.to_string_lossy().into_owned();
            true
        }
        _ => false,
    }
}

fn migrate_macos_gigaam_default(cfg: &mut Config, managed_ready: bool) -> bool {
    if !cfg!(target_os = "macos") {
        return false;
    }
    let unknown_provider = !matches!(
        cfg.stt_provider.as_str(),
        "cloud" | "gigaam" | "whisper" | "subscription"
    );
    let unconfigured_cloud = cfg.stt_provider == "cloud" && cfg.groq_api_key.trim().is_empty();
    if managed_ready && (unconfigured_cloud || unknown_provider) {
        cfg.stt_provider = "gigaam".into();
        cfg.stt_gigaam_dir = default_stt_gigaam_dir();
        return true;
    }
    let saved = cfg.stt_gigaam_dir.trim();
    let windows_path = saved.as_bytes().get(1) == Some(&b':');
    if cfg.stt_provider == "gigaam" && (saved.is_empty() || windows_path) {
        cfg.stt_gigaam_dir = default_stt_gigaam_dir();
        true
    } else {
        false
    }
}

static CONFIG_SAVE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
static CONFIG_SAVE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn save_to_path(path: &std::path::Path, cfg: &Config) -> Result<()> {
    let _save_guard = CONFIG_SAVE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let bytes = serde_json::to_vec_pretty(cfg)?;
    // Atomic write: stream into a unique sibling temp file, then rename over the
    // target. A rename within the same directory is atomic on NTFS, so a crash
    // / power loss / full disk mid-write leaves either the OLD complete config
    // or the NEW complete one on disk — never a truncated file that the next
    // load() would fail to parse and silently replace with Config::defaults()
    // (wiping the user's live keys / profiles / devices / hotkeys). On Windows
    // std::fs::rename overwrites the destination (MoveFileEx replace-existing).
    let seq = CONFIG_SAVE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.{}.{}.tmp", std::process::id(), seq));
    if let Err(err) = crate::paths::write_private(&tmp, &bytes).context("write config (tmp)") {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }

    // Keep ONE generation of the previous on-disk config as config.json.bak
    // before we replace it. Atomic-save already guarantees we never see a torn
    // file; the .bak adds a manual escape hatch when a future *valid* write
    // stores something the user wants to undo (a bad import, a fat-fingered
    // settings change). Best-effort: a missing source (first-ever save) or a
    // copy error must not fail the real save.
    if path.exists() {
        let bak = path.with_extension("json.bak");
        // fs-audit — the .bak is a SINGLE never-pruned generation, so a raw copy
        // left the user's groq_api_key / ai_bearer in plaintext on disk forever
        // (and a key rotation left the OLD key behind in it). Snapshot a
        // SECRET-REDACTED clone of the previous config instead: undo still
        // restores profiles / hotkeys / devices / settings; the live secrets stay
        // only in config.json (where the user can re-enter them). Best-effort —
        // any read / parse / serialize error just skips the .bak, exactly as the
        // prior copy-error path did.
        match std::fs::read(path)
            .ok()
            .and_then(|b| parse_config_bytes(&b).ok())
            .and_then(|old| serde_json::to_vec_pretty(&secret_redacted(&old)).ok())
        {
            Some(redacted) => {
                if let Err(e) = crate::paths::write_private(&bak, &redacted) {
                    log::debug!("config .bak snapshot skipped ({e})");
                }
            }
            None => log::debug!("config .bak snapshot skipped (unreadable/unparseable)"),
        }
    }
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err).context("replace config");
    }
    Ok(())
}

pub fn save(cfg: &Config) -> Result<()> {
    let path = config_path()?;
    save_to_path(&path, cfg)
}

/// A clone of `cfg` with every at-rest secret blanked, for the `config.json.bak`
/// undo snapshot — so a never-pruned backup never holds plaintext credentials
/// (fs-audit). Undo still restores profiles / hotkeys / devices / settings; only
/// the bearer tokens + API key are dropped (they live in config.json, and the
/// user can re-enter them). Keep in sync with the secret `String` fields.
fn secret_redacted(cfg: &Config) -> Config {
    let mut c = cfg.clone();
    c.ai_bearer.clear();
    c.ai_local_bearer.clear();
    c.ai_p100_bearer.clear();
    c.vision_bearer.clear();
    c.vision_local_bearer.clear();
    c.groq_api_key.clear();
    c.stt_whisper_bearer.clear();
    c.hermes_bridge_token.clear();
    c.hermes_api_key.clear();
    c
}

/// Phase E6 v28 — export the full portable config (INCLUDING ai_bearer,
/// the P100 gateway token and groq_api_key) to an arbitrary path the user
/// picks. Machine-local runtime state such as `deep_lock` is omitted. Pretty
/// JSON so it's human-editable. The caller is responsible for warning that the
/// file contains secrets.
pub fn export_to(path: &std::path::Path, cfg: &Config) -> Result<()> {
    let bytes = portable_config_bytes(cfg).context("serialize config")?;
    crate::paths::replace_private(path, &bytes).context("write export")?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ExportKind {
    Profile,
    Servers,
}

fn portable_config_bytes(cfg: &Config) -> Result<Vec<u8>> {
    export_bytes(cfg, ExportKind::Profile)
}

fn export_bytes(cfg: &Config, kind: ExportKind) -> Result<Vec<u8>> {
    let mut value = serde_json::to_value(cfg).context("serialize config value")?;
    if let Some(fields) = value.as_object_mut() {
        // Older readers ignore the tag. New readers can distinguish server
        // exports, which historically looked like a profile with empty notes.
        fields.insert("suflyor_export".into(), serde_json::to_value(kind)?);
        fields.remove("deep_lock");
        fields.remove("shortcut_overrides");
        fields.remove("deleted_profiles");
        fields.remove("mic_device");
        fields.remove("system_audio_device");
        fields.remove("macos_mic_fallback");
        fields.remove("macos_system_output_uid");
        fields.remove("tile_monitor_name");
        fields.remove("text_ask_pos");
        fields.remove("stt_gigaam_dir");
        fields.remove("stt_gigaam_v3_custom_dir");
        fields.remove("ai_local_custom_gguf");
        fields.remove("ai_local_basalt_file");
        fields.remove("ai_strata_dir");
        fields.remove("ai_strata_config");
        fields.remove("subscription_tts_processor");
        fields.remove("subscription_answer_id");
        fields.remove("tts_previous_local_voice");
        if cfg.uses_subscription_tts() || cfg.tts_engine == "openai-tts" {
            fields.remove("tts_voice");
        }
        fields.remove("subscription_stt_id");
        fields.remove("subscription_stt_processor");
    }
    serde_json::to_vec_pretty(&value).context("serialize portable config")
}

// Normal startup deliberately accepts {}. A user-picked file must identify
// itself before Serde fills in missing fields. Early exports had no version
// or kind and a server transfer could also use a full settings backup.
fn read_import(path: &std::path::Path, local: &Config, kind: ExportKind) -> Result<Config> {
    let bytes = std::fs::read(path).context("read import file")?;
    let fields: serde_json::Map<String, serde_json::Value> = parse_json_bytes(&bytes)?;
    let tag = fields
        .get("suflyor_export")
        .map(|value| {
            anyhow::ensure!(value.is_string(), "invalid settings export marker");
            ExportKind::deserialize(value).map_err(|_| anyhow::anyhow!("unknown settings export"))
        })
        .transpose()?;
    let has = |key: &str| fields.contains_key(key);
    let server_keys = [
        "ai_provider",
        "ai_model",
        "ai_base_url",
        "ai_bearer",
        "prep_model",
        "ai_local_base_url",
        "ai_local_model",
        "openai_model",
        "anthropic_model",
        "codex_model",
        "vision_provider",
        "vision_base_url",
        "vision_model",
        "vision_local_base_url",
        "vision_local_model",
        "stt_provider",
        "stt_model",
        "stt_whisper_url",
        "stt_whisper_model",
        "groq_api_key",
    ]
    .into_iter()
    .filter(|key| has(key))
    .count();
    let notes = has("meeting_context") || has("context_profiles");
    let profile = notes
        && (server_keys > 0
            || has("active_profile")
            || has("config_version")
            || has("ui_language")
            || has("meeting_context") && has("context_profiles"))
        || has("ai_model") && has("stealth_enabled");
    let valid = match kind {
        ExportKind::Profile => tag != Some(ExportKind::Servers) && profile,
        ExportKind::Servers => server_keys >= 2,
    };
    anyhow::ensure!(valid, "not a matching Suflyor settings export");

    // Parse the original bytes so duplicate known fields and incorrect types
    // still fail. Neither parse includes a field value in the error chain.
    let mut cfg = parse_config_bytes(&bytes)?;
    if kind == ExportKind::Servers {
        // Old server exports copied the selected filename but always wrote
        // the default false flag, which made 26B restart as 12B.
        if tag.is_none()
            && cfg
                .ai_local_model
                .eq_ignore_ascii_case(crate::local_ai::ManagedModel::Primary26B.file_name())
        {
            cfg.ai_local_quality = true;
        }
        return Ok(cfg);
    }
    // Old server-only backups were full Config values with empty profile
    // fields. They must not erase existing notes even in the profile picker.
    if !notes
        || (tag.is_none() && cfg.meeting_context.is_empty() && cfg.context_profiles.is_empty())
    {
        cfg.context_profiles.clone_from(&local.context_profiles);
        cfg.active_profile.clone_from(&local.active_profile);
        cfg.meeting_context.clone_from(&local.meeting_context);
    } else if !has("meeting_context") {
        if let Some(index) = cfg.active_profile_index() {
            cfg.select_profile(index);
        }
    }
    if server_keys == 0 {
        cfg = merge_server_settings(&cfg, local.clone());
    }
    // An older profile can predate recording and retention. Missing fields
    // must not silently turn recording on or schedule deletion on this PC.
    if !has("record_audio_enabled") {
        cfg.record_audio_enabled = local.record_audio_enabled;
    }
    if !has("record_retention_days") && !has("record_retention_sessions") {
        cfg.record_retention_days = local.record_retention_days;
        cfg.record_retention_sessions = local.record_retention_sessions;
    }
    if !has("record_max_total_mb") {
        cfg.record_max_total_mb = local.record_max_total_mb;
    }
    if !has("journal_retention_sessions") {
        cfg.journal_retention_sessions = local.journal_retention_sessions;
    }
    if !has("journal_max_total_mb") {
        cfg.journal_max_total_mb = local.journal_max_total_mb;
    }
    if !has("snippets") {
        cfg.snippets.clone_from(&local.snippets);
    }
    Ok(preserve_local_import_state(cfg, local))
}

fn import_with(
    path: &std::path::Path,
    local: &Config,
    kind: ExportKind,
    persist: impl FnOnce(&Config) -> Result<()>,
) -> Result<Config> {
    let imported = read_import(path, local, kind)?;
    let next = match kind {
        ExportKind::Profile => imported,
        ExportKind::Servers => apply_server_settings(local, imported),
    };
    persist(&next).context("persist imported settings")?;
    Ok(next)
}

/// Restore a full portable profile and keep this computer's local state.
pub fn import_from(path: &std::path::Path, local: &Config) -> Result<Config> {
    import_with(path, local, ExportKind::Profile, save)
}

/// Validate a profile from a picker before taking the live configuration's
/// write lock. The caller checks that `local` is still current before saving.
pub fn read_profile_import(path: &std::path::Path, local: &Config) -> Result<Config> {
    read_import(path, local, ExportKind::Profile)
}

fn preserve_local_import_state(mut cfg: Config, local: &Config) -> Config {
    // A full import is already live before the next startup migration.
    cfg.retain_unnamed_context();
    // Deep lock is machine-local runtime state (the managed server on THIS PC
    // being unloaded) — a transferred profile must neither lock nor unlock
    // this machine. Local persistence (load/save) still carries it.
    cfg.deep_lock = local.deep_lock;
    cfg.deleted_profiles.clone_from(&local.deleted_profiles);
    cfg.shortcut_overrides.clone_from(&local.shortcut_overrides);
    cfg.mic_device.clone_from(&local.mic_device);
    cfg.system_audio_device
        .clone_from(&local.system_audio_device);
    cfg.macos_mic_fallback = local.macos_mic_fallback;
    cfg.macos_system_output_uid
        .clone_from(&local.macos_system_output_uid);
    cfg.tile_monitor_name.clone_from(&local.tile_monitor_name);
    cfg.text_ask_pos = local.text_ask_pos;
    cfg.stt_gigaam_dir.clone_from(&local.stt_gigaam_dir);
    cfg.stt_gigaam_v3_custom_dir
        .clone_from(&local.stt_gigaam_v3_custom_dir);
    cfg.ai_local_custom_gguf
        .clone_from(&local.ai_local_custom_gguf);
    cfg.ai_local_basalt_file
        .clone_from(&local.ai_local_basalt_file);
    cfg.ai_strata_dir.clone_from(&local.ai_strata_dir);
    cfg.ai_strata_config.clone_from(&local.ai_strata_config);
    cfg.subscription_answer_id.clear();
    cfg.tts_previous_local_voice.clear();
    cfg.subscription_tts_processor.clear();
    if cfg.uses_subscription_tts() || cfg.tts_engine == "openai-tts" {
        cfg.tts_voice.clear();
    }
    cfg.subscription_stt_id.clear();
    cfg.subscription_stt_processor.clear();
    if cfg.deep_lock && crate::deep_lock::cfg_is_managed_local(&cfg) {
        cfg.suppress_tiles = true;
    }
    cfg
}

/// Server-only settings merge (#125): copy ONLY the AI/STT server fields
/// (providers, base URLs, models, bearer/API keys, prompt-cache + the local
/// model knobs) from `imported` onto a clone of `current`. EVERY local field —
/// profiles, audio devices, monitor pin, trigger keywords, hotkeys, UI
/// language, theme, snippets, etc. — is preserved from `current`. Pure (no IO)
/// so it's trivially testable; [`import_server_settings_from`] wraps it with
/// read + save.
#[must_use]
pub fn merge_server_settings(current: &Config, imported: Config) -> Config {
    let mut next = current.clone();
    // Cloud AI provider/endpoint.
    next.ai_provider = imported.ai_provider;
    if current.ai_provider != "subscription" || next.ai_provider != "subscription" {
        next.subscription_answer_id.clear();
    }
    next.ai_base_url = imported.ai_base_url;
    next.ai_bearer = imported.ai_bearer;
    next.ai_keyless_bridge_url = imported.ai_keyless_bridge_url;
    next.ai_model = imported.ai_model;
    next.prep_model = imported.prep_model;
    next.ai_cloud_vision = imported.ai_cloud_vision;
    next.ai_prompt_cache = imported.ai_prompt_cache;
    next.openai_base_url = imported.openai_base_url;
    next.openai_model = imported.openai_model;
    next.ai_reasoning_effort = imported.ai_reasoning_effort;
    next.openai_reasoning_effort = imported.openai_reasoning_effort;
    next.anthropic_base_url = imported.anthropic_base_url;
    next.anthropic_model = imported.anthropic_model;
    // Empty remains the legacy/fresh "unset" marker. Importing an older
    // profile must not erase an explicit account model chosen on this PC.
    if !imported.codex_model.trim().is_empty() {
        next.codex_model = imported.codex_model;
        next.codex_reasoning_effort = imported.codex_reasoning_effort;
    }
    if !imported.codex_vision_model.trim().is_empty() {
        next.codex_vision_model = imported.codex_vision_model;
    }
    next.ai_mlx_model = imported.ai_mlx_model;
    next.vision_mlx_model = imported.vision_mlx_model;
    // Local AI provider/endpoint.
    next.ai_local_base_url = imported.ai_local_base_url;
    next.ai_local_bearer = imported.ai_local_bearer;
    next.ai_local_model = imported.ai_local_model;
    next.ai_local_quality = imported.ai_local_quality;
    next.ai_local_ownership = imported.ai_local_ownership;
    next.ai_local_prep_model = imported.ai_local_prep_model;
    next.ai_local_vision = imported.ai_local_vision;
    next.ai_local_thinking = imported.ai_local_thinking;
    next.ai_local_recipe = imported.ai_local_recipe;
    next.ai_local_thinking_override = imported.ai_local_thinking_override;
    next.ai_fast_answers = imported.ai_fast_answers;
    next.ai_agent_tools = imported.ai_agent_tools;
    next.ai_web_search = imported.ai_web_search;
    // Verified Ninitux P100 route. The token stays bound to the exact address
    // it was issued for, so an import can never redirect it silently.
    next.ai_p100_base_url = imported.ai_p100_base_url;
    next.ai_p100_model = imported.ai_p100_model;
    next.ai_p100_bearer = imported.ai_p100_bearer;
    next.ai_p100_bearer_url = imported.ai_p100_bearer_url;
    // NOTE: ai_strata_dir/ai_strata_config are deliberately NOT transferred:
    // they are folders on THIS PC. A full profile export leaves them out too.
    // Vision channel (separate endpoint).
    next.vision_provider = imported.vision_provider;
    next.vision_base_url = imported.vision_base_url;
    next.vision_bearer = imported.vision_bearer;
    next.vision_model = imported.vision_model;
    next.vision_local_base_url = imported.vision_local_base_url;
    next.vision_local_bearer = imported.vision_local_bearer;
    next.vision_local_model = imported.vision_local_model;
    // NOTE: vision_phonetics is deliberately NOT transferred — it's a per-user
    // OUTPUT preference (append IPA to a translation), not a server endpoint, so it
    // stays machine-local like response_language / ui_language. Do not
    // add it here: an import would then overwrite the local user's phonetics choice.
    // NOTE: deep_lock is deliberately NOT transferred — it is machine-local runtime
    // state (the managed server on THIS PC is unloaded), not a server endpoint. An
    // import must neither deep-lock this PC nor release its lock.
    // STT provider + per-backend server settings.
    next.stt_provider = imported.stt_provider;
    if !current.has_subscription_stt_consent() || next.stt_provider != "subscription" {
        next.subscription_stt_id.clear();
        next.subscription_stt_processor.clear();
    }
    next.groq_api_key = imported.groq_api_key;
    next.stt_language = imported.stt_language;
    next.stt_model = imported.stt_model;
    next.stt_gigaam_dir = imported.stt_gigaam_dir;
    next.stt_gigaam_gpu = imported.stt_gigaam_gpu;
    next.stt_whisper_url = imported.stt_whisper_url;
    next.stt_whisper_bearer = imported.stt_whisper_bearer;
    next.stt_whisper_model = imported.stt_whisper_model;
    if next.deep_lock && crate::deep_lock::cfg_is_managed_local(&next) {
        next.suppress_tiles = true;
    }
    next
}

/// Server transfer without a UI preview, with the same validation and local
/// path preservation as [`preview_server_settings_from`] and Apply.
pub fn import_server_settings_from(path: &std::path::Path, current: &Config) -> Result<Config> {
    import_with(path, current, ExportKind::Servers, save)
}

// ---------------------------------------------------------------------------
// P1.7 — server-settings EXPORT (server fields only) + import PREVIEW.
// ---------------------------------------------------------------------------

/// P1.7 — export ONLY the AI/STT/vision SERVER fields to a user-picked path.
/// Built from [`Config::defaults`] (so meeting_context, context_profiles,
/// snippets, audio devices, monitor pin, trigger keywords, UI/theme, etc. are
/// blank/default) with exactly the fields [`merge_server_settings`] copies
/// overlaid from `cfg`. Pretty JSON, human-editable.
///
/// SECURITY: this file DOES contain the server creds (`ai_bearer`,
/// `groq_api_key`, the P100 gateway token, the vision/local bearers) and the
/// private `ai_base_url` — that is intentional (the whole point is transferring
/// a server setup to another PC). It must NOT contain `meeting_context`,
/// `context_profiles`, `snippets`, audio devices, or any other machine-local
/// field — the caller is responsible for warning the user the file holds
/// secrets.
pub fn export_server_settings_to(path: &std::path::Path, cfg: &Config) -> Result<()> {
    // `merge_server_settings(current, imported)` copies the server fields of
    // `imported` onto a clone of `current`. Feed defaults as `current` and the
    // live config as `imported` → a Config whose ONLY non-default fields are the
    // server ones. Single source of truth for "what is a server field".
    let server_only = merge_server_settings(&Config::defaults(), cfg.clone());
    let bytes =
        export_bytes(&server_only, ExportKind::Servers).context("serialize server settings")?;
    crate::paths::replace_private(path, &bytes).context("write server-settings export")?;
    Ok(())
}

/// One AI/STT/vision endpoint group in a redacted import preview. Carries
/// NEUTRAL fields only — provider tag, base URL, model — plus key PRESENCE as a
/// bool. NEVER the secret VALUE of a bearer / API key. Both the `*_old` and
/// `*_new` sides are populated so the UI can render an "old -> new" diff.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreviewGroup {
    /// Human-readable group label, already English (UI translates via @tr on
    /// the fixed label it pairs this data with; this string is data only and is
    /// not itself shown untranslated — kept for tests / logging).
    pub label: String,
    pub provider_old: String,
    pub provider_new: String,
    /// Base URL. May be a private LAN IP — shown because it already appears in
    /// the Settings URL fields. See [`mask_host`] for the copyable/loggable form.
    pub base_url_old: String,
    pub base_url_new: String,
    pub model_old: String,
    pub model_new: String,
    /// Whether this group HAS a credential (bearer / API key). PRESENCE only —
    /// the value is never carried. `false` for groups with no credential field
    /// (e.g. local AI when no bearer is set), which the UI renders as "—".
    pub key_present_old: bool,
    pub key_present_new: bool,
    /// True when this group exposes a credential field at all (so the UI can
    /// distinguish "no key field here" from "key field, currently empty").
    pub has_key_field: bool,
}

impl PreviewGroup {
    /// True when any visible field differs old -> new (drives a "changed" marker).
    #[must_use]
    pub fn changed(&self) -> bool {
        self.provider_old != self.provider_new
            || self.base_url_old != self.base_url_new
            || self.model_old != self.model_new
            || self.key_present_old != self.key_present_new
    }
}

/// Redacted, human-readable diff of what a server-settings import WOULD change,
/// produced by [`preview_server_settings`]. Contains NO secret value anywhere —
/// only provider tags, base URLs, models, and key-presence booleans, plus the
/// machine-local model paths flagged for review. The UI shows this and requires
/// an explicit Apply before any merge happens.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerSettingsPreview {
    /// Cloud AI endpoint (`ai_*`).
    pub cloud_ai: PreviewGroup,
    /// Local AI endpoint (`ai_local_*`).
    pub local_ai: PreviewGroup,
    /// Vision channel (`vision_*` / `vision_local_*`, by provider).
    pub vision: PreviewGroup,
    /// STT — Groq cloud key + per-backend (`groq_api_key`, whisper server).
    pub stt: PreviewGroup,
    /// Machine-local GigaAM model dir on THIS PC (kept, not imported). Shown so
    /// the user knows the imported file's path was ignored. May be empty.
    pub gigaam_dir_current: String,
    /// The GigaAM dir the imported file CARRIED (informational only — NOT
    /// applied by the default Apply). May be empty.
    pub gigaam_dir_incoming: String,
}

fn is_scheme_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')
}

/// Mask the host of a URL for a COPYABLE / loggable string, keeping the scheme,
/// port and path so it's still recognisable without leaking the private LAN IP
/// or hostname. `http://192.168.0.142:18902/v1` -> `http://***:18902/v1`. A query
/// string or a fragment is reduced to `?***` / `#***`. Empty
/// input -> empty output. Best-effort: anything it can't parse is returned with
/// the authority blanked rather than echoed.
#[must_use]
pub fn mask_host(url: &str) -> String {
    let url = url.trim();
    if url.is_empty() {
        return String::new();
    }
    // Split off scheme:// if present. Only a real scheme counts (letters, digits,
    // '+', '-', '.'): a "://" further in, for example in a query value of a URL
    // that has no scheme of its own, must not move the boundary past the host.
    let (scheme, rest) = match url.find("://") {
        Some(i) if i > 0 && url[..i].bytes().all(is_scheme_byte) => (&url[..i + 3], &url[i + 3..]),
        _ => ("", url),
    };
    // SECURITY: Per RFC 3986 URI generic syntax, the authority component is
    // delimited by the first '/', '?', or '#' character (or end of string).
    // Using rest.find(['/', '?', '#']) ensures query strings and fragments without
    // a leading slash do not leak into authority parsing or corrupt port detection.
    // Slashes in front of the authority (`//host/v1`, `http:///host/v1`) are kept
    // as they are, so that the host behind them is parsed as the authority and
    // masked instead of landing in the verbatim remainder.
    let slashes = rest.len() - rest.trim_start_matches('/').len();
    let (lead, rest) = rest.split_at(slashes);
    let (authority, tail) = match rest.find(['/', '?', '#']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    // A query string or a fragment may carry a token or a key: keep only the
    // delimiter, so the string stays recognisable without its values.
    let (path, hidden) = match tail.find(['?', '#']) {
        Some(i) if tail[i..].starts_with('?') => (&tail[..i], "?***"),
        Some(i) => (&tail[..i], "#***"),
        None => (tail, ""),
    };
    // SECURITY: strip embedded user credentials (userinfo) before host/port parsing.
    // If a URL contains userinfo (e.g., http://user:password@host/v1), authority.rfind(':')
    // would otherwise match the colon in user:password, leaking plaintext credentials and
    // the host into log files and diagnostic reports.
    let host_port = match authority.rfind('@') {
        Some(i) => &authority[i + 1..],
        None => authority,
    };
    // Keep the :port suffix of the host_port if any, blanking the host. A bracketed
    // IPv6 literal ([fd00::abcd]) has colons INSIDE the brackets that are part of
    // the address, not a port — so for those keep a port ONLY when ':<digits>'
    // follows the closing ']'; otherwise nothing. (P0-2: a plain rfind(':') kept
    // ':abcd]' and leaked the IPv6 tail for a no-port bracketed host.)
    let port = if host_port.starts_with('[') {
        match host_port.find(']') {
            Some(close) => {
                let after = &host_port[close + 1..];
                if after.starts_with(':')
                    && after.len() > 1
                    && after.as_bytes()[1..].iter().all(u8::is_ascii_digit)
                {
                    after
                } else {
                    ""
                }
            }
            None => "", // malformed (no closing bracket) — blank the whole authority
        }
    } else {
        match host_port.rfind(':') {
            Some(i) => {
                let after = &host_port[i + 1..];
                if !after.is_empty() && after.as_bytes().iter().all(u8::is_ascii_digit) {
                    &host_port[i..]
                } else {
                    ""
                }
            }
            None => "",
        }
    };
    format!("{scheme}{lead}***{port}{path}{hidden}")
}

/// P1.7 — PURE, REDACTED preview of a server-settings import. For each endpoint
/// group (cloud AI, local AI, vision, STT) it reports provider / base_url /
/// model old->new and key PRESENCE (bool) old->new — NEVER a secret value — plus
/// the machine-local GigaAM model path (kept from THIS PC, not imported). No IO;
/// trivially testable. The UI renders this and requires an explicit Apply.
///
/// SECURITY: by construction this NEVER reads `*_bearer` / `groq_api_key` VALUES
/// into any output field — only `!value.trim().is_empty()` booleans. The redaction
/// guard test asserts no secret value appears in any produced string.
#[must_use]
pub fn preview_server_settings(current: &Config, imported: &Config) -> ServerSettingsPreview {
    // Preview what Apply will actually use, including the fallback to an
    // existing Codex selection when the exporting version had none.
    let next = apply_server_settings(current, imported.clone());
    let present = |s: &str| Some(!s.trim().is_empty());
    let ai = |cfg: &Config, provider: &str| match provider {
        "openai" => (cfg.openai_base_url.clone(), cfg.openai_model.clone(), None),
        "anthropic" => (
            cfg.anthropic_base_url.clone(),
            cfg.anthropic_model.clone(),
            None,
        ),
        "codex" => (String::new(), cfg.codex_model.clone(), None),
        "subscription" => (String::new(), cfg.subscription_answer_id.clone(), None),
        P100_PROVIDER => (
            cfg.ai_p100_base_url.clone(),
            cfg.ai_p100_model.clone(),
            present(&cfg.ai_p100_bearer),
        ),
        _ => (
            cfg.ai_base_url.clone(),
            cfg.ai_model.clone(),
            present(&cfg.ai_bearer),
        ),
    };
    let local = |cfg: &Config| {
        (
            cfg.ai_local_base_url.clone(),
            cfg.ai_local_model.clone(),
            present(&cfg.ai_local_bearer),
        )
    };
    let vision = |cfg: &Config| match cfg.vision_provider.as_str() {
        // Do not read OS credentials or expose session-local MLX endpoints.
        provider @ ("openai" | "anthropic") => ai(cfg, provider),
        "mlx" => (String::new(), cfg.vision_mlx_model.clone(), None),
        "same" if !cfg.same_text_model_accepts_images_declared() => Default::default(),
        "same" if cfg.ai_provider == "mlx" => (String::new(), cfg.ai_mlx_model.clone(), None),
        "same" if cfg.ai_provider == "local" => local(cfg),
        "same" => ai(cfg, &cfg.ai_provider),
        _ => cfg
            .resolve_vision_endpoint()
            .map_or_else(Default::default, |ep| {
                let key = (cfg.vision_provider != "codex").then(|| !ep.bearer.trim().is_empty());
                (ep.base_url, ep.model, key)
            }),
    };
    let speech = |cfg: &Config| match cfg.stt_backend() {
        SttBackendCfg::Cloud { api_key, model } => (String::new(), model, present(&api_key)),
        SttBackendCfg::Whisper {
            base_url,
            model,
            bearer,
        } => (base_url, model, present(&bearer)),
        SttBackendCfg::Subscription { id, .. } => (String::new(), id, None),
        SttBackendCfg::Gigaam { .. } => Default::default(),
    };
    let group =
        |label: &str,
         old: &str,
         new: &str,
         (base_url_old, model_old, old_key): (String, String, Option<bool>),
         (base_url_new, model_new, new_key): (String, String, Option<bool>)| PreviewGroup {
            label: label.into(),
            provider_old: old.into(),
            provider_new: new.into(),
            base_url_old,
            base_url_new,
            model_old,
            model_new,
            key_present_old: old_key.unwrap_or(false),
            key_present_new: new_key.unwrap_or(false),
            has_key_field: old_key.is_some() || new_key.is_some(),
        };
    ServerSettingsPreview {
        cloud_ai: group(
            "Cloud AI",
            &current.ai_provider,
            &next.ai_provider,
            ai(current, &current.ai_provider),
            ai(&next, &next.ai_provider),
        ),
        local_ai: group(
            "Local AI",
            &current.ai_provider,
            &next.ai_provider,
            local(current),
            local(&next),
        ),
        vision: group(
            "Vision",
            &current.vision_provider,
            &next.vision_provider,
            vision(current),
            vision(&next),
        ),
        stt: group(
            "STT",
            &current.stt_provider,
            &next.stt_provider,
            speech(current),
            speech(&next),
        ),
        gigaam_dir_current: current.stt_gigaam_dir.clone(),
        gigaam_dir_incoming: imported.stt_gigaam_dir.clone(),
    }
}

/// P1.7 — read + parse a picked file and build a REDACTED import preview
/// against `current`, returning the preview AND the parsed `Config` (so the
/// caller can stash it and apply on confirm — no save happens here). Reuses the
/// BOM-tolerant, value-free [`parse_config_bytes`], so a malformed file yields a
/// secret-free error. Mirrors [`import_server_settings_from`] but stops BEFORE
/// merging/persisting.
pub fn preview_server_settings_from(
    path: &std::path::Path,
    current: &Config,
) -> Result<(ServerSettingsPreview, Config)> {
    let imported = read_import(path, current, ExportKind::Servers)?;
    let preview = preview_server_settings(current, &imported);
    Ok((preview, imported))
}

/// P1.7 — apply a server-settings import the way the UI's "Apply" does:
/// [`merge_server_settings`] (all server fields) EXCEPT the machine-local
/// `stt_gigaam_dir`, which is kept from `current` because a GigaAM model
/// directory is a path on THIS PC and the imported value almost never exists
/// here (silently clobbering it would break local STT). Pure (no IO); the UI
/// wrapper persists via [`save`] and re-applies live state.
#[must_use]
pub fn apply_server_settings(current: &Config, imported: Config) -> Config {
    let mut next = merge_server_settings(current, imported);
    // Keep the machine-local GigaAM model path from THIS PC.
    next.stt_gigaam_dir = current.stt_gigaam_dir.clone();
    next
}

/// Global, thread-safe handle.
pub type SharedConfig = Arc<RwLock<Config>>;

pub fn shared() -> SharedConfig {
    Arc::new(RwLock::new(load()))
}

/// Wrap an in-memory [`Config`] as a [`SharedConfig`] WITHOUT touching the
/// on-disk config — for tests and callers that already hold a `Config`.
#[must_use]
pub fn shared_from(cfg: Config) -> SharedConfig {
    Arc::new(RwLock::new(cfg))
}

#[cfg(test)]
mod subscription_stt_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn subscription_stt_round_trips_and_never_migrates_to_gigaam() {
        let cfg = Config {
            stt_provider: "subscription".into(),
            subscription_stt_id: "speech-v1".into(),
            subscription_stt_processor: "Example Speech".into(),
            ..Config::default()
        };
        let mut reloaded = parse_config_bytes(&serde_json::to_vec(&cfg).unwrap()).unwrap();

        assert!(!migrate_macos_gigaam_default(&mut reloaded, true));
        assert!(reloaded.has_selected_stt());
        assert!(reloaded.has_subscription_stt_consent());
        assert!(!reloaded.stt_is_local());
        assert_eq!(
            reloaded.stt_backend(),
            SttBackendCfg::Subscription {
                id: "speech-v1".into(),
                processor: "Example Speech".into(),
            }
        );
    }

    #[test]
    fn portable_imports_do_not_copy_subscription_speech_consent() {
        let current = Config::default();
        let offered = Config {
            stt_provider: "subscription".into(),
            subscription_stt_id: "speech-v1".into(),
            subscription_stt_processor: "Example Speech".into(),
            ..Config::default()
        };
        let exported = parse_config_bytes(&portable_config_bytes(&offered).unwrap()).unwrap();
        assert!(!exported.has_selected_stt());
        assert!(!exported.has_subscription_stt_consent());
        assert!(
            !preserve_local_import_state(offered.clone(), &Config::default())
                .has_subscription_stt_consent()
        );
        assert!(!merge_server_settings(&current, offered).has_subscription_stt_consent());
    }

    #[test]
    fn save_to_path_removes_temp_file_when_rename_fails() {
        let dir = tempfile::tempdir().unwrap();
        // Make the destination a directory so `std::fs::rename(&tmp, &target)`
        // fails reliably on every OS, and verify the unique `.tmp` file with
        // full config secrets is deleted rather than left behind.
        let target = dir.path().join("config.json");
        std::fs::create_dir(&target).unwrap();
        let cfg = Config {
            ai_bearer: "secret-should-not-remain".into(),
            ..Config::default()
        };
        assert!(save_to_path(&target, &cfg).is_err());
        let leftover: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            leftover.is_empty(),
            "rename failure must not leave temp config files behind: {leftover:?}"
        );
    }
}

#[cfg(test)]
mod tests;
