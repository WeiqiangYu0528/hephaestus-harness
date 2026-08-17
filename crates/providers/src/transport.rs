//! The crate's one IO boundary (Global Constraint 8): `ureq` is named in THIS FILE AND NOWHERE
//! ELSE. Replacing the HTTP client is a one-file change, and the fixture implementations in
//! Tasks 4–6 depend on nothing but the `Transport` trait below.

use crate::classify::{WireError, classify, retry_after_ms};
use crate::{ProviderError, TransportConfig};
use hephaestus_events::ErrorClass;
use std::time::Duration;

/// The crate's one IO boundary. Everything above it is pure.
pub trait Transport {
    /// POST a JSON body and return the response stream. A non-2xx status is returned as
    /// `Err(ProviderError)` with the body already read and classified — which is why the agent
    /// is built with `http_status_as_error(false)`.
    fn post_sse(
        &self,
        url: &str,
        headers: &[(&str, String)],
        body: &[u8],
        provider: &str,
    ) -> Result<Box<dyn std::io::BufRead + Send>, ProviderError>;
}

/// `ureq`-backed transport.
pub struct UreqTransport {
    agent: ureq::Agent,
}

impl UreqTransport {
    /// Builds the agent with, and only with:
    /// - `http_status_as_error(false)` — otherwise `ureq` 3 discards the error body, which is
    ///   the exact thing `classify` needs (spec §5.6);
    /// - `timeout_connect(config.connect_timeout_ms)`;
    /// - `timeout_recv_response(config.response_timeout_ms)`.
    ///
    /// It sets NO `timeout_global` and NO `timeout_recv_body`: both are TOTAL durations in
    /// `ureq` 3, and a turn that legitimately streams for minutes is not a failure (spec §6).
    /// The idle-stall gap this leaves is recorded in spec §9.1.
    pub fn new(config: TransportConfig) -> Self {
        let ureq_config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_millis(config.connect_timeout_ms)))
            .timeout_recv_response(Some(Duration::from_millis(config.response_timeout_ms)))
            .build();
        UreqTransport {
            agent: ureq::Agent::new_with_config(ureq_config),
        }
    }
}

impl Transport for UreqTransport {
    fn post_sse(
        &self,
        url: &str,
        headers: &[(&str, String)],
        body: &[u8],
        provider: &str,
    ) -> Result<Box<dyn std::io::BufRead + Send>, ProviderError> {
        let mut request = self.agent.post(url);
        for (name, value) in headers {
            request = request.header(*name, value.as_str());
        }

        let response = request
            .send(body)
            .map_err(|err| transport_error(provider, &err))?;

        let status = response.status().as_u16();
        if (200..300).contains(&status) {
            let reader = response.into_body().into_reader();
            return Ok(Box::new(std::io::BufReader::new(reader)));
        }

        let (parts, mut ureq_body) = response.into_parts();
        let response_headers: Vec<(String, String)> = parts
            .headers
            .iter()
            .filter_map(|(name, value)| {
                value
                    .to_str()
                    .ok()
                    .map(|v| (name.as_str().to_string(), v.to_string()))
            })
            .collect();
        let text = ureq_body.read_to_string().unwrap_or_default();
        let wire = WireError::parse(&text);
        let class = classify(Some(status), &wire);
        let message = wire
            .message
            .clone()
            .unwrap_or_else(|| format!("HTTP {status}"));

        Err(ProviderError {
            class,
            provider: provider.to_string(),
            message,
            status: Some(status),
            retry_after_ms: retry_after_ms(&response_headers),
        })
    }
}

