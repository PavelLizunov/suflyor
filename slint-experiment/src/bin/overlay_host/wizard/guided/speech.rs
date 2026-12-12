//! Record one verification phrase, check the selected output using loopback, and
//! recognize that recording with the configured speech provider. On Windows,
//! repair uses local GigaAM for Russian or Whisper for English. Only a verified
//! device and recognizer reach the saved configuration. Optional Strata tuning
//! reuses the same in-memory phrase to test the candidate under speech load.

use crate::try_acquire_mic;
use overlay_backend::{
    audio,
    config::{self, Config, SharedConfig, SttBackendCfg},
    deep_lock,
    guided_setup::subscription::Speech,
    local_ai::{self, InstallOptions},
    stt,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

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

pub(super) struct VerifiedSpeech {
    pub words: String,
    #[cfg(windows)]
    pcm: Vec<i16>,
    #[cfg(windows)]
    backend: SttBackendCfg,
}

impl VerifiedSpeech {
    fn new(words: String, _pcm: Vec<i16>, _backend: SttBackendCfg) -> Self {
        Self {
            words,
            #[cfg(windows)]
            pcm: _pcm,
            #[cfg(windows)]
            backend: _backend,
        }
    }

    // The optional tuner reuses the explicitly recorded phrase. It never opens
    // the microphone again or stores the recording on disk.
    #[cfg(windows)]
    pub(super) fn recheck(&self, cfg: &Config) -> anyhow::Result<()> {
        let ru = cfg.ui_is_ru();
        anyhow::ensure!(
            cfg.stt_backend() == self.backend,
            "speech recognizer changed"
        );
        let words = transcribe(&self.backend, &self.pcm, if ru { "ru" } else { "en" }, ru)
            .map_err(|_| anyhow::anyhow!("speech recognizer did not answer"))?;
        anyhow::ensure!(
            matched_phrase(&words, ru).is_some(),
            "phrase was not recognized"
        );
        Ok(())
    }
}

/// Verify output audio, microphone capture and real speech recognition.
///
/// Blocking; call it from a worker thread. Returns the recognized phrase on
/// success and a localized, actionable sentence on failure. Honours `cancel`
/// between phases, the single-microphone guard, the saved device selection
/// (falling back to a working default), the selected recognizer first, and the
/// deep lock for any install or settings write.
#[cfg(windows)]
pub(super) fn verify(
    cfg: &SharedConfig,
    state: &slint_replay::app_state::SharedState,
    cancel: &Arc<AtomicBool>,
    ru: bool,
    progress: &dyn Fn(Progress),
) -> Result<VerifiedSpeech, String> {
    verify_inner(cfg, state, cancel, ru, progress, VerificationMode::Repair)
        .map_err(VerificationFailure::into_message)
}

pub(super) fn verify_p100(
    cfg: &SharedConfig,
    state: &slint_replay::app_state::SharedState,
    cancel: &Arc<AtomicBool>,
    ru: bool,
    progress: &dyn Fn(Progress),
    expected: &SttBackendCfg,
) -> Result<VerifiedSpeech, VerificationFailure> {
    verify_inner(
        cfg,
        state,
        cancel,
        ru,
        progress,
        VerificationMode::Preserve(expected),
    )
}

pub(super) fn verify_subscription(
    cfg: &SharedConfig,
    state: &slint_replay::app_state::SharedState,
    cancel: &Arc<AtomicBool>,
    ru: bool,
    progress: &dyn Fn(Progress),
    consent: SubscriptionConsent<'_>,
) -> Result<VerifiedSpeech, VerificationFailure> {
    verify_inner(
        cfg,
        state,
        cancel,
        ru,
        progress,
        VerificationMode::Subscription(consent),
    )
}

pub(super) enum VerificationFailure {
    Check(String),
    PreservedRecognizer(String),
}

impl VerificationFailure {
    pub(super) fn into_message(self) -> String {
        match self {
            Self::Check(message) | Self::PreservedRecognizer(message) => message,
        }
    }
}

impl From<String> for VerificationFailure {
    fn from(message: String) -> Self {
        Self::Check(message)
    }
}

#[derive(Clone, Copy)]
pub(super) struct SubscriptionConsent<'a> {
    pub offer: &'a Speech,
    pub before: &'a SttBackendCfg,
    pub replacing: bool,
}

