//! Assembly of the tools into what `core` actually consumes (design.md 3.3), plus the
//! crate-wide invariant tests that run once, over `catalog()`, rather than being re-derived
//! per tool: a seventh tool inherits every one of them for free, and a violation is caught by
//! a test whose name says which rule broke. Todo-plan.md Task 3 is the first real test of that
//! claim — `todo` (docs/design/todo.md) is the appended seventh, and the completion note
//! records whether the invariant tests held with no per-tool exception.

use hephaestus_events::ToolSchemaSnapshot;

use crate::tool::Tool;
use crate::tools::{Bash, Edit, Glob, Grep, Read, Todo, Write};

/// The six built-ins, in design.md 3.3's order (read, write, edit, bash, grep, glob), with
/// `todo` (docs/design/todo.md §1.4) **appended last** as of todo-plan.md Task 3 — appended,
/// never inserted, because catalog order is part of the cache prefix (design.md 2.7) and
/// appending is the only position that leaves the six's own prefix contribution unchanged.
///
/// **Position "last", not "seventh."** [memory.md](../../../docs/design/memory.md) §4.1 rules a
/// `memory` tool into this same appended slot later; this comment claims only the append
/// discipline, never an ordinal, so it survives either landing order. Order is asserted by the
/// snapshot test.
///
/// Every tool struct here is a zero-field unit type — `Bash`, for instance, reaches its
/// `ExecOperations` seam through `ToolContext` at call time, not through a field on `Bash`
/// itself — so building the catalog is infallible. `LocalExecOperations::new()` and its
/// `io::Result` belong to whoever builds `core`'s `ToolContext` for a session, not to this
/// function.
pub fn catalog() -> Vec<Box<dyn Tool>> {
    vec![
        Box::new(Read),
        Box::new(Write),
        Box::new(Edit),
        Box::new(Bash),
        Box::new(Grep),
        Box::new(Glob),
        Box::new(Todo),
    ]
}

/// `Preamble.tools` as `events` wants it. A tool's `name`, `description`, and `input_schema`
/// map onto `ToolSchemaSnapshot` field for field — `events` never interprets `input_schema`,
/// so no translation happens here beyond the copy.
pub fn snapshots(tools: &[Box<dyn Tool>]) -> Vec<ToolSchemaSnapshot> {
    tools
        .iter()
        .map(|tool| ToolSchemaSnapshot {
            name: tool.name().to_string(),
            description: tool.description().to_string(),
            input_schema: tool.input_schema(),
        })
        .collect()
}

/// The fixed heading `prompt_section` puts above every tool's snippet.
const PROMPT_SECTION_HEADING: &str = "# Tools";

/// The tool section of the system prompt: a fixed heading plus each tool's `prompt_snippet`,
/// in catalog order, and no text of its own. Removing a tool removes exactly its lines — an
/// empty slice (a session with no tools active) produces an empty string, not a bare, dangling
/// heading.
pub fn prompt_section(tools: &[Box<dyn Tool>]) -> String {
    if tools.is_empty() {
        return String::new();
    }
    let mut out = String::from(PROMPT_SECTION_HEADING);
    for tool in tools {
        out.push('\n');
        out.push('\n');
        out.push_str(tool.prompt_snippet());
    }
    out.push('\n');
    out
}

