#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! The web fetcher: `hephaestus-fetch`, `crates/fetch`
//! ([docs/design/webfetch.md](../../../docs/design/webfetch.md) §7.1).
//!
//! It is a new crate that depends on no `hephaestus-` crate, with `ureq` its one external
//! dependency and `server` its only consumer: it returns plain owned data to exactly one mapper
//! in `server`, for `vcs`'s reason (diffs.md §1.1). It may not name `tools` either, for `mcp`'s
//! reason: the `WebOperations` seam's implementation lives in `server`, which depends on both.
//!
//! The crate is blocking throughout (no async runtime; DNS runs on a helper thread bounded by
//! `recv_timeout`). Every module is private except [`constants`]: the public surface is the
//! `pub use` lines below, each added by the task that builds what it names. The boundary rows
//! are `ALLOWED["fetch"] = set()` and `EXTERNAL["fetch"] = {"ureq"}`, default features only
//! (`scripts/check_boundaries.py`; webfetch-plan.md Global Constraint 14).

pub mod constants;
mod fetch;
mod guard;
mod html;
mod http;
mod post;
mod proxy;
mod resolve;
mod url;

// Test-only (webfetch.md §7.6, §7.7): the loopback HTTP server and `CONNECT` proxy this crate's
// unit tests run against. Declared here, by Task 1, so that Task 5 fills `testserver.rs` without
// touching this file; `cfg(test)` keeps it out of every build a user runs.
#[cfg(test)]
mod testserver;

// The public surface (webfetch.md §7.6) goes below: `pub use` lines, each added by the task that
// builds what it names (webfetch-plan.md Task 2 for `url`, Task 6 for `fetch`, Task 6b for `proxy`;
// the websearch brief S1 for `post`: `Posted`, the outcome of `Fetcher::post_json`).
pub use fetch::{Fetched, Fetcher};
pub use post::Posted;
pub use proxy::{ProxyEndpoint, ProxySettings, ProxySource, SchemeProxy};
pub use url::{FetchUrl, Host, Scheme, UrlRefusal, parse};
