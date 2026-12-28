//! The transport edge: frame codec, the single in-flight request slot, and the handshake
//! (plan Task 2; spec tui-crate.md §3.1–§3.2).
//!
//! Unlike `cli`'s `Connection`, a [`Client`] never blocks reading for an answer: decoded
//! frames are FED to [`Client::route`] (by the reader thread of Task 3, via the app-event
//! channel), and routing is a pure function over the slot state — no IO. The sanctioned
//! exceptions are [`Client::handshake`] and [`Client::fetch_models`] (protocol-amendments-
//! gui-plan.md Task 10), which run in that order before any thread exists (spec §3.2/§4.1:
//! one request, one response, nothing else can be on the wire) and therefore read the
//! transport directly, each exactly once.

use std::io::{BufRead, Write};

use hephaestus_protocol::{
    Capabilities, ClientMessage, JsonRpcResponse, JsonRpcVersion, ModelProfileView, Notification,
    Outcome, PROTOCOL_VERSION, Request, RequestId, Response, RpcError, ServerMessage,
};

/// The crate's error type — typed, never a panic (spec §3.2; the REPL's handshake panic is
/// recorded debt, cli spec §9, not an inheritance).
///
/// Defined here because the transport edge is where most failures originate; other modules
/// reuse it as `crate::client::TuiError`.
#[derive(Debug)]
pub enum TuiError {
    /// The transport failed underneath us.
    Io(std::io::Error),
    /// EOF on the read half while the handshake answer was still owed. (After the threads
    /// exist, EOF is `AppEvent::ServerClosed` — Task 3 — and never reaches this variant.)
    Disconnected,
    /// A line that does not decode as a `ServerMessage` (or is not UTF-8).
    BadFrame {
        /// The offending line, trailing newline trimmed (non-UTF-8 bytes rendered via
        /// `escape_ascii`, mirroring cli `connection.rs::read_one` — strict, never lossy).
        line: String,
        /// The decode failure, rendered.
        error: String,
    },
    /// A send was refused because a request is already outstanding — exactly one request in
    /// flight at a time (spec §3.1); queueing a submit is the app layer's job (plan Task 4).
    RequestInFlight {
        /// Wire method of the request occupying the slot.
        in_flight: &'static str,
        /// Wire method of the request that was refused.
        refused: &'static str,
    },
    /// Either of the two blocking pre-thread round trips — `initialize` or `models/list`
    /// (spec §3.2/§4.1, Task 10) — got anything other than its expected `Response` variant: an
    /// RPC error (e.g. a `-32002` version rejection renders as what it is), a stray id, a
    /// wrong response variant, or a notification before the answer.
    Handshake {
        /// What actually came back, rendered.
        detail: String,
    },
}

impl std::fmt::Display for TuiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TuiError::Io(e) => write!(f, "io error: {e}"),
            TuiError::Disconnected => write!(f, "server closed the connection"),
            TuiError::BadFrame { line, error } => {
                write!(f, "undecodable frame: {error} — line: {line}")
            }
            TuiError::RequestInFlight { in_flight, refused } => write!(
                f,
                "refused {refused}: {in_flight} is still in flight \
                 (one request at a time, tui-crate.md §3.1)"
            ),
            TuiError::Handshake { detail } => write!(f, "handshake failed: {detail}"),
        }
    }
}

impl std::error::Error for TuiError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            TuiError::Io(e) => Some(e),
            _ => None,
        }
    }
}

/// What the outstanding request's answer is for — the payload of spec §3.1's
/// `Option<(RequestId, Pending)>` slot ruling ("an `Option`, never a map").
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Pending {
    /// The wire method of the request occupying the slot (`Request::method()`).
    pub method: &'static str,
}

