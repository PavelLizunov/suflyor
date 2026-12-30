//! Tile presentation / HiDPI placement / maximize / drag — the win32-facing
//! LEAF helpers carved out of `tile_controller.rs` (a later wave of the
//! `overlay_host.rs` modularization — see
//! `docs/overlay-host-modularization-plan.md` §5.10 and
//! `docs/overlay-host-current-review.md` §"tile_controller.rs стал новым
//! мини-монолитом").
//!
//! This module owns the per-tile window glue, none of the AI/conversation
//! machinery:
//!
//! - `present_tile_window` — show a freshly-built tile WITHOUT a stealth
//!   capture-flash (parks it off the virtual desktop first when stealth is on);
//! - `apply_tile_hwnd_with_monitor` — apply transparency + body opacity +
//!   always-on-top + stealth inheritance, then place the tile on a 2-column grid
//!   on the chosen monitor (HiDPI-aware, hard-clamped on-screen);
//! - `toggle_tile_maximize` — maximize/restore toggle that keeps the resized
//!   tile fully inside its monitor's work area;
//! - `wire_tile_drag` — seed the tile's `Theme.scheme` + wire the chrome-row
//!   cursor-delta drag callbacks;
//! - the per-spawn slot counters `TILE_SLOT_COUNTER` (grid index) and
//!   `TILE_DISPLAY_SEQ` (the tile-title #N badge).
//!
//! These reach the win32 helpers (`grab_hwnd`, `make_transparent_tile`,
//! `set_always_on_top`, `set_stealth`, `get_window_rect`, `enum_monitors`,
//! `pick_monitor`, `move_window_pos_only`, `work_area_for_window`,
//! `drag_begin`/`drag_update`), `window_lifecycle`'s process-global stealth /
//! scheme / tile-opacity (`global_stealth`, `apply_scheme_tile`, `global_scheme`,
//! `global_tile_opacity`), the Slint `TileWindow`, and the shared tuning
//! constants (`HWND_GRAB_DELAY_MS`, `TILE_DEFAULT_W`/`TILE_DEFAULT_H`) through the
//! crate-root glob below.
//!
//! NOTE (§7): the parent crate-root symbols this module references are imported
//! explicitly below.
use super::{
    apply_scheme_tile, drag_begin, drag_update, enum_monitors, get_window_rect, global_scheme,
    global_stealth, global_tile_monitor, global_tile_opacity, grab_hwnd, make_transparent_tile,
    move_window_pos_only, pick_monitor, set_always_on_top, set_platform_window_position,
    set_skip_taskbar, set_stealth, work_area_for_window, ComponentHandle, TileWindow,
    TILE_DEFAULT_H, TILE_DEFAULT_W,
};

#[cfg(all(any(windows, target_os = "macos"), not(feature = "remote-ui")))]
#[path = "tile_idle.rs"]
mod tile_idle;
#[cfg(all(any(windows, target_os = "macos"), not(feature = "remote-ui")))]
pub(super) use tile_idle::configure_native_tile_idle;

/// Atomic counter for tile-slot index — increments per spawn so
/// successive tiles distribute across a 2-column grid on the right
/// half of the chosen monitor.
pub(crate) static TILE_SLOT_COUNTER: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Monotonic counter for the tile-title #N badge. Increments per
/// spawn (never wraps) so the user can tell tiles apart in a busy
/// session. Reset only at process restart.
pub(crate) static TILE_DISPLAY_SEQ: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Monotonic per-tile id, assigned synchronously at tile creation. Used as the
/// abort-registry key INSTEAD of the HWND: `apply_tile_hwnd_with_monitor` grabs
/// the HWND on a deferred single-shot Timer, so `grab_hwnd` returns Err at spawn
/// time — keying the registry on it silently DROPPED the registration, and a
/// closed/evicted tile's request was never cancelled (the user's "+ tile" spam
/// kept the GPU busy + the queue full after close-all). A counter is ready now.
pub(crate) static TILE_ID_SEQ: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// Next synchronous tile id (set on the TileWindow's `tile-id` property AND used
/// as the abort-registry key).
pub(crate) fn next_tile_id() -> i32 {
    TILE_ID_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Maximum number of live tiles open simultaneously across all creation and
/// restore paths. Opening another tile evicts the oldest open tile first.
pub(crate) const MAX_LIVE_TILES: usize = 16;

thread_local! {
    /// Per-tile AI-task abort handles, keyed by the synchronous `tile-id` (NOT
    /// the HWND — that isn't realized yet at spawn time). A tile close / "close
    /// all" / cap-eviction aborts its in-flight llama request so the GPU isn't
    /// left generating for a CLOSED tile — the stress-test bug where spamming +
    /// closing tiles left the model "thinking". UI-thread only (every tile spawn
    /// + close path runs on the Slint main thread), so a plain thread_local +
    /// RefCell is race-free.
    ///
    /// An empty entry owns prompt preparation before its task is registered.
    /// Removing it on close also prevents a late callback from starting work.
    static TILE_STREAMS: std::cell::RefCell<
        std::collections::HashMap<i32, Option<tokio::task::AbortHandle>>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());

    /// Per-tile term-definition lookup abort handles, keyed by `tile-id`.
    /// Separate from the primary answer stream so clicking or closing a term
    /// aborts only the term request while tile close/eviction/close-all aborts both.
    static TILE_TERM_STREAMS: std::cell::RefCell<
        std::collections::HashMap<i32, tokio::task::AbortHandle>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());

    /// Shared bridge owner used when a live-tile cap eviction cancels an older tile.
    static TILE_EVICT_BRIDGE: std::cell::RefCell<std::sync::Weak<super::OverlayBarBridge>> =
        const { std::cell::RefCell::new(std::sync::Weak::new()) };
}

