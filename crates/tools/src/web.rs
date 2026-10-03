//! The web seam (docs/design/webfetch.md §7.5, docs/plans/webfetch-plan.md Task 8): the trait
//! `core` hands the `webfetch` tool through [`crate::tool::ToolContext::web`], the plain outcome
//! types that tool words (Task 9), and this crate's own shipped default for every session that
//! has not wired a live fetcher.
//!
//! `tools` gains no dependency and no external crate for this seam: [`WebPage`], [`WebStatus`],
//! [`WebRefusal`], [`WebFailure`] and [`WebOutcome`] — and, for the `websearch` tool,
//! [`SearchHit`] and [`SearchOutcome`] — are plain structs and enums over `String`s
//! and integers, with no URL type, no address type and no HTTP type among them. The real
//! implementation — the URL parser, the SSRF guard, the redirect loop, the limits and the HTML
//! converter — lives in `crates/fetch`, and the [`WebOperations`] impl over it lives in `server`
//! (webfetch.md §7.5): **this crate never names either**, and
//! `crate_source_never_names_the_fetch_crate` below proves that by reading this crate's own
//! `src/` directory rather than by review — the proof `mcp.rs` carries for its own crate.
//!
//! **This crate never parses a URL** (webfetch-plan.md Global Constraint 15). The model's string
//! crosses [`WebOperations::fetch`] verbatim, and every host, address and URL an outcome carries
//! was produced by the implementation and is only displayed here. The host a human approves and
//! the host the fetcher connects to come from one parser applied to one string, and that parser
//! is not in this crate (webfetch.md §7.5).
//!
//! **Most strings in an outcome are runtime data** — a page, a `Location` header, a charset
//! label, a proxy's error text. These types carry them unbounded and unneutralized: the
//! `webfetch` tool bounds and neutralizes every runtime string before any of it is framed for the
//! model (webfetch.md §3.7, webfetch-plan.md Global Constraint 26). That is the tool's job, and
//! nothing in this module does it.

/// The web seam. Total: every outcome is a REPORTED [`WebOutcome`], never an `Err` — the
/// [`crate::mcp::McpOperations`] and `sandbox::confine` doctrine (CLAUDE.md, Seams) applied to
/// the network (webfetch.md §7.5). The implementation owns parsing, the address guard,
/// redirects, limits and conversion; this crate owns none of them.
pub trait WebOperations: Send + Sync {
    /// Fetch `url` — the model's string, verbatim — returning at most `max_text_bytes` bytes of
    /// page text. `&self`, like [`crate::mcp::McpOperations::call`]: any interior mutability an
    /// implementation needs lives in the implementation, never in a `Tool`.
    fn fetch(&self, url: &str, max_text_bytes: usize) -> WebOutcome;

    /// Search the web for `query` — the model's string, verbatim — returning at most
    /// `max_results` hits (the `websearch` tool clamps it to 1–10 before it gets here). Total,
    /// like [`Self::fetch`]: every outcome is a REPORTED [`SearchOutcome`], never an `Err`.
    ///
    /// **Defaulted**, so every `WebOperations` written before search existed compiles unchanged:
    /// the default is [`SearchOutcome::NotConfigured`], the only truthful answer from an
    /// implementation that has no provider and no key. The real implementation (`server`'s
    /// adapter) owns the provider's request, the key and its redaction; this crate never sees a
    /// key, and none of these types can carry one.
    fn search(&self, _query: &str, _max_results: usize) -> SearchOutcome {
        SearchOutcome::NotConfigured
    }
}

/// The shipped default, reached by every `ToolContext` that has not wired a real seam
/// (webfetch.md §7.5): every fetch reports [`WebRefusal::NotConfigured`], the only truthful
/// answer when no live fetcher was ever wired into this session. It does no IO — there is no
/// socket, no lookup and no thread anywhere in this type.
pub struct NoWeb;

impl WebOperations for NoWeb {
    fn fetch(&self, _url: &str, _max_text_bytes: usize) -> WebOutcome {
        WebOutcome::Refused(WebRefusal::NotConfigured)
    }
}

/// What one [`WebOperations::fetch`] produced: plain owned data mirroring webfetch.md §3.3's
/// rows. Every match on it is exhaustive, with no `_` arm (webfetch-plan.md Global Constraint 9).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum WebOutcome {
    /// A 2xx response, decoded and, for HTML, converted to markdown (webfetch.md §3.2).
    Page(WebPage),
    /// A response outside 2xx, after the followed redirects (webfetch.md §3.3).
    Status(WebStatus),
    /// A redirect the implementation reported instead of following, because it leaves the host
    /// and ports the approval covers. No request was sent to `to` (webfetch.md §4, §3.3).
    Redirected {
        /// The URL that answered with the redirect.
        from: String,
        /// The redirect's target, resolved against `from` by the implementation.
        to: String,
        /// The 3xx status that carried it.
        status: u16,
    },
    /// The fetch was refused: nothing was fetched, or what came back was not returned.
    Refused(WebRefusal),
    /// The fetch was attempted and failed.
    Failed(WebFailure),
}

