//! Hyprland launches a separate command sender for each edge. Track only
//! the recording actually started by a key, never a concurrent panel press.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Weak,
};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Hold {
    pub(crate) release: Option<&'static str>,
    early_up: Option<(&'static str, Instant)>,
    recording: Option<Weak<AtomicBool>>,
    canceled: bool,
}

impl Hold {
    pub(crate) fn down(&mut self, release: &'static str, now: Instant) -> bool {
        if self.release.is_some() || self.canceled {
            return false;
        }
        // A very short tap may reach the socket in reverse order. Never
        // start recording with no corresponding key-up still to come.
        if self.early_up.take().is_some_and(|(key, time)| {
            key == release && now.saturating_duration_since(time) < Duration::from_millis(250)
        }) {
            return false;
        }
        self.release = Some(release);
        true
    }

    pub(crate) fn up(&mut self, release: &'static str, now: Instant) -> bool {
        if self.release == Some(release) {
            self.release = None;
            true
        } else {
            self.early_up = Some((release, now));
            false
        }
    }

    pub(crate) fn started(&mut self, stop: &Arc<AtomicBool>) {
        self.recording = Some(Arc::downgrade(stop));
    }

    fn owns(&self, stop: &Arc<AtomicBool>) -> bool {
        self.recording
            .as_ref()
            .is_some_and(|id| id.ptr_eq(&Arc::downgrade(stop)))
    }

    pub(crate) fn accept_release(&mut self, stop: &Arc<AtomicBool>) -> bool {
        if !self.owns(stop) || self.canceled {
            return false;
        }
        self.recording = None;
        true
    }

    /// A normal release already queued for the panel is still valid.
    /// Only a hold which has not seen its release is interrupted.
    pub(crate) fn on_reload(&mut self) -> bool {
        self.early_up = None;
        if self.release.is_none() {
            return false;
        }
        self.cancel();
        true
    }

    pub(crate) fn cancel(&mut self) {
        self.release = None;
        self.early_up = None;
        if let Some(stop) = self.recording.as_ref().and_then(Weak::upgrade) {
            self.canceled = true;
            stop.store(true, Ordering::Release);
        }
    }

    /// A normal key-up has already relinquished the recording. If the
    /// device or watchdog stopped it first, clear the held key as well.
    pub(crate) fn finished(&mut self, stop: &Arc<AtomicBool>) -> bool {
        if !self.owns(stop) {
            return false;
        }
        self.recording = None;
        self.release = None;
        std::mem::take(&mut self.canceled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const MIC: &str = "ptt-mic-up";
    const SYSTEM: &str = "ptt-sys-up";

    #[test]
    fn reload_discards_only_its_own_recording_and_allows_the_next_hold() {
        let now = Instant::now();
        let mut hold = Hold::default();
        let button = Arc::new(AtomicBool::new(false));
        let mic = Arc::new(AtomicBool::new(false));
        assert!(hold.down(MIC, now));
        hold.started(&mic);
        assert!(!hold.down(SYSTEM, now));
        assert!(!hold.accept_release(&button));
        hold.cancel();
        assert!(mic.load(Ordering::Acquire));
        assert!(!button.load(Ordering::Acquire));
        assert!(!hold.accept_release(&mic));
        assert!(!hold.finished(&button));
        assert!(!hold.down(SYSTEM, now));
        assert!(hold.finished(&mic));
        assert!(hold.down(SYSTEM, now));
        hold.started(&button);
        assert!(!hold.up(MIC, now));
        assert!(hold.up(SYSTEM, now));
        assert!(hold.accept_release(&button));
        assert!(!hold.finished(&button));
    }

    #[test]
    fn repeated_reload_drops_a_keyboard_hold_but_cannot_stop_a_panel_recording() {
        let now = Instant::now();
        let mut hold = Hold::default();
        let panel = Arc::new(AtomicBool::new(false));
        let recording = Arc::new(AtomicBool::new(false));
        assert!(hold.down(SYSTEM, now));
        hold.started(&recording);
        assert!(!hold.up(MIC, now));
        assert!(hold.on_reload());
        assert!(!hold.on_reload());
        assert!(recording.load(Ordering::Acquire));
        assert!(!hold.accept_release(&panel));
        assert!(!hold.finished(&panel));
        assert!(hold.finished(&recording));
        // An unmatched release in the previous generation is no longer relevant.
        assert!(hold.down(MIC, now));
        // An already active panel capture prevents the keyboard from starting one.
        hold.cancel();
        assert!(!hold.accept_release(&panel));
        assert!(!panel.load(Ordering::Acquire));
    }

    #[test]
    fn reordered_tap_and_watchdog_cannot_leave_a_stuck_key() {
        let now = Instant::now();
        let mut hold = Hold::default();
        assert!(!hold.up(MIC, now));
        assert!(!hold.down(MIC, now + Duration::from_millis(35)));
        assert!(hold.down(MIC, now + Duration::from_secs(1)));
        let mic = Arc::new(AtomicBool::new(false));
        hold.started(&mic);
        assert!(!hold.finished(&mic));
        assert!(hold.down(MIC, now + Duration::from_secs(32)));
    }
}
