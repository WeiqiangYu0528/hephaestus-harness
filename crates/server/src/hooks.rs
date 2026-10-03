//! `ServerToolHooks` — `core::ToolHooks` over `hephaestus_hooks` (docs/design/hooks.md §4.2,
//! §9; hooks-plan.md Task 10), plus the free functions that run and log a configured `hooks.json`
//! at every point: seven of the eleven through this trait, and the three `dispatch.rs` dispatches
//! directly (`UserPromptSubmit`, `SessionStart`, `SessionEnd`) through the SAME two functions
//! below, over a temporary [`crate::dispatch::StoreSink`] built for exactly that one call — one
//! execution/logging path for all ten awaited-or-detached points, never two.
//!
//! `PostCompact`, the eleventh, is a third body on `ServerCompactionHooks::after`
//! (`crates/server/src/dispatch.rs`, compaction.md §8.5, binding) — it already receives a
//! `&mut dyn EventSink`/`&dyn CoreClock` from that trait's own signature, so it calls
//! [`dispatch_awaited`] directly too, with no wrapper of its own.
//!
//! # What this module is not
//!
//! **Not a policy** (hooks-plan.md Global Constraint 18, mcp.md §6.6's one-check rule one
//! subsystem over): [`ServerToolHooks::pre_tool_use`] only ever NARROWS a `PolicyDecision` —
//! [`HookNarrowing`] has no `ToAllow` variant, so nothing here can widen a call toward `Allow`.
//!
//! **Not a second implementor of `CompactionHooks`** (compaction.md:1198-1200, binding): the
//! `PostCompact` call site is a body appended to `ServerCompactionHooks::after`, not a struct
//! defined in this file.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use hephaestus_core::sink::{Clock, EventSink, SinkError};
use hephaestus_core::{HookNarrowing, ToolHooks};
use hephaestus_events::{
    ApprovalDecision, ChildOutcome, ContentBlock, EventBody, HookDecision, HookPoint, JournalEvent,
    SessionId, StepId, ToolCallId, ToolCallRef, ToolOutcome, TurnId,
};
use hephaestus_hooks::config::HookConfig;
use hephaestus_hooks::constants::HOOK_TIMEOUT_DEFAULT;
use hephaestus_hooks::runner::{DetachedReaper, DetachedSpawn, run, spawn_detached};
use hephaestus_hooks::verdict::{Fold, HookVerdict, fold, interpret};
use hephaestus_hooks::{names, payload};

/// `core::ToolHooks` over a session's configured `hooks.json` (hooks.md §4.2's ruling), holding
/// the turn-scoped facts a hook payload needs — `session`/`cwd` never change mid-turn — plus
/// shares of the two pieces of state that DO outlive one turn: the loaded config itself
/// (`config`, reloaded only when `Server::set_hooks` is called again) and the daemon-lifetime
/// detached-child reaper (`reaper`, hooks.md §6.2). `Arc`/`Arc<Mutex<_>>`, not `Rc`/
/// `Rc<RefCell<_>>`: `Server` as a whole is moved into a dedicated OS thread per connection
/// (`transport.rs`'s `scope.spawn`/`std::thread::spawn`), so every field of it — this one
/// included — must be `Send`, which `Rc` never is.
///
/// Constructed and handed in by `dispatch_submit_turn`, the same shape `ServerCompactionHooks`
/// already has: a plain, non-`Arc` struct built fresh per turn, holding `Arc` shares of the
/// state that must survive the turn.
pub(crate) struct ServerToolHooks {
    pub(crate) config: Arc<HookConfig>,
    pub(crate) session: SessionId,
    pub(crate) cwd: String,
    pub(crate) reaper: Arc<Mutex<DetachedReaper>>,
}

