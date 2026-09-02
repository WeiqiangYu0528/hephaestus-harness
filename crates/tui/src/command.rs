//! Slash-command grammar (plan Task 8; spec tui-crate.md §5.3).
//!
//! Everything that mirrors a REPL verb is prefixed with `/` so plain text can be `say`
//! (spec §5.3). The parser is a `match` on `&str`, no `clap` — the same reasoning as cli
//! spec §4: a seven-command match is smaller than the dependency that would generate its
//! help text. `/log` and `/seq` keep the REPL's positional grammar verbatim
//! (cli `command.rs::parse_log`/`parse_seq`), because "same grammar as the REPL's `log`"
//! is the plan's wording, not a paraphrase.
//!
//! Deliberately **not** carried over (spec §5.3): `raw` (the REPL keeps the
//! conformance-tool job), `wait` (obsolete under the reader thread), `watch`/`unwatch`
//! (subsumed by the session screen's own subscription).

use std::fmt;

/// A parsed slash command (spec §5.3's table, extended by the v2 UX — spec §5 (v2)).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Command {
    /// `/sessions` — open the sessions overlay over the chat (spec §5 (v2): the demoted
    /// picker).
    Sessions,
    /// `/new` — create a fresh session in the process cwd, no prompts (spec §5 (v2)).
    New,
    /// `/status` — capabilities served/not-yet, protocol/schema/server versions, session
    /// id, cwd, and the model roster (spec §5 (v2): the roster that left the status bar
    /// lives here; tui-crate.md §5.8).
    Status,
    /// `/model [name]` — with no name, open the model picker overlay; with a name, switch
    /// directly (tui-crate.md §5.8). A switch starts a NEW session in the cwd: a session's
    /// model is fixed at its start.
    Model {
        /// The choice to switch to — matched against the roster by name (exact), then
        /// model tag (exact); `None` opens the picker.
        name: Option<String>,
    },
    /// `/context` — `log/context`; renders the `ContextView` as a transcript block.
    Context,
    /// `/log [from] [limit] [kind…]` — `log/events`, same grammar as the REPL's `log`.
    Log {
        /// Starting seq (inclusive); defaults to `0` (cli `command.rs` default).
        from: u64,
        /// Maximum number of events; defaults to `50` (cli `command.rs` default).
        limit: u32,
        /// Kind filters; empty means no filtering.
        kinds: Vec<String>,
    },
    /// `/seq <n> [n…]` — `log/eventsBySeq`, the provenance walk of cli spec §5.2 one
    /// keystroke closer.
    Seq {
        /// The seqs to fetch.
        seqs: Vec<u64>,
    },
    /// `/export <path>` — pages `log/events` from `Seq(0)` and writes the file client-side
    /// (`log/export` left the wire, gateway-crate.md §9).
    Export {
        /// Destination path.
        path: String,
    },
    /// `/wire` — toggle: every frame both directions rendered as dim lines in the
    /// transcript (spec §5.3).
    Wire,
    /// `/compact` — `turn/compact { session, range: None, strategy: None }` (compaction.md
    /// §6.1, §9.1 item 2, compaction-plan.md Task 13): the harness owns the cut, so this
    /// command carries no argument — the inverse of `/model`'s own rule, where a MISSING
    /// name opens the picker. Here an argument is the thing rejected
    /// ([`ParseError::UnexpectedArgument`]), mirroring `web/src/runtime/commands.ts`'s
    /// `parseCommand` (`case "compact"`) verbatim: `rest === undefined` is the only accepted
    /// shape in either client.
    Compact,
    /// `/help` — keys, commands, and the honesty notices (spec §5.3).
    Help,
    /// `/quit` — restore terminal, drop write half, exit (spec §5.3).
    Quit,
}