/// Everything the `initialize` reply carries that outlives the handshake. Spec §3.2: `run`
/// "seeds capabilities **and versions** from the reply", and spec §5.4 puts
/// `protocol P / schema S` **from the handshake** on the status bar — the far end of the
/// pipe may be any build, so the numbers on screen must be the SERVER's, not this build's
/// own constants. (Returning only `Capabilities` here was a plan gap: the versions were
/// discarded and the status bar fell back to the client constants.)
#[derive(Clone, PartialEq, Debug)]
pub struct Connected {
    /// What the server serves vs. advertises as `not_yet_served` (spec §4).
    pub capabilities: Capabilities,
    /// The protocol version the server answered with.
    pub protocol_version: u32,
    /// The on-disk event schema version the server writes.
    pub schema_version: u32,
    /// The server build's own version string.
    pub server_version: String,
    /// The daemon's project directory (gui.md §7.6, spec §4.6). The TUI keeps using its own
    /// process cwd for `session/create` and ignores this — it has a filesystem; the field
    /// exists for clients that do not (stage 5, e.g. the browser client). Kept here anyway,
    /// rather than dropped at the handshake, because a field no client reads is a field
    /// nothing pins (cli-crate.md §4.1's rule, applied to this crate too).
    pub workspace: Option<String>,
}

/// The classification of one decoded server frame — the result of [`Client::route`].
///
/// Pure data: no variant is ever silently dropped, and no frame shape panics (spec §3.1).
#[derive(Clone, PartialEq, Debug)]
pub enum Routed {
    /// A notification, passed through untouched in arrival order. `update` handles it
    /// identically on either side of a response — notifications-before-response (`log/append`;
    /// server spec §6.2) and response-before-notifications (`stream/subscribe` replay, and, as
    /// of concurrent-turns-plan.md Task 4/6, `turn/submit` itself: every serve-driven daemon
    /// threads turns now, so `Response::TurnSubmitted` answers at the turn's ACCEPTANCE and its
    /// own `stream/event`s — `TurnStarted` first, `TurnEnded` last — stream in afterward, the
    /// inverse of the old completion-time contract `turn/submit` used to be grouped with above)
    /// both land here unchanged (spec §3.1). `App::project_event` (tui-crate.md §15) is what
    /// reads `TurnStarted`/`TurnEnded` off this same unchanged path to track running state.
    Notification(Notification),
    /// The response matching the in-flight request. The slot is empty again; the app layer
    /// may dispatch its queued submit (spec §3.1).
    Reply {
        /// What the answer is for.
        pending: Pending,
        /// The server's own answer: result, or its typed RPC error.
        outcome: Result<Response, RpcError>,
    },
    /// A response whose id matches no outstanding request (or that carries no id at all) —
    /// a server bug or a crossed wire. Rendered as an error banner naming the stray id;
    /// never a panic, never dropped. The REPL's `desynchronized` poisoning does not carry
    /// over: the reader thread consumes every line as it arrives, so framing cannot go
    /// stale the same way (spec §3.1).
    Stray {
        /// The full stray response, for the banner.
        response: JsonRpcResponse,
    },
}

/// The client half of the wire: serializes requests under fresh sequential ids onto `W`,
/// owns the single in-flight slot, and classifies decoded frames (spec §3.1).
///
/// The write half is owned by the main thread alone — requests are sent from exactly one
/// place, so id minting needs no lock (spec §3.1).
pub struct Client<W: Write> {
    writer: W,
    /// Next id to mint. Starts at 1 and only ever increments — ids are sequential and never
    /// reused. 1: mirrors cli `connection.rs::Connection::new` ("ids start at 1") so both
    /// clients' wires read identically.
    next_id: u64,
    /// Spec §3.1's ruling verbatim: `Option<(RequestId, Pending)>`, never a map.
    pending: Option<(RequestId, Pending)>,
    /// The CONTROL requests outstanding alongside the slot — the one narrowing of §3.1,
    /// dated 2026-08-22 (see [`Client::send_control`]). A `Vec`, not a map: it holds at
    /// most a couple of entries at a time (an approval answer, an interrupt, a steer), and
    /// a linear scan over three elements is cheaper than a hash — the same reasoning that
    /// keeps `ChatLog`'s lookups linear.
    control: Vec<(RequestId, Pending)>,
}

impl<W: Write> Client<W> {
    /// Builds a client over `writer`. Ids start at 1 (see `next_id`); the slot starts empty.
    pub fn new(writer: W) -> Self {
        Client {
            writer,
            next_id: 1,
            pending: None,
            control: Vec::new(),
        }
    }

    /// The request currently occupying the in-flight slot, if any — for the status line and
    /// for the app layer's queue-or-refuse decision (spec §3.1).
    pub fn in_flight(&self) -> Option<&Pending> {
        self.pending.as_ref().map(|(_, pending)| pending)
    }

