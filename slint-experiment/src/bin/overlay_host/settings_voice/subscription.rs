use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};

use overlay_backend::config::Config;
use overlay_backend::guided_setup::subscription::{ServiceCatalogue, Speech};

use super::super::tile_copy::{self, subscription_tts};
use super::{ComponentHandle, ModelRc, SettingsWindow, SharedString, VecModel};
use subscription_tts::SUBSCRIPTION_VOICE_SUPPORTED;

pub(crate) const TAB: i32 = 5;
static GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct Browse {
    open: bool,
    catalogue: Option<Vec<Speech>>,
    pending: Option<subscription_tts::Voice>,
    verifying: bool,
}

thread_local! {
    static BROWSE: RefCell<Browse> = RefCell::new(Browse::default());
}

pub(crate) fn reset() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
    BROWSE.with_borrow_mut(|state| *state = Browse::default());
}

pub(super) fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

pub(crate) fn is_open() -> bool {
    BROWSE.with_borrow(|state| state.open)
}

fn message(ru: bool, russian: &str, english: &str) -> SharedString {
    SharedString::from(if ru { russian } else { english })
}

pub(crate) fn populate_engines(win: &SettingsWindow, cfg: &Config) -> bool {
    reset();
    if !SUBSCRIPTION_VOICE_SUPPORTED && cfg.uses_subscription_tts() {
        let ru = cfg.ui_is_ru();
        let choices = vec![
            SharedString::from("Piper"),
            SharedString::from(super::tera_engine_label(ru)),
            SharedString::from(super::zonos_engine_label()),
            message(
                ru,
                "Подписка недоступна на этой платформе",
                "Subscription unavailable on this platform",
            ),
        ];
        win.set_tts_engine_index(-1);
        win.set_tts_engine_names(ModelRc::new(VecModel::from(choices)));
        win.set_tts_engine_index(3);
        win.set_tts_available(false);
        win.set_tts_voice_names(ModelRc::new(VecModel::<SharedString>::default()));
        win.set_tts_voice_index(-1);
        return true;
    }
    let active = SUBSCRIPTION_VOICE_SUPPORTED && cfg.uses_subscription_tts();
    render_engines(win, cfg.ui_is_ru(), active);
    if active {
        render_voices(win, cfg, None, true);
    }
    active
}

fn render_engines(win: &SettingsWindow, ru: bool, subscription_visible: bool) {
    let piper = SharedString::from("Piper");
    let tera = SharedString::from(super::tera_engine_label(ru));
    let zonos = SharedString::from(super::zonos_engine_label());
    let subscription = message(ru, "По подписке (онлайн)", "Subscription (online)");
    let choices = if !SUBSCRIPTION_VOICE_SUPPORTED {
        vec![piper, tera, zonos]
    } else if subscription_visible {
        vec![subscription, tera, piper, zonos]
    } else {
        vec![piper, tera, zonos, subscription]
    };
    win.set_tts_engine_index(-1);
    win.set_tts_engine_names(ModelRc::new(VecModel::from(choices)));
    if subscription_visible {
        win.set_tts_engine_index(0);
    }
}

fn render_voices(win: &SettingsWindow, cfg: &Config, voices: Option<&[Speech]>, browse: bool) {
    let ru = cfg.ui_is_ru();
    let voice = subscription_tts::Voice::confirmed(cfg);
    let saved = voice.as_ref().map_or_else(
        || message(ru, "Выберите голос", "Choose a voice"),
        |choice| {
            let label = if ru {
                "Сохранённый голос"
            } else {
                "Saved voice"
            };
            SharedString::from(format!("{label} ({})", choice.processor))
        },
    );
    let mut names = vec![saved];
    let mut index = 0;
    if let Some(voices) = voices {
        for entry in voices {
            let candidate = subscription_tts::Voice::from(entry);
            if voice.as_ref() == Some(&candidate) {
                index = names.len() as i32;
            }
            names.push(SharedString::from(format!(
                "{} ({})",
                entry.name, entry.processor
            )));
        }
    }
    if browse {
        names.push(message(
            ru,
            "Открыть каталог голосов",
            "Browse subscription voices",
        ));
    }
    win.set_tts_available(true);
    win.set_tts_voice_index(-1);
    win.set_tts_voice_names(ModelRc::new(VecModel::from(names)));
    win.set_tts_voice_index(index);
}

