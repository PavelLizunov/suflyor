//! Runtime fns ported from `src-tauri/src/runtime.rs` (Phase B2).
//!
//! Each ported fn takes `Arc<dyn RuntimeEvents>` instead of
//! Tauri's `AppHandle` + `SharedTiles`. The src-tauri side keeps
//! thin shim wrappers that construct a `TauriEvents` adapter +
//! delegate here, so React/Tauri callers (Tauri command registry)
//! see zero signature changes during the migration.
//!
//! Port order per `docs/PHASE-B2-RUNTIME-PORT-PLAN.md`:
//!   #1 run_post_meeting_debrief   ← landed
//!   #2 reask_last                 ← landed
//!   #3 manual_spawn_tile          ← landed
//!   #4 ask (stream loop)          ← landed
//!   #5 manual_ask_source          ← removed (dead; PTT ships via fire_ptt_ask)
//!   #6 manual_ask_window_end      ← removed (dead; PTT ships via fire_ptt_ask)
//!   #7 maybe_spawn_tile + start_session  DEFERRED — entry-point
//!      orchestrators stay binary-specific. See plan doc § Execution
//!      status for the architectural rationale + the prescription if
//!      a future revisit is warranted.
//!   #8 stop_session               DEFERRED — same reason as #7.
//!
//! ## State-flow pattern (introduced in port #2)
//!
//! Ports that need src-tauri's `SharedRuntime` state DO NOT take
//! `SharedRuntime` directly (the type lives in src-tauri until a
//! future cleanup phase). Instead they take a small per-port
//! `*Inputs` struct (snapshot built by the shim) and return a
//! `*Outcome` (writebacks the shim applies under the rt lock).
//!
//! Rationale: keeps each port focused on its trait-relevant work
//! (emit / spawn_tile / journal) without dragging RuntimeState into
//! overlay-backend, while still letting the Slint binary (which has
//! its own state) call the same ported fns.

use crate::ai;
use crate::audio::{AudioSource, TranscriptLine};
use crate::config::SharedConfig;
use crate::conspect::{self, Conspect, ConspectPart};
use crate::events::{MonitorHint, RuntimeEvents, TileKind, TileSpec};
use crate::health::HealthSignals;
use crate::journal::{Journal, JournalEvent};
use std::sync::atomic::Ordering;
use std::sync::Arc;

mod stream_frames;
mod summary_plan;
mod terms;
mod trigger_detect;

pub use stream_frames::{StreamFrames, StreamUpdate};
#[cfg(test)]
use summary_plan::prompt_fits_context;
pub use summary_plan::{
    build_summary_reduce_seed, build_summary_seed, build_summary_seed_from_formatted,
    format_transcript_for_summary, split_transcript_for_map, summary_gate, summary_system_prompt,
    truncate_transcript_middle,
};
use summary_plan::{
    managed_summary_context, partial_summary_prompt, summary_request_fits,
    SUMMARY_INPUT_BUDGET_CLOUD_CHARS, SUMMARY_INPUT_BUDGET_LOCAL_CHARS, SUMMARY_MAX_TOKENS,
    SUMMARY_PARTIAL_MAX_TOKENS,
};
pub use terms::{
    build_term_prompts, hide_terms_line_while_streaming, new_terms, split_terms_line,
    streaming_answer_text, term_rows, TERM_DEFINITION_MAX_TOKENS,
};
pub use trigger_detect::{
    build_auto_tile_prompts, build_fast_auto_tile_prompts, detect_trigger,
    extract_question_candidate, looks_like_real_speech, select_conversation_lines,
    strip_filler_prefix, Trigger, FAST_ANSWER_FORMAT, FAST_USER_HEAD,
};

/// Post-meeting debrief — run Sonnet over the user's MIC-side
/// transcript for 3 concise coaching observations: pace, fillers,
/// dominance, story structure, vocabulary. Spawn the result as a
/// debrief tile so the user sees it after the meeting ends.
/// Fire-and-forget — if the AI call fails for any reason, log + drop.
///
/// Port #1 of Phase B2 (smallest, private, 0 emits, 1 tile spawn).
/// Replaces `tile::spawn_tile_with_stealth` with the trait method
/// `events.spawn_tile_full(...)` which carries `TileKind::Debrief` +
/// the session-wide stealth flag.
pub async fn run_post_meeting_debrief(
    events: Arc<dyn RuntimeEvents>,
    cfg: SharedConfig,
    transcript: Vec<TranscriptLine>,
    session_id: String,
) {
    let (endpoint, response_language, ui_is_ru, preferred_monitor, stealth) = {
        let c = cfg.read();
        // Resolve the ACTIVE endpoint (local vs cloud) like every other ask path
        // (reask / manual / F9). The old code read the cloud fields directly, so
        // a local-provider user's debrief silently failed (empty cloud bearer) or
        // billed a cloud Sonnet call. prep=true picks the structuring model.
        let ep = c.ai_endpoint(true);
        (
            ep,
            c.response_language.clone(),
            c.ui_is_ru(),
            c.tile_monitor_name.clone(),
            c.stealth_enabled,
        )
    };
    // Mic-only transcript for "you" coaching. Snapshot is already capped
    // at TRANSCRIPT_MAX_LINES (=80) upstream so no second cap needed.
    let mic_text: String = transcript
        .iter()
        .filter(|l| matches!(l.source, AudioSource::Mic))
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    // Generated coaching follows the AI response language; deterministic tile
    // chrome and notices follow the independent application UI language.
    let is_ru = response_language == "ru";
    let system_prompt = if is_ru {
        "Ты — speech coach. На входе — полный mic-транскрипт пользователя за встречу \
         (только реплики самого пользователя, без собеседника). \
         Дай РОВНО 3 конкретных наблюдения о его манере речи: \
         (1) ритм/темп, (2) слова-паразиты, (3) структура высказываний / уверенность. \
         Каждое наблюдение в формате: одно короткое предложение + 1-2 примера ИЗ ТРАНСКРИПТА в кавычках. \
         Если транскрипт слишком короткий/пустой для какого-то аспекта — честно скажи 'недостаточно данных'. \
         Не хвали зря, не пиши воды. Отвечай на русском языке."
            .to_string()
    } else {
        "You are a speech coach. The input is the user's full mic transcript from a meeting \
         (their own lines only, no interlocutor). \
         Provide EXACTLY 3 specific observations about their speaking: \
         (1) pace/rhythm, (2) filler words, (3) structure / confidence. \
         Each observation: one short sentence + 1-2 verbatim QUOTES FROM THE TRANSCRIPT. \
         If the transcript is too short/empty for any aspect, say so honestly. \
         No empty praise, no filler. Respond in English."
            .to_string()
    };
    let messages = vec![
        ai::ChatMessage {
            role: "system".into(),
            content: ai::MessageContent::Text(system_prompt),
        },
        ai::ChatMessage {
            role: "user".into(),
            content: ai::MessageContent::Text(mic_text),
        },
    ];
    let request = ai::complete_endpoint(&endpoint, messages, 1024);
    let answer = match ai::with_priority(ai::AiPriority::Background, request).await {
        Ok(text) => text,
        Err(e) => {
            log::warn!("post-meeting debrief AI call failed: {e:#}");
            // C — don't vanish silently: a GENERIC error tile (no base_url /
            // error chain — it can land in a screenshot). A deep-locked
            // managed server gets the specific localized notice instead.
            let chain = format!("{e:#}");
            let body = if crate::deep_lock::is_blocked_error(&chain) {
                crate::deep_lock::blocked_notice(ui_is_ru).to_string()
            } else if ui_is_ru {
                "Не удалось сформировать разбор (ошибка AI). Подробности — в логе («Собрать логи» в Диагностике).".to_string()
            } else {
                "Couldn't generate the debrief (AI error). Details in the log (Diagnostics → Collect logs).".to_string()
            };
            spawn_debrief_notice(events.as_ref(), &cfg, body);
            return;
        }
    };
    log::info!("post-meeting debrief landed: {} chars", answer.len());
    // D — persist the debrief so it's re-viewable in the archive ("Коучинг"
    // button), next to the summary. Empty session_id = ephemeral (test sentinel)
    // → skip. Best-effort: the live tile shows regardless.
    if !session_id.trim().is_empty() {
        crate::conspect::save_debrief(&session_id, &answer);
    }

    let tile_title = if ui_is_ru {
        "Разбор: что улучшить".to_string()
    } else {
        "Debrief: what to improve".to_string()
    };
    // Carry the OS-side monitor-name pin from cfg through the trait
    // boundary. The Tauri adapter passes the name straight into
    // `tile::pick_monitor(name)` for exact match; the Slint adapter
    // ignores Named today (no enumerator yet) and falls back to Auto.
    // Empty/None → Auto so we don't burden either side with empty-string
    // edge cases.
    let monitor_hint = match preferred_monitor.as_deref() {
        Some(name) if !name.is_empty() => MonitorHint::Named(name.to_string()),
        _ => MonitorHint::Auto,
    };

    if let Err(e) = events.spawn_tile_full(
        TileSpec {
            question: tile_title,
            answer,
            source: "debrief".into(),
            is_translation: false,
            highlights: vec![],
            summary_session: None,
        },
        monitor_hint,
        stealth,
        TileKind::Debrief,
    ) {
        log::warn!("post-meeting debrief tile spawn failed: {e}");
    }
}

