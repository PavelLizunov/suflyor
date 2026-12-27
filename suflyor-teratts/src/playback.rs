//! WASAPI render transport for synthesized speech.
//!
//! Adapted from the suflyor-tts sidecar: one render thread plays a growing
//! stream of mono f32 samples (fed chunk by chunk) to the default output
//! device, with live pause/resume/stop. The optional exit notifier keeps the
//! worker loop fully event-driven (no polling): it fires exactly once when
//! the render loop ends for ANY reason (natural EOS drain, stop request, or
//! device error), after which the handle is finished.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::{anyhow, Result};
use wasapi::{DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};

fn samples_to_bytes(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 4);
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EmptyQueueAction {
    Finish,
    Drain,
    WriteSilence,
}

fn empty_queue_action(end_of_stream: bool, padding: usize) -> EmptyQueueAction {
    match (end_of_stream, padding) {
        (true, 0) => EmptyQueueAction::Finish,
        (true, _) => EmptyQueueAction::Drain,
        (false, _) => EmptyQueueAction::WriteSilence,
    }
}

/// Handle to a running render thread. Drop or `stop` joins it.
pub struct Playback {
    feed_tx: Sender<Vec<f32>>,
    control_tx: Sender<PlaybackControl>,
    eos: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

enum PlaybackControl {
    SeekSeconds(i32),
    SetSpeed(f32),
}

struct ExitNotifier(Option<Box<dyn FnOnce() + Send>>);

impl Drop for ExitNotifier {
    fn drop(&mut self) {
        if let Some(notify) = self.0.take() {
            notify();
        }
    }
}

/// Keep the public 30-second rewind horizon without retaining an unbounded
/// copy of a long read-aloud.
const BACK_HISTORY_SECONDS: u64 = 30;
const STRETCH_INPUT_CHUNK: usize = 4096;

struct BufferedTimeline {
    samples: VecDeque<f32>,
    start: u64,
    cursor: u64,
}

impl BufferedTimeline {
    fn new() -> Self {
        Self {
            samples: VecDeque::new(),
            start: 0,
            cursor: 0,
        }
    }

    fn end(&self) -> u64 {
        self.start.saturating_add(self.samples.len() as u64)
    }

    fn append(&mut self, samples: Vec<f32>) {
        self.samples.extend(samples);
    }

    fn available(&self) -> usize {
        self.end().saturating_sub(self.cursor) as usize
    }

    fn take(&mut self, count: usize) -> Vec<f32> {
        let count = count.min(self.available());
        let offset = self.cursor.saturating_sub(self.start) as usize;
        let out = self
            .samples
            .iter()
            .skip(offset)
            .take(count)
            .copied()
            .collect();
        self.cursor = self.cursor.saturating_add(count as u64);
        out
    }

    /// Seek relative to the current buffered cursor. Forward seek clamps to
    /// the already-synthesized horizon; it never pretends future PCM exists.
    fn seek_seconds(&mut self, seconds: i32, sample_rate: u32) {
        let delta = i64::from(seconds).saturating_mul(i64::from(sample_rate));
        let target = if delta.is_negative() {
            self.cursor.saturating_sub(delta.unsigned_abs())
        } else {
            self.cursor.saturating_add(delta as u64)
        };
        self.cursor = target.clamp(self.start, self.end());
    }

    fn rewind_to(&mut self, checkpoint: u64) {
        self.cursor = checkpoint.clamp(self.start, self.end());
    }

