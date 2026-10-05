//! What the daemon last learned about each configured server's tools, and the background warm-up
//! that learns it (docs/design/mcp.md §15.1).
//!
//! # Why this exists
//!
//! The model finds a configured server's tools only through `mcp_search`, and `mcp_search`'s fixed
//! description says nothing about which servers exist. A model that was never told a web-search
//! server is configured has no reason to call it (measured 2026-10-05: it guessed URLs with
//! `webfetch` five times instead). The `<available_mcp_tools>` block `McpLive::catalog` renders
//! fixes that, and it can only name tools the daemon already knows — which is this cache.
//!
//! # Where an entry comes from
//!
//! * **The warm-up** ([`spawn_warm_up`]): a background thread that asks the daemon's own pool for
//!   one server's roster, so the process it starts stays up and is the very one `mcp_call` uses
//!   later. It runs after a load and after every reload, and at `session/create` for a server that
//!   has no list yet or whose last attempt failed — for **trusted servers only** (the user scope,
//!   or a server whose definition a pin approves; an untrusted server is never started here, which
//!   is today's rule that nothing runs before an approval, unchanged). It never runs on the dispatch
//!   thread, and a failure is recorded as a one-line reason and not retried until the next
//!   `session/create` or reload — there is no timer and no loop here.
//! * **A turn's own `mcp_search`**: every roster a turn fetched is recorded after the turn
//!   (`McpLive::observed`), so the cache follows what the model actually saw.
//!
//! # What keeps an entry honest
//!
//! Each slot is keyed by server name and remembers the **definition** it was learned under
//! (`hephaestus_mcp::fingerprint::server_bytes`: transport, command, arguments, the names of the
//! variables and headers, never a value). A reload keeps a slot whose definition is unchanged and
//! drops one whose definition changed or whose server is gone ([`RosterCache::retain`]). A warm-up
//! carries the ticket it was started under, and a reload cancels every ticket, so a thread still
//! running against the old pool cannot write its answer over the new configuration's.

use std::collections::BTreeMap;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, MutexGuard};

use hephaestus_core::{McpOperations, ServerEntry, ToolEntry};
use hephaestus_events::{McpStage, McpStatus};

/// What the daemon last learned about one server's tools.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Learned {
    /// `tools/list` answered: the tools, as the server sent them (the catalog sorts).
    Tools(Vec<ToolEntry>),
    /// It did not: a one-line reason, as `mcp_search`'s footer would give it.
    Failed(String),
}

/// Which servers a warm-up takes on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Claim {
    /// Every trusted server: after a load or a reload, when the pool is new and no process of it is
    /// running yet, so each server is started again whatever was learned from the last pool.
    Every,
    /// Only a server with no list yet or a failed one: at `session/create`, which is where a
    /// failure is retried — and so never starts a server that already answered.
    Missing,
}

/// One server's slot.
struct Slot {
    /// The definition this slot describes; a slot is dropped or replaced when it changes.
    definition: Vec<u8>,
    /// What was last learned, if anything was.
    learned: Option<Learned>,
    /// The ticket of the warm-up thread now running for this server, if one is: a second warm-up
    /// does not start for it, and only the thread holding this ticket may write its answer.
    warming: Option<u64>,
}

/// [`RosterCache`]'s data, behind its one lock.
#[derive(Default)]
struct CacheState {
    slots: BTreeMap<String, Slot>,
    /// The last ticket handed out; tickets only grow, so a stale one never matches again.
    last_ticket: u64,
}

/// The per-server roster cache (this module's top doc). One per daemon, inside `McpLive`, shared by
/// `Arc` with every warm-up thread. Pure data behind a mutex: it contacts nothing, so every method
/// is safe to call from the dispatch thread.
#[derive(Default)]
pub(crate) struct RosterCache {
    state: Mutex<CacheState>,
}

impl RosterCache {
    /// An empty cache.
    pub(crate) fn new() -> Self {
        RosterCache::default()
    }

