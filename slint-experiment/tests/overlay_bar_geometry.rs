//! Headless geometry regression for the full 1280px bar with live tiles.
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use i_slint_backend_testing::ElementHandle;
use slint::{ComponentHandle, LogicalSize};
use slint_replay::ui;
use std::cell::Cell;
use std::fs;
use std::path::Path;
use std::rc::Rc;

fn element(bar: &ui::OverlayBarWindow, label: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(bar, label)
        .next()
        .unwrap_or_else(|| panic!("find element with accessible label: {label}"))
}

/// Accessibility labels of the bar's icon-only chips in one interface language.
struct ChipLabels {
    archive: &'static str,
    write: &'static str,
    camera: &'static str,
    quit: &'static str,
    expand: &'static str,
}

const ENGLISH_CHIPS: ChipLabels = ChipLabels {
    archive: "Session archive",
    write: "Write a question",
    camera: "Screenshot to vision",
    quit: "Quit",
    expand: "Expand the bar",
};

const RUSSIAN_CHIPS: ChipLabels = ChipLabels {
    archive: "Архив сессий",
    write: "Написать вопрос",
    camera: "Скриншот области → ответ AI",
    quit: "Выйти",
    expand: "Развернуть панель",
};

fn assert_open_tile_geometry(
    bar: &ui::OverlayBarWindow,
    close_all_label: &str,
    tile_label: &str,
    chips: &ChipLabels,
) {
    bar.set_deep_lock(true);
    bar.set_suppress_tiles(true);
    bar.set_timer_active(true);
    bar.set_timer_label("88:88".into());
    bar.set_stealth_fault(true);
    bar.set_lock_a11y("Lock mode".into());

    for count in [1, 2, 99] {
        bar.set_open_tiles(count);
        bar.window().set_size(LogicalSize::new(1600.0, 64.0));
        let natural_close_width = element(bar, close_all_label).size().width;
        let natural_tile_width = element(bar, &format!("{tile_label} ({count})"))
            .size()
            .width;

        bar.window().set_size(LogicalSize::new(1280.0, 64.0));

        let lock = element(bar, "Lock mode");
        let archive = element(bar, chips.archive);
        let close_all = element(bar, close_all_label);
        let write = element(bar, chips.write);
        let tile = element(bar, &format!("{tile_label} ({count})"));
        let camera = element(bar, chips.camera);
        let quit = element(bar, chips.quit);

        assert!(
            close_all.size().width >= natural_close_width,
            "close all was compressed: natural={natural_close_width}, actual={}",
            close_all.size().width
        );
        assert!(
            tile.size().width >= natural_tile_width,
            "tile label was compressed: natural={natural_tile_width}, actual={}",
            tile.size().width
        );

        for (name, item) in [
            ("lock", &lock),
            ("archive", &archive),
            ("close all", &close_all),
            ("write", &write),
            ("tile", &tile),
            ("camera", &camera),
            ("quit", &quit),
        ] {
            let pos = item.absolute_position();
            let size = item.size();
            assert!(
                pos.y + size.height <= 34.0,
                "{name} dropped into the status row: y={}, height={}",
                pos.y,
                size.height
            );
            assert!(
                pos.x >= 0.0 && pos.x + size.width <= 1280.0,
                "{name} escaped the 1280px bar: x={}, width={}",
                pos.x,
                size.width
            );
        }

        for (left_name, left, right_name, right) in [
            ("lock", &lock, "archive", &archive),
            ("archive", &archive, "close all", &close_all),
            ("close all", &close_all, "write", &write),
            ("write", &write, "tile", &tile),
            ("tile", &tile, "camera", &camera),
            ("camera", &camera, "quit", &quit),
        ] {
            let left_pos = left.absolute_position();
            let right_pos = right.absolute_position();
            assert!(
                left_pos.x + left.size().width <= right_pos.x,
                "{left_name} overlaps {right_name}: left edge={}, left width={}, right edge={}",
                left_pos.x,
                left.size().width,
                right_pos.x
            );
        }
    }
}

