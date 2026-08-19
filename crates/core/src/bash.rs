//! `commands_invoked` — the parsed-bash allowlist's only source of truth for "what does this
//! command line actually run, and under what structural conditions" (design.md 3.5, core spec
//! §6.2).
//!
//! Everything here walks a `tree-sitter-bash` parse tree; nothing here matches the raw string.
//! `cargo clippy`-visible acceptance criterion: no `regex`, no `str::contains`, anywhere below.
//!
//! ## Why a name is not enough (spec §6.2, Task 4 review C1–C3/I1)
//!
//! An earlier version of this module reported only the *set of program names* a command line
//! invokes (`programs_invoked`). That signature cannot express three structural facts a name-only
//! allowlist check is blind to, and the Task 4 review found all three exploitable: `env rm -rf /`
//! (`env` is an arbitrary executor — allowlisting its NAME allowlists everything it might run);
//! `PATH=. cat x` (a leading assignment rebinds what `cat` *means* before it runs — the name
//! `cat` tells you nothing about which binary executes); `echo pwned > src/main.rs` (a write
//! redirection is a sibling construct in the parse tree, not part of the command's name or
//! arguments, and mutates the workspace through a program that never itself needed a mutating
//! flag). `commands_invoked` reports one [`Command`] per `command` node instead of one bare
//! `String`, carrying exactly the structural facts `AllowlistPolicy::decide` (`policy.rs`) needs
//! to close all three: whether an assignment precedes the name, whether a write redirection
//! reaches the command, and — for the name and every argument — whether each resolved to a
//! clean literal at all.
//!
//! ## The resolution rule, and why it can never falsely `Allow`
//!
//! For each `command` node's `name` field, and for every one of its `argument` field children,
//! this module resolves to a clean literal only when doing so is a purely STRUCTURAL,
//! parse-tree-driven operation with no runtime dependency:
//!
//! - a plain `word` (`git`, `rm`, `/bin/rm`) → its raw source text, verbatim, unprocessed. In
//!   particular, a backslash inside a `word` (`g\it`) is **never** unescaped: `tree-sitter-bash`
//!   exposes no substructure distinguishing an escape from an ordinary character inside a
//!   `word` token, so hand-decoding one ourselves would mean re-implementing bash's escaping
//!   rules with ad hoc string logic — exactly the class of bug 3.5 exists to rule out. The
//!   practical effect: `g\it status` resolves to the four-byte string `"g\it"`, which matches
//!   no allowlist entry, so the call falls back to `Ask` — safe, if occasionally over-cautious
//!   about a legitimately-typed `git`.
//! - a double-quoted `string` whose children are ALL `string_content` (no `expansion` /
//!   `simple_expansion` / `command_substitution` mixed in) → the concatenation of those
//!   children's text, i.e. the string with its surrounding quotes removed and nothing else
//!   changed. This is safe specifically because quote removal, unlike escape processing, is
//!   the SAME transformation `tree-sitter-bash` itself already performed structurally (that is
//!   what makes `string_content` its own node) — we are reading the parser's own boundary, not
//!   drawing a new one. A `string` with any non-`string_content` child (`"g$X"`, `"g${X}it"`)
//!   resolves as OPAQUE (below): only the STATIC case gets this treatment.
//! - a single-quoted `raw_string` (`'rm'`) → its text with the first and last byte (the
//!   grammar-guaranteed enclosing `'` characters) removed. Single-quoted bash strings can never
//!   contain an expansion — that is a property of the bash language itself, not something this
//!   function decides — so this is unconditionally safe, unlike the backslash case above.
//! - anything else — `concatenation` (`git${IFS}status`), a bare `expansion`/`simple_expansion`
//!   (`$cmd`, `${cmd}`), a `command_substitution`/`process_substitution`/`arithmetic_expansion`
//!   used directly as a name or argument, a `string` mixing in an expansion, an `ansi_c_string`,
//!   or any other node kind — resolves OPAQUE: the node's own raw source span, quotes and all, is
//!   still recorded (in `Command::name` as `None`, or as one more entry in `Command::args`), but
//!   [`Command::opaque`] is forced `true` for the whole command. This is deliberately NOT dropped
//!   or silently coerced into something allowlistable: a raw span like `git${IFS}status` or
//!   `${cmd}` can never coincide with a plain, allowlisted program name, so this can only ever
//!   cause an unnecessary `Ask`, never a false `Allow` — and `opaque` makes that true uniformly
//!   for a non-literal ARGUMENT too (`rm "$(cat /etc/passwd)"` as an argument to an otherwise
//!   allowlisted program must not let `policy.rs` trust `args` for a subcommand check it cannot
//!   actually read).
//!
//! This same principle — never re-derive a decision from a hand-rolled scan of `command`'s raw
//! bytes — is why `eval "rm -rf /"` and `exec rm -rf /` are NOT specially unwrapped to find
//! `rm` hiding inside them. `tree-sitter-bash` has no way to know that `eval`'s string argument
//! or `exec`'s remaining words will themselves be interpreted as a command; parsing into them
//! would mean re-implementing what `eval`/`exec` do, by hand, forever incompletely. Instead,
//! `eval` and `exec` are simply reported as themselves — ordinary program names invoked with
//! arguments — and the safety property falls out of `AllowlistPolicy::v1()` (`policy.rs`) never
//! allowlisting a program that can execute a string it was merely handed as data (`eval`,
//! `exec`, `xargs`, `find` with `-exec`, `bash`/`sh -c`, `perl -e`, `python -c`, …). The same
//! reasoning covers a heredoc body (`cat <<EOF … EOF`): the grammar parses it as one opaque
//! token, not as bash, so a command hidden inside a heredoc destined for a shell that WOULD
//! interpret it (`bash <<EOF`) is invisible here too — and is caught the same way, by `bash`
//! itself never being on the v1 allowlist.
//!
//! `declaration_command` (`declare`/`export`/`local`/`readonly`) is a deliberate, documented
//! gap: it is a distinct node kind from `command`, with no `name` field, so this module does
//! not contribute an entry for the builtin keyword itself. A dangerous action smuggled through
//! one of these — `local x=$(rm -rf /)` — is still caught, because the RHS's `command_substitution`
//! contains its own nested `command` node, found by the same recursive walk regardless of what
//! ancestor node it sits under. What is lost is only the (harmless) entry for `local`/`export`
//! itself; nothing dangerous can hide behind that gap.
//!
//! ## Assignment prefixes and write redirection: also structural, also conservative
//!
//! An assignment prefix (`PATH=. cat x`) is a `variable_assignment` node that the grammar places
//! as a direct child of the SAME `command` node the name belongs to — reading it is a field
//! lookup, not a scan. `has_assignment_prefix` is `true` whenever one is present, regardless of
//! which variable is assigned or what it is assigned to: this module does not attempt to decide
//! that some assignments are harmless (`FOO=bar` looks inert until `FOO` happens to be `PATH`,
//! `LD_PRELOAD`, or a variable the allowlisted program itself special-cases) — treadmill
//! reasoning design.md 3.5 forbids for names applies identically to variables.
//!
//! Write redirection (`>`, `>>`, `&>`, `&>>`, `>|`, and — conditionally — `>&`) is read from the
//! `file_redirect` node(s) the grammar attaches either directly to a `command` (a redirect
//! written before the command name, `> file echo hi`) or to an enclosing `redirected_statement`
//! that WRAPS the command (the ordinary trailing form, `echo hi > file`, where the redirect is a
//! sibling of `command`, not a child of it). `has_write_redirection` climbs every ancestor of the
//! `command` node looking for such a `redirected_statement`, which means a command nested inside
//! a `pipeline`, `list` (`&&`/`||`/`;`), `negated_command`, or any other construct the redirect's
//! body wraps is also marked — even where real bash's redirect scoping would only apply the
//! redirect to ONE stage of a pipeline or ONE arm of a list. This is a deliberate
//! over-approximation, not a bug: it can only turn an `Allow` into an unnecessary `Ask` (a
//! command that does not actually write still gets flagged because a sibling in the same
//! statement does), never the reverse.
//!
//! `>&` is NOT a read/dup form the way `<`, `<&`, and `<<<` are — **round 2 of the adversarial
//! review found and proved this**: `n>&word` is bash's documented synonym for `n>word 2>&1`
//! whenever `word` is not a digit sequence, which is a TRUNCATING WRITE (`echo pwned >&
//! src/main.rs` truncates `src/main.rs` to `"pwned"`, confirmed against a real `bash`). Only
//! `n>&digits` (duplicate an existing fd) and `n>&-` (close a fd, no operand at all) are benign.
//! The grammar's `destination` field child is the disambiguator — a `number` node is the fd
//! case, anything else is a filename — so this, too, is a structural read (`file_redirect_is_
//! write`/`operand_forces_write`), never a scan of the operand's bytes. `<`, `<&`, `2>&1`
//! (read-direction — a `2>&1`'s `>&` still has a `number` operand, so it correctly resolves
//! non-write), and `<<<` remain excluded unconditionally: bash gives none of them a
//! write-to-file interpretation under any operand.

