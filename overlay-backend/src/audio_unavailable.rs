//! Fallback for targets without a native capture backend.
//!
//! Mirrors the public `overlay_backend::audio` surface so the rest of the
//! backend compiles unchanged. Shared types and pure helpers (`AudioSource`,
//! `TranscriptLine`, `AudioChunk`, `DeviceList`, `TARGET_SAMPLE_RATE`,
//! `rms_dbfs`) are real; every capture, device-enumeration and recording
//! entry point fails fast with an explicit unsupported error. No OS calls, no
//! fake success, no silent fallback.

pub use crate::audio_pcm::rms_dbfs;
pub use crate::audio_pcm::{
    AudioChunk, AudioSource, DeviceList, TranscriptLine, TARGET_SAMPLE_RATE,
};
use anyhow::Result;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tokio::sync::mpsc;

/// Generic error for every entry point in this module.
const UNSUPPORTED: &str = "audio capture is not supported on this platform";

pub fn list_devices() -> Result<DeviceList> {
    anyhow::bail!(UNSUPPORTED)
}

/// Handle matching the Windows API. Never handed out on this platform
/// (`start_capture` always fails); nothing to stop, so drop is a no-op.
pub struct CaptureHandle {
    _private: (),
}

/// Start capture of system audio + microphone — unsupported here.
pub fn start_capture(
    _mic_device: Option<String>,
    _sys_device: Option<String>,
) -> Result<(mpsc::Receiver<AudioChunk>, CaptureHandle)> {
    anyhow::bail!(UNSUPPORTED)
}

/// Push-to-talk capture until `stop` flips — unsupported here.
pub fn record_source_until_stop(
    _source: AudioSource,
    _mic_device: Option<String>,
    _sys_device: Option<String>,
    _stop: Arc<AtomicBool>,
) -> Result<Vec<i16>> {
    anyhow::bail!(UNSUPPORTED)
}

/// Record the system (loopback) audio for a fixed duration — unsupported here.
pub fn record_sys_blocking(_duration_ms: u64, _sys_device: Option<String>) -> Result<Vec<i16>> {
    anyhow::bail!(UNSUPPORTED)
}

/// Diagnostics system-audio self-test — unsupported here.
pub fn play_tone_and_capture(_sys_device: Option<String>) -> Result<Vec<i16>> {
    anyhow::bail!(UNSUPPORTED)
}

/// Record the microphone for a fixed duration — unsupported here.
pub fn record_mic_blocking(_duration_ms: u64, _mic_device: Option<String>) -> Result<Vec<i16>> {
    anyhow::bail!(UNSUPPORTED)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn entry_points_fail_with_unsupported_error() {
        let errors = [
            list_devices().err(),
            start_capture(None, None).err(),
            record_sys_blocking(10, None).err(),
            record_mic_blocking(10, None).err(),
            play_tone_and_capture(None).err(),
        ];
        assert!(errors.iter().all(Option::is_some));
        for err in errors.into_iter().flatten() {
            assert!(
                err.to_string().contains("not supported"),
                "error must say unsupported, got: {err}"
            );
        }
    }

    #[test]
    fn record_source_until_stop_is_unsupported() {
        let stop = Arc::new(AtomicBool::new(false));
        let err = record_source_until_stop(AudioSource::Mic, None, None, stop).unwrap_err();
        assert!(err.to_string().contains("not supported"));
    }
}
