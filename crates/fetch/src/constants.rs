//! The numbers, and where they came from (webfetch-plan.md Global Constraint 3; webfetch.md
//! §3.5).
//!
//! Every `pub const` in this file carries a comment containing the literal string `PROVENANCE:`
//! that names the peer file **and** the mechanism the value comes from: the "Provenance" column
//! of §3.5's table, row for row. `every_constant_has_a_provenance_comment` reads this file's own
//! source through `include_str!` and fails the build if a constant is added without one, so the
//! rule is auditable by reading one file and is enforced rather than aspirational. The test is
//! `crates/mcp/src/constants.rs`'s, adapted so that a second test can prove the check bites.
//!
//! Nine constants live here: the nine rows of §3.5 whose "Lives in" column is `crates/fetch`.
//! None is invented. Each cites a peer harness's default, another program's own limit (`ureq`,
//! git) or a measured local observation, so none carries `mcp`'s `PROVENANCE: NONE`. The tool's
//! own constants (`WEBFETCH_MAX_TEXT_BYTES` and its five siblings) live in `crates/tools`, beside
//! the tool, with their own `PROVENANCE:` comments: `tools` may not name this crate (webfetch.md
//! §7.1), so a number both crates need is held twice, each copy citing the same source
//! (`MAX_URL_BYTES` and `WEBFETCH_URL_BYTES`).
//!
//! This module is `pub`, like `crates/mcp`'s, while every other module of the crate is private.
//! The scaffold lands before anything reads these values, and an unread `pub const` in a private
//! module is a `dead_code` warning, which `clippy -- -D warnings` rejects.

use std::time::Duration;

/// The wall-clock budget for one whole `fetch` call: DNS, every hop and the body together
/// (webfetch.md §3.5). Each hop's own timeout is whatever remains of it.
///
/// PROVENANCE: The corpus's one number: opencode `DEFAULT_TIMEOUT = 30 * 1000`, jcode
/// `DEFAULT_TIMEOUT = 30`, deepseek `timeoutMs: 30_000` (`web-fetch-http/src/index.ts:48`),
/// openclaw `DEFAULT_TIMEOUT_SECONDS = 30`, deepagents `timeout = 30`.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// The most decoded body bytes one response may deliver (webfetch.md §3.5, §5.5). The reader
/// stops at this plus one, so a body that expands past it (a small gzip body that inflates to
/// gigabytes) is cut here, and a declared `Content-Length` above it is refused before the body
/// is read.
///
/// PROVENANCE: deepseek `maxResponseBytes: 5_000_000` (`index.ts:46`); opencode and jcode cap at
/// 5 MiB.
pub const MAX_BODY_BYTES: usize = 5_000_000;

/// How many redirect hops one call may follow (webfetch.md §3.5, §4). A hop is followed only
/// when it stays on the approved host and inside the approval's ports; any other is returned to
/// the model as a redirect and never requested.
///
/// PROVENANCE: deepseek `maxRedirects: 5` (`index.ts:49`), the only peer that, like this tool,
/// follows only within the approved boundary; openclaw uses 3.
pub const MAX_REDIRECTS: u32 = 5;

/// The longest URL the parser accepts, in bytes: measured on the trimmed input, and again on its
/// canonical form after percent-encoding (webfetch.md §3.6, `hephaestus_fetch::parse`).
///
/// PROVENANCE: openclaw `WEB_FETCH_RESULT_URL_MAX_CHARS = 2_048` (`web-fetch.ts:78`). It also
/// bounds what one request can carry out in its URL (§6.5).
pub const MAX_URL_BYTES: usize = 2_048;

/// How many resolved addresses one hop keeps (webfetch.md §3.5, §5.5). Every address the
/// resolver returned is classified first and the whole set is refused if any one is; only then
/// are the first this many, deduplicated and in resolver order, kept for the connection.
///
/// PROVENANCE: `ureq`'s own resolver array, `MAX_ADDRS = 16`
/// (`ureq-3.4.0/src/unversioned/resolver.rs`) — the most the connector will accept.
pub const MAX_RESOLVED_ADDRS: usize = 16;

/// The most entries the HTML converter's explicit element stack holds (webfetch.md §8). Beyond
/// it, nesting is not tracked and the rest of the page is treated as inline text.
///
/// PROVENANCE: deepseek `MAX_CONVERSION_DEPTH = 512` (`fetch.ts:121`).
pub const MAX_OPEN_ELEMENTS: usize = 512;

/// The longest link target the converter prints, in bytes (webfetch.md §8). A longer one, like a
/// non-`http(s)` one, keeps only the anchor text.
///
/// PROVENANCE: jcode `MAX_URL_CHARS = 300`: "Long URLs are typically encoded payloads … whose
/// cost far exceeds their navigational value".
pub const MAX_LINK_URL_BYTES: usize = 300;

/// How many leading bytes of a body are searched for a NUL byte (webfetch.md §3.4). A NUL there
/// marks the body binary, whether its content type was absent or declared as text.
///
/// PROVENANCE: git's `buffer_is_binary`.
pub const BINARY_SNIFF_BYTES: usize = 8_000;

