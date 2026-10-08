//! The preventive trigger's pure half (docs/design/compaction.md §2.3, §2.4). Given a
//! session's configuration and the two token counts it has actually observed, decide whether
//! compaction should run and by how much — no `EventSink`, no `Provider`, no `Clock`. Every
//! function here is total over its arguments: same inputs, same answer, forever (core-crate-plan
//! Global Constraint 4 — `u64`, saturating, no floats, so the decision is bit-reproducible
//! under the replay runner).
//!
//! `core` cannot scan its own log for `MetricSample::Tokens` — it holds no `EventLog`
//! (core spec §3.1) — so [`TokenHistory`] is handed in by the caller rather than derived here.
//! compaction-plan.md Task 8 wires the two `Option<u64>`s from `Agent`'s own bookkeeping; this
//! module only has to be correct for whatever values arrive, which is what keeps every case
//! below testable offline.
//!
//! Global Constraint 16: the absence of a fact (no configured window, no usage observed yet, a
//! window too small to leave any body budget) is a [`Readiness`] *value*, never a `Result`
//! error — `sandbox::confine`'s `Enforcement::Unenforced` doctrine at a third site
//! (compaction.md §2.3). Global Constraint 10: [`Readiness`] is matched exhaustively wherever
//! it appears in this module, with no `_` arm — adding a variant must be a compile error here
//! too, even though this module is not one of the enums the constraint names outright.

use hephaestus_events::{
    CompactionStrategy, ContentBlock, EventBody, JournalEvent, Lane, MetricSample, ModelContext,
    NodeBody, Seq, Shadow, ShadowCause, ShadowOp, ShadowReplacement, StepId, StopReason,
    SurfaceEvent, SurfaceKey, SurfaceRange, SystemPrompt, Timestamp, ToolCallRef,
};
use hephaestus_providers::{Provider, ProviderEvent, into_terminal_stream};
use hephaestus_tools::Eviction;

use crate::config::{
    COMPACTION_TARGET_PERCENT, COMPACTION_TRIGGER_PERCENT, MAX_COMPACTION_REJECTIONS,
    PRUNE_PROTECT_STEPS, RETAINED_TAIL_STEPS, SessionConfig,
};
use crate::eviction::{build_preview, estimate_tokens, joined_text};
use crate::prompt::SUMMARIZER_PROMPT;
use crate::sink::{Clock, EventSink, SinkError};

/// The two `MetricSample::Tokens { input, .. }` counts the preventive trigger needs, from the
/// session's **first** request (the frozen preamble's measured cost, compaction.md §2.3) and
/// its **newest** one (the current input size) — not a vector, because the formula in §2.4
/// only ever reads these two.
///
/// `None` on either side means the corresponding request was never issued, or the provider
/// reported no usage for it (`step.rs`'s own comment: "a zeroed token count is indistinguishable
/// from a free request", so the honest encoding is absence, not zero). Populated by the caller
/// from `EventSink::context()` plus the turn's own bookkeeping — this type carries no logic of
/// its own, only the two facts [`readiness`] needs.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct TokenHistory {
    /// The `input` count of the session's first `MetricSample::Tokens`, if one has landed.
    pub preamble_tokens: Option<u64>,
    /// The `input` count of the session's newest `MetricSample::Tokens`, if one has landed.
    pub latest_input: Option<u64>,
}

/// Whether the preventive trigger (compaction.md §2.2 rule 1) is able to decide anything, and
/// what it decided. A closed set, matched exhaustively with no `_` arm anywhere it appears
/// (Global Constraint 10) — a variant added here must fail every existing match at compile
/// time, not silently fall through.
///
/// Every non-`Ready` member is an honest report of a missing fact, never an error (Global
/// Constraint 16): `readiness` always returns, it never fails.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Readiness {
    /// All three facts (window, preamble cost, current input) were available, and the budget
    /// arithmetic did not saturate to zero. `body_tokens` and `body_budget` are the two
    /// quantities [`should_compact`] and [`deficit_tokens`] compare (compaction.md §2.4).
    Ready {
        /// `latest_input - preamble_tokens`, saturating: how much of the body the session is
        /// currently carrying, excluding the frozen preamble.
        body_tokens: u64,
        /// `window - preamble_tokens - reserve`, saturating: how much body the session has to
        /// work with before the preventive trigger should fire.
        body_budget: u64,
    },
    /// `SessionConfig::context_window` is `None` — the ordinary state on the zero-config
    /// discovery path (compaction.md §2.3). The preventive trigger never fires for this
    /// session; it does not fall back to an invented default window.
    NoContextWindow,
    /// The window is known, but the session has issued no request yet, or every request so
    /// far reported no usage (`TokenHistory::preamble_tokens` or `::latest_input` is `None`).
    NoUsageObserved,
    /// The window is known and usage has been observed, but `preamble_tokens + reserve` alone
    /// already consumes the whole window — `body_budget` saturated to zero before `body_tokens`
    /// was even compared against it. Compaction cannot help until the reserve or the preamble
    /// itself shrinks, which is not something a prune-or-summarize pass can do.
    BudgetExhausted,
}

/// The preventive trigger's three facts and their arithmetic, in one place
/// (compaction.md §2.4):
///
/// ```text
/// window          = cfg.context_window                     // Option<u32>; None => NoContextWindow
/// reserve         = cfg.params.max_output_tokens            // already required by both dialects
/// preamble_tokens = tokens.preamble_tokens                  // the frozen prefix's measured cost
/// latest_input    = tokens.latest_input
///
/// body_budget = window - preamble_tokens - reserve          // saturating; 0 => BudgetExhausted
/// body_tokens = latest_input - preamble_tokens               // saturating
/// ```
///
/// All arithmetic is `u64`, saturating, integer-only (Global Constraint 4) — no term above can
/// underflow into a panic or a float ever enters the decision.
pub fn readiness(cfg: &SessionConfig, tokens: &TokenHistory) -> Readiness {
    let Some(window) = cfg.context_window else {
        return Readiness::NoContextWindow;
    };
    let (Some(preamble_tokens), Some(latest_input)) = (tokens.preamble_tokens, tokens.latest_input)
    else {
        return Readiness::NoUsageObserved;
    };

    let reserve = u64::from(cfg.params.max_output_tokens);
    let body_budget = u64::from(window)
        .saturating_sub(preamble_tokens)
        .saturating_sub(reserve);
    if body_budget == 0 {
        return Readiness::BudgetExhausted;
    }

    let body_tokens = latest_input.saturating_sub(preamble_tokens);
    Readiness::Ready {
        body_tokens,
        body_budget,
    }
}

/// The §2.4 comparison: `body_tokens * 100 >= body_budget * COMPACTION_TRIGGER_PERCENT`. Every
/// non-`Ready` [`Readiness`] answers `false` — there is nothing to compare a missing fact
/// against, and the honest answer to "should we compact" when we cannot tell is "we don't fire",
/// not a guess.
pub fn should_compact(r: &Readiness) -> bool {
    match r {
        Readiness::Ready {
            body_tokens,
            body_budget,
        } => {
            body_tokens.saturating_mul(100)
                >= body_budget.saturating_mul(COMPACTION_TRIGGER_PERCENT)
        }
        Readiness::NoContextWindow | Readiness::NoUsageObserved | Readiness::BudgetExhausted => {
            false
        }
    }
}

/// How many body tokens the preventive pass needs to reclaim, in tokens
/// (compaction.md §2.4): `target = body_budget * COMPACTION_TARGET_PERCENT / 100`, then
/// `deficit = body_tokens - target`, saturating. Zero whenever [`should_compact`] would answer
/// `false` for the same `Readiness` — including every non-`Ready` variant — so a caller never
/// has to check `should_compact` first to get an honest zero.
pub fn deficit_tokens(r: &Readiness) -> u64 {
    match r {
        Readiness::Ready {
            body_tokens,
            body_budget,
        } => {
            if !should_compact(r) {
                return 0;
            }
            let target = body_budget.saturating_mul(COMPACTION_TARGET_PERCENT) / 100;
            body_tokens.saturating_sub(target)
        }
        Readiness::NoContextWindow | Readiness::NoUsageObserved | Readiness::BudgetExhausted => 0,
    }
}

/// The bytes-per-token ratio the escalation between tiers calibrates from the session's own
/// content (compaction.md §4.4): `max(1, context_bytes / latest_input)`, where `context_bytes`
/// is `ctx`'s total node content plus its system prompt, in bytes.
///
/// Floored at 1 rather than allowed to reach 0 — the case a very short context makes real:
/// `latest_input` (a token count reported by the provider) can exceed `context_bytes` (this
/// crate's own byte count of the same content) whenever the provider's tokenizer and this
/// module's byte-counting diverge, which integer division alone would silently round down to a
/// ratio of zero. Never divides by zero: `latest_input == 0` is treated the same as an
/// oversized `latest_input` — there is no usable ratio either way, so the floor applies instead
/// of panicking.
///
/// `ModelContext` has no public byte-size accessor (Global Constraint 20 forbids adding one —
/// no constructor, no setter), so `context_bytes` is computed here from `ctx`'s own public
/// `nodes()`/`system_prompt()` accessors: the `Text`/`Thinking` bytes of every surviving node
/// plus the system prompt's bytes. `ContentBlock::Image` contributes nothing, matching
/// `eviction.rs`'s `joined_text` treatment of an image as non-text content — its doc is explicit
/// that "the bytes are not here and never will be" (`events::content`). Tool-call arguments and
/// schema JSON are not counted either: compaction.md §4.4 says "node content", and the closest
/// existing precedent in this crate (`eviction.rs`'s own body-size measurement) counts rendered
/// text, not the JSON envelope around it — read as the same rule applied here.
pub fn bytes_per_token(ctx: &ModelContext, latest_input: u64) -> u64 {
    let context_bytes = context_byte_length(ctx);
    context_bytes.checked_div(latest_input).unwrap_or(0).max(1)
}

/// The byte length of every `Text`/`Thinking` block in `content`, summed. Shared by every
/// `NodeBody` arm in [`context_byte_length`] so the three variants cannot drift into counting
/// content differently from one another.
fn content_bytes(content: &[ContentBlock]) -> u64 {
    content
        .iter()
        .map(|block| match block {
            ContentBlock::Text { text } => text.len() as u64,
            ContentBlock::Thinking { text, .. } => text.len() as u64,
            // No local bytes to measure — see this function's callers' doc.
            ContentBlock::Image { .. } => 0,
        })
        .sum()
}

/// `context_bytes` from compaction.md §4.4's formula: `ctx`'s system prompt plus every
/// surviving node's content, in bytes. See [`bytes_per_token`]'s doc for why this is computed
/// here rather than read off a `ModelContext` accessor.
fn context_byte_length(ctx: &ModelContext) -> u64 {
    let prompt_bytes = ctx
        .system_prompt()
        .map(|prompt| prompt.0.len() as u64)
        .unwrap_or(0);
    let node_bytes: u64 = ctx
        .nodes()
        .iter()
        .map(|node| match node.body() {
            NodeBody::User { content } => content_bytes(content),
            NodeBody::Assistant { content, .. } => content_bytes(content),
            NodeBody::ToolResult { content, .. } => content_bytes(content),
        })
        .sum();
    prompt_bytes.saturating_add(node_bytes)
}

/// The cut a compaction pass would apply, or the honest report that there is nothing to cut
/// (compaction.md §3.2). A closed set, matched exhaustively with no `_` arm anywhere it
/// appears (Global Constraint 10).
///
/// `NothingToDo` is a value, never an error (Global Constraint 16) — a session too short to
/// cut, or one whose only live steps are all protected or all unanswered, is not a failure of
/// [`choose_cut`], it is [`choose_cut`]'s correct answer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cut {
    /// The two ranges a pass would apply, both anchored at the same `first_live`
    /// (compaction.md §3.2): `summarizable` is the head tier 2 may `Replace`;
    /// `prunable` is the wider region tier 1 may retroactively `Supersede` within, which
    /// "deliberately overlaps and extends past" `summarizable` (§4.3) by exactly
    /// `RETAINED_TAIL_STEPS - PRUNE_PROTECT_STEPS` steps.
    Chosen {
        /// The head tier 2 (the summarizer) may `Replace`. Never fewer than two steps —
        /// compaction.md §3.2: "a `Replace` over a single step buys a summary for one step
        /// and costs a cache break."
        summarizable: SurfaceRange,
        /// The region tier 1 (the pruner) may `Supersede` individual `Lane::Results` nodes
        /// within. Always covers `summarizable` and extends further toward the tail.
        prunable: SurfaceRange,
    },
    /// No legal, non-empty cut exists: too few live steps past `first_live` to clear
    /// `RETAINED_TAIL_STEPS` with at least two left over, or an `unanswered` call sits at
    /// `first_live` itself, leaving no room even after truncation.
    NothingToDo,
}

/// The cut chooser (compaction.md §3.2, §3.3; core-crate-plan.md Task 5). Given the session's
/// current projection and the steps `unanswered` reports as declared-or-dispatched but not
/// yet answered (Task 1's `EventLog` guard, mirrored here as a policy convenience per §3.3 —
/// "core still narrows its *chosen* range to avoid a guaranteed `AppendError`, but that is a
/// policy convenience over a guarantee, not the guarantee itself"), decides the widest legal
/// cut, or reports there is none.
///
/// `core` holds no `EventLog` (spec §3.1), so every fact this function needs is read off
/// `ctx`'s own `nodes()`, walked in projection order (`Vec`, Global Constraint 3 — never a
/// `HashMap`, since the walk order decides which steps are found "first" and therefore what
/// the log ends up saying). `unanswered` is a plain argument rather than a query for the same
/// reason [`TokenHistory`] is: it keeps this function total and testable with no `EventSink`,
/// no `Provider`, no `Clock`.
///
/// `n`, the newest step in the projection, and `first_live`, the lowest step not already
/// covered by an existing `Replace`, are both derived from [`live_steps`]: an already-replaced
/// span produces no surviving nodes at all for every step inside it except the summary's own
/// coordinate (`SurfaceOp::Replace`'s key formula: `(range.first_step(), Lane::Prelude, 0)`),
/// so walking past that one marker skips the whole covered span in a single step — see
/// [`first_live_index`].
///
/// Every `SurfaceRange` this function returns is built by [`SurfaceRange::new`], never a
/// struct literal (the fields are private, so there is no other way), and its `None` case —
/// an inverted `from > through` — is always handled by falling back to [`Cut::NothingToDo`],
/// never `unwrap`ped. That refusal is what a truncated-to-nothing head resolves to when
/// `unanswered` names `first_live` itself: there is no step left to serve as `through`, so the
/// attempted range is inverted and [`SurfaceRange::new`] refuses it honestly.
pub fn choose_cut(ctx: &ModelContext, unanswered: &[StepId]) -> Cut {
    let steps = live_steps(ctx);
    let Some(first_live_index) = first_live_index(ctx, &steps) else {
        return Cut::NothingToDo;
    };
    let first_live = steps[first_live_index];
    let total = steps.len();

    let Some(summarizable) = bounded_range(
        &steps,
        first_live,
        first_live_index,
        total,
        RETAINED_TAIL_STEPS,
        unanswered,
    ) else {
        return Cut::NothingToDo;
    };
    // compaction.md §3.2: "a pass over fewer than two steps is NothingToDo." Safe to subtract
    // indices here — a successful `bounded_range` only ever returns a `through` at or after
    // `first_live` (ascending `steps`, so `SurfaceRange::new` would otherwise have refused it).
    let summarizable_end_index = steps
        .iter()
        .position(|s| *s == summarizable.last_step())
        .expect("through came from `steps`");
    if summarizable_end_index - first_live_index + 1 < 2 {
        return Cut::NothingToDo;
    }

    let Some(prunable) = bounded_range(
        &steps,
        first_live,
        first_live_index,
        total,
        PRUNE_PROTECT_STEPS,
        unanswered,
    ) else {
        return Cut::NothingToDo;
    };

    Cut::Chosen {
        summarizable,
        prunable,
    }
}