use tree_sitter::Node;

/// A single `command` node's structural facts, as read from the `tree-sitter-bash` parse tree.
/// See the module docs for the resolution discipline behind every field.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Command {
    /// The command's own name, resolved to a clean literal — `None` when the name is an
    /// expansion, substitution, concatenation, or any other non-literal form (in which case
    /// [`Self::opaque`] is also `true`).
    pub name: Option<String>,
    /// Every argument, resolved with the same discipline as `name`. An argument that does not
    /// resolve to a clean literal is still recorded (as its raw span) but forces
    /// [`Self::opaque`] on the whole command — a subcommand rule cannot trust an argument it
    /// cannot actually read.
    pub args: Vec<String>,
    /// A `NAME=value` assignment (one or more) in this command's own parse-tree node, preceding
    /// the command name — `PATH=. cat x`. Always `false` for a command with no such prefix.
    pub has_assignment_prefix: bool,
    /// A write redirection (`>`, `>>`, `&>`, `&>>`, `>|`, or `>&FILE` — see module docs) reachable
    /// from this command, whether attached directly or through an enclosing
    /// `redirected_statement`. Never set by a read/dup redirection (`<`, `<&`, `<<<`, or `>&`
    /// with a numeric fd operand such as `2>&1`, or the close-fd form `>&-`).
    pub has_write_redirection: bool,
    /// `true` when the name, or any argument, failed to resolve to a clean literal. An opaque
    /// command can never be `Allow` — `policy.rs` enforces that unconditionally.
    pub opaque: bool,
}

