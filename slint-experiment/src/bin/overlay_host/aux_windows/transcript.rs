use super::*;
use overlay_backend::diarize::{self, DetectionStep, DiarEngine};
use std::collections::BTreeSet;
use std::task::Poll;

pub(super) static DIAR_BUSY: AtomicBool = AtomicBool::new(false);
/// V-1 — same latch for the diarization model download: the install outlives
/// the transcript window, but the per-window `installing-diar-models` property
/// dies with it — a close+reopen would otherwise spawn a second `install_models`
/// racing the first on the same .download/staging/live files. One
/// `try_acquire_busy` pairs with the worker's completion (RAII guard).
static DIAR_INSTALL_BUSY: AtomicBool = AtomicBool::new(false);

/// Format a session-relative offset (ms) as `mm:ss`, or `h:mm:ss` past an hour.
/// `pub(crate)` so `tile_copy::format_transcript_for_copy` reuses the SAME
/// formatter the transcript view uses (ТЗ1) — body unchanged.
pub(in super::super) fn fmt_offset(offset_ms: i64) -> String {
    let secs = (offset_ms / 1000).max(0);
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Only the latest copy attempt may keep the badge lit.
fn copy_to_clipboard_and_flash(
    w: &TranscriptWindow,
    text: &str,
    timer: &slint::Timer,
    selection: bool,
) {
    timer.stop();
    w.set_copied(false);
    w.set_selection_copied(false);
    if text.is_empty() {
        return;
    }
    if slint_replay::native::clipboard::set_text(text).is_err() {
        log::warn!("transcript copy failed");
        return;
    }
    w.set_copied(!selection);
    w.set_selection_copied(selection);
    let weak = w.as_weak();
    timer.start(
        slint::TimerMode::SingleShot,
        std::time::Duration::from_millis(1500),
        move || {
            if let Some(w) = weak.upgrade() {
                w.set_copied(false);
                w.set_selection_copied(false);
            }
        },
    );
}

/// Row indices stay fixed during one opening of a transcript. Keep the marks
/// in reading order so a click never needs to clone every Slint row.
#[derive(Default)]
struct TranscriptMarks {
    indices: BTreeSet<usize>,
}

impl TranscriptMarks {
    fn toggle(&mut self, model: &VecModel<TranscriptLine>, index: usize, anchor: Option<usize>) {
        let start = anchor.unwrap_or(index);
        for i in start.min(index)..=start.max(index) {
            let Some(mut row) = model.row_data(i) else {
                continue;
            };
            if anchor.is_some() && row.marked {
                continue;
            }
            row.marked = !row.marked;
            if row.marked {
                self.indices.insert(i);
            } else {
                self.indices.remove(&i);
            }
            model.set_row_data(i, row);
        }
    }

    fn clear(&mut self, model: &VecModel<TranscriptLine>) {
        for &i in &self.indices {
            if let Some(mut row) = model.row_data(i) {
                row.marked = false;
                model.set_row_data(i, row);
            }
        }
        self.indices.clear();
    }
}

/// Rebind selection, memory and clipboard actions to the newly opened session.
/// The model covers a prefix of the full export. Its checked flags survive
/// scrolling and the same indices address the sorted utterances.
fn wire_transcript_actions(
    win: &TranscriptWindow,
    model: &Rc<VecModel<TranscriptLine>>,
    utts: Rc<Vec<Utterance>>,
    ru: bool,
) {
    // Reset transient UI state — the window is reused across sessions, so a fresh
    // open must not inherit the prior session's "select all" tick or "copied"
    // flash (the fresh model already starts all-unchecked).
    win.set_all_selected(false);
    win.set_checked_count(0);
    win.set_copied(false);
    win.set_selection_copied(false);
    // G2b — reset the ⭐-mark editor state (the window is reused across sessions; the
    // fresh model already starts all-unmarked).
    win.set_marked_count(0);
    win.set_mark_anchor(-1); // R1.2: fresh open → no stale range anchor
    win.set_capture_pending(false);
    win.set_capture_text(slint::SharedString::default());
    win.set_capture_line_index(-1);
    let copy_timer = Rc::new(slint::Timer::default());
    let marks = Rc::new(RefCell::new(TranscriptMarks::default()));

    // G2b (2026-07-03) — ⭐ MULTI-mark → save, mirroring the tiles: toggle a line's mark,
    // recompute the count, seed the edit buffer when EXACTLY one is marked (trim-before-save).
    {
        let m = model.clone();
        let marks = marks.clone();
        let weak = win.as_weak();
        win.on_toggle_line_marked(move |idx, shift| {
            let Some(w) = weak.upgrade() else { return };
            let Ok(i) = usize::try_from(idx) else { return };
            if i >= m.row_count() {
                return;
            }
            // R1.2: SHIFT+click with a live anchor marks the whole range anchor..=i (adds to the set);
            // a plain click toggles this line + (re)sets the anchor. Mirrors the tiles' P5 logic.
            let shift_anchor = if shift {
                usize::try_from(w.get_mark_anchor()).ok()
            } else {
                None
            }
            .filter(|&a| a < m.row_count());
            if shift_anchor.is_none() {
                w.set_mark_anchor(idx);
            }
            let (count, first) = {
                let mut marks = marks.borrow_mut();
                marks.toggle(&m, i, shift_anchor);
                (marks.indices.len(), marks.indices.first().copied())
            };
            w.set_marked_count(count as i32);
            w.set_capture_pending(false);
            // Preserve an edit while other lines are marked and unmarked.
            let (1, Some(single)) = (count, first) else {
                return;
            };
            if single as i32 == w.get_capture_line_index() {
                return;
            }
            if let Some(row) = m.row_data(single) {
                w.set_capture_text(row.text);
                w.set_capture_line_index(single as i32);
            }
        });
    }
    // «В память (N)»: join every marked line into ONE approved note (N==1 uses the edited
    // buffer), then clear the marks. Same coherent-memory join as the tiles (G2a).
    {
        let m = model.clone();
        let marks = marks.clone();
        let weak = win.as_weak();
        win.on_save_marked(move || {
            let Some(w) = weak.upgrade() else { return };
            let finished = if w.get_marked_count() == 1 {
                super::tile_copy::insert_approved_note(w.get_capture_text().as_str())
            } else {
                let mut joined = String::new();
                for &j in &marks.borrow().indices {
                    if let Some(r) = m.row_data(j) {
                        let line = r.text.as_str().trim();
                        if line.is_empty() {
                            continue;
                        }
                        if !joined.is_empty() {
                            joined.push('\n');
                        }
                        joined.push_str(line);
                    }
                }
                super::tile_copy::insert_approved_note(&joined)
            };
            if !finished {
                return;
            }
            marks.borrow_mut().clear(&m);
            w.set_marked_count(0);
            w.set_capture_line_index(-1);
            w.set_capture_text(slint::SharedString::default());
        });
    }
    {
        let m = model.clone();
        let marks = marks.clone();
        let weak = win.as_weak();
        win.on_clear_marks(move || {
            let Some(w) = weak.upgrade() else { return };
            marks.borrow_mut().clear(&m);
            w.set_marked_count(0);
            w.set_capture_line_index(-1);
            w.set_capture_text(slint::SharedString::default());
        });
    }

    // Right-click text-selection capture (P2): slice the displayed line by the selection's
    // byte offsets → the SAME editor via `capture-pending` (mirrors the tile selection path).
    {
        let m = model.clone();
        let weak = win.as_weak();
        win.on_capture_line_selection(move |idx, a, c| {
            let Some(w) = weak.upgrade() else { return };
            let Ok(i) = usize::try_from(idx) else { return };
            let Some(row) = m.row_data(i) else {
                return;
            };
            let span = super::tile_copy::selected_span(row.text.as_str(), a, c);
            if span.is_empty() {
                return;
            }
            // Selection + ⭐-marks share the one editor — keep them mutually exclusive.
            marks.borrow_mut().clear(&m);
            w.set_marked_count(0);
            w.set_capture_line_index(-1);
            w.set_capture_text(span.into());
            w.set_capture_pending(true);
        });
    }
    {
        let weak = win.as_weak();
        win.on_save_capture(move || {
            let Some(w) = weak.upgrade() else { return };
            // Saving is explicit approval: keep the selected text verbatim.
            if !super::tile_copy::insert_approved_note(w.get_capture_text().as_str()) {
                return;
            }
            w.set_capture_pending(false);
            w.set_capture_text(slint::SharedString::default());
        });
    }
    {
        let weak = win.as_weak();
        win.on_cancel_capture(move || {
            let Some(w) = weak.upgrade() else { return };
            w.set_capture_pending(false);
            w.set_capture_text(slint::SharedString::default());
        });
    }

    // Toggle one line; keep "select all" in sync (ON iff EVERY row is checked).
    {
        let m = model.clone();
        let weak = win.as_weak();
        win.on_toggle_line(move |idx| {
            let Ok(i) = usize::try_from(idx) else { return };
            let Some(mut row) = m.row_data(i) else {
                return;
            };
            row.checked = !row.checked;
            let delta = if row.checked { 1 } else { -1 };
            m.set_row_data(i, row);
            if let Some(w) = weak.upgrade() {
                let count = w.get_checked_count() + delta;
                w.set_checked_count(count);
                w.set_all_selected(count as usize == m.row_count());
                w.set_selection_copied(false);
            }
        });
    }

    // Select / deselect every line.
    {
        let m = model.clone();
        let weak = win.as_weak();
        win.on_toggle_all(move |on| {
            for j in 0..m.row_count() {
                if let Some(mut row) = m.row_data(j) {
                    if row.checked == on {
                        continue;
                    }
                    row.checked = on;
                    m.set_row_data(j, row);
                }
            }
            if let Some(w) = weak.upgrade() {
                w.set_checked_count(if on { m.row_count() as i32 } else { 0 });
                w.set_all_selected(on && m.row_count() != 0);
                w.set_selection_copied(false);
            }
        });
    }

    // Copy ALL lines (selected = None).
    {
        let utts_c = utts.clone();
        let copy_timer = copy_timer.clone();
        let weak = win.as_weak();
        win.on_copy_all_requested(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let with_tc = w.get_with_timecodes();
            let text =
                super::tile_copy::format_transcript_for_copy(&utts_c, None, None, with_tc, ru);
            copy_to_clipboard_and_flash(&w, &text, &copy_timer, false);
        });
    }

    // Only visible rows can be selected.
    {
        let m = model.clone();
        let utts_c = utts;
        let weak = win.as_weak();
        win.on_copy_selected_requested(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let mut sel = std::collections::HashSet::new();
            for j in 0..m.row_count() {
                if m.row_data(j).is_some_and(|r| r.checked) {
                    sel.insert(j);
                }
            }
            if sel.is_empty() {
                copy_to_clipboard_and_flash(&w, "", &copy_timer, true);
                return;
            }
            let with_tc = w.get_with_timecodes();
            let text = super::tile_copy::format_transcript_for_copy(
                &utts_c,
                None,
                Some(&sel),
                with_tc,
                ru,
            );
            copy_to_clipboard_and_flash(&w, &text, &copy_timer, true);
        });
    }
}