pub(crate) fn register_tile_evict_bridge(bridge: &std::sync::Arc<super::OverlayBarBridge>) {
    TILE_EVICT_BRIDGE.with(|slot| {
        *slot.borrow_mut() = std::sync::Arc::downgrade(bridge);
    });
}

/// Register a tile's in-flight term-definition task. Rejects (and aborts) tasks
/// for closed tiles and supersedes any earlier term lookup on the same tile.
pub(crate) fn register_tile_term_stream(tile_id: i32, handle: tokio::task::AbortHandle) {
    if tile_id < 0 || !tile_request_open(tile_id) {
        handle.abort();
        return;
    }
    TILE_TERM_STREAMS.with(|m| {
        if let Some(old) = m.borrow_mut().insert(tile_id, handle) {
            old.abort();
        }
    });
}

pub(super) fn tile_term_task_is_current(tile_id: i32, task: tokio::task::Id) -> bool {
    TILE_TERM_STREAMS.with(|streams| {
        streams
            .borrow()
            .get(&tile_id)
            .is_some_and(|handle| handle.id() == task)
    })
}

/// Abort + forget any in-flight term-definition lookup for `tile_id`.
pub(crate) fn abort_tile_term_stream(tile_id: i32) {
    if tile_id < 0 {
        return;
    }
    TILE_TERM_STREAMS.with(|m| {
        if let Some(h) = m.borrow_mut().remove(&tile_id) {
            h.abort();
        }
    });
}

/// Register a tile's in-flight AI task so closing the tile can abort it. Keyed
/// by the synchronous `tile-id`. Replaces (and aborts) any previous handle for
/// the same id — a tile only has one request at a time. No-op for an unset id.
pub(crate) fn register_tile_stream(tile_id: i32, handle: tokio::task::AbortHandle) {
    if tile_id < 0 {
        return;
    }
    TILE_STREAMS.with(|m| {
        let mut streams = m.borrow_mut();
        if let Some(slot) = streams.get_mut(&tile_id) {
            if let Some(old) = slot.replace(handle) {
                old.abort();
            }
        } else {
            handle.abort();
        }
    });
}

/// An undo may reopen the same card before a completed task reaches the UI.
pub(crate) fn tile_task_is_current(tile_id: i32, task: tokio::task::Id) -> bool {
    TILE_STREAMS.with(|streams| {
        matches!(streams.borrow().get(&tile_id), Some(Some(handle)) if handle.id() == task)
    })
}

/// Abort + forget the AI task for ONE tile (its close handler / cap-eviction).
/// No-op for an unset id (-1) or a tile with no in-flight request.
pub(crate) fn abort_tile_stream(tile_id: i32) {
    if tile_id < 0 {
        return;
    }
    abort_tile_term_stream(tile_id);
    TILE_STREAMS.with(|m| {
        if let Some(Some(h)) = m.borrow_mut().remove(&tile_id) {
            h.abort();
        }
    });
}

/// Abort + forget EVERY registered tile AI task (call from "close all"). Frees
/// the GPU the moment the screen is cleared instead of letting orphaned
/// requests drain to completion.
pub(crate) fn abort_all_tile_streams() {
    TILE_TERM_STREAMS.with(|m| {
        for (_, h) in m.borrow_mut().drain() {
            h.abort();
        }
    });
    TILE_STREAMS.with(|m| {
        for (_, h) in m.borrow_mut().drain() {
            if let Some(h) = h {
                h.abort();
            }
        }
    });
}

fn evict_one_tile(dropped: TileWindow) {
    let bridge = TILE_EVICT_BRIDGE.with(|slot| slot.borrow().upgrade());
    if let Some(bridge) = bridge {
        bridge.cancel_tile_request(&dropped);
        bridge.drop_conversation(dropped.get_convo_id());
    } else {
        abort_tile_stream(dropped.get_tile_id());
        super::stop_if_speaking(&dropped);
    }
    let _ = dropped.hide();
    slint_replay::win32::force_hide(dropped.window());
}

/// Evict oldest open tiles until fewer than `MAX_LIVE_TILES` remain, cancelling
/// any in-flight AI/term/speech work and dropping conversations for each evicted tile.
pub(crate) fn evict_live_tiles_for_capacity(
    tiles: &super::TileWindows,
    overlay: &slint::Weak<super::OverlayBarWindow>,
) {
    let mut evicted = false;
    while tiles.borrow().len() >= MAX_LIVE_TILES {
        let dropped = tiles.borrow_mut().remove(0);
        evict_one_tile(dropped);
        evicted = true;
        eprintln!("[overlay-host] live tile cap hit (>= {MAX_LIVE_TILES}) — dropping oldest");
    }
    if evicted {
        super::refresh_open_tiles(overlay, tiles);
    }
}