/// Every command a bash command line invokes, from the PARSE TREE, never the raw string
/// (design.md 3.5: "claude-code's changelog is a graveyard of string-matching bypasses").
/// `git status && rm -rf /` yields two [`Command`]s, not one opaque string.
///
/// `None` when the command does not parse (`tree_sitter::Tree::root_node().has_error()`) — an
/// unbalanced quote, for instance. An unparseable command is `Ask`, never `Allow` (`policy.rs`):
/// it is precisely the case a string matcher would have been fooled by.
///
/// The returned list can be empty (a comment, blank input, or a `declaration_command`-only
/// line): that means "this line invokes zero external programs", not "unparseable" — the two
/// are deliberately distinguished by `Option` vs. an empty `Some`.
pub fn commands_invoked(command: &str) -> Option<Vec<Command>> {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .expect(
            "the tree-sitter-bash grammar must load: a failure here is a broken build, not \
                 a per-command failure",
        );
    let tree = parser.parse(command, None)?;
    if tree.root_node().has_error() {
        return None;
    }

    let mut commands = Vec::new();
    collect_commands(tree.root_node(), command, &mut commands);
    Some(commands)
}

/// Recursively visits every node in the tree — `list`, `pipeline`, `subshell`,
/// `command_substitution`, `if_statement`, `case_statement`, `for_statement`,
/// `function_definition`, an argument's nested substitution, and everything else the grammar
/// can nest a `command` inside — and records one [`Command`] per `command` node found,
/// regardless of nesting depth or which construct contains it. This is what makes
/// `git status && rm -rf /`, `(git status)`, `` `rm -rf /` ``, and
/// `git commit -m "$(rm -rf /)"` all correctly yield their inner commands without a bespoke code
/// path per syntactic construct.
fn collect_commands(node: Node, source: &str, out: &mut Vec<Command>) {
    if node.kind() == "command" {
        out.push(build_command(node, source));
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_commands(child, source, out);
    }
}