/// One tier's range: `first_live ..= n - protect_steps`, truncated so it contains no step in
/// `unanswered`, built through [`SurfaceRange::new`] and never a struct literal. `None` when
/// there are not even `protect_steps` live steps to reserve, or when truncation leaves nothing
/// at or after `first_live` — either way [`SurfaceRange::new`]'s own inversion refusal is what
/// ultimately reports the second case, not a hand-rolled guard duplicating it.
fn bounded_range(
    steps: &[StepId],
    first_live: StepId,
    first_live_index: usize,
    total: usize,
    protect_steps: u32,
    unanswered: &[StepId],
) -> Option<SurfaceRange> {
    let end_index_natural = total.checked_sub(1 + protect_steps as usize)?;
    if end_index_natural < first_live_index {
        return None;
    }
    let end_index = truncated_end_index(steps, first_live_index, end_index_natural, unanswered)?;
    SurfaceRange::new(first_live, steps[end_index])
}

/// Every distinct step [`ModelContext::nodes`] carries a live node for, in projection order
/// (Global Constraint 3: a `Vec`, walked once, never a `HashMap`). `nodes()` is already sorted
/// ascending by `SurfaceKey` — `(step, lane, slot)` — so equal-step nodes are contiguous and a
/// single pass comparing against the last-pushed step is enough to dedupe them; no
/// `HashSet` needed.
fn live_steps(ctx: &ModelContext) -> Vec<StepId> {
    let mut steps: Vec<StepId> = Vec::new();
    for node in ctx.nodes() {
        if let Some(step) = node.key().step()
            && steps.last() != Some(&step)
        {
            steps.push(step);
        }
    }
    steps
}

/// The index into `steps` of `first_live` (compaction.md §3.2: "the lowest step not already
/// covered by an existing `Replace`"), or `None` when every live step is such a marker (the
/// whole session has already been summarized away). Walks forward skipping past every
/// [`is_replace_marker`] step — each one skips the WHOLE range that `Replace` covered in one
/// move, since every other step inside that range produced zero surviving nodes at all.
fn first_live_index(ctx: &ModelContext, steps: &[StepId]) -> Option<usize> {
    let mut index = 0;
    while index < steps.len() && is_replace_marker(ctx, steps[index]) {
        index += 1;
    }
    (index < steps.len()).then_some(index)
}

/// Whether `step` is the coordinate an existing `Shadow { op: Replace { range } }` projects
/// its summary to: `(range.first_step(), Lane::Prelude, slot 0)`, per `SurfaceOp::Replace`'s
/// own key formula (`crates/events/src/surface_key.rs`), and `shadowed()` — never true of a
/// live `UserMessage`, which can share the same `(step, Lane::Prelude)` coordinate space but
/// is never itself a shadow's replacement.
fn is_replace_marker(ctx: &ModelContext, step: StepId) -> bool {
    let key = SurfaceKey::Node {
        step,
        lane: Lane::Prelude,
        slot: 0,
    };
    ctx.nodes()
        .iter()
        .any(|node| node.shadowed() && node.key() == key)
}

/// Truncates the candidate `[first_live_index ..= end_index_natural]` window so it contains no
/// step in `unanswered` (compaction.md §3.3: "no range may contain a step in `unanswered`").
/// Returns the index of the step immediately before the earliest disqualifying one, which may
/// land before `first_live_index` — deliberately left for the caller's `SurfaceRange::new` to
/// refuse as an inverted range, rather than pre-empted here. `None` only when there is no
/// earlier index at all to report (the earliest unanswered step is `steps[0]`).
fn truncated_end_index(
    steps: &[StepId],
    first_live_index: usize,
    end_index_natural: usize,
    unanswered: &[StepId],
) -> Option<usize> {
    let earliest_offset = steps[first_live_index..=end_index_natural]
        .iter()
        .position(|step| unanswered.contains(step));
    match earliest_offset {
        None => Some(end_index_natural),
        Some(offset) => (first_live_index + offset).checked_sub(1),
    }
}

/// One `Lane::Results` node [`prune`] decided to supersede, and the preview already built for
/// it. Computed in full — target key and preview text both — before anything is appended, so
/// the batch total (`nodes_pruned`) is known before the first `Shadow` goes out.
struct PruneCandidate {
    target: SurfaceKey,
    preview: String,
}

/// What one [`prune`] pass did: the `Seq` of every `Shadow` it appended, oldest first, and the
/// total bytes reclaimed. Both are empty/zero on a pass that superseded nothing.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct PruneReport {
    /// The `Seq` of every `Shadow` this pass appended, oldest first — the same order
    /// `candidates` was built in, which is [`ModelContext::nodes`]'s own ascending order
    /// (Global Constraint 3).
    pub shadows: Vec<Seq>,
    /// `Σ (full body bytes − preview bytes)` over every superseded node (compaction.md §4.4).
    pub reclaimed_bytes: u64,
}

/// Tier 1 (compaction.md §4.2, §4.3): the retroactive, no-model-call prune. Walks `ctx`'s
/// `Lane::Results` nodes inside `prunable`, oldest first — `ctx.nodes()` is already sorted
/// ascending by `SurfaceKey` (Global Constraint 3: a `Vec`, walked once, never a `HashMap`), so
/// a single forward pass over it already IS the oldest-first walk compaction.md §4.2 asks for,
/// with no separate sort. Each live one is superseded with a preview built by
/// [`crate::eviction::build_preview`] — the same builder eviction's own default path routes
/// through (that function's own doc), so an evicted result and a pruned one read through
/// identical notice/head/tail/budget arithmetic rather than two.
///
/// **Selection stops** the moment accumulated `reclaimed_bytes >= deficit_bytes` or at
/// `prunable`'s end, whichever comes first (compaction.md §4.4). The check runs BEFORE each
/// node is considered, not after, so `deficit_bytes == 0` — nothing left to reclaim — prunes
/// zero nodes rather than one, and a batch that would cross the deficit on node *k* stops with
/// exactly *k* candidates, never *k + 1*.
///
/// **Skipping, two different ways, for two different reasons.** A node
/// [`ContextNode::shadowed`](hephaestus_events::ModelContext) already reports `true` — evicted
/// for size, most likely — is skipped rather than re-superseded: `AppendError::AlreadySuperseded`
/// must never surface from this function. A node a wider `Replace` already covers is simply
/// ABSENT from `ctx.nodes()` in the first place (`events::project`'s own `covered_by_higher`
/// excludes it entirely, it is not merely marked shadowed), so it is skipped for a structural
/// reason rather than a runtime check here — this walk cannot even see it to attempt anything.
///
/// **Batching.** The full candidate list — and therefore `nodes_pruned`, the batch total every
/// `Shadow` in it carries (compaction.md §4.2; `ShadowCause::Pruning`'s own doc cites
/// `SyntheticReason::TruncatedBatch`'s precedent: "named for the batch, not this call's
/// arguments") — is decided before anything is appended. `CompactionStarted` plus every
/// `Shadow` then go out in ONE [`EventSink::append_batch`] call: that method is all-or-nothing
/// on `SinkError::Invariant`, which is the property that makes a partially-applied prune
/// impossible. This is also the ordering proof (Global Constraint 18, pinned by a test below):
/// if `ctx` was captured before a `Shadow::Replace` landed on an overlapping range and this
/// function is called afterward, superseding the first affected node hits
/// `AppendError::AppendIntoShadowedRange` and the WHOLE batch — including every candidate before
/// it — is rejected, not just that one node.
///
/// `CompactionCompleted { shadow }` is necessarily a SEPARATE, final `append` after the batch
/// succeeds, not a member of the same batch: its own payload (the last `Shadow`'s `Seq`) is only
/// known once `append_batch` returns the `Seq`s it minted, and `EventSink` exposes no
/// `next_seq()` a caller could use to precompute it ahead of time (this plan adds exactly one
/// new `EventSink` method — Task 7's `summary_context` — and this is deliberately not a second
/// one). A bare `JournalEvent` carries no log-invariant of its own
/// (`EventLog::validate_journal`), so this second append can only ever fail on
/// `SinkError::Storage` — the same terminal, reload-to-converge failure `MemorySink`'s own doc
/// already names, not a new failure mode this function invents.
///
/// A batch that supersedes zero nodes appends NEITHER bracket event (Global Constraint 17): the
/// empty-candidate case returns before any `sink` call at all — not an empty
/// `CompactionStarted`/`CompactionCompleted` pair.
pub fn prune(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    ctx: &ModelContext,
    prunable: SurfaceRange,
    deficit_bytes: u64,
) -> Result<PruneReport, SinkError> {
    let mut candidates: Vec<PruneCandidate> = Vec::new();
    let mut reclaimed_bytes: u64 = 0;

    for node in ctx.nodes() {
        if reclaimed_bytes >= deficit_bytes {
            break;
        }
        let key = node.key();
        if node.shadowed() || key.lane() != Some(Lane::Results) || !prunable.contains(&key) {
            continue;
        }
        let NodeBody::ToolResult { content, .. } = node.body() else {
            continue;
        };

        let full = joined_text(content);
        let full_bytes = full.len() as u64;
        let evicted = Eviction {
            // compaction.md §4.2's named cost: the pruned body is no longer model-visible, but
            // it stays durable and addressable — this names the `Seq` a human client can fetch
            // with `log/eventsBySeq`, the honest pointer where eviction's own preview names a
            // side-car file path instead. No filesystem write, unlike eviction's.
            path: format!("this log, seq {}", node.source().0),
            bytes: full_bytes,
            tokens: estimate_tokens(&full),
        };
        let preview = build_preview(&full, &evicted);
        let preview_bytes = preview.len() as u64;

        reclaimed_bytes = reclaimed_bytes.saturating_add(full_bytes.saturating_sub(preview_bytes));
        candidates.push(PruneCandidate {
            target: key,
            preview,
        });
    }

    if candidates.is_empty() {
        return Ok(PruneReport::default());
    }

    let nodes_pruned = candidates.len() as u32;
    let mut drafts: Vec<(Timestamp, EventBody)> = Vec::with_capacity(candidates.len() + 1);
    drafts.push((
        clock.now(),
        EventBody::Journal(JournalEvent::CompactionStarted {
            range: prunable,
            strategy: CompactionStrategy::Prune,
        }),
    ));
    for candidate in &candidates {
        drafts.push((
            clock.now(),
            EventBody::Surface(SurfaceEvent::Shadow(Shadow {
                op: ShadowOp::Supersede {
                    target: candidate.target,
                },
                replacement: ShadowReplacement::ToolResult {
                    content: vec![ContentBlock::text(candidate.preview.clone())],
                },
                cause: ShadowCause::Pruning { nodes_pruned },
            })),
        ));
    }

    let seqs = sink.append_batch(&drafts)?;
    // `drafts[0]` is `CompactionStarted`; every seq after it is one `Shadow`, in the same
    // oldest-first order `candidates` was built in.
    let shadow_seqs: Vec<Seq> = seqs[1..].to_vec();
    let last_shadow = *shadow_seqs
        .last()
        .expect("candidates is non-empty, so the batch minted at least one Shadow Seq");

    sink.append(
        clock.now(),
        EventBody::Journal(JournalEvent::CompactionCompleted {
            shadow: last_shadow,
        }),
    )?;

    Ok(PruneReport {
        shadows: shadow_seqs,
        reclaimed_bytes,
    })
}

/// Tier 2's per-session circuit breaker (compaction.md §4.6). [`summarize`] takes this `&mut`
/// and increments it on every audit rejection (never on a provider failure — see
/// [`CompactionOutcome::Unavailable`]); once [`MAX_COMPACTION_REJECTIONS`] is reached,
/// [`SummaryBreaker::is_open`] answers `true` and every further [`summarize`] call
/// short-circuits to `CompactionOutcome::Rejected` without attempting a provider call.
///
/// Lives here, not on `Agent`, because compaction-plan.md Task 8 is what wires an `Agent` at
/// all — this struct is the seam that task hangs itself on (its own design note), one small
/// `pub struct` a caller owns and threads through, the same shape `TurnControls`/`NoControls`
/// already establish for a seam a later task attaches to a type this crate does not yet build.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct SummaryBreaker {
    rejections: u32,
}

impl SummaryBreaker {
    /// A fresh breaker: no rejections recorded yet.
    pub fn new() -> Self {
        Self { rejections: 0 }
    }

    /// `true` once [`MAX_COMPACTION_REJECTIONS`] audit rejections have been recorded — tier 2
    /// is disabled for the rest of the session from this point on (compaction.md §4.6). Tier 1
    /// ([`prune`]) takes no `SummaryBreaker` at all and is entirely unaffected: "it cannot be
    /// rejected, having nothing to audit" (compaction.md §4.6).
    pub fn is_open(&self) -> bool {
        self.rejections >= MAX_COMPACTION_REJECTIONS
    }

    fn record_rejection(&mut self) {
        self.rejections = self.rejections.saturating_add(1);
    }
}

/// What a compaction pass did (compaction.md §6.2). A closed set, matched exhaustively with no
/// `_` arm anywhere it appears (Global Constraint 10). Every non-`Compacted` member is an
/// honest answer to a well-formed request, not a failure — `sandbox::confine`'s doctrine
/// (`Enforcement::Unenforced` is reported, never an `Err`) at a fourth site
/// (Global Constraint 16).
///
/// **Owned by `core` as of this task** (compaction-plan.md Task 7's coordinator decision,
/// precedent `crates/server/src/vcs_map.rs` mapping a lower crate's type to a wire copy):
/// `protocol` gains its own copy in compaction-plan.md Task 9, and `server` maps between the
/// two in Task 10. This type never rides the wire directly.
#[derive(Clone, PartialEq, Debug)]
pub enum CompactionOutcome {
    /// A pass ran and appended shadows.
    Compacted {
        /// Which tier ran.
        strategy: CompactionStrategy,
        /// The steps the pass acted over.
        range: SurfaceRange,
        /// Every `Shadow` the pass appended, in append order (compaction.md §5.2's invariant,
        /// made explicit here so a caller need not derive it).
        shadows: Vec<Seq>,
        /// `Some` only for `Summarize`; the two counts `ShadowCause::Summary` also carries.
        tokens_before: Option<u64>,
        /// `Some` only for `Summarize`; see `tokens_before`.
        tokens_after: Option<u64>,
    },
    /// Nothing was eligible: fewer than two steps outside the retained tail, or every
    /// candidate already shadowed.
    NothingToDo,
    /// The summary was produced and refused (compaction.md §4.6), or the session's circuit
    /// breaker is open. History is intact — no `Shadow` was appended (Global Constraint 17);
    /// `reason` is the failing check, or the breaker's own explanation.
    Rejected {
        /// Which check failed, or why the breaker refused to attempt one.
        reason: String,
    },
    /// The preventive measurement is unavailable in this session (compaction.md §2.3), or the
    /// summarization request could not reach a provider at all (compaction.md §4.7).
    Unavailable {
        /// Which fact is missing.
        reason: CompactionUnavailable,
    },
    /// An explicit `range` names steps this log cannot legally compact (compaction.md §3.3).
    /// The params decoded perfectly, so this is an outcome and not a wire error.
    RangeIllegal {
        /// What made the range illegal.
        detail: String,
    },
}

