//! PipeWire capture through its native PulseAudio transport.
//! Each stream owns its parec process; PCM is 16 kHz mono s16le throughout.

use crate::audio_metrics::{AudioMetrics, AudioMetricsSnapshot, Stream};
pub use crate::audio_pcm::{
    AudioChunk, AudioSource, DeviceList, TranscriptLine, TARGET_SAMPLE_RATE,
};
use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const CHUNK: usize = 3200;
const MAX_RECORDING: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemCaptureState {
    Pending,
    Running,
    Failed,
}

#[derive(Deserialize)]
struct Device {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    monitor_source: serde_json::Value,
}

struct OwnedChild(Child);
impl Drop for OwnedChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn command(executable: &str) -> Command {
    let mut cmd = Command::new(executable);
    crate::download::no_window(&mut cmd);
    // Capture tools must not survive an abrupt host termination either.
    let parent = std::process::id() as libc::pid_t;
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                libc::_exit(1);
            }
            Ok(())
        });
    }
    cmd
}

fn pactl(args: &[&str]) -> Result<Vec<u8>> {
    // timeout owns its process group and bounds inspection even if the server hangs.
    let out = command("timeout")
        .args(["--signal=KILL", "2s", "pactl"])
        .args(args)
        .stderr(Stdio::null())
        .output()
        .context("audio server inspection failed")?;
    if !out.status.success() || out.stdout.len() > 1024 * 1024 {
        bail!("audio server inspection unavailable");
    }
    Ok(out.stdout)
}

fn devices(source: AudioSource) -> Result<Vec<Device>> {
    let kind = if source == AudioSource::System {
        "sinks"
    } else {
        "sources"
    };
    serde_json::from_slice(&pactl(&["-f", "json", "list", kind])?)
        .context("invalid audio device response")
}

fn select_device<'a>(devices: &'a [Device], selected: &str) -> Result<&'a Device> {
    // A PulseAudio name can equal another device's display label.
    let exact = devices.iter().any(|device| device.name == selected);
    let mut matches = devices.iter().filter(|device| {
        if exact {
            device.name == selected
        } else {
            device.description == selected
        }
    });
    let device = matches
        .next()
        .ok_or_else(|| anyhow!("selected audio device unavailable"))?;
    if matches.next().is_some() {
        bail!("audio device name is ambiguous");
    }
    Ok(device)
}

fn resolve(source: AudioSource, selected: Option<&str>) -> Result<(String, String)> {
    resolve_with(source, selected, devices, |source| {
        let action = if source == AudioSource::System {
            "get-default-sink"
        } else {
            "get-default-source"
        };
        String::from_utf8(pactl(&[action])?).context("invalid default audio device")
    })
}

fn resolve_with(
    source: AudioSource,
    selected: Option<&str>,
    list: impl Fn(AudioSource) -> Result<Vec<Device>>,
    default: impl FnOnce(AudioSource) -> Result<String>,
) -> Result<(String, String)> {
    // Normalize before trying the optional headset/capture-input route.
    let selected = selected.filter(|name| !name.trim().is_empty());
    let mut all = list(source)?;
    let source = if source == AudioSource::System
        && selected.is_some_and(|name| !all.iter().any(|d| d.name == name || d.description == name))
    {
        // A selected system stream may be a headset mix/capture input. Never
        // replace a missing pinned choice with the default output monitor.
        all = list(AudioSource::Mic)?;
        AudioSource::Mic
    } else {
        source
    };
    let default_name;
    let name = match selected {
        Some(name) => name,
        None => {
            default_name = default(source)?;
            let name = default_name.trim();
            if name.is_empty() {
                bail!("default audio device unavailable");
            }
            name
        }
    };
    let device = select_device(&all, name)?;
    let capture = if source == AudioSource::System {
        device
            .monitor_source
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}.monitor", device.name))
    } else {
        device.name.clone()
    };
    Ok((device.name.clone(), capture))
}

