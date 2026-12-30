//! A push-to-talk recording becomes a separate turn after transcription.
use super::{
    ai, audio, resolve_route_endpoint, route_needs_mlx, select_recent_labeled, stt,
    user_turn_markdown, Arc, AskRoute, ModelRc, Ordering, OverlayBarBridge, OverlayBarWindow,
    RuntimeEvents, SharedSlintRuntime, SharedString, TileStream, TileWindow, TileWindows, VecModel,
    TILE_DISPLAY_SEQ,
};
use overlay_backend::config::SttBackendCfg;
use slint_replay::runtime_state::{lock, SlintRuntime};
use std::sync::atomic::AtomicBool;

/// A press belongs to the meeting active before the device opened. A finished
/// buffer can still wait in the UI queue after this subscription has closed.
pub(super) struct PttSession {
    generation: u64,
    session: tokio::sync::watch::Receiver<()>,
}

impl PttSession {
    pub(super) fn begin(runtime: &SharedSlintRuntime) -> Option<Self> {
        let mut state = lock(runtime);
        if state.capture_stopping {
            return None;
        }
        Some(Self {
            generation: state.session_gen,
            session: state.session_request_scope(),
        })
    }

    pub(super) fn current(&self, state: &SlintRuntime) -> bool {
        state.accepts_request(self.generation) && matches!(self.session.has_changed(), Ok(false))
    }

    pub(super) async fn record(
        &mut self,
        stop: Arc<AtomicBool>,
        capture: impl FnOnce(Arc<AtomicBool>) -> anyhow::Result<Vec<i16>> + Send + 'static,
    ) -> anyhow::Result<Vec<i16>> {
        if self.session.has_changed().is_err() {
            stop.store(true, Ordering::Release);
            return Ok(Vec::new());
        }
        let recording =
            super::voice_input::record(super::voice_input::StopRecording(stop.clone()), capture);
        tokio::pin!(recording);
        tokio::select! {
            biased;
            _ = self.session.changed() => {
                stop.store(true, Ordering::Release);
                // Wait for device cleanup even though the UI will discard the result.
                recording.await
            }
            result = &mut recording => result,
        }
    }
}

