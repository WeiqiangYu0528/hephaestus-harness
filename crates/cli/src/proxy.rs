//! The daemon's proxy source (webfetch.md §5.8): where a fetch's proxy configuration comes from.
//!
//! The ruling (the user's, 2026-10-02): a fetch reads `HTTPS_PROXY`, and when that is unset it
//! falls back to the macOS system proxy, because the Mac app, opened from the Dock, does not see
//! `~/.zshrc`. The fetch crate defines the plain types and the [`ProxySource`] trait (webfetch.md
//! §5.8, "The seam"); `server` re-exports them, so this crate names them through
//! `hephaestus_server` and needs no `fetch` edge (webfetch.md §7.5). This module is the one
//! implementation of the trait and the one place the variables and `scutil` are read
//! (webfetch-plan.md Global Constraint 19).
//!
//! Three pure pieces and one that does IO:
//! - [`ProxyEnv`]: the variables, read once at daemon start over an injected lookup (this crate's
//!   tests cannot set variables: `std::env::set_var` is `unsafe` and the crate forbids it).
//! - [`SystemProxy`] and [`parse_scutil_proxy`]: what `scutil --proxy` printed, read from the
//!   outer dictionary's own keys only.
//! - [`compose`]: the variable, else the system entry, else direct; the unusable cases; the
//!   bypass union.
//! - [`DaemonProxy`]: the production source. On macOS it runs `/usr/sbin/scutil --proxy` once per
//!   call, only when a scheme's variable is unset, and never past the call's deadline.
//!
//! **Nothing here prints a credential.** A proxy URL may carry `user:secret@`; [`ProxyEnv`] has no
//! `Debug`, [`ProxyEnv::startup_notice`] names a variable and never its value, and the fetch crate
//! shows an endpoint as `host:port` plus its source.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Instant;

use hephaestus_server::{ProxyEndpoint, ProxySettings, ProxySource, SchemeProxy};

/// `scutil`, by absolute path, so that nothing a user's `$PATH` holds can decide which program
/// runs in the daemon.
// PROVENANCE: webfetch.md §5.8 ("`scutil` runs by absolute path"); the path and the 4.2 ms median
// cost of one run (n = 20) were measured on the maintainer's Mac, 2026-10-02.
const SCUTIL: &str = "/usr/sbin/scutil";

/// How the system proxy is named in a route and in an error.
// PROVENANCE: webfetch.md §5.8 ("Sources are named: `HTTPS_PROXY`, `https_proxy`, …,
// `macOS system proxy`").
const SYSTEM_SOURCE: &str = "macOS system proxy";