#[derive(Clone, Copy)]
enum VerificationMode<'a> {
    #[cfg(windows)]
    Repair,
    Preserve(&'a SttBackendCfg),
    Subscription(SubscriptionConsent<'a>),
}

impl VerificationMode<'_> {
    fn matches_snapshot(self, snapshot: &Snapshot) -> bool {
        match self {
            #[cfg(windows)]
            Self::Repair => true,
            Self::Preserve(expected) => expected == &snapshot.backend,
            Self::Subscription(consent) => {
                consent.before == &snapshot.backend && consent.replacing == snapshot.selected
            }
        }
    }

    fn permits_repair(self, snapshot: &Snapshot) -> bool {
        cfg!(windows)
            && match self {
                #[cfg(windows)]
                Self::Repair => !matches!(&snapshot.backend, SttBackendCfg::Subscription { .. }),
                Self::Preserve(_) => !snapshot.selected,
                Self::Subscription(_) => false,
            }
    }

    fn recognizer_failed(self, message: String) -> VerificationFailure {
        if matches!(self, Self::Preserve(_)) {
            VerificationFailure::PreservedRecognizer(message)
        } else {
            VerificationFailure::Check(message)
        }
    }
}

fn verify_inner(
    cfg: &SharedConfig,
    state: &slint_replay::app_state::SharedState,
    cancel: &Arc<AtomicBool>,
    ru: bool,
    progress: &dyn Fn(Progress),
    mode: VerificationMode<'_>,
) -> Result<VerifiedSpeech, VerificationFailure> {
    let snapshot = Snapshot::read(cfg);
    let language = if ru { "ru" } else { "en" };
    if cancel.load(Ordering::Acquire) {
        return Err(cancelled(ru).into());
    }
    if !mode.matches_snapshot(&snapshot) {
        return Err(settings_changed(ru).into());
    }

    let (mic, system) = working_devices(&snapshot);

    progress(Progress::Step(
        "Speak the verification phrase now".to_string(),
    ));
    let guard = match try_acquire_mic() {
        Some(guard) => guard,
        None => return Err(microphone_busy(ru).into()),
    };
    let captured = audio::record_mic_blocking(RECORD_MS, mic.clone());
    drop(guard);
    if cancel.load(Ordering::Acquire) {
        return Err(cancelled(ru).into());
    }
    let pcm = match captured {
        Ok(pcm) => pcm,
        Err(_) => {
            // Device errors can name the user's hardware; the log stays generic.
            log::warn!("guided speech: microphone capture failed");
            return Err(no_audio(ru).into());
        }
    };
    if pcm.is_empty() {
        return Err(no_audio(ru).into());
    }
    let level = audio::rms_dbfs(&pcm);
    if level < MIN_SPEECH_DBFS {
        return Err(too_quiet(ru, level).into());
    }

    // The output probe plays sound, so it runs only after the microphone is
    // closed: the tones can never bleed into the recorded phrase.
    check_output(&system, cancel, ru, progress)?;
    if cancel.load(Ordering::Acquire) {
        return Err(cancelled(ru).into());
    }

    progress(Progress::Step(
        "Recognizing the verification phrase".to_string(),
    ));
    if cancel.load(Ordering::Acquire) {
        return Err(cancelled(ru).into());
    }
    if changed_settings(&cfg.read(), &snapshot) {
        return Err(settings_changed(ru).into());
    }
    let chosen = match mode {
        VerificationMode::Subscription(SubscriptionConsent { offer, .. }) => {
            let backend = SttBackendCfg::Subscription {
                id: offer.id.clone(),
                processor: offer.processor.clone(),
            };
            let words = transcribe(&backend, &pcm, language, ru)?;
            Some((words, VerifiedProvider::Subscription { offer, language }))
        }
        _ if !mode.permits_repair(&snapshot) => {
            if !backend_available(&snapshot.backend) {
                return Err(mode.recognizer_failed(recognizer_unavailable(&snapshot.backend, ru)));
            }
            let words = transcribe(&snapshot.backend, &pcm, language, ru)
                .map_err(|message| mode.recognizer_failed(message))?;
            Some((words, VerifiedProvider::KeepCurrent))
        }
        _ if backend_available(&snapshot.backend) => {
            transcribe(&snapshot.backend, &pcm, language, ru)
                .ok()
                .map(|words| (words, VerifiedProvider::KeepCurrent))
        }
        _ => None,
    };
    if cancel.load(Ordering::Acquire) {
        return Err(cancelled(ru).into());
    }
    if let Some((words, provider)) = chosen {
        let verified = verified_or_retry(&words, ru).map_err(|message| {
            if snapshot.selected {
                mode.recognizer_failed(message)
            } else {
                message.into()
            }
        })?;
        let backend = save_verified(cfg, &snapshot, &mic, &system, provider, cancel, ru)?;
        return Ok(VerifiedSpeech::new(verified, pcm, backend));
    }
    if cfg.read().deep_lock || deep_lock::deep_lock_active() {
        return Err(deep_lock::lifecycle_guard_notice(ru).to_string().into());
    }
    let (busy, lifecycle) = {
        let app = state.lock().unwrap_or_else(|err| err.into_inner());
        (app.local_ai_busy.clone(), app.local_ai_lock.clone())
    };
    let _busy = slint_replay::app_state::LocalAiBusyGuard::try_acquire(busy)
        .ok_or_else(|| model_install_failed(ru))?;
    let _lifecycle =
        local_ai::blocking_acquire_lifecycle(&lifecycle).ok_or_else(|| model_install_failed(ru))?;
    if cancel.load(Ordering::Acquire) || changed_settings(&cfg.read(), &snapshot) {
        return Err(settings_changed(ru).into());
    }
    if ru {
        let (verified, model) = repair_russian_speech(cfg, &snapshot, &pcm, ru, progress, cancel)?;
        let backend = save_verified(
            cfg,
            &snapshot,
            &mic,
            &system,
            VerifiedProvider::GigaAm(model),
            cancel,
            ru,
        )?;
        return Ok(VerifiedSpeech::new(verified, pcm, backend));
    }
    // Keep Whisper and its process handles only once it recognized the same recording.
    progress(Progress::Step(
        "Preparing local English speech recognition".into(),
    ));
    let options = InstallOptions {
        skip_llama: true,
        skip_gigaam: true,
        force_cpu: true,
        ..Default::default()
    };
    let installed =
        local_ai::install(&options, cancel, progress).map_err(|_| model_install_failed(ru))?;
    let whisper = SttBackendCfg::Whisper {
        base_url: local_ai::WHISPER_BASE_URL.into(),
        bearer: String::new(),
        model: local_ai::WHISPER_MODEL_ID.into(),
    };
    let outcome = (|| -> Result<_, VerificationFailure> {
        if cancel.load(Ordering::Acquire) {
            return Err(cancelled(ru).into());
        }
        progress(Progress::Step("Recognizing the verification phrase".into()));
        let words = transcribe(&whisper, &pcm, language, ru)?;
        let verified = verified_or_retry(&words, ru)?;
        let backend = save_verified(
            cfg,
            &snapshot,
            &mic,
            &system,
            VerifiedProvider::Whisper,
            cancel,
            ru,
        )?;
        Ok(VerifiedSpeech::new(verified, pcm, backend))
    })();
    if outcome.is_err() {
        local_ai::terminate_servers(installed.servers);
    } else {
        state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .local_ai_servers
            .extend(installed.servers);
    }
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
    selected: bool,
}

