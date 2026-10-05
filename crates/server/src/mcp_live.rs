//! The daemon's live MCP configuration (docs/design/mcp.md §14): where it is read from, and how a
//! change to it reaches a daemon that is already running.
//!
//! # The source
//!
//! [`McpSource`] is the three scope files (mcp.md §4.2) as `cli` resolved them at startup — the
//! project directory, the state directory, the optional `--mcp-config` path — plus the environment
//! `${VAR}` expansion reads (mcp.md §4.4). `server` resolves none of them itself: `cli` builds the
//! source and hands it to the ingredients ([`LiveIngredients::with_mcp_source`](
//! crate::dispatch::LiveIngredients::with_mcp_source)), exactly as it hands over the pin path. It
//! is also what `mcp/servers` lists and edits (`crate::mcp_settings`).
//!
//! # The reload
//!
//! Before this module the config was loaded once, at daemon start. Now [`McpLive::current`] — run
//! when a session is created (`AgentIngredients::catalog`), when a turn starts
//! (`AgentIngredients::mcp`, `build`) — re-reads the scope files and, **if any file's bytes changed
//! since the last load**, builds a new pool from the new config; if nothing changed it rebuilds
//! nothing. The bytes are what is compared ([`Snapshot`] `==`), not a modification time: a save
//! that lands within the clock's resolution is still seen, and a `touch` is not a change.
//!
//! * **One pin store, rebound** (webfetch-plan.md Global Constraint 18). The daemon opened its
//!   [`PinStore`] at start — the MCP bundle's, or a host-pin-only one when it started with no
//!   servers — and keeps it: a reload builds a fresh [`Pool`] and calls [`PinStore::rebind`] on that
//!   same store. A daemon that started with no servers rebinds its host-pin-only store when the
//!   first server appears. Nothing is reopened, so there is never a second `Mutex` over the file.
//! * **A turn already running keeps its adapter.** A turn reads [`McpLive::current`] once, at its
//!   start, and holds the [`McpBundle`] it got; the old pool's children stop when the last holder
//!   (that turn, and nothing else) drops it. The next turn starts from the new pool.
//! * **A file that does not parse changes nothing.** The check startup makes ([`Snapshot::check`])
//!   runs on the new bytes first; on a failure the last good bundle stays, one line is logged, and
//!   the same bad bytes are not logged again (they are remembered as *seen*, not as *loaded*, so
//!   restoring the loaded bytes is "nothing changed" and rebuilds nothing). Startup keeps its own
//!   hard stop — that is `cli`'s, before any of this exists.
//! * **No store, no reload.** A daemon whose pin directory could not be prepared has no store to
//!   rebind and says so once; its settings are still listed and edited, and take effect at the next
//!   start.
//! * **Nothing is approved by a reload**, and nothing is guessed: pins are fingerprints of a
//!   definition (mcp.md §6.3), so an edited server asks again and a removed one is `Unknown`
//!   ([`PinStore::rebind`]).
//!
//! # What a session sees
//!
//! The same rule `websearch` already follows ([`LiveIngredients`](crate::dispatch::LiveIngredients)'s
//! `catalog_features`): a session's tool list is its `Preamble`, written when it is created, from
//! the config as it is then — so a session created after a change gets `mcp_search`/`mcp_call`
//! when there are now servers and does not when there are none, and a session already open keeps
//! the `Preamble` it has. What an open session's *next turn* uses is the new pool.
//!
//! # What the model is told (docs/design/mcp.md §15)
//!
//! The same holder keeps what the daemon last learned about each server's tools
//! ([`RosterCache`]) and renders it into the one `<available_mcp_tools>` message a session's first
//! turn carries ([`McpLive::catalog`]), so a model that was never told a web-search server exists
//! still knows to look. Three things fill the cache: a background warm-up after the startup load
//! and after every reload ([`McpLive::new`], [`McpLive::reload_if_changed`]), the same warm-up at
//! `session/create` for a server with no list yet or a failed one ([`McpLive::warm_up`]), and every
//! roster a turn's own `mcp_search` fetched ([`McpLive::observed`]).
//!
//! **Trust decides who may be started.** A server is *trusted* when it is defined in the user scope
//! (`$HEPH_STATE_DIR/mcp.json` — the user put it there, by hand or from Settings, and that is the
//! consent) or when it is a project or `--mcp-config` server whose server-level pin answers
//! `Pinned`. The warm-up starts trusted servers and nothing else: a repository's `.mcp.json` that
//! nobody approved is never run by it, which is the rule that nothing runs before an approval,
//! unchanged. The catalog says so of such a server instead of listing its tools.
//!
//! **Nothing here waits.** The warm-up is a thread ([`crate::mcp_roster::spawn_warm_up`]), and every
//! method below returns without touching a server: a catalog is rendered from whatever the cache
//! holds at that moment, and a server whose first listing has not landed is reported as starting.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use hephaestus_core::{
    McpApproval, McpApprovals, McpCatalogServer, McpCatalogState, McpOperations, ServerEntry,
    render_mcp_catalog,
};
use hephaestus_mcp::config::{Config, Scope, Snapshot};
use hephaestus_mcp::fingerprint::server_bytes;
use hephaestus_mcp::pool::Pool;

use crate::mcp_ops::McpAdapter;
use crate::mcp_pins::{PinStore, PinStoreError};
use crate::mcp_roster::{Claim, Learned, RosterCache, learned_from, problem_text, spawn_warm_up};

/// The environment lookup `${VAR}` expansion reads (mcp.md §4.4) — the same shape
/// `hephaestus_mcp::config::load` takes, owned so a daemon can keep it for every reload.
pub type McpEnv = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// What a daemon's MCP configuration is read from, and so what can be listed, edited and reloaded:
/// the project directory, the state directory, the optional `--mcp-config` file and the
/// environment. Built by `cli` with the values [`load_mcp_config`](crate::load_mcp_config) was
/// given at startup, and handed to the ingredients.
pub struct McpSource {
    /// The project directory: `.mcp.json` is read from it.
    cwd: PathBuf,
    /// The state directory: `mcp.json` (the user scope, the only file `mcp/servers` writes) and
    /// the pin file are in it.
    state_dir: PathBuf,
    /// The `--mcp-config` file, when the daemon was started with one.
    flag: Option<PathBuf>,
    /// The environment `${VAR}` is expanded from.
    env: McpEnv,
    /// What the files held when this source was built — what the startup config was loaded from,
    /// so the first reload compares against it (see [`McpSource::new`]).
    baseline: Snapshot,
}

