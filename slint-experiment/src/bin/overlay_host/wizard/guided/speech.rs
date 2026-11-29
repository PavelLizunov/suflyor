//! Guided-setup speech and output verification.
//!
//! This module answers one question for the setup agent: can this computer
//! carry system audio to the selected output, hear the user, and recognize a
//! known phrase with the app's real speech recognizer?
//!
//! ## Public API
//!
//! - [`button`] / [`phrase`] / [`prompt`] — the exact localized instruction the
//!   screen shows BEFORE the user presses the record button.
//! - [`verify`] — one blocking call for a worker thread. `Ok(transcript)` means
//!   the output probe passed, speech was captured, and the selected speech
//!   recognizer returned at least two of the expected keywords. `Err(message)`
//!   is a ready, localized, path-free sentence for the setup screen.
//!
//! ## Progress
//!
//! [`verify`] reports [`Progress`] through the same type the wizard's model
//! flow already uses. `Progress::Step` values are fixed English labels (no
//! device names, paths or user text) and `Progress::Bytes` is forwarded
//! unchanged from the optional GigaAM download. The UI localizes the labels.
//! The exact `Step` values are:
//!
//! - `Speak the verification phrase now`
//! - `Recognizing the verification phrase`
//! - `Downloading the Russian speech model`
//! - `Loading the Russian speech model`
//! - `Checking the selected output device`
//!
//! ## One recording
//!
//! The microphone is recorded once. That single PCM buffer is measured for a
//! speech-level signal and then handed to the real recognizer, so the check
//! cannot pass on a recording the app could not transcribe.
//!
//! ## Russian fallback
//!
//! The selected recognizer is always tried first. When it is not configured at
//! all (no Groq key, no GigaAM model files, no local-server URL) and the check
//! is in Russian, a GigaAM model is installed with the existing STT-only
//! [`InstallOptions`], the SAME recording is transcribed with it, and the
//! provider is saved only after the phrase verifies. A configured recognizer
//! that fails while a complete GigaAM model is already installed falls back to
//! that local model without downloading anything. English never installs or
//! selects the Russian-only model.
//!
//! ## Configuration safety
//!
//! Devices and speech settings are read once into a snapshot. The config lock
//! is never held while recording, transcribing or downloading, and the result
//! is not saved when the user changed those settings during the check or the
//! deep lock is active. On success the check saves the devices it actually
//! recorded and probed, so a stale saved device is replaced by the working
//! default instead of breaking the next session.
//!
//! ## System audio
//!
//! On Windows the check plays a fixed two-tone pattern on the selected output
//! and detects that exact ordered pattern in the same endpoint's loopback
//! audio (see [`overlay_backend::audio::verify_output_device`]). A level check
//! alone is never used: room noise or another app's audio cannot pass it. The
//! non-Windows audio seams expose no loopback probe, so the fallback branch in
//! this module keeps the existing cue-plus-level check for those targets.

use crate::try_acquire_mic;
use overlay_backend::{
    audio,
    config::{self, Config, SharedConfig, SttBackendCfg},
    deep_lock,
    local_ai::{self, InstallOptions},
    stt,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub use overlay_backend::local_ai::Progress;

/// How long the microphone stays open for the fixed phrase.
const RECORD_MS: u64 = 5_000;
/// Below this level the recording is not treated as speech (matches the
/// wizard's own mic check and the diagnostics speech threshold).
const MIN_SPEECH_DBFS: f64 = -45.0;
/// Keywords that must appear in the transcript, whichever two of three match.
const KEYWORDS_RU: [&str; 3] = ["зелен", "долин", "голос"];
const KEYWORDS_EN: [&str; 3] = ["green", "valley", "voice"];
const MATCHED_KEYWORDS: usize = 2;
const MAX_SHOWN_CHARS: usize = 120;

/// The exact phrase the user is asked to say.
#[must_use]
#[allow(dead_code, reason = "kept for the setup screen and keyword tests")]
pub fn phrase(ru: bool) -> &'static str {
    if ru {
        "Зелёная долина слышит мой голос"
    } else {
        "The green valley hears my voice"
    }
}

/// The complete instruction shown before the record button is pressed.
#[must_use]
pub fn prompt(ru: bool) -> &'static str {
    if ru {
        "Нажмите «Записать проверочную фразу» и произнесите: «Зелёная долина слышит мой голос»."
    } else {
        "Press \"Record the verification phrase\" and say: \"The green valley hears my voice\"."
    }
}