impl Snapshot {
    fn read(cfg: &SharedConfig) -> Self {
        let current = cfg.read();
        Self::from_config(&current)
    }

    fn from_config(current: &Config) -> Self {
        Self {
            mic: current.mic_capture_device(),
            system: current.system_capture_device(),
            provider: current.stt_provider.clone(),
            gigaam_dir: current.stt_gigaam_dir.clone(),
            language: current.stt_language.clone(),
            backend: current.stt_backend(),
            selected: current.has_selected_stt(),
        }
    }
}

/// Keep a saved device only while it is still enumerated; otherwise fall back
/// to the default endpoint, which is the device the app would actually open.
fn working_devices(snapshot: &Snapshot) -> (Option<String>, Option<String>) {
    if cfg!(target_os = "macos") {
        return (snapshot.mic.clone(), snapshot.system.clone());
    }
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
    cancel: &Arc<AtomicBool>,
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
    #[cfg(target_os = "macos")]
    {
        let outcome = crate::diagnostics::run_mac_system_cue(cancel.clone(), device.clone());
        let (level, message) = crate::diagnostics::mac_system_cue_message(outcome, ru);
        if level != 0 {
            return Err(message);
        }
    }
    if cancel.load(Ordering::Acquire) {
        return Err(cancelled(ru));
    }
    Ok(())
}