    fn lock(&self) -> MutexGuard<'_, CacheState> {
        self.state.lock().expect("mcp roster cache poisoned")
    }

    /// A reload happened and `current` is every server the new configuration resolves, with its
    /// definition: keeps the slot of a server whose definition is unchanged, drops the rest, and
    /// cancels every warm-up in flight — each ran against the pool this reload replaced, and the
    /// next [`claim`](Self::claim) starts the new pool's own.
    pub(crate) fn retain<'a>(&self, current: impl IntoIterator<Item = (&'a str, &'a [u8])>) {
        let current: BTreeMap<&str, &[u8]> = current.into_iter().collect();
        let mut state = self.lock();
        state.slots.retain(|name, slot| {
            current
                .get(name.as_str())
                .is_some_and(|definition| *definition == slot.definition.as_slice())
        });
        for slot in state.slots.values_mut() {
            slot.warming = None;
        }
    }

    /// Takes on the servers in `wanted` (each a name and its current definition) that `claim` says
    /// are due and that no thread is already warming, marks each as warming under a fresh ticket
    /// and returns `(name, ticket)` for the caller to hand to [`spawn_warm_up`]. A slot whose
    /// remembered definition differs from the one given is replaced: what was learned is about a
    /// server that no longer exists.
    pub(crate) fn claim(&self, wanted: &[(String, Vec<u8>)], claim: Claim) -> Vec<(String, u64)> {
        let mut guard = self.lock();
        let state = &mut *guard;
        let mut claimed = Vec::new();
        for (name, definition) in wanted {
            let fresh = || Slot {
                definition: definition.clone(),
                learned: None,
                warming: None,
            };
            let slot = state.slots.entry(name.clone()).or_insert_with(fresh);
            if slot.definition != *definition {
                *slot = fresh();
            }
            let due = slot.warming.is_none()
                && match claim {
                    Claim::Every => true,
                    Claim::Missing => !matches!(slot.learned, Some(Learned::Tools(_))),
                };
            if due {
                state.last_ticket += 1;
                slot.warming = Some(state.last_ticket);
                claimed.push((name.clone(), state.last_ticket));
            }
        }
        claimed
    }

    /// A warm-up finished: records `learned` for `server` if `ticket` is still the one its slot is
    /// warming under, and drops it silently if a reload cancelled it meanwhile.
    pub(crate) fn finish(&self, server: &str, ticket: u64, learned: Learned) {
        let mut state = self.lock();
        if let Some(slot) = state.slots.get_mut(server)
            && slot.warming == Some(ticket)
        {
            slot.learned = Some(learned);
            slot.warming = None;
        }
    }

    /// A turn's own roster for `server`, which that turn's pool answered under `definition` (the
    /// caller has checked that pool is the one in force): recorded as what is now known. A running
    /// warm-up is left to finish and write its fresher answer over this one.
    pub(crate) fn record(&self, server: &str, definition: &[u8], learned: Learned) {
        let mut state = self.lock();
        let slot = state
            .slots
            .entry(server.to_string())
            .or_insert_with(|| Slot {
                definition: definition.to_vec(),
                learned: None,
                warming: None,
            });
        if slot.definition != definition {
            *slot = Slot {
                definition: definition.to_vec(),
                learned: None,
                warming: None,
            };
        }
        slot.learned = Some(learned);
    }

    /// What was learned about `server` under exactly `definition`, if anything was.
    pub(crate) fn learned(&self, server: &str, definition: &[u8]) -> Option<Learned> {
        let state = self.lock();
        state
            .slots
            .get(server)
            .filter(|slot| slot.definition == definition)
            .and_then(|slot| slot.learned.clone())
    }

    /// Whether any warm-up is still running — what a test waits on.
    #[cfg(test)]
    pub(crate) fn warming(&self) -> bool {
        self.lock()
            .slots
            .values()
            .any(|slot| slot.warming.is_some())
    }
}

/// What a roster entry means for the cache: the tools of a `Ready` server, or the one-line reason
/// any other status carries. Exhaustive over [`McpStatus`], no `_` arm (mcp-plan.md Global
/// Constraint 17): a new status is a compile error here, not a silently dropped failure.
pub(crate) fn learned_from(entry: &ServerEntry) -> Learned {
    let failed = |text: String| Learned::Failed(text);
    match &entry.status {
        McpStatus::Ready { .. } => Learned::Tools(entry.tools.clone()),
        McpStatus::NotConfigured => failed("it is not configured".to_string()),
        McpStatus::Disabled { reason } => failed(single_line(reason)),
        McpStatus::NotApproved { .. } => failed("it is not approved".to_string()),
        McpStatus::Unreachable { detail } => failed(single_line(detail)),
        McpStatus::HandshakeFailed { detail } => {
            failed(format!("handshake failed: {}", single_line(detail)))
        }
        McpStatus::UnsupportedTransport { detail } => {
            failed(format!("unsupported transport: {}", single_line(detail)))
        }
        McpStatus::ProtocolError { detail } => {
            failed(format!("protocol error: {}", single_line(detail)))
        }
        McpStatus::Timeout { stage } => failed(format!("timed out at {}", stage_label(*stage))),
    }
}

