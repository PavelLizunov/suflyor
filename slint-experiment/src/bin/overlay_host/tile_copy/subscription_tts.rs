use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use overlay_backend::config::{self, Config, SharedConfig, SUBSCRIPTION_TTS_ENGINE};
use overlay_backend::deep_lock;
use overlay_backend::guided_setup::subscription::{
    Capabilities, Operation, ServiceCatalogue, Speech,
};
use overlay_backend::tts::byo;
pub(crate) use overlay_backend::tts::byo::ENGINE as OPENAI_ENGINE;
use tokio::runtime::Handle;
use tokio::task::AbortHandle;

use super::super::transcript_player::TranscriptPlayer;

pub(super) const SAMPLE: &str = "This is a voice test.";
// Omarchy's guided setup offers the same catalogue and uses the host WAV player.
pub(crate) const SUBSCRIPTION_VOICE_SUPPORTED: bool = cfg!(any(
    windows,
    target_os = "macos",
    all(target_os = "linux", feature = "remote-ui")
));
const MAX_TEXT_BYTES: usize = 4 * 1024;
const CHUNK_CHARS: usize = 240;
const CHUNK_WORDS: usize = 30;
const ZONOS_FIRST_CHUNK_CHARS: usize = 80;
const ZONOS_FIRST_CHUNK_WORDS: usize = 12;
const ZONOS_CHUNK_CHARS: usize = 160;
const ZONOS_CHUNK_WORDS: usize = 24;

pub(crate) fn changes_locked(config: &Config) -> bool {
    config.deep_lock || deep_lock::deep_lock_active()
}

pub(crate) struct SavedSelection {
    engine: String,
    voice: String,
    processor: String,
}

impl SavedSelection {
    pub(crate) fn capture(config: &Config) -> Option<Self> {
        (!changes_locked(config)).then(|| Self {
            engine: config.tts_engine.clone(),
            voice: config.tts_voice.clone(),
            processor: config.subscription_tts_processor.clone(),
        })
    }

    pub(crate) fn is_current(&self, config: &Config) -> bool {
        !changes_locked(config)
            && self.engine == config.tts_engine
            && self.voice == config.tts_voice
            && self.processor == config.subscription_tts_processor
    }
}

pub(crate) struct VerifiedVoice(Voice);

