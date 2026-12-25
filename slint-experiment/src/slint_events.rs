//! Slint-binary implementation of `overlay_backend::events::RuntimeEvents`.
//!
//! This is the analog of `src-tauri/src/lib.rs::TauriEvents` — when
//! the ported overlay-backend fns (reask_last, manual_spawn_tile,
//! ask_stream_loop, run_post_meeting_debrief) call `events.emit(...)` or
//! `events.spawn_tile_full(...)`, this adapter is what receives the
//! call from the Slint binary side and updates the UI accordingly.
//!
//! Threading: trait methods can be called from ANY thread (tokio
//! worker, Slint main, std::thread). UI mutations go through
//! `slint::invoke_from_event_loop` because Slint property setters
//! must execute on the main event-loop thread. Tile-spawn requests
//! follow the same pattern — the actual `TileWindow::new()` call
//! happens inside the invoked closure.
//!
//! Channel-name routing (in `emit`):
//! - "transcript:line"  → append to overlay's transcript model.
//! - "cost:update"      → set cost_usd property.
//! - "cost:cap-hit"     → show over-budget chip.
//! - "health:update"    → update 3 health-dot states.
//! - "speech:coach"     → update WPM + filler-density labels.
//! - "tile:error"       → eprintln + (future) toast.
//! - "tile:rate-limited" → eprintln + (future) throttle indicator.
//! - "ai:event"         → streamed F9 deltas; forwarder updates the
//!   most recent in-flight tile.
//! - "meeting:ending"   → show 🏁 chip.
//! - "session:started" / "session:stopped" → toggle UI state.
//!
//! All channel names match the React-side `app.emit_to("overlay", ...)`
//! convention from `src-tauri/src/lib.rs::TauriEvents` so the ported
//! fns are oblivious to which binary they're running in.

use overlay_backend::events::{MonitorHint, RuntimeEvents, TileKind, TileSpec};
use std::sync::Arc;

/// Trait the Slint binary's main `overlay_host.rs` implements on a
/// struct that holds the `Weak<OverlayBarWindow>` + tile registry.
/// SlintEvents calls it from inside `invoke_from_event_loop` so the
/// actual UI mutations happen on the main thread.
///
/// Keeping the surface narrow lets us swap implementations in tests
/// (e.g. a recording sink that captures events for assertions) AND
/// avoid pulling Slint-generated UI types into the SlintEvents impl
/// itself (which would prevent the impl from compiling outside the
/// binary crate).
pub trait SlintUiBridge: Send + Sync {
    /// Forward a backend event to the UI thread. Implementor uses
    /// `slint::invoke_from_event_loop` to schedule the property
    /// updates on the Slint main thread.
    fn forward_event(&self, channel: String, payload: serde_json::Value);

    fn tile_request_open(&self, _label: &str) -> bool {
        true
    }

    /// Spawn a tile window matching the spec. Implementor schedules
    /// the `TileWindow::new()` call on the Slint main thread via
    /// `invoke_from_event_loop` and registers the resulting window
    /// in the tile registry. Returns the assigned label — the impl
    /// is expected to generate one synchronously (e.g. based on a
    /// shared atomic counter) since `spawn_tile_full` is sync from
    /// the caller's perspective.
    ///
    /// # Errors
    /// Returns Err with a human-readable diagnostic when the spawn
    /// can't be scheduled (Slint event-loop terminated etc.).
    fn schedule_spawn_tile(
        &self,
        spec: TileSpec,
        monitor: MonitorHint,
        stealth: bool,
        kind: TileKind,
    ) -> Result<String, String>;
}

/// `RuntimeEvents` impl that defers all UI work to a `SlintUiBridge`
/// implementor. The bridge is Arc'd because the same SlintEvents
/// instance is cloned into every spawned task / Inputs struct.
pub struct SlintEvents {
    pub bridge: Arc<dyn SlintUiBridge>,
}

impl SlintEvents {
    /// Construct from any `Arc<dyn SlintUiBridge>` impl. Typical
    /// usage from `overlay_host.rs`:
    ///
    /// ```ignore
    /// let bridge = Arc::new(OverlayBarBridge {
    ///     overlay_weak: overlay.as_weak(),
    ///     tiles: tiles.clone(),
    ///     tile_seq: Arc::new(AtomicU64::new(0)),
    /// });
    /// let events: Arc<dyn RuntimeEvents> = Arc::new(SlintEvents { bridge });
    /// ```
    #[must_use]
    pub fn new(bridge: Arc<dyn SlintUiBridge>) -> Self {
        Self { bridge }
    }
}

impl RuntimeEvents for SlintEvents {
    fn emit(&self, channel: &str, payload: serde_json::Value) {
        self.bridge.forward_event(channel.to_string(), payload);
    }

    fn tile_request_open(&self, label: &str) -> bool {
        self.bridge.tile_request_open(label)
    }

    fn spawn_tile_full(
        &self,
        spec: TileSpec,
        monitor: MonitorHint,
        stealth: bool,
        kind: TileKind,
    ) -> Result<String, String> {
        self.bridge
            .schedule_spawn_tile(spec, monitor, stealth, kind)
    }
}
