//! The eviction sequence: tools spec §7's seven steps, run in this exact order (core spec §7).
//!
//! The load-bearing fact is ordering, not any single step: the full [`ToolResult`] is appended
//! (step 2) BEFORE the size decision (step 3) — 3.4 requires the complete output durable in the
//! log, and eviction only ever changes what *projects* from it, never what was logged. The
//! `Shadow` replacement this module builds carries neither `call` nor an error flag —
//! `events::project` inherits both from the node it supersedes (surface.rs's own doc on
//! `ShadowReplacement::ToolResult`), which is how an oversized *failing* build still reads as
//! an error after eviction.

use std::path::{Path, PathBuf};

use hephaestus_events::{
    ContentBlock, EventBody, JournalEvent, Lane, Recovery, Seq, Shadow, ShadowCause, ShadowOp,
    ShadowReplacement, StepId, SurfaceEvent, SurfaceKey, ToolCallRef, ToolOutcome, ToolResult,
};
use hephaestus_tools::{Eviction, FsOperations, Tool, ToolFailure, ToolOutput, outcome};

use crate::config::{EVICTION_THRESHOLD_BYTES, PREVIEW_BUDGET, SessionConfig};
use crate::sink::{Clock, EventSink, SinkError};

/// Runs tools spec §7's seven steps for one tool call's result.
///
/// `result` is what `tool.execute(&ctx, call.args.clone())` already produced — this function
/// does not call `execute` itself, only `evicted_body` if eviction happens (step 6). Returns the
/// `Seq` of whichever event was appended last: the `ToolResult` (step 2) when the body is under
/// [`EVICTION_THRESHOLD_BYTES`], the `Shadow` (step 7) when it was evicted, or — degraded —
/// the step-2 `Seq` again when the body was oversized but the side-car preview file at step 4
/// could not be written (design §7's amendment: that write is non-fatal, since the full result
/// is already durable in the log by step 2; the degradation is logged as
/// `RecoveryApplied { FallBack }`, never as a `SinkError`). **When `tool.journal_mirror` returns
/// `Some` (docs/design/todo.md §4.4, todo-plan.md Task 4), step 2 mints TWO `Seq`s in one
/// `append_batch` instead of appending once — the `ToolResult`'s and, immediately after it, the
/// mirror's. The `Seq` steps 3-7 measure and (if evicted) supersede is always the `ToolResult`'s,
/// the first of the two, never the mirror's — so `evict_if_oversized` still targets the same
/// node it always has, and the contract above is otherwise unchanged: this function's own return
/// value is still "whichever event was appended last", which for a mirrored call under the
/// threshold is that same `ToolResult` `Seq` (the mirror sits beside it, not after it in the
/// steps this return value tracks), and for a mirrored call that gets evicted is still the
/// `Shadow`'s `Seq` at step 7, exactly as for an unmirrored call.**
// The eight parameters are the plan's own signature (core-crate-plan.md Task 5), reproducing
// tools spec §7 verbatim: each is a distinct seam (sink, clock, fs) or fact (cfg, tool, call,
// step, result) the sequence needs, not an accretion to trim.
#[allow(clippy::too_many_arguments)]
pub fn record_result(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    fs: &dyn FsOperations,
    cfg: &SessionConfig,
    tool: &dyn Tool,
    call: &ToolCallRef,
    step: StepId,
    result: Result<ToolOutput, ToolFailure>,
) -> Result<Seq, SinkError> {
    // Step 1 (tools §2): map into the outcome vocabulary. `outcome()` keeps only `body` and
    // discards `eviction_hint` (tool.rs's own doc on `outcome()`), so the hint must be read off
    // `result` before it is consumed here — step 6 is the only place that still needs it.
    //
    // The journal mirror (docs/design/todo.md §4.4, todo-plan.md Task 4) is read off the same
    // `Ok` branch for the identical reason: `Tool::journal_mirror` takes `&ToolOutput`, which
    // exists only here, before `outcome()` consumes `result` below. `core` never names `todo`
    // (Global Constraint 9) — this calls a generic `&dyn Tool` method that every tool but `Todo`
    // takes the `None` default for.
    let hint = result
        .as_ref()
        .ok()
        .and_then(|output| output.eviction_hint.clone());
    let mirror = result
        .as_ref()
        .ok()
        .and_then(|output| tool.journal_mirror(&call.args, output, &call.id));
    let tool_outcome = outcome(result);

    // Step 2 (events §3.1): append the FULL ToolResult — the entire body, never truncated —
    // before any size decision is made. This statement runs, and its `?` can only return once
    // the append has actually happened; the size check below is a separate, later statement.
    let key = SurfaceKey::node(step, Lane::Results, call.slot);
    let tool_result = ToolResult {
        call: call.id.clone(),
        step,
        slot: call.slot,
        outcome: tool_outcome,
    };
    let seq = match mirror {
        // todo.md §4.4: the mirror rides the SAME `append_batch` as the `ToolResult` — never
        // two separate `append`s — so the log can never hold an echo without its mirror (or a
        // mirror without its echo). `EventSink::append_batch` is "ALL OR NOTHING" on
        // `SinkError::Invariant` (`crate::sink::EventSink`'s own doc), which is what makes that
        // pairing true of the durable log rather than merely of the happy path. The returned
        // `Seq` is the `ToolResult`'s — the first draft — never the mirror's.
        Some(mirror_event) => {
            let drafts = [
                (
                    clock.now(),
                    EventBody::Surface(SurfaceEvent::ToolResult(tool_result.clone())),
                ),
                (clock.now(), EventBody::Journal(mirror_event)),
            ];
            let seqs = sink.append_batch(&drafts)?;
            *seqs
                .first()
                .expect("append_batch with two drafts mints two seqs or returns Err")
        }
        // Every other tool (Global Constraint 9's six, and any future tool that does not
        // override `journal_mirror`): the existing single-`append` path, unchanged byte for
        // byte.
        None => sink.append(
            clock.now(),
            EventBody::Surface(SurfaceEvent::ToolResult(tool_result.clone())),
        )?,
    };

    evict_if_oversized(
        sink,
        clock,
        fs,
        cfg,
        tool,
        call,
        step,
        key,
        seq,
        &tool_result.outcome,
        hint.as_ref(),
    )
}

