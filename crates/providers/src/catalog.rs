//! Model listing: `GET {base_url}/v1/models` for both dialects (provider-wiring spec §3.9).
//!
//! Both wire dialects list models at the same path relative to the SAME `base_url` this
//! crate's providers already hold — the streaming endpoints are built as
//! `format!("{}/v1/chat/completions", base_url)` (`openai.rs`) and
//! `format!("{}/v1/messages", base_url)` (`anthropic.rs`), i.e. `base_url` excludes `/v1`, so
//! the listing is `{base_url}/v1/models` for both:
//! - OpenAI-compatible: documented at platform.openai.com/docs/api-reference/models/list
//!   (`Authorization: Bearer <key>`); Ollama serves the identical shape with NO auth
//!   (ollama.com/blog/openai-compatibility — live-verified on the development machine
//!   2026-08-21, see the fixture in this file's tests).
//! - Anthropic: `GET /v1/models` with the same `x-api-key` + `anthropic-version` header pair
//!   `anthropic.rs`'s streaming POST already sends.
//!
//! Both dialects respond with a `data` array of objects carrying an `id`; every other field
//! (`created`, `owned_by`, `display_name`, …) is ignored. Order is preserved as returned.
//!
//! Peer provenance for listing-at-startup as a mechanism: codex fetches a model catalog from
//! a remote `/models` endpoint with a 5-minute TTL (../reports/codex.md §4); pi ships a
//! generated model catalog instead (../reports/pi.md §8.6). This crate does the simplest
//! honest version — one live GET, no cache — and stays pure above the [`Transport`] seam.

use serde::Deserialize;

use crate::anthropic::ANTHROPIC_API_VERSION;
use crate::transport::Transport;

/// Which dialect's auth headers the listing GET carries. Deliberately its own tiny enum —
/// `core`'s `Dialect` config enum lives above this crate (`core::ingredients`) and this crate
/// cannot name it; `core` maps one onto the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogDialect {
    /// OpenAI-compatible listing: `Authorization: Bearer <key>`, sent only when a key exists
    /// (Ollama's endpoint needs none — verified live, module doc).
    Openai,
    /// Anthropic listing: `x-api-key` + `anthropic-version`, the streaming POST's own pair.
    Anthropic,
}

/// The `/v1/models` response envelope both dialects share: a `data` array of entries with an
/// `id`. Unknown fields are ignored (serde's default), which is the whole tolerance story —
/// this is a read-only probe, not a wire surface.
#[derive(Deserialize)]
struct ModelList {
    data: Vec<ModelEntry>,
}

/// One listed model. Only `id` matters; it doubles as the profile tag downstream.
#[derive(Deserialize)]
struct ModelEntry {
    id: String,
}

