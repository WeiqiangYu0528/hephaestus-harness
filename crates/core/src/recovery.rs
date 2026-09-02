//! Recovery: the `ErrorClass` → `Recovery` ladder, its budgets, and the three provider
//! anomalies only `core` can absorb (core spec §8).
//!
//! `core` is the ONLY crate that may decide a `Recovery` (spec §8.1): `providers` deliberately
//! has no `From<ProviderError> for HarnessError` — [`hephaestus_providers::ProviderError::into_harness_error`]
//! requires the decision first, so an error can never be logged before `core` has decided what
//! it did about it. This module is that decision, plus the backoff math it feeds, plus the two
//! provider-dialect anomalies (§8.3, §8.4) and the truncated-batch pairing (§8.3, carry-forward
//! 1) that only `core` — sitting between the wire and the log — is positioned to normalize.

use std::time::Duration;

use hephaestus_events::{
    ContentBlock, ErrorClass, EventBody, JournalEvent, Recovery, Seq, StepId, StopReason,
    SurfaceEvent, SyntheticReason, ToolCallRef, ToolOutcome, ToolResult,
};

use crate::config::{MAX_ATTEMPTS_PER_STEP, RETRY_BASE_DELAY, RETRY_MAX_DELAY};
use crate::sink::{Clock, EventSink, SinkError};

/// The attempt (1-indexed, matching `JournalEvent::RetryScheduled::attempt`'s own convention)
/// at which the transient ladder first leaves `Retry` and tries a different provider.
const ROTATE_AT_ATTEMPT: u32 = MAX_ATTEMPTS_PER_STEP + 1;
/// The attempt at which the transient ladder gives up on every provider and falls back to a
/// lesser capability, one step past [`ROTATE_AT_ATTEMPT`].
const FALLBACK_AT_ATTEMPT: u32 = MAX_ATTEMPTS_PER_STEP + 2;

/// Human-readable detail for a `ContextOverflow` abort — compaction.md §2.5: `attempt == 1`
/// climbs to `Recovery::Compress` instead (`turn.rs`'s `run_step_with_recovery`, the
/// `Recovery::Compress` arm), so this detail is now reached only at `attempt == 2`, after a
/// `Compress` that ran and did not free enough room. Exposed so the caller building the
/// eventual `HarnessError`/`RecoveryApplied` message names what happened explicitly, rather
/// than logging a generic "gave up" that reads as silently dropping history — the `Abort` arm
/// is still reachable, so the string still needs to be true, just for a different reason than
/// before this task (compaction-plan.md Task 8): the compaction that ran and did not free
/// enough, not an absence of compaction.
pub const CONTEXT_OVERFLOW_ABORT_DETAIL: &str = "context overflow: the compaction that ran did not free enough room (or none was available), \
     so the turn aborts rather than silently dropping history";