pub fn list_devices() -> Result<DeviceList> {
    Ok(DeviceList {
        outputs: devices(AudioSource::System)?
            .into_iter()
            .map(|d| d.name)
            .collect(),
        inputs: devices(AudioSource::Mic)?
            .into_iter()
            .filter(|d| !d.name.ends_with(".monitor"))
            .map(|d| d.name)
            .collect(),
    })
}

fn nonblocking(stdout: &ChildStdout) -> Result<()> {
    let fd = stdout.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[derive(Default)]
struct SystemCaptureStatus {
    state: AtomicU8,
    error: Mutex<Option<String>>,
}

impl SystemCaptureStatus {
    fn pending(&self) {
        if let Ok(mut error) = self.error.lock() {
            *error = None;
        }
        self.state.store(0, Ordering::Release);
    }

    fn running(&self) {
        if let Ok(mut error) = self.error.lock() {
            *error = None;
        }
        self.state.store(1, Ordering::Release);
    }

    fn fail(&self, error: &anyhow::Error) {
        let cause = format!("{error:#}");
        if let Ok(mut slot) = self.error.lock() {
            // The route is re-resolved every second; log a cause once.
            if slot.as_deref() != Some(cause.as_str()) {
                eprintln!("[audio] system capture failed: {cause}");
                *slot = Some(cause);
            }
        }
        self.state.store(2, Ordering::Release);
    }
}

fn consecutive_quick_exits(previous: u8, elapsed: Duration) -> u8 {
    if elapsed < Duration::from_secs(3) {
        previous.saturating_add(1)
    } else {
        0
    }
}

#[derive(Default)]
struct CaptureRoute {
    name: Option<String>,
    quick_exits: u8,
}

impl CaptureRoute {
    fn select(&mut self, name: &str, status: Option<&SystemCaptureStatus>) -> bool {
        if self.name.as_deref() == Some(name) {
            return false;
        }
        self.name = Some(name.to_owned());
        self.quick_exits = 0;
        if let Some(status) = status {
            status.pending();
        }
        true
    }
}

struct Capture {
    child: OwnedChild,
    stdout: ChildStdout,
    tail: Option<u8>,
    started: Instant,
}

impl Capture {
    fn open(route: String) -> Result<Self> {
        let mut child = OwnedChild(
            command("parec")
                .args([
                    "--raw",
                    "--format=s16le",
                    "--rate=16000",
                    "--channels=1",
                    "--latency-msec=100",
                    "--client-name=Suflyor",
                    "--device",
                    &route,
                ])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|error| {
                    if error.kind() == std::io::ErrorKind::NotFound {
                        anyhow!("parec is missing; install parec and restart the session")
                    } else {
                        anyhow!(error).context("could not start parec")
                    }
                })?,
        );
        let stdout = child
            .0
            .stdout
            .take()
            .ok_or_else(|| anyhow!("audio capture pipe unavailable"))?;
        nonblocking(&stdout)?;
        Ok(Self {
            child,
            stdout,
            tail: None,
            started: Instant::now(),
        })
    }

    fn read(&mut self, into: &mut Vec<i16>) -> Result<()> {
        let mut bytes = [0u8; 8192];
        match self.stdout.read(&mut bytes) {
            Ok(0) => {
                if let Some(status) = self.child.0.try_wait().context("parec status read error")? {
                    bail!("parec exited with status {status}");
                }
                bail!("parec closed its audio stream");
            }
            Ok(n) => decode(&bytes[..n], &mut self.tail, into),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if let Some(status) = self.child.0.try_wait().context("parec status read error")? {
                    bail!("parec exited with status {status}");
                }
            }
            Err(e) => return Err(e).context("parec audio read error"),
        }
        Ok(())
    }
}

fn decode(bytes: &[u8], tail: &mut Option<u8>, samples: &mut Vec<i16>) {
    let mut bytes = bytes;
    if let Some(low) = tail.take() {
        if let Some((&high, rest)) = bytes.split_first() {
            samples.push(i16::from_le_bytes([low, high]));
            bytes = rest;
        } else {
            *tail = Some(low);
            return;
        }
    }
    let (pairs, remainder) = bytes.as_chunks::<2>();
    samples.extend(pairs.iter().map(|pair| i16::from_le_bytes(*pair)));
    *tail = remainder.first().copied();
}

