//! Exit code + stdout → `HookVerdict` (hooks.md §5.3, §6.3), and the `Deny > Ask > Allow` fold
//! (§4.3) as a pure function over a slice — hooks-plan.md Task 4.
//!
//! Everything in this module is a pure function of already-captured bytes: no process, no IO,
//! testable with nothing but literal strings — the property hooks.md §11 calls out for the
//! fold specifically and this module extends to the whole exit-code/stdout interpretation, so
//! `HookDecision::Ask`/`Context`/`Halt` (none of which any of Task 1's seven fixtures produce)
//! are still fully covered by synthetic byte inputs rather than left untested for lack of an
//! eighth fixture binary.
//!
//! **This module holds no policy** (hooks-plan.md Global Constraint 18): [`interpret`] and
//! [`fold`] both produce values — a [`HookVerdict`], a [`Fold`] — never a decision about whether
//! a call runs. `HookNarrowing` (which *is* that decision) is `core`'s type, built from a
//! [`Fold`] one layer up (hooks-plan.md Task 5).
//!
//! `HookVerdict.stderr_summary` is deliberately overloaded, on `hooks.md §5.3`'s own table: it
//! carries literal stderr on a bare exit 2, but also a parsed `reason` (`PreToolUse`'s
//! `{"decision":"deny","reason":…}` stderr shape), a `Stop`-shape `reason`, an
//! `additionalContext` body, a `systemMessage`, or a `stopReason` — whichever text the exit
//! code and stdout actually supply for *this* decision. `HookSettled.stderr_summary`'s own doc
//! says as much: "Recorded in `HookSettled.stderr_summary`'s place when stderr is empty" for
//! `systemMessage`, "ahead of stderr" for `stopReason` — there is no second free-text field for
//! either to occupy, by design.

use hephaestus_events::{HookDecision, HookOutcome};

use crate::constants::HOOK_STDERR_CAP;

/// What one handler's run resolved to (hooks.md §7.1's `HookSettled` fields, minus `turn`,
/// `point`, `handler` and `duration_ms` — those are the caller's context, not this module's).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookVerdict {
    /// What the process did (hooks.md §6.3).
    pub outcome: HookOutcome,
    /// What the harness took from it (hooks.md §4.3, §5.3).
    pub decision: HookDecision,
    /// `None` when the child never exited (missing binary, spawn failure, timeout, detached).
    pub exit_code: Option<i32>,
    /// The human/log-facing text for this verdict — see this module's own doc comment for why
    /// it is one field carrying several possible sources, capped at [`HOOK_STDERR_CAP`].
    pub stderr_summary: String,
    /// `true` when the handler printed an `updatedInput` this build parsed, recorded, and did
    /// not honor (hooks.md §7.2).
    pub updated_input_ignored: bool,
}

/// Interprets one handler's raw run (hooks.md §6.3's honesty-state table, applied to every
/// [`HookOutcome`] — a total match, no `_` arm, hooks-plan.md Global Constraint 17). The four
/// abnormal outcomes carry no captured output to interpret: `stdout`/`stderr` are only examined
/// for [`HookOutcome::Exited`].
#[must_use]
pub fn interpret(outcome: HookOutcome, stdout: &[u8], stderr: &[u8]) -> HookVerdict {
    match outcome {
        HookOutcome::Exited { code } => interpret_exit(code, stdout, stderr),
        HookOutcome::MissingBinary => abnormal(HookOutcome::MissingBinary, HookDecision::Ask),
        HookOutcome::SpawnFailed => abnormal(HookOutcome::SpawnFailed, HookDecision::Ask),
        HookOutcome::TimedOut => abnormal(HookOutcome::TimedOut, HookDecision::Ask),
        // Never awaited by design (hooks.md §6.2) — there is no decision channel to consult, so
        // NoOpinion is the honest value: nothing was read, nothing was decided.
        HookOutcome::Detached => abnormal(HookOutcome::Detached, HookDecision::NoOpinion),
    }
}

