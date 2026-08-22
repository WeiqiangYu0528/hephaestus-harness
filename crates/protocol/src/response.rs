//! `Response`: the server's success payloads (docs/design/server-crate.md §5.5).

use serde::{Deserialize, Serialize};

use hephaestus_events::{
    Event, ParentLink, Seq, SessionId, SteerChannel, SteerItemId, StepId, Timestamp, ToolCallId,
    TurnEndReason, TurnId,
};

use crate::rpc::{ApprovalId, Capabilities};
use crate::view::ContextView;

/// Server → client success payload, nested under `Outcome::Result`.
///
/// Internally tagged (`tag = "type"`) per Global Constraint 14 — an "alternative of one
/// concept" enum, unlike `Request`/`Notification`'s JSON-RPC method/params shape.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    /// Answers `initialize`.
    Initialized {
        /// The protocol version this build serves.
        protocol_version: u32,
        /// This build's version string.
        server_version: String,
        /// The on-disk event schema version this build writes.
        schema_version: u32,
        /// What this build serves.
        capabilities: Capabilities,
    },
    /// Answers `session/create`.
    SessionCreated {
        /// The newly created session's summary. Carries the WHOLE summary — not just
        /// `session`/`next_seq` — because a client that just created a session needs
        /// `last_turn` before it can append, and a second round trip to learn it would
        /// reintroduce exactly the cost this field removes.
        summary: SessionSummary,
    },
    /// Answers `session/resume`.
    SessionResumed {
        /// The resumed session's summary, for the same reason `SessionCreated` carries one.
        summary: SessionSummary,
        /// What crash recovery appended while reopening this session.
        repaired: Vec<RepairAction>,
    },
    /// Answers `session/list`.
    Sessions {
        /// The matching sessions.
        sessions: Vec<SessionSummary>,
    },
    /// Answers `session/close`.
    SessionClosed {
        /// The closed session.
        session: SessionId,
    },
    /// Answers `log/append`.
    Appended {
        /// The session appended to.
        session: SessionId,
        /// The `Seq`s minted for the appended events, in order.
        seqs: Vec<Seq>,
        /// The `Seq` the next append will mint.
        next_seq: Seq,
    },
    /// Answers `log/events` and `log/eventsBySeq`.
    Events {
        /// The events returned.
        events: Vec<Event>,
        /// The `Seq` the next append will mint.
        next_seq: Seq,
    },
    /// Answers `log/context`.
    Context {
        /// The model-visible projection.
        context: ContextView,
    },
    /// Answers `stream/subscribe`.
    Subscribed {
        /// The session subscribed to.
        session: SessionId,
        /// Replay begins from this `Seq`.
        from_seq: Seq,
    },
    /// Answers `stream/unsubscribe`.
    Unsubscribed {
        /// The session unsubscribed from.
        session: SessionId,
    },
    /// Answers `log/export`.
    Exported {
        /// Where the export was written.
        path: String,
        /// The number of events exported.
        events: u64,
    },
    /// Answers `turn/submit` (core-crate-plan.md Task 10). No wire shape for this existed
    /// before `core` landed — `TurnStarted`/`TurnEnded` are already on the log by the time this
    /// answers, so a client that wants the detail reads it back off the stream/log rather than
    /// this response carrying a second copy.
    TurnSubmitted {
        /// The session the turn ran against.
        session: SessionId,
        /// The turn that ran.
        turn: TurnId,
        /// How the turn ended.
        reason: TurnEndReason,
    },
    /// Answers `turn/steer` (docs/design/server-crate.md §6.4.7). Deliberately thin — the
    /// durable evidence (`SteeringEnqueued`, then the drained `UserMessage`) travels on the
    /// event stream, not in a second copy here; this only correlates the request with the
    /// minted item.
    Steered {
        /// The session that was steered.
        session: SessionId,
        /// The steering item the server enqueued (minted by `core`'s durable enqueue path).
        item: SteerItemId,
        /// The channel the item was enqueued on.
        channel: SteerChannel,
    },
    /// Answers `turn/interrupt` (docs/design/server-crate.md §6.4.7). Thin for the same
    /// reason: the turn's actual close — `TurnEnded { reason: Aborted }` — is a stream event,
    /// and `turn/submit`'s own response reports the aborted reason.
    Interrupted {
        /// The session whose running turn will abort at the next step boundary.
        session: SessionId,
    },
    /// Answers `approval/respond` (docs/design/server-crate.md §6.4.7). Thin: the decision
    /// itself lands durably as `ApprovalDecided` on the stream; this only acknowledges that
    /// the response was matched to the pending request.
    ApprovalRecorded {
        /// The approval that was answered.
        approval: ApprovalId,
    },
}