/// The proxy variables, read once at daemon start (webfetch.md §5.8). Pure over `get`.
///
/// Each field keeps the spelling that was set (`HTTPS_PROXY` or `https_proxy`) beside its trimmed
/// value, so a route can name its source. **No `Debug`**: a value may carry credentials
/// (`http://user:secret@proxy:8080`), and the one type that redacts them is the fetch crate's
/// `ProxyEndpoint`.
pub struct ProxyEnv {
    https: Option<(&'static str, String)>,
    http: Option<(&'static str, String)>,
    no_proxy: Option<(&'static str, String)>,
    /// Only the spelling: `ALL_PROXY` is noted and never read (webfetch.md §5.8), so its value is
    /// not kept.
    all_proxy: Option<&'static str>,
}

impl ProxyEnv {
    /// `HTTPS_PROXY` then `https_proxy`; `HTTP_PROXY` then `http_proxy`; `NO_PROXY` then
    /// `no_proxy`. A value is trimmed, and one that is empty after trimming counts as unset, so
    /// an empty `HTTPS_PROXY` falls through to `https_proxy`. `ALL_PROXY`/`all_proxy` are only
    /// noted.
    pub fn read(get: &dyn Fn(&str) -> Option<String>) -> ProxyEnv {
        ProxyEnv {
            https: first_set(get, ["HTTPS_PROXY", "https_proxy"]),
            http: first_set(get, ["HTTP_PROXY", "http_proxy"]),
            no_proxy: first_set(get, ["NO_PROXY", "no_proxy"]),
            all_proxy: first_set(get, ["ALL_PROXY", "all_proxy"]).map(|(name, _value)| name),
        }
    }

    /// The one start-up line when `ALL_PROXY` is set: webfetch ignores it (webfetch.md §5.8).
    /// Names the variable as spelled and never its value.
    pub fn startup_notice(&self) -> Option<String> {
        let name = self.all_proxy?;
        Some(format!(
            "{name} is set, and webfetch ignores it; set HTTPS_PROXY and HTTP_PROXY to send \
             fetches through a proxy"
        ))
    }

    /// Whether a scheme's variable is unset, so that the system proxy is needed at all.
    fn needs_system(&self) -> bool {
        self.https.is_none() || self.http.is_none()
    }
}

/// The first of `names` (uppercase first, `ureq`'s own order: `ureq-3.4.0/src/proxy.rs:223-230`)
/// that holds a non-empty value once trimmed, with the spelling that held it.
fn first_set(
    get: &dyn Fn(&str) -> Option<String>,
    names: [&'static str; 2],
) -> Option<(&'static str, String)> {
    names.into_iter().find_map(|name| {
        let value = get(name)?;
        let value = value.trim();
        (!value.is_empty()).then(|| (name, value.to_string()))
    })
}

/// What `scutil --proxy` printed (webfetch.md §5.8): the outer dictionary's own keys and nothing
/// else. [`parse_scutil_proxy`] builds it and [`compose`] reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemProxy {
    /// `HTTPProxy`:`HTTPPort`, when `HTTPEnable : 1` and both keys are usable.
    http: Option<(String, u16)>,
    /// `HTTPSProxy`:`HTTPSPort`, when `HTTPSEnable : 1` and both keys are usable.
    https: Option<(String, u16)>,
    /// `SOCKSProxy`:`SOCKSPort`, when `SOCKSEnable : 1` and both keys are usable.
    socks: Option<(String, u16)>,
    /// The keys an enabled entry lacked (`HTTPSPort`, `SOCKSProxy`, …): no value, or a port that
    /// is not 1 to 65535.
    incomplete: Vec<&'static str>,
    /// `ProxyAutoConfigEnable : 1`.
    pac: bool,
    /// `ProxyAutoDiscoveryEnable : 1`.
    auto_discovery: bool,
    /// The outer `ExceptionsList`, one element per entry, verbatim.
    exceptions: Vec<String>,
    /// `ExcludeSimpleHostnames : 1`.
    exclude_simple: bool,
}

/// Reads `scutil --proxy`'s output (webfetch.md §5.8). Pure.
///
/// Only the outer dictionary's own keys are read: `HTTPEnable`, `HTTPProxy`, `HTTPPort`,
/// `HTTPSEnable`, `HTTPSProxy`, `HTTPSPort`, `SOCKSEnable`, `SOCKSProxy`, `SOCKSPort`,
/// `ProxyAutoConfigEnable`, `ProxyAutoDiscoveryEnable`, `ExcludeSimpleHostnames` and the
/// `ExceptionsList` array. A nested dictionary (`__SCOPED__`, which holds per-interface
/// settings) is skipped whole. An enabled entry with no host or no usable port is recorded in
/// `incomplete`. Output with no outer `<dictionary> {`, or that ends inside it, is an error.
pub fn parse_scutil_proxy(text: &str) -> Result<SystemProxy, String> {
    let mut lines = text.lines().map(str::trim);
    if !lines.any(|line| line == "<dictionary> {") {
        return Err(format!("{SCUTIL} --proxy printed no settings dictionary"));
    }
    // From here the cursor is inside the outer dictionary. Depth 1 is its own level; anything
    // deeper is a nested container, which the depth count alone skips: its keys never reach
    // `keys`, and a nested `ExceptionsList` is never mistaken for the outer one.
    let mut depth = 1usize;
    let mut in_exceptions = false;
    let mut closed = false;
    let mut keys: BTreeMap<&str, &str> = BTreeMap::new();
    let mut exceptions = Vec::new();
    for line in lines {
        if line == "}" {
            depth -= 1;
            match depth {
                0 => {
                    closed = true;
                    break;
                }
                1 => in_exceptions = false,
                _ => {}
            }
        } else if line.ends_with('{') {
            let key = line.split_once(':').map(|(key, _opening)| key.trim());
            if depth == 1 && key == Some("ExceptionsList") {
                in_exceptions = true;
            }
            depth += 1;
        } else if let Some((key, value)) = line.split_once(':') {
            // Only the first `:` splits a line, so a value keeps its own (`::1`, `fe80::/10`).
            let (key, value) = (key.trim(), value.trim());
            if depth == 1 {
                keys.insert(key, value);
            } else if depth == 2 && in_exceptions && !value.is_empty() {
                exceptions.push(value.to_string());
            }
        }
    }
    if !closed {
        return Err(format!(
            "{SCUTIL} --proxy's settings dictionary ended before its closing brace"
        ));
    }
    let enabled = |key: &str| keys.get(key) == Some(&"1");
    let mut incomplete = Vec::new();
    let http = read_entry(&keys, &HTTP_KEYS, &mut incomplete);
    let https = read_entry(&keys, &HTTPS_KEYS, &mut incomplete);
    let socks = read_entry(&keys, &SOCKS_KEYS, &mut incomplete);
    Ok(SystemProxy {
        http,
        https,
        socks,
        incomplete,
        pac: enabled("ProxyAutoConfigEnable"),
        auto_discovery: enabled("ProxyAutoDiscoveryEnable"),
        exceptions,
        exclude_simple: enabled("ExcludeSimpleHostnames"),
    })
}

/// The three keys that make one scheme's entry in `scutil`'s output.
struct EntryKeys {
    enable: &'static str,
    host: &'static str,
    port: &'static str,
}

// PROVENANCE: the key names are webfetch.md §5.8's list ("Reading `scutil`'s output"), as the
// 2026-10-02 fixture prints them.
const HTTP_KEYS: EntryKeys = EntryKeys {
    enable: "HTTPEnable",
    host: "HTTPProxy",
    port: "HTTPPort",
};
const HTTPS_KEYS: EntryKeys = EntryKeys {
    enable: "HTTPSEnable",
    host: "HTTPSProxy",
    port: "HTTPSPort",
};
const SOCKS_KEYS: EntryKeys = EntryKeys {
    enable: "SOCKSEnable",
    host: "SOCKSProxy",
    port: "SOCKSPort",
};

/// One scheme's entry: `None` when it is not enabled, and also when it is enabled but lacks a
/// host or a usable port, in which case the missing keys are pushed onto `incomplete`.
fn read_entry(
    keys: &BTreeMap<&str, &str>,
    entry: &EntryKeys,
    incomplete: &mut Vec<&'static str>,
) -> Option<(String, u16)> {
    if keys.get(entry.enable) != Some(&"1") {
        return None;
    }
    let host = keys
        .get(entry.host)
        .copied()
        .filter(|host| !host.is_empty());
    let port = keys
        .get(entry.port)
        .and_then(|port| port.parse::<u16>().ok())
        .filter(|port| *port != 0);
    match (host, port) {
        (Some(host), Some(port)) => Some((host.to_string(), port)),
        (host, port) => {
            if host.is_none() {
                incomplete.push(entry.host);
            }
            if port.is_none() {
                incomplete.push(entry.port);
            }
            None
        }
    }
}

impl SystemProxy {
    /// What the system enables that webfetch cannot use, as a sentence names it: SOCKS (with its
    /// address when it has one), a PAC file (a JavaScript program, which this tool runs none
    /// of), automatic discovery.
    fn unsupported(&self) -> Vec<String> {
        let mut found = Vec::new();
        match &self.socks {
            Some((host, port)) => found.push(format!("SOCKS ({})", authority(host, *port))),
            None if self.incomplete.iter().any(|key| key.starts_with("SOCKS")) => {
                found.push("SOCKS".to_string());
            }
            None => {}
        }
        if self.pac {
            found.push("a PAC file".to_string());
        }
        if self.auto_discovery {
            found.push("automatic proxy discovery".to_string());
        }
        found
    }
}

/// `host:port`, with an IPv6 literal bracketed so the value stays unambiguous.
fn authority(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// The route each scheme takes, and the bypass list (webfetch.md §5.8's table). Pure.
///
/// Per scheme: its variable if set; else, when `system` is `Some(Ok(_))`, the system's enabled
/// entry for that scheme; an entry that is enabled but incomplete, or no entry while SOCKS, a PAC
/// file or auto-discovery is enabled, is `Unusable` with a sentence naming what was found and the
/// fix; `Some(Err(e))` makes a scheme that needed the system `Unusable` with `e`; otherwise
/// `Direct`. The bypass list is `NO_PROXY`'s entries plus, when the system proxy was read, its
/// `ExceptionsList`; `bypass_simple_hostnames` is its `ExcludeSimpleHostnames`.
///
/// `system` is `None` when it was not needed (both variables set) or does not exist (not macOS),
/// `Some(Err)` when reading it failed.
pub fn compose(env: &ProxyEnv, system: Option<Result<SystemProxy, String>>) -> ProxySettings {
    // `NO_PROXY`'s entries, then the system's; the fetch crate trims, lowercases and matches them.
    let mut bypass: Vec<String> = env
        .no_proxy
        .iter()
        .flat_map(|(_name, value)| value.split(','))
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_string)
        .collect();
    let mut bypass_simple_hostnames = false;
    if let Some(Ok(read)) = &system {
        bypass.extend(read.exceptions.iter().cloned());
        bypass_simple_hostnames = read.exclude_simple;
    }
    ProxySettings {
        https: scheme_proxy(Scheme::Https, env.https.as_ref(), system.as_ref()),
        http: scheme_proxy(Scheme::Http, env.http.as_ref(), system.as_ref()),
        bypass,
        bypass_simple_hostnames,
    }
}

/// The two URL schemes a hop can have, and what each means in the system proxy.
#[derive(Clone, Copy)]
enum Scheme {
    Https,
    Http,
}

impl Scheme {
    /// The variable that names this scheme's proxy: the way out of every unusable case, since a
    /// variable always wins over the system proxy.
    fn variable(self) -> &'static str {
        match self {
            Scheme::Https => "HTTPS_PROXY",
            Scheme::Http => "HTTP_PROXY",
        }
    }

    /// What the system's settings call this scheme's proxy.
    fn label(self) -> &'static str {
        match self {
            Scheme::Https => "HTTPS",
            Scheme::Http => "HTTP",
        }
    }

    /// The keys of this scheme's entry in the system's settings.
    fn keys(self) -> &'static EntryKeys {
        match self {
            Scheme::Https => &HTTPS_KEYS,
            Scheme::Http => &HTTP_KEYS,
        }
    }