/// Maps a failure that happened before a response was received (connect, TLS, DNS, a timeout on
/// the connect/response-header phases) to a `ProviderError` with no status — there is none.
fn transport_error(provider: &str, err: &ureq::Error) -> ProviderError {
    let class = match err {
        ureq::Error::Timeout(_) => ErrorClass::Timeout,
        _ => ErrorClass::Transport,
    };
    ProviderError {
        class,
        provider: provider.to_string(),
        message: err.to_string(),
        status: None,
        retry_after_ms: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sse::SseReader;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Instant;

    fn test_transport() -> UreqTransport {
        UreqTransport::new(TransportConfig {
            connect_timeout_ms: 2_000,
            response_timeout_ms: 2_000,
        })
    }

    /// Reads and discards an HTTP/1.1 request off `stream`: the header block, then exactly
    /// `Content-Length` more bytes if the request carried a body. Purely to drain the socket so
    /// the client's write doesn't block; the fixture server never inspects the request.
    fn drain_request(stream: &mut TcpStream) {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 512];
        loop {
            let n = stream.read(&mut chunk).expect("read request");
            assert!(n > 0, "connection closed before request completed");
            buf.extend_from_slice(&chunk[..n]);
            let Some(header_end) = find(&buf, b"\r\n\r\n") else {
                continue;
            };
            let header_text = String::from_utf8_lossy(&buf[..header_end]).to_string();
            let content_length: usize = header_text
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse().ok())
                        .flatten()
                })
                .unwrap_or(0);
            let already_read = buf.len() - (header_end + 4);
            let remaining = content_length.saturating_sub(already_read);
            if remaining > 0 {
                let mut discard = vec![0u8; remaining];
                stream.read_exact(&mut discard).expect("read request body");
            }
            return;
        }
    }

    fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|window| window == needle)
    }

    fn write_chunk(stream: &mut TcpStream, data: &[u8]) {
        write!(stream, "{:x}\r\n", data.len()).unwrap();
        stream.write_all(data).unwrap();
        stream.write_all(b"\r\n").unwrap();
        stream.flush().unwrap();
    }

    #[test]
    fn loopback_200_streams_body() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let gap = Duration::from_millis(120);

        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            drain_request(&mut stream);
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\n\
                      content-type: text/event-stream\r\n\
                      transfer-encoding: chunked\r\n\
                      \r\n",
                )
                .unwrap();
            stream.flush().unwrap();
            write_chunk(&mut stream, b"event: a\ndata: 1\n\n");
            std::thread::sleep(gap);
            write_chunk(&mut stream, b"event: b\ndata: 2\n\n");
            std::thread::sleep(gap);
            write_chunk(&mut stream, b"event: c\ndata: 3\n\n");
            write_chunk(&mut stream, b""); // terminating zero-length chunk
        });

        let transport = test_transport();
        let url = format!("http://{addr}/v1/messages");
        let headers = [("content-type", "application/json".to_string())];
        let reader = transport
            .post_sse(&url, &headers, b"{}", "test")
            .expect("200 response");

        let start = Instant::now();
        let mut sse = SseReader::new(reader);

        let first = sse.next().expect("frame 1").expect("frame 1 ok");
        let elapsed_first = start.elapsed();
        assert_eq!(first.data, "1");
        // The handler is still sleeping before it even writes frame 2 at this point in a
        // healthy (non-buffering) implementation: this is what proves the body is streamed,
        // not read to completion before `post_sse` returns.
        assert!(
            elapsed_first < gap,
            "first frame took {elapsed_first:?}, expected well under one gap ({gap:?}); \
             the body looks buffered rather than streamed"
        );

        let second = sse.next().expect("frame 2").expect("frame 2 ok");
        assert_eq!(second.data, "2");
        let third = sse.next().expect("frame 3").expect("frame 3 ok");
        assert_eq!(third.data, "3");
        assert_eq!(sse.next(), None);

        handle.join().expect("handler thread");
    }

    #[test]
    fn loopback_429_is_classified_with_retry_after() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();

        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            drain_request(&mut stream);
            let body =
                br#"{"type":"error","error":{"type":"rate_limit_error","message":"rate limited"}}"#;
            let response = format!(
                "HTTP/1.1 429 Too Many Requests\r\n\
                 content-type: application/json\r\n\
                 retry-after: 7\r\n\
                 content-length: {}\r\n\
                 \r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
            stream.write_all(body).unwrap();
            stream.flush().unwrap();
        });

        let transport = test_transport();
        let url = format!("http://{addr}/v1/messages");
        let headers = [("content-type", "application/json".to_string())];
        let err = match transport.post_sse(&url, &headers, b"{}", "test") {
            Ok(_) => panic!("429 must be Err"),
            Err(err) => err,
        };

        assert_eq!(err.class, ErrorClass::RateLimit);
        assert_eq!(err.status, Some(429));
        assert_eq!(err.retry_after_ms, Some(7_000));

        handle.join().expect("handler thread");
    }

    /// T2.5: the `Timeout` arm of `transport_error` was untested. A listener that accepts and
    /// drains the request but never writes a response byte, paired with a short
    /// `response_timeout_ms`, exercises `timeout_recv_response` deterministically — no
    /// load-dependent wall-clock race like the streaming test above needs.
    #[test]
    fn loopback_no_response_is_classified_as_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();

        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            drain_request(&mut stream);
            // Never write a response. Hold the connection open well past the client's
            // response timeout so the client, not this thread, is what gives up.
            std::thread::sleep(Duration::from_millis(300));
        });

        let transport = UreqTransport::new(TransportConfig {
            connect_timeout_ms: 2_000,
            response_timeout_ms: 50,
        });
        let url = format!("http://{addr}/v1/messages");
        let err = match transport.post_sse(&url, &[], b"{}", "test") {
            Ok(_) => panic!("a response that never arrives must time out"),
            Err(err) => err,
        };

        assert_eq!(err.class, ErrorClass::Timeout);
        assert_eq!(err.status, None);

        handle.join().expect("handler thread");
    }

    #[test]
    fn loopback_connection_refused_is_transport() {
        // Bind to get a free port, then drop the listener so nothing is listening on it.
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        drop(listener);

        let transport = test_transport();
        let url = format!("http://{addr}/v1/messages");
        let err = match transport.post_sse(&url, &[], b"{}", "test") {
            Ok(_) => panic!("refused connection must be Err"),
            Err(err) => err,
        };

        assert_eq!(err.class, ErrorClass::Transport);
        assert_eq!(err.status, None);
    }
}