impl ToolHooks for ServerToolHooks {
    fn pre_tool_use(
        &mut self,
        sink: &mut dyn EventSink,
        clock: &dyn Clock,
        call: &ToolCallRef,
        _cwd: &std::path::Path,
        step: StepId,
    ) -> Result<HookNarrowing, SinkError> {
        let wire_name = names::wire_tool_name(&call.name);
        let payload =
            payload::pre_tool_use(self.session.as_str(), &self.cwd, wire_name, &call.args);
        let verdicts = dispatch_awaited(
            sink,
            clock,
            &self.config,
            HookPoint::PreToolUse,
            Some(step.turn),
            Some(wire_name),
            &payload,
        )?;
        Ok(match fold(&verdicts) {
            Fold::NoOpinion => HookNarrowing::Unchanged,
            Fold::Ask { summary } => HookNarrowing::ToAsk { summary },
            Fold::Deny { reason } => HookNarrowing::ToDeny { reason },
        })
    }

    fn post_tool_use(
        &mut self,
        sink: &mut dyn EventSink,
        clock: &dyn Clock,
        call: &ToolCallRef,
        outcome: &ToolOutcome,
        at: StepId,
    ) -> Result<Vec<ContentBlock>, SinkError> {
        let wire_name = names::wire_tool_name(&call.name);
        // `ToolOutcome` derives `Serialize` (events-crate.md's wire-type discipline); this is
        // the one place that serialization is read as a plain JSON value rather than framed on
        // the wire, and it never fails for a type with no non-serializable field.
        let tool_response = serde_json::to_value(outcome).unwrap_or(serde_json::Value::Null);
        let payload = payload::post_tool_use(
            self.session.as_str(),
            &self.cwd,
            wire_name,
            &call.args,
            &tool_response,
        );
        let verdicts = dispatch_awaited(
            sink,
            clock,
            &self.config,
            HookPoint::PostToolUse,
            Some(at.turn),
            Some(wire_name),
            &payload,
        )?;
        Ok(context_blocks(verdicts))
    }

    fn stop(
        &mut self,
        sink: &mut dyn EventSink,
        clock: &dyn Clock,
        turn: TurnId,
        stop_hook_active: bool,
    ) -> Result<Option<Vec<ContentBlock>>, SinkError> {
        let payload = payload::stop(self.session.as_str(), &self.cwd, stop_hook_active);
        let verdicts = dispatch_awaited(
            sink,
            clock,
            &self.config,
            HookPoint::Stop,
            Some(turn),
            None,
            &payload,
        )?;
        // hooks.md §5.3: the `Stop`-only `decision: "block"` shape is the ONLY thing this point
        // acts on — the first `Halt` in declaration order, mirroring `fold`'s own "first
        // supplies the text" rule for `Deny`/`Ask`. Every other decision a `Stop` handler might
        // answer (`Deny`/`Ask`/`Context`/`Unparseable`) has no meaning at this point and is
        // logged (via `HookSettled`, already appended by `dispatch_awaited`) but not acted on —
        // the same "ignored elsewhere with a named `HookSettled` record" rule hooks.md §5.3
        // states for `additionalContext`.
        Ok(verdicts
            .into_iter()
            .find(|v| v.decision == HookDecision::Halt)
            .map(|v| {
                vec![ContentBlock::Text {
                    text: v.stderr_summary,
                }]
            }))
    }

    fn on_approval_requested(
        &mut self,
        sink: &mut dyn EventSink,
        clock: &dyn Clock,
        _call: &ToolCallRef,
        summary: &str,
        step: StepId,
    ) -> Result<(), SinkError> {
        let payload = payload::notification(self.session.as_str(), &self.cwd, summary);
        dispatch_detached(
            sink,
            clock,
            &self.config,
            HookPoint::Notification,
            Some(step.turn),
            &payload,
            &self.reaper,
        )
    }

    fn on_approval_decided(
        &mut self,
        sink: &mut dyn EventSink,
        clock: &dyn Clock,
        call: &ToolCallRef,
        decision: ApprovalDecision,
        step: StepId,
    ) -> Result<(), SinkError> {
        let wire_name = names::wire_tool_name(&call.name);
        let payload = payload::approval_decided(
            self.session.as_str(),
            &self.cwd,
            wire_name,
            approval_decision_text(decision),
        );
        dispatch_detached(
            sink,
            clock,
            &self.config,
            HookPoint::ApprovalDecided,
            Some(step.turn),
            &payload,
            &self.reaper,
        )
    }