fn assert_compact_geometry(bar: &ui::OverlayBarWindow, chips: &ChipLabels) {
    bar.set_compact_bar(true);
    bar.set_open_tiles(99);
    bar.set_deep_lock(true);
    bar.set_suppress_tiles(true);
    bar.set_timer_active(true);
    bar.set_timer_label("88:88".into());
    bar.set_stealth_fault(true);
    bar.set_lock_a11y("Lock mode".into());

    bar.window().set_size(LogicalSize::new(900.0, 64.0));
    let natural_lock_width = element(bar, "Lock mode").size().width;
    bar.window().set_size(LogicalSize::new(680.0, 64.0));
    let compact_lock_width = element(bar, "Lock mode").size().width;
    assert!(
        compact_lock_width >= natural_lock_width,
        "compact lock label was compressed: natural={natural_lock_width}, actual={compact_lock_width}"
    );

    for (name, item) in [
        ("lock", element(bar, "Lock mode")),
        ("timer", element(bar, "88:88")),
        ("expand", element(bar, chips.expand)),
    ] {
        let pos = item.absolute_position();
        let size = item.size();
        assert!(pos.y + size.height <= 34.0, "{name} entered the status row");
        assert!(
            pos.x >= 0.0 && pos.x + size.width <= 680.0,
            "{name} escaped the compact bar: x={}, width={}",
            pos.x,
            size.width
        );
    }

    bar.set_tray_available(true);
    bar.set_questions_queue_visible(true);
    bar.set_questions_ready_count(99);
    bar.window().set_size(LogicalSize::new(512.0, 64.0));
    let expand = element(bar, chips.expand);
    assert!(expand.absolute_position().x + expand.size().width <= 512.0);
    bar.set_questions_queue_visible(false);
    bar.set_tray_available(false);
    bar.set_compact_bar(false);
}

fn assert_memory_footer_geometry(bar: &ui::OverlayBarWindow, app_ram_label: &str) {
    bar.set_compact_bar(false);
    bar.set_active_stack("MODEL".into());
    bar.set_tok_per_sec("".into());
    bar.window().set_size(LogicalSize::new(1280.0, 64.0));

    for (app_memory, mlx_memory) in [
        ("", ""),
        ("123 MB", ""),
        ("", "456 MB"),
        ("123 MB", "456 MB"),
    ] {
        bar.set_app_memory(app_memory.into());
        bar.set_mlx_memory(mlx_memory.into());

        let mut items = vec![("model", element(bar, "MODEL"))];
        if !app_memory.is_empty() {
            items.push((
                "app memory",
                element(bar, &format!("{app_ram_label} {app_memory}")),
            ));
        }
        if !mlx_memory.is_empty() {
            items.push(("MLX memory", element(bar, &format!("MLX {mlx_memory}"))));
        }
        for (name, item) in items {
            let pos = item.absolute_position();
            let size = item.size();
            assert!(pos.y >= 34.0, "{name} entered the action row: y={}", pos.y);
            assert!(
                pos.y + size.height <= 64.0,
                "{name} escaped the status row: y={}, height={}",
                pos.y,
                size.height
            );
        }
    }
}

fn assert_questions_chip_geometry(bar: &ui::OverlayBarWindow, label: &str, chips: &ChipLabels) {
    let clicks = Rc::new(Cell::new(0));
    let counter = clicks.clone();
    bar.on_questions_queue_clicked(move || counter.set(counter.get() + 1));
    for (width, compact) in [(680.0, true), (1280.0, false)] {
        bar.set_compact_bar(compact);
        bar.window().set_size(LogicalSize::new(width, 64.0));
        for count in [0, 1, 99] {
            let label = if count == 0 {
                label.to_owned()
            } else {
                format!("{label} ({count})")
            };
            bar.set_questions_ready_count(count);
            bar.set_questions_queue_visible(false);
            assert!(ElementHandle::find_by_accessible_label(bar, &label)
                .next()
                .is_none());

            bar.set_questions_queue_visible(true);
            let chip = element(bar, &label);
            let position = chip.absolute_position();
            let size = chip.size();
            let left = element(bar, if compact { "Lock mode" } else { chips.archive });
            let right = element(bar, if compact { chips.expand } else { chips.write });
            assert!(
                size.width >= 24.0 && size.height >= 24.0,
                "small Questions chip: {size:?}"
            );
            assert!(position.y >= 0.0 && position.y + size.height <= 34.0);
            assert!(position.x >= 0.0 && position.x + size.width <= width);
            assert!(left.absolute_position().x + left.size().width <= position.x);
            assert!(position.x + size.width <= right.absolute_position().x);
            let before = clicks.get();
            chip.invoke_accessible_default_action();
            assert_eq!(clicks.get(), before + 1);
        }
    }
    bar.set_questions_queue_visible(false);
}