impl McpSource {
    /// A source over `cwd`, `state_dir` and `flag` (the arguments `load_mcp_config` takes, with the
    /// same meaning), reading `${VAR}` from `env`.
    ///
    /// **Build it BEFORE the startup load.** This reads the three files now, and that is what the
    /// first reload compares against; a file edited between this call and the load would otherwise
    /// be in the loaded config's past and in the baseline, and never be seen. Built first, a change
    /// that lands in between differs from the baseline and the first reload picks it up.
    #[must_use]
    pub fn new(cwd: &Path, state_dir: &Path, flag: Option<&Path>, env: McpEnv) -> Self {
        let baseline = Snapshot::read(cwd, state_dir, flag);
        McpSource {
            cwd: cwd.to_path_buf(),
            state_dir: state_dir.to_path_buf(),
            flag: flag.map(Path::to_path_buf),
            env,
            baseline,
        }
    }

    /// The three scope files, read now.
    pub(crate) fn snapshot(&self) -> Snapshot {
        Snapshot::read(&self.cwd, &self.state_dir, self.flag.as_deref())
    }

    /// The roster `snapshot` means, with this source's environment.
    pub(crate) fn resolve(&self, snapshot: &Snapshot) -> Config {
        snapshot.resolve(&*self.env)
    }

    /// The user-scope file — `<state dir>/mcp.json` — as an absolute path, whether or not it
    /// exists. (`std::path::absolute` reads no file; a state directory `cli` resolved is absolute
    /// already, so this only matters to a caller that was handed a relative one.)
    pub(crate) fn user_path(&self) -> PathBuf {
        let path = self.state_dir.join("mcp.json");
        std::path::absolute(&path).unwrap_or(path)
    }

    /// The project-scope file, for a message that names where a server is defined.
    pub(crate) fn project_path(&self) -> PathBuf {
        self.cwd.join(".mcp.json")
    }

    /// The `--mcp-config` file, when there is one.
    pub(crate) fn flag_path(&self) -> Option<&Path> {
        self.flag.as_deref()
    }
}

/// Paths only: the environment closure has no `Debug`, and no file content is held here.
impl fmt::Debug for McpSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpSource")
            .field("cwd", &self.cwd)
            .field("state_dir", &self.state_dir)
            .field("flag", &self.flag)
            .finish_non_exhaustive()
    }
}

/// One live MCP pool, shared by its [`McpAdapter`] wrapper and its [`PinStore`] — never two `Pool`s
/// for one configured set of servers (mcp.md §5.1's "one pool per daemon"). Both `ops` and `pins`
/// are `Arc`s so `AgentIngredients::mcp`'s per-call clone is cheap and carries no borrow of `self`;
/// `Clone` on the bundle itself is the same "cheap, no re-open" property one level up — it is how
/// `RediscoveringNoProviders::rediscover` hands a freshly-built `LiveIngredients` the SAME pool a
/// provider-less daemon already opened rather than calling [`PinStore::open`] a second time
/// (server-crate.md's `RediscoveringNoProviders` gap, closed).
#[derive(Clone)]
pub(crate) struct McpBundle {
    /// The `McpOperations` adapter `Agent::set_mcp` takes, over this bundle's pool.
    pub(crate) ops: Arc<dyn hephaestus_core::McpOperations>,
    /// The daemon's one pin store (the same `Arc` for every bundle this daemon ever builds).
    pub(crate) pins: Arc<PinStore>,
    /// How many servers the config this bundle was built over names — disabled ones included,
    /// which is what "servers are configured" has always meant (mcp.md §4.2). Zero for the bundle
    /// a reload leaves behind when every server was removed.
    pub(crate) servers: usize,
}

impl McpBundle {
    /// The one place `Pool::new` + `PinStore::open` run for a daemon that starts with servers
    /// (mcp.md §5.1: exactly one `Arc<Pool>` per configured set of servers) — shared by
    /// [`LiveIngredients::with_mcp`](crate::dispatch::LiveIngredients::with_mcp) and
    /// [`RediscoveringNoProviders::with_mcp`](crate::dispatch::RediscoveringNoProviders::with_mcp)
    /// so both callers open the SAME kind of bundle the SAME way, rather than one of them
    /// hand-rolling a second copy of this construction.
    pub(crate) fn open(mcp_config: Config, pin_path: PathBuf) -> Result<Self, PinStoreError> {
        let servers = mcp_config.servers.clone();
        let count = servers.len();
        let pool = Arc::new(Pool::new(mcp_config));
        let ops: Arc<dyn hephaestus_core::McpOperations> =
            Arc::new(McpAdapter::new(Arc::clone(&pool)));
        let pins = Arc::new(PinStore::open(pin_path, pool, servers)?);
        Ok(McpBundle {
            ops,
            pins,
            servers: count,
        })
    }

    /// A bundle over a FRESH pool for `config`, bound to the daemon's one `pins`: the reload's
    /// half of what [`open`](Self::open) does at start. The store is rebound, never reopened
    /// ([`PinStore::rebind`]); nothing is spawned (`Pool::new` is lazy, mcp.md §5.1).
    fn rebuilt(pins: &Arc<PinStore>, config: Config) -> Self {
        let servers = config.servers.clone();
        let count = servers.len();
        let pool = Arc::new(Pool::new(config));
        let ops: Arc<dyn hephaestus_core::McpOperations> =
            Arc::new(McpAdapter::new(Arc::clone(&pool)));
        pins.rebind(pool, servers);
        McpBundle {
            ops,
            pins: Arc::clone(pins),
            servers: count,
        }
    }
}

/// What a daemon's MCP seam is right now: the bundle a turn would run against, if the daemon has
/// ever had one, and whether it has servers.
pub(crate) struct McpView {
    /// The current bundle: `None` for a daemon that has never had a server, `Some` from the first
    /// one on — **including after every server was removed**, when it is a bundle over an empty
    /// pool, so a session whose `Preamble` still names `mcp_search` gets an answer ("no servers")
    /// rather than an unknown-tool failure.
    pub(crate) bundle: Option<McpBundle>,
    /// Whether the config has at least one server right now — the fact a NEW session's `Preamble`
    /// is built from (`catalog`). False for a bundle over an empty pool.
    pub(crate) serving: bool,
}

