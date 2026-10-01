//! The numbers, and where they came from (Global Constraint 8 / spec §11). Every
//! `pub const` in this file carries a comment containing the literal string `PROVENANCE:`,
//! naming either a measured local observation, a specific peer harness's documented
//! default with a file reference, or — for `DISCOVERY_ATTEMPTS` — the literal string
//! `PROVENANCE: NONE.` plus the reason the bound is invented. `every_constant_has_a_
//! provenance_comment` below reads this file's own source and fails the build if a
//! constant is added without one — the rule is auditable by reading this one file, and
//! enforced rather than aspirational. Copied verbatim from `crates/core/src/config.rs`'s
//! discipline (plan Global Constraint 8), not shared, so the rule stays auditable per crate.

use std::time::Duration;

/// Bytes read from `/dev/urandom` to mint the per-boot secret (spec §5.2), rendered as 64
/// lowercase hex characters.
///
/// PROVENANCE: opencode's daemon password (`randomBytes(32)`,
/// `packages/cli/src/services/daemon.ts:44`) and openclaw's bootstrap token
/// (`randomBytes(32)`, `src/infra/pairing-token.ts:9-11`). Two harnesses, same figure.
pub const SECRET_BYTES: usize = 32;

/// Bound on the `/healthz` liveness probe (spec §6.4).
///
/// PROVENANCE: codex's `CONTROL_SOCKET_RESPONSE_TIMEOUT` for exactly this probe
/// (`app-server-daemon/src/client.rs:25`) and opencode's `v2.health.get` budget
/// (`packages/cli/src/services/daemon.ts:66-72`). Two harnesses independently chose 2s for a
/// local-daemon liveness probe.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// How long a starting CLI waits for a newly spawned daemon to become reachable (spec §6.5).
///
/// PROVENANCE: jcode's readiness pipe waits 10s for one byte
/// (`crates/jcode-app-core/src/server/socket.rs:279-287`); codex's `START_TIMEOUT` is also
/// 10s (`app-server-daemon/src/backend/pid.rs:25`).
pub const DAEMON_START_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a daemon with no admitted connection waits before exiting on its own (spec
/// §6.6).
///
/// PROVENANCE: jcode's `IDLE_TIMEOUT_SECS` (`crates/jcode-app-core/src/server.rs:637`). The
/// number is taken; the mechanism is not — jcode's monitor `process::exit`s over in-flight
/// work, which spec §6.6 records and refuses to copy.
pub const IDLE_SHUTDOWN: Duration = Duration::from_secs(300);

/// How often the dispatch thread checks the idle clock (spec §6.6).
///
/// PROVENANCE: jcode's idle monitor interval (`server.rs:1783`).
pub const IDLE_TICK: Duration = Duration::from_secs(10);

/// Bound on reading one HTTP/1.1 request head before it must have arrived in full (spec
/// §4.1) — a peer that has completed the TCP handshake and then sends nothing for the whole
/// budget is a slowloris, not a slow client.
///
/// PROVENANCE: bracketed by two named peers: opencode's 2s local health budget
/// (`daemon.ts:66-72`) below, jcode's 10s readiness wait (`socket.rs:279-287`) above. This
/// workspace's own `DISCOVERY_CONNECT_TIMEOUT_MS = 500` (`crates/core/src/config.rs:74`)
/// records the measured fact that loopback round trips are sub-millisecond, so a peer that
/// has completed the TCP handshake and then sends nothing for five seconds is not slow, it
/// is a slowloris.
pub const HEAD_READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Cap on one HTTP/1.1 request head; over this is `431` (spec §4.1).
///
/// PROVENANCE: nginx's `large_client_header_buffers` default buffer size. Our own head — a
/// browser's standard set plus one `Sec-WebSocket-Protocol` carrying 64 hex characters — is
/// under 1 KiB.
pub const MAX_HEAD_BYTES: usize = 8 * 1024;

/// Cap on one inbound WebSocket message; over this is `Close(1009, …)` (spec §3.3). Outbound
/// is deliberately uncapped: a `Response::Events` page and a `ContextView` are both
/// legitimately large, and truncating a response is worse than sending it.
///
/// PROVENANCE: sized off this workspace's own `EVICTION_THRESHOLD_BYTES = 50_000`
/// (`crates/core/src/config.rs:54`, itself provenanced to opencode's `Truncate.Service` and
/// dsh's `maxInlineBytes`): 1 MiB is twenty such bodies in one `log/append` batch, more than
/// any in-repo client constructs. The counter-example is codex, which caps its IPC frames at
/// 256 MiB (`tui/src/ide_context/ipc.rs:21`) — a number chosen never to refuse. We prefer a
/// bound that refuses.
pub const MAX_INBOUND_MESSAGE_BYTES: usize = 1024 * 1024;

/// Bound on transient handshake threads in flight at once (spec §2.1).
///
/// PROVENANCE: Chrome and Firefox cap parallel HTTP/1.1 connections per origin at 6, so a
/// loading SPA opens at most 6; 64 admits ten such clients at once while bounding the
/// transient thread count.
pub const MAX_PENDING_HANDSHAKES: usize = 64;

/// How many times a CLI that lost the daemon-start race re-probes the registry before
/// giving up (spec §6.5, §8.3).
///
/// PROVENANCE: NONE. An invented bound, flagged as such following `MAX_STEPS_PER_TURN`'s
/// precedent (`crates/core/src/config.rs:48`). The principled bound is "one per racing
/// starter", which is unbounded in theory and two in practice. The principled *replacement*
/// is to make the lost-race path not consume an attempt at all, which needs the loser to
/// learn the winner's endpoint — see spec §16 Q5.
pub const DISCOVERY_ATTEMPTS: u32 = 3;

/// The daemon-side process exit code for "a daemon for this project already exists" (spec
/// §6.5 step 3).
///
/// PROVENANCE: jcode's own `EXIT_IDLE_TIMEOUT = 44`
/// (`crates/jcode-app-core/src/server.rs:648`) is the precedent for a daemon reporting a
/// *specific* lifecycle outcome through its exit code rather than through a string the
/// parent matches — which is what jcode does elsewhere and what spec §6.5 refuses to copy
/// (`socket.rs:380-434`). The value is arbitrary; being a distinct value is the point.
pub const EXIT_DAEMON_EXISTS: u8 = 44;

/// The longest slug (the canonical path with every `/` turned into `-`) a folder key may carry,
/// in bytes; a longer path keeps its last `KEY_SLUG_MAX_BYTES` bytes, the cut moved forward to a
/// UTF-8 character boundary (state-dir.md §2.1, `registry::key_for_cwd`).
///
/// PROVENANCE: filesystem name limits, not a peer default. The longest name derived from a key
/// is the registry's `<key>.json.tmp.<pid>` (gateway-crate.md §6.3). That is the slug + `-` + 16
/// hex digits + `.json.tmp.` + a pid of up to 7 digits (Linux `PID_MAX_LIMIT` is 4194304), or
/// slug + 34 bytes. The smallest name limit a supported home directory realistically sits on is
/// eCryptfs's 143 bytes (ext4 and APFS allow 255), so the slug may be at most 109 bytes. 96
/// leaves 13 bytes of slack for a future derived suffix. deepseek-harness cuts its project key at
/// 251 characters (`format.ts:168`), which fits only the 255-byte filesystems.
pub const KEY_SLUG_MAX_BYTES: usize = 96;

#[cfg(test)]
mod tests {
    /// A constant added to this file without a `PROVENANCE:` comment fails this test — the
    /// only way Global Constraint 8 is enforceable rather than aspirational. Reads this
    /// file's own source via `include_str!` rather than a fixture, so the check can never
    /// drift from what actually ships. A direct port of `crates/core/src/config.rs`'s
    /// `every_constant_has_a_provenance_comment` (`:115-158`), including its "checked at
    /// least N constants" guard.
    #[test]
    fn every_constant_has_a_provenance_comment() {
        let source = include_str!("config.rs");
        let lines: Vec<&str> = source.lines().collect();

        let mut constants_checked = 0;
        for (index, line) in lines.iter().enumerate() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("pub const") {
                continue;
            }
            constants_checked += 1;

            // Walk backward over the contiguous `///` doc-comment block immediately
            // preceding this constant — the block a reader would actually see attached to
            // it, not any `///` line anywhere earlier in the file.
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

            assert!(
                !doc_lines.is_empty(),
                "constant `{trimmed}` (line {}) has no doc comment at all",
                index + 1
            );
            assert!(
                doc_lines.iter().any(|doc| doc.contains("PROVENANCE:")),
                "constant `{trimmed}` (line {}) has no PROVENANCE: comment",
                index + 1
            );
        }

        // A guard against the test silently checking nothing if every `pub const` were
        // ever removed or renamed out from under the `starts_with` match above. This file
        // lands with exactly 11 constants in plan Task 1 (spec §11's table); a later task
        // may add more but must never end up with fewer.
        assert!(
            constants_checked >= 11,
            "expected at least 11 constants, found {constants_checked}"
        );
    }
}
