//! `Server::handle`: the protocol made real, as a pure function `(state, frame) -> frames`
//! (docs/design/server-crate.md §6, docs/plans/server-crate-plan.md Task 6).
//!
//! No IO, no threads: every `SessionStore`/`Subscriptions` mutation happens synchronously
//! inside `handle`, which is what makes the entire protocol testable without a socket.

use std::collections::BTreeSet;
use std::path::Path;

use hephaestus_events::{Seq, SessionId};
use hephaestus_protocol::{
    Capabilities, ClientMessage, ContextView, ErrorData, EventDraft, JsonRpcNotification,
    JsonRpcResponse, JsonRpcVersion, Notification, Outcome, PROTOCOL_VERSION, RepairAction,
    Request, RequestId, Response, RpcError, ServerMessage, SessionErrorKind, VersionKind,
};

use crate::store::{SessionStore, StoreError};
use crate::subscriptions::Subscriptions;

/// The protocol dispatcher: owns the store and the live subscription set for one connection
/// (docs/design/server-crate.md §6.1 — one client per process, so one dispatcher owning both
/// is sufficient; no bus, no shared state).
pub struct Server {
    store: SessionStore,
    subs: Subscriptions,
    /// Set once `initialize` has been answered successfully. Every other method is refused
    /// with `ErrorData::NotInitialized` until then, and a second `initialize` is refused with
    /// `ErrorData::BadFrame`.
    handshaken: bool,
    /// The v1 capability split, computed once and advertised at `initialize`; every dispatch
    /// after that consults it uniformly for `ErrorData::NotYetServed` (spec §7). The pending
    /// `ApprovalId` registry itself is not part of this task — `approval/respond`'s capability
    /// (`Approvals`) is not in `served`, so it is refused by this same gate before ever
    /// needing one; the registry lands with `core` (docs/design/server-crate.md §7).
    capabilities: Capabilities,
}

impl Server {
    /// Wraps an already-open store. No IO happens here.
    pub fn new(store: SessionStore) -> Self {
        Server {
            store,
            subs: Subscriptions::new(),
            handshaken: false,
            capabilities: Capabilities::v1_without_loop(),
        }
    }

    /// Handles exactly one message, returning everything to send: the response (or error),
    /// plus any pushed `stream/event` notifications. THE unit of test.
    pub fn handle(&mut self, msg: ClientMessage) -> Vec<ServerMessage> {
        let ClientMessage {
            jsonrpc: _,
            id,
            request,
        } = msg;

        // v1 defines no client notifications: `id: None` is refused uniformly, before even
        // looking at the handshake state or the method.
        let Some(id) = id else {
            return vec![error_frame(
                None,
                RpcError::invalid_request(
                    "this protocol version defines no client notifications; every message \
                     must carry an id",
                ),
            )];
        };

        if !self.handshaken {
            return match request {
                Request::Initialize {
                    protocol_version, ..
                } => self.initialize(id, protocol_version),
                _ => vec![error_data(Some(id), ErrorData::NotInitialized)],
            };
        }

        if matches!(request, Request::Initialize { .. }) {
            return vec![error_data(
                Some(id),
                ErrorData::BadFrame {
                    detail: "`initialize` was already completed on this connection".to_string(),
                },
            )];
        }

        // One uniform path for every seam (spec §7): the capability gate runs before routing,
        // so a not-yet-served method never reaches the store or subscription state, and NEVER
        // answers `-32601 MethodNotFound` — the method is real, this build just doesn't serve
        // it yet.
        if let Some(capability) = request.capability()
            && !self.capabilities.serves(capability)
        {
            return vec![error_data(Some(id), ErrorData::NotYetServed { capability })];
        }

        self.route(id, request)
    }

    /// Handles the handshake itself: version check, then flips `handshaken`.
    fn initialize(&mut self, id: RequestId, protocol_version: u32) -> Vec<ServerMessage> {
        if protocol_version != PROTOCOL_VERSION {
            return vec![error_data(
                Some(id),
                ErrorData::VersionMismatch {
                    which: VersionKind::Protocol,
                    found: protocol_version,
                    expected: PROTOCOL_VERSION,
                },
            )];
        }
        self.handshaken = true;
        vec![ok(
            Some(id),
            Response::Initialized {
                protocol_version: PROTOCOL_VERSION,
                server_version: env!("CARGO_PKG_VERSION").to_string(),
                schema_version: hephaestus_events::SCHEMA_VERSION,
                capabilities: self.capabilities.clone(),
            },
        )]
    }

    /// Routes every post-handshake, capability-cleared request. Does NOT match on
    /// `Request::session()` (per the Task 6 ruling) — each arm destructures its own `session`
    /// field, and the four sessionless methods (`initialize`, `session/list`,
    /// `session/create`, `approval/respond`) are handled elsewhere: the first in
    /// `initialize`, the last never reaches here (gated by capability), and `session/list` /
    /// `session/create` are ordinary arms below that simply carry no `session`.
    fn route(&mut self, id: RequestId, request: Request) -> Vec<ServerMessage> {
        match request {
            Request::Initialize { .. } => {
                unreachable!("`handle` answers every `initialize` before reaching `route`")
            }

            Request::CreateSession {
                cwd,
                model,
                parent,
                forked_from,
            } => match self.store.create_session(&cwd, &model, parent, forked_from) {
                Ok((session, _next_seq)) => {
                    // Task 1a: carry the WHOLE summary (not just `session`/`next_seq`) so a
                    // client that just created a session has `last_turn` in hand before it
                    // needs to append — a second round trip to learn it would reintroduce
                    // exactly the cost this field removes. Reading it back is a server-internal
                    // SQL query, not a client round trip, but it is NOT infallible: a
                    // half-written row (Fix 1 — see `ResumeSession` below) is exactly the kind
                    // of corruption `session_summary`'s pairing checks exist to catch, so this
                    // goes through the ordinary `store_error` path like every other fallible
                    // store call rather than `.expect`ing it away.
                    match self.store.session_summary(&session) {
                        Ok(summary) => vec![ok(Some(id), Response::SessionCreated { summary })],
                        Err(e) => vec![store_error(Some(id), e, Some(&session))],
                    }
                }
                Err(e) => vec![store_error(Some(id), e, None)],
            },

            Request::ResumeSession { session } => match self.store.resume(&session) {
                Ok((_next_seq, repaired)) => {
                    // Every repair mints real seqs (crash-recovery events actually appended to
                    // the log), so a watching subscriber must see them — same streaming
                    // contract `log/append` honors (spec amendment 39f6d6e).
                    let repaired_seqs: Vec<Seq> =
                        repaired.iter().flat_map(repair_action_seqs).collect();
                    let mut out = self.notify_subscribers(&session, &repaired_seqs);
                    // Fix 1: this used to `.expect(...)`, reasoning the summary "cannot
                    // plausibly fail" right after `resume` succeeded. That reasoning was wrong:
                    // `load` (which `resume` calls first) never reads `parent_session`/
                    // `parent_seq`, so a session with a half-written lineage row loads and
                    // repairs cleanly — only `session_summary`'s lineage-pairing check catches
                    // it, and it is designed to return `StoreError::Inconsistent`, not panic
                    // the single-writer server. The repair notifications above already reflect
                    // real, committed work, so they are kept in `out` even if the summary read
                    // that follows fails.
                    match self.store.session_summary(&session) {
                        Ok(summary) => {
                            out.push(ok(Some(id), Response::SessionResumed { summary, repaired }));
                        }
                        Err(e) => out.push(store_error(Some(id), e, Some(&session))),
                    }
                    out
                }
                Err(e) => vec![store_error(Some(id), e, Some(&session))],
            },

            Request::ListSessions { limit, cwd } => {
                match self.store.list_sessions(limit, cwd.as_deref()) {
                    Ok(sessions) => vec![ok(Some(id), Response::Sessions { sessions })],
                    Err(e) => vec![store_error(Some(id), e, None)],
                }
            }

            Request::CloseSession { session, reason } => {
                match self.store.close_session(&session, reason) {
                    Ok(seq) => {
                        // `close_session` appends `SessionEnded` — a real mint, so a watching
                        // subscriber must see it before the response (spec amendment 39f6d6e).
                        let mut out = self.notify_subscribers(&session, &[seq]);
                        out.push(ok(Some(id), Response::SessionClosed { session }));
                        out
                    }
                    Err(e) => vec![store_error(Some(id), e, Some(&session))],
                }
            }

            Request::Append { session, events } => self.dispatch_append(id, session, events),

            Request::GetEvents {
                session,
                from_seq,
                limit,
                kinds,
            } => self.dispatch_get_events(id, session, from_seq, limit, kinds),

            Request::GetEventsBySeq { session, seqs } => {
                self.dispatch_get_events_by_seq(id, session, seqs)
            }

            Request::GetContext { session } => match self.store.context(&session) {
                Ok(ctx) => vec![ok(
                    Some(id),
                    Response::Context {
                        context: ContextView::from_model_context(&ctx),
                    },
                )],
                Err(e) => vec![store_error(Some(id), e, Some(&session))],
            },

            Request::ExportJsonl { session, path } => {
                match self.store.export_jsonl(&session, Path::new(&path)) {
                    Ok(events) => vec![ok(Some(id), Response::Exported { path, events })],
                    Err(e) => vec![store_error(Some(id), e, Some(&session))],
                }
            }

            Request::Subscribe { session, from_seq } => {
                self.dispatch_subscribe(id, session, from_seq)
            }
            Request::Unsubscribe { session } => self.dispatch_unsubscribe(id, session),

            Request::SubmitTurn { .. }
            | Request::Steer { .. }
            | Request::Interrupt { .. }
            | Request::Compact { .. }
            | Request::ApprovalResponse { .. } => unreachable!(
                "`handle`'s capability gate refuses every not-yet-served seam before `route`"
            ),
        }
    }