/// `ErrorClass` → `Recovery`: core's central taxonomy (spec §8.1). `core` is the only crate that
/// may decide this.
///
/// Exhaustive match, deliberately with **no `_` arm** — a thirteenth `ErrorClass` variant must
/// fail to compile here, not silently fall through to some default. `attempt` is 1-indexed,
/// counting from 1 (the same convention `JournalEvent::RetryScheduled::attempt` already
/// documents), and names the attempt that JUST failed — the one `recovery_for` is now deciding
/// what to do about.
///
/// The v1 ladder (spec §8.1):
/// - `RateLimit` / `Overloaded` / `Timeout` / `Transport` (the four transient classes): `Retry`
///   for every attempt within [`MAX_ATTEMPTS_PER_STEP`], then one `Rotate` (try a different
///   provider/credential), then one `FallBack` (a lesser capability), then `Abort`.
/// - `Auth`: never retried in place (a repeat of the same request against the same credential
///   cannot succeed) — `Rotate` once, on the theory a different credential may work, then
///   `Abort`.
/// - `ContextOverflow`: `Recovery::Compress` at `attempt == 1` — compact to the retained tail
///   and re-issue the same step once (compaction.md §2.5, §0.2's fourth ruling, a scope
///   addition beyond M1/M2, compaction-plan.md Task 8) — then `Recovery::Abort` thereafter, the
///   same two-rung shape `Auth` uses below. See [`CONTEXT_OVERFLOW_ABORT_DETAIL`] for the
///   message a caller should log alongside the `attempt == 2` `Abort`.
/// - `InvalidRequest` / `ProviderRefusal` / `Internal`: `Abort` — retrying a malformed request,
///   a policy refusal, or an internal bug just spends money on the same failure.
/// - `ToolFailure` / `SandboxDenied` / `ApprovalDenied`: spec §8.1 marks these "not provider
///   errors; they become tool results" (§6) — a tool's own `ToolOutcome::Failed`/`Synthetic`,
///   never a `HarnessError` this ladder acts on. They are mapped to `Abort` here only so the
///   match stays total: nothing in `core` is expected to ever call `recovery_for` with one of
///   these, and `Abort` is the least-wrong answer if it ever happened (never silently retrying
///   something that was never a transport-level failure to begin with).
pub fn recovery_for(class: ErrorClass, attempt: u32) -> Recovery {
    match class {
        ErrorClass::RateLimit
        | ErrorClass::Overloaded
        | ErrorClass::Timeout
        | ErrorClass::Transport => {
            if attempt <= MAX_ATTEMPTS_PER_STEP {
                Recovery::Retry
            } else if attempt == ROTATE_AT_ATTEMPT {
                Recovery::Rotate
            } else if attempt == FALLBACK_AT_ATTEMPT {
                Recovery::FallBack
            } else {
                Recovery::Abort
            }
        }
        ErrorClass::Auth => {
            if attempt <= 1 {
                Recovery::Rotate
            } else {
                Recovery::Abort
            }
        }
        ErrorClass::ContextOverflow => {
            if attempt <= 1 {
                Recovery::Compress
            } else {
                Recovery::Abort
            }
        }
        ErrorClass::InvalidRequest | ErrorClass::ProviderRefusal | ErrorClass::Internal => {
            Recovery::Abort
        }
        ErrorClass::ToolFailure | ErrorClass::SandboxDenied | ErrorClass::ApprovalDenied => {
            // Nothing in `core` calls `recovery_for` with one of these today (they become
            // tool results, never a `HarnessError` this ladder acts on — see the doc above).
            // Loud in dev/tests so a future miswiring that DOES route one here is caught
            // immediately; graceful (`Abort`, the least-wrong answer) in release rather than
            // panicking a real turn over what would then be a diagnosability nicety, not a
            // correctness one.
            debug_assert!(
                false,
                "recovery_for received a non-provider ErrorClass: {class:?}"
            );
            Recovery::Abort
        }
    }
}

/// How long to wait before the next attempt (spec §8.2).
///
/// `retry_after_ms` — when the provider supplied one — ALWAYS wins over the computed backoff,
/// even over [`RETRY_MAX_DELAY`]'s cap: it is data the provider measured about its own state,
/// not a tuned constant, and a provider asking for 60s gets 60s. Absent, the delay is
/// exponential: `RETRY_BASE_DELAY * 2^(attempt-1)`, clamped at `RETRY_MAX_DELAY`.
pub fn backoff(attempt: u32, retry_after_ms: Option<u64>) -> Duration {
    if let Some(ms) = retry_after_ms {
        return Duration::from_millis(ms);
    }
    let exponent = attempt.saturating_sub(1);
    // `checked_shl` rather than `1u32 << exponent`: a shift amount >= 32 is what an
    // attempt count runaway would produce, and that must saturate, never panic. The eventual
    // `Duration::saturating_mul` below saturates too, so this never overflows into a wrapped
    // (i.e. short) delay.
    let multiplier = 1u32.checked_shl(exponent).unwrap_or(u32::MAX);
    RETRY_BASE_DELAY
        .saturating_mul(multiplier)
        .min(RETRY_MAX_DELAY)
}

/// Detects the empty/keepalive-only 200 (spec §8.4): a `Finished` that produced zero content
/// blocks and zero tool calls, ending the model's turn normally (`StopReason::EndTurn`) as if it
/// had said something.
///
/// Providers spec §9.6 item 7: this surfaces as `Err(Transport)` on Anthropic but as
/// `Ok(Finished { EndTurn, usage: None })` on OpenAI. `core` normalizes the OpenAI shape into
/// the same `ErrorClass::Transport` classification Anthropic already reports (via
/// [`recovery_for`]), so the retry ladder is written once and behaves identically across
/// dialects — the two anomalous shapes become indistinguishable to the ladder. Restricted to
/// `StopReason::EndTurn` deliberately: a legitimate `MaxTokens` stop with no content or calls
/// (the model ran out of room before producing anything) is a different, already-handled case
/// (spec §4's `TurnEndReason` mapping), not this anomaly — conflating the two would retry a
/// token-budget exhaustion as if it were a transport hiccup.
pub fn is_empty_response(
    content: &[ContentBlock],
    calls: &[ToolCallRef],
    stop: StopReason,
) -> bool {
    content.is_empty() && calls.is_empty() && stop == StopReason::EndTurn
}

