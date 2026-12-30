//! Exercise production buffering, VAD, multipart transport and event dispatch
//! with synthetic PCM and a loopback Whisper-compatible endpoint.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use overlay_backend::{
    audio::{AudioChunk, AudioSource},
    config::SttBackendCfg,
    stt,
};
use std::{io::Cursor, time::Duration};
use tiny_http::{Method, Response, Server};
use tokio::{sync::mpsc, time::timeout};

const BLOCK: usize = 3_200;
const WAIT: Duration = Duration::from_secs(8);

fn pipeline() -> (
    Server,
    mpsc::Sender<AudioChunk>,
    mpsc::Receiver<stt::TranscriptEvent>,
) {
    let server = Server::http("127.0.0.1:0").unwrap();
    let (send, audio) = mpsc::channel(64);
    let events = stt::spawn(audio, whisper(&server), None, None, Default::default());
    (server, send, events)
}

fn whisper(server: &Server) -> SttBackendCfg {
    SttBackendCfg::Whisper {
        base_url: format!("http://{}/v1/", server.server_addr()),
        bearer: String::new(),
        model: "test-voice".into(),
    }
}

fn push(tx: &mpsc::Sender<AudioChunk>, source: AudioSource, index: u64, level: i16) {
    tx.try_send(AudioChunk {
        source,
        pcm_i16: vec![level; BLOCK],
        timestamp_ms: (index + 1) * 200,
    })
    .unwrap();
}

fn receive(server: &Server) -> (tiny_http::Request, Vec<i16>) {
    let mut req = server.recv_timeout(WAIT).unwrap().expect("no STT request");
    assert_eq!(req.method(), &Method::Post);
    assert_eq!(req.url(), "/v1/audio/transcriptions");
    assert!(!req.headers().iter().any(|h| h.field.equiv("Authorization")));
    let mut body = Vec::new();
    req.as_reader().read_to_end(&mut body).unwrap();
    let start = body
        .windows(4)
        .position(|w| w == b"RIFF")
        .expect("missing WAV");
    let prefix = std::str::from_utf8(&body[..start]).unwrap();
    assert!(prefix.contains("test-voice") && prefix.contains("audio.wav"));
    let bytes = &body[start..];
    let end = 8 + u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let wav = hound::WavReader::new(Cursor::new(&bytes[..end])).unwrap();
    let spec = wav.spec();
    assert_eq!(
        (spec.sample_rate, spec.channels, spec.bits_per_sample),
        (16_000, 1, 16)
    );
    (req, wav.into_samples::<i16>().map(Result::unwrap).collect())
}

