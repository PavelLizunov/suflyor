//! Knowledge Base — embedded markdown reference loaded on first access.
//!
//! Files in `overlay-backend/knowledge/*.md` are pulled into the binary at
//! compile time via `include_str!`. Each file is split on `\n## ` headings into
//! `KBEntry`s. A small in-memory inverted index makes case-insensitive
//! substring search fast enough to call on every keystroke (<5ms for
//! ~2000 entries).
//!
//! Counts as of v1: ~1300 glossary + ~120 commands + ~180 patterns ≈
//! 1600 atomic entries. Static, replaces nothing — the existing 53
//! `Snippet` library (in `config.rs`) continues to ship as user-editable
//! instant-expanders.
//!
//! Three sources, exposed to UI as a `source` tag on each result so users
//! can filter (e.g. "show only commands for /k8s").

use serde::Serialize;
use std::sync::OnceLock;

const GLOSSARY_MD: &str = include_str!("../knowledge/glossary.md");
const COMMANDS_MD: &str = include_str!("../knowledge/commands.md");
const PATTERNS_MD: &str = include_str!("../knowledge/patterns.md");

/// One reference entry. `key` is the first whitespace-separated token of the
/// heading, lowercased — convenient for exact-match lookups (e.g. `/k8s`).
/// `heading` is the full heading line (may contain " — full name"). `body`
/// is the markdown text up to the next `## ` heading or EOF.
///
/// Lowercase mirrors of `heading` and `body` are cached at parse time so
/// search-as-you-type doesn't re-allocate 1600 lowercase strings per
/// keystroke (S2 perf finding from 2nd-pass review). Mirrors are private
/// + `#[serde(skip)]` so the JSON shipped to the renderer is unchanged.
#[derive(Debug, Clone, Serialize)]
pub struct KBEntry {
    pub key: String,
    pub heading: String,
    pub body: String,
    /// "glossary" | "commands" | "patterns" — for UI grouping/filtering.
    pub source: &'static str,
    #[serde(skip)]
    heading_lower: String,
    #[serde(skip)]
    body_lower: String,
    /// Extra match terms (curated mis-spellings / STT variants / transliterations,
    /// e.g. "starrox", "экзасол") parsed from an `Aliases:` line in the body.
    /// Lowercased. Used by `reference_for` so a mangled term still pulls the entry.
    #[serde(skip)]
    aliases: Vec<String>,
}

impl KBEntry {
    /// Build a `KBEntry` from raw fields. Computes the lowercase
    /// caches automatically. Used by both the embedded-doc `parse`
    /// path and downstream tests / fakes that need to construct
    /// entries without going through the markdown parser.
    #[must_use]
    pub fn new(key: String, heading: String, body: String, source: &'static str) -> Self {
        let heading_lower = heading.to_lowercase();
        let body_lower = body.to_lowercase();
        Self {
            key,
            heading,
            body,
            source,
            heading_lower,
            body_lower,
            aliases: Vec::new(),
        }
    }
}

/// Lazy global. First call pays parsing cost (≈30ms for 1600 entries on a
/// 2024 laptop), subsequent calls return cached slice.
static CACHE: OnceLock<Vec<KBEntry>> = OnceLock::new();

pub fn all() -> &'static [KBEntry] {
    CACHE
        .get_or_init(|| {
            let mut v = Vec::with_capacity(2000);
            v.extend(parse(GLOSSARY_MD, "glossary"));
            v.extend(parse(COMMANDS_MD, "commands"));
            v.extend(parse(PATTERNS_MD, "patterns"));
            v
        })
        .as_slice()
}

/// Split a markdown doc into entries. Skips the preamble before the first
/// `## ` heading. Empty bodies are dropped (so a heading-only chunk doesn't
/// pollute the index).
fn parse(md: &str, source: &'static str) -> Vec<KBEntry> {
    let mut out = Vec::new();
    // First chunk is the preamble — drop it.
    let mut iter = md.split("\n## ");
    let _preamble = iter.next();
    for chunk in iter {
        let mut lines = chunk.splitn(2, '\n');
        let heading = lines.next().unwrap_or("").trim();
        let raw_body = lines.next().unwrap_or("").trim();
        if heading.is_empty() || raw_body.is_empty() {
            continue;
        }
        // Key = first whitespace token of the heading. e.g.
        // "kubernetes — k8s" → "kubernetes".
        let key = heading
            .split(|c: char| c.is_whitespace() || c == '—')
            .next()
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if key.is_empty() {
            continue;
        }
        // Pull optional `Aliases: a, b, c` line(s) out of the body so the terms
        // match queries (curated mis-spellings / STT variants) without
        // cluttering the displayed/injected definition.
        let mut aliases: Vec<String> = Vec::new();
        let mut kept: Vec<&str> = Vec::new();
        for line in raw_body.lines() {
            let t = line.trim_start();
            if t.to_lowercase().starts_with("aliases:") {
                if let Some(idx) = t.find(':') {
                    for a in t[idx + 1..].split(',') {
                        let a = a.trim().to_lowercase();
                        if a.chars().count() >= 2 {
                            aliases.push(a);
                        }
                    }
                }
            } else {
                kept.push(line);
            }
        }
        let body = kept.join("\n").trim().to_string();
        if body.is_empty() {
            continue;
        }
        let heading_lower = heading.to_lowercase();
        let body_lower = body.to_lowercase();
        out.push(KBEntry {
            key,
            heading: heading.to_string(),
            body,
            source,
            heading_lower,
            body_lower,
            aliases,
        });
    }
    out
}

