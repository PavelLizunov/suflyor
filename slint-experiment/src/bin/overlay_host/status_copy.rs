use crate::ui::OverlayBarWindow;
use overlay_backend::config;
use slint::SharedString;

/// Short, human display name for a model id: drop a `.gguf`/`.bin` extension,
/// then take the first token (or the tier after "claude-"). Used by the bar's
/// active-stack readout. (#E10.2)
fn short_model_name(full: &str) -> String {
    let base = full.trim_end_matches(".gguf").trim_end_matches(".bin");
    let parts: Vec<&str> = base
        .split(['-', ':', '/', ' '])
        .filter(|s| !s.is_empty())
        .collect();
    match parts.first() {
        Some(&"claude") if parts.len() > 1 => parts[1].to_string(),
        Some(first) => (*first).to_string(),
        None => "—".to_string(),
    }
}

/// Build the bar's "active stack" label: which STT engine and which AI model
/// are live, e.g. `STT: Groq · AI: Gemma 12B`. (#E10.2)
pub(super) fn active_stack_label(c: &overlay_backend::config::Config) -> String {
    let stt = match c.stt_provider.as_str() {
        "gigaam" => gigaam_stack_name(c),
        "whisper" => "Whisper".to_owned(),
        "subscription" if c.ui_is_ru() => "Подписка".to_owned(),
        "subscription" => "Subscription".to_owned(),
        _ => "Groq".to_owned(),
    };
    let ai_local = matches!(c.ai_provider.as_str(), "local" | "mlx");
    let p100_live_model = (c.ai_provider == config::P100_PROVIDER)
        .then(|| overlay_backend::guided_setup::p100::effective_display_model(&c.ai_p100_model))
        .flatten();
    let model_full = match c.ai_provider.as_str() {
        "local" => c.ai_local_model.as_str(),
        "mlx" => c.ai_mlx_model.as_str(),
        "p100" => p100_live_model.as_deref().unwrap_or(""),
        "openai" => c.openai_model.as_str(),
        "anthropic" => c.anthropic_model.as_str(),
        "codex" => c.codex_model.as_str(),
        _ => c.ai_model.as_str(),
    };
    // For a LOCAL model show the friendly "Gemma 12B" / "Gemma 26B-A4B" so the user
    // can tell the fallback vs primary model apart at a glance (the user asked to see
    // the selected model more explicitly); cloud models keep the short id.
    let model = if c.ai_provider == "mlx" {
        model_full
            .rsplit('/')
            .next()
            .unwrap_or(model_full)
            .to_string()
    } else if ai_local {
        overlay_backend::local_ai::local_model_label(model_full)
    } else if c.ai_provider == "codex" {
        model_full.to_string()
    } else if c.ai_provider == config::P100_PROVIDER && model_full.is_empty() {
        "Ninitux AI".to_string()
    } else {
        short_model_name(model_full)
    };
    // Latin-1 middle dot only — fancier glyphs (✕/✓/arrows) render as
    // missing-glyph boxes on the user's Slint+skia font fallback. Both labels
    // are the tab names in Settings, so the line reads the same in RU and EN.
    format!("STT: {stt} · AI: {model}")
}

pub(super) fn ai_perf_label(
    perf: Option<overlay_backend::ai::RequestPerf>,
    load_ms: Option<u64>,
    loading: bool,
    is_ru: bool,
) -> String {
    if loading {
        return if is_ru {
            " · MLX загружается...".to_string()
        } else {
            " · MLX loading...".to_string()
        };
    }
    if let Some(perf) = perf {
        let mut parts = Vec::new();
        if let Some(ttft) = perf.ttft_ms {
            parts.push(if is_ru {
                format!("1-й {:.1}с", ttft as f64 / 1_000.0)
            } else {
                format!("first {:.1}s", ttft as f64 / 1_000.0)
            });
        }
        parts.push(if is_ru {
            format!("всего {:.1}с", perf.total_ms as f64 / 1_000.0)
        } else {
            format!("total {:.1}s", perf.total_ms as f64 / 1_000.0)
        });
        if let Some(rate) = perf.decode_tps {
            parts.push(if is_ru {
                format!("{rate:.0} дек/с")
            } else {
                format!("{rate:.0} dec/s")
            });
        }
        if let Some(rate) = perf.effective_tps {
            parts.push(if is_ru {
                format!("{rate:.1} общ/с")
            } else {
                format!("{rate:.1} e2e/s")
            });
        }
        return format!(" · {}", parts.join(" · "));
    }
    load_ms.map_or_else(String::new, |ms| {
        if is_ru {
            format!(" · загрузка {:.1}с", ms as f64 / 1_000.0)
        } else {
            format!(" · load {:.1}s", ms as f64 / 1_000.0)
        }
    })
}

