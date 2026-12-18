//! Session audio recorder (v0.13.0).
//!
//! Tees the live 16 kHz mono i16 PCM `AudioChunk` stream to per-channel WAV
//! files — `mic.wav` + `system.wav` — under
//! `%APPDATA%\suflyor\recordings\<session_id>\`. Keeping the two channels
//! SEPARATE preserves "who spoke" at the audio level (the user vs the other
//! side) and is what a future offline re-transcribe / re-summary flow consumes.
//!
//! ## Decoupling from capture + STT (the load-bearing invariant)
//!
//! [`SessionRecorder::feed`] is NON-BLOCKING: it `try_send`s a cloned PCM buffer
//! into a bounded channel and, on overflow, DROPS the chunk and bumps a counter.
//! It never back-pressures the audio path, so a slow disk degrades the recording
//! (a few dropped chunks) but never the real-time transcript. A dedicated std
//! writer thread owns the `hound` WAV writers and finalises the headers when the
//! recorder is dropped (on session stop).
//!
//! ## Crash safety
//!
//! `hound` only writes the real RIFF/`data` chunk sizes on `finalize()`. A crash
//! (or force-kill) leaves a WAV whose header still claims zero samples even
//! though the PCM is on disk. [`repair_unfinalized_in`] runs at the next session
//! start and patches such headers from the actual file length, so a recording
//! interrupted by a crash is still playable.
//!
//! ## Wall-clock timeline (D0.5 — diarization / player-seek alignment)
//!
//! Each chunk carries a `timestamp_ms` = wall-clock ms since its channel's capture
//! start (`audio.rs`). WASAPI loopback delivers NO packets while nothing renders,
//! so a naive append makes the WAV run SHORTER than wall-clock by the total quiet
//! time — and `audio_ms` (wall-clock) then no longer maps to a sample offset (the
//! mapping drifts, unboundedly, on any session with idle gaps). The writer PADS
//! silence per channel ([`plan_pad`]) so the WAV stays a true wall-clock timeline:
//! `sample_offset == audio_ms`. This is what the offline diarizer and the archive
//! player both rely on to line a transcript line up with its audio.

use crate::audio::{AudioChunk, AudioSource};
use anyhow::{Context, Result};
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread::JoinHandle;

/// Output sample rate — every `AudioChunk` is already 16 kHz mono i16
/// ([`crate::audio::TARGET_SAMPLE_RATE`]).
pub const SAMPLE_RATE: u32 = 16_000;

/// Bounded writer queue. ~256 chunks ≈ several seconds of audio; deep enough to
/// ride out a brief disk stall without dropping, shallow enough to bound memory.
const WRITER_QUEUE: usize = 256;

/// Canonical `hound` WAV header length (RIFF + fmt(16) + data) in bytes.
const WAV_HEADER_LEN: u64 = 44;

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

/// Max silence a single gap may pad (D0.5): 10 min of 16 kHz samples. A session
/// left armed for hours with no audio would otherwise write gigabytes of zeros;
/// beyond this the excess is absorbed into `skew` (the WAV then runs earlier than
/// wall-clock for the rest of the session, which the diarization view discloses
/// with its «метки времени неточны» banner). Comfortably covers real meeting
/// pauses (a mute / bathroom break), so the common case stays sample-exact.
const MAX_PAD_SAMPLES: u64 = 10 * 60 * SAMPLE_RATE as u64;

/// Max TOTAL silence a channel may pad across a whole session (D0.5 disk guard):
/// 30 min of 16 kHz samples (~57 MB). `MAX_PAD_SAMPLES` bounds one gap; this bounds
/// the SUM, so a session left armed all day with a sparse channel can't grow the WAV
/// to gigabytes of zeros. A real meeting's cumulative silence is far below this, so
/// it stays sample-exact; past the budget the WAV runs earlier than wall-clock and
/// the diarization view discloses it with the «метки времени неточны» banner.
/// `// ponytail: raise if genuinely long, gap-heavy sessions need exact labels`.
const MAX_TOTAL_PAD_SAMPLES: u64 = 30 * 60 * SAMPLE_RATE as u64;

enum RecMsg {
    /// `(source, pcm, timestamp_ms)` — `timestamp_ms` is wall-clock ms since the
    /// channel's capture start (drives the silence-padding, see [`plan_pad`]).
    Chunk(AudioSource, Vec<i16>, u64, bool),
    Stop,
}

/// A live session recorder. Hold it for the lifetime of a session; drop it
/// (e.g. when the audio tee ends on session stop) to flush + finalise the WAVs.
pub struct SessionRecorder {
    tx: Option<SyncSender<RecMsg>>,
    dropped: Arc<AtomicU64>,
    join: Option<JoinHandle<()>>,
    dir: PathBuf,
}

fn prepare_recording_dir(root: &Path, session_id: &str) -> Result<PathBuf> {
    let id = Path::new(session_id);
    anyhow::ensure!(
        id.file_name() == Some(id.as_os_str()),
        "invalid recording session id"
    );
    crate::paths::storage::create_dir(root, true).context("create recordings root")?;
    let dir = root.join(id);
    crate::paths::storage::create_dir(&dir, true).context("create recording session directory")?;
    Ok(dir)
}

fn create_recording(
    path: &Path,
    spec: hound::WavSpec,
) -> hound::Result<hound::WavWriter<BufWriter<File>>> {
    // A session owns fresh files only. Never truncate a previous recording or follow a link.
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    hound::WavWriter::new(BufWriter::new(options.open(path)?), spec)
}

