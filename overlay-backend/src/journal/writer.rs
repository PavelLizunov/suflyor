use super::retention::{prune_except, KEEP_LAST_SESSIONS, MAX_TOTAL_BYTES};
use super::time::{chrono_like_stamp, now_unix_ms};
use super::types::{JournalEvent, SessionCounters};
use anyhow::{Context, Result};
use parking_lot::{Condvar, Mutex};
use std::collections::VecDeque;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
#[cfg(test)]
use tokio::sync::mpsc;
use tokio::sync::Notify;

/// Maximum queued events held in memory before backpressure/rejection kicks in.
pub const JOURNAL_MAX_QUEUE_EVENTS: usize = 1024;
/// Maximum queued serialized bytes held in memory (8 MiB).
pub const JOURNAL_MAX_QUEUE_BYTES: usize = 8 * 1024 * 1024;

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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JournalStatus {
    pub queued_events: usize,
    pub queued_bytes: usize,
    pub unsaved_events: u64,
    pub unsaved_bytes: u64,
    pub last_error: Option<String>,
}

impl JournalStatus {
    #[must_use]
    pub fn has_unsaved(&self) -> bool {
        self.unsaved_events > 0 || self.last_error.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JournalWriteError {
    Serialize(String),
    Closed,
    QueueFull {
        queued_events: usize,
        queued_bytes: usize,
        unsaved_events: u64,
    },
    EventTooLarge {
        event_bytes: usize,
        max_bytes: usize,
    },
}

impl std::fmt::Display for JournalWriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Serialize(e) => write!(f, "journal serialize failed: {e}"),
            Self::Closed => write!(f, "journal writer is closed"),
            Self::QueueFull {
                queued_events,
                queued_bytes,
                unsaved_events,
            } => write!(
                f,
                "journal queue full ({queued_events} events, {queued_bytes} bytes queued; {unsaved_events} unsaved)"
            ),
            Self::EventTooLarge {
                event_bytes,
                max_bytes,
            } => write!(
                f,
                "journal event too large ({event_bytes} bytes > max {max_bytes} bytes)"
            ),
        }
    }
}

impl std::error::Error for JournalWriteError {}

#[derive(Clone, Copy, Default)]
pub(crate) struct CounterBump {
    transcript_mic: bool,
    transcript_system: bool,
    detector_triggered: bool,
    detector_skipped: bool,
    ai_request: bool,
    ai_response_ok: bool,
    cost_microcents: u64,
    tile_spawn: bool,
    rate_limited: bool,
    ai_error: bool,
}

impl CounterBump {
    fn from_event(event: &JournalEvent<'_>) -> Self {
        let mut b = Self::default();
        match event {
            JournalEvent::TranscriptLine { source, .. } => {
                if *source == "mic" {
                    b.transcript_mic = true;
                } else if *source == "system" {
                    b.transcript_system = true;
                }
            }
            JournalEvent::DetectorDecision { triggered, .. } => {
                if *triggered {
                    b.detector_triggered = true;
                } else {
                    b.detector_skipped = true;
                }
            }
            JournalEvent::AiRequest { .. } => b.ai_request = true,
            JournalEvent::AiResponse {
                cost_microcents, ..
            } => {
                b.ai_response_ok = true;
                b.cost_microcents = *cost_microcents;
            }
            JournalEvent::TileSpawn { .. } => b.tile_spawn = true,
            JournalEvent::RateLimited { .. } => b.rate_limited = true,
            JournalEvent::Error { .. } => b.ai_error = true,
            JournalEvent::SessionStart { .. }
            | JournalEvent::SessionStop { .. }
            | JournalEvent::SessionSummary { .. } => {}
        }
        b
    }