/// C — spawn a Debrief STATUS tile (AI-error / "not enough data" / "AI not
/// configured" notice) so the post-meeting debrief never fails SILENTLY. `body`
/// must be GENERIC (no base_url / error chain — it can land in a screenshot).
pub fn spawn_debrief_notice(events: &dyn RuntimeEvents, cfg: &SharedConfig, body: String) {
    let (ui_is_ru, preferred_monitor, stealth) = {
        let c = cfg.read();
        (c.ui_is_ru(), c.tile_monitor_name.clone(), c.stealth_enabled)
    };
    let monitor_hint = match preferred_monitor.as_deref() {
        Some(name) if !name.is_empty() => MonitorHint::Named(name.to_string()),
        _ => MonitorHint::Auto,
    };
    if let Err(e) = events.spawn_tile_full(
        TileSpec {
            question: if ui_is_ru { "Разбор" } else { "Debrief" }.to_string(),
            answer: body,
            source: "debrief".into(),
            is_translation: false,
            highlights: vec![],
            summary_session: None,
        },
        monitor_hint,
        stealth,
        TileKind::Debrief,
    ) {
        log::warn!("debrief notice tile spawn failed: {e}");
    }
}

// ===== Meeting summary (v0.12.0 — «Summary созвона», tester request) =====

/// Meeting summary — run the FULL session transcript (both channels)
/// through the structuring model and spawn the result as a Summary tile.
/// Triggered by the bar's Summary button (works mid-session and after
/// stop), NOT automatically — the debrief keeps the on-stop slot.
///
/// Unlike the fire-and-forget debrief, an AI failure here spawns a
/// GENERIC error tile: the user explicitly pressed a button, so silence
/// would read as "broken". Security boundary: the tile text carries no
/// error chain / base_url — the full chain goes to the log only.
pub async fn run_meeting_summary(
    events: Arc<dyn RuntimeEvents>,
    cfg: SharedConfig,
    transcript: Vec<TranscriptLine>,
    session_id: String,
    force: bool,
) {
    let (
        response_language,
        ui_is_ru,
        preferred_monitor,
        stealth,
        base_url,
        bearer,
        model,
        is_local,
        prefer_quality,
        local_context,
    ) = {
        let c = cfg.read();
        // Same endpoint policy as the debrief: prep=true picks the
        // structuring model (local honors ai_local_prep_model).
        let ep = c.ai_endpoint(true);
        (
            c.response_language.clone(),
            c.ui_is_ru(),
            c.tile_monitor_name.clone(),
            c.stealth_enabled,
            ep.base_url,
            ep.bearer,
            ep.model,
            ep.is_local,
            c.ai_local_quality,
            c.ai_local_context.clone(),
        )
    };
    let is_ru = response_language == "ru";
    let tile_title = summary_tile_title(ui_is_ru);
    let monitor_hint = monitor_hint_from(preferred_monitor.as_deref());
    let formatted = format_transcript_for_summary(&transcript, is_ru);
    let fp = conspect::fingerprint(&formatted);

    // v0.18.6 — reuse a saved conspect when the transcript is UNCHANGED (a
    // re-press after stop, or a re-request right after an error). This is what
    // kills the tester bug where re-requesting a summary made the model beg for
    // the conspect text: we never re-send a reduce with empty parts — we resume
    // the persisted one. A changed transcript (fingerprint differs) rebuilds.
    // B3 — a FORCED rebuild (the archive's "Пересоздать"/"Сформировать") skips this
    // reuse so it produces a fresh recap instead of returning the cached one.
    if let Some(saved) = (!force).then(|| conspect::load(&session_id)).flatten() {
        if saved.fingerprint == fp {
            if let Some(answer) = saved.final_summary.clone() {
                log::info!("meeting summary: transcript unchanged — returning the saved recap");
                spawn_summary_tile(
                    &events,
                    tile_title,
                    answer,
                    monitor_hint,
                    stealth,
                    session_id,
                );
                return;
            }
            if saved.single_pass || saved.has_usable_parts() {
                log::info!("meeting summary: transcript unchanged — resuming the saved conspect");
                finish_summary_from_conspect(
                    &events,
                    &cfg,
                    saved,
                    tile_title,
                    monitor_hint,
                    stealth,
                    ui_is_ru,
                )
                .await;
                return;
            }
        }
    }

    // B3 — a forced rebuild overwrites the live conspect as it maps, so back the old
    // one up first: if this run never produces a final_summary (the regenerate
    // failed), we roll back to the previous good recap rather than destroy it.
    let rollback_sid = if force && conspect::backup(&session_id) {
        Some(session_id.clone())
    } else {
        None
    };
    // Build a fresh conspect. The part SOURCES are recorded up front and
    // persisted BEFORE any AI call, so a crash / error mid-map keeps them.
    let context_tokens =
        managed_summary_context(is_local, &base_url, prefer_quality, &local_context);
    let direct_memory_ref = crate::memory::summary_reference_for_transcript(&formatted);
    let direct_messages = build_summary_seed_from_formatted(
        &formatted,
        is_ru,
        is_local,
        direct_memory_ref.as_deref(),
    );
    let direct = summary_request_fits(
        &base_url,
        &bearer,
        &model,
        &direct_messages,
        SUMMARY_MAX_TOKENS,
        context_tokens,
    )
    .await;
    let cs = if direct {
        // Within budget → single pass; the one "source" is the whole transcript.
        Conspect::new(session_id, is_ru, fp, true, vec![formatted])
    } else {
        // Over budget → map every consecutive slice. No cap and no middle cut:
        // every transcript line reaches a map request.
        let budget = if is_local {
            SUMMARY_INPUT_BUDGET_LOCAL_CHARS
        } else {
            SUMMARY_INPUT_BUDGET_CLOUD_CHARS
        };
        let parts = split_transcript_for_map(&formatted, budget);
        log::info!("meeting summary: map-reduce over {} part(s)", parts.len());
        Conspect::new(session_id, is_ru, fp, false, parts)
    };
    conspect::save(&cs);
    finish_summary_from_conspect(
        &events,
        &cfg,
        cs,
        tile_title,
        monitor_hint,
        stealth,
        ui_is_ru,
    )
    .await;
    // B3 — forced run finished: keep the fresh recap if it produced one, else restore
    // the backed-up previous summary (the rebuild failed → don't lose the old copy).
    if let Some(sid) = rollback_sid {
        if conspect::load(&sid).and_then(|c| c.final_summary).is_some() {
            conspect::drop_backup(&sid);
        } else {
            conspect::restore_backup(&sid);
        }
    }
}

/// Retry a summary that errored, REUSING its persisted conspect — the action
/// behind the error tile's «Повторить» button (v0.18.6). Loads the saved
/// conspect by session id, re-maps only the parts that failed, then re-runs the
/// cheap reduce. No re-STT, no re-summarising the parts that already succeeded,
/// and — critically — never a reduce over empty parts. Reads the CURRENT config
/// for the endpoint, so a user who fixed the error by switching AI provider in
/// Settings gets the retry on the new endpoint.
pub async fn retry_meeting_summary(
    events: Arc<dyn RuntimeEvents>,
    cfg: SharedConfig,
    session_id: String,
) {
    let (ui_is_ru, preferred_monitor, stealth) = {
        let c = cfg.read();
        (c.ui_is_ru(), c.tile_monitor_name.clone(), c.stealth_enabled)
    };
    let tile_title = summary_tile_title(ui_is_ru);
    let monitor_hint = monitor_hint_from(preferred_monitor.as_deref());
    let Some(cs) = conspect::load(&session_id) else {
        // Nothing to resume (old session predating persistence, or the very
        // first part never saved). Show the failure WITHOUT a retry button so
        // the user isn't stuck re-pressing a no-op.
        log::warn!("meeting summary retry: no saved conspect for this session");
        spawn_summary_error_tile(&events, tile_title, monitor_hint, stealth, ui_is_ru, None);
        return;
    };
    if let Some(answer) = cs.final_summary.clone() {
        // A prior attempt already finished — just show it.
        spawn_summary_tile(
            &events,
            tile_title,
            answer,
            monitor_hint,
            stealth,
            session_id,
        );
        return;
    }
    finish_summary_from_conspect(
        &events,
        &cfg,
        cs,
        tile_title,
        monitor_hint,
        stealth,
        ui_is_ru,
    )
    .await;
}