impl SessionRecorder {
    /// Open a recorder for `session_id` under the per-user recordings root.
    /// First repairs any crash-truncated WAVs from prior sessions, then (after
    /// creating this session's dir) prunes to the newest `keep_sessions` so the
    /// recordings folder can't grow without bound. WAV files are created lazily
    /// on the first sample of each channel, so a mic-only or system-only session
    /// leaves just one file.
    ///
    /// # Errors
    /// Returns Err if the recordings directory can't be created or the writer
    /// thread can't be spawned. Callers treat this as "record disabled this
    /// session" — it must NOT abort the session.
    pub fn start(
        session_id: &str,
        keep_sessions: usize,
        keep_days: u32,
        max_total_mb: u32,
    ) -> Result<Self> {
        let root = recordings_dir()?;
        let session_dir = prepare_recording_dir(&root, session_id)?;
        // Best-effort: a fixup failure must not block opening the recorder. The
        // 30s grace skips a prior session still finalising after a rapid restart.
        if let Err(e) = repair_unfinalized_in(&root, std::time::Duration::from_secs(30)) {
            log::warn!("recorder: WAV repair sweep failed (non-fatal): {e:#}");
        }
        let rec = Self::spawn_writer(session_dir)?;
        // Retention sweeps AFTER the new dir exists, so it's the newest and is
        // always kept. A 30 s grace protects the just-created dir AND any prior
        // session still finalising after a rapid restart. Best-effort — a prune
        // failure must not abort recording. Count-based and age-based bounds
        // (v0.15.0) are independent: whichever is set (non-zero) applies.
        match prune_old_recordings_in(&root, keep_sessions, std::time::Duration::from_secs(30)) {
            Ok(n) if n > 0 => log::info!("recorder: pruned {n} old recording session(s)"),
            Ok(_) => {}
            Err(e) => log::warn!("recorder: retention prune failed (non-fatal): {e:#}"),
        }
        match prune_recordings_older_than_in(&root, keep_days, std::time::Duration::from_secs(30)) {
            Ok(n) if n > 0 => {
                log::info!("recorder: pruned {n} recording(s) older than {keep_days} day(s)")
            }
            Ok(_) => {}
            Err(e) => log::warn!("recorder: age prune failed (non-fatal): {e:#}"),
        }
        // Byte-budget backstop (fs-audit #5): applies even when count/age are 0
        // ("keep all"), so raw audio can never fill the disk. 0 = unlimited.
        match prune_recordings_over_total_in(
            &root,
            max_total_mb,
            std::time::Duration::from_secs(30),
        ) {
            Ok(n) if n > 0 => {
                log::info!("recorder: size-pruned {n} recording(s) to stay under {max_total_mb} MB")
            }
            Ok(_) => {}
            Err(e) => log::warn!("recorder: size prune failed (non-fatal): {e:#}"),
        }
        Ok(rec)
    }

    /// Open a recorder writing into an explicit directory (test seam).
    pub fn start_in(dir: PathBuf) -> Result<Self> {
        crate::paths::storage::create_dir(&dir, false).context("create recordings dir")?;
        Self::spawn_writer(dir)
    }

    fn spawn_writer(dir: PathBuf) -> Result<Self> {
        let (tx, rx) = sync_channel::<RecMsg>(WRITER_QUEUE);
        let dropped = Arc::new(AtomicU64::new(0));
        let dir_for_thread = dir.clone();
        let join = std::thread::Builder::new()
            .name("audio-recorder".into())
            .spawn(move || writer_loop(&rx, &dir_for_thread))
            .context("spawn audio-recorder thread")?;
        log::info!("audio recorder started: {}", dir.display());
        Ok(Self {
            tx: Some(tx),
            dropped,
            join: Some(join),
            dir,
        })
    }

    /// Non-blocking tee. Clones the chunk's PCM and queues it for the writer
    /// thread; on a full queue the chunk is DROPPED and counted (never blocks
    /// the audio path). A `Disconnected` writer (thread gone) is silently
    /// ignored — the session continues without recording.
    pub fn feed(&self, chunk: &AudioChunk) {
        self.feed_with_tts_mask(chunk, false);
    }