/// True when the configured recognizer has what it needs to run at all.
/// A configured recognizer gets the first attempt before local repair.
fn backend_available(backend: &SttBackendCfg) -> bool {
    match backend {
        SttBackendCfg::Cloud { api_key, .. } => !api_key.trim().is_empty(),
        SttBackendCfg::Subscription { .. } => true,
        SttBackendCfg::Whisper { base_url, .. } => !base_url.trim().is_empty(),
        SttBackendCfg::Gigaam { model_dir } => {
            !model_dir.trim().is_empty() && local_ai::gigaam_model_present(Path::new(model_dir))
        }
    }
}

/// Ensure the managed GigaAM model is usable without touching the microphone
/// or saving the speech provider. The P100 mode calls this as soon as a
/// subscription is recognized, so the same downloaded weights are ready when
/// the verification phrase is recorded.
pub(super) fn prepare_russian_gigaam(
    cfg: &SharedConfig,
    state: &slint_replay::app_state::SharedState,
    cancel: &AtomicBool,
    ru: bool,
    progress: &dyn Fn(Progress),
) -> Result<PathBuf, String> {
    let saved = cfg.read().stt_gigaam_dir.clone();
    if let Some(dir) = installed_gigaam_dir(&saved) {
        return Ok(dir);
    }
    if cfg.read().deep_lock || deep_lock::deep_lock_active() {
        return Err(deep_lock::lifecycle_guard_notice(ru).into());
    }
    let (busy, lifecycle) = {
        let app = state.lock().unwrap_or_else(|err| err.into_inner());
        (app.local_ai_busy.clone(), app.local_ai_lock.clone())
    };
    let _busy = slint_replay::app_state::LocalAiBusyGuard::try_acquire(busy)
        .ok_or_else(|| model_install_failed(ru))?;
    let _lifecycle =
        local_ai::blocking_acquire_lifecycle(&lifecycle).ok_or_else(|| model_install_failed(ru))?;
    ensure_gigaam(cfg, &saved, cancel, ru, progress)
}