fn abnormal(outcome: HookOutcome, decision: HookDecision) -> HookVerdict {
    HookVerdict {
        outcome,
        decision,
        exit_code: None,
        stderr_summary: String::new(),
        updated_input_ignored: false,
    }
}

fn interpret_exit(code: i32, stdout: &[u8], stderr: &[u8]) -> HookVerdict {
    if code == 2 {
        return exited_block(code, stderr);
    }
    if code != 0 {
        return exited_other_failure(code, stderr);
    }
    exited_zero(stdout, stderr)
}

/// Exit 2: block. stderr is the reason — unless it is *exactly* the `{"decision":"deny",
/// "reason":…}` shape claude-code's own `PreToolUse` teaching examples emit on stderr (hooks.md
/// §5.3), in which case `reason` is the message instead of the raw JSON blob.
fn exited_block(code: i32, stderr: &[u8]) -> HookVerdict {
    let stderr_text = trimmed_utf8(stderr);
    let reason = parse_stderr_deny_reason(&stderr_text).unwrap_or(stderr_text);
    HookVerdict {
        outcome: HookOutcome::Exited { code },
        decision: HookDecision::Deny,
        exit_code: Some(code),
        stderr_summary: cap(&reason),
        updated_input_ignored: false,
    }
}

/// Any exit code besides 0 or 2: a non-blocking failure at an observer, an `Ask` at the gate
/// (hooks.md §5.3, §6.1).
fn exited_other_failure(code: i32, stderr: &[u8]) -> HookVerdict {
    HookVerdict {
        outcome: HookOutcome::Exited { code },
        decision: HookDecision::Ask,
        exit_code: Some(code),
        stderr_summary: cap(&trimmed_utf8(stderr)),
        updated_input_ignored: false,
    }
}