    fn on_subagent_start(
        &mut self,
        sink: &mut dyn EventSink,
        clock: &dyn Clock,
        child: &SessionId,
        _call: &ToolCallId,
        step: StepId,
    ) -> Result<(), SinkError> {
        let payload = payload::subagent_start(self.session.as_str(), &self.cwd, child.as_str());
        dispatch_detached(
            sink,
            clock,
            &self.config,
            HookPoint::SubagentStart,
            Some(step.turn),
            &payload,
            &self.reaper,
        )
    }

    fn on_subagent_stop(
        &mut self,
        sink: &mut dyn EventSink,
        clock: &dyn Clock,
        child: &SessionId,
        outcome: &ChildOutcome,
        step: StepId,
    ) -> Result<(), SinkError> {
        let payload = payload::subagent_stop(
            self.session.as_str(),
            &self.cwd,
            child.as_str(),
            child_outcome_text(outcome),
        );
        dispatch_detached(
            sink,
            clock,
            &self.config,
            HookPoint::SubagentStop,
            Some(step.turn),
            &payload,
            &self.reaper,
        )
    }

    fn gates_pre_tool_use(&self) -> bool {
        !self.config.handlers_for(HookPoint::PreToolUse).is_empty()
    }
}

/// `PostToolUse`'s own decision->context extraction, factored out because
/// `ServerToolHooks::post_tool_use` is the one caller and the fold above it (`Deny`/`Ask`) does
/// not apply here — `PostToolUse` cannot block (hooks.md §3.1's table), so every verdict that
/// is not `Context` is simply logged and otherwise ignored, in declaration order.
fn context_blocks(verdicts: Vec<HookVerdict>) -> Vec<ContentBlock> {
    verdicts
        .into_iter()
        .filter(|v| v.decision == HookDecision::Context)
        .map(|v| ContentBlock::Text {
            text: v.stderr_summary,
        })
        .collect()
}

/// `ApprovalDecision` -> wire text for `ApprovalDecided`'s `decision` field (hooks.md §5.2). No
/// claude-code counterpart to copy spelling from (hooks.md §3.1: `ApprovalDecided` is named
/// after the journal event it carries, not after a foreign vocabulary), so this crate picks its
/// own — recorded here rather than left implicit, since a hook author has to read it somewhere.
fn approval_decision_text(decision: ApprovalDecision) -> &'static str {
    match decision {
        ApprovalDecision::AllowOnce => "allow_once",
        ApprovalDecision::AllowAlways => "allow_always",
        ApprovalDecision::Deny => "deny",
        ApprovalDecision::Cancelled => "cancelled",
        ApprovalDecision::TimedOut => "timed_out",
    }
}

/// `ChildOutcome` -> wire text for `SubagentStop`'s `outcome` field (hooks.md §5.2) — matches
/// `payload::subagent_stop`'s own doctest literal (`"completed"`).
fn child_outcome_text(outcome: &ChildOutcome) -> &'static str {
    match outcome {
        ChildOutcome::Completed => "completed",
        ChildOutcome::Failed => "failed",
        ChildOutcome::Aborted => "aborted",
    }
}