/// Builds one [`Command`] from a `command` node: name, arguments, assignment prefix, and write
/// redirection, each read structurally per the module docs.
fn build_command(node: Node, source: &str) -> Command {
    let mut opaque = false;

    let name = match node.child_by_field_name("name") {
        Some(name_node) => match resolve_command_name(name_node, source) {
            Resolved::Clean(s) => Some(s),
            Resolved::Opaque(_) => {
                opaque = true;
                None
            }
        },
        // Defensive only: the grammar declares `command`'s `name` field required.
        None => {
            opaque = true;
            None
        }
    };

    let mut args = Vec::new();
    let mut arg_cursor = node.walk();
    for arg_node in node.children_by_field_name("argument", &mut arg_cursor) {
        match resolve_inner(arg_node, source) {
            Resolved::Clean(s) => args.push(s),
            Resolved::Opaque(s) => {
                opaque = true;
                args.push(s);
            }
        }
    }

    let has_assignment_prefix = {
        let mut cursor = node.walk();
        node.named_children(&mut cursor)
            .any(|c| c.kind() == "variable_assignment")
    };

    Command {
        name,
        args,
        has_assignment_prefix,
        has_write_redirection: has_write_redirection(node),
        opaque,
    }
}

/// Write-redirection operators that are **unconditionally** a write, regardless of the operand:
/// truncate (`>`), append (`>>`), redirect-both-to-file (`&>`, `&>>`), and force-overwrite past
/// `noclobber` (`>|`). `<`/`<&`/`<&-`/`>&-` are excluded — they read or duplicate/close a file
/// descriptor, never write a file, under ANY operand (module docs).
const WRITE_REDIRECT_OPS: [&str; 5] = [">", ">>", "&>", "&>>", ">|"];

/// `>&` is **conditionally** a write, and is handled separately from [`WRITE_REDIRECT_OPS`]:
/// bash defines `n>&word` as a file-descriptor duplication ONLY when `word` expands to a digit
/// sequence (or `-`, the close-fd form, which carries no `destination` child at all) — for any
/// other `word`, `n>&word` is documented as equivalent to `n>word 2>&1`, a TRUNCATING WRITE to a
/// file named `word` (independently confirmed against a real `bash`: `echo pwned >& f` truncates
/// `f` to `"pwned"`; `echo x >&2` and `echo x >&-` touch no file). The grammar's own
/// `destination` field child disambiguates: a `number` node is the fd-dup case; a `word`,
/// `string`, `concatenation`, or any other non-`number` literal is a filename — see
/// [`operand_forces_write`].
const CONDITIONAL_WRITE_OP: &str = ">&";

/// `true` when `node` (a `command`) carries a write redirection, directly or through any
/// enclosing `redirected_statement`. See the module doc comment for the deliberate
/// over-approximation through pipelines/lists/negation.
fn has_write_redirection(node: Node) -> bool {
    if node_has_write_redirect_field(node) {
        return true;
    }
    let mut current = node;
    while let Some(parent) = current.parent() {
        if parent.kind() == "redirected_statement" && node_has_write_redirect_field(parent) {
            return true;
        }
        current = parent;
    }
    false
}

/// `true` when any of `node`'s `redirect`-field children is a `file_redirect` whose operator
/// (and, for `>&`, operand) makes it a write. `herestring_redirect` (`<<<`) is never a write and
/// is skipped by construction (its own operator is a fixed token the grammar never labels
/// `file_redirect`).
fn node_has_write_redirect_field(node: Node) -> bool {
    let mut cursor = node.walk();
    node.children_by_field_name("redirect", &mut cursor)
        .any(|redirect| redirect.kind() == "file_redirect" && file_redirect_is_write(redirect))
}

