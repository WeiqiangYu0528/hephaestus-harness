//! The `Delegate` seam (docs/design/subagents.md §8.2): how `core` runs a child session's turn
//! without opening a database of its own. Exactly [`sink::EventSink`]'s direction and exactly
//! `orchestrator::gate`'s three-step shape — `core` defines the trait, `server` implements it
//! over the turn-scoped `Rc<RefCell<SessionStore>>` share, on the SAME thread (subagents.md §2.2:
//! nested-blocking, no new thread, no second writer).
//!
//! ## `ChildOutcome` is imported, not redeclared
//!
//! [`hephaestus_events::ChildOutcome`] (`Completed | Failed | Aborted`) is `events`' own enum,
//! re-exported by this module rather than mirrored. `crates/vcs/src/vcs_map.rs` is the precedent
//! that could make redeclaring look like this workspace's house style — `vcs` mirrors
//! `hephaestus_vcs`'s status types into `events`' wire vocabulary because Global Constraint 4
//! there (diffs.md §1.1) forbids `vcs` from depending on `events` at all, so a `From` impl
//! cannot exist and a second copy plus a census test is the only honest option. **That boundary
//! reason does not apply here.** `core` already depends on `events` (see this crate's own
//! `Cargo.toml` and `lib.rs`'s module doc: "Internal dependencies: events, providers, tools,
//! sandbox"), so `DelegateResult` can simply carry `events`' own type. A second, core-local
//! `ChildOutcome` would need its own two-way census test to stay honest (`vcs_map.rs`'s own
//! `#[cfg(test)]` block is exactly that tax) for zero boundary benefit — this module would be
//! paying the precedent's cost without the precedent's reason.
//!
//! ## Why `DelegateRefusal` carries `String`, never a `server` type
//!
//! This module names no type from `hephaestus_server` — it cannot: the crate dependency graph
//! runs `server -> core` (`scripts/check_boundaries.py`'s `ALLOWED` map), never the other
//! direction, so a `core` module that named a `server` type (say, `server::store::StoreError`)
//! would not compile, independent of anything this spec rules. `DelegateRefusal::Storage`
//! therefore carries an already-rendered `detail: String` — the same choice `resolve_profile`
//! made for `DelegateRefusal::UnknownModel` and the same reason `Approver`/`EventSink` return
//! plain values across this seam rather than reaching back into a type only the implementor can
//! see.

use hephaestus_events::{ChildOutcome, ContentBlock, SessionId, ToolCallId};

/// How `core` runs a child session without opening a database (subagents.md §8.2). `server`
/// implements this over the turn-scoped `Rc<RefCell<SessionStore>>` share, on the SAME thread —
/// the mirror of `EventSink`, which `core` also defines and `server` also implements.
pub trait Delegate {
    /// Creates the child session and authors its `Preamble`. Returns the child's id, or a
    /// refusal — depth, budget, an unknown model, or delegation not being available on this
    /// server. Refusing here means NO child exists, so `core` appends no `ChildSpawned`
    /// (subagents.md §7.4): a refusal and a failure are different facts (Global Constraint 8 —
    /// `run` governs outcomes, `begin` governs preconditions), which is why `begin` returns a
    /// `Result` and `run` never does.
    fn begin(&mut self, req: &DelegateRequest) -> Result<SessionId, DelegateRefusal>;

    /// Runs the child's one turn to completion, synchronously, on the caller's thread. TOTAL:
    /// every failure is a value on [`DelegateResult`], never an `Err` (Global Constraint 8,
    /// `sandbox::confine`'s exact shape — CLAUDE.md, Seams). No caller can route around the
    /// outcome by matching on a `Result` and forgetting the `Err` arm, because there is none.
    fn run(&mut self, child: &SessionId, brief: Vec<ContentBlock>) -> DelegateResult;