/// Steps 3-7 of tools spec §7, given the `ToolOutcome` and `Seq` step 2 already appended.
///
/// Split out of [`record_result`] so the production Shadow-building logic (step 7) can be
/// driven directly by a `ToolOutcome` built by hand — Ruling B2's test
/// (`no_shadow_replacement_carries_an_image`, below) needs to hand this an `Image` block, and
/// `record_result`'s own signature can never do that this deep: `ToolOutput::body` is a plain
/// `String`, and `tools::outcome()` (called at step 1, above) always wraps it as a single
/// `Text` block. Going through `record_result` alone, an `Image` can never reach `outcome`
/// here — this function's own parameter is what closes that gap.
#[allow(clippy::too_many_arguments)]
fn evict_if_oversized(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    fs: &dyn FsOperations,
    cfg: &SessionConfig,
    tool: &dyn Tool,
    call: &ToolCallRef,
    step: StepId,
    key: SurfaceKey,
    seq: Seq,
    outcome: &ToolOutcome,
    hint: Option<&serde_json::Value>,
) -> Result<Seq, SinkError> {
    // Step 3: measure the body that was just logged — Ok's joined text, or Failed's message.
    // `Synthetic` never actually occurs here (`outcome()` only ever produces `Ok` or `Failed`
    // from a tool's `Result`), but is handled rather than wildcarded: this project matches
    // `ToolOutcome` exhaustively wherever it appears rather than relying on a `_` arm.
    let full = match outcome {
        ToolOutcome::Ok { content } => joined_text(content),
        ToolOutcome::Failed { message, .. } => message.clone(),
        ToolOutcome::Synthetic { message, .. } => message.clone(),
    };
    if full.len() < EVICTION_THRESHOLD_BYTES {
        return Ok(seq);
    }

    // Step 4: write the full body to the eviction directory.
    //
    // This write is NON-FATAL (design §7's amendment). `FsOperations` reports failures as
    // `io::Error`, not `SinkError` — and by the time this runs the full `ToolResult` is already
    // durably appended (step 2, above), so the event store — and the turn — is healthy. The
    // side-car preview file lives at `SessionConfig::eviction_dir`, which may sit on a different
    // volume than the database; its failure means only that the preview optimization cannot run.
    // So an `io::Error` here is caught, steps 5-7 are skipped (no `Shadow` is appended, so
    // nothing ever references the missing file), the degradation is logged as
    // `RecoveryApplied { FallBack, detail }` (§8.5's shape) naming the eviction directory and
    // the `io::Error`, and the step-2 `Seq` is returned as `Ok` — the full body still projects
    // inline for the rest of the turn. Only the EVENT-store appends in this function
    // (`sink.append`, both here and at steps 2/7) may still produce `SinkError`.
    let bytes = full.len() as u64;
    let path = eviction_path(&cfg.eviction_dir, step, call.slot);
    let write_result = fs
        .create_dir_all(&cfg.eviction_dir)
        .and_then(|()| fs.write_file_atomic(&path, full.as_bytes()));
    if let Err(err) = write_result {
        let detail = format!(
            "eviction preview write to {} failed: {err}",
            cfg.eviction_dir.display()
        );
        return sink
            .append(
                clock.now(),
                EventBody::Journal(JournalEvent::RecoveryApplied {
                    recovery: Recovery::FallBack,
                    detail,
                }),
            )
            .map(|_| seq);
    }
    let path_string = path.display().to_string();

    // Step 5: count tokens. Advisory only — see `estimate_tokens`'s own doc.
    let tokens = estimate_tokens(&full);

    // Step 6 (tools §2): build the preview via the tool's own `evicted_body`, handing back the
    // hint captured in step 1.
    let evicted = Eviction {
        path: path_string.clone(),
        bytes,
        tokens,
    };
    let body = tool.evicted_body(&call.args, &full, hint, &evicted, PREVIEW_BUDGET);

    // Step 7 (events §9.4): append the Shadow Supersede. Deliberately carries neither `call` nor
    // an error flag on the replacement — the projection inherits both from `key`'s original
    // `ToolResult` (`ShadowReplacement::ToolResult`'s own doc), which is what lets an oversized
    // *failing* build still read as an error after eviction.
    let shadow = Shadow {
        op: ShadowOp::Supersede { target: key },
        replacement: ShadowReplacement::ToolResult {
            content: vec![ContentBlock::text(body)],
        },
        cause: ShadowCause::OversizedOutput {
            path: path_string,
            bytes,
            tokens,
        },
    };
    sink.append(
        clock.now(),
        EventBody::Surface(SurfaceEvent::Shadow(shadow)),
    )
}

/// Rough token estimate: bytes/4. There is no tokenizer in the workspace, and adding one for a
/// preview notice would be the largest dependency in this crate; bytes/4 is the standard rough
/// approximation. Advisory only — it appears in a human-readable eviction notice, and must never
/// feed a budget decision (spec §7).
pub fn estimate_tokens(body: &str) -> u64 {
    (body.len() as u64) / 4
}

