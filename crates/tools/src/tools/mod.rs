//! The six tool implementations (spec §8). Task 1 ships `read`; Task 2 adds `write` and
//! `edit`; Task 3 adds `glob`; Task 4 adds `grep`; Task 5 adds `bash`.
//!
//! `todo` (docs/design/todo.md, todo-plan.md Task 2) lands here too, struct and `Tool` impl
//! complete, but is deliberately **not yet** in [`crate::catalog::catalog`] — todo-plan.md
//! Task 3 appends it there, the one file this task does not touch, so the catalog snapshot
//! test does not move until that task runs.
//!
//! `memory` (docs/design/memory.md §4, memory-plan.md Task 6) lands the same way: struct and
//! `Tool` impl complete, but deliberately **not yet** in [`crate::catalog::catalog`] —
//! memory-plan.md Task 7 is the one that appends it there, the one file this task does not
//! touch, so the catalog snapshot test does not move until that task runs.
//!
//! `mcp_search` and `mcp_call` (docs/design/mcp.md §2.5, mcp-plan.md Task 9) land differently
//! again: they are never appended to [`crate::catalog::catalog`] at all — `catalog()` is
//! untouched by this task, permanently, not just until a later task runs. They reach a
//! `Preamble` only through [`crate::catalog::catalog_with`], which appends them after the last
//! built-in when `CatalogFeatures.mcp` is set (mcp.md §2.5's revised note).
//!
//! `webfetch` (docs/design/webfetch.md §3, webfetch-plan.md Task 9) lands like `todo` and
//! `memory` did: struct and `Tool` impl complete, but deliberately **not yet** in
//! [`crate::catalog::catalog`] — webfetch-plan.md Task 13 is the one that appends it there
//! (Global Constraint 10: `AllowlistPolicy` allows every tool it does not name, so the tool may
//! not be advertised before the policy, the guard, the neutralization and the production wiring
//! all exist), so the catalog snapshot test does not move until that task runs.

pub mod bash;
pub mod edit;
pub mod glob;
pub mod grep;
pub mod mcp_call;
pub mod mcp_search;
pub mod memory;
pub mod read;
pub mod todo;
pub mod webfetch;
pub mod write;

pub use bash::Bash;
pub use edit::Edit;
pub use glob::Glob;
pub use grep::Grep;
pub use mcp_call::McpCall;
pub use mcp_search::McpSearch;
// `#[allow(unused_imports)]`: nothing constructs `Memory` yet — memory-plan.md Task 7 is the
// one that adds it to `catalog()`, the call site this re-export exists for.
#[allow(unused_imports)]
pub use memory::Memory;
pub use read::Read;
// `#[allow(unused_imports)]`: nothing constructs `Todo` yet — todo-plan.md Task 3 is the one
// that adds it to `catalog()`, the call site this re-export exists for.
#[allow(unused_imports)]
pub use todo::Todo;
// `#[allow(unused_imports)]`: nothing constructs `Webfetch` yet — webfetch-plan.md Task 13 is the
// one that adds it to `catalog()`, the call site this re-export exists for.
#[allow(unused_imports)]
pub use webfetch::Webfetch;
pub use write::Write;
