//! "Connect P100": one Ninitux subscription link, an automatic check after a
//! complete paste, a real model answer before the route is activated, and the
//! same one-phrase speech verification as the manual wizard.
//!
//! Every network or installer call runs on a worker thread. Waiting for a free
//! P100 slot or for the Telegram decision never sets the wizard's global busy
//! flag, so the rest of the app stays usable. The previous working route is
//! written only after a real completion from the candidate endpoint, under the
//! same race and deep-lock checks as the automatic setup.

use super::{
    config, progress_caption, speech, text, ComponentHandle, Progress, SharedString, WizardWindow,
};
use crate::tile_copy::subscription_tts::{SavedSelection, Voice};
use overlay_backend::{
    ai::{self, AiProtocol, ChatMessage, MessageContent},
    deep_lock,
    guided_setup::{
        p100::{self, remembered_or_installed_link as saved_link, Capacity, RequestState},
        subscription::{Capabilities, Speech},
        Error as SetupError,
    },
    local_ai,
};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

const PHASE_FORM: i32 = 0;
const PHASE_CHECKING: i32 = 1;
const PHASE_BUSY: i32 = 2;
const PHASE_PENDING: i32 = 3;
const PHASE_DENIED: i32 = 4;
const PHASE_UNAVAILABLE: i32 = 5;
const PHASE_MODEL_READY: i32 = 6;
const PHASE_SPEECH: i32 = 7;
const PHASE_DONE: i32 = 8;
const PHASE_TEXT_ONLY: i32 = 9;
const PHASE_CONFIRM_MODEL: i32 = 10;

const BOOSTY_URL: &str = "https://boosty.to/ninitux";
const CHECK_DEBOUNCE: Duration = Duration::from_millis(700);
const POLL_INTERVAL: Duration = Duration::from_secs(12);
const MAX_QUESTION_CHARS: usize = 512;
const MAX_ANSWER_CHARS: usize = 600;

type Window = slint::Weak<WizardWindow>;

struct Runtime {
    generation: AtomicU64,
    edit: AtomicU64,
    cancel: AtomicBool,
    link: Mutex<Option<String>>,
    telegram: Mutex<Option<String>>,
    model: Mutex<Option<String>>,
    alternative: Mutex<Option<String>>,
    grants: Mutex<Option<Capabilities>>,
    route_before: Mutex<Option<config::Config>>,
    replace_confirmed: AtomicBool,
    speech_plan: Mutex<Option<SpeechPlan>>,
    speech_cancel: Mutex<Option<Arc<AtomicBool>>>,
    polling: AtomicBool,
    connecting: AtomicBool,
    approved: AtomicBool,
    gigaam_started: AtomicBool,
    gigaam_running: AtomicBool,
}

impl Default for Runtime {
    fn default() -> Self {
        Self {
            generation: AtomicU64::new(0),
            edit: AtomicU64::new(0),
            cancel: AtomicBool::new(false),
            link: Mutex::new(None),
            telegram: Mutex::new(None),
            model: Mutex::new(None),
            alternative: Mutex::new(None),
            grants: Mutex::new(None),
            route_before: Mutex::new(None),
            replace_confirmed: AtomicBool::new(false),
            speech_plan: Mutex::new(None),
            speech_cancel: Mutex::new(None),
            polling: AtomicBool::new(false),
            connecting: AtomicBool::new(false),
            approved: AtomicBool::new(false),
            gigaam_started: AtomicBool::new(false),
            gigaam_running: AtomicBool::new(false),
        }
    }
}

fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn current(rt: &Runtime, generation: u64, global: &AtomicBool) -> bool {
    rt.generation.load(Ordering::Acquire) == generation
        && !rt.cancel.load(Ordering::Acquire)
        && !global.load(Ordering::Acquire)
}

fn post<F>(weak: &Window, action: F)
where
    F: FnOnce(&WizardWindow) + Send + 'static,
{
    let weak = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(w) = weak.upgrade() {
            action(&w);
        }
    });
}

/// Open only the fixed Boosty page or a validated Telegram link returned by
/// the subscription service. Card data is never opened as a web address.
fn open_external(url: &str) {
    if url != BOOSTY_URL && !valid_telegram(url) {
        return;
    }
    #[cfg(windows)]
    if let Err(error) = std::process::Command::new("explorer").arg(url).spawn() {
        log::warn!("guided P100: could not open the subscription link: {error}");
    }
    #[cfg(target_os = "linux")]
    if std::process::Command::new("xdg-open")
        .arg(url)
        .spawn()
        .is_err()
    {
        log::warn!("guided P100: could not open the subscription link");
    }
    #[cfg(target_os = "macos")]
    if std::process::Command::new("/usr/bin/open")
        .arg(url)
        .spawn()
        .is_err()
    {
        log::warn!("guided P100: could not open the subscription link");
    }
}

fn valid_telegram(url: &str) -> bool {
    let Some(path) = url.strip_prefix("https://t.me/") else {
        return false;
    };
    !path.is_empty()
        && !path.starts_with('/')
        && path.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/' | '?' | '=' | '&' | '.' | '%')
        })
}

/// A debounced paste may start only while the field still holds that exact
/// complete value. It must be non-empty (the old emptiness guard rejected every
/// valid paste) and must not race a newer edit or a programmatic clear.
fn should_start_pasted_link(current_field: &str, captured: &str) -> bool {
    let captured = captured.trim();
    !captured.is_empty() && current_field.trim() == captured
}

fn safe_base_url(url: &str) -> bool {
    let url = url.trim();
    url.starts_with("https://")
        || url.starts_with("http://127.0.0.1:")
        || url.starts_with("http://localhost:")
}

fn expected_base_url(url: &str) -> String {
    ai::normalize_compatible_base_url(url)
        .unwrap_or_else(|_| url.trim().trim_end_matches('/').to_string())
}

fn short_answer(value: &str) -> String {
    let value = overlay_backend::local_ai::visible_reply_text(value);
    let mut chars = value.chars();
    let mut short: String = chars.by_ref().take(MAX_ANSWER_CHARS).collect();
    if chars.next().is_some() {
        short.push('…');
    }
    short
}

fn address_in_use(state: &slint_replay::app_state::SharedState) -> bool {
    state
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .timer_active
}

fn remember_note(remembered: bool, ru: bool) -> &'static str {
    if remembered {
        ""
    } else {
        text(
            ru,
            " The subscription works, but Suflyor could not save the sign-in. Paste the link again after a restart.",
            " Подписка работает, но Суфлёр не смог сохранить вход. После перезапуска вставьте ссылку снова.",
        )
    }
}

fn setup_error_text(error: &SetupError, ru: bool) -> String {
    match error {
        SetupError::NotGranted | SetupError::AuthenticationFailed => error.message(ru),
        SetupError::MissingLink => text(
            ru,
            "Paste the personal Ninitux subscription link.",
            "Вставьте личную ссылку подписки Ninitux.",
        )
        .to_string(),
        SetupError::InvalidLink => text(
            ru,
            "This is not a Ninitux subscription link. Copy the personal link from your subscription page.",
            "Это не ссылка подписки Ninitux. Скопируйте личную ссылку со страницы подписки.",
        )
        .to_string(),
        SetupError::AccessExpired | SetupError::AccessDisabled => text(
            ru,
            "The Ninitux subscription is unknown, expired or disabled. Paste the current personal link or open the Boosty page.",
            "Подписка Ninitux не распознана, истекла или отключена. Вставьте актуальную личную ссылку или откройте страницу Boosty.",
        )
        .to_string(),
        SetupError::Offline
        | SetupError::Timeout
        | SetupError::Unavailable
        | SetupError::BadGateway => text(
            ru,
            "The Ninitux AI server did not answer. The subscription was not rejected; check the internet connection and retry.",
            "Сервер Ninitux AI не ответил. Подписка не отклонена; проверьте интернет и повторите.",
        )
        .to_string(),
        SetupError::RateLimited => text(
            ru,
            "The Ninitux AI server is limiting requests. Try again later.",
            "Сервер Ninitux AI ограничивает запросы. Повторите позже.",
        )
        .to_string(),
        SetupError::RetryAfter(seconds) => {
            let minutes = (*seconds).div_ceil(60);
            if ru {
                format!("Сервер Ninitux AI ограничивает запросы. Повторите через {minutes} мин.")
            } else {
                format!("The Ninitux AI server is limiting requests. Try again in {minutes} min.")
            }
        }
        SetupError::Busy => text(
            ru,
            "The Ninitux AI server is busy with another task.",
            "Сервер Ninitux AI занят другой задачей.",
        )
        .to_string(),
        SetupError::InvalidInput
        | SetupError::Rejected
        | SetupError::MalformedResponse
        | SetupError::TooLarge => text(
            ru,
            "The Ninitux AI server returned an answer that could not be verified. Retry.",
            "Сервер Ninitux AI вернул ответ, который не удалось проверить. Повторите.",
        )
        .to_string(),
    }
}

/// Network, temporary server and rate-limit failures may recover while the
/// approved request stays active. Expired access and malformed answers may not.
fn setup_error_retryable(error: &SetupError) -> bool {
    matches!(
        error,
        SetupError::Offline
            | SetupError::Timeout
            | SetupError::Unavailable
            | SetupError::BadGateway
            | SetupError::RateLimited
            | SetupError::RetryAfter(_)
            | SetupError::Busy
    )
}

fn set_form(w: &WizardWindow) {
    w.set_p100_phase(PHASE_FORM);
    w.set_p100_busy(false);
    w.set_p100_waiting(false);
    w.set_p100_can_request(false);
    w.set_p100_request_again(false);
    w.set_p100_can_open_telegram(false);
    w.set_p100_can_record(false);
    w.set_p100_ask_busy(false);
    w.set_p100_text_only_option(false);
}

fn set_busy(w: &WizardWindow) {
    w.set_p100_phase(PHASE_CHECKING);
    w.set_p100_busy(true);
    w.set_p100_waiting(false);
    w.set_p100_can_request(false);
    w.set_p100_request_again(false);
    w.set_p100_can_open_telegram(false);
    w.set_p100_can_record(false);
}

fn set_busy_state(w: &WizardWindow, ru: bool) {
    w.set_p100_phase(PHASE_BUSY);
    w.set_p100_busy(false);
    w.set_p100_waiting(false);
    w.set_p100_can_request(true);
    w.set_p100_request_again(false);
    w.set_p100_can_open_telegram(false);
    w.set_p100_can_record(false);
    w.set_p100_detail(
        text(
            ru,
            "The Ninitux AI server is busy with another task.",
            "Сервер Ninitux AI занят другой задачей.",
        )
        .into(),
    );
}

fn set_denied(w: &WizardWindow, ru: bool) {
    w.set_p100_phase(PHASE_DENIED);
    w.set_p100_busy(false);
    w.set_p100_waiting(false);
    w.set_p100_can_request(true);
    w.set_p100_request_again(true);
    w.set_p100_can_open_telegram(false);
    w.set_p100_can_record(false);
    w.set_p100_detail(
        text(
            ru,
            "Access request denied. You can send another request.",
            "В заявке отказано. Можно отправить новую.",
        )
        .into(),
    );
}

fn set_pending(w: &WizardWindow, rt: &Runtime, detail: &str) {
    let telegram = lock(&rt.telegram).clone();
    w.set_p100_phase(PHASE_PENDING);
    w.set_p100_busy(false);
    w.set_p100_waiting(true);
    w.set_p100_can_request(true);
    w.set_p100_request_again(false);
    w.set_p100_can_open_telegram(telegram.as_deref().is_some_and(valid_telegram));
    w.set_p100_can_record(false);
    w.set_p100_detail(detail.into());
}

fn approved_wait_text(ru: bool) -> &'static str {
    text(
        ru,
        "The owner approved the request. Waiting for the Ninitux AI server to become free.",
        "Владелец одобрил заявку. Ждём, пока сервер Ninitux AI освободится.",
    )
}

