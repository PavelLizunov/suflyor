//! Download-on-demand installer for the read-aloud neural voices.
//!
//! The voices are large (~63 MB each) so they are NOT bundled in the app
//! installer; the user installs them with a button in Settings → «Озвучка»,
//! exactly like the local-AI model installer ([`crate::local_ai`]). The flow
//! downloads with curl, verifies SHA-256 and extracts with tar into the
//! selected speech model directory. Windows prefers the System32 tools
//! when present. Other platforms resolve both commands by name.
//!
//! Sources are the sherpa-onnx `tts-models` GitHub release (the same Piper
//! voices the app already loads). SHA-256 pins make the download verify-before-
//! use (the security review's requirement — never trust a network artifact).

use crate::download::{curl_download, extract_tar_bz2, verify_sha256};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// A downloadable voice pack.
pub struct VoicePack {
    /// On-disk directory name (also the sherpa archive stem) — stable id.
    pub id: &'static str,
    /// Friendly label for progress messages, Russian UI.
    pub label: &'static str,
    /// Friendly label for progress messages, English UI.
    pub label_en: &'static str,
    /// `.tar.bz2` download URL (sherpa-onnx tts-models release).
    pub url: &'static str,
    /// SHA-256 of the `.tar.bz2`, verified before extraction.
    pub sha256: &'static str,
}

impl VoicePack {
    /// The progress label in the UI's current language. Interpolated into the
    /// localized @tr phase templates ("Downloading: {}…" etc.), so an English
    /// UI no longer shows Cyrillic voice names.
    #[must_use]
    pub fn label_for(&self, ru: bool) -> &'static str {
        if ru {
            self.label
        } else {
            self.label_en
        }
    }
}

/// The voices offered by the installer button. Both are Piper RU (the app's
/// existing engine); Irina = female, Ruslan = male.
pub const VOICE_PACKS: &[VoicePack] = &[
    VoicePack {
        id: "vits-piper-ru_RU-irina-medium",
        label: "Ирина (ж)",
        label_en: "Irina (F)",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/vits-piper-ru_RU-irina-medium.tar.bz2",
        sha256: "1fc0f54e5e084fe287c07909f2f6e0ba6d857864cf800e3ab80286a4e8233008",
    },
    VoicePack {
        id: "vits-piper-ru_RU-ruslan-medium",
        label: "Руслан (м)",
        label_en: "Ruslan (M)",
        url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/vits-piper-ru_RU-ruslan-medium.tar.bz2",
        sha256: "0690b1cad01f86e8db9ba988af24898bdc1af774e23cb2e46b9c730269b6fd83",
    },
];

/// Re-render an in-flight progress label after a live UI-language switch.
/// Handles both one pack and the comma-separated partial-failure list.
#[must_use]
pub fn relocalize_voice_labels(label: &str, ru: bool) -> String {
    let mut out = label.to_string();
    for pack in VOICE_PACKS {
        let target = pack.label_for(ru);
        let source = pack.label_for(!ru);
        out = out.replace(source, target);
    }
    out
}

/// Coarse progress for the Settings UI (no byte bar — the packs are small and
/// the steps are quick; a step label is enough and robust).
pub enum VoiceProgress {
    AlreadyInstalled(String),
    Downloading(String),
    Verifying(String),
    Unpacking(String),
    PackFailed(String),
    AllInstalled,
    PartiallyInstalled(String),
}

/// Shared model root for both installers and speech processes.
#[must_use]
pub fn tts_dir() -> Option<PathBuf> {
    crate::paths::speech_model_dir("tts")
}

/// True when a given pack is already installed (its dir has a model + tokens).
pub(crate) fn pack_installed(dir: &Path) -> bool {
    if !dir.join("tokens.txt").is_file() {
        return false;
    }
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten().any(|e| {
                let path = e.path();
                path.extension().and_then(|x| x.to_str()) == Some("onnx") && path.is_file()
            })
        })
        .unwrap_or(false)
}

/// True when at least one voice is installed (drives "Install" vs "Installed"
/// in the Settings panel).
#[must_use]
pub fn any_voice_installed() -> bool {
    let Some(root) = tts_dir() else {
        return false;
    };
    VOICE_PACKS.iter().any(|p| pack_installed(&root.join(p.id)))
}