/// Verify output audio, microphone capture and real speech recognition.
///
/// Blocking; call it from a worker thread. Returns the recognized phrase on
/// success and a localized, actionable sentence on failure. Honours `cancel`
/// between phases, the single-microphone guard, the saved device selection
/// (falling back to a working default), the selected recognizer first, and the
/// deep lock for any install or settings write.
pub fn verify(
    cfg: &SharedConfig,
    state: &slint_replay::app_state::SharedState,
    cancel: &AtomicBool,
    ru: bool,
    progress: &dyn Fn(Progress),
) -> Result<String, String> {
    let snapshot = Snapshot::read(cfg);
    let language = if ru { "ru" } else { "en" };
    if cancel.load(Ordering::Acquire) {
        return Err(cancelled(ru));
    }

    let (mic, system) = working_devices(&snapshot);

    progress(Progress::Step(
        "Speak the verification phrase now".to_string(),
    ));
    let guard = match try_acquire_mic() {
        Some(guard) => guard,
        None => return Err(microphone_busy(ru)),
    };
    let captured = audio::record_mic_blocking(RECORD_MS, mic.clone());
    drop(guard);
    if cancel.load(Ordering::Acquire) {
        return Err(cancelled(ru));
    }
    let pcm = match captured {
        Ok(pcm) => pcm,
        Err(_) => {
            // Device errors can name the user's hardware; the log stays generic.
            log::warn!("guided speech: microphone capture failed");
            return Err(no_audio(ru));
        }
    };
    if pcm.is_empty() {
        return Err(no_audio(ru));
    }
    let level = audio::rms_dbfs(&pcm);
    if level < MIN_SPEECH_DBFS {
        return Err(too_quiet(ru, level));
    }

    // The output probe plays sound, so it runs only after the microphone is
    // closed: the tones can never bleed into the recorded phrase.
    check_output(&system, cancel, ru, progress)?;
    if cancel.load(Ordering::Acquire) {
        return Err(cancelled(ru));
    }

    progress(Progress::Step(
        "Recognizing the verification phrase".to_string(),
    ));
    let chosen = if backend_available(&snapshot.backend) {
        transcribe(&snapshot.backend, &pcm, language, ru).ok()
    } else { None };
    if cancel.load(Ordering::Acquire) { return Err(cancelled(ru)); }
    if let Some(words) = chosen {
        let verified=verified_or_retry(&words,ru)?;
        save_verified(cfg,&snapshot,&mic,&system,None,false,cancel,ru)?;
        return Ok(verified);
    }
    if cfg.read().deep_lock || deep_lock::deep_lock_active() {return Err(deep_lock::lifecycle_guard_notice(ru).into());}
    let (busy, lifecycle) = {
        let app = state.lock().unwrap_or_else(|err|err.into_inner());
        (app.local_ai_busy.clone(),app.local_ai_lock.clone())
    };
    let _busy=slint_replay::app_state::LocalAiBusyGuard::try_acquire(busy).ok_or_else(|| model_install_failed(ru))?;
    let _lifecycle=local_ai::blocking_acquire_lifecycle(&lifecycle).ok_or_else(|| model_install_failed(ru))?;
    if cancel.load(Ordering::Acquire) || changed_settings(&cfg.read(), &snapshot) { return Err(settings_changed(ru)); }
    if ru {
        let (verified,dir)=repair_russian_speech(cfg,&snapshot,&pcm,ru,progress,cancel)?;
        save_verified(cfg,&snapshot,&mic,&system,Some(&dir),false,cancel,ru)?;
        return Ok(verified);
    }
    // Keep Whisper and its process handles only once it recognized the same recording.
    progress(Progress::Step("Preparing local English speech recognition".into()));
    let options=InstallOptions{skip_llama:true,skip_gigaam:true,force_cpu:true,..Default::default()};
    let installed=local_ai::install(&options,cancel,progress).map_err(|_|model_install_failed(ru))?;
    let whisper=SttBackendCfg::Whisper{base_url:local_ai::WHISPER_BASE_URL.into(), bearer:String::new(), model:local_ai::WHISPER_MODEL_ID.into()};
    let outcome=(|| {
        if cancel.load(Ordering::Acquire) {return Err(cancelled(ru));}
        let words=transcribe(&whisper,&pcm,language,ru)?;
        let verified=verified_or_retry(&words,ru)?;
        save_verified(cfg,&snapshot,&mic,&system,None,true,cancel,ru)?;
        Ok(verified)
    })();
    if outcome.is_err() {local_ai::terminate_servers(installed.servers);}
    else {state.lock().unwrap_or_else(|err|err.into_inner()).local_ai_servers.extend(installed.servers);}
    outcome
}

