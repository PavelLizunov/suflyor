//! Source-level regression guard for the experimental TeraTTS settings section.
//!
//! The install status can wrap while a download is in flight.  The section must
//! retain its natural height; otherwise Slint compresses it and the speed picker
//! overlays the Install model / Cancel controls.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

fn settings_source() -> String {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(manifest.join("ui/settings_panel.slint"))
        .expect("settings panel source must be readable")
}

#[test]
fn voice_pickers_follow_host_updates_after_a_local_selection() {
    let source = settings_source();
    for (name, count) in [("engine", 1), ("voice", 3), ("rate", 1)] {
        // ComboBox writes its index on selection. A one-way binding then
        // stops reflecting catalogue reordering, rejected writes and reopen.
        let binding = format!("current-index <=> root.tts-{name}-index;");
        assert_eq!(source.matches(&binding).count(), count, "{binding}");
    }
}

#[test]
fn tera_install_controls_keep_natural_height_before_speed_picker() {
    let source = settings_source();
    let marker = "if root.tts-engine-index == 1 : WrapBlock {";
    let tera_start = source
        .find(marker)
        .expect("Tera settings section must exist");
    let tera = &source[tera_start..];
    let speed = tera
        .find("// Speed preset")
        .expect("speed picker must follow Tera section");
    let tera = &tera[..speed];

    assert!(
        tera.contains("vertical-stretch: 0;"),
        "Tera section must not be compressed into the speed picker"
    );
    assert!(
        tera.contains("min-height: root.tts-available"),
        "installed-state height must follow the predicate that shows the voice row"
    );
    assert!(
        tera.contains("? (root.tera-install-phase != 0 ? 164px : root.tera-installing ? 145px : 107px)")
            && tera.contains(": (root.tera-install-phase != 0 ? 128px : 108px);"),
        "Tera status and install controls need their own reserved vertical space, including the installed voice row"
    );
    assert!(
        tera.contains("if !root.tts-available || root.tera-installing : HorizontalLayout"),
        "installed models must not leave a disabled Install model button"
    );
    assert!(tera.contains("enabled: !root.tera-installing && !root.tts-available;"));
    let install = tera
        .find("@tr(\"Install model\")")
        .expect("install button must exist");
    let cancel = tera
        .find("@tr(\"Cancel\")")
        .expect("cancel button must exist");
    assert!(
        install < cancel,
        "cancel must stay beside the install control"
    );
}