impl VerifiedVoice {
    pub(crate) fn persist(self, config: &SharedConfig, previous: &SavedSelection) -> bool {
        let mut current = config.write();
        if !previous.is_current(&current) {
            return false;
        }
        let mut next = current.clone();
        next.remember_local_voice();
        next.tts_engine = SUBSCRIPTION_TTS_ENGINE.into();
        next.tts_voice = self.0.id;
        next.subscription_tts_processor = self.0.processor;
        if config::save(&next).is_err() {
            return false;
        }
        *current = next;
        true
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Voice {
    pub(crate) id: String,
    pub(crate) processor: String,
}

impl From<&Speech> for Voice {
    fn from(speech: &Speech) -> Self {
        Self {
            id: speech.id.clone(),
            processor: speech.processor.clone(),
        }
    }
}

impl Voice {
    pub(crate) fn confirmed(config: &Config) -> Option<Self> {
        (config.uses_subscription_tts()
            && !config.tts_voice.trim().is_empty()
            && !config.subscription_tts_processor.trim().is_empty())
        .then(|| Self {
            id: config.tts_voice.clone(),
            processor: config.subscription_tts_processor.clone(),
        })
    }

    fn is_current(&self, config: &Config) -> bool {
        !changes_locked(config)
            && config.uses_subscription_tts()
            && self.id == config.tts_voice
            && self.processor == config.subscription_tts_processor
    }

    fn granted_by(&self, catalogue: &Capabilities) -> bool {
        catalogue
            .tts
            .iter()
            .any(|voice| self.id == voice.id && self.processor == voice.processor)
    }

    pub(crate) async fn synthesize(
        &self,
        text: &str,
        still_requested: impl Fn() -> bool,
    ) -> Option<Vec<u8>> {
        if deep_lock::deep_lock_active() || !valid_text(text) || !still_requested() {
            return None;
        }
        let catalogue = ServiceCatalogue::load("").await.ok()?;
        if !self.granted_by(catalogue.capabilities())
            || deep_lock::deep_lock_active()
            || !still_requested()
        {
            return None;
        }
        let access = catalogue.connect(Operation::Tts, &self.id).await.ok()?;
        if deep_lock::deep_lock_active() || !still_requested() {
            return None;
        }
        access.synthesize(text).await.ok()
    }

    pub(crate) async fn verify_sample(
        &self,
        still_requested: impl Fn() -> bool,
    ) -> Option<VerifiedVoice> {
        self.synthesize(SAMPLE, &still_requested).await?;
        still_requested().then(|| VerifiedVoice(self.clone()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Route {
    Subscription(Voice),
    OpenAi,
    Zonos,
}

impl Route {
    fn confirmed(config: &Config) -> Option<Self> {
        if config.uses_subscription_tts() {
            Voice::confirmed(config).map(Self::Subscription)
        } else if config.tts_engine == OPENAI_ENGINE && config.tts_voice == byo::VOICE {
            Some(Self::OpenAi)
        } else if config.tts_engine == overlay_backend::zonos::ENGINE
            && config.tts_voice == overlay_backend::zonos::VOICE
        {
            Some(Self::Zonos)
        } else {
            None
        }
    }

    fn engine(&self) -> &'static str {
        match self {
            Self::Subscription(_) => SUBSCRIPTION_TTS_ENGINE,
            Self::OpenAi => OPENAI_ENGINE,
            Self::Zonos => overlay_backend::zonos::ENGINE,
        }
    }

    fn available(&self) -> bool {
        match self {
            Self::Subscription(_) => SUBSCRIPTION_VOICE_SUPPORTED,
            Self::OpenAi => byo::has_key(),
            Self::Zonos => overlay_backend::zonos::installed(),
        }
    }

    fn requires_unlocked(&self) -> bool {
        !matches!(self, Self::Zonos)
    }

    fn chunk_limits(&self) -> ((usize, usize), (usize, usize)) {
        match self {
            Self::Zonos => (
                (ZONOS_FIRST_CHUNK_CHARS, ZONOS_FIRST_CHUNK_WORDS),
                (ZONOS_CHUNK_CHARS, ZONOS_CHUNK_WORDS),
            ),
            _ => ((CHUNK_CHARS, CHUNK_WORDS), (CHUNK_CHARS, CHUNK_WORDS)),
        }
    }

    fn prefetch_enabled(&self) -> bool {
        // Local synthesis is free; online prefetch could spend/send a chunk
        // the user stops before hearing.
        matches!(self, Self::Zonos)
    }

    fn is_current(&self, config: &Config) -> bool {
        match self {
            Self::Subscription(voice) => SUBSCRIPTION_VOICE_SUPPORTED && voice.is_current(config),
            Self::OpenAi => {
                !changes_locked(config)
                    && config.tts_engine == OPENAI_ENGINE
                    && config.tts_voice == byo::VOICE
                    && byo::is_available()
            }
            Self::Zonos => {
                config.tts_engine == overlay_backend::zonos::ENGINE
                    && config.tts_voice == overlay_backend::zonos::VOICE
                    && overlay_backend::zonos::installed()
            }
        }
    }

    async fn synthesize(&self, text: &str, still_requested: impl Fn() -> bool) -> Option<Vec<u8>> {
        match self {
            Self::Subscription(voice) => voice.synthesize(text, still_requested).await,
            Self::OpenAi => {
                if !valid_text(text) || !still_requested() {
                    return None;
                }
                byo::synthesize_if(text, still_requested).await.ok()
            }
            Self::Zonos => {
                if !valid_text(text) || !still_requested() || !overlay_backend::zonos::installed() {
                    return None;
                }
                overlay_backend::zonos::synthesize(text)
                    .await
                    .ok()
                    .filter(|_| still_requested())
            }
        }
    }
}

fn valid_text(text: &str) -> bool {
    text.len() <= MAX_TEXT_BYTES && valid_read_aloud_text(text)
}

fn valid_read_aloud_text(text: &str) -> bool {
    !text.trim().is_empty()
        && !text
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
}

/// Leave room below the gateway's 90-second audio cap even for slow voices.
/// The actual duration is still enforced by the gateway WAV validator.
struct SpeechChunks {
    text: String,
    offset: usize,
    first_limits: (usize, usize),
    limits: (usize, usize),
    emitted: usize,
}

impl SpeechChunks {
    #[cfg(test)]
    fn new(text: String) -> Option<Self> {
        Self::with_limits(text, (CHUNK_CHARS, CHUNK_WORDS), (CHUNK_CHARS, CHUNK_WORDS))
    }

    fn with_limits(
        text: String,
        first_limits: (usize, usize),
        limits: (usize, usize),
    ) -> Option<Self> {
        valid_read_aloud_text(&text).then_some(Self {
            text,
            offset: 0,
            first_limits,
            limits,
            emitted: 0,
        })
    }

    fn is_empty(&self) -> bool {
        self.offset == self.text.len()
    }

    fn next(&mut self) -> Option<String> {
        let text = self.text.get(self.offset..)?.trim_start();
        if text.is_empty() {
            return None;
        }
        let (max_chars, max_words) = if self.emitted == 0 {
            self.first_limits
        } else {
            self.limits
        };
        let end = chunk_end(text, max_chars, max_words);
        let chunk = text[..end].trim_end().to_owned();
        self.offset = self.text.len() - text[end..].trim_start().len();
        self.emitted += 1;
        Some(chunk)
    }
}

fn chunk_end(text: &str, max_chars: usize, max_words: usize) -> usize {
    let mut word_start = None;
    let mut words = 0;
    let mut last_word_end = None;
    let mut last_sentence_end = None;
    for (count, (offset, character)) in text.char_indices().enumerate() {
        if character.is_whitespace() {
            if let Some(start) = word_start.take() {
                last_word_end = Some(offset);
                let word =
                    text[start..offset].trim_end_matches(['"', '\'', '”', '’', '»', ')', ']', '}']);
                if word.ends_with(['.', '!', '?', '…', '。', '！', '？']) {
                    last_sentence_end = Some(offset);
                }
            }
            if matches!(character, '\r' | '\n') {
                last_sentence_end = last_word_end;
            }
        } else if word_start.is_none() {
            if words == max_words {
                return last_sentence_end.or(last_word_end).unwrap_or(offset);
            }
            word_start = Some(offset);
            words += 1;
        }
        if count == max_chars {
            return last_sentence_end.or(last_word_end).unwrap_or(offset);
        }
        if matches!(character, '。' | '！' | '？') {
            last_sentence_end = Some(offset + character.len_utf8());
        }
    }
    text.len()
}

static CONTEXT: OnceLock<(SharedConfig, Handle)> = OnceLock::new();
static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

enum ChunkLoad {
    Loading { request: u64, abort: AbortHandle },
    Ready(Option<(Vec<i16>, u32)>),
}

enum Phase {
    BetweenChunks,
    Loading { request: u64, abort: AbortHandle },
    Playing(TranscriptPlayer),
}

struct Reading {
    route: Route,
    chunks: SpeechChunks,
    cancelled: Arc<AtomicBool>,
    phase: Phase,
    prefetch: Option<ChunkLoad>,
    on_complete: Box<dyn FnOnce(bool) + Send>,
}

thread_local! {
    static PLAYBACK: RefCell<Option<Reading>> = const { RefCell::new(None) };
}

pub(crate) fn init(config: SharedConfig, runtime: Handle) {
    let _ = CONTEXT.set((config, runtime));
}

pub(crate) fn context() -> Option<&'static (SharedConfig, Handle)> {
    CONTEXT.get()
}

/// A saved host-side route blocks local fallback, even when unavailable.
pub(super) fn selected() -> bool {
    context().is_some_and(|(config, _)| host_selected(&config.read()))
}

fn host_selected(config: &Config) -> bool {
    config.uses_subscription_tts()
        || config.tts_engine == OPENAI_ENGINE
        || config.tts_engine == overlay_backend::zonos::ENGINE
}

pub(super) fn zonos_selected() -> bool {
    context().is_some_and(|(config, _)| config.read().tts_engine == overlay_backend::zonos::ENGINE)
}

pub(super) fn available() -> bool {
    context().is_some_and(|(config, _)| {
        Route::confirmed(&config.read()).is_some_and(|route| route.available())
    })
}

fn decode_wav(bytes: &[u8]) -> Option<(Vec<i16>, u32)> {
    let rate = u32::from_le_bytes(bytes.get(24..28)?.try_into().ok()?);
    let payload = bytes.get(44..)?;
    if payload.is_empty() || payload.len() % 2 != 0 || rate == 0 {
        return None;
    }
    let pcm = payload
        .chunks_exact(2)
        .map(|chunk| i16::from_le_bytes([chunk[0], chunk[1]]))
        .collect();
    Some((pcm, rate))
}

fn playback_speed(rate: i32, multiplier: f32) -> f32 {
    2.0_f32.powf(rate.clamp(-10, 10) as f32 / 10.0) * multiplier
}

fn spawn_chunk(
    route: Route,
    text: String,
    cancelled: Arc<AtomicBool>,
) -> Option<(u64, AbortHandle)> {
    let (config, runtime) = context()?;
    let request = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
    let task = runtime.spawn(async move {
        let pcm = route
            .synthesize(&text, || {
                !cancelled.load(Ordering::Acquire) && route.is_current(&config.read())
            })
            .await
            .as_deref()
            .and_then(decode_wav);
        let _ = slint::invoke_from_event_loop(move || chunk_ready(request, pcm));
    });
    Some((request, task.abort_handle()))
}

impl Reading {
    fn is_current(&self, cfg: &Config) -> bool {
        !self.cancelled.load(Ordering::Acquire) && self.route.is_current(cfg)
    }

    fn queue_next(&mut self) -> bool {
        let Some((config, _)) = context() else {
            return false;
        };
        if !self.is_current(&config.read()) {
            return false;
        }
        let Some(text) = self.chunks.next() else {
            return false;
        };
        let Some((request, abort)) = spawn_chunk(self.route.clone(), text, self.cancelled.clone())
        else {
            return false;
        };
        self.phase = Phase::Loading { request, abort };
        true
    }

    fn start_prefetch(&mut self) {
        if self.prefetch.is_some() || !self.route.prefetch_enabled() {
            return;
        }
        let Some((config, _)) = context() else {
            return;
        };
        if !self.is_current(&config.read()) {
            return;
        }
        let Some(text) = self.chunks.next() else {
            return;
        };
        if let Some((request, abort)) =
            spawn_chunk(self.route.clone(), text, self.cancelled.clone())
        {
            self.prefetch = Some(ChunkLoad::Loading { request, abort });
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Phase::Loading { abort, .. } = &self.phase {
            abort.abort();
        }
        if let Some(ChunkLoad::Loading { abort, .. }) = &self.prefetch {
            abort.abort();
        }
    }

    fn finish(self, success: bool) {
        self.cancel();
        drop(self.phase);
        drop(self.prefetch);
        overlay_backend::tts::set_host_playback_active(false);
        (self.on_complete)(success);
    }
}

pub(super) fn start(
    text: &str,
    expected_engine: Option<&str>,
    on_complete: impl FnOnce(bool) + Send + 'static,
) -> bool {
    let Some((config, _)) = context() else {
        return false;
    };
    let route = {
        let config = config.read();
        let Some(route) = Route::confirmed(&config) else {
            return false;
        };
        if route.requires_unlocked() && changes_locked(&config) {
            return false;
        }
        if expected_engine.is_some_and(|engine| route.engine() != engine) {
            return false;
        }
        route
    };
    if !route.available() {
        return false;
    }
    let (first_limits, limits) = route.chunk_limits();
    let Some(chunks) = SpeechChunks::with_limits(
        overlay_backend::tts::prepare_text(text),
        first_limits,
        limits,
    ) else {
        return false;
    };

    stop();
    overlay_backend::tts::stop();
    let mut reading = Reading {
        route,
        chunks,
        cancelled: Arc::new(AtomicBool::new(false)),
        phase: Phase::BetweenChunks,
        prefetch: None,
        on_complete: Box::new(on_complete),
    };
    if !reading.queue_next() {
        return false;
    }
    PLAYBACK.with_borrow_mut(|state| *state = Some(reading));
    true
}

fn chunk_ready(request: u64, pcm: Option<(Vec<i16>, u32)>) {
    let failed = PLAYBACK.with_borrow_mut(|slot| {
        let reading = slot.as_mut()?;
        let current_loading = matches!(
            &reading.phase,
            Phase::Loading { request: current, .. } if *current == request
        );
        if !current_loading {
            if matches!(
                &reading.prefetch,
                Some(ChunkLoad::Loading { request: current, .. }) if *current == request
            ) {
                reading.prefetch = Some(ChunkLoad::Ready(pcm));
            }
            return None;
        }
        let Some((config, _)) = context() else {
            return slot.take();
        };
        let rate = {
            let cfg = config.read();
            if !reading.is_current(&cfg) {
                return slot.take();
            }
            cfg.tts_rate
        };
        let Some(mut player) = pcm.and_then(|(pcm, rate)| TranscriptPlayer::new(pcm, rate).ok())
        else {
            return slot.take();
        };
        if !reading.is_current(&config.read()) {
            return slot.take();
        }
        let speed = super::SPEAK_SPEED_PERCENT.load(Ordering::Acquire);
        player.set_speed(playback_speed(rate, f32::from(speed) / 100.0));
        overlay_backend::tts::set_host_playback_active(true);
        player.play();
        reading.phase = Phase::Playing(player);
        reading.start_prefetch();
        None
    });
    if let Some(reading) = failed {
        reading.finish(false);
    }
}

pub(super) fn advance() {
    let finished = PLAYBACK.with_borrow_mut(|slot| {
        let reading = slot.as_mut()?;
        if !context().is_some_and(|(config, _)| reading.is_current(&config.read())) {
            return slot.take().map(|reading| (reading, false));
        }
        if super::SPEAK_PAUSED.load(Ordering::Acquire) {
            return None;
        }
        let waiting_for_audio =
            matches!(&reading.phase, Phase::Playing(player) if player.has_queued_audio());
        if waiting_for_audio {
            reading.start_prefetch();
            return None;
        }
        if matches!(&reading.phase, Phase::Loading { .. }) {
            return None;
        }
        reading.phase = Phase::BetweenChunks;
        overlay_backend::tts::set_host_playback_active(false);
        match reading.prefetch.take() {
            Some(ChunkLoad::Ready(Some((pcm, rate)))) => {
                let Some((config, _)) = context() else {
                    return slot.take().map(|reading| (reading, false));
                };
                let cfg_rate = {
                    let cfg = config.read();
                    if !reading.is_current(&cfg) {
                        return slot.take().map(|reading| (reading, false));
                    }
                    cfg.tts_rate
                };
                let Some(mut player) = TranscriptPlayer::new(pcm, rate).ok() else {
                    return slot.take().map(|reading| (reading, false));
                };
                if !reading.is_current(&config.read()) {
                    return slot.take().map(|reading| (reading, false));
                }
                let speed = super::SPEAK_SPEED_PERCENT.load(Ordering::Acquire);
                player.set_speed(playback_speed(cfg_rate, f32::from(speed) / 100.0));
                overlay_backend::tts::set_host_playback_active(true);
                player.play();
                reading.phase = Phase::Playing(player);
                reading.start_prefetch();
                None
            }
            Some(ChunkLoad::Ready(None)) => slot.take().map(|reading| (reading, false)),
            Some(ChunkLoad::Loading { request, abort }) => {
                reading.phase = Phase::Loading { request, abort };
                None
            }
            None => {
                if reading.chunks.is_empty() {
                    return slot.take().map(|reading| (reading, true));
                }
                if !reading.queue_next() {
                    return slot.take().map(|reading| (reading, false));
                }
                None
            }
        }
    });
    if let Some((reading, success)) = finished {
        reading.finish(success);
    }
}

pub(super) fn stop() {
    if let Some(reading) = PLAYBACK.with_borrow_mut(Option::take) {
        reading.cancel();
    }
    overlay_backend::tts::set_host_playback_active(false);
}

pub(super) fn is_loading() -> bool {
    PLAYBACK.with_borrow(|slot| {
        slot.as_ref()
            .is_some_and(|reading| matches!(reading.phase, Phase::Loading { .. }))
    })
}

pub(super) fn is_active() -> bool {
    PLAYBACK.with_borrow(Option::is_some)
}

fn control(f: impl FnOnce(&mut TranscriptPlayer)) -> bool {
    PLAYBACK.with_borrow_mut(|slot| {
        let Some(reading) = slot.as_mut() else {
            return false;
        };
        if let Phase::Playing(player) = &mut reading.phase {
            if player.has_queued_audio() {
                f(player);
            }
        }
        true
    })
}

pub(super) fn set_paused(paused: bool) -> bool {
    PLAYBACK.with_borrow_mut(|slot| {
        let Some(reading) = slot.as_mut() else {
            return false;
        };
        let Phase::Playing(player) = &mut reading.phase else {
            return true;
        };
        if paused {
            player.pause();
            overlay_backend::tts::set_host_playback_active(false);
        } else if player.has_queued_audio() && player.position_ms() < player.total_ms() {
            overlay_backend::tts::set_host_playback_active(true);
            player.play();
        } else {
            reading.phase = Phase::BetweenChunks;
        }
        true
    })
}

pub(super) fn seek(seconds: i32) -> bool {
    control(|player| player.seek_ms(player.position_ms() + i64::from(seconds) * 1000))
}

pub(super) fn set_speed(speed: f32) -> bool {
    control(|player| {
        let rate = context().map_or(0, |(config, _)| config.read().tts_rate);
        player.set_speed(playback_speed(rate, speed));
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

    use super::*;

    fn sample_voice() -> Voice {
        Voice {
            id: "voice/test".into(),
            processor: "Processor A".into(),
        }
    }

    fn chunks_for(text: &str) -> Vec<String> {
        let mut chunks = SpeechChunks::new(text.into()).expect("valid speech input");
        let output = std::iter::from_fn(|| chunks.next()).collect();
        assert!(chunks.is_empty());
        output
    }

    #[test]
    fn chunks_prefer_sentence_then_word_boundaries() {
        let sentence = "Start here!\u{201d}";
        let words = "longword ".repeat(35);
        let chunks = chunks_for(&format!(" {sentence}\n{words}"));
        assert_eq!(chunks[0], sentence);
        assert_eq!(chunks[1], "longword ".repeat(26).trim_end());
        assert_eq!(chunks[2], "longword ".repeat(9).trim_end());

        let words = "да ".repeat(CHUNK_WORDS + 1);
        let chunks = chunks_for(&words);
        assert_eq!(chunks[0].split_whitespace().count(), CHUNK_WORDS);
        assert_eq!(chunks[1], "да");
    }

    #[test]
    fn long_mixed_language_input_keeps_all_words_in_order() {
        let text = "First step.\n  Проверка речи! 次の一文。 Mixed input.\t".repeat(120);
        assert!(text.len() > MAX_TEXT_BYTES);
        let chunks = chunks_for(&text);
        assert!(chunks.len() > 1);
        assert!(chunks.iter().all(|chunk| valid_text(chunk)
            && chunk.chars().count() <= CHUNK_CHARS
            && chunk.split_whitespace().count() <= CHUNK_WORDS));
        let spoken: Vec<_> = chunks
            .iter()
            .flat_map(|chunk| chunk.split_whitespace())
            .collect();
        assert_eq!(spoken, text.split_whitespace().collect::<Vec<_>>());
    }

    #[test]
    fn oversized_unbroken_input_splits_only_at_utf8_boundaries() {
        let text = "界é𐍈".repeat(480);
        assert!(text.len() > MAX_TEXT_BYTES);
        let chunks = chunks_for(&text);
        assert!(chunks
            .iter()
            .all(|chunk| valid_text(chunk) && chunk.chars().count() <= CHUNK_CHARS));
        assert_eq!(chunks.concat(), text);
        assert!(SpeechChunks::new("\n\t ".into()).is_none());
        assert!(SpeechChunks::new("invalid\0text".into()).is_none());
    }

    #[test]
    fn online_selection_never_falls_back_or_switches_providers() {
        let voice = sample_voice();
        let mut config = Config {
            tts_engine: SUBSCRIPTION_TTS_ENGINE.into(),
            tts_voice: voice.id.clone(),
            subscription_tts_processor: voice.processor.clone(),
            ..Config::defaults()
        };
        let subscription = Route::confirmed(&config).expect("confirmed subscription");
        assert!(host_selected(&config));
        let supported = cfg!(any(
            windows,
            target_os = "macos",
            all(target_os = "linux", feature = "remote-ui")
        ));
        assert_eq!(subscription.available(), supported);
        config.deep_lock = true;
        assert!(!subscription.is_current(&config));
        config.deep_lock = false;
        config.subscription_tts_processor.clear();
        assert!(host_selected(&config));
        assert!(Route::confirmed(&config).is_none());
        assert!(!subscription.is_current(&config));

        config.tts_engine = OPENAI_ENGINE.into();
        config.tts_voice = byo::VOICE.into();
        assert!(host_selected(&config));
        assert_eq!(Route::confirmed(&config), Some(Route::OpenAi));
        assert!(!subscription.is_current(&config));
        config.deep_lock = true;
        assert!(!Route::OpenAi.is_current(&config));
        config.deep_lock = false;
        config.tts_voice = "Coral".into();
        assert!(host_selected(&config));
        assert!(Route::confirmed(&config).is_none());
        assert!(!Route::OpenAi.is_current(&config));
        config.tts_engine = "piper".into();
        assert!(!host_selected(&config));
        assert!(!Route::OpenAi.is_current(&config));
    }

    #[test]
    fn zonos_selection_confirms_exact_voice_and_ignores_deep_lock() {
        let mut config = Config {
            tts_engine: overlay_backend::zonos::ENGINE.into(),
            tts_voice: overlay_backend::zonos::VOICE.into(),
            deep_lock: true,
            ..Config::defaults()
        };
        assert!(host_selected(&config));
        let route = Route::confirmed(&config).expect("confirmed zonos");
        assert_eq!(route, Route::Zonos);
        assert_eq!(route.engine(), overlay_backend::zonos::ENGINE);
        assert!(!route.requires_unlocked());
        assert!(route.prefetch_enabled());
        assert!(!Route::OpenAi.prefetch_enabled());
        assert_eq!(
            route.is_current(&config),
            overlay_backend::zonos::installed()
        );

        config.tts_voice = "zonos:other".into();
        assert!(host_selected(&config));
        assert!(Route::confirmed(&config).is_none());
        assert!(!route.is_current(&config));

        config.tts_voice = overlay_backend::zonos::VOICE.into();
        config.tts_engine = "piper".into();
        assert!(!host_selected(&config));
        assert!(Route::confirmed(&config).is_none());
    }

    #[test]
    fn zonos_chunks_keep_first_short_and_rest_bounded() {
        let (first, rest) = Route::Zonos.chunk_limits();
        let text = "один два три четыре пять шесть семь восемь девять десять \
                    одиннадцать двенадцать тринадцать четырнадцать пятнадцать \
                    шестнадцать семнадцать восемнадцать девятнадцать двадцать "
            .repeat(3);
        let mut chunks = SpeechChunks::with_limits(text.clone(), first, rest).expect("valid text");
        let first_chunk = chunks.next().expect("first chunk");
        assert!(first_chunk.chars().count() <= ZONOS_FIRST_CHUNK_CHARS);
        assert!(first_chunk.split_whitespace().count() <= ZONOS_FIRST_CHUNK_WORDS);
        let second = chunks.next().expect("second chunk");
        assert!(second.chars().count() <= ZONOS_CHUNK_CHARS);
        assert!(second.split_whitespace().count() <= ZONOS_CHUNK_WORDS);
        let all: Vec<String> = std::iter::once(first_chunk)
            .chain(std::iter::once(second))
            .chain(std::iter::from_fn(|| chunks.next()))
            .collect();
        let spoken: Vec<_> = all
            .iter()
            .flat_map(|chunk| chunk.split_whitespace())
            .collect();
        assert_eq!(spoken, text.split_whitespace().collect::<Vec<_>>());
    }

    #[test]
    fn decode_wav_reads_the_zonos_44_byte_header_and_mono_pcm16() {
        let mut bytes = vec![0u8; 44];
        bytes[24..28].copy_from_slice(&44_100u32.to_le_bytes());
        bytes.extend_from_slice(&100i16.to_le_bytes());
        bytes.extend_from_slice(&(-100i16).to_le_bytes());
        let (pcm, rate) = decode_wav(&bytes).expect("wav");
        assert_eq!(rate, 44_100);
        assert_eq!(pcm, vec![100, -100]);
    }

    #[test]
    fn requires_explicit_engine_and_both_saved_fields() {
        let voice = sample_voice();
        let mut config = Config {
            tts_voice: voice.id.clone(),
            subscription_tts_processor: voice.processor.clone(),
            ..Config::defaults()
        };
        for engine in ["piper", "tera", "Subscription", "subscription "] {
            config.tts_engine = engine.into();
            assert_eq!(Voice::confirmed(&config), None);
        }
        config.tts_engine = "subscription".into();
        assert_eq!(Voice::confirmed(&config), Some(voice.clone()));
        config.subscription_tts_processor.clear();
        assert_eq!(Voice::confirmed(&config), None);
        assert!(!voice.is_current(&config));
    }

    #[test]
    fn a_stale_or_deep_locked_selection_cannot_be_committed() {
        let mut config = Config::defaults();
        let snapshot = SavedSelection::capture(&config).expect("unlocked selection");
        config.deep_lock = true;
        assert!(SavedSelection::capture(&config).is_none());
        let config = config::shared_from(config);
        assert!(!VerifiedVoice(sample_voice()).persist(&config, &snapshot));
        config.write().deep_lock = false;
        config.write().tts_voice = "other".into();
        assert!(!VerifiedVoice(sample_voice()).persist(&config, &snapshot));
        assert_eq!(config.read().tts_voice, "other");
    }

    #[test]
    fn only_exact_tts_id_and_processor_are_authorized() {
        let voice = sample_voice();
        let entry = Speech {
            id: voice.id.clone(),
            name: "Test voice".into(),
            processor: voice.processor.clone(),
        };
        let mut catalogue = Capabilities {
            answers: vec![],
            stt: vec![entry.clone()],
            tts: vec![],
        };
        assert!(!voice.granted_by(&catalogue));
        catalogue.tts.push(entry);
        assert!(voice.granted_by(&catalogue));
        catalogue.tts[0].processor = "Processor B".into();
        assert!(!voice.granted_by(&catalogue));
        catalogue.tts[0].processor = voice.processor.clone();
        catalogue.tts[0].id = "voice/other".into();
        assert!(!voice.granted_by(&catalogue));
    }

    #[tokio::test]
    async fn invalid_input_and_cancelled_requests_never_require_a_catalogue() {
        let voice = sample_voice();
        for text in [" ".to_string(), "\u{0}sample".to_string(), "ø".repeat(2049)] {
            assert!(voice.synthesize(&text, || unreachable!()).await.is_none());
        }
        assert!(voice.synthesize(SAMPLE, || false).await.is_none());
        assert!(Route::OpenAi.synthesize(SAMPLE, || false).await.is_none());
    }
}