struct ManagedPrepSession {
    _ai: ai::AiPermit,
    _lifecycle: tokio::sync::OwnedSemaphorePermit,
    root: std::path::PathBuf,
    model: crate::local_ai::ManagedModel,
    context: crate::local_ai::LocalContextPreset,
    switched: bool,
    children: Vec<std::process::Child>,
    restored: bool,
}

impl ManagedPrepSession {
    async fn start(cfg: &SharedConfig) -> anyhow::Result<Option<Self>> {
        let (managed, model, context) = {
            let c = cfg.read();
            let ep = c.ai_endpoint(true);
            (
                ep.is_local && crate::local_ai::is_managed_llama_endpoint(&ep.base_url),
                crate::local_ai::ManagedModel::from_config(&c.ai_local_model, c.ai_local_quality),
                crate::local_ai::LocalContextPreset::from_config(&c.ai_local_context),
            )
        };
        if !managed {
            return Ok(None);
        }
        // Deep lock (bar lock chip): the managed server is deliberately
        // unloaded — a summary must not restart it. The request-level guard
        // would refuse the AI calls anyway; bail BEFORE draining permits and
        // touching the lifecycle lock so the failure is instant.
        if crate::deep_lock::deep_lock_active() {
            anyhow::bail!(crate::deep_lock::BLOCKED_ERROR);
        }
        let profile = crate::local_ai::current_server_profile(model.is_quality());
        if profile == crate::local_ai::HardwareModelProfile::Unknown {
            return Ok(None);
        }

        // Drain both live-request permits before any server transition.
        let ai = ai::acquire_exclusive_ai().await?;
        let lifecycle = crate::local_ai::lifecycle_lock()
            .acquire_owned()
            .await
            .map_err(|_| anyhow::anyhow!("local AI lifecycle queue closed"))?;
        let root = crate::local_ai::default_root();
        let choice = crate::local_ai::ManagedLlamaChoice::for_model(model, context);
        let switched = model.is_quality()
            && context.context_tokens(profile, true) != context.context_tokens(profile, false);
        let children = if switched {
            let launch_root = root.clone();
            let prep_choice = choice.clone();
            let (outcome, children) = tokio::task::spawn_blocking(move || {
                crate::local_ai::restart_llama_server_for_route(&launch_root, prep_choice, true)
            })
            .await
            .map_err(|_| anyhow::anyhow!("prep server worker failed"))?;
            if outcome != crate::local_ai::ModelSwitch::Switched {
                let restore_root = root.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let result = crate::local_ai::restart_llama_server_for_route(
                        &restore_root,
                        choice,
                        false,
                    );
                    crate::local_ai::terminate_servers(children);
                    result
                })
                .await;
                anyhow::bail!("managed prep server did not become ready");
            }
            children
        } else {
            Vec::new()
        };

        Ok(Some(Self {
            _ai: ai,
            _lifecycle: lifecycle,
            root,
            model,
            context,
            switched,
            children,
            restored: false,
        }))
    }

    async fn restore(mut self) {
        if self.switched {
            let root = self.root.clone();
            let model = self.model;
            let context = self.context;
            let children = std::mem::take(&mut self.children);
            match tokio::task::spawn_blocking(move || {
                let choice = crate::local_ai::ManagedLlamaChoice::for_model(model, context);
                let result = crate::local_ai::restart_llama_server_for_route(&root, choice, false);
                crate::local_ai::terminate_servers(children);
                result
            })
            .await
            {
                Ok((
                    crate::local_ai::ModelSwitch::Switched
                    | crate::local_ai::ModelSwitch::FallbackStarted,
                    children,
                )) => {
                    // Dropping Child keeps the restored server alive; the managed
                    // port sweep and Job Object still own process shutdown.
                    drop(children);
                }
                Ok((_outcome, children)) => {
                    crate::local_ai::terminate_servers(children);
                    log::warn!("meeting summary: live server restore failed");
                }
                Err(error) => log::warn!("meeting summary: live restore worker failed: {error}"),
            }
        }
        self.restored = true;
    }
}

impl Drop for ManagedPrepSession {
    fn drop(&mut self) {
        if !self.switched || self.restored {
            return;
        }
        // Cancellation safety: never leave the prep route serving after an
        // aborted summary. This rare path may block while the live model loads.
        let prep_children = std::mem::take(&mut self.children);
        let choice = crate::local_ai::ManagedLlamaChoice::for_model(self.model, self.context);
        let (outcome, children) =
            crate::local_ai::restart_llama_server_for_route(&self.root, choice, false);
        crate::local_ai::terminate_servers(prep_children);
        if matches!(
            outcome,
            crate::local_ai::ModelSwitch::Switched | crate::local_ai::ModelSwitch::FallbackStarted
        ) {
            drop(children);
        } else {
            crate::local_ai::terminate_servers(children);
        }
    }
}

async fn summary_complete(
    protocol: ai::AiProtocol,
    base_url: &str,
    bearer: &str,
    model: &str,
    messages: Vec<ai::ChatMessage>,
    max_tokens: u32,
    exclusive: bool,
) -> anyhow::Result<String> {
    if exclusive {
        ai::complete_exclusive(base_url, bearer, model, messages, max_tokens).await
    } else {
        let endpoint = ai::AiEndpoint {
            protocol,
            base_url: base_url.to_string(),
            bearer: bearer.to_string(),
            model: model.to_string(),
            reasoning_effort: None,
            is_local: false,
        };
        let request = ai::complete_endpoint(&endpoint, messages, max_tokens);
        ai::with_priority(ai::AiPriority::Background, request).await
    }
}

fn split_map_source(source: &str) -> Option<(String, String)> {
    let chars = source.chars().count();
    if chars < 2 {
        return None;
    }
    let middle = source
        .char_indices()
        .nth(chars / 2)
        .map_or(source.len(), |(byte, _)| byte);
    let split = source
        .char_indices()
        .filter(|(byte, ch)| *byte > 0 && ch.is_whitespace())
        .min_by_key(|(byte, _)| byte.abs_diff(middle))
        .map_or(middle, |(byte, _)| byte);
    let (left, right) = source.split_at(split);
    Some((left.to_string(), right.to_string()))
}

async fn ensure_map_parts_fit(
    cs: &mut Conspect,
    base_url: &str,
    bearer: &str,
    model: &str,
    context_tokens: Option<u32>,
) -> bool {
    let mut index = 0;
    while index < cs.parts.len() {
        let total = cs.parts.len();
        let messages = vec![
            ai::ChatMessage {
                role: "system".into(),
                content: ai::MessageContent::Text(partial_summary_prompt(
                    cs.is_ru,
                    index + 1,
                    total,
                )),
            },
            ai::ChatMessage {
                role: "user".into(),
                content: ai::MessageContent::Text(cs.parts[index].source.clone()),
            },
        ];
        if summary_request_fits(
            base_url,
            bearer,
            model,
            &messages,
            SUMMARY_PARTIAL_MAX_TOKENS,
            context_tokens,
        )
        .await
        {
            index += 1;
            continue;
        }

        let Some((left, right)) = split_map_source(&cs.parts[index].source) else {
            return false;
        };
        cs.parts.splice(
            index..=index,
            [
                ConspectPart {
                    source: left,
                    summary: None,
                },
                ConspectPart {
                    source: right,
                    summary: None,
                },
            ],
        );
    }
    conspect::save(cs);
    true
}

async fn pack_reduce_batches(
    partials: Vec<String>,
    is_ru: bool,
    is_local: bool,
    base_url: &str,
    bearer: &str,
    model: &str,
    context_tokens: Option<u32>,
) -> anyhow::Result<Vec<Vec<String>>> {
    let mut batches = Vec::new();
    let mut current = Vec::new();
    for partial in partials {
        let mut candidate = current.clone();
        candidate.push(partial.clone());
        let messages = build_summary_reduce_seed(&candidate, is_ru, is_local, None);
        if summary_request_fits(
            base_url,
            bearer,
            model,
            &messages,
            SUMMARY_PARTIAL_MAX_TOKENS,
            context_tokens,
        )
        .await
        {
            current = candidate;
            continue;
        }
        if current.is_empty() {
            anyhow::bail!("one conspectus cannot fit the active context");
        }
        batches.push(std::mem::take(&mut current));
        let single = vec![partial];
        let messages = build_summary_reduce_seed(&single, is_ru, is_local, None);
        if !summary_request_fits(
            base_url,
            bearer,
            model,
            &messages,
            SUMMARY_PARTIAL_MAX_TOKENS,
            context_tokens,
        )
        .await
        {
            anyhow::bail!("one conspectus cannot fit the active context");
        }
        current = single;
    }
    if !current.is_empty() {
        batches.push(current);
    }
    Ok(batches)
}

