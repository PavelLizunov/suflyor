//! Vision-AI channel — standalone screenshot understanding.
//!
//! Resolved through a SEPARATE endpoint ([`crate::config::Config::vision_endpoint`])
//! so a local text model can keep answering interview questions while
//! screenshots go to a vision-capable model (cloud Sonnet, or a 2nd local
//! vision server). This module is deliberately thin: it owns the fixed capture
//! prompt + the image-message shape, and reuses [`crate::ai::stream_chat`] for
//! all HTTP / SSE / retry / cost / secret-safe error handling.

use crate::ai::{ChatMessage, ContentPart, ImageUrl, MessageContent};
use anyhow::Result;

/// Max tokens for a vision answer. A capture usually asks a single question
/// (read / solve / explain), so a moderate budget keeps latency + cost down.
pub const VISION_MAX_TOKENS: u32 = 1024;

/// Fixed MVP capture prompt (RU). One prompt for now — presets are a later phase.
pub const DEFAULT_VISION_PROMPT: &str = "Что на этом скриншоте? Если это вопрос или \
     задача — ответь по делу и кратко (маркдаун, конкретика). Если это просто экран или \
     текст — кратко опиши суть.";

/// Translate-mode capture prompt (feature #3, "перевод для игр"). Outputs ONLY
/// the Russian — "describe my screen" is noise when the user just wants
/// subtitles/dialogue translated. Target = RU for v1 (a later pass can read
/// `ui_language` for an EN target).
///
/// Tuned via a live A/B against the user's small LOCAL vision model (gemma-4-E4B):
/// the original "Выведи ТОЛЬКО перевод" made the 4B model ECHO the source English
/// instead of translating. The "перепиши … на русском, НЕ выводи английский
/// оригинал" framing (don't copy, rewrite in Russian) makes it emit Russian-only.
pub const TRANSLATE_VISION_PROMPT: &str = "Перепиши весь текст с изображения на \
     русском языке — выводи СРАЗУ готовый русский текст, по одной строке. НЕ выводи \
     английский оригинал и НЕ дублируй строки: в ответе должен быть ТОЛЬКО русский \
     результат, без единой английской фразы. Имена собственные, команды и названия \
     (git, kubectl, Bash, Docker) оставляй латиницей внутри русской фразы. Если \
     текста на картинке нет — напиши: (текста нет).";

/// Appended to [`TRANSLATE_VISION_PROMPT`] when phonetics is ON (feature #4): IPA
/// only for non-trivial words, so short subtitles stay clean.
pub const TRANSLATE_PHONETICS_SUFFIX: &str = " Для каждого нетривиального \
     английского слова добавь транскрипцию МФА в квадратных скобках сразу после \
     слова, например: schedule [ˈʃedjuːl].";

/// Compose the translate-capture prompt, optionally with the phonetics suffix.
#[must_use]
pub fn translate_prompt(phonetics: bool) -> String {
    if phonetics {
        format!("{TRANSLATE_VISION_PROMPT}{TRANSLATE_PHONETICS_SUFFIX}")
    } else {
        TRANSLATE_VISION_PROMPT.to_string()
    }
}

/// OCR / read-aloud capture prompt (read-aloud feature, Stage A). Produces a
/// FAITHFUL VERBATIM transcription of the on-screen text — the opposite of
/// [`TRANSLATE_VISION_PROMPT`] (which rewrites into RU) and
/// [`DEFAULT_VISION_PROMPT`] (which summarizes). It keeps the SOURCE language,
/// preserves line order + punctuation, and emits ONLY the text (no description,
/// no translation, no markdown fences) so the result can be fed straight to
/// text-to-speech. Deliberately profile-FREE (a persona must never bend the
/// transcription) — the dispatch uses [`build_vision_request`], never the
/// context-carrying [`build_vision_request_with_context`].
pub const OCR_VISION_PROMPT: &str = "Перепиши ДОСЛОВНО весь видимый текст с \
     изображения — в точности как написано, на ЯЗЫКЕ ОРИГИНАЛА (НЕ переводи). \
     Сохрани порядок строк и знаки препинания. Выведи ТОЛЬКО сам текст: без \
     описаний, комментариев, заголовков и markdown-ограждений. Нечитаемый символ \
     заменяй на «□». Если текста на изображении нет — напиши: (текста нет).";

