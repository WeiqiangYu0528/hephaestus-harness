//! Core tool catalog: read, write, edit, bash, grep, glob (docs/design.md 3.3).
//!
//! Tools own their prompt snippets and renderers. Oversized output is evicted
//! to a file and shadowed from the model surface (3.4).
//!
//! This crate holds no policy: containment, approval, sandboxing, and eviction thresholds
//! are `core`'s (docs/design.md 2.5, 3.4; docs/design/tools-crate.md §1, §6). Every tool is a
//! stateless function of `(args, ToolContext, world)`, reached only through the
//! `FsOperations` / `ExecOperations` seam (`ops`) — no `std::fs`, `std::process::Command`, or
//! `std::env::current_dir` appears outside `ops::local` (and `testutil`, which builds test
//! fixtures directly).
//!
//! v1 targets Unix only: mode preservation in `ops::local` and the eventual `/bin/bash`
//! executor both assume a Unix host (Global Constraint 15); there is no `cfg(windows)`
//! fallback.
//!
//! Internal dependencies: `hephaestus-events` only.
//!
//! ## The three seams `core` implements against
//!
//! Everything else in this crate's public surface — the tools, [`catalog()`], [`find()`] —
//! exists to make these three seams reachable. A reviewer of `core`'s tool-dispatch code
//! should be able to point at each of the three below and name which one it is exercising.
//!
//! 1. **[`outcome()`] is the one mapping from a tool's `Result<ToolOutput, ToolFailure>` into
//!    `events`' [`hephaestus_events::ToolOutcome`] vocabulary.** `core` calls it exactly once
//!    per tool call, immediately after `execute()` returns — reading `eviction_hint` off the
//!    `Result` first, since `outcome()` keeps only `body` — and appends the result as step 2 of
//!    the eviction sequence below; it must not re-derive this mapping by hand.
//! 2. **The seven-step eviction sequence (tools-crate.md §7) is `core`'s to run, using
//!    [`Eviction`], [`PreviewBudget`], and [`Tool::evicted_body`]:** append the full outcome
//!    first (`events` §3.1), measure the body against `core`'s threshold, and only past it
//!    write the full body out, count its tokens, build the preview via `evicted_body`, and
//!    append a `Shadow { op: Supersede, .. }` over the original node. This crate supplies the
//!    three eviction facts and the per-tool preview; the threshold, the eviction directory, the
//!    token count, and the `Supersede` append are `core`'s.
//! 3. **[`resolve()`] is the basis of any containment check, never a check by itself.** It
//!    resolves an argument against `cwd` and normalizes `.`/`..` lexically — no filesystem
//!    access, no symlink following, no verdict. `core` is the one crate that compares the
//!    result against its sandbox roots (tools-crate.md §6); every path a tool opens is
//!    `resolve(ctx.cwd, <path argument>)` or, for `grep`/`glob`, a path reached by recursing
//!    beneath it — the property this crate's `no_tool_touches_a_path_it_was_not_given` test
//!    pins for all six at once.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod catalog;
pub mod mcp;
pub mod ops;
pub mod path;
pub mod preview;
pub mod roots;
mod schema;
pub mod special_tokens;
pub mod tool;
mod tools;
pub mod user;
mod walk;
pub mod web;

#[cfg(test)]
mod testutil;

pub use catalog::{CatalogFeatures, catalog, catalog_with, find, prompt_section, snapshots};
pub use mcp::{CallOutcome, McpOperations, NoMcpServers, Roster, ServerEntry, ToolEntry};
pub use ops::local::{LocalExecOperations, LocalFsOperations};
pub use ops::{ExecOperations, FsOperations};
pub use path::{display_path, resolve};
pub use preview::{Eviction, PreviewBudget};
pub use tool::{ResultView, Tool, ToolContext, ToolFailure, ToolOutput, outcome, view};
// The user seam (the T3a brief, 2026-10-06): the trait, its shipped default and the plain data
// types `server`'s implementation answers with and the `ask_user` tool words. `core` re-exports all
// of them, the `WebOperations` precedent, and the tool's name beside them.
pub use tools::ask_user::ASK_USER_TOOL_NAME;
pub use user::{Answer, AskOutcome, NoUser, Question, QuestionOption, UserOperations};
// `mod tools;` above is private — these are the only two symbols from it reachable past this
// crate's boundary. `core::config` pins its own duplicated copies of these against them
// (memory-plan Task 3, memory.md §4.5; `core -> tools` is the one direction the crate-graph
// boundary map allows for this comparison).
pub use tools::memory::{MAX_MEMORY_BYTES, MAX_MEMORY_ENTRIES};
// The web seam (webfetch.md §7.5, webfetch-plan.md Task 8): the trait, its shipped default and
// the outcome types `server`'s adapter returns and the `webfetch` and `websearch` tools word.
// `core` re-exports all of them, the `McpOperations` precedent.
pub use web::{
    NoWeb, SearchHit, SearchOutcome, WebFailure, WebOperations, WebOutcome, WebPage, WebRefusal,
    WebStatus,
};
// Neutralization (webfetch.md §3.4 and §3.7, webfetch-plan.md Task 8b): the two functions and the
// four constants behind them, public so the follow-up that covers every other tool's output calls
// the same code. A caller runs `strip_tag_characters` BEFORE `neutralize_special_tokens`.
pub use special_tokens::{
    SPECIAL_TOKEN_LITERALS, SPECIAL_TOKEN_REPLACEMENT, TAG_CHARACTERS, TEMPLATE_FRAMING_TAGS,
    neutralize_special_tokens, strip_tag_characters,
};
// The `webfetch` tool's six limits (webfetch.md §3.5, webfetch-plan.md Task 9). `mod tools;` above
// is private, so these are the only symbols from `tools::webfetch` that cross this crate's
// boundary until Task 13 appends the tool to `catalog()`. `core::config` pins
// `WEBFETCH_MAX_OUTPUT_BYTES` under its eviction threshold against them (webfetch.md §3.5), the
// same route `MAX_MEMORY_BYTES` takes above.
pub use tools::webfetch::{
    WEBFETCH_FIELD_BYTES, WEBFETCH_MAX_OUTPUT_BYTES, WEBFETCH_MAX_TEXT_BYTES,
    WEBFETCH_MIN_TEXT_BYTES, WEBFETCH_STATUS_EXCERPT_BYTES, WEBFETCH_URL_BYTES,
};