fn assert_confirming_geometry(bar: &ui::OverlayBarWindow, yes_label: &str, no_label: &str) {
    bar.window().set_size(LogicalSize::new(1280.0, 64.0));
    bar.set_open_tiles(99);
    bar.set_deep_lock(true);
    bar.set_suppress_tiles(true);
    bar.set_timer_active(true);
    bar.set_timer_label("88:88".into());
    bar.set_stealth_fault(true);
    bar.set_quit_armed(true);
    let restart = if yes_label == "Yes" {
        "Emergency restart"
    } else {
        "Аварийный перезапуск"
    };
    assert!(ElementHandle::find_by_accessible_label(bar, restart)
        .next()
        .is_none());

    for (name, item) in [
        ("confirm", element(bar, yes_label)),
        ("cancel", element(bar, no_label)),
    ] {
        let pos = item.absolute_position();
        let size = item.size();
        assert!(pos.y + size.height <= 34.0, "{name} entered the status row");
        assert!(
            pos.x >= 0.0 && pos.x + size.width <= 1280.0,
            "{name} escaped the 1280px bar: x={}, width={}",
            pos.x,
            size.width
        );
    }

    bar.set_quit_armed(false);
    bar.set_restart_armed(true);
    let quit = if yes_label == "Yes" {
        "Quit"
    } else {
        "Выйти"
    };
    assert!(ElementHandle::find_by_accessible_label(bar, quit)
        .next()
        .is_none());
    bar.set_restart_armed(false);
}

fn assert_paging_at_default_width(chips: &ChipLabels, back: &str, next: &str) {
    let bar = ui::OverlayBarWindow::new().expect("create crowded bar");
    bar.set_timer_active(true);
    bar.set_open_tiles(99);
    bar.set_questions_queue_visible(true);
    bar.set_questions_ready_count(99);
    bar.set_status_text("Long active status ".repeat(6).into());
    for width in [1279.0, 1280.0, 1281.0, 1312.0] {
        bar.window().set_size(LogicalSize::new(width, 64.0));
        let left = element(&bar, back);
        let right = element(&bar, next);
        for arrow in [&left, &right] {
            assert!(arrow.size().width >= 24.0 && arrow.size().height >= 24.0);
            let x = arrow.absolute_position().x;
            assert!(x >= 0.0 && x + arrow.size().width <= width);
        }
        let quit = element(&bar, chips.quit);
        let start = quit.absolute_position().x;
        assert!(start + quit.size().width <= right.absolute_position().x);
        left.invoke_accessible_default_action();
        assert!(quit.absolute_position().x > start);
        right.invoke_accessible_default_action();
        assert!((quit.absolute_position().x - start).abs() < 0.5);
    }
}

fn check_capture_picker(labels: [&str; 5]) {
    use slint::platform::{PointerEventButton, WindowEvent};

    let [describe, practice, translate, ocr, send] = labels;
    let overlay = ui::CaptureOverlay::new().expect("create picker");
    let window = overlay.window();
    window.set_size(LogicalSize::new(1024.0, 768.0));
    overlay.show().expect("show picker");
    let cancelled = Rc::new(Cell::new(false));
    let observed = cancelled.clone();
    overlay.on_cancelled(move || observed.set(true));
    let choice = |name| {
        ElementHandle::find_by_accessible_label(&overlay, name)
            .find(|e| e.accessible_checked().is_some())
            .expect("capture choice")
    };
    for training in [false, true] {
        overlay.set_practice_mode(training);
        let primary = if training { practice } else { describe };
        let start = choice(translate).absolute_position().x;
        for label in [primary, primary, translate, translate, primary] {
            let item = choice(label);
            let pos = item.absolute_position();
            let size = item.size();
            assert!(size.height >= 24.0 && size.width >= 24.0);
            let position =
                slint::LogicalPosition::new(pos.x + size.width * 0.5, pos.y + size.height * 0.5);
            let button = PointerEventButton::Left;
            window.dispatch_event(WindowEvent::PointerPressed { position, button });
            assert!(!overlay.get_dragging());
            window.dispatch_event(WindowEvent::PointerReleased { position, button });
            assert_eq!(overlay.get_translate_mode(), label == translate);
            assert_eq!(choice(label).accessible_checked(), Some(true));
            assert_eq!(choice(translate).absolute_position().x, start);
            assert!(!cancelled.get());
        }
    }
    overlay.set_ocr_mode(true);
    for via_model in [false, true, false] {
        overlay.set_ocr_via_model(via_model);
        let (shown, hidden) = if via_model { (send, ocr) } else { (ocr, send) };
        assert!(ElementHandle::find_by_accessible_label(&overlay, shown)
            .next()
            .is_some());
        assert!(ElementHandle::find_by_accessible_label(&overlay, hidden)
            .next()
            .is_none());
    }
    for name in [describe, practice, translate] {
        assert!(ElementHandle::find_by_accessible_label(&overlay, name)
            .next()
            .is_none());
    }
}

