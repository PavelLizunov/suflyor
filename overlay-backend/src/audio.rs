//! Audio capture: WASAPI loopback (system output) + microphone.
//!
//! Two independent threads, both delivering AudioChunk into a single
//! tokio::mpsc channel. Both streams are resampled to 16 kHz mono i16
//! before emission (Groq Whisper input format).
//!
//! Loopback trick: open a *render* endpoint, but initialise its
//! IAudioClient with Direction::Capture — WASAPI returns the audio
//! that's being played back. This is the same approach pluely uses.
//!
//! Tier 3 note: this module is one of the few exempt from
//! `clippy::unwrap_used` (12 sites). The unwraps are inside loops
//! guarded by `byte_q.len() >= 4` etc. — bounds-checked precondition
//! makes them safe. Rewriting to `.next_chunk::<4>().unwrap_or(...)`
//! would obscure the invariant. See module-level `#[allow]` below.
#![allow(
    clippy::unwrap_used,
    reason = "bounds-checked precondition makes these pop_front().unwrap() calls safe"
)]

use crate::audio_route::{
    DeviceSelection, RecoveryDecision, RecoveryPolicy, RecoveryReason, RouteWatcher,
};
use anyhow::{anyhow, Context, Result};
use serde::Serialize;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use wasapi::{DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};

// wasapi 0.22+ moved free fns onto DeviceEnumerator. Centralise the
// shim so we don't sprinkle `DeviceEnumerator::new()?` everywhere.
fn get_default_device(dir: &Direction) -> Result<wasapi::Device> {
    let e = DeviceEnumerator::new().context("DeviceEnumerator::new")?;
    e.get_default_device(dir).context("get_default_device")
}

fn device_collection(dir: &Direction) -> Result<wasapi::DeviceCollection> {
    let e = DeviceEnumerator::new().context("DeviceEnumerator::new")?;
    e.get_device_collection(dir)
        .context("get_device_collection")
}

/// Target format for downstream STT.
pub const TARGET_SAMPLE_RATE: u32 = 16_000;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum AudioSource {
    /// What the other party says — captured via WASAPI loopback.
    System,
    /// What you say — captured from microphone endpoint.
    Mic,
}

/// One line in the rolling session transcript. Each STT-completed
/// utterance becomes a `TranscriptLine` and joins the runtime
/// `VecDeque<TranscriptLine>` (max ~5 min of conversation).
///
/// Moved from `src-tauri/src/runtime.rs` 2026-05-27 as part of
/// Phase B2 port #1 (run_post_meeting_debrief) — the ported fn
/// takes `Vec<TranscriptLine>` and needs the type accessible from
/// overlay-backend without pulling in Tauri.
#[derive(Debug, Clone, serde::Serialize)]
pub struct TranscriptLine {
    pub source: AudioSource,
    pub text: String,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone)]
pub struct AudioChunk {
    pub source: AudioSource,
    /// 16 kHz mono i16 PCM samples.
    pub pcm_i16: Vec<i16>,
    pub timestamp_ms: u64,
}

#[derive(Debug, Serialize)]
pub struct DeviceList {
    pub outputs: Vec<String>,
    pub inputs: Vec<String>,
}

/// Enumerate render + capture endpoints for settings dropdowns.
pub fn list_devices() -> Result<DeviceList> {
    wasapi::initialize_mta().ok().map(|_| ()).unwrap_or(());

    Ok(DeviceList {
        outputs: enumerate(&Direction::Render).context("enumerate output devices")?,
        inputs: enumerate(&Direction::Capture).context("enumerate input devices")?,
    })
}

fn collect_healthy_device_names(
    dir: &Direction,
    names: impl Iterator<Item = Result<String>>,
) -> Vec<String> {
    names
        .filter_map(|name| match name {
            Ok(name) => Some(name),
            Err(_) => {
                log::warn!("audio: skipping unavailable {dir:?} endpoint");
                None
            }
        })
        .collect()
}

fn enumerate(dir: &Direction) -> Result<Vec<String>> {
    let coll = device_collection(dir)?;
    let n = coll.get_nbr_devices()?;
    let v = collect_healthy_device_names(
        dir,
        (0..n).map(|i| {
            let device = coll.get_device_at_index(i).context("read audio endpoint")?;
            device
                .get_friendlyname()
                .context("read audio endpoint name")
        }),
    );
    // Warn on duplicate friendly names: find_device_by_name matches on friendly
    // name only, so two identically-named endpoints (e.g. two identical USB
    // headsets) resolve to whichever WASAPI enumerates first — not stable across
    // replug/reboot, and presents as silent "wrong device" / "silent capture".
    // Log it so the ambiguous case is at least diagnosable.
    let mut seen = std::collections::HashSet::new();
    for name in &v {
        if !seen.insert(name.as_str()) {
            log::warn!(
                "audio: duplicate {dir:?} endpoint name {name:?} — selection by name is ambiguous"
            );
        }
    }
    Ok(v)
}

fn find_device_by_name(dir: &Direction, name: &str) -> Option<wasapi::Device> {
    let coll = device_collection(dir).ok()?;
    let n = coll.get_nbr_devices().ok()?;
    for i in 0..n {
        if let Ok(d) = coll.get_device_at_index(i) {
            if let Ok(fname) = d.get_friendlyname() {
                if fname == name {
                    return Some(d);
                }
            }
        }
    }
    None
}

/// Handle returned to caller — drop it to stop all capture threads.
pub struct CaptureHandle {
    stop: Arc<AtomicBool>,
}

