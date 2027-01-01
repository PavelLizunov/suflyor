use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};

use overlay_backend::config::{self, Config, SharedConfig};
use overlay_backend::tts::byo::{self, SpeechError, ENGINE, VOICE};
use slint::Model;

use super::{ComponentHandle, ModelRc, SettingsWindow, SharedString, VecModel};

const SAMPLE: &str = "This is a voice test.";
static GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct Trial {
    preview: bool,
    open_key_settings: bool,
    request: Option<tokio::task::AbortHandle>,
}

thread_local! {
    static TRIAL: RefCell<Trial> = RefCell::new(Trial::default());
}

struct Selection {
    engine: String,
    voice: String,
    processor: String,
    previous_local_voice: String,
}

impl Selection {
    fn from_config(cfg: &Config) -> Self {
        Self {
            engine: cfg.tts_engine.clone(),
            voice: cfg.tts_voice.clone(),
            processor: cfg.subscription_tts_processor.clone(),
            previous_local_voice: cfg.tts_previous_local_voice.clone(),
        }
    }

    fn can_apply(&self, cfg: &Config) -> bool {
        !super::super::tile_copy::subscription_tts::changes_locked(cfg)
            && self.engine == cfg.tts_engine
            && self.voice == cfg.tts_voice
            && self.processor == cfg.subscription_tts_processor
            && self.previous_local_voice == cfg.tts_previous_local_voice
    }
}

pub(crate) fn reset() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
    TRIAL.with_borrow_mut(|trial| {
        if let Some(request) = trial.request.take() {
            request.abort();
        }
        *trial = Trial::default();
    });
}

pub(crate) fn is_pending() -> bool {
    TRIAL.with_borrow(|trial| trial.preview || trial.open_key_settings || trial.request.is_some())
}

fn message(ru: bool, russian: &str, english: &str) -> SharedString {
    SharedString::from(if ru { russian } else { english })
}

fn byo_slot(win: &SettingsWindow) -> Option<i32> {
    if !cfg!(windows) {
        return None;
    }
    let count = win.get_tts_engine_names().row_count();
    (count >= 5).then(|| i32::try_from(count - 1).unwrap_or(i32::MAX))
}

pub(super) fn selected(win: &SettingsWindow) -> bool {
    byo_slot(win) == Some(win.get_tts_engine_index())
}

pub(super) fn is_index(win: &SettingsWindow, index: i32) -> bool {
    cfg!(windows) && byo_slot(win) == Some(index)
}

pub(super) fn uses_online_voice(cfg: &Config) -> bool {
    cfg.uses_subscription_tts() || cfg.tts_engine == ENGINE
}

pub(crate) fn append_choice(win: &SettingsWindow, ru: bool) {
    if !cfg!(windows) {
        return;
    }
    let model = win.get_tts_engine_names();
    let base = if super::super::tile_copy::subscription_tts::SUBSCRIPTION_VOICE_SUPPORTED {
        4
    } else {
        3
    };
    if model.row_count() != base {
        return;
    }
    let mut names: Vec<SharedString> = model.iter().collect();
    names.push(message(
        ru,
        "OpenAI (свой ключ API)",
        "OpenAI (your own API key)",
    ));
    win.set_tts_engine_names(ModelRc::new(VecModel::from(names)));
}

pub(super) fn preview(win: &SettingsWindow, cfg: &Config) {
    super::super::settings_controller::populate_tts_voices(win, cfg);
    if !byo::is_available() && cfg.tts_engine != ENGINE {
        win.set_tts_test_tone(super::VoiceTone::Error as i32);
        win.set_tts_test_status(unavailable(cfg.ui_is_ru()));
        return;
    }
    TRIAL.with_borrow_mut(|trial| trial.preview = cfg.tts_engine != ENGINE);
    render(win, cfg.ui_is_ru());
}