/// Lists the model ids `base_url` serves, in the order the endpoint returned them.
///
/// `api_key` semantics per dialect: for [`CatalogDialect::Openai`] the `Authorization` header
/// is sent only when `api_key` is non-empty (Ollama needs none); for
/// [`CatalogDialect::Anthropic`] the `x-api-key` header is always sent — an empty key is the
/// caller's mistake and the endpoint's 401 reports it honestly.
///
/// Errors are strings, not `ProviderError`: a listing failure is a discovery outcome to relay
/// (a warning line, provider-wiring spec §3.9), never input to the recovery ladder.
pub fn list_models(
    dialect: CatalogDialect,
    base_url: &str,
    api_key: &str,
    transport: &dyn Transport,
) -> Result<Vec<String>, String> {
    let url = format!("{base_url}/v1/models");
    let mut headers: Vec<(&str, String)> = Vec::new();
    let provider = match dialect {
        CatalogDialect::Openai => {
            if !api_key.is_empty() {
                headers.push(("authorization", format!("Bearer {api_key}")));
            }
            "openai"
        }
        CatalogDialect::Anthropic => {
            headers.push(("x-api-key", api_key.to_string()));
            headers.push(("anthropic-version", ANTHROPIC_API_VERSION.to_string()));
            "anthropic"
        }
    };

    let body = transport
        .get_json(&url, &headers, provider)
        .map_err(|err| format!("GET {url}: {}", err.message))?;
    let list: ModelList = serde_json::from_str(&body)
        .map_err(|err| format!("GET {url}: malformed model list: {err}"))?;
    Ok(list.data.into_iter().map(|entry| entry.id).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProviderError;
    use hephaestus_events::ErrorClass;
    use std::cell::RefCell;

    /// Ollama's ACTUAL response, captured live on the development machine 2026-08-21
    /// (`GET http://127.0.0.1:11434/v1/models`, no auth) — verbatim, not paraphrased.
    const OLLAMA_FIXTURE: &str = r#"{"object":"list","data":[{"id":"qwen3.8:27b-mlx","object":"model","created":1786765057,"owned_by":"library"}]}"#;

    /// The Anthropic listing shape (`data[].{id, display_name, created_at}` — the doc'd
    /// response of `GET https://api.anthropic.com/v1/models`).
    const ANTHROPIC_FIXTURE: &str = r#"{"data":[{"type":"model","id":"claude-opus-4-6","display_name":"Claude Opus 4.6","created_at":"2026-01-05T00:00:00Z"},{"type":"model","id":"claude-haiku-4-5","display_name":"Claude Haiku 4.5","created_at":"2025-10-01T00:00:00Z"}],"has_more":false,"first_id":"claude-opus-4-6","last_id":"claude-haiku-4-5"}"#;

    /// What one GET carried: the URL and the header list, as owned strings.
    type CapturedGet = (String, Vec<(String, String)>);

    /// A GET-only fake on the same seam the streaming fixtures use (`tests/end_to_end.rs`'s
    /// `FixtureTransport`): records what was requested, returns a canned body. `post_sse`
    /// panics — a listing must never POST.
    struct GetFixture {
        body: Result<String, ProviderError>,
        captured: RefCell<Option<CapturedGet>>,
    }

    impl GetFixture {
        fn ok(body: &str) -> Self {
            GetFixture {
                body: Ok(body.to_string()),
                captured: RefCell::new(None),
            }
        }

        fn refused() -> Self {
            GetFixture {
                body: Err(ProviderError {
                    class: ErrorClass::Transport,
                    provider: "test".to_string(),
                    message: "connection refused".to_string(),
                    status: None,
                    retry_after_ms: None,
                }),
                captured: RefCell::new(None),
            }
        }

        fn captured(&self) -> CapturedGet {
            self.captured.borrow().clone().expect("a GET was issued")
        }
    }

    impl Transport for GetFixture {
        fn post_sse(
            &self,
            _url: &str,
            _headers: &[(&str, String)],
            _body: &[u8],
            _provider: &str,
        ) -> Result<Box<dyn std::io::BufRead + Send>, ProviderError> {
            panic!("list_models must never POST");
        }

        fn get_json(
            &self,
            url: &str,
            headers: &[(&str, String)],
            _provider: &str,
        ) -> Result<String, ProviderError> {
            *self.captured.borrow_mut() = Some((
                url.to_string(),
                headers
                    .iter()
                    .map(|(name, value)| (name.to_string(), value.clone()))
                    .collect(),
            ));
            self.body.clone()
        }
    }

    /// The live-captured Ollama body parses to its one id; the URL is `{base}/v1/models`; an
    /// EMPTY key sends NO `authorization` header (Ollama needs none — verified live).
    #[test]
    fn openai_listing_parses_the_live_ollama_fixture() {
        let transport = GetFixture::ok(OLLAMA_FIXTURE);
        let models = list_models(
            CatalogDialect::Openai,
            "http://127.0.0.1:11434",
            "",
            &transport,
        )
        .unwrap();
        assert_eq!(models, vec!["qwen3.8:27b-mlx".to_string()]);

        let (url, headers) = transport.captured();
        assert_eq!(url, "http://127.0.0.1:11434/v1/models");
        assert!(
            headers.is_empty(),
            "no auth header for an empty key: {headers:?}"
        );
    }

    /// A non-empty key rides as `Authorization: Bearer <key>` (OpenAI's documented listing
    /// auth, platform.openai.com/docs/api-reference/models/list).
    #[test]
    fn openai_listing_sends_bearer_when_key_present() {
        let transport = GetFixture::ok(OLLAMA_FIXTURE);
        list_models(
            CatalogDialect::Openai,
            "https://api.openai.com",
            "sk-test",
            &transport,
        )
        .unwrap();

        let (url, headers) = transport.captured();
        assert_eq!(url, "https://api.openai.com/v1/models");
        assert_eq!(
            headers,
            vec![("authorization".to_string(), "Bearer sk-test".to_string())]
        );
    }

    /// The Anthropic listing sends the SAME header pair the streaming POST does (`x-api-key`
    /// + `anthropic-version`) and parses `data[].id` in returned order.
    #[test]
    fn anthropic_listing_sends_dialect_headers_and_parses_ids() {
        let transport = GetFixture::ok(ANTHROPIC_FIXTURE);
        let models = list_models(
            CatalogDialect::Anthropic,
            "https://api.anthropic.com",
            "sk-ant-test",
            &transport,
        )
        .unwrap();
        assert_eq!(
            models,
            vec![
                "claude-opus-4-6".to_string(),
                "claude-haiku-4-5".to_string()
            ]
        );

        let (url, headers) = transport.captured();
        assert_eq!(url, "https://api.anthropic.com/v1/models");
        assert_eq!(
            headers,
            vec![
                ("x-api-key".to_string(), "sk-ant-test".to_string()),
                (
                    "anthropic-version".to_string(),
                    ANTHROPIC_API_VERSION.to_string()
                ),
            ]
        );
    }

    /// A body that is not the listing envelope is `Err`, not an empty catalog — silence here
    /// would make a broken endpoint look like a modelless one.
    #[test]
    fn malformed_json_is_err() {
        let transport = GetFixture::ok("<html>not json</html>");
        let err = list_models(
            CatalogDialect::Openai,
            "http://127.0.0.1:11434",
            "",
            &transport,
        )
        .unwrap_err();
        assert!(err.contains("malformed model list"), "{err}");
        assert!(err.contains("http://127.0.0.1:11434/v1/models"), "{err}");
    }

    /// An empty `data` array is a healthy answer: `Ok(vec![])` (an Ollama with nothing
    /// pulled yet), distinct from the malformed case above.
    #[test]
    fn empty_data_is_ok_and_empty() {
        let transport = GetFixture::ok(r#"{"object":"list","data":[]}"#);
        let models = list_models(
            CatalogDialect::Openai,
            "http://127.0.0.1:11434",
            "",
            &transport,
        )
        .unwrap();
        assert!(models.is_empty());
    }

    /// A transport failure surfaces as `Err` naming the URL — the discovery layer decides
    /// whether that is a silent skip (a probe) or a warning (a keyed source).
    #[test]
    fn transport_error_is_err_naming_the_url() {
        let transport = GetFixture::refused();
        let err = list_models(
            CatalogDialect::Openai,
            "http://127.0.0.1:11434",
            "",
            &transport,
        )
        .unwrap_err();
        assert_eq!(
            err,
            "GET http://127.0.0.1:11434/v1/models: connection refused"
        );
    }
}
