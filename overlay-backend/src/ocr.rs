//! Local OCR runs Tesseract in a child process. Screen pixels go to stdin and
//! recognised text returns over stdout. No screenshot is written to disk.
//!
//! A complete portable copy next to the host takes precedence over the copy in
//! the app data directory. The Windows installer in [`crate::ocr_install`]
//! verifies the downloaded archive's pinned SHA-256 before extraction, then
//! checks for the executable and both language files. Later runs trust the
//! installed files and check their presence only. Linux can also use a system
//! installation with its own language data.

use anyhow::{anyhow, bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// Default recognition languages. `rus+eng` so Latin terms / code embedded in
/// Russian text (the user is a developer) are recognised too. Paired with the
/// LSTM engine (`--oem 1`) and a single uniform text block (`--psm 6`), which
/// suits a user-selected region of text.
pub const DEFAULT_OCR_LANG: &str = "rus+eng";

/// A stopped extraction must remain retryable even after all filenames appeared.
pub(crate) const INSTALL_MARKER: &str = ".suflyor-ocr-installing";

/// A portable copy needs both languages used by the default recognition mode.
pub(crate) fn has_portable_engine(root: &Path, binary: &str) -> bool {
    root.join(binary).is_file()
        && DEFAULT_OCR_LANG.split('+').all(|language| {
            root.join("tessdata")
                .join(format!("{language}.traineddata"))
                .is_file()
        })
}

fn portable_root(parent: &Path) -> Option<PathBuf> {
    let root = parent.join("tesseract");
    (has_portable_engine(&root, EXE_NAME) && !root.join(INSTALL_MARKER).exists()).then_some(root)
}

/// Prefer a complete portable copy next to the host, then in the data folder.
#[must_use]
pub fn tesseract_root() -> Option<PathBuf> {
    if let Some(root) = std::env::current_exe()
        .ok()
        .and_then(|path| portable_root(path.parent()?))
        .or_else(|| portable_root(&crate::paths::data_root()?))
    {
        return Some(root);
    }
    #[cfg(target_os = "linux")]
    {
        linux_system_root(std::env::var_os("PATH").as_deref())
    }
    #[cfg(not(target_os = "linux"))]
    None
}

#[cfg(target_os = "linux")]
fn linux_system_root(path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    path.into_iter()
        .flat_map(std::env::split_paths)
        .filter(|dir| dir.is_absolute())
        .chain(std::iter::once(PathBuf::from("/usr/bin")))
        .find(|dir| {
            dir.join(EXE_NAME)
                .metadata()
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
}

#[cfg(windows)]
const EXE_NAME: &str = "tesseract.exe";
#[cfg(not(windows))]
const EXE_NAME: &str = "tesseract";

/// Full path to the tesseract executable, if installed.
#[must_use]
pub fn tesseract_exe() -> Option<PathBuf> {
    tesseract_root().map(|d| d.join(EXE_NAME))
}

/// Whether the local OCR engine is installed. Drives the caller's decision to
/// use Tesseract vs. fall back to the vision-LLM.
#[must_use]
pub fn is_available() -> bool {
    tesseract_exe().is_some()
}

/// An OCR failure the user can fix. The host words it in the UI language;
/// every other failure stays a generic tile with the detail in the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OcrFailure {
    /// Tesseract runs, but these language packages are not installed.
    MissingLanguageData(String),
    TimedOut,
}

impl std::fmt::Display for OcrFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingLanguageData(packages) => {
                write!(f, "OCR language data is missing: {packages}")
            }
            Self::TimedOut => f.write_str("tesseract timed out after 60 s"),
        }
    }
}

impl std::error::Error for OcrFailure {}

#[cfg(target_os = "linux")]
fn linux_tessdata(root: &Path, prefix: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let portable = root.join("tessdata");
    if portable.is_dir() {
        return Some(portable);
    }
    if let Some(dir) = prefix.filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    // Standard layouts on Arch and Debian, including a /usr/local prefix.
    // An unfamiliar build can use its own compiled-in data path.
    let share = root.parent()?.join("share");
    [
        share.join("tessdata"),
        share.join("tesseract-ocr/5/tessdata"),
    ]
    .into_iter()
    .find(|dir| dir.is_dir())
    .or_else(|| (root == Path::new("/usr/bin")).then(|| share.join("tessdata")))
}

