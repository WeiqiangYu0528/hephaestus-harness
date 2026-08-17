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

/// Spec §5.6, in one function. The typed code is preferred over the status, because Anthropic
/// returns 400 for both a malformed request and a context overflow and those want opposite
/// recoveries (`Abort` vs `Compress`).
pub fn classify(status: Option<u16>, wire: &WireError) -> ErrorClass {
    let is_context_overflow_code = |field: &Option<String>| {
        field
            .as_deref()
            .is_some_and(|s| CONTEXT_OVERFLOW_TYPED_CODES.contains(&s))
    };

    if is_context_overflow_code(&wire.kind)
        || is_context_overflow_code(&wire.code)
        || wire
            .message
            .as_deref()
            .is_some_and(message_suggests_context_overflow)
    {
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
pub fn retry_after_ms(headers: &[(String, String)]) -> Option<u64> {
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("retry-after") {
            let seconds: f64 = value.trim().parse().ok()?;
            if !seconds.is_finite() || seconds < 0.0 {
                return None;
            }
            return Some((seconds * 1000.0).round() as u64);
        }
        if name.eq_ignore_ascii_case("retry-after-ms") {
            let millis: f64 = value.trim().parse().ok()?;
            if !millis.is_finite() || millis < 0.0 {
                return None;
            }
            return Some(millis.round() as u64);
        }
    }
    None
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
}