    /// `log/append`: on success, a watched session's new events are pushed as `stream/event`
    /// notifications BEFORE the `appended` response (spec §6.2 note in `route`'s caller) — a
    /// subscriber must never observe a response citing a `Seq` it has not been shown yet.
    fn dispatch_append(
        &mut self,
        id: RequestId,
        session: SessionId,
        events: Vec<EventDraft>,
    ) -> Vec<ServerMessage> {
        let seqs = match self.store.append(&session, &events) {
            Ok(seqs) => seqs,
            Err(e) => return vec![store_error(Some(id), e, Some(&session))],
        };

        let mut out = self.notify_subscribers(&session, &seqs);
        let next_seq = self
            .store
            .log(&session)
            .expect("`append` just succeeded against this session, so it is loaded")
            .next_seq();
        out.push(ok(
            Some(id),
            Response::Appended {
                session,
                seqs,
                next_seq,
            },
        ));
        out
    }

    /// THE single notification fan-out helper (spec amendment 39f6d6e): builds `stream/event`
    /// notifications for `seqs` just minted against `session`, if and only if `session` is
    /// watched. Used by every path that mints real seqs — `log/append`, `session/close`, and
    /// `session/resume` alike — so the streaming contract holds uniformly: a subscriber
    /// receives exactly the events appended while subscribed, regardless of which method
    /// caused the append. Returns an empty `Vec` for an empty `seqs` or an unwatched session,
    /// without touching the store.
    fn notify_subscribers(&self, session: &SessionId, seqs: &[Seq]) -> Vec<ServerMessage> {
        if seqs.is_empty() || !self.subs.watches(session) {
            return Vec::new();
        }
        let log = self
            .store
            .log(session)
            .expect("caller just minted `seqs` against this session, so it is loaded");
        seqs.iter()
            .map(|&seq| {
                let event = log
                    .get(seq)
                    .expect("seq was just minted by the caller above")
                    .clone();
                notification(Notification::Event {
                    session: session.clone(),
                    event,
                })
            })
            .collect()
    }

    /// `log/events`: SQL-served, so it answers even for a session this process has not loaded
    /// (`SessionStore::get_events`'s contract) — unlike `log/eventsBySeq` / `log/context` /
    /// `log/export`, which require the session already loaded (created or resumed in this
    /// process).
    fn dispatch_get_events(
        &self,
        id: RequestId,
        session: SessionId,
        from_seq: Seq,
        limit: u32,
        kinds: Option<Vec<String>>,
    ) -> Vec<ServerMessage> {
        let events = match self
            .store
            .get_events(&session, from_seq, limit, kinds.as_deref())
        {
            Ok(events) => events,
            Err(e) => return vec![store_error(Some(id), e, Some(&session))],
        };
        let next_seq = match self.store.session_summary(&session) {
            Ok(summary) => summary.next_seq,
            Err(e) => return vec![store_error(Some(id), e, Some(&session))],
        };
        vec![ok(Some(id), Response::Events { events, next_seq })]
    }

    /// `log/eventsBySeq`: `SessionStore::get_events_by_seq` silently drops any `Seq` with
    /// nothing at that position — a documented contract of that layer, not an oversight. THIS
    /// is the layer that must not let a miss pass unnoticed: diff what was requested against
    /// what came back and surface any gap typed, as `ErrorData::UnknownSeq` carrying the
    /// missing subset (spec amendment 39f6d6e / `codes::NOT_FOUND`, `-32008`). Deliberately
    /// NOT `INVALID_PARAMS`: the params decoded fine, the seqs are simply absent — the same
    /// shape of mistake as answering `-32601` for an unserved method, pointed the other way.
    fn dispatch_get_events_by_seq(
        &self,
        id: RequestId,
        session: SessionId,
        seqs: Vec<Seq>,
    ) -> Vec<ServerMessage> {
        let events = match self.store.get_events_by_seq(&session, &seqs) {
            Ok(events) => events,
            Err(e) => return vec![store_error(Some(id), e, Some(&session))],
        };

        let found: BTreeSet<Seq> = events.iter().map(|event| event.seq).collect();
        let missing: Vec<Seq> = seqs
            .iter()
            .copied()
            .filter(|seq| !found.contains(seq))
            .collect();
        if !missing.is_empty() {
            return vec![error_data(
                Some(id),
                ErrorData::UnknownSeq {
                    session,
                    seqs: missing,
                },
            )];
        }

        let next_seq = match self.store.log(&session) {
            Ok(log) => log.next_seq(),
            Err(e) => return vec![store_error(Some(id), e, Some(&session))],
        };
        vec![ok(Some(id), Response::Events { events, next_seq })]
    }

    /// `stream/subscribe` (spec §6.2): snapshot `next_seq`, read the historical range
    /// `[from_seq, snapshot)`, THEN record the subscription — reordering the design's
    /// "subscribe, then replay" steps is safe here (unlike a threaded server) because
    /// `handle` runs to completion before any other append can happen; what matters is that
    /// the two reads and the state change all happen within this one synchronous call, with
    /// nothing else able to interleave. The `Subscribed` response always precedes the
    /// historical notifications, matching the worked example (docs/design/server-crate.md
    /// §8.1). If `from_seq >= snapshot` — including `from_seq` beyond the end of the log —
    /// the historical range `[from_seq, snapshot)` is empty, never inverted: the
    /// `from_seq < snapshot` guard below is what keeps this from ever querying (let alone
    /// emitting) events below `from_seq` (spec amendment 39f6d6e).
    fn dispatch_subscribe(
        &mut self,
        id: RequestId,
        session: SessionId,
        from_seq: Seq,
    ) -> Vec<ServerMessage> {
        let summary = match self.store.session_summary(&session) {
            Ok(summary) => summary,
            Err(e) => return vec![store_error(Some(id), e, Some(&session))],
        };
        let snapshot = summary.next_seq;

        let historical = if from_seq < snapshot {
            let limit = u32::try_from(snapshot.0 - from_seq.0).unwrap_or(u32::MAX);
            match self.store.get_events(&session, from_seq, limit, None) {
                Ok(events) => events,
                Err(e) => return vec![store_error(Some(id), e, Some(&session))],
            }
        } else {
            Vec::new()
        };

        self.subs.subscribe(session.clone(), from_seq);

        let mut out = vec![ok(
            Some(id),
            Response::Subscribed {
                session: session.clone(),
                from_seq,
            },
        )];
        for event in historical {
            out.push(notification(Notification::Event {
                session: session.clone(),
                event,
            }));
        }
        out
    }

