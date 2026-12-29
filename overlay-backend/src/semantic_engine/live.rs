//! Session-local detection and question storage; never sends an answer request.

use super::{
    analyze_rules, hybrid_step, Analysis, AnalysisInput, HybridStep, OpenTileSummary, Question,
    ReviewReason, Segment, SemanticEngine, SemanticSource, SuggestedTarget, TermNormalizer,
    MAX_INPUT_BYTES,
};
use crate::audio::AudioSource;
use crate::config::Config;
use crate::semantic_install;
use crate::stt::{FlushReason, TranscriptEvent};
use anyhow::Result;
use parking_lot::Mutex;
use std::collections::{BTreeSet, VecDeque};
use std::future::{pending, Future};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch, MutexGuard, Notify};
use tokio::task::JoinHandle;
use tokio::time::Instant;

pub const INCOMPLETE_REVIEW_TIMEOUT: Duration = Duration::from_secs(6);
const PAUSE_RECHECK: Duration = Duration::from_millis(1200);
const BACKOFF: [Duration; 3] = [
    Duration::from_secs(15),
    Duration::from_secs(30),
    Duration::from_secs(60),
];
const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const CHILD_POLL_INTERVAL: Duration = Duration::from_secs(1);
const PENDING_LIMIT: usize = 32;
const RECENT_LIMIT: usize = 64;
const QUESTION_LIMIT: usize = 32;
const CONTEXT_LIMIT: usize = 6;
const TURN_LIMIT: usize = 6;
const SEGMENT_BYTES: usize = 4096;

static MODEL_SLOT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, Clone)]
pub enum LiveDetectorKind {
    RulesOnly,
    RulesFallback,
    LocalModel {
        executable: PathBuf,
        model: PathBuf,
        expected_patched_sha256: String,
        threads: usize,
        gpu_offload: bool,
    },
}

pub struct LiveOptions {
    /// Only queue delivery offers the user an existing conversation.
    pub route_ready_questions: bool,
    pub detector: LiveDetectorKind,
    pub trigger_keywords: String,
    pub meeting_context: String,
}

