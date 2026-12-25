use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::ui::{OverlayBarWindow, TileWindow};
use overlay_backend::ai;
use overlay_backend::events::RuntimeEvents;
use slint::{ModelRc, SharedString, Timer, VecModel};
use slint_replay::runtime_state::SharedSlintRuntime;

use super::{
    apply_tile_hwnd_with_monitor, present_tile_window, push_live_tile, speak_explicit,
    to_md_blocks, user_turn_markdown, wire_tile_drag, AskRoute, ConvoState, OverlayBarBridge,
    TileWindows, CONVO_SEQ, TILE_DISPLAY_SEQ,
};

thread_local! {
    /// One bounded strong handle: closing a read-aloud tile hides it instead of
    /// destroying the only copy of a long browser selection. Replacing the slot
    /// drops the previous conversation, so this cannot grow without bound.
    pub(super) static LAST_CLOSED_READ_TILE: RefCell<Option<TileWindow>> = const { RefCell::new(None) };
}

#[cfg(not(target_os = "linux"))]
pub(super) fn restore_text_clipboard(saved: &Option<String>) {
    // ponytail: SA1 preserves only UTF-8 text; snapshot every pasteboard item
    // and format if non-text clipboard parity becomes a product requirement.
    match saved {
        Some(text) => slint_replay::win32::clipboard_write_text(text),
        None => slint_replay::win32::clipboard_clear(),
    }
}

/// Spawn a conversational tile that DISPLAYS `text` and immediately reads it
/// aloud — no AI/vision call. Used by the Shift+Alt+1 "read selection" path so
/// the user SEES what's being read and gets the 🔊/⏯/📋/✕ controls. The
/// conversation map is seeded directly (there is no `AiEvent::Done` to seed it),
/// so `wire_speak`/`convo_speak_text` find the text.
pub(super) fn spawn_text_tile(
    text: &str,
    title: &str,
    trigger: &str,
    bridge: &Arc<OverlayBarBridge>,
    runtime: (
        &Arc<dyn RuntimeEvents>,
        &overlay_backend::config::SharedConfig,
        &SharedSlintRuntime,
        &tokio::runtime::Handle,
    ),
    tiles: &TileWindows,
    weak_overlay: &slint::Weak<OverlayBarWindow>,
) {
    let (events, cfg, slint_rt, rt_handle) = runtime;
    let tile = match TileWindow::new() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[overlay-host] spawn_text_tile: TileWindow::new failed: {e}");
            return;
        }
    };
    let seq = TILE_DISPLAY_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let convo_id = CONVO_SEQ.fetch_add(1, Ordering::Relaxed) as i32;
    tile.set_sequence(seq as i32);
    tile.set_tile_title(SharedString::from(title));
    tile.set_source_label(SharedString::from(if cfg.read().ui_is_ru() {
        "озвучка"
    } else {
        "read-aloud"
    }));
    tile.set_trigger_label(SharedString::from(trigger));
    tile.set_trigger_tone(crate::ui::TileTone::Cyan);
    tile.set_convo_id(convo_id);
    let rendered = user_turn_markdown(text);
    tile.set_blocks(ModelRc::new(VecModel::from(to_md_blocks(&rendered))));
    wire_tile_drag(&tile);

    // Seed the conversation directly — there's no AI call to do it, and
    // wire_speak/wire_copy read the text from here (NOT from tile.blocks).
    bridge.store_conversation(
        convo_id,
        ConvoState::new(
            vec![ai::ChatMessage {
                role: "user".to_string(),
                content: ai::MessageContent::Text(text.to_string()),
            }],
            rendered,
        ),
    );

    let owner = bridge.clone();
    super::wire_tile_close(&tile, tiles, weak_overlay, move |tile| {
        owner.cancel_tile_request(&tile);
        if tile.get_followup_busy() {
            // The stream temporarily renders a draft with an ellipsis. Only
            // completed answers are part of the conversation that Undo restores.
            let previous = owner
                .conversations
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(&tile.get_convo_id())
                .map(|state| state.rendered.clone());
            if let Some(text) = previous {
                tile.set_blocks(ModelRc::new(VecModel::from(to_md_blocks(&text))));
            }
            tile.set_followup_busy(false);
            tile.set_source_label(SharedString::from(if owner.cfg.read().ui_is_ru() {
                "озвучка"
            } else {
                "read-aloud"
            }));
        }
        let replaced = LAST_CLOSED_READ_TILE.with(|slot| slot.borrow_mut().replace(tile));
        if let Some(old) = replaced {
            owner.drop_conversation(old.get_convo_id());
        }
        if let Some(bar) = owner.overlay_weak.upgrade() {
            bar.set_can_restore_tile(true);
        }
    });
    super::wire_answer_dialog(
        &tile,
        AskRoute::Text,
        false,
        bridge,
        events,
        slint_rt,
        rt_handle,
    );
    present_tile_window(&tile);
    apply_tile_hwnd_with_monitor(&tile);
    push_live_tile(tiles, tile, weak_overlay);

    // Auto-start the read (mirror wire_speak's click handler). Mark the tile as
    // speaking ONLY when playback is accepted — a missing sidecar/voice must not
    // show as speaking nor falsely suppress STT (F2).
    speak_explicit(text, convo_id);
}