/// Unified live-tile registration path: enforces `MAX_LIVE_TILES` across every
/// spawn and restore entrypoint before adding `tile`, then refreshes the bar chip.
pub(crate) fn push_live_tile(
    tiles: &super::TileWindows,
    tile: TileWindow,
    overlay: &slint::Weak<super::OverlayBarWindow>,
) {
    evict_live_tiles_for_capacity(tiles, overlay);
    tiles.borrow_mut().push(tile);
    super::refresh_open_tiles(overlay, tiles);
}

pub(crate) fn tile_request_open(tile_id: i32) -> bool {
    TILE_STREAMS.with(|m| m.borrow().contains_key(&tile_id))
}

pub(crate) fn open_tile_request(tile_id: i32) {
    TILE_STREAMS.with(|m| {
        m.borrow_mut().entry(tile_id).or_insert(None);
    });
}

/// Pure cascade-generation clamp: how many cascade steps a tile may take before
/// pinning at the last in-band position, so a runaway `raw_seq` (long session /
/// spam burst — raw_seq climbs even while MAX_LIVE_TILES caps the OPEN count) can
/// never march a tile off the work-area's left/bottom edge. Extracted pure for
/// the `cascade_clamp_pins_in_band` test (guards the stress-test regression).
#[allow(clippy::too_many_arguments)]
fn cascade_cycle(
    raw_seq: usize,
    total_slots: usize,
    x_base: i32,
    y_base: i32,
    mon_left: i32,
    mon_bottom: i32,
    real_h: i32,
    cascade_dx: i32,
    cascade_dy: i32,
) -> usize {
    let max_cycle_x = ((x_base - (mon_left + 8)).max(0) / cascade_dx) as usize;
    let max_cycle_y = ((mon_bottom - real_h - 8 - y_base).max(0) / cascade_dy) as usize;
    (raw_seq / total_slots.max(1)).min(max_cycle_x.min(max_cycle_y))
}

/// Phase E6 v17 — maximize toggle helper. User: "нет функционала
/// развернуть, нужно отдельной кнопкой или даб-кликом". Maximized
/// tile is 800×600 (~1.7× default); restored back to 460×360. Uses
/// Win32 SetWindowPos with current position so the tile expands in
/// place from its top-left corner. Flips tile.tile-maximized so the
/// button glyph updates.
pub(crate) fn toggle_tile_maximize(hwnd: slint_replay::win32::HWND, tile: &TileWindow) {
    // Phase E6 v18 fix — use Slint's window().set_size() not raw
    // Win32 SetWindowPos. SetWindowPos resized the OS window but
    // left Slint's layout pass thinking the size was still 460×360
    // → chrome buttons (pin/max/X) stayed at old logical positions
    // → user clicks hit dead space. set_size goes through the Slint
    // engine which both updates the OS window AND re-runs layout.
    // Fixes: "когда я развернул окно, другой его функционал завис".
    let new = !tile.get_tile_maximized();
    let (w, h): (f32, f32) = if new { (800.0, 600.0) } else { (460.0, 360.0) };
    tile.window().set_size(slint::LogicalSize::new(w, h));
    tile.set_tile_maximized(new);

    // Phase E6 v45 — keep the resized tile fully on-screen. Growing in
    // place from the top-left pushed tiles near a screen edge/corner off
    // the monitor (user: "тайл у угла раскрывается за экран"). Windows native
    // rects use physical pixels; AppKit/CoreGraphics geometry uses points.
    #[cfg(windows)]
    let scale = tile.window().scale_factor();
    #[cfg(not(windows))]
    let scale = 1.0_f32;
    let pw = (w * scale) as i32;
    let ph = (h * scale) as i32;
    // Clamp against the WORK AREA (monitor minus taskbar) of the tile's
    // own monitor so a maximized tile near an edge/corner stays fully
    // visible AND its bottom row (the follow-up input) clears the taskbar.
    if let (Ok((x, y, _r, _b)), Some(m)) = (get_window_rect(hwnd), work_area_for_window(hwnd)) {
        let mut nx = x;
        let mut ny = y;
        // Pull the right/bottom edges inside first, then guarantee the
        // top-left stays visible (matters if the tile is wider/taller
        // than the work area — keep the top-left corner reachable).
        if nx + pw > m.right {
            nx = m.right - pw;
        }
        if ny + ph > m.bottom {
            ny = m.bottom - ph;
        }
        if nx < m.left {
            nx = m.left;
        }
        if ny < m.top {
            ny = m.top;
        }
        if nx != x || ny != y {
            let _ = move_window_pos_only(hwnd, nx, ny);
            #[cfg(target_os = "macos")]
            set_platform_window_position(tile.window(), nx, ny);
        }
    }
    diag!("tile maximized -> {new} (logical {w}x{h}, native {pw}x{ph})");
}