/// A summary of one session, as returned by `session/list`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct SessionSummary {
    /// The session's id.
    pub id: SessionId,
    /// The working directory the session runs in.
    pub cwd: String,
    /// The model the session started with.
    pub model: String,
    /// When the session was created.
    pub created_at: Timestamp,
    /// When the session was last appended to.
    pub updated_at: Timestamp,
    /// The `Seq` the next append will mint.
    pub next_seq: Seq,
    /// Whether the session is closed.
    pub closed: bool,
    /// Child-session link (docs/design.md 2.9), if this session was spawned from another.
    pub parent: Option<ParentLink>,
    /// Set when this session began as a fork of another, rather than a fresh spawn.
    pub forked_from: Option<ParentLink>,
    /// Highest turn opened; `None` before the first `TurnStarted`.
    pub last_turn: Option<TurnId>,
    /// Highest step opened; `None` before the first `StepStarted`. Distinct from `last_turn`
    /// because a turn can be open with no step in it yet.
    pub last_step: Option<StepId>,
}

/// What crash recovery appended, so a UI can report what it healed (spec §4).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "repair", rename_all = "snake_case")]
pub enum RepairAction {
    /// A synthetic `ToolResult` was appended for a call that never answered.
    SyntheticResult {
        /// The call that was answered synthetically.
        call: ToolCallId,
        /// The `Seq` of the synthetic result.
        seq: Seq,
    },
    /// Case (b): the call was declared by an `AssistantMessage` and never dispatched — two
    /// appends. Distinct from `SyntheticResult` because the operator-visible difference is
    /// real: "the tool ran and we lost the result" vs "the tool never started".
    UndispatchedCall {
        /// The call that was declared but never dispatched.
        call: ToolCallId,
        /// The `Seq` of the synthetic `ToolCallSkipped`.
        skip_seq: Seq,
        /// The `Seq` of the synthetic `ToolResult`.
        result_seq: Seq,
    },
    /// A `TurnEnded { reason: Interrupted }` was appended for a turn the process died mid-way
    /// through.
    TurnInterrupted {
        /// The turn that was marked interrupted.
        turn: TurnId,
        /// The `Seq` of the `TurnEnded` event.
        seq: Seq,
    },
}

#[cfg(test)]
mod tests {
    use hephaestus_events::{EventBody, JournalEvent, SessionEndReason};

    use super::*;
    use crate::rpc::Capabilities;

    fn sample_event() -> Event {
        Event {
            seq: Seq(0),
            session: SessionId::new("s1"),
            at: Timestamp(0),
            body: EventBody::Journal(JournalEvent::SessionEnded {
                reason: SessionEndReason::Closed,
            }),
        }
    }

    fn sample_context() -> ContextView {
        ContextView {
            system_prompt: None,
            tools: vec![],
            nodes: vec![],
            replace_generation: 0,
        }
    }

    fn sample_session_summary() -> SessionSummary {
        SessionSummary {
            id: SessionId::new("s1"),
            cwd: "/repo".to_string(),
            model: "claude".to_string(),
            created_at: Timestamp(0),
            updated_at: Timestamp(1),
            next_seq: Seq(2),
            closed: false,
            parent: None,
            forked_from: None,
            last_turn: Some(TurnId(1)),
            last_step: Some(StepId::new(1, 0)),
        }
    }

    /// One value of every `Response` variant, in declaration order.
    fn all_variants() -> Vec<Response> {
        vec![
            Response::Initialized {
                protocol_version: 0,
                server_version: "0.1.0".to_string(),
                schema_version: 0,
                capabilities: Capabilities::v1_without_loop(),
            },
            Response::SessionCreated {
                summary: sample_session_summary(),
            },
            Response::SessionResumed {
                summary: sample_session_summary(),
                repaired: vec![RepairAction::TurnInterrupted {
                    turn: TurnId(0),
                    seq: Seq(4),
                }],
            },
            Response::Sessions {
                sessions: vec![sample_session_summary()],
            },
            Response::SessionClosed {
                session: SessionId::new("s1"),
            },
            Response::Appended {
                session: SessionId::new("s1"),
                seqs: vec![Seq(0), Seq(1)],
                next_seq: Seq(2),
            },
            Response::Events {
                events: vec![sample_event()],
                next_seq: Seq(1),
            },
            Response::Context {
                context: sample_context(),
            },
            Response::Subscribed {
                session: SessionId::new("s1"),
                from_seq: Seq(0),
            },
            Response::Unsubscribed {
                session: SessionId::new("s1"),
            },
            Response::Exported {
                path: "/tmp/out.jsonl".to_string(),
                events: 10,
            },
            Response::TurnSubmitted {
                session: SessionId::new("s1"),
                turn: TurnId(0),
                reason: TurnEndReason::Completed,
            },
            Response::Steered {
                session: SessionId::new("s1"),
                item: SteerItemId::new("steer-0"),
                channel: SteerChannel::Steer,
            },
            Response::Interrupted {
                session: SessionId::new("s1"),
            },
            Response::ApprovalRecorded {
                approval: ApprovalId(3),
            },
        ]
    }

