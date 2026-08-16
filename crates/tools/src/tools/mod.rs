//! The six tool implementations (spec §8). Task 1 ships `read`; Task 2 adds `write` and
//! `edit`. `bash`, `grep`, and `glob` land in later tasks.

pub mod edit;
pub mod read;
pub mod write;

pub use edit::Edit;
pub use read::Read;
pub use write::Write;
