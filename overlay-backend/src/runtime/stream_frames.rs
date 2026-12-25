//! Limit partial repaints without delaying provider events or dropping the
//! last text received before a pause. The receiver owns the only deadline,
//! so stopping a request also drops its pending repaint.

use crate::ai::AiEvent;
use std::time::Duration;
use tokio::sync::mpsc::Receiver;
use tokio::time::{timeout_at, Instant};

pub enum StreamUpdate {
    Event(AiEvent),
    Repaint,
}

pub struct StreamFrames {
    rx: Receiver<AiEvent>,
    interval: Duration,
    next_frame: Instant,
    pending: bool,
}

impl StreamFrames {
    pub fn new(rx: Receiver<AiEvent>, interval: Duration) -> Self {
        Self {
            rx,
            interval,
            next_frame: Instant::now(),
            pending: false,
        }
    }

    /// Deliver every event immediately. Repaint the first delta, then at most
    /// once per interval while text changes. Tools and terminal events do
    /// their own rendering and replace any pending partial frame.
    pub async fn recv(&mut self) -> Option<StreamUpdate> {
        let event = if !self.pending {
            self.rx.recv().await?
        } else if Instant::now() >= self.next_frame {
            return Some(self.repaint());
        } else if !self.rx.is_empty() {
            // A buffered burst needs no per-token timer.
            self.rx.recv().await?
        } else {
            match timeout_at(self.next_frame, self.rx.recv()).await {
                Ok(next) => next?,
                Err(_) => return Some(self.repaint()),
            }
        };
        match event {
            AiEvent::Delta { .. } => self.pending = true,
            // The first provider id can arrive after text. Start carries
            // metadata only and must not retire the outstanding repaint.
            AiEvent::Start { .. } => {}
            AiEvent::Tool { .. } | AiEvent::Done { .. } | AiEvent::Error { .. } => {
                self.pending = false;
            }
        }
        Some(StreamUpdate::Event(event))
    }

    fn repaint(&mut self) -> StreamUpdate {
        self.pending = false;
        self.next_frame = Instant::now() + self.interval;
        StreamUpdate::Repaint
    }
}
