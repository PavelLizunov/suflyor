//! The Diagnostics tab shows configured services, live checks and a clipboard
//! report. Only explicit checks may report successful connections. The report
//! omits endpoint addresses, credentials, transcripts, profiles and screenshots.
//! The wizard shares the audio checks and supplies its own retry button labels.

use super::{
    global_stealth_effective, hotkey_diag_row, try_acquire_mic, ComponentHandle, Duration,
    SettingsWindow, SharedString, Timer,
};
use overlay_backend::config::{Config, ReadinessReport};

pub(super) fn check_microphone(
    device: Option<String>,
    ru: bool,
    button: (&str, &str),
    source: &str,
) -> (i32, String) {
    let Some(guard) = try_acquire_mic() else {
        return (
            4,
            if ru {
                "Микрофон занят — завершите голосовой ввод и повторите"
            } else {
                "Microphone busy — finish voice input and retry"
            }
            .to_string(),
        );
    };
    let result = record_mic_probe(device);
    drop(guard);
    match result {
        Ok((s, _)) if s.is_empty() => (
            4,
            if ru {
                "Звук не записан"
            } else {
                "No audio captured"
            }
            .to_string(),
        ),
        Ok((s, fallback)) => {
            let dbfs = overlay_backend::audio::rms_dbfs(&s);
            let detail = match (dbfs >= -45.0, ru) {
                (true, true) => format!("Голос слышен ({dbfs:.0} dBFS)"),
                (true, false) => format!("Heard you ({dbfs:.0} dBFS)"),
                (false, true) => format!("Запись работает · тихо ({dbfs:.0} dBFS)"),
                (false, false) => format!("Capture works · quiet ({dbfs:.0} dBFS)"),
            };
            (0, mic_probe_message(detail, fallback, ru))
        }
        Err(error) => {
            log::warn!("{source}: mic check failed: {error}");
            (
                4,
                mic_record_error(&error, ru)
                    .map_or_else(|| mic_open_failed(ru, button), str::to_owned),
            )
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub(super) fn check_system_audio(device: Option<String>, ru: bool, source: &str) -> (i32, String) {
    match overlay_backend::audio::play_tone_and_capture(device) {
        Ok(samples) => {
            let dbfs = overlay_backend::audio::rms_dbfs(&samples);
            if dbfs > -60.0 {
                (
                    0,
                    if ru {
                        format!("Проверочный звук записан ({dbfs:.0} dBFS)")
                    } else {
                        format!("Test tone captured ({dbfs:.0} dBFS)")
                    },
                )
            } else {
                (
                    4,
                    if ru {
                        "Проверочный звук не записан — проверьте выбранное устройство вывода"
                    } else {
                        "Test tone not captured — check the selected output device"
                    }
                    .to_string(),
                )
            }
        }
        Err(error) => {
            log::warn!("{source}: system audio check failed: {error}");
            (
                4,
                if ru {
                    "Не удалось открыть устройство вывода"
                } else {
                    "Could not open the output device"
                }
                .to_string(),
            )
        }
    }
}

pub(super) fn record_mic_probe(device: Option<String>) -> anyhow::Result<(Vec<i16>, bool)> {
    #[cfg(target_os = "macos")]
    {
        overlay_backend::audio::record_mic_blocking_with_route(3000, device)
    }
    #[cfg(not(target_os = "macos"))]
    {
        overlay_backend::audio::record_mic_blocking(3000, device).map(|samples| (samples, false))
    }
}

pub(super) fn mic_probe_message(message: String, fallback: bool, ru: bool) -> String {
    match (fallback, ru) {
        (true, true) => format!("Системный микрофон (резерв): {message}"),
        (true, false) => format!("System default microphone (backup): {message}"),
        (false, _) => message,
    }
}

pub(super) fn mic_record_error(error: &anyhow::Error, ru: bool) -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    {
        use overlay_backend::audio::MicRouteError;
        Some(match (error.downcast_ref::<MicRouteError>()?, ru) {
            (MicRouteError::Unavailable, true) => {
                "Выбранный микрофон недоступен. Подключите его или проверьте настройки звука."
            }
            (MicRouteError::Unavailable, false) => {
                "Selected microphone unavailable. Reconnect it or check audio settings."
            }
            (MicRouteError::Unverified, true) => {
                "Не удалось подключить выбранный микрофон. Повторите попытку."
            }
            (MicRouteError::Unverified, false) => {
                "Could not connect the selected microphone. Try again."
            }
            (MicRouteError::Interrupted, true) => {
                "Аудиоустройство изменилось. Запись отменена — повторите её."
            }
            (MicRouteError::Interrupted, false) => {
                "Audio device changed. Recording discarded — please try again."
            }
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (error, ru);
        None
    }
}

#[cfg(target_os = "macos")]
use overlay_backend::audio::{OutputProbe, SystemOutputProbeError};
#[cfg(target_os = "macos")]
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[cfg(target_os = "macos")]
thread_local! {
    static MAC_SYSTEM_CUE_JOB: std::cell::RefCell<Option<Arc<AtomicBool>>> = const {
        std::cell::RefCell::new(None)
    };
}

#[cfg(target_os = "macos")]
fn claim_mac_system_cue_job() -> Option<Arc<AtomicBool>> {
    MAC_SYSTEM_CUE_JOB.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_some() {
            return None;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        *slot = Some(cancelled.clone());
        Some(cancelled)
    })
}

#[cfg(target_os = "macos")]
pub(super) fn cancel_mac_system_cue() {
    MAC_SYSTEM_CUE_JOB.with(|slot| {
        if let Some(cancelled) = slot.borrow().as_ref() {
            cancelled.store(true, Ordering::Release);
        }
    });
}

#[cfg(target_os = "macos")]
/// A timed-out check does not join native TCC. The worker keeps session/PTT
/// ownership until native teardown, even after Settings reports the timeout.
pub(super) fn run_mac_system_cue(
    cancelled: Arc<AtomicBool>,
    output_uid: Option<String>,
) -> Option<Result<OutputProbe, SystemOutputProbeError>> {
    use rodio::cpal::traits::HostTrait;
    use std::num::{NonZeroU16, NonZeroU32};
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Instant;
    use SystemOutputProbeError as Error;

    if cancelled.load(Ordering::Acquire) {
        return Some(Err(Error::Cancelled));
    }
    let owner = slint_replay::slint_session::try_acquire_system_audio_aux()?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let (finished, result) = mpsc::sync_channel(1);
    let worker_cancelled = cancelled.clone();
    let worker = std::thread::Builder::new()
        .name("diagnostics-system-cue".into())
        .spawn(move || {
            let outcome = overlay_backend::audio::verify_system_output(
                output_uid.as_deref(),
                &worker_cancelled,
                deadline,
                |pcm, rate, playback_failed| {
                    let channels = NonZeroU16::new(2).ok_or(Error::PlaybackUnavailable)?;
                    let rate = NonZeroU32::new(rate).ok_or(Error::PlaybackUnavailable)?;
                    let samples = pcm
                        .into_iter()
                        .map(|sample| f32::from(sample) / 32768.0)
                        .collect::<Vec<_>>();
                    let cue = rodio::buffer::SamplesBuffer::new(channels, rate, samples);
                    let builder = match output_uid.as_deref() {
                        Some(uid) => {
                            let host = rodio::cpal::default_host();
                            let id = rodio::cpal::DeviceId(host.id(), uid.to_owned());
                            let device = host
                                .device_by_id(&id)
                                .ok_or(Error::SelectedOutputUnavailable)?;
                            rodio::DeviceSinkBuilder::from_device(device)
                        }
                        None => rodio::DeviceSinkBuilder::from_default_device(),
                    };
                    let mut sink = builder
                        .map_err(|_| Error::PlaybackUnavailable)?
                        .with_error_callback(move |_| {
                            playback_failed.store(true, Ordering::Release)
                        })
                        .open_stream()
                        .map_err(|_| Error::PlaybackUnavailable)?;
                    sink.log_on_drop(false);
                    let player = rodio::Player::connect_new(sink.mixer());
                    Ok(move || {
                        player.append(cue);
                        move || {
                            let finished = player.empty();
                            drop(player);
                            drop(sink);
                            finished
                        }
                    })
                },
            );
            drop(owner);
            let _ = finished.send(outcome);
        });
    if worker.is_err() {
        return Some(Err(Error::CaptureUnavailable));
    }
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Some(Err(Error::Cancelled));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Some(Err(Error::TimedOut));
        }
        match result.recv_timeout(remaining.min(Duration::from_millis(50))) {
            Ok(outcome) => return Some(outcome),
            Err(RecvTimeoutError::Timeout) => (),
            Err(RecvTimeoutError::Disconnected) => return Some(Err(Error::CaptureUnavailable)),
        }
    }
}

#[cfg(target_os = "macos")]
fn finish_mac_system_cue_job(
    outcome: Option<Result<OutputProbe, SystemOutputProbeError>>,
    ru: bool,
) -> (i32, String) {
    use SystemOutputProbeError as Error;

    let cancelled = MAC_SYSTEM_CUE_JOB
        .with(|slot| slot.borrow_mut().take())
        .is_some_and(|cancelled| cancelled.load(Ordering::Acquire));
    mac_system_cue_message(
        if cancelled {
            Some(Err(Error::Cancelled))
        } else {
            outcome
        },
        ru,
    )
}

#[cfg(target_os = "macos")]
pub(super) fn mac_system_cue_message(
    outcome: Option<Result<OutputProbe, SystemOutputProbeError>>,
    ru: bool,
) -> (i32, String) {
    use SystemOutputProbeError as Error;

    let (level, en, ru_text) = match outcome {
        Some(Ok(OutputProbe::Confirmed)) => (0, "Test pattern captured", "Проверочный сигнал записан"),
        Some(Ok(OutputProbe::NoAudio)) => (1, "No system audio captured", "Системный звук не записан"),
        Some(Ok(OutputProbe::NotDetected)) => (4, "System audio captured, but the test pattern was not detected", "Системный звук записан, но проверочный сигнал не обнаружен"),
        Some(Err(Error::CaptureUnavailable)) => (4, "System audio capture is unavailable or the output changed. Retry the check.", "Захват системного звука недоступен или выход изменился. Повторите проверку."),
        Some(Err(Error::PermissionOrUnavailable)) => (4, "Could not start capture. Check Screen & System Audio Recording permission and restart Suflyor.", "Не удалось начать захват. Проверьте разрешение «Запись экрана и системного звука» и перезапустите Suflyor."),
        Some(Err(Error::SelectedOutputUnavailable)) => (4, "The selected output is unavailable. Reconnect it or choose System mix in Audio settings.", "Выбранный выход недоступен. Подключите его или выберите «Системный микс» в настройках звука."),
        Some(Err(Error::PlaybackUnavailable)) => (4, "Could not play the test pattern on the capture output", "Не удалось воспроизвести проверочный сигнал через выход захвата"),
        Some(Err(Error::TimedOut)) => (4, "System audio check timed out. Check the system audio permission and retry.", "Время проверки истекло. Проверьте разрешение на запись системного звука и повторите попытку."),
        Some(Err(Error::Cancelled)) => (3, "System audio check cancelled", "Проверка системного звука отменена"),
        None => (4, "System audio capture is busy. Stop the session or wait for the other capture to finish.", "Захват системного звука занят. Завершите сессию или дождитесь окончания другого захвата."),
    };
    (level, if ru { ru_text } else { en }.to_string())
}

pub(super) fn populate_hotkey_status(win: &SettingsWindow, ru: bool) {
    // P1.2 — global-hotkey registration outcome (per-key conflict surfacing).
    let (hk_level, hk_registered, hk_failed) = hotkey_diag_row();
    win.set_diag_hotkeys_level(hk_level);
    // Keep the complete key list in the copied report, not the Settings row.
    let hk_detail = if hk_level == 0 && hk_failed.is_empty() {
        let n = hk_registered.split_whitespace().count();
        if ru {
            format!("зарегистрировано: {n}")
        } else {
            format!("registered: {n}")
        }
    } else {
        hk_registered
    };
    win.set_diag_hotkeys_detail(SharedString::from(hk_detail));
    win.set_diag_hotkeys_failed(SharedString::from(hk_failed));
}

/// #131 — push the config-only readiness snapshot + the active-stack summary
/// into the diagnostics tab. Live AI/STT pings are layered on by the
/// `on_diagnostics_check_all_clicked` handler.
pub(crate) fn populate_diagnostics(
    win: &SettingsWindow,
    cfg: &overlay_backend::config::SharedConfig,
) {
    // Warm the GPU-name cache off-thread now (the Diagnostics tab is opening), so
    // the later "Copy report" click reads it without ever blocking the event loop.
    prime_gpu_cache();
    // Clear any stale "Собрать логи" path from a previous open (reused window).
    win.set_diag_logs_path(SharedString::from(""));
    let c = cfg.read();
    let r = c.readiness();
    populate_service_status(win, &c, &r);
    // mic/sys: neutral ("—") until "Check all" records a live sample (#133) —
    // a configured device is NOT proof it actually hears.
    win.set_diag_mic_level(3);
    win.set_diag_mic_detail(SharedString::from(r.mic.detail));
    #[cfg(target_os = "macos")]
    let keep_sys_progress = MAC_SYSTEM_CUE_JOB.with(|slot| slot.borrow().is_some());
    #[cfg(not(target_os = "macos"))]
    let keep_sys_progress = false;
    if !keep_sys_progress {
        win.set_diag_sys_level(3);
        win.set_diag_sys_detail(SharedString::from(r.sys.detail));
    }
    populate_hotkey_status(win, c.ui_is_ru());
    // I1 — the stealth row reports the EFFECTIVE state (the bar's last
    // verified WDA apply + readback), not the config intent: a failed
    // exclusion must read "off" here, never a false "on". LIMITATION: the
    // effective global verifies the BAR's WDA only — per-window (tile /
    // registry) exclusion failures are logged but not aggregated into this
    // row (window_lifecycle.rs keeps the same note on STEALTH_EFFECTIVE).
    win.set_diag_stealth_on(global_stealth_effective());
}

fn provider_label(provider: &str, ru: bool) -> &'static str {
    match provider {
        "local" | "mlx" if ru => "локальная модель",
        "local" | "mlx" => "local model",
        "p100" => "Ninitux AI",
        "openai" => "OpenAI",
        "anthropic" => "Anthropic",
        "codex" => "ChatGPT",
        "subscription" if ru => "по подписке",
        "subscription" => "subscription",
        "same" if ru => "как для ответов",
        "same" => "same as answers",
        "off" if ru => "выключено",
        "off" => "off",
        _ if ru => "облачная модель",
        _ => "cloud model",
    }
}

