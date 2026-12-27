//! The host bridge posts property changes to the Slint event loop and queues
//! tile requests separately. The UI timer creates each tile from that queue.

use overlay_backend::events::{MonitorHint, RuntimeEvents, TileKind, TileScope, TileSpec};
use std::sync::Arc;

/// Implementations receive calls from both the UI thread and worker tasks.
pub trait SlintUiBridge: Send + Sync {
    /// Forward a backend event to the UI thread. Implementor uses
    /// `slint::invoke_from_event_loop` to schedule the property
    /// updates on the Slint main thread.
    fn forward_event(&self, channel: String, payload: serde_json::Value);

    fn tile_request_open(&self, _label: &str) -> bool {
        true
    }

    fn schedule_session_tile(
        &self,
        spec: TileSpec,
        monitor: MonitorHint,
        stealth: bool,
        kind: TileKind,
        scope: TileScope,
    ) -> Result<String, String> {
        if !scope.is_current() {
            return Err("meeting has ended".into());
        }
        self.schedule_spawn_tile(spec, monitor, stealth, kind)
    }

    /// Return the label when accepted into the queue. The window may not
    /// exist yet. A disconnected queue returns an error.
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

    fn spawn_session_tile(
        &self,
        spec: TileSpec,
        monitor: MonitorHint,
        stealth: bool,
        kind: TileKind,
        scope: TileScope,
    ) -> Result<String, String> {
        self.bridge
            .schedule_session_tile(spec, monitor, stealth, kind, scope)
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

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests need brevity for unwrap_or_else on Result values; runtime code stays strict"
)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    type RecordedSpawn = (TileSpec, TileKind, MonitorHint, bool);

    /// Recording bridge for unit tests — captures every forwarded
    /// event + spawn call without touching Slint.
    #[derive(Default)]
    struct RecordingBridge {
        events: Mutex<Vec<(String, serde_json::Value)>>,
        spawns: Mutex<Vec<RecordedSpawn>>,
        next_label: std::sync::atomic::AtomicU64,
    }

    impl SlintUiBridge for RecordingBridge {
        fn forward_event(&self, channel: String, payload: serde_json::Value) {
            let mut g = match self.events.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            g.push((channel, payload));
        }
        fn schedule_spawn_tile(
            &self,
            spec: TileSpec,
            monitor: MonitorHint,
            stealth: bool,
            kind: TileKind,
        ) -> Result<String, String> {
            let n = self
                .next_label
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let mut g = match self.spawns.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            g.push((spec, kind, monitor, stealth));
            Ok(format!("slint-tile-{n}"))
        }
    }

    fn lock_evs(
        bridge: &RecordingBridge,
    ) -> std::sync::MutexGuard<'_, Vec<(String, serde_json::Value)>> {
        match bridge.events.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    fn lock_spawns(bridge: &RecordingBridge) -> std::sync::MutexGuard<'_, Vec<RecordedSpawn>> {
        match bridge.spawns.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    #[test]
    fn emit_forwards_channel_and_payload_to_bridge() {
        let bridge = Arc::new(RecordingBridge::default());
        let events: Arc<dyn RuntimeEvents> = Arc::new(SlintEvents::new(bridge.clone()));

        events.emit(
            "transcript:line",
            serde_json::json!({"text": "hello", "source": "mic"}),
        );
        events.emit("cost:update", serde_json::json!({"session_usd": 0.0012}));

        events.emit("session:stopped", serde_json::Value::Null);
        let evs = lock_evs(&bridge);
        assert_eq!(evs.len(), 3);
        assert_eq!(evs[2], ("session:stopped".into(), serde_json::Value::Null));
        assert_eq!(evs[0].0, "transcript:line");
        assert_eq!(
            evs[0].1,
            serde_json::json!({"text": "hello", "source": "mic"})
        );
        assert_eq!(evs[1].0, "cost:update");
    }

    #[test]
    fn spawn_tile_full_returns_label_and_records_spec() {
        let bridge = Arc::new(RecordingBridge::default());
        let events: Arc<dyn RuntimeEvents> = Arc::new(SlintEvents::new(bridge.clone()));
        let label1 = match events.spawn_tile_full(
            TileSpec {
                question: "q1".into(),
                answer: "a1".into(),
                source: "ai".into(),
                is_translation: false,
                highlights: vec!["k8s".into()],
                summary_session: None,
            },
            MonitorHint::Auto,
            false,
            TileKind::Ai,
        ) {
            Ok(l) => l,
            Err(e) => panic!("first spawn_tile_full failed: {e}"),
        };
        let label2 = match events.spawn_tile_full(
            TileSpec {
                question: "q2".into(),
                answer: "a2".into(),
                source: "kb".into(),
                is_translation: false,
                highlights: vec![],
                summary_session: None,
            },
            MonitorHint::Named("\\\\.\\DISPLAY2".into()),
            true,
            TileKind::Kb,
        ) {
            Ok(l) => l,
            Err(e) => panic!("second spawn_tile_full failed: {e}"),
        };
        assert_ne!(label1, label2);
        assert!(label1.starts_with("slint-tile-"));

        let spawns = lock_spawns(&bridge);
        assert_eq!(spawns.len(), 2);
        assert_eq!(spawns[0].1, TileKind::Ai);
        assert_eq!(spawns[0].0.highlights, vec!["k8s".to_string()]);
        assert_eq!(spawns[1].1, TileKind::Kb);
        assert_eq!(spawns[0].2, MonitorHint::Auto);
        assert!(!spawns[0].3);
        assert_eq!(spawns[1].2, MonitorHint::Named("\\\\.\\DISPLAY2".into()));
        assert!(spawns[1].3);
    }
}