/// Why a line failed to parse as a slash command. Rendered as a **local** error block —
/// nothing is sent (plan Task 8 test 1).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ParseError {
    /// A bare `/` with no verb behind it.
    Bare,
    /// The verb after `/` isn't a recognized command.
    Unknown {
        /// The unrecognized verb, as typed (without the slash).
        verb: String,
    },
    /// A verb was given without a required argument.
    MissingArgument {
        /// The command that needed the argument.
        verb: &'static str,
        /// What was expected, for the error message.
        expected: &'static str,
    },
    /// An argument that should have parsed as a number didn't.
    BadNumber {
        /// The command that needed the number.
        verb: &'static str,
        /// The token that failed to parse.
        got: String,
    },
    /// A verb that takes no argument was given one — `/compact`'s own rule (compaction.md
    /// §6.1: the harness owns the cut, so there is nothing here for an argument to name),
    /// the shape `web/src/runtime/commands.ts`'s `parseCommand` renders as `"unknown"` for
    /// the identical reason.
    UnexpectedArgument {
        /// The command that takes no argument.
        verb: &'static str,
        /// The unexpected text after it.
        got: String,
    },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::Bare => write!(f, "a bare `/` names no command (try /help)"),
            ParseError::Unknown { verb } => {
                write!(f, "unknown command /{verb} (try /help)")
            }
            ParseError::MissingArgument { verb, expected } => {
                write!(f, "/{verb} needs {expected} (try /help)")
            }
            ParseError::BadNumber { verb, got } => {
                write!(f, "/{verb}: {got:?} is not a number (try /help)")
            }
            ParseError::UnexpectedArgument { verb, got } => {
                write!(f, "/{verb} takes no argument (got {got:?}); try /help")
            }
        }
    }
}

/// Parse one input line that starts with `/` into a [`Command`].
///
/// The caller (the session screen) routes only `/`-prefixed lines here — plain text is
/// `say` and never reaches this function (spec §5.3; plan Task 8's done criterion). A line
/// without the prefix parses as [`ParseError::Unknown`] naming its first token, so a
/// misrouted call is an error, never a silent success.
pub fn parse(line: &str) -> Result<Command, ParseError> {
    let trimmed = line.trim();
    let stripped = trimmed.strip_prefix('/').unwrap_or(trimmed);
    let (verb, rest) = match stripped.split_once(char::is_whitespace) {
        Some((verb, rest)) => (verb, rest.trim()),
        None => (stripped, ""),
    };
    match verb {
        "" => Err(ParseError::Bare),
        "sessions" => Ok(Command::Sessions),
        "new" => Ok(Command::New),
        "status" => Ok(Command::Status),
        "model" => Ok(Command::Model {
            // The whole remainder is the name: config profile keys are free strings, and
            // an exact match (tui-crate.md §5.8) needs the exact text as typed.
            name: (!rest.is_empty()).then(|| rest.to_string()),
        }),
        "context" => Ok(Command::Context),
        "log" => parse_log(rest),
        "seq" => parse_seq(rest),
        "export" => match rest.split_whitespace().next() {
            Some(path) => Ok(Command::Export {
                path: path.to_string(),
            }),
            None => Err(ParseError::MissingArgument {
                verb: "export",
                expected: "a path",
            }),
        },
        "wire" => Ok(Command::Wire),
        // The harness owns the cut (compaction.md §6.1) — an argument names nothing to
        // apply it to, so it is REJECTED rather than silently ignored (the inverse of
        // `/model`'s "no name" rule, and the same "argument is the thing rejected" shape
        // `web/src/runtime/commands.ts`'s own `case "compact"` uses).
        "compact" => {
            if rest.is_empty() {
                Ok(Command::Compact)
            } else {
                Err(ParseError::UnexpectedArgument {
                    verb: "compact",
                    got: rest.to_string(),
                })
            }
        }
        "help" => Ok(Command::Help),
        "quit" => Ok(Command::Quit),
        other => Err(ParseError::Unknown {
            verb: other.to_string(),
        }),
    }
}

/// `/log [from] [limit] [kind…]` — the REPL's positional grammar, defaults included
/// (cli `command.rs::parse_log`: from 0, limit 50).
fn parse_log(rest: &str) -> Result<Command, ParseError> {
    let mut parts = rest.split_whitespace();
    let from = match parts.next() {
        Some(tok) => tok.parse::<u64>().map_err(|_| ParseError::BadNumber {
            verb: "log",
            got: tok.to_string(),
        })?,
        None => 0,
    };
    let limit = match parts.next() {
        Some(tok) => tok.parse::<u32>().map_err(|_| ParseError::BadNumber {
            verb: "log",
            got: tok.to_string(),
        })?,
        None => 50,
    };
    let kinds = parts.map(str::to_string).collect();
    Ok(Command::Log { from, limit, kinds })
}

/// `/seq <n> [n…]` — at least one seq, all numeric (cli `command.rs::parse_seq`).
fn parse_seq(rest: &str) -> Result<Command, ParseError> {
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.is_empty() {
        return Err(ParseError::MissingArgument {
            verb: "seq",
            expected: "one or more seq numbers",
        });
    }
    let mut seqs = Vec::with_capacity(tokens.len());
    for tok in tokens {
        seqs.push(tok.parse::<u64>().map_err(|_| ParseError::BadNumber {
            verb: "seq",
            got: tok.to_string(),
        })?);
    }
    Ok(Command::Seq { seqs })
}