/// Which fact a [`CompactionOutcome::Unavailable`] is missing (compaction.md §2.3, §4.7).
/// Matched exhaustively with no `_` arm anywhere it appears (Global Constraint 10).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CompactionUnavailable {
    /// `SessionConfig::context_window` is `None` — mirrors [`Readiness::NoContextWindow`].
    NoContextWindow,
    /// No usage has been observed yet — mirrors [`Readiness::NoUsageObserved`].
    NoUsageObserved,
    /// The budget arithmetic saturated to zero — mirrors [`Readiness::BudgetExhausted`].
    BudgetExhausted,
    /// The summarization request could not reach a provider — a transport error, a 401, or a
    /// stream that ended without a terminal event. Not an audit rejection (compaction.md §4.7:
    /// "compaction is not a step") and — see [`summarize`]'s doc — it never touches a
    /// [`SummaryBreaker`].
    NoProvider,
}

/// The total byte length of every surviving node's content in `ctx` — `Text`/`Thinking` bytes,
/// `Image` contributing nothing, the same accounting [`context_byte_length`] uses for a whole
/// session (compaction.md §4.4/§4.6). Used by [`summarize`]'s net-reclamation audit and its
/// `tokens_before` conversion.
///
/// Unlike [`context_byte_length`], this never adds a system prompt: `ctx` here is the narrowed
/// pre-summary projection [`EventSink::summary_context`] returns, and "the content it replaces"
/// (compaction.md §4.6 check 4) means the range's own nodes, not the summarizer's own prompt
/// (which is harness-authored, not part of the history being compacted).
fn narrowed_content_bytes(ctx: &ModelContext) -> u64 {
    ctx.nodes()
        .iter()
        .map(|node| match node.body() {
            NodeBody::User { content } => content_bytes(content),
            NodeBody::Assistant { content, .. } => content_bytes(content),
            NodeBody::ToolResult { content, .. } => content_bytes(content),
        })
        .sum()
}

/// Audit check 1 (compaction.md §4.6): terminality. Anything other than `StopReason::EndTurn`
/// — most importantly `MaxTokens` — means the response is truncated or otherwise incomplete: a
/// summary that lies about the history it replaces. (The spec prose names this
/// `StopReason::Completed`; this crate's actual variant for a normal stop is `EndTurn` — see
/// this task's completion note.)
fn audit_terminality(stop_reason: StopReason) -> Result<(), String> {
    if stop_reason == StopReason::EndTurn {
        Ok(())
    } else {
        Err(format!(
            "summary rejected: the model did not finish normally (stop_reason = {stop_reason:?})"
        ))
    }
}

/// Audit check 2 (compaction.md §4.6): no tool calls. Structurally near-impossible given
/// [`EventSink::summary_context`]'s empty tool set — kept because "near" is not "is", and a
/// normalizer can surface a tool block a dialect emitted anyway.
fn audit_no_tool_calls(calls: &[ToolCallRef]) -> Result<(), String> {
    if calls.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "summary rejected: the model issued {} tool call(s) despite an empty tool set",
            calls.len()
        ))
    }
}

/// Audit check 3 (compaction.md §4.6): non-empty. At least one non-whitespace `Text` block —
/// an empty summary replacing a range is a silent deletion wearing a compaction's name.
/// `Thinking` does not count: it is the model's private reasoning, not the replacement content
/// a continuing session would actually see.
fn audit_non_empty(content: &[ContentBlock]) -> Result<(), String> {
    let has_text = content.iter().any(|block| match block {
        ContentBlock::Text { text } => !text.trim().is_empty(),
        ContentBlock::Thinking { .. } | ContentBlock::Image { .. } => false,
    });
    if has_text {
        Ok(())
    } else {
        Err("summary rejected: the response had no non-whitespace text".to_string())
    }
}

/// Audit check 4 (compaction.md §4.6): net reclamation. A "summary" that is not strictly
/// smaller than the content it replaces makes the compaction a net loss and breaks the cache
/// for nothing.
fn audit_net_reclamation(before_bytes: u64, after_bytes: u64) -> Result<(), String> {
    if after_bytes < before_bytes {
        Ok(())
    } else {
        Err(format!(
            "summary rejected: the summary ({after_bytes} bytes) is not smaller than the \
             content it replaces ({before_bytes} bytes)"
        ))
    }
}

/// Records one audit rejection: increments `breaker`, appends `CompactionRejected` — never a
/// `Shadow` (Global Constraint 17: history stays untouched) — and returns the outcome. When
/// this rejection is the one that trips [`MAX_COMPACTION_REJECTIONS`], the logged reason names
/// the breaker opening, per compaction.md §4.6: "the final `CompactionRejected`'s `reason`
/// says so."
fn reject(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    breaker: &mut SummaryBreaker,
    reason: String,
) -> Result<CompactionOutcome, SinkError> {
    breaker.record_rejection();
    let reason = if breaker.is_open() {
        format!(
            "{reason}; the circuit breaker opened after {MAX_COMPACTION_REJECTIONS} \
             rejections — tier 2 is disabled for this session"
        )
    } else {
        reason
    };
    sink.append(
        clock.now(),
        EventBody::Journal(JournalEvent::CompactionRejected {
            reason: reason.clone(),
        }),
    )?;
    Ok(CompactionOutcome::Rejected { reason })
}

/// A provider failure — a transport error, a 401, or a stream that ended without a terminal
/// event. Not an audit rejection (compaction.md §4.7: "compaction is not a step") and never
/// touches `breaker` (contrast [`reject`]). Still appends `CompactionRejected` so, in this
/// function's own words, "the session's log still says what happened" even though the caller
/// sees `Unavailable`, not `Rejected`.
fn provider_failure(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    message: String,
) -> Result<CompactionOutcome, SinkError> {
    let reason = format!("compaction summarization request failed: {message}");
    sink.append(
        clock.now(),
        EventBody::Journal(JournalEvent::CompactionRejected { reason }),
    )?;
    Ok(CompactionOutcome::Unavailable {
        reason: CompactionUnavailable::NoProvider,
    })
}

/// Tier 2 (compaction.md §4.2, §4.5, §4.6; compaction-plan.md Task 7): the summarization
/// request, its audit, and the accept/reject write.
///
/// **The request.** [`EventSink::summary_context`] narrows the log to `range`, post-shadow,
/// with `tools: vec![]` and [`SUMMARIZER_PROMPT`] in place of the session's own prompt — a real
/// projection of a real log, never a hand-built context (Global Constraint 20).
/// `provider.shape(&narrowed, &cfg.params, sink.blobs())` reuses the session's params verbatim,
/// and `provider.stream` runs through [`into_terminal_stream`], exactly as `step.rs` does, so a
/// pre-stream `shape` failure and a mid-stream `Err` share one handling path
/// ([`provider_failure`]).
///
/// **`bytes_per_token`** is the ratio [`bytes_per_token`] (this module's sibling function)
/// calibrates from the session's most recent measurement (compaction.md §4.4). The caller
/// computes it once and shares it between tier 1's deficit-in-bytes accounting and this
/// function's `tokens_before`/`tokens_after` conversion — this function does not recompute its
/// own, because the narrowed context it builds has no `latest_input` history of its own to
/// calibrate from. compaction.md §11's worked example is the proof this is the intended
/// reading: 402 000 bytes replaced, `bytes_per_token = 3` ⇒ `tokens_before = 134 000`, exactly
/// the division, not a separate byte-based heuristic.
///
/// **`tokens_after`** prefers the provider's own reported `usage.output` for THIS request when
/// present — the real, measured cost of the summary that was actually produced (§11's
/// `output: 890` becoming `tokens_after: 890` verbatim) — and falls back to the same
/// `bytes_per_token` division over the summary's own byte length only when the provider
/// reported no usage at all, symmetric with `tokens_before`.
///
/// **`MetricSample::Tokens`** is appended when the provider reported usage, mirroring
/// `step.rs`'s own "a `None` usage never emits a zeroed metric" discipline — and that is the
/// ONLY metric variant this function ever appends. Global Constraint 19: `summarize` never
/// touches a witness — it has no witness parameter at all, structurally, so it cannot update
/// one — and it emits no cache-lineage sample of any kind: `MetricSample` has exactly two other
/// variants this function could reach for and reaches for neither.
///
/// **Accept vs. reject.** compaction.md §4.6's four checks run in order — [`audit_terminality`],
/// [`audit_no_tool_calls`], [`audit_non_empty`], [`audit_net_reclamation`] — each a named
/// function with its own named test. The first failure short-circuits to [`reject`]: a
/// `CompactionRejected` and **no** `Shadow` (Global Constraint 17). Acceptance appends exactly
/// one `Shadow { Replace { range }, User { summary }, Summary { model, tokens_before,
/// tokens_after } }`, bracketed by `CompactionStarted`/`CompactionCompleted` naming that
/// `Shadow`'s own `Seq` (compaction.md §5.2).
///
/// **The circuit breaker.** `breaker.is_open()` is checked first and short-circuits with no
/// provider call at all once tripped; every audit rejection increments it via [`reject`].
///
/// Global Constraint 1: one blocking `provider.stream` call, on the calling thread — no
/// `std::thread::scope`, unlike `step.rs`'s tool overlap, because there is nothing here to
/// overlap with.
pub fn summarize(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    provider: &dyn Provider,
    cfg: &SessionConfig,
    range: SurfaceRange,
    bytes_per_token: u64,
    breaker: &mut SummaryBreaker,
) -> Result<CompactionOutcome, SinkError> {
    if breaker.is_open() {
        let reason = format!(
            "tier 2 is disabled for this session: the circuit breaker opened after \
             {MAX_COMPACTION_REJECTIONS} rejections"
        );
        sink.append(
            clock.now(),
            EventBody::Journal(JournalEvent::CompactionRejected {
                reason: reason.clone(),
            }),
        )?;
        return Ok(CompactionOutcome::Rejected { reason });
    }

    // Floored at 1, same discipline as `bytes_per_token`'s own return value — never a divide
    // by zero below.
    let bpt = bytes_per_token.max(1);

    let narrowed = sink.summary_context(range, SystemPrompt(SUMMARIZER_PROMPT.to_string()))?;
    let before_bytes = narrowed_content_bytes(&narrowed);
    let tokens_before = before_bytes / bpt;

    sink.append(
        clock.now(),
        EventBody::Journal(JournalEvent::CompactionStarted {
            range,
            strategy: CompactionStrategy::Summarize,
        }),
    )?;

    let shaped = match provider.shape(&narrowed, &cfg.params, sink.blobs()) {
        Ok(shaped) => shaped,
        Err(err) => return provider_failure(sink, clock, err.message),
    };

    let stream = into_terminal_stream(provider.stream(&shaped));
    let mut message_content: Vec<ContentBlock> = Vec::new();
    let mut calls: Vec<ToolCallRef> = Vec::new();
    let mut finished = None;

    for event in stream {
        match event {
            Ok(
                ProviderEvent::MessageStarted { .. }
                | ProviderEvent::BlockStarted { .. }
                | ProviderEvent::Delta { .. }
                | ProviderEvent::ToolBatchInvalidated { .. },
            ) => {}
            Ok(ProviderEvent::BlockFinished { content, .. }) => message_content.push(content),
            Ok(ProviderEvent::ToolCallParsed { call, .. }) => calls.push(call),
            Ok(ProviderEvent::Finished {
                stop_reason, usage, ..
            }) => {
                finished = Some((stop_reason, usage));
                break;
            }
            Err(err) => return provider_failure(sink, clock, err.message),
        }
    }

    let Some((stop_reason, usage)) = finished else {
        return provider_failure(
            sink,
            clock,
            "provider stream ended without a terminal Finished or Err".to_string(),
        );
    };

    // `usage: None` emits NOTHING — the same "absence, not a zero" honesty `step.rs` already
    // documents for the ordinary step loop.
    if let Some(u) = usage {
        sink.append(
            clock.now(),
            EventBody::Journal(JournalEvent::Metric {
                sample: MetricSample::Tokens {
                    model: shaped.witness.model.clone(),
                    input: u.input,
                    output: u.output,
                    cache_read: u.cache_read,
                    cache_write: u.cache_write,
                },
            }),
        )?;
    }

    if let Err(reason) = audit_terminality(stop_reason) {
        return reject(sink, clock, breaker, reason);
    }
    if let Err(reason) = audit_no_tool_calls(&calls) {
        return reject(sink, clock, breaker, reason);
    }
    if let Err(reason) = audit_non_empty(&message_content) {
        return reject(sink, clock, breaker, reason);
    }
    let after_bytes = content_bytes(&message_content);
    if let Err(reason) = audit_net_reclamation(before_bytes, after_bytes) {
        return reject(sink, clock, breaker, reason);
    }

    let tokens_after = match usage {
        Some(u) => u.output,
        None => after_bytes / bpt,
    };

    let shadow = Shadow {
        op: ShadowOp::Replace { range },
        replacement: ShadowReplacement::User {
            content: message_content,
        },
        cause: ShadowCause::Summary {
            model: shaped.witness.model.clone(),
            tokens_before,
            tokens_after,
        },
    };
    let shadow_seq = sink.append(
        clock.now(),
        EventBody::Surface(SurfaceEvent::Shadow(shadow)),
    )?;
    sink.append(
        clock.now(),
        EventBody::Journal(JournalEvent::CompactionCompleted { shadow: shadow_seq }),
    )?;

    Ok(CompactionOutcome::Compacted {
        strategy: CompactionStrategy::Summarize,
        range,
        shadows: vec![shadow_seq],
        tokens_before: Some(tokens_before),
        tokens_after: Some(tokens_after),
    })
}

/// The seam a caller extends to react to a completed compaction (compaction.md §8.1, M3;
/// compaction-plan.md Task 8) — `core`-defined, exactly [`crate::controls::TurnControls`]'s
/// shape: one method, plus a [`NoHooks`] default. todo's re-injection and skills' catalog
/// re-append land here, as extensions of `server`'s implementor rather than new implementations
/// of this trait — this task ships the trait and [`NoHooks`] only.
///
/// **One method, not two.** A `before` half was drafted and rejected: memory.md §5.2 found its
/// only apparent consumer already survives compaction structurally — memory lives in the
/// `Preamble`, which is unshadowable — so a hook with zero consumers is not shipped
/// (design.md 1.7). `before` lands the day a subsystem actually wants the range before it
/// disappears; it is one method on this trait when it arrives, not a second trait.
///
/// **The trap, stated once so no implementor rediscovers it by a rejected append:** `at` is the
/// step that immediately follows `range.last_step()` in projection order — never a step inside
/// the shadowed range. An append at any step `<= range.last_step()` is permanently rejected by
/// `AppendError::AppendIntoShadowedRange` (`crates/events/src/log.rs`): the shadow's `Seq` is
/// lower than any append that could follow, so there is no retry that recovers from choosing
/// wrong here. `first_free_slot` is the next unoccupied `Lane::Prelude` slot at `at`; the
/// returned `u16` is the next free slot after whatever this call appended, so two hook
/// extensions (todo's re-injection, skills' catalog) compose in one pass — each threads the
/// other's return value through as its own `first_free_slot`.
pub trait CompactionHooks {
    /// Called once, AFTER `CompactionCompleted`, with the pass's outcome. todo's re-injection
    /// and skills' catalog re-append land here (extensions of `server`'s implementor, not new
    /// impls).
    fn after(
        &mut self,
        sink: &mut dyn EventSink,
        clock: &dyn Clock,
        outcome: &CompactionOutcome,
        at: StepId,
        first_free_slot: u16,
    ) -> Result<u16, SinkError>;
}

