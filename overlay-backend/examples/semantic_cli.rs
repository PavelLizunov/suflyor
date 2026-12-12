//! Score labeled transcript windows without printing transcript or model output.

use anyhow::{bail, ensure, Context, Result};
use overlay_backend::semantic_engine::{
    analyze_rules, Analysis, AnalysisInput, Intent, OpenTileSummary, Segment, SemanticEngine,
    SemanticSource, SuggestedTarget, TermNormalizer, MAX_INPUT_BYTES,
};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const USAGE: &str = "semantic_cli --rules-only <windows.ndjson>\nsemantic_cli --model <llama-server> <patched.gguf> <patched-sha256> <windows.ndjson> [--gpu] [--threads N]";
const MAX_LINE_BYTES: usize = 6 * MAX_INPUT_BYTES + 16 * 1024;

#[derive(Deserialize)]
struct Window {
    id: String,
    #[serde(default)]
    previous: Vec<String>,
    current: String,
    #[serde(default)]
    open_tiles: Vec<OpenTileSummary>,
    expected_route: Intent,
    expected_target: Option<Target>,
    #[serde(default)]
    trigger_keywords: String,
    #[serde(default)]
    meeting_context: String,
}

impl Window {
    fn input(&self) -> AnalysisInput {
        let segment = |index: usize, text: String| Segment {
            id: index as u64 + 1,
            source: SemanticSource::System,
            timestamp_ms: index as u64 * 1000,
            text,
        };
        AnalysisInput {
            context: self
                .previous
                .iter()
                .cloned()
                .enumerate()
                .map(|(index, text)| segment(index, text))
                .collect(),
            target: vec![segment(self.previous.len(), self.current.clone())],
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "SCREAMING_SNAKE_CASE")]
enum Target {
    Attach { tile_id: u64 },
    New,
    Unresolved,
}

impl From<&SuggestedTarget> for Target {
    fn from(target: &SuggestedTarget) -> Self {
        match target {
            SuggestedTarget::Tile { tile_id, .. } => Self::Attach { tile_id: *tile_id },
            SuggestedTarget::NewTile { .. } => Self::New,
            SuggestedTarget::Unresolved { .. } => Self::Unresolved,
        }
    }
}

struct ModelOptions {
    executable: PathBuf,
    model: PathBuf,
    patched_sha256: String,
    gpu: bool,
    threads: usize,
}

fn parse_args() -> Result<Option<(PathBuf, Option<ModelOptions>)>> {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next().context(USAGE)?;
    if mode == "--help" || mode == "-h" {
        return Ok(None);
    }
    if mode == "--rules-only" {
        let input = args.next().context(USAGE)?;
        ensure!(args.next().is_none(), "{USAGE}");
        return Ok(Some((input.into(), None)));
    }
    ensure!(mode == "--model", "{USAGE}");
    let mut model = ModelOptions {
        executable: args.next().context(USAGE)?.into(),
        model: args.next().context(USAGE)?.into(),
        patched_sha256: args.next().context(USAGE)?.to_string_lossy().into_owned(),
        gpu: false,
        threads: 2,
    };
    let input = args.next().context(USAGE)?.into();
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--gpu") => model.gpu = true,
            Some("--threads") => {
                model.threads = args
                    .next()
                    .context(USAGE)?
                    .to_string_lossy()
                    .parse()
                    .context("expected thread count")?
            }
            _ => bail!("{USAGE}"),
        }
    }
    Ok(Some((input, Some(model))))
}

#[derive(Default)]
struct Scores {
    route_correct: usize,
    route_total: usize,
    target_correct: usize,
    target_total: usize,
    failed: usize,
}

impl Scores {
    fn record(&mut self, window: Window, result: Result<Analysis>, elapsed_ms: u128) {
        self.route_total += 1;
        let mut actual_route = None;
        let mut actual_target = None;
        if let Ok(analysis) = result {
            actual_route = Some(analysis.intent);
            if matches!(
                analysis.intent,
                Intent::Question | Intent::Task | Intent::FollowUp
            ) {
                actual_target = window
                    .expected_target
                    .map(|_| Target::from(&analysis.suggested_target));
            }
        } else {
            self.failed += 1;
        }
        self.route_correct += usize::from(actual_route == Some(window.expected_route));
        if let Some(expected) = window.expected_target {
            self.target_total += 1;
            self.target_correct += usize::from(actual_target == Some(expected));
        }
        println!(
            "{}",
            serde_json::json!({
                "id": window.id,
                "elapsed_ms": elapsed_ms,
                "route": actual_route,
                "expected_route": window.expected_route,
                "target": actual_target,
                "expected_target": window.expected_target,
            })
        );
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let Some((input, options)) = parse_args()? else {
        println!("{USAGE}");
        return Ok(());
    };
    let mut input =
        BufReader::new(std::fs::File::open(input).context("open labeled NDJSON input")?);
    let mut engine = if let Some(options) = options {
        let start = Instant::now();
        let model = SemanticEngine::start(
            &options.executable,
            &options.model,
            &options.patched_sha256,
            options.threads,
            options.gpu,
            Duration::from_secs(60),
        )
        .await?;
        eprintln!("semantic startup_ms={}", start.elapsed().as_millis());
        Some(model)
    } else {
        None
    };
    let mut line = Vec::new();
    let mut scores = Scores::default();
    for line_number in 1usize.. {
        line.clear();
        let length = input
            .by_ref()
            .take((MAX_LINE_BYTES + 1) as u64)
            .read_until(b'\n', &mut line)?;
        if length == 0 {
            break;
        }
        ensure!(
            length <= MAX_LINE_BYTES,
            "input line {line_number} exceeds the byte limit"
        );
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let window: Window = serde_json::from_slice(&line)
            .map_err(|_| anyhow::anyhow!("invalid labeled window at line {line_number}"))?;
        let input = window.input();
        let normalizer = TermNormalizer::new(&window.trigger_keywords, &window.meeting_context);
        let start = Instant::now();
        let result = match engine.as_mut() {
            Some(engine) => {
                engine
                    .analyze(&input, &window.open_tiles, &normalizer)
                    .await
            }
            None => analyze_rules(
                &input,
                &window.open_tiles,
                &window.trigger_keywords,
                &normalizer,
            ),
        };
        scores.record(window, result, start.elapsed().as_millis());
    }
    eprintln!(
        "mode={} route={}/{} target={}/{} failed={}",
        if engine.is_some() { "model" } else { "rules" },
        scores.route_correct,
        scores.route_total,
        scores.target_correct,
        scores.target_total,
        scores.failed
    );
    ensure!(scores.route_total > 0, "input contains no labeled windows");
    ensure!(
        scores.failed == 0,
        "one or more labeled windows could not be evaluated"
    );
    Ok(())
}
