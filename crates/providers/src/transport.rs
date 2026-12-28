//! The crate's one IO boundary (Global Constraint 8): `ureq` is named in THIS FILE AND NOWHERE
//! ELSE. Replacing the HTTP client is a one-file change, and the fixture implementations in
//! Tasks 4–6 depend on nothing but the `Transport` trait below.

use crate::classify::{WireError, classify, retry_after_ms};
use crate::{ProviderError, TransportConfig};
use hephaestus_events::ErrorClass;
use std::time::Duration;

mod interruptible;

// Only literal loopback destinations. Never resolve an arbitrary profile origin.
fn ollama_host(origin: &str) -> Option<&'static str> {
    match origin.trim_end_matches('/') {
        "http://127.0.0.1:11434" | "http://localhost:11434" => Some("http://127.0.0.1:11434"),
        "http://[::1]:11434" => Some("http://[::1]:11434"),
        _ => None,
    }
}

/// User-triggered, single-load warm start. A fresh load returns the expiry
/// reported by Ollama. A release requires that exact, still-current lease.
/// No prompts, credentials, downloads, redirects, proxies or background renewals.
pub fn warm_local_ollama(
    origin: &str,
    model: &str,
    release: Option<&str>,
    budget: Option<u64>,
) -> Result<(bool, Option<String>), &'static str> {
    let unload = release.is_some();
    let host = ollama_host(origin).ok_or("Warm start requires local Ollama on port 11434.")?;
    if model.is_empty() || model.ends_with(":cloud") || model.ends_with("-cloud") {
        return Err("Choose an installed local model.");
    }
    let config = ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        // Qwen took 17.7 s to load in the desktop trial. A cold disk and
        // concurrent inference can extend this, but a hung load must end.
        .timeout_global(Some(Duration::from_secs(90)))
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let get = |api: &str| -> Result<serde_json::Value, &'static str> {
        let failed = "Could not confirm the local Ollama model list.";
        let mut response = agent
            .get(format!("{host}/api/{api}"))
            .call()
            .map_err(|_| failed)?;
        if !response.status().is_success() {
            return Err(failed);
        }
        let body = response
            .body_mut()
            .with_config()
            .limit(1024 * 1024)
            .read_to_string()
            .map_err(|_| failed)?;
        serde_json::from_str(&body).map_err(|_| failed)
    };
    let status = get("ps")?;
    let resident = matching_model(&status, model).ok_or("Invalid model residency response.")?;
    if !unload && resident.is_some() {
        return Ok((true, None));
    }
    if let Some(lease) = release {
        let Some(current) = resident else {
            return Ok((false, None));
        };
        if current["expires_at"].as_str() != Some(lease) {
            return Err("The model was used again. Leaving it loaded for Ollama to manage.");
        }
    } else {
        if status["models"].as_array().is_none_or(|m| !m.is_empty()) {
            return Err("Another model is loaded. Release it in Ollama before warming this one.");
        }
        if let Some(limit) = budget {
            check_budget(&get("tags")?, model, limit)?;
        }
    }
    let post = |api: &str, body: serde_json::Value| -> Result<serde_json::Value, &'static str> {
        let failed = "Ollama could not complete the request. Check that the model is installed.";
        let mut response = agent
            .post(format!("{host}/api/{api}"))
            .header("Content-Type", "application/json")
            .send(body.to_string().as_bytes())
            .map_err(|_| failed)?;
        if !response.status().is_success() {
            return Err(failed);
        }
        let body = response
            .body_mut()
            .with_config()
            .limit(4 * 1024 * 1024)
            .read_to_string()
            .map_err(|_| failed)?;
        serde_json::from_str(&body).map_err(|_| failed)
    };
    let info = post("show", serde_json::json!({"model":model}))?;
    if !info["remote_model"].is_null()
        || !info["remote_host"].is_null()
        || !info["details"].is_object()
    {
        return Err("Only installed local models can be warmed.");
    }
    let seconds = if unload { 0 } else { 300 };
    let result = post(
        "generate",
        serde_json::json!({"model":model, "stream":false, "keep_alive":seconds}),
    )?;
    let state = get("ps")?;
    let confirmed = matching_model(&state, model).ok_or("Invalid model residency response.")?;
    if result["done"] != true || confirmed.is_some() == unload {
        return Err("Ollama did not confirm the requested model state.");
    }
    let lease = confirmed
        .and_then(|m| m["expires_at"].as_str())
        .map(str::to_owned);
    Ok((!unload, lease))
}

