//! Provider groups must report their wrapped height to the Settings scroll area.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use i_slint_backend_testing::ElementHandle;
use slint::{
    ComponentHandle, LogicalPosition, LogicalSize, Model, ModelRc, SharedString, VecModel,
};
use slint_replay::ui;

fn scroll(win: &ui::SettingsWindow, width: f32, delta: f32) {
    win.window()
        .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
            position: LogicalPosition::new(width - 40.0, 500.0),
            delta_x: 0.0,
            delta_y: delta,
        });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(300));
    slint::platform::update_timers_and_animations();
}

// Slint's accessibility search returns only items intersecting the current
// clip. Keep their handles as we scroll so positions from different viewports
// can later be read at the same scroll offset.
fn page_matches(win: &ui::SettingsWindow, width: f32, labels: &[&str]) -> Vec<Vec<ElementHandle>> {
    scroll(win, width, 100_000.0);
    let top = ElementHandle::find_by_element_type_name(win, "SettingsCard")
        .next()
        .expect("first visible settings card");
    let mut found = vec![Vec::<ElementHandle>::new(); labels.len()];
    for _ in 0..100 {
        for (label, matches) in labels.iter().zip(&mut found) {
            for item in ElementHandle::find_by_accessible_label(win, label) {
                let y = item.absolute_position().y;
                if !matches
                    .iter()
                    .any(|old| (old.absolute_position().y - y).abs() < 0.5)
                {
                    matches.push(item);
                }
            }
        }
        let y = top.absolute_position().y;
        scroll(win, width, -250.0);
        if (top.absolute_position().y - y).abs() < 0.5 {
            return found;
        }
    }
    panic!("scroll never reached the end of the settings page ({width}px)");
}

fn card_for(win: &ui::SettingsWindow, width: f32, title: &str) -> ElementHandle {
    scroll(win, width, 100_000.0);
    for _ in 0..100 {
        if let Some(heading) = ElementHandle::find_by_accessible_label(win, title).next() {
            let pos = heading.absolute_position();
            if let Some(card) = ElementHandle::find_by_element_type_name(win, "SettingsCard")
                .filter(|card| {
                    let origin = card.absolute_position();
                    let size = card.size();
                    pos.x >= origin.x
                        && pos.x < origin.x + size.width
                        && (pos.y - origin.y - 12.0).abs() < 1.0
                })
                .min_by(|a, b| a.size().width.total_cmp(&b.size().width))
            {
                return card;
            }
        }
        scroll(win, width, -250.0);
    }
    panic!("missing card containing its heading: {title} ({width}px)");
}

fn assert_inside(width: f32, item: &ElementHandle, label: &str) {
    let x = item.absolute_position().x;
    let right = x + item.size().width;
    assert!(
        x >= -0.5 && right <= width + 0.5 && item.size().width > 0.0,
        "{label} outside {width}px window: {x}..{right}"
    );
}

fn assert_separate(first: &ElementHandle, next: &ElementHandle, width: f32) {
    let a = first.absolute_position();
    let b = next.absolute_position();
    let size = first.size();
    assert!(
        a.x + size.width + 3.5 <= b.x || a.y + size.height + 3.5 <= b.y,
        "overlap at {width}px: {a:?} {size:?}, {b:?} {:?}",
        next.size()
    );
}

fn check_settings_rows(ru: bool) {
    let win = ui::SettingsWindow::new().expect("create Settings");
    let actions = if ru {
        ["Проверить всё", "Копировать отчёт", "Собрать логи"]
    } else {
        ["Check all", "Copy report", "Collect logs"]
    };
    for width in [720.0, 480.0, 578.0, 900.0] {
        win.window().set_size(LogicalSize::new(width, 720.0));
        win.set_active_tab(13);
        let buttons = page_matches(&win, width, &actions);
        for (items, label) in buttons.iter().zip(actions) {
            assert_eq!(items.len(), 1, "{label}");
            let item = &items[0];
            assert_inside(width, item, label);
            assert!(item.size().height >= 24.0 && item.size().width >= 80.0);
        }
        for pair in buttons.windows(2) {
            assert_separate(&pair[0][0], &pair[1][0], width);
        }
        win.set_active_tab(3);
        scroll(&win, width, 100_000.0);
        let label = if ru { "Язык" } else { "Language" };
        let mut language = ElementHandle::find_by_accessible_label(&win, label);
        let caption = language.next().expect("visible language caption");
        let field = language.next().expect("language combo");
        assert_inside(width, &caption, label);
        assert_inside(width, &field, label);
        assert_separate(&caption, &field, width);
    }
}