    /// The system's entry for this scheme, when it is enabled and complete.
    fn entry(self, system: &SystemProxy) -> Option<&(String, u16)> {
        match self {
            Scheme::Https => system.https.as_ref(),
            Scheme::Http => system.http.as_ref(),
        }
    }
}

/// One scheme's route: its variable if set, else what the system answered, else direct.
/// `system` is `None` when it was not read (not needed, or not macOS).
fn scheme_proxy(
    scheme: Scheme,
    variable: Option<&(&'static str, String)>,
    system: Option<&Result<SystemProxy, String>>,
) -> SchemeProxy {
    match (variable, system) {
        // Whether the value is a proxy this tool can use is the fetch crate's to say (it reads
        // the URL, once): the value goes through as written, named by the spelling that was set.
        (Some((name, value)), _) => SchemeProxy::Via(ProxyEndpoint {
            url: value.clone(),
            source: (*name).to_string(),
        }),
        (None, Some(Ok(read))) => from_system(scheme, read),
        (None, Some(Err(error))) => SchemeProxy::Unusable {
            source: SYSTEM_SOURCE.to_string(),
            reason: format!("{error}; set {} to an HTTP proxy", scheme.variable()),
        },
        (None, None) => SchemeProxy::Direct,
    }
}

/// A scheme with no variable, over what `scutil` printed (webfetch.md §5.8's table): the enabled
/// entry; or, when the entry is enabled but incomplete, or absent while SOCKS, a PAC file or
/// auto-discovery is enabled, `Unusable` with a sentence that names what was found and the fix —
/// none of it becomes a silent direct connection; or `Direct`.
fn from_system(scheme: Scheme, system: &SystemProxy) -> SchemeProxy {
    if let Some((host, port)) = scheme.entry(system) {
        return SchemeProxy::Via(ProxyEndpoint {
            url: authority(host, *port),
            source: SYSTEM_SOURCE.to_string(),
        });
    }
    let unusable = |reason: String| SchemeProxy::Unusable {
        source: SYSTEM_SOURCE.to_string(),
        reason,
    };
    let keys = scheme.keys();
    let missing: Vec<&str> = system
        .incomplete
        .iter()
        .copied()
        .filter(|key| *key == keys.host || *key == keys.port)
        .collect();
    if !missing.is_empty() {
        return unusable(format!(
            "the macOS system proxy enables the {} proxy but has no usable {}, so webfetch \
             cannot use it; set {} to an HTTP proxy",
            scheme.label(),
            missing.join(" and "),
            scheme.variable()
        ));
    }
    let found = system.unsupported();
    if found.is_empty() {
        return SchemeProxy::Direct;
    }
    let lead = if system.http.is_some() || system.https.is_some() {
        format!("has no {} proxy and enables", scheme.label())
    } else {
        "enables only".to_string()
    };
    unusable(format!(
        "the macOS system proxy {lead} {}, which webfetch cannot use; set {} to an HTTP proxy",
        found.join(", "),
        scheme.variable()
    ))
}

/// The production [`ProxySource`]: the variables, read once at daemon start, and, on macOS, the
/// system proxy, read on every call that needs it (webfetch.md §5.8). The system proxy is not a
/// snapshot because a VPN sets it when it connects: a daemon started before the VPN would fetch
/// direct for its whole life, and one started before a disconnect would keep naming a dead
/// listener.
pub struct DaemonProxy {
    env: ProxyEnv,
}

impl DaemonProxy {
    /// A source over `env`, which `server_for` reads once at start.
    pub fn new(env: ProxyEnv) -> DaemonProxy {
        DaemonProxy { env }
    }

    /// [`ProxySource::settings`] with its two outside facts injected: whether this platform has a
    /// system proxy to read, and how to read it. `read` is called at most once, and only when a
    /// scheme's variable is unset.
    fn settings_with(
        &self,
        deadline: Instant,
        has_system_proxy: bool,
        read: &dyn Fn(Instant) -> Result<SystemProxy, String>,
    ) -> ProxySettings {
        let system = (has_system_proxy && self.env.needs_system()).then(|| read(deadline));
        compose(&self.env, system)
    }
}

impl ProxySource for DaemonProxy {
    fn settings(&self, deadline: Instant) -> ProxySettings {
        self.settings_with(deadline, cfg!(target_os = "macos"), &read_system_proxy)
    }
}

/// Runs `scutil --proxy` within `deadline` and parses it.
fn read_system_proxy(deadline: Instant) -> Result<SystemProxy, String> {
    run_bounded(Path::new(SCUTIL), &["--proxy"], deadline)
        .and_then(|text| parse_scutil_proxy(&text))
        .map_err(|error| format!("could not read the macOS system proxy: {error}"))
}

/// Runs `program args` with stdin and stderr closed and stdout piped, and returns what it
/// printed, never waiting past `deadline`: a reader thread and `recv_timeout` (webfetch-plan.md
/// Global Constraint 1's resolve pattern), and a child that outlives the deadline is killed and
/// reaped.
fn run_bounded(program: &Path, args: &[&str], deadline: Instant) -> Result<String, String> {
    let shown = std::iter::once(program.display().to_string())
        .chain(args.iter().map(|arg| arg.to_string()))
        .collect::<Vec<_>>()
        .join(" ");
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("could not run {shown}: {error}"))?;
    let Some(mut stdout) = child.stdout.take() else {
        // `Stdio::piped()` was asked for, so this cannot happen; fail closed all the same.
        reap(&mut child);
        return Err(format!("could not read the output of {shown}"));
    };
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = stdout.read_to_end(&mut bytes).map(|_count| bytes);
        // The receiver is gone when the call gave up; the pipe closes when the child is killed,
        // which is what ends this thread.
        let _ = sender.send(read);
    });
    let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        // On macOS even /usr/bin/false can close stdout before its exit
        // status is ready. Poll only after EOF, leaving the original call
        // deadline intact. A 1 ms sleep avoids spinning on an early close.
        Ok(Ok(bytes)) => loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break Ok(text(bytes)),
                Ok(Some(status)) => break Err(format!("{shown} failed ({status})")),
                Ok(None) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        reap(&mut child);
                        break Err(format!("{shown} did not finish before the call's deadline"));
                    }
                    thread::sleep(remaining.min(std::time::Duration::from_millis(1)));
                }
                Err(error) => {
                    reap(&mut child);
                    break Err(format!(
                        "could not determine the status of {shown}: {error}"
                    ));
                }
            }
        },
        Ok(Err(error)) => {
            reap(&mut child);
            Err(format!("could not read the output of {shown}: {error}"))
        }
        Err(RecvTimeoutError::Timeout) => {
            reap(&mut child);
            Err(format!("{shown} did not finish before the call's deadline"))
        }
        Err(RecvTimeoutError::Disconnected) => {
            reap(&mut child);
            Err(format!("could not read the output of {shown}"))
        }
    }
}

