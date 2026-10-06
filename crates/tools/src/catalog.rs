//! Assembly of the tools into what `core` actually consumes (design.md 3.3), plus the
//! crate-wide invariant tests that run once, over `catalog()`, rather than being re-derived
//! per tool: a newly appended tool inherits every one of them for free, and a violation is
//! caught by a test whose name says which rule broke. Todo-plan.md Task 3 was the first real
//! test of that claim — `todo` was appended — memory-plan.md Task 7 the second — `memory`
//! appended after it — and webfetch-plan.md Task 13 the third — `webfetch` appended after that.
//! The catalog's tool count is never restated as a number in this comment: it is whatever
//! `catalog().len()` reports, pinned by the census in the committed snapshot
//! (`crates/tools/tests/catalog.snapshot.txt`) and by the crate-wide invariant tests below,
//! both of which record whether they held with no per-tool exception.

use hephaestus_events::ToolSchemaSnapshot;

use crate::tool::Tool;
use crate::tools::{
    AskUser, Bash, Edit, Glob, Grep, McpCall, McpSearch, Memory, Read, Todo, Webfetch, Websearch,
    Write,
};

/// The six built-ins, in design.md 3.3's order (read, write, edit, bash, grep, glob), with
/// `todo` (docs/design/todo.md §1.4) appended after them as of todo-plan.md Task 3,
/// `memory` (memory.md §4.1) appended after `todo` as of memory-plan.md Task 7, and `webfetch`
/// (webfetch.md §3, §9.1) appended after `memory` as of webfetch-plan.md Task 13, and `ask_user`
/// (the T3a brief, 2026-10-06) appended after `webfetch` — each appended **last** at its own
/// landing, never inserted, because catalog order is part of the cache prefix (design.md 2.7) and
/// appending is the only position that leaves every earlier entry's prefix contribution unchanged.
///
/// **Position "last", stated as a position, never as an ordinal or a total** (Global Constraint
/// 18, memory-plan.md): this comment names no count for the catalog as a whole — the census is
/// `catalog().len()` and the committed snapshot, not a number restated here. Order is asserted
/// by the snapshot test and by `catalog.rs`'s own prefix tests.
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
        Box::new(Memory),
        Box::new(Webfetch),
        Box::new(AskUser),
    ]
}

/// Which config-gated tool groups a catalog should include, beyond the built-ins [`catalog`]
/// always returns (mcp.md §2.5, §10; mcp-plan.md Task 9). Two fields — `mcp` and `websearch` —
/// because those are the only config-gated groups this crate knows how to append: subagents'
/// `task` tool is `core`-owned and never enters this struct or this crate at all (mcp.md §2.5's
/// revised note, 2026-09-01: *"subagents' `task` is `core`-owned and never enters `catalog_with`
/// at all — it is pushed in `core::ingredients::build_agent_parts`"*). `Default` is "nothing
/// extra" — exactly [`catalog`]'s own list.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct CatalogFeatures {
    /// When set, [`catalog_with`] appends `mcp_search` then `mcp_call`, in that order, after
    /// the last built-in and after `websearch` when that is set too.
    pub mcp: bool,
    /// When set, [`catalog_with`] appends `websearch` right after the last built-in and BEFORE
    /// the MCP pair. The server sets it at session creation when a search key is configured; with
    /// no key the model is never offered the tool.
    pub websearch: bool,
}

