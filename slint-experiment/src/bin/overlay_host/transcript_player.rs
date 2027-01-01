//! ТЗ2b — in-app playback of a session's mixed recording, driving the transcript
//! window's mini-player (play/pause, seek-bar, click-line → seek). rodio provides
//! the output (MixerDeviceSink + Player); we feed the already-mixed i16 PCM
//! (`overlay_backend::session_audio`) through a cheap `Arc<[i16]>` cursor source
//! and implement SEEK by restarting that source at a new offset — rodio's
//! per-source seek support varies, and restarting keeps the position math entirely
//! ours + deterministic. Position is derived from the current source's start
//! sample plus a wall-clock `Instant` while playing (sub-frame UI drift is fine
//! for a seek-bar / active-line highlight). The mapping (ms ↔ sample, clamp) is
//! the pure, unit-tested `session_audio::{sample_for_ms, ms_for_sample}`.
//!
//! Playback goes to the local output device. A screen share that captures
//! system audio can still transmit it, even when the window is hidden.

use overlay_backend::session_audio::{ms_for_sample, sample_for_ms};
use rodio::{DeviceSinkBuilder, MixerDeviceSink, Player};
use std::cell::RefCell;
use std::num::{NonZeroU16, NonZeroU32};
use std::sync::Arc;
use std::time::Instant;

/// A rodio `Source` over a slice of the shared PCM starting at `pos`. Holds an
/// `Arc<[i16]>` so restarting at a new offset is a cheap pointer clone, never a
/// buffer copy (sessions can be tens of MB of samples).
struct PcmCursor {
    pcm: Arc<[i16]>,
    pos: usize,
    sample_rate: u32,
}

impl Iterator for PcmCursor {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        let s = self
            .pcm
            .get(self.pos)
            .map(|sample| f32::from(*sample) / 32768.0);
        if s.is_some() {
            self.pos += 1;
        }
        s
    }
}

impl rodio::Source for PcmCursor {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> NonZeroU16 {
        NonZeroU16::MIN
    }
    fn sample_rate(&self) -> NonZeroU32 {
        NonZeroU32::new(self.sample_rate).unwrap_or(NonZeroU32::MIN)
    }
    fn total_duration(&self) -> Option<std::time::Duration> {
        None
    }
}

/// Fresh input samples pulled per WSOLA `process()` call (~1 s at 16 kHz). Each call
/// is a few ms of CPU on the rodio pull thread.
const WSOLA_CHUNK: usize = 16_384;
/// Output samples crossfaded at chunk boundaries (~16 ms at 16 kHz) to hide the seam
/// between the two independent WSOLA renders of the re-fed overlap.
const XFADE_OUT: usize = 256;

/// Phase 2b (A) — pitch-preserving playback-rate adapter. Wraps `PcmCursor` (still
/// indexed in ORIGINAL samples) and time-stretches its output via the crate's
/// time-domain `Wsola` at ratio = 1/speed, so a 2× listen plays in half the time
/// WITHOUT the resample "chipmunk" pitch shift. Output is at the SAME sample_rate, so
/// original samples are consumed at sr×speed per real second — the position clock
/// (`samples_advanced`) is unchanged.
///
/// WSOLA (time-domain overlap-add) is used INSTEAD of the crate's phase-vocoder
/// `StreamProcessor`: the PV path smears speech into an echoey/hollow "recede" (a
/// 256 ms window at 16 kHz — `fft_size` isn't rescaled for the sample rate — plus an
/// onset-gated overlay + a pitch-shifted ghost blend at 3×), which the owner's live
/// listen rejected. `Wsola` is NOT stateful across calls, so each chunk re-feeds the
/// last `overlap_in` input samples and crossfades the doubly-rendered boundary,
/// keeping the timeline exact to < 1 sample per chunk (fable diagnosis 2026-07-05).
///
/// speed == 1.0 never builds one of these (the caller feeds a bare `PcmCursor`), so
/// normal playback stays bit-exact and zero-latency.
struct StretchSource {
    cursor: PcmCursor,
    wsola: suflyor_wsola::Wsola,
    /// Input samples re-fed into the next chunk so the boundary region is rendered
    /// twice and can be crossfaded without shortening the timeline.
    overlap_in: usize,
    prev_in_tail: Vec<f32>, // last `overlap_in` input samples of the previous chunk
    held_tail: Vec<f32>,    // last XFADE_OUT output samples, withheld for the blend
    out: Vec<f32>,
    read: usize,
    flushed: bool,
    sample_rate: u32,
}

