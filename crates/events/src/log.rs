//! The append-only session log. `EventLog::append` is where the invariants documented
//! elsewhere in this crate stop being documentation: it mints every `Seq` and rejects the
//! structurally illegal appends listed in `AppendError` before an event can become durable.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::content::{BlobHash, ContentBlock};
use crate::event::{Event, EventBody};
use crate::ids::{Seq, SessionId, StepId, Timestamp, ToolCallId};
use crate::journal::JournalEvent;
use crate::surface::{ShadowOp, ShadowReplacement, SurfaceEvent, ToolOutcome};
use crate::surface_key::{Lane, SurfaceKey, SurfaceRange};

/// In-memory materialization of one session's log plus the indexes needed to reject
/// illegal appends. `server` persists it; `events` never touches a disk.
#[derive(Clone, Debug)]
pub struct EventLog {
    session: SessionId,
    events: Vec<Event>,
    next_seq: Seq,
    /// Where every live `Append`-op surface event currently sits.
    occupied: BTreeMap<SurfaceKey, Seq>,
    /// Single-node shadow targets that have already been superseded.
    superseded: BTreeSet<SurfaceKey>,
    /// Whole-step ranges shadowed by a `Replace`, paired with the `Seq` of the `Shadow`
    /// that produced each one (reported as `AppendError::AppendIntoShadowedRange::shadowed_by`).
    shadow_ranges: Vec<(Seq, SurfaceRange)>,
    /// Calls dispatched or skipped, with no result yet, paired with the `(StepId, u16)`
    /// coordinate they were dispatched/skipped at. The step half detects a `Replace` that
    /// would cross an open call; the slot half is what makes `ResultCoordinateMismatch`
    /// total — a `ToolResult` must match its dispatch's full coordinate, not just its step.
    open_calls: BTreeMap<ToolCallId, (StepId, u16)>,
    /// Calls an `AssistantMessage` declared, paired with the step that declared them.
    /// Populated at `AssistantMessage` append time — before any dispatch — and drained at
    /// the same point `open_calls` is: when the call is answered. Closes the
    /// server-crate.md §4.2a hole (compaction.md §3.3): a call the model declared but that
    /// was never dispatched does not appear in `open_calls`, so check 6c must consult this
    /// index too or a `Replace` could legally shadow its step, stranding the eventual
    /// dispatch/result behind `AppendIntoShadowedRange` forever.
    declared_calls: BTreeMap<ToolCallId, StepId>,
    /// Calls that already have a `ToolResult`.
    answered_calls: BTreeSet<ToolCallId>,
    has_preamble: bool,
}

/// The index update produced by a successful validation, applied only once the whole
/// event has been accepted. Keeps `append`/`append_event` from mutating anything before
/// every check has passed.
enum Effect {
    /// An `Append`-op surface event (including `Preamble`) takes a fresh key.
    Occupy { key: SurfaceKey },
    /// An `AssistantMessage` occupies a key and declares zero or more calls into
    /// `declared_calls` (Task 1, compaction.md §3.3). Widened from a bare `Occupy` because
    /// declaring is a fact check 6c needs even before any call is dispatched.
    AssistantMessage {
        key: SurfaceKey,
        declared: Vec<(ToolCallId, StepId)>,
    },
    /// A `ToolResult` both occupies a key and pairs off its call.
    OccupyAndAnswerCall { key: SurfaceKey, call: ToolCallId },
    /// A `Shadow::Supersede` marks its target superseded.
    Supersede { target: SurfaceKey },
    /// A `Shadow::Replace` records its shadowed range.
    Replace { range: SurfaceRange },
    /// A journal dispatch/skip opens a call.
    OpenCall {
        call: ToolCallId,
        step: StepId,
        slot: u16,
    },
    /// No index update (most journal events).
    None,
}

impl EventLog {
    /// Starts an empty log for `session`.
    pub fn new(session: SessionId) -> Self {
        Self {
            session,
            events: Vec::new(),
            next_seq: Seq::ZERO,
            occupied: BTreeMap::new(),
            superseded: BTreeSet::new(),
            shadow_ranges: Vec::new(),
            open_calls: BTreeMap::new(),
            declared_calls: BTreeMap::new(),
            answered_calls: BTreeSet::new(),
            has_preamble: false,
        }
    }

    /// Mints the next `Seq` and appends. THE ONLY MUTATOR for live writes.
    ///
    /// On any error `self` is unchanged: every check runs before any index is mutated.
    pub fn append(&mut self, at: Timestamp, body: EventBody) -> Result<Seq, AppendError> {
        let effect = self.check_append(&body)?;
        let seq = self.next_seq;
        self.apply(effect, seq);
        self.events.push(Event {
            seq,
            session: self.session.clone(),
            at,
            body,
        });
        self.next_seq = seq.next();
        Ok(seq)
    }

    /// Replay/load path: `event.seq` must equal `self.next_seq()` and `event.session` must
    /// match. Runs the same invariant checks as `append`.
    pub fn append_event(&mut self, event: Event) -> Result<(), AppendError> {
        if event.seq != self.next_seq {
            return Err(AppendError::SeqOutOfOrder {
                expected: self.next_seq,
                found: event.seq,
            });
        }
        if event.session != self.session {
            return Err(AppendError::WrongSession);
        }
        let effect = self.check_append(&event.body)?;
        self.apply(effect, event.seq);
        self.next_seq = event.seq.next();
        self.events.push(event);
        Ok(())
    }

    /// The session this log belongs to.
    pub fn session(&self) -> &SessionId {
        &self.session
    }

    /// Every event appended so far, in `Seq` order.
    pub fn events(&self) -> &[Event] {
        &self.events
    }

