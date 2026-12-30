use anyhow::{ensure, Context, Result};
use ort::{ep::CPU, inputs, session::Session, value::TensorRef};
use std::path::Path;

use crate::local_ai::GigaamV4Precision;

pub(super) struct Model {
    frontend: Session,
    recognizer: Session,
    tokens: Vec<String>,
    blank: usize,
}

impl Model {
    pub(super) fn load(dir: &Path, precision: GigaamV4Precision) -> Result<Self> {
        precision.verify_for_load(dir)?;
        let frontend = cpu_session(&dir.join("preprocessor.onnx"))?;
        let recognizer = cpu_session(&precision.model_path(dir))?;
        let blank: usize = recognizer
            .metadata()?
            .custom("blank_id")
            .context("missing GigaAM v4 blank token metadata")?
            .parse()?;
        let tokens = parse_tokens(&std::fs::read_to_string(dir.join("tokens.txt"))?)?;
        ensure!(
            tokens.get(blank).is_some_and(|token| token == "<blk>"),
            "invalid GigaAM v4 blank token"
        );
        Ok(Self {
            frontend,
            recognizer,
            tokens,
            blank,
        })
    }

    pub(super) fn transcribe(&mut self, samples: &[f32]) -> Result<String> {
        self.recognize(samples, None)
    }

    pub(super) fn recognize(
        &mut self,
        samples: &[f32],
        options: Option<&ort::session::RunOptions>,
    ) -> Result<String> {
        if samples.len() < 320 {
            return Ok(String::new());
        }
        // The synchronous frontend consumes both views before either slice expires.
        let lengths = [samples.len() as i64];
        let waveforms = TensorRef::from_array_view(([1, samples.len()], samples))?;
        let waveform_lengths = TensorRef::from_array_view(([1], &lengths[..]))?;
        let audio = inputs! {
            "waveforms" => waveforms,
            "waveform_lengths" => waveform_lengths,
        };
        let features = match options {
            Some(opts) => self.frontend.run_with_options(audio, opts)?,
            None => self.frontend.run(audio)?,
        };
        let inputs = inputs! {
            "features" => features.get("features").context("missing GigaAM v4 features")?,
            "feature_lengths" => features.get("feature_lengths").context("missing GigaAM v4 feature lengths")?,
        };
        let output = match options {
            Some(opts) => self.recognizer.run_with_options(inputs, opts)?,
            None => self.recognizer.run(inputs)?,
        };
        let mut values = output.values();
        let raw_logits = values.next().context("missing GigaAM v4 CTC logits")?;
        let raw_lengths = values.next().context("missing GigaAM v4 encoded length")?;
        let (shape, logits) = raw_logits.try_extract_tensor::<f32>()?;
        let (_, lengths) = raw_lengths.try_extract_tensor::<i64>()?;
        let &[1, frames, classes] = &shape[..] else {
            anyhow::bail!("invalid GigaAM v4 CTC shape");
        };
        ensure!(
            classes as usize == self.tokens.len(),
            "GigaAM v4 CTC vocabulary size mismatch"
        );
        let &[length] = lengths else {
            anyhow::bail!("invalid GigaAM v4 encoded length tensor");
        };
        ensure!(
            (0..=frames).contains(&length),
            "invalid GigaAM v4 CTC length"
        );
        let labels = logits
            .chunks_exact(self.tokens.len())
            .take(length as usize)
            .map(|row| {
                row.iter()
                    .enumerate()
                    .reduce(|best, next| if next.1 > best.1 { next } else { best })
                    .map_or(self.blank, |(id, _)| id)
            });
        Ok(decode(labels, &self.tokens, self.blank))
    }
}

fn cpu_session(path: &Path) -> Result<Session> {
    Ok(Session::builder()?
        .with_execution_providers([CPU::default().build()])
        .map_err(|error| anyhow::anyhow!("{error}"))?
        .with_intra_threads(2)
        .map_err(|error| anyhow::anyhow!("{error}"))?
        .commit_from_file(path)?)
}

fn parse_tokens(content: &str) -> Result<Vec<String>> {
    content
        .lines()
        .enumerate()
        .map(|(position, row)| {
            let (token, index) = row
                .rsplit_once(' ')
                .context("invalid GigaAM v4 token row")?;
            ensure!(
                index.parse::<usize>()? == position,
                "non-sequential GigaAM v4 vocabulary"
            );
            Ok(token.replace('▁', " "))
        })
        .collect()
}

fn decode(labels: impl IntoIterator<Item = usize>, tokens: &[String], blank: usize) -> String {
    let mut result = String::new();
    let mut previous = blank;
    for label in labels {
        if label != previous && label != blank {
            if let Some(token) = tokens.get(label) {
                result.push_str(token);
            }
        }
        previous = label;
    }
    result.trim().to_owned()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn ctc_preserves_spaces_case_and_blank_separated_repeats() {
        let tokens = parse_tokens("▁ 0\nБ 1\nk 2\n<blk> 3").unwrap();
        assert_eq!(decode([1, 1, 0, 2, 2, 3, 2], &tokens, 3), "Б kk");
        assert!(parse_tokens("▁ 0\nБ 2").is_err());
        assert!(parse_tokens("▁ 0\nБ 0").is_err());
    }

    #[tokio::test]
    #[ignore = "requires a 16 kHz WAV and local v4 packages or explicit download opt-in"]
    async fn real_gigaam_v4_recognizes_speech() {
        let root = std::env::var_os("SUFLYOR_GIGAAM_V4_TEST_MODELS").unwrap();
        let wav = std::env::var_os("SUFLYOR_GIGAAM_V4_TEST_WAV").unwrap();
        let mut reader = hound::WavReader::open(wav).unwrap();
        assert_eq!(reader.spec().sample_rate, 16_000);
        assert_eq!(reader.spec().channels, 1);
        let pcm: Vec<_> = reader
            .samples::<i16>()
            .map(|sample| sample.unwrap())
            .collect();
        for precision in [GigaamV4Precision::Int8, GigaamV4Precision::Int4] {
            let download = std::env::var("SUFLYOR_GIGAAM_V4_TEST_DOWNLOAD").as_deref() == Ok("1");
            let dir = if download {
                precision
                    .install(
                        Path::new(&root),
                        &std::sync::atomic::AtomicBool::new(false),
                        &|_| {},
                    )
                    .unwrap()
            } else {
                precision.directory(Path::new(&root))
            };
            let cfg = crate::config::SttBackendCfg::Gigaam {
                model_dir: dir.to_string_lossy().into_owned(),
            };
            let text = crate::stt::transcribe_once(&cfg, &pcm, None, None).await;
            let text = text.unwrap().to_lowercase();
            if download {
                assert!(
                    text.contains("country") && text.contains("ask"),
                    "{precision:?}"
                );
            } else {
                assert!(text.contains("привет"), "{precision:?}");
            }
            crate::stt::reset_gigaam_cache();
        }
    }
}
