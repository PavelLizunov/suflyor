//! Text normalization for the TeraTTSv2 encoder, a faithful port of the
//! reference pipeline in `teratts.py` (NFC → punctuation spacing → digit/word
//! spacing → vocabulary filter → language-tag validation → tagged number
//! expansion → NFKD). One deliberate RC17 gap: automatic Russian stress via
//! the bundled RUAccent graphs is not orchestrated yet, so manual `+` markers
//! pass through unchanged and unmarked Russian text is synthesized as-is.

use anyhow::{anyhow, Result};
use unicode_normalization::UnicodeNormalization;

use crate::indexer::UnicodeIndexer;
use crate::num2words::num2words;

/// Encoded-ready text: `model_text` keeps `+` stress markers (NFKD),
/// `duration_text` is the same text with markers stripped.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelText {
    pub model_text: String,
    pub duration_text: String,
}

/// Wrap untagged text in a `<lang>…</lang>` span. Already-tagged text is left
/// alone (validation happens later and reports precise tag errors).
pub fn ensure_language_tags(text: &str, lang: &str) -> String {
    if !has_language_tags(text) {
        format!("<{lang}>{text}</{lang}>")
    } else {
        text.to_string()
    }
}

/// Full reference pipeline minus RUAccent stress marking.
pub fn prepare(raw_text: &str, indexer: &UnicodeIndexer) -> Result<ModelText> {
    let text: String = raw_text.nfc().collect();
    let text = add_punctuation_spaces(&text);
    let text = add_number_word_spaces(&text);
    let text = skip_unsupported(&text, indexer, true);
    let text = expand_tagged_numbers(&text)?;
    let text = skip_unsupported(&text, indexer, false);
    let model_text: String = text.nfkd().collect();
    let duration_text = model_text.replace('+', "");
    Ok(ModelText {
        model_text,
        duration_text,
    })
}

// ---------------------------------------------------------------------------
// Spacing passes
// ---------------------------------------------------------------------------

/// Separate punctuation from a following non-space character without splitting
/// decimal literals (`3.5`) or closing tags (`.</ru>`).
fn add_punctuation_spaces(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 8);
    for (i, &c) in chars.iter().enumerate() {
        out.push(c);
        if !matches!(c, '.' | ',' | '!' | '?' | ';' | ':' | '…') {
            continue;
        }
        let prev = if i > 0 { Some(chars[i - 1]) } else { None };
        let following = chars.get(i + 1).copied();
        let Some(next) = following else { continue };
        if next.is_whitespace() || next == '<' {
            continue;
        }
        if matches!(c, '.' | ',')
            && prev.is_some_and(|p| p.is_ascii_digit())
            && next.is_ascii_digit()
        {
            continue;
        }
        out.push(' ');
    }
    out
}

/// Space between a digit and a following Latin/Cyrillic letter (`21яблоко` →
/// `21 яблоко`), matching `(?<=\d)(?=[A-Za-zА-Яа-яЁё])`.
fn add_number_word_spaces(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len() + 4);
    for (i, &c) in chars.iter().enumerate() {
        if c.is_ascii_digit() {
            if let Some(&next) = chars.get(i + 1) {
                if is_word_letter(next) {
                    out.push(c);
                    out.push(' ');
                    continue;
                }
            }
        }
        out.push(c);
    }
    out
}

fn is_word_letter(c: char) -> bool {
    c.is_ascii_alphabetic()
        || ('\u{0410}'..='\u{044F}').contains(&c)
        || c == '\u{0401}'
        || c == '\u{0451}'
}

// ---------------------------------------------------------------------------
// Vocabulary filter
// ---------------------------------------------------------------------------

/// Keep only characters whose NFKD decomposition exists in the indexer table.
/// With `preserve_digits`, digits survive this pass long enough for tagged
/// number expansion to consume them.
fn skip_unsupported(text: &str, indexer: &UnicodeIndexer, preserve_digits: bool) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut skipped = 0usize;
    for c in text.chars() {
        let supported = indexer.supports(c);
        if supported || (preserve_digits && c.is_ascii_digit()) {
            kept.push(c);
        } else {
            skipped += 1;
        }
    }
    if skipped > 0 {
        // Count only: the protocol must not echo user text into logs.
        eprintln!("[suflyor-teratts] skipped {skipped} unsupported char(s)");
    }
    kept
}

// ---------------------------------------------------------------------------
// Language tags
// ---------------------------------------------------------------------------

/// Only exact two-letter ASCII tags participate. A literal less-than
/// sign, a generic type or an HTML element stays ordinary text.
fn tag_tokens(text: &str) -> impl Iterator<Item = (usize, usize, bool, &str)> {
    text.match_indices('<').filter_map(move |(start, _)| {
        let closing = text.as_bytes().get(start + 1) == Some(&b'/');
        let name = start + 1 + usize::from(closing);
        let lang = text.get(name..name + 2)?;
        (lang.bytes().all(|b| b.is_ascii_lowercase())
            && text.as_bytes().get(name + 2) == Some(&b'>'))
        .then_some((start, name + 3, closing, lang))
    })
}