impl LiveOptions {
    /// Missing or unverified assets leave the question queue usable with rules.
    pub fn from_config(config: &Config, threads: usize) -> Self {
        let model_detector = || {
            use super::models::ModelTier;
            let tier = ModelTier::from_setting(&config.semantic_model_tier)?;
            let installed = semantic_install::installed_model_candidate(tier)?;
            Some(LiveDetectorKind::LocalModel {
                executable: semantic_install::resolve_llama_server()?,
                model: installed.model,
                expected_patched_sha256: installed.patched_sha256,
                threads,
                gpu_offload: config.semantic_resolved_gpu_offload(),
            })
        };
        let detector = if config.semantic_uses_local_model() {
            model_detector().unwrap_or(LiveDetectorKind::RulesFallback)
        } else {
            LiveDetectorKind::RulesOnly
        };
        Self {
            route_ready_questions: config.semantic_uses_question_queue(),
            detector,
            trigger_keywords: config.trigger_keywords.clone(),
            meeting_context: config.meeting_context.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveStatus {
    RulesOnly,
    Loading,
    Ready,
    Fallback,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LiveMetrics {
    pub dropped: u64,
    pub duplicates: u64,
    pub analyses: u64,
    pub fallbacks: u64,
    pub errors: u64,
    pub restart_attempts: u64,
}

#[derive(Debug, Clone)]
pub struct QuestionPreview {
    pub id: u64,
    pub question: Question,
    pub answered_tile_number: Option<i32>,
    pub dismissed: bool,
}

#[derive(Debug, Clone)]
pub struct SelectedQuestion {
    pub preview: QuestionPreview,
    pub target_segments: Arc<[Segment]>,
    pub context_segments: Arc<[Segment]>,
}

pub struct LiveSnapshot {
    pub status: LiveStatus,
    pub metrics: LiveMetrics,
    pub waiting_for_continuation: bool,
    pub questions: Vec<QuestionPreview>,
    pub review_only_questions: Vec<QuestionPreview>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionSource {
    RulesFast,
    AfterPause,
    TDecision,
    RulesFallback,
}

impl DecisionSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::AfterPause => "rules_after_pause",
            Self::RulesFast => "rules_fast",
            Self::TDecision => "t_decision",
            Self::RulesFallback => "rules_fallback",
        }
    }
}

/// A bounded, single-consumer stream. Unlike a watch snapshot, a decision
/// is delivered once, even when tiles close or the queue UI refreshes.
#[derive(Debug)]
pub struct LiveDecision {
    pub epoch: u64,
    pub source: SemanticSource,
    pub detector: DecisionSource,
    pub text: String,
    pub ready: Vec<String>,
}

struct Ingress {
    segment: Segment,
    speech_end_ts_ms: u64,
    flush_reason: FlushReason,
    detect: bool,
    arrived: Instant,
}

struct SharedState {
    decisions: Option<mpsc::Sender<LiveDecision>>,
    epoch: u64,
    status: LiveStatus,
    metrics: LiveMetrics,
    recent_ids: VecDeque<u64>,
    pending: VecDeque<Ingress>,
    open_tiles: Vec<OpenTileSummary>,
    questions: VecDeque<SelectedQuestion>,
    next_question_id: u64,
    waiting_for_continuation: bool,
}

impl SharedState {
    fn new(status: LiveStatus) -> Self {
        Self {
            decisions: None,
            epoch: 0,
            status,
            metrics: LiveMetrics::default(),
            recent_ids: VecDeque::new(),
            pending: VecDeque::new(),
            open_tiles: Vec::new(),
            questions: VecDeque::new(),
            next_question_id: 1,
            waiting_for_continuation: false,
        }
    }

    fn report(&mut self, input: &AnalysisInput, detector: DecisionSource, ready: Vec<String>) {
        if let (Some(tx), Some(first)) = (&self.decisions, input.target.first()) {
            let item = LiveDecision {
                epoch: self.epoch,
                source: first.source,
                detector,
                text: input.original(),
                ready,
            };
            if tx.try_send(item).is_err() {
                self.metrics.dropped += 1;
            }
        }
    }

    fn publish(&mut self, mut analysis: Analysis) {
        let target_segments: Arc<[_]> = analysis.target_segments.into();
        let context_segments: Arc<[_]> = analysis.context_segments.into();
        for mut question in analysis
            .questions
            .drain(..)
            .chain(analysis.review_only_questions)
        {
            self.check_current_tile(&mut question);
            let preview = QuestionPreview {
                id: self.next_question_id,
                question,
                answered_tile_number: None,
                dismissed: false,
            };
            self.next_question_id = self.next_question_id.saturating_add(1);
            if self.questions.len() >= QUESTION_LIMIT {
                self.questions.pop_front();
                self.metrics.dropped += 1;
            }
            self.questions.push_back(SelectedQuestion {
                preview,
                target_segments: target_segments.clone(),
                context_segments: context_segments.clone(),
            });
        }
    }

    fn check_current_tile(&self, question: &mut Question) {
        if let SuggestedTarget::Tile {
            tile_id,
            convo_id,
            probability,
            ..
        } = question.suggested_target
        {
            if !self
                .open_tiles
                .iter()
                .any(|tile| tile.tile_id == tile_id && tile.convo_id == convo_id)
            {
                question.suggested_target = SuggestedTarget::Unresolved { probability };
            }
        }
    }
}

pub struct LiveSemanticSession {
    state: Arc<Mutex<SharedState>>,
    wake: Arc<Notify>,
    updated: watch::Sender<()>,
    task: JoinHandle<()>,
}

impl LiveSemanticSession {
    pub fn start(options: LiveOptions) -> Self {
        Self::spawn(options, None)
    }

    pub fn start_observed(options: LiveOptions) -> (Self, mpsc::Receiver<LiveDecision>) {
        let (tx, rx) = mpsc::channel(PENDING_LIMIT);
        (Self::spawn(options, Some(tx)), rx)
    }

    pub fn is_current(&self, epoch: u64) -> bool {
        self.state.lock().epoch == epoch
    }

    fn spawn(options: LiveOptions, decisions: Option<mpsc::Sender<LiveDecision>>) -> Self {
        let status = match options.detector {
            LiveDetectorKind::RulesOnly => LiveStatus::RulesOnly,
            LiveDetectorKind::RulesFallback => LiveStatus::Fallback,
            LiveDetectorKind::LocalModel { .. } => LiveStatus::Loading,
        };
        let mut shared = SharedState::new(status);
        shared.decisions = decisions;
        let state = Arc::new(Mutex::new(shared));
        let wake = Arc::new(Notify::new());
        let (updated, _) = watch::channel(());
        let task = tokio::spawn(run(options, state.clone(), wake.clone(), updated.clone()));
        Self {
            state,
            wake,
            updated,
            task,
        }
    }

    /// A speaker excluded from detection can still contribute context.
    pub fn submit(&self, event: TranscriptEvent, detect: bool) {
        let mut text = event.text;
        text.truncate(text.floor_char_boundary(SEGMENT_BYTES));
        if text.trim().is_empty() {
            return;
        }
        let mut state = self.state.lock();
        if state.recent_ids.contains(&event.segment_id) {
            state.metrics.duplicates += 1;
            return;
        }
        if state.recent_ids.len() == RECENT_LIMIT {
            state.recent_ids.pop_front();
        }
        state.recent_ids.push_back(event.segment_id);
        if state.pending.len() == PENDING_LIMIT {
            state.pending.pop_front();
            state.metrics.dropped += 1;
        }
        state.pending.push_back(Ingress {
            segment: Segment {
                id: event.segment_id,
                source: match event.source {
                    AudioSource::Mic => SemanticSource::Mic,
                    AudioSource::System => SemanticSource::System,
                },
                timestamp_ms: event.timestamp_ms,
                text,
            },
            speech_end_ts_ms: event.speech_end_ts_ms.max(event.timestamp_ms),
            flush_reason: event.flush_reason,
            detect,
            arrived: Instant::now(),
        });
        state
            .pending
            .make_contiguous()
            .sort_by_key(|item| item.segment.id);
        drop(state);
        self.wake.notify_one();
    }

    pub fn set_open_tiles(&self, mut tiles: Vec<OpenTileSummary>) {
        tiles.sort_by_key(|tile| std::cmp::Reverse(tile.last_updated_ms));
        let mut seen = BTreeSet::new();
        tiles.retain(|tile| seen.insert(tile.tile_id));
        for tile in &mut tiles {
            tile.title.truncate(tile.title.floor_char_boundary(512));
            tile.excerpt
                .truncate(tile.excerpt.floor_char_boundary(1024));
        }
        self.state.lock().open_tiles = tiles;
        self.updated.send_replace(());
    }

    /// Invalidate queued and in-flight results when the host pauses capture or changes gates.
    pub fn invalidate_pending(&self) {
        let mut state = self.state.lock();
        state.epoch = state.epoch.wrapping_add(1);
        state.pending.clear();
        state.waiting_for_continuation = false;
        drop(state);
        self.wake.notify_one();
        self.updated.send_replace(());
    }

    pub fn updates(&self) -> watch::Receiver<()> {
        self.updated.subscribe()
    }

    pub fn snapshot(&self) -> LiveSnapshot {
        let state = self.state.lock();
        let (questions, review_only_questions) = state
            .questions
            .iter()
            .map(|stored| {
                let mut preview = stored.preview.clone();
                state.check_current_tile(&mut preview.question);
                preview
            })
            .partition(|preview| preview.question.review_reasons.is_empty());
        LiveSnapshot {
            status: state.status,
            metrics: state.metrics,
            waiting_for_continuation: state.waiting_for_continuation,
            questions,
            review_only_questions,
        }
    }

    pub fn select(&self, id: u64) -> Option<SelectedQuestion> {
        let state = self.state.lock();
        let mut question = state
            .questions
            .iter()
            .find(|entry| entry.preview.id == id && !entry.preview.dismissed)?
            .clone();
        state.check_current_tile(&mut question.preview.question);
        Some(question)
    }

    pub fn mark_answered(&self, id: u64, tile_number: i32) -> bool {
        self.update_question(id, |question| {
            question.answered_tile_number = Some(tile_number)
        })
    }

    pub fn dismiss(&self, id: u64) -> bool {
        self.update_question(id, |question| question.dismissed = true)
    }

    fn update_question(&self, id: u64, update: impl FnOnce(&mut QuestionPreview)) -> bool {
        let mut state = self.state.lock();
        let Some(entry) = state
            .questions
            .iter_mut()
            .find(|entry| entry.preview.id == id && !entry.preview.dismissed)
        else {
            return false;
        };
        update(&mut entry.preview);
        drop(state);
        self.updated.send_replace(());
        true
    }
}

impl Drop for LiveSemanticSession {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct OpenTurn {
    recheck: Option<Analysis>,
    input: AnalysisInput,
    speech_end_ts_ms: u64,
    deadline: Instant,
}

#[derive(Default)]
struct TranscriptBuffer {
    epoch: u64,
    history: Vec<Segment>,
    open: [Option<OpenTurn>; 2],
    latest_ts: [u64; 2],
}

fn source_index(source: SemanticSource) -> usize {
    usize::from(source == SemanticSource::System)
}

impl TranscriptBuffer {
    fn remember(&mut self, segments: impl IntoIterator<Item = Segment>) {
        self.history.extend(segments);
        self.history.sort_by_key(|seg| (seg.timestamp_ms, seg.id));
        if self.history.len() > CONTEXT_LIMIT {
            self.history.drain(..self.history.len() - CONTEXT_LIMIT);
        }
    }

    fn prepare(&mut self, item: Ingress) -> (Option<Work>, Option<OpenTurn>) {
        let index = source_index(item.segment.source);
        if !item.detect || item.segment.timestamp_ms < self.latest_ts[index] {
            self.remember([item.segment]);
            return (None, None);
        }
        self.latest_ts[index] = item.segment.timestamp_ms;
        let mut displaced = self.open[index].take();
        let (mut target, mut context) = if displaced.as_ref().is_some_and(|turn| {
            turn.deadline >= item.arrived
                && turn.input.target.len() < TURN_LIMIT
                && item
                    .segment
                    .timestamp_ms
                    .saturating_sub(turn.speech_end_ts_ms)
                    <= INCOMPLETE_REVIEW_TIMEOUT.as_millis() as u64
        }) {
            displaced
                .take()
                .map(|turn| (turn.input.target, turn.input.context))
                .unwrap_or_default()
        } else {
            (
                Vec::new(),
                self.history
                    .iter()
                    .filter(|seg| seg.timestamp_ms <= item.segment.timestamp_ms)
                    .cloned()
                    .collect(),
            )
        };
        target.push(item.segment);
        let mut context_budget =
            MAX_INPUT_BYTES.saturating_sub(target.iter().map(|seg| seg.text.len()).sum());
        let keep = context
            .iter()
            .rev()
            .take_while(|seg| {
                if seg.text.len() > context_budget {
                    return false;
                }
                context_budget -= seg.text.len();
                true
            })
            .count();
        context.drain(..context.len() - keep);
        (
            Some(Work {
                input: AnalysisInput { context, target },
                speech_end_ts_ms: item.speech_end_ts_ms,
                flush_reason: item.flush_reason,
            }),
            displaced,
        )
    }

    fn hold(&mut self, work: Work, recheck: Option<Analysis>) {
        if let Some(index) = work
            .input
            .target
            .first()
            .map(|seg| source_index(seg.source))
        {
            self.open[index] = Some(OpenTurn {
                input: work.input,
                speech_end_ts_ms: work.speech_end_ts_ms,
                deadline: Instant::now()
                    + if recheck.is_some() {
                        PAUSE_RECHECK
                    } else {
                        INCOMPLETE_REVIEW_TIMEOUT
                    },
                recheck,
            });
        }
    }

    fn continuation_pending(&self, state: &SharedState, index: usize, turn: &OpenTurn) -> bool {
        turn.input.target.len() < TURN_LIMIT
            && state.pending.iter().any(|item| {
                item.detect
                    && source_index(item.segment.source) == index
                    && item.arrived <= turn.deadline
                    && item.segment.timestamp_ms >= self.latest_ts[index]
                    && item
                        .segment
                        .timestamp_ms
                        .saturating_sub(turn.speech_end_ts_ms)
                        <= INCOMPLETE_REVIEW_TIMEOUT.as_millis() as u64
            })
    }

    fn expire(&mut self, state: &mut SharedState, now: Instant) -> bool {
        let mut expired = false;
        for index in 0..self.open.len() {
            if self.open[index].as_ref().is_some_and(|turn| {
                turn.deadline <= now && !self.continuation_pending(state, index, turn)
            }) {
                if let Some(turn) = self.open[index].take() {
                    self.finish_turn(state, turn);
                    expired = true;
                }
            }
        }
        expired
    }

    fn finish_turn(&mut self, state: &mut SharedState, turn: OpenTurn) {
        let input = turn.input;
        // A continuation would have consumed the turn in prepare(). Only
        // now, after silence, may the alternate decision be delivered.
        if let Some(analysis) = turn.recheck {
            let ready = analysis.questions.iter().map(|q| q.text.clone()).collect();
            state.report(&input, DecisionSource::AfterPause, ready);
            state.publish(analysis);
            self.remember(input.target);
            return;
        }
        let text = input.original();
        if crate::runtime::looks_like_real_speech(&text) {
            let suggested_target = SuggestedTarget::Unresolved { probability: 1.0 };
            let question = Question {
                text,
                source_segment_ids: input.target.iter().map(|seg| seg.id).collect(),
                review_reasons: vec![ReviewReason::IncompleteTimeout],
                suggested_target: suggested_target.clone(),
            };
            state.publish(Analysis {
                intent: super::Intent::Incomplete,
                answer_probability: 0.0,
                is_complete: false,
                suggested_target,
                questions: Vec::new(),
                review_only_questions: vec![question],
                target_segments: input.target.clone(),
                context_segments: Vec::new(),
            });
        }
        self.remember(input.target);
    }

    fn deadline(&self, state: &SharedState) -> Option<Instant> {
        self.open
            .iter()
            .enumerate()
            .filter_map(|(index, turn)| {
                turn.as_ref()
                    .filter(|turn| !self.continuation_pending(state, index, turn))
                    .map(|turn| turn.deadline)
            })
            .min()
    }
}

struct Work {
    input: AnalysisInput,
    speech_end_ts_ms: u64,
    flush_reason: FlushReason,
}

struct Resident {
    engine: SemanticEngine,
    _permit: MutexGuard<'static, ()>,
}

type Job<Output> = Pin<Box<dyn Future<Output = Output> + Send>>;

async fn poll_job<Output>(job: &mut Option<Job<Output>>) -> Output {
    match job {
        Some(job) => job.await,
        None => pending().await,
    }
}

async fn wait_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => pending().await,
    }
}

fn launch(detector: LiveDetectorKind) -> Job<Result<Resident>> {
    Box::pin(async move {
        let LiveDetectorKind::LocalModel {
            executable,
            model,
            expected_patched_sha256,
            threads,
            gpu_offload,
        } = detector
        else {
            anyhow::bail!("no local semantic model selected");
        };
        let permit = MODEL_SLOT.lock().await;
        let engine = SemanticEngine::start(
            &executable,
            &model,
            &expected_patched_sha256,
            threads,
            gpu_offload,
            STARTUP_TIMEOUT,
        )
        .await?;
        Ok(Resident {
            engine,
            _permit: permit,
        })
    })
}

#[derive(Default)]
struct Recovery {
    attempts: usize,
    retry_at: Option<Instant>,
}

impl Recovery {
    fn failed(&mut self, state: &mut SharedState) {
        state.status = LiveStatus::Fallback;
        state.metrics.errors += 1;
        self.retry_at = BACKOFF
            .get(self.attempts)
            .map(|delay| Instant::now() + *delay);
    }

