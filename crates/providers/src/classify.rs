//! Status → `ErrorClass` classification (spec §5.6). Pure; the only external dependency besides
//! `events` is `serde_json`, used to best-effort parse a provider's error body.

use hephaestus_events::ErrorClass;

/// A provider's typed error code, extracted from the response body when it has one.
/// Anthropic: `{"type":"error","error":{"type":"rate_limit_error","message":…}}`.
/// OpenAI:    `{"error":{"message":…,"type":…,"code":…}}`.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct WireError {
    /// The provider's `error.type` field.
    pub kind: Option<String>,
    /// The provider's `error.code` field (OpenAI only).
    pub code: Option<String>,
    /// The provider's `error.message` field.
    pub message: Option<String>,
}

impl WireError {
    /// Best-effort extraction. Never fails: a body that is not JSON, or JSON in an unknown
    /// shape, yields `WireError::default()` and classification falls back to the status.
    pub fn parse(body: &str) -> WireError {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
            return WireError::default();
        };
        let Some(error) = value.get("error") else {
            return WireError::default();
        };
        let field = |name: &str| {
            error
                .get(name)
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        };
        WireError {
            kind: field("type"),
            code: field("code"),
            message: field("message"),
        }
    }
}

/// The typed codes (in either `kind` or `code`) that mean the request would have exceeded the
/// model's context window, regardless of which field the provider put them in.
const CONTEXT_OVERFLOW_TYPED_CODES: [&str; 2] = ["context_length_exceeded", "request_too_large"];

/// Spec §5.6, in one function. The EXACT typed code is preferred over the status, because
/// Anthropic returns 400 for both a malformed request and a context overflow and those want
/// opposite recoveries (`Abort` vs `Compress`) — that preference is unconditional, checked
/// before any status-based row.
///
/// The message-SUBSTRING match is a different thing and is ordered last, deliberately: spec
/// §5.6 calls it "the *last* resort" and its table scopes it to one status ("400 with 'prompt
/// is too long' ..."). Every status-code row gets its turn first, so a 500 or 429 whose body
/// happens to *mention* context length — a server explaining a different problem, or a proxy
/// echoing an unrelated upstream message — classifies by its actual status, not by an
/// incidental word match; only a 400 that no typed code or status row already explained falls
/// through to the substring heuristic.
pub fn classify(status: Option<u16>, wire: &WireError) -> ErrorClass {
    let is_context_overflow_code = |field: &Option<String>| {
        field
            .as_deref()
            .is_some_and(|s| CONTEXT_OVERFLOW_TYPED_CODES.contains(&s))
    };

    if is_context_overflow_code(&wire.kind) || is_context_overflow_code(&wire.code) {
        return ErrorClass::ContextOverflow;
    }

    let kind = wire.kind.as_deref();

    if matches!(
        kind,
        Some("authentication_error") | Some("permission_error")
    ) || matches!(status, Some(401) | Some(403))
    {
        return ErrorClass::Auth;
    }

    if kind == Some("rate_limit_error") || status == Some(429) {
        return ErrorClass::RateLimit;
    }

    if matches!(kind, Some("overloaded_error") | Some("api_error"))
        || matches!(
            status,
            Some(500) | Some(502) | Some(503) | Some(504) | Some(529)
        )
    {
        return ErrorClass::Overloaded;
    }

    if status == Some(408) {
        return ErrorClass::Timeout;
    }

    // Last resort (spec §5.6), scoped to the one status the table names: a typed code or a
    // more specific status row would already have returned above, so reaching here with
    // `status == Some(400)` means the only signal left is the message text itself.
    if status == Some(400)
        && wire
            .message
            .as_deref()
            .is_some_and(message_suggests_context_overflow)
    {
        return ErrorClass::ContextOverflow;
    }

    if matches!(
        kind,
        Some("invalid_request_error") | Some("not_found_error")
    ) || matches!(status, Some(400) | Some(404) | Some(422))
    {
        return ErrorClass::InvalidRequest;
    }

    ErrorClass::Internal
}

/// The last resort, called only from `classify`, with its patterns listed in one place.
fn message_suggests_context_overflow(message: &str) -> bool {
    const PATTERNS: [&str; 5] = [
        "prompt is too long",
        "context length",
        "context_length_exceeded",
        "maximum context",
        "too many tokens",
    ];
    let lower = message.to_lowercase();
    PATTERNS.iter().any(|pattern| lower.contains(pattern))
}