    /// The surface events appended so far, paired with their `Seq`, in order.
    pub fn surface_events(&self) -> impl Iterator<Item = (Seq, &SurfaceEvent)> + '_ {
        self.events
            .iter()
            .filter_map(|e| e.body.as_surface().map(|s| (e.seq, s)))
    }

    /// Every `BlobHash` a `ContentBlock::Image` anywhere in this log points to (Task 17, spec
    /// §2.5's Ruling B5) — what a jsonl export's blob prologue must carry so the export is a
    /// complete, portable session rather than a manifest. A `BTreeSet`, not a `Vec`, so the
    /// prologue's line order is deterministic (Global Constraint 16): two exports of the same
    /// session are byte-identical, and iteration order never depends on append order.
    ///
    /// Walks the same four surface bodies `server::dispatch`'s own image-gate walk already
    /// established as the closed surface's complete list for `ContentBlock` (its
    /// `content_has_image`/`surface_has_image` — `UserMessage.content`,
    /// `AssistantMessage.content`, a successful `ToolResult`'s `ToolOutcome::Ok.content`, and
    /// **both** arms of a `Shadow`'s `ShadowReplacement` — plus `journal_has_image`'s one
    /// journal exception, `JournalEvent::SteeringEnqueued.content` (the only `JournalEvent`
    /// variant `events` lets a `ContentBlock` ride in, so a durable steering record cannot
    /// smuggle an image nothing else references). `events` still never touches a disk — this
    /// only ever reads `self.events`, already in memory.
    pub fn referenced_blobs(&self) -> BTreeSet<BlobHash> {
        let mut hashes = BTreeSet::new();
        for event in &self.events {
            hashes.extend(body_referenced_blobs(&event.body));
        }
        hashes
    }

    /// The `Seq` the next `append` will mint.
    pub fn next_seq(&self) -> Seq {
        self.next_seq
    }

    /// The number of events appended so far.
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// `true` if no event has been appended yet.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// The event at `seq`, or `None` if it is past the end.
    ///
    /// O(1): `append` mints `Seq`s densely from zero and `append_event` enforces contiguity,
    /// so `seq` is an index. That contiguity is an invariant of this type, not an assumption
    /// about callers — see `AppendError::SeqOutOfOrder`.
    ///
    /// Converts via `usize::try_from(seq.0).ok()`, not `as usize`: on a 32-bit target a `u64`
    /// seq past `usize::MAX` would silently truncate under `as`, and a truncated value can
    /// land back IN BOUNDS — returning the wrong event instead of `None`. `try_from` makes
    /// "does not fit in `usize`" its own `None`, not a bit-truncated alias for some other seq.
    pub fn get(&self, seq: Seq) -> Option<&Event> {
        usize::try_from(seq.0)
            .ok()
            .and_then(|index| self.events.get(index))
    }

    /// Runs every check `append`/`append_event` share, without mutating any index.
    fn check_append(&self, body: &EventBody) -> Result<Effect, AppendError> {
        match body {
            EventBody::Journal(journal_event) => Ok(Self::validate_journal(journal_event)),
            EventBody::Surface(surface_event) => self.validate_surface(surface_event),
        }
    }

    /// Journal events carry no log-relative invariant except opening a call.
    fn validate_journal(journal_event: &JournalEvent) -> Effect {
        match journal_event {
            JournalEvent::ToolCallDispatched {
                call, step, slot, ..
            }
            | JournalEvent::ToolCallSkipped {
                call, step, slot, ..
            } => Effect::OpenCall {
                call: call.clone(),
                step: *step,
                slot: *slot,
            },
            _ => Effect::None,
        }
    }

    fn validate_surface(&self, surface_event: &SurfaceEvent) -> Result<Effect, AppendError> {
        if matches!(surface_event, SurfaceEvent::Preamble(_)) {
            if self.has_preamble {
                return Err(AppendError::PreambleAlreadyPresent);
            }
        } else if !self.has_preamble {
            return Err(AppendError::PreambleMissing);
        }

        match surface_event {
            SurfaceEvent::Preamble(_) | SurfaceEvent::UserMessage(_) => {
                let key = surface_event.op().key();
                self.check_not_occupied(key)?;
                self.check_not_shadowed(key)?;
                Ok(Effect::Occupy { key })
            }
            SurfaceEvent::AssistantMessage(message) => {
                for (index, call) in message.calls.iter().enumerate() {
                    if call.slot != index as u16 {
                        return Err(AppendError::SlotNotDense {
                            index,
                            slot: call.slot,
                        });
                    }
                }
                let key = surface_event.op().key();
                self.check_not_occupied(key)?;
                self.check_not_shadowed(key)?;
                let declared = message
                    .calls
                    .iter()
                    .map(|call| (call.id.clone(), message.step))
                    .collect();
                Ok(Effect::AssistantMessage { key, declared })
            }
            SurfaceEvent::ToolResult(result) => {
                // Checked in this order (rather than the reverse) so that a call which has
                // already been answered once is reported as `DuplicateResult` even though
                // it is no longer present in `open_calls` (see `apply`, which moves it out
                // of `open_calls` on the first success).
                if self.answered_calls.contains(&result.call) {
                    return Err(AppendError::DuplicateResult {
                        call: result.call.clone(),
                    });
                }
                let &(dispatch_step, dispatch_slot) = self
                    .open_calls
                    .get(&result.call)
                    .ok_or_else(|| AppendError::UnknownCall {
                        call: result.call.clone(),
                    })?;
                // The result must land at the coordinate its dispatch declared. Left
                // unchecked this is a second route to an unanswerable call: a `Replace`
                // legally covers the *claimed* step while the call was dispatched
                // elsewhere, and the pending result then hits `AppendIntoShadowedRange`
                // forever — check 6c only guards the range against the dispatch step, so
                // this is what makes that guard total.
                if (dispatch_step, dispatch_slot) != (result.step, result.slot) {
                    return Err(AppendError::ResultCoordinateMismatch {
                        call: result.call.clone(),
                        expected: SurfaceKey::node(dispatch_step, Lane::Results, dispatch_slot),
                        found: SurfaceKey::node(result.step, Lane::Results, result.slot),
                    });
                }
                let key = surface_event.op().key();
                self.check_not_occupied(key)?;
                self.check_not_shadowed(key)?;
                Ok(Effect::OccupyAndAnswerCall {
                    key,
                    call: result.call.clone(),
                })
            }
            SurfaceEvent::Shadow(shadow) => match &shadow.op {
                ShadowOp::Supersede { target } => {
                    if matches!(target, SurfaceKey::Preamble) {
                        return Err(AppendError::PreambleUnshadowable);
                    }
                    if !self.occupied.contains_key(target) {
                        return Err(AppendError::ShadowTargetMissing { key: *target });
                    }
                    if self.superseded.contains(target) {
                        return Err(AppendError::AlreadySuperseded { key: *target });
                    }
                    let is_results_slot = target.lane() == Some(Lane::Results);
                    let is_tool_result_replacement =
                        matches!(shadow.replacement, ShadowReplacement::ToolResult { .. });
                    if is_results_slot != is_tool_result_replacement {
                        return Err(AppendError::ReplacementRoleMismatch { key: *target });
                    }
                    self.check_not_shadowed(*target)?;
                    Ok(Effect::Supersede { target: *target })
                }
                ShadowOp::Replace { range } => {
                    // Check 6a: `Replace` requires a `User` replacement. A compaction
                    // summary is prose; a `ToolResult` replacement here would place a
                    // tool-result node at the range head with no preceding tool call — a
                    // pairing violation. Together with the `Supersede` role check, the
                    // rule is uniform: superseding a `Results` slot requires
                    // `ToolResult`, everything else requires `User`.
                    if !matches!(shadow.replacement, ShadowReplacement::User { .. }) {
                        return Err(AppendError::ReplacementRoleMismatch {
                            key: surface_event.op().key(),
                        });
                    }
                    let has_target = self.occupied.keys().any(|key| range.contains(key));
                    if !has_target {
                        return Err(AppendError::ShadowTargetMissing {
                            key: SurfaceKey::Node {
                                step: range.first_step(),
                                lane: Lane::Prelude,
                                slot: 0,
                            },
                        });
                    }
                    // Check 6c: no key in `range` may belong to a declared-or-dispatched-
                    // but-unanswered call (compaction.md §3.3, the server-crate.md §4.2a
                    // fix — Task 1). `open_calls` alone only caught a call once it was
                    // dispatched; a call an `AssistantMessage` declared but that was never
                    // dispatched sat outside `open_calls` entirely, so a `Replace` could
                    // legally shadow its step — and the eventual dispatch/result would
                    // then land inside the shadowed range and hit
                    // `AppendIntoShadowedRange` (check 7b) forever. Consulting
                    // `declared_calls` too closes that hole. Only the step half of the
                    // coordinate matters here — the range addresses whole steps, so the
                    // slot is irrelevant to whether it crosses this open call.
                    // Both maps are walked into a `BTreeSet` (dedup for a call that is in
                    // both — dispatched calls sit in each until answered) so the reported
                    // call is the deterministic BTreeMap/BTreeSet-least one, exactly as
                    // check 6c already guaranteed for `open_calls` alone.
                    let mut in_range: BTreeSet<&ToolCallId> = BTreeSet::new();
                    in_range.extend(
                        self.open_calls
                            .iter()
                            .filter(|(_, (step, _))| range.contains_step(*step))
                            .map(|(call, _)| call),
                    );
                    in_range.extend(
                        self.declared_calls
                            .iter()
                            .filter(|(_, step)| range.contains_step(**step))
                            .map(|(call, _)| call),
                    );
                    if let Some(&call) = in_range.iter().next() {
                        return Err(AppendError::ReplaceAcrossOpenCall {
                            range: *range,
                            call: call.clone(),
                        });
                    }
                    if self
                        .shadow_ranges
                        .iter()
                        .any(|(_, existing)| existing.covers(range))
                    {
                        return Err(AppendError::RangeAlreadyShadowed { range: *range });
                    }
                    Ok(Effect::Replace { range: *range })
                }
            },
        }
    }

    fn check_not_occupied(&self, key: SurfaceKey) -> Result<(), AppendError> {
        if let Some(&held_by) = self.occupied.get(&key) {
            return Err(AppendError::KeyOccupied { key, held_by });
        }
        Ok(())
    }

    /// Rejects a key that falls inside an existing `Replace` range. Every surface event
    /// except `Shadow::Replace` calls this — for `Shadow::Supersede` the checked key is its
    /// `target`. `Replace` never calls this — a widening `Replace` legitimately lands
    /// inside an earlier range (nested compaction).
    fn check_not_shadowed(&self, key: SurfaceKey) -> Result<(), AppendError> {
        if let Some(&(shadowed_by, _)) = self
            .shadow_ranges
            .iter()
            .find(|(_, range)| range.contains(&key))
        {
            return Err(AppendError::AppendIntoShadowedRange { key, shadowed_by });
        }
        Ok(())
    }

    /// Applies the index update decided by `validate`. Only ever called after every check
    /// has passed, and only ever mutates — never fails.
    fn apply(&mut self, effect: Effect, seq: Seq) {
        match effect {
            Effect::Occupy { key } => {
                if key == SurfaceKey::Preamble {
                    self.has_preamble = true;
                }
                self.occupied.insert(key, seq);
            }
            Effect::AssistantMessage { key, declared } => {
                self.occupied.insert(key, seq);
                for (call, step) in declared {
                    self.declared_calls.insert(call, step);
                }
            }
            Effect::OccupyAndAnswerCall { key, call } => {
                self.occupied.insert(key, seq);
                self.open_calls.remove(&call);
                self.declared_calls.remove(&call);
                self.answered_calls.insert(call);
            }
            Effect::Supersede { target } => {
                self.superseded.insert(target);
            }
            Effect::Replace { range } => {
                self.shadow_ranges.push((seq, range));
            }
            Effect::OpenCall { call, step, slot } => {
                self.open_calls.insert(call, (step, slot));
            }
            Effect::None => {}
        }
    }
}

/// Every `BlobHash` one event body references, in encounter order (duplicates possible; the
/// only caller that cares about dedup, [`EventLog::referenced_blobs`], collects into a
/// `BTreeSet` itself). `pub(crate)` rather than private: `storage::read_jsonl` calls this
/// per-line, checking each event's own references against the blob prologue AS IT GOES, so a
/// missing hash is caught as `JsonlError::MissingBlob` at the first line that needed it — not
/// discovered only after this whole function's own dedup pass would have hidden which line
/// first asked for it.
pub(crate) fn body_referenced_blobs(body: &EventBody) -> Vec<BlobHash> {
    let mut hashes = Vec::new();
    match body {
        EventBody::Surface(surface) => collect_surface_blobs(surface, &mut hashes),
        EventBody::Journal(journal) => {
            // The one `JournalEvent` variant `events` lets a `ContentBlock` ride in
            // (`server::dispatch::journal_has_image`'s own doc records why it is exactly
            // one) — a client-supplied `log/append` could otherwise plant an `Image` as a
            // durable steering record, referencing a blob no prologue would ever carry.
            if let JournalEvent::SteeringEnqueued { content, .. } = journal {
                collect_content_blobs(content, &mut hashes);
            }
        }
    }
    hashes
}