pub(super) fn engine_for_index(
    win: &SettingsWindow,
    cfg: &Config,
    index: i32,
) -> Option<&'static str> {
    let zonos = overlay_backend::zonos::ENGINE;
    if !SUBSCRIPTION_VOICE_SUPPORTED {
        return match index {
            0 => Some("piper"),
            1 => Some("tera"),
            2 => Some(zonos),
            _ => None,
        };
    }
    let subscription_visible = cfg.uses_subscription_tts() || is_open();
    match (subscription_visible, index) {
        (true, 0) => {
            browse(win, cfg);
            None
        }
        (true, 1) => Some("tera"),
        (true, 2) => Some("piper"),
        (true, 3) => Some(zonos),
        (false, 0) => Some("piper"),
        (false, 1) => Some("tera"),
        (false, 2) => Some(zonos),
        (false, 3) => {
            browse(win, cfg);
            None
        }
        _ => None,
    }
}

fn browse(win: &SettingsWindow, cfg: &Config) {
    if !is_visible(win) {
        return;
    }
    if super::reject_locked_edit(win, cfg) {
        return;
    }
    let Some((config, runtime)) = subscription_tts::context() else {
        return;
    };
    reset();
    let generation = generation();
    BROWSE.with_borrow_mut(|state| state.open = true);
    let ru = cfg.ui_is_ru();
    render_engines(win, ru, true);
    super::byo::append_choice(win, ru);
    render_voices(win, cfg, None, false);
    win.set_tts_test_tone(super::VoiceTone::Note as i32);
    win.set_tts_test_status(message(
        ru,
        "Загружаем каталог голосов...",
        "Loading subscription voices...",
    ));
    let weak = win.as_weak();
    let _task = runtime.spawn(async move {
        let voices = if GENERATION.load(Ordering::Acquire) == generation
            && !subscription_tts::changes_locked(&config.read())
        {
            ServiceCatalogue::load("")
                .await
                .ok()
                .map(|catalogue| catalogue.capabilities().tts.clone())
        } else {
            None
        };
        let _ = slint::invoke_from_event_loop(move || {
            let Some(win) = current_window(&weak, generation) else {
                return;
            };
            let config = config.read();
            if super::reject_locked_edit(&win, &config) {
                return;
            }
            let has_voices = voices.as_ref().is_some_and(|list| !list.is_empty());
            render_voices(
                &win,
                &config,
                voices.as_deref().filter(|_| has_voices),
                !has_voices,
            );
            BROWSE.with_borrow_mut(|state| state.catalogue = voices.filter(|_| has_voices));
            let status = if has_voices {
                message(
                    config.ui_is_ru(),
                    "Выберите голос и нажмите «Проверить голос», чтобы сохранить его после проверки без воспроизведения.",
                    "Choose a voice, then click Test voice to verify and save it without playing audio.",
                )
            } else {
                message(
                    config.ui_is_ru(),
                    "Голоса подписки недоступны.",
                    "Subscription voices are unavailable.",
                )
            };
            win.set_tts_test_tone(if has_voices {
                super::VoiceTone::Note as i32
            } else {
                super::VoiceTone::Error as i32
            });
            win.set_tts_test_status(status);
        });
    });
}

fn is_visible(win: &SettingsWindow) -> bool {
    win.get_active_tab() == TAB && win.window().is_visible()
}

pub(super) fn current_window(
    weak: &slint::Weak<SettingsWindow>,
    requested: u64,
) -> Option<SettingsWindow> {
    if generation() != requested {
        return None;
    }
    weak.upgrade().filter(is_visible)
}