#[tokio::test]
async fn a_local_http_url_never_gets_intermediate_audio_and_one_shot_adds_no_vad_tail() {
    let server = Server::http("127.0.0.1:0").unwrap();
    let cfg = whisper(&server);
    let (send, audio) = mpsc::channel(64);
    let (offered, mut drafts) = mpsc::unbounded_channel();
    let mut events = stt::spawn_live(
        audio,
        whisper(&server),
        None,
        None,
        Default::default(),
        Some(std::sync::Arc::new(move |_| {
            let _ = offered.send(());
        })),
    );
    // 600 ms of silence split two voiced parts. Only the following 800 ms
    // ends the question. The ad-hoc recording has no trailing silence at all.
    let levels = [450, 450, 0, 0, 0, -680, -680, 0, 0, 0, 0];
    let responder = tokio::task::spawn_blocking(move || {
        for expected in [
            levels
                .into_iter()
                .flat_map(|v| [v; BLOCK])
                .collect::<Vec<_>>(),
            vec![510; BLOCK],
        ] {
            let (req, pcm) = receive(&server);
            assert!(pcm == expected, "unexpected partial or padded WAV");
            req.respond(Response::from_string(r#"{"text":"Complete question"}"#))
                .unwrap();
        }
        server
    });
    for (index, level) in levels.into_iter().enumerate() {
        push(&send, AudioSource::System, index as u64, level);
    }
    drop(send);
    let line = timeout(WAIT, events.recv()).await.unwrap().unwrap();
    assert_eq!(line.text, "Complete question");
    assert_eq!(line.speech_end_ts_ms, 1_400);
    assert!(timeout(WAIT, events.recv()).await.unwrap().is_none());
    assert!(drafts.try_recv().is_err());
    let once = stt::transcribe_once(&cfg, &[510; BLOCK], None, None)
        .await
        .unwrap();
    assert_eq!(once, line.text);
    assert!(responder.await.unwrap().try_recv().unwrap().is_none());
}

#[tokio::test]
async fn interleaved_sources_keep_their_pcm_and_voice_onsets_and_reject_a_single_spike() {
    let (server, tx, mut events) = pipeline();
    let responder = tokio::task::spawn_blocking(move || {
        for _ in 0..2 {
            let (req, pcm) = receive(&server);
            let (start, level, reply) = if pcm[0] == 400 {
                (0, 400, "System question")
            } else {
                (2, -600, "Microphone answer")
            };
            let mut expected = vec![0; (start + 2 + 4) * BLOCK];
            expected[start * BLOCK..(start + 2) * BLOCK].fill(level);
            assert!(pcm == expected, "wrong channel, padding or VAD boundary");
            req.respond(Response::from_string(
                serde_json::json!({"text": reply}).to_string(),
            ))
            .unwrap();
        }
        server
    });
    // The mic starts two blocks late. Its voiced fraction is exactly 25%.
    for i in 0..8 {
        if i < 6 {
            push(&tx, AudioSource::System, i, if i < 2 { 400 } else { 0 });
        }
        push(
            &tx,
            AudioSource::Mic,
            i,
            if (2..4).contains(&i) { -600 } else { 0 },
        );
    }
    for i in 8..13 {
        push(&tx, AudioSource::Mic, i, if i == 8 { 900 } else { 0 });
    }
    drop(tx);
    let mut rows = Vec::new();
    while let Some(event) = timeout(WAIT, events.recv()).await.unwrap() {
        assert_eq!(
            event.flush_reason,
            overlay_backend::stt::FlushReason::Silence
        );
        assert_eq!(event.speech_end_ts_ms, event.timestamp_ms + 400);
        assert_eq!(
            event.segment_id,
            if event.source == AudioSource::System {
                1
            } else {
                2
            }
        );
        rows.push((event.timestamp_ms, event.source, event.text));
    }
    let server = responder.await.unwrap();
    assert!(server.try_recv().unwrap().is_none());
    rows.sort_by_key(|row| row.0);
    assert_eq!(
        rows,
        [
            (0, AudioSource::System, "System question".to_owned()),
            (400, AudioSource::Mic, "Microphone answer".to_owned()),
        ]
    );
}

#[tokio::test]
async fn permanent_failure_and_hallucination_do_not_poison_the_next_utterance() {
    let (server, tx, mut events) = pipeline();
    let responder = tokio::task::spawn_blocking(move || {
        let mut seen = Vec::new();
        for _ in 0..3 {
            let (req, pcm) = receive(&server);
            seen.push(pcm[0]);
            let (status, text) = match pcm[0] {
                100 => (401, "Invalid credentials"),
                200 => (200, "Thanks for watching!"),
                300 => (200, "Ready for the demo"),
                _ => panic!("unexpected audio"),
            };
            req.respond(
                Response::from_string(serde_json::json!({"text": text}).to_string())
                    .with_status_code(status),
            )
            .unwrap();
        }
        seen.sort_unstable();
        assert_eq!(seen, [100, 200, 300]);
        server
    });
    for i in 0..18 {
        let level = if i % 6 < 2 {
            (i / 6 + 1) as i16 * 100
        } else {
            0
        };
        push(&tx, AudioSource::System, i, level);
    }
    drop(tx);
    let event = timeout(WAIT, events.recv()).await.unwrap().unwrap();
    assert_eq!(event.text, "Ready for the demo");
    assert_eq!(event.timestamp_ms, 2400);
    assert_eq!(event.segment_id, 3);
    assert_eq!(event.speech_end_ts_ms, 2800);
    assert!(timeout(WAIT, events.recv()).await.unwrap().is_none());
    assert!(responder.await.unwrap().try_recv().unwrap().is_none());
}

#[tokio::test]
async fn stopping_live_transcription_cancels_queued_and_in_flight_requests() {
    let (server, tx, mut events) = pipeline();
    let server = std::sync::Arc::new(server);
    let mut pending = Vec::new();
    // Fill each HTTP slot before opening the next. A simultaneous burst can
    // strand connections in tiny_http's four-worker queue while all four
    // workers wait for the responses we intentionally withhold.
    for start in (0..48).step_by(6) {
        for i in start..start + 6 {
            push(&tx, AudioSource::System, i, if i % 6 < 2 { 400 } else { 0 });
        }
        if pending.len() < 6 {
            let server = server.clone();
            let request = tokio::task::spawn_blocking(move || receive(&server).0)
                .await
                .unwrap();
            pending.push(request);
        }
    }
    // One sender belongs to the open pipeline, one to each live utterance.
    // Check that the final two are actually queued before closing the session.
    timeout(WAIT, async {
        while events.sender_strong_count() < 1 + 8 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("two extra utterances were not queued");
    drop(tx);

    // Closing the transcript receiver is how the session stops listening.
    // Keep HTTP responses pending. Nothing should need a response or a retry
    // to release a permit, the queued PCM and all transcript senders.
    events.close();
    timeout(WAIT, async {
        while events.sender_strong_count() > 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("STT tasks outlived the stopped session");
    assert!(server.try_recv().unwrap().is_none());
    drop(pending);
}

#[tokio::test]
async fn a_listening_consumer_still_receives_a_retry_after_audio_input_ends() {
    let (server, tx, mut events) = pipeline();
    let responder = tokio::task::spawn_blocking(move || {
        let (first, original) = receive(&server);
        first.respond(Response::empty(503)).unwrap();
        let (second, retried) = receive(&server);
        assert!(original == retried, "retry changed the utterance");
        second
            .respond(Response::from_string(r#"{"text":"After retry"}"#))
            .unwrap();
        server
    });
    for i in 0..6 {
        push(&tx, AudioSource::Mic, i, if i < 2 { 450 } else { 0 });
    }
    drop(tx);
    let event = timeout(WAIT, events.recv()).await.unwrap().unwrap();
    assert_eq!(event.source, AudioSource::Mic);
    assert_eq!(event.timestamp_ms, 0);
    assert_eq!(event.text, "After retry");
    assert!(timeout(WAIT, events.recv()).await.unwrap().is_none());
    assert!(responder.await.unwrap().try_recv().unwrap().is_none());
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
#[test]
fn gigaam_v3_fft_reuse_leaves_no_energy_in_the_next_silent_frame() {
    use transcribe_rs::features::{compute_mel, MelConfig, WindowType};
    let config = MelConfig {
        num_mels: 64,
        n_fft: 320,
        hop_length: 160,
        pre_emphasis: None,
        window: WindowType::Hann,
        f_min: 0.0,
        f_max: Some(8000.0),
        snip_edges: false,
        ..Default::default()
    };
    let mut audio = [0.0; 480];
    audio[81] = 0.9;
    for (n, frames) in [(319, 0), (320, 1), (479, 1), (480, 2)] {
        let result = compute_mel(&audio[..n], &config);
        assert_eq!(result.dim(), (frames, 64));
    }
    let together = compute_mel(&audio, &config);
    let silent = compute_mel(&audio[160..], &config);
    assert_ne!(together.row(0), silent.row(0));
    assert_eq!(together.row(1), silent.row(0));
}