pub(crate) fn has_language_tags(text: &str) -> bool {
    tag_tokens(text).next().is_some()
}

/// One nonoverlapping run. The innermost language applies to nested text.
#[derive(Debug)]
pub(crate) struct LanguageSpan<'a> {
    pub lang: Option<&'a str>,
    pub text: &'a str,
}

pub(crate) fn validate_language_tags(text: &str) -> Result<Vec<LanguageSpan<'_>>> {
    let mut stack = Vec::new();
    let mut spans = Vec::new();
    let mut cursor = 0;
    for (start, end, closing, lang) in tag_tokens(text) {
        if !matches!(lang, "ru" | "en") {
            return Err(anyhow!("unsupported language tag"));
        }
        if start > cursor {
            spans.push(LanguageSpan {
                lang: stack.last().copied(),
                text: &text[cursor..start],
            });
        }
        if closing {
            if stack.pop() != Some(lang) {
                return Err(anyhow!("language tags must be balanced"));
            }
        } else {
            stack.push(lang);
        }
        cursor = end;
    }
    if cursor == 0 || !stack.is_empty() {
        return Err(anyhow!("language tags must be balanced"));
    }
    if cursor < text.len() {
        spans.push(LanguageSpan {
            lang: None,
            text: &text[cursor..],
        });
    }
    Ok(spans)
}

// ---------------------------------------------------------------------------
// Number expansion
// ---------------------------------------------------------------------------

