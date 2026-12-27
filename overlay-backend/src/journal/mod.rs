//! Per-session JSONL journal — async non-blocking writer.

pub mod recovery;
pub mod retention;
pub mod time;
pub mod types;
pub mod writer;

#[cfg(test)]
mod tests;

pub use self::recovery::*;
pub use self::retention::*;
pub use self::time::*;
pub use self::types::*;
pub use self::writer::*;

/// Match interleaved turns without assuming that completion order equals
/// request order. Older journals only carry a purpose. If two such requests
/// overlap, keep their contents separate instead of guessing the pairs.
#[derive(Default)]
pub(crate) struct PendingAi<T> {
    entries: std::collections::BTreeMap<RequestKey, (usize, Option<T>)>,
}

type RequestKey = (Option<u64>, String);

impl<T> PendingAi<T> {
    pub(crate) fn request(&mut self, event: &serde_json::Value, value: T) {
        let Some(key) = request_key(event) else {
            return;
        };
        self.entries
            .entry(key)
            .and_modify(|(count, value)| {
                *count += 1;
                *value = None;
            })
            .or_insert((1, Some(value)));
    }

    pub(crate) fn response(&mut self, event: &serde_json::Value) -> Option<T> {
        let key = request_key(event)?;
        let (count, _) = self.entries.get_mut(&key)?;
        if *count > 1 {
            *count -= 1;
            return None;
        }
        self.entries.remove(&key)?.1
    }
}

fn request_key(event: &serde_json::Value) -> Option<RequestKey> {
    let purpose = event
        .get("purpose")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let id = match event.get("request_id") {
        Some(value) => Some(value.as_u64()?),
        None => None,
    };
    Some((id, purpose.to_owned()))
}