fn speech_label(c: &Config, ru: bool) -> &'static str {
    match c.stt_provider.as_str() {
        "gigaam" => "GigaAM",
        "whisper" => "Whisper",
        "subscription" => provider_label("subscription", ru),
        _ => "Groq",
    }
}

// Use display labels for speech and vision. Readiness details can contain
// entire user-entered URLs, including paths and query parameters.
fn populate_service_status(win: &SettingsWindow, c: &Config, r: &ReadinessReport) {
    let ru = c.ui_is_ru();
    win.set_diag_summary(SharedString::from(settings_readiness_summary(c)));
    win.set_diag_ai_level(if r.ai.configured { 3 } else { 2 });
    win.set_diag_ai_detail(if r.ai.configured {
        settings_ai_detail(c).into()
    } else {
        SharedString::default()
    });
    win.set_diag_stt_level(if r.stt.configured { 3 } else { 2 });
    win.set_diag_stt_detail(speech_label(c, ru).into());
    win.set_diag_vision_level(if r.vision.configured || c.vision_provider == "off" {
        3
    } else {
        2
    });
    win.set_diag_vision_detail(provider_label(&c.vision_provider, ru).into());
}

pub(crate) fn settings_readiness_summary(c: &Config) -> String {
    let ru = c.ui_is_ru();
    let answers = provider_label(&c.ai_provider, ru);
    let speech = speech_label(c, ru);
    if ru {
        format!("Ответы: {answers} · Речь: {speech}")
    } else {
        format!("Answers: {answers} · Speech: {speech}")
    }
}

fn settings_ai_detail(c: &overlay_backend::config::Config) -> String {
    let ep = c.ai_endpoint(false);
    let basename = ep.model.rsplit(['/', '\\']).next().unwrap_or_default();
    // The verified P100 route is named by its real provider, not by a gateway
    // address: the ordinary Settings row and diagnostics must never imply the
    // retired bridge or local model is answering. An address outside the fixed
    // allowlist resolves fail-closed to an empty endpoint, so show nothing.
    if c.ai_provider == "p100" {
        if ep.base_url.is_empty() {
            return String::new();
        }
        return match overlay_backend::guided_setup::p100::effective_display_model(basename) {
            Some(live) => format!("Ninitux AI · {live}"),
            None => "Ninitux AI".to_string(),
        };
    }
    let lower = basename.to_ascii_lowercase();
    let model = if lower.contains("gemma") {
        overlay_backend::local_ai::local_model_label(basename)
    } else if lower.ends_with(".gguf") {
        // A custom file is not a model display name.
        if c.ui_is_ru() {
            "Своя локальная модель"
        } else {
            "Custom local model"
        }
        .to_string()
    } else {
        basename.to_string()
    };
    let authority = super::settings_local_ai::now_endpoint_authority(&ep.base_url);
    if authority.is_empty() {
        model
    } else {
        format!("{authority} · {model}")
    }
}

/// True if `s` is exactly a dotted IPv4 literal (four 0–255 octets). Used to mask
/// the LAN bridge address out of the copyable diagnostics report.
pub(crate) fn is_ipv4(s: &str) -> bool {
    let mut parts = 0;
    for p in s.split('.') {
        parts += 1;
        if parts > 4 || p.is_empty() || p.len() > 3 || p.parse::<u8>().is_err() {
            return false;
        }
    }
    parts == 4
}

/// Replace any IPv4 literal (e.g. the private bridge 192.168.x.y) with "<ip>" so
/// a copied diagnostics report is safe to paste into a support thread. Ports and
/// paths are kept ("http://192.168.0.142:18902/v1" → "http://<ip>:18902/v1").
/// UTF-8 safe (operates on chars); only ASCII digit/dot runs are inspected.
pub(crate) fn redact_ipv4(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut run = String::new();
    for ch in s.chars() {
        if ch.is_ascii_digit() || ch == '.' {
            run.push(ch);
        } else {
            if is_ipv4(&run) {
                out.push_str("<ip>");
            } else {
                out.push_str(&run);
            }
            run.clear();
            out.push(ch);
        }
    }
    if is_ipv4(&run) {
        out.push_str("<ip>");
    } else {
        out.push_str(&run);
    }
    out
}