/// [`catalog`]'s built-ins, plus `websearch` when `features.websearch` is set, then the
/// config-gated MCP proxy pair when `features.mcp` is set (mcp.md §2.5) — in that order, so
/// `websearch` is always right after the last built-in and the MCP pair is always the tail.
/// **Appends, never inserts, and never reorders [`catalog`]'s own output** — the
/// same argument todo.md and memory.md each made for their own landing, reused here: appending
/// is the only position that leaves every earlier entry's cache-prefix contribution unchanged
/// (design.md 2.7). `catalog()` itself does not change by one byte because of this function's
/// existence — it is called from inside this function's own body and nowhere else does its
/// return value change shape.
///
/// **This is not the site that reaches a `Preamble` or an `Agent`.** That is
/// `AgentIngredients::catalog()` (subagents.md §8.4(a), Global Constraint 24 of mcp-plan.md) —
/// a defaulted trait method in `core`/`server`, the one place config decides whether to call
/// [`catalog`] or this function. A call site for this function anywhere else in the workspace
/// (other than inside that one method's own implementation) has reintroduced the two-site drift
/// both specs exist to close.
pub fn catalog_with(features: CatalogFeatures) -> Vec<Box<dyn Tool>> {
    let mut tools = catalog();
    if features.websearch {
        tools.push(Box::new(Websearch));
    }
    if features.mcp {
        tools.push(Box::new(McpSearch));
        tools.push(Box::new(McpCall));
    }
    tools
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
    use crate::mcp::{CallOutcome, Roster};
    use crate::path::resolve;
    use crate::testutil::{RecordingFs, RecordingMcp, RecordingWeb, TempDir, ctx, ctx_with_mcp};
    use crate::tool::{ResultView, ToolContext};
    use crate::web::{WebFailure, WebOutcome, WebPage, WebRefusal, WebStatus};

    /// A small successful page: the answer `RecordingWeb` gives every `webfetch` call a test
    /// below makes, so the tool has something to frame.
    fn smoke_page() -> WebPage {
        WebPage {
            requested: "https://example.com/".to_string(),
            url: "https://example.com/".to_string(),
            host: "example.com".to_string(),
            status: 200,
            content_type: "text/plain".to_string(),
            converted: false,
            received_bytes: 6,
            text: "hello\n".to_string(),
            truncated: false,
        }
    }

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
        // `webfetch`'s smoke call below needs a web seam that answers; no other tool reads it.
        let web = RecordingWeb::new(WebOutcome::Page(smoke_page()));
        let context = ToolContext {
            cwd: dir.path(),
            fs: &local,
            exec: &exec,
            exec_timeout: std::time::Duration::from_secs(5),
            mcp: &crate::mcp::NoMcpServers,
            web: &web,
            user: &crate::user::NoUser,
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

        // `webfetch` (webfetch-plan.md Task 13): over `RecordingWeb`, so the call reaches only
        // the web seam, and the URL arrives there exactly as the model wrote it.
        let webfetch = Webfetch
            .execute(
                &context,
                serde_json::json!({ "url": "https://example.com/" }),
            )
            .unwrap();
        assert!(!webfetch.body.is_empty());
        let fetches = web.fetch_calls();
        assert_eq!(fetches.len(), 1, "one webfetch call is one fetch");
        assert_eq!(
            fetches[0].0, "https://example.com/",
            "the model's string crosses the web seam verbatim"
        );

        // `ask_user` (the T3a brief): over the shipped `NoUser` default, so the call reaches only
        // the user seam and answers that nobody is there.
        let ask_user = AskUser
            .execute(
                &context,
                serde_json::json!({ "questions": [{
                    "question": "Which?",
                    "options": [{ "label": "a" }, { "label": "b" }]
                }] }),
            )
            .unwrap();
        assert!(ask_user.body.starts_with("Nobody is available to answer"));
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

    // ---- catalog() appends ask_user last (the T3a brief, 2026-10-06) ----
    //
    // Supersedes the earlier `catalog_appends_webfetch_last_with_the_existing_prefix_unchanged`
    // (webfetch-plan.md Task 13), which had itself superseded the `memory` and `todo` versions of
    // this test: the order change `ask_user`'s landing makes is itself a cache-prefix change
    // (design.md 2.7), so this test's expected list is updated deliberately in this same commit.

    #[test]
    fn catalog_appends_ask_user_last_with_the_existing_prefix_unchanged() {
        let names: Vec<&str> = catalog().iter().map(|tool| tool.name()).collect();
        assert_eq!(
            names.last(),
            Some(&"ask_user"),
            "ask_user must be catalog()'s last entry"
        );

        // A prefix assertion, not a length assertion (position, never an ordinal or a total —
        // memory-plan.md Global Constraint 18): the point is that every pre-existing tool —
        // including `webfetch`, appended last before this one — keeps its exact order ahead of
        // `ask_user`, not that the catalog's total length is any particular number.
        let prefix = &names[..names.len() - 1];
        assert_eq!(
            prefix,
            [
                "read", "write", "edit", "bash", "grep", "glob", "todo", "memory", "webfetch"
            ],
            "the nine pre-existing tools must remain in this exact order ahead of ask_user"
        );
    }

    /// `ask_user` is unconditional: every feature combination carries it, at the same place in
    /// the built-ins, ahead of the config-gated tools `catalog_with` appends after them.
    #[test]
    fn every_catalog_with_feature_set_still_offers_ask_user_right_after_the_built_ins() {
        let built_ins = catalog().len();
        for features in [
            CatalogFeatures::default(),
            CatalogFeatures {
                mcp: true,
                websearch: false,
            },
            CatalogFeatures {
                mcp: false,
                websearch: true,
            },
            CatalogFeatures {
                mcp: true,
                websearch: true,
            },
        ] {
            let names = names_of(&catalog_with(features));
            assert_eq!(names[built_ins - 1], "ask_user", "{features:?}");
        }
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

    // ---- prompt_section carries memory's snippet exactly once, still under one heading
    // (memory-plan.md Task 7) ----

    #[test]
    fn prompt_section_contains_the_memory_snippet_exactly_once_and_ends_with_one_newline() {
        let section = prompt_section(&catalog());
        let memory_snippet = Memory.prompt_snippet();

        assert_eq!(
            section.matches(memory_snippet).count(),
            1,
            "memory's snippet must appear exactly once in prompt_section(&catalog())"
        );
        assert_eq!(
            section.matches(PROMPT_SECTION_HEADING).count(),
            1,
            "prompt_section must still carry exactly one heading once memory is appended, got \
             {section:?}"
        );
        assert!(
            section.ends_with('\n') && !section.ends_with("\n\n"),
            "prompt_section must still end with exactly one trailing newline once memory is \
             appended, got {section:?}"
        );
    }

    // ---- snapshots() round-trips the new ToolSchemaSnapshot (memory-plan.md Task 7) ----

    #[test]
    fn snapshots_round_trips_memorys_schema() {
        let tools = catalog();
        let snaps = snapshots(&tools);
        let memory_snapshot = snaps
            .iter()
            .find(|snapshot| snapshot.name == "memory")
            .expect("memory must appear in snapshots(&catalog())");

        assert_eq!(memory_snapshot.name, Memory.name());
        assert_eq!(memory_snapshot.description, Memory.description());
        assert_eq!(memory_snapshot.input_schema, Memory.input_schema());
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

    /// Whether `opened` is one `.git`-presence probe of `memory`'s own `project_root` walk
    /// (`crate::roots::project_root`, memory.md §3.2) — `<ancestor>/.git` for some `ancestor` of
    /// `cwd`, inclusive of `cwd` itself.
    ///
    /// **A second, narrower licence alongside [`is_within_containment_guarantee`], not a
    /// replacement for it** (recorded per memory-plan.md Task 7's own instruction: "any of them
    /// failing on `memory` is a finding worth recording... even if it is trivially fixed").
    /// `memory` is the one tool in `catalog()` whose target is not `resolve(cwd, arg)` — it takes
    /// no `path` argument at all (Global Constraint 16) — so before `target` is even known it
    /// walks upward from `cwd` stat-ing `.git` at each level (`tools-crate.md §6`: "path
    /// resolution is not containment"; that resolution is exactly this walk). Every path this
    /// probe touches was reachable from `cwd`, which every tool is handed regardless of
    /// arguments, and the walk is bounded and deterministic — it stops at the first `.git` found
    /// or at the filesystem root — so it is licensed on the same "the tool was given this much"
    /// basis as `target` itself, just not by the target-shaped predicate above.
    fn is_a_project_root_git_probe(opened: &Path, cwd: &Path) -> bool {
        opened.file_name() == Some(std::ffi::OsStr::new(".git"))
            && matches!(opened.parent(), Some(parent) if cwd.starts_with(parent))
    }

    #[test]
    fn project_root_git_probe_predicate_admits_every_ancestor_of_cwd_and_nothing_else() {
        let cwd = PathBuf::from("/some/deep/nested/cwd");

        // Every ancestor's `.git`, including `cwd`'s own — the exact sequence `project_root`
        // walks through when no `.git` is ever found.
        assert!(is_a_project_root_git_probe(&cwd.join(".git"), &cwd));
        assert!(is_a_project_root_git_probe(
            Path::new("/some/deep/nested/.git"),
            &cwd
        ));
        assert!(is_a_project_root_git_probe(
            Path::new("/some/deep/.git"),
            &cwd
        ));
        assert!(is_a_project_root_git_probe(Path::new("/some/.git"), &cwd));
        assert!(is_a_project_root_git_probe(Path::new("/.git"), &cwd));

        // Not admitted: a `.git` that is not an ancestor of `cwd` at all, and any non-`.git`
        // entry, however placed.
        assert!(!is_a_project_root_git_probe(
            Path::new("/some/other/.git"),
            &cwd
        ));
        assert!(!is_a_project_root_git_probe(&cwd.join("MEMORY.md"), &cwd));
        assert!(!is_a_project_root_git_probe(
            &cwd.join(".hephaestus").join(".git"),
            &cwd
        ));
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
            (
                Box::new(Memory),
                serde_json::json!({"op": "add", "text": "probe"}),
                ".hephaestus/MEMORY.md",
            ),
        ];

        // Coverage guard: the hand-enumerated cases above, plus the documented `bash`, `todo`
        // and `webfetch` exclusions, must cover exactly `catalog()`'s names — so a path-taking
        // tool added later cannot silently escape this invariant by going unmentioned here.
        // `bash` is excluded because its only seam is `ExecOperations` (spec §6) — it never
        // calls `FsOperations` at all. `todo` (docs/design/todo.md §1.4, todo-plan.md Task 3)
        // is excluded for the same reason one level further: its `execute` takes
        // `_ctx: &ToolContext<'_>` and never reads it, so it calls neither `FsOperations` nor
        // `ExecOperations` — there is no path argument for this invariant to check. `webfetch`
        // (docs/design/webfetch.md §3.1, webfetch-plan.md Task 13) is excluded because it takes
        // no path argument and never reads `ctx.fs`: its one seam is `ctx.web`. That is proved,
        // not assumed, by `webfetch_touches_neither_the_filesystem_nor_a_child_process` below.
        let mut covered: BTreeSet<&str> = cases.iter().map(|(tool, _, _)| tool.name()).collect();
        covered.insert("bash");
        covered.insert("todo");
        covered.insert("webfetch");
        // `ask_user` (the T3a brief) is excluded for `webfetch`'s reason: it takes no path
        // argument and never reads `ctx.fs` — its one seam is `ctx.user`. Proved, not assumed, by
        // `ask_user_touches_neither_the_filesystem_nor_a_child_process` below.
        covered.insert("ask_user");
        let all_names: BTreeSet<&str> = catalog().iter().map(|tool| tool.name()).collect();
        assert_eq!(
            covered, all_names,
            "this test's cases plus the documented bash/todo/webfetch/ask_user exclusions must \
             cover every name in catalog() — a new tool must be added to one of the five"
        );

        for (tool, args, path_arg) in cases {
            let fs = RecordingFs::new();
            let context = ctx(dir.path(), &fs);
            let _ = tool.execute(&context, args);

            let target = resolve(dir.path(), path_arg);
            for (method, opened) in fs.recorded_calls() {
                // `memory` alone gets the second licence: its `project_root` walk (memory.md
                // §3.2) stats `.git` at every ancestor of `cwd` before `target` is even known,
                // which `is_within_containment_guarantee` — built for `target = resolve(cwd,
                // arg)` — has no way to admit.
                let licensed = is_within_containment_guarantee(&opened, &target)
                    || (tool.name() == "memory"
                        && is_a_project_root_git_probe(&opened, dir.path()));
                assert!(
                    licensed,
                    "{}: {method} touched {opened:?}, which neither the containment guarantee \
                     (tools-crate.md §6) for target {target:?} nor, for memory, the \
                     project_root .git-probe licence admits",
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

    // ---- catalog_with (mcp-plan.md Task 9) ----

    #[test]
    fn catalog_with_default_features_is_identical_in_name_and_order_to_catalog() {
        let base: Vec<&str> = catalog().iter().map(|tool| tool.name()).collect();
        let with_no_features: Vec<&str> = catalog_with(CatalogFeatures::default())
            .iter()
            .map(|tool| tool.name())
            .collect();
        assert_eq!(
            base, with_no_features,
            "catalog_with with every feature off must equal catalog()"
        );
    }

    #[test]
    fn catalog_with_mcp_appends_mcp_search_then_mcp_call_after_every_built_in() {
        let base: Vec<&str> = catalog().iter().map(|tool| tool.name()).collect();
        let with_mcp: Vec<&str> = catalog_with(CatalogFeatures {
            mcp: true,
            websearch: false,
        })
        .iter()
        .map(|tool| tool.name())
        .collect();

        // A delta assertion, not a literal length (Global Constraint 18): exactly two more
        // entries than catalog(), appended last, never restated as an absolute count.
        assert_eq!(
            with_mcp.len(),
            base.len() + 2,
            "catalog_with(mcp: true) must yield exactly two more entries than catalog()"
        );
        assert_eq!(
            &with_mcp[..base.len()],
            base.as_slice(),
            "every catalog() entry's order must be unchanged as a prefix of catalog_with"
        );
        assert_eq!(
            &with_mcp[base.len()..],
            &["mcp_search", "mcp_call"],
            "mcp_search then mcp_call must be appended last, in that order, never interleaved"
        );
    }

    /// mcp-plan.md Task 9: "the two schemas pass every existing crate-wide invariant test with
    /// no new exemption." `schemas_are_closed_objects` (test 1, above) only ever iterates
    /// `catalog()`, which this task's own ruling keeps untouched — so proving the claim for
    /// `mcp_search`/`mcp_call` means re-running that exact check here, over `catalog_with`'s two
    /// new entries specifically, rather than editing the original test to reach past
    /// `catalog()`'s own boundary.
    #[test]
    fn mcp_proxy_schemas_pass_the_same_crate_wide_invariants_as_the_built_ins() {
        let with_mcp = catalog_with(CatalogFeatures {
            mcp: true,
            websearch: false,
        });
        let proxies = &with_mcp[with_mcp.len() - 2..];

        for tool in proxies {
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

    /// The path-containment analogue of test 6 (`no_tool_touches_a_path_it_was_not_given`,
    /// above), which iterates `catalog()` alone and so never sees `mcp_search`/`mcp_call`. Answer
    /// to mcp-plan.md Task 9's own question: **no todo-style exclusion was needed.** `todo` is
    /// excluded from test 6's hand-enumerated cases because its `execute` never reads `ctx` at
    /// all, leaving that test with no path argument to construct a case around — an exclusion
    /// from the test's *cases list*. `mcp_search`/`mcp_call` are different: both read `ctx.mcp`
    /// on every call, so a case *can* be constructed for them; it is simply that `ctx.fs` and
    /// `ctx.exec` are never touched, which this test proves directly by asserting
    /// `RecordingFs::recorded_calls()` stays empty — the invariant holds because there is
    /// nothing recorded to check, not because the tool was carved out of the test.
    #[test]
    fn mcp_proxy_tools_touch_neither_the_filesystem_nor_a_child_process() {
        let fs = RecordingFs::new();
        let recording = RecordingMcp::new(
            Roster { servers: vec![] },
            CallOutcome::Failed(hephaestus_events::McpStatus::NotConfigured),
        );
        let context = ctx_with_mcp(&fs, &recording);

        let _ = McpSearch.execute(&context, serde_json::json!({"query": ""}));
        let _ = McpCall.execute(
            &context,
            serde_json::json!({"server": "s", "tool": "t", "args": {}}),
        );

        assert!(
            fs.recorded_calls().is_empty(),
            "mcp_search/mcp_call must never reach FsOperations: {:?}",
            fs.recorded_calls()
        );
    }

    /// An `ExecOperations` that fails the test the moment a tool spawns anything. `NoExec`
    /// would answer a spawn with an `Err` the tool could swallow; a panic cannot be swallowed.
    struct PanicExec;

    impl crate::ops::ExecOperations for PanicExec {
        fn run(
            &self,
            _req: crate::ops::ExecRequest<'_>,
        ) -> std::io::Result<crate::ops::ExecOutcome> {
            panic!("webfetch must never spawn a child process");
        }
    }

    /// The `webfetch` analogue of the MCP test above, and the proof behind
    /// `no_tool_touches_a_path_it_was_not_given`'s `webfetch` exclusion (webfetch-plan.md
    /// Task 13): `webfetch` has no path argument, so that test has no case to build for it —
    /// an exclusion from its *cases list*, like `todo`'s. The invariant holds all the same:
    /// `RecordingFs` records nothing and `PanicExec` is never run, for one outcome of every
    /// shape the web seam can answer with, the tool reached through the catalog's own entry.
    /// (`tools/webfetch.rs` proves the same over every outcome variant; this is the
    /// catalog-level statement of it, which also fails if `webfetch` is not in `catalog()`.)
    #[test]
    fn webfetch_touches_neither_the_filesystem_nor_a_child_process() {
        let tools = catalog();
        let webfetch = find(&tools, "webfetch").expect("webfetch must be in catalog()");

        let t = || "x".to_string();
        let outcomes = [
            WebOutcome::Page(smoke_page()),
            WebOutcome::Status(WebStatus {
                url: t(),
                host: t(),
                status: 404,
                reason: t(),
                text: t(),
                truncated: false,
            }),
            WebOutcome::Redirected {
                from: t(),
                to: t(),
                status: 301,
            },
            WebOutcome::Refused(WebRefusal::NotConfigured),
            WebOutcome::Failed(WebFailure::Timeout {
                after_ms: 1,
                via: None,
            }),
        ];

        for outcome in outcomes {
            let fs = RecordingFs::new();
            let web = RecordingWeb::new(outcome.clone());
            let context = ToolContext {
                cwd: Path::new("/"),
                fs: &fs,
                exec: &PanicExec,
                exec_timeout: std::time::Duration::from_secs(1),
                mcp: &crate::mcp::NoMcpServers,
                web: &web,
                user: &crate::user::NoUser,
            };

            let _ = webfetch.execute(
                &context,
                serde_json::json!({ "url": "https://example.com/" }),
            );

            assert!(
                fs.recorded_calls().is_empty(),
                "webfetch must never reach FsOperations ({outcome:?}): {:?}",
                fs.recorded_calls()
            );
            assert_eq!(
                web.fetch_calls().len(),
                1,
                "exactly one fetch per call, and nothing else reached ({outcome:?})"
            );
        }
    }

    /// The `ask_user` analogue of `webfetch_touches_neither_the_filesystem_nor_a_child_process`,
    /// and the proof behind `no_tool_touches_a_path_it_was_not_given`'s `ask_user` exclusion:
    /// `ask_user` has no path argument, so that test has no case to build for it. The invariant
    /// holds all the same: `RecordingFs` records nothing and `PanicExec` is never run, for every
    /// outcome the user seam can answer with, the tool reached through the catalog's own entry —
    /// and exactly one question list reaches the seam per call.
    #[test]
    fn ask_user_touches_neither_the_filesystem_nor_a_child_process() {
        use crate::testutil::RecordingUser;
        use crate::user::{Answer, AskOutcome};

        let tools = catalog();
        let ask_user = find(&tools, "ask_user").expect("ask_user must be in catalog()");

        let outcomes = [
            AskOutcome::Answered(vec![Answer {
                selected: vec!["a".to_string()],
                text: None,
            }]),
            AskOutcome::Declined,
            AskOutcome::NobodyToAsk,
            AskOutcome::TimedOut,
            AskOutcome::Cancelled,
        ];
        for outcome in outcomes {
            let fs = RecordingFs::new();
            let user = RecordingUser::new(outcome.clone());
            let context = ToolContext {
                cwd: Path::new("/"),
                fs: &fs,
                exec: &PanicExec,
                exec_timeout: std::time::Duration::from_secs(1),
                mcp: &crate::mcp::NoMcpServers,
                web: &crate::web::NoWeb,
                user: &user,
            };

            let result = ask_user.execute(
                &context,
                serde_json::json!({ "questions": [{
                    "question": "Which?",
                    "options": [{ "label": "a" }, { "label": "b" }]
                }] }),
            );

            assert!(result.is_ok(), "every outcome is Ok ({outcome:?})");
            assert!(
                fs.recorded_calls().is_empty(),
                "ask_user must never reach FsOperations ({outcome:?}): {:?}",
                fs.recorded_calls()
            );
            assert_eq!(
                user.calls().len(),
                1,
                "exactly one ask per call ({outcome:?})"
            );
        }
    }

    // ---- catalog_with(websearch): the config-gated tool, appended before the MCP pair ----

    /// Every feature on: the value the all-features golden and the partition tests mean by
    /// "everything".
    const ALL_FEATURES: CatalogFeatures = CatalogFeatures {
        mcp: true,
        websearch: true,
    };

    fn names_of(tools: &[Box<dyn Tool>]) -> Vec<&'static str> {
        tools.iter().map(|tool| tool.name()).collect()
    }

    #[test]
    fn catalog_features_default_has_every_feature_off() {
        assert_eq!(
            CatalogFeatures::default(),
            CatalogFeatures {
                mcp: false,
                websearch: false
            }
        );
    }

    /// `catalog()` never contains `websearch`: with no key the model is not offered the tool at
    /// all, and `catalog()` is the no-feature answer.
    #[test]
    fn catalog_itself_never_contains_websearch() {
        assert!(
            !names_of(&catalog()).contains(&"websearch"),
            "websearch is config-gated: only catalog_with(websearch: true) may advertise it"
        );
    }

    #[test]
    fn catalog_with_websearch_appends_websearch_right_after_the_built_ins() {
        let base = names_of(&catalog());
        let with_search = names_of(&catalog_with(CatalogFeatures {
            mcp: false,
            websearch: true,
        }));

        // A delta assertion, not a literal length (Global Constraint 18): one more entry than
        // catalog(), appended last, never restated as an absolute count.
        assert_eq!(with_search.len(), base.len() + 1);
        assert_eq!(
            &with_search[..base.len()],
            base.as_slice(),
            "every catalog() entry's order must be unchanged as a prefix of catalog_with"
        );
        assert_eq!(&with_search[base.len()..], &["websearch"]);
    }

    /// With both features on, `websearch` sits between the last built-in and the MCP pair — the
    /// order the spec fixes, and the reason `crates/server`'s MCP tail (everything past
    /// `catalog().len()`) is `websearch` then the pair when both are on.
    #[test]
    fn catalog_with_every_feature_puts_websearch_before_the_mcp_pair() {
        let base = names_of(&catalog());
        let all = names_of(&catalog_with(ALL_FEATURES));
        assert_eq!(all.len(), base.len() + 3);
        assert_eq!(&all[..base.len()], base.as_slice());
        assert_eq!(
            &all[base.len()..],
            &["websearch", "mcp_search", "mcp_call"],
            "websearch must come right after the built-ins and before mcp_search/mcp_call"
        );
    }

    /// Turning `websearch` on never disturbs what turning `mcp` on already produces: the MCP pair
    /// is the same two entries, in the same order, at the tail.
    #[test]
    fn the_websearch_flag_leaves_the_mcp_tail_as_it_was() {
        let mcp_only = names_of(&catalog_with(CatalogFeatures {
            mcp: true,
            websearch: false,
        }));
        let all = names_of(&catalog_with(ALL_FEATURES));
        assert_eq!(&mcp_only[mcp_only.len() - 2..], &all[all.len() - 2..]);
    }

    /// The crate-wide invariants tests 1, 2 and 4 run over `catalog()`, which `websearch` is
    /// never in, re-run over it here — as `mcp_proxy_schemas_pass_the_same_crate_wide_invariants`
    /// does for the proxy pair — with no new exemption: a closed object, `required` inside
    /// `properties`, a description on every property, an optional property that names its
    /// default, and a schema that serializes identically across calls.
    #[test]
    fn websearch_schema_passes_the_same_crate_wide_invariants_as_the_built_ins() {
        let tools = catalog_with(ALL_FEATURES);
        let websearch = find(&tools, "websearch").expect("websearch must be in catalog_with(all)");
        let schema = websearch.input_schema();

        assert_eq!(schema["type"], serde_json::json!("object"));
        assert_eq!(schema["additionalProperties"], serde_json::json!(false));
        let properties = schema["properties"].as_object().expect("properties");
        let required: BTreeSet<&str> = schema["required"]
            .as_array()
            .expect("required")
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        for name in &required {
            assert!(properties.contains_key(*name), "required {name:?}");
        }
        for (name, property) in properties {
            let description = property["description"].as_str().unwrap_or("");
            assert!(!description.is_empty(), "{name:?} has no description");
            if !required.contains(name.as_str()) {
                assert!(
                    description.to_ascii_lowercase().contains("default"),
                    "optional {name:?} must name its default: {description:?}"
                );
            }
        }
        assert_eq!(
            serde_json::to_string(&websearch.input_schema()).unwrap(),
            serde_json::to_string(&websearch.input_schema()).unwrap()
        );
        assert!(
            names_of(&tools)
                .iter()
                .filter(|n| **n == "websearch")
                .count()
                == 1,
            "tool names stay unique with every feature on"
        );
    }

    /// Test 5 (`renderers_never_panic`) over `websearch`: malformed args and every result shape
    /// still render one non-empty line.
    #[test]
    fn websearch_renderers_never_panic() {
        let tools = catalog_with(ALL_FEATURES);
        let websearch = find(&tools, "websearch").expect("websearch must be in catalog_with(all)");
        for args in [
            serde_json::Value::Null,
            serde_json::json!([]),
            serde_json::json!({}),
            serde_json::json!({"query": 42}),
            serde_json::json!({"unknown": "x"}),
            serde_json::json!({"query": "rust", "max_results": {"a": {"b": "c"}}}),
        ] {
            assert!(!websearch.render_call(&args).is_empty(), "{args:?}");
            for view in [
                ResultView::Ok { body: "x" },
                ResultView::Ok { body: "" },
                ResultView::Failed {
                    class: ErrorClass::ToolFailure,
                    message: "m",
                },
                ResultView::Synthetic {
                    reason: SyntheticReason::Denied,
                    message: "m",
                },
                ResultView::Evicted {
                    body: "x",
                    path: "p",
                    tokens: 1,
                },
            ] {
                assert!(!websearch.render_result(&args, view).is_empty(), "{args:?}");
            }
        }
    }

    /// The `websearch` analogue of `webfetch_touches_neither_the_filesystem_nor_a_child_process`,
    /// and the proof behind `no_tool_touches_a_path_it_was_not_given`'s silence about it (that
    /// test iterates `catalog()`, which `websearch` is never in): `RecordingFs` records nothing
    /// and `PanicExec` is never run, for one outcome of every shape the search seam can answer
    /// with, the tool reached through `catalog_with`'s own entry — and exactly one search, no
    /// fetch, per call.
    #[test]
    fn websearch_touches_neither_the_filesystem_nor_a_child_process() {
        use crate::web::{SearchHit, SearchOutcome};

        let tools = catalog_with(ALL_FEATURES);
        let websearch = find(&tools, "websearch").expect("websearch must be in catalog_with(all)");

        let outcomes = [
            SearchOutcome::Results {
                provider: "Tavily".to_string(),
                hits: vec![SearchHit {
                    title: "t".to_string(),
                    url: "https://example.com/".to_string(),
                    snippet: "s".to_string(),
                    published: None,
                }],
            },
            SearchOutcome::Status {
                provider: "Tavily".to_string(),
                status: 401,
                detail: "x".to_string(),
            },
            SearchOutcome::Refused(WebRefusal::NotConfigured),
            SearchOutcome::Failed(WebFailure::Timeout {
                after_ms: 1,
                via: None,
            }),
            SearchOutcome::NotConfigured,
        ];

        for outcome in outcomes {
            let fs = RecordingFs::new();
            let web =
                RecordingWeb::new(WebOutcome::Page(smoke_page())).with_search(outcome.clone());
            let context = ToolContext {
                cwd: Path::new("/"),
                fs: &fs,
                exec: &PanicExec,
                exec_timeout: std::time::Duration::from_secs(1),
                mcp: &crate::mcp::NoMcpServers,
                web: &web,
                user: &crate::user::NoUser,
            };

            let _ = websearch.execute(&context, serde_json::json!({ "query": "rust" }));

            assert!(
                fs.recorded_calls().is_empty(),
                "websearch must never reach FsOperations ({outcome:?}): {:?}",
                fs.recorded_calls()
            );
            assert_eq!(
                web.search_calls(),
                vec![("rust".to_string(), 5)],
                "exactly one search per call ({outcome:?})"
            );
            assert!(
                web.fetch_calls().is_empty(),
                "websearch must never fetch ({outcome:?})"
            );
        }
    }
}
