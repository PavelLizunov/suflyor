//! Structural guard for explicit read-aloud requests and visible failures.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::path::Path;

fn between<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
    let tail = source.split_once(start).expect(start).1;
    tail.split_once(end).expect(end).0
}

#[test]
fn explicit_speech_replaces_the_current_utterance() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = fs::read_to_string(root.join("src/bin/overlay_host/tile_copy.rs"))
        .expect("read tile_copy.rs");

    let explicit = between(
        &source,
        "pub(crate) fn speak_explicit",
        "pub(crate) fn stop_if_speaking",
    );
    assert!(explicit.contains("overlay_backend::tts::speak(text)"));
    assert!(!explicit.contains("is_speaking"));
    assert!(explicit.contains("reset_pause()"));
    assert!(explicit.contains("mark_speaking(convo_id)"));

    let host = fs::read_to_string(root.join("src/bin/overlay_host_windows.rs"))
        .expect("read overlay_host_windows.rs");
    let read_aloud = fs::read_to_string(root.join("src/bin/overlay_host/read_aloud.rs"))
        .expect("read read_aloud.rs");
    assert!(host.contains("#[path = \"overlay_host/read_aloud.rs\"]"));
    assert!(read_aloud.contains("speak_explicit(text, convo_id);"));
    assert!(read_aloud.contains("speak_explicit(trimmed, convo_id);"));
    assert!(!source.contains("auto_speak_if_idle"));
}

#[test]
fn settings_voice_test_reports_and_resets_a_generic_failure() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let voice = fs::read_to_string(root.join("src/bin/overlay_host/settings_voice.rs"))
        .expect("read settings_voice.rs");
    let settings = fs::read_to_string(root.join("src/bin/overlay_host/settings_controller.rs"))
        .expect("read settings_controller.rs");
    let ui = fs::read_to_string(root.join("ui/settings_panel.slint"))
        .expect("read settings_panel.slint");

    assert!(voice.contains("w.set_tts_test_status(SharedString::from(status))"));
    assert!(settings.contains("win.set_tts_test_status(SharedString::from(\"\"))"));
    assert!(ui.contains("in-out property <string> tts-test-status;"));
    assert!(ui.contains("if root.tts-test-status != \"\" : Text"));
}

#[test]
fn tile_speaker_tracks_backend_availability_and_rejection() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = fs::read_to_string(root.join("src/bin/overlay_host/tile_copy.rs"))
        .expect("read tile_copy.rs");
    let wire = source
        .split_once("pub(crate) fn wire_speak")
        .expect("wire_speak")
        .1;

    assert!(wire.contains("set_can_speak(read_aloud_available())"));
    assert!(wire.contains("speak_explicit(&text, convo_id)"));

    let explicit_state = between(
        &source,
        "fn set_speak_error",
        "pub(crate) fn speak_explicit",
    );
    assert!(explicit_state.contains("tile.set_speak_error(failed)"));
    assert!(explicit_state.contains("set_can_speak(read_aloud_available())"));
    let explicit = between(
        &source,
        "pub(crate) fn speak_explicit",
        "pub(crate) fn stop_if_speaking",
    );
    assert!(explicit.contains("set_speak_error(convo_id, true)"));
    assert!(explicit.contains("set_speak_error(convo_id, false)"));

    let tile = fs::read_to_string(root.join("ui/tile.slint")).expect("read tile.slint");
    assert!(tile.contains("in-out property <bool> speak-error: false;"));
    assert!(tile.contains("root.speak-error ? @tr(\"Read-aloud is unavailable."));
    assert!(tile.contains("if root.audio-notice != \"\" : HorizontalLayout"));
    assert!(tile.contains("text: root.audio-notice;"));
}

#[test]
fn subscription_requires_a_click_and_a_live_processor_match_before_sending_text() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let host = root.join("src/bin/overlay_host");
    let tile = fs::read_to_string(host.join("tile_copy.rs")).expect("read tile_copy.rs");
    let explicit = between(
        &tile,
        "pub(crate) fn speak_explicit",
        "fn start_online_read",
    );
    assert!(explicit.contains("if subscription_tts::selected()"));
    assert!(explicit.contains("if !subscription_tts::zonos_selected()"));
    assert!(explicit.contains("Some(overlay_backend::zonos::ENGINE)"));
    assert!(!explicit.contains("subscription_tts::start"));
    let wire = between(&tile, "fn wire_speak_source", "mod copy_tests");
    let callback = wire
        .split_once("tile.on_speak_clicked")
        .expect("Speak callback");
    assert!(!callback.0.contains("start_online_read"));
    assert!(callback.1.contains("start_online_read(&text, convo_id"));

    let service = fs::read_to_string(host.join("tile_copy/subscription_tts.rs"))
        .expect("read subscription_tts.rs");
    let synth = between(
        &service,
        "pub(crate) async fn synthesize",
        "pub(crate) async fn verify_sample",
    );
    let after_validation = synth
        .split_once("self.granted_by(catalogue.capabilities())")
        .expect("check the live subscription selection")
        .1;
    let after_grant = after_validation
        .split_once(".connect(Operation::Tts, &self.id)")
        .expect("connect only to TTS")
        .1;
    assert!(after_grant.contains("access.synthesize(text).await.ok()"));
    assert!(after_grant.contains("deep_lock::deep_lock_active() || !still_requested()"));

    let settings = fs::read_to_string(host.join("settings_voice/subscription.rs"))
        .expect("read subscription voice chooser");
    let select = settings
        .split_once("pub(super) fn select_voice")
        .expect("voice selection")
        .1;
    let (selection, verification) = select
        .split_once("pub(super) fn verify_pending")
        .expect("explicit verification");
    assert!(!selection.contains("verify_sample"));
    assert!(verification.contains(".verify_sample("));
    assert!(verification.contains("voice.persist(config, &previous)"));
    assert!(!verification.contains("play_subscription_sample"));
    let persist = between(&service, "pub(crate) fn persist", "pub(crate) struct Voice");
    assert!(persist.contains("if !previous.is_current(&current)"));
    assert!(persist.contains("next.remember_local_voice()"));
    assert!(persist.contains("if config::save(&next).is_err()"));
    assert!(persist.contains("*current = next;"));
}

