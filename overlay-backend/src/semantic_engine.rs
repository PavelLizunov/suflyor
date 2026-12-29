//! Text-only intent classification and follow-up routing. Does not generate answers.

pub mod gguf_patch;
pub mod live;
pub mod models;
mod server;
mod text_rules;

pub use text_rules::TermNormalizer;

/// The acoustic boundary may occur in an unfinished sentence. This is only a
/// hint for the live buffer, with no classification or model invocation.
pub(crate) fn speech_needs_continuation(text: &str) -> bool {
    text_rules::unfinished(text)
}

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

pub const MAX_INPUT_BYTES: usize = 32 * 1024;
const CONTEXT_TOKENS: usize = 2048;
const MAX_TARGET_CHARS: usize = 960;
const MAX_CONTEXT_CHARS: usize = 720;
const MAX_TILE_CANDIDATES: usize = 6;
const READY_PROBABILITY: f64 = 0.65;
const TILE_CONFIDENCE: f64 = 0.55;
const GPU_TIMEOUT: Duration = Duration::from_secs(3);
const CPU_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SemanticSource {
    Mic,
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Segment {
    pub id: u64,
    pub source: SemanticSource,
    pub timestamp_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalysisInput {
    #[serde(default)]
    pub context: Vec<Segment>,
    pub target: Vec<Segment>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenTileSummary {
    pub tile_id: u64,
    pub convo_id: i32,
    pub tile_number: i32,
    pub title: String,
    #[serde(default)]
    pub excerpt: String,
    pub last_updated_ms: u64,
    #[serde(default)]
    pub busy: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SuggestedTarget {
    Tile {
        tile_id: u64,
        convo_id: i32,
        tile_number: i32,
        title: String,
        probability: f64,
    },
    NewTile {
        probability: f64,
    },
    Unresolved {
        probability: f64,
    },
}

impl SuggestedTarget {
    fn for_tile(tile: &OpenTileSummary, probability: f64) -> Self {
        Self::Tile {
            tile_id: tile.tile_id,
            convo_id: tile.convo_id,
            tile_number: tile.tile_number,
            title: tile.title.clone(),
            probability,
        }
    }

    fn needs_review(&self) -> bool {
        match self {
            Self::Unresolved { .. } => true,
            Self::Tile { probability, .. } | Self::NewTile { probability } => {
                *probability < TILE_CONFIDENCE
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Intent {
    Question,
    Task,
    FollowUp,
    Statement,
    Incomplete,
}

impl Intent {
    fn from_label(label: &str) -> Option<Self> {
        Some(match label {
            "QUESTION" => Self::Question,
            "TASK" => Self::Task,
            "FOLLOW_UP" => Self::FollowUp,
            "STATEMENT" => Self::Statement,
            "INCOMPLETE" => Self::Incomplete,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewReason {
    UnclearMeaning,
    AmbiguousTranscript,
    MissingReferent,
    RuleFallback,
    AmbiguousTileTarget,
    IncompleteTimeout,
}

#[derive(Debug, Clone, Serialize)]
pub struct Question {
    pub text: String,
    pub source_segment_ids: Vec<u64>,
    pub review_reasons: Vec<ReviewReason>,
    pub suggested_target: SuggestedTarget,
}

#[derive(Debug, Serialize)]
pub struct Analysis {
    pub intent: Intent,
    pub answer_probability: f64,
    pub is_complete: bool,
    pub suggested_target: SuggestedTarget,
    pub questions: Vec<Question>,
    pub review_only_questions: Vec<Question>,
    pub target_segments: Vec<Segment>,
    pub context_segments: Vec<Segment>,
}

impl AnalysisInput {
    fn validate(&self) -> Result<()> {
        let first = self.target.first().context("missing semantic target")?;
        ensure!(
            self.context.len().saturating_add(self.target.len()) <= 32,
            "too many semantic segments"
        );
        ensure!(
            self.target
                .iter()
                .all(|segment| segment.source == first.source),
            "semantic target must use a single source"
        );
        let mut ids = BTreeSet::new();
        let mut bytes = 0usize;
        for segment in self.context.iter().chain(&self.target) {
            ensure!(!segment.text.trim().is_empty(), "empty semantic segment");
            ensure!(ids.insert(segment.id), "duplicate semantic segment ID");
            bytes = bytes.saturating_add(segment.text.len());
        }
        ensure!(
            bytes <= MAX_INPUT_BYTES,
            "semantic input exceeds byte limit"
        );
        Ok(())
    }

    fn original(&self) -> String {
        self.target
            .iter()
            .map(|segment| segment.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn classification_state(&self, normalizer: &TermNormalizer) -> Result<(String, &[Segment])> {
        let mut remaining = MAX_CONTEXT_CHARS;
        let mut previous = Vec::new();
        for segment in self.context.iter().rev() {
            let normalized = normalizer.normalize(&segment.text);
            let tail = tail_chars(&normalized, remaining);
            remaining -= tail.chars().count();
            previous.push(state_line(
                "Previous",
                segment.source,
                tail,
                MAX_CONTEXT_CHARS,
            ));
            if remaining == 0 {
                break;
            }
        }
        let context = &self.context[self.context.len() - previous.len()..];
        let mut state = previous.into_iter().rev().collect::<String>();
        let mut target_chars = 0usize;
        for segment in &self.target {
            let normalized = normalizer.normalize(&segment.text);
            target_chars += normalized.chars().count();
            ensure!(
                target_chars <= MAX_TARGET_CHARS,
                "turn exceeds the classification budget"
            );
            state.push_str(&state_line(
                "Current",
                segment.source,
                &normalized,
                MAX_TARGET_CHARS,
            ));
        }
        Ok((state, context))
    }
}

fn tail_chars(text: &str, limit: usize) -> &str {
    let start = text
        .char_indices()
        .rev()
        .nth(limit)
        .map_or(0, |(i, ch)| i + ch.len_utf8());
    &text[start..]
}

fn state_line(label: &str, source: SemanticSource, text: &str, limit: usize) -> String {
    let source = match source {
        SemanticSource::Mic => "mic",
        SemanticSource::System => "system",
    };
    format!("{label} ({source}): {}\n", prompt_text(text, limit))
}

fn prompt_text(text: &str, limit: usize) -> String {
    let text: String = text.chars().take(limit).collect();
    crate::text::collapse_ws(&text).replace('<', "‹")
}

fn tile_candidates(open_tiles: &[OpenTileSummary]) -> Vec<&OpenTileSummary> {
    let mut tiles: Vec<_> = open_tiles.iter().collect();
    tiles.sort_by_key(|tile| std::cmp::Reverse(tile.last_updated_ms));
    let mut seen = BTreeSet::new();
    tiles.retain(|tile| seen.insert(tile.tile_id));
    tiles.truncate(MAX_TILE_CANDIDATES);
    tiles
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RoutingMode {
    SingleDetector,
    Hybrid,
}

// A keyword hit alone is not independent confirmation. Keep reported speech
// and unfinished fragments out of the confidence override.
fn rules_confirm(text: &str) -> bool {
    !text.contains(['"', '«', '»', '‘', '’', '`'])
        && !text_rules::unfinished(text)
        && matches!(
            crate::runtime::detect_trigger(text, ""),
            Some(crate::runtime::Trigger::Question(_))
        )
}

fn route(
    mode: RoutingMode,
    input: &AnalysisInput,
    context: &[Segment],
    intent: Intent,
    answer_probability: f64,
    suggested_target: SuggestedTarget,
) -> Analysis {
    let original = input.original();
    // The model sometimes labels a contextual question ("How does that
    // work?") as a task. Keep the actual preceding speech in that case.
    let contextual = mode == RoutingMode::Hybrid
        && matches!(intent, Intent::Task | Intent::Question)
        && !context.is_empty()
        && text_rules::has_bare_reference(&original)
        && rules_confirm(&original);
    let context = if intent == Intent::FollowUp || contextual {
        context
    } else {
        &[]
    };
    let mut analysis = Analysis {
        intent,
        answer_probability,
        is_complete: intent != Intent::Incomplete,
        suggested_target: suggested_target.clone(),
        questions: Vec::new(),
        review_only_questions: Vec::new(),
        target_segments: input.target.clone(),
        context_segments: context.to_vec(),
    };
    if matches!(intent, Intent::Statement | Intent::Incomplete) {
        return analysis;
    }

    let mut seen = BTreeSet::new();
    // A hard STT cut may have inserted a question mark inside one turn.
    // Splitting on that mark would undo the buffer's continuation decision.
    let spans = if input.target.len() > 1 {
        vec![original.as_str()]
    } else {
        text_rules::question_spans(&original)
    };
    for text in spans {
        if !seen.insert(crate::text::collapse_ws(text).to_lowercase()) {
            continue;
        }
        let mut review_reasons = Vec::new();
        // Only positive, completed model decisions reach this loop. Check
        // each span independently so one question cannot confirm a sibling.
        let confirmed = mode == RoutingMode::Hybrid
            && (answer_probability < READY_PROBABILITY || suggested_target.needs_review())
            && rules_confirm(text);
        if answer_probability < READY_PROBABILITY && !confirmed {
            review_reasons.push(ReviewReason::UnclearMeaning);
        }
        if text_rules::has_interleaved_scripts(text) || text_rules::ends_in_bare_contrast(text) {
            review_reasons.push(ReviewReason::AmbiguousTranscript);
        }
        // Agreement confirms the question, never a guess about which tile
        // to continue. With context, offer a separate answer instead.
        let mut target = suggested_target.clone();
        if target.needs_review() {
            match target {
                SuggestedTarget::Tile { probability, .. } if confirmed && !context.is_empty() => {
                    target = SuggestedTarget::Unresolved { probability };
                    analysis.suggested_target = target.clone();
                }
                SuggestedTarget::NewTile { .. } if confirmed && !context.is_empty() => {}
                _ => review_reasons.push(ReviewReason::AmbiguousTileTarget),
            }
        }
        if context.is_empty()
            && !matches!(target, SuggestedTarget::Tile { .. })
            && text_rules::has_bare_reference(text)
        {
            review_reasons.push(ReviewReason::MissingReferent);
        }
        let destination = if review_reasons.is_empty() {
            &mut analysis.questions
        } else {
            &mut analysis.review_only_questions
        };
        destination.push(Question {
            text: text.to_owned(),
            source_segment_ids: input
                .target
                .iter()
                .chain(context)
                .map(|segment| segment.id)
                .collect(),
            review_reasons,
            suggested_target: target,
        });
    }
    analysis
}

fn intact_turn(text: &str) -> bool {
    !text_rules::unfinished(text)
        && !text_rules::has_interleaved_scripts(text)
        && !text_rules::ends_in_bare_contrast(text)
        && !text.contains(['"', '«', '»', '‘', '’', '`'])
}

/// A second, local decision after a quiet interval. Only call this for a
/// successful hybrid model result. Hard cuts and fallback never enter here.
pub fn after_pause(input: &AnalysisInput, first: &Analysis) -> Option<Analysis> {
    if !first.questions.is_empty() || input.target.len() != 1 {
        return None;
    }
    let text = input.target.first()?.text.trim();
    if !intact_turn(text) {
        return None;
    }
    let context = &input.context;
    let (intent, target) = match first.intent {
        Intent::Incomplete if text_rules::complete_example_request(text) => {
            let intent = if context.is_empty() {
                Intent::Task
            } else {
                Intent::FollowUp
            };
            (intent, SuggestedTarget::NewTile { probability: 1.0 })
        }
        // Knowing that someone asked a question does not identify which of
        // the earlier topics they meant. Keep both in the transcript.
        Intent::Incomplete if !context.is_empty() && text_rules::contextual_question(text) => (
            Intent::FollowUp,
            SuggestedTarget::Unresolved { probability: 1.0 },
        ),
        Intent::FollowUp
            if !context.is_empty()
                && text_rules::conditional_followup(text)
                && matches!(first.suggested_target, SuggestedTarget::Tile { .. })
                && first.review_only_questions.len() == 1
                && first.review_only_questions[0]
                    .review_reasons
                    .iter()
                    .all(|reason| {
                        matches!(
                            reason,
                            ReviewReason::UnclearMeaning | ReviewReason::AmbiguousTileTarget
                        )
                    }) =>
        {
            let target = if first.suggested_target.needs_review() {
                SuggestedTarget::Unresolved { probability: 1.0 }
            } else {
                first.suggested_target.clone()
            };
            (Intent::FollowUp, target)
        }
        _ => return None,
    };
    // These are rule decisions. A separate answer can use the conversation
    // without attaching to an uncertain or closed tile.
    let result = route(
        RoutingMode::SingleDetector,
        input,
        context,
        intent,
        1.0,
        SuggestedTarget::NewTile { probability: 1.0 },
    );
    with_single_target(result, target)
}

fn with_single_target(mut result: Analysis, target: SuggestedTarget) -> Option<Analysis> {
    let [question] = result.questions.as_mut_slice() else {
        return None;
    };
    if !result.review_only_questions.is_empty() {
        return None;
    }
    result.suggested_target = target.clone();
    question.suggested_target = target;
    Some(result)
}

/// Keep the model's readiness score. Only route a single intact follow-up,
/// never guess the target for fragments, quotes or multiple questions.
fn hybrid_followup(
    input: &AnalysisInput,
    context: &[Segment],
    intent: Intent,
    probability: f64,
    candidates: &[&OpenTileSummary],
    normalizer: &TermNormalizer,
) -> Option<Analysis> {
    let [segment] = input.target.as_slice() else {
        return None;
    };
    let previous = tail_chars(&context.last()?.text, MAX_CONTEXT_CHARS);
    let text = segment.text.trim();
    if candidates.is_empty()
        || !matches!(intent, Intent::FollowUp | Intent::Question | Intent::Task)
        || !intact_turn(text)
        || text_rules::question_spans(text).len() != 1
        || text_rules::has_interleaved_scripts(previous)
    {
        return None;
    }
    let target = text_rules::followup_target(
        &normalizer.normalize(text),
        &normalizer.normalize(previous),
        intent,
        candidates,
    )?;
    // The topic hint never confirms the question itself. Keep an uncertain
    // answer on the normal model path, including the pause check.
    let result = route(
        RoutingMode::Hybrid,
        input,
        context,
        Intent::FollowUp,
        probability,
        SuggestedTarget::NewTile { probability: 1.0 },
    );
    with_single_target(result, target)
}

/// The same gate is used by the live buffer and the offline comparison.
/// Only a self-contained, completed question can bypass the model. A hard
/// audio cut is stronger evidence of a continuation than STT punctuation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HybridStep {
    Context,
    Ready,
    Hold,
    Model,
}

pub fn hybrid_step(
    input: &AnalysisInput,
    forced_cut: bool,
    normalizer: &TermNormalizer,
) -> HybridStep {
    let Some(last) = input.target.last() else {
        return HybridStep::Context;
    };
    let text = last.text.trim();
    let continuation = input.target.len() > 1;
    if forced_cut
        || (text_rules::unfinished(text)
            && (continuation || crate::runtime::looks_like_real_speech(text)))
    {
        return HybridStep::Hold;
    }
    if continuation {
        return HybridStep::Model;
    }
    if text_rules::should_skip_model_inference(text, false) {
        return HybridStep::Context;
    }
    let normalized = normalizer.normalize(text);
    if text.ends_with('?')
        && !text.contains(['"', '«', '»', '‘', '’', '`'])
        && text_rules::standalone_question(&normalized)
        && !text_rules::has_interleaved_scripts(text)
        && !text_rules::ends_in_bare_contrast(text)
        && text_rules::classify_rules(&normalized, "") == Intent::Question
    {
        HybridStep::Ready
    } else {
        HybridStep::Model
    }
}

/// Deterministic, offline baseline. Probabilities here indicate rule confidence, not model scores.
pub fn analyze_rules(
    input: &AnalysisInput,
    open_tiles: &[OpenTileSummary],
    trigger_keywords: &str,
    normalizer: &TermNormalizer,
) -> Result<Analysis> {
    input.validate()?;
    let original = input.original();
    let text = normalizer.normalize(&original);
    let intent = if text_rules::should_skip_model_inference(&original, input.target.len() > 1) {
        Intent::Statement
    } else {
        text_rules::classify_rules(&text, trigger_keywords)
    };
    let target = if intent == Intent::FollowUp {
        text_rules::rules_target(&text, &input.context, &tile_candidates(open_tiles))
    } else {
        SuggestedTarget::NewTile { probability: 1.0 }
    };
    let probability = if matches!(intent, Intent::Question | Intent::Task | Intent::FollowUp) {
        1.0
    } else {
        0.0
    };
    Ok(route(
        RoutingMode::SingleDetector,
        input,
        &input.context,
        intent,
        probability,
        target,
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TargetSource {
    Default,
    TopicRule,
    Model,
}

#[derive(Debug, PartialEq, Eq)]
enum QueueLookup {
    Choose,
    Confirm(u64),
}

fn queue_lookup(
    analysis: &Analysis,
    source: TargetSource,
    candidates: &[&OpenTileSummary],
    normalizer: &TermNormalizer,
) -> Option<QueueLookup> {
    if candidates.is_empty()
        || !analysis.is_complete
        || analysis.questions.len() != 1
        || !analysis.review_only_questions.is_empty()
    {
        return None;
    }
    match source {
        TargetSource::Default => Some(QueueLookup::Choose),
        TargetSource::TopicRule
            if matches!(
                analysis.suggested_target,
                SuggestedTarget::Unresolved { .. }
            ) =>
        {
            // A shared phrase ("second copy") can match both tiles. Only
            // reconsider a tie if the preceding turn singles one out.
            let previous = tail_chars(&analysis.context_segments.last()?.text, MAX_CONTEXT_CHARS);
            text_rules::tied_topic(
                &normalizer.normalize(&analysis.target_segments.last()?.text),
                &normalizer.normalize(previous),
                candidates,
            )
            .map(QueueLookup::Confirm)
        }
        TargetSource::TopicRule | TargetSource::Model => None,
    }
}

fn apply_queue_target(analysis: &mut Analysis, lookup: QueueLookup, target: SuggestedTarget) {
    let [question] = analysis.questions.as_mut_slice() else {
        return;
    };
    if let QueueLookup::Confirm(expected) = lookup {
        if !matches!(target, SuggestedTarget::Tile { tile_id, .. } if tile_id == expected) {
            return;
        }
    }
    let target = match target {
        SuggestedTarget::Tile { probability, .. } if probability < TILE_CONFIDENCE => {
            SuggestedTarget::Unresolved { probability }
        }
        other => other,
    };
    question.suggested_target = target.clone();
    analysis.suggested_target = target;
}

/// Owns one local server and processes one classification request at a time.
pub struct SemanticEngine {
    server: server::Server,
    request_timeout: Duration,
    request_in_flight: bool,
    calls: u64,
}

impl SemanticEngine {
    pub async fn start(
        executable: &Path,
        model: &Path,
        expected_patched_sha256: &str,
        threads: usize,
        gpu_offload: bool,
        startup_timeout: Duration,
    ) -> Result<Self> {
        ensure!(
            (1..=16).contains(&threads),
            "semantic threads must be between 1 and 16"
        );
        let executable =
            std::fs::canonicalize(executable).context("open semantic server executable")?;
        let model = std::fs::canonicalize(model).context("open patched semantic model")?;
        let expected = expected_patched_sha256.to_owned();
        let model = tokio::time::timeout(
            startup_timeout,
            tokio::task::spawn_blocking(move || {
                gguf_patch::verify_patched_model(&model, &expected)?;
                Ok::<_, anyhow::Error>(model)
            }),
        )
        .await
        .context("semantic verification timed out")?
        .context("semantic verification worker failed")??;
        if gpu_offload {
            if let Ok(engine) =
                Self::launch(&executable, &model, threads, true, startup_timeout).await
            {
                return Ok(engine);
            }
        }
        Self::launch(&executable, &model, threads, false, startup_timeout).await
    }

    async fn launch(
        executable: &Path,
        model: &Path,
        threads: usize,
        gpu_offload: bool,
        startup_timeout: Duration,
    ) -> Result<Self> {
        tokio::time::timeout(startup_timeout, async {
            let mut server = server::Server::start(executable, model, threads, gpu_offload)?;
            server.ready().await?;
            Ok(Self {
                server,
                request_timeout: if gpu_offload {
                    GPU_TIMEOUT
                } else {
                    CPU_TIMEOUT
                },
                request_in_flight: false,
                calls: 0,
            })
        })
        .await
        .context("semantic server startup timed out")?
    }

    pub async fn analyze(
        &mut self,
        input: &AnalysisInput,
        open_tiles: &[OpenTileSummary],
        normalizer: &TermNormalizer,
    ) -> Result<Analysis> {
        self.analyze_inner(input, open_tiles, normalizer, RoutingMode::Hybrid)
            .await
            .map(|(analysis, _)| analysis)
    }

    /// Queue delivery can use an existing conversation even when the fast
    /// path already accepted the question. Automatic delivery only needs text.
    pub async fn analyze_queue(
        &mut self,
        input: &AnalysisInput,
        open_tiles: &[OpenTileSummary],
        normalizer: &TermNormalizer,
        trigger_keywords: &str,
        step: HybridStep,
    ) -> Result<Analysis> {
        let (mut analysis, source) = match step {
            HybridStep::Ready => (
                analyze_rules(input, open_tiles, trigger_keywords, normalizer)?,
                TargetSource::Default,
            ),
            HybridStep::Model => {
                self.analyze_inner(input, open_tiles, normalizer, RoutingMode::Hybrid)
                    .await?
            }
            HybridStep::Hold | HybridStep::Context => bail!("no queue question to analyze"),
        };
        if source == TargetSource::Model || open_tiles.is_empty() {
            return Ok(analysis);
        }
        let tiles = tile_candidates(open_tiles);
        if let Some(lookup) = queue_lookup(&analysis, source, &tiles, normalizer) {
            // The fast path may omit context from the answer. The local
            // choice still needs the original window to resolve "it".
            if let Ok((state, _)) = input.classification_state(normalizer) {
                // An optional lookup failure must not suppress a ready question.
                if let Ok(target) = self.query_target(&state, &tiles).await {
                    apply_queue_target(&mut analysis, lookup, target);
                }
            }
        }
        Ok(analysis)
    }

    /// Offline comparison needs the raw model, including on backchannels.
    pub async fn analyze_model_only(
        &mut self,
        input: &AnalysisInput,
        open_tiles: &[OpenTileSummary],
        normalizer: &TermNormalizer,
    ) -> Result<Analysis> {
        self.analyze_inner(input, open_tiles, normalizer, RoutingMode::SingleDetector)
            .await
            .map(|(analysis, _)| analysis)
    }

    async fn analyze_inner(
        &mut self,
        input: &AnalysisInput,
        open_tiles: &[OpenTileSummary],
        normalizer: &TermNormalizer,
        mode: RoutingMode,
    ) -> Result<(Analysis, TargetSource)> {
        if self.request_in_flight {
            self.server.stop();
            bail!("previous semantic request was cancelled");
        }
        input.validate()?;
        if mode == RoutingMode::Hybrid
            && text_rules::should_skip_model_inference(&input.original(), input.target.len() > 1)
        {
            return Ok((
                route(
                    mode,
                    input,
                    &[],
                    Intent::Statement,
                    0.0,
                    SuggestedTarget::NewTile { probability: 1.0 },
                ),
                TargetSource::Default,
            ));
        }
        let (state, context) = input.classification_state(normalizer)?;

        self.request_in_flight = true;
        self.calls += 1;
        let response =
            tokio::time::timeout(self.request_timeout, self.server.classify_route(&state)).await;
        let (intent, probability) = self.finish_request(response)?;
        let candidates = if intent == Intent::FollowUp
            || (mode == RoutingMode::Hybrid
                && !context.is_empty()
                && matches!(intent, Intent::Question | Intent::Task))
        {
            tile_candidates(open_tiles)
        } else {
            Vec::new()
        };
        if mode == RoutingMode::Hybrid {
            if let Some(analysis) =
                hybrid_followup(input, context, intent, probability, &candidates, normalizer)
            {
                return Ok((analysis, TargetSource::TopicRule));
            }
        }
        let (target, source) = if intent == Intent::FollowUp && !candidates.is_empty() {
            (
                self.query_target(&state, &candidates).await?,
                TargetSource::Model,
            )
        } else {
            let target = if intent == Intent::FollowUp
                && context.is_empty()
                && text_rules::has_bare_reference(&input.original())
            {
                SuggestedTarget::Unresolved { probability: 1.0 }
            } else {
                SuggestedTarget::NewTile { probability: 1.0 }
            };
            (target, TargetSource::Default)
        };
        Ok((
            route(mode, input, context, intent, probability, target),
            source,
        ))
    }

    async fn query_target(
        &mut self,
        state: &str,
        candidates: &[&OpenTileSummary],
    ) -> Result<SuggestedTarget> {
        if self.request_in_flight {
            self.server.stop();
            bail!("previous semantic request was cancelled");
        }
        self.request_in_flight = true;
        self.calls += 1;
        let target = tokio::time::timeout(
            self.request_timeout,
            self.server.classify_target_tile(state, candidates),
        )
        .await;
        self.finish_request(target)
    }

    fn finish_request<Value>(
        &mut self,
        response: Result<Result<Value, server::QueryError>, tokio::time::error::Elapsed>,
    ) -> Result<Value> {
        self.request_in_flight = false;
        match response {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(server::QueryError::ContextLimit)) => {
                bail!("turn exceeds the model context budget")
            }
            Ok(Err(server::QueryError::Transport(error))) => {
                self.server.stop();
                Err(error)
            }
            Err(_) => {
                self.server.stop();
                bail!("semantic request timed out");
            }
        }
    }

    /// Includes the separate tile matching request for follow-ups.
    pub fn inference_calls(&self) -> u64 {
        self.calls
    }

    pub fn is_running(&mut self) -> bool {
        self.server.is_running()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn segment(id: u64, text: &str) -> Segment {
        Segment {
            id,
            source: SemanticSource::System,
            timestamp_ms: id * 1000,
            text: text.into(),
        }
    }

    fn tile(tile_id: u64, last_updated_ms: u64) -> OpenTileSummary {
        OpenTileSummary {
            tile_id,
            convo_id: 4,
            tile_number: 2,
            title: "Test tile".into(),
            excerpt: String::new(),
            last_updated_ms,
            busy: false,
        }
    }

    #[test]
    fn queue_choice_preserves_ready_question_and_requires_a_confident_tile() {
        let tiles = [tile(1, 10), tile(2, 20)];
        let candidates = tile_candidates(&tiles);
        let normalizer = TermNormalizer::default();
        let input = AnalysisInput {
            context: vec![],
            target: vec![segment(7, "Why are concurrent inserts slow?")],
        };
        assert_eq!(hybrid_step(&input, false, &normalizer), HybridStep::Ready);
        let mut result = analyze_rules(&input, &tiles, "", &normalizer).unwrap();
        let lookup = |a: &Analysis, source| queue_lookup(a, source, &candidates, &normalizer);
        assert_eq!(
            lookup(&result, TargetSource::Default),
            Some(QueueLookup::Choose)
        );
        assert_eq!(
            queue_lookup(&result, TargetSource::Default, &[], &normalizer),
            None
        );
        assert_eq!(lookup(&result, TargetSource::TopicRule), None);
        for (probability, expected) in [
            (0.549, SuggestedTarget::Unresolved { probability: 0.549 }),
            (0.55, SuggestedTarget::for_tile(&tiles[0], 0.55)),
        ] {
            apply_queue_target(
                &mut result,
                QueueLookup::Choose,
                SuggestedTarget::for_tile(&tiles[0], probability),
            );
            assert_eq!(result.suggested_target, expected);
            assert_eq!(result.questions[0].suggested_target, expected);
            assert_eq!(result.questions[0].source_segment_ids, [7]);
            assert_eq!(result.questions[0].text, input.original());
            assert!(result.is_complete && result.review_only_questions.is_empty());
            assert_eq!(result.intent, Intent::Question);
            assert_eq!(lookup(&result, TargetSource::Model), None);
        }
        assert_eq!(lookup(&result, TargetSource::TopicRule), None);
        result.questions.push(result.questions[0].clone());
        assert_eq!(lookup(&result, TargetSource::Default), None);
        result
            .review_only_questions
            .push(result.questions.pop().unwrap());
        assert_eq!(lookup(&result, TargetSource::Default), None);
        result.questions.clear();
        assert_eq!(lookup(&result, TargetSource::Default), None);
    }

    #[test]
    fn a_tied_topic_requires_independent_agreement_with_the_previous_turn() {
        let mut first = tile(1, 10);
        first.title = "Database backup".into();
        let mut second = tile(2, 20);
        second.title = "Photo backup".into();
        let normalizer = TermNormalizer::default();
        let mut third = tile(3, 30);
        third.title = "Bus station".into();
        let candidates = [&first, &second, &third];
        let lookup =
            |a: &Analysis| queue_lookup(a, TargetSource::TopicRule, &candidates, &normalizer);
        let input = AnalysisInput {
            context: vec![segment(2, "Bus station")],
            target: vec![segment(3, "How does this backup work?")],
        };
        let unresolved = SuggestedTarget::Unresolved { probability: 1.0 };
        let mut result = hybrid_followup(
            &input,
            &input.context,
            Intent::Question,
            0.95,
            &candidates,
            &normalizer,
        )
        .unwrap();
        assert_eq!(result.suggested_target, unresolved);
        assert_eq!(lookup(&result), None);
        result.context_segments[0].text = "Database backup or photo backup?".into();
        assert_eq!(lookup(&result), None);
        result.context_segments[0].text = "Database backup".into();
        assert_eq!(lookup(&result), Some(QueueLookup::Confirm(1)));
        let choice = lookup(&result).unwrap();
        apply_queue_target(
            &mut result,
            choice,
            SuggestedTarget::for_tile(&second, 0.99),
        );
        assert_eq!(result.suggested_target, unresolved);
        let choice = lookup(&result).unwrap();
        let target = SuggestedTarget::for_tile(&first, 0.9);
        apply_queue_target(&mut result, choice, target.clone());
        assert_eq!(result.questions[0].suggested_target, target);
        assert_eq!(lookup(&result), None);
    }

    #[test]
    fn joined_question_is_not_split_again_at_stt_punctuation() {
        let input = AnalysisInput {
            context: vec![],
            target: vec![
                segment(1, "Как выбрать узел?"),
                segment(2, "Как учесть его нагрузку?"),
            ],
        };
        let analysis = route(
            RoutingMode::SingleDetector,
            &input,
            &[],
            Intent::Question,
            1.0,
            SuggestedTarget::NewTile { probability: 1.0 },
        );
        assert_eq!(analysis.questions.len(), 1);
        assert_eq!(analysis.questions[0].source_segment_ids, [1, 2]);
        assert_eq!(analysis.questions[0].text, input.original());
    }

    #[test]
    fn hybrid_gate_preserves_continuations_and_short_followups() {
        use HybridStep::*;
        let gate = |text, forced, joined| {
            let mut input = AnalysisInput {
                target: vec![segment(2, text)],
                context: vec![],
            };
            if joined {
                input
                    .target
                    .insert(0, segment(1, "Если два узла недоступны,"));
            }
            hybrid_step(&input, forced, &TermNormalizer::default())
        };
        for text in [
            "Угу",
            "ага, понял",
            "Да, хорошо, поняла",
            "угу?",
            "?",
            "мм?",
            "Yeah, got it.",
        ] {
            assert_eq!(gate(text, false, false), Context, "{text}");
        }
        let clear = "Как работает балансировка нагрузки?";
        assert_eq!(gate(clear, false, false), Ready);
        assert_eq!(gate(clear, true, false), Hold);
        assert_eq!(gate(clear, false, true), Model);
        assert_eq!(gate("да", false, true), Model);
        for text in [
            "Как работает балансировка…",
            "Как работает балансировка...",
            "Что случится при",
            "Если сервис упал, то?",
            "Какие индексы,",
        ] {
            assert_eq!(gate(text, false, false), Hold, "{text}");
        }
        for text in [
            "А почему?",
            "Как так?",
            "А если нет?",
            "Когда применять индексы",
            "Опишите алгоритм.",
            "Как это работает?",
            "Это правда?",
            "А как это проверить до выката?",
            "И как это влияет на консистентность?",
            "What happens if that falls behind?",
        ] {
            assert_eq!(gate(text, false, false), Model, "{text}");
        }
    }

    #[test]
    fn hybrid_requires_two_positive_decisions_for_a_low_score() {
        let input = AnalysisInput {
            context: vec![],
            target: vec![segment(1, "Когда применять индексы")],
        };
        let classify = |mode, intent| {
            route(
                mode,
                &input,
                &[],
                intent,
                0.53,
                SuggestedTarget::NewTile { probability: 1.0 },
            )
        };
        let raw = classify(RoutingMode::SingleDetector, Intent::Question);
        assert!(raw.questions.is_empty());
        assert_eq!(
            raw.review_only_questions[0].review_reasons,
            [ReviewReason::UnclearMeaning]
        );
        let confirmed = classify(RoutingMode::Hybrid, Intent::Question);
        assert_eq!(confirmed.questions.len(), 1);
        assert_eq!(confirmed.answer_probability, 0.53);
        assert!(confirmed.review_only_questions.is_empty());
        for intent in [Intent::Incomplete, Intent::Statement] {
            let skipped = classify(RoutingMode::Hybrid, intent);
            assert!(skipped.questions.is_empty());
            assert!(skipped.review_only_questions.is_empty());
        }
    }

    #[test]
    fn agreement_preserves_context_without_guessing_a_destination() {
        let input = AnalysisInput {
            context: vec![segment(1, "We use idempotency keys.")],
            target: vec![segment(2, "How does that work?")],
        };
        let classify = |context: &[Segment], intent, target| {
            route(RoutingMode::Hybrid, &input, context, intent, 0.58, target)
        };
        let new = SuggestedTarget::NewTile { probability: 1.0 };
        let orphan = classify(&[], Intent::Task, new.clone());
        assert!(orphan.questions.is_empty());
        assert_eq!(
            orphan.review_only_questions[0].review_reasons,
            [ReviewReason::MissingReferent]
        );
        let contextual = classify(&input.context, Intent::Task, new);
        assert_eq!(contextual.questions[0].source_segment_ids, [2, 1]);
        assert_eq!(contextual.context_segments[0].id, 1);

        let weak = SuggestedTarget::for_tile(&tile(3, 5), 0.4);
        let separate = classify(&input.context, Intent::FollowUp, weak);
        assert_eq!(separate.questions.len(), 1);
        assert!(matches!(
            separate.questions[0].suggested_target,
            SuggestedTarget::Unresolved { .. }
        ));
        let unresolved = classify(
            &input.context,
            Intent::FollowUp,
            SuggestedTarget::Unresolved { probability: 0.9 },
        );
        assert!(unresolved.questions.is_empty());
        let strong = SuggestedTarget::for_tile(&tile(3, 5), 0.9);
        let attached = classify(&input.context, Intent::FollowUp, strong.clone());
        assert_eq!(attached.questions[0].suggested_target, strong);
    }

    #[test]
    fn pause_recheck_preserves_ambiguity_and_rejects_dangling_requests() {
        let recheck = |text, context: Vec<Segment>| {
            let input = AnalysisInput {
                target: vec![segment(2, text)],
                context,
            };
            let first = route(
                RoutingMode::Hybrid,
                &input,
                &input.context,
                Intent::Incomplete,
                0.3,
                SuggestedTarget::NewTile { probability: 1.0 },
            );
            after_pause(&input, &first)
        };
        for text in ["А вот у него какое окно?", "А у них какие сроки"]
        {
            assert!(recheck(text, vec![]).is_none());
            let result = recheck(text, vec![segment(1, "Обсуждаем два сервиса.")]).unwrap();
            assert!(matches!(
                result.questions[0].suggested_target,
                SuggestedTarget::Unresolved { .. }
            ));
            assert_eq!(result.questions[0].source_segment_ids, [2, 1]);
        }
        for text in [
            "Можете привести",
            "Можете показать пример для",
            "А если CPU тормозит",
            "Он сказал «Можете дать пример?»",
            "Можете дать пример…",
        ] {
            assert!(
                recheck(text, vec![segment(1, "Предыдущая тема")]).is_none(),
                "{text}"
            );
        }
    }

    #[test]
    fn short_comparisons_require_a_referent() {
        for text in ["А что в другом?", "А как во втором?", "Что на первом?"]
        {
            assert!(text_rules::has_bare_reference(text));
        }
        assert!(!text_rules::has_bare_reference(
            "Что во втором разделе документа?"
        ));
        let input = AnalysisInput {
            context: vec![segment(1, "У приложения два режима.")],
            target: vec![segment(2, "А что в другом?")],
        };
        let result = route(
            RoutingMode::Hybrid,
            &input,
            &input.context,
            Intent::Question,
            0.53,
            SuggestedTarget::NewTile { probability: 1.0 },
        );
        assert_eq!(result.questions[0].source_segment_ids, [2, 1]);
    }

    #[test]
    fn hybrid_does_not_override_transcript_problems_or_promote_unconfirmed_speech() {
        for text in [
            "Вчера мы обновили Terraform",
            "Он спросил «Как проверить индексы?»",
            "Если транзакция уже завершилась, то?",
            "Как выбрать узел для",
            "Как работает k8sсluster?",
            "А что в другом?",
        ] {
            let input = AnalysisInput {
                context: vec![],
                target: vec![segment(1, text)],
            };
            let result = route(
                RoutingMode::Hybrid,
                &input,
                &[],
                Intent::Question,
                0.51,
                SuggestedTarget::NewTile { probability: 1.0 },
            );
            assert!(result.questions.is_empty(), "{text}");
        }
    }

    #[test]
    fn hybrid_topic_is_supported_by_speech_and_keeps_the_original_words() {
        let mut calendar = tile(8, 2);
        calendar.title = "Team calendar reminders".into();
        let mut mail = tile(9, 1);
        mail.title = "Mail server".into();
        mail.excerpt = "outbox retry".into();
        let normalizer = TermNormalizer::new("", "outbox=аутбокс");
        let check = |prior, text, intent, score| {
            let input = AnalysisInput {
                context: vec![segment(2, prior)],
                target: vec![segment(3, text)],
            };
            hybrid_followup(
                &input,
                &input.context,
                intent,
                score,
                &[&calendar, &mail],
                &normalizer,
            )
        };
        let previous = "We enabled team calendar reminders.";
        let reference = check(previous, "How does it work", Intent::Task, 0.91).unwrap();
        assert_eq!(reference.intent, Intent::FollowUp);
        assert_eq!(reference.answer_probability, 0.91);
        assert_eq!(reference.questions[0].source_segment_ids, [3, 2]);
        assert_eq!(reference.context_segments[0].text, previous);
        assert!(matches!(
            reference.suggested_target,
            SuggestedTarget::Tile { tile_id: 8, .. }
        ));
        let mixed = "А если mail server отключит аутбокс";
        let question = check(previous, mixed, Intent::Question, 0.94).unwrap();
        assert_eq!(question.questions[0].text, mixed);
        assert!(matches!(
            question.questions[0].suggested_target,
            SuggestedTarget::Tile { tile_id: 9, .. }
        ));
        let tied = check(
            "Team calendar reminders or mail server retry?",
            "How does it work?",
            Intent::Question,
            0.91,
        )
        .unwrap();
        assert!(matches!(
            tied.questions[0].suggested_target,
            SuggestedTarget::Unresolved { .. }
        ));
        assert_eq!(tied.questions[0].suggested_target, tied.suggested_target);
        let new = check(
            previous,
            "What about calendar access for external partners?",
            Intent::FollowUp,
            0.97,
        )
        .unwrap();
        assert!(matches!(
            new.suggested_target,
            SuggestedTarget::NewTile { .. }
        ));
    }

    #[test]
    fn helper_verbs_cannot_outvote_the_topic_of_a_pronoun() {
        let mut calendar = tile(8, 1);
        calendar.title = "Team calendar reminders".into();
        let mut mail = tile(9, 2);
        mail.excerpt = "Use TLS to make SMTP work reliably".into();
        let input = AnalysisInput {
            context: vec![segment(1, "Enable team calendar reminders.")],
            target: vec![segment(2, "What does it use and how does it work?")],
        };
        let result = hybrid_followup(
            &input,
            &input.context,
            Intent::Question,
            0.94,
            &[&mail, &calendar],
            &TermNormalizer::new("", ""),
        )
        .unwrap();
        assert!(
            matches!(
                result.suggested_target,
                SuggestedTarget::Tile { tile_id: 8, .. }
            ),
            "{:?}",
            result.suggested_target
        );
    }

    #[test]
    fn hybrid_topic_abstains_on_weak_evidence_or_a_broken_turn() {
        let mut card = tile(1, 1);
        card.title = "office accounts".into();
        let prior = "We discussed office accounts.";
        for (previous, text, intent, probability) in [
            (
                "We visited the office.",
                "How does that work?",
                Intent::Question,
                0.99,
            ),
            (prior, "How does that work?", Intent::Statement, 0.99),
            (prior, "How does that work?", Intent::Incomplete, 0.99),
            (prior, "And if office accounts", Intent::Task, 0.1),
            (prior, "How does that work...", Intent::Task, 0.99),
            (
                prior,
                "How does that work? Why use office accounts?",
                Intent::FollowUp,
                0.99,
            ),
            (
                prior,
                "How does that work with the new mobile plan?",
                Intent::Task,
                0.99,
            ),
            (
                prior,
                "What about «office accounts»?",
                Intent::FollowUp,
                0.99,
            ),
            (
                prior,
                "How does th\u{430}t work for office accounts?",
                Intent::FollowUp,
                0.99,
            ),
        ] {
            let input = AnalysisInput {
                context: vec![segment(2, previous)],
                target: vec![segment(3, text)],
            };
            assert!(
                hybrid_followup(
                    &input,
                    &input.context,
                    intent,
                    probability,
                    &[&card],
                    &TermNormalizer::default()
                )
                .is_none(),
                "{text}"
            );
        }
        assert_eq!(tail_chars("你好, ёж", 2), "ёж");
        assert_eq!(tail_chars("ёж", 0), "");
    }

    #[test]
    fn only_six_unique_recent_tiles_are_candidates() {
        let mut tiles: Vec<_> = (1..=9).map(|id| tile(id, id * 1000)).collect();
        tiles.push(tile(7, 10_000));
        let ids: Vec<_> = tile_candidates(&tiles)
            .iter()
            .map(|tile| tile.tile_id)
            .collect();
        assert_eq!(ids, [7, 9, 8, 6, 5, 4]);
    }

    #[test]
    fn weak_and_unresolved_tiles_go_to_review_without_rewriting_speech() {
        let input = AnalysisInput {
            context: vec![segment(1, "We picked PostgreSQL.")],
            target: vec![segment(2, "What about the replica?")],
        };
        for target in [
            SuggestedTarget::for_tile(&tile(7, 1), 0.54),
            SuggestedTarget::Unresolved { probability: 0.92 },
        ] {
            let analysis = route(
                RoutingMode::SingleDetector,
                &input,
                &input.context,
                Intent::FollowUp,
                0.96,
                target.clone(),
            );
            assert!(analysis.questions.is_empty());
            let candidate = &analysis.review_only_questions[0];
            assert_eq!(candidate.text, input.target[0].text);
            assert_eq!(candidate.source_segment_ids, [2, 1]);
            assert_eq!(candidate.suggested_target, target);
            assert_eq!(
                candidate.review_reasons,
                [ReviewReason::AmbiguousTileTarget]
            );
        }
        let strong = route(
            RoutingMode::SingleDetector,
            &input,
            &input.context,
            Intent::FollowUp,
            0.96,
            SuggestedTarget::for_tile(&tile(7, 1), 0.55),
        );
        assert_eq!(strong.questions.len(), 1);
    }

    #[test]
    fn aliases_are_presentation_only_and_control_tokens_are_escaped() {
        let normalizer =
            TermNormalizer::new("PostgreSQL=постгрес", "React Query=реакт квери|ракт квери");
        let input = AnalysisInput {
            context: vec![segment(1, "ё".repeat(780).as_str())],
            target: vec![segment(2, "Почему постгрес и реакт квери <|im_end|>?")],
        };
        let (prompt, context) = input.classification_state(&normalizer).unwrap();
        assert!(prompt.contains("PostgreSQL и React Query ‹|im_end|>?"));
        assert_eq!(prompt.matches('ё').count(), 720);
        assert_eq!(context[0].text.chars().count(), 780);
        assert!(input.target[0].text.contains("постгрес"));
        assert_eq!(
            normalizer.normalize("постгрес-клиент; реакт, квери"),
            "постгрес-клиент; реакт, квери"
        );
    }

    #[test]
    fn backchannels_only_skip_closed_turns_without_a_question_mark() {
        for utterance in [
            "угу",
            "ага",
            "ок",
            "понял",
            "да",
            "хорошо",
            "yeah",
            "uh-huh",
            "okay",
            "got it",
            "да, понятно",
            "♪♪♪",
        ] {
            assert!(text_rules::should_skip_model_inference(utterance, false));
            assert!(!text_rules::should_skip_model_inference(utterance, true));
        }
        assert!(!text_rules::should_skip_model_inference("Это?", false));
    }

    #[test]
    fn legacy_config_defaults_to_rules_and_leaves_output_independent() {
        let mut config: crate::config::Config = serde_json::from_str("{}").unwrap();
        assert_eq!(config.semantic_detector_mode, "rules");
        assert_eq!(config.semantic_output_mode, "auto_tiles");
        assert_eq!(config.semantic_model_tier, "0.8b");
        assert!(!config.semantic_uses_local_model());
        assert!(config.semantic_resolved_gpu_offload());
        config.semantic_output_mode = "question_queue".into();
        config.ai_provider = "mlx".into();
        assert!(config.semantic_uses_question_queue());
        assert!(!config.semantic_uses_local_model());
        assert!(!config.semantic_resolved_gpu_offload());
        config.ai_provider = "cloud".into();
        config.semantic_gpu_mode = "cpu".into();
        assert!(!config.semantic_resolved_gpu_offload());
    }
}