/// How long a proxied hop waits for the local lookup of its target's name (webfetch.md §3.5,
/// §5.8): the earlier of this long from the lookup's start and the call's own deadline.
///
/// PROVENANCE: `RES_TIMEOUT` is 5, "min. seconds between retries" (macOS SDK `<resolv.h>:170`),
/// and this Mac's `scutil --dns` shows `timeout : 5`: a local lookup with no answer after one
/// retry interval is treated as failed, which on a proxied hop means "not refused" (§5.8). Added
/// 2026-10-02.
pub const PROXIED_PRECHECK_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(test)]
mod tests {
    /// Scans `source` for `pub const` declarations. Returns how many it saw, and a description of
    /// each one whose own contiguous `///` block (the block a reader would actually see attached
    /// to it, not any `///` line anywhere earlier in the file) has no `PROVENANCE:` in it. Both
    /// tests below call this, so the check that guards the file and the check proven to bite are
    /// the same code.
    fn scan(source: &str) -> (usize, Vec<String>) {
        let lines: Vec<&str> = source.lines().collect();

        let mut constants_checked = 0;
        let mut offenders: Vec<String> = Vec::new();
        for (index, line) in lines.iter().enumerate() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("pub const") {
                continue;
            }
            constants_checked += 1;

            // Walk backward over the contiguous `///` doc-comment block immediately preceding
            // this constant. A blank line or any other line ends the block.
            let mut doc_lines: Vec<&str> = Vec::new();
            let mut cursor = index;
            while cursor > 0 {
                let prev = lines[cursor - 1].trim_start();
                if prev.starts_with("///") {
                    doc_lines.push(prev);
                    cursor -= 1;
                } else {
                    break;
                }
            }

            if doc_lines.is_empty() {
                offenders.push(format!(
                    "constant `{trimmed}` (line {}) has no doc comment at all",
                    index + 1
                ));
            } else if !doc_lines.iter().any(|doc| doc.contains("PROVENANCE:")) {
                offenders.push(format!(
                    "constant `{trimmed}` (line {}) has no PROVENANCE: comment",
                    index + 1
                ));
            }
        }
        (constants_checked, offenders)
    }

    /// A constant added to this file without a `PROVENANCE:` comment fails this test: the only
    /// way Global Constraint 3 is enforceable rather than aspirational. Reads this file's own
    /// source via `include_str!` rather than a fixture, so the check can never drift from what
    /// actually ships. Adapted from `crates/mcp/src/constants.rs`'s test of the same name.
    #[test]
    fn every_constant_has_a_provenance_comment() {
        let (constants_checked, offenders) = scan(include_str!("constants.rs"));

        assert!(
            offenders.is_empty(),
            "constants without a PROVENANCE: comment: {offenders:#?}"
        );

        // A guard against the test silently checking nothing if every `pub const` were ever
        // removed or renamed out from under the `starts_with` match in `scan`. This file
        // provisions exactly 9 constants (FETCH_TIMEOUT, MAX_BODY_BYTES, MAX_REDIRECTS,
        // MAX_URL_BYTES, MAX_RESOLVED_ADDRS, MAX_OPEN_ELEMENTS, MAX_LINK_URL_BYTES,
        // BINARY_SNIFF_BYTES, PROXIED_PRECHECK_TIMEOUT). The check is a floor, not a ceiling, so
        // a later task's own new constant does not need this number edited to keep passing.
        assert!(
            constants_checked >= 9,
            "expected at least 9 constants, found {constants_checked}"
        );
    }

    /// The check above is not vacuous. The plan's proof was a scratch edit that removes a
    /// comment, observed failing, and reverted; this is the same edit made in memory on every
    /// run, plus the sample sources a naive check would get wrong. Nothing here touches the
    /// file on disk.
    #[test]
    fn the_provenance_check_bites_when_a_comment_is_removed() {
        // Each sample is one source line with `\n` escapes, so that no line of THIS file begins
        // with `pub const` (the scan above reads this file too).
        let documented =
            "/// What it bounds.\n///\n/// PROVENANCE: a peer's default.\npub const A: u32 = 1;\n";
        let unmarked = "/// What it bounds.\npub const A: u32 = 1;\n";
        let undocumented = "pub const A: u32 = 1;\n";
        let marker_belongs_to_a = concat!(
            "/// PROVENANCE: belongs to A.\npub const A: u32 = 1;\n\n",
            "/// What B bounds.\npub const B: u32 = 2;\n"
        );

        assert_eq!(scan(documented), (1, Vec::new()));
        assert_eq!(
            scan(unmarked).1.len(),
            1,
            "a block with no marker is reported"
        );
        assert_eq!(scan(undocumented).1.len(), 1, "a bare constant is reported");
        let (checked, offenders) = scan(marker_belongs_to_a);
        assert_eq!(checked, 2);
        assert_eq!(
            offenders.len(),
            1,
            "a marker above A must not cover B: {offenders:?}"
        );

        // The real file, with every marker removed in memory: every constant is reported.
        let (checked, offenders) =
            scan(&include_str!("constants.rs").replace("PROVENANCE:", "provenance (removed):"));
        assert!(
            checked >= 9,
            "expected at least 9 constants, found {checked}"
        );
        assert_eq!(
            offenders.len(),
            checked,
            "with every marker removed, every constant must be reported"
        );
    }
}
