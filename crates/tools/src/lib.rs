//! Core tool catalog: read, write, edit, bash, grep, glob (docs/design.md 3.3).
//!
//! Tools own their prompt snippets and renderers. Oversized output is evicted
//! to a file and shadowed from the model surface (3.4).
//!
//! Internal dependencies: events.