/// Mask the HOST of every `http(s)://…` URL in `s`, keeping scheme/port/path,
/// via the same `mask_host` the Settings preview uses. Unlike `redact_ipv4`
/// this also masks a DNS host (Tailscale / mDNS / FQDN) or an IPv6 literal —
/// the readiness() detail strings embed the raw RESOLVED base_url, and the
/// copied report is advertised "safe to paste into a support thread", so a
/// `http://bridge.tailnet.ts.net:18902/v1` must not land verbatim. A URL token
/// runs from `http` until the first ASCII whitespace (or end). UTF-8 safe.
pub(crate) fn redact_urls(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    // Take the EARLIEST of either scheme each iteration (not http-then-https):
    // a report with `https://b … http://a` must mask `https://b` first, else
    // the text before the (later) http match would echo it verbatim.
    // ASCII case-insensitive search prevents uppercase/mixed-case schemes
    // (e.g. `HTTP://user:secret@host/v1`) from bypassing redaction.
    while let Some(pos) = {
        let hay = rest.to_ascii_lowercase();
        [hay.find("http://"), hay.find("https://")]
            .into_iter()
            .flatten()
            .min()
    } {
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        // URL ends at the first whitespace — base_url has no spaces.
        let end = tail.find(char::is_whitespace).unwrap_or(tail.len());
        let joined = next_scheme_before_query(&tail[..end]);
        let end = joined.unwrap_or(end);
        let url = &tail[..end];
        let authority_at = url.find("://").map_or(0, |i| i + 3);
        if joined.is_some() && !url[authority_at..].contains('/') {
            // The next URL starts inside this one's authority
            // (`http://alice:1234http://b/v1`): nothing after the scheme can be
            // told apart from a credential, so none of it is kept.
            out.push_str(&url[..authority_at]);
            out.push_str("***");
        } else {
            out.push_str(&overlay_backend::config::mask_host(url));
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// Offset of a second `http(s)://` inside one URL token, when two URLs are joined
/// by punctuation (`http://a/v1,http://user:secret@b/v1`), so that each is masked
/// on its own. Only the part before `?` or `#` is searched: `mask_host` hides a
/// query or a fragment as a whole, and a URL inside one must stay hidden with it.
fn next_scheme_before_query(token: &str) -> Option<usize> {
    let visible = token.find(['?', '#']).unwrap_or(token.len());
    let hay = token[..visible].to_ascii_lowercase();
    // Skip the token's own scheme: both needles start with "http".
    let from = "http".len();
    let later = hay.get(from..)?;
    [later.find("http://"), later.find("https://")]
        .into_iter()
        .flatten()
        .min()
        .map(|i| i + from)
}

/// Redact credentials from diagnostic outputs and log exports so exported files and reports
/// never leak API keys or authorization tokens: a labelled value (`Bearer <token>` in any ASCII
/// case and after any run of spaces, tabs, `:` or `=`, quoted or not; `x-api-key`, `api_key`, `api-key`,
/// `apikey`, `groq_api_key`, `password` headers/fields; assigned prefixed config fields)
/// and a provider key recognised by its prefix
/// (`gsk_`, `sk-`, `xai-`, `nvapi-`, `hf_`).
pub(crate) fn redact_secrets(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while !rest.is_empty() {
        let mid_word = ends_in_word(&out);
        if let Some((mask, len)) = labelled_secret(rest, mid_word) {
            out.push_str(mask);
            rest = rest.get(len..).unwrap_or("");
        } else if let Some(prefix) = key_prefix(rest, mid_word) {
            out.push_str(prefix);
            out.push_str("<redacted>");
            let tail = rest.get(prefix.len()..).unwrap_or("");
            let key_end = tail.find(|c: char| !is_key_char(c));
            rest = tail.get(key_end.unwrap_or(tail.len())..).unwrap_or("");
        } else if let Some(next_char) = rest.chars().next() {
            out.push(next_char);
            rest = &rest[next_char.len_utf8()..];
        }
    }
    out
}

/// True when the text emitted so far ends inside an identifier, so `rest` starts mid-word
/// (`ai_bearer save failed`, `desk-1`) and is log text, not a credential label.
fn ends_in_word(out: &str) -> bool {
    let last = out.chars().last();
    last.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// ASCII-case-insensitive `starts_with`. `prefix` must be ASCII: a byte-wise match then also
/// proves that `prefix.len()` is a char boundary of `s`, so callers may slice there.
fn starts_with_ascii_ci(s: &str, prefix: &str) -> bool {
    let head = s.as_bytes().get(..prefix.len());
    head.is_some_and(|bytes| bytes.eq_ignore_ascii_case(prefix.as_bytes()))
}

/// A labelled credential at the start of `rest`: its mask and the byte length to drop.
fn labelled_secret(rest: &str, mid_word: bool) -> Option<(&'static str, usize)> {
    if mid_word {
        return None;
    }
    if let Some(len) = labelled_secret_len(rest, "bearer") {
        return Some(("Bearer <redacted>", len));
    }
    if let Some(len) = labelled_secret_len(rest, "x-api-key") {
        return Some(("x-api-key: <redacted>", len));
    }
    // SECURITY: Redact generic API key labels (api_key, api-key, apikey) so un-prefixed secrets in logs/reports are masked
    if let Some(len) = labelled_secret_len(rest, "api_key") {
        return Some(("api_key: <redacted>", len));
    }
    if let Some(len) = labelled_secret_len(rest, "api-key") {
        return Some(("api-key: <redacted>", len));
    }
    if let Some(len) = labelled_secret_len(rest, "apikey") {
        return Some(("apikey: <redacted>", len));
    }
    // Config field names start mid-word for the labels above (`groq_api_key`).
    if let Some(len) = labelled_secret_len(rest, "groq_api_key") {
        return Some(("groq_api_key: <redacted>", len));
    }
    // Match full config identifiers before their generic suffix becomes mid-word.
    // These names also occur in status messages, so require an assignment here
    // without restricting the legacy whitespace-only password/Bearer syntax.
    for (label, mask) in [
        ("hermes_api_key", "hermes_api_key: <redacted>"),
        ("hermes_bridge_token", "hermes_bridge_token: <redacted>"),
        ("stt_whisper_bearer", "stt_whisper_bearer: <redacted>"),
        ("ai_local_bearer", "ai_local_bearer: <redacted>"),
        ("ai_bearer", "ai_bearer: <redacted>"),
        ("vision_bearer", "vision_bearer: <redacted>"),
        ("vision_local_bearer", "vision_local_bearer: <redacted>"),
    ] {
        if !starts_with_ascii_ci(rest, label) {
            continue;
        }
        let after = rest.get(label.len()..)?;
        let assignment = after
            .strip_prefix(['"', '\''])
            .unwrap_or(after)
            .trim_start_matches([' ', '\t']);
        if !assignment.starts_with([':', '=']) {
            continue;
        }
        if let Some(len) = labelled_secret_len(rest, label) {
            return Some((mask, len));
        }
    }
    let len = labelled_secret_len(rest, "password")?;
    Some(("password: <redacted>", len))
}

/// Byte length of `label`, what separates it from its value, and the value. Between the two
/// may stand the label's own closing quote (`"bearer": ...`), a run of spaces, tabs, `:` and
/// `=`, and the value's opening quote. `None` when `rest` does not start with the label,
/// nothing separates it from what follows, or the value is empty (`key=""`, or the word at
/// the end of a line). The value ends at whitespace or a quote.
fn labelled_secret_len(rest: &str, label: &str) -> Option<usize> {
    if !starts_with_ascii_ci(rest, label) {
        return None;
    }
    let after = rest.get(label.len()..)?;
    let unquoted = after.strip_prefix(['"', '\'']).unwrap_or(after);
    let separated = unquoted.trim_start_matches([' ', '\t', ':', '=']);
    let value = separated.strip_prefix(['"', '\'']).unwrap_or(separated);
    if value.len() == after.len() {
        return None;
    }
    let value_end = value.find(|c: char| c.is_whitespace() || c == '"' || c == '\'');
    let value_len = value_end.unwrap_or(value.len());
    if value_len == 0 {
        return None;
    }
    Some(rest.len() - value.len() + value_len)
}

/// The provider key prefix `rest` starts with. `gsk_` matches anywhere; the short
/// dash prefixes need a word boundary so `desk-1` or `maxai-1` stay readable.
fn key_prefix(rest: &str, mid_word: bool) -> Option<&'static str> {
    if rest.starts_with("gsk_") {
        return Some("gsk_");
    }
    if mid_word {
        return None;
    }
    let mut dashed = ["sk-", "xai-", "nvapi-", "hf_"].into_iter();
    dashed.find(|p| rest.starts_with(*p))
}

/// What a masked home directory reads as: the variable Windows users know, `~` elsewhere.
pub(crate) const HOME_PLACEHOLDER: &str = if cfg!(windows) { "%USERPROFILE%" } else { "~" };

/// Replace the current user's home directory with [`HOME_PLACEHOLDER`]
/// so the copied report never leaks the OS username via a model/cache path
/// (`C:\Users\alice\suflyor-local-ai\…` → `%USERPROFILE%\suflyor-local-ai\…`).
/// The report is advertised "safe to paste into a support thread", but the host /
/// IP redaction never touched LOCAL FILE PATHS — so the STT model dir used to
/// carry the username verbatim. Checks `USERPROFILE`, `HOME`, and `dirs::home_dir()`
/// so cross-platform ports (such as macOS) and non-standard shell environments
/// also redact home directory paths; delegates to the pure, case-insensitive
/// `redact_home_all_forms` seam (unit-testable without env).
pub(crate) fn redact_user_home(s: &str) -> String {
    let mut out = s.to_string();
    if let Ok(home) = std::env::var("USERPROFILE") {
        out = redact_home_all_forms(&out, &home);
    }
    if let Ok(home) = std::env::var("HOME") {
        out = redact_home_all_forms(&out, &home);
    }
    if let Some(home_path) = dirs::home_dir() {
        if let Some(home) = home_path.to_str() {
            out = redact_home_all_forms(&out, home);
        }
    }
    out
}

/// Mask the home dir in EVERY separator form that shows up in the log, not only
/// our own single-backslash paths: third-party libs (transcribe_rs / GigaAM) log
/// model paths via Rust `{:?}` Debug, which DOUBLES the backslashes
/// (`C:\\Users\\alice\\…`), and some std/cargo lines use forward slashes. A
/// single-form pass misses the `\\`-escaped form and leaks the OS username —
/// caught live (2026-06-27): 28 unmasked hits in a "Собрать логи" export.
/// Conscious residual: an 8.3 short name (`X3D_MU~1`) isn't derived from
/// USERPROFILE and would slip all three forms — not seen in live logs and a
/// low-identity mangled token, so left uncovered rather than risk over-masking.
fn redact_home_all_forms(s: &str, home: &str) -> String {
    let r = redact_home_in(s, home);
    let r = redact_home_in(&r, &home.replace('\\', "\\\\"));
    redact_home_in(&r, &home.replace('\\', "/"))
}

/// Pure core of `redact_user_home`: replace every ASCII-case-INSENSITIVE
/// occurrence of `home` with [`HOME_PLACEHOLDER`]. Windows paths are case-insensitive
/// and the STT model dir is a USER-PICKED folder (not derived from `USERPROFILE`),
/// so its casing can legitimately differ from the env var — a case-sensitive match
/// would silently miss and leak the username. `to_ascii_lowercase` preserves byte
/// length AND char boundaries (ASCII A–Z↔a–z is one byte; non-ASCII bytes are
/// untouched), and a match starts on an ASCII byte (always a boundary), so every
/// index taken from the lowercased haystack is a valid slice index into the
/// original `s`. No-op on an implausibly short `home` (len < 4) so a stray root
/// can't blanket the report.
fn redact_home_in(s: &str, home: &str) -> String {
    if home.len() < 4 {
        return s.to_string();
    }
    let hay = s.to_ascii_lowercase();
    let needle = home.to_ascii_lowercase();
    let mut out = String::with_capacity(s.len());
    let mut last = 0;
    while let Some(rel) = hay[last..].find(&needle) {
        let start = last + rel;
        out.push_str(&s[last..start]);
        out.push_str(HOME_PLACEHOLDER);
        last = start + needle.len();
    }
    out.push_str(&s[last..]);
    out
}

/// Cached GPU adapter name(s) — computed once, OFF the event loop (see
/// `prime_gpu_cache`). `build_diag_report` only ever READS this, so the "Copy
/// report" click can never block on a slow / hung WMI query.
static GPU_CACHE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Kick off the (potentially slow, WMI-blocking) GPU query ONCE on a background
/// thread, idempotently. `populate_diagnostics` calls this when the Diagnostics
/// tab is shown, so the value is cached well before the user reaches "Copy
/// report" — keeping `build_diag_report` (which runs on the Slint event loop)
/// non-blocking even if the WMI service is hung. The result is static for the
/// session (the GPU does not change), so caching it once is correct.
pub(crate) fn prime_gpu_cache() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        std::thread::spawn(|| {
            let _ = GPU_CACHE.set(gpu_name());
        });
    });
}