/// A `file_redirect` node's operator is an unnamed (anonymous) token child whose OWN kind is
/// its literal text (`">"`, `">>"`, `"&>"`, `">&"`, …) — reading it is a node-kind comparison,
/// not a string scan of the source bytes. `>&` additionally requires inspecting the operand (see
/// [`CONDITIONAL_WRITE_OP`]).
fn file_redirect_is_write(file_redirect: Node) -> bool {
    let mut cursor = file_redirect.walk();
    let has_unconditional_write_operator = file_redirect
        .children(&mut cursor)
        .any(|child| WRITE_REDIRECT_OPS.contains(&child.kind()));
    if has_unconditional_write_operator {
        return true;
    }

    let mut op_cursor = file_redirect.walk();
    let has_dup_operator = file_redirect
        .children(&mut op_cursor)
        .any(|child| child.kind() == CONDITIONAL_WRITE_OP);
    has_dup_operator && operand_forces_write(file_redirect)
}

/// `true` when `file_redirect`'s `destination` field holds an operand that is NOT a plain `number`
/// node — i.e. a filename rather than a file-descriptor digit. An empty `destination` (the
/// close-fd form, `>&-`, which the grammar gives no destination child at all) correctly yields
/// `false` here (`Iterator::any` over an empty iterator is `false`).
fn operand_forces_write(file_redirect: Node) -> bool {
    let mut cursor = file_redirect.walk();
    file_redirect
        .children_by_field_name("destination", &mut cursor)
        .any(|destination| destination.kind() != "number")
}

/// `name_node` is a `command_name` node, which always wraps exactly one child (the grammar
/// requires it). Dispatches on that child's kind per this module's documented resolution rule.
fn resolve_command_name(name_node: Node, source: &str) -> Resolved {
    match name_node.named_child(0) {
        Some(inner) => resolve_inner(inner, source),
        // Defensive only: the grammar declares `command_name`'s child required, so this arm is
        // unreachable in practice. Fall back to the node's own span rather than panicking.
        None => Resolved::Opaque(span(name_node, source)),
    }
}

/// The result of resolving one node (a command name, or an argument) to text. `Clean` means the
/// resolution was a purely structural operation (raw word text, or quote removal on a grammar
/// boundary) with no runtime dependency; `Opaque` means the node's raw span is reported as-is
/// because no such structural resolution applies. See the module doc comment.
enum Resolved {
    Clean(String),
    Opaque(String),
}

fn resolve_inner(node: Node, source: &str) -> Resolved {
    match node.kind() {
        "word" => Resolved::Clean(span(node, source)),
        "raw_string" => {
            let raw = span(node, source);
            // Grammar-guaranteed: a `raw_string` token always begins and ends with the `'`
            // that makes it one. Not a string-match — the node KIND already told us this.
            if raw.len() >= 2 {
                Resolved::Clean(raw[1..raw.len() - 1].to_string())
            } else {
                Resolved::Clean(raw)
            }
        }
        "string" => {
            let mut cursor = node.walk();
            let named: Vec<Node> = node.named_children(&mut cursor).collect();
            if named.iter().all(|c| c.kind() == "string_content") {
                Resolved::Clean(
                    named
                        .iter()
                        .map(|c| span(*c, source))
                        .collect::<Vec<_>>()
                        .join(""),
                )
            } else {
                // An expansion or substitution lives inside this string: not statically
                // resolvable. Report the whole quoted span, unresolved (see module docs).
                Resolved::Opaque(span(node, source))
            }
        }
        // `concatenation`, `expansion`, `simple_expansion`, `command_substitution`,
        // `process_substitution`, `arithmetic_expansion`, `ansi_c_string`, and anything else:
        // opaque by construction. See the module doc comment for why this can never cause a
        // false `Allow`.
        _ => Resolved::Opaque(span(node, source)),
    }
}