    fn apply_to(self, c: &mut SessionCounters) {
        if self.transcript_mic {
            c.transcript_mic = c.transcript_mic.saturating_add(1);
        }
        if self.transcript_system {
            c.transcript_system = c.transcript_system.saturating_add(1);
        }
        if self.detector_triggered {
            c.detector_triggered = c.detector_triggered.saturating_add(1);
        }
        if self.detector_skipped {
            c.detector_skipped = c.detector_skipped.saturating_add(1);
        }
        if self.ai_request {
            c.ai_requests_total = c.ai_requests_total.saturating_add(1);
        }
        if self.ai_response_ok {
            c.ai_responses_ok = c.ai_responses_ok.saturating_add(1);
            c.total_cost_microcents = c.total_cost_microcents.saturating_add(self.cost_microcents);
        }
        if self.tile_spawn {
            c.tiles_spawned = c.tiles_spawned.saturating_add(1);
        }
        if self.rate_limited {
            c.rate_limited = c.rate_limited.saturating_add(1);
        }
        if self.ai_error {
            c.ai_errors = c.ai_errors.saturating_add(1);
        }
    }
}

pub(crate) struct QueuedLine {
    pub(crate) text: String,
    pub(crate) bytes: usize,
    pub(crate) bump: CounterBump,
}

pub(crate) struct QueueInner {
    pub(crate) lines: VecDeque<QueuedLine>,
    pub(crate) queued_bytes: usize,
    pub(crate) max_events: usize,
    pub(crate) max_bytes: usize,
    pub(crate) flush_waiters: Vec<std::sync::mpsc::Sender<Result<(), String>>>,
    /// Dedicated shutdown slot so shutdown can always wake the writer even when
    /// `lines` is completely full.
    pub(crate) shutdown: Option<std::sync::mpsc::Sender<Result<(), String>>>,
    pub(crate) closed: bool,
    pub(crate) unsaved_events: u64,
    pub(crate) unsaved_bytes: u64,
    pub(crate) last_error: Option<String>,
}

pub(crate) struct BoundedQueue {
    pub(crate) inner: Mutex<QueueInner>,
    pub(crate) not_empty: Condvar,
    pub(crate) space_available: Notify,
}

impl BoundedQueue {
    pub(crate) fn new(max_events: usize, max_bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(QueueInner {
                lines: VecDeque::new(),
                queued_bytes: 0,
                max_events: max_events.max(1),
                max_bytes: max_bytes.max(1),
                flush_waiters: Vec::new(),
                shutdown: None,
                closed: false,
                unsaved_events: 0,
                unsaved_bytes: 0,
                last_error: None,
            }),
            not_empty: Condvar::new(),
            space_available: Notify::new(),
        })
    }

    fn try_push(
        &self,
        line: String,
        bump: CounterBump,
        record_rejection: bool,
    ) -> std::result::Result<(), (JournalWriteError, String)> {
        let bytes = line.len().saturating_add(1); // account for trailing '\n'
        let mut inner = self.inner.lock();
        if inner.closed || inner.shutdown.is_some() {
            return Err((JournalWriteError::Closed, line));
        }
        if bytes > inner.max_bytes {
            let err = JournalWriteError::EventTooLarge {
                event_bytes: bytes,
                max_bytes: inner.max_bytes,
            };
            if record_rejection {
                inner.unsaved_events = inner.unsaved_events.saturating_add(1);
                inner.unsaved_bytes = inner.unsaved_bytes.saturating_add(bytes as u64);
                inner.last_error = Some(err.to_string());
                log::warn!("{err}");
            }
            return Err((err, line));
        }
        if inner.lines.len() >= inner.max_events
            || inner.queued_bytes.saturating_add(bytes) > inner.max_bytes
        {
            if record_rejection {
                inner.unsaved_events = inner.unsaved_events.saturating_add(1);
                inner.unsaved_bytes = inner.unsaved_bytes.saturating_add(bytes as u64);
                let err = JournalWriteError::QueueFull {
                    queued_events: inner.lines.len(),
                    queued_bytes: inner.queued_bytes,
                    unsaved_events: inner.unsaved_events,
                };
                if inner.unsaved_events == 1 || inner.unsaved_events.is_multiple_of(100) {
                    log::warn!("{err}");
                }
                inner.last_error = Some(err.to_string());
                return Err((err, line));
            }
            let err = JournalWriteError::QueueFull {
                queued_events: inner.lines.len(),
                queued_bytes: inner.queued_bytes,
                unsaved_events: inner.unsaved_events,
            };
            return Err((err, line));
        }
        inner.queued_bytes = inner.queued_bytes.saturating_add(bytes);
        inner.lines.push_back(QueuedLine {
            text: line,
            bytes,
            bump,
        });
        self.not_empty.notify_one();
        Ok(())
    }

    fn note_unsaved(&self, bytes: usize, err: &JournalWriteError) {
        let mut inner = self.inner.lock();
        inner.unsaved_events = inner.unsaved_events.saturating_add(1);
        inner.unsaved_bytes = inner.unsaved_bytes.saturating_add(bytes as u64);
        if inner.unsaved_events == 1 || inner.unsaved_events.is_multiple_of(100) {
            log::warn!("{err}");
        }
        inner.last_error = Some(err.to_string());
    }

    fn status(&self) -> JournalStatus {
        let inner = self.inner.lock();
        JournalStatus {
            queued_events: inner.lines.len(),
            queued_bytes: inner.queued_bytes,
            unsaved_events: inner.unsaved_events,
            unsaved_bytes: inner.unsaved_bytes,
            last_error: inner.last_error.clone(),
        }
    }
}