/// Best-effort GPU adapter name(s) for the diagnostics report — helps localise the
/// "Память" render bug (DWM / GPU-driver specific). Queries WMI via PowerShell with
/// NO console window; ANY failure → "unknown" (never breaks the report). The result
/// is a plain device string (no IP / secret / user input), so the report's redaction
/// pass leaves it intact. Runs ONLY on the background thread spawned by
/// `prime_gpu_cache` — never on the event loop.
fn gpu_name() -> String {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new("powershell")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Get-CimInstance Win32_VideoController | Select-Object -ExpandProperty Name",
            ])
            .output();
        if let Ok(out) = out {
            let text = String::from_utf8_lossy(&out.stdout);
            let names: Vec<&str> = text
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect();
            if !names.is_empty() {
                return names.join(", ");
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        return "Apple Silicon (Metal)".to_string();
    }
    #[allow(unreachable_code)]
    "Generic GPU".to_string()
}

fn configured_services(c: &Config, r: &ReadinessReport) -> String {
    let status = |configured| {
        if configured {
            "configured"
        } else {
            "not configured"
        }
    };
    let vision = if c.vision_provider == "off" {
        "off".into()
    } else {
        format!(
            "{} — {}",
            status(r.vision.configured),
            provider_label(&c.vision_provider, false)
        )
    };
    format!(
        "Configuration (live checks not included)\nAI: {} — {}\nSTT: {} — {}\nVision: {vision}",
        status(r.ai.configured),
        provider_label(&c.ai_provider, false),
        status(r.stt.configured),
        speech_label(c, false)
    )
}

/// P1.1 — build a REDACTED plain-text diagnostics report for the clipboard.
/// Carries subsystem status + NEUTRAL details only: never a bearer / API key /
/// transcript / profile text / screenshot, and the host of any base_url is
/// masked (IPv4, IPv6 AND DNS). Safe to paste into a support thread.
pub(crate) fn build_diag_report(cfg: &overlay_backend::config::SharedConfig) -> String {
    let c = cfg.read();
    let r = c.readiness();
    let dev = |d: &str| {
        if d.is_empty() {
            "default".to_string()
        } else {
            d.to_string()
        }
    };
    let (hk_level, hk_registered, hk_failed) = hotkey_diag_row();
    let hk_line = if hk_level == 0 {
        format!("ok ({hk_registered})")
    } else if !hk_failed.is_empty() {
        format!("CONFLICT: {hk_failed} (ok: {hk_registered})")
    } else {
        "unavailable".to_string()
    };
    // I1 — report the EFFECTIVE stealth state (the bar's verified WDA apply +
    // readback; per-window failures are logged, not aggregated), keeping the
    // intent visible when it is on but NOT verified, so a support thread can
    // tell "disabled" from "enabled but failing".
    let stealth_line = if global_stealth_effective() {
        "on (verified)".to_string()
    } else if r.stealth_on {
        "off (enabled, NOT verified)".to_string()
    } else {
        "off".to_string()
    };
    let report = format!(
        "suflyor diagnostics (v{})\n\
         {}\n\
         Microphone: {}\n\
         System audio: {}\n\
         Hotkeys: {}\n\
         Stealth: {}\n\
         System: {} {} · GPU: {}\n",
        env!("CARGO_PKG_VERSION"),
        configured_services(&c, &r),
        dev(&r.mic.detail),
        dev(&r.sys.detail),
        hk_line,
        stealth_line,
        std::env::consts::OS,
        std::env::consts::ARCH,
        GPU_CACHE.get().map(String::as_str).unwrap_or("unknown"),
    );
    // Mask the user-home (→ %USERPROFILE%) so a local model path can't leak the
    // OS username; then the host of any base_url (IPv4 / IPv6 / DNS) keeping
    // scheme/port/path; redact_ipv4 is a backstop for any bare IPv4 that wasn't
    // part of a URL; and redact_secrets masks credential patterns.
    redact_secrets(&redact_ipv4(&redact_urls(&redact_user_home(&report))))
}

#[derive(PartialEq, Eq)]
struct CheckedServices {
    ai: overlay_backend::ai::AiEndpoint,
    stt: overlay_backend::config::SttBackendCfg,
    vision: Option<overlay_backend::ai::AiEndpoint>,
    vision_off: bool,
    ru: bool,
}

impl CheckedServices {
    fn current(c: &Config) -> Self {
        Self {
            ai: c.ai_endpoint(false),
            stt: c.stt_backend(),
            vision: c
                .readiness()
                .vision
                .configured
                .then(|| c.vision_endpoint())
                .flatten(),
            vision_off: c.vision_provider == "off",
            ru: c.ui_is_ru(),
        }
    }
}

fn connection_error(ru: bool, chain: &str) -> String {
    if overlay_backend::deep_lock::is_blocked_error(chain) {
        overlay_backend::deep_lock::blocked_notice(ru)
    } else if ru {
        "Не удалось проверить подключение"
    } else {
        "Could not verify the connection"
    }
    .to_string()
}

fn finish_database_action(done: slint::Weak<SettingsWindow>, message: String) {
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(w) = done.upgrade() {
            w.set_db_repair_status(SharedString::from(message));
            // Refresh the bounded lists after every maintenance outcome.
            super::settings_memory::reload_memory(&w);
        }
    });
}