/// The reason a configuration problem gives, as one line — what the catalog says about a server
/// whose config does not resolve (an unset variable, both or neither of `command` and `url`).
pub(crate) fn problem_text(status: &McpStatus) -> String {
    match learned_from(&ServerEntry {
        name: String::new(),
        status: status.clone(),
        tools: Vec::new(),
    }) {
        Learned::Failed(reason) => reason,
        Learned::Tools(_) => "ready".to_string(),
    }
}

/// `McpStage`'s word, snake-case like its wire form — the wording `mcp_search`'s footer uses.
fn stage_label(stage: McpStage) -> &'static str {
    match stage {
        McpStage::Spawn => "spawn",
        McpStage::Initialize => "initialize",
        McpStage::ListTools => "list_tools",
        McpStage::Call => "call",
    }
}

/// `text` on one line: every control character, a newline included, becomes a space, and the ends
/// are trimmed. A reason is recorded this way so it is one line in the daemon's log and in the
/// cache before the catalog's own cleaning ever sees it.
fn single_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

/// One server's roster through `ops`, as the cache keeps it. `Pool::roster(Some(name))` is the
/// call: it connects on first use (spawn and handshake, bounded by the handshake timeout, so this
/// never waits longer than that) and re-lists on a live connection, so the process it leaves
/// running is the one a later `mcp_call` finds.
fn list_tools(ops: &dyn McpOperations, server: &str) -> Learned {
    ops.roster(Some(server))
        .servers
        .into_iter()
        .find(|entry| entry.name == server)
        .map_or_else(
            || Learned::Failed("the server is no longer configured".to_string()),
            |entry| learned_from(&entry),
        )
}

/// Starts the warm-up thread for `claimed` (`(name, ticket)` pairs [`RosterCache::claim`] handed
/// out): one thread, one server after another in name order, each answer recorded under its ticket.
/// A server's panic is a recorded failure, never a dead thread with a claim nobody releases; a
/// thread that cannot be started releases every claim as a failure instead. `ops` is the bundle's
/// own adapter, so the threads' `Arc` keeps that pool alive until they are done with it.
///
/// This is the one place a thread is spawned for MCP, and the only MCP round trip made outside a
/// tool call: docs/design/mcp.md §15.1 records it as an amendment to mcp-plan.md's Global
/// Constraint 9, for trusted servers only. Nothing here sleeps or loops back on itself.
///
/// Returns the thread's handle, which production drops (the thread is detached; nothing waits on
/// it) and a test joins, so that "the warm-up has finished" is a fact it can wait for rather than
/// a sleep it has to guess.
pub(crate) fn spawn_warm_up(
    ops: Arc<dyn McpOperations>,
    cache: Arc<RosterCache>,
    claimed: Vec<(String, u64)>,
) -> Option<std::thread::JoinHandle<()>> {
    let thread_cache = Arc::clone(&cache);
    let thread_claimed = claimed.clone();
    let spawned = std::thread::Builder::new()
        .name("mcp-warm-up".to_string())
        .spawn(move || {
            for (server, ticket) in thread_claimed {
                let learned =
                    std::panic::catch_unwind(AssertUnwindSafe(|| list_tools(&*ops, &server)))
                        .unwrap_or_else(|_| Learned::Failed("the warm-up panicked".to_string()));
                let failure = match &learned {
                    Learned::Failed(reason) => Some(reason.clone()),
                    Learned::Tools(_) => None,
                };
                // Recorded BEFORE it is logged, so a log that goes wrong cannot leave the claim held.
                thread_cache.finish(&server, ticket, learned);
                if let Some(reason) = failure {
                    log_line(format_args!(
                        "hephaestus: mcp: server {server:?} did not list its tools: {reason}"
                    ));
                }
            }
        });
    match spawned {
        Ok(handle) => Some(handle),
        Err(error) => {
            for (server, ticket) in claimed {
                let reason = format!("no thread could be started to ask it: {error}");
                cache.finish(&server, ticket, Learned::Failed(reason.clone()));
                log_line(format_args!(
                    "hephaestus: mcp: server {server:?} was not asked for its tools: {reason}"
                ));
            }
            None
        }
    }
}