/// Best-effort UI telemetry. Never send credentials, follow redirects, consult
/// a proxy, or probe an arbitrary URL obtained from the model or a workspace.
pub fn local_ollama_loaded(origin: &str, model: &str) -> Option<bool> {
    let url = format!("{}/api/ps", ollama_host(origin)?);
    let config = ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        // The desktop cold-start review saw 18s of silence. A status sample
        // older than the UI's one-second tick is no longer useful.
        .timeout_global(Some(Duration::from_secs(1)))
        .build();
    let mut response = ureq::Agent::new_with_config(config).get(url).call().ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(256 * 1024)
        .read_to_string()
        .ok()?;
    loaded_from_ps(&body, model)
}

fn matching_model<'a>(
    value: &'a serde_json::Value,
    model: &str,
) -> Option<Option<&'a serde_json::Value>> {
    fn canonical(name: &str) -> &str {
        name.strip_suffix(":latest").unwrap_or(name)
    }
    for row in value.get("models")?.as_array()? {
        let name = row.get("model").or_else(|| row.get("name"))?.as_str()?;
        if canonical(name) == canonical(model) {
            return Some(Some(row));
        }
    }
    Some(None)
}

fn loaded_from_ps(body: &str, model: &str) -> Option<bool> {
    let value = serde_json::from_str(body).ok()?;
    Some(matching_model(&value, model)?.is_some())
}