pub(super) fn memory_size_label(bytes: Option<u64>) -> String {
    let Some(bytes) = bytes else {
        return String::new();
    };
    let mib = bytes as f64 / (1024.0 * 1024.0);
    if mib >= 1024.0 {
        format!("{:.1} GiB", mib / 1024.0)
    } else {
        format!("{mib:.0} MiB")
    }
}

pub(super) fn gigaam_stack_name(c: &config::Config) -> String {
    use overlay_backend::local_ai::GigaamV4Precision;
    let path = std::path::Path::new(c.stt_gigaam_dir.trim());
    match GigaamV4Precision::installed_precision(path) {
        Some(GigaamV4Precision::Int8) => "GigaAM v4 INT8 CPU".into(),
        Some(GigaamV4Precision::Int4) => "GigaAM v4 INT4 CPU".into(),
        None => gigaam_accelerator_name(overlay_backend::stt::gigaam_accelerator()).to_owned(),
    }
}

fn gigaam_accelerator_name(
    accelerator: Option<overlay_backend::stt::GigaamAccelerator>,
) -> &'static str {
    use overlay_backend::stt::GigaamAccelerator::*;
    match accelerator {
        Some(Cpu) => "GigaAM CPU",
        Some(DirectMl) => "GigaAM DirectML",
        Some(CoreMl) => "GigaAM Core ML",
        Some(Cuda) => "GigaAM CUDA",
        None => "GigaAM",
    }
}

/// A background model load may switch to CPU after the bar was first shown.
/// Only rebuild the label when the provider changes, avoiding file checks on
/// each telemetry tick.
pub(super) fn refresh_speech_accelerator(o: &OverlayBarWindow, cfg: &config::SharedConfig) {
    thread_local! {
        static LAST: std::cell::Cell<Option<overlay_backend::stt::GigaamAccelerator>>
            = const { std::cell::Cell::new(None) };
    }
    let selected = overlay_backend::stt::gigaam_accelerator();
    if LAST.with(|seen| seen.replace(selected)) == selected {
        return;
    }
    let c = cfg.read();
    if c.stt_provider == "gigaam" {
        o.set_active_stack(active_stack_label(&c).into());
    }
}

/// Title of a manually spawned "+ tile". The visible number is owned by the
/// tile UI ALONE — `tile.slint` prepends `#<sequence>` to `tile-title` — so the
/// title must carry NO `#N` of its own (the old `Вопрос по встрече #3` rendered
/// doubled: `#3  Вопрос по встрече #3`). Every other spawn path (F9, PTT,
/// vision, auto, read-only content tiles) already passes an unnumbered title.
pub(super) fn manual_tile_heading(has_transcript: bool, is_ru: bool) -> &'static str {
    if !is_ru && has_transcript {
        "Meeting question"
    } else if !is_ru {
        "Tile"
    } else if has_transcript {
        "Вопрос по встрече"
    } else {
        "Тайл"
    }
}

pub(super) fn summary_empty_copy(is_ru: bool) -> (&'static str, &'static str) {
    summary_short_copy(0, false, is_ru)
}

