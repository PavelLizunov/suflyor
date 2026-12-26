//! One-shot request from the interactive, per-user Windows installer.
//! A silent install or an upgrade must never initiate a voice download.
use super::{app_bootstrap, settings_voice, ComponentHandle, SettingsWindow, WizardWindow};
use overlay_backend::config::SharedConfig;
use std::io::Read;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Voice {
    Piper,
    Tera,
    Nini,
}

fn request(bytes: &[u8], new_profile: bool) -> Option<Voice> {
    if !new_profile {
        return None;
    }
    match bytes {
        b"piper" => Some(Voice::Piper),
        b"tera" => Some(Voice::Tera),
        b"zonos" => Some(Voice::Nini),
        _ => None,
    }
}

fn take_request() -> Option<Voice> {
    let path = std::env::current_exe()
        .ok()?
        .with_file_name("setup-voice.txt");
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > 5 {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .ok()?
        .take(6)
        .read_to_end(&mut bytes)
        .ok()?;
    std::fs::remove_file(path).ok()?;
    request(&bytes, app_bootstrap::new_profile())
}

pub(super) fn apply(
    wizard: &WizardWindow,
    settings: &std::cell::RefCell<Option<SettingsWindow>>,
    cfg: &SharedConfig,
) {
    let Some(voice) = take_request() else { return };
    // Show normal progress, error and cancellation controls. Closing Settings
    // returns to the onboarding step that was visible before this handoff.
    wizard.invoke_open_setup_settings(settings_voice::subscription::TAB);
    let Some(panel) = settings
        .borrow()
        .as_ref()
        .map(ComponentHandle::clone_strong)
    else {
        return;
    };
    {
        let c = cfg.read();
        if super::tile_copy::subscription_tts::changes_locked(&c)
            || c.tts_engine != "tera"
            || c.tts_voice != "tera:ru_f1"
        {
            return;
        }
    }
    match voice {
        Voice::Nini => {
            settings_voice::install_zonos_from_setup(&panel, cfg);
        }
        Voice::Piper => {
            panel.invoke_tts_engine_changed(0);
            if cfg.read().tts_engine == "piper" && !panel.get_tts_available() {
                panel.invoke_tts_install_clicked();
            }
        }
        Voice::Tera => {
            if !panel.get_tts_available() {
                panel.invoke_tera_install_clicked();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_fresh_profile_accepts_an_explicit_local_choice() {
        for (marker, voice) in [
            ("piper", Voice::Piper),
            ("tera", Voice::Tera),
            ("zonos", Voice::Nini),
        ] {
            assert_eq!(request(marker.as_bytes(), true), Some(voice));
            assert_eq!(request(marker.as_bytes(), false), None);
        }
        for marker in ["", "later", "zonos\n", "cloud", "../x", "ZONOS"] {
            assert_eq!(request(marker.as_bytes(), true), None);
        }
    }
}
