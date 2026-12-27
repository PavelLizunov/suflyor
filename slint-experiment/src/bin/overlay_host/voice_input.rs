//! Voice notes in profiles and answer cards share one microphone and STT path.
use super::{diagnostics, try_acquire_mic, MicGuard};
use overlay_backend::{
    audio,
    config::{Config, SttBackendCfg},
    stt,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;

const MAX_RECORDING: Duration = Duration::from_secs(30);

/// A blocking capture can outlive its cancelled async parent.
pub(super) struct StopRecording(pub(super) Arc<AtomicBool>);

impl Drop for StopRecording {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// One bound for held keys, tile voice messages and profile notes. Await device
/// cleanup before handing the microphone back or delivering the recorded audio.
pub(super) async fn record(
    stop: StopRecording,
    capture: impl FnOnce(Arc<AtomicBool>) -> anyhow::Result<Vec<i16>> + Send + 'static,
) -> anyhow::Result<Vec<i16>> {
    let signal = stop.0.clone();
    let mut task = tokio::task::spawn_blocking(move || capture(signal));
    match tokio::time::timeout(MAX_RECORDING, &mut task).await {
        Ok(result) => result?,
        Err(_) => {
            drop(stop);
            task.await?
        }
    }
}

pub(super) fn recording_error(error: &anyhow::Error, ru: bool) -> &'static str {
    diagnostics::mic_record_error(error, ru).unwrap_or(if ru {
        "Не удалось записать звук"
    } else {
        "Could not record audio"
    })
}

pub(super) struct Dictation {
    mic: MicGuard,
    device: Option<String>,
    backend: SttBackendCfg,
    language: Option<String>,
    prompt: Option<String>,
    stop: StopRecording,
    ru: bool,
}

impl Dictation {
    pub(super) fn begin(c: &Config) -> Result<(Self, Arc<AtomicBool>), &'static str> {
        let ru = c.ui_is_ru();
        let backend = c.stt_backend();
        if matches!(&backend, SttBackendCfg::Cloud { api_key, .. } if api_key.trim().is_empty()) {
            return Err(if ru {
                "STT · нет ключа"
            } else {
                "STT · no API key"
            });
        }
        let mic = try_acquire_mic().ok_or(if ru {
            "STT · микрофон занят"
        } else {
            "STT · microphone busy"
        })?;
        let stop = Arc::new(AtomicBool::new(false));
        Ok((
            Self {
                mic,
                device: c.mic_capture_device(),
                backend,
                language: c.stt_language.clone(),
                prompt: stt::build_whisper_prompt(&c.trigger_keywords, &c.meeting_context),
                stop: StopRecording(stop.clone()),
                ru,
            },
            stop,
        ))
    }

    pub(super) async fn transcribe(
        self,
        captured: impl FnOnce(tokio::sync::oneshot::Sender<()>),
    ) -> Result<String, String> {
        let Self {
            mic,
            device,
            backend,
            language,
            prompt,
            stop,
            ru,
        } = self;
        let pcm = record(stop, move |signal| {
            let _mic = mic;
            audio::record_source_until_stop(audio::AudioSource::Mic, device, None, signal)
        })
        .await
        .map_err(|e| recording_error(&e, ru))?;
        if pcm.len() < 4800 {
            return Ok(String::new());
        }
        // A close or an undo can be queued while the device is shutting down.
        // Only the UI thread can confirm the original request still exists.
        let (permit, approved) = tokio::sync::oneshot::channel();
        captured(permit);
        if approved.await.is_err() {
            return Ok(String::new());
        }
        stt::transcribe_once(&backend, &pcm, language.as_deref(), prompt.as_deref())
            .await
            .map_err(|e| transcription_error(&e, ru))
    }
}

pub(super) fn transcription_error(error: &anyhow::Error, ru: bool) -> String {
    match error.downcast_ref::<overlay_backend::RateLimit>() {
        Some(limit) => slint_replay::app_state::speech_rate_limit_text(*limit, ru),
        None if ru => "Не удалось распознать речь. Проверьте настройки STT.".into(),
        None => "Could not transcribe. Check the STT settings.".into(),
    }
}
