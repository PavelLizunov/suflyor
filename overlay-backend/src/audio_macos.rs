//! macOS audio seam — production runtime for BOTH sources. Microphone: REAL
//! capture via AVAudioEngine with a synchronous start
//! report. System audio: REAL capture through the private Core Audio process
//! tap + aggregate device in `native/macos/system_capture.m` (same bounded
//! ring C ABI as the mic bridge), started asynchronously on its own worker
//! because first-run TCC consent can block `system_capture_start` or restart
//! the audio stack. Microphone selection is independent of the system tap.
//!
//! Architecture: tiny Objective-C bridges (`native/macos/mic_capture.m`,
//! `native/macos/system_capture.m`, compiled by `build.rs`) each own one
//! capture pipeline + a preallocated bounded SPSC f32 mono ring. The
//! realtime tap only downmixes into the ring and updates C11 atomics — no
//! Rust callback, allocation, lock, I/O, or logging in the tap. One named
//! Rust worker thread per source drains its ring every ~20 ms, accumulates
//! ~200 ms at the native rate, converts to 16 kHz mono i16 using the
//! shared PCM converter, and
//! `try_send`s `AudioChunk` into the shared Tokio channel (capacity 128,
//! non-blocking — mirroring the Windows drop-don't-park policy).
//!
//! Only an explicit request asks for microphone permission. A session can
//! continue with the system source alone after a microphone startup failure.
//! Core Audio can block on first-use system consent. Session capture starts
//! the tap on its audio-sys worker. Blocking probes and push-to-talk open
//! their own controllers on the calling background thread.

use crate::audio_metrics::{AudioMetrics, AudioMetricsSnapshot, Stream};
pub use crate::audio_pcm::rms_dbfs;
use crate::audio_pcm::{resample_and_quantise, CaptureLimit};
pub use crate::audio_pcm::{
    AudioChunk, AudioSource, DeviceList, TranscriptLine, TARGET_SAMPLE_RATE,
};
pub use crate::audio_probe::OutputProbe;
use crate::audio_probe::{classify_output_probe, probe_clip, PROBE_RATE};
use crate::config::{MACOS_MIC_FALLBACK_PREFIX, MACOS_MIC_UID_PREFIX};
use anyhow::{anyhow, Result};
use std::ffi::{c_char, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// Tap buffer size requested from AVAudioEngine (frames).
const NATIVE_BUFFER_FRAMES: u32 = 1024;

/// Worker drain period — the ring is polled on this cadence.
const DRAIN_INTERVAL: Duration = Duration::from_millis(20);
const MIC_VERIFY_INTERVAL: Duration = Duration::from_millis(200);
const OUTPUT_VERIFY_INTERVAL: Duration = Duration::from_millis(200);

/// AirPods/Core Audio route transitions can take a few seconds to settle.
const ROUTE_RESTART_DELAY: Duration = Duration::from_millis(500);

/// Native category-only start errors, mirrored from `mic_capture.m`.
const MIC_START_PERMISSION: i32 = 1;
const MIC_START_NO_INPUT: i32 = 2;
const MIC_START_SELECTED_MISSING: i32 = 4;
const MIC_START_SELECTED_BINDING: i32 = 5;

/// Native category-only start errors, mirrored from `system_capture.m`.
const SYS_START_TAP: i32 = 1;
const SYS_START_AGGREGATE: i32 = 2;
const SYS_START_FORMAT: i32 = 3;
const SYS_START_IO_PROC: i32 = 4;
const SYS_START_DEVICE: i32 = 5; // AudioDeviceStart refused (incl. TCC)
const SYS_START_NO_MEMORY: i32 = 6;
const SYS_START_OUTPUT_UNAVAILABLE: i32 = 7;

/// System worker lifecycle states — see `CaptureHandle::drop` for why the
/// pending state is the only one that is not joinable.
const SYSTEM_WORKER_PENDING: u8 = 0; // inside system_capture_start (may block in TCC)
const SYSTEM_WORKER_RUNNING: u8 = 1; // start returned; draining or tearing down
const SYSTEM_WORKER_FINISHED: u8 = 2; // worker returned; native tap already gone
const SYSTEM_WORKER_WAITING_FOR_OUTPUT: u8 = 3;

// --- Native bridge (mic_capture.m) -----------------------------------------

/// Opaque controller owned by the native side; only handled as a pointer.
#[repr(C)]
struct MicController {
    _opaque: [u8; 0],
}

extern "C" {
    fn mic_capture_permission_status() -> u32;
    fn mic_capture_request_permission(
        callback: extern "C" fn(u32, *mut c_void),
        context: *mut c_void,
    );
    fn mic_capture_start(
        buffer_frames: u32,
        uid: *const c_char,
        out_sample_rate: *mut f64,
        out_error: *mut i32,
    ) -> *mut MicController;
    fn mic_capture_list_inputs(
        callback: extern "C" fn(*const c_char, *const c_char, *mut c_void),
        context: *mut c_void,
    ) -> bool;
    fn mic_capture_ring_capacity(controller: *const MicController) -> u32;
    fn mic_capture_read(controller: *mut MicController, dst: *mut f32, max_frames: u32) -> u32;
    fn mic_capture_take_dropped(controller: *mut MicController) -> u64;
    fn mic_capture_take_route_change(controller: *mut MicController, verify_device: bool) -> bool;
    fn mic_capture_stop(controller: *mut MicController);
    fn mic_capture_copy_default_input_name() -> *mut c_char;
    fn mic_capture_copy_default_output_name() -> *mut c_char;
    fn mic_capture_free_string(ptr: *mut c_char);
}

/// Convert a native C string pointer returned by native bridges to `Option<String>`,
/// safely freeing the native memory before returning.
/// Missing, null, or empty/whitespace strings return `None`.
unsafe fn free_and_convert_c_string(ptr: *mut c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let c_str = unsafe { CStr::from_ptr(ptr) };
    let res = c_str.to_str().ok().map(|s| s.to_string());
    unsafe { mic_capture_free_string(ptr) };
    res.filter(|s| !s.trim().is_empty())
}

// --- Native bridge (system_capture.m) — private Core Audio process tap -----
//
// Continuous capture starts on the audio-sys worker without waiting for
// first-run TCC consent. Blocking probes and push-to-talk must run on a
// background thread as well (see `CaptureHandle::drop` for teardown).

#[repr(C)]
struct SystemCaptureController {
    _opaque: [u8; 0],
}

extern "C" {
    fn system_capture_start(
        buffer_frames: u32,
        uid: *const c_char,
        out_sample_rate: *mut f64,
        out_error: *mut i32,
    ) -> *mut SystemCaptureController;
    fn system_capture_ring_capacity(controller: *const SystemCaptureController) -> u32;
    fn system_capture_read(
        controller: *mut SystemCaptureController,
        dst: *mut f32,
        max_frames: u32,
    ) -> u32;
    fn system_capture_take_dropped(controller: *mut SystemCaptureController) -> u64;
    fn system_capture_take_route_change(
        controller: *mut SystemCaptureController,
        verify_output: bool,
    ) -> u32;
    fn system_capture_stop(controller: *mut SystemCaptureController);
    fn system_capture_list_outputs(
        callback: extern "C" fn(*const c_char, *const c_char, *mut c_void),
        context: *mut c_void,
    ) -> bool;
}

struct SystemRoute(Option<CString>);

impl SystemRoute {
    fn new(uid: Option<&str>) -> Result<Self, i32> {
        let uid = uid
            .map(|uid| {
                if uid.is_empty() {
                    return Err(SYS_START_OUTPUT_UNAVAILABLE);
                }
                CString::new(uid).map_err(|_| SYS_START_OUTPUT_UNAVAILABLE)
            })
            .transpose()?;
        Ok(Self(uid))
    }

    fn start(&self) -> Result<(*mut SystemCaptureController, f64), i32> {
        let uid = self.0.as_ref().map_or(std::ptr::null(), |uid| uid.as_ptr());
        let mut sample_rate = 0.0;
        let mut error = 0;
        let controller = unsafe {
            system_capture_start(NATIVE_BUFFER_FRAMES, uid, &mut sample_rate, &mut error)
        };
        if controller.is_null() {
            Err(error)
        } else {
            Ok((controller, sample_rate))
        }
    }
}

fn system_route_changed(controller: *mut SystemCaptureController, checked: &mut Instant) -> bool {
    let verify = checked.elapsed() >= OUTPUT_VERIFY_INTERVAL;
    if verify {
        *checked = Instant::now();
    }
    unsafe { system_capture_take_route_change(controller, verify) != 0 }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum MicrophonePermission {
    NotDetermined = 0,
    Restricted = 1,
    Denied = 2,
    Authorized = 3,
}

impl MicrophonePermission {
    fn from_raw(raw: u32) -> Self {
        match raw {
            1 => Self::Restricted,
            2 => Self::Denied,
            3 => Self::Authorized,
            _ => Self::NotDetermined,
        }
    }
}

extern "C" fn permission_callback<F>(raw: u32, context: *mut c_void)
where
    F: FnOnce(MicrophonePermission) + Send + 'static,
{
    // SAFETY: request_microphone_permission creates this Box and the native
    // bridge invokes its completion exactly once, including terminal states.
    let callback = unsafe { Box::from_raw(context.cast::<F>()) };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        callback(MicrophonePermission::from_raw(raw));
    }));
}