/// Index of the line whose timecode contains `pos_ms` (the last line whose start
/// is ≤ pos); -1 before the first line. `transcript_content` sorts by start.
/// Find the upper bound so tied timecodes still select the last matching line.
fn active_line_for_ms(model: &VecModel<TranscriptLine>, pos_ms: i64) -> i32 {
    let (mut lo, mut hi) = (0, model.row_count());
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if model
            .row_data(mid)
            .is_some_and(|row| i64::from(row.start_ms) <= pos_ms)
        {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo as i32 - 1
}

fn refresh_player(w: &TranscriptWindow, model: &VecModel<TranscriptLine>) {
    let Some((progress, pos_ms, total_ms, playing)) = transcript_player::snapshot() else {
        transcript_player::set_poll_running(false);
        return;
    };
    if w.get_progress() != progress {
        w.set_progress(progress);
    }
    if w.get_playing() != playing {
        w.set_playing(playing);
    }
    let time = format!("{} / {}", fmt_offset(pos_ms), fmt_offset(total_ms));
    if w.get_time_text().as_str() != time {
        w.set_time_text(time.into());
    }
    let active = active_line_for_ms(model, pos_ms);
    if w.get_active_line() != active {
        w.set_active_line(active);
    }
    transcript_player::set_poll_running(playing);
}

fn reset_player_controls(win: &TranscriptWindow) {
    win.set_playing(false);
    win.set_progress(0.0);
    win.set_time_text(SharedString::default());
    win.set_playback_status(SharedString::default());
    win.set_active_line(-1);
    win.set_speed_index(0);
    win.set_volume(1.0);
}

pub(super) fn unload_for_storage(slot: &RefCell<Option<TranscriptWindow>>) {
    transcript_player::unload();
    if let Some(win) = slot.borrow().as_ref() {
        reset_player_controls(win);
    }
}

/// Wire the ТЗ2b mini-player: play/pause, click-line → seek+play, seek-bar, and a
/// 200 ms poll pushing position / active-line / play-state into the window.
/// Re-wired on EVERY open with the current session id + model (the window is
/// reused; `open_transcript` already reset any prior session's player). The audio
/// engine lives in the `transcript_player` UI-thread thread-local.
fn wire_transcript_player(
    win: &TranscriptWindow,
    session_id: &str,
    model: &Rc<VecModel<TranscriptLine>>,
    ru: bool,
) {
    let has_audio = overlay_backend::session_audio::session_has_recordings(session_id);
    win.set_has_audio(has_audio);
    win.set_audio_archived(
        !has_audio && overlay_backend::recording_storage::session_has_archive(session_id),
    );
    reset_player_controls(win);
    if !has_audio {
        // Reused window: replace any prior session's player callbacks with no-ops
        // so neither Archive's Play action nor search-jump can play stale audio.
        win.on_toggle_play(|| {});
        win.on_play_line(|_| {});
        win.on_seek_fraction(|_| {});
        win.on_set_speed(|_| {});
        win.on_set_volume(|_| {});
        return;
    }

    // All five actions can be the first one after opening this session.
    let id = session_id.to_owned();
    let weak = win.as_weak();
    let rows = model.clone();
    let apply = move |change_position: bool, action: &dyn Fn()| {
        let Some(w) = weak.upgrade() else { return };
        if !transcript_player::ensure(&id) {
            w.set_playback_status(
                if ru {
                    "Не удалось воспроизвести запись. Проверьте устройство вывода звука."
                } else {
                    "Could not play the recording. Check the audio output device."
                }
                .into(),
            );
            return;
        }
        w.set_playback_status(SharedString::default());
        action();
        // A paused seek has no periodic tick to update the cursor.
        if change_position || w.get_time_text().is_empty() {
            refresh_player(&w, &rows);
        }
    };
    {
        let apply = apply.clone();
        win.on_toggle_play(move || apply(true, &transcript_player::toggle));
    }
    {
        let apply = apply.clone();
        let m = model.clone();
        win.on_play_line(move |idx| {
            let Ok(i) = usize::try_from(idx) else { return };
            let Some(row) = m.row_data(i) else { return };
            apply(true, &|| {
                transcript_player::seek_and_play(i64::from(row.start_ms))
            });
        });
    }
    {
        let apply = apply.clone();
        win.on_seek_fraction(move |fraction| {
            apply(true, &|| transcript_player::seek_fraction(fraction))
        });
    }
    {
        let apply = apply.clone();
        win.on_set_speed(move |s| apply(true, &|| transcript_player::set_speed(s)));
    }
    win.on_set_volume(move |v| apply(false, &|| transcript_player::set_volume(v)));

    // 200 ms position poll → seek-bar / time / active-line / play state.
    let weak = win.as_weak();
    let m = model.clone();
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(200),
        move || {
            if let Some(w) = weak.upgrade() {
                refresh_player(&w, &m);
            } else {
                transcript_player::set_poll_running(false);
            }
        },
    );
    transcript_player::set_poll_timer(timer);
}

/// MEMORY sanity bound on transcript rows built into the model: the FIRST N utterances
/// (chronological). This is NO LONGER an i16 bound — transcript.slint now renders the rows in
/// a VIRTUALIZED `ListView` (only visible rows are instantiated), so the list's height no longer
/// hits the SW-renderer's i16 (32767px) coordinate limit and the whole transcript can show. N is
/// kept only so a runaway session (audio left recording) can't build an unbounded model; 2000
/// covers a multi-hour meeting (~10 utt/min). "Copy all" still exports every line, and the footer
/// discloses any tail beyond N. Taking the FIRST N preserves the model-index == utterance-index
/// invariant that copy-selected / play-line / active-line rely on.
const TRANSCRIPT_DISPLAY_CAP: usize = 2000;

