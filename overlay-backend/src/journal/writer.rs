use super::retention::{prune_except, KEEP_LAST_SESSIONS, MAX_TOTAL_BYTES};
use super::time::{chrono_like_stamp, now_unix_ms};
use super::types::{JournalEvent, SessionCounters};
use anyhow::{Context, Result};
use parking_lot::Mutex;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc;

pub fn sessions_dir() -> Result<PathBuf> {
    let root = crate::paths::data_root().context("no config dir")?;
    Ok(root.join("sessions"))
}

/// Preserve the sortable name and its six-digit suffix on clock collisions.
/// A transcript can age out before the corresponding audio.
fn create_journal(dir: &Path, stamp: &str, seed: u32) -> std::io::Result<(PathBuf, std::fs::File)> {
    for offset in 0..=0xFF_FFFF {
        let suffix = seed.wrapping_add(offset) & 0xFF_FFFF;
        let id = format!("{stamp}_{suffix:06x}");
        if dir.parent().is_some_and(|root| {
            root.join("recordings").join(&id).exists()
                || root.join("archived-recordings").join(&id).exists()
        }) {
            continue;
        }
        let path = dir.join(format!("{id}.jsonl"));
        match crate::paths::create_private(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists))
}

#[derive(Clone, Default)]
pub struct Journal {
    pub(crate) path: Option<Arc<PathBuf>>,
    pub(crate) counters: Option<Arc<Mutex<SessionCounters>>>,
    pub(crate) writer: Option<Arc<Mutex<WriterState>>>,
}

pub(crate) enum WriterCmd {
    Line(String),
    Shutdown(std::sync::mpsc::Sender<Result<(), String>>),
}

pub(crate) struct WriterState {
    pub(crate) tx: Option<mpsc::UnboundedSender<WriterCmd>>,
    pub(crate) join: Option<std::thread::JoinHandle<()>>,
    pub(crate) shutdown: Option<ShutdownState>,
}

#[derive(Clone)]
pub(crate) enum ShutdownState {
    InProgress,
    Done(Result<(), String>),
}