/// The `SurfaceEvent` half of [`body_referenced_blobs`]. Exhaustive match, no wildcard (Global
/// Constraint 2's `SurfaceEvent` half): every one of the five closed-surface variants is named,
/// so a sixth would be a compile error here exactly as everywhere else this rule is enforced.
/// `Preamble` carries no `ContentBlock` at all (spec §2.1's table), hence nothing to collect.
fn collect_surface_blobs(surface: &SurfaceEvent, hashes: &mut Vec<BlobHash>) {
    match surface {
        SurfaceEvent::Preamble(_) => {}
        SurfaceEvent::UserMessage(m) => collect_content_blobs(&m.content, hashes),
        SurfaceEvent::AssistantMessage(m) => collect_content_blobs(&m.content, hashes),
        SurfaceEvent::ToolResult(r) => match &r.outcome {
            ToolOutcome::Ok { content } => collect_content_blobs(content, hashes),
            ToolOutcome::Failed { .. } | ToolOutcome::Synthetic { .. } => {}
        },
        // Global Constraint 4 (Ruling B2) makes "no `Shadow` replacement carries an `Image`" a
        // CONVENTION, enforced by a named test (`no_shadow_replacement_carries_an_image`, Task
        // 11) rather than the type system — nothing here relies on that convention holding, so
        // BOTH arms are walked regardless, exactly as the task's own test 1 requires (Objection
        // O1 made structural: three surface bodies plus `Shadow` is four, not three).
        SurfaceEvent::Shadow(s) => match &s.replacement {
            ShadowReplacement::User { content } | ShadowReplacement::ToolResult { content } => {
                collect_content_blobs(content, hashes)
            }
        },
    }
}

/// The `ContentBlock` leaf both walks above bottom out at. Exhaustive match, no wildcard
/// (Global Constraint 2's `ContentBlock` half): a new content variant is a compile error here,
/// not a silently-uncollected blob reference.
fn collect_content_blobs(content: &[ContentBlock], hashes: &mut Vec<BlobHash>) {
    for block in content {
        match block {
            ContentBlock::Text { .. } | ContentBlock::Thinking { .. } => {}
            ContentBlock::Image { hash, .. } => hashes.push(hash.clone()),
        }
    }
}

/// Everything `EventLog::append`/`append_event` can reject an append for.
///
/// **Wire format, frozen at the current `SCHEMA_VERSION` / `PROTOCOL_VERSION` (docs/design.md
/// 4.5, no compatibility promises).** This rides the JSON-RPC `error.data` field verbatim
/// (docs/design/server-crate.md §5.6) so a client can match on a specific variant instead of
/// string-matching `Display`. Renaming a variant or field here is a protocol change, not a
/// refactor.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum AppendError {
    /// A second `Preamble` was appended; a log may have at most one.
    PreambleAlreadyPresent,
    /// Any surface event other than `Preamble` appended before the preamble exists.
    PreambleMissing,
    /// An `Append`-op surface event named a `SurfaceKey` some earlier event already holds.
    KeyOccupied {
        /// The key that was already taken.
        key: SurfaceKey,
        /// The `Seq` of the event currently holding it.
        held_by: Seq,
    },
    /// A `ToolResult` for a call with no `ToolCallDispatched` / `ToolCallSkipped`.
    UnknownCall {
        /// The call the result claims to answer.
        call: ToolCallId,
    },
    /// A second `ToolResult` for a call that already has one.
    DuplicateResult {
        /// The call that was already answered.
        call: ToolCallId,
    },
    /// A `ToolResult` landing at a different coordinate than its dispatch declared. Left
    /// unchecked this is a second route to an unanswerable call: a `Replace` legally
    /// covers the *claimed* step while the call was dispatched elsewhere, and the pending
    /// result then hits `AppendIntoShadowedRange` forever. `ReplaceAcrossOpenCall` only
    /// guards the dispatch step, so this check is what makes that guard total.
    ResultCoordinateMismatch {
        /// The call whose result disagreed with its dispatch.
        call: ToolCallId,
        /// The coordinate the dispatch declared.
        expected: SurfaceKey,
        /// The coordinate the result actually claimed.
        found: SurfaceKey,
    },
    /// An `AssistantMessage` where `calls[i].slot != i as u16`.
    SlotNotDense {
        /// The index into `calls` where density broke.
        index: usize,
        /// The slot found there instead of `index`.
        slot: u16,
    },
    /// A shadow naming a key or range with no events yet.
    ShadowTargetMissing {
        /// The key with nothing to shadow.
        key: SurfaceKey,
    },
    /// `Supersede { target: SurfaceKey::Preamble }`. `Replace` cannot express this (a
    /// `SurfaceRange` never contains `Preamble`), but `Supersede` takes any `SurfaceKey`.
    /// Rewriting the frozen system prompt breaks cache-prefix stability (docs/design.md 2.7).
    PreambleUnshadowable,
    /// A shadow naming a target that has already been superseded.
    AlreadySuperseded {
        /// The already-superseded key.
        key: SurfaceKey,
    },
    /// A `Replace` whose range is already fully covered by an existing shadow.
    RangeAlreadyShadowed {
        /// The range that adds nothing new.
        range: SurfaceRange,
    },
    /// A surface event other than `Shadow::Replace` whose key falls inside an existing
    /// `Replace` range (for `Shadow::Supersede` the checked key is its `target`). Its `Seq`
    /// is higher than the shadow's, so the projection does not hide it and it surfaces
    /// beside the summary — breaking the pairing guarantee (spec §6.1).
    AppendIntoShadowedRange {
        /// The key that landed inside a shadowed range.
        key: SurfaceKey,
        /// The `Seq` of the `Shadow` whose range contains it.
        shadowed_by: Seq,
    },
    /// A `Replace` whose range contains a declared-or-dispatched but unanswered call
    /// (compaction.md §3.3). The pending `ToolResult`'s key would land inside the range,
    /// so `AppendIntoShadowedRange` would reject it and the call would sit in
    /// `open_calls`/`declared_calls` forever.
    ReplaceAcrossOpenCall {
        /// The range that would cross the open call.
        range: SurfaceRange,
        /// The call that hasn't been answered yet.
        call: ToolCallId,
    },
    /// Superseding a `Lane::Results` node with a non-`ToolResult` replacement, or
    /// superseding a non-`Results` node with a `ToolResult` replacement.
    ReplacementRoleMismatch {
        /// The target whose replacement doesn't match its role.
        key: SurfaceKey,
    },
    /// `Event::seq` did not equal the log's `next_seq()` in `append_event`.
    SeqOutOfOrder {
        /// The `Seq` the log expected next.
        expected: Seq,
        /// The `Seq` the event actually carried.
        found: Seq,
    },
    /// `Event::session` did not match the log's session in `append_event`.
    WrongSession,
}

impl std::fmt::Display for AppendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AppendError::PreambleAlreadyPresent => {
                write!(f, "preamble already present: a log may have at most one")
            }
            AppendError::PreambleMissing => {
                write!(f, "surface event appended before the preamble exists")
            }
            AppendError::KeyOccupied { key, held_by } => {
                write!(f, "surface key {key:?} already occupied by {held_by:?}")
            }
            AppendError::UnknownCall { call } => {
                write!(
                    f,
                    "tool result for {call:?}, which was never dispatched or skipped"
                )
            }
            AppendError::DuplicateResult { call } => {
                write!(f, "{call:?} already has a tool result")
            }
            AppendError::ResultCoordinateMismatch {
                call,
                expected,
                found,
            } => {
                write!(
                    f,
                    "{call:?} result landed at {found:?}, but its dispatch declared {expected:?}"
                )
            }
            AppendError::SlotNotDense { index, slot } => {
                write!(
                    f,
                    "assistant message call {index} has non-dense slot {slot}"
                )
            }
            AppendError::ShadowTargetMissing { key } => {
                write!(f, "shadow names {key:?}, which has no events yet")
            }
            AppendError::PreambleUnshadowable => {
                write!(
                    f,
                    "the preamble cannot be superseded: the cache prefix is frozen"
                )
            }
            AppendError::AlreadySuperseded { key } => {
                write!(f, "{key:?} has already been superseded")
            }
            AppendError::RangeAlreadyShadowed { range } => {
                write!(
                    f,
                    "{range:?} is already fully covered by an existing shadow"
                )
            }
            AppendError::AppendIntoShadowedRange { key, shadowed_by } => {
                write!(
                    f,
                    "{key:?} falls inside the range shadowed by {shadowed_by:?}"
                )
            }
            AppendError::ReplaceAcrossOpenCall { range, call } => {
                write!(
                    f,
                    "{range:?} would cross open call {call:?}, which has no result yet"
                )
            }
            AppendError::ReplacementRoleMismatch { key } => {
                write!(f, "replacement role does not match the lane of {key:?}")
            }
            AppendError::SeqOutOfOrder { expected, found } => {
                write!(f, "expected seq {expected:?}, found {found:?}")
            }
            AppendError::WrongSession => write!(f, "event belongs to a different session"),
        }
    }
}

