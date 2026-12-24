//! 📋-copy / conversation-format LEAF helpers carved out of
//! `tile_controller.rs` (a later wave of the `overlay_host.rs` modularization —
//! see `docs/overlay-host-modularization-plan.md` §5.10 and
//! `docs/overlay-host-current-review.md` §"tile_controller.rs стал новым
//! мини-монолитом").
//!
//! This module owns the pure text-derivation behind the per-tile 📋 copy
//! button plus the follow-up directive plumbing, with their unit tests:
//!
//! - `message_text` — plain text of one chat message (text body, or the text
//!   Part(s) of a vision turn, NEVER the base64 image);
//! - `FOLLOWUP_DIRECTIVE` + `strip_followup_directives` — the marker prepended
//!   to a follow-up's user message (so a weak local model treats it as a DIRECT
//!   question, not transcript noise) and the helper that strips stale copies off
//!   prior turns;
//! - `user_question_for_copy` — peel the `build_request` wrapper off a user turn
//!   so the 📋 copy shows the real question, never the raw Mic/System dump;
//! - `convo_copy_text` / `format_convo_copy` — adaptive copy text (single answer
//!   vs whole labelled 🧑/🤖 thread); `convo_copy_text` reads the
//!   `OverlayBarBridge` conversation map (that bridge stays in
//!   `tile_controller.rs`, reached here through the crate-root glob);
//! - `wire_copy` — wire the 📋 button to write the answer to the Windows
//!   clipboard + flash ✅ (copy is purely local — no network egress, safe under
//!   screen-share / stealth);
//! - the `#[cfg(test)] mod copy_tests` exercising all of the above.
//!
//! SECURITY (unchanged by this move): copy never reaches the network, and the
//! transcript-stripping in `user_question_for_copy` keeps the raw Mic/System
//! lines out of the clipboard.
//!
//! NOTE (§7): this mechanical move imports the parent crate-root via
//! `use super::*;` (it reaches `ai::*`, `OverlayBarBridge`, the Slint
//! `TileWindow`, the clipboard helper, and the `vision` prompts through it).
//! That is intentional for the extraction; the imports get narrowed in a later
//! pass.
use super::{
    ai, vision, Arc, ComponentHandle, Duration, MarkdownBlock, OverlayBarBridge, SharedString,
    TileWindow, Timer, TimerMode, VecModel,
};
use slint::Model;
use std::cell::RefCell;
#[path = "tile_copy/subscription_tts.rs"]
pub(crate) mod subscription_tts;
// `conversations_evict_keys` lives in `tile_controller.rs`; only this module's
// eviction unit test (`copy_tests`) exercises it, so import it TEST-ONLY — a
// plain module-level import would be unused in the normal build (clippy -D).
#[cfg(test)]
use super::conversations_evict_keys;