impl Drop for CaptureHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// Start capture of system audio (loopback) + microphone.
/// Either source may be skipped by passing an unknown name (logged + ignored).
pub fn start_capture(
    mic_device: Option<String>,
    sys_device: Option<String>,
) -> Result<(mpsc::Receiver<AudioChunk>, CaptureHandle)> {
    let (tx, rx) = mpsc::channel::<AudioChunk>(128);
    let stop = Arc::new(AtomicBool::new(false));

    // System audio (loopback on render endpoint)
    {
        let tx = tx.clone();
        let stop = stop.clone();
        thread::Builder::new()
            .name("audio-system".into())
            .spawn(move || {
                if let Err(e) = capture_with_recovery(
                    AudioSource::System,
                    Direction::Render,
                    sys_device,
                    tx,
                    stop,
                ) {
                    log::error!("system audio capture failed: {e:#}");
                }
            })?;
    }

    // Microphone (direct capture endpoint)
    {
        let tx = tx;
        let stop = stop.clone();
        thread::Builder::new()
            .name("audio-mic".into())
            .spawn(move || {
                if let Err(e) = capture_with_recovery(
                    AudioSource::Mic,
                    Direction::Capture,
                    mic_device,
                    tx,
                    stop,
                ) {
                    log::error!("microphone capture failed: {e:#}");
                }
            })?;
    }

    Ok((rx, CaptureHandle { stop }))
}

/// Reopen an endpoint that Windows invalidates during a headset/profile switch.
fn capture_with_recovery(
    source: AudioSource,
    endpoint_dir: Direction,
    device_name: Option<String>,
    tx: mpsc::Sender<AudioChunk>,
    stop: Arc<AtomicBool>,
) -> Result<()> {
    let start_ts = Instant::now();
    let selection = DeviceSelection::from_configured(device_name);
    let mut recovery_attempt = 0_u32;
    let mut recovery_reason = "initial_open";
    while !stop.load(Ordering::Acquire) {
        if recovery_attempt > 0 {
            log::info!(
                "[{source:?}] audio_recovery attempt={recovery_attempt} reason={recovery_reason} mode={}",
                selection.mode_label()
            );
        }
        match capture_thread(
            source,
            endpoint_dir,
            &selection,
            tx.clone(),
            stop.clone(),
            start_ts,
            (recovery_attempt, recovery_reason),
        ) {
            Ok(CaptureExit::Stopped) => break,
            Ok(CaptureExit::Recover(reason)) if !stop.load(Ordering::Acquire) => {
                recovery_reason = reason.label();
                recovery_attempt = 1;
                log::warn!(
                    "[{source:?}] audio_recovery begin reason={recovery_reason} mode={}",
                    selection.mode_label()
                );
            }
            Err(e) if !stop.load(Ordering::Acquire) => {
                if recovery_attempt == 0 {
                    recovery_reason = "wasapi_error";
                    recovery_attempt = 1;
                    log::warn!(
                        "[{source:?}] audio_recovery begin reason={recovery_reason} mode={} error={e:#}",
                        selection.mode_label()
                    );
                } else {
                    log::warn!(
                        "[{source:?}] audio_recovery failure attempt={recovery_attempt} reason={recovery_reason} mode={} error={e:#}",
                        selection.mode_label()
                    );
                    recovery_attempt = recovery_attempt.saturating_add(1);
                }
            }
            Err(_) => break,
            Ok(CaptureExit::Recover(_)) => break,
        }
        if !stop.load(Ordering::Acquire) {
            thread::sleep(Duration::from_secs(1));
        }
    }
    Ok(())
}

enum CaptureExit {
    Stopped,
    Recover(RecoveryReason),
}