/// Download the managed GigaAM only when it is not complete yet. The caller
/// already owns the local-AI busy and lifecycle guards; this helper must never
/// re-acquire them. The deep lock is re-checked immediately before the download
/// because GigaAM-only install options skip the installer's own deep-lock gate.
fn ensure_gigaam(
    cfg: &SharedConfig,
    saved: &str,
    cancel: &AtomicBool,
    ru: bool,
    progress: &dyn Fn(Progress),
) -> Result<PathBuf, String> {
    if let Some(dir) = installed_gigaam_dir(saved) {
        return Ok(dir);
    }
    if cancel.load(Ordering::Acquire) {
        return Err(cancelled(ru));
    }
    if cfg.read().deep_lock || deep_lock::deep_lock_active() {
        return Err(deep_lock::lifecycle_guard_notice(ru).to_string());
    }
    progress(Progress::Step(
        "Downloading the Russian speech model".to_string(),
    ));
    if local_ai::GigaamRnnt::supported() {
        let result = local_ai::GigaamRnnt::install(&local_ai::default_root(), cancel, progress);
        if cancel.load(Ordering::Acquire) {
            return Err(cancelled(ru));
        }
        return result.map_err(|_| model_install_failed(ru));
    }
    let options = InstallOptions {
        skip_llama: true,
        skip_whisper: true,
        ..Default::default()
    };
    let installed = local_ai::install(&options, cancel, progress);
    if cancel.load(Ordering::Acquire) {
        return Err(cancelled(ru));
    }
    match installed {
        Ok(result) if !result.stt_gigaam_dir.trim().is_empty() => {
            Ok(PathBuf::from(&result.stt_gigaam_dir))
        }
        Ok(_) => {
            log::warn!("guided speech: Russian speech model install produced no model");
            Err(model_install_failed(ru))
        }
        Err(_) => {
            log::warn!("guided speech: Russian speech model install failed");
            Err(model_install_failed(ru))
        }
    }
}

/// Use the installed GigaAM (or install it with STT-only options) to
/// transcribe the SAME recording. The candidate stays outside the live cache
/// until the phrase is verified and the selection is persisted.
fn repair_russian_speech(
    cfg: &SharedConfig,
    snapshot: &Snapshot,
    pcm: &[i16],
    ru: bool,
    progress: &dyn Fn(Progress),
    cancel: &AtomicBool,
) -> Result<(String, stt::PreparedGigaam), String> {
    let dir = ensure_gigaam(cfg, &snapshot.gigaam_dir, cancel, ru, progress)?;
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
    let (transcript, model) = bounded_recognition(&backend, ru, async {
        let samples = pcm.to_vec();
        tokio::task::spawn_blocking(move || {
            let model = stt::prepare_gigaam_dir(&dir)?;
            Ok((model.transcribe(&samples)?, model))
        })
        .await?
    })?;
    let verified = matched_phrase(&transcript, ru).ok_or_else(|| retry_phrase(ru, &transcript))?;
    Ok((verified, model))
}

/// The saved GigaAM folder when complete, else the managed install folder.
fn installed_gigaam_dir(saved: &str) -> Option<PathBuf> {
    local_ai::available_gigaam_dir(&local_ai::default_root(), saved)
}

/// One bounded recognition call on a private runtime. The 60 s cap covers a
/// cold GigaAM load and a slow cloud round trip without blocking setup forever.
fn transcribe(
    backend: &SttBackendCfg,
    pcm: &[i16],
    language: &str,
    ru: bool,
) -> Result<String, String> {
    bounded_recognition(
        backend,
        ru,
        stt::transcribe_once(backend, pcm, Some(language), None),
    )
}

fn bounded_recognition<T>(
    backend: &SttBackendCfg,
    ru: bool,
    task: impl std::future::Future<Output = anyhow::Result<T>>,
) -> Result<T, String> {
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
    let outcome = runtime
        .block_on(async { tokio::time::timeout(std::time::Duration::from_secs(60), task).await });
    // Dropping a runtime synchronously waits for its blocking jobs. Allow a
    // timed-out candidate to finish and drop without hanging the wizard.
    runtime.shutdown_background();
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

enum VerifiedProvider<'a> {
    KeepCurrent,
    GigaAm(stt::PreparedGigaam),
    Whisper,
    Subscription {
        offer: &'a Speech,
        language: &'a str,
    },
}