/// Values read once so a long recording or download never holds the lock.
struct Snapshot {
    mic: Option<String>,
    system: Option<String>,
    provider: String,
    gigaam_dir: String,
    language: Option<String>,
    backend: SttBackendCfg,
}

impl Snapshot {
    fn read(cfg: &SharedConfig) -> Self {
        let current = cfg.read();
        Self {
            mic: current.mic_device.clone(),
            system: current.system_audio_device.clone(),
            provider: current.stt_provider.clone(),
            gigaam_dir: current.stt_gigaam_dir.clone(),
            language: current.stt_language.clone(),
            backend: current.stt_backend(),
        }
    }
}

/// Keep a saved device only while it is still enumerated; otherwise fall back
/// to the default endpoint, which is the device the app would actually open.
fn working_devices(snapshot: &Snapshot) -> (Option<String>, Option<String>) {
    let selected = |wanted: &Option<String>, known: &[String]| -> Option<String> {
        wanted
            .clone()
            .filter(|name| !name.trim().is_empty())
            .filter(|name| known.iter().any(|device| device == name))
    };
    match audio::list_devices() {
        Ok(list) => (
            selected(&snapshot.mic, &list.inputs),
            snapshot
                .system
                .clone()
                .filter(|name| !name.trim().is_empty())
                .filter(|name| {
                    list.outputs.iter().any(|device| device == name)
                        || list.inputs.iter().any(|device| device == name)
                }),
        ),
        // Enumeration itself failed; try the saved names and let the opener
        // decide. An empty name already means "default endpoint".
        Err(_) => (snapshot.mic.clone(), snapshot.system.clone()),
    }
}

/// Confirm the selected output carries audio. Runs after the microphone has
/// been closed, so the probe can never bleed into the recorded phrase.
fn check_output(
    device: &Option<String>,
    cancel: &AtomicBool,
    ru: bool,
    progress: &dyn Fn(Progress),
) -> Result<(), String> {
    progress(Progress::Step(
        "Checking the selected output device".to_string(),
    ));
    if cancel.load(Ordering::Acquire) {
        return Err(cancelled(ru));
    }
    #[cfg(windows)]
    {
        match audio::verify_output_device(device.clone()) {
            Ok(audio::OutputProbe::Confirmed) => {}
            Ok(audio::OutputProbe::NoAudio) => return Err(output_silent(ru)),
            Ok(audio::OutputProbe::NotDetected) => return Err(output_not_detected(ru)),
            Err(error) => {
                log::warn!("guided speech: output probe could not run: {error}");
                return Err(output_unavailable(ru));
            }
        }
    }
    #[cfg(not(windows))]
    {
        // No loopback output probe in these seams. Keep the old cue-plus-level
        // check so the module still compiles and reports honestly.
        match audio::play_tone_and_capture(device.clone()) {
            Ok(samples) if audio::rms_dbfs(&samples) > -60.0 => {}
            Ok(_) => return Err(output_silent(ru)),
            Err(error) => {
                log::warn!("guided speech: output probe could not run: {error}");
                return Err(output_unavailable(ru));
            }
        }
    }
    if cancel.load(Ordering::Acquire) {
        return Err(cancelled(ru));
    }
    Ok(())
}

/// True when the configured recognizer has what it needs to run at all.
/// A configured-but-broken backend is tried and reported, never replaced.
fn backend_available(backend: &SttBackendCfg) -> bool {
    match backend {
        SttBackendCfg::Cloud { api_key, .. } => !api_key.trim().is_empty(),
        SttBackendCfg::Whisper { base_url, .. } => !base_url.trim().is_empty(),
        SttBackendCfg::Gigaam { model_dir } => {
            !model_dir.trim().is_empty() && local_ai::gigaam_model_present(Path::new(model_dir))
        }
    }
}

