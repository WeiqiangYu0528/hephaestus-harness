//! The REPL loop: read a line, parse, act, render (docs/design/cli-crate.md §6-§8).
//!
//! `run` and `handshake` are both generic over `BufRead`/`Write` (Global Constraint 10) — the
//! same code drives real `std::io::pipe()` pairs in `main` and a scripted `Cursor`/`Vec<u8>`
//! pair in tests, in-process, with no server at all for the inline tests below and a real
//! `Server` on real pipes for `tests/end_to_end.rs`.

use std::io::{BufRead, Write};

use hephaestus_events::{BlobHash, ContentBlock, Seq, SessionEndReason, SessionId, Timestamp};
use hephaestus_protocol::{
    Capabilities, Capability, Notification, Outcome, Request, Response, ServerMessage,
};

use crate::command::{self, Command};
use crate::connection::{ClientError, Connection};
use crate::render::{self, ERR};
use crate::session::{self, Clock, ReplState};

/// Performs the `initialize` handshake: sends `Request::Initialize` under this build's own
/// `PROTOCOL_VERSION`, prints the connect banner and the served/not-yet-served capability
/// split to `output` (docs/design/cli-crate.md §8's worked example), and returns what the
/// server advertised so `main` can build the `ReplState` `run` needs.
pub fn handshake<R: BufRead, W: Write>(
    conn: &mut Connection<R, W>,
    output: &mut dyn Write,
) -> Result<Capabilities, ClientError> {
    let outcome = conn.request(
        Request::Initialize {
            protocol_version: hephaestus_protocol::PROTOCOL_VERSION,
            client: format!("hephaestus-cli/{}", env!("CARGO_PKG_VERSION")),
        },
        output,
        &mut |note, w| {
            // Nothing can be subscribed to before `initialize` has even answered — there is no
            // session yet, let alone a `watch` on one — so no notification can arrive here in
            // practice. Rendered rather than asserted unreachable: an incorrect assumption
            // about server behavior should degrade to visible (if surprising) output, not a
            // panic that takes the whole REPL down before it even connects.
            let _ = write!(w, "{}", render::render_notification(note));
        },
    )?;

    match outcome {
        Ok(Response::Initialized {
            protocol_version,
            server_version,
            schema_version,
            capabilities,
            workspace,
            build_id,
            suggested_check: _,
        }) => {
            let _ = writeln!(
                output,
                "connected: protocol {protocol_version}, schema {schema_version}, server {server_version}"
            );
            // The REPL is the conformance tool (cli-crate.md §4.1): a field no client reads is
            // a field nothing pins, so `workspace` (gui.md §7.6) gets a banner line even though
            // this crate's own `session/create` never needs it (it has a real filesystem).
            let _ = writeln!(
                output,
                "workspace: {}",
                workspace.as_deref().unwrap_or("none")
            );
            // Same reasoning, extended to `build_id` (batch G3, maintainer ruling 2026-08-30):
            // this crate serves no web bundle and reads this field for nothing, but the REPL
            // pins every field the handshake carries regardless.
            let _ = writeln!(
                output,
                "build_id: {}",
                build_id.as_deref().unwrap_or("none")
            );
            let _ = write!(output, "{}", render::render_capabilities(&capabilities));
            if !capabilities.serves(Capability::TurnExecution) {
                let _ = writeln!(
                    output,
                    "(no agent loop in this build — `say` fabricates turn structure; cli-crate.md §3.2)"
                );
            }
            Ok(capabilities)
        }
        Ok(other) => {
            // `Server::initialize` (crates/server/src/dispatch.rs) has exactly one success
            // path and it always answers `Response::Initialized` — no other variant is ever
            // constructed for this method. This function is only ever called by `main`,
            // immediately after opening a fresh connection to a server thread built from the
            // identical, statically-linked `hephaestus-server`/`hephaestus-protocol` crates, so
            // there is no version of this build's own server that could answer otherwise.
            panic!("initialize answered with an unexpected response variant: {other:?}")
        }
        Err(rpc_error) => {
            // Symmetric reasoning: `Server::initialize` rejects only a `protocol_version`
            // mismatch (`ErrorData::VersionMismatch`), and this call always sends this
            // process's own compiled-in `PROTOCOL_VERSION` against a server thread compiled
            // from the same `hephaestus-protocol` crate — the two can never disagree in the
            // `repl` topology `main.rs` builds. `render_error` still renders it, in case this
            // invariant is ever wrong, before the panic that follows makes the point moot.
            let _ = write!(output, "{}", render::render_error(&rpc_error, None));
            panic!("initialize was rejected: {rpc_error:?}")
        }
    }
}

/// The loop: read a line from `input`, parse it, act on it, render the result to `output`.
/// Returns `Ok(())` on `quit` or on `input` reaching EOF; returns `Err` only when the
/// connection itself can no longer be trusted (see `is_fatal`).
pub fn run<R: BufRead, W: Write, CR: BufRead, CW: Write>(
    conn: &mut Connection<CR, CW>,
    state: &mut ReplState,
    clock: &dyn Clock,
    mut input: R,
    output: &mut W,
) -> Result<(), ClientError> {
    let mut line = String::new();
    loop {
        let _ = write!(output, "\n> ");
        // Task 6 Fix 2: `main` hands this a real `StdoutLock`, which is a `LineWriter` — it
        // buffers everything until it has seen a `'\n'`, and `"\n> "` ends in a bare space, not
        // a newline, so without this flush the prompt sits invisible in the `LineWriter`'s
        // buffer across the blocking `read_line` below. An interactive user would see no
        // prompt at all until whatever the loop writes next happens to contain a `'\n'`.
        let _ = output.flush();
        line.clear();
        let bytes_read = input.read_line(&mut line).map_err(ClientError::Io)?;
        if bytes_read == 0 {
            return Ok(());
        }

        let command = match command::parse(&line) {
            Ok(command) => command,
            Err(parse_error) => {
                let _ = writeln!(output, "{ERR}{parse_error}");
                continue;
            }
        };

        if dispatch(conn, state, clock, output, command)? {
            return Ok(());
        }
    }
}

/// Whether `err` should end `run` rather than be rendered and the loop continued.
///
/// `ClientError::Io`/`ClientError::Disconnected` are always fatal: the transport itself is
/// gone (a closed pipe reads as repeated, permanent EOF), so there is nothing left to read no
/// matter what the user types next — "losing the pipe is fatal" (plan Task 6, command dispatch
/// rules).
///
/// Every other variant instead keys on `conn.desynchronized()`, per the plan's own refinement:
/// `Connection::desynchronized`'s doc comment scopes the flag to exactly three conditions —
/// `Undirected`, `UnexpectedId`, `BadMessage` — encountered while correlating an answer or
/// draining notifications. Those three variants, reached through `Connection::request` or
/// `Connection::send_raw`'s id-present path (both go through `correlate`), always leave the
/// flag set; reached through `send_raw`'s no-id path instead (documented on `send_raw` itself
/// as "synchronized by construction... never sets the desync flag"), they leave it clear. The
/// flag is what actually distinguishes "this connection's future frames are unknowable" from
/// "this one self-contained raw exchange came back malformed" — matching the plan's own
/// example: a user's malformed `raw` line answered with an undirected error is not punished.
fn is_fatal<CR: BufRead, CW: Write>(conn: &Connection<CR, CW>, err: &ClientError) -> bool {
    matches!(err, ClientError::Io(_) | ClientError::Disconnected) || conn.desynchronized()
}

/// Renders every notification into `w` as it arrives — shared by every call site below so
/// `stream/event`/`approval/request` notifications always render the same way, in the order
/// the server pushed them, before whatever response or error follows (server spec §6.2).
fn render_notification_into(note: &Notification, w: &mut dyn Write) {
    let _ = write!(w, "{}", render::render_notification(note));
}

/// Sends `request` and renders the outcome directly into `output`:
///   * `Ok(Some(response))` — the caller still has work to do (extract fields, render).
///   * `Ok(None)` — already fully handled (a typed `RpcError`, or a non-fatal `ClientError`);
///     the caller does nothing further.
///   * `Err(_)` — fatal (`is_fatal`); propagate to end `run`.
fn send<CR: BufRead, CW: Write, W: Write>(
    conn: &mut Connection<CR, CW>,
    output: &mut W,
    session_hint: Option<&str>,
    request: Request,
) -> Result<Option<Response>, ClientError> {
    match conn.request(request, output, &mut render_notification_into) {
        Ok(Ok(response)) => Ok(Some(response)),
        Ok(Err(rpc_error)) => {
            let _ = write!(output, "{}", render::render_error(&rpc_error, session_hint));
            Ok(None)
        }
        Err(client_error) => {
            if is_fatal(conn, &client_error) {
                Err(client_error)
            } else {
                let _ = writeln!(output, "{ERR}{client_error}");
                Ok(None)
            }
        }
    }
}