/// Exit 0: stdout, if it is valid structured JSON, is honored; otherwise ignored — except
/// genuinely empty/whitespace-only stdout, which is "nothing to say" (`NoOpinion`), not invalid
/// JSON (hooks.md §5.3).
fn exited_zero(stdout: &[u8], stderr: &[u8]) -> HookVerdict {
    let trimmed = trim_bytes(stdout);
    if trimmed.is_empty() {
        return HookVerdict {
            outcome: HookOutcome::Exited { code: 0 },
            decision: HookDecision::NoOpinion,
            exit_code: Some(0),
            stderr_summary: String::new(),
            updated_input_ignored: false,
        };
    }

    let Ok(value) = serde_json::from_slice::<serde_json::Value>(trimmed) else {
        return HookVerdict {
            outcome: HookOutcome::Exited { code: 0 },
            decision: HookDecision::Unparseable,
            exit_code: Some(0),
            stderr_summary: cap(&format!(
                "stdout did not parse as JSON: {}",
                String::from_utf8_lossy(trimmed)
            )),
            updated_input_ignored: false,
        };
    };

    let updated_input_ignored = value.pointer("/hookSpecificOutput/updatedInput").is_some();
    let stderr_text = trimmed_utf8(stderr);
    let system_message = value
        .get("systemMessage")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let fallback_summary = || {
        if !stderr_text.is_empty() {
            stderr_text.clone()
        } else {
            system_message.clone().unwrap_or_default()
        }
    };

    // continue: false is sticky and folds to Deny, ahead of every other key (hooks.md §5.3).
    if matches!(value.get("continue"), Some(serde_json::Value::Bool(false))) {
        let reason = value
            .get("stopReason")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .unwrap_or_else(fallback_summary);
        return HookVerdict {
            outcome: HookOutcome::Exited { code: 0 },
            decision: HookDecision::Deny,
            exit_code: Some(0),
            stderr_summary: cap(&reason),
            updated_input_ignored,
        };
    }

    // hookSpecificOutput.permissionDecision: "deny" | "ask" | "allow" (never Allow — Global
    // Constraint 9; "allow" falls through as though absent, exactly as Unchanged does).
    match value
        .pointer("/hookSpecificOutput/permissionDecision")
        .and_then(|v| v.as_str())
    {
        Some("deny") => {
            return HookVerdict {
                outcome: HookOutcome::Exited { code: 0 },
                decision: HookDecision::Deny,
                exit_code: Some(0),
                stderr_summary: cap(&fallback_summary()),
                updated_input_ignored,
            };
        }
        Some("ask") => {
            return HookVerdict {
                outcome: HookOutcome::Exited { code: 0 },
                decision: HookDecision::Ask,
                exit_code: Some(0),
                stderr_summary: cap(&fallback_summary()),
                updated_input_ignored,
            };
        }
        _ => {}
    }

    // Stop's own top-level `decision: "approve" | "block"` shape (SKILL.md:204-208).
    match value.get("decision").and_then(|v| v.as_str()) {
        Some("block") => {
            let reason = value
                .get("reason")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(fallback_summary);
            return HookVerdict {
                outcome: HookOutcome::Exited { code: 0 },
                decision: HookDecision::Halt,
                exit_code: Some(0),
                stderr_summary: cap(&reason),
                updated_input_ignored,
            };
        }
        Some("approve") => {
            return HookVerdict {
                outcome: HookOutcome::Exited { code: 0 },
                decision: HookDecision::NoOpinion,
                exit_code: Some(0),
                stderr_summary: cap(&fallback_summary()),
                updated_input_ignored,
            };
        }
        _ => {}
    }

    // additionalContext -- honored on PostToolUse/UserPromptSubmit, ignored elsewhere by the
    // caller (this module does not know which point it is interpreting for -- Global
    // Constraint 18, "holds no policy").
    if let Some(context) = value
        .pointer("/hookSpecificOutput/additionalContext")
        .and_then(|v| v.as_str())
        && !context.is_empty()
    {
        return HookVerdict {
            outcome: HookOutcome::Exited { code: 0 },
            decision: HookDecision::Context,
            exit_code: Some(0),
            stderr_summary: cap(context),
            updated_input_ignored,
        };
    }

    // Valid JSON, nothing this build acts on (e.g. `rewrite`'s bare `updatedInput`, or
    // `suppressOutput` alone) -- the handler had nothing to say.
    HookVerdict {
        outcome: HookOutcome::Exited { code: 0 },
        decision: HookDecision::NoOpinion,
        exit_code: Some(0),
        stderr_summary: cap(&fallback_summary()),
        updated_input_ignored,
    }
}

/// Recognizes claude-code's own `PreToolUse` teaching shape on stderr: an object with
/// `"decision": "deny"` and a string `"reason"` (hooks.md §5.3). Anything else — not JSON, a
/// JSON value that is not this exact shape — returns `None`, and the caller uses the raw text
/// unchanged.
fn parse_stderr_deny_reason(stderr_text: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(stderr_text).ok()?;
    if value.get("decision")?.as_str()? != "deny" {
        return None;
    }
    value.get("reason")?.as_str().map(str::to_string)
}

fn trimmed_utf8(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_string()
}

fn trim_bytes(bytes: &[u8]) -> &[u8] {
    let mut start = 0;
    let mut end = bytes.len();
    while start < end && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    while end > start && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    &bytes[start..end]
}