    /// Preserve the raw chunk and mark its exact written sample interval as
    /// app read-aloud. The live gate marks direct loopback (`System`) chunks;
    /// microphone speech stays audible even if it overlaps playback. Metadata
    /// contains no recognized or spoken text.
    pub fn feed_with_tts_mask(&self, chunk: &AudioChunk, tts_suppressed: bool) {
        if let Some(tx) = &self.tx {
            match tx.try_send(RecMsg::Chunk(
                chunk.source,
                chunk.pcm_i16.clone(),
                chunk.timestamp_ms,
                tts_suppressed,
            )) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                }
                Err(TrySendError::Disconnected(_)) => {}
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
}

impl Drop for SessionRecorder {
    fn drop(&mut self) {
        // Signal end-of-stream so the writer flushes queued chunks + finalises
        // the WAV headers, then wait for it (headers MUST be valid on disk).
        // try_send (not blocking send): if the queue is momentarily full during a
        // disk stall we don't park this (possibly tokio-worker) thread — dropping
        // `tx` right after disconnects the channel, and the writer finalises on
        // `recv()` returning Err either way (review v0.13.0 minor).
        if let Some(tx) = self.tx.take() {
            let _ = tx.try_send(RecMsg::Stop);
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        let d = self.dropped.load(Ordering::Relaxed);
        if d > 0 {
            log::warn!(
                "audio recorder finalised with {d} chunk(s) dropped under load: {}",
                self.dir.display()
            );
        }
    }
}

/// One output channel's writer state. `failed` is the load-bearing bit: once a
/// channel hits a write error we must NOT re-`create()` it later — `create`
/// truncates the file, which would WIPE all audio already recorded this session
/// (review v0.13.0). A failed channel stays permanently closed.
struct ChannelWriter {
    writer: Option<hound::WavWriter<BufWriter<File>>>,
    failed: bool,
    /// Samples written so far (audio + silence padding) = the WAV's timeline
    /// position, kept ≈ wall-clock via [`plan_pad`] (D0.5).
    written: u64,
    /// Wall-clock samples deliberately NOT padded (gaps over [`MAX_PAD_SAMPLES`] or
    /// the per-session [`MAX_TOTAL_PAD_SAMPLES`] budget). Subtracted from each chunk's
    /// target so the FOLLOWING chunks stay aligned to each other instead of every one
    /// re-padding the same deficit.
    skew: u64,
    /// Total silence padded so far this session (bounded by [`MAX_TOTAL_PAD_SAMPLES`]).
    total_pad: u64,
}

impl ChannelWriter {
    fn new() -> Self {
        Self {
            writer: None,
            failed: false,
            written: 0,
            skew: 0,
            total_pad: 0,
        }
    }

    /// Write one chunk, lazily creating the file on first sample. A create or
    /// write error marks the channel permanently failed (no truncate-and-retry).
    /// D0.5: first pads silence so the WAV stays a wall-clock timeline (see
    /// [`plan_pad`]); `timestamp_ms` is wall-clock ms since capture start.
    fn write_chunk(
        &mut self,
        dir: &Path,
        name: &str,
        spec: hound::WavSpec,
        pcm: &[i16],
        timestamp_ms: u64,
    ) -> Option<(u64, u64)> {
        if self.failed {
            return None; // dead channel — never re-create (would truncate prior audio)
        }
        if self.writer.is_none() {
            match create_recording(&dir.join(name), spec) {
                Ok(w) => self.writer = Some(w),
                Err(e) => {
                    log::warn!("recorder: cannot create {name}: {e}");
                    self.failed = true;
                    return None;
                }
            }
        }
        // Per-session disk guard: cap TOTAL padding; over-budget silence is absorbed
        // into `skew` (like an over-cap gap) so the WAV can't balloon to gigabytes.
        let pad_budget = MAX_TOTAL_PAD_SAMPLES.saturating_sub(self.total_pad);
        let (pad, new_skew) = plan_pad(
            self.written,
            self.skew,
            timestamp_ms,
            pcm.len() as u64,
            pad_budget,
        );
        self.skew = new_skew;
        self.total_pad += pad;
        if let Some(w) = self.writer.as_mut() {
            for _ in 0..pad {
                if w.write_sample(0i16).is_err() {
                    log::warn!("recorder: write error padding {name} — channel closed");
                    self.failed = true;
                    return None;
                }
            }
            self.written += pad;
            let start = self.written;
            for &s in pcm {
                if w.write_sample(s).is_err() {
                    // Mark failed + DROP the writer (so no re-create truncates the
                    // partial file); the samples written so far stay on disk and
                    // are finalised on Stop.
                    log::warn!(
                        "recorder: write error on {name} — channel closed (kept what was written)"
                    );
                    self.failed = true;
                    break;
                }
                self.written += 1;
            }
            return (self.written > start).then_some((start, self.written));
        }
        None
    }

