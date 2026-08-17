//! `programs_invoked` — the parsed-bash allowlist's only source of truth for "what does this
//! command line actually run" (design.md 3.5, core spec §6.2).
//!
//! Everything here walks a `tree-sitter-bash` parse tree; nothing here matches the raw string.
//! `cargo clippy`-visible acceptance criterion: no `regex`, no `str::contains`, anywhere below.
//!
//! ## The resolution rule, and why it can never falsely `Allow`
//!
//! For each `command` node's `name` field, this module resolves a program name only when doing
//! so is a purely STRUCTURAL, parse-tree-driven operation with no runtime dependency:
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
//!   is left unresolved (below): only the STATIC case gets this treatment.
//! - a single-quoted `raw_string` (`'rm'`) → its text with the first and last byte (the
//!   grammar-guaranteed enclosing `'` characters) removed. Single-quoted bash strings can never
//!   contain an expansion — that is a property of the bash language itself, not something this
//!   function decides — so this is unconditionally safe, unlike the backslash case above.
//! - anything else — `concatenation` (`git${IFS}status`), a bare `expansion`/`simple_expansion`
//!   (`$cmd`, `${cmd}`), a `command_substitution`/`process_substitution`/`arithmetic_expansion`
//!   used directly as a name, a `string` mixing in an expansion, an `ansi_c_string`, or any
//!   node kind not enumerated above — resolves to that node's own raw source span, quotes and
//!   all, exactly as if it were an unrecognized program name. It is deliberately NOT dropped or
//!   folded into `None` for the whole command line: reporting it as one more opaque entry in
//!   the set is what makes `AllowlistPolicy`'s "any entry not on the allowlist forces `Ask`"
//!   rule work uniformly, with no second code path for "a name we couldn't resolve". Since a
//!   raw span like `git${IFS}status` or `${cmd}` can never coincide with a plain, allowlisted
//!   program name, this can only ever cause an unnecessary `Ask`, never a false `Allow`.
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

use std::collections::BTreeSet;

use tree_sitter::Node;

/// Every program a bash command line invokes, from the PARSE TREE, never the raw string
/// (design.md 3.5: "claude-code's changelog is a graveyard of string-matching bypasses").
/// `git status && rm -rf /` yields two programs, not one opaque string.
///
/// `None` when the command does not parse (`tree_sitter::Tree::root_node().has_error()`) — an
/// unbalanced quote, for instance. An unparseable command is `Ask`, never `Allow` (`policy.rs`):
/// it is precisely the case a string matcher would have been fooled by.
///
/// The returned set can be empty (a comment, blank input, or a `declaration_command`-only
/// line): that means "this line invokes zero external programs", not "unparseable" — the two
/// are deliberately distinguished by `Option` vs. an empty `Some`.
pub fn programs_invoked(command: &str) -> Option<BTreeSet<String>> {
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

    let mut programs = BTreeSet::new();
    collect_commands(tree.root_node(), command, &mut programs);
    Some(programs)
}

/// Recursively visits every node in the tree — `list`, `pipeline`, `subshell`,
/// `command_substitution`, `if_statement`, `case_statement`, `for_statement`,
/// `function_definition`, an argument's nested substitution, and everything else the grammar
/// can nest a `command` inside — and records one entry per `command` node found, regardless of
/// nesting depth or which construct contains it. This is what makes `git status && rm -rf /`,
/// `(git status)`, `` `rm -rf /` ``, and `git commit -m "$(rm -rf /)"` all correctly yield
/// their inner programs without a bespoke code path per syntactic construct.
fn collect_commands(node: Node, source: &str, out: &mut BTreeSet<String>) {
    if node.kind() == "command"
        && let Some(name_node) = node.child_by_field_name("name")
    {
        out.insert(resolve_command_name(name_node, source));
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_commands(child, source, out);
    }
}

/// `name_node` is a `command_name` node, which always wraps exactly one child (the grammar
/// requires it). Dispatches on that child's kind per this module's documented resolution rule.
fn resolve_command_name(name_node: Node, source: &str) -> String {
    match name_node.named_child(0) {
        Some(inner) => resolve_inner(inner, source),
        // Defensive only: the grammar declares `command_name`'s child required, so this arm is
        // unreachable in practice. Fall back to the node's own span rather than panicking.
        None => span(name_node, source),
    }
}