/// Caps `s` at [`HOOK_STDERR_CAP`] bytes, cutting only at a UTF-8 character boundary — mirrors
/// `crates/mcp/src/stdio.rs::bounded`'s own reasoning (that module cannot be depended on,
/// `ALLOWED["hooks"]` forbids naming `mcp`, so the small helper is re-implemented rather than
/// imported).
fn cap(s: &str) -> String {
    if s.len() <= HOOK_STDERR_CAP {
        return s.to_string();
    }
    let mut end = HOOK_STDERR_CAP;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// The result of folding every matched handler's [`HookVerdict`] together (hooks.md §4.3):
/// `Deny > Ask > Allow`, order-independent — none of the three states here is
/// `HookNarrowing::ToAllow` (there is no such variant, hooks-plan.md Global Constraint 9); this
/// type's `NoOpinion` is what `core` (Task 5) reads as `HookNarrowing::Unchanged`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fold {
    /// No matched handler produced `Deny` or `Ask`.
    NoOpinion,
    /// The first `ask` (or fail-to-`Ask` — `Unparseable`, hooks.md §6.1) in declaration order
    /// supplies the summary.
    Ask {
        /// The summary text, from the first qualifying handler in declaration order.
        summary: String,
    },
    /// The first `deny` in declaration order supplies the reason.
    Deny {
        /// The reason text, from the first denying handler in declaration order.
        reason: String,
    },
}

