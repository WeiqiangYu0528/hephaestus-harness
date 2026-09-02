//! The six tool implementations (spec §8). Task 1 ships `read`; Task 2 adds `write` and
//! `edit`; Task 3 adds `glob`; Task 4 adds `grep`; Task 5 adds `bash`.
//!
//! `todo` (docs/design/todo.md, todo-plan.md Task 2) lands here too, struct and `Tool` impl
//! complete, but is deliberately **not yet** in [`crate::catalog::catalog`] — todo-plan.md
//! Task 3 appends it there, the one file this task does not touch, so the catalog snapshot
//! test does not move until that task runs.

pub mod bash;
pub mod edit;
pub mod glob;
pub mod grep;
pub mod read;
pub mod todo;
pub mod write;

pub use bash::Bash;
pub use edit::Edit;
pub use glob::Glob;
pub use grep::Grep;
pub use read::Read;
// `#[allow(unused_imports)]`: nothing constructs `Todo` yet — todo-plan.md Task 3 is the one
// that adds it to `catalog()`, the call site this re-export exists for.
#[allow(unused_imports)]
pub use todo::Todo;
pub use write::Write;
