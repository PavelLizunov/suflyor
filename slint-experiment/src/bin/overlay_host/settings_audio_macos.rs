use super::{model, SettingsWindow};
use overlay_backend::{audio, config};
use slint::{ComponentHandle, SharedString};
use std::cell::RefCell;

type Inputs = Vec<(String, String)>;

thread_local! {
    static INPUTS: RefCell<Inputs> = const { RefCell::new(Vec::new()) };
}

fn labels(inputs: &Inputs, default: &str) -> Vec<String> {
    let mut names = vec![default.to_owned()];
    for (index, (_, name)) in inputs.iter().enumerate() {
        let same_name = |(_, other): &(String, String)| other == name;
        if name == default || inputs.iter().filter(|input| same_name(input)).count() > 1 {
            let occurrence = inputs[..=index]
                .iter()
                .filter(|input| same_name(input))
                .count();
            names.push(format!("{name} ({occurrence})"));
        } else {
            names.push(name.clone());
        }
    }
    names
}

fn selection(inputs: &Inputs, index: i32) -> Option<Option<String>> {
    match usize::try_from(index).ok()? {
        0 => Some(None),
        index => inputs.get(index - 1).map(|(id, _)| Some(id.clone())),
    }
}

fn saved_input(config: &config::Config) -> Option<&str> {
    config
        .mic_device
        .as_deref()
        .filter(|name| name.starts_with(config::MACOS_MIC_UID_PREFIX))
}

fn show(win: &SettingsWindow, cfg: &config::SharedConfig) {
    let (saved, legacy, fallback) = {
        let current = cfg.read();
        let saved = saved_input(&current);
        let legacy = saved.is_none()
            && current
                .mic_device
                .as_deref()
                .is_some_and(|name| !name.trim().is_empty());
        (saved.map(str::to_owned), legacy, current.macos_mic_fallback)
    };
    let (names, index, missing, empty) = INPUTS.with_borrow(|inputs| {
        let mut names = labels(inputs, win.get_audio_default_label().as_str());
        let mut missing = false;
        let index = saved.as_ref().map_or(0, |id| {
            if let Some(index) = inputs.iter().position(|(available, _)| available == id) {
                index + 1
            } else {
                missing = true;
                names.push(win.get_macos_mic_missing_label().to_string());
                names.len() - 1
            }
        });
        (names, index, missing, inputs.is_empty())
    });
    win.set_mic_devices(model(names));
    win.set_mic_device_index(index as i32);
    win.set_mic_device_missing(missing);
    win.set_mic_devices_empty(empty);
    win.set_macos_mic_legacy(legacy);
    win.set_macos_mic_selected(saved.is_some());
    win.set_macos_mic_fallback(saved.is_some() && fallback);
}

pub(super) fn refresh(win: &SettingsWindow, cfg: &config::SharedConfig) {
    if win.get_audio_devices_loading() {
        return;
    }
    win.set_audio_devices_loading(true);
    win.set_audio_devices_failed(false);
    let weak = win.as_weak();
    let cfg = cfg.clone();
    std::thread::spawn(move || {
        let inputs = audio::list_microphone_devices();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(win) = weak.upgrade() else { return };
            let failed = inputs.is_err();
            INPUTS.with_borrow_mut(|current| *current = inputs.unwrap_or_default());
            show(&win, &cfg);
            win.set_audio_devices_failed(failed);
            win.set_audio_devices_loading(false);
        });
    });
}

enum Change {
    Select(Option<String>),
    Fallback(bool),
}

fn persist_change(
    cfg: &config::SharedConfig,
    change: Change,
    persist: impl FnOnce(&config::Config) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut current = cfg.write();
    let mut candidate = current.clone();
    match change {
        Change::Select(selected) => {
            if selected.is_none() || saved_input(&candidate) != selected.as_deref() {
                candidate.macos_mic_fallback = false;
            }
            candidate.mic_device = selected;
        }
        Change::Fallback(enabled) => {
            if saved_input(&candidate).is_none() {
                anyhow::bail!("no selected microphone");
            }
            candidate.macos_mic_fallback = enabled;
        }
    }
    persist(&candidate)?;
    *current = candidate;
    Ok(())
}

fn apply(win: &SettingsWindow, cfg: &config::SharedConfig, change: Option<Change>) {
    if let Some(change) = change.filter(|change| {
        matches!(change, Change::Fallback(_))
            || (!win.get_audio_devices_loading() && !win.get_audio_devices_failed())
    }) {
        let saved = persist_change(cfg, change, config::save).is_ok();
        win.set_audio_save_state(if saved { 1 } else { 2 });
        if saved {
            win.set_mic_test_result(SharedString::default());
        }
    }
    show(win, cfg);
}

pub(super) fn wire(win: &SettingsWindow, cfg: &config::SharedConfig) {
    let weak = win.as_weak();
    let current = cfg.clone();
    win.on_mic_device_index_selected(move |index| {
        if let Some(win) = weak.upgrade() {
            let change = INPUTS
                .with_borrow(|inputs| selection(inputs, index))
                .map(Change::Select);
            apply(&win, &current, change);
        }
    });
    let weak = win.as_weak();
    let current = cfg.clone();
    win.on_macos_mic_fallback_changed(move |enabled| {
        if let Some(win) = weak.upgrade() {
            apply(&win, &current, Some(Change::Fallback(enabled)));
        }
    });
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn identical_names_have_distinct_saved_ids_without_visible_uids() {
        let inputs = vec![
            ("macos-uid:a".into(), "USB mic".into()),
            ("macos-uid:b".into(), "USB mic".into()),
        ];
        assert_eq!(
            labels(&inputs, "Default"),
            ["Default", "USB mic (1)", "USB mic (2)"]
        );
        assert_eq!(selection(&inputs, 2), Some(Some("macos-uid:b".into())));
        assert_eq!(selection(&inputs, 3), None);
    }

    #[test]
    fn fallback_save_failure_and_explicit_default_do_not_leave_consent_enabled() {
        let cfg: config::SharedConfig = Default::default();
        cfg.write().mic_device = Some("macos-uid:a".into());
        assert!(
            persist_change(&cfg, Change::Fallback(true), |_| anyhow::bail!(
                "synthetic failure"
            ))
            .is_err()
        );
        assert!(!cfg.read().macos_mic_fallback);
        persist_change(&cfg, Change::Fallback(true), |_| Ok(())).unwrap();
        assert!(cfg.read().macos_mic_fallback);
        persist_change(&cfg, Change::Select(None), |_| Ok(())).unwrap();
        assert!(!cfg.read().macos_mic_fallback);
        assert!(cfg.read().mic_device.is_none());
    }

    #[test]
    fn fallback_consent_belongs_to_the_selected_input() {
        let cfg: config::SharedConfig = Default::default();
        cfg.write().mic_device = Some("macos-uid:a".into());
        persist_change(&cfg, Change::Fallback(true), |_| Ok(())).unwrap();
        persist_change(&cfg, Change::Select(Some("macos-uid:a".into())), |_| Ok(())).unwrap();
        assert!(cfg.read().macos_mic_fallback);
        persist_change(&cfg, Change::Select(Some("macos-uid:b".into())), |_| Ok(())).unwrap();
        assert_eq!(cfg.read().mic_device.as_deref(), Some("macos-uid:b"));
        assert!(!cfg.read().macos_mic_fallback);
    }
}