fn check_answer_transport(labels: [&str; 9]) {
    use slint::platform::{PointerEventButton, WindowEvent};

    let [back, pause, forward, stop, speed, read_part, send, record, dismiss] = labels;
    let tile = ui::TileWindow::new().expect("create answer");
    let window = tile.window();
    tile.set_convo_id(4);
    tile.set_can_copy(true);
    tile.set_can_speak(true);
    tile.set_speak_active(true);
    tile.set_question_text("What is DNS?".into());
    let attempts = Rc::new(Cell::new(0));
    let observed = attempts.clone();
    let weak = tile.as_weak();
    tile.on_followup_voice_toggled(move || {
        observed.set(observed.get() + 1);
        if let Some(window) = weak.upgrade() {
            window.set_voice_notice("No microphone available. Check the recording device.".into());
        }
    });
    let drafts = Rc::new(Cell::new(0));
    let submitted = drafts.clone();
    tile.on_followup_submitted(move |question| {
        submitted.set(submitted.get() + 1);
        !question.trim().is_empty()
    });
    tile.set_blocks(slint::ModelRc::new(slint::VecModel::from(vec![
        ui::MarkdownBlock {
            text: "It resolves names".into(),
            display_text: "It resolves names".into(),
            ..Default::default()
        },
    ])));
    tile.set_speak_speed_label("1.25x".into());
    tile.set_tile_idle_seconds(10);
    let stops = Rc::new(Cell::new(0));
    let calls = stops.clone();
    tile.on_speak_clicked(move || calls.set(calls.get() + 1));
    let seek = Rc::new(Cell::new(0));
    let offset = seek.clone();
    tile.on_speak_seek_clicked(move |step| offset.set(step));
    tile.show().expect("show answer");
    let unique = |label| {
        let mut items = ElementHandle::find_by_accessible_label(&tile, label);
        let item = items
            .next()
            .unwrap_or_else(|| panic!("missing tile control: {label}"));
        assert!(items.next().is_none(), "duplicate control: {label}");
        item
    };
    for (width, height) in [(460., 440.), (360., 200.), (380., 240.), (460., 360.)] {
        window.set_size(LogicalSize::new(width, height));
        tile.set_speak_paused(height == 240.);
        tile.set_speak_loading(height == 360.);
        for label in [back, pause, forward, stop, speed, send] {
            let item = unique(label);
            let start = item.absolute_position();
            let size = item.size();
            assert!(
                start.x >= 0.
                    && start.y >= 0.
                    && size.width >= 24.
                    && size.height >= 24.
                    && start.x + size.width <= width + 0.5
                    && start.y + size.height <= height + 0.5,
                "{label} at {start:?} with {size:?} in {width}x{height}"
            );
        }
        let answer = unique(read_part);
        assert!(
            answer.absolute_position().y + answer.size().height
                <= unique(pause).absolute_position().y,
            "answer covered by playback at {width}x{height}"
        );
        let click = |label| {
            let target = unique(label);
            let start = target.absolute_position();
            let size = target.size();
            let position =
                slint::LogicalPosition::new(start.x + size.width / 2., start.y + size.height / 2.);
            let button = PointerEventButton::Left;
            window.dispatch_event(WindowEvent::PointerPressed { position, button });
            window.dispatch_event(WindowEvent::PointerReleased { position, button });
        };
        let initial = drafts.get();
        tile.set_followup_text("   ".into());
        click(send);
        assert_eq!(tile.get_followup_text(), "   ");
        assert_eq!(drafts.get(), initial + 1);
        tile.set_followup_text("Which port?".into());
        tile.set_followup_busy(true);
        click(send);
        assert_eq!(tile.get_followup_text(), "Which port?");
        assert_eq!(drafts.get(), initial + 1);
        tile.set_followup_busy(false);
        click(send);
        assert_eq!(tile.get_followup_text(), "");
        assert_eq!(drafts.get(), initial + 2);
        let before = attempts.get();
        tile.set_followup_text("Keep this draft".into());
        click(record);
        assert_eq!(attempts.get(), before + 1);
        assert!(!tile.get_voice_recording());
        assert!(!tile.get_voice_notice().is_empty());
        tile.set_capture_pending(true);
        tile.set_capture_text("The example to remember".into());
        for label in [send, record, dismiss, pause] {
            let item = unique(label);
            assert!(
                item.absolute_position().y + item.size().height <= height + 0.5,
                "audio message clipped {label} at {width}x{height}"
            );
        }
        tile.set_capture_pending(false);
        press_key(window, slint::platform::Key::Return);
        assert_eq!(attempts.get(), before + 2);
        tile.set_speak_error(true);
        click(dismiss);
        assert!(tile.get_voice_notice().is_empty());
        assert!(tile.get_speak_error());
        click(dismiss);
        assert!(!tile.get_speak_error());
        assert_eq!(tile.get_followup_text(), "Keep this draft");
        click(back);
        assert_eq!(seek.get(), -10);
        click(forward);
        assert_eq!(seek.get(), 15);
        stops.set(0);
        click(stop);
        assert_eq!(stops.get(), 1);
    }
    tile.hide().expect("hide answer");
}