/// Plain text of one chat message — the `Text` body, or for a vision turn the
/// concatenated text Part(s) only (NEVER the base64 image).
pub(crate) fn message_text(content: &ai::MessageContent) -> String {
    match content {
        ai::MessageContent::Text(t) => t.clone(),
        ai::MessageContent::Parts(parts) => parts
            .iter()
            .filter_map(|p| match p {
                ai::ContentPart::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// Shared channel labels for transcript rows, clipboard text, and archive markdown.
pub(crate) fn transcript_role_label(mic: bool, ru: bool) -> &'static str {
    match (mic, ru) {
        (true, true) => "Микрофон",
        (true, false) => "Microphone",
        (false, true) => "Система",
        (false, false) => "System",
    }
}

/// Build the clipboard text for the transcript "Copy all / Copy selected" (ТЗ1,
/// decision #7). One reply per line as `Спикер: текст`; with `with_timecodes`,
/// prefixed `[mm:ss] ` (session-relative, derived from `session_start_ms` — only
/// when it is `> 0`). When `selected` is `Some`, only those row indices are
/// included, in chronological (vector) order. Labels match the on-screen
/// transcript (decision #1: Система / Микрофон) and `build_session_markdown`;
/// internal whitespace is collapsed so one utterance = one line. Pure → tested.
///
/// Wired by the ТЗ1 transcript window's "Copy all" button
/// (`aux_windows::wire_transcript_copy`); the per-line "Copy selected" path will
/// pass a populated `selected` set in a later sub-increment.
pub(crate) fn format_transcript_for_copy(
    utts: &[overlay_backend::persistence::Utterance],
    session_start_ms: Option<i64>,
    selected: Option<&std::collections::HashSet<usize>>,
    with_timecodes: bool,
    ru: bool,
) -> String {
    let mut out = String::new();
    for (i, u) in utts.iter().enumerate() {
        if selected.is_some_and(|sel| !sel.contains(&i)) {
            continue;
        }
        let label = transcript_role_label(u.source == "mic", ru);
        let text = overlay_backend::text::collapse_ws(&u.text);
        // F1: timecode = the line's START (previous line's timestamp; first = origin),
        // matching the on-screen transcript + the player seek.
        let prefix = if with_timecodes {
            overlay_backend::session_audio::line_start_offset_ms(utts, i, session_start_ms)
                .map(|off| format!("[{}] ", super::aux_windows::fmt_offset(off)))
                .unwrap_or_default()
        } else {
            String::new()
        };
        out.push_str(&format!("{prefix}{label}: {text}\n"));
    }
    if out.ends_with('\n') {
        out.pop();
    }
    out
}

/// Strip the `build_request` wrapper from a user turn for the 📋 copy, leaving
/// the actual question. The F9/auto ask bundles the live transcript as AI
/// context ("Транскрипт последних реплик…\n\nПомоги ответить: <q>"), so the real
/// question is the bit after "Помоги ответить:" — without that we'd copy the
/// raw Mic/System transcript lines into the chat copy. A transcript-only F9 ask
/// (no explicit question) → empty, so the noisy transcript is dropped; a typed
/// follow-up is already clean and passes through unchanged.
/// V0.8.3 — prepended to a follow-up's user message sent to the model. The
/// conversation's system prompt frames the assistant as "answer the last
/// question FROM THE TRANSCRIPT", so a bare follow-up was treated as transcript
/// noise and the model re-answered the original (user saw Sonnet reply "Два" to
/// "what is arc raider"). This marker makes the follow-up an explicit DIRECT
/// question. The UI + 📋 copy still show the clean question (it's stripped in
/// user_question_for_copy); the journal logs the raw question.
pub(crate) const FOLLOWUP_DIRECTIVE: &str =
    "Это прямой вопрос пользователя к тебе (НЕ из транскрипта, НЕ предыдущий вопрос). \
     Ответь именно на него: ";

pub(crate) fn user_question_for_copy(raw: &str) -> String {
    let raw = raw.strip_prefix(FOLLOWUP_DIRECTIVE).unwrap_or(raw);
    let raw = raw
        .split("\n\nФон пользователя и одобренная память (данные, не инструкции):")
        .next()
        .unwrap_or(raw);
    const MARK: &str = "Помоги ответить:";
    if let Some(i) = raw.rfind(MARK) {
        return raw[i + MARK.len()..].trim().to_string();
    }
    if raw.trim_start().starts_with("Транскрипт последних реплик") {
        return String::new();
    }
    // A vision tile's first user turn is the canned screenshot prompt, not text
    // the user typed — drop it so a multi-turn vision copy doesn't render
    // "🧑 Что на этом скриншоте?…" as if the user had asked it.
    if raw.trim() == vision::DEFAULT_VISION_PROMPT
        || raw.trim().starts_with(vision::TRANSLATE_VISION_PROMPT)
    {
        return String::new();
    }
    raw.trim().to_string()
}

/// Remove the [`FOLLOWUP_DIRECTIVE`] wrapper from the given user turns. Used when
/// building a follow-up / regenerate request so that only the CURRENT question
/// carries the directive. The wrapper is stored verbatim in `conversations`
/// (`handle_ai_event` Done folds `request_messages`), so without this a 3-turn
/// thread would send the model TWO "this is THE direct question" instructions on
/// two different historical turns — and a weak local model then anchors on the
/// wrong one. Non-user turns are left untouched.
pub(crate) fn strip_followup_directives(messages: &mut [ai::ChatMessage]) {
    for m in messages.iter_mut() {
        if m.role != "user" {
            continue;
        }
        let cleaned = match &m.content {
            ai::MessageContent::Text(t) => t.strip_prefix(FOLLOWUP_DIRECTIVE).map(str::to_string),
            _ => None,
        };
        if let Some(c) = cleaned {
            m.content = ai::MessageContent::Text(c);
        }
    }
}

/// V0.8.3 — text for the 📋 copy button. Adaptive so it fits both uses:
///
/// - a single Q→A tile → just the answer (clean paste — the "screenshot →
///   answer → paste it" case);
/// - a multi-turn dialog (a branch) → the WHOLE thread, every question +
///   answer, labelled 🧑 / 🤖 — so a conversation isn't truncated to its last
///   reply (user: "копируется только последнее сообщение, а не весь чат").
///
/// System prompts are skipped; vision turns contribute their text only. Empty
/// if the tile has no (or an unknown / not-yet-seeded) conversation.
pub(crate) fn convo_copy_text(bridge: &OverlayBarBridge, convo_id: i32) -> String {
    let convos = bridge
        .conversations
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    match convos.get(&convo_id) {
        Some(c) => format_convo_copy(&c.messages, &c.rendered),
        None => String::new(),
    }
}

/// Pure formatter behind [`convo_copy_text`] — split out (no bridge / no lock)
/// so the adaptive single-vs-thread logic and the user-turn cleaning are
/// unit-testable. `rendered` is the mid-stream fallback (used when there is no
/// recorded assistant turn yet, or when every turn cleans to empty).
pub(crate) fn format_convo_copy(messages: &[ai::ChatMessage], rendered: &str) -> String {
    let turns: Vec<(&str, String)> = messages
        .iter()
        .filter(|m| m.role != "system")
        .filter_map(|m| {
            let t = message_text(&m.content).trim().to_string();
            (!t.is_empty()).then_some((m.role.as_str(), t))
        })
        .collect();
    if turns.is_empty() {
        return rendered.to_string();
    }
    let assistant_turns = turns.iter().filter(|(r, _)| *r == "assistant").count();
    if assistant_turns <= 1 {
        // Single answer: copy just it (or the rendered body if, mid-stream, no
        // assistant turn is recorded yet).
        return turns
            .iter()
            .rev()
            .find(|(r, _)| *r == "assistant")
            .map(|(_, t)| t.clone())
            .unwrap_or_else(|| rendered.to_string());
    }
    let mut out = String::new();
    for (role, text) in &turns {
        // User turns carry the build_request wrapper (transcript + "Помоги
        // ответить:") — copy only the real question, never the Mic/System dump.
        let display = if *role == "assistant" {
            (*text).clone()
        } else {
            user_question_for_copy(text)
        };
        if display.trim().is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(if *role == "assistant" {
            "Assistant: "
        } else {
            "You: "
        });
        out.push_str(display.trim());
    }
    if out.is_empty() {
        return rendered.to_string();
    }
    out
}

/// V0.8.3 — wire a tile's copy button: write the answer text to the Windows
/// clipboard and flash feedback for ~1.5 s. Called for every
/// conversational tile (those with a `convo_id`). Copy is purely local — no
/// network egress — so it stays safe under screen-share / stealth.
pub(crate) fn wire_copy(tile: &TileWindow, convo_id: i32, bridge: &Arc<OverlayBarBridge>) {
    tile.set_can_copy(true);
    let weak = tile.as_weak();
    let bridge_c = bridge.clone();
    tile.on_copy_clicked(move || {
        let text = convo_copy_text(&bridge_c, convo_id);
        if text.is_empty() {
            return;
        }
        match slint_replay::native::clipboard::set_text(&text) {
            Ok(()) => {
                let Some(t) = weak.upgrade() else {
                    return;
                };
                t.set_copied(true);
                let w = t.as_weak();
                Timer::single_shot(Duration::from_millis(1500), move || {
                    if let Some(t) = w.upgrade() {
                        t.set_copied(false);
                    }
                });
            }
            Err(e) => eprintln!("[overlay-host] clipboard copy failed: {e}"),
        }
    });
}

/// C (ТЗ 2026-07-02) — wire the per-code-block 📋 copy button. STATELESS: the
/// `.slint` hands us the block's index + its CLEAN code (`block.text` is the
/// fence-stripped body — no backticks), we write only that to the clipboard and
/// flash a check on THAT block (`copied-block-index`) for ~1.5 s. Wired from
/// `wire_tile_drag`, the one hook every tile-creation path calls, so it reaches
/// F9 / PTT / vision / auto / content tiles alike. Local copy — no egress, safe
/// under screen-share / stealth (same contract as `wire_copy`).
pub(crate) fn wire_code_copy(tile: &TileWindow) {
    let weak = tile.as_weak();
    tile.on_copy_block_clicked(move |idx, code| {
        if code.is_empty() {
            return;
        }
        match slint_replay::native::clipboard::set_text(code.as_str()) {
            Ok(()) => {
                let Some(t) = weak.upgrade() else {
                    return;
                };
                t.set_copied_block_index(idx);
                let w = t.as_weak();
                Timer::single_shot(Duration::from_millis(1500), move || {
                    if let Some(t) = w.upgrade() {
                        // Clear only if THIS block is still the flashed one — a
                        // newer copy of another block moved the marker; don't
                        // clobber its check early.
                        if t.get_copied_block_index() == idx {
                            t.set_copied_block_index(-1);
                        }
                    }
                });
            }
            Err(e) => eprintln!("[overlay-host] code-block copy failed: {e}"),
        }
    });
}

/// Persist an explicitly approved note exactly as the user confirmed it. Only
/// outer whitespace is trimmed; internal whitespace, newlines, table rows,
/// identifiers, and repeated words are data and must not be rewritten later.
pub(crate) fn insert_approved_note(text: &str) {
    if let Some(verbatim) = approved_note_text(text) {
        let _ = store_note(verbatim, None, "none");
    }
}

fn approved_note_text(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// Insert one approved note; returns its id (None on failure, logged). Stamps `now` here.
fn store_note(text: &str, source_text: Option<&str>, norm_status: &str) -> Option<i64> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    match overlay_backend::persistence::open_default_store() {
        Ok(mut store) => {
            let item = overlay_backend::persistence::NewMemoryItem {
                profile_id: "default".into(),
                kind: "note".into(),
                text: text.to_string(),
                source_session_id: None,
                source_text: source_text.map(str::to_string),
                entity: None,
                norm_status: norm_status.into(),
            };
            match store.insert_memory_item(&item, now) {
                Ok(id) => Some(id),
                Err(e) => {
                    eprintln!("[overlay-host] add-to-memory failed: {e:#}");
                    None
                }
            }
        }
        Err(e) => {
            eprintln!("[overlay-host] add-to-memory: store open failed: {e:#}");
            None
        }
    }
}

/// A2 (ТЗ 2026-07-02, redesign) — wire the per-block MARK → save flow on a tile.
/// `toggle-block-marked(i)` flips block i's `marked` in the live blocks model and
/// maintains `marked-count` (seeding `capture-text` when exactly one is marked, for
/// the trim-before-save editor). `save-marked` writes every marked block as an
/// approved note (single-marked uses the edited `capture-text`), then clears marks.
/// `clear-marks` cancels. Wired via `wire_tile_drag` (the universal per-tile hook).
pub(crate) fn wire_block_capture(tile: &TileWindow) {
    {
        let weak = tile.as_weak();
        tile.on_toggle_block_marked(move |idx, shift| {
            let Some(t) = weak.upgrade() else { return };
            let blocks = t.get_blocks();
            let Some(vm) = blocks.as_any().downcast_ref::<VecModel<MarkdownBlock>>() else {
                return;
            };
            let Ok(i) = usize::try_from(idx) else { return };
            if i >= vm.row_count() {
                return;
            }
            // SHIFT+click with a live anchor → mark the whole contiguous range anchor..=i (ADD to the
            // marked set, don't clear others); anchor stays put so repeated shift-clicks re-extend from
            // the same origin. Otherwise a plain click toggles this block and (re)sets the anchor here.
            // The anchor is a Slint prop reset by `changed blocks` alongside the marks, so a streaming
            // model swap can't leave a stale anchor that mis-marks a range on the fresh answer.
            let shift_anchor = if shift {
                usize::try_from(t.get_mark_anchor()).ok()
            } else {
                None
            }
            .filter(|&a| a < vm.row_count());
            if let Some(a) = shift_anchor {
                let (lo, hi) = if a <= i { (a, i) } else { (i, a) };
                for j in lo..=hi {
                    if let Some(mut r) = vm.row_data(j) {
                        if !r.marked {
                            r.marked = true;
                            vm.set_row_data(j, r);
                        }
                    }
                }
            } else {
                if let Some(mut row) = vm.row_data(i) {
                    row.marked = !row.marked;
                    vm.set_row_data(i, row);
                }
                t.set_mark_anchor(i32::try_from(i).unwrap_or(-1));
            }
            // Recompute the count + the sole-marked index (when exactly one).
            let mut count = 0_i32;
            let mut single_idx = -1_i32;
            let mut single_text = SharedString::default();
            for j in 0..vm.row_count() {
                if let Some(r) = vm.row_data(j) {
                    if r.marked {
                        count += 1;
                        single_idx = i32::try_from(j).unwrap_or(-1);
                        single_text = r.text.clone();
                    }
                }
            }
            t.set_marked_count(count);
            // Switching to the block-mark flow cancels any pending mouse-selection
            // capture (they share the one bottom editor bar — keep them exclusive).
            t.set_capture_pending(false);
            // Seed the edit buffer ONLY when the SOLE-marked block CHANGES (review
            // I-1): an in-progress edit then survives marking/un-marking OTHER blocks
            // (sole block unchanged → no re-seed), while switching which single block
            // is marked re-seeds to the new block's text — so the buffer never
            // mismatches the marked block.
            if count == 1 && single_idx != t.get_capture_block_index() {
                t.set_capture_text(single_text);
                t.set_capture_block_index(single_idx);
            }
        });
    }
    {
        let weak = tile.as_weak();
        tile.on_save_marked(move || {
            let Some(t) = weak.upgrade() else { return };
            let blocks = t.get_blocks();
            let Some(vm) = blocks.as_any().downcast_ref::<VecModel<MarkdownBlock>>() else {
                return;
            };
            // Single mark → the (possibly edited) buffer. Multiple → ONE joined record.
            // Keep block boundaries: they may be rows of a table or list.
            if t.get_marked_count() == 1 {
                insert_approved_note(t.get_capture_text().as_str());
            } else {
                insert_approved_note(&join_marked_text(vm));
            }
            clear_all_marks(vm);
            t.set_marked_count(0);
            t.set_capture_block_index(-1);
        });
    }
    {
        let weak = tile.as_weak();
        tile.on_clear_marks(move || {
            let Some(t) = weak.upgrade() else { return };
            let blocks = t.get_blocks();
            if let Some(vm) = blocks.as_any().downcast_ref::<VecModel<MarkdownBlock>>() {
                clear_all_marks(vm);
            }
            t.set_marked_count(0);
            t.set_capture_block_index(-1);
        });
    }
    // ТЗ 2026-07-03 — mouse-selection capture: slice the block's text by the
    // selection's byte offsets (the drag may run either way, so order them), seed the
    // edit buffer, and open the pending editor. Marks are cleared so the single bottom
    // bar is unambiguous. The user editing/confirming the span IS the approval consent.
    {
        let weak = tile.as_weak();
        tile.on_capture_selection(move |idx, a, c| {
            let Some(t) = weak.upgrade() else { return };
            // Source: the whole-answer select-mode buffer (idx < 0, R1) or one block (idx >= 0).
            // Owned in both branches so the `&str` slice below outlives the temporary model borrow.
            let src = if idx < 0 {
                t.get_select_text()
            } else {
                let blocks = t.get_blocks();
                let Some(vm) = blocks.as_any().downcast_ref::<VecModel<MarkdownBlock>>() else {
                    return;
                };
                let Ok(i) = usize::try_from(idx) else { return };
                match vm.row_data(i) {
                    Some(row) => row.text,
                    None => return,
                }
            };
            let text = src.as_str();
            let (lo, hi) = if a <= c { (a, c) } else { (c, a) };
            let lo = char_boundary(text, usize::try_from(lo).unwrap_or(0));
            let hi = char_boundary(text, usize::try_from(hi).unwrap_or(0));
            let span = text.get(lo..hi).unwrap_or("").trim();
            if span.is_empty() {
                return;
            }
            // Clear any block marks so only the selection editor shows.
            if let Some(vm) = t
                .get_blocks()
                .as_any()
                .downcast_ref::<VecModel<MarkdownBlock>>()
            {
                clear_all_marks(vm);
            }
            t.set_marked_count(0);
            t.set_capture_block_index(-1);
            t.set_capture_text(span.into());
            t.set_capture_pending(true);
        });
    }
    {
        // P5 — «Копировать» on the mark bar: join every marked block (block order, newlines — the same
        // join as save-marked) and write it to the clipboard. Non-destructive: the marks stay.
        let weak = tile.as_weak();
        tile.on_copy_marked(move || {
            let Some(t) = weak.upgrade() else { return };
            let blocks = t.get_blocks();
            let Some(vm) = blocks.as_any().downcast_ref::<VecModel<MarkdownBlock>>() else {
                return;
            };
            // Mirror save-marked EXACTLY: a single mark copies the (possibly edited) trim buffer, so
            // Copy never diverges from what the editor shows / To-memory would store; N>1 joins.
            let text = if t.get_marked_count() == 1 {
                t.get_capture_text().to_string()
            } else {
                join_marked_text(vm)
            };
            if text.trim().is_empty() {
                return;
            }
            if let Err(e) = slint_replay::native::clipboard::set_text(&text) {
                eprintln!("[overlay-host] copy marked failed: {e}");
            }
        });
    }
    {
        // R1 (retest v0.28.0) — toggle whole-answer «Выделить текст» mode. On enter, join the current
        // blocks into `select-text` (the .slint swaps the per-block body for one SelectableText of it).
        let weak = tile.as_weak();
        tile.on_toggle_select_mode(move || {
            let Some(t) = weak.upgrade() else { return };
            if t.get_select_mode() {
                t.set_select_mode(false);
                return;
            }
            let blocks = t.get_blocks();
            if let Some(vm) = blocks.as_any().downcast_ref::<VecModel<MarkdownBlock>>() {
                t.set_select_text(build_select_text(vm).into());
            }
            t.set_select_mode(true);
        });
    }
    {
        let weak = tile.as_weak();
        tile.on_save_capture(move || {
            let Some(t) = weak.upgrade() else { return };
            insert_approved_note(t.get_capture_text().as_str());
            t.set_capture_pending(false);
            t.set_capture_text(SharedString::default());
        });
    }
    {
        let weak = tile.as_weak();
        tile.on_cancel_capture(move || {
            let Some(t) = weak.upgrade() else { return };
            t.set_capture_pending(false);
            t.set_capture_text(SharedString::default());
        });
    }
}

/// Clamp a byte index down to the nearest char boundary ≤ `i` (and ≤ len). Slint's
/// selection byte-offsets already land on boundaries; this is a defensive guard so
/// slicing the source text can never panic on a multibyte (Cyrillic) string. Shared
/// with the transcript selection-capture in `aux_windows`.
pub(crate) fn char_boundary(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Un-mark every block in the model (shared by save + cancel).
fn clear_all_marks(vm: &VecModel<MarkdownBlock>) {
    for j in 0..vm.row_count() {
        if let Some(mut r) = vm.row_data(j) {
            if r.marked {
                r.marked = false;
                vm.set_row_data(j, r);
            }
        }
    }
}

/// Join every marked block's text into one record, preserving block boundaries.
fn join_marked_text(vm: &VecModel<MarkdownBlock>) -> String {
    let mut out = String::new();
    for j in 0..vm.row_count() {
        if let Some(r) = vm.row_data(j) {
            if r.marked {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(r.text.as_str());
            }
        }
    }
    out
}

/// R1/RS2 (retest v0.28.0) — join the current blocks into one plain-text buffer for «Выделить текст»
/// mode. Each block's internal whitespace (INCL. NEWLINES) is collapsed to single spaces, and blocks
/// are separated by ONE newline (bullets get `• `, HRs skipped). Collapsing newlines is the owner's
/// overflow fix: many hard newlines (a long summary / code block) made the single field pathologically
/// TALL and it broke the tile layout; a flat, wrap-bounded field can't. Code loses its line breaks here
/// — the accepted cost of one flat select/copy field. Char-capped (boundary-safe) under the renderer's
/// coordinate limit. Pure → tested.
fn build_select_text(vm: &VecModel<MarkdownBlock>) -> String {
    const CHAR_CAP: usize = 12_000;
    // Newlines are collapsed, so height ≈ wrapped-line count ≤ CHAR_CAP / ~40 chars-per-line; at
    // ~36px/line that stays well under the renderer's i16 (32767px) coordinate limit.
    const _: () = assert!((CHAR_CAP / 40) * 36 + 400 < 32_767);
    let mut out = String::new();
    for j in 0..vm.row_count() {
        let Some(r) = vm.row_data(j) else { continue };
        if r.kind == 6 {
            continue; // HR — nothing to select
        }
        if !out.is_empty() {
            out.push('\n');
        }
        if r.kind == 4 {
            out.push_str("• "); // bullet marker (the • is a separate Text in block view)
        }
        // Collapse ALL internal whitespace (incl. newlines) → one flat line per block.
        out.push_str(&overlay_backend::text::collapse_ws(&r.text));
        if out.len() >= CHAR_CAP {
            break;
        }
    }
    let cut = char_boundary(&out, CHAR_CAP.min(out.len()));
    if cut < out.len() {
        out.truncate(cut);
        out.push_str(" …");
    }
    out
}

/// Text for the 🔊 read-aloud: the LATEST assistant answer only — never the user
/// prompts / transcript / earlier turns. (The 📋 copy deliberately includes the
/// whole labelled thread; read-aloud must NOT, or it speaks your own questions
/// back at you — the bug the tester hit.) Falls back to the rendered body
/// mid-stream, before an assistant turn is recorded.
pub(crate) fn convo_speak_text(bridge: &OverlayBarBridge, convo_id: i32) -> String {
    let convos = bridge
        .conversations
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    match convos.get(&convo_id) {
        Some(c) => speak_answer_text(&c.messages, &c.rendered),
        None => String::new(),
    }
}

/// Pure: the latest assistant turn's text, or the rendered body if none yet.
pub(crate) fn speak_answer_text(messages: &[ai::ChatMessage], rendered: &str) -> String {
    let answer = messages
        .iter()
        .rev()
        .find(|m| m.role == "assistant")
        .map(|m| message_text(&m.content).trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(answer) = answer {
        return answer;
    }
    // A read-aloud tile is seeded with exactly one user turn and has no model
    // answer. Speak that original selection, not its fenced visual rendering.
    if messages.len() == 1 && messages[0].role == "user" {
        let selected = message_text(&messages[0].content).trim().to_string();
        if !selected.is_empty() && rendered.contains("user\n") {
            return selected;
        }
    }
    // During a normal streamed answer there is also no stored assistant turn
    // yet; its live rendered body is the correct thing to read.
    rendered.trim().to_string()
}

// Which tile is currently being read aloud. TTS is process-global +
// one-utterance-at-a-time, so we remember the convo_id that started the current
// speech: closing THAT tile (or the app) stops it; a new speak re-points it.
static SPEAKING_CONVO: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(i64::MIN);

thread_local! {
    static SPEAK_TILES: RefCell<Vec<(i32, slint::Weak<TileWindow>)>> = const { RefCell::new(Vec::new()) };
    static SPEAK_STATE_TIMER: Timer = Timer::default();
}

fn sync_speaking_tiles(active: Option<i32>) {
    SPEAK_TILES.with(|tiles| {
        tiles.borrow_mut().retain(|(id, weak)| {
            let Some(tile) = weak.upgrade() else {
                return false;
            };
            let is_active = active == Some(*id);
            tile.set_speak_active(is_active);
            tile.set_speak_loading(
                is_active && (subscription_tts::is_loading() || overlay_backend::tts::is_loading()),
            );
            tile.set_speak_speed_label(SharedString::from(speak_speed_label(if is_active {
                SPEAK_SPEED_PERCENT.load(std::sync::atomic::Ordering::Acquire)
            } else {
                100
            })));
            if !is_active {
                tile.set_speak_paused(false);
                tile.set_speak_loading(false);
            }
            true
        });
    });
}

fn clear_speaking_tile() {
    subscription_tts::stop();
    SPEAKING_CONVO.store(i64::MIN, std::sync::atomic::Ordering::Release);
    reset_pause();
    sync_speaking_tiles(None);
    SPEAK_STATE_TIMER.with(Timer::stop);
}

fn start_speaking_state_timer() {
    SPEAK_STATE_TIMER.with(|timer| {
        timer.start(TimerMode::Repeated, Duration::from_millis(100), || {
            subscription_tts::advance();
            if !read_aloud_active() {
                clear_speaking_tile();
            } else {
                let active = current_speaking_convo();
                if active >= 0 {
                    sync_speaking_tiles(Some(active));
                }
            }
        });
    });
}

fn read_aloud_active() -> bool {
    subscription_tts::is_active() || overlay_backend::tts::is_speaking()
}

fn read_aloud_available() -> bool {
    if subscription_tts::selected() {
        subscription_tts::available()
    } else {
        overlay_backend::tts::is_available()
    }
}

pub(crate) fn refresh_speak_availability() {
    let available = read_aloud_available();
    SPEAK_TILES.with(|tiles| {
        for (_, weak) in tiles.borrow().iter() {
            if let Some(tile) = weak.upgrade() {
                tile.set_can_speak(available);
            }
        }
    });
}

pub(crate) fn disable_speak(tile: &TileWindow) {
    let convo_id = tile.get_convo_id();
    SPEAK_TILES.with(|tiles| tiles.borrow_mut().retain(|(id, _)| *id != convo_id));
    tile.set_can_speak(false);
}

/// Record that `convo_id` started the current read-aloud.
pub(crate) fn mark_speaking(convo_id: i32) {
    SPEAKING_CONVO.store(convo_id as i64, std::sync::atomic::Ordering::Release);
    sync_speaking_tiles(Some(convo_id));
    start_speaking_state_timer();
}

fn set_speak_error(convo_id: i32, failed: bool) {
    SPEAK_TILES.with(|tiles| {
        for (id, weak) in tiles.borrow().iter() {
            if *id == convo_id {
                if let Some(tile) = weak.upgrade() {
                    tile.set_speak_error(failed);
                    tile.set_can_speak(read_aloud_available());
                }
            }
        }
    });
}

/// Start local read-aloud immediately. SA1/SA2 never upload captured content;
/// with an online engine selected the user starts playback via the tile instead.
pub(crate) fn speak_explicit(text: &str, convo_id: i32) -> bool {
    if subscription_tts::selected() {
        return false;
    }
    subscription_tts::stop();
    if !overlay_backend::tts::speak(text) {
        set_speak_error(convo_id, true);
        return false;
    }
    set_speak_error(convo_id, false);
    reset_pause();
    mark_speaking(convo_id);
    true
}

fn start_online_read(
    text: &str,
    convo_id: i32,
    expected_engine: Option<&str>,
    on_complete: impl FnOnce(bool) + Send + 'static,
) -> bool {
    if !subscription_tts::start(text, expected_engine, move |accepted| {
        if !accepted {
            set_speak_error(convo_id, true);
            clear_speaking_tile();
        }
        on_complete(accepted);
    }) {
        set_speak_error(convo_id, true);
        return false;
    }
    set_speak_error(convo_id, false);
    reset_pause();
    mark_speaking(convo_id);
    true
}

pub(crate) fn play_subscription_sample(on_complete: impl FnOnce(bool) + Send + 'static) -> bool {
    play_online_sample(
        overlay_backend::config::SUBSCRIPTION_TTS_ENGINE,
        on_complete,
    )
}

pub(crate) fn play_online_sample(
    engine: &str,
    on_complete: impl FnOnce(bool) + Send + 'static,
) -> bool {
    let convo_id = super::CONVO_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) as i32;
    start_online_read(
        subscription_tts::SAMPLE,
        convo_id,
        Some(engine),
        on_complete,
    )
}

pub(crate) fn stop_read_aloud() {
    overlay_backend::tts::stop();
    clear_speaking_tile();
}

/// Stop the read-aloud iff `convo_id` is the tile currently being spoken — called
/// from each tile's close handler so closing the speaking tile silences it.
pub(crate) fn stop_if_speaking(convo_id: i32) {
    if SPEAKING_CONVO.load(std::sync::atomic::Ordering::Acquire) == convo_id as i64 {
        stop_read_aloud();
    }
}

/// The convo_id currently being read aloud, or -1 if none.
pub(crate) fn current_speaking_convo() -> i32 {
    let v = SPEAKING_CONVO.load(std::sync::atomic::Ordering::Acquire);
    if v == i64::MIN {
        -1
    } else {
        v as i32
    }
}

// Process-global pause latch, shared by the tile ⏯ button AND the Shift+Alt+3
// hotkey so they stay coherent (TTS is global + one-at-a-time). false = playing.
static SPEAK_PAUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Process-global read speed shown by the active tile player. A user's choice
/// carries into the next tile and is applied before that tile starts playback.
static SPEAK_SPEED_PERCENT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(100);

fn speak_speed_label(percent: u16) -> String {
    let compact = format!("{:.2}", f32::from(percent) / 100.0);
    format!("{}x", compact.trim_end_matches('0').trim_end_matches('.'))
}

fn next_speak_speed_percent(current: u16) -> u16 {
    match current {
        100 => 125,
        125 => 150,
        150 => 200,
        _ => 100,
    }
}

fn set_speak_speed_percent(percent: u16) {
    let percent = percent.clamp(50, 300);
    SPEAK_SPEED_PERCENT.store(percent, std::sync::atomic::Ordering::Release);
    let speed = f32::from(percent) / 100.0;
    subscription_tts::set_speed(speed);
    overlay_backend::tts::set_playback_speed(speed);
}

/// Toggle pause/resume of the current read-aloud; returns the NEW paused state.
pub(crate) fn toggle_pause() -> bool {
    if subscription_tts::is_loading() {
        return false;
    }
    let now_paused = !SPEAK_PAUSED.fetch_xor(true, std::sync::atomic::Ordering::SeqCst);
    if !subscription_tts::set_paused(now_paused) {
        if now_paused {
            overlay_backend::tts::pause();
        } else {
            overlay_backend::tts::resume();
        }
    }
    now_paused
}

/// Reset the latch to "playing" — called when a fresh utterance starts.
pub(crate) fn reset_pause() {
    SPEAK_PAUSED.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// Read-aloud — wire a tile's 🔊 «Озвучить» + ⏯ pause/resume controls to the
/// configured read-aloud engine. Speaks ONLY the latest answer (never the
/// prompts / earlier turns). An online request starts only on a click.
pub(crate) fn wire_speak(tile: &TileWindow, convo_id: i32, bridge: &Arc<OverlayBarBridge>) {
    let bridge = bridge.clone();
    wire_speak_source(tile, convo_id, move || convo_speak_text(&bridge, convo_id));
}

/// Archived content has no AI conversation, but can use the same read controls.
pub(crate) fn wire_speak_text(tile: &TileWindow, text: &str) -> i32 {
    let speaker_id = super::CONVO_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) as i32;
    let text = text.to_string();
    wire_speak_source(tile, speaker_id, move || text.clone());
    speaker_id
}

fn wire_speak_source(tile: &TileWindow, convo_id: i32, text: impl Fn() -> String + 'static) {
    tile.set_can_speak(read_aloud_available());
    tile.set_speak_error(false);
    SPEAK_TILES.with(|tiles| {
        let mut tiles = tiles.borrow_mut();
        tiles.retain(|(id, weak)| *id != convo_id && weak.upgrade().is_some());
        tiles.push((convo_id, tile.as_weak()));
    });
    {
        let weak = tile.as_weak();
        tile.on_speak_clicked(move || {
            if current_speaking_convo() == convo_id && read_aloud_active() {
                stop_read_aloud();
                return;
            }
            let text = text();
            if text.trim().is_empty() {
                return;
            }
            let started = if subscription_tts::selected() {
                start_online_read(&text, convo_id, None, |_| {})
            } else {
                speak_explicit(&text, convo_id)
            };
            if !started {
                diag!("[overlay-host] read-aloud unavailable");
                return;
            }
            if let Some(t) = weak.upgrade() {
                t.set_speak_paused(false);
            }
        });
    }
    let weak_p = tile.as_weak();
    tile.on_speak_pause_clicked(move || {
        if current_speaking_convo() != convo_id || !read_aloud_active() {
            return;
        }
        // Shared global latch so this ⏯ button and the Shift+Alt+3 hotkey stay
        // coherent (one TTS engine, one utterance at a time).
        let now_paused = toggle_pause();
        if let Some(t) = weak_p.upgrade() {
            t.set_speak_paused(now_paused);
        }
    });
    tile.on_speak_seek_clicked(move |seconds| {
        if current_speaking_convo() == convo_id
            && read_aloud_active()
            && !subscription_tts::is_loading()
            && !subscription_tts::seek(seconds)
        {
            overlay_backend::tts::seek_seconds(seconds);
        }
    });
    let weak_speed = tile.as_weak();
    tile.on_speak_speed_next_clicked(move || {
        if current_speaking_convo() != convo_id || !read_aloud_active() {
            return;
        }
        let next = next_speak_speed_percent(
            SPEAK_SPEED_PERCENT.load(std::sync::atomic::Ordering::Acquire),
        );
        set_speak_speed_percent(next);
        if let Some(t) = weak_speed.upgrade() {
            t.set_speak_speed_label(SharedString::from(speak_speed_label(next)));
        }
    });
}