/// Search the KB.
///
/// Ranking:
///   1. Exact key match (highest — wins above all)
///   2. Key starts with query
///   3. Heading contains query (case-insensitive)
///   4. Body contains query (case-insensitive)
///
/// `limit` caps result count; query is trimmed + lowercased before match.
/// Empty query returns empty. Returns owned `KBEntry`s (cheap clone — just
/// strings, and the underlying str data is `'static`).
pub fn search(query: &str, limit: usize) -> Vec<KBEntry> {
    // Cap query length to prevent DoS / accidental megabyte paste via the
    // search box — every char extends the contains() scan over body_lower.
    // 200 chars is way past any legitimate use (longest KB heading is ~80).
    const MAX_QUERY_CHARS: usize = 200;
    let trimmed = query.trim();
    let truncated: String = if trimmed.chars().count() > MAX_QUERY_CHARS {
        trimmed.chars().take(MAX_QUERY_CHARS).collect()
    } else {
        trimmed.to_string()
    };
    let q = truncated.to_lowercase();
    if q.is_empty() || limit == 0 {
        return Vec::new();
    }
    let entries = all();

    let mut rank0: Vec<&KBEntry> = Vec::with_capacity(1);
    let mut rank1: Vec<&KBEntry> = Vec::with_capacity(limit);
    let mut rank2: Vec<&KBEntry> = Vec::with_capacity(limit);
    let mut rank3: Vec<&KBEntry> = Vec::with_capacity(limit);

    for e in entries {
        let key_lower = &e.key; // already lowercase from parse()
        if key_lower == &q {
            rank0.push(e);
            if rank0.len() >= limit {
                break;
            }
            continue;
        }
        if key_lower.starts_with(&q) {
            if rank1.len() < limit {
                rank1.push(e);
            }
            continue;
        }
        if rank0.len() + rank1.len() >= limit {
            continue;
        }
        // heading_lower + body_lower pre-computed at parse() (see KBEntry).
        if e.heading_lower.len() >= q.len() && e.heading_lower.contains(&q) {
            if rank2.len() < limit {
                rank2.push(e);
            }
            continue;
        }
        let needed = limit.saturating_sub(rank0.len() + rank1.len() + rank2.len());
        if rank3.len() < needed && e.body_lower.len() >= q.len() && e.body_lower.contains(&q) {
            rank3.push(e);
        }
    }

    rank0
        .into_iter()
        .chain(rank1)
        .chain(rank2)
        .chain(rank3)
        .take(limit)
        .cloned()
        .collect()
}

/// Get a single entry by exact key (case-insensitive). Used by `/keyname`
/// palette to instantly resolve a known shortcut without ranking overhead.
pub fn get(key: &str) -> Option<&'static KBEntry> {
    let q = key.trim().to_lowercase();
    all().iter().find(|e| e.key == q)
}

/// Build a compact reference block from KB entries whose KEY appears as a whole
/// word in `query`. This grounds the LLM on domain terms it may not know (e.g.
/// "Exasol") WITHOUT injecting noise into generic questions — only an explicit
/// term mention pulls its entry. Returns `None` if nothing matches.
/// `max_entries` caps the count; `max_chars` caps the total length.
#[must_use]
pub fn reference_for(query: &str, max_entries: usize, max_chars: usize) -> Option<String> {
    let q = query.to_lowercase();
    // Tokenize into the set of words (alphanumeric + '-'/'_'), keeping tokens
    // of >= 2 chars so single letters don't match short keys.
    let tokens: std::collections::HashSet<&str> = q
        .split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_'))
        .filter(|t| t.chars().count() >= 2)
        .collect();
    if tokens.is_empty() {
        return None;
    }
    let mut out = String::new();
    let mut count = 0usize;
    for e in all() {
        if count >= max_entries {
            break;
        }
        // Match the canonical key (as a whole word) OR any curated alias.
        // Token-bounded (was a raw `q.contains` substring, which could fire an
        // alias inside an unrelated longer word — e.g. "java" in "javascript",
        // injecting a wrong KB block into the grounding prompt). Require every
        // word of the alias to appear as a whole token; multi-word aliases
        // ("стар рокс") need all parts present. Keep the >=4-char noise floor.
        let matched = tokens.contains(e.key.as_str())
            || e.aliases.iter().any(|a| {
                if a.chars().count() < 4 {
                    return false;
                }
                let subs: Vec<&str> = a.split_whitespace().collect();
                !subs.is_empty() && subs.iter().all(|w| tokens.contains(w))
            });
        if matched {
            let block = format!("### {}\n{}\n\n", e.heading, e.body);
            if out.len() + block.len() > max_chars {
                continue;
            }
            out.push_str(&block);
            count += 1;
        }
    }
    let out = out.trim_end().to_string();
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parser robustness: each entry has non-empty key, heading, body, and
    /// the key is lowercased / whitespace-stripped.
    #[test]
    fn every_entry_well_formed() {
        for e in all() {
            assert!(!e.key.is_empty(), "empty key in heading: {}", e.heading);
            assert_eq!(
                e.key,
                e.key.trim().to_lowercase(),
                "key not normalized: {}",
                e.key
            );
            assert!(!e.heading.is_empty());
            assert!(!e.body.is_empty(), "empty body for {}", e.key);
        }
    }
}