    fn prune_played_history(&mut self, sample_rate: u32) {
        let keep = u64::from(sample_rate).saturating_mul(BACK_HISTORY_SECONDS);
        let drop = self.cursor.saturating_sub(self.start).saturating_sub(keep);
        for _ in 0..drop.min(self.samples.len() as u64) {
            self.samples.pop_front();
            self.start = self.start.saturating_add(1);
        }
    }
}

impl Playback {
    /// `on_exit`, when given, runs exactly once on the render thread after
    /// the loop has ended — the worker uses it as its playback-done event.
    pub fn start(sample_rate: u32, on_exit: Option<Box<dyn FnOnce() + Send>>) -> Result<Self> {
        let (feed_tx, feed_rx) = std::sync::mpsc::channel::<Vec<f32>>();
        let (control_tx, control_rx) = std::sync::mpsc::channel::<PlaybackControl>();
        let eos = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        // A thread unwinding before normal completion is also a failure.
        let failed = Arc::new(AtomicBool::new(true));
        let render_failed = failed.clone();

        let (eos2, stop2, paused2) = (eos.clone(), stop.clone(), paused.clone());
        let handle = std::thread::Builder::new()
            .name("teratts-playback".into())
            .spawn(move || {
                let _exit_notifier = ExitNotifier(on_exit);
                let result = render_loop(sample_rate, feed_rx, control_rx, eos2, stop2, paused2);
                render_failed.store(result.is_err(), Ordering::Release);
                if result.is_err() {
                    eprintln!("[speech] WASAPI playback failed");
                }
            })
            .map_err(|e| anyhow!("spawn playback thread: {e}"))?;

        Ok(Self {
            feed_tx,
            control_tx,
            eos,
            stop,
            paused,
            failed,
            handle: Some(handle),
        })
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    pub fn feed(&self, samples: Vec<f32>) {
        if samples.is_empty() {
            return;
        }
        let _ = self.feed_tx.send(samples);
    }

    pub fn end_of_stream(&self) {
        self.eos.store(true, Ordering::Release);
    }

    pub fn pause(&self) {
        self.paused.store(true, Ordering::Release);
    }

    pub fn resume(&self) {
        self.paused.store(false, Ordering::Release);
    }

    pub fn seek_seconds(&self, seconds: i32) {
        let _ = self.control_tx.send(PlaybackControl::SeekSeconds(seconds));
    }

    pub fn set_speed(&self, speed: f32) {
        let _ = self.control_tx.send(PlaybackControl::SetSpeed(speed));
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn render_loop(
    sample_rate: u32,
    feed_rx: Receiver<Vec<f32>>,
    control_rx: Receiver<PlaybackControl>,
    eos: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
) -> Result<()> {
    let _ = wasapi::initialize_mta();
    let device = DeviceEnumerator::new()
        .map_err(|e| anyhow!("device enumerator: {e}"))?
        .get_default_device(&Direction::Render)
        .map_err(|e| anyhow!("default render device: {e}"))?;
    let mut client = device
        .get_iaudioclient()
        .map_err(|e| anyhow!("iaudioclient: {e}"))?;
    let (_def, min_period) = client
        .get_device_period()
        .map_err(|e| anyhow!("device period: {e}"))?;
    // Declare STEREO and duplicate each mono sample to L+R (the suflyor-tts
    // fix for one-ear mono upmix on some devices).
    let desired = WaveFormat::new(32, 32, &SampleType::Float, sample_rate as usize, 2, None);
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: min_period,
    };
    client
        .initialize_client(&desired, &Direction::Render, &mode)
        .map_err(|e| anyhow!("initialize_client: {e}"))?;
    let event = client
        .set_get_eventhandle()
        .map_err(|e| anyhow!("event handle: {e}"))?;
    let render_client = client
        .get_audiorenderclient()
        .map_err(|e| anyhow!("render client: {e}"))?;
    let buffer_frames = client
        .get_buffer_size()
        .map_err(|e| anyhow!("buffer size: {e}"))? as usize;

    let mut timeline = BufferedTimeline::new();
    let mut output: VecDeque<f32> = VecDeque::new();
    let mut output_checkpoint: Option<u64> = None;
    let mut speed = 1.0_f32;
    let mut stretcher: Option<suflyor_wsola::StreamingWsola> = None;
    let mut stretch_finished = false;
    let silence = samples_to_bytes(&vec![0.0_f32; buffer_frames * 2]);

    client
        .start_stream()
        .map_err(|e| anyhow!("start_stream: {e}"))?;

    let mut missed_events = 0;
    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }
        if event.wait_for_event(200).is_err() {
            missed_events += 1;
            if missed_events >= 25 {
                return Err(anyhow!("WASAPI device stopped responding"));
            }
            continue;
        }
        missed_events = 0;
        // Acquire EOS before draining. If the last send races the drain,
        // this iteration cannot finish and will drain again.
        let ended = eos.load(Ordering::Acquire);
        drain_feed(&feed_rx, &mut timeline);
        drain_controls(
            &control_rx,
            sample_rate,
            &mut timeline,
            &mut output,
            &mut output_checkpoint,
            &mut speed,
            &mut stretcher,
            &mut stretch_finished,
        );

        let padding = client
            .get_current_padding()
            .map_err(|_| anyhow!("WASAPI padding"))? as usize;
        let avail = buffer_frames.saturating_sub(padding);
        if avail == 0 {
            continue;
        }

        if paused.load(Ordering::Acquire) {
            render_client
                .write_to_device(avail, &silence[..avail * 8], None)
                .map_err(|_| anyhow!("WASAPI silence write"))?;
            continue;
        }

        if output.is_empty() {
            output_checkpoint = None;
            fill_output(
                sample_rate,
                speed,
                ended,
                &mut timeline,
                &mut output,
                &mut output_checkpoint,
                &mut stretcher,
                &mut stretch_finished,
            );
        }

        if output.is_empty() {
            match empty_queue_action(
                ended && timeline.available() == 0 && stretch_finished,
                padding,
            ) {
                EmptyQueueAction::Finish => break,
                // Do not refill the device after EOS: doing so keeps padding
                // non-zero forever and prevents DONE from being emitted.
                EmptyQueueAction::Drain => continue,
                EmptyQueueAction::WriteSilence => {
                    render_client
                        .write_to_device(avail, &silence[..avail * 8], None)
                        .map_err(|_| anyhow!("WASAPI silence write"))?;
                    continue;
                }
            }
        }

        let take = avail.min(output.len());
        let mut buf: Vec<f32> = Vec::with_capacity(take * 2);
        for _ in 0..take {
            if let Some(s) = output.pop_front() {
                buf.push(s);
                buf.push(s);
            }
        }
        let bytes = samples_to_bytes(&buf);
        render_client
            .write_to_device(take, &bytes, None)
            .map_err(|_| anyhow!("WASAPI audio write"))?;
        if output.is_empty() {
            output_checkpoint = None;
            timeline.prune_played_history(sample_rate);
        }
    }

