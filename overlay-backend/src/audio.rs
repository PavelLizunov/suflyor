//! Audio capture: WASAPI loopback (system output) + microphone.
//!
//! Two independent threads, both delivering AudioChunk into a single
//! tokio::mpsc channel. Both streams are resampled to 16 kHz mono i16
//! before emission (Groq Whisper input format).
//!
//! Loopback trick: open a *render* endpoint, but initialise its
//! IAudioClient with Direction::Capture — WASAPI returns the audio
//! that's being played back. This is the same approach pluely uses.

pub use crate::audio_pcm::rms_dbfs;
use crate::audio_pcm::{resample_and_quantise, CaptureLimit};
pub use crate::audio_pcm::{
    AudioChunk, AudioSource, DeviceList, TranscriptLine, TARGET_SAMPLE_RATE,
};
pub use crate::audio_probe::OutputProbe;
use crate::audio_probe::{classify_output_probe, probe_clip, PROBE_RATE};
use crate::audio_route::{
    DeviceSelection, RecoveryDecision, RecoveryPolicy, RecoveryReason, RouteWatcher,
};
use anyhow::{anyhow, Context, Result};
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

/// Enumerate render + capture endpoints for settings dropdowns.
pub fn list_devices() -> Result<DeviceList> {
    let _ = wasapi::initialize_mta();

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

/// Some headset mixers expose system sound through a capture endpoint.
fn capture_device(
    direction: Direction,
    selected: Option<&str>,
) -> Result<(wasapi::Device, Direction)> {
    let Some(name) = selected else {
        return Ok((get_default_device(&direction)?, direction));
    };
    if let Some(device) = find_device_by_name(&direction, name) {
        return Ok((device, direction));
    }
    let other = match direction {
        Direction::Render => Direction::Capture,
        Direction::Capture => Direction::Render,
    };
    find_device_by_name(&other, name)
        .map(|device| (device, other))
        .ok_or_else(|| anyhow!("selected device unavailable"))
}

fn drain_f32(bytes: &mut VecDeque<u8>, samples: &mut Vec<f32>) {
    let (frames, _) = bytes.make_contiguous().as_chunks::<4>();
    let consumed = frames.len() * 4;
    samples.extend(frames.iter().copied().map(f32::from_le_bytes));
    bytes.drain(..consumed);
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

/// Start both recovery loops. A temporary device failure is retried.
pub fn start_capture(
    mic_device: Option<String>,
    sys_device: Option<String>,
) -> Result<(mpsc::Receiver<AudioChunk>, CaptureHandle)> {
    start_capture_with(mic_device, sys_device, |source, device, tx, stop| {
        let (name, direction) = match source {
            AudioSource::System => ("audio-system", Direction::Render),
            AudioSource::Mic => ("audio-mic", Direction::Capture),
        };
        thread::Builder::new()
            .name(name.into())
            .spawn(move || capture_with_recovery(source, direction, device, tx, stop))?;
        Ok(())
    })
}

fn start_capture_with(
    mic_device: Option<String>,
    sys_device: Option<String>,
    mut spawn: impl FnMut(
        AudioSource,
        Option<String>,
        mpsc::Sender<AudioChunk>,
        Arc<AtomicBool>,
    ) -> std::io::Result<()>,
) -> Result<(mpsc::Receiver<AudioChunk>, CaptureHandle)> {
    let (tx, rx) = mpsc::channel::<AudioChunk>(128);
    // Own the stop flag before the first spawn. If the second spawn fails,
    // dropping this handle also stops a worker retrying a missing endpoint.
    let handle = CaptureHandle {
        stop: Arc::new(AtomicBool::new(false)),
    };
    spawn(
        AudioSource::System,
        sys_device,
        tx.clone(),
        handle.stop.clone(),
    )?;
    spawn(AudioSource::Mic, mic_device, tx, handle.stop.clone())?;
    Ok((rx, handle))
}

/// Reopen an endpoint that Windows invalidates during a headset/profile switch.
fn capture_with_recovery(
    source: AudioSource,
    endpoint_dir: Direction,
    device_name: Option<String>,
    tx: mpsc::Sender<AudioChunk>,
    stop: Arc<AtomicBool>,
) {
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

    let (device, used_dir) = capture_device(endpoint_dir, selection.configured_name())?;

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
        drain_f32(&mut byte_q, &mut f32_buf);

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
    if stop.load(Ordering::Acquire) {
        return Ok(Vec::new());
    }
    let _ = wasapi::initialize_mta();
    let (name, direction) = match source {
        AudioSource::Mic => (mic_device, Direction::Capture),
        AudioSource::System => (sys_device, Direction::Render),
    };
    let selected = DeviceSelection::from_configured(name);
    let (device, _) = capture_device(direction, selected.configured_name())?;
    record_device(&device, CaptureLimit::Manual(&stop), None)
}

/// Fixed probes and push-to-talk use the same native-rate mono capture.
fn record_device(
    device: &wasapi::Device,
    limit: CaptureLimit<'_>,
    start_playback: Option<std::sync::mpsc::Sender<()>>,
) -> Result<Vec<i16>> {
    let wait = Duration::from_millis(500);
    if limit.next_poll(Duration::ZERO, wait).is_none() {
        return Ok(Vec::new());
    }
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

    let started = Instant::now();
    if let Some(ready) = start_playback {
        let _ = ready.send(());
    }
    let mut byte_q: VecDeque<u8> = VecDeque::with_capacity(64 * 1024);
    let mut all_f32 = Vec::new();
    while let Some(poll) = limit.next_poll(started.elapsed(), wait) {
        if event
            .wait_for_event(poll.as_millis().max(1) as u32)
            .is_err()
        {
            continue;
        }
        byte_q.clear();
        if cap_client.read_from_device_to_deque(&mut byte_q).is_err() {
            continue;
        }
        drain_f32(&mut byte_q, &mut all_f32);
    }

    let _ = client.stop_stream();
    let ratio = actual_rate as f64 / TARGET_SAMPLE_RATE as f64;
    Ok(resample_and_quantise(&all_f32, ratio))
}

/// Record the selected system audio for a fixed duration after opening it.
/// This is the passive, blocking check used by the system-audio chip.
pub fn record_sys_blocking(duration_ms: u64, sys_device: Option<String>) -> Result<Vec<i16>> {
    let _ = wasapi::initialize_mta();
    let selected = DeviceSelection::from_configured(sys_device);
    let (device, _) = capture_device(Direction::Render, selected.configured_name())?;
    record_device(
        &device,
        CaptureLimit::Timed(Duration::from_millis(duration_ms)),
        None,
    )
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

/// Open the render endpoint by its stable ID in the playback thread.
fn play_clip(render_id: &str, clip: &[i16], rate: u32, stop: &AtomicBool) -> Result<()> {
    let _ = wasapi::initialize_mta();
    let device = DeviceEnumerator::new()?.get_device(render_id)?;
    let mut client = device.get_iaudioclient()?;
    let (_def, min_period) = client.get_device_period()?;
    let desired = WaveFormat::new(32, 32, &SampleType::Float, rate as usize, 2, None);
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: min_period,
    };
    client.initialize_client(&desired, &Direction::Render, &mode)?;
    let event = client.set_get_eventhandle()?;
    let render_client = client.get_audiorenderclient()?;
    let buffer_frames = client.get_buffer_size()?;
    let mut cursor = 0_usize;
    // Pre-fill the entire buffer before starting, then top it up on each event.
    let pre = clip_frames_to_bytes(clip, &mut cursor, buffer_frames as usize);
    render_client.write_to_device(buffer_frames as usize, &pre, None)?;
    client.start_stream()?;
    let playback = (|| -> Result<()> {
        while !stop.load(Ordering::Acquire) {
            if event.wait_for_event(200).is_err() {
                continue;
            }
            let padding = client.get_current_padding()?;
            let avail = buffer_frames.saturating_sub(padding);
            if avail > 0 {
                let chunk = clip_frames_to_bytes(clip, &mut cursor, avail as usize);
                render_client.write_to_device(avail as usize, &chunk, None)?;
            }
        }
        Ok(())
    })();
    let _ = client.stop_stream();
    playback
}

fn render_id_for_probe(
    direction: Direction,
    selected: impl FnOnce() -> Result<String>,
    default: impl FnOnce() -> Result<String>,
) -> Result<String> {
    match direction {
        Direction::Render => selected(),
        // A capture-only headset mix cannot play sound itself.
        Direction::Capture => default(),
    }
}

fn capture_with_clip(
    sys_device: Option<String>,
    clip: Vec<i16>,
    rate: u32,
    playback_delay_ms: u64,
    duration_ms: u64,
) -> Result<Vec<i16>> {
    let _ = wasapi::initialize_mta();
    let selected = DeviceSelection::from_configured(sys_device);
    let (device, direction) = capture_device(Direction::Render, selected.configured_name())?;
    let render_id = render_id_for_probe(
        direction,
        || Ok(device.get_id()?),
        || Ok(get_default_device(&Direction::Render)?.get_id()?),
    )?;
    let stop = Arc::new(AtomicBool::new(false));
    let play_stop = stop.clone();
    // A failed loopback start drops the sender without playing a cue.
    let (start_playback, ready) = std::sync::mpsc::channel();
    let playback = thread::Builder::new()
        .name("audio-probe".into())
        .spawn(move || {
            if ready.recv().is_err() {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(playback_delay_ms));
            if play_stop.load(Ordering::Acquire) {
                return Ok(());
            }
            play_clip(&render_id, &clip, rate, &play_stop)
        })?;
    let captured = record_device(
        &device,
        CaptureLimit::Timed(Duration::from_millis(duration_ms)),
        Some(start_playback),
    );
    stop.store(true, Ordering::Release);
    playback
        .join()
        .map_err(|_| anyhow!("output probe playback interrupted"))??;
    captured
}

/// Play the diagnostics cue through the selected output and record its loopback.
pub fn play_tone_and_capture(sys_device: Option<String>) -> Result<Vec<i16>> {
    let clip: Vec<i16> = DIAG_CHIME_S16
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect();
    capture_with_clip(sys_device, clip, DIAG_CHIME_RATE, 0, 1200)
}

/// Let the loopback capture come up before the first tone.
const PROBE_START_DELAY_MS: u64 = 450;
/// Capture long enough for both pattern repetitions plus stream startup.
const PROBE_CAPTURE_MS: u64 = 3_000;

/// Guided-setup system-audio check on the selected output endpoint.
///
/// Plays [`probe_clip`] and records the endpoint's loopback at the same time.
/// The result is positive only when the ordered two-tone pattern is present in
/// the recording; a loud room or another app playing audio cannot pass it.
pub fn verify_output_device(sys_device: Option<String>) -> Result<OutputProbe> {
    capture_with_clip(
        sys_device,
        probe_clip(2),
        PROBE_RATE,
        PROBE_START_DELAY_MS,
        PROBE_CAPTURE_MS,
    )
    .map(|pcm| classify_output_probe(&pcm))
}

pub fn record_mic_blocking(duration_ms: u64, mic_device: Option<String>) -> Result<Vec<i16>> {
    let _ = wasapi::initialize_mta();
    let device = match mic_device.as_deref() {
        Some(name) if !name.is_empty() => find_device_by_name(&Direction::Capture, name)
            .ok_or_else(|| anyhow!("mic '{}' not found", name))?,
        _ => get_default_device(&Direction::Capture).context("default capture device")?,
    };

    record_device(
        &device,
        CaptureLimit::Timed(Duration::from_millis(duration_ms)),
        None,
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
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
    fn second_worker_spawn_failure_stops_the_first_recovery_loop() {
        let mut first = None;
        let result = start_capture_with(None, Some("missing".into()), |source, _, _, stop| {
            if source == AudioSource::System {
                first = Some(stop);
                Ok(())
            } else {
                Err(std::io::Error::other("synthetic launch failure"))
            }
        });
        assert!(result.is_err());
        assert!(first.unwrap().load(Ordering::Acquire));
    }

    #[test]
    fn probe_uses_the_actual_render_endpoint_and_preserves_capture_only_mixers() {
        let selected = || Ok("selected".to_string());
        let default = || Ok("default".to_string());
        assert_eq!(
            render_id_for_probe(Direction::Render, selected, default).unwrap(),
            "selected"
        );
        assert_eq!(
            render_id_for_probe(Direction::Capture, selected, default).unwrap(),
            "default"
        );
        assert!(
            render_id_for_probe(Direction::Render, || Err(anyhow!("missing")), default).is_err()
        );
    }

    #[test]
    fn f32_decoder_consumes_only_complete_samples() {
        let mut bytes = VecDeque::from(0.25f32.to_le_bytes().to_vec());
        bytes.extend((-0.5f32).to_le_bytes());
        bytes.push_back(12);
        let mut samples = vec![0.75];
        drain_f32(&mut bytes, &mut samples);
        assert_eq!(samples, [0.75, 0.25, -0.5]);
        assert_eq!(bytes, VecDeque::from([12]));
    }

    #[test]
    fn clip_frames_to_bytes_length_and_wrap() {
        let clip = [100i16, -100, 200, -200]; // 2 stereo frames
        let mut cursor = 0_usize;
        // 3 frames → 3 × 2ch × 4 bytes = 24; reads wrap past the clip end.
        let b = clip_frames_to_bytes(&clip, &mut cursor, 3);
        let (samples, tail) = b.as_chunks::<4>();
        assert!(tail.is_empty());
        let actual = samples
            .iter()
            .copied()
            .map(f32::from_le_bytes)
            .collect::<Vec<_>>();
        assert_eq!(
            actual,
            [100_i16, -100, 200, -200, 100, -100].map(|s| f32::from(s) / 32768.0)
        );
        assert_eq!(cursor, 6, "3 frames × 2 channels = 6 samples consumed");
        let next = clip_frames_to_bytes(&clip, &mut cursor, 1);
        assert_eq!(
            &next[..],
            &b[8..16],
            "the next write starts at the second stereo frame"
        );
        // Empty clip → silence, no panic / no div-by-zero.
        let mut c2 = 0_usize;
        let z = clip_frames_to_bytes(&[], &mut c2, 2);
        assert_eq!(z.len(), 16);
        assert!(z.iter().all(|&x| x == 0));
    }
}
