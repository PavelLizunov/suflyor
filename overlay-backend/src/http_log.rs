//! SECURITY (P0-1): safe HTTP-error logging for the shareable file log.
//!
//! AI/STT/Vision error paths used to log a 200–500-char snippet of the server
//! RESPONSE BODY at `warn!`. The FacadeLogger forwards that into
//! `overlay-host.log`, and "Собрать логи" exports it to `suflyor-log.txt` with
//! only path/host/IP redaction — NOT arbitrary body text. A server (esp. a local
//! bridge) that echoes the failed chat request, STT prompt/context, or transcript
//! in its error body could therefore place meeting content into the support file.
//!
//! The body NEVER carries information the file log needs that the status + size
//! don't. Log the operation, the status code, and the body BYTE LENGTH only.

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RateLimit {
    pub retry_after_secs: Option<u64>,
}

impl RateLimit {
    pub(crate) fn from_response(response: &reqwest::Response) -> Option<Self> {
        (response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS).then(|| Self {
            retry_after_secs: response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| parse_retry_after(value, std::time::SystemTime::now())),
        })
    }
}

fn parse_retry_after(value: &str, now: std::time::SystemTime) -> Option<u64> {
    let value = value.trim();
    if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
        return value.parse().ok();
    }
    let delay = httpdate::parse_http_date(value).ok()?.duration_since(now);
    Some(delay.map_or(0, |duration| {
        duration
            .as_secs()
            .saturating_add(u64::from(duration.subsec_nanos() > 0))
    }))
}

impl std::fmt::Display for RateLimit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "HTTP 429 Too Many Requests")?;
        if let Some(seconds) = self.retry_after_secs {
            write!(formatter, " (retry after {seconds} s)")?;
        }
        Ok(())
    }
}

impl std::error::Error for RateLimit {}

/// Build the one safe line to log for a failed HTTP request. Deliberately takes
/// only the body LENGTH, never the body text, so a body snippet cannot reach
/// the (shareable) file log.
pub(crate) fn http_error_line(op: &str, status: u16, body_len: usize) -> String {
    format!("{op} HTTP {status} ({body_len} bytes)")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_accepts_delay_and_http_date_but_not_arbitrary_text() {
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1);
        assert_eq!(parse_retry_after("90", now), Some(90));
        assert_eq!(
            parse_retry_after("Thu, 01 Jan 1970 00:00:03 GMT", now),
            Some(2)
        );
        assert_eq!(parse_retry_after("-1", now), None);
        assert_eq!(parse_retry_after("private information", now), None);
    }

    #[test]
    fn includes_op_status_and_length() {
        let line = http_error_line("AI complete", 503, 1234);
        assert!(line.contains("AI complete"));
        assert!(line.contains("503"));
        assert!(line.contains("1234"));
    }

    #[test]
    fn never_carries_body_text() {
        // The body that WOULD have been snippet-logged before the fix. The helper
        // only ever receives its length, so none of its content can appear.
        let body = "TRANSCRIPT_SENTINEL secret prompt http://192.168.55.66/v1 C:/Users/alice";
        let line = http_error_line("STT", 500, body.len());
        assert!(
            !line.contains("TRANSCRIPT_SENTINEL"),
            "body text leaked: {line}"
        );
        assert!(!line.contains("secret"));
        assert!(!line.contains("192.168.55.66"));
        assert!(!line.contains("alice"));
        assert!(line.contains(&body.len().to_string()));
    }
}