fn ptt_initial_copy(is_ru: bool) -> (&'static str, &'static str, &'static str, &'static str) {
    if is_ru {
        (
            "Запись",
            "STT · распознаю…",
            "Расшифровка…",
            "голосовой запрос",
        )
    } else {
        (
            "Recording",
            "STT · transcribing…",
            "Transcribing…",
            "push-to-talk",
        )
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn fire_ptt_ask(
    recording: (PttSession, audio::AudioSource, Vec<i16>),
    #[cfg(target_os = "linux")] mut boot: tokio::sync::watch::Receiver<bool>,
    bridge: &Arc<OverlayBarBridge>,
    events: &Arc<dyn RuntimeEvents>,
    cfg: &overlay_backend::config::SharedConfig,
    slint_rt: &SharedSlintRuntime,
    rt_handle: &tokio::runtime::Handle,
    tiles: &TileWindows,
    weak_overlay: &slint::Weak<OverlayBarWindow>,
) {
    let (session, source, pcm) = recording;
    let transcript = {
        let state = lock(slint_rt);
        if !session.current(&state) {
            return;
        }
        select_recent_labeled(&state.transcript, 8)
    };
    let ui_is_ru = cfg.read().ui_is_ru();
    let icon = match source {
        audio::AudioSource::Mic => "mic",
        audio::AudioSource::System => "sys",
    };

    // Ignore trivially short holds (<~0.3 s @ 16 kHz mono = 4800 samples).
    if pcm.len() < 4800 {
        eprintln!(
            "[overlay-host] PTT: hold too short ({} samples) — skipping",
            pcm.len()
        );
        // UI-audit 2026-06-13: a SYSTEM hold that came back essentially EMPTY
        // (loopback returned ~0 samples) used to be silent, so "захватить" read
        // as broken. It almost always means nothing was playing OR the selected
        // output device isn't the one currently producing sound. Surface that on
        // the bar instead of nothing. (A short MIC hold stays silent — fat-finger.)
        if matches!(source, audio::AudioSource::System) && pcm.len() < 1600 {
            if let Some(o) = weak_overlay.upgrade() {
                o.set_status_text(SharedString::from(if ui_is_ru {
                    "системный звук не пойман"
                } else {
                    "system audio not captured"
                }));
                o.set_status_tone(crate::ui::StatusTone::Warning);
            }
        }
        return;
    }

    // ===== 1. Sync placeholder tile =====
    let tile = match TileWindow::new() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[overlay-host] PTT: TileWindow::new failed: {e}");
            return;
        }
    };
    let seq = TILE_DISPLAY_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let (title, source_label, placeholder, trigger) = ptt_initial_copy(ui_is_ru);
    tile.set_sequence(seq as i32);
    tile.set_tile_title(SharedString::from(format!("{icon} {title}")));
    tile.set_source_label(SharedString::from(source_label));
    tile.set_trigger_label(SharedString::from(format!("{icon} {trigger}")));
    tile.set_trigger_tone(crate::ui::TileTone::Red);
    // Phase E6 v45 — PTT answers are continuable dialogs too.
    tile.set_blocks(ModelRc::new(VecModel::from(super::to_md_blocks(
        placeholder,
    ))));
    super::present_answer_tile(
        &tile,
        AskRoute::Text,
        true,
        bridge,
        events,
        slint_rt,
        rt_handle,
        tiles,
        weak_overlay,
    );
    #[cfg(target_os = "linux")]
    let boot_route;
    let (
        meeting_context,
        response_language,
        endpoint,
        needs_mlx,
        fast,
        backend,
        language,
        keywords,
    ) = {
        let c = cfg.read();
        #[cfg(target_os = "linux")]
        {
            // A closed channel means boot is over. External services, cloud
            // requests and later holds never wait on maintenance or updates.
            boot_route = (boot.has_changed().is_ok() && super::wants_llama(&c))
                .then(|| (cfg.clone(), c.clone()));
        }
        (
            c.meeting_context.clone(),
            c.response_language.clone(),
            c.ai_endpoint(false),
            route_needs_mlx(AskRoute::Text, &c),
            AskRoute::Text.fast_answers(&c),
            c.stt_backend(),
            c.stt_language.clone(),
            c.trigger_keywords.clone(),
        )
    };
    let stream = TileStream::new(
        &tile,
        bridge,
        events,
        slint_rt,
        session.generation,
        None,
        None,
    );
    let cfg = cfg.clone();
    stream.start(rt_handle, false, move |mut stream| async move {
        let stt_error = if ui_is_ru {
            "STT · ошибка"
        } else {
            "STT · error"
        };
        if matches!(&backend, SttBackendCfg::Cloud { api_key, .. } if api_key.trim().is_empty()) {
            stream.preparation_failed(
                stt_error,
                if ui_is_ru {
                    "Укажите ключ Groq в настройках распознавания речи."
                } else {
                    "Set the Groq API key in the speech recognition settings."
                },
            );
            return;
        }
        let prompt = stt::build_whisper_prompt(&keywords, &meeting_context);
        let question = match stt::transcribe_once(
            &backend,
            &pcm,
            language.as_deref(),
            prompt.as_deref(),
        )
        .await
        {
            Ok(q) if !q.trim().is_empty() => q.trim().to_owned(),
            Ok(_) => {
                stream.preparation_failed(
                    stt_error,
                    if ui_is_ru {
                        "Речь не распознана. Повторите вопрос."
                    } else {
                        "No speech recognized. Ask again."
                    },
                );
                return;
            }
            Err(error) => {
                stream.preparation_failed(
                    stt_error,
                    &super::voice_input::transcription_error(&error, ui_is_ru),
                );
                return;
            }
        };
        stream.prefix = user_turn_markdown(&question);
        stream.question = question.clone();
        stream.remember = true;
        let title = slint_replay::app_state::tile_title_line(&question);
        stream.update(move |t| {
            t.set_tile_title(title.into());
            t.set_source_label(crate::tile_text::asking_label(ui_is_ru).into());
            t.set_plain_notice(false);
        });
        let result = tokio::task::spawn_blocking(move || {
            let context =
                overlay_backend::memory::context_for_meeting(&meeting_context, Some(&question));
            let messages = ai::build_live_request(
                &context,
                &response_language,
                &transcript,
                None,
                Some(&question),
                fast,
            );
            let endpoint = if needs_mlx {
                resolve_route_endpoint(AskRoute::Text, &cfg)
            } else {
                Ok(endpoint)
            };
            (endpoint, messages)
        })
        .await;
        let Ok((endpoint, messages)) = result else {
            return;
        };
        let Ok(endpoint) = endpoint else {
            stream.history = messages;
            stream.mlx_failed();
            return;
        };
        #[cfg(target_os = "linux")]
        if let Some((current, before)) = boot_route {
            // The tile task already belongs to this meeting and this hold.
            // Closing the tile or changing session cancels the wait too.
            let waiting = !*boot.borrow();
            if waiting {
                stream.update(move |t| {
                    let label = if ui_is_ru {
                        "AI · загрузка модели"
                    } else {
                        "AI · loading model"
                    };
                    t.set_source_label(label.into());
                });
            }
            let ready = matches!(
                tokio::time::timeout(
                    std::time::Duration::from_secs(180),
                    boot.wait_for(|ready| *ready)
                )
                .await,
                Ok(Ok(_))
            );
            let unchanged = {
                let c = current.read();
                super::wants_llama(&c)
                    && super::same_model_selection(&c, &before)
                    && c.ai_endpoint(false) == endpoint
            };
            if !ready || !unchanged {
                stream.history = messages;
                stream.preparation_failed(
                    crate::tile_text::error_label(ui_is_ru),
                    if ui_is_ru {
                        "Выбранная модель недоступна. Проверьте настройки и повторите запрос."
                    } else {
                        "The selected model is unavailable. Check your settings and try again."
                    },
                );
                return;
            }
            if waiting {
                stream.update(move |t| {
                    t.set_source_label(crate::tile_text::asking_label(ui_is_ru).into());
                });
            }
        }
        stream
            .send(
                endpoint,
                messages,
                "ptt_ask",
                AskRoute::Text.max_tokens(),
                fast,
            )
            .await;
    });
}