    /// Serializes `request` under a fresh id to one NDJSON line (line + `\n` + flush) and
    /// occupies the slot.
    ///
    /// While the slot is occupied the send is refused with
    /// [`TuiError::RequestInFlight`] and NOTHING is written — no bytes, no id minted
    /// (spec §3.1: the server's single-threaded `serve` loop documents the deadlock a
    /// pipelining client causes on OS pipe buffers).
    pub fn send(&mut self, request: Request) -> Result<RequestId, TuiError> {
        if let Some((_, pending)) = &self.pending {
            return Err(TuiError::RequestInFlight {
                in_flight: pending.method,
                refused: request.method(),
            });
        }
        let (id, method) = self.write_request(request)?;
        // Only a committed line burns an id and fills the slot.
        self.pending = Some((id.clone(), Pending { method }));
        Ok(id)
    }

    /// Serializes a CONTROL request — `approval/respond`, `turn/steer`, `turn/interrupt` —
    /// **bypassing the single in-flight slot** (§3.1 narrowed, 2026-08-22).
    ///
    /// Why this is not a violation of §3.1: that ruling rests on `transport.rs`'s
    /// documented precondition that a pipelining client deadlocks a single-threaded
    /// `serve`. server-crate.md §6.4.3 dissolves precondition 2 in as many words — *"the
    /// reader thread guarantees the client can never be blocked writing to us
    /// (transport.rs's old precondition 2 dissolves)"* — and §6.4.4 rules that dispatch
    /// **consumes control frames mid-turn** at the turn's seams while deferring everything
    /// else in arrival order. A control frame sent while `turn/submit` is outstanding is
    /// therefore not merely safe, it is the ONLY way the affordances work at all: an
    /// approval answer that waited for the slot would wait for the turn that is blocked on
    /// the approval (server spec §6.4.5a, §6.4.6's worked `bash date` sequence).
    ///
    /// The narrowing is deliberately minimal. Non-control requests keep the single-slot
    /// discipline: app state is simpler for it, and the server defers them mid-turn anyway,
    /// so pipelining them would buy latency the UI cannot use.
    ///
    /// Never refused — a control frame has no slot to be busy. On an IO error nothing is
    /// recorded and no id is burned, exactly as in [`Client::send`].
    pub fn send_control(&mut self, request: Request) -> Result<RequestId, TuiError> {
        let (id, method) = self.write_request(request)?;
        self.control.push((id.clone(), Pending { method }));
        Ok(id)
    }

    /// The shared write half of [`Client::send`] and [`Client::send_control`]: one NDJSON
    /// line (line + `\n` + flush) under a fresh id. The id is burned only once the line is
    /// committed, so a failed write leaves the sequence — and the caller's bookkeeping —
    /// untouched.
    fn write_request(&mut self, request: Request) -> Result<(RequestId, &'static str), TuiError> {
        let method = request.method();
        let id = RequestId::Number(self.next_id);
        let msg = ClientMessage {
            jsonrpc: JsonRpcVersion,
            id: Some(id.clone()),
            request,
        };
        // Same justification as cli `connection.rs::request`: every protocol type serializes
        // (serde_json maps are string-keyed; no non-serializable value can be constructed).
        let line = serde_json::to_string(&msg)
            .expect("ClientMessage built from valid Request values always serializes");
        self.writer
            .write_all(line.as_bytes())
            .map_err(TuiError::Io)?;
        self.writer.write_all(b"\n").map_err(TuiError::Io)?;
        self.writer.flush().map_err(TuiError::Io)?;
        self.next_id += 1;
        Ok((id, method))
    }

    /// The write half, by shared reference — enough to READ what has been written (a
    /// `Vec<u8>` transport in tests) and not enough to write: [`std::io::Write`] needs
    /// `&mut`, so no caller can inject a frame that bypassed id minting.
    pub fn writer(&self) -> &W {
        &self.writer
    }

    /// How many control requests are outstanding (see [`Client::send_control`]) — for
    /// tests and for anything that wants to know the wire is not idle.
    pub fn control_in_flight(&self) -> usize {
        self.control.len()
    }