/// Wire the chrome-row drag callbacks on a tile so the user can move
/// it by pressing+dragging the title area. Phase E6 v22 — manual
/// cursor-delta drag (drag_begin on down, drag_update on move-while-
/// pressed). REPLACES the old WM_NCLBUTTONDOWN modal system-drag
/// which consumed the mouse-up before Slint saw it, leaving the
/// TouchArea stuck "pressed" → tile became undraggable/unclickable.
/// User: "вызванный тайл завис, двигается но ничего не прожимается".
pub(crate) fn wire_tile_drag(tile: &TileWindow) {
    if tile.get_tile_id() < 0 {
        tile.set_tile_id(next_tile_id());
    }
    open_tile_request(tile.get_tile_id());
    let weak = tile.as_weak();
    tile.on_pin_clicked(move || {
        if let Some(t) = weak.upgrade() {
            t.set_pinned(!t.get_pinned());
        }
    });
    let weak = tile.as_weak();
    tile.on_maximize_clicked(move || {
        if let Some(t) = weak.upgrade() {
            if let Ok(hwnd) = grab_hwnd(t.window()) {
                toggle_tile_maximize(hwnd, &t);
            }
        }
    });
    // Seed this tile's Theme global from the process-global scheme. Called on
    // every tile-creation path, so newly-spawned tiles inherit the live choice
    // without threading the value through 5 call sites.
    apply_scheme_tile(tile, global_scheme());
    let weak = tile.as_weak();
    tile.on_drag_start_requested(move || {
        if let Some(t) = weak.upgrade() {
            #[cfg(target_os = "macos")]
            let _ = slint_replay::native::window::begin_drag(t.window());
            if let Ok(hwnd) = grab_hwnd(t.window()) {
                drag_begin(hwnd);
            }
        }
    });
    let weak_move = tile.as_weak();
    tile.on_drag_moved(move || {
        if let Some(t) = weak_move.upgrade() {
            if let Ok(hwnd) = grab_hwnd(t.window()) {
                drag_update(hwnd);
            }
        }
    });
    // C (ТЗ 2026-07-02) — every tile that can render code gets the per-code-block
    // copy button wired here: this is the single hook every tile-creation path
    // (F9 / PTT / vision / content) calls, so no site can miss it.
    super::tile_copy::wire_code_copy(tile);
    // A2 (ТЗ 2026-07-02) — same universal hook wires the per-block «⭐ В память»
    // mark → save flow (toggle / save / cancel).
    super::tile_copy::wire_block_capture(tile);
}

/// Apply transparency + position tile on the appropriate monitor.
///
/// Show a freshly-built tile WITHOUT a stealth capture-flash.
///
/// Bug: under stealth, every tile used to be `show()`n on-screen at winit's
/// default position and only stealthed ~200 ms later (WDA_EXCLUDEFROMCAPTURE
/// needs a realized HWND — see `apply_tile_hwnd_with_monitor`). For that gap the
/// tile was fully capturable, so a screen-share saw a ~0.1 s flash of the tile.
///
/// Fix: when stealth is on, park the window OFF the virtual desktop BEFORE its
/// first frame, so winit realizes the HWND off-screen and the tile is never
/// composited onto a real monitor. `apply_tile_hwnd_with_monitor` then applies
/// WDA *before* it moves the tile on-screen, so the first on-screen frame is
/// already excluded from capture. Same pattern the persistent capture overlay
/// uses. When stealth is off there's nothing to hide, so show normally.
pub(crate) fn present_tile_window(tile: &TileWindow) {
    // G1 — layout-independent Ctrl+C/V/X/A/Z/Y for the tile's editable fields (capture
    // editor + follow-up LineEdit) and copy/select-all on the read-only answer text.
    #[cfg(not(all(any(windows, target_os = "macos"), not(feature = "remote-ui"))))]
    crate::kbd_shortcuts::install(tile.window());
    if global_stealth() {
        set_platform_window_position(tile.window(), -32000, -32000);
    }
    let _ = tile.show();
    #[cfg(all(any(windows, target_os = "macos"), not(feature = "remote-ui")))]
    tile_idle::install(tile);
}