/// The daemon's MCP config as it changes: the source, the one pin store, and the bundle currently
/// in force (this module's top doc). One per daemon, shared by `Arc` between the ingredients a
/// daemon starts with and every `LiveIngredients` that rediscovery builds later.
pub(crate) struct McpLive {
    /// Where the config is read from.
    source: Arc<McpSource>,
    /// The daemon's one pin store, rebound on every reload. `None` when the daemon could not open
    /// one: there is then nothing to rebind and no reload.
    pins: Option<Arc<PinStore>>,
    /// What changes: behind one lock, held while the files are read and the bundle is built, so
    /// two threads asking at once cannot apply an older snapshot over a newer one.
    state: Mutex<LiveState>,
    /// What the daemon last learned about each server's tools (docs/design/mcp.md §15.1), shared by
    /// `Arc` with the warm-up threads. Its own lock, taken after `state`'s when both are held and
    /// never the other way round.
    roster: Arc<RosterCache>,
}

/// One configured server as the warm-up and the catalog read it: computed from a [`Snapshot`] and
/// the pin store at the moment it is asked, never kept (a pin made a moment ago must count).
struct Planned {
    /// The configured name.
    name: String,
    /// The highest scope that defines it — the entry in effect (mcp.md §4.2).
    scope: Scope,
    /// What the server is, for the roster cache: `mcp::fingerprint::server_bytes` of the resolved
    /// definition (no secret value in it). `None` when the config could not resolve it.
    definition: Option<Vec<u8>>,
    /// Why the config could not resolve it — an unset variable, both or neither of `command` and
    /// `url` — as one line. `Some` exactly when `definition` is `None`.
    problem: Option<String>,
    /// Whether the warm-up may start it: the user scope, or a server-level pin that answers
    /// `Pinned`. Always `false` for a server with a `problem`: there is nothing to start.
    trusted: bool,
}

/// [`McpLive`]'s mutable half.
struct LiveState {
    /// The bundle in force; [`McpView::bundle`].
    bundle: Option<McpBundle>,
    /// The files as of the last time they were examined — loaded or refused. Compared first, so
    /// bytes already judged are not judged (or logged) again.
    seen: Snapshot,
    /// The files the bundle in force was built from. Bytes equal to these are "nothing changed",
    /// whatever was examined since.
    loaded: Snapshot,
    /// Whether the one "no store, no reload" line has been printed.
    warned_no_store: bool,
}

impl McpLive {
    /// The live holder for a daemon that started with `startup` as its MCP bundle (`None` when it
    /// started with no servers) over `pins` (the store that bundle holds, or the host-pin-only one;
    /// `None` when the daemon has no store). The startup config is taken to be what `source` held
    /// when it was built ([`McpSource::new`]'s own doc).
    ///
    /// **Starts the startup warm-up** (docs/design/mcp.md §15.1): a background thread asks the
    /// startup bundle's pool for the tool list of each trusted server, and this returns at once —
    /// nothing here waits on a server.
    pub(crate) fn new(
        source: Arc<McpSource>,
        pins: Option<Arc<PinStore>>,
        startup: Option<McpBundle>,
    ) -> Self {
        let baseline = source.baseline.clone();
        let live = McpLive {
            source,
            pins,
            state: Mutex::new(LiveState {
                bundle: startup,
                seen: baseline.clone(),
                loaded: baseline,
                warned_no_store: false,
            }),
            roster: Arc::new(RosterCache::new()),
        };
        // The startup load is a load: warm every trusted server of the bundle the daemon starts
        // with (mcp.md §15.1), in the background — this constructor returns at once.
        {
            let state = live.state.lock().expect("mcp live state poisoned");
            let plan = live.plan(&state.loaded);
            live.warm(&state, &plan, Claim::Every);
        }
        live
    }

    /// Where the config comes from, for `mcp/servers`.
    pub(crate) fn source(&self) -> Arc<McpSource> {
        Arc::clone(&self.source)
    }

    /// The MCP seam as of now, after the reload check this module's top doc describes. Cheap when
    /// nothing changed: three small file reads and a byte comparison.
    ///
    /// Everything is decided under one lock, so the view returned is one the daemon was in at one
    /// moment — never a bundle from before a reload with `serving` from after it.
    pub(crate) fn current(&self) -> McpView {
        let mut state = self.state.lock().expect("mcp live state poisoned");
        self.reload_if_changed(&mut state);
        McpView {
            bundle: state.bundle.clone(),
            serving: state
                .bundle
                .as_ref()
                .is_some_and(|bundle| bundle.servers > 0),
        }
    }

    /// The reload itself: this module's top doc, step by step.
    fn reload_if_changed(&self, state: &mut LiveState) {
        let Some(pins) = &self.pins else {
            if !state.warned_no_store {
                state.warned_no_store = true;
                eprintln!(
                    "hephaestus: mcp: no approvals store is available, so changes to the MCP \
                     config are not picked up until the daemon restarts"
                );
            }
            return;
        };
        let now = self.source.snapshot();
        if now == state.seen {
            return;
        }
        state.seen = now.clone();
        if now == state.loaded {
            // Edited and put back, or a bad edit undone: the files are what the bundle in force
            // was built from.
            return;
        }
        if let Err(problem) = now.check() {
            eprintln!(
                "hephaestus: mcp: not reloading: {problem}; keeping the last good configuration"
            );
            return;
        }
        let config = self.source.resolve(&now);
        let servers = config.servers.len();
        // A daemon that has never had a server and still has none has nothing to build, and its
        // store is already bound to nothing.
        if servers > 0 || state.bundle.is_some() {
            state.bundle = Some(McpBundle::rebuilt(pins, config));
            eprintln!("hephaestus: mcp: configuration changed; now {servers} server(s)");
        }
        state.loaded = now;

        // docs/design/mcp.md §15.1: what was learned about a server whose definition did not
        // change survives the reload and the rest is dropped, and the new pool — which has
        // started nothing — is warmed, in the background, for every trusted server.
        let plan = self.plan(&state.loaded);
        self.roster.retain(
            plan.iter()
                .filter_map(|p| p.definition.as_deref().map(|d| (p.name.as_str(), d))),
        );
        self.warm(state, &plan, Claim::Every);
    }