    fn finalize(self, name: &str) {
        if let Some(w) = self.writer {
            if let Err(e) = w.finalize() {
                log::warn!("recorder: finalize {name} failed: {e}");
            }
        }
    }
}

/// Silence-padding plan (D0.5) that keeps a channel's WAV a WALL-CLOCK timeline so
/// `audio_ms` maps straight to a sample offset (offline diarization + archive-player
/// seek). Pure + unit-tested. `timestamp_ms` is the chunk's emit time = wall-clock
/// ms since this channel's capture start ≈ the END of the chunk's audio (`audio.rs`).
///
/// Returns `(pad_samples, new_skew)`: pad silence so `written` reaches the chunk's
/// start offset, but never more than [`MAX_PAD_SAMPLES`] in one gap NOR more than
/// `pad_budget` (the channel's remaining [`MAX_TOTAL_PAD_SAMPLES`] session budget) —
/// an idle-for-hours session must not write gigabytes of zeros. The un-padded excess
/// (over either cap) is absorbed into `skew` and subtracted from every later chunk's
/// target, so the FOLLOWING chunks stay aligned to each other instead of each
/// re-padding the same deficit (which would splice big silences into post-gap speech).
/// A backwards / overlapping timestamp yields 0 — forward-only, the WAV never seeks back.
fn plan_pad(
    written: u64,
    skew: u64,
    timestamp_ms: u64,
    chunk_len: u64,
    pad_budget: u64,
) -> (u64, u64) {
    let target_end =
        (timestamp_ms.saturating_mul(u64::from(SAMPLE_RATE)) / 1000).saturating_sub(skew);
    let target_start = target_end.saturating_sub(chunk_len);
    let gap = target_start.saturating_sub(written);
    let pad = gap.min(MAX_PAD_SAMPLES).min(pad_budget);
    (pad, skew + (gap - pad))
}

/// Writer thread body — drains the queue, lazily opening one WAV per channel,
/// and finalises both on `Stop` or channel disconnect.
fn writer_loop(rx: &Receiver<RecMsg>, dir: &Path) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut mic = ChannelWriter::new();
    let mut sys = ChannelWriter::new();
    let mut mask: Option<BufWriter<File>> = None;
    let mut mask_failed = false;
    while let Ok(msg) = rx.recv() {
        match msg {
            RecMsg::Chunk(source, pcm, timestamp_ms, tts_suppressed) => {
                let (ch, name) = match source {
                    AudioSource::Mic => (&mut mic, "mic.wav"),
                    AudioSource::System => (&mut sys, "system.wav"),
                };
                let written = ch.write_chunk(dir, name, spec, &pcm, timestamp_ms);
                if tts_suppressed && !mask_failed {
                    if let Some((start_sample, end_sample)) = written {
                        let source = match source {
                            AudioSource::Mic => "mic",
                            AudioSource::System => "system",
                        };
                        if mask.is_none() {
                            match crate::paths::open_owner_only_append(&dir.join(TTS_MASK_FILE)) {
                                Ok(file) => mask = Some(BufWriter::new(file)),
                                Err(error) => {
                                    log::warn!("recorder: cannot create TTS mask: {error}");
                                    mask_failed = true;
                                }
                            }
                        }
                        if let Some(file) = mask.as_mut() {
                            if writeln!(
                                file,
                                "{{\"source\":\"{source}\",\"start_sample\":{start_sample},\"end_sample\":{end_sample}}}"
                            )
                            .and_then(|()| file.flush())
                            .is_err()
                            {
                                log::warn!("recorder: TTS mask write failed");
                                mask_failed = true;
                                mask = None;
                            }
                        }
                    }
                }
            }
            RecMsg::Stop => break,
        }
    }
    mic.finalize("mic.wav");
    sys.finalize("system.wav");
    log::debug!("audio-recorder thread exit: {}", dir.display());
}

/// Read the text-free app-TTS mask. A malformed file is rejected as a whole;
/// callers then keep the raw audio unchanged rather than applying a partial mask.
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

fn is_archived_session(root: &Path, id: &std::ffi::OsStr) -> bool {
    root.parent()
        .is_some_and(|data_root| crate::recording_storage::has_archive(data_root, id))
}

// On Windows, DirEntry can report a cached directory timestamp from before
// the WAV files were created. Read the directory itself both times.
fn recording_mtime(path: &Path) -> Option<std::time::SystemTime> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_dir() {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
    }
    meta.modified().ok()
}

// A transfer may have started or completed since the retention scan.
fn lease_for_pruning(
    root: &Path,
    path: &Path,
    scanned: std::time::SystemTime,
) -> Option<crate::recording_storage::RecordingLease> {
    let lease = crate::recording_storage::RecordingLease::acquire(path)?;
    if is_archived_session(root, path.file_name()?) || recording_mtime(path)? != scanned {
        return None;
    }
    Some(lease)
}

/// Keep the newest `keep` session sub-directories of `root` (by directory
/// modified-time), deleting older ones recursively. Returns the number removed.
/// `keep == 0` means "unbounded" (no-op). A directory modified within `min_age`
/// of now is NEVER deleted — it may be a session still recording or one still
/// finalising after a rapid stop→start (an actively-written dir keeps bumping
/// its mtime, so it always looks "recent"); this removes the only real teardown
/// race (review v0.13.0). Best-effort: an undeletable dir is skipped, not fatal.
///
/// # Errors
/// Returns Err only if `root` exists but can't be enumerated.
pub fn prune_old_recordings_in(
    root: &Path,
    keep: usize,
    min_age: std::time::Duration,
) -> Result<usize> {
    if keep == 0 || !root.exists() {
        return Ok(0);
    }
    let now = std::time::SystemTime::now();
    let mut dirs: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(root)
        .with_context(|| format!("read {}", root.display()))?
        .flatten()
        .filter(|e| !is_archived_session(root, &e.file_name()))
        .filter_map(|e| {
            let p = e.path();
            Some((recording_mtime(&p)?, p))
        })
        .collect();
    if dirs.len() <= keep {
        return Ok(0);
    }
    dirs.sort_by_key(|d| std::cmp::Reverse(d.0)); // newest first
    let mut removed = 0usize;
    for (mtime, p) in dirs.into_iter().skip(keep) {
        // Too-recent (or future-dated) dir → possibly still being written; skip.
        if now
            .duration_since(mtime)
            .map(|age| age < min_age)
            .unwrap_or(true)
        {
            continue;
        }
        let Some(_lease) = lease_for_pruning(root, &p, mtime) else {
            continue;
        };
        match std::fs::remove_dir_all(&p) {
            Ok(()) => {
                removed += 1;
                log::info!("recorder: pruned old recording {}", p.display());
            }
            Err(e) => log::warn!("recorder: cannot prune {}: {e}", p.display()),
        }
    }
    Ok(removed)
}

/// v0.15.0 — age-based retention: delete session sub-directories of `root`
/// whose modified-time is older than `max_age_days` days. `max_age_days == 0`
/// means "no age limit" (no-op). The same `min_age` grace as the count-based
/// prune applies (an actively-written dir keeps bumping its mtime, so the
/// current session is double-protected: it is both newest and recent).
/// Best-effort: an undeletable dir is skipped, not fatal.
///
/// # Errors
/// Returns Err only if `root` exists but can't be enumerated.
pub fn prune_recordings_older_than_in(
    root: &Path,
    max_age_days: u32,
    min_age: std::time::Duration,
) -> Result<usize> {
    prune_recordings_older_than_at(root, max_age_days, min_age, std::time::SystemTime::now())
}