/// Unsubscribes from the OUTGOING session before a session switch, if the REPL currently
/// believes it is watching one — Task 6 whole-branch review, Fix 2 step 3, mirroring `Close`'s
/// own guard (see `Command::Close` below) exactly: same "only if `state.watching()`" gate, same
/// "a refusal renders and continues" handling (the `?` only propagates a FATAL `ClientError`;
/// a rendered `RpcError` or non-fatal `ClientError` still lets the switch proceed), same
/// "only flip `watching` off once the server has actually confirmed it" rule.
///
/// `incoming` is the session identity about to become current, when it is already known before
/// the request goes out (`Resume`, which resumes a session the user named) — `None` when it
/// isn't (`New`, whose session id is minted server-side and unknown until the response comes
/// back). A `New` therefore always counts as "differs" from whatever is currently watched: it
/// can never coincide with an existing session. Runs BEFORE the caller's own request, so the
/// outgoing subscription is torn down while `state.session()` still names the session that
/// subscription actually belongs to — the exact ordering the bug this closes got backwards:
/// leaving the switch (via `set_session`) to happen first stranded the old subscription with no
/// session identity left in `ReplState` that still names it.
fn unsubscribe_outgoing_if_switching<CR: BufRead, CW: Write, W: Write>(
    conn: &mut Connection<CR, CW>,
    state: &mut ReplState,
    output: &mut W,
    incoming: Option<&SessionId>,
) -> Result<(), ClientError> {
    if !state.watching() {
        return Ok(());
    }
    // Invariant maintained by every `ReplState` mutator: `watching() == true` implies
    // `session()` is `Some` (`set_watching(true)` is only ever called after a successful
    // `Subscribe` on a session `require_session` already confirmed exists; `set_session` and
    // `clear_session` both reset `watching` to `false`). Still matched rather than unwrapped —
    // an `Option` earns its keep by never trusting an invariant it can check for free.
    let Some(outgoing) = state.session().cloned() else {
        return Ok(());
    };
    if incoming == Some(&outgoing) {
        // Resuming the session already current and already watched is not a switch at all.
        return Ok(());
    }
    let unsubscribed = send(
        conn,
        output,
        Some(outgoing.as_str()),
        Request::Unsubscribe {
            session: outgoing.clone(),
        },
    )?;
    if unsubscribed.is_some() {
        state.set_watching(false);
    }
    Ok(())
}

/// The current session, cloned out for the caller to use — or a local error printed straight
/// to `output` and `None`, for a command that needs a session but has none set. Per the plan's
/// dispatch rules: "commands needing a session with none set print a local error and send
/// nothing" — the `None` return is exactly the signal dispatch's callers use to send nothing.
fn require_session<W: Write>(state: &ReplState, output: &mut W) -> Option<SessionId> {
    match state.session() {
        Some(session) => Some(session.clone()),
        None => {
            let _ = writeln!(output, "{ERR}no current session — try `new` or `resume`");
            None
        }
    }
}

/// Review-4 F10 PROVENANCE: mirrors `hephaestus_server::blob::MAX_BLOB_BYTES`
/// (`crates/server/src/blob.rs`) — the server's own authority on the limit, enforced there
/// against the DECODED bytes (`dispatch_put_blob`). Duplicated here, not imported: `cli` may
/// not reach into `server`'s blob-ingest internals for this — the REPL is `blob/put`'s
/// CLIENT-side conformance tool (cli-crate.md §4.1), and its own local pre-check exists purely
/// to avoid reading and base64-encoding a file the server will refuse anyway (a 100 MB file
/// otherwise costs ~677 MB of RSS — the read plus the base64 blow-up — before the server's
/// own check ever runs). A drift between this copy and the server's real constant only makes
/// this local refusal fire at the wrong size; the server's own check remains the actual limit.
const MAX_BLOB_BYTES: u64 = 12 * 1024 * 1024;

