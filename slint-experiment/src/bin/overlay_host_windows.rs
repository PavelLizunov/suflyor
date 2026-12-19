use overlay_backend::events::{MonitorHint, RuntimeEvents, TileKind, TileSpec};
use overlay_backend::{ai, audio, config, journal, kb, stt, vision};
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel};
use slint_replay::app_state::{format_timer, new_shared_state};
use slint_replay::lock_menu::{FocusState as LockMenuFocusState, FocusTransition};
use slint_replay::markdown;
use slint_replay::runtime_state::{shared_runtime, SharedSlintRuntime};
use slint_replay::slint_events::{SlintEvents, SlintUiBridge};
use slint_replay::slint_session;
#[allow(unused_imports)]
use slint_replay::win32::{
    drag_begin, drag_update, enum_monitors, focus_window, get_window_rect, grab_hwnd,
    is_foreground_window, make_transparent_overlay, make_transparent_tile, move_window_pos_only,
    pick_monitor, set_always_on_top, set_skip_taskbar, set_stealth, set_window_owner,
    stealth_supported, work_area_for_point, work_area_for_window,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc as tokio_mpsc;

/// Diagnostic log line → `%APPDATA%\suflyor\overlay-host.log` AND
/// stderr (debug builds keep a console; release has none). Use for
/// lifecycle + error events worth keeping for tester debugging. NEVER
/// pass secrets (API keys) — log presence booleans, not values.
macro_rules! diag {
    ($($arg:tt)*) => {
        slint_replay::logging::line(&format!($($arg)*))
    };
}

use ui::{
    ArchiveRow, ArchiveWindow, CaptureOverlay, ComponentRow, FoundModel, HelpWindow,
    LockModeMenuWindow, MarkdownBlock, MemoryRow, OverlayBarWindow, PaletteResult, PaletteWindow,
    RecoverOfferWindow, SettingsWindow, SpeakerRow, TextAskWindow, TileWindow, TranscriptLine,
    TranscriptWindow, TrayMenuWindow, WizardWindow,
};

// Phase 1 of the modularization (docs/overlay-host-modularization-plan.md §5.1):
// window lifecycle + stealth/theme registry lives in its own file alongside the
// binary. `use window_lifecycle::*;` re-exports the moved globals/getters/setters
// (`set_global_stealth`/`global_stealth`/`set_global_scheme`/…),
// `present_window_stealth_aware`, the `apply_scheme_*` helpers, `refresh_open_tiles`,
// `clamp_scheme`, and the new `WindowRegistry` so existing call sites resolve
// unchanged.
#[path = "overlay_host/window_lifecycle.rs"]
mod window_lifecycle;
use window_lifecycle::*;
#[path = "overlay_host/questions_queue.rs"]
mod questions_queue;

#[path = "overlay_host/app_bootstrap.rs"]
mod app_bootstrap;

// G1 (2026-07-03) — layout-independent Ctrl+C/V/X/A/Z/Y via a per-window winit filter.
#[path = "overlay_host/kbd_shortcuts.rs"]
mod kbd_shortcuts;

// Phase 2 of the modularization (docs/overlay-host-modularization-plan.md §5.2):
// diagnostics readiness population + the REDACTED clipboard report live in their
// own file alongside the binary. `use diagnostics::*;` re-exports the moved
// `populate_diagnostics`, `build_diag_report`, and the redaction helpers
// (`redact_ipv4`/`redact_urls`/`is_ipv4`) so existing call sites — and the
// Settings-tab `Check all` / `Copy report` closures that will move in Phase 7 —
// resolve unchanged. The shared `hotkey_diag_row` (Phase 3) + `active_stack_label`
// (also drives the bar) stay here and are reached from diagnostics via its glob.
#[path = "overlay_host/diagnostics.rs"]
mod diagnostics;
use diagnostics::*;

// Phase 3 of the modularization (docs/overlay-host-modularization-plan.md §5.3):
// the one-time global-hotkey REGISTRATION + the hotkey-registration diagnostics
// state live in their own file alongside the binary. `use hotkeys::*;` re-exports
// the moved `HotkeyDiag`, `hotkey_diag_row` (read by diagnostics.rs via its own
// glob), and the extracted `register_hotkeys` / `RegisteredHotkeys` so the inline
// block formerly in `main` is now one call. The hotkey EVENT-DISPATCH timer stays
// in `main` (it captures a dozen Rc-borrowed slots + closures) and matches on the
// ids `register_hotkeys` hands back.
#[path = "overlay_host/hotkeys.rs"]
mod hotkeys;
use hotkeys::*;

// Phase 4 of the modularization (docs/overlay-host-modularization-plan.md §5.5):
// crash-recovery — the recovered-context string composition (`build_recovery_block`
// / `strip_recovery_block` / `compose_recovery_context` / `seed_recovery_context`,
// with their `RECOVERY_CONTEXT_HEADER`/`_FOOTER` sentinels) + the on-demand
// `open_recover_offer` window live in their own file alongside the binary.
// `use recovery::*;` re-exports them so the ask/follow-up callers (which call
// `strip_recovery_block` / `compose_recovery_context`) and `main`'s delayed
// `open_recover_offer` Timer resolve unchanged. The recovery FEATURE stays gated
// off behind the `SLINT_OVERLAY_RECOVERY` env in `main` — the move is mechanical.
#[path = "overlay_host/recovery.rs"]
mod recovery;
use recovery::*;

// Phase 4 of the modularization (docs/overlay-host-modularization-plan.md §5.4):
// the first-run setup wizard — `open_wizard`, `wire_wizard_steps`, and the
// wizard-only `refill_wizard_summary` — lives in its own file alongside the
// binary. `use wizard::*;` re-exports them so `main`'s 2200 ms first-run Timer
// and `open_settings`' "Run setup wizard" button resolve unchanged. The shared
// mic guard (`try_acquire_mic`/`release_mic`) the step-4 check uses stays here
// (a dozen non-wizard sites need it) and is reached from wizard.rs via its glob.
#[path = "overlay_host/wizard.rs"]
mod wizard;
use wizard::*;

// Phase 5 of the modularization (docs/overlay-host-modularization-plan.md §5.6):
// the F8 / Shift+F8 screenshot → vision → tile ORCHESTRATION — `fire_f8_vision_capture`
// (the describe/translate handler), `launch_vision_for_bgra` (the per-frame vision
// tile spawn + stream), and the vision-only `bgra_to_slint_image` helper — lives in
// its own file alongside the binary. `use vision_capture::*;` re-exports them so the
// F8/Shift+F8 hotkey dispatch + the 📷 capture-chip wiring in `main` resolve unchanged.
// The PERSISTENT capture overlay's CONSTRUCTION + pre-stealth (WDA before first frame)
// stays in `main` (§5.1 special case); the shared tile/ask machinery
// (`OverlayBarBridge`, `PttStreamSink`, `AskRoute`/`live_route`, the `wire_*`/tile
// helpers, `CONVO_SEQ`/`TILE_DISPLAY_SEQ`) stays here and is reached from
// vision_capture via its glob.
#[path = "overlay_host/vision_capture.rs"]
mod vision_capture;
use vision_capture::*;

// The production capture watchdog is macOS-only. Its pure policy still builds
// under `cargo test --bin overlay-host` on Windows.
#[cfg(any(target_os = "macos", test))]
#[path = "overlay_host/capture_watchdog.rs"]
mod capture_watchdog;

// Phase 7a of the modularization (docs/overlay-host-modularization-plan.md §5.10):
// the AI-ask / tile-streaming / conversation machinery — the `OverlayBarBridge`
// (`SlintUiBridge`/`RuntimeEvents` sink + conversation map + the SOLE
// `handle_ai_event` writer), the streaming-tile install + generation gating
// (`install_streaming_tile`/`GenGatedEvents`/`gated_events`, the wrong-tile-race
// guard), the per-PTT `PttStreamSink`, the ask/stream entrypoints
// (`fire_f3_reask`/`fire_f6_manual_spawn`/`fire_f9_ask`/`fire_ptt_ask`/
// `fire_followup_ask`/`fire_regenerate`), the route model
// (`AskRoute`/`LiveRoute`/`live_route`), the per-tile wiring + placement helpers
// (`wire_copy`/`wire_voice_followup`/`wire_escalate`/`wire_tile_drag`/
// `present_tile_window`/`apply_tile_hwnd_with_monitor`/`toggle_tile_maximize`/
// `ptt_tile_error`/`spawn_ptt_watchdog`), and the 📋-copy/conversation-format
// helpers (+ their unit tests) live in their own file alongside the binary.
// `use tile_controller::*;` re-exports them so `main`'s hotkey DISPATCH +
// bar-chip wiring + the spawn-tile / voice-follow-up drain timers resolve
// unchanged. `to_md_blocks`, the mic guard (`try_acquire_mic`/`release_mic`/
// `MIC_BUSY`), and the shared tuning constants (`AI_STREAM_MAX_TOKENS`,
// `HWND_GRAB_DELAY_MS`, `TILE_DEFAULT_W`/`TILE_DEFAULT_H`) stay here and are
// reached from tile_controller via its glob.
#[path = "overlay_host/tile_controller.rs"]
mod tile_controller;
use tile_controller::*;

// Leaf modules carved out of `tile_controller.rs` (it had grown into a mini-
// monolith — docs/overlay-host-current-review.md §"tile_controller.rs стал
// новым мини-монолитом", plan §5.10). `tile_window` holds the tile
// presentation / HiDPI placement / maximize / drag win32 glue + the per-spawn
// slot counters; `tile_copy` holds the 📋-copy / conversation-format helpers +
// the follow-up directive + their unit tests. `tile_controller` reaches the
// moved items (and they reach the `OverlayBarBridge` / `conversations_evict_
// keys` that stay in `tile_controller`) through these crate-root globs.
#[path = "overlay_host/tile_window.rs"]
mod tile_window;
use tile_window::*;
#[path = "overlay_host/tile_copy.rs"]
mod tile_copy;
use tile_copy::*;
// Wave 2 of the `tile_controller.rs` split (plan §5.10): the ASK-INITIATION
// side — the route model (`AskRoute`/`LiveRoute`/`live_route`), the ask
// entrypoints (`fire_f3_reask`/`fire_f6_manual_spawn`/`fire_f9_ask`/
// `fire_ptt_ask`), the follow-up/escalate flow (`fire_followup_ask`/
// `fire_regenerate`/`wire_escalate`/`wire_voice_followup` + its `VFU_TX` drain),
// the PTT helpers (`spawn_ptt_watchdog`/`ptt_tile_error`), and the cost/
// transcript helpers (`warn_if_over_cost_cap`/`cost_cap_reason`/
// `select_recent_labeled`). `main`'s hotkey DISPATCH + bar-chip wiring resolve
// these via `use tile_ask::*;`. The STREAM-WRITE side (`OverlayBarBridge` +
// `handle_ai_event`, `install_streaming_tile`/`gated_events`, `PttStreamSink`)
// stays in `tile_controller.rs`; the moved code reaches it through the glob.
#[path = "overlay_host/tile_ask.rs"]
mod tile_ask;
use tile_ask::*;

// `tile_cost.rs` — pure cost-cap + transcript-selection helpers split out of
// `tile_ask.rs` (P1 `tile_ask` split, docs/overlay-host-modular-structure-current.md).
// `use tile_cost::*;` re-exports them so the ask entrypoints still in `tile_ask.rs`
// reach `cost_cap_reason` / `warn_if_over_cost_cap` / `select_recent_labeled`
// through the crate root.
#[path = "overlay_host/tile_cost.rs"]
mod tile_cost;
use tile_cost::*;

// `tile_routes.rs` — the AskRoute (Text/Vision/Cloud) model + LiveRoute split out
// of `tile_ask.rs` (P1 split). `use tile_routes::*;` re-exports it so the ask
// entrypoints + the other tile modules (vision_capture, tile_controller) reach
// `AskRoute` / `LiveRoute` / `live_route` through the crate root.
#[path = "overlay_host/tile_routes.rs"]
mod tile_routes;
use tile_routes::*;

#[path = "overlay_host/mlx_lifecycle.rs"]
mod mlx_lifecycle;
use mlx_lifecycle::*;

// `tile_ptt.rs` — push-to-talk ask flow (the 30s watchdog + the PTT tile-error
// helper + `fire_ptt_ask`) split out of `tile_ask.rs` (P1 split). `use
// tile_ptt::*;` re-exports it so `main`'s PTT hotkey dispatch reaches
// `fire_ptt_ask` through the crate root.
#[path = "overlay_host/tile_ptt.rs"]
mod tile_ptt;
use tile_ptt::*;

// `tile_followup.rs` — the tile continuation surfaces (follow-up reframe + the
// `6ffbc40` fix, `fire_followup_ask` / `fire_regenerate`, `wire_escalate` /
// `wire_voice_followup` + `VFU_TX`) split out of `tile_ask.rs` (P1 split). `use
// tile_followup::*;` re-exports them so the F9 / PTT tiles + `main`'s drains
// reach them through the crate root.
#[path = "overlay_host/tile_followup.rs"]
mod tile_followup;
use tile_followup::*;

// `tile_terms.rs` — the terms under a fast answer and the chain of
// definitions opened from them.
#[path = "overlay_host/tile_terms.rs"]
mod tile_terms;
use tile_terms::*;

// Phase 7b of the modularization (docs/overlay-host-modularization-plan.md
// §5.8/§5.9) — the FINAL phase: the Settings window controller. `open_settings`
// (the Settings fn with its remaining inline handlers + the stealth/scheme/
// tile-opacity closures + the full-PROFILE import/export + the "Run setup
// wizard" button) lives here; the per-domain tab clusters are now sibling
// modules it only CALLs — AI/STT/Vision (Waves 1-3) plus the Wave-4 split of the
// server import/export (`wire_import_export`), the updater (`wire_updates`), and
// the local-AI installer (`wire_local_ai`). `ModelTarget` + `fetch_models` and
// the Settings helpers (`msg_refresh_after_import`/`refresh_profiles`/
// `populate_token_status`) live in their own files alongside the binary
// (`apply_server_preview` moved into settings_import_export.rs).
// `use settings_controller::*;` re-exports them so `main`'s ⚙ gear-chip handler
// resolves unchanged. The window openers `open_text_ask`/`open_help`/
// `open_palette` (+ palette helpers) moved to `aux_windows.rs` (P2); only
// `short_model_name`/`active_stack_label` stay in `main`. The moved Settings code
// reaches the diagnostics REDACTED `build_diag_report`, `open_wizard`, the
// `WindowRegistry`, and the mic guard through the existing crate-root globs.
#[path = "overlay_host/settings_controller.rs"]
mod settings_controller;
#[path = "overlay_host/settings_dialogs.rs"]
mod settings_dialogs;
use settings_controller::*;

// The Vision (screenshot) Settings-tab callbacks (provider switch + cloud/local
// field saves + the live connection test) live in their own file alongside the
// binary (P1 domain split of `settings_controller.rs`). `use settings_vision::*;`
// re-exports `wire_vision_settings`, which `open_settings` calls in place of the
// old inline V4 block; the moved code reaches `SettingsWindow` / the `diag!`
// macro / the `overlay_backend` helpers through the crate-root globs.
#[path = "overlay_host/settings_model_speed.rs"]
mod settings_model_speed;
#[cfg(any(windows, target_os = "linux"))]
#[path = "overlay_host/settings_strata_updates.rs"]
mod settings_strata_updates;
#[cfg(any(windows, target_os = "linux"))]
#[path = "overlay_host/settings_strata_vision.rs"]
mod settings_strata_vision;
#[path = "overlay_host/settings_vision.rs"]
mod settings_vision;
use settings_vision::*;
// Read-aloud (Озвучка) Settings-tab callbacks — voice chooser + speed + test.
#[path = "overlay_host/settings_voice.rs"]
mod settings_voice;
use settings_voice::*;

// The STT (speech-to-text) Settings-tab callbacks (provider switch + GigaAM GPU
// toggle + GigaAM/Whisper field saves + the live connection test) live in their
// own file alongside the binary (P1 domain split of `settings_controller.rs`).
// `use settings_stt::*;` re-exports `wire_stt_settings`, which `open_settings`
// calls in place of the old inline STT blocks; the moved code reaches
// `SettingsWindow` / the `diag!` macro / the `overlay_backend` helpers through
// the crate-root globs.
#[path = "overlay_host/settings_stt.rs"]
mod settings_stt;
use settings_stt::*;

// Phase 3b.3 — the 💭 Memory Settings tab (curated-memory review). `use
// settings_memory::*;` re-exports `wire_memory`, which `open_settings` calls to
// bind the/item lists + approve/reject/delete/extract over the SQLite
// memory tables (3b.1) + the heuristic extractor (3b.2a).
#[path = "overlay_host/settings_memory.rs"]
mod settings_memory;
use settings_memory::*;

// The AI (cloud bridge + local server) Settings-tab callbacks (provider switch,
// token / base-url / model saves, `{base_url}/models` dropdown refresh, the
// prompt-cache toggle, and the bridge + local connection tests) live in their
// own file alongside the binary (P1 domain split of `settings_controller.rs`).
// `use settings_ai::*;` re-exports `wire_ai_settings` (which `open_settings`
// calls in place of the old inline AI blocks) plus `ModelTarget` + `fetch_models`
// (moved with them — `populate_token_status`, which STAYS in
// `settings_controller.rs`, reaches them back through these crate-root globs).
#[path = "overlay_host/settings_ai.rs"]
mod settings_ai;
use settings_ai::*;

// The Settings → Hermes tab (bridge toggle/port/token + Hermes API url/key +
// «Подготовить профиль») + the process-lived bridge handle. Referenced by the
// fully-qualified `settings_hermes::` path (boot auto-start + open_settings
// wiring), so no glob re-export.
#[path = "overlay_host/settings_hermes.rs"]
mod settings_hermes;

// The server-settings import/export Settings-tab callbacks (server-only export,
// the two-step import preview, Apply, Cancel) live in their own file alongside
// the binary (P1 domain split of `settings_controller.rs`). `use
// settings_import_export::*;` re-exports `wire_import_export` (which
// `open_settings` calls in place of the old inline server import/export blocks)
// plus `apply_server_preview` (moved with it — its only caller is the moved
// import closure). The PROFILE export/import + `refresh_profiles` +
// `msg_refresh_after_import` STAY in `settings_controller.rs`; the moved code
// reaches `msg_refresh_after_import` back through these crate-root globs.
#[path = "overlay_host/settings_import_export.rs"]
mod settings_import_export;
use settings_import_export::*;

// The Updates Settings-tab callbacks (GitHub release check + the
// download-then-run installer action) live in their own file alongside the
// binary (P1 domain split of `settings_controller.rs`). `use
// settings_updates::*;` re-exports `wire_updates`, which `open_settings` calls
// in place of the old inline Updates blocks; the moved code reaches the `diag!`
// macro / `overlay_backend::update` through the crate-root scope. SECURITY: the
// download -> verify -> spawn sequence is unchanged (verification lives in
// `overlay_backend::update`).
#[cfg(any(windows, target_os = "linux"))]
#[path = "overlay_host/settings_updates.rs"]
mod settings_updates;
#[cfg(any(windows, target_os = "linux"))]
use settings_updates::*;
#[cfg(target_os = "macos")]
#[path = "overlay_host/settings_updates_macos.rs"]
mod settings_updates_macos;

// The one-click local-AI installer Settings-tab callbacks (install pipeline +
// Cancel) live in their own file alongside the binary (P1 domain split of
// `settings_controller.rs`). `use settings_local_ai::*;` re-exports
// `wire_local_ai`, which `open_settings` calls in place of the old inline
// install/cancel blocks; the moved code reaches `active_stack_label` + the
// `diag!` macro / `overlay_backend::local_ai` through the crate-root scope.
// SECURITY: the download -> verify -> spawn sequence is unchanged (verification
// lives in `overlay_backend::local_ai`).
#[path = "overlay_host/settings_local_ai.rs"]
mod settings_local_ai;
use settings_local_ai::*;

// The auxiliary on-demand windows — the "✏ Написать" text-ask, the 🆘 Help
// window, and the F4 KB palette (+ its pure result helpers) — live in their own
// file alongside the binary (P2 split of the `overlay_host.rs` root). `use
// aux_windows::*;` re-exports `open_text_ask` / `open_help` / `open_palette` so
// the F1 / F4 / ✏ dispatch + the 🆘 chip in `main` resolve unchanged; the moved
// code reaches the tile / stealth / scheme helpers + `fire_f9_ask` through the
// crate-root scope.
#[path = "overlay_host/aux_windows.rs"]
mod aux_windows;
/// ТЗ2b — rodio-backed playback engine for the transcript window's mini-player.
#[path = "overlay_host/transcript_player.rs"]
mod transcript_player;
use aux_windows::*;

#[path = "overlay_host/read_aloud.rs"]
mod read_aloud;
use read_aloud::*;

#[path = "overlay_host/bar_tray.rs"]
mod bar_tray;
use bar_tray::*;

#[path = "overlay_host/local_watchdog.rs"]
mod local_watchdog;
use local_watchdog::*;

#[path = "overlay_host/status_copy.rs"]
mod status_copy;
use status_copy::*;
#[path = "overlay_host/tile_text.rs"]
mod tile_text;

pub(crate) type TileWindows = Rc<RefCell<Vec<TileWindow>>>;

/// Parse markdown source into the Slint `MarkdownBlock` rows a tile body
/// renders. Shared by the streaming Delta/Error paths + follow-ups.
pub(crate) fn to_md_blocks(md: &str) -> Vec<MarkdownBlock> {
    map_md_blocks(markdown::parse(md))
}

/// Streaming variant: keeps an unfinished TeX tail out of the model until the
/// formula is structurally complete, avoiding repeated whole-tile relayout.
pub(crate) fn to_md_blocks_streaming(md: &str) -> Vec<MarkdownBlock> {
    map_md_blocks(markdown::parse_streaming(md))
}

fn map_md_blocks(blocks: Vec<markdown::Block>) -> Vec<MarkdownBlock> {
    blocks
        .into_iter()
        .map(|b| MarkdownBlock {
            kind: b.kind,
            text: SharedString::from(b.text),
            display_text: SharedString::from(b.display_text),
            lang: SharedString::from(b.lang),
            marked: false,
        })
        .collect()
}

/// V5 (review M2) — process-global single-microphone guard. Exactly ONE mic
/// capture may run at a time across every recorder that opens the mic: PTT-mic,
/// the per-tile 🎤 voice follow-up, and the Settings dictation toggle. They all
/// open the same WASAPI capture endpoint; a second concurrent open yields
/// garbage audio or an error (and a misleading "ничего не распознано"). PTT
/// *system*-audio is a different device and is intentionally NOT gated here.
///
/// Contract: a recorder calls `try_acquire_mic()` on the UI thread before
/// spawning its record thread; on `false` it bails with a generic "занят"
/// message (no state change, no thread). The record thread MUST call
/// `release_mic()` the instant `record_source_until_stop` returns — the mic is
/// physically held until then, and releasing before transcription (which never
/// touches the device) frees it for the next recorder immediately. One acquire
/// pairs with exactly one release.
static MIC_BUSY: AtomicBool = AtomicBool::new(false);

/// RAII release for the single-mic lock. Dropping this — on ANY exit path,
/// including a panic unwinding the record thread (WASAPI/COM fault, USB mic
/// yanked mid-capture) — frees the mic. Replaces the old bare `release_mic()`
/// statement, which a panic would skip, leaving every mic consumer permanently
/// reporting "занят" until an app restart (audit Q1). The `()` field is private,
/// so only `try_acquire_mic` can mint one.
pub(crate) struct MicGuard(());

impl Drop for MicGuard {
    fn drop(&mut self) {
        MIC_BUSY.store(false, Ordering::Release);
    }
}

/// Take the single-mic lock. `Some(guard)` = acquired (the mic is ours until the
/// guard drops); `None` = another recorder holds it. Acquire on the UI thread,
/// then MOVE the guard into the record worker so it releases on every exit incl.
/// unwind; `drop(guard)` right after recording to free the mic before
/// transcription (which never touches the device).
pub(crate) fn try_acquire_mic() -> Option<MicGuard> {
    MIC_BUSY
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
        .then(|| MicGuard(()))
}

// ===== Tuning constants — extracted from inline literals 2026-05-27 =====
//
// Code-quality audit (top-3 priority) flagged 9 scattered bare-number
// sites: probe durations, status auto-revert, hotkey poll, HWND grab
// delay, tile dimensions. Grouped here so a future config-driven UI
// can wire each to a Settings tab without grepping the binary.

/// Mic/sys probe record duration (audio::record_*_blocking).
const PROBE_DURATION_MS: u64 = 3000;
/// Status pill auto-revert delay after a chip-action flash (mic/sys
/// test result, bookmark saved/failed, etc.).
const STATUS_REVERT_SECS: u64 = 5;
/// global-hotkey channel poll interval. 50 ms is the standard
/// responsiveness/CPU trade-off for desktop hotkeys.
const HOTKEY_POLL_MS: u64 = 50;
/// Delay after window.show() before grabbing the HWND. winit realizes
/// the native window lazily; calling earlier returns NotSupported. Used as the
/// conservative FALLBACK delay (the fast attempt below covers the common case)
/// and by the F8 capture-overlay pre-create.
pub(crate) const HWND_GRAB_DELAY_MS: u64 = 200;
/// V0.8.4 — fast first reveal attempt (~2 frames). winit usually realizes the
/// HWND within 1-2 frames, so grabbing at ~33ms lets on-demand windows pop
/// nearly instantly instead of waiting the full 200ms; if the HWND isn't ready
/// yet, present_window_stealth_aware falls back to HWND_GRAB_DELAY_MS.
const HWND_REVEAL_FAST_MS: u64 = 33;
/// SLINT_OVERLAY_AUTO_TILE auto-spawn delay (smoke-test convenience).
const AUTO_TILE_DELAY_MS: u64 = 500;
/// Periodic session-timer chip update interval.
const TIMER_TICK_SECS: u64 = 1;
/// Default tile window dimensions (match ui/tile.slint preferred-*
/// values so the spawned window isn't forcibly shrunk on first paint).
pub(crate) const TILE_DEFAULT_W: i32 = 460;
pub(crate) const TILE_DEFAULT_H: i32 = 360;
pub(crate) const AI_STREAM_MAX_TOKENS: u32 = 4096;

fn main() -> Result<(), slint::PlatformError> {
    run_overlay_host().or_else(app_bootstrap::recover_renderer_initialization)
}

fn run_overlay_host() -> Result<(), slint::PlatformError> {
    #[cfg(target_os = "linux")]
    {
        let args: Vec<String> = std::env::args().collect();
        if args.get(1).map(String::as_str) == Some("--command") {
            let result = args.get(2).ok_or("missing command").and_then(|value| {
                slint_replay::native::desktop::send_command(value)
                    .map_err(|_| "Suflyor is not running")
            });
            if let Err(error) = result {
                eprintln!("{error}");
                std::process::exit(1);
            }
            return Ok(());
        }
    }
    let Some(bootstrap) = app_bootstrap::run_preflight()? else {
        return Ok(());
    };
    let _is_relaunch = bootstrap.is_relaunch;
    let _singleton = bootstrap._singleton;
    // After the singleton, so a second instance never replaces the live socket,
    // and before any window exists: windows go to the Omarchy shell.
    #[cfg(feature = "remote-ui")]
    {
        let socket = slint_replay::remote_ui::default_socket_path()
            .ok_or_else(|| slint::PlatformError::Other("XDG_RUNTIME_DIR is not set".into()))?;
        slint_replay::remote_ui::install(&socket).map_err(slint::PlatformError::Other)?;
    }
    let tokio_rt = bootstrap.tokio_rt;
    let rt_handle = tokio_rt.handle().clone();
    let first_run = bootstrap.first_run;

    // Phase C — load config once at startup. SharedConfig (Arc<RwLock>)
    // because Settings tab will eventually mutate it.
    let cfg = config::shared();
    tile_copy::subscription_tts::init(cfg.clone(), rt_handle.clone());

    // Deep lock (bar lock chip, managed-local only, v0.37): mirror the
    // PERSISTED flag into the process-wide request guard BEFORE anything can
    // hit the managed endpoint (boot warm-up below, the watchdog, every ask
    // path). Deep lock implies tile suppression — normalize a hand-edited
    // config once so the chip state can never contradict the lock.
    {
        let mut c = cfg.write();
        if c.deep_lock && overlay_backend::deep_lock::cfg_is_managed_local(&c) && !c.suppress_tiles
        {
            c.suppress_tiles = true;
            if let Err(e) = overlay_backend::config::save(&c) {
                eprintln!("[overlay-host] deep-lock normalize save failed: {e:#}");
            }
        }
        overlay_backend::deep_lock::set_deep_lock_active(c.deep_lock);
    }

    // Hermes bridge (ТЗ 2026-07-09): auto-start the loopback API server if the
    // user left it enabled (settings_hermes owns the process-lived handle). No-op
    // + safe status when disabled/blank-token; never blocks boot.
    {
        let status = settings_hermes::apply_bridge_state(&cfg);
        eprintln!("[overlay-host] hermes bridge: {status}");
    }

    // Prepare the local sidecars. Subscription playback connects only after
    // an explicit user command and never forwards its voice ID to a sidecar.
    {
        let c = cfg.read();
        let voice = if c.tts_voice.trim().is_empty() {
            None
        } else {
            Some(c.tts_voice.clone())
        };
        let lang = if c.response_language.trim().is_empty() {
            "ru"
        } else {
            c.response_language.trim()
        };
        overlay_backend::tts::init(Some(c.tts_engine.clone()), voice, c.tts_rate, lang);
    }

    // P2 — build the local session archive (SQLite catalog) OFF the hot path:
    // idempotently index the finished JSONL journals so the interview history is
    // searchable. On by default; the JSONL journals stay the source of truth, and
    // the catalog can be deleted + rebuilt. Best-effort — never blocks startup.
    // `None` = skip no live session (a session starts later; it indexes next launch).
    if cfg.read().session_archive_enabled {
        std::thread::spawn(
            || match overlay_backend::persistence::reindex_default(None) {
                Ok(stats) => diag!(
                    "[overlay-host] catalog: indexed {} sessions ({} skipped, {} failed)",
                    stats.indexed,
                    stats.skipped,
                    stats.failed
                ),
                Err(e) => diag!("[overlay-host] catalog reindex failed: {e:#}"),
            },
        );
    }
    {
        // Log key PRESENCE only (never the values) so a tester can confirm
        // from the log file whether their AI/STT keys are configured.
        let c = cfg.read();
        let active_ai = c.ai_endpoint(false);
        diag!(
            "config loaded: ai_provider={} model={} endpoint={} credential={} groq_key={}",
            c.ai_provider,
            active_ai.model,
            if active_ai.base_url.is_empty() {
                "unset"
            } else {
                "set"
            },
            if !c.endpoint_has_auth(&active_ai) {
                "MISSING"
            } else {
                "set"
            },
            if c.groq_api_key.is_empty() {
                "MISSING"
            } else {
                "set"
            }
        );
        // E10.3 — log the resolved AI + STT stack (which engine + which
        // endpoint) so the log shows what is actually used. The tester could
        // not tell from logs whether AI was local/cloud or on which port.
        let ai_desc = format!("{} model={}", c.ai_provider, active_ai.model);
        let stt_desc = match c.stt_provider.as_str() {
            "gigaam" => format!(
                "{} in-process dir={}",
                gigaam_stack_name(&c),
                if c.stt_gigaam_dir.is_empty() {
                    "(unset)"
                } else {
                    c.stt_gigaam_dir.as_str()
                }
            ),
            "whisper" => format!("Whisper {}", c.stt_whisper_url),
            "subscription" => "cloud subscription".into(),
            _ => "cloud Groq".to_string(),
        };
        diag!("stack: AI={} STT={}", ai_desc, stt_desc);
    }

    // Phase E6 v36 — seed the process-global tile opacity from config so
    // the very first tile spawned (before the Settings panel is ever
    // opened) already honours the saved transparency.
    set_global_tile_opacity(cfg.read().tile_body_opacity);
    // Seed the tile-monitor pin (Settings ▸ tile placement) the same way, so the
    // first tile honours the saved display even before Settings opens; unset or
    // an unplugged display → pick_monitor (auto).
    set_global_tile_monitor(
        cfg.read()
            .tile_monitor_name
            .as_deref()
            .and_then(parse_tile_monitor_pin),
    );
    // E9 — seed the experimental prompt-cache toggle from config.
    ai::set_prompt_cache(cfg.read().ai_prompt_cache);
    // E10 — disable local-model "thinking" for fast answers unless the user
    // opted in. Only affects the local AI provider (cloud bodies unchanged).
    {
        let c = cfg.read();
        ai::set_local_no_think(c.ai_provider == "local" && !c.ai_local_thinking);
        // The reasoning level chosen for the bridge and the OpenAI profile.
        ai::set_reasoning_efforts(c.reasoning_efforts());
        // ADR-003 — the local model's tools, and a Strata installed before
        // Suflyor if the user chose one.
        ai::set_agent_tools(c.ai_agent_tools, c.ai_web_search);
        overlay_backend::local_ai::set_adopted_strata(&c.ai_strata_dir, &c.ai_strata_config);
    }
    // E10.2 — restore persisted stealth only where capture exclusion exists.
    // Keep the saved preference untouched on macOS so returning to Windows does
    // not lose it, but never turn an unsupported capability into a live fault.
    let stealth_intent = stealth_supported() && cfg.read().stealth_enabled;
    set_global_stealth(stealth_intent);

    let state = new_shared_state();
    if let Ok(mut st) = state.lock() {
        st.stealth = stealth_intent;
    }
    #[cfg(target_os = "macos")]
    let capture_watchdog = Arc::new(std::sync::Mutex::new(
        capture_watchdog::CaptureWatchdog::default(),
    ));
    #[cfg(target_os = "macos")]
    let session_intent_generation = Arc::new(AtomicU64::new(0));
    #[cfg(target_os = "macos")]
    let session_lifecycle = Arc::new(tokio::sync::Mutex::new(()));
    #[cfg(target_os = "macos")]
    let capture_stop_pending = Arc::new(AtomicBool::new(false));
    // Choose the GigaAM ONNX Runtime accelerator (DirectML/Core ML, or CPU)
    // before any model load; the session bakes this choice in.
    overlay_backend::stt::configure_gigaam_accelerator(cfg.read().stt_gigaam_gpu);

    // V0.8.4 — warm up LOCAL models shortly after boot so the user's FIRST real
    // request isn't penalised by cold-start (GigaAM lazy-loads its model on the
    // first transcribe; an llama-server's first inference fills caches). Fire-and-
    // forget on the tokio runtime after a short delay (lets an auto-started local
    // server finish booting first). Cloud is skipped — no cold-start + it would
    // spend API quota. Best-effort: any error is just logged (the real request
    // then loads the model the normal way). Reuses the diagnostics pings.
    {
        let cfg_w = cfg.clone();
        rt_handle.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
            let (ai_local, ai_ep, stt_local, stt_backend) = {
                let c = cfg_w.read();
                (
                    // A deep-locked managed server is deliberately unloaded —
                    // don't warm what the user asked to keep out of RAM/VRAM.
                    c.ai_provider == "local" && !c.deep_lock,
                    c.ai_endpoint(false),
                    c.stt_provider == "gigaam" || c.stt_provider == "whisper",
                    c.stt_backend(),
                )
            };
            if ai_local {
                // UI-audit 2026-06-13 (user: "Gemma works only after I press
                // Install local AI"): the old code did ONE test_connection and
                // gave up on the first HTTP 503 "Loading model" — but a freshly
                // launched llama-server returns 503 for the whole time the model
                // is loading into VRAM (seconds for 4B, much longer for 12B). So
                // the warm-up always "skipped", and the FIRST real ask hit a
                // still-loading server → felt broken until the user clicked
                // Install (which polls readiness). POLL here too: retry past 503
                // until the model answers or a generous deadline (12B cold-load).
                let t = std::time::Instant::now();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
                loop {
                    match overlay_backend::ai::test_connection(
                        ai_ep.base_url.clone(),
                        ai_ep.bearer.clone(),
                        ai_ep.model.clone(),
                    )
                    .await
                    {
                        Ok(_) => {
                            diag!("local AI warmed in {:?}", t.elapsed());
                            break;
                        }
                        Err(_) if std::time::Instant::now() < deadline => {
                            // still loading (503) or briefly unreachable — wait.
                            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                        }
                        Err(e) => {
                            diag!(
                                "local AI not ready after {:?}: {e} — \
                                 open Settings → AI → Install local AI",
                                t.elapsed()
                            );
                            break;
                        }
                    }
                }
            }
            if stt_local {
                let t = std::time::Instant::now();
                match overlay_backend::stt::test_connection_backend(&stt_backend).await {
                    Ok(_) => diag!("local STT warmed in {:?}", t.elapsed()),
                    Err(e) => diag!("local STT warm-up skipped: {e}"),
                }
            }
        });
    }

    // E10.5 — auto-start the local AI servers the config points at. MOVED below
    // overlay creation (see the "Local-AI boot + watchdog" thread) so a recovery
    // can refresh the bar's active-stack readout. It now confirms readiness and
    // self-heals a dead :8080 mid-session instead of fire-and-forget launching.
    let tiles: TileWindows = Rc::new(RefCell::new(Vec::new()));
    register_semantic_tile_windows(&tiles);
    let settings: Rc<RefCell<Option<SettingsWindow>>> = Rc::new(RefCell::new(None));

    #[cfg(windows)]
    {
        use slint::winit_030::winit::platform::windows::WindowAttributesExtWindows;
        let _ = slint::BackendSelector::new()
            .backend_name("winit".into())
            .with_winit_window_attributes_hook(|attributes| attributes.with_skip_taskbar(true))
            .select();
        diag!("[overlay-host] Slint windows excluded from taskbar at creation");
    }
    // The plugin build has its own headless platform (remote_ui::install).
    #[cfg(all(target_os = "linux", not(feature = "remote-ui")))]
    {
        use slint::winit_030::winit::platform::wayland::WindowAttributesExtWayland;
        slint::BackendSelector::new()
            .backend_name("winit".into())
            .with_winit_window_attributes_hook(|attributes| {
                attributes
                    .with_name("suflyor", "suflyor")
                    .with_resizable(false)
            })
            .select()?;
        // Unlike the creation hook, the public application id survives Wayland remaps.
        slint::set_xdg_app_id("suflyor")?;
    }
    let overlay = OverlayBarWindow::new()?;
    #[cfg(target_os = "macos")]
    overlay.global::<ui::Platform>().set_is_macos(true);
    #[cfg(all(target_os = "linux", not(feature = "remote-ui")))]
    overlay.global::<ui::Platform>().set_is_linux(true);
    overlay.set_tile_idle_seconds(cfg.read().omarchy_tile_idle_seconds.min(600) as i32);
    // Seed the process-global colour scheme from config, then apply to the bar's
    // Theme global so the very first paint uses the user's choice (default
    // 0=Glacier). Every later-created window (tiles, palette, settings) reads
    // `global_scheme()` at construction.
    set_global_scheme(cfg.read().color_scheme);
    apply_scheme_bar(&overlay, global_scheme());

    // ===== Phase E3 — SlintRuntime + SlintEvents bridge =====
    //
    // SlintRuntime carries session state (transcript, journal, health,
    // last_qa, session_cost, task handles). SlintEvents wraps the
    // OverlayBarBridge which routes RuntimeEvents.emit() to UI property
    // setters via slint::invoke_from_event_loop + schedule_spawn_tile
    // posts SpawnTileRequest through an mpsc channel that the
    // spawn_poll_timer below drains on the UI thread.
    let slint_rt: SharedSlintRuntime = shared_runtime();
    let (spawn_tx, mut spawn_rx) = tokio_mpsc::unbounded_channel::<SpawnTileRequest>();
    let bridge = Arc::new(OverlayBarBridge {
        overlay_weak: overlay.as_weak(),
        cfg: cfg.clone(),
        spawn_tx,
        tile_seq: AtomicU64::new(0),
        spawn_generation: AtomicU64::new(0),
        auto_requests: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
        current_streaming: std::sync::Mutex::new(None),
        ai_in_flight: Arc::new(std::sync::atomic::AtomicI32::new(0)),
        conversations: std::sync::Mutex::new(std::collections::HashMap::new()),
        semantic_tiles: std::sync::Mutex::new(None),
        stream_gen: Arc::new(AtomicU64::new(0)),
        last_transcript_push: std::sync::Mutex::new(
            std::time::Instant::now() - std::time::Duration::from_secs(1),
        ),
        // Backdate so the first cap hit is visible immediately.
        last_cap_notice: std::sync::Mutex::new(
            std::time::Instant::now() - std::time::Duration::from_secs(20),
        ),
    });
    let events: Arc<dyn RuntimeEvents> = Arc::new(SlintEvents::new(bridge.clone()));

    // Phase D1 — select bundled translation per config.ui_language.
    // MUST be called AFTER creating at least one component (Slint
    // requirement: the platform backend has to be initialized first,
    // and component creation triggers that). Default "ru" per
    // overlay_backend::config::default_ui_language().
    let lang = cfg.read().ui_language.clone();
    match slint::select_bundled_translation(&lang) {
        Ok(()) => eprintln!("[overlay-host] translation set to {lang}"),
        Err(e) => eprintln!("[overlay-host] translation {lang} not available: {e}"),
    }
    #[cfg(feature = "remote-ui")]
    slint_replay::remote_ui::set_locale(&lang);

    #[cfg(target_os = "linux")]
    {
        overlay.set_status_text(SharedString::from(if cfg.read().ui_is_ru() {
            "Linux: экспериментальный порт"
        } else {
            "Linux: experimental port"
        }));
        overlay.set_status_tone(crate::ui::StatusTone::Warning);
        diag!(
            "experimental native Linux adapters enabled; full-port acceptance remains in progress"
        );
    }
    #[cfg(not(target_os = "linux"))]
    {
        overlay.set_status_text(SharedString::from("idle"));
        overlay.set_status_tone(crate::ui::StatusTone::Neutral);
    }
    overlay.set_active_stack(SharedString::from(active_stack_label(&cfg.read())));

    // Poll request latency + process footprints into the footer (~1.5s). The
    // detailed request sample expires after 30s, so an old fast answer is never
    // presented as current speed. One timer owns all low-rate telemetry.
    let mlx_prewarm_loading = Arc::new(AtomicBool::new(false));
    let _tps_timer = slint::Timer::default();
    {
        let weak_tps = overlay.as_weak();
        let cfg_tps = cfg.clone();
        let loading_tps = mlx_prewarm_loading.clone();
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let session_rt_tps = slint_rt.clone();
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let app_state_tps = state.clone();
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let last_system_state = Rc::new(std::cell::Cell::new(0_u8));
        _tps_timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(1500),
            move || {
                if let Some(o) = weak_tps.upgrade() {
                    let is_ru = cfg_tps.read().ui_is_ru();
                    let label = ai_perf_label(
                        ai::latest_request_perf(),
                        overlay_backend::mlx_runtime::last_load_ms(),
                        loading_tps.load(Ordering::Acquire),
                        is_ru,
                    );
                    let memory = overlay_backend::mlx_runtime::memory_sample();
                    o.set_tok_per_sec(SharedString::from(label));
                    o.set_app_memory(SharedString::from(memory_size_label(memory.app_bytes)));
                    o.set_mlx_memory(SharedString::from(memory_size_label(memory.mlx_bytes)));

                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                    {
                        use overlay_backend::audio::SystemCaptureState;
                        let system_state = {
                            let runtime = slint_replay::runtime_state::lock(&session_rt_tps);
                            runtime
                                .capture
                                .as_ref()
                                .map(|capture| capture.system_capture_state())
                        };
                        let code = match system_state {
                            None => 0,
                            Some(SystemCaptureState::Pending) => 1,
                            Some(SystemCaptureState::Running) => 2,
                            Some(SystemCaptureState::Failed) => 3,
                            #[cfg(target_os = "macos")]
                            Some(SystemCaptureState::WaitingForOutput) => 4,
                        };
                        if last_system_state.replace(code) != code {
                            let active = code == 2;
                            match app_state_tps.lock() {
                                Ok(mut state) => state.sys_active = active,
                                Err(poisoned) => poisoned.into_inner().sys_active = active,
                            }
                            o.set_sys_active(active);
                            match code {
                                1 => {
                                    o.set_status_text(SharedString::from(if is_ru {
                                        "системный звук: запуск..."
                                    } else {
                                        "system audio: starting..."
                                    }));
                                    o.set_status_tone(crate::ui::StatusTone::Warning);
                                }
                                3 => {
                                    o.set_status_text(SharedString::from(if is_ru {
                                        "системный звук недоступен"
                                    } else {
                                        "system audio unavailable"
                                    }));
                                    o.set_status_tone(crate::ui::StatusTone::Danger);
                                }
                                4 => {
                                    o.set_status_text(SharedString::from(if is_ru {
                                        "системный звук: ждём выбранный выход"
                                    } else {
                                        "system audio: waiting for selected output"
                                    }));
                                    o.set_status_tone(crate::ui::StatusTone::Warning);
                                }
                                0 | 2 => refresh_status(&o, get_mic_active(&app_state_tps), active),
                                _ => {}
                            }
                        }
                    }
                }
            },
        );
    }

    // Prewarm the saved macOS text model after the UI is constructed. Startup
    // remains responsive; Deep Lock and non-MLX configurations keep RAM free.
    #[cfg(target_os = "macos")]
    let _mlx_prewarm_task = {
        let selected = {
            let c = cfg.read();
            (c.ai_provider == "mlx" && !c.deep_lock).then(|| c.ai_mlx_model.clone())
        };
        selected.map(|model| {
            let cfg_prewarm = cfg.clone();
            let loading = mlx_prewarm_loading.clone();
            let weak_prewarm = overlay.as_weak();
            let state_prewarm = state.clone();
            loading.store(true, Ordering::Release);
            rt_handle.spawn_blocking(move || {
                let started = std::time::Instant::now();
                let result = activate_mlx_model(&model);
                let (still_selected, is_ru) = {
                    let c = cfg_prewarm.read();
                    (
                        c.ai_provider == "mlx" && c.ai_mlx_model == model && !c.deep_lock,
                        c.ui_is_ru(),
                    )
                };
                if !still_selected {
                    stop_mlx_model_if_active(&model);
                }
                loading.store(false, Ordering::Release);
                match result {
                    Ok(()) if still_selected => diag!(
                        "[overlay-host] MLX text prewarm ready in {} ms",
                        started.elapsed().as_millis()
                    ),
                    Ok(()) => diag!("[overlay-host] MLX text prewarm superseded"),
                    Err(()) if still_selected => {
                        diag!("[overlay-host] MLX text prewarm unavailable");
                        let _ = slint::invoke_from_event_loop(move || {
                            let unavailable = if is_ru {
                                "MLX недоступен"
                            } else {
                                "MLX unavailable"
                            };
                            if let Some(o) = weak_prewarm.upgrade() {
                                o.set_status_text(SharedString::from(unavailable));
                                o.set_status_tone(crate::ui::StatusTone::Danger);
                            }
                            let weak_restore = weak_prewarm.clone();
                            let state_restore = state_prewarm.clone();
                            slint::Timer::single_shot(
                                std::time::Duration::from_secs(5),
                                move || {
                                    if let Some(o) = weak_restore.upgrade() {
                                        if o.get_status_text().as_str() == unavailable {
                                            refresh_status(
                                                &o,
                                                get_mic_active(&state_restore),
                                                get_sys_active(&state_restore),
                                            );
                                        }
                                    }
                                },
                            );
                        });
                    }
                    Err(()) => diag!("[overlay-host] MLX text prewarm superseded"),
                }
            })
        })
    };

    // ===== Local-AI boot + watchdog (E10.5, hardened 2026-06-13) =====
    // The local servers ARE the user's AI/STT brain. Previously boot did a
    // fire-and-forget `ensure_servers` launch: if llama-server crashed on spawn
    // or died mid-session, nothing noticed and nothing retried — the bar sat on
    // "AI недоступен" until the user manually hit Settings → "Install local AI"
    // (the ONLY path that frees :8080 + waits for readiness). Reported by the
    // user ("сломалась в какой-то момент… пофиксилось после Установить").
    //
    // This single off-UI thread makes boot AND mid-session self-healing:
    //   • once: best-effort launch whisper (:8081) if STT is local;
    //   • every WATCHDOG_SECS: if AI is local and :8080 is TRULY dead (a real
    //     connection-refused — NOT a server that merely returned an error, which
    //     `llama_reachable()` still counts as alive so we never kill a working
    //     server), free + relaunch + confirm-ready via `ensure_llama_serving`.
    // A manual install/switch holds `local_ai_lock` so we never race it; a 30 s
    // cooldown + a fail cap keep a broken install from spawning forever; a
    // reachable server re-arms the cap. On a confirmed (re)start we sync the
    // persisted model name and refresh the bar so the user always sees the
    // model that is actually serving (Gemma 12B QAT / 26B-A4B).
    {
        let cfg_w = cfg.clone();
        let state_w = state.clone();
        let overlay_w = overlay.as_weak();
        std::thread::spawn(move || {
            let root = overlay_backend::local_ai::default_root();
            let deep_locked_at_boot = cfg_w.read().deep_lock;
            // fs-audit #1 — GC orphaned engine-update leftovers (a crashed
            // mid-update's `.llama-staging-update` + stale rollback backups) so
            // they don't accumulate when the user stops updating. Held UNDER the
            // lifecycle lock so it can't race a manual "Update engine" worker
            // (which also takes the lock + owns `.llama-staging-update`); any
            // staging dir present while we hold the lock is by definition orphaned.
            {
                let lifecycle_lock = {
                    let s = state_w.lock().unwrap_or_else(|p| p.into_inner());
                    s.local_ai_lock.clone()
                };
                let Some(_g) =
                    overlay_backend::local_ai::blocking_acquire_lifecycle(&lifecycle_lock)
                else {
                    return;
                };
                overlay_backend::local_ai::sweep_orphaned_engine_artifacts(&root);
                // A persisted deep lock also reclaims an app-owned orphan left
                // behind by a crash. Owner-aware: a foreign :8080 listener is
                // never killed, and Whisper :8081 is not touched.
                if deep_locked_at_boot && !overlay_backend::local_ai::free_llama_port(&root) {
                    eprintln!("[overlay-host] deep lock boot: foreign :8080 listener left alive");
                }
            }
            // Bring the local servers UP FIRST (on the CURRENT engine) so AI + STT
            // are available immediately; the throttled engine refresh further down
            // then runs BEHIND the running servers, so a slow ~160 MB download can
            // never delay first AI/STT availability (review I1).
            //
            // One-time best-effort STT launch. Whisper has not shown llama's
            // dies-on-boot fragility; ensure_servers skips it if it already answers.
            let want_whisper = {
                let c = cfg_w.read();
                c.stt_provider == "whisper" && c.stt_whisper_url.contains(":8081")
            };
            if want_whisper {
                let started = overlay_backend::local_ai::ensure_servers(
                    &root,
                    false,
                    true,
                    overlay_backend::local_ai::ManagedLlamaChoice::new(
                        false,
                        overlay_backend::local_ai::LocalContextPreset::Auto,
                    ),
                );
                if !started.is_empty() {
                    state_w
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .local_ai_servers
                        .extend(started);
                }
            }
            if !deep_locked_at_boot && overlay_backend::local_ai::catalog::desktop::selected(&cfg_w.read()) {
                let _ = overlay_backend::local_ai::catalog::desktop::resume(&cfg_w,false);
            }
            // Best-effort llama launch on the current engine. The watchdog loop
            // below also (re)starts it, but doing it here means local AI is up
            // BEFORE the engine-update block claims the lifecycle lock for a
            // potentially long download.
            {
                let want_llama = {
                    let c = cfg_w.read();
                    // A persisted deep lock survives restart: the managed
                    // server stays unloaded until the user clicks the chip.
                    c.ai_provider == "local"
                        && !c.deep_lock
                        && overlay_backend::local_ai::is_managed_llama_config(&c)
                };
                if want_llama {
                    let choice = {
                        let mut c = cfg_w.write();
                        if overlay_backend::local_ai::repair_managed_model_state(&mut c, &root) {
                            if let Err(e) = overlay_backend::config::save(&c) {
                                eprintln!(
                                    "[overlay-host] local AI state repair save failed: {e:#}"
                                );
                            }
                        }
                        overlay_backend::local_ai::ManagedLlamaChoice::from_config(
                            &c.ai_local_model,
                            c.ai_local_quality,
                            &c.ai_local_custom_gguf,
                            overlay_backend::local_ai::LocalContextPreset::from_config(
                                &c.ai_local_context,
                            ),
                        )
                    };
                    // Cold boot: any server already on :8080 is necessarily from
                    // a PREVIOUS process — typically a stale orphan an in-place
                    // upgrade or force-kill left squatting the port. Bare
                    // `ensure_servers` would TRUST that occupant and never
                    // replace it (the "local AI is dead until I press Install"
                    // report). Do the SAME owner-aware free + relaunch +
                    // readiness-poll that the Install button does, so the first
                    // launch always brings up OUR fresh, confirmed server.
                    // `free_llama_port` only kills listeners under our root, so a
                    // foreign :8080 is left untouched (→ PortBusy, no relaunch).
                    // (Forward-looking: the Job Object in local_ai means our own
                    // servers no longer outlive us, so on a clean quit the port
                    // is already free here and this just launches fresh.)
                    // Held under the lifecycle lock (same as the engine-update
                    // block below) so this destructive free+relaunch can't race a
                    // user pressing "Install local AI" in the first second of boot.
                    let lifecycle_lock = {
                        let s = state_w.lock().unwrap_or_else(|p| p.into_inner());
                        s.local_ai_lock.clone()
                    };
                    let Some(guard) =
                        overlay_backend::local_ai::blocking_acquire_lifecycle(&lifecycle_lock)
                    else {
                        return;
                    };
                    let (outcome, started) =
                        overlay_backend::local_ai::restart_llama_server(&root, choice);
                    drop(guard);
                    if matches!(
                        outcome,
                        overlay_backend::local_ai::ModelSwitch::Switched
                            | overlay_backend::local_ai::ModelSwitch::FallbackStarted
                    ) {
                        let mut c = cfg_w.write();
                        if outcome == overlay_backend::local_ai::ModelSwitch::FallbackStarted {
                            c.ai_local_quality = false;
                        }
                        if overlay_backend::local_ai::repair_managed_model_state_after_verification(
                            &mut c, &root,
                        ) {
                            if let Err(e) = overlay_backend::config::save(&c) {
                                eprintln!(
                                    "[overlay-host] verified local AI state repair save failed: {e:#}"
                                );
                            }
                        }
                        let label = active_stack_label(&c);
                        let overlay_for_refresh = overlay_w.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(o) = overlay_for_refresh.upgrade() {
                                o.set_active_stack(SharedString::from(label));
                            }
                        });
                    }
                    if !started.is_empty() {
                        state_w
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .local_ai_servers
                            .extend(started);
                    }
                }
            }
            // Strata as the local engine: start it once at boot. It needs the
            // whole GPU, so it runs only while the saved local URL is its own.
            {
                let want_strata = {
                    let c = cfg_w.read();
                    c.ai_provider == "local"
                        && !c.deep_lock
                        && overlay_backend::local_ai::is_managed_strata_endpoint(
                            &c.ai_local_base_url,
                        )
                };
                if want_strata {
                    let lifecycle_lock = {
                        let s = state_w.lock().unwrap_or_else(|p| p.into_inner());
                        s.local_ai_lock.clone()
                    };
                    let Some(guard) =
                        overlay_backend::local_ai::blocking_acquire_lifecycle(&lifecycle_lock)
                    else {
                        return;
                    };
                    let no_cancel = std::sync::atomic::AtomicBool::new(false);
                    let outcome =
                        overlay_backend::local_ai::start_strata(&root, &no_cancel, &|_| {});
                    drop(guard);
                    diag!("Strata boot start: {outcome:?}");
                }
            }
            // v0.18.2 — keep llama.cpp fresh: a throttled (weekly) auto-update of
            // the engine so the local model stays fast and 12B vision (gemma4uv)
            // works without the user ever touching it. Runs ONCE at boot, BEHIND
            // the servers started above, under the lifecycle lock so it can't race
            // the watchdog/install. Verify-before-swap inside means a bad build can
            // never brick local AI — on any failure the engine is left as-is. On a
            // real swap :8080 is stopped; the watchdog loop below brings the new
            // binary up within one tick.
            // A deep-locked server must stay unloaded — skip the engine
            // auto-update too (a real swap stops :8080, and the watchdog below
            // won't bring it back while locked). Not marking the check done, so
            // the first unlocked boot catches up.
            // The update check loads the 12B on the GPU; skip it while Strata
            // holds the GPU. The first boot on the built-in engine catches up.
            let update_active_engine = {
                let c = cfg_w.read();
                c.ai_provider == "local"
                    && !c.deep_lock
                    && overlay_backend::local_ai::is_managed_llama_config(&c)
            };
            if update_active_engine && overlay_backend::local_ai::should_check_engine_update(&root)
            {
                let lifecycle_lock = {
                    let s = state_w.lock().unwrap_or_else(|p| p.into_inner());
                    s.local_ai_lock.clone()
                };
                let Some(guard) =
                    overlay_backend::local_ai::blocking_acquire_lifecycle(&lifecycle_lock)
                else {
                    return;
                };
                let update_choice = {
                    let c = cfg_w.read();
                    overlay_backend::local_ai::ManagedLlamaChoice::from_config(
                        &c.ai_local_model,
                        c.ai_local_quality,
                        &c.ai_local_custom_gguf,
                        overlay_backend::local_ai::LocalContextPreset::from_config(
                            &c.ai_local_context,
                        ),
                    )
                };
                let no_cancel = std::sync::atomic::AtomicBool::new(false);
                match overlay_backend::local_ai::update_llama_engine_with_choice(
                    &root,
                    update_choice,
                    &no_cancel,
                    &|p| {
                        if let overlay_backend::local_ai::Progress::Step(s) = p {
                            diag!("engine auto-update: {s}");
                        }
                    },
                ) {
                    Ok((outcome, started)) => {
                        if !started.is_empty() {
                            let mut s = state_w.lock().unwrap_or_else(|p| p.into_inner());
                            s.local_ai_servers
                                .retain_mut(|c| !matches!(c.try_wait(), Ok(Some(_))));
                            s.local_ai_servers.extend(started);
                        }
                        match outcome {
                            overlay_backend::local_ai::EngineUpdate::Updated { from, to } => {
                                diag!("llama.cpp auto-updated {from:?} -> b{to}");
                            }
                            overlay_backend::local_ai::EngineUpdate::UpToDate { build } => {
                                diag!("llama.cpp already current (b{build})");
                            }
                            overlay_backend::local_ai::EngineUpdate::Skipped { reason } => {
                                diag!("llama.cpp engine update skipped: {reason}");
                            }
                        }
                    }
                    Err(e) => diag!("llama.cpp engine update check failed: {e:#}"),
                }
                drop(guard);
                overlay_backend::local_ai::mark_engine_update_checked(&root);
            }
            let mut watchdog = WatchdogState::default();
            let mut strata_watchdog = WatchdogState::default();
            loop {
                let (want_llama, choice) = {
                    let c = cfg_w.read();
                    (
                        // A deep lock means the user WANTS :8080 empty — the
                        // watchdog must not resurrect the server behind them.
                        c.ai_provider == "local"
                            && !c.deep_lock
                            && overlay_backend::local_ai::is_managed_llama_config(&c),
                        overlay_backend::local_ai::ManagedLlamaChoice::from_config(
                            &c.ai_local_model,
                            c.ai_local_quality,
                            &c.ai_local_custom_gguf,
                            overlay_backend::local_ai::LocalContextPreset::from_config(
                                &c.ai_local_context,
                            ),
                        ),
                    )
                };
                if want_llama {
                    if overlay_backend::local_ai::llama_reachable() {
                        // Alive (serving or cold-loading) — re-arm the fail cap
                        // so any future crash is retried from scratch.
                        watchdog.note_reachable();
                    } else {
                        let now = std::time::Instant::now();
                        if watchdog.should_restart(
                            now,
                            std::time::Duration::from_secs(WATCHDOG_COOLDOWN_SECS),
                            WATCHDOG_MAX_FAILS,
                        ) {
                            // Claim the local-AI lifecycle lock so we never race a
                            // manual install/switch on :8080. try_lock → skip this
                            // tick if a manual op holds it (it will bring :8080 up).
                            // RAII: the guard releases on every path incl. panic, so
                            // a crash here can't wedge the lock.
                            let lifecycle_lock = {
                                let s = state_w.lock().unwrap_or_else(|p| p.into_inner());
                                s.local_ai_lock.clone()
                            };
                            // A manual install/switch/summary owns the lifecycle:
                            // let it bring :8080 up; re-check next tick.
                            let guard = lifecycle_lock.try_acquire_owned().ok();
                            if let Some(_ai_guard) = guard {
                                // Re-check UNDER the lock — a manual op may have
                                // brought :8080 up between our probe and the lock,
                                // or switched the local engine to Strata.
                                let still_wanted = {
                                    let c = cfg_w.read();
                                    c.ai_provider == "local"
                                        && !c.deep_lock
                                        && overlay_backend::local_ai::is_managed_llama_config(&c)
                                };
                                if still_wanted && !overlay_backend::local_ai::llama_reachable() {
                                    diag!(
                                        "local AI :8080 not answering — auto-(re)starting llama-server"
                                    );
                                    let (outcome, started) =
                                        overlay_backend::local_ai::ensure_llama_serving(
                                            &root, choice,
                                        );
                                    let attempt_now = std::time::Instant::now();
                                    match outcome {
                                        overlay_backend::local_ai::ModelSwitch::Switched
                                        | overlay_backend::local_ai::ModelSwitch::FallbackStarted => {
                                            watchdog.note_attempt(attempt_now, true);
                                            {
                                                let mut s = state_w
                                                    .lock()
                                                    .unwrap_or_else(|p| p.into_inner());
                                                // Reap only definitively-exited
                                                // handles (Ok(Some)); keep running
                                                // (Ok(None)) AND unknown (Err) so a
                                                // live child is never lost from
                                                // kill-on-quit tracking.
                                                s.local_ai_servers.retain_mut(|c| {
                                                    !matches!(c.try_wait(), Ok(Some(_)))
                                                });
                                                s.local_ai_servers.extend(started);
                                            }
                                            // Sync the persisted model name to what
                                            // is actually serving + refresh the bar
                                            // so the readout shows the real model.
                                            let label = {
                                                let mut c = cfg_w.write();
                                                if outcome
                                                    == overlay_backend::local_ai::ModelSwitch::FallbackStarted
                                                {
                                                    c.ai_local_quality = false;
                                                }
                                                overlay_backend::local_ai::repair_managed_model_state_after_verification(
                                                    &mut c,
                                                    &root,
                                                );
                                                if let Err(e) =
                                                    overlay_backend::config::save(&c)
                                                {
                                                    eprintln!(
                                                        "[overlay-host] local AI watchdog save failed: {e:#}"
                                                    );
                                                }
                                                active_stack_label(&c)
                                            };
                                            diag!("local AI server ready ({label})");
                                            let ow = overlay_w.clone();
                                            let _ = slint::invoke_from_event_loop(move || {
                                                if let Some(o) = ow.upgrade() {
                                                    o.set_active_stack(SharedString::from(label));
                                                }
                                            });
                                        }
                                        overlay_backend::local_ai::ModelSwitch::PortBusy => {
                                            watchdog.note_attempt(attempt_now, false);
                                            // started is empty on PortBusy; harmless.
                                            overlay_backend::local_ai::terminate_servers(started);
                                            diag!(
                                                "local AI :8080 held by a foreign process — not restarting"
                                            );
                                        }
                                        overlay_backend::local_ai::ModelSwitch::RolledBack => {
                                            watchdog.note_attempt(attempt_now, true);
                                            state_w
                                                .lock()
                                                .unwrap_or_else(|p| p.into_inner())
                                                .local_ai_servers
                                                .extend(started);
                                            diag!(
                                                "local AI restart target failed — previous model restored"
                                            );
                                        }
                                        overlay_backend::local_ai::ModelSwitch::TargetUnavailable => {
                                            watchdog.note_attempt(attempt_now, false);
                                            overlay_backend::local_ai::terminate_servers(started);
                                            diag!(
                                                "local AI selected primary file unavailable"
                                            );
                                        }
                                        overlay_backend::local_ai::ModelSwitch::HardwareUnsupported => {
                                            watchdog.note_attempt(attempt_now, false);
                                            overlay_backend::local_ai::terminate_servers(started);
                                            diag!(
                                                "local AI primary is outside the confirmed hardware matrix"
                                            );
                                        }
                                        overlay_backend::local_ai::ModelSwitch::FailedToStart => {
                                            watchdog.note_attempt(attempt_now, false);
                                            let fails = watchdog.consecutive_fails;
                                            // Kill the wedged/dead child instead of
                                            // leaking it until quit. No port sweep →
                                            // whisper (:8081) is left alone.
                                            overlay_backend::local_ai::terminate_servers(started);
                                            diag!(
                                                "local AI failed to (re)start (attempt {fails}/{WATCHDOG_MAX_FAILS}) \
                                                 — check the local model/binary in Settings → AI"
                                            );
                                        }
                                    }
                                }
                                // _ai_guard drops here → lifecycle lock released.
                            }
                        }
                    }
                }
                let want_strata = {
                    let c = cfg_w.read();
                    c.ai_provider == "local"
                        && !c.deep_lock
                        && overlay_backend::local_ai::is_managed_strata_endpoint(
                            &c.ai_local_base_url,
                        )
                };
                if want_strata {
                    if overlay_backend::local_ai::strata_reachable() {
                        strata_watchdog.note_reachable();
                    } else if strata_watchdog.should_restart(
                        std::time::Instant::now(),
                        std::time::Duration::from_secs(WATCHDOG_COOLDOWN_SECS),
                        WATCHDOG_MAX_FAILS,
                    ) {
                        let lifecycle_lock = {
                            let s = state_w.lock().unwrap_or_else(|p| p.into_inner());
                            s.local_ai_lock.clone()
                        };
                        // A Settings switch owns the lifecycle: skip this tick.
                        if let Ok(_ai_guard) = lifecycle_lock.try_acquire_owned() {
                            // Re-check under the lock: a Settings switch may have
                            // moved the local engine away from Strata meanwhile.
                            let still_wanted = {
                                let c = cfg_w.read();
                                c.ai_provider == "local"
                                    && !c.deep_lock
                                    && overlay_backend::local_ai::is_managed_strata_endpoint(
                                        &c.ai_local_base_url,
                                    )
                            };
                            if still_wanted && !overlay_backend::local_ai::strata_reachable() {
                                diag!("Strata :8090 not answering — restarting it");
                                let no_cancel = std::sync::atomic::AtomicBool::new(false);
                                let outcome = overlay_backend::local_ai::start_strata(
                                    &root,
                                    &no_cancel,
                                    &|_| {},
                                );
                                strata_watchdog.note_attempt(
                                    std::time::Instant::now(),
                                    outcome == overlay_backend::local_ai::StrataStart::Ready,
                                );
                                diag!("Strata restart: {outcome:?}");
                            }
                        }
                    }
                }
                std::thread::sleep(std::time::Duration::from_secs(WATCHDOG_SECS));
            }
        });
    }
    // I1 — the 🎯 chip follows the VERIFIED stealth state, lit by the bar
    // realization reveal (apply_overlay_hwnd → apply_bar_stealth) once the
    // WDA exclusion is applied AND read back. Never seeded from config intent
    // alone, so a failed exclusion can't present a false success.
    overlay.set_stealth_active(false);
    overlay.set_timer_label(SharedString::from("00:00"));
    // v0.13.1 — the mic is LIVE (not muted) by default; the chip shows it lit.
    overlay.set_mic_active(true);
    overlay.set_mic_muted(false);
    {
        let mut st = match state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        st.mic_active = true;
    }

    apply_overlay_hwnd(&overlay, &state);

    // ===== Mic chip = MUTE toggle (v0.13.1) =====
    //
    // Click mutes / un-mutes the microphone. When muted: mic-source transcript
    // lines are dropped (the transcript forwarder already honours rt.mic_muted)
    // AND mic audio is NOT written to the session recording (the recorder tee
    // honours it too) — one control, both effects. System audio is unaffected.
    // The "test mic level" probe now lives only in Settings → Audio.
    //
    // `mic_active` here means "mic is LIVE" (= NOT muted): it starts true, and
    // the bar chip shows a slashed-mic icon + dims when muted.
    {
        let s = state.clone();
        let weak = overlay.as_weak();
        let slint_rt_mic = slint_rt.clone();
        overlay.on_mic_toggle_clicked(move || {
            let muted = {
                let mut rt = slint_replay::runtime_state::lock(&slint_rt_mic);
                rt.mic_muted = !rt.mic_muted;
                rt.mic_muted
            };
            {
                let mut st = match s.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                st.mic_active = !muted; // "live" when not muted
            }
            if let Some(o) = weak.upgrade() {
                o.set_mic_active(!muted);
                o.set_mic_muted(muted);
                if muted {
                    o.set_status_text(SharedString::from("mic muted"));
                    o.set_status_tone(crate::ui::StatusTone::Warning);
                } else {
                    refresh_status(&o, true, get_sys_active(&s));
                }
            }
            eprintln!(
                "[overlay-host] mic {}",
                if muted {
                    "MUTED (transcript + recording off)"
                } else {
                    "live"
                }
            );
        });
    }

    // ===== System (loopback) chip (Phase C: real 3s loopback probe) =====
    //
    // Mirror of the mic chip: runs `audio::record_sys_blocking(3000)`
    // on a tokio blocking task, computes peak dBFS from loopback PCM,
    // posts result to status pill. Same race-guard + ON-OFF mid-test
    // handling as the mic chip.
    {
        let s = state.clone();
        let weak = overlay.as_weak();
        let cfg_sys = cfg.clone();
        let rt_sys = rt_handle.clone();
        let slint_rt_sys = slint_rt.clone();
        overlay.on_sys_toggle_clicked(move || {
            let (new_active, may_probe) = {
                let mut st = match s.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                st.sys_active = !st.sys_active;
                let may = st.sys_active && !st.sys_probe_in_flight;
                if may {
                    st.sys_probe_in_flight = true;
                }
                (st.sys_active, may)
            };
            let Some(o) = weak.upgrade() else { return };
            o.set_sys_active(new_active);
            refresh_status(&o, get_mic_active(&s), new_active);

            if !new_active || !may_probe {
                return;
            }

            // During a session the production capture already owns the macOS
            // process tap. Reuse its System chunks instead of opening a second
            // aggregate device with the same UID. Outside a session the bounded
            // standalone probe remains unchanged.
            let session_active = slint_replay::runtime_state::lock(&slint_rt_sys)
                .capture
                .is_some();
            let use_session_stream =
                session_active && slint_session::begin_system_audio_collector(&slint_rt_sys);
            let aux_guard = if session_active {
                None
            } else {
                slint_session::try_acquire_system_audio_aux()
            };
            if (session_active && !use_session_stream) || (!session_active && aux_guard.is_none()) {
                match s.lock() {
                    Ok(mut st) => st.sys_probe_in_flight = false,
                    Err(poisoned) => poisoned.into_inner().sys_probe_in_flight = false,
                }
                o.set_status_text(SharedString::from("sys test failed"));
                o.set_status_tone(crate::ui::StatusTone::Danger);
                return;
            }
            let sys_device = cfg_sys.read().system_capture_device();
            let weak_for_status = weak.clone();
            let s_for_status = s.clone();
            let slint_rt_for_probe = slint_rt_sys.clone();
            rt_sys.spawn_blocking(move || {
                let _aux_guard = aux_guard;
                let samples = if use_session_stream {
                    eprintln!("[overlay-host] sys test 3s — reusing session stream");
                    std::thread::sleep(Duration::from_millis(PROBE_DURATION_MS));
                    slint_session::finish_system_audio_collector(&slint_rt_for_probe)
                } else if session_active {
                    eprintln!("[overlay-host] sys test unavailable — session stream is busy");
                    None
                } else {
                    #[cfg(target_os = "macos")]
                    if sys_device.is_some() {
                        eprintln!("[overlay-host] sys test 3s — selected output");
                    } else {
                        eprintln!("[overlay-host] sys test 3s — system mix");
                    }
                    #[cfg(not(target_os = "macos"))]
                    eprintln!(
                        "[overlay-host] sys test 3s — device={}",
                        sys_device.as_deref().unwrap_or("default")
                    );
                    match audio::record_sys_blocking(PROBE_DURATION_MS, sys_device) {
                        Ok(samples) => Some(samples),
                        Err(e) => {
                            eprintln!("[overlay-host] sys test failed: {e:#}");
                            None
                        }
                    }
                };
                let peak_dbfs = match samples {
                    Some(samples) if samples.is_empty() => None,
                    Some(samples) => {
                        let peak = samples
                            .iter()
                            .map(|s| s.unsigned_abs() as u32)
                            .max()
                            .unwrap_or(0);
                        if peak == 0 {
                            Some(f32::NEG_INFINITY)
                        } else {
                            let norm = peak as f32 / 32768.0;
                            Some(20.0 * norm.log10())
                        }
                    }
                    None => None,
                };
                let _ = slint::invoke_from_event_loop(move || {
                    {
                        let mut st = match s_for_status.lock() {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                        st.sys_probe_in_flight = false;
                    }
                    let Some(o) = weak_for_status.upgrade() else {
                        return;
                    };
                    if !get_sys_active(&s_for_status) {
                        eprintln!(
                            "[overlay-host] sys test result ignored — user toggled off mid-probe"
                        );
                        return;
                    }
                    let (label, tone) = match peak_dbfs {
                        Some(db) if db.is_finite() && db >= -40.0 => {
                            ("sys ok", crate::ui::StatusTone::Info)
                        }
                        Some(db) if db.is_finite() => ("sys quiet", crate::ui::StatusTone::Warning),
                        Some(_) => ("sys silent", crate::ui::StatusTone::Warning),
                        None => ("sys test failed", crate::ui::StatusTone::Danger),
                    };
                    o.set_status_text(SharedString::from(label));
                    o.set_status_tone(tone);
                    eprintln!(
                        "[overlay-host] sys test result: {} dBFS ({label})",
                        peak_dbfs.map_or_else(|| "?".into(), |d| format!("{d:.2}"))
                    );
                    let weak_revert = weak_for_status.clone();
                    let s_revert = s_for_status.clone();
                    slint::Timer::single_shot(Duration::from_secs(STATUS_REVERT_SECS), move || {
                        if let Some(o) = weak_revert.upgrade() {
                            refresh_status(
                                &o,
                                get_mic_active(&s_revert),
                                get_sys_active(&s_revert),
                            );
                        }
                    });
                });
            });
        });
    }

    // ===== Session timer (Phase E3: real session start/stop) =====
    //
    // Clicking the timer chip now starts or stops the real audio +
    // STT pipeline via slint_session::start_session/stop_session. On
    // start failure (e.g. groq_api_key empty), the chip stays off and
    // the diagnostic appears via the bridge's tile:error path
    // (currently logged; UI toast comes in a follow-up).
    //
    // ── Pause / Resume (v0.22.0) — the bar chip next to the timer. Toggles
    // SlintRuntime.paused (the flag the audio + transcript forwarders gate on),
    // mirrors it into AppState for the timer-freeze, and flips the chip icon +
    // status pill. The chip is only shown while a session runs, so this fires
    // only mid-session. Resume keeps the SAME session (same recording + id).
    {
        let s = state.clone();
        let weak = overlay.as_weak();
        let slint_rt_pause = slint_rt.clone();
        overlay.on_pause_toggle_clicked(move || {
            let paused = {
                let mut rt = slint_replay::runtime_state::lock(&slint_rt_pause);
                rt.paused = !rt.paused;
                if let Some(semantic) = rt.active_semantic() {
                    semantic.invalidate_pending();
                }
                rt.paused
            };
            {
                let mut st = match s.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                st.paused = paused;
            }
            if let Some(o) = weak.upgrade() {
                o.set_session_paused(paused);
                if paused {
                    o.set_status_text(SharedString::from("paused"));
                    o.set_status_tone(crate::ui::StatusTone::Warning);
                } else {
                    refresh_status(&o, get_mic_active(&s), get_sys_active(&s));
                }
            }
            eprintln!(
                "[overlay-host] session {}",
                if paused { "PAUSED" } else { "RESUMED" }
            );
        });
    }

    // The chip's local AppState.timer_active flag tracks the user's
    // INTENT (toggle on / toggle off). The real session lifecycle
    // (capture handle, tasks) lives in SlintRuntime — they're kept
    // in sync via this handler.
    {
        let s = state.clone();
        let weak = overlay.as_weak();
        let events_for_timer = events.clone();
        let cfg_for_timer = cfg.clone();
        let rt_for_timer = slint_rt.clone();
        let rt_handle_for_timer = rt_handle.clone();
        #[cfg(target_os = "macos")]
        let watchdog_for_timer_toggle = capture_watchdog.clone();
        #[cfg(target_os = "macos")]
        let generation_for_timer_toggle = session_intent_generation.clone();
        #[cfg(target_os = "macos")]
        let lifecycle_for_timer_toggle = session_lifecycle.clone();
        #[cfg(target_os = "macos")]
        let stop_pending_for_timer_toggle = capture_stop_pending.clone();
        overlay.on_timer_toggle_clicked(move || {
            #[cfg(target_os = "macos")]
            if stop_pending_for_timer_toggle.load(Ordering::Acquire) {
                return;
            }
            // v0.22.0 — every Start/Stop toggle clears any paused state: a new
            // session starts recording, and a Stop ends it outright. The audio
            // pipeline's own flag is reset here too (start_session also resets
            // it, but a Stop-while-paused must clear it now).
            slint_replay::runtime_state::lock(&rt_for_timer).paused = false;
            #[cfg(target_os = "macos")]
            let session_intent = {
                watchdog_for_timer_toggle
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .reset();
                generation_for_timer_toggle
                    .fetch_add(1, Ordering::AcqRel)
                    .wrapping_add(1)
            };
            // Capture the elapsed session seconds BEFORE the stop-reset below.
            // The debrief snapshot further down used to RE-READ st.session_secs
            // AFTER this handler had already zeroed it on Stop, so every session
            // measured 0 ms → the debrief gate always saw "<30s" → the
            // post-meeting debrief NEVER fired (the real "разбор не появляется").
            let (new_active, session_secs_at_stop) = {
                let mut st = match s.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                st.timer_active = !st.timer_active;
                st.paused = false;
                let elapsed_secs = st.session_secs;
                if !st.timer_active {
                    st.session_secs = 0;
                }
                (st.timer_active, elapsed_secs)
            };
            if let Some(o) = weak.upgrade() {
                o.set_timer_active(new_active);
                o.set_session_paused(false);
                if !new_active {
                    o.set_timer_label(SharedString::from("00:00"));
                    // v0.22.0 — clear the auto-name so a stopped session shows none.
                    o.set_session_name(SharedString::from(""));
                    // Clear any "paused"/"recording" status back to idle so a
                    // Stop-while-paused doesn't leave a stale pill.
                    o.set_status_text(SharedString::from("idle"));
                    o.set_status_tone(crate::ui::StatusTone::Neutral);
                }
            }

            if new_active {
                // Starting — kick off real capture/STT/forwarder via
                // the slint_session orchestrator. Must run within the
                // tokio runtime context (spawn_* calls inside).
                let events_c = events_for_timer.clone();
                let cfg_c = cfg_for_timer.clone();
                let rt_c = rt_for_timer.clone();
                let s_for_revert = s.clone();
                let weak_revert = weak.clone();
                #[cfg(target_os = "macos")]
                let lifecycle_c = lifecycle_for_timer_toggle.clone();
                #[cfg(target_os = "macos")]
                let generation_c = generation_for_timer_toggle.clone();
                rt_handle_for_timer.spawn(async move {
                    #[cfg(target_os = "macos")]
                    let _lifecycle_guard = lifecycle_c.lock().await;
                    #[cfg(target_os = "macos")]
                    if generation_c.load(Ordering::Acquire) != session_intent {
                        return;
                    }
                    let ui_is_ru = cfg_c.read().ui_is_ru();
                    if let Err(e) = slint_session::start_session(events_c, cfg_c, rt_c) {
                        eprintln!("[overlay-host] start_session failed: {e:#}");
                        let message =
                            status_copy::session_start_failed(ui_is_ru, &format!("{e:#}"));
                        // Revert UI toggle since the pipeline didn't start.
                        let _ = slint::invoke_from_event_loop(move || {
                            #[cfg(target_os = "macos")]
                            if generation_c.load(Ordering::Acquire) != session_intent {
                                return;
                            }
                            let mut st = match s_for_revert.lock() {
                                Ok(g) => g,
                                Err(p) => p.into_inner(),
                            };
                            #[cfg(target_os = "macos")]
                            if !st.timer_active {
                                return;
                            }
                            st.timer_active = false;
                            st.session_secs = 0;
                            drop(st);
                            if let Some(o) = weak_revert.upgrade() {
                                o.set_timer_active(false);
                                o.set_status_text(SharedString::from(message));
                                o.set_status_tone(crate::ui::StatusTone::Danger);
                            }
                        });
                    }
                });
            } else {
                // Stopping — snapshot transcript + abort tasks + fire
                // Phase E5 post-meeting debrief if the gate allows.
                let rt_c = rt_for_timer.clone();
                let events_c = events_for_timer.clone();
                let cfg_c = cfg_for_timer.clone();
                let rt_handle_c = rt_handle_for_timer.clone();
                // Value captured BEFORE the stop-reset above (the live counter is
                // already 0 here). This gates the debrief's ≥30s check, so a real
                // session no longer reads as "too short".
                let session_secs_snapshot = session_secs_at_stop;
                // D — session id (journal stem) for persisting the debrief. It
                // survives Stop, but snapshot it now since `rt_c` is moved into
                // stop_session below. Empty (no session) → the debrief save is
                // skipped (the live tile still shows).
                let session_id_snapshot = slint_replay::runtime_state::lock(&rt_for_timer)
                    .current_session_id
                    .clone()
                    .unwrap_or_default();
                #[cfg(target_os = "macos")]
                let lifecycle_c = lifecycle_for_timer_toggle.clone();
                #[cfg(target_os = "macos")]
                let generation_c = generation_for_timer_toggle.clone();
                rt_handle_for_timer.spawn(async move {
                    #[cfg(target_os = "macos")]
                    let _lifecycle_guard = lifecycle_c.lock().await;
                    #[cfg(target_os = "macos")]
                    if generation_c.load(Ordering::Acquire) != session_intent {
                        return;
                    }
                    stop_session_and_maybe_debrief(
                        rt_c,
                        events_c,
                        cfg_c,
                        session_id_snapshot,
                        session_secs_snapshot,
                        &rt_handle_c,
                    );
                });
            }
        });
    }

    // macOS-only fail-safe for an already-flowing capture that stops making
    // progress. It finalizes this host's sole session and waits for manual Start.
    #[cfg(target_os = "macos")]
    let _capture_watchdog_timer = {
        let timer = Timer::default();
        let watchdog = capture_watchdog.clone();
        let runtime = slint_rt.clone();
        let app_state = state.clone();
        let session_events = events.clone();
        let session_cfg = cfg.clone();
        let handle = rt_handle.clone();
        let generation = session_intent_generation.clone();
        let lifecycle = session_lifecycle.clone();
        let stop_pending = capture_stop_pending.clone();
        let weak_overlay = overlay.as_weak();
        timer.start(
            TimerMode::Repeated,
            capture_watchdog::TICK_INTERVAL,
            move || {
                let intended = app_state
                    .lock()
                    .map(|state| state.timer_active)
                    .unwrap_or(false);
                let snapshot = if intended {
                    slint_replay::runtime_state::lock(&runtime)
                        .capture
                        .as_ref()
                        .map(|capture| {
                            let metrics = capture.metrics_snapshot();
                            (metrics.mic.emitted_chunks, metrics.system.emitted_chunks)
                        })
                } else {
                    None
                };
                let decision = watchdog
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .tick(intended, snapshot);
                if decision != capture_watchdog::Decision::Stop
                    || stop_pending.swap(true, Ordering::AcqRel)
                {
                    return;
                }

                let session_secs_snapshot = {
                    let mut state = match app_state.lock() {
                        Ok(state) => state,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    if !state.timer_active {
                        stop_pending.store(false, Ordering::Release);
                        return;
                    }
                    state.timer_active = false;
                    state.paused = false;
                    let elapsed = state.session_secs;
                    state.session_secs = 0;
                    elapsed
                };
                let stop_intent = generation.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
                let session_id_snapshot = {
                    let mut runtime = slint_replay::runtime_state::lock(&runtime);
                    runtime.paused = false;
                    runtime.current_session_id.clone().unwrap_or_default()
                };
                let (status, title, body, stealth) = {
                    let cfg = session_cfg.read();
                    let (status, title, body) = capture_stopped_copy(cfg.ui_is_ru());
                    (status, title, body, cfg.stealth_enabled)
                };
                if let Some(overlay) = weak_overlay.upgrade() {
                    overlay.set_timer_active(false);
                    overlay.set_session_paused(false);
                    overlay.set_timer_label(SharedString::from("00:00"));
                    overlay.set_session_name(SharedString::from(""));
                    overlay.set_status_text(SharedString::from(status));
                    overlay.set_status_tone(crate::ui::StatusTone::Danger);
                }

                let runtime = runtime.clone();
                let session_events = session_events.clone();
                let session_cfg = session_cfg.clone();
                let app_state = app_state.clone();
                let generation = generation.clone();
                let lifecycle = lifecycle.clone();
                let stop_pending = stop_pending.clone();
                let handle_for_debrief = handle.clone();
                let weak_overlay_after_stop = weak_overlay.clone();
                handle.spawn(async move {
                    // Lifecycle is always the outermost lock. No AppState,
                    // runtime, or watchdog guard is held across this await.
                    let _lifecycle_guard = lifecycle.lock().await;
                    let timer_still_stopped = match app_state.lock() {
                        Ok(state) => !state.timer_active,
                        Err(poisoned) => !poisoned.into_inner().timer_active,
                    };
                    let still_stopped =
                        generation.load(Ordering::Acquire) == stop_intent && timer_still_stopped;
                    if !still_stopped {
                        stop_pending.store(false, Ordering::Release);
                        return;
                    }
                    // ponytail: transparent restart stays deferred until the journal and
                    // recorder can continue one session without splitting its history.
                    diag!("[macos] capture watchdog: stopping stagnant capture");
                    stop_session_and_maybe_debrief(
                        runtime,
                        session_events.clone(),
                        session_cfg,
                        session_id_snapshot,
                        session_secs_snapshot,
                        &handle_for_debrief,
                    );
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(overlay) = weak_overlay_after_stop.upgrade() {
                            overlay.set_status_text(SharedString::from(status));
                            overlay.set_status_tone(crate::ui::StatusTone::Danger);
                        }
                    });
                    if session_events
                        .spawn_tile_full(
                            TileSpec {
                                question: title.to_string(),
                                answer: body.to_string(),
                                source: "capture_error".into(),
                                is_translation: false,
                                highlights: vec![],
                                summary_session: None,
                            },
                            MonitorHint::Auto,
                            stealth,
                            TileKind::Error,
                        )
                        .is_err()
                    {
                        diag!("[macos] capture watchdog: error tile spawn failed");
                    }
                    stop_pending.store(false, Ordering::Release);
                });
            },
        );
        timer
    };

    // ===== Spawn-tile poll Timer (Phase E3) =====
    //
    // OverlayBarBridge sends SpawnTileRequest into spawn_rx from any
    // thread. This Timer (running on the Slint main thread) drains
    // the channel every 50ms and creates real TileWindows. Cannot
    // use invoke_from_event_loop directly because TileWindow holds
    // Rc internally and isn't Send.
    let tiles_for_poll = tiles.clone();
    let cfg_for_poll = cfg.clone();
    let weak_overlay_poll = overlay.as_weak();
    // V5 — auto-tiles carry a COMPLETE answer (not a stream); to give them the
    // same follow-up / 🔄 / 🎤 as F9 we seed the conversation here, which needs
    // the bridge (conversations map), events, runtime, and tokio handle.
    let bridge_for_poll = bridge.clone();
    let events_for_poll = events.clone();
    let slint_rt_for_poll = slint_rt.clone();
    let rt_handle_for_poll = rt_handle.clone();
    let questions = questions_queue::QueueController::attach(
        cfg.clone(),
        slint_rt.clone(),
        events.clone(),
        rt_handle.clone(),
        tiles.clone(),
        bridge.clone(),
        overlay.as_weak(),
    );
    let questions_for_poll = questions.clone();
    let spawn_poll_timer = Timer::default();
    spawn_poll_timer.start(TimerMode::Repeated, Duration::from_millis(50), move || {
        {
            let config = cfg_for_poll.read();
            slint_replay::runtime_state::lock(&slint_rt_for_poll)
                .update_semantic_mic_gate(config.detector_skip_mic);
        }
        sync_open_tiles_to_semantic(
            &slint_rt_for_poll,
            &tiles_for_poll.borrow(),
            &bridge_for_poll,
        );
        questions_for_poll.refresh(false);
        // Phase E6 v19 — process at most 1 spawn request per 50 ms
        // tick (was 2 in v18). TileWindow::new + Slint layout +
        // apply_transparency + markdown::parse + on_*_clicked
        // wiring takes 20-50 ms per tile. Two-per-tick burned 40-
        // 100 ms of UI thread every 50 ms tick → still 80-200%
        // UI-thread saturation under aggressive flood. One-per-tick
        // = 20 tiles/sec max throughput which is plenty (aggressive
        // rate-limit is 10/min, see MAX_TILES_PER_MIN_AGGRESSIVE).
        // User reported (cycle 24): "баг с зависанием основной
        // панели не пропал".
        //
        // Also: cap the LIVE tiles Vec at MAX_LIVE_TILES — if the
        // user lets the session run wild, force-close the oldest
        // tile before spawning a new one. Bounds Slint internal
        // event dispatch cost (was O(N) per UI event).
        const MAX_SPAWNS_PER_TICK: usize = 1;
        const MAX_LIVE_TILES: usize = 16;
        let mut processed = 0;
        while processed < MAX_SPAWNS_PER_TICK {
            let Ok(req) = spawn_rx.try_recv() else {
                break;
            };
            processed += 1;
            if req.generation != bridge_for_poll.spawn_generation.load(Ordering::SeqCst) {
                continue;
            }
            // Auto tiles show terms as buttons. Preserve the provider's
            // complete answer for follow-ups, just as F9 and PTT do.
            let (display_answer, answer_terms) = completed_tile_body(req.kind, &req.spec.answer);
            // The end of a streaming auto tile reuses its window. A tile the
            // user already closed (or the cap evicted) stays closed.
            let reused = if req.action == SpawnAction::New {
                None
            } else {
                AUTO_STREAM_EARLY.with(|m| m.borrow_mut().remove(&req.label));
                let Some(tile) = AUTO_STREAM_TILES
                    .with(|m| m.borrow_mut().remove(&req.label))
                    .and_then(|w| w.upgrade())
                else {
                    continue;
                };
                if req.action == SpawnAction::Drop {
                    bridge_for_poll.cancel_tile_request(&tile);
                    let sequence = tile.get_sequence();
                    let _ = tile.hide();
                    slint_replay::win32::force_hide(tile.window());
                    tiles_for_poll
                        .borrow_mut()
                        .retain(|item| item.get_sequence() != sequence);
                    refresh_open_tiles(&weak_overlay_poll, &tiles_for_poll);
                    continue;
                }
                Some(tile)
            };
            // Drop oldest tile if we're at the cap. Slint releases
            // the native window when the Strong refcount hits 0.
            while reused.is_none() && tiles_for_poll.borrow().len() >= MAX_LIVE_TILES {
                let dropped = tiles_for_poll.borrow_mut().remove(0);
                // Abort the evicted tile's in-flight AI request (keyed by the
                // synchronous tile-id; -1 for non-"+ tile" tiles is a no-op).
                bridge_for_poll.cancel_tile_request(&dropped);
                // FIX #8 — prune this tile's conversation too (no-op if it had
                // none), so the map doesn't outlive the force-evicted tile.
                bridge_for_poll.drop_conversation(dropped.get_convo_id());
                let _ = dropped.hide();
                slint_replay::win32::force_hide(dropped.window());
                eprintln!(
                    "[overlay-host] live tile cap hit (>= {MAX_LIVE_TILES}) — dropping oldest"
                );
            }
            // Keep the bar's open-tile count honest even if the new() below
            // fails after a cap eviction (review minor).
            refresh_open_tiles(&weak_overlay_poll, &tiles_for_poll);
            let tile = match reused
                .as_ref()
                .map_or_else(TileWindow::new, |t| Ok(t.clone_strong()))
            {
                Ok(t) => t,
                Err(e) => {
                    eprintln!(
                        "[overlay-host] spawn poll: TileWindow::new failed for {}: {e}",
                        req.label
                    );
                    continue;
                }
            };
            tile.set_tile_title(SharedString::from(
                slint_replay::app_state::tile_title_line(&req.spec.question),
            ));
            // Phase E6 fix — auto-increment sequence so tile labels
            // show #1, #2, #3 instead of all #0. Use Relaxed because
            // poll-Timer is single-threaded (UI thread).
            if reused.is_none() {
                let seq = TILE_DISPLAY_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                tile.set_sequence(seq as i32);
                tile.set_tile_id(req.tile_id);
            }
            wire_tile_drag(&tile);
            tile.set_source_label(SharedString::from(tile_text::kind_label(
                req.kind,
                req.stealth,
                cfg_for_poll.read().ui_is_ru(),
            )));
            tile.set_plain_notice(req.kind == TileKind::Error);
            // Phase E6 v12 — first highlight (if any) becomes the
            // trigger badge. Backend's trigger_highlights() already
            // formats it as "keyword ..." or "question ...".
            // Color: orange for keyword/aggressive, blue for question.
            // A question is shown whole under the header instead of as a
            // badge cut at 60 characters.
            let question_badge = req
                .spec
                .highlights
                .first()
                .is_some_and(|first| first.starts_with("question"));
            tile.set_question_text(SharedString::from(if question_badge {
                slint_replay::app_state::tile_title_line(&req.spec.question)
            } else {
                String::new()
            }));
            if let Some(first) = req.spec.highlights.first().filter(|_| !question_badge) {
                tile.set_trigger_label(SharedString::from(first.clone()));
                let is_keyword = first.starts_with("keyword");
                tile.set_trigger_tone(if is_keyword {
                    crate::ui::TileTone::Orange
                } else {
                    crate::ui::TileTone::Sky
                });
            }
            // Render answer markdown via the spike adapter
            // (same pattern as on_spawn_tile_clicked at ~line 996).
            let blocks: Vec<MarkdownBlock> = markdown::parse(&display_answer)
                .into_iter()
                .map(|b| MarkdownBlock {
                    kind: b.kind,
                    text: SharedString::from(b.text),
                    display_text: SharedString::from(b.display_text),
                    lang: SharedString::from(b.lang),
                    marked: false,
                })
                .collect();
            tile.set_blocks(ModelRc::new(VecModel::from(blocks)));
            wire_terms(
                &tile,
                &answer_terms,
                req.spec.question.clone(),
                &cfg_for_poll,
                &rt_handle_for_poll,
            );
            // Phase E6 v20 — apply saved tile opacity from config so
            // new auto-tiles inherit the user's last slider setting.
            tile.set_body_opacity(cfg_for_poll.read().tile_body_opacity);
            let weak_tile = tile.as_weak();
            // Phase E6 v17 — capture the vec so close-handler can
            // REMOVE the tile (not just hide). Previous version
            // only called tile.hide() — TileWindow Strong stayed
            // in the Vec → Slint kept dispatching to dead windows
            // → UI thread saturated after 30+ tiles. User: "у
            // меня зависла основная панель".
            let vec_for_close = tiles_for_poll.clone();
            let weak_overlay_close = weak_overlay_poll.clone();
            let bridge_for_close = bridge_for_poll.clone();
            tile.on_close_clicked(move || {
                eprintln!("[overlay-host] tile (poll/F3) close_clicked fired");
                if let Some(t) = weak_tile.upgrade() {
                    bridge_for_close.cancel_tile_request(&t);
                    // FIX #8 — prune this tile's conversation (no-op if none).
                    bridge_for_close.drop_conversation(t.get_convo_id());
                    let sequence = t.get_sequence();
                    let _ = t.hide();
                    slint_replay::win32::force_hide(t.window());
                    let before = vec_for_close.borrow().len();
                    vec_for_close
                        .borrow_mut()
                        .retain(|item| item.get_sequence() != sequence);
                    let after = vec_for_close.borrow().len();
                    eprintln!("[overlay-host]   dropped from vec: before={before} after={after}");
                    refresh_open_tiles(&weak_overlay_close, &vec_for_close);
                }
            });
            // Phase E6 v17 — pin toggles visual state. Pinned tiles
            // stay around even when session stops (auto-hide skips
            // them). User: "кнопка pin не работает".
            let weak_pin = tile.as_weak();
            tile.on_pin_clicked(move || {
                eprintln!("[overlay-host] tile (poll/F3) pin_clicked fired");
                if let Some(t) = weak_pin.upgrade() {
                    let new = !t.get_pinned();
                    t.set_pinned(new);
                    eprintln!("[overlay-host]   pinned -> {new}");
                }
            });
            // Phase E6 v17 — maximize toggles tile size. User: "нет
            // функционала развернуть, нужно отдельной кнопкой или
            // даб-кликом". Win32 SetWindowPos honours new size; we
            // store the previous rect in app_state for restore.
            let weak_max = tile.as_weak();
            tile.on_maximize_clicked(move || {
                eprintln!("[overlay-host] tile (poll/F3) maximize_clicked fired");
                if let Some(t) = weak_max.upgrade() {
                    let Ok(hwnd) = grab_hwnd(t.window()) else {
                        return;
                    };
                    toggle_tile_maximize(hwnd, &t);
                }
            });
            // V5 — auto-tiles (auto-detector / F3 reask / F6 manual) carry a
            // COMPLETE answer, not a stream, so seed the conversation manually
            // so follow-up + 🔄 + 🎤 work exactly like F9. Only AI-answer kinds
            // get a dialog — KB / snippet / translate / reload aren't
            // conversational, and Vision goes through launch_vision_for_bgra.
            let is_conversational = matches!(
                req.kind,
                TileKind::Ai
                    | TileKind::Auto
                    | TileKind::Manual
                    | TileKind::System
                    | TileKind::Mic
                    | TileKind::Debrief
                    | TileKind::Summary
            );
            if is_conversational && !display_answer.trim().is_empty() {
                let convo_id = CONVO_SEQ.fetch_add(1, Ordering::Relaxed) as i32;
                tile.set_convo_id(convo_id);
                tile.set_followup_busy(false); // answer already complete
                                               // Seed [system, user(question), assistant(answer)] the same way
                                               // F9 builds history, so regenerate re-asks the same question and
                                               // a follow-up carries full context.
                let (meeting_context, response_language, fast) = {
                    let c = cfg_for_poll.read();
                    (
                        c.meeting_context.clone(),
                        c.response_language.clone(),
                        AskRoute::Text.fast_answers(&c),
                    )
                };
                let question = req.spec.question.clone();
                // v0.12.2 — Summary tiles seed their dialog with the REAL recap
                // payload ([summary-prompt, transcript]) instead of the bare title,
                // so the generic regenerate/escalate (which re-ask the stored
                // [system, user] of a 1-user-turn history WITHOUT reframing) rebuild
                // the summary correctly. ТЗ1-Баг2 — the transcript is taken from the
                // session's PERSISTED conspect sources (what actually built THIS
                // summary), so a follow-up on an archived summary answers about that
                // session; the LIVE accumulator is only the fallback when no conspect
                // sources exist. `summary_seed_has_transcript` records whether the
                // seed captured a transcript at all — a session restart before this
                // tile paints can leave both empty → 🔄/🧠 rebuild from nothing, so we
                // leave them OFF for that (rare) tile below. Displayed answer is
                // unaffected (already computed). Stays true for every non-Summary kind.
                let mut summary_seed_has_transcript = true;
                if matches!(req.kind, TileKind::Summary) {
                    let (is_local, transcript) = {
                        let is_local = cfg_for_poll.read().ai_endpoint(true).is_local;
                        let tx = slint_replay::runtime_state::lock(&slint_rt_for_poll)
                            .full_transcript
                            .iter()
                            .cloned()
                            .collect::<Vec<_>>();
                        (is_local, tx)
                    };
                    // v0.16.0 — same keyword-gated memory LOGIC as the bar
                    // build. Computed at seed time, so a 🔄/🧠 rebuild uses the
                    // CURRENT transcript + memory — the v0.12.2 "rebuild" sema:
                    // the transcript here is also read live, and a fact added
                    // after the bar press SHOULD shape the rebuild. Small
                    // read-only catalog query on a user-initiated path (same
                    // budget class as context_for_meeting, v0.11.2).
                    // v0.17.0 — for an OVER-BUDGET transcript the bar runs
                    // map-reduce (runtime.rs); a seeded pair can't replay N map
                    // calls, so this 🔄 seed falls back to the middle-truncated
                    // single pass — a documented degraded rebuild. The bar /
                    // archive button remains the quality path.
                    let is_ru = response_language == "ru";
                    // v0.17.1 (мега-аудит) — format ONCE and reuse for both the
                    // memory_ref gating and the seed (was two full passes over
                    // a potentially 20k-line transcript on the UI thread).
                    // ТЗ1-Баг2: for a summary tied to a session (archive-view OR the
                    // just-saved live one), seed from the PERSISTED transcript that
                    // built its summary (the conspect part sources) so a follow-up
                    // answers about THAT session — not the live/empty transcript +
                    // active profile. Fall back to the live transcript when the
                    // conspect has no usable sources.
                    let formatted = req
                        .spec
                        .summary_session
                        .as_deref()
                        .and_then(overlay_backend::conspect::load)
                        .map(|c| {
                            c.parts
                                .iter()
                                .map(|p| p.source.as_str())
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| {
                            overlay_backend::runtime::format_transcript_for_summary(
                                &transcript,
                                is_ru,
                            )
                        });
                    summary_seed_has_transcript = !formatted.trim().is_empty();
                    let memory_ref =
                        overlay_backend::memory::summary_reference_for_transcript(&formatted);
                    let mut messages = overlay_backend::runtime::build_summary_seed_from_formatted(
                        &formatted,
                        is_ru,
                        is_local,
                        memory_ref.as_deref(),
                    );
                    messages.push(ai::ChatMessage {
                        role: "assistant".into(),
                        content: ai::MessageContent::Text(req.spec.answer.clone()),
                    });
                    // FIX #8 — bounded insert (caps + half-evicts the map).
                    bridge_for_poll.store_conversation(
                        convo_id,
                        ConvoState::new(messages, req.spec.answer.clone()),
                    );
                } else {
                    // Seed the completed-tile history with the SAME effective context
                    // (profile + approved memory) the live answer paths use, so a
                    // follow-up/regenerate matches the original request. `context_for_meeting`
                    // is a blocking SQLite read, so build the seed off the event loop.
                    // Mark the tile busy until the seed lands — an immediate follow-up would
                    // otherwise read a not-yet-stored conversation and silently no-op.
                    tile.set_followup_busy(true);
                    let bridge_seed = bridge_for_poll.clone();
                    let weak_seed = tile.as_weak();
                    let rendered = display_answer.into_owned();
                    let original = req.spec.answer;
                    let transcript_context = if matches!(
                        req.kind,
                        TileKind::Auto | TileKind::Manual | TileKind::System | TileKind::Mic
                    ) {
                        let runtime = slint_replay::runtime_state::lock(&slint_rt_for_poll);
                        select_recent_labeled(&runtime.transcript, 8)
                    } else {
                        Vec::new()
                    };
                    std::thread::spawn(move || {
                        let meeting_context = overlay_backend::memory::context_for_meeting(
                            &meeting_context,
                            Some(question.as_str()),
                        );
                        let mut messages = ai::build_live_request(
                            &meeting_context,
                            &response_language,
                            &transcript_context,
                            None,
                            Some(&question),
                            fast,
                        );
                        messages.push(ai::ChatMessage {
                            role: "assistant".into(),
                            content: ai::MessageContent::Text(original),
                        });
                        let _ = slint::invoke_from_event_loop(move || {
                            // Seed + un-busy ONLY if that exact tile still exists — a tile
                            // closed mid-build must not get a late, orphaned conversation.
                            // FIX #8 — bounded insert (caps + half-evicts the map).
                            if let Some(t) = weak_seed.upgrade() {
                                bridge_seed.store_conversation(
                                    convo_id,
                                    ConvoState::new(messages, rendered),
                                );
                                t.set_followup_busy(false);
                            }
                        });
                    });
                }
                // V0.8.1 — per-tile live route (sticky-cloud after 🧠).
                let live = live_route(AskRoute::Text);
                {
                    let weak_fu = tile.as_weak();
                    let bridge_fu = bridge_for_poll.clone();
                    let events_fu = events_for_poll.clone();
                    let cfg_fu = cfg_for_poll.clone();
                    let slint_rt_fu = slint_rt_for_poll.clone();
                    let rt_handle_fu = rt_handle_for_poll.clone();
                    let live_fu = live.clone();
                    tile.on_followup_submitted(move |q| {
                        fire_followup_ask(
                            (convo_id, q.to_string()),
                            weak_fu.clone(),
                            &bridge_fu,
                            &events_fu,
                            &cfg_fu,
                            &slint_rt_fu,
                            &rt_handle_fu,
                            live_fu.get(),
                        );
                    });
                }
                // v0.12.2 — Summary now seeds a REAL [summary-prompt, transcript]
                // dialog (above), so its 🔄/🧠 rebuild the summary correctly — they
                // get re-enabled. Debrief stays gated: its mic-only snapshot is not
                // retained after the coaching call, so there's nothing to rebuild
                // from, and a bare-title re-ask would still fail. (For Summary the
                // bar button rebuilds over the LIVE transcript; the tile 🔄 rebuilds
                // over the transcript frozen into this tile's dialog — distinct.)
                // `summary_seed_has_transcript` is always true off the Summary path;
                // it only suppresses reask for a Summary tile whose seed came back
                // empty (rare session-restart race — review v0.12.2 minor).
                let allow_reask =
                    !matches!(req.kind, TileKind::Debrief) && summary_seed_has_transcript;
                if allow_reask {
                    tile.set_can_regenerate(true);
                    let weak_re = tile.as_weak();
                    let bridge_re = bridge_for_poll.clone();
                    let events_re = events_for_poll.clone();
                    let cfg_re = cfg_for_poll.clone();
                    let slint_rt_re = slint_rt_for_poll.clone();
                    let rt_handle_re = rt_handle_for_poll.clone();
                    let live_re = live.clone();
                    tile.on_regenerate_clicked(move || {
                        fire_regenerate(
                            convo_id,
                            weak_re.clone(),
                            &bridge_re,
                            &events_re,
                            &cfg_re,
                            &slint_rt_re,
                            &rt_handle_re,
                            live_re.get(),
                        );
                    });
                }
                wire_voice_followup(&tile, convo_id, live.clone(), &cfg_for_poll);
                wire_copy(&tile, convo_id, &bridge_for_poll);
                wire_speak(&tile, convo_id, &bridge_for_poll);
                if allow_reask {
                    wire_escalate(
                        &tile,
                        convo_id,
                        &live,
                        &bridge_for_poll,
                        &events_for_poll,
                        &cfg_for_poll,
                        &slint_rt_for_poll,
                        &rt_handle_for_poll,
                    );
                }
            }
            // v0.18.6 — a summary Error tile that carries a session id gets a
            // working «Повторить» button. It resumes from the PERSISTED conspect
            // (re-maps only the parts that failed, then re-runs the cheap reduce)
            // instead of re-mapping everything or asking the user to paste the
            // conspect — the fix for the tester's "empty window / begs for the
            // conspect text" bugs. Error tiles are not conversational, so this is
            // their only wired action besides close.
            if matches!(req.kind, TileKind::Error) {
                if let Some(session_id) = req.spec.summary_session.clone() {
                    tile.set_can_retry(true);
                    let weak_retry = tile.as_weak();
                    let vec_for_retry = tiles_for_poll.clone();
                    let weak_overlay_retry = weak_overlay_poll.clone();
                    let events_retry = events_for_poll.clone();
                    let cfg_retry = cfg_for_poll.clone();
                    let rt_handle_retry = rt_handle_for_poll.clone();
                    tile.on_retry_clicked(move || {
                        // One summary at a time — reuse the bar's busy latch so a
                        // retry can't stack with a bar press or a second retry.
                        if let Some(o) = weak_overlay_retry.upgrade() {
                            if o.get_summary_busy() {
                                eprintln!(
                                    "[overlay-host] summary retry ignored — already in flight"
                                );
                                return;
                            }
                            o.set_summary_busy(true);
                        }
                        // Dismiss the error tile (drop it from the live Vec like
                        // the close handler) — the resume spawns a fresh tile.
                        if let Some(t) = weak_retry.upgrade() {
                            abort_tile_stream(t.get_tile_id());
                            let sequence = t.get_sequence();
                            let _ = t.hide();
                            slint_replay::win32::force_hide(t.window());
                            vec_for_retry
                                .borrow_mut()
                                .retain(|item| item.get_sequence() != sequence);
                            refresh_open_tiles(&weak_overlay_retry, &vec_for_retry);
                        }
                        let events_c = events_retry.clone();
                        let cfg_c = cfg_retry.clone();
                        let sid = session_id.clone();
                        let weak_done = weak_overlay_retry.clone();
                        eprintln!("[overlay-host] summary retry requested");
                        rt_handle_retry.spawn(async move {
                            overlay_backend::runtime::retry_meeting_summary(events_c, cfg_c, sid)
                                .await;
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(o) = weak_done.upgrade() {
                                    o.set_summary_busy(false);
                                }
                            });
                        });
                    });
                }
            }
            // The streaming auto tile shows the answer as it arrives and gets
            // its dialog on Fill.
            if req.action == SpawnAction::New
                && req.spec.source == slint_replay::slint_session::AUTO_TILE_STREAM_SOURCE
            {
                let is_ru = cfg_for_poll.read().ui_is_ru();
                let early = AUTO_STREAM_EARLY.with(|m| m.borrow_mut().remove(&req.label));
                let body = early.unwrap_or_else(|| tile_text::asking_body(is_ru).to_string());
                let body = overlay_backend::runtime::hide_terms_line_while_streaming(&body);
                tile.set_blocks(ModelRc::new(VecModel::from(to_md_blocks_streaming(&body))));
                tile.set_source_label(SharedString::from(tile_text::asking_label(is_ru)));
                tile.set_followup_busy(true);
                AUTO_STREAM_TILES.with(|m| {
                    m.borrow_mut().insert(req.label.clone(), tile.as_weak());
                });
            }
            if reused.is_some() {
                // Already shown and placed; keep it where the user sees it.
                continue;
            }
            // (monitor placement applied via apply_tile_hwnd_with_monitor.)
            present_tile_window(&tile);
            apply_tile_hwnd_with_monitor(&tile);
            tiles_for_poll.borrow_mut().push(tile);
            refresh_open_tiles(&weak_overlay_poll, &tiles_for_poll);
        }
    });

    // Periodic timer (every 1 s) — updates the session-timer label
    // when active. Slint Timer::default() with `start(Repeated, ...)`
    // pattern.
    let tick_state = state.clone();
    let tick_weak = overlay.as_weak();
    let tick_slint_rt = slint_rt.clone();
    let tick_timer = Timer::default();
    tick_timer.start(
        TimerMode::Repeated,
        Duration::from_secs(TIMER_TICK_SECS),
        move || {
            let (active, secs) = {
                let mut st = match tick_state.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                // v0.22.0 — freeze the clock while paused: the timer reflects
                // RECORDED time, not wall-clock. Resume continues counting.
                if st.timer_active && !st.paused {
                    st.session_secs += 1;
                }
                (st.timer_active, st.session_secs)
            };
            if active {
                if let Some(o) = tick_weak.upgrade() {
                    o.set_timer_label(SharedString::from(format_timer(secs)));
                    // v0.22.0 — mirror the (background) auto-name onto the bar.
                    // Reading rt each tick is cheap (1 s cadence); the compare
                    // skips a redundant set + repaint when the name is unchanged.
                    let want = {
                        let s = slint_replay::runtime_state::lock(&tick_slint_rt);
                        let full = s.session_name.clone().unwrap_or_default();
                        SharedString::from(slint_replay::session_namer::bar_label(&full))
                    };
                    if o.get_session_name() != want {
                        o.set_session_name(want);
                    }
                }
            }
        },
    );

    // (#E10.2) The bar's brain-emoji cloud-model cycle chip was removed —
    // model choice now lives in Settings (the cloud + local model dropdowns)
    // and the bar's active-stack readout shows what's actually live.

    // (#E10.2) The ⭐ bookmark chip was removed (no use-case found).

    // KB palette — opened via the F4 global hotkey (registered below).
    // (The 💡 tips chip was removed; F4 is the sole entry point.)
    let palette: Rc<RefCell<Option<PaletteWindow>>> = Rc::new(RefCell::new(None));
    // V0.8.3 — "Написать" text-input window, created on demand like the palette.
    let text_ask: Rc<RefCell<Option<TextAskWindow>>> = Rc::new(RefCell::new(None));
    // First-run setup wizard, created on demand like text_ask / palette.
    let wizard: Rc<RefCell<Option<WizardWindow>>> = Rc::new(RefCell::new(None));
    // 🆘 Help window (F1 / 🆘 chip), created on demand.
    let help: Rc<RefCell<Option<HelpWindow>>> = Rc::new(RefCell::new(None));
    // 🗄 Session-archive browser (F7 + 🗄 bar chip), created on demand like the
    // palette/help. Phase 3a — browse + FTS-search the SQLite session catalog.
    let archive: Rc<RefCell<Option<ArchiveWindow>>> = Rc::new(RefCell::new(None));
    // ТЗ1 — process-lifetime slot for the read-only transcript viewer so it
    // (a) survives the archive closing, like session tiles, and (b) sits in the
    // registry below, so a live stealth toggle re-applies WDA to it too.
    let transcript: Rc<RefCell<Option<TranscriptWindow>>> = Rc::new(RefCell::new(None));
    let lock_menu: Rc<RefCell<Option<Rc<LockModeMenuWindow>>>> = Rc::new(RefCell::new(None));
    // Memory Phase 1 — crash-recovery offer, shown once a beat after startup if
    // the newest journal looks unfinished (see the delayed-open below).
    let recover_offer: Rc<RefCell<Option<RecoverOfferWindow>>> = Rc::new(RefCell::new(None));
    // Phase 1 (modularization §5.1): the ONE registry of on-demand overlay
    // windows whose stealth + theme must stay in lock-step. Built once here from
    // the slots above; cloned (cheap — all Rc) into every stealth/theme handler
    // so a single `registry.apply_stealth(on)` / `registry.apply_scheme(scheme)`
    // covers ALL open windows (incl. 🆘 Help + the recover-offer) instead of
    // three hand-maintained loops that each enumerated a different subset. The
    // bar + the persistent pre-stealthed capture overlay stay outside it.
    let registry = WindowRegistry {
        tiles: tiles.clone(),
        settings: settings.clone(),
        palette: palette.clone(),
        text_ask: text_ask.clone(),
        wizard: wizard.clone(),
        help: help.clone(),
        recover_offer: recover_offer.clone(),
        transcript: transcript.clone(),
        archive: archive.clone(),
        questions: questions.window.clone(),
        lock_menu: lock_menu.clone(),
    };
    // V3 — the Lightshot capture overlay. PERSISTENT + pre-stealthed so F8 shows
    // it flash-free: WDA_EXCLUDEFROMCAPTURE keeps it off any screen-share from the
    // first frame, WS_EX_TOOLWINDOW keeps it out of the taskbar. We realize the
    // HWND once (tiny + off-screen), apply both, then hide; F8 just re-shows it
    // (the affinity + ex-style persist across hide/show). Earlier the stealth was
    // applied via grab_hwnd RIGHT AFTER show(), which fails (HWND not realized) —
    // so the capture overlay used to be visible on screen-share + in the taskbar.
    let capture_overlay: Rc<RefCell<Option<CaptureOverlay>>> = Rc::new(RefCell::new(None));
    #[cfg(not(target_os = "linux"))]
    match CaptureOverlay::new() {
        Ok(co) => {
            co.window().set_size(slint::PhysicalSize::new(1, 1));
            co.window()
                .set_position(slint::PhysicalPosition::new(-32000, -32000));
            let _ = co.show();
            let weak = co.as_weak();
            Timer::single_shot(Duration::from_millis(HWND_GRAB_DELAY_MS), move || {
                if let Some(w) = weak.upgrade() {
                    match grab_hwnd(w.window()) {
                        Ok(hwnd) => {
                            // WDA_EXCLUDEFROMCAPTURE — apply + readback (I1).
                            let s = set_stealth(hwnd, true);
                            let t = set_skip_taskbar(hwnd, true);
                            eprintln!(
                                "[overlay-host] capture pre-stealth: stealth_ok={} taskbar_ok={}",
                                s.is_ok(),
                                t.is_ok()
                            );
                            // Detail for the log; a pre-create miss also self-heals:
                            // the F8 show path re-applies + verifies on EVERY show (I4).
                            if let Err(e) = s {
                                eprintln!(
                                    "[overlay-host] capture pre-stealth: stealth FAILED: {e}"
                                );
                            }
                            if let Err(e) = t {
                                eprintln!(
                                    "[overlay-host] capture pre-stealth: skip-taskbar FAILED: {e}"
                                );
                            }
                        }
                        Err(e) => {
                            eprintln!("[overlay-host] capture pre-stealth: grab_hwnd FAILED: {e}")
                        }
                    }
                    // F8 may already have reused this window during startup.
                    if !w.get_shown() {
                        let _ = w.hide();
                    }
                } else {
                    eprintln!("[overlay-host] capture pre-stealth: weak upgrade failed");
                }
            });
            *capture_overlay.borrow_mut() = Some(co);
        }
        Err(e) => eprintln!("[overlay-host] F8 capture overlay pre-create failed: {e}"),
    }
    #[cfg(all(any(windows, target_os = "macos"), not(feature = "remote-ui")))]
    configure_native_tile_idle(&cfg, &capture_overlay);

    // ===== Global hotkeys (Phase D2 + B3 extra) =====
    //
    // Registration (manager + F3/F4/F6/F8/Shift+F8/F9/Shift+F9/F1, the per-key
    // log lines, and the Diagnostics-tab outcome) moved verbatim into
    // `hotkeys::register_hotkeys` (Phase 3, docs/overlay-host-modularization-plan
    // .md §5.3). `hotkey_manager` MUST stay bound here for the rest of `main` —
    // dropping the `GlobalHotKeyManager` unregisters every hotkey. The returned
    // ids are rebound to the same local names the dispatch loop below matches on,
    // so that loop is unchanged.
    // `_hotkey_manager`: bound (not `_`) so it lives to the end of `main` — its
    // Drop unregisters every hotkey. Leading underscore silences the unused warn
    // without changing the drop point (it was read inside the moved block before).
    let RegisteredHotkeys {
        manager: _hotkey_manager,
        f1_id,
        f3_id,
        f4_id,
        f6_id,
        f7_id,
        f8_id,
        sf8_id,
        cf8_id,
        f9_id,
        sf9_id,
        sa1_id,
        sa2_id,
        sa3_id,
    } = register_hotkeys();

    let hotkey_poll = Timer::default();
    let hp_palette = palette.clone();
    let hp_help = help.clone();
    let hp_archive = archive.clone();
    let hp_transcript = transcript.clone();
    let hp_capture_overlay = capture_overlay.clone();
    let hp_tiles = tiles.clone();
    let hp_state = state.clone();
    let hp_weak_overlay = overlay.as_weak();
    let hp_bridge = bridge.clone();
    let hp_events = events.clone();
    let hp_cfg = cfg.clone();
    let hp_rt = slint_rt.clone();
    let hp_rt_handle = rt_handle.clone();
    hotkey_poll.start(
        TimerMode::Repeated,
        Duration::from_millis(HOTKEY_POLL_MS),
        move || {
            while let Some(event) = hotkeys::next_event() {
                if event.state != global_hotkey::HotKeyState::Pressed {
                    continue;
                }
                if event.id == f4_id {
                    // Phase E6 v37 — F4 is a TOGGLE, not open-only. User
                    // report: "при вызове f4 я не могу сразу закрыть его".
                    // Previously the second F4 press hit open_palette's
                    // reuse branch (just re-show) so F4 could never close
                    // the palette; and Esc inside the window doesn't fire
                    // because a hotkey-spawned always-on-top window has no
                    // keyboard focus yet. A toggle is focus-independent —
                    // the global hotkey always fires regardless of focus.
                    let palette_open = hp_palette.borrow().is_some();
                    if palette_open {
                        diag!("[overlay-host] F4 pressed — closing palette (toggle)");
                        if let Some(p) = hp_palette.borrow_mut().take() {
                            let _ = p.hide();
                        }
                    } else {
                        diag!("[overlay-host] F4 pressed — opening palette");
                        open_palette(&hp_palette, &hp_tiles, &hp_state, &hp_weak_overlay);
                    }
                } else if event.id == f1_id {
                    // V0.8.4 — F1 toggles the 🆘 help (focus-independent, like F4;
                    // a hotkey-spawned always-on-top window has no keyboard focus,
                    // so Esc inside it wouldn't fire reliably as the only closer).
                    let help_open = hp_help.borrow().is_some();
                    if help_open {
                        diag!("[overlay-host] F1 pressed — closing help (toggle)");
                        if let Some(h) = hp_help.borrow_mut().take() {
                            let _ = h.hide();
                        }
                        if let Some(o) = hp_weak_overlay.upgrade() {
                            o.set_help_open(false);
                        }
                    } else {
                        diag!("[overlay-host] F1 pressed — opening help");
                        open_help(&hp_help, &hp_weak_overlay);
                    }
                } else if event.id == f7_id {
                    // Phase 3a — F7 toggles the 🗄 session archive (focus-
                    // independent, like F4/F1; a hotkey-spawned always-on-top
                    // window starts unfocused, so a toggle is the reliable
                    // closer rather than relying on Esc landing).
                    let archive_open = hp_archive.borrow().is_some();
                    if archive_open {
                        diag!("[overlay-host] F7 pressed — closing archive (toggle)");
                        if let Some(a) = hp_archive.borrow_mut().take() {
                            let _ = a.hide();
                        }
                        if let Some(o) = hp_weak_overlay.upgrade() {
                            o.set_archive_open(false);
                        }
                    } else {
                        diag!("[overlay-host] F7 pressed — opening archive");
                        open_archive(
                            &hp_archive,
                            &hp_transcript,
                            &hp_tiles,
                            &hp_state,
                            &hp_weak_overlay,
                            &hp_cfg,
                            &hp_events,
                            &hp_rt_handle,
                            &hp_rt,
                        );
                    }
                } else if event.id == f3_id {
                    // Phase E3 slice 3 — F3 reask via overlay-backend's
                    // ported reask_last. Refines the last AI answer using
                    // newest transcript context. Replaces the prior D2
                    // stub that re-invoked the +tile chip.
                    diag!("[overlay-host] F3 pressed — reask_last");
                    fire_f3_reask(&hp_events, &hp_cfg, &hp_rt, &hp_rt_handle);
                } else if event.id == f6_id {
                    // Phase E3 slice 3 — F6 manual spawn from last
                    // transcript line (bypasses auto-detector).
                    diag!("[overlay-host] F6 pressed — manual_spawn_tile");
                    if AskRoute::Text.fast_answers(&hp_cfg.read())
                        && !slint_replay::runtime_state::lock(&hp_rt).transcript.is_empty()
                    {
                        fire_f9_ask(
                            &hp_bridge, &hp_events, &hp_cfg, &hp_rt, &hp_rt_handle,
                            &hp_tiles, &hp_weak_overlay, AskRoute::Text, None,
                        );
                    } else {
                        fire_f6_manual_spawn(&hp_events, &hp_cfg, &hp_rt, &hp_rt_handle);
                    }
                } else if event.id == f9_id {
                    // Phase E3 slice 2 — F9 live AI ask via overlay-backend's
                    // `ask_stream_loop`. Synchronously creates a placeholder
                    // tile + registers it in the bridge's current_streaming
                    // slot, then spawns the streaming AI task. Deltas land
                    // back through the bridge's ai:event handler and update
                    // the tile body live.
                    diag!("[overlay-host] F9 pressed — live ask streaming");
                    fire_f9_ask(
                        &hp_bridge,
                        &hp_events,
                        &hp_cfg,
                        &hp_rt,
                        &hp_rt_handle,
                        &hp_tiles,
                        &hp_weak_overlay,
                        AskRoute::Text,
                        None,
                    );
                } else if event.id == sf9_id {
                    // V0.8.0 (Поток D) — Shift+F9 escalates ONE ask to the smart
                    // cloud model (deeper reasoning), without flipping the
                    // persistent provider. Egress is intentional + visible (the
                    // tile shows a 🧠 cloud badge).
                    diag!("[overlay-host] Shift+F9 — one-shot CLOUD escalation");
                    fire_f9_ask(
                        &hp_bridge,
                        &hp_events,
                        &hp_cfg,
                        &hp_rt,
                        &hp_rt_handle,
                        &hp_tiles,
                        &hp_weak_overlay,
                        AskRoute::Cloud,
                        None,
                    );
                } else if event.id == f8_id {
                    // V3 — F8 screenshot → Lightshot region select → vision (describe).
                    diag!("[overlay-host] F8 pressed — capture overlay");
                    fire_f8_vision_capture(
                        &hp_bridge,
                        &hp_events,
                        &hp_cfg,
                        &hp_rt,
                        &hp_rt_handle,
                        &hp_tiles,
                        &hp_weak_overlay,
                        &hp_capture_overlay,
                        // Plain F8: describe, OR test-practice if the Settings
                        // toggle is on (Shift+F8 below always = translate).
                        if hp_cfg.read().vision_test_practice {
                            overlay_backend::vision::VisionMode::TestPractice
                        } else {
                            overlay_backend::vision::VisionMode::Describe
                        },
                    );
                } else if event.id == sf8_id {
                    // Feature #3 — Shift+F8: same region capture, TRANSLATE mode.
                    diag!("[overlay-host] Shift+F8 pressed — translate capture");
                    fire_f8_vision_capture(
                        &hp_bridge,
                        &hp_events,
                        &hp_cfg,
                        &hp_rt,
                        &hp_rt_handle,
                        &hp_tiles,
                        &hp_weak_overlay,
                        &hp_capture_overlay,
                        overlay_backend::vision::VisionMode::Translate,
                    );
                } else if event.id == cf8_id {
                    // Read-aloud feature — Ctrl+F8: same region capture, OCR mode
                    // (verbatim transcription of the selected text → later TTS).
                    diag!("[overlay-host] Ctrl+F8 pressed — OCR / read-aloud capture");
                    fire_f8_vision_capture(
                        &hp_bridge,
                        &hp_events,
                        &hp_cfg,
                        &hp_rt,
                        &hp_rt_handle,
                        &hp_tiles,
                        &hp_weak_overlay,
                        &hp_capture_overlay,
                        overlay_backend::vision::VisionMode::Ocr,
                    );
                } else if event.id == sa1_id {
                    // Shift+Alt+1 — read the SELECTED text: copy the foreground
                    // selection, then read the clipboard aloud (zero OCR artifacts).
                    diag!("[overlay-host] Shift+Alt+1 — read selection (clipboard)");
                    let saved = slint_replay::win32::clipboard_read_text();
                    let bridge_sa1 = hp_bridge.clone();
                    let events_sa1 = hp_events.clone();
                    let cfg_sa1 = hp_cfg.clone();
                    let slint_rt_sa1 = hp_rt.clone();
                    let rt_sa1 = hp_rt_handle.clone();
                    let tiles_sa1 = hp_tiles.clone();
                    let overlay_sa1 = hp_weak_overlay.clone();
                    let is_ru = hp_cfg.read().ui_is_ru();
                    let title = if is_ru {
                        "Выделенный текст"
                    } else {
                        "Selected text"
                    }
                    .to_string();
                    let saved = Rc::new(saved);
                    let copy_selection = Rc::new(move || {
                        #[cfg(not(target_os = "linux"))]
                        slint_replay::win32::clipboard_clear();
                        #[cfg(not(target_os = "linux"))]
                        if !slint_replay::win32::send_ctrl_c() {
                            restore_text_clipboard(saved.as_ref());
                            #[cfg(target_os = "macos")]
                            let copy_failure = if is_ru {
                                "Для копирования выделенного текста нужен доступ «Универсальный доступ» в macOS."
                            } else {
                                "Accessibility permission is required to copy selected text on macOS."
                            };
                            #[cfg(not(target_os = "macos"))]
                            let copy_failure = if is_ru {
                                "Не удалось скопировать выделенный текст."
                            } else {
                                "Could not copy the selected text."
                            };
                            let _ = events_sa1.spawn_tile_full(
                                TileSpec {
                                    question: title.clone(),
                                    answer: copy_failure.into(),
                                    source: "read_aloud_error".into(),
                                    is_translation: false,
                                    highlights: vec![],
                                    summary_session: None,
                                },
                                MonitorHint::Auto,
                                false,
                                TileKind::Error,
                            );
                            return;
                        }
                        let saved = saved.clone();
                        let bridge_sa1 = bridge_sa1.clone();
                        let events_sa1 = events_sa1.clone();
                        let cfg_sa1 = cfg_sa1.clone();
                        let slint_rt_sa1 = slint_rt_sa1.clone();
                        let rt_sa1 = rt_sa1.clone();
                        let tiles_sa1 = tiles_sa1.clone();
                        let overlay_sa1 = overlay_sa1.clone();
                        let title = title.clone();
                        // Ctrl+C is async — the foreground app writes the clipboard
                        // on its own message loop; read after a short second delay.
                        Timer::single_shot(std::time::Duration::from_millis(140), move || {
                            #[cfg(not(target_os = "linux"))]
                            let copied = slint_replay::win32::clipboard_read_text();
                            #[cfg(target_os = "linux")]
                            let copied = slint_replay::native::clipboard::read_primary();
                            diag!(
                                "[overlay-host] sa1: copied {} chars from selection",
                                copied.as_ref().map(|s| s.chars().count()).unwrap_or(0)
                            );
                            #[cfg(not(target_os = "linux"))]
                            restore_text_clipboard(saved.as_ref());
                            #[cfg(target_os = "linux")]
                            let _ = saved;
                            if let Some(text) = copied.filter(|text| !text.trim().is_empty()) {
                                // Spawn a visible tile showing the text + 🔊/⏯/📋/✕,
                                // which auto-starts the read-aloud.
                                spawn_text_tile(
                                    &text,
                                    &title,
                                    "Shift+Alt+1",
                                    &bridge_sa1,
                                    (&events_sa1, &cfg_sa1, &slint_rt_sa1, &rt_sa1),
                                    &tiles_sa1,
                                    &overlay_sa1,
                                );
                            } else {
                                // The key must visibly react: say that nothing was
                                // selected instead of doing nothing.
                                let nothing_selected = if is_ru {
                                    "Нет выделенного текста. Выделите текст в любом окне и нажмите Shift+Alt+1."
                                } else {
                                    "No text is selected. Select text in any window and press Shift+Alt+1."
                                };
                                let _ = events_sa1.spawn_tile_full(
                                    TileSpec {
                                        question: title.clone(),
                                        answer: nothing_selected.into(),
                                        source: "read_aloud_error".into(),
                                        is_translation: false,
                                        highlights: vec![],
                                        summary_session: None,
                                    },
                                    MonitorHint::Auto,
                                    false,
                                    TileKind::Error,
                                );
                            }
                        });
                    });
                    // Poll the actual key state instead of guessing a fixed
                    // release delay. At 25 ms x 40 this remains bounded.
                    after_read_aloud_hotkey_release(40, copy_selection);
                } else if event.id == sa2_id {
                    // Shift+Alt+2 — OCR a screen region and read it using the
                    // platform-local engine (Tesseract / Apple Vision).
                    diag!("[overlay-host] Shift+Alt+2 — OCR region + read");
                    fire_f8_vision_capture(
                        &hp_bridge,
                        &hp_events,
                        &hp_cfg,
                        &hp_rt,
                        &hp_rt_handle,
                        &hp_tiles,
                        &hp_weak_overlay,
                        &hp_capture_overlay,
                        overlay_backend::vision::VisionMode::Ocr,
                    );
                } else if event.id == sa3_id {
                    // Shift+Alt+3 — pause / resume the current read-aloud (shares
                    // the latch with the tile's ⏯, and syncs that tile's icon).
                    diag!("[overlay-host] Shift+Alt+3 — pause/resume read-aloud");
                    let paused = toggle_pause();
                    let target = current_speaking_convo();
                    if target >= 0 {
                        for t in hp_tiles.borrow().iter() {
                            if t.get_convo_id() == target {
                                t.set_speak_paused(paused);
                            }
                        }
                    }
                }
            }
        },
    );

    // ===== Phase E6 v42 — push-to-record (hold mic/sys → STT → AI tile) =====
    //
    // Hold a record button → a std::thread runs audio::record_source_until_
    // stop with a shared stop flag (one PTT at a time). Release flips the
    // flag; the thread finishes and ships the PCM through ptt_pcm_tx. A
    // UI-thread Timer drains it (TileWindow isn't Send — same constraint as
    // the spawn channel) and calls fire_ptt_ask, which transcribes via Groq
    // then streams the AI answer into a tile (same path as F9).
    struct PttRec {
        is_mic: bool,
        stop: Arc<AtomicBool>,
    }
    let ptt_state: Rc<RefCell<Option<PttRec>>> = Rc::new(RefCell::new(None));
    let (ptt_pcm_tx, mut ptt_pcm_rx) = tokio_mpsc::unbounded_channel::<(
        audio::AudioSource,
        Arc<AtomicBool>,
        anyhow::Result<Vec<i16>>,
    )>();
    // V5 — voice follow-up channel: a tile 🎤 ships (convo_id, route, text)
    // here once recorded + transcribed; the drain below routes it to the tile.
    let (vfu_tx, mut vfu_rx) = tokio_mpsc::unbounded_channel::<VoiceFollowupResult>();
    let _ = VFU_TX.set(vfu_tx);

    {
        let ptt_state = ptt_state.clone();
        let weak = overlay.as_weak();
        let cfg_p = cfg.clone();
        let tx = ptt_pcm_tx.clone();
        let state_busy = state.clone();
        overlay.on_ptt_mic_pressed(move || {
            if ptt_state.borrow().is_some() {
                return; // one PTT at a time
            }
            // M2 — single-mic guard (shared with voice follow-up + dictation).
            let Some(mic_guard) = try_acquire_mic() else {
                // Suflyor E1 — mic held by a tile voice follow-up / dictation.
                // Used to return SILENTLY; now flash the same generic notice
                // the sibling mic consumers show (no device names) on the bar's
                // status pill, reverting after STATUS_REVERT_SECS exactly like
                // the sys-probe result does.
                if let Some(o) = weak.upgrade() {
                    o.set_status_text(SharedString::from(mic_busy_status(cfg_p.read().ui_is_ru())));
                    o.set_status_tone(crate::ui::StatusTone::Warning);
                }
                let weak_revert = weak.clone();
                let state_revert = state_busy.clone();
                slint::Timer::single_shot(Duration::from_secs(STATUS_REVERT_SECS), move || {
                    if let Some(o) = weak_revert.upgrade() {
                        refresh_status(
                            &o,
                            get_mic_active(&state_revert),
                            get_sys_active(&state_revert),
                        );
                    }
                });
                return;
            };
            let stop = Arc::new(AtomicBool::new(false));
            *ptt_state.borrow_mut() = Some(PttRec {
                is_mic: true,
                stop: stop.clone(),
            });
            if let Some(o) = weak.upgrade() {
                o.set_mic_recording(true);
            }
            let (mic_dev, sys_dev) = {
                let c = cfg_p.read();
                (c.mic_capture_device(), c.system_audio_device.clone())
            };
            let tx = tx.clone();
            let id = stop.clone();
            spawn_ptt_watchdog(stop.clone());
            std::thread::spawn(move || {
                let pcm = audio::record_source_until_stop(
                    audio::AudioSource::Mic,
                    mic_dev,
                    sys_dev,
                    stop,
                );
                drop(mic_guard); // M2 — free the mic before transcription (RAII: also released on a record-thread panic)
                let _ = tx.send((audio::AudioSource::Mic, id, pcm));
            });
            eprintln!("[overlay-host] PTT mic — recording (hold)…");
        });
    }
    {
        let ptt_state = ptt_state.clone();
        let weak = overlay.as_weak();
        overlay.on_ptt_mic_released(move || {
            let mut slot = ptt_state.borrow_mut();
            if let Some(rec) = slot.as_ref() {
                if rec.is_mic {
                    rec.stop.store(true, Ordering::Release);
                    *slot = None;
                }
            }
            drop(slot);
            if let Some(o) = weak.upgrade() {
                o.set_mic_recording(false);
            }
        });
    }
    {
        let ptt_state = ptt_state.clone();
        let weak = overlay.as_weak();
        let cfg_p = cfg.clone();
        let tx = ptt_pcm_tx.clone();
        let slint_rt_p = slint_rt.clone();
        overlay.on_ptt_sys_pressed(move || {
            if ptt_state.borrow().is_some() {
                return;
            }
            let session_active = slint_replay::runtime_state::lock(&slint_rt_p)
                .capture
                .is_some();
            let use_session_stream =
                session_active && slint_session::begin_system_audio_collector(&slint_rt_p);
            let aux_guard = if session_active {
                None
            } else {
                slint_session::try_acquire_system_audio_aux()
            };
            if (session_active && !use_session_stream) || (!session_active && aux_guard.is_none()) {
                eprintln!("[overlay-host] PTT sys unavailable — system capture is busy");
                return;
            }

            let stop = Arc::new(AtomicBool::new(false));
            *ptt_state.borrow_mut() = Some(PttRec {
                is_mic: false,
                stop: stop.clone(),
            });
            if let Some(o) = weak.upgrade() {
                o.set_sys_recording(true);
            }
            let (mic_dev, sys_dev) = {
                let c = cfg_p.read();
                (c.mic_device.clone(), c.system_capture_device())
            };
            let tx = tx.clone();
            let id = stop.clone();
            let slint_rt_for_record = slint_rt_p.clone();
            spawn_ptt_watchdog(stop.clone());
            std::thread::spawn(move || {
                let _aux_guard = aux_guard;
                let pcm = if use_session_stream {
                    while !stop.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    slint_session::finish_system_audio_collector(&slint_rt_for_record)
                        .unwrap_or_default()
                } else {
                    audio::record_source_until_stop(
                        audio::AudioSource::System,
                        mic_dev,
                        sys_dev,
                        stop,
                    )
                    .unwrap_or_else(|e| {
                        eprintln!("[overlay-host] PTT sys record failed: {e:#}");
                        Vec::new()
                    })
                };
                let _ = tx.send((audio::AudioSource::System, id, Ok(pcm)));
            });
            eprintln!(
                "[overlay-host] PTT sys — recording (hold, session_stream={use_session_stream})…"
            );
        });
    }
    {
        let ptt_state = ptt_state.clone();
        let weak = overlay.as_weak();
        overlay.on_ptt_sys_released(move || {
            let mut slot = ptt_state.borrow_mut();
            if let Some(rec) = slot.as_ref() {
                if !rec.is_mic {
                    rec.stop.store(true, Ordering::Release);
                    *slot = None;
                }
            }
            drop(slot);
            if let Some(o) = weak.upgrade() {
                o.set_sys_recording(false);
            }
        });
    }
    // UI-thread drain: transcribe + ask for each finished recording.
    let ptt_timer = Timer::default();
    {
        let bridge_p = bridge.clone();
        let events_p = events.clone();
        let cfg_p = cfg.clone();
        let rt_p = slint_rt.clone();
        let rth_p = rt_handle.clone();
        let tiles_p = tiles.clone();
        let ptt_state_t = ptt_state.clone();
        let state_p = state.clone();
        let weak = overlay.as_weak();
        ptt_timer.start(TimerMode::Repeated, Duration::from_millis(120), move || {
            while let Ok((source, rec_id, recording)) = ptt_pcm_rx.try_recv() {
                // Self-heal: if this finished recording is still the active
                // slot (e.g. a pointer-up was lost mid-hold and the 30 s
                // watchdog stopped it), clear the guard so PTT isn't
                // permanently blocked. ptr_eq matches THIS recording only —
                // a newer hold's slot is left intact.
                let newer_recording = {
                    let mut slot = ptt_state_t.borrow_mut();
                    if slot.as_ref().is_some_and(|r| Arc::ptr_eq(&r.stop, &rec_id)) {
                        *slot = None;
                    }
                    slot.is_some()
                };
                if !newer_recording {
                    if let Some(o) = weak.upgrade() {
                        o.set_mic_recording(false);
                        o.set_sys_recording(false);
                    }
                }
                let pcm = match recording {
                    Ok(pcm) => pcm,
                    Err(error) => {
                        eprintln!("[overlay-host] PTT mic record failed: {error:#}");
                        if !newer_recording {
                            let ru = cfg_p.read().ui_is_ru();
                            if let (Some(o), Some(message)) =
                                (weak.upgrade(), diagnostics::mic_record_error(&error, ru))
                            {
                                o.set_status_text(SharedString::from(message));
                                o.set_status_tone(crate::ui::StatusTone::Warning);
                                let weak_revert = weak.clone();
                                let state_revert = state_p.clone();
                                slint::Timer::single_shot(
                                    Duration::from_secs(STATUS_REVERT_SECS),
                                    move || {
                                        if let Some(o) = weak_revert.upgrade() {
                                            if o.get_status_text().as_str() == message {
                                                refresh_status(
                                                    &o,
                                                    get_mic_active(&state_revert),
                                                    get_sys_active(&state_revert),
                                                );
                                            }
                                        }
                                    },
                                );
                            }
                        }
                        continue;
                    }
                };
                if pcm.is_empty() {
                    continue; // record error or empty hold — nothing to ask
                }
                fire_ptt_ask(
                    (source, pcm),
                    &bridge_p,
                    &events_p,
                    &cfg_p,
                    &rt_p,
                    &rth_p,
                    &tiles_p,
                    &weak,
                );
            }
        });
    }

    // V5 — voice follow-up drain (sibling to the PTT drain): a tile's 🎤
    // recorded + transcribed a question off-thread; route it into THAT tile's
    // conversation by convo_id (text endpoint for F9/PTT tiles, vision for F8).
    let vfu_timer = Timer::default();
    {
        let bridge_v = bridge.clone();
        let events_v = events.clone();
        let cfg_v = cfg.clone();
        let rt_v = slint_rt.clone();
        let rth_v = rt_handle.clone();
        let tiles_v = tiles.clone();
        vfu_timer.start(TimerMode::Repeated, Duration::from_millis(120), move || {
            while let Ok((convo_id, route, stop, result)) = vfu_rx.try_recv() {
                stop.store(true, Ordering::Release);
                let weak = tiles_v
                    .borrow()
                    .iter()
                    .find(|t| t.get_convo_id() == convo_id)
                    .map(|t| t.as_weak());
                let Some(weak) = weak else {
                    continue; // tile already closed — drop the result
                };
                let text = match result {
                    Ok(text) => text,
                    Err(message) => {
                        if let Some(t) = weak.upgrade() {
                            t.set_voice_recording(false);
                            t.set_followup_busy(false);
                            t.set_source_label(SharedString::from(message));
                        }
                        continue;
                    }
                };
                if text.trim().is_empty() {
                    if let Some(t) = weak.upgrade() {
                        t.set_voice_recording(false);
                        t.set_followup_busy(false);
                        t.set_source_label(SharedString::from("STT · ничего не распознано"));
                    }
                    continue;
                }
                if let Some(t) = weak.upgrade() {
                    t.set_voice_recording(false);
                    t.set_followup_busy(false);
                }
                fire_followup_ask(
                    (convo_id, text),
                    weak,
                    &bridge_v,
                    &events_v,
                    &cfg_v,
                    &rt_v,
                    &rth_v,
                    route,
                );
            }
        });
    }

    // ===== Stealth toggle on overlay bar =====
    {
        let s = state.clone();
        let weak = overlay.as_weak();
        // Phase 1 (§5.1) — ONE registry clone replaces the seven hand-written
        // per-window clones + loops below. `registry.apply_stealth(on)` now
        // covers tiles / palette / text_ask / wizard / Settings AND (the FIX #6
        // windows) 🆘 help + the crash-recovery-offer, so none can be forgotten.
        let registry_stealth = registry.clone();
        let cfg_stealth = cfg.clone();
        overlay.on_stealth_toggle_clicked(move || {
            let new_stealth = {
                let mut st = match s.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                st.stealth = !st.stealth;
                st.stealth
            };
            eprintln!("[overlay-host] stealth -> {new_stealth}");
            // #111 — source-of-truth so windows created later (palette /
            // Settings / freshly-spawned tiles) inherit stealth on realize.
            set_global_stealth(new_stealth);
            // #E10.2 — persist so stealth survives a restart.
            {
                let mut c = cfg_stealth.write();
                c.stealth_enabled = new_stealth;
                // Security-relevant: a silent save-fail means next launch starts
                // with stealth OFF → the bar is visible to screen capture with no
                // log line to explain it. Log so the failure is diagnosable (Q4).
                if let Err(e) = config::save(&c) {
                    eprintln!("[overlay-host] stealth save failed (will not persist across restart): {e:#}");
                }
            }
            // Apply to the bar through the ONE shared path (I1): WDA apply +
            // readback decide the EFFECTIVE state, and the 🎯 chip + status pill
            // follow the readback — never the intent alone. On a forced/real
            // failure the chip stays dark + the pill reads "stealth unavailable"
            // while the config intent above is preserved for the next retry.
            if let Some(o) = weak.upgrade() {
                apply_bar_stealth(&o, &s, new_stealth);
            }
            // Every other open window through the single registry path.
            registry_stealth.apply_stealth(new_stealth);
        });
    }

    // ===== Close all tiles (#110) =====
    // User: "не хватает кнопки закрыть все тайлы когда их много". Bulk-close
    // every open tile window in one click. Resets the spawn counter to 0,
    // which also hides the bar's "close all" chip again (it's gated on
    // tiles-spawned > 0).
    {
        let tiles_ref = tiles.clone();
        let s = state.clone();
        let weak = overlay.as_weak();
        // FIX #8 — prune each closed tile's conversation too (no-op for the
        // non-conversational ones), so bulk-close doesn't orphan ConvoState.
        let bridge_for_close_all = bridge.clone();
        // Phase 1 (§5.1) — refresh the bar's open-tile chip through the registry.
        let registry_close_all = registry.clone();
        overlay.on_close_all_tiles_clicked(move || {
            // Abort every tile's in-flight AI request so bulk-close frees the
            // GPU instead of leaving the model generating for closed tiles.
            abort_all_tile_streams();
            bridge_for_close_all.cancel_pending_tiles();
            AUTO_STREAM_TILES.with(|m| m.borrow_mut().clear());
            AUTO_STREAM_EARLY.with(|m| m.borrow_mut().clear());
            // Reset cascade placement — close-all clears the screen, so the next
            // tile must restart from the top-right cluster. This bulk path calls
            // refresh_tiles_chip (NOT refresh_open_tiles), so it would otherwise
            // miss the n==0 reset and keep marching left — the user's exact repro.
            TILE_SLOT_COUNTER.store(0, std::sync::atomic::Ordering::Relaxed);
            let n = {
                let mut v = tiles_ref.borrow_mut();
                let count = v.len();
                for t in v.iter() {
                    bridge_for_close_all.cancel_tile_request(t);
                    bridge_for_close_all.drop_conversation(t.get_convo_id());
                    let _ = t.hide();
                    slint_replay::win32::force_hide(t.window());
                }
                v.clear();
                count
            };
            if let Some(hidden) = LAST_CLOSED_READ_TILE.with(|slot| slot.borrow_mut().take()) {
                bridge_for_close_all.drop_conversation(hidden.get_convo_id());
            }
            eprintln!("[overlay-host] close-all-tiles: closed {n} tile(s)");
            if let Ok(mut st) = s.lock() {
                st.tiles_spawned = 0;
            }
            if let Some(o) = weak.upgrade() {
                o.set_tiles_spawned(0);
                o.set_can_restore_tile(false);
                // #B1 — vec was just cleared; sync the live open-tile count to 0.
                registry_close_all.refresh_tiles_chip(&o);
            }
        });
    }

    // A single-click undo for the read-aloud tile's close button. The same
    // component and conversation are restored; no AI/TTS request is repeated.
    {
        let tiles_ref = tiles.clone();
        let weak = overlay.as_weak();
        overlay.on_restore_tile_clicked(move || {
            let restored = LAST_CLOSED_READ_TILE.with(|slot| slot.borrow_mut().take());
            if let Some(tile) = restored {
                open_tile_request(tile.get_tile_id());
                present_tile_window(&tile);
                apply_tile_hwnd_with_monitor(&tile);
                tiles_ref.borrow_mut().push(tile);
                refresh_open_tiles(&weak, &tiles_ref);
            }
            if let Some(o) = weak.upgrade() {
                o.set_can_restore_tile(false);
            }
        });
    }

    // ===== 📷 capture chip — same flow as the F8 hotkey (screenshot → vision) =====
    {
        let bridge_c = bridge.clone();
        let events_c = events.clone();
        let cfg_c = cfg.clone();
        let slint_rt_c = slint_rt.clone();
        let rt_c = rt_handle.clone();
        let tiles_c = tiles.clone();
        let weak_c = overlay.as_weak();
        let cap_c = capture_overlay.clone();
        overlay.on_capture_clicked(move || {
            diag!("[overlay-host] 📷 capture chip — screenshot → vision");
            fire_f8_vision_capture(
                &bridge_c,
                &events_c,
                &cfg_c,
                &slint_rt_c,
                &rt_c,
                &tiles_c,
                &weak_c,
                &cap_c,
                // 📷 chip mirrors plain F8 (describe / test-practice per Settings).
                if cfg_c.read().vision_test_practice {
                    overlay_backend::vision::VisionMode::TestPractice
                } else {
                    overlay_backend::vision::VisionMode::Describe
                },
            );
        });
    }

    // ===== "Написать" — typed-question input window (V0.8.3) =====
    {
        let slot = text_ask.clone();
        let bridge_c = bridge.clone();
        let events_c = events.clone();
        let cfg_c = cfg.clone();
        let slint_rt_c = slint_rt.clone();
        let rt = rt_handle.clone();
        let tiles_c = tiles.clone();
        let weak_ov = overlay.as_weak();
        overlay.on_text_ask_clicked(move || {
            open_text_ask(
                &slot,
                &bridge_c,
                &events_c,
                &cfg_c,
                &slint_rt_c,
                &rt,
                &tiles_c,
                &weak_ov,
            );
        });
    }

    // ===== Spawn tile (Phase C: real AI ask via overlay_backend::ai) =====
    {
        let s = state.clone();
        let t = tiles.clone();
        let weak = overlay.as_weak();
        let cfg_ref = cfg.clone();
        let rt = rt_handle.clone();
        let slint_rt_c = slint_rt.clone();
        let bridge_c = bridge.clone();
        let events_c = events.clone();
        overlay.on_spawn_tile_clicked(move || {
            if AskRoute::Text.fast_answers(&cfg_ref.read())
                && !slint_replay::runtime_state::lock(&slint_rt_c).transcript.is_empty()
            {
                fire_f9_ask(
                    &bridge_c, &events_c, &cfg_ref, &slint_rt_c, &rt,
                    &t, &weak, AskRoute::Text, None,
                );
                return;
            }
            let Some(overlay) = weak.upgrade() else {
                return;
            };
            let seq = {
                let mut st = match s.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                st.tiles_spawned += 1;
                st.tiles_spawned
            };
            overlay.set_tiles_spawned(seq as i32);
            let display_seq = TILE_DISPLAY_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
            // Synchronous id — the abort-registry key (the HWND isn't realized
            // yet at this point, so keying on it lost the registration).
            let tile_id = next_tile_id();

            let tile = match TileWindow::new() {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("[overlay-host] TileWindow::new failed: {e}");
                    return;
                }
            };

            // "+ тайл" — real AI ask about the recent transcript. The tile is
            // shown IMMEDIATELY (below) with a plain-text placeholder, then
            // filled when the resolved AI endpoint answers — so the button
            // always gives instant feedback even if the model is slow/down.
            // User: "+ тайл не прожимается".
            let (is_ru, deep_locked) = {
                let c = cfg_ref.read();
                (
                    c.ui_language == "ru",
                    c.deep_lock && overlay_backend::deep_lock::cfg_is_managed_local(&c),
                )
            };
            let recent_tx = {
                let st = slint_replay::runtime_state::lock(&slint_rt_c);
                select_recent_labeled(&st.transcript, 8).join("\n")
            };
            let has_tx = !recent_tx.trim().is_empty();
            let question = if has_tx {
                format!("Ты — ассистент на встрече/интервью. Последние реплики:\n{recent_tx}\n\nДай ПОЛЕЗНЫЙ ответ по последней реплике: если это вопрос — ответь по делу; если это утверждение, тема или новость — кратко объясни суть и дай релевантный комментарий или факты. НЕ проси уточнить и НЕ переспрашивай — всегда отвечай содержательно на основе контекста.")
            } else {
                String::new()
            };
            // The visible number is owned by the tile UI ALONE (tile.slint
            // prepends #<sequence>); the title carries none — the old
            // "Вопрос по встрече #3" rendered doubled: "#3  Вопрос по встрече #3".
            let heading = manual_tile_heading(has_tx, is_ru);
            tile.set_sequence(display_seq as i32);
            tile.set_tile_id(tile_id);
            tile.set_tile_title(SharedString::from(heading));
            tile.set_source_label(SharedString::from(tile_text::asking_label(is_ru)));
            tile.set_plain_notice(false);
            wire_tile_drag(&tile);

            // Initial body — shown instantly: the AI-in-flight hint, or a
            // plain, ACTIONABLE empty-state hint when there's nothing to ask
            // yet. No hourglass glyph — rare Unicode renders as a tofu square
            // on the skia font fallback (project no-tofu rule).
            let placeholder_text = SharedString::from(manual_tile_placeholder(
                deep_locked,
                has_tx,
                is_ru,
            ));
            let placeholder = vec![MarkdownBlock {
                kind: markdown::kind::PARAGRAPH,
                text: placeholder_text.clone(),
                display_text: placeholder_text,
                lang: SharedString::from(""),
                marked: false,
            }];
            tile.set_blocks(ModelRc::new(VecModel::from(placeholder)));

            let weak_tile = tile.as_weak();
            let vec_for_close = t.clone();
            let weak_overlay_close = weak.clone();
            let bridge_for_close = bridge_c.clone();
            tile.on_close_clicked(move || {
                eprintln!("[overlay-host] tile (spawn-poll) close_clicked fired");
                if let Some(tw) = weak_tile.upgrade() {
                    let sequence = tw.get_sequence();
                    let _ = tw.hide();
                    slint_replay::win32::force_hide(tw.window());
                    // Request ownership is independent of native surface lifetime.
                    abort_tile_stream(tile_id);
                    bridge_for_close.drop_conversation(tw.get_convo_id());
                    vec_for_close.borrow_mut().retain(|item| item.get_sequence() != sequence);
                    refresh_open_tiles(&weak_overlay_close, &vec_for_close);
                }
            });
            let weak_pin = tile.as_weak();
            tile.on_pin_clicked(move || {
                if let Some(tw) = weak_pin.upgrade() {
                    let new = !tw.get_pinned();
                    tw.set_pinned(new);
                    eprintln!("[overlay-host] tile (spawn-poll) pin -> {new}");
                }
            });
            let weak_max = tile.as_weak();
            tile.on_maximize_clicked(move || {
                if let Some(tw) = weak_max.upgrade() {
                    let Ok(hwnd) = grab_hwnd(tw.window()) else { return };
                    toggle_tile_maximize(hwnd, &tw);
                }
            });

            present_tile_window(&tile);
            apply_tile_hwnd_with_monitor(&tile);

            // Capture a Weak handle the tokio task can post back to
            // the UI thread via slint::invoke_from_event_loop.
            let weak_for_ai = tile.as_weak();
            t.borrow_mut().push(tile);
            refresh_open_tiles(&weak, &t);

            // An explicit managed-local deep lock takes precedence over all
            // transcript/config preconditions; the placeholder already says
            // that the local AI is unloaded. Empty transcript keeps its prior
            // hint for cloud and external providers.
            if deep_locked || !has_tx {
                if let Some(t) = weak_for_ai.upgrade() {
                    t.set_source_label(SharedString::from(""));
                }
                return;
            }
            // Resolve the ACTIVE endpoint (local vs cloud) — the old code used
            // the cloud fields unconditionally, which silently failed for a
            // local-provider user (the cloud bridge wasn't even running).
            let ep = cfg_ref.read().ai_endpoint(false);
            let requires_bearer = ep.requires_bearer();
            let (base_url, bearer, model) =
                (ep.base_url.clone(), ep.bearer.clone(), ep.model.clone());
            // Cloud and the remote P100 subscription need a bearer; a LOCAL
            // server (llama.cpp / Ollama) usually doesn't — so an empty LOCAL
            // bearer must NOT block the ask. This is why "+ tile" wrongly said
            // "AI не настроен" for a working local model.
            if (!matches!(ep.protocol, ai::AiProtocol::CodexSubscription)
                && base_url.is_empty())
                || (requires_bearer && bearer.is_empty())
                || model.is_empty()
            {
                if let Some(t) = weak_for_ai.upgrade() {
                    let blocks: Vec<MarkdownBlock> = markdown::parse(manual_tile_not_configured(is_ru))
                    .into_iter()
                    .map(|b| MarkdownBlock {
                        kind: b.kind,
                        text: SharedString::from(b.text),
                        display_text: SharedString::from(b.display_text),
                        lang: SharedString::from(b.lang),
                        marked: false,
                    })
                    .collect();
                    t.set_blocks(ModelRc::new(VecModel::from(blocks)));
                    t.set_source_label(SharedString::from(if is_ru {
                        "ai · не настроен"
                    } else {
                        "ai · not configured"
                    }));
                }
                return;
            }

            if let Some(tile) = weak_for_ai.upgrade() {
                let weak_followup = weak_for_ai.clone();
                let bridge_followup = bridge_c.clone();
                let events_followup = events_c.clone();
                let cfg_followup = cfg_ref.clone();
                let runtime_followup = slint_rt_c.clone();
                let handle_followup = rt.clone();
                tile.on_followup_submitted(move |question| {
                    if let Some(tile) = weak_followup.upgrade() {
                        fire_followup_ask(
                            (tile.get_convo_id(), question.to_string()),
                            weak_followup.clone(),
                            &bridge_followup,
                            &events_followup,
                            &cfg_followup,
                            &runtime_followup,
                            &handle_followup,
                            AskRoute::Text,
                        );
                    }
                });
            }
            let bridge_for_answer = bridge_c.clone();
            let cfg_for_voice = cfg_ref.clone();
            let heading_for_task = heading;
            let slint_rt_cost = slint_rt_c.clone();
            #[cfg(all(any(windows, target_os = "macos"), not(feature = "remote-ui")))]
            if let Some(tile) = weak_for_ai.upgrade() {
                tile.set_followup_busy(true);
            }
            let tile_spawn_handle = rt.spawn(async move {
                let mut messages = vec![ai::ChatMessage {
                    role: "user".to_string(),
                    content: ai::MessageContent::Text(question),
                }];
                let result = ai::complete_with_usage_endpoint(
                    &ep,
                    messages.clone(),
                    AskRoute::Text.max_tokens(),
                )
                .await;

                // Post result back to UI thread.
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(tile) = weak_for_ai.upgrade() else {
                        return;
                    };
                    if !tile_request_open(tile_id) {
                        return;
                    }
                    #[cfg(all(any(windows, target_os = "macos"), not(feature = "remote-ui")))]
                    tile.set_followup_busy(false);
                    match result {
                        Ok((response, usage)) => {
                            // Local, Codex and the owner's remote P100
                            // subscription are free (the endpoint method owns
                            // the rule; billed cloud keeps the existing price).
                            let cost_micro = ep.billed_microcents(usage.input, usage.output);
                            let cost_usd = ai::microcents_to_usd(cost_micro);
                            let md = format!("# {heading_for_task}\n\n{response}\n");
                            if !response.trim().is_empty() {
                                messages.push(ai::ChatMessage {
                                    role: "assistant".into(),
                                    content: ai::MessageContent::Text(response),
                                });
                                let convo_id = CONVO_SEQ.fetch_add(1, Ordering::Relaxed) as i32;
                                bridge_for_answer.store_conversation(
                                    convo_id,
                                    ConvoState::new(messages, md.clone()),
                                );
                                wire_voice_followup(
                                    &tile,
                                    convo_id,
                                    live_route(AskRoute::Text),
                                    &cfg_for_voice,
                                );
                                tile.set_convo_id(convo_id);
                                sync_live_tile_registry(&slint_rt_cost, &bridge_for_answer);
                            }
                            let blocks: Vec<MarkdownBlock> = markdown::parse(&md)
                                .into_iter()
                                .map(|b| MarkdownBlock {
                                    kind: b.kind,
                                    text: SharedString::from(b.text),
                                    display_text: SharedString::from(b.display_text),
                                    lang: SharedString::from(b.lang),
                                    marked: false,
                                })
                                .collect();
                            tile.set_blocks(ModelRc::new(VecModel::from(blocks)));
                            let label = if usage.tok_per_sec > 0.0 {
                                format!(
                                    "ai · {} · ${:.4} · {:.0} tok/s",
                                    model, cost_usd, usage.tok_per_sec
                                )
                            } else {
                                format!("ai · {} · ${:.4}", model, cost_usd)
                            };
                            let label =
                                tile_text::completion_label(label, &usage.finish_reason, is_ru);
                            tile.set_source_label(SharedString::from(label));
                            // Bill the session like F6/F9 so the cost cap can see
                            // "+ tile" spend. This was a silent hole: cloud
                            // "+ tile" clicks never accumulated into the session
                            // meter, so max_session_cost_usd never tripped. (The
                            // bar's $ label was removed in the Glacier redesign;
                            // the accumulation stays — the cost cap still reads it.)
                            {
                                let mut st =
                                    slint_replay::runtime_state::lock(&slint_rt_cost);
                                st.session_cost_microcents =
                                    st.session_cost_microcents.saturating_add(cost_micro);
                            }
                        }
                        Err(e) => {
                            // Privacy: classify the error rather than dump
                            // the full chain — reqwest errors typically
                            // include the full base_url (LAN IP) which
                            // would leak into screenshots saved under
                            // target/visual/. Caught by review-agent
                            // 2026-05-27. A deep-locked managed server gets
                            // the specific localized notice.
                            let chain = format!("{e:#}");
                            let category = if overlay_backend::deep_lock::is_blocked_error(&chain)
                            {
                                overlay_backend::deep_lock::blocked_notice(is_ru)
                            } else {
                                slint_replay::app_state::ai_error_text(
                                    classify_ai_error(&chain),
                                    is_ru,
                                )
                            };
                            let md = if let Some(rate_limit) = e.downcast_ref::<overlay_backend::RateLimit>() {
                                let reason = slint_replay::app_state::ai_rate_limit_text(*rate_limit, is_ru);
                                format!("# {heading_for_task}\n\n{reason}")
                            } else {
                                manual_tile_failure(heading_for_task, category, is_ru)
                            };
                            let blocks: Vec<MarkdownBlock> = markdown::parse(&md)
                                .into_iter()
                                .map(|b| MarkdownBlock {
                                    kind: b.kind,
                                    text: SharedString::from(b.text),
                                    display_text: SharedString::from(b.display_text),
                                    lang: SharedString::from(b.lang),
                                    marked: false,
                                })
                                .collect();
                            tile.set_blocks(ModelRc::new(VecModel::from(blocks)));
                            tile.set_source_label(SharedString::from(tile_text::error_label(is_ru)));
                            tile.set_plain_notice(true);
                        }
                    }
                });
            });
            register_tile_stream(tile_id, tile_spawn_handle.abort_handle());
        });
    }

    // ===== 🆘 Help (F1 / 🆘 chip) =====
    {
        let help_ref = help.clone();
        let ow = overlay.as_weak();
        overlay.on_help_clicked(move || {
            open_help(&help_ref, &ow);
        });
    }

    // ===== 🗄 Session archive (F7 / 🗄 chip) =====
    {
        let archive_ref = archive.clone();
        let transcript_ref = transcript.clone();
        let tiles_ref = tiles.clone();
        let state_ref = state.clone();
        let ow = overlay.as_weak();
        let cfg_ar = cfg.clone();
        let events_ar = events.clone();
        let rt_ar = rt_handle.clone();
        let slint_rt_ar = slint_rt.clone();
        overlay.on_archive_clicked(move || {
            open_archive(
                &archive_ref,
                &transcript_ref,
                &tiles_ref,
                &state_ref,
                &ow,
                &cfg_ar,
                &events_ar,
                &rt_ar,
                &slint_rt_ar,
            );
        });
    }

    // ===== 📝 Meeting summary (v0.12.0 — Summary chip) =====
    // Snapshot the FULL session transcript (runtime_state accumulator, not
    // the 80-line rolling window) and run it through run_meeting_summary.
    // Works mid-session AND between Стоп and the next Старт (the
    // accumulator survives stop_session). The summary-busy bar property
    // doubles as the in-flight guard: re-clicks while lit are ignored, so
    // a slow model can't stack parallel summary calls.
    {
        let rt_for_summary = slint_rt.clone();
        let events_for_summary = events.clone();
        let cfg_for_summary = cfg.clone();
        let rt_handle_for_summary = rt_handle.clone();
        let weak_for_summary = overlay.as_weak();
        overlay.on_summary_clicked(move || {
            let Some(o) = weak_for_summary.upgrade() else {
                return;
            };
            if o.get_summary_busy() {
                eprintln!("[overlay-host] summary already in flight — click ignored");
                return;
            }
            let (transcript, truncated, session_id) = {
                let s = slint_replay::runtime_state::lock(&rt_for_summary);
                (
                    s.full_transcript.iter().cloned().collect::<Vec<_>>(),
                    s.full_transcript_truncated,
                    // Key the persisted conspect by this session so a re-press /
                    // retry resumes it. Empty = ephemeral (no session yet) — the
                    // backend then runs without persistence.
                    s.current_session_id.clone().unwrap_or_default(),
                )
            };
            if let Err(reason) = overlay_backend::runtime::summary_gate(&transcript) {
                eprintln!("[overlay-host] summary skipped: {reason}");
                // The button must visibly react — friendly notice tile
                // instead of silence (kind=Error → not conversational).
                // NOTE: advice mentions ONLY Старт — PTT results don't flow
                // through push_transcript_line, so suggesting PTT here would
                // send the user in a circle (review-agent finding).
                let (is_ru, stealth, preferred_monitor) = {
                    let c = cfg_for_summary.read();
                    (c.ui_is_ru(), c.stealth_enabled, c.tile_monitor_name.clone())
                };
                let (title, msg) = summary_empty_copy(is_ru);
                // Same monitor policy as the real summary tile (and every
                // other ask path) — Named pin from config, else Auto.
                let hint = match preferred_monitor.as_deref() {
                    Some(name) if !name.is_empty() => MonitorHint::Named(name.to_string()),
                    _ => MonitorHint::Auto,
                };
                if let Err(e) = events_for_summary.spawn_tile_full(
                    TileSpec {
                        question: title.to_string(),
                        answer: msg.to_string(),
                        source: "summary".into(),
                        is_translation: false,
                        highlights: vec![],
                        // No transcript yet → nothing to resume, so no retry.
                        summary_session: None,
                    },
                    hint,
                    stealth,
                    TileKind::Error,
                ) {
                    eprintln!("[overlay-host] summary notice tile spawn failed: {e}");
                }
                return;
            }
            if truncated {
                eprintln!(
                    "[overlay-host] summary: accumulator overflowed earlier — covering the \
                     most recent {} lines",
                    transcript.len()
                );
            }
            o.set_summary_busy(true);
            eprintln!(
                "[overlay-host] summary requested over {} transcript lines",
                transcript.len()
            );
            let events_c = events_for_summary.clone();
            let cfg_c = cfg_for_summary.clone();
            let weak_done = weak_for_summary.clone();
            rt_handle_for_summary.spawn(async move {
                overlay_backend::runtime::run_meeting_summary(
                    events_c, cfg_c, transcript, session_id, false,
                )
                .await;
                // Success OR error — run_meeting_summary spawned a tile
                // either way; just release the busy latch on the UI thread.
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(o) = weak_done.upgrade() {
                        o.set_summary_busy(false);
                    }
                });
            });
        });
    }

    // ===== Settings =====
    {
        let s = state.clone();
        let settings_ref = settings.clone();
        let tiles_ref = tiles.clone();
        let cfg_for_settings = cfg.clone();
        let overlay_weak = overlay.as_weak();
        // Phase 1 (§5.1) — the Settings-tab stealth toggle + scheme switch (and
        // its nested "Run setup wizard") reach every open window via this registry.
        let registry_settings = registry.clone();
        overlay.on_open_settings_clicked(move || {
            open_settings(
                &s,
                &settings_ref,
                &tiles_ref,
                &cfg_for_settings,
                &overlay_weak,
                &registry_settings,
            );
        });
    }

    // The main panel and Settings edit the same persisted inactivity timeout.
    {
        let cfg_idle = cfg.clone();
        let weak_bar = overlay.as_weak();
        let settings_idle = settings.clone();
        #[cfg(all(any(windows, target_os = "macos"), not(feature = "remote-ui")))]
        let tiles_idle = tiles.clone();
        overlay.on_tile_idle_seconds_changed(move |seconds| {
            let result = save_tile_idle_seconds(&cfg_idle, seconds);
            let (Ok(saved) | Err(saved)) = result;
            if let Some(bar) = weak_bar.upgrade() {
                bar.set_tile_idle_seconds(saved);
                #[cfg(all(any(windows, target_os = "macos"), not(feature = "remote-ui")))]
                bar.set_tile_idle_save_failed(result.is_err());
            }
            if let Some(win) = settings_idle.borrow().as_ref() {
                #[cfg(all(any(windows, target_os = "macos"), not(feature = "remote-ui")))]
                if result.is_ok() {
                    if win.get_tile_idle_seconds_input().as_str()
                        == win.get_tile_idle_seconds().to_string()
                    {
                        win.set_tile_idle_seconds_input(saved.to_string().into());
                    }
                    win.set_tile_idle_save_failed(false);
                }
                win.set_tile_idle_seconds(saved);
            }
            #[cfg(all(any(windows, target_os = "macos"), not(feature = "remote-ui")))]
            if result.is_ok() {
                apply_tile_idle_seconds(&tiles_idle, saved);
            }
        });
    }

    // ===== Aggressive auto-tile toggle =====
    // Phase E6 v10 — surface backend's cfg.auto_tile_every_line as a
    // bar-level switch. Reads current value into chip state at startup,
    // then toggles on click + persists to config.json. The backend
    // detector pipeline in slint_session already honours this flag
    // (every_line=true → MAX_TILES_PER_MIN_AGGRESSIVE=20).
    {
        let cfg_for_agg = cfg.clone();
        let weak_for_agg = overlay.as_weak();
        // Sync initial state from cfg.
        if let Some(o) = weak_for_agg.upgrade() {
            o.set_aggressive_active(cfg_for_agg.read().auto_tile_every_line);
        }
        overlay.on_aggressive_toggle_clicked(move || {
            let new_state = {
                let mut c = cfg_for_agg.write();
                c.auto_tile_every_line = !c.auto_tile_every_line;
                let _ = overlay_backend::config::save(&c);
                c.auto_tile_every_line
            };
            diag!("[overlay-host] aggressive auto-tile -> {new_state}");
            if let Some(o) = weak_for_agg.upgrade() {
                o.set_aggressive_active(new_state);
            }
        });
    }

    // 🔒 Lock tiles (listening mode) + DEEP LOCK (v0.37, managed-local only).
    // The bar lock chip mirrors config.suppress_tiles — the SAME field the
    // Settings "listening mode" checkbox and slint_session::maybe_spawn_auto_tile
    // read, so toggling here suppresses/resumes auto AI tiles live (no restart,
    // no extra flag). The chip trembles while active so their absence reads as
    // deliberate.
    //
    // For the app-managed llama-server the SAME chip is three-state (see
    // overlay_backend::deep_lock): listening mode -> deep lock (unload the
    // app-owned :8080 server owner-aware to free RAM/VRAM) -> the next click
    // starts the selected model back up and only a CONFIRMED ready releases
    // the lock. Cloud / external Ollama keep the legacy two-state toggle —
    // external processes are never stopped.
    {
        // The menu must be its own native window: PopupWindow is clipped by the
        // intentionally 64px-high overlay bar on winit/Win32.
        enum BarMenu {
            Lock,
            #[cfg(all(any(windows, target_os = "macos"), not(feature = "remote-ui")))]
            TileIdle,
        }

        const MENU_WIDTH: f32 = 210.0;
        const TILE_IDLE_ERROR_HEIGHT: f32 = 32.0;
        let menu = match LockModeMenuWindow::new() {
            Ok(menu) => Rc::new(menu),
            Err(e) => {
                eprintln!("[overlay-host] LockModeMenuWindow::new failed: {e}");
                return Err(e);
            }
        };
        *lock_menu.borrow_mut() = Some(menu.clone());
        let menu_focus = Rc::new(RefCell::new(LockMenuFocusState::default()));
        {
            // This is a top-level native window, so it needs ordinary drop-down
            // dismissal semantics instead of the old in-bar popup behaviour.
            use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
            use winit::event::WindowEvent;
            let menu_weak = Rc::downgrade(&menu);
            let focus_for_event = menu_focus.clone();
            let bar_weak_for_focus = overlay.as_weak();
            menu.window().on_winit_window_event(move |_, event| {
                let WindowEvent::Focused(focused) = event else {
                    return EventResult::Propagate;
                };
                let (phase, generation) = focus_for_event.borrow().diagnostic_snapshot();
                diag!(
                    "[overlay-host] lock-menu event=focus-native focused={focused} phase={phase} generation={generation}"
                );
                let transition = focus_for_event.borrow_mut().focus_changed(*focused);
                match transition {
                    FocusTransition::Acquired => {
                        diag!(
                            "[overlay-host] lock-menu event=focus-acquired generation={generation}"
                        );
                    }
                    FocusTransition::IgnoreInitialLoss => {
                        diag!(
                            "[overlay-host] lock-menu event=focus-loss-ignored reason=initial-open"
                        );
                    }
                    FocusTransition::DismissOutside => {
                        let owner_focused = bar_weak_for_focus
                            .upgrade()
                            .and_then(|bar| grab_hwnd(bar.window()).ok())
                            .is_some_and(is_foreground_window);
                        if owner_focused {
                            focus_for_event.borrow_mut().suppress_next_open();
                            let focus_for_clear = focus_for_event.clone();
                            Timer::single_shot(Duration::from_millis(150), move || {
                                focus_for_clear.borrow_mut().clear_suppressed_open();
                            });
                        }
                        let reason = if owner_focused {
                            "focus-outside-owner-bar"
                        } else {
                            "focus-outside"
                        };
                        diag!(
                            "[overlay-host] lock-menu event=dismiss reason={reason} generation={generation}"
                        );
                        if let Some(menu) = menu_weak.upgrade() {
                            if let Err(e) = menu.hide() {
                                diag!("[overlay-host] lock-menu event=error stage=hide-focus-outside error={e}");
                            }
                        }
                    }
                    FocusTransition::None => {}
                }
                EventResult::Propagate
            });
        }
        #[cfg(all(windows, not(feature = "remote-ui")))]
        {
            use slint::winit_030::winit::event::{ElementState, MouseButton, WindowEvent};
            use slint::winit_030::{EventResult, WinitWindowAccessor};

            let menu_weak = Rc::downgrade(&menu);
            let focus_for_release = menu_focus.clone();
            overlay.window().on_winit_window_event(move |_, event| {
                if let WindowEvent::MouseInput {
                    state: ElementState::Released,
                    button: MouseButton::Left,
                    ..
                } = event
                {
                    let (_, generation) = focus_for_release.borrow().diagnostic_snapshot();
                    if focus_for_release.borrow().is_current_open(generation) {
                        let menu_weak = menu_weak.clone();
                        let focus = focus_for_release.clone();
                        // The filter runs before Slint dispatches clicked. Give that
                        // dispatch the same input turn to close or switch the menu.
                        Timer::single_shot(Duration::ZERO, move || {
                            if !focus.borrow().is_current_open(generation) {
                                return;
                            }
                            focus.borrow_mut().close();
                            diag!(
                                "[overlay-host] lock-menu event=dismiss reason=owner-click-outside generation={generation}"
                            );
                            if let Some(menu) = menu_weak.upgrade() {
                                if let Err(e) = menu.hide() {
                                    diag!("[overlay-host] lock-menu event=error stage=hide-owner-click error={e}");
                                }
                            }
                        });
                    }
                }
                EventResult::Propagate
            });
        }
        {
            let menu = menu.clone();
            let menu_for_callback = menu.clone();
            let focus_for_callback = menu_focus.clone();
            let weak = overlay.as_weak();
            menu.on_mode_selected(move |mode| {
                if menu_for_callback.get_show_tile_idle() {
                    return;
                }
                focus_for_callback.borrow_mut().close();
                diag!("[overlay-host] lock-menu event=select mode={mode}");
                if let Err(e) = menu_for_callback.hide() {
                    diag!("[overlay-host] lock-menu event=error stage=hide-selection error={e}");
                }
                if let Some(bar) = weak.upgrade() {
                    bar.invoke_lock_mode_selected(mode);
                } else {
                    diag!("[overlay-host] lock-menu event=error stage=select reason=bar-dropped");
                }
            });
        }
        #[cfg(all(any(windows, target_os = "macos"), not(feature = "remote-ui")))]
        {
            let menu_weak = Rc::downgrade(&menu);
            let focus_for_callback = menu_focus.clone();
            let bar_weak = overlay.as_weak();
            menu.on_tile_idle_selected(move |seconds| {
                let (Some(menu), Some(bar)) = (menu_weak.upgrade(), bar_weak.upgrade()) else {
                    return;
                };
                if !menu.get_show_tile_idle() {
                    return;
                }
                bar.invoke_tile_idle_seconds_changed(seconds);
                menu.set_tile_idle_seconds(bar.get_tile_idle_seconds());
                let failed = bar.get_tile_idle_save_failed();
                menu.set_tile_idle_save_failed(failed);
                if failed {
                    menu.window()
                        .set_size(slint::LogicalSize::new(MENU_WIDTH, menu.get_menu_height()));
                } else {
                    focus_for_callback.borrow_mut().close();
                    if let Err(e) = menu.hide() {
                        diag!("[overlay-host] lock-menu event=error stage=hide-tile-idle-selection error={e}");
                    }
                }
            });
        }
        {
            let menu = menu.clone();
            let menu_for_callback = menu.clone();
            let focus_for_callback = menu_focus.clone();
            menu.on_dismissed(move || {
                focus_for_callback.borrow_mut().close();
                diag!("[overlay-host] lock-menu event=dismiss reason=escape");
                if let Err(e) = menu_for_callback.hide() {
                    diag!("[overlay-host] lock-menu event=error stage=hide-escape error={e}");
                }
            });
        }
        {
            let menu = menu.clone();
            let weak = overlay.as_weak();
            let cfg_for_menu = cfg.clone();
            let focus_for_open = menu_focus.clone();
            let open_menu = Rc::new(move |kind: BarMenu, anchor_x: f32, anchor_y: f32| {
                let show_tile_idle = match kind {
                    BarMenu::Lock => false,
                    #[cfg(all(any(windows, target_os = "macos"), not(feature = "remote-ui")))]
                    BarMenu::TileIdle => true,
                };
                let was_tile_idle = menu.get_show_tile_idle();
                let same_menu = show_tile_idle == was_tile_idle;
                if focus_for_open.borrow_mut().consume_suppressed_open() && same_menu {
                    diag!(
                        "[overlay-host] lock-menu event=dismiss reason=chip-toggle-after-owner-focus"
                    );
                    return;
                }
                diag!(
                    "[overlay-host] lock-menu event=open-request visible={}",
                    menu.window().is_visible()
                );
                if menu.window().is_visible() {
                    focus_for_open.borrow_mut().close();
                    diag!("[overlay-host] lock-menu event=dismiss reason=chip-toggle");
                    if let Err(e) = menu.hide() {
                        diag!(
                            "[overlay-host] lock-menu event=error stage=hide-chip-toggle error={e}"
                        );
                        return;
                    }
                    if same_menu {
                        return;
                    }
                }
                let Some(bar) = weak.upgrade() else {
                    diag!("[overlay-host] lock-menu event=error stage=open reason=bar-dropped");
                    return;
                };
                let snap = cfg_for_menu.read();
                let managed = overlay_backend::deep_lock::cfg_is_managed_local(&snap);
                let mode = if managed && snap.deep_lock {
                    2
                } else if snap.suppress_tiles {
                    1
                } else {
                    0
                };
                menu.set_managed(managed);
                menu.set_mode(mode);
                menu.set_show_tile_idle(show_tile_idle);
                if show_tile_idle {
                    menu.set_tile_idle_seconds(bar.get_tile_idle_seconds());
                    menu.set_tile_idle_save_failed(bar.get_tile_idle_save_failed());
                }
                menu.global::<ui::Theme>()
                    .set_scheme(clamp_scheme(snap.color_scheme));
                drop(snap);
                diag!("[overlay-host] lock-menu event=prepared mode={mode} managed={managed}");

                {
                    let bar_hwnd = match grab_hwnd(bar.window()) {
                        Ok(hwnd) => hwnd,
                        Err(e) => {
                            diag!("[overlay-host] lock-menu event=error stage=bar-hwnd error={e}");
                            return;
                        }
                    };
                    #[cfg(windows)]
                    let (bar_left, bar_top) = {
                        let pos = bar.window().position();
                        if pos.x != -32000 && pos.x != 0 {
                            (pos.x, pos.y)
                        } else {
                            get_window_rect(bar_hwnd)
                                .map(|(l, t, _, _)| (l, t))
                                .unwrap_or((pos.x, pos.y))
                        }
                    };
                    #[cfg(not(windows))]
                    let (bar_left, bar_top) = match get_window_rect(bar_hwnd) {
                        Ok((left, top, _, _)) => (left, top),
                        Err(e) => {
                            diag!("[overlay-host] lock-menu event=error stage=bar-rect error={e}");
                            return;
                        }
                    };
                    #[cfg(windows)]
                    let scale = bar.window().scale_factor().max(0.1);
                    #[cfg(not(windows))]
                    let scale = 1.0_f32;
                    let menu_width = (MENU_WIDTH * scale).round() as i32;
                    let logical_height = if show_tile_idle {
                        menu.get_menu_height()
                    } else if managed {
                        106.0
                    } else {
                        74.0
                    };
                    // Leave room for the error row if saving a preset fails while the menu is open.
                    let error_room = if show_tile_idle && !menu.get_tile_idle_save_failed() {
                        TILE_IDLE_ERROR_HEIGHT
                    } else {
                        0.0
                    };
                    let menu_height = ((logical_height + error_room) * scale).round() as i32;
                    let anchor_x = bar_left + (anchor_x * scale) as i32;
                    let anchor_y = bar_top + (anchor_y * scale) as i32;
                    let monitor = enum_monitors()
                        .into_iter()
                        .find(|m| {
                            anchor_x >= m.left
                                && anchor_x < m.right
                                && anchor_y >= m.top
                                && anchor_y < m.bottom
                        })
                        .or_else(|| enum_monitors().into_iter().find(|m| m.is_primary));
                    let Some(monitor) = monitor else {
                        diag!("[overlay-host] lock-menu event=error stage=monitor reason=none");
                        return;
                    };
                    let max_x = (monitor.right - menu_width).max(monitor.left);
                    let x = (anchor_x - menu_width).clamp(monitor.left, max_x);
                    let below = anchor_y + (4.0 * scale) as i32;
                    let y = if below + menu_height <= monitor.bottom {
                        below
                    } else {
                        (bar_top - menu_height - (4.0 * scale) as i32).max(monitor.top)
                    };
                    // Realize off-screen, then add owner/taskbar/stealth styles
                    // before the first visible frame. A fresh Slint HWND is not
                    // always available immediately after show(), hence the shared
                    // retry helper rather than a best-effort one-shot grab.
                    set_platform_window_position(menu.window(), -32000, -32000);
                    if show_tile_idle || was_tile_idle {
                        menu.window()
                            .set_size(slint::LogicalSize::new(MENU_WIDTH, logical_height));
                    }
                    let generation = focus_for_open.borrow_mut().begin_open();
                    if let Err(e) = menu.show() {
                        focus_for_open.borrow_mut().close();
                        diag!("[overlay-host] lock-menu event=error stage=show error={e}");
                        return;
                    }
                    diag!("[overlay-host] lock-menu event=show-request generation={generation}");
                    let last_reveal_error = Rc::new(RefCell::new(None::<String>));
                    let focus_for_reveal = focus_for_open.clone();
                    let error_for_reveal = last_reveal_error.clone();
                    let reveal = Rc::new(move |window: &LockModeMenuWindow| {
                        if !focus_for_reveal.borrow().is_current_open(generation) {
                            return true;
                        }
                        let hwnd = match grab_hwnd(window.window()) {
                            Ok(hwnd) => hwnd,
                            Err(e) => {
                                *error_for_reveal.borrow_mut() = Some(format!("hwnd: {e}"));
                                return false;
                            }
                        };
                        set_window_owner(hwnd, bar_hwnd);
                        #[cfg(all(windows, not(feature = "remote-ui")))]
                        if let Err(e) = slint_replay::win32::preserve_dropdown_during_owner_click(
                            bar_hwnd, hwnd,
                        ) {
                            diag!("[overlay-host] lock-menu event=error stage=owner-input-guard error={e}");
                        }
                        if let Err(e) = set_skip_taskbar(hwnd, true) {
                            *error_for_reveal.borrow_mut() = Some(format!("skip-taskbar: {e}"));
                            return false;
                        }
                        if let Err(e) = set_always_on_top(hwnd, true) {
                            *error_for_reveal.borrow_mut() = Some(format!("always-on-top: {e}"));
                            return false;
                        }
                        if global_stealth() || cfg!(target_os = "linux") {
                            if let Err(e) = set_stealth(hwnd, global_stealth()) {
                                *error_for_reveal.borrow_mut() = Some(format!("stealth: {e}"));
                                return false;
                            }
                        }
                        if let Err(e) = move_window_pos_only(hwnd, x, y) {
                            *error_for_reveal.borrow_mut() = Some(format!("move: {e}"));
                            return false;
                        }
                        set_platform_window_position(window.window(), x, y);
                        if !focus_for_reveal.borrow_mut().mark_revealed(generation) {
                            return true;
                        }
                        *error_for_reveal.borrow_mut() = None;
                        focus_window(hwnd);
                        diag!(
                            "[overlay-host] lock-menu event=revealed generation={generation} x={x} y={y} mode={mode} managed={managed} focus=requested"
                        );
                        let focus_for_arm = focus_for_reveal.clone();
                        Timer::single_shot(Duration::ZERO, move || {
                            if focus_for_arm.borrow_mut().arm(generation) {
                                diag!(
                                    "[overlay-host] lock-menu event=armed generation={generation}"
                                );
                            }
                        });
                        true
                    });
                    let focus_for_fallback = focus_for_open.clone();
                    let fallback = Rc::new(move |window: &LockModeMenuWindow| {
                        if !focus_for_fallback.borrow().is_current_open(generation) {
                            return;
                        }
                        focus_for_fallback.borrow_mut().close();
                        if let Err(e) = window.hide() {
                            diag!("[overlay-host] lock-menu event=error stage=hide-reveal-fallback error={e}");
                        }
                        let detail = last_reveal_error
                            .borrow()
                            .clone()
                            .unwrap_or_else(|| "native-window-not-realized".to_string());
                        diag!("[overlay-host] lock-menu event=error stage=reveal error={detail}");
                    });
                    realize_with_retries(menu.as_ref(), reveal, fallback);
                }
            });
            #[cfg(all(any(windows, target_os = "macos"), not(feature = "remote-ui")))]
            {
                let open_menu = open_menu.clone();
                overlay.on_tile_idle_menu_opened(move |x, y| open_menu(BarMenu::TileIdle, x, y));
            }
            overlay.on_lock_menu_opened(move |x, y| open_menu(BarMenu::Lock, x, y));
        }

        let cfg_for_lock = cfg.clone();
        let state_for_lock = state.clone();
        let events_for_lock = events.clone();
        let lock_transition_busy = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let busy_for_lock = lock_transition_busy.clone();
        let weak_for_lock = overlay.as_weak();
        if let Some(o) = weak_for_lock.upgrade() {
            refresh_lock_chip(&o, &cfg_for_lock);
        }
        overlay.on_lock_mode_selected(move |mode| {
            use overlay_backend::deep_lock::{LockAction, LockMode, LockStatus};
            let requested = match mode {
                1 => LockMode::Listening,
                2 => LockMode::Deep,
                _ => LockMode::Normal,
            };
            let action = {
                let c = cfg_for_lock.read();
                overlay_backend::deep_lock::lock_mode_action(
                    overlay_backend::deep_lock::cfg_is_managed_local(&c),
                    c.suppress_tiles,
                    c.deep_lock,
                    requested,
                )
            };
            match action {
                LockAction::Noop => {
                    if let Some(o) = weak_for_lock.upgrade() {
                        refresh_lock_chip(&o, &cfg_for_lock);
                    }
                }
                LockAction::ToggleSuppress => {
                    let new_state = {
                        let mut c = cfg_for_lock.write();
                        c.suppress_tiles = false;
                        let _ = overlay_backend::config::save(&c);
                        c.suppress_tiles
                    };
                    eprintln!("[overlay-host] suppress-tiles (listening mode) -> {new_state}");
                    if let Some(o) = weak_for_lock.upgrade() {
                        refresh_lock_chip(&o, &cfg_for_lock);
                        let ru = cfg_for_lock.read().ui_is_ru();
                        o.set_status_text(SharedString::from(
                            overlay_backend::deep_lock::status_text(
                                ru,
                                if new_state {
                                    LockStatus::ListeningOn
                                } else {
                                    LockStatus::ListeningOff
                                },
                            ),
                        ));
                    }
                }
                LockAction::ReleaseStaleLock => {
                    let new_state = requested != LockMode::Normal;
                    let saved = {
                        let mut c = cfg_for_lock.write();
                        let previous_suppress_tiles = c.suppress_tiles;
                        c.deep_lock = false;
                        c.suppress_tiles = new_state;
                        match overlay_backend::config::save(&c) {
                            Ok(()) => true,
                            Err(e) => {
                                c.deep_lock = true;
                                c.suppress_tiles = previous_suppress_tiles;
                                eprintln!(
                                    "[overlay-host] stale deep lock release save failed; lock kept: {e:#}"
                                );
                                false
                            }
                        }
                    };
                    if !saved {
                        if let Some(o) = weak_for_lock.upgrade() {
                            refresh_lock_chip(&o, &cfg_for_lock);
                        }
                        return;
                    }
                    overlay_backend::deep_lock::set_deep_lock_active(false);
                    eprintln!(
                        "[overlay-host] stale deep lock released (endpoint is not app-managed)"
                    );
                    if let Some(o) = weak_for_lock.upgrade() {
                        refresh_lock_chip(&o, &cfg_for_lock);
                        let ru = cfg_for_lock.read().ui_is_ru();
                        o.set_status_text(SharedString::from(
                            overlay_backend::deep_lock::status_text(
                                ru,
                                if new_state {
                                    LockStatus::ListeningOn
                                } else {
                                    LockStatus::ListeningOff
                                },
                            ),
                        ));
                    }
                }
                LockAction::EnableListening => {
                    {
                        let mut c = cfg_for_lock.write();
                        c.suppress_tiles = true;
                        let _ = overlay_backend::config::save(&c);
                    }
                    eprintln!("[overlay-host] listening mode on (one more click deep-locks)");
                    if let Some(o) = weak_for_lock.upgrade() {
                        refresh_lock_chip(&o, &cfg_for_lock);
                        let ru = cfg_for_lock.read().ui_is_ru();
                        o.set_status_text(SharedString::from(
                            overlay_backend::deep_lock::status_text(ru, LockStatus::ListeningOn),
                        ));
                    }
                }
                LockAction::EnterDeepLock => {
                    if busy_for_lock
                        .compare_exchange(
                            false,
                            true,
                            std::sync::atomic::Ordering::AcqRel,
                            std::sync::atomic::Ordering::Acquire,
                        )
                        .is_err()
                    {
                        return;
                    }
                    // RECORD the lock before the lifecycle lock so a racing
                    // boot/watchdog sees it; the runtime guard flips right away
                    // so managed requests fail instead of hitting a dying server.
                    let saved = {
                        let mut c = cfg_for_lock.write();
                        c.deep_lock = true;
                        c.suppress_tiles = true;
                        match overlay_backend::config::save(&c) {
                            Ok(()) => true,
                            Err(e) => {
                                // Listening mode was already on. If the durable
                                // lock cannot be recorded, do not unload the
                                // server and leave the two states consistent.
                                c.deep_lock = false;
                                eprintln!(
                                    "[overlay-host] deep lock save failed; server left running: {e:#}"
                                );
                                false
                            }
                        }
                    };
                    if !saved {
                        busy_for_lock.store(false, std::sync::atomic::Ordering::Release);
                        if let Some(o) = weak_for_lock.upgrade() {
                            refresh_lock_chip(&o, &cfg_for_lock);
                        }
                        return;
                    }
                    overlay_backend::deep_lock::set_deep_lock_active(true);
                    eprintln!(
                        "[overlay-host] deep lock engaged — unloading the managed llama-server"
                    );
                    if let Some(o) = weak_for_lock.upgrade() {
                        refresh_lock_chip(&o, &cfg_for_lock);
                        let ru = cfg_for_lock.read().ui_is_ru();
                        o.set_status_text(SharedString::from(
                            overlay_backend::deep_lock::status_text(ru, LockStatus::Unloading),
                        ));
                    }
                    let state_stop = state_for_lock.clone();
                    let cfg_stop = cfg_for_lock.clone();
                    let weak_stop = weak_for_lock.clone();
                    let busy_stop = busy_for_lock.clone();
                    std::thread::spawn(move || {
                        stop_mlx_model();
                        let root = overlay_backend::local_ai::default_root();
                        let lifecycle_lock = {
                            let s = state_stop.lock().unwrap_or_else(|p| p.into_inner());
                            s.local_ai_lock.clone()
                        };
                        if let Some(_guard) =
                            overlay_backend::local_ai::blocking_acquire_lifecycle(&lifecycle_lock)
                        {
                            // Owner-aware stop: only a listener under our install
                            // dir is killed — a foreign :8080 stays alive (the
                            // request guard still blocks OUR managed traffic).
                            // Whisper :8081 is untouched — recording + local STT
                            // continue under deep lock.
                            if !overlay_backend::local_ai::free_llama_port(&root) {
                                eprintln!(
                                    "[overlay-host] deep lock: :8080 is held by a foreign process — left alive"
                                );
                            }
                            // Strata holds the GPU the same way. Only the server
                            // this app started stops; a Strata the user started
                            // stays (the request guard blocks our traffic to it).
                            overlay_backend::local_ai::abort_strata_start();
                            overlay_backend::local_ai::stop_strata();
                            overlay_backend::local_ai::catalog::desktop::stop_locked();
                        }
                        // Reap exited server handles so kill-on-quit tracking
                        // stays honest.
                        state_stop
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .local_ai_servers
                            .retain_mut(|c| !matches!(c.try_wait(), Ok(Some(_))));
                        let ru = cfg_stop.read().ui_is_ru();
                        busy_stop.store(false, std::sync::atomic::Ordering::Release);
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(o) = weak_stop.upgrade() {
                                o.set_status_text(SharedString::from(
                                    overlay_backend::deep_lock::status_text(
                                        ru,
                                        LockStatus::Unloaded,
                                    ),
                                ));
                            }
                        });
                    });
                }
                LockAction::Unlock => {
                    if busy_for_lock
                        .compare_exchange(
                            false,
                            true,
                            std::sync::atomic::Ordering::AcqRel,
                            std::sync::atomic::Ordering::Acquire,
                        )
                        .is_err()
                    {
                        return;
                    }
                    // The model can take the full strict-ready budget — say so
                    // immediately; the chip stays red + deep until confirmed.
                    {
                        let ru = cfg_for_lock.read().ui_is_ru();
                        if let Some(o) = weak_for_lock.upgrade() {
                            o.set_status_text(SharedString::from(
                                overlay_backend::deep_lock::status_text(ru, LockStatus::Unlocking),
                            ));
                        }
                    }
                    eprintln!(
                        "[overlay-host] deep lock unlock requested — starting the managed model"
                    );
                    // Deep -> Listening reloads the model but keeps tile suppression.
                    let target_listening = requested == LockMode::Listening;
                    let state_unlock = state_for_lock.clone();
                    let cfg_unlock = cfg_for_lock.clone();
                    let weak_unlock = weak_for_lock.clone();
                    let events_unlock = events_for_lock.clone();
                    let busy_unlock = busy_for_lock.clone();
                    std::thread::spawn(move || {
                        #[cfg(target_os = "macos")]
                        let uses_mlx = {
                            let config = cfg_unlock.read();
                            config.ai_provider == "mlx"
                        };
                        #[cfg(target_os = "macos")]
                        if uses_mlx {
                            // The lifecycle lock prevents a normal ask start from
                            // slipping through while the backend deep-lock guard
                            // is briefly lowered for this explicit transition.
                            let started = start_mlx_for_unlock(&cfg_unlock).is_ok();
                            let ready = if started {
                                let mut config = cfg_unlock.write();
                                config.deep_lock = false;
                                config.suppress_tiles = target_listening;
                                match overlay_backend::config::save(&config) {
                                    Ok(()) => {
                                        overlay_backend::deep_lock::set_deep_lock_active(false);
                                        Some((
                                            config.ui_is_ru(),
                                            active_stack_label(&config),
                                            target_listening,
                                        ))
                                    }
                                    Err(_) => {
                                        config.deep_lock = true;
                                        config.suppress_tiles = true;
                                        overlay_backend::mlx_runtime::stop();
                                        None
                                    }
                                }
                            } else {
                                None
                            };
                            busy_unlock.store(false, std::sync::atomic::Ordering::Release);
                            let _ = slint::invoke_from_event_loop(move || {
                                let Some(overlay) = weak_unlock.upgrade() else {
                                    return;
                                };
                                refresh_lock_chip(&overlay, &cfg_unlock);
                                match ready {
                                    Some((ru, label, listening)) => {
                                        overlay.set_active_stack(SharedString::from(label));
                                        overlay.set_status_text(SharedString::from(
                                            overlay_backend::deep_lock::status_text(
                                                ru,
                                                if listening {
                                                    LockStatus::ListeningOn
                                                } else {
                                                    LockStatus::UnlockReady
                                                },
                                            ),
                                        ));
                                    }
                                    None => {
                                        let ru = cfg_unlock.read().ui_is_ru();
                                        overlay.set_status_text(SharedString::from(
                                            overlay_backend::deep_lock::status_text(
                                                ru,
                                                LockStatus::UnlockFailed,
                                            ),
                                        ));
                                        spawn_mlx_runtime_error(&events_unlock, &cfg_unlock);
                                    }
                                }
                            });
                            return;
                        }
                        let root = overlay_backend::local_ai::default_root();
                        let unlock_strata = overlay_backend::local_ai::is_managed_strata_endpoint(
                            &cfg_unlock.read().ai_local_base_url,
                        );
                        let choice = {
                            let mut c = cfg_unlock.write();
                            // Repair a stale persisted tier before selecting the
                            // launch target. A genuinely selected model that
                            // then fails readiness is still an unlock failure.
                            let _ = overlay_backend::local_ai::repair_managed_model_state(
                                &mut c, &root,
                            );
                            overlay_backend::local_ai::ManagedLlamaChoice::from_config(
                                &c.ai_local_model,
                                c.ai_local_quality,
                                &c.ai_local_custom_gguf,
                                overlay_backend::local_ai::LocalContextPreset::from_config(
                                    &c.ai_local_context,
                                ),
                            )
                        };
                        let lifecycle_lock = {
                            let s = state_unlock.lock().unwrap_or_else(|p| p.into_inner());
                            s.local_ai_lock.clone()
                        };
                        let catalog_engine=overlay_backend::local_ai::catalog::desktop::selected(&cfg_unlock.read());
                        let (outcome, started) = if catalog_engine{
                            let ok=overlay_backend::local_ai::catalog::desktop::resume(&cfg_unlock,true);
                            (if ok {overlay_backend::local_ai::ModelSwitch::Switched}else{overlay_backend::local_ai::ModelSwitch::FailedToStart}, Vec::new())
                        }else{match
                            overlay_backend::local_ai::blocking_acquire_lifecycle(&lifecycle_lock)
                        {
                            // The engine in use comes back: Strata (or a Strata
                            // the user started, still answering) or llama.cpp.
                            Some(guard) if unlock_strata => {
                                let no_cancel = std::sync::atomic::AtomicBool::new(false);
                                let start = if overlay_backend::local_ai::strata_reachable()
                                    && !overlay_backend::local_ai::strata_running()
                                {
                                    overlay_backend::local_ai::use_running_strata(&root)
                                } else {
                                    overlay_backend::local_ai::start_strata(
                                        &root,
                                        &no_cancel,
                                        &|_| {},
                                    )
                                };
                                drop(guard);
                                (
                                    if start == overlay_backend::local_ai::StrataStart::Ready {
                                        overlay_backend::local_ai::ModelSwitch::Switched
                                    } else {
                                        overlay_backend::local_ai::ModelSwitch::FailedToStart
                                    },
                                    Vec::new(),
                                )
                            }
                            Some(guard) => {
                                let result =
                                    overlay_backend::local_ai::restart_llama_server_for_unlock(
                                        &root, choice,
                                    );
                                drop(guard);
                                result
                            }
                            None => (
                                overlay_backend::local_ai::ModelSwitch::FailedToStart,
                                Vec::new(),
                            ),
                        }};
                        let success =
                            overlay_backend::local_ai::switch_has_ready_server(outcome);
                        // ONLY a confirmed-ready server releases deep lock +
                        // suppression. Persist that release before exposing it;
                        // if the save fails, stop the just-started server and
                        // keep the durable/runtime lock intact.
                        let ready = if success {
                            let mut c = cfg_unlock.write();
                            overlay_backend::local_ai::repair_managed_model_state_after_verification(
                                &mut c, &root,
                            );
                            c.deep_lock = false;
                            c.suppress_tiles = target_listening;
                            match overlay_backend::config::save(&c) {
                                Ok(()) => {
                                    overlay_backend::deep_lock::set_deep_lock_active(false);
                                    Some((c.ui_is_ru(), active_stack_label(&c), target_listening))
                                }
                                Err(e) => {
                                    c.deep_lock = true;
                                    c.suppress_tiles = true;
                                    eprintln!(
                                        "[overlay-host] deep lock release save failed; lock kept: {e:#}"
                                    );
                                    None
                                }
                            }
                        } else {
                            eprintln!(
                                "[overlay-host] deep lock unlock FAILED ({outcome:?}) — lock kept"
                            );
                            None
                        };
                        if ready.is_some() {
                            let mut s = state_unlock.lock().unwrap_or_else(|p| p.into_inner());
                            s.local_ai_servers
                                .retain_mut(|c| !matches!(c.try_wait(), Ok(Some(_))));
                            s.local_ai_servers.extend(started);
                        } else {
                            if catalog_engine {overlay_backend::local_ai::catalog::desktop::stop_locked();}
                            overlay_backend::local_ai::terminate_servers(started);
                        }
                        busy_unlock.store(false, std::sync::atomic::Ordering::Release);
                        let _ = slint::invoke_from_event_loop(move || {
                            let Some(o) = weak_unlock.upgrade() else {
                                return;
                            };
                            refresh_lock_chip(&o, &cfg_unlock);
                            match ready {
                                Some((ru, label, listening)) => {
                                    o.set_active_stack(SharedString::from(label));
                                    o.set_status_text(SharedString::from(
                                        overlay_backend::deep_lock::status_text(
                                            ru,
                                            if listening {
                                                LockStatus::ListeningOn
                                            } else {
                                                LockStatus::UnlockReady
                                            },
                                        ),
                                    ));
                                }
                                None => {
                                    let ru = cfg_unlock.read().ui_is_ru();
                                    o.set_status_text(SharedString::from(
                                        overlay_backend::deep_lock::status_text(
                                            ru,
                                            LockStatus::UnlockFailed,
                                        ),
                                    ));
                                    // The status pill is small — also spawn the
                                    // concise localized error tile so a failed
                                    // reload is impossible to miss.
                                    let _ = events_unlock.spawn_tile_full(
                                        overlay_backend::events::TileSpec {
                                            question: if ru {
                                                "Локальный AI".into()
                                            } else {
                                                "Local AI".into()
                                            },
                                            answer: overlay_backend::deep_lock::unlock_failed_notice(ru).into(),
                                            source: "ai_error".into(),
                                            is_translation: false,
                                            highlights: vec!["AI error".into()],
                                            summary_session: None,
                                        },
                                        overlay_backend::events::MonitorHint::Auto,
                                        false,
                                        overlay_backend::events::TileKind::Error,
                                    );
                                }
                            }
                        });
                    });
                }
            }
        });
    }

    // ===== Compact "reader mode" toggle =====
    // Collapse the wide bar to a small read-aloud pill (+ resize the window so
    // it stops eating the screen) for using the app purely as a TTS reader.
    // Persisted via cfg.compact_bar; the global Shift+Alt+1/2/3 read-aloud
    // hotkeys keep working regardless of the bar size.
    {
        let cfg_for_compact = cfg.clone();
        let weak_for_compact = overlay.as_weak();
        // Sync initial state + window size from cfg (the bar may reopen compact).
        if let Some(o) = weak_for_compact.upgrade() {
            let compact = cfg_for_compact.read().compact_bar;
            o.set_compact_bar(compact);
            if compact {
                apply_bar_size(&o, true);
            }
        }
        overlay.on_compact_toggle_clicked(move || {
            let now_compact = {
                let mut c = cfg_for_compact.write();
                c.compact_bar = !c.compact_bar;
                let _ = overlay_backend::config::save(&c);
                c.compact_bar
            };
            diag!("[overlay-host] compact bar -> {now_compact}");
            if let Some(o) = weak_for_compact.upgrade() {
                o.set_compact_bar(now_compact);
                apply_bar_size(&o, now_compact);
            }
        });
    }

    // ===== Hide to tray =====
    // Separate action beside the compact control: hides ONLY the bar window.
    // Explicit-only — startup is always visible and nothing is persisted; the
    // tray icon (installed below) is the restore path. Compact mode is not
    // touched, so a restore returns the bar exactly as it was.
    {
        let weak_for_hide = overlay.as_weak();
        overlay.on_hide_to_tray_clicked(move || {
            if TRAY_AVAILABLE.load(Ordering::Relaxed) {
                hide_bar_to_tray(&weak_for_hide);
            } else {
                diag!("hide-to-tray ignored: tray icon unavailable");
            }
        });
    }

    // ===== Bar drag-to-move (Phase E6 v22 — manual cursor-delta) =====
    // drag-start-requested (pointer-down on status pill) records the
    // anchor; drag-moved (move while pressed) moves the window by the
    // cursor delta. No WM_NCLBUTTONDOWN modal loop → Slint sees the
    // mouse-up normally → TouchArea never sticks → chips stay
    // clickable after a drag. User: "вся зона стала drag".
    {
        let weak_for_drag = overlay.as_weak();
        overlay.on_drag_start_requested(move || {
            if let Some(o) = weak_for_drag.upgrade() {
                #[cfg(target_os = "macos")]
                let _ = slint_replay::native::window::begin_drag(o.window());
                if let Ok(hwnd) = grab_hwnd(o.window()) {
                    drag_begin(hwnd);
                }
            }
        });
        let weak_for_move = overlay.as_weak();
        overlay.on_drag_moved(move || {
            if let Some(o) = weak_for_move.upgrade() {
                if let Ok(hwnd) = grab_hwnd(o.window()) {
                    drag_update(hwnd);
                }
                #[cfg(target_os = "macos")]
                {
                    let (cx, cy) = slint_replay::win32::cursor_pos();
                    let _ = slint_replay::native::window::begin_drag(o.window());
                    let _ = cx;
                    let _ = cy;
                }
            }
        });
    }

    // ===== Quit (two-step inline confirm) =====
    // The X press ARMS an inline "Quit? Yes/No" on the bar instead of
    // killing the app outright (user: "крестик моментально всё закрывает
    // без предупреждения"). A 4s timer auto-disarms so the bar doesn't
    // get stuck in the armed state if the user walks away.
    {
        let weak = overlay.as_weak();
        overlay.on_quit_clicked(move || {
            let Some(o) = weak.upgrade() else { return };
            o.set_quit_armed(true);
            // v0.8.2 (m1) — quit + restart confirms are mutually exclusive so
            // two inline "…? Yes No" prompts never share the fixed-width bar.
            o.set_restart_armed(false);
            diag!("quit armed (awaiting confirm)");
            let disarm = o.as_weak();
            Timer::single_shot(Duration::from_secs(4), move || {
                if let Some(o) = disarm.upgrade() {
                    if o.get_quit_armed() {
                        o.set_quit_armed(false);
                        diag!("quit auto-disarmed (timeout)");
                    }
                }
            });
        });
    }
    overlay.on_quit_confirm(|| {
        diag!("quit confirmed");
        let _ = slint::quit_event_loop();
    });
    {
        let weak = overlay.as_weak();
        overlay.on_quit_cancel(move || {
            if let Some(o) = weak.upgrade() {
                o.set_quit_armed(false);
            }
        });
    }

    // V0.8.0 (Поток B) — emergency restart (⟳). Two-step confirm like Quit
    // (restarting clears the current session transcript, so a stray click
    // shouldn't trigger it). On confirm: spawn the relaunch child, then quit so
    // teardown kills the (possibly hung) local-AI servers; the child waits on
    // the singleton mutex for us to exit, then comes up fresh — restoring the
    // SAME persisted settings incl. stealth (flash-free thanks to Поток C).
    {
        let weak = overlay.as_weak();
        overlay.on_restart_clicked(move || {
            let Some(o) = weak.upgrade() else { return };
            o.set_restart_armed(true);
            // v0.8.2 (m1) — mutually exclusive with the quit confirm (above).
            o.set_quit_armed(false);
            diag!("restart armed (awaiting confirm)");
            let disarm = o.as_weak();
            Timer::single_shot(Duration::from_secs(4), move || {
                if let Some(o) = disarm.upgrade() {
                    if o.get_restart_armed() {
                        o.set_restart_armed(false);
                        diag!("restart auto-disarmed (timeout)");
                    }
                }
            });
        });
    }
    {
        let weak = overlay.as_weak();
        overlay.on_restart_confirm(move || {
            if let Some(o) = weak.upgrade() {
                o.set_restart_armed(false);
            }
            diag!("restart confirmed — spawning relaunch child");
            if spawn_relaunch() {
                let _ = slint::quit_event_loop();
            } else {
                eprintln!("[overlay-host] restart aborted (could not spawn child); staying up");
            }
        });
    }
    {
        let weak = overlay.as_weak();
        overlay.on_restart_cancel(move || {
            if let Some(o) = weak.upgrade() {
                o.set_restart_armed(false);
            }
        });
    }

    // Smoke convenience: SLINT_OVERLAY_AUTO_TILE=1 spawns one tile
    // after 500 ms so screenshot scripts can verify markdown rendering
    // without driving the UI. Removable Phase 6 cleanup.
    if std::env::var("SLINT_OVERLAY_AUTO_TILE").is_ok() {
        let weak = overlay.as_weak();
        Timer::single_shot(Duration::from_millis(AUTO_TILE_DELAY_MS), move || {
            if let Some(o) = weak.upgrade() {
                o.invoke_spawn_tile_clicked();
            }
        });
    }

    // Phase E6 v13 — auto-enable sys (loopback) capture on startup.
    // User feedback: "почему каждый раз когда ты стартуешь ты не
    // прокликиваешь sys звук и не включаешь?" — every launch the
    // user had to click the sys chip manually before audio could
    // be captured, even though their use-case (interviews, Zoom,
    // YouTube prep) ALWAYS wants sys capture on. Opt-out via env
    // var SLINT_OVERLAY_NO_AUTO_SYS=1 if a future caller needs the
    // old behaviour (e.g. CI smoke runs). macOS only arms the chip here: the
    // session remains the sole Core Audio owner instead of racing a startup
    // probe for the same process tap.
    //
    if std::env::var("SLINT_OVERLAY_NO_AUTO_SYS").is_err() {
        let weak = overlay.as_weak();
        #[cfg(target_os = "macos")]
        let state_sys = state.clone();
        Timer::single_shot(Duration::from_millis(400), move || {
            if let Some(o) = weak.upgrade() {
                eprintln!("[overlay-host] auto-enabling sys capture on startup");
                #[cfg(target_os = "macos")]
                {
                    match state_sys.lock() {
                        Ok(mut state) => state.sys_active = true,
                        Err(poisoned) => poisoned.into_inner().sys_active = true,
                    }
                    o.set_sys_active(true);
                    refresh_status(&o, get_mic_active(&state_sys), true);
                }
                #[cfg(not(target_os = "macos"))]
                o.invoke_sys_toggle_clicked();
            }
        });
    }

    // V0.8.4 — Windows first launch (no completed-setup marker): auto-open the
    // setup wizard a beat after the bar is up, so the bar has pinned + realized
    // first. The wizard is created stealth-aware (centred on the picked monitor).
    // Choosing a mode creates config.json, but the pending marker keeps first-run
    // detection alive until the user explicitly finishes (D-107).
    if first_run {
        eprintln!("[overlay-host] first run detected — auto-opening setup wizard");
        let wz = wizard.clone();
        let cfg_w = cfg.clone();
        let st = settings.clone();
        let state_w = state.clone();
        let ow = overlay.as_weak();
        // Phase 1 (§5.1) — the wizard's stealth toggle re-stealths every open
        // window through this registry clone (no per-window forwarding).
        let registry_w = registry.clone();
        Timer::single_shot(Duration::from_millis(2200), move || {
            open_wizard(&wz, &cfg_w, &state_w, &ow, &st, &registry_w);
        });
    }

    // Memory Phase 1 — crash-recovery offer. A beat after the bar is up (same
    // delayed-open as the wizard, so the bar pins/realizes first), check the
    // newest journal: if the previous run ended WITHOUT a clean stop, offer to
    // carry its context forward. Skipped on first run (no prior sessions, and
    // we never want two startup windows fighting). The detection is a single
    // bounded file read on the UI thread inside the timer — cheap; nothing is
    // shown when it returns None.
    //
    // GATED OFF by default (opt-in: SLINT_OVERLAY_RECOVERY) pending the
    // recovery-sequencing fix. Regression sweep 2026-06-03 found that the scan
    // could latch onto a newly-started session, shadow a genuinely crashed prior
    // journal, and treat Quit/restart/updater exits without SessionStop as crashes.
    // Startup no longer creates a session automatically, but the remaining clean-
    // exit and newest-journal rules still need fixing before recovery is re-enabled.
    if !first_run && std::env::var("SLINT_OVERLAY_RECOVERY").is_ok() {
        let ro = recover_offer.clone();
        let cfg_r = cfg.clone();
        let events_r = events.clone();
        let rt_r = slint_rt.clone();
        let rth_r = rt_handle.clone();
        let state_r = state.clone();
        let ow_r = overlay.as_weak();
        Timer::single_shot(Duration::from_millis(2200), move || {
            match journal::find_unfinished_session_in_default_dir() {
                Some(unfinished) => {
                    // Log the LINK id + counts only — never transcript/answer text.
                    eprintln!(
                        "[overlay-host] unfinished session detected ({}): {} line(s), qa={} — offering recovery",
                        unfinished.session_id,
                        unfinished.last_lines.len(),
                        unfinished.last_qa.is_some(),
                    );
                    open_recover_offer(
                        &ro, unfinished, &cfg_r, &events_r, &rt_r, &rth_r, &state_r, &ow_r,
                    );
                }
                None => {
                    eprintln!("[overlay-host] no unfinished session to recover");
                }
            }
        });
    }

    // ===== Tray icon (hidden-to-tray) =====
    // Installed on the UI thread right before the event loop; its hidden
    // message window is pumped by the same loop. The menu is state-pulled
    // (built fresh on every right click) and every action routes through the
    // EXISTING bar callbacks below — no duplicated session lifecycle. A failed
    // install is logged and non-fatal. The bar stays usable, while its hide
    // callback refuses to strand the user without a restore surface.
    let tray_menu = Rc::new(TrayMenuWindow::new()?);
    let tray_menu_focus = Rc::new(RefCell::new(false));
    {
        use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
        use winit::event::WindowEvent;
        let menu_weak = Rc::downgrade(&tray_menu);
        let focus = tray_menu_focus.clone();
        tray_menu.window().on_winit_window_event(move |_, event| {
            let WindowEvent::Focused(focused) = event else {
                return EventResult::Propagate;
            };
            if *focused {
                *focus.borrow_mut() = true;
            } else {
                let should_hide = {
                    let mut armed = focus.borrow_mut();
                    let was_armed = *armed;
                    *armed = false;
                    was_armed
                };
                if should_hide {
                    if let Some(menu) = menu_weak.upgrade() {
                        dismiss_tray_menu(menu.as_ref(), focus.as_ref());
                    }
                }
            }
            EventResult::Propagate
        });
    }
    {
        let menu_weak = Rc::downgrade(&tray_menu);
        let focus = tray_menu_focus.clone();
        tray_menu.on_dismissed(move || {
            if let Some(menu) = menu_weak.upgrade() {
                dismiss_tray_menu(menu.as_ref(), focus.as_ref());
            }
        });
    }
    #[cfg(windows)]
    {
        let menu_weak = Rc::downgrade(&tray_menu);
        let focus = tray_menu_focus.clone();
        let weak = overlay.as_weak();
        let state_for_action = state.clone();
        let cfg_for_action = cfg.clone();
        tray_menu.on_action_selected(move |index| {
            let Some(action) = tray_menu_action(index) else {
                return;
            };
            let Some(menu) = menu_weak.upgrade() else {
                return;
            };
            tray_action_dispatch(
                action,
                &weak,
                &state_for_action,
                &cfg_for_action,
                &menu,
                &focus,
            );
        });
    }

    #[cfg(windows)]
    let _tray_handle = {
        let weak_for_tray = overlay.as_weak();
        let state_for_dispatch = state.clone();
        let cfg_for_tray = cfg.clone();
        let menu_for_tray = tray_menu.clone();
        let focus_for_tray = tray_menu_focus.clone();
        let weak_for_availability = overlay.as_weak();
        match slint_replay::tray::install(
            move |action| {
                tray_action_dispatch(
                    action,
                    &weak_for_tray,
                    &state_for_dispatch,
                    &cfg_for_tray,
                    &menu_for_tray,
                    &focus_for_tray,
                );
            },
            move |available| {
                TRAY_AVAILABLE.store(available, Ordering::Relaxed);
                if let Some(o) = weak_for_availability.upgrade() {
                    o.set_tray_available(available);
                    if !available && BAR_TRAY_HIDDEN.load(Ordering::Relaxed) {
                        restore_bar_from_tray(&weak_for_availability);
                    }
                }
            },
        ) {
            Ok(handle) => {
                diag!("tray restore surface installed");
                Some(handle)
            }
            Err(e) => {
                diag!("tray icon unavailable: {e}");
                None
            }
        }
    };

    #[cfg(target_os = "macos")]
    let status_item = Rc::new(RefCell::new(None));
    #[cfg(target_os = "macos")]
    {
        let weak_status = overlay.as_weak();
        let status_item_for_timer = status_item.clone();
        slint::Timer::single_shot(Duration::from_millis(200), move || {
            if let Some(window) = weak_status.upgrade() {
                let _ = slint_replay::native::window::configure_floating(window.window());
                match slint_replay::native::status::install(
                    window.window(),
                    sync_bar_status_visibility,
                ) {
                    Ok(item) => {
                        drop(status_item_for_timer.borrow_mut().replace(item));
                        TRAY_AVAILABLE.store(true, Ordering::Relaxed);
                        window.set_tray_available(true);
                    }
                    Err(_) => {
                        TRAY_AVAILABLE.store(false, Ordering::Relaxed);
                        window.set_tray_available(false);
                        diag!("macOS status item unavailable");
                    }
                }
            }
        });
    }

    // The Omarchy plugin's bar widget is the tray there; a second StatusNotifierItem
    // would show Suflyor twice in the Omarchy bar.
    #[cfg(feature = "remote-ui")]
    {
        TRAY_AVAILABLE.store(true, Ordering::Relaxed);
        overlay.set_tray_available(true);
    }
    #[cfg(all(target_os = "linux", not(feature = "remote-ui")))]
    let _native_status = match slint_replay::native::status::install(cfg.read().ui_is_ru()) {
        Ok(guard) => {
            TRAY_AVAILABLE.store(true, Ordering::Relaxed);
            overlay.set_tray_available(true);
            Some(guard)
        }
        Err(error) => {
            diag!("{error}");
            None
        }
    };

    #[cfg(target_os = "linux")]
    let _command_timer = {
        let weak = overlay.as_weak();
        #[cfg(feature = "remote-ui")]
        let (stealth_state, stealth_registry) = (state.clone(), registry.clone());
        let timer = Timer::default();
        timer.start(TimerMode::Repeated, Duration::from_millis(30), move || {
            if let Some(bar) = weak.upgrade() {
                for action in hotkeys::take_actions() {
                    match action.as_str() {
                        #[cfg(feature = "remote-ui")]
                        "config-reloaded" => {
                            let on = global_stealth();
                            apply_bar_stealth(&bar, &stealth_state, on);
                            stealth_registry.apply_stealth(on);
                        }
                        "ptt-mic-down" => bar.invoke_ptt_mic_pressed(),
                        "ptt-mic-up" => bar.invoke_ptt_mic_released(),
                        "ptt-sys-down" => bar.invoke_ptt_sys_pressed(),
                        "ptt-sys-up" => bar.invoke_ptt_sys_released(),
                        "show" => restore_bar_from_tray(&weak),
                        "hide" => bar.invoke_hide_to_tray_clicked(),
                        "tray-online" | "tray-offline" => {
                            let available = action == "tray-online";
                            TRAY_AVAILABLE.store(available, Ordering::Relaxed);
                            bar.set_tray_available(available);
                            if !available && BAR_TRAY_HIDDEN.load(Ordering::Relaxed) {
                                restore_bar_from_tray(&weak);
                            }
                        }
                        "settings" => bar.invoke_open_settings_clicked(),
                        "mic" => bar.invoke_mic_toggle_clicked(),
                        "system" => bar.invoke_sys_toggle_clicked(),
                        "session" => bar.invoke_timer_toggle_clicked(),
                        "pause" => bar.invoke_pause_toggle_clicked(),
                        "quit" => {
                            let _ = slint::quit_event_loop();
                        }
                        _ => {}
                    }
                }
            }
        });
        timer
    };

    // `ComponentHandle::run()` exits as soon as the last Slint window is
    // hidden. Hidden-to-tray deliberately has no visible Slint window, so keep
    // the UI thread pumping our native tray message window until an explicit
    // Quit action calls `slint::quit_event_loop()`.
    overlay.show()?;
    let result = slint::run_event_loop_until_quit();
    tile_copy::stop_read_aloud();
    // — remove the tray icon on the clean shutdown path (icon gone before
    // the process exits; a relaunch child adds its own, never a duplicate).
    #[cfg(windows)]
    drop(_tray_handle);
    #[cfg(target_os = "macos")]
    {
        let installed_status_item = status_item.borrow_mut().take();
        drop(installed_status_item);
    }
    TRAY_AVAILABLE.store(false, Ordering::Relaxed);
    #[cfg(target_os = "linux")]
    {
        #[cfg(not(feature = "remote-ui"))]
        drop(_native_status);
        slint_replay::native::desktop::close();
    }
    // All event-loop exits share the normal session stop path.
    let _ = slint_session::stop_session(slint_rt.clone(), &cfg);
    // MLX owns exactly one child and stdin pipe process-wide. Clear its
    // endpoint before the general async-runtime teardown can leave a stale
    // request route visible.
    stop_mlx_model();
    // E10.4 — kill any local-AI servers the in-app installer launched so they
    // do not outlive the app (best-effort; clean-exit path only).
    overlay_backend::local_ai::catalog::desktop::stop_locked();
    let local_ai_servers = {
        let mut s = state.lock().unwrap_or_else(|p| p.into_inner());
        std::mem::take(&mut s.local_ai_servers)
    };
    overlay_backend::local_ai::stop_managed_servers(
        &overlay_backend::local_ai::default_root(),
        local_ai_servers,
    );
    // Tokio MT-runtime drop cancels spawned tasks at their next .await
    // (NOT graceful — they don't get to finish their HTTP response).
    // shutdown_timeout gives in-flight tasks a budgeted window to wrap
    // up; UI still exits promptly if they take too long. Comment fix
    // per review-agent finding 2026-05-27 (previous comment claimed
    // unconditional graceful drop, which is wrong).
    tokio_rt.shutdown_timeout(Duration::from_secs(2));
    result
}