#[allow(clippy::too_many_arguments)]
async fn reduce_summary_full(
    mut partials: Vec<String>,
    is_ru: bool,
    is_local: bool,
    memory_ref: Option<&str>,
    protocol: ai::AiProtocol,
    base_url: &str,
    bearer: &str,
    model: &str,
    context_tokens: Option<u32>,
    exclusive: bool,
) -> anyhow::Result<String> {
    loop {
        let final_messages = build_summary_reduce_seed(&partials, is_ru, is_local, memory_ref);
        if summary_request_fits(
            base_url,
            bearer,
            model,
            &final_messages,
            SUMMARY_MAX_TOKENS,
            context_tokens,
        )
        .await
        {
            return summary_complete(
                protocol,
                base_url,
                bearer,
                model,
                final_messages,
                SUMMARY_MAX_TOKENS,
                exclusive,
            )
            .await;
        }
        if partials.len() < 2 {
            anyhow::bail!("summary reduce cannot fit the active context");
        }

        let old_len = partials.len();
        let old_chars: usize = partials.iter().map(String::len).sum();
        let batches = pack_reduce_batches(
            partials,
            is_ru,
            is_local,
            base_url,
            bearer,
            model,
            context_tokens,
        )
        .await?;
        let mut next = Vec::with_capacity(batches.len());
        for batch in batches {
            let messages = build_summary_reduce_seed(&batch, is_ru, is_local, None);
            next.push(
                summary_complete(
                    protocol,
                    base_url,
                    bearer,
                    model,
                    messages,
                    SUMMARY_PARTIAL_MAX_TOKENS,
                    exclusive,
                )
                .await?,
            );
        }
        let next_chars: usize = next.iter().map(String::len).sum();
        if next.len() == old_len && next_chars >= old_chars {
            anyhow::bail!("summary reduce made no progress");
        }
        partials = next;
    }
}

/// Drive a conspect to completion: map any parts still missing a summary, then
/// reduce the part conspectuses into the final recap — persisting after every
/// step so an error at any point leaves a resumable artifact. Shared by the
/// fresh build, the unchanged-transcript resume, and the explicit retry.
async fn finish_summary_from_conspect(
    events: &Arc<dyn RuntimeEvents>,
    cfg: &SharedConfig,
    cs: Conspect,
    tile_title: String,
    monitor_hint: MonitorHint,
    stealth: bool,
    ui_is_ru: bool,
) {
    let prep = match ManagedPrepSession::start(cfg).await {
        Ok(prep) => prep,
        Err(error) => {
            log::warn!("meeting summary: prep route unavailable: {error:#}");
            spawn_summary_error_tile(
                events,
                tile_title,
                monitor_hint,
                stealth,
                ui_is_ru,
                Some(cs.session_id),
            );
            return;
        }
    };
    finish_summary_from_conspect_inner(
        events,
        cfg,
        cs,
        tile_title,
        monitor_hint,
        stealth,
        ui_is_ru,
        prep.is_some(),
    )
    .await;
    if let Some(prep) = prep {
        prep.restore().await;
    }
}