pub(super) fn summary_short_copy(
    line_count: usize,
    session_running: bool,
    is_ru: bool,
) -> (&'static str, &'static str) {
    let title = if is_ru {
        "Сводка встречи"
    } else {
        "Meeting summary"
    };
    let msg = match (line_count, session_running, is_ru) {
        (1, _, true) => {
            "Есть одна реплика. Дождитесь второй и нажмите «Сводка встречи» ещё раз."
        }
        (1, _, false) => {
            "One line recorded so far. Wait for a second line and press Meeting summary again."
        }
        (_, true, true) => {
            "Реплик пока нет. Дождитесь хотя бы двух распознанных фраз и нажмите «Сводка встречи» ещё раз."
        }
        (_, true, false) => {
            "No transcribed lines yet. Wait for at least two lines and press Meeting summary again."
        }
        (_, false, true) => {
            "Стенограммы пока нет. Нажмите «старт» на панели, поговорите, и сводка соберёт итог встречи."
        }
        (_, false, false) => {
            "No transcript yet. Press Start and talk a bit — then Summary will assemble the meeting recap."
        }
    };
    (title, msg)
}

#[cfg(target_os = "macos")]
pub(super) fn capture_stopped_copy(is_ru: bool) -> (&'static str, &'static str, &'static str) {
    if is_ru {
        (
            "захват остановлен",
            "Захват остановлен",
            "Аудиозахват остановился. Нажмите Старт, чтобы продолжить.",
        )
    } else {
        (
            "capture stopped",
            "Capture stopped",
            "Audio capture stopped. Press Start to continue.",
        )
    }
}

pub(super) fn mic_busy_status(is_ru: bool) -> &'static str {
    if is_ru {
        "микрофон занят"
    } else {
        "microphone busy"
    }
}

pub(super) fn manual_tile_placeholder(
    deep_locked: bool,
    has_transcript: bool,
    is_ru: bool,
) -> &'static str {
    if deep_locked {
        return overlay_backend::deep_lock::blocked_notice(is_ru);
    }
    match (has_transcript, is_ru) {
        (true, true) => "Спрашиваю AI…",
        (true, false) => "Asking AI…",
        (false, true) => "Стенограмма пока пуста. Нажмите «старт» на панели (или удерживайте «спросить»), и AI ответит по последним репликам.",
        (false, false) => "The transcript is empty. Start a session from the bar (or hold ask) and AI will answer from the latest lines.",
    }
}

pub(super) fn manual_tile_not_configured(is_ru: bool) -> &'static str {
    if is_ru {
        "**AI не настроен.** Откройте Настройки → Модели ИИ и выберите провайдера (локальный сервер или облачный мост)."
    } else {
        "**AI is not configured.** Open Settings → AI models and choose a provider (local server or cloud bridge)."
    }
}

pub(super) fn manual_tile_failure(heading: &str, category: &str, is_ru: bool) -> String {
    if is_ru {
        format!("# {heading}\n\n**Не удалось получить ответ AI:** {category}\n\nПроверьте локальный AI-сервер или AI-мост (Настройки → Модели ИИ).")
    } else {
        format!("# {heading}\n\n**AI could not return an answer:** {category}\n\nCheck the local AI server or AI bridge in Settings → AI models.")
    }
}

/// Push the lock-chip UI state (suppress / deep / localized a11y) from the
/// LIVE config. Called on every chip transition AND on a live language switch
/// (the per-state description is Rust-built, so @tr does not refresh it).
pub(super) fn refresh_lock_chip(o: &OverlayBarWindow, cfg: &config::SharedConfig) {
    let snap = cfg.read();
    let managed = overlay_backend::deep_lock::cfg_is_managed_local(&snap);
    o.set_suppress_tiles(snap.suppress_tiles);
    // Cloud and external/Ollama keep the original two-state visual even when a
    // dormant managed-local deep lock is persisted for a later provider switch.
    o.set_deep_lock(managed && snap.deep_lock);
    o.set_lock_menu_managed(managed);
    o.set_lock_a11y(SharedString::from(overlay_backend::deep_lock::state_hint(
        snap.ui_is_ru(),
        managed,
        snap.suppress_tiles,
        snap.deep_lock,
    )));
}