thread_local! {
    // The «Определить говорящих» result-poll timer — held so it outlives the run
    // closure; the timer clears itself on completion (and on window close).
    static DIAR_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    // The model-INSTALL poll timer (V-1). Kept SEPARATE from DIAR_TIMER so a
    // reopen — which drops DIAR_TIMER to re-attach the result poll — can't abort
    // an in-flight model download, and the install poll's self-clear can't drop
    // the result poll. The two flows are mutually exclusive by gating
    // (install ⇄ needs_diar_models, run ⇄ can_diarize), but distinct timers make
    // that independence structural rather than incidental.
    static DIAR_INSTALL_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    // suflyor H2 — the live job's shared slots (worker → UI poll) + its session
    // id, so a window closed + reopened mid-run RE-ATTACHES a poll to the running
    // job instead of spawning a second sidecar. UI-thread-only (like DIAR_TIMER).
    static DIAR_JOB: RefCell<Option<DiarJobHandles>> = const { RefCell::new(None) };
    // V-1 — the live model install's shared result slot (worker → UI poll), so a
    // close+reopen mid-download RE-ATTACHES a poll to the running install instead
    // of spawning a second one. UI-thread-only (like DIAR_JOB).
    static DIAR_INSTALL_JOB: RefCell<Option<DiarInstallSlot>> = const { RefCell::new(None) };
}

/// suflyor H2 — the running diarization job's cross-thread slots. The worker
/// (spawn_blocking) writes them; the UI-thread poll ([`start_diar_poll`]) reads
/// them. Cloned between the run callback, `DIAR_JOB`, and the poll, so a
/// re-attached poll after a close+reopen consumes the SAME job.
#[derive(Clone)]
struct DiarJobHandles {
    /// The terminal outcome (`None` while the job runs).
    slot: Arc<Mutex<Option<Result<Diarization, DiarFailure>>>>,
    /// The latest sidecar step message (taken once by the poll → status line).
    progress: Arc<Mutex<Option<DetectionStep>>>,
    /// The session the job runs for — a re-attached poll paints ONLY when the
    /// window still shows this session (it may have been repurposed mid-run).
    session_id: String,
    engine: DiarEngine,
    cancel: Arc<AtomicBool>,
}

/// V-1 — the running model install's shared result slot. The worker
/// (spawn_blocking) writes the terminal outcome (`None` while it downloads);
/// the UI-thread poll ([`start_diar_install_poll`]) takes it. Cloned between
/// the install callback, `DIAR_INSTALL_JOB`, and the poll, so a re-attached
/// poll after a close+reopen consumes the SAME install.
type DiarInstallSlot = Arc<Mutex<Option<Result<DiarEngine, String>>>>;

/// suflyor H3 — how a finished job failed, so the UI never paints a result that
/// was NOT persisted. `Run` = the sidecar/parse failed (path-safe reason via
/// `diarize::friendly_error`); `Save` = the run succeeded but the catalog write
/// failed (details go to the log ONLY — the store error chain can carry the
/// catalog path, so the shown line is a fixed generic).
enum DiarFailure {
    Run(String),
    Save,
}

fn save_failure(ru: bool) -> &'static str {
    if ru {
        "Не удалось сохранить результат."
    } else {
        "Could not save the result."
    }
}

fn rename_failure(ru: bool) -> &'static str {
    if ru {
        "Не удалось сохранить имя говорящего."
    } else {
        "Could not save the speaker name."
    }
}

fn read_failure(ru: bool) -> &'static str {
    if ru {
        "Не удалось проверить имена говорящих. Откройте встречу заново."
    } else {
        "Could not verify speaker names. Reopen the meeting."
    }
}

fn has_speaker_names(d: &Diarization) -> bool {
    d.speaker_names.values().any(|n| !n.trim().is_empty())
}

fn load_speakers(store: &StoreSlot, session_id: &str) -> Result<Option<Diarization>, ()> {
    lock_store(store)
        .as_ref()
        .ok_or(())?
        .get_diarization(session_id)
        .map_err(|_| ())
}

fn eligible_for_diarization(finished: bool, utts: &[Utterance], system_ms: Option<i64>) -> bool {
    finished
        && system_ms.is_some_and(|ms| ms > 0)
        && utts
            .iter()
            .any(|u| u.source == "system" && u.audio_ms.is_some())
}

fn set_diar_actions(w: &TranscriptWindow, eligible: bool, engine: DiarEngine) {
    w.set_use_nemotron(engine == DiarEngine::Nemotron3);
    let ready = diarize::engine_ready(engine);
    w.set_can_diarize(eligible && ready);
    w.set_needs_diar_models(eligible && !ready);
}

/// The worker publishes before releasing the latch. Observing the release
/// first makes an empty slot unambiguously a failed worker, never a race.
fn poll_completion<T>(slot: &Mutex<Option<T>>, busy: &AtomicBool) -> Poll<Option<T>> {
    if busy.load(Ordering::Acquire) {
        return Poll::Pending;
    }
    Poll::Ready(slot.lock().unwrap_or_else(|p| p.into_inner()).take())
}

fn job_pending() -> bool {
    DIAR_JOB.with(|job| job.borrow().is_some())
        || DIAR_INSTALL_JOB.with(|job| job.borrow().is_some())
}

impl DiarJobHandles {
    fn cancel_for(&self, session_id: &str) {
        if self.session_id == session_id && self.engine == DiarEngine::Nemotron3 {
            self.cancel.store(true, Ordering::Release);
        }
    }
}

/// A distinct colour per speaker id (cycled), vivid enough on light + dark surfaces.
fn speaker_palette(id: i32) -> slint::Color {
    const P: &[(u8, u8, u8)] = &[
        (0x4F, 0x8A, 0xF7),
        (0xE8, 0x6A, 0x5C),
        (0x3F, 0xB0, 0x6B),
        (0xC9, 0x7A, 0xE0),
        (0xE0, 0x9B, 0x3A),
        (0x2E, 0xB5, 0xC0),
        (0xD1, 0x5E, 0x9C),
        (0x8A, 0x8F, 0x3A),
    ];
    let (r, g, b) = P[(id.max(0) as usize) % P.len()];
    slint::Color::from_rgb_u8(r, g, b)
}

/// «Вы» / unattributed colour — neutral grey, distinct from the coloured speakers.
fn neutral_speaker_color() -> slint::Color {
    slint::Color::from_rgb_u8(0x8A, 0x8A, 0x8A)
}

/// Display label for a system speaker: the user's rename, else «Говорящий N».
fn speaker_label(id: i32, names: &std::collections::BTreeMap<i32, String>, ru: bool) -> String {
    names
        .get(&id)
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| {
            format!(
                "{} {}",
                if ru { "Говорящий" } else { "Speaker" },
                i64::from(id) + 1
            )
        })
}

/// Reset every row to the role view («Микрофон»/«Система»); the Slint side uses the
/// theme accent for the colour in role view, so `speaker_color` is left as-is.
fn apply_role_labels(model: &Rc<VecModel<TranscriptLine>>, utts: &[Utterance], ru: bool) {
    for i in 0..model.row_count() {
        let Some(mut row) = model.row_data(i) else {
            continue;
        };
        let mic = utts.get(i).map(|u| u.source == "mic").unwrap_or(false);
        row.speaker = SharedString::from(super::tile_copy::transcript_role_label(mic, ru));
        model.set_row_data(i, row);
    }
}

/// Relabel every row for «По голосам»: mic → «Вы»; a system line → every
/// significantly overlapping speaker (one long STT block can contain a turn change);
/// an unattributed system line → «Система».
fn apply_voice_labels(
    model: &Rc<VecModel<TranscriptLine>>,
    utts: &[Utterance],
    diar: &Diarization,
    ru: bool,
) {
    let align = overlay_backend::diarize::align_all_speakers(utts, &diar.segments);
    for i in 0..model.row_count() {
        let Some(mut row) = model.row_data(i) else {
            continue;
        };
        let mic = utts.get(i).map(|u| u.source == "mic").unwrap_or(false);
        if mic {
            row.speaker = SharedString::from(if ru { "Вы" } else { "You" });
            row.speaker_color = neutral_speaker_color();
        } else if let Some(ids) = align.get(i).filter(|ids| !ids.is_empty()) {
            let labels: Vec<String> = ids
                .iter()
                .map(|id| speaker_label(*id, &diar.speaker_names, ru))
                .collect();
            row.speaker = SharedString::from(labels.join(" + "));
            row.speaker_color = if ids.len() == 1 {
                speaker_palette(ids[0])
            } else {
                neutral_speaker_color()
            };
        } else {
            row.speaker = SharedString::from(super::tile_copy::transcript_role_label(false, ru));
            row.speaker_color = neutral_speaker_color();
        }
        model.set_row_data(i, row);
    }
}