/// Build a one-shot vision request: a single user turn with the prompt text +
/// the screenshot as an image part. No transcript/KB — this is the standalone
/// capture channel, NOT the F9 interview-answer flow ([`crate::ai::build_request`]).
/// An empty/whitespace `prompt` falls back to [`DEFAULT_VISION_PROMPT`].
#[must_use]
pub fn build_vision_request(image_data_url: &str, prompt: &str) -> Vec<ChatMessage> {
    let prompt = if prompt.trim().is_empty() {
        DEFAULT_VISION_PROMPT
    } else {
        prompt
    };
    vec![ChatMessage {
        role: "user".into(),
        content: MessageContent::Parts(vec![
            ContentPart::Text {
                text: prompt.to_string(),
            },
            ContentPart::ImageUrl {
                image_url: ImageUrl {
                    url: image_data_url.to_string(),
                },
            },
        ]),
    }]
}

/// Like [`build_vision_request`] but prepends a SYSTEM turn carrying the user's
/// PROFILE/context — the same `meeting_context` the F9 text/voice flow injects
/// via [`crate::ai::build_request`] — so a screenshot answer honours the active
/// persona/role too (a tester reported the profile wasn't applied to F8). The
/// framing mirrors `build_request`'s ctx_block: a ROLE/style is followed,
/// background is used for depth without restricting the topic. An empty/blank
/// `meeting_context` yields exactly the plain 1-turn request (so behaviour is
/// unchanged when no profile is set). Used by the F8 DESCRIBE capture; the
/// TRANSLATE capture deliberately passes "" here (a pure translation task must
/// not be bent by a persona). (v0.10.5)
#[must_use]
pub fn build_vision_request_with_context(
    image_data_url: &str,
    prompt: &str,
    meeting_context: &str,
) -> Vec<ChatMessage> {
    let ctx = meeting_context.trim();
    let mut msgs: Vec<ChatMessage> = Vec::with_capacity(2);
    if !ctx.is_empty() {
        msgs.push(ChatMessage {
            role: "system".into(),
            content: MessageContent::Text(format!(
                "Профиль/контекст пользователя — учитывай его при ответе на скриншот. \
                 Если профиль задаёт РОЛЬ или стиль общения (например «отвечай как психолог», \
                 «говори кратко») — следуй ему. Если это бэкграунд/опыт — используй для уровня \
                 детализации, НЕ ограничивая тему ответа этим:\n{ctx}"
            )),
        });
    }
    msgs.extend(build_vision_request(image_data_url, prompt));
    msgs
}

/// Which answer shape a capture produces. Describe = the default "what's on
/// screen / solve it" prompt; Translate = rewrite the text in RU; TestPractice =
/// study/self-check helper for a PRACTICE question (answer + short why); Ocr =
/// faithful VERBATIM transcription of the on-screen text (read-aloud feature —
/// the text is fed to text-to-speech). The capture mode is chosen by the
/// F8/Shift+F8/Ctrl+F8 trigger + the Settings toggle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisionMode {
    Describe,
    Translate,
    TestPractice,
    Ocr,
}