    /// Starts `child`'s turn on its own turn-runner thread and returns immediately
    /// (concurrent-turns-plan.md Task 8, concurrent-turns.md §6.2). Sits on [`Delegate::begin`]'s
    /// side of this trait's split, NOT [`Delegate::run`]'s: it governs a PRECONDITION — can this
    /// turn start at all — and therefore returns a `Result`, exactly as `begin` does. `run` stays
    /// TOTAL because it governs an OUTCOME; nothing here changes that. An earlier draft of
    /// concurrent-turns.md §6.2 described this method as "TOTAL, like `run`: a refusal is a value,
    /// never an `Err`" over this exact signature — self-contradictory, and corrected in the spec
    /// rather than copied here.
    ///
    /// The child's outcome does NOT come back through this call — it arrives later, as a
    /// follow-up on the parent's session (concurrent-turns.md §6.3), delivered entirely by
    /// `server` on the dispatch thread. `child` must already exist (a prior, successful
    /// [`Delegate::begin`] call) — this method only starts its first turn; it does not create the
    /// session or author its `Preamble`.
    fn detach(
        &mut self,
        child: &SessionId,
        brief: Vec<ContentBlock>,
    ) -> Result<(), DelegateRefusal>;
}

/// What `core` asks a [`Delegate`] to begin. `call` is the parent's `task` tool call id, carried
/// through so the implementor can correlate the child it creates back to the call that asked for
/// it (subagents.md §7.3's header names both).
pub struct DelegateRequest {
    /// The parent session spawning the child.
    pub parent: SessionId,
    /// The parent's `task` tool call this request is answering.
    pub call: ToolCallId,
    /// The one-line human-facing description from the tool's arguments (subagents.md §7.2) —
    /// not the prompt, which never leaves the brief passed to [`Delegate::run`].
    pub description: String,
    /// An optional model override, resolved by the implementor through the same
    /// `core::ingredients::resolve_profile` the parent's own model came from. `None` means
    /// inherit the parent's model (subagents.md §4.3).
    pub model: Option<String>,
    /// Whether this call asked to run in the background (concurrent-turns-plan.md Task 8,
    /// concurrent-turns.md §6.1/§6.5). A `core` type with no wire representation — no
    /// `SCHEMA_VERSION`/`PROTOCOL_VERSION`/census-constant move (concurrent-turns.md §6.5's own
    /// ruling) — so [`Delegate::begin`] can enforce `max_concurrent_children` (Task 9) alongside
    /// `max_depth`/`max_children_per_turn`, instead of [`Delegate::detach`] re-deriving a bound
    /// `begin` already checked.
    pub background: bool,
}

/// The settled result of one child turn (subagents.md §7.3, §7.4). Never wrapped in a `Result` —
/// see [`Delegate::run`]'s own doc for why.
pub struct DelegateResult {
    /// How the child's turn ended. `events`' own enum — see this module's doc for why it is not
    /// redeclared here.
    pub outcome: ChildOutcome,
    /// The child's final assistant message text, verbatim, for the parent's `ToolResult` body
    /// (subagents.md §7.3).
    pub final_message: String,
}