fn check_tab_navigation(ru: bool) {
    use slint::platform::{Key, PointerEventButton, WindowEvent};

    let win = ui::SettingsWindow::new().expect("create Settings");
    let window = win.window();
    let settle = || {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(300));
        slint::platform::update_timers_and_animations();
    };
    let press = |key: Key| {
        let text: SharedString = key.into();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
        settle();
    };
    let visible = |name| {
        let item = ElementHandle::find_by_accessible_label(&win, name)
            .next()
            .unwrap_or_else(|| panic!("missing visible settings tab: {name}"));
        let pos = item.absolute_position();
        assert!(
            pos.y >= 0. && pos.y + item.size().height <= 320.,
            "{name} at {pos:?}"
        );
        LogicalPosition::new(pos.x + 40., pos.y + 13.)
    };
    win.set_active_tab(10);
    win.show().expect("show Settings");
    window.set_size(LogicalSize::new(480., 320.));
    settle();
    let profile = if ru {
        "Профиль + контекст"
    } else {
        "Profile + context"
    };
    let click = |name| {
        let position = visible(name);
        let button = PointerEventButton::Left;
        window.dispatch_event(WindowEvent::PointerPressed { position, button });
        window.dispatch_event(WindowEvent::PointerReleased { position, button });
        settle();
    };
    click(if ru { "Коучинг" } else { "Coaching" });
    assert_eq!(win.get_active_tab(), 1);
    click(profile);
    assert_eq!(win.get_active_tab(), 10);
    click(profile);
    for _ in 0..16 {
        press(Key::Tab);
    }
    visible(if ru { "Память" } else { "Memory" });
    assert_eq!(win.get_active_tab(), 10);
    press(Key::Return);
    assert_eq!(win.get_active_tab(), 14);
    win.hide().expect("hide Settings");
}