pub(crate) fn wire_diagnostics(win: &SettingsWindow, cfg: &overlay_backend::config::SharedConfig) {
    // P1.1 — "Copy report": redacted diagnostics → clipboard with a brief
    // "copied" confirmation. build_diag_report masks the LAN bridge IP and
    // carries no bearer / API key / transcript / profile text.
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_diagnostics_copy_report_clicked(move || {
            let Some(w) = weak.upgrade() else { return };
            let report = build_diag_report(&cfg_c);
            match slint_replay::native::clipboard::set_text(&report) {
                Ok(()) => {
                    w.set_diag_copied(true);
                    let wk = w.as_weak();
                    Timer::single_shot(Duration::from_millis(1800), move || {
                        if let Some(w) = wk.upgrade() {
                            w.set_diag_copied(false);
                        }
                    });
                }
                Err(e) => eprintln!("[overlay-host] diag report copy failed: {e}"),
            }
        });
    }

    // DB maintenance: back up + NON-DESTRUCTIVE repair (integrity_check → checkpoint
    // / reindex / FTS-rebuild / vacuum → re-check) on a WORKER THREAD (VACUUM etc.
    // block — keep them off the event loop). Never deletes user rows; the backup
    // path is reported so the tester can find it.
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_db_repair_clicked(move || {
            let ru = cfg_c.read().ui_is_ru();
            let Some(w) = weak.upgrade() else { return };
            w.set_db_repair_status(SharedString::from(if ru { "Проверка базы…" } else { "Checking database…" }));
            let done = w.as_weak();
            std::thread::spawn(move || {
                let msg =
                    match overlay_backend::persistence::maintenance::diagnose_and_repair_default() {
                        Ok(h) => {
                            let backup = h
                                .backup_path
                                .map_or_else(|| "—".to_string(), |p| redact_user_home(&p));
                            if h.healthy {
                                if ru { format!("База в порядке. Резервная копия: {backup}") } else { format!("Database healthy. Backup: {backup}") }
                            } else {
                                if ru { format!("Остались проблемы ({}). Данные не удалялись; резервная копия: {backup}",
                                    h.issues.len()
                                ) } else { format!("Issues remain ({}). No data deleted; backup: {backup}",
                                    h.issues.len()
                                ) }
                            }
                        }
                        Err(e) => {
                            eprintln!("[overlay-host] database check failed: {e:#}");
                            if ru {
                                "База не проверена: не удалось создать папку резервных копий. Проверьте свободное место на диске и нажмите «Проверить и починить базу» ещё раз."
                            } else {
                                "Database not checked: the backups folder could not be created. Check free disk space, then press Check & repair database again."
                            }
                            .to_string()
                        }
                    };
                finish_database_action(done, msg);
            });
        });
    }

    // DB clears (destructive, but the Slint side requires a 2-tap confirm and the
    // backend backs up the DB FIRST — bailing if the backup fails). Worker thread
    // so a big DELETE never blocks the event loop. Reuses db-repair-status for the
    // result line. Only the memory tables are touched (whitelisted in the backend);
    // sessions/archive are never affected.
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_db_clear_queue_clicked(move || {
            let ru = cfg_c.read().ui_is_ru();
            let Some(w) = weak.upgrade() else { return };
            w.set_db_repair_status(SharedString::from(if ru { "Очистка очереди…" } else { "Clearing suggestions…" }));
            let done = w.as_weak();
            std::thread::spawn(move || {
                let msg =
                    match overlay_backend::persistence::maintenance::clear_memory_candidates_default() {
                        Ok(r) => if ru { format!("Очередь предложений очищена: удалено {}. Резервная копия: {}",
                            r.cleared, redact_user_home(&r.backup_path)
                        ) } else { format!("Suggestions cleared: {} removed. Backup: {}",
                            r.cleared, redact_user_home(&r.backup_path)
                        ) },
                        Err(e) => {
                            eprintln!("[overlay-host] clear suggestions failed: {e:#}");
                            clear_failed_status(ru, CLEAR_QUEUE_BUTTON)
                        }
                    };
                finish_database_action(done, msg);
            });
        });
    }
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        win.on_db_clear_memory_clicked(move || {
            let ru = cfg_c.read().ui_is_ru();
            let Some(w) = weak.upgrade() else { return };
            w.set_db_repair_status(SharedString::from(if ru {
                "Очистка памяти…"
            } else {
                "Clearing memory…"
            }));
            let done = w.as_weak();
            std::thread::spawn(move || {
                let msg =
                    match overlay_backend::persistence::maintenance::clear_memory_items_default() {
                        Ok(r) => {
                            if ru {
                                format!(
                                    "Одобренная память очищена: удалено {}. Резервная копия: {}",
                                    r.cleared,
                                    redact_user_home(&r.backup_path)
                                )
                            } else {
                                format!(
                                    "Approved memory cleared: {} removed. Backup: {}",
                                    r.cleared,
                                    redact_user_home(&r.backup_path)
                                )
                            }
                        }
                        Err(e) => {
                            eprintln!("[overlay-host] clear memory failed: {e:#}");
                            clear_failed_status(ru, CLEAR_MEMORY_BUTTON)
                        }
                    };
                finish_database_action(done, msg);
            });
        });
    }

    // One worker checks the current services and records microphone and system audio.
    {
        let cfg_c = cfg.clone();
        let weak = win.as_weak();
        use std::sync::{
            atomic::{AtomicU64, Ordering},
            Arc,
        };
        let attempts = Arc::new(AtomicU64::new(0));
        win.on_diagnostics_check_all_clicked(move || {
            let Some(w) = weak.upgrade() else { return };
            if w.get_diag_ai_level() == -1
                || w.get_diag_mic_level() == -1
                || w.get_diag_sys_level() == -1
            {
                return;
            }
            #[cfg(target_os = "macos")]
            let Some(sys_check_cancelled) = claim_mac_system_cue_job() else {
                return;
            };
            let attempts = attempts.clone();
            let attempt = attempts.fetch_add(1, Ordering::Relaxed) + 1;
            w.set_diag_ai_level(-1);
            w.set_diag_ai_detail(SharedString::from(""));
            w.set_diag_stt_level(-1);
            w.set_diag_stt_detail(SharedString::from(""));
            w.set_diag_mic_level(-1);
            w.set_diag_sys_level(-1);
            #[cfg(target_os = "macos")]
            w.set_diag_sys_detail(SharedString::from(""));
            w.set_diag_vision_level(-1);
            let (selection, ai_detail, mic_device, sys_device) = {
                let c = cfg_c.read();
                w.set_diag_summary(settings_readiness_summary(&c).into());
                w.set_diag_vision_detail(provider_label(&c.vision_provider, c.ui_is_ru()).into());
                (
                    CheckedServices::current(&c),
                    settings_ai_detail(&c),
                    c.mic_capture_device(),
                    c.system_capture_device(),
                )
            };
            let ui_is_ru = selection.ru;
            let shared = cfg_c.clone();
            let weak_res = w.as_weak();
            std::thread::spawn(move || {
                // 1. AI + STT live pings (async, on a throwaway runtime).
                let (ai_level, ai_msg, stt_level, stt_msg, vis_level, vis_msg): (
                    i32,
                    String,
                    i32,
                    String,
                    i32,
                    String,
                ) = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => {
                        let (al, am): (i32, String) = match rt.block_on(
                            overlay_backend::ai::test_connection_endpoint(selection.ai.clone()),
                        ) {
                            Ok(_) => (
                                0,
                                if ui_is_ru {
                                    "Подключение работает"
                                } else {
                                    "Connection works"
                                }
                                .to_string(),
                            ),
                            Err(e) => (4, connection_error(ui_is_ru, &format!("{e:#}"))),
                        };
                        let (sl, sm): (i32, String) = match rt.block_on(
                            overlay_backend::stt::test_connection_backend(&selection.stt),
                        ) {
                            Ok(_) => (
                                0,
                                if ui_is_ru {
                                    "Подключение работает"
                                } else {
                                    "Connection works"
                                }
                                .to_string(),
                            ),
                            Err(e) => {
                                let missing_key = format!("{e:#}").contains("no Groq API key");
                                let msg = match (missing_key, ui_is_ru) {
                                    (true, true) => "Нет ключа Groq: добавьте его на вкладке STT",
                                    (true, false) => "No Groq key: add it on the STT tab",
                                    (false, true) => "Не удалось проверить подключение",
                                    (false, false) => "Could not verify the connection",
                                };
                                (4, msg.to_string())
                            }
                        };
                        let (vl, vm) = match selection.vision.clone() {
                            None if selection.vision_off => {
                                (3, provider_label("off", ui_is_ru).to_owned())
                            }
                            None => (
                                2,
                                if ui_is_ru {
                                    "Нет настроек"
                                } else {
                                    "Not configured"
                                }
                                .to_owned(),
                            ),
                            Some(ep) => match rt
                                .block_on(overlay_backend::vision::test_connection_endpoint(ep))
                            {
                                Ok(_) => (
                                    0,
                                    if ui_is_ru {
                                        "Подключение работает"
                                    } else {
                                        "Connection works"
                                    }
                                    .to_string(),
                                ),
                                Err(e) => (4, connection_error(ui_is_ru, &format!("{e:#}"))),
                            },
                        };
                        (al, am, sl, sm, vl, vm)
                    }
                    Err(e) => {
                        log::warn!("diagnostics: check runtime failed: {e}");
                        let m = if ui_is_ru {
                            "Проверка не запустилась"
                        } else {
                            "The check could not start"
                        }
                        .to_string();
                        (4, m.clone(), 4, m.clone(), 4, m)
                    }
                };
                let weak_a = weak_res.clone();
                let service_attempts = attempts.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak_a.upgrade() {
                        if service_attempts.load(Ordering::Relaxed) != attempt
                            || w.get_diag_ai_level() != -1
                        {
                            return;
                        }
                        let c = shared.read();
                        if CheckedServices::current(&c) != selection {
                            populate_service_status(&w, &c, &c.readiness());
                            return;
                        }
                        w.set_diag_ai_level(ai_level);
                        // A successful response body can contain a URL or a file path.
                        w.set_diag_ai_detail(SharedString::from(if ai_level == 0 {
                            ai_detail
                        } else {
                            ai_msg
                        }));
                        w.set_diag_stt_level(stt_level);
                        w.set_diag_stt_detail(SharedString::from(stt_msg));
                        w.set_diag_vision_level(vis_level);
                        w.set_diag_vision_detail(SharedString::from(vis_msg));
                    }
                });
                let (mic_level, mic_msg) = check_microphone(
                    mic_device,
                    ui_is_ru,
                    ("Check all", "Проверить всё"),
                    "diagnostics",
                );
                let weak_m = weak_res.clone();
                let mic_attempts = attempts.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak_m.upgrade() {
                        if mic_attempts.load(Ordering::Relaxed) != attempt
                            || w.get_diag_mic_level() != -1
                        {
                            return;
                        }
                        w.set_diag_mic_level(mic_level);
                        w.set_diag_mic_detail(SharedString::from(mic_msg));
                    }
                });
                #[cfg(target_os = "macos")]
                let sys_outcome = run_mac_system_cue(sys_check_cancelled, sys_device);
                #[cfg(not(target_os = "macos"))]
                let (sys_level, sys_msg) = check_system_audio(sys_device, ui_is_ru, "diagnostics");
                let _ = slint::invoke_from_event_loop(move || {
                    #[cfg(target_os = "macos")]
                    let (sys_level, sys_msg) = finish_mac_system_cue_job(sys_outcome, ui_is_ru);
                    if let Some(w) = weak_res.upgrade() {
                        if attempts.load(Ordering::Relaxed) != attempt
                            || w.get_diag_sys_level() != -1
                        {
                            return;
                        }
                        w.set_diag_sys_level(sys_level);
                        w.set_diag_sys_detail(SharedString::from(sys_msg));
                    }
                });
            });
        });
    }

    // F — "Собрать логи": write a REDACTED copy of overlay-host.log (username →
    // %USERPROFILE%, hosts/IPs masked) and reveal it in Explorer, so a tester can
    // attach the log without hunting for the file. Off-thread (the log can be
    // large); the redaction reuses the same passes as "Copy report".
    {
        let weak = win.as_weak();
        let cfg_c = cfg.clone();
        win.on_diagnostics_collect_logs_clicked(move || {
            let Some(w) = weak.upgrade() else { return };
            let weak_done = w.as_weak();
            let ru = cfg_c.read().ui_is_ru();
            std::thread::spawn(move || {
                let msg = match collect_redacted_log() {
                    Ok(out) => {
                        reveal_in_explorer(&out);
                        // Show the FULL path so the tester can find/copy the file
                        // even if the Explorer reveal misses (AppData is hidden +
                        // cluttered, which tripped the v0.24.0 tester).
                        // Mask the username in the shown path (Settings can be
                        // screen-shared); %USERPROFILE% or ~ still resolves if the
                        // tester pastes it into a file manager's address bar.
                        collect_logs_status(ru, Ok(&redact_user_home(&out.display().to_string())))
                    }
                    Err(e) => {
                        eprintln!("[overlay-host] collect logs failed: {e}");
                        collect_logs_status(ru, Err(&e.to_string()))
                    }
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak_done.upgrade() {
                        w.set_diag_logs_path(SharedString::from(msg));
                    }
                });
            });
        });
    }
}