/// Why [`Delegate::begin`] could not create a child. Each variant is a different precondition
/// that failed before any child existed, so none of them costs a `ChildSpawned` append
/// (subagents.md §7.4's failure-mapping table, "refused before the child existed" row).
#[derive(Debug)]
pub enum DelegateRefusal {
    /// The parent is already at `max_depth` (subagents.md §6.1): the child's catalog would have
    /// no `task` tool, so spawning one more level is refused rather than silently allowed and
    /// then starved of the tool that would let it recurse further.
    DepthExceeded {
        /// The depth a child spawned here would sit at.
        depth: u32,
        /// The configured `max_depth` it exceeds.
        max: u32,
    },
    /// This turn already spawned `max_children_per_turn` children (subagents.md §6.2) — a
    /// cumulative-cost bound, not a concurrency bound, because under §2.2 at most one child ever
    /// runs at a time.
    BudgetExceeded {
        /// How many children this turn has already spawned.
        spawned: u32,
        /// The configured `max_children_per_turn` it would exceed.
        max: u32,
    },
    /// The `task` call's optional `model` argument named a profile `resolve_profile` does not
    /// know. `detail` is `resolve_profile`'s own already-actionable string, carried verbatim
    /// (subagents.md §8.4(c) step 3) rather than rewritten.
    UnknownModel {
        /// `resolve_profile`'s own error string.
        detail: String,
    },
    /// This server has no `Delegate` wired at all — [`NoDelegate`], every offline `core` test,
    /// and a bare `Server::new` all refuse this way.
    Unavailable {
        /// A sentence a model can act on: what happened and, implicitly, why trying again with
        /// the same tool will not help.
        detail: String,
    },
    /// The child's session could not be created in the store. `detail` is already-rendered text
    /// — see this module's doc for why this variant carries a `String` rather than a `server`
    /// error type.
    Storage {
        /// The store's own failure text.
        detail: String,
    },
    /// This turn already has `max_concurrent_children` background children running at once
    /// (concurrent-turns-plan.md Task 9, concurrent-turns.md §6.5) — a genuine CONCURRENCY bound,
    /// unlike [`DelegateRefusal::BudgetExceeded`]'s cumulative one. Checked in [`Delegate::begin`]
    /// (which already enforces depth and budget) rather than [`Delegate::detach`], so a
    /// `background: true` call refused for concurrency appends no `ChildSpawned`, exactly as a
    /// depth refusal does.
    ConcurrencyExceeded {
        /// How many background children are already running for this turn.
        running: u32,
        /// The configured `max_concurrent_children` it would exceed.
        max: u32,
    },
}

impl DelegateRefusal {
    /// Renders this refusal as one actionable sentence — the text that becomes the parent's
    /// `ToolFailure` detail (subagents.md §7.4). Exhaustive, no `_` arm (Global Constraint 9): a
    /// variant added to this enum must fail to compile here until this match is extended, the
    /// same discipline `crates/vcs/src/vcs_map.rs`'s wire-mapping matches use.
    pub fn render(&self) -> String {
        match self {
            DelegateRefusal::DepthExceeded { depth, max } => format!(
                "cannot spawn a subagent: depth {depth} would exceed the configured max_depth \
                 {max}; finish this work without delegating further"
            ),
            DelegateRefusal::BudgetExceeded { spawned, max } => format!(
                "cannot spawn a subagent: this turn already spawned {spawned} of {max} allowed \
                 children; finish the remaining work directly instead of delegating more of it"
            ),
            DelegateRefusal::UnknownModel { detail } => detail.clone(),
            DelegateRefusal::Unavailable { detail } => detail.clone(),
            DelegateRefusal::Storage { detail } => {
                format!("could not create the child session: {detail}")
            }
            DelegateRefusal::ConcurrencyExceeded { running, max } => format!(
                "cannot start this subagent in the background: {running} of {max} allowed \
                 background children are already running for this turn; wait for one to settle, \
                 spawn it blocking instead, or finish the remaining work directly"
            ),
        }
    }
}

impl std::fmt::Display for DelegateRefusal {
    /// Delegates to [`DelegateRefusal::render`] so there is exactly one rendering, reachable
    /// either way a caller prefers to ask for it.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.render())
    }
}

/// The default: refuses everything, honestly. What a bare `Server::new`, every offline `core`
/// test, and any future embedder without a store gets — `DenyingApprover`'s exact standing
/// (`approver.rs`): a fail-safe default that never blocks and never panics on the path every
/// unconfigured caller actually takes.
pub struct NoDelegate;