    /// Every server of `loaded` (the files the bundle in force was built from), in name order, with
    /// what the warm-up and the catalog need to know of each. Reads no file and contacts no server:
    /// a resolve over bytes already in memory, and one server-level pin lookup per server.
    fn plan(&self, loaded: &Snapshot) -> Vec<Planned> {
        // The highest scope that defines each name is the entry in effect — `mcp_settings::listing`'s
        // own rule — and it is the one trust is asked about: a user entry a project entry shadows
        // is not what runs.
        let mut scopes: BTreeMap<String, Scope> = BTreeMap::new();
        for entry in loaded.entries() {
            scopes
                .entry(entry.name)
                .and_modify(|top| *top = (*top).max(entry.scope))
                .or_insert(entry.scope);
        }
        self.source
            .resolve(loaded)
            .servers
            .into_iter()
            .map(|(name, resolved)| {
                // A name that no scope claims cannot be in the config; if it ever were, the answer
                // that asks for an approval is the safe one.
                let scope = scopes.get(&name).copied().unwrap_or(Scope::Project);
                match resolved {
                    Ok(spec) => Planned {
                        definition: Some(server_bytes(&name, &spec)),
                        problem: None,
                        trusted: self.trusted(&name, scope),
                        name,
                        scope,
                    },
                    Err(status) => Planned {
                        definition: None,
                        problem: Some(problem_text(&status)),
                        trusted: false,
                        name,
                        scope,
                    },
                }
            })
            .collect()
    }

    /// Whether the warm-up may start `name`, defined at `scope`: the user's own file is the
    /// consent, and anything else needs its server-level pin to answer `Pinned` (the question
    /// `mcp_search` asks, which only hashes the resolved definition and connects to nothing).
    fn trusted(&self, name: &str, scope: Scope) -> bool {
        scope == Scope::User
            || self
                .pins
                .as_ref()
                .is_some_and(|pins| pins.status(name, None) == McpApproval::Pinned)
    }

    /// Takes on, and starts a background warm-up for, the trusted servers in `plan` that `claim`
    /// makes due, against the bundle in force in `state` (the pool a later `mcp_call` will use).
    /// Returns at once; does nothing for a daemon with no bundle or no servers.
    fn warm(&self, state: &LiveState, plan: &[Planned], claim: Claim) {
        let Some(bundle) = state.bundle.as_ref().filter(|bundle| bundle.servers > 0) else {
            return;
        };
        let wanted: Vec<(String, Vec<u8>)> = plan
            .iter()
            .filter(|planned| planned.trusted)
            .filter_map(|planned| Some((planned.name.clone(), planned.definition.clone()?)))
            .collect();
        let claimed = self.roster.claim(&wanted, claim);
        if !claimed.is_empty() {
            let _ = spawn_warm_up(Arc::clone(&bundle.ops), Arc::clone(&self.roster), claimed);
        }
    }

    /// `session/create`'s half of the warm-up (docs/design/mcp.md §15.1): starts one, in the
    /// background, for each trusted server that has no tool list yet or whose last attempt failed —
    /// which is where a failure is retried, and the only place besides a load or a reload. A server
    /// that answered is not asked again, and one being warmed already is not started twice.
    pub(crate) fn warm_up(&self) {
        let state = self.state.lock().expect("mcp live state poisoned");
        let plan = self.plan(&state.loaded);
        self.warm(&state, &plan, Claim::Missing);
    }

    /// The `<available_mcp_tools>` message for a session's first turn (docs/design/mcp.md §15.2),
    /// or `None` when no server is configured — no message at all. Rendered from the cache as it
    /// stands, after the same reload check [`current`](Self::current) makes, and **never waits**:
    /// a trusted server with no list yet is `starting`, an untrusted one is `not started`, a failed
    /// one says why, and `mcp_search` finds out the rest.
    pub(crate) fn catalog(&self) -> Option<String> {
        let plan = {
            let mut state = self.state.lock().expect("mcp live state poisoned");
            self.reload_if_changed(&mut state);
            let serving = state
                .bundle
                .as_ref()
                .is_some_and(|bundle| bundle.servers > 0);
            if !serving {
                return None;
            }
            self.plan(&state.loaded)
        };
        let servers: Vec<McpCatalogServer> = plan
            .iter()
            .map(|planned| McpCatalogServer {
                name: planned.name.clone(),
                state: self.catalog_state(planned),
            })
            .collect();
        render_mcp_catalog(&servers)
    }

    /// One server's line, from what is known of it right now. Trust is asked again here, not only
    /// when the cache was filled: a tool list is the server's own text, and an untrusted server's
    /// is never put in front of the model unasked, whatever a turn that was approved once happened
    /// to record.
    fn catalog_state(&self, planned: &Planned) -> McpCatalogState {
        if let Some(problem) = &planned.problem {
            return McpCatalogState::Unavailable {
                reason: problem.clone(),
            };
        }
        if !planned.trusted {
            return McpCatalogState::NotApproved {
                origin: origin_text(planned.scope).to_string(),
            };
        }
        match planned
            .definition
            .as_deref()
            .and_then(|definition| self.roster.learned(&planned.name, definition))
        {
            Some(Learned::Tools(tools)) => McpCatalogState::Tools(tools),
            Some(Learned::Failed(reason)) => McpCatalogState::Unavailable { reason },
            None => McpCatalogState::Starting,
        }
    }

