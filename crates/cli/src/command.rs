//! Command grammar: turn a line into a typed `Command` (docs/design/cli-crate.md §4).
//!
//! Positional, shell-like, no flags: split on whitespace, first token is the verb, the rest is
//! the argument. This `match` is the entire parser — the entire justification for not taking
//! `clap` (Global Constraint 6: an eleven-command `match` on `&str` is smaller than the
//! dependency that would generate its help text).
//!
//! Pure string -> enum: no I/O, no `Connection` dependency.
//!
//! `repl::run` calls `parse` on every input line as of Task 6, and `main` prints `HELP`
//! directly (`--help`) as well as through the `help` command — the blanket
//! `#![allow(dead_code)]` that covered Tasks 2-5 (no caller yet) is gone; every item here is
//! reachable.

use std::fmt;

use hephaestus_protocol::HiddenFilter;

/// A parsed REPL command (docs/design/cli-crate.md §4).
#[derive(Clone, PartialEq, Debug)]
pub enum Command {
    /// `new [cwd] [model]` — create a session.
    New {
        /// Working directory; defaults to `.`.
        cwd: String,
        /// Model name; defaults to `none`.
        model: String,
    },
    /// `sessions` | `ls` [`--hidden` | `--all`] — list sessions. Plain lists the default
    /// (visible-only) listing (`HiddenFilter::Exclude`); `--hidden` lists ONLY hidden ones
    /// (`HiddenFilter::Only`, spec §3.3's "recently deleted" view); `--all` lists everything,
    /// hidden and visible (`HiddenFilter::Include`) — the REPL is the conformance tool
    /// (cli-crate.md §4.1), so `session/list` gaining a required `hidden` filter (Task 18)
    /// needs a way to exercise all three values, not just the default (Finding 10, review:
    /// `--all` was the one `HiddenFilter` value this REPL had no way to ask for at all).
    Sessions {
        /// Which sessions to list.
        hidden: HiddenFilter,
    },
    /// `models` — list the model roster (`models/list`, spec §4.2). The REPL is the
    /// conformance tool (cli-crate.md §4.1): a method no client exercises is a method nothing
    /// pins, and `models/list` had no REPL verb before this (Task 9).
    Models,
    /// `resume <id>` — resume a session.
    Resume {
        /// The session id to resume.
        session: String,
    },
    /// `close` — close the current session.
    Close,
    /// `delete <id>` — hide a session (`session/delete`, Task 18: a SOFT delete, spec §3.3).
    /// Named `delete` on the wire but not necessarily current: unlike `close`, this can name
    /// ANY session id, not just the one the REPL is sitting on — hiding is a listing property,
    /// not tied to being "on" a session (spec §3.4's orthogonality with `close`).
    Delete {
        /// The session id to hide.
        session: String,
    },
    /// `say <text>` — submit a turn.
    Say {
        /// The message text, taken verbatim from the rest of the line.
        text: String,
    },
    /// `context` | `ctx` — render the current context.
    Context,
    /// `log [from] [limit] [kind…]` — fetch a page of events.
    Log {
        /// Starting seq (inclusive); defaults to `0`.
        from: u64,
        /// Maximum number of events; defaults to `50`.
        limit: u32,
        /// Kind filters; defaults to none (no filtering).
        kinds: Vec<String>,
    },
    /// `seq <n> [n…]` — fetch events by seq, for provenance resolution.
    Seq {
        /// The seqs to fetch.
        seqs: Vec<u64>,
    },
    /// `watch` — subscribe to server notifications.
    Watch,
    /// `unwatch` — unsubscribe from server notifications.
    Unwatch,
    /// `wait [n]` — block reading until `n` notifications arrive, or EOF.
    Wait {
        /// Number of notifications to wait for; defaults to `1`.
        count: usize,
    },
    /// `export <path>` — export the session log.
    Export {
        /// Destination path.
        path: String,
    },
    /// `raw <json>` — write the line verbatim, the protocol-proving escape hatch (§4.1).
    Raw {
        /// The raw line, taken verbatim from the rest of the line.
        line: String,
    },
    /// `blob put <path>` — reads a local file, base64-encodes it, and stores it via `blob/put`
    /// (Task 19, spec Ruling B3a: the REPL is the conformance tool for a `Blobs` method the
    /// TUI never calls).
    BlobPut {
        /// Local filesystem path to read.
        path: String,
    },
    /// `blob get <hash>` — fetches one stored blob's metadata and byte count via `blob/get`.
    /// Never prints the bytes (Ruling B3a).
    BlobGet {
        /// The content address to fetch.
        hash: String,
    },
    /// `wire on|off` — echo every frame both directions.
    Wire {
        /// Whether wire echoing is enabled.
        on: bool,
    },
    /// `skills` — calls `skill/list` (Task 11/12: no such method exists yet, so this verb
    /// makes no request today) and renders the three lists: available, skipped, and their
    /// reasons (skills.md §10.3, plan Task 15). The REPL is the conformance tool
    /// (cli-crate.md §4.1), so the renderer is shaped for the real response now even though
    /// it can only be handed an empty one until Task 11/12 lands.
    Skills,
    /// `skill <name> [args]` — submits a turn carrying ONE `SkillInvocation` and NO
    /// content, the minimal legal submission (skills.md §7.1/§7.2, §10.3; protocol
    /// `request.rs` test 3).
    Skill {
        /// The skill's frontmatter `name`.
        name: String,
        /// Free-form arguments, verbatim; `None` when none were given.
        arguments: Option<String>,
    },
    /// `help` — print usage.
    Help,
    /// `quit` — exit the REPL.
    Quit,
    /// Blank line or a `#` comment — scripts and transcripts stay pasteable.
    Nothing,
}

