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

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use hephaestus_mcp::config::{Config, Snapshot};
use hephaestus_mcp::pool::Pool;

use crate::mcp_ops::McpAdapter;
use crate::mcp_pins::{PinStore, PinStoreError};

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
    pub(crate) fn new(
        source: Arc<McpSource>,
        pins: Option<Arc<PinStore>>,
        startup: Option<McpBundle>,
    ) -> Self {
        let baseline = source.baseline.clone();
        McpLive {
            source,
            pins,
            state: Mutex::new(LiveState {
                bundle: startup,
                seen: baseline.clone(),
                loaded: baseline,
                warned_no_store: false,
            }),
        }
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use hephaestus_core::McpApproval;
    use hephaestus_core::McpApprovals;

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
}