/// The default seam: no hook, ever (compaction.md §8.1). An `Agent` whose caller never called
/// `Agent::set_compaction_hooks` behaves identically to one wired with this — the production
/// wiring (`server`'s `ServerCompactionHooks`) is explicit rather than reached by omission
/// (compaction-plan.md Task 10).
pub struct NoHooks;

impl CompactionHooks for NoHooks {
    fn after(
        &mut self,
        _sink: &mut dyn EventSink,
        _clock: &dyn Clock,
        _outcome: &CompactionOutcome,
        _at: StepId,
        first_free_slot: u16,
    ) -> Result<u16, SinkError> {
        Ok(first_free_slot)
    }
}

/// What kind of [`pass`] to run, and how it picks its cut and its stopping point
/// (compaction.md §2.2, §4.2-§4.4, §6.1) — the three ways this crate ever calls `pass`, each
/// carrying exactly what it needs and nothing a caller could get wrong.
pub enum PassRequest {
    /// Trigger 1 (preventive, automatic, §2.2 rule 1): the harness picks the cut via
    /// [`choose_cut`] and computes the deficit from `tokens`/`cfg` (§2.4). Also the manual
    /// path's `range: None` case (§6.1) — the same computation, from whatever `TokenHistory`
    /// the caller has on hand. `Unavailable` (mirroring [`Readiness`]) when the deficit cannot
    /// be computed at all.
    Measured(TokenHistory),
    /// Trigger 2 (reactive, automatic, §2.5): the harness picks the cut via [`choose_cut`], but
    /// runs with NO budget arithmetic — "the provider already said we were over," so there is
    /// nothing to compare a reclaimed-byte count against. Tier 1 never stops early and tier 2
    /// always follows it, together compacting everything the cut allows. `tokens.latest_input`,
    /// when available, still calibrates tier 2's `bytes_per_token` accounting; its absence
    /// falls back to the same 1-byte-per-token floor [`bytes_per_token`] itself uses.
    Maximal(TokenHistory),
    /// Trigger 3 (manual, §6.1): a caller-supplied range. Never computes a deficit — "explicit
    /// range → runs without budget math," the same no-early-stop rule [`PassRequest::Maximal`]
    /// uses — and is rejected as [`CompactionOutcome::RangeIllegal`] before either tier runs if
    /// `range` contains a step the caller reports as `unanswered` (compaction.md §3.2, §3.3).
    /// `strategy: None` still escalates over this same range; `Some(_)` runs EXACTLY that tier
    /// and does not escalate — "how an experiment isolates one tier's contribution."
    Explicit {
        /// The steps to compact — never derived from [`choose_cut`] for this variant.
        range: SurfaceRange,
        /// `None` escalates; `Some(_)` runs exactly that tier.
        strategy: Option<CompactionStrategy>,
        /// Calibrates tier 2's `bytes_per_token` accounting, same floor-on-absence rule as
        /// [`PassRequest::Maximal`].
        tokens: TokenHistory,
    },
}

/// [`bytes_per_token`] needs a measured `latest_input`; a pass with no budget arithmetic
/// ([`PassRequest::Maximal`], [`PassRequest::Explicit`]) may have none at all — the reactive
/// trigger can fire on a session's very first request, before any `MetricSample::Tokens` has
/// landed. Falls back to the same 1-byte-per-token floor `bytes_per_token` itself uses for a
/// degenerate ratio, rather than refusing tier 2's byte accounting altogether.
fn bytes_per_token_or_floor(ctx: &ModelContext, latest_input: Option<u64>) -> u64 {
    match latest_input {
        Some(v) => bytes_per_token(ctx, v),
        None => 1,
    }
}

/// The step immediately after `step` in projection order — the next entry [`live_steps`]
/// would report following it. This is the hook's `at` (compaction.md §8.1: "the step that
/// follows the shadowed range"). Reads `ctx` from BEFORE the pass's own shadow was applied,
/// deliberately: a tier 2 `Replace` removes `range.last_step()` itself from a POST-pass
/// `live_steps` (every node at that step becomes covered, indistinguishable from a step that
/// never existed), so searching the post-pass projection for `step` would fail exactly when
/// `step` is a tier 2 range's own last step. The pre-pass projection still has it, and — since
/// every range [`pass`] builds ends at least `RETAINED_TAIL_STEPS`/`PRUNE_PROTECT_STEPS` short
/// of the newest live step — the following entry always exists.
fn step_after(ctx: &ModelContext, step: StepId) -> Option<StepId> {
    let steps = live_steps(ctx);
    let index = steps.iter().position(|s| *s == step)?;
    steps.get(index + 1).copied()
}

/// The next unoccupied `Lane::Prelude` slot at `step` — the hook's `first_free_slot`
/// (compaction.md §8.1). Read from the POST-pass projection (`pass`'s own re-read of
/// `sink.context()`), per that field's own doc: neither tier ever appends INTO the step this is
/// computed for (it sits strictly after every range either tier acts on), so pre- and post-pass
/// occupancy agree here in practice — reading post-pass is the literal, always-correct answer
/// rather than one that merely happens not to have drifted yet.
// hooks-plan.md Task 6: `pub(crate)`, not private — `turn.rs`'s own step boundary calls this a
// second time, to compute the free slot for a `PostToolUse` hook's injected `UserMessage`
// (hooks.md §4.2.1). No second slot-finder is written; this is the same live computation
// `Agent::run_compaction_pass`'s call site above already uses.
pub(crate) fn next_prelude_slot(ctx: &ModelContext, step: StepId) -> u16 {
    ctx.nodes()
        .iter()
        .filter_map(|node| match node.key() {
            SurfaceKey::Node {
                step: s,
                lane: Lane::Prelude,
                slot,
            } if s == step => Some(slot),
            _ => None,
        })
        .max()
        .map_or(0, |slot| slot + 1)
}

/// [`pass`]'s internal, request-agnostic plan, resolved once per [`PassRequest`] variant: which
/// two ranges to act over, how many bytes tier 1 may reclaim before stopping early, an optional
/// single-tier override, and the `TokenHistory` tier 2's own accounting calibrates from.
struct ResolvedPass {
    prunable: SurfaceRange,
    summarizable: SurfaceRange,
    deficit_bytes: u64,
    strategy: Option<CompactionStrategy>,
    tokens: TokenHistory,
}

/// The escalation driver (compaction.md §4.2-§4.7, §6.1; compaction-plan.md Task 8): tier 1
/// ([`prune`]), re-measured in bytes (§4.4), tier 2 ([`summarize`]) iff tier 1 stopped short,
/// then [`CompactionHooks::after`] — once, and only when the pass actually compacted something
/// (there is no `CompactionCompleted` to fire "after" otherwise). `request` decides the cut and
/// the stopping rule — see [`PassRequest`]'s own doc for each variant.
///
/// An explicit `strategy` (only reachable through [`PassRequest::Explicit`]) runs EXACTLY that
/// tier and does not escalate: for `Summarize`, [`prune`] is never called at all, not merely run
/// to no effect.
///
/// `unanswered` is a plain argument for the same reason [`choose_cut`]'s is: it keeps this
/// function callable with no `EventSink` read beyond `sink.context()`/`sink.summary_context()`,
/// and testable without a running turn (compaction.md §3.2, §3.3 — "the check exists for the
/// manual path and for the reactive path mid-recovery").
///
/// Global Constraint 1: every provider call this function can make — there is at most one,
/// inside [`summarize`] — is blocking, on the calling thread (compaction.md §4.7).
#[allow(clippy::too_many_arguments)]
pub fn pass(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    provider: &dyn Provider,
    cfg: &SessionConfig,
    hooks: &mut dyn CompactionHooks,
    breaker: &mut SummaryBreaker,
    unanswered: &[StepId],
    request: PassRequest,
) -> Result<CompactionOutcome, SinkError> {
    let ctx = sink.context()?;

    let resolved = match request {
        PassRequest::Measured(tokens) => {
            let readiness = readiness(cfg, &tokens);
            match readiness {
                Readiness::Ready { .. } => {}
                Readiness::NoContextWindow => {
                    return Ok(CompactionOutcome::Unavailable {
                        reason: CompactionUnavailable::NoContextWindow,
                    });
                }
                Readiness::NoUsageObserved => {
                    return Ok(CompactionOutcome::Unavailable {
                        reason: CompactionUnavailable::NoUsageObserved,
                    });
                }
                Readiness::BudgetExhausted => {
                    return Ok(CompactionOutcome::Unavailable {
                        reason: CompactionUnavailable::BudgetExhausted,
                    });
                }
            }
            let Cut::Chosen {
                summarizable,
                prunable,
            } = choose_cut(&ctx, unanswered)
            else {
                return Ok(CompactionOutcome::NothingToDo);
            };
            let deficit_bytes = deficit_tokens(&readiness)
                .saturating_mul(bytes_per_token_or_floor(&ctx, tokens.latest_input));
            ResolvedPass {
                prunable,
                summarizable,
                deficit_bytes,
                strategy: None,
                tokens,
            }
        }
        PassRequest::Maximal(tokens) => {
            let Cut::Chosen {
                summarizable,
                prunable,
            } = choose_cut(&ctx, unanswered)
            else {
                return Ok(CompactionOutcome::NothingToDo);
            };
            ResolvedPass {
                prunable,
                summarizable,
                deficit_bytes: u64::MAX,
                strategy: None,
                tokens,
            }
        }
        PassRequest::Explicit {
            range,
            strategy,
            tokens,
        } => {
            if unanswered.iter().any(|step| range.contains_step(*step)) {
                return Ok(CompactionOutcome::RangeIllegal {
                    detail: format!(
                        "range {range:?} contains a step with a declared-or-dispatched but \
                         unanswered call"
                    ),
                });
            }
            ResolvedPass {
                prunable: range,
                summarizable: range,
                deficit_bytes: u64::MAX,
                strategy,
                tokens,
            }
        }
    };

    let outcome = run_tiers(sink, clock, provider, cfg, breaker, &ctx, resolved)?;

    if let CompactionOutcome::Compacted { range, .. } = &outcome {
        let at = step_after(&ctx, range.last_step()).expect(
            "every range `pass` builds ends short of the newest live step (RETAINED_TAIL_STEPS \
             / PRUNE_PROTECT_STEPS both reserve at least one step past it)",
        );
        let post = sink.context()?;
        let first_free_slot = next_prelude_slot(&post, at);
        hooks.after(sink, clock, &outcome, at, first_free_slot)?;
    }

    Ok(outcome)
}