fn capture_thread(
    source: AudioSource,
    endpoint_dir: Direction,
    selection: &DeviceSelection,
    tx: mpsc::Sender<AudioChunk>,
    stop: Arc<AtomicBool>,
    start_ts: Instant,
    recovery: (u32, &str),
) -> Result<CaptureExit> {
    let (recovery_attempt, recovery_reason) = recovery;
    // Each WASAPI thread needs its own COM apartment.
    // Returns Err if already initialized — safe to ignore.
    let _ = wasapi::initialize_mta();

    // Try requested direction first; fall back to the other direction.
    // This handles devices like Astro A50 "Stream Out" — exposed as a
    // capture endpoint that already contains the desired mixed audio,
    // so no WASAPI loopback magic is needed.
    let (device, used_dir) = match selection.configured_name() {
        Some(name) if !name.is_empty() => {
            if let Some(d) = find_device_by_name(&endpoint_dir, name) {
                (d, endpoint_dir)
            } else {
                let other_dir = match endpoint_dir {
                    Direction::Render => Direction::Capture,
                    Direction::Capture => Direction::Render,
                };
                if let Some(d) = find_device_by_name(&other_dir, name) {
                    log::info!(
                        "[{source:?}] device '{}' found as {:?} endpoint (not {:?})",
                        name,
                        other_dir,
                        endpoint_dir
                    );
                    (d, other_dir)
                } else {
                    return Err(anyhow!(
                        "device '{}' not found in either Render or Capture endpoints",
                        name
                    ));
                }
            }
        }
        _ => (
            get_default_device(&endpoint_dir).context("get default device")?,
            endpoint_dir,
        ),
    };

    let dev_name = device.get_friendlyname().unwrap_or_else(|_| "?".into());
    let endpoint_id = device.get_id().context("get endpoint id")?;
    log::info!(
        "[{source:?}] audio_route open mode={} device={dev_name:?} resolved_dir={used_dir:?}",
        selection.mode_label()
    );

    let route_watch = match RouteWatcher::register() {
        Ok(watch) => Some(watch),
        Err(e) => {
            log::warn!(
                "[{source:?}] audio_route watcher_failure mode={} error={e:#}",
                selection.mode_label()
            );
            None
        }
    };

    let mut client = device.get_iaudioclient().context("get IAudioClient")?;
    let mix_format = client.get_mixformat().context("get mixformat")?;
    let actual_rate = mix_format.get_samplespersec();
    let actual_channels = mix_format.get_nchannels();

    log::info!(
        "[{source:?}] device native format: {} Hz, {} ch",
        actual_rate,
        actual_channels
    );

    // We ask wasapi to autoconvert to f32 mono at native sample rate.
    let desired = WaveFormat::new(32, 32, &SampleType::Float, actual_rate as usize, 1, None);
    let (_def_period, min_period) = client.get_device_period().context("get device period")?;
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: min_period,
    };

    // The loopback trick: render endpoint, but Capture direction in initialize.
    let init_dir = Direction::Capture;
    client
        .initialize_client(&desired, &init_dir, &mode)
        .context("initialize_client")?;

    let event = client.set_get_eventhandle().context("event handle")?;
    let cap_client = client
        .get_audiocaptureclient()
        .context("get audiocaptureclient")?;

    client.start_stream().context("start_stream")?;
    if recovery_attempt > 0 {
        log::info!(
            "[{source:?}] audio_recovery success attempt={recovery_attempt} reason={recovery_reason} mode={} device={dev_name:?}",
            selection.mode_label()
        );
    }

    let mut byte_q: VecDeque<u8> = VecDeque::with_capacity(64 * 1024);
    let mut f32_buf: Vec<f32> = Vec::with_capacity(actual_rate as usize); // ~1 sec
    let chunk_samples_target = actual_rate as usize / 5; // ~200 ms native chunks

    // Downsampling state — simple averaging decimator from actual_rate → 16k.
    let ratio = actual_rate as f64 / TARGET_SAMPLE_RATE as f64;
    let mut dropped_chunks: u64 = 0;
    let mut last_frame_at = Instant::now();
    let mut last_no_frame_heartbeat = Instant::now();
    let route_policy = RecoveryPolicy::new(selection, used_dir, &endpoint_id);

    while !stop.load(Ordering::Acquire) {
        if let Some((_, route_rx)) = route_watch.as_ref() {
            while let Ok(notification) = route_rx.try_recv() {
                match route_policy.decide(&notification) {
                    RecoveryDecision::Recover(reason) => {
                        log::warn!(
                            "[{source:?}] audio_route notification={} mode={} action=reopen",
                            notification.kind_label(),
                            selection.mode_label()
                        );
                        let _ = client.stop_stream();
                        return Ok(CaptureExit::Recover(reason));
                    }
                    RecoveryDecision::IgnorePinnedDefaultChange => {
                        log::info!(
                            "[{source:?}] audio_route notification={} mode=pinned action=ignore_default_change",
                            notification.kind_label()
                        );
                    }
                    RecoveryDecision::Unrelated => {}
                }
            }
        }

        if event.wait_for_event(250).is_err() {
            if last_frame_at.elapsed() >= Duration::from_secs(60)
                && last_no_frame_heartbeat.elapsed() >= Duration::from_secs(60)
            {
                log::info!(
                    "[{source:?}] audio_no_frame heartbeat idle_s={} mode={} action=wait",
                    last_frame_at.elapsed().as_secs(),
                    selection.mode_label()
                );
                last_no_frame_heartbeat = Instant::now();
            }
            // Zoom paused, headphones idle, or ordinary silence: keep waiting.
            continue;
        }

        byte_q.clear();
        if let Err(e) = cap_client.read_from_device_to_deque(&mut byte_q) {
            let _ = client.stop_stream();
            return Err(e).context("read_from_device_to_deque");
        }
        if byte_q.is_empty() {
            continue;
        }
        last_frame_at = Instant::now();

        // Decode f32 LE
        while byte_q.len() >= 4 {
            let b = [
                byte_q.pop_front().unwrap(),
                byte_q.pop_front().unwrap(),
                byte_q.pop_front().unwrap(),
                byte_q.pop_front().unwrap(),
            ];
            f32_buf.push(f32::from_le_bytes(b));
        }

        // Emit when we've buffered ~200 ms of native audio.
        if f32_buf.len() >= chunk_samples_target {
            let pcm_i16 = resample_and_quantise(&f32_buf, ratio);
            f32_buf.clear();
            if !pcm_i16.is_empty() {
                let chunk = AudioChunk {
                    source,
                    pcm_i16,
                    timestamp_ms: start_ts.elapsed().as_millis() as u64,
                };
                // Non-blocking send (audit P3): on a full queue DROP the chunk and
                // count it, rather than `blocking_send` PARKING this WASAPI capture
                // thread — parking back-pressures the OS capture buffer and silently
                // loses real meeting audio. A full queue means the STT consumer is
                // momentarily starved (GigaAM reload / 2-worker-runtime saturation).
                // Mirrors recorder.feed's try_send + dropped-counter.
                match tx.try_send(chunk) {
                    Ok(()) => {}
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        dropped_chunks += 1;
                        // ~ every 5 s of dropped audio, so the stall is observable
                        // in the log instead of a silent capture-buffer overrun.
                        if dropped_chunks % 25 == 1 {
                            log::warn!(
                                "[{source:?}] STT feed stalled — dropped ~{}s of audio ({dropped_chunks} chunks)",
                                dropped_chunks / 5
                            );
                        }
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        log::info!("[{source:?}] receiver dropped, exiting");
                        stop.store(true, Ordering::Release);
                        break;
                    }
                }
            }
        }
    }

    let _ = client.stop_stream();
    log::info!("[{source:?}] capture thread exit");
    Ok(CaptureExit::Stopped)
}