#[cfg(target_os = "linux")]
fn missing_language_packages(lang: &str, has_data: impl Fn(&str) -> bool) -> Vec<String> {
    lang.split('+')
        .filter(|language| !has_data(language))
        .map(|language| format!("tesseract-data-{language}"))
        .collect()
}

#[cfg(target_os = "linux")]
fn check_language_data(tessdata: Option<&Path>, lang: &str) -> Result<(), OcrFailure> {
    let Some(dir) = tessdata else {
        // A nonstandard build may know its own data directory.
        return Ok(());
    };
    let missing = missing_language_packages(lang, |language| {
        dir.join(format!("{language}.traineddata")).is_file()
    });
    if missing.is_empty() {
        Ok(())
    } else {
        Err(OcrFailure::MissingLanguageData(missing.join(", ")))
    }
}

/// Check the same local files as recognition before asking for a region.
/// The caller checks executable availability separately. Missing data must
/// not switch a local capture to a remote model.
#[cfg(target_os = "linux")]
pub fn check_default_language_data() -> Result<(), OcrFailure> {
    let data = tesseract_root()
        .and_then(|root| linux_tessdata(&root, std::env::var_os("TESSDATA_PREFIX").as_deref()));
    check_language_data(data.as_deref(), DEFAULT_OCR_LANG)
}

/// OCR a top-down BGRA frame (as produced by the screen-capture crop) and
/// return the recognised UTF-8 text.
///
/// All failures (engine missing, spawn/IO error, non-zero exit) come back as an
/// `Err` for the caller to surface as a GENERIC tile message — never the raw
/// chain (it could embed local paths). An empty recognition is `Ok("")`.
pub fn run_ocr(bgra: &[u8], width: u32, height: u32, lang: &str) -> Result<String> {
    let root = tesseract_root().ok_or_else(|| anyhow!("OCR engine not installed"))?;
    let exe = root.join(EXE_NAME);
    #[cfg(target_os = "linux")]
    let tessdata = linux_tessdata(&root, std::env::var_os("TESSDATA_PREFIX").as_deref());
    #[cfg(not(target_os = "linux"))]
    let tessdata = Some(root.join("tessdata"));
    let bgra = checked_bgra(bgra, width, height)?;

    let lang = if lang.trim().is_empty() {
        DEFAULT_OCR_LANG
    } else {
        lang
    };
    #[cfg(target_os = "linux")]
    check_language_data(tessdata.as_deref(), lang)?;
    let bmp = bgra_to_bmp(bgra, width, height);

    let mut child = spawn_tesseract(&exe, tessdata.as_deref(), lang).context("spawn tesseract")?;
    // Feed the image on a writer thread so a full stdout pipe can drain
    // concurrently — the classic child-pipe deadlock avoidance.
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("tesseract stdin unavailable"))?;
    let writer = std::thread::spawn(move || {
        use std::io::Write;
        // A broken pipe (tesseract died early) is not fatal here — the exit
        // status below is the source of truth.
        let _ = stdin.write_all(&bmp);
        // Dropping `stdin` closes the pipe so tesseract sees EOF.
    });
    let out = child.wait_with_output().context("tesseract wait")?;
    let _ = writer.join();

    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::ExitStatusExt;
        if matches!(out.status.code(), Some(124) | Some(137)) || out.status.signal() == Some(9) {
            return Err(OcrFailure::TimedOut.into());
        }
    }
    if !out.status.success() {
        bail!("tesseract exited with status {}", out.status);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(normalize_ocr_text(&text))
}