/// Download + verify + extract every not-yet-installed voice pack. Blocking —
/// the caller runs it on a worker thread (mirrors `local_ai::install`). `cancel`
/// is polled between packs; `on` receives step messages for the UI. `ru` picks
/// the pack-label language interpolated into the localized phase templates.
pub fn install_voices(cancel: &AtomicBool, on: &dyn Fn(VoiceProgress), ru: bool) -> Result<()> {
    let root = tts_dir().context("APPDATA not set — no voices dir")?;
    std::fs::create_dir_all(&root).with_context(|| format!("create {}", root.display()))?;

    // Install packs INDEPENDENTLY: one pack failing (a transient CDN reset on the
    // 2nd voice) must NOT discard a voice that already installed — otherwise the
    // UI reports total failure while a usable voice sits on disk (the tester's
    // exact case). Succeed if AT LEAST ONE voice ends up installed.
    let mut ok = 0usize;
    let mut failed: Vec<&str> = Vec::new();
    for pack in VOICE_PACKS {
        if cancel.load(Ordering::Acquire) {
            bail!("отменено");
        }
        let dir = root.join(pack.id);
        if pack_installed(&dir) {
            on(VoiceProgress::AlreadyInstalled(
                pack.label_for(ru).to_string(),
            ));
            ok += 1;
            continue;
        }
        match install_one(pack, &root, &dir, ru, on) {
            Ok(()) => ok += 1,
            Err(_) => {
                log::warn!("voice pack '{}' failed", pack.id);
                failed.push(pack.label_for(ru));
                on(VoiceProgress::PackFailed(pack.label_for(ru).to_string()));
            }
        }
    }

    if ok == 0 {
        bail!("не удалось установить ни одного голоса");
    }
    if failed.is_empty() {
        on(VoiceProgress::AllInstalled);
    } else {
        on(VoiceProgress::PartiallyInstalled(failed.join(", ")));
    }
    Ok(())
}

/// Download + verify + extract ONE pack into its dir. On any failure the partial
/// dir is wiped so a half-written pack can't masquerade as installed.
fn install_one(
    pack: &VoicePack,
    root: &Path,
    dir: &Path,
    ru: bool,
    on: &dyn Fn(VoiceProgress),
) -> Result<()> {
    let label = pack.label_for(ru);
    on(VoiceProgress::Downloading(label.to_string()));
    let tarball = root.join(format!("{}.download.tar.bz2", pack.id));
    let _ = std::fs::remove_file(&tarball);
    curl_download(pack.url, &tarball).with_context(|| format!("download {label}"))?;

    on(VoiceProgress::Verifying(label.to_string()));
    verify_sha256(&tarball, pack.sha256, label)?;

    on(VoiceProgress::Unpacking(label.to_string()));
    if let Err(e) = extract_tar_bz2(&tarball, root) {
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_file(&tarball);
        return Err(e).with_context(|| format!("extract {label}"));
    }
    let _ = std::fs::remove_file(&tarball);
    if !pack_installed(dir) {
        let _ = std::fs::remove_dir_all(dir);
        bail!("{label} установлен не полностью");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_needs_regular_model_and_token_files() -> std::io::Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        std::fs::write(dir.join("tokens.txt"), b"tokens")?;
        std::fs::create_dir(dir.join("voice.onnx"))?;
        assert!(!pack_installed(dir));
        std::fs::write(dir.join("valid.onnx"), b"model")?;
        assert!(pack_installed(dir));
        std::fs::remove_file(dir.join("tokens.txt"))?;
        assert!(!pack_installed(dir));
        Ok(())
    }

    #[test]
    fn packs_have_valid_pins() {
        // Each pack must have a sherpa tts-models URL ending in .tar.bz2 and a
        // 64-hex-char SHA-256 — a botched edit (wrong url/sha) would break the
        // verify-before-use guarantee silently.
        for p in VOICE_PACKS {
            assert!(p.url.starts_with("https://github.com/k2-fsa/sherpa-onnx/"));
            assert!(p.url.ends_with(".tar.bz2"));
            assert_eq!(p.sha256.len(), 64, "{} sha must be 64 hex chars", p.id);
            assert!(p.sha256.chars().all(|c| c.is_ascii_hexdigit()));
        }
    }

    /// Progress labels follow the UI language — an English UI used to show
    /// «Ирина (ж)» inside the localized @tr phase templates.
    #[test]
    fn pack_labels_follow_ui_language() {
        for p in VOICE_PACKS {
            assert!(!p.label.is_empty());
            assert!(!p.label_en.is_empty());
            assert_ne!(
                p.label, p.label_en,
                "{} labels must differ per language",
                p.id
            );
            assert!(
                p.label.chars().any(|c| ('А'..='я').contains(&c)),
                "{} RU label should be Cyrillic",
                p.id
            );
            assert!(
                !p.label_en.chars().any(|c| ('А'..='я').contains(&c)),
                "{} EN label must not carry Cyrillic",
                p.id
            );
            assert_eq!(p.label_for(true), p.label);
            assert_eq!(p.label_for(false), p.label_en);
        }
        assert_eq!(
            relocalize_voice_labels("Irina (F), Ruslan (M)", true),
            "Ирина (ж), Руслан (м)"
        );
        assert_eq!(relocalize_voice_labels("Ирина (ж)", false), "Irina (F)");
    }
}
