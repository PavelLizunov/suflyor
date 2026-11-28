//! Provider groups must report their wrapped height to the Settings scroll area.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use i_slint_backend_testing::ElementHandle;
use slint::{
    ComponentHandle, LogicalPosition, LogicalSize, Model, ModelRc, SharedString, VecModel,
};

mod ui {
    slint::include_modules!();
}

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

#[test]
fn provider_cards_contain_wrapped_content_in_both_languages() {
    i_slint_backend_testing::init_no_event_loop();
    for (
        language,
        download_catalog,
        local_catalog,
        answers_header,
        server_button,
        test,
        capabilities,
        caption,
    ) in [
        (
            "",
            "Models on this PC",
            "Choose a model",
            "Where answers come from",
            "Connect by address…",
            "Test OpenAI connection",
            "What the model can do",
            "Fast answers can search the web and read public pages when enabled: at most two lookups with a 15-second lookup budget. The model decides when to look up; web queries go to DuckDuckGo. A server without tool support answers without web lookup.",
        ),
        (
            "ru",
            "Модели на этом ПК",
            "Выберите модель",
            "Откуда брать ответы",
            "Подключить по адресу…",
            "Проверить подключение OpenAI",
            "Возможности модели",
            "Быстрые ответы тоже могут искать в интернете и читать публичные страницы, если поиск включён: до двух обращений с общим бюджетом поиска 15 секунд. Модель решает, когда искать; запросы отправляются в DuckDuckGo. Сервер без поддержки инструментов отвечает без веб-поиска.",
        ),
    ] {
        if !language.is_empty() {
            slint::select_bundled_translation(language).expect("select interface language");
        }
        let win = ui::SettingsWindow::new().expect("create Settings");
        win.on_model_options_with_prompt(|ids, prompt| {
            ModelRc::new(VecModel::from(std::iter::once(prompt).chain(ids.iter()).collect::<Vec<_>>()))
        });
        win.set_active_tab(11);
        win.show().expect("show Settings");
        for width in [720.0, 600.0, 480.0] {
            win.window().set_size(LogicalSize::new(width, 600.0));

            for (provider, title, other) in [(2, download_catalog, local_catalog), (1, local_catalog, download_catalog)] {
                win.set_ai_provider_index(provider);
                let labels = [title, other, answers_header, server_button, test];
                let elements = page_matches(&win, width, &labels);
                assert_eq!(elements[0].len(), 1, "{language} {width}px: expected one {title}");
                assert!(elements[1].is_empty(), "{language} {width}px: also found {other}");
                let display = elements[2].iter().filter_map(ElementHandle::accessible_value)
                    .find(|value| !value.is_empty())
                    .expect("the active provider is readable from its selector");
                let expected = match (provider, language) {
                    (1, "ru") => "Модель на этом ПК",
                    (1, _) => "Model on this PC",
                    _ => "OpenAI API (Responses)",
                };
                assert_eq!(display.as_str(), expected, "selected provider at {width}px");
                let catalog = card_for(&win, width, title);
                let bottom = catalog.absolute_position().y + catalog.size().height;
                for i in 2..(if provider == 2 { labels.len() } else { labels.len() - 1 }) {
                    let element = elements[i].first().unwrap_or_else(|| panic!("missing {}", labels[i]));
                    assert!(element.absolute_position().y >= bottom + 7.5,
                        "{language} {width}px: {} overlaps {title}", labels[i]);
                }
            }
            let card = card_for(&win, width, capabilities);
            let captions = page_matches(&win, width, &[caption]);
            let caption = captions[0].first().expect("capability caption is reachable");
            let caption_bottom = caption.absolute_position().y + caption.size().height;
            let card_bottom = card.absolute_position().y + card.size().height;
            assert!(
                caption_bottom <= card_bottom - 12.0 + 0.5,
                "{language} {width}px: capability caption clipped: caption bottom={caption_bottom}, card bottom={card_bottom}"
            );
        }
        win.set_ai_provider_index(2);
        win.set_models_installed_only(true);
        win.set_model_search("missing-model-test".into());
        let (no_matches, engine, cancel) = if language == "ru" {
            ("Нет моделей по этому фильтру.", "Встроенный движок + Gemma 4 12B", "Отмена")
        } else {
            ("No models match this filter.", "Built-in engine + Gemma 4 12B", "Cancel")
        };
        assert!(!page_matches(&win, 480.0, &[no_matches])[0].is_empty());
        win.set_local_ai_installing(true);
        let matches = page_matches(&win, 480.0, &[no_matches, engine, cancel]);
        assert!(matches[0].is_empty());
        assert!(!matches[1].is_empty() && !matches[2].is_empty());
        assert_eq!(win.get_ai_provider_index(), 2);
        win.set_local_ai_installing(false);
        assert!(!page_matches(&win, 480.0, &[no_matches])[0].is_empty());

        // Actual accessible values catch native ComboBox clamping to the first
        // advertised ID even when the host has requested index -1.
        win.set_local_connect_auto(false);
        win.set_local_connect_open(true);
        win.set_server_model("manual-alias".into());
        win.set_server_index(-1);
        win.set_server_options(ModelRc::from([
            SharedString::from("listed-first"),
            SharedString::from("listed-second"),
        ]));
        let (label, prompt) = if language == "ru" {
            ("Доступные модели", "Выберите модель…")
        } else {
            ("Available models", "Select a model…")
        };
        let pickers = page_matches(&win, 480.0, &[label]);
        let picker = pickers[0].first().expect("available models picker");
        assert_eq!(picker.accessible_value().as_deref(), Some(prompt));
        assert_eq!(win.get_server_model().as_str(), "manual-alias");
        win.set_server_index(1);
        slint::platform::update_timers_and_animations();
        assert_eq!(picker.accessible_value().as_deref(), Some("listed-second"));
        win.set_server_index(-1);
        slint::platform::update_timers_and_animations();
        assert_eq!(picker.accessible_value().as_deref(), Some(prompt));
        win.hide().expect("hide Settings");
    }
}
