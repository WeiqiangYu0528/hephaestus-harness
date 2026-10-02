//! The one parser (webfetch.md §3.6, §7.5): `parse`, host normalization, `host_key()`,
//! `pin_scope()` and `covering_scopes()` (§6.3), `covers()` (§4) and `Location` joining. It is the
//! only code that reads a `webfetch` URL or knows a scheme's default port (Global Constraint 15).
//!
//! A stub: webfetch-plan.md Task 2 fills it.