/// Runs every handler configured at `point`, filtered by `wire_tool_name` when `Some` (the
/// matcher only means anything for `PreToolUse`/`PostToolUse`, hooks.md §5.1 — every other
/// point's handlers all run unconditionally, `None` here), in declaration order, awaited —
/// blocking on `hephaestus_hooks::runner::run`, exactly as hooks.md §9's dispatch-thread IO
/// entry says. One `HookInvoked` immediately before the call, one `HookSettled` immediately
/// after (hooks.md §7.1) — a defect if either append fails partway (the caller sees the
/// `SinkError` and the turn already stops there, the same "an append failure is terminal, not
/// retried" rule every other `EventSink` caller in this crate follows).
///
/// The ONE execution path every awaited point (`PreToolUse`, `PostToolUse`, `UserPromptSubmit`,
/// `Stop`, `SessionStart`, `PostCompact`) shares — six of the eleven points, over one function.
pub(crate) fn dispatch_awaited(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    config: &HookConfig,
    point: HookPoint,
    turn: Option<TurnId>,
    wire_tool_name: Option<&str>,
    payload: &serde_json::Value,
) -> Result<Vec<HookVerdict>, SinkError> {
    let mut verdicts = Vec::new();
    for handler in config.handlers_for(point) {
        if let Some(name) = wire_tool_name
            && !handler.matcher.matches(name)
        {
            continue;
        }
        sink.append(
            clock.now(),
            EventBody::Journal(JournalEvent::HookInvoked {
                turn,
                point,
                handler: handler.id.clone(),
                matcher: handler.matcher_text.clone(),
            }),
        )?;
        let timeout = handler.timeout.unwrap_or(HOOK_TIMEOUT_DEFAULT);
        let result = run(&handler.argv, payload, timeout);
        let verdict = interpret(result.outcome, &result.stdout, &result.stderr);
        sink.append(
            clock.now(),
            EventBody::Journal(JournalEvent::HookSettled {
                turn,
                point,
                handler: handler.id.clone(),
                outcome: verdict.outcome,
                decision: verdict.decision,
                exit_code: verdict.exit_code,
                stderr_summary: verdict.stderr_summary.clone(),
                updated_input_ignored: verdict.updated_input_ignored,
                duration_ms: u64::try_from(result.duration.as_millis()).unwrap_or(u64::MAX),
            }),
        )?;
        verdicts.push(verdict);
    }
    Ok(verdicts)
}

/// Runs every handler configured at `point`, detached — spawned and never awaited (hooks.md
/// §6.2), tracked in `reaper` so it is still reaped even though nothing here waits on it
/// (hooks-plan.md Global Constraint 21). `reaper.reap()` runs first, opportunistically —
/// "`HookRunner` ... `try_wait`s every [detached child] at every subsequent hook dispatch and
/// at session close" (hooks.md §6.2) — so a long-lived daemon's tracked list never grows
/// unbounded just because nothing else happened to call `reap` directly.
///
/// The ONE execution path every detached point (`Notification`, `ApprovalDecided`, `SessionEnd`,
/// `SubagentStart`, `SubagentStop`) shares — the other five of the eleven, over one function.
pub(crate) fn dispatch_detached(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    config: &HookConfig,
    point: HookPoint,
    turn: Option<TurnId>,
    payload: &serde_json::Value,
    reaper: &Arc<Mutex<DetachedReaper>>,
) -> Result<(), SinkError> {
    reaper.lock().expect("hook reaper mutex poisoned").reap();
    for handler in config.handlers_for(point) {
        sink.append(
            clock.now(),
            EventBody::Journal(JournalEvent::HookInvoked {
                turn,
                point,
                handler: handler.id.clone(),
                matcher: handler.matcher_text.clone(),
            }),
        )?;
        let started = Instant::now();
        let verdict = match spawn_detached(&handler.argv, payload) {
            DetachedSpawn::Started { child, .. } => {
                reaper
                    .lock()
                    .expect("hook reaper mutex poisoned")
                    .track(child);
                interpret(hephaestus_events::HookOutcome::Detached, &[], &[])
            }
            DetachedSpawn::Failed(outcome) => interpret(outcome, &[], &[]),
        };
        sink.append(
            clock.now(),
            EventBody::Journal(JournalEvent::HookSettled {
                turn,
                point,
                handler: handler.id.clone(),
                outcome: verdict.outcome,
                decision: verdict.decision,
                exit_code: verdict.exit_code,
                stderr_summary: verdict.stderr_summary.clone(),
                updated_input_ignored: verdict.updated_input_ignored,
                duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            }),
        )?;
    }
    Ok(())
}

