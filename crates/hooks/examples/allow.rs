//! `allow` — hooks.md §11's baseline honesty state: exit 0 with no output at all.
//!
//! `runner.rs` (hooks-plan.md Task 4) folds a silent exit 0 to `HookDecision::NoOpinion`; this
//! fixture exists to prove that a hook with nothing to say changes nothing.

fn main() {
    std::process::exit(0);
}
