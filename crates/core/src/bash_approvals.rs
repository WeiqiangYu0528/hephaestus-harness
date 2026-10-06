//! The bash approvals seam (the "Allow always" for bash brief, T2a, user ruling 2026-10-06,
//! "Prefix, this project"): what the pin store says about a command prefix a human approved for a
//! project. `core` defines [`BashApprovals`] so `policy.rs`'s `AllowlistPolicy` can pass a command
//! the human already approved; `server` implements it over the on-disk store
//! (`crates/server/src/mcp_pins.rs`). `AllowlistPolicy` is the ONLY thing that reads it — the
//! split `web_approvals.rs` and `mcp_approvals.rs` draw, drawn a third time. The write half is
//! `server::mcp_pins::PinningPolicy::remember`, for the reason `Policy::remember` records.
//!
//! The prefix is whatever `bash::approval_prefix` derives for one parsed command (`git push`,
//! `npm run dev`, `python3`); the store compares it for **equality** with what it holds, never
//! with starts-with, so a remembered `git push` says nothing about `git pull`.

use std::path::Path;

/// The bash pin store seam. `core` never implements this for real: the analog of "no approvals
/// wired" is `AllowlistPolicy` holding `None` (policy.rs), which remembers nothing — every command
/// outside the allowlist asks, and says so on the card.
pub trait BashApprovals: Send + Sync {
    /// Whether `prefix` — the words `bash::approval_prefix` derived for one command — is
    /// remembered for the project rooted at `project`. `project` is the `cwd` the policy was asked
    /// about, as given; the same words remembered for another directory answer `false`. Called by
    /// `AllowlistPolicy::decide` once per command it would otherwise ask about, never for a command
    /// `approval_prefix` refused, and by `bash_prefixes_to_remember` with the same arguments.
    fn remembered(&self, project: &Path, prefix: &[String]) -> bool;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The trait is object-safe and usable behind the `Arc<dyn ..>` `AllowlistPolicy` holds.
    #[test]
    fn an_implementor_answers_per_project_and_per_prefix() {
        struct One;
        impl BashApprovals for One {
            fn remembered(&self, project: &Path, prefix: &[String]) -> bool {
                project == Path::new("/p") && prefix == ["git".to_string(), "push".to_string()]
            }
        }
        let store: std::sync::Arc<dyn BashApprovals> = std::sync::Arc::new(One);
        let push = ["git".to_string(), "push".to_string()];
        assert!(store.remembered(Path::new("/p"), &push));
        assert!(!store.remembered(Path::new("/q"), &push));
        assert!(!store.remembered(Path::new("/p"), &push[..1]));
    }
}