    client.stop_stream().map_err(|_| anyhow!("WASAPI stop"))
}

fn drain_feed(feed_rx: &Receiver<Vec<f32>>, timeline: &mut BufferedTimeline) {
    while let Ok(chunk) = feed_rx.try_recv() {
        timeline.append(chunk);
    }
}

#[allow(clippy::too_many_arguments)]
fn drain_controls(
    control_rx: &Receiver<PlaybackControl>,
    sample_rate: u32,
    timeline: &mut BufferedTimeline,
    output: &mut VecDeque<f32>,
    output_checkpoint: &mut Option<u64>,
    speed: &mut f32,
    stretcher: &mut Option<suflyor_wsola::StreamingWsola>,
    stretch_finished: &mut bool,
) {
    while let Ok(control) = control_rx.try_recv() {
        if let Some(checkpoint) = output_checkpoint.take() {
            timeline.rewind_to(checkpoint);
        }
        output.clear();
        *stretcher = None;
        *stretch_finished = false;
        match control {
            PlaybackControl::SeekSeconds(seconds) => {
                timeline.seek_seconds(seconds, sample_rate);
            }
            PlaybackControl::SetSpeed(next) => {
                *speed = next.clamp(0.5, 3.0);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_output(
    sample_rate: u32,
    speed: f32,
    eos: bool,
    timeline: &mut BufferedTimeline,
    output: &mut VecDeque<f32>,
    output_checkpoint: &mut Option<u64>,
    stretcher: &mut Option<suflyor_wsola::StreamingWsola>,
    stretch_finished: &mut bool,
) {
    let available = timeline.available();
    if available == 0 {
        if eos && !*stretch_finished {
            if let Some(active) = stretcher.as_mut() {
                output.extend(active.finish());
            }
            *stretch_finished = true;
        }
        return;
    }

    *output_checkpoint = Some(timeline.cursor);
    if (speed - 1.0).abs() < f32::EPSILON {
        output.extend(timeline.take(available.min(STRETCH_INPUT_CHUNK)));
        return;
    }
    if available < STRETCH_INPUT_CHUNK && !eos {
        *output_checkpoint = None;
        return;
    }
    let fresh = timeline.take(available.min(STRETCH_INPUT_CHUNK));
    let active =
        stretcher.get_or_insert_with(|| suflyor_wsola::StreamingWsola::new(sample_rate, speed));
    match active.process(&fresh) {
        Ok(stretched) => output.extend(stretched),
        // Playback must remain usable if one WSOLA chunk is rejected.
        Err(_) => output.extend(fresh),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

    use super::*;

    #[test]
    fn end_of_stream_drains_without_refilling_silence() {
        assert_eq!(empty_queue_action(false, 0), EmptyQueueAction::WriteSilence);
        assert_eq!(empty_queue_action(true, 8), EmptyQueueAction::Drain);
        assert_eq!(empty_queue_action(true, 0), EmptyQueueAction::Finish);
    }

    #[test]
    fn seek_clamps_to_retained_history_and_buffered_horizon() {
        let mut timeline = BufferedTimeline::new();
        timeline.append((0..100).map(|sample| sample as f32).collect());
        assert_eq!(timeline.take(60).len(), 60);
        timeline.seek_seconds(-10, 5);
        assert_eq!(timeline.cursor, 10);
        timeline.seek_seconds(15, 5);
        assert_eq!(timeline.cursor, 85);
        timeline.seek_seconds(15, 5);
        assert_eq!(
            timeline.cursor, 100,
            "forward seek clamps to synthesized PCM"
        );
    }

    #[test]
    fn played_history_is_bounded_but_future_pcm_is_kept() {
        let mut timeline = BufferedTimeline::new();
        timeline.append(vec![0.0; 200]);
        timeline.take(180);
        timeline.prune_played_history(5);
        assert_eq!(timeline.start, 30, "30 seconds of played audio retained");
        assert_eq!(
            timeline.end(),
            200,
            "unplayed future audio is never discarded"
        );
    }
}
