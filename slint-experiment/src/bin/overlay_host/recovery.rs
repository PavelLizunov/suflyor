//! The optional recovery offer reuses the same start/stop path as the timer.
use super::{
    apply_scheme_recover_offer, drag_begin, drag_update, focus_window, global_scheme, grab_hwnd,
    present_window_stealth_aware, ComponentHandle, Rc, RecoverOfferWindow, RefCell, SharedString,
};
use overlay_backend::{config, journal::UnfinishedSession};

pub(crate) const RECOVERY_CONTEXT_HEADER: &str = "=== Контекст из прошлой сессии ===";

pub(crate) const RECOVERY_CONTEXT_FOOTER: &str = "=== Конец контекста из прошлой сессии ===";

fn build_recovery_block(recovered: &UnfinishedSession) -> String {
    let mut block = String::new();
    if let Some((q, a)) = &recovered.last_qa {
        block.push_str("Последний вопрос: ");
        block.push_str(q.trim());
        block.push('\n');
        block.push_str("Последний ответ: ");
        block.push_str(a.trim());
        block.push('\n');
    }
    if !recovered.last_lines.is_empty() {
        block.push_str("Недавние реплики:\n");
        for line in &recovered.last_lines {
            block.push_str("- ");
            block.push_str(line.trim());
            block.push('\n');
        }
    }
    if let Some(s) = &recovered.summary {
        block.push_str("Итог прошлой сессии: ");
        block.push_str(s.trim());
        block.push('\n');
    }
    // Quoted markers in a transcript must not end this block on the next recovery.
    let body = block
        .replace(RECOVERY_CONTEXT_HEADER, "Контекст из прошлой сессии")
        .replace(RECOVERY_CONTEXT_FOOTER, "Конец контекста из прошлой сессии");
    format!("{RECOVERY_CONTEXT_HEADER}\n{body}{RECOVERY_CONTEXT_FOOTER}")
}

/// Keep user notes and replace old recovery blocks, including stacked ones
/// from earlier versions. Leave an incomplete block alone.
fn strip_recovery_block(context: &str) -> String {
    let is_newline = |c: char| c == '\n' || c == '\r';
    let mut out = context.to_string();
    while let Some(start) = out.find(RECOVERY_CONTEXT_HEADER) {
        let after_header = start + RECOVERY_CONTEXT_HEADER.len();
        let Some(rel_footer) = out[after_header..].find(RECOVERY_CONTEXT_FOOTER) else {
            break;
        };
        let end = after_header + rel_footer + RECOVERY_CONTEXT_FOOTER.len();
        // Prose on either side of the block. Trim only the line breaks abutting
        // the block (the seed writes "block\n\nprose"; a leftover blank line
        // must not accumulate across reseeds) — the prose itself is preserved.
        let before = out[..start].trim_end_matches(is_newline);
        let after = out[end..].trim_start_matches(is_newline);
        let next = match (before.is_empty(), after.is_empty()) {
            (true, _) => after.to_string(),
            (_, true) => before.to_string(),
            (false, false) => format!("{before}\n\n{after}"),
        };
        out = next;
    }
    out
}

fn compose_recovery_context(existing_context: &str, recovered: &UnfinishedSession) -> String {
    let block = build_recovery_block(recovered);
    let existing = strip_recovery_block(existing_context);
    if existing.trim().is_empty() {
        block
    } else {
        format!("{block}\n\n{existing}")
    }
}

/// Commit the recovered text only after the inputs are ready. If the target
/// profile changed while opening the devices, leave the new selection alone.
pub(crate) fn seed_recovery_context(
    cfg: &config::SharedConfig,
    expected_profile: &Option<String>,
    recovered: &UnfinishedSession,
    persist: impl FnOnce(&config::Config) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut current = cfg.write();
    anyhow::ensure!(
        &current.active_profile == expected_profile,
        "Recovery profile changed"
    );
    let mut next = current.clone();
    next.save_active_context(&compose_recovery_context(
        &current.meeting_context,
        recovered,
    ));
    persist(&next)?;
    *current = next;
    Ok(())
}

/// Localize only the source marker supplied by the recovery journal.
/// The original context sent to a resumed session stays byte-for-byte intact.
fn preview_lines(lines: &[String], ru: bool) -> String {
    let mut preview = String::new();
    for (index, line) in lines.iter().enumerate() {
        if index != 0 {
            preview.push('\n');
        }
        if let Some(text) = line.strip_prefix("mic: ") {
            preview.push_str(if ru {
                "Микрофон: "
            } else {
                "Microphone: "
            });
            preview.push_str(text);
        } else if let Some(text) = line.strip_prefix("sys: ") {
            preview.push_str(if ru {
                "Звук системы: "
            } else {
                "System audio: "
            });
            preview.push_str(text);
        } else {
            preview.push_str(line);
        }
    }
    preview
}