/// One hit of a web search: plain owned data, no `fetch` crate names and no URL type. Every
/// string is **provider-controlled runtime data**, carried unbounded and unneutralized — the
/// `websearch` tool bounds and neutralizes each one before any of it reaches the model, exactly as
/// `webfetch` does for a page (Global Constraint 26). The URL is only ever displayed here: this
/// crate never parses one (Global Constraint 15).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SearchHit {
    /// The page title, as the provider wrote it. May be empty.
    pub title: String,
    /// The page URL, as the provider wrote it.
    pub url: String,
    /// The provider's text excerpt for the page (Tavily's `content`). May be empty.
    pub snippet: String,
    /// When the page was published, as the provider wrote it (Tavily's `published_date`), when it
    /// gave one.
    pub published: Option<String>,
}

/// What one [`WebOperations::search`] produced. Every match on it is exhaustive, with no `_` arm
/// (webfetch-plan.md Global Constraint 9), so a new variant stops the `websearch` tool compiling
/// until it is worded.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SearchOutcome {
    /// A 2xx answer with its hits, in the provider's order. May be empty: a search that found
    /// nothing is a result, not a failure.
    Results {
        /// The provider's display name, for example `Tavily`: the word a sentence to the model or
        /// the human uses ("Tavily rejected the API key"). **Display only**: nothing may branch on
        /// it or use it as an id. The id (`tavily`) belongs to the pin key and the `websearch/key`
        /// answer, and never travels in an outcome.
        provider: String,
        /// The hits, best first.
        hits: Vec<SearchHit>,
    },
    /// The provider answered outside 2xx.
    Status {
        /// The provider's display name, for example `Tavily`; display only, as on
        /// [`SearchOutcome::Results`].
        provider: String,
        /// The HTTP status.
        status: u16,
        /// What the provider said, already cut and with any key replaced by the implementation.
        /// Provider-controlled text: the tool neutralizes it. May be empty.
        detail: String,
    },
    /// The search was refused: nothing was sent, or what came back was not returned. The same
    /// vocabulary a fetch uses for the same conditions.
    Refused(WebRefusal),
    /// The search was attempted and failed. The same vocabulary a fetch uses.
    Failed(WebFailure),
    /// No API key is configured, so nothing was sent.
    NotConfigured,
}

/// A fetched page (webfetch.md §3.2): the inputs of the facts line, and the text.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct WebPage {
    /// The URL the fetch was asked for. The facts line says "redirected from" when this differs
    /// from `url`.
    pub requested: String,
    /// The final URL, after every redirect the implementation followed.
    pub url: String,
    /// The final URL's host, as the implementation's own parser read it. The tool names it in
    /// the untrusted-content notice and never derives it from `url` (Global Constraint 15).
    pub host: String,
    /// The HTTP status, in 2xx.
    pub status: u16,
    /// The content type the page was decoded as (webfetch.md §3.4).
    pub content_type: String,
    /// `true` when the body was HTML converted to markdown (webfetch.md §8); `false` when it
    /// came back as the text it was.
    pub converted: bool,
    /// The decoded body length the implementation read, before any cut to `text`.
    pub received_bytes: u64,
    /// The page text: decoded, with control characters removed, and cut by the implementation
    /// to at most the `max_text_bytes` it was asked for.
    pub text: String,
    /// `true` when text was dropped — to that cap, or because the body outran the response-size
    /// limit (webfetch.md §3.5) — so the tool adds its truncation note.
    pub truncated: bool,
}

/// A response outside 2xx (webfetch.md §3.3). An error page is untrusted too, so this carries
/// text and the tool frames it as it frames a page.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct WebStatus {
    /// The final URL, after every redirect the implementation followed.
    pub url: String,
    /// The final URL's host, as the implementation's own parser read it (as `WebPage::host`).
    pub host: String,
    /// The HTTP status.
    pub status: u16,
    /// The status's reason phrase, for example `Not Found`. May be empty.
    pub reason: String,
    /// The converted body, cut by the implementation to at most the `max_text_bytes` it was
    /// asked for. The tool cuts it again, shorter (webfetch.md §3.3).
    pub text: String,
    /// `true` when text was dropped.
    pub truncated: bool,
}

