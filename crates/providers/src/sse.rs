//! Server-Sent-Events framing: dialect-agnostic, JSON-blind, blocking.
//!
//! Splits a byte stream into `SseFrame`s without knowing anything about the JSON carried in
//! `data:` lines. Getting this right once means the dialect normalizers (Tasks 4, 5) never
//! think about chunk boundaries.

use std::io::BufRead;

/// One SSE frame: the `event:` name and the concatenation of its `data:` lines.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SseFrame {
    /// The frame's `event:` name, or `None` when the frame carried none (the OpenAI dialect
    /// sends none).
    pub event: Option<String>,
    /// All `data:` lines of the frame, joined with `\n`.
    pub data: String,
}

/// A failure while framing an SSE byte stream.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SseError {
    /// EOF arrived mid-frame: a `data:` line with no terminating blank line. Never a silent end
    /// of stream — the dialect layers map this to `ErrorClass::Transport`.
    Truncated {
        /// The `data:` lines accumulated before EOF, joined with `\n`.
        partial: String,
    },
    /// The byte stream was not valid UTF-8, or the underlying reader failed.
    Io {
        /// A description of the failure.
        message: String,
    },
}

/// Splits an SSE byte stream into frames. Blocking, dialect-agnostic, JSON-blind.
pub struct SseReader<R: BufRead> {
    reader: R,
    /// Set once a terminal item (`Err`, or a clean end) has been yielded; every subsequent
    /// `next()` returns `None` without touching `reader` again.
    done: bool,
}

impl<R: BufRead> SseReader<R> {
    /// Wraps a reader. Reads no bytes until the first `next()` call.
    pub fn new(reader: R) -> Self {
        SseReader {
            reader,
            done: false,
        }
    }
}

impl<R: BufRead> Iterator for SseReader<R> {
    type Item = Result<SseFrame, SseError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }

        let mut event: Option<String> = None;
        let mut data_lines: Vec<String> = Vec::new();

        loop {
            let mut raw = Vec::new();
            let read = self.reader.read_until(b'\n', &mut raw);
            let n = match read {
                Ok(n) => n,
                Err(e) => {
                    self.done = true;
                    return Some(Err(SseError::Io {
                        message: e.to_string(),
                    }));
                }
            };

            if n == 0 {
                // True EOF. A frame counts as "in progress" only once it has accumulated a
                // `data:` line — fields-only content (`id:`, `retry:`, a bare `event:`) carries
                // nothing a downstream normalizer could lose, so ending there is a clean end,
                // not a truncation. Matches the `data_lines.is_empty()` gating below.
                self.done = true;
                if !data_lines.is_empty() {
                    return Some(Err(SseError::Truncated {
                        partial: data_lines.join("\n"),
                    }));
                }
                return None;
            }

            // Strip the line terminator (`\n`, and a preceding `\r` for CRLF), if present.
            if raw.last() == Some(&b'\n') {
                raw.pop();
                if raw.last() == Some(&b'\r') {
                    raw.pop();
                }
            }

            let line = match std::str::from_utf8(&raw) {
                Ok(s) => s,
                Err(e) => {
                    self.done = true;
                    return Some(Err(SseError::Io {
                        message: e.to_string(),
                    }));
                }
            };

            if line.is_empty() {
                // Blank line: end of frame. Only a frame that accumulated a `data:` line is
                // dispatched — the WHATWG SSE processing model's "dispatch the event" step:
                // a blank line with an empty data buffer dispatches nothing, but the event-type
                // buffer resets regardless, so a fields-only frame's `event:` (see below) never
                // leaks into the next dispatched frame.
                //
                // This is also the Task 4 review carry: a fields-only frame (`id:` only,
                // `retry:` only, or `event:` with no `data:`) used to fall through to `return
                // Some(Ok(SseFrame { data: "", .. }))` here, and the normalizer's ingest of `""`
                // failed JSON parsing and killed the stream. Unreachable on Anthropic's wire, but
                // OpenAI-compatible proxies emit exactly this shape as `id:`-bearing keepalives
                // and bare-`event:` heartbeats.
                if data_lines.is_empty() {
                    event = None;
                    continue;
                }
                return Some(Ok(SseFrame {
                    event,
                    data: data_lines.join("\n"),
                }));
            }

            if line.starts_with(':') {
                // Comment line: ignored.
                continue;
            }

            let (field, raw_value) = match line.find(':') {
                Some(idx) => (&line[..idx], &line[idx + 1..]),
                None => (line, ""),
            };
            // Exactly one leading space after the colon is stripped; further spaces are data.
            let value = raw_value.strip_prefix(' ').unwrap_or(raw_value);

            match field {
                "event" => event = Some(value.to_string()),
                "data" => data_lines.push(value.to_string()),
                // `id:` and `retry:` (and any other field this framer does not recognize) are
                // ignored: this layer is dialect-agnostic and only `event`/`data` carry meaning
                // for a provider stream.
                _ => {}
            }
        }
    }
}