    /// `stream/unsubscribe`. Unsubscribing a session never subscribed is refused with
    /// `ErrorData::Subscription` — it never touches the store, so this can never surface
    /// `Session { state: Unknown }` even for a session id that does not exist.
    fn dispatch_unsubscribe(&mut self, id: RequestId, session: SessionId) -> Vec<ServerMessage> {
        if self.subs.unsubscribe(&session) {
            vec![ok(Some(id), Response::Unsubscribed { session })]
        } else {
            vec![error_data(Some(id), ErrorData::Subscription { session })]
        }
    }
}

/// The seqs one `RepairAction` minted, in the order they were appended — what
/// `Server::notify_subscribers` needs to fan a repaired `session/resume` out to subscribers.
/// `UndispatchedCall` mints two (`skip_seq` then `result_seq`); the other two variants mint
/// one each.
fn repair_action_seqs(action: &RepairAction) -> Vec<Seq> {
    match action {
        RepairAction::SyntheticResult { seq, .. } => vec![*seq],
        RepairAction::UndispatchedCall {
            skip_seq,
            result_seq,
            ..
        } => vec![*skip_seq, *result_seq],
        RepairAction::TurnInterrupted { seq, .. } => vec![*seq],
    }
}

/// Builds a successful `ServerMessage::Response`.
fn ok(id: Option<RequestId>, response: Response) -> ServerMessage {
    ServerMessage::Response(JsonRpcResponse {
        jsonrpc: JsonRpcVersion,
        id,
        outcome: Outcome::Result(response),
    })
}

/// Builds a `ServerMessage::Response` carrying a typed application error. The code always
/// comes from `data.code()` via `RpcError::from_data` — never chosen at the call site.
fn error_data(id: Option<RequestId>, data: ErrorData) -> ServerMessage {
    let message = describe(&data);
    ServerMessage::Response(JsonRpcResponse {
        jsonrpc: JsonRpcVersion,
        id,
        outcome: Outcome::Error(RpcError::from_data(data, message)),
    })
}

/// Builds a `ServerMessage::Response` from a `StoreError`, folding the store error's own
/// `Display` text into `RpcError.message` instead of the generic per-`ErrorData` text
/// `describe` produces. This is what gets a poisoned session's captured cause onto the wire:
/// `StoreError::Poisoned`'s own `Display` already folds its `cause` in (silence was the bug,
/// not the re-poisoning — docs/design/server-crate.md §2.3). `describe` still backs every
/// dispatch-layer error that never originates from a `StoreError` (`NotInitialized`,
/// `BadFrame`, `NotYetServed`, ...), via `error_data` below.
fn store_error(
    id: Option<RequestId>,
    err: StoreError,
    session: Option<&SessionId>,
) -> ServerMessage {
    let message = err.to_string();
    let data = map_store_error(err, session);
    ServerMessage::Response(JsonRpcResponse {
        jsonrpc: JsonRpcVersion,
        id,
        outcome: Outcome::Error(RpcError::from_data(data, message)),
    })
}

/// Builds a `ServerMessage::Response` from an envelope-level `RpcError` (no typed `data`) —
/// used only by the client-notification (`id: None`) refusal in `handle`. Every dispatch-layer
/// error, by contrast, carries `data: Some(..)` via `error_data` above.
fn error_frame(id: Option<RequestId>, err: RpcError) -> ServerMessage {
    ServerMessage::Response(JsonRpcResponse {
        jsonrpc: JsonRpcVersion,
        id,
        outcome: Outcome::Error(err),
    })
}

/// Builds a pushed `stream/event`-shaped `ServerMessage::Notification`. No `id` — nothing
/// answers it.
fn notification(notification: Notification) -> ServerMessage {
    ServerMessage::Notification(JsonRpcNotification {
        jsonrpc: JsonRpcVersion,
        notification,
    })
}

/// A short human-readable message for each `ErrorData` variant. `message` is never
/// machine-matched (`RpcError`'s own doc comment) — callers match on `data` — so this exists
/// only for readability in logs and manual JSON-RPC probing.
fn describe(data: &ErrorData) -> String {
    match data {
        ErrorData::NotInitialized => "no request is served before `initialize`".to_string(),
        ErrorData::BadFrame { detail } => detail.clone(),
        ErrorData::NotYetServed { capability } => {
            format!("{capability:?} is not yet served by this build")
        }
        ErrorData::Session { session, state } => {
            format!("session {session:?}: {state:?}")
        }
        ErrorData::VersionMismatch {
            which,
            found,
            expected,
        } => format!("{which:?} mismatch: found {found}, expected {expected}"),
        ErrorData::AppendRejected { error, .. } => format!("append rejected: {error}"),
        ErrorData::RecoveryFailed { violations, .. } => {
            format!("recovery left {} violation(s) unresolved", violations.len())
        }
        ErrorData::Storage { detail, .. } => detail.clone(),
        ErrorData::Subscription { session } => format!("session {session:?} is not subscribed"),
        ErrorData::Approval { approval } => format!("unknown approval {approval:?}"),
        ErrorData::UnknownSeq { session, seqs } => {
            format!("session {session:?}: seq(s) not found: {seqs:?}")
        }
    }
}

/// THE `StoreError → ErrorData` mapping (docs/design/server-crate.md Task 6 table).
/// Exhaustive, no `_` arm: a new `StoreError` variant is a compile error here until it is
/// given a category.
///
/// `session` supplies the id for the two `StoreError` variants that don't carry one
/// themselves (`Append`, `Recovery`) — every session-bearing dispatch call passes
/// `Some(&session)` it already has in hand. `session/create` and `session/list` pass `None`:
/// neither names an existing session, and neither can actually produce `Append` or `Recovery`
/// in practice (a fresh `EventLog`'s very first event always passes every invariant, and
/// `Recovery` is only ever returned by `resume`) — `sessionless_sentinel` documents that
/// instead of `unwrap`-panicking a caller that is not actually reachable.
fn map_store_error(err: StoreError, session: Option<&SessionId>) -> ErrorData {
    let detail = err.to_string();
    match err {
        StoreError::UnknownSession(session) => ErrorData::Session {
            session,
            state: SessionErrorKind::Unknown,
        },
        StoreError::SessionExists(session) => ErrorData::Session {
            session,
            state: SessionErrorKind::Exists,
        },
        StoreError::SessionClosed(session) => ErrorData::Session {
            session,
            state: SessionErrorKind::Closed,
        },
        StoreError::Poisoned { session, .. } => ErrorData::Session {
            session,
            state: SessionErrorKind::Poisoned,
        },
        StoreError::NotLoaded(session) => ErrorData::Session {
            session,
            state: SessionErrorKind::NotLoaded,
        },
        StoreError::DbSchemaVersion { found, expected } => ErrorData::VersionMismatch {
            which: VersionKind::DbSchema,
            found,
            expected,
        },
        StoreError::EventSchemaVersion {
            found, expected, ..
        } => ErrorData::VersionMismatch {
            which: VersionKind::EventSchema,
            found,
            expected,
        },
        StoreError::Append(error) => ErrorData::AppendRejected {
            session: session.cloned().unwrap_or_else(sessionless_sentinel),
            error,
        },
        StoreError::Recovery(violations) => ErrorData::RecoveryFailed {
            session: session.cloned().unwrap_or_else(sessionless_sentinel),
            violations,
        },
        StoreError::Inconsistent { .. } | StoreError::Sqlite(_) | StoreError::Json(_) => {
            ErrorData::Storage {
                detail,
                io_kind: None,
            }
        }
        StoreError::Io(e) => ErrorData::Storage {
            detail,
            io_kind: Some(format!("{:?}", e.kind())),
        },
    }
}

/// Placeholder session id for a `StoreError::Append`/`Recovery` arising from a sessionless
/// call — see `map_store_error`'s doc comment: not reachable in practice, but a named constant
/// documents the placeholder instead of a bare literal scattered at the call site.
const SESSIONLESS_SENTINEL: &str = "<unknown>";

