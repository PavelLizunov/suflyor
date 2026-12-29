//! Session audio recorder (v0.13.0; Opus files for new sessions).
//!
//! Tees the live 16 kHz mono i16 PCM `AudioChunk` stream to per-channel Opus
//! files — `mic.opus` + `system.opus` — under
//! `%APPDATA%\suflyor\recordings\<session_id>\`. Keeping the two channels
//! SEPARATE preserves "who spoke" at the audio level (the user vs the other
//! side) and lets offline recognition process each speaker separately.
//!
//! ## Decoupling from capture + STT (the load-bearing invariant)
//!
//! [`SessionRecorder::feed`] is NON-BLOCKING: it `try_send`s a cloned PCM buffer
//! into a bounded channel and, on overflow, DROPS the chunk and bumps a counter.
//! It never back-pressures the audio path, so a slow disk degrades the recording
//! (a few dropped chunks) but never the real-time transcript. A dedicated std
//! writer thread owns the Opus writers and finishes them when the recorder is
//! dropped (on session stop).
//!
//! ## Crash safety / legacy WAV repair
//!
//! New sessions write Opus streams via [`crate::recording_opus`]. Older versions
//! wrote `mic.wav` / `system.wav` through `hound`, which only wrote the real
//! RIFF/`data` chunk sizes on `finalize()`: a crash could leave a WAV whose
//! header still claims zero samples even though the PCM is on disk.
//! [`repair_unfinalized_in`] still runs at the next session start and patches
//! such legacy WAV headers from the actual file length, so old recordings
//! interrupted by a crash stay playable.
//!
//! ## Wall-clock timeline (D0.5 — diarization / player-seek alignment)
//!
//! Each chunk carries a `timestamp_ms` = wall-clock ms since its channel's capture
//! start (`audio.rs`). WASAPI loopback delivers NO packets while nothing renders,
//! so a naive append makes the recording run SHORTER than wall-clock by the total
//! quiet time — and `audio_ms` (wall-clock) then no longer maps to a sample offset
//! (the mapping drifts, unboundedly, on any session with idle gaps). The writer
//! PADS silence per channel ([`plan_pad`]) so the recording stays a true
//! wall-clock timeline: `sample_offset == audio_ms`. This is what the offline
//! diarizer and the archive player both rely on to line a transcript line up
//! with its audio.

use crate::audio::{AudioChunk, AudioSource};
use crate::recording_opus::Writer;
use crate::recording_storage::{plain_metadata, RecordingLease};
use anyhow::{Context, Result};
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

/// Output sample rate — every `AudioChunk` is already 16 kHz mono i16
/// ([`crate::audio::TARGET_SAMPLE_RATE`]).
pub const SAMPLE_RATE: u32 = 16_000;

/// Bounded writer queue. ~256 chunks ≈ several seconds of audio; deep enough to
/// ride out a brief disk stall without dropping, shallow enough to bound memory.
const WRITER_QUEUE: usize = 256;

/// Output file names for new sessions (mono 16 kHz Opus).
pub(crate) const MIC_OPUS: &str = "mic.opus";
pub(crate) const SYSTEM_OPUS: &str = "system.opus";

/// Canonical legacy `hound` WAV header length (RIFF + fmt(16) + data) in bytes.
const WAV_HEADER_LEN: u64 = 44;

pub(crate) const MIC_WAV: &str = "mic.wav";
pub(crate) const SYSTEM_WAV: &str = "system.wav";
const RECORDING_FILES: [&str; 5] = [MIC_OPUS, SYSTEM_OPUS, MIC_WAV, SYSTEM_WAV, TTS_MASK_FILE];
pub const TTS_MASK_FILE: &str = "tts-mask-v1.jsonl";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TtsMaskSpan {
    pub source: AudioSource,
    pub start_sample: u64,
    pub end_sample: u64,
}

#[derive(serde::Deserialize)]
struct StoredTtsMaskSpan {
    source: String,
    start_sample: u64,
    end_sample: u64,
}

/// Capture starts before the recorder (notably while macOS requests access).
/// Allow setup time, but never turn a broken future timestamp into hours of
/// padding. Ignore implausible positions without poisoning subsequent chunks.
/// The offline reader also limits a channel to one day.
const CAPTURE_START_ALLOWANCE_MS: u64 = 10 * 60 * 1000;
const MAX_TIMELINE_MS: u64 = 24 * 60 * 60 * 1000;

/// Raw audio plus its read-aloud mask flag. Disconnecting the sole sender
/// drains queued chunks and ends the writer loop.
type RecMsg = (AudioChunk, bool);

/// A live session recorder. Hold it for the lifetime of a session; drop it
/// (e.g. when the audio tee ends on session stop) to flush + finish the Opus files.
pub struct SessionRecorder {
    tx: Option<SyncSender<RecMsg>>,
    dropped: Arc<AtomicU64>,
    join: Option<JoinHandle<bool>>,
    dir: PathBuf,
    _lease: RecordingLease,
}

fn prepare_recording_dir(root: &Path, session_id: &str) -> Result<PathBuf> {
    anyhow::ensure!(
        crate::session_admin::is_safe_id(session_id),
        "invalid recording session id"
    );
    crate::paths::storage::create_dir(root, true).context("create recordings root")?;
    let dir = root.join(session_id);
    crate::paths::storage::create_dir(&dir, true).context("create recording session directory")?;
    Ok(dir)
}

impl SessionRecorder {
    /// Open a recorder for `session_id` under the per-user recordings root.
    /// Reserves the new session before repairing and pruning previous recordings.
    /// Opus files are created lazily on the first sample of each channel, so a
    /// mic-only or system-only session leaves just one file.
    ///
    /// # Errors
    /// Returns Err if storage is unavailable, the ID already has a recording,
    /// or the writer cannot be started. Callers treat this as "record disabled this
    /// session" — it must NOT abort the session.
    pub fn start(
        session_id: &str,
        keep_sessions: usize,
        keep_days: u32,
        max_total_mb: u32,
    ) -> Result<Self> {
        let root = recordings_dir()?;
        let session_dir = prepare_recording_dir(&root, session_id)?;
        let rec = Self::spawn_writer(session_dir)?;
        // A maintenance failure must never block a fresh recording.
        let grace = Duration::from_secs(30);
        // Never start a second sweep or prune old files during the startup
        // repair. A later session still catches newly imported legacy WAVs.
        if !join_overlapping_repair() {
            if let Err(e) = repair_unfinalized_in(&root, grace) {
                log::warn!("recorder: WAV repair sweep failed (non-fatal): {e:#}");
            }
        }
        match prune_recordings_at(
            &root,
            keep_sessions,
            keep_days,
            max_total_mb,
            grace,
            SystemTime::now(),
        ) {
            Ok(n) if n > 0 => log::info!("recorder: pruned {n} recording session(s)"),
            Err(e) => log::warn!("recorder: retention prune failed (non-fatal): {e:#}"),
            _ => {}
        }
        Ok(rec)
    }

    /// Open a recorder writing into an explicit directory (test seam).
    pub fn start_in(dir: PathBuf) -> Result<Self> {
        crate::paths::storage::create_dir(&dir, false).context("create recordings dir")?;
        Self::spawn_writer(dir)
    }

