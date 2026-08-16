//! The six tool implementations (spec §8). Task 1 ships `read`; Task 2 adds `write` and
//! `edit`; Task 3 adds `glob`. `bash` and `grep` land in later tasks.

pub mod edit;
pub mod glob;
pub mod read;
pub mod write;

pub use edit::Edit;
pub use glob::Glob;
pub use read::Read;
pub use write::Write;