/// See `map_store_error`'s doc comment: only reached by a `StoreError::Append`/`Recovery`
/// arising from a sessionless call, which does not happen in practice.
fn sessionless_sentinel() -> SessionId {
    SessionId::new(SESSIONLESS_SENTINEL)
}

#[cfg(test)]
mod tests {
    use hephaestus_events::{
        ApprovalDecision, AssistantMessage, CompactionStrategy, ContentBlock, DrainMode, EventBody,
        JournalEvent, Lane, LatencyPhase, MetricSample, Preamble, SessionEndReason, SteerChannel,
        StepId, StopReason, SurfaceEvent, SurfaceKey, SurfaceRange, SystemPrompt, Timestamp,
        ToolCallId, ToolCallRef, TurnId, TurnTrigger, UserMessage, UserOrigin,
    };
    use hephaestus_protocol::{ApprovalId, Capability, RepairAction};

    use super::*;
    use crate::store::FixedClock;

    fn test_server() -> Server {
        Server::new(
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap(),
        )
    }

    fn msg(id: u64, request: Request) -> ClientMessage {
        ClientMessage {
            jsonrpc: JsonRpcVersion,
            id: Some(RequestId::Number(id)),
            request,
        }
    }

    fn initialize(id: u64) -> ClientMessage {
        msg(
            id,
            Request::Initialize {
                protocol_version: PROTOCOL_VERSION,
                client: "test-client".to_string(),
            },
        )
    }

    fn create_session_request() -> Request {
        Request::CreateSession {
            cwd: "/repo".to_string(),
            model: "claude".to_string(),
            parent: None,
            forked_from: None,
        }
    }

    fn only_response(out: &[ServerMessage]) -> &JsonRpcResponse {
        assert_eq!(out.len(), 1, "expected exactly one message, got {out:?}");
        match &out[0] {
            ServerMessage::Response(r) => r,
            ServerMessage::Notification(n) => panic!("expected a response, got {n:?}"),
        }
    }

    fn expect_error(out: &[ServerMessage]) -> ErrorData {
        match &only_response(out).outcome {
            Outcome::Error(e) => e.data.clone().expect("error carried no typed data"),
            Outcome::Result(r) => panic!("expected an error, got {r:?}"),
        }
    }

    fn expect_result(out: &[ServerMessage]) -> Response {
        match &only_response(out).outcome {
            Outcome::Result(r) => r.clone(),
            Outcome::Error(e) => panic!("expected a result, got {e:?}"),
        }
    }

    fn expect_session_created(server: &mut Server, id: u64) -> SessionId {
        let out = server.handle(msg(id, create_session_request()));
        match expect_result(&out) {
            Response::SessionCreated { summary } => summary.id,
            other => panic!("expected SessionCreated, got {other:?}"),
        }
    }