/// System instruction for [`VisionMode::TestPractice`]. This is a STUDY /
/// SELF-CHECK helper: the user has already attempted a practice question and
/// wants to check the answer AND understand the mistake. Handles single-choice,
/// MULTI-select (lists ALL correct), fill-in-the-blank («___», where the empty
/// blank is the slot to fill — NOT a reason to refuse), and open questions — the
/// answer comes WITH a short explanation (never answer-only), and the model says
/// "Не уверен" rather than fabricate ONLY when the question text itself is
/// unreadable/ambiguous (missing A/B/C alone is not a reason). `response_lang`
/// is the ISO tag the rest of the app answers in. No persona/profile is applied
/// (a role like «отвечай как психолог» would distort a factual answer).
#[must_use]
pub fn test_practice_prompt(response_lang: &str) -> String {
    let lang_line = match response_lang {
        "ru" => "Отвечай на русском языке.",
        "en" => "Answer in English.",
        _ => "Отвечай на языке вопроса.",
    };
    format!(
        "Режим тренировки и самопроверки: пользователь УЖЕ ответил на учебный вопрос и хочет \
         свериться и понять, где ошибся. Это не оцениваемый экзамен.\n\
         Сначала определи ТИП вопроса и ответь под него:\n\
         - Один верный вариант → «Ответ: <буква или текст варианта>».\n\
         - Несколько верных вариантов → перечисли ВСЕ верные: «Ответ: B, D» (или все подходящие).\n\
         - Заполнить пропуск / вставить слово (в тексте есть «___» или пропуск) → дай слово или \
         фразу, которой заполняется пропуск: «Ответ: <слово/фраза>». Пустой «___» — это и есть \
         место для ответа, его НАДО заполнить, а НЕ повод писать «не уверен».\n\
         - Открытый вопрос без вариантов → дай краткий правильный ответ.\n\
         ПЕРВОЙ строкой всегда «Ответ: …». Затем КРАТКО объясни, почему ответ верный (для выбора — \
         ещё и почему основные неверные варианты неверны) — ради этого и нужен режим (понять \
         ошибку). 2–4 коротких пункта, без воды.\n\
         «Не уверен» (и что мешает) пиши ТОЛЬКО если сам текст вопроса не читается (слишком мелко \
         или обрезано) либо он по-настоящему неоднозначен. Отсутствие букв A/B/C само по себе \
         НЕ причина — это может быть вопрос на заполнение пропуска или открытый. НЕ выдумывай ответ.\n\
         {lang_line} Без преамбулы. Допустим Markdown."
    )
}

/// Build a [`VisionMode::TestPractice`] request: a SYSTEM turn carrying the
/// study/self-check instructions ([`test_practice_prompt`]) + a user turn with a
/// short ask and the screenshot. No persona/context (intentionally — see
/// `test_practice_prompt`). (v0.11.0)
#[must_use]
pub fn build_test_practice_request(image_data_url: &str, response_lang: &str) -> Vec<ChatMessage> {
    vec![
        ChatMessage {
            role: "system".into(),
            content: MessageContent::Text(test_practice_prompt(response_lang)),
        },
        ChatMessage {
            role: "user".into(),
            content: MessageContent::Parts(vec![
                ContentPart::Text {
                    text: "Вопрос со скриншота — разбери для самопроверки.".to_string(),
                },
                ContentPart::ImageUrl {
                    image_url: ImageUrl {
                        url: image_data_url.to_string(),
                    },
                },
            ]),
        },
    ]
}

// NOTE: the live F8 capture path calls crate::ai::stream_chat directly with
// build_vision_request[_with_context]() + VISION_MAX_TOKENS and applies the
// is_local cost zeroing itself, so a separate stream_vision() wrapper here was
// dead code (audit) and was removed — keeping a single vision-streaming entry.

/// A tiny SYNTHETIC test image — a 32×32 PNG with three flat colour blocks on
/// white — embedded as a data URL. [`test_connection`] sends THIS, never a
/// capture of the user's screen, so a vision connectivity check can NEVER leak
/// private pixels off the box (§9 — Secrets). It is multi-tone and 32×32 (not a
/// 1×1 / blank pixel) so servers that reject trivial images as "too small" still
/// accept it.
pub const SYNTHETIC_TEST_IMAGE_DATA_URL: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAACAAAAAgCAYAAABzenr0AAAAAXNSR0IArs4c6QAAAARnQU1BAACxjwv8YQUAAAAJcEhZcwAADsMAAA7DAcdvqGQAAABSSURBVFhHY/g/wIABXYDeAO6AOxoaJGFqgeHjAI2oO0RhdDDqgFEHjDpg1AGDxwEDBUYdMHgdILfAjaoYFxh1wKgDRh0w6oDB6wB6gVEHDLgDABuFvoF6wlCUAAAAAElFTkSuQmCC";

