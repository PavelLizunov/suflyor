//! One updatable list of text-call profiles that have a real measurement or a
//! pinned source. The human-readable copy lives in
//! `docs/local-model-recommendations.md`; update both together.
//!
//! Measured pairs recorded here:
//! - Server: Tesla P100 16 GiB, Xeon E5-2697 v4, 62.6 GiB system RAM;
//!   Qwen3.8-Flash-Next-UD-IQ2_XS through Strata. First text 1.77 / 6.25 s and
//!   complete answer 2.13 / 6.68 s at 132 / 1334 input tokens. This is not a
//!   local download: `Model::Current` offers the route only after a real probe.
//! - Local CPU: Qwen3-4B-Instruct-2507 Q4_K_M through llama.cpp on Windows 10
//!   with a Ryzen 7 8845HS class CPU and 16 GiB RAM. First text 2.16–2.45 s,
//!   complete hint 8.73–9.05 s while GigaAM was recognizing speech.
//!
//! Strata's own catalogue stays the source for Inkling/Qwen3.8 fit rows. This
//! module only decides when the wizard should consult it, so a new engine
//! profile does not have to be copied here.
use overlay_backend::local_ai::StrataHardware;

/// Immutable Hugging Face source. The revision id is a git commit, so the
/// manifest cannot change without a new id; the file name, byte count and
/// SHA-256 are checked against that manifest before any download.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct GgufPin {
    pub(super) repo: &'static str,
    pub(super) revision: &'static str,
    pub(super) file: &'static str,
    pub(super) bytes: u64,
    pub(super) sha256: &'static str,
}