pub(super) fn select_voice(win: &SettingsWindow, idx: i32) {
    if !is_visible(win) {
        return;
    }
    let Some((config, _)) = subscription_tts::context() else {
        return;
    };
    let cfg = config.read();
    if super::reject_locked_edit(win, &cfg) {
        return;
    }
    let (candidate, should_browse) = BROWSE.with_borrow(|state| {
        let index = usize::try_from(idx).ok().and_then(|idx| idx.checked_sub(1));
        match &state.catalogue {
            Some(voices) => (
                index
                    .and_then(|index| voices.get(index))
                    .map(subscription_tts::Voice::from),
                false,
            ),
            None => (None, index == Some(0)),
        }
    });
    if should_browse {
        browse(win, &cfg);
        return;
    }
    GENERATION.fetch_add(1, Ordering::AcqRel);
    let has_candidate = candidate.is_some();
    BROWSE.with_borrow_mut(|state| {
        state.pending = candidate;
        state.verifying = false;
    });
    let status = if has_candidate {
        message(
            cfg.ui_is_ru(),
            "Голос ещё не сохранён. Нажмите «Проверить голос»: короткая проба не будет воспроизведена.",
            "Voice not saved. Click Test voice to send a short sample without playing audio.",
        )
    } else {
        SharedString::default()
    };
    win.set_tts_test_tone(super::VoiceTone::Note as i32);
    win.set_tts_test_status(status);
}

pub(super) fn verify_pending(win: &SettingsWindow) -> bool {
    if !is_visible(win) || !is_open() {
        return false;
    }
    let Some((config, runtime)) = subscription_tts::context() else {
        return false;
    };
    let candidate = BROWSE.with_borrow(|state| state.pending.clone());
    let Some(candidate) = candidate else {
        return false;
    };
    if BROWSE.with_borrow(|state| state.verifying) {
        return true;
    }
    let cfg = config.read();
    if super::reject_locked_edit(win, &cfg) {
        return true;
    }
    let Some(previous) = subscription_tts::SavedSelection::capture(&cfg) else {
        return true;
    };
    let ru = cfg.ui_is_ru();
    BROWSE.with_borrow_mut(|state| state.verifying = true);
    win.set_tts_test_tone(super::VoiceTone::Note as i32);
    win.set_tts_test_status(message(
        ru,
        "Проверяем голос...",
        "Verifying subscription voice...",
    ));
    drop(cfg);
    let generation = GENERATION.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    let weak = win.as_weak();
    let _task = runtime.spawn(async move {
        let verified = candidate
            .verify_sample(|| {
                GENERATION.load(Ordering::Acquire) == generation
                    && previous.is_current(&config.read())
            })
            .await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(win) = current_window(&weak, generation) else {
                return;
            };
            let saved = verified.is_some_and(|voice| voice.persist(config, &previous));
            let cfg = config.read();
            let ru = cfg.ui_is_ru();
            if super::reject_locked_edit(&win, &cfg) {
                return;
            }
            BROWSE.with_borrow_mut(|state| {
                state.pending = None;
                state.verifying = false;
                render_voices(&win, &cfg, state.catalogue.as_deref(), false);
            });
            drop(cfg);
            let status = if saved {
                tile_copy::stop_read_aloud();
                tile_copy::refresh_speak_availability();
                message(
                    ru,
                    "Голос проверен и сохранён. Для прослушивания нажмите «Проверить голос» ещё раз.",
                    "Voice verified and saved. Click Test voice again to listen.",
                )
            } else {
                message(
                    ru,
                    "Не удалось применить голос. Текущий выбор не изменён.",
                    "Could not apply the voice. Your selection is unchanged.",
                )
            };
            win.set_tts_test_tone(if saved {
                super::VoiceTone::Saved as i32
            } else {
                super::VoiceTone::Error as i32
            });
            win.set_tts_test_status(status);
        });
    });
    true
}