impl StretchSource {
    fn new(pcm: Arc<[i16]>, from: usize, sample_rate: u32, speed: f32) -> Self {
        let ratio = 1.0 / f64::from(speed);
        // Speech-tuned WSOLA: 30 ms segments (≥ 2 pitch periods down to ~70 Hz F0),
        // ±15 ms search — the sizing the crate itself uses for speech-adjacent WSOLA.
        let seg = (f64::from(sample_rate) * 0.030).round() as usize;
        let search = (f64::from(sample_rate) * 0.015).round() as usize;
        Self {
            cursor: PcmCursor {
                pcm,
                pos: from,
                sample_rate,
            },
            wsola: suflyor_wsola::Wsola::new(seg, search, ratio),
            overlap_in: (XFADE_OUT as f64 / ratio).ceil() as usize,
            prev_in_tail: Vec::new(),
            held_tail: Vec::new(),
            out: Vec::new(),
            read: 0,
            flushed: false,
            sample_rate,
        }
    }

    /// Refill `out` with the next stretched chunk (crossfading the boundary against the
    /// previous chunk's withheld tail), or emit the withheld tail once at input EOF.
    /// Returns false when drained. A stretch error skips that chunk.
    fn refill(&mut self) -> bool {
        loop {
            let mut inbuf = Vec::with_capacity(self.prev_in_tail.len() + WSOLA_CHUNK);
            inbuf.extend_from_slice(&self.prev_in_tail);
            let mut fresh = 0usize;
            for _ in 0..WSOLA_CHUNK {
                match self.cursor.next() {
                    Some(s) => {
                        inbuf.push(s);
                        fresh += 1;
                    }
                    None => break,
                }
            }
            if fresh == 0 {
                // Input EOF: emit the withheld boundary tail once, then finish.
                if self.flushed {
                    return false;
                }
                self.flushed = true;
                self.out = std::mem::take(&mut self.held_tail);
                self.read = 0;
                return !self.out.is_empty();
            }
            // Runt final chunk: zero-pad so WSOLA accepts it (needs ≥ one segment).
            let seg = self.wsola.segment_size();
            if inbuf.len() < seg {
                inbuf.resize(seg, 0.0);
            }
            let mut stretched = self.wsola.process(&inbuf).unwrap_or_default();
            // The chunk head re-renders the held tail's content (the re-fed input
            // overlap) — crossfade the two renders to hide the seam.
            let blend = self.held_tail.len().min(stretched.len());
            for (i, s) in stretched.iter_mut().take(blend).enumerate() {
                let t = (i as f32 + 0.5) / blend as f32;
                *s = self.held_tail[i] * (1.0 - t) + *s * t;
            }
            // Withhold this chunk's tail for the next boundary blend.
            let hold = XFADE_OUT.min(stretched.len());
            self.held_tail = stretched.split_off(stretched.len() - hold);
            // Remember the input tail to re-feed next chunk (rendered again + blended).
            let tail_from = inbuf.len().saturating_sub(self.overlap_in);
            self.prev_in_tail.clear();
            self.prev_in_tail.extend_from_slice(&inbuf[tail_from..]);

            self.out = stretched;
            self.read = 0;
            if !self.out.is_empty() {
                return true;
            }
        }
    }
}

impl Iterator for StretchSource {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        if self.read >= self.out.len() && !self.refill() {
            return None;
        }
        let s = self.out[self.read];
        self.read += 1;
        Some(s.clamp(-1.0, 1.0))
    }
}

impl rodio::Source for StretchSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> NonZeroU16 {
        NonZeroU16::MIN
    }
    fn sample_rate(&self) -> NonZeroU32 {
        NonZeroU32::new(self.sample_rate).unwrap_or(NonZeroU32::MIN)
    }
    fn total_duration(&self) -> Option<std::time::Duration> {
        None
    }
}