/// macOS may consume Command+C as a menu shortcut before it reaches the
/// Slint field. Deliver the normalized copy chord directly to our key window.
/// Even an empty or protected selection is handled locally: never fall
/// through and type a second C into a different foreground application.
#[cfg(target_os = "macos")]
pub(super) fn copy_in_own_window(windows: &super::WindowRegistry) -> bool {
    use slint::platform::{Key, WindowEvent};
    use slint::winit_030::WinitWindowAccessor;
    use slint::ComponentHandle;

    fn copy(window: &slint::Window) -> bool {
        if !window.is_visible() || window.with_winit_window(|w| w.has_focus()) != Some(true) {
            return false;
        }
        // Slint translates Command to Control before delivering input.
        let send = |event| window.dispatch_event_with_result(event);
        if send(WindowEvent::KeyPressed {
            text: Key::Control.into(),
        })
        .is_ok()
        {
            let _ = send(WindowEvent::KeyPressed { text: "c".into() });
            let _ = send(WindowEvent::KeyReleased { text: "c".into() });
        }
        let _ = send(WindowEvent::KeyReleased {
            text: Key::Control.into(),
        });
        true
    }

    fn focused<W: ComponentHandle>(slot: &RefCell<Option<W>>) -> bool {
        let win = slot.borrow().as_ref().map(ComponentHandle::clone_strong);
        win.is_some_and(|w| copy(w.window()))
    }

    focused(&windows.settings)
        || focused(&windows.text_ask)
        || focused(&windows.palette)
        || focused(&windows.wizard)
        || focused(&windows.archive)
        || focused(&windows.transcript)
        || focused(&windows.help)
        || focused(&windows.questions)
        || windows
            .tiles
            .borrow()
            .iter()
            .any(|tile| copy(tile.window()))
}

pub(super) fn after_read_aloud_hotkey_release(attempts_left: u8, action: Rc<dyn Fn()>) {
    if slint_replay::win32::read_aloud_hotkey_modifiers_released() {
        action();
    } else if attempts_left > 0 {
        Timer::single_shot(std::time::Duration::from_millis(25), move || {
            after_read_aloud_hotkey_release(attempts_left - 1, action);
        });
    } else {
        diag!("[overlay-host] sa1: modifier release timed out");
    }
}

#[must_use]
fn ocr_source_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "OCR · Apple Vision"
    } else {
        "OCR · Tesseract"
    }
}

/// Finish an already-spawned OCR placeholder tile with recognized text and
/// read it aloud. The platform-local engine runs off-thread, then marshals the
/// result here on the Slint UI thread. Mirrors the tail of `spawn_text_tile`
/// (seed conversation -> auto-read), but the tile already exists.
pub(super) fn fill_ocr_tile(
    weak: slint::Weak<TileWindow>,
    convo_id: i32,
    bridge: &Arc<OverlayBarBridge>,
    text: &str,
    ui_is_ru: bool,
) {
    let Some(tile) = weak.upgrade() else {
        return;
    };
    tile.set_followup_busy(false);
    // OCR output isn't regeneratable (no model call to vary) — hide 🔄.
    tile.set_can_regenerate(false);
    let trimmed = text.trim();
    let source = ocr_source_label();
    if trimmed.is_empty() {
        let empty = if ui_is_ru {
            "*(текст не распознан)*"
        } else {
            "*(no text recognized)*"
        };
        tile.set_blocks(ModelRc::new(VecModel::from(to_md_blocks(empty))));
        tile.set_source_label(SharedString::from(source));
        // Nothing to read or copy — don't present no-op 🔊/📋 controls (the
        // conversation is never seeded on this path, so they'd be dead anyway).
        super::tile_copy::disable_speak(&tile);
        tile.set_can_copy(false);
        return;
    }
    tile.set_blocks(ModelRc::new(VecModel::from(to_md_blocks(trimmed))));
    tile.set_source_label(SharedString::from(source));
    // Seed the conversation so wire_speak / wire_copy read THIS text (they read
    // from the conversation store, NOT tile.blocks).
    bridge.store_conversation(
        convo_id,
        ConvoState::new(
            vec![ai::ChatMessage {
                role: "assistant".to_string(),
                content: ai::MessageContent::Text(trimmed.to_string()),
            }],
            trimmed.to_string(),
        ),
    );
    // Auto-read (mirror spawn_text_tile's tail). Mark the tile as speaking ONLY
    // when playback is accepted — a missing sidecar/voice must not show as
    // speaking nor falsely suppress STT (F2).
    speak_explicit(trimmed, convo_id);
}

/// Finish an existing OCR tile after the platform-local engine fails. Called
/// on the Slint UI thread; diagnostic detail stays in the worker-side log, and
/// `detail` is a cause the user can fix.
pub(super) fn fill_ocr_error_tile(
    weak: slint::Weak<TileWindow>,
    ui_is_ru: bool,
    detail: Option<&str>,
) {
    let Some(tile) = weak.upgrade() else {
        return;
    };
    let message = detail.unwrap_or(if ui_is_ru {
        "Не удалось распознать текст."
    } else {
        "Text recognition failed."
    });
    tile.set_followup_busy(false);
    tile.set_can_regenerate(false);
    super::tile_copy::disable_speak(&tile);
    tile.set_can_copy(false);
    tile.set_source_label(SharedString::from(ocr_source_label()));
    tile.set_blocks(ModelRc::new(VecModel::from(to_md_blocks(message))));
}