pub(crate) fn mic_open_failed(ru: bool, (en_b, ru_b): (&str, &str)) -> String {
    if ru {
        format!("Не удалось открыть микрофон. Проверьте, что микрофон подключён и доступ к нему разрешён. Выберите его в разделе Настройки > Аудио > Устройство микрофона, затем вернитесь и нажмите «{ru_b}» ещё раз.")
    } else {
        format!("Could not open the microphone. Check that a microphone is connected and access is allowed. Select it in Settings > Audio > Microphone device, then return and press {en_b} again.")
    }
}

/// Clear-button labels as `settings_panel.slint` and `ru.po` show them, `(en, ru)`.
const CLEAR_QUEUE_BUTTON: (&str, &str) =
    ("Clear suggestions queue", "Очистить очередь предложений");
const CLEAR_MEMORY_BUTTON: (&str, &str) = ("Clear approved memory", "Очистить одобренную память");

/// A failed clear: a single DELETE after a mandatory backup, so nothing was removed.
fn clear_failed_status(ru: bool, (en_b, ru_b): (&str, &str)) -> String {
    if ru {
        format!("Очистка отменена, ничего не удалено: не удалось сохранить резервную копию или изменить базу. Проверьте свободное место на диске и нажмите «{ru_b}» ещё раз.")
    } else {
        format!("Clear cancelled, nothing was deleted: the backup or the database could not be written. Check free disk space, then press {en_b} again.")
    }
}

/// Status after "Collect logs": the saved path, or the cause and the button to press again.
fn collect_logs_status(ru: bool, saved: Result<&str, &str>) -> String {
    match (saved, ru) {
        (Ok(path), true) => format!("Лог сохранён: {path}"),
        (Ok(path), false) => format!("Log saved: {path}"),
        (Err(cause), true) => format!(
            "Лог не собран: {cause}. Проверьте свободное место и права на папку и нажмите «Собрать логи» ещё раз."
        ),
        (Err(cause), false) => format!(
            "Log not collected: {cause}. Check free disk space and folder permissions, then press Collect logs again."
        ),
    }
}

/// F — read overlay-host.log, REDACT it (username → %USERPROFILE%, hosts/IPs
/// masked — the same passes "Copy report" uses), and write a support-safe copy
/// to the DESKTOP, returning that path. Saving to the Desktop (not the hidden,
/// cluttered %APPDATA% data dir) is deliberate: the tester must see the file
/// immediately and never hunt for it (live feedback, 2026-06-27). Falls back to
/// the data dir only if the Desktop known-folder can't be resolved. Log sites
/// print presence flags / char-counts (never key values), but the log DOES embed
/// the OS username in file paths, so this masks it before the tester shares it.
fn collect_redacted_log() -> std::io::Result<std::path::PathBuf> {
    let root = overlay_backend::paths::data_root().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "no data root for the log")
    })?;
    let raw = std::fs::read_to_string(root.join("overlay-host.log"))?;
    let redacted = redact_secrets(&redact_user_home(&redact_ipv4(&redact_urls(&raw))));
    let dir = dirs::desktop_dir().unwrap_or(root);
    let out = dir.join("suflyor-log.txt");
    overlay_backend::paths::write_private(&out, redacted.as_bytes())?;
    Ok(out)
}

/// Open Explorer with `path` selected so the tester can grab/attach it directly.
/// `raw_arg` keeps the explicit quotes around the path so `/select` works even
/// when the profile path contains a space (e.g. a username with a space).
fn reveal_in_explorer(path: &std::path::Path) {
    #[cfg(target_os = "linux")]
    if let Some(parent) = path.parent() {
        let _ = slint_replay::native::desktop::open(parent.as_os_str());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn();
    }
}

#[cfg(test)]
mod tests {
    //! Locks the "Copy report" redaction contract (its security boundary, §9 —
    //! Secrets): the LAN bridge IP / any base_url host (IPv4, IPv6, DNS) must be
    //! masked, while ports / paths / non-IP tokens survive so the report stays
    //! useful and safe to paste into a support thread. Pure: no bridge, no UI,
    //! no network.
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_system_cue_is_single_flight_and_cannot_publish_late_success_after_close() {
        let first = claim_mac_system_cue_job();
        assert!(first.is_some());
        assert!(claim_mac_system_cue_job().is_none());
        cancel_mac_system_cue();
        assert!(first.is_some_and(|cancelled| cancelled.load(Ordering::Acquire)));
        assert!(claim_mac_system_cue_job().is_none());
        assert_eq!(
            finish_mac_system_cue_job(Some(Ok(OutputProbe::Confirmed)), false).0,
            3
        );

        assert!(claim_mac_system_cue_job().is_some());
        assert_eq!(
            finish_mac_system_cue_job(Some(Ok(OutputProbe::Confirmed)), false).0,
            0
        );
    }

    #[test]
    fn mic_open_failure_names_settings_and_the_screen_button() {
        for buttons in [
            ("Check all", "Проверить всё"),
            ("Record test", "Записать тест"),
        ] {
            let en = mic_open_failed(false, buttons);
            assert!(en.starts_with("Could not open the microphone."));
            assert!(en.contains("connected and access is allowed"));
            assert!(en.contains("Settings > Audio > Microphone device"));
            assert!(en.ends_with(&format!("return and press {} again.", buttons.0)));
            let ru = mic_open_failed(true, buttons);
            assert!(ru.starts_with("Не удалось открыть микрофон."));
            assert!(ru.contains("подключён и доступ к нему разрешён"));
            assert!(ru.contains("Настройки > Аудио > Устройство микрофона"));
            assert!(ru.ends_with(&format!("вернитесь и нажмите «{}» ещё раз.", buttons.1)));
        }
    }

    #[test]
    fn diagnostics_discard_superseded_speech_and_preserve_the_lock_notice() {
        let mut c = Config::defaults();
        c.ai_provider = "local".into();
        c.vision_provider = "off".into();
        c.stt_provider = "whisper".into();
        let before = CheckedServices::current(&c);
        c.stt_provider = "gigaam".into();
        assert!(before != CheckedServices::current(&c));
        assert!(settings_readiness_summary(&c).contains("GigaAM"));
        for ru in [false, true] {
            assert_eq!(
                connection_error(ru, overlay_backend::deep_lock::BLOCKED_ERROR),
                overlay_backend::deep_lock::blocked_notice(ru)
            );
            assert!(!connection_error(ru, "sample transport details").contains("sample"));
        }
    }

    #[test]
    fn report_describes_configuration_without_claiming_a_live_test_or_copying_addresses() {
        let mut c = Config::defaults();
        c.ai_provider = "local".into();
        c.ai_local_base_url = "http://localhost:8080/example".into();
        c.ai_local_model = "demo".into();
        c.stt_provider = "whisper".into();
        c.stt_whisper_url = "http://localhost:8081/speech?sample=hidden".into();
        c.vision_provider = "local".into();
        c.vision_local_base_url = "http://localhost:8082/image?sample=hidden".into();
        c.vision_local_model = "vision-demo".into();
        let report = configured_services(&c, &c.readiness());
        assert!(report.contains("AI: configured — local model"));
        assert!(report.contains("STT: configured — Whisper"));
        assert!(report.contains("Vision: configured — local model"));
        for excluded in ["ready", "localhost", "hidden", "/speech", "vision-demo"] {
            assert!(!report.contains(excluded));
        }
        c.stt_whisper_url.clear();
        c.vision_provider = "off".into();
        let report = configured_services(&c, &c.readiness());
        assert!(report.contains("STT: not configured"));
        assert!(report.contains("Vision: off"));
    }

    #[test]
    fn stt_readiness_detail_masks_home_and_keeps_model_folder() {
        let mut c = overlay_backend::config::Config::defaults();
        c.stt_provider = "gigaam".into();
        for (home, suffix) in [
            (r"C:\Users\alice", r"\suflyor-local-ai\gigaam-v3"),
            ("/Users/alice", "/suflyor-local-ai/gigaam-v3"),
            ("/home/alice", "/suflyor-local-ai/gigaam-v3"),
        ] {
            c.stt_gigaam_dir = format!("{home}{suffix}");
            assert_eq!(
                redact_home_all_forms(&c.readiness().stt.detail, home),
                format!("gigaam · {HOME_PLACEHOLDER}{suffix}")
            );
        }
    }

