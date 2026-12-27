//! Knowledge Base — embedded markdown reference loaded on first access.
//!
//! Files in `overlay-backend/knowledge/*.md` are pulled into the binary at
//! compile time via `include_str!`. Each file is split on `\n## ` headings into
//! `KBEntry`s. Search scans the cached entries and ranks matches by field.
//!
//! Counts as of v1: ~1300 glossary + ~120 commands + ~180 patterns ≈
//! 1600 atomic entries. Static, replaces nothing — the existing 53
//! `Snippet` library (in `config.rs`) continues to ship as user-editable
//! instant-expanders.
//!
//! Keys can repeat across the three sources. The palette carries the source
//! tag alongside the key so it can open the exact result.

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
            if let Some((_, values)) = t
                .split_once(':')
                .filter(|(label, _)| label.eq_ignore_ascii_case("aliases"))
            {
                for a in values.split(',') {
                    let a = a.trim().to_lowercase();
                    if a.chars().count() >= 2 {
                        aliases.push(a);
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
        let mut entry = KBEntry::new(key, heading.to_string(), body, source);
        entry.aliases = aliases;
        out.push(entry);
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
/// Empty queries return no results. Only the selected entries are cloned.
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

/// Return the first exact match across sources, ignoring key case.
pub fn get(key: &str) -> Option<&'static KBEntry> {
    let q = key.trim().to_lowercase();
    all().iter().find(|e| e.key == q)
}

/// Resolve a search result in its original source, even if another source
/// defines the same key.
pub fn get_in_source(key: &str, source: &str) -> Option<&'static KBEntry> {
    let q = key.trim().to_lowercase();
    all().iter().find(|e| e.source == source && e.key == q)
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
                a.split_whitespace().all(|word| tokens.contains(word))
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

    #[test]
    fn reference_for_grounds_domain_terms() {
        // An explicit domain term pulls its curated entry (grounds the LLM).
        let r = reference_for("расскажи про Exasol и его архитектуру", 3, 2000);
        assert!(r.is_some(), "an Exasol mention should match its KB entry");
        if let Some(text) = r {
            let lower = text.to_lowercase();
            assert!(lower.contains("exasol"));
            assert!(lower.contains("mpp") || lower.contains("columnar"));
        }
        // A generic question naming no KB key injects nothing (no noise).
        assert!(reference_for("zzqq xkcdq vmwpq blortz", 3, 2000).is_none());
    }

    #[test]
    fn reference_for_matches_aliases() {
        // Curated mis-spelling / STT variant "starrox" pulls the StarRocks entry.
        let r = reference_for("что такое starrox", 3, 4000);
        assert!(r.is_some(), "alias 'starrox' should match StarRocks");
        if let Some(t) = r {
            assert!(t.to_lowercase().contains("starrocks"));
        }
        // Cyrillic transliteration of Exasol.
        let e = reference_for("расскажи про экзасол", 3, 4000);
        assert!(e.is_some(), "alias 'экзасол' should match Exasol");
        if let Some(t) = e {
            assert!(t.to_lowercase().contains("exasol"));
        }
        // Aliases for load-average and etcd-cli grounding.
        let la1 = reference_for("проверь load average на сервере", 3, 4000);
        assert!(
            la1.is_some(),
            "alias 'load average' should match load-average"
        );
        let la2 = reference_for("высокий лоуд-эвередж в системе", 3, 4000);
        assert!(
            la2.is_some(),
            "alias 'лоуд-эвередж' should match load-average"
        );
        let la3 = reference_for("покажи loadavg", 3, 4000);
        assert!(la3.is_some(), "alias 'loadavg' should match load-average");

        let etcd_ref = reference_for("как сделать snapshot в etcd", 3, 4000);
        assert!(
            etcd_ref.is_some(),
            "alias 'etcd' should match etcd/etcd-cli"
        );
        if let Some(t) = etcd_ref {
            let lower = t.to_lowercase();
            assert!(lower.contains("etcdctl snapshot save"));
            assert!(lower.contains("`etcdutl snapshot save` does not exist"));
            assert!(lower.contains("etcdutl snapshot restore"));
            assert!(lower.contains("use `etcdutl`, not `etcdctl`"));
        }
    }

    /// First call populates cache; check we got a non-trivial number of
    /// entries from each source. Floors guard against accidental file
    /// truncation in PR review.
    #[test]
    fn all_loads_three_sources_with_floors() {
        let entries = all();
        let total = entries.len();
        let glossary = entries.iter().filter(|e| e.source == "glossary").count();
        let commands = entries.iter().filter(|e| e.source == "commands").count();
        let patterns = entries.iter().filter(|e| e.source == "patterns").count();
        assert!(
            total >= 1500,
            "KB total {total} below floor 1500 — was a file truncated?"
        );
        assert!(glossary >= 1000, "glossary {glossary} below floor 1000");
        assert!(commands >= 100, "commands {commands} below floor 100");
        assert!(patterns >= 100, "patterns {patterns} below floor 100");
    }

    #[test]
    fn parse_extracts_aliases_without_changing_display_or_search_text() {
        let rows = parse(
            "# Intro\n## Term — heading\nBody\n  ALiAses: ТЕСТ, two words, , x\nПример: строка\n",
            "glossary",
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].aliases, ["тест", "two words"]);
        assert_eq!(rows[0].body, "Body\nПример: строка");
        assert_eq!(rows[0].body_lower, "body\nпример: строка");
    }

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

    /// Search end-to-end: exact-key match returns the entry first.
    #[test]
    fn search_exact_key_wins() {
        let results = search("kubernetes", 5);
        assert!(!results.is_empty(), "no results for 'kubernetes'");
        assert_eq!(
            results[0].key, "kubernetes",
            "exact-match should rank first"
        );
    }

    #[test]
    fn search_prefix_beats_heading_and_body_substrings() {
        // "autovacuum" occurs earlier in the glossary and "journalctl"
        // contains "--vacuum-size" in the body. No exact "vacu" key exists.
        let rows = search("vacu", 20);
        let keys: Vec<_> = rows.iter().map(|e| e.key.as_str()).collect();
        assert_eq!(keys.first(), Some(&"vacuum"));
        assert!(keys.contains(&"autovacuum"));
        assert!(keys.contains(&"journalctl"));
    }

    /// `get()` returns the entry for known key, None for unknown.
    #[test]
    fn get_known_unknown() {
        assert!(get("kubernetes").is_some());
        assert!(get("KUBERNETES").is_some(), "should be case-insensitive");
        assert!(get("definitely-not-a-real-tech-term-2026").is_none());
    }

    /// Empty / whitespace query returns empty (don't dump the whole KB).
    #[test]
    fn search_empty_query_returns_empty() {
        assert!(search("", 10).is_empty());
        assert!(search("   ", 10).is_empty());
        assert!(search("\n\t", 10).is_empty());
    }

    /// Limit is respected (or all results if fewer than limit).
    #[test]
    fn search_respects_limit() {
        let results = search("a", 3); // 'a' will appear in many entries
        assert!(results.len() <= 3);
    }

    /// Lowercase mirrors of heading/body are populated and actually used —
    /// search should return the same hits whether the query is upper or
    /// lowercase, and not double-allocate per call.
    #[test]
    fn heading_lower_and_body_lower_populated_at_parse() {
        for e in all().iter().take(50) {
            assert_eq!(
                e.heading_lower,
                e.heading.to_lowercase(),
                "heading_lower out of sync for {}",
                e.key
            );
            assert_eq!(
                e.body_lower,
                e.body.to_lowercase(),
                "body_lower out of sync for {}",
                e.key
            );
        }
    }

    #[test]
    fn search_truncates_oversized_query() {
        let body = get("kubernetes").map_or("", |entry| entry.body.as_str());
        let query = |len| {
            let mut text: String = body.chars().take(len).collect();
            assert_eq!(text.chars().count(), len);
            text.push_str(&"x".repeat(50_000));
            text
        };
        // The first extra character must be ignored only after character 200.
        let rows = search(&query(200), 5);
        assert_eq!(rows.first().map(|e| e.key.as_str()), Some("kubernetes"));
        assert!(search(&query(199), 5).is_empty());
    }

    #[test]
    fn each_search_key_is_unique_within_its_source() {
        let mut seen = std::collections::HashSet::new();
        for entry in all() {
            assert!(
                seen.insert((entry.source, &entry.key)),
                "duplicate key {} in {}",
                entry.key,
                entry.source
            );
        }
        assert_eq!(get("helm").map(|e| e.source), Some("glossary"));
        assert_eq!(
            get_in_source("HELM", "commands").map(|e| e.source),
            Some("commands")
        );
        assert!(get_in_source("helm", "patterns").is_none());
    }
}
