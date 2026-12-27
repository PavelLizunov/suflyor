//! Utterance chunking, ported from suflyor-tts so both sidecars bound their
//! per-synthesis latency the same way. Short chunks make first audio arrive
//! quickly while playback continues to buffer the following chunks.

pub const MAX_CHUNK_CHARS: usize = 120;

pub fn sanitize(text: &str) -> String {
    text.chars()
        .filter(|&c| c == '\n' || c == '\t' || !c.is_control())
        .collect()
}

pub fn chunk_text(text: &str) -> anyhow::Result<Vec<String>> {
    if !crate::textnorm::has_language_tags(text) {
        return Ok(plain_chunks(text, MAX_CHUNK_CHARS));
    }
    let mut chunks = Vec::new();
    for span in crate::textnorm::validate_language_tags(text)? {
        if let Some(lang) = span.lang {
            // Every dispatched job is independently normalized. Keep both
            // tags in its character budget, even across hard word breaks.
            let budget = MAX_CHUNK_CHARS - "<en></en>".len();
            chunks.extend(
                plain_chunks(span.text, budget)
                    .into_iter()
                    .map(|piece| format!("<{lang}>{piece}</{lang}>")),
            );
        } else {
            chunks.extend(plain_chunks(span.text, MAX_CHUNK_CHARS));
        }
    }
    Ok(chunks)
}

fn plain_chunks(text: &str, limit: usize) -> Vec<String> {
    let mut chunks: Vec<String> = Vec::new();
    let mut cur = String::new();
    for sentence in split_sentences(text) {
        let s_len = sentence.chars().count();
        if s_len > limit {
            push_trimmed(&mut chunks, std::mem::take(&mut cur));
            for piece in hard_split(&sentence, limit) {
                push_trimmed(&mut chunks, piece);
            }
            continue;
        }
        if cur.chars().count() + s_len > limit && !cur.is_empty() {
            push_trimmed(&mut chunks, std::mem::take(&mut cur));
        }
        cur.push_str(&sentence);
    }
    push_trimmed(&mut chunks, cur);
    chunks
}

fn push_trimmed(out: &mut Vec<String>, s: String) {
    let t = s.trim();
    if !t.is_empty() {
        out.push(t.to_string());
    }
}

fn split_sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in text.chars() {
        cur.push(ch);
        if matches!(ch, '.' | '!' | '?' | '…' | '\n' | ';') {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn hard_split(s: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for word in s.split_whitespace() {
        if !cur.is_empty() && cur.chars().count() + 1 + word.chars().count() > max {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        let mut count = cur.chars().count();
        for ch in word.chars() {
            if count == max {
                out.push(std::mem::take(&mut cur));
                count = 0;
            }
            cur.push(ch);
            count += 1;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn splits_on_sentence_boundaries() {
        let first = format!("{}!", "я".repeat(61));
        let second = format!("{}?", "ю".repeat(61));
        let text = format!("{first}{second}");
        assert_eq!(chunk_text(&text).unwrap(), [first, second]);
    }

    #[test]
    fn a_single_word_and_tagged_sentences_fit_each_job_without_losing_text() {
        let word = "я".repeat(MAX_CHUNK_CHARS * 2 + 1);
        let chunks = chunk_text(&word).unwrap();
        assert_eq!(chunks.concat(), word);
        assert!(chunks
            .iter()
            .all(|chunk| chunk.chars().count() <= MAX_CHUNK_CHARS));

        let long = "word ".repeat(65);
        let chunks = chunk_text(&format!("<en>{long}</en>")).unwrap();
        assert!(chunks.len() > 2);
        let mut words = Vec::new();
        for chunk in &chunks {
            assert!(chunk.chars().count() <= MAX_CHUNK_CHARS);
            let body = chunk
                .strip_prefix("<en>")
                .unwrap()
                .strip_suffix("</en>")
                .unwrap();
            words.extend(body.split_whitespace());
        }
        assert_eq!(words, vec!["word"; 65]);
        assert_eq!(
            chunk_text("<ru>до <en>2</en> после</ru>").unwrap(),
            ["<ru>до</ru>", "<en>2</en>", "<ru>после</ru>"]
        );
        assert!(chunk_text("<ru>bad</en>").is_err());
    }

    #[test]
    fn hard_splits_long_sentences() {
        let long = "слово ".repeat(200);
        let chunks = chunk_text(&long).unwrap();
        assert!(chunks.len() > 1);
        for chunk in &chunks {
            assert!(chunk.chars().count() <= MAX_CHUNK_CHARS);
        }
    }

    #[test]
    fn empty_and_blank_produce_nothing() {
        assert!(chunk_text("").unwrap().is_empty());
        assert!(chunk_text("   \n ").unwrap().is_empty());
    }

    #[test]
    fn sanitize_drops_control_chars_but_keeps_newlines() {
        assert_eq!(sanitize("a\u{0007}b\nc"), "ab\nc");
    }
}