/// The rename-list rows: the display speakers that actually attribute ≥1 system line.
fn speaker_rows(diar: &Diarization, utts: &[Utterance], ru: bool) -> Vec<SpeakerRow> {
    let align = overlay_backend::diarize::align_all_speakers(utts, &diar.segments);
    let mut ids: Vec<i32> = align.into_iter().flatten().collect();
    ids.sort_unstable();
    ids.dedup();
    ids.into_iter()
        .map(|id| SpeakerRow {
            id,
            label: SharedString::from(speaker_label(id, &diar.speaker_names, ru)),
            color: speaker_palette(id),
        })
        .collect()
}

fn set_speaker_list(win: &TranscriptWindow, diar: &Diarization, utts: &[Utterance], ru: bool) {
    let rows = speaker_rows(diar, utts, ru);
    win.set_speakers(ModelRc::from(Rc::new(VecModel::from(rows))));
}

/// The worker persists independently. Reopening its session reattaches the
/// progress display. Other sessions only wait for the global slot to free up.
#[allow(clippy::too_many_arguments)]
fn start_diar_poll(
    weak: slint::Weak<TranscriptWindow>,
    store: StoreSlot,
    diar: Rc<RefCell<Option<Diarization>>>,
    model: Rc<VecModel<TranscriptLine>>,
    utts: Rc<Vec<Utterance>>,
    handles: DiarJobHandles,
    paint_session_id: String,
    eligible: bool,
    ru: bool,
) {
    let poll = slint::Timer::default();
    let same_session = handles.session_id == paint_session_id;
    poll.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(200),
        move || {
            if same_session {
                let step = handles.progress.lock().ok().and_then(|mut p| p.take());
                if let (Some(step), Some(w)) = (step, weak.upgrade()) {
                    w.set_diar_status(step.message(ru).into());
                }
            }
            let Poll::Ready(result) = poll_completion(&handles.slot, &DIAR_BUSY) else {
                return;
            };
            DIAR_TIMER.with(|t| *t.borrow_mut() = None);
            DIAR_JOB.with(|j| *j.borrow_mut() = None);
            let Some(w) = weak.upgrade() else { return };
            w.set_diarizing(false);
            if !same_session {
                set_diar_actions(&w, eligible, diarize::selected_engine());
                return;
            }
            match result {
                Some(Ok(d)) => {
                    // A later rename may already have landed. Only the worker's
                    // confirmed write is a valid fallback if the read fails.
                    let d = load_speakers(&store, &paint_session_id)
                        .ok()
                        .flatten()
                        .unwrap_or(d);
                    apply_voice_labels(&model, &utts, &d, ru);
                    set_speaker_list(&w, &d, &utts, ru);
                    w.set_has_speaker_names(has_speaker_names(&d));
                    *diar.borrow_mut() = Some(d);
                    w.set_has_diarization(true);
                    w.set_by_voice(true);
                    w.set_confirm_rediar(false);
                    w.set_diar_status(SharedString::default());
                }
                Some(Err(DiarFailure::Run(e))) => {
                    w.set_diar_status(diarize::friendly_error_localized(&e, ru).into());
                }
                Some(Err(DiarFailure::Save)) => {
                    w.set_diar_status(save_failure(ru).into());
                }
                None => w.set_diar_status(diarize::friendly_error_localized("", ru).into()),
            }
        },
    );
    DIAR_TIMER.with(|t| *t.borrow_mut() = Some(poll));
}

/// The download is global, but its completion may only enable speaker
/// detection for the session currently shown, with usable system audio.
fn start_diar_install_poll(
    weak: slint::Weak<TranscriptWindow>,
    slot: DiarInstallSlot,
    eligible: bool,
    ru: bool,
) {
    let poll = slint::Timer::default();
    poll.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(300),
        move || {
            let Poll::Ready(result) = poll_completion(&slot, &DIAR_INSTALL_BUSY) else {
                return;
            };
            DIAR_INSTALL_TIMER.with(|t| *t.borrow_mut() = None);
            DIAR_INSTALL_JOB.with(|j| *j.borrow_mut() = None);
            let Some(w) = weak.upgrade() else { return };
            w.set_installing_diar_models(false);
            if !eligible {
                return;
            }
            if let Some(Ok(engine)) = result {
                set_diar_actions(&w, eligible, engine);
                w.set_diar_status(SharedString::default());
            } else {
                w.set_diar_status(
                    if ru {
                        "Не удалось скачать модели."
                    } else {
                        "Could not download speaker models."
                    }
                    .into(),
                );
                log::warn!("diarization model install failed");
            }
        },
    );
    DIAR_INSTALL_TIMER.with(|t| *t.borrow_mut() = Some(poll));
}

#[derive(Default)]
struct TranscriptSearch {
    query: String,
    hits: Vec<usize>,
}

impl TranscriptSearch {
    /// Source and rendered math are fixed until the next open. Extending a
    /// query can only remove matches, even when the query matches rendered math.
    fn edit(&mut self, model: &VecModel<TranscriptLine>, query: &str) -> &[usize] {
        let q = query.trim().to_lowercase();
        if self.query == q {
            return &self.hits;
        }
        let matches = |&i: &usize| {
            let Some(mut row) = model.row_data(i) else {
                return false;
            };
            let matched = !q.is_empty()
                && (row.text.to_lowercase().contains(&q)
                    || (row.display_text != row.text
                        && row.display_text.to_lowercase().contains(&q)));
            if row.matched != matched {
                row.matched = matched;
                model.set_row_data(i, row);
            }
            matched
        };
        if q.is_empty() || (!self.query.is_empty() && q.contains(&self.query)) {
            self.hits.retain(matches);
        } else {
            self.hits.clear();
            self.hits.extend((0..model.row_count()).filter(matches));
        }
        self.query = q;
        &self.hits
    }
}

/// I — next hit index from cursor `cur` (-1 = fresh) stepping `dir` (±1) over `n` hits (n > 0).
/// Fresh: › → 0 (first), ‹ → n-1 (last). Positioned: wrap both ways. Pure — unit-tested.
fn next_hit_index(cur: i32, dir: i32, n: i32) -> i32 {
    if cur < 0 {
        if dir >= 0 {
            0
        } else {
            n - 1
        }
    } else {
        (cur + dir).rem_euclid(n)
    }
}

/// I (2026-07-05, owner top priority) — in-transcript word search. `search-edited` re-flags the
/// matching rows (`matched`) in ONE model pass and collects their indices; `search-jump(±1)` moves a
/// cursor over the hits and reuses the existing `play-line` (seek + play the moment) plus the
/// `scroll-to-line` fn (visual). Per-window state; reset on every (re)open (the window is reused).
fn wire_transcript_search(win: &TranscriptWindow, model: &Rc<VecModel<TranscriptLine>>) {
    win.set_search_query(SharedString::default());
    win.set_search_count(0);
    win.set_search_pos(0);

    let search = Rc::new(RefCell::new(TranscriptSearch::default()));
    let cursor: Rc<std::cell::Cell<i32>> = Rc::new(std::cell::Cell::new(-1));

    {
        let weak = win.as_weak();
        let m = model.clone();
        let search = search.clone();
        let cursor = cursor.clone();
        win.on_search_edited(move |query| {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let count = search.borrow_mut().edit(&m, query.as_str()).len();
            w.set_search_count(count as i32);
            w.set_search_pos(0);
            cursor.set(-1);
        });
    }
    {
        let weak = win.as_weak();
        win.on_search_jump(move |dir| {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let results = search.borrow();
            let n = results.hits.len() as i32;
            if n == 0 {
                return;
            }
            let next = next_hit_index(cursor.get(), dir, n);
            cursor.set(next);
            let row = results.hits[next as usize] as i32;
            drop(results);
            w.set_search_pos(next + 1);
            w.invoke_scroll_to_line(row); // visual (approximate)
            w.invoke_play_line(row); // audio — seek to the moment + play (exact)
        });
    }
}