/// Spawn tesseract reading the image from stdin and writing text to stdout.
/// `--oem 1` = LSTM engine (matches the `tessdata_fast` models), `--psm 6` =
/// assume a single uniform block of text (a selected region).
fn spawn_tesseract(exe: &Path, tessdata: Option<&Path>, lang: &str) -> std::io::Result<Child> {
    #[cfg(target_os = "linux")]
    let mut cmd = {
        // timeout owns the process group, so a stalled engine cannot hold the pipes open.
        let mut cmd = Command::new("timeout");
        cmd.args(["--kill-after=1s", "60s"]).arg(exe);
        cmd
    };
    #[cfg(not(target_os = "linux"))]
    let mut cmd = Command::new(exe);
    if let Some(tessdata) = tessdata {
        cmd.env("TESSDATA_PREFIX", tessdata);
    }
    cmd.args(["stdin", "stdout", "-l", lang, "--oem", "1", "--psm", "6"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    crate::download::no_window(&mut cmd).spawn()
}

/// Tidy tesseract output for text-to-speech: drop the per-page form-feed it
/// appends, strip trailing whitespace per line, and trim leading/trailing blank
/// lines. Line order + interior blank lines are preserved.
fn normalize_ocr_text(s: &str) -> String {
    s.replace('\u{000C}', "") // page form-feed (\f)
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

/// Check dimensions independently of OCR installation and ignore trailing bytes.
fn checked_bgra(bgra: &[u8], width: u32, height: u32) -> Result<&[u8]> {
    let need = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| anyhow!("image dimensions overflow"))?;
    if width == 0 || height == 0 || bgra.len() < need {
        bail!("empty or undersized image buffer");
    }
    Ok(&bgra[..need])
}

/// Encode a top-down BGRA buffer as a 24-bit BGR Windows BMP (negative height =
/// top-down). Lossless — no JPEG artifacts to confuse the recogniser — and
/// needs no image-codec dependency (BMP from BGRA is essentially a copy).
fn bgra_to_bmp(bgra: &[u8], width: u32, height: u32) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    // Each output row is `w*3` bytes padded up to a 4-byte boundary.
    let row_bytes = (w * 3 + 3) & !3;
    let pad = row_bytes - w * 3;
    let img_size = row_bytes * h;
    let file_size = 54 + img_size;

    let mut out = Vec::with_capacity(file_size);
    // BITMAPFILEHEADER (14 bytes)
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // reserved
    out.extend_from_slice(&54u32.to_le_bytes()); // pixel data offset
                                                 // BITMAPINFOHEADER (40 bytes)
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(-(height as i32)).to_le_bytes()); // negative = top-down
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&24u16.to_le_bytes()); // bits per pixel
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB (no compression)
    out.extend_from_slice(&(img_size as u32).to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes()); // 72 DPI x (px/m)
    out.extend_from_slice(&2835i32.to_le_bytes()); // 72 DPI y
    out.extend_from_slice(&0u32.to_le_bytes()); // palette colors
    out.extend_from_slice(&0u32.to_le_bytes()); // important colors

    // Pixel rows, top-down, BGR (drop alpha) + row padding.
    for row in bgra.chunks_exact(w * 4) {
        for pixel in row.chunks_exact(4) {
            out.extend_from_slice(&pixel[..3]);
        }
        out.resize(out.len() + pad, 0u8);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bmp_header_is_well_formed_and_top_down() {
        // 2x2 BGRA (top-down): the encoder must emit a 24-bit BI_RGB BMP with a
        // NEGATIVE height (top-down) and the right total size.
        let bgra = vec![
            10, 20, 30, 255, 11, 21, 31, 255, // row 0
            12, 22, 32, 255, 13, 23, 33, 255, // row 1
        ];
        let bmp = bgra_to_bmp(&bgra, 2, 2);
        assert_eq!(&bmp[0..2], b"BM", "magic");
        // row = 2*3=6 bytes → padded to 8; img = 8*2 = 16; file = 54+16 = 70.
        let file_size = u32::from_le_bytes([bmp[2], bmp[3], bmp[4], bmp[5]]);
        assert_eq!(file_size as usize, bmp.len());
        assert_eq!(file_size, 70);
        // biHeight (offset 22) must be negative (top-down).
        let h = i32::from_le_bytes([bmp[22], bmp[23], bmp[24], bmp[25]]);
        assert_eq!(h, -2);
        // bpp (offset 28) = 24.
        let bpp = u16::from_le_bytes([bmp[28], bmp[29]]);
        assert_eq!(bpp, 24);
        // Drop alpha and pad each top-down BGR row to four-byte alignment.
        assert_eq!(
            &bmp[54..],
            &[10, 20, 30, 11, 21, 31, 0, 0, 12, 22, 32, 13, 23, 33, 0, 0]
        );
    }

    #[test]
    fn normalize_strips_formfeed_trailing_ws_and_blank_edges() {
        let raw = "\n\nПривет  \nмир\t\n\u{000C}\n";
        assert_eq!(normalize_ocr_text(raw), "Привет\nмир");
    }

    #[test]
    fn normalize_keeps_interior_blank_lines_and_order() {
        let raw = "один\n\nдва\n";
        assert_eq!(normalize_ocr_text(raw), "один\n\nдва");
    }

    #[test]
    fn frame_validation_rejects_zero_short_and_overflowing_frames() -> Result<()> {
        for (w, h) in [(0, 1), (1, 0), (4, 4)] {
            assert!(checked_bgra(&[0; 63], w, h).is_err());
        }
        assert!(checked_bgra(&[], u32::MAX, u32::MAX).is_err());
        assert_eq!(checked_bgra(&[0; 64], 4, 4)?.len(), 64);
        assert_eq!(checked_bgra(&[0; 65], 4, 4)?.len(), 64);
        Ok(())
    }

    #[test]
    fn portable_engine_needs_both_default_languages() -> std::io::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("tesseract");
        let data = root.join("tessdata");
        std::fs::create_dir_all(&data)?;
        std::fs::write(root.join(EXE_NAME), b"placeholder")?;
        assert!(portable_root(temp.path()).is_none());
        std::fs::write(data.join("rus.traineddata"), b"ru")?;
        assert!(portable_root(temp.path()).is_none());
        std::fs::write(data.join("eng.traineddata"), b"en")?;
        assert_eq!(portable_root(temp.path()).as_deref(), Some(root.as_path()));
        std::fs::write(root.join(INSTALL_MARKER), b"")?;
        assert!(portable_root(temp.path()).is_none());
        std::fs::remove_file(root.join(INSTALL_MARKER))?;
        assert!(portable_root(temp.path()).is_some());
        std::fs::remove_file(data.join("rus.traineddata"))?;
        assert!(portable_root(temp.path()).is_none());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_finds_executable_and_language_directory_under_custom_prefix() -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir()?;
        let bin = temp.path().join("local/bin");
        let data = temp.path().join("local/share/tessdata");
        std::fs::create_dir_all(&bin)?;
        let exe = bin.join(EXE_NAME);
        std::fs::write(&exe, b"placeholder")?;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700))?;
        assert_eq!(linux_system_root(Some(bin.as_os_str())), Some(bin.clone()));
        assert_eq!(linux_tessdata(&bin, None), None);
        std::fs::create_dir_all(&data)?;
        assert_eq!(linux_tessdata(&bin, None), Some(data));
        let custom = temp.path().join("custom");
        assert_eq!(linux_tessdata(&bin, Some(custom.as_os_str())), Some(custom));
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn preflight_detects_missing_data_and_rechecks_after_install() -> std::io::Result<()> {
        let temp = tempfile::tempdir()?;
        let data = temp.path();
        std::fs::write(data.join("eng.traineddata"), b"fixture")?;
        assert_eq!(
            check_language_data(Some(data), DEFAULT_OCR_LANG),
            Err(OcrFailure::MissingLanguageData("tesseract-data-rus".into()))
        );
        assert!(check_language_data(Some(data), "eng").is_ok());
        std::fs::write(data.join("rus.traineddata"), b"fixture")?;
        assert!(check_language_data(Some(data), DEFAULT_OCR_LANG).is_ok());
        assert!(check_language_data(None, DEFAULT_OCR_LANG).is_ok());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn missing_language_data_names_only_the_required_packages() {
        assert_eq!(
            missing_language_packages(DEFAULT_OCR_LANG, |_| false),
            ["tesseract-data-rus", "tesseract-data-eng"]
        );
        assert_eq!(
            missing_language_packages(DEFAULT_OCR_LANG, |language| language == "eng"),
            ["tesseract-data-rus"]
        );
        assert!(missing_language_packages(DEFAULT_OCR_LANG, |_| true).is_empty());
        assert!(missing_language_packages("eng", |language| language == "eng").is_empty());
    }

    #[test]
    fn default_lang_is_rus_plus_eng() {
        assert_eq!(DEFAULT_OCR_LANG, "rus+eng");
    }
}