/// `content`'s `Text` blocks, joined, for `UserPromptSubmit`'s `prompt`/`user_prompt` fields
/// (hooks.md §5.2) — a submitted turn's content is a `Vec<ContentBlock>` (text, and possibly
/// images), and a hook payload wants one string. `Thinking`/`Image` blocks contribute nothing
/// (a submitted turn carries no `Thinking` block in practice, and an `Image` has no text form);
/// dropping them silently here is no different from what every hook in the corpus already does
/// with a field it cannot use.
pub(crate) fn prompt_text_of(content: &[ContentBlock]) -> String {
    content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_core::{CatalogFeatures, catalog_with, config::TASK_TOOL_NAME};

    // ---- the tool-name partition test (hooks.md §5.4): every entry of
    // catalog_with(ALL features) plus core's `task` is in exactly one of MAPPED/PASS_THROUGH.
    // `websearch` is config-gated like the MCP pair, so a partition over `catalog()` or over
    // `mcp: true` alone would never see it: every feature is on here. ----

    #[test]
    fn every_advertisable_tool_is_in_exactly_one_of_mapped_or_pass_through() {
        let mut names: Vec<String> = catalog_with(CatalogFeatures {
            mcp: true,
            websearch: true,
        })
        .iter()
        .map(|tool| tool.name().to_string())
        .collect();
        names.push(TASK_TOOL_NAME.to_string());

        for name in &names {
            let in_mapped = names::MAPPED.iter().any(|(heph, _)| heph == name);
            let in_pass_through = names::PASS_THROUGH.contains(&name.as_str());
            assert!(
                in_mapped ^ in_pass_through,
                "{name} must be in exactly one of MAPPED/PASS_THROUGH, found MAPPED={in_mapped} \
                 PASS_THROUGH={in_pass_through}"
            );
        }

        // The other direction: nothing in either table names a tool the catalog does not have
        // (a stale entry would otherwise pass the loop above silently).
        for (heph, _wire) in names::MAPPED {
            assert!(
                names.iter().any(|n| n == heph),
                "MAPPED names {heph}, which is not in the real catalog + task"
            );
        }
        for pass_through in names::PASS_THROUGH {
            assert!(
                names.iter().any(|n| n == pass_through),
                "PASS_THROUGH names {pass_through}, which is not in the real catalog + task"
            );
        }
    }

    // ---- prompt_text_of: Text blocks joined, Image/Thinking dropped ----

    #[test]
    fn prompt_text_of_joins_text_blocks_and_drops_the_rest() {
        let content = vec![
            ContentBlock::Text {
                text: "fix the bug".to_string(),
            },
            ContentBlock::Thinking {
                text: "hmm".to_string(),
                signature: None,
            },
        ];
        assert_eq!(prompt_text_of(&content), "fix the bug");
    }

    #[test]
    fn prompt_text_of_an_empty_slice_is_empty() {
        assert_eq!(prompt_text_of(&[]), "");
    }

    // ---- approval_decision_text / child_outcome_text: every variant maps to something
    // non-empty and distinct ----

    #[test]
    fn approval_decision_text_is_distinct_for_every_variant() {
        let all = [
            ApprovalDecision::AllowOnce,
            ApprovalDecision::AllowAlways,
            ApprovalDecision::Deny,
            ApprovalDecision::Cancelled,
            ApprovalDecision::TimedOut,
        ];
        let mut texts: Vec<&str> = all.iter().map(|d| approval_decision_text(*d)).collect();
        let before = texts.len();
        texts.sort_unstable();
        texts.dedup();
        assert_eq!(
            texts.len(),
            before,
            "every ApprovalDecision must map to a distinct string"
        );
    }

    #[test]
    fn child_outcome_text_is_distinct_for_every_variant() {
        let all = [
            ChildOutcome::Completed,
            ChildOutcome::Failed,
            ChildOutcome::Aborted,
        ];
        let mut texts: Vec<&str> = all.iter().map(child_outcome_text).collect();
        let before = texts.len();
        texts.sort_unstable();
        texts.dedup();
        assert_eq!(
            texts.len(),
            before,
            "every ChildOutcome must map to a distinct string"
        );
    }

    // ---- concurrent-turns-plan.md Task 1, audit #3: the `hook_reaper` guard-scope discipline
    // ----

    /// A detached handler's argv, targeting a `sleep`-shaped delay with no shell metacharacter
    /// (the argv splitter, hooks-plan.md Global Constraint 3, rejects those — this is a plain
    /// two-token `command`, not shell syntax).
    fn sleeping_handler(seconds: &str) -> serde_json::Value {
        serde_json::json!({ "type": "command", "command": format!("sleep {seconds}") })
    }

    fn write_notification_hooks_json(dir: &std::path::Path, seconds: &str) -> std::path::PathBuf {
        let path = dir.join("hooks.json");
        let value = serde_json::json!({
            "hooks": {
                "Notification": [
                    { "matcher": "*", "hooks": [sleeping_handler(seconds)] }
                ]
            }
        });
        std::fs::write(&path, serde_json::to_string_pretty(&value).unwrap())
            .expect("write hooks.json fixture");
        path
    }

    /// Proves the claim the doc comment on `Server.hook_reaper` makes about the RE ACHABLE path
    /// (`push` via `spawn_detached`+`track`, `try_wait` via `reap()`): `dispatch_detached` never
    /// blocks on a detached child's own runtime, however long that child takes to exit. A
    /// `Notification` handler that `sleep`s for 600ms is dispatched twice in a row — the second
    /// call's own `reap()` sweep runs while the first child is still alive, exercising
    /// `Child::try_wait`'s non-blocking `Ok(None)` arm under the SAME lock `track` used — and
    /// the whole test (two dispatches, well under the child's own 600ms) finishes in well under
    /// that budget, which it could not if either `push` or `try_wait` blocked on the child.
    #[test]
    fn hook_reaper_guard_is_never_held_across_a_blocking_wait_for_the_reachable_path() {
        let dir = std::env::temp_dir().join(format!(
            "heph-hookreaper-guard-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create fixture dir");
        let hooks_path = write_notification_hooks_json(&dir, "0.6");
        let (config, notices) =
            hephaestus_hooks::config::load(&hooks_path).expect("hooks.json fixture must load");
        assert!(
            notices.is_empty(),
            "a clean one-handler config loads with no notices: {notices:?}"
        );

        let reaper: Arc<Mutex<DetachedReaper>> = Arc::new(Mutex::new(DetachedReaper::new()));
        let mut sink = hephaestus_core::MemorySink::new(SessionId::new("s1"));
        let clock = hephaestus_core::FixedClock::new(0);
        let payload = serde_json::json!({});

        let started = Instant::now();
        dispatch_detached(
            &mut sink,
            &clock,
            &config,
            HookPoint::Notification,
            None,
            &payload,
            &reaper,
        )
        .expect("first dispatch appends cleanly");
        // `track` (the `push` half) must have returned without waiting for the 600ms child.
        assert!(
            started.elapsed() < std::time::Duration::from_millis(400),
            "dispatch_detached (push) took {:?}, longer than the 400ms budget — it appears to \
             have blocked on the detached child's own 600ms sleep instead of merely tracking it",
            started.elapsed()
        );

        let second_started = Instant::now();
        dispatch_detached(
            &mut sink,
            &clock,
            &config,
            HookPoint::Notification,
            None,
            &payload,
            &reaper,
        )
        .expect("second dispatch appends cleanly");
        // `reap()`'s `try_wait` sweep over the FIRST (still-running) child, plus `track`ing the
        // second, must also return without waiting for either child to exit.
        assert!(
            second_started.elapsed() < std::time::Duration::from_millis(400),
            "dispatch_detached (reap+push) took {:?}, longer than the 400ms budget — it appears \
             to have blocked on a still-running detached child instead of only `try_wait`ing it",
            second_started.elapsed()
        );

        assert_eq!(
            reaper.lock().unwrap().len(),
            2,
            "both children must still be tracked — neither exited yet at this point in the test"
        );

        // Cleanup / sanity: both children (600ms sleeps) really do finish and get reaped once
        // they actually exit, proving this test's timing budget was real slack, not a fixture
        // that never ran the handler at all.
        std::thread::sleep(std::time::Duration::from_millis(700));
        reaper.lock().unwrap().reap();
        assert!(
            reaper.lock().unwrap().is_empty(),
            "both children should be reaped once they have actually exited"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