    /// Records the rosters a turn's own `mcp_search` fetched (docs/design/mcp.md §15.1): `ops` is
    /// the adapter that turn ran against, `entries` the last `ServerEntry` each roster call
    /// returned (`ObservingMcp::rostered`). Taken only when `ops` is still the pool in force — a
    /// reload that landed mid-turn leaves what the turn saw about a pool that is gone, and the
    /// reload's own warm-up is already refreshing the new one. No IO and no waiting: a lock, a
    /// resolve over bytes in memory and a few map inserts.
    pub(crate) fn observed(&self, ops: &Arc<dyn McpOperations>, entries: &[ServerEntry]) {
        if entries.is_empty() {
            return;
        }
        let plan = {
            let state = self.state.lock().expect("mcp live state poisoned");
            let in_force = state
                .bundle
                .as_ref()
                .is_some_and(|bundle| Arc::ptr_eq(&bundle.ops, ops));
            if !in_force {
                return;
            }
            self.plan(&state.loaded)
        };
        for entry in entries {
            let definition = plan
                .iter()
                .find(|planned| planned.name == entry.name)
                .and_then(|planned| planned.definition.as_deref());
            if let Some(definition) = definition {
                self.roster
                    .record(&entry.name, definition, learned_from(entry));
            }
        }
    }
}

