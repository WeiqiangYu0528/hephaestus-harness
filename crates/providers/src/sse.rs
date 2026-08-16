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
        let mut has_content = false;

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
                // True EOF.
                self.done = true;
                if has_content {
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
                // Blank line: end of frame.
                if !has_content {
                    // An empty frame yields nothing, not an empty frame.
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

            has_content = true;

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

/// Yields at most `chunk` bytes per `read`, so a fixture (or an in-test transcript) can be
/// replayed across arbitrary chunk boundaries. Read-only; framing correctness must not depend
/// on how the underlying transport happens to deliver bytes. Promoted to `tests/support/` in
/// Task 4.
#[cfg(test)]
pub(crate) struct ChunkedReader<R: std::io::Read> {
    inner: R,
    chunk: usize,
}

#[cfg(test)]
impl<R: std::io::Read> ChunkedReader<R> {
    pub(crate) fn new(inner: R, chunk: usize) -> Self {
        ChunkedReader { inner, chunk }
    }
}

#[cfg(test)]
impl<R: std::io::Read> std::io::Read for ChunkedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let limit = self.chunk.min(buf.len());
        self.inner.read(&mut buf[..limit])
    }
}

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

    fn three_frame_transcript() -> Vec<u8> {
        b"event: message_start\ndata: {\"a\":1}\n\nevent: content_block_delta\ndata: {\"b\":2}\ndata: {\"c\":3}\n\nevent: message_stop\ndata: {}\n\n".to_vec()
    }

    #[test]
    fn chunk_boundaries_are_invisible() {
        let transcript = three_frame_transcript();
        let expected: Vec<Result<SseFrame, SseError>> =
            SseReader::new(BufReader::new(&transcript[..])).collect();
        assert_eq!(expected.len(), 3);

        for chunk in [1usize, 3, 7, 64] {
            let reader = ChunkedReader::new(&transcript[..], chunk);
            let got: Vec<Result<SseFrame, SseError>> =
                SseReader::new(BufReader::new(reader)).collect();
            assert_eq!(got, expected, "mismatch at chunk size {chunk}");
        }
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