/// Why a fetch was refused (webfetch.md §3.3): nothing was fetched, or what came back was not
/// returned. Every match on it is exhaustive, with no `_` arm (Global Constraint 9).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum WebRefusal {
    /// The URL parser refused the model's string (webfetch.md §3.6). The only refusal the tool
    /// reports as `invalid_args`.
    InvalidUrl {
        /// The parser's own reason.
        reason: String,
    },
    /// A redirect whose `Location` the parser refused (webfetch.md §4).
    BadRedirect {
        /// The URL that answered with the redirect.
        from: String,
        /// The raw `Location` header, which did not parse. Third-party data, of any length.
        location: String,
        /// The parser's own reason.
        reason: String,
    },
    /// The guard refused an address a name resolved to (webfetch.md §5).
    BlockedAddress {
        /// The host whose lookup produced the address.
        host: String,
        /// The refused address, as text.
        address: String,
        /// The refused range, in CIDR form.
        range: String,
        /// The guard's own description of the range, for example `a loopback address`.
        what: String,
        /// `true` when the refusal came from a proxied hop's local-answer check
        /// (webfetch.md §5.8), `false` for a direct hop.
        proxied: bool,
    },
    /// A name refused by rule, before any lookup, on either route (webfetch.md §5.9).
    BlockedName {
        /// The refused host name.
        host: String,
        /// The guard's own description of the rule, for example `a cloud metadata name`.
        what: String,
    },
    /// A binary content type, refused from the headers before the body was read
    /// (webfetch.md §3.4).
    Binary {
        /// The content type the response declared.
        content_type: String,
    },
    /// A declared `Content-Length` over the response-size limit; the body was never read
    /// (webfetch.md §3.5).
    TooLarge {
        /// The length the response declared, in bytes.
        declared: u64,
        /// The limit it exceeded, in bytes.
        limit: u64,
    },
    /// A charset the implementation does not decode (webfetch.md §3.4).
    UnsupportedCharset {
        /// The charset the response declared.
        charset: String,
    },
    /// More redirects than the limit allows were followed (webfetch.md §4).
    TooManyRedirects {
        /// The most redirects one fetch follows.
        limit: u32,
        /// The last URL reached.
        last: String,
    },
    /// An unusable proxy configuration (webfetch.md §5.8). Nothing was sent.
    BadProxy {
        /// Where the configuration came from, as the implementation displays it.
        source: String,
        /// Why it cannot be used. Never contains a credential (Global Constraint 25).
        reason: String,
    },
    /// No web seam was wired into this session: [`NoWeb`]'s answer.
    NotConfigured,
}