impl GgufPin {
    pub(super) fn valid(&self) -> bool {
        !self.repo.is_empty()
            && self.revision.len() == 40
            && self.revision.bytes().all(|b| b.is_ascii_hexdigit())
            && self.file.ends_with(".gguf")
            && self.bytes > 0
            && self.sha256.len() == 64
            && self.sha256.bytes().all(|b| b.is_ascii_hexdigit())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Recommendation {
    pub(super) label: &'static str,
    pub(super) pin: GgufPin,
    measured_en: &'static str,
    measured_ru: &'static str,
    candidate_en: &'static str,
    candidate_ru: &'static str,
    gpu_en: &'static str,
    gpu_ru: &'static str,
}

impl Recommendation {
    /// The wording distinguishes the PC class that was actually measured from a
    /// candidate on another PC. It never promises a response time on hardware
    /// that has not produced these numbers itself.
    pub(super) fn note(&self, hardware: StrataHardware, ru: bool) -> &'static str {
        if measured_class(hardware, cfg!(windows)) {
            return if ru {
                self.measured_ru
            } else {
                self.measured_en
            };
        }
        if hardware
            .vram_gib
            .is_some_and(|vram| (4..=6).contains(&vram))
        {
            return if ru { self.gpu_ru } else { self.gpu_en };
        }
        if ru {
            self.candidate_ru
        } else {
            self.candidate_en
        }
    }
}

const QWEN_MEASURED_EN: &str = "The tested Windows 10 16 GiB CPU PC measured 2.16–2.45 s to first text and 8.73–9.05 s to the finished hint with recognition running. This PC's time has not been measured yet.";
const QWEN_MEASURED_RU: &str = "На проверенном Windows 10 ПК с 16 ГиБ ОЗУ и процессорным движком первый текст появился за 2,16–2,45 с, готовая подсказка — за 8,73–9,05 с при работающем распознавании. На этом ПК время ещё не измерено.";
const QWEN_CANDIDATE_EN: &str = "Verified text-only 4B file. Its time on this PC has not been measured; setup checks the answer but not the first meeting hint.";
const QWEN_CANDIDATE_RU: &str = "Проверенный текстовый файл 4B. Время на этом ПК не измерено: мастер проверяет ответ, но пока не замеряет первую подсказку созвона.";
const QWEN_GPU_EN: &str = "Verified text-only 4B file. The GPU build is used when weights, context and recognition fit; speed on this card has not been measured.";
const QWEN_GPU_RU: &str = "Проверенный текстовый файл 4B. GPU-сборка используется, если помещаются веса, контекст и распознавание; скорость на этой видеокарте не измерена.";

pub(super) static QWEN3_4B_INSTRUCT_2507: Recommendation = Recommendation {
    label: "Qwen3 4B Instruct 2507",
    pin: GgufPin {
        repo: "unsloth/Qwen3-4B-Instruct-2507-GGUF",
        revision: "a06e946bb6b655725eafa393f4a9745d460374c9",
        file: "Qwen3-4B-Instruct-2507-Q4_K_M.gguf",
        bytes: 2_497_281_120,
        sha256: "3605803b982cb64aead44f6c1b2ae36e3acdb41d8e46c8a94c6533bc4c67e597",
    },
    measured_en: QWEN_MEASURED_EN,
    measured_ru: QWEN_MEASURED_RU,
    candidate_en: QWEN_CANDIDATE_EN,
    candidate_ru: QWEN_CANDIDATE_RU,
    gpu_en: QWEN_GPU_EN,
    gpu_ru: QWEN_GPU_RU,
};

/// What the automatic wizard should offer before the planner speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Plan {
    /// The existing answering route passed a real probe; nothing local is
    /// downloaded unless the request asks for a fully local setup.
    ServerOnly,
    /// A measured local llama.cpp pair fits this hardware.
    Pinned(&'static Recommendation),
    /// A supported GPU where Strata's own catalogue decides among Inkling and
    /// Qwen3.8 by fit. Its result is an estimate, not a speed promise.
    Strata,
}

/// Map only known memory/GPU classes onto a profile. Unknown memory or 8 GiB
/// of RAM or less gets the server/manual path instead of an automatic download.
pub(super) fn select(hardware: StrataHardware) -> Plan {
    let Some(ram) = hardware.ram_gib else {
        return Plan::ServerOnly;
    };
    if ram <= 8 {
        return Plan::ServerOnly;
    }
    if ram >= 16 && hardware.backend.is_some() && hardware.vram_gib.is_some_and(|vram| vram >= 8) {
        return Plan::Strata;
    }
    if ram >= 12 {
        return Plan::Pinned(&QWEN3_4B_INSTRUCT_2507);
    }
    Plan::ServerOnly
}

/// A fully local request is explicit and narrow. A topic such as
/// "офлайн-собеседование", "offline interview" or "автономный робот" is not a
/// request: a local word must stand on its own or sit next to a request word.
/// Ambiguous text keeps the normal verified-route/server priority.
pub(super) fn asks_local_only(goal: &str) -> bool {
    let goal = goal
        .to_lowercase()
        .replace('’', "'")
        .replace("don't", "do not")
        .replace("doesn't", "does not")
        .replace("didn't", "did not")
        .replace("isn't", "is not")
        .replace("can't", "can not")
        .replace("cannot", "can not")
        .replace("won't", "will not");
    let tokens: Vec<&str> = goal
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect();
    if tokens.is_empty() || negated(&goal, &tokens) || asks_for_server(&tokens) {
        return false;
    }
    if strong_offline(&tokens) {
        return true;
    }
    if tokens.len() == 1 && is_local_word(tokens[0]) {
        return true;
    }
    tokens.windows(2).any(|pair| {
        (is_local_word(pair[0]) && is_request_word(pair[1]))
            || (is_request_word(pair[0]) && is_local_word(pair[1]))
    })
}

fn is_local_word(word: &str) -> bool {
    matches!(
        word,
        "офлайн"
            | "оффлайн"
            | "offline"
            | "local"
            | "locally"
            | "автономно"
            | "autonomous"
            | "autonomously"
    ) || word.starts_with("локальн")
}

fn is_request_word(word: &str) -> bool {
    word.starts_with("работа")
        || word == "работу"
        || word.starts_with("хоч")
        || word.starts_with("нужн")
        || matches!(
            word,
            "только"
                | "полностью"
                | "пожалуйста"
                | "сделай"
                | "включи"
                | "переключи"
                | "work"
                | "want"
                | "need"
                | "only"
                | "fully"
                | "please"
                | "use"
                | "run"
                | "go"
                | "switch"
        )
}

fn contains_sequence(tokens: &[&str], sequence: &[&str]) -> bool {
    tokens
        .windows(sequence.len())
        .any(|window| window == sequence)
}

fn strong_offline(tokens: &[&str]) -> bool {
    const SEQUENCES: &[&[&str]] = &[
        &["без", "интернета"],
        &["без", "сети"],
        &["without", "internet"],
        &["without", "network"],
        &["no", "internet"],
        &["no", "network"],
        &["on", "this", "computer", "only"],
        &["offline", "mode"],
        &["local", "mode"],
        &["офлайн", "режим"],
        &["оффлайн", "режим"],
        &["autonomous", "mode"],
        &["автономная", "работа"],
        &["автономный", "режим"],
        &["автономном", "режиме"],
        &["switch", "to", "offline"],
        &["switch", "to", "local"],
    ];
    SEQUENCES
        .iter()
        .any(|sequence| contains_sequence(tokens, *sequence))
}

fn asks_for_server(tokens: &[&str]) -> bool {
    const PREFERENCE: &[&str] = &[
        "хочу",
        "нужен",
        "нужна",
        "нужно",
        "лучше",
        "используй",
        "предпочитаю",
        "want",
        "prefer",
        "use",
        "connect",
        "need",
    ];
    for (index, token) in tokens.iter().enumerate() {
        if !matches!(*token, "сервер" | "server") {
            continue;
        }
        let start = index.saturating_sub(2);
        let before = &tokens[start..index];
        if before.iter().any(|word| PREFERENCE.contains(word))
            && !before
                .iter()
                .any(|word| matches!(*word, "не" | "not" | "no"))
        {
            return true;
        }
        let end = (index + 3).min(tokens.len());
        if tokens[index + 1..end]
            .iter()
            .any(|word| matches!(*word, "быстрее" | "faster"))
        {
            return true;
        }
    }
    false
}

fn negated(goal: &str, tokens: &[&str]) -> bool {
    const PHRASES: &[&str] = &[
        "не без интернета",
        "not without internet",
        "офлайн не нужен",
        "оффлайн не нужен",
    ];
    if PHRASES.iter().any(|phrase| goal.contains(phrase)) {
        return true;
    }
    tokens.iter().enumerate().any(|(index, token)| {
        is_local_word(token)
            && tokens[index.saturating_sub(2)..index]
                .iter()
                .any(|word| matches!(*word, "не" | "not" | "no"))
    })
}

fn measured_class(hardware: StrataHardware, windows: bool) -> bool {
    windows && hardware.ram_gib == Some(16) && hardware.vram_gib.is_none()
}

/// The pinned revision plus exact file path for the live Hub listing.
pub(super) fn target(pin: &GgufPin) -> String {
    format!("{}/resolve/{}/{}", pin.repo, pin.revision, pin.file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use overlay_backend::local_ai::StrataBackend;

    fn hardware(
        ram: Option<u64>,
        vram: Option<u64>,
        backend: Option<StrataBackend>,
    ) -> StrataHardware {
        StrataHardware {
            ram_gib: ram,
            vram_gib: vram,
            backend,
        }
    }

    #[test]
    fn the_measured_local_file_is_pinned_to_an_immutable_revision() {
        let pin = &QWEN3_4B_INSTRUCT_2507.pin;
        assert!(pin.valid());
        assert_eq!(pin.bytes, 2_497_281_120);
        assert_eq!(pin.file, "Qwen3-4B-Instruct-2507-Q4_K_M.gguf");
        assert_eq!(pin.revision.len(), 40);
        assert_eq!(pin.sha256.len(), 64);
        assert!(target(pin).ends_with(
            "/resolve/a06e946bb6b655725eafa393f4a9745d460374c9/Qwen3-4B-Instruct-2507-Q4_K_M.gguf"
        ));
    }

    #[test]
    fn unknown_or_small_memory_does_not_get_an_automatic_download() {
        assert_eq!(select(hardware(None, None, None)), Plan::ServerOnly);
        assert_eq!(select(hardware(Some(8), None, None)), Plan::ServerOnly);
        assert_eq!(
            select(hardware(Some(12), None, None)),
            Plan::Pinned(&QWEN3_4B_INSTRUCT_2507)
        );
        assert_eq!(
            select(hardware(Some(16), None, None)),
            Plan::Pinned(&QWEN3_4B_INSTRUCT_2507)
        );
        assert_eq!(
            select(hardware(Some(16), Some(6), None)),
            Plan::Pinned(&QWEN3_4B_INSTRUCT_2507)
        );
        assert_eq!(
            select(hardware(Some(16), Some(8), Some(StrataBackend::Cuda))),
            Plan::Strata
        );
    }

    #[test]
    fn only_the_measured_windows_class_reports_the_measured_numbers() {
        let measured = hardware(Some(16), None, None);
        assert!(measured_class(measured, true));
        assert!(!measured_class(measured, false));
        assert!(!measured_class(hardware(Some(32), None, None), true));
        assert!(!measured_class(hardware(Some(16), Some(4), None), true));
        let note = QWEN3_4B_INSTRUCT_2507.note(hardware(Some(32), None, None), false);
        assert!(note.contains("has not been measured"));
        assert!(!note.contains("2.16"));
    }

    #[test]
    fn local_only_needs_a_direct_request_and_is_not_a_topic() {
        assert!(asks_local_only("офлайн"));
        assert!(asks_local_only("Offline."));
        assert!(asks_local_only("Работай офлайн"));
        assert!(asks_local_only("офлайн, пожалуйста"));
        assert!(asks_local_only("offline please"));
        assert!(asks_local_only("работать автономно"));
        assert!(asks_local_only("автономная работа"));
        assert!(asks_local_only("в автономном режиме"));
        assert!(asks_local_only("Want local work"));
        assert!(asks_local_only("autonomous work"));
        assert!(asks_local_only("Нужна полностью локальная работа"));
        assert!(asks_local_only("Работай локально, без интернета"));
        assert!(asks_local_only("Please work offline on this call"));
        assert!(asks_local_only("Use local only and no network"));
        assert!(asks_local_only("offline-only"));
        assert!(asks_local_only("local only"));
        assert!(asks_local_only("work offline"));
        assert!(asks_local_only("Не хочу сервер, работай офлайн"));
        assert!(asks_local_only(
            "Локальная модель медленная, не хочу сервер, работай локально"
        ));

        // Topic descriptions are not autonomy requests.
        assert!(!asks_local_only("офлайн-собеседование"));
        assert!(!asks_local_only("offline interview"));
        assert!(!asks_local_only("автономный робот"));
        assert!(!asks_local_only("работать с автономным роботом"));
        assert!(!asks_local_only("Локальная модель медленная"));
        assert!(!asks_local_only(
            "Проведи собеседование и дай краткие ответы"
        ));

        // An explicit server preference keeps the normal priority.
        assert!(!asks_local_only("Локальная модель медленная, хочу сервер"));
        assert!(!asks_local_only("офлайн-собеседование, хочу сервер"));
        assert!(!asks_local_only("offline interview, use the server"));
        assert!(!asks_local_only("без интернета не работает, хочу сервер"));

        // Negations do not become an offline request.
        assert!(!asks_local_only("Не локально, нужен рабочий сервер"));
        assert!(!asks_local_only("Не только локально, но и через сервер"));
        assert!(!asks_local_only("Не хочу локально, нужен сервер"));
        assert!(!asks_local_only("офлайн не нужен"));
        assert!(!asks_local_only("Do not use offline mode"));
        assert!(!asks_local_only("Don't use offline mode"));
        assert!(!asks_local_only(
            "Do not use offline mode, connect the server"
        ));
    }
}