/// Minimal standard-alphabet base64 encoder (RFC 4648, padded) for `blob put`'s wire payload —
/// `PutBlob { data: String }`. Hand-rolled rather than a `base64` dependency: Global Constraint
/// 14 changes this plan's crate external-dependency boundaries in exactly one declared place —
/// `server` gaining `sha2`/`base64` for blob ingest/export (protocol-amendments-gui.md §2.4,
/// Task 13/15) — and `cli` is not named there. Encode-only: `blob get`'s `data` field is never
/// decoded by this crate (Ruling B3a — the REPL prints metadata and the byte count, never the
/// bytes), so there is nothing here for a decoder to do.
fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(ALPHABET[((n >> 18) & 0x3f) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Acts on one parsed `Command`, returning `Ok(true)` for `quit` (the only way `run`'s loop
/// ends besides EOF) and `Ok(false)` otherwise. `Err` propagates a fatal `ClientError` — see
/// `is_fatal`.
fn dispatch<W: Write, CR: BufRead, CW: Write>(
    conn: &mut Connection<CR, CW>,
    state: &mut ReplState,
    clock: &dyn Clock,
    output: &mut W,
    command: Command,
) -> Result<bool, ClientError> {
    match command {
        Command::Nothing => {}

        Command::Quit => return Ok(true),

        Command::Help => {
            let _ = write!(output, "{}", command::HELP);
        }

        Command::Wire { on } => {
            conn.set_trace(on);
            let _ = writeln!(output, "wire tracing {}", if on { "on" } else { "off" });
        }

        Command::New { cwd, model } => {
            // The server must not assume its own cwd equals the user's — only the CLI knows
            // what directory the user actually ran `hephaestus` in, so `.` (and any other
            // relative path) has to be resolved to absolute HERE, before it ever reaches the
            // wire. `canonicalize` (not a hand-rolled `absolutize`) is deliberate: it resolves
            // symlinks the same way `SandboxPolicy::new` does (crates/sandbox/src/policy.rs) —
            // e.g. macOS's `/tmp` -> `/private/tmp` — so the cwd this logs in `session_started`
            // (and that `resume` later depends on) matches the root the sandbox actually
            // enforces against, rather than a path that merely looks absolute but still
            // disagrees with the sandbox's own resolution. A path that fails to canonicalize
            // (doesn't exist, no permission, etc.) can never be turned into a valid writable
            // root either, so it is rejected here — clearly, and before any request goes out —
            // rather than round-tripped to the server only to bounce back as a `-32005`.
            let cwd = match std::fs::canonicalize(&cwd) {
                Ok(absolute) => absolute.to_string_lossy().into_owned(),
                Err(_) => {
                    let _ = writeln!(
                        output,
                        "{ERR}cannot start session: no such directory: {cwd}"
                    );
                    return Ok(false);
                }
            };

            // Task 6 whole-branch review, Fix 2 step 3: a brand-new session can never coincide
            // with whatever is currently watched, so `incoming` is always `None` ("always
            // differs") — see `unsubscribe_outgoing_if_switching`'s doc.
            unsubscribe_outgoing_if_switching(conn, state, output, None)?;

            let created = send(
                conn,
                output,
                state.session().map(SessionId::as_str),
                Request::CreateSession {
                    cwd,
                    model,
                    parent: None,
                    forked_from: None,
                },
            )?;
            let Some(Response::SessionCreated { summary }) = created else {
                return Ok(false);
            };
            let session = summary.id.clone();
            state.set_session(session.clone(), session::next_turn_from(&summary));
            let _ = writeln!(output, "session {} created", session.as_str());
            // Task 10 (core-crate-plan.md): `core` owns the system prompt and tool catalog now
            // (cli-crate.md §9) — `session/create` itself appends the real `Preamble`
            // server-side, so `new` is a single protocol call again. The REPL used to send a
            // second `log/append` here with a placeholder; that fabrication, and this comment's
            // predecessor explaining it, are retired.
        }

        Command::Sessions { hidden } => {
            let resp = send(
                conn,
                output,
                state.session().map(SessionId::as_str),
                Request::ListSessions {
                    limit: 50,
                    cwd: None,
                    hidden,
                },
            )?;
            if let Some(Response::Sessions { sessions }) = resp {
                let _ = write!(output, "{}", render::render_sessions(&sessions));
            }
        }

        Command::Models => {
            // Sessionless, like `session/list` (spec §4.1's Ruling D1) — asked before any
            // session exists, so there is no `session_hint` for the error path either.
            let resp = send(conn, output, None, Request::ListModels {})?;
            if let Some(Response::Models { models }) = resp {
                let _ = write!(output, "{}", render::render_models(&models));
            }
        }

        Command::Resume { session } => {
            let session_id = SessionId::new(session);
            // Task 6 whole-branch review, Fix 2 step 3: resuming a DIFFERENT session than the
            // one currently watched must unsubscribe from the outgoing one first, same as
            // `New`; resuming the same session that is already current and already watched is
            // not a switch, so `unsubscribe_outgoing_if_switching` leaves it alone.
            unsubscribe_outgoing_if_switching(conn, state, output, Some(&session_id))?;

            // Task 6 last-fix-batch, Fix 1: captured BEFORE the request goes out, because
            // `set_session` below unconditionally resets `watching` to `false` (it has to — it
            // is also the identity-switch path, where the old subscription genuinely does not
            // apply to the new session). A self-resume is not an identity switch at all: the
            // guard above already proved that by sending no `stream/unsubscribe`, which means
            // the server-side subscription this client set up is still live. Without this,
            // `set_session` would clear `watching` anyway, leaving the REPL unable to `unwatch`
            // a subscription the server is still actively pushing notifications through.
            let keep_watching = state.watching() && state.session() == Some(&session_id);

            let resp = send(
                conn,
                output,
                Some(session_id.as_str()),
                Request::ResumeSession {
                    session: session_id.clone(),
                },
            )?;
            let Some(Response::SessionResumed { summary, repaired }) = resp else {
                return Ok(false);
            };
            let session = summary.id.clone();
            let next_turn = session::next_turn_from(&summary);
            state.set_session(session.clone(), next_turn);
            if keep_watching {
                state.set_watching(true);
            }
            match summary.last_turn {
                Some(turn) => {
                    let _ = writeln!(
                        output,
                        "session {} resumed — next_seq {}, last turn {} (next: {next_turn})",
                        session.as_str(),
                        summary.next_seq.0,
                        turn.0,
                    );
                }
                None => {
                    let _ = writeln!(
                        output,
                        "session {} resumed — next_seq {}, no turns yet (next: {next_turn})",
                        session.as_str(),
                        summary.next_seq.0,
                    );
                }
            }
            let _ = write!(output, "{}", render::render_repairs(&repaired));
        }

        Command::Close => {
            let Some(session) = require_session(state, output) else {
                return Ok(false);
            };

            // Carry-forward from Task 5's review: `ReplState::clear_session` resets
            // `watching`, but `session/close` does not itself drop the server-side
            // subscription, and unsubscribing a session that was never subscribed errors
            // server-side. Sending `stream/unsubscribe` first — only when this client believes
            // it is watching — keeps client state truthful without ever risking that spurious
            // error.
            if state.watching() {
                let unsubscribed = send(
                    conn,
                    output,
                    Some(session.as_str()),
                    Request::Unsubscribe {
                        session: session.clone(),
                    },
                )?;
                if unsubscribed.is_some() {
                    state.set_watching(false);
                }
            }

            let resp = send(
                conn,
                output,
                Some(session.as_str()),
                Request::CloseSession {
                    session: session.clone(),
                    reason: SessionEndReason::Closed,
                },
            )?;
            if let Some(Response::SessionClosed { session }) = resp {
                let _ = writeln!(output, "session {} closed", session.as_str());
                state.clear_session();
            }
        }

        // Task 18 (spec §3.3/§3.4, Ruling C5): `delete` hides a session — a SOFT delete,
        // orthogonal to `close`. Unlike `Close`, this can name any session id (not only the
        // one the REPL is sitting on: hiding is a listing property), so it does not go through
        // `require_session` and does not touch `state`'s current session or subscription —
        // hiding does not unsubscribe and does not close.
        Command::Delete { session } => {
            let session_id = SessionId::new(session);
            let resp = send(
                conn,
                output,
                Some(session_id.as_str()),
                Request::DeleteSession {
                    session: session_id.clone(),
                },
            )?;
            if let Some(Response::SessionDeleted { session, seq }) = resp {
                let _ = writeln!(
                    output,
                    "session {} hidden (seq {})",
                    session.as_str(),
                    seq.0
                );
            }
        }

        Command::Say { text } => {
            let Some(session) = require_session(state, output) else {
                return Ok(false);
            };

            // Write both arms now (plan Task 6): `turn/submit` when this build serves
            // `TurnExecution`, the five-event fabricated batch otherwise. The served arm is
            // not dead code — it is gated behind a capability check that is false today (spec
            // §3.3) — and it is the arm `core` keeps; the unserved arm is what becomes dead
            // the day `core` lands, which is the entire point of writing both now.
            if state.capabilities().serves(Capability::TurnExecution) {
                let submitted = send(
                    conn,
                    output,
                    Some(session.as_str()),
                    Request::SubmitTurn {
                        session: session.clone(),
                        content: vec![ContentBlock::text(text)],
                        effort: None,
                        checks: None,
                        skills: vec![],
                    },
                )?;
                // No `Response` variant answers `turn/submit` yet — `core` does not exist, so
                // nothing has ever minted one. Whatever comes back once it does, a response
                // having arrived at all is the only thing this build can honestly report.
                if submitted.is_some() {
                    let _ = writeln!(output, "turn submitted");
                }
            } else {
                let _ = writeln!(
                    output,
                    "(pre-core: fabricating turn structure — cli-crate.md §3.2)"
                );
                let turn = state.take_next_turn();
                let drafts = session::say_drafts(turn, Timestamp(clock.now_ms()), &text);
                let appended = send(
                    conn,
                    output,
                    Some(session.as_str()),
                    Request::Append {
                        session: session.clone(),
                        events: drafts,
                    },
                )?;
                match appended {
                    Some(Response::Appended { seqs, .. }) => {
                        let first = seqs.first().map(|s| s.0).unwrap_or_default();
                        let last = seqs.last().map(|s| s.0).unwrap_or(first);
                        let _ = writeln!(
                            output,
                            "appended {} events — seq {first}..{last}",
                            seqs.len()
                        );
                    }
                    _ => {
                        // Task 6 Fix 4: `take_next_turn` above already claimed ordinal `turn`
                        // before this send even went out — a `send` that comes back `None`
                        // means the append was rejected (a typed `RpcError`, already rendered)
                        // or answered with a non-`Appended` variant, so `turn` never actually
                        // landed on the log. Left alone, the counter would stay advanced and
                        // the NEXT `say` would open `turn + 1` over a log whose highest turn is
                        // still `turn - 1` — a gap the whole-log legality pass would reject
                        // (Global Constraint 3), accepted silently here and persisting until a
                        // `resume` re-seeds it from the server. `rewind_turn` (Task 6
                        // whole-branch review, Fix 2 step 1) is the purpose-built `ReplState`
                        // mutator for exactly this: it touches `next_turn` alone. It replaces an
                        // earlier draft that (ab)used `set_session(session.clone(), turn)` for
                        // the same rollback — harmless before Fix 2 step 2, but `set_session`
                        // now also resets `watching` to `false` on the theory that it means
                        // session identity changed, which this call must not claim: the session
                        // never actually changed, only the turn counter needs correcting. watch/
                        // close follow the same "only mutate state on confirmed success" pattern
                        // elsewhere in this function (`state.set_watching` runs only once `send`
                        // returns `Some`).
                        state.rewind_turn(turn);
                    }
                }
            }
        }

        Command::Context => {
            let Some(session) = require_session(state, output) else {
                return Ok(false);
            };
            let resp = send(
                conn,
                output,
                Some(session.as_str()),
                Request::GetContext {
                    session: session.clone(),
                },
            )?;
            if let Some(Response::Context { context }) = resp {
                let _ = write!(output, "{}", render::render_context(&context));
            }
        }

        Command::Log { from, limit, kinds } => {
            let Some(session) = require_session(state, output) else {
                return Ok(false);
            };
            let kinds = if kinds.is_empty() { None } else { Some(kinds) };
            let resp = send(
                conn,
                output,
                Some(session.as_str()),
                Request::GetEvents {
                    session: session.clone(),
                    from_seq: Seq(from),
                    limit,
                    kinds,
                },
            )?;
            if let Some(Response::Events { events, .. }) = resp {
                let _ = write!(output, "{}", render::render_events(&events));
            }
        }

        Command::Seq { seqs } => {
            let Some(session) = require_session(state, output) else {
                return Ok(false);
            };
            let resp = send(
                conn,
                output,
                Some(session.as_str()),
                Request::GetEventsBySeq {
                    session: session.clone(),
                    seqs: seqs.into_iter().map(Seq).collect(),
                },
            )?;
            if let Some(Response::Events { events, .. }) = resp {
                let _ = write!(output, "{}", render::render_events(&events));
            }
        }

        Command::Watch => {
            let Some(session) = require_session(state, output) else {
                return Ok(false);
            };
            let resp = send(
                conn,
                output,
                Some(session.as_str()),
                Request::Subscribe {
                    session: session.clone(),
                    from_seq: Seq(0),
                },
            )?;
            if let Some(Response::Subscribed { session, from_seq }) = resp {
                state.set_watching(true);
                let _ = writeln!(
                    output,
                    "watching {} from seq {}",
                    session.as_str(),
                    from_seq.0
                );
            }
        }

        Command::Unwatch => {
            let Some(session) = require_session(state, output) else {
                return Ok(false);
            };
            // Symmetric guard to `Close`'s: unsubscribing a session this client does not
            // believe it is watching would only ever earn a server-side `Subscription` error
            // it cannot act on differently than just saying so locally.
            if !state.watching() {
                let _ = writeln!(output, "{ERR}not watching");
                return Ok(false);
            }
            let resp = send(
                conn,
                output,
                Some(session.as_str()),
                Request::Unsubscribe {
                    session: session.clone(),
                },
            )?;
            if let Some(Response::Unsubscribed { session }) = resp {
                state.set_watching(false);
                let _ = writeln!(output, "unwatched {}", session.as_str());
            }
        }

        Command::Wait { count } => {
            match conn.wait_notifications(count, output, &mut render_notification_into) {
                Ok(n) => {
                    let _ = writeln!(output, "received {n} notification(s)");
                }
                Err(client_error) => {
                    if is_fatal(conn, &client_error) {
                        return Err(client_error);
                    }
                    let _ = writeln!(output, "{ERR}{client_error}");
                }
            }
        }

        Command::Export { path } => {
            let Some(session) = require_session(state, output) else {
                return Ok(false);
            };
            // `log/export` left the wire (gateway-crate.md §9.1, §9.3): the client now pages
            // `log/events` from `Seq(0)` and writes the file itself — byte-identical to what
            // `events::write_jsonl` always wrote server-side
            // (crates/events/src/storage.rs:107-114), just assembled here instead.
            //
            // Fix 4 (review, 2026-08-23): written to a `{path}.part` temp file and renamed
            // onto `path` only once every page has landed, rather than truncating `path` up
            // front and streaming straight into it. A page failing partway through must not
            // leave a short, silently-truncated jsonl at the path the user asked for —
            // `events::read_jsonl` would happily replay it as a complete log — and it must
            // not destroy a pre-existing file at `path` either. Chosen over "delete the
            // partial on error" because that alternative deletes whatever was already AT
            // `path` the moment `File::create` truncates it, before the export is known to
            // succeed. This also brings the REPL in line with the TUI, which buffers the
            // whole export in memory and performs one `std::fs::write` only after its loop
            // finishes (`crates/tui/src/app.rs`'s `Effect::WriteExportFile`) — same
            // no-partial-file guarantee, a different mechanism (streamed to a temp file
            // here instead of buffered in memory, so the REPL does not pay the transient
            // memory cost `ExportState`'s doc comment now flags as a TUI-side tradeoff).
            let temp_path = format!("{path}.part");
            let mut file = match std::fs::File::create(&temp_path) {
                Ok(file) => file,
                Err(io_error) => {
                    let _ = writeln!(output, "{ERR}cannot create {temp_path}: {io_error}");
                    return Ok(false);
                }
            };
            // Page size for the client-side export loop: gateway-crate.md §12(e)'s worked
            // example pages `log/events` at 500. A local literal, not a `pub const` — the
            // provenance test (gateway-crate.md §11) reads only core/config.rs and
            // gateway/config.rs, matching the existing `limit: 50` literals' style
            // (`command.rs`'s own `parse_log` default).
            let page_limit: u32 = 500;
            let mut from_seq = Seq(0);
            let mut total: u64 = 0;
            loop {
                let resp = send(
                    conn,
                    output,
                    Some(session.as_str()),
                    Request::GetEvents {
                        session: session.clone(),
                        from_seq,
                        limit: page_limit,
                        kinds: None,
                    },
                )?;
                let Some(Response::Events { events, .. }) = resp else {
                    // Either a typed `RpcError` (already rendered by `send`) or a non-fatal
                    // `ClientError` (also already rendered) ended the page early — nothing
                    // more to write, and no "exported N events" notice: that would claim a
                    // completion that did not happen. Fix 4: the temp file is discarded
                    // rather than left behind as a truncated `{path}.part`.
                    drop(file);
                    let _ = std::fs::remove_file(&temp_path);
                    return Ok(false);
                };
                let page_len = events.len() as u32;
                for event in &events {
                    // `next_seq` on `Response::Events` is NOT a pagination cursor — reusing
                    // it here would silently skip events whenever the log outgrows one
                    // page. The next `from_seq` is derived from the events actually
                    // returned instead, below. Fix 8 (review, 2026-08-23): the authoritative
                    // statement of what the field IS is `crates/protocol/src/response.rs:69`
                    // ("The `Seq` the next append will mint"), not server-crate.md §5.5,
                    // which only declares it.
                    if let Err(json_error) = serde_json::to_writer(&mut file, event) {
                        // Fix 5 (review, 2026-08-23): the real error, not a swallowed
                        // `.is_err()` — this and the `write_all` below used to collapse
                        // both possible failures into one message with neither's cause.
                        let _ = writeln!(
                            output,
                            "{ERR}export write to {temp_path} failed: {json_error}"
                        );
                        drop(file);
                        let _ = std::fs::remove_file(&temp_path);
                        return Ok(false);
                    }
                    if let Err(io_error) = file.write_all(b"\n") {
                        let _ = writeln!(
                            output,
                            "{ERR}export write to {temp_path} failed: {io_error}"
                        );
                        drop(file);
                        let _ = std::fs::remove_file(&temp_path);
                        return Ok(false);
                    }
                    total += 1;
                }
                if let Some(last) = events.last() {
                    from_seq = Seq(last.seq.0 + 1);
                }
                if page_len < page_limit {
                    break;
                }
            }
            drop(file);
            if let Err(io_error) = std::fs::rename(&temp_path, &path) {
                let _ = writeln!(
                    output,
                    "{ERR}export finished but renaming {temp_path} to {path} failed: {io_error}"
                );
                let _ = std::fs::remove_file(&temp_path);
                return Ok(false);
            }
            let _ = writeln!(output, "exported {total} events → {path}");
        }

        // `blob put <path>` — reads a local file, base64-encodes it, and stores it via
        // `blob/put` (Task 19; the REPL is the conformance tool for a `Blobs` method nothing
        // else in this crate calls — cli-crate.md §4.1, spec Ruling B3a).
        Command::BlobPut { path } => {
            // Review-4 F10: refuse an oversized file BEFORE reading it — reading, then
            // base64-encoding, a 100 MB file costs on the order of 677 MB of RSS before the
            // server's own `MAX_BLOB_BYTES` check ever gets a chance to refuse it. A cheap
            // `stat` names both sizes and stops here instead.
            match std::fs::metadata(&path) {
                Ok(metadata) if metadata.len() > MAX_BLOB_BYTES => {
                    let _ = writeln!(
                        output,
                        "{ERR}{path} is {} bytes, exceeding the {MAX_BLOB_BYTES}-byte blob \
                         limit — refusing before reading it",
                        metadata.len()
                    );
                    return Ok(false);
                }
                Ok(_) => {}
                Err(io_error) => {
                    let _ = writeln!(output, "{ERR}cannot read {path}: {io_error}");
                    return Ok(false);
                }
            }
            let bytes = match std::fs::read(&path) {
                Ok(bytes) => bytes,
                Err(io_error) => {
                    let _ = writeln!(output, "{ERR}cannot read {path}: {io_error}");
                    return Ok(false);
                }
            };
            let data = base64_encode(&bytes);
            let resp = send(
                conn,
                output,
                state.session().map(SessionId::as_str),
                Request::PutBlob { data },
            )?;
            if let Some(Response::BlobStored {
                hash,
                mime,
                width,
                height,
                size,
            }) = resp
            {
                // The four values the server DERIVED FROM THE BYTES (Ruling B4), printed
                // verbatim — the REPL never echoes back what it decided to send, only what
                // came back.
                let _ = writeln!(
                    output,
                    "stored {} — {mime} {width}x{height}, {size} bytes",
                    hash.as_str()
                );
            }
        }

        // `blob get <hash>` — fetches one stored blob's metadata and byte count. Ruling B3a:
        // prints the derived values and the byte count, **never the bytes** — `data` is
        // destructured out with `..` below and deliberately never touched.
        Command::BlobGet { hash } => {
            let resp = send(
                conn,
                output,
                state.session().map(SessionId::as_str),
                Request::GetBlob {
                    hash: BlobHash::new(hash),
                },
            )?;
            if let Some(Response::Blob {
                hash,
                mime,
                width,
                height,
                size,
                ..
            }) = resp
            {
                let _ = writeln!(
                    output,
                    "blob {} — {mime} {width}x{height}, {size} bytes",
                    hash.as_str()
                );
            }
        }

        // `skills` (skills.md §10.3, plan Task 15): `skill/list` does not exist on the
        // wire yet (Task 11/12), so this verb makes NO request today — it renders the
        // honest empty placeholder through the same function Task 11/12's real response
        // will one day populate (`render::SkillsView`, `render::render_skills`).
        Command::Skills => {
            let _ = write!(
                output,
                "{}",
                render::render_skills(&render::SkillsView::default())
            );
        }

        // `skill <name> [args]` (skills.md §7.1/§7.2, §10.3): a turn carrying ONE
        // `SkillInvocation` and NO content — the minimal legal submission (protocol
        // `request.rs` test 3). Mirrors `Command::Say`'s served/unserved split, minus the
        // pre-core fallback: no fallback batch exists for skills (`Append`'s fabricated
        // draft predates this feature entirely), so an unserved `TurnExecution` is an
        // honest refusal here instead.
        Command::Skill { name, arguments } => {
            let Some(session) = require_session(state, output) else {
                return Ok(false);
            };
            if state.capabilities().serves(Capability::TurnExecution) {
                let submitted = send(
                    conn,
                    output,
                    Some(session.as_str()),
                    Request::SubmitTurn {
                        session: session.clone(),
                        content: vec![],
                        effort: None,
                        checks: None,
                        skills: vec![hephaestus_protocol::SkillInvocation { name, arguments }],
                    },
                )?;
                if submitted.is_some() {
                    let _ = writeln!(output, "turn submitted");
                }
            } else {
                let _ = writeln!(
                    output,
                    "this build does not serve turn execution — `skill` cannot run \
                     (skills.md §10.3)"
                );
            }
        }

        Command::Raw { line } => {
            let session_hint = state.session().map(|s| s.as_str().to_string());
            match conn.send_raw(&line, output, &mut render_notification_into) {
                Ok(ServerMessage::Response(response)) => match response.outcome {
                    Outcome::Result(result) => {
                        let json = serde_json::to_string(&result)
                            .unwrap_or_else(|e| format!("<unserializable: {e}>"));
                        let _ = writeln!(output, "ok {json}");
                    }
                    Outcome::Error(rpc_error) => {
                        let _ = write!(
                            output,
                            "{}",
                            render::render_error(&rpc_error, session_hint.as_deref())
                        );
                    }
                },
                Ok(ServerMessage::Notification(note)) => {
                    let _ = write!(
                        output,
                        "{}",
                        render::render_notification(&note.notification)
                    );
                }
                Err(client_error) => {
                    if is_fatal(conn, &client_error) {
                        return Err(client_error);
                    }
                    let _ = writeln!(output, "{ERR}{client_error}");
                }
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::io::Cursor;
    use std::rc::Rc;

    use hephaestus_events::SessionId;
    use hephaestus_protocol::{
        Capabilities, Capability, ErrorData, JsonRpcResponse, JsonRpcVersion, Outcome, RequestId,
        Response, RpcError, ServerMessage, SessionSummary,
    };

    use super::*;
    use crate::session::FixedClock;

    /// A `Write` sink shared by clone, so a test can hand it to a `Connection` (which takes
    /// ownership of `W`) and still inspect what landed in it — same technique
    /// `connection.rs`'s own tests use.
    #[derive(Clone, Default)]
    struct SharedBuf(Rc<RefCell<Vec<u8>>>);

    impl SharedBuf {
        fn text(&self) -> String {
            String::from_utf8(self.0.borrow().clone()).expect("test fixtures write only UTF-8")
        }
    }

    impl Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A real, uniquely-named temp directory. `Command::New`'s cwd resolution now calls
    /// `std::fs::canonicalize` on every incoming cwd (mirroring `SandboxPolicy::new`,
    /// crates/sandbox/src/policy.rs) — so any test exercising a real `new` request needs a cwd
    /// that actually exists on disk; a placeholder like `"/w"` no longer round-trips. Self-rolled
    /// rather than a `tempfile` dev-dependency, same pattern `crates/core/src/eviction.rs`'s own
    /// tests use: this crate has no dev-dependencies yet, and one directory with a unique name is
    /// all any test here needs.
    struct TempDir {
        path: std::path::PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("hephaestus-cli-repl-{label}-{pid}-{n}"));
            std::fs::create_dir_all(&path).expect("create test temp dir");
            TempDir { path }
        }

        fn path(&self) -> &std::path::Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    /// A `Write` that appends into a shared `Vec<u8>` and counts `flush()` calls via a shared
    /// `Cell` — same technique `crates/server/src/transport.rs`'s `SharedWriter` uses (Task 6
    /// Fix 2). `write()` alone already makes bytes visible in a plain `Vec` (it is not a
    /// buffered OS pipe), so a test that only inspects the sink's bytes would stay green even
    /// if the `flush()` this fix adds to `run`'s prompt write were deleted — the counter makes
    /// the flush call itself observable, not just its incidental side effect.
    struct FlushCountingBuf {
        output: Rc<RefCell<Vec<u8>>>,
        flush_count: Rc<Cell<usize>>,
    }

    impl Write for FlushCountingBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.output.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.flush_count.set(self.flush_count.get() + 1);
            Ok(())
        }
    }

    /// A `BufRead` that serves one scripted line per `fill_buf`/`consume` round trip (mirrors
    /// `crates/server/src/transport.rs`'s `LineFeed`), so the test can assert what has already
    /// landed in the shared output sink the moment `run`'s loop calls `read_line` for the very
    /// first time — i.e., strictly after the prompt write, and before anything the user typed
    /// is consumed. `real_stdout` (a `LineWriter`) would buffer `"\n> "` until a `'\n'` crosses
    /// it, which the blocking `read_line` that follows never supplies — this double reproduces
    /// that ordering hazard without needing a real pipe.
    struct PromptCheckingInput {
        lines: Vec<Vec<u8>>,
        pos: usize,
        offset: usize,
        output: Rc<RefCell<Vec<u8>>>,
        flush_count: Rc<Cell<usize>>,
        checked: Rc<Cell<bool>>,
    }

    impl std::io::Read for PromptCheckingInput {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            unreachable!("read_line only calls fill_buf/consume on a manual BufRead impl")
        }
    }

    impl BufRead for PromptCheckingInput {
        fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
            if self.pos == 0 && !self.checked.get() {
                let out = self.output.borrow();
                let text = String::from_utf8_lossy(&out);
                assert!(
                    text.contains("\n> "),
                    "the prompt must already be in the sink before the first line is read: \
                     {text:?}"
                );
                assert!(
                    self.flush_count.get() >= 1,
                    "the prompt write must be flushed before blocking on read_line — otherwise \
                     an interactive user watching a LineWriter-buffered stdout sees no prompt \
                     at all until the NEXT '\\n' happens to cross it"
                );
                self.checked.set(true);
            }
            if self.pos >= self.lines.len() {
                return Ok(&[]);
            }
            Ok(&self.lines[self.pos][self.offset..])
        }

        fn consume(&mut self, amt: usize) {
            // `read_until`'s std algorithm calls `consume(0)` once more at EOF, after
            // `fill_buf` has already returned an empty slice for `pos >= lines.len()` — a
            // no-op guard here, not an off-by-one in the line bookkeeping above.
            if self.pos >= self.lines.len() {
                return;
            }
            self.offset += amt;
            if self.offset >= self.lines[self.pos].len() {
                self.pos += 1;
                self.offset = 0;
            }
        }
    }

    fn response_line(id: u64, outcome: Outcome) -> String {
        let msg = ServerMessage::Response(JsonRpcResponse {
            jsonrpc: JsonRpcVersion,
            id: Some(RequestId::Number(id)),
            outcome,
        });
        format!("{}\n", serde_json::to_string(&msg).unwrap())
    }

    /// Builds a `SessionSummary` from JSON, the same technique `session.rs`'s own tests use
    /// (Global Constraint 2: the REPL never fabricates a writer-only id, so it should not need
    /// to spell one's name just to build a fixture).
    fn sample_summary(id: &str, last_turn: Option<u32>) -> SessionSummary {
        let last_turn_json = match last_turn {
            Some(turn) => turn.to_string(),
            None => "null".to_string(),
        };
        let json = format!(
            r#"{{"id":"{id}","cwd":"/w","model":"none","created_at":0,"updated_at":0,
                "next_seq":1,"closed":false,"parent":null,"forked_from":null,
                "last_turn":{last_turn_json},"last_step":null,"hidden":false}}"#
        );
        serde_json::from_str(&json).expect("well-formed SessionSummary fixture")
    }

    fn v1_state() -> ReplState {
        ReplState::new(Capabilities::v1_without_loop())
    }

    /// A `Capabilities` that does NOT serve `TurnExecution` — Task 10 moved it into
    /// `Capabilities::v1_without_loop()`'s `served` list, so `v1_state()` no longer exercises
    /// `say`'s fabrication branch. That branch is not dead code (cli-crate.md §3.3: a client
    /// that has not yet upgraded, or a build that genuinely doesn't serve the capability, still
    /// needs it), so this fixture keeps it under test.
    fn pre_core_state() -> ReplState {
        ReplState::new(Capabilities {
            served: vec![Capability::Sessions],
            not_yet_served: vec![Capability::TurnExecution],
        })
    }

    fn state_with_session_pre_core(id: &str) -> ReplState {
        let mut state = pre_core_state();
        state.set_session(SessionId::new(id), 0);
        state
    }

    fn state_with_session(id: &str) -> ReplState {
        let mut state = v1_state();
        state.set_session(SessionId::new(id), 0);
        state
    }

    /// Runs `run` against a scripted `Connection` (its "server" is `script`, a literal NDJSON
    /// string) and a scripted `input`, returning the result and everything the REPL printed.
    /// `sink` lets a test additionally inspect what the REPL sent.
    fn run_scripted(
        state: &mut ReplState,
        script: &str,
        input: &str,
    ) -> (Result<(), ClientError>, String, SharedBuf) {
        let reader = Cursor::new(script.as_bytes().to_vec());
        let sink = SharedBuf::default();
        let mut conn = Connection::new(reader, sink.clone());
        let clock = FixedClock::new(1_700_000_000_000);
        let mut output: Vec<u8> = Vec::new();
        let result = run(
            &mut conn,
            state,
            &clock,
            Cursor::new(input.as_bytes().to_vec()),
            &mut output,
        );
        (result, String::from_utf8(output).unwrap(), sink)
    }

    // Test 1 (brief): the request sink stays empty and the output names the verb.
    #[test]
    fn unknown_command_does_not_send() {
        let mut state = v1_state();
        let (result, output, sink) = run_scripted(&mut state, "", "frobnicate\n");
        assert!(result.is_ok(), "{result:?}");
        assert!(sink.text().is_empty(), "{}", sink.text());
        assert!(output.contains("frobnicate"), "{output}");
    }

    // Test 2 (brief): `say hi` with no session sends nothing.
    #[test]
    fn command_without_a_session_is_refused_locally() {
        let mut state = v1_state();
        let (result, output, sink) = run_scripted(&mut state, "", "say hi\n");
        assert!(result.is_ok(), "{result:?}");
        assert!(sink.text().is_empty(), "{}", sink.text());
        assert!(output.contains("no current session"), "{output}");
    }

    // Test 3 (brief): `run` returns `Ok(())` and stops consuming input after `quit` — proven
    // by the sink staying empty even though `sessions` (which would send `session/list`)
    // follows `quit` in the input.
    #[test]
    fn quit_ends_the_loop() {
        let mut state = v1_state();
        let (result, _output, sink) = run_scripted(&mut state, "", "quit\nsessions\n");
        assert!(result.is_ok(), "{result:?}");
        assert!(
            sink.text().is_empty(),
            "input after `quit` must not be consumed: {}",
            sink.text()
        );
    }

    // Test 4 (brief): input exhaustion returns `Ok(())`.
    #[test]
    fn eof_ends_the_loop() {
        let mut state = v1_state();
        let (result, _output, sink) = run_scripted(&mut state, "", "");
        assert!(result.is_ok(), "{result:?}");
        assert!(sink.text().is_empty(), "{}", sink.text());
    }

    // Test 5 (brief): a scripted `-32000` renders and the next command still runs.
    #[test]
    fn rpc_error_continues_the_loop() {
        let mut state = state_with_session("s1");
        let error = RpcError::from_data(
            ErrorData::NotYetServed {
                capability: Capability::TurnExecution,
            },
            "this build has no agent loop yet",
        );
        let mut script = String::new();
        script.push_str(&response_line(1, Outcome::Error(error)));
        script.push_str(&response_line(
            2,
            Outcome::Result(Response::Sessions { sessions: vec![] }),
        ));

        let (result, output, _sink) = run_scripted(&mut state, &script, "context\nsessions\n");
        assert!(result.is_ok(), "{result:?}");
        assert!(output.contains("-32000"), "{output}");
        assert!(output.contains("not_yet_served"), "{output}");
        assert!(output.contains("(no sessions)"), "{output}");
    }

    // Test 6 (brief): a scripted EOF mid-request returns `Err`.
    #[test]
    fn client_error_ends_the_loop() {
        let mut state = state_with_session("s1");
        // Empty script: the request is written, then the reader hits EOF before any answer —
        // `ClientError::Disconnected`, always fatal (see `is_fatal`).
        let (result, _output, _sink) = run_scripted(&mut state, "", "context\n");
        assert!(
            matches!(result, Err(ClientError::Disconnected)),
            "{result:?}"
        );
    }

    // Test 7 (brief): with a `Capabilities` advertising `TurnExecution`, `say hi` sends
    // `turn/submit` and no `log/append` — the only place this branch can be tested before
    // `core` exists.
    #[test]
    fn say_uses_turn_submit_when_served() {
        let mut state = ReplState::new(Capabilities {
            served: vec![Capability::Sessions, Capability::TurnExecution],
            not_yet_served: vec![],
        });
        state.set_session(SessionId::new("s1"), 0);

        // No `Response` variant answers `turn/submit` yet (pre-`core`) — any successful
        // response proves the round trip; `Sessions` is a convenient, unrelated stand-in.
        let script = response_line(1, Outcome::Result(Response::Sessions { sessions: vec![] }));
        let (result, output, sink) = run_scripted(&mut state, &script, "say hi\n");

        assert!(result.is_ok(), "{result:?}");
        let sent = sink.text();
        assert!(sent.contains("\"method\":\"turn/submit\""), "{sent}");
        assert!(!sent.contains("log/append"), "{sent}");
        assert!(output.contains("turn submitted"), "{output}");
    }

    /// Finding 10 (review): `--all` was the one `HiddenFilter` value this REPL had no way to
    /// ask for — `sessions` (default) sends `Exclude`, `sessions --hidden` sends `Only`, and
    /// now `sessions --all` must send `Include` on the wire, the same round-trip
    /// `say_uses_turn_submit_when_served` above checks for a different verb.
    #[test]
    fn sessions_all_sends_the_include_hidden_filter() {
        let mut state = v1_state();
        let script = response_line(1, Outcome::Result(Response::Sessions { sessions: vec![] }));
        let (result, output, sink) = run_scripted(&mut state, &script, "sessions --all\n");

        assert!(result.is_ok(), "{result:?}");
        let sent = sink.text();
        assert!(sent.contains("\"method\":\"session/list\""), "{sent}");
        assert!(sent.contains("\"hidden\":\"include\""), "{sent}");
        assert!(output.contains("(no sessions)"), "{output}");
    }

    // Test 8 (brief): with v1 capabilities, `say hi` sends one `log/append` carrying five
    // drafts, and the output contains the pre-core notice.
    #[test]
    fn say_fabricates_when_not_served() {
        let mut state = state_with_session_pre_core("s1");
        let script = response_line(
            1,
            Outcome::Result(Response::Appended {
                session: SessionId::new("s1"),
                seqs: vec![Seq(2), Seq(3), Seq(4), Seq(5), Seq(6)],
                next_seq: Seq(7),
            }),
        );
        let (result, output, sink) = run_scripted(&mut state, &script, "say hi\n");

        assert!(result.is_ok(), "{result:?}");
        let sent = sink.text();
        assert!(sent.contains("\"method\":\"log/append\""), "{sent}");
        let decoded: serde_json::Value = serde_json::from_str(sent.trim_end()).unwrap();
        let events = decoded["params"]["events"]
            .as_array()
            .expect("events array");
        assert_eq!(events.len(), 5, "{sent}");
        assert!(
            output.contains("(pre-core: fabricating turn structure — cli-crate.md §3.2)"),
            "{output}"
        );
        assert!(output.contains("appended 5 events — seq 2..6"), "{output}");
    }

    // Task 6 Fix 4 (RED against pre-fix code): a failed `say` used to burn a turn ordinal —
    // `state.take_next_turn()` ran BEFORE the send, and nothing rolled it back when the answer
    // came back an `RpcError` instead of `Appended`. This drives two `say`s: the first answered
    // with a typed error (which one doesn't matter — the round trip failing is the point), the
    // second with a real `Appended`. Decoding the SECOND `log/append`'s own drafts is what
    // actually catches the bug: if it opens turn 1, the ordinal the first (rejected) `say`
    // already claimed was silently burned, leaving a gap the whole-log legality pass would flag
    // (Global Constraint 3) — the fix must make it reuse turn 0 instead.
    #[test]
    fn failed_say_does_not_burn_a_turn_ordinal() {
        let mut state = state_with_session_pre_core("s1");
        let error = RpcError::from_data(
            ErrorData::NotYetServed {
                capability: Capability::TurnExecution,
            },
            "this build has no agent loop yet",
        );
        let mut script = String::new();
        script.push_str(&response_line(1, Outcome::Error(error)));
        script.push_str(&response_line(
            2,
            Outcome::Result(Response::Appended {
                session: SessionId::new("s1"),
                seqs: vec![Seq(2), Seq(3), Seq(4), Seq(5), Seq(6)],
                next_seq: Seq(7),
            }),
        ));

        let (result, _output, sink) = run_scripted(&mut state, &script, "say first\nsay second\n");

        assert!(result.is_ok(), "{result:?}");
        let sent = sink.text();
        let lines: Vec<&str> = sent.lines().collect();
        assert_eq!(lines.len(), 2, "expected exactly 2 requests sent: {sent}");

        let second: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        let events = second["params"]["events"].as_array().expect("events array");
        let turn = events[0]["body"]["journal"]["turn"]
            .as_u64()
            .expect("first event is TurnStarted, carrying a turn field");
        assert_eq!(
            turn, 0,
            "the second `say` must reuse turn 0 — the first `say`'s rejected append never \
             actually landed a turn 0: {sent}"
        );
    }

    // Test 9 (brief): a pasted transcript with blank lines and `#` comments runs without
    // spurious errors.
    #[test]
    fn blank_and_comment_lines_are_ignored() {
        let mut state = v1_state();
        let input = "\n# a comment\n   \nhelp\n# another comment\n\n";
        let (result, output, sink) = run_scripted(&mut state, "", input);
        assert!(result.is_ok(), "{result:?}");
        assert!(sink.text().is_empty(), "{}", sink.text());
        assert!(!output.contains(ERR), "{output}");
        assert!(output.contains("Commands:"), "{output}");
    }

    // Task 6 Fix 2 (RED against pre-fix code): `main` hands `run` a real `StdoutLock`, which is
    // a `LineWriter` — it buffers everything up to and including the last `'\n'` it has seen,
    // and `"\n> "` ends in a bare space, not a newline, so the prompt sat in the `LineWriter`'s
    // internal buffer, invisible to an interactive user, until whatever the loop wrote NEXT
    // happened to contain a `'\n'` (the following command's own output, one full round trip
    // later — exactly what the report's own transcript shows: every prompt glued to the
    // preceding output instead of appearing before the user typed). `PromptCheckingInput`
    // reproduces the ordering hazard without a real pipe: it asserts, the moment `run` calls
    // `read_line` for the first time, that the prompt bytes are already in the sink AND that a
    // `flush()` was actually observed — not just that the bytes ended up in a plain `Vec`
    // eventually, which would pass even without the fix (see `FlushCountingBuf`'s doc comment).
    #[test]
    fn prompt_is_flushed_before_blocking_on_input() {
        let mut state = v1_state();
        let clock = FixedClock::new(1_700_000_000_000);
        // `run`'s script for `conn`: unused here — `quit` sends nothing.
        let mut conn = Connection::new(Cursor::new(Vec::new()), Vec::new());

        let output = Rc::new(RefCell::new(Vec::new()));
        let flush_count = Rc::new(Cell::new(0));
        let checked = Rc::new(Cell::new(false));

        let input = PromptCheckingInput {
            lines: vec![b"quit\n".to_vec()],
            pos: 0,
            offset: 0,
            output: Rc::clone(&output),
            flush_count: Rc::clone(&flush_count),
            checked: Rc::clone(&checked),
        };
        let mut out = FlushCountingBuf {
            output: Rc::clone(&output),
            flush_count: Rc::clone(&flush_count),
        };

        let result = run(&mut conn, &mut state, &clock, input, &mut out);

        assert!(result.is_ok(), "{result:?}");
        assert!(
            checked.get(),
            "the mid-loop assertion in PromptCheckingInput::fill_buf never ran"
        );
    }

    // --- A few more, exercising paths the brief's 9 don't already cover ---------------------

    #[test]
    fn cli_new_issues_one_call() {
        let mut state = v1_state();
        // A real directory, not the old placeholder "/w": `new`'s cwd now round-trips through
        // `std::fs::canonicalize` (matching the sandbox's own `SandboxPolicy::new`), which a
        // path that doesn't exist on disk can never survive.
        let dir = TempDir::new("issues-one-call");
        let script = response_line(
            1,
            Outcome::Result(Response::SessionCreated {
                summary: sample_summary("s1", None),
            }),
        );
        let input = format!("new {} none\n", dir.path().display());
        let (result, output, sink) = run_scripted(&mut state, &script, &input);

        assert!(result.is_ok(), "{result:?}");
        let sent = sink.text();
        assert!(sent.contains("\"method\":\"session/create\""), "{sent}");
        assert!(
            !sent.contains("log/append"),
            "core owns the preamble now — `new` must issue exactly one protocol call: {sent}"
        );
        assert_eq!(
            sent.lines().filter(|l| !l.is_empty()).count(),
            1,
            "expected exactly one request sent: {sent}"
        );
        assert!(output.contains("session s1 created"), "{output}");
        assert!(
            !output.contains("Preamble") && !output.contains("preamble"),
            "the REPL must not print anything about a client-fabricated preamble: {output}"
        );
        assert_eq!(state.session().map(SessionId::as_str), Some("s1"));
    }

    // pw-cwd-fix (RED against pre-fix code): a live REPL turn hit `-32005 storage: writable
    // root is not an absolute path: .` from `new .` — `SandboxPolicy::new`
    // (crates/sandbox/src/policy.rs) requires every writable root to be absolute BY DESIGN and
    // rejects a relative one up front, so the literal "." the CLI used to send verbatim in
    // `session/create` blew up the very first turn. Only the CLI knows what "." means (the
    // directory the user actually ran `hephaestus` in) — the server must not assume its own cwd
    // is the user's — so resolution has to happen here, before the request goes out.
    #[test]
    fn new_resolves_relative_cwd_to_absolute() {
        let mut state = v1_state();
        let script = response_line(
            1,
            Outcome::Result(Response::SessionCreated {
                summary: sample_summary("s1", None),
            }),
        );
        let (result, _output, sink) = run_scripted(&mut state, &script, "new . none\n");

        assert!(result.is_ok(), "{result:?}");
        let sent = sink.text();
        let expected = std::fs::canonicalize(".")
            .expect("the test process's own cwd must exist")
            .to_string_lossy()
            .into_owned();
        assert!(
            sent.contains(&format!("\"cwd\":\"{expected}\"")),
            "expected the canonicalized absolute cwd {expected:?} in the outgoing request, got: \
             {sent}"
        );
        assert!(
            !sent.contains("\"cwd\":\".\""),
            "the literal \".\" must never reach the wire — the sandbox rejects it outright: \
             {sent}"
        );
    }

    // Proves an already-absolute cwd still works (no regression) AND is canonicalized the same
    // way `SandboxPolicy::new` canonicalizes it — e.g. symlink-resolved — so the cwd this logs
    // in `session_started` (which `resume` later depends on) matches what the sandbox actually
    // enforces against.
    #[test]
    fn new_absolute_cwd_is_canonicalized_not_mangled() {
        let mut state = v1_state();
        let dir = TempDir::new("absolute-cwd");
        let script = response_line(
            1,
            Outcome::Result(Response::SessionCreated {
                summary: sample_summary("s1", None),
            }),
        );
        let input = format!("new {} none\n", dir.path().display());
        let (result, _output, sink) = run_scripted(&mut state, &script, &input);

        assert!(result.is_ok(), "{result:?}");
        let sent = sink.text();
        let expected = std::fs::canonicalize(dir.path())
            .expect("temp dir must exist")
            .to_string_lossy()
            .into_owned();
        assert!(
            sent.contains(&format!("\"cwd\":\"{expected}\"")),
            "an already-absolute cwd must still be canonicalized (e.g. symlink-resolved) the \
             same way the sandbox resolves it: expected {expected:?}, got: {sent}"
        );
    }

    // A cwd that doesn't exist can never become a valid writable root either — surfacing that
    // early, with a clear message and no request sent, beats round-tripping to the server only
    // to bounce back as a `-32005`. The REPL must stay alive: this is a local refusal, not a
    // crash.
    #[test]
    fn new_nonexistent_cwd_is_a_clear_error() {
        let mut state = v1_state();
        let dir = TempDir::new("nonexistent-parent");
        let missing = dir.path().join("does-not-exist");
        let input = format!("new {} none\n", missing.display());
        let (result, output, sink) = run_scripted(&mut state, "", &input);

        assert!(result.is_ok(), "{result:?}");
        assert!(
            sink.text().is_empty(),
            "no session/create should be sent for a cwd that doesn't exist: {}",
            sink.text()
        );
        assert!(
            output.contains("no such directory"),
            "expected a clear error naming the missing directory: {output}"
        );
        assert!(
            output.contains(&missing.display().to_string()),
            "the error should name the actual missing path: {output}"
        );
        assert!(state.session().is_none());
    }

    #[test]
    fn close_unsubscribes_first_when_watching() {
        let mut state = state_with_session("s1");
        state.set_watching(true);
        let mut script = String::new();
        script.push_str(&response_line(
            1,
            Outcome::Result(Response::Unsubscribed {
                session: SessionId::new("s1"),
            }),
        ));
        script.push_str(&response_line(
            2,
            Outcome::Result(Response::SessionClosed {
                session: SessionId::new("s1"),
            }),
        ));
        let (result, output, sink) = run_scripted(&mut state, &script, "close\n");

        assert!(result.is_ok(), "{result:?}");
        let sent = sink.text();
        let lines: Vec<&str> = sent.lines().collect();
        assert_eq!(lines.len(), 2, "{sent}");
        assert!(
            lines[0].contains("stream/unsubscribe"),
            "unsubscribe must precede close: {sent}"
        );
        assert!(lines[1].contains("session/close"), "{sent}");
        assert!(output.contains("session s1 closed"), "{output}");
        assert!(state.session().is_none());
    }

    #[test]
    fn close_skips_unsubscribe_when_not_watching() {
        let mut state = state_with_session("s1");
        let script = response_line(
            1,
            Outcome::Result(Response::SessionClosed {
                session: SessionId::new("s1"),
            }),
        );
        let (result, _output, sink) = run_scripted(&mut state, &script, "close\n");
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(sink.text().lines().count(), 1, "{}", sink.text());
    }

    // Task 6 whole-branch review, Fix 2 step 3 (RED against pre-fix code): `watch s1` then `new`
    // used to strand s1's server-side subscription — `set_session` swapped identity to s2 while
    // `watching` stayed (pre-Fix-2-step-2) or was silently reset without ever telling the server
    // (Fix 2 step 2 alone), leaving s1 subscribed server-side with nothing left in `ReplState`
    // that remembers it. The next `unwatch`/`close` would then send `stream/unsubscribe` for
    // s2 — a session the server never subscribed — earning exactly the spurious refusal the
    // `Close` guard (`close_unsubscribes_first_when_watching`, above) was built to avoid. This
    // drives the fix: `New` must unsubscribe from the OUTGOING session (s1) BEFORE proceeding,
    // mirroring `Close`'s own guard, and `watching()` must read `false` once the switch lands.
    #[test]
    fn switching_sessions_while_watching_unsubscribes_first() {
        let mut state = state_with_session("s1");
        state.set_watching(true);
        // A real directory, not the old placeholder "/w" — see `cli_new_issues_one_call`.
        let dir = TempDir::new("switching-sessions");
        let mut script = String::new();
        script.push_str(&response_line(
            1,
            Outcome::Result(Response::Unsubscribed {
                session: SessionId::new("s1"),
            }),
        ));
        script.push_str(&response_line(
            2,
            Outcome::Result(Response::SessionCreated {
                summary: sample_summary("s2", None),
            }),
        ));
        let input = format!("new {} none\n", dir.path().display());
        let (result, output, sink) = run_scripted(&mut state, &script, &input);

        assert!(result.is_ok(), "{result:?}");
        let sent = sink.text();
        let lines: Vec<&str> = sent.lines().collect();
        assert_eq!(lines.len(), 2, "{sent}");
        assert!(
            lines[0].contains("stream/unsubscribe") && lines[0].contains("\"s1\""),
            "the OUTGOING session (s1) must be unsubscribed first, before session/create: {sent}"
        );
        assert!(
            lines[1].contains("session/create"),
            "session/create must follow the unsubscribe: {sent}"
        );
        assert!(output.contains("session s2 created"), "{output}");
        assert_eq!(state.session().map(SessionId::as_str), Some("s2"));
        assert!(
            !state.watching(),
            "switching sessions must leave watching() false"
        );
    }

    #[test]
    fn unwatch_refuses_locally_when_not_watching() {
        let mut state = state_with_session("s1");
        let (result, output, sink) = run_scripted(&mut state, "", "unwatch\n");
        assert!(result.is_ok(), "{result:?}");
        assert!(sink.text().is_empty(), "{}", sink.text());
        assert!(output.contains("not watching"), "{output}");
    }

    // Task 6 last-fix-batch, Fix 1 (RED against pre-fix code): resuming the session already
    // being watched used to fall through `set_session`'s unconditional `watching = false` reset
    // — `unsubscribe_outgoing_if_switching` correctly treats a self-resume as "not a switch" (no
    // `stream/unsubscribe` goes out, the server-side subscription stays live), but `set_session`
    // then clears the flag anyway, leaving the REPL believing it is not watching a session the
    // server is still actively pushing `stream/event` notifications for — `unwatch` refuses
    // locally ("not watching") with no way to ever tear the live subscription down. This drives
    // the fix (reviewer-prescribed, caller-side): `Command::Resume` must capture whether the
    // resumed session is the one already being watched BEFORE the request goes out, and restore
    // `watching` after `set_session` when it does.
    #[test]
    fn resume_of_the_watched_session_keeps_watching() {
        let mut state = state_with_session("s1");
        state.set_watching(true);
        let script = response_line(
            1,
            Outcome::Result(Response::SessionResumed {
                summary: sample_summary("s1", None),
                repaired: vec![],
            }),
        );
        let (result, output, sink) = run_scripted(&mut state, &script, "resume s1\n");

        assert!(result.is_ok(), "{result:?}");
        let sent = sink.text();
        assert!(
            !sent.contains("stream/unsubscribe"),
            "self-resume is not a switch — no unsubscribe must be sent: {sent}"
        );
        let lines: Vec<&str> = sent.lines().collect();
        assert_eq!(
            lines.len(),
            1,
            "only the session/resume request itself should be sent: {sent}"
        );
        assert!(
            state.watching(),
            "resuming the session already being watched must leave watching() true: {output}"
        );
    }

    #[test]
    fn resume_seeds_the_turn_counter_and_renders_repairs() {
        use hephaestus_events::TurnId;
        use hephaestus_protocol::RepairAction;

        let mut state = v1_state();
        let script = response_line(
            1,
            Outcome::Result(Response::SessionResumed {
                summary: sample_summary("s1", Some(3)),
                repaired: vec![RepairAction::TurnInterrupted {
                    turn: TurnId(3),
                    seq: Seq(42),
                }],
            }),
        );
        let (result, output, _sink) = run_scripted(&mut state, &script, "resume s1\n");

        assert!(result.is_ok(), "{result:?}");
        assert!(output.contains("last turn 3 (next: 4)"), "{output}");
        assert!(output.contains("turn_interrupted"), "{output}");
        assert_eq!(state.take_next_turn(), 4);
    }

    /// gateway-crate.md §9.1, §9.3: `export`'s page-and-write loop must derive each page's
    /// `from_seq` from the events the PREVIOUS page actually returned (one past the last
    /// one's `seq`), never from `Response::Events::next_seq` — server-crate.md §5.5 defines
    /// that field as the session's log-tail Seq, not a pagination cursor, and reusing it here
    /// would silently skip every event beyond the first page whenever a session outgrows
    /// one. This test manufactures a full first page (500 — the loop's own page size) with
    /// a deliberately WRONG `next_seq` standing in for "the log has far more events than
    /// this one page"; a loop that used it as the next `from_seq` would ask for seq 99_999
    /// and silently drop 499 events.
    #[test]
    fn export_pages_from_returned_events_not_from_next_seq() {
        use hephaestus_events::{Event, EventBody, JournalEvent};

        let dir = TempDir::new("export-pagination");
        let export_path = dir.path().join("out.jsonl");

        fn filler_event(seq: u64) -> Event {
            Event {
                seq: Seq(seq),
                session: SessionId::new("s1"),
                at: Timestamp(0),
                body: EventBody::Journal(JournalEvent::SessionEnded {
                    reason: SessionEndReason::Closed,
                }),
            }
        }

        let page_one: Vec<Event> = (0..500).map(filler_event).collect();
        let page_two: Vec<Event> = (500..503).map(filler_event).collect();

        let mut script = String::new();
        script.push_str(&response_line(
            1,
            Outcome::Result(Response::Events {
                events: page_one,
                next_seq: Seq(99_999),
            }),
        ));
        script.push_str(&response_line(
            2,
            Outcome::Result(Response::Events {
                events: page_two,
                next_seq: Seq(99_999),
            }),
        ));

        let mut state = state_with_session("s1");
        let (result, output, sink) = run_scripted(
            &mut state,
            &script,
            &format!("export {}\n", export_path.display()),
        );
        assert!(result.is_ok(), "{result:?}");
        assert!(output.contains("exported 503 events"), "{output}");

        // The SECOND `log/events` request (id 2) must ask `from_seq: 500` — derived from
        // page one's last returned event — never the bogus `next_seq: 99999` it was handed.
        let sent = sink.text();
        let second_request: serde_json::Value = sent
            .lines()
            .find(|l| l.contains("\"id\":2"))
            .map(|l| serde_json::from_str(l).expect("well-formed request line"))
            .expect("a second log/events request was sent");
        assert_eq!(second_request["method"], "log/events");
        assert_eq!(
            second_request["params"]["from_seq"], 500,
            "must page from the last RETURNED event's seq + 1, not next_seq: {sent}"
        );

        let contents = std::fs::read_to_string(&export_path).expect("export file exists");
        let lines: Vec<&str> = contents.lines().collect();
        assert_eq!(
            lines.len(),
            503,
            "all events across both pages were written"
        );
        for (i, line) in lines.iter().enumerate() {
            let event: Event = serde_json::from_str(line).expect("line decodes as an Event");
            assert_eq!(event.seq.0, i as u64, "seq must ascend from 0 with no gaps");
        }
    }

    /// Review-4 F10: `blob put` on a file over `MAX_BLOB_BYTES` must refuse LOCALLY, naming
    /// both the file's actual size and the limit, before ever calling `std::fs::read` — proven
    /// here by never wiring a server reply at all (`Connection::new`'s reader is an empty
    /// `Cursor`): if `dispatch` reached `send`, this test would hang or panic trying to decode
    /// a reply that was never scripted, rather than merely being slow. The file is created
    /// SPARSE (`File::set_len`, no actual write) so this test costs no real disk or memory
    /// for the oversized content — the whole point of the fix is that this file's bytes are
    /// never read.
    #[test]
    fn blob_put_refuses_an_oversized_file_before_reading_it() {
        let mut state = v1_state();
        let clock = FixedClock::new(1_700_000_000_000);
        let mut conn = Connection::new(Cursor::new(Vec::new()), Vec::new());
        let mut output = SharedBuf::default();

        let dir = TempDir::new("blob-put-oversized");
        let path = dir.path().join("oversized.bin");
        let file = std::fs::File::create(&path).expect("create sparse temp file");
        let oversized_len = MAX_BLOB_BYTES + 1;
        file.set_len(oversized_len).expect("set sparse file length");
        drop(file);

        let result = dispatch(
            &mut conn,
            &mut state,
            &clock,
            &mut output,
            Command::BlobPut {
                path: path.to_string_lossy().into_owned(),
            },
        );

        assert!(result.is_ok(), "{result:?}");
        assert!(
            !result.unwrap(),
            "an oversized blob put is a local refusal, not `quit`"
        );
        let text = output.text();
        assert!(
            text.contains(&oversized_len.to_string()),
            "expected the file's actual size named: {text}"
        );
        assert!(
            text.contains(&MAX_BLOB_BYTES.to_string()),
            "expected the limit named: {text}"
        );
    }
}