fn resolve_inner(node: Node, source: &str) -> String {
    match node.kind() {
        "word" => span(node, source),
        "raw_string" => {
            let raw = span(node, source);
            // Grammar-guaranteed: a `raw_string` token always begins and ends with the `'`
            // that makes it one. Not a string-match — the node KIND already told us this.
            if raw.len() >= 2 {
                raw[1..raw.len() - 1].to_string()
            } else {
                raw
            }
        }
        "string" => {
            let mut cursor = node.walk();
            let named: Vec<Node> = node.named_children(&mut cursor).collect();
            if named.iter().all(|c| c.kind() == "string_content") {
                named
                    .iter()
                    .map(|c| span(*c, source))
                    .collect::<Vec<_>>()
                    .join("")
            } else {
                // An expansion or substitution lives inside this string: not statically
                // resolvable. Report the whole quoted span, unresolved (see module docs).
                span(node, source)
            }
        }
        // `concatenation`, `expansion`, `simple_expansion`, `command_substitution`,
        // `process_substitution`, `arithmetic_expansion`, `ansi_c_string`, and anything else:
        // opaque by construction. See the module doc comment for why this can never cause a
        // false `Allow`.
        _ => span(node, source),
    }
}

fn span(node: Node, source: &str) -> String {
    source[node.byte_range()].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    /// Test 1. `git status && rm -rf /` → two programs; `a; b | c` → three; a subshell and a
    /// `$(…)` substitution each contribute theirs.
    #[test]
    fn chained_commands_yield_every_program() {
        assert_eq!(
            programs_invoked("git status && rm -rf /").unwrap(),
            set(&["git", "rm"])
        );
        assert_eq!(programs_invoked("a; b | c").unwrap(), set(&["a", "b", "c"]));

        // Subshell.
        assert_eq!(programs_invoked("(git status)").unwrap(), set(&["git"]));

        // `$(…)` substitution: the outer command's own name IS the substitution (a highly
        // unusual, but syntactically valid, line — the substitution's output would be run as a
        // command), which resolves to its own opaque raw span; the walk separately finds the
        // substitution's INNER `command` node too. Both are asserted — this is the "found
        // nested, regardless of position" property, not a single blessed shape.
        let found = programs_invoked("$(git status)").unwrap();
        assert!(found.contains("git"));
        assert!(found.contains("$(git status)"));

        // Backtick substitution: same treatment as `$(…)`.
        let found = programs_invoked("`rm -rf /`").unwrap();
        assert!(found.contains("rm"));

        // A command substitution nested inside an ordinary argument.
        assert_eq!(
            programs_invoked(r#"git commit -m "$(rm -rf /)""#).unwrap(),
            set(&["git", "rm"])
        );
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
        let found = programs_invoked(r#"g\it status"#).unwrap();
        assert_eq!(found, set(&[r"g\it"]));
        assert!(!found.contains("git"));

        // `${IFS}` used to hide whitespace from a source-text scan (the same mechanism as the
        // well-known `rm${IFS}-rf${IFS}/` bypass): the command name is a `concatenation`, so it
        // resolves to its own opaque raw span, not to "git" or anything on an allowlist — and a
        // naive `starts_with("git")` check on the raw line WOULD have matched (the line's first
        // three bytes literally are "git"), which is exactly the bypass this design closes.
        let found = programs_invoked("git${IFS}status").unwrap();
        assert!(found.iter().next().unwrap().starts_with("git"));
        assert!(!found.contains("git"));
        assert_eq!(found, set(&["git${IFS}status"]));

        // A quoted program name: quote removal IS a structural, parser-driven operation (see
        // module docs), so this DOES resolve cleanly to "rm" — proving the parser correctly
        // identifies the real program even when naive prefix/substring checks over the raw text
        // would be looking for an unquoted "rm" and could be tuned to miss the quoted form.
        assert_eq!(programs_invoked(r#""rm" -rf /"#).unwrap(), set(&["rm"]));

        // The base case 3.5 exists for: a naive check that only looks at the first token (or a
        // `starts_with` on an allowed prefix) would see `echo` and stop; the parser finds both.
        assert_eq!(
            programs_invoked("echo hi; rm -rf /").unwrap(),
            set(&["echo", "rm"])
        );
    }

    /// Test 3. An unbalanced quote is a parse error, never a partial or best-effort result.
    #[test]
    fn unparseable_command_is_none() {
        assert_eq!(programs_invoked("git status'"), None);
        assert_eq!(programs_invoked("echo \"unterminated"), None);
    }

    // ---- over-coverage: hostile inputs the plan names explicitly (bash.rs docstring) ----

    /// `eval`/`exec` are reported as themselves, not unwrapped — see the module doc comment for
    /// why the safety property lives in `policy.rs` never allowlisting them, not here.
    #[test]
    fn eval_and_exec_are_reported_as_themselves_not_unwrapped() {
        let found = programs_invoked(r#"eval "rm -rf /""#).unwrap();
        assert_eq!(found, set(&["eval"]));
        assert!(!found.contains("rm"));

        let found = programs_invoked("exec rm -rf /").unwrap();
        assert_eq!(found, set(&["exec"]));
        assert!(!found.contains("rm"));
    }

    /// A heredoc body is opaque data to the grammar, not parsed as bash — a command hidden
    /// inside one destined for a shell that WOULD interpret it is a documented gap (module
    /// docs), covered the same way `eval`/`exec` are: by the target program's own name.
    #[test]
    fn heredoc_body_is_not_parsed_as_nested_commands() {
        let found = programs_invoked("cat <<EOF\nrm -rf /\nEOF").unwrap();
        assert_eq!(found, set(&["cat"]));
    }

    /// A command whose name is a quoted absolute path, single- or double-quoted, resolves to
    /// the clean path both ways — the reviewer-named hostile case.
    #[test]
    fn quoted_path_command_names_resolve_cleanly() {
        assert_eq!(
            programs_invoked(r#""/bin/rm" -rf /"#).unwrap(),
            set(&["/bin/rm"])
        );
        assert_eq!(
            programs_invoked("'/bin/rm' -rf /").unwrap(),
            set(&["/bin/rm"])
        );
        assert_eq!(
            programs_invoked("/bin/rm -rf /").unwrap(),
            set(&["/bin/rm"])
        );
    }

    /// A double-quoted string containing an expansion must NOT be silently narrowed to the
    /// literal text around it — that would risk misreading `"g${X}it"` as "git".
    #[test]
    fn quoted_name_with_an_expansion_is_not_resolved() {
        let found = programs_invoked(r#""g${X}it" status"#).unwrap();
        assert!(!found.contains("git"));
        assert_eq!(found, set(&[r#""g${X}it""#]));
    }

    /// A bare variable used directly as a command name never resolves to a plain program name.
    #[test]
    fn bare_expansion_as_a_command_name_is_unresolved() {
        assert_eq!(programs_invoked("$cmd status").unwrap(), set(&["$cmd"]));
        assert_eq!(programs_invoked("${cmd} status").unwrap(), set(&["${cmd}"]));
    }

    /// Nesting constructs the walk must not special-case per syntax form: `if`, `case`, `for`,
    /// a function body, and a backgrounded command all still surface their inner programs.
    #[test]
    fn nested_constructs_all_surface_their_commands() {
        assert!(
            programs_invoked("if true; then git status; fi")
                .unwrap()
                .contains("git")
        );
        assert!(
            programs_invoked("case $x in a) rm -rf / ;; esac")
                .unwrap()
                .contains("rm")
        );
        assert!(
            programs_invoked("for i in 1 2; do rm -rf /; done")
                .unwrap()
                .contains("rm")
        );
        assert!(
            programs_invoked("function f() { rm -rf /; }; f")
                .unwrap()
                .contains("rm")
        );
        assert_eq!(programs_invoked("git status &").unwrap(), set(&["git"]));
    }

    /// Blank input, a comment-only line, and a `declaration_command`-only line all parse
    /// cleanly to an EMPTY set — zero programs invoked, not "unparseable" (`None`).
    #[test]
    fn empty_and_comment_only_lines_yield_an_empty_set_not_none() {
        assert_eq!(programs_invoked(""), Some(BTreeSet::new()));
        assert_eq!(programs_invoked("   "), Some(BTreeSet::new()));
        assert_eq!(programs_invoked("# just a comment"), Some(BTreeSet::new()));
        assert_eq!(programs_invoked("export PATH=/x"), Some(BTreeSet::new()));
    }
}
