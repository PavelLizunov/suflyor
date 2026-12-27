//! Suflyor's UI-independent backend for audio, speech, AI and session storage.
//! It has no Tauri dependency.

pub mod ai;
#[cfg(windows)]
pub mod audio;
// macOS uses AVAudioEngine for the microphone and Core Audio for system sound.
#[cfg(target_os = "macos")]
#[path = "audio_macos.rs"]
pub mod audio;
// Linux captures both sources over PipeWire's PulseAudio interface.
#[cfg(target_os = "linux")]
#[path = "audio_linux.rs"]
pub mod audio;
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
#[path = "audio_unavailable.rs"]
pub mod audio;
pub mod audio_metrics;
mod audio_pcm;
#[cfg(any(windows, target_os = "macos"))]
mod audio_probe;
// WASAPI route-change watcher; only the Windows audio.rs consumes it.
#[cfg(windows)]
pub(crate) mod audio_route;
pub mod bridge;
pub mod capabilities;
pub mod codex_subscription;
pub mod components;
pub mod config;
pub mod conspect;
pub mod credentials;
pub mod deep_lock;
pub mod diar_install;
pub mod diarize;
pub(crate) mod download;
pub mod events;
pub mod guided_setup;
pub mod health;
pub mod hermes_install;
pub(crate) mod http_log;
pub use http_log::RateLimit;
pub mod journal;
pub mod kb;
pub mod local_ai;
pub mod memory;
pub mod mlx_install;
pub mod mlx_runtime;
pub mod nemotron_diar;
pub mod ocr;
pub mod ocr_install;
pub mod paths;
pub mod persistence;
pub mod re_transcribe;
pub mod recorder;
mod recording_opus;
pub mod recording_storage;
pub mod runtime;
pub mod semantic_engine;
pub mod semantic_install;
pub mod session_admin;
pub mod session_audio;
pub mod session_names;
pub mod stt;
pub mod summary_source;
pub mod teratts_install;
pub mod text;
pub mod tts;
pub mod tts_install;
pub mod tts_normalize;
pub mod update;
pub mod vision;
pub mod zonos;