fn press_key(window: &slint::Window, key: slint::platform::Key) {
    use slint::platform::WindowEvent;
    let text: slint::SharedString = key.into();
    window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    window.dispatch_event(WindowEvent::KeyReleased { text });
}

fn check_tray_keyboard() {
    use slint::platform::Key;

    let tray = ui::TrayMenuWindow::new().expect("create tray menu");
    let selection = Rc::new(Cell::new(-1));
    let action = selection.clone();
    tray.on_action_selected(move |index| action.set(index));
    tray.show().expect("show menu");
    let key = |k| press_key(tray.window(), k);
    key(Key::Return);
    assert_eq!(selection.get(), -1);
    key(Key::DownArrow);
    assert_eq!(tray.get_keyboard_index(), 0);
    key(Key::DownArrow);
    assert_eq!(tray.get_keyboard_index(), 3);
    key(Key::UpArrow);
    assert_eq!(tray.get_keyboard_index(), 0);
    tray.set_session_running(true);
    key(Key::DownArrow);
    assert_eq!(tray.get_keyboard_index(), 1);
    key(Key::Return);
    assert_eq!(selection.get(), 1);
    tray.set_session_running(false);
    selection.set(-1);
    key(Key::Return);
    assert_eq!(selection.get(), -1);
    tray.hide().expect("hide menu");
}