/// Phase E6 fix v2 (2026-05-27): previous "right-edge stack" math
/// overflowed monitor.bottom after ~slot 2 (tile_h+12 × N > screen
/// height) → user complaint "тайлы уходят за экран". Now uses a
/// 2-column × dynamic-rows grid with hard clamps to monitor bounds.
/// Pre-port React/Tauri used src-tauri's tile.rs::grid_position
/// (~80 LOC of layered math); this is a simpler 2-col wrap that
/// fits on any landscape monitor without overflow.
pub(crate) fn apply_tile_hwnd_with_monitor(tile: &TileWindow) {
    // Phase E6 v36 — every spawn path funnels through here, so this is
    // the one place to apply the saved tile body opacity. Without this,
    // only tiles that existed when the Settings slider moved went
    // transparent; freshly spawned tiles reset to opaque (user bug
    // report). Set synchronously on the passed handle so it takes
    // effect on the first painted frame.
    tile.set_body_opacity(global_tile_opacity());

    // A retry belongs to the same tile, even if another tile opens in between.
    let placement_slot = std::cell::OnceCell::new();
    let attempt = std::rc::Rc::new(move |t: &TileWindow| {
        // A close/drop before delayed native setup must stay hidden.
        if !t.window().is_visible() {
            return true;
        }
        let Ok(hwnd) = grab_hwnd(t.window()) else {
            return false;
        };

        // Answer tiles need per-pixel alpha and receive mouse input for
        // the chrome buttons and title-row drag.
        let _ = make_transparent_tile(hwnd);
        let _ = set_skip_taskbar(hwnd, true);

        // Phase E6 v5 — Slint's `always-on-top: true` declaration is
        // applied at window creation but doesn't reliably translate
        // to HWND_TOPMOST on Windows + winit + skia. Explicitly set
        // HWND_TOPMOST so tile windows sit above Explorer / desktop
        // / browser windows and the user can interact with them.
        // Without this, clicks land on whatever non-topmost window
        // is at the pixel under the tile.
        // Linux applies the pin and capture exclusion together with the move
        // in `place_tile`, in one compositor request.
        if !cfg!(target_os = "linux") {
            let _ = set_always_on_top(hwnd, true);

            // #111 — inherit stealth: a tile spawned while stealth is on must
            // also be excluded from screen capture (the toggle only covered tiles
            // that already existed). No-op when stealth is off. I1: a failed
            // exclusion is logged, never silently swallowed — the tile stays
            // capturable and the user must be able to diagnose it.
            if global_stealth() {
                match set_stealth(hwnd, global_stealth()) {
                    Ok(()) => t.set_stealth_state(1),
                    Err(e) => {
                        diag!("[overlay-host] tile stealth apply failed (tile stays capturable): {e}");
                        t.set_stealth_state(2);
                    }
                }
            } else {
                t.set_stealth_state(0);
            }
        }

        // Phase E6 fix v3 — read the ACTUAL physical window size that
        // Slint produced (HiDPI-aware), then place using that real
        // width so the right-edge alignment is accurate. Previous
        // version forced TILE_DEFAULT_W (460 raw pixels) which
        // overrode Slint's logical-to-physical scaling and made
        // tile content overflow the dark fill area on 125% scaling.
        let (_cur_x, _cur_y, real_w, real_h) =
            get_window_rect(hwnd).unwrap_or((0, 0, TILE_DEFAULT_W, TILE_DEFAULT_H));

        let monitors = enum_monitors();
        // Honour the user's monitor pin (Settings ▸ tile placement) by matching
        // its saved top-left; fall back to pick_monitor (auto) when unset or the
        // pinned display is unplugged (not found) — never an off-screen tile.
        let pinned = global_tile_monitor()
            .and_then(|(l, t)| monitors.iter().find(|m| m.left == l && m.top == t).copied());
        if let Some(mon) = pinned.or_else(|| pick_monitor(&monitors)) {
            let gap_x: i32 = 12;
            let gap_y: i32 = 12;
            let scale = if cfg!(windows) {
                t.window().scale_factor().max(1.0)
            } else {
                1.0
            };
            // Reserve space below the actual overlay bar when the bar is on the
            // same monitor so new tiles never cover the live transcript preview
            // or stealth warning banner (at 125–200% DPI or on narrow screens).
            let mut top_margin: i32 = (80.0 * scale).round() as i32;
            if let Some((bx, by, bw, bh)) = super::bar_tray::recorded_bar_rect() {
                let bar_center_x = bx + bw / 2;
                let bar_center_y = by + bh / 2;
                if bar_center_x >= mon.left
                    && bar_center_x < mon.right
                    && bar_center_y >= mon.top
                    && bar_center_y < mon.bottom
                {
                    let bar_clearance = (by + bh - mon.top) + (8.0 * scale).round() as i32;
                    top_margin = top_margin.max(bar_clearance);
                }
            }
            let right_margin: i32 = 20;

            let mut real_w = real_w;
            let mut real_h = real_h;
            let max_tile_h = mon.height().saturating_sub(top_margin + 8);
            let min_tile_h = (200.0 * scale).round() as i32;
            if max_tile_h >= min_tile_h && real_h > max_tile_h {
                real_h = max_tile_h;
                #[cfg(windows)]
                t.window()
                    .set_size(slint::PhysicalSize::new(real_w.max(1) as u32, real_h.max(1) as u32));
                #[cfg(not(windows))]
                t.window()
                    .set_size(slint::LogicalSize::new(real_w.max(1) as f32, real_h.max(1) as f32));
            }
            let max_tile_w = mon.width().saturating_sub(16);
            let min_tile_w = (360.0 * scale).round() as i32;
            if max_tile_w >= min_tile_w && real_w > max_tile_w {
                real_w = max_tile_w;
                #[cfg(windows)]
                t.window()
                    .set_size(slint::PhysicalSize::new(real_w.max(1) as u32, real_h.max(1) as u32));
                #[cfg(not(windows))]
                t.window()
                    .set_size(slint::LogicalSize::new(real_w.max(1) as f32, real_h.max(1) as f32));
            }

            let usable_h = mon.height().saturating_sub(top_margin + 20);
            let rows = ((usable_h + gap_y) / (real_h + gap_y)).max(1) as usize;
            let cols: usize = 2;
            let total_slots = rows * cols;

            // Phase E6 v9 — cascade-offset on wrap. Previously
            // `slot = COUNTER % total_slots` made the 5th+ tile land
            // ON TOP of the 1st tile, etc. User complaint: "потом
            // они начали друг на друга прыгать". Now: track which
            // cycle (wraparound generation) we're on, and offset
            // every wrapped tile by (cascade_dx, cascade_dy) per
            // cycle — visually a stagger like macOS cascade-windows.
            // Hard clamps still prevent off-screen.
            let raw_seq = *placement_slot.get_or_init(|| {
                TILE_SLOT_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            });
            let slot = raw_seq % total_slots;
            let cascade_dx: i32 = 32;
            let cascade_dy: i32 = 24;
            let row = slot / cols;
            let col = slot % cols;

            let x_outer = mon.left + mon.width() - real_w - right_margin;
            let x_inner = x_outer - real_w - gap_x;
            let x_base = if col == 0 { x_inner } else { x_outer };
            let y_base = mon.top + top_margin + (row as i32) * (real_h + gap_y);

            // Cascade offset grows leftward + downward so wrapped tiles peek out
            // from under their first-cycle siblings (negative dx because the
            // right cluster is already at the right edge). The cascade GENERATION
            // is clamped to the room that actually fits the work-area, so a long
            // session or a spam burst (raw_seq keeps climbing even while
            // MAX_LIVE_TILES caps the OPEN count) can never march a tile off the
            // left/bottom edge — it pins at the last in-band step. Cross-burst
            // marching is separately fixed by resetting TILE_SLOT_COUNTER when the
            // last tile closes (see refresh_open_tiles).
            let cycle = cascade_cycle(
                raw_seq,
                total_slots,
                x_base,
                y_base,
                mon.left,
                mon.bottom,
                real_h,
                cascade_dx,
                cascade_dy,
            );

            let x = x_base - (cycle as i32) * cascade_dx;
            let y = y_base + (cycle as i32) * cascade_dy;

            // Hard clamp so a tile can never land off-screen even if
            // monitor enum returned weird coordinates (portrait
            // secondary at negative x). The max bound is `.max()`'d with the
            // min so a tile WIDER/TALLER than the monitor (possible on the
            // 1200px portrait secondary, or under heavy DPI) can't make
            // max < min and panic `i32::clamp` — it just pins to the top-left
            // margin instead of crashing.
            let x_min = mon.left + 8;
            let x_max = (mon.right - real_w - 8).max(x_min);
            let y_min = if mon.top + top_margin + real_h + 8 <= mon.bottom {
                mon.top + top_margin
            } else {
                mon.top + 8
            };
            let y_max = (mon.bottom - real_h - 8).max(y_min);
            let x_clamped = x.clamp(x_min, x_max);
            let y_clamped = y.clamp(y_min, y_max);

            eprintln!(
                "[overlay-host] tile placement: monitor=({},{},{},{}) real_size=({},{}) slot={} cycle={} row={} col={} pos=({},{})",
                mon.left, mon.top, mon.right, mon.bottom,
                real_w, real_h, slot, cycle, row, col, x_clamped, y_clamped,
            );
            // Move-only — preserve Slint's natural size so HiDPI
            // rendering stays correct (text fills the dark fill area
            // instead of overflowing).
            place_tile(t, hwnd, x_clamped, y_clamped)
        } else {
            // No monitor from pick_monitor (degenerate — no primary display).
            // A stealth-parked tile would otherwise stay off the virtual desktop
            // (permanently invisible), so bring it back to a safe on-screen spot.
            eprintln!("[overlay-host] tile placement: no monitor from pick_monitor — fallback to (100, 100)");
            place_tile(t, hwnd, 100, 100)
        }
    });
    let fallback = std::rc::Rc::new(|t: &TileWindow| {
        if t.window().is_visible() {
            diag!("[overlay-host] tile native setup failed after realization retries");
        }
    });
    super::realize_with_retries(tile, attempt, fallback);
}