/// Use the installed GigaAM (or install it with STT-only options) to
/// transcribe the SAME recording. Returns the verified phrase and the folder
/// to select; the caller saves it only after the phrase verifies.
fn repair_russian_speech(
    cfg: &SharedConfig,
    snapshot: &Snapshot,
    pcm: &[i16],
    ru: bool,
    progress: &dyn Fn(Progress),
    cancel: &AtomicBool,
) -> Result<(String, String), String> {
    let dir = match installed_gigaam_dir(&snapshot.gigaam_dir) {
        Some(dir) => dir,
        None => {
            let locked = {
                let current = cfg.read();
                current.deep_lock || deep_lock::deep_lock_active()
            };
            if locked {
                return Err(deep_lock::lifecycle_guard_notice(ru).to_string());
            }
            progress(Progress::Step(
                "Downloading the Russian speech model".to_string(),
            ));
            let options = InstallOptions {
                skip_llama: true,
                skip_whisper: true,
                ..Default::default()
            };
            let installed = local_ai::install(&options, cancel, progress);
            if cancel.load(Ordering::Acquire) {
                return Err(cancelled(ru));
            }
            let result = match installed {
                Ok(result) => result,
                Err(_) => {
                    log::warn!("guided speech: Russian speech model install failed");
                    return Err(model_install_failed(ru));
                }
            };
            if result.stt_gigaam_dir.trim().is_empty() {
                log::warn!("guided speech: Russian speech model install produced no model");
                return Err(model_install_failed(ru));
            }
            PathBuf::from(&result.stt_gigaam_dir)
        }
    };
    if cancel.load(Ordering::Acquire) {
        return Err(cancelled(ru));
    }
    progress(Progress::Step(
        "Loading the Russian speech model".to_string(),
    ));
    let dir = dir.to_string_lossy().into_owned();
    let backend = SttBackendCfg::Gigaam {
        model_dir: dir.clone(),
    };
    let transcript = transcribe(&backend, pcm, "ru", ru)?;
    let verified = matched_phrase(&transcript, ru).ok_or_else(|| retry_phrase(ru, &transcript))?;
    Ok((verified, dir))
}

/// The saved GigaAM folder when complete, else the managed install folder.
fn installed_gigaam_dir(saved: &str) -> Option<PathBuf> {
    let saved = Path::new(saved.trim());
    if !saved.as_os_str().is_empty() && local_ai::gigaam_model_present(saved) {
        return Some(saved.to_path_buf());
    }
    let managed = local_ai::gigaam_default_dir(&local_ai::default_root());
    local_ai::gigaam_model_present(&managed).then_some(managed)
}

/// One bounded recognition call on a private runtime. The 60 s cap covers a
/// cold GigaAM load and a slow cloud round trip without blocking setup forever.
fn transcribe(
    backend: &SttBackendCfg,
    pcm: &[i16],
    language: &str,
    ru: bool,
) -> Result<String, String> {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => {
            log::warn!("guided speech: speech runtime unavailable");
            return Err(runtime_unavailable(ru));
        }
    };
    let outcome = runtime.block_on(async {
        tokio::time::timeout(
            std::time::Duration::from_secs(60),
            stt::transcribe_once(backend, pcm, Some(language), None),
        )
        .await
    });
    match outcome {
        Ok(Ok(transcript)) => Ok(transcript),
        Ok(Err(_)) => {
            // Error chains may carry endpoints or paths; never forward them.
            log::warn!("guided speech: speech recognition failed");
            Err(recognizer_unavailable(backend, ru))
        }
        Err(_) => {
            log::warn!("guided speech: speech recognition timed out");
            Err(recognizer_unavailable(backend, ru))
        }
    }
}

fn verified_or_retry(transcript: &str, ru: bool) -> Result<String, String> {
    match matched_phrase(transcript, ru) {
        Some(verified) => Ok(verified),
        None => Err(retry_phrase(ru, transcript)),
    }
}

/// Accept the transcript only when at least two expected keywords appear.
fn matched_phrase(transcript: &str, ru: bool) -> Option<String> {
    if transcript.trim().is_empty() || stt::is_likely_hallucination(transcript) {
        return None;
    }
    let words = normalized_words(transcript);
    if words.len() < 2 {
        return None;
    }
    let keywords = if ru { &KEYWORDS_RU } else { &KEYWORDS_EN };
    let hits = keywords
        .iter()
        .copied()
        .filter(|stem| words.iter().any(|word| word.starts_with(*stem)))
        .count();
    (hits >= MATCHED_KEYWORDS).then(|| shown(transcript))
}

/// Lowercase, ё→е, punctuation to spaces: lets «Зелёная» match the stem
/// «зелен» and «voices» match «voice».
fn normalized_words(text: &str) -> Vec<String> {
    let mut normalized = String::with_capacity(text.len());
    for character in text.chars() {
        let character = if character == 'ё' || character == 'Ё' {
            'е'
        } else {
            character
        };
        if character.is_alphanumeric() {
            normalized.extend(character.to_lowercase());
        } else {
            normalized.push(' ');
        }
    }
    normalized.split_whitespace().map(str::to_string).collect()
}