// These are distinct persisted-summary, presentation, and exclusive-run inputs;
// grouping them would only move the same plumbing into a one-use wrapper.
#[allow(clippy::too_many_arguments)]
async fn finish_summary_from_conspect_inner(
    events: &Arc<dyn RuntimeEvents>,
    cfg: &SharedConfig,
    mut cs: Conspect,
    tile_title: String,
    monitor_hint: MonitorHint,
    stealth: bool,
    ui_is_ru: bool,
    exclusive: bool,
) {
    let (protocol, base_url, bearer, model, is_local, prefer_quality, local_context) = {
        let c = cfg.read();
        let ep = c.ai_endpoint(true);
        (
            ep.protocol,
            ep.base_url,
            ep.bearer,
            ep.model,
            ep.is_local,
            c.ai_local_quality,
            c.ai_local_context.clone(),
        )
    };
    let is_ru = cs.is_ru;
    let context_tokens =
        managed_summary_context(is_local, &base_url, prefer_quality, &local_context);

    // MAP — fill every part still missing its conspectus (no-op for a single
    // pass or an already-mapped conspect). Never reduce an incomplete map:
    // completed parts stay persisted and Retry resumes from the first gap.
    if !cs.single_pass {
        if !ensure_map_parts_fit(&mut cs, &base_url, &bearer, &model, context_tokens).await {
            log::warn!("meeting summary: a map part cannot fit the active context");
            spawn_summary_error_tile(
                events,
                tile_title,
                monitor_hint,
                stealth,
                ui_is_ru,
                Some(cs.session_id),
            );
            return;
        }
        let total = cs.parts.len();
        let missing = cs.missing_part_indices();
        if !missing.is_empty() {
            log::info!(
                "meeting summary: mapping {} of {total} part(s)",
                missing.len()
            );
        }
        for idx in missing {
            let n = idx + 1;
            let source = cs.parts[idx].source.clone();
            let msgs = vec![
                ai::ChatMessage {
                    role: "system".into(),
                    content: ai::MessageContent::Text(partial_summary_prompt(is_ru, n, total)),
                },
                ai::ChatMessage {
                    role: "user".into(),
                    content: ai::MessageContent::Text(source),
                },
            ];
            match summary_complete(
                protocol,
                &base_url,
                &bearer,
                &model,
                msgs,
                SUMMARY_PARTIAL_MAX_TOKENS,
                exclusive,
            )
            .await
            {
                Ok(t) => {
                    log::info!("meeting summary: part {n}/{total} done ({} chars)", t.len());
                    cs.parts[idx].summary = Some(t);
                    conspect::save(&cs); // persist each completed part immediately
                }
                Err(e) => {
                    log::warn!("meeting summary: part {n}/{total} failed: {e:#}");
                }
            }
        }
        if !cs.missing_part_indices().is_empty() {
            spawn_summary_error_tile(
                events,
                tile_title,
                monitor_hint,
                stealth,
                ui_is_ru,
                Some(cs.session_id),
            );
            return;
        }
    }

    // v0.16.0 — keyword-gated memory reference, computed from the reconstructed
    // transcript. None (the common case) keeps the request byte-identical to a
    // no-memory build. (For a single pass the one source IS the transcript.)
    let joined = cs
        .parts
        .iter()
        .map(|p| p.source.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let memory_ref = crate::memory::summary_reference_for_transcript(&joined);
    if memory_ref.is_some() {
        log::info!("meeting summary: keyword-gated memory reference attached");
    }

    let result = if cs.single_pass {
        let messages =
            build_summary_seed_from_formatted(&joined, is_ru, is_local, memory_ref.as_deref());
        if !summary_request_fits(
            &base_url,
            &bearer,
            &model,
            &messages,
            SUMMARY_MAX_TOKENS,
            context_tokens,
        )
        .await
        {
            Err(anyhow::anyhow!(
                "single-pass summary no longer fits the active context"
            ))
        } else {
            summary_complete(
                protocol,
                &base_url,
                &bearer,
                &model,
                messages,
                SUMMARY_MAX_TOKENS,
                exclusive,
            )
            .await
        }
    } else {
        let summaries = cs.usable_summaries();
        if summaries.is_empty() {
            // Every map part failed — endpoint down. Error tile WITH retry, so
            // the user can resume from the saved sources once it's back.
            log::warn!("meeting summary: no part could be conspected — endpoint down?");
            spawn_summary_error_tile(
                events,
                tile_title,
                monitor_hint,
                stealth,
                ui_is_ru,
                Some(cs.session_id),
            );
            return;
        }
        reduce_summary_full(
            summaries,
            is_ru,
            is_local,
            memory_ref.as_deref(),
            protocol,
            &base_url,
            &bearer,
            &model,
            context_tokens,
            exclusive,
        )
        .await
    };

    match result {
        Ok(answer) => {
            // Strip LaTeX/math markup once, up front — the sanitized text is what
            // gets both persisted AND shown in the live tile (Баг1).
            let answer = conspect::sanitize_summary(&answer);
            log::info!("meeting summary landed: {} chars", answer.len());
            cs.final_summary = Some(answer.clone());
            conspect::save(&cs);
            spawn_summary_tile(
                events,
                tile_title,
                answer,
                monitor_hint,
                stealth,
                cs.session_id,
            );
        }
        Err(e) => {
            log::warn!("meeting summary reduce failed: {e:#}");
            spawn_summary_error_tile(
                events,
                tile_title,
                monitor_hint,
                stealth,
                ui_is_ru,
                Some(cs.session_id),
            );
        }
    }
}

/// The localized Summary tile title.
fn summary_tile_title(ui_is_ru: bool) -> String {
    if ui_is_ru {
        "Сводка встречи".to_string()
    } else {
        "Meeting summary".to_string()
    }
}

/// Map a configured monitor name to a placement hint (Named when set, else Auto).
fn monitor_hint_from(preferred_monitor: Option<&str>) -> MonitorHint {
    match preferred_monitor {
        Some(name) if !name.is_empty() => MonitorHint::Named(name.to_string()),
        _ => MonitorHint::Auto,
    }
}

/// Spawn the successful Summary tile. Carries `summary_session` so the tile's
/// future rebuilds can resume from the persisted conspect. An empty
/// `session_id` (the "ephemeral, not persisted" sentinel) carries `None`.
fn spawn_summary_tile(
    events: &Arc<dyn RuntimeEvents>,
    tile_title: String,
    answer: String,
    monitor_hint: MonitorHint,
    stealth: bool,
    session_id: String,
) {
    if let Err(e) = events.spawn_tile_full(
        TileSpec {
            question: tile_title,
            answer,
            source: "summary".into(),
            is_translation: false,
            highlights: vec![],
            summary_session: Some(session_id).filter(|s| !s.is_empty()),
        },
        monitor_hint,
        stealth,
        TileKind::Summary,
    ) {
        log::warn!("meeting summary tile spawn failed: {e}");
    }
}

/// Spawn the GENERIC summary-failure tile (no error chain / base_url — the full
/// chain goes to the log only). When `session_id` is `Some`, the tile shows a
/// working «Повторить» button wired to [`retry_meeting_summary`] for that
/// session; `None` means "nothing to resume" (no button, avoids a no-op loop).
fn spawn_summary_error_tile(
    events: &Arc<dyn RuntimeEvents>,
    tile_title: String,
    monitor_hint: MonitorHint,
    stealth: bool,
    ui_is_ru: bool,
    session_id: Option<String>,
) {
    let msg = if ui_is_ru {
        "Не получилось составить summary — AI недоступен. \
         Проверьте Настройки → AI-провайдеры и попробуйте ещё раз."
    } else {
        "Couldn't build the summary — the AI endpoint is unavailable. \
         Check Settings → AI providers and try again."
    };
    if let Err(e2) = events.spawn_tile_full(
        TileSpec {
            question: tile_title,
            answer: msg.to_string(),
            source: "summary".into(),
            is_translation: false,
            highlights: vec![],
            // Empty id = nothing to resume → no retry button.
            summary_session: session_id.filter(|s| !s.is_empty()),
        },
        monitor_hint,
        stealth,
        TileKind::Error,
    ) {
        log::warn!("meeting summary error tile spawn failed: {e2}");
    }
}

// ===== F3 Reask (Phase B2 port #2) =====

/// Snapshot of `SharedRuntime` state the ported `reask_last` reads.
/// Built by the src-tauri shim under one rt lock acquisition, then
/// passed into the async port body (which never re-locks).
///
/// Does NOT derive `Debug` — `Journal` doesn't impl `Debug` (Arc'd
/// mpsc sender + file path; adding `Debug` would cascade through
/// the journal module without value here).
#[derive(Clone)]
pub struct ReaskInputs {
    /// Last AI question shown to the user. Raw on first F3 of a
    /// session (set by ask/manual_ask/maybe_spawn_tile);
    /// "Re-ask: …" form on subsequent F3s (set by this port's
    /// own writeback). Required — port short-circuits with
    /// `tile:error` if absent.
    pub last_question: Option<String>,
    /// Last AI answer (raw markdown). Required — see above.
    pub last_answer: Option<String>,
    /// Newest ≤10 transcript lines pre-formatted with role icons
    /// (🎤 mic, 🗣 system). Empty Vec is fine (prompt builder
    /// substitutes "(транскрипт пуст)").
    pub recent_transcript_iconized: Vec<String>,
    /// Cloned `Journal` handle (Arc-backed inside). Optional —
    /// `None` skips journal writes (e.g. tests with no journal).
    pub journal: Option<Journal>,
    /// Health-signals Arc; port bumps `last_ai_ok_ms` directly via
    /// atomic store (no rt lock needed for the bump itself).
    pub health: Arc<HealthSignals>,
}

/// Writeback the shim applies under the rt lock after the port
/// finishes. Returned only on AI success — on early-return paths
/// (no last QA, AI error) the port returns `None`.
#[derive(Debug, Clone)]
pub struct ReaskOutcome {
    /// Display form to store as the new `last_question` (so a
    /// subsequent F3 reasks the reask).
    pub display_question: String,
    /// Trimmed model answer to store as the new `last_answer`.
    pub answer_trimmed: String,
    /// Microcents to add to `session_cost_microcents` (saturating
    /// add on the shim side). Zero only if the model returned
    /// zero-token usage (degenerate).
    pub cost_microcents_delta: u64,
}

/// Title of a re-ask tile, also stored as the new last question. A question
/// that is already a re-ask keeps its title, so repeated F3 does not stack the
/// prefix.
fn reask_title(last_q: &str, is_ru: bool) -> String {
    let prefix = if is_ru {
        "Уточнение: "
    } else {
        "Re-ask: "
    };
    if last_q.starts_with(prefix) {
        last_q.to_string()
    } else {
        format!("{prefix}{last_q}")
    }
}

/// F3 Reask: builds a fresh AI call using the LAST question + previous
/// answer + LATEST transcript context, and spawns a new Manual-kind
/// tile with the refined response. Useful when the conversation has
/// moved past the original trigger and the previous answer is now too
/// shallow or off-target.
///
/// Port #2 of Phase B2. Inputs are pre-snapshotted by the src-tauri
/// shim (under rt lock); outcome (cost + last_qa update) is returned
/// for shim writeback. Emits `tile:error` directly on no-last-QA +
/// AI-error paths. Does NOT emit `cost:update` — that's the shim's
/// job after applying the writeback so the rt lock spans the
/// session-cost add + the emit (preserves wire-level ordering with
/// the pre-port code).
pub async fn reask_last(
    events: Arc<dyn RuntimeEvents>,
    cfg: SharedConfig,
    inputs: ReaskInputs,
) -> Option<ReaskOutcome> {
    let (last_q, last_a) = match (inputs.last_question, inputs.last_answer) {
        (Some(q), Some(a)) => (q, a),
        _ => {
            events.emit(
                "tile:error",
                serde_json::json!({ "message": "Reask: no previous Q/A yet — ask AI first." }),
            );
            return None;
        }
    };

    // Resolve the ACTIVE endpoint (local vs cloud). F3 was reading the RAW
    // cloud fields, so reask silently hit the offline cloud bridge for
    // local-provider users (the same bug fixed for F6/manual_spawn in #128 —
    // F3 was missed). `billed_microcents` also zeroes local/Codex/P100 cost
    // below without changing the endpoint's remote flags.
    let (
        protocol,
        base_url,
        bearer,
        model,
        reasoning_effort,
        is_local,
        response_language,
        ui_is_ru,
        meeting_context,
        preferred_monitor,
        stealth,
    ) = {
        let c = cfg.read();
        let ep = c.ai_endpoint(false);
        (
            ep.protocol,
            ep.base_url,
            ep.bearer,
            ep.model,
            ep.reasoning_effort,
            ep.is_local,
            c.response_language.clone(),
            c.ui_is_ru(),
            c.meeting_context.clone(),
            c.tile_monitor_name.clone(),
            c.stealth_enabled,
        )
    };

    // Reuse the auto-tile prompt builder for the SYSTEM half (anti-injection
    // guard, formatting rules, language rule). For the USER half wrap
    // previous Q+A so the model knows to refine, not repeat.
    let trigger = Trigger::Question(last_q.clone());
    let (system_prompt, base_user_prompt) = build_auto_tile_prompts(
        &trigger,
        &inputs.recent_transcript_iconized,
        // Phase 3b.4 — fold the user's APPROVED memory into the background block
        // (off the audio thread; graceful + bounded; empty when none approved).
        // ТЗ 2026-07-06 (A) — the re-asked question selects the RELEVANT facts.
        &crate::memory::context_for_meeting(&meeting_context, Some(&last_q)),
        &response_language,
        // F3 re-ask is user-initiated, not an auto "во время встречи" hint — the
        // live-coaching read-aloud style applies only to auto-tiles (Фича1).
        false,
        false,
    );

    let user_prompt = format!(
        "{}\n\n\
         === Контекст реаска ===\n\
         Это RE-ASK. Пользователь уже задавал этот вопрос и получил такой ответ:\n\
         ```\n{}\n```\n\n\
         С тех пор появились новые реплики (выше в транскрипте). Дай УЛУЧШЕННЫЙ ответ:\n\
         - Если предыдущий ответ был неточен — поправь.\n\
         - Если контекст изменился — учти новое.\n\
         - Если хочется глубже — добавь деталь которой раньше не было.\n\
         НЕ повторяй предыдущий ответ дословно.",
        base_user_prompt, last_a
    );

    let sys_full = system_prompt.clone();
    let usr_full = user_prompt.clone();
    let input_tokens_est = ((sys_full.chars().count() + usr_full.chars().count()) as u64) / 4;
    let messages = vec![
        ai::ChatMessage {
            role: "system".into(),
            content: ai::MessageContent::Text(system_prompt),
        },
        ai::ChatMessage {
            role: "user".into(),
            content: ai::MessageContent::Text(user_prompt),
        },
    ];

    if let Some(j) = inputs.journal.as_ref() {
        j.write(&JournalEvent::AiRequest {
            unix_ms: crate::journal::now_unix_ms(),
            purpose: "reask",
            model: &model,
            system_prompt: &sys_full,
            user_prompt: &usr_full,
            attached_screenshot: false,
            input_tokens_est,
        });
    }
    let t0 = std::time::Instant::now();
    let endpoint = ai::AiEndpoint {
        protocol,
        base_url,
        bearer,
        model: model.clone(),
        reasoning_effort,
        is_local,
    };
    let (answer, usage) = match ai::complete_with_usage_endpoint(&endpoint, messages, 512).await {
        Ok(t) => {
            // Bump health on success — atomic store, no rt lock.
            inputs
                .health
                .last_ai_ok_ms
                .store(crate::journal::now_unix_ms() as u64, Ordering::Relaxed);
            t
        }
        Err(e) => {
            log::warn!("reask_last AI failed: {e:#}");
            if let Some(j) = inputs.journal.as_ref() {
                j.write(&JournalEvent::Error {
                    unix_ms: crate::journal::now_unix_ms(),
                    module: "reask",
                    message: &format!("{e:#}"),
                });
            }
            // Spawn a GENERIC visible error tile so F3 is never silent
            // (mirrors the F6 manual_spawn path below). The `tile:error`
            // event had NO UI consumer in the Slint binary, so F3 looked
            // dead when the AI was down. The message carries NO `{e}` chain:
            // a reqwest error can embed the base_url / LAN IP, which must
            // never reach a screen-shared tile. Full detail stays in the
            // journal + log.
            let _ = events.spawn_tile_full(
                    TileSpec {
                        question: if ui_is_ru {
                            format!("Повтор: {last_q}")
                        } else {
                            format!("Reask: {last_q}")
                        },
                        answer: if crate::deep_lock::is_blocked_error(&format!("{e:#}")) {
                            crate::deep_lock::blocked_notice(ui_is_ru)
                        } else if ui_is_ru {
                            "Не удалось получить ответ от AI. Проверьте, что выбранный провайдер запущен (Настройки → AI-провайдеры)."
                        } else {
                            "Couldn't get a response from AI. Check that the selected provider is running (Settings → AI providers)."
                        }
                        .into(),
                        source: "reask".into(),
                        is_translation: false,
                        highlights: vec![],
                        summary_session: None,
                    },
                    match preferred_monitor.as_deref() {
                        Some(name) if !name.is_empty() => MonitorHint::Named(name.to_string()),
                        _ => MonitorHint::Auto,
                    },
                    stealth,
                    TileKind::Ai,
                );
            return None;
        }
    };
    // Local inference, Codex and the owner's remote P100 subscription are
    // free — do not bill them at the cloud fallback rate (cost_microcents maps
    // an unknown local model id to Sonnet pricing). Billed cloud is unchanged.
    let micro = endpoint.billed_microcents(usage.input, usage.output);
    // cost:update emit + session_cost accumulation both happen in the
    // shim writeback (under one rt lock), so the port intentionally
    // does NOT emit cost:update — preserves wire-parity with the
    // pre-port ordering (emit fires AFTER the mutation, carrying the
    // new session total).

    if let Some(j) = inputs.journal.as_ref() {
        j.write(&JournalEvent::AiResponse {
            unix_ms: crate::journal::now_unix_ms(),
            purpose: "reask",
            model: &model,
            latency_ms: t0.elapsed().as_millis() as u64,
            // The provider's real reason ("stop", "length" = truncated, …) —
            // surfaced by `complete_once` (audit D4; previously hardcoded).
            finish_reason: &usage.finish_reason,
            text: &answer,
            output_tokens_est: usage.output,
            cost_microcents: micro,
        });
    }

    // Spawn as Manual kind (gray) to visually distinguish from the
    // original. Phase B2 TileKind::Manual lives in src-tauri only;
    // here we use the closest semantic kind (Ai) — the TauriEvents
    // adapter collapses all kinds to Manual today so the visible
    // tile chrome is preserved. (Per port #1 review-agent note,
    // a future polish round will give the adapter real per-kind
    // branches.)
    let display_q = reask_title(&last_q, ui_is_ru);
    let answer_trimmed = answer.trim().to_string();
    if let Err(e) = events.spawn_tile_full(
        TileSpec {
            question: display_q.clone(),
            answer: answer_trimmed.clone(),
            source: "reask".into(),
            is_translation: false,
            highlights: vec![],
            summary_session: None,
        },
        match preferred_monitor.as_deref() {
            Some(name) if !name.is_empty() => MonitorHint::Named(name.to_string()),
            _ => MonitorHint::Auto,
        },
        stealth,
        TileKind::Ai,
    ) {
        log::warn!("reask spawn_tile failed: {e}");
        // Tile spawn failure is not fatal — we still want the cost +
        // last_qa writeback so future F3 reasks can build on this one.
    }

    Some(ReaskOutcome {
        display_question: display_q,
        answer_trimmed,
        cost_microcents_delta: micro,
    })
}

// ===== F6 Manual spawn tile (Phase B2 port #3) =====

/// Snapshot of `SharedRuntime` state the ported `manual_spawn_tile`
/// reads. Built by the src-tauri shim under one rt lock acquisition.
#[derive(Clone)]
pub struct ManualSpawnInputs {
    /// Last ≤8 transcript lines, each pre-formatted with the speaker
    /// tag `[ПОЛЬЗОВАТЕЛЬ]` (mic) / `[СОБЕСЕДНИК]` (system). Empty
    /// only when transcript is empty (port short-circuits anyway).
    pub recent_transcript_labeled: Vec<String>,
    /// Most recent transcript line (any source) — port uses its
    /// text as the AI question trigger. `None` means transcript
    /// is empty → port emits `tile:error` + returns `None`.
    pub last_line: Option<TranscriptLine>,
    /// Pre-computed cost-cap reason from `over_cost_budget(cap_usd,
    /// current_micro)`. `Some(reason)` means we're at/over the
    /// session cap — port emits `cost:cap-hit` (non-blocking warn)
    /// then proceeds. `None` means under budget.
    pub cost_cap_reason: Option<String>,
    /// Cloned `Journal` handle (Arc-backed inside). Optional —
    /// `None` skips journal writes (e.g. tests with no journal).
    pub journal: Option<Journal>,
    /// Health-signals Arc; port bumps `last_ai_ok_ms` on AI success.
    pub health: Arc<HealthSignals>,
}

/// Writeback the shim applies under the rt lock after the port
/// finishes. Returned only on AI success.
#[derive(Debug, Clone)]
pub struct ManualSpawnOutcome {
    /// Display question to store as the new `last_question`.
    pub display_question: String,
    /// Trimmed model answer to store as the new `last_answer`.
    pub answer_trimmed: String,
    /// Microcents to add to `session_cost_microcents`.
    pub cost_microcents_delta: u64,
}

/// F6 Manual spawn tile: bypasses the auto-tile detector — the user
/// pressed F6 (or the manual chip) to force a suggestion using the
/// LAST transcript line (any source) as the trigger + last 8 lines
/// of cross-source context.
///
/// Port #3 of Phase B2. Same snapshot-and-writeback pattern as port
/// #2 (reask_last). Emits `tile:error` on empty transcript and
/// `cost:cap-hit` (non-blocking) when over the per-session budget.
/// Does NOT emit `cost:update` — that's the shim's job after
/// applying the writeback (preserves wire-level ordering).
pub async fn manual_spawn_tile(
    events: Arc<dyn RuntimeEvents>,
    cfg: SharedConfig,
    inputs: ManualSpawnInputs,
) -> Option<ManualSpawnOutcome> {
    // Resolve the ACTIVE endpoint (local vs cloud) ONCE, up-front. The old
    // code read the raw cloud `ai_base_url`/`ai_bearer`/`ai_model` fields
    // unconditionally — so for a local-provider user (ai_provider="local")
    // F6 silently hit the offline cloud bridge and produced no tile. The
    // `+ тайл` chip was already fixed the same way; this matches it. Reading
    // everything up-front also lets the empty/error feedback tiles reuse the
    // same monitor + stealth as the answer tile.
    let (
        protocol,
        base_url,
        bearer,
        model,
        reasoning_effort,
        is_local,
        response_language,
        ui_is_ru,
        deep_locked,
        meeting_context,
        preferred_monitor,
        stealth,
    ) = {
        let c = cfg.read();
        let ep = c.ai_endpoint(false);
        (
            ep.protocol,
            ep.base_url,
            ep.bearer,
            ep.model,
            ep.reasoning_effort,
            ep.is_local,
            c.response_language.clone(),
            c.ui_is_ru(),
            c.deep_lock && crate::deep_lock::cfg_is_managed_local(&c),
            c.meeting_context.clone(),
            c.tile_monitor_name.clone(),
            c.stealth_enabled,
        )
    };
    let monitor_hint = match preferred_monitor.as_deref() {
        Some(name) if !name.is_empty() => MonitorHint::Named(name.to_string()),
        _ => MonitorHint::Auto,
    };

    // Deep lock is an explicit user choice to unload the managed local AI.
    // Surface that state before transcript/config preconditions so F6 never
    // misdiagnoses an unloaded model as an empty transcript. A dormant flag
    // on cloud/external providers is deliberately ignored.
    if deep_locked {
        log::info!("manual_spawn_tile: managed local AI is deep-locked");
        let _ = events.spawn_tile_full(
            TileSpec {
                question: if ui_is_ru {
                    "Ручной запрос (F6)"
                } else {
                    "Manual ask (F6)"
                }
                .into(),
                answer: crate::deep_lock::blocked_notice(ui_is_ru).into(),
                source: "manual_spawn".into(),
                is_translation: false,
                highlights: vec![],
                summary_session: None,
            },
            monitor_hint.clone(),
            stealth,
            TileKind::Manual,
        );
        return None;
    }

    let Some(line) = inputs.last_line else {
        log::info!("manual_spawn_tile: no transcript yet");
        // Spawn a VISIBLE feedback tile — the prior `tile:error` emit had no
        // UI handler in the Slint adapter, so F6 on an empty transcript looked
        // completely dead. Now the user always gets a tile explaining why.
        let _ = events.spawn_tile_full(
            TileSpec {
                question: if ui_is_ru {
                    "Ручной запрос (F6)"
                } else {
                    "Manual ask (F6)"
                }
                .into(),
                answer: if ui_is_ru {
                    "Стенограмма пустая — нечего спрашивать. Запустите сессию (захват аудио), дождитесь реплик и снова нажмите F6."
                } else {
                    "Transcript is empty — nothing to ask. Start a session (audio capture), wait for lines, then press F6 again."
                }
                .into(),
                source: "manual_spawn".into(),
                is_translation: false,
                highlights: vec![],
                summary_session: None,
            },
            monitor_hint.clone(),
            stealth,
            TileKind::Manual,
        );
        return None;
    };

    if let Some(reason) = inputs.cost_cap_reason {
        events.emit(
            "cost:cap-hit",
            serde_json::json!({
                "reason": reason,
                "source": "manual_spawn",
                "blocking": false,
            }),
        );
    }

    let trigger = Trigger::Question(line.text.clone());
    let (sys_full, usr_full) = build_auto_tile_prompts(
        &trigger,
        &inputs.recent_transcript_labeled,
        // Phase 3b.4 — fold the user's APPROVED memory into the background block.
        // ТЗ 2026-07-06 (A) — the picked line IS the question → relevant facts.
        &crate::memory::context_for_meeting(&meeting_context, Some(&line.text)),
        &response_language,
        // F6 manual tile is user-initiated — read-aloud style is auto-only (Фича1).
        false,
        false,
    );
    let messages = vec![
        ai::ChatMessage {
            role: "system".into(),
            content: ai::MessageContent::Text(sys_full.clone()),
        },
        ai::ChatMessage {
            role: "user".into(),
            content: ai::MessageContent::Text(usr_full.clone()),
        },
    ];
    if let Some(j) = inputs.journal.as_ref() {
        j.write(&JournalEvent::AiRequest {
            unix_ms: crate::journal::now_unix_ms(),
            purpose: "manual_spawn",
            model: &model,
            system_prompt: &sys_full,
            user_prompt: &usr_full,
            attached_screenshot: false,
            input_tokens_est: ((sys_full.chars().count() + usr_full.chars().count()) as u64) / 4,
        });
    }
    let t0 = std::time::Instant::now();
    let endpoint = ai::AiEndpoint {
        protocol,
        base_url,
        bearer,
        model: model.clone(),
        reasoning_effort,
        is_local,
    };
    let (answer, usage) = match ai::complete_with_usage_endpoint(&endpoint, messages, 512).await {
        Ok(t) => {
            inputs
                .health
                .last_ai_ok_ms
                .store(crate::journal::now_unix_ms() as u64, Ordering::Relaxed);
            t
        }
        Err(e) => {
            log::warn!("manual_spawn_tile AI failed: {e:#}");
            if let Some(j) = inputs.journal.as_ref() {
                j.write(&JournalEvent::Error {
                    unix_ms: crate::journal::now_unix_ms(),
                    module: "manual_spawn",
                    message: &format!("{e:#}"),
                });
            }
            // Spawn a GENERIC error tile so F6 is never silent. The
            // message is deliberately generic (NO `{e}` chain): the error
            // can contain the base_url / LAN IP, which must never surface
            // on-screen. Full detail stays in journal + log.
            let _ = events.spawn_tile_full(
                    TileSpec {
                        question: line.text.clone(),
                        answer: if crate::deep_lock::is_blocked_error(&format!("{e:#}")) {
                            crate::deep_lock::blocked_notice(ui_is_ru)
                        } else if ui_is_ru {
                            "Не удалось получить ответ от AI. Проверьте, что выбранный провайдер запущен (Настройки → AI-провайдеры)."
                        } else {
                            "Couldn't get a response from AI. Check that the selected provider is running (Settings → AI providers)."
                        }
                        .into(),
                        source: "manual_spawn".into(),
                        is_translation: false,
                        highlights: vec![],
                        summary_session: None,
                    },
                    monitor_hint.clone(),
                    stealth,
                    TileKind::Manual,
                );
            return None;
        }
    };
    // Local inference, Codex and the owner's remote P100 subscription are
    // free (see reask_last) — zero it so F6 on one of them doesn't inflate the
    // session cost meter / trip the cap. Billed cloud is unchanged.
    let micro = endpoint.billed_microcents(usage.input, usage.output);
    let answer_trimmed = answer.trim().to_string();

    if let Some(j) = inputs.journal.as_ref() {
        j.write(&JournalEvent::AiResponse {
            unix_ms: crate::journal::now_unix_ms(),
            purpose: "manual_spawn",
            model: &model,
            latency_ms: t0.elapsed().as_millis() as u64,
            // The provider's real reason ("stop", "length" = truncated, …) —
            // surfaced by `complete_once` (audit D4; previously hardcoded).
            finish_reason: &usage.finish_reason,
            text: &answer,
            output_tokens_est: usage.output,
            cost_microcents: micro,
        });
    }

    let question = line.text.clone();
    // `monitor_hint` + `stealth` were resolved up-front (shared with the
    // empty/error feedback tiles above), so just reuse them here.
    // TileKind::Manual (NOT Ai) — F6 / manual chip / PTT is the
    // user explicitly asking, so the tile chrome stays gray to
    // distinguish from auto-detector Ai (blue) spawns. Today the
    // TauriEvents adapter collapses both to tile::TileKind::Manual
    // so behavior is identical; the explicit variant locks in
    // wire-parity once the adapter gets per-kind branches.
    match events.spawn_tile_full(
        TileSpec {
            question: question.clone(),
            answer: answer_trimmed.clone(),
            source: "manual_spawn".into(),
            is_translation: false,
            highlights: vec![],
            summary_session: None,
        },
        monitor_hint,
        stealth,
        TileKind::Manual,
    ) {
        Ok(label) => {
            if let Some(j) = inputs.journal.as_ref() {
                j.write(&JournalEvent::TileSpawn {
                    unix_ms: crate::journal::now_unix_ms(),
                    label: &label,
                    question: &question,
                    answer: &answer,
                });
            }
        }
        // Pre-port used `{e:#}` (anyhow alternate / multiline) — keeps
        // the full source chain in the log for observability. Match it.
        Err(e) => log::warn!("manual spawn_tile failed: {e:#}"),
    }

    Some(ManualSpawnOutcome {
        display_question: question,
        answer_trimmed,
        cost_microcents_delta: micro,
    })
}

// ===== F9 Live Ask streaming loop (Phase B2 port #4) =====
//
// Different shape from ports #2/#3: takes a stream receiver directly
// (not a pre-built Inputs struct) since the receiver comes from
// ai::stream_chat which the SHIM kicks off after building messages.
// The port is the body of what was previously a `tokio::spawn(async move
// { ... })` block; the shim still does the spawn (so the Tauri side
// keeps owning the JoinHandle for rt.ai_task cancellation).
//
// The cost-mutation closure is the new pattern: the port can't touch
// SharedRuntime (which lives in src-tauri) so the shim provides a
// callback that mutates session_cost + returns the new USD total.
// The port calls the callback once at end-of-stream, then emits
// cost:update with the returned total — preserves the original
// mutate-then-emit ordering exactly.

/// Closure type for "apply cost delta + return new session total in USD".
/// Provided by the shim; called once by `ask_stream_loop` at end-of-stream.
/// `Send` bound is required because `ask_stream_loop` runs as a
/// `tokio::spawn`'d task on potentially a different thread.
pub type CostApplyFn = Box<dyn FnOnce(u64) -> f64 + Send>;

/// Streaming body of a streamed ask (F9 live/text, PTT, follow-up,
/// regenerate, vision). Runs inside the `tokio::spawn` that the shim
/// creates — owns the AiEvent stream receiver, emits each event verbatim
/// to the UI side, accumulates the answer text, then at end-of-stream
/// estimates token cost, invokes the shim-provided `cost_apply` callback
/// to mutate session_cost (under rt lock on the shim side), writes
/// JournalEvent::AiResponse on successful completion, and emits `cost:update`
/// with the new session USD total.
///
/// `purpose` tags the journaled `AiResponse` and MUST be the same value the
/// caller wrote on its paired `AiRequest` ("live_ask", "text_ask", "ptt_ask",
/// "followup_ask", "regenerate", "vision_ask") — audit D1: it was previously
/// hardcoded to "live_ask" here, corrupting journal purpose grouping for
/// every non-F9 stream.
///
/// `t0` is the `Instant::now()` captured before `ai::stream_chat`
/// returned the receiver — used for `AiResponse.latency_ms`.
///
/// Wire-parity invariants preserved:
/// 1. Each `ai:event` emit fires AS the AiEvent arrives (no batching).
/// 2. `cost:update` fires AFTER the session_cost mutation.
/// 3. A successful `JournalEvent::AiResponse.text` is the FULL accumulated
///    answer; failed/incomplete streams never become completed Q&A pairs.
/// 4. Health `last_ai_ok_ms` bumped on each Delta (atomic store, no lock);
///    AiEvent::Error bumps `last_ai_err_ms` so the bar flips to "AI down".
/// 5. AiEvent::Error path writes JournalEvent::Error AND still emits
///    the `ai:event` payload so the React side sees the error chip.
///
/// `cost_free` zeroes the JOURNALED cost for a local model, Codex, or the
/// owner's remote P100 subscription (the live meter is already zeroed by the
/// caller's `cost_apply` closure, but `cost_microcents` maps an unknown local
/// model id to Sonnet pricing, so without this the markdown export + debrief
/// tally would persist a phantom cost). Mirrors the non-streaming paths
/// (`reask_last`, `manual_spawn_tile`). Billed cloud endpoints are unchanged.
#[allow(clippy::too_many_arguments)]
pub async fn ask_stream_loop(
    events: Arc<dyn RuntimeEvents>,
    ai_rx: tokio::sync::mpsc::Receiver<ai::AiEvent>,
    model: String,
    purpose: &'static str,
    cost_free: bool,
    sys_full: String,
    usr_full: String,
    journal: Option<Journal>,
    health: Arc<HealthSignals>,
    t0: std::time::Instant,
    cost_apply: CostApplyFn,
) {
    let mut accumulated = String::new();
    let mut finish = None;
    let mut frames = StreamFrames::new(ai_rx, std::time::Duration::from_millis(50));
    while let Some(update) = frames.recv().await {
        let StreamUpdate::Event(ev) = update else {
            events.repaint_stream();
            continue;
        };
        match &ev {
            ai::AiEvent::Delta { text } => {
                // Atomic store per token — lock-free hot path.
                health
                    .last_ai_ok_ms
                    .store(crate::journal::now_unix_ms() as u64, Ordering::Relaxed);
                accumulated.push_str(text);
            }
            ai::AiEvent::Done { reason } => {
                finish = Some(reason.clone());
                // Bump health on completion too, not only per-Delta: a
                // successful but EMPTY-answer stream (zero deltas then Done)
                // otherwise never clears a prior "AI down" state — matching the
                // non-streaming paths, which bump on Ok regardless of content.
                health
                    .last_ai_ok_ms
                    .store(crate::journal::now_unix_ms() as u64, Ordering::Relaxed);
            }
            ai::AiEvent::Error { message, .. } => {
                if let Some(j) = journal.as_ref() {
                    j.write(&JournalEvent::Error {
                        unix_ms: crate::journal::now_unix_ms(),
                        module: "live_ask_ai",
                        message,
                    });
                }
                // Mark AI down so HealthSignals flips the bar to "AI
                // недоступен" within one health tick. The non-streaming
                // auto-tile path (slint_session.rs) already does this; the
                // Delta/Done arms bump last_ai_ok_ms (which clears it on the
                // next success), so the err store mirrors that exactly.
                health
                    .last_ai_err_ms
                    .store(crate::journal::now_unix_ms() as u64, Ordering::Relaxed);
            }
            _ => {}
        }
        let done = matches!(ev, ai::AiEvent::Done { .. } | ai::AiEvent::Error { .. });
        // Serialize AiEvent → Value for the trait. The Tauri adapter
        // re-encodes to JSON internally; net wire format identical.
        // unwrap_or(Null) is unreachable in practice (AiEvent variants
        // are all serde-derive-clean) but keeps the hot loop panic-free.
        let payload = serde_json::to_value(&ev).unwrap_or(serde_json::Value::Null);
        events.emit("ai:event", payload);
        if done {
            break;
        }
    }
    // Streaming endpoint does not surface usage cleanly, so estimate
    // tokens as chars/4 (Claude tokenizer is roughly this on EN +
    // mixed RU). Cost is approximate — exact tally on non-streaming.
    let input_tokens = ((sys_full.chars().count() + usr_full.chars().count()) as u64) / 4;
    let output_tokens = (accumulated.chars().count() as u64) / 4;
    let micro = ai::cost_microcents(&model, input_tokens, output_tokens);
    // Local inference, Codex and the remote P100 subscription are cost-free:
    // zero the JOURNALED cost (mirrors reask_last / manual_spawn_tile).
    // `cost_microcents` maps an unknown local model id to Sonnet pricing, so a
    // non-zeroed `micro` would persist a phantom cost into the markdown export
    // + debrief tally. The live meter is zeroed separately by the caller's
    // `cost_apply` closure; billed cloud is unchanged.
    let micro = if cost_free { 0 } else { micro };
    // Shim-provided closure: lock rt, add micro to session_cost,
    // return new total in USD. Single call, FnOnce, no re-entry.
    let total_usd = cost_apply(micro);
    if let (Some(j), Some(finish)) = (journal.as_ref(), finish.as_deref()) {
        j.write(&JournalEvent::AiResponse {
            unix_ms: crate::journal::now_unix_ms(),
            purpose,
            model: &model,
            latency_ms: t0.elapsed().as_millis() as u64,
            finish_reason: finish,
            text: &accumulated,
            output_tokens_est: output_tokens,
            cost_microcents: micro,
        });
    }
    events.emit(
        "cost:update",
        serde_json::json!({ "session_usd": total_usd }),
    );
}

#[cfg(test)]
mod tests;