/// Open a fresh WASAPI handle on the requested source and accumulate
/// raw audio samples until `stop` flips to true. Returns one big Vec<i16>
/// at 16 kHz mono — ready to send as ONE WAV to Whisper.
///
/// This is the push-to-talk capture path. Unlike start_capture (which
/// VAD-chunks for the always-on transcript), this records the whole
/// held duration as a single blob so Whisper gets full context and
/// doesn't hallucinate chunk-boundary artifacts.
///
/// Blocking — call from a std::thread::spawn, signal via Arc<AtomicBool>.
/// Both `mic_device` and `sys_device` are needed because we pick one
/// based on `source` and ignore the other.
pub fn record_source_until_stop(
    source: AudioSource,
    mic_device: Option<String>,
    sys_device: Option<String>,
    stop: Arc<AtomicBool>,
) -> Result<Vec<i16>> {
    let _ = wasapi::initialize_mta();

    // Pick the right device + WASAPI direction for the source.
    let (device_name, endpoint_dir) = match source {
        AudioSource::Mic => (mic_device, Direction::Capture),
        AudioSource::System => (sys_device, Direction::Render),
    };

    // Mirror start_capture's device-resolution logic: try requested
    // direction first, fall back to the other (handles A50 Stream Out
    // which lives on Capture but provides system audio).
    let (device, used_dir) = match device_name.as_deref() {
        Some(name) if !name.is_empty() => {
            if let Some(d) = find_device_by_name(&endpoint_dir, name) {
                (d, endpoint_dir)
            } else {
                let other_dir = match endpoint_dir {
                    Direction::Render => Direction::Capture,
                    Direction::Capture => Direction::Render,
                };
                if let Some(d) = find_device_by_name(&other_dir, name) {
                    (d, other_dir)
                } else {
                    return Err(anyhow!("device '{}' not found", name));
                }
            }
        }
        _ => (
            get_default_device(&endpoint_dir).context("get default device")?,
            endpoint_dir,
        ),
    };

    log::info!(
        "[PTT {:?}] opening '{}' as {:?}",
        source,
        device.get_friendlyname().unwrap_or_default(),
        used_dir
    );

    let mut client = device.get_iaudioclient()?;
    let mix_format = client.get_mixformat()?;
    let actual_rate = mix_format.get_samplespersec();
    let desired = WaveFormat::new(32, 32, &SampleType::Float, actual_rate as usize, 1, None);
    let (_def, min_period) = client.get_device_period()?;
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: min_period,
    };

    // The loopback trick: even for a render endpoint we init as Capture
    // so WASAPI gives us what's being PLAYED. Same as start_capture.
    client.initialize_client(&desired, &Direction::Capture, &mode)?;
    let event = client.set_get_eventhandle()?;
    let cap_client = client.get_audiocaptureclient()?;
    client.start_stream()?;

    let mut byte_q: VecDeque<u8> = VecDeque::with_capacity(64 * 1024);
    // Reserve for ~30 sec worst case; grows automatically if longer.
    let mut all_f32: Vec<f32> = Vec::with_capacity((actual_rate as usize) * 30);

    while !stop.load(Ordering::Acquire) {
        // Short timeout so we notice the stop flag quickly (≤500 ms).
        if event.wait_for_event(500).is_err() {
            continue;
        }
        byte_q.clear();
        if cap_client.read_from_device_to_deque(&mut byte_q).is_err() {
            continue;
        }
        while byte_q.len() >= 4 {
            let b = [
                byte_q.pop_front().unwrap(),
                byte_q.pop_front().unwrap(),
                byte_q.pop_front().unwrap(),
                byte_q.pop_front().unwrap(),
            ];
            all_f32.push(f32::from_le_bytes(b));
        }
    }

    let _ = client.stop_stream();
    let ratio = actual_rate as f64 / TARGET_SAMPLE_RATE as f64;
    let pcm = resample_and_quantise(&all_f32, ratio);
    log::info!(
        "[PTT {:?}] stopped — captured {} samples ({:.1}s mono 16kHz)",
        source,
        pcm.len(),
        pcm.len() as f32 / TARGET_SAMPLE_RATE as f32
    );
    Ok(pcm)
}

/// Record the microphone for a fixed duration, return 16 kHz mono i16 PCM.
/// Blocking — suitable for spawn_blocking from an async command.
/// Record the SYSTEM (loopback) audio for a fixed duration, return
/// 16 kHz mono i16 PCM. Thin wrapper over `record_source_until_stop`:
/// spawns a sleep+set-flag thread to terminate after `duration_ms`.
/// Used by the overlay-host's sys chip for a 3s loopback-health probe
/// (mirrors `record_mic_blocking` for the mic chip).
pub fn record_sys_blocking(duration_ms: u64, sys_device: Option<String>) -> Result<Vec<i16>> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_setter = stop.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(duration_ms));
        stop_setter.store(true, Ordering::Release);
    });
    record_source_until_stop(AudioSource::System, None, sys_device, stop)
}

/// RMS energy of 16-bit PCM samples in dBFS (0 = full-scale, −∞ = silence).
/// Shared by the mic chip + the diagnostics mic/system-audio level checks. A
/// silent room is < −55 dBFS; real speech is > −40 dBFS (threshold −45 dBFS).
#[must_use]
pub fn rms_dbfs(samples: &[i16]) -> f64 {
    if samples.is_empty() {
        return f64::NEG_INFINITY;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|s| {
            let v = f64::from(*s) / 32768.0;
            v * v
        })
        .sum();
    let rms = (sum_sq / samples.len() as f64).sqrt();
    if rms <= 0.0 {
        f64::NEG_INFINITY
    } else {
        20.0 * rms.log10()
    }
}

/// A short, gentle, royalty-free ambient clip (faded + level-reduced) used as
/// the diagnostics system-audio self-test cue. Raw interleaved **stereo** i16
/// LE at 44.1 kHz, embedded into the binary. Stereo (not the old mono sine) so
/// it plays in BOTH ears, and ambient (not a piercing tone) so it's pleasant.
static DIAG_CHIME_S16: &[u8] = include_bytes!("../assets/diag-chime.s16");
const DIAG_CHIME_RATE: u32 = 44_100;