/// Test seam for [`prune_recordings_older_than_in`]: `now` is injected so a
/// test can age fresh directories by passing a future clock instead of
/// rewriting filesystem mtimes.
fn prune_recordings_older_than_at(
    root: &Path,
    max_age_days: u32,
    min_age: std::time::Duration,
    now: std::time::SystemTime,
) -> Result<usize> {
    if max_age_days == 0 || !root.exists() {
        return Ok(0);
    }
    let max_age = std::time::Duration::from_secs(u64::from(max_age_days) * 24 * 60 * 60);
    let mut removed = 0usize;
    for e in std::fs::read_dir(root)
        .with_context(|| format!("read {}", root.display()))?
        .flatten()
    {
        let p = e.path();
        if is_archived_session(root, &e.file_name()) {
            continue;
        }
        let Some(mtime) = recording_mtime(&p) else {
            continue;
        };
        // Unknown / future-dated mtime → treat as recent, never delete.
        let Ok(age) = now.duration_since(mtime) else {
            continue;
        };
        if age < min_age || age <= max_age {
            continue;
        }
        let Some(_lease) = lease_for_pruning(root, &p, mtime) else {
            continue;
        };
        match std::fs::remove_dir_all(&p) {
            Ok(()) => {
                removed += 1;
                log::info!("recorder: pruned aged recording {}", p.display());
            }
            Err(e) => log::warn!("recorder: cannot prune {}: {e}", p.display()),
        }
    }
    Ok(removed)
}

/// fs-audit #5 — total-size retention: after the count/age prunes, delete the
/// OLDEST `recordings\<id>\` dirs (by mtime) until the recordings tree is under
/// `max_total_mb`. This is the byte-budget backstop the journal already has
/// (`journal_max_total_mb`) but raw audio lacked — so even the "all (no limit)"
/// count/age choice can't fill the disk. `max_total_mb == 0` means unbounded
/// (no-op). The same `min_age` grace as the other prunes protects the
/// just-created / still-finalising current dir. Best-effort: an undeletable dir
/// is skipped, not fatal.
///
/// # Errors
/// Returns Err only if `root` exists but can't be enumerated.
pub fn prune_recordings_over_total_in(
    root: &Path,
    max_total_mb: u32,
    min_age: std::time::Duration,
) -> Result<usize> {
    if max_total_mb == 0 || !root.exists() {
        return Ok(0);
    }
    let budget = u64::from(max_total_mb) * 1024 * 1024;
    let now = std::time::SystemTime::now();
    let mut dirs: Vec<(std::time::SystemTime, u64, PathBuf)> = std::fs::read_dir(root)
        .with_context(|| format!("read {}", root.display()))?
        .flatten()
        .filter(|e| !is_archived_session(root, &e.file_name()))
        .filter_map(|e| {
            let p = e.path();
            let mtime = recording_mtime(&p)?;
            Some((mtime, dir_size_bytes(&p), p))
        })
        .collect();
    let total: u64 = dirs.iter().map(|d| d.1).sum();
    if total <= budget {
        return Ok(0);
    }
    dirs.sort_by_key(|d| d.0); // oldest first — delete oldest until under budget
    let mut freed = 0u64;
    let mut removed = 0usize;
    for (mtime, size, p) in dirs {
        if total.saturating_sub(freed) <= budget {
            break;
        }
        // Too-recent / future-dated dir → may still be recording; skip.
        if now
            .duration_since(mtime)
            .map(|age| age < min_age)
            .unwrap_or(true)
        {
            continue;
        }
        let Some(_lease) = lease_for_pruning(root, &p, mtime) else {
            continue;
        };
        match std::fs::remove_dir_all(&p) {
            Ok(()) => {
                removed += 1;
                freed += size;
                log::info!("recorder: size-pruned recording {}", p.display());
            }
            Err(e) => log::warn!("recorder: cannot size-prune {}: {e}", p.display()),
        }
    }
    Ok(removed)
}

/// Shallow sum of file sizes directly under `dir` (recordings dirs hold only the
/// flat `mic.wav` / `system.wav`, no nesting). Unreadable entries count as 0.
fn dir_size_bytes(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter_map(|e| e.metadata().ok())
        .filter(std::fs::Metadata::is_file)
        .map(|m| m.len())
        .sum()
}