fn check_archive_actions(actions: [&str; 8], save: &str, cancel: &str) {
    use slint::platform::{PointerEventButton, WindowEvent};

    use slint::platform::Key;
    let archive = ui::ArchiveWindow::new().expect("create archive");
    let window = archive.window();
    let title = "A long lecture title about server capacity and response times";
    archive.set_results(slint::ModelRc::new(slint::VecModel::from(vec![
        ui::ArchiveRow {
            id: "session-a".into(),
            title: title.into(),
            subtitle: "45 min".into(),
            meta: "112 lines".into(),
            has_recordings: true,
            has_data: true,
            has_transcript: true,
            has_summary: true,
            has_debrief: true,
            ..Default::default()
        },
    ])));
    let opened = Rc::new(Cell::new(0));
    let activated = opened.clone();
    archive.on_result_activated(move |index, id| {
        assert_eq!(index, 0);
        assert_eq!(id, "session-a");
        activated.set(activated.get() + 1);
    });
    let count = Rc::new(Cell::new(0));
    let played = count.clone();
    archive.on_play_recording_requested(move |_, _| played.set(played.get() + 1));
    let dismissed = Rc::new(Cell::new(0));
    let deletion = dismissed.clone();
    archive.on_delete_cancelled(move || deletion.set(1));
    let summary = dismissed.clone();
    archive.on_resummary_cancelled(move || summary.set(2));
    archive.on_delete_confirmed(|_| panic!("delete was not requested"));
    archive.on_resummary_confirmed(|_| panic!("summary was not requested"));
    archive.on_close_requested(|| panic!("confirmation closed the archive"));
    archive.show().expect("show archive");
    let find = |name| {
        ElementHandle::find_by_accessible_label(&archive, name)
            .next()
            .unwrap_or_else(|| panic!("missing archive control: {name}"))
    };
    let click = |x, y| {
        let position = slint::LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        window.dispatch_event(WindowEvent::PointerPressed { position, button });
        window.dispatch_event(WindowEvent::PointerReleased { position, button });
    };
    for width in [480., 640., 680., 720., 900.] {
        window.set_size(LogicalSize::new(width, 320.));
        let body = find(title);
        let start = body.absolute_position();
        let body_size = body.size();
        assert!(body_size.width >= 160., "{width}: {body_size:?}");
        let mut last = 0.;
        let mut y = 0.;
        for name in actions {
            let item = find(name);
            let point = item.absolute_position();
            let size = item.size();
            assert!(size.width >= 24. && size.height >= 24., "{name}: {size:?}");
            assert!(
                point.x >= last && point.x + size.width <= width - 25.,
                "archive action {name} outside its rail at {width}: {point:?} {size:?}"
            );
            assert!(point.y >= 0. && point.y + size.height <= 320.);
            assert!(
                point.y >= start.y + body_size.height - 0.5
                    || point.x >= start.x + body_size.width - 0.5,
                "{name} intersects the session target at {width}"
            );
            if last > 0. {
                assert!((point.y - y).abs() <= 0.5);
                click((point.x + last) / 2., y + 12.);
            }
            last = point.x + size.width;
            y = point.y;
        }
        let play = find(actions[0]);
        click(play.absolute_position().x + 5., y + 5.);
        assert_eq!(count.replace(0), 1);
        assert_eq!(opened.get(), 0, "a toolbar gap opened the session");
        click(start.x + 55., start.y + body_size.height * 0.5);
        assert_eq!(opened.replace(0), 1);

        archive.set_renaming_index(0);
        assert!(
            ElementHandle::find_by_accessible_label(&archive, actions[4])
                .next()
                .is_none()
        );
        assert!(find(save).absolute_position().x < width - 24.);
        archive.set_renaming_index(-1);
        archive.set_confirm_delete_title(title.repeat(22).into());
        archive.set_confirm_delete_index(41);
        let keep = find(cancel);
        let pos = keep.absolute_position();
        assert!(pos.y >= 0. && pos.y + keep.size().height <= 320.);
        press_key(window, Key::Tab);
        press_key(window, Key::Escape);
        assert_eq!(dismissed.replace(0), 1);
        archive.set_confirm_delete_index(-1);
        // Observe the closed dialog as the host does between distinct clicks.
        // Otherwise the same conditional component and its focus stay alive.
        assert!(ElementHandle::find_by_accessible_label(&archive, cancel)
            .next()
            .is_none());
        archive.set_confirm_resummary_index(0);
        let _ = find(cancel);
        press_key(window, Key::Tab);
        press_key(window, Key::Tab);
        press_key(window, Key::Return);
        assert_eq!(dismissed.replace(0), 2);
        archive.set_confirm_resummary_index(-1);
    }
    archive.hide().expect("hide archive");
}