    /// Classifies one decoded frame against the slot — a pure function, no IO (spec §3.1).
    ///
    /// A notification passes through untouched; the response matching the in-flight id
    /// empties the slot and yields the outcome; a response with an unknown or missing id is
    /// classified [`Routed::Stray`] and leaves the slot untouched.
    pub fn route(&mut self, message: ServerMessage) -> Routed {
        match message {
            ServerMessage::Notification(note) => Routed::Notification(note.notification),
            ServerMessage::Response(response) => {
                // The main slot first, then the control list (§3.1 narrowed, 2026-08-22 —
                // see `send_control`). A control answer may arrive WHILE the slot is
                // occupied by `turn/submit`; matching the list before falling through to
                // `Stray` is what keeps it from being rendered as a server bug.
                let matched_main = match &self.pending {
                    Some((want, _)) => response.id.as_ref() == Some(want),
                    None => false,
                };
                let pending = if matched_main {
                    self.pending.take().map(|(_, pending)| pending)
                } else {
                    self.control
                        .iter()
                        .position(|(want, _)| response.id.as_ref() == Some(want))
                        .map(|index| self.control.remove(index).1)
                };
                match pending {
                    Some(pending) => Routed::Reply {
                        pending,
                        outcome: match response.outcome {
                            Outcome::Result(r) => Ok(r),
                            Outcome::Error(e) => Err(e),
                        },
                    },
                    // Neither the slot nor the control list owns this id — and both were
                    // left exactly as they were.
                    None => Routed::Stray { response },
                }
            }
        }
    }

    /// Performs the one blocking `initialize` round-trip, BEFORE any thread exists
    /// (spec §3.2): sends `Request::Initialize` with this crate's identity and reads exactly
    /// one frame from `reader` for the answer.
    ///
    /// Returns the server's [`Connected`] — capabilities AND versions, spec §3.2's "seeds
    /// capabilities and versions from the reply" — on `Response::Initialized`; ANY
    /// unexpected reply — an RPC error (including a `-32002` version rejection), a wrong
    /// response variant, a stray id, or a notification — is [`TuiError::Handshake`], never a
    /// panic (spec §3.2: this crate is built for the skew case and does not inherit the
    /// REPL's recorded handshake-panic debt, cli spec §9).
    pub fn handshake<R: BufRead>(&mut self, reader: &mut R) -> Result<Connected, TuiError> {
        self.send(Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: format!("hephaestus-tui/{}", env!("CARGO_PKG_VERSION")),
        })?;
        let message = read_one_frame(reader)?;
        match self.route(message) {
            Routed::Reply {
                outcome:
                    Ok(Response::Initialized {
                        protocol_version,
                        server_version,
                        schema_version,
                        capabilities,
                        workspace,
                        // The TUI has a real filesystem of its own and serves no web bundle, so
                        // it has no use for `build_id` (batch G3, maintainer ruling
                        // 2026-08-30) -- discarded here rather than added to `Connected`, the
                        // same reason `Connected` never widened for a field a client legitimately
                        // does not need.
                        build_id: _,
                        suggested_check: _,
                    }),
                ..
            } => Ok(Connected {
                capabilities,
                protocol_version,
                schema_version,
                server_version,
                workspace,
            }),
            Routed::Reply {
                outcome: Ok(other), ..
            } => Err(TuiError::Handshake {
                detail: format!("unexpected response variant to initialize: {other:?}"),
            }),
            Routed::Reply {
                outcome: Err(error),
                ..
            } => Err(TuiError::Handshake {
                detail: format!("server rejected initialize: {error}"),
            }),
            Routed::Notification(note) => Err(TuiError::Handshake {
                detail: format!("a notification arrived before the initialize response: {note:?}"),
            }),
            Routed::Stray { response } => Err(TuiError::Handshake {
                detail: format!(
                    "a response with a stray id arrived instead of the initialize answer: {:?}",
                    response.id
                ),
            }),
        }
    }

    /// The second blocking pre-thread round trip (spec §4.1's Ruling D1; Task 10): sends
    /// `Request::ListModels {}` and reads exactly one frame from `reader`, expecting
    /// `Response::Models`. Called once, right after [`Client::handshake`] and before
    /// `App::entry` ever runs — `App::default_model` needs real roster data the first time it
    /// is asked, which is too early for the ordinary request/response loop. Same error
    /// discipline as `handshake`: any unexpected reply is [`TuiError::Handshake`], never a
    /// panic — this crate is built for the skew case throughout, not only at `initialize`.
    pub fn fetch_models<R: BufRead>(
        &mut self,
        reader: &mut R,
    ) -> Result<Vec<ModelProfileView>, TuiError> {
        self.send(Request::ListModels {})?;
        let message = read_one_frame(reader)?;
        match self.route(message) {
            Routed::Reply {
                outcome: Ok(Response::Models { models }),
                ..
            } => Ok(models),
            Routed::Reply {
                outcome: Ok(other), ..
            } => Err(TuiError::Handshake {
                detail: format!("unexpected response variant to models/list: {other:?}"),
            }),
            Routed::Reply {
                outcome: Err(error),
                ..
            } => Err(TuiError::Handshake {
                detail: format!("server rejected models/list: {error}"),
            }),
            Routed::Notification(note) => Err(TuiError::Handshake {
                detail: format!("a notification arrived before the models/list response: {note:?}"),
            }),
            Routed::Stray { response } => Err(TuiError::Handshake {
                detail: format!(
                    "a response with a stray id arrived instead of the models/list answer: {:?}",
                    response.id
                ),
            }),
        }
    }
}