    fn spawn_writer(dir: PathBuf) -> Result<Self> {
        let lease = RecordingLease::acquire(&dir).context("recording directory in use")?;
        plain_metadata(&dir, true)?;
        if let (Some(root), Some(id)) = (dir.parent(), dir.file_name()) {
            anyhow::ensure!(!is_archived_session(root, id), "recording already archived");
        }
        // Opening each channel lazily is safe only when both belong to this
        // session. A dangling link or leftover mask also occupies the name.
        for name in RECORDING_FILES {
            match dir.join(name).symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
                Ok(_) => anyhow::bail!("recording already exists"),
            }
        }
        let (tx, rx) = sync_channel::<RecMsg>(WRITER_QUEUE);
        let dropped = Arc::new(AtomicU64::new(0));
        let dir_for_thread = dir.clone();
        let started = Instant::now();
        let join = std::thread::Builder::new()
            .name("audio-recorder".into())
            .spawn(move || writer_loop(&rx, &dir_for_thread, || started.elapsed()))
            .context("spawn audio-recorder thread")?;
        log::info!("audio recorder started");
        Ok(Self {
            tx: Some(tx),
            dropped,
            join: Some(join),
            dir,
            _lease: lease,
        })
    }

    /// Non-blocking tee. Clones the chunk's PCM and queues it for the writer
    /// thread; on a full queue the chunk is DROPPED and counted (never blocks
    /// the audio path). A disconnected writer also counts as a dropped chunk.
    pub fn feed(&self, chunk: &AudioChunk) {
        self.feed_with_tts_mask(chunk, false);
    }

    /// Preserve the raw chunk and mark its exact written sample interval as
    /// app read-aloud. The live gate marks direct loopback (`System`) chunks;
    /// microphone speech stays audible even if it overlaps playback. Metadata
    /// contains no recognized or spoken text.
    pub fn feed_with_tts_mask(&self, chunk: &AudioChunk, tts_suppressed: bool) {
        if let Some(tx) = &self.tx {
            if tx.try_send((chunk.clone(), tts_suppressed)).is_err() {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// How many chunks were dropped due to writer back-pressure so far.
    #[must_use]
    pub fn dropped_chunks(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// The session's recordings directory.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Flush both channels and report whether all queued audio was saved.
    /// Blocks until the writer exits. Drop remains a fallback during shutdown.
    #[must_use]
    pub fn finish(mut self) -> bool {
        self.finish_and_join()
    }

    fn finish_and_join(&mut self) -> bool {
        let Some(join) = self.join.take() else {
            return true;
        };
        // Close before joining. The receiver drains both channels even when
        // a disk stall left the queue full.
        drop(self.tx.take());
        let written = matches!(join.join(), Ok(true));
        let d = self.dropped_chunks();
        if d > 0 {
            log::warn!("audio recorder finalised with {d} dropped chunk(s)");
        }
        written && d == 0
    }
}

impl Drop for SessionRecorder {
    fn drop(&mut self) {
        let _ = self.finish_and_join();
    }
}

/// On a create or write failure the channel stops accepting chunks. The
/// writer stays owned until the loop exits, and finalization reports failure.
struct ChannelWriter {
    writer: Option<Writer>,
    failed: bool,
    /// Logical 16 kHz samples written so far (audio + silence padding) = the
    /// recording's timeline position, kept ≈ wall-clock via [`plan_pad`] (D0.5)
    /// and used for TTS-mask offsets.
    written: u64,
}

impl ChannelWriter {
    fn new() -> Self {
        Self {
            writer: None,
            failed: false,
            written: 0,
        }
    }

    /// Write one chunk, lazily creating the Opus file on first sample.
    /// A create or write error marks the channel permanently
    /// failed (no truncate-and-retry). D0.5: first pads silence so the recording
    /// stays a wall-clock timeline (see [`plan_pad`]); `timestamp_ms` is
    /// wall-clock ms since capture start. Opus padding is streamed in frames.
    fn write_chunk(
        &mut self,
        dir: &Path,
        name: &str,
        pcm: &[i16],
        timestamp_ms: u64,
    ) -> Option<(u64, u64)> {
        if self.failed {
            return None; // Never reopen a failed channel.
        }
        if pcm.is_empty() {
            return None;
        }
        let pad = plan_pad(self.written, timestamp_ms, pcm.len() as u64);
        if self.writer.is_none() {
            let path = dir.join(name);
            match Writer::create(&path) {
                Ok(w) => self.writer = Some(w),
                Err(e) => {
                    log::warn!("recorder: cannot create {name}: {e}");
                    self.failed = true;
                    return None;
                }
            }
        }
        let writer = self.writer.as_mut()?;
        if let Err(e) = writer.write_silence(pad) {
            log::warn!("recorder: write error padding {name}: {e}");
            self.failed = true;
            return None;
        }
        self.written += pad;
        let start = self.written;
        if let Err(e) = writer.write(pcm) {
            log::warn!("recorder: write error on {name}: {e}");
            self.failed = true;
            return None;
        }
        self.written += pcm.len() as u64;
        (self.written > start).then_some((start, self.written))
    }

    fn finalize(self, name: &str) -> bool {
        if self.failed {
            return false;
        }
        if let Some(w) = self.writer {
            if let Err(e) = w.finish() {
                log::warn!("recorder: finalize {name} failed: {e}");
                return false;
            }
        }
        true
    }
}

/// Capture stamps the end of each chunk with a monotonic clock. A late
/// microphone, a muted source, and two paused sources must all resume at
/// their own true time. Never pad speculatively from the opposite channel.
fn checked_timestamp(timestamp_ms: u64, elapsed: Duration) -> u64 {
    if timestamp_ms > MAX_TIMELINE_MS
        || u128::from(timestamp_ms) > elapsed.as_millis() + u128::from(CAPTURE_START_ALLOWANCE_MS)
    {
        return 0;
    }
    timestamp_ms
}

/// Missing, overlapping or backwards timestamps append without seeking.
fn plan_pad(written: u64, timestamp_ms: u64, chunk_len: u64) -> u64 {
    (timestamp_ms.saturating_mul(u64::from(SAMPLE_RATE)) / 1000)
        .saturating_sub(chunk_len)
        .saturating_sub(written)
}

/// Writer thread body — drains the queue, lazily opening one Opus file per
/// channel, and finishes both after the sole sender disconnects.
fn writer_loop(rx: &Receiver<RecMsg>, dir: &Path, elapsed: impl Fn() -> Duration) -> bool {
    let mut mic = ChannelWriter::new();
    let mut sys = ChannelWriter::new();
    let mut mask: Option<BufWriter<File>> = None;
    let mut mask_failed = false;
    while let Ok((chunk, tts_suppressed)) = rx.recv() {
        let AudioChunk {
            source,
            pcm_i16: pcm,
            timestamp_ms,
        } = chunk;
        let (ch, name) = match source {
            AudioSource::Mic => (&mut mic, MIC_OPUS),
            AudioSource::System => (&mut sys, SYSTEM_OPUS),
        };
        let timestamp_ms = checked_timestamp(timestamp_ms, elapsed());
        let written = ch.write_chunk(dir, name, &pcm, timestamp_ms);
        if !tts_suppressed || mask_failed {
            continue;
        }
        let Some((start_sample, end_sample)) = written else {
            continue;
        };
        let source = match source {
            AudioSource::Mic => "mic",
            AudioSource::System => "system",
        };
        if mask.is_none() {
            match crate::paths::create_private(&dir.join(TTS_MASK_FILE)) {
                Ok(file) => mask = Some(BufWriter::new(file)),
                Err(error) => {
                    log::warn!("recorder: cannot create TTS mask: {error}");
                    mask_failed = true;
                }
            }
        }
        if let Some(file) = mask.as_mut() {
            let result = writeln!(
                file,
                "{{\"source\":\"{source}\",\"start_sample\":{start_sample},\"end_sample\":{end_sample}}}"
            );
            if result.and_then(|()| file.flush()).is_err() {
                log::warn!("recorder: TTS mask write failed");
                mask_failed = true;
                mask = None;
            }
        }
    }
    let mic_ok = mic.finalize(MIC_OPUS);
    let sys_ok = sys.finalize(SYSTEM_OPUS);
    mic_ok && sys_ok && !mask_failed
}

/// Read the text-free app-TTS mask. Offsets are logical 16 kHz sample positions
/// in the channel's recording timeline (including timestamp padding). A malformed
/// file is rejected as a whole; callers then keep the raw audio unchanged rather
/// than applying a partial mask.
pub fn load_tts_mask_in(session_dir: &Path) -> Result<Vec<TtsMaskSpan>> {
    let path = session_dir.join(TTS_MASK_FILE);
    if !path.exists() {
        return Ok(Vec::new());
    }
    let contents =
        std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let mut spans = Vec::new();
    for (index, line) in contents.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let stored: StoredTtsMaskSpan = serde_json::from_str(line)
            .with_context(|| format!("parse TTS mask line {}", index + 1))?;
        let source = match stored.source.as_str() {
            "mic" => AudioSource::Mic,
            "system" => AudioSource::System,
            _ => anyhow::bail!("parse TTS mask line {}: unknown source", index + 1),
        };
        if stored.end_sample <= stored.start_sample {
            anyhow::bail!("parse TTS mask line {}: empty interval", index + 1);
        }
        spans.push(TtsMaskSpan {
            source,
            start_sample: stored.start_sample,
            end_sample: stored.end_sample,
        });
    }
    Ok(spans)
}

/// Per-user recordings root: `<config_dir>/suflyor/recordings`. Sibling of
/// the journal's `sessions/` dir so `recordings/<id>/` pairs with
/// `sessions/<id>.jsonl` for a future re-summary flow.
///
/// # Errors
/// Returns Err if the platform config dir can't be resolved.
pub fn recordings_dir() -> Result<PathBuf> {
    let root = crate::paths::data_root().context("no config dir")?;
    Ok(root.join("recordings"))
}

// The new recorder only creates Opus. Startup can expose the bar and hotkeys
// while old WAV headers are inspected. The archive, direct WAV readers and
// destructive operations must all see the finished repair.
static STARTUP_REPAIR: parking_lot::Mutex<Option<JoinHandle<bool>>> = parking_lot::Mutex::new(None);

/// Start once after acquiring the application singleton. Drop the returned
/// guard before releasing the singleton, including on failed UI setup.
#[must_use]
pub fn start_legacy_repair() -> impl Drop {
    start_legacy_repair_in(recordings_dir().ok())
}

fn start_legacy_repair_in(root: Option<PathBuf>) -> impl Drop {
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            wait_for_startup_repair();
        }
    }

    let Some(root) = root else {
        return Guard;
    };
    if !root.exists() {
        return Guard;
    }
    let mut worker = STARTUP_REPAIR.lock();
    if worker.is_none() {
        let path = root.clone();
        match std::thread::Builder::new()
            .name("recording-repair".into())
            .spawn(move || repair_at_startup(&path))
        {
            Ok(job) => *worker = Some(job),
            Err(_) => {
                repair_at_startup(&root);
            }
        }
    }
    Guard
}

fn repair_at_startup(root: &Path) -> bool {
    match repair_unfinalized_in(root, Duration::ZERO) {
        Ok(count) => {
            if count != 0 {
                log::info!("recorder: repaired {count} crash-truncated recording(s)");
            }
            true
        }
        Err(_) => {
            log::warn!("recorder: startup recording repair failed");
            false
        }
    }
}