fn check_budget(tags: &serde_json::Value, model: &str, limit: u64) -> Result<(), &'static str> {
    let bytes = matching_model(tags, model)
        .flatten()
        .and_then(|row| row["size"].as_u64())
        .filter(|n| *n > 0)
        .ok_or("Could not confirm the size of the installed model.")?;
    if bytes > limit {
        return Err("The installed weights exceed the desktop preload budget.");
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn residency_is_exact_and_an_unavailable_sample_is_unknown() {
    assert!(warm_local_ollama("http://localhost:11434.example.org", "qwen", None, None).is_err());
    assert!(warm_local_ollama("http://127.0.0.1:11434", "qwen:cloud", None, None).is_err());
    let tags = serde_json::json!({"models":[{"model":"qwen:latest","size":100}]});
    assert!(check_budget(&tags, "qwen", 100).is_ok());
    assert!(check_budget(&tags, "qwen", 99).is_err());
    assert!(check_budget(&tags, "qwen:35b", 1000).is_err());
    let body = r#"{"models":[{"name":"qwen:latest"},{"model":"qwen:35b"}]}"#;
    assert_eq!(loaded_from_ps(body, "qwen"), Some(true));
    assert_eq!(loaded_from_ps(body, "qwen:35b"), Some(true));
    assert_eq!(loaded_from_ps(body, "qwen:7b"), Some(false));
    assert_eq!(loaded_from_ps(r#"{"models":[]}"#, "qwen"), Some(false));
    assert_eq!(loaded_from_ps(r#"{"models":[{}]}"#, "qwen"), None);
    assert_eq!(loaded_from_ps("bad", "qwen"), None);
    assert_eq!(
        local_ollama_loaded("http://localhost:11434.example.com", "qwen"),
        None
    );
}

/// The crate's one IO boundary. Everything above it is pure.
pub trait Transport {
    /// Blocking implementations can also observe Stop between reads, including
    /// while waiting for the first token. Core checks between normalized events.
    fn set_interrupt(&mut self, _interrupt: crate::TurnInterrupt) {}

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

    /// GET a small JSON document — the model-listing endpoint (`{base_url}/v1/models`,
    /// provider-wiring spec §3.9) is the only caller. A non-2xx status is returned as
    /// `Err(ProviderError)` with the body read and classified, exactly as [`post_sse`]
    /// (`Transport::post_sse`) does.
    ///
    /// Default implementation refuses honestly: the streaming fixture transports
    /// (`tests/end_to_end.rs`) exist to script SSE bodies and never issue a GET, so they are
    /// not forced to carry a dead method — while any transport that IS asked to list models
    /// without overriding this reports itself rather than pretending an empty catalog.
    fn get_json(
        &self,
        url: &str,
        headers: &[(&str, String)],
        provider: &str,
    ) -> Result<String, ProviderError> {
        let _ = (url, headers);
        Err(ProviderError {
            class: ErrorClass::Transport,
            provider: provider.to_string(),
            message: "this Transport does not implement get_json".to_string(),
            status: None,
            retry_after_ms: None,
        })
    }

    /// POST a small JSON body and return the whole JSON answer — not a stream. Today's one
    /// caller is zero-config discovery asking Ollama's `POST /api/show` which reasoning-effort
    /// levels a model accepts. Errors are the same as [`get_json`](Transport::get_json)'s: a
    /// non-2xx status is `Err(ProviderError)` with the body read and classified.
    ///
    /// Default implementation refuses honestly, exactly as `get_json`'s does: the streaming
    /// fixture transports (`tests/end_to_end.rs`) and every fake `Transport` in `core` and
    /// `server` exist to script SSE bodies and never issue this POST, so none of them is forced
    /// to carry a dead method — while any transport that IS asked to POST JSON without
    /// overriding this reports itself rather than pretending the endpoint answered.
    fn post_json(
        &self,
        url: &str,
        headers: &[(&str, String)],
        body: &[u8],
        provider: &str,
    ) -> Result<String, ProviderError> {
        let _ = (url, headers, body);
        Err(ProviderError {
            class: ErrorClass::Transport,
            provider: provider.to_string(),
            message: "this Transport does not implement post_json".to_string(),
            status: None,
            retry_after_ms: None,
        })
    }
}

/// `ureq`-backed transport.
pub struct UreqTransport {
    agent: ureq::Agent,
    /// The per-request body deadline [`Transport::get_json`] applies (reusing
    /// `response_timeout_ms` — a listing body should arrive as fast as its headers did).
    /// The agent-level config deliberately has no recv-body timeout (see [`UreqTransport::new`]),
    /// so without this override a host that stalls AFTER sending headers would hang a
    /// zero-config discovery probe forever — before any terminal or abort path exists
    /// (provider-wiring spec §3.9: "a probe at startup must never hang the launch").
    recv_body_timeout: Duration,
}

impl UreqTransport {
    /// Builds the agent with, and only with:
    /// - `http_status_as_error(false)` — otherwise `ureq` 3 discards the error body, which is
    ///   the exact thing `classify` needs (spec §5.6);
    /// - `timeout_connect(config.connect_timeout_ms)`;
    /// - `timeout_recv_response(config.response_timeout_ms)` — headers only, in `ureq` 3.
    ///
    /// It sets NO agent-level `timeout_global` and NO `timeout_recv_body`: both are TOTAL
    /// durations in `ureq` 3, and a turn that legitimately streams for minutes is not a
    /// failure (spec §6). The idle-stall gap this leaves on the SSE path is recorded in spec
    /// §9.1. `get_json` — bounded JSON documents, never streams — instead applies
    /// [`UreqTransport::recv_body_timeout`] per request, so the streaming path keeps its
    /// unbounded body while a discovery probe cannot hang on a stalled one.
    pub fn new(config: TransportConfig) -> Self {
        let ureq_config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_millis(config.connect_timeout_ms)))
            .timeout_recv_response(Some(Duration::from_millis(config.response_timeout_ms)))
            .build();
        UreqTransport {
            agent: ureq::Agent::new_with_config(ureq_config),
            recv_body_timeout: Duration::from_millis(config.response_timeout_ms),
        }
    }
}

impl Transport for UreqTransport {
    fn set_interrupt(&mut self, interrupt: crate::TurnInterrupt) {
        self.agent = interruptible::agent(self.agent.config().clone(), interrupt);
    }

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

    fn get_json(
        &self,
        url: &str,
        headers: &[(&str, String)],
        provider: &str,
    ) -> Result<String, ProviderError> {
        // Per-request recv-body deadline: `timeout_recv_response` covers HEADERS ONLY in
        // `ureq` 3, so without this a host that stalls mid-body would hang the pre-terminal
        // discovery probe indefinitely (caught in review, 2026-08-21; provider-wiring §3.9).
        let mut request = self
            .agent
            .get(url)
            .config()
            .timeout_recv_body(Some(self.recv_body_timeout))
            .build();
        for (name, value) in headers {
            request = request.header(*name, value.as_str());
        }

        let response = request
            .call()
            .map_err(|err| transport_error(provider, &err))?;
        json_response_text(provider, response)
    }

    fn post_json(
        &self,
        url: &str,
        headers: &[(&str, String)],
        body: &[u8],
        provider: &str,
    ) -> Result<String, ProviderError> {
        // The same trap `get_json` documents: the agent's `timeout_recv_response` bounds HEADERS
        // ONLY, so the per-request `timeout_recv_body` is what stops a host that answers with
        // headers and then stalls from hanging this call (and with it the discovery probe that
        // makes it) forever. `post_json_bounds_a_stalled_body_read` pins it.
        let mut request = self
            .agent
            .post(url)
            .config()
            .timeout_recv_body(Some(self.recv_body_timeout))
            .build();
        for (name, value) in headers {
            request = request.header(*name, value.as_str());
        }

        let response = request
            .send(body)
            .map_err(|err| transport_error(provider, &err))?;
        json_response_text(provider, response)
    }
}

/// The tail `get_json` and `post_json` share: a whole (small) JSON body for a 2xx, a classified
/// `Err` otherwise. A listing or an `/api/show` answer is a bounded JSON document, not a
/// stream; the read below runs under the per-request `timeout_recv_body` the caller set, and
/// `ureq` itself caps `read_to_string` at 10 MiB. On a 2xx the read error PROPAGATES — a body
/// that timed out or died mid-read must be an `Err`, never a silently empty `Ok` (the
/// stalled-body tests pin this); on a non-2xx the body is best-effort context for the error
/// message, so there `unwrap_or_default` is honest.
fn json_response_text(
    provider: &str,
    response: ureq::http::Response<ureq::Body>,
) -> Result<String, ProviderError> {
    let status = response.status().as_u16();
    let (parts, mut ureq_body) = response.into_parts();
    let body_result = ureq_body.read_to_string();
    if (200..300).contains(&status) {
        return body_result.map_err(|err| transport_error(provider, &err));
    }
    let text = body_result.unwrap_or_default();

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

    /// Reads an HTTP/1.1 request off `stream`: the header block, then exactly `Content-Length`
    /// more bytes if the request carried a body. Mostly to drain the socket so the client's
    /// write doesn't block; returns the request body for the one test that looks at it.
    fn drain_request(stream: &mut TcpStream) -> Vec<u8> {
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
            let mut request_body = buf[header_end + 4..].to_vec();
            let remaining = content_length.saturating_sub(request_body.len());
            if remaining > 0 {
                let mut rest = vec![0u8; remaining];
                stream.read_exact(&mut rest).expect("read request body");
                request_body.extend_from_slice(&rest);
            }
            return request_body;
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
    fn stop_closes_silent_socket_before_headers_and_during_sse() {
        for headers in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let mut transport = test_transport();
            let interrupt = crate::TurnInterrupt::default();
            transport.set_interrupt(interrupt.clone());
            let peer = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                drain_request(&mut stream);
                if headers {
                    stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n").unwrap();
                    write_chunk(&mut stream, b"data: partial\n\n");
                }
                // Leave enough silence to cross multiple read slices. An actual
                // timeout or a detached reader would close too early or too late.
                std::thread::sleep(Duration::from_millis(160));
                let stop = Instant::now();
                interrupt.request();
                stream
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                assert_eq!(stream.read(&mut [0]).expect("cancelled socket closed"), 0);
                assert!(stop.elapsed() < Duration::from_secs(1));
            });
            let result =
                transport.post_sse(&format!("http://{addr}/v1/messages"), &[], b"{}", "test");
            if headers {
                let mut sse = SseReader::new(result.expect("headers"));
                assert_eq!(sse.next().unwrap().unwrap().data, "partial");
                assert!(sse.next().unwrap().is_err());
            } else {
                assert!(result.is_err());
            }
            peer.join().unwrap();
        }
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

        let mut transport = test_transport();
        transport.set_interrupt(crate::TurnInterrupt::default());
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

    /// `get_json`'s happy path over a real socket: a 200 with a JSON body comes back as the
    /// body text, whole (no streaming semantics — a listing is a bounded document).
    #[test]
    fn loopback_get_json_returns_body() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let body = br#"{"object":"list","data":[]}"#;

        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            drain_request(&mut stream);
            let response = format!(
                "HTTP/1.1 200 OK\r\n\
                 content-type: application/json\r\n\
                 content-length: {}\r\n\
                 \r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
            stream.write_all(body).unwrap();
            stream.flush().unwrap();
        });

        let transport = test_transport();
        let url = format!("http://{addr}/v1/models");
        let text = transport.get_json(&url, &[], "test").expect("200 response");
        assert_eq!(text.as_bytes(), body);

        handle.join().expect("handler thread");
    }

    /// `get_json`'s error path mirrors `post_sse`'s: a non-2xx is `Err` with the status and
    /// the body-derived classification, never an `Ok` carrying an error document.
    #[test]
    fn loopback_get_json_401_is_err_with_status() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();

        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            drain_request(&mut stream);
            let body =
                br#"{"type":"error","error":{"type":"authentication_error","message":"bad key"}}"#;
            let response = format!(
                "HTTP/1.1 401 Unauthorized\r\n\
                 content-type: application/json\r\n\
                 content-length: {}\r\n\
                 \r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
            stream.write_all(body).unwrap();
            stream.flush().unwrap();
        });

        let transport = test_transport();
        let url = format!("http://{addr}/v1/models");
        let err = match transport.get_json(&url, &[], "test") {
            Ok(_) => panic!("401 must be Err"),
            Err(err) => err,
        };
        assert_eq!(err.status, Some(401));
        assert_eq!(err.message, "bad key");

        handle.join().expect("handler thread");
    }

    /// The review-caught regression (2026-08-21; provider-wiring §3.9): `timeout_recv_response`
    /// bounds HEADERS ONLY in `ureq` 3, so a host that sends headers promptly and then stalls
    /// mid-body would hang `get_json` — and with it every pre-terminal zero-config discovery
    /// probe — forever. The per-request `timeout_recv_body` in `get_json` is the fix; this test
    /// pins it: a fixture server that promises 64 body bytes, sends 5, and then holds the
    /// socket open must produce an `Err` well before the 10s assertion bound (the transport's
    /// 2s budget + margin), not a hang.
    #[test]
    fn get_json_bounds_a_stalled_body_read() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();

        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            drain_request(&mut stream);
            // Headers arrive instantly and promise more body than will ever come.
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\n\
                      content-type: application/json\r\n\
                      content-length: 64\r\n\
                      \r\n\
                      {\"da",
                )
                .unwrap();
            stream.flush().unwrap();
            // Hold the socket open past the client's recv-body budget, then drop it.
            std::thread::sleep(Duration::from_secs(4));
        });

        let transport = test_transport(); // 2s response budget = 2s recv-body budget
        let url = format!("http://{addr}/v1/models");
        let started = Instant::now();
        let result = transport.get_json(&url, &[], "test");
        let elapsed = started.elapsed();

        assert!(result.is_err(), "a stalled body must be an Err, not a hang");
        assert!(
            elapsed < Duration::from_secs(10),
            "the recv-body deadline must bound the stall (took {elapsed:?})"
        );

        handle.join().expect("handler thread");
    }

    /// `post_json` over a real socket: the request body reaches the server, and a 200 with a
    /// JSON body comes back as the body text, whole. The server answers with the request body it
    /// received, so a `Ok(text)` equal to what was sent proves both directions at once.
    #[test]
    fn loopback_post_json_sends_the_body_and_returns_the_answer() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();

        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let request_body = drain_request(&mut stream);
            let response = format!(
                "HTTP/1.1 200 OK\r\n\
                 content-type: application/json\r\n\
                 content-length: {}\r\n\
                 \r\n",
                request_body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
            stream.write_all(&request_body).unwrap();
            stream.flush().unwrap();
        });

        let transport = test_transport();
        let url = format!("http://{addr}/api/show");
        let sent = br#"{"model":"qwen3.8:27b-mlx"}"#;
        let headers = [("content-type", "application/json".to_string())];
        let text = transport
            .post_json(&url, &headers, sent, "test")
            .expect("200 response");
        assert_eq!(text.as_bytes(), sent);

        handle.join().expect("handler thread");
    }

    /// `post_json` has the trap `get_json`'s doc comment names: `timeout_recv_response` bounds
    /// HEADERS ONLY in `ureq` 3, so a host that sends headers promptly and then stalls mid-body
    /// would hang the call forever. The per-request `timeout_recv_body` is the fix; this pins it
    /// for the POST twin exactly as `get_json_bounds_a_stalled_body_read` does for the GET.
    #[test]
    fn post_json_bounds_a_stalled_body_read() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();

        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            drain_request(&mut stream);
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\n\
                      content-type: application/json\r\n\
                      content-length: 64\r\n\
                      \r\n\
                      {\"da",
                )
                .unwrap();
            stream.flush().unwrap();
            std::thread::sleep(Duration::from_secs(4));
        });

        let transport = test_transport(); // 2s response budget = 2s recv-body budget
        let url = format!("http://{addr}/api/show");
        let started = Instant::now();
        let result = transport.post_json(&url, &[], b"{}", "test");
        let elapsed = started.elapsed();

        assert!(result.is_err(), "a stalled body must be an Err, not a hang");
        assert!(
            elapsed < Duration::from_secs(10),
            "the recv-body deadline must bound the stall (took {elapsed:?})"
        );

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