#[test]
fn online_chunks_are_sequential_cancellable_and_provider_pinned() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = root.join("src/bin/overlay_host/tile_copy/subscription_tts.rs");
    let service = fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    let synth = between(&service, "    async fn synthesize(&self", "fn valid_text");
    let subscription = between(synth, "Self::Subscription(voice) =>", "Self::OpenAi =>");
    assert!(subscription.contains("voice.synthesize(text, still_requested).await"));
    assert!(!subscription.contains("byo::"));
    let byo_and_zonos = synth.split_once("Self::OpenAi =>").expect("OpenAI route").1;
    assert!(byo_and_zonos.contains("!still_requested()"));
    assert!(byo_and_zonos.contains("byo::synthesize_if(text, still_requested).await.ok()"));
    assert!(!byo_and_zonos.contains("ServiceCatalogue"));
    let zonos = byo_and_zonos
        .split_once("Self::Zonos =>")
        .expect("Zonos route")
        .1;
    assert!(zonos.contains("overlay_backend::zonos::installed()"));
    assert!(zonos.contains("overlay_backend::zonos::synthesize(text)"));
    assert!(zonos.contains(".filter(|_| still_requested())"));
    assert!(!zonos.contains("byo::"));

    let prefetch_policy = between(&service, "fn prefetch_enabled", "fn is_current");
    assert!(prefetch_policy.contains("matches!(self, Self::Zonos)"));
    assert!(!prefetch_policy.contains("Self::Subscription"));
    assert!(!prefetch_policy.contains("Self::OpenAi"));

    let spawn = between(&service, "fn spawn_chunk", "impl Reading");
    assert!(spawn.contains("NEXT_REQUEST.fetch_add"));
    assert!(
        spawn.contains("!cancelled.load(Ordering::Acquire) && route.is_current(&config.read())")
    );
    assert!(spawn.contains("task.abort_handle()"));
    let queue = between(&service, "fn queue_next", "fn start_prefetch");
    assert!(queue.contains("self.chunks.next()"));
    assert!(queue.contains("spawn_chunk("));
    assert!(queue.contains("Phase::Loading { request, abort }"));
    let prefetch = between(&service, "fn start_prefetch", "fn cancel");
    assert!(prefetch.contains("!self.route.prefetch_enabled()"));
    assert!(prefetch.contains("self.chunks.next()"));
    assert!(prefetch.contains("ChunkLoad::Loading { request, abort }"));
    let cancel = between(&service, "fn cancel", "fn finish");
    assert!(cancel.contains("self.cancelled.store(true, Ordering::Release)"));
    assert!(cancel.contains("if let Phase::Loading { abort, .. } = &self.phase"));
    assert!(cancel.contains("if let Some(ChunkLoad::Loading { abort, .. }) = &self.prefetch"));
    assert_eq!(cancel.matches("abort.abort();").count(), 2);

    let ready = between(&service, "fn chunk_ready", "pub(super) fn advance");
    assert!(ready.contains("Phase::Loading { request: current, .. } if *current == request"));
    assert!(
        ready.contains("Some(ChunkLoad::Loading { request: current, .. }) if *current == request")
    );
    assert!(ready.contains("reading.prefetch = Some(ChunkLoad::Ready(pcm));"));
    assert!(ready.contains("reading.finish(false)"));
    assert!(!ready.contains("queue_next()"));
    let advance = between(&service, "pub(super) fn advance", "pub(super) fn stop");
    assert!(advance.contains("Phase::Loading { .. }"));
    assert!(advance.contains("player.has_queued_audio()"));
    assert!(advance.contains("reading.start_prefetch()"));
    assert!(advance.contains("ChunkLoad::Ready(Some((pcm, rate)))"));
    assert!(advance.contains("ChunkLoad::Ready(None)"));
    assert!(advance.contains("ChunkLoad::Loading { request, abort }"));
    assert!(advance.contains("reading.queue_next()"));
    let stop = between(&service, "pub(super) fn stop", "pub(super) fn is_loading");
    assert!(stop.contains("reading.cancel()"));
}
