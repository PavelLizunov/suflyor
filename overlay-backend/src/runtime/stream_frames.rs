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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn burst_delivers_every_delta_and_flushes_once_before_done() {
        let (tx, rx) = mpsc::channel(4);
        let mut frames = StreamFrames::new(rx, Duration::from_secs(60));
        for text in [
            "Answer.",
            "\r\n**Terms:** Payment is due within thirty days after delivery.",
            "\r\n",
        ] {
            tx.try_send(AiEvent::Delta { text: text.into() }).unwrap();
        }
        let mut answer = String::new();
        for i in 0..3 {
            let Some(StreamUpdate::Event(AiEvent::Delta { text })) = frames.recv().await else {
                panic!("expected delta {i}");
            };
            answer.push_str(&text);
            if i == 0 {
                assert!(matches!(frames.recv().await, Some(StreamUpdate::Repaint)));
                assert_eq!(answer, "Answer.");
            }
        }
        tx.try_send(AiEvent::Start { id: "late".into() }).unwrap();
        assert!(matches!(
            frames.recv().await,
            Some(StreamUpdate::Event(AiEvent::Start { id })) if id == "late"
        ));
        // Leave the sender open without sending another event. Bring only
        // the next repaint forward to avoid a real minute-long sleep.
        frames.next_frame = Instant::now() + Duration::from_millis(2);
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(2), frames.recv())
                .await
                .unwrap(),
            Some(StreamUpdate::Repaint)
        ));
        assert_eq!(
            crate::runtime::streaming_answer_text(&answer),
            "Answer.\r\n**Terms:** Payment is due within thirty days after delivery.\r\n"
        );
        drop(tx);
        assert!(frames.recv().await.is_none());
    }

    #[tokio::test]
    async fn tool_and_terminal_updates_retire_pending_frames() {
        for event in [
            AiEvent::Tool {
                name: "lookup".into(),
                detail: String::new(),
            },
            AiEvent::Done {
                reason: "stop".into(),
            },
            AiEvent::Error {
                message: "unavailable".into(),
                rate_limit: None,
            },
        ] {
            let (tx, rx) = mpsc::channel(3);
            let mut frames = StreamFrames::new(rx, Duration::from_secs(60));
            for _ in 0..2 {
                tx.try_send(AiEvent::Delta { text: "abc".into() }).unwrap();
            }
            tx.try_send(event).unwrap();
            drop(tx);
            assert!(matches!(
                frames.recv().await,
                Some(StreamUpdate::Event(AiEvent::Delta { .. }))
            ));
            assert!(matches!(frames.recv().await, Some(StreamUpdate::Repaint)));
            assert!(matches!(
                frames.recv().await,
                Some(StreamUpdate::Event(AiEvent::Delta { .. }))
            ));
            assert!(matches!(frames.recv().await, Some(StreamUpdate::Event(_))));
            frames.next_frame = Instant::now();
            assert!(frames.recv().await.is_none());
        }
    }
}