    fn preamble_draft(at: u64) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("you are a helpful agent".to_string()),
                tools: vec![],
            })),
        }
    }

    fn turn_started_draft(at: u64) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Journal(JournalEvent::TurnStarted {
                turn: TurnId(0),
                trigger: TurnTrigger::UserInput,
            }),
        }
    }

    fn step_started_draft(at: u64) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Journal(JournalEvent::StepStarted {
                step: StepId::new(0, 0),
            }),
        }
    }

    fn user_message_draft(at: u64) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step: StepId::new(0, 0),
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::text("hi")],
            })),
        }
    }

    fn metric_draft(at: u64) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Journal(JournalEvent::Metric {
                sample: MetricSample::Latency {
                    phase: LatencyPhase::Request,
                    ms: 1,
                },
            }),
        }
    }

    /// Test 1 (brief): any method before `initialize` is refused uniformly.
    #[test]
    fn request_before_initialize_is_refused() {
        let mut server = test_server();
        let out = server.handle(msg(
            1,
            Request::ListSessions {
                limit: 10,
                cwd: None,
            },
        ));
        assert_eq!(expect_error(&out), ErrorData::NotInitialized);
        match &only_response(&out).outcome {
            Outcome::Error(e) => assert_eq!(e.code, -32600),
            _ => unreachable!(),
        }
    }

    /// Test 2 (brief): a protocol version mismatch at `initialize`.
    #[test]
    fn version_mismatch_is_refused() {
        let mut server = test_server();
        let out = server.handle(msg(
            1,
            Request::Initialize {
                protocol_version: 99,
                client: "c".to_string(),
            },
        ));
        assert_eq!(
            expect_error(&out),
            ErrorData::VersionMismatch {
                which: VersionKind::Protocol,
                found: 99,
                expected: PROTOCOL_VERSION,
            }
        );
        match &only_response(&out).outcome {
            Outcome::Error(e) => assert_eq!(e.code, -32002),
            _ => unreachable!(),
        }
    }

    /// Test 2b (brief): a `ClientMessage` with `id: None` — a client notification, which v1
    /// defines none of.
    #[test]
    fn client_notification_is_refused() {
        let mut server = test_server();
        let out = server.handle(ClientMessage {
            jsonrpc: JsonRpcVersion,
            id: None,
            request: Request::ListSessions {
                limit: 10,
                cwd: None,
            },
        });
        let response = only_response(&out);
        assert_eq!(response.id, None);
        match &response.outcome {
            Outcome::Error(e) => assert_eq!(e.code, -32600),
            Outcome::Result(r) => panic!("expected an error, got {r:?}"),
        }
    }

    /// Test 3 (brief): `initialize`'s result advertises the v1 capability split and the
    /// on-disk event schema version.
    #[test]
    fn initialize_advertises_the_v1_split() {
        let mut server = test_server();
        let out = server.handle(initialize(1));
        match expect_result(&out) {
            Response::Initialized {
                capabilities,
                schema_version,
                ..
            } => {
                assert_eq!(capabilities, Capabilities::v1_without_loop());
                assert_eq!(schema_version, hephaestus_events::SCHEMA_VERSION);
            }
            other => panic!("expected Initialized, got {other:?}"),
        }
    }

    /// Test 4 (brief): the spec §8.1 flow end to end through `handle` — create, append
    /// preamble + turn_started + step_started + user_message, `GetContext`; the `ContextView`
    /// carries the preamble and one user node at `(0,0)/Prelude/0`.
    #[test]
    fn create_then_append_then_context() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);

        let appended = server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![
                    preamble_draft(1),
                    turn_started_draft(2),
                    step_started_draft(3),
                    user_message_draft(4),
                ],
            },
        ));
        match expect_result(&appended) {
            Response::Appended { seqs, .. } => assert_eq!(seqs.len(), 4),
            other => panic!("expected Appended, got {other:?}"),
        }

        let context = server.handle(msg(4, Request::GetContext { session }));
        match expect_result(&context) {
            Response::Context { context } => {
                assert_eq!(
                    context.system_prompt,
                    Some("you are a helpful agent".to_string())
                );
                assert_eq!(context.nodes.len(), 1);
                assert_eq!(
                    context.nodes[0].key,
                    SurfaceKey::node(StepId::new(0, 0), Lane::Prelude, 0)
                );
            }
            other => panic!("expected Context, got {other:?}"),
        }
    }

    /// Test 5 (brief): create + append 4 events (5 total with `session_started`),
    /// `stream/subscribe { from_seq: 0 }` replays all 5 in order, response first; a
    /// subsequent append pushes exactly one new notification BEFORE the `appended` response.
    /// Notifications carry no `id`.
    #[test]
    fn subscribe_replays_then_streams() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![
                    preamble_draft(1),
                    turn_started_draft(2),
                    step_started_draft(3),
                    user_message_draft(4),
                ],
            },
        ));

        let out = server.handle(msg(
            4,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));
        assert_eq!(out.len(), 6, "1 response + 5 historical notifications");
        match &out[0] {
            ServerMessage::Response(r) => match &r.outcome {
                Outcome::Result(Response::Subscribed { from_seq, .. }) => {
                    assert_eq!(*from_seq, Seq(0));
                }
                other => panic!("expected Subscribed, got {other:?}"),
            },
            other => panic!("expected a response first, got {other:?}"),
        }
        for (offset, message) in out[1..].iter().enumerate() {
            match message {
                ServerMessage::Notification(n) => {
                    assert_eq!(n.jsonrpc, JsonRpcVersion);
                    match &n.notification {
                        Notification::Event { session: s, event } => {
                            assert_eq!(*s, session);
                            assert_eq!(event.seq, Seq(offset as u64));
                        }
                        other => panic!("expected stream/event, got {other:?}"),
                    }
                }
                other => panic!("expected a notification, got {other:?}"),
            }
        }

        let more = server.handle(msg(
            5,
            Request::Append {
                session: session.clone(),
                events: vec![metric_draft(5)],
            },
        ));
        assert_eq!(more.len(), 2, "1 pushed notification + 1 response");
        match &more[0] {
            ServerMessage::Notification(n) => {
                let json = serde_json::to_value(n).unwrap();
                assert!(
                    !json.as_object().unwrap().contains_key("id"),
                    "notifications must carry no id: {json}"
                );
                match &n.notification {
                    Notification::Event { event, .. } => assert_eq!(event.seq, Seq(5)),
                    other => panic!("expected stream/event, got {other:?}"),
                }
            }
            other => panic!("expected the notification before the response, got {other:?}"),
        }
        match &more[1] {
            ServerMessage::Response(r) => match &r.outcome {
                Outcome::Result(Response::Appended { seqs, .. }) => assert_eq!(*seqs, vec![Seq(5)]),
                other => panic!("expected Appended, got {other:?}"),
            },
            other => panic!("expected the response last, got {other:?}"),
        }
    }

    /// Test 6 (brief): `from_seq: 3` against the same 5-event log replays only `3..`.
    #[test]
    fn subscribe_from_a_later_seq_skips_history() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![
                    preamble_draft(1),
                    turn_started_draft(2),
                    step_started_draft(3),
                    user_message_draft(4),
                ],
            },
        ));

        let out = server.handle(msg(
            4,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(3),
            },
        ));
        assert_eq!(
            out.len(),
            3,
            "1 response + 2 historical notifications (seq 3, 4)"
        );
        let seqs: Vec<Seq> = out[1..]
            .iter()
            .map(|message| match message {
                ServerMessage::Notification(n) => match &n.notification {
                    Notification::Event { event, .. } => event.seq,
                    other => panic!("expected stream/event, got {other:?}"),
                },
                other => panic!("expected a notification, got {other:?}"),
            })
            .collect();
        assert_eq!(seqs, vec![Seq(3), Seq(4)]);
    }

    /// Test 7 (brief): unsubscribing stops the stream, and unsubscribing a session never
    /// subscribed is refused with `Subscription`.
    #[test]
    fn unsubscribe_stops_the_stream() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);

        server.handle(msg(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));
        let unsubscribed = server.handle(msg(
            4,
            Request::Unsubscribe {
                session: session.clone(),
            },
        ));
        match expect_result(&unsubscribed) {
            Response::Unsubscribed { session: s } => assert_eq!(s, session),
            other => panic!("expected Unsubscribed, got {other:?}"),
        }

        let after = server.handle(msg(
            5,
            Request::Append {
                session: session.clone(),
                events: vec![preamble_draft(1)],
            },
        ));
        assert_eq!(after.len(), 1, "no notification once unsubscribed");
        assert!(matches!(after[0], ServerMessage::Response(_)));

        let missing = SessionId::new("never-subscribed");
        let err_out = server.handle(msg(
            6,
            Request::Unsubscribe {
                session: missing.clone(),
            },
        ));
        assert_eq!(
            expect_error(&err_out),
            ErrorData::Subscription { session: missing }
        );
        match &only_response(&err_out).outcome {
            Outcome::Error(e) => assert_eq!(e.code, -32006),
            _ => unreachable!(),
        }
    }

    /// Test 8 (brief): every not-yet-served seam answers `-32000`/`NotYetServed`, never
    /// `-32601`. Table-driven over `Capabilities::v1_without_loop().not_yet_served` so adding
    /// a seam without wiring it fails here.
    #[test]
    fn every_seam_answers_not_yet_served() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = SessionId::new("does-not-need-to-exist");

        fn sample_requests(capability: Capability, session: &SessionId) -> Vec<Request> {
            match capability {
                Capability::TurnExecution => vec![Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![],
                }],
                Capability::Steering => vec![
                    Request::Steer {
                        session: session.clone(),
                        channel: SteerChannel::Steer,
                        drain: DrainMode::All,
                        content: vec![],
                    },
                    Request::Interrupt {
                        session: session.clone(),
                    },
                ],
                Capability::Compaction => vec![Request::Compact {
                    session: session.clone(),
                    range: SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 0)).unwrap(),
                    strategy: CompactionStrategy::Prune,
                }],
                Capability::Approvals => vec![Request::ApprovalResponse {
                    approval: ApprovalId(1),
                    decision: ApprovalDecision::AllowOnce,
                }],
                other => panic!("{other:?} is not in the not_yet_served set"),
            }
        }

        let cases: Vec<(Capability, Request)> = Capabilities::v1_without_loop()
            .not_yet_served
            .into_iter()
            .flat_map(|capability| {
                sample_requests(capability, &session)
                    .into_iter()
                    .map(move |request| (capability, request))
            })
            .collect();

        for (offset, (capability, request)) in cases.into_iter().enumerate() {
            let out = server.handle(msg(2 + offset as u64, request));
            assert_eq!(expect_error(&out), ErrorData::NotYetServed { capability });
            match &only_response(&out).outcome {
                Outcome::Error(e) => {
                    assert_eq!(e.code, -32000, "{capability:?} must answer NOT_YET_SERVED");
                    assert_ne!(
                        e.code,
                        hephaestus_protocol::codes::METHOD_NOT_FOUND,
                        "{capability:?} must not be reported as MethodNotFound"
                    );
                }
                _ => unreachable!(),
            }
        }
    }

    /// Test 9 (brief): a second `Preamble` is rejected typed, matched structurally — not by
    /// string — the Q2 ruling's payoff at the dispatch layer.
    #[test]
    fn append_rejection_arrives_typed() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![preamble_draft(1)],
            },
        ));

        let out = server.handle(msg(
            4,
            Request::Append {
                session: session.clone(),
                events: vec![preamble_draft(2)],
            },
        ));
        match expect_error(&out) {
            ErrorData::AppendRejected { session: s, error } => {
                assert_eq!(s, session);
                assert_eq!(
                    error,
                    hephaestus_events::AppendError::PreambleAlreadyPresent
                );
            }
            other => panic!("expected AppendRejected, got {other:?}"),
        }
        match &only_response(&out).outcome {
            Outcome::Error(e) => assert_eq!(e.code, -32003),
            _ => unreachable!(),
        }
    }

    /// Test 10 (brief): every session-bearing, served request against a missing session id
    /// answers `-32001`/`Session { state: Unknown }` uniformly. `stream/unsubscribe` is
    /// deliberately excluded — it never touches the store (test 7 covers its own contract:
    /// `Subscription`, not `Session`).
    #[test]
    fn unknown_session_errors_uniformly() {
        let mut server = test_server();
        server.handle(initialize(1));
        let missing = SessionId::new("missing");

        let requests = vec![
            Request::ResumeSession {
                session: missing.clone(),
            },
            Request::CloseSession {
                session: missing.clone(),
                reason: SessionEndReason::Closed,
            },
            Request::Append {
                session: missing.clone(),
                events: vec![],
            },
            Request::GetEventsBySeq {
                session: missing.clone(),
                seqs: vec![],
            },
            Request::GetContext {
                session: missing.clone(),
            },
            Request::ExportJsonl {
                session: missing.clone(),
                path: "/tmp/out.jsonl".to_string(),
            },
            Request::Subscribe {
                session: missing.clone(),
                from_seq: Seq(0),
            },
        ];

        for (offset, request) in requests.into_iter().enumerate() {
            let out = server.handle(msg(2 + offset as u64, request.clone()));
            assert_eq!(
                expect_error(&out),
                ErrorData::Session {
                    session: missing.clone(),
                    state: SessionErrorKind::Unknown,
                },
                "{} did not answer Session{{Unknown}}",
                request.method(),
            );
            match &only_response(&out).outcome {
                Outcome::Error(e) => assert_eq!(e.code, -32001, "{}", request.method()),
                _ => unreachable!(),
            }
        }
    }

    /// Test 11 (brief): a session with an unanswered call; `session/resume` reports the
    /// synthetic result crash recovery appended. Mirrors
    /// `recovery::tests::unanswered_call_gets_a_synthetic_result`: a call dispatched at slot 1
    /// never answered, no `TurnStarted`, so repair yields exactly one `SyntheticResult` (no
    /// `TurnInterrupted`).
    #[test]
    fn resume_reports_repairs() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);

        server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![
                    preamble_draft(1),
                    step_started_draft(2),
                    EventDraft {
                        at: Timestamp(3),
                        body: EventBody::Surface(SurfaceEvent::AssistantMessage(
                            AssistantMessage {
                                step: StepId::new(0, 0),
                                content: vec![ContentBlock::text("on it")],
                                calls: vec![
                                    ToolCallRef {
                                        id: ToolCallId::new("other"),
                                        slot: 0,
                                        name: "read".to_string(),
                                        args: serde_json::json!({}),
                                    },
                                    ToolCallRef {
                                        id: ToolCallId::new("t1"),
                                        slot: 1,
                                        name: "read".to_string(),
                                        args: serde_json::json!({}),
                                    },
                                ],
                                stop_reason: StopReason::ToolUse,
                                source_deltas: vec![],
                            },
                        )),
                    },
                    EventDraft {
                        at: Timestamp(4),
                        body: EventBody::Journal(JournalEvent::ToolCallDispatched {
                            call: ToolCallId::new("other"),
                            step: StepId::new(0, 0),
                            slot: 0,
                            name: "read".to_string(),
                            args: serde_json::json!({}),
                        }),
                    },
                    EventDraft {
                        at: Timestamp(5),
                        body: EventBody::Surface(SurfaceEvent::ToolResult(
                            hephaestus_events::ToolResult {
                                call: ToolCallId::new("other"),
                                step: StepId::new(0, 0),
                                slot: 0,
                                outcome: hephaestus_events::ToolOutcome::Ok { content: vec![] },
                            },
                        )),
                    },
                    // `t1` is dispatched at slot 1 and the process dies before it answers.
                    EventDraft {
                        at: Timestamp(6),
                        body: EventBody::Journal(JournalEvent::ToolCallDispatched {
                            call: ToolCallId::new("t1"),
                            step: StepId::new(0, 0),
                            slot: 1,
                            name: "read".to_string(),
                            args: serde_json::json!({}),
                        }),
                    },
                ],
            },
        ));

        let out = server.handle(msg(
            4,
            Request::ResumeSession {
                session: session.clone(),
            },
        ));
        match expect_result(&out) {
            Response::SessionResumed { summary, repaired } => {
                assert_eq!(summary.id, session);
                assert_eq!(repaired.len(), 1);
                match &repaired[0] {
                    RepairAction::SyntheticResult { call, .. } => {
                        assert_eq!(*call, ToolCallId::new("t1"));
                    }
                    other => panic!("expected SyntheticResult, got {other:?}"),
                }
            }
            other => panic!("expected SessionResumed, got {other:?}"),
        }
    }

    /// Fix 1: a half-written lineage row (`parent_session` set, `parent_seq` NULL) used to
    /// panic the single-writer server on `session/resume` — `load` never reads
    /// `parent_session`/`parent_seq`, so the session loads and repairs fine, and only the
    /// `.expect(...)` on the follow-up `session_summary` call blew up on the
    /// `StoreError::Inconsistent` that check is designed to return. Must now come back as a
    /// typed `-32005`/`Storage` error instead.
    #[test]
    fn resume_with_half_written_lineage_is_a_typed_error_not_a_panic() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);

        // A structurally valid log — `resume`'s `repair` must find nothing to fix, so `resume`
        // itself returns `Ok` and the failure this test targets comes from the follow-up
        // `session_summary` call, not from recovery.
        server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![preamble_draft(1)],
            },
        ));

        server
            .store
            .conn_for_test()
            .execute(
                "UPDATE sessions SET parent_session = 'x', parent_seq = NULL WHERE id = ?1",
                rusqlite::params![session.as_str()],
            )
            .unwrap();

        let out = server.handle(msg(
            4,
            Request::ResumeSession {
                session: session.clone(),
            },
        ));

        match &only_response(&out).outcome {
            Outcome::Error(e) => {
                assert_eq!(
                    e.code, -32005,
                    "expected the Storage/-32005 category, got {e:?}"
                );
                match &e.data {
                    Some(ErrorData::Storage { detail, .. }) => {
                        assert!(
                            detail.contains("parent_session"),
                            "expected a parent_session detail in {detail:?}"
                        );
                    }
                    other => panic!("expected Storage error data, got {other:?}"),
                }
            }
            other => panic!("expected an error (not a panic), got {other:?}"),
        }
    }

    // `temp_db_path` — process id + an atomic counter, unique per call even under a parallel
    // `cargo test` run — is shared from `store::tests`; needed here by
    // `events_filters_by_kind_through_dispatch` and
    // `reads_on_an_unloaded_session_say_not_loaded`, each of which must exercise a *fresh*
    // `SessionStore` over the same on-disk file (an in-memory `:memory:` store can never be
    // "not loaded" by a second connection).
    use crate::store::temp_db_path;

    /// Fix batch (plan amendment 39f6d6e), test `events_by_seq_reports_missing_seqs`: a mix of
    /// present and absent seqs answers `-32008`/`ErrorData::UnknownSeq` naming EXACTLY the
    /// absent ones — not the requested set, not all of them — and never `-32602`. The
    /// all-present case still resolves normally.
    #[test]
    fn events_by_seq_reports_missing_seqs() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![preamble_draft(1), step_started_draft(2)],
            },
        ));
        // session_started=0, preamble=1, step_started=2 — seqs 5 and 6 do not exist.
        let out = server.handle(msg(
            4,
            Request::GetEventsBySeq {
                session: session.clone(),
                seqs: vec![Seq(0), Seq(5), Seq(1), Seq(6)],
            },
        ));
        match expect_error(&out) {
            ErrorData::UnknownSeq { session: s, seqs } => {
                assert_eq!(s, session);
                assert_eq!(
                    seqs,
                    vec![Seq(5), Seq(6)],
                    "exactly the absent seqs, not the requested set and not all of them"
                );
            }
            other => panic!("expected UnknownSeq, got {other:?}"),
        }
        match &only_response(&out).outcome {
            Outcome::Error(e) => {
                assert_eq!(e.code, -32008);
                assert_ne!(e.code, hephaestus_protocol::codes::INVALID_PARAMS);
            }
            _ => unreachable!(),
        }

        let ok_out = server.handle(msg(
            5,
            Request::GetEventsBySeq {
                session: session.clone(),
                seqs: vec![Seq(0), Seq(1)],
            },
        ));
        match expect_result(&ok_out) {
            Response::Events { events, .. } => {
                assert_eq!(
                    events.iter().map(|e| e.seq).collect::<Vec<_>>(),
                    vec![Seq(0), Seq(1)]
                );
            }
            other => panic!("expected Events, got {other:?}"),
        }
    }

    /// Fix batch (plan amendment 39f6d6e), test `close_and_resume_notify_subscribers` — the
    /// streaming-completeness test: the contract (a subscriber sees exactly the events
    /// appended while subscribed) holds for every append path, not just `log/append`.
    /// (a) `session/close` on a watched session pushes the `SessionEnded` notification before
    /// the `session_closed` response. (b) `session/resume` on a session needing repair pushes
    /// one notification per repaired event before the `session_resumed` response, with seqs
    /// matching `repaired`.
    #[test]
    fn close_and_resume_notify_subscribers() {
        // Part (a): close.
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.handle(msg(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));

        let out = server.handle(msg(
            4,
            Request::CloseSession {
                session: session.clone(),
                reason: SessionEndReason::Closed,
            },
        ));
        assert_eq!(out.len(), 2, "1 pushed notification + 1 response");
        match &out[0] {
            ServerMessage::Notification(n) => match &n.notification {
                Notification::Event { session: s, event } => {
                    assert_eq!(*s, session);
                    assert!(
                        matches!(
                            event.body,
                            EventBody::Journal(JournalEvent::SessionEnded { .. })
                        ),
                        "expected a SessionEnded event, got {event:?}"
                    );
                }
                other => panic!("expected stream/event, got {other:?}"),
            },
            other => panic!("expected the notification before the response, got {other:?}"),
        }
        match &out[1] {
            ServerMessage::Response(r) => match &r.outcome {
                Outcome::Result(Response::SessionClosed { session: s }) => {
                    assert_eq!(*s, session);
                }
                other => panic!("expected SessionClosed, got {other:?}"),
            },
            other => panic!("expected the response last, got {other:?}"),
        }

        // Part (b): resume with a repair needed. Same scenario as `resume_reports_repairs`: a
        // call dispatched at slot 1 never answered, no `TurnStarted`, so repair yields exactly
        // one `SyntheticResult`.
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![
                    preamble_draft(1),
                    step_started_draft(2),
                    EventDraft {
                        at: Timestamp(3),
                        body: EventBody::Surface(SurfaceEvent::AssistantMessage(
                            AssistantMessage {
                                step: StepId::new(0, 0),
                                content: vec![ContentBlock::text("on it")],
                                calls: vec![
                                    ToolCallRef {
                                        id: ToolCallId::new("other"),
                                        slot: 0,
                                        name: "read".to_string(),
                                        args: serde_json::json!({}),
                                    },
                                    ToolCallRef {
                                        id: ToolCallId::new("t1"),
                                        slot: 1,
                                        name: "read".to_string(),
                                        args: serde_json::json!({}),
                                    },
                                ],
                                stop_reason: StopReason::ToolUse,
                                source_deltas: vec![],
                            },
                        )),
                    },
                    EventDraft {
                        at: Timestamp(4),
                        body: EventBody::Journal(JournalEvent::ToolCallDispatched {
                            call: ToolCallId::new("other"),
                            step: StepId::new(0, 0),
                            slot: 0,
                            name: "read".to_string(),
                            args: serde_json::json!({}),
                        }),
                    },
                    EventDraft {
                        at: Timestamp(5),
                        body: EventBody::Surface(SurfaceEvent::ToolResult(
                            hephaestus_events::ToolResult {
                                call: ToolCallId::new("other"),
                                step: StepId::new(0, 0),
                                slot: 0,
                                outcome: hephaestus_events::ToolOutcome::Ok { content: vec![] },
                            },
                        )),
                    },
                    // `t1` is dispatched at slot 1 and the process dies before it answers.
                    EventDraft {
                        at: Timestamp(6),
                        body: EventBody::Journal(JournalEvent::ToolCallDispatched {
                            call: ToolCallId::new("t1"),
                            step: StepId::new(0, 0),
                            slot: 1,
                            name: "read".to_string(),
                            args: serde_json::json!({}),
                        }),
                    },
                ],
            },
        ));
        server.handle(msg(
            4,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));

        let out = server.handle(msg(
            5,
            Request::ResumeSession {
                session: session.clone(),
            },
        ));
        assert_eq!(out.len(), 2, "1 pushed repair notification + 1 response");
        let notified_seq = match &out[0] {
            ServerMessage::Notification(n) => match &n.notification {
                Notification::Event { session: s, event } => {
                    assert_eq!(*s, session);
                    event.seq
                }
                other => panic!("expected stream/event, got {other:?}"),
            },
            other => panic!("expected the notification before the response, got {other:?}"),
        };
        match &out[1] {
            ServerMessage::Response(r) => match &r.outcome {
                Outcome::Result(Response::SessionResumed { repaired, .. }) => {
                    assert_eq!(repaired.len(), 1);
                    match &repaired[0] {
                        RepairAction::SyntheticResult { seq, call } => {
                            assert_eq!(*call, ToolCallId::new("t1"));
                            assert_eq!(
                                *seq, notified_seq,
                                "the pushed notification's seq must match the repaired seq"
                            );
                        }
                        other => panic!("expected SyntheticResult, got {other:?}"),
                    }
                }
                other => panic!("expected SessionResumed, got {other:?}"),
            },
            other => panic!("expected the response last, got {other:?}"),
        }
    }

    /// Fix batch (plan amendment 39f6d6e), test `events_filters_by_kind_through_dispatch`:
    /// `log/events` with `kinds: Some(["metric"])` returns only metric events — pinning the
    /// residency split at the dispatch layer by running the request against a session this
    /// connection's `Server` has never loaded (a fresh `SessionStore` over the same on-disk
    /// file), proving dispatch forwards the filter straight to `SessionStore::get_events`'s SQL
    /// path rather than reading everything into memory first.
    #[test]
    fn events_filters_by_kind_through_dispatch() {
        let path = temp_db_path();
        let session = {
            let mut server =
                Server::new(SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap());
            server.handle(initialize(1));
            let session = expect_session_created(&mut server, 2);
            server.handle(msg(
                3,
                Request::Append {
                    session: session.clone(),
                    events: vec![
                        preamble_draft(1),
                        metric_draft(2),
                        step_started_draft(3),
                        metric_draft(4),
                    ],
                },
            ));
            session
            // `server` (and its `SessionStore`) drop here — the session is on disk but not
            // loaded by any process.
        };

        let mut server =
            Server::new(SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap());
        server.handle(initialize(1));
        let out = server.handle(msg(
            2,
            Request::GetEvents {
                session: session.clone(),
                from_seq: Seq(0),
                limit: 100,
                kinds: Some(vec!["metric".to_string()]),
            },
        ));
        match expect_result(&out) {
            Response::Events { events, .. } => {
                assert_eq!(
                    events.iter().map(|e| e.seq).collect::<Vec<_>>(),
                    vec![Seq(2), Seq(4)],
                    "seq order, metrics only"
                );
                assert!(events.iter().all(|e| e.kind() == "metric"));
            }
            other => panic!("expected Events, got {other:?}"),
        }
    }

    /// Fix batch (plan amendment 39f6d6e), test `second_initialize_is_a_bad_frame`: a second
    /// `initialize` on the same connection is refused with `-32600`/`ErrorData::BadFrame`.
    #[test]
    fn second_initialize_is_a_bad_frame() {
        let mut server = test_server();
        server.handle(initialize(1));
        let out = server.handle(initialize(2));
        match expect_error(&out) {
            ErrorData::BadFrame { .. } => {}
            other => panic!("expected BadFrame, got {other:?}"),
        }
        match &only_response(&out).outcome {
            Outcome::Error(e) => assert_eq!(e.code, -32600),
            _ => unreachable!(),
        }
    }

    /// Fix batch (plan amendment 39f6d6e), test `two_subscriptions_are_isolated`: an append to
    /// session A pushes exactly one notification naming A and none naming B; unsubscribing A
    /// leaves B streaming.
    #[test]
    fn two_subscriptions_are_isolated() {
        let mut server = test_server();
        server.handle(initialize(1));
        let a = expect_session_created(&mut server, 2);
        let b = expect_session_created(&mut server, 3);

        server.handle(msg(
            4,
            Request::Subscribe {
                session: a.clone(),
                from_seq: Seq(0),
            },
        ));
        server.handle(msg(
            5,
            Request::Subscribe {
                session: b.clone(),
                from_seq: Seq(0),
            },
        ));

        let out = server.handle(msg(
            6,
            Request::Append {
                session: a.clone(),
                events: vec![preamble_draft(1)],
            },
        ));
        assert_eq!(out.len(), 2, "1 notification (naming A only) + 1 response");
        match &out[0] {
            ServerMessage::Notification(n) => match &n.notification {
                Notification::Event { session: s, .. } => assert_eq!(*s, a),
                other => panic!("expected stream/event, got {other:?}"),
            },
            other => panic!("expected the notification first, got {other:?}"),
        }

        let unsubscribed = server.handle(msg(7, Request::Unsubscribe { session: a.clone() }));
        assert!(matches!(
            &only_response(&unsubscribed).outcome,
            Outcome::Result(Response::Unsubscribed { .. })
        ));

        let after_unsub = server.handle(msg(
            8,
            Request::Append {
                session: a.clone(),
                events: vec![metric_draft(2)],
            },
        ));
        assert_eq!(after_unsub.len(), 1, "A unsubscribed: no notification");

        let b_append = server.handle(msg(
            9,
            Request::Append {
                session: b.clone(),
                events: vec![preamble_draft(3)],
            },
        ));
        assert_eq!(
            b_append.len(),
            2,
            "B is still streaming, untouched by A's unsubscribe"
        );
        match &b_append[0] {
            ServerMessage::Notification(n) => match &n.notification {
                Notification::Event { session: s, .. } => assert_eq!(*s, b),
                other => panic!("expected stream/event, got {other:?}"),
            },
            other => panic!("expected the notification first, got {other:?}"),
        }
    }

    /// Fix batch (plan amendment 39f6d6e), test `subscribe_from_beyond_the_end_emits_nothing`:
    /// `from_seq` greater than `next_seq` emits no historical notifications — not the whole
    /// log, not an inverted range — then streams subsequent appends normally.
    #[test]
    fn subscribe_from_beyond_the_end_emits_nothing() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![preamble_draft(1)],
            },
        ));
        // next_seq is 2 (session_started + preamble); subscribe from far beyond it.
        let out = server.handle(msg(
            4,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(100),
            },
        ));
        assert_eq!(out.len(), 1, "response only — no historical notifications");
        match expect_result(&out) {
            Response::Subscribed { from_seq, .. } => assert_eq!(from_seq, Seq(100)),
            other => panic!("expected Subscribed, got {other:?}"),
        }

        let after = server.handle(msg(
            5,
            Request::Append {
                session: session.clone(),
                events: vec![metric_draft(2)],
            },
        ));
        assert_eq!(
            after.len(),
            2,
            "1 pushed notification + 1 response — streaming resumes normally"
        );
        match &after[0] {
            ServerMessage::Notification(_) => {}
            other => panic!("expected a notification first, got {other:?}"),
        }
    }

    /// Amendment 71cfefe, test `reads_on_an_unloaded_session_say_not_loaded`: pins spec §5.3's
    /// residency table. Create a session, then reopen the same on-disk database in a fresh
    /// `SessionStore`/`Server` (nothing resident) — `log/context`, `log/eventsBySeq`,
    /// `log/append`, and `log/export` must each answer `-32001`/`SessionErrorKind::NotLoaded`,
    /// NOT `Unknown`: `Unknown` would be a lie about a session `session/list` can still see,
    /// and would push a client into a speculative `session/resume` — which runs crash
    /// recovery, so a client auto-retrying a READ on `Unknown` would mutate the log it is
    /// trying to read. `session/list` and `log/events` are unaffected by residency and must
    /// still succeed unloaded. After `session/resume`, all four must succeed too.
    ///
    /// TDD: against the pre-amendment code (no `StoreError::NotLoaded`; `SessionStore::loaded`
    /// answers `UnknownSession` for a session that is on disk but not resident), this test
    /// fails RED: every one of the four reads answers `SessionErrorKind::Unknown` instead of
    /// `NotLoaded`.
    #[test]
    fn reads_on_an_unloaded_session_say_not_loaded() {
        let path = temp_db_path();
        let session = {
            let mut server =
                Server::new(SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap());
            server.handle(initialize(1));
            let session = expect_session_created(&mut server, 2);
            server.handle(msg(
                3,
                Request::Append {
                    session: session.clone(),
                    events: vec![preamble_draft(1)],
                },
            ));
            session
            // `server` (and its `SessionStore`) drop here — the session is on disk but not
            // loaded by any process.
        };

        let mut server =
            Server::new(SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap());
        server.handle(initialize(1));

        let not_loaded = ErrorData::Session {
            session: session.clone(),
            state: SessionErrorKind::NotLoaded,
        };

        let export_path = std::env::temp_dir().join(format!(
            "hephaestus-dispatch-notloaded-{}-{}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let export_path_str = export_path.to_string_lossy().to_string();

        let context_out = server.handle(msg(
            2,
            Request::GetContext {
                session: session.clone(),
            },
        ));
        assert_eq!(expect_error(&context_out), not_loaded, "log/context");

        let by_seq_out = server.handle(msg(
            3,
            Request::GetEventsBySeq {
                session: session.clone(),
                seqs: vec![Seq(0)],
            },
        ));
        assert_eq!(expect_error(&by_seq_out), not_loaded, "log/eventsBySeq");

        let append_out = server.handle(msg(
            4,
            Request::Append {
                session: session.clone(),
                events: vec![metric_draft(9)],
            },
        ));
        assert_eq!(expect_error(&append_out), not_loaded, "log/append");

        let export_out = server.handle(msg(
            5,
            Request::ExportJsonl {
                session: session.clone(),
                path: export_path_str.clone(),
            },
        ));
        assert_eq!(expect_error(&export_out), not_loaded, "log/export");

        // Unaffected by residency: still served straight from SQL.
        let list_out = server.handle(msg(
            6,
            Request::ListSessions {
                limit: 10,
                cwd: None,
            },
        ));
        match expect_result(&list_out) {
            Response::Sessions { sessions } => {
                assert!(sessions.iter().any(|s| s.id == session))
            }
            other => panic!("expected Sessions, got {other:?}"),
        }
        let events_out = server.handle(msg(
            7,
            Request::GetEvents {
                session: session.clone(),
                from_seq: Seq(0),
                limit: 100,
                kinds: None,
            },
        ));
        assert!(matches!(
            expect_result(&events_out),
            Response::Events { .. }
        ));

        // After `session/resume`, all four succeed.
        let resume_out = server.handle(msg(
            8,
            Request::ResumeSession {
                session: session.clone(),
            },
        ));
        assert!(matches!(
            expect_result(&resume_out),
            Response::SessionResumed { .. }
        ));

        let context_out = server.handle(msg(
            9,
            Request::GetContext {
                session: session.clone(),
            },
        ));
        assert!(matches!(
            expect_result(&context_out),
            Response::Context { .. }
        ));

        let by_seq_out = server.handle(msg(
            10,
            Request::GetEventsBySeq {
                session: session.clone(),
                seqs: vec![Seq(0)],
            },
        ));
        assert!(matches!(
            expect_result(&by_seq_out),
            Response::Events { .. }
        ));

        let append_out = server.handle(msg(
            11,
            Request::Append {
                session: session.clone(),
                events: vec![metric_draft(10)],
            },
        ));
        assert!(matches!(
            expect_result(&append_out),
            Response::Appended { .. }
        ));

        let export_out = server.handle(msg(
            12,
            Request::ExportJsonl {
                session: session.clone(),
                path: export_path_str,
            },
        ));
        assert!(matches!(
            expect_result(&export_out),
            Response::Exported { .. }
        ));
    }

    /// Task 1b test 5 — the queued gap: `StoreError::Poisoned`'s `Display` folds the cause in
    /// (`store::store_error` uses `err.to_string()`, not a generic per-variant message), but
    /// nothing pinned that the WIRE `RpcError.message` actually carries it, until now. Poisons
    /// a session with the same `PRAGMA query_only = ON` technique
    /// `store::tests::close_session_poisoning_requires_reload` uses in-module, then asserts the
    /// resulting message contains the underlying rusqlite cause text and `data` is
    /// `Session { state: Poisoned }`.
    #[test]
    fn poisoned_error_carries_the_cause_on_the_wire() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);

        server
            .store
            .conn_for_test()
            .execute_batch("PRAGMA query_only = ON;")
            .unwrap();

        let out = server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![preamble_draft(1)],
            },
        ));

        match &only_response(&out).outcome {
            Outcome::Error(e) => {
                assert_eq!(e.code, -32001);
                assert_eq!(
                    e.data,
                    Some(ErrorData::Session {
                        session: session.clone(),
                        state: SessionErrorKind::Poisoned,
                    })
                );
                assert!(
                    e.message.contains("sqlite error:"),
                    "expected the underlying rusqlite cause text folded into the wire message, \
                     got: {}",
                    e.message
                );
            }
            other => panic!("expected an error, got {other:?}"),
        }
    }
}