/// Live-check the SEPARATE vision endpoint: POST the embedded synthetic image +
/// a 1-token prompt to `{base_url}/chat/completions`. Unlike a plain text ping
/// ([`crate::ai::test_connection`]), this actually exercises the IMAGE path — a
/// text-only endpoint rejects the image content — so a "Vision: ready" result
/// means the endpoint can genuinely read a screenshot, not just answer text.
///
/// SECURITY: a transport error's chain embeds the request URL (the LAN base_url +
/// port). Mirroring [`crate::ai::test_connection`], it is logged to the file log
/// and a GENERIC "connection failed" is returned, so no `base_url` / LAN IP can
/// paint into the screen-shareable Settings / Diagnostics result. An HTTP-status
/// error returns the server's own response snippet (capped by the caller).
pub async fn test_connection(base_url: String, bearer: String, model: String) -> Result<String> {
    test_connection_endpoint(crate::ai::AiEndpoint {
        protocol: crate::ai::AiProtocol::OpenAiCompatible,
        base_url,
        bearer,
        model,
        reasoning_effort: None,
        is_local: false,
        local_policy: None,
    })
    .await
}

/// Reject empty replies, explicit text-only refusals, and blind "OK" replies
/// that fail to name at least two of the three chromatic color blocks
/// (red, green, blue) present in [`SYNTHETIC_TEST_IMAGE_DATA_URL`].
#[must_use]
pub fn vision_probe_reply_accepted(reply: &str) -> bool {
    let Some(clean) = crate::local_ai::meaningful_reply_text(reply) else {
        return false;
    };
    let lower = clean.to_lowercase();
    const REFUSALS: &[&str] = &[
        "cannot see",
        "can't see",
        "cannot view",
        "can't view",
        "cannot process image",
        "can't process image",
        "do not have the ability to view images",
        "don't have the ability to view images",
        "don't have access to images",
        "do not have access to images",
        "unable to view images",
        "unable to see images",
        "no image was provided",
        "no image attached",
        "did not receive an image",
        "text-only model",
        "не вижу изображ",
        "не могу видеть изображ",
        "не могу просматривать изображ",
        "не поддерживаю изображ",
        "не поддерживает изображ",
        "изображение не прикреплено",
    ];
    if REFUSALS.iter().any(|needle| lower.contains(needle)) {
        return false;
    }
    let mut saw_red = false;
    let mut saw_green = false;
    let mut saw_blue = false;
    for word in lower
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| !w.is_empty())
    {
        if matches!(word, "red" | "reddish" | "crimson" | "scarlet") || word.starts_with("красн")
        {
            saw_red = true;
        } else if matches!(word, "green" | "greenish" | "emerald")
            || word.starts_with("зелен")
            || word.starts_with("зелён")
        {
            saw_green = true;
        } else if matches!(word, "blue" | "bluish" | "navy" | "cobalt" | "azure")
            || word.starts_with("син")
            || word.starts_with("голуб")
        {
            saw_blue = true;
        }
    }
    u8::from(saw_red) + u8::from(saw_green) + u8::from(saw_blue) >= 2
}