fn set_approved_waiting(w: &WizardWindow, rt: &Runtime, ru: bool, note: &str) {
    let detail = format!("{}{}", approved_wait_text(ru), note);
    rt.approved.store(true, Ordering::Release);
    set_pending(w, rt, &detail);
    w.set_p100_request_again(true);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotAction {
    Connect,
    WaitApproved,
    WaitPending,
    Request,
    Denied,
    Offline,
    Unknown,
}

/// Busy+Approved is NOT a green light to connect: the slot is still occupied
/// and `connect` would race a guaranteed 409. Only `Available` may connect;
/// an approval while busy keeps the auto-poll alive.
fn slot_action(capacity: &Capacity, request: &RequestState) -> SlotAction {
    match capacity {
        Capacity::Available => SlotAction::Connect,
        Capacity::Busy => match request {
            RequestState::Approved => SlotAction::WaitApproved,
            RequestState::Pending => SlotAction::WaitPending,
            RequestState::Denied => SlotAction::Denied,
            RequestState::None => SlotAction::Request,
        },
        Capacity::Offline => SlotAction::Offline,
        Capacity::Unknown => SlotAction::Unknown,
    }
}

fn set_unavailable(w: &WizardWindow, detail: String, can_request: bool) {
    w.set_p100_phase(PHASE_UNAVAILABLE);
    w.set_p100_busy(false);
    w.set_p100_waiting(false);
    w.set_p100_can_request(can_request);
    w.set_p100_request_again(false);
    w.set_p100_can_open_telegram(false);
    w.set_p100_can_record(false);
    w.set_p100_detail(detail.into());
}

#[derive(Clone)]
struct SpeechPlan {
    before: config::SttBackendCfg,
    offer: Option<Speech>,
    replacing: bool,
    voice: Option<(Speech, Arc<SavedSelection>)>,
}

impl SpeechPlan {
    fn new(cfg: &config::Config, grants: Option<&Capabilities>) -> Self {
        #[cfg(windows)]
        let offer_first_voice = grants.is_some_and(|list| !list.tts.is_empty())
            && crate::app_bootstrap::new_profile()
            && !crate::app_bootstrap::setup_completed()
            && !overlay_backend::tts::tera_usable()
            && !overlay_backend::tts::is_available();
        #[cfg(not(windows))]
        let offer_first_voice = false;
        Self::for_profile(cfg, grants, offer_first_voice)
    }

    fn for_profile(cfg: &config::Config, grants: Option<&Capabilities>, fresh: bool) -> Self {
        let offer = if cfg.has_selected_stt() {
            None
        } else {
            grants.and_then(|list| list.stt.first()).cloned()
        };
        Self {
            before: cfg.stt_backend(),
            offer,
            replacing: false,
            voice: grants
                .and_then(|list| list.tts.first())
                .filter(|_| fresh && cfg.tts_engine == "tera" && cfg.tts_voice == "tera:ru_f1")
                .and_then(|item| Some((item.clone(), Arc::new(SavedSelection::capture(cfg)?)))),
        }
    }

    fn can_replace(&self, cfg: &config::Config) -> bool {
        self.offer.is_none() && cfg.has_selected_stt() && cfg.stt_backend() == self.before
    }

    fn replacement(&self, cfg: &config::Config, grants: &Capabilities) -> Option<Self> {
        if !self.can_replace(cfg) {
            return None;
        }
        let offer = grants.stt.iter().find(|offer| {
            !matches!(&self.before, config::SttBackendCfg::Subscription { id, processor }
                if id == &offer.id && processor == &offer.processor)
        })?;
        Some(Self {
            before: self.before.clone(),
            offer: Some(offer.clone()),
            replacing: true,
            voice: None,
        })
    }

    fn show(self, w: &WizardWindow, rt: &Runtime, ru: bool) {
        w.set_p100_speech_detail(self.prompt(ru).into());
        *lock(&rt.speech_plan) = Some(self);
        w.set_p100_can_record(!rt.gigaam_running.load(Ordering::Acquire));
    }

    fn current_processor(&self, ru: bool) -> Option<&str> {
        match &self.before {
            config::SttBackendCfg::Cloud { api_key, .. } if !api_key.trim().is_empty() => {
                Some("Groq")
            }
            config::SttBackendCfg::Subscription { id, processor }
                if !id.trim().is_empty() && !processor.trim().is_empty() =>
            {
                Some(processor.as_str())
            }
            config::SttBackendCfg::Whisper { .. } => Some(text(
                ru,
                "your selected Whisper server",
                "выбранный вами сервер Whisper",
            )),
            _ => None,
        }
    }

    fn prompt(&self, ru: bool) -> String {
        let processor = self
            .offer
            .as_ref()
            .map(|offer| offer.processor.as_str())
            .or_else(|| self.current_processor(ru));
        let phrase = speech::prompt(ru);
        let mut prompt = match processor {
            Some(name) if ru => format!("Обработчик записи: {name}. Нажимая кнопку записи, вы отправляете проверочную фразу на распознавание. {phrase}"),
            Some(name) => format!("Recording processor: {name}. Pressing Record sends your verification phrase for transcription. {phrase}"),
            None => phrase.to_owned(),
        };
        if self.replacing {
            let before = self.current_processor(ru).unwrap_or("GigaAM");
            prompt.push_str(&if ru {
                format!(" Распознавание по подписке заменит текущий вариант ({before}) только после успешной проверки звука и фразы.")
            } else {
                format!(" Subscription speech will replace your current recognizer ({before}) only if the audio and phrase checks pass.")
            });
        }
        if let Some((voice, _)) = &self.voice {
            let processor = &voice.processor;
            prompt.push_str(&if ru {format!(" Эта же кнопка подключит голос: {processor} получит только тестовый текст. Вслух ничего не прозвучит.")} else {format!(" This also connects read-aloud: {processor} receives only a test sentence. Nothing will be played.")});
        }
        prompt
    }
}

fn cancel_speech(rt: &Runtime) {
    if let Some(cancel) = lock(&rt.speech_cancel).take() {
        cancel.store(true, Ordering::Release);
    }
}

fn offer_speech(w: &WizardWindow, rt: &Runtime, cfg: &config::Config, ru: bool) {
    let plan = SpeechPlan::new(cfg, lock(&rt.grants).as_ref());
    plan.show(w, rt, ru);
}

fn remember_identity(cfg: &config::Config, link: &str) -> bool {
    if (cfg.ai_provider == "subscription" && !cfg.subscription_answer_id.trim().is_empty())
        || cfg.has_subscription_stt_consent()
        || Voice::confirmed(cfg).is_some()
    {
        return p100::matches_current_identity(link);
    }
    p100::remember(link).is_ok() || p100::matches_current_identity(link)
}

fn offer_independent_services(w: &WizardWindow, rt: &Runtime, cfg: &config::Config, ru: bool) {
    let has_speech = lock(&rt.grants)
        .as_ref()
        .is_some_and(|list| !list.stt.is_empty());
    if has_speech {
        offer_speech(w, rt, cfg, ru);
    }
}

fn default_answer_slot(cfg: &config::Config) -> bool {
    cfg!(windows)
        && ((cfg.ai_provider == "cloud" && cfg.has_factory_bridge_example())
            || (cfg.ai_provider == "subscription" && cfg.subscription_answer_id.trim().is_empty()))
}

fn show_grant_choices(w: &WizardWindow, rt: &Runtime) {
    let grants = lock(&rt.grants);
    let names: Vec<SharedString> = grants
        .iter()
        .flat_map(|list| &list.answers)
        .filter(|item| item.id != "p100")
        .map(|item| item.name.as_str().into())
        .collect();
    let voices: Vec<SharedString> = grants
        .iter()
        .flat_map(|list| &list.tts)
        .map(|item| format!("{} ({})", item.name, item.processor).into())
        .collect();
    w.set_subscription_answer_names(slint::ModelRc::new(slint::VecModel::from(names)));
    w.set_subscription_voice_names(slint::ModelRc::new(slint::VecModel::from(voices)));
    w.set_subscription_voice_status(SharedString::default());
}

fn verified_answer_available(cfg: &config::Config, rt: &Runtime) -> bool {
    match cfg.ai_provider.as_str() {
        config::P100_PROVIDER => lock(&rt.model).as_deref() == Some(cfg.ai_p100_model.as_str()),
        "subscription" => {
            lock(&rt.alternative).as_deref() == Some(cfg.subscription_answer_id.as_str())
        }
        _ => false,
    }
}

fn wire_grant_choices(
    w: &WizardWindow,
    cfg: config::SharedConfig,
    state: slint_replay::app_state::SharedState,
    rt: Arc<Runtime>,
    global: Arc<AtomicBool>,
) {
    enum Selection {
        Answer(String, String),
        Voice(Voice, SavedSelection),
    }
    let weak = w.as_weak();
    w.on_subscription_choice(move |voice, index| {
        let Some(w) = weak.upgrade() else { return };
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        if w.get_p100_busy()
            || w.get_p100_speech_busy()
            || (voice && w.get_subscription_voice_busy())
            || address_in_use(&state)
            || !w.get_p100_mode()
        {
            return;
        }
        let choice = {
            let catalogue = lock(&rt.grants);
            let Some(list) = catalogue.as_ref() else {
                return;
            };
            if voice {
                let Some(offer) = list.tts.get(index) else {
                    return;
                };
                let Some(previous) = SavedSelection::capture(&cfg.read()) else {
                    return;
                };
                Selection::Voice(Voice::from(offer), previous)
            } else {
                let Some(offer) = list
                    .answers
                    .iter()
                    .filter(|entry| entry.id != "p100")
                    .nth(index)
                else {
                    return;
                };
                Selection::Answer(offer.id.clone(), offer.name.clone())
            }
        };
        let ru = cfg.read().ui_is_ru();
        let generation = if voice {
            w.set_subscription_voice_busy(true);
            w.set_subscription_voice_status(text(ru, "Checking voice…", "Проверяем голос…").into());
            rt.generation.load(Ordering::Acquire)
        } else {
            let generation = rt.generation.fetch_add(1, Ordering::AcqRel) + 1;
            rt.polling.store(false, Ordering::Release);
            rt.cancel.store(false, Ordering::Release);
            w.set_p100_busy(true);
            w.set_p100_waiting(false);
            w.set_p100_detail(
                text(
                    ru,
                    "Checking answer model…",
                    "Проверяем модель для ответов…",
                )
                .into(),
            );
            generation
        };
        let (weak, cfg, state, rt, global) = (
            weak.clone(),
            cfg.clone(),
            state.clone(),
            rt.clone(),
            global.clone(),
        );
        std::thread::spawn(move || {
            let active = || {
                current(&rt, generation, &global)
                    && state.try_lock().is_ok_and(|app| !app.timer_active)
            };
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok();
            let mut answered = None;
            let success = runtime.is_some_and(|runtime| match choice {
                Selection::Voice(voice, previous) => runtime
                    .block_on(voice.verify_sample(|| active() && previous.is_current(&cfg.read())))
                    .is_some_and(|verified| active() && verified.persist(&cfg, &previous)),
                Selection::Answer(id, name) => {
                    if runtime
                        .block_on(ai::probe_and_select_subscription_answer(&cfg, &id, active))
                        .is_err()
                    {
                        return false;
                    }
                    answered = Some((id, name));
                    true
                }
            });
            post(&weak, move |w| {
                if voice {
                    w.set_subscription_voice_busy(false);
                    if success {
                        crate::tile_copy::stop_read_aloud();
                        crate::tile_copy::refresh_speak_availability();
                    }
                    let status = if !current(&rt, generation, &global) {
                        ""
                    } else if success {
                        text(
                            ru,
                            "Voice verified. Read aloud starts only when you ask.",
                            "Голос проверен. Чтение вслух начнётся только по вашей команде.",
                        )
                    } else {
                        text(
                            ru,
                            "Voice check failed. Your previous voice was kept.",
                            "Не удалось проверить голос. Предыдущий голос сохранён.",
                        )
                    };
                    w.set_subscription_voice_status(status.into());
                    return;
                }
                if !current(&rt, generation, &global) {
                    return;
                }
                w.set_p100_busy(false);
                if !success {
                    w.set_p100_detail(
                        text(
                            ru,
                            "Verification failed. Your previous settings were kept.",
                            "Проверка не прошла. Предыдущие настройки сохранены.",
                        )
                        .into(),
                    );
                } else if let Some((id, name)) = answered {
                    *lock(&rt.model) = None;
                    *lock(&rt.alternative) = Some(id);
                    set_form(w);
                    w.set_p100_model(SharedString::default());
                    w.set_p100_probe_answer(SharedString::default());
                    w.set_p100_phase(PHASE_MODEL_READY);
                    w.set_p100_text_only_option(true);
                    w.set_p100_detail(
                        if ru {
                            format!("Проверено. Теперь отвечает: {name}.")
                        } else {
                            format!("Verified. Your answer model is now {name}.")
                        }
                        .into(),
                    );
                    offer_speech(w, &rt, &cfg.read(), ru);
                }
            });
        });
    });
}

fn set_model_ready(
    w: &WizardWindow,
    rt: &Runtime,
    cfg: &config::Config,
    ru: bool,
    model: &str,
    answer: &str,
) {
    rt.approved.store(false, Ordering::Release);
    w.set_p100_text_only_option(verified_answer_available(cfg, rt));
    w.set_p100_phase(PHASE_MODEL_READY);
    w.set_p100_busy(false);
    w.set_p100_waiting(false);
    w.set_p100_can_request(false);
    w.set_p100_request_again(false);
    w.set_p100_can_open_telegram(false);
    w.set_p100_can_record(!rt.gigaam_running.load(Ordering::Acquire));
    w.set_p100_model(model.into());
    let ready = text(
        ru,
        "The verified Ninitux AI connection is saved. Record the verification phrase.",
        "Подключение к Ninitux AI проверено и сохранено. Запишите проверочную фразу.",
    );
    w.set_p100_detail(ready.into());
    if !answer.is_empty() {
        let label = text(ru, "Ninitux AI answered:", "Ninitux AI ответил:");
        w.set_p100_probe_answer(format!("{label} {answer}").into());
    }
    offer_speech(w, rt, cfg, ru);
}

fn record_available(w: &WizardWindow, rt: &Runtime) {
    if w.get_p100_phase() == PHASE_MODEL_READY {
        w.set_p100_can_record(!rt.gigaam_running.load(Ordering::Acquire));
    }
}

fn start_status(
    weak: Window,
    cfg: config::SharedConfig,
    state: slint_replay::app_state::SharedState,
    rt: Arc<Runtime>,
    global: Arc<AtomicBool>,
    link: String,
    ru: bool,
) {
    let Some(w) = weak.upgrade() else {
        return;
    };
    let link = link.trim().to_string();
    if !p100::valid_link(&link) {
        set_form(&w);
        w.set_p100_detail(
            text(
                ru,
                "This is not a Ninitux subscription link. Copy the personal link from your subscription page.",
                "Это не ссылка подписки Ninitux. Скопируйте личную ссылку со страницы подписки.",
            )
            .into(),
        );
        return;
    }
    let generation = rt.generation.fetch_add(1, Ordering::AcqRel) + 1;
    rt.cancel.store(false, Ordering::Release);
    cancel_speech(&rt);
    rt.polling.store(false, Ordering::Release);
    rt.connecting.store(false, Ordering::Release);
    rt.approved.store(false, Ordering::Release);
    *lock(&rt.link) = Some(link.clone());
    *lock(&rt.grants) = None;
    *lock(&rt.alternative) = None;
    show_grant_choices(&w, &rt);
    *lock(&rt.speech_plan) = None;
    *lock(&rt.route_before) = Some(cfg.read().clone());
    rt.replace_confirmed.store(false, Ordering::Release);
    *lock(&rt.telegram) = None;
    *lock(&rt.model) = None;
    w.set_p100_link(SharedString::default());
    set_busy(&w);
    w.set_p100_speech_busy(rt.gigaam_running.load(Ordering::Acquire));
    w.set_p100_model(SharedString::default());
    w.set_p100_probe_answer(SharedString::default());
    w.set_p100_answer(SharedString::default());
    w.set_p100_speech_detail(SharedString::default());
    w.set_p100_detail(
        text(
            ru,
            "Checking the Ninitux subscription…",
            "Проверяем подписку Ninitux…",
        )
        .into(),
    );
    let (worker_weak, worker_cfg, worker_state, worker_rt, worker_global) = (
        weak.clone(),
        cfg.clone(),
        state.clone(),
        rt.clone(),
        global.clone(),
    );
    std::thread::spawn(move || {
        let catalogue = p100::subscriber_catalogue(&link);
        let (catalogue, outcome) = match catalogue {
            Ok(grants) if p100::catalogue_allows_p100(grants.as_ref()) => {
                (grants, p100::status(&link))
            }
            Ok(grants) => (grants, Err(SetupError::NotGranted)),
            Err(error) => (None, Err(error)),
        };
        if !current(&worker_rt, generation, &worker_global) {
            return;
        }
        let accepted = catalogue.is_some() || outcome.is_ok();
        let remembered = accepted && remember_identity(&worker_cfg.read(), &link);
        if !current(&worker_rt, generation, &worker_global) {
            return;
        }
        match outcome {
            Ok(status) => {
                post(&worker_weak, move |w| {
                    if !current(&worker_rt, generation, &worker_global) {
                        return;
                    }
                    *lock(&worker_rt.grants) = catalogue.filter(|_| remembered);
                    show_grant_choices(w, &worker_rt);
                    apply_status(
                        w,
                        &worker_cfg,
                        &worker_state,
                        &worker_rt,
                        &worker_global,
                        &link,
                        generation,
                        ru,
                        status,
                        remembered,
                    );
                    if !w.get_p100_busy() {
                        offer_independent_services(w, &worker_rt, &worker_cfg.read(), ru);
                    }
                });
            }
            Err(error) => {
                let busy = matches!(error, SetupError::Busy);
                let message = setup_error_text(&error, ru);
                post(&worker_weak, move |w| {
                    if !current(&worker_rt, generation, &worker_global) {
                        return;
                    }
                    if busy {
                        set_busy_state(w, ru);
                    } else {
                        set_unavailable(w, message, false);
                    }
                    *lock(&worker_rt.grants) = catalogue.filter(|_| remembered);
                    show_grant_choices(w, &worker_rt);
                    offer_independent_services(w, &worker_rt, &worker_cfg.read(), ru);
                });
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn apply_status(
    w: &WizardWindow,
    cfg: &config::SharedConfig,
    state: &slint_replay::app_state::SharedState,
    rt: &Arc<Runtime>,
    global: &Arc<AtomicBool>,
    link: &str,
    generation: u64,
    ru: bool,
    status: p100::Status,
    remembered: bool,
) {
    if !current(rt, generation, global) {
        return;
    }
    if matches!(status.state, Capacity::Offline | Capacity::Unknown) {
        p100::record_unavailable();
    }
    if !status.model.trim().is_empty() {
        w.set_p100_model(status.model.trim().into());
    }
    let mut note = String::new();
    if !remembered {
        note.push_str(remember_note(false, ru));
    }
    match slot_action(&status.state, &status.request_state) {
        SlotAction::Connect => {
            set_busy(w);
            w.set_p100_detail(
                format!(
                    "{}{}",
                    text(
                        ru,
                        "The Ninitux AI server is free. Checking the model answer…",
                        "Сервер Ninitux AI свободен. Проверяем ответ модели…",
                    ),
                    note
                )
                .into(),
            );
            connect_now(
                w.as_weak(),
                cfg,
                state,
                rt,
                global,
                link.to_string(),
                generation,
                ru,
            );
        }
        SlotAction::WaitApproved => {
            set_approved_waiting(w, rt, ru, &note);
            start_poll(
                w.as_weak(),
                cfg.clone(),
                state.clone(),
                rt.clone(),
                global.clone(),
                PollTarget {
                    link: link.to_string(),
                    generation,
                },
                ru,
            );
        }
        SlotAction::WaitPending => {
            let detail = format!(
                "{}{}",
                text(
                    ru,
                    "Access request sent. The owner decides in Telegram.",
                    "Заявка отправлена. Решение принимают в Telegram.",
                ),
                note
            );
            set_pending(w, rt, &detail);
            start_poll(
                w.as_weak(),
                cfg.clone(),
                state.clone(),
                rt.clone(),
                global.clone(),
                PollTarget {
                    link: link.to_string(),
                    generation,
                },
                ru,
            );
        }
        SlotAction::Request => {
            rt.approved.store(false, Ordering::Release);
            set_busy_state(w, ru);
        }
        SlotAction::Denied => {
            rt.approved.store(false, Ordering::Release);
            set_denied(w, ru);
        }
        SlotAction::Offline => {
            set_unavailable(
                w,
                format!(
                    "{}{}",
                    text(
                        ru,
                        "The Ninitux AI answer model is unavailable. Your subscription is saved. Try again later.",
                        "Модель Ninitux AI для ответов сейчас недоступна. Подписка сохранена. Повторите проверку позже.",
                    ),
                    note
                ),
                false);
        }
        SlotAction::Unknown => {
            set_unavailable(
                w,
                format!(
                    "{}{}",
                    text(
                        ru,
                        "Ninitux AI status is unknown. Check again.",
                        "Статус Ninitux AI неизвестен. Проверьте ещё раз.",
                    ),
                    note
                ),
                false,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_approved_status(
    w: &WizardWindow,
    cfg: &config::SharedConfig,
    state: &slint_replay::app_state::SharedState,
    rt: &Arc<Runtime>,
    global: &Arc<AtomicBool>,
    link: &str,
    generation: u64,
    ru: bool,
    status: p100::Status,
) {
    if !current(rt, generation, global) {
        return;
    }
    rt.approved.store(true, Ordering::Release);
    match slot_action(&status.state, &status.request_state) {
        SlotAction::Connect | SlotAction::WaitPending | SlotAction::Denied => {
            apply_status(
                w, cfg, state, rt, global, link, generation, ru, status, true,
            );
        }
        // The owner approved, but a status that still reports Busy (even with
        // no request row yet) must wait and keep polling, never connect.
        SlotAction::WaitApproved | SlotAction::Request => {
            set_approved_waiting(w, rt, ru, "");
            start_poll(
                w.as_weak(),
                cfg.clone(),
                state.clone(),
                rt.clone(),
                global.clone(),
                PollTarget {
                    link: link.to_string(),
                    generation,
                },
                ru,
            );
        }
        SlotAction::Offline | SlotAction::Unknown => {
            let suffix = format!(
                " {}",
                text(
                    ru,
                    "The Ninitux AI server did not answer. Checking again shortly.",
                    "Сервер Ninitux AI не ответил. Повторим проверку чуть позже.",
                )
            );
            set_approved_waiting(w, rt, ru, &suffix);
            start_poll(
                w.as_weak(),
                cfg.clone(),
                state.clone(),
                rt.clone(),
                global.clone(),
                PollTarget {
                    link: link.to_string(),
                    generation,
                },
                ru,
            );
        }
    }
}

struct PollTarget {
    link: String,
    generation: u64,
}

fn start_poll(
    weak: Window,
    cfg: config::SharedConfig,
    state: slint_replay::app_state::SharedState,
    rt: Arc<Runtime>,
    global: Arc<AtomicBool>,
    PollTarget { link, generation }: PollTarget,
    ru: bool,
) {
    if rt.polling.swap(true, Ordering::AcqRel) {
        return;
    }
    let (worker_weak, worker_cfg, worker_state, worker_rt, worker_global) =
        (weak.clone(), cfg, state, rt.clone(), global.clone());
    std::thread::spawn(move || {
        loop {
            if !current(&worker_rt, generation, &worker_global) {
                break;
            }
            std::thread::sleep(POLL_INTERVAL);
            if !current(&worker_rt, generation, &worker_global) {
                break;
            }
            match p100::status(&link) {
                Ok(status) => {
                    if !current(&worker_rt, generation, &worker_global) {
                        break;
                    }
                    let model = status.model.trim().to_string();
                    if !model.is_empty() {
                        let rt = worker_rt.clone();
                        let global = worker_global.clone();
                        post(&worker_weak, move |w| {
                            if current(&rt, generation, &global) {
                                w.set_p100_model(model.into());
                            }
                        });
                    }
                    match slot_action(&status.state, &status.request_state) {
                        SlotAction::Connect => {
                            // The connect worker may fail with Busy and start a
                            // fresh approved-wait poll; release the flag first.
                            worker_rt.polling.store(false, Ordering::Release);
                            let link = link.clone();
                            let cfg = worker_cfg.clone();
                            let state = worker_state.clone();
                            let rt = worker_rt.clone();
                            let global = worker_global.clone();
                            post(&worker_weak, move |w| {
                                if !current(&rt, generation, &global) {
                                    return;
                                }
                                set_busy(w);
                                w.set_p100_detail(
                                    text(
                                        ru,
                                        "The Ninitux AI server is free. Checking the model answer…",
                                        "Сервер Ninitux AI свободен. Проверяем ответ модели…",
                                    )
                                    .into(),
                                );
                                connect_now(
                                    w.as_weak(),
                                    &cfg,
                                    &state,
                                    &rt,
                                    &global,
                                    link,
                                    generation,
                                    ru,
                                );
                            });
                            break;
                        }
                        SlotAction::WaitApproved => {
                            let rt = worker_rt.clone();
                            let global = worker_global.clone();
                            post(&worker_weak, move |w| {
                                if current(&rt, generation, &global) {
                                    set_approved_waiting(w, &rt, ru, "");
                                }
                            });
                        }
                        SlotAction::WaitPending => {
                            worker_rt.approved.store(false, Ordering::Release);
                            let detail = text(
                                ru,
                                "The Ninitux AI server is still busy. The access request is waiting for the owner's decision in Telegram.",
                                "Сервер Ninitux AI всё ещё занят. Заявка ждёт решения владельца в Telegram.",
                            )
                            .to_string();
                            let rt = worker_rt.clone();
                            let global = worker_global.clone();
                            post(&worker_weak, move |w| {
                                if current(&rt, generation, &global) {
                                    set_pending(w, &rt, &detail);
                                }
                            });
                        }
                        SlotAction::Request => {
                            if worker_rt.approved.load(Ordering::Acquire) {
                                let rt = worker_rt.clone();
                                let global = worker_global.clone();
                                post(&worker_weak, move |w| {
                                    if current(&rt, generation, &global) {
                                        set_approved_waiting(w, &rt, ru, "");
                                    }
                                });
                            } else {
                                worker_rt.approved.store(false, Ordering::Release);
                                let rt = worker_rt.clone();
                                let global = worker_global.clone();
                                post(&worker_weak, move |w| {
                                    if current(&rt, generation, &global) {
                                        set_busy_state(w, ru);
                                        w.set_p100_request_again(true);
                                    }
                                });
                                break;
                            }
                        }
                        SlotAction::Denied => {
                            worker_rt.approved.store(false, Ordering::Release);
                            let rt = worker_rt.clone();
                            let global = worker_global.clone();
                            post(&worker_weak, move |w| {
                                if current(&rt, generation, &global) {
                                    set_denied(w, ru);
                                }
                            });
                            break;
                        }
                        SlotAction::Offline | SlotAction::Unknown => {
                            let approved = worker_rt.approved.load(Ordering::Acquire);
                            let detail = if approved {
                                format!(
                                    "{} {}",
                                    approved_wait_text(ru),
                                    text(
                                        ru,
                                        "The Ninitux AI server did not answer. Checking again shortly.",
                                        "Сервер Ninitux AI не ответил. Повторим проверку чуть позже.",
                                    )
                                )
                            } else {
                                text(
                                    ru,
                                    "The Ninitux AI server did not answer. The request stays active; checking again shortly.",
                                    "Сервер Ninitux AI не ответил. Заявка остаётся активной; проверим ещё раз чуть позже.",
                                )
                                .to_string()
                            };
                            let rt = worker_rt.clone();
                            let global = worker_global.clone();
                            post(&worker_weak, move |w| {
                                if current(&rt, generation, &global) {
                                    set_pending(w, &rt, &detail);
                                }
                            });
                        }
                    }
                }
                Err(error) => {
                    if !setup_error_retryable(&error) {
                        let message = setup_error_text(&error, ru);
                        let rt = worker_rt.clone();
                        let global = worker_global.clone();
                        post(&worker_weak, move |w| {
                            if current(&rt, generation, &global) {
                                set_unavailable(w, message, false);
                            }
                        });
                        break;
                    }
                    let approved = worker_rt.approved.load(Ordering::Acquire);
                    let message = setup_error_text(&error, ru);
                    let detail = if approved {
                        format!("{} {}", approved_wait_text(ru), message)
                    } else {
                        message
                    };
                    let rt = worker_rt.clone();
                    let global = worker_global.clone();
                    post(&worker_weak, move |w| {
                        if current(&rt, generation, &global) {
                            set_pending(w, &rt, &detail);
                        }
                    });
                }
            }
        }
        if worker_rt.generation.load(Ordering::Acquire) == generation {
            worker_rt.polling.store(false, Ordering::Release);
        }
    });
}

struct Activated {
    model: String,
    answer: String,
}

enum ConnectFailure {
    Busy,
    Offline,
    NoAnswer,
    KeepVision,
    Race,
    CallActive,
    Save,
    Readback,
}

#[allow(clippy::too_many_arguments)]
fn connect_now(
    weak: Window,
    cfg: &config::SharedConfig,
    state: &slint_replay::app_state::SharedState,
    rt: &Arc<Runtime>,
    global: &Arc<AtomicBool>,
    link: String,
    generation: u64,
    ru: bool,
) {
    if !current(rt, generation, global) {
        return;
    }
    let Some(w) = weak.upgrade() else {
        return;
    };
    let before = cfg.read().clone();
    let same_p100 = before.ai_provider == config::P100_PROVIDER
        && before.ai_p100_model == w.get_p100_model().as_str();
    if !default_answer_slot(&before) && !same_p100 && !rt.replace_confirmed.load(Ordering::Acquire)
    {
        set_form(&w);
        w.set_p100_phase(PHASE_CONFIRM_MODEL);
        let model = before.ai_endpoint(false).model;
        w.set_p100_detail(if ru {
            format!("Сейчас отвечает: {model}. Модель изменится только по вашему выбору и после успешной проверки Ninitux AI.")
        } else {
            format!("Current answer model: {model}. The model changes only if you select Ninitux AI and it answers successfully.")
        }.into());
        *lock(&rt.route_before) = Some(before);
        return;
    }
    if rt.connecting.swap(true, Ordering::AcqRel) {
        return;
    }
    let (worker_weak, worker_cfg, worker_state, worker_rt, worker_global) = (
        weak.clone(),
        cfg.clone(),
        state.clone(),
        rt.clone(),
        global.clone(),
    );
    std::thread::spawn(move || {
        let outcome = connect_and_verify(
            &worker_cfg,
            &worker_state,
            &worker_rt,
            &worker_global,
            &link,
            generation,
        );
        worker_rt.connecting.store(false, Ordering::Release);
        if !current(&worker_rt, generation, &worker_global) {
            return;
        }
        match outcome {
            Ok(done) => {
                *lock(&worker_rt.model) = Some(done.model.clone());
                if cfg!(windows)
                    && !worker_cfg.read().has_selected_stt()
                    && lock(&worker_rt.grants)
                        .as_ref()
                        .is_none_or(|list| list.stt.is_empty() && list.tts.is_empty())
                {
                    start_gigaam(
                        worker_weak.clone(),
                        worker_cfg.clone(),
                        worker_state.clone(),
                        worker_rt.clone(),
                        worker_global.clone(),
                        generation,
                        ru,
                    );
                }
                let (model, answer) = (done.model, done.answer);
                let rt = worker_rt.clone();
                post(&worker_weak, move |w| {
                    if current(&rt, generation, &worker_global) {
                        set_model_ready(w, &rt, &worker_cfg.read(), ru, &model, &answer);
                    }
                });
            }
            Err(ConnectFailure::Busy) => {
                let approved = worker_rt.approved.load(Ordering::Acquire);
                let rt = worker_rt;
                let global = worker_global;
                let cfg = worker_cfg;
                let state = worker_state;
                let link = link;
                post(&worker_weak, move |w| {
                    if !current(&rt, generation, &global) {
                        return;
                    }
                    if approved {
                        set_approved_waiting(w, &rt, ru, "");
                        start_poll(
                            w.as_weak(),
                            cfg,
                            state,
                            rt.clone(),
                            global.clone(),
                            PollTarget { link, generation },
                            ru,
                        );
                    } else {
                        set_busy_state(w, ru);
                        w.set_p100_request_again(true);
                    }
                });
            }
            Err(ConnectFailure::Offline) => {
                post(&worker_weak, move |w| {
                    if current(&worker_rt, generation, &worker_global) {
                        set_unavailable(
                            w,
                            text(
                                ru,
                                "The Ninitux AI server did not answer. The previous working setup is unchanged.",
                                "Сервер Ninitux AI не ответил. Предыдущая рабочая настройка не изменилась.",
                            )
                            .to_string(),
                            false);
                    }
                });
            }
            Err(ConnectFailure::NoAnswer) => {
                post(&worker_weak, move |w| {
                    if current(&worker_rt, generation, &worker_global) {
                        set_unavailable(
                            w,
                            text(
                                ru,
                                "The model did not answer. The previous working setup is unchanged.",
                                "Модель не ответила. Предыдущая рабочая настройка не изменилась.",
                            )
                            .to_string(),
                            false);
                    }
                });
            }
            Err(ConnectFailure::KeepVision) => {
                post(&worker_weak, move |w| {
                    if current(&worker_rt, generation, &worker_global) {
                        set_unavailable(w, text(ru, "Choose a separate screenshot model in AI settings before switching to Ninitux AI. Your settings were kept.", "Сначала выберите отдельную модель для скриншотов в настройках ИИ. Настройки не изменены.").into(), false);
                    }
                });
            }
            Err(ConnectFailure::Race) => {
                post(&worker_weak, move |w| {
                    if current(&worker_rt, generation, &worker_global) {
                        set_unavailable(
                            w,
                            text(
                                ru,
                                "Model settings changed during the check. Run the check again.",
                                "Настройки модели изменились во время проверки. Запустите проверку ещё раз.",
                            )
                            .to_string(),
                            false);
                    }
                });
            }
            Err(ConnectFailure::CallActive) => {
                post(&worker_weak, move |w| {
                    if current(&worker_rt, generation, &worker_global) {
                        set_unavailable(
                            w,
                            text(
                                ru,
                                "Finish the current call before switching the model.",
                                "Завершите текущий созвон перед сменой модели.",
                            )
                            .to_string(),
                            false,
                        );
                    }
                });
            }
            Err(ConnectFailure::Save) => {
                post(&worker_weak, move |w| {
                    if current(&worker_rt, generation, &worker_global) {
                        set_unavailable(
                            w,
                            text(
                                ru,
                                "Could not save the verified connection. The previous setup is unchanged.",
                                "Не удалось сохранить проверенное подключение. Предыдущая настройка не изменилась.",
                            )
                            .to_string(),
                            false);
                    }
                });
            }
            Err(ConnectFailure::Readback) => {
                post(&worker_weak, move |w| {
                    if current(&worker_rt, generation, &worker_global) {
                        set_unavailable(
                            w,
                            text(
                                ru,
                                "The saved Ninitux AI connection did not read back correctly. Run the check again.",
                                "Сохранённое подключение Ninitux AI не подтвердилось. Запустите проверку ещё раз.",
                            )
                            .to_string(),
                            false);
                    }
                });
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn connect_and_verify(
    cfg: &config::SharedConfig,
    state: &slint_replay::app_state::SharedState,
    rt: &Runtime,
    global: &AtomicBool,
    link: &str,
    generation: u64,
) -> Result<Activated, ConnectFailure> {
    if !current(rt, generation, global) {
        return Err(ConnectFailure::Race);
    }
    if address_in_use(state) {
        return Err(ConnectFailure::CallActive);
    }
    let before = lock(&rt.route_before).clone().ok_or(ConnectFailure::Race)?;
    if !cfg.read().same_p100_route(&before) {
        return Err(ConnectFailure::Race);
    }
    if before.deep_lock || deep_lock::deep_lock_active() {
        return Err(ConnectFailure::Race);
    }
    let connection = match p100::connect(link) {
        Ok(connection) => connection,
        Err(_) => {
            return match p100::status(link) {
                Ok(status) => {
                    if before.ai_provider == config::P100_PROVIDER
                        && current(rt, generation, global)
                    {
                        let _ = p100::record_status(&status);
                    }
                    match status.state {
                        Capacity::Busy => Err(ConnectFailure::Busy),
                        Capacity::Offline => Err(ConnectFailure::Offline),
                        _ => Err(ConnectFailure::NoAnswer),
                    }
                }
                Err(_) => {
                    if before.ai_provider == config::P100_PROVIDER
                        && current(rt, generation, global)
                    {
                        p100::record_unavailable();
                    }
                    Err(ConnectFailure::NoAnswer)
                }
            };
        }
    };
    if connection.base_url.trim().is_empty()
        || connection.model.trim().is_empty()
        || !safe_base_url(&connection.base_url)
    {
        return Err(ConnectFailure::NoAnswer);
    }
    if before.ai_provider == config::P100_PROVIDER
        && before.ai_p100_model != connection.model
        && !rt.replace_confirmed.load(Ordering::Acquire)
    {
        return Err(ConnectFailure::Race);
    }
    if !current(rt, generation, global) {
        return Err(ConnectFailure::Race);
    }
    // Build the complete named P100 route on a private clone first WITHOUT
    // mutating global P100 LiveState before confirmation, probe, and save_route.
    let mut candidate = cfg.read().clone();
    candidate
        .set_guided_p100_route(
            &connection.base_url,
            &connection.model,
            &connection.access_token,
        )
        .map_err(|_| ConnectFailure::KeepVision)?;
    let mut resolved = candidate.ai_endpoint(false);
    let expected_base = expected_base_url(&connection.base_url);
    if resolved.is_local
        || resolved.protocol != AiProtocol::OpenAiCompatible
        || resolved.base_url != expected_base
        || resolved.bearer != connection.access_token.trim()
    {
        return Err(ConnectFailure::NoAnswer);
    }
    // Probe the candidate's advertised model explicitly without touching global LiveState.
    resolved.model = connection.model.clone();
    let answer = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()
        .and_then(|runtime| {
            runtime
                .block_on(ai::probe_compatible_answer(&resolved))
                .ok()
        })
        .map(|answer| answer.trim().to_string())
        .filter(|answer| !answer.is_empty())
        .ok_or(ConnectFailure::NoAnswer)?;
    if !current(rt, generation, global) {
        return Err(ConnectFailure::Race);
    }
    save_route(cfg, state, &before, &connection, || {
        current(rt, generation, global)
    })?;
    if !current(rt, generation, global) {
        return Err(ConnectFailure::Race);
    }
    if connection.base_url.trim() == config::P100_RELEASE_BASE_URL {
        p100::record_connected(&connection.model);
    }
    // Read back through the same resolver the normal ask path uses.
    let live = cfg.read();
    let endpoint = live.ai_endpoint(false);
    if endpoint.is_local
        || endpoint.protocol != AiProtocol::OpenAiCompatible
        || endpoint.base_url != expected_base
        || endpoint.model != connection.model
        || endpoint.bearer != connection.access_token.trim()
    {
        drop(live);
        return Err(ConnectFailure::Readback);
    }
    drop(live);
    Ok(Activated {
        model: connection.model,
        answer: short_answer(&answer),
    })
}

fn save_route(
    cfg: &config::SharedConfig,
    state: &slint_replay::app_state::SharedState,
    before: &config::Config,
    connection: &p100::Connection,
    can_commit: impl Fn() -> bool,
) -> Result<(), ConnectFailure> {
    if address_in_use(state) {
        return Err(ConnectFailure::CallActive);
    }
    let mut current = cfg.write();
    if current.deep_lock || deep_lock::deep_lock_active() || !current.same_p100_route(before) {
        return Err(ConnectFailure::Race);
    }
    let mut next = current.clone();
    next.set_guided_p100_route(
        &connection.base_url,
        &connection.model,
        &connection.access_token,
    )
    .map_err(|_| ConnectFailure::KeepVision)?;
    if !can_commit() {
        return Err(ConnectFailure::Race);
    }
    if let Err(error) = config::save(&next) {
        eprintln!("[overlay-host] guided P100: config save failed: {error:#}");
        return Err(ConnectFailure::Save);
    }
    *current = next;
    Ok(())
}

fn gigaam_present(saved: &str) -> bool {
    let saved = Path::new(saved.trim());
    if !saved.as_os_str().is_empty() && local_ai::gigaam_model_present(saved) {
        return true;
    }
    local_ai::gigaam_model_present(&local_ai::gigaam_default_dir(&local_ai::default_root()))
}

fn start_gigaam(
    weak: Window,
    cfg: config::SharedConfig,
    state: slint_replay::app_state::SharedState,
    rt: Arc<Runtime>,
    global: Arc<AtomicBool>,
    generation: u64,
    ru: bool,
) {
    if !ru
        || !current(&rt, generation, &global)
        || rt.gigaam_running.load(Ordering::Acquire)
        || rt.gigaam_started.swap(true, Ordering::AcqRel)
    {
        return;
    }
    let saved = cfg.read().stt_gigaam_dir.clone();
    if gigaam_present(&saved) {
        post(&weak, move |w| {
            w.set_p100_speech_busy(false);
            w.set_p100_speech_detail(
                text(
                    ru,
                    "Local Russian speech (GigaAM) is already installed.",
                    "Локальная русская речь (GigaAM) уже установлена.",
                )
                .into(),
            );
        });
        record_available_after(weak, rt);
        return;
    }
    rt.gigaam_running.store(true, Ordering::Release);
    post(&weak, move |w| {
        w.set_p100_speech_busy(true);
        w.set_p100_speech_detail(
            text(
                ru,
                "Preparing local Russian speech (GigaAM)…",
                "Готовим локальную русскую речь (GigaAM)…",
            )
            .into(),
        );
    });
    let (worker_weak, worker_cfg, worker_state, worker_rt, worker_global) =
        (weak.clone(), cfg, state, rt.clone(), global.clone());
    std::thread::spawn(move || {
        let progress = |event: Progress| {
            if !current(&worker_rt, generation, &worker_global) {
                return;
            }
            let Some(line) = progress_caption(&event, ru) else {
                return;
            };
            let weak = worker_weak.clone();
            let rt = worker_rt.clone();
            let global = worker_global.clone();
            post(&weak, move |w| {
                if current(&rt, generation, &global) {
                    w.set_p100_speech_detail(line.into());
                }
            });
        };
        let outcome = speech::prepare_russian_gigaam(
            &worker_cfg,
            &worker_state,
            &worker_rt.cancel,
            ru,
            &progress,
        );
        worker_rt.gigaam_running.store(false, Ordering::Release);
        let message = match outcome {
            Ok(_) => text(
                ru,
                "GigaAM is downloaded and ready for the speech test.",
                "GigaAM загружена и готова к проверке речи.",
            ),
            Err(error)
                if error.contains("отмен") || error.to_ascii_lowercase().contains("cancel") =>
            {
                text(
                    ru,
                    "GigaAM preparation was cancelled. The speech test will retry it.",
                    "Подготовка GigaAM отменена. При проверке речи она запустится снова.",
                )
            }
            Err(_) => text(
                ru,
                "GigaAM will be prepared during the speech test.",
                "GigaAM подготовим при проверке речи.",
            ),
        };
        let rt = worker_rt.clone();
        let global = worker_global.clone();
        post(&worker_weak, move |w| {
            if !rt.gigaam_running.load(Ordering::Acquire) {
                w.set_p100_speech_busy(false);
            }
            if current(&rt, generation, &global) {
                w.set_p100_speech_detail(message.into());
                record_available(w, &rt);
            }
        });
    });
}

fn record_available_after(weak: Window, rt: Arc<Runtime>) {
    let generation = rt.generation.load(Ordering::Acquire);
    post(&weak, move |w| {
        if rt.generation.load(Ordering::Acquire) == generation {
            record_available(w, &rt);
        }
    });
}

fn start_speech(
    weak: Window,
    cfg: config::SharedConfig,
    state: slint_replay::app_state::SharedState,
    rt: Arc<Runtime>,
    global: Arc<AtomicBool>,
    ru: bool,
) {
    if rt.gigaam_running.load(Ordering::Acquire) {
        post(&weak, move |w| {
            w.set_p100_speech_detail(
                text(
                    ru,
                    "Wait for the GigaAM preparation to finish, or cancel and record later.",
                    "Дождитесь окончания подготовки GigaAM или отмените и запишите позже.",
                )
                .into(),
            );
        });
        return;
    }
    let Some(w) = weak.upgrade() else {
        return;
    };
    let Some(plan) = lock(&rt.speech_plan).clone() else {
        return;
    };
    if !w.get_p100_can_record() || w.get_p100_busy() {
        return;
    }
    if cfg.read().stt_backend() != plan.before {
        offer_speech(&w, &rt, &cfg.read(), ru);
        return;
    }
    let generation = rt.generation.fetch_add(1, Ordering::AcqRel) + 1;
    rt.polling.store(false, Ordering::Release);
    cancel_speech(&rt);
    let speech_cancel = Arc::new(AtomicBool::new(false));
    *lock(&rt.speech_cancel) = Some(speech_cancel.clone());
    rt.cancel.store(false, Ordering::Release);
    w.set_p100_phase(PHASE_SPEECH);
    w.set_p100_busy(true);
    w.set_p100_waiting(false);
    w.set_p100_can_record(false);
    w.set_p100_can_request(false);
    w.set_p100_request_again(false);
    w.set_p100_speech_busy(false);
    w.set_p100_text_only_option(false);
    w.set_p100_detail(speech::prompt(ru).into());
    w.set_p100_speech_detail(SharedString::default());
    let (worker_weak, worker_cfg, worker_state, worker_rt, worker_global) =
        (weak.clone(), cfg, state, rt.clone(), global.clone());
    std::thread::spawn(move || {
        let progress = |event: Progress| {
            if !current(&worker_rt, generation, &worker_global) {
                return;
            }
            let Some(line) = progress_caption(&event, ru) else {
                return;
            };
            let weak = worker_weak.clone();
            let rt = worker_rt.clone();
            let global = worker_global.clone();
            post(&weak, move |w| {
                if current(&rt, generation, &global) {
                    w.set_p100_speech_detail(line.into());
                }
            });
        };
        let outcome = match &plan.offer {
            Some(offer) => speech::verify_subscription(
                &worker_cfg,
                &worker_state,
                &speech_cancel,
                ru,
                &progress,
                speech::SubscriptionConsent {
                    offer,
                    before: &plan.before,
                    replacing: plan.replacing,
                },
            ),
            None => speech::verify_p100(
                &worker_cfg,
                &worker_state,
                &speech_cancel,
                ru,
                &progress,
                &plan.before,
            ),
        };
        match outcome {
            Ok(verified) => {
                let voice_status = plan.voice.as_ref().map(|(offer, previous)| {
                    let active = || {
                        current(&worker_rt, generation, &worker_global)
                            && !speech_cancel.load(Ordering::Acquire)
                            && previous.is_current(&worker_cfg.read())
                            && !address_in_use(&worker_state)
                    };
                    if !active() {
                        return false;
                    }
                    let checked = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .ok()
                        .and_then(|runtime| {
                            runtime.block_on(Voice::from(offer).verify_sample(active))
                        });
                    checked.is_some_and(|voice| active() && voice.persist(&worker_cfg, previous))
                });
                let voice_note = match voice_status {
                    Some(true) => text(
                        ru,
                        " The voice is ready for on-demand playback.",
                        " Голос подключён для чтения по команде.",
                    ),
                    Some(false) => text(
                        ru,
                        " The voice was not connected. You can still receive text answers.",
                        " Голос не подключён. Текстовые ответы по-прежнему доступны.",
                    ),
                    None => "",
                };
                if voice_status == Some(true) {
                    post(&worker_weak, |_| {
                        crate::tile_copy::stop_read_aloud();
                        crate::tile_copy::refresh_speak_availability();
                    });
                }
                let live = worker_cfg.read().clone();
                let expected = lock(&worker_rt.model).clone();
                let endpoint = live.ai_endpoint(false);
                let route_ok = live.ai_provider == config::P100_PROVIDER
                    && !endpoint.is_local
                    && endpoint.protocol == AiProtocol::OpenAiCompatible
                    && expected
                        .as_deref()
                        .is_some_and(|model| endpoint.model.as_str() == model);
                if !current(&worker_rt, generation, &worker_global) {
                    return;
                }
                if expected.is_none() {
                    if let Some(id) = lock(&worker_rt.alternative).clone() {
                        if live.ai_provider == "subscription" && live.subscription_answer_id == id {
                            let rt = worker_rt.clone();
                            let global = worker_global.clone();
                            post(&worker_weak, move |w| {
                                if !current(&rt, generation, &global) {
                                    return;
                                }
                                set_form(w);
                                w.set_p100_phase(11);
                                w.set_p100_detail(text(ru,"Model, speech and system audio verified. Press F9 for an answer during a call.","Модель, распознавание и системный звук проверены. Во время созвона нажмите F9 для ответа.").into());
                                w.set_p100_speech_detail(voice_note.trim().into());
                            });
                            return;
                        }
                    }
                    post(&worker_weak, move |w| {
                        if current(&worker_rt, generation, &worker_global) {
                            set_unavailable(w, text(ru, "Speech and audio verified. The answer model was not changed. Choose a model or check Ninitux AI again.", "Распознавание и звук проверены. Модель для ответов не менялась. Выберите модель или снова проверьте Ninitux AI.").into(), false);
                            w.set_p100_speech_detail(voice_note.trim().into());
                        }
                    });
                    return;
                }
                if !route_ok {
                    let rt = worker_rt.clone();
                    let global = worker_global.clone();
                    post(&worker_weak, move |w| {
                        if current(&rt, generation, &global) {
                            set_unavailable(
                                w,
                                text(
                                    ru,
                                    "The answering model changed during the check. Run the Ninitux AI check again.",
                                    "Отвечающая модель изменилась во время проверки. Запустите проверку Ninitux AI снова.",
                                )
                                .to_string(),
                                false);
                        }
                    });
                    return;
                }
                let model = live.ai_endpoint(false).model;
                let words = verified.words;
                let rt = worker_rt.clone();
                let global = worker_global.clone();
                post(&worker_weak, move |w| {
                    if !current(&rt, generation, &global) {
                        return;
                    }
                    w.set_p100_phase(PHASE_DONE);
                    w.set_p100_busy(false);
                    w.set_p100_waiting(false);
                    w.set_p100_can_request(false);
                    w.set_p100_request_again(false);
                    w.set_p100_can_open_telegram(false);
                    w.set_p100_can_record(false);
                    w.set_p100_text_only_option(false);
                    let detail = if ru {
                        format!("К созвону всё готово. Отвечает модель: {model}.")
                    } else {
                        format!("Ready for the call. Answer model: {model}.")
                    };
                    let heard = if ru {
                        format!("Микрофон, системный звук и распознавание проверены. Распознано: {words}")
                    } else {
                        format!(
                            "Microphone, system audio and recognition passed. Recognized: {words}"
                        )
                    };
                    w.set_p100_detail(detail.into());
                    w.set_p100_speech_detail(format!("{heard}{voice_note}").into());
                });
            }
            Err(failure) => {
                let replacement_grants = if matches!(
                    &failure,
                    speech::VerificationFailure::PreservedRecognizer(_)
                ) && current(&worker_rt, generation, &worker_global)
                    && !speech_cancel.load(Ordering::Acquire)
                    && plan.can_replace(&worker_cfg.read())
                {
                    let link = lock(&worker_rt.link).clone();
                    link.filter(|link| p100::matches_current_identity(link))
                        .and_then(|link| {
                            overlay_backend::guided_setup::subscription::capabilities(&link).ok()
                        })
                } else {
                    None
                };
                let message = failure.into_message();
                let rt = worker_rt.clone();
                let global = worker_global.clone();
                post(&worker_weak, move |w| {
                    if current(&rt, generation, &global) {
                        w.set_p100_phase(PHASE_MODEL_READY);
                        w.set_p100_busy(false);
                        w.set_p100_waiting(false);
                        w.set_p100_can_record(true);
                        w.set_p100_detail(message.into());
                        let cfg = worker_cfg.read();
                        w.set_p100_text_only_option(verified_answer_available(&cfg, &rt));
                        if let Some(replacement) = replacement_grants
                            .as_ref()
                            .and_then(|grants| plan.replacement(&cfg, grants))
                        {
                            replacement.show(w, &rt, ru);
                        } else {
                            offer_speech(w, &rt, &cfg, ru);
                        }
                    }
                });
            }
        }
    });
}

fn start_request(
    weak: Window,
    cfg: config::SharedConfig,
    state: slint_replay::app_state::SharedState,
    rt: Arc<Runtime>,
    global: Arc<AtomicBool>,
    link: String,
    ru: bool,
) {
    let Some(w) = weak.upgrade() else {
        return;
    };
    let link = link.trim().to_string();
    if !p100::valid_link(&link) {
        set_form(&w);
        w.set_p100_detail(
            text(
                ru,
                "Paste the Ninitux subscription link first.",
                "Сначала вставьте ссылку подписки Ninitux.",
            )
            .into(),
        );
        return;
    }
    let generation = rt.generation.fetch_add(1, Ordering::AcqRel) + 1;
    rt.cancel.store(false, Ordering::Release);
    rt.polling.store(false, Ordering::Release);
    rt.connecting.store(false, Ordering::Release);
    rt.approved.store(false, Ordering::Release);
    *lock(&rt.link) = Some(link.clone());
    w.set_p100_link(SharedString::default());
    set_busy(&w);
    w.set_p100_detail(
        text(
            ru,
            "Sending the access request…",
            "Отправляем заявку на доступ…",
        )
        .into(),
    );
    let (worker_weak, worker_cfg, worker_state, worker_rt, worker_global) =
        (weak.clone(), cfg, state, rt.clone(), global.clone());
    std::thread::spawn(move || match p100::request(&link) {
        Ok(request) => {
            if let Some(url) = request
                .telegram_url
                .clone()
                .filter(|url| valid_telegram(url))
            {
                *lock(&worker_rt.telegram) = Some(url);
            }
            if !current(&worker_rt, generation, &worker_global) {
                return;
            }
            let state_now = request.request_state;
            if matches!(state_now, RequestState::Approved) {
                // Approval is not a free slot. Re-read the capacity and use the
                // same wait state machine; Busy+Approved keeps polling.
                worker_rt.approved.store(true, Ordering::Release);
                let status = p100::status(&link);
                if !current(&worker_rt, generation, &worker_global) {
                    return;
                }
                match status {
                    Ok(status) => {
                        let cfg = worker_cfg.clone();
                        let state = worker_state.clone();
                        let rt = worker_rt.clone();
                        let global = worker_global.clone();
                        let link = link.clone();
                        post(&worker_weak, move |w| {
                            apply_approved_status(
                                w, &cfg, &state, &rt, &global, &link, generation, ru, status,
                            );
                        });
                    }
                    Err(error) => {
                        let message = setup_error_text(&error, ru);
                        let retryable = setup_error_retryable(&error);
                        let cfg = worker_cfg.clone();
                        let state = worker_state.clone();
                        let rt = worker_rt.clone();
                        let global = worker_global.clone();
                        let link = link.clone();
                        if retryable {
                            let suffix = format!(" {message}");
                            post(&worker_weak, move |w| {
                                if current(&rt, generation, &global) {
                                    set_approved_waiting(w, &rt, ru, &suffix);
                                    start_poll(
                                        w.as_weak(),
                                        cfg,
                                        state,
                                        rt.clone(),
                                        global,
                                        PollTarget { link, generation },
                                        ru,
                                    );
                                }
                            });
                        } else {
                            post(&worker_weak, move |w| {
                                if current(&rt, generation, &global) {
                                    rt.approved.store(false, Ordering::Release);
                                    set_unavailable(w, message, false);
                                }
                            });
                        }
                    }
                }
                return;
            }
            post(&worker_weak, move |w| match state_now {
                RequestState::Approved => {}
                RequestState::Denied => set_denied(w, ru),
                RequestState::Pending => {
                    let detail = text(
                        ru,
                        "Access request sent. The owner decides in Telegram.",
                        "Заявка отправлена. Решение принимают в Telegram.",
                    )
                    .to_string();
                    set_pending(w, &worker_rt, &detail);
                    start_poll(
                        w.as_weak(),
                        worker_cfg.clone(),
                        worker_state.clone(),
                        worker_rt.clone(),
                        worker_global.clone(),
                        PollTarget {
                            link: link.clone(),
                            generation,
                        },
                        ru,
                    );
                }
                RequestState::None => {
                    set_unavailable(
                        w,
                        text(
                            ru,
                            "The access request was not created. Try again.",
                            "Заявка на доступ не создана. Повторите.",
                        )
                        .to_string(),
                        true,
                    );
                    w.set_p100_request_again(true);
                }
            });
        }
        Err(error) => {
            let busy = matches!(error, SetupError::Busy);
            let message = setup_error_text(&error, ru);
            let retryable = setup_error_retryable(&error);
            post(&worker_weak, move |w| {
                if current(&worker_rt, generation, &worker_global) {
                    if busy {
                        set_busy_state(w, ru);
                    } else {
                        set_unavailable(w, message, retryable);
                    }
                }
            });
        }
    });
}

fn start_ask(
    weak: Window,
    cfg: config::SharedConfig,
    rt: Arc<Runtime>,
    global: Arc<AtomicBool>,
    question: String,
    ru: bool,
) {
    let question = question.trim().to_string();
    let Some(w) = weak.upgrade() else {
        return;
    };
    if question.is_empty() {
        w.set_p100_answer(text(ru, "Type a question first.", "Сначала введите вопрос.").into());
        return;
    }
    if question.chars().count() > MAX_QUESTION_CHARS {
        w.set_p100_answer(text(ru, "Shorten the question.", "Сократите вопрос.").into());
        return;
    }
    if w.get_p100_ask_busy() {
        return;
    }
    let generation = rt.generation.load(Ordering::Acquire);
    w.set_p100_ask_busy(true);
    w.set_p100_answer(SharedString::default());
    let (worker_weak, worker_cfg, worker_rt, worker_global) = (weak.clone(), cfg, rt, global);
    std::thread::spawn(move || {
        let endpoint = worker_cfg.read().ai_endpoint(false);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let outcome = runtime.ok().and_then(|runtime| {
            runtime.block_on(async {
                tokio::time::timeout(
                    Duration::from_secs(90),
                    ai::complete_endpoint(
                        &endpoint,
                        vec![ChatMessage {
                            role: "user".into(),
                            content: MessageContent::Text(question),
                        }],
                        512,
                    ),
                )
                .await
                .ok()
                .and_then(Result::ok)
            })
        });
        if !current(&worker_rt, generation, &worker_global) {
            return;
        }
        let answer = outcome
            .map(|answer| short_answer(&answer))
            .filter(|answer| !answer.is_empty());
        let rt = worker_rt.clone();
        let global = worker_global.clone();
        post(&worker_weak, move |w| {
            if !current(&rt, generation, &global) {
                return;
            }
            w.set_p100_ask_busy(false);
            match answer {
                Some(answer) => {
                    let label = text(ru, "Ninitux AI answer:", "Ответ Ninitux AI:");
                    w.set_p100_answer(format!("{label} {answer}").into());
                }
                None => w.set_p100_answer(
                    text(
                        ru,
                        "The Ninitux AI server did not answer. Try the question again.",
                        "Сервер Ninitux AI не ответил. Повторите вопрос.",
                    )
                    .into(),
                ),
            }
        });
    });
}

fn discover_on_entry(
    weak: Window,
    cfg: config::SharedConfig,
    state: slint_replay::app_state::SharedState,
    rt: Arc<Runtime>,
    global: Arc<AtomicBool>,
) {
    let edit = rt.edit.load(Ordering::Acquire);
    let generation = rt.generation.load(Ordering::Acquire);
    std::thread::spawn(move || {
        let Some(link) = saved_link() else { return };
        post(&weak, move |w| {
            if !global.load(Ordering::Acquire)
                && w.get_p100_mode()
                && w.get_p100_phase() == PHASE_FORM
                && w.get_p100_link().is_empty()
                && rt.edit.load(Ordering::Acquire) == edit
                && rt.generation.load(Ordering::Acquire) == generation
            {
                let ru = cfg.read().ui_is_ru();
                start_status(w.as_weak(), cfg, state, rt, global, link, ru);
            }
        });
    });
}

pub(super) fn wire(
    win: &WizardWindow,
    cfg: &config::SharedConfig,
    state: &slint_replay::app_state::SharedState,
    cancel: &Arc<AtomicBool>,
) {
    win.set_p100_available(true);
    let rt = Arc::new(Runtime::default());
    wire_grant_choices(win, cfg.clone(), state.clone(), rt.clone(), cancel.clone());

    // A wizard restored in P100 mode checks the remembered sign-in again. This
    // also rebuilds a pending/approved/denied request after a restart.
    if win.get_p100_mode() {
        discover_on_entry(
            win.as_weak(),
            cfg.clone(),
            state.clone(),
            rt.clone(),
            cancel.clone(),
        );
    }

    {
        let (weak, cfg, state, rt, global) = (
            win.as_weak(),
            cfg.clone(),
            state.clone(),
            rt.clone(),
            cancel.clone(),
        );
        win.on_p100_open(move || {
            let Some(w) = weak.upgrade() else { return };
            if w.get_setup_busy() {
                w.set_p100_detail(
                    text(
                        cfg.read().ui_is_ru(),
                        "Another setup step is still running. Wait for it or cancel it first.",
                        "Другой шаг настройки ещё выполняется. Дождитесь его или сначала отмените.",
                    )
                    .into(),
                );
                return;
            }
            #[cfg(target_os = "macos")]
            w.set_manual_mode(false);
            w.set_p100_mode(true);
            w.set_p100_phase(PHASE_FORM);
            w.set_p100_busy(false);
            w.set_p100_waiting(false);
            w.set_p100_can_request(false);
            w.set_p100_request_again(false);
            w.set_p100_can_open_telegram(false);
            w.set_p100_can_record(false);
            w.set_p100_text_only_option(false);
            w.set_p100_detail(SharedString::default());
            super::super::save_wizard_progress(&w);
            discover_on_entry(
                weak.clone(),
                cfg.clone(),
                state.clone(),
                rt.clone(),
                global.clone(),
            );
        });
    }
    {
        let (weak, cfg, state, rt, global) = (
            win.as_weak(),
            cfg.clone(),
            state.clone(),
            rt.clone(),
            cancel.clone(),
        );
        win.on_p100_check(move || {
            let Some(w) = weak.upgrade() else { return };
            if w.get_p100_busy() {
                return;
            }
            let ru = cfg.read().ui_is_ru();
            let typed = w.get_p100_link().trim().to_string();
            let link = if typed.is_empty() {
                lock(&rt.link).clone()
            } else {
                Some(typed)
            };
            let Some(link) = link else {
                w.set_p100_detail(
                    text(
                        ru,
                        "Paste the Ninitux subscription link first.",
                        "Сначала вставьте ссылку подписки Ninitux.",
                    )
                    .into(),
                );
                return;
            };
            if w.get_p100_phase() == PHASE_CONFIRM_MODEL && w.get_p100_link().trim().is_empty() {
                rt.replace_confirmed.store(true, Ordering::Release);
                set_busy(&w);
                connect_now(
                    w.as_weak(),
                    &cfg,
                    &state,
                    &rt,
                    &global,
                    link,
                    rt.generation.load(Ordering::Acquire),
                    ru,
                );
                return;
            }
            start_status(
                w.as_weak(),
                cfg.clone(),
                state.clone(),
                rt.clone(),
                global.clone(),
                link,
                ru,
            );
        });
    }
    {
        let (weak, cfg, state, rt, global) = (
            win.as_weak(),
            cfg.clone(),
            state.clone(),
            rt.clone(),
            cancel.clone(),
        );
        win.on_p100_link_edited(move |typed| {
            let Some(w) = weak.upgrade() else { return };
            if !w.get_p100_mode() {
                return;
            }
            let sequence = rt.edit.fetch_add(1, Ordering::AcqRel) + 1;
            cancel_speech(&rt);
            rt.generation.fetch_add(1, Ordering::AcqRel);
            rt.cancel.store(true, Ordering::Release);
            rt.replace_confirmed.store(false, Ordering::Release);
            *lock(&rt.speech_plan) = None;
            *lock(&rt.grants) = None;
            *lock(&rt.link) = None;
            show_grant_choices(&w, &rt);
            set_form(&w);
            w.set_p100_speech_detail(SharedString::default());
            w.set_p100_detail(SharedString::default());
            let typed = typed.to_string();
            if typed.trim().is_empty() {
                return;
            }
            let (weak, cfg, state, rt, global) = (
                weak.clone(),
                cfg.clone(),
                state.clone(),
                rt.clone(),
                global.clone(),
            );
            std::thread::spawn(move || {
                std::thread::sleep(CHECK_DEBOUNCE);
                if rt.edit.load(Ordering::Acquire) != sequence {
                    return;
                }
                let link = typed.trim().to_string();
                if !p100::valid_link(&link) {
                    return;
                }
                post(&weak, move |w| {
                    if !w.get_p100_mode() || rt.edit.load(Ordering::Acquire) != sequence {
                        return;
                    }
                    // The field must still hold the complete pasted value. The
                    // old emptiness check rejected every non-empty paste.
                    if !should_start_pasted_link(&w.get_p100_link(), &link) {
                        return;
                    }
                    if (w.get_p100_busy() || w.get_p100_waiting())
                        && lock(&rt.link).as_deref() == Some(link.as_str())
                    {
                        return;
                    }
                    let ru = cfg.read().ui_is_ru();
                    start_status(w.as_weak(), cfg, state, rt, global, link, ru);
                });
            });
        });
    }
    {
        let (weak, cfg, state, rt, global) = (
            win.as_weak(),
            cfg.clone(),
            state.clone(),
            rt.clone(),
            cancel.clone(),
        );
        win.on_p100_request(move || {
            let Some(w) = weak.upgrade() else { return };
            let ru = cfg.read().ui_is_ru();
            let typed = w.get_p100_link().trim().to_string();
            let link = if typed.is_empty() {
                lock(&rt.link).clone()
            } else {
                Some(typed)
            };
            let Some(link) = link else {
                w.set_p100_detail(
                    text(
                        ru,
                        "Paste the Ninitux subscription link first.",
                        "Сначала вставьте ссылку подписки Ninitux.",
                    )
                    .into(),
                );
                return;
            };
            if w.get_p100_request_again() {
                *lock(&rt.telegram) = None;
            }
            start_request(
                w.as_weak(),
                cfg.clone(),
                state.clone(),
                rt.clone(),
                global.clone(),
                link,
                ru,
            );
        });
    }
    {
        let (cfg, rt) = (cfg.clone(), rt.clone());
        win.on_p100_open_telegram(move || {
            let url = lock(&rt.telegram).clone();
            if let Some(url) = url.filter(|url| valid_telegram(url)) {
                open_external(&url);
            } else {
                let ru = cfg.read().ui_is_ru();
                log::warn!(
                    "guided P100: {}",
                    text(
                        ru,
                        "no Telegram link yet",
                        "ссылка Telegram ещё не получена"
                    )
                );
            }
        });
    }
    win.on_p100_open_boosty(move || open_external(BOOSTY_URL));
    {
        let (weak, cfg, state, rt, global) = (
            win.as_weak(),
            cfg.clone(),
            state.clone(),
            rt.clone(),
            cancel.clone(),
        );
        win.on_p100_record(move || {
            let ru = cfg.read().ui_is_ru();
            start_speech(
                weak.clone(),
                cfg.clone(),
                state.clone(),
                rt.clone(),
                global.clone(),
                ru,
            );
        });
    }
    {
        let (weak, cfg, rt, global) = (win.as_weak(), cfg.clone(), rt.clone(), cancel.clone());
        win.on_p100_ask(move |question| {
            let ru = cfg.read().ui_is_ru();
            start_ask(
                weak.clone(),
                cfg.clone(),
                rt.clone(),
                global.clone(),
                question.to_string(),
                ru,
            );
        });
    }
    {
        let (weak, cfg, rt) = (win.as_weak(), cfg.clone(), rt.clone());
        win.on_p100_cancel(move || {
            let Some(w) = weak.upgrade() else { return };
            cancel_speech(&rt);
            rt.cancel.store(true, Ordering::Release);
            rt.edit.fetch_add(1, Ordering::AcqRel);
            rt.generation.fetch_add(1, Ordering::AcqRel);
            rt.polling.store(false, Ordering::Release);
            rt.connecting.store(false, Ordering::Release);
            rt.approved.store(false, Ordering::Release);
            rt.gigaam_started.store(false, Ordering::Release);
            *lock(&rt.speech_plan) = None;
            *lock(&rt.grants) = None;
            rt.replace_confirmed.store(false, Ordering::Release);
            show_grant_choices(&w, &rt);
            w.set_p100_busy(false);
            w.set_p100_waiting(false);
            w.set_p100_can_request(false);
            w.set_p100_request_again(false);
            w.set_p100_can_open_telegram(false);
            w.set_p100_can_record(false);
            w.set_p100_ask_busy(false);
            w.set_p100_speech_busy(false);
            w.set_subscription_voice_busy(false);
            w.set_p100_text_only_option(false);
            w.set_p100_phase(PHASE_FORM);
            w.set_p100_detail(
                text(
                    cfg.read().ui_is_ru(),
                    "Check cancelled. Settings already verified and saved were kept.",
                    "Проверка отменена. Уже проверенные и сохранённые настройки остались на месте.",
                )
                .into(),
            );
        });
    }
    {
        let (weak, cfg, rt) = (win.as_weak(), cfg.clone(), rt.clone());
        win.on_p100_text_only(move || {
            let Some(w) = weak.upgrade() else { return };
            let cfg = cfg.read();
            if !w.get_p100_text_only_option() || !verified_answer_available(&cfg, &rt) {
                return;
            }
            let ru = cfg.ui_is_ru();
            rt.approved.store(false, Ordering::Release);
            w.set_p100_phase(PHASE_TEXT_ONLY);
            w.set_p100_busy(false);
            w.set_p100_waiting(false);
            w.set_p100_can_request(false);
            w.set_p100_request_again(false);
            w.set_p100_can_open_telegram(false);
            w.set_p100_can_record(true);
            w.set_p100_text_only_option(false);
            w.set_p100_detail(
                text(
                    ru,
                    "Your answer model is verified. Start with typed questions, or record the phrase to check speech and call audio.",
                    "Модель для ответов проверена. Начните с текстовых вопросов или запишите фразу для проверки речи и звука созвона.",
                )
                .into(),
            );
            offer_speech(&w, &rt, &cfg, ru);
        });
    }
    {
        let weak = win.as_weak();
        let rt = rt.clone();
        win.on_p100_back(move || {
            let Some(w) = weak.upgrade() else { return };
            w.invoke_p100_cancel();
            w.set_p100_mode(false);
            *lock(&rt.link) = None;
            w.set_p100_link(SharedString::default());
            w.set_p100_model(SharedString::default());
            w.set_p100_probe_answer(SharedString::default());
            w.set_p100_question(SharedString::default());
            w.set_p100_answer(SharedString::default());
            w.set_p100_speech_detail(SharedString::default());
            #[cfg(target_os = "macos")]
            w.set_manual_mode(true);
            set_form(&w);
            super::super::save_wizard_progress(&w);
        });
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn text_only_matches_the_verified_answer_route() {
        let rt = Runtime::default();
        let mut cfg = config::Config::defaults();
        cfg.ai_provider = "subscription".into();
        cfg.subscription_answer_id = "fixture".into();
        assert!(!verified_answer_available(&cfg, &rt));
        *lock(&rt.alternative) = Some("fixture".into());
        assert!(verified_answer_available(&cfg, &rt));
        cfg.subscription_answer_id = "different".into();
        assert!(!verified_answer_available(&cfg, &rt));
        cfg.ai_provider = config::P100_PROVIDER.into();
        cfg.ai_p100_model = "fixture-model".into();
        *lock(&rt.model) = Some("fixture-model".into());
        assert!(verified_answer_available(&cfg, &rt));
    }

    fn prior() -> config::Config {
        let mut cfg = config::Config::defaults();
        cfg.ui_language = "en".into();
        cfg.ai_provider = "cloud".into();
        cfg.ai_base_url = "https://old-cloud.example/v1".into();
        cfg.ai_bearer = "old-cloud-key".into();
        cfg.ai_model = "old-cloud-model".into();
        cfg.ai_local_base_url = "http://127.0.0.1:8080/v1".into();
        cfg.ai_local_bearer = "old-local-key".into();
        cfg.ai_local_model = "old-local-model".into();
        cfg.vision_provider = "local".into();
        cfg.vision_local_base_url = "http://127.0.0.1:9090/v1".into();
        cfg.vision_local_bearer = "old-vision-key".into();
        cfg.vision_local_model = "old-vision-model".into();
        cfg
    }

    #[test]
    fn p100_route_preserves_cloud_local_and_explicit_vision() {
        let before = prior();
        let mut next = before.clone();
        next.set_p100_route(p100::BASE_URL, "qwen-p100", "scoped-p100-token");

        assert_eq!(next.ai_provider, config::P100_PROVIDER);
        assert_eq!(next.ai_base_url, before.ai_base_url);
        assert_eq!(next.ai_bearer, before.ai_bearer);
        assert_eq!(next.ai_model, before.ai_model);
        assert_eq!(next.ai_local_base_url, before.ai_local_base_url);
        assert_eq!(next.ai_local_bearer, before.ai_local_bearer);
        assert_eq!(next.ai_local_model, before.ai_local_model);

        let endpoint = next.ai_endpoint(false);
        assert!(!endpoint.is_local);
        assert_eq!(endpoint.protocol, AiProtocol::OpenAiCompatible);
        assert_eq!(endpoint.base_url, p100::BASE_URL);
        assert_eq!(endpoint.model, "qwen-p100");
        assert_eq!(endpoint.bearer, "scoped-p100-token");

        let vision = next.vision_endpoint().expect("explicit vision survives");
        assert_eq!(vision.base_url, "http://127.0.0.1:9090/v1");
        assert_eq!(vision.model, "old-vision-model");
        assert_eq!(vision.bearer, "old-vision-key");
    }

    #[test]
    fn only_windows_can_replace_a_factory_answer_route_without_confirmation() {
        assert_eq!(
            default_answer_slot(&config::Config::defaults()),
            cfg!(windows)
        );
        assert!(!default_answer_slot(&prior()));
        let mut local = config::Config::defaults();
        local.ai_provider = "local".into();
        assert!(!default_answer_slot(&local));
    }

    #[test]
    fn recording_consent_names_the_granted_processor_but_keeps_selected_speech() {
        let mut cfg = prior();
        cfg.stt_provider = "cloud".into();
        cfg.groq_api_key.clear();
        let grants = Capabilities {
            answers: vec![],
            stt: vec![Speech {
                id: "speech-a".into(),
                name: "Voice input".into(),
                processor: "Fixture Speech".into(),
            }],
            tts: vec![],
        };
        let plan = SpeechPlan::for_profile(&cfg, Some(&grants), false);
        for ru in [true, false] {
            assert!(plan.prompt(ru).contains("Fixture Speech"));
        }
        cfg.groq_api_key = "test-only".into();
        let plan = SpeechPlan::for_profile(&cfg, Some(&grants), false);
        assert!(plan.offer.is_none());
        assert!(plan.prompt(false).contains("Groq"));
        assert!(!plan.prompt(false).contains("test-only"));
    }

    #[test]
    fn a_failed_recognizer_can_offer_a_different_grant_only_for_the_same_selection() {
        let mut cfg = prior();
        cfg.stt_provider = "subscription".into();
        cfg.subscription_stt_id = "speech-a".into();
        cfg.subscription_stt_processor = "Previous Speech".into();
        let mut grants = Capabilities {
            answers: vec![],
            stt: vec![Speech {
                id: "speech-a".into(),
                name: "Voice input".into(),
                processor: "Previous Speech".into(),
            }],
            tts: vec![],
        };
        let previous = SpeechPlan::for_profile(&cfg, Some(&grants), false);
        assert!(previous.offer.is_none());
        assert!(previous.replacement(&cfg, &grants).is_none());

        grants.stt[0].processor = "New Speech".into();
        let replacement = previous.replacement(&cfg, &grants).unwrap();
        assert!(replacement.replacing);
        assert!(replacement.voice.is_none());
        assert!(replacement.replacement(&cfg, &grants).is_none());
        for ru in [true, false] {
            let prompt = replacement.prompt(ru);
            assert!(prompt.contains("New Speech"));
            assert!(prompt.contains("Previous Speech"));
            assert!(prompt.contains(if ru { "заменит" } else { "will replace" }));
        }

        cfg.subscription_stt_processor.clear();
        assert!(previous.replacement(&cfg, &grants).is_none());
        let fresh = SpeechPlan::for_profile(&cfg, Some(&grants), false);
        assert!(!fresh.replacing);
        assert_eq!(
            fresh.offer.as_ref().map(|offer| offer.processor.as_str()),
            Some("New Speech")
        );
    }

    #[test]
    fn voice_trial_requires_a_new_profile_and_keeps_a_selected_voice() {
        let mut cfg = config::Config::defaults();
        let grants = Capabilities {
            answers: vec![],
            stt: vec![],
            tts: vec![Speech {
                id: "voice-a".into(),
                name: "Voice".into(),
                processor: "Fixture Voice".into(),
            }],
        };
        assert!(SpeechPlan::for_profile(&cfg, Some(&grants), false)
            .voice
            .is_none());
        let plan = SpeechPlan::for_profile(&cfg, Some(&grants), true);
        assert!(plan.prompt(false).contains("Fixture Voice"));
        cfg.tts_voice = "tera:a-different-voice".into();
        assert!(SpeechPlan::for_profile(&cfg, Some(&grants), true)
            .voice
            .is_none());
    }

    #[test]
    fn p100_route_never_sends_same_vision_to_the_remote_answers() {
        let mut next = prior();
        next.vision_provider = "same".into();
        next.set_p100_route(p100::BASE_URL, "qwen-p100", "scoped-p100-token");
        assert!(!next.same_text_model_accepts_images_declared());
        assert!(next.vision_endpoint().is_none());
    }

    #[test]
    fn p100_route_survives_the_config_roundtrip() {
        let mut cfg = prior();
        cfg.set_p100_route(p100::BASE_URL, "qwen-p100", "scoped-p100-token");
        let json = serde_json::to_string(&cfg).expect("serialize config");
        let loaded: config::Config = serde_json::from_str(&json).expect("reload config");
        assert_eq!(loaded.ai_provider, config::P100_PROVIDER);
        let endpoint = loaded.ai_endpoint(false);
        assert!(!endpoint.is_local);
        assert_eq!(endpoint.base_url, p100::BASE_URL);
        assert_eq!(endpoint.model, "qwen-p100");
        assert_eq!(endpoint.bearer, "scoped-p100-token");
        assert_eq!(loaded.ai_local_bearer, "old-local-key");
        assert_eq!(loaded.vision_local_bearer, "old-vision-key");
    }

    #[test]
    fn race_check_reacts_to_answer_and_vision_edits() {
        let before = prior();
        assert!(before.same_p100_route(&before));

        let mut answer = before.clone();
        answer.ai_model = "edited-while-probing".into();
        assert!(!before.same_p100_route(&answer));

        let mut vision = before.clone();
        vision.vision_local_model = "edited-vision".into();
        assert!(!before.same_p100_route(&vision));

        let mut unrelated = before.clone();
        unrelated.mic_device = Some("Other microphone".into());
        assert!(before.same_p100_route(&unrelated));

        let mut p100 = before.clone();
        p100.set_p100_route(p100::BASE_URL, "qwen-p100", "scoped-p100-token");
        let mut edited_p100 = p100.clone();
        edited_p100.set_p100_route(p100::BASE_URL, "qwen-p100-other", "scoped-p100-token");
        assert!(!p100.same_p100_route(&edited_p100));
    }

    #[test]
    fn busy_approved_waits_and_only_available_connects() {
        assert_eq!(
            slot_action(&Capacity::Busy, &RequestState::Approved),
            SlotAction::WaitApproved
        );
        assert_eq!(
            slot_action(&Capacity::Available, &RequestState::Approved),
            SlotAction::Connect
        );
        assert_eq!(
            slot_action(&Capacity::Available, &RequestState::None),
            SlotAction::Connect
        );
        assert_eq!(
            slot_action(&Capacity::Busy, &RequestState::Pending),
            SlotAction::WaitPending
        );
        assert_eq!(
            slot_action(&Capacity::Busy, &RequestState::Denied),
            SlotAction::Denied
        );
    }

    #[test]
    fn approved_wait_text_is_explicit_in_both_languages() {
        assert!(approved_wait_text(true).contains("Владелец одобрил"));
        assert!(approved_wait_text(true).contains("сервер Ninitux AI освободится"));
        assert!(approved_wait_text(false).contains("owner approved"));
        assert!(approved_wait_text(false).contains("Ninitux AI server to become free"));
    }

    #[test]
    fn status_errors_are_distinguished_from_expired_access() {
        let offline = setup_error_text(&SetupError::Offline, true);
        assert!(offline.contains("не ответил"));
        assert!(!offline.contains("истекла"));
        let expired = setup_error_text(&SetupError::AccessExpired, true);
        assert!(expired.contains("истекла"));
        let limited = setup_error_text(&SetupError::RateLimited, false);
        assert!(limited.contains("limiting"));
        assert!(setup_error_retryable(&SetupError::Offline));
        assert!(setup_error_retryable(&SetupError::RateLimited));
        assert!(!setup_error_retryable(&SetupError::AccessExpired));
        assert!(!setup_error_retryable(&SetupError::InvalidLink));
    }

    #[test]
    fn text_only_exit_is_visible_only_after_a_failed_speech_check() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let ui = std::fs::read_to_string(root.join("ui/wizard.slint")).expect("read wizard");
        assert!(ui.contains("Continue without speech setup"));
        assert!(ui.contains("root.p100-phase == 6 && root.p100-text-only-option"));
        assert!(ui.contains("root.p100-phase == 9"));
    }

    #[test]
    fn valid_paste_starts_after_invalid_and_stale_input_is_rejected() {
        let valid = p100::BASE_URL;
        // Empty field, including the old emptiness guard's rejected state.
        assert!(!should_start_pasted_link("", valid));
        // A valid paste that replaces an older invalid value.
        assert!(should_start_pasted_link(valid, valid));
        assert!(should_start_pasted_link(&format!("  {valid}  "), valid));
        // A newer edit invalidates the pending debounce result.
        assert!(!should_start_pasted_link(
            "https://ninitux.com/api/v1/suflyor/p100/v1/newer",
            valid
        ));
        // A programmatic clear after the check started must not start it twice.
        assert!(!should_start_pasted_link("", valid));
    }

    #[test]
    fn only_boosty_and_valid_telegram_links_are_opened() {
        assert!(valid_telegram("https://t.me/ninitux_bot"));
        assert!(valid_telegram("https://t.me/ninitux_bot?start=abc123"));
        assert!(!valid_telegram("http://t.me/ninitux_bot"));
        assert!(!valid_telegram("https://example.com/ninitux_bot"));
        assert!(!valid_telegram("https://t.me/"));
        assert!(!valid_telegram("https://t.me/bot#fragment"));
        assert!(safe_base_url(p100::BASE_URL));
        assert!(safe_base_url(
            "http://127.0.0.1:19404/api/v1/suflyor/p100/v1"
        ));
        assert!(!safe_base_url("http://ninitux.com/api/v1/suflyor/p100/v1"));
        assert_eq!(
            expected_base_url(&format!("{}/", p100::BASE_URL)),
            p100::BASE_URL
        );
    }
}
