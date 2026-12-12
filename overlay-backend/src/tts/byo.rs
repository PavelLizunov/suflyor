use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, ensure, Result};
use reqwest::header::{CONTENT_ENCODING, CONTENT_TYPE};
use serde::Serialize;

use crate::credentials::{self, SecretSlot};

pub const ENGINE: &str = "openai-tts";
pub const VOICE: &str = "coral";
const ENDPOINT: &str = "https://api.openai.com/v1/audio/speech";
const MODEL: &str = "gpt-4o-mini-tts";
const SHUTDOWN_UTC_SECONDS: u64 = 1_799_193_600;
const MAX_TEXT_CHARS: usize = 4096;
const SAMPLE_RATE: u32 = 24_000;
const MAX_PCM_BYTES: usize = 120 * SAMPLE_RATE as usize * 2;
const WAV_HEADER_BYTES: usize = 44;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechError {
    MissingKey,
    Unavailable,
    Cancelled,
}

impl std::fmt::Display for SpeechError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::MissingKey => "OpenAI voice needs a saved OpenAI API key",
            Self::Unavailable => "OpenAI voice is no longer available",
            Self::Cancelled => "OpenAI voice request cancelled",
        })
    }
}

impl std::error::Error for SpeechError {}

#[derive(Serialize)]
struct SpeechRequest<'a> {
    model: &'static str,
    voice: &'static str,
    response_format: &'static str,
    input: &'a str,
}

fn available_at(now: SystemTime) -> bool {
    now.duration_since(UNIX_EPOCH)
        .is_ok_and(|elapsed| elapsed.as_secs() < SHUTDOWN_UTC_SECONDS)
}

#[must_use]
pub fn is_available() -> bool {
    cfg!(windows) && available_at(SystemTime::now())
}

#[must_use]
pub fn has_key() -> bool {
    is_available() && read_key().is_ok()
}

fn read_key() -> Result<String> {
    credentials::read(SecretSlot::OpenAi)
        .map_err(|_| anyhow!("OpenAI voice could not read the protected API key"))?
        .filter(|key| !key.trim().is_empty())
        .ok_or_else(|| SpeechError::MissingKey.into())
}

pub async fn synthesize(text: &str) -> Result<Vec<u8>> {
    synthesize_if(text, || true).await
}

pub async fn synthesize_if(text: &str, allowed: impl FnOnce() -> bool) -> Result<Vec<u8>> {
    ensure!(is_available(), SpeechError::Unavailable);
    let body = request_body(text)?;
    let key = read_key()?;
    let client = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(40))
        .build()
        .map_err(|_| anyhow!("OpenAI voice request could not be prepared"))?;
    let request = client.post(ENDPOINT).bearer_auth(key.trim()).json(&body);
    ensure!(is_available(), SpeechError::Unavailable);
    ensure!(allowed(), SpeechError::Cancelled);
    let mut response = request
        .send()
        .await
        .map_err(|_| anyhow!("OpenAI voice request failed"))?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "OpenAI voice request was not accepted"
    );
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok());
    ensure!(
        content_type.is_some_and(is_pcm_content_type),
        "OpenAI voice returned an unexpected response format"
    );
    ensure!(
        response
            .headers()
            .get(CONTENT_ENCODING)
            .is_none_or(|value| {
                value
                    .to_str()
                    .is_ok_and(|encoding| encoding.eq_ignore_ascii_case("identity"))
            }),
        "OpenAI voice returned an unexpected audio encoding"
    );
    let declared_size = response.content_length();
    ensure!(
        declared_size.is_none_or(|size| size > 0 && size <= MAX_PCM_BYTES as u64 && size % 2 == 0),
        "OpenAI voice returned an invalid audio length"
    );
    let mut wav = vec![0; WAV_HEADER_BYTES];
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow!("OpenAI voice audio could not be read"))?
    {
        ensure!(
            chunk.len() <= MAX_PCM_BYTES + WAV_HEADER_BYTES - wav.len(),
            "OpenAI voice returned too much audio"
        );
        wav.extend_from_slice(&chunk);
    }
    ensure!(
        declared_size.is_none_or(|size| size == (wav.len() - WAV_HEADER_BYTES) as u64),
        "OpenAI voice returned incomplete audio"
    );
    complete_wav(&mut wav)?;
    Ok(wav)
}

