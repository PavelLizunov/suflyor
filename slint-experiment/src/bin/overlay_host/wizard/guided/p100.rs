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
use overlay_backend::{
    ai::{self, AiProtocol, ChatMessage, MessageContent},
    credentials::{self, SecretSlot},
    deep_lock,
    guided_setup::{
        p100::{self, Capacity, RequestState},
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

fn saved_link() -> Option<String> {
    credentials::read(SecretSlot::Subscription)
        .ok()
        .flatten()
        .map(|link| link.trim().to_string())
        .filter(|link| p100::valid_link(link))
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
            " The subscription works, but Windows did not save the sign-in. Paste the link again after a restart.",
            " Подписка работает, но Windows не сохранил вход. После перезапуска вставьте ссылку снова.",
        )
    }
}

fn setup_error_text(error: &SetupError, ru: bool) -> String {
    match error {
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
            "The P100 gateway did not answer. The subscription was not rejected; check the internet connection and retry.",
            "Шлюз P100 не ответил. Подписка не отклонена; проверьте интернет и повторите.",
        )
        .to_string(),
        SetupError::RateLimited => text(
            ru,
            "The P100 gateway is limiting requests. Try again later.",
            "Шлюз P100 ограничивает запросы. Повторите позже.",
        )
        .to_string(),
        SetupError::RetryAfter(seconds) => {
            let minutes = (*seconds).div_ceil(60);
            if ru {
                format!("Шлюз P100 ограничивает запросы. Повторите через {minutes} мин.")
            } else {
                format!("The P100 gateway is limiting requests. Try again in {minutes} min.")
            }
        }
        SetupError::Busy => text(
            ru,
            "P100 is busy with another task.",
            "P100 занята другой задачей.",
        )
        .to_string(),
        SetupError::InvalidInput
        | SetupError::Rejected
        | SetupError::MalformedResponse
        | SetupError::TooLarge => text(
            ru,
            "The P100 gateway returned an answer that could not be verified. Retry.",
            "Шлюз P100 вернул ответ, который не удалось проверить. Повторите.",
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
            "P100 is busy with another task.",
            "P100 занята другой задачей.",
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
        "The owner approved the request. Waiting for P100 to become free.",
        "Владелец одобрил заявку. Ждём, пока P100 освободится.",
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

fn set_model_ready(w: &WizardWindow, rt: &Runtime, ru: bool, model: &str, answer: &str) {
    rt.approved.store(false, Ordering::Release);
    w.set_p100_text_only_option(false);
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
        "The verified P100 route is saved. Record the verification phrase.",
        "Проверенное подключение P100 сохранено. Запишите проверочную фразу.",
    );
    w.set_p100_detail(ready.into());
    if !answer.is_empty() {
        let label = text(ru, "P100 answered:", "P100 ответила:");
        w.set_p100_probe_answer(format!("{label} {answer}").into());
    }
    w.set_p100_speech_detail(speech::prompt(ru).into());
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
    rt.polling.store(false, Ordering::Release);
    rt.connecting.store(false, Ordering::Release);
    rt.approved.store(false, Ordering::Release);
    *lock(&rt.link) = Some(link.clone());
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
        let outcome = p100::status(&link);
        if !current(&worker_rt, generation, &worker_global) {
            return;
        }
        match outcome {
            Ok(status) => {
                let remembered = p100::remember(&link).is_ok();
                if !current(&worker_rt, generation, &worker_global) {
                    return;
                }
                start_gigaam(
                    worker_weak.clone(),
                    worker_cfg.clone(),
                    worker_state.clone(),
                    worker_rt.clone(),
                    worker_global.clone(),
                    generation,
                    ru,
                );
                post(&worker_weak, move |w| {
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
                });
            }
            Err(error) => {
                let busy = matches!(error, SetupError::Busy);
                let message = setup_error_text(&error, ru);
                post(&worker_weak, move |w| {
                    if busy {
                        set_busy_state(w, ru);
                    } else {
                        set_unavailable(w, message, false);
                    }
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
                        "P100 is free. Checking the model answer…",
                        "P100 свободна. Проверяем ответ модели…",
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
                        "The P100 server is unavailable. The subscription is saved; check again later.",
                        "Сервер P100 недоступен. Подписка сохранена; проверьте позже.",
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
                        "P100 status is unknown. Check again.",
                        "Статус P100 неизвестен. Проверьте ещё раз.",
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
                    "P100 did not answer. Checking again shortly.",
                    "P100 не ответила. Повторим проверку чуть позже.",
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
                        post(&worker_weak, move |w| w.set_p100_model(model.into()));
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
                                        "P100 is free. Checking the model answer…",
                                        "P100 свободна. Проверяем ответ модели…",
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
                                "P100 is still busy. The access request is waiting for the owner's decision in Telegram.",
                                "P100 всё ещё занята. Заявка ждёт решения владельца в Telegram.",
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
                            post(&worker_weak, move |w| set_denied(w, ru));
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
                                        "P100 did not answer. Checking again shortly.",
                                        "P100 не ответила. Повторим проверку чуть позже.",
                                    )
                                )
                            } else {
                                text(
                                    ru,
                                    "P100 did not answer. The request stays active; checking again shortly.",
                                    "P100 не ответила. Заявка остаётся активной; проверим ещё раз чуть позже.",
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
                let (model, answer) = (done.model, done.answer);
                let rt = worker_rt.clone();
                post(&worker_weak, move |w| {
                    if current(&rt, generation, &worker_global) {
                        set_model_ready(w, &rt, ru, &model, &answer);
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
                                "The P100 server did not answer. The previous working setup is unchanged.",
                                "Сервер P100 не ответил. Предыдущая рабочая настройка не изменилась.",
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
                                "The saved P100 route did not read back correctly. Run the P100 check again.",
                                "Сохранённый маршрут P100 не читается обратно. Запустите проверку P100 ещё раз.",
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
    let before = cfg.read().clone();
    if before.deep_lock || deep_lock::deep_lock_active() {
        return Err(ConnectFailure::Race);
    }
    let connection = match p100::connect(link) {
        Ok(connection) => connection,
        Err(_) => {
            return match p100::status(link) {
                Ok(status) if matches!(status.state, Capacity::Busy) => Err(ConnectFailure::Busy),
                Ok(status) if matches!(status.state, Capacity::Offline) => {
                    Err(ConnectFailure::Offline)
                }
                _ => Err(ConnectFailure::NoAnswer),
            };
        }
    };
    if connection.base_url.trim().is_empty()
        || connection.model.trim().is_empty()
        || !safe_base_url(&connection.base_url)
    {
        return Err(ConnectFailure::NoAnswer);
    }
    if !current(rt, generation, global) {
        return Err(ConnectFailure::Race);
    }
    // Build the complete named P100 route on a private clone first. This proves
    // that the real resolver (`ai_endpoint(false)`) returns the remote candidate
    // without touching the saved local/cloud credentials. The live probe then
    // runs against that resolved remote endpoint, not the local-only helper.
    let mut candidate = cfg.read().clone();
    candidate.set_p100_route(
        &connection.base_url,
        &connection.model,
        &connection.access_token,
    );
    let resolved = candidate.ai_endpoint(false);
    let expected_base = expected_base_url(&connection.base_url);
    if resolved.is_local
        || resolved.protocol != AiProtocol::OpenAiCompatible
        || resolved.base_url != expected_base
        || resolved.model != connection.model
        || resolved.bearer != connection.access_token.trim()
    {
        return Err(ConnectFailure::NoAnswer);
    }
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
    save_route(cfg, state, &before, &connection)?;
    if !current(rt, generation, global) {
        return Err(ConnectFailure::Race);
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
    let _ = p100::remember(link);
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
) -> Result<(), ConnectFailure> {
    if address_in_use(state) {
        return Err(ConnectFailure::CallActive);
    }
    let mut current = cfg.write();
    if current.deep_lock || deep_lock::deep_lock_active() || !current.same_p100_route(before) {
        return Err(ConnectFailure::Race);
    }
    let mut next = current.clone();
    next.set_p100_route(
        &connection.base_url,
        &connection.model,
        &connection.access_token,
    );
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
    let generation = rt.generation.load(Ordering::Acquire);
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
        match speech::verify_p100(&worker_cfg, &worker_state, &worker_rt.cancel, ru, &progress) {
            Ok(verified) => {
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
                if !route_ok {
                    let rt = worker_rt.clone();
                    let global = worker_global.clone();
                    post(&worker_weak, move |w| {
                        if current(&rt, generation, &global) {
                            set_unavailable(
                                w,
                                text(
                                    ru,
                                    "The answering model changed during the check. Run the P100 check again.",
                                    "Отвечающая модель изменилась во время проверки. Запустите проверку P100 снова.",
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
                        format!("К созвону всё готово. Отвечает модель P100: {model}.")
                    } else {
                        format!("Ready for the call. P100 answers with: {model}.")
                    };
                    let heard = if ru {
                        format!("Микрофон, системный звук и распознавание проверены. Распознано: {words}")
                    } else {
                        format!(
                            "Microphone, system audio and recognition passed. Recognized: {words}"
                        )
                    };
                    w.set_p100_detail(detail.into());
                    w.set_p100_speech_detail(heard.into());
                });
            }
            Err(message) => {
                let rt = worker_rt.clone();
                let global = worker_global.clone();
                post(&worker_weak, move |w| {
                    if current(&rt, generation, &global) {
                        w.set_p100_phase(PHASE_MODEL_READY);
                        w.set_p100_busy(false);
                        w.set_p100_waiting(false);
                        w.set_p100_can_record(true);
                        w.set_p100_text_only_option(true);
                        w.set_p100_detail(message.into());
                        w.set_p100_speech_detail(speech::prompt(ru).into());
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
                    let label = text(ru, "P100 answer:", "Ответ P100:");
                    w.set_p100_answer(format!("{label} {answer}").into());
                }
                None => w.set_p100_answer(
                    text(
                        ru,
                        "P100 did not answer. Try the question again.",
                        "P100 не ответила. Повторите вопрос.",
                    )
                    .into(),
                ),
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

    // A wizard restored in P100 mode checks the remembered sign-in again. This
    // also rebuilds a pending/approved/denied request after a restart.
    if win.get_p100_mode() {
        let (weak, cfg_auto, state_auto, rt_auto, global_auto) = (
            win.as_weak(),
            cfg.clone(),
            state.clone(),
            rt.clone(),
            cancel.clone(),
        );
        std::thread::spawn(move || {
            let Some(link) = saved_link() else {
                return;
            };
            post(&weak, move |w| {
                if w.get_p100_mode() {
                    let ru = cfg_auto.read().ui_is_ru();
                    start_status(
                        w.as_weak(),
                        cfg_auto,
                        state_auto,
                        rt_auto,
                        global_auto,
                        link,
                        ru,
                    );
                }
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
            let (weak, cfg_auto, state_auto, rt_auto, global_auto) = (
                weak.clone(),
                cfg.clone(),
                state.clone(),
                rt.clone(),
                global.clone(),
            );
            std::thread::spawn(move || {
                let Some(link) = saved_link() else {
                    return;
                };
                post(&weak, move |w| {
                    if w.get_p100_mode() {
                        let ru = cfg_auto.read().ui_is_ru();
                        start_status(
                            w.as_weak(),
                            cfg_auto,
                            state_auto,
                            rt_auto,
                            global_auto,
                            link,
                            ru,
                        );
                    }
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
        win.on_p100_check(move || {
            let Some(w) = weak.upgrade() else { return };
            if w.get_p100_busy() {
                return;
            }
            let ru = cfg.read().ui_is_ru();
            let typed = w.get_p100_link().trim().to_string();
            let link = if typed.is_empty() {
                lock(&rt.link).clone().or_else(saved_link)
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
                    if !w.get_p100_mode() {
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
                lock(&rt.link).clone().or_else(saved_link)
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
            rt.cancel.store(true, Ordering::Release);
            rt.generation.fetch_add(1, Ordering::AcqRel);
            rt.polling.store(false, Ordering::Release);
            rt.connecting.store(false, Ordering::Release);
            rt.approved.store(false, Ordering::Release);
            rt.gigaam_started.store(false, Ordering::Release);
            w.set_p100_busy(false);
            w.set_p100_waiting(false);
            w.set_p100_can_request(false);
            w.set_p100_request_again(false);
            w.set_p100_can_open_telegram(false);
            w.set_p100_can_record(false);
            w.set_p100_ask_busy(false);
            w.set_p100_speech_busy(false);
            w.set_p100_text_only_option(false);
            w.set_p100_phase(PHASE_FORM);
            w.set_p100_detail(
                text(
                    cfg.read().ui_is_ru(),
                    "Check cancelled. The previous working setup is unchanged.",
                    "Проверка отменена. Предыдущая рабочая настройка не изменилась.",
                )
                .into(),
            );
        });
    }
    {
        let (weak, cfg, rt) = (win.as_weak(), cfg.clone(), rt.clone());
        win.on_p100_text_only(move || {
            let Some(w) = weak.upgrade() else { return };
            let ru = cfg.read().ui_is_ru();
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
                    "The P100 model is verified. Microphone and speech recognition were not verified; only text answers are available now. You can record the phrase again at any time.",
                    "Модель P100 проверена. Микрофон и распознавание речи не проверены; сейчас доступны только текстовые ответы. Запись фразы можно повторить в любой момент.",
                )
                .into(),
            );
            let retry = text(
                ru,
                "The speech check did not pass. Record the phrase again to enable speech recognition. ",
                "Проверка речи не пройдена. Запишите фразу ещё раз, чтобы включить распознавание речи. ",
            );
            w.set_p100_speech_detail(format!("{retry}{}", speech::prompt(ru)).into());
        });
    }
    {
        let weak = win.as_weak();
        win.on_p100_back(move || {
            let Some(w) = weak.upgrade() else { return };
            w.invoke_p100_cancel();
            w.set_p100_mode(false);
            set_form(&w);
            super::super::save_wizard_progress(&w);
        });
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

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
        assert!(approved_wait_text(true).contains("P100 освободится"));
        assert!(approved_wait_text(false).contains("owner approved"));
        assert!(approved_wait_text(false).contains("become free"));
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
        assert!(ui.contains("Work with text only"));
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