/// A loaded, controllable playback of one session's mixed PCM.
pub(crate) struct TranscriptPlayer {
    // Keeps the device open and supplies the mixer on every source replacement.
    stream: MixerDeviceSink,
    player: Player,
    pcm: Arc<[i16]>,
    sample_rate: u32,
    /// Sample the current source started at (set on (re)start / seek).
    origin_sample: usize,
    /// The source clock can outlive playback at EOF. A paused player has no clock.
    play_started: Option<Instant>,
    /// Frozen position while paused, and the resume point.
    cursor_sample: usize,
    /// Playback rate (1.0 = normal). Applied via the pitch-preserving `StretchSource`
    /// (NOT rodio's resampling `set_speed`); still scales the position clock so the
    /// seek-bar / timecode track ORIGINAL-recording time.
    speed: f32,
    /// Output gain (1.0 = normal; >1 amplifies quiet recordings, can clip if loud).
    volume: f32,
}

/// Samples of ORIGINAL audio consumed after `elapsed` real seconds at `speed`×.
/// At 2× the source is pulled twice as fast, so the seek-bar / timecode — which
/// track original-recording position — must scale by speed too, or they desync.
fn samples_advanced(elapsed_secs: f64, sample_rate: u32, speed: f32) -> usize {
    (elapsed_secs * f64::from(sample_rate) * f64::from(speed)) as usize
}

enum PlaybackAction {
    Play,
    Seek(usize),
    PlayLine(usize),
    ChangeSpeed(f32),
}

impl PlaybackAction {
    /// Only an explicit Play can restart a finished recording. Dragging the
    /// slider preserves the audible state, even when a clock survives EOF.
    fn target(&self, current: usize, total: usize, clock_running: bool) -> (usize, bool) {
        let playing = clock_running && current < total;
        let (sample, requested) = match *self {
            Self::Play => (if current >= total { 0 } else { current }, true),
            Self::Seek(sample) => (sample, playing),
            Self::PlayLine(sample) => (sample, true),
            Self::ChangeSpeed(_) => (current, playing),
        };
        (sample.min(total), requested && sample < total)
    }
}

impl TranscriptPlayer {
    /// Build a player for already-mixed PCM. Errors if there is no default audio
    /// device. The caller shows a playback error and allows a retry.
    pub(crate) fn new(pcm: Vec<i16>, sample_rate: u32) -> anyhow::Result<Self> {
        let mut stream = DeviceSinkBuilder::open_default_sink()?;
        stream.log_on_drop(false);
        let player = Player::connect_new(stream.mixer());
        player.pause();
        Ok(Self {
            stream,
            player,
            pcm: Arc::from(pcm),
            sample_rate,
            origin_sample: 0,
            play_started: None,
            cursor_sample: 0,
            speed: 1.0,
            volume: 1.0,
        })
    }

    fn total(&self) -> usize {
        self.pcm.len()
    }

    /// Live position in samples (clamped to total).
    fn position_sample(&self) -> usize {
        let s = match self.play_started {
            Some(t0) => self.origin_sample.saturating_add(samples_advanced(
                t0.elapsed().as_secs_f64(),
                self.sample_rate,
                self.speed,
            )),
            None => self.cursor_sample,
        };
        s.min(self.total())
    }

    /// Current playback offset in ms (drives the time readout + seek-bar).
    pub(crate) fn position_ms(&self) -> i64 {
        ms_for_sample(self.position_sample(), self.sample_rate)
    }

    /// Total duration in ms.
    pub(crate) fn total_ms(&self) -> i64 {
        ms_for_sample(self.total(), self.sample_rate)
    }

    /// True while audio is actually advancing (playing AND not past the end).
    pub(crate) fn is_playing(&self) -> bool {
        self.play_started.is_some() && self.position_sample() < self.total()
    }

    pub(crate) fn has_queued_audio(&self) -> bool {
        self.cursor_sample < self.total() && !self.player.empty()
    }