fn check_transcript_actions(labels: [&str; 8]) {
    use slint::platform::{PointerEventButton, WindowEvent};

    let [copy_all, copy_selection, copied, next_match, select_all, play, cancel, seek] = labels;
    let transcript = ui::TranscriptWindow::new().expect("create transcript");
    let window = transcript.window();
    let line = ui::TranscriptLine {
        text: "One long question".into(),
        display_text: "One long question".into(),
        speaker: "Speaker".into(),
        offset_label: "00:08".into(),
        ..Default::default()
    };
    transcript.set_lines(slint::ModelRc::new(slint::VecModel::from(vec![line; 4])));
    transcript.set_can_diarize(true);
    transcript.set_has_audio(true);
    transcript.set_time_text("00:08 / 01:04".into());
    transcript.set_marked_count(1);
    transcript.set_capture_pending(true);
    transcript.set_capture_text("Test selection ".repeat(20).into());
    let selected = Rc::new(Cell::new(0));
    let copied_rows = selected.clone();
    transcript.on_copy_selected_requested(move || copied_rows.set(copied_rows.get() + 1));
    let direction = Rc::new(Cell::new(0));
    let jumps = direction.clone();
    transcript.on_search_jump(move |step| jumps.set(step));
    let toggled = Rc::new(Cell::new(false));
    let check = toggled.clone();
    transcript.on_toggle_all(move |on| check.set(on));
    transcript.show().expect("show transcript");
    let find = |name| {
        ElementHandle::find_by_accessible_label(&transcript, name)
            .next()
            .unwrap_or_else(|| panic!("missing transcript control: {name}"))
    };
    let click = |name| {
        let item = find(name);
        let point = item.absolute_position();
        let size = item.size();
        let position =
            slint::LogicalPosition::new(point.x + size.width * 0.8, point.y + size.height * 0.5);
        let button = PointerEventButton::Left;
        window.dispatch_event(WindowEvent::PointerPressed { position, button });
        window.dispatch_event(WindowEvent::PointerReleased { position, button });
    };
    for (width, height) in [(720., 560.), (480., 320.), (640., 410.)] {
        window.set_size(LogicalSize::new(width, height));
        for label in [
            copy_all,
            copy_selection,
            next_match,
            select_all,
            play,
            cancel,
        ] {
            let item = find(label);
            let start = item.absolute_position();
            let size = item.size();
            assert!(
                size.height >= 24.0 && size.width >= 24.0,
                "{label}: {size:?}"
            );
            assert!(
                start.x >= 0.
                    && start.y >= 0.
                    && start.x + size.width <= width + 0.5
                    && start.y + size.height <= height + 0.5,
                "{label} at {start:?} with {size:?} in {width}x{height}"
            );
        }
        let cancel_button = find(cancel);
        assert!(
            cancel_button.absolute_position().y + cancel_button.size().height
                <= find(play).absolute_position().y + 0.5
        );
    }
    click(copy_selection);
    click(next_match);
    assert_eq!(selected.get(), 0);
    assert_eq!(direction.get(), 0);
    click(select_all);
    assert!(toggled.get());
    transcript.set_checked_count(1);
    click(copy_selection);
    assert_eq!(selected.get(), 1);
    transcript.set_selection_copied(true);
    assert!(find(copied).absolute_position().x > find(copy_all).absolute_position().x);
    transcript.set_selection_copied(false);
    transcript.set_copied(true);
    assert!(find(copied).absolute_position().x < find(copy_selection).absolute_position().x);
    transcript.set_search_query("question".into());
    transcript.set_search_count(2);
    click(next_match);
    assert_eq!(direction.get(), 1);
    // Even after tabbing, Escape closes the prompt and keeps the editor.
    use slint::platform::Key;
    let seek_to = Rc::new(Cell::new(-1.0));
    let observed = seek_to.clone();
    transcript.on_seek_fraction(move |value| observed.set(value));
    click(seek);
    assert!((seek_to.get() - 0.8).abs() < 0.02);
    transcript.set_progress(0.5);
    for (key, target) in [
        (Key::LeftArrow, 0.49),
        (Key::RightArrow, 0.51),
        (Key::Home, 0.0),
        (Key::End, 1.0),
    ] {
        press_key(window, key);
        assert!((seek_to.get() - target).abs() < 0.001);
    }
    transcript.on_close_requested(|| panic!("confirmation closed the transcript"));
    transcript.on_run_diarization(|| panic!("speaker names must remain unchanged"));
    for key in [Key::Escape, Key::Return] {
        transcript.set_confirm_rediar(true);
        let _ = find(cancel);
        press_key(window, Key::Tab);
        if key == Key::Return {
            press_key(window, Key::Tab);
        }
        press_key(window, key);
        assert!(!transcript.get_confirm_rediar());
    }
    transcript.hide().expect("hide transcript");
}

fn assert_queue_tab_selection() {
    let queue = ui::QuestionsQueueWindow::new().expect("create questions queue");
    queue.window().set_size(LogicalSize::new(650.0, 590.0));
    let labels = ["Ready (0)", "Needs review (0)", "Live transcript"];
    let tab = |index: usize| {
        ElementHandle::find_by_accessible_label(&queue, labels[index])
            .next()
            .expect("find queue tab")
    };
    for (index, active) in [(0, 0), (1, 1), (1, 1), (2, 2), (0, 0)] {
        tab(index).invoke_accessible_default_action();
        assert_eq!(queue.get_active_tab(), active);
        for candidate in 0..labels.len() {
            assert_eq!(
                tab(candidate).accessible_checked(),
                Some(candidate == index)
            );
        }
    }
}