/// Voids a truncated batch (spec §8.3, carry-forward 1): on
/// `ProviderEvent::ToolBatchInvalidated { reason: LengthStop }`, for **every** call the
/// `AssistantMessage` declared, appends `ToolCallSkipped { TruncatedBatch }` then
/// `ToolResult { Synthetic { TruncatedBatch } }` at its declared slot — restoring Global
/// Constraint 6 (paired results) for the batch `step.rs`'s own `run_step` deliberately leaves
/// unanswered (its module doc: "Task 7 owns the rest").
///
/// Voids the WHOLE batch, not just the calls whose arguments were actually cut short: streamed
/// tool-call arguments can be valid-but-incomplete, so no call in a truncated message can be
/// trusted, and `SyntheticReason::TruncatedBatch` is named for the batch rather than the
/// arguments for exactly this reason (events §3.1) — in a three-call message where only the
/// third call's arguments were truncated, the first two still carry this reason.
///
/// `calls` must already be in slot order (as `AssistantMessage.calls` and `StepOutcome.calls`
/// both guarantee); this function does not re-sort, so the returned `Seq`s land in the same
/// per-call order: this call's skip, then this call's result, then the next call's skip, and so
/// on.
///
/// Appended via [`EventSink::append_batch`] in ONE call, not one `append` per event: a mid-loop
/// `SinkError::Invariant` on a per-item append would leave a DURABLE partial pairing — some
/// calls skipped-and-paired, a later one with only its `ToolCallSkipped` and no `ToolResult` —
/// which fails `validate()` (a Global Constraint 6 violation persisted by a bug in `core`
/// itself). `append_batch` is all-or-nothing on `Invariant` (spec §3.1/§8.1), and it applies
/// drafts to its trial clone in slice order, so building this exact interleaving — this call's
/// skip immediately before this call's result — and handing it over as one `Vec` preserves the
/// same ordering the old per-item loop produced (a `ToolCallSkipped` opens the call via
/// `Effect::OpenCall`, so its `ToolResult` is never an `OrphanResult`).
pub fn void_batch(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    step: StepId,
    calls: &[ToolCallRef],
) -> Result<Vec<Seq>, SinkError> {
    let mut drafts = Vec::with_capacity(calls.len() * 2);
    for call in calls {
        drafts.push((
            clock.now(),
            EventBody::Journal(JournalEvent::ToolCallSkipped {
                call: call.id.clone(),
                step,
                slot: call.slot,
                reason: SyntheticReason::TruncatedBatch,
            }),
        ));
        drafts.push((
            clock.now(),
            EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
                call: call.id.clone(),
                step,
                slot: call.slot,
                outcome: ToolOutcome::Synthetic {
                    reason: SyntheticReason::TruncatedBatch,
                    message: "batch discarded: length stop".to_string(),
                },
            })),
        ));
    }
    sink.append_batch(&drafts)
}

#[cfg(test)]
mod tests {
    use super::*;

    use hephaestus_events::{
        AppendError, AssistantMessage, Preamble, SessionId, SystemPrompt, Timestamp, ToolCallId,
    };
    use hephaestus_providers::ProviderError;

    use crate::sink::{FixedClock, MemorySink};

    // ---- fixtures ----

    fn call_ref(id: &str, slot: u16, name: &str) -> ToolCallRef {
        ToolCallRef {
            id: ToolCallId::new(id),
            slot,
            name: name.to_string(),
            args: serde_json::json!({}),
        }
    }

