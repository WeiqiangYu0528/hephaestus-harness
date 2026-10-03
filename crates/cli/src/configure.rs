//! `hephaestus configure web-search`: the terminal way to give the `websearch` tool its Tavily
//! API key (docs/design/websearch.md, brief S4). The app's Settings card is the other way.
//!
//! The key goes in at a hidden prompt, or on stdin (`pbpaste | hephaestus configure web-search`),
//! and `hephaestus_server::credentials::CredentialStore` saves it in `<state dir>/credentials.json`
//! (`0600`). It is never accepted as an argument, because argv lands in shell history and in `ps`
//! for every user on the machine, and it is never printed: not by `--status`, not by an error.
//! [`parse`] repeats none of the arguments it refuses, for the same reason: an unexpected
//! argument might be a key.
//!
//! A library module like `state.rs`, so the logic is testable. `main.rs` is the one file in this
//! crate that touches stdin and stdout, so it passes them in. The one thing this module opens
//! itself is the terminal: `/dev/tty`, with `stty` to hide what is typed (no `unsafe`, no new
//! crate). That sits behind the [`Terminal`] trait so the one property that matters, that echo
//! comes back on whatever happens, is tested without a terminal.
//!
//! One limit, stated rather than hidden: Ctrl-C while the prompt is up ends the process before it
//! can restore echo. A shell redraws its prompt with echo on (zsh and bash do); otherwise
//! `stty echo` fixes the terminal.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use hephaestus_server::credentials::{
    CREDENTIALS_FILE_NAME, CredentialStore, KeySource, KeyStatus, TAVILY_API_KEY_ENV,
};

/// The prompt shown before the key is typed; it is printed followed by one space.
// PROVENANCE: brief S4's exact wording.
pub const PROMPT: &str = "Tavily API key (input hidden; get a free one at https://tavily.com):";

/// The most bytes read for the key line.
// PROVENANCE: four times the store's 256-byte key bound (brief S4's "1-256 bytes"): room for a
// line ending and stray padding, small enough that a wrong file piped in is never buffered whole.
// The store then refuses whatever is still over its own bound.
const MAX_KEY_LINE_BYTES: u64 = 1024;

/// The usage text: printed by `--help`, and under every refusal.
pub const USAGE: &str = "\
usage: hephaestus configure web-search [--clear | --status]
  (no flag)  save a Tavily API key: type or paste it at a hidden prompt, or pipe it in
             (pbpaste | hephaestus configure web-search)
  --status   say whether a key is configured and where it comes from; never prints it
  --clear    remove the saved key (the TAVILY_API_KEY environment variable is not touched)";

/// Why a key on the command line is refused. Fixed text: it is shown whatever the argument was.
const KEY_ON_ARGV: &str = "a key is never accepted on the command line: it would be kept in your \
shell history and shown to every user by `ps`; run `hephaestus configure web-search` and type or \
paste it at the prompt, or pipe it in (pbpaste | hephaestus configure web-search)";

/// What `hephaestus configure …` was asked to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Print the usage text.
    Help,
    /// Ask for a key and save it (`web-search` alone).
    SetKey,
    /// Report whether a key is configured, and from where (`--status`).
    Status,
    /// Remove the saved key (`--clear`).
    Clear,
}

/// Parses what follows `hephaestus configure`: `web-search [--clear | --status]`. Pure.
///
/// The `Err` text is a fixed sentence and never quotes an argument. A bare value after the topic
/// and every `--key` form get one fixed explanation (why, and the two ways in that are safe),
/// since a key is the likeliest thing someone would put there.
pub fn parse(args: &[String]) -> Result<Action, String> {
    let mut args = args.iter().map(String::as_str);
    match args.next() {
        None => return Err("expected a topic: `web-search`".to_owned()),
        Some("--help" | "-h") => return Ok(Action::Help),
        Some("web-search") => {}
        Some(_) => return Err("unknown topic (the only one is `web-search`)".to_owned()),
    }
    let mut action = Action::SetKey;
    for arg in args {
        let asked = match arg {
            "--help" | "-h" => return Ok(Action::Help),
            "--status" => Action::Status,
            "--clear" => Action::Clear,
            "--key" => return Err(KEY_ON_ARGV.to_owned()),
            other if other.starts_with("--key=") => return Err(KEY_ON_ARGV.to_owned()),
            other if other.starts_with('-') => return Err("unknown option".to_owned()),
            // A bare value after the topic: the likeliest thing it is, is the key itself.
            _ => return Err(KEY_ON_ARGV.to_owned()),
        };
        if action != Action::SetKey && action != asked {
            return Err("--clear and --status cannot be combined".to_owned());
        }
        action = asked;
    }
    Ok(action)
}

