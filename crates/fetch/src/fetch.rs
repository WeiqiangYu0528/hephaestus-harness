//! `Fetcher` (webfetch.md §4, §7.6): one proxy snapshot per call and the hop loop (name rules,
//! then a route per hop, redirects followed only inside the asked URL's scope), then the content
//! gate, decoding, conversion and the text cap.
//!
//! A stub: webfetch-plan.md Task 6 fills it, and Task 6b adds the proxied route.