/// `retry-after` (seconds, possibly fractional) or `retry-after-ms`, converted to milliseconds.
/// Passed through untouched thereafter — events §4.1: data, not a tuned constant.
///
/// `retry-after-ms` takes precedence over `retry-after` **regardless of which header a server
/// listed first** — it is checked as its own pass over `headers`, not merely the first name
/// recognized in header order. And an unparseable value for either header (`retry-after` allows
/// an HTTP-date form per RFC 7231, which this function does not parse) is skipped rather than
/// aborting the whole scan: a server sending a date-form `retry-after` alongside a perfectly
/// good `retry-after-ms` must not lose the millisecond value to the date it never asked about.
pub fn retry_after_ms(headers: &[(String, String)]) -> Option<u64> {
    let millis = headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("retry-after-ms"))
        .find_map(|(_, value)| parse_non_negative_millis(value));
    if millis.is_some() {
        return millis;
    }
    headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("retry-after"))
        .find_map(|(_, value)| parse_non_negative_seconds_as_millis(value))
}

fn parse_non_negative_millis(value: &str) -> Option<u64> {
    let millis: f64 = value.trim().parse().ok()?;
    if !millis.is_finite() || millis < 0.0 {
        return None;
    }
    Some(millis.round() as u64)
}

fn parse_non_negative_seconds_as_millis(value: &str) -> Option<u64> {
    let seconds: f64 = value.trim().parse().ok()?;
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    Some((seconds * 1000.0).round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire_kind(kind: &str) -> WireError {
        WireError {
            kind: Some(kind.to_string()),
            ..WireError::default()
        }
    }

    fn wire_code(code: &str) -> WireError {
        WireError {
            code: Some(code.to_string()),
            ..WireError::default()
        }
    }

    #[test]
    fn classify_prefers_typed_code_over_status() {
        assert_eq!(
            classify(Some(400), &wire_kind("request_too_large")),
            ErrorClass::ContextOverflow
        );
        assert_eq!(
            classify(Some(400), &wire_kind("invalid_request_error")),
            ErrorClass::InvalidRequest
        );
    }

    #[test]
    fn classify_status_table() {
        let cases: Vec<(Option<u16>, WireError, ErrorClass)> = vec![
            (
                Some(400),
                wire_code("context_length_exceeded"),
                ErrorClass::ContextOverflow,
            ),
            (
                Some(400),
                wire_code("request_too_large"),
                ErrorClass::ContextOverflow,
            ),
            (
                None,
                wire_kind("context_length_exceeded"),
                ErrorClass::ContextOverflow,
            ),
            (Some(401), WireError::default(), ErrorClass::Auth),
            (Some(403), WireError::default(), ErrorClass::Auth),
            (None, wire_kind("authentication_error"), ErrorClass::Auth),
            (None, wire_kind("permission_error"), ErrorClass::Auth),
            (Some(429), WireError::default(), ErrorClass::RateLimit),
            (None, wire_kind("rate_limit_error"), ErrorClass::RateLimit),
            (Some(500), WireError::default(), ErrorClass::Overloaded),
            (Some(502), WireError::default(), ErrorClass::Overloaded),
            (Some(503), WireError::default(), ErrorClass::Overloaded),
            (Some(504), WireError::default(), ErrorClass::Overloaded),
            (Some(529), WireError::default(), ErrorClass::Overloaded),
            (None, wire_kind("overloaded_error"), ErrorClass::Overloaded),
            (None, wire_kind("api_error"), ErrorClass::Overloaded),
            (Some(408), WireError::default(), ErrorClass::Timeout),
            (Some(400), WireError::default(), ErrorClass::InvalidRequest),
            (Some(404), WireError::default(), ErrorClass::InvalidRequest),
            (Some(422), WireError::default(), ErrorClass::InvalidRequest),
            (
                None,
                wire_kind("invalid_request_error"),
                ErrorClass::InvalidRequest,
            ),
            (
                None,
                wire_kind("not_found_error"),
                ErrorClass::InvalidRequest,
            ),
            (Some(418), WireError::default(), ErrorClass::Internal),
            (None, WireError::default(), ErrorClass::Internal),
        ];

        for (status, wire, expected) in cases {
            assert_eq!(
                classify(status, &wire),
                expected,
                "status={status:?} wire={wire:?}"
            );
        }
    }

    #[test]
    fn classify_unknown_body_falls_back_to_status() {
        let wire = WireError::parse("<html>502 Bad Gateway</html>");
        assert_eq!(wire, WireError::default());
        assert_eq!(classify(Some(502), &wire), ErrorClass::Overloaded);
    }

    #[test]
    fn context_overflow_by_message() {
        let body = r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 210000 tokens > 200000 maximum"}}"#;
        let wire = WireError::parse(body);
        assert_eq!(classify(Some(400), &wire), ErrorClass::ContextOverflow);
    }

    /// M5: spec §5.6 says the message-substring match is the *last resort*, and its table
    /// scopes it to 400 ("400 with 'prompt is too long', ..."). A status-code row must win
    /// over an incidental substring match at any OTHER status — an overloaded 500 whose body
    /// happens to mention "context length" (a server explaining what *else* is wrong, or an
    /// upstream proxy echoing an unrelated error) must classify as `Overloaded`, not
    /// `ContextOverflow`.
    #[test]
    fn status_row_wins_over_message_substring_at_non_400_status() {
        let wire = WireError {
            message: Some(
                "upstream overloaded; context length limits are enforced elsewhere".to_string(),
            ),
            ..WireError::default()
        };
        assert_eq!(classify(Some(500), &wire), ErrorClass::Overloaded);
        assert_eq!(classify(Some(429), &wire), ErrorClass::RateLimit);
        assert_eq!(classify(Some(401), &wire), ErrorClass::Auth);
    }

    /// M5: the substring match is scoped to 400 specifically — a `None` status with a
    /// context-overflow-sounding message and no typed code falls through to `Internal`
    /// rather than guessing `ContextOverflow` from the message alone off a 400.
    #[test]
    fn message_substring_scoped_to_400_not_no_status() {
        let wire = WireError {
            message: Some("prompt is too long".to_string()),
            ..WireError::default()
        };
        assert_eq!(classify(None, &wire), ErrorClass::Internal);
    }

    #[test]
    fn retry_after_seconds_and_millis() {
        let headers = |name: &str, value: &str| vec![(name.to_string(), value.to_string())];

        assert_eq!(retry_after_ms(&headers("retry-after", "3")), Some(3000));
        assert_eq!(
            retry_after_ms(&headers("retry-after-ms", "1500")),
            Some(1500)
        );
        assert_eq!(retry_after_ms(&headers("retry-after", "0.5")), Some(500));
        assert_eq!(retry_after_ms(&[]), None);
        assert_eq!(retry_after_ms(&headers("retry-after", "garbage")), None);
    }

    /// T2.2 regression: `retry-after-ms` takes precedence over `retry-after` regardless of
    /// header order (the spec's stated precedence, not an accident of which header a server
    /// happened to list first).
    #[test]
    fn retry_after_ms_wins_over_retry_after_regardless_of_order() {
        let ms_first = vec![
            ("retry-after-ms".to_string(), "1500".to_string()),
            ("retry-after".to_string(), "3".to_string()),
        ];
        assert_eq!(retry_after_ms(&ms_first), Some(1500));

        let seconds_first = vec![
            ("retry-after".to_string(), "3".to_string()),
            ("retry-after-ms".to_string(), "1500".to_string()),
        ];
        assert_eq!(retry_after_ms(&seconds_first), Some(1500));
    }

    /// T2.2 regression: an unparseable `retry-after` (e.g. the HTTP-date form RFC 7231 also
    /// allows) must not abort the scan before `retry-after-ms` is even looked at. The old
    /// `.parse().ok()?` bailed the whole function on the first unparseable header it hit,
    /// regardless of header order, which meant a server sending both headers with `retry-after`
    /// as an HTTP-date silently lost `retry-after-ms` too.
    #[test]
    fn unparseable_retry_after_does_not_kill_retry_after_ms_scan() {
        let headers = vec![
            (
                "retry-after".to_string(),
                "Wed, 21 Oct 2026 07:28:00 GMT".to_string(),
            ),
            ("retry-after-ms".to_string(), "2500".to_string()),
        ];
        assert_eq!(retry_after_ms(&headers), Some(2500));
    }

    /// T2.2 regression: with no usable `retry-after-ms`, an unparseable `retry-after` (HTTP-date
    /// form) still yields `None` rather than propagating a parse error anywhere — this is a
    /// best-effort scan, never a hard failure.
    #[test]
    fn http_date_retry_after_alone_yields_none() {
        let headers = vec![(
            "retry-after".to_string(),
            "Wed, 21 Oct 2026 07:28:00 GMT".to_string(),
        )];
        assert_eq!(retry_after_ms(&headers), None);
    }
}
