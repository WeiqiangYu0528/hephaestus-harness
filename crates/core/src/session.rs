//! Session-start authoring: the one `Preamble` per log (design.md 2.7, core spec §10).

use hephaestus_events::{EventBody, Preamble, Seq, SurfaceEvent, SystemPrompt};
use hephaestus_tools::Tool;

use crate::sink::{Clock, EventSink, SinkError};

/// Appends the session's one `Preamble`, built from `prompt` and `tools::snapshots(tools)`.
///
/// Fails loudly on a second call: this function does not pre-check whether a `Preamble`
/// already exists — [`EventSink::append`] (by way of the log's own append check) is the single
/// place that decides, and returns [`SinkError::Invariant`]`(`[`AppendError::PreambleAlreadyPresent`]`)`
/// when it does. Never papering over that here is what keeps "one `Preamble` per log" an
/// enforced invariant rather than a convention this function could accidentally violate.
///
/// [`AppendError::PreambleAlreadyPresent`]: hephaestus_events::AppendError::PreambleAlreadyPresent
pub fn author_preamble(
    sink: &mut dyn EventSink,
    clock: &dyn Clock,
    prompt: SystemPrompt,
    tools: &[Box<dyn Tool>],
) -> Result<Seq, SinkError> {
    let preamble = Preamble {
        system_prompt: prompt,
        tools: hephaestus_tools::snapshots(tools),
    };
    sink.append(
        clock.now(),
        EventBody::Surface(SurfaceEvent::Preamble(preamble)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_events::{AppendError, SessionId};
    use hephaestus_tools::catalog;

    use crate::sink::{FixedClock, MemorySink};

    // ---- 5: preamble_is_authored_once ----

    #[test]
    fn preamble_is_authored_once() {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        let clock = FixedClock::new(0);
        let tools = catalog();

        let first = author_preamble(&mut sink, &clock, SystemPrompt("first".to_string()), &tools);
        assert!(first.is_ok());

        let second = author_preamble(
            &mut sink,
            &clock,
            SystemPrompt("second".to_string()),
            &tools,
        );
        assert_eq!(
            second.unwrap_err(),
            SinkError::Invariant(AppendError::PreambleAlreadyPresent)
        );

        let preamble_count = sink
            .log()
            .surface_events()
            .filter(|(_, event)| matches!(event, SurfaceEvent::Preamble(_)))
            .count();
        assert_eq!(
            preamble_count, 1,
            "a failed second author_preamble must not leave a second Preamble in the log"
        );
    }

    // ---- 6: preamble_carries_the_catalog ----

    #[test]
    fn preamble_carries_the_catalog() {
        let mut sink = MemorySink::new(SessionId::new("s1"));
        let clock = FixedClock::new(0);
        let tools = catalog();

        let seq = author_preamble(
            &mut sink,
            &clock,
            SystemPrompt("prompt".to_string()),
            &tools,
        )
        .unwrap();

        let event = sink.log().get(seq).expect("appended event must be present");
        let preamble = match &event.body {
            EventBody::Surface(SurfaceEvent::Preamble(p)) => p,
            other => panic!("expected a Preamble event, got {other:?}"),
        };

        assert_eq!(preamble.tools, hephaestus_tools::snapshots(&catalog()));
    }
}