/// Current TCC microphone state. This never opens a prompt.
pub fn microphone_permission() -> MicrophonePermission {
    // SAFETY: status has no pointers and only queries AVFoundation.
    MicrophonePermission::from_raw(unsafe { mic_capture_permission_status() })
}

/// Request microphone permission after an explicit user action.
///
/// AVFoundation owns the native completion until it fires. The boxed Rust
/// closure is then reclaimed exactly once by `permission_callback`.
///
/// A process without an attributable bundle identity and non-empty purpose
/// string cannot own a microphone TCC prompt, so the bridge answers
/// `Restricted` synchronously instead of forwarding the request (see
/// `mic_capture.m`).
pub fn request_microphone_permission<F>(callback: F)
where
    F: FnOnce(MicrophonePermission) + Send + 'static,
{
    let context = Box::into_raw(Box::new(callback)).cast::<c_void>();
    // SAFETY: context remains valid until the exactly-once native callback.
    unsafe { mic_capture_request_permission(permission_callback::<F>, context) };
}

struct MicStartupError {
    error: anyhow::Error,
    terminal: bool,
}

struct MicRoute {
    preferred: Option<CString>,
    allow_fallback: bool,
    using_fallback: bool,
}

impl MicRoute {
    fn new(device: Option<&str>) -> Result<Self> {
        let fallback_uid = device.and_then(|device| device.strip_prefix(MACOS_MIC_FALLBACK_PREFIX));
        let uid = fallback_uid
            .or_else(|| device.and_then(|device| device.strip_prefix(MACOS_MIC_UID_PREFIX)));
        let preferred = match uid {
            Some("") => return Err(start_error_message(MIC_START_SELECTED_BINDING)),
            Some(uid) => Some(
                CString::new(uid).map_err(|_| start_error_message(MIC_START_SELECTED_BINDING))?,
            ),
            None => None,
        };
        Ok(Self {
            preferred,
            allow_fallback: fallback_uid.is_some(),
            using_fallback: false,
        })
    }

    fn open_with<T>(
        &mut self,
        mut open: impl FnMut(Option<&CStr>) -> Result<T, i32>,
    ) -> Result<T, i32> {
        if self.using_fallback {
            return open(None);
        }
        match open(self.preferred.as_deref()) {
            Err(MIC_START_SELECTED_MISSING) if self.allow_fallback => {
                let opened = open(None)?;
                self.using_fallback = true;
                Ok(opened)
            }
            result => result,
        }
    }

    fn open(&mut self) -> Result<(*mut MicController, f64), i32> {
        self.open_with(|uid| {
            let mut rate = 0.0;
            let mut error = 0;
            let uid = uid.map_or(std::ptr::null(), CStr::as_ptr);
            let controller =
                unsafe { mic_capture_start(NATIVE_BUFFER_FRAMES, uid, &mut rate, &mut error) };
            if controller.is_null() {
                Err(error)
            } else {
                Ok((controller, rate))
            }
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicRouteError {
    Unavailable,
    Unverified,
    Interrupted,
}

impl std::fmt::Display for MicRouteError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Unavailable => "selected microphone is unavailable",
            Self::Unverified => "could not verify the selected microphone route",
            Self::Interrupted => "microphone route changed during recording",
        })
    }
}

impl std::error::Error for MicRouteError {}

fn start_error_message(code: i32) -> anyhow::Error {
    match code {
        MIC_START_PERMISSION => anyhow!(
            "microphone capture unavailable: macOS microphone permission is not granted \
             (not determined, denied, or restricted) — enable it in System Settings > \
             Privacy & Security > Microphone"
        ),
        MIC_START_NO_INPUT => anyhow!("microphone capture unavailable: no input device"),
        MIC_START_SELECTED_MISSING => MicRouteError::Unavailable.into(),
        MIC_START_SELECTED_BINDING => MicRouteError::Unverified.into(),
        _ => anyhow!("microphone capture unavailable: AVAudioEngine failed to start"),
    }
}

/// Map a `system_capture.m` start category to a safe, generic user-facing
/// message. No URLs, no raw audio, no private host data — category only.
fn system_start_error_message(code: i32) -> &'static str {
    match code {
        SYS_START_DEVICE => {
            "system audio capture unavailable: Core Audio could not start system audio \
             capture — check that Suflyor is allowed in System Settings > Privacy & \
             Security > Screen & System Audio Recording, then restart Suflyor"
        }
        SYS_START_TAP | SYS_START_AGGREGATE => {
            "system audio capture unavailable: macOS refused to create the system audio tap"
        }
        SYS_START_FORMAT => {
            "system audio capture unavailable: system audio tap format is not readable"
        }
        SYS_START_IO_PROC => {
            "system audio capture unavailable: system audio tap callback was refused"
        }
        SYS_START_NO_MEMORY => {
            "system audio capture unavailable: not enough memory for the system audio tap"
        }
        SYS_START_OUTPUT_UNAVAILABLE => "selected system audio output unavailable",
        _ => "system audio capture unavailable: Core Audio failed to start",
    }
}

/// The only state that is NOT joinable: while `system_capture_start` is
/// still pending, joining would park the caller inside native TCC/Core Audio
/// code we do not control. Running/finished workers observe the stop flag
/// and exit promptly, so joining them is bounded.
fn system_worker_joinable(state: u8) -> bool {
    state != SYSTEM_WORKER_PENDING
}

// --- Public API (mirrors audio_unavailable.rs) ------------------------------