#[cfg(test)]
mod tile_heading_tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)] // test asserts
    use super::{
        active_stack_label, ai_perf_label, gigaam_accelerator_name, manual_tile_failure,
        manual_tile_heading, manual_tile_not_configured, manual_tile_placeholder,
        memory_size_label, mic_busy_status, summary_empty_copy, summary_short_copy,
    };

    #[cfg(target_os = "macos")]
    use super::capture_stopped_copy;

    #[test]
    fn active_stack_uses_the_selected_direct_provider_model() {
        let mut cfg = overlay_backend::config::Config::defaults();
        cfg.stt_provider = "gigaam".into();
        cfg.ai_model = "claude-haiku-4-5".into();
        cfg.ai_provider = "codex".into();
        cfg.codex_model = "gpt-5.6-terra".into();
        let label = active_stack_label(&cfg);
        assert!(label.contains("gpt-5.6-terra"));
        assert!(!label.contains("haiku"));
    }

    #[test]
    fn active_stack_names_the_p100_model_not_the_old_bridge() {
        let mut cfg = overlay_backend::config::Config::defaults();
        cfg.stt_provider = "gigaam".into();
        cfg.ai_model = "old-cloud-model".into();
        cfg.set_p100_route(
            overlay_backend::config::P100_RELEASE_BASE_URL,
            "qwen-p100",
            "scoped-p100-token",
        );
        let label = active_stack_label(&cfg);
        assert!(label.contains("Ninitux AI"), "{label}");
        assert!(
            !label.contains("qwen-p100"),
            "unchecked P100 must not display stale saved model: {label}"
        );
        assert!(!label.contains("old"), "{label}");
    }

    /// Double-numbering guard: `tile.slint` prepends `#<sequence>`, so a title
    /// carrying its own number (or digit) renders doubled in the tile header.
    #[test]
    fn manual_tile_heading_carries_no_number() {
        for heading in [
            manual_tile_heading(true, true),
            manual_tile_heading(false, true),
            manual_tile_heading(true, false),
            manual_tile_heading(false, false),
        ] {
            assert!(!heading.contains('#'), "heading carries #: {heading:?}");
            assert!(
                !heading.chars().any(|c| c.is_ascii_digit()),
                "heading carries a digit: {heading:?}"
            );
        }
    }

    #[test]
    fn manual_tile_copy_follows_ui_language() {
        assert_eq!(manual_tile_heading(false, false), "Tile");
        assert!(manual_tile_placeholder(false, false, false).starts_with("The transcript"));
        assert!(manual_tile_not_configured(false).contains("not configured"));
        assert!(manual_tile_not_configured(false).contains("Settings → AI models"));
        assert!(manual_tile_failure("Tile", "offline", false).contains("Settings → AI models"));
        assert!(manual_tile_failure("Tile", "offline", false).contains("could not"));

        assert_eq!(manual_tile_heading(false, true), "Тайл");
        assert!(manual_tile_placeholder(false, false, true).starts_with("Стенограмма"));
        assert!(manual_tile_not_configured(true).contains("не настроен"));
        assert!(manual_tile_not_configured(true).contains("Настройки → Модели ИИ"));
        assert!(manual_tile_failure("Тайл", "offline", true).contains("Настройки → Модели ИИ"));
        assert!(manual_tile_failure("Тайл", "offline", true).contains("Не удалось"));

        assert_eq!(
            manual_tile_placeholder(true, false, false),
            overlay_backend::deep_lock::blocked_notice(false)
        );
        assert_eq!(
            manual_tile_placeholder(true, false, true),
            overlay_backend::deep_lock::blocked_notice(true)
        );
    }

    #[test]
    fn gigaam_label_tracks_the_runtime_choice_including_cpu_fallback() {
        use overlay_backend::stt::GigaamAccelerator::*;
        assert_eq!(gigaam_accelerator_name(None), "GigaAM");
        assert_eq!(gigaam_accelerator_name(Some(DirectMl)), "GigaAM DirectML");
        assert_eq!(gigaam_accelerator_name(Some(CoreMl)), "GigaAM Core ML");
        assert_eq!(gigaam_accelerator_name(Some(Cuda)), "GigaAM CUDA");
        assert_eq!(gigaam_accelerator_name(Some(Cpu)), "GigaAM CPU");
    }

    #[test]
    fn summary_empty_notice_has_both_ui_languages() {
        assert_eq!(summary_empty_copy(false).0, "Meeting summary");
        assert!(summary_empty_copy(false).1.starts_with("No transcript"));
        assert_eq!(summary_empty_copy(true).0, "Сводка встречи");
        assert!(summary_empty_copy(true).1.starts_with("Стенограммы"));

        assert!(summary_short_copy(1, true, true).1.contains("одна реплика"));
        assert!(summary_short_copy(1, true, false).1.contains("One line"));
        assert!(summary_short_copy(0, true, true)
            .1
            .contains("Реплик пока нет"));
        assert!(summary_short_copy(0, true, false)
            .1
            .contains("No transcribed lines"));
    }

    #[test]
    fn mic_busy_status_follows_ui_language() {
        assert_eq!(mic_busy_status(false), "microphone busy");
        assert_eq!(mic_busy_status(true), "микрофон занят");
    }

    #[test]
    fn performance_and_memory_labels_are_honest_and_localized() {
        let perf = overlay_backend::ai::RequestPerf {
            decode_tps: Some(78.0),
            ttft_ms: Some(1_250),
            total_ms: 4_000,
            effective_tps: Some(5.0),
        };
        let english = ai_perf_label(Some(perf), None, false, false);
        assert!(english.contains("first ") && english.contains("total 4.0s"));
        assert!(english.contains("78 dec/s"));
        assert!(english.contains("5.0 e2e/s"));
        let russian = ai_perf_label(Some(perf), None, false, true);
        assert!(russian.contains("1-й 1.2с"));
        assert!(russian.contains("78 дек/с"));
        assert_eq!(memory_size_label(Some(512 * 1024 * 1024)), "512 MiB");
        assert_eq!(memory_size_label(None), "");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn capture_stopped_copy_is_generic_localized_and_requests_manual_start() {
        let english = capture_stopped_copy(false);
        assert_eq!(english.0, "capture stopped");
        assert!(english.2.contains("Press Start"));

        let russian = capture_stopped_copy(true);
        assert_eq!(russian.0, "захват остановлен");
        assert!(russian.2.contains("Нажмите Старт"));

        for copy in [
            english.0, english.1, english.2, russian.0, russian.1, russian.2,
        ] {
            assert!(!copy.contains("http") && !copy.contains("192.168."));
        }
    }
}

