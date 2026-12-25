//! Small shared text helpers used by both the backend prompt builders
//! and the UI crates.

/// Flatten every run of whitespace (including `\n` / `\t`) in `s` to a
/// single space and trim both ends. Whitespace-only input yields `""`.
#[must_use]
pub fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}