pub fn list_microphone_devices() -> Result<Vec<(String, String)>> {
    extern "C" fn collect(uid: *const c_char, name: *const c_char, context: *mut c_void) {
        let (uid, name) = unsafe { (CStr::from_ptr(uid), CStr::from_ptr(name)) };
        if let (Ok(uid), Ok(name)) = (uid.to_str(), name.to_str()) {
            let devices = unsafe { &mut *context.cast::<Vec<(String, String)>>() };
            devices.push((format!("{MACOS_MIC_UID_PREFIX}{uid}"), name.to_owned()));
        }
    }

    let mut devices: Vec<(String, String)> = Vec::new();
    if !unsafe { mic_capture_list_inputs(collect, (&mut devices as *mut Vec<_>).cast()) } {
        return Err(anyhow!("could not list microphone devices"));
    }
    devices.sort_by(|left, right| left.1.cmp(&right.1).then_with(|| left.0.cmp(&right.0)));
    devices.dedup_by(|left, right| left.0 == right.0);
    Ok(devices)
}

pub fn list_system_capture_outputs() -> Result<Vec<(String, String)>> {
    extern "C" fn collect(uid: *const c_char, name: *const c_char, context: *mut c_void) {
        if uid.is_null() || name.is_null() {
            return;
        }
        let (uid, name) = unsafe { (CStr::from_ptr(uid), CStr::from_ptr(name)) };
        if let (Ok(uid), Ok(name)) = (uid.to_str(), name.to_str()) {
            let devices = unsafe { &mut *context.cast::<Vec<(String, String)>>() };
            devices.push((uid.to_owned(), name.to_owned()));
        }
    }

    let mut devices: Vec<(String, String)> = Vec::new();
    if !unsafe { system_capture_list_outputs(collect, (&mut devices as *mut Vec<_>).cast()) } {
        return Err(anyhow!("could not list system audio outputs"));
    }
    devices.sort_by(|left, right| left.1.cmp(&right.1).then_with(|| left.0.cmp(&right.0)));
    devices.dedup_by(|left, right| left.0 == right.0);
    Ok(devices)
}

/// The two default device names can be unavailable independently.
pub fn list_devices() -> Result<DeviceList> {
    let input = unsafe { free_and_convert_c_string(mic_capture_copy_default_input_name()) };
    let output = unsafe { free_and_convert_c_string(mic_capture_copy_default_output_name()) };
    Ok(default_devices(input, output))
}