impl Journal {
    #[cfg(test)]
    pub(crate) fn counting_for_test() -> Self {
        Self {
            path: None,
            counters: Some(Arc::new(Mutex::new(SessionCounters::default()))),
            writer: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn capturing_for_test() -> (Self, mpsc::UnboundedReceiver<WriterCmd>) {
        let (tx, rx) = mpsc::unbounded_channel::<WriterCmd>();
        let journal = Self {
            path: None,
            counters: Some(Arc::new(Mutex::new(SessionCounters::default()))),
            writer: Some(Arc::new(Mutex::new(WriterState {
                tx: Some(tx),
                join: None,
                shutdown: None,
            }))),
        };
        (journal, rx)
    }

    pub fn open_new_session() -> Result<Self> {
        Self::open_new_session_with_limits(KEEP_LAST_SESSIONS, MAX_TOTAL_BYTES)
    }

    pub fn open_new_session_with_limits(keep_sessions: usize, max_bytes: u64) -> Result<Self> {
        let dir = sessions_dir()?;
        Self::open_in(&dir, keep_sessions, max_bytes)
    }

    /// `open_new_session_with_limits` with the sessions directory as a parameter (test seam).
    pub(crate) fn open_in(dir: &Path, keep_sessions: usize, max_bytes: u64) -> Result<Self> {
        crate::paths::ensure_private_dir(dir).context("create sessions dir")?;
        let (path, file) = create_journal(dir, &chrono_like_stamp(), now_unix_ms() as u32)
            .context("create journal file")?;
        log::info!("journal opened");

        let keep = if keep_sessions == 0 {
            usize::MAX
        } else {
            keep_sessions - 1
        };
        match prune_except(dir, keep, max_bytes, Some(&path)) {
            Ok(n) if n > 0 => log::info!("journal pruned {n} old session(s)"),
            Ok(_) => {}
            Err(e) => log::warn!("journal prune failed (non-fatal): {e:#}"),
        }

        let (tx, rx) = mpsc::unbounded_channel::<WriterCmd>();
        let join = spawn_writer(rx, file).context("spawn journal writer thread")?;

        let counters = Arc::new(Mutex::new(SessionCounters {
            start_unix_ms: now_unix_ms(),
            ..Default::default()
        }));

        Ok(Self {
            path: Some(Arc::new(path)),
            counters: Some(counters),
            writer: Some(Arc::new(Mutex::new(WriterState {
                tx: Some(tx),
                join: Some(join),
                shutdown: None,
            }))),
        })
    }

    pub fn write(&self, event: &JournalEvent<'_>) {
        if let Some(c) = &self.counters {
            bump_counters(&mut c.lock(), event);
        }
        let Some(writer) = &self.writer else { return };
        let line = match serde_json::to_string(event) {
            Ok(line) => line,
            Err(e) => {
                log::warn!("journal serialize failed: {e}");
                return;
            }
        };
        let state = writer.lock();
        if let Some(tx) = &state.tx {
            let _ = tx.send(WriterCmd::Line(line));
        }
    }

    pub fn snapshot_counters(&self) -> Option<SessionCounters> {
        self.counters.as_ref().map(|c| c.lock().clone())
    }

    pub fn current_path(&self) -> Option<PathBuf> {
        self.path.as_ref().map(|p| (**p).clone())
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref().map(PathBuf::as_path)
    }

    pub fn session_id(&self) -> Option<String> {
        self.path
            .as_ref()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .map(str::to_string)
    }

    pub fn close(&self) {
        let _ = self.shutdown(std::time::Duration::from_secs(2));
    }

    pub fn shutdown(&self, timeout: std::time::Duration) -> Result<()> {
        let Some(writer) = &self.writer else {
            return Ok(());
        };

        let (tx, join) = {
            let mut state = writer.lock();
            match &state.shutdown {
                Some(ShutdownState::Done(result)) => {
                    return result.clone().map_err(anyhow::Error::msg);
                }
                Some(ShutdownState::InProgress) => {
                    return Err(anyhow::anyhow!("journal shutdown already in progress"));
                }
                None => {}
            }
            state.shutdown = Some(ShutdownState::InProgress);
            (state.tx.take(), state.join.take())
        };

        let (ack_tx, ack_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let (mut outcome, safe_to_join): (Result<(), String>, bool) = match tx {
            Some(tx) => match tx.send(WriterCmd::Shutdown(ack_tx)) {
                Ok(()) => match ack_rx.recv_timeout(timeout) {
                    Ok(ack) => (ack, true),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => (
                        Err(format!(
                            "journal shutdown timed out after {timeout:?}; queued entries may not be durable"
                        )),
                        false,
                    ),
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => (
                        Err("journal writer exited without acknowledging shutdown".to_string()),
                        true,
                    ),
                },
                Err(_) => (
                    Err("journal writer channel closed before shutdown".to_string()),
                    true,
                ),
            },
            None => (
                Err("journal writer sender missing before shutdown".to_string()),
                false,
            ),
        };

        if safe_to_join {
            outcome = if let Some(join) = join {
                match join.join() {
                    Ok(()) => outcome,
                    Err(_) => Err("journal writer thread panicked".to_string()),
                }
            } else {
                Err("journal writer join handle missing".to_string())
            };
        }

        writer.lock().shutdown = Some(ShutdownState::Done(outcome.clone()));
        outcome.map_err(anyhow::Error::msg)
    }
}

pub(crate) fn note_write_error(first_error: &mut Option<String>, e: std::io::Error) {
    log::warn!("journal write failed (continuing): {e}");
    if first_error.is_none() {
        *first_error = Some(e.to_string());
    }
}

pub(crate) fn finish_writer(
    file: &mut BufWriter<std::fs::File>,
    first_error: Option<String>,
    ack: std::sync::mpsc::Sender<Result<(), String>>,
) {
    let flush_result = file
        .flush()
        .map_err(|e| format!("journal final flush failed: {e}"));
    let outcome = match first_error {
        Some(e) => Err(format!("earlier journal write failed: {e}")),
        None => flush_result,
    };
    let _ = ack.send(outcome);
    log::debug!("journal writer thread exit (shutdown)");
}

pub(crate) fn spawn_writer(
    mut rx: mpsc::UnboundedReceiver<WriterCmd>,
    file: std::fs::File,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("journal-writer".into())
        .spawn(move || {
            let mut file = BufWriter::new(file);
            let mut first_error: Option<String> = None;

            loop {
                match rx.blocking_recv() {
                    Some(WriterCmd::Line(line)) => {
                        if let Err(e) = writeln!(file, "{line}") {
                            note_write_error(&mut first_error, e);
                        }
                        loop {
                            match rx.try_recv() {
                                Ok(WriterCmd::Line(line)) => {
                                    if let Err(e) = writeln!(file, "{line}") {
                                        note_write_error(&mut first_error, e);
                                    }
                                }
                                Ok(WriterCmd::Shutdown(ack)) => {
                                    finish_writer(&mut file, first_error, ack);
                                    return;
                                }
                                Err(_) => break,
                            }
                        }
                        if let Err(e) = file.flush() {
                            note_write_error(&mut first_error, e);
                        }
                    }
                    Some(WriterCmd::Shutdown(ack)) => {
                        finish_writer(&mut file, first_error, ack);
                        return;
                    }
                    None => {
                        let _ = file.flush();
                        log::debug!("journal writer thread exit (channel closed)");
                        return;
                    }
                }
            }
        })
}

pub(crate) fn bump_counters(c: &mut SessionCounters, event: &JournalEvent<'_>) {
    match event {
        JournalEvent::TranscriptLine { source, .. } => {
            if *source == "mic" {
                c.transcript_mic = c.transcript_mic.saturating_add(1);
            } else if *source == "system" {
                c.transcript_system = c.transcript_system.saturating_add(1);
            }
        }
        JournalEvent::DetectorDecision { triggered, .. } => {
            if *triggered {
                c.detector_triggered = c.detector_triggered.saturating_add(1);
            } else {
                c.detector_skipped = c.detector_skipped.saturating_add(1);
            }
        }
        JournalEvent::AiRequest { .. } => {
            c.ai_requests_total = c.ai_requests_total.saturating_add(1);
        }
        JournalEvent::AiResponse {
            cost_microcents, ..
        } => {
            c.ai_responses_ok = c.ai_responses_ok.saturating_add(1);
            c.total_cost_microcents = c.total_cost_microcents.saturating_add(*cost_microcents);
        }
        JournalEvent::TileSpawn { .. } => {
            c.tiles_spawned = c.tiles_spawned.saturating_add(1);
        }
        JournalEvent::RateLimited { .. } => {
            c.rate_limited = c.rate_limited.saturating_add(1);
        }
        JournalEvent::Error { .. } => {
            c.ai_errors = c.ai_errors.saturating_add(1);
        }
        JournalEvent::SessionStart { .. }
        | JournalEvent::SessionStop { .. }
        | JournalEvent::SessionSummary { .. } => {}
    }
}

#[test]
fn same_timestamp_preserves_transcripts_and_detached_audio() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let logs = temp.path().join("sessions");
    std::fs::create_dir(&logs)?;
    std::fs::create_dir_all(temp.path().join("recordings/test_000000"))?;
    std::fs::create_dir_all(temp.path().join("archived-recordings/test_000001"))?;
    let (first, mut file) = create_journal(&logs, "test", 0xFF_FFFF)?;
    file.write_all(b"first")?;
    drop(file);
    let (second, _) = create_journal(&logs, "test", 0xFF_FFFF)?;
    assert_eq!(second, logs.join("test_000002.jsonl"));
    assert_eq!(std::fs::read(first)?, b"first");
    Ok(())
}
