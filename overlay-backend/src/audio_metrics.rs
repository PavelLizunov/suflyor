//! Per-stream audio health counters (M13 groundwork).
//!
//! Plain saturating accumulators for the two capture streams (mic, system),
//! readable from ordinary Rust worker/snapshot threads. They are NOT meant to
//! be touched from realtime native audio callbacks — the native seam keeps its
//! own ring state and reports overflow frames through the existing capture
//! path when it is wired up.
//!
//! The high-watermark tracks pending samples in the Rust-side accumulator,
//! NOT native ring fill.

use std::sync::{Mutex, PoisonError};

/// Which capture stream a counter update belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    /// Microphone capture.
    Mic,
    /// System/loopback audio capture.
    System,
}

/// Counters for one stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StreamSnapshot {
    /// Chunks received from capture and emitted downstream.
    pub emitted_chunks: u64,
    /// Drop events on the bounded Rust queue.
    pub queue_drops: u64,
    /// Frames lost to native ring-buffer overflow, as reported by the seam.
    pub ring_overflow_frames: u64,
    /// High-watermark of pending samples in the Rust accumulator.
    ///
    /// This is the Rust-side backlog, not the native ring fill. Max-only:
    /// observing a smaller pending count never lowers it.
    pub max_pending_samples: u64,
    /// Session timestamp (ms) of the last emitted chunk; 0 until the first.
    pub last_emitted_session_ms: u64,
}

/// Stable value copies of both streams' counters.
///
/// Each stream is copied under its own lock, but the two locks are taken
/// sequentially, so one stream's counters may advance between the two
/// acquisitions. No cross-stream consistency is implied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AudioMetricsSnapshot {
    /// Microphone stream counters.
    pub mic: StreamSnapshot,
    /// System stream counters.
    pub system: StreamSnapshot,
}

#[derive(Debug, Default)]
struct StreamState(StreamSnapshot);

/// Owner of the independent mic and system counters. Every method takes
/// `&self`, so it can sit behind an `Arc` shared by workers and snapshots.
#[derive(Debug, Default)]
pub struct AudioMetrics {
    mic: Mutex<StreamState>,
    system: Mutex<StreamState>,
}

impl AudioMetrics {
    fn state(&self, stream: Stream) -> &Mutex<StreamState> {
        match stream {
            Stream::Mic => &self.mic,
            Stream::System => &self.system,
        }
    }

    fn with_state(&self, stream: Stream, update: impl FnOnce(&mut StreamSnapshot)) {
        let mut guard = self
            .state(stream)
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        update(&mut guard.0);
    }

    /// Count one chunk emitted downstream and remember its session timestamp.
    pub fn record_emitted_chunk(&self, stream: Stream, session_ms: u64) {
        self.with_state(stream, |s| {
            s.emitted_chunks = s.emitted_chunks.saturating_add(1);
            s.last_emitted_session_ms = session_ms;
        });
    }

    /// Count one drop event on the bounded Rust queue.
    pub fn record_queue_drop(&self, stream: Stream) {
        self.with_state(stream, |s| {
            s.queue_drops = s.queue_drops.saturating_add(1);
        });
    }

    /// Add frames lost to native ring-buffer overflow.
    pub fn record_ring_overflow(&self, stream: Stream, frames: u64) {
        self.with_state(stream, |s| {
            s.ring_overflow_frames = s.ring_overflow_frames.saturating_add(frames);
        });
    }

    /// Observe the current pending-sample backlog; only a new maximum is kept.
    pub fn observe_pending_samples(&self, stream: Stream, samples: u64) {
        self.with_state(stream, |s| {
            s.max_pending_samples = s.max_pending_samples.max(samples);
        });
    }

    /// Stable value copy of each stream's counters. The mic and system
    /// locks are acquired sequentially, so values may advance between the
    /// two acquisitions; each per-stream copy is exact at its read time.
    pub fn snapshot(&self) -> AudioMetricsSnapshot {
        let mic = self.mic.lock().unwrap_or_else(PoisonError::into_inner).0;
        let system = self.system.lock().unwrap_or_else(PoisonError::into_inner).0;
        AudioMetricsSnapshot { mic, system }
    }
}