/// Probe whether an endpoint genuinely processes image input by sending the
/// embedded synthetic test image (red, green, and blue blocks on white) and
/// requiring a visible reply naming at least two of those colors (never
/// accepting an empty HTTP 2xx or a blind "OK" from a text-only model).
pub async fn probe_vision_answer(endpoint: &crate::ai::AiEndpoint) -> Result<String> {
    let messages = build_vision_request(
        SYNTHETIC_TEST_IMAGE_DATA_URL,
        "Name the main colors visible in this image in simple English words.",
    );
    if endpoint.protocol == crate::ai::AiProtocol::CodexSubscription {
        return crate::ai::test_connection_messages(endpoint.clone(), messages).await;
    }
    let reply = crate::ai::probe_compatible_messages(endpoint, &messages).await?;
    if !vision_probe_reply_accepted(&reply) {
        anyhow::bail!("model does not appear to accept images");
    }
    Ok(reply)
}

pub async fn test_connection_endpoint(endpoint: crate::ai::AiEndpoint) -> Result<String> {
    probe_vision_answer(&endpoint).await
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;

    #[test]
    fn vision_request_has_text_then_image_part() {
        let msgs = build_vision_request("data:image/jpeg;base64,AAAA", "прочитай");
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].role, "user");
        assert!(
            matches!(&msgs[0].content, MessageContent::Parts(p) if p.len() == 2),
            "vision request must be a 2-part (text + image) user turn"
        );
        if let MessageContent::Parts(parts) = &msgs[0].content {
            assert!(matches!(&parts[0], ContentPart::Text { text } if text.as_str() == "прочитай"));
            assert!(matches!(&parts[1], ContentPart::ImageUrl { image_url }
                if image_url.url.as_str() == "data:image/jpeg;base64,AAAA"));
        }
    }

    #[test]
    fn vision_context_prepends_system_turn_only_when_set() {
        // Empty/blank context → identical to the plain 1-turn request.
        let plain = build_vision_request("data:image/jpeg;base64,AAAA", "прочитай");
        let blank =
            build_vision_request_with_context("data:image/jpeg;base64,AAAA", "прочитай", "");
        let ws =
            build_vision_request_with_context("data:image/jpeg;base64,AAAA", "прочитай", "   ");
        assert_eq!(blank.len(), 1, "blank context must not add a system turn");
        assert_eq!(ws.len(), 1, "whitespace context must not add a system turn");
        assert_eq!(blank[0].role, plain[0].role);

        // Non-empty context → a leading system turn carrying the profile, then
        // the original user (text+image) turn unchanged.
        let with = build_vision_request_with_context(
            "data:image/jpeg;base64,AAAA",
            "прочитай",
            "Отвечай как senior Rust-разработчик",
        );
        assert_eq!(
            with.len(),
            2,
            "set context must prepend exactly one system turn"
        );
        assert_eq!(with[0].role, "system");
        assert!(
            matches!(&with[0].content, MessageContent::Text(t) if t.contains("senior Rust")),
            "system turn must embed the profile text"
        );
        assert_eq!(with[1].role, "user");
        assert!(
            matches!(&with[1].content, MessageContent::Parts(p) if p.len() == 2),
            "user turn must still be the 2-part (text + image) capture turn"
        );
    }

    #[test]
    fn test_practice_request_is_answer_plus_explanation_and_refuses_to_fabricate() {
        let msgs = build_test_practice_request("data:image/jpeg;base64,AAAA", "ru");
        // Shape: a system turn (the study instructions) + a user turn (ask + image).
        assert_eq!(
            msgs.len(),
            2,
            "practice request = system + user(image) turns"
        );
        assert_eq!(msgs[0].role, "system");
        assert_eq!(msgs[1].role, "user");
        // The user turn must still carry the screenshot as an image part.
        assert!(
            matches!(&msgs[1].content, MessageContent::Parts(p)
                if p.iter().any(|x| matches!(x, ContentPart::ImageUrl { image_url }
                    if image_url.url.as_str() == "data:image/jpeg;base64,AAAA"))),
            "practice request must keep the screenshot image part"
        );
        // The instruction is NOT answer-only: it mandates the explanation AND the
        // no-fabrication guard. These two properties are the whole point.
        assert!(
            matches!(&msgs[0].content, MessageContent::Text(_)),
            "practice system turn must be text"
        );
        if let MessageContent::Text(sys) = &msgs[0].content {
            assert!(
                sys.contains("Ответ:"),
                "must ask for an explicit answer line"
            );
            assert!(
                sys.contains("объясни") && sys.contains("почему"),
                "must mandate an explanation (not answer-only)"
            );
            assert!(
                sys.contains("Не уверен") && sys.contains("НЕ выдумывай"),
                "must refuse to fabricate on an unclear image"
            );
        }
    }

    #[test]
    fn test_practice_prompt_honors_response_language() {
        assert!(test_practice_prompt("ru").contains("на русском"));
        assert!(test_practice_prompt("en").contains("in English"));
        // Unknown tag falls back to "language of the question".
        assert!(test_practice_prompt("de").contains("на языке вопроса"));
    }

    #[test]
    fn test_practice_prompt_covers_fill_blank_and_multi_answer() {
        let p = test_practice_prompt("ru");
        // Fill-in-the-blank: must recognise «___» as the slot to fill.
        assert!(p.contains("пропуск"), "must handle fill-in-the-blank");
        assert!(
            p.contains("Несколько верных") || p.contains("перечисли ВСЕ"),
            "must handle multi-answer (more than one correct option)"
        );
        // The mere absence of A/B/C options must NOT force a refusal — that was
        // the bug: fill-in-the-blank questions got a wrong «Не уверен».
        assert!(
            p.contains("НЕ причина"),
            "missing A/B/C must not force 'Не уверен'"
        );
    }

    #[test]
    fn translate_prompt_composes_phonetics_suffix() {
        // OFF: exactly the base translate prompt, no IPA ask.
        let plain = translate_prompt(false);
        assert_eq!(plain, TRANSLATE_VISION_PROMPT);
        assert!(!plain.contains("МФА"), "no phonetics ask when off");
        // ON: base + suffix; mentions IPA + the schedule example.
        let with = translate_prompt(true);
        assert!(with.starts_with(TRANSLATE_VISION_PROMPT));
        assert!(
            with.contains("МФА") && with.contains("schedule"),
            "phonetics suffix appended when on"
        );
        // Both must demand Russian-only output (the anti-echo fix — the whole
        // point of feature #3: no source English in the result).
        assert!(plain.contains("ТОЛЬКО русский") && with.contains("ТОЛЬКО русский"));
        assert!(
            plain.contains("НЕ выводи английский") && with.contains("НЕ выводи английский"),
            "translate prompt must forbid echoing the English source"
        );
    }

    #[test]
    fn ocr_prompt_demands_verbatim_and_forbids_translation() {
        // The OCR/read-aloud prompt is the ANTI-Translate: it must transcribe
        // the source language verbatim, never translate or describe — otherwise
        // text-to-speech would read a mangled/translated string. Pin those
        // properties so a future edit can't silently turn OCR into a summary.
        let p = OCR_VISION_PROMPT;
        assert!(
            p.contains("ДОСЛОВНО"),
            "must demand a verbatim transcription"
        );
        assert!(
            p.contains("НЕ переводи") && p.contains("ЯЗЫКЕ ОРИГИНАЛА"),
            "must keep the source language, not translate"
        );
        assert!(
            p.contains("ТОЛЬКО сам текст"),
            "must emit only the text (no description/commentary)"
        );
        // It round-trips through the plain (profile-free) request builder as a
        // single text+image user turn — never the context-carrying builder.
        let msgs = build_vision_request("data:image/jpeg;base64,AAAA", OCR_VISION_PROMPT);
        assert_eq!(msgs.len(), 1);
        assert!(matches!(&msgs[0].content, MessageContent::Parts(p) if p.len() == 2));
    }

    #[test]
    fn empty_prompt_falls_back_to_default() {
        let msgs = build_vision_request("data:image/png;base64,ZZ", "   ");
        assert!(matches!(&msgs[0].content, MessageContent::Parts(_)));
        if let MessageContent::Parts(parts) = &msgs[0].content {
            assert!(matches!(&parts[0], ContentPart::Text { text }
                if text.as_str() == DEFAULT_VISION_PROMPT));
        }
    }

    #[test]
    fn synthetic_test_image_is_a_nontrivial_png_data_url() {
        // The diagnostics vision live-check sends THIS embedded image, never a
        // screen capture. Lock its shape so a botched edit can't ship a broken
        // or oversized asset. Hermetic — no base64 dep, no network.
        let b64 = SYNTHETIC_TEST_IMAGE_DATA_URL
            .strip_prefix("data:image/png;base64,")
            .expect("must be a base64 PNG data URL");
        assert!(
            b64.len() > 120 && b64.len() < 4096,
            "synthetic image base64 should be small but non-trivial (got {})",
            b64.len()
        );
        assert!(
            b64.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'+' || c == b'/' || c == b'='),
            "data URL payload must be valid base64"
        );
        // Base64 of the 8-byte PNG magic (89 50 4E 47 0D 0A 1A 0A) always starts
        // the encoded string with this prefix.
        assert!(
            b64.starts_with("iVBORw0KGgo"),
            "payload must be a PNG (magic-byte prefix)"
        );
        // It round-trips through the request builder as a single 2-part turn.
        let msgs = build_vision_request(SYNTHETIC_TEST_IMAGE_DATA_URL, "Reply with: ok");
        assert_eq!(msgs.len(), 1);
        assert!(matches!(&msgs[0].content, MessageContent::Parts(p) if p.len() == 2));
    }

    #[test]
    fn vision_probe_reply_requires_image_colors_and_rejects_ok_or_refusals() {
        assert!(!vision_probe_reply_accepted("OK"));
        assert!(!vision_probe_reply_accepted("red"));
        assert!(!vision_probe_reply_accepted("rendered text agreed"));
        assert!(!vision_probe_reply_accepted(""));
        assert!(!vision_probe_reply_accepted("   \n  "));
        assert!(!vision_probe_reply_accepted(
            "I cannot see images because I am a text-only model."
        ));
        assert!(!vision_probe_reply_accepted(
            "Извините, я не вижу изображения."
        ));
        assert!(vision_probe_reply_accepted(
            "Red, green, and blue blocks on a white background."
        ));
        assert!(vision_probe_reply_accepted("Красный, зелёный и синий."));
        assert!(vision_probe_reply_accepted("red and blue squares"));
    }

    #[tokio::test]
    async fn probe_vision_answer_rejects_empty_ok_and_text_refusals() {
        let server = tiny_http::Server::http("127.0.0.1:0").expect("bind mock server");
        let port = server.server_addr().to_ip().expect("ip").port();
        let handle = std::thread::spawn(move || {
            let responses = [
                r#"{"choices":[{"message":{"content":""}}]}"#,
                r#"{"choices":[{"message":{"content":"I cannot see images."}}]}"#,
                r#"{"choices":[{"message":{"content":"OK"}}]}"#,
                r#"{"choices":[{"message":{"content":"Red, green, and blue blocks on white."}}]}"#,
            ];
            for body in responses {
                let req = server.recv().expect("request");
                let resp = tiny_http::Response::from_string(body).with_header(
                    tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..])
                        .expect("header"),
                );
                req.respond(resp).expect("respond");
            }
        });
        let ep = crate::ai::AiEndpoint {
            protocol: crate::ai::AiProtocol::OpenAiCompatible,
            base_url: format!("http://127.0.0.1:{port}/v1"),
            bearer: String::new(),
            model: "mock-vlm".into(),
            reasoning_effort: None,
            is_local: true,
            local_policy: None,
        };
        assert!(probe_vision_answer(&ep).await.is_err());
        assert!(probe_vision_answer(&ep).await.is_err());
        assert!(probe_vision_answer(&ep).await.is_err());
        let ok = probe_vision_answer(&ep).await.expect("valid vision reply");
        assert!(ok.contains("blocks"));
        handle.join().expect("server thread");
    }
}