/// Kills `child` and collects it, so none is left running or as a zombie. `kill` fails only for
/// a child that has already exited, and `wait` then collects that one.
fn reap(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::time::Duration;

    /// webfetch.md §5.8's fixture, verbatim: what `scutil --proxy` printed on the maintainer's
    /// Mac, 2026-10-02.
    const FIXTURE: &str = "\
<dictionary> {
  ExceptionsList : <array> {
    0 : 192.168.0.0/16
    1 : 10.0.0.0/8
    2 : 172.16.0.0/12
    3 : 127.0.0.1
    4 : localhost
    5 : *.local
  }
  HTTPEnable : 1
  HTTPPort : 9090
  HTTPProxy : 127.0.0.1
  HTTPSEnable : 1
  HTTPSPort : 9090
  HTTPSProxy : 127.0.0.1
  ProxyAutoConfigEnable : 0
  SOCKSEnable : 1
  SOCKSPort : 9091
  SOCKSProxy : 127.0.0.1
}
";

    /// The six exceptions of the fixture, in its order.
    fn six_exceptions() -> Vec<String> {
        [
            "192.168.0.0/16",
            "10.0.0.0/8",
            "172.16.0.0/12",
            "127.0.0.1",
            "localhost",
            "*.local",
        ]
        .map(String::from)
        .to_vec()
    }

    fn endpoint(host: &str, port: u16) -> Option<(String, u16)> {
        Some((host.to_string(), port))
    }

    fn parsed(text: &str) -> SystemProxy {
        parse_scutil_proxy(text).unwrap_or_else(|e| panic!("must parse: {e}\n{text}"))
    }

    /// A `BTreeMap`-backed environment lookup: the injected `get` (no `set_var`).
    fn env_of(pairs: &[(&str, &str)]) -> ProxyEnv {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        ProxyEnv::read(&|key| map.get(key).cloned())
    }

    fn via(url: &str, source: &str) -> SchemeProxy {
        SchemeProxy::Via(ProxyEndpoint {
            url: url.to_string(),
            source: source.to_string(),
        })
    }

    /// `(source, reason)` of an `Unusable`, or a panic naming what it was instead.
    fn unusable(proxy: &SchemeProxy) -> (&str, &str) {
        match proxy {
            SchemeProxy::Unusable { source, reason } => (source, reason),
            other => panic!("expected Unusable, got {other:?}"),
        }
    }

    fn far() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }

    // ---- parse_scutil_proxy (webfetch.md §11 Layer 1f) -----------------------------------

    /// The 2026-10-02 fixture, verbatim: HTTP and HTTPS at `127.0.0.1:9090`, SOCKS at
    /// `127.0.0.1:9091`, the six exceptions, `ExcludeSimpleHostnames` false.
    #[test]
    fn parse_reads_the_measured_fixture_verbatim() {
        let system = parsed(FIXTURE);
        assert_eq!(system.http, endpoint("127.0.0.1", 9090));
        assert_eq!(system.https, endpoint("127.0.0.1", 9090));
        assert_eq!(system.socks, endpoint("127.0.0.1", 9091));
        assert!(system.incomplete.is_empty());
        assert!(!system.pac);
        assert!(!system.auto_discovery);
        assert_eq!(system.exceptions, six_exceptions());
        assert!(!system.exclude_simple);
    }

    /// Everything off: nothing enabled means nothing read, even where a disabled entry still
    /// carries a host and a port.
    #[test]
    fn parse_everything_off_is_the_empty_reading() {
        let off = "\
<dictionary> {
  HTTPEnable : 0
  HTTPPort : 9090
  HTTPProxy : 127.0.0.1
  HTTPSEnable : 0
  ProxyAutoConfigEnable : 0
  SOCKSEnable : 0
  SOCKSPort : 9091
  SOCKSProxy : 127.0.0.1
}
";
        assert_eq!(parsed(off), SystemProxy::default());
    }

    #[test]
    fn parse_https_only() {
        let text = "\
<dictionary> {
  HTTPEnable : 0
  HTTPSEnable : 1
  HTTPSPort : 8443
  HTTPSProxy : secure.example
}
";
        let system = parsed(text);
        assert_eq!(system.https, endpoint("secure.example", 8443));
        assert_eq!(system.http, None);
        assert_eq!(system.socks, None);
        assert!(system.incomplete.is_empty());
    }

    #[test]
    fn parse_socks_only() {
        let text = "\
<dictionary> {
  SOCKSEnable : 1
  SOCKSPort : 9091
  SOCKSProxy : 127.0.0.1
}
";
        let system = parsed(text);
        assert_eq!(system.socks, endpoint("127.0.0.1", 9091));
        assert_eq!(system.http, None);
        assert_eq!(system.https, None);
    }

    /// A PAC file and auto-discovery are noted, not followed: the PAC's URL key is not read.
    #[test]
    fn parse_pac_file_and_auto_discovery() {
        let text = "\
<dictionary> {
  ProxyAutoConfigEnable : 1
  ProxyAutoConfigURLString : http://127.0.0.1:1234/proxy.pac
  ProxyAutoDiscoveryEnable : 1
}
";
        let system = parsed(text);
        assert!(system.pac);
        assert!(system.auto_discovery);
        assert_eq!(system.http, None);
        assert_eq!(system.https, None);
        assert_eq!(system.socks, None);
    }

    #[test]
    fn parse_exclude_simple_hostnames() {
        let text = "\
<dictionary> {
  ExcludeSimpleHostnames : 1
}
";
        assert!(parsed(text).exclude_simple);
        let text = "\
<dictionary> {
  ExcludeSimpleHostnames : 0
}
";
        assert!(!parsed(text).exclude_simple);
    }

    /// A `__SCOPED__` block, two levels deep and with an `ExceptionsList` of its own, sits among
    /// the outer keys. None of its values may reach the outer reading, and the outer keys after
    /// it still parse (the depth comes back to the outer level).
    #[test]
    fn parse_skips_a_scoped_block_whole() {
        let text = "\
<dictionary> {
  ExceptionsList : <array> {
    0 : outer.example
  }
  HTTPEnable : 0
  HTTPSEnable : 1
  HTTPSPort : 9090
  HTTPSProxy : 127.0.0.1
  __SCOPED__ : <dictionary> {
    en0 : <dictionary> {
      ExceptionsList : <array> {
        0 : leaked.example
      }
      ExcludeSimpleHostnames : 1
      HTTPEnable : 1
      HTTPPort : 1
      HTTPProxy : 10.9.9.9
      HTTPSEnable : 0
      ProxyAutoConfigEnable : 1
      ProxyAutoDiscoveryEnable : 1
      SOCKSEnable : 1
      SOCKSPort : 2
      SOCKSProxy : 10.8.8.8
    }
  }
  SOCKSEnable : 0
}
";
        let system = parsed(text);
        assert_eq!(system.https, endpoint("127.0.0.1", 9090));
        assert_eq!(system.http, None, "the scoped HTTPEnable must not leak");
        assert_eq!(system.socks, None, "the scoped SOCKS must not leak");
        assert!(!system.pac, "the scoped PAC must not leak");
        assert!(!system.auto_discovery);
        assert!(!system.exclude_simple);
        assert_eq!(system.exceptions, vec!["outer.example".to_string()]);
        assert!(system.incomplete.is_empty());
    }

    /// An enabled entry with no port is `incomplete`, naming the key; so is one with no host,
    /// and a port that is not a port.
    #[test]
    fn parse_records_an_enabled_entry_with_no_port_as_incomplete() {
        let no_port = "\
<dictionary> {
  HTTPSEnable : 1
  HTTPSProxy : 127.0.0.1
}
";
        let system = parsed(no_port);
        assert_eq!(system.https, None);
        assert_eq!(system.incomplete, vec!["HTTPSPort"]);

        let no_host = "\
<dictionary> {
  HTTPEnable : 1
  HTTPPort : 8080
}
";
        let system = parsed(no_host);
        assert_eq!(system.http, None);
        assert_eq!(system.incomplete, vec!["HTTPProxy"]);

        let neither = "\
<dictionary> {
  SOCKSEnable : 1
}
";
        assert_eq!(parsed(neither).incomplete, vec!["SOCKSProxy", "SOCKSPort"]);

        for bad_port in ["abc", "0", "70000", ""] {
            let text = format!(
                "<dictionary> {{\n  HTTPSEnable : 1\n  HTTPSPort : {bad_port}\n  HTTPSProxy : h\n}}\n"
            );
            let system = parsed(&text);
            assert_eq!(system.https, None, "port {bad_port:?} is not usable");
            assert_eq!(system.incomplete, vec!["HTTPSPort"], "port {bad_port:?}");
        }
    }

    /// A dictionary with nothing in it is a reading, not an error: nothing is enabled.
    #[test]
    fn parse_an_empty_dictionary_is_the_empty_reading() {
        assert_eq!(parsed("<dictionary> {\n}\n"), SystemProxy::default());
    }

    /// No outer `<dictionary> {` is an error, whatever else the text holds; so is a dictionary
    /// that never closes (a cut-off reading must not pass as a complete one).
    #[test]
    fn parse_without_a_dictionary_is_an_error() {
        for text in ["", "  \n\n", "hello", "<array> {\n}\n", "HTTPEnable : 1\n"] {
            let error = parse_scutil_proxy(text).expect_err(text);
            assert!(error.contains("dictionary"), "{error}");
        }
        let cut_off = "<dictionary> {\n  HTTPEnable : 1\n  HTTPPort : 9090\n";
        let error = parse_scutil_proxy(cut_off).expect_err("an unterminated dictionary");
        assert!(error.contains("dictionary"), "{error}");
    }

    /// An exception entry keeps its colons: only the first `:` of a line splits it.
    #[test]
    fn parse_keeps_ipv6_exceptions_whole() {
        let text = "\
<dictionary> {
  ExceptionsList : <array> {
    0 : fe80::/10
    1 : ::1
    2 : *.local
  }
}
";
        assert_eq!(
            parsed(text).exceptions,
            ["fe80::/10", "::1", "*.local"].map(String::from).to_vec()
        );
    }

    // ---- ProxyEnv (webfetch.md §5.8: "Uppercase before lowercase") -----------------------

    #[test]
    fn env_reads_the_uppercase_spellings_trimmed() {
        let env = env_of(&[
            ("HTTPS_PROXY", "  http://a:1 \n"),
            ("HTTP_PROXY", "http://b:2"),
            ("NO_PROXY", "localhost, .local"),
        ]);
        assert_eq!(env.https, Some(("HTTPS_PROXY", "http://a:1".to_string())));
        assert_eq!(env.http, Some(("HTTP_PROXY", "http://b:2".to_string())));
        assert_eq!(
            env.no_proxy,
            Some(("NO_PROXY", "localhost, .local".to_string()))
        );
        assert_eq!(env.all_proxy, None);
    }

    #[test]
    fn env_uppercase_beats_lowercase_and_lowercase_stands_alone() {
        let env = env_of(&[
            ("HTTPS_PROXY", "http://upper:1"),
            ("https_proxy", "http://lower:1"),
            ("HTTP_PROXY", "http://upper:2"),
            ("http_proxy", "http://lower:2"),
            ("NO_PROXY", "upper"),
            ("no_proxy", "lower"),
        ]);
        assert_eq!(
            env.https,
            Some(("HTTPS_PROXY", "http://upper:1".to_string()))
        );
        assert_eq!(env.http, Some(("HTTP_PROXY", "http://upper:2".to_string())));
        assert_eq!(env.no_proxy, Some(("NO_PROXY", "upper".to_string())));

        let env = env_of(&[
            ("https_proxy", "http://lower:1"),
            ("http_proxy", "http://lower:2"),
            ("no_proxy", "lower"),
        ]);
        assert_eq!(
            env.https,
            Some(("https_proxy", "http://lower:1".to_string()))
        );
        assert_eq!(env.http, Some(("http_proxy", "http://lower:2".to_string())));
        assert_eq!(env.no_proxy, Some(("no_proxy", "lower".to_string())));
    }

    /// Whitespace, and the empty string, are unset: an empty `HTTPS_PROXY` does not shadow a
    /// real `https_proxy`.
    #[test]
    fn env_whitespace_counts_as_unset() {
        let env = env_of(&[
            ("HTTPS_PROXY", "   "),
            ("https_proxy", "http://lower:1"),
            ("HTTP_PROXY", " \t\n"),
            ("NO_PROXY", ""),
        ]);
        assert_eq!(
            env.https,
            Some(("https_proxy", "http://lower:1".to_string()))
        );
        assert_eq!(env.http, None);
        assert_eq!(env.no_proxy, None);
        assert!(env.needs_system(), "an unset scheme needs the system proxy");
    }

    #[test]
    fn env_all_proxy_gives_the_start_up_line_and_nothing_else() {
        let env = env_of(&[("ALL_PROXY", "socks5://user:secret@127.0.0.1:9091")]);
        assert_eq!(env.https, None);
        assert_eq!(env.http, None);
        assert_eq!(env.no_proxy, None);
        let notice = env.startup_notice().expect("ALL_PROXY set gives the line");
        assert!(notice.contains("ALL_PROXY"), "{notice}");
        assert!(notice.contains("ignores"), "{notice}");
        assert!(!notice.contains("secret"), "never the value: {notice}");
        assert!(!notice.contains("127.0.0.1"), "never the value: {notice}");

        let lower = env_of(&[("all_proxy", "socks5://127.0.0.1:9091")]);
        let notice = lower
            .startup_notice()
            .expect("all_proxy set gives the line");
        assert!(notice.contains("all_proxy"), "named as spelled: {notice}");

        // Whitespace is unset here too, and no other variable produces a line.
        assert_eq!(env_of(&[("ALL_PROXY", "  ")]).startup_notice(), None);
        assert_eq!(env_of(&[]).startup_notice(), None);
        let others = env_of(&[("HTTPS_PROXY", "http://a:1"), ("NO_PROXY", "x")]);
        assert_eq!(others.startup_notice(), None);
    }

    // ---- compose (webfetch.md §5.8's table) ----------------------------------------------

    /// The measured environment of the maintainer's `~/.zshrc`: both variables and `NO_PROXY`.
    fn measured_env() -> ProxyEnv {
        env_of(&[
            ("HTTPS_PROXY", "http://127.0.0.1:9090"),
            ("HTTP_PROXY", "http://127.0.0.1:9090"),
            ("NO_PROXY", "localhost,127.0.0.1,::1,.local"),
        ])
    }

    /// Both variables set: the system proxy is not needed, so it is not read, and both schemes
    /// come from the variables, named by the spelling that was set.
    #[test]
    fn compose_both_variables_set_needs_no_system_proxy() {
        let env = measured_env();
        assert!(!env.needs_system());
        let settings = compose(&env, None);
        assert_eq!(settings.https, via("http://127.0.0.1:9090", "HTTPS_PROXY"));
        assert_eq!(settings.http, via("http://127.0.0.1:9090", "HTTP_PROXY"));

        let lower = env_of(&[
            ("https_proxy", "http://127.0.0.1:9090"),
            ("http_proxy", "http://127.0.0.1:9090"),
        ]);
        let settings = compose(&lower, None);
        assert_eq!(settings.https, via("http://127.0.0.1:9090", "https_proxy"));
        assert_eq!(settings.http, via("http://127.0.0.1:9090", "http_proxy"));
    }

    /// The measured environment: both `Via` `http://127.0.0.1:9090` from the variables, and the
    /// bypass list is `NO_PROXY`'s four entries.
    #[test]
    fn compose_the_measured_environment_goes_via_the_variables() {
        let settings = compose(&measured_env(), None);
        assert_eq!(settings.https, via("http://127.0.0.1:9090", "HTTPS_PROXY"));
        assert_eq!(settings.http, via("http://127.0.0.1:9090", "HTTP_PROXY"));
        assert_eq!(
            settings.bypass,
            ["localhost", "127.0.0.1", "::1", ".local"]
                .map(String::from)
                .to_vec()
        );
        assert!(!settings.bypass_simple_hostnames);
    }

    /// An empty environment with the fixture: both `Via` `127.0.0.1:9090` from the system proxy,
    /// and the bypass list is the six exceptions.
    #[test]
    fn compose_an_empty_environment_with_the_fixture_goes_via_the_system_proxy() {
        let settings = compose(&env_of(&[]), Some(parse_scutil_proxy(FIXTURE)));
        assert_eq!(settings.https, via("127.0.0.1:9090", "macOS system proxy"));
        assert_eq!(settings.http, via("127.0.0.1:9090", "macOS system proxy"));
        assert_eq!(settings.bypass, six_exceptions());
        assert!(!settings.bypass_simple_hostnames);
    }

    /// One variable unset: that scheme comes from the system, the other keeps its variable even
    /// though the system names a proxy for it too.
    #[test]
    fn compose_one_unset_variable_falls_back_for_that_scheme_only() {
        let system = || Some(parse_scutil_proxy(FIXTURE));

        let https_set = env_of(&[("HTTPS_PROXY", "http://var:1")]);
        let settings = compose(&https_set, system());
        assert_eq!(settings.https, via("http://var:1", "HTTPS_PROXY"));
        assert_eq!(settings.http, via("127.0.0.1:9090", "macOS system proxy"));

        let http_set = env_of(&[("http_proxy", "http://var:2")]);
        let settings = compose(&http_set, system());
        assert_eq!(settings.https, via("127.0.0.1:9090", "macOS system proxy"));
        assert_eq!(settings.http, via("http://var:2", "http_proxy"));
    }

    /// A system with every proxy off, or none at all (not macOS), is direct.
    #[test]
    fn compose_nothing_configured_is_direct() {
        let off = parse_scutil_proxy("<dictionary> {\n}\n");
        let settings = compose(&env_of(&[]), Some(off));
        assert_eq!(settings.https, SchemeProxy::Direct);
        assert_eq!(settings.http, SchemeProxy::Direct);
        assert!(settings.bypass.is_empty());

        let settings = compose(&env_of(&[]), None);
        assert_eq!(settings, ProxySettings::default());
    }

    /// A system that enables only SOCKS leaves both schemes unusable, naming what was found
    /// (with its address) and the variable that is the way out; nothing falls back to direct.
    #[test]
    fn compose_a_socks_only_system_proxy_makes_both_schemes_unusable() {
        let socks_only = "\
<dictionary> {
  HTTPEnable : 0
  HTTPSEnable : 0
  SOCKSEnable : 1
  SOCKSPort : 9091
  SOCKSProxy : 127.0.0.1
}
";
        let settings = compose(&env_of(&[]), Some(parse_scutil_proxy(socks_only)));
        let (source, reason) = unusable(&settings.https);
        assert_eq!(source, "macOS system proxy");
        assert!(reason.contains("SOCKS (127.0.0.1:9091)"), "{reason}");
        assert!(reason.contains("webfetch cannot use"), "{reason}");
        assert!(reason.contains("set HTTPS_PROXY"), "{reason}");
        let (source, reason) = unusable(&settings.http);
        assert_eq!(source, "macOS system proxy");
        assert!(reason.contains("SOCKS (127.0.0.1:9091)"), "{reason}");
        assert!(reason.contains("set HTTP_PROXY"), "{reason}");
    }

    /// The same for a PAC file and for auto-discovery: unusable, never direct.
    #[test]
    fn compose_a_pac_file_or_auto_discovery_makes_both_schemes_unusable() {
        let both = "\
<dictionary> {
  ProxyAutoConfigEnable : 1
  ProxyAutoConfigURLString : http://127.0.0.1:1234/proxy.pac
  ProxyAutoDiscoveryEnable : 1
}
";
        let settings = compose(&env_of(&[]), Some(parse_scutil_proxy(both)));
        for scheme in [&settings.https, &settings.http] {
            let (_, reason) = unusable(scheme);
            assert!(reason.contains("a PAC file"), "{reason}");
            assert!(reason.contains("automatic proxy discovery"), "{reason}");
        }

        let pac_only = "<dictionary> {\n  ProxyAutoConfigEnable : 1\n}\n";
        let settings = compose(&env_of(&[]), Some(parse_scutil_proxy(pac_only)));
        let (_, reason) = unusable(&settings.https);
        assert!(reason.contains("a PAC file"), "{reason}");
        assert!(!reason.contains("discovery"), "{reason}");
    }

    /// An HTTP(S) entry for the scheme wins over SOCKS or a PAC file the system also enables
    /// (the fixture has SOCKS on and both schemes usable); a scheme with no entry of its own is
    /// unusable beside them, worded as "no HTTP proxy" rather than "only".
    #[test]
    fn compose_an_http_entry_beats_socks_and_only_the_other_scheme_is_unusable() {
        let https_and_socks = "\
<dictionary> {
  HTTPEnable : 0
  HTTPSEnable : 1
  HTTPSPort : 9090
  HTTPSProxy : 127.0.0.1
  SOCKSEnable : 1
  SOCKSPort : 9091
  SOCKSProxy : 127.0.0.1
}
";
        let settings = compose(&env_of(&[]), Some(parse_scutil_proxy(https_and_socks)));
        assert_eq!(settings.https, via("127.0.0.1:9090", "macOS system proxy"));
        let (_, reason) = unusable(&settings.http);
        assert!(reason.contains("no HTTP proxy"), "{reason}");
        assert!(!reason.contains("only"), "{reason}");
        assert!(reason.contains("SOCKS (127.0.0.1:9091)"), "{reason}");
        assert!(reason.contains("set HTTP_PROXY"), "{reason}");
    }

    /// An enabled entry with no port: unusable, naming the key, for that scheme alone.
    #[test]
    fn compose_an_enabled_entry_with_no_port_is_unusable_naming_the_key() {
        let no_port = "\
<dictionary> {
  HTTPEnable : 1
  HTTPPort : 8080
  HTTPProxy : 127.0.0.1
  HTTPSEnable : 1
  HTTPSProxy : 127.0.0.1
}
";
        let settings = compose(&env_of(&[]), Some(parse_scutil_proxy(no_port)));
        assert_eq!(settings.http, via("127.0.0.1:8080", "macOS system proxy"));
        let (source, reason) = unusable(&settings.https);
        assert_eq!(source, "macOS system proxy");
        assert!(reason.contains("HTTPSPort"), "{reason}");
        assert!(reason.contains("set HTTPS_PROXY"), "{reason}");
    }

    /// A failed `scutil` makes only the schemes that needed it unusable, with its error.
    #[test]
    fn compose_a_failed_system_read_makes_only_the_needing_schemes_unusable() {
        let failed = || Some(Err("could not run scutil: boom".to_string()));

        let https_set = env_of(&[("HTTPS_PROXY", "http://var:1")]);
        let settings = compose(&https_set, failed());
        assert_eq!(settings.https, via("http://var:1", "HTTPS_PROXY"));
        let (source, reason) = unusable(&settings.http);
        assert_eq!(source, "macOS system proxy");
        assert!(reason.contains("could not run scutil: boom"), "{reason}");
        assert!(reason.contains("set HTTP_PROXY"), "{reason}");

        let settings = compose(&env_of(&[]), failed());
        assert!(unusable(&settings.https).1.contains("set HTTPS_PROXY"));
        assert!(unusable(&settings.http).1.contains("set HTTP_PROXY"));
        assert!(
            settings.bypass.is_empty(),
            "nothing was read, so no exceptions"
        );
    }

    /// The bypass list is the union: `NO_PROXY`'s entries, then the system exceptions when the
    /// system was read, and `ExcludeSimpleHostnames` rides along. A system that was not read, or
    /// failed, adds neither.
    #[test]
    fn compose_the_bypass_list_is_the_union() {
        let simple = "\
<dictionary> {
  ExceptionsList : <array> {
    0 : 10.0.0.0/8
    1 : *.corp
  }
  ExcludeSimpleHostnames : 1
}
";
        let env = env_of(&[("HTTPS_PROXY", "http://var:1"), ("NO_PROXY", "a, b,,c ")]);
        let settings = compose(&env, Some(parse_scutil_proxy(simple)));
        assert_eq!(
            settings.bypass,
            ["a", "b", "c", "10.0.0.0/8", "*.corp"]
                .map(String::from)
                .to_vec()
        );
        assert!(settings.bypass_simple_hostnames);

        let settings = compose(&env, None);
        assert_eq!(settings.bypass, ["a", "b", "c"].map(String::from).to_vec());
        assert!(!settings.bypass_simple_hostnames);

        let settings = compose(&env, Some(Err("boom".to_string())));
        assert_eq!(settings.bypass, ["a", "b", "c"].map(String::from).to_vec());
        assert!(!settings.bypass_simple_hostnames);
    }

    /// An IPv6 proxy host is bracketed, so `host:port` stays one unambiguous value.
    #[test]
    fn compose_brackets_an_ipv6_system_proxy_host() {
        let text = "\
<dictionary> {
  HTTPSEnable : 1
  HTTPSPort : 3128
  HTTPSProxy : ::1
}
";
        let settings = compose(&env_of(&[]), Some(parse_scutil_proxy(text)));
        assert_eq!(settings.https, via("[::1]:3128", "macOS system proxy"));
    }

    // ---- DaemonProxy::settings_with: when the system proxy is read ------------------------

    /// Both variables set: `scutil` is never asked for, even on a platform that has one.
    #[test]
    fn settings_with_both_variables_set_never_reads_the_system_proxy() {
        let source = DaemonProxy::new(measured_env());
        let reads = Cell::new(0u32);
        let settings = source.settings_with(far(), true, &|_| {
            reads.set(reads.get() + 1);
            parse_scutil_proxy(FIXTURE)
        });
        assert_eq!(
            reads.get(),
            0,
            "both variables set: nothing to ask the system"
        );
        assert_eq!(settings.https, via("http://127.0.0.1:9090", "HTTPS_PROXY"));
        assert_eq!(settings.http, via("http://127.0.0.1:9090", "HTTP_PROXY"));
    }

    /// One variable unset: the system is read once, with the call's own deadline, and answers
    /// for that scheme only.
    #[test]
    fn settings_with_one_unset_variable_reads_the_system_proxy_once() {
        let source = DaemonProxy::new(env_of(&[("HTTPS_PROXY", "http://var:1")]));
        let deadline = far();
        let reads = Cell::new(0u32);
        let seen = Cell::new(None);
        let settings = source.settings_with(deadline, true, &|given| {
            reads.set(reads.get() + 1);
            seen.set(Some(given));
            parse_scutil_proxy(FIXTURE)
        });
        assert_eq!(reads.get(), 1);
        assert_eq!(seen.get(), Some(deadline), "bounded by the call's deadline");
        assert_eq!(settings.https, via("http://var:1", "HTTPS_PROXY"));
        assert_eq!(settings.http, via("127.0.0.1:9090", "macOS system proxy"));
    }

    /// A platform with no system proxy (anything but macOS) never reads one, and unset variables
    /// mean direct.
    #[test]
    fn settings_with_no_system_proxy_platform_is_direct_and_reads_nothing() {
        let source = DaemonProxy::new(env_of(&[]));
        let settings = source.settings_with(far(), false, &|_| {
            panic!("a platform with no system proxy must not read one")
        });
        assert_eq!(settings, ProxySettings::default());
    }

    /// A read that fails makes the schemes that needed it unusable, with the error.
    #[test]
    fn settings_with_a_failed_read_is_unusable_with_the_error() {
        let source = DaemonProxy::new(env_of(&[]));
        let settings = source.settings_with(far(), true, &|_| Err("scutil timed out".to_string()));
        assert!(unusable(&settings.https).1.contains("scutil timed out"));
        assert!(unusable(&settings.http).1.contains("scutil timed out"));
    }

    // ---- run_bounded: the child never outlives the deadline -------------------------------

    #[test]
    fn run_bounded_returns_what_a_finishing_command_printed() {
        let text = run_bounded(Path::new("/bin/echo"), &["hello"], far()).expect("echo runs");
        assert_eq!(text, "hello\n");
    }

    /// A child that outlives the deadline is killed and reaped: the call returns near the
    /// deadline, not after the child's 30 seconds (`wait` after a missing kill would block for
    /// the whole sleep), and the error names the deadline.
    #[test]
    fn run_bounded_kills_and_reaps_a_child_that_outlives_the_deadline() {
        let started = Instant::now();
        let error = run_bounded(
            Path::new("/bin/sleep"),
            &["30"],
            started + Duration::from_millis(200),
        )
        .expect_err("a 30 s sleep cannot finish in 200 ms");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "must return near the deadline, not after the child: {:?}",
            started.elapsed()
        );
        assert!(error.contains("deadline"), "{error}");
    }

    #[test]
    fn early_stdout_close_never_proves_process_success() {
        let error = run_bounded(
            Path::new("/bin/sh"),
            &["-c", "printf output; exec 1>&-; sleep 0.03; exit 7"],
            far(),
        )
        .expect_err("the process closes stdout before it reports failure");
        assert!(error.contains("failed"), "{error}");
        let error = run_bounded(
            Path::new("/bin/sh"),
            &["-c", "exec 1>&-; exec sleep 30"],
            Instant::now() + Duration::from_millis(200),
        )
        .expect_err("the deadline applies after EOF too");
        assert!(error.contains("deadline"), "{error}");
    }

    #[test]
    fn run_bounded_reports_a_missing_program_and_a_failing_exit() {
        let error = run_bounded(Path::new("/nonexistent/scutil"), &["--proxy"], far())
            .expect_err("no such program");
        assert!(error.contains("could not run"), "{error}");
        assert!(error.contains("/nonexistent/scutil --proxy"), "{error}");

        let error = run_bounded(Path::new("/usr/bin/false"), &[], far()).expect_err("exit 1");
        assert!(error.contains("failed"), "{error}");
    }

    /// The parser meets the machine's real format, whatever the machine's settings: the one test
    /// that runs the real `/usr/sbin/scutil --proxy`, asserting only that its output parses.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_real_scutil_output_parses() {
        let text =
            run_bounded(Path::new(SCUTIL), &["--proxy"], far()).expect("scutil --proxy runs");
        if let Err(error) = parse_scutil_proxy(&text) {
            panic!("the real scutil output must parse: {error}\n{text}");
        }
    }
}