/// Actionable session failure without exposing the raw capture error.
pub(super) fn session_start_failed(ru: bool, chain: &str) -> &'static str {
    if chain.contains("Groq API key not set") {
        if ru {
            "Нет ключа Groq. Откройте Настройки > STT и добавьте ключ или выберите локальное распознавание."
        } else {
            "Groq key is missing. Open Settings > STT and add a key or choose local recognition."
        }
    } else if ru {
        "Сессия не запустилась. Откройте Настройки > Диагностика."
    } else {
        "Session could not start. Open Settings > Diagnostics."
    }
}

pub(super) fn speech_connection_failed(ru: bool, error: &anyhow::Error) -> String {
    if let Some(rate_limit) = error.downcast_ref::<overlay_backend::RateLimit>() {
        return slint_replay::app_state::speech_rate_limit_text(*rate_limit, ru);
    }
    connection_failed(ru, &format!("{error:#}"))
}

/// Classify the error once. Never log the original address, path or response.
pub(super) fn connection_failed(ru: bool, chain: &str) -> String {
    let lower = chain.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));
    let (ru_text, en_text) = if has(&["no groq api key", "no api key", "missing api key"]) {
        (
            "Нет ключа: добавьте его в Настройках",
            "No key yet: add it in Settings",
        )
    } else if has(&["401", "403", "unauthorized", "forbidden", "invalid api key"]) {
        ("Ключ не подошёл", "The key was rejected")
    } else if has(&["404", "not found"]) {
        (
            "По этому адресу ничего не найдено",
            "Nothing found at this address",
        )
    } else if has(&[
        "timed out",
        "timeout",
        "refused",
        "error sending request",
        "dns",
        "connect",
    ]) {
        ("Сервер не отвечает", "The server does not answer")
    } else {
        (
            "Не удалось подключиться: проверьте адрес, ключ и модель",
            "Could not connect: check the address, key and model",
        )
    };
    log::warn!("connection test failed: {en_text}");
    if ru { ru_text } else { en_text }.to_string()
}