/// One safe line of the recognized text for the retry message.
fn shown(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    let trimmed = cleaned.trim();
    let mut shown: String = trimmed.chars().take(MAX_SHOWN_CHARS).collect();
    if trimmed.chars().count() > MAX_SHOWN_CHARS {
        shown.push('…');
    }
    shown
}

/// Persist the working devices and a verified GigaAM selection, without
/// clobbering edits made during the check. A stale saved device is replaced by
/// the working default that this check actually recorded and probed, so the
/// next session uses the same device the check verified.
fn save_verified(
    cfg: &SharedConfig,
    snapshot: &Snapshot,
    mic: &Option<String>,
    system: &Option<String>,
    gigaam_dir: Option<&str>,
    whisper: bool,
    cancel:&AtomicBool,
    ru: bool,
) -> Result<(), String> {
    let mut current = cfg.write();
    if cancel.load(Ordering::Acquire) {return Err(cancelled(ru));}
    if changed_settings(&current,snapshot) {return Err(settings_changed(ru));}
    let mut next = current.clone();
    let mut changed = false;
    if next.mic_device.as_deref() != mic.as_deref() {
        next.mic_device = mic.clone();
        changed = true;
    }
    if next.system_audio_device.as_deref() != system.as_deref() {
        next.system_audio_device = system.clone();
        changed = true;
    }
    if let Some(dir) = gigaam_dir {
        if next.stt_provider != "gigaam" || next.stt_gigaam_dir.as_str() != dir {
            next.stt_provider = "gigaam".to_string();
            next.stt_gigaam_dir = dir.to_string();
            changed = true;
        }
    }
    if whisper {
        next.stt_provider="whisper".into();
        next.stt_whisper_url=local_ai::WHISPER_BASE_URL.into();
        next.stt_whisper_bearer.clear();
        next.stt_whisper_model=local_ai::WHISPER_MODEL_ID.into();
        changed=true;
    }
    if !changed {
        return Ok(());
    }
    if current.deep_lock || deep_lock::deep_lock_active() {
        return Err(deep_lock::lifecycle_guard_notice(ru).to_string());
    }
    config::save(&next).map_err(|_| {
        log::warn!("guided speech: verified sound setting save failed");
        cannot_save(ru)
    })?;
    *current = next;
    Ok(())
}

/// Only the fields this check depends on. Unrelated edits survive the save.
fn changed_settings(current: &Config, snapshot: &Snapshot) -> bool {
    current.mic_device != snapshot.mic
        || current.system_audio_device != snapshot.system
        || current.stt_provider != snapshot.provider
        || current.stt_gigaam_dir != snapshot.gigaam_dir
        || current.stt_language != snapshot.language
        || current.stt_backend() != snapshot.backend
}

fn text(ru: bool, english: &str, russian: &str) -> String {
    if ru {
        russian.to_string()
    } else {
        english.to_string()
    }
}

fn cancelled(ru: bool) -> String {
    text(ru, "Verification was cancelled.", "Проверка отменена.")
}

fn microphone_busy(ru: bool) -> String {
    text(
        ru,
        "The microphone is busy - finish voice input and try the check again.",
        "Микрофон занят - завершите голосовую запись и повторите проверку.",
    )
}

fn no_audio(ru: bool) -> String {
    text(
        ru,
        "No audio was recorded. Check the selected microphone and Windows access in Settings - Privacy - Microphone.",
        "Звук не записан. Проверьте выбранный микрофон и разрешение Windows: Параметры - Конфиденциальность - Микрофон.",
    )
}

fn too_quiet(ru: bool, level: f64) -> String {
    // A digital-silence buffer reads as -inf; show a bounded value instead.
    let level = if level.is_finite() { level } else { -100.0 };
    if ru {
        format!(
            "Речь почти не слышна ({level:.0} dBFS). Говорите ближе к микрофону и повторите фразу."
        )
    } else {
        format!(
            "Your voice was too quiet ({level:.0} dBFS). Move closer to the microphone and say the phrase again."
        )
    }
}

fn output_silent(ru: bool) -> String {
    text(
        ru,
        "The selected output device produced no sound. Choose another output in Settings - Sound and retry.",
        "Выбранное устройство вывода не воспроизвело звук. Выберите другой выход в Настройки - Звук и повторите.",
    )
}

