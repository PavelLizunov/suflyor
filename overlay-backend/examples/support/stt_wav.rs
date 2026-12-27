use anyhow::{bail, Context, Result};

pub(super) fn read_pcm(path: &str) -> Result<Vec<i16>> {
    let mut reader = hound::WavReader::open(path).context("open probe WAV")?;
    let spec = reader.spec();
    if spec.channels != 1
        || spec.sample_rate != 16_000
        || spec.bits_per_sample != 16
        || spec.sample_format != hound::SampleFormat::Int
    {
        bail!("probe WAV must be 16 kHz mono signed 16-bit PCM");
    }
    let samples = reader
        .samples::<i16>()
        .collect::<std::result::Result<Vec<_>, _>>()
        .context("decode probe WAV")?;
    if samples.is_empty() {
        bail!("probe WAV is empty");
    }
    Ok(samples)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn reader_requires_non_empty_mono_speech_pcm() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.wav");
        let name = path.to_str().unwrap();
        for (rate, channels, samples, valid) in [
            (16_000, 1, 2, true),
            (16_000, 1, 0, false),
            (16_000, 2, 2, false),
            (48_000, 1, 2, false),
        ] {
            let spec = hound::WavSpec {
                channels,
                sample_rate: rate,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut writer = hound::WavWriter::create(&path, spec).unwrap();
            for _ in 0..samples {
                writer.write_sample(123_i16).unwrap();
            }
            writer.finalize().unwrap();
            let result = read_pcm(name);
            if valid {
                assert_eq!(result.unwrap(), [123, 123]);
            } else {
                assert!(result.is_err());
            }
        }
    }
}