    fn sink_with_preamble() -> MemorySink {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("you are a helpful agent".to_string()),
                tools: vec![],
            })),
        )
        .unwrap();
        sink
    }

    /// A log with a `Preamble`, an open `step`, and an `AssistantMessage` declaring `calls` —
    /// the full precondition `void_batch`'s `ToolResult` append needs to avoid `OrphanResult`
    /// (`events::validate`), matching `AssistantMessage.calls` slot-for-slot.
    fn sink_with_declared_calls(step: StepId, calls: &[ToolCallRef]) -> MemorySink {
        let mut sink = sink_with_preamble();
        sink.append(
            Timestamp(0),
            EventBody::Journal(JournalEvent::StepStarted { step }),
        )
        .unwrap();
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                step,
                content: vec![],
                calls: calls.to_vec(),
                stop_reason: StopReason::MaxTokens,
                source_deltas: vec![],
            })),
        )
        .unwrap();
        sink
    }

    fn provider_error(class: ErrorClass) -> ProviderError {
        ProviderError {
            class,
            provider: "anthropic".to_string(),
            message: "boom".to_string(),
            status: None,
            retry_after_ms: None,
        }
    }

    // ---- 1: transient_classes_climb_the_ladder ----

    #[test]
    fn transient_classes_climb_the_ladder() {
        let transient = [
            ErrorClass::RateLimit,
            ErrorClass::Overloaded,
            ErrorClass::Timeout,
            ErrorClass::Transport,
        ];
        for class in transient {
            assert_eq!(
                recovery_for(class, 1),
                Recovery::Retry,
                "{class:?} attempt 1"
            );
            assert_eq!(
                recovery_for(class, 2),
                Recovery::Retry,
                "{class:?} attempt 2"
            );
            assert_eq!(
                recovery_for(class, 3),
                Recovery::Retry,
                "{class:?} attempt 3"
            );
            assert_eq!(
                recovery_for(class, 4),
                Recovery::Rotate,
                "{class:?} attempt 4"
            );
            assert_eq!(
                recovery_for(class, 5),
                Recovery::FallBack,
                "{class:?} attempt 5"
            );
            assert_eq!(
                recovery_for(class, 6),
                Recovery::Abort,
                "{class:?} attempt 6"
            );
            assert_eq!(
                recovery_for(class, 100),
                Recovery::Abort,
                "{class:?} stays Abort past the ladder"
            );
        }
    }

    // ---- 2: auth_never_retries_in_place ----

    #[test]
    fn auth_never_retries_in_place() {
        assert_eq!(recovery_for(ErrorClass::Auth, 1), Recovery::Rotate);
        assert_ne!(recovery_for(ErrorClass::Auth, 1), Recovery::Retry);
        assert_eq!(recovery_for(ErrorClass::Auth, 2), Recovery::Abort);
    }

    // ---- 3: context_overflow_aborts_with_a_reason ----

    #[test]
    fn context_overflow_aborts_with_a_reason() {
        // compaction.md §2.5: one compaction attempt per step (`attempt == 1` ->
        // `Compress`), then the ladder gives up exactly as it did before this task —
        // `auth_never_retries_in_place`'s own two-rung shape, beside this test.
        assert_eq!(
            recovery_for(ErrorClass::ContextOverflow, 1),
            Recovery::Compress
        );
        assert_eq!(
            recovery_for(ErrorClass::ContextOverflow, 2),
            Recovery::Abort
        );
        assert!(
            CONTEXT_OVERFLOW_ABORT_DETAIL.contains("compaction"),
            "the logged detail must still name compaction — now the compaction that ran and \
             did not free enough, not an absence: {CONTEXT_OVERFLOW_ABORT_DETAIL}"
        );
    }

    // ---- 4: retry_after_beats_backoff ----

    #[test]
    fn retry_after_beats_backoff() {
        // Wins over the computed 2s at attempt 1.
        assert_eq!(backoff(1, Some(30_000)), Duration::from_millis(30_000));
        // Wins even over the 30s RETRY_MAX_DELAY cap: a provider asking for 60s gets 60s.
        assert_eq!(backoff(1, Some(60_000)), Duration::from_millis(60_000));
        assert_eq!(backoff(5, Some(60_000)), Duration::from_millis(60_000));
    }

    // ---- 5: backoff_is_exponential_and_capped ----

    #[test]
    fn backoff_is_exponential_and_capped() {
        assert_eq!(backoff(1, None), Duration::from_secs(2));
        assert_eq!(backoff(2, None), Duration::from_secs(4));
        assert_eq!(backoff(3, None), Duration::from_secs(8));
        assert_eq!(backoff(4, None), Duration::from_secs(16));
        // 2 * 2^4 = 32s, clamped at RETRY_MAX_DELAY (30s).
        assert_eq!(backoff(5, None), Duration::from_secs(30));
        assert_eq!(backoff(20, None), Duration::from_secs(30));
    }

    // ---- 6: empty_response_is_detected_in_both_dialects ----

    #[test]
    fn empty_response_is_detected_in_both_dialects() {
        // OpenAI shape: Ok(Finished { EndTurn, usage: None }), no content, no calls — `core`
        // must classify this itself, since the provider never returned an `Err`.
        let openai_empty = is_empty_response(&[], &[], StopReason::EndTurn);
        assert!(openai_empty);
        let openai_recovery = recovery_for(ErrorClass::Transport, 1);

        // Anthropic shape: the provider already reported `Err(Transport)`.
        let anthropic_recovery = recovery_for(provider_error(ErrorClass::Transport).class, 1);

        assert_eq!(openai_recovery, Recovery::Retry);
        assert_eq!(
            openai_recovery, anthropic_recovery,
            "both dialects must be indistinguishable to the ladder"
        );
    }

    // ---- 7: content_bearing_finish_is_not_empty ----

    #[test]
    fn content_bearing_finish_is_not_empty() {
        let content = vec![ContentBlock::text("done")];
        assert!(!is_empty_response(&content, &[], StopReason::EndTurn));
    }

    // ---- 8: void_batch_pairs_every_call ----

    #[test]
    fn void_batch_pairs_every_call() {
        let step = StepId::new(0, 0);
        let calls = vec![
            call_ref("t0", 0, "read"),
            call_ref("t1", 1, "bash"),
            call_ref("t2", 2, "write"),
        ];
        let mut sink = sink_with_declared_calls(step, &calls);
        let clock = FixedClock::new(0);

        let seqs = void_batch(&mut sink, &clock, step, &calls).unwrap();
        assert_eq!(seqs.len(), 6, "3 calls x (skip + result)");

        let skipped: Vec<(ToolCallId, u16)> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::ToolCallSkipped {
                    call, slot, reason, ..
                }) => {
                    assert_eq!(*reason, SyntheticReason::TruncatedBatch);
                    Some((call.clone(), *slot))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            skipped,
            vec![
                (ToolCallId::new("t0"), 0),
                (ToolCallId::new("t1"), 1),
                (ToolCallId::new("t2"), 2),
            ]
        );

        let results: Vec<(ToolCallId, u16, ToolOutcome)> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::ToolResult(r)) => {
                    Some((r.call.clone(), r.slot, r.outcome.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), 3);
        for (call, slot, outcome) in &results {
            assert!(matches!(
                outcome,
                ToolOutcome::Synthetic {
                    reason: SyntheticReason::TruncatedBatch,
                    ..
                }
            ));
            let expected_slot = match call.as_str() {
                "t0" => 0,
                "t1" => 1,
                "t2" => 2,
                other => panic!("unexpected call {other}"),
            };
            assert_eq!(*slot, expected_slot);
        }

        assert_eq!(hephaestus_events::validate(sink.log()), Ok(()));
    }

    // ---- 9: void_batch_covers_complete_arguments_too ----

    #[test]
    fn void_batch_covers_complete_arguments_too() {
        // Only the third call's arguments were (hypothetically) truncated; `void_batch` has no
        // way to know that — and must not try to — so all three still carry `TruncatedBatch`.
        let step = StepId::new(0, 0);
        let calls = vec![
            call_ref("t0", 0, "read"),
            call_ref("t1", 1, "read"),
            call_ref("t2", 2, "read"),
        ];
        let mut sink = sink_with_declared_calls(step, &calls);
        let clock = FixedClock::new(0);

        void_batch(&mut sink, &clock, step, &calls).unwrap();

        let reasons: Vec<SyntheticReason> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::ToolResult(r)) => match &r.outcome {
                    ToolOutcome::Synthetic { reason, .. } => Some(*reason),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(reasons.len(), 3);
        assert!(
            reasons
                .iter()
                .all(|r| *r == SyntheticReason::TruncatedBatch),
            "every call is voided, not just the one whose arguments were actually cut: {reasons:?}"
        );
    }

    // ---- 9b: void_batch_failure_is_atomic ----

    #[test]
    fn void_batch_failure_is_atomic() {
        // `t1` is already answered for real before `void_batch` runs — a hostile precondition
        // (this never happens on the real call path) engineered only to make the SECOND call's
        // draft fail, so drafts before it in the batch (`t0`'s skip AND result) have already
        // succeeded against the trial clone by the time the failure lands. If `void_batch` still
        // appended per-item, `t0`'s skip+result would already be durable at that point; via
        // `append_batch` they must not be.
        let step = StepId::new(0, 0);
        let calls = vec![call_ref("t0", 0, "read"), call_ref("t1", 1, "bash")];
        let mut sink = sink_with_declared_calls(step, &calls);
        let clock = FixedClock::new(0);

        sink.append(
            Timestamp(0),
            EventBody::Journal(JournalEvent::ToolCallDispatched {
                call: ToolCallId::new("t1"),
                step,
                slot: 1,
                name: "bash".to_string(),
                args: serde_json::json!({}),
            }),
        )
        .unwrap();
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
                call: ToolCallId::new("t1"),
                step,
                slot: 1,
                outcome: ToolOutcome::Ok {
                    content: vec![ContentBlock::text("already answered")],
                },
            })),
        )
        .unwrap();

        let before_len = sink.log().len();
        let before_next_seq = sink.log().next_seq();

        let err = void_batch(&mut sink, &clock, step, &calls).unwrap_err();
        assert!(
            matches!(
                err,
                SinkError::Invariant(AppendError::DuplicateResult { .. })
            ),
            "expected t1's already-real result to collide: {err:?}"
        );

        // Nothing from the batch leaked, including `t0`'s skip+result, which — inside
        // `append_batch`'s trial clone — succeeded before `t1`'s draft failed.
        assert_eq!(sink.log().len(), before_len);
        assert_eq!(sink.log().next_seq(), before_next_seq);
        let skipped_t0 = sink.log().events().iter().any(|e| {
            matches!(
                &e.body,
                EventBody::Journal(JournalEvent::ToolCallSkipped { call, .. })
                    if *call == ToolCallId::new("t0")
            )
        });
        assert!(
            !skipped_t0,
            "t0's ToolCallSkipped must not be durable when a LATER draft in the same batch fails"
        );
    }

    // ---- 10: errors_are_logged_with_their_recovery ----

    #[test]
    fn errors_are_logged_with_their_recovery() {
        let step = StepId::new(0, 0);
        let mut sink = sink_with_preamble();
        sink.append(
            Timestamp(0),
            EventBody::Journal(JournalEvent::StepStarted { step }),
        )
        .unwrap();
        let clock = FixedClock::new(0);

        let recovery = recovery_for(ErrorClass::RateLimit, 1);
        assert_eq!(recovery, Recovery::Retry);
        let harness_error = provider_error(ErrorClass::RateLimit).into_harness_error(recovery);

        sink.append(
            clock.now(),
            EventBody::Journal(JournalEvent::RequestFailed {
                step,
                error: harness_error.clone(),
            }),
        )
        .unwrap();
        sink.append(
            clock.now(),
            EventBody::Journal(JournalEvent::ErrorOccurred {
                error: harness_error.clone(),
            }),
        )
        .unwrap();

        let logged_recoveries: Vec<Recovery> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::RequestFailed { error, .. }) => {
                    Some(error.recovery)
                }
                EventBody::Journal(JournalEvent::ErrorOccurred { error }) => Some(error.recovery),
                _ => None,
            })
            .collect();
        assert_eq!(logged_recoveries, vec![Recovery::Retry, Recovery::Retry]);
    }

    // ---- 11: tool_class_errors_are_loud_in_debug_graceful_in_release ----

    #[test]
    fn tool_class_errors_are_loud_in_debug_graceful_in_release() {
        // Nothing in `core` is expected to call `recovery_for` with one of these three
        // (spec §8.1: they become tool results, never a `HarnessError` this ladder acts on).
        // The `debug_assert` makes a future miswiring loud under `cargo test`/dev builds;
        // release must still fall through to `Abort` rather than panicking a real turn.
        let tool_classes = [
            ErrorClass::ToolFailure,
            ErrorClass::SandboxDenied,
            ErrorClass::ApprovalDenied,
        ];
        for class in tool_classes {
            let result = std::panic::catch_unwind(|| recovery_for(class, 1));
            if cfg!(debug_assertions) {
                assert!(
                    result.is_err(),
                    "{class:?} must trip the debug_assert in a debug build"
                );
            } else {
                assert_eq!(
                    result.unwrap(),
                    Recovery::Abort,
                    "{class:?} must still return the least-wrong answer in release"
                );
            }
        }
    }

    // ---- acceptance: no `_` arm on ErrorClass (documented, checked by inspection) ----
    //
    // There is no runtime test that can prove a match has no `_` arm — the compiler is the
    // enforcement mechanism. `recovery_for`'s own match above has no `_` arm; adding a
    // thirteenth `ErrorClass` variant without updating it is, by construction, a compile
    // error, which is the acceptance criterion this comment documents rather than tests.
}
