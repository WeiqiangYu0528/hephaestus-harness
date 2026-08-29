//! The event envelope: session-scoped, sequenced, and split into the two families
//! (`Surface`, `Journal`) `EventLog` enforces invariants over.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::ids::{Seq, SessionId, StepId, Timestamp, TurnId};
use crate::journal::JournalEvent;
use crate::surface::SurfaceEvent;

/// One entry in a session's event log: a minted `Seq`, the session it belongs to, when it
/// happened, and its payload. `Seq` is never caller-chosen — only `EventLog` mints one, via
/// `append`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct Event {
    /// This event's position in the log.
    pub seq: Seq,
    /// The session this event belongs to.
    pub session: SessionId,
    /// When this event happened, supplied by the caller.
    pub at: Timestamp,
    /// The event's payload.
    pub body: EventBody,
}

impl Event {
    /// The wire discriminant of this event's payload.
    pub fn kind(&self) -> &'static str {
        self.body.kind()
    }

    /// `true` if this event's payload is a `SurfaceEvent`.
    pub fn is_surface(&self) -> bool {
        self.body.is_surface()
    }

    /// The surface payload, if this event's payload is a `SurfaceEvent`.
    pub fn surface(&self) -> Option<&SurfaceEvent> {
        self.body.as_surface()
    }

    /// The turn this event belongs to, when derivable.
    pub fn turn(&self) -> Option<TurnId> {
        self.body.turn()
    }

    /// The step this event belongs to, when it carries one.
    pub fn step(&self) -> Option<StepId> {
        self.body.step()
    }
}

/// An event's payload: either a model-visible surface event or a log-only journal event.
///
/// Externally tagged on purpose: a human reading a jsonl export sees at a glance which
/// lines touched the model.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum EventBody {
    /// An event from the closed set that put bytes in front of the model.
    Surface(SurfaceEvent),
    /// A log-only event; `project()` never reads it.
    Journal(JournalEvent),
}

impl EventBody {
    /// The wire discriminant of the inner event. Delegates to the inner enum.
    pub fn kind(&self) -> &'static str {
        match self {
            EventBody::Surface(s) => s.kind(),
            EventBody::Journal(j) => j.kind(),
        }
    }

    /// `true` if this is a `Surface` payload.
    pub fn is_surface(&self) -> bool {
        matches!(self, EventBody::Surface(_))
    }

    /// The inner surface event, if this is one.
    pub fn as_surface(&self) -> Option<&SurfaceEvent> {
        match self {
            EventBody::Surface(s) => Some(s),
            EventBody::Journal(_) => None,
        }
    }

    /// The inner journal event, if this is one.
    pub fn as_journal(&self) -> Option<&JournalEvent> {
        match self {
            EventBody::Journal(j) => Some(j),
            EventBody::Surface(_) => None,
        }
    }

    /// The turn this event belongs to, when derivable. For a surface event this is derived
    /// from `step().map(|s| s.turn)`.
    pub fn turn(&self) -> Option<TurnId> {
        match self {
            EventBody::Surface(s) => s.step().map(|step| step.turn),
            EventBody::Journal(j) => j.turn(),
        }
    }

    /// The step this event belongs to, when it carries one.
    pub fn step(&self) -> Option<StepId> {
        match self {
            EventBody::Surface(s) => s.step(),
            EventBody::Journal(j) => j.step(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::{ContentBlock, SystemPrompt};
    use crate::journal::JournalEvent;
    use crate::surface::{Preamble, UserMessage, UserOrigin};

    fn sample_surface_body() -> EventBody {
        EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
            step: StepId::new(2, 3),
            slot: 0,
            origin: UserOrigin::Human,
            content: vec![ContentBlock::text("hi")],
        }))
    }

    fn sample_journal_body() -> EventBody {
        EventBody::Journal(JournalEvent::StepStarted {
            step: StepId::new(2, 3),
        })
    }

    #[test]
    fn event_body_kind_delegates() {
        assert_eq!(sample_surface_body().kind(), "user_message");
        assert_eq!(sample_journal_body().kind(), "step_started");
    }

    #[test]
    fn event_body_is_surface() {
        assert!(sample_surface_body().is_surface());
        assert!(!sample_journal_body().is_surface());
    }

    #[test]
    fn event_body_as_surface_and_journal() {
        assert!(sample_surface_body().as_surface().is_some());
        assert!(sample_surface_body().as_journal().is_none());
        assert!(sample_journal_body().as_journal().is_some());
        assert!(sample_journal_body().as_surface().is_none());
    }

    #[test]
    fn event_body_turn_and_step_for_surface() {
        let body = sample_surface_body();
        assert_eq!(body.step(), Some(StepId::new(2, 3)));
        assert_eq!(body.turn(), Some(TurnId(2)));
    }

    #[test]
    fn event_body_turn_and_step_for_journal() {
        let body = sample_journal_body();
        assert_eq!(body.step(), Some(StepId::new(2, 3)));
        assert_eq!(body.turn(), Some(TurnId(2)));

        let no_step = EventBody::Journal(JournalEvent::SessionEnded {
            reason: crate::journal::SessionEndReason::Closed,
        });
        assert_eq!(no_step.step(), None);
        assert_eq!(no_step.turn(), None);
    }

    #[test]
    fn event_delegates_to_body() {
        let event = Event {
            seq: Seq(5),
            session: SessionId::new("s1"),
            at: Timestamp(1000),
            body: sample_surface_body(),
        };
        assert_eq!(event.kind(), "user_message");
        assert!(event.is_surface());
        assert!(event.surface().is_some());
        assert_eq!(event.step(), Some(StepId::new(2, 3)));
        assert_eq!(event.turn(), Some(TurnId(2)));
    }

    #[test]
    fn event_preamble_has_no_turn_or_step() {
        let event = Event {
            seq: Seq(0),
            session: SessionId::new("s1"),
            at: Timestamp(0),
            body: EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("sys".to_string()),
                tools: vec![],
            })),
        };
        assert_eq!(event.step(), None);
        assert_eq!(event.turn(), None);
    }

    #[test]
    fn event_body_is_externally_tagged() {
        let event = Event {
            seq: Seq(0),
            session: SessionId::new("s1"),
            at: Timestamp(0),
            body: sample_journal_body(),
        };
        let json = serde_json::to_string(&event).unwrap();
        assert!(
            json.contains(r#""body":{"journal":"#),
            "expected externally-tagged `journal` wrapper in {json}"
        );

        let round_tripped: Event = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, event);
    }

    #[test]
    fn event_rejects_unknown_fields() {
        let json = r#"{"seq":0,"session":"s1","at":0,"body":{"journal":{"type":"step_started","step":{"turn":0,"step":0}}},"extra":true}"#;
        assert!(serde_json::from_str::<Event>(json).is_err());
    }
}