fn is_wordish(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Spell out numeric literals inside each balanced language span, matching the
/// reference `TAGGED_NUMBER` boundaries.
fn expand_tagged_numbers(text: &str) -> Result<String> {
    let mut out = String::with_capacity(text.len() + 16);
    for span in validate_language_tags(text)? {
        let Some(lang) = span.lang else {
            out.push_str(span.text);
            continue;
        };
        out.push_str(&format!("<{lang}>"));
        if span.text.bytes().any(|b| b.is_ascii_digit()) {
            let chars: Vec<char> = span.text.chars().collect();
            let mut i = 0;
            while i < chars.len() {
                if let Some((literal, len)) = match_number(&chars, i) {
                    out.push_str(&num2words(&literal, lang).unwrap_or(literal));
                    i += len;
                } else {
                    out.push(chars[i]);
                    i += 1;
                }
            }
        } else {
            out.push_str(span.text);
        }
        out.push_str(&format!("</{lang}>"));
    }
    Ok(out)
}

/// Match `(?<![\w.])[-−]?\d+(?:[.,]\d+)?(?![\w.])` at position `i`, including
/// the regex engine's backtracking: when the fractional form fails the
/// trailing lookahead (`3,14.` — sentence period), the integer alone is
/// tried (`3`), exactly like the reference `TAGGED_NUMBER`.
fn match_number(chars: &[char], i: usize) -> Option<(String, usize)> {
    fn lookahead_ok(chars: &[char], pos: usize) -> bool {
        pos >= chars.len() || !(is_wordish(chars[pos]) || chars[pos] == '.')
    }
    if i > 0 && (is_wordish(chars[i - 1]) || chars[i - 1] == '.') {
        return None;
    }
    let mut j = i;
    if chars.get(j) == Some(&'-') || chars.get(j) == Some(&'−') {
        j += 1;
    }
    let digits_start = j;
    while j < chars.len() && chars[j].is_ascii_digit() {
        j += 1;
    }
    if j == digits_start {
        return None;
    }
    let int_end = j;
    if matches!(chars.get(j), Some('.') | Some(',')) {
        let mut k = j + 1;
        let frac_start = k;
        while k < chars.len() && chars[k].is_ascii_digit() {
            k += 1;
        }
        if k > frac_start && lookahead_ok(chars, k) {
            let literal: String = chars[i..k].iter().collect();
            return Some((literal, k - i));
        }
    }
    if !lookahead_ok(chars, int_end) {
        return None;
    }
    let literal: String = chars[i..int_end].iter().collect();
    Some((literal, int_end - i))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    /// Indexer table that accepts ASCII, Cyrillic, and the common punctuation
    /// used by these tests — everything else is unsupported.
    fn test_indexer() -> UnicodeIndexer {
        let mut entries = Vec::with_capacity(65_536);
        for cp in 0..65_536u32 {
            let c = char::from_u32(cp);
            let supported = match c {
                Some(c)
                    if c.is_ascii()
                        || ('\u{0400}'..='\u{04FF}').contains(&c)
                        // Combining marks so NFKD decompositions (Ё → Е + ̈,
                        // й → и + ̆) stay supported, like the real table.
                        || ('\u{0300}'..='\u{036F}').contains(&c)
                        || matches!(c, '+' | '<' | '>' | '/' | '…' | '«' | '»') =>
                {
                    cp as i64
                }
                _ => -1,
            };
            entries.push(serde_json::Value::Number(serde_json::Number::from(
                supported,
            )));
        }
        let json = serde_json::Value::Array(entries).to_string();
        UnicodeIndexer::from_json(&json).unwrap()
    }

    #[test]
    fn wraps_untagged_text_and_keeps_tagged() {
        assert_eq!(ensure_language_tags("привет", "ru"), "<ru>привет</ru>");
        assert_eq!(ensure_language_tags("<en>hi</en>", "ru"), "<en>hi</en>");
    }

    #[test]
    fn punctuation_spacing_keeps_decimals_and_tags() {
        assert_eq!(add_punctuation_spaces("Привет,мир"), "Привет, мир");
        assert_eq!(add_punctuation_spaces("3.5"), "3.5");
        assert_eq!(add_punctuation_spaces("конец.</ru>"), "конец.</ru>");
        assert_eq!(add_punctuation_spaces("Раз!Два"), "Раз! Два");
    }

    #[test]
    fn number_word_spacing() {
        assert_eq!(add_number_word_spaces("21яблоко"), "21 яблоко");
        assert_eq!(add_number_word_spaces("21 яблоко"), "21 яблоко");
        assert_eq!(add_number_word_spaces("42apples"), "42 apples");
        assert_eq!(add_number_word_spaces("3.5"), "3.5");
    }

    #[test]
    fn language_tag_validation_rules() {
        assert!(validate_language_tags("<ru>текст</ru>").is_ok());
        assert!(validate_language_tags("<ru>а</ru> <en>b</en>").is_ok());
        assert!(validate_language_tags("текст").is_err());
        assert!(validate_language_tags("<ru>текст").is_err());
        assert!(validate_language_tags("текст</ru>").is_err());
        assert!(validate_language_tags("<de>текст</de>").is_err());
        assert!(validate_language_tags("<ru>текст</en>").is_err());
        assert!(validate_language_tags("<ru>а < б</ru>").is_ok());
        assert!(validate_language_tags("<ru>Vector<T> и <div></ru>").is_ok());
    }

    #[test]
    fn nested_languages_have_disjoint_ranges_and_restore_the_parent() {
        assert_eq!(
            expand_tagged_numbers("<ru>до <en>2</en> после 3</ru>").unwrap(),
            "<ru>до </ru><en>two</en><ru> после три</ru>"
        );
        assert!(expand_tagged_numbers("<ru><en>2</ru></en>").is_err());
    }

    #[test]
    fn expands_tagged_numbers_per_language() {
        assert_eq!(
            expand_tagged_numbers("<ru>У меня 21 яблоко.</ru>").unwrap(),
            "<ru>У меня двадцать один яблоко.</ru>"
        );
        assert_eq!(
            expand_tagged_numbers("<en>I have 42 apples.</en>").unwrap(),
            "<en>I have forty-two apples.</en>"
        );
        assert_eq!(
            expand_tagged_numbers("<ru>Версия 1.2.3 вышла.</ru>").unwrap(),
            "<ru>Версия 1.2.3 вышла.</ru>"
        );
        assert_eq!(
            expand_tagged_numbers("<ru>Пи равен 3,14</ru>").unwrap(),
            "<ru>Пи равен три целые и четырнадцать сотых</ru>"
        );
        // Sentence-final period defeats the fractional lookahead, so the
        // reference regex backtracks and expands only the integer part.
        assert_eq!(
            expand_tagged_numbers("<ru>Пи равен 3,14.</ru>").unwrap(),
            "<ru>Пи равен три,14.</ru>"
        );
    }

    #[test]
    fn full_pipeline_produces_nfkd_and_duration_text() {
        let idx = test_indexer();
        let mt = prepare("<ru>Ёлка 1.</ru>", &idx).unwrap();
        // NFKD decomposes Ё → Е + combining diaeresis.
        assert!(mt.model_text.contains('\u{0308}'));
        assert_eq!(mt.duration_text, mt.model_text.replace('+', ""));
    }

    #[test]
    fn manual_stress_markers_survive_pipeline() {
        let idx = test_indexer();
        let mt = prepare("<ru>з+амок</ru>", &idx).unwrap();
        assert!(mt.model_text.contains("+а"));
        assert!(!mt.duration_text.contains('+'));
    }

    #[test]
    fn unsupported_characters_are_dropped() {
        let idx = test_indexer();
        let mt = prepare("<ru>ок \u{1F600}</ru>", &idx).unwrap();
        assert!(!mt.model_text.contains('\u{1F600}'));
    }
}