/// Why a line failed to parse.
#[derive(Clone, PartialEq, Debug)]
pub enum ParseError {
    /// The first token isn't a recognized verb.
    Unknown {
        /// The unrecognized verb, as typed.
        verb: String,
    },
    /// A verb was given without a required argument.
    MissingArgument {
        /// The verb that needed the argument.
        verb: &'static str,
        /// What was expected, for the error message.
        expected: &'static str,
    },
    /// An argument that should have parsed as a number didn't.
    BadNumber {
        /// The verb that needed the number.
        verb: &'static str,
        /// The token that failed to parse.
        got: String,
    },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::Unknown { verb } => {
                write!(f, "unknown command {verb:?} (try `help`)")
            }
            ParseError::MissingArgument { verb, expected } => {
                write!(f, "`{verb}` needs {expected}")
            }
            ParseError::BadNumber { verb, got } => {
                write!(f, "`{verb}`: {got:?} is not a number")
            }
        }
    }
}

/// Splits on whitespace; the first token is the verb. `say` and `raw` take the REST OF THE LINE
/// verbatim (no quote processing) — a message containing quotes must survive intact, and `raw`
/// must be able to carry arbitrary JSON.
///
/// Total: never panics, on any input.
pub fn parse(line: &str) -> Result<Command, ParseError> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return Ok(Command::Nothing);
    }

    let (verb, rest) = match trimmed.split_once(char::is_whitespace) {
        Some((verb, rest)) => (verb, rest.trim_start()),
        None => (trimmed, ""),
    };

    match verb {
        "new" => {
            let mut parts = rest.split_whitespace();
            let cwd = parts.next().unwrap_or(".").to_string();
            let model = parts.next().unwrap_or("none").to_string();
            Ok(Command::New { cwd, model })
        }
        "sessions" | "ls" => match first_token(rest) {
            None => Ok(Command::Sessions {
                hidden: HiddenFilter::Exclude,
            }),
            Some("--hidden") => Ok(Command::Sessions {
                hidden: HiddenFilter::Only,
            }),
            Some("--all") => Ok(Command::Sessions {
                hidden: HiddenFilter::Include,
            }),
            Some(_) => Err(ParseError::MissingArgument {
                verb: "sessions",
                expected: "no argument, --hidden, or --all",
            }),
        },
        "models" => Ok(Command::Models),
        "resume" => {
            let session = first_token(rest).ok_or(ParseError::MissingArgument {
                verb: "resume",
                expected: "a session id",
            })?;
            Ok(Command::Resume {
                session: session.to_string(),
            })
        }
        "close" => Ok(Command::Close),
        "delete" => {
            let session = first_token(rest).ok_or(ParseError::MissingArgument {
                verb: "delete",
                expected: "a session id",
            })?;
            Ok(Command::Delete {
                session: session.to_string(),
            })
        }
        "say" => {
            if rest.is_empty() {
                return Err(ParseError::MissingArgument {
                    verb: "say",
                    expected: "text",
                });
            }
            Ok(Command::Say {
                text: rest.to_string(),
            })
        }
        "context" | "ctx" => Ok(Command::Context),
        "log" => parse_log(rest),
        "seq" => parse_seq(rest),
        "watch" => Ok(Command::Watch),
        "unwatch" => Ok(Command::Unwatch),
        "wait" => parse_wait(rest),
        "export" => {
            let path = first_token(rest).ok_or(ParseError::MissingArgument {
                verb: "export",
                expected: "a path",
            })?;
            Ok(Command::Export {
                path: path.to_string(),
            })
        }
        "raw" => {
            if rest.is_empty() {
                return Err(ParseError::MissingArgument {
                    verb: "raw",
                    expected: "a json line",
                });
            }
            Ok(Command::Raw {
                line: rest.to_string(),
            })
        }
        "blob" => parse_blob(rest),
        "wire" => parse_wire(rest),
        "skills" => Ok(Command::Skills),
        "skill" => parse_skill(rest),
        "help" => Ok(Command::Help),
        "quit" => Ok(Command::Quit),
        other => Err(ParseError::Unknown {
            verb: other.to_string(),
        }),
    }
}