#[test]
fn model_sources_keep_a_single_form_and_wrap_errors_in_both_languages() {
    i_slint_backend_testing::init_no_event_loop();
    for ru in [false, true] {
        if ru {
            slint::select_bundled_translation("ru").expect("Russian UI");
        }
        check_settings_rows(ru);
        check_tab_navigation(ru);
        let tr = |en, russian| if ru { russian } else { en };
        let now = tr("Model for answers", "Модель для ответов");
        let change = tr("Change model", "Сменить модель");
        let picker = tr("Choose a model for answers", "Выберите модель для ответов");
        let source = tr("On this PC", "На этом ПК");
        let downloads = tr("Download models", "Скачать модели");
        let cloud = tr("Cloud services", "Облачные сервисы");
        let advanced = tr("Advanced", "Дополнительно");
        let back = tr("Back", "Назад");
        let catalogue = tr("Models on this PC", "Модели на этом ПК");
        let address = tr("Server address", "Адрес сервера");
        let token = tr("Token (optional)", "Токен (необязательно)");
        let id = tr("Model ID", "ID модели");
        let apply = tr("Test and apply", "Проверить и применить");
        let list = tr("Available models", "Доступные модели");
        let prompt = tr("Select a model…", "Выберите модель…");
        let error = tr("The server could not verify the selected model. Check the address, token and model and try again.", "Сервер не смог проверить выбранную модель. Проверьте адрес, токен и название модели и повторите попытку.");
        let win = ui::SettingsWindow::new().expect("create Settings");
        win.on_model_options_with_prompt(|ids, prompt| {
            ModelRc::new(VecModel::from(
                std::iter::once(prompt)
                    .chain(ids.iter())
                    .collect::<Vec<_>>(),
            ))
        });
        win.set_active_tab(11);
        win.set_server_options(ModelRc::from([
            SharedString::from("listed-first"),
            SharedString::from("listed-second"),
            SharedString::from(
                "namespace/production-model-with-a-very-long-quantization-and-revision-identifier",
            ),
        ]));
        win.set_server_model("manual-alias".into());
        win.set_server_index(-1);
        win.set_server_url("https://example.test/custom/v1/models".into());
        win.set_cloud_service_index(0);
        win.show().expect("show Settings");

        for width in [720.0, 600.0, 480.0] {
            win.window().set_size(LogicalSize::new(width, 600.0));
            win.set_ai_provider_index(2);
            win.set_model_advanced_open(false);
            win.set_model_source_page(5);
            win.set_now_state(5);
            win.set_now_title("Fixture model".into());
            let home = page_matches(
                &win,
                width,
                &[now, change, advanced, picker, catalogue, address, downloads],
            );
            assert_eq!(home[0].len(), 1);
            assert_eq!(home[1].len(), 1);
            assert_eq!(home[2].len(), 1);
            assert!(home[3..].iter().all(Vec::is_empty));
            assert_inside(width, &home[1][0], change);
            assert_inside(width, &home[2][0], advanced);
            assert_separate(&home[1][0], &home[2][0], width);
            for (page, state) in [(5, 4), (6, 5)] {
                win.set_now_state(state);
                win.set_model_source_page(page);
                let choices = page_matches(
                    &win,
                    width,
                    &[picker, source, downloads, cloud, address, catalogue, now],
                );
                for items in &choices[..4] {
                    assert_eq!(items.len(), 1);
                    assert_inside(width, &items[0], "model choice");
                }
                assert!(choices[4..].iter().all(Vec::is_empty));
                assert_separate(&choices[1][0], &choices[2][0], width);
                assert_eq!(win.get_ai_provider_index(), 2);
            }
            win.set_model_source_page(0);
            let local = page_matches(&win, width, &[back, catalogue, address, downloads]);
            assert_eq!(local[0].len(), 1);
            assert_eq!(local[1].len(), 1);
            assert!(local[0][0].absolute_position().y < local[1][0].absolute_position().y);
            assert!(local[2].is_empty() && local[3].is_empty());
            win.set_model_source_page(7);
            let setup = page_matches(
                &win,
                width,
                &[
                    tr("Open a GGUF file", "Открыть файл GGUF"),
                    downloads,
                    catalogue,
                    address,
                ],
            );
            assert_eq!(setup[0].len(), 1);
            assert!(setup[1..].iter().all(Vec::is_empty));
            let storage = tr("Model storage", "Папка моделей");
            let engines = tr("Model files and engines", "Файлы моделей и движки");
            win.set_model_advanced_open(true);
            for page in [0, 3, 4] {
                win.set_model_source_page(page);
                let tools = page_matches(&win, width, &[storage, engines, catalogue, address]);
                assert_eq!(tools[0].len(), 1);
                assert_eq!(tools[1].len(), 1);
                assert!(tools[2].is_empty() && tools[3].is_empty());
                assert_eq!(win.get_ai_provider_index(), 2);
            }
            win.set_model_advanced_open(false);
            for page in [1, 2] {
                win.set_model_source_page(page);
                win.set_server_status("".into());
                let parent = if page == 1 {
                    tr("Back to servers", "К списку серверов")
                } else {
                    back
                };
                let labels = [address, token, id, list, apply, error, catalogue, parent];
                let before = page_matches(&win, width, &labels);
                assert!(before[5].is_empty() && before[6].is_empty());
                let baseline: Vec<_> = before[..5]
                    .iter()
                    .zip(&labels)
                    .map(|(items, label)| {
                        let item = items.first().unwrap_or_else(|| {
                            panic!("missing {label} on page {page} at {width}px")
                        });
                        (item.absolute_position().x, item.size().width)
                    })
                    .collect();
                win.set_server_status(error.into());
                let after = page_matches(&win, width, &labels);
                for ((before, after), label) in baseline.iter().zip(&after[..5]).zip(&labels[..5]) {
                    assert_eq!(after.len(), 1, "expected one {label}, {width}px");
                    assert_inside(width, &after[0], label);
                    assert!((before.0 - after[0].absolute_position().x).abs() <= 1.0);
                    assert!((before.1 - after[0].size().width).abs() <= 1.0);
                }
                let selector = &after[7][0];
                assert!(
                    selector.absolute_position().x + selector.size().width <= width - 15.5,
                    "back button reaches the scrollbar on page {page} at {width}px"
                );
                let message = &after[5][0];
                let button = &after[4][0];
                assert_inside(width, message, error);
                assert!(
                    message.absolute_position().y
                        >= button.absolute_position().y + button.size().height - 0.5
                );
                assert_eq!(after[3][0].accessible_value().as_deref(), Some(prompt));
                assert_eq!(win.get_server_model().as_str(), "manual-alias");
                assert_eq!(win.get_ai_provider_index(), 2);
            }
            win.set_ai_provider_index(1);
            win.set_model_source_page(0);
            win.set_model_advanced_open(true);
            let measure = tr("Measure model speed", "Измерить скорость модели");
            let stop = tr("Cancel", "Отмена");
            win.set_model_speed_running(true);
            let speed = card_for(&win, width, tr("Model speed", "Скорость модели"));
            let actions = page_matches(&win, width, &[measure, stop]);
            assert_eq!(actions[0].len(), 1);
            assert_eq!(actions[1].len(), 1);
            assert_inside(width, &actions[0][0], measure);
            assert_inside(width, &actions[1][0], stop);
            assert_separate(&actions[0][0], &actions[1][0], width);
            let cancel = &actions[1][0];
            assert!(
                cancel.absolute_position().x + cancel.size().width
                    <= speed.absolute_position().x + speed.size().width - 11.5
            );
            win.set_model_speed_running(false);
            assert!(page_matches(&win, width, &[stop])[0].is_empty());
            let capabilities = tr("What the model can do", "Возможности модели");
            let caption = tr(
                "Fast answers can search the web and read public pages when enabled: at most two lookups with a 15-second lookup budget. The model decides when to look up; web queries go to DuckDuckGo. A server without tool support answers without web lookup.",
                "Быстрые ответы тоже могут искать в интернете и читать публичные страницы, если поиск включён: до двух обращений с общим бюджетом поиска 15 секунд. Модель решает, когда искать; запросы отправляются в DuckDuckGo. Сервер без поддержки инструментов отвечает без веб-поиска.");
            let card = card_for(&win, width, capabilities);
            let captions = page_matches(&win, width, &[caption]);
            let text = &captions[0][0];
            assert!(
                text.absolute_position().y + text.size().height
                    <= card.absolute_position().y + card.size().height - 11.5
            );
        }
        let none = tr(
            "No models match this filter.",
            "Нет моделей по этому фильтру.",
        );
        let cancel = tr("Cancel", "Отмена");
        win.set_model_advanced_open(false);
        let empty = tr(
            "No local answer models found. Choose a server or download a model.",
            "На этом ПК нет моделей для ответов. Выберите сервер или скачайте модель.",
        );
        assert!(!page_matches(&win, 480.0, &[empty])[0].is_empty());
        win.set_model_search("unknown".into());
        assert!(!page_matches(&win, 480.0, &[none])[0].is_empty());
        win.set_catalogue_rows(ModelRc::from([ui::CatalogueRow {
            title: "Fixture GGUF".into(),
            job: 1,
            ..Default::default()
        }]));
        let finding = page_matches(&win, 480.0, &[none, "Fixture GGUF", cancel]);
        assert!(finding[0].is_empty());
        assert!(!finding[1].is_empty() && !finding[2].is_empty());
        win.set_model_advanced_open(true);
        let busy = page_matches(&win, 480.0, &["Fixture GGUF", cancel, catalogue]);
        assert!(!busy[0].is_empty() && !busy[1].is_empty() && busy[2].is_empty());
        win.set_model_advanced_open(false);
        win.set_model_source_page(1);
        win.set_server_index(1);
        let selected = page_matches(&win, 480.0, &[list]);
        assert_eq!(
            selected[0][0].accessible_value().as_deref(),
            Some("listed-second")
        );
        // OpenAI, Anthropic, and Codex cards each expose a single bottom Apply
        // button and an inline F8 screenshot toggle without horizontal overflow.
        let apply_direct = tr("Apply", "Применить");
        let f8_direct = tr(
            "Use for screenshots (F8)",
            "Использовать для скриншотов (F8)",
        );
        let f8_codex = tr(
            "Use this model for screenshots (F8)",
            "Использовать эту модель для скриншотов (F8)",
        );
        win.set_model_source_page(2);
        for width in [720.0, 600.0, 480.0] {
            win.window().set_size(LogicalSize::new(width, 600.0));
            for (svc_idx, f8_lbl) in [(1, f8_direct), (2, f8_direct), (3, f8_codex)] {
                win.set_cloud_service_index(svc_idx);
                let hits = page_matches(&win, width, &[apply_direct, f8_lbl]);
                assert_eq!(
                    hits[0].len(),
                    1,
                    "service {svc_idx} missing Apply button at {width}px"
                );
                assert_eq!(
                    hits[1].len(),
                    1,
                    "service {svc_idx} missing F8 toggle at {width}px"
                );
                assert_inside(width, &hits[0][0], apply_direct);
                assert_inside(width, &hits[1][0], f8_lbl);
                assert!(
                    hits[0][0].absolute_position().y > hits[1][0].absolute_position().y,
                    "Apply must sit below F8 toggle for service {svc_idx} at {width}px"
                );
            }
        }
        win.hide().expect("hide Settings");
    }
}