/// [`pass`]'s tier 1 / re-measure / tier 2 body, split out so [`pass`] itself reads as: resolve
/// a request into a plan, run the tiers, fire the hook. See [`pass`]'s own doc for the
/// escalation rules this implements.
fn run_tiers(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    provider: &dyn Provider,
    cfg: &SessionConfig,
    breaker: &mut SummaryBreaker,
    ctx: &ModelContext,
    resolved: ResolvedPass,
) -> Result<CompactionOutcome, SinkError> {
    let ResolvedPass {
        prunable,
        summarizable,
        deficit_bytes,
        strategy,
        tokens,
    } = resolved;

    if strategy == Some(CompactionStrategy::Summarize) {
        let bpt = bytes_per_token_or_floor(ctx, tokens.latest_input);
        return summarize(sink, clock, provider, cfg, summarizable, bpt, breaker);
    }

    let report = prune(sink, clock, ctx, prunable, deficit_bytes)?;
    let reclaimed_bytes = report.reclaimed_bytes;
    let tier1 = if report.shadows.is_empty() {
        CompactionOutcome::NothingToDo
    } else {
        CompactionOutcome::Compacted {
            strategy: CompactionStrategy::Prune,
            range: prunable,
            shadows: report.shadows,
            tokens_before: None,
            tokens_after: None,
        }
    };

    if strategy == Some(CompactionStrategy::Prune) || reclaimed_bytes >= deficit_bytes {
        return Ok(tier1);
    }

    let bpt = bytes_per_token_or_floor(ctx, tokens.latest_input);
    let tier2 = summarize(sink, clock, provider, cfg, summarizable, bpt, breaker)?;
    match tier2 {
        CompactionOutcome::Compacted { .. } => Ok(tier2),
        // compaction.md §4.6: "tier 1's result stands, tier 2 is skipped for this pass" — on a
        // rejection or an unreachable provider, tier 1's own `Compacted` (if it has one) is the
        // pass's final answer; only when tier 1 did nothing either does `tier2`'s own honest
        // report (Rejected/Unavailable) become the pass's answer.
        CompactionOutcome::Rejected { .. }
        | CompactionOutcome::Unavailable { .. }
        // `summarize` never actually produces either of these — Global Constraint 10 still
        // requires this match to be exhaustive against the whole `CompactionOutcome` enum, so
        // they fall back to the same "tier 1 stands, else tier 2's report" rule rather than
        // assuming a shape `summarize` cannot produce.
        | CompactionOutcome::NothingToDo
        | CompactionOutcome::RangeIllegal { .. } => match tier1 {
            CompactionOutcome::Compacted { .. } => Ok(tier1),
            _ => Ok(tier2),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use hephaestus_events::{
        AppendError, AssistantMessage, BlobSource, ContentBlock, DrainMode, ErrorClass, EventBody,
        JournalEvent, Preamble, SessionId, Shadow, ShadowCause, ShadowOp, ShadowReplacement,
        StepId, StopReason, SurfaceEvent, SystemPrompt, Timestamp, ToolCallId, ToolCallRef,
        ToolOutcome, ToolResult, ToolSchemaSnapshot, UserMessage, UserOrigin,
    };
    use hephaestus_providers::{
        CacheObservation, PrefixWitness, ProviderError, ProviderStream, RequestParams,
        ShapedRequest, ShapingDiagnostics, Usage,
    };

    use super::*;
    use crate::sink::{EventSink, FixedClock, MemorySink};

    fn session_config(context_window: Option<u32>, max_output_tokens: u32) -> SessionConfig {
        SessionConfig {
            cwd: PathBuf::from("/tmp/session"),
            params: RequestParams {
                model: "test-model".to_string(),
                max_output_tokens,
                temperature: None,
                top_p: None,
                stop_sequences: vec![],
                reasoning_effort: None,
            },
            eviction_dir: PathBuf::from("/tmp/session/evicted"),
            drain_mode: DrainMode::OneAtATime,
            context_window,
        }
    }

    // --- Readiness, one test per variant, by name ---------------------------------------

    #[test]
    fn readiness_is_ready_with_the_2_4_arithmetic() {
        // window=1000, preamble=100, reserve=200 => body_budget = 700
        // latest_input=400 => body_tokens = 300
        let cfg = session_config(Some(1000), 200);
        let tokens = TokenHistory {
            preamble_tokens: Some(100),
            latest_input: Some(400),
        };

        assert_eq!(
            readiness(&cfg, &tokens),
            Readiness::Ready {
                body_tokens: 300,
                body_budget: 700,
            }
        );
    }

    #[test]
    fn readiness_is_no_context_window_when_unconfigured() {
        let cfg = session_config(None, 200);
        let tokens = TokenHistory {
            preamble_tokens: Some(100),
            latest_input: Some(400),
        };

        assert_eq!(readiness(&cfg, &tokens), Readiness::NoContextWindow);
    }

    #[test]
    fn readiness_is_no_usage_observed_when_preamble_missing() {
        let cfg = session_config(Some(1000), 200);
        let tokens = TokenHistory {
            preamble_tokens: None,
            latest_input: Some(400),
        };

        assert_eq!(readiness(&cfg, &tokens), Readiness::NoUsageObserved);
    }

    #[test]
    fn readiness_is_no_usage_observed_when_latest_missing() {
        let cfg = session_config(Some(1000), 200);
        let tokens = TokenHistory {
            preamble_tokens: Some(100),
            latest_input: None,
        };

        assert_eq!(readiness(&cfg, &tokens), Readiness::NoUsageObserved);
    }

    #[test]
    fn readiness_is_budget_exhausted_when_preamble_and_reserve_consume_the_window() {
        // window=100, preamble=60, reserve=50 => 100 - 60 = 40, 40 - 50 saturates to 0.
        let cfg = session_config(Some(100), 50);
        let tokens = TokenHistory {
            preamble_tokens: Some(60),
            latest_input: Some(90),
        };

        assert_eq!(readiness(&cfg, &tokens), Readiness::BudgetExhausted);
    }

    #[test]
    fn readiness_budget_exhausted_saturates_rather_than_underflows_when_far_over() {
        // preamble + reserve is far larger than the window: a plain subtraction would
        // underflow a u64 and panic; saturating arithmetic must still land on 0 => BudgetExhausted.
        let cfg = session_config(Some(50), 500);
        let tokens = TokenHistory {
            preamble_tokens: Some(500),
            latest_input: Some(500),
        };

        assert_eq!(readiness(&cfg, &tokens), Readiness::BudgetExhausted);
    }

    // --- The threshold fires at exactly the boundary, and not one token before ----------

    #[test]
    fn should_compact_fires_at_exactly_the_boundary() {
        // body_budget=100, COMPACTION_TRIGGER_PERCENT=85 => fires when body_tokens*100 >= 8500,
        // i.e. body_tokens >= 85 exactly.
        let r = Readiness::Ready {
            body_tokens: 85,
            body_budget: 100,
        };
        assert!(should_compact(&r));
    }

    #[test]
    fn should_compact_does_not_fire_one_token_before_the_boundary() {
        let r = Readiness::Ready {
            body_tokens: 84,
            body_budget: 100,
        };
        assert!(!should_compact(&r));
    }

    #[test]
    fn should_compact_is_false_for_every_non_ready_variant() {
        assert!(!should_compact(&Readiness::NoContextWindow));
        assert!(!should_compact(&Readiness::NoUsageObserved));
        assert!(!should_compact(&Readiness::BudgetExhausted));
    }

    // --- deficit_tokens ------------------------------------------------------------------

    #[test]
    fn deficit_tokens_is_zero_when_not_firing() {
        let r = Readiness::Ready {
            body_tokens: 84,
            body_budget: 100,
        };
        assert_eq!(deficit_tokens(&r), 0);
    }

    #[test]
    fn deficit_tokens_is_zero_for_every_non_ready_variant() {
        assert_eq!(deficit_tokens(&Readiness::NoContextWindow), 0);
        assert_eq!(deficit_tokens(&Readiness::NoUsageObserved), 0);
        assert_eq!(deficit_tokens(&Readiness::BudgetExhausted), 0);
    }

    #[test]
    fn deficit_tokens_is_body_tokens_minus_the_target_when_firing() {
        // body_budget=100, target = 100*60/100 = 60; body_tokens=85 => deficit = 25.
        let r = Readiness::Ready {
            body_tokens: 85,
            body_budget: 100,
        };
        assert_eq!(deficit_tokens(&r), 25);
    }

    // --- bytes_per_token -------------------------------------------------------------------

    fn context_with(system_prompt: &str, user_text: &str) -> ModelContext {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt(system_prompt.to_string()),
                tools: vec![],
            })),
        )
        .unwrap();
        sink.append(
            Timestamp(1),
            EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step: StepId::new(0, 0),
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::text(user_text)],
            })),
        )
        .unwrap();
        sink.context().unwrap()
    }

    #[test]
    fn bytes_per_token_computes_the_measured_ratio() {
        // system_prompt "abcdefgh" (8 bytes) + user_text of 792 bytes => context_bytes = 800.
        let ctx = context_with("abcdefgh", &"x".repeat(792));
        assert_eq!(bytes_per_token(&ctx, 100), 8);
    }

    #[test]
    fn bytes_per_token_floors_at_1_when_latest_input_exceeds_context_bytes() {
        // system_prompt "abc" (3 bytes) + user_text "hello" (5 bytes) => context_bytes = 8, a
        // real case for a very short context: a small fixture whose byte count is smaller than
        // the provider-reported token count.
        let ctx = context_with("abc", "hello");
        assert_eq!(bytes_per_token(&ctx, 1000), 1);
    }

    #[test]
    fn bytes_per_token_never_divides_by_zero() {
        let ctx = context_with("abc", "hello");
        assert_eq!(bytes_per_token(&ctx, 0), 1);
    }

    // --- choose_cut ------------------------------------------------------------------------

    /// A `Preamble` plus `steps` bare `AssistantMessage`s, one per step number `0..steps`,
    /// each declaring zero calls (`StopReason::EndTurn`) so no `ToolResult` is needed to keep
    /// the log's own append checks satisfied. Enough to give [`choose_cut`] a live step for
    /// every position without any tool-call machinery this module doesn't exercise.
    fn assistant_only_log(steps: u32) -> MemorySink {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("sys".to_string()),
                tools: vec![],
            })),
        )
        .unwrap();
        for step in 0..steps {
            sink.append(
                Timestamp(u64::from(step) + 1),
                EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                    step: StepId::new(0, step),
                    content: vec![ContentBlock::text("ok")],
                    calls: vec![],
                    stop_reason: StopReason::EndTurn,
                    source_deltas: vec![],
                })),
            )
            .unwrap();
        }
        sink
    }

    /// [`assistant_only_log`] for `before` steps, a `Shadow::Replace` over
    /// `0..=through` (a `User` summary, as check 6a requires), then `extra` more bare
    /// `AssistantMessage` steps continuing from `before`. Gives [`choose_cut`] a log whose
    /// `first_live` is genuinely past an existing compaction, per compaction.md §3.2.
    fn log_with_replace(before: u32, through: u32, extra: u32) -> MemorySink {
        let mut sink = assistant_only_log(before);
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, through)).unwrap();
        sink.append(
            Timestamp(1_000),
            EventBody::Surface(SurfaceEvent::Shadow(Shadow {
                op: ShadowOp::Replace { range },
                replacement: ShadowReplacement::User {
                    content: vec![ContentBlock::text("<pruned>")],
                },
                cause: ShadowCause::Pruning {
                    nodes_pruned: through + 1,
                },
            })),
        )
        .unwrap();
        for step in before..(before + extra) {
            sink.append(
                Timestamp(2_000 + u64::from(step)),
                EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                    step: StepId::new(0, step),
                    content: vec![ContentBlock::text("ok")],
                    calls: vec![],
                    stop_reason: StopReason::EndTurn,
                    source_deltas: vec![],
                })),
            )
            .unwrap();
        }
        sink
    }

    #[test]
    fn choose_cut_is_nothing_to_do_below_retained_tail_plus_two() {
        // One step short of the `RETAINED_TAIL_STEPS + 2` floor: a summarizable head of a
        // single step, which compaction.md §3.2 rules out on its own.
        let sink = assistant_only_log(RETAINED_TAIL_STEPS + 1);
        let ctx = sink.context().unwrap();
        assert_eq!(choose_cut(&ctx, &[]), Cut::NothingToDo);
    }

    #[test]
    fn choose_cut_retains_the_tail_exactly() {
        let total = RETAINED_TAIL_STEPS + 2;
        let sink = assistant_only_log(total);
        let ctx = sink.context().unwrap();

        let Cut::Chosen { summarizable, .. } = choose_cut(&ctx, &[]) else {
            panic!("expected a cut over {total} steps");
        };

        // n - RETAINED_TAIL_STEPS, both sides of the boundary asserted by step number.
        let last_summarizable = StepId::new(0, total - 1 - RETAINED_TAIL_STEPS);
        let first_retained = StepId::new(0, total - RETAINED_TAIL_STEPS);
        assert_eq!(summarizable.last_step(), last_summarizable);
        assert!(summarizable.contains_step(last_summarizable));
        assert!(!summarizable.contains_step(first_retained));
    }

    #[test]
    fn choose_cut_prunable_extends_past_summarizable_by_retained_minus_protect() {
        let total = RETAINED_TAIL_STEPS + 2;
        let sink = assistant_only_log(total);
        let ctx = sink.context().unwrap();

        let Cut::Chosen {
            summarizable,
            prunable,
        } = choose_cut(&ctx, &[])
        else {
            panic!("expected a cut over {total} steps");
        };

        // The property Task 3's `const _: () = assert!(PRUNE_PROTECT_STEPS < RETAINED_TAIL_STEPS, ...)`
        // protects, asserted here as behaviour rather than as a compile-time relation.
        assert_eq!(
            prunable.last_step().step - summarizable.last_step().step,
            RETAINED_TAIL_STEPS - PRUNE_PROTECT_STEPS
        );
    }

    #[test]
    fn choose_cut_truncates_the_head_before_an_unanswered_call_inside_it() {
        let total = RETAINED_TAIL_STEPS + 3;
        let sink = assistant_only_log(total);
        let ctx = sink.context().unwrap();

        // The step that would otherwise be the head's own last step (n - RETAINED_TAIL_STEPS).
        let natural_boundary = StepId::new(0, total - 1 - RETAINED_TAIL_STEPS);
        let unanswered = [natural_boundary];

        let Cut::Chosen { summarizable, .. } = choose_cut(&ctx, &unanswered) else {
            panic!("expected a truncated cut");
        };

        assert_eq!(
            summarizable.last_step(),
            StepId::new(0, natural_boundary.step - 1)
        );
        assert!(!summarizable.contains_step(natural_boundary));
    }

    #[test]
    fn choose_cut_is_nothing_to_do_when_unanswered_is_at_first_live() {
        // An existing `Replace` over steps 0..=3 puts `first_live` at step 4, genuinely past
        // it — so `first_live_index > 0` and there is a real, earlier `StepId` (the summary's
        // own step 0) available to feed `SurfaceRange::new` an inverted `(from, through)`
        // pair. Twelve more live steps follow so the only reason this is `NothingToDo` is the
        // unanswered call at `first_live`, not an insufficient step count.
        let sink = log_with_replace(4, 3, 12);
        let ctx = sink.context().unwrap();
        let first_live = StepId::new(0, 4);

        // Reached via `SurfaceRange::new(first_live, steps[first_live_index - 1])` refusing
        // the inverted pair (`steps[0] < first_live`), not a hand-rolled guard duplicating it.
        assert_eq!(choose_cut(&ctx, &[first_live]), Cut::NothingToDo);
    }

    #[test]
    fn choose_cut_widens_after_an_existing_replace() {
        let mut sink = log_with_replace(4, 3, 12);
        let ctx = sink.context().unwrap();

        let Cut::Chosen { summarizable, .. } = choose_cut(&ctx, &[]) else {
            panic!("expected a cut");
        };

        // Genuinely after the existing Replace's range (0..=3), not overlapping it.
        assert_eq!(summarizable.first_step(), StepId::new(0, 4));

        // `RangeAlreadyShadowed` would reject a range the existing `Replace` already fully
        // covers (`crates/events/src/log.rs`) — appending this one succeeding is the proof
        // the second pass genuinely widens total coverage rather than re-shadowing the same
        // span for free (compaction.md §3.2).
        let appended = sink.append(
            Timestamp(9_000),
            EventBody::Surface(SurfaceEvent::Shadow(Shadow {
                op: ShadowOp::Replace {
                    range: summarizable,
                },
                replacement: ShadowReplacement::User {
                    content: vec![ContentBlock::text("<pruned more>")],
                },
                cause: ShadowCause::Pruning { nodes_pruned: 2 },
            })),
        );
        assert!(appended.is_ok(), "{appended:?}");
    }

    // --- prune (compaction-plan.md Task 6, compaction.md §4.2) ---------------------------

    /// Long enough that `head_tail`'s clamp to `PREVIEW_BUDGET.max_bytes` (4000) always bites,
    /// so the preview's size is dominated by the fixed notice + clamp rather than by anything
    /// about the body — every node built from this gets essentially the same reclaim.
    const PRUNE_BODY_LINES: usize = 300;

    fn oversized_result_body() -> String {
        (0..PRUNE_BODY_LINES)
            .map(|i| format!("line {i}: {}", "x".repeat(80)))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn call_ref(id: &str) -> ToolCallRef {
        ToolCallRef {
            id: ToolCallId::new(id),
            slot: 0,
            name: "stub".to_string(),
            args: serde_json::json!({}),
        }
    }

    fn dispatch(sink: &mut MemorySink, clock: &FixedClock, call: &ToolCallRef, step: StepId) {
        sink.append(
            clock.now(),
            EventBody::Journal(JournalEvent::ToolCallDispatched {
                call: call.id.clone(),
                step,
                slot: call.slot,
                name: call.name.clone(),
                args: call.args.clone(),
            }),
        )
        .unwrap();
    }

    /// Dispatches and answers one oversized tool call at `step`, returning the `SurfaceKey` its
    /// `ToolResult` occupies (`Lane::Results`, slot 0).
    fn oversized_tool_result(
        sink: &mut MemorySink,
        clock: &FixedClock,
        step: StepId,
    ) -> SurfaceKey {
        let call = call_ref(&format!("t{}", step.step));
        dispatch(sink, clock, &call, step);
        sink.append(
            clock.now(),
            EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
                call: call.id.clone(),
                step,
                slot: call.slot,
                outcome: ToolOutcome::Ok {
                    content: vec![ContentBlock::text(oversized_result_body())],
                },
            })),
        )
        .unwrap();
        SurfaceKey::node(step, Lane::Results, call.slot)
    }

    /// A `Preamble` plus `n_steps` oversized, dispatched-and-answered tool results at steps
    /// `0..n_steps` — every one prunable, none protected, unless the caller narrows the range
    /// handed to [`prune`]. Returns the sink, a clock every fixture event was appended through
    /// (so a caller can keep appending with it), and the `SurfaceKey` of each result, oldest
    /// first.
    fn prune_fixture(n_steps: u32) -> (MemorySink, FixedClock, Vec<SurfaceKey>) {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        let clock = FixedClock::new(0);
        sink.append(
            clock.now(),
            EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("sys".to_string()),
                tools: vec![],
            })),
        )
        .unwrap();

        let keys = (0..n_steps)
            .map(|n| oversized_tool_result(&mut sink, &clock, StepId::new(0, n)))
            .collect();
        (sink, clock, keys)
    }

    /// The target `SurfaceKey` of every `Shadow` in `report.shadows`, read back off `sink`'s own
    /// log, in the same order `report.shadows` lists them — the check that the batch really did
    /// supersede the nodes it claims to have, not just append *some* `Shadow`s.
    fn shadow_targets(sink: &MemorySink, report: &PruneReport) -> Vec<SurfaceKey> {
        report
            .shadows
            .iter()
            .map(|seq| match &sink.log().get(*seq).unwrap().body {
                EventBody::Surface(SurfaceEvent::Shadow(shadow)) => match shadow.op {
                    ShadowOp::Supersede { target } => target,
                    other => panic!("expected Supersede, got {other:?}"),
                },
                other => panic!("expected Shadow, got {other:?}"),
            })
            .collect()
    }

    #[test]
    fn prune_supersedes_oldest_first_and_stops_the_moment_the_deficit_is_met() {
        let full_range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 4)).unwrap();

        // Learn the (roughly equal, since every body is byte-identical) total reclaim over all
        // 5 nodes from an INDEPENDENT fixture, so the real test below never hardcodes a preview
        // byte count that depends on this function's own internals.
        let (mut probe_sink, probe_clock, _) = prune_fixture(5);
        let probe_ctx = probe_sink.context().unwrap();
        let probe_report = prune(
            &mut probe_sink,
            &probe_clock,
            &probe_ctx,
            full_range,
            u64::MAX,
        )
        .unwrap();
        assert_eq!(
            probe_report.shadows.len(),
            5,
            "sanity: an unbounded deficit must prune every candidate"
        );

        // A deficit strictly between 2/5 and 3/5 of the 5-node total: after 2 nodes the
        // cumulative reclaim must still fall short, and after 3 it must clear it. The margin
        // (a whole extra node's worth) swallows the few-byte notice jitter between different
        // `Seq` pointers, so this never depends on exact byte arithmetic.
        let deficit = probe_report.reclaimed_bytes / 2 + 1;

        let (mut sink, clock, keys) = prune_fixture(5);
        let ctx = sink.context().unwrap();
        let report = prune(&mut sink, &clock, &ctx, full_range, deficit).unwrap();

        // The count is the load-bearing assertion: an off-by-one that prunes one node extra (or
        // one short) must fail this, not just a looser "at least 3" check.
        assert_eq!(report.shadows.len(), 3);
        assert_eq!(shadow_targets(&sink, &report), keys[0..3].to_vec());
        assert!(report.reclaimed_bytes >= deficit);
    }

    #[test]
    fn prune_skips_an_already_superseded_node_without_re_superseding() {
        let (mut sink, clock, keys) = prune_fixture(3);
        // Node 0 was already evicted for size (`eviction.rs`'s own shape) BEFORE the prune tier
        // ever runs — exactly the case compaction.md §4.2 says must be skipped, not
        // re-superseded.
        sink.append(
            clock.now(),
            EventBody::Surface(SurfaceEvent::Shadow(Shadow {
                op: ShadowOp::Supersede { target: keys[0] },
                replacement: ShadowReplacement::ToolResult {
                    content: vec![ContentBlock::text("<evicted preview>")],
                },
                cause: ShadowCause::OversizedOutput {
                    path: "/tmp/evicted-0".to_string(),
                    bytes: 900_000,
                    tokens: 50_000,
                },
            })),
        )
        .unwrap();

        let ctx = sink.context().unwrap();
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 2)).unwrap();

        // `Ok`, not an `AlreadySuperseded` `Err` — the skip must be silent, not surfaced.
        let report = prune(&mut sink, &clock, &ctx, range, u64::MAX).unwrap();

        assert_eq!(
            report.shadows.len(),
            2,
            "the already-evicted node must be skipped, leaving the other two"
        );
        assert_eq!(shadow_targets(&sink, &report), vec![keys[1], keys[2]]);
    }

    #[test]
    fn prune_never_touches_a_node_outside_the_prunable_range() {
        let (mut sink, clock, keys) = prune_fixture(5);
        let ctx = sink.context().unwrap();
        // Only steps 0..=1 are prunable; steps 2..=4 are the protected tail.
        let prunable = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 1)).unwrap();

        let report = prune(&mut sink, &clock, &ctx, prunable, u64::MAX).unwrap();
        assert_eq!(shadow_targets(&sink, &report), vec![keys[0], keys[1]]);

        let after = sink.context().unwrap();
        for key in &keys[2..] {
            let node = after.nodes().iter().find(|n| n.key() == *key).unwrap();
            assert!(
                !node.shadowed(),
                "protected node {key:?} must not have been touched"
            );
        }
    }

    #[test]
    fn prune_brackets_the_batch_with_started_and_completed_naming_the_last_shadow() {
        let (mut sink, clock, _keys) = prune_fixture(2);
        let ctx = sink.context().unwrap();
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 1)).unwrap();
        let before_len = sink.log().len();

        let report = prune(&mut sink, &clock, &ctx, range, u64::MAX).unwrap();
        assert_eq!(report.shadows.len(), 2);

        let events = sink.log().events();
        assert_eq!(
            events.len(),
            before_len + 4,
            "Started, Shadow, Shadow, Completed"
        );

        match &events[before_len].body {
            EventBody::Journal(JournalEvent::CompactionStarted { range: r, strategy }) => {
                assert_eq!(*r, range);
                assert_eq!(*strategy, CompactionStrategy::Prune);
            }
            other => panic!("expected CompactionStarted, got {other:?}"),
        }
        for offset in 1..=2 {
            match &events[before_len + offset].body {
                EventBody::Surface(SurfaceEvent::Shadow(_)) => {}
                other => panic!("expected Shadow, got {other:?}"),
            }
        }
        match &events[before_len + 3].body {
            EventBody::Journal(JournalEvent::CompactionCompleted { shadow }) => {
                assert_eq!(
                    *shadow,
                    *report.shadows.last().unwrap(),
                    "CompactionCompleted.shadow must name the LAST Shadow, not the first"
                );
            }
            other => panic!("expected CompactionCompleted, got {other:?}"),
        }
    }

    #[test]
    fn prune_with_a_zero_deficit_appends_nothing_at_all() {
        let (mut sink, clock, _keys) = prune_fixture(3);
        let ctx = sink.context().unwrap();
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 2)).unwrap();
        let before_len = sink.log().len();

        let report = prune(&mut sink, &clock, &ctx, range, 0).unwrap();

        assert_eq!(report, PruneReport::default());
        assert_eq!(
            sink.log().len(),
            before_len,
            "a zero-node pass must append NOTHING — not an empty CompactionStarted/Completed \
             bracket"
        );
    }

    #[test]
    fn prune_previews_project_and_replace_generation_advances_by_the_node_count() {
        let (mut sink, clock, keys) = prune_fixture(3);
        let ctx = sink.context().unwrap();
        let before_generation = ctx.replace_generation();
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 2)).unwrap();

        let report = prune(&mut sink, &clock, &ctx, range, u64::MAX).unwrap();
        assert_eq!(report.shadows.len(), 3);

        let after = sink.context().unwrap();
        assert_eq!(after.replace_generation(), before_generation + 3);

        for (key, shadow_seq) in keys.iter().zip(report.shadows.iter()) {
            let node = after.nodes().iter().find(|n| n.key() == *key).unwrap();
            assert!(node.shadowed());
            assert_eq!(node.source(), *shadow_seq);

            let expected_preview = match &sink.log().get(*shadow_seq).unwrap().body {
                EventBody::Surface(SurfaceEvent::Shadow(shadow)) => match &shadow.replacement {
                    ShadowReplacement::ToolResult { content } => content.clone(),
                    other => panic!("expected ToolResult replacement, got {other:?}"),
                },
                other => panic!("expected Shadow, got {other:?}"),
            };
            match node.body() {
                NodeBody::ToolResult { content, .. } => {
                    assert_eq!(content, &expected_preview);
                }
                other => panic!("expected a ToolResult node, got {other:?}"),
            }
        }
    }

    /// Constraint 18's ordering proof: `ctx` is captured before a `Shadow::Replace` lands over
    /// the very range `prune` is then asked to work on (the shape a stale-but-legitimate `ctx`
    /// argument takes in real use — `prune` never re-fetches its own context). Tier 2 running
    /// first structurally blocks tier 1 from running after it over the same span — this is the
    /// test that pins WHY compaction.md §4.2 puts pruning before summarizing, not the reverse.
    #[test]
    fn prune_after_a_replace_over_the_same_range_fails_with_append_into_shadowed_range() {
        let (mut sink, clock, _keys) = prune_fixture(2);
        let ctx = sink.context().unwrap();
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 1)).unwrap();

        // Simulate tier 2 (summarize) already having run over this exact span.
        sink.append(
            clock.now(),
            EventBody::Surface(SurfaceEvent::Shadow(Shadow {
                op: ShadowOp::Replace { range },
                replacement: ShadowReplacement::User {
                    content: vec![ContentBlock::text("<summary>")],
                },
                cause: ShadowCause::Summary {
                    model: "test-model".to_string(),
                    tokens_before: 100,
                    tokens_after: 10,
                },
            })),
        )
        .unwrap();
        let before_len = sink.log().len();

        let err = prune(&mut sink, &clock, &ctx, range, u64::MAX).unwrap_err();
        assert!(
            matches!(
                err,
                SinkError::Invariant(AppendError::AppendIntoShadowedRange { .. })
            ),
            "{err:?}"
        );
        // `append_batch`'s all-or-nothing property: even `CompactionStarted`, the first draft
        // in the batch, must not have been left behind.
        assert_eq!(
            sink.log().len(),
            before_len,
            "a rejected batch must leave the log exactly as it was"
        );
    }

    // --- summarize (compaction-plan.md Task 7, compaction.md §4.5, §4.6) -----------------

    /// Extracts the shared content slice out of any `NodeBody` variant — the same match
    /// `narrowed_content_bytes` uses in production, duplicated here only because it is
    /// `fn`-private to the parent module and this helper needs it for a different purpose
    /// (rendering text into a scripted request body, not counting bytes).
    fn node_content(body: &NodeBody) -> &[ContentBlock] {
        match body {
            NodeBody::User { content } => content,
            NodeBody::Assistant { content, .. } => content,
            NodeBody::ToolResult { content, .. } => content,
        }
    }

    /// A `Provider` test double whose `shape()` actually reads `ctx` (unlike `step.rs`'s own
    /// `ScriptedProvider`, which returns a canned request unconditionally) and renders it into
    /// the request body: the system prompt, the tool count, and every surviving node's text —
    /// exactly what `summarize`'s own tests need to assert on "the `ShapedRequest`'s body,
    /// which is what actually crosses the wire" (compaction-plan.md Task 7). `stream()` pops
    /// one scripted event sequence per call, in order, so a single instance can script several
    /// successive `summarize` calls (the circuit-breaker test).
    struct RequestCapturingProvider {
        scripts:
            std::sync::Mutex<std::collections::VecDeque<Vec<Result<ProviderEvent, ProviderError>>>>,
        captured: std::sync::Mutex<Vec<ShapedRequest>>,
    }

    impl RequestCapturingProvider {
        fn new(scripts: Vec<Vec<Result<ProviderEvent, ProviderError>>>) -> Self {
            Self {
                scripts: std::sync::Mutex::new(scripts.into_iter().collect()),
                captured: std::sync::Mutex::new(Vec::new()),
            }
        }

        /// One scripted response, for tests that only ever call `summarize` once.
        fn once(events: Vec<Result<ProviderEvent, ProviderError>>) -> Self {
            Self::new(vec![events])
        }

        fn captured_bodies(&self) -> Vec<serde_json::Value> {
            self.captured
                .lock()
                .unwrap()
                .iter()
                .map(|r| r.body.clone())
                .collect()
        }
    }

    impl Provider for RequestCapturingProvider {
        fn name(&self) -> &str {
            "scripted-summary"
        }

        fn shape(
            &self,
            ctx: &ModelContext,
            _params: &RequestParams,
            _blobs: &dyn BlobSource,
        ) -> Result<ShapedRequest, ProviderError> {
            let nodes_text = ctx
                .nodes()
                .iter()
                .flat_map(|node| node_content(node.body()).iter())
                .filter_map(|block| match block {
                    ContentBlock::Text { text } => Some(text.clone()),
                    ContentBlock::Thinking { .. } | ContentBlock::Image { .. } => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            let body = serde_json::json!({
                "system": ctx.system_prompt().map(|p| p.0.clone()),
                "tool_count": ctx.tools().len(),
                "node_count": ctx.nodes().len(),
                "nodes_text": nodes_text,
            });
            let shaped = ShapedRequest {
                body,
                witness: PrefixWitness {
                    provider: "scripted-summary".to_string(),
                    model: "test-model".to_string(),
                    system_digest: 1,
                    tools_digest: 1,
                    params_digest: 1,
                    message_digests: vec![],
                },
                diagnostics: ShapingDiagnostics::default(),
            };
            self.captured.lock().unwrap().push(shaped.clone());
            Ok(shaped)
        }

        fn stream<'a>(
            &'a self,
            _request: &ShapedRequest,
        ) -> Result<ProviderStream<'a>, ProviderError> {
            let events = self.scripts.lock().unwrap().pop_front().unwrap_or_default();
            Ok(Box::new(events.into_iter()))
        }
    }

    /// Always fails at `shape()` — the pre-stream half of a provider failure
    /// (compaction.md §4.7's "a transport error, a 401").
    struct FailingProvider;

    impl Provider for FailingProvider {
        fn name(&self) -> &str {
            "failing"
        }

        fn shape(
            &self,
            _ctx: &ModelContext,
            _params: &RequestParams,
            _blobs: &dyn BlobSource,
        ) -> Result<ShapedRequest, ProviderError> {
            Err(ProviderError {
                class: ErrorClass::Auth,
                provider: "failing".to_string(),
                message: "401 unauthorized".to_string(),
                status: Some(401),
                retry_after_ms: None,
            })
        }

        fn stream<'a>(
            &'a self,
            _request: &ShapedRequest,
        ) -> Result<ProviderStream<'a>, ProviderError> {
            unreachable!("shape() always fails first")
        }
    }

    fn finished_event(
        stop_reason: StopReason,
        usage: Option<Usage>,
    ) -> Result<ProviderEvent, ProviderError> {
        Ok(ProviderEvent::Finished {
            stop_reason,
            usage,
            cache: CacheObservation {
                hit: false,
                unreported: usage.is_none(),
            },
        })
    }

    fn text_block_event(text: &str) -> Result<ProviderEvent, ProviderError> {
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text(text),
        })
    }

    /// A `Preamble` (given `tools`) plus `steps` bare `AssistantMessage`s carrying real,
    /// distinguishable text — long enough that a short scripted summary is reliably smaller
    /// (the net-reclamation audit's ordinary case) without hardcoding a byte count.
    fn summarizable_log(steps: u32, tools: Vec<ToolSchemaSnapshot>) -> MemorySink {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt(
                    "the session's own prompt, not the summarizer's".to_string(),
                ),
                tools,
            })),
        )
        .unwrap();
        for step in 0..steps {
            sink.append(
                Timestamp(u64::from(step) + 1),
                EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                    step: StepId::new(0, step),
                    content: vec![ContentBlock::text(format!(
                        "assistant content for step {step}, long enough to dwarf a short summary"
                    ))],
                    calls: vec![],
                    stop_reason: StopReason::EndTurn,
                    source_deltas: vec![],
                })),
            )
            .unwrap();
        }
        sink
    }

    #[test]
    fn summarize_rejects_on_non_terminal_stop_reason_and_leaves_the_projection_untouched() {
        let mut sink = summarizable_log(6, vec![]);
        let clock = FixedClock::new(10_000);
        let cfg = session_config(None, 100);
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 3)).unwrap();
        let mut breaker = SummaryBreaker::new();

        let before_ctx = sink.context().unwrap();
        let before_view = before_ctx.model_view();

        let provider = RequestCapturingProvider::once(vec![
            text_block_event("short"),
            finished_event(StopReason::MaxTokens, None),
        ]);

        let outcome =
            summarize(&mut sink, &clock, &provider, &cfg, range, 1, &mut breaker).unwrap();
        match outcome {
            CompactionOutcome::Rejected { reason } => {
                assert!(reason.contains("did not finish normally"), "{reason}");
            }
            other => panic!("expected Rejected, got {other:?}"),
        }

        let after_ctx = sink.context().unwrap();
        assert_eq!(
            before_view,
            after_ctx.model_view(),
            "Global Constraint 17: a rejected pass must leave the projection byte-identical"
        );
        assert_eq!(breaker.rejections, 1);
    }

    #[test]
    fn summarize_rejects_when_the_model_calls_a_tool_and_leaves_the_projection_untouched() {
        let mut sink = summarizable_log(6, vec![]);
        let clock = FixedClock::new(10_000);
        let cfg = session_config(None, 100);
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 3)).unwrap();
        let mut breaker = SummaryBreaker::new();

        let before_ctx = sink.context().unwrap();
        let before_view = before_ctx.model_view();

        let call = ToolCallRef {
            id: ToolCallId::new("t1"),
            slot: 0,
            name: "read".to_string(),
            args: serde_json::json!({}),
        };
        let provider = RequestCapturingProvider::once(vec![
            text_block_event("short"),
            Ok(ProviderEvent::ToolCallParsed { block: 1, call }),
            finished_event(StopReason::EndTurn, None),
        ]);

        let outcome =
            summarize(&mut sink, &clock, &provider, &cfg, range, 1, &mut breaker).unwrap();
        match outcome {
            CompactionOutcome::Rejected { reason } => {
                assert!(reason.contains("tool call"), "{reason}");
            }
            other => panic!("expected Rejected, got {other:?}"),
        }

        let after_ctx = sink.context().unwrap();
        assert_eq!(
            before_view,
            after_ctx.model_view(),
            "Global Constraint 17: a rejected pass must leave the projection byte-identical"
        );
    }

    #[test]
    fn summarize_rejects_an_empty_response_and_leaves_the_projection_untouched() {
        let mut sink = summarizable_log(6, vec![]);
        let clock = FixedClock::new(10_000);
        let cfg = session_config(None, 100);
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 3)).unwrap();
        let mut breaker = SummaryBreaker::new();

        let before_ctx = sink.context().unwrap();
        let before_view = before_ctx.model_view();

        let provider = RequestCapturingProvider::once(vec![
            text_block_event("   \n\t  "),
            finished_event(StopReason::EndTurn, None),
        ]);

        let outcome =
            summarize(&mut sink, &clock, &provider, &cfg, range, 1, &mut breaker).unwrap();
        match outcome {
            CompactionOutcome::Rejected { reason } => {
                assert!(reason.contains("no non-whitespace text"), "{reason}");
            }
            other => panic!("expected Rejected, got {other:?}"),
        }

        let after_ctx = sink.context().unwrap();
        assert_eq!(
            before_view,
            after_ctx.model_view(),
            "Global Constraint 17: a rejected pass must leave the projection byte-identical"
        );
    }

    #[test]
    fn summarize_rejects_a_summary_no_smaller_than_what_it_replaces() {
        let mut sink = summarizable_log(6, vec![]);
        let clock = FixedClock::new(10_000);
        let cfg = session_config(None, 100);
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 3)).unwrap();
        let mut breaker = SummaryBreaker::new();

        let before_ctx = sink.context().unwrap();
        let before_view = before_ctx.model_view();

        // Ten thousand bytes dwarfs the ~120-byte-per-step fixture content, so this reliably
        // fails net reclamation with no fragile byte-count arithmetic.
        let provider = RequestCapturingProvider::once(vec![
            text_block_event(&"x".repeat(10_000)),
            finished_event(StopReason::EndTurn, None),
        ]);

        let outcome =
            summarize(&mut sink, &clock, &provider, &cfg, range, 1, &mut breaker).unwrap();
        match outcome {
            CompactionOutcome::Rejected { reason } => {
                assert!(reason.contains("not smaller"), "{reason}");
            }
            other => panic!("expected Rejected, got {other:?}"),
        }

        let after_ctx = sink.context().unwrap();
        assert_eq!(
            before_view,
            after_ctx.model_view(),
            "Global Constraint 17: a rejected pass must leave the projection byte-identical"
        );
    }

    #[test]
    fn summarize_accepts_and_produces_exactly_one_shadow_carrying_both_token_counts() {
        let mut sink = summarizable_log(6, vec![]);
        let clock = FixedClock::new(10_000);
        let cfg = session_config(None, 100);
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 3)).unwrap();
        let mut breaker = SummaryBreaker::new();
        let before_len = sink.log().len();

        let provider = RequestCapturingProvider::once(vec![
            text_block_event("a short summary"),
            finished_event(
                StopReason::EndTurn,
                Some(Usage {
                    input: 500,
                    output: 42,
                    cache_read: 0,
                    cache_write: 0,
                }),
            ),
        ]);

        let outcome =
            summarize(&mut sink, &clock, &provider, &cfg, range, 4, &mut breaker).unwrap();
        let (shadow_seq, tokens_before, tokens_after) = match outcome {
            CompactionOutcome::Compacted {
                strategy,
                range: outcome_range,
                shadows,
                tokens_before,
                tokens_after,
            } => {
                assert_eq!(strategy, CompactionStrategy::Summarize);
                assert_eq!(outcome_range, range);
                assert_eq!(shadows.len(), 1, "exactly one Shadow");
                (shadows[0], tokens_before.unwrap(), tokens_after.unwrap())
            }
            other => panic!("expected Compacted, got {other:?}"),
        };

        // The provider reported usage, so tokens_after is that request's own `output` verbatim
        // (compaction.md §11's worked example: `output: 890` becomes `tokens_after: 890`).
        assert_eq!(tokens_after, 42);
        assert!(tokens_before > 0);

        match &sink.log().get(shadow_seq).unwrap().body {
            EventBody::Surface(SurfaceEvent::Shadow(shadow)) => {
                assert_eq!(shadow.op, ShadowOp::Replace { range });
                match &shadow.replacement {
                    ShadowReplacement::User { content } => {
                        assert_eq!(content, &vec![ContentBlock::text("a short summary")]);
                    }
                    other => panic!("expected a User replacement, got {other:?}"),
                }
                match &shadow.cause {
                    ShadowCause::Summary {
                        tokens_before: cause_before,
                        tokens_after: cause_after,
                        ..
                    } => {
                        assert_eq!(*cause_before, tokens_before);
                        assert_eq!(*cause_after, tokens_after);
                    }
                    other => panic!("expected ShadowCause::Summary, got {other:?}"),
                }
            }
            other => panic!("expected a Shadow event, got {other:?}"),
        }

        // Bracketed by Started/Completed, exactly like `prune`'s own batch (compaction.md §5.2).
        let events = sink.log().events();
        assert_eq!(
            events.len(),
            before_len + 4,
            "Started, Metric, Shadow, Completed"
        );
        match &events[before_len].body {
            EventBody::Journal(JournalEvent::CompactionStarted { range: r, strategy }) => {
                assert_eq!(*r, range);
                assert_eq!(*strategy, CompactionStrategy::Summarize);
            }
            other => panic!("expected CompactionStarted, got {other:?}"),
        }
        match &events[before_len + 3].body {
            EventBody::Journal(JournalEvent::CompactionCompleted { shadow }) => {
                assert_eq!(*shadow, shadow_seq);
            }
            other => panic!("expected CompactionCompleted, got {other:?}"),
        }
    }

    #[test]
    fn summarize_request_carries_no_tools_and_the_summarizer_prompt() {
        let tools = vec![ToolSchemaSnapshot {
            name: "read".to_string(),
            description: "reads a file".to_string(),
            input_schema: serde_json::json!({}),
        }];
        let mut sink = summarizable_log(6, tools);
        let clock = FixedClock::new(10_000);
        let cfg = session_config(None, 100);
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 3)).unwrap();
        let mut breaker = SummaryBreaker::new();

        let provider = RequestCapturingProvider::once(vec![
            text_block_event("a short summary"),
            finished_event(StopReason::EndTurn, None),
        ]);

        let outcome =
            summarize(&mut sink, &clock, &provider, &cfg, range, 1, &mut breaker).unwrap();
        assert!(
            matches!(outcome, CompactionOutcome::Compacted { .. }),
            "{outcome:?}"
        );

        let bodies = provider.captured_bodies();
        assert_eq!(bodies.len(), 1);
        assert_eq!(
            bodies[0]["system"],
            serde_json::json!(SUMMARIZER_PROMPT),
            "the summarization request's system prompt must be SUMMARIZER_PROMPT, not the \
             session's own"
        );
        assert_eq!(
            bodies[0]["tool_count"],
            serde_json::json!(0),
            "the summarization request must carry no tools, even though the session's own \
             Preamble advertises one"
        );
    }

    #[test]
    fn summarize_feeds_an_existing_summary_node_into_the_request_the_iterative_case() {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("sys".to_string()),
                tools: vec![],
            })),
        )
        .unwrap();
        for step in 0..2u32 {
            sink.append(
                Timestamp(u64::from(step) + 1),
                EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                    step: StepId::new(0, step),
                    content: vec![ContentBlock::text(format!("early step {step}"))],
                    calls: vec![],
                    stop_reason: StopReason::EndTurn,
                    source_deltas: vec![],
                })),
            )
            .unwrap();
        }
        let prior_range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 1)).unwrap();
        sink.append(
            Timestamp(100),
            EventBody::Surface(SurfaceEvent::Shadow(Shadow {
                op: ShadowOp::Replace { range: prior_range },
                replacement: ShadowReplacement::User {
                    content: vec![ContentBlock::text("PRIOR_SUMMARY_MARKER_TEXT")],
                },
                cause: ShadowCause::Summary {
                    model: "earlier-model".to_string(),
                    tokens_before: 500,
                    tokens_after: 50,
                },
            })),
        )
        .unwrap();
        for step in 2..5u32 {
            sink.append(
                Timestamp(200 + u64::from(step)),
                EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                    step: StepId::new(0, step),
                    content: vec![ContentBlock::text(format!("later step {step}"))],
                    calls: vec![],
                    stop_reason: StopReason::EndTurn,
                    source_deltas: vec![],
                })),
            )
            .unwrap();
        }

        let clock = FixedClock::new(10_000);
        let cfg = session_config(None, 100);
        // Covers the prior summary's own marker step (0) as well as the newer steps — the
        // widened, iterative pass compaction.md §4.5 describes.
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 4)).unwrap();
        let mut breaker = SummaryBreaker::new();

        // Rejects on terminality — no new Shadow needs to be legally appendable for this test,
        // only the REQUEST, which is shaped and captured before the audit ever runs.
        let provider =
            RequestCapturingProvider::once(vec![finished_event(StopReason::MaxTokens, None)]);

        summarize(&mut sink, &clock, &provider, &cfg, range, 1, &mut breaker).unwrap();

        let bodies = provider.captured_bodies();
        assert_eq!(bodies.len(), 1);
        let nodes_text = bodies[0]["nodes_text"].as_str().unwrap();
        assert!(
            nodes_text.contains("PRIOR_SUMMARY_MARKER_TEXT"),
            "the iterative case: an existing summary node inside `range` must be fed into the \
             new request, got {nodes_text:?}"
        );
    }

    #[test]
    fn summarize_breaker_opens_at_exactly_max_rejections_and_tier_1_keeps_running() {
        let (mut sink, clock, _keys) = prune_fixture(5);
        let ctx = sink.context().unwrap();
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 4)).unwrap();
        let cfg = session_config(None, 100);
        let mut breaker = SummaryBreaker::new();

        let rejecting_scripts: Vec<_> = (0..MAX_COMPACTION_REJECTIONS)
            .map(|_| vec![finished_event(StopReason::MaxTokens, None)])
            .collect();
        let provider = RequestCapturingProvider::new(rejecting_scripts);

        for n in 1..=MAX_COMPACTION_REJECTIONS {
            let outcome =
                summarize(&mut sink, &clock, &provider, &cfg, range, 1, &mut breaker).unwrap();
            assert!(
                matches!(outcome, CompactionOutcome::Rejected { .. }),
                "{outcome:?}"
            );
            assert_eq!(breaker.rejections, n);
            assert_eq!(breaker.is_open(), n >= MAX_COMPACTION_REJECTIONS);
        }
        assert!(breaker.is_open());

        // A further call short-circuits without attempting a provider call at all: `shape()`
        // pushes to `captured` unconditionally whenever it runs, so an empty `captured_bodies()`
        // afterward proves `summarize` never called it.
        let short_circuited = RequestCapturingProvider::new(vec![]);
        let outcome = summarize(
            &mut sink,
            &clock,
            &short_circuited,
            &cfg,
            range,
            1,
            &mut breaker,
        )
        .unwrap();
        match outcome {
            CompactionOutcome::Rejected { reason } => {
                assert!(reason.contains("circuit breaker"), "{reason}");
            }
            other => panic!("expected Rejected, got {other:?}"),
        }
        assert!(short_circuited.captured_bodies().is_empty());

        // Tier 1 has no `SummaryBreaker` parameter at all and is entirely unaffected: it still
        // prunes normally after tier 2's breaker has opened.
        let report = prune(&mut sink, &clock, &ctx, range, u64::MAX).unwrap();
        assert_eq!(
            report.shadows.len(),
            5,
            "prune must still run after the breaker is open"
        );
    }

    #[test]
    fn summarize_reports_a_provider_failure_as_unavailable_and_never_opens_the_breaker() {
        let mut sink = summarizable_log(6, vec![]);
        let clock = FixedClock::new(10_000);
        let cfg = session_config(None, 100);
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 3)).unwrap();
        let mut breaker = SummaryBreaker::new();
        let before_len = sink.log().len();

        let outcome = summarize(
            &mut sink,
            &clock,
            &FailingProvider,
            &cfg,
            range,
            1,
            &mut breaker,
        )
        .unwrap();
        assert_eq!(
            outcome,
            CompactionOutcome::Unavailable {
                reason: CompactionUnavailable::NoProvider,
            }
        );
        assert_eq!(
            breaker.rejections, 0,
            "a provider failure is not an audit rejection and must not open the breaker"
        );

        // The log still says what happened, even though the caller only sees `Unavailable`.
        let events = sink.log().events();
        assert_eq!(events.len(), before_len + 2, "Started, Rejected");
        match &events[before_len + 1].body {
            EventBody::Journal(JournalEvent::CompactionRejected { reason }) => {
                assert!(reason.contains("401"), "{reason}");
            }
            other => panic!("expected CompactionRejected, got {other:?}"),
        }
    }

    // --- CompactionHooks / NoHooks (compaction-plan.md Task 8) ----------------------------

    #[test]
    fn no_hooks_returns_first_free_slot_unchanged() {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        let clock = FixedClock::new(0);
        let mut hooks = NoHooks;
        let outcome = CompactionOutcome::NothingToDo;

        let next = hooks
            .after(&mut sink, &clock, &outcome, StepId::new(0, 2), 3)
            .unwrap();

        assert_eq!(
            next, 3,
            "the default seam is a no-op: it must not consume a slot"
        );
        assert_eq!(
            sink.log().len(),
            0,
            "the default seam must not append anything either"
        );
    }

    // --- pass (compaction-plan.md Task 8) --------------------------------------------------

    fn empty_sink() -> MemorySink {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("sys".to_string()),
                tools: vec![],
            })),
        )
        .unwrap();
        sink
    }

    // Four scenarios, matching the four ways `readiness()` reports a fact as missing rather
    // than firing a guess (compaction.md §2.3) — `pass`'s `Measured` arm must answer each with
    // the mirroring `CompactionUnavailable`, and must not touch the log doing so.

    #[test]
    fn pass_measured_is_unavailable_when_no_context_window() {
        let mut sink = empty_sink();
        let clock = FixedClock::new(0);
        let cfg = session_config(None, 100);
        let mut hooks = NoHooks;
        let mut breaker = SummaryBreaker::new();
        let before_len = sink.log().len();

        let outcome = pass(
            &mut sink,
            &clock,
            &FailingProvider,
            &cfg,
            &mut hooks,
            &mut breaker,
            &[],
            PassRequest::Measured(TokenHistory {
                preamble_tokens: Some(100),
                latest_input: Some(400),
            }),
        )
        .unwrap();

        assert_eq!(
            outcome,
            CompactionOutcome::Unavailable {
                reason: CompactionUnavailable::NoContextWindow,
            }
        );
        assert_eq!(sink.log().len(), before_len);
    }

    #[test]
    fn pass_measured_is_unavailable_when_preamble_tokens_missing() {
        let mut sink = empty_sink();
        let clock = FixedClock::new(0);
        let cfg = session_config(Some(1000), 100);
        let mut hooks = NoHooks;
        let mut breaker = SummaryBreaker::new();
        let before_len = sink.log().len();

        let outcome = pass(
            &mut sink,
            &clock,
            &FailingProvider,
            &cfg,
            &mut hooks,
            &mut breaker,
            &[],
            PassRequest::Measured(TokenHistory {
                preamble_tokens: None,
                latest_input: Some(400),
            }),
        )
        .unwrap();

        assert_eq!(
            outcome,
            CompactionOutcome::Unavailable {
                reason: CompactionUnavailable::NoUsageObserved,
            }
        );
        assert_eq!(sink.log().len(), before_len);
    }

    #[test]
    fn pass_measured_is_unavailable_when_latest_input_missing() {
        let mut sink = empty_sink();
        let clock = FixedClock::new(0);
        let cfg = session_config(Some(1000), 100);
        let mut hooks = NoHooks;
        let mut breaker = SummaryBreaker::new();
        let before_len = sink.log().len();

        let outcome = pass(
            &mut sink,
            &clock,
            &FailingProvider,
            &cfg,
            &mut hooks,
            &mut breaker,
            &[],
            PassRequest::Measured(TokenHistory {
                preamble_tokens: Some(100),
                latest_input: None,
            }),
        )
        .unwrap();

        assert_eq!(
            outcome,
            CompactionOutcome::Unavailable {
                reason: CompactionUnavailable::NoUsageObserved,
            }
        );
        assert_eq!(sink.log().len(), before_len);
    }

    #[test]
    fn pass_measured_is_unavailable_when_budget_exhausted() {
        let mut sink = empty_sink();
        let clock = FixedClock::new(0);
        let cfg = session_config(Some(100), 50);
        let mut hooks = NoHooks;
        let mut breaker = SummaryBreaker::new();
        let before_len = sink.log().len();

        let outcome = pass(
            &mut sink,
            &clock,
            &FailingProvider,
            &cfg,
            &mut hooks,
            &mut breaker,
            &[],
            PassRequest::Measured(TokenHistory {
                preamble_tokens: Some(60),
                latest_input: Some(90),
            }),
        )
        .unwrap();

        assert_eq!(
            outcome,
            CompactionOutcome::Unavailable {
                reason: CompactionUnavailable::BudgetExhausted,
            }
        );
        assert_eq!(sink.log().len(), before_len);
    }

    #[test]
    fn pass_maximal_on_an_empty_cut_appends_no_bracket() {
        // One step short of `RETAINED_TAIL_STEPS + 2` — `choose_cut`'s own floor
        // (`choose_cut_is_nothing_to_do_below_retained_tail_plus_two`, above).
        let mut sink = assistant_only_log(RETAINED_TAIL_STEPS + 1);
        let clock = FixedClock::new(0);
        let cfg = session_config(None, 100);
        let mut hooks = NoHooks;
        let mut breaker = SummaryBreaker::new();
        let before_len = sink.log().len();

        let outcome = pass(
            &mut sink,
            &clock,
            &FailingProvider,
            &cfg,
            &mut hooks,
            &mut breaker,
            &[],
            PassRequest::Maximal(TokenHistory::default()),
        )
        .unwrap();

        assert_eq!(outcome, CompactionOutcome::NothingToDo);
        assert_eq!(
            sink.log().len(),
            before_len,
            "a NothingToDo cut appends no bracket (Global Constraint 17)"
        );
    }

    // --- the escalation (compaction.md §4.2-§4.4) ------------------------------------------

    #[test]
    fn escalation_runs_tier_2_only_when_tier_1_stopped_short() {
        let mut sink = summarizable_log(12, vec![]);
        let clock = FixedClock::new(10_000);
        let cfg = session_config(None, 100);
        let ctx = sink.context().unwrap();
        let mut breaker = SummaryBreaker::new();
        let Cut::Chosen {
            summarizable,
            prunable,
        } = choose_cut(&ctx, &[])
        else {
            panic!("expected a real cut over 12 steps");
        };

        let provider = RequestCapturingProvider::once(vec![
            text_block_event("short"),
            finished_event(
                StopReason::EndTurn,
                Some(Usage {
                    input: 10,
                    output: 5,
                    cache_read: 0,
                    cache_write: 0,
                }),
            ),
        ]);

        let outcome = run_tiers(
            &mut sink,
            &clock,
            &provider,
            &cfg,
            &mut breaker,
            &ctx,
            ResolvedPass {
                prunable,
                summarizable,
                deficit_bytes: u64::MAX,
                strategy: None,
                tokens: TokenHistory::default(),
            },
        )
        .unwrap();

        assert_eq!(
            provider.captured_bodies().len(),
            1,
            "tier 1 alone can never reach a u64::MAX deficit, so tier 2 must run"
        );
        assert!(
            matches!(
                outcome,
                CompactionOutcome::Compacted {
                    strategy: CompactionStrategy::Summarize,
                    ..
                }
            ),
            "{outcome:?}"
        );
    }

    #[test]
    fn escalation_runs_neither_tier_when_the_deficit_is_already_met() {
        let mut sink = summarizable_log(12, vec![]);
        let clock = FixedClock::new(10_000);
        let cfg = session_config(None, 100);
        let ctx = sink.context().unwrap();
        let mut breaker = SummaryBreaker::new();
        let Cut::Chosen {
            summarizable,
            prunable,
        } = choose_cut(&ctx, &[])
        else {
            panic!("expected a real cut over 12 steps");
        };
        let before_len = sink.log().len();

        let provider = RequestCapturingProvider::once(vec![]);

        let outcome = run_tiers(
            &mut sink,
            &clock,
            &provider,
            &cfg,
            &mut breaker,
            &ctx,
            ResolvedPass {
                prunable,
                summarizable,
                deficit_bytes: 0,
                strategy: None,
                tokens: TokenHistory::default(),
            },
        )
        .unwrap();

        assert_eq!(
            outcome,
            CompactionOutcome::NothingToDo,
            "deficit 0 is met before tier 1 even considers a candidate"
        );
        assert!(
            provider.captured_bodies().is_empty(),
            "a deficit already met at zero bytes must never reach the provider"
        );
        assert_eq!(
            sink.log().len(),
            before_len,
            "neither tier appends anything when the deficit is already met"
        );
    }

    #[test]
    fn explicit_prune_strategy_never_summarizes() {
        let mut sink = summarizable_log(12, vec![]);
        let clock = FixedClock::new(10_000);
        let cfg = session_config(None, 100);
        let ctx = sink.context().unwrap();
        let mut breaker = SummaryBreaker::new();
        let Cut::Chosen {
            summarizable,
            prunable,
        } = choose_cut(&ctx, &[])
        else {
            panic!("expected a real cut over 12 steps");
        };

        let provider = RequestCapturingProvider::once(vec![]);

        let outcome = run_tiers(
            &mut sink,
            &clock,
            &provider,
            &cfg,
            &mut breaker,
            &ctx,
            ResolvedPass {
                prunable,
                summarizable,
                deficit_bytes: u64::MAX,
                strategy: Some(CompactionStrategy::Prune),
                tokens: TokenHistory::default(),
            },
        )
        .unwrap();

        assert!(
            provider.captured_bodies().is_empty(),
            "an explicit Prune strategy must never call the summarizer, even though tier 1 \
             alone never reaches a u64::MAX deficit"
        );
        assert_eq!(
            outcome,
            CompactionOutcome::NothingToDo,
            "this fixture has no Lane::Results content, so tier 1 itself reclaims nothing"
        );
    }

    // --- the `after` hook (compaction.md §8.1, compaction-plan.md Task 8) -----------------

    /// Records every `after` call and, on each one, appends a `UserMessage` at `at`/
    /// `first_free_slot` — the shape a real re-injection hook takes (todo's, skills') — tagged
    /// with this call's 1-based ordinal so a test can tell which re-injection survived a later
    /// pass's shadow.
    struct RecordingHooks {
        calls: Vec<(StepId, u16)>,
    }

    impl RecordingHooks {
        fn new() -> Self {
            Self { calls: Vec::new() }
        }
    }

    impl CompactionHooks for RecordingHooks {
        fn after(
            &mut self,
            sink: &mut dyn EventSink,
            clock: &dyn Clock,
            _outcome: &CompactionOutcome,
            at: StepId,
            first_free_slot: u16,
        ) -> Result<u16, SinkError> {
            self.calls.push((at, first_free_slot));
            sink.append(
                clock.now(),
                EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                    step: at,
                    slot: first_free_slot,
                    origin: UserOrigin::Synthetic,
                    content: vec![ContentBlock::text(format!(
                        "reinjection-{}",
                        self.calls.len()
                    ))],
                })),
            )?;
            Ok(first_free_slot + 1)
        }
    }

    #[test]
    fn after_hook_fires_exactly_once_with_at_strictly_greater_than_last_step() {
        let mut sink = summarizable_log(12, vec![]);
        let clock = FixedClock::new(10_000);
        let cfg = session_config(None, 100);
        let mut breaker = SummaryBreaker::new();
        let mut hooks = RecordingHooks::new();

        let outcome = pass(
            &mut sink,
            &clock,
            &RequestCapturingProvider::once(vec![
                text_block_event("short"),
                finished_event(StopReason::EndTurn, None),
            ]),
            &cfg,
            &mut hooks,
            &mut breaker,
            &[],
            PassRequest::Maximal(TokenHistory::default()),
        )
        .unwrap();

        let range = match outcome {
            CompactionOutcome::Compacted { range, .. } => range,
            other => panic!("expected Compacted, got {other:?}"),
        };

        assert_eq!(hooks.calls.len(), 1, "the hook must fire exactly once");
        let (at, first_free_slot) = hooks.calls[0];
        assert!(
            at > range.last_step(),
            "at ({at:?}) must be strictly greater than range.last_step() ({:?})",
            range.last_step()
        );
        assert_eq!(first_free_slot, 0, "nothing occupied Prelude at `at` yet");

        // The re-injection must survive `project()` after the shadow — it lands outside the
        // shadowed range, so it is never subject to `AppendError::AppendIntoShadowedRange`.
        let after_ctx = sink.context().unwrap();
        let reinjected = after_ctx.nodes().iter().find(|node| {
            node.key()
                == SurfaceKey::Node {
                    step: at,
                    lane: Lane::Prelude,
                    slot: first_free_slot,
                }
        });
        let node = reinjected.expect("the re-injected UserMessage must be a live node");
        assert!(!node.shadowed());
        match node.body() {
            NodeBody::User { content } => {
                assert_eq!(content, &vec![ContentBlock::text("reinjection-1")]);
            }
            other => panic!("expected a User node, got {other:?}"),
        }
    }

    /// compaction.md §8.1's theorem: pass *n+1*'s range begins at exactly re-injection *n*'s
    /// step, so re-injection *n* is swallowed by pass *n+1*'s own shadow — `project()` never
    /// carries more than one live re-injection. Proven directly with two EXPLICIT ranges
    /// (`PassRequest::Explicit`) rather than fought out of `choose_cut`'s own step-count floor,
    /// since the theorem is about the RELATIONSHIP between a re-injection's step and the next
    /// pass's `first_live`, not about the preventive trigger's own arithmetic.
    #[test]
    fn two_passes_leave_exactly_one_live_reinjection() {
        let mut sink = summarizable_log(6, vec![]);
        let clock = FixedClock::new(10_000);
        let cfg = session_config(None, 100);
        let mut breaker = SummaryBreaker::new();
        let mut hooks = RecordingHooks::new();

        // Pass 1: summarize steps 0..=1. The hook re-injects at step 2 (the step immediately
        // after `range.last_step()`), slot 0 — re-injection 1.
        let range1 = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 1)).unwrap();
        let outcome1 = pass(
            &mut sink,
            &clock,
            &RequestCapturingProvider::once(vec![
                text_block_event("summary one"),
                finished_event(StopReason::EndTurn, None),
            ]),
            &cfg,
            &mut hooks,
            &mut breaker,
            &[],
            PassRequest::Explicit {
                range: range1,
                strategy: Some(CompactionStrategy::Summarize),
                tokens: TokenHistory::default(),
            },
        )
        .unwrap();
        assert!(matches!(outcome1, CompactionOutcome::Compacted { .. }));
        assert_eq!(hooks.calls.len(), 1);
        let (at1, _) = hooks.calls[0];
        assert_eq!(
            at1,
            StepId::new(0, 2),
            "the step right after range1.last_step()"
        );

        // Pass 2: an explicit range that BEGINS AT exactly re-injection 1's step (step 2) —
        // the theorem's own premise — through step 3. This range covers everything re-injection
        // 1 occupies, so pass 2's own `Replace` swallows it.
        let range2 = SurfaceRange::new(StepId::new(0, 2), StepId::new(0, 3)).unwrap();
        let outcome2 = pass(
            &mut sink,
            &clock,
            &RequestCapturingProvider::once(vec![
                text_block_event("summary two"),
                finished_event(StopReason::EndTurn, None),
            ]),
            &cfg,
            &mut hooks,
            &mut breaker,
            &[],
            PassRequest::Explicit {
                range: range2,
                strategy: Some(CompactionStrategy::Summarize),
                tokens: TokenHistory::default(),
            },
        )
        .unwrap();
        assert!(matches!(outcome2, CompactionOutcome::Compacted { .. }));
        assert_eq!(
            hooks.calls.len(),
            2,
            "the hook fires once per completed pass"
        );
        let (at2, _) = hooks.calls[1];
        assert_eq!(
            at2,
            StepId::new(0, 4),
            "the step right after range2.last_step()"
        );

        // `project()` after both passes carries EXACTLY ONE live UserMessage whose content is a
        // re-injection tag — re-injection 1 was swallowed by pass 2's own `Replace`, so only
        // re-injection 2 survives.
        let final_ctx = sink.context().unwrap();
        let reinjections: Vec<&str> = final_ctx
            .nodes()
            .iter()
            .filter_map(|node| match node.body() {
                NodeBody::User { content } => content.iter().find_map(|block| match block {
                    ContentBlock::Text { text } if text.starts_with("reinjection-") => {
                        Some(text.as_str())
                    }
                    _ => None,
                }),
                _ => None,
            })
            .collect();
        assert_eq!(
            reinjections,
            vec!["reinjection-2"],
            "exactly one live re-injection must survive — the first was swallowed by pass 2"
        );
    }
}