    fn start_retry(&mut self, state: &mut SharedState) {
        self.retry_at = None;
        self.attempts += 1;
        state.metrics.restart_attempts += 1;
    }
}

type Completed = (Resident, u64, Work, Result<Analysis>);

async fn run(
    options: LiveOptions,
    shared: Arc<Mutex<SharedState>>,
    wake: Arc<Notify>,
    updated: watch::Sender<()>,
) {
    let normalizer = Arc::new(TermNormalizer::new(
        &options.trigger_keywords,
        &options.meeting_context,
    ));
    let trigger_keywords: Arc<str> = options.trigger_keywords.into();
    let mut buffer = TranscriptBuffer::default();
    let mut recovery = Recovery::default();
    let mut startup = matches!(options.detector, LiveDetectorKind::LocalModel { .. })
        .then(|| launch(options.detector.clone()));
    let mut inference: Option<Job<Completed>> = None;
    let mut resident: Option<Resident> = None;
    let mut child_poll_at = Instant::now() + CHILD_POLL_INTERVAL;

    loop {
        let continuation_deadline = {
            let mut state = shared.lock();
            if state.epoch != buffer.epoch {
                buffer = TranscriptBuffer {
                    epoch: state.epoch,
                    ..TranscriptBuffer::default()
                };
            }
            let now = Instant::now();
            if recovery.retry_at.is_some_and(|deadline| deadline <= now) {
                recovery.start_retry(&mut state);
                startup = Some(launch(options.detector.clone()));
                updated.send_replace(());
            }
            if now >= child_poll_at {
                child_poll_at = now + CHILD_POLL_INTERVAL;
                if resident
                    .as_mut()
                    .is_some_and(|model| !model.engine.is_running())
                {
                    resident = None;
                    recovery.failed(&mut state);
                    updated.send_replace(());
                }
            }
            let mut changed = buffer.expire(&mut state, now);
            if inference.is_none() {
                while let Some(item) = state.pending.pop_front() {
                    let (work, displaced) = buffer.prepare(item);
                    if let Some(turn) = displaced {
                        buffer.finish_turn(&mut state, turn);
                        changed = true;
                    }
                    let Some(work) = work else { continue };
                    changed = true;
                    let forced = work.flush_reason == FlushReason::MaxDuration;
                    let step = hybrid_step(&work.input, forced, &normalizer);
                    if step == HybridStep::Hold {
                        state.report(&work.input, DecisionSource::RulesFast, vec![]);
                        buffer.hold(work, None);
                    } else if step == HybridStep::Context {
                        state.report(&work.input, DecisionSource::RulesFast, vec![]);
                        buffer.remember(work.input.target);
                    } else if state.status == LiveStatus::RulesOnly
                        || (step == HybridStep::Ready
                            && (!options.route_ready_questions
                                || state.open_tiles.is_empty()
                                || resident.is_none()))
                    {
                        publish_rules(
                            &mut buffer,
                            &mut state,
                            work,
                            &trigger_keywords,
                            &normalizer,
                            false,
                        );
                    } else if let Some(mut model) = resident.take() {
                        let tiles = state.open_tiles
                            [..state.open_tiles.len().min(super::MAX_TILE_CANDIDATES)]
                            .to_vec();
                        let normalizer = normalizer.clone();
                        let epoch = state.epoch;
                        let keywords = trigger_keywords.clone();
                        let queue = options.route_ready_questions;
                        inference = Some(Box::pin(async move {
                            let analysis = if queue {
                                model
                                    .engine
                                    .analyze_queue(
                                        &work.input,
                                        &tiles,
                                        &normalizer,
                                        &keywords,
                                        step,
                                    )
                                    .await
                            } else {
                                model.engine.analyze(&work.input, &tiles, &normalizer).await
                            };
                            (model, epoch, work, analysis)
                        }));
                        break;
                    } else {
                        publish_rules(
                            &mut buffer,
                            &mut state,
                            work,
                            &trigger_keywords,
                            &normalizer,
                            true,
                        );
                    }
                }
            }
            if changed {
                state.waiting_for_continuation = buffer.open.iter().any(Option::is_some);
                updated.send_replace(());
            }
            buffer.deadline(&state)
        };

        let next_deadline = [
            continuation_deadline,
            recovery.retry_at,
            resident.as_ref().map(|_| child_poll_at),
        ]
        .into_iter()
        .flatten()
        .min();
        tokio::select! {
            _ = wake.notified() => {},
            _ = wait_until(next_deadline) => {},
            result = poll_job(&mut startup) => {
                startup = None;
                let mut state = shared.lock();
                match result {
                    Ok(model) => {
                        resident = Some(model);
                        state.status = LiveStatus::Ready;
                    }
                    Err(_) => recovery.failed(&mut state),
                }
                updated.send_replace(());
            }
            (mut model, epoch, work, result) = poll_job(&mut inference) => {
                inference = None;
                let mut state = shared.lock();
                if model.engine.is_running() {
                    resident = Some(model);
                } else {
                    drop(model);
                    recovery.failed(&mut state);
                }
                if state.epoch == epoch {
                    match result {
                        Ok(analysis) => {
                            state.metrics.analyses += 1;
                            if resident.is_some() { recovery.attempts = 0; }
                            apply_analysis(&mut buffer, &mut state, work, analysis, DecisionSource::TDecision);
                        }
                        Err(_) => publish_rules(&mut buffer, &mut state, work, &trigger_keywords, &normalizer, true),
                    }
                    state.waiting_for_continuation = buffer.open.iter().any(Option::is_some);
                }
                updated.send_replace(());
            }
        }
    }
}

fn apply_analysis(
    buffer: &mut TranscriptBuffer,
    state: &mut SharedState,
    work: Work,
    analysis: Analysis,
    detector: DecisionSource,
) {
    if detector == DecisionSource::TDecision && work.flush_reason == FlushReason::Silence {
        if let Some(recheck) = super::after_pause(&work.input, &analysis) {
            buffer.hold(work, Some(recheck));
            return;
        }
    }
    let ready = analysis
        .questions
        .iter()
        .filter(|q| {
            analysis.is_complete
                && q.review_reasons.is_empty()
                && detector != DecisionSource::RulesFallback
        })
        .map(|q| q.text.clone())
        .collect();
    state.report(&work.input, detector, ready);
    if analysis.is_complete {
        buffer.remember(work.input.target);
        state.publish(analysis);
    } else {
        buffer.hold(work, None);
    }
}

fn publish_rules(
    buffer: &mut TranscriptBuffer,
    state: &mut SharedState,
    work: Work,
    trigger_keywords: &str,
    normalizer: &TermNormalizer,
    fallback: bool,
) {
    if fallback {
        state.metrics.fallbacks += 1;
    }
    if let Ok(mut analysis) =
        analyze_rules(&work.input, &state.open_tiles, trigger_keywords, normalizer)
    {
        if fallback {
            analysis
                .review_only_questions
                .append(&mut analysis.questions);
            for question in &mut analysis.review_only_questions {
                question.review_reasons.push(ReviewReason::RuleFallback);
            }
        }
        apply_analysis(
            buffer,
            state,
            work,
            analysis,
            if fallback {
                DecisionSource::RulesFallback
            } else {
                DecisionSource::RulesFast
            },
        );
    } else {
        buffer.remember(work.input.target);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn options(detector: LiveDetectorKind) -> LiveOptions {
        LiveOptions {
            route_ready_questions: true,
            detector,
            trigger_keywords: String::new(),
            meeting_context: String::new(),
        }
    }

    fn event(segment_id: u64, text: &str, flush_reason: FlushReason) -> TranscriptEvent {
        TranscriptEvent {
            segment_id,
            text: text.into(),
            source: AudioSource::System,
            timestamp_ms: segment_id * 1000,
            speech_end_ts_ms: segment_id * 1000 + 800,
            flush_reason,
        }
    }

    async fn until(
        session: &LiveSemanticSession,
        timeout: Duration,
        predicate: impl Fn(&LiveSnapshot) -> bool,
    ) -> LiveSnapshot {
        let mut updates = session.updates();
        tokio::time::timeout(timeout, async {
            loop {
                let snapshot = session.snapshot();
                if predicate(&snapshot) {
                    return snapshot;
                }
                updates.changed().await.unwrap();
            }
        })
        .await
        .unwrap()
    }

    fn fragment(id: u64, text: &str) -> Ingress {
        Ingress {
            segment: Segment {
                id,
                source: SemanticSource::System,
                timestamp_ms: id * 1000,
                text: text.into(),
            },
            speech_end_ts_ms: id * 1000 + 800,
            flush_reason: FlushReason::Silence,
            arrived: Instant::now(),
            detect: true,
        }
    }

    fn hold_example(buffer: &mut TranscriptBuffer, state: &mut SharedState) {
        let work = buffer
            .prepare(fragment(1, "Можете привести конкретный пример"))
            .0
            .unwrap();
        let initial = super::super::route(
            super::super::RoutingMode::Hybrid,
            &work.input,
            &[],
            super::super::Intent::Incomplete,
            0.4,
            SuggestedTarget::NewTile { probability: 1.0 },
        );
        apply_analysis(buffer, state, work, initial, DecisionSource::TDecision);
    }

    #[test]
    fn quiet_recheck_fires_once_only_after_silence() {
        let mut buffer = TranscriptBuffer::default();
        let mut state = SharedState::new(LiveStatus::Ready);
        let (tx, mut rx) = mpsc::channel(4);
        state.decisions = Some(tx);
        hold_example(&mut buffer, &mut state);
        let deadline = buffer.deadline(&state).unwrap();
        assert!(!buffer.expire(&mut state, deadline - Duration::from_millis(1)));
        assert!(state.questions.is_empty() && rx.try_recv().is_err());
        assert!(buffer.expire(&mut state, deadline));
        let result = rx.try_recv().unwrap();
        assert_eq!(result.detector, DecisionSource::AfterPause);
        assert_eq!(result.ready, ["Можете привести конкретный пример"]);
        assert!(!buffer.expire(&mut state, deadline + INCOMPLETE_REVIEW_TIMEOUT));
        assert_eq!(state.questions.len(), 1);
        assert_eq!(buffer.history.len(), 1);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn queued_continuation_cancels_recheck_even_if_processing_is_late() {
        let mut buffer = TranscriptBuffer::default();
        let mut state = SharedState::new(LiveStatus::Ready);
        hold_example(&mut buffer, &mut state);
        let deadline = buffer.deadline(&state).unwrap();
        state
            .pending
            .push_back(fragment(2, "из последнего проекта?"));
        assert!(!buffer.expire(&mut state, deadline + Duration::from_secs(2)));
        let (joined, displaced) = buffer.prepare(state.pending.pop_front().unwrap());
        assert!(displaced.is_none());
        assert_eq!(joined.unwrap().input.target.len(), 2);
        assert!(state.questions.is_empty() && buffer.history.is_empty());
        assert!(buffer.deadline(&state).is_none());
    }

    #[test]
    fn only_queue_delivery_requests_a_destination() {
        let mut config = Config::default();
        assert!(!LiveOptions::from_config(&config, 2).route_ready_questions);
        config.semantic_output_mode = "question_queue".into();
        assert!(LiveOptions::from_config(&config, 2).route_ready_questions);
    }

    #[tokio::test]
    #[ignore = "requires T_DECISION_TEST_SERVER and T_DECISION_TEST_MODEL (prepared 0.8B)"]
    async fn live_queue_selects_the_matching_conversation_once() {
        let (session, mut rx) =
            LiveSemanticSession::start_observed(options(LiveDetectorKind::LocalModel {
                executable: std::env::var_os("T_DECISION_TEST_SERVER").unwrap().into(),
                model: std::env::var_os("T_DECISION_TEST_MODEL").unwrap().into(),
                expected_patched_sha256: super::super::models::SMALL_MODEL.patched_sha256.into(),
                threads: 2,
                gpu_offload: true,
            }));
        until(&session, STARTUP_TIMEOUT, |s| s.status == LiveStatus::Ready).await;
        let bus = OpenTileSummary {
            tile_id: 7,
            convo_id: 20,
            tile_number: 1,
            title: "Автобус до вокзала".into(),
            excerpt: String::new(),
            last_updated_ms: 300,
            busy: false,
        };
        let tram = OpenTileSummary {
            tile_id: 8,
            convo_id: 21,
            tile_number: 2,
            title: "Трамвай до вокзала".into(),
            last_updated_ms: 900,
            ..bus.clone()
        };
        session.set_open_tiles(vec![bus.clone(), tram]);
        session.submit(
            event(
                1,
                "На вокзал идут и автобус, и трамвай.",
                FlushReason::Silence,
            ),
            false,
        );
        let text = "А где у нас остановка автобуса?";
        session.submit(event(2, text, FlushReason::Silence), true);
        session.submit(event(2, text, FlushReason::Silence), true);
        let snapshot = until(&session, Duration::from_secs(15), |s| {
            !s.questions.is_empty()
        })
        .await;
        assert_eq!(snapshot.metrics.duplicates, 1);
        assert_eq!(snapshot.questions.len(), 1);
        assert_eq!(rx.try_recv().unwrap().ready, [text]);
        assert!(rx.try_recv().is_err());
        let id = snapshot.questions[0].id;
        let selected = || session.select(id).unwrap().preview.question;
        assert!(matches!(
            selected().suggested_target,
            SuggestedTarget::Tile {
                tile_id: 7,
                convo_id: 20,
                ..
            }
        ));
        session.set_open_tiles(vec![OpenTileSummary {
            convo_id: 22,
            ..bus
        }]);
        assert!(matches!(
            selected().suggested_target,
            SuggestedTarget::Unresolved { .. }
        ));
        assert_eq!(selected().text, text);
    }

    #[tokio::test]
    async fn observed_hybrid_only_dispatches_ready_questions_once() {
        let (session, mut rx) =
            LiveSemanticSession::start_observed(options(LiveDetectorKind::RulesFallback));
        let clear = "Why are concurrent inserts slow?";
        session.submit(event(1, clear, FlushReason::Silence), true);
        session.submit(event(1, clear, FlushReason::Silence), true);
        session.submit(event(2, "Угу", FlushReason::Silence), true);
        session.submit(
            event(3, "Можете привести конкретный пример", FlushReason::Silence),
            true,
        );
        session.submit(event(4, clear, FlushReason::Silence), false);
        let mut next = async || {
            tokio::time::timeout(Duration::from_secs(2), rx.recv())
                .await
                .unwrap()
                .unwrap()
        };
        let first = next().await;
        assert_eq!(first.ready, [clear]);
        assert_eq!(first.detector, DecisionSource::RulesFast);
        let noise = next().await;
        assert!(noise.ready.is_empty());
        assert_eq!(noise.detector, DecisionSource::RulesFast);
        let uncertain = next().await;
        assert!(uncertain.ready.is_empty());
        assert_eq!(uncertain.detector, DecisionSource::RulesFallback);
        assert_eq!(session.snapshot().questions.len(), 1);
        assert_eq!(session.snapshot().review_only_questions.len(), 1);
        assert_eq!(session.snapshot().metrics.duplicates, 1);
        session.set_open_tiles(vec![]);
        assert!(session.is_current(first.epoch));
        session.invalidate_pending();
        assert!(!session.is_current(first.epoch));
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn forced_cut_and_following_question_do_not_take_fast_path() {
        let (session, mut rx) =
            LiveSemanticSession::start_observed(options(LiveDetectorKind::RulesFallback));
        session.submit(
            event(1, "Как работает балансировка?", FlushReason::MaxDuration),
            true,
        );
        session.submit(
            event(2, "Как выбрать узел в Kubernetes?", FlushReason::Silence),
            true,
        );
        let snapshot = until(&session, Duration::from_secs(2), |s| {
            !s.review_only_questions.is_empty()
        })
        .await;
        assert!(snapshot.questions.is_empty());
        assert!(rx.try_recv().unwrap().ready.is_empty());
        let joined = rx.try_recv().unwrap();
        assert_eq!(joined.detector, DecisionSource::RulesFallback);
        assert!(joined.ready.is_empty());
        assert!(joined.text.contains("Kubernetes") && joined.text.contains("балансировка"));
    }

    #[tokio::test]
    async fn loading_does_not_block_rules_and_can_record_question_actions() {
        let _occupied = MODEL_SLOT.lock().await;
        let session = LiveSemanticSession::start(options(LiveDetectorKind::LocalModel {
            executable: "not-installed".into(),
            model: "not-installed".into(),
            expected_patched_sha256: "0".repeat(64),
            threads: 2,
            gpu_offload: false,
        }));
        let utterance = "Why are concurrent inserts slow";
        session.submit(event(1, utterance, FlushReason::Silence), true);
        session.submit(event(1, utterance, FlushReason::Silence), true);
        let snapshot = until(&session, Duration::from_secs(1), |snapshot| {
            !snapshot.review_only_questions.is_empty()
        })
        .await;
        assert_eq!(snapshot.status, LiveStatus::Loading);
        assert_eq!(snapshot.metrics.fallbacks, 1);
        assert_eq!(snapshot.metrics.duplicates, 1);
        let preview = &snapshot.review_only_questions[0];
        assert_eq!(
            preview.question.review_reasons,
            [ReviewReason::RuleFallback]
        );
        assert!(session.mark_answered(preview.id, 12));
        assert_eq!(
            session
                .select(preview.id)
                .unwrap()
                .preview
                .answered_tile_number,
            Some(12)
        );
        assert!(session.dismiss(preview.id));
        assert!(session.select(preview.id).is_none());
        assert!(session.snapshot().review_only_questions[0].dismissed);
    }

    #[tokio::test]
    async fn max_duration_expires_to_review_instead_of_disappearing() {
        let session = LiveSemanticSession::start(options(LiveDetectorKind::RulesOnly));
        let utterance = "We use SQL transactions to protect the balance";
        session.submit(event(1, utterance, FlushReason::MaxDuration), true);
        let snapshot = until(&session, Duration::from_secs(1), |snapshot| {
            snapshot.waiting_for_continuation
        })
        .await;
        assert!(snapshot.questions.is_empty());
        let expired = until(
            &session,
            INCOMPLETE_REVIEW_TIMEOUT + Duration::from_secs(2),
            |snapshot| !snapshot.review_only_questions.is_empty(),
        )
        .await;
        assert!(!expired.waiting_for_continuation);
        let question = &expired.review_only_questions[0];
        assert_eq!(question.question.text, utterance);
        assert_eq!(
            question.question.review_reasons,
            [ReviewReason::IncompleteTimeout]
        );
        let mut followup = event(2, "How does that work?", FlushReason::Silence);
        followup.timestamp_ms = 8000;
        followup.speech_end_ts_ms = 9000;
        session.submit(followup, true);
        let latest = until(&session, Duration::from_secs(1), |snapshot| {
            snapshot.review_only_questions.len() + snapshot.questions.len() == 2
        })
        .await;
        let question = latest
            .questions
            .last()
            .or_else(|| latest.review_only_questions.last())
            .unwrap();
        assert_eq!(
            session.select(question.id).unwrap().context_segments[0].text,
            utterance
        );
    }

    #[tokio::test]
    async fn rules_only_continuation_uses_both_original_segments() {
        let session = LiveSemanticSession::start(options(LiveDetectorKind::RulesOnly));
        session.submit(
            event(
                1,
                "If this transaction fails, then",
                FlushReason::MaxDuration,
            ),
            true,
        );
        session.submit(
            event(2, "how do we retry the update?", FlushReason::Silence),
            true,
        );
        let snapshot = until(&session, Duration::from_secs(1), |snapshot| {
            !snapshot.questions.is_empty()
        })
        .await;
        assert_eq!(snapshot.status, LiveStatus::RulesOnly);
        assert!(!snapshot.waiting_for_continuation);
        let selected = session.select(snapshot.questions[0].id).unwrap();
        assert_eq!(selected.preview.question.source_segment_ids, [1, 2]);
        assert_eq!(selected.target_segments.len(), 2);
    }

    #[tokio::test]
    async fn closed_tile_only_clears_the_route_and_eviction_reports_overflow() {
        let session = LiveSemanticSession::start(options(LiveDetectorKind::RulesOnly));
        session.set_open_tiles(vec![OpenTileSummary {
            tile_id: 7,
            convo_id: 8,
            tile_number: 3,
            title: "Transactions".into(),
            excerpt: String::new(),
            last_updated_ms: 0,
            busy: false,
        }]);
        let make_analysis = || Analysis {
            intent: super::super::Intent::Question,
            answer_probability: 1.0,
            is_complete: true,
            suggested_target: SuggestedTarget::NewTile { probability: 1.0 },
            questions: vec![Question {
                text: "Can we retry the transaction?".into(),
                source_segment_ids: vec![],
                review_reasons: vec![],
                suggested_target: SuggestedTarget::Tile {
                    tile_id: 7,
                    convo_id: 8,
                    tile_number: 3,
                    title: "Transactions".into(),
                    probability: 1.0,
                },
            }],
            review_only_questions: vec![],
            target_segments: vec![],
            context_segments: vec![],
        };
        session.state.lock().publish(make_analysis());
        let key = session.snapshot().questions[0].id;
        assert!(session.mark_answered(key, 3));
        session.set_open_tiles(vec![]);
        let snapshot = session.snapshot();
        assert_eq!(snapshot.questions[0].id, key);
        assert_eq!(snapshot.questions[0].answered_tile_number, Some(3));
        assert!(snapshot.review_only_questions.is_empty());
        assert!(matches!(
            session
                .select(key)
                .unwrap()
                .preview
                .question
                .suggested_target,
            SuggestedTarget::Unresolved { .. }
        ));

        for _ in 0..QUESTION_LIMIT {
            session.state.lock().publish(make_analysis());
        }
        let snapshot = session.snapshot();
        assert_eq!(snapshot.questions.len(), QUESTION_LIMIT);
        assert_eq!(snapshot.metrics.dropped, 1);
        assert!(session.select(key).is_none());
    }

    #[test]
    fn recovery_uses_three_backoffs_then_stops() {
        let mut recovery = Recovery::default();
        let mut state = SharedState::new(LiveStatus::Loading);
        for delay in BACKOFF {
            let before = Instant::now();
            recovery.failed(&mut state);
            let after = Instant::now();
            let retry = recovery.retry_at.unwrap();
            assert!((before + delay..=after + delay).contains(&retry));
            assert_eq!(state.status, LiveStatus::Fallback);
            recovery.start_retry(&mut state);
        }
        recovery.failed(&mut state);
        assert!(recovery.retry_at.is_none());
        assert_eq!(state.metrics.restart_attempts, 3);
    }
}