    #[test]
    fn settings_summary_uses_plain_localized_roles() {
        let mut c = overlay_backend::config::Config::defaults();
        c.ai_provider = "local".into();
        c.stt_provider = "cloud".into();
        c.ui_language = "en".into();
        assert_eq!(
            settings_readiness_summary(&c),
            "Answers: local model · Speech: Groq"
        );
        c.ui_language = "ru".into();
        assert_eq!(
            settings_readiness_summary(&c),
            "Ответы: локальная модель · Речь: Groq"
        );
    }

    #[test]
    fn settings_ai_detail_hides_url_paths_credentials_and_model_files() {
        let mut c = overlay_backend::config::Config::defaults();
        c.ai_provider = "local".into();
        c.ai_local_base_url =
            "http://user:secret@localhost:8080/private/v1?key=secret#fragment".into();
        c.ai_local_model = r"C:\models\gemma-4-12b-it.gguf".into();
        assert_eq!(settings_ai_detail(&c), "localhost:8080 · Gemma 12B");
        c.ai_local_base_url = "https://[::1]/v1".into();
        assert_eq!(settings_ai_detail(&c), "[::1]:443 · Gemma 12B");
        c.ai_local_model = "Qwen3-4B".into();
        assert_eq!(settings_ai_detail(&c), "[::1]:443 · Qwen3-4B");
        c.ui_language = "en".into();
        c.ai_local_model = "custom-12b.gguf".into();
        assert_eq!(settings_ai_detail(&c), "[::1]:443 · Custom local model");
    }

    #[test]
    fn p100_is_named_in_the_settings_summary_and_detail() {
        let mut c = overlay_backend::config::Config::defaults();
        c.ui_language = "en".into();
        c.stt_provider = "cloud".into();
        c.set_p100_route(
            overlay_backend::config::P100_RELEASE_BASE_URL,
            "qwen-p100",
            "scoped-p100-token",
        );
        assert_eq!(
            settings_readiness_summary(&c),
            "Answers: Ninitux AI · Speech: Groq"
        );
        // Before live status confirms a model, Ninitux AI never displays a
        // stale saved model name (nor leaks host/token).
        assert_eq!(settings_ai_detail(&c), "Ninitux AI");
        assert!(!settings_ai_detail(&c).contains("qwen-p100"));
        assert!(!settings_ai_detail(&c).contains("ninitux.com"));
        assert!(!settings_ai_detail(&c).contains("scoped-p100-token"));
    }

    // P1.1 — lock the "Copy report" redaction contract (its security boundary):
    // the LAN bridge IP must be masked, while ports / paths / non-IP tokens
    // survive so the report stays useful and safe to paste into a support thread.
    #[test]
    fn redact_ipv4_masks_lan_ip_keeps_port_and_path() {
        assert_eq!(
            redact_ipv4("http://192.168.0.142:18902/v1"),
            "http://<ip>:18902/v1"
        );
        assert_eq!(redact_ipv4("local 127.0.0.1 ok"), "local <ip> ok");
        // No IPv4 → untouched (model id, app version).
        assert_eq!(redact_ipv4("claude-sonnet-4-6"), "claude-sonnet-4-6");
        assert_eq!(
            redact_ipv4("suflyor diagnostics (v1.16.1)"),
            "suflyor diagnostics (v1.16.1)"
        );
    }

    // The copied report is "safe to paste into a support thread", but the host/IP
    // redaction never masked LOCAL FILE PATHS — so the STT model dir (under the
    // user home) leaked the OS username verbatim. Lock that the user-home →
    // %USERPROFILE% masking holds and is path-safe.
    #[test]
    fn clear_failure_names_the_button() {
        assert!(clear_failed_status(false, CLEAR_QUEUE_BUTTON)
            .ends_with("press Clear suggestions queue again."));
        assert!(clear_failed_status(true, CLEAR_MEMORY_BUTTON)
            .ends_with("нажмите «Очистить одобренную память» ещё раз."));
    }

    #[test]
    fn collect_logs_status_follows_ui_language() {
        assert_eq!(
            collect_logs_status(false, Ok("~/Desktop/suflyor-log.txt")),
            "Log saved: ~/Desktop/suflyor-log.txt"
        );
        assert_eq!(collect_logs_status(true, Ok("~/x")), "Лог сохранён: ~/x");
        assert!(collect_logs_status(false, Err("disk full")).ends_with("press Collect logs again."));
        assert!(collect_logs_status(true, Err("disk full"))
            .ends_with("нажмите «Собрать логи» ещё раз."));
    }

    #[test]
    fn redact_user_home_masks_profile_dir_keeps_rest() {
        // Canonical: home is a prefix of the STT model dir.
        assert_eq!(
            redact_home_in(
                "STT: ready — gigaam · C:\\Users\\alice\\suflyor-local-ai\\gigaam-v3",
                "C:\\Users\\alice"
            ),
            format!("STT: ready — gigaam · {HOME_PLACEHOLDER}\\suflyor-local-ai\\gigaam-v3")
        );
        // Case-INSENSITIVE: a user-picked dir can differ in casing from USERPROFILE
        // (drive letter or any segment) — must still be masked, not leaked.
        assert_eq!(
            redact_home_in("models at c:\\users\\Alice\\m", "C:\\Users\\alice"),
            format!("models at {HOME_PLACEHOLDER}\\m")
        );
        // EVERY occurrence is masked (a future line could embed the home twice).
        assert_eq!(
            redact_home_in("C:\\Users\\bob\\a and C:\\Users\\bob\\b", "C:\\Users\\bob"),
            format!("{HOME_PLACEHOLDER}\\a and {HOME_PLACEHOLDER}\\b")
        );
        // A bare / implausibly short home must NOT blanket the whole report.
        assert_eq!(redact_home_in("C:\\x is fine", "C:\\"), "C:\\x is fine");
        // No home occurrence → untouched (model id, version, device name).
        assert_eq!(
            redact_home_in("GPU: NVIDIA GeForce RTX 5060 Ti", "C:\\Users\\bob"),
            "GPU: NVIDIA GeForce RTX 5060 Ti"
        );
    }

    #[test]
    fn redact_user_home_masks_double_backslash_and_forward_slash_forms() {
        // transcribe_rs / GigaAM log model paths via {:?} Debug, which DOUBLES the
        // backslashes; the home (from USERPROFILE) is single-backslash. The export
        // must still mask it — this is the live F leak (28 hits) pinned as a test.
        let home = r"C:\Users\alice";
        let dbl = redact_home_all_forms(
            r#"Loading GigaAM model from "C:\\Users\\alice\\suflyor-local-ai\\m.onnx""#,
            home,
        );
        assert!(!dbl.to_ascii_lowercase().contains("alice"), "leaked: {dbl}");
        assert!(dbl.contains(HOME_PLACEHOLDER));
        // Forward-slash paths (std / cargo) are masked too.
        assert_eq!(
            redact_home_all_forms("cache at C:/Users/alice/.cargo", home),
            format!("cache at {HOME_PLACEHOLDER}/.cargo")
        );
        // Single-backslash still works (no regression).
        assert_eq!(
            redact_home_all_forms("at C:\\Users\\alice\\x", home),
            format!("at {HOME_PLACEHOLDER}\\x")
        );
    }

    #[test]
    fn redact_user_home_masks_posix_mac_home_paths() {
        // POSIX / macOS home paths (/Users/alice) must be masked without leaking username
        let home = "/Users/alice";
        let sample = "STT: ready — gigaam · /Users/alice/suflyor-local-ai/gigaam-v3";
        let redacted = redact_home_all_forms(sample, home);
        assert!(
            !redacted.contains("alice"),
            "leaked OS username: {redacted}"
        );
        assert!(redacted.contains(HOME_PLACEHOLDER));
    }

    #[test]
    fn redact_urls_masks_dns_ipv6_and_ipv4_hosts_keeping_scheme_port_path() {
        // FIX #7 — a DNS bridge host (Tailscale / mDNS / FQDN) must be masked,
        // not echoed verbatim, while scheme + port + path are kept.
        assert_eq!(
            redact_urls("AI: ready — local llama @ http://bridge.tailnet.ts.net:18902/v1"),
            "AI: ready — local llama @ http://***:18902/v1"
        );
        // IPv6 literal host is masked too (redact_ipv4 never matched these).
        assert_eq!(
            redact_urls("STT: http://[2001:db8::1]:9000/v1 ok"),
            "STT: http://***:9000/v1 ok"
        );
        // P0-2: bracketed IPv6 WITHOUT a port must be fully masked (no ':abcd]' leak).
        assert_eq!(
            redact_urls("vision @ http://[fd00::abcd]/v1"),
            "vision @ http://***/v1"
        );
        // Plain IPv4 in a URL — host blanked, port/path kept.
        assert_eq!(
            redact_urls("http://192.168.0.142:18902/v1"),
            "http://***:18902/v1"
        );
        // https + a DNS host appearing BEFORE an http URL: the earliest match
        // must be masked first so the leading text can't echo it verbatim.
        assert_eq!(
            redact_urls("a https://api.example.com/v1 b http://10.0.0.5:1234/v1 c"),
            "a https://***/v1 b http://***:1234/v1 c"
        );
        // No URL → untouched.
        assert_eq!(redact_urls("Hotkeys: ok (F9, F4)"), "Hotkeys: ok (F9, F4)");
    }

    #[test]
    fn redact_urls_masks_each_of_two_urls_joined_by_punctuation() {
        assert_eq!(
            redact_urls("http://first.internal/v1,http://user:secret@second.internal:8080/v1 ok"),
            "http://***/v1,http://***:8080/v1 ok"
        );
        assert_eq!(
            redact_urls("a=HTTPS://one.internal/v1;Http://10.0.0.5:1234/v1"),
            "a=HTTPS://***/v1;Http://***:1234/v1"
        );
        // Cut inside the authority: a password must not be read as a port.
        assert_eq!(
            redact_urls("http://alice:1234http://second.internal/v1"),
            "http://***http://***/v1"
        );
        assert_eq!(
            redact_urls("http://first.internal:8080,http://user:secret@second.internal/v1"),
            "http://***http://***/v1"
        );
        // A URL inside a query stays hidden together with the query.
        assert_eq!(
            redact_urls("http://a.internal/cb?next=http://b.internal/token"),
            "http://***/cb?***"
        );
    }