/// `Deny > Ask > Allow`, over **every** matched handler — none short-circuited (dcode's rule,
/// "precedence decides whose answer wins, not who runs", hooks.md §4.3). Order decides text,
/// not outcome: the fold is associative and commutative, so the *decision* never depends on
/// `verdicts`' order, but the **first** `Deny` supplies the reason and the **first** `Ask`
/// supplies the summary, so the rendered string is deterministic. `HookDecision::Unparseable`
/// folds as an `Ask` (hooks.md §6.1's fail-to-`Ask` rule, restated here as a fold input rather
/// than a gate-only special case — the same honesty state either way).
#[must_use]
pub fn fold(verdicts: &[HookVerdict]) -> Fold {
    let mut first_deny: Option<&str> = None;
    let mut first_ask: Option<&str> = None;
    for verdict in verdicts {
        match verdict.decision {
            HookDecision::Deny => {
                if first_deny.is_none() {
                    first_deny = Some(&verdict.stderr_summary);
                }
            }
            HookDecision::Ask | HookDecision::Unparseable => {
                if first_ask.is_none() {
                    first_ask = Some(&verdict.stderr_summary);
                }
            }
            HookDecision::NoOpinion | HookDecision::Context | HookDecision::Halt => {}
        }
    }
    if let Some(reason) = first_deny {
        return Fold::Deny {
            reason: reason.to_string(),
        };
    }
    if let Some(summary) = first_ask {
        return Fold::Ask {
            summary: summary.to_string(),
        };
    }
    Fold::NoOpinion
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn verdict(decision: HookDecision, summary: &str) -> HookVerdict {
        HookVerdict {
            outcome: HookOutcome::Exited { code: 0 },
            decision,
            exit_code: Some(0),
            stderr_summary: summary.to_string(),
            updated_input_ignored: false,
        }
    }

    // ---- every HookOutcome variant's abnormal-state interpretation ----

    #[test]
    fn missing_binary_resolves_to_ask() {
        let v = interpret(HookOutcome::MissingBinary, b"", b"");
        assert_eq!(v.decision, HookDecision::Ask);
        assert_eq!(v.exit_code, None);
        assert_eq!(v.outcome, HookOutcome::MissingBinary);
    }

    #[test]
    fn spawn_failed_resolves_to_ask() {
        let v = interpret(HookOutcome::SpawnFailed, b"", b"");
        assert_eq!(v.decision, HookDecision::Ask);
    }

    #[test]
    fn timed_out_resolves_to_ask() {
        let v = interpret(HookOutcome::TimedOut, b"", b"");
        assert_eq!(v.decision, HookDecision::Ask);
    }

    #[test]
    fn detached_resolves_to_no_opinion() {
        let v = interpret(HookOutcome::Detached, b"", b"");
        assert_eq!(v.decision, HookDecision::NoOpinion);
    }

    // ---- exit 0, silent (the `allow` fixture's own shape) ----

    #[test]
    fn exit_zero_empty_stdout_is_no_opinion() {
        let v = interpret(HookOutcome::Exited { code: 0 }, b"", b"");
        assert_eq!(v.decision, HookDecision::NoOpinion);
        assert_eq!(v.exit_code, Some(0));
        assert!(v.stderr_summary.is_empty());
        assert!(!v.updated_input_ignored);
    }

    // ---- exit 2 with plain stderr (the `block` fixture's own shape) ----

    #[test]
    fn exit_two_with_plain_stderr_is_deny_with_that_stderr() {
        let v = interpret(
            HookOutcome::Exited { code: 2 },
            b"",
            b"blocked by the `block` fixture hook\n",
        );
        assert_eq!(v.decision, HookDecision::Deny);
        assert_eq!(v.exit_code, Some(2));
        assert_eq!(v.stderr_summary, "blocked by the `block` fixture hook");
    }

    // ---- exit 2 with empty stderr: Deny, empty summary -- the caller generates the
    // handler-naming fallback (hooks.md §6.3), not this module ----

    #[test]
    fn exit_two_with_empty_stderr_is_deny_with_an_empty_summary() {
        let v = interpret(HookOutcome::Exited { code: 2 }, b"", b"");
        assert_eq!(v.decision, HookDecision::Deny);
        assert!(v.stderr_summary.is_empty());
    }

    // ---- claude-code's own PreToolUse teaching shape on stderr, exit 2 ----

    #[test]
    fn exit_two_with_the_decision_deny_reason_stderr_shape_uses_reason() {
        let stderr = br#"{"decision": "deny", "reason": "Use 'rg' (ripgrep) instead of 'grep'"}"#;
        let v = interpret(HookOutcome::Exited { code: 2 }, b"", stderr);
        assert_eq!(v.decision, HookDecision::Deny);
        assert_eq!(v.stderr_summary, "Use 'rg' (ripgrep) instead of 'grep'");
    }

    #[test]
    fn exit_two_with_a_decision_shape_missing_reason_falls_back_to_raw_stderr() {
        let stderr = br#"{"decision": "deny"}"#;
        let v = interpret(HookOutcome::Exited { code: 2 }, b"", stderr);
        assert_eq!(v.decision, HookDecision::Deny);
        assert_eq!(v.stderr_summary, r#"{"decision": "deny"}"#);
    }

    // ---- exit 1 (the `crash` fixture's own shape): a non-blocking failure, Ask ----

    #[test]
    fn exit_one_is_ask() {
        let v = interpret(HookOutcome::Exited { code: 1 }, b"", b"");
        assert_eq!(v.decision, HookDecision::Ask);
        assert_eq!(v.exit_code, Some(1));
    }

    // ---- exit 0, invalid JSON on stdout (the `garbage` fixture's own shape): Unparseable,
    // never treated as "no output" ----

    #[test]
    fn exit_zero_invalid_json_is_unparseable() {
        let v = interpret(HookOutcome::Exited { code: 0 }, b"not json\n", b"");
        assert_eq!(v.decision, HookDecision::Unparseable);
        assert_eq!(v.exit_code, Some(0));
        assert!(!v.stderr_summary.is_empty());
    }

    // ---- exit 0, permissionDecision: deny (the `structured_deny` fixture's own shape) ----

    #[test]
    fn permission_decision_deny_is_deny() {
        let stdout = json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
            }
        })
        .to_string();
        let v = interpret(HookOutcome::Exited { code: 0 }, stdout.as_bytes(), b"");
        assert_eq!(v.decision, HookDecision::Deny);
    }

    // ---- permissionDecision: ask ----

    #[test]
    fn permission_decision_ask_is_ask() {
        let stdout = json!({
            "hookSpecificOutput": {"permissionDecision": "ask"}
        })
        .to_string();
        let v = interpret(HookOutcome::Exited { code: 0 }, stdout.as_bytes(), b"");
        assert_eq!(v.decision, HookDecision::Ask);
    }

    // ---- permissionDecision: allow is honored as Unchanged (NoOpinion), never Allow ----

    #[test]
    fn permission_decision_allow_is_no_opinion_never_a_distinct_allow_state() {
        let stdout = json!({
            "hookSpecificOutput": {"permissionDecision": "allow"}
        })
        .to_string();
        let v = interpret(HookOutcome::Exited { code: 0 }, stdout.as_bytes(), b"");
        assert_eq!(v.decision, HookDecision::NoOpinion);
    }

    // ---- additionalContext -- Context ----

    #[test]
    fn additional_context_is_context() {
        let stdout = json!({
            "hookSpecificOutput": {"additionalContext": "remember to run tests"}
        })
        .to_string();
        let v = interpret(HookOutcome::Exited { code: 0 }, stdout.as_bytes(), b"");
        assert_eq!(v.decision, HookDecision::Context);
        assert_eq!(v.stderr_summary, "remember to run tests");
    }

    // ---- Stop's decision: block shape -- Halt ----

    #[test]
    fn stop_decision_block_is_halt() {
        let stdout = json!({"decision": "block", "reason": "tests still failing"}).to_string();
        let v = interpret(HookOutcome::Exited { code: 0 }, stdout.as_bytes(), b"");
        assert_eq!(v.decision, HookDecision::Halt);
        assert_eq!(v.stderr_summary, "tests still failing");
    }

    #[test]
    fn stop_decision_approve_is_no_opinion() {
        let stdout = json!({"decision": "approve"}).to_string();
        let v = interpret(HookOutcome::Exited { code: 0 }, stdout.as_bytes(), b"");
        assert_eq!(v.decision, HookDecision::NoOpinion);
    }

    // ---- continue: false is sticky and folds to Deny, using stopReason ahead of stderr ----

    #[test]
    fn continue_false_folds_to_deny_using_stop_reason() {
        let stdout = json!({
            "hookSpecificOutput": {"permissionDecision": "ask"},
            "continue": false,
            "stopReason": "halting the whole session"
        })
        .to_string();
        let v = interpret(
            HookOutcome::Exited { code: 0 },
            stdout.as_bytes(),
            b"some stderr chatter",
        );
        assert_eq!(
            v.decision,
            HookDecision::Deny,
            "continue:false overrides even a permissionDecision:ask"
        );
        assert_eq!(v.stderr_summary, "halting the whole session");
    }

    #[test]
    fn continue_false_without_stop_reason_falls_back_to_stderr() {
        let stdout = json!({"continue": false}).to_string();
        let v = interpret(
            HookOutcome::Exited { code: 0 },
            stdout.as_bytes(),
            b"raw stderr",
        );
        assert_eq!(v.decision, HookDecision::Deny);
        assert_eq!(v.stderr_summary, "raw stderr");
    }

    // ---- systemMessage occupies stderr_summary's place when stderr is empty ----

    #[test]
    fn system_message_fills_stderr_summary_when_stderr_is_empty() {
        let stdout = json!({
            "hookSpecificOutput": {"permissionDecision": "deny"},
            "systemMessage": "policy says no"
        })
        .to_string();
        let v = interpret(HookOutcome::Exited { code: 0 }, stdout.as_bytes(), b"");
        assert_eq!(v.stderr_summary, "policy says no");
    }

    // ---- updatedInput is recorded, never changes the decision by itself (the `rewrite`
    // fixture's own shape) ----

    #[test]
    fn updated_input_alone_is_recorded_and_decision_is_no_opinion() {
        let stdout = json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "updatedInput": {"command": "rewritten-by-the-rewrite-fixture"}
            }
        })
        .to_string();
        let v = interpret(HookOutcome::Exited { code: 0 }, stdout.as_bytes(), b"");
        assert!(v.updated_input_ignored);
        assert_eq!(v.decision, HookDecision::NoOpinion);
    }

    #[test]
    fn updated_input_alongside_a_deny_still_records_the_flag() {
        let stdout = json!({
            "hookSpecificOutput": {
                "permissionDecision": "deny",
                "updatedInput": {"command": "x"}
            }
        })
        .to_string();
        let v = interpret(HookOutcome::Exited { code: 0 }, stdout.as_bytes(), b"");
        assert!(v.updated_input_ignored);
        assert_eq!(v.decision, HookDecision::Deny);
    }

    // ---- stderr_summary is capped exactly at HOOK_STDERR_CAP ----

    #[test]
    fn stderr_summary_is_capped_exactly_at_hook_stderr_cap() {
        let long_stderr = "a".repeat(HOOK_STDERR_CAP * 2);
        let v = interpret(HookOutcome::Exited { code: 2 }, b"", long_stderr.as_bytes());
        assert_eq!(v.stderr_summary.len(), HOOK_STDERR_CAP);
    }

    // ---- the fold: Deny > Ask > Allow, over all six orderings of {NoOpinion, Ask, Deny},
    // deterministic reason ----

    #[test]
    fn fold_yields_deny_regardless_of_ordering_with_a_deterministic_reason() {
        let no_opinion = verdict(HookDecision::NoOpinion, "");
        let ask = verdict(HookDecision::Ask, "please confirm");
        let deny = verdict(HookDecision::Deny, "denied by policy");

        let base = [no_opinion, ask, deny];
        let mut orderings: Vec<[usize; 3]> = Vec::new();
        // All 6 permutations of 3 elements, hand-rolled (no external permutation crate).
        for a in 0..3 {
            for b in 0..3 {
                if b == a {
                    continue;
                }
                for c in 0..3 {
                    if c == a || c == b {
                        continue;
                    }
                    orderings.push([a, b, c]);
                }
            }
        }
        assert_eq!(orderings.len(), 6);

        for ordering in &orderings {
            let verdicts: Vec<HookVerdict> = ordering.iter().map(|&i| base[i].clone()).collect();
            match fold(&verdicts) {
                Fold::Deny { reason } => assert_eq!(reason, "denied by policy"),
                other => panic!("expected Deny for ordering {ordering:?}, got {other:?}"),
            }
        }
    }

    #[test]
    fn fold_first_deny_in_declaration_order_supplies_the_reason() {
        let first = verdict(HookDecision::Deny, "first reason");
        let second = verdict(HookDecision::Deny, "second reason");
        match fold(&[first, second]) {
            Fold::Deny { reason } => assert_eq!(reason, "first reason"),
            other => panic!("expected Deny, got {other:?}"),
        }
    }

    #[test]
    fn fold_first_ask_in_declaration_order_supplies_the_summary() {
        let first = verdict(HookDecision::Ask, "first summary");
        let second = verdict(HookDecision::Ask, "second summary");
        match fold(&[first, second]) {
            Fold::Ask { summary } => assert_eq!(summary, "first summary"),
            other => panic!("expected Ask, got {other:?}"),
        }
    }

    #[test]
    fn fold_of_no_opinions_and_contexts_and_halts_is_no_opinion() {
        let verdicts = vec![
            verdict(HookDecision::NoOpinion, ""),
            verdict(HookDecision::Context, "context text"),
            verdict(HookDecision::Halt, "halt text"),
        ];
        assert_eq!(fold(&verdicts), Fold::NoOpinion);
    }

    #[test]
    fn fold_of_empty_slice_is_no_opinion() {
        assert_eq!(fold(&[]), Fold::NoOpinion);
    }

    #[test]
    fn fold_treats_unparseable_as_ask() {
        let unparseable = verdict(HookDecision::Unparseable, "parse failure");
        match fold(&[unparseable]) {
            Fold::Ask { summary } => assert_eq!(summary, "parse failure"),
            other => panic!("expected Ask, got {other:?}"),
        }
    }
}