/// The `/help` text (spec §5.3, reworded for the v2 UX — spec §5 (v2)): keys, commands,
/// and the honesty notices. Spec §10's retirement fired in two stages, both on 2026-08-22:
/// first the server's reader/writer split (server-crate.md §6.4) retired the burst notice
/// — events stream live — and then this client's affordances landed, retiring the
/// client-gap notice that replaced it. THIRD retirement, compaction-plan.md Task 13
/// (compaction.md §6.3): `Capability::Compaction` moved into `served` at Task 9/10, so the
/// notice that named it as the one honestly-unserved capability is now false and is
/// retired the same way the other two were — deleted, not reworded, the same tripwire shape
/// `help_retires_the_burst_and_the_client_gap_and_lists_the_affordance_keys` already uses.
/// The keys section documents the three new affordances, because a key nobody knows about
/// is not an affordance.
pub const HELP: &str = "\
keys
  Enter        send the message; while a turn runs it STEERS the running turn
  ↑ / ↓        input history (at a line boundary)
  PgUp / PgDn  scroll the transcript
  Esc          close the modal, else clear the composer, else interrupt the turn
  a / A / d    answer an approval prompt: allow once / allow always / deny
               (Esc also denies; the prompt owns the keyboard while it is up)
  Ctrl+C       quit
commands
  /sessions              switch, create, or close sessions (overlay)
  /new                   start a fresh session in this directory
  /model [name]          pick a model — a switch starts a NEW session
                         (a session's model is fixed at its start)
  /status                capabilities, versions, session id, cwd, models
  /context               show the model-visible context
  /log [from] [limit] [kind…]   fetch a page of raw events
  /seq <n> [n…]          fetch events by seq (provenance walk)
  /export <path>         export the session log as JSONL
  /compact               compact this session's history now (the harness
                         chooses the cut; compaction.md §6.1)
  /wire                  toggle the raw wire view (frames + event lines)
  /help                  this text
  /quit                  exit
honesty notices
  steering and approvals are SERVED and ANSWERED: a tool the policy wants to
  ask about opens the approval prompt above, Esc interrupts a running turn at
  its next step boundary (a running tool finishes first), and Enter mid-turn
  steers rather than queueing (server-crate.md §6.4.4-§6.4.5)";

#[cfg(test)]
mod tests {
    use super::*;

    // Plan Task 8 test (1): the parser table — every command, an unknown `/verb`, a bare `/`.
    #[test]
    fn parser_table_covers_every_command() {
        assert_eq!(parse("/sessions"), Ok(Command::Sessions));
        assert_eq!(parse("/new"), Ok(Command::New));
        assert_eq!(parse("/status"), Ok(Command::Status));
        // /model: no args opens the picker; a name is the exact-match switch — the whole
        // remainder, as typed (tui-crate.md §5.8).
        assert_eq!(parse("/model"), Ok(Command::Model { name: None }));
        assert_eq!(
            parse("/model sonnet"),
            Ok(Command::Model {
                name: Some("sonnet".to_string()),
            })
        );
        assert_eq!(
            parse("/model claude-sonnet-4-5"),
            Ok(Command::Model {
                name: Some("claude-sonnet-4-5".to_string()),
            })
        );
        assert_eq!(parse("/context"), Ok(Command::Context));
        assert_eq!(
            parse("/log"),
            Ok(Command::Log {
                from: 0,
                limit: 50,
                kinds: vec![],
            }),
            "defaults mirror the REPL's log grammar (cli command.rs)"
        );
        assert_eq!(
            parse("/log 5 10 user_message shadow"),
            Ok(Command::Log {
                from: 5,
                limit: 10,
                kinds: vec!["user_message".to_string(), "shadow".to_string()],
            })
        );
        assert_eq!(parse("/seq 3 7"), Ok(Command::Seq { seqs: vec![3, 7] }));
        assert_eq!(
            parse("/export /tmp/s.jsonl"),
            Ok(Command::Export {
                path: "/tmp/s.jsonl".to_string(),
            })
        );
        assert_eq!(parse("/wire"), Ok(Command::Wire));
        // /compact takes no argument — the harness owns the cut (compaction.md §6.1,
        // compaction-plan.md Task 13).
        assert_eq!(parse("/compact"), Ok(Command::Compact));
        assert_eq!(parse("/help"), Ok(Command::Help));
        assert_eq!(parse("/quit"), Ok(Command::Quit));
        // Leading/trailing whitespace is tolerated: the editor submits the line verbatim.
        assert_eq!(parse("  /quit  "), Ok(Command::Quit));
    }

