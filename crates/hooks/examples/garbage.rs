//! `garbage` — exit 0 with invalid JSON on stdout (hooks.md §6.3's fourth honesty state:
//! `HookOutcome::Exited { code: 0 }` paired with `HookDecision::Unparseable`, never treated as
//! "no output").

fn main() {
    println!("not json");
    std::process::exit(0);
}
