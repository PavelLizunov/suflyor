use super::{Intent, OpenTileSummary, Segment, SuggestedTarget};
use crate::runtime::{detect_trigger, looks_like_real_speech, Trigger};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

/// Repairs only bounded token matches, without changing the stored transcript.
/// Supply `canonical=alias|another alias` in meeting context (one per line),
/// or `canonical=alias|alias` entries among whitespace-separated keywords.
#[derive(Default)]
pub struct TermNormalizer {
    aliases: BTreeMap<Vec<String>, String>,
    max_words: usize,
}

impl TermNormalizer {
    pub fn new(trigger_keywords: &str, meeting_context: &str) -> Self {
        let mut normalizer = Self::default();
        for (canonical, aliases) in [("API", "эй пи ай"), ("SQL", "эс кью эл")] {
            normalizer.add(canonical, aliases);
        }
        for entry in trigger_keywords
            .split_whitespace()
            .chain(meeting_context.lines())
            .take(128)
        {
            if let Some((canonical, aliases)) = entry.split_once('=') {
                let canonical = canonical.trim();
                if canonical.len() <= 64
                    && !canonical.is_empty()
                    && canonical
                        .chars()
                        .all(|ch| ch.is_alphanumeric() || " ._+-/#".contains(ch))
                {
                    for alias in aliases.split('|').take(8) {
                        normalizer.add(canonical, alias.trim());
                    }
                }
            }
        }
        normalizer
    }

    fn add(&mut self, canonical: &str, alias: &str) {
        if alias.is_empty()
            || alias.len() > 128
            || !alias.chars().all(|ch| is_word(ch) || ch.is_whitespace())
        {
            return;
        }
        let words: Vec<_> = alias.split_whitespace().map(str::to_lowercase).collect();
        if (1..=5).contains(&words.len()) {
            self.max_words = self.max_words.max(words.len());
            self.aliases.insert(words, canonical.into());
        }
    }

    pub(super) fn normalize<'text>(&self, text: &'text str) -> Cow<'text, str> {
        if self.aliases.is_empty() {
            return Cow::Borrowed(text);
        }
        let spans: Vec<_> = text
            .split(|ch: char| !is_word(ch))
            .filter(|part| !part.is_empty())
            .map(|part| {
                let start = part.as_ptr() as usize - text.as_ptr() as usize;
                (start, start + part.len(), part.to_lowercase())
            })
            .collect();
        let words: Vec<_> = spans.iter().map(|(_, _, word)| word.clone()).collect();
        let mut result = String::new();
        let mut copied = 0;
        let mut index = 0;
        while let Some(&(start, _, _)) = spans.get(index) {
            let found = (1..=self.max_words.min(spans.len() - index))
                .rev()
                .find_map(|count| {
                    let span = &spans[index..index + count];
                    let end = span.last()?.1;
                    if text[..start].ends_with('-')
                        || text[end..].starts_with('-')
                        || !span
                            .windows(2)
                            .all(|pair| text[pair[0].1..pair[1].0].chars().all(char::is_whitespace))
                    {
                        return None;
                    }
                    self.aliases
                        .get(&words[index..index + count])
                        .map(|canonical| (canonical, end, count))
                });
            if let Some((canonical, end, count)) = found {
                result.push_str(&text[copied..start]);
                result.push_str(canonical);
                copied = end;
                index += count;
            } else {
                index += 1;
            }
        }
        if copied == 0 {
            Cow::Borrowed(text)
        } else {
            result.push_str(&text[copied..]);
            Cow::Owned(result)
        }
    }
}

