//! The six tool implementations (spec §8). Task 1 ships `read`; `write`, `edit`, `bash`,
//! `grep`, and `glob` land in later tasks.

pub mod read;

pub use read::Read;