#[test]
fn subscription_setup_keeps_manual_navigation_and_sign_up_out_of_verified_steps() {
    i_slint_backend_testing::init_no_event_loop();
    let win = ui::WizardWindow::new().expect("create setup wizard");
    win.set_manual_mode(true);
    win.set_p100_mode(true);
    win.set_p100_text_only_option(true);
    win.show().expect("show setup wizard");
    let visible = |label| {
        ElementHandle::find_by_accessible_label(&win, label)
            .next()
            .is_some()
    };
    for phase in [6, 7, 8, 10, 11] {
        win.set_p100_phase(phase);
        slint::platform::update_timers_and_animations();
        assert!(!visible("Next"));
        assert!(!visible("Get a subscription on Boosty"));
        assert!(visible("Change subscription link"), "phase {phase}");
        if phase == 6 {
            assert!(visible("Start working"));
        }
        if phase == 10 {
            assert!(visible("Use Ninitux AI for answers"));
            assert!(!visible("Start working"));
            let activate = |label: &str| {
                ElementHandle::find_by_accessible_label(&win, label)
                    .next()
                    .expect("reachable subscription action")
                    .invoke_accessible_default_action();
                slint::platform::update_timers_and_animations();
            };
            activate("Change subscription link");
            assert!(visible("Check again"));
            assert!(!visible("Use Ninitux AI for answers"));
            win.set_p100_link("invalid replacement".into());
            activate("Keep current link");
            assert!(win.get_p100_link().is_empty());
            assert!(visible("Use Ninitux AI for answers"));
        }
    }
    win.set_p100_phase(0);
    assert!(!visible("Change subscription link"));
    assert!(visible("Check again"));
    win.hide().expect("close setup wizard");
}