fn output_not_detected(ru: bool) -> String {
    text(
        ru,
        "The test sound did not reach the selected output. Pick the device your meeting app actually uses.",
        "Проверочный звук не дошёл до выбранного выхода. Выберите устройство, которое действительно использует приложение созвонов.",
    )
}

fn output_unavailable(ru: bool) -> String {
    text(
        ru,
        "The test sound could not be played. Check the output device in Settings - Sound.",
        "Не удалось воспроизвести проверочный звук. Проверьте устройство вывода в Настройки - Звук.",
    )
}

fn runtime_unavailable(ru: bool) -> String {
    text(
        ru,
        "Speech recognition could not start. Retry, and reinstall the app if it repeats.",
        "Не удалось запустить распознавание речи. Повторите, и переустановите приложение, если это повторится.",
    )
}

fn recognizer_unavailable(backend: &SttBackendCfg, ru: bool) -> String {
    match backend {
        SttBackendCfg::Cloud { .. } => text(
            ru,
            "Speech recognition is unavailable. Check the internet connection and the Groq key in Settings - Speech.",
            "Распознавание речи недоступно. Проверьте интернет и ключ Groq в Настройки - Речь.",
        ),
        SttBackendCfg::Whisper { .. } => text(
            ru,
            "The local speech server is not answering. Start it or choose another speech provider in Settings - Speech.",
            "Локальный сервер распознавания не отвечает. Запустите его или выберите другой способ распознавания в Настройки - Речь.",
        ),
        SttBackendCfg::Gigaam { .. } => text(
            ru,
            "The local speech model could not be loaded. Reinstall it in Settings - Speech.",
            "Не удалось загрузить локальную модель распознавания. Переустановите её в Настройки - Речь.",
        ),
    }
}

fn retry_phrase(ru: bool, transcript: &str) -> String {
    let heard = shown(transcript);
    if heard.is_empty() {
        return text(
            ru,
            "No speech was recognized. Say the phrase again, a little louder and closer to the microphone.",
            "Речь не распознана. Произнесите фразу ещё раз, чуть громче и ближе к микрофону.",
        );
    }
    if ru {
        format!("Услышано: \"{heard}\". Произнесите проверочную фразу ещё раз.")
    } else {
        format!("Heard: \"{heard}\". Say the verification phrase again.")
    }
}

fn model_install_failed(ru: bool) -> String {
    text(
        ru,
        "The speech recognition model could not be installed. Check the internet connection and free disk space, then retry.",
        "Не удалось установить русскую модель распознавания. Проверьте интернет и свободное место на диске и повторите.",
    )
}

fn settings_changed(ru: bool) -> String {
    text(
        ru,
        "Sound or speech settings changed during the check. Run the verification again.",
        "Настройки звука или речи изменились во время проверки. Запустите проверку ещё раз.",
    )
}

fn cannot_save(ru: bool) -> String {
    text(
        ru,
        "Could not save the verified sound and speech settings.",
        "Не удалось сохранить проверенные настройки звука и речи.",
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn known_phrase_matches_in_both_languages() {
        assert_eq!(
            matched_phrase("Зелёная долина слышит мой голос.", true).as_deref(),
            Some("Зелёная долина слышит мой голос.")
        );
        assert_eq!(
            matched_phrase("The green valley hears my voice.", false).as_deref(),
            Some("The green valley hears my voice.")
        );
        // Stems tolerate normal inflection and casing.
        assert!(matched_phrase("ЗЕЛЕНОЙ ДОЛИНЫ ГОЛОС", true).is_some());
        assert!(matched_phrase("green valleys, quiet voice", false).is_some());
    }

    #[test]
    fn unrelated_or_thin_transcripts_are_rejected() {
        assert!(matched_phrase("The weather is nice today", false).is_none());
        assert!(matched_phrase("green", false).is_none());
        assert!(matched_phrase("Спасибо за просмотр", true).is_none());
        assert!(matched_phrase("", true).is_none());
    }

    #[test]
    fn shown_text_is_single_line_and_bounded() {
        let long = "a".repeat(MAX_SHOWN_CHARS + 20);
        let shown = shown(&format!("line one\nline two {long}"));
        assert!(!shown.contains('\n'));
        assert_eq!(shown.chars().count(), MAX_SHOWN_CHARS + 1);
        assert!(shown.ends_with('…'));
    }
}