/// `skill <name> [args]` — `name` is required; everything after it is the verbatim argument
/// string, `None` when empty (skills.md §7.2, §10.3).
fn parse_skill(rest: &str) -> Result<Command, ParseError> {
    let name = first_token(rest).ok_or(ParseError::MissingArgument {
        verb: "skill",
        expected: "a skill name",
    })?;
    let arguments = rest[name.len()..].trim();
    Ok(Command::Skill {
        name: name.to_string(),
        arguments: (!arguments.is_empty()).then(|| arguments.to_string()),
    })
}

/// The first whitespace-delimited token of `s`, or `None` if `s` has none.
fn first_token(s: &str) -> Option<&str> {
    s.split_whitespace().next()
}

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
        let n = tok.parse::<u64>().map_err(|_| ParseError::BadNumber {
            verb: "seq",
            got: tok.to_string(),
        })?;
        seqs.push(n);
    }

    Ok(Command::Seq { seqs })
}

fn parse_wait(rest: &str) -> Result<Command, ParseError> {
    match first_token(rest) {
        Some(tok) => {
            let count = tok.parse::<usize>().map_err(|_| ParseError::BadNumber {
                verb: "wait",
                got: tok.to_string(),
            })?;
            Ok(Command::Wait { count })
        }
        None => Ok(Command::Wait { count: 1 }),
    }
}

fn parse_wire(rest: &str) -> Result<Command, ParseError> {
    match first_token(rest) {
        Some("on") => Ok(Command::Wire { on: true }),
        Some("off") => Ok(Command::Wire { on: false }),
        _ => Err(ParseError::MissingArgument {
            verb: "wire",
            expected: "on or off",
        }),
    }
}