fn is_word(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

pub(super) fn should_skip_model_inference(text: &str, has_open_turn: bool) -> bool {
    if has_open_turn {
        return false;
    }
    if !text.contains('?') && !looks_like_real_speech(text) {
        return true;
    }
    let lower = text.to_lowercase();
    // A series of acknowledgements is still a backchannel, in any order.
    // Keep multi-word idioms separate so a single "it" never qualifies.
    if spoken_words(&lower).all(|word| {
        matches!(
            word,
            "мм" | "угу"
                | "ага"
                | "ок"
                | "окей"
                | "понял"
                | "поняла"
                | "да"
                | "хорошо"
                | "понятно"
                | "yeah"
                | "okay"
        )
    }) {
        return true;
    }
    let utterance = spoken_words(&lower).collect::<Vec<_>>().join(" ");
    matches!(
        utterance.as_str(),
        "а" | "всё понятно"
            | "uh huh"
            | "got it"
            | "yeah got it"
            | "all right"
            | "sounds good"
            | "yes thanks"
    )
}

pub(super) fn ends_in_open_conditional(text: &str) -> bool {
    let lower = text.to_lowercase();
    let mut words = spoken_words(&lower).collect::<Vec<_>>().into_iter();
    match words.next_back() {
        Some("то") => words.any(|word| word == "если"),
        Some("then") => words.any(|word| word == "if"),
        _ => false,
    }
}

pub(super) fn unfinished(text: &str) -> bool {
    let text = text.trim_end();
    let lower = text.to_lowercase();
    text.ends_with([',', '…'])
        || text.ends_with("...")
        || ends_in_open_conditional(text)
        || matches!(
            spoken_words(&lower).last(),
            Some(
                "и" | "или"
                    | "для"
                    | "про"
                    | "при"
                    | "чтобы"
                    | "если"
                    | "на"
                    | "из"
                    | "в"
                    | "с"
                    | "по"
                    | "к"
                    | "and"
                    | "or"
                    | "if"
                    | "with"
                    | "for"
                    | "the"
                    | "of"
            )
        )
}

// These shapes only resolve a tentative decision after the speaker stops.
// Restrict requests to a complete verb + object, never a dangling "can you".
pub(super) fn complete_example_request(text: &str) -> bool {
    let lower = text.to_lowercase();
    let words = spoken_words(&lower).collect::<Vec<_>>();
    let rest = match words.as_slice() {
        ["можете" | "можешь", tail @ ..] | ["могли" | "мог" | "могла", "бы", tail @ ..] => {
            tail
        }
        _ => return false,
    };
    matches!(
        rest,
        ["привести" | "дать" | "показать", "пример" | "примеры"]
            | [
                "привести" | "дать" | "показать",
                "конкретный" | "простой" | "другой" | "реальный",
                "пример"
            ]
    )
}

pub(super) fn contextual_question(text: &str) -> bool {
    let lower = text.to_lowercase();
    let words = spoken_words(&lower).collect::<Vec<_>>();
    let words = words.strip_prefix(&["а"]).unwrap_or(&words);
    let words = words.strip_prefix(&["вот"]).unwrap_or(words);
    matches!(words,
        ["у", "него" | "неё" | "нее" | "них" | "этого", "какой" | "какая" | "какое" | "какие", noun]
            if noun.chars().count() >= 3)
}

pub(super) fn conditional_followup(text: &str) -> bool {
    let lower = text.to_lowercase();
    let words = spoken_words(&lower).collect::<Vec<_>>();
    matches!(
        words.as_slice(),
        ["а", "если", _, _, _, ..] | ["and", "if", _, _, _, ..]
    )
}

pub(super) fn classify_rules(text: &str, trigger_keywords: &str) -> Intent {
    if unfinished(text) {
        return Intent::Incomplete;
    }
    let lower = text.to_lowercase();
    let lower = lower.trim_start();
    if text.contains('?')
        && (has_bare_reference(text)
            || ends_in_bare_contrast(text)
            || [
                "а если ",
                "а что насчёт ",
                "а что насчет ",
                "а что с ",
                "а для ",
                "and if ",
                "what about ",
                "and what about ",
                "how about ",
                "and for ",
            ]
            .iter()
            .any(|prefix| lower.starts_with(prefix)))
    {
        return Intent::FollowUp;
    }
    if [
        "explain ",
        "describe ",
        "tell me ",
        "design ",
        "walk me through ",
        "show me ",
        "покажите",
        "покажи ",
        "сравни ",
        "сравните ",
        "спроектируйте",
        "приведите пример",
        "расскажи",
        "опиши",
        "поясни",
        "объясни",
        "спроектируй",
        "приведи пример",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix))
    {
        return Intent::Task;
    }
    match detect_trigger(text, trigger_keywords) {
        Some(Trigger::Question(_)) => Intent::Question,
        Some(Trigger::Keyword(..)) | None => Intent::Statement,
    }
}

pub(super) fn rules_target(
    text: &str,
    context: &[Segment],
    candidates: &[&OpenTileSummary],
) -> SuggestedTarget {
    fn terms(text: &str) -> BTreeSet<String> {
        let lowercase = text.to_lowercase();
        spoken_words(&lowercase)
            .filter(|word| {
                word.chars().count() >= 3
                    && !matches!(
                        *word,
                        "what"
                            | "about"
                            | "how"
                            | "would"
                            | "this"
                            | "that"
                            | "then"
                            | "when"
                            | "why"
                            | "with"
                            | "the"
                            | "and"
                            | "our"
                            | "does"
                            | "это"
                            | "тогда"
                            | "насчёт"
                            | "насчет"
                            | "если"
                            | "почему"
                            | "как"
                            | "что"
                            | "работает"
                            | "можно"
                    )
            })
            .map(str::to_owned)
            .collect()
    }

    if candidates.is_empty() {
        return SuggestedTarget::Unresolved { probability: 1.0 };
    }
    let current_terms = terms(text);
    let previous_terms = context
        .last()
        .map(|previous| terms(&previous.text))
        .unwrap_or_default();
    let bare = has_bare_reference(text) || current_terms.is_empty();
    let mut best = None;
    let mut tied = false;
    for tile in candidates {
        let mut tile_terms = terms(&tile.title);
        tile_terms.extend(terms(&tile.excerpt));
        let overlap = tile_terms
            .intersection(if bare {
                &previous_terms
            } else {
                &current_terms
            })
            .count();
        match best {
            Some((_, score)) if overlap == score => tied = true,
            Some((_, score)) if overlap < score => {}
            _ => {
                best = Some((*tile, overlap));
                tied = false;
            }
        }
    }
    match best {
        Some((tile, score)) if !tied && score > 0 => {
            SuggestedTarget::for_tile(tile, if score >= 2 { 0.75 } else { 0.5 })
        }
        Some((_, 0)) if !bare && current_terms.len() >= 2 => {
            SuggestedTarget::NewTile { probability: 0.65 }
        }
        _ => SuggestedTarget::Unresolved { probability: 1.0 },
    }
}