/// Concatenates every `Text` block's content, in order, skipping `Thinking` blocks — "Ok's
/// joined text" (spec §7 step 3). In practice `outcome()` always produces exactly one `Text`
/// block, but this does not assume that.
///
/// `pub(crate)` rather than private: `compaction::prune` (compaction-plan.md Task 6) reads the
/// same `NodeBody::ToolResult` content shape off a projected node and needs the identical
/// Text/Thinking/Image treatment this function already gives eviction's own bodies — a second
/// copy is how the two came to disagree about what counts as a result's "full text".
pub(crate) fn joined_text(content: &[ContentBlock]) -> String {
    content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            // An image is not evictable output (spec §2.7 row 2): it contributes no text to
            // the size decision, the same treatment `Thinking` already gets.
            ContentBlock::Thinking { .. } | ContentBlock::Image { .. } => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

/// The shared preview builder compaction.md §4.2 asks for: `PREVIEW_BUDGET` applied to
/// `hephaestus_tools::preview::head_tail`, and the ONE place in this crate that constructs a
/// preview from a raw body and an [`Eviction`] pointer. Step 6 above reaches it indirectly, via
/// `tool.evicted_body`'s own default implementation (which every tool but `grep` uses verbatim,
/// and which `grep` itself falls back to when its hint is absent) — `evicted_body`'s per-tool
/// dispatch is what lets `grep` render exact per-file match counts instead of a blind
/// head/tail excerpt, so eviction's own call site keeps going through the `Tool` trait rather
/// than this function directly. `compaction::prune` has no `Tool` to dispatch through (a
/// projected `Lane::Results` node carries no tool identity), so it calls this directly instead
/// of re-deriving `head_tail`'s notice/head/tail/budget arithmetic a second time — two preview
/// builders is how an evicted result and a pruned one would come to read differently
/// (compaction-plan.md Task 6).
pub(crate) fn build_preview(full: &str, evicted: &Eviction) -> String {
    hephaestus_tools::preview::head_tail(full, evicted, PREVIEW_BUDGET)
}

/// Deterministic per (step, slot): `(turn, step, slot)` is the result's own coordinate on the
/// surface (the same triple `SurfaceKey::node` uses, minus the lane), so repeated reads of the
/// same eviction agree on where the file lives. Harness-controlled, unlike `call.id` — which is
/// a provider-supplied opaque token this function never validates — so nothing here parses or
/// otherwise depends on untrusted input to build a filesystem path.
fn eviction_path(dir: &Path, step: StepId, slot: u16) -> PathBuf {
    dir.join(format!("{}-{}-{}.txt", step.turn.0, step.step, slot))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_events::{AppendError, BlobHash, NodeBody, SessionId, Timestamp, ToolCallId};
    use hephaestus_providers::RequestParams;
    use hephaestus_tools::{ResultView, ToolContext};

    use crate::sink::{FixedClock, MemorySink};

    // ---- fixtures ----

    /// `hephaestus_tools::testutil` is `pub(crate)` to that crate and unreachable from here;
    /// `LocalFsOperations` plus a real temp directory (prompt.rs's own pattern) keeps eviction's
    /// file-writing on the real seam rather than a hand-rolled fake of it.
    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("hephaestus-core-eviction-{label}-{pid}-{n}"));
            TempDir { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    /// A minimal `Tool` whose `evicted_body` is the default `head_tail` override. `execute` is
    /// never called by `record_result` (it takes an already-produced `Result`), so it is left
    /// unreachable rather than faked.
    struct StubTool;

    impl Tool for StubTool {
        fn name(&self) -> &'static str {
            "stub"
        }
        fn description(&self) -> &'static str {
            "a stub tool for eviction tests"
        }
        fn input_schema(&self) -> serde_json::Value {
            serde_json::json!({})
        }
        fn prompt_snippet(&self) -> &'static str {
            "stub"
        }
        fn execute(
            &self,
            _ctx: &ToolContext<'_>,
            _args: serde_json::Value,
        ) -> Result<ToolOutput, ToolFailure> {
            unreachable!("record_result never calls Tool::execute")
        }
        fn render_call(&self, _args: &serde_json::Value) -> String {
            String::new()
        }
        fn render_result(&self, _args: &serde_json::Value, _result: ResultView<'_>) -> String {
            String::new()
        }
    }

    /// `FsOperations` that fails `create_dir_all` and `write_file_atomic` with an injected
    /// `io::Error`, so step 4's write path can be exercised without touching a real filesystem
    /// at all. Mirrors `MemorySink::fail_next_with`'s "seam only a test can reach" shape;
    /// `hephaestus_tools::testutil::FailingFs` is `pub(crate)` to that crate and unreachable
    /// from here, same reason this module's `TempDir` above re-derives rather than reuses that
    /// crate's own copy.
    struct FailingFs;

    impl FsOperations for FailingFs {
        fn read_file(&self, _path: &Path) -> std::io::Result<Vec<u8>> {
            unreachable!("record_result never reads a file")
        }
        fn write_file_atomic(&self, _path: &Path, _bytes: &[u8]) -> std::io::Result<()> {
            Err(std::io::Error::other("injected failure: write_file_atomic"))
        }
        fn create_dir_all(&self, _path: &Path) -> std::io::Result<()> {
            Err(std::io::Error::other("injected failure: create_dir_all"))
        }
        fn stat(&self, _path: &Path) -> std::io::Result<hephaestus_tools::ops::FileMeta> {
            unreachable!("record_result never stats a file")
        }
        fn read_dir(&self, _path: &Path) -> std::io::Result<Vec<hephaestus_tools::ops::DirEntry>> {
            unreachable!("record_result never reads a directory")
        }
    }

    /// A `MemorySink` with its one `Preamble` already appended — every `ToolResult` append
    /// requires one to exist first (`AppendError::PreambleMissing`), and the eviction sequence
    /// is not the layer responsible for authoring it (`session::author_preamble` is).
    fn sink_with_preamble() -> MemorySink {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::Preamble(hephaestus_events::Preamble {
                system_prompt: hephaestus_events::SystemPrompt("test prompt".to_string()),
                tools: vec![],
            })),
        )
        .unwrap();
        sink
    }

    /// Appends the `ToolCallDispatched` `record_result`'s own `ToolResult` append requires:
    /// the log tracks `open_calls` from dispatch, and rejects a `ToolResult` for a call it
    /// never saw dispatched (`AppendError::UnknownCall`). Dispatching (and, later, pairing a
    /// result to a dispatch) is a different task's job (Task 6's `step.rs`/`dispatch.rs`); this
    /// helper exists only so eviction's own tests can satisfy that precondition directly.
    fn dispatch(sink: &mut MemorySink, clock: &FixedClock, call: &ToolCallRef, step: StepId) {
        sink.append(
            clock.now(),
            EventBody::Journal(hephaestus_events::JournalEvent::ToolCallDispatched {
                call: call.id.clone(),
                step,
                slot: call.slot,
                name: call.name.clone(),
                args: call.args.clone(),
            }),
        )
        .unwrap();
    }

    fn call_ref(id: &str, slot: u16, name: &str) -> ToolCallRef {
        ToolCallRef {
            id: ToolCallId::new(id),
            slot,
            name: name.to_string(),
            args: serde_json::json!({}),
        }
    }

    /// Same as [`call_ref`], with caller-supplied `args` — the mirror-tests below (todo-plan.md
    /// Task 4) need a real `todos` payload for `Tool::journal_mirror` to re-parse.
    fn call_ref_with_args(id: &str, slot: u16, name: &str, args: serde_json::Value) -> ToolCallRef {
        ToolCallRef {
            id: ToolCallId::new(id),
            slot,
            name: name.to_string(),
            args,
        }
    }

    fn session_config(cwd: &Path, eviction_dir: &Path) -> SessionConfig {
        SessionConfig {
            cwd: cwd.to_path_buf(),
            params: RequestParams {
                model: "test-model".to_string(),
                max_output_tokens: 1024,
                temperature: None,
                top_p: None,
                stop_sequences: vec![],
                reasoning_effort: None,
            },
            eviction_dir: eviction_dir.to_path_buf(),
            drain_mode: hephaestus_events::DrainMode::OneAtATime,
            context_window: None,
        }
    }

    fn oversized(byte: u8) -> String {
        // Strictly over the threshold, not merely at it — leaves no ambiguity about which side
        // of the `<` comparison the fixture lands on.
        String::from_utf8(vec![byte; EVICTION_THRESHOLD_BYTES + 500]).unwrap()
    }

    // ---- 1: small_result_is_not_evicted ----

    #[test]
    fn small_result_is_not_evicted() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = TempDir::new("small");
        let fs = hephaestus_tools::LocalFsOperations;
        let cfg = session_config(dir.path(), &dir.path().join("evicted"));
        let call = call_ref("t1", 0, "stub");
        let step = StepId::new(0, 0);
        dispatch(&mut sink, &clock, &call, step);

        let seq = record_result(
            &mut sink,
            &clock,
            &fs,
            &cfg,
            &StubTool,
            &call,
            step,
            Ok(ToolOutput::plain("small body")),
        )
        .unwrap();

        assert_eq!(
            sink.log().len(),
            3,
            "the Preamble, the dispatch, and the ToolResult; no Shadow must be appended"
        );
        match &sink.log().get(seq).unwrap().body {
            EventBody::Surface(SurfaceEvent::ToolResult(r)) => match &r.outcome {
                ToolOutcome::Ok { content } => {
                    assert_eq!(content, &vec![ContentBlock::text("small body")]);
                }
                other => panic!("expected Ok, got {other:?}"),
            },
            other => panic!("expected ToolResult, got {other:?}"),
        }
    }

    // ---- 2: oversized_result_is_superseded ----

    #[test]
    fn oversized_result_is_superseded() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = TempDir::new("oversized");
        let fs = hephaestus_tools::LocalFsOperations;
        let cfg = session_config(dir.path(), &dir.path().join("evicted"));
        let call = call_ref("t1", 0, "stub");
        let step = StepId::new(0, 0);
        let key = SurfaceKey::node(step, Lane::Results, 0);
        dispatch(&mut sink, &clock, &call, step);

        record_result(
            &mut sink,
            &clock,
            &fs,
            &cfg,
            &StubTool,
            &call,
            step,
            Ok(ToolOutput::plain(oversized(b'x'))),
        )
        .unwrap();

        assert_eq!(
            sink.log().len(),
            4,
            "the Preamble, the dispatch, the ToolResult, then a Shadow"
        );
        match &sink.log().events()[3].body {
            EventBody::Surface(SurfaceEvent::Shadow(shadow)) => {
                assert_eq!(shadow.op, ShadowOp::Supersede { target: key });
                assert!(matches!(shadow.cause, ShadowCause::OversizedOutput { .. }));
            }
            other => panic!("expected Shadow, got {other:?}"),
        }
    }

    // ---- 2b: an_image_block_contributes_no_text ----

    /// Spec §2.7 row 2: an image is not evictable output — `joined_text` treats it exactly
    /// like `Thinking`, contributing nothing to the size decision. `tools::view`'s half of
    /// this same claim (`ResultView::Ok.body`) is pinned in `hephaestus-tools`.
    #[test]
    fn an_image_block_contributes_no_text() {
        let mixed = vec![
            ContentBlock::Text {
                text: "kept".to_string(),
            },
            ContentBlock::Image {
                hash: BlobHash::new("deadbeef"),
                mime: "image/png".to_string(),
                width: 10,
                height: 10,
            },
        ];
        assert_eq!(joined_text(&mixed), "kept");

        let image_only = vec![ContentBlock::Image {
            hash: BlobHash::new("deadbeef"),
            mime: "image/png".to_string(),
            width: 10,
            height: 10,
        }];
        assert_eq!(joined_text(&image_only), "");
    }

    // ---- 2c: no_shadow_replacement_carries_an_image ----

    /// Ruling B2 / Global Constraint 4: `ShadowReplacement::{User, ToolResult}` both take a
    /// `Vec<ContentBlock>`, so nothing in the TYPE forbids an `Image` there — it is a
    /// convention, pinned by this test, not a structural guarantee (making it structural means
    /// a second content enum, spec §2.2's ruling).
    ///
    /// `record_result` can never itself be HANDED an `Image`: `ToolOutput::body` is a plain
    /// `String` (`tools::outcome()` always wraps it as a single `Text` block), so a test that
    /// only calls `record_result` can never get an `Image` into `tool_result.outcome` — a prior
    /// version of this test tried exactly that and could not catch a builder that copied blocks
    /// from the original outcome into the replacement, because there was never an `Image` in the
    /// outcome to copy. This version drives the production Shadow builder
    /// (`evict_if_oversized`, step 7) directly with a `ToolOutcome` built by hand — the same
    /// shape `hephaestus_tools::tool::tests::an_image_block_contributes_no_text` uses — so a
    /// builder that carried the original `Image` forward would actually have one to carry.
    #[test]
    fn no_shadow_replacement_carries_an_image() {
        let content_with_image = vec![
            ContentBlock::Text {
                text: oversized(b'x'),
            },
            ContentBlock::Image {
                hash: BlobHash::new("deadbeef"),
                mime: "image/png".to_string(),
                width: 10,
                height: 10,
            },
        ];
        assert!(
            joined_text(&content_with_image).len() > EVICTION_THRESHOLD_BYTES,
            "fixture must still be oversized once the Image contributes no text"
        );
        let outcome = ToolOutcome::Ok {
            content: content_with_image,
        };

        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = TempDir::new("image-content");
        let fs = hephaestus_tools::LocalFsOperations;
        let cfg = session_config(dir.path(), &dir.path().join("evicted"));
        let call = call_ref("t1", 0, "stub");
        let step = StepId::new(0, 0);
        let key = SurfaceKey::node(step, Lane::Results, call.slot);
        dispatch(&mut sink, &clock, &call, step);

        // Step 2, done by hand here (mirroring `record_result`) so `evict_if_oversized` — step
        // 7's producer — can be called directly with `outcome` still an owned `ToolOutcome`
        // that carries the `Image`.
        let seq = sink
            .append(
                clock.now(),
                EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
                    call: call.id.clone(),
                    step,
                    slot: call.slot,
                    outcome: outcome.clone(),
                })),
            )
            .unwrap();

        evict_if_oversized(
            &mut sink, &clock, &fs, &cfg, &StubTool, &call, step, key, seq, &outcome, None,
        )
        .unwrap();

        match &sink.log().events()[3].body {
            EventBody::Surface(SurfaceEvent::Shadow(shadow)) => match &shadow.replacement {
                ShadowReplacement::ToolResult { content } => {
                    assert!(
                        !content
                            .iter()
                            .any(|b| matches!(b, ContentBlock::Image { .. })),
                        "an eviction preview must never carry an Image (Ruling B2): {content:?}"
                    );
                }
                other => panic!("expected ToolResult replacement, got {other:?}"),
            },
            other => panic!("expected Shadow, got {other:?}"),
        }
    }

    // ---- 3: full_body_is_in_the_log_before_eviction ----

    #[test]
    fn full_body_is_in_the_log_before_eviction() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = TempDir::new("full-body");
        let fs = hephaestus_tools::LocalFsOperations;
        let cfg = session_config(dir.path(), &dir.path().join("evicted"));
        let call = call_ref("t1", 0, "stub");
        let step = StepId::new(0, 0);
        let full_body = oversized(b'y');
        dispatch(&mut sink, &clock, &call, step);

        record_result(
            &mut sink,
            &clock,
            &fs,
            &cfg,
            &StubTool,
            &call,
            step,
            Ok(ToolOutput::plain(full_body.clone())),
        )
        .unwrap();

        match &sink.log().events()[2].body {
            EventBody::Surface(SurfaceEvent::ToolResult(r)) => match &r.outcome {
                ToolOutcome::Ok { content } => {
                    assert_eq!(
                        content,
                        &vec![ContentBlock::text(full_body)],
                        "the logged ToolResult must carry the ENTIRE body, not a preview"
                    );
                }
                other => panic!("expected Ok, got {other:?}"),
            },
            other => panic!("expected ToolResult, got {other:?}"),
        }
    }

    // ---- 4: evicted_failure_still_reads_as_an_error ----

    #[test]
    fn evicted_failure_still_reads_as_an_error() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = TempDir::new("failure-error");
        let fs = hephaestus_tools::LocalFsOperations;
        let cfg = session_config(dir.path(), &dir.path().join("evicted"));
        let call = call_ref("t1", 0, "stub");
        let step = StepId::new(0, 0);
        dispatch(&mut sink, &clock, &call, step);

        record_result(
            &mut sink,
            &clock,
            &fs,
            &cfg,
            &StubTool,
            &call,
            step,
            Err(ToolFailure::failed(oversized(b'e'))),
        )
        .unwrap();

        let context = sink.context().unwrap();
        let key = SurfaceKey::node(step, Lane::Results, 0);
        let node = context
            .nodes()
            .iter()
            .find(|n| n.key() == key)
            .expect("the evicted node must still occupy its coordinate");
        match node.body() {
            NodeBody::ToolResult { is_error, .. } => {
                assert!(
                    *is_error,
                    "an evicted FAILED outcome must still project as an error, even though the \
                     replacement itself carries no error flag"
                );
            }
            other => panic!("expected a ToolResult node, got {other:?}"),
        }
    }

    // ---- 5: evicted_result_keeps_its_call_id ----

    #[test]
    fn evicted_result_keeps_its_call_id() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = TempDir::new("keeps-call-id");
        let fs = hephaestus_tools::LocalFsOperations;
        let cfg = session_config(dir.path(), &dir.path().join("evicted"));
        let call = call_ref("t-keep-me", 0, "stub");
        let step = StepId::new(0, 0);
        dispatch(&mut sink, &clock, &call, step);

        record_result(
            &mut sink,
            &clock,
            &fs,
            &cfg,
            &StubTool,
            &call,
            step,
            Ok(ToolOutput::plain(oversized(b'k'))),
        )
        .unwrap();

        let context = sink.context().unwrap();
        let key = SurfaceKey::node(step, Lane::Results, 0);
        let node = context.nodes().iter().find(|n| n.key() == key).unwrap();
        match node.body() {
            NodeBody::ToolResult { call: id, .. } => {
                assert_eq!(
                    *id,
                    ToolCallId::new("t-keep-me"),
                    "the projected call id must survive eviction even though the replacement \
                     carries none of its own"
                );
            }
            other => panic!("expected a ToolResult node, got {other:?}"),
        }
    }

    // ---- 6: double_eviction_is_an_append_error ----

    #[test]
    fn double_eviction_is_an_append_error() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = TempDir::new("double-eviction");
        let fs = hephaestus_tools::LocalFsOperations;
        let cfg = session_config(dir.path(), &dir.path().join("evicted"));
        let call = call_ref("t1", 0, "stub");
        let step = StepId::new(0, 0);
        let key = SurfaceKey::node(step, Lane::Results, 0);
        dispatch(&mut sink, &clock, &call, step);

        record_result(
            &mut sink,
            &clock,
            &fs,
            &cfg,
            &StubTool,
            &call,
            step,
            Ok(ToolOutput::plain(oversized(b'd'))),
        )
        .unwrap();

        // `record_result` holds no state of its own — it is a free function, not a method on a
        // struct that could cache "keys already evicted." The only thing standing between a
        // second supersede attempt on the same key and the log is the append check itself, so
        // this exercises that check directly rather than through a second `record_result` call
        // (which cannot reach the same key twice: its own step 2 would reject a second
        // `ToolResult` at `key` with `KeyOccupied` before ever reaching step 7).
        let second = sink.append(
            clock.now(),
            EventBody::Surface(SurfaceEvent::Shadow(Shadow {
                op: ShadowOp::Supersede { target: key },
                replacement: ShadowReplacement::ToolResult {
                    content: vec![ContentBlock::text("second attempt")],
                },
                cause: ShadowCause::OversizedOutput {
                    path: "/dev/null".to_string(),
                    bytes: 1,
                    tokens: 1,
                },
            })),
        );

        assert_eq!(
            second.unwrap_err(),
            SinkError::Invariant(AppendError::AlreadySuperseded { key })
        );
    }

    // ---- 7: eviction_writes_the_file ----

    #[test]
    fn eviction_writes_the_file() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = TempDir::new("writes-file");
        let fs = hephaestus_tools::LocalFsOperations;
        let eviction_dir = dir.path().join("evicted");
        let cfg = session_config(dir.path(), &eviction_dir);
        let call = call_ref("t1", 0, "stub");
        let step = StepId::new(0, 0);
        let full_body = oversized(b'f');
        dispatch(&mut sink, &clock, &call, step);

        record_result(
            &mut sink,
            &clock,
            &fs,
            &cfg,
            &StubTool,
            &call,
            step,
            Ok(ToolOutput::plain(full_body.clone())),
        )
        .unwrap();

        let path = match &sink.log().events()[3].body {
            EventBody::Surface(SurfaceEvent::Shadow(shadow)) => match &shadow.cause {
                ShadowCause::OversizedOutput { path, .. } => path.clone(),
                other => panic!("expected OversizedOutput, got {other:?}"),
            },
            other => panic!("expected Shadow, got {other:?}"),
        };

        let on_disk = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("eviction file {path} must exist: {e}"));
        assert_eq!(on_disk, full_body, "the file must hold the FULL body");
    }

    // ---- 7b: a session's own folder, below folders that do not exist yet ----

    /// `server` gives each session its own folder inside the project's eviction folder
    /// (`<project folder>/<session id>/`), so the folder this module is handed can be two levels
    /// below anything that exists. The side-car still lands in it; the `Shadow` and the preview
    /// the model reads both name exactly that path; and every missing level is made by the one
    /// `create_dir_all` eviction always used — the same mode as a directory made the plain way,
    /// no permissions of eviction's own.
    #[test]
    fn eviction_into_a_session_folder_below_missing_ones_keeps_its_path_and_plain_modes() {
        use std::os::unix::fs::PermissionsExt;

        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = TempDir::new("session-folder");
        let fs = hephaestus_tools::LocalFsOperations;
        let project_folder = dir.path().join("evicted");
        let session_folder = project_folder.join("1700000000000-000007");
        let cfg = session_config(dir.path(), &session_folder);
        let call = call_ref("t1", 0, "stub");
        let step = StepId::new(2, 0);
        let full_body = oversized(b's');
        dispatch(&mut sink, &clock, &call, step);

        record_result(
            &mut sink,
            &clock,
            &fs,
            &cfg,
            &StubTool,
            &call,
            step,
            Ok(ToolOutput::plain(full_body.clone())),
        )
        .unwrap();

        let (path, preview) = match &sink.log().events()[3].body {
            EventBody::Surface(SurfaceEvent::Shadow(shadow)) => {
                match (&shadow.cause, &shadow.replacement) {
                    (
                        ShadowCause::OversizedOutput { path, .. },
                        ShadowReplacement::ToolResult { content },
                    ) => (path.clone(), joined_text(content)),
                    other => panic!("expected an oversized-output tool result, got {other:?}"),
                }
            }
            other => panic!("expected Shadow, got {other:?}"),
        };
        assert_eq!(Path::new(&path), session_folder.join("2-0-0.txt"));
        assert!(
            preview.contains(&path),
            "the preview names the file: {preview}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("the side-car exists"),
            full_body,
            "the file at the named path holds the full body"
        );

        let reference = dir.path().join("a-directory-made-the-plain-way");
        std::fs::create_dir_all(&reference).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode(&project_folder), mode(&reference));
        assert_eq!(mode(&session_folder), mode(&reference));
    }

    // ---- 8: grep_uses_its_hint ----

    #[test]
    fn grep_uses_its_hint() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = TempDir::new("grep-hint");
        let fs = hephaestus_tools::LocalFsOperations;
        let cfg = session_config(dir.path(), &dir.path().join("evicted"));
        let call = call_ref("t1", 0, "grep");
        let step = StepId::new(0, 0);
        dispatch(&mut sink, &clock, &call, step);

        let tools = hephaestus_tools::catalog();
        let grep = hephaestus_tools::find(&tools, "grep").expect("grep must be in the catalog");

        let output = ToolOutput {
            body: oversized(b'g'),
            eviction_hint: Some(serde_json::json!([
                { "path": "a.txt", "matches": 3 },
                { "path": "b.txt", "matches": 7 },
            ])),
        };

        record_result(&mut sink, &clock, &fs, &cfg, grep, &call, step, Ok(output)).unwrap();

        let body = match &sink.log().events()[3].body {
            EventBody::Surface(SurfaceEvent::Shadow(shadow)) => match &shadow.replacement {
                ShadowReplacement::ToolResult { content } => match &content[0] {
                    ContentBlock::Text { text } => text.clone(),
                    other => panic!("expected Text, got {other:?}"),
                },
                other => panic!("expected ToolResult replacement, got {other:?}"),
            },
            other => panic!("expected Shadow, got {other:?}"),
        };

        assert!(
            body.contains("10 matches in 2 files"),
            "grep's evicted_body must render exact per-file counts from the hint: {body}"
        );
        assert!(
            !body.starts_with("[output too large:"),
            "grep must not have fallen back to the default head/tail preview: {body}"
        );
    }

    // ---- 9: eviction_file_failure_degrades_not_aborts ----

    #[test]
    fn eviction_file_failure_degrades_not_aborts() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let fs = FailingFs;
        let eviction_dir = PathBuf::from("/injected/eviction-dir");
        let cfg = session_config(Path::new("/injected/cwd"), &eviction_dir);
        let call = call_ref("t1", 0, "stub");
        let step = StepId::new(0, 0);
        let full_body = oversized(b'z');
        // `validate(sink.log())` is asserted below, so — unlike this module's other tests —
        // the fixture must be a genuinely well-formed log, not just enough to satisfy
        // `record_result`'s own append preconditions: a `StepStarted` opening `step`, and an
        // `AssistantMessage` declaring `call` (so the eventual `ToolResult` is not an
        // `OrphanResult`).
        sink.append(
            clock.now(),
            EventBody::Journal(hephaestus_events::JournalEvent::StepStarted { step }),
        )
        .unwrap();
        sink.append(
            clock.now(),
            EventBody::Surface(SurfaceEvent::AssistantMessage(
                hephaestus_events::AssistantMessage {
                    step,
                    content: vec![],
                    calls: vec![call.clone()],
                    stop_reason: hephaestus_events::StopReason::ToolUse,
                    source_deltas: vec![],
                },
            )),
        )
        .unwrap();
        dispatch(&mut sink, &clock, &call, step);

        let seq = record_result(
            &mut sink,
            &clock,
            &fs,
            &cfg,
            &StubTool,
            &call,
            step,
            Ok(ToolOutput::plain(full_body.clone())),
        )
        .expect(
            "a side-car write failure must DEGRADE, not abort — Ok, not Err (design §7's \
             amendment)",
        );

        assert_eq!(
            sink.log().len(),
            6,
            "Preamble, StepStarted, AssistantMessage, the dispatch, the ToolResult, then \
             RecoveryApplied — no Shadow"
        );

        let tool_result_event = &sink.log().events()[4];
        assert_eq!(
            seq, tool_result_event.seq,
            "record_result must return the step-2 Seq, not a later one"
        );
        match &tool_result_event.body {
            EventBody::Surface(SurfaceEvent::ToolResult(r)) => match &r.outcome {
                ToolOutcome::Ok { content } => {
                    assert_eq!(
                        content,
                        &vec![ContentBlock::text(full_body.clone())],
                        "the log must hold the FULL body — step 2 already made it durable \
                         before step 4's write ever failed"
                    );
                }
                other => panic!("expected Ok, got {other:?}"),
            },
            other => panic!("expected ToolResult, got {other:?}"),
        }

        match &sink.log().events()[5].body {
            EventBody::Journal(JournalEvent::RecoveryApplied { recovery, detail }) => {
                assert_eq!(*recovery, Recovery::FallBack);
                assert!(
                    detail.contains(&eviction_dir.display().to_string()),
                    "detail must name the eviction directory: {detail}"
                );
                assert!(
                    detail.contains("injected failure"),
                    "detail must carry the io::Error's Display: {detail}"
                );
            }
            other => panic!("expected exactly one RecoveryApplied, got {other:?}"),
        }
        assert!(
            !sink
                .log()
                .events()
                .iter()
                .any(|e| matches!(&e.body, EventBody::Surface(SurfaceEvent::Shadow(_)))),
            "no Shadow must be appended — nothing may ever reference the missing file"
        );

        assert_eq!(hephaestus_events::validate(sink.log()), Ok(()));

        let context = sink.context().unwrap();
        let key = SurfaceKey::node(step, Lane::Results, 0);
        let node = context
            .nodes()
            .iter()
            .find(|n| n.key() == key)
            .expect("the result must still occupy its coordinate");
        assert!(
            !node.shadowed(),
            "with no Shadow appended, the node must not read as shadowed"
        );
        match node.body() {
            NodeBody::ToolResult { content, .. } => {
                assert_eq!(
                    content,
                    &vec![ContentBlock::text(full_body)],
                    "the projected node must carry the FULL body inline — the preview \
                     optimization never ran, so there is nothing else to project"
                );
            }
            other => panic!("expected a ToolResult node, got {other:?}"),
        }
    }

    // ---- todo mirror (todo-plan.md Task 4, docs/design/todo.md §4.3, §4.4) ----

    /// A `ToolContext` over a real temp directory and real `FsOperations`/`ExecOperations` —
    /// `Todo::execute` never touches either, but `ToolContext`'s shape requires both fields
    /// regardless (the same reason `step.rs`'s own `tool_context` fixture wires real ones
    /// rather than stubs).
    fn todo_context<'a>(
        dir: &'a Path,
        fs: &'a hephaestus_tools::LocalFsOperations,
        exec: &'a hephaestus_tools::LocalExecOperations,
    ) -> ToolContext<'a> {
        ToolContext {
            cwd: dir,
            fs,
            exec,
            exec_timeout: std::time::Duration::from_secs(5),
            mcp: &hephaestus_tools::NoMcpServers,
            web: &hephaestus_tools::NoWeb,
            user: &hephaestus_tools::NoUser,
        }
    }

    #[test]
    fn a_todo_call_appends_one_tool_result_and_one_todo_updated_adjacent_with_the_same_list() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = TempDir::new("todo-mirror");
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let cfg = session_config(dir.path(), &dir.path().join("evicted"));
        let ctx = todo_context(dir.path(), &fs, &exec);

        let args = serde_json::json!({
            "todos": [
                {"content": "write tests", "status": "pending"},
                {"content": "implement", "status": "in_progress"},
            ]
        });
        let call = call_ref_with_args("t1", 0, "todo", args.clone());
        let step = StepId::new(0, 0);
        dispatch(&mut sink, &clock, &call, step);

        let tools = hephaestus_tools::catalog();
        let todo_tool =
            hephaestus_tools::find(&tools, "todo").expect("todo must be in the catalog");
        let output = todo_tool.execute(&ctx, args.clone()).unwrap();

        let seq = record_result(
            &mut sink,
            &clock,
            &fs,
            &cfg,
            todo_tool,
            &call,
            step,
            Ok(output),
        )
        .unwrap();

        assert_eq!(
            sink.log().len(),
            4,
            "the Preamble, the dispatch, the ToolResult, and the TodoUpdated — nothing else"
        );
        assert_eq!(
            sink.log().events()[2].seq,
            seq,
            "record_result must return the ToolResult's Seq, not the mirror's"
        );
        match (&sink.log().events()[2].body, &sink.log().events()[3].body) {
            (
                EventBody::Surface(SurfaceEvent::ToolResult(r)),
                EventBody::Journal(JournalEvent::TodoUpdated {
                    call: mirrored_call,
                    todos,
                }),
            ) => {
                assert_eq!(
                    *mirrored_call, call.id,
                    "the mirror must name the same call as the ToolResult beside it"
                );
                match &r.outcome {
                    ToolOutcome::Ok { content } => {
                        assert_eq!(
                            hephaestus_events::render_todo_list(todos),
                            joined_text(content),
                            "the mirror's list, re-rendered, must equal the ToolResult's echo \
                             byte for byte"
                        );
                    }
                    other => panic!("expected Ok, got {other:?}"),
                }
            }
            other => panic!(
                "expected the ToolResult immediately followed by the TodoUpdated mirror, got \
                 {other:?}"
            ),
        }
    }

    #[test]
    fn a_todo_call_that_fails_validation_appends_a_failed_result_and_no_mirror() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = TempDir::new("todo-rejected");
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let cfg = session_config(dir.path(), &dir.path().join("evicted"));
        let ctx = todo_context(dir.path(), &fs, &exec);

        // "todos" is not an array — Task 2's parser rejects this before ever accepting a list.
        let args = serde_json::json!({ "todos": "not an array" });
        let call = call_ref_with_args("t1", 0, "todo", args.clone());
        let step = StepId::new(0, 0);
        dispatch(&mut sink, &clock, &call, step);

        let tools = hephaestus_tools::catalog();
        let todo_tool =
            hephaestus_tools::find(&tools, "todo").expect("todo must be in the catalog");
        let result = todo_tool.execute(&ctx, args);
        assert!(
            result.is_err(),
            "malformed args must be rejected by execute()"
        );

        record_result(&mut sink, &clock, &fs, &cfg, todo_tool, &call, step, result).unwrap();

        assert_eq!(
            sink.log().len(),
            3,
            "the Preamble, the dispatch, and the ToolResult{{Failed}} — no TodoUpdated"
        );
        match &sink.log().events()[2].body {
            EventBody::Surface(SurfaceEvent::ToolResult(r)) => {
                assert!(
                    matches!(r.outcome, ToolOutcome::Failed { .. }),
                    "a rejected call must still produce a Failed ToolResult: {:?}",
                    r.outcome
                );
            }
            other => panic!("expected ToolResult, got {other:?}"),
        }
        assert!(
            !sink.log().events().iter().any(|e| matches!(
                &e.body,
                EventBody::Journal(JournalEvent::TodoUpdated { .. })
            )),
            "todo.md §4.3 item 2: a rejected call leaves no mirror in the durable log"
        );
    }

    #[test]
    fn every_other_catalog_tool_appends_no_todo_updated() {
        // A walk over `catalog()`, not a hand-written tool list (Task 3's own discipline,
        // carried into Task 4): a future tool appended without overriding `journal_mirror`
        // is caught here automatically.
        for tool in hephaestus_tools::catalog() {
            if tool.name() == "todo" {
                continue;
            }
            let mut sink = sink_with_preamble();
            let clock = FixedClock::new(0);
            let dir = TempDir::new(&format!("catalog-no-mirror-{}", tool.name()));
            let fs = hephaestus_tools::LocalFsOperations;
            let cfg = session_config(dir.path(), &dir.path().join("evicted"));
            let call = call_ref("t1", 0, tool.name());
            let step = StepId::new(0, 0);
            dispatch(&mut sink, &clock, &call, step);

            record_result(
                &mut sink,
                &clock,
                &fs,
                &cfg,
                tool.as_ref(),
                &call,
                step,
                Ok(ToolOutput::plain("stub output")),
            )
            .unwrap();

            assert!(
                !sink.log().events().iter().any(|e| matches!(
                    &e.body,
                    EventBody::Journal(JournalEvent::TodoUpdated { .. })
                )),
                "{} must append no TodoUpdated (Global Constraint 9 / todo.md §4.4: only `todo` \
                 overrides journal_mirror)",
                tool.name()
            );
        }
    }

    /// Global Constraint 8: "every tool call passes the orchestrator gate" — `core::orchestrator`
    /// is "the single choke point — no `tool.execute` is reachable without a preceding
    /// `Policy::decide`." Proven here by composing the two real seams `step.rs` composes in
    /// production — `orchestrator::gate` then, only on `GateOutcome::Proceed`, `tool.execute` and
    /// `record_result` — around a `Policy` test double that RECORDS what it was asked, rather
    /// than asserting the wiring by inspection. `AllowlistPolicy::v1` is asserted directly to
    /// answer `Allow` for `todo`, with zero policy code changed (todo.md §1.4): `decide` allows
    /// every non-`bash` name unconditionally (`policy.rs`'s own `BASH_TOOL_NAME` gate).
    #[test]
    fn a_todo_call_reaches_execute_only_through_the_orchestrator_gate() {
        use crate::policy::Policy;

        struct RecordingPolicy {
            inner: crate::policy::AllowlistPolicy,
            // `Mutex`, not `RefCell`: `Policy: Send + Sync` (policy.rs), so the test double must
            // satisfy the same bound the trait requires of every real implementor.
            asked: std::sync::Mutex<Vec<String>>,
        }

        impl Policy for RecordingPolicy {
            fn decide(&self, call: &ToolCallRef, cwd: &Path) -> crate::policy::PolicyDecision {
                self.asked.lock().unwrap().push(call.name.clone());
                self.inner.decide(call, cwd)
            }
        }

        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = TempDir::new("todo-gate");
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let cfg = session_config(dir.path(), &dir.path().join("evicted"));
        let ctx = todo_context(dir.path(), &fs, &exec);

        let args = serde_json::json!({ "todos": [] });
        let call = call_ref_with_args("t1", 0, "todo", args.clone());
        let step = StepId::new(0, 0);
        dispatch(&mut sink, &clock, &call, step);

        // AllowlistPolicy::v1 answers Allow for `todo` with zero policy code changes.
        assert_eq!(
            crate::policy::AllowlistPolicy::v1().decide(&call, dir.path()),
            crate::policy::PolicyDecision::Allow
        );

        let policy = RecordingPolicy {
            inner: crate::policy::AllowlistPolicy::v1(),
            asked: std::sync::Mutex::new(Vec::new()),
        };
        let mut approver =
            crate::approver::RecordingApprover::new(hephaestus_events::ApprovalDecision::AllowOnce);

        let outcome = crate::orchestrator::gate(
            &mut sink,
            &clock,
            &policy,
            &mut approver,
            &mut crate::hooks::NoToolHooks,
            dir.path(),
            &call,
            step,
        )
        .unwrap();
        assert_eq!(
            outcome,
            crate::orchestrator::GateOutcome::Proceed,
            "AllowlistPolicy must let an unconditional non-bash call like todo proceed"
        );
        assert_eq!(
            policy.asked.lock().unwrap().as_slice(),
            &["todo".to_string()],
            "the gate must have consulted Policy::decide for this call before anything ran"
        );

        // Only now — exactly the order `step.rs` uses — does the tool actually run.
        let tools = hephaestus_tools::catalog();
        let todo_tool =
            hephaestus_tools::find(&tools, "todo").expect("todo must be in the catalog");
        let output = todo_tool.execute(&ctx, args.clone()).unwrap();
        record_result(
            &mut sink,
            &clock,
            &fs,
            &cfg,
            todo_tool,
            &call,
            step,
            Ok(output),
        )
        .unwrap();

        assert!(
            sink.log().events().iter().any(|e| matches!(
                &e.body,
                EventBody::Journal(JournalEvent::TodoUpdated { .. })
            )),
            "the call that passed the gate must have produced a mirror"
        );
    }

    /// `append_batch`'s all-or-nothing property (`crate::sink::EventSink`'s own doc), exercised
    /// at `record_result`'s own call site: `MemorySink::fail_next_with` is "the only way to
    /// exercise `SinkError::Storage`/`Invariant` before a real store is wired" (`sink.rs`'s own
    /// doc on that seam) — the same mechanism `sink.rs`'s own `storage_failure_is_distinct_from_
    /// invariant` test uses, aimed here at the batch `record_result` builds for a mirrored call.
    #[test]
    fn a_sink_error_invariant_on_the_mirror_batch_leaves_neither_event_in_the_log() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = TempDir::new("todo-batch-invariant");
        let fs = hephaestus_tools::LocalFsOperations;
        let exec = hephaestus_tools::LocalExecOperations::new().unwrap();
        let cfg = session_config(dir.path(), &dir.path().join("evicted"));
        let ctx = todo_context(dir.path(), &fs, &exec);

        let args = serde_json::json!({ "todos": [{"content": "x", "status": "pending"}] });
        let call = call_ref_with_args("t1", 0, "todo", args.clone());
        let step = StepId::new(0, 0);
        dispatch(&mut sink, &clock, &call, step);

        let tools = hephaestus_tools::catalog();
        let todo_tool =
            hephaestus_tools::find(&tools, "todo").expect("todo must be in the catalog");
        let output = todo_tool.execute(&ctx, args).unwrap();

        let before_len = sink.log().len();
        let before_next_seq = sink.log().next_seq();
        sink.fail_next_with(SinkError::Invariant(AppendError::PreambleMissing));

        let err = record_result(
            &mut sink,
            &clock,
            &fs,
            &cfg,
            todo_tool,
            &call,
            step,
            Ok(output),
        )
        .unwrap_err();
        assert!(matches!(err, SinkError::Invariant(_)));
        assert_eq!(
            sink.log().len(),
            before_len,
            "neither the ToolResult nor the TodoUpdated may be durable"
        );
        assert_eq!(sink.log().next_seq(), before_next_seq);
    }

    /// The mirror is appended in the SAME step-2 batch as the `ToolResult`, before the size
    /// decision (step 3) even runs — so an oversized body must still run the eviction sequence
    /// correctly, and the mirror must survive it unshadowed: `Shadow` targets a `SurfaceKey`
    /// (surface events only), and `TodoUpdated` is a `JournalEvent` that occupies no
    /// `SurfaceKey` at all. `Todo::journal_mirror` re-parses `args`, never `output` (todo.md
    /// §4.4's own design), so a hand-built oversized `ToolOutput` here still produces a
    /// legitimate mirror — not something the real caps (`MAX_TODO_RESULT_BYTES`, well under
    /// `EVICTION_THRESHOLD_BYTES` by design, per `tools/src/tools/todo.rs`'s own doc) could ever
    /// reach through `Todo::execute` alone.
    #[test]
    fn an_oversized_todo_body_still_appends_the_mirror_unshadowed() {
        let mut sink = sink_with_preamble();
        let clock = FixedClock::new(0);
        let dir = TempDir::new("todo-oversized");
        let fs = hephaestus_tools::LocalFsOperations;
        let cfg = session_config(dir.path(), &dir.path().join("evicted"));

        let args = serde_json::json!({ "todos": [{"content": "big plan", "status": "pending"}] });
        let call = call_ref_with_args("t1", 0, "todo", args);
        let step = StepId::new(0, 0);
        let key = SurfaceKey::node(step, Lane::Results, call.slot);
        dispatch(&mut sink, &clock, &call, step);

        let tools = hephaestus_tools::catalog();
        let todo_tool =
            hephaestus_tools::find(&tools, "todo").expect("todo must be in the catalog");
        let oversized_output = ToolOutput::plain(oversized(b't'));

        let seq = record_result(
            &mut sink,
            &clock,
            &fs,
            &cfg,
            todo_tool,
            &call,
            step,
            Ok(oversized_output),
        )
        .unwrap();

        assert_eq!(
            sink.log().len(),
            5,
            "the Preamble, the dispatch, the ToolResult, the TodoUpdated, then a Shadow"
        );
        assert_eq!(
            sink.log().events()[4].seq,
            seq,
            "an evicted call still returns the Shadow's Seq (step 7), mirrored or not — the \
             mirror only changes how step 2 got its ToolResult Seq, not this contract"
        );

        match &sink.log().events()[3].body {
            EventBody::Journal(JournalEvent::TodoUpdated { todos, .. }) => {
                assert_eq!(
                    todos.len(),
                    1,
                    "the mirror must carry the accepted list, unaffected by the oversized body"
                );
            }
            other => panic!("expected TodoUpdated, got {other:?}"),
        }

        match &sink.log().events()[4].body {
            EventBody::Surface(SurfaceEvent::Shadow(shadow)) => {
                assert_eq!(
                    shadow.op,
                    ShadowOp::Supersede { target: key },
                    "Shadow must target only the ToolResult's SurfaceKey"
                );
            }
            other => panic!("expected Shadow, got {other:?}"),
        }

        // The mirror is a JournalEvent and occupies no SurfaceKey — nothing about `Shadow`
        // could ever reach it. Confirmed structurally: `project()` ignores every JournalEvent
        // (Global Constraint 7), so the mirror contributes no node for a Shadow to target in the
        // first place, and the log-level check above already shows it survived untouched.
        let context = sink.context().unwrap();
        assert_eq!(
            context.nodes().iter().filter(|n| n.key() == key).count(),
            1,
            "exactly one node occupies the ToolResult's key, evicted but otherwise untouched by \
             the mirror riding beside it"
        );
    }
}