/// `blob put <path>` / `blob get <hash>` — a two-word verb, the same shape as `wire on|off`:
/// the sub-verb picks the arm, the rest of the line is that arm's one argument.
fn parse_blob(rest: &str) -> Result<Command, ParseError> {
    let (sub, sub_rest) = match rest.split_once(char::is_whitespace) {
        Some((sub, sub_rest)) => (sub, sub_rest.trim_start()),
        None => (rest, ""),
    };
    match sub {
        "put" => {
            let path = first_token(sub_rest).ok_or(ParseError::MissingArgument {
                verb: "blob put",
                expected: "a file path",
            })?;
            Ok(Command::BlobPut {
                path: path.to_string(),
            })
        }
        "get" => {
            let hash = first_token(sub_rest).ok_or(ParseError::MissingArgument {
                verb: "blob get",
                expected: "a content hash",
            })?;
            Ok(Command::BlobGet {
                hash: hash.to_string(),
            })
        }
        "" => Err(ParseError::MissingArgument {
            verb: "blob",
            expected: "put <path> or get <hash>",
        }),
        other => Err(ParseError::Unknown {
            verb: format!("blob {other}"),
        }),
    }
}

/// The `help` text, including the `rlwrap hephaestus repl` note for line editing (spec §5.4).
pub const HELP: &str = "\
Commands:
  new [cwd] [model]           start a session (cwd defaults to '.', model to 'none')
  sessions | ls [--hidden|--all] list sessions (--hidden: only hidden; --all: hidden and visible)
  models                       list the model roster
  resume <id>                  resume a session
  close                        close the current session
  delete <id>                  hide a session (soft delete; session/resume still works)
  say <text>                   submit a turn
  context | ctx                 render the current context
  log [from] [limit] [kind…]    fetch events (from defaults to 0, limit to 50)
  seq <n> [n…]                  fetch events by seq (provenance resolution)
  watch / unwatch                subscribe / unsubscribe to notifications
  wait [n]                       block until n notifications arrive (default 1)
  export <path>                  export the session log
  raw <json>                     send a raw JSON-RPC line verbatim
  blob put <path>                store a local image, print its hash/mime/dimensions/size
  blob get <hash>                fetch a stored image's metadata and byte count (never the bytes)
  wire on|off                    echo every frame both directions
  skills                         list known skills (name, description, skipped + reason)
  skill <name> [args]            submit a turn invoking one skill, no other content
  help                           this text
  quit                           exit

Blank lines and lines starting with '#' are accepted and do nothing (scripts and
transcripts stay pasteable).