/// The GigaAM action the STT tab offers under the folder field.
#[derive(Clone, Copy)]
pub(super) enum GigaamAction {
    /// «Download / Resume»: the managed model is missing or incomplete.
    Download,
    /// «Check files»: the managed model is installed.
    CheckFiles,
    /// No button applies: the model lives in the person's own folder.
    OwnFolder,
}

/// Result of the STT check for the local GigaAM model: what happened and the
/// next step the STT tab offers. Other failures read as connection failures.
pub(super) fn gigaam_check_failed(ru: bool, chain: &str, action: GigaamAction) -> String {
    let (button_ru, button_en) = match action {
        GigaamAction::CheckFiles => ("«Проверить файлы»", "Check files"),
        _ => ("«Загрузить / Продолжить»", "Download / Resume"),
    };
    if chain.contains(overlay_backend::stt::GIGAAM_NOT_DOWNLOADED) {
        if ru {
            format!("В этой папке нет модели GigaAM. Нажмите {button_ru} выше или укажите папку, где лежит model.int8.onnx.")
        } else {
            format!("This folder has no GigaAM model. Press {button_en} above or point to the folder with model.int8.onnx.")
        }
    } else if chain.contains(overlay_backend::stt::GIGAAM_LOAD_FAILED) {
        // Linux and v4 have no acceleration switch, and v3 already retries
        // on CPU. Point only to actions available for the chosen folder.
        match (action, ru) {
            (GigaamAction::OwnFolder, true) => {
                "Модель не запустилась. Проверьте файлы или укажите папку с рабочей моделью.".into()
            }
            (GigaamAction::OwnFolder, false) => {
                "The model did not start. Check its files or choose a folder with a working model."
                    .into()
            }
            (_, true) => {
                format!("Модель не запустилась. Нажмите {button_ru} выше и повторите проверку.")
            }
            (_, false) => {
                format!("The model did not start. Press {button_en} above and try again.")
            }
        }
    } else {
        connection_failed(ru, chain)
    }
}

/// A connection test that could not even start (no async runtime).
pub(super) fn check_not_started(ru: bool, err: &dyn std::fmt::Display) -> String {
    log::warn!("connection test could not start: {err}");
    if ru {
        "Проверка не запустилась"
    } else {
        "The check could not start"
    }
    .to_string()
}

#[cfg(test)]
mod connection_text_tests {
    use super::connection_failed;

    #[test]
    fn failures_read_as_plain_words() {
        assert_eq!(
            connection_failed(true, "no Groq API key set"),
            "Нет ключа: добавьте его в Настройках"
        );
        assert_eq!(
            connection_failed(false, "HTTP 401 Unauthorized"),
            "The key was rejected"
        );
        assert_eq!(
            connection_failed(true, "error sending request: connection refused"),
            "Сервер не отвечает"
        );
        assert_eq!(
            connection_failed(false, "weird"),
            "Could not connect: check the address, key and model"
        );
    }

    #[test]
    fn gigaam_failures_name_the_next_step() {
        use super::{gigaam_check_failed, GigaamAction};
        use overlay_backend::stt::{GIGAAM_LOAD_FAILED, GIGAAM_NOT_DOWNLOADED};
        let missing = gigaam_check_failed(true, GIGAAM_NOT_DOWNLOADED, GigaamAction::Download);
        assert!(missing.contains("«Загрузить / Продолжить»"), "{missing}");
        let broken = gigaam_check_failed(false, GIGAAM_LOAD_FAILED, GigaamAction::CheckFiles);
        assert!(broken.contains("Check files"), "{broken}");
        assert!(!broken.contains("ONNX Runtime") && !broken.contains("Turn off"));
        let partial = gigaam_check_failed(true, GIGAAM_LOAD_FAILED, GigaamAction::Download);
        assert!(partial.contains("«Загрузить / Продолжить»"), "{partial}");
        let own = gigaam_check_failed(true, GIGAAM_LOAD_FAILED, GigaamAction::OwnFolder);
        assert!(own.contains("укажите папку"), "{own}");
        assert_eq!(
            gigaam_check_failed(true, "weird", GigaamAction::Download),
            connection_failed(true, "weird")
        );
    }
}