#[test]
fn open_tile_controls_stay_inside_1280_in_english_and_russian() {
    i_slint_backend_testing::init_no_event_loop();

    let english = ui::OverlayBarWindow::new().expect("create English bar");
    assert_open_tile_geometry(&english, "close all", "+ tile", &ENGLISH_CHIPS);
    assert_compact_geometry(&english, &ENGLISH_CHIPS);
    assert_memory_footer_geometry(&english, "App RAM");
    assert_confirming_geometry(&english, "Yes", "No");
    assert_questions_chip_geometry(&english, "Questions", &ENGLISH_CHIPS);
    assert_paging_at_default_width(&ENGLISH_CHIPS, "Back", "Next");
    assert_queue_tab_selection();
    check_tray_keyboard();
    check_archive_actions(
        [
            "Play recording",
            "View transcript",
            "Rename session",
            "Suggest name",
            "View summary",
            "Recreate summary",
            "Coaching",
            "Delete session",
        ],
        "Save name",
        "Cancel",
    );
    check_capture_picker([
        "Description",
        "Practice",
        "Translation",
        "Screen text",
        "Send to model",
    ]);
    check_answer_transport([
        "Back 10 seconds",
        "Pause / resume reading aloud",
        "Forward 15 seconds",
        "Stop reading aloud",
        "Reading speed: 1.25x",
        "Read this part aloud",
        "Send",
        "Record a follow-up",
        "Dismiss audio message",
    ]);
    check_transcript_actions([
        "Copy all",
        "Copy selected",
        "Copied [ok]",
        "Next match",
        "Select all",
        "Play recording",
        "Cancel",
        "Playback position",
    ]);

    slint::select_bundled_translation("ru").expect("select Russian translation");
    let russian = ui::OverlayBarWindow::new().expect("create Russian bar");
    assert_open_tile_geometry(&russian, "закрыть все", "+ тайл", &RUSSIAN_CHIPS);
    assert_compact_geometry(&russian, &RUSSIAN_CHIPS);
    assert_memory_footer_geometry(&russian, "RAM приложения");
    assert_confirming_geometry(&russian, "Да", "Нет");
    assert_questions_chip_geometry(&russian, "Вопросы", &RUSSIAN_CHIPS);
    assert_paging_at_default_width(&RUSSIAN_CHIPS, "Назад", "Далее");
    check_archive_actions(
        [
            "Воспроизвести запись",
            "Открыть стенограмму",
            "Переименовать сессию",
            "Предложить название",
            "Просмотреть конспект",
            "Пересоздать конспект",
            "Коучинг",
            "Удалить сессию",
        ],
        "Сохранить название",
        "Отмена",
    );
    check_capture_picker([
        "Описание",
        "Тренировка",
        "Перевод",
        "Текст с экрана",
        "Отправить модели",
    ]);
    check_answer_transport([
        "Назад на 10 секунд",
        "Пауза / продолжение озвучки",
        "Вперёд на 15 секунд",
        "Остановить озвучку",
        "Скорость чтения: 1.25x",
        "Озвучить этот фрагмент",
        "Отправить",
        "Записать уточнение",
        "Закрыть сообщение о звуке",
    ]);
    check_transcript_actions([
        "Копировать всё",
        "Копировать выбранное",
        "Скопировано",
        "Следующее совпадение",
        "Выделить всё",
        "Воспроизвести запись",
        "Отмена",
        "Позиция воспроизведения",
    ]);
}

#[test]
fn open_tile_controls_keep_their_text_labels() {
    let source =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/overlay_bar.slint"))
            .expect("read overlay bar source");

    assert!(source.contains("label: @tr(\"close all\");"));
    assert!(source.contains("label: @tr(\"+ tile ({})\", root.open-tiles);"));
    assert!(!source.contains("@image-url(\"../assets/icons/trash.svg\")"));
    assert!(!source.contains("@image-url(\"../assets/icons/tiles.svg\")"));
}