/// Sweep `root/*/*.wav` and patch any header whose stored `data` size doesn't
/// match the file length (a crash-truncated, never-finalised recording),
/// rewriting the RIFF + `data` chunk sizes from the actual file size so the WAV
/// becomes playable. Returns the number of files repaired. A file modified within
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
    let sessions = std::fs::read_dir(root).with_context(|| format!("read {}", root.display()))?;
    for session in sessions.flatten() {
        let sdir = session.path();
        if !sdir.is_dir() {
            continue;
        }
        let Ok(files) = std::fs::read_dir(&sdir) else {
            continue;
        };
        for f in files.flatten() {
            let p = f.path();
            if p.extension().and_then(|e| e.to_str()) != Some("wav") {
                continue;
            }
            // Skip too-recent files (a still-writing prior session keeps bumping
            // mtime, so it always looks recent → never touched while live).
            let recent = f
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .map(|mt| {
                    now.duration_since(mt)
                        .map(|age| age < min_age)
                        .unwrap_or(true)
                })
                .unwrap_or(false);
            if recent {
                continue;
            }
            match repair_wav_header(&p) {
                Ok(true) => {
                    repaired += 1;
                    log::info!("recorder: repaired crash-truncated WAV {}", p.display());
                }
                Ok(false) => {}
                Err(e) => log::warn!("recorder: cannot inspect {}: {e}", p.display()),
            }
        }
    }
    Ok(repaired)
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
    let canonical = &head[0..4] == b"RIFF"
        && &head[8..12] == b"WAVE"
        && &head[12..16] == b"fmt "
        && u32::from_le_bytes([head[16], head[17], head[18], head[19]]) == 16
        && &head[36..40] == b"data";
    if !canonical {
        return Ok(false);
    }
    let data_bytes_actual = ((len - WAV_HEADER_LEN) & !1) as u32; // round to whole i16
                                                                  // RIFF size = everything after the first 8 bytes = data + the 36-byte
                                                                  // fmt/header remainder. Derive from the ROUNDED data size so the two agree
                                                                  // for an odd-length crash-truncated file (review v0.13.0 minor).
    let riff_size_actual = data_bytes_actual + 36;
    // Read currently-stored data-chunk size (offset 40, u32 LE).
    file.seek(SeekFrom::Start(40)).context("seek data size")?;
    let mut cur = [0u8; 4];
    file.read_exact(&mut cur).context("read data size")?;
    if u32::from_le_bytes(cur) == data_bytes_actual {
        return Ok(false); // already correct (finalised normally)
    }
    file.seek(SeekFrom::Start(4)).context("seek riff size")?;
    file.write_all(&riff_size_actual.to_le_bytes())
        .context("write riff size")?;
    file.seek(SeekFrom::Start(40)).context("seek data size 2")?;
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
        AudioChunk {
            source,
            pcm_i16: samples.to_vec(),
            timestamp_ms: 0,
        }
    }

    fn chunk_ts(source: AudioSource, samples: &[i16], timestamp_ms: u64) -> AudioChunk {
        AudioChunk {
            source,
            pcm_i16: samples.to_vec(),
            timestamp_ms,
        }
    }

    // ── D0.5 wall-clock silence padding ──

    /// `plan_pad` with an unlimited per-session budget — these cases pin the
    /// per-gap cap + skew math, not the session-total guard (its own test below).
    fn pp(written: u64, skew: u64, timestamp_ms: u64, chunk_len: u64) -> (u64, u64) {
        plan_pad(written, skew, timestamp_ms, chunk_len, u64::MAX)
    }

    #[test]
    fn plan_pad_no_gap_when_wav_tracks_wall_clock() {
        // A 200 ms (3200-sample) chunk emitted at t=200 ms: target_end 3200,
        // start 0, written 0 → no pad. A contiguous chunk at t=400 ms, written
        // 3200 → still no pad. The steady-state case pads nothing.
        assert_eq!(pp(0, 0, 200, 3200), (0, 0));
        assert_eq!(pp(3200, 0, 400, 3200), (0, 0));
    }

    #[test]
    fn plan_pad_fills_a_silence_gap() {
        // 3200 samples (200 ms) written; next 200 ms chunk arrives at t=1200 ms
        // after an 800 ms loopback-quiet gap. target_start 16000, gap 12800
        // silence samples, no skew.
        assert_eq!(pp(3200, 0, 1200, 3200), (12800, 0));
    }

    #[test]
    fn plan_pad_zero_timestamp_appends() {
        // ts=0 (unit tests / a degenerate first chunk) → target 0 → never pads,
        // pure append. Pins the behavior the other recorder tests rely on.
        assert_eq!(pp(0, 0, 0, 4), (0, 0));
        assert_eq!(pp(1000, 0, 0, 4), (0, 0));
    }

    #[test]
    fn plan_pad_forward_only_on_backwards_timestamp() {
        // A timestamp that would place the chunk BEFORE the current WAV position
        // (jitter / overlap) pads 0 — the WAV never seeks back.
        assert_eq!(pp(100_000, 0, 1000, 3200), (0, 0));
    }

    #[test]
    fn plan_pad_caps_gap_and_absorbs_excess_into_skew() {
        // A gap larger than MAX_PAD_SAMPLES pads only the cap; the excess becomes
        // skew so the NEXT chunk doesn't re-pad the same deficit (which would
        // splice minutes of silence into post-gap speech).
        let big_ts = 3_600_000; // 1 h → target_end 57_600_000 samples
        let (pad, skew) = pp(0, 0, big_ts, 3200);
        assert_eq!(pad, MAX_PAD_SAMPLES);
        assert_eq!(skew, (57_600_000 - 3200) - MAX_PAD_SAMPLES);
        // A contiguous follow-up 200 ms later: with skew applied its target lands
        // exactly at `written`, so it pads 0 (aligned to the previous chunk).
        let written = MAX_PAD_SAMPLES + 3200;
        let (pad2, skew2) = pp(written, skew, big_ts + 200, 3200);
        assert_eq!(
            pad2, 0,
            "post-cap chunk aligns to the previous one, no re-pad"
        );
        assert_eq!(skew2, skew, "skew unchanged when no further over-cap gap");
    }

    #[test]
    fn plan_pad_session_pad_budget_caps_total() {
        // Disk guard: with only 1000 samples of session budget left, a 12800-sample
        // gap pads just 1000 and absorbs the remaining 11800 into skew.
        assert_eq!(plan_pad(3200, 0, 1200, 3200, 1000), (1000, 11800));
        // Budget exhausted → no padding at all; the whole gap becomes skew.
        assert_eq!(plan_pad(3200, 0, 1200, 3200, 0), (0, 12800));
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
        symlink(&target, dir.join("system.wav")).unwrap();
        {
            let recorder = SessionRecorder::start_in(dir.clone()).unwrap();
            recorder.feed(&chunk(AudioSource::Mic, &[1, 2]));
            recorder.feed(&chunk(AudioSource::System, &[1, 2]));
        }
        assert_eq!(mode(&dir.join("mic.wav")), 0o600);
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
    fn feed_pads_silence_so_the_wav_is_a_wall_clock_timeline() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sess_pad");
        {
            let rec = SessionRecorder::start_in(dir.clone()).unwrap();
            // 200 ms tone at t=200, then (after an 800 ms quiet gap) 200 ms tone at
            // t=1200. The WAV must span wall-clock 1200 ms = 19200 samples:
            // tone | silence | tone.
            rec.feed(&chunk_ts(AudioSource::System, &vec![50i16; 3200], 200));
            rec.feed(&chunk_ts(AudioSource::System, &vec![70i16; 3200], 1200));
        }
        let samples: Vec<i16> = hound::WavReader::open(dir.join("system.wav"))
            .expect("sys readable")
            .into_samples::<i16>()
            .map(|s| s.unwrap())
            .collect();
        assert_eq!(samples.len(), 19200, "WAV spans wall-clock 1200 ms");
        assert_eq!(samples[0], 50, "first tone present");
        assert_eq!(samples[3199], 50);
        assert_eq!(samples[3200], 0, "gap padded with silence");
        assert_eq!(samples[15999], 0);
        assert_eq!(samples[16000], 70, "second tone at its wall-clock offset");
        assert_eq!(samples[19199], 70);
    }

    #[test]
    fn feed_pads_each_channel_on_its_own_wall_clock() {
        // Mic + system have INDEPENDENT capture clocks (separate WASAPI threads),
        // so each WAV is padded on its own timeline. Different gaps → each spans its
        // own last-chunk wall-clock. The diarizer reads system.wav against system
        // audio_ms, so this per-channel independence is what it relies on.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sess_two");
        {
            let rec = SessionRecorder::start_in(dir.clone()).unwrap();
            // System: 200 ms at t=200, then 200 ms at t=1200 → 1200 ms = 19200.
            rec.feed(&chunk_ts(AudioSource::System, &vec![70i16; 3200], 200));
            rec.feed(&chunk_ts(AudioSource::System, &vec![70i16; 3200], 1200));
            // Mic: 200 ms at t=200, then 200 ms at t=700 → 700 ms = 11200.
            rec.feed(&chunk_ts(AudioSource::Mic, &vec![50i16; 3200], 200));
            rec.feed(&chunk_ts(AudioSource::Mic, &vec![50i16; 3200], 700));
        }
        let len = |name: &str| {
            hound::WavReader::open(dir.join(name))
                .unwrap()
                .into_samples::<i16>()
                .count()
        };
        assert_eq!(len("system.wav"), 19200, "system on its own 1200 ms clock");
        assert_eq!(len("mic.wav"), 11200, "mic on its own 700 ms clock");
    }

    #[test]
    fn size_cap_prunes_oldest_until_under_budget() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        // 6 session dirs × 256 KB = 1.5 MB total (creation order = mtime order).
        for i in 0..6 {
            let d = root.join(format!("2026-06-1{i}_00-00-00_aaaa{i}"));
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("mic.wav"), vec![0u8; 256 * 1024]).unwrap();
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
            .map(|e| dir_size_bytes(&e.path()))
            .sum();
        assert!(
            remaining <= 1024 * 1024,
            "remaining {remaining} bytes must be <= 1 MB budget"
        );
        assert_eq!(std::fs::read_dir(root).unwrap().count(), 4);
    }

    #[test]
    fn records_two_channels_to_separate_finalised_wavs() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sess1");
        {
            let rec = SessionRecorder::start_in(dir.clone()).unwrap();
            rec.feed(&chunk(AudioSource::Mic, &[100, -100, 200, -200]));
            rec.feed(&chunk(AudioSource::System, &[1, 2, 3]));
            rec.feed(&chunk(AudioSource::Mic, &[300, -300]));
            // drop → Stop + join → headers finalised
        }
        // mic.wav has 6 samples, system.wav has 3 — both valid + readable.
        let mic = hound::WavReader::open(dir.join("mic.wav")).expect("mic readable");
        assert_eq!(mic.spec().sample_rate, SAMPLE_RATE);
        assert_eq!(mic.spec().channels, 1);
        let mic_samples: Vec<i16> = mic.into_samples::<i16>().map(|s| s.unwrap()).collect();
        assert_eq!(mic_samples, vec![100, -100, 200, -200, 300, -300]);

        let sys = hound::WavReader::open(dir.join("system.wav")).expect("sys readable");
        let sys_samples: Vec<i16> = sys.into_samples::<i16>().map(|s| s.unwrap()).collect();
        assert_eq!(sys_samples, vec![1, 2, 3]);
    }

    #[test]
    fn failed_channel_never_retries_create_so_it_cannot_truncate() {
        // The load-bearing invariant behind the v0.13.0 write-error fix: once a
        // channel fails, it must NOT re-`create()` (which truncates + wipes the
        // audio already written). Force a create failure (parent dir absent) and
        // verify the channel latches failed + short-circuits the next chunk.
        let tmp = tempfile::tempdir().unwrap();
        let bad_dir = tmp.path().join("missing_parent");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: SAMPLE_RATE,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut ch = ChannelWriter::new();
        ch.write_chunk(&bad_dir, "system.wav", spec, &[1, 2, 3], 0);
        assert!(ch.failed, "a create failure latches the channel failed");
        assert!(ch.writer.is_none());
        // Second chunk must short-circuit on `failed` (no second create attempt).
        ch.write_chunk(&bad_dir, "system.wav", spec, &[4, 5, 6], 0);
        assert!(ch.failed);
        assert!(!bad_dir.exists(), "a failed channel creates nothing");
    }

    #[test]
    fn channel_with_no_audio_creates_no_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("mic_only");
        {
            let rec = SessionRecorder::start_in(dir.clone()).unwrap();
            rec.feed(&chunk(AudioSource::Mic, &[1, 2, 3]));
        }
        assert!(dir.join("mic.wav").exists());
        assert!(
            !dir.join("system.wav").exists(),
            "no system audio → no file"
        );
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
        {
            let spec = hound::WavSpec {
                channels: 1,
                sample_rate: SAMPLE_RATE,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut w = hound::WavWriter::create(&wav, spec).unwrap();
            for i in 0..1000i16 {
                w.write_sample(i).unwrap();
            }
            w.finalize().unwrap();
        }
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
            let spec = hound::WavSpec {
                channels: 1,
                sample_rate: SAMPLE_RATE,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut w = hound::WavWriter::create(&canon, spec).unwrap();
            for i in 0..100i16 {
                w.write_sample(i).unwrap();
            }
            w.finalize().unwrap();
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
    fn repair_leaves_foreign_non_canonical_wav_untouched() {
        // A FOREIGN WAV (fmt size 18, not the canonical 16) dropped into a session
        // dir must NEVER be patched — repair must leave it byte-identical even with
        // no grace, so we can't corrupt another program's file.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let sdir = root.join("s");
        std::fs::create_dir_all(&sdir).unwrap();
        let foreign = sdir.join("foreign.wav");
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
        std::fs::write(sdir.join("notes.txt"), b"hello").unwrap();
        assert_eq!(repair_unfinalized_in(tmp.path(), z).unwrap(), 0);
    }

    // ── prune_recordings_older_than_* — v0.15.0 age-based retention ──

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
    fn tts_mask_records_written_offsets_without_modifying_raw_wav() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("session");
        let recorder = SessionRecorder::start_in(dir.clone()).unwrap();
        let raw = vec![7i16; 320];
        recorder.feed_with_tts_mask(&chunk_ts(AudioSource::System, &raw, 20), true);
        drop(recorder);

        let saved: Vec<i16> = hound::WavReader::open(dir.join("system.wav"))
            .unwrap()
            .into_samples::<i16>()
            .map(Result::unwrap)
            .collect();
        assert_eq!(saved, raw, "mask metadata must not alter raw recording");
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
        let first = vec![3i16; 320];
        let masked = vec![7i16; 320];
        recorder.feed(&chunk_ts(AudioSource::System, &first, 20));
        recorder.feed_with_tts_mask(&chunk_ts(AudioSource::System, &masked, 60), true);
        drop(recorder);

        let saved: Vec<i16> = hound::WavReader::open(dir.join("system.wav"))
            .unwrap()
            .into_samples::<i16>()
            .map(Result::unwrap)
            .collect();
        assert_eq!(&saved[..320], first.as_slice());
        assert!(saved[320..640].iter().all(|sample| *sample == 0));
        assert_eq!(&saved[640..], masked.as_slice());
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

    #[cfg(unix)]
    #[test]
    fn tts_mask_repairs_existing_mode_before_appending_without_truncation() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join(TTS_MASK_FILE);
        let previous = b"{\"source\":\"mic\",\"start_sample\":0,\"end_sample\":320}\n";
        std::fs::write(&path, previous).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        let recorder = SessionRecorder::start_in(tmp.path().to_owned()).unwrap();
        recorder.feed_with_tts_mask(&chunk_ts(AudioSource::System, &[7; 320], 20), true);
        drop(recorder);

        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(std::fs::read(&path).unwrap().starts_with(previous));
        let spans = load_tts_mask_in(tmp.path()).unwrap();
        assert_eq!(spans.len(), 2);
        assert_eq!(
            spans[1],
            TtsMaskSpan {
                source: AudioSource::System,
                start_sample: 0,
                end_sample: 320,
            }
        );
    }

    #[test]
    fn retention_rechecks_busy_changed_and_archived_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("recordings");
        let dir = root.join("old");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mic.wav"), b"fixture").unwrap();
        let scanned = recording_mtime(&dir).unwrap();
        let busy = crate::recording_storage::RecordingLease::acquire(&dir).unwrap();
        assert!(lease_for_pruning(&root, &dir, scanned).is_none());
        drop(busy);
        let before_write = scanned - std::time::Duration::from_secs(1);
        assert!(lease_for_pruning(&root, &dir, before_write).is_none());
        assert!(lease_for_pruning(&root, &dir, scanned).is_some());
        let archive = tmp.path().join("archived-recordings/old");
        std::fs::create_dir_all(&archive).unwrap();
        std::fs::write(archive.join("mic.flac"), b"fixture").unwrap();
        assert!(lease_for_pruning(&root, &dir, scanned).is_none());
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
