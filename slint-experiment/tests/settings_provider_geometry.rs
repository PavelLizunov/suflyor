//! Provider groups must report their wrapped height to the Settings scroll area.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use i_slint_backend_testing::ElementHandle;
use slint::{ComponentHandle, LogicalPosition, LogicalSize};

mod ui {
    slint::include_modules!();
}

fn labelled(win: &ui::SettingsWindow, label: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(win, label)
        .next()
        .unwrap_or_else(|| panic!("missing Settings element: {label}"))
}

fn count_labelled(win: &ui::SettingsWindow, label: &str) -> usize {
    ElementHandle::find_by_accessible_label(win, label).count()
}

fn scroll_to_end(win: &ui::SettingsWindow, width: f32) {
    win.window()
        .dispatch_event(slint::platform::WindowEvent::PointerScrolled {
            position: LogicalPosition::new(width - 40.0, 500.0),
            delta_x: 0.0,
            delta_y: -100_000.0,
        });
    slint::platform::update_timers_and_animations();
}

fn card_for(win: &ui::SettingsWindow, title: &str) -> ElementHandle {
    let title = labelled(win, title);
    let pos = title.absolute_position();
    ElementHandle::find_by_element_type_name(win, "SettingsCard")
        .filter(|card| {
            let origin = card.absolute_position();
            let size = card.size();
            pos.x >= origin.x
                && pos.x < origin.x + size.width
                && (pos.y - origin.y - 12.0).abs() < 1.0
        })
        .min_by(|a, b| a.size().width.total_cmp(&b.size().width))
        .expect("card containing its title")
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
        win.set_active_tab(11);
        win.show().expect("show Settings");
        for width in [720.0, 600.0, 480.0] {
            win.window().set_size(LogicalSize::new(width, 600.0));

            // External server: exactly one catalogue, fully above the
            // provider selector and both server connection forms.
            win.set_ai_provider_index(2);
            scroll_to_end(&win, width);
            assert_eq!(
                count_labelled(&win, download_catalog),
                1,
                "{language} {width}px: external-server catalogue is not shown exactly once"
            );
            assert_eq!(
                count_labelled(&win, local_catalog),
                0,
                "{language} {width}px: the local catalogue also renders for an external server"
            );
            let card = card_for(&win, download_catalog);
            let card_bottom = card.absolute_position().y + card.size().height;
            for below in [answers_header, server_button, test] {
                let element = labelled(&win, below);
                assert!(
                    element.absolute_position().y >= card_bottom + 8.0 - 0.5,
                    "{language} {width}px: {below} is not below the model catalogue: card bottom={card_bottom}, element top={}",
                    element.absolute_position().y
                );
            }

            // Local engine: the searchable catalogue swaps in, still exactly
            // one card, above the provider selector.
            win.set_ai_provider_index(1);
            scroll_to_end(&win, width);
            assert_eq!(
                count_labelled(&win, local_catalog),
                1,
                "{language} {width}px: local catalogue is not shown exactly once"
            );
            assert_eq!(
                count_labelled(&win, download_catalog),
                0,
                "{language} {width}px: the external catalogue also renders for the local engine"
            );
            let local_card = card_for(&win, local_catalog);
            let header = labelled(&win, answers_header);
            assert!(
                local_card.absolute_position().y + local_card.size().height
                    <= header.absolute_position().y - 8.0 + 0.5,
                "{language} {width}px: local catalogue overlaps the provider selector: card bottom={}, header top={}",
                local_card.absolute_position().y + local_card.size().height,
                header.absolute_position().y
            );

            let card = card_for(&win, capabilities);
            let caption = labelled(&win, caption);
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
        assert!(count_labelled(&win, no_matches) > 0);
        win.set_local_ai_installing(true);
        assert_eq!(count_labelled(&win, no_matches), 0);
        assert!(count_labelled(&win, engine) > 0);
        assert!(count_labelled(&win, cancel) > 0);
        assert_eq!(win.get_ai_provider_index(), 2);
        win.set_local_ai_installing(false);
        assert!(count_labelled(&win, no_matches) > 0);
        win.hide().expect("hide Settings");
    }
}