/// A tile owns the callback. A weak list avoids keeping every other tile alive.
/// The sequence remains valid even after the native window has gone away.
pub(crate) fn wire_tile_close(
    tile: &TileWindow,
    tiles: &super::TileWindows,
    overlay: &slint::Weak<super::OverlayBarWindow>,
    retire: impl Fn(TileWindow) + 'static,
) {
    let weak = tile.as_weak();
    let tiles = std::rc::Rc::downgrade(tiles);
    let overlay = overlay.clone();
    tile.on_close_clicked(move || {
        let Some(tile) = weak.upgrade() else { return };
        let sequence = tile.get_sequence();
        let _ = tile.hide();
        slint_replay::win32::force_hide(tile.window());
        if let Some(tiles) = tiles.upgrade() {
            tiles
                .borrow_mut()
                .retain(|item| item.get_sequence() != sequence);
            super::refresh_open_tiles(&overlay, &tiles);
        }
        retire(tile);
    });
}

pub(crate) fn wire_answer_close(
    tile: &TileWindow,
    bridge: &std::sync::Arc<super::OverlayBarBridge>,
    tiles: &super::TileWindows,
) {
    let owner = bridge.clone();
    wire_tile_close(tile, tiles, &bridge.overlay_weak, move |tile| {
        owner.cancel_tile_request(&tile);
        owner.drop_conversation(tile.get_convo_id());
    });
}