pub struct CaptureHandle {
    stop: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
    system: Arc<SystemCaptureStatus>,
    metrics: Arc<AudioMetrics>,
}
impl CaptureHandle {
    pub fn metrics_snapshot(&self) -> AudioMetricsSnapshot {
        self.metrics.snapshot()
    }
    pub fn system_capture_state(&self) -> SystemCaptureState {
        match self.system.state.load(Ordering::Acquire) {
            0 => SystemCaptureState::Pending,
            1 => SystemCaptureState::Running,
            _ => SystemCaptureState::Failed,
        }
    }
    pub fn system_capture_error(&self) -> Option<String> {
        self.system
            .error
            .lock()
            .ok()
            .and_then(|error| error.clone())
    }
}
impl Drop for CaptureHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

pub fn start_capture(
    mic_device: Option<String>,
    sys_device: Option<String>,
) -> Result<(mpsc::Receiver<AudioChunk>, CaptureHandle)> {
    // Resolve at least one actual route before claiming a capture session can start.
    if resolve(AudioSource::Mic, mic_device.as_deref()).is_err()
        && resolve(AudioSource::System, sys_device.as_deref()).is_err()
    {
        bail!("no audio input or output route is available");
    }
    let (tx, rx) = mpsc::channel(128);
    let mut handle = CaptureHandle {
        stop: Arc::new(AtomicBool::new(false)),
        workers: Vec::new(),
        system: Arc::new(SystemCaptureStatus::default()),
        metrics: Arc::new(AudioMetrics::default()),
    };
    let start = Instant::now();
    for (source, selected) in [
        (AudioSource::Mic, mic_device),
        (AudioSource::System, sys_device),
    ] {
        let (stop, system, metrics, tx) = (
            handle.stop.clone(),
            handle.system.clone(),
            handle.metrics.clone(),
            tx.clone(),
        );
        let worker = thread::Builder::new()
            .name(format!("audio-{source:?}"))
            .spawn(move || capture_worker(source, selected, tx, stop, system, metrics, start))?;
        handle.workers.push(worker);
    }
    Ok((rx, handle))
}