/// Reads one key from `input`: the first line, without its line ending, at most
/// `MAX_KEY_LINE_BYTES` (1024) bytes of it. This is the non-terminal path
/// (`pbpaste | hephaestus configure web-search`); it judges nothing about the text, which is the
/// store's job. No input at all is an error, and so are bytes that are not UTF-8; neither error
/// quotes what was read.
pub fn read_key_line<R: BufRead + ?Sized>(input: &mut R) -> io::Result<String> {
    let mut line = String::new();
    let read = (&mut *input)
        .take(MAX_KEY_LINE_BYTES)
        .read_line(&mut line)?;
    if read == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "no key was provided",
        ));
    }
    Ok(line.trim_end_matches(['\n', '\r']).to_owned())
}

/// The terminal the key is typed at: the three things [`prompt_hidden`] needs from it.
pub trait Terminal {
    /// Shows `text` where the person types.
    fn show(&mut self, text: &str) -> io::Result<()>;
    /// Turns the echo of typed characters on or off.
    fn set_echo(&mut self, on: bool) -> io::Result<()>;
    /// Reads one line, without its line ending.
    fn read_line(&mut self) -> io::Result<String>;
}

/// Asks for the key on `terminal` with the echo off, and puts the echo back on whatever
/// happens: after a good read, after a failed one, and (best effort) when turning it off failed
/// part way. If the echo cannot be turned off, nothing is read: a key must never be typed into an
/// echoing terminal.
pub fn prompt_hidden(terminal: &mut dyn Terminal) -> io::Result<String> {
    terminal.show(&format!("{PROMPT} "))?;
    if let Err(e) = terminal.set_echo(false) {
        // Fail closed: never read a key that might be echoing. A change that half applied is
        // undone, best effort.
        let _ = terminal.set_echo(true);
        return Err(e);
    }
    let line = terminal.read_line();
    // Whatever the read did, the echo comes back before anything else happens.
    let restored = terminal.set_echo(true);
    // The Enter key was not echoed, so the prompt's line is ended by hand.
    let _ = terminal.show("\n");
    let line = line?;
    restored.map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("could not turn the terminal's echo back on ({e}); run `stty echo`"),
        )
    })?;
    Ok(line)
}

/// The controlling terminal, `/dev/tty`, as a [`Terminal`]. Echo is switched with `stty`, whose
/// stdin is this handle, so it acts on the terminal the key is typed at and on nothing else.
pub struct DevTty {
    /// `/dev/tty`, opened for reading and writing.
    tty: File,
}

impl DevTty {
    /// Opens `/dev/tty`; fails when the process has no controlling terminal.
    pub fn open() -> io::Result<DevTty> {
        let tty = OpenOptions::new().read(true).write(true).open("/dev/tty")?;
        Ok(DevTty { tty })
    }
}

impl Terminal for DevTty {
    fn show(&mut self, text: &str) -> io::Result<()> {
        self.tty.write_all(text.as_bytes())?;
        self.tty.flush()
    }

    fn set_echo(&mut self, on: bool) -> io::Result<()> {
        stty(&self.tty, if on { "echo" } else { "-echo" })
    }

    fn read_line(&mut self) -> io::Result<String> {
        read_key_line(&mut BufReader::new(&self.tty))
    }
}

