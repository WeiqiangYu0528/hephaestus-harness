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
//! Ten constants live here: the ten rows of §3.5 whose "Lives in" column is `crates/fetch`
//! (`MAX_HOP_RAW_BYTES` is the tenth, added by R1 fix D, 2026-10-02). None is invented. Each cites
//! a peer harness's default, another program's own limit (`ureq`, `rustls`, git) or a measured
//! local observation, so none carries `mcp`'s `PROVENANCE: NONE`. The tool's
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

/// The most body bytes one response may deliver (webfetch.md §3.5, §5.5): one number, counted two
/// ways, with a backstop under it (R1 fix D, 2026-10-02: this comment named only the first count).
/// Every count ends a read the same way: the page keeps what was decoded, is flagged as cut, and
/// nothing fails.
///
/// - **Decoded bytes.** The reader stops at this plus one, so a body that expands past it (a small
///   gzip body that inflates to gigabytes) is cut here. A declared `Content-Length` above it is
///   refused before the body is read, for a body `ureq` does not decompress.
/// - **Wire bytes** (R1 fix C, 2026-10-02). The compressed payload, after `ureq` has taken the
///   chunk lines off, is capped at this plus one too: a gzip stream of empty blocks decodes to
///   nothing however long it is, so the decoded count alone never stopped it.
/// - **The backstop** (R1 fix D, 2026-10-02): [`MAX_HOP_RAW_BYTES`], a little over this number,
///   counts every byte the connection delivers, framing and trailers included. Both counts above
///   see payload only, and a flood of trailer lines is not payload.
///
/// PROVENANCE: deepseek `maxResponseBytes: 5_000_000` (`index.ts:46`); opencode and jcode cap at
/// 5 MiB.
pub const MAX_BODY_BYTES: usize = 5_000_000;