fn capture_worker(
    source: AudioSource,
    selected: Option<String>,
    tx: mpsc::Sender<AudioChunk>,
    stop: Arc<AtomicBool>,
    system: Arc<SystemCaptureStatus>,
    metrics: Arc<AudioMetrics>,
    start: Instant,
) {
    let stream = if source == AudioSource::Mic {
        Stream::Mic
    } else {
        Stream::System
    };
    let mut capture: Option<Capture> = None;
    let mut samples = Vec::new();
    let mut next_route = Instant::now();
    let mut current = CaptureRoute::default();
    let system_status = (source == AudioSource::System).then_some(system.as_ref());
    while !stop.load(Ordering::Acquire) && !tx.is_closed() {
        if Instant::now() >= next_route {
            next_route = Instant::now() + Duration::from_secs(1);
            let desired = resolve(source, selected.as_deref());
            match desired {
                Ok((_, route)) if current.select(&route, system_status) || capture.is_none() => {
                    drop(capture.take());
                    samples.clear();
                    match Capture::open(route) {
                        Ok(active) => capture = Some(active),
                        Err(error) => {
                            if source == AudioSource::System {
                                system.fail(&error);
                            }
                        }
                    }
                }
                Err(error) => {
                    capture = None;
                    samples.clear();
                    if source == AudioSource::System {
                        system.fail(&error);
                    }
                }
                _ => {}
            }
        }
        if let Some(active) = capture.as_mut() {
            if let Err(error) = active.read(&mut samples) {
                current.quick_exits =
                    consecutive_quick_exits(current.quick_exits, active.started.elapsed());
                capture = None;
                samples.clear();
                if source == AudioSource::System {
                    if current.quick_exits >= 3 {
                        system.fail(&error);
                    } else {
                        let _ = system.state.compare_exchange(
                            1,
                            0,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        );
                    }
                }
            }
        }
        metrics.observe_pending_samples(stream, samples.len() as u64);
        while samples.len() >= CHUNK {
            if source == AudioSource::System {
                system.running();
            }
            let timestamp_ms = start.elapsed().as_millis() as u64;
            let chunk = AudioChunk {
                source,
                pcm_i16: samples.drain(..CHUNK).collect(),
                timestamp_ms,
            };
            match tx.try_send(chunk) {
                Ok(()) => metrics.record_emitted_chunk(stream, timestamp_ms),
                Err(mpsc::error::TrySendError::Full(_)) => metrics.record_queue_drop(stream),
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    stop.store(true, Ordering::Release);
                    break;
                }
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    if source == AudioSource::System {
        system.state.store(2, Ordering::Release);
    }
}

fn record(
    source: AudioSource,
    mic: Option<String>,
    sys: Option<String>,
    stop: Arc<AtomicBool>,
    duration: Duration,
    ready: impl FnOnce(),
) -> Result<Vec<i16>> {
    if stop.load(Ordering::Acquire) || duration.is_zero() {
        return Ok(Vec::new());
    }
    let selected = if source == AudioSource::Mic { mic } else { sys };
    let route = if source == AudioSource::Mic
        && selected
            .as_deref()
            .is_none_or(|name| name.trim().is_empty())
    {
        // Ask the server to resolve its default atomically when the stream opens.
        "@DEFAULT_SOURCE@".to_owned()
    } else {
        resolve(source, selected.as_deref())?.1
    };
    if stop.load(Ordering::Acquire) {
        return Ok(Vec::new());
    }
    let mut capture = Capture::open(route)?;
    let start = Instant::now();
    let mut recording_started = None;
    let mut ready = Some(ready);
    let mut samples = Vec::new();
    while !stop.load(Ordering::Acquire) {
        capture.read(&mut samples)?;
        if !samples.is_empty() && recording_started.is_none() {
            recording_started = Some(Instant::now());
            if let Some(notify) = ready.take() {
                notify();
            }
        }
        if let Some(active) = recording_started {
            if active.elapsed() >= duration.min(MAX_RECORDING) {
                break;
            }
        } else if start.elapsed() >= Duration::from_secs(3) {
            bail!("audio capture did not deliver PCM before its startup deadline");
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(samples)
}

pub fn record_source_until_stop(
    source: AudioSource,
    mic: Option<String>,
    sys: Option<String>,
    stop: Arc<AtomicBool>,
) -> Result<Vec<i16>> {
    record(source, mic, sys, stop, MAX_RECORDING, || {})
}

/// Only notify once a real sample from the requested source is buffered.
pub fn record_source_with_ready(
    source: AudioSource,
    mic: Option<String>,
    sys: Option<String>,
    stop: Arc<AtomicBool>,
    ready: impl FnOnce(),
) -> Result<Vec<i16>> {
    record(source, mic, sys, stop, MAX_RECORDING, ready)
}

pub fn record_sys_blocking(duration_ms: u64, device: Option<String>) -> Result<Vec<i16>> {
    record(
        AudioSource::System,
        None,
        device,
        Arc::new(AtomicBool::new(false)),
        Duration::from_millis(duration_ms),
        || {},
    )
}
pub fn record_mic_blocking(duration_ms: u64, device: Option<String>) -> Result<Vec<i16>> {
    record(
        AudioSource::Mic,
        device,
        None,
        Arc::new(AtomicBool::new(false)),
        Duration::from_millis(duration_ms),
        || {},
    )
}
#[must_use]
pub fn rms_dbfs(samples: &[i16]) -> f64 {
    if samples.is_empty() {
        return f64::NEG_INFINITY;
    }
    let power = samples
        .iter()
        .map(|s| (f64::from(*s) / 32768.0).powi(2))
        .sum::<f64>()
        / samples.len() as f64;
    10.0 * power.log10()
}

pub fn play_tone_and_capture(device: Option<String>) -> Result<Vec<i16>> {
    let (selected, route) = resolve(AudioSource::System, device.as_deref())?;
    let sink = if devices(AudioSource::System)?
        .iter()
        .any(|d| d.name == selected)
    {
        selected
    } else {
        String::from_utf8(pactl(&["get-default-sink"])?)?
            .trim()
            .to_owned()
    };
    let mut capture = Capture::open(route)?;
    let mut player = OwnedChild(
        command("paplay")
            .args([
                "--raw",
                "--format=s16le",
                "--rate=16000",
                "--channels=1",
                "--device",
                &sink,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let mut stdin = player
        .0
        .stdin
        .take()
        .ok_or_else(|| anyhow!("audio playback pipe unavailable"))?;
    let writer = thread::spawn(move || {
        let pcm: Vec<u8> = (0..32000)
            .flat_map(|n| {
                let value =
                    ((n as f32 * 440.0 * std::f32::consts::TAU / 16000.0).sin() * 12000.0) as i16;
                value.to_le_bytes()
            })
            .collect();
        stdin.write_all(&pcm)
    });
    let start = Instant::now();
    let mut samples = Vec::new();
    let result = (|| -> Result<()> {
        while start.elapsed() < Duration::from_millis(2500) {
            capture.read(&mut samples)?;
            thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    })();
    drop(player);
    let written = writer
        .join()
        .map_err(|_| anyhow!("audio tone writer failed"))?;
    result?;
    written?;
    Ok(samples)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    #[test]
    fn repeated_quick_exits_fail_but_a_stable_run_resets_the_count() {
        let mut exits = 0;
        for expected in 1..=3 {
            exits = consecutive_quick_exits(exits, Duration::from_millis(100));
            assert_eq!(exits, expected);
        }
        assert_eq!(consecutive_quick_exits(exits, Duration::from_secs(3)), 0);
        assert_eq!(consecutive_quick_exits(u8::MAX, Duration::ZERO), u8::MAX);
    }

    #[test]
    fn failed_system_capture_retains_the_cause() {
        let status = Arc::new(SystemCaptureStatus::default());
        status.fail(&anyhow!("parec exited with status 1"));
        let handle = CaptureHandle {
            stop: Arc::new(AtomicBool::new(false)),
            workers: Vec::new(),
            system: status,
            metrics: Arc::new(AudioMetrics::default()),
        };
        assert_eq!(handle.system_capture_state(), SystemCaptureState::Failed);
        assert_eq!(
            handle.system_capture_error().as_deref(),
            Some("parec exited with status 1")
        );
    }

    #[test]
    fn pcm_keeps_partial_bytes() {
        let (mut tail, mut samples) = (None, Vec::new());
        decode(&[1], &mut tail, &mut samples);
        decode(&[], &mut tail, &mut samples);
        decode(&[2, 3, 4, 5], &mut tail, &mut samples);
        assert_eq!(samples, [513, 1027]);
        assert_eq!(tail, Some(5));
    }
    #[test]
    fn pinned_selection_does_not_fallback_and_rejects_ambiguity() {
        let all: Vec<Device> = serde_json::from_str(
            r#"[{"name":"one","description":"Mic"},{"name":"two","description":"Mic"}]"#,
        )
        .unwrap();
        assert_eq!(select_device(&all, "one").unwrap().name, "one");
        assert!(select_device(&all, "missing").is_err());
        assert!(select_device(&all, "Mic").is_err());
    }
    #[test]
    fn exact_names_take_priority_over_descriptions() {
        let all: Vec<Device> = serde_json::from_str(
            r#"[{"name":"other","description":"output"},{"name":"output","description":"Speakers"}]"#,
        ).unwrap();
        assert_eq!(select_device(&all, "output").unwrap().name, "output");
        assert_eq!(select_device(&all, "Speakers").unwrap().name, "output");
    }

    #[test]
    fn empty_system_selection_keeps_the_default_output_route() {
        for selection in [None, Some(""), Some("   ")] {
            let route = resolve_with(
                AudioSource::System,
                selection,
                |source| {
                    assert_eq!(source, AudioSource::System);
                    Ok(serde_json::from_str(
                        r#"[{"name":"out","monitor_source":"custom.monitor"}]"#,
                    )
                    .unwrap())
                },
                |source| {
                    assert_eq!(source, AudioSource::System);
                    Ok("out\n".into())
                },
            )
            .unwrap();
            assert_eq!(route, ("out".into(), "custom.monitor".into()));
        }
        let route = resolve_with(
            AudioSource::System,
            Some("mix"),
            |source| {
                if source == AudioSource::System {
                    Ok(Vec::new())
                } else {
                    Ok(serde_json::from_str(r#"[{"name":"mix"}]"#).unwrap())
                }
            },
            |_| panic!("a pinned mixer must not fall back to the default"),
        )
        .unwrap();
        assert_eq!(route, ("mix".into(), "mix".into()));
    }

    #[test]
    fn changing_the_route_retires_the_previous_status_until_audio_arrives() {
        let status = SystemCaptureStatus::default();
        let mut current = CaptureRoute::default();
        assert!(current.select("first", Some(&status)));
        status.running();
        assert!(!current.select("first", Some(&status)));
        assert_eq!(status.state.load(Ordering::Acquire), 1);
        assert!(current.select("second", Some(&status)));
        assert_eq!(status.state.load(Ordering::Acquire), 0);
        status.fail(&anyhow!("previous route"));
        current.quick_exits = 3;
        assert!(!current.select("second", Some(&status)));
        assert_eq!(current.quick_exits, 3);
        assert_eq!(status.state.load(Ordering::Acquire), 2);
        assert!(current.select("third", Some(&status)));
        assert_eq!(current.quick_exits, 0);
        assert_eq!(status.state.load(Ordering::Acquire), 0);
        assert!(status.error.lock().unwrap().is_none());
        status.running();
        assert_eq!(status.state.load(Ordering::Acquire), 1);
    }

    #[test]
    fn precancelled_capture_never_starts_tools() {
        for source in [AudioSource::Mic, AudioSource::System] {
            assert!(
                record_source_until_stop(source, None, None, Arc::new(AtomicBool::new(true)))
                    .unwrap()
                    .is_empty()
            );
        }
        assert!(record_mic_blocking(0, None).unwrap().is_empty());
    }
    #[test]
    fn rms_reports_signal_and_silence() {
        assert_eq!(rms_dbfs(&[]), f64::NEG_INFINITY);
        assert_eq!(rms_dbfs(&[0; 10]), f64::NEG_INFINITY);
        assert!((rms_dbfs(&[16384, -16384]) + 6.0206).abs() < 0.001);
    }
    #[test]
    #[ignore = "requires dedicated PipeWire worker; records real system loopback"]
    fn live_tone_loopback() {
        let pcm = play_tone_and_capture(None).unwrap();
        assert!(pcm.len() > 16000, "short capture: {}", pcm.len());
        assert!(rms_dbfs(&pcm) > -30.0, "tone absent");
    }
    #[test]
    #[ignore = "requires dedicated PipeWire worker with microphone fixture"]
    fn live_system_capture_input_route() {
        let input = String::from_utf8(pactl(&["get-default-source"]).unwrap()).unwrap();
        let input = input.trim().to_owned();
        let (_, route) = resolve(AudioSource::System, Some(&input)).unwrap();
        assert_eq!(route, input);
        let samples = record_sys_blocking(500, Some(input)).unwrap();
        assert!(
            samples.len() >= 3200,
            "selected system input produced no PCM"
        );
    }
    #[test]
    #[ignore = "requires dedicated PipeWire worker with microphone fixture"]
    fn live_dual_capture_and_cleanup() {
        let (mut rx, handle) = start_capture(None, None).unwrap();
        let start = Instant::now();
        let (mut mic, mut sys) = (0, 0);
        while start.elapsed() < Duration::from_secs(4) {
            if let Ok(c) = rx.try_recv() {
                match c.source {
                    AudioSource::Mic => mic += c.pcm_i16.len(),
                    AudioSource::System => sys += c.pcm_i16.len(),
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(mic >= 16000 && sys >= 16000, "missing streams: {mic}/{sys}");
        let start = Instant::now();
        drop(handle);
        assert!(start.elapsed() < Duration::from_secs(5));
        while rx.try_recv().is_ok() {}
        assert!(rx.is_closed());
    }
}