    #[test]
    fn unknown_verb_and_bare_slash_are_local_errors() {
        assert_eq!(
            parse("/bogus"),
            Err(ParseError::Unknown {
                verb: "bogus".to_string(),
            })
        );
        assert_eq!(parse("/"), Err(ParseError::Bare));
    }

    #[test]
    fn missing_and_malformed_arguments_are_named() {
        assert_eq!(
            parse("/seq"),
            Err(ParseError::MissingArgument {
                verb: "seq",
                expected: "one or more seq numbers",
            })
        );
        assert_eq!(
            parse("/seq x"),
            Err(ParseError::BadNumber {
                verb: "seq",
                got: "x".to_string(),
            })
        );
        assert_eq!(
            parse("/export"),
            Err(ParseError::MissingArgument {
                verb: "export",
                expected: "a path",
            })
        );
        assert_eq!(
            parse("/log x"),
            Err(ParseError::BadNumber {
                verb: "log",
                got: "x".to_string(),
            })
        );
    }

    // Task 13 test: /compact rejects an argument (compaction.md §6.1 — the harness owns the
    // cut, so there is nothing here for an argument to name) — the same "argument is the
    // thing rejected" shape `web/src/runtime/commands.ts`'s own `case "compact"` uses.
    #[test]
    fn compact_rejects_an_argument() {
        assert_eq!(
            parse("/compact now"),
            Err(ParseError::UnexpectedArgument {
                verb: "compact",
                got: "now".to_string(),
            })
        );
        let text = ParseError::UnexpectedArgument {
            verb: "compact",
            got: "now".to_string(),
        }
        .to_string();
        assert!(text.contains("compact"), "{text}");
        assert!(text.contains("now"), "{text}");
        assert!(text.contains("/help"), "{text}");
    }

    #[test]
    fn parse_errors_render_a_usable_message() {
        let text = ParseError::Unknown {
            verb: "bogus".to_string(),
        }
        .to_string();
        assert!(text.contains("bogus"), "{text}");
        assert!(text.contains("/help"), "{text}");
        let text = ParseError::Bare.to_string();
        assert!(text.contains("/help"), "{text}");
    }

    #[test]
    fn help_retires_the_burst_and_the_client_gap_and_lists_the_affordance_keys() {
        // Spec §10's retirement, FIRED 2026-08-22 (server-crate.md §6.4 landed): the burst
        // explanation is a lie now that events stream at append time, so /help must NOT
        // carry it — this assertion is the tripwire that keeps it retired.
        assert!(
            !HELP.contains("burst"),
            "the burst notice must stay retired: {HELP}"
        );
        // SECOND RETIREMENT, same day: the client-gap notice that replaced the burst one
        // ("no affordance", "auto-denied") became false the moment the approval modal, the
        // Esc-interrupt, and mid-turn steering landed. The tripwire now points the other
        // way — these phrases must be GONE, and the affordances documented instead.
        assert!(
            !HELP.contains("no affordance"),
            "the client-gap notice must stay retired: {HELP}"
        );
        assert!(
            !HELP.contains("auto-denied"),
            "the auto-deny claim must stay retired: {HELP}"
        );
        assert!(HELP.contains("approvals"));
        // The three affordance keys are documented — a key nobody knows about is not an
        // affordance.
        assert!(HELP.contains("allow once"));
        assert!(HELP.contains("allow always"));
        assert!(HELP.contains("deny"));
        assert!(HELP.contains("interrupt the turn"));
        assert!(HELP.contains("STEERS"));
        assert!(HELP.contains("/quit"));
        // The v2 command set and keys (spec §5 (v2)).
        assert!(HELP.contains("/sessions"));
        assert!(HELP.contains("/new"));
        assert!(HELP.contains("/status"));
        assert!(HELP.contains("Ctrl+C"));
        // /model, with its honesty note: a switch is a NEW session (tui-crate.md §5.8).
        assert!(HELP.contains("/model"));
        assert!(HELP.contains("fixed at its start"));
        // /compact, the v2 affordance compaction-plan.md Task 13 adds.
        assert!(HELP.contains("/compact"));
    }

    // THIRD retirement (compaction-plan.md Task 13, compaction.md §6.3): `Capability::
    // Compaction` moved into `served` at Task 9/10, so the notice naming it as the one
    // honestly-unserved capability is now FALSE — this tripwire points the other way, same
    // shape as the burst/no-affordance retirements above.
    #[test]
    fn compaction_notice_is_retired_now_that_it_is_served() {
        assert!(
            !HELP.contains("compaction is not served"),
            "compaction is served since Task 9/10 — the notice must stay retired: {HELP}"
        );
    }
}