    /// Replace the source with one starting at sample `from` and reset the cursor.
    /// Caller sets the play/pause state afterwards.
    fn load_from(&mut self, from: usize) {
        let from = from.min(self.total());
        self.player.stop();
        let player = Player::connect_new(self.stream.mixer());
        player.set_volume(self.volume);
        // Phase 2b (A): 1.0× feeds the bare cursor (bit-exact, zero-latency);
        // otherwise route through the pitch-preserving time-stretch adapter. We do NOT
        // call sink.set_speed — that resample path (the "chipmunk") is exactly what the
        // adapter replaces; the sink stays at native rate and the position clock
        // (which already scales by speed) is unchanged.
        if (self.speed - 1.0).abs() < f32::EPSILON {
            player.append(PcmCursor {
                pcm: self.pcm.clone(),
                pos: from,
                sample_rate: self.sample_rate,
            });
        } else {
            player.append(StretchSource::new(
                self.pcm.clone(),
                from,
                self.sample_rate,
                self.speed,
            ));
        }
        player.pause();
        self.player = player;
        self.origin_sample = from;
        self.cursor_sample = from;
    }

    fn apply(&mut self, action: PlaybackAction) {
        // Read the current position at the old speed before changing the clock.
        let (sample, play) = action.target(
            self.position_sample(),
            self.total(),
            self.play_started.is_some(),
        );
        if let PlaybackAction::ChangeSpeed(rate) = action {
            self.speed = rate.clamp(0.5, 3.0);
        }
        if play {
            self.load_from(sample);
            self.player.play();
            self.play_started = Some(Instant::now());
        } else {
            self.player.pause();
            self.play_started = None;
            self.cursor_sample = sample;
            self.origin_sample = sample;
        }
    }

    pub(crate) fn play(&mut self) {
        self.apply(PlaybackAction::Play);
    }

    /// Halt playback, freezing the cursor at the current position.
    pub(crate) fn pause(&mut self) {
        self.cursor_sample = self.position_sample();
        self.play_started = None;
        self.player.pause();
    }

    /// Play/pause toggle for the mini-player button.
    pub(crate) fn toggle(&mut self) {
        if self.is_playing() {
            self.pause();
        } else {
            self.play();
        }
    }

    /// Seek to a session-relative offset (ms), preserving the play/pause state.
    /// A timecode past the end clamps to the end (via `sample_for_ms`).
    pub(crate) fn seek_ms(&mut self, ms: i64) {
        let sample = sample_for_ms(ms, self.sample_rate, self.total());
        self.apply(PlaybackAction::Seek(sample));
    }

    pub(crate) fn set_speed(&mut self, speed: f32) {
        self.apply(PlaybackAction::ChangeSpeed(speed));
    }

    /// Set the output gain (clamped 0–3×, matching the UI slider max; >1 boosts quiet
    /// recordings). Applies live to the current sink; load_from re-applies it to any
    /// sink built by a seek.
    pub(crate) fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 3.0);
        self.player.set_volume(self.volume);
    }
}

// ── UI-thread control surface ────────────────────────────────────────────────
// rodio's OutputStream is !Send + must live on the UI thread, and only ONE
// transcript window exists at a time, so the live player + its poll timer are
// thread-locals the window's Slint callbacks drive through these free fns (no
// param-threading). All access is on the Slint event loop, sequentially, so the
// RefCell borrows never overlap.

thread_local! {
    /// The single live transcript player. Cleared on window close / before
    /// loading another session.
    static PLAYER: RefCell<Option<TranscriptPlayer>> = const { RefCell::new(None) };
    /// The repeating position-poll timer driving the seek-bar / time / active
    /// line — held so it outlives the wiring call; dropped by `reset`.
    static POLL_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
}

/// Stop playback + polling and drop the loaded audio. Called on the transcript
/// window's close and before (re)loading a different session.
pub(crate) fn reset() {
    unload();
    POLL_TIMER.with(|t| *t.borrow_mut() = None);
}

/// File operations can retire the audio while the transcript stays open.
/// Keep its stopped timer available for the next successful Play.
pub(crate) fn unload() {
    set_poll_running(false);
    PLAYER.with(|p| *p.borrow_mut() = None);
}

// Both frontends offer 1x through 3x in quarter steps.
fn initial_speed(index: i32) -> f32 {
    1.0 + index.clamp(0, 8) as f32 * 0.25
}