/// Why a fetch that was attempted failed (webfetch.md §3.3). On a proxied hop each `via` names
/// the proxy as `host:port` and its source, for example `127.0.0.1:9090 (macOS system proxy)` —
/// never its credentials (Global Constraint 25). Every match on it is exhaustive, with no `_`
/// arm (Global Constraint 9).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum WebFailure {
    /// A name did not resolve, or the lookup failed.
    Dns {
        /// The host that was looked up.
        host: String,
        /// What the resolver said.
        detail: String,
    },
    /// The connection could not be made.
    Connect {
        /// What the connect attempt said.
        detail: String,
        /// The proxy the hop went through, when it went through one.
        via: Option<String>,
    },
    /// The proxy refused the tunnel: it answered `CONNECT` with something other than 200.
    ProxyRefused {
        /// The proxy that refused.
        via: String,
        /// What the proxy said.
        detail: String,
    },
    /// The TLS handshake or certificate check failed.
    Tls {
        /// What the TLS layer said.
        detail: String,
        /// The proxy the hop went through, when it went through one.
        via: Option<String>,
    },
    /// The time budget ran out (webfetch.md §3.5).
    Timeout {
        /// How long the fetch ran before it gave up, in milliseconds.
        after_ms: u64,
        /// The proxy the hop went through, when it went through one.
        via: Option<String>,
    },
    /// The response was not valid HTTP, or the exchange broke off.
    Protocol {
        /// What went wrong.
        detail: String,
        /// The proxy the hop went through, when it went through one.
        via: Option<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- NoWeb is total and does no IO ----

    #[test]
    fn no_web_answers_not_configured() {
        assert_eq!(
            NoWeb.fetch("https://example.com/", 40_000),
            WebOutcome::Refused(WebRefusal::NotConfigured)
        );
    }

    /// "Total" (webfetch.md §7.5): no input drives `fetch` to panic or to anything but the one
    /// answer — there is no `Err` channel to reach and no parser behind it to disagree about a
    /// URL. An empty string, a NUL, a scheme the real parser refuses, a non-ASCII host and a
    /// megabyte of URL are all just more input to a function with no failure mode of its own;
    /// `NoWeb` opens no socket, which is true by inspection of its one body above.
    #[test]
    fn no_web_never_panics_on_pathological_input() {
        let huge = "a".repeat(1 << 20);
        let urls = [
            "",
            " ",
            "\0",
            "not a url",
            "https://",
            "ftp://example.com/",
            "https://日本語.example/",
            huge.as_str(),
        ];
        for url in urls {
            for max_text_bytes in [0, 1, 40_000, usize::MAX] {
                assert_eq!(
                    NoWeb.fetch(url, max_text_bytes),
                    WebOutcome::Refused(WebRefusal::NotConfigured),
                    "max_text_bytes {max_text_bytes}"
                );
            }
        }
    }

    // ---- the search seam: a defaulted method, so every existing impl compiles unchanged ----

    #[test]
    fn no_web_search_answers_not_configured() {
        assert_eq!(
            NoWeb.search("rust lifetimes", 5),
            SearchOutcome::NotConfigured
        );
    }

    /// "Total", as `fetch` is: no query and no count drives the default to anything but the one
    /// answer, and it does no IO.
    #[test]
    fn no_web_search_never_panics_on_pathological_input() {
        let huge = "a".repeat(1 << 20);
        for query in ["", " ", "\0", "\u{202e}rtl", huge.as_str()] {
            for max_results in [0, 1, 10, usize::MAX] {
                assert_eq!(
                    NoWeb.search(query, max_results),
                    SearchOutcome::NotConfigured,
                    "max_results {max_results}"
                );
            }
        }
    }

    /// An implementation written before search existed — `fetch` only — still compiles, and its
    /// search is the default: no key configured, nothing sent.
    #[test]
    fn an_impl_that_only_defines_fetch_gets_the_not_configured_search() {
        struct FetchOnly;
        impl WebOperations for FetchOnly {
            fn fetch(&self, _url: &str, _max_text_bytes: usize) -> WebOutcome {
                WebOutcome::Refused(WebRefusal::NotConfigured)
            }
        }
        assert_eq!(FetchOnly.search("q", 5), SearchOutcome::NotConfigured);
    }

    /// The five answers are plain owned data: clone, compare and print, and are pairwise distinct.
    #[test]
    fn search_outcomes_are_clone_eq_debug_and_distinct() {
        let hit = SearchHit {
            title: "Rust".to_string(),
            url: "https://www.rust-lang.org/".to_string(),
            snippet: "A language".to_string(),
            published: Some("2026-09-01".to_string()),
        };
        let all = [
            SearchOutcome::Results {
                provider: "Tavily".to_string(),
                hits: vec![hit.clone()],
            },
            SearchOutcome::Status {
                provider: "Tavily".to_string(),
                status: 401,
                detail: "Unauthorized".to_string(),
            },
            SearchOutcome::Refused(WebRefusal::NotConfigured),
            SearchOutcome::Failed(WebFailure::Timeout {
                after_ms: 30_000,
                via: None,
            }),
            SearchOutcome::NotConfigured,
        ];
        for (i, a) in all.iter().enumerate() {
            assert_eq!(a.clone(), *a);
            let _ = format!("{a:?}");
            for (j, b) in all.iter().enumerate() {
                assert_eq!(i == j, a == b, "{a:?} vs {b:?}");
            }
        }
        assert_eq!(hit.clone(), hit);
    }

    // ---- this crate never names the fetch crate (webfetch-plan.md Task 8) ----

    #[test]
    fn crate_source_never_names_the_fetch_crate() {
        // A grep-shaped test, reading `src/` the way `mcp.rs`'s
        // `crate_source_never_names_the_mcp_crate` does for its crate: walk every `.rs` file
        // under this crate's own `src/` and assert none of them names the `fetch` crate as a
        // Rust path (the needle built below). `tools` calls through `WebOperations` only — the
        // real fetcher lives in `crates/fetch` and the impl over it lives in `server`
        // (webfetch.md §7.5) — so this crate has no legitimate reason to name that crate, ever.
        //
        // The needle is built by concatenation, deliberately, so this assertion's own source
        // text is not itself a match for the substring it searches for.
        let needle = ["hephaestus", "_fetch"].concat();

        let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders: Vec<String> = Vec::new();
        let mut stack = vec![src_dir];
        while let Some(dir) = stack.pop() {
            let entries = std::fs::read_dir(&dir).expect("crate src/ must be readable");
            for entry in entries {
                let entry = entry.expect("directory entry must be readable");
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                    continue;
                }
                let contents =
                    std::fs::read_to_string(&path).expect("source file must be valid UTF-8");
                if contents.contains(&needle) {
                    offenders.push(path.display().to_string());
                }
            }
        }

        assert!(
            offenders.is_empty(),
            "found {needle} in: {offenders:?} — crates/tools/src must never name the fetch \
             crate (webfetch.md §7.5, webfetch-plan.md Task 8)"
        );
    }
}
