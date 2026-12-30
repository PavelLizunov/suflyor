//! Windows clipboard implementation shared by the UI host.

/// Read UTF-8 text, treating an empty clipboard as no selection.
pub fn read_text() -> Option<String> {
    clipboard_win::get_clipboard_string()
        .ok()
        .filter(|text| !text.is_empty())
}

/// Replace the clipboard text and preserve failure for result-aware callers.
pub fn set_text(text: &str) -> Result<(), String> {
    clipboard_win::set_clipboard_string(text).map_err(|error| error.to_string())
}

/// Best-effort write used when restoring a previously saved clipboard.
pub fn write_text(text: &str) {
    let _ = set_text(text);
}

/// Best-effort empty sentinel used before a synthetic copy.
pub fn clear() {
    let _ = set_text("");
}

// Window handles and GDI objects are not HGLOBAL data. Windows can synthesize
// a bitmap from a DIB. Decline any other format we cannot round-trip safely.
use clipboard_win::{formats::*, raw, Clipboard};
use windows::Win32::{
    Foundation::{SetLastError, HWND, WIN32_ERROR},
    UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
};

fn process(hwnd: HWND) -> Option<u32> {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (pid != 0).then_some(pid)
}

fn snapshot_formats(
    formats: &[u32],
    mut load: impl FnMut(u32, usize) -> Option<Vec<u8>>,
) -> Option<Vec<(u32, Vec<u8>)>> {
    let mut bytes_left = 64 * 1024 * 1024;
    let mut data = Vec::new();
    for &format in formats {
        match format {
            CF_BITMAP if formats.contains(&CF_DIB) || formats.contains(&CF_DIBV5) => continue,
            CF_TEXT
            | CF_DIB
            | CF_DIBV5
            | CF_UNICODETEXT
            | CF_OEMTEXT
            | CF_LOCALE
            | CF_TIFF
            | CF_HDROP
            | CF_RIFF
            | CF_WAVE
            | CF_SYLK
            | CF_DIF
            | 0xc000..=0xffff => (),
            _ => return None,
        }
        let bytes = load(format, bytes_left)?;
        bytes_left = bytes_left.checked_sub(bytes.len())?;
        data.push((format, bytes));
    }
    Some(data)
}

// A fresh Windows session can have sequence zero before the first copy.
// Never treat an unknown sequence as a safe baseline for existing data.
fn baseline_sequence(sequence: Option<std::num::NonZeroU32>, empty: bool) -> Option<u32> {
    sequence.map(|n| n.get()).or_else(|| empty.then_some(0))
}

pub struct SelectionClipboard {
    original: Vec<(u32, Vec<u8>)>,
    sequence: u32,
    target: u32,
}

impl SelectionClipboard {
    /// Snapshot every restorable format while the clipboard is locked. A
    /// delayed provider may render data while we read, so sample the ID last.
    pub fn capture() -> Option<Self> {
        let target = process(unsafe { GetForegroundWindow() })?;
        let _clipboard = Clipboard::new_attempts(10).ok()?;
        let formats: Vec<_> = raw::EnumFormats::new().collect();
        // CountClipboardFormats uses zero for both an empty clipboard and failure.
        unsafe { SetLastError(WIN32_ERROR(0)) };
        if raw::count_formats()? != formats.len() {
            return None;
        }
        let original = snapshot_formats(&formats, |format, remaining| {
            let size = raw::size(format)?.get();
            if size > remaining {
                return None;
            }
            let mut bytes = vec![0; size];
            (raw::get(format, &mut bytes).ok()? == size).then_some(bytes)
        })?;
        Some(Self {
            original,
            sequence: baseline_sequence(raw::seq_num(), formats.is_empty())?,
            target,
        })
    }

    /// Read and restore under one lock, without overwriting a copy from a
    /// different application or speaking previous clipboard contents.
    pub fn finish(self) -> Result<Option<String>, &'static str> {
        let _clipboard = Clipboard::new_attempts(20).map_err(|_| "clipboard busy")?;
        if raw::seq_num().ok_or("clipboard unavailable")?.get() == self.sequence {
            return Ok(None);
        }
        if let Some(owner) = raw::get_owner().and_then(|h| process(HWND(h.as_ptr()))) {
            if owner != self.target {
                return Err("clipboard owner changed");
            }
        }
        let mut bytes = Vec::new();
        let text = raw::get_string(&mut bytes)
            .ok()
            .and_then(|_| String::from_utf8(bytes).ok());
        raw::empty().map_err(|_| "clipboard busy")?;
        let mut restored = true;
        for (format, data) in self.original {
            restored &= raw::set_without_clear(format, &data).is_ok();
        }
        restored.then_some(text).ok_or("clipboard restore failed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_sequence_is_safe_only_for_an_empty_clipboard() {
        let known = std::num::NonZeroU32::new(7);
        assert_eq!(baseline_sequence(None, true), Some(0));
        assert_eq!(baseline_sequence(None, false), None);
        assert_eq!(baseline_sequence(known, false), Some(7));
        assert_eq!(baseline_sequence(known, true), Some(7));
    }

    #[test]
    fn keeps_rich_text_and_images_without_treating_a_gdi_handle_as_bytes() {
        let formats = [CF_BITMAP, CF_DIBV5, CF_UNICODETEXT, 0xc008];
        let copied = snapshot_formats(&formats, |format, _| Some(format.to_le_bytes().to_vec()));
        assert_eq!(
            copied,
            Some(
                formats[1..]
                    .iter()
                    .map(|&f| (f, f.to_le_bytes().to_vec()))
                    .collect()
            )
        );
        for format in [CF_PALETTE, CF_METAFILEPICT, CF_BITMAP, CF_PRIVATEFIRST] {
            assert!(snapshot_formats(&[format], |_, _| Some(vec![1])).is_none());
        }
        assert!(snapshot_formats(&[CF_DIB], |_, _| None).is_none());
        assert_eq!(snapshot_formats(&[], |_, _| None), Some(Vec::new()));
    }
}