/// Read `frames` interleaved-stereo frames from the embedded clip (wrapping at
/// the end), convert i16→f32, and return them as little-endian bytes ready for
/// the WASAPI render buffer. `cursor` indexes individual i16 samples.
fn clip_frames_to_bytes(clip: &[i16], cursor: &mut usize, frames: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(frames * 8); // 2 ch × 4 bytes (f32)
    for _ in 0..(frames * 2) {
        let s = if clip.is_empty() {
            0.0
        } else {
            f32::from(clip[*cursor % clip.len()]) / 32768.0
        };
        *cursor += 1;
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// Play the embedded ambient cue (stereo) through the default RENDER device
/// until `stop` is set. 32-bit float, WASAPI shared event mode; autoconvert
/// adapts the clip's 44.1 kHz stereo to the device format. Mirrors the capture
/// loop in `record_source_until_stop`. Used by [`play_tone_and_capture`].
fn play_test_clip(stop: Arc<AtomicBool>) -> Result<()> {
    let _ = wasapi::initialize_mta();
    let device = get_default_device(&Direction::Render).context("default render device")?;
    let mut client = device.get_iaudioclient()?;
    let (_def, min_period) = client.get_device_period()?;
    // Present our format as 44.1 kHz STEREO f32; autoconvert resamples/upmixes
    // to whatever the output device actually runs.
    let desired = WaveFormat::new(
        32,
        32,
        &SampleType::Float,
        DIAG_CHIME_RATE as usize,
        2,
        None,
    );
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: min_period,
    };
    client.initialize_client(&desired, &Direction::Render, &mode)?;
    let event = client.set_get_eventhandle()?;
    let render_client = client.get_audiorenderclient()?;
    let buffer_frames = client.get_buffer_size()?;
    let clip: Vec<i16> = DIAG_CHIME_S16
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect();
    let mut cursor = 0_usize;
    // Pre-fill the entire buffer before starting, then top it up on each event.
    let pre = clip_frames_to_bytes(&clip, &mut cursor, buffer_frames as usize);
    render_client.write_to_device(buffer_frames as usize, &pre, None)?;
    client.start_stream()?;
    while !stop.load(Ordering::Acquire) {
        if event.wait_for_event(200).is_err() {
            continue;
        }
        // `break` (not `?`) on a transient padding error so `stop_stream()`
        // below always runs — graceful shutdown over abrupt early-return.
        let padding = match client.get_current_padding() {
            Ok(p) => p,
            Err(_) => break,
        };
        let avail = buffer_frames.saturating_sub(padding);
        if avail == 0 {
            continue;
        }
        let chunk = clip_frames_to_bytes(&clip, &mut cursor, avail as usize);
        let _ = render_client.write_to_device(avail as usize, &chunk, None);
    }
    let _ = client.stop_stream();
    Ok(())
}

/// Diagnostics system-audio self-test: play a short test tone through the
/// default output WHILE recording the system loopback, and return the captured
/// PCM. If the loopback "hears" the tone the app just played, the whole
/// output→loopback path works — the user doesn't have to play any audio. The
/// caller measures the captured level (see `rms_dbfs`) to decide pass/fail.
pub fn play_tone_and_capture(sys_device: Option<String>) -> Result<Vec<i16>> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_play = stop.clone();
    let play = std::thread::spawn(move || {
        if let Err(e) = play_test_clip(stop_play) {
            log::warn!("diagnostics test cue failed: {e:#}");
        }
    });
    // Let the render stream come up before sampling the loopback.
    std::thread::sleep(std::time::Duration::from_millis(250));
    let captured = record_sys_blocking(1200, sys_device);
    stop.store(true, Ordering::Release);
    let _ = play.join();
    captured
}

/// Result of the guided-setup output self-test.
///
/// [`verify_output_device`] proves the SELECTED output endpoint carries sound
/// by playing a fixed two-tone pattern on it and finding that exact ordered
/// pattern in the same endpoint's loopback recording. Ambient audio (music, a
/// call, room noise) cannot satisfy the ordered tone pattern, so a loud room
/// never reads as a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputProbe {
    /// The distinctive pattern was found in the loopback recording.
    Confirmed,
    /// The loopback recorded audio, but not this pattern.
    NotDetected,
    /// Nothing reached the loopback recording.
    NoAudio,
}

/// Probe playback format: the diagnostics cue's 44.1 kHz stereo float format,
/// so the same autoconvert path works on every shared-mode endpoint.
const PROBE_RATE: u32 = 44_100;
const PROBE_TONE_A_HZ: f32 = 880.0;
const PROBE_TONE_B_HZ: f32 = 1_320.0;
const PROBE_TONE_MS: u32 = 180;
const PROBE_GAP_MS: u32 = 120;
const PROBE_REPEAT_GAP_MS: u32 = 400;
const PROBE_AMPLITUDE: f32 = 0.18;
/// Let the loopback capture come up before the first tone.
const PROBE_START_DELAY_MS: u64 = 450;
/// Capture long enough for both pattern repetitions plus stream startup.
const PROBE_CAPTURE_MS: u64 = 3_000;
/// Analysis: 64 ms windows every 16 ms at the 16 kHz capture rate.
const PROBE_WINDOW: usize = 1_024;
const PROBE_HOP: usize = 256;
/// A tone must fill at least 48 ms of windows to count as a run.
const PROBE_MIN_RUN: usize = 3;
/// 480 ms allowed between tone runs (the pattern's own gap is 120 ms). Kept
/// below the 700 ms between the last tone of one repetition and a tone of the
/// next, so a reversed or shifted pattern cannot satisfy the sequence.
const PROBE_MAX_GAP: usize = 30;
/// The whole A-B-A sequence must fit in 1.4 s.
const PROBE_MAX_SPAN: usize = 90;

fn probe_frames(ms: u32) -> usize {
    (PROBE_RATE as usize * ms as usize) / 1000
}

fn push_probe_silence(clip: &mut Vec<i16>, ms: u32) {
    let len = clip.len();
    clip.resize(len + probe_frames(ms) * 2, 0);
}

fn push_probe_tone(clip: &mut Vec<i16>, frequency: f32) {
    let frames = probe_frames(PROBE_TONE_MS);
    let fade = (PROBE_RATE as usize / 100).max(1); // 10 ms click-free edges
    for index in 0..frames {
        let edge = index.min(frames.saturating_sub(1).saturating_sub(index));
        let envelope = (edge as f32 / fade as f32).min(1.0);
        let value = (2.0 * std::f32::consts::PI * frequency * index as f32 / PROBE_RATE as f32)
            .sin()
            * PROBE_AMPLITUDE
            * envelope;
        let sample = (value * f32::from(i16::MAX)) as i16;
        clip.push(sample);
        clip.push(sample);
    }
}

/// The distinctive A-B-A pattern, repeated twice, as interleaved stereo i16 at
/// [`PROBE_RATE`]. Two repetitions tolerate a slow capture start.
fn probe_clip() -> Vec<i16> {
    let mut clip = Vec::with_capacity(PROBE_RATE as usize * 3);
    for _ in 0..2 {
        push_probe_tone(&mut clip, PROBE_TONE_A_HZ);
        push_probe_silence(&mut clip, PROBE_GAP_MS);
        push_probe_tone(&mut clip, PROBE_TONE_B_HZ);
        push_probe_silence(&mut clip, PROBE_GAP_MS);
        push_probe_tone(&mut clip, PROBE_TONE_A_HZ);
        push_probe_silence(&mut clip, PROBE_REPEAT_GAP_MS);
    }
    clip
}

