//! Offline output-shape checks and an opt-in live eval on synthetic inputs.
//!
//! ```text
//! SUFLYOR_EVAL=1 SUFLYOR_EVAL_BASE_URL=http://127.0.0.1:8080/v1 \
//!   SUFLYOR_EVAL_MODEL=local-model cargo test --manifest-path overlay-backend/Cargo.toml \
//!   --test ai_eval -- --ignored --nocapture
//! ```
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use overlay_backend::ai::{self, ChatMessage, MessageContent};
use url::{Host, Url};

const HEADINGS: [&str; 3] = ["Решения", "Действия", "Риски"];
const TRANSCRIPT: &str =
    "The team chose Friday for the demo. Nina will book a room. The projector may be unavailable.";
const TRANSLATION_INPUT: &str = "The team chose Friday for the demo.";

fn summary_has_all_headings(summary: &str, headings: &[&str]) -> bool {
    headings.iter().all(|heading| {
        let expected = heading.to_lowercase();
        summary.lines().any(|line| {
            line.trim()
                .strip_prefix("## ")
                .is_some_and(|text| text.trim().to_lowercase() == expected)
        })
    })
}

/// Require a majority of Russian letters and reject a verbatim English echo
/// even if it has a Cyrillic introduction.
fn looks_like_russian_translation(output: &str, source: &str) -> bool {
    let russian_letters = output
        .chars()
        .filter(|&c| ('А'..='я').contains(&c) || c == 'ё' || c == 'Ё')
        .count();
    let total_letters = output.chars().filter(|c| c.is_alphabetic()).count();
    russian_letters > total_letters / 2
        && !output
            .to_ascii_lowercase()
            .contains(&source.to_ascii_lowercase())
}

fn name_is_clean(name: &str) -> bool {
    const QUOTES: &[char] = &['"', '\'', '«', '»', '“', '”', '‘', '’', '„', '`'];
    let title = name.trim();
    !title.is_empty()
        && title.lines().count() == 1
        && title.chars().count() <= 60
        && title.split_whitespace().count() <= 4
        && !title.starts_with(QUOTES)
        && !title.ends_with(QUOTES)
}

#[test]
fn summary_heading_checker_catches_a_dropped_section() {
    assert!(summary_has_all_headings(
        "## Решения\nПоказ\n## Действия\nБронь\n## Риски\nПроектор",
        &HEADINGS
    ));
    assert!(!summary_has_all_headings(
        "## Решения\nПоказ\n## Действия\nОбсудили риски\n## Риски проекта",
        &HEADINGS
    ));
}

#[test]
fn translate_echo_detector() {
    for invalid in [
        "",
        "123!",
        TRANSLATION_INPUT,
        "Да. The team chose Friday for the demo.",
        "Команда выбрала пятницу для демонстрации. The team chose Friday for the demo.",
    ] {
        assert!(!looks_like_russian_translation(invalid, TRANSLATION_INPUT));
    }
    assert!(looks_like_russian_translation(
        "Команда выбрала пятницу для показа (demo).",
        TRANSLATION_INPUT
    ));
}

#[test]
fn auto_name_contract() {
    assert!(name_is_clean("Путь к высокому доходу"));
    for invalid in [
        "\"Показ в пятницу\"",
        "«Показ в пятницу»",
        "“Показ в пятницу”",
        "Показ\nв пятницу",
        "Очень длинное название для показа",
        "",
    ] {
        assert!(!name_is_clean(invalid));
    }
    assert!(!name_is_clean(&"а".repeat(61)));
}

fn loopback_base_url(base_url: &str) -> Option<Url> {
    let url = Url::parse(base_url.trim()).ok()?;
    let loopback = match url.host()? {
        Host::Ipv4(ip) => ip.is_loopback(),
        Host::Ipv6(ip) => ip.is_loopback(),
        Host::Domain(host) => host == "localhost",
    };
    if !loopback
        || !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    Some(url)
}

#[test]
fn eval_endpoint_requires_loopback_without_credentials() {
    for invalid in [
        "http://localhost.example/v1",
        "http://192.0.2.1/v1",
        "http://user@127.0.0.1/v1",
        "http://127.0.0.1/v1?key=value",
    ] {
        assert!(loopback_base_url(invalid).is_none());
    }
    assert_eq!(
        loopback_base_url("http://[::1]:8080/v1/").unwrap().path(),
        "/v1/"
    );
}

#[tokio::test]
#[ignore = "live: set SUFLYOR_EVAL=1, SUFLYOR_EVAL_BASE_URL and SUFLYOR_EVAL_MODEL; run with --ignored"]
async fn live_local_ai_invariants() {
    assert_eq!(
        std::env::var("SUFLYOR_EVAL").ok().as_deref(),
        Some("1"),
        "set SUFLYOR_EVAL=1 to run the live eval"
    );
    let base_url = std::env::var("SUFLYOR_EVAL_BASE_URL").expect("set SUFLYOR_EVAL_BASE_URL");
    let upstream = loopback_base_url(&base_url).expect("use a loopback HTTP(S) base URL");
    let model = std::env::var("SUFLYOR_EVAL_MODEL").expect("set SUFLYOR_EVAL_MODEL");
    let model = model.trim();
    assert!(!model.is_empty(), "SUFLYOR_EVAL_MODEL must be nonempty");

    let complete = |prompt: String, max_tokens| {
        ai::complete(
            upstream.as_str().trim_end_matches('/'),
            "",
            model,
            vec![ChatMessage {
                role: "user".into(),
                content: MessageContent::Text(prompt),
            }],
            max_tokens,
        )
    };

    let summary = complete(
        format!(
            "Summarize in Russian. Use exactly these Markdown section headings: \
                 ## Решения, ## Действия, ## Риски. Keep each section brief.\n\n{TRANSCRIPT}"
        ),
        180,
    )
    .await
    .expect("summary completion failed");
    assert!(
        summary_has_all_headings(&summary, &HEADINGS),
        "missing summary heading: {summary:?}"
    );

    let translation = complete(
        format!(
            "Translate the following sentence from English to Russian. \
                 Return only the translation.\n\n{TRANSLATION_INPUT}"
        ),
        80,
    )
    .await
    .expect("translation completion failed");
    assert!(
        looks_like_russian_translation(&translation, TRANSLATION_INPUT),
        "expected a Russian translation: {translation:?}"
    );

    let title = complete(
        format!(
            "Give this meeting a short Russian title, at most four words. \
                 Return the title alone on one line without quotes.\n\n{TRANSCRIPT}"
        ),
        60,
    )
    .await
    .expect("title completion failed");
    assert!(
        name_is_clean(&title),
        "expected a short, unquoted title: {title:?}"
    );
}