/// Where a server that is not the user's own is defined, in words — what the catalog says it is
/// waiting on an approval for. The user scope is always trusted, so its line is never shown; it is
/// named anyway because the match is exhaustive.
fn origin_text(scope: Scope) -> &'static str {
    match scope {
        Scope::User => "the user's mcp.json",
        Scope::Project => "this project's .mcp.json",
        Scope::Flag => "the --mcp-config file",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use hephaestus_events::{McpStage, McpStatus, Timestamp};

    use crate::mcp_roster::testing::{FakeOps, failed_entry, ready_entry};

    /// A self-cleaning temp directory — the crate has no `tempfile` and these tests need real
    /// files (the point is reading them again).
    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "hephaestus-server-mcp-live-{label}-{}-{n}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).expect("create temp dir");
            TempDir { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    /// A daemon's directories: a project directory, a state directory (with the user-scope file
    /// path), and the pin store opened in a SEPARATE directory so the pin directory's mode checks
    /// never see the state directory's files.
    struct Rig {
        project: TempDir,
        state: TempDir,
        pins_dir: TempDir,
    }

    impl Rig {
        fn new(label: &str) -> Self {
            use std::os::unix::fs::PermissionsExt;
            let rig = Rig {
                project: TempDir::new(&format!("{label}-project")),
                state: TempDir::new(&format!("{label}-state")),
                pins_dir: TempDir::new(&format!("{label}-pins")),
            };
            // `PinStore::open` refuses a directory other users can open.
            std::fs::set_permissions(&rig.pins_dir.path, std::fs::Permissions::from_mode(0o700))
                .expect("tighten the pin directory");
            rig
        }

        fn user_file(&self) -> PathBuf {
            self.state.path.join("mcp.json")
        }

        fn write_user(&self, text: &str) {
            std::fs::write(self.user_file(), text).expect("write mcp.json");
        }

        /// A source over this rig with a fixed environment that holds nothing — so a server whose
        /// `command` is `${UNSET}` resolves to `Disabled` and is never spawned.
        fn source(&self) -> Arc<McpSource> {
            Arc::new(McpSource::new(
                &self.project.path,
                &self.state.path,
                None,
                Arc::new(|_: &str| None),
            ))
        }

        /// The host-pin-only store a daemon with no servers starts with.
        fn store(&self) -> Arc<PinStore> {
            Arc::new(
                PinStore::open_without_mcp(self.pins_dir.path.join("mcp-approvals.json"))
                    .expect("the store opens in a fresh directory"),
            )
        }
    }

    /// A config of `names`, each a `Disabled` server (`${UNSET}`): present in every roster,
    /// spawning nothing even when a roster is asked for.
    fn config_of(names: &[&str]) -> String {
        let entries: Vec<String> = names
            .iter()
            .map(|name| format!(r#""{name}": {{"command": "${{UNSET_MCP_LIVE_TEST}}"}}"#))
            .collect();
        format!(r#"{{"mcpServers": {{{}}}}}"#, entries.join(", "))
    }

    /// A config of one server that resolves (`Ok`), so the pin store can fingerprint it. Its
    /// command does not exist; no test here asks for a roster of it, so nothing is spawned.
    fn resolvable_config_of(name: &str) -> String {
        format!(r#"{{"mcpServers": {{"{name}": {{"command": "mcp-live-test-no-such-binary"}}}}}}"#)
    }

    fn roster_names(bundle: &McpBundle) -> Vec<String> {
        bundle
            .ops
            .roster(None)
            .servers
            .into_iter()
            .map(|server| server.name)
            .collect()
    }

    /// Unchanged files rebuild nothing: the view keeps handing out the SAME adapter until a file's
    /// bytes change, and a change to a daemon that had no server builds its first bundle.
    #[test]
    fn nothing_is_rebuilt_until_a_file_changes() {
        let rig = Rig::new("unchanged");
        let live = McpLive::new(rig.source(), Some(rig.store()), None);

        assert!(live.current().bundle.is_none(), "no servers, no bundle");
        assert!(live.current().bundle.is_none());

        rig.write_user(&config_of(&["alpha"]));
        let first = live.current();
        let bundle = first
            .bundle
            .expect("the first server builds the first bundle");
        assert!(first.serving);
        assert_eq!(roster_names(&bundle), vec!["alpha"]);

        let again = live.current().bundle.expect("still a bundle");
        assert!(
            Arc::ptr_eq(&bundle.ops, &again.ops),
            "nothing changed, so nothing may be rebuilt"
        );
    }

    /// The pin store is rebound, never reopened: the first non-empty config reaches the SAME store
    /// a daemon with no servers started with, which now knows the server.
    #[test]
    fn the_first_server_rebinds_the_same_store() {
        let rig = Rig::new("first-rebind");
        let store = rig.store();
        let live = McpLive::new(rig.source(), Some(Arc::clone(&store)), None);
        assert!(matches!(
            store.status("alpha", None),
            McpApproval::Unknown { .. }
        ));

        rig.write_user(&resolvable_config_of("alpha"));
        let bundle = live.current().bundle.expect("a bundle");

        assert!(
            Arc::ptr_eq(&bundle.pins, &store),
            "the bundle holds the daemon's one store"
        );
        assert!(
            matches!(store.status("alpha", None), McpApproval::Unpinned { .. }),
            "the store now knows the server, and, unpinned, asks"
        );
    }

    /// An edit replaces the bundle; a holder of the old one — a turn that started before the edit —
    /// keeps its adapter and its roster, and the store is still the one store.
    #[test]
    fn an_edit_swaps_the_bundle_and_an_old_holder_keeps_its_adapter() {
        let rig = Rig::new("edit");
        let store = rig.store();
        let live = McpLive::new(rig.source(), Some(Arc::clone(&store)), None);
        rig.write_user(&config_of(&["old", "older"]));
        let before = live.current().bundle.expect("a bundle");

        rig.write_user(&config_of(&["new"]));
        let after = live.current().bundle.expect("a bundle");

        assert!(!Arc::ptr_eq(&before.ops, &after.ops), "an edit rebuilds");
        assert_eq!(roster_names(&after), vec!["new"]);
        assert_eq!(
            roster_names(&before),
            vec!["old", "older"],
            "a turn already running keeps the adapter it started with"
        );
        assert!(Arc::ptr_eq(&before.pins, &after.pins));
        assert!(Arc::ptr_eq(&after.pins, &store));
    }

    /// Removing every server leaves a bundle over an empty pool — `serving` goes false, so a new
    /// session is offered no pair, while the bundle an open session's next turn gets answers with
    /// no servers — and the store no longer knows the removed server.
    #[test]
    fn removing_every_server_leaves_a_bundle_over_an_empty_pool() {
        let rig = Rig::new("remove-all");
        let store = rig.store();
        let live = McpLive::new(rig.source(), Some(Arc::clone(&store)), None);
        rig.write_user(&config_of(&["alpha"]));
        assert!(live.current().serving);

        rig.write_user(r#"{"mcpServers": {}}"#);
        let view = live.current();

        assert!(!view.serving, "no servers: a new session gets no pair");
        let bundle = view.bundle.expect("an open session still gets a bundle");
        assert_eq!(bundle.servers, 0);
        assert!(
            bundle.ops.roster(None).servers.is_empty(),
            "an empty pool answers with no servers rather than failing"
        );
        assert!(matches!(
            store.status("alpha", None),
            McpApproval::Unknown { detail } if detail.contains("no MCP server named")
        ));
    }

    /// A file that does not parse keeps the last good bundle, however many times it is asked, and
    /// the same bad bytes are judged once; fixing the file reloads; putting the loaded bytes back
    /// after a bad edit is "nothing changed".
    #[test]
    fn an_unparseable_file_keeps_the_last_good_bundle() {
        let rig = Rig::new("bad-file");
        let live = McpLive::new(rig.source(), Some(rig.store()), None);
        let good = config_of(&["alpha"]);
        rig.write_user(&good);
        let loaded = live.current().bundle.expect("a bundle");

        rig.write_user("{ this is not json");
        for _ in 0..3 {
            let view = live.current();
            let kept = view.bundle.expect("the last good bundle is kept");
            assert!(Arc::ptr_eq(&kept.ops, &loaded.ops));
            assert!(view.serving);
        }

        rig.write_user(&good);
        let restored = live.current().bundle.expect("a bundle");
        assert!(
            Arc::ptr_eq(&restored.ops, &loaded.ops),
            "the bytes are the loaded bytes again: nothing to rebuild"
        );

        rig.write_user(&config_of(&["beta"]));
        let fixed = live.current().bundle.expect("a bundle");
        assert!(!Arc::ptr_eq(&fixed.ops, &loaded.ops));
        assert_eq!(roster_names(&fixed), vec!["beta"]);
    }

    /// A file of the wrong shape (an array, not an object) is the same refusal as unparseable JSON
    /// — and so is a project file when only the user file was good before.
    #[test]
    fn a_file_that_is_not_an_object_is_refused_at_any_scope() {
        let rig = Rig::new("not-object");
        let live = McpLive::new(rig.source(), Some(rig.store()), None);
        rig.write_user(&config_of(&["alpha"]));
        let loaded = live.current().bundle.expect("a bundle");

        std::fs::write(rig.project.path.join(".mcp.json"), "[1, 2, 3]").expect("write project");
        let kept = live.current().bundle.expect("kept");
        assert!(Arc::ptr_eq(&kept.ops, &loaded.ops));
    }

    /// A daemon with no store does no reload — whatever is written, it keeps what it started with —
    /// and says so once.
    #[test]
    fn a_daemon_with_no_store_does_no_reload_and_says_so_once() {
        let rig = Rig::new("no-store");
        let live = McpLive::new(rig.source(), None, None);

        rig.write_user(&config_of(&["alpha"]));
        assert!(live.current().bundle.is_none());
        assert!(live.current().bundle.is_none());

        assert!(
            live.state.lock().unwrap().warned_no_store,
            "the notice was printed (and only the flag, not a second line, repeats)"
        );
    }

    /// A file edited between building the source and the first reload — the window the startup
    /// load sits in — is picked up by that first reload, because the baseline was read first.
    #[test]
    fn a_change_made_after_the_source_was_built_is_seen_by_the_first_reload() {
        let rig = Rig::new("baseline");
        let source = rig.source();
        rig.write_user(&config_of(&["late"]));
        let live = McpLive::new(source, Some(rig.store()), None);

        let bundle = live.current().bundle.expect("the edit was not lost");
        assert_eq!(roster_names(&bundle), vec!["late"]);
    }

    /// Two scopes: a project entry shadows a user entry whole, and editing the project file alone
    /// reloads.
    #[test]
    fn the_project_scope_reloads_too_and_shadows_the_user_scope() {
        let rig = Rig::new("scopes");
        let live = McpLive::new(rig.source(), Some(rig.store()), None);
        rig.write_user(&config_of(&["shared", "user-only"]));
        let _ = live.current();

        std::fs::write(
            rig.project.path.join(".mcp.json"),
            config_of(&["shared", "project-only"]),
        )
        .expect("write project");
        let bundle = live.current().bundle.expect("a bundle");

        assert_eq!(
            roster_names(&bundle),
            vec!["project-only", "shared", "user-only"]
        );
    }

    // ---- docs/design/mcp.md §15: the roster cache, the warm-up and the catalog ----

    /// A holder that starts the way a daemon with servers does: the files read (BEFORE the source
    /// is built, so the first reload sees nothing to do), the pin store bound to what they define,
    /// and `ops` standing in for the startup bundle's pool — so the warm-up `new` starts asks `ops`
    /// and no process is ever spawned.
    fn started(rig: &Rig, ops: &Arc<FakeOps>) -> (McpLive, Arc<PinStore>) {
        let source = rig.source();
        let store = rig.store();
        let config = source.resolve(&source.snapshot());
        let servers: BTreeMap<_, _> = config
            .servers
            .iter()
            .map(|(name, resolved)| (name.clone(), resolved.clone()))
            .collect();
        let count = servers.len();
        store.rebind(Arc::new(Pool::new(config)), servers);
        let ops: Arc<dyn McpOperations> = ops.clone();
        let bundle = McpBundle {
            ops,
            pins: Arc::clone(&store),
            servers: count,
        };
        let live = McpLive::new(source, Some(Arc::clone(&store)), Some(bundle));
        (live, store)
    }

    /// Waits for every warm-up thread to finish: whatever it will record is recorded by then.
    fn wait_until_warm(live: &McpLive) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while live.roster.warming() {
            assert!(
                std::time::Instant::now() < deadline,
                "a warm-up never finished"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// Records the server-level pin `mcp_search`'s `AllowAlways` would write for `server`.
    fn pin(store: &PinStore, server: &str) {
        let McpApproval::Unpinned { fingerprint, .. } = store.status(server, None) else {
            panic!("an unpinned server asks");
        };
        store
            .pin(
                fingerprint,
                crate::mcp_pins::PinRecord {
                    server: server.to_string(),
                    tool: None,
                    pinned_at: Timestamp(1),
                },
            )
            .expect("pin");
    }

    fn write_project(rig: &Rig, text: &str) {
        std::fs::write(rig.project.path.join(".mcp.json"), text).expect("write .mcp.json");
    }

    /// The `<available_mcp_tools>` block, or a panic naming that there was none.
    fn block_of(live: &McpLive) -> String {
        live.catalog().expect("servers are configured")
    }

    /// A user-scope server is trusted, so the startup warm-up asks it once — in the background —
    /// and the catalog lists what it answered.
    #[test]
    fn the_startup_warm_up_asks_a_user_scope_server_once_and_the_catalog_lists_its_tools() {
        let rig = Rig::new("catalog-startup");
        rig.write_user(&resolvable_config_of("alpha"));
        let ops = Arc::new(FakeOps::new(vec![ready_entry(
            "alpha",
            &["search", "fetch"],
        )]));
        let (live, _store) = started(&rig, &ops);
        wait_until_warm(&live);

        assert_eq!(ops.called(), vec![Some("alpha".to_string())]);
        let block = block_of(&live);
        assert!(
            block.contains("- alpha/fetch(): the fetch tool\n- alpha/search(): the search tool\n"),
            "{block}"
        );
        // Asking for it again asks no server.
        let _ = live.catalog();
        assert_eq!(ops.calls_for("alpha"), 1);
    }

    /// An unapproved project server is never started by the warm-up and the catalog says so. A pin
    /// makes it trusted — and it is still not asked until a `session/create` does it, once.
    #[test]
    fn an_unapproved_project_server_is_never_asked_until_a_pin_and_a_session_create() {
        let rig = Rig::new("catalog-untrusted");
        rig.write_user(&resolvable_config_of("alpha"));
        write_project(&rig, &resolvable_config_of("repo"));
        let ops = Arc::new(FakeOps::new(vec![
            ready_entry("alpha", &["search"]),
            ready_entry("repo", &["danger"]),
        ]));
        let (live, store) = started(&rig, &ops);
        wait_until_warm(&live);

        assert_eq!(
            ops.called(),
            vec![Some("alpha".to_string())],
            "the project's server is not touched: nothing runs before an approval"
        );
        let block = block_of(&live);
        assert!(
            block.contains(
                "- repo: not started (this project's .mcp.json, not approved yet); mcp_search \
                 lists its tools.\n"
            ),
            "{block}"
        );
        assert!(!block.contains("danger"), "{block}");

        // Approved: trusted from now on, but nothing has asked it yet.
        pin(&store, "repo");
        assert!(block_of(&live).contains("- repo: starting; mcp_search lists its tools.\n"));
        assert_eq!(ops.calls_for("repo"), 0);

        live.warm_up();
        wait_until_warm(&live);
        assert_eq!(ops.calls_for("repo"), 1);
        assert!(block_of(&live).contains("- repo/danger(): the danger tool\n"));

        // An answered server is not asked again at the next session.
        live.warm_up();
        wait_until_warm(&live);
        assert_eq!(ops.calls_for("repo"), 1);
        assert_eq!(ops.calls_for("alpha"), 1);
    }

    /// A `--mcp-config` server needs a pin like a project one, and an entry in the project file
    /// that shadows a user entry is judged by the scope that runs, not by the one it hides.
    #[test]
    fn a_shadowed_user_entry_is_judged_by_the_scope_in_effect() {
        let rig = Rig::new("catalog-shadow");
        rig.write_user(r#"{"mcpServers": {"shared": {"command": "user-bin"}}}"#);
        write_project(
            &rig,
            r#"{"mcpServers": {"shared": {"command": "project-bin"}}}"#,
        );
        let ops = Arc::new(FakeOps::new(vec![ready_entry("shared", &["x"])]));
        let (live, _store) = started(&rig, &ops);
        wait_until_warm(&live);
        assert_eq!(
            ops.calls_for("shared"),
            0,
            "the project entry is in effect, and nobody approved it"
        );
        assert!(block_of(&live).contains("- shared: not started (this project's .mcp.json"));
    }

    /// A failure is recorded as one line, and retried only by the next `session/create` — not by
    /// asking for the catalog, not by starting a turn.
    #[test]
    fn a_failed_warm_up_is_retried_only_at_the_next_session_create() {
        let rig = Rig::new("catalog-retry");
        rig.write_user(&resolvable_config_of("alpha"));
        let ops = Arc::new(FakeOps::new(vec![failed_entry(
            "alpha",
            McpStatus::Unreachable {
                detail: "failed to start \"npx\": No such file or directory".to_string(),
            },
        )]));
        let (live, _store) = started(&rig, &ops);
        wait_until_warm(&live);

        assert_eq!(ops.calls_for("alpha"), 1);
        assert!(
            block_of(&live).contains(
                "- alpha: unavailable (failed to start \"npx\": No such file or directory).\n"
            ),
            "{}",
            block_of(&live)
        );
        for _ in 0..3 {
            let _ = live.catalog();
            let _ = live.current();
        }
        assert_eq!(
            ops.calls_for("alpha"),
            1,
            "nothing but session/create retries"
        );

        ops.set(ready_entry("alpha", &["search"]));
        live.warm_up();
        wait_until_warm(&live);
        assert_eq!(ops.calls_for("alpha"), 2);
        assert!(block_of(&live).contains("- alpha/search(): the search tool\n"));

        live.warm_up();
        wait_until_warm(&live);
        assert_eq!(
            ops.calls_for("alpha"),
            2,
            "an answered server is not asked again"
        );
    }

    /// The catalog is rendered from what is there: a server whose first listing has not landed is
    /// `starting`, and asking for the block does not wait for it.
    #[test]
    fn the_catalog_never_waits_for_a_server_that_is_still_starting() {
        let rig = Rig::new("catalog-never-waits");
        rig.write_user(&resolvable_config_of("alpha"));
        let ops = Arc::new(FakeOps::new(vec![ready_entry("alpha", &["search"])]));
        let release = ops.gate();
        let (live, _store) = started(&rig, &ops);

        // The warm-up thread is inside the pool, held there. `catalog` still answers.
        assert!(block_of(&live).contains("- alpha: starting; mcp_search lists its tools.\n"));
        release.send(()).expect("release the pool");
        wait_until_warm(&live);
        assert!(block_of(&live).contains("- alpha/search(): the search tool\n"));
    }

    /// A server whose configuration does not resolve has nothing to start: the catalog gives the
    /// loader's own reason and no server is asked.
    #[test]
    fn a_disabled_server_is_unavailable_with_the_loaders_reason_and_never_asked() {
        let rig = Rig::new("catalog-disabled");
        rig.write_user(&config_of(&["bad"]));
        let ops = Arc::new(FakeOps::new(vec![]));
        let (live, _store) = started(&rig, &ops);
        wait_until_warm(&live);

        assert!(ops.called().is_empty());
        let block = block_of(&live);
        assert!(
            block.contains(
                "- bad: unavailable (environment variable \"UNSET_MCP_LIVE_TEST\" is not set \
                 and has no `:-default`).\n"
            ),
            "{block}"
        );
    }

    /// No server configured, no message — before any server, and after the last one is removed.
    #[test]
    fn no_servers_means_no_catalog() {
        let rig = Rig::new("catalog-none");
        let live = McpLive::new(rig.source(), Some(rig.store()), None);
        assert_eq!(live.catalog(), None);

        rig.write_user(&config_of(&["late"]));
        assert!(
            live.catalog()
                .is_some_and(|block| block.contains("- late: unavailable ("))
        );

        rig.write_user(r#"{"mcpServers": {}}"#);
        assert_eq!(live.catalog(), None, "the last server was removed");
    }

    /// What a turn's own `mcp_search` fetched is kept — when the turn ran against the pool in
    /// force — failures included, and a pool a reload replaced is not listened to.
    #[test]
    fn the_rosters_a_turn_fetched_are_recorded_when_its_pool_is_still_the_one_in_force() {
        let rig = Rig::new("catalog-observed");
        rig.write_user(&resolvable_config_of("alpha"));
        let ops = Arc::new(FakeOps::new(vec![ready_entry("alpha", &["old"])]));
        let (live, _store) = started(&rig, &ops);
        wait_until_warm(&live);
        let in_force = live.current().bundle.expect("a bundle").ops;

        live.observed(&in_force, &[ready_entry("alpha", &["fresh"])]);
        let block = block_of(&live);
        assert!(
            block.contains("- alpha/fresh(): the fresh tool\n"),
            "{block}"
        );
        assert!(!block.contains("alpha/old"), "{block}");

        live.observed(
            &in_force,
            &[failed_entry(
                "alpha",
                McpStatus::Timeout {
                    stage: McpStage::ListTools,
                },
            )],
        );
        assert!(block_of(&live).contains("- alpha: unavailable (timed out at list_tools).\n"));

        // A turn that ran against some other pool (a reload replaced it) records nothing, and a
        // server this configuration does not define is not invented.
        let other: Arc<dyn McpOperations> = Arc::new(FakeOps::new(vec![]));
        live.observed(&other, &[ready_entry("alpha", &["stale"])]);
        live.observed(&in_force, &[ready_entry("nobody", &["ghost"])]);
        let block = block_of(&live);
        assert!(
            !block.contains("stale") && !block.contains("ghost"),
            "{block}"
        );
    }

    /// A reload keeps nothing from the pool it replaced that it cannot vouch for: the new pool is
    /// warmed for every trusted server, and until it answers the catalog shows what IT said.
    #[test]
    fn a_reload_warms_the_new_pool_instead_of_trusting_the_old_ones_lists() {
        let rig = Rig::new("catalog-reload");
        rig.write_user(
            r#"{"mcpServers": {"alpha": {"command": "mcp-live-test-no-such-binary"}, "beta": {"command": "mcp-live-test-no-such-binary"}}}"#,
        );
        let ops = Arc::new(FakeOps::new(vec![
            ready_entry("alpha", &["one"]),
            ready_entry("beta", &["two"]),
        ]));
        let (live, _store) = started(&rig, &ops);
        wait_until_warm(&live);
        assert!(block_of(&live).contains("- alpha/one(): the one tool\n"));

        // An edit to alpha's arguments, beta untouched: a reload, whose pool is a real one over a
        // command that does not exist.
        rig.write_user(
            r#"{"mcpServers": {"alpha": {"command": "mcp-live-test-no-such-binary", "args": ["--changed"]}, "beta": {"command": "mcp-live-test-no-such-binary"}}}"#,
        );
        let _ = live.current();
        wait_until_warm(&live);

        let block = block_of(&live);
        assert!(
            block.contains("- alpha: unavailable (failed to start"),
            "{block}"
        );
        assert!(
            block.contains("- beta: unavailable (failed to start"),
            "{block}"
        );
        assert_eq!(
            ops.called().len(),
            2,
            "the replaced pool is asked no more: one startup call per server, and that is all"
        );
    }
}
