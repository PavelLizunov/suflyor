//! Text-only intent classification and follow-up routing. Does not generate answers.

pub mod gguf_patch;
pub mod live;
pub mod models;
mod server;
mod text_rules;

pub use text_rules::TermNormalizer;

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

#[derive(Debug, Clone, Serialize, Deserialize)]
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
            let tail: String = normalized
                .chars()
                .rev()
                .take(remaining)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            remaining = remaining.saturating_sub(tail.chars().count());
            previous.push(state_line(
                "Previous",
                segment.source,
                &tail,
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

fn route(
    input: &AnalysisInput,
    context: &[Segment],
    intent: Intent,
    answer_probability: f64,
    suggested_target: SuggestedTarget,
) -> Analysis {
    let context = if intent == Intent::FollowUp {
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

    let original = input.original();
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
        if answer_probability < READY_PROBABILITY {
            review_reasons.push(ReviewReason::UnclearMeaning);
        }
        if text_rules::has_interleaved_scripts(text) || text_rules::ends_in_bare_contrast(text) {
            review_reasons.push(ReviewReason::AmbiguousTranscript);
        }
        if context.is_empty()
            && !matches!(suggested_target, SuggestedTarget::Tile { .. })
            && text_rules::has_bare_reference(text)
        {
            review_reasons.push(ReviewReason::MissingReferent);
        }
        if suggested_target.needs_review() {
            review_reasons.push(ReviewReason::AmbiguousTileTarget);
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
            suggested_target: suggested_target.clone(),
        });
    }
    analysis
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
    Ok(route(input, &input.context, intent, probability, target))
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
        self.analyze_inner(input, open_tiles, normalizer, true)
            .await
    }

    /// Offline comparison needs the raw model, including on backchannels.
    pub async fn analyze_model_only(
        &mut self,
        input: &AnalysisInput,
        open_tiles: &[OpenTileSummary],
        normalizer: &TermNormalizer,
    ) -> Result<Analysis> {
        self.analyze_inner(input, open_tiles, normalizer, false)
            .await
    }

    async fn analyze_inner(
        &mut self,
        input: &AnalysisInput,
        open_tiles: &[OpenTileSummary],
        normalizer: &TermNormalizer,
        skip_noise: bool,
    ) -> Result<Analysis> {
        if self.request_in_flight {
            self.server.stop();
            bail!("previous semantic request was cancelled");
        }
        input.validate()?;
        if skip_noise
            && text_rules::should_skip_model_inference(&input.original(), input.target.len() > 1)
        {
            return Ok(route(
                input,
                &[],
                Intent::Statement,
                0.0,
                SuggestedTarget::NewTile { probability: 1.0 },
            ));
        }
        let (state, context) = input.classification_state(normalizer)?;

        self.request_in_flight = true;
        self.calls += 1;
        let response =
            tokio::time::timeout(self.request_timeout, self.server.classify_route(&state)).await;
        let (intent, probability) = self.finish_request(response)?;
        let target = if intent == Intent::FollowUp {
            let candidates = tile_candidates(open_tiles);
            if candidates.is_empty() {
                if text_rules::has_bare_reference(&input.original()) && context.is_empty() {
                    SuggestedTarget::Unresolved { probability: 1.0 }
                } else {
                    SuggestedTarget::NewTile { probability: 1.0 }
                }
            } else {
                self.request_in_flight = true;
                self.calls += 1;
                let target = tokio::time::timeout(
                    self.request_timeout,
                    self.server.classify_target_tile(&state, &candidates),
                )
                .await;
                self.finish_request(target)?
            }
        } else {
            SuggestedTarget::NewTile { probability: 1.0 }
        };
        Ok(route(input, context, intent, probability, target))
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

    fn is_running(&mut self) -> bool {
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
    fn joined_question_is_not_split_again_at_stt_punctuation() {
        let input = AnalysisInput {
            context: vec![],
            target: vec![
                segment(1, "Как выбрать узел?"),
                segment(2, "Как учесть его нагрузку?"),
            ],
        };
        let analysis = route(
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