/// Open the sink with the current controls even after a failed attempt.
/// The caller reports an unavailable device or recording.
pub(crate) fn ensure(session_id: &str, speed_index: i32, volume: f32) -> bool {
    PLAYER.with(|p| {
        if p.borrow().is_some() {
            return true;
        }
        match overlay_backend::session_audio::load_mixed_session_audio(session_id) {
            Ok((pcm, sr)) => match TranscriptPlayer::new(pcm, sr) {
                Ok(mut player) => {
                    player.set_speed(initial_speed(speed_index));
                    player.set_volume(volume);
                    *p.borrow_mut() = Some(player);
                    true
                }
                Err(_) => {
                    log::warn!("transcript player init failed");
                    false
                }
            },
            Err(_) => {
                log::warn!("transcript recording could not load");
                false
            }
        }
    })
}

/// Play/pause toggle (no-op if no player is loaded).
pub(crate) fn toggle() {
    PLAYER.with(|p| {
        if let Some(pl) = p.borrow_mut().as_mut() {
            pl.toggle();
        }
    });
}

/// Play from a line within the recording. A later line stops at the end.
pub(crate) fn seek_and_play(ms: i64) {
    PLAYER.with(|p| {
        if let Some(pl) = p.borrow_mut().as_mut() {
            let sample = sample_for_ms(ms, pl.sample_rate, pl.total());
            pl.apply(PlaybackAction::PlayLine(sample));
        }
    });
}

/// Seek to a fraction (0..1) of the total duration (seek-bar click).
pub(crate) fn seek_fraction(frac: f32) {
    PLAYER.with(|p| {
        if let Some(pl) = p.borrow_mut().as_mut() {
            let sample = (f64::from(frac.clamp(0.0, 1.0)) * pl.total() as f64) as usize;
            pl.apply(PlaybackAction::Seek(sample));
        }
    });
}

/// Set playback rate (no-op if no player loaded — the wiring calls `ensure` first
/// so a rate chosen before pressing play still takes effect on the loaded player).
pub(crate) fn set_speed(speed: f32) {
    PLAYER.with(|p| {
        if let Some(pl) = p.borrow_mut().as_mut() {
            pl.set_speed(speed);
        }
    });
}

/// Set output gain (no-op if no player loaded — the wiring calls `ensure` first).
pub(crate) fn set_volume(volume: f32) {
    PLAYER.with(|p| {
        if let Some(pl) = p.borrow_mut().as_mut() {
            pl.set_volume(volume);
        }
    });
}