/// D3 — «По голосам» diarization wiring: the role/voice toggle, the «Определить
/// говорящих» run (worker persists, poll timer repaints), and speaker rename.
/// Relabelling MUTATES the shared line model in place (same rows, only the speaker
/// label + colour), so the copy / player / star wiring stays valid.
#[allow(clippy::too_many_arguments)]
fn wire_transcript_diarization(
    win: &TranscriptWindow,
    store: &StoreSlot,
    rt_handle: &tokio::runtime::Handle,
    session_id: &str,
    session_finished: bool,
    utts_display: Vec<Utterance>,
    model: &Rc<VecModel<TranscriptLine>>,
    ru: bool,
) {
    // A closed window releases only the timers. Reattach any running jobs
    // and read completed work directly from the catalog or model directory.
    DIAR_TIMER.with(|t| *t.borrow_mut() = None);
    DIAR_INSTALL_TIMER.with(|t| *t.borrow_mut() = None);
    let live_job = DIAR_JOB.with(|job| {
        if !DIAR_BUSY.load(Ordering::Acquire) {
            *job.borrow_mut() = None;
        }
        job.borrow().clone()
    });
    let live_install = DIAR_INSTALL_JOB.with(|job| {
        if !DIAR_INSTALL_BUSY.load(Ordering::Acquire) {
            *job.borrow_mut() = None;
        }
        job.borrow().clone()
    });
    let current_job = live_job.as_ref().filter(|job| job.session_id == session_id);
    let other_busy = live_job.is_some() && current_job.is_none();
    let system_ms = overlay_backend::session_audio::system_recording_ms(session_id);
    let session_diarizable = eligible_for_diarization(session_finished, &utts_display, system_ms);
    let engine = current_job
        .map(|job| job.engine)
        .unwrap_or_else(diarize::selected_engine);
    win.set_nemotron_available(overlay_backend::nemotron_diar::supported());
    set_diar_actions(win, session_diarizable && !other_busy, engine);
    win.set_timeline_unreliable(
        session_diarizable && !diarize::timeline_reliable(system_ms, &utts_display),
    );
    win.set_installing_diar_models(session_diarizable && live_install.is_some());
    let stored = load_speakers(store, session_id);
    let read_failed = stored.is_err();
    let diar = Rc::new(RefCell::new(stored.unwrap_or_default()));
    let utts_rc = Rc::new(utts_display);
    win.set_has_diarization(diar.borrow().is_some());
    win.set_has_speaker_names(read_failed || diar.borrow().as_ref().is_some_and(has_speaker_names));
    win.set_confirm_rediar(false);
    win.set_by_voice(false);
    win.set_diarizing(current_job.is_some());
    win.set_diar_status(if current_job.is_some() {
        DetectionStep::Fixed.message(ru).into()
    } else if read_failed {
        read_failure(ru).into()
    } else {
        SharedString::default()
    });
    let default_count = diar
        .borrow()
        .as_ref()
        .map(|d| d.num_speakers.clamp(1, 8) as i32)
        .unwrap_or(0);
    win.set_speaker_count(default_count);
    // Reset the rename list too (the window is reused) — masked while by-voice=false,
    // but defends against a stale prior-session list if the gating ever changes.
    win.set_speakers(ModelRc::from(Rc::new(VecModel::<SpeakerRow>::default())));
    apply_role_labels(model, &utts_rc, ru);

    // suflyor H2 — re-attach the result poll to a job that outlived the window:
    // the worker persists the result itself, and this poll consumes it for the
    // UI (painting only if this session is still the one on screen).
    if let Some(handles) = live_job {
        start_diar_poll(
            win.as_weak(),
            store.clone(),
            diar.clone(),
            model.clone(),
            utts_rc.clone(),
            handles,
            session_id.to_string(),
            session_diarizable,
            ru,
        );
    }
    // V-1 — re-attach the install poll to a download that outlived the window
    // (same lifecycle as above; the worker commits on disk window-independently).
    if let Some(slot) = live_install {
        start_diar_install_poll(win.as_weak(), slot, session_diarizable, ru);
    }

    {
        let weak = win.as_weak();
        win.on_select_diar_engine(move |use_nemotron| {
            let Some(w) = weak.upgrade() else { return };
            if job_pending() {
                return;
            }
            let engine = DiarEngine::from_id(if use_nemotron {
                "nemotron3"
            } else {
                "pyannote"
            });
            if diarize::save_engine(engine).is_err() {
                log::warn!("diarization preference save failed");
                return;
            }
            set_diar_actions(&w, session_diarizable, engine);
            if !read_failed {
                w.set_diar_status(SharedString::default());
            }
        });
    }
    {
        let sid = session_id.to_owned();
        win.on_cancel_diarization(move || {
            DIAR_JOB.with(|job| {
                if let Some(job) = job.borrow().as_ref() {
                    job.cancel_for(&sid);
                }
            });
        });
    }

    // Toggle role ↔ voice.
    {
        let weak = win.as_weak();
        let model_c = model.clone();
        let diar_c = diar.clone();
        let utts_c = utts_rc.clone();
        win.on_toggle_by_voice(move |v| {
            let Some(w) = weak.upgrade() else {
                return;
            };
            if v {
                if let Some(d) = diar_c.borrow().as_ref() {
                    apply_voice_labels(&model_c, &utts_c, d, ru);
                    set_speaker_list(&w, d, &utts_c, ru);
                }
            } else {
                apply_role_labels(&model_c, &utts_c, ru);
            }
            w.set_by_voice(v);
        });
    }

    // Persist every edit without rebuilding the focused speaker input.
    {
        let weak = win.as_weak();
        let store_c = store.clone();
        let diar_c = diar.clone();
        let model_c = model.clone();
        let utts_c = utts_rc.clone();
        let sid = session_id.to_string();
        win.on_rename_speaker(move |id, name| {
            let Some(w) = weak.upgrade() else {
                return;
            };
            if DIAR_JOB.with(|job| job.borrow().as_ref().is_some_and(|j| j.session_id == sid)) {
                return;
            }
            let renamed = {
                let current = diar_c.borrow();
                let Some(d) = current.as_ref() else { return };
                lock_store(&store_c)
                    .as_ref()
                    .and_then(|st| st.rename_displayed_speaker(d, id, name.as_str()).ok())
            };
            let Some(d) = renamed else {
                log::warn!("speaker rename not persisted");
                w.set_diar_status(rename_failure(ru).into());
                return;
            };
            apply_voice_labels(&model_c, &utts_c, &d, ru);
            w.set_has_speaker_names(has_speaker_names(&d));
            *diar_c.borrow_mut() = Some(d);
            if w.get_diar_status().as_str() == rename_failure(ru) {
                w.set_diar_status(SharedString::default());
            }
        });
    }

    // Run diarization: spawn the blocking sidecar off-thread behind the process-
    // global latch (suflyor H2 — one job process-wide; a close+reopen re-attaches
    // instead of spawning a second sidecar). The WORKER persists the result
    // through its own catalog handle (WAL + busy_timeout make that safe) BEFORE
    // releasing the latch, so a completed result survives the window closing and
    // a failed save is never painted as a success (suflyor H3). The UI-thread
    // poll ([`start_diar_poll`]) only consumes the outcome for display.
    {
        let weak = win.as_weak();
        let store_c = store.clone();
        let diar_c = diar.clone();
        let model_c = model.clone();
        let utts_c = utts_rc.clone();
        let rt = rt_handle.clone();
        let sid = session_id.to_string();
        win.on_run_diarization(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            if job_pending() || !session_diarizable {
                return;
            }
            let Some(guard) = try_acquire_busy(&DIAR_BUSY) else {
                return;
            };
            let system_ms = overlay_backend::session_audio::system_recording_ms(&sid);
            if !eligible_for_diarization(session_finished, &utts_c, system_ms) {
                w.set_can_diarize(false);
                w.set_needs_diar_models(false);
                return;
            }
            // Only replace the row the user saw. A failed first read, a newer
            // rename or a changed run requires a fresh opening and confirmation.
            let Ok(expected) = load_speakers(&store_c, &sid) else {
                w.set_diar_status(read_failure(ru).into());
                return;
            };
            if expected.as_ref() != diar_c.borrow().as_ref()
                || (expected.as_ref().is_some_and(has_speaker_names)
                    && !(w.get_has_diarization() && w.get_has_speaker_names()))
            {
                w.set_diar_status(read_failure(ru).into());
                return;
            }
            let engine = DiarEngine::from_id(if w.get_use_nemotron() {
                "nemotron3"
            } else {
                "pyannote"
            });
            if !diarize::engine_ready(engine) {
                return;
            }
            let count = w.get_speaker_count().clamp(0, 8);
            w.set_diarizing(true);
            w.set_diar_status(DetectionStep::Fixed.message(ru).into());

            let handles = DiarJobHandles {
                slot: Arc::new(Mutex::new(None)),
                progress: Arc::new(Mutex::new(None)),
                session_id: sid.clone(),
                engine,
                cancel: Arc::new(AtomicBool::new(false)),
            };
            DIAR_JOB.with(|j| *j.borrow_mut() = Some(handles.clone()));
            {
                let slot_w = handles.slot.clone();
                let progress_w = handles.progress.clone();
                let cancel = handles.cancel.clone();
                let sid_w = sid.clone();
                let utts_owned: Vec<Utterance> = utts_c.as_ref().clone();
                rt.spawn_blocking(move || {
                    // Held until the outcome is posted — on EVERY exit, including
                    // a panic unwinding the sidecar run (RAII; the latch can't be
                    // leaked and wedge the feature until restart).
                    let guard = guard;
                    let outcome = match diarize::detect_speakers(
                        &sid_w,
                        count,
                        engine,
                        &utts_owned,
                        &cancel,
                        &|message| {
                            if let Ok(mut value) = progress_w.lock() {
                                *value = Some(message);
                            }
                        },
                    ) {
                        Ok(_) if cancel.load(Ordering::Acquire) => {
                            Err(DiarFailure::Run("Nemotron canceled".into()))
                        }
                        Ok(d) => {
                            // Persist HERE, off the window: a worker-owned catalog
                            // handle (the archive window does the same). The poll's
                            // Ok arm only paints what this write committed.
                            match open_default_store().and_then(|st| {
                                st.put_diarization_if_unchanged(&d, expected.as_ref())
                            }) {
                                Ok(()) => Ok(d),
                                Err(_) => {
                                    log::warn!("diarization result not persisted");
                                    Err(DiarFailure::Save)
                                }
                            }
                        }
                        Err(e) => {
                            log::warn!("diarization failed");
                            Err(DiarFailure::Run(format!("{e:#}")))
                        }
                    };
                    if let Ok(mut g) = slot_w.lock() {
                        *g = Some(outcome);
                        // Publish and release the latch while still holding the
                        // slot lock: the poll cannot consume a terminal result
                        // and race a final, still-busy latch state.
                        drop(guard);
                    }
                });
            }
            start_diar_poll(
                weak.clone(),
                store_c.clone(),
                diar_c.clone(),
                model_c.clone(),
                utts_c.clone(),
                handles,
                sid.clone(),
                session_diarizable,
                ru,
            );
        });
    }

    // V-1 — install the diarization models off-thread behind the process-global
    // latch (the download outlives the window; a close+reopen re-attaches the
    // poll via DIAR_INSTALL_JOB instead of spawning a second `install_models`
    // on the same .download/staging/live files). The WORKER only downloads —
    // the models commit on disk window-independently — and the UI-thread poll
    // ([`start_diar_install_poll`]) consumes the outcome for display.
    {
        let weak = win.as_weak();
        let rt = rt_handle.clone();
        win.on_install_diar_models(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            if job_pending() || !session_diarizable {
                return;
            }
            let Some(guard) = try_acquire_busy(&DIAR_INSTALL_BUSY) else {
                return;
            };
            w.set_installing_diar_models(true);
            w.set_diar_status(SharedString::default());

            let engine = DiarEngine::from_id(if w.get_use_nemotron() {
                "nemotron3"
            } else {
                "pyannote"
            });
            let slot: DiarInstallSlot = Arc::new(Mutex::new(None));
            DIAR_INSTALL_JOB.with(|j| *j.borrow_mut() = Some(slot.clone()));
            {
                let slot_w = slot.clone();
                rt.spawn_blocking(move || {
                    // Held until the outcome is posted — on EVERY exit, including
                    // a panic unwinding the download (RAII; the latch can't be
                    // leaked and wedge the feature until restart).
                    let guard = guard;
                    let cancel = AtomicBool::new(false);
                    // ponytail: no per-file progress marshalling — the button's
                    // "Downloading…" state is enough for a one-time ~30 MB fetch.
                    let r = overlay_backend::diarize::install_engine(engine, &cancel, &|_| {})
                        .map(|()| engine)
                        .map_err(|e| format!("{e:#}"));
                    if let Ok(mut g) = slot_w.lock() {
                        *g = Some(r);
                        // Keep result publication + latch release ordered for
                        // the poll (same contract as the diarization worker).
                        drop(guard);
                    }
                });
            }
            start_diar_install_poll(weak.clone(), slot, session_diarizable, ru);
        });
    }
}