fn request_body(text: &str) -> Result<SpeechRequest<'_>> {
    let text = text.trim();
    ensure!(
        !text.is_empty()
            && text.len() <= MAX_TEXT_CHARS * 4
            && text.chars().take(MAX_TEXT_CHARS + 1).count() <= MAX_TEXT_CHARS,
        "OpenAI voice requires nonempty text of up to 4096 characters"
    );
    Ok(SpeechRequest {
        model: MODEL,
        voice: VOICE,
        response_format: "pcm",
        input: text,
    })
}

fn is_pcm_content_type(value: &str) -> bool {
    let Some(media) = value.split(';').next().map(str::trim) else {
        return false;
    };
    ["audio/pcm", "application/octet-stream"]
        .iter()
        .any(|allowed| media.eq_ignore_ascii_case(allowed))
}

fn complete_wav(wav: &mut [u8]) -> Result<()> {
    let pcm_bytes = wav.len().saturating_sub(WAV_HEADER_BYTES);
    ensure!(
        (2..=MAX_PCM_BYTES).contains(&pcm_bytes) && pcm_bytes.is_multiple_of(2),
        "OpenAI voice returned invalid PCM audio"
    );
    let data_bytes = u32::try_from(pcm_bytes)?;
    wav[..4].copy_from_slice(b"RIFF");
    wav[4..8].copy_from_slice(&(36 + data_bytes).to_le_bytes());
    wav[8..16].copy_from_slice(b"WAVEfmt ");
    wav[16..20].copy_from_slice(&16u32.to_le_bytes());
    wav[20..24].copy_from_slice(&[1, 0, 1, 0]);
    wav[24..28].copy_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav[28..32].copy_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    wav[32..36].copy_from_slice(&[2, 0, 16, 0]);
    wav[36..40].copy_from_slice(b"data");
    wav[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn stops_at_start_of_january_6_2027_utc() {
        let cutoff = UNIX_EPOCH + Duration::from_secs(1_799_193_600);
        assert!(available_at(cutoff - Duration::from_millis(1)));
        assert!(!available_at(cutoff));
        assert!(!available_at(cutoff + Duration::from_secs(1)));
        assert!(!available_at(UNIX_EPOCH - Duration::from_secs(1)));
    }

    #[test]
    fn request_contract_is_fixed_and_input_is_bounded() {
        assert_eq!(ENDPOINT, "https://api.openai.com/v1/audio/speech");
        let body = request_body("  Voice test.  ").unwrap();
        assert_eq!(
            serde_json::to_value(body).unwrap(),
            serde_json::json!({
                "model": "gpt-4o-mini-tts",
                "voice": "coral",
                "response_format": "pcm",
                "input": "Voice test."
            })
        );
        assert!(request_body("  ").is_err());
        assert!(request_body(&"🙂".repeat(MAX_TEXT_CHARS)).is_ok());
        assert!(request_body(&"a".repeat(MAX_TEXT_CHARS + 1)).is_err());
    }

    #[test]
    fn validates_pcm_and_wraps_it_as_mono_24khz_wav() {
        assert!(is_pcm_content_type("audio/pcm"));
        assert!(is_pcm_content_type("application/octet-stream"));
        assert!(!is_pcm_content_type("application/json"));
        assert!(!is_pcm_content_type("audio/wav"));
        assert!(complete_wav(&mut [0; WAV_HEADER_BYTES]).is_err());
        assert!(complete_wav(&mut [0; WAV_HEADER_BYTES + 1]).is_err());
        assert!(complete_wav(&mut vec![0; WAV_HEADER_BYTES + MAX_PCM_BYTES + 2]).is_err());
        let mut wav = vec![0; WAV_HEADER_BYTES];
        wav.extend_from_slice(&[0, 128, 255, 127]);
        complete_wav(&mut wav).unwrap();
        let mut reader = hound::WavReader::new(std::io::Cursor::new(wav)).unwrap();
        assert_eq!(reader.spec().sample_rate, 24_000);
        assert_eq!(reader.spec().channels, 1);
        assert_eq!(reader.spec().bits_per_sample, 16);
        assert_eq!(
            reader
                .samples::<i16>()
                .collect::<hound::Result<Vec<_>>>()
                .unwrap(),
            [i16::MIN, i16::MAX]
        );
    }
}