/// One line to the daemon's log (stderr) from a thread that must not die of it: `eprintln!` panics
/// when stderr cannot be written to, and a warm-up thread that died with servers still claimed would
/// leave them claimed — reported as starting until the next reload. A write that fails is dropped.
fn log_line(line: std::fmt::Arguments<'_>) {
    use std::io::Write as _;
    let _ = writeln!(std::io::stderr(), "{line}");
}

/// A pool stand-in for this crate's tests (here and in `mcp_live`): canned roster entries, a log of
/// every roster call, and two ways to misbehave on demand — block until released, and panic. No
/// process, no socket, no clock: a warm-up pointed at it is a deterministic function of what the
/// test set.
#[cfg(test)]
pub(crate) mod testing {
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::time::Duration;

    use hephaestus_core::{CallOutcome, McpOperations, Roster, ServerEntry, ToolEntry};
    use hephaestus_events::McpStatus;

    /// A tool named `name` whose description and schema are trivial.
    pub(crate) fn tool(name: &str) -> ToolEntry {
        ToolEntry {
            name: name.to_string(),
            description: format!("the {name} tool"),
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    /// A `Ready` entry for `name` listing `tools`.
    pub(crate) fn ready_entry(name: &str, tools: &[&str]) -> ServerEntry {
        ServerEntry {
            name: name.to_string(),
            status: McpStatus::Ready {
                tools: tools.len() as u32,
                server_name: format!("{name}-server"),
                server_version: "1.0".to_string(),
            },
            tools: tools.iter().map(|t| tool(t)).collect(),
        }
    }

    /// An entry for `name` in a non-`Ready` `status`, with no tools.
    pub(crate) fn failed_entry(name: &str, status: McpStatus) -> ServerEntry {
        ServerEntry {
            name: name.to_string(),
            status,
            tools: Vec::new(),
        }
    }

    /// See the module doc.
    pub(crate) struct FakeOps {
        entries: Mutex<BTreeMap<String, ServerEntry>>,
        calls: Mutex<Vec<Option<String>>>,
        panics_on: Mutex<Option<String>>,
        gate: Mutex<Option<Receiver<()>>>,
    }

    impl FakeOps {
        /// A pool answering `entries`.
        pub(crate) fn new(entries: Vec<ServerEntry>) -> Self {
            FakeOps {
                entries: Mutex::new(entries.into_iter().map(|e| (e.name.clone(), e)).collect()),
                calls: Mutex::new(Vec::new()),
                panics_on: Mutex::new(None),
                gate: Mutex::new(None),
            }
        }

        /// Changes what the pool answers for `entry.name` from now on — a server that came up.
        pub(crate) fn set(&self, entry: ServerEntry) {
            self.entries
                .lock()
                .expect("entries")
                .insert(entry.name.clone(), entry);
        }

        /// Every roster call so far, as its filter.
        pub(crate) fn called(&self) -> Vec<Option<String>> {
            self.calls.lock().expect("calls").clone()
        }

        /// How many roster calls named `server`.
        pub(crate) fn calls_for(&self, server: &str) -> usize {
            self.called()
                .iter()
                .filter(|filter| filter.as_deref() == Some(server))
                .count()
        }

        /// Makes the roster call for `server` panic.
        pub(crate) fn panic_on(&self, server: &str) {
            *self.panics_on.lock().expect("panics_on") = Some(server.to_string());
        }

        /// Makes every roster call block until a `()` is sent (or the sender is dropped), and
        /// returns the sender: a server that takes its time.
        pub(crate) fn gate(&self) -> Sender<()> {
            let (release, wait) = channel();
            *self.gate.lock().expect("gate") = Some(wait);
            release
        }
    }

    impl McpOperations for FakeOps {
        fn roster(&self, filter: Option<&str>) -> Roster {
            self.calls
                .lock()
                .expect("calls")
                .push(filter.map(str::to_string));
            if let Some(gate) = self.gate.lock().expect("gate").as_ref() {
                let _ = gate.recv();
            }
            if filter.is_some() && filter == self.panics_on.lock().expect("panics_on").as_deref() {
                panic!("the pool blew up");
            }
            Roster {
                servers: self
                    .entries
                    .lock()
                    .expect("entries")
                    .values()
                    .filter(|entry| filter.is_none_or(|only| entry.name == only))
                    .cloned()
                    .collect(),
            }
        }

        fn call(
            &self,
            _server: &str,
            _tool: &str,
            _args: serde_json::Value,
            _timeout: Duration,
        ) -> CallOutcome {
            CallOutcome::Failed(McpStatus::NotConfigured)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{FakeOps, failed_entry, ready_entry, tool};
    use super::*;

    // ---- the cache ----

    /// `(name, definition)` pairs whose definition is `def-<name>`.
    fn want(names: &[&str]) -> Vec<(String, Vec<u8>)> {
        names
            .iter()
            .map(|name| ((*name).to_string(), format!("def-{name}").into_bytes()))
            .collect()
    }

    /// Waits for the warm-up thread to end: every answer it will ever record is recorded by then.
    fn join(handle: Option<std::thread::JoinHandle<()>>) {
        handle
            .expect("a thread was started")
            .join()
            .expect("the warm-up thread does not panic: a panic in the pool is caught");
    }

    #[test]
    fn every_claims_each_server_once_until_it_finishes() {
        let cache = RosterCache::new();
        let first = cache.claim(&want(&["a", "b"]), Claim::Every);
        assert_eq!(
            first.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert!(first[0].1 != first[1].1, "tickets are distinct");
        // While warming, nothing is claimed again, whichever mode asks.
        assert!(cache.claim(&want(&["a", "b"]), Claim::Every).is_empty());
        assert!(cache.claim(&want(&["a", "b"]), Claim::Missing).is_empty());

        cache.finish("a", first[0].1, Learned::Tools(vec![tool("t")]));
        // `a` is done: `Every` takes it on again (a fresh pool), `Missing` leaves it alone.
        assert!(cache.claim(&want(&["a"]), Claim::Missing).is_empty());
        assert_eq!(cache.claim(&want(&["a"]), Claim::Every).len(), 1);
    }

    #[test]
    fn missing_claims_a_server_with_no_list_or_a_failed_one_and_not_a_good_one() {
        let cache = RosterCache::new();
        let ticket = |claimed: &[(String, u64)], name: &str| {
            claimed.iter().find(|(n, _)| n == name).expect("claimed").1
        };
        let first = cache.claim(&want(&["good", "bad", "new"]), Claim::Every);
        cache.finish(
            "good",
            ticket(&first, "good"),
            Learned::Tools(vec![tool("t")]),
        );
        cache.finish(
            "bad",
            ticket(&first, "bad"),
            Learned::Failed("boom".to_string()),
        );
        cache.finish("new", ticket(&first, "new"), Learned::Tools(vec![]));

        let again = cache.claim(&want(&["good", "bad", "new", "unseen"]), Claim::Missing);
        let names: Vec<&str> = again.iter().map(|(n, _)| n.as_str()).collect();
        // A server that listed NO tools still answered: it is not retried.
        assert_eq!(names, ["bad", "unseen"]);
    }

    #[test]
    fn a_finish_under_a_stale_ticket_is_ignored() {
        let cache = RosterCache::new();
        let claimed = cache.claim(&want(&["a"]), Claim::Every);
        let ticket = claimed[0].1;
        cache.finish("a", ticket + 1, Learned::Failed("not mine".to_string()));
        assert_eq!(cache.learned("a", b"def-a"), None);
        assert!(cache.warming(), "the real ticket is still outstanding");
        cache.finish("a", ticket, Learned::Tools(vec![tool("t")]));
        assert_eq!(
            cache.learned("a", b"def-a"),
            Some(Learned::Tools(vec![tool("t")]))
        );
        assert!(!cache.warming());
        // And a finish for a server the cache never heard of does nothing.
        cache.finish("ghost", 99, Learned::Failed("x".to_string()));
        assert_eq!(cache.learned("ghost", b"def-ghost"), None);
    }

    #[test]
    fn a_reload_keeps_an_unchanged_definition_drops_a_changed_or_removed_one_and_cancels_tickets() {
        let cache = RosterCache::new();
        let claimed = cache.claim(&want(&["same", "edited", "gone", "inflight"]), Claim::Every);
        for (name, ticket) in &claimed {
            if name != "inflight" {
                cache.finish(name, *ticket, Learned::Tools(vec![tool(name)]));
            }
        }
        let inflight_ticket = claimed
            .iter()
            .find(|(n, _)| n == "inflight")
            .expect("claimed")
            .1;

        let same = b"def-same".as_slice();
        let edited = b"def-edited-differently".as_slice();
        let inflight = b"def-inflight".as_slice();
        cache.retain([("same", same), ("edited", edited), ("inflight", inflight)]);

        assert!(cache.learned("same", same).is_some(), "unchanged: kept");
        assert_eq!(
            cache.learned("edited", b"def-edited"),
            None,
            "edited: dropped"
        );
        assert_eq!(
            cache.learned("edited", edited),
            None,
            "and not under the new one"
        );
        assert_eq!(cache.learned("gone", b"def-gone"), None, "removed: dropped");
        // The thread still running against the old pool is cancelled: its late answer is ignored,
        // and the slot can be claimed again for the new pool.
        assert!(!cache.warming());
        cache.finish(
            "inflight",
            inflight_ticket,
            Learned::Tools(vec![tool("stale")]),
        );
        assert_eq!(cache.learned("inflight", inflight), None);
        let again = cache.claim(&[("inflight".to_string(), inflight.to_vec())], Claim::Every);
        assert_eq!(again.len(), 1);
    }

    #[test]
    fn a_claim_under_a_different_definition_forgets_what_was_learned_about_the_old_one() {
        let cache = RosterCache::new();
        cache.record("a", b"v1", Learned::Tools(vec![tool("old")]));
        let claimed = cache.claim(&[("a".to_string(), b"v2".to_vec())], Claim::Missing);
        assert_eq!(claimed.len(), 1);
        assert_eq!(cache.learned("a", b"v1"), None);
        assert_eq!(cache.learned("a", b"v2"), None);
    }

    #[test]
    fn record_stores_under_the_definition_and_leaves_a_running_warm_up_alone() {
        let cache = RosterCache::new();
        cache.record("a", b"v1", Learned::Tools(vec![tool("t")]));
        assert_eq!(
            cache.learned("a", b"v1"),
            Some(Learned::Tools(vec![tool("t")]))
        );
        assert_eq!(
            cache.learned("a", b"v2"),
            None,
            "another definition is another server"
        );

        let claimed = cache.claim(&[("a".to_string(), b"v1".to_vec())], Claim::Every);
        cache.record("a", b"v1", Learned::Failed("mid-flight".to_string()));
        assert!(cache.warming(), "recording does not release the claim");
        cache.finish("a", claimed[0].1, Learned::Tools(vec![tool("fresh")]));
        assert_eq!(
            cache.learned("a", b"v1"),
            Some(Learned::Tools(vec![tool("fresh")]))
        );

        // A different definition replaces the slot.
        cache.record("a", b"v2", Learned::Failed("new".to_string()));
        assert_eq!(cache.learned("a", b"v1"), None);
        assert_eq!(
            cache.learned("a", b"v2"),
            Some(Learned::Failed("new".to_string()))
        );
    }

    // ---- a roster entry's meaning ----

    #[test]
    fn a_ready_entry_is_its_tools_and_every_other_status_is_a_one_line_reason() {
        assert_eq!(
            learned_from(&ready_entry("s", &["a", "b"])),
            Learned::Tools(vec![tool("a"), tool("b")])
        );
        let reason = |status: McpStatus| match learned_from(&failed_entry("s", status)) {
            Learned::Failed(reason) => reason,
            other => panic!("expected a failure, got {other:?}"),
        };
        assert_eq!(
            reason(McpStatus::Unreachable {
                detail: "failed to start \"npx\": No such file or directory".to_string()
            }),
            "failed to start \"npx\": No such file or directory"
        );
        assert_eq!(
            reason(McpStatus::HandshakeFailed {
                detail: "no reply".to_string()
            }),
            "handshake failed: no reply"
        );
        assert_eq!(
            reason(McpStatus::ProtocolError {
                detail: "bad json".to_string()
            }),
            "protocol error: bad json"
        );
        assert_eq!(
            reason(McpStatus::UnsupportedTransport {
                detail: "text/event-stream".to_string()
            }),
            "unsupported transport: text/event-stream"
        );
        assert_eq!(
            reason(McpStatus::Timeout {
                stage: McpStage::ListTools
            }),
            "timed out at list_tools"
        );
        assert_eq!(
            reason(McpStatus::Disabled {
                reason: "variable \"X\" is not set".to_string()
            }),
            "variable \"X\" is not set"
        );
        assert_eq!(reason(McpStatus::NotConfigured), "it is not configured");
        assert!(
            reason(McpStatus::NotApproved {
                fingerprint: hephaestus_events::McpFingerprint::new("abc")
            })
            .contains("not approved")
        );
    }

    #[test]
    fn a_reason_is_one_line_whatever_the_child_wrote() {
        let status = McpStatus::Unreachable {
            detail: "  line one\nline two\r\n\u{1b}[31mred\t".to_string(),
        };
        let Learned::Failed(reason) = learned_from(&failed_entry("s", status)) else {
            panic!("a failure");
        };
        assert!(!reason.chars().any(char::is_control), "{reason:?}");
        assert!(reason.starts_with("line one line two"), "{reason:?}");
        assert_eq!(
            problem_text(&McpStatus::Disabled {
                reason: "a\nb".to_string()
            }),
            "a b"
        );
    }

    // ---- the warm-up thread ----

    #[test]
    fn the_warm_up_asks_the_pool_for_each_claimed_server_in_order_and_records_the_answers() {
        let ops = Arc::new(FakeOps::new(vec![
            ready_entry("a", &["one", "two"]),
            failed_entry(
                "b",
                McpStatus::Unreachable {
                    detail: "connection refused".to_string(),
                },
            ),
            ready_entry("c", &[]),
        ]));
        let cache = Arc::new(RosterCache::new());
        let claimed = cache.claim(&want(&["a", "b", "c"]), Claim::Every);
        join(spawn_warm_up(
            Arc::clone(&ops) as Arc<dyn McpOperations>,
            Arc::clone(&cache),
            claimed,
        ));

        assert_eq!(
            ops.called(),
            vec![
                Some("a".to_string()),
                Some("b".to_string()),
                Some("c".to_string())
            ],
            "one filtered roster call per server, in name order, and nothing else"
        );
        assert_eq!(
            cache.learned("a", b"def-a"),
            Some(Learned::Tools(vec![tool("one"), tool("two")]))
        );
        assert_eq!(
            cache.learned("b", b"def-b"),
            Some(Learned::Failed("connection refused".to_string()))
        );
        assert_eq!(cache.learned("c", b"def-c"), Some(Learned::Tools(vec![])));
    }

    #[test]
    fn a_server_the_pool_no_longer_names_is_a_recorded_failure() {
        let ops = Arc::new(FakeOps::new(vec![]));
        let cache = Arc::new(RosterCache::new());
        let claimed = cache.claim(&want(&["a"]), Claim::Every);
        join(spawn_warm_up(
            ops as Arc<dyn McpOperations>,
            Arc::clone(&cache),
            claimed,
        ));
        assert_eq!(
            cache.learned("a", b"def-a"),
            Some(Learned::Failed(
                "the server is no longer configured".to_string()
            ))
        );
    }

    #[test]
    fn a_panic_in_the_pool_is_a_recorded_failure_and_the_next_server_is_still_asked() {
        let ops = Arc::new(FakeOps::new(vec![
            ready_entry("a", &["x"]),
            ready_entry("b", &["y"]),
        ]));
        ops.panic_on("a");
        let cache = Arc::new(RosterCache::new());
        let claimed = cache.claim(&want(&["a", "b"]), Claim::Every);
        join(spawn_warm_up(
            Arc::clone(&ops) as Arc<dyn McpOperations>,
            Arc::clone(&cache),
            claimed,
        ));
        assert_eq!(
            cache.learned("a", b"def-a"),
            Some(Learned::Failed("the warm-up panicked".to_string()))
        );
        assert_eq!(
            cache.learned("b", b"def-b"),
            Some(Learned::Tools(vec![tool("y")]))
        );
    }

    #[test]
    fn a_reload_while_the_warm_up_runs_keeps_its_late_answer_out_of_the_new_cache() {
        let ops = Arc::new(FakeOps::new(vec![ready_entry("a", &["late"])]));
        let release = ops.gate();
        let cache = Arc::new(RosterCache::new());
        let claimed = cache.claim(&want(&["a"]), Claim::Every);
        let handle = spawn_warm_up(
            Arc::clone(&ops) as Arc<dyn McpOperations>,
            Arc::clone(&cache),
            claimed,
        );

        // The reload lands while the thread is inside the pool, and the definition is the same.
        cache.retain([("a", b"def-a".as_slice())]);
        release.send(()).expect("release the pool");
        // The thread finishes and tries to write, holding a cancelled ticket.
        join(handle);
        assert_eq!(cache.learned("a", b"def-a"), None);
    }
}
