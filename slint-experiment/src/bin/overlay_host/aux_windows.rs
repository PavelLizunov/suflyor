//! Open Help, the knowledge palette, Text Ask, Archive and Transcript on demand.
//! Capture exclusion depends on platform and mode. Native decoration runs when
//! a window handle is available. The palette's results contain only KB entries.
//!
//! NOTE (§7): the parent crate-root symbols are imported explicitly below;
//! `diag!` is reached by textual macro scope (defined before the `mod` decl).

use super::{
    apply_scheme_palette, apply_scheme_text_ask, apply_tile_hwnd_with_monitor, clamp_scheme,
    drag_begin, drag_update, fire_f9_ask, focus_window, global_scheme, grab_hwnd, kb,
    present_tile_window, present_window_stealth_aware, present_window_stealth_aware_at,
    push_live_tile, ui, wire_tile_drag, Arc, ArchiveRow, ArchiveWindow, AskRoute, ComponentHandle,
    HelpWindow, ModelRc, OverlayBarBridge, OverlayBarWindow, PaletteResult, PaletteWindow, Rc,
    RefCell, RuntimeEvents, SharedSlintRuntime, SharedString, SpeakerRow, TextAskWindow,
    TileWindow, TileWindows, TranscriptLine, TranscriptWindow, VecModel, TILE_DISPLAY_SEQ,
};
use super::{tile_copy, transcript_player};
use overlay_backend::persistence::{
    open_default_store, AiTurn, Diarization, SearchHit, Session, Store, Utterance,
};
use slint::Model;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

// These generated window types expose matching callbacks without a shared trait.
macro_rules! wire_aux_drag {
    ($win:ident) => {{
        let weak = $win.as_weak();
        $win.on_drag_start_requested(move || {
            if let Some(w) = weak.upgrade() {
                #[cfg(target_os = "macos")]
                let _ = slint_replay::native::window::begin_drag(w.window());
                if let Ok(hwnd) = grab_hwnd(w.window()) {
                    drag_begin(hwnd);
                }
            }
        });
        let weak = $win.as_weak();
        $win.on_drag_moved(move || {
            if let Some(w) = weak.upgrade() {
                if let Ok(hwnd) = grab_hwnd(w.window()) {
                    drag_update(hwnd);
                }
            }
        });
    }};
}

fn decorate_and_focus(hwnd: slint_replay::win32::HWND) {
    let _ = slint_replay::win32::set_skip_taskbar(hwnd, true);
    slint_replay::win32::set_round_corners(hwnd);
    focus_window(hwnd);
}

fn model_row_at<T: Clone + 'static>(model: &ModelRc<T>, index: i32) -> Option<T> {
    model.row_data(usize::try_from(index).ok()?)
}

#[path = "aux_windows/archive.rs"]
mod archive;
#[path = "aux_windows/help_palette.rs"]
mod help_palette;
#[path = "aux_windows/text_ask.rs"]
mod text_ask;
#[path = "aux_windows/transcript.rs"]
mod transcript;

#[cfg(all(test, feature = "remote-ui"))]
pub(crate) use archive::check_remote_archive;
pub(super) use archive::open_archive;
use archive::{session_title, spawn_content_tile};
pub(super) use help_palette::{open_help, open_palette};
pub(super) use text_ask::open_text_ask;
pub(super) use transcript::{fmt_offset, open_transcript};

/// The archive's catalog handle, opened lazily OFF the event loop. `None` until
/// the open worker lands — or permanently `None` if the catalog can't be opened,
/// which puts the window in its "unavailable" state. Shared by every archive
/// closure AND the open worker (which publishes the `Send` `Store` back via
/// `invoke_from_event_loop`), so it is an `Arc<Mutex<..>>`. Callers hold the lock
/// only for a single read/write and drop it before re-entrant UI callbacks.
pub(super) type StoreSlot = Arc<Mutex<Option<Store>>>;

/// Lock the catalog slot, recovering a poisoned lock (the codebase mutex idiom).
/// Contention can't happen in practice — every access runs on the event loop.
pub(super) fn lock_store(slot: &StoreSlot) -> std::sync::MutexGuard<'_, Option<Store>> {
    match slot.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

/// Shared RAII guard for process-global background-job latches.
pub(super) struct BusyGuard<'a>(pub(super) &'a AtomicBool);

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub(super) fn try_acquire_busy(busy: &AtomicBool) -> Option<BusyGuard<'_>> {
    busy.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
        .then(|| BusyGuard(busy))
}