/// Compute legacy offsets before sorting. Keep real audio offsets separate
/// for speaker attribution, and freeze display offsets in the clipboard copy
/// so it never re-derives a timestamp from the wrong preceding utterance.
fn transcript_content(
    utts: &[Utterance],
    session_start: Option<i64>,
    ru: bool,
) -> (Vec<TranscriptLine>, Vec<Utterance>, Vec<Utterance>) {
    let mut indexed: Vec<_> = utts
        .iter()
        .enumerate()
        .map(|(i, u)| {
            (
                overlay_backend::session_audio::line_start_offset_ms(utts, i, session_start),
                u,
            )
        })
        .collect();
    indexed.sort_by_key(|(off, _)| off.unwrap_or(0));
    let mut lines = Vec::with_capacity(indexed.len().min(TRANSCRIPT_DISPLAY_CAP));
    let mut displayed = Vec::with_capacity(lines.capacity());
    let mut export = Vec::with_capacity(indexed.len());
    for (off, u) in indexed {
        let mut copy = u.clone();
        copy.audio_ms = off;
        export.push(copy);
        if lines.len() >= TRANSCRIPT_DISPLAY_CAP {
            continue;
        }
        displayed.push(u.clone());
        let text = overlay_backend::text::collapse_ws(&u.text);
        lines.push(TranscriptLine {
            offset_label: off.map(fmt_offset).unwrap_or_default().into(),
            speaker: super::tile_copy::transcript_role_label(u.source == "mic", ru).into(),
            // The theme supplies the role colour until apply_voice_labels runs.
            speaker_color: slint::Color::from_rgb_u8(0, 0, 0),
            display_text: slint_replay::math_display::normalize_math_display(&text).into(),
            text: text.into(),
            checked: false,
            marked: false,
            start_ms: i32::try_from(off.unwrap_or(0)).unwrap_or(i32::MAX),
            matched: false,
        });
    }
    (lines, displayed, export)
}