/// Reads one NDJSON frame from `reader` — the sole blocking read in this module, reachable
/// only from [`Client::handshake`]/[`Client::fetch_models`] (spec §3.2/§4.1: before any thread
/// exists). Blank or whitespace-only lines are NDJSON filler, skipped not errored (mirrors cli
/// `connection.rs::read_one` and the server's `transport.rs` rule). Strict UTF-8, never
/// lossy.
fn read_one_frame<R: BufRead>(reader: &mut R) -> Result<ServerMessage, TuiError> {
    loop {
        let mut buf: Vec<u8> = Vec::new();
        let n = reader.read_until(b'\n', &mut buf).map_err(TuiError::Io)?;
        if n == 0 {
            return Err(TuiError::Disconnected);
        }
        let text = match String::from_utf8(buf) {
            Ok(text) => text,
            Err(e) => {
                let mut bytes = e.into_bytes();
                while matches!(bytes.last(), Some(b'\n' | b'\r')) {
                    bytes.pop();
                }
                return Err(TuiError::BadFrame {
                    line: bytes.escape_ascii().to_string(),
                    error: "line is not valid UTF-8".to_string(),
                });
            }
        };
        let text = text.trim_end_matches(['\n', '\r']);
        if text.trim().is_empty() {
            // NDJSON filler, not a frame — keep reading.
            continue;
        }
        return match serde_json::from_str::<ServerMessage>(text) {
            Ok(message) => Ok(message),
            Err(e) => Err(TuiError::BadFrame {
                line: text.to_string(),
                error: e.to_string(),
            }),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_events::{Seq, SessionId};
    use hephaestus_protocol::Capability;
    use serde_json::json;

    /// Decodes a canned JSON value exactly as the wire would deliver it.
    fn frame(value: serde_json::Value) -> ServerMessage {
        serde_json::from_value(value).expect("canned frame decodes as a ServerMessage")
    }

    fn list_sessions() -> Request {
        Request::ListSessions {
            // 50: the REPL's session/list default (cli repl.rs `Sessions` arm).
            limit: 50,
            cwd: None,
            hidden: hephaestus_protocol::HiddenFilter::Exclude,
        }
    }

    /// A canned `stream/event` notification carrying a `turn_started` journal event at `seq`
    /// (arbitrary fixture seqs; the shape is the wire shape from protocol rpc.rs).
    fn event_notification(seq: u64) -> serde_json::Value {
        json!({
            "jsonrpc": "2.0",
            "method": "stream/event",
            "params": {
                "session": "s1",
                "event": {
                    "seq": seq,
                    "session": "s1",
                    "at": 0,
                    "body": {"journal": {"type": "turn_started", "turn": 0,
                                          "trigger": "user_input"}}
                }
            }
        })
    }

    /// Extracts the notification's event seq, asserting the frame passed through untouched.
    fn notified_seq(routed: Routed) -> u64 {
        match routed {
            Routed::Notification(Notification::Event { session, event }) => {
                assert_eq!(session, SessionId::new("s1"));
                event.seq.0
            }
            other => panic!("expected a passed-through Event notification, got {other:?}"),
        }
    }

    // Plan Task 2 test (1).
    #[test]
    fn send_while_slot_occupied_is_refused_and_nothing_is_written() {
        let mut client = Client::new(Vec::new());
        client
            .send(list_sessions())
            .expect("first send fills the empty slot");
        let written = client.writer.len();

        let err = client
            .send(list_sessions())
            .expect_err("a second send while the slot is occupied must be refused");
        match err {
            TuiError::RequestInFlight { in_flight, refused } => {
                assert_eq!(in_flight, "session/list");
                assert_eq!(refused, "session/list");
            }
            other => panic!("expected RequestInFlight, got {other:?}"),
        }
        assert_eq!(
            client.writer.len(),
            written,
            "a refused send writes NOTHING"
        );
        assert!(client.in_flight().is_some(), "the slot is still occupied");
    }

    // THE CONTROL PATH (spec §3.1 narrowed, 2026-08-22; server-crate.md §6.4.3–§6.4.4):
    // a control frame is never refused, and it never touches the slot — which is the whole
    // point, because the slot is occupied by the very `turn/submit` it is answering.
    #[test]
    fn send_control_bypasses_the_occupied_slot_and_writes_its_frame() {
        let mut client = Client::new(Vec::new());
        client
            .send(Request::SubmitTurn {
                session: SessionId::new("s1"),
                content: vec![hephaestus_events::ContentBlock::text("run date")],
                effort: None,
                checks: None,
                skills: vec![],
            })
            .expect("the submit fills the empty slot");
        let written = client.writer.len();

        let id = client
            .send_control(Request::ApprovalResponse {
                approval: hephaestus_protocol::ApprovalId(0),
                decision: hephaestus_events::ApprovalDecision::AllowOnce,
            })
            .expect("a control frame is never refused");
        assert_eq!(id, RequestId::Number(2), "ids stay one sequence, shared");
        assert!(
            client.writer.len() > written,
            "the control frame must actually reach the wire"
        );
        assert_eq!(
            client.in_flight().map(|p| p.method),
            Some("turn/submit"),
            "the main slot is untouched"
        );
        assert_eq!(client.control_in_flight(), 1);

        // And the ordinary discipline is unchanged: a NON-control send is still refused.
        let err = client
            .send(list_sessions())
            .expect_err("non-control requests keep the single-slot discipline");
        assert!(matches!(err, TuiError::RequestInFlight { .. }), "{err:?}");
    }

    // `route` matches the main slot OR the control list before falling to `Stray` — and a
    // control answer that arrives WHILE the slot is occupied resolves to its own `Pending`,
    // leaving the slot exactly as it was.
    #[test]
    fn route_resolves_a_control_answer_while_the_main_slot_is_occupied() {
        let mut client = Client::new(Vec::new());
        client
            .send(Request::SubmitTurn {
                session: SessionId::new("s1"),
                content: vec![hephaestus_events::ContentBlock::text("run date")],
                effort: None,
                checks: None,
                skills: vec![],
            })
            .expect("id 1: the submit");
        client
            .send_control(Request::Interrupt {
                session: SessionId::new("s1"),
            })
            .expect("id 2: the interrupt");

        // The control answer arrives FIRST (the interrupt is acked at the seam; the turn's
        // own response comes after it aborts — server spec §6.4.5c).
        let routed = client.route(frame(json!({
            "jsonrpc": "2.0", "id": 2,
            "result": {"type": "interrupted", "session": "s1"}
        })));
        match routed {
            Routed::Reply { pending, outcome } => {
                assert_eq!(pending.method, "turn/interrupt");
                assert!(
                    matches!(outcome, Ok(Response::Interrupted { .. })),
                    "{outcome:?}"
                );
            }
            other => panic!("a control answer must NOT be a stray: {other:?}"),
        }
        assert_eq!(client.control_in_flight(), 0);
        assert_eq!(
            client.in_flight().map(|p| p.method),
            Some("turn/submit"),
            "the slot survived its control detour"
        );

        // Then the turn's own answer, on the slot, as always.
        let routed = client.route(frame(json!({
            "jsonrpc": "2.0", "id": 1,
            "result": {"type": "turn_submitted", "session": "s1", "turn": 0,
                       "reason": "aborted"}
        })));
        assert!(matches!(routed, Routed::Reply { pending, .. } if pending.method == "turn/submit"),);
        assert!(client.in_flight().is_none());
    }

    // An id belonging to NEITHER the slot nor the control list is still a stray, and both
    // are left untouched — the narrowing did not soften the honesty rule.
    #[test]
    fn an_unknown_id_is_still_a_stray_with_both_registers_untouched() {
        let mut client = Client::new(Vec::new());
        client.send(list_sessions()).expect("id 1");
        client
            .send_control(Request::Interrupt {
                session: SessionId::new("s1"),
            })
            .expect("id 2");
        let routed = client.route(frame(json!({
            "jsonrpc": "2.0", "id": 99,
            "result": {"type": "interrupted", "session": "s1"}
        })));
        assert!(matches!(routed, Routed::Stray { .. }), "{routed:?}");
        assert!(client.in_flight().is_some());
        assert_eq!(client.control_in_flight(), 1);
    }

    // Plan Task 2 test (2), shape one: notifications-then-response (`log/append` — server
    // spec §6.2 emits the resulting notifications first, the correlated response after).
    #[test]
    fn notifications_then_response_pass_through_in_arrival_order() {
        let mut client = Client::new(Vec::new());
        client
            .send(Request::Append {
                session: SessionId::new("s1"),
                events: Vec::new(),
            })
            .expect("send fills the slot");

        assert_eq!(notified_seq(client.route(frame(event_notification(5)))), 5);
        assert!(
            client.in_flight().is_some(),
            "a notification leaves the slot untouched"
        );
        assert_eq!(notified_seq(client.route(frame(event_notification(6)))), 6);

        let routed = client.route(frame(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {"type": "appended", "session": "s1", "seqs": [5, 6], "next_seq": 7}
        })));
        match routed {
            Routed::Reply { pending, outcome } => {
                assert_eq!(pending.method, "log/append");
                assert!(matches!(outcome, Ok(Response::Appended { .. })));
            }
            other => panic!("expected the matching Reply, got {other:?}"),
        }
        assert!(
            client.in_flight().is_none(),
            "the response empties the slot"
        );
    }

    // Plan Task 2 test (2), shape two: response-then-notifications (`stream/subscribe`
    // answers `subscribed` first and replays historical events after — spec §3.1).
    #[test]
    fn response_then_notifications_replay_shape_passes_through() {
        let mut client = Client::new(Vec::new());
        client
            .send(Request::Subscribe {
                session: SessionId::new("s1"),
                from_seq: Seq(0),
            })
            .expect("send fills the slot");

        let routed = client.route(frame(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {"type": "subscribed", "session": "s1", "from_seq": 0}
        })));
        assert!(
            matches!(
                &routed,
                Routed::Reply { pending, outcome: Ok(Response::Subscribed { .. }) }
                    if pending.method == "stream/subscribe"
            ),
            "expected the Subscribed reply, got {routed:?}"
        );
        assert!(client.in_flight().is_none());

        // The replay arrives after the response, while the slot is empty — still untouched
        // passthrough in arrival order.
        assert_eq!(notified_seq(client.route(frame(event_notification(0)))), 0);
        assert_eq!(notified_seq(client.route(frame(event_notification(1)))), 1);
    }

    // Plan Task 2 test (3).
    #[test]
    fn stray_response_id_is_classified_not_a_panic() {
        // While idle: any response is stray.
        let mut client = Client::new(Vec::new());
        let routed = client.route(frame(json!({
            "jsonrpc": "2.0",
            "id": 7,
            "result": {"type": "unsubscribed", "session": "s1"}
        })));
        match routed {
            Routed::Stray { response } => {
                assert_eq!(response.id, Some(RequestId::Number(7)));
            }
            other => panic!("expected Stray, got {other:?}"),
        }

        // While a request is outstanding: a wrong id is stray and the slot stays occupied.
        client.send(list_sessions()).expect("send fills the slot");
        let routed = client.route(frame(json!({
            "jsonrpc": "2.0",
            "id": 99,
            "result": {"type": "unsubscribed", "session": "s1"}
        })));
        assert!(matches!(routed, Routed::Stray { .. }));
        assert!(
            client.in_flight().is_some(),
            "a stray response leaves the slot untouched"
        );

        // An id-less (undirected) response is stray too — never a panic, never dropped.
        let routed = client.route(frame(json!({
            "jsonrpc": "2.0",
            "id": null,
            "error": {"code": -32700, "message": "parse error"}
        })));
        assert!(matches!(
            routed,
            Routed::Stray {
                response: JsonRpcResponse { id: None, .. }
            }
        ));
    }

    // Plan Task 2 test (4).
    #[test]
    fn ids_mint_sequentially_and_a_refused_send_burns_no_id() {
        fn reply(id: u64) -> serde_json::Value {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"type": "sessions", "sessions": []}
            })
        }

        let mut client = Client::new(Vec::new());
        let first = client.send(list_sessions()).expect("send 1");
        assert_eq!(first, RequestId::Number(1));

        // A refused send must not mint (and so never burn or reuse) an id.
        client
            .send(list_sessions())
            .expect_err("slot occupied — refused");

        assert!(matches!(
            client.route(frame(reply(1))),
            Routed::Reply { .. }
        ));
        let second = client.send(list_sessions()).expect("send 2");
        assert_eq!(second, RequestId::Number(2), "sequential, nothing skipped");

        assert!(matches!(
            client.route(frame(reply(2))),
            Routed::Reply { .. }
        ));
        let third = client.send(list_sessions()).expect("send 3");
        assert_eq!(third, RequestId::Number(3), "never reused");
    }

    // Plan Task 2 test (5).
    #[test]
    fn handshake_error_reply_is_a_typed_error_not_a_panic() {
        // A canned -32002 version rejection — the skew case spec §3.2 is built for.
        let reply = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "error": {"code": -32002, "message": "protocol version mismatch"}
        });
        let mut reader = std::io::Cursor::new(format!("{reply}\n").into_bytes());
        let mut client = Client::new(Vec::new());
        let err = client
            .handshake(&mut reader)
            .expect_err("an error reply must be Err, not a panic");
        match err {
            TuiError::Handshake { detail } => {
                assert!(detail.contains("-32002"), "detail names the code: {detail}");
            }
            other => panic!("expected TuiError::Handshake, got {other:?}"),
        }

        // ANY unexpected reply: a wrong response variant is Handshake too.
        let reply = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {"type": "sessions", "sessions": []}
        });
        let mut reader = std::io::Cursor::new(format!("{reply}\n").into_bytes());
        let mut client = Client::new(Vec::new());
        assert!(matches!(
            client.handshake(&mut reader),
            Err(TuiError::Handshake { .. })
        ));
    }

    #[test]
    fn handshake_returns_capabilities_and_versions_and_writes_the_initialize_line() {
        // Versions deliberately different from this build's own `PROTOCOL_VERSION`/
        // `SCHEMA_VERSION` constants: the returned numbers must be the SERVER's, straight
        // from the reply (spec §3.2/§5.4 "from the handshake").
        let reply = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "type": "initialized",
                "protocol_version": 7,
                "server_version": "9.9.9-skew",
                "schema_version": 9,
                "capabilities": {"served": ["sessions"], "not_yet_served": ["steering"]}
            }
        });
        // Leading blank line: NDJSON filler, skipped not errored.
        let mut reader = std::io::Cursor::new(format!("\n{reply}\n").into_bytes());
        let mut client = Client::new(Vec::new());
        let connected = client
            .handshake(&mut reader)
            .expect("an Initialized reply succeeds");
        assert!(connected.capabilities.serves(Capability::Sessions));
        assert!(!connected.capabilities.serves(Capability::Steering));
        assert_eq!(
            connected.protocol_version, 7,
            "the server's number, not ours"
        );
        assert_eq!(connected.schema_version, 9, "the server's number, not ours");
        assert_eq!(connected.server_version, "9.9.9-skew");
        assert!(client.in_flight().is_none(), "the reply empties the slot");

        let line: serde_json::Value = serde_json::from_slice(
            client
                .writer
                .split(|b| *b == b'\n')
                .next()
                .expect("one line was written"),
        )
        .expect("the written line is one JSON value");
        assert_eq!(line["jsonrpc"], "2.0");
        assert_eq!(line["id"], 1);
        assert_eq!(line["method"], "initialize");
        assert_eq!(line["params"]["protocol_version"], PROTOCOL_VERSION);
        assert_eq!(
            line["params"]["client"],
            format!("hephaestus-tui/{}", env!("CARGO_PKG_VERSION"))
        );
    }
}
