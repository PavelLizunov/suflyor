use super::{model, SettingsWindow};
use overlay_backend::{audio, config};
use slint::{ComponentHandle, SharedString};
use std::cell::RefCell;

type Devices = Vec<(String, String)>;

thread_local! {
    static INPUTS: RefCell<Devices> = const { RefCell::new(Vec::new()) };
    static OUTPUTS: RefCell<Devices> = const { RefCell::new(Vec::new()) };
}

fn labels(inputs: &Devices, default: &str) -> Vec<String> {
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

fn selection(inputs: &Devices, index: i32) -> Option<Option<String>> {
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

fn device_rows(
    devices: &Devices,
    saved: Option<&str>,
    default: &str,
    unavailable: &str,
) -> (Vec<String>, i32, bool) {
    let mut names = labels(devices, default);
    match saved {
        None => (names, 0, false),
        Some(id) => match devices.iter().position(|(available, _)| available == id) {
            Some(index) => (names, (index + 1) as i32, false),
            None => {
                names.push(unavailable.to_owned());
                let index = (names.len() - 1) as i32;
                (names, index, true)
            }
        },
    }
}

fn show(win: &SettingsWindow, cfg: &config::SharedConfig) {
    let (saved, output, legacy, fallback) = {
        let current = cfg.read();
        let saved = saved_input(&current);
        let legacy = saved.is_none()
            && current
                .mic_device
                .as_deref()
                .is_some_and(|name| !name.trim().is_empty());
        (
            saved.map(str::to_owned),
            current.macos_system_output_uid.clone(),
            legacy,
            current.macos_mic_fallback,
        )
    };
    let (names, index, missing) = INPUTS.with_borrow(|inputs| {
        device_rows(
            inputs,
            saved.as_deref(),
            win.get_audio_default_label().as_str(),
            win.get_macos_mic_missing_label().as_str(),
        )
    });
    win.set_mic_devices(model(names));
    win.set_mic_device_index(index);
    win.set_mic_device_missing(missing);
    win.set_mic_devices_empty(INPUTS.with_borrow(Vec::is_empty));
    win.set_macos_mic_legacy(legacy);
    win.set_macos_mic_selected(saved.is_some());
    win.set_macos_mic_fallback(saved.is_some() && fallback);
    let (names, index, missing) = OUTPUTS.with_borrow(|outputs| {
        device_rows(
            outputs,
            output.as_deref(),
            win.get_macos_system_mix_label().as_str(),
            win.get_macos_output_missing_label().as_str(),
        )
    });
    win.set_system_devices(model(names));
    win.set_system_device_index(index);
    win.set_system_device_missing(missing);
    win.set_system_devices_empty(OUTPUTS.with_borrow(Vec::is_empty));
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
        let outputs = audio::list_system_capture_outputs();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(win) = weak.upgrade() else { return };
            let failed = inputs.is_err() || outputs.is_err();
            if let Ok(inputs) = inputs {
                INPUTS.with_borrow_mut(|current| *current = inputs);
            }
            if let Ok(outputs) = outputs {
                OUTPUTS.with_borrow_mut(|current| *current = outputs);
            }
            show(&win, &cfg);
            win.set_audio_devices_failed(failed);
            win.set_audio_devices_loading(false);
        });
    });
}

enum Change {
    Select(Option<String>),
    SelectOutput(Option<String>),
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
        Change::SelectOutput(selected) => candidate.macos_system_output_uid = selected,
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
        let output = matches!(&change, Change::SelectOutput(_));
        let saved = persist_change(cfg, change, config::save).is_ok();
        win.set_audio_save_state(if saved { 1 } else { 2 });
        if saved {
            if output {
                super::super::diagnostics::cancel_mac_system_cue();
                win.set_diag_sys_level(3);
                win.set_diag_sys_detail(SharedString::default());
            } else {
                win.set_mic_test_result(SharedString::default());
            }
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
    win.on_system_device_selected(move |index| {
        if let Some(win) = weak.upgrade() {
            let change = OUTPUTS
                .with_borrow(|outputs| selection(outputs, index))
                .map(Change::SelectOutput);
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
    fn missing_output_never_becomes_default_unless_explicitly_selected() {
        let outputs = vec![("present-uid".into(), "Speakers".into())];
        let (names, index, missing) =
            device_rows(&outputs, Some("absent-uid"), "System mix", "Missing");
        assert_eq!(names, ["System mix", "Speakers", "Missing"]);
        assert!(missing);
        assert_eq!(selection(&outputs, index), None);
        let cfg: config::SharedConfig = Default::default();
        cfg.write().macos_system_output_uid = Some("absent-uid".into());
        assert!(
            persist_change(&cfg, Change::SelectOutput(None), |_| anyhow::bail!(
                "save failed"
            ))
            .is_err()
        );
        assert_eq!(
            cfg.read().system_capture_device().as_deref(),
            Some("absent-uid")
        );
        persist_change(&cfg, Change::SelectOutput(None), |_| Ok(())).unwrap();
        assert!(cfg.read().system_capture_device().is_none());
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