/// Play the probe on `device_name` when it is a render endpoint, otherwise on
/// the default output, until `stop` is set. A capture-only "Stream Out"
/// endpoint cannot be a render target; the loopback capture still listens to
/// the SELECTED endpoint in [`verify_output_device`].
fn play_probe_clip(device_name: Option<&str>, stop: Arc<AtomicBool>) -> Result<()> {
    let _ = wasapi::initialize_mta();
    let device = match device_name.filter(|name| !name.is_empty()) {
        Some(name) => match find_device_by_name(&Direction::Render, name) {
            Some(device) => device,
            None => get_default_device(&Direction::Render)?,
        },
        None => get_default_device(&Direction::Render)?,
    };
    let mut client = device.get_iaudioclient()?;
    let (_def, min_period) = client.get_device_period()?;
    let desired = WaveFormat::new(32, 32, &SampleType::Float, PROBE_RATE as usize, 2, None);
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: min_period,
    };
    client.initialize_client(&desired, &Direction::Render, &mode)?;
    let event = client.set_get_eventhandle()?;
    let render_client = client.get_audiorenderclient()?;
    let buffer_frames = client.get_buffer_size()?;
    let clip = probe_clip();
    let mut cursor = 0_usize;
    let pre = clip_frames_to_bytes(&clip, &mut cursor, buffer_frames as usize);
    render_client.write_to_device(buffer_frames as usize, &pre, None)?;
    client.start_stream()?;
    while !stop.load(Ordering::Acquire) {
        if event.wait_for_event(200).is_err() {
            continue;
        }
        let padding = match client.get_current_padding() {
            Ok(padding) => padding,
            Err(_) => break,
        };
        let available = buffer_frames.saturating_sub(padding);
        if available == 0 {
            continue;
        }
        let chunk = clip_frames_to_bytes(&clip, &mut cursor, available as usize);
        let _ = render_client.write_to_device(available as usize, &chunk, None);
    }
    let _ = client.stop_stream();
    Ok(())
}

/// Guided-setup system-audio check on the selected output endpoint.
///
/// Plays [`probe_clip`] and records the endpoint's loopback at the same time.
/// The result is positive only when the ordered two-tone pattern is present in
/// the recording; a loud room or another app playing audio cannot pass it.
pub fn verify_output_device(sys_device: Option<String>) -> Result<OutputProbe> {
    let stop = Arc::new(AtomicBool::new(false));
    let play_stop = stop.clone();
    let play_device = sys_device.clone();
    let playback_failed = Arc::new(AtomicBool::new(false));
    let failed = playback_failed.clone();
    let playback = thread::Builder::new()
        .name("audio-probe".into())
        .spawn(move || {
            thread::sleep(Duration::from_millis(PROBE_START_DELAY_MS));
            if let Err(error) = play_probe_clip(play_device.as_deref(), play_stop) {
                log::warn!("guided output probe playback failed: {error:#}");
                failed.store(true, Ordering::Release);
            }
        })?;
    let captured = record_sys_blocking(PROBE_CAPTURE_MS, sys_device);
    stop.store(true, Ordering::Release);
    let _ = playback.join();
    if playback_failed.load(Ordering::Acquire) {
        return Err(anyhow!("output probe playback failed"));
    }
    let pcm = captured?;
    if pcm.is_empty() || rms_dbfs(&pcm) <= -60.0 {
        return Ok(OutputProbe::NoAudio);
    }
    Ok(if probe_present(&pcm) {
        OutputProbe::Confirmed
    } else {
        OutputProbe::NotDetected
    })
}

