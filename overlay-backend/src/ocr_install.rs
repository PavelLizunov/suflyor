//! Download-on-demand installer for the OCR engine (Tesseract).
//!
//! Like [`crate::tts_install`] (voices) and [`crate::local_ai`] (models), the
//! ~53 MB engine is NOT bundled in the app installer — the user installs it with
//! a button in Settings → Vision. Flow: `curl.exe` download (with retries) →
//! SHA-256 verify (pinned) → extract with the system `bsdtar`
//! (`%SystemRoot%\System32\tar.exe`; libarchive handles `.tar.bz2`) into
//! `%APPDATA%\suflyor\` — the archive root is `tesseract/`, which is exactly
//! where [`crate::ocr::tesseract_root`] looks.
//!
//! The bundle is the UB-Mannheim Tesseract 5.4.0 runtime (Apache-2.0) + RU/EN
//! fast tessdata, hosted as a stable GitHub release asset. SHA-256 pinning makes
//! the download verify-before-use (the security review's requirement).
//!
//! (Download / verify / extract helpers are shared in [`crate::download`].)

use crate::download::{curl_download, extract_tar_bz2, verify_sha256};
use anyhow::{bail, Context, Result};
use std::path::Path;

/// Hosted OCR-engine bundle (`tesseract/` runtime + RU/EN fast tessdata).
const BUNDLE_URL: &str =
    "https://github.com/PavelLizunov/suflyor/releases/download/ocr-assets/tesseract-ocr-suflyor.tar.bz2";
/// SHA-256 of the bundle, verified before extraction.
const BUNDLE_SHA256: &str = "d753736e47d147cc7c42faf8948b33431d28524fd36f542aac11a25e0f07ce55";

/// Coarse progress for the Settings UI.
pub enum OcrProgress {
    AlreadyInstalled,
    Downloading,
    Verifying,
    Unpacking,
    Installed,
}

/// Use the same readiness check as recognition.
pub use crate::ocr::is_available as is_installed;

/// Download + verify + extract the OCR engine. Blocking — the caller runs it on
/// a worker thread (mirrors the voice + local-AI installers).
pub fn install(on: &dyn Fn(OcrProgress)) -> Result<()> {
    if is_installed() {
        on(OcrProgress::AlreadyInstalled);
        return Ok(());
    }
    let root = crate::paths::data_root().context("APPDATA not set — no data dir")?;
    std::fs::create_dir_all(&root).with_context(|| format!("create {}", root.display()))?;
    let dest = root.join("tesseract");

    on(OcrProgress::Downloading);
    let tarball = root.join("tesseract-ocr.download.tar.bz2");
    let _ = std::fs::remove_file(&tarball);
    curl_download(BUNDLE_URL, &tarball).context("download OCR engine")?;

    on(OcrProgress::Verifying);
    verify_sha256(&tarball, BUNDLE_SHA256, "OCR")?;

    on(OcrProgress::Unpacking);
    // Extraction is in place. Leave a marker if interrupted, even when the
    // archive created the language files before finishing the runtime DLLs.
    let existed = dest.exists();
    std::fs::create_dir_all(&dest).context("prepare OCR directory")?;
    let marker = dest.join(crate::ocr::INSTALL_MARKER);
    std::fs::write(&marker, []).context("mark OCR extraction in progress")?;
    if let Err(e) = extract_tar_bz2(&tarball, &root) {
        if !existed {
            let _ = std::fs::remove_dir_all(&dest);
        }
        let _ = std::fs::remove_file(&tarball);
        return Err(e).context("extract OCR engine");
    }
    let _ = std::fs::remove_file(&tarball);

    // Inspect this extraction even if a different copy became available.
    if !dest_has_engine(&dest) {
        if !existed {
            let _ = std::fs::remove_dir_all(&dest);
        }
        bail!("движок распознавания установлен не полностью");
    }
    std::fs::remove_file(marker).context("finish OCR installation")?;
    on(OcrProgress::Installed);
    Ok(())
}

fn dest_has_engine(dest: &Path) -> bool {
    crate::ocr::has_portable_engine(dest, "tesseract.exe")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_pin_is_valid() {
        assert!(BUNDLE_URL.starts_with("https://github.com/PavelLizunov/suflyor/"));
        assert!(BUNDLE_URL.ends_with(".tar.bz2"));
        assert_eq!(BUNDLE_SHA256.len(), 64);
        assert!(BUNDLE_SHA256.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn dest_has_engine_requires_binary_and_tessdata() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        let tmp = dir.path();
        let data = tmp.join("tessdata");
        std::fs::create_dir(&data)?;
        std::fs::write(data.join("rus.traineddata"), b"ru")?;
        std::fs::write(data.join("eng.traineddata"), b"en")?;
        assert!(!dest_has_engine(tmp), "no binary");
        std::fs::write(tmp.join("tesseract.exe"), b"x")?;
        assert!(dest_has_engine(tmp));
        std::fs::remove_file(data.join("eng.traineddata"))?;
        assert!(!dest_has_engine(tmp), "missing English");
        Ok(())
    }
}