#[derive(Clone, Default)]
pub struct Journal {
    pub(crate) request_id: Option<u64>,
    pub(crate) path: Option<Arc<PathBuf>>,
    pub(crate) counters: Option<Arc<Mutex<SessionCounters>>>,
    pub(crate) writer: Option<Arc<Mutex<WriterState>>>,
}

#[cfg(test)]
pub(crate) enum WriterCmd {
    Line(String),
    #[allow(dead_code)]
    Shutdown(std::sync::mpsc::Sender<Result<(), String>>),
}

pub(crate) struct WriterState {
    pub(crate) queue: Option<Arc<BoundedQueue>>,
    #[cfg(test)]
    pub(crate) capture_tx: Option<mpsc::UnboundedSender<WriterCmd>>,
    pub(crate) join: Option<std::thread::JoinHandle<()>>,
    pub(crate) shutdown: Option<ShutdownState>,
}

#[derive(Clone)]
pub(crate) enum ShutdownState {
    InProgress,
    Done(Result<(), String>),
}

impl Journal {
    /// Tag just the request and response written through this handle. A
    /// journal file belongs to one process, so a process-local counter suffices.
    #[must_use]
    pub fn for_ai_request(mut self) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.request_id = Some(NEXT.fetch_add(1, Ordering::Relaxed));
        self
    }

    fn serialize(&self, event: &JournalEvent<'_>) -> serde_json::Result<String> {
        #[derive(serde::Serialize)]
        struct Tagged<'a, 'b> {
            #[serde(flatten)]
            event: &'a JournalEvent<'b>,
            request_id: u64,
        }
        match (self.request_id, event) {
            (
                Some(request_id),
                JournalEvent::AiRequest { .. } | JournalEvent::AiResponse { .. },
            ) => serde_json::to_string(&Tagged { event, request_id }),
            _ => serde_json::to_string(event),
        }
    }

    #[cfg(test)]
    pub(crate) fn counting_for_test() -> Self {
        Self {
            request_id: None,
            path: None,
            counters: Some(Arc::new(Mutex::new(SessionCounters::default()))),
            writer: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn capturing_for_test() -> (Self, mpsc::UnboundedReceiver<WriterCmd>) {
        let (tx, rx) = mpsc::unbounded_channel::<WriterCmd>();
        let journal = Self {
            request_id: None,
            path: None,
            counters: Some(Arc::new(Mutex::new(SessionCounters::default()))),
            writer: Some(Arc::new(Mutex::new(WriterState {
                queue: None,
                capture_tx: Some(tx),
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
        Self::open_in_with_queue_limits(
            dir,
            keep_sessions,
            max_bytes,
            JOURNAL_MAX_QUEUE_EVENTS,
            JOURNAL_MAX_QUEUE_BYTES,
        )
    }

    pub(crate) fn open_in_with_queue_limits(
        dir: &Path,
        keep_sessions: usize,
        max_bytes: u64,
        queue_max_events: usize,
        queue_max_bytes: usize,
    ) -> Result<Self> {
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

        let counters = Arc::new(Mutex::new(SessionCounters {
            start_unix_ms: now_unix_ms(),
            ..Default::default()
        }));
        let queue = BoundedQueue::new(queue_max_events, queue_max_bytes);
        let join = spawn_writer(queue.clone(), file, counters.clone())
            .context("spawn journal writer thread")?;

        Ok(Self {
            request_id: None,
            path: Some(Arc::new(path)),
            counters: Some(counters),
            writer: Some(Arc::new(Mutex::new(WriterState {
                queue: Some(queue),
                #[cfg(test)]
                capture_tx: None,
                join: Some(join),
                shutdown: None,
            }))),
        })
    }

    /// Non-blocking enqueue suitable for any thread (including UI callbacks).
    /// Rejects explicitly and records unsaved entries when the bounded queue is full.
    pub fn try_write(
        &self,
        event: &JournalEvent<'_>,
    ) -> std::result::Result<(), JournalWriteError> {
        let Some(writer) = &self.writer else {
            if let Some(c) = &self.counters {
                bump_counters(&mut c.lock(), event);
            }
            return Ok(());
        };
        let line = match self.serialize(event) {
            Ok(line) => line,
            Err(e) => {
                let err = JournalWriteError::Serialize(e.to_string());
                if let Some(q) = writer.lock().queue.clone() {
                    q.note_unsaved(0, &err);
                } else {
                    log::warn!("{err}");
                }
                return Err(err);
            }
        };
        let bump = CounterBump::from_event(event);
        let queue = {
            let state = writer.lock();
            #[cfg(test)]
            if let Some(tx) = &state.capture_tx {
                if let Some(c) = &self.counters {
                    bump.apply_to(&mut c.lock());
                }
                let _ = tx.send(WriterCmd::Line(line));
                return Ok(());
            }
            state.queue.clone()
        };
        let Some(queue) = queue else {
            return Err(JournalWriteError::Closed);
        };
        queue.try_push(line, bump, true).map_err(|(err, _)| err)
    }

    /// Async enqueue with bounded backpressure for off-UI-thread producers.
    /// Waits up to `max_wait` for writer space before recording an explicit unsaved error.
    pub async fn write_async(
        &self,
        event: &JournalEvent<'_>,
        max_wait: Duration,
    ) -> std::result::Result<(), JournalWriteError> {
        let Some(writer) = &self.writer else {
            if let Some(c) = &self.counters {
                bump_counters(&mut c.lock(), event);
            }
            return Ok(());
        };
        let mut line = match self.serialize(event) {
            Ok(line) => line,
            Err(e) => {
                let err = JournalWriteError::Serialize(e.to_string());
                if let Some(q) = writer.lock().queue.clone() {
                    q.note_unsaved(0, &err);
                } else {
                    log::warn!("{err}");
                }
                return Err(err);
            }
        };
        let bump = CounterBump::from_event(event);
        let queue = {
            let state = writer.lock();
            #[cfg(test)]
            if let Some(tx) = &state.capture_tx {
                if let Some(c) = &self.counters {
                    bump.apply_to(&mut c.lock());
                }
                let _ = tx.send(WriterCmd::Line(line));
                return Ok(());
            }
            state.queue.clone()
        };
        let Some(queue) = queue else {
            return Err(JournalWriteError::Closed);
        };
        let deadline = Instant::now() + max_wait;
        loop {
            let notified = queue.space_available.notified();
            match queue.try_push(line, bump, false) {
                Ok(()) => return Ok(()),
                Err((JournalWriteError::QueueFull { .. }, returned_line)) => {
                    let now = Instant::now();
                    if now >= deadline {
                        let bytes = returned_line.len().saturating_add(1);
                        let (queued_events, queued_bytes, unsaved_events) = {
                            let mut inner = queue.inner.lock();
                            inner.unsaved_events = inner.unsaved_events.saturating_add(1);
                            inner.unsaved_bytes = inner.unsaved_bytes.saturating_add(bytes as u64);
                            let err = JournalWriteError::QueueFull {
                                queued_events: inner.lines.len(),
                                queued_bytes: inner.queued_bytes,
                                unsaved_events: inner.unsaved_events,
                            };
                            if inner.unsaved_events == 1 || inner.unsaved_events.is_multiple_of(100)
                            {
                                log::warn!("{err}");
                            }
                            inner.last_error = Some(err.to_string());
                            (inner.lines.len(), inner.queued_bytes, inner.unsaved_events)
                        };
                        return Err(JournalWriteError::QueueFull {
                            queued_events,
                            queued_bytes,
                            unsaved_events,
                        });
                    }
                    line = returned_line;
                    let remaining = deadline.saturating_duration_since(now);
                    let _ = tokio::time::timeout(remaining, notified).await;
                }
                Err((err @ JournalWriteError::EventTooLarge { .. }, returned_line)) => {
                    queue.note_unsaved(returned_line.len().saturating_add(1), &err);
                    return Err(err);
                }
                Err((err, _)) => return Err(err),
            }
        }
    }

    pub fn write(&self, event: &JournalEvent<'_>) {
        let _ = self.try_write(event);
    }

    #[must_use]
    pub fn status(&self) -> JournalStatus {
        let Some(writer) = &self.writer else {
            return JournalStatus::default();
        };
        let queue = writer.lock().queue.clone();
        queue.map(|q| q.status()).unwrap_or_default()
    }

    /// Wait up to `timeout` for all currently queued lines to be written and flushed.
    pub fn flush(&self, timeout: Duration) -> Result<()> {
        let Some(writer) = &self.writer else {
            return Ok(());
        };
        let queue = writer.lock().queue.clone();
        let Some(queue) = queue else {
            return Ok(());
        };
        let (ack_tx, ack_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        {
            let mut inner = queue.inner.lock();
            if inner.closed {
                return Ok(());
            }
            inner.flush_waiters.push(ack_tx);
            queue.not_empty.notify_one();
        }
        match ack_rx.recv_timeout(timeout) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(anyhow::Error::msg(e)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(anyhow::anyhow!(
                "journal flush timed out after {timeout:?}; queued entries may not be durable"
            )),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(anyhow::anyhow!(
                "journal writer exited before confirming flush"
            )),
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
        let _ = self.shutdown(Duration::from_secs(2));
    }

    pub fn shutdown(&self, timeout: Duration) -> Result<()> {
        let Some(writer) = &self.writer else {
            return Ok(());
        };

        let (queue, join) = {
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
            (state.queue.clone(), state.join.take())
        };

        let (ack_tx, ack_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let (mut outcome, safe_to_join): (Result<(), String>, bool) = match queue {
            Some(queue) => {
                let already_closed = {
                    let mut inner = queue.inner.lock();
                    if inner.closed && inner.shutdown.is_none() {
                        true
                    } else {
                        inner.closed = true;
                        inner.shutdown = Some(ack_tx);
                        queue.not_empty.notify_one();
                        queue.space_available.notify_waiters();
                        false
                    }
                };
                if already_closed {
                    (
                        Err("journal writer channel closed before shutdown".to_string()),
                        true,
                    )
                } else {
                    match ack_rx.recv_timeout(timeout) {
                        Ok(ack) => (ack, true),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            let msg = format!(
                                "journal shutdown timed out after {timeout:?}; queued entries may not be durable"
                            );
                            queue.inner.lock().last_error = Some(msg.clone());
                            (Err(msg), false)
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => (
                            Err("journal writer exited without acknowledging shutdown".to_string()),
                            true,
                        ),
                    }
                }
            }
            None => (
                Err("journal writer queue missing before shutdown".to_string()),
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

pub(crate) fn note_write_error(
    first_error: &mut Option<String>,
    queue: &BoundedQueue,
    failed_events: u64,
    failed_bytes: u64,
    e: std::io::Error,
) {
    log::warn!("journal write failed (continuing): {e}");
    let msg = e.to_string();
    if first_error.is_none() {
        *first_error = Some(msg.clone());
    }
    let mut inner = queue.inner.lock();
    inner.unsaved_events = inner.unsaved_events.saturating_add(failed_events);
    inner.unsaved_bytes = inner.unsaved_bytes.saturating_add(failed_bytes);
    if inner.last_error.is_none() {
        inner.last_error = Some(format!("journal write failed: {msg}"));
    }
}

pub(crate) fn finish_writer<W: Write>(
    file: &mut BufWriter<W>,
    queue: &BoundedQueue,
    first_error: Option<String>,
    ack: std::sync::mpsc::Sender<Result<(), String>>,
) {
    let flush_result = file
        .flush()
        .map_err(|e| format!("journal final flush failed: {e}"));
    let (unsaved_events, unsaved_bytes, last_err) = {
        let mut inner = queue.inner.lock();
        if let Err(ref e) = flush_result {
            inner.last_error = Some(e.clone());
        }
        (
            inner.unsaved_events,
            inner.unsaved_bytes,
            inner.last_error.clone(),
        )
    };
    let outcome = match first_error {
        Some(e) => Err(format!("earlier journal write failed: {e}")),
        None => match flush_result {
            Err(e) => Err(e),
            Ok(()) if unsaved_events > 0 => Err(format!(
                "journal lost {unsaved_events} unsaved event(s) ({unsaved_bytes} bytes): {}",
                last_err.unwrap_or_else(|| "queue limit exceeded".to_string())
            )),
            Ok(()) => Ok(()),
        },
    };
    let _ = ack.send(outcome);
    log::debug!("journal writer thread exit (shutdown)");
}

pub(crate) fn spawn_writer<W: Write + Send + 'static>(
    queue: Arc<BoundedQueue>,
    sink: W,
    counters: Arc<Mutex<SessionCounters>>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("journal-writer".into())
        .spawn(move || {
            let mut file = BufWriter::new(sink);
            let mut first_error: Option<String> = None;

            loop {
                let (batch, flush_waiters, shutdown_ack) = {
                    let mut inner = queue.inner.lock();
                    while inner.lines.is_empty()
                        && inner.flush_waiters.is_empty()
                        && inner.shutdown.is_none()
                    {
                        if inner.closed {
                            let _ = file.flush();
                            log::debug!("journal writer thread exit (closed)");
                            return;
                        }
                        queue.not_empty.wait(&mut inner);
                    }
                    let batch: Vec<QueuedLine> = inner.lines.drain(..).collect();
                    inner.queued_bytes = 0;
                    let waiters = std::mem::take(&mut inner.flush_waiters);
                    let shutdown = inner.shutdown.take();
                    if !batch.is_empty() {
                        queue.space_available.notify_waiters();
                    }
                    (batch, waiters, shutdown)
                };

                if !batch.is_empty() {
                    let mut written_bumps = Vec::with_capacity(batch.len());
                    let mut written_bytes = 0u64;
                    for entry in batch {
                        if let Err(e) = writeln!(file, "{}", entry.text) {
                            note_write_error(&mut first_error, &queue, 1, entry.bytes as u64, e);
                        } else {
                            written_bytes = written_bytes.saturating_add(entry.bytes as u64);
                            written_bumps.push(entry.bump);
                        }
                    }
                    if !written_bumps.is_empty() {
                        match file.flush() {
                            Ok(()) => {
                                let mut c = counters.lock();
                                for bump in written_bumps {
                                    bump.apply_to(&mut c);
                                }
                            }
                            Err(e) => {
                                note_write_error(
                                    &mut first_error,
                                    &queue,
                                    written_bumps.len() as u64,
                                    written_bytes,
                                    e,
                                );
                            }
                        }
                    }
                }

                if !flush_waiters.is_empty() {
                    let flush_res = match &first_error {
                        Some(e) => Err(format!("earlier journal write failed: {e}")),
                        None => file
                            .flush()
                            .map_err(|e| format!("journal flush failed: {e}")),
                    };
                    for waiter in flush_waiters {
                        let _ = waiter.send(flush_res.clone());
                    }
                }

                if let Some(ack) = shutdown_ack {
                    finish_writer(&mut file, &queue, first_error, ack);
                    return;
                }
            }
        })
}

pub(crate) fn bump_counters(c: &mut SessionCounters, event: &JournalEvent<'_>) {
    CounterBump::from_event(event).apply_to(c);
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