pub(crate) fn populate_selected(win: &SettingsWindow, cfg: &Config) -> bool {
    if cfg.tts_engine != ENGINE {
        return false;
    }
    if !cfg!(windows) {
        let ru = cfg.ui_is_ru();
        let mut names: Vec<SharedString> = win.get_tts_engine_names().iter().collect();
        let slot = names.len() as i32;
        let label = message(
            ru,
            "Голос OpenAI доступен только в Windows",
            "OpenAI voice is available on Windows only",
        );
        names.push(label.clone());
        win.set_tts_engine_names(ModelRc::new(VecModel::from(names)));
        win.set_tts_engine_index(slot);
        win.set_tts_available(false);
        win.set_tts_voice_names(ModelRc::new(VecModel::<SharedString>::default()));
        win.set_tts_voice_index(-1);
        win.set_tts_test_tone(super::VoiceTone::Error as i32);
        win.set_tts_test_status(label);
        return true;
    }
    render(win, cfg.ui_is_ru());
    true
}

fn unavailable(ru: bool) -> SharedString {
    message(
        ru,
        "Голос OpenAI недоступен с 6 января 2027 года (UTC). Выберите другой движок.",
        "OpenAI voice is unavailable from January 6, 2027 (UTC). Choose another engine.",
    )
}

fn render(win: &SettingsWindow, ru: bool) {
    win.set_zonos_engine_active(false);
    let available = byo::is_available();
    let voice = message(
        ru,
        "Coral · OpenAI (голос ИИ)",
        "Coral · OpenAI (AI-generated)",
    );
    win.set_tts_engine_index(win.get_tts_engine_names().row_count().saturating_sub(1) as i32);
    win.set_tts_available(available);
    win.set_tts_voice_names(ModelRc::new(VecModel::from(vec![voice])));
    win.set_tts_voice_index(0);
    win.set_tts_test_tone(if available {
        super::VoiceTone::Note as i32
    } else {
        super::VoiceTone::Error as i32
    });
    win.set_tts_test_status(if available {
        message(
            ru,
            "Coral · OpenAI (голос ИИ). «Проверить голос» отправит в OpenAI только фиксированную тестовую фразу. Возможна плата, звука не будет. После настройки озвучка отправляет в OpenAI выбранный вами текст. Доступно до 6 января 2027 года (UTC).",
            "Coral · OpenAI (AI-generated). Test voice sends only a fixed sample to OpenAI and may incur a charge. No audio is played. After setup, Read aloud sends the text you choose to OpenAI. Available until January 6, 2027 (UTC).",
        )
    } else {
        unavailable(ru)
    });
}

pub(super) fn test(win: &SettingsWindow, cfg: &SharedConfig) -> bool {
    if !selected(win) {
        return false;
    }
    if win.get_active_tab() != super::subscription::TAB || !win.window().is_visible() {
        return true;
    }
    let ru = cfg.read().ui_is_ru();
    if !byo::is_available() {
        win.set_tts_test_tone(super::VoiceTone::Error as i32);
        win.set_tts_test_status(unavailable(ru));
        return true;
    }
    if TRIAL.with_borrow(|trial| trial.request.is_some()) {
        return true;
    }

    let before = {
        let current = cfg.read();
        if super::reject_locked_edit(win, &current) {
            return true;
        }
        Selection::from_config(&current)
    };
    if TRIAL.with_borrow(|trial| trial.open_key_settings) {
        super::super::settings_controller::populate_tts_voices(win, &cfg.read());
        win.set_tts_test_tone(0);
        win.set_tts_test_status("".into());
        win.invoke_model_source_browse(2);
        win.set_cloud_service_index(1);
        win.set_active_tab(11);
        win.invoke_tab_selected(11);
        return true;
    }

    let Some((_, runtime)) = super::super::tile_copy::subscription_tts::context() else {
        win.set_tts_test_tone(super::VoiceTone::Error as i32);
        win.set_tts_test_status(super::tts_unavailable_status(ru).into());
        return true;
    };
    win.set_tts_test_tone(super::VoiceTone::Note as i32);
    win.set_tts_test_status(message(
        ru,
        "Проверяем голос OpenAI…",
        "Verifying OpenAI voice…",
    ));
    let generation = GENERATION.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    let cfg = cfg.clone();
    let weak = win.as_weak();
    let task = runtime.spawn(async move {
        let result = byo::synthesize_if(SAMPLE, || {
            GENERATION.load(Ordering::Acquire) == generation && before.can_apply(&cfg.read())
        })
        .await
        .map(|_| ());
        let _ = slint::invoke_from_event_loop(move || {
            if GENERATION.load(Ordering::Acquire) != generation {
                return;
            }
            TRIAL.with_borrow_mut(|trial| trial.request = None);
            let Some(win) = weak.upgrade() else { return };
            if !selected(&win)
                || win.get_active_tab() != super::subscription::TAB
                || !win.window().is_visible()
            {
                return;
            }
            finish(&win, &cfg, before, result);
        });
    });
    TRIAL.with_borrow_mut(|trial| trial.request = Some(task.abort_handle()));
    true
}