/// Open a READ-ONLY structured transcript window for a session (ТЗ1). Reuses the
/// slot if already open; otherwise builds the per-line model from the session's
/// utterances and presents the window stealth-aware. The model is (re)built on
/// EVERY open so a reused window never shows a prior session.
pub(in super::super) fn open_transcript(
    slot: &Rc<RefCell<Option<TranscriptWindow>>>,
    session: Option<&Session>,
    utts: &[Utterance],
    store: &StoreSlot,
    rt_handle: &tokio::runtime::Handle,
    ru: bool,
) {
    // Build the model once — shared by the reuse + first-open paths.
    let session_start = session.and_then(|s| s.started_at_ms).filter(|&ms| ms > 0);
    // D3 — a finished session is a precondition to diarize (a live session's WAV is
    // unfinalized). `crashed`/`active` sessions can't.
    let session_finished = session.map(|s| s.status == "completed").unwrap_or(false);
    let heading = session
        .map(|s| session_title(s.started_at_ms, &s.id, ru))
        .unwrap_or_default();
    let (lines, displayed, export) = transcript_content(utts, session_start, ru);
    let overflow = i32::try_from(utts.len() - lines.len()).unwrap_or(i32::MAX);
    let session_id = session.map(|s| s.id.clone()).unwrap_or_default();
    // Drop any prior session's player + poll timer — the window is reused, so a
    // fresh open must not keep the previous session's audio playing (ТЗ2b).
    transcript_player::reset();

    let populate = |win: &TranscriptWindow| {
        win.set_heading(SharedString::from(heading));
        win.set_empty(utts.is_empty());
        let model = Rc::new(VecModel::from(lines));
        win.set_lines(ModelRc::from(model.clone()));
        win.set_overflow_count(overflow);
        wire_transcript_actions(win, &model, Rc::new(export), ru);
        wire_transcript_player(win, &session_id, &model, ru);
        wire_transcript_search(win, &model);
        wire_transcript_diarization(
            win,
            store,
            rt_handle,
            &session_id,
            session_finished,
            displayed,
            &model,
            ru,
        );
    };

    // Reuse if already open — repopulate (a reused window must show THIS session)
    // and re-focus via the borrowed strong handle. Slint handles are NOT `Clone`,
    // so the single strong handle stays in the slot and closures use weak handles.
    if let Some(win) = slot.borrow().as_ref() {
        win.global::<ui::Theme>()
            .set_scheme(clamp_scheme(global_scheme()));
        populate(win);
        let _ = win.show();
        if let Ok(hwnd) = grab_hwnd(win.window()) {
            focus_window(hwnd);
        }
        return;
    }

    // First open: create, populate, wire (weak closures), present, then store.
    let win = match TranscriptWindow::new() {
        Ok(w) => w,
        Err(e) => {
            eprintln!("[overlay-host] TranscriptWindow::new failed: {e}");
            return;
        }
    };
    win.global::<ui::Theme>()
        .set_scheme(clamp_scheme(global_scheme()));
    win.global::<ui::Platform>()
        .set_is_macos(cfg!(target_os = "macos"));
    populate(&win);

    {
        let slot_c = slot.clone();
        let weak = win.as_weak();
        win.on_close_requested(move || {
            transcript_player::reset(); // stop audio + poll timer when the window closes
                                        // suflyor H2 / V-1 — dropping the polls only stops the cosmetic
                                        // consumption: a running job holds its process-global latch, lands
                                        // the outcome window-independently (the diar worker persists from
                                        // its own catalog handle; the install commits on disk), and a
                                        // reopen re-attaches a poll via DIAR_JOB / DIAR_INSTALL_JOB — so
                                        // closing neither loses the result nor frees the latch for a
                                        // second worker.
            DIAR_TIMER.with(|t| *t.borrow_mut() = None);
            DIAR_INSTALL_TIMER.with(|t| *t.borrow_mut() = None);
            if let Some(w) = weak.upgrade() {
                let _ = w.hide();
            }
            *slot_c.borrow_mut() = None;
        });
    }
    wire_aux_drag!(win);
    present_window_stealth_aware(&win, decorate_and_focus);
    *slot.borrow_mut() = Some(win);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    fn long_transcript() -> VecModel<TranscriptLine> {
        (0..TRANSCRIPT_DISPLAY_CAP)
            .map(|i| TranscriptLine {
                // Duplicate timecodes are common with simultaneous sources.
                start_ms: (i as i32 / 2 + 1) * 1000,
                text: if i % 10 == 0 {
                    "Budget review"
                } else {
                    "Discussion"
                }
                .into(),
                ..TranscriptLine::default()
            })
            .collect()
    }

    #[cfg(not(feature = "remote-ui"))]
    #[test]
    fn transcript_copy_selection_tracks_real_rows_and_resets_on_reopen() {
        i_slint_backend_testing::init_no_event_loop();
        let win = TranscriptWindow::new().unwrap();
        let model = Rc::new(VecModel::from(vec![TranscriptLine::default(); 2]));
        wire_transcript_actions(&win, &model, Rc::new(Vec::new()), false);
        assert_eq!(win.get_checked_count(), 0);
        win.invoke_toggle_line(-1);
        win.invoke_toggle_line(2);
        assert_eq!(win.get_checked_count(), 0);
        win.invoke_toggle_line(1);
        assert_eq!(win.get_checked_count(), 1);
        assert!(!win.get_all_selected());
        win.invoke_toggle_line(0);
        assert!(win.get_all_selected());
        win.invoke_toggle_all(false);
        assert_eq!(win.get_checked_count(), 0);
        win.invoke_toggle_all(true);
        win.invoke_toggle_all(true);
        assert_eq!(win.get_checked_count(), 2);
        win.set_selection_copied(true);
        win.invoke_toggle_line(1);
        assert_eq!(win.get_checked_count(), 1);
        assert!(!win.get_selection_copied());
        assert!(!win.get_all_selected());
        let next = Rc::new(VecModel::from(vec![TranscriptLine::default()]));
        wire_transcript_actions(&win, &next, Rc::new(Vec::new()), true);
        assert_eq!(win.get_checked_count(), 0);
        assert!(!win.get_copied());
        assert!(!win.get_selection_copied());
    }

    #[test]
    fn cpu_cycle_playback_finds_last_tied_line_even_after_backward_seek() {
        fn previous(model: &VecModel<TranscriptLine>, pos: i64) -> i32 {
            model
                .iter()
                .take_while(|r| i64::from(r.start_ms) <= pos)
                .count() as i32
                - 1
        }
        let model = long_transcript();
        assert_eq!(active_line_for_ms(&VecModel::default(), 0), -1);
        for pos in [-1, 0, 999, 1000, 999_999, i64::MAX, 2000, 1999] {
            assert_eq!(active_line_for_ms(&model, pos), previous(&model, pos));
        }
        if std::env::var_os("SUFLYOR_PERF").is_some() {
            use std::hint::black_box;
            for binary in [false, true] {
                let start = std::time::Instant::now();
                for pos in (0..=1_000_000).step_by(500) {
                    let model = black_box(&model);
                    black_box(if binary {
                        active_line_for_ms(model, pos)
                    } else {
                        previous(model, pos)
                    });
                }
                eprintln!(
                    "cpu_cycle_playback binary={binary} positions=2001 elapsed_us={}",
                    start.elapsed().as_micros()
                );
            }
        }
    }

    #[test]
    fn cpu_cycle_transcript_marks_preserve_ranges_and_reading_order() {
        let model = long_transcript();
        let mut marks = TranscriptMarks::default();
        marks.toggle(&model, 100, None);
        marks.toggle(&model, 98, Some(100));
        marks.toggle(&model, 102, Some(100));
        marks.toggle(&model, 100, None);
        assert_eq!(
            marks.indices.iter().copied().collect::<Vec<_>>(),
            [98, 99, 101, 102]
        );
        assert!(model
            .iter()
            .enumerate()
            .all(|(i, row)| row.marked == marks.indices.contains(&i)));
        marks.clear(&model);
        assert!(marks.indices.is_empty());
        assert!(model.iter().all(|row| !row.marked));
        if std::env::var_os("SUFLYOR_PERF").is_some() {
            use std::hint::black_box;
            for indexed in [false, true] {
                let start = std::time::Instant::now();
                for i in 0..500 {
                    let index = i / 2;
                    if indexed {
                        marks.toggle(&model, index, None);
                        black_box((marks.indices.len(), marks.indices.first().copied()));
                    } else {
                        let mut row = model.row_data(index).unwrap();
                        row.marked = !row.marked;
                        model.set_row_data(index, row);
                        let mut count = 0;
                        let mut last = None;
                        for n in 0..model.row_count() {
                            if model.row_data(n).unwrap().marked {
                                count += 1;
                                last = Some(n);
                            }
                        }
                        black_box((count, last));
                    }
                }
                eprintln!(
                    "cpu_cycle_marks indexed={indexed} clicks=500 elapsed_us={}",
                    start.elapsed().as_micros()
                );
            }
        }
    }

    #[test]
    fn cpu_cycle_transcript_search_narrows_and_expands_without_stale_rows() {
        let model = long_transcript();
        let mut search = TranscriptSearch::default();
        for q in [
            "B", "bU", "BU ", "budget", "budget r", "budget s", "u", "i", "",
        ] {
            let expected = model
                .iter()
                .enumerate()
                .filter_map(|(i, row)| {
                    (!q.trim().is_empty()
                        && row.text.to_lowercase().contains(&q.trim().to_lowercase()))
                    .then_some(i)
                })
                .collect::<Vec<_>>();
            assert_eq!(search.edit(&model, q), expected);
            assert!(model
                .iter()
                .enumerate()
                .all(|(i, row)| row.matched == expected.binary_search(&i).is_ok()));
        }
        if std::env::var_os("SUFLYOR_PERF").is_some() {
            for narrow in [false, true] {
                let start = std::time::Instant::now();
                for _ in 0..30 {
                    for q in [
                        "b",
                        "bu",
                        "bud",
                        "budg",
                        "budge",
                        "budget",
                        "budget r",
                        "budget re",
                    ] {
                        if !narrow {
                            search.query.clear();
                        }
                        std::hint::black_box(search.edit(&model, q));
                    }
                }
                eprintln!(
                    "cpu_cycle_search narrow={narrow} edits=240 elapsed_us={}",
                    start.elapsed().as_micros()
                );
            }
        }
    }

    #[test]
    fn transcript_role_labels_follow_ui_language() {
        let utts: Vec<_> = ["mic", "system"]
            .into_iter()
            .map(|source| Utterance {
                session_id: "s".into(),
                unix_ms: 1000,
                source: source.into(),
                text: "hello".into(),
                audio_ms: Some(0),
            })
            .collect();
        let model = Rc::new(VecModel::from(vec![
            TranscriptLine::default(),
            TranscriptLine::default(),
        ]));
        let diar = Diarization {
            session_id: "s".into(),
            created_at_ms: 0,
            num_speakers: 0,
            model_id: "test".into(),
            segments: Vec::new(),
            speaker_names: std::collections::BTreeMap::new(),
        };
        for (ru, mic, system, user) in [
            (true, "Микрофон", "Система", "Вы"),
            (false, "Microphone", "System", "You"),
        ] {
            apply_role_labels(&model, &utts, ru);
            assert_eq!(model.row_data(0).unwrap().speaker.as_str(), mic);
            assert_eq!(model.row_data(1).unwrap().speaker.as_str(), system);
            apply_voice_labels(&model, &utts, &diar, ru);
            assert_eq!(model.row_data(0).unwrap().speaker.as_str(), user);
            assert_eq!(model.row_data(1).unwrap().speaker.as_str(), system);
            apply_role_labels(&model, &utts, ru);
            assert_eq!(model.row_data(0).unwrap().speaker.as_str(), mic);
        }
    }

    #[test]
    fn speaker_names_and_labels_follow_the_open_window() {
        let audio = vec![Utterance {
            session_id: "first".into(),
            unix_ms: 0,
            source: "system".into(),
            text: String::new(),
            audio_ms: Some(0),
        }];
        let mut d = Diarization {
            session_id: "first".into(),
            created_at_ms: 0,
            num_speakers: 1,
            model_id: "test".into(),
            segments: vec![overlay_backend::persistence::DiarSegment {
                start_ms: 0,
                end_ms: 1_000,
                speaker: 0,
            }],
            speaker_names: Default::default(),
        };
        assert!(!eligible_for_diarization(false, &audio, Some(3000)));
        assert!(!eligible_for_diarization(true, &audio, None));
        assert!(!eligible_for_diarization(true, &audio, Some(0)));
        assert!(!eligible_for_diarization(true, &[], Some(3000)));
        assert!(eligible_for_diarization(true, &audio, Some(3000)));
        assert_eq!(
            speaker_rows(&d, &audio, false)[0].label.as_str(),
            "Speaker 1"
        );
        assert_eq!(
            speaker_rows(&d, &audio, true)[0].label.as_str(),
            "Говорящий 1"
        );
        assert!(!has_speaker_names(&d));
        d.speaker_names.insert(0, "Alex".into());
        assert!(has_speaker_names(&d));
        assert_eq!(speaker_rows(&d, &audio, true)[0].label.as_str(), "Alex");
    }

    #[test]
    fn completion_and_cancel_are_bound_to_the_published_job() {
        let busy = AtomicBool::new(true);
        let slot = Mutex::new(None);
        assert_eq!(poll_completion(&slot, &busy), Poll::Pending);
        *slot.lock().unwrap() = Some(42);
        assert_eq!(poll_completion(&slot, &busy), Poll::Pending);
        busy.store(false, Ordering::Release);
        assert_eq!(poll_completion(&slot, &busy), Poll::Ready(Some(42)));
        assert_eq!(poll_completion(&slot, &busy), Poll::Ready(None));
        let job = DiarJobHandles {
            slot: Arc::new(Mutex::new(None)),
            progress: Arc::new(Mutex::new(None)),
            session_id: "A".into(),
            engine: DiarEngine::Nemotron3,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        job.cancel_for("B");
        assert!(!job.cancel.load(Ordering::Acquire));
        job.cancel_for("A");
        assert!(job.cancel.load(Ordering::Acquire));
    }

    /// Pins the one-job contract on a private atomic, so parallel tests never
    /// touch either process-global latch.
    #[test]
    fn diar_latch_is_a_single_job_gate() {
        let latch = AtomicBool::new(false);

        let g1 = try_acquire_busy(&latch);
        assert!(g1.is_some(), "first acquire on a free latch must succeed");
        assert!(latch.load(Ordering::Acquire));

        let g2 = try_acquire_busy(&latch);
        assert!(g2.is_none(), "a second acquire while held must fail");
        assert!(
            latch.load(Ordering::Acquire),
            "a FAILED acquire must NOT free the held latch (then vs then_some)"
        );

        drop(g1);
        assert!(
            !latch.load(Ordering::Acquire),
            "dropping the guard releases the latch"
        );

        let g3 = try_acquire_busy(&latch);
        assert!(g3.is_some(), "the latch is reusable after release");
        assert!(latch.load(Ordering::Acquire));
        drop(g3);
        assert!(!latch.load(Ordering::Acquire));
    }

    #[test]
    fn diar_failure_messages_are_distinct_and_non_empty() {
        for ru in [true, false] {
            assert!(!save_failure(ru).trim().is_empty());
            assert!(!rename_failure(ru).trim().is_empty());
            assert_ne!(save_failure(ru), rename_failure(ru));
            assert_ne!(read_failure(ru), rename_failure(ru));
        }
    }

    #[test]
    fn transcript_search_hits_case_insensitive_incl_cyrillic() {
        let texts = VecModel::from(
            [
                "Обсудили бюджет на квартал",
                "Потом про найм",
                "Вернулись к БЮДЖЕТУ и срокам",
                r"$\alpha$",
            ]
            .into_iter()
            .map(|text| TranscriptLine {
                text: text.into(),
                display_text: slint_replay::math_display::normalize_math_display(text).into(),
                ..TranscriptLine::default()
            })
            .collect::<Vec<_>>(),
        );
        let mut search = TranscriptSearch::default();
        assert_eq!(search.edit(&texts, "α"), [3]);
        assert!(texts.row_data(3).unwrap().matched);
        assert_eq!(search.edit(&texts, r"\alpha"), [3]);
        // Case-insensitive substring; Cyrillic folds → rows 0 and 2 match «бюджет».
        assert_eq!(search.edit(&texts, "бюджет"), [0, 2]);
        assert_eq!(search.edit(&texts, "бюджету"), [2]);
        assert!(!texts.row_data(0).unwrap().matched);
        assert_eq!(search.edit(&texts, "бюдж"), [0, 2]);
        assert_eq!(search.edit(&texts, "  НАЙМ  "), [1]);
        assert!(search.edit(&texts, "   ").is_empty());
        assert!(texts.iter().all(|row| !row.matched));
        assert!(search.edit(&texts, "xyz").is_empty());
    }

    #[test]
    fn transcript_sorts_before_capping_and_exports_every_line() {
        let mut utts = (0..=TRANSCRIPT_DISPLAY_CAP)
            .map(|i| Utterance {
                session_id: "s".into(),
                unix_ms: (i as i64 + 10) * 1000,
                source: "system".into(),
                text: format!("row {i}"),
                audio_ms: Some((i as i64 + 10) * 1000),
            })
            .collect::<Vec<_>>();
        utts[1].audio_ms = None;
        utts.last_mut().unwrap().audio_ms = Some(0);
        let (lines, displayed, export) = transcript_content(&utts, Some(1_000), false);
        assert_eq!(lines.len(), TRANSCRIPT_DISPLAY_CAP);
        assert_eq!(displayed.len(), lines.len());
        assert_eq!(lines[0].text.as_str(), "row 2000");
        assert_eq!(lines[1].offset_label.as_str(), "00:09");
        assert_eq!(displayed[1].audio_ms, None);
        let all = tile_copy::format_transcript_for_copy(&export, None, None, true, false);
        assert_eq!(all.lines().count(), utts.len());
        assert!(all.ends_with("System: row 1999"));
        let selected = std::collections::HashSet::from([0, 1]);
        let copied =
            tile_copy::format_transcript_for_copy(&export, None, Some(&selected), true, false);
        assert_eq!(copied, "[00:00] System: row 2000\n[00:09] System: row 1");
    }

    #[test]
    fn next_hit_index_fresh_and_wrap() {
        // Fresh (cur -1): › → first (0), ‹ → last (n-1) — NOT n-2.
        assert_eq!(next_hit_index(-1, 1, 5), 0);
        assert_eq!(next_hit_index(-1, -1, 5), 4);
        // Positioned: step forward/back.
        assert_eq!(next_hit_index(0, 1, 5), 1);
        assert_eq!(next_hit_index(2, -1, 5), 1);
        // Wrap both ends.
        assert_eq!(next_hit_index(4, 1, 5), 0);
        assert_eq!(next_hit_index(0, -1, 5), 4);
        // Single hit — every move stays on 0.
        assert_eq!(next_hit_index(-1, -1, 1), 0);
        assert_eq!(next_hit_index(0, 1, 1), 0);
    }

    #[test]
    fn fmt_offset_mm_ss_and_h_mm_ss() {
        assert_eq!(fmt_offset(0), "00:00");
        assert_eq!(fmt_offset(135_000), "02:15");
        assert_eq!(fmt_offset(3_661_000), "1:01:01");
        assert_eq!(fmt_offset(-5), "00:00"); // negative clamps
    }
}
