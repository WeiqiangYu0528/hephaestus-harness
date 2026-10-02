//! The loopback test servers (webfetch.md §7.6, §7.7): a scripted HTTP server that records every
//! connection and request head, and a fake `CONNECT` proxy. `#[cfg(test)]` only, declared so in
//! `lib.rs`: no build a user runs contains it.
//!
//! A stub: webfetch-plan.md Task 5 fills it, and Task 6b adds the fake `CONNECT` proxy.