// `ChunkedReader` lived here as test-only scaffolding through Task 1–3. Task 4 promotes it to
// `crates/providers/tests/support/mod.rs`, where every dialect's fixture-replay harness
// (`normalize_at_all_chunk_sizes`) now provides this module's chunk-boundary coverage
// transitively — every fixture test exercises `SseReader` at chunk sizes 1, 3, 7, 64, and
// whole-file. It is not duplicated here; the Task 1 unit test that once lived below it,
// `chunk_boundaries_are_invisible`, was deleted (not moved) — its coverage is now the fixture
// harness's, not a standalone test in this file.

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufReader;

    fn frames(bytes: &[u8]) -> Vec<Result<SseFrame, SseError>> {
        SseReader::new(BufReader::new(bytes)).collect()
    }

    #[test]
    fn frame_ends_at_blank_line() {
        let bytes = b"event: message_start\ndata: {\"a\":1}\n\n";
        let out = frames(bytes);
        assert_eq!(
            out,
            vec![Ok(SseFrame {
                event: Some("message_start".to_string()),
                data: "{\"a\":1}".to_string(),
            })]
        );
    }

    #[test]
    fn crlf_line_endings() {
        let lf = frames(b"event: message_start\ndata: {\"a\":1}\n\n");
        let crlf = frames(b"event: message_start\r\ndata: {\"a\":1}\r\n\r\n");
        assert_eq!(lf, crlf);
    }

    #[test]
    fn multiple_data_lines_join_with_newline() {
        let bytes = b"data: line one\ndata: line two\n\n";
        let out = frames(bytes);
        assert_eq!(
            out,
            vec![Ok(SseFrame {
                event: None,
                data: "line one\nline two".to_string()
            })]
        );
    }

    #[test]
    fn one_leading_space_stripped_further_kept() {
        let bytes = b"data:  x\n\n";
        let out = frames(bytes);
        assert_eq!(
            out,
            vec![Ok(SseFrame {
                event: None,
                data: " x".to_string()
            })]
        );
    }

    #[test]
    fn comments_and_id_and_retry_ignored() {
        let bytes = b": this is a comment\nid: 42\nretry: 3000\nevent: ping\ndata: {}\n\n";
        let out = frames(bytes);
        assert_eq!(
            out,
            vec![Ok(SseFrame {
                event: Some("ping".to_string()),
                data: "{}".to_string()
            })]
        );
    }

    #[test]
    fn frame_without_event_name() {
        let bytes = b"data: {\"delta\":true}\n\n";
        let out = frames(bytes);
        assert_eq!(
            out,
            vec![Ok(SseFrame {
                event: None,
                data: "{\"delta\":true}".to_string()
            })]
        );
    }

    #[test]
    fn empty_frame_yields_nothing() {
        let bytes = b"\ndata: real\n\n";
        let out = frames(bytes);
        assert_eq!(
            out,
            vec![Ok(SseFrame {
                event: None,
                data: "real".to_string()
            })]
        );
    }

    #[test]
    fn truncated_frame_is_error_then_none() {
        let bytes = b"event: message_start\ndata: {\"a\":1}\n";
        let mut reader = SseReader::new(BufReader::new(&bytes[..]));
        let first = reader.next();
        assert_eq!(
            first,
            Some(Err(SseError::Truncated {
                partial: "{\"a\":1}".to_string()
            }))
        );
        assert_eq!(reader.next(), None);
        assert_eq!(reader.next(), None);
    }

    #[test]
    fn fields_only_frame_is_ignored() {
        // Task 4 review carry: `id:`-only, `retry:`-only, and a bare `event:` with no `data:`
        // are all "fields-only" frames — no `data:` line, so nothing for a normalizer to lose.
        // OpenAI-compatible proxies emit exactly these as keepalives/heartbeats.
        assert_eq!(frames(b"id: 42\n\n"), vec![]);
        assert_eq!(frames(b"retry: 3000\n\n"), vec![]);
        assert_eq!(frames(b"event: ping\n\n"), vec![]);
    }

    #[test]
    fn fields_only_frame_does_not_leak_its_event_name_into_the_next_frame() {
        // The event-type buffer resets at every blank line (WHATWG's dispatch procedure), not
        // only at a dispatch — otherwise a skipped fields-only frame's `event:` would wrongly
        // attach to whatever real frame follows it.
        let out = frames(b"event: ping\n\ndata: real\n\n");
        assert_eq!(
            out,
            vec![Ok(SseFrame {
                event: None,
                data: "real".to_string()
            })]
        );
    }

    #[test]
    fn bare_id_at_eof_is_a_clean_end_not_truncated() {
        // Also part of the Task 4 review carry: an `id:`-only line right before EOF (no blank
        // line, no `data:`) used to read as `Truncated { partial: "" }`.
        let mut reader = SseReader::new(BufReader::new(&b"id: 42\n"[..]));
        assert_eq!(reader.next(), None);
    }

    /// A `Read` that yields `data` byte-for-byte, then fails every subsequent read — for
    /// exercising `SseError::Io`, whose other trigger (invalid UTF-8) doesn't need a custom
    /// type but a genuine IO failure does.
    struct FlakyReader {
        data: Vec<u8>,
        pos: usize,
    }

    impl std::io::Read for FlakyReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.pos >= self.data.len() {
                return Err(std::io::Error::other("simulated read failure"));
            }
            let n = buf.len().min(self.data.len() - self.pos);
            buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    /// T1.2: `SseError::Io`'s read-failure path (as opposed to the invalid-UTF-8 path, which
    /// shares the same variant) had no test. One complete frame reads cleanly; the connection
    /// then fails before the next frame's terminating blank line ever arrives. The `Io` error
    /// must be the terminal item, and the reader must fuse — every `next()` after it is `None`,
    /// never another attempt to read the now-failed stream.
    #[test]
    fn io_error_mid_stream_is_fused_after() {
        let flaky = FlakyReader {
            data: b"event: message_start\ndata: {\"a\":1}\n\n".to_vec(),
            pos: 0,
        };
        let mut reader = SseReader::new(BufReader::new(flaky));

        let first = reader.next();
        assert_eq!(
            first,
            Some(Ok(SseFrame {
                event: Some("message_start".to_string()),
                data: "{\"a\":1}".to_string(),
            }))
        );

        match reader.next() {
            Some(Err(SseError::Io { message })) => {
                assert!(!message.is_empty(), "message must describe the failure");
            }
            other => panic!("expected Some(Err(SseError::Io {{ .. }})), got {other:?}"),
        }

        assert_eq!(reader.next(), None, "must fuse after the Io error");
        assert_eq!(reader.next(), None, "must stay fused");
    }

    #[test]
    fn into_harness_error_carries_provider_source() {
        use crate::ProviderError;
        use hephaestus_events::{ErrorClass, ErrorSource, Recovery};

        let err = ProviderError {
            class: ErrorClass::RateLimit,
            provider: "anthropic".to_string(),
            message: "rate limited".to_string(),
            status: Some(429),
            retry_after_ms: Some(7000),
        };
        let harness = err.into_harness_error(Recovery::Retry);
        assert_eq!(
            harness.source,
            ErrorSource::Provider {
                name: "anthropic".to_string(),
                status: Some(429)
            }
        );
        assert_eq!(harness.recovery, Recovery::Retry);
        assert_eq!(harness.retry_after_ms, Some(7000));
        assert_eq!(harness.class, ErrorClass::RateLimit);
    }
}