impl Delegate for NoDelegate {
    /// Always refuses, unconditionally and synchronously — no store, no transport, no state.
    /// Never a panic and never a silent empty result: the model asked a real tool and is owed a
    /// straight, actionable answer (subagents.md §8.2).
    fn begin(&mut self, _req: &DelegateRequest) -> Result<SessionId, DelegateRefusal> {
        Err(DelegateRefusal::Unavailable {
            detail: "this server does not run subagents".to_string(),
        })
    }

    /// Never reachable: `begin` always refuses, and `core::step::run_delegated` (Task 4) only
    /// ever calls `run` after a successful `begin` — so nothing on this server's path can reach
    /// this call. `unreachable!()` here is `UnknownTool::execute`'s own precedent, one file over
    /// (`crates/core/src/dispatch.rs:105-114`): the unreachable case is recorded directly, with
    /// a comment naming why, rather than exercised by a test that would have to construct a
    /// call this type can never actually receive.
    fn run(&mut self, _child: &SessionId, _brief: Vec<ContentBlock>) -> DelegateResult {
        unreachable!(
            "NoDelegate::run is never called: NoDelegate::begin always refuses, and core only \
             calls run() after a successful begin() (subagents.md §8.2)"
        )
    }

    /// Never reachable, for the identical reason [`NoDelegate::run`] is not: `begin` always
    /// refuses, and `core::dispatch::run_delegated` only ever calls `detach` after a successful
    /// `begin` (concurrent-turns.md §6.2's own step order).
    fn detach(
        &mut self,
        _child: &SessionId,
        _brief: Vec<ContentBlock>,
    ) -> Result<(), DelegateRefusal> {
        unreachable!(
            "NoDelegate::detach is never called: NoDelegate::begin always refuses, and core only \
             calls detach() after a successful begin() (concurrent-turns.md §6.2)"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> DelegateRequest {
        DelegateRequest {
            parent: SessionId::new("s-parent"),
            call: ToolCallId::new("c1"),
            description: "do the thing".to_string(),
            model: None,
            background: false,
        }
    }

    // ---- NoDelegate ----

    #[test]
    fn no_delegate_refuses_begin_with_an_unavailable_detail_mentioning_subagents() {
        let mut delegate = NoDelegate;
        let result = delegate.begin(&request());

        match result {
            Err(DelegateRefusal::Unavailable { detail }) => {
                assert!(
                    detail.to_lowercase().contains("subagent"),
                    "the detail must mention subagents so a model can act on it, got {detail:?}"
                );
            }
            other => panic!("expected Err(DelegateRefusal::Unavailable {{ .. }}), got {other:?}"),
        }
    }

    #[test]
    fn no_delegate_refuses_every_time_it_is_asked() {
        let mut delegate = NoDelegate;
        for _ in 0..3 {
            assert!(matches!(
                delegate.begin(&request()),
                Err(DelegateRefusal::Unavailable { .. })
            ));
        }
    }

    // `NoDelegate::run` is intentionally never called by any test in this module — it is
    // `unreachable!()` by construction (see its own doc), and a test that called it would only
    // be asserting that `unreachable!()` panics, which proves nothing about this seam.

    // ---- DelegateRefusal::render / Display ----

    #[test]
    fn each_refusal_variant_renders_a_distinct_actionable_string() {
        let variants = [
            DelegateRefusal::DepthExceeded { depth: 2, max: 1 },
            DelegateRefusal::BudgetExceeded { spawned: 5, max: 5 },
            DelegateRefusal::UnknownModel {
                detail: "unknown model \"sonnet\" — configured: none".to_string(),
            },
            DelegateRefusal::Unavailable {
                detail: "this server does not run subagents".to_string(),
            },
            DelegateRefusal::Storage {
                detail: "disk full".to_string(),
            },
            DelegateRefusal::ConcurrencyExceeded { running: 3, max: 3 },
        ];

        let rendered: Vec<String> = variants.iter().map(DelegateRefusal::render).collect();

        for text in &rendered {
            assert!(!text.is_empty(), "a rendered refusal must not be empty");
        }

        let unique: std::collections::BTreeSet<&String> = rendered.iter().collect();
        assert_eq!(
            unique.len(),
            rendered.len(),
            "every variant must render to a distinct string, got {rendered:?}"
        );
    }

    #[test]
    fn depth_exceeded_render_names_both_numbers() {
        let refusal = DelegateRefusal::DepthExceeded { depth: 2, max: 1 };
        let text = refusal.render();
        assert!(text.contains('2'), "must name the depth that was hit");
        assert!(text.contains('1'), "must name the configured max");
    }

    #[test]
    fn budget_exceeded_render_names_both_numbers() {
        let refusal = DelegateRefusal::BudgetExceeded { spawned: 5, max: 5 };
        let text = refusal.render();
        assert!(text.contains('5'), "must name the spawned/max count");
    }

    #[test]
    fn unknown_model_and_unavailable_carry_their_detail_verbatim() {
        let unknown = DelegateRefusal::UnknownModel {
            detail: "unknown model \"sonnet\" — configured: none".to_string(),
        };
        assert_eq!(
            unknown.render(),
            "unknown model \"sonnet\" — configured: none",
            "UnknownModel must carry resolve_profile's own string verbatim, not rewrite it"
        );

        let unavailable = DelegateRefusal::Unavailable {
            detail: "this server does not run subagents".to_string(),
        };
        assert_eq!(unavailable.render(), "this server does not run subagents");
    }

    #[test]
    fn storage_render_names_the_underlying_detail() {
        let refusal = DelegateRefusal::Storage {
            detail: "disk full".to_string(),
        };
        assert!(refusal.render().contains("disk full"));
    }

    #[test]
    fn concurrency_exceeded_render_names_both_numbers_and_actionable_alternatives() {
        let refusal = DelegateRefusal::ConcurrencyExceeded { running: 3, max: 3 };
        let text = refusal.render();
        assert!(text.contains('3'), "must name the running/max count");
        assert!(
            text.to_lowercase().contains("background"),
            "must say what the model is bumping into, got {text:?}"
        );
    }

    #[test]
    fn display_matches_render() {
        let refusal = DelegateRefusal::DepthExceeded { depth: 3, max: 1 };
        assert_eq!(refusal.to_string(), refusal.render());
    }

    // ---- the module names no type from `server` ----
    //
    // This cannot be a runtime test: `crates/core/Cargo.toml` does not depend on
    // `hephaestus-server` at all (`scripts/check_boundaries.py`'s `ALLOWED` map runs
    // `server -> core`, never the reverse), so a test that tried to name a `server` type would
    // fail to compile the whole crate, not fail this one test. The compile-level proof IS this
    // module compiling as part of `hephaestus-core` with no such dependency declared — see the
    // module doc's "Why `DelegateRefusal` carries `String`" section for the argument in prose.
    #[test]
    fn delegate_refusal_storage_carries_a_string_not_a_server_type() {
        // If `Storage` carried anything from `hephaestus_server` (e.g. a `StoreError`), this
        // crate could not compile at all, since `core` has no dependency on `server`. The
        // strongest thing a runtime test can do is pin the field's actual type by using it as a
        // `String` directly, so a future edit that tried to widen it away from `String` would
        // have to change this line too.
        let detail: String = "disk full".to_string();
        let refusal = DelegateRefusal::Storage {
            detail: detail.clone(),
        };
        // `if let` rather than a `match` with a `_` arm: Global Constraint 9 forbids `_` arms on
        // an EXHAUSTIVE match over `DelegateRefusal`, and this is neither exhaustive nor trying
        // to be — it only cares about the one variant this test constructed.
        if let DelegateRefusal::Storage { detail: d } = refusal {
            assert_eq!(d, detail);
        } else {
            panic!("constructed as DelegateRefusal::Storage; must destructure as one");
        }
    }
}
