//! Assembly of the six tools into what `core` actually consumes (design.md 3.3), plus the
//! crate-wide invariant tests that run once, over `catalog()`, rather than being re-derived
//! per tool: a seventh tool inherits every one of them for free, and a violation is caught by
//! a test whose name says which rule broke.

use hephaestus_events::ToolSchemaSnapshot;

use crate::tool::Tool;
use crate::tools::{Bash, Edit, Glob, Grep, Read, Write};

/// The six, in design.md 3.3's order: read, write, edit, bash, grep, glob. Order is part of
/// the cache prefix (design.md 2.7) and is asserted by the snapshot test.
///
/// Every tool struct here is a zero-field unit type — `Bash`, for instance, reaches its
/// `ExecOperations` seam through `ToolContext` at call time, not through a field on `Bash`
/// itself — so building the six is infallible. `LocalExecOperations::new()` and its `io::Result`
/// belong to whoever builds `core`'s `ToolContext` for a session, not to this function.
pub fn catalog() -> Vec<Box<dyn Tool>> {
    vec![
        Box::new(Read),
        Box::new(Write),
        Box::new(Edit),
        Box::new(Bash),
        Box::new(Grep),
        Box::new(Glob),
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

    // ---- 3: names_are_unique_and_the_expected_six ----

    #[test]
    fn names_are_unique_and_the_expected_six() {
        let names: Vec<&str> = catalog().iter().map(|tool| tool.name()).collect();
        assert_eq!(
            names,
            vec!["read", "write", "edit", "bash", "grep", "glob"],
            "catalog() must be exactly the six, in design.md 3.3's order — a seventh tool must \
             edit this test and the spec"
        );

        let unique: BTreeSet<&str> = names.iter().copied().collect();
        assert_eq!(unique.len(), names.len(), "tool names must be unique");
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

    // ---- 7: no_tool_touches_a_path_it_was_not_given ----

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

        for (tool, args, path_arg) in cases {
            let fs = RecordingFs::new();
            let context = ctx(dir.path(), &fs);
            let _ = tool.execute(&context, args);

            let target = resolve(dir.path(), path_arg);
            for (method, opened) in fs.recorded_calls() {
                // Exactly the resolved argument (`read`/`edit`); beneath it, for `grep`/`glob`'s
                // `read_dir` recursion (spec §6); or its own parent directory, the one ancestor
                // case — `write`'s `create_dir_all` before a new file's first write. Any path
                // outside that lineage (a sibling directory, or anywhere else) fails this.
                assert!(
                    opened == target || opened.starts_with(&target) || target.starts_with(&opened),
                    "{}: {method} touched {opened:?}, which is neither {target:?} nor on its \
                     ancestor/descendant line",
                    tool.name()
                );
            }
        }
    }
}