/// The most raw bytes one hop's connection may deliver (webfetch.md §3.5, §5.5; R1 fix D,
/// 2026-10-02): every byte read off the socket, whatever it is. On `https` that is the encrypted
/// stream, so the TLS handshake and every record header count. It is the backstop under
/// [`MAX_BODY_BYTES`], for what that cap's two counts cannot see. They count payload, after `ureq`
/// has taken the framing off, so the trailer lines after the last chunk, a stream of `1xx`
/// interim responses and chunk lines of 25 bytes around one byte of payload are in neither. A
/// server could stream them until the 30 seconds ended, and the cost is the user's bandwidth.
/// `DeadlineTransport` (`http.rs`) sees every read and counts them. Once a connection has
/// delivered more than this, its next read fails. In the body, or in the trailers after it, that
/// ends the read as a body cap does: the page keeps what was decoded and is flagged. Before the
/// response head is complete it is a `Protocol` failure.
///
/// A response that fits [`MAX_BODY_BYTES`] must never reach it, and the sum below is built so that
/// it does not, for the shapes it names. A test builds the worst of them.
///
/// PROVENANCE: derived, not chosen: four parts, each the most that thing can be.
///
/// 1. 5,000,000, [`MAX_BODY_BYTES`]: the body.
/// 2. 500,000, a tenth of the body, for framing. A 1 KiB chunk costs a 7-byte chunk line (RFC 9112
///    §7.1: its size in hex, then two CRLFs). Each TLS record around it costs up to 29 bytes (RFC
///    5288 §3, TLS 1.2 with AES-GCM: a 5-byte header, an 8-byte explicit nonce, a 16-byte tag;
///    TLS 1.3, RFC 8446 §5.2, costs 22). That is 36 bytes, 3.5% of the chunk, and 65 bytes, 6.3%,
///    when a proxy that is itself `https` adds a second TLS layer. So the tenth covers chunks and
///    records down to about 400 bytes on a direct `https` hop, 700 through an `https` proxy and 64
///    on plain `http`. A body framed finer than that is cut early and flagged, never failed.
/// 3. 65,536 for the response head: `ureq` refuses a larger one (`max_response_header_size`,
///    `ureq-3.4.0/src/config.rs:882`), so no head it accepts is larger.
/// 4. 65,536 for a TLS handshake, because the count sits below TLS: `rustls` refuses a handshake
///    message over 0xffff bytes (`rustls-0.23.43/src/msgs/deframer/buffers.rs:218`).
///
/// 5,000,000 + 500,000 + 65,536 + 65,536 = 5,631,072.
///
/// Measured, as a check on the sum and not a part of it (R1 fix D, 2026-10-02; a scratch probe of
/// this crate's own chain against `openssl s_server -WWW`, OpenSSL 3.6.3, one certificate): a
/// 5,000,000-byte body costs 5,008,730 raw bytes under TLS 1.3 and 5,010,430 under TLS 1.2 in
/// 16 KiB records, 5,109,424 and 5,143,163 in 1 KiB records, and 5,216,872 and 5,284,775 in
/// 512-byte records. Each is its records at the 22 and 29 bytes apiece that part 2 uses, plus 2 to
/// 3 KB of head and handshake, and each fits.
pub const MAX_HOP_RAW_BYTES: usize = MAX_BODY_BYTES + MAX_BODY_BYTES / 10 + 64 * 1024 + 64 * 1024;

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
    use super::{MAX_BODY_BYTES, MAX_HOP_RAW_BYTES};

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
        // provisions exactly 10 constants (FETCH_TIMEOUT, MAX_BODY_BYTES, MAX_HOP_RAW_BYTES,
        // MAX_REDIRECTS, MAX_URL_BYTES, MAX_RESOLVED_ADDRS, MAX_OPEN_ELEMENTS, MAX_LINK_URL_BYTES,
        // BINARY_SNIFF_BYTES, PROXIED_PRECHECK_TIMEOUT), the tenth added by R1 fix D, 2026-10-02.
        // The check is a floor, not a ceiling, so a later task's own new constant does not need
        // this number edited to keep passing.
        assert!(
            constants_checked >= 10,
            "expected at least 10 constants, found {constants_checked}"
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
            checked >= 10,
            "expected at least 10 constants, found {checked}"
        );
        assert_eq!(
            offenders.len(),
            checked,
            "with every marker removed, every constant must be reported"
        );
    }

    /// `MAX_HOP_RAW_BYTES` is the sum its comment says, and the part that is another program's
    /// number is that program's number: if a `ureq` update moves its head limit, this fails and the
    /// derivation is read again (R1 fix D, 2026-10-02). The last assertion ties the figure the
    /// comment prints to the figure the constant has.
    #[test]
    fn the_raw_hop_budget_is_the_sum_of_its_four_parts() {
        let ureq_head_limit = ureq::config::Config::builder()
            .build()
            .max_response_header_size();
        let tls_handshake_message_limit = 0xffff; // rustls's `MAX_HANDSHAKE_SIZE`
        let body = MAX_BODY_BYTES;
        let framing = MAX_BODY_BYTES / 10;
        let head = 64 * 1024;
        let handshake = 64 * 1024;

        assert_eq!(head, ureq_head_limit, "the most head `ureq` accepts");
        assert!(
            handshake >= tls_handshake_message_limit,
            "a handshake message is at most 0xffff bytes in rustls"
        );
        assert_eq!(MAX_HOP_RAW_BYTES, body + framing + head + handshake);
        assert_eq!(
            MAX_HOP_RAW_BYTES, 5_631_072,
            "the figure the comment prints"
        );
    }

    /// The bytes a body of exactly `MAX_BODY_BYTES` costs beyond itself, sent in chunks of `chunk`
    /// bytes: each chunk in a TLS record of its own, `tls_layers` deep (0 for plain `http`, 1 for
    /// `https`, 2 for `https` through an `https` proxy), and the closing chunk in one more. A chunk
    /// line is its size in hex and two CRLFs (RFC 9112 §7.1). A record costs 29 bytes, the dearest
    /// of the suites `rustls` offers: TLS 1.2 with AES-GCM, a 5-byte header, an 8-byte explicit
    /// nonce and a 16-byte tag (RFC 5288 §3; `rustls-0.23.43/src/crypto/ring/tls12.rs:240-241`).
    fn framing_of_a_capped_body(chunk: usize, tls_layers: usize) -> usize {
        let record = 29 * tls_layers;
        let chunk_line = format!("{chunk:x}").len() + 4;
        let closing_chunk = "0\r\n\r\n".len();
        MAX_BODY_BYTES.div_ceil(chunk) * (chunk_line + record) + closing_chunk + record
    }

    /// "A response that fits the body cap must never hit the raw budget" (R1 fix D, 2026-10-02):
    /// the shapes the comment names, at the worst each is allowed, plus a head and a handshake at
    /// their own limits, fit under it. Chunks and records of 1 KiB do on every route, and so do
    /// 400 bytes on a direct `https` hop, 700 through an `https` proxy and 64 on plain `http`. The
    /// same sum, one step finer on each, does not fit, so the check can fail. And the budget is
    /// not looser than a fifth over the body cap: it is a backstop, not a second, larger cap.
    #[test]
    fn the_raw_hop_budget_holds_the_worst_shapes_its_comment_names_and_nothing_much_looser() {
        let head = 64 * 1024;
        let handshake = 64 * 1024;
        let fits = |chunk: usize, tls_layers: usize| {
            MAX_BODY_BYTES + framing_of_a_capped_body(chunk, tls_layers) + head + handshake
                <= MAX_HOP_RAW_BYTES
        };

        for (chunk, tls_layers, shape) in [
            (1024, 0, "1 KiB chunks over plain http"),
            (
                1024,
                1,
                "1 KiB chunks in 1 KiB records on a direct https hop",
            ),
            (
                1024,
                2,
                "1 KiB chunks in 1 KiB records through an https proxy",
            ),
            (400, 1, "400-byte chunks in records on a direct https hop"),
            (700, 2, "700-byte chunks in records through an https proxy"),
            (64, 0, "64-byte chunks over plain http"),
        ] {
            assert!(fits(chunk, tls_layers), "{shape} must fit");
        }
        for (chunk, tls_layers, shape) in [
            (256, 1, "256-byte chunks in records on a direct https hop"),
            (512, 2, "512-byte chunks in records through an https proxy"),
            (32, 0, "32-byte chunks over plain http"),
        ] {
            assert!(!fits(chunk, tls_layers), "{shape} must not fit");
        }
        let budget = MAX_HOP_RAW_BYTES;
        assert!(budget <= MAX_BODY_BYTES + MAX_BODY_BYTES / 5, "{budget}");
    }
}