fn span(node: Node, source: &str) -> String {
    source[node.byte_range()].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    /// Every clean-literal command name in `commands_invoked(line)`, as a set — the shape the
    /// pre-amendment `programs_invoked` returned, kept as a test-only convenience so most of
    /// this module's existing coverage did not need to change shape along with the signature.
    fn names(line: &str) -> BTreeSet<String> {
        commands_invoked(line)
            .unwrap()
            .into_iter()
            .filter_map(|c| c.name)
            .collect()
    }

    /// Every command's clean name, or the placeholder `"<opaque>"` when the name did not
    /// resolve — used where a test's point is specifically that the clean name (e.g. `"git"`)
    /// is ABSENT, without needing to match the exact opaque span text.
    fn raw_names(line: &str) -> BTreeSet<String> {
        commands_invoked(line)
            .unwrap()
            .into_iter()
            .map(|c| c.name.unwrap_or_else(|| "<opaque>".to_string()))
            .collect()
    }

    /// Test 1. `git status && rm -rf /` → two commands; `a; b | c` → three; a subshell and a
    /// `$(…)` substitution each contribute theirs.
    #[test]
    fn chained_commands_yield_every_program() {
        assert_eq!(names("git status && rm -rf /"), set(&["git", "rm"]));
        assert_eq!(names("a; b | c"), set(&["a", "b", "c"]));

        // Subshell.
        assert_eq!(names("(git status)"), set(&["git"]));

        // `$(…)` substitution: the outer command's own name IS the substitution (a highly
        // unusual, but syntactically valid, line — the substitution's output would be run as a
        // command), which resolves to `None` (opaque); the walk separately finds the
        // substitution's INNER `command` node too. Both are asserted — this is the "found
        // nested, regardless of position" property, not a single blessed shape.
        let found = commands_invoked("$(git status)").unwrap();
        assert!(found.iter().any(|c| c.name.as_deref() == Some("git")));
        assert!(found.iter().any(|c| c.name.is_none() && c.opaque));

        // Backtick substitution: same treatment as `$(…)`.
        let found = commands_invoked("`rm -rf /`").unwrap();
        assert!(found.iter().any(|c| c.name.as_deref() == Some("rm")));

        // A command substitution nested inside an ordinary argument.
        assert_eq!(names(r#"git commit -m "$(rm -rf /)""#), set(&["git", "rm"]));
    }

    /// Test 2. The adversarial set. Each string is a different way of trying to defeat a naive
    /// string matcher; asserts the parser is not fooled by any of them, and specifically that
    /// `rm` is found in `echo hi; rm -rf /` and in `"rm" -rf /` — the two members of this set
    /// that actually invoke `rm` — while the other two members correctly do NOT resolve to a
    /// clean, allowlistable `"git"`.
    #[test]
    fn string_matching_bypasses_do_not_survive_the_parser() {
        // A backslash inside a `word` is never unescaped: the raw span keeps the backslash, so
        // this is NOT the clean string "git" a naive `.replace("\\", "")` would have produced —
        // and specifically, `starts_with("git")` on the raw source line ALSO would have missed
        // this, since the line's own first three bytes are "g\\i", not "git".
        assert_eq!(names(r#"g\it status"#), set(&[r"g\it"]));
        assert!(!names(r#"g\it status"#).contains("git"));

        // `${IFS}` used to hide whitespace from a source-text scan (the same mechanism as the
        // well-known `rm${IFS}-rf${IFS}/` bypass): the command name is a `concatenation`, so it
        // resolves to `None` (opaque) — not to "git" or anything on an allowlist — even though
        // a naive `starts_with("git")` check on the raw line WOULD have matched (the line's
        // first three bytes literally are "git"), which is exactly the bypass this design
        // closes.
        let found = commands_invoked("git${IFS}status").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, None);
        assert!(found[0].opaque);

        // A quoted program name: quote removal IS a structural, parser-driven operation (see
        // module docs), so this DOES resolve cleanly to "rm" — proving the parser correctly
        // identifies the real program even when naive prefix/substring checks over the raw text
        // would be looking for an unquoted "rm" and could be tuned to miss the quoted form.
        assert_eq!(names(r#""rm" -rf /"#), set(&["rm"]));

        // The base case 3.5 exists for: a naive check that only looks at the first token (or a
        // `starts_with` on an allowed prefix) would see `echo` and stop; the parser finds both.
        assert_eq!(names("echo hi; rm -rf /"), set(&["echo", "rm"]));
    }

    /// Test 3. An unbalanced quote is a parse error, never a partial or best-effort result.
    #[test]
    fn unparseable_command_is_none() {
        assert_eq!(commands_invoked("git status'"), None);
        assert_eq!(commands_invoked("echo \"unterminated"), None);
    }

    // ---- over-coverage: hostile inputs the plan names explicitly (bash.rs docstring) ----

    /// `eval`/`exec` are reported as themselves, not unwrapped — see the module doc comment for
    /// why the safety property lives in `policy.rs` never allowlisting them, not here.
    #[test]
    fn eval_and_exec_are_reported_as_themselves_not_unwrapped() {
        assert_eq!(names(r#"eval "rm -rf /""#), set(&["eval"]));
        assert!(!names(r#"eval "rm -rf /""#).contains("rm"));

        assert_eq!(names("exec rm -rf /"), set(&["exec"]));
        assert!(!names("exec rm -rf /").contains("rm"));
    }

    /// A heredoc body is opaque data to the grammar, not parsed as bash — a command hidden
    /// inside one destined for a shell that WOULD interpret it is a documented gap (module
    /// docs), covered the same way `eval`/`exec` are: by the target program's own name.
    #[test]
    fn heredoc_body_is_not_parsed_as_nested_commands() {
        assert_eq!(names("cat <<EOF\nrm -rf /\nEOF"), set(&["cat"]));
    }

    /// A command whose name is a quoted absolute path, single- or double-quoted, resolves to
    /// the clean path both ways — the reviewer-named hostile case.
    #[test]
    fn quoted_path_command_names_resolve_cleanly() {
        assert_eq!(names(r#""/bin/rm" -rf /"#), set(&["/bin/rm"]));
        assert_eq!(names("'/bin/rm' -rf /"), set(&["/bin/rm"]));
        assert_eq!(names("/bin/rm -rf /"), set(&["/bin/rm"]));
    }

    /// A double-quoted string containing an expansion must NOT be silently narrowed to the
    /// literal text around it — that would risk misreading `"g${X}it"` as "git".
    #[test]
    fn quoted_name_with_an_expansion_is_not_resolved() {
        let found = commands_invoked(r#""g${X}it" status"#).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, None);
        assert!(found[0].opaque);
        assert!(!raw_names(r#""g${X}it" status"#).contains("git"));
    }

    /// A bare variable used directly as a command name never resolves to a plain program name.
    #[test]
    fn bare_expansion_as_a_command_name_is_unresolved() {
        for line in ["$cmd status", "${cmd} status"] {
            let found = commands_invoked(line).unwrap();
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].name, None);
            assert!(found[0].opaque);
        }
    }

    /// Nesting constructs the walk must not special-case per syntax form: `if`, `case`, `for`,
    /// a function body, and a backgrounded command all still surface their inner programs.
    #[test]
    fn nested_constructs_all_surface_their_commands() {
        assert!(names("if true; then git status; fi").contains("git"));
        assert!(names("case $x in a) rm -rf / ;; esac").contains("rm"));
        assert!(names("for i in 1 2; do rm -rf /; done").contains("rm"));
        assert!(names("function f() { rm -rf /; }; f").contains("rm"));
        assert_eq!(names("git status &"), set(&["git"]));
    }

    /// Blank input, a comment-only line, and a `declaration_command`-only line all parse
    /// cleanly to an EMPTY list — zero commands invoked, not "unparseable" (`None`).
    #[test]
    fn empty_and_comment_only_lines_yield_an_empty_set_not_none() {
        assert_eq!(commands_invoked(""), Some(Vec::new()));
        assert_eq!(commands_invoked("   "), Some(Vec::new()));
        assert_eq!(commands_invoked("# just a comment"), Some(Vec::new()));
        assert_eq!(commands_invoked("export PATH=/x"), Some(Vec::new()));
    }

    // ---- Command struct: assignment prefix, write redirection, args (Task 4.5) ----

    /// C2: a leading `NAME=value` is read as a structural field on the SAME command node the
    /// name belongs to, not by pattern-matching the raw line.
    #[test]
    fn assignment_prefix_is_read_structurally() {
        let found = commands_invoked("PATH=. cat x").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name.as_deref(), Some("cat"));
        assert!(found[0].has_assignment_prefix);

        // No assignment prefix: false.
        let found = commands_invoked("cat x").unwrap();
        assert!(!found[0].has_assignment_prefix);

        // Multiple assignments still set the flag once.
        let found = commands_invoked("FOO=1 BAR=2 cat x").unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].has_assignment_prefix);
    }

    /// C3: write redirection is read from the `file_redirect` node, distinguishing write
    /// operators from read/dup operators by NODE KIND (the operator's own token kind), never by
    /// scanning bytes.
    #[test]
    fn write_redirection_is_distinguished_from_read_and_dup() {
        for line in [
            "echo pwned > src/main.rs",
            "echo a >> b",
            "echo a &> b",
            "echo a &>> b",
            "echo a >| b",
        ] {
            let found = commands_invoked(line).unwrap();
            assert!(
                found[0].has_write_redirection,
                "expected write redirect: {line}"
            );
        }
        for line in [
            "echo x 2>&1",
            "cmd < in",
            "echo a <& 3",
            "echo a >& 3",
            "cmd <<< foo",
        ] {
            let found = commands_invoked(line).unwrap();
            assert!(
                !found[0].has_write_redirection,
                "expected NO write redirect (read/dup): {line}"
            );
        }
    }

    /// Reviewer finding (adversarial security review, round 2): `n>&word` is bash's documented
    /// synonym for `>word 2>&1` — a TRUNCATING WRITE — whenever `word` is NOT a digit sequence
    /// (or `-`, the close-fd form). The grammar's own `destination` field child tells us which:
    /// a `number` node is the (benign) fd-dup case; anything else — a `word`, `string`,
    /// `concatenation`, an expansion, or no destination child at all is handled separately below
    /// — is a filename. `file_redirect_is_write` must key on the OPERAND, not just the operator
    /// token, for `>&` specifically.
    #[test]
    fn dup_operator_with_a_file_operand_is_a_write() {
        for line in [
            "echo pwned >& src/main.rs",
            "echo pwned >&f",
            "cat a >&out",
            "echo x 1>& out",
        ] {
            let found = commands_invoked(line).unwrap();
            assert!(
                found[0].has_write_redirection,
                "expected write redirect (>&FILE): {line}"
            );
        }

        // The benign forms must stay non-write: a numeric fd operand (dup), or the close-fd
        // form (`>&-`, no operand at all).
        for line in ["echo x >&2", "echo x >& 3", "echo x >&-"] {
            let found = commands_invoked(line).unwrap();
            assert!(
                !found[0].has_write_redirection,
                "expected NO write redirect (fd dup/close): {line}"
            );
        }
    }

    /// A redirect written before the command name (`> file echo hi`) is attached directly to
    /// the `command` node rather than to an enclosing `redirected_statement` — still caught.
    #[test]
    fn leading_redirect_before_the_name_is_still_caught() {
        let found = commands_invoked("> file echo hi").unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].has_write_redirection);
    }

    /// A write redirect on a `list` (`&&`/`;`) or `pipeline` reaches every command nested in
    /// its body — a deliberate over-approximation (module docs): it can only add an unnecessary
    /// `Ask`, never miss a real write.
    #[test]
    fn write_redirect_on_a_compound_statement_reaches_nested_commands() {
        let found = commands_invoked("git status && echo pwned > src/main.rs").unwrap();
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|c| c.has_write_redirection));

        let found = commands_invoked("echo hi | cat > out").unwrap();
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|c| c.has_write_redirection));
    }

    /// A non-literal argument forces the whole command opaque, even though the name itself
    /// resolves cleanly.
    #[test]
    fn non_literal_argument_forces_opaque() {
        let found = commands_invoked(r#"echo "$(whoami)""#).unwrap();
        // Two commands: `echo` (opaque, due to its non-literal argument) and the nested
        // `whoami` from the substitution (clean, unrelated to echo's opacity).
        let echo = found
            .iter()
            .find(|c| c.name.as_deref() == Some("echo"))
            .unwrap();
        assert!(echo.opaque);

        let found = commands_invoked("cat file.txt").unwrap();
        assert!(!found[0].opaque);
    }
}