/// Put a realized tile at (x, y). On Linux the move, pin and capture exclusion
/// go in one compositor request: each separate `hyprctl` round trip kept a new
/// tile centred for seconds on a busy compositor. I1 still holds there — a
/// failed exclusion is logged, never silently swallowed.
fn place_tile(t: &TileWindow, hwnd: slint_replay::win32::HWND, x: i32, y: i32) -> bool {
    #[cfg(target_os = "linux")]
    {
        let stealth = global_stealth();
        let mut stealth_ok = !stealth;
        let placed = wayland_tile_placed(
            slint_replay::native::window::arrange(hwnd.0, x, y, stealth),
            || {
                grab_hwnd(t.window())
                    .and_then(|fresh| move_window_pos_only(fresh, x, y))
                    .is_ok()
            },
            || {
                let matched = slint_replay::native::window::exclusion(hwnd.0).ok() == Some(stealth);
                stealth_ok = matched;
                matched
            },
        );
        t.set_stealth_state(if !stealth {
            0
        } else if stealth_ok {
            1
        } else {
            2
        });
        placed
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = move_window_pos_only(hwnd, x, y);
        set_platform_window_position(t.window(), x, y);
        true
    }
}

#[cfg(any(target_os = "linux", test))]
fn wayland_tile_placed(
    arranged: Result<(), Box<dyn std::error::Error>>,
    move_only: impl FnOnce() -> bool,
    exclusion_matches: impl FnOnce() -> bool,
) -> bool {
    if let Err(error) = arranged {
        diag!("[overlay-host] tile arrangement failed: {error}");
        return move_only();
    }
    if !exclusion_matches() {
        diag!(
            "[overlay-host] tile stealth apply failed (tile stays capturable): readback mismatch"
        );
    }
    true
}