// `classify_ai_error` moved to slint_replay::app_state so the unit
// tests can pin the categories table without spinning up the UI.
use slint_replay::app_state::classify_ai_error;

/// Recompute status pill based on capture flags.
///
/// v0.17.1 (мега-аудит) — `mic == false` here means MUTED: the mic chip is
/// the ONLY writer of `AppState.mic_active` (since v0.13.1 it mirrors
/// `rt.mic_muted`), so any refresh while the mic is off must keep showing the
/// Open the settings window. Reuses existing instance if open.
fn stop_session_and_maybe_debrief(
    runtime: SharedSlintRuntime,
    events: Arc<dyn RuntimeEvents>,
    cfg: config::SharedConfig,
    session_id: String,
    session_secs: u64,
    runtime_handle: &tokio::runtime::Handle,
) {
    let snapshot = slint_session::stop_session(runtime, &cfg);
    eprintln!(
        "[overlay-host] session stopped — {} transcript lines snapshotted",
        snapshot.len()
    );
    events.emit("session:stopped", serde_json::Value::Null);
    slint_session::maybe_run_debrief(
        events,
        cfg,
        snapshot,
        session_id,
        session_secs * 1000,
        runtime_handle,
    );
}

#[cfg(test)]
mod mic_guard_tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)] // test asserts
    use super::try_acquire_mic;

    /// The single-mic latch is shared by all six mic consumers (PTT mic, per-tile
    /// 🎤 voice follow-up, dictation toggle, diagnostics check, wizard mic-test,
    /// Settings mic-test). No live test exercises those call sites, so this pins
    /// the primitive: one holder at a time, a rejected acquire does NOT free the
    /// holder (the `then` vs `then_some` bug — an eager guard ctor on the failed
    /// branch would `Drop` and clear `MIC_BUSY`), and the mic frees on drop.
    ///
    /// `MIC_BUSY` is a process-global static, so this is the ONLY test that may
    /// touch it; it leaves the latch free on exit for any later-running test.
    #[test]
    fn mic_guard_is_a_single_latch() {
        let g1 = try_acquire_mic();
        assert!(g1.is_some(), "first acquire on a free mic must succeed");

        let g2 = try_acquire_mic();
        assert!(g2.is_none(), "a second acquire while held must fail");

        // The failed g2 must not have released g1's lock: a third attempt while
        // g1 is still alive must STILL fail. With a `then_some` bug, g2's eager
        // temporary guard would have dropped and freed the mic, so this would
        // wrongly succeed.
        let g3 = try_acquire_mic();
        assert!(
            g3.is_none(),
            "a FAILED acquire must NOT free the held mic (then vs then_some)"
        );

        drop(g1);
        let g4 = try_acquire_mic();
        assert!(g4.is_some(), "after the holder drops, the mic is reusable");
        drop(g4);

        // Leave the global latch free (and re-confirm release worked).
        assert!(
            try_acquire_mic().is_some(),
            "the latch is free again at end of test"
        );
    }
}
