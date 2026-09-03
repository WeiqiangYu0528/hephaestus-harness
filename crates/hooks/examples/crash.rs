//! `crash` — exit 1: a non-blocking failure at an observer, and an `Ask` at the gate
//! (hooks.md §5.3's exit-code table — "anything else" is neither the exit-0 nor the exit-2
//! case).

fn main() {
    std::process::exit(1);
}