// Even a full-length question may refer back to a specific answer.
// Keep target resolution on the model path in that case.
pub(super) fn standalone_question(text: &str) -> bool {
    starts_question(text)
        && !spoken_words(&text.to_lowercase()).any(|word| {
            matches!(
                word,
                "это"
                    | "эту"
                    | "этого"
                    | "этом"
                    | "этим"
                    | "оно"
                    | "него"
                    | "его"
                    | "там"
                    | "тогда"
                    | "that"
                    | "this"
                    | "it"
                    | "those"
                    | "these"
                    | "they"
            )
        })
}

fn starts_question(text: &str) -> bool {
    let head = text
        .split_whitespace()
        .find(|word| !matches!(word.to_lowercase().as_str(), "а" | "и" | "ну"));
    text.split_whitespace().count() >= 3
        && head.is_some_and(|word| {
            matches!(
                word.to_lowercase().as_str(),
                "как"
                    | "какие"
                    | "какой"
                    | "какая"
                    | "какое"
                    | "чем"
                    | "что"
                    | "почему"
                    | "зачем"
                    | "где"
                    | "откуда"
                    | "куда"
                    | "сколько"
                    | "когда"
                    | "кто"
                    | "how"
                    | "what"
                    | "why"
                    | "which"
                    | "when"
                    | "who"
                    | "where"
            )
        })
}

pub(super) fn question_spans(text: &str) -> Vec<&str> {
    let text = text.trim();
    if !text.ends_with('?') || text.contains(['"', '«', '»', '`']) {
        return vec![text];
    }
    let clauses: Vec<_> = text.split_inclusive('?').map(str::trim).collect();
    if clauses.len() > 1 {
        if clauses
            .iter()
            .all(|clause| starts_question(clause) && clause.ends_with('?'))
        {
            return clauses;
        }
        return vec![text];
    }

    for (offset, link) in [" и ", " а "]
        .into_iter()
        .flat_map(|link| text.match_indices(link))
    {
        let first = &text[..offset];
        let second = &text[offset + link.len()..];
        if !first.contains(',') && starts_question(first) && starts_question(second) {
            return vec![first, second];
        }
    }
    vec![text]
}

fn spoken_words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
}

fn contrast_word(word: &str) -> bool {
    matches!(
        word,
        "первом" | "втором" | "третьем" | "другом" | "остальных"
    )
}

pub(super) fn has_bare_reference(text: &str) -> bool {
    let lower = text.to_lowercase();
    let mut referent = false;
    for word in spoken_words(&lower) {
        if contrast_word(word)
            || matches!(
                word,
                "это"
                    | "такое"
                    | "этого"
                    | "оно"
                    | "такой"
                    | "такая"
                    | "that"
                    | "this"
                    | "it"
            )
        {
            referent = true;
            continue;
        }
        if !matches!(
            word,
            "а" | "и"
                | "в"
                | "во"
                | "на"
                | "ну"
                | "как"
                | "что"
                | "зачем"
                | "почему"
                | "где"
                | "делается"
                | "сделать"
                | "достигается"
                | "работает"
                | "работать"
                | "будет"
                | "можно"
                | "and"
                | "but"
                | "so"
                | "what"
                | "why"
                | "how"
                | "when"
                | "where"
                | "is"
                | "do"
                | "does"
                | "did"
                | "could"
                | "can"
                | "would"
                | "work"
                | "works"
                | "happen"
                | "happens"
                | "about"
                | "then"
                | "help"
                | "use"
                | "using"
                | "we"
                | "you"
        ) {
            return false;
        }
    }
    referent
}

pub(super) fn ends_in_bare_contrast(text: &str) -> bool {
    let tail = text.trim_end_matches(|ch: char| ch.is_whitespace() || ".?!…".contains(ch));
    let mut words = tail
        .rsplit(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty());
    let Some(place) = words.next().map(str::to_lowercase) else {
        return false;
    };
    if !contrast_word(&place) {
        return false;
    }
    matches!(
        words.next().map(str::to_lowercase).as_deref(),
        Some("в" | "во" | "на")
    ) && matches!(
        words.next().map(str::to_lowercase).as_deref(),
        Some("а" | "но")
    )
}

pub(super) fn has_interleaved_scripts(text: &str) -> bool {
    text.split(|ch: char| !ch.is_alphanumeric() && ch != '_')
        .any(|token| {
            let mut previous = None;
            let mut transitions = 0;
            for ch in token.chars() {
                let script = if ch.is_ascii_alphabetic() {
                    true
                } else if ('\u{0400}'..='\u{052f}').contains(&ch) {
                    false
                } else {
                    continue;
                };
                if previous.is_some_and(|value| script != value) {
                    transitions += 1;
                }
                previous = Some(script);
            }
            transitions >= 2
        })
}