/// Goertzel power of one frequency in 16 kHz mono i16 samples.
fn goertzel_power(samples: &[i16], frequency: f32) -> f64 {
    let omega = 2.0 * std::f64::consts::PI * f64::from(frequency) / f64::from(TARGET_SAMPLE_RATE);
    let coeff = 2.0 * omega.cos();
    let (mut s1, mut s2) = (0.0_f64, 0.0_f64);
    for &sample in samples {
        let value = f64::from(sample) / 32768.0;
        let s0 = value + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    s1 * s1 + s2 * s2 - coeff * s1 * s2
}

/// Classify one analysis window: 1 = probe tone A dominates, 2 = tone B
/// dominates, 0 = silence or anything else. The dominant tone must also hold
/// most of the window's energy, which rejects broadband room audio.
fn probe_window_class(samples: &[i16]) -> u8 {
    let energy: f64 = samples
        .iter()
        .map(|&sample| {
            let value = f64::from(sample) / 32768.0;
            value * value
        })
        .sum();
    if samples.is_empty() || energy <= 0.0 {
        return 0;
    }
    let tone_a = goertzel_power(samples, PROBE_TONE_A_HZ).max(0.0);
    let tone_b = goertzel_power(samples, PROBE_TONE_B_HZ).max(0.0);
    let count = samples.len() as f64;
    let share_a = 2.0 * tone_a / (count * energy);
    let share_b = 2.0 * tone_b / (count * energy);
    // 0.30 leaves room for off-bin scalloping; broadband audio spreads its
    // energy far below this even when one frequency happens to dominate.
    if share_a > 0.30 && share_a > share_b * 3.0 {
        1
    } else if share_b > 0.30 && share_b > share_a * 3.0 {
        2
    } else {
        0
    }
}

/// True when the ordered A-B-A probe pattern is present in a 16 kHz mono
/// recording. Runs shorter than 48 ms are ignored so a single stray tone does
/// not count.
fn probe_present(samples: &[i16]) -> bool {
    if samples.len() < PROBE_WINDOW {
        return false;
    }
    let mut classes = Vec::new();
    let mut offset = 0_usize;
    while offset + PROBE_WINDOW <= samples.len() {
        classes.push(probe_window_class(&samples[offset..offset + PROBE_WINDOW]));
        offset += PROBE_HOP;
    }
    let mut runs = Vec::new();
    let mut start = 0_usize;
    for index in 1..=classes.len() {
        let current = if index == classes.len() {
            u8::MAX
        } else {
            classes[index]
        };
        if current != classes[start] {
            runs.push((classes[start], start, index));
            start = index;
        }
    }
    let runs: Vec<(u8, usize, usize)> = runs
        .into_iter()
        .filter(|(class, start, end)| *class != 0 && *end - *start >= PROBE_MIN_RUN)
        .collect();
    for (first, run_a1) in runs.iter().enumerate() {
        if run_a1.0 != 1 {
            continue;
        }
        for run_b in runs.iter().skip(first + 1) {
            if run_b.0 != 2 || run_b.1.saturating_sub(run_a1.2) > PROBE_MAX_GAP {
                continue;
            }
            for run_a2 in runs.iter().filter(|run| run.1 >= run_b.2) {
                if run_a2.0 == 1
                    && run_a2.1.saturating_sub(run_b.2) <= PROBE_MAX_GAP
                    && run_a2.2.saturating_sub(run_a1.1) <= PROBE_MAX_SPAN
                {
                    return true;
                }
            }
        }
    }
    false
}

pub fn record_mic_blocking(duration_ms: u64, mic_device: Option<String>) -> Result<Vec<i16>> {
    use std::time::Instant;

    let _ = wasapi::initialize_mta();

    let device = match mic_device.as_deref() {
        Some(name) if !name.is_empty() => find_device_by_name(&Direction::Capture, name)
            .ok_or_else(|| anyhow!("mic '{}' not found", name))?,
        _ => get_default_device(&Direction::Capture).context("default capture device")?,
    };

    let mut client = device.get_iaudioclient()?;
    let mix_format = client.get_mixformat()?;
    let actual_rate = mix_format.get_samplespersec();

    let desired = WaveFormat::new(32, 32, &SampleType::Float, actual_rate as usize, 1, None);
    let (_def, min_period) = client.get_device_period()?;
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: min_period,
    };

    client.initialize_client(&desired, &Direction::Capture, &mode)?;
    let event = client.set_get_eventhandle()?;
    let cap_client = client.get_audiocaptureclient()?;
    client.start_stream()?;

    let ratio = actual_rate as f64 / TARGET_SAMPLE_RATE as f64;
    let deadline = Instant::now() + std::time::Duration::from_millis(duration_ms);
    let mut byte_q: VecDeque<u8> = VecDeque::with_capacity(64 * 1024);
    let mut f32_all: Vec<f32> =
        Vec::with_capacity((actual_rate as usize) * (duration_ms as usize) / 1000);

    while Instant::now() < deadline {
        if event.wait_for_event(500).is_err() {
            continue;
        }
        byte_q.clear();
        if cap_client.read_from_device_to_deque(&mut byte_q).is_err() {
            continue;
        }
        while byte_q.len() >= 4 {
            let b = [
                byte_q.pop_front().unwrap(),
                byte_q.pop_front().unwrap(),
                byte_q.pop_front().unwrap(),
                byte_q.pop_front().unwrap(),
            ];
            f32_all.push(f32::from_le_bytes(b));
        }
    }
    let _ = client.stop_stream();

    Ok(resample_and_quantise(&f32_all, ratio))
}