/// Look a tool up by name. `core` dispatches with this; `None` for an unknown name lets the
/// orchestrator emit its own paired error result rather than this crate guessing at one.
pub fn find<'a>(tools: &'a [Box<dyn Tool>], name: &str) -> Option<&'a dyn Tool> {
    tools
        .iter()
        .find(|tool| tool.name() == name)
        .map(Box::as_ref)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    use hephaestus_events::{ErrorClass, SyntheticReason};

    use super::*;
    use crate::path::resolve;
    use crate::testutil::{RecordingFs, TempDir, ctx};
    use crate::tool::ResultView;

    // ---- 1: schemas_are_closed_objects ----

    #[test]
    fn schemas_are_closed_objects() {
        for tool in catalog() {
            let schema = tool.input_schema();
            assert_eq!(
                schema["type"],
                serde_json::json!("object"),
                "{}: schema must be a JSON Schema object",
                tool.name()
            );
            assert_eq!(
                schema["additionalProperties"],
                serde_json::json!(false),
                "{}: schema must set additionalProperties: false",
                tool.name()
            );

            let properties = schema["properties"].as_object().unwrap_or_else(|| {
                panic!("{}: schema properties must be a JSON object", tool.name())
            });
            let required = schema["required"]
                .as_array()
                .unwrap_or_else(|| panic!("{}: schema required must be a JSON array", tool.name()));

            for entry in required {
                let name = entry.as_str().unwrap_or_else(|| {
                    panic!("{}: a required entry must be a string", tool.name())
                });
                assert!(
                    properties.contains_key(name),
                    "{}: required key {name:?} is not among properties",
                    tool.name()
                );
            }

            for (name, property) in properties {
                let description = property
                    .get("description")
                    .and_then(|d| d.as_str())
                    .unwrap_or_else(|| {
                        panic!("{}: property {name:?} has no description", tool.name())
                    });
                assert!(
                    !description.is_empty(),
                    "{}: property {name:?} has an empty description",
                    tool.name()
                );
            }
        }
    }

    // ---- every_tool_returns_tool_output (core-crate-plan.md Task 1, test 5) ----

    #[test]
    fn every_tool_returns_tool_output() {
        // Mostly a build-level assertion — `Tool::execute` returning `Result<ToolOutput,
        // ToolFailure>` is what this whole crate compiling against `catalog()` already proves —
        // but one smoke call per tool actually constructs a `ToolOutput` and inspects its
        // `body`, rather than only type-checking the signature.
        let dir = TempDir::new("catalog-every-tool-returns-tool-output");
        dir.write("existing.txt", "hello\n");
        let local = crate::ops::local::LocalFsOperations;
        let exec =
            crate::ops::local::LocalExecOperations::new().expect("bash must exist for this test");
        let context = crate::tool::ToolContext {
            cwd: dir.path(),
            fs: &local,
            exec: &exec,
            exec_timeout: std::time::Duration::from_secs(5),
        };

        let read = Read
            .execute(&context, serde_json::json!({ "path": "existing.txt" }))
            .unwrap();
        assert!(!read.body.is_empty());

        let write = Write
            .execute(
                &context,
                serde_json::json!({ "path": "new.txt", "content": "x" }),
            )
            .unwrap();
        assert!(!write.body.is_empty());

        let edit = Edit
            .execute(
                &context,
                serde_json::json!({
                    "path": "existing.txt",
                    "old_string": "hello",
                    "new_string": "goodbye"
                }),
            )
            .unwrap();
        assert!(!edit.body.is_empty());

        let bash = Bash
            .execute(&context, serde_json::json!({ "command": "true" }))
            .unwrap();
        assert!(!bash.body.is_empty());

        let grep = Grep
            .execute(&context, serde_json::json!({ "pattern": "goodbye" }))
            .unwrap();
        assert!(!grep.body.is_empty());
        assert!(
            grep.eviction_hint.is_some(),
            "grep always records a hint, even for a small result"
        );

        let glob = Glob
            .execute(&context, serde_json::json!({ "pattern": "*.txt" }))
            .unwrap();
        assert!(!glob.body.is_empty());
    }

    // ---- 2: schemas_are_stable ----

    #[test]
    fn schemas_are_stable() {
        for tool in catalog() {
            let a = serde_json::to_string(&tool.input_schema()).unwrap();
            let b = serde_json::to_string(&tool.input_schema()).unwrap();
            assert_eq!(
                a,
                b,
                "{}: input_schema() must serialize identically across calls",
                tool.name()
            );
        }
    }

    // ---- 3: names_are_unique ----

    #[test]
    fn names_are_unique() {
        let names: Vec<&str> = catalog().iter().map(|tool| tool.name()).collect();
        let unique: BTreeSet<&str> = names.iter().copied().collect();
        assert_eq!(unique.len(), names.len(), "tool names must be unique");
    }

    // ---- catalog() appends todo last (todo-plan.md Task 3, docs/design/todo.md §1.4) ----

    #[test]
    fn catalog_appends_todo_last_with_the_existing_prefix_unchanged() {
        let names: Vec<&str> = catalog().iter().map(|tool| tool.name()).collect();
        assert_eq!(
            names.last(),
            Some(&"todo"),
            "todo must be catalog()'s last entry"
        );

        // A prefix assertion, not a length assertion (todo-plan.md Task 3): the point is that
        // the six pre-existing tools keep their exact order ahead of todo, not that the
        // catalog's total length is any particular number — a later sibling tool (memory.md
        // §4.1 rules one into this same appended slot) must not have to edit this test.
        let prefix = &names[..names.len() - 1];
        assert_eq!(
            prefix,
            ["read", "write", "edit", "bash", "grep", "glob"],
            "the six pre-existing tools must remain in this exact order ahead of todo"
        );
    }

    // ---- 4: descriptions_name_their_defaults ----

    /// `(tool name, property name)` pairs that are optional in their schema but carry no
    /// substitutable default: the property's absence changes the tool's behaviour in kind
    /// rather than falling back to some particular value. Grep's `glob` is the one case in the
    /// current six — omitting it means "no filter", not "some default glob" — so there is no
    /// default value for its description to name (spec §4 only requires naming an actual
    /// default; the `unwrap_or` in each tool's `execute` is the other copy this test cannot see
    /// directly, since `Tool::input_schema` is all a test over `catalog()` has to go on).
    const OPTIONAL_PROPERTIES_WITHOUT_A_DEFAULT: &[(&str, &str)] = &[("grep", "glob")];

    #[test]
    fn descriptions_name_their_defaults() {
        for tool in catalog() {
            let schema = tool.input_schema();
            let properties = schema["properties"].as_object().unwrap();
            let required: BTreeSet<&str> = schema["required"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|v| v.as_str())
                .collect();

            for (name, property) in properties {
                if required.contains(name.as_str()) {
                    continue;
                }
                if OPTIONAL_PROPERTIES_WITHOUT_A_DEFAULT.contains(&(tool.name(), name.as_str())) {
                    continue;
                }
                let description = property["description"].as_str().unwrap_or("");
                assert!(
                    description.to_ascii_lowercase().contains("default"),
                    "{}: optional property {name:?} must name its default in its description, \
                     got {description:?}",
                    tool.name()
                );
            }
        }
    }

    // ---- 5: renderers_never_panic ----

    #[test]
    fn renderers_never_panic() {
        let malformed_args: Vec<serde_json::Value> = vec![
            serde_json::Value::Null,
            serde_json::json!([]),
            serde_json::json!({}),
            serde_json::json!({"path": 42}),
            serde_json::json!({"unknown": "x"}),
            serde_json::json!({"a": {"b": {"c": {"d": {"e": "f"}}}}}),
        ];

        for tool in catalog() {
            for args in &malformed_args {
                let call = tool.render_call(args);
                assert!(
                    !call.is_empty(),
                    "{}: render_call returned an empty string for {args:?}",
                    tool.name()
                );

                let ok = tool.render_result(args, ResultView::Ok { body: "x" });
                assert!(
                    !ok.is_empty(),
                    "{}: render_result(Ok) returned an empty string for {args:?}",
                    tool.name()
                );

                let failed = tool.render_result(
                    args,
                    ResultView::Failed {
                        class: ErrorClass::ToolFailure,
                        message: "m",
                    },
                );
                assert!(
                    !failed.is_empty(),
                    "{}: render_result(Failed) returned an empty string for {args:?}",
                    tool.name()
                );

                let synthetic = tool.render_result(
                    args,
                    ResultView::Synthetic {
                        reason: SyntheticReason::Denied,
                        message: "m",
                    },
                );
                assert!(
                    !synthetic.is_empty(),
                    "{}: render_result(Synthetic) returned an empty string for {args:?}",
                    tool.name()
                );

                let evicted = tool.render_result(
                    args,
                    ResultView::Evicted {
                        body: "x",
                        path: "p",
                        tokens: 1,
                    },
                );
                assert!(
                    !evicted.is_empty(),
                    "{}: render_result(Evicted) returned an empty string for {args:?}",
                    tool.name()
                );
            }
        }
    }

    // ---- 6: prompt_section_is_assembly_only ----

    #[test]
    fn prompt_section_is_assembly_only() {
        let all = catalog();

        // The empty slice carries no tool's snippet — "the heading or empty, never stray
        // guidance" — regardless of which of those two this implementation picked.
        let empty = prompt_section(&[]);
        for tool in &all {
            assert!(
                !empty.contains(tool.prompt_snippet()),
                "prompt_section(&[]) must not contain {}'s snippet",
                tool.name()
            );
        }

        // Every singleton subset: contains exactly that member's snippet, and nothing
        // attributable to any other tool.
        for tool in &all {
            let subset: Vec<Box<dyn Tool>> = catalog()
                .into_iter()
                .filter(|t| t.name() == tool.name())
                .collect();
            let section = prompt_section(&subset);
            assert!(
                section.contains(tool.prompt_snippet()),
                "prompt_section(&[{}]) must contain its own snippet",
                tool.name()
            );
            for other in &all {
                if other.name() != tool.name() {
                    assert!(
                        !section.contains(other.prompt_snippet()),
                        "prompt_section(&[{}]) must not contain {}'s snippet",
                        tool.name(),
                        other.name()
                    );
                }
            }
        }

        // The full catalog: every member's snippet is present.
        let full = prompt_section(&all);
        for tool in &all {
            assert!(
                full.contains(tool.prompt_snippet()),
                "prompt_section(&catalog()) must contain {}'s snippet",
                tool.name()
            );
        }
    }

    // ---- prompt_section carries todo's snippet exactly once (todo-plan.md Task 3) ----

    #[test]
    fn prompt_section_contains_the_todo_snippet_exactly_once_and_ends_with_one_newline() {
        let section = prompt_section(&catalog());
        let todo_snippet = Todo.prompt_snippet();

        assert_eq!(
            section.matches(todo_snippet).count(),
            1,
            "todo's snippet must appear exactly once in prompt_section(&catalog())"
        );
        assert!(
            section.ends_with('\n') && !section.ends_with("\n\n"),
            "prompt_section must still end with exactly one trailing newline once todo is \
             appended, got {section:?}"
        );
    }

    // ---- journal_mirror defaults to None for every pre-existing tool (todo-plan.md Task 3,
    // docs/design/todo.md §4.4) ----

    #[test]
    fn every_pre_existing_tool_returns_none_from_journal_mirror() {
        // A walk over `catalog()`, not a hand-written tool list: a future tool appended without
        // overriding `journal_mirror` is caught by this test automatically, rather than
        // silently escaping a list that was never updated for it.
        let args = serde_json::json!({"anything": "at all"});
        let output = crate::tool::ToolOutput::plain("x");
        let call = hephaestus_events::ToolCallId::new("c1");

        for tool in catalog() {
            if tool.name() == "todo" {
                continue;
            }
            assert!(
                tool.journal_mirror(&args, &output, &call).is_none(),
                "{}: journal_mirror must default to None (docs/design/todo.md §4.4)",
                tool.name()
            );
        }
    }

    // ---- 7: no_tool_touches_a_path_it_was_not_given ----

    /// Whether `opened` is a path the containment guarantee (tools-crate.md §6, amended by
    /// Task 6 review I2) allows a tool to touch, given that it was handed `target =
    /// resolve(cwd, arg)`: exactly `target`; a path beneath `target`, for `grep`/`glob`'s
    /// `read_dir` recursion; or exactly `target`'s own parent directory, for `write`'s
    /// `create_dir_all` before a new file's first write.
    ///
    /// Deliberately NOT `target.starts_with(&opened)` (any ancestor of `target`, all the way up
    /// to `/`) — that wider check was Task 6's original predicate and a review finding (I1)
    /// caught it admitting paths this guarantee never licenses: `/` itself satisfies
    /// `target.starts_with(Path::new("/"))` for any absolute `target`, and so would every
    /// directory between `/` and `target`'s parent, none of which any of the six tools ever
    /// actually opens — `create_dir_all`'s own multi-level directory walk happens *inside*
    /// `LocalFsOperations`, below this seam; `RecordingFs` only ever sees the one path it was
    /// called with, `target.parent()` itself.
    fn is_within_containment_guarantee(opened: &Path, target: &Path) -> bool {
        opened == target || opened.starts_with(target) || Some(opened) == target.parent()
    }

    #[test]
    fn containment_predicate_rejects_every_ancestor_except_the_immediate_parent() {
        // Pins the I1 fix directly, independent of any tool: the predicate above must not
        // repeat the mistake of admitting `/` (or any other ancestor besides the one
        // `write` actually touches) just because it happens to be a prefix of `target`.
        let target = PathBuf::from("/some/deep/nested/target.txt");

        assert!(
            !is_within_containment_guarantee(Path::new("/"), &target),
            "the root directory must never be treated as within the guarantee"
        );
        assert!(
            !is_within_containment_guarantee(Path::new("/some"), &target),
            "a distant ancestor must not be admitted just because it prefixes target"
        );
        assert!(
            !is_within_containment_guarantee(Path::new("/some/deep"), &target),
            "an ancestor two levels up must not be admitted"
        );

        // The one ancestor the guarantee actually allows: target's own immediate parent.
        assert!(is_within_containment_guarantee(
            Path::new("/some/deep/nested"),
            &target
        ));

        // The unchanged cases: the target itself, and a path beneath it.
        assert!(is_within_containment_guarantee(&target, &target));
        assert!(is_within_containment_guarantee(
            Path::new("/some/deep/nested/target.txt/inner"),
            &target
        ));

        // A sibling — sharing target's parent but not equal to it, not beneath target, and not
        // target's parent either — must still be rejected.
        assert!(!is_within_containment_guarantee(
            Path::new("/some/deep/nested/other.txt"),
            &target
        ));
    }

    #[test]
    fn no_tool_touches_a_path_it_was_not_given() {
        let dir = TempDir::new("catalog-path-containment");
        dir.write("sub/target.txt", "hello\nworld\n");

        // (tool, args, the path argument it was given). `bash` is excluded: its only seam is
        // `ExecOperations` (spec §6) — it never calls `FsOperations` at all.
        let cases: Vec<(Box<dyn Tool>, serde_json::Value, &str)> = vec![
            (
                Box::new(Read),
                serde_json::json!({"path": "sub/target.txt"}),
                "sub/target.txt",
            ),
            (
                Box::new(Write),
                serde_json::json!({"path": "sub/new.txt", "content": "hi\n"}),
                "sub/new.txt",
            ),
            (
                Box::new(Edit),
                serde_json::json!({
                    "path": "sub/target.txt",
                    "old_string": "hello",
                    "new_string": "hi",
                }),
                "sub/target.txt",
            ),
            (
                Box::new(Grep),
                serde_json::json!({"pattern": "hello", "path": "sub"}),
                "sub",
            ),
            (
                Box::new(Glob),
                serde_json::json!({"pattern": "*.txt", "path": "sub"}),
                "sub",
            ),
        ];

        // Coverage guard: the hand-enumerated cases above, plus the documented `bash` and
        // `todo` exclusions, must cover exactly `catalog()`'s names — so a path-taking tool
        // added later cannot silently escape this invariant by going unmentioned here. `bash`
        // is excluded because its only seam is `ExecOperations` (spec §6) — it never calls
        // `FsOperations` at all. `todo` (docs/design/todo.md §1.4, todo-plan.md Task 3) is
        // excluded for the same reason one level further: its `execute` takes
        // `_ctx: &ToolContext<'_>` and never reads it, so it calls neither `FsOperations` nor
        // `ExecOperations` — there is no path argument for this invariant to check.
        let mut covered: BTreeSet<&str> = cases.iter().map(|(tool, _, _)| tool.name()).collect();
        covered.insert("bash");
        covered.insert("todo");
        let all_names: BTreeSet<&str> = catalog().iter().map(|tool| tool.name()).collect();
        assert_eq!(
            covered, all_names,
            "this test's cases plus the documented bash/todo exclusions must cover every name \
             in catalog() — a new tool must be added to one of the three"
        );

        for (tool, args, path_arg) in cases {
            let fs = RecordingFs::new();
            let context = ctx(dir.path(), &fs);
            let _ = tool.execute(&context, args);

            let target = resolve(dir.path(), path_arg);
            for (method, opened) in fs.recorded_calls() {
                assert!(
                    is_within_containment_guarantee(&opened, &target),
                    "{}: {method} touched {opened:?}, which the containment guarantee \
                     (tools-crate.md §6) does not license for target {target:?}",
                    tool.name()
                );
            }
        }
    }

    // ---- find() ----

    #[test]
    fn find_returns_the_matching_tool_by_exact_name() {
        let tools = catalog();
        let found = find(&tools, "read").expect("read must be found by its exact name");
        assert_eq!(found.name(), "read");
    }

    #[test]
    fn find_is_case_sensitive() {
        let tools = catalog();
        assert!(
            find(&tools, "READ").is_none(),
            "find must not match a differently-cased name"
        );
    }

    #[test]
    fn find_returns_none_for_an_unknown_name() {
        let tools = catalog();
        assert!(find(&tools, "does-not-exist").is_none());
    }

    #[test]
    fn find_returns_none_for_an_empty_slice() {
        assert!(find(&[], "read").is_none());
    }
}