    #[test]
    fn every_response_variant_round_trips() {
        let variants = all_variants();
        assert_eq!(variants.len(), 15, "Response has 15 variants");
        let json = serde_json::to_string(&variants).unwrap();
        let round_tripped: Vec<Response> = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, variants);
    }

    #[test]
    fn repair_actions_round_trip() {
        let actions = vec![
            RepairAction::SyntheticResult {
                call: ToolCallId::new("t1"),
                seq: Seq(3),
            },
            RepairAction::UndispatchedCall {
                call: ToolCallId::new("t2"),
                skip_seq: Seq(4),
                result_seq: Seq(5),
            },
            RepairAction::TurnInterrupted {
                turn: TurnId(2),
                seq: Seq(9),
            },
        ];
        let expected_tags = ["synthetic_result", "undispatched_call", "turn_interrupted"];
        for (action, expected_tag) in actions.iter().zip(expected_tags) {
            let value = serde_json::to_value(action).unwrap();
            assert_eq!(
                value.get("repair").and_then(|v| v.as_str()),
                Some(expected_tag),
                "expected `repair`: {expected_tag:?} in {value}"
            );
        }
        let json = serde_json::to_string(&actions).unwrap();
        let round_tripped: Vec<RepairAction> = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, actions);
    }

    /// A round-trip test is satisfied by any self-consistent encoding — it would not catch a
    /// rename of the `"type"` tag values. These are wire format (`docs/design/
    /// server-crate.md` §5.5), so pin the literal strings.
    #[test]
    fn response_tag_values_are_pinned() {
        let expected_tags = [
            "initialized",
            "session_created",
            "session_resumed",
            "sessions",
            "session_closed",
            "appended",
            "events",
            "context",
            "subscribed",
            "unsubscribed",
            "exported",
            "turn_submitted",
            "steered",
            "interrupted",
            "approval_recorded",
        ];
        let variants = all_variants();
        assert_eq!(variants.len(), expected_tags.len());
        for (response, expected_tag) in variants.iter().zip(expected_tags) {
            let value = serde_json::to_value(response).unwrap();
            assert_eq!(
                value.get("type").and_then(|v| v.as_str()),
                Some(expected_tag),
                "expected `type`: {expected_tag:?} in {value}"
            );
        }
    }

    /// Server-split-plan Task 1: the three control-frame answer shapes (spec §6.4.7's delta
    /// table), pinned field-by-field on the wire — tag AND member names — not just via the
    /// self-consistent round trip above. These are dormant until the §6.4 dispatch paths land
    /// (Tasks 7–10), so this test is the only thing holding their wire shape until then.
    #[test]
    fn control_response_wire_shapes_are_pinned() {
        let steered = serde_json::to_value(Response::Steered {
            session: SessionId::new("s1"),
            item: SteerItemId::new("steer-0"),
            channel: SteerChannel::Steer,
        })
        .unwrap();
        assert_eq!(
            steered,
            serde_json::json!({
                "type": "steered",
                "session": "s1",
                "item": "steer-0",
                "channel": "steer",
            })
        );

        let interrupted = serde_json::to_value(Response::Interrupted {
            session: SessionId::new("s1"),
        })
        .unwrap();
        assert_eq!(
            interrupted,
            serde_json::json!({ "type": "interrupted", "session": "s1" })
        );

        let recorded = serde_json::to_value(Response::ApprovalRecorded {
            approval: ApprovalId(3),
        })
        .unwrap();
        assert_eq!(
            recorded,
            serde_json::json!({ "type": "approval_recorded", "approval": 3 })
        );
    }

    /// Test 7 (brief): `SessionSummary` serializes `last_turn`/`last_step` (both the `None`
    /// and populated cases), and `SessionCreated`/`SessionResumed` now carry `"summary"` —
    /// the wire-shape change that eliminates the client's second round trip.
    #[test]
    fn summary_wire_pins() {
        let empty = SessionSummary {
            last_turn: None,
            last_step: None,
            ..sample_session_summary()
        };
        let json = serde_json::to_value(&empty).unwrap();
        assert_eq!(
            json.get("last_turn"),
            Some(&serde_json::Value::Null),
            "expected null last_turn in {json}"
        );
        assert_eq!(
            json.get("last_step"),
            Some(&serde_json::Value::Null),
            "expected null last_step in {json}"
        );

        let populated = SessionSummary {
            last_turn: Some(TurnId(3)),
            last_step: Some(StepId::new(3, 1)),
            ..sample_session_summary()
        };
        let json = serde_json::to_value(&populated).unwrap();
        assert_eq!(
            json.get("last_turn").and_then(|v| v.as_u64()),
            Some(3),
            "expected last_turn: 3 in {json}"
        );
        assert_eq!(
            json.get("last_step").cloned(),
            Some(serde_json::to_value(StepId::new(3, 1)).unwrap()),
            "expected last_step: StepId(3, 1) in {json}"
        );

        let created = Response::SessionCreated {
            summary: sample_session_summary(),
        };
        let created_json = serde_json::to_value(&created).unwrap();
        assert!(
            created_json.get("summary").is_some(),
            "SessionCreated must carry `summary`: {created_json}"
        );

        let resumed = Response::SessionResumed {
            summary: sample_session_summary(),
            repaired: vec![],
        };
        let resumed_json = serde_json::to_value(&resumed).unwrap();
        assert!(
            resumed_json.get("summary").is_some(),
            "SessionResumed must carry `summary`: {resumed_json}"
        );
    }
}