/// Persist the working devices and verified recognizer, without
/// clobbering edits made during the check. A stale saved device is replaced by
/// the working default that this check actually recorded and probed, so the
/// next session uses the same device the check verified.
fn save_verified(
    cfg: &SharedConfig,
    snapshot: &Snapshot,
    mic: &Option<String>,
    system: &Option<String>,
    provider: VerifiedProvider<'_>,
    cancel: &AtomicBool,
    ru: bool,
) -> Result<SttBackendCfg, String> {
    let mut current = cfg.write();
    if cancel.load(Ordering::Acquire) {
        return Err(cancelled(ru));
    }
    if changed_settings(&current, snapshot) {
        return Err(settings_changed(ru));
    }
    let mut next = current.clone();
    let mut changed = false;
    if !cfg!(target_os = "macos") && next.mic_device.as_deref() != mic.as_deref() {
        next.mic_device = mic.clone();
        changed = true;
    }
    if !cfg!(target_os = "macos") && next.system_audio_device.as_deref() != system.as_deref() {
        next.system_audio_device = system.clone();
        changed = true;
    }
    let mut prepared = None;
    match provider {
        VerifiedProvider::GigaAm(model) => {
            if next.stt_provider != "gigaam" || next.stt_gigaam_dir != model.directory() {
                next.stt_provider = "gigaam".to_string();
                next.stt_gigaam_dir = model.directory().to_owned();
                changed = true;
            }
            prepared = Some(model);
        }
        VerifiedProvider::Whisper => {
            next.stt_provider = "whisper".into();
            next.stt_whisper_url = local_ai::WHISPER_BASE_URL.into();
            next.stt_whisper_bearer.clear();
            next.stt_whisper_model = local_ai::WHISPER_MODEL_ID.into();
            changed = true;
        }
        VerifiedProvider::Subscription { offer, language } => {
            next.stt_provider = "subscription".into();
            next.subscription_stt_id.clone_from(&offer.id);
            next.subscription_stt_processor.clone_from(&offer.processor);
            next.stt_language = Some(language.into());
            changed = true;
        }
        VerifiedProvider::KeepCurrent => {}
    }
    if changed {
        if current.deep_lock || deep_lock::deep_lock_active() {
            return Err(deep_lock::lifecycle_guard_notice(ru).to_string());
        }
        config::save(&next).map_err(|_| {
            log::warn!("guided speech: verified sound setting save failed");
            cannot_save(ru)
        })?;
        *current = next;
    }
    if let Some(model) = prepared {
        model.activate();
    }
    Ok(current.stt_backend())
}