/// Snapshot for the position poll: (progress 0..1, position ms, total ms,
/// playing). `None` when no player is loaded.
pub(crate) fn snapshot() -> Option<(f32, i64, i64, bool)> {
    PLAYER.with(|p| {
        p.borrow().as_ref().map(|pl| {
            let total = pl.total_ms();
            // Use the same sample for the position and EOF test. The poll
            // stops at EOF, so there may not be another tick to fix rounding.
            let sample = pl.position_sample();
            let pos = ms_for_sample(sample, pl.sample_rate);
            let progress = if total > 0 {
                (pos as f64 / total as f64).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            let playing = pl.play_started.is_some() && sample < pl.total();
            (progress, pos, total, playing)
        })
    })
}

/// Opening a transcript alone does not need any playback wakeups.
pub(crate) fn set_poll_timer(timer: slint::Timer) {
    timer.stop();
    POLL_TIMER.with(|t| *t.borrow_mut() = Some(timer));
}

/// Called after painting the current position, including paused seeks and EOF.
pub(crate) fn set_poll_running(playing: bool) {
    POLL_TIMER.with_borrow(|slot| {
        if let Some(timer) = slot {
            if !playing {
                timer.stop();
            } else if !timer.running() {
                timer.restart();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

    use super::*;
    use std::sync::Arc;

    #[test]
    fn cpu_cycle_player_timer_sleeps_until_play_and_stops_on_pause_or_eof() {
        use i_slint_backend_testing::{init_no_event_loop, mock_elapsed_time};
        use std::{cell::Cell, rc::Rc, time::Duration};

        init_no_event_loop();
        let tick = Duration::from_millis(200);
        let calls = Rc::new(Cell::new(0));
        let seen = calls.clone();
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, tick, move || {
            seen.set(seen.get() + 1);
            set_poll_running(false);
        });
        set_poll_timer(timer);
        mock_elapsed_time(tick);
        assert_eq!(calls.get(), 0);
        set_poll_running(true);
        set_poll_running(false);
        mock_elapsed_time(tick);
        assert_eq!(calls.get(), 0);
        for n in 1..=2 {
            set_poll_running(true);
            unload();
            mock_elapsed_time(tick);
            assert_eq!(calls.get(), n - 1);
            set_poll_running(true);
            mock_elapsed_time(tick / 2);
            set_poll_running(true);
            mock_elapsed_time(tick / 2);
            mock_elapsed_time(tick);
            assert_eq!(calls.get(), n);
        }
        set_poll_running(true);
        reset();
        set_poll_running(true);
        mock_elapsed_time(tick);
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn seek_keeps_pause_at_eof_and_only_play_restarts() {
        use PlaybackAction::*;
        assert_eq!(Seek(30).target(0, 100, false), (30, false));
        assert_eq!(Play.target(30, 100, false), (30, true));
        assert_eq!(Seek(30).target(75, 100, true), (30, true));
        assert_eq!(Seek(30).target(100, 100, true), (30, false));
        assert_eq!(ChangeSpeed(2.0).target(100, 100, true), (100, false));
        assert_eq!(Seek(100).target(80, 100, true), (100, false));
        assert_eq!(PlayLine(101).target(80, 100, true), (100, false));
        assert_eq!(PlayLine(100).target(0, 100, false), (100, false));
        assert_eq!(PlayLine(20).target(100, 100, true), (20, true));
        assert_eq!(Play.target(100, 100, true), (0, true));
        assert_eq!(Play.target(0, 0, false), (0, false));
    }

    #[test]
    fn opening_the_player_restores_the_selected_rate() {
        for (index, rate) in [(-1, 1.0), (0, 1.0), (1, 1.25), (4, 2.0), (8, 3.0), (9, 3.0)] {
            assert_eq!(initial_speed(index), rate);
        }
    }

    #[test]
    fn speed_scales_playback_advance() {
        // The seek-bar / timecode track ORIGINAL-recording position, so at N× the
        // consumed-sample count must scale by N. Regression guard against dropping
        // the speed factor → the bar racing ahead of / lagging the audio.
        assert_eq!(samples_advanced(1.0, 16_000, 1.0), 16_000);
        assert_eq!(samples_advanced(1.0, 16_000, 2.0), 32_000);
        assert_eq!(samples_advanced(2.0, 16_000, 1.5), 48_000);
    }

    #[test]
    fn stretch_source_compresses_length_2x_and_3x_multichunk() {
        // 3 s of a 16 kHz sawtooth (> WSOLA_CHUNK) → several chunk boundaries + the
        // re-feed/crossfade harness. At N× the adapter emits ~1/N the samples
        // (ratio = 1/speed). ±20% absorbs WSOLA's boundary overlap; the point is to
        // catch ratio inversion (speed vs 1/speed → would MULTIPLY, not divide) and any
        // chunk-boundary dropping/duplication.
        let sr = 16_000u32;
        let n_in = 3 * sr as usize; // 48000, > WSOLA_CHUNK (16384) → ~3 chunks
        let pcm: Arc<[i16]> = Arc::from(
            (0..n_in)
                .map(|i| (((i % 200) as i32 - 100) * 100) as i16)
                .collect::<Vec<i16>>(),
        );
        let n2 = StretchSource::new(pcm.clone(), 0, sr, 2.0).count();
        assert!(
            (n_in / 2 * 8 / 10..=n_in / 2 * 12 / 10).contains(&n2),
            "2x output len {n2} not ~half of {n_in}"
        );
        let n3 = StretchSource::new(pcm, 0, sr, 3.0).count();
        assert!(
            (n_in / 3 * 8 / 10..=n_in / 3 * 12 / 10).contains(&n3),
            "3x output len {n3} not ~third of {n_in}"
        );
    }

    #[test]
    #[ignore = "live: opens the default Windows audio device"]
    fn live_rodio_device_smoke() {
        let sample_rate = 16_000;
        let pcm = (0..sample_rate)
            .map(|i| {
                let phase = i as f32 * 440.0 * std::f32::consts::TAU / sample_rate as f32;
                (phase.sin() * 500.0) as i16
            })
            .collect();
        let mut player = TranscriptPlayer::new(pcm, sample_rate).expect("open audio device");
        player.set_speed(2.0);
        player.play();
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert!(player.position_ms() > 0);
    }
}