fn finish(win: &SettingsWindow, cfg: &SharedConfig, before: Selection, result: anyhow::Result<()>) {
    let mut current = cfg.write();
    let ru = current.ui_is_ru();
    if super::reject_locked_edit(win, &current) {
        return;
    }
    if !byo::is_available() {
        win.set_tts_test_tone(super::VoiceTone::Error as i32);
        win.set_tts_test_status(unavailable(ru));
        return;
    }
    if !before.can_apply(&current) {
        super::super::settings_controller::populate_tts_voices(win, &current);
        win.set_tts_test_tone(super::VoiceTone::Error as i32);
        win.set_tts_test_status(message(
            ru,
            "Настройки озвучки изменились. Выберите голос ещё раз.",
            "Read-aloud settings changed. Choose the voice again.",
        ));
        return;
    }
    match result {
        Ok(()) => {
            if current.tts_engine != ENGINE || current.tts_voice != VOICE {
                let mut next = current.clone();
                next.remember_local_voice();
                next.tts_engine = ENGINE.into();
                next.tts_voice = VOICE.into();
                next.subscription_tts_processor.clear();
                if config::save(&next).is_err() {
                    win.set_tts_test_tone(super::VoiceTone::Error as i32);
                    win.set_tts_test_status(message(
                        ru,
                        "Не удалось сохранить выбор. Текущий голос не изменён.",
                        "Could not save the selection. Your current voice is unchanged.",
                    ));
                    return;
                }
                *current = next;
            }
            TRIAL.with_borrow_mut(|trial| trial.preview = false);
            drop(current);
            super::super::tile_copy::stop_read_aloud();
            super::super::tile_copy::refresh_speak_availability();
            win.set_tts_test_tone(super::VoiceTone::Saved as i32);
            win.set_tts_test_status(message(
                ru,
                "Coral · OpenAI (голос ИИ) проверен и сохранён. Повторная проверка снова отправит тестовую фразу за плату. Доступен до 6 января 2027 года (UTC).",
                "Coral · OpenAI (AI-generated) verified and saved. Testing again may incur another charge. Available until January 6, 2027 (UTC).",
            ));
        }
        Err(error) if error.downcast_ref::<SpeechError>() == Some(&SpeechError::MissingKey) => {
            TRIAL.with_borrow_mut(|trial| trial.open_key_settings = true);
            win.set_tts_test_tone(super::VoiceTone::Error as i32);
            win.set_tts_test_status(message(
                ru,
                "Нет ключа OpenAI. Нажмите «Проверить голос» ещё раз, чтобы открыть настройки ключа. Модель ответов не изменится.",
                "No OpenAI API key. Click Test voice again to open the key settings without changing your answer model.",
            ));
        }
        Err(_) => {
            win.set_tts_test_tone(super::VoiceTone::Error as i32);
            win.set_tts_test_status(message(
                ru,
                "Не удалось проверить голос OpenAI. Текущий голос не изменён.",
                "Could not verify the OpenAI voice. Your current voice is unchanged.",
            ));
        }
    }
}
