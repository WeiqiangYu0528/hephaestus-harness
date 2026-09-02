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
    CompactionStrategy, ContentBlock, EventBody, JournalEvent, Lane, ModelContext, NodeBody, Seq,
    Shadow, ShadowCause, ShadowOp, ShadowReplacement, StepId, SurfaceEvent, SurfaceKey,
    SurfaceRange, Timestamp,
};
use hephaestus_tools::Eviction;

use crate::config::{
    COMPACTION_TARGET_PERCENT, COMPACTION_TRIGGER_PERCENT, PRUNE_PROTECT_STEPS,
    RETAINED_TAIL_STEPS, SessionConfig,
};
use crate::eviction::{build_preview, estimate_tokens, joined_text};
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use hephaestus_events::{
        AppendError, AssistantMessage, ContentBlock, DrainMode, EventBody, JournalEvent, Preamble,
        SessionId, Shadow, ShadowCause, ShadowOp, ShadowReplacement, StepId, StopReason,
        SurfaceEvent, SystemPrompt, Timestamp, ToolCallId, ToolCallRef, ToolOutcome, ToolResult,
        UserMessage, UserOrigin,
    };
    use hephaestus_providers::RequestParams;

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
}