/// Only the fields this check depends on. Unrelated edits survive the save.
fn changed_settings(current: &Config, snapshot: &Snapshot) -> bool {
    current.mic_capture_device() != snapshot.mic
        || current.system_capture_device() != snapshot.system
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
    if cfg!(target_os = "macos") {
        text(
            ru,
            "No audio was recorded. Check the selected microphone and macOS access in System Settings - Privacy & Security - Microphone.",
            "Звук не записан. Проверьте выбранный микрофон и разрешение macOS: Системные настройки - Конфиденциальность и безопасность - Микрофон.",
        )
    } else {
        text(
            ru,
            "No audio was recorded. Check the selected microphone and Windows access in Settings - Privacy - Microphone.",
            "Звук не записан. Проверьте выбранный микрофон и разрешение Windows: Параметры - Конфиденциальность - Микрофон.",
        )
    }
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

#[cfg(windows)]
fn output_silent(ru: bool) -> String {
    text(
        ru,
        "The selected output device produced no sound. Choose another output in Settings - Sound and retry.",
        "Выбранное устройство вывода не воспроизвело звук. Выберите другой выход в Настройки - Звук и повторите.",
    )
}

#[cfg(windows)]
fn output_not_detected(ru: bool) -> String {
    text(
        ru,
        "The test sound did not reach the selected output. Pick the device your meeting app actually uses.",
        "Проверочный звук не дошёл до выбранного выхода. Выберите устройство, которое действительно использует приложение созвонов.",
    )
}

#[cfg(windows)]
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
        SttBackendCfg::Subscription { .. } => text(
            ru,
            "Subscription speech is unavailable. Check your VPNRouter link and confirm the speech processor again in setup.",
            "Распознавание речи по подписке недоступно. Проверьте ссылку VPNRouter и снова подтвердите обработчика речи в мастере настройки.",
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
    fn p100_never_repairs_an_explicitly_configured_recognizer() {
        let mut cfg = Config {
            stt_provider: "cloud".into(),
            groq_api_key: "test-key".into(),
            subscription_stt_id: "speech-v1".into(),
            subscription_stt_processor: "Example Speech".into(),
            ..Config::default()
        };
        for provider in ["cloud", "whisper", "gigaam", "subscription"] {
            cfg.stt_provider = provider.into();
            cfg.stt_whisper_url.clear();
            cfg.stt_gigaam_dir.clear();
            let snapshot = Snapshot::from_config(&cfg);
            let mode = VerificationMode::Preserve(&snapshot.backend);
            assert!(mode.matches_snapshot(&snapshot));
            assert!(!mode.permits_repair(&snapshot));
        }
        #[cfg(windows)]
        assert!(!VerificationMode::Repair.permits_repair(&Snapshot::from_config(&cfg)));

        cfg.stt_provider = "cloud".into();
        cfg.groq_api_key.clear();
        let unset = Snapshot::from_config(&cfg);
        assert_eq!(
            VerificationMode::Preserve(&unset.backend).permits_repair(&unset),
            cfg!(windows)
        );
    }

    #[test]
    fn verifies_only_the_recognizer_from_the_prompt() {
        let mut cfg = Config {
            stt_provider: "cloud".into(),
            groq_api_key: String::new(),
            ..Config::default()
        };
        let unset = Snapshot::from_config(&cfg);
        let offer = Speech {
            id: "speech-v1".into(),
            name: "Speech".into(),
            processor: "Example Speech".into(),
        };
        let new_subscription = VerificationMode::Subscription(SubscriptionConsent {
            offer: &offer,
            before: &unset.backend,
            replacing: false,
        });
        assert!(new_subscription.matches_snapshot(&unset));

        cfg.groq_api_key = "test-key".into();
        let configured = Snapshot::from_config(&cfg);
        assert!(!new_subscription.matches_snapshot(&configured));
        assert!(changed_settings(&cfg, &unset));

        cfg.stt_provider = "subscription".into();
        cfg.subscription_stt_id.clone_from(&offer.id);
        cfg.subscription_stt_processor.clone_from(&offer.processor);
        let approved = Snapshot::from_config(&cfg);
        let replacement = VerificationMode::Subscription(SubscriptionConsent {
            offer: &offer,
            before: &approved.backend,
            replacing: true,
        });
        assert!(replacement.matches_snapshot(&approved));
        assert!(!replacement.permits_repair(&approved));
        assert!(!replacement.matches_snapshot(&unset));
        cfg.subscription_stt_processor = "Different Speech".into();
        let changed = Snapshot::from_config(&cfg);
        assert!(!VerificationMode::Preserve(&approved.backend).matches_snapshot(&changed));
        assert!(!replacement.matches_snapshot(&changed));
        assert!(changed_settings(&cfg, &approved));
    }

    #[test]
    fn replacement_cannot_save_over_a_newly_selected_recognizer() {
        let mut cfg = Config {
            stt_provider: "cloud".into(),
            groq_api_key: "test-key".into(),
            ..Config::default()
        };
        let previous = Snapshot::from_config(&cfg);
        cfg.stt_provider = "gigaam".into();
        let current = cfg.stt_backend();
        let shared = config::shared_from(cfg);
        let offer = Speech {
            id: "speech-v1".into(),
            name: "Speech".into(),
            processor: "Example Speech".into(),
        };
        let result = save_verified(
            &shared,
            &previous,
            &None,
            &None,
            VerifiedProvider::Subscription {
                offer: &offer,
                language: "en",
            },
            &AtomicBool::new(false),
            false,
        );
        assert_eq!(result, Err(settings_changed(false)));
        assert_eq!(shared.read().stt_backend(), current);
    }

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