/// Runs `stty <flag>` against `tty`. The only argument is the flag: no key is ever near a
/// command line.
fn stty(tty: &File, flag: &str) -> io::Result<()> {
    let status = Command::new("stty")
        .arg(flag)
        .stdin(Stdio::from(tty.try_clone()?))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| io::Error::new(e.kind(), format!("could not run `stty {flag}`: {e}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("`stty {flag}` failed ({status})")))
    }
}

/// The key for [`Action::SetKey`], from wherever it is being typed or piped: the hidden prompt
/// when stdin is a terminal, otherwise the first line of `stdin`. `main.rs` supplies both, being
/// the one file that touches stdin. The messages never include the key.
pub fn acquire_key(stdin_is_terminal: bool, stdin: &mut dyn BufRead) -> Result<String, String> {
    if stdin_is_terminal {
        let mut tty = DevTty::open().map_err(|e| {
            format!(
                "cannot open the terminal to ask for the key ({e}); pipe it in instead: \
                 pbpaste | hephaestus configure web-search"
            )
        })?;
        prompt_hidden(&mut tty).map_err(|e| format!("could not read the key: {e}"))
    } else {
        read_key_line(stdin).map_err(|e| format!("could not read the key from stdin: {e}"))
    }
}

/// Runs `action` against `store`, writing what it reports to `out`. `read_key` is called only for
/// [`Action::SetKey`]. An `Err` is the sentence for stderr; none holds a key.
pub fn run(
    action: Action,
    store: &CredentialStore,
    state_dir: &Path,
    read_key: &mut dyn FnMut() -> Result<String, String>,
    out: &mut dyn Write,
) -> Result<(), String> {
    let file = state_dir.join(CREDENTIALS_FILE_NAME);
    match action {
        Action::Help => say(out, USAGE),
        Action::SetKey => {
            let key = read_key()?;
            store.set_tavily_key(&key).map_err(|e| e.to_string())?;
            say(
                out,
                &format!(
                    "Saved. Your Tavily key is in {} (only you can read it). New sessions get \
                     the websearch tool.",
                    file.display()
                ),
            )?;
            note_env_key(
                store,
                out,
                "Note: TAVILY_API_KEY is set in your environment; that key wins over the one \
                 just saved.",
            )
        }
        Action::Clear => {
            store.clear_tavily_key().map_err(|e| e.to_string())?;
            say(
                out,
                &format!("Cleared. {} holds no Tavily key.", file.display()),
            )?;
            note_env_key(
                store,
                out,
                "Note: TAVILY_API_KEY is still set in your environment, so web search stays on \
                 until you unset it.",
            )
        }
        Action::Status => {
            let status = store.status().map_err(|e| e.to_string())?;
            let line = match status.source {
                Some(KeySource::Env) => format!(
                    "Tavily web search: configured; the key comes from the {TAVILY_API_KEY_ENV} \
                     environment variable."
                ),
                Some(KeySource::File) => format!(
                    "Tavily web search: configured; the key is in {}.",
                    file.display()
                ),
                None => "Tavily web search: not configured. Run `hephaestus configure \
                         web-search` to add a key."
                    .to_owned(),
            };
            say(out, &line)
        }
    }
}

/// One line of output, or the sentence for stderr when it cannot be written.
fn say(out: &mut dyn Write, line: &str) -> Result<(), String> {
    writeln!(out, "{line}").map_err(|e| format!("cannot write the result: {e}"))
}

/// Prints `note` when an environment key is what answers now. If the environment value is itself
/// unusable the store says so, and that is the note: the save or clear already worked.
fn note_env_key(store: &CredentialStore, out: &mut dyn Write, note: &str) -> Result<(), String> {
    match store.status() {
        Ok(KeyStatus {
            source: Some(KeySource::Env),
            ..
        }) => say(out, note),
        Ok(_) => Ok(()),
        Err(e) => say(out, &format!("Note: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A key-shaped string every leak assertion looks for.
    const SECRET: &str = "tvly-SECRET-0123456789abcdef";

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| (*part).to_owned()).collect()
    }

    // -- parse --------------------------------------------------------------------------------

    #[test]
    fn configure_parse_web_search_alone_saves_a_key() {
        assert_eq!(parse(&argv(&["web-search"])), Ok(Action::SetKey));
    }

    #[test]
    fn configure_parse_status_and_clear_flags() {
        assert_eq!(
            parse(&argv(&["web-search", "--status"])),
            Ok(Action::Status)
        );
        assert_eq!(parse(&argv(&["web-search", "--clear"])), Ok(Action::Clear));
        // Repeating a flag is harmless.
        assert_eq!(
            parse(&argv(&["web-search", "--clear", "--clear"])),
            Ok(Action::Clear)
        );
    }

    #[test]
    fn configure_parse_refuses_clear_together_with_status() {
        for args in [
            ["web-search", "--clear", "--status"],
            ["web-search", "--status", "--clear"],
        ] {
            let err = parse(&argv(&args)).unwrap_err();
            assert!(err.contains("--clear") && err.contains("--status"), "{err}");
        }
    }

    #[test]
    fn configure_parse_help_wherever_it_appears() {
        for args in [
            vec!["--help"],
            vec!["-h"],
            vec!["web-search", "--help"],
            vec!["web-search", "-h"],
        ] {
            assert_eq!(parse(&argv(&args)), Ok(Action::Help), "{args:?}");
        }
    }

    #[test]
    fn configure_parse_needs_the_web_search_topic() {
        let err = parse(&argv(&[])).unwrap_err();
        assert!(err.contains("web-search"), "{err}");
        let err = parse(&argv(&["search"])).unwrap_err();
        assert!(err.contains("web-search"), "{err}");
        // A flag in the topic's place is not a topic.
        assert!(parse(&argv(&["--status"])).is_err());
    }

    #[test]
    fn configure_parse_refuses_a_key_on_the_command_line_and_says_why() {
        for args in [
            vec!["web-search", "--key", SECRET],
            vec!["web-search", "--key=tvly-SECRET-0123456789abcdef"],
            vec!["web-search", SECRET],
            vec!["web-search", "--status", SECRET],
            vec!["web-search", "--clear", "--key", SECRET],
        ] {
            let err = parse(&argv(&args)).unwrap_err();
            // Why: shell history, and `ps`.
            assert!(err.contains("shell history"), "{args:?}: {err}");
            assert!(err.contains("`ps`"), "{args:?}: {err}");
            // And the way out.
            assert!(
                err.contains("pbpaste | hephaestus configure web-search"),
                "{err}"
            );
            // Never repeated back.
            assert!(!err.contains("tvly-SECRET"), "{args:?}: {err}");
        }
    }

    #[test]
    fn configure_parse_refuses_an_unknown_option_without_repeating_it() {
        for flag in [
            "--api-key=tvly-SECRET-0123456789abcdef",
            "--token",
            "-x",
            "--",
        ] {
            let err = parse(&argv(&["web-search", flag])).unwrap_err();
            assert!(!err.contains(flag), "{flag}: {err}");
            assert!(!err.contains("tvly-SECRET"), "{err}");
        }
        // A bad topic is not repeated either.
        let err = parse(&argv(&["tvly-SECRET-0123456789abcdef"])).unwrap_err();
        assert!(!err.contains("tvly-SECRET"), "{err}");
    }

    // -- the non-terminal line reader ---------------------------------------------------------

    #[test]
    fn configure_read_key_line_returns_the_first_line_without_its_ending() {
        for (input, expected) in [
            ("tvly-a\n", "tvly-a"),
            ("tvly-a\r\n", "tvly-a"),
            ("tvly-a", "tvly-a"),
            ("  tvly-a  \n", "  tvly-a  "),
            ("\n", ""),
        ] {
            let mut reader = Cursor::new(input.as_bytes().to_vec());
            assert_eq!(read_key_line(&mut reader).unwrap(), expected, "{input:?}");
        }
        // Only the first line: the rest stays unread.
        let mut reader = Cursor::new(b"tvly-a\nsecond line\n".to_vec());
        assert_eq!(read_key_line(&mut reader).unwrap(), "tvly-a");
        let mut rest = String::new();
        reader.read_line(&mut rest).unwrap();
        assert_eq!(rest, "second line\n");
    }

    #[test]
    fn configure_read_key_line_with_no_input_is_an_error() {
        let mut reader = Cursor::new(Vec::new());
        let err = read_key_line(&mut reader).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn configure_read_key_line_is_bounded_and_never_quotes_bad_bytes() {
        // A wrong file piped in is not buffered whole: at most the bound is taken.
        let mut reader = Cursor::new(vec![b'k'; 100_000]);
        let line = read_key_line(&mut reader).unwrap();
        assert_eq!(line.len() as u64, MAX_KEY_LINE_BYTES);

        // Bytes that are not text are an error, and the error does not quote them.
        let mut bad = b"tvly-SECRET-".to_vec();
        bad.extend([0xff, 0xfe, b'\n']);
        let err = read_key_line(&mut Cursor::new(bad)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(!err.to_string().contains("tvly-SECRET"), "{err}");
    }

    #[test]
    fn configure_acquire_key_reads_a_piped_line_when_stdin_is_not_a_terminal() {
        let mut stdin = Cursor::new(format!("{SECRET}\n").into_bytes());
        assert_eq!(acquire_key(false, &mut stdin), Ok(SECRET.to_owned()));
        // Nothing piped: an error that says so and quotes nothing.
        let err = acquire_key(false, &mut Cursor::new(Vec::new())).unwrap_err();
        assert!(err.contains("stdin"), "{err}");
    }

    // -- the hidden prompt --------------------------------------------------------------------

    /// A terminal that records what it was asked, and fails where told to.
    #[derive(Default)]
    struct FakeTerminal {
        events: Vec<String>,
        typed: String,
        fail_echo_off: bool,
        fail_echo_on: bool,
        fail_read: bool,
    }

    impl Terminal for FakeTerminal {
        fn show(&mut self, text: &str) -> io::Result<()> {
            self.events.push(format!("show {text:?}"));
            Ok(())
        }

        fn set_echo(&mut self, on: bool) -> io::Result<()> {
            self.events
                .push(format!("echo {}", if on { "on" } else { "off" }));
            if (on && self.fail_echo_on) || (!on && self.fail_echo_off) {
                Err(io::Error::other("stty failed"))
            } else {
                Ok(())
            }
        }

        fn read_line(&mut self) -> io::Result<String> {
            self.events.push("read".to_owned());
            if self.fail_read {
                Err(io::Error::other("the terminal went away"))
            } else {
                Ok(self.typed.clone())
            }
        }
    }

    fn shown_prompt() -> String {
        format!("show {:?}", format!("{PROMPT} "))
    }

    #[test]
    fn configure_prompt_text_is_the_briefs() {
        assert_eq!(
            PROMPT,
            "Tavily API key (input hidden; get a free one at https://tavily.com):"
        );
    }

    #[test]
    fn configure_prompt_hides_the_echo_only_while_the_key_is_typed() {
        let mut terminal = FakeTerminal {
            typed: SECRET.to_owned(),
            ..FakeTerminal::default()
        };
        assert_eq!(prompt_hidden(&mut terminal).unwrap(), SECRET);
        assert_eq!(
            terminal.events,
            [
                shown_prompt(),
                "echo off".to_owned(),
                "read".to_owned(),
                "echo on".to_owned(),
                // The Enter key was not echoed, so the line is ended by hand.
                "show \"\\n\"".to_owned(),
            ]
        );
    }

    #[test]
    fn configure_prompt_restores_the_echo_when_the_read_fails() {
        let mut terminal = FakeTerminal {
            fail_read: true,
            ..FakeTerminal::default()
        };
        let err = prompt_hidden(&mut terminal).unwrap_err();
        assert!(err.to_string().contains("went away"), "{err}");
        let off = terminal
            .events
            .iter()
            .position(|e| e == "echo off")
            .unwrap();
        let on = terminal.events.iter().position(|e| e == "echo on").unwrap();
        assert!(off < on, "{:?}", terminal.events);
    }

    #[test]
    fn configure_prompt_never_reads_when_the_echo_cannot_be_turned_off() {
        let mut terminal = FakeTerminal {
            typed: SECRET.to_owned(),
            fail_echo_off: true,
            ..FakeTerminal::default()
        };
        let err = prompt_hidden(&mut terminal).unwrap_err();
        assert!(err.to_string().contains("stty failed"), "{err}");
        assert!(
            !terminal.events.iter().any(|e| e == "read"),
            "a key must never be typed into an echoing terminal: {:?}",
            terminal.events
        );
        // A change that may have half applied is undone.
        assert_eq!(terminal.events.last().map(String::as_str), Some("echo on"));
    }

    #[test]
    fn configure_prompt_reports_an_echo_that_would_not_come_back() {
        let mut terminal = FakeTerminal {
            typed: SECRET.to_owned(),
            fail_echo_on: true,
            ..FakeTerminal::default()
        };
        let err = prompt_hidden(&mut terminal).unwrap_err();
        // The person is told how to fix their terminal, and the key is not in the message.
        assert!(err.to_string().contains("stty echo"), "{err}");
        assert!(!err.to_string().contains("tvly-SECRET"), "{err}");
    }

    // -- the actions --------------------------------------------------------------------------

    /// A fresh directory under the system temp dir, removed on drop — no `tempfile` dependency
    /// (the same recipe as `state.rs`'s tests).
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> TempDir {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let now_ns = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock is before the Unix epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "hephaestus-cli-configure-{label}-{}-{now_ns}-{n}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).expect("create the test directory");
            TempDir(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Runs `action` over a store in `state_dir`; returns what it printed, or its error.
    fn run_action(
        action: Action,
        state_dir: &Path,
        env: Option<&str>,
        key: Result<&str, &str>,
    ) -> (Result<(), String>, String) {
        let store = CredentialStore::new(state_dir, &|name| {
            (name == TAVILY_API_KEY_ENV)
                .then(|| env.map(str::to_owned))
                .flatten()
        });
        let mut read_key = || key.map(str::to_owned).map_err(str::to_owned);
        let mut out = Vec::new();
        let result = run(action, &store, state_dir, &mut read_key, &mut out);
        (result, String::from_utf8(out).expect("utf-8 output"))
    }

    fn credentials_file(state_dir: &Path) -> PathBuf {
        state_dir.join(CREDENTIALS_FILE_NAME)
    }

    #[test]
    fn configure_run_saves_the_key_and_says_where() {
        let base = TempDir::new("save");
        let state = base.path().join("state");
        let (result, out) = run_action(Action::SetKey, &state, None, Ok(SECRET));
        assert_eq!(result, Ok(()));
        assert_eq!(
            out,
            format!(
                "Saved. Your Tavily key is in {} (only you can read it). \
                 New sessions get the websearch tool.\n",
                credentials_file(&state).display()
            )
        );
        // It really is saved, privately, and the key is nowhere in what was printed.
        let file = credentials_file(&state);
        assert!(std::fs::read_to_string(&file).unwrap().contains(SECRET));
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(!out.contains(SECRET));
    }

    #[test]
    fn configure_run_save_notes_an_environment_key_that_wins() {
        let base = TempDir::new("save-env");
        let state = base.path().join("state");
        let (result, out) = run_action(Action::SetKey, &state, Some("tvly-ENV-key"), Ok(SECRET));
        assert_eq!(result, Ok(()));
        assert!(out.starts_with("Saved. Your Tavily key is in "), "{out}");
        assert!(
            out.contains("TAVILY_API_KEY is set in your environment") && out.contains("wins"),
            "{out}"
        );
        assert!(
            !out.contains(SECRET) && !out.contains("tvly-ENV-key"),
            "{out}"
        );
    }

    #[test]
    fn configure_run_a_bad_key_is_refused_and_never_echoed() {
        let base = TempDir::new("bad-key");
        let state = base.path().join("state");
        let (result, out) =
            run_action(Action::SetKey, &state, None, Ok("tvly-SECRET with a space"));
        let err = result.unwrap_err();
        assert!(err.contains("whitespace"), "{err}");
        assert!(!err.contains("tvly-SECRET"), "{err}");
        assert_eq!(out, "");
        assert!(!credentials_file(&state).exists());
    }

    #[test]
    fn configure_run_a_failing_key_source_saves_nothing() {
        let base = TempDir::new("no-key");
        let state = base.path().join("state");
        let (result, out) = run_action(Action::SetKey, &state, None, Err("no key was provided"));
        assert_eq!(result, Err("no key was provided".to_owned()));
        assert_eq!(out, "");
        assert!(!credentials_file(&state).exists());
    }

    #[test]
    fn configure_run_status_says_where_the_key_comes_from_and_never_shows_it() {
        let base = TempDir::new("status");
        let state = base.path().join("state");

        let (result, out) = run_action(Action::Status, &state, None, Err("unused"));
        assert_eq!(result, Ok(()));
        assert_eq!(
            out,
            "Tavily web search: not configured. Run `hephaestus configure web-search` to add a \
             key.\n"
        );

        let (saved, _) = run_action(Action::SetKey, &state, None, Ok(SECRET));
        assert_eq!(saved, Ok(()));
        let (result, out) = run_action(Action::Status, &state, None, Err("unused"));
        assert_eq!(result, Ok(()));
        assert_eq!(
            out,
            format!(
                "Tavily web search: configured; the key is in {}.\n",
                credentials_file(&state).display()
            )
        );
        assert!(!out.contains(SECRET));

        let (result, out) = run_action(Action::Status, &state, Some(SECRET), Err("unused"));
        assert_eq!(result, Ok(()));
        assert_eq!(
            out,
            "Tavily web search: configured; the key comes from the TAVILY_API_KEY environment \
             variable.\n"
        );
        assert!(!out.contains(SECRET));
    }

    #[test]
    fn configure_run_status_reports_a_file_it_refuses_to_read() {
        let base = TempDir::new("status-loose");
        let state = base.path().join("state");
        let (saved, _) = run_action(Action::SetKey, &state, None, Ok(SECRET));
        assert_eq!(saved, Ok(()));
        let file = credentials_file(&state);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let (result, out) = run_action(Action::Status, &state, None, Err("unused"));
        let err = result.unwrap_err();
        assert!(err.contains("chmod 600"), "{err}");
        assert!(!err.contains(SECRET) && !out.contains(SECRET));
    }

    #[test]
    fn configure_run_clear_removes_the_saved_key() {
        let base = TempDir::new("clear");
        let state = base.path().join("state");
        let (saved, _) = run_action(Action::SetKey, &state, None, Ok(SECRET));
        assert_eq!(saved, Ok(()));

        let (result, out) = run_action(Action::Clear, &state, None, Err("unused"));
        assert_eq!(result, Ok(()));
        assert_eq!(
            out,
            format!(
                "Cleared. {} holds no Tavily key.\n",
                credentials_file(&state).display()
            )
        );
        assert!(!credentials_file(&state).exists());

        // With an environment key set, it says the tool stays on.
        let (result, out) = run_action(Action::Clear, &state, Some("tvly-ENV-key"), Err("unused"));
        assert_eq!(result, Ok(()));
        assert!(out.contains("still set in your environment"), "{out}");
        assert!(!out.contains("tvly-ENV-key"), "{out}");
    }

    #[test]
    fn configure_run_asks_for_a_key_only_when_saving() {
        let base = TempDir::new("asks");
        let state = base.path().join("state");
        for action in [Action::Status, Action::Clear, Action::Help] {
            let store = CredentialStore::new(&state, &|_| None);
            let mut asked = false;
            let mut read_key = || {
                asked = true;
                Ok(SECRET.to_owned())
            };
            let mut out = Vec::new();
            run(action, &store, &state, &mut read_key, &mut out).unwrap();
            assert!(!asked, "{action:?} must not ask for a key");
        }
    }

    #[test]
    fn configure_run_help_prints_the_usage() {
        let base = TempDir::new("help");
        let (result, out) = run_action(
            Action::Help,
            &base.path().join("state"),
            None,
            Err("unused"),
        );
        assert_eq!(result, Ok(()));
        assert_eq!(out, format!("{USAGE}\n"));
        assert!(USAGE.contains("--clear") && USAGE.contains("--status"));
    }
}