No line editing here — the REPL is a throwaway ratatui replaces. Run it under
`rlwrap hephaestus repl` for history, search, and readline-style editing.
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_verb_parses() {
        let cases: Vec<(&str, Command)> = vec![
            (
                "new",
                Command::New {
                    cwd: ".".to_string(),
                    model: "none".to_string(),
                },
            ),
            (
                "new /tmp/proj",
                Command::New {
                    cwd: "/tmp/proj".to_string(),
                    model: "none".to_string(),
                },
            ),
            (
                "new /tmp/proj gpt-4",
                Command::New {
                    cwd: "/tmp/proj".to_string(),
                    model: "gpt-4".to_string(),
                },
            ),
            (
                "sessions",
                Command::Sessions {
                    hidden: HiddenFilter::Exclude,
                },
            ),
            (
                "ls",
                Command::Sessions {
                    hidden: HiddenFilter::Exclude,
                },
            ),
            (
                "sessions --hidden",
                Command::Sessions {
                    hidden: HiddenFilter::Only,
                },
            ),
            (
                "sessions --all",
                Command::Sessions {
                    hidden: HiddenFilter::Include,
                },
            ),
            (
                "ls --all",
                Command::Sessions {
                    hidden: HiddenFilter::Include,
                },
            ),
            ("models", Command::Models),
            (
                "resume abc123",
                Command::Resume {
                    session: "abc123".to_string(),
                },
            ),
            ("close", Command::Close),
            (
                "delete abc123",
                Command::Delete {
                    session: "abc123".to_string(),
                },
            ),
            (
                "say hi",
                Command::Say {
                    text: "hi".to_string(),
                },
            ),
            ("context", Command::Context),
            ("ctx", Command::Context),
            (
                "log",
                Command::Log {
                    from: 0,
                    limit: 50,
                    kinds: vec![],
                },
            ),
            (
                "seq 4 9 12",
                Command::Seq {
                    seqs: vec![4, 9, 12],
                },
            ),
            ("watch", Command::Watch),
            ("unwatch", Command::Unwatch),
            ("wait", Command::Wait { count: 1 }),
            ("wait 3", Command::Wait { count: 3 }),
            (
                "export out.json",
                Command::Export {
                    path: "out.json".to_string(),
                },
            ),
            (
                "raw {\"a\":1}",
                Command::Raw {
                    line: "{\"a\":1}".to_string(),
                },
            ),
            (
                "blob put ./screenshot.png",
                Command::BlobPut {
                    path: "./screenshot.png".to_string(),
                },
            ),
            (
                "blob get 9f2b",
                Command::BlobGet {
                    hash: "9f2b".to_string(),
                },
            ),
            ("wire on", Command::Wire { on: true }),
            ("wire off", Command::Wire { on: false }),
            ("skills", Command::Skills),
            (
                "skill code-review",
                Command::Skill {
                    name: "code-review".to_string(),
                    arguments: None,
                },
            ),
            (
                "skill code-review src/auth.rs",
                Command::Skill {
                    name: "code-review".to_string(),
                    arguments: Some("src/auth.rs".to_string()),
                },
            ),
            ("help", Command::Help),
            ("quit", Command::Quit),
        ];

        for (input, expected) in cases {
            assert_eq!(parse(input), Ok(expected), "input: {input:?}");
        }
    }

    // Task 19 test 5: the parser table gains `blob put`/`blob get`, plus an unknown-argument
    // case — `blob` followed by neither `put` nor `get`.
    #[test]
    fn blob_requires_put_or_get_and_rejects_anything_else() {
        assert_eq!(
            parse("blob"),
            Err(ParseError::MissingArgument {
                verb: "blob",
                expected: "put <path> or get <hash>",
            })
        );
        assert_eq!(
            parse("blob put"),
            Err(ParseError::MissingArgument {
                verb: "blob put",
                expected: "a file path",
            })
        );
        assert_eq!(
            parse("blob get"),
            Err(ParseError::MissingArgument {
                verb: "blob get",
                expected: "a content hash",
            })
        );
        assert_eq!(
            parse("blob delete somehash"),
            Err(ParseError::Unknown {
                verb: "blob delete".to_string(),
            })
        );
    }

    #[test]
    fn say_takes_the_rest_of_the_line_verbatim() {
        let got = parse("say  hello,  \"world\"  ").unwrap();
        assert_eq!(
            got,
            Command::Say {
                text: "hello,  \"world\"".to_string()
            }
        );
    }

    #[test]
    fn raw_takes_the_rest_verbatim() {
        let json =
            r#"{"jsonrpc":"2.0","id":9,"method":"turn/submit","params":{"a": 1, "b": [1, 2]}}"#;
        let line = format!("raw {json}");
        let got = parse(&line).unwrap();
        assert_eq!(
            got,
            Command::Raw {
                line: json.to_string()
            }
        );
    }

    #[test]
    fn log_defaults_and_overrides() {
        assert_eq!(
            parse("log").unwrap(),
            Command::Log {
                from: 0,
                limit: 50,
                kinds: vec![],
            }
        );
        assert_eq!(
            parse("log 10 5 metric stream_delta").unwrap(),
            Command::Log {
                from: 10,
                limit: 5,
                kinds: vec!["metric".to_string(), "stream_delta".to_string()],
            }
        );
    }

    #[test]
    fn seq_parses_a_list() {
        assert_eq!(
            parse("seq 4 9 12").unwrap(),
            Command::Seq {
                seqs: vec![4, 9, 12]
            }
        );
        assert_eq!(
            parse("seq"),
            Err(ParseError::MissingArgument {
                verb: "seq",
                expected: "one or more seq numbers",
            })
        );
    }

    #[test]
    fn bad_numbers_are_reported() {
        assert_eq!(
            parse("log x"),
            Err(ParseError::BadNumber {
                verb: "log",
                got: "x".to_string(),
            })
        );
        assert_eq!(
            parse("seq 4 x"),
            Err(ParseError::BadNumber {
                verb: "seq",
                got: "x".to_string(),
            })
        );
        assert_eq!(
            parse("wait x"),
            Err(ParseError::BadNumber {
                verb: "wait",
                got: "x".to_string(),
            })
        );
    }

    #[test]
    fn unknown_verb_is_reported() {
        assert_eq!(
            parse("frobnicate"),
            Err(ParseError::Unknown {
                verb: "frobnicate".to_string(),
            })
        );
    }

    #[test]
    fn blank_and_comment_lines_are_nothing() {
        assert_eq!(parse(""), Ok(Command::Nothing));
        assert_eq!(parse("   "), Ok(Command::Nothing));
        assert_eq!(parse("# a comment"), Ok(Command::Nothing));
    }

    #[test]
    fn wire_requires_on_or_off() {
        assert_eq!(
            parse("wire"),
            Err(ParseError::MissingArgument {
                verb: "wire",
                expected: "on or off",
            })
        );
        assert_eq!(
            parse("wire maybe"),
            Err(ParseError::MissingArgument {
                verb: "wire",
                expected: "on or off",
            })
        );
    }

    #[test]
    fn missing_arguments_are_reported() {
        assert_eq!(
            parse("resume"),
            Err(ParseError::MissingArgument {
                verb: "resume",
                expected: "a session id",
            })
        );
        assert_eq!(
            parse("export"),
            Err(ParseError::MissingArgument {
                verb: "export",
                expected: "a path",
            })
        );
        assert_eq!(
            parse("say"),
            Err(ParseError::MissingArgument {
                verb: "say",
                expected: "text",
            })
        );
        assert_eq!(
            parse("raw"),
            Err(ParseError::MissingArgument {
                verb: "raw",
                expected: "a json line",
            })
        );
        assert_eq!(
            parse("delete"),
            Err(ParseError::MissingArgument {
                verb: "delete",
                expected: "a session id",
            })
        );
        // Task 15 test (1): `skill` with no arguments at all is a named `MissingArgument`,
        // the same shape every other required-argument verb above uses.
        assert_eq!(
            parse("skill"),
            Err(ParseError::MissingArgument {
                verb: "skill",
                expected: "a skill name",
            })
        );
    }

    /// `sessions`/`ls` take no argument except the literals `--hidden` and `--all`; anything
    /// else is reported rather than silently ignored.
    #[test]
    fn sessions_rejects_an_unrecognised_argument() {
        assert_eq!(
            parse("sessions --bogus"),
            Err(ParseError::MissingArgument {
                verb: "sessions",
                expected: "no argument, --hidden, or --all",
            })
        );
    }

    #[test]
    fn parse_never_panics() {
        let inputs = [
            "",
            "   ",
            "\t\n",
            "#",
            "# comment with 🎉 emoji",
            "say",
            "raw",
            "new    ",
            "\u{0}\u{1}\u{2}",
            "🚀 unicode verb",
            &"x".repeat(10_000),
            "log -1",
            "seq -- ",
            "wire\ton",
            "\"quoted \\\" verb\"",
            "skill",
            "skill   ",
            "skill 🚀-name args",
        ];
        for input in inputs {
            let _ = parse(input);
        }
    }

    #[test]
    fn display_messages_are_human_readable() {
        assert_eq!(
            ParseError::Unknown {
                verb: "nope".to_string()
            }
            .to_string(),
            "unknown command \"nope\" (try `help`)"
        );
        assert_eq!(
            ParseError::MissingArgument {
                verb: "wire",
                expected: "on or off",
            }
            .to_string(),
            "`wire` needs on or off"
        );
        assert_eq!(
            ParseError::BadNumber {
                verb: "log",
                got: "x".to_string(),
            }
            .to_string(),
            "`log`: \"x\" is not a number"
        );
    }
}