pub(crate) fn open_recover_offer(
    slot_ref: &Rc<RefCell<Option<RecoverOfferWindow>>>,
    recovered: UnfinishedSession,
    ru: bool,
    start: impl Fn(UnfinishedSession) + 'static,
) {
    // Single-instance: if it's somehow already open, just refocus it.
    {
        let slot = slot_ref.borrow();
        if let Some(existing) = slot.as_ref() {
            let _ = existing.show();
            if let Ok(hwnd) = grab_hwnd(existing.window()) {
                focus_window(hwnd);
            }
            return;
        }
    }
    let win = match RecoverOfferWindow::new() {
        Ok(w) => w,
        Err(e) => {
            eprintln!("[overlay-host] RecoverOfferWindow::new failed: {e}");
            return;
        }
    };
    apply_scheme_recover_offer(&win, global_scheme());

    // Populate the (secret-free) recovered content.
    if let Some((q, a)) = &recovered.last_qa {
        win.set_has_qa(true);
        win.set_last_question(SharedString::from(q.as_str()));
        win.set_last_answer(SharedString::from(a.as_str()));
    } else {
        win.set_has_qa(false);
    }
    win.set_transcript_preview(preview_lines(&recovered.last_lines, ru).into());

    // Dismiss / Esc / X — close + drop, nothing else (old JSONL stays on disk).
    {
        let weak = win.as_weak();
        let slot = slot_ref.clone();
        win.on_dismissed(move || {
            if let Some(w) = weak.upgrade() {
                let _ = w.hide();
            }
            *slot.borrow_mut() = None;
        });
    }

    // Frameless drag — keep the recovery offer consistent with every other
    // movable auxiliary window.
    {
        let weak = win.as_weak();
        win.on_drag_start_requested(move || {
            if let Some(w) = weak.upgrade() {
                if let Ok(hwnd) = grab_hwnd(w.window()) {
                    drag_begin(hwnd);
                }
            }
        });
        let weak_move = win.as_weak();
        win.on_drag_moved(move || {
            if let Some(w) = weak_move.upgrade() {
                if let Ok(hwnd) = grab_hwnd(w.window()) {
                    drag_update(hwnd);
                }
            }
        });
    }

    {
        let weak = win.as_weak();
        let slot = slot_ref.clone();
        let recovered = RefCell::new(Some(recovered));
        win.on_recover_accepted(move || {
            let Some(session) = recovered.take() else {
                return;
            };
            if let Some(w) = weak.upgrade() {
                let _ = w.hide();
            }
            *slot.borrow_mut() = None;
            start(session);
        });
    }

    present_window_stealth_aware(&win, |hwnd| {
        let _ = slint_replay::win32::set_skip_taskbar(hwnd, true);
        // OS-level rounded corners (opaque frameless window) — same as archive.
        slint_replay::win32::set_round_corners(hwnd);
        focus_window(hwnd);
    });
    *slot_ref.borrow_mut() = Some(win);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used)]

    //! Locks the strip-on-reseed guard (NIGHT_RUN_PLAN Phase 2): repeated
    //! crash→recover cycles must NOT stack recovery blocks in
    //! `meeting_context` (otherwise the live AI system prompt accretes ever-
    //! older Q&A). Pure string composition — no config, no disk, no UI.
    use super::*;

    #[test]
    fn offer_localizes_only_the_leading_journal_marker() {
        let lines = ["mic: A sys: B", "sys: mic: C", "other: D"].map(String::from);
        assert_eq!(
            preview_lines(&lines, true),
            "Микрофон: A sys: B\nЗвук системы: mic: C\nother: D"
        );
        assert_eq!(
            preview_lines(&lines, false),
            "Microphone: A sys: B\nSystem audio: mic: C\nother: D"
        );
        assert!(preview_lines(&[], true).is_empty());
    }

    fn recovered() -> overlay_backend::journal::UnfinishedSession {
        overlay_backend::journal::UnfinishedSession {
            session_id: "2026-06-03_10-00-00_test".to_string(),
            path: std::path::PathBuf::from("ignored.jsonl"),
            started_unix_ms: 0,
            last_lines: vec!["mic: привет".to_string(), "sys: как дела".to_string()],
            last_qa: Some((
                "что такое actor model".to_string(),
                "модель акторов — это…".to_string(),
            )),
            summary: Some("обсудили конкуренцию".to_string()),
        }
    }

    fn header_count(s: &str) -> usize {
        s.matches(RECOVERY_CONTEXT_HEADER).count()
    }
    fn footer_count(s: &str) -> usize {
        s.matches(RECOVERY_CONTEXT_FOOTER).count()
    }

    #[test]
    fn quoted_markers_never_leave_part_of_the_previous_answer_in_the_profile() {
        let mut rec = recovered();
        rec.last_qa = Some((
            RECOVERY_CONTEXT_HEADER.into(),
            format!("{} trailing words", RECOVERY_CONTEXT_FOOTER),
        ));
        let first = compose_recovery_context("original notes", &rec);
        assert_eq!(header_count(&first), 1);
        assert_eq!(footer_count(&first), 1);
        assert!(first.contains("trailing words"));
        assert_eq!(strip_recovery_block(&first), "original notes");
    }

    #[test]
    fn failed_save_or_profile_switch_preserves_current_notes() {
        let cfg = config::shared_from(config::Config::default());
        cfg.write().save_active_context("recent edit");
        let before = cfg.read().clone();
        assert!(seed_recovery_context(
            &cfg,
            &Some("another profile".into()),
            &recovered(),
            |_| panic!("must not write")
        )
        .is_err());
        assert!(seed_recovery_context(
            &cfg,
            &before.active_profile,
            &recovered(),
            |_| anyhow::bail!("disk full")
        )
        .is_err());
        assert!(*cfg.read() == before);
        seed_recovery_context(&cfg, &before.active_profile, &recovered(), |_| Ok(())).unwrap();
        let c = cfg.read();
        assert!(c.meeting_context.ends_with("recent edit"));
        assert_eq!(
            c.context_profiles[c.active_profile_index().unwrap()].context,
            c.meeting_context
        );
    }

    // (1) Seeding twice yields EXACTLY ONE recovery block, not two — the core
    // regression this guard fixes — and stays at one across many crash cycles.
    #[test]
    fn reseeding_yields_exactly_one_block() {
        let rec = recovered();
        let once = compose_recovery_context("", &rec);
        assert_eq!(header_count(&once), 1);
        assert_eq!(footer_count(&once), 1);

        let twice = compose_recovery_context(&once, &rec);
        assert_eq!(header_count(&twice), 1, "reseed must not stack a 2nd block");
        assert_eq!(footer_count(&twice), 1);

        let mut ctx = twice;
        for _ in 0..5 {
            ctx = compose_recovery_context(&ctx, &rec);
            assert_eq!(header_count(&ctx), 1);
            assert_eq!(footer_count(&ctx), 1);
        }
    }

    // (2) The user's own prose below the block survives reseeding verbatim
    // (internal blank line included) and is never duplicated.
    #[test]
    fn reseeding_preserves_user_prose_verbatim() {
        let rec = recovered();
        let prose = "Меня зовут Нини.\n\nГотовлюсь к собеседованию на Rust.";
        let once = compose_recovery_context(prose, &rec);
        assert!(once.ends_with(prose), "first seed must keep prose intact");
        assert!(once.starts_with(RECOVERY_CONTEXT_HEADER));

        let twice = compose_recovery_context(&once, &rec);
        assert_eq!(header_count(&twice), 1);
        assert!(twice.ends_with(prose), "reseed must keep prose verbatim");
        // Prose appears exactly once — not duplicated by the strip + prepend.
        assert_eq!(twice.matches("Меня зовут Нини.").count(), 1);
    }

    // (3) Seeding with NO prior block behaves exactly as before the guard:
    // empty/blank context → the block alone; non-empty prose → "block\n\nprose"
    // byte-for-byte the legacy format.
    #[test]
    fn seeding_with_no_prior_block_matches_legacy() {
        let rec = recovered();
        let block = build_recovery_block(&rec);

        assert_eq!(compose_recovery_context("", &rec), block);
        assert_eq!(compose_recovery_context("   \n  ", &rec), block); // blank-only

        let prose = "Контекст собеседования: backend, Rust, async.";
        assert_eq!(
            compose_recovery_context(prose, &rec),
            format!("{block}\n\n{prose}")
        );
    }

    // strip_recovery_block edge cases, isolated from the prepend step.
    #[test]
    fn strip_no_block_is_identity() {
        let plain = "просто мои заметки\nбез всякого блока";
        assert_eq!(strip_recovery_block(plain), plain);
        assert_eq!(strip_recovery_block(""), "");
    }

    #[test]
    fn strip_collapses_leftover_blank_lines() {
        let block = build_recovery_block(&recovered());
        // Extra blank lines between footer and prose (the "leftover trailing
        // blank line" case) are collapsed, not preserved.
        let messy = format!("{block}\n\n\n\nмои заметки");
        assert_eq!(strip_recovery_block(&messy), "мои заметки");
    }

    #[test]
    fn strip_collapses_stacked_blocks_from_pre_guard_config() {
        let rec = recovered();
        let block = build_recovery_block(&rec);
        // A config that accumulated 3 blocks before this guard existed.
        let stacked = format!("{block}\n\n{block}\n\n{block}\n\nхвост");
        assert_eq!(strip_recovery_block(&stacked), "хвост");
        // …and a fresh compose over it leaves exactly one block + the prose.
        let composed = compose_recovery_context(&stacked, &rec);
        assert_eq!(header_count(&composed), 1);
        assert!(composed.ends_with("хвост"));
    }

    #[test]
    fn strip_keeps_text_when_footer_missing() {
        // Defensive: a header with no closing footer is left untouched (we
        // never guess where a half-written block ends).
        let half = format!("{RECOVERY_CONTEXT_HEADER}\nоборванный блок без футера");
        assert_eq!(strip_recovery_block(&half), half);
    }
}