/// Also safe for simultaneous readers. Hold the slot through the join so a
/// second caller cannot observe an empty slot while the first is waiting.
pub fn wait_for_startup_repair() {
    join_overlapping_repair();
}

fn join_overlapping_repair() -> bool {
    let mut worker = STARTUP_REPAIR.lock();
    let Some(job) = worker.take() else {
        return false;
    };
    let overlapped = !job.is_finished();
    match job.join() {
        Ok(success) => success && overlapped,
        Err(_) => {
            log::warn!("recorder: startup recording repair interrupted");
            false
        }
    }
}

fn is_archived_session(root: &Path, id: &std::ffi::OsStr) -> bool {
    root.parent()
        .is_some_and(|data_root| crate::recording_storage::has_archive(data_root, id))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct RecordingInfo {
    modified: SystemTime,
    bytes: u64,
    present: [bool; RECORDING_FILES.len()],
}

impl RecordingInfo {
    fn remove(self, path: &Path) -> std::io::Result<()> {
        // Never recursively remove a user's notes or a file added after scanning.
        for (name, present) in RECORDING_FILES.into_iter().zip(self.present) {
            if present {
                std::fs::remove_file(path.join(name))?;
            }
        }
        crate::recording_storage::remove_if_empty(path)
    }
}

// Windows DirEntry timestamps can be stale. On Unix, writes to an existing
// file don't touch its parent. Read both again under the lease before deletion.
// Unknown entries, links and incomplete scans are never deletion candidates.
fn recording_info(path: &Path) -> Option<RecordingInfo> {
    let mut info = RecordingInfo {
        modified: plain_metadata(path, true).ok()?.modified().ok()?,
        bytes: 0,
        present: [false; RECORDING_FILES.len()],
    };
    let mut empty = true;
    for entry in std::fs::read_dir(path).ok()? {
        let entry = entry.ok()?;
        empty = false;
        let name = entry.file_name();
        let Some(index) = RECORDING_FILES.iter().position(|&file| name == file) else {
            continue;
        };
        let meta = plain_metadata(&entry.path(), false).ok()?;
        info.present[index] = true;
        info.modified = info.modified.max(meta.modified().ok()?);
        info.bytes = info.bytes.checked_add(meta.len())?;
    }
    (empty || info.present.contains(&true)).then_some(info)
}

fn lease_for_pruning(root: &Path, path: &Path, scanned: RecordingInfo) -> Option<RecordingLease> {
    let lease = RecordingLease::acquire(path)?;
    if is_archived_session(root, path.file_name()?) || recording_info(path)? != scanned {
        return None;
    }
    Some(lease)
}

/// One scan for count, age and byte limits. Zero disables the corresponding
/// limit. Process oldest first and charge only successful removals to the budget.
fn prune_recordings_at(
    root: &Path,
    keep: usize,
    days: u32,
    max_mb: u32,
    grace: Duration,
    now: SystemTime,
) -> Result<usize> {
    if (keep == 0 && days == 0 && max_mb == 0) || !root.try_exists()? {
        return Ok(0);
    }
    plain_metadata(root, true)?;
    let mut recordings: Vec<_> = std::fs::read_dir(root)?
        .flatten()
        .filter(|entry| !is_archived_session(root, &entry.file_name()))
        .filter_map(|entry| {
            let path = entry.path();
            Some((recording_info(&path)?, path))
        })
        .collect();
    recordings
        .sort_unstable_by(|(a, p), (b, q)| a.modified.cmp(&b.modified).then_with(|| p.cmp(q)));
    let excess = if keep == 0 {
        0
    } else {
        recordings.len().saturating_sub(keep)
    };
    let max_age = Duration::from_secs(u64::from(days) * 86_400);
    let budget = u64::from(max_mb) * 1024 * 1024;
    let mut total = recordings
        .iter()
        .fold(0u64, |sum, (info, _)| sum.saturating_add(info.bytes));
    let mut removed = 0;
    for (i, (info, path)) in recordings.into_iter().enumerate() {
        let Ok(age) = now.duration_since(info.modified) else {
            continue;
        };
        let expired = days != 0 && age > max_age;
        let over_budget = budget != 0 && total > budget && info.bytes != 0;
        if age < grace || (i >= excess && !expired && !over_budget) {
            continue;
        }
        let Some(_lease) = lease_for_pruning(root, &path, info) else {
            continue;
        };
        match info.remove(&path) {
            Ok(()) => {
                total = total.saturating_sub(info.bytes);
                removed += 1;
            }
            Err(e) => log::warn!("recorder: could not prune recording: {e}"),
        }
    }
    Ok(removed)
}

/// Keep the newest `keep` sessions. Zero disables pruning.
///
/// # Errors
/// Returns an error if the recordings root is inaccessible.
pub fn prune_old_recordings_in(root: &Path, keep: usize, min_age: Duration) -> Result<usize> {
    prune_recordings_at(root, keep, 0, 0, min_age, SystemTime::now())
}

/// Delete recordings strictly older than `max_age_days`. Zero disables pruning.
///
/// # Errors
/// Returns an error if the recordings root is inaccessible.
pub fn prune_recordings_older_than_in(
    root: &Path,
    max_age_days: u32,
    min_age: Duration,
) -> Result<usize> {
    prune_recordings_at(root, 0, max_age_days, 0, min_age, SystemTime::now())
}

/// Delete the oldest recordings until usage fits `max_total_mb`. Zero disables pruning.
///
/// # Errors
/// Returns an error if the recordings root is inaccessible.
pub fn prune_recordings_over_total_in(
    root: &Path,
    max_total_mb: u32,
    min_age: Duration,
) -> Result<usize> {
    prune_recordings_at(root, 0, 0, max_total_mb, min_age, SystemTime::now())
}

/// Sweep `root/*/*.wav` (legacy recordings) and patch any header whose stored
/// `data` size doesn't match the file length (a crash-truncated, never-finalised
/// WAV), rewriting the RIFF + `data` chunk sizes from the actual file size so the
/// WAV becomes playable. Returns the number of files repaired. A file modified within
/// `min_age` of now is SKIPPED — it may be a prior session still being written
/// after a rapid restart, and patching its header concurrently is a spurious
/// (though self-healing) write (review v0.13.0). Best-effort: a single unreadable
/// file is skipped, not fatal.
///
/// # Errors
/// Returns Err only if `root` exists but can't be enumerated at all.
pub fn repair_unfinalized_in(root: &Path, min_age: std::time::Duration) -> Result<usize> {
    if !root.exists() {
        return Ok(0);
    }
    let now = std::time::SystemTime::now();
    let mut repaired = 0usize;
    plain_metadata(root, true)?;
    let sessions = std::fs::read_dir(root)?;
    for session in sessions.flatten() {
        if !session.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let sdir = session.path();
        // Reject junctions before looking inside on Windows. Unix dirent
        // already excluded symlinks without a separate metadata syscall.
        #[cfg(windows)]
        if plain_metadata(&sdir, true).is_err() {
            continue;
        }
        let wavs = [sdir.join(MIC_WAV), sdir.join(SYSTEM_WAV)];
        // Do not even briefly reserve an empty new recording directory. A
        // concurrent Opus writer must always be able to claim its own lease.
        if !wavs.iter().any(|p| plain_metadata(p, false).is_ok()) {
            continue;
        }
        let Some(_lease) = RecordingLease::acquire(&sdir) else {
            continue;
        };
        if plain_metadata(&sdir, true).is_err() {
            continue;
        }
        for p in wavs {
            let Ok(modified) = plain_metadata(&p, false).and_then(|m| m.modified()) else {
                continue;
            };
            if !now.duration_since(modified).is_ok_and(|age| age >= min_age) {
                continue;
            }
            match repair_wav_header(&p) {
                Ok(true) => {
                    repaired += 1;
                    log::info!("recorder: repaired crash-truncated WAV");
                }
                Ok(false) => {}
                Err(_) => log::warn!("recorder: cannot inspect legacy WAV"),
            }
        }
    }
    Ok(repaired)
}

/// A valid WAV can carry metadata after the PCM. Walk only chunk headers
/// (including RIFF's odd-size padding), never search for tags inside audio.
/// A final chunk cut short at EOF still belongs to the original RIFF if its
/// declared extent fits the container. Leave such foreign files untouched.
fn has_wav_trailer(file: &mut File, mut at: u64, len: u64, riff_end: u64) -> Result<bool> {
    // Bound seeks during the startup sweep. A long chain is not our old PCM.
    for _ in 0..128 {
        let n = (len - at).min(8) as usize;
        file.seek(SeekFrom::Start(at))?;
        let mut chunk = [0u8; 8];
        file.read_exact(&mut chunk[..n])?;
        if !chunk[..n.min(4)].iter().all(|b| (b' '..=b'~').contains(b)) {
            return Ok(false);
        }
        if n < 8 {
            return Ok(riff_end > len);
        }
        let size = u64::from(u32::from_le_bytes(chunk[4..8].try_into()?));
        at += 8 + size + (size & 1);
        if at >= len {
            return Ok(at == len || at <= riff_end);
        }
    }
    Ok(true)
}

/// Patch one WAV's RIFF + `data` chunk sizes from its actual length if they're
/// stale. Returns `Ok(true)` if a fix was written. A correctly finalised file
/// (sizes already match) returns `Ok(false)`.
fn repair_wav_header(path: &Path) -> Result<bool> {
    let mut file = File::options()
        .read(true)
        .write(true)
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    let len = file.metadata().context("stat")?.len();
    if len < WAV_HEADER_LEN {
        return Ok(false); // not even a full header — leave it
    }
    // Confirm the EXACT canonical 44-byte PCM layout hound writes (RIFF/WAVE +
    // a 16-byte `fmt ` chunk + a `data` chunk at offset 36) before touching any
    // bytes. A foreign WAV (WAVEFORMATEXTENSIBLE has data-size at offset 64; a
    // LIST/fact chunk shifts `data` past 36) must be left ALONE — otherwise we'd
    // rewrite the wrong offsets and corrupt someone else's file (review v0.13.0).
    let mut head = [0u8; 44];
    file.read_exact(&mut head).context("read header")?;
    let Some((channels, _)) = crate::recording_storage::pcm16_layout(&head) else {
        return Ok(false);
    };
    let frame_bytes = u64::from(channels) * 2;
    let data_u64 = (len - WAV_HEADER_LEN) / frame_bytes * frame_bytes;
    let Ok(data_bytes_actual) = u32::try_from(data_u64) else {
        return Ok(false);
    };
    let stored = u64::from(u32::from_le_bytes(head[40..44].try_into()?));
    let riff_end = 8 + u64::from(u32::from_le_bytes(head[4..8].try_into()?));
    if stored < len - WAV_HEADER_LEN
        && stored.is_multiple_of(frame_bytes)
        && has_wav_trailer(&mut file, WAV_HEADER_LEN + stored, len, riff_end)?
    {
        return Ok(false);
    }
    // RIFF size = everything after the first 8 bytes = data + the 36-byte
    // fmt/header remainder. Derive from the ROUNDED data size so the two agree
    // for an odd-length crash-truncated file (review v0.13.0 minor).
    let Some(riff_size_actual) = data_bytes_actual.checked_add(36) else {
        return Ok(false);
    };
    if head[4..8] == riff_size_actual.to_le_bytes()
        && head[40..44] == data_bytes_actual.to_le_bytes()
    {
        return Ok(false); // already correct (finalised normally)
    }
    file.seek(SeekFrom::Start(4)).context("seek riff size")?;
    file.write_all(&riff_size_actual.to_le_bytes())
        .context("write riff size")?;
    file.seek(SeekFrom::Start(40)).context("seek data size")?;
    file.write_all(&data_bytes_actual.to_le_bytes())
        .context("write data size")?;
    file.flush().context("flush header")?;
    Ok(true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn chunk(source: AudioSource, samples: &[i16]) -> AudioChunk {
        chunk_ts(source, samples, 0)
    }

    fn chunk_ts(source: AudioSource, samples: &[i16], timestamp_ms: u64) -> AudioChunk {
        AudioChunk {
            source,
            pcm_i16: samples.to_vec(),
            timestamp_ms,
        }
    }

    /// Square-wave tone (400 Hz at period 40) so lossy Opus has a meaningful
    /// signal to preserve (constant DC is not a fair codec test).
    fn tone(samples: usize, amplitude: i16, period: usize) -> Vec<i16> {
        (0..samples)
            .map(|i| {
                if (i % period) < period / 2 {
                    amplitude
                } else {
                    -amplitude
                }
            })
            .collect()
    }

    fn rms(samples: &[i16]) -> f64 {
        if samples.is_empty() {
            return 0.0;
        }
        let sum_sq: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
        (sum_sq / samples.len() as f64).sqrt()
    }

    /// Decode a recording through the Opus reader and check its declared
    /// logical sample length matches what `read_chunk` yields.
    fn read_recording(path: &Path) -> Vec<i16> {
        let mut reader =
            crate::recording_opus::Reader::open(path).expect("open recorded opus file");
        let expected = usize::try_from(reader.len_samples()).expect("sample count fits usize");
        let mut samples = Vec::with_capacity(expected);
        while samples.len() < expected {
            let want = (expected - samples.len()).min(960);
            let chunk = reader.read_chunk(want).expect("read opus chunk");
            assert!(
                !chunk.is_empty(),
                "opus reader ended before len_samples ({})",
                expected
            );
            samples.extend(chunk);
        }
        assert_eq!(
            samples.len(),
            expected,
            "decoded length matches len_samples"
        );
        samples
    }

    // ── D0.5 wall-clock silence padding ──

    #[test]
    fn plan_pad_no_gap_when_recording_tracks_wall_clock() {
        // A 200 ms (3200-sample) chunk emitted at t=200 ms: target_end 3200,
        // start 0, written 0 → no pad. A contiguous chunk at t=400 ms, written
        // 3200 → still no pad. The steady-state case pads nothing.
        assert_eq!(plan_pad(0, 200, 3200), 0);
        assert_eq!(plan_pad(3200, 400, 3200), 0);
    }

    #[test]
    fn plan_pad_fills_a_silence_gap() {
        // 3200 samples (200 ms) written; next 200 ms chunk arrives at t=1200 ms
        // after an 800 ms loopback-quiet gap. target_start 16000, gap 12800
        // silence samples, no skew.
        assert_eq!(plan_pad(3200, 1200, 3200), 12800);
    }

    #[test]
    fn plan_pad_zero_timestamp_appends() {
        // ts=0 (unit tests / a degenerate first chunk) → target 0 → never pads,
        // pure append. Pins the behavior the other recorder tests rely on.
        assert_eq!(plan_pad(0, 0, 4), 0);
        assert_eq!(plan_pad(1000, 0, 4), 0);
    }

    #[test]
    fn plan_pad_forward_only_on_backwards_timestamp() {
        // A timestamp that would place the chunk BEFORE the current recording
        // position (jitter / overlap) pads 0 — it never seeks back.
        assert_eq!(plan_pad(100_000, 1000, 3200), 0);
    }

    #[test]
    fn timestamp_guard_rejects_clock_faults_without_moving_the_next_chunk() {
        let elapsed = Duration::from_secs(1);
        assert_eq!(checked_timestamp(u64::MAX, elapsed), 0);
        assert_eq!(checked_timestamp(3_600_000, elapsed), 0);
        assert_eq!(
            checked_timestamp(3_600_000, Duration::from_secs(3600)),
            3_600_000
        );
        assert_eq!(
            checked_timestamp(MAX_TIMELINE_MS + 1, Duration::from_secs(90_000)),
            0
        );
        assert_eq!(
            plan_pad(3200, checked_timestamp(u64::MAX, elapsed), 3200),
            0
        );
        assert_eq!(plan_pad(6400, checked_timestamp(800, elapsed), 3200), 3200);
    }

    #[test]
    fn long_mutes_and_late_first_track_keep_the_same_clock_and_mask() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let (tx, rx) = sync_channel(8);
        let tone = tone(3200, 6000, 40);
        // Two 16 min gaps exceed both the old single-gap and cumulative caps.
        let first = 16 * 60 * 1000 + 200;
        let last = 2 * first;
        for (source, timestamp_ms, masked) in [
            (AudioSource::System, 200, false),
            (AudioSource::Mic, first, false),
            (AudioSource::System, first, true),
            (AudioSource::Mic, last, false),
            (AudioSource::System, last, true),
        ] {
            tx.send((chunk_ts(source, &tone, timestamp_ms), masked))
                .unwrap();
        }
        drop(tx);
        writer_loop(&rx, tmp.path(), || Duration::from_millis(last));
        let expected = last * u64::from(SAMPLE_RATE) / 1000;
        for name in [MIC_OPUS, SYSTEM_OPUS] {
            let path = tmp.path().join(name);
            let reader = crate::recording_opus::Reader::open(&path)?;
            assert_eq!(reader.len_samples(), expected);
            assert!(path.metadata()?.len() < expected * 2 / 50);
        }
        let spans = load_tts_mask_in(tmp.path())?;
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].end_sample, expected / 2);
        assert_eq!(spans[1].start_sample, expected - 3200);
        assert_eq!(spans[1].end_sample, expected);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn private_recording_leaves_the_parent_and_link_targets_untouched() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let tmp = tempfile::tempdir().unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let shared = tmp.path().join("shared");
        let root = shared.join("recordings");
        let dir = root.join("session");
        std::fs::create_dir_all(&dir).unwrap();
        for path in [&shared, &root, &dir] {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(prepare_recording_dir(&root, "session").unwrap(), dir);
        assert_eq!(mode(&shared), 0o755);
        assert_eq!(mode(&root), 0o700);
        assert_eq!(mode(&dir), 0o700);
        let target = shared.join("existing");
        std::fs::write(&target, b"saved").unwrap();
        for name in RECORDING_FILES {
            let link = dir.join(name);
            symlink(&target, &link).unwrap();
            assert!(
                SessionRecorder::start_in(dir.clone()).is_err(),
                "accepted existing {name}"
            );
            assert_eq!(std::fs::read(&target).unwrap(), b"saved");
            std::fs::remove_file(&link).unwrap();
            assert!(!dir.join(MIC_OPUS).exists());
        }
        {
            let recorder = SessionRecorder::start_in(dir.clone()).unwrap();
            recorder.feed(&chunk(AudioSource::Mic, &tone(320, 6000, 40)));
            recorder.feed(&chunk(AudioSource::System, &tone(320, 6000, 40)));
        }
        assert_eq!(mode(&dir.join(MIC_OPUS)), 0o600);
        assert_eq!(mode(&dir.join(SYSTEM_OPUS)), 0o600);
        assert_eq!(mode(&root), 0o700);
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&shared), 0o755);
        assert_eq!(std::fs::read(&target).unwrap(), b"saved");
        assert!(!dir.join(MIC_WAV).exists() && !dir.join(SYSTEM_WAV).exists());
        let late = prepare_recording_dir(&root, "late_link").unwrap();
        {
            let recorder = SessionRecorder::start_in(late.clone()).unwrap();
            symlink(&target, late.join(SYSTEM_OPUS)).unwrap();
            recorder.feed(&chunk(AudioSource::Mic, &tone(320, 6000, 40)));
            recorder.feed(&chunk(AudioSource::System, &tone(320, 6000, 40)));
        }
        assert_eq!(mode(&late.join(MIC_OPUS)), 0o600);
        assert!(std::fs::symlink_metadata(late.join(SYSTEM_OPUS))
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(!late.join(MIC_WAV).exists() && !late.join(SYSTEM_WAV).exists());
        assert_eq!(std::fs::read(&target).unwrap(), b"saved");
        symlink(&shared, root.join("alias")).unwrap();
        assert!(prepare_recording_dir(&root, "alias").is_err());
        assert_eq!(mode(&shared), 0o755);
    }

    #[test]
    fn recording_session_requires_a_single_filename() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("recordings");
        for id in ["", ".", "..", "../other", "one/two", "dir/"] {
            assert!(prepare_recording_dir(&root, id).is_err());
        }
        assert!(!root.exists());
    }

    #[test]
    fn feed_pads_silence_so_the_recording_is_a_wall_clock_timeline() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sess_pad");
        {
            let rec = SessionRecorder::start_in(dir.clone()).unwrap();
            // 200 ms tone at t=200, then (after an 800 ms quiet gap) 200 ms tone at
            // t=1200. The Opus recording must span wall-clock 1200 ms = 19200
            // samples: tone | silence | tone.
            rec.feed(&chunk_ts(AudioSource::System, &tone(3200, 6000, 40), 200));
            rec.feed(&chunk_ts(AudioSource::System, &tone(3200, 9000, 40), 1200));
        }
        let samples = read_recording(&dir.join(SYSTEM_OPUS));
        assert_eq!(samples.len(), 19200, "recording spans wall-clock 1200 ms");
        assert!(
            rms(&samples[800..2400]) > 2000.0,
            "first tone present at t=0"
        );
        assert!(
            rms(&samples[6000..12000]) < 500.0,
            "gap padded with silence"
        );
        assert!(
            rms(&samples[16800..18400]) > 3000.0,
            "second tone at its wall-clock offset"
        );
    }

    #[test]
    fn feed_pads_each_channel_on_its_own_wall_clock() {
        // Mic + system have INDEPENDENT capture clocks (separate WASAPI threads),
        // so each recording is padded on its own timeline. Different gaps → each
        // spans its own last-chunk wall-clock. The diarizer reads system.opus
        // against system audio_ms, so this per-channel independence matters.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sess_two");
        {
            let rec = SessionRecorder::start_in(dir.clone()).unwrap();
            // System: 200 ms at t=200, then 200 ms at t=1200 → 1200 ms = 19200.
            rec.feed(&chunk_ts(AudioSource::System, &tone(3200, 6000, 40), 200));
            rec.feed(&chunk_ts(AudioSource::System, &tone(3200, 7000, 40), 1200));
            // Mic: 200 ms at t=200, then 200 ms at t=700 → 700 ms = 11200.
            rec.feed(&chunk_ts(AudioSource::Mic, &tone(3200, 6000, 40), 200));
            rec.feed(&chunk_ts(AudioSource::Mic, &tone(3200, 8000, 40), 700));
        }
        let system = read_recording(&dir.join(SYSTEM_OPUS));
        let mic = read_recording(&dir.join(MIC_OPUS));
        assert_eq!(system.len(), 19200, "system on its own 1200 ms clock");
        assert_eq!(mic.len(), 11200, "mic on its own 700 ms clock");
        assert!(
            rms(&system[16800..18400]) > 2500.0,
            "system second tone at 1.0 s offset"
        );
        assert!(rms(&mic[4000..7000]) < 500.0, "mic padded gap is silent");
        assert!(
            rms(&mic[8400..10400]) > 2500.0,
            "mic second tone at its own 0.5 s offset"
        );
    }

    #[test]
    fn size_cap_prunes_oldest_until_under_budget() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        // 6 session dirs × 256 KB = 1.5 MB total (creation order = mtime order).
        for i in 0..6 {
            let d = root.join(format!("2026-06-1{i}_00-00-00_aaaa{i}"));
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join(MIC_WAV), vec![0u8; 128 * 1024]).unwrap();
            std::fs::write(d.join(SYSTEM_OPUS), vec![0u8; 128 * 1024]).unwrap();
        }
        let zero = std::time::Duration::ZERO; // fresh dirs eligible (no grace)

        // 0 = unlimited → never prunes.
        assert_eq!(prune_recordings_over_total_in(root, 0, zero).unwrap(), 0);
        // Budget >= total → no-op.
        assert_eq!(prune_recordings_over_total_in(root, 100, zero).unwrap(), 0);
        // 1 MB budget vs 1.5 MB total → free 0.5 MB = delete the 2 oldest dirs.
        assert_eq!(prune_recordings_over_total_in(root, 1, zero).unwrap(), 2);
        // The tree is now within budget, 4 dirs left.
        let remaining: u64 = std::fs::read_dir(root)
            .unwrap()
            .flatten()
            .map(|e| recording_info(&e.path()).unwrap().bytes)
            .sum();
        assert!(
            remaining <= 1024 * 1024,
            "remaining {remaining} bytes must be <= 1 MB budget"
        );
        assert_eq!(std::fs::read_dir(root).unwrap().count(), 4);
    }

    #[test]
    fn late_collision_reports_failure_but_preserves_the_other_channel() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("late_collision");
        let recorder = SessionRecorder::start_in(dir.clone())?;
        std::fs::write(dir.join(MIC_OPUS), b"existing")?;
        recorder.feed(&chunk(AudioSource::Mic, &tone(320, 6000, 40)));
        recorder.feed(&chunk(AudioSource::System, &tone(320, 6000, 40)));
        assert!(!recorder.finish());
        assert_eq!(std::fs::read(dir.join(MIC_OPUS))?, b"existing");
        assert_eq!(read_recording(&dir.join(SYSTEM_OPUS)).len(), 320);
        Ok(())
    }

    #[test]
    fn records_two_channels_to_separate_finalised_opus_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sess1");
        {
            let rec = SessionRecorder::start_in(dir.clone()).unwrap();
            rec.feed(&chunk(AudioSource::Mic, &tone(640, 6000, 40)));
            rec.feed(&chunk(AudioSource::System, &tone(640, 5000, 40)));
            rec.feed(&chunk(AudioSource::Mic, &tone(320, 8000, 40)));
            // Drop closes the queue and joins the writer after both streams finish.
        }
        assert!(dir.join(MIC_OPUS).exists());
        assert!(dir.join(SYSTEM_OPUS).exists());
        assert!(!dir.join("mic.wav").exists());
        assert!(!dir.join("system.wav").exists());

        // mic has 960 logical samples (two chunks), system has 640 — both decode
        // with meaningful signal, though not bit-exact through lossy Opus.
        let mic_samples = read_recording(&dir.join(MIC_OPUS));
        assert_eq!(mic_samples.len(), 960);
        assert!(rms(&mic_samples[..640]) > 2000.0);
        assert!(rms(&mic_samples[640..]) > 2500.0);

        let sys_samples = read_recording(&dir.join(SYSTEM_OPUS));
        assert_eq!(sys_samples.len(), 640);
        assert!(rms(&sys_samples) > 1500.0);
    }

    #[test]
    fn failed_channel_never_retries_create_so_it_cannot_truncate() {
        // First fail because the parent is absent, then make creation possible.
        let tmp = tempfile::tempdir().unwrap();
        let bad_dir = tmp.path().join("missing_parent");
        let mut ch = ChannelWriter::new();
        ch.write_chunk(&bad_dir, SYSTEM_OPUS, &[1, 2, 3], 0);
        assert!(ch.failed, "a create failure latches the channel failed");
        assert!(ch.writer.is_none());
        std::fs::create_dir(&bad_dir).unwrap();
        ch.write_chunk(&bad_dir, SYSTEM_OPUS, &[4, 5, 6], 0);
        assert!(ch.failed);
        assert!(
            !bad_dir.join(SYSTEM_OPUS).exists(),
            "a failed channel creates nothing"
        );
    }

    #[test]
    fn channel_with_no_audio_creates_no_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("mic_only");
        {
            let rec = SessionRecorder::start_in(dir.clone()).unwrap();
            rec.feed(&chunk_ts(AudioSource::System, &[], 1000));
            rec.feed(&chunk(AudioSource::Mic, &tone(320, 6000, 40)));
        }
        assert!(dir.join(MIC_OPUS).exists());
        assert!(!dir.join(SYSTEM_OPUS).exists(), "no system audio → no file");
        assert!(!dir.join("mic.wav").exists());
    }

    #[test]
    fn opus_silence_stays_small_and_new_sessions_write_no_wav() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("silence");
        {
            let rec = SessionRecorder::start_in(dir.clone()).unwrap();
            // 60 s of wall-clock silence encoded as timestamp padding between two
            // 20 ms anchors.
            rec.feed(&chunk_ts(AudioSource::System, &tone(320, 6000, 40), 20));
            rec.feed(&chunk_ts(AudioSource::System, &tone(320, 6000, 40), 60_020));
        }
        let path = dir.join(SYSTEM_OPUS);
        assert!(path.exists());
        assert!(!dir.join("system.wav").exists(), "no legacy WAV written");
        assert!(!dir.join("mic.wav").exists(), "no legacy WAV written");
        assert!(!dir.join(MIC_OPUS).exists(), "no mic chunks → no mic file");
        let samples = read_recording(&path);
        let expected = (60_020u64 * u64::from(SAMPLE_RATE) / 1000) as usize;
        assert_eq!(samples.len(), expected, "padding spans the 60 s gap");
        assert!(
            rms(&samples[30_000..31_920]) < 500.0,
            "padded gap is silent"
        );
        let opus_bytes = std::fs::metadata(&path).unwrap().len();
        let raw_pcm_bytes = (expected * 2) as u64;
        assert!(
            opus_bytes * 50 < raw_pcm_bytes,
            "Opus silence ({opus_bytes} B) must stay far below raw PCM ({raw_pcm_bytes} B)"
        );
    }

    fn test_recording(path: &Path, samples: i16) {
        crate::session_audio::write_test_wav(path, 0..samples, SAMPLE_RATE);
    }

    #[test]
    fn startup_repair_finishes_before_legacy_playback_and_leaves_new_recordings_alone() -> Result<()>
    {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("recordings");
        let old = root.join("old");
        std::fs::create_dir_all(&old)?;
        let wav = old.join(SYSTEM_WAV);
        test_recording(&wav, 1600);
        let mut bytes = std::fs::read(&wav)?;
        bytes[4..8].fill(0);
        bytes[40..44].fill(0);
        std::fs::write(&wav, bytes)?;
        let guard = start_legacy_repair_in(Some(root.clone()));
        let session = SessionRecorder::start_in(root.join("new"))?;
        session.feed(&chunk_ts(AudioSource::Mic, &[7; 320], 20));
        assert_eq!(
            crate::session_audio::system_recording_ms_in_dir(&old),
            Some(100)
        );
        drop(guard);
        assert!(session.finish());
        assert_eq!(read_recording(&root.join("new").join(MIC_OPUS)).len(), 320);
        assert_eq!(repair_unfinalized_in(&root, Duration::ZERO)?, 0);
        Ok(())
    }

    #[test]
    fn repair_fixes_a_crash_truncated_header() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let sdir = root.join("crashed");
        std::fs::create_dir_all(&sdir).unwrap();
        // Write a real WAV, then CORRUPT its header sizes to simulate a crash
        // that wrote samples but never finalised (sizes still claim 0 data).
        let wav = sdir.join("system.wav");
        test_recording(&wav, 1000);
        // Zero out the RIFF (offset 4) + data (offset 40) sizes.
        {
            let mut f = File::options().write(true).open(&wav).unwrap();
            f.seek(SeekFrom::Start(4)).unwrap();
            f.write_all(&0u32.to_le_bytes()).unwrap();
            f.seek(SeekFrom::Start(40)).unwrap();
            f.write_all(&0u32.to_le_bytes()).unwrap();
        }
        // A reader now sees zero samples (header lies).
        let broken = hound::WavReader::open(&wav)
            .unwrap()
            .into_samples::<i16>()
            .count();
        assert_eq!(broken, 0, "corrupted header should hide the samples");

        let n = repair_unfinalized_in(&root, std::time::Duration::ZERO).unwrap();
        assert_eq!(n, 1, "exactly one file repaired");

        // After repair the 1000 samples are visible again.
        let fixed: Vec<i16> = hound::WavReader::open(&wav)
            .unwrap()
            .into_samples::<i16>()
            .map(|s| s.unwrap())
            .collect();
        assert_eq!(fixed.len(), 1000);
        assert_eq!(fixed[0], 0);
        assert_eq!(fixed[999], 999);

        // Idempotent — a second sweep finds nothing to fix.
        assert_eq!(
            repair_unfinalized_in(&root, std::time::Duration::ZERO).unwrap(),
            0
        );
    }

    #[test]
    fn repair_skips_recent_files_under_grace() {
        // A broken canonical WAV, just written → a large grace SKIPS it (it may be
        // a prior session still finalising after a rapid restart).
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let sdir = root.join("s");
        std::fs::create_dir_all(&sdir).unwrap();
        let canon = sdir.join("system.wav");
        {
            test_recording(&canon, 100);
            let mut f = File::options().write(true).open(&canon).unwrap();
            f.seek(SeekFrom::Start(40)).unwrap();
            f.write_all(&0u32.to_le_bytes()).unwrap(); // break it
        }
        let before = std::fs::read(&canon).unwrap();
        assert_eq!(
            repair_unfinalized_in(&root, std::time::Duration::from_secs(3600)).unwrap(),
            0,
            "a just-written file is skipped under grace"
        );
        assert_eq!(
            std::fs::read(&canon).unwrap(),
            before,
            "skipped file untouched"
        );
    }

    #[test]
    fn repair_keeps_riff_trailers_but_recovers_stale_and_torn_pcm() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let wav = tmp.path().join("mic.wav");
        test_recording(&wav, 16);
        let original = std::fs::read(&wav)?;
        let mut tagged = original.clone();
        tagged.extend_from_slice(b"JUNK\x03\0\0\0abc\0LIST\x14\0\0\0INFOINAM\x08\0\0\0fixture\0");
        let riff_size = (tagged.len() - 8) as u32;
        tagged[4..8].copy_from_slice(&riff_size.to_le_bytes());
        for end in original.len() + 1..=tagged.len() {
            let bytes = &tagged[..end];
            std::fs::write(&wav, bytes)?;
            assert!(!repair_wav_header(&wav)?);
            assert_eq!(std::fs::read(&wav)?.as_slice(), bytes);
        }

        // Stale nonzero data length plus half a final PCM16 sample. The
        // actual PCM beyond the stale offset must remain recoverable.
        let mut torn = original.clone();
        torn[40..44].copy_from_slice(&4u32.to_le_bytes());
        torn.push(0x7f);
        std::fs::write(&wav, torn)?;
        assert!(repair_wav_header(&wav)?);
        assert_eq!(&std::fs::read(&wav)?[..original.len()], original.as_slice());
        assert!(!repair_wav_header(&wav)?);
        Ok(())
    }

    #[test]
    fn repair_leaves_foreign_non_canonical_wav_untouched() {
        // A FOREIGN WAV (fmt size 18, not the canonical 16) dropped into a session
        // dir must NEVER be patched — repair must leave it byte-identical even with
        // no grace, so we can't corrupt another program's file.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let sdir = root.join("s");
        std::fs::create_dir_all(&sdir).unwrap();
        let foreign = sdir.join("mic.wav");
        let mut bytes = vec![0u8; 64];
        bytes[0..4].copy_from_slice(b"RIFF");
        bytes[4..8].copy_from_slice(&999u32.to_le_bytes()); // wrong riff size
        bytes[8..12].copy_from_slice(b"WAVE");
        bytes[12..16].copy_from_slice(b"fmt ");
        bytes[16..20].copy_from_slice(&18u32.to_le_bytes()); // NON-canonical fmt size
        std::fs::write(&foreign, &bytes).unwrap();
        let foreign_before = std::fs::read(&foreign).unwrap();
        assert_eq!(
            repair_unfinalized_in(&root, std::time::Duration::ZERO).unwrap(),
            0,
            "foreign non-canonical WAV is not 'repaired'"
        );
        assert_eq!(
            std::fs::read(&foreign).unwrap(),
            foreign_before,
            "foreign WAV must be byte-identical after the sweep"
        );
    }

    #[test]
    fn maintenance_leaves_imports_and_notes_untouched() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let dir = root.join("mixed");
        std::fs::create_dir(&dir)?;
        let other = dir.join("import.wav");
        test_recording(&other, 20);
        let mut bytes = std::fs::read(&other)?;
        bytes[4..8].fill(0);
        std::fs::write(&other, &bytes)?;
        let notes = dir.join("notes.txt");
        std::fs::write(&notes, b"keep")?;
        let mic = dir.join("mic.wav");
        test_recording(&mic, 8);
        let opus = dir.join(SYSTEM_OPUS);
        File::create(&opus)?.set_len(32)?;
        std::fs::write(dir.join(TTS_MASK_FILE), b"{}")?;

        assert_eq!(repair_unfinalized_in(root, Duration::ZERO)?, 0);
        let future = SystemTime::now() + Duration::from_secs(2 * 86_400);
        assert_eq!(
            prune_recordings_at(root, 0, 1, 0, Duration::ZERO, future)?,
            1
        );
        assert!(!mic.exists() && !opus.exists() && !dir.join(TTS_MASK_FILE).exists());
        assert_eq!(std::fs::read(other)?, bytes);
        assert_eq!(std::fs::read(notes)?, b"keep");
        assert_eq!(
            prune_recordings_at(root, 0, 1, 0, Duration::ZERO, future)?,
            0
        );
        Ok(())
    }

    #[test]
    fn prune_keeps_newest_and_removes_older() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        // Four session dirs created oldest→newest; small sleeps give distinct
        // mtimes so "newest" is unambiguous.
        let mut paths = vec![];
        for i in 0..4 {
            let d = root.join(format!("sess{i}"));
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("system.wav"), b"x").unwrap();
            paths.push(d);
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        // Keep newest 2 → sess0, sess1 removed; sess2, sess3 survive. min_age=0
        // disables the "too recent" grace so this test is deterministic.
        let zero = std::time::Duration::ZERO;
        let removed = prune_old_recordings_in(&root, 2, zero).unwrap();
        assert_eq!(removed, 2);
        assert!(!paths[0].exists());
        assert!(!paths[1].exists());
        assert!(paths[2].exists());
        assert!(paths[3].exists());
        // Idempotent + keep>=count is a no-op.
        assert_eq!(prune_old_recordings_in(&root, 2, zero).unwrap(), 0);
        assert_eq!(prune_old_recordings_in(&root, 10, zero).unwrap(), 0);
        // keep==0 means unbounded → never prunes.
        assert_eq!(prune_old_recordings_in(&root, 0, zero).unwrap(), 0);
    }

    #[test]
    fn prune_skips_recently_written_dirs_under_grace() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        for i in 0..4 {
            let d = root.join(format!("sess{i}"));
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("system.wav"), b"x").unwrap();
        }
        // All four dirs were just written → a large grace protects ALL of them,
        // so even with keep=1 nothing is pruned (mirrors a rapid restart where
        // the prior session is still finalising).
        let removed =
            prune_old_recordings_in(&root, 1, std::time::Duration::from_secs(3600)).unwrap();
        assert_eq!(removed, 0, "recently-written dirs are never pruned");
        for i in 0..4 {
            assert!(root.join(format!("sess{i}")).exists());
        }
    }

    #[test]
    fn repair_ignores_missing_root_and_non_wav() {
        let tmp = tempfile::tempdir().unwrap();
        let z = std::time::Duration::ZERO;
        assert_eq!(
            repair_unfinalized_in(&tmp.path().join("nope"), z).unwrap(),
            0
        );
        let sdir = tmp.path().join("s");
        std::fs::create_dir_all(&sdir).unwrap();
        let notes = sdir.join("notes.txt");
        test_recording(&notes, 12);
        let mut broken = std::fs::read(&notes).unwrap();
        broken[40..44].fill(0);
        std::fs::write(&notes, &broken).unwrap();
        std::fs::write(sdir.join(SYSTEM_OPUS), &broken).unwrap();
        assert_eq!(repair_unfinalized_in(tmp.path(), z).unwrap(), 0);
        assert_eq!(std::fs::read(notes).unwrap(), broken);
        assert_eq!(std::fs::read(sdir.join(SYSTEM_OPUS)).unwrap(), broken);
    }

    fn prune_recordings_older_than_at(
        root: &Path,
        days: u32,
        grace: Duration,
        now: SystemTime,
    ) -> Result<usize> {
        prune_recordings_at(root, 0, days, 0, grace, now)
    }

    #[test]
    fn combined_retention_counts_a_removal_only_once_and_keeps_recent_audio() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let now = SystemTime::now() + Duration::from_secs(10 * 86_400);
        for (id, days, kb) in [
            ("expired", 8, 128),
            ("old", 6, 512),
            ("middle", 3, 512),
            ("latest", 1, 512),
        ] {
            let dir = root.join(id);
            std::fs::create_dir(&dir)?;
            let wav = File::create(dir.join("mic.wav"))?;
            wav.set_len(kb * 1024)?;
            wav.set_modified(now - Duration::from_secs(days * 86_400))?;
        }
        assert_eq!(prune_recordings_at(root, 3, 7, 1, Duration::ZERO, now)?, 2);
        assert!(!root.join("expired").exists() && !root.join("old").exists());
        assert!(root.join("middle").is_dir() && root.join("latest").is_dir());
        assert_eq!(prune_recordings_at(root, 3, 7, 1, Duration::ZERO, now)?, 0);
        Ok(())
    }

    #[test]
    fn age_prune_zero_days_is_noop_and_fresh_dirs_survive() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        for i in 0..3 {
            let d = root.join(format!("sess{i}"));
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("mic.wav"), b"x").unwrap();
        }
        let zero = std::time::Duration::ZERO;
        // days == 0 → "no age limit": no-op even with a far-future clock.
        let far = std::time::SystemTime::now() + std::time::Duration::from_secs(365 * 24 * 3600);
        assert_eq!(
            prune_recordings_older_than_at(&root, 0, zero, far).unwrap(),
            0
        );
        // Real clock: nothing is older than a day → all kept.
        assert_eq!(prune_recordings_older_than_in(&root, 1, zero).unwrap(), 0);
        for i in 0..3 {
            assert!(root.join(format!("sess{i}")).exists());
        }
    }

    #[test]
    fn age_prune_removes_dirs_older_than_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        for i in 0..3 {
            std::fs::create_dir_all(root.join(format!("sess{i}"))).unwrap();
        }
        std::fs::write(root.join("loose.txt"), b"not a dir").unwrap();
        // Inject a clock 8 days ahead: every fresh dir is now "8 days old",
        // which exceeds the 7-day limit → all pruned; the loose file survives.
        let future = std::time::SystemTime::now() + std::time::Duration::from_secs(8 * 24 * 3600);
        let removed =
            prune_recordings_older_than_at(&root, 7, std::time::Duration::ZERO, future).unwrap();
        assert_eq!(removed, 3);
        for i in 0..3 {
            assert!(!root.join(format!("sess{i}")).exists());
        }
        assert!(root.join("loose.txt").exists());
    }

    #[test]
    fn age_prune_keeps_dir_at_exact_age_boundary() {
        // age == max_age must be KEPT (the comparison is `age <= max_age` →
        // skip): "older than N days" is strict. Pins the boundary semantics.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let d = root.join("sess0");
        std::fs::create_dir_all(&d).unwrap();
        let mtime = std::fs::metadata(&d).unwrap().modified().unwrap();
        let exactly_one_day = mtime + std::time::Duration::from_secs(24 * 3600);
        let removed =
            prune_recordings_older_than_at(&root, 1, std::time::Duration::ZERO, exactly_one_day)
                .unwrap();
        assert_eq!(removed, 0, "a dir exactly max_age old is kept");
        assert!(d.exists());
    }

    #[test]
    fn age_prune_grace_window_beats_age_limit() {
        // The min_age grace must win over the age limit: with a +2-day clock a
        // fresh dir looks 2 days old (> the 1-day limit), but a 3-day grace
        // still protects it (mirrors the count-prune's still-finalising guard).
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let d = root.join("sess0");
        std::fs::create_dir_all(&d).unwrap();
        let future = std::time::SystemTime::now() + std::time::Duration::from_secs(2 * 24 * 3600);
        let removed = prune_recordings_older_than_at(
            &root,
            1,
            std::time::Duration::from_secs(3 * 24 * 3600),
            future,
        )
        .unwrap();
        assert_eq!(removed, 0);
        assert!(d.exists());
    }

    #[test]
    fn tts_mask_records_written_offsets_without_modifying_raw_recording() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("session");
        let recorder = SessionRecorder::start_in(dir.clone()).unwrap();
        let raw = tone(320, 6000, 40);
        recorder.feed_with_tts_mask(&chunk_ts(AudioSource::System, &raw, 20), true);
        drop(recorder);

        let saved = read_recording(&dir.join(SYSTEM_OPUS));
        assert_eq!(
            saved.len(),
            raw.len(),
            "lossy codec preserves the logical sample count"
        );
        assert!(
            rms(&saved) > 2000.0,
            "mask metadata must not silence the raw recording"
        );
        assert_eq!(
            load_tts_mask_in(&dir).unwrap(),
            vec![TtsMaskSpan {
                source: AudioSource::System,
                start_sample: 0,
                end_sample: 320,
            }]
        );

        std::fs::write(dir.join(TTS_MASK_FILE), "truncated").unwrap();
        assert!(load_tts_mask_in(&dir).is_err());
    }

    #[test]
    fn tts_mask_uses_the_post_padding_sample_offset() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("session");
        let recorder = SessionRecorder::start_in(dir.clone()).unwrap();
        let first = tone(320, 5000, 40);
        let masked = tone(320, 8000, 40);
        recorder.feed(&chunk_ts(AudioSource::System, &first, 20));
        recorder.feed_with_tts_mask(&chunk_ts(AudioSource::System, &masked, 60), true);
        drop(recorder);

        let saved = read_recording(&dir.join(SYSTEM_OPUS));
        assert_eq!(saved.len(), 960);
        assert!(
            rms(&saved[..320]) > 1500.0,
            "first chunk decoded at the start"
        );
        assert!(
            rms(&saved[400..600]) < 500.0,
            "padded gap between chunks is silent"
        );
        assert!(
            rms(&saved[640..960]) > 2500.0,
            "masked chunk decoded at the padded logical offset"
        );
        assert_eq!(
            load_tts_mask_in(&dir).unwrap(),
            vec![TtsMaskSpan {
                source: AudioSource::System,
                start_sample: 640,
                end_sample: 960,
            }]
        );
    }

    #[cfg(unix)]
    #[test]
    fn tts_mask_is_created_with_owner_only_mode_0600() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("session");
        let recorder = SessionRecorder::start_in(dir.clone()).unwrap();
        let raw = vec![7i16; 320];
        recorder.feed_with_tts_mask(&chunk_ts(AudioSource::System, &raw, 20), true);
        drop(recorder);

        let path = dir.join(TTS_MASK_FILE);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn mask_appearing_after_start_is_never_overwritten_or_extended() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let rec = SessionRecorder::start_in(tmp.path().to_owned())?;
        let mask = tmp.path().join(TTS_MASK_FILE);
        let previous = b"{\"source\":\"mic\",\"start_sample\":0,\"end_sample\":320}\n";
        std::fs::write(&mask, previous)?;
        rec.feed_with_tts_mask(&chunk_ts(AudioSource::System, &[7; 320], 20), true);
        drop(rec);
        assert_eq!(std::fs::read(mask)?, previous);
        assert_eq!(load_tts_mask_in(tmp.path())?.len(), 1);
        Ok(())
    }

    #[test]
    fn retention_rechecks_busy_changed_and_archived_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("recordings");
        let dir = root.join("old");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mic.wav"), b"fixture").unwrap();
        let scanned = recording_info(&dir).unwrap();
        let busy = RecordingLease::acquire(&dir).unwrap();
        assert!(lease_for_pruning(&root, &dir, scanned).is_none());
        drop(busy);
        let before_write = RecordingInfo {
            modified: scanned.modified - Duration::from_secs(1),
            ..scanned
        };
        assert!(lease_for_pruning(&root, &dir, before_write).is_none());
        assert!(lease_for_pruning(&root, &dir, scanned).is_some());
        let archive = tmp.path().join("archived-recordings/old");
        std::fs::create_dir_all(&archive).unwrap();
        std::fs::write(archive.join("mic.flac"), b"fixture").unwrap();
        assert!(lease_for_pruning(&root, &dir, scanned).is_none());
    }

    #[test]
    fn repair_fixes_stale_riff_size_when_data_size_matches() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let sdir = root.join("s");
        std::fs::create_dir_all(&sdir).unwrap();
        let wav = sdir.join("system.wav");
        test_recording(&wav, 100);
        // A crash between the two finalize writes leaves data size correct but
        // the RIFF size stale; the old sweep checked only the data size.
        {
            let mut f = File::options().write(true).open(&wav).unwrap();
            f.seek(SeekFrom::Start(4)).unwrap();
            f.write_all(&0u32.to_le_bytes()).unwrap();
        }
        assert_eq!(
            repair_unfinalized_in(&root, std::time::Duration::ZERO).unwrap(),
            1
        );
        let bytes = std::fs::read(&wav).unwrap();
        let len = bytes.len() as u32;
        assert_eq!(
            u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            len - 8
        );
        assert_eq!(
            u32::from_le_bytes([bytes[40], bytes[41], bytes[42], bytes[43]]),
            len - 44
        );
        let samples = hound::WavReader::open(&wav)
            .unwrap()
            .into_samples::<i16>()
            .count();
        assert_eq!(samples, 100);
        assert_eq!(
            repair_unfinalized_in(&root, std::time::Duration::ZERO).unwrap(),
            0
        );
    }

    #[test]
    fn repair_skips_directory_held_by_transfer_lease() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let sdir = root.join("s");
        std::fs::create_dir_all(&sdir).unwrap();
        let wav = sdir.join("system.wav");
        test_recording(&wav, 1);
        {
            let mut f = File::options().write(true).open(&wav).unwrap();
            f.seek(SeekFrom::Start(40)).unwrap();
            f.write_all(&0u32.to_le_bytes()).unwrap();
        }
        let before = std::fs::read(&wav).unwrap();
        let lease = RecordingLease::acquire(&sdir).unwrap();
        assert_eq!(
            repair_unfinalized_in(&root, std::time::Duration::ZERO).unwrap(),
            0
        );
        assert_eq!(std::fs::read(&wav).unwrap(), before);
        drop(lease);
        assert_eq!(
            repair_unfinalized_in(&root, std::time::Duration::ZERO).unwrap(),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn repair_skips_symlinked_sessions_and_files() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("recordings");
        let external = tmp.path().join("external");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&external).unwrap();
        let outside = external.join("outside.wav");
        test_recording(&outside, 1);
        {
            let mut f = File::options().write(true).open(&outside).unwrap();
            f.seek(SeekFrom::Start(40)).unwrap();
            f.write_all(&0u32.to_le_bytes()).unwrap();
        }
        let before = std::fs::read(&outside).unwrap();
        symlink(&external, root.join("linked_dir")).unwrap();
        assert_eq!(
            repair_unfinalized_in(&root, std::time::Duration::ZERO).unwrap(),
            0
        );
        assert_eq!(std::fs::read(&outside).unwrap(), before);

        let sdir = root.join("session");
        std::fs::create_dir_all(&sdir).unwrap();
        symlink(&outside, sdir.join("system.wav")).unwrap();
        assert_eq!(
            repair_unfinalized_in(&root, std::time::Duration::ZERO).unwrap(),
            0
        );
        assert_eq!(std::fs::read(&outside).unwrap(), before);
    }

    #[test]
    fn recording_mtime_uses_latest_direct_file_write() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("s");
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("mic.wav");
        std::fs::write(&wav, b"old").unwrap();
        let base = recording_info(&dir).unwrap();
        let future = base.modified + Duration::from_secs(60);
        let file = File::options().write(true).open(&wav).unwrap();
        file.set_times(std::fs::FileTimes::new().set_modified(future))
            .unwrap();
        assert!(recording_info(&dir).unwrap().modified >= future);
    }

    #[test]
    fn reused_session_never_combines_channel_files() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        for name in RECORDING_FILES {
            let dir = tmp.path().join(name);
            std::fs::create_dir(&dir)?;
            std::fs::write(dir.join(name), b"preserve")?;
            assert!(
                SessionRecorder::start_in(dir.clone()).is_err(),
                "accepted {name}"
            );
            assert_eq!(std::fs::read(dir.join(name))?, b"preserve");
            assert_eq!(std::fs::read_dir(&dir)?.count(), 1);
            std::fs::remove_file(dir.join(name))?;
            let retry = SessionRecorder::start_in(dir.clone())?;
            retry.feed(&chunk(AudioSource::System, &tone(320, 6000, 40)));
            drop(retry);
            assert!(dir.join(SYSTEM_OPUS).exists());
            assert!(!dir.join(SYSTEM_WAV).exists());
        }
        Ok(())
    }

    #[test]
    fn active_recorder_rejects_second_writer_and_blocks_pruning() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("recordings");
        let active = root.join("active");
        let rec = SessionRecorder::start_in(active.clone()).unwrap();
        assert!(SessionRecorder::start_in(active.clone()).is_err());
        let other = root.join("other");
        std::fs::create_dir_all(&other).unwrap();
        let other_wav = other.join("mic.wav");
        std::fs::write(&other_wav, b"new").unwrap();
        let future = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        File::options()
            .write(true)
            .open(&other_wav)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(future))
            .unwrap();
        assert_eq!(
            prune_old_recordings_in(&root, 1, std::time::Duration::ZERO).unwrap(),
            0
        );
        assert!(active.exists() && other.exists());
        rec.feed(&chunk(AudioSource::Mic, &tone(320, 6000, 40)));
        drop(rec);
        let saved = read_recording(&active.join(MIC_OPUS));
        assert_eq!(saved.len(), 320);
        assert!(rms(&saved) > 2000.0);
        assert!(!active.join(MIC_WAV).exists());
    }

    #[test]
    fn retention_skips_partially_archived_recordings() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("recordings");
        let archived = tmp.path().join("archived-recordings");
        std::fs::create_dir_all(root.join("partial")).unwrap();
        std::fs::create_dir_all(root.join("old")).unwrap();
        std::fs::create_dir_all(root.join("fresh")).unwrap();
        std::fs::create_dir_all(archived.join("partial")).unwrap();

        std::fs::write(root.join("partial/system.wav"), vec![1u8; 2 * 1024 * 1024]).unwrap();
        std::fs::write(archived.join("partial/mic.wav.gz"), b"fixture").unwrap();
        std::fs::write(root.join("old/mic.wav"), vec![2u8; 2 * 1024 * 1024]).unwrap();
        std::fs::write(root.join("fresh/mic.wav"), vec![3u8; 64]).unwrap();

        // Count prune (keep=1) must not delete `partial` or count it against `fresh`.
        let removed_count = prune_old_recordings_in(&root, 1, std::time::Duration::ZERO).unwrap();
        assert_eq!(removed_count, 1);
        assert!(root.join("partial/system.wav").is_file());

        // Age prune must also keep `partial`.
        let future = std::time::SystemTime::now() + std::time::Duration::from_secs(10 * 86400);
        let removed_age =
            prune_recordings_older_than_at(&root, 1, std::time::Duration::ZERO, future).unwrap();
        assert_eq!(removed_age, 1);
        assert!(root.join("partial/system.wav").is_file());

        // Size prune (1 MB cap) must also skip `partial`.
        let removed_size =
            prune_recordings_over_total_in(&root, 1, std::time::Duration::ZERO).unwrap();
        assert_eq!(removed_size, 0);
        assert!(root.join("partial/system.wav").is_file());
    }
}