    #[test]
    fn redact_urls_masks_uppercase_and_mixed_case_schemes() {
        assert_eq!(
            redact_urls("AI: ready — HTTP://user:secret@192.168.0.142:18902/v1"),
            "AI: ready — HTTP://***:18902/v1"
        );
        assert_eq!(
            redact_urls("STT: Https://admin:pass@bridge.tailnet.ts.net/v1 ok"),
            "STT: Https://***/v1 ok"
        );
    }

    #[test]
    fn redact_urls_masks_dns_host_in_a_report_shaped_string() {
        // FIX #7 — `build_diag_report` composes its lines from readiness()
        // details that embed the raw resolved base_url, then applies this
        // redact_urls pass before the clipboard copy. Asserting the pass on a
        // string shaped like that report keeps the test hermetic (the real
        // `build_diag_report` reads a SharedConfig, which loads live secrets).
        let report = "suflyor diagnostics (v1.16.1)\n\
             AI: ready — local · http://bridge.tailnet.ts.net:18902/v1 · my-local-gemma\n\
             STT: ready — groq cloud\n\
             Hotkeys: ok (F9, F4)\n";
        let masked = redact_urls(report);
        assert!(
            !masked.contains("bridge.tailnet.ts.net"),
            "FIX #7: DNS base_url host leaked into copied report:\n{masked}"
        );
        assert!(
            masked.contains("http://***:18902/v1"),
            "masked URL should keep scheme/port/path:\n{masked}"
        );
        // Non-URL lines are untouched.
        assert!(masked.contains("suflyor diagnostics (v1.16.1)"));
        assert!(masked.contains("STT: ready — groq cloud"));
    }

    #[test]
    fn redact_secrets_masks_bearer_gsk_and_sk_tokens() {
        let sample = "Auth: Bearer secret_token_123\n\
                      Groq: gsk_secret_key_456\n\
                      OpenAI: sk-proj-secret_key_789\n\
                      Normal word: desk-1 task-2\n";
        let redacted = redact_secrets(sample);
        assert!(
            !redacted.contains("secret_token_123"),
            "leaked bearer token: {redacted}"
        );
        assert!(
            !redacted.contains("secret_key_456"),
            "leaked gsk key: {redacted}"
        );
        assert!(
            !redacted.contains("secret_key_789"),
            "leaked sk key: {redacted}"
        );
        assert!(redacted.contains("Bearer <redacted>"));
        assert!(redacted.contains("gsk_<redacted>"));
        assert!(redacted.contains("sk-<redacted>"));
        assert!(redacted.contains("desk-1 task-2"));
    }

    // The cases below leaked through the case-sensitive, single-space `Bearer ` matcher.
    #[test]
    fn redact_secrets_masks_bearer_in_any_ascii_case() {
        for scheme in ["bearer", "BEARER", "bEaReR"] {
            let redacted = redact_secrets(&format!("Authorization: {scheme} secret_token_123\n"));
            assert!(
                !redacted.contains("secret_token_123"),
                "leaked for {scheme}: {redacted}"
            );
        }
    }

    #[test]
    fn redact_secrets_masks_bearer_after_any_delimiter_run() {
        for sample in [
            "Bearer  secret_token_123",
            "Bearer\tsecret_token_123",
            "Bearer: secret_token_123",
            "Bearer=secret_token_123",
            "bearer:\"secret_token_123\"",
            "\"bearer\": \"secret_token_123\"",
        ] {
            let redacted = redact_secrets(sample);
            assert!(
                !redacted.contains("secret_token_123"),
                "leaked from {sample:?}: {redacted}"
            );
        }
    }

    #[test]
    fn redact_secrets_stops_bearer_token_at_a_quote() {
        let json = "{\"authorization\":\"bearer secret_token_123\",\"n\":1}";
        assert_eq!(
            redact_secrets(json),
            "{\"authorization\":\"Bearer <redacted>\",\"n\":1}"
        );
    }

    #[test]
    fn redact_secrets_masks_x_api_key_header_value() {
        for sample in ["x-api-key: secret_value_123", "X-API-Key:secret_value_123"] {
            let redacted = redact_secrets(sample);
            assert!(
                !redacted.contains("secret_value_123"),
                "leaked from {sample:?}: {redacted}"
            );
        }
    }

    #[test]
    fn redact_secrets_masks_api_key_variants() {
        for sample in [
            "api_key: secret_value_123",
            "api_key=secret_value_123",
            "api-key: secret_value_123",
            "apikey: secret_value_123",
            "\"api_key\": \"secret_value_123\"",
        ] {
            let redacted = redact_secrets(sample);
            assert!(
                !redacted.contains("secret_value_123"),
                "leaked from {sample:?}: {redacted}"
            );
        }
    }

    #[test]
    fn redact_secrets_masks_config_labels_and_hugging_face_tokens() {
        for (sample, mask) in [
            ("groq_api_key: secret_value_123", "groq_api_key: <redacted>"),
            (
                "\"groq_api_key\": \"secret_value_123\"",
                "groq_api_key: <redacted>",
            ),
            ("password: secret_value_123", "password: <redacted>"),
            ("token hf_secret_value_123 end", "hf_<redacted>"),
        ] {
            let redacted = redact_secrets(sample);
            assert!(
                !redacted.contains("secret_value_123"),
                "leaked from {sample:?}: {redacted}"
            );
            assert!(
                redacted.contains(mask),
                "missing mask in {sample:?}: {redacted}"
            );
        }
        // The prefix needs a word boundary, so identifiers stay readable.
        assert_eq!(redact_secrets("graph_hf_cache"), "graph_hf_cache");
    }

    #[test]
    fn redact_secrets_masks_prefixed_config_assignments_in_exports() {
        for label in [
            "hermes_api_key",
            "hermes_bridge_token",
            "stt_whisper_bearer",
            "ai_local_bearer",
            "ai_bearer",
            "vision_bearer",
            "vision_local_bearer",
        ] {
            for field in [
                format!("{label}: synthetic_value_123"),
                format!("{label} = synthetic_value_123"),
                format!("\"{label}\": \"synthetic_value_123\""),
                format!("'{label}'\t=\t'synthetic_value_123'"),
                format!("{}: synthetic_value_123", label.to_ascii_uppercase()),
            ] {
                let sample = format!("diagnostic {field} status=visible");
                let masked = redact_secrets(&sample);
                assert!(!masked.contains("synthetic_value_123"), "{sample:?}");
                assert!(masked.contains(&format!("{label}: <redacted>")));
                assert!(masked.starts_with("diagnostic "));
                assert!(masked.ends_with(" status=visible"));
            }
        }
    }

    #[test]
    fn redact_secrets_keeps_config_statuses_and_identifier_boundaries() {
        for label in [
            "hermes_api_key",
            "hermes_bridge_token",
            "stt_whisper_bearer",
            "ai_local_bearer",
            "ai_bearer",
            "vision_bearer",
            "vision_local_bearer",
        ] {
            for sample in [
                format!("[overlay-host] {label} save failed: timeout"),
                format!("{label}_status=missing"),
                format!("previous_{label}=missing"),
                format!("{label}=\"\" status=visible"),
                format!("{label}:\nstatus=visible"),
            ] {
                assert_eq!(redact_secrets(&sample), sample);
            }
        }
    }

    #[test]
    fn redact_secrets_preserves_legacy_whitespace_only_secret_values() {
        for (label, mask) in [
            ("password", "password: <redacted>"),
            ("api_key", "api_key: <redacted>"),
            ("groq_api_key", "groq_api_key: <redacted>"),
            ("Bearer", "Bearer <redacted>"),
        ] {
            let sample = format!("{label} synthetic_value_123 status=visible");
            assert_eq!(redact_secrets(&sample), format!("{mask} status=visible"));
        }
    }

    #[test]
    fn redact_secrets_masks_xai_and_nvapi_keys() {
        let redacted = redact_secrets("xai-secret_key_123 nvapi-secret_key_456 maxai-1");
        assert!(
            !redacted.contains("secret_key_123"),
            "leaked xai key: {redacted}"
        );
        assert!(
            !redacted.contains("secret_key_456"),
            "leaked nvapi key: {redacted}"
        );
        assert!(
            redacted.contains("maxai-1"),
            "over-redacted a plain word: {redacted}"
        );
    }

    #[test]
    fn redact_secrets_is_utf8_safe_next_to_a_match() {
        let redacted = redact_secrets("aпривет bearer secret_token_123 конец");
        assert_eq!(redacted, "aпривет Bearer <redacted> конец");
    }

    // Guards the other direction: a label inside an identifier, or with no value, is log text.
    #[test]
    fn redact_secrets_leaves_bearer_without_a_value_alone() {
        for sample in [
            "[overlay-host] ai_bearer save failed: timeout",
            "stt_whisper_bearer saved",
            "token type: bearer",
            "bearer\nnext line",
            "Bearer \nnext line",
            "x-api-key=\"\" status=ok",
            "Bearer \"\" next",
        ] {
            assert_eq!(redact_secrets(sample), sample);
        }
    }

    #[test]
    fn is_ipv4_accepts_valid_rejects_ports_and_versions() {
        assert!(is_ipv4("10.0.0.1"));
        assert!(is_ipv4("255.255.255.255"));
        assert!(!is_ipv4("18902")); // a bare port
        assert!(!is_ipv4("1.16.1")); // 3 octets (a version)
        assert!(!is_ipv4("1.2.3.4.5")); // 5 octets
        assert!(!is_ipv4("256.1.1.1")); // octet > 255
        assert!(!is_ipv4("")); // empty
    }
}