#[cfg(test)]
mod tests {
    use super::{lock, ptt_initial_copy, Arc, Ordering, PttSession};
    use anyhow::Context;
    use slint_replay::runtime_state::shared_runtime;
    use std::sync::atomic::AtomicBool;

    #[tokio::test]
    async fn a_finished_hold_queued_before_stop_cannot_use_the_next_transcript(
    ) -> anyhow::Result<()> {
        let rt = shared_runtime();
        let mut press = PttSession::begin(&rt).context("press rejected")?;
        let stop = Arc::new(AtomicBool::new(false));
        let pcm = press.record(stop, |_| Ok(vec![1; 8000])).await;
        assert!(pcm.is_ok_and(|pcm| pcm.len() == 8000));
        assert!(press.current(&lock(&rt)));
        lock(&rt).begin_stop();
        assert!(!press.current(&lock(&rt)));
        assert!(PttSession::begin(&rt).is_none());
        {
            let mut state = lock(&rt);
            state.capture_stopping = false;
            state.session_gen += 1;
        }
        let next = PttSession::begin(&rt).context("next press rejected")?;
        assert!(next.current(&lock(&rt)));
        assert!(!press.current(&lock(&rt)));
        Ok(())
    }

    #[tokio::test]
    async fn stopping_a_held_key_signals_the_device_without_waiting_for_release(
    ) -> anyhow::Result<()> {
        let rt = shared_runtime();
        let mut press = PttSession::begin(&rt).context("press rejected")?;
        let stop = Arc::new(AtomicBool::new(false));
        let (start, ready) = tokio::sync::oneshot::channel();
        let capture = press.record(stop.clone(), move |signal| {
            let _ = start.send(());
            for _ in 0..200 {
                if signal.load(Ordering::Acquire) {
                    return Ok(Vec::new());
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            anyhow::bail!("held device did not receive Stop")
        });
        let (result, ()) = tokio::join!(capture, async {
            assert!(ready.await.is_ok());
            lock(&rt).begin_stop();
        });
        assert!(result.is_ok());
        assert!(stop.load(Ordering::Acquire));
        assert!(!press.current(&lock(&rt)));
        Ok(())
    }

    #[test]
    fn ptt_initial_copy_has_both_ui_languages() {
        assert_eq!(
            ptt_initial_copy(false),
            (
                "Recording",
                "STT · transcribing…",
                "Transcribing…",
                "push-to-talk"
            )
        );
        assert_eq!(
            ptt_initial_copy(true),
            (
                "Запись",
                "STT · распознаю…",
                "Расшифровка…",
                "голосовой запрос"
            )
        );
    }
}