// Tests live at the END of the module (clippy::items_after_test_module, denied
// under -D warnings on clippy 1.96+): a `#[cfg(test)] mod` must not be followed
// by production items.
#[cfg(test)]
mod cascade_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn wayland_retries_only_when_both_placement_attempts_fail() {
        for moved in [false, true] {
            assert_eq!(
                wayland_tile_placed(
                    Err("compositor unavailable".into()),
                    || moved,
                    || panic!("no readback after a failed arrangement"),
                ),
                moved
            );
        }
        for verified in [false, true] {
            assert!(wayland_tile_placed(
                Ok(()),
                || panic!("successful placement must not move twice"),
                || verified,
            ));
        }
    }

    #[cfg(not(feature = "remote-ui"))]
    #[test]
    fn closing_a_hidden_tile_retires_only_its_request_and_updates_the_bar() {
        use std::{cell::RefCell, rc::Rc};
        i_slint_backend_testing::init_no_event_loop();
        let bar = crate::OverlayBarWindow::new().unwrap();
        let tiles = Rc::new(RefCell::new(Vec::new()));
        for sequence in [101, 102] {
            let tile = TileWindow::new().unwrap();
            tile.set_sequence(sequence);
            tile.set_tile_id(next_tile_id());
            open_tile_request(tile.get_tile_id());
            wire_tile_close(&tile, &tiles, &bar.as_weak(), |t| {
                abort_tile_stream(t.get_tile_id())
            });
            tiles.borrow_mut().push(tile);
        }
        assert_eq!(Rc::strong_count(&tiles), 1);
        let first = tiles.borrow()[0].clone_strong();
        let last = tiles.borrow()[1].clone_strong();
        first.invoke_close_clicked();
        assert!(!tile_request_open(first.get_tile_id()));
        assert!(tile_request_open(last.get_tile_id()));
        assert_eq!(tiles.borrow()[0].get_sequence(), 102);
        assert_eq!(bar.get_open_tiles(), 1);
        last.invoke_close_clicked();
        assert_eq!(bar.get_open_tiles(), 0);
        assert!(tiles.borrow().is_empty());
    }

    #[tokio::test]
    async fn closed_tiles_abort_active_queued_and_late_registered_tasks_independently() {
        let first = next_tile_id();
        let second = next_tile_id();
        open_tile_request(first);
        open_tile_request(second);
        let pending = || tokio::spawn(std::future::pending::<()>());
        let a = pending();
        let b = pending();
        register_tile_stream(first, a.abort_handle());
        register_tile_stream(second, b.abort_handle());
        let a_id = a.id();
        assert!(tile_task_is_current(first, a_id));
        assert!(!tile_task_is_current(first, b.id()));
        abort_tile_stream(first);
        assert!(a.await.unwrap_err().is_cancelled());
        assert!(
            !b.is_finished(),
            "closing one tile must preserve another question"
        );
        assert!(!tile_request_open(first));
        let late = pending();
        register_tile_stream(first, late.abort_handle());
        assert!(
            late.await.unwrap_err().is_cancelled(),
            "closed prompt callback cannot restart work"
        );
        open_tile_request(first);
        assert!(!tile_task_is_current(first, a_id));
        abort_all_tile_streams();
        assert!(b.await.unwrap_err().is_cancelled());
        assert!(!tile_request_open(second));
    }

    #[tokio::test]
    async fn term_stream_aborts_on_tile_close_close_all_and_rejects_late_registration() {
        let first = next_tile_id();
        let second = next_tile_id();
        open_tile_request(first);
        open_tile_request(second);

        let term_a = tokio::spawn(std::future::pending::<()>());
        let term_b = tokio::spawn(std::future::pending::<()>());
        register_tile_term_stream(first, term_a.abort_handle());
        register_tile_term_stream(second, term_b.abort_handle());

        // Superseding a term lookup on the same tile cancels the previous one.
        let term_a2 = tokio::spawn(std::future::pending::<()>());
        register_tile_term_stream(first, term_a2.abort_handle());
        assert!(!tile_term_task_is_current(first, term_a.id()));
        let second_term_id = term_a2.id();
        assert!(tile_term_task_is_current(first, second_term_id));
        assert!(term_a.await.unwrap_err().is_cancelled());

        // Closing the tile aborts its active term task without touching other tiles.
        abort_tile_stream(first);
        assert!(term_a2.await.unwrap_err().is_cancelled());
        assert!(!term_b.is_finished());

        // A late term registration for a closed tile is immediately cancelled.
        let late = tokio::spawn(std::future::pending::<()>());
        register_tile_term_stream(first, late.abort_handle());
        assert!(late.await.unwrap_err().is_cancelled());

        open_tile_request(first);
        assert!(!tile_term_task_is_current(first, second_term_id));
        assert!(tile_term_task_is_current(second, term_b.id()));

        // Close-all cancels remaining term tasks too.
        abort_all_tile_streams();
        assert!(term_b.await.unwrap_err().is_cancelled());
    }

    #[cfg(not(feature = "remote-ui"))]
    #[tokio::test]
    async fn push_live_tile_enforces_cap_and_cancels_evicted_tile_work() {
        use std::{cell::RefCell, rc::Rc};
        i_slint_backend_testing::init_no_event_loop();
        let bar = crate::OverlayBarWindow::new().unwrap();
        let tiles: super::super::TileWindows = Rc::new(RefCell::new(Vec::new()));
        let mut main_tasks = Vec::new();
        let mut term_tasks = Vec::new();

        for i in 0..(MAX_LIVE_TILES + 2) {
            let tile = TileWindow::new().unwrap();
            let id = next_tile_id();
            tile.set_sequence((i + 1) as i32);
            tile.set_tile_id(id);
            open_tile_request(id);
            let main_task = tokio::spawn(std::future::pending::<()>());
            let term_task = tokio::spawn(std::future::pending::<()>());
            register_tile_stream(id, main_task.abort_handle());
            register_tile_term_stream(id, term_task.abort_handle());
            main_tasks.push(main_task);
            term_tasks.push(term_task);
            push_live_tile(&tiles, tile, &bar.as_weak());
        }

        assert_eq!(tiles.borrow().len(), MAX_LIVE_TILES);
        assert_eq!(bar.get_open_tiles(), MAX_LIVE_TILES as i32);
        assert_eq!(tiles.borrow()[0].get_sequence(), 3);

        // The two oldest evicted tiles had both main and term tasks aborted.
        let evicted_main: Vec<_> = main_tasks.drain(..2).collect();
        let evicted_term: Vec<_> = term_tasks.drain(..2).collect();
        for task in evicted_main.into_iter().chain(evicted_term) {
            assert!(task.await.unwrap_err().is_cancelled());
        }
        // Surviving tiles keep their tasks live until cleaned up.
        for task in main_tasks.iter().chain(term_tasks.iter()) {
            assert!(!task.is_finished());
        }
        abort_all_tile_streams();
        for task in main_tasks.into_iter().chain(term_tasks) {
            assert!(task.await.unwrap_err().is_cancelled());
        }
    }

    #[test]
    fn cascade_clamp_pins_in_band() {
        let (dx, dy) = (32, 24);
        // 1920×1080 primary, mon_left=0, tile 360 tall, x_base near the right
        // edge (1400), y_base 100. x-room 1392 -> max_cycle_x 43; y-room 612 ->
        // max_cycle_y 25; tighter axis = 25.
        // A runaway raw_seq must PIN at 25, not march off-screen.
        assert_eq!(
            cascade_cycle(100_000, 10, 1400, 100, 0, 1080, 360, dx, dy),
            25
        );
        // raw_seq below total_slots -> first batch, cycle 0.
        assert_eq!(cascade_cycle(5, 10, 1400, 100, 0, 1080, 360, dx, dy), 0);
        // Mid-range raw_seq stays at its natural (in-band) cycle.
        assert_eq!(cascade_cycle(25, 10, 1400, 100, 0, 1080, 360, dx, dy), 2);
    }
}