fn default_devices(input: Option<String>, output: Option<String>) -> DeviceList {
    DeviceList {
        inputs: input.into_iter().collect(),
        outputs: output.into_iter().collect(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemCaptureState {
    Pending,
    Running,
    Failed,
    WaitingForOutput,
}

/// Handle returned to caller — dropping it sets the shared stop flag and
/// joins every worker that was started (microphone and/or system; the
/// system worker only when joinable); each joined worker synchronously
/// stops its engine/tap and destroys the native controller before
/// returning. Idempotent.
///
/// Narrow unavoidable macOS behavior: if the handle is dropped while the
/// system worker is still INSIDE `system_capture_start` (first-run TCC
/// consent can block `AudioDeviceStart` indefinitely), the worker is
/// DETACHED instead of joined — the caller must not park on native code we
/// do not control. If `system_capture_start` returns, the detached worker
/// observes the stop flag immediately, tears the tap down synchronously and
/// exits on its own. If Apple's consent flow never returns, the detached
/// thread and any partial native state live until OS process cleanup — so
/// in that pending case the handle drop does NOT guarantee all native
/// resources are gone.
pub struct CaptureHandle {
    stop: Arc<AtomicBool>,
    mic_worker: Option<thread::JoinHandle<()>>,
    system_worker: Option<(Arc<AtomicU8>, thread::JoinHandle<()>)>,
    metrics: Arc<AudioMetrics>,
    mic_fallback: Arc<AtomicBool>,
}

impl CaptureHandle {
    pub fn microphone_using_fallback(&self) -> bool {
        self.mic_fallback.load(Ordering::Acquire)
    }

    /// Read-only copy of the per-stream health counters; safe to call from
    /// any thread while capture runs.
    pub fn metrics_snapshot(&self) -> AudioMetricsSnapshot {
        self.metrics.snapshot()
    }

    /// Verified asynchronous system-capture worker state.
    #[must_use]
    pub fn system_capture_state(&self) -> SystemCaptureState {
        match self
            .system_worker
            .as_ref()
            .map(|(state, _)| state.load(Ordering::Acquire))
        {
            Some(SYSTEM_WORKER_PENDING) => SystemCaptureState::Pending,
            Some(SYSTEM_WORKER_RUNNING) => SystemCaptureState::Running,
            Some(SYSTEM_WORKER_WAITING_FOR_OUTPUT) => SystemCaptureState::WaitingForOutput,
            Some(SYSTEM_WORKER_FINISHED) | None | Some(_) => SystemCaptureState::Failed,
        }
    }

    pub fn request_stop_and_check_native_start(&self) -> bool {
        self.stop.store(true, Ordering::SeqCst);
        self.system_worker
            .as_ref()
            .is_some_and(|(state, _)| !system_worker_joinable(state.load(Ordering::SeqCst)))
    }
}

impl Drop for CaptureHandle {
    fn drop(&mut self) {
        let native_start_pending = self.request_stop_and_check_native_start();
        if let Some(worker) = self.mic_worker.take() {
            let _ = worker.join();
        }
        if let Some((_, worker)) = self.system_worker.take() {
            if !native_start_pending {
                let _ = worker.join();
            } else {
                log::warn!(
                    "[Sys] system audio start still pending at stop — worker detached; \
                     it tears the tap down itself as soon as start returns"
                );
            }
        }
    }
}

/// Start both sources. Failure to spawn the microphone worker is returned
/// immediately. If that worker cannot stay active, failure to spawn the
/// system worker is also returned. Hardware changes can keep a microphone
/// worker armed even when its first attempt failed.
///
/// The session never waits for the native system tap. Its audio-sys thread
/// handles first-use consent and reports failures asynchronously.
pub fn start_capture(
    mic_device: Option<String>,
    sys_device: Option<String>,
) -> Result<(mpsc::Receiver<AudioChunk>, CaptureHandle)> {
    let (tx, rx) = mpsc::channel::<AudioChunk>(128);
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let (started_tx, started_rx) = std::sync::mpsc::channel::<Result<u32, MicStartupError>>();
    // One shared timestamp origin for the whole session: Mic and System
    // chunk timestamps stay aligned even when the system TCC flow returns
    // much later than the microphone start.
    let session_start = Instant::now();
    let metrics = Arc::new(AudioMetrics::default());

    let mic_tx = tx.clone();
    let mic_metrics = metrics.clone();
    let mic_fallback = Arc::new(AtomicBool::new(false));
    let worker_fallback = mic_fallback.clone();
    let worker = thread::Builder::new()
        .name("audio-mic".into())
        .spawn(move || {
            capture_worker(
                mic_tx,
                worker_stop,
                started_tx,
                session_start,
                mic_metrics,
                mic_device,
                worker_fallback,
            );
        })?;

    // Synchronous startup report: the native start attempt still runs on the
    // mic worker, but a failure no longer fails the whole capture. Permission
    // failure is terminal; a missing or unstable default input keeps this
    // worker armed while system capture continues independently.
    let mic_worker = match started_rx.recv() {
        Ok(Ok(rate)) => {
            log::info!("[Mic] macOS audio route opened rate={rate} Hz");
            Some(worker)
        }
        Ok(Err(startup_err)) => {
            if startup_err.terminal {
                log::warn!(
                    "[Mic] {} — continuing with system audio only",
                    startup_err.error
                );
                let _ = worker.join();
                None
            } else {
                log::warn!("[Mic] {} — keeping mic worker armed", startup_err.error);
                Some(worker)
            }
        }
        Err(_) => {
            // The channel only disconnects after the worker has exited, so
            // this join is bounded; clear the thread before we continue.
            let _ = worker.join();
            // Fixed generic warning: no raw channel/OS details in logs.
            log::warn!(
                "[Mic] microphone worker exited before reporting startup — \
                 continuing with system audio only"
            );
            None
        }
    };

    // System worker: start is NEVER awaited here (may block in first-run
    // TCC). Spawn failure degrades by what is already running.
    let sys_state = Arc::new(AtomicU8::new(SYSTEM_WORKER_PENDING));
    let sys_stop = stop.clone();
    let sys_state_worker = sys_state.clone();
    let sys_metrics = metrics.clone();
    let system_worker = thread::Builder::new()
        .name("audio-sys".into())
        .spawn(move || {
            system_capture_worker(
                tx,
                sys_stop,
                sys_state_worker,
                session_start,
                sys_metrics,
                sys_device,
            );
        });
    let system_worker = match system_worker {
        Ok(handle) => handle,
        Err(_) => {
            // Fixed generic messages: the raw OS error can carry host
            // specifics we do not want surfaced in tiles/logs.
            if mic_worker.is_some() {
                // Mic is running: degrade to microphone-only capture.
                log::warn!(
                    "[Sys] system audio worker failed to start — \
                     continuing with microphone-only capture"
                );
                return Ok((
                    rx,
                    CaptureHandle {
                        stop,
                        mic_worker,
                        system_worker: None,
                        metrics,
                        mic_fallback,
                    },
                ));
            }
            // Neither source started: the mic worker was already stopped
            // and joined above, so there is nothing left to tear down.
            return Err(anyhow!(
                "audio capture unavailable: no capture worker could start"
            ));
        }
    };

    Ok((
        rx,
        CaptureHandle {
            stop,
            mic_worker,
            system_worker: Some((sys_state, system_worker)),
            metrics,
            mic_fallback,
        },
    ))
}

/// Push-to-talk capture until `stop` flips.
pub fn record_source_until_stop(
    source: AudioSource,
    mic_device: Option<String>,
    sys_device: Option<String>,
    stop: Arc<AtomicBool>,
) -> Result<Vec<i16>> {
    record_source_with_route(source, mic_device, sys_device, CaptureLimit::Manual(&stop))
        .map(|(samples, _)| samples)
}

/// Owned by the blocking caller. Exactly one successful native start is
/// paired with a synchronous stop on every exit, including route errors.
enum RecordingController {
    Mic(*mut MicController),
    System(*mut SystemCaptureController),
}

impl Drop for RecordingController {
    fn drop(&mut self) {
        match self {
            Self::Mic(ptr) => unsafe { mic_capture_stop(*ptr) },
            Self::System(ptr) => unsafe { system_capture_stop(*ptr) },
        }
    }
}

fn record_source_with_route(
    source: AudioSource,
    mic_device: Option<String>,
    sys_device: Option<String>,
    limit: CaptureLimit<'_>,
) -> Result<(Vec<i16>, bool)> {
    if limit.next_poll(Duration::ZERO, DRAIN_INTERVAL).is_none() {
        return Ok((Vec::new(), false));
    }
    let (controller, native_rate, guard_route, using_fallback) = match source {
        AudioSource::Mic => {
            let mut route = MicRoute::new(mic_device.as_deref())?;
            let guard_route = route.preferred.is_some();
            let (ctrl, rate) = route.open().map_err(start_error_message)?;
            (
                RecordingController::Mic(ctrl),
                rate,
                guard_route,
                route.using_fallback,
            )
        }
        AudioSource::System => {
            let (ctrl, rate) = SystemRoute::new(sys_device.as_deref())
                .and_then(|route| route.start())
                .map_err(|error| anyhow!(system_start_error_message(error)))?;
            (
                RecordingController::System(ctrl),
                rate,
                sys_device.is_some(),
                false,
            )
        }
    };
    // Opening the native tap may have waited for permission. That time
    // does not consume the fixed recording window.
    let started = Instant::now();
    let ring_capacity = match &controller {
        RecordingController::Mic(ctrl) => unsafe { mic_capture_ring_capacity(*ctrl) },
        RecordingController::System(ctrl) => unsafe { system_capture_ring_capacity(*ctrl) },
    };
    let mut scratch = vec![0.0_f32; ring_capacity.max(NATIVE_BUFFER_FRAMES) as usize];
    let mut accum = Vec::new();
    let mut last_verified = started;

    while let Some(wait) = limit.next_poll(started.elapsed(), DRAIN_INTERVAL) {
        thread::sleep(wait);
        let n = match &controller {
            RecordingController::Mic(ctrl) => {
                let count =
                    unsafe { mic_capture_read(*ctrl, scratch.as_mut_ptr(), scratch.len() as u32) };
                if guard_route {
                    let verify = last_verified.elapsed() >= MIC_VERIFY_INTERVAL;
                    if unsafe { mic_capture_take_route_change(*ctrl, verify) } {
                        return Err(MicRouteError::Interrupted.into());
                    }
                    if verify {
                        last_verified = Instant::now();
                    }
                }
                count
            }
            RecordingController::System(ctrl) => {
                let count = unsafe {
                    system_capture_read(*ctrl, scratch.as_mut_ptr(), scratch.len() as u32)
                };
                if guard_route && system_route_changed(*ctrl, &mut last_verified) {
                    return Err(anyhow!(
                        "selected system audio output changed during recording"
                    ));
                }
                count
            }
        };
        accum.extend_from_slice(&scratch[..n as usize]);
    }

    if guard_route {
        match &controller {
            RecordingController::Mic(ctrl)
                if unsafe { mic_capture_take_route_change(*ctrl, true) } =>
            {
                return Err(MicRouteError::Interrupted.into());
            }
            RecordingController::System(ctrl)
                if unsafe { system_capture_take_route_change(*ctrl, true) != 0 } =>
            {
                return Err(anyhow!(
                    "selected system audio output changed during recording"
                ));
            }
            _ => {}
        }
    }
    drop(controller);
    let rate = if native_rate.is_finite() && native_rate > 0.0 {
        native_rate
    } else {
        48_000.0
    };
    let ratio = rate / f64::from(TARGET_SAMPLE_RATE);
    Ok((resample_and_quantise(&accum, ratio), using_fallback))
}

/// Passively sample system audio. Active diagnostics use verify_system_output.
pub fn record_sys_blocking(duration_ms: u64, sys_device: Option<String>) -> Result<Vec<i16>> {
    record_source_with_route(
        AudioSource::System,
        None,
        sys_device,
        CaptureLimit::Timed(Duration::from_millis(duration_ms)),
    )
    .map(|(samples, _)| samples)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemOutputProbeError {
    SelectedOutputUnavailable,
    PermissionOrUnavailable,
    CaptureUnavailable,
    PlaybackUnavailable,
    Cancelled,
    TimedOut,
}

struct SystemProbeTap(std::ptr::NonNull<SystemCaptureController>);

impl Drop for SystemProbeTap {
    fn drop(&mut self) {
        unsafe { system_capture_stop(self.0.as_ptr()) };
    }
}

/// Run on a worker that owns exclusive system capture until this returns.
/// Native startup can block in TCC: the caller must not join the worker on
/// timeout or cancellation, and the worker must retain ownership until teardown.
/// `prepare` opens the output without playing. Its returned closure starts the
/// cue and returns an owned completion check that stops playback on drop. The
/// output error flag lets the player report asynchronous errors during capture.
pub fn verify_system_output<Play, Playback>(
    sys_device: Option<&str>,
    cancelled: &AtomicBool,
    deadline: Instant,
    prepare: impl FnOnce(Vec<i16>, u32, Arc<AtomicBool>) -> Result<Play, SystemOutputProbeError>,
) -> Result<OutputProbe, SystemOutputProbeError>
where
    Play: FnOnce() -> Playback,
    Playback: FnOnce() -> bool,
{
    use SystemOutputProbeError as Error;

    let check_active = || {
        if cancelled.load(Ordering::Acquire) {
            Err(Error::Cancelled)
        } else if Instant::now() >= deadline {
            Err(Error::TimedOut)
        } else {
            Ok(())
        }
    };
    check_active()?;
    let (raw, native_rate) = match SystemRoute::new(sys_device).and_then(|route| route.start()) {
        Ok(opened) => opened,
        Err(code) => {
            check_active()?;
            return Err(match code {
                SYS_START_OUTPUT_UNAVAILABLE => Error::SelectedOutputUnavailable,
                SYS_START_DEVICE => Error::PermissionOrUnavailable,
                _ => Error::CaptureUnavailable,
            });
        }
    };
    let controller = std::ptr::NonNull::new(raw).ok_or(Error::CaptureUnavailable)?;
    let tap = SystemProbeTap(controller);
    let raw = tap.0.as_ptr();
    check_active()?;
    if !native_rate.is_finite() || native_rate <= 0.0 {
        return Err(Error::CaptureUnavailable);
    }

    let playback_failed = Arc::new(AtomicBool::new(false));
    let play = prepare(probe_clip(1), PROBE_RATE, playback_failed.clone())?;
    let capacity = unsafe { system_capture_ring_capacity(raw) };
    let mut scratch = vec![0.0_f32; capacity as usize];
    if capacity == 0 || unsafe { system_capture_take_route_change(raw, true) } != 0 {
        return Err(Error::CaptureUnavailable);
    }
    unsafe {
        system_capture_read(raw, scratch.as_mut_ptr(), capacity);
        system_capture_take_dropped(raw);
    }
    check_active()?;
    if playback_failed.load(Ordering::Acquire) {
        return Err(Error::PlaybackUnavailable);
    }

    let playback = play();
    let capture_end = Instant::now() + Duration::from_millis(1_600);
    let mut captured = Vec::new();
    let mut checked = Instant::now();
    loop {
        check_active()?;
        if playback_failed.load(Ordering::Acquire) {
            return Err(Error::PlaybackUnavailable);
        }
        let count = unsafe { system_capture_read(raw, scratch.as_mut_ptr(), capacity) } as usize;
        if system_route_changed(raw, &mut checked)
            || unsafe { system_capture_take_dropped(raw) } != 0
        {
            return Err(Error::CaptureUnavailable);
        }
        captured.extend_from_slice(&scratch[..count]);
        let remaining = capture_end.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        thread::sleep(DRAIN_INTERVAL.min(remaining));
    }
    let playback_finished = playback();
    if unsafe { system_capture_take_route_change(raw, true) } != 0 {
        return Err(Error::CaptureUnavailable);
    }
    drop(tap);
    check_active()?;
    if !playback_finished || playback_failed.load(Ordering::Acquire) {
        return Err(Error::PlaybackUnavailable);
    }
    let pcm = resample_and_quantise(&captured, native_rate / f64::from(TARGET_SAMPLE_RATE));
    Ok(classify_output_probe(&pcm))
}

/// Record the microphone for a fixed duration.
pub fn record_mic_blocking(duration_ms: u64, mic_device: Option<String>) -> Result<Vec<i16>> {
    record_mic_blocking_with_route(duration_ms, mic_device).map(|(samples, _)| samples)
}

pub fn record_mic_blocking_with_route(
    duration_ms: u64,
    mic_device: Option<String>,
) -> Result<(Vec<i16>, bool)> {
    record_source_with_route(
        AudioSource::Mic,
        mic_device,
        None,
        CaptureLimit::Timed(Duration::from_millis(duration_ms)),
    )
}

// --- Worker -----------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RetryResult<T> {
    Success(T),
    Retry,
    Stop,
}

fn retry_route_start<T>(
    stop: &AtomicBool,
    delay: Duration,
    mut start: impl FnMut() -> RetryResult<T>,
) -> Option<T> {
    loop {
        if stop.load(Ordering::Acquire) {
            return None;
        }
        match start() {
            RetryResult::Success(value) => return Some(value),
            RetryResult::Stop => return None,
            RetryResult::Retry => {}
        }
        if stop.load(Ordering::Acquire) {
            return None;
        }
        thread::sleep(delay);
    }
}

fn mic_retry<T>(opened: Result<T, i32>) -> RetryResult<T> {
    match opened {
        Ok(opened) => RetryResult::Success(opened),
        Err(MIC_START_PERMISSION) => RetryResult::Stop,
        Err(_) => RetryResult::Retry,
    }
}

fn reopen_mic(stop: &AtomicBool, route: &mut MicRoute) -> Option<(*mut MicController, f64)> {
    retry_route_start(stop, ROUTE_RESTART_DELAY, || mic_retry(route.open()))
}

fn reopen_system(
    stop: &AtomicBool,
    state: &AtomicU8,
    route: &SystemRoute,
) -> Option<(*mut SystemCaptureController, f64)> {
    retry_route_start(stop, ROUTE_RESTART_DELAY, || {
        state.store(SYSTEM_WORKER_PENDING, Ordering::SeqCst);
        if stop.load(Ordering::SeqCst) {
            state.store(SYSTEM_WORKER_FINISHED, Ordering::Release);
            return RetryResult::Stop;
        }
        match route.start() {
            Ok(opened) => RetryResult::Success(opened),
            Err(SYS_START_OUTPUT_UNAVAILABLE) => {
                state.store(SYSTEM_WORKER_WAITING_FOR_OUTPUT, Ordering::SeqCst);
                RetryResult::Retry
            }
            Err(_) => RetryResult::Retry,
        }
    })
}

/// Never block the native ring's consumer on a busy STT queue. A closed
/// queue asks each worker to leave its loop and tear down its own capture.
fn emit_chunk(
    tx: &mpsc::Sender<AudioChunk>,
    source: AudioSource,
    metrics: &AudioMetrics,
    session_start: Instant,
    accum: &mut Vec<f32>,
    ratio: f64,
    dropped_chunks: &mut u64,
) -> bool {
    let pcm_i16 = resample_and_quantise(accum, ratio);
    accum.clear();
    if pcm_i16.is_empty() {
        return true;
    }
    let stream = match source {
        AudioSource::Mic => Stream::Mic,
        AudioSource::System => Stream::System,
    };
    let timestamp_ms = session_start.elapsed().as_millis() as u64;
    let chunk = AudioChunk {
        source,
        pcm_i16,
        timestamp_ms,
    };
    match tx.try_send(chunk) {
        Ok(()) => metrics.record_emitted_chunk(stream, timestamp_ms),
        Err(mpsc::error::TrySendError::Full(_)) => {
            *dropped_chunks = dropped_chunks.saturating_add(1);
            metrics.record_queue_drop(stream);
            if *dropped_chunks % 25 == 1 {
                log::warn!("[{source:?}] STT feed stalled — dropped ~{}s of audio ({dropped_chunks} chunks)",
                           *dropped_chunks / 5);
            }
        }
        Err(mpsc::error::TrySendError::Closed(_)) => return false,
    }
    true
}

fn capture_worker(
    tx: mpsc::Sender<AudioChunk>,
    stop: Arc<AtomicBool>,
    started: std::sync::mpsc::Sender<Result<u32, MicStartupError>>,
    session_start: Instant,
    metrics: Arc<AudioMetrics>,
    mic_device: Option<String>,
    mic_fallback: Arc<AtomicBool>,
) {
    let mut route = match MicRoute::new(mic_device.as_deref()) {
        Ok(route) => route,
        Err(error) => {
            let _ = started.send(Err(MicStartupError {
                error,
                terminal: true,
            }));
            return;
        }
    };
    let (mut controller, mut native_rate) = match route.open() {
        Ok((controller, rate)) => {
            if started.send(Ok(rate as u32)).is_err() {
                unsafe { mic_capture_stop(controller) };
                return;
            }
            (controller, rate)
        }
        Err(error_code) => {
            let terminal = error_code == MIC_START_PERMISSION;
            if started
                .send(Err(MicStartupError {
                    error: start_error_message(error_code),
                    terminal,
                }))
                .is_err()
                || terminal
            {
                return;
            }
            let Some(opened) = reopen_mic(stop.as_ref(), &mut route) else {
                return;
            };
            log::info!("[Mic] macOS input became available");
            opened
        }
    };
    mic_fallback.store(route.using_fallback, Ordering::Release);

    let mut rate = native_rate as usize;
    let ring_capacity = unsafe { mic_capture_ring_capacity(controller) } as usize;
    let mut scratch = vec![0.0_f32; ring_capacity.max(NATIVE_BUFFER_FRAMES as usize)];
    let mut accum: Vec<f32> = Vec::with_capacity(rate / 5 + NATIVE_BUFFER_FRAMES as usize);
    let mut chunk_target = (rate / 5).max(1); // ~200 ms at the native rate
    let mut ratio = native_rate / f64::from(TARGET_SAMPLE_RATE);
    let mut dropped_chunks: u64 = 0;
    let mut last_verified = Instant::now();

    while !stop.load(Ordering::Acquire) {
        thread::sleep(DRAIN_INTERVAL);

        let n = unsafe { mic_capture_read(controller, scratch.as_mut_ptr(), scratch.len() as u32) }
            as usize;
        let verify =
            accum.len() + n >= chunk_target || last_verified.elapsed() >= MIC_VERIFY_INTERVAL;
        if unsafe { mic_capture_take_route_change(controller, verify) } {
            log::info!("[Mic] macOS audio route changed — reopening current input");
            unsafe { mic_capture_stop(controller) };
            let Some((next_controller, next_rate)) = reopen_mic(stop.as_ref(), &mut route) else {
                if !stop.load(Ordering::Acquire) {
                    log::warn!("[Mic] current input did not recover after route change");
                }
                log::info!("[Mic] macOS capture worker exit");
                return;
            };
            controller = next_controller;
            native_rate = next_rate;
            mic_fallback.store(route.using_fallback, Ordering::Release);
            rate = native_rate as usize;
            let ring_capacity = unsafe { mic_capture_ring_capacity(controller) } as usize;
            scratch.resize(ring_capacity.max(NATIVE_BUFFER_FRAMES as usize), 0.0);
            accum.clear();
            chunk_target = (rate / 5).max(1);
            ratio = native_rate / f64::from(TARGET_SAMPLE_RATE);
            last_verified = Instant::now();
            log::info!("[Mic] macOS audio route recovery complete rate={rate} Hz");
            continue;
        }
        if verify {
            last_verified = Instant::now();
        }

        let ring_dropped = unsafe { mic_capture_take_dropped(controller) };
        if ring_dropped > 0 {
            metrics.record_ring_overflow(Stream::Mic, ring_dropped);
            // Logged here — outside the realtime tap — and without payloads.
            log::warn!("[Mic] macOS native ring overflow — dropped {ring_dropped} frames");
        }
        if n > 0 {
            accum.extend_from_slice(&scratch[..n]);
            metrics.observe_pending_samples(Stream::Mic, accum.len() as u64);
        }

        if accum.len() >= chunk_target
            && !emit_chunk(
                &tx,
                AudioSource::Mic,
                &metrics,
                session_start,
                &mut accum,
                ratio,
                &mut dropped_chunks,
            )
        {
            break;
        }
    }

    // Synchronous teardown: stop the engine, remove the tap and free the
    // controller and ring. CaptureHandle::drop joins this thread, so the
    // native resources are gone before the handle finishes dropping.
    unsafe { mic_capture_stop(controller) };
    log::info!("[Mic] macOS capture worker exit");
}

/// The session's own system-audio tap starts here. First-use consent can
/// block, so CaptureHandle does not join this worker while it is pending.
fn system_capture_worker(
    tx: mpsc::Sender<AudioChunk>,
    stop: Arc<AtomicBool>,
    state: Arc<AtomicU8>,
    session_start: Instant,
    metrics: Arc<AudioMetrics>,
    sys_device: Option<String>,
) {
    let route = match SystemRoute::new(sys_device.as_deref()) {
        Ok(route) => route,
        Err(error) => {
            log::warn!("[Sys] {}", system_start_error_message(error));
            state.store(SYSTEM_WORKER_FINISHED, Ordering::Release);
            return;
        }
    };
    let (mut controller, mut native_rate) = match route.start() {
        Ok(opened) => opened,
        Err(error) => {
            log::warn!("[Sys] {}", system_start_error_message(error));
            if error == SYS_START_OUTPUT_UNAVAILABLE {
                state.store(SYSTEM_WORKER_WAITING_FOR_OUTPUT, Ordering::SeqCst);
            }
            let Some(opened) = reopen_system(&stop, &state, &route) else {
                state.store(SYSTEM_WORKER_FINISHED, Ordering::Release);
                return;
            };
            log::info!("[Sys] macOS capture output became available");
            opened
        }
    };

    if stop.load(Ordering::Acquire) {
        // Stopped while start was pending: tear the tap down immediately,
        // before allocating any drain buffers.
        unsafe { system_capture_stop(controller) };
        state.store(SYSTEM_WORKER_FINISHED, Ordering::Release);
        return;
    }

    // Native startup is verified; from this point the worker is joinable and
    // must observe `stop` promptly.
    state.store(SYSTEM_WORKER_RUNNING, Ordering::Release);

    let mut rate = native_rate as usize;
    let ring_capacity = unsafe { system_capture_ring_capacity(controller) } as usize;
    let mut scratch = vec![0.0_f32; ring_capacity.max(NATIVE_BUFFER_FRAMES as usize)];
    let mut accum: Vec<f32> = Vec::with_capacity(rate / 5 + NATIVE_BUFFER_FRAMES as usize);
    let mut chunk_target = (rate / 5).max(1); // ~200 ms at the native rate
    let mut ratio = native_rate / f64::from(TARGET_SAMPLE_RATE);
    let mut dropped_chunks: u64 = 0;
    let mut checked = Instant::now();

    while !stop.load(Ordering::Acquire) {
        thread::sleep(DRAIN_INTERVAL);

        if system_route_changed(controller, &mut checked) {
            log::info!("[Sys] macOS audio route changed — rebuilding system tap");
            unsafe { system_capture_stop(controller) };
            let Some((next_controller, next_rate)) = reopen_system(&stop, &state, &route) else {
                if !stop.load(Ordering::Acquire) {
                    log::warn!("[Sys] system tap did not recover after route change");
                }
                state.store(SYSTEM_WORKER_FINISHED, Ordering::Release);
                log::info!("[Sys] macOS capture worker exit");
                return;
            };
            if stop.load(Ordering::Acquire) {
                unsafe { system_capture_stop(next_controller) };
                state.store(SYSTEM_WORKER_FINISHED, Ordering::Release);
                return;
            }
            controller = next_controller;
            native_rate = next_rate;
            rate = native_rate as usize;
            let ring_capacity = unsafe { system_capture_ring_capacity(controller) } as usize;
            scratch.resize(ring_capacity.max(NATIVE_BUFFER_FRAMES as usize), 0.0);
            accum.clear();
            chunk_target = (rate / 5).max(1);
            ratio = native_rate / f64::from(TARGET_SAMPLE_RATE);
            checked = Instant::now();
            state.store(SYSTEM_WORKER_RUNNING, Ordering::Release);
            log::info!("[Sys] macOS audio route recovery complete rate={rate} Hz");
            continue;
        }

        let n =
            unsafe { system_capture_read(controller, scratch.as_mut_ptr(), scratch.len() as u32) }
                as usize;
        let ring_dropped = unsafe { system_capture_take_dropped(controller) };
        if ring_dropped > 0 {
            metrics.record_ring_overflow(Stream::System, ring_dropped);
            // Logged here — outside the realtime tap — and without payloads.
            log::warn!("[Sys] macOS native ring overflow — dropped {ring_dropped} frames");
        }
        if n > 0 {
            accum.extend_from_slice(&scratch[..n]);
            metrics.observe_pending_samples(Stream::System, accum.len() as u64);
        }

        if accum.len() >= chunk_target
            && !emit_chunk(
                &tx,
                AudioSource::System,
                &metrics,
                session_start,
                &mut accum,
                ratio,
                &mut dropped_chunks,
            )
        {
            break;
        }
    }

    // Synchronous teardown: stops the device, destroys the IOProc, aggregate
    // device, process tap and frees the controller + ring.
    unsafe { system_capture_stop(controller) };
    state.store(SYSTEM_WORKER_FINISHED, Ordering::Release);
    log::info!("[Sys] macOS capture worker exit");
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn list_devices_returns_default_device_names_and_handles_missing_safely() {
        let null_res = unsafe { free_and_convert_c_string(std::ptr::null_mut()) };
        assert!(null_res.is_none());
        let devices = default_devices(Some("Mic".into()), Some("Speakers".into()));
        assert_eq!(devices.inputs, ["Mic"]);
        assert_eq!(devices.outputs, ["Speakers"]);
        let without_mic = default_devices(None, Some("Speakers".into()));
        assert!(without_mic.inputs.is_empty());
        assert_eq!(without_mic.outputs, ["Speakers"]);
        assert!(list_devices().is_ok());
    }

    #[test]
    fn both_capture_sources_account_for_full_and_closed_queues() {
        for source in [AudioSource::Mic, AudioSource::System] {
            let (tx, mut rx) = mpsc::channel(1);
            let metrics = AudioMetrics::default();
            let mut dropped = 0;
            let start = Instant::now();
            let mut feed = || {
                let mut pcm = vec![0.5; 3];
                let keep = emit_chunk(&tx, source, &metrics, start, &mut pcm, 3.0, &mut dropped);
                assert!(pcm.is_empty());
                keep
            };
            assert!(feed());
            assert!(feed());
            let chunk = rx.try_recv().unwrap();
            assert_eq!(chunk.source, source);
            assert_eq!(chunk.pcm_i16, [16_383]);
            drop(rx);
            assert!(!feed());
            assert_eq!(dropped, 1);
            let snap = metrics.snapshot();
            let (active, other) = match source {
                AudioSource::Mic => (snap.mic, snap.system),
                AudioSource::System => (snap.system, snap.mic),
            };
            assert_eq!(active.emitted_chunks, 1);
            assert_eq!(active.queue_drops, 1);
            assert_eq!(other, crate::audio_metrics::StreamSnapshot::default());
        }
    }

    #[test]
    fn record_source_until_stop_supported_shape() {
        for source in [AudioSource::Mic, AudioSource::System] {
            let stop = Arc::new(AtomicBool::new(true));
            let samples = record_source_until_stop(source, None, None, stop)
                .expect("already stopped capture returns without native startup");
            assert!(samples.is_empty());
        }
    }

    #[test]
    fn cancelled_or_expired_system_output_probe_does_not_start() {
        let cancelled = AtomicBool::new(true);
        type Playback = fn() -> bool;
        let prepare = |_, _, _| -> Result<fn() -> Playback, SystemOutputProbeError> {
            panic!("a stopped probe must not prepare playback")
        };
        assert_eq!(
            verify_system_output(
                None,
                &cancelled,
                Instant::now() + Duration::from_secs(1),
                prepare
            ),
            Err(SystemOutputProbeError::Cancelled),
        );
        cancelled.store(false, Ordering::Release);
        assert_eq!(
            verify_system_output(None, &cancelled, Instant::now(), prepare),
            Err(SystemOutputProbeError::TimedOut),
        );
    }

    #[test]
    fn start_error_categories_are_distinct_and_descriptive() {
        let permission = start_error_message(MIC_START_PERMISSION).to_string();
        let no_input = start_error_message(MIC_START_NO_INPUT).to_string();
        let engine = start_error_message(99).to_string();
        assert!(permission.contains("permission is not granted"));
        assert!(no_input.contains("no input device"));
        assert!(engine.contains("AVAudioEngine"));
        assert_ne!(permission, no_input);
        assert_ne!(permission, engine);
    }

    #[test]
    fn native_bridge_symbol_links_without_opening_microphone() {
        let symbols = [
            mic_capture_start as *const (),
            mic_capture_list_inputs as *const (),
            mic_capture_permission_status as *const (),
            mic_capture_request_permission as *const (),
            mic_capture_take_route_change as *const (),
            mic_capture_copy_default_input_name as *const (),
            mic_capture_copy_default_output_name as *const (),
            mic_capture_free_string as *const (),
        ];
        let _ = std::hint::black_box(symbols);
    }

    #[test]
    fn missing_system_output_never_opens_a_global_tap() {
        assert!(SystemRoute::new(None).unwrap().0.is_none());
        for invalid in ["", "invalid\0uid"] {
            assert!(matches!(
                SystemRoute::new(Some(invalid)),
                Err(SYS_START_OUTPUT_UNAVAILABLE)
            ));
        }
        let selected = SystemRoute::new(Some("com.suflyor.qa.absent-system-output")).unwrap();
        assert!(matches!(
            selected.start(),
            Err(SYS_START_OUTPUT_UNAVAILABLE)
        ));
    }

    #[test]
    fn preferred_mic_falls_back_only_with_opt_in_and_stays_on_backup() {
        let mut strict = MicRoute::new(Some("macos-uid:headset")).unwrap();
        assert_eq!(
            strict.open_with(|uid| {
                assert_eq!(uid.unwrap().to_bytes(), b"headset");
                Err::<(), _>(MIC_START_SELECTED_MISSING)
            }),
            Err(MIC_START_SELECTED_MISSING)
        );

        let mut optional = MicRoute::new(Some("macos-uid-fallback:headset")).unwrap();
        assert_eq!(
            optional.open_with(|uid| {
                if uid.is_some() {
                    Err(MIC_START_SELECTED_MISSING)
                } else {
                    Ok("backup")
                }
            }),
            Ok("backup")
        );
        assert!(optional.using_fallback);
        assert_eq!(
            optional.open_with(|uid| {
                assert!(uid.is_none());
                Ok("backup")
            }),
            Ok("backup")
        );

        let mut next_recording = MicRoute::new(Some("macos-uid-fallback:headset")).unwrap();
        assert_eq!(
            next_recording.open_with(|uid| {
                assert_eq!(uid.unwrap().to_bytes(), b"headset");
                Ok("preferred")
            }),
            Ok("preferred")
        );
        assert!(!next_recording.using_fallback);
    }

    #[test]
    fn binding_or_permission_failure_does_not_authorize_another_mic() {
        for error in [MIC_START_SELECTED_BINDING, MIC_START_PERMISSION] {
            let mut route = MicRoute::new(Some("macos-uid-fallback:headset")).unwrap();
            let result = route.open_with(|uid| {
                assert!(uid.is_some());
                Err::<(), _>(error)
            });
            assert_eq!(result, Err(error));
            assert!(!route.using_fallback);
        }
        assert!(MicRoute::new(Some("macos-uid:broken\0uid")).is_err());
        assert!(MicRoute::new(Some("macos-uid:")).is_err());
        assert!(MicRoute::new(Some("Legacy headset name"))
            .unwrap()
            .preferred
            .is_none());
    }

    #[test]
    fn route_retry_keeps_preferred_input_after_transient_binding_failure() {
        let stop = AtomicBool::new(false);
        let mut route = MicRoute::new(Some("macos-uid-fallback:headset")).unwrap();
        let mut attempts = 0;
        let recovered = retry_route_start(&stop, Duration::ZERO, || {
            mic_retry(route.open_with(|uid| {
                assert_eq!(uid.map(CStr::to_bytes), Some(b"headset".as_slice()));
                attempts += 1;
                if attempts == 1 {
                    Err(MIC_START_SELECTED_BINDING)
                } else {
                    Ok("preferred")
                }
            }))
        });
        assert_eq!(recovered, Some("preferred"));
        assert_eq!(attempts, 2);
        assert!(!route.using_fallback);

        attempts = 0;
        let blocked = retry_route_start(&stop, Duration::ZERO, || {
            mic_retry(route.open_with(|uid| {
                assert!(uid.is_some());
                attempts += 1;
                Err::<(), _>(MIC_START_PERMISSION)
            }))
        });
        assert_eq!(blocked, None);
        assert_eq!(attempts, 1);
        assert!(!route.using_fallback);
    }

    #[test]
    fn system_capture_bridge_symbols_link_without_starting_capture() {
        // Link-only: taking every function pointer proves the system seam is
        // compiled in without prompting for Core Audio TCC consent.
        let symbols = [
            system_capture_start as *const (),
            system_capture_ring_capacity as *const (),
            system_capture_read as *const (),
            system_capture_take_dropped as *const (),
            system_capture_take_route_change as *const (),
            system_capture_stop as *const (),
        ];
        let _ = std::hint::black_box(symbols);
    }

    #[test]
    fn route_restart_retry_is_stop_aware_and_recovers_on_success() {
        let stop = AtomicBool::new(false);
        let attempts = std::cell::Cell::new(0);
        let recovered = retry_route_start(&stop, Duration::ZERO, || {
            let next = attempts.get() + 1;
            attempts.set(next);
            if next == 3 {
                RetryResult::Success(next)
            } else {
                RetryResult::Retry
            }
        });
        assert_eq!(recovered, Some(3));
        assert_eq!(attempts.get(), 3);

        stop.store(true, Ordering::Release);
        attempts.set(0);
        let stopped: Option<()> = retry_route_start(&stop, Duration::ZERO, || {
            attempts.set(attempts.get() + 1);
            RetryResult::Retry
        });
        assert!(stopped.is_none());
        assert_eq!(attempts.get(), 0);

        let stop2 = AtomicBool::new(false);
        attempts.set(0);
        let terminal: Option<()> = retry_route_start(&stop2, Duration::ZERO, || {
            attempts.set(attempts.get() + 1);
            RetryResult::Stop
        });
        assert!(terminal.is_none());
        assert_eq!(attempts.get(), 1);
    }

    #[test]
    fn system_start_error_categories_map_to_safe_generic_messages() {
        // The device-start/TCC category must point at the exact System
        // Settings pane and tell the user to restart Suflyor — without
        // asserting that permission was definitely denied.
        let device = system_start_error_message(SYS_START_DEVICE);
        assert!(
            device.contains("Screen & System Audio Recording"),
            "TCC message must name the pane, got: {device}"
        );
        assert!(
            device.contains("restart Suflyor"),
            "TCC message must ask for a restart, got: {device}"
        );
        assert!(
            device.contains("Core Audio could not start"),
            "TCC message must describe a failed start, got: {device}"
        );
        assert!(
            !device.contains("not granted"),
            "TCC message must not claim a definite denial, got: {device}"
        );

        let all = [
            device,
            system_start_error_message(SYS_START_TAP),
            system_start_error_message(SYS_START_AGGREGATE),
            system_start_error_message(SYS_START_FORMAT),
            system_start_error_message(SYS_START_IO_PROC),
            system_start_error_message(SYS_START_NO_MEMORY),
            system_start_error_message(99), // unknown -> generic
        ];
        for msg in all {
            assert!(
                msg.starts_with("system audio capture unavailable"),
                "every message must be generic + safe, got: {msg}"
            );
            assert!(
                !msg.contains("http"),
                "no URL may leak into a user-facing error, got: {msg}"
            );
        }
    }

    #[test]
    fn capture_handle_metrics_snapshot_is_zeroed_before_any_capture() {
        // Pure construction: no native start, no worker threads. Dropping
        // this handle only sets the stop flag (no workers to join).
        let handle = CaptureHandle {
            stop: Arc::new(AtomicBool::new(false)),
            mic_worker: None,
            system_worker: None,
            metrics: Arc::new(AudioMetrics::default()),
            mic_fallback: Arc::new(AtomicBool::new(false)),
        };
        assert_eq!(handle.metrics_snapshot(), AudioMetricsSnapshot::default());
    }

    #[test]
    fn system_worker_join_decision_never_joins_pending_start() {
        // Pending == still inside system_capture_start (may block in TCC) —
        // must be detached, never joined. Running/finished join is bounded.
        assert!(!system_worker_joinable(SYSTEM_WORKER_PENDING));
        assert!(system_worker_joinable(SYSTEM_WORKER_RUNNING));
        assert!(system_worker_joinable(SYSTEM_WORKER_FINISHED));
    }

    #[test]
    fn permission_request_from_an_unbundled_process_answers_restricted() {
        // The test runner is a bare binary: no bundle identifier, no
        // Info.plist usage description. Such a process cannot own a
        // microphone TCC prompt, so the bridge must answer restricted
        // synchronously instead of forwarding the request.
        let captured = Arc::new(std::sync::Mutex::new(None));
        let slot = captured.clone();
        request_microphone_permission(move |permission| {
            *slot.lock().unwrap() = Some(permission);
        });
        assert_eq!(
            *captured.lock().unwrap(),
            Some(MicrophonePermission::Restricted),
            "unbundled requests must be refused synchronously as restricted"
        );
    }

    #[test]
    fn permission_status_mapping_is_closed_and_stable() {
        assert_eq!(
            MicrophonePermission::from_raw(0),
            MicrophonePermission::NotDetermined
        );
        assert_eq!(
            MicrophonePermission::from_raw(1),
            MicrophonePermission::Restricted
        );
        assert_eq!(
            MicrophonePermission::from_raw(2),
            MicrophonePermission::Denied
        );
        assert_eq!(
            MicrophonePermission::from_raw(3),
            MicrophonePermission::Authorized
        );
        assert_eq!(
            MicrophonePermission::from_raw(u32::MAX),
            MicrophonePermission::NotDetermined
        );
    }
}
