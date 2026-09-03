//! `slow` — sleeps past any deadline (hooks.md §11). Exists to prove kill-and-reap: the runner
//! (hooks-plan.md Task 4) must observe this child gone from the process table after its own
//! call returns, not merely believe it because a timeout elapsed.

fn main() {
    std::thread::sleep(std::time::Duration::from_secs(60));
    std::process::exit(0);
}