impl std::error::Error for AppendError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::{ContentBlock, SystemPrompt};
    use crate::ids::{SteerItemId, StepId};
    use crate::journal::{DrainMode, SteerChannel};
    use crate::surface::{
        AssistantMessage, Preamble, Shadow, ShadowCause, StopReason, SyntheticReason, ToolCallRef,
        ToolOutcome, ToolResult, UserMessage, UserOrigin,
    };

    fn preamble_body() -> EventBody {
        EventBody::Surface(SurfaceEvent::Preamble(Preamble {
            system_prompt: SystemPrompt("you are a helpful agent".to_string()),
            tools: vec![],
        }))
    }

    fn log_with_preamble() -> EventLog {
        let mut log = EventLog::new(SessionId::new("s1"));
        log.append(Timestamp(0), preamble_body()).unwrap();
        log
    }

    fn journal_step_started(turn: u32, step: u32) -> EventBody {
        EventBody::Journal(JournalEvent::StepStarted {
            step: StepId::new(turn, step),
        })
    }

    fn user_message_body(turn: u32, step: u32, slot: u16) -> EventBody {
        EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
            step: StepId::new(turn, step),
            slot,
            origin: UserOrigin::Human,
            content: vec![ContentBlock::text("hi")],
        }))
    }

    fn assistant_message_body(turn: u32, step: u32, calls: Vec<ToolCallRef>) -> EventBody {
        let stop_reason = if calls.is_empty() {
            StopReason::EndTurn
        } else {
            StopReason::ToolUse
        };
        EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
            step: StepId::new(turn, step),
            content: vec![ContentBlock::text("ok")],
            calls,
            stop_reason,
            source_deltas: vec![],
        }))
    }

    fn tool_call_ref(id: &str, slot: u16) -> ToolCallRef {
        ToolCallRef {
            id: ToolCallId::new(id),
            slot,
            name: "read".to_string(),
            args: serde_json::json!({}),
        }
    }

    fn tool_result_body(call: &str, turn: u32, step: u32, slot: u16) -> EventBody {
        EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
            call: ToolCallId::new(call),
            step: StepId::new(turn, step),
            slot,
            outcome: ToolOutcome::Ok { content: vec![] },
        }))
    }

    fn synthetic_tool_result_body(call: &str, turn: u32, step: u32, slot: u16) -> EventBody {
        EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
            call: ToolCallId::new(call),
            step: StepId::new(turn, step),
            slot,
            outcome: ToolOutcome::Synthetic {
                reason: SyntheticReason::SteeredAway,
                message: "skipped".to_string(),
            },
        }))
    }

    fn tool_call_dispatched_body(call: &str, turn: u32, step: u32, slot: u16) -> EventBody {
        EventBody::Journal(JournalEvent::ToolCallDispatched {
            call: ToolCallId::new(call),
            step: StepId::new(turn, step),
            slot,
            name: "read".to_string(),
            args: serde_json::json!({}),
        })
    }

    fn tool_call_skipped_body(call: &str, turn: u32, step: u32, slot: u16) -> EventBody {
        EventBody::Journal(JournalEvent::ToolCallSkipped {
            call: ToolCallId::new(call),
            step: StepId::new(turn, step),
            slot,
            reason: SyntheticReason::SteeredAway,
        })
    }

    /// `_call` is vestigial: `ShadowReplacement::ToolResult` no longer carries a call id
    /// (C1) — which call a supersede answers is inherited from the target it resolves, not
    /// named by the replacement. Call sites keep passing a label anyway, purely so the test
    /// reads "replacement standing in for call X"; a mismatched-call supersede is therefore
    /// unrepresentable now, not merely rejected, and there is no runtime check left to test
    /// for it (see the comment on `supersede_of_a_results_slot_needs_a_tool_result_replacement`
    /// below).
    fn tool_result_replacement(_call: &str) -> ShadowReplacement {
        ShadowReplacement::ToolResult {
            content: vec![ContentBlock::text("evicted")],
        }
    }

    fn user_replacement() -> ShadowReplacement {
        ShadowReplacement::User {
            content: vec![ContentBlock::text("summary")],
        }
    }

    fn shadow_supersede_body(target: SurfaceKey, replacement: ShadowReplacement) -> EventBody {
        EventBody::Surface(SurfaceEvent::Shadow(Shadow {
            op: ShadowOp::Supersede { target },
            replacement,
            cause: ShadowCause::Pruning { nodes_pruned: 1 },
        }))
    }

    fn shadow_replace_body(range: SurfaceRange, replacement: ShadowReplacement) -> EventBody {
        EventBody::Surface(SurfaceEvent::Shadow(Shadow {
            op: ShadowOp::Replace { range },
            replacement,
            cause: ShadowCause::Pruning { nodes_pruned: 1 },
        }))
    }

    fn image_block(hash: &BlobHash) -> ContentBlock {
        ContentBlock::Image {
            hash: hash.clone(),
            mime: "image/png".to_string(),
            width: 1,
            height: 1,
        }
    }

    /// Task 17, test 1 (Objection O1 made structural): `referenced_blobs` must walk every one
    /// of the four `ContentBlock`-bearing surface bodies — `UserMessage`, `AssistantMessage`, a
    /// successful `ToolResult`, and BOTH arms of a `Shadow`'s `ShadowReplacement` (not just
    /// one, which is exactly the bug gui.md §7.2's first draft would have shipped: it counted
    /// three bodies and missed that `Shadow` is a fourth) — plus the one journal exception,
    /// `JournalEvent::SteeringEnqueued`. Six distinct hashes go in, all six come back out,
    /// nothing else does.
    #[test]
    fn referenced_blobs_walks_every_surface_body_and_the_journal() {
        let mut log = log_with_preamble();

        let user_hash = BlobHash::new("user-hash");
        let assistant_hash = BlobHash::new("assistant-hash");
        let tool_result_hash = BlobHash::new("tool-result-hash");
        let supersede_hash = BlobHash::new("supersede-hash");
        let replace_hash = BlobHash::new("replace-hash");
        let steering_hash = BlobHash::new("steering-hash");

        // UserMessage.content
        log.append(
            Timestamp(1),
            EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step: StepId::new(0, 0),
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![image_block(&user_hash)],
            })),
        )
        .unwrap();

        // AssistantMessage.content, dispatching the call whose ToolResult carries the next
        // image.
        log.append(
            Timestamp(2),
            EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                step: StepId::new(0, 0),
                content: vec![image_block(&assistant_hash)],
                calls: vec![tool_call_ref("t1", 0)],
                stop_reason: StopReason::ToolUse,
                source_deltas: vec![],
            })),
        )
        .unwrap();
        log.append(Timestamp(3), tool_call_dispatched_body("t1", 0, 0, 0))
            .unwrap();

        // ToolResult via ToolOutcome::Ok.
        log.append(
            Timestamp(4),
            EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
                call: ToolCallId::new("t1"),
                step: StepId::new(0, 0),
                slot: 0,
                outcome: ToolOutcome::Ok {
                    content: vec![image_block(&tool_result_hash)],
                },
            })),
        )
        .unwrap();

        // Shadow::Supersede, the `ShadowReplacement::ToolResult` arm — supersedes the
        // `ToolResult` above (a `Lane::Results` target requires this arm, per
        // `ReplacementRoleMismatch`).
        let results_target = SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0);
        log.append(
            Timestamp(5),
            shadow_supersede_body(
                results_target,
                ShadowReplacement::ToolResult {
                    content: vec![image_block(&supersede_hash)],
                },
            ),
        )
        .unwrap();

        // Shadow::Replace, the `ShadowReplacement::User` arm — replaces a run of plain
        // user-message steps (`Replace` always requires `User`, per `ReplacementRoleMismatch`).
        for step in 1..5u32 {
            log.append(Timestamp(10 + step as u64), user_message_body(0, step, 0))
                .unwrap();
        }
        let range = SurfaceRange::new(StepId::new(0, 1), StepId::new(0, 4)).unwrap();
        log.append(
            Timestamp(20),
            shadow_replace_body(
                range,
                ShadowReplacement::User {
                    content: vec![image_block(&replace_hash)],
                },
            ),
        )
        .unwrap();

        // JournalEvent::SteeringEnqueued — the one journal event `events` lets a
        // `ContentBlock` ride in.
        log.append(
            Timestamp(21),
            EventBody::Journal(JournalEvent::SteeringEnqueued {
                item: SteerItemId::new("i1"),
                channel: SteerChannel::Steer,
                drain: DrainMode::OneAtATime,
                content: vec![image_block(&steering_hash)],
            }),
        )
        .unwrap();

        let expected: BTreeSet<BlobHash> = [
            user_hash,
            assistant_hash,
            tool_result_hash,
            supersede_hash,
            replace_hash,
            steering_hash,
        ]
        .into_iter()
        .collect();
        assert_eq!(log.referenced_blobs(), expected);
    }

    #[test]
    fn append_mints_contiguous_seqs() {
        let mut log = EventLog::new(SessionId::new("s1"));
        let s0 = log
            .append(Timestamp(0), journal_step_started(0, 0))
            .unwrap();
        let s1 = log
            .append(Timestamp(1), journal_step_started(0, 1))
            .unwrap();
        let s2 = log
            .append(Timestamp(2), journal_step_started(0, 2))
            .unwrap();
        assert_eq!(s0, Seq(0));
        assert_eq!(s1, Seq(1));
        assert_eq!(s2, Seq(2));
        assert_eq!(log.next_seq(), Seq(3));
    }

    #[test]
    fn second_preamble_is_rejected() {
        let mut log = log_with_preamble();
        let len_before = log.len();
        let err = log.append(Timestamp(1), preamble_body()).unwrap_err();
        assert_eq!(err, AppendError::PreambleAlreadyPresent);
        assert_eq!(log.len(), len_before);
    }

    #[test]
    fn surface_event_before_preamble_is_rejected() {
        let mut log = EventLog::new(SessionId::new("s1"));
        let err = log
            .append(Timestamp(0), user_message_body(0, 0, 0))
            .unwrap_err();
        assert_eq!(err, AppendError::PreambleMissing);

        let mut journal_only_log = EventLog::new(SessionId::new("s1"));
        let seq = journal_only_log
            .append(Timestamp(0), journal_step_started(0, 0))
            .unwrap();
        assert_eq!(seq, Seq(0));
    }

    #[test]
    fn duplicate_surface_key_is_rejected() {
        let mut log = log_with_preamble();
        let first = log
            .append(Timestamp(1), user_message_body(0, 0, 0))
            .unwrap();
        let err = log
            .append(Timestamp(2), user_message_body(0, 0, 0))
            .unwrap_err();
        assert_eq!(
            err,
            AppendError::KeyOccupied {
                key: SurfaceKey::node(StepId::new(0, 0), Lane::Prelude, 0),
                held_by: first,
            }
        );
    }

    #[test]
    fn result_without_dispatch_is_rejected() {
        let mut log = log_with_preamble();
        let err = log
            .append(Timestamp(1), tool_result_body("t1", 0, 0, 0))
            .unwrap_err();
        assert_eq!(
            err,
            AppendError::UnknownCall {
                call: ToolCallId::new("t1")
            }
        );
    }

    #[test]
    fn duplicate_result_is_rejected() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), tool_call_dispatched_body("t1", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(2), tool_result_body("t1", 0, 0, 0))
            .unwrap();
        let err = log
            .append(Timestamp(3), tool_result_body("t1", 0, 0, 0))
            .unwrap_err();
        assert_eq!(
            err,
            AppendError::DuplicateResult {
                call: ToolCallId::new("t1")
            }
        );
    }

    #[test]
    fn result_at_the_wrong_coordinate_is_rejected() {
        // I1 / check 4c. TDD note: against pre-fix code (no coordinate check between the
        // `UnknownCall`/`DuplicateResult` checks and the occupancy checks), every `append`
        // below that this test expects to fail would instead have SUCCEEDED — this test
        // was run red against that code before `ResultCoordinateMismatch` was added.
        let mut log = log_with_preamble();
        log.append(Timestamp(1), tool_call_dispatched_body("t1", 0, 0, 0))
            .unwrap();

        // Wrong step: dispatched at (0,0)/Results/0, result claims step (0,1).
        let err = log
            .append(Timestamp(2), tool_result_body("t1", 0, 1, 0))
            .unwrap_err();
        assert_eq!(
            err,
            AppendError::ResultCoordinateMismatch {
                call: ToolCallId::new("t1"),
                expected: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0),
                found: SurfaceKey::node(StepId::new(0, 1), Lane::Results, 0),
            }
        );

        // Right step, wrong slot.
        let err = log
            .append(Timestamp(3), tool_result_body("t1", 0, 0, 3))
            .unwrap_err();
        assert_eq!(
            err,
            AppendError::ResultCoordinateMismatch {
                call: ToolCallId::new("t1"),
                expected: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0),
                found: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 3),
            }
        );

        // The state proof, which is the point of the check: a legal `Replace` elsewhere in
        // the log does not change the picture. A result mis-claiming a coordinate INSIDE
        // that shadowed range is still rejected as a coordinate mismatch (not stranded
        // behind `AppendIntoShadowedRange`), and the correctly-coordinated result for `t1`
        // still succeeds afterward — the call was never stranded.
        for step in 5..10u32 {
            log.append(Timestamp(step as u64 + 10), user_message_body(0, step, 0))
                .unwrap();
        }
        let range = SurfaceRange::new(StepId::new(0, 5), StepId::new(0, 9)).unwrap();
        log.append(
            Timestamp(20),
            shadow_replace_body(range, user_replacement()),
        )
        .unwrap();

        let err = log
            .append(Timestamp(21), tool_result_body("t1", 0, 7, 0))
            .unwrap_err();
        assert_eq!(
            err,
            AppendError::ResultCoordinateMismatch {
                call: ToolCallId::new("t1"),
                expected: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0),
                found: SurfaceKey::node(StepId::new(0, 7), Lane::Results, 0),
            }
        );

        log.append(Timestamp(22), tool_result_body("t1", 0, 0, 0))
            .unwrap();
    }

    #[test]
    fn skipped_call_may_be_answered() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), tool_call_skipped_body("t1", 0, 0, 0))
            .unwrap();
        let seq = log
            .append(Timestamp(2), synthetic_tool_result_body("t1", 0, 0, 0))
            .unwrap();
        assert_eq!(seq, Seq(2));
    }

    #[test]
    fn non_dense_slots_are_rejected() {
        let mut log = log_with_preamble();
        let body = assistant_message_body(0, 0, vec![tool_call_ref("t1", 1)]);
        let err = log.append(Timestamp(1), body).unwrap_err();
        assert_eq!(err, AppendError::SlotNotDense { index: 0, slot: 1 });
    }

    #[test]
    fn supersede_requires_an_existing_target() {
        let mut log = log_with_preamble();
        let target = SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0);
        let err = log
            .append(
                Timestamp(1),
                shadow_supersede_body(target, tool_result_replacement("t1")),
            )
            .unwrap_err();
        assert_eq!(err, AppendError::ShadowTargetMissing { key: target });
    }

    #[test]
    fn double_supersede_is_rejected() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), tool_call_dispatched_body("t1", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(2), tool_result_body("t1", 0, 0, 0))
            .unwrap();
        let target = SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0);
        log.append(
            Timestamp(3),
            shadow_supersede_body(target, tool_result_replacement("t1")),
        )
        .unwrap();
        let err = log
            .append(
                Timestamp(4),
                shadow_supersede_body(target, tool_result_replacement("t1")),
            )
            .unwrap_err();
        assert_eq!(err, AppendError::AlreadySuperseded { key: target });
    }

    #[test]
    fn supersede_of_a_results_slot_needs_a_tool_result_replacement() {
        // A mismatched-call supersede — a `ShadowReplacement::ToolResult` naming a call
        // other than the target's — used to be a runtime check (`ReplacementRoleMismatch`
        // covered only the role, not the identity). After C1, `ShadowReplacement::ToolResult`
        // carries no call id at all, so a replacement can no longer *name* a call to mismatch
        // against — the defect is unrepresentable in the type, not merely rejected at append
        // time. There is no test to write here: the compiler is the check.
        let mut log = log_with_preamble();
        log.append(Timestamp(1), tool_call_dispatched_body("t1", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(2), tool_result_body("t1", 0, 0, 0))
            .unwrap();
        let target = SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0);
        let err = log
            .append(
                Timestamp(3),
                shadow_supersede_body(target, user_replacement()),
            )
            .unwrap_err();
        assert_eq!(err, AppendError::ReplacementRoleMismatch { key: target });
    }

    #[test]
    fn supersede_of_the_preamble_is_rejected() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), tool_call_dispatched_body("t1", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(2), tool_result_body("t1", 0, 0, 0))
            .unwrap();
        let len_before = log.len();
        let next_seq_before = log.next_seq();

        let err = log
            .append(
                Timestamp(3),
                shadow_supersede_body(SurfaceKey::Preamble, user_replacement()),
            )
            .unwrap_err();
        assert_eq!(err, AppendError::PreambleUnshadowable);
        assert_eq!(log.len(), len_before);
        assert_eq!(log.next_seq(), next_seq_before);

        // Positive control: the same supersede against a real node still succeeds.
        let target = SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0);
        log.append(
            Timestamp(4),
            shadow_supersede_body(target, tool_result_replacement("t1")),
        )
        .unwrap();
    }

    #[test]
    fn supersede_of_a_non_results_node_rejects_a_tool_result_replacement() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), user_message_body(0, 0, 0))
            .unwrap();
        let target = SurfaceKey::node(StepId::new(0, 0), Lane::Prelude, 0);
        let err = log
            .append(
                Timestamp(2),
                shadow_supersede_body(target, tool_result_replacement("t1")),
            )
            .unwrap_err();
        assert_eq!(err, AppendError::ReplacementRoleMismatch { key: target });
    }

    #[test]
    fn replace_requires_at_least_one_target_in_range() {
        let mut log = log_with_preamble();
        let range = SurfaceRange::new(StepId::new(5, 0), StepId::new(5, 3)).unwrap();
        let err = log
            .append(Timestamp(1), shadow_replace_body(range, user_replacement()))
            .unwrap_err();
        assert_eq!(
            err,
            AppendError::ShadowTargetMissing {
                key: SurfaceKey::Node {
                    step: StepId::new(5, 0),
                    lane: Lane::Prelude,
                    slot: 0,
                },
            }
        );
    }

    #[test]
    fn replace_of_an_already_covered_range_is_rejected() {
        let mut log = log_with_preamble();
        // One occupied key per step in 0..=3, so every range checked below has something
        // to shadow.
        for step in 0..4u32 {
            log.append(Timestamp(step as u64 + 1), user_message_body(0, step, 0))
                .unwrap();
        }

        let range1 = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 3)).unwrap();
        log.append(
            Timestamp(2),
            shadow_replace_body(range1, user_replacement()),
        )
        .unwrap();

        let range2 = SurfaceRange::new(StepId::new(0, 1), StepId::new(0, 2)).unwrap();
        let err = log
            .append(
                Timestamp(3),
                shadow_replace_body(range2, user_replacement()),
            )
            .unwrap_err();
        assert_eq!(err, AppendError::RangeAlreadyShadowed { range: range2 });

        // Widening/nesting outward is legal: this range is not covered by the earlier one.
        let range3 = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 9)).unwrap();
        log.append(
            Timestamp(4),
            shadow_replace_body(range3, user_replacement()),
        )
        .unwrap();
    }

    #[test]
    fn append_into_a_shadowed_range_is_rejected() {
        // Plan amendment 0885daa, Task 4 test 12b. A non-`Shadow` event whose key falls
        // inside an already-shadowed range must be rejected: its `Seq` is higher than the
        // shadow's, so `project`'s "higher seq wins" rule would surface it beside the
        // summary — a visible tool result whose call was compacted away.
        let mut log = log_with_preamble();
        for step in 0..4u32 {
            log.append(Timestamp(step as u64 + 1), user_message_body(0, step, 0))
                .unwrap();
        }
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 3)).unwrap();
        let shadow_seq = log
            .append(
                Timestamp(10),
                shadow_replace_body(range, user_replacement()),
            )
            .unwrap();

        let err = log
            .append(Timestamp(11), user_message_body(0, 2, 1))
            .unwrap_err();
        assert_eq!(
            err,
            AppendError::AppendIntoShadowedRange {
                key: SurfaceKey::node(StepId::new(0, 2), Lane::Prelude, 1),
                shadowed_by: shadow_seq,
            }
        );

        // Positive control (i): a `UserMessage` outside the range still succeeds.
        log.append(Timestamp(12), user_message_body(0, 4, 0))
            .unwrap();

        // Positive control (ii): a widening `Shadow::Replace` legitimately lands inside the
        // earlier range. This is the regression guard for nested compaction.
        let wider_range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 9)).unwrap();
        log.append(
            Timestamp(13),
            shadow_replace_body(wider_range, user_replacement()),
        )
        .unwrap();

        // Positive control (iii): a `Shadow::Supersede` of a surviving node outside the
        // range still succeeds. Step 10 is outside both the original range (0,0)..=(0,3)
        // and the widened one from control (ii), (0,0)..=(0,9).
        log.append(Timestamp(14), tool_call_dispatched_body("t1", 0, 10, 0))
            .unwrap();
        log.append(Timestamp(15), tool_result_body("t1", 0, 10, 0))
            .unwrap();
        let outside_target = SurfaceKey::node(StepId::new(0, 10), Lane::Results, 0);
        log.append(
            Timestamp(16),
            shadow_supersede_body(outside_target, tool_result_replacement("t1")),
        )
        .unwrap();
    }

    #[test]
    fn supersede_into_a_shadowed_range_is_rejected() {
        // Plan amendment 661a19c, Task 4 check 7b: the shadowed-range exemption is
        // `Replace`-only, not `Shadow`-wide. A `Supersede` whose `target` falls inside an
        // already-`Replace`d range must be rejected for the same reason a direct append is:
        // its `Seq` is higher than the `Replace`'s, so `covered_by_higher` cannot hide the
        // preview node and it surfaces orphaned beside the summary.
        let mut log = log_with_preamble();
        for step in 0..4u32 {
            log.append(Timestamp(step as u64 + 1), user_message_body(0, step, 0))
                .unwrap();
        }
        log.append(Timestamp(5), tool_call_dispatched_body("t1", 0, 2, 1))
            .unwrap();
        log.append(Timestamp(6), tool_result_body("t1", 0, 2, 1))
            .unwrap();

        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 3)).unwrap();
        let replace_seq = log
            .append(
                Timestamp(10),
                shadow_replace_body(range, user_replacement()),
            )
            .unwrap();

        let target = SurfaceKey::node(StepId::new(0, 2), Lane::Results, 1);
        let err = log
            .append(
                Timestamp(11),
                shadow_supersede_body(target, tool_result_replacement("t1")),
            )
            .unwrap_err();
        assert_eq!(
            err,
            AppendError::AppendIntoShadowedRange {
                key: target,
                shadowed_by: replace_seq,
            }
        );

        // Positive control: a `Supersede` of a node OUTSIDE the range still succeeds.
        log.append(Timestamp(12), tool_call_dispatched_body("t2", 0, 10, 0))
            .unwrap();
        log.append(Timestamp(13), tool_result_body("t2", 0, 10, 0))
            .unwrap();
        let outside_target = SurfaceKey::node(StepId::new(0, 10), Lane::Results, 0);
        log.append(
            Timestamp(14),
            shadow_supersede_body(outside_target, tool_result_replacement("t2")),
        )
        .unwrap();
    }

    #[test]
    fn replace_with_a_tool_result_replacement_is_rejected() {
        // Plan amendment df01b66, Task 4 check 6a: a `Replace` requires a `User`
        // replacement. A `ToolResult` replacement here would place a tool-result node at
        // the range head with no preceding tool call — a pairing violation.
        let mut log = log_with_preamble();
        log.append(Timestamp(1), user_message_body(0, 0, 0))
            .unwrap();
        log.append(Timestamp(2), user_message_body(0, 1, 0))
            .unwrap();
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 1)).unwrap();
        let key = SurfaceKey::node(StepId::new(0, 0), Lane::Prelude, 0);

        let err = log
            .append(
                Timestamp(3),
                shadow_replace_body(range, tool_result_replacement("t1")),
            )
            .unwrap_err();
        assert_eq!(err, AppendError::ReplacementRoleMismatch { key });

        // Positive control: the identical `Replace` with a `User` replacement succeeds.
        log.append(Timestamp(4), shadow_replace_body(range, user_replacement()))
            .unwrap();
    }

    #[test]
    fn replace_across_an_open_call_is_rejected() {
        // Plan amendment df01b66, Task 4 check 6c: the state-hole guard. A `Replace`
        // whose range crosses a dispatched-but-unanswered call must be rejected, or the
        // call's pending `ToolResult` would land inside the shadowed range and
        // `AppendIntoShadowedRange` would strand it in `open_calls` forever.
        let mut log = log_with_preamble();
        log.append(Timestamp(1), user_message_body(0, 0, 0))
            .unwrap();
        log.append(Timestamp(2), tool_call_dispatched_body("t1", 0, 1, 0))
            .unwrap();

        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 1)).unwrap();
        let err = log
            .append(Timestamp(3), shadow_replace_body(range, user_replacement()))
            .unwrap_err();
        assert_eq!(
            err,
            AppendError::ReplaceAcrossOpenCall {
                range,
                call: ToolCallId::new("t1"),
            }
        );

        // Positive control (ii): a `Replace` that does not cover the open call's step
        // succeeds while the call is still open.
        let narrower_range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 0)).unwrap();
        log.append(
            Timestamp(4),
            shadow_replace_body(narrower_range, user_replacement()),
        )
        .unwrap();

        // The state assertion that gives the test its point: after the rejection above,
        // the pending `ToolResult` still succeeds — the call was never stranded.
        log.append(Timestamp(5), tool_result_body("t1", 0, 1, 0))
            .unwrap();

        // Positive control (i): answering the call first, then the same wide `Replace`,
        // succeeds.
        log.append(Timestamp(6), shadow_replace_body(range, user_replacement()))
            .unwrap();
    }

    /// Task 1, test 1 (compaction.md §3.3, the §4.2a hole this task closes). **Pre-change
    /// behaviour, captured rather than left as a skipped test:** against the code before
    /// this task, this exact sequence — an `AssistantMessage` declaring two calls, one
    /// dispatched and answered, the other never dispatched at all — let the `Replace`
    /// below SUCCEED. `open_calls` only ever held dispatched/skipped calls, so a call the
    /// model declared but the harness never dispatched was invisible to check 6c, and the
    /// eventual (synthetic or real) `ToolResult` for it would have landed inside the
    /// now-shadowed range and hit `AppendIntoShadowedRange` forever — "data loss dressed
    /// as caution". This test pins the fixed behaviour: the `Replace` is rejected, naming
    /// the undispatched call.
    #[test]
    fn replace_across_a_declared_but_undispatched_call_is_rejected() {
        let mut log = log_with_preamble();
        log.append(
            Timestamp(1),
            assistant_message_body(
                0,
                0,
                vec![
                    tool_call_ref("dispatched", 0),
                    tool_call_ref("undispatched", 1),
                ],
            ),
        )
        .unwrap();
        log.append(
            Timestamp(2),
            tool_call_dispatched_body("dispatched", 0, 0, 0),
        )
        .unwrap();
        log.append(Timestamp(3), tool_result_body("dispatched", 0, 0, 0))
            .unwrap();

        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 0)).unwrap();
        let err = log
            .append(Timestamp(4), shadow_replace_body(range, user_replacement()))
            .unwrap_err();
        assert_eq!(
            err,
            AppendError::ReplaceAcrossOpenCall {
                range,
                call: ToolCallId::new("undispatched"),
            }
        );
    }

    /// Task 1, test 2: once every declared call is answered — dispatched and given a
    /// `ToolResult` — the same `Replace` is accepted.
    #[test]
    fn replace_is_accepted_once_every_declared_call_is_answered() {
        let mut log = log_with_preamble();
        log.append(
            Timestamp(1),
            assistant_message_body(0, 0, vec![tool_call_ref("a", 0), tool_call_ref("b", 1)]),
        )
        .unwrap();
        log.append(Timestamp(2), tool_call_dispatched_body("a", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(3), tool_call_dispatched_body("b", 0, 0, 1))
            .unwrap();
        log.append(Timestamp(4), tool_result_body("a", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(5), tool_result_body("b", 0, 0, 1))
            .unwrap();

        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 0)).unwrap();
        log.append(Timestamp(6), shadow_replace_body(range, user_replacement()))
            .unwrap();
    }

    /// Task 1, test 3: a `ToolCallSkipped` call sits in BOTH `open_calls`
    /// (`Effect::OpenCall`, same as a dispatched call) and `declared_calls` (from the
    /// `AssistantMessage`) until it is answered. This asserts the two indexes agree
    /// rather than double-counting: one rejection while open (naming the one call, not a
    /// duplicate or a stuck flag), and full acceptance once its synthetic result lands
    /// and drains both indexes via the same `Effect::OccupyAndAnswerCall` arm `open_calls`
    /// already used.
    #[test]
    fn declared_and_open_indexes_do_not_double_count_a_skipped_call() {
        let mut log = log_with_preamble();
        log.append(
            Timestamp(1),
            assistant_message_body(0, 0, vec![tool_call_ref("t1", 0)]),
        )
        .unwrap();
        log.append(Timestamp(2), tool_call_skipped_body("t1", 0, 0, 0))
            .unwrap();

        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 0)).unwrap();
        let err = log
            .append(Timestamp(3), shadow_replace_body(range, user_replacement()))
            .unwrap_err();
        assert_eq!(
            err,
            AppendError::ReplaceAcrossOpenCall {
                range,
                call: ToolCallId::new("t1"),
            }
        );

        log.append(Timestamp(4), synthetic_tool_result_body("t1", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(5), shadow_replace_body(range, user_replacement()))
            .unwrap();
    }

    /// Task 1, test 4: the guard must not become "no `AssistantMessage` in range" — a
    /// `Replace` over a step whose `AssistantMessage` declared zero calls is accepted.
    #[test]
    fn replace_over_a_step_with_zero_declared_calls_is_accepted() {
        let mut log = log_with_preamble();
        log.append(Timestamp(1), assistant_message_body(0, 0, vec![]))
            .unwrap();
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 0)).unwrap();
        log.append(Timestamp(2), shadow_replace_body(range, user_replacement()))
            .unwrap();
    }

    /// Task 1, test 5 (determinism, Global Constraint 3): with two undispatched calls in
    /// range, the reported `call` is the `BTreeMap`/`BTreeSet`-least one by
    /// `ToolCallId`'s `Ord` (lexicographic over the wrapped `String`) — "aaa" sorts before
    /// "zzz" regardless of declaration order.
    #[test]
    fn replace_across_two_undispatched_calls_reports_the_least_call_by_name() {
        let mut log = log_with_preamble();
        log.append(
            Timestamp(1),
            assistant_message_body(0, 0, vec![tool_call_ref("zzz", 0), tool_call_ref("aaa", 1)]),
        )
        .unwrap();
        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 0)).unwrap();
        let err = log
            .append(Timestamp(2), shadow_replace_body(range, user_replacement()))
            .unwrap_err();
        assert_eq!(
            err,
            AppendError::ReplaceAcrossOpenCall {
                range,
                call: ToolCallId::new("aaa"),
            }
        );
    }

    #[test]
    fn errors_leave_the_log_untouched() {
        let mut log = log_with_preamble();
        let before_len = log.len();
        let before_next_seq = log.next_seq();
        let before_events = log.events().to_vec();

        let _ = log.append(Timestamp(1), preamble_body());
        assert_eq!(log.len(), before_len);
        assert_eq!(log.next_seq(), before_next_seq);
        assert_eq!(log.events(), before_events.as_slice());

        let _ = log.append(Timestamp(1), tool_result_body("missing", 0, 0, 0));
        assert_eq!(log.len(), before_len);
        assert_eq!(log.next_seq(), before_next_seq);
        assert_eq!(log.events(), before_events.as_slice());

        let target = SurfaceKey::node(StepId::new(9, 9), Lane::Results, 0);
        let _ = log.append(
            Timestamp(1),
            shadow_supersede_body(target, tool_result_replacement("t1")),
        );
        assert_eq!(log.len(), before_len);
        assert_eq!(log.next_seq(), before_next_seq);
        assert_eq!(log.events(), before_events.as_slice());
    }

    #[test]
    fn append_event_requires_contiguity() {
        let log = log_with_preamble();
        let session = log.session().clone();
        let next = log.next_seq();

        let mut wrong_seq_log = log.clone();
        let bad_seq_event = Event {
            seq: next.next(),
            session: session.clone(),
            at: Timestamp(5),
            body: journal_step_started(0, 1),
        };
        let err = wrong_seq_log.append_event(bad_seq_event).unwrap_err();
        assert_eq!(
            err,
            AppendError::SeqOutOfOrder {
                expected: next,
                found: next.next(),
            }
        );

        let mut wrong_session_log = log.clone();
        let wrong_session_event = Event {
            seq: next,
            session: SessionId::new("other-session"),
            at: Timestamp(5),
            body: journal_step_started(0, 1),
        };
        let err = wrong_session_log
            .append_event(wrong_session_event)
            .unwrap_err();
        assert_eq!(err, AppendError::WrongSession);
    }

    #[test]
    fn round_trip_through_append_event() {
        let mut log = log_with_preamble();

        log.append(Timestamp(1), journal_step_started(0, 0))
            .unwrap();
        log.append(Timestamp(2), user_message_body(0, 0, 0))
            .unwrap();
        log.append(
            Timestamp(3),
            assistant_message_body(0, 0, vec![tool_call_ref("t1", 0), tool_call_ref("t2", 1)]),
        )
        .unwrap();
        log.append(Timestamp(4), tool_call_dispatched_body("t1", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(5), tool_call_skipped_body("t2", 0, 0, 1))
            .unwrap();
        log.append(Timestamp(6), tool_result_body("t1", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(7), synthetic_tool_result_body("t2", 0, 0, 1))
            .unwrap();
        log.append(Timestamp(8), journal_step_started(0, 1))
            .unwrap();
        log.append(Timestamp(9), user_message_body(0, 1, 0))
            .unwrap();
        log.append(Timestamp(10), assistant_message_body(0, 1, vec![]))
            .unwrap();
        let target = SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0);
        log.append(
            Timestamp(11),
            shadow_supersede_body(target, tool_result_replacement("t1")),
        )
        .unwrap();
        let range = SurfaceRange::new(StepId::new(0, 1), StepId::new(0, 1)).unwrap();
        log.append(
            Timestamp(12),
            shadow_replace_body(range, user_replacement()),
        )
        .unwrap();
        log.append(Timestamp(13), journal_step_started(0, 2))
            .unwrap();
        log.append(Timestamp(14), user_message_body(0, 2, 0))
            .unwrap();
        log.append(Timestamp(15), assistant_message_body(0, 2, vec![]))
            .unwrap();
        log.append(Timestamp(16), journal_step_started(0, 3))
            .unwrap();
        log.append(Timestamp(17), user_message_body(0, 3, 0))
            .unwrap();
        log.append(Timestamp(18), assistant_message_body(0, 3, vec![]))
            .unwrap();
        log.append(Timestamp(19), journal_step_started(0, 4))
            .unwrap();

        assert_eq!(log.len(), 20);

        let json = serde_json::to_string(log.events()).unwrap();
        let decoded: Vec<Event> = serde_json::from_str(&json).unwrap();

        let mut replay = EventLog::new(log.session().clone());
        for event in decoded {
            replay.append_event(event).unwrap();
        }

        assert_eq!(replay.events(), log.events());
    }

    #[test]
    fn get_returns_the_event_at_that_seq() {
        let mut log = EventLog::new(SessionId::new("s1"));
        for i in 0..10u32 {
            log.append(Timestamp(i as u64), journal_step_started(0, i))
                .unwrap();
        }
        for i in 0..10u64 {
            let event = log.get(Seq(i)).expect("seq within range");
            assert_eq!(event.seq, Seq(i));
        }
    }

    #[test]
    fn get_past_the_end_is_none() {
        let mut log = EventLog::new(SessionId::new("s1"));
        for i in 0..10u32 {
            log.append(Timestamp(i as u64), journal_step_started(0, i))
                .unwrap();
        }
        assert_eq!(log.get(Seq(10)), None);
        assert_eq!(log.get(Seq(9999)), None);
    }

    /// `events-crate-plan.md`'s `usize::try_from` amendment: a `Seq` beyond what `usize` can
    /// hold must answer `None`, not panic and not (on a 32-bit target, where `as usize` would
    /// truncate `u64::MAX` down to a small, potentially IN-BOUNDS value) a wrong event.
    #[test]
    fn get_rejects_a_seq_beyond_usize() {
        let mut log = EventLog::new(SessionId::new("s1"));
        for i in 0..10u32 {
            log.append(Timestamp(i as u64), journal_step_started(0, i))
                .unwrap();
        }
        assert_eq!(log.get(Seq(u64::MAX)), None);
    }

    #[test]
    fn get_on_an_empty_log_is_none() {
        let log = EventLog::new(SessionId::new("s1"));
        assert_eq!(log.get(Seq(0)), None);
    }

    #[test]
    fn get_agrees_with_events_slice() {
        let mut log = EventLog::new(SessionId::new("s1"));
        for i in 0..10u32 {
            log.append(Timestamp(i as u64), journal_step_started(0, i))
                .unwrap();
        }
        for i in 0..10usize {
            assert_eq!(log.get(Seq(i as u64)), Some(&log.events()[i]));
        }
    }

    #[test]
    fn get_resolves_provenance() {
        use crate::event::EventBody;
        use crate::projection::project;

        let mut log = log_with_preamble();
        log.append(Timestamp(1), tool_call_dispatched_body("t1", 0, 0, 0))
            .unwrap();
        log.append(Timestamp(2), tool_result_body("t1", 0, 0, 0))
            .unwrap();
        let target = SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0);
        log.append(
            Timestamp(3),
            shadow_supersede_body(target, tool_result_replacement("t1")),
        )
        .unwrap();

        let context = project(&log);
        assert!(!context.nodes().is_empty());
        for source in context.sources() {
            let event = log.get(source).expect("provenance seq must resolve");
            assert!(matches!(event.body, EventBody::Surface(_)));
        }
    }

    #[test]
    fn surface_events_iterator_yields_only_surface() {
        let mut log = EventLog::new(SessionId::new("s1"));
        let s1 = log.append(Timestamp(0), preamble_body()).unwrap();
        for i in 0..9u32 {
            log.append(Timestamp((i + 1) as u64), journal_step_started(0, i))
                .unwrap();
        }
        let s2 = log
            .append(Timestamp(50), user_message_body(0, 0, 0))
            .unwrap();
        let s3 = log
            .append(Timestamp(51), assistant_message_body(0, 0, vec![]))
            .unwrap();
        log.append(Timestamp(52), journal_step_started(0, 100))
            .unwrap();

        let surface: Vec<(Seq, &SurfaceEvent)> = log.surface_events().collect();
        assert_eq!(surface.len(), 3);
        assert_eq!(
            surface.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
            vec![s1, s2, s3]
        );
    }

    /// One value of every `AppendError` variant, unit and field-carrying alike.
    fn all_append_errors() -> Vec<AppendError> {
        vec![
            AppendError::PreambleAlreadyPresent,
            AppendError::PreambleMissing,
            AppendError::KeyOccupied {
                key: SurfaceKey::node(StepId::new(0, 0), Lane::Prelude, 0),
                held_by: Seq(0),
            },
            AppendError::UnknownCall {
                call: ToolCallId::new("t1"),
            },
            AppendError::DuplicateResult {
                call: ToolCallId::new("t1"),
            },
            AppendError::ResultCoordinateMismatch {
                call: ToolCallId::new("t1"),
                expected: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0),
                found: SurfaceKey::node(StepId::new(0, 1), Lane::Results, 3),
            },
            AppendError::SlotNotDense { index: 0, slot: 1 },
            AppendError::ShadowTargetMissing {
                key: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0),
            },
            AppendError::PreambleUnshadowable,
            AppendError::AlreadySuperseded {
                key: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0),
            },
            AppendError::RangeAlreadyShadowed {
                range: SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 1)).unwrap(),
            },
            AppendError::AppendIntoShadowedRange {
                key: SurfaceKey::node(StepId::new(0, 2), Lane::Prelude, 1),
                shadowed_by: Seq(1),
            },
            AppendError::ReplaceAcrossOpenCall {
                range: SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 1)).unwrap(),
                call: ToolCallId::new("t1"),
            },
            AppendError::ReplacementRoleMismatch {
                key: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0),
            },
            AppendError::SeqOutOfOrder {
                expected: Seq(3),
                found: Seq(5),
            },
            AppendError::WrongSession,
        ]
    }

    /// Hand-rolled `^[a-z][a-z0-9_]*$` check — no regex crate (Global Constraint 2).
    fn is_snake_case_tag(tag: &str) -> bool {
        let mut chars = tag.chars();
        match chars.next() {
            Some(first) if first.is_ascii_lowercase() => {}
            _ => return false,
        }
        chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    }

    #[test]
    fn append_errors_round_trip() {
        let errors = all_append_errors();
        assert_eq!(errors.len(), 16, "one sample per AppendError variant");
        let json = serde_json::to_string(&errors).unwrap();
        let decoded: Vec<AppendError> = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, errors);
    }

    #[test]
    fn variant_tags_are_unique_and_snake_case() {
        use crate::validate::LogViolation;

        let mut append_tags = Vec::new();
        for error in all_append_errors() {
            let value = serde_json::to_value(&error).unwrap();
            let tag = value
                .get("error")
                .and_then(|v| v.as_str())
                .expect("AppendError JSON carries an `error` tag")
                .to_string();
            assert!(!tag.is_empty());
            assert!(is_snake_case_tag(&tag), "not snake_case: {tag}");
            append_tags.push(tag);
        }
        let mut unique_append = append_tags.clone();
        unique_append.sort();
        unique_append.dedup();
        assert_eq!(
            unique_append.len(),
            append_tags.len(),
            "duplicate AppendError tags: {append_tags:?}"
        );

        let mut violation_tags = Vec::new();
        for violation in crate::validate::tests::all_log_violations() {
            let value = serde_json::to_value(&violation).unwrap();
            let tag = value
                .get("violation")
                .and_then(|v| v.as_str())
                .expect("LogViolation JSON carries a `violation` tag")
                .to_string();
            assert!(!tag.is_empty());
            assert!(is_snake_case_tag(&tag), "not snake_case: {tag}");
            violation_tags.push(tag);
        }
        let mut unique_violation = violation_tags.clone();
        unique_violation.sort();
        unique_violation.dedup();
        assert_eq!(
            unique_violation.len(),
            violation_tags.len(),
            "duplicate LogViolation tags: {violation_tags:?}"
        );
        let _ = LogViolation::MissingPreamble; // keeps the import honest if the list above shrinks
    }

    #[test]
    fn surface_range_validation_still_applies() {
        // `AppendError::RangeAlreadyShadowed` carries a `SurfaceRange`; its hand-written
        // `Deserialize` must still reject an inverted range even reached through this new
        // door (the derived `Deserialize` on `AppendError` delegates field deserialization
        // to `SurfaceRange`'s own impl, not a derived one).
        let json = r#"{"error":"range_already_shadowed","range":{"from":{"turn":1,"step":0},"through":{"turn":0,"step":0}}}"#;
        let result: Result<AppendError, _> = serde_json::from_str(json);
        assert!(result.is_err(), "inverted range must not deserialize");
    }

    #[test]
    fn display_is_unchanged() {
        // Byte-identical to the `Display` output captured before this task added the serde
        // derive/tag — pins that tagging the wire format does not perturb human-readable
        // output.
        assert_eq!(
            AppendError::PreambleAlreadyPresent.to_string(),
            "preamble already present: a log may have at most one"
        );
        assert_eq!(
            AppendError::KeyOccupied {
                key: SurfaceKey::node(StepId::new(0, 0), Lane::Prelude, 0),
                held_by: Seq(3),
            }
            .to_string(),
            "surface key Node { step: StepId { turn: TurnId(0), step: 0 }, lane: Prelude, slot: 0 } already occupied by Seq(3)"
        );
        assert_eq!(
            AppendError::ResultCoordinateMismatch {
                call: ToolCallId::new("t1"),
                expected: SurfaceKey::node(StepId::new(0, 0), Lane::Results, 0),
                found: SurfaceKey::node(StepId::new(0, 1), Lane::Results, 3),
            }
            .to_string(),
            "ToolCallId(\"t1\") result landed at Node { step: StepId { turn: TurnId(0), step: 1 }, lane: Results, slot: 3 }, but its dispatch declared Node { step: StepId { turn: TurnId(0), step: 0 }, lane: Results, slot: 0 }"
        );
    }
}