/// Average-decimate `input` (f32, native rate, mono) → i16 at 16 kHz.
/// Simple but good enough for STT.
fn resample_and_quantise(input: &[f32], ratio: f64) -> Vec<i16> {
    if input.is_empty() || ratio <= 0.0 {
        return Vec::new();
    }
    let out_len = (input.len() as f64 / ratio).floor() as usize;
    let mut out = Vec::with_capacity(out_len);

    if (ratio - 3.0).abs() < 1e-6 {
        const INV_3: f32 = 1.0 / 3.0;
        let full_chunks = input.len() / 3;
        for i in 0..full_chunks {
            let idx = i * 3;
            let sum = input[idx] + input[idx + 1] + input[idx + 2];
            let mean = sum * INV_3;
            let clamped = mean.clamp(-1.0, 1.0);
            out.push((clamped * i16::MAX as f32) as i16);
        }
        return out;
    }

    for i in 0..out_len {
        let start = (i as f64 * ratio).floor() as usize;
        let end = (((i + 1) as f64 * ratio).floor() as usize).min(input.len());
        if start >= end {
            continue;
        }
        let mean: f32 = input[start..end].iter().copied().sum::<f32>() / (end - start) as f32;
        let clamped = mean.clamp(-1.0, 1.0);
        out.push((clamped * i16::MAX as f32) as i16);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failing_endpoint_does_not_hide_healthy_devices() {
        let inputs = collect_healthy_device_names(
            &Direction::Capture,
            [
                Ok("Mic A".to_string()),
                Err(anyhow!("endpoint unavailable")),
                Ok("Mic B".to_string()),
            ]
            .into_iter(),
        );
        assert_eq!(inputs, ["Mic A", "Mic B"]);
        let outputs = collect_healthy_device_names(
            &Direction::Render,
            [Err(anyhow!("name unavailable")), Ok("Speakers".to_string())].into_iter(),
        );
        assert_eq!(outputs, ["Speakers"]);
    }

    #[test]
    fn rms_dbfs_silence_and_full_scale() {
        // Empty / all-zero → -inf (silence).
        assert_eq!(rms_dbfs(&[]), f64::NEG_INFINITY);
        assert_eq!(rms_dbfs(&[0, 0, 0, 0]), f64::NEG_INFINITY);
        // Full-scale square wave → ~0 dBFS.
        let full = [i16::MAX, i16::MIN, i16::MAX, i16::MIN];
        let d = rms_dbfs(&full);
        assert!(d > -0.5 && d <= 0.0, "full-scale ~0 dBFS, got {d}");
        // A tiny signal sits well below the -45 dBFS speech threshold.
        assert!(
            rms_dbfs(&[10, -10, 10, -10]) < -45.0,
            "tiny signal must read as quiet"
        );
    }

    #[test]
    fn clip_frames_to_bytes_length_and_wrap() {
        let clip = [100i16, -100, 200, -200]; // 2 stereo frames
        let mut cursor = 0_usize;
        // 3 frames → 3 × 2ch × 4 bytes = 24; reads wrap past the clip end.
        let b = clip_frames_to_bytes(&clip, &mut cursor, 3);
        assert_eq!(b.len(), 24);
        assert_eq!(cursor, 6, "3 frames × 2 channels = 6 samples consumed");
        // Empty clip → silence, no panic / no div-by-zero.
        let mut c2 = 0_usize;
        let z = clip_frames_to_bytes(&[], &mut c2, 2);
        assert_eq!(z.len(), 16);
        assert!(z.iter().all(|&x| x == 0));
    }

    #[test]
    fn decimator_48k_to_16k_is_3_to_1() {
        let input: Vec<f32> = (0..48).map(|i| (i as f32) / 100.0).collect();
        let out = resample_and_quantise(&input, 3.0);
        // 48 / 3 = 16 samples out
        assert_eq!(out.len(), 16);
    }

    #[test]
    fn decimator_handles_empty() {
        let out = resample_and_quantise(&[], 3.0);
        assert!(out.is_empty());
    }

    /// INTEGRATION: a 1 kHz sine wave at 48 kHz, decimated 3:1, must still
    /// have its peak in autocorrelation at ~16 samples (= 1 kHz at 16 kHz).
    /// This proves frequency content is preserved — not just length.
    #[test]
    fn decimator_preserves_1khz_sine_frequency() {
        let sample_rate = 48_000.0;
        let target_rate = 16_000.0;
        let freq = 1000.0;
        let n_samples = 9600; // 200 ms
        let input: Vec<f32> = (0..n_samples)
            .map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / sample_rate).sin())
            .collect();

        let out = resample_and_quantise(&input, (sample_rate / target_rate) as f64);
        assert_eq!(out.len(), 3200, "200 ms at 16 kHz = 3200 samples");

        // Autocorrelation: find lag at peak (excluding lag=0). For 1 kHz at
        // 16 kHz, period = 16 samples → peak should be at lag 16 (±1).
        let signal: Vec<f32> = out.iter().map(|&s| s as f32 / i16::MAX as f32).collect();
        let mut best_lag = 0usize;
        let mut best_corr = f32::MIN;
        for lag in 8..=32 {
            let mut corr = 0.0;
            for i in 0..(signal.len() - lag) {
                corr += signal[i] * signal[i + lag];
            }
            if corr > best_corr {
                best_corr = corr;
                best_lag = lag;
            }
        }
        assert!(
            (16i32 - best_lag as i32).abs() <= 1,
            "expected period ≈16 samples (1 kHz at 16 kHz), got lag={best_lag}"
        );
    }

    #[test]
    fn decimator_ratio_one_is_identity_quantisation() {
        // ratio=1.0 means no resampling — output length == input length,
        // and each sample is just quantised to i16.
        let input = vec![0.0_f32, 0.5, -0.5, 1.0, -1.0];
        let out = resample_and_quantise(&input, 1.0);
        assert_eq!(out.len(), input.len());
        // Check sign + approximate magnitude on bounds.
        assert_eq!(out[0], 0);
        assert!(
            (out[3] - i16::MAX).abs() <= 1,
            "max should round to i16::MAX"
        );
    }

    #[test]
    fn decimator_oversaturation_clamped() {
        // f32 input > 1.0 should be clamped, not wrap around to negative.
        let input = vec![2.0_f32, -2.0, 5.5];
        let out = resample_and_quantise(&input, 1.0);
        assert_eq!(out[0], i16::MAX);
        assert_eq!(out[1], i16::MIN + 1, "−1.0 clamp * i16::MAX = i16::MIN+1");
        assert_eq!(out[2], i16::MAX);
    }

    #[test]
    fn decimator_preserves_average_amplitude() {
        // Constant DC signal at 0.5 should stay near 0.5 after averaging.
        let input = vec![0.5f32; 4800]; // 100 ms at 48k
        let out = resample_and_quantise(&input, 3.0);
        let target_i16 = (0.5 * i16::MAX as f32) as i16;
        for &s in &out {
            assert!(
                (s as i32 - target_i16 as i32).abs() <= 1,
                "DC must survive decimation: got {} expected {}",
                s,
                target_i16
            );
        }
    }

    /// Build a 16 kHz mono tone/silence sequence for the probe detector tests.
    fn synth_probe_sequence(segments: &[(f32, u32)]) -> Vec<i16> {
        let rate = TARGET_SAMPLE_RATE as usize;
        let mut out = Vec::new();
        for &(frequency, ms) in segments {
            let frames = rate * ms as usize / 1000;
            for index in 0..frames {
                let value = if frequency <= 0.0 {
                    0.0
                } else {
                    (2.0 * std::f32::consts::PI * frequency * index as f32 / rate as f32).sin()
                        * 0.2
                };
                out.push((value * f32::from(i16::MAX)) as i16);
            }
        }
        out
    }

    #[test]
    fn output_probe_hears_its_own_ordered_tone_pattern() {
        let pattern = [
            (PROBE_TONE_A_HZ, PROBE_TONE_MS),
            (0.0, PROBE_GAP_MS),
            (PROBE_TONE_B_HZ, PROBE_TONE_MS),
            (0.0, PROBE_GAP_MS),
            (PROBE_TONE_A_HZ, PROBE_TONE_MS),
            (0.0, PROBE_REPEAT_GAP_MS),
        ];
        let mut captured = synth_probe_sequence(&pattern);
        captured.extend(synth_probe_sequence(&pattern));
        assert!(probe_present(&captured));
    }

    #[test]
    fn output_probe_rejects_room_audio_and_the_reverse_order() {
        let reversed = [
            (PROBE_TONE_B_HZ, PROBE_TONE_MS),
            (0.0, PROBE_GAP_MS),
            (PROBE_TONE_A_HZ, PROBE_TONE_MS),
            (0.0, PROBE_GAP_MS),
            (PROBE_TONE_B_HZ, PROBE_TONE_MS),
            (0.0, PROBE_REPEAT_GAP_MS),
        ];
        let mut order = synth_probe_sequence(&reversed);
        order.extend(synth_probe_sequence(&reversed));
        assert!(!probe_present(&order), "the reverse order is not the probe");

        let room = synth_probe_sequence(&[(320.0, 900), (640.0, 700), (1_800.0, 900)]);
        assert!(!probe_present(&room), "plain room audio must not verify");
        assert!(!probe_present(&vec![0_i16; TARGET_SAMPLE_RATE as usize]));
        assert!(!probe_present(&[]));
    }
}
