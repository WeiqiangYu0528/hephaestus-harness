//! `hooks.json` — the loader, the handler triage, and the matcher grammar (hooks.md §5.1,
//! hooks-plan.md Task 2).
//!
//! [`load`] resolves one file into a [`HookConfig`] plus a `Vec<String>` of load-time notices —
//! never a log side effect. This crate writes nothing to a terminal; `cli` prints the notices at
//! startup (hooks-plan.md Task 11). A **missing** file is silent and yields an empty config; a
//! **present** file that is not valid JSON, or does not match the `{"hooks": {...}}` wrapper, is
//! a hard stop at load — `crates/cli/src/config.rs:16-25`'s treatment of a broken `.mcp.json`,
//! applied directly here rather than by a `cli`-side wrapper, because this loader (unlike
//! `hephaestus_mcp::config::load`) has no separate lenient inner layer for a caller to be strict
//! on top of: there is exactly one scope (user), exactly one file, and this function is both the
//! parse and the policy about what a broken parse means.
//!
//! Everything else a `hooks.json` can get wrong short of "not valid JSON" or "not the wrapper
//! shape" is a **notice**, not a failure: an unknown top-level or per-handler key (claude-code's
//! own shipped files carry several, hooks.md §5.1), a `"prompt"`/`"agent"` handler (refused),
//! an `"http"`/`"mcp_tool"`/other handler (warned and skipped), a `command` containing a shell
//! metacharacter (refused), a `command` containing `${…}` interpolation (**refused — not
//! registered — since the fix pass of 2026-09-04; §3.2's largest recorded interop gap, whose
//! notice still names the handler id and the unsupported variable**), and a matcher that is
//! none of `"*"`/empty/exact/`|`-alternation (loaded, never matches, named once). Each of those
//! drops or degrades exactly the one handler or key it names; the file as a whole still loads.
//!
//! Deterministic throughout (CLAUDE.md, Determinism; hooks-plan.md Global Constraint 2):
//! [`HookConfig`] is a `Vec` of `(HookPoint, Vec<HookHandler>)` in [`crate::ALL_POINTS`]'s fixed
//! order, never a map; unknown-key notices are collected into a `BTreeSet` before being turned
//! into `Vec<String>` in sorted order. `lib.rs`'s own `crate_source_contains_no_hashmap_or_hashset`
//! test already scans this file along with the rest of `src/`, so no module-local duplicate is
//! needed here.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

use hephaestus_events::{HookHandlerId, HookPoint};

use crate::{ALL_POINTS, hook_point_wire_name};

/// hooks.md §5.1's matcher grammar: `"*"`, an empty string, or a missing key match every tool;
/// an exact name matches that tool; `"A|B"` matches either of two exact names; any other regex
/// metacharacter makes the matcher [`Matcher::Never`] match — loaded, not refused, and named
/// once at load (§3.2's regex row).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Matcher {
    /// `"*"`, `""`, or the key was absent.
    Any,
    /// One exact tool name — matched against the **translated** wire name (hooks.md §5.4),
    /// never against `crates/tools`' own name.
    Exact(String),
    /// `"A|B|…"` — an exact name matches any listed alternative.
    AnyOf(Vec<String>),
    /// Any other form (a character class, a wildcard, an unbalanced group, …). Never matches.
    Never,
}

impl Matcher {
    /// Whether `wire_tool_name` (already translated, hooks.md §5.4) satisfies this matcher.
    #[must_use]
    pub fn matches(&self, wire_tool_name: &str) -> bool {
        match self {
            Matcher::Any => true,
            Matcher::Exact(name) => name == wire_tool_name,
            Matcher::AnyOf(names) => names.iter().any(|name| name == wire_tool_name),
            Matcher::Never => false,
        }
    }
}

/// One resolved, ready-to-run hook handler (hooks.md §5.1). Built once at load time —
/// `runner.rs` (hooks-plan.md Task 4) spawns `argv[0]` with `argv[1..]` and this `timeout`,
/// never re-parsing `command` or re-running the argv splitter per dispatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookHandler {
    /// codex's identity shape, `"{scope}:{event}:{group}:{handler}"` (hooks.md §7.1) — `"user"`
    /// is the only scope v1 has (hooks.md §13.1 Q2 defers project scope).
    pub id: HookHandlerId,
    /// The parsed matcher this handler's group configured.
    pub matcher: Matcher,
    /// The configured matcher, verbatim (`"*"` when the key was absent) — carried into
    /// `HookInvoked.matcher` unchanged, so a log reader can see WHY a handler fired
    /// (hooks.md §7.1).
    pub matcher_text: String,
    /// The already-split, quote-stripped argv (Global Constraint 3's splitter). `argv[0]` is the
    /// program; `argv[1..]` are its arguments. Never empty — an empty `command` is refused at
    /// load with a notice, not carried forward as a handler with nothing to spawn.
    pub argv: Vec<String>,
    /// The configured `timeout`, converted from claude-code's seconds. `None` means "not
    /// configured" — the caller resolves it against `constants::HOOK_TIMEOUT_DEFAULT`
    /// (hooks-plan.md Task 4; this module does not depend on `constants.rs`, which does not
    /// exist yet when this task lands).
    pub timeout: Option<Duration>,
}

/// The resolved roster: every configured handler, grouped by the point it fires at, in
/// [`crate::ALL_POINTS`]'s fixed declaration order — never a non-deterministic hash-keyed map
/// (CLAUDE.md, Determinism). Always exactly [`HookPoint::VARIANTS`] entries, one per point, each possibly
/// empty; [`HookConfig::handlers_for`] is the one way to read it back out.
#[derive(Clone, Debug)]
pub struct HookConfig {
    by_point: Vec<(HookPoint, Vec<HookHandler>)>,
}

impl HookConfig {
    /// The config a missing `hooks.json` produces: every point present, every list empty.
    #[must_use]
    pub fn empty() -> Self {
        HookConfig {
            by_point: ALL_POINTS
                .iter()
                .map(|&point| (point, Vec::new()))
                .collect(),
        }
    }

    /// Every handler configured at `point`, in declaration order. Empty when none are, never a
    /// missing entry — `point` is always one of [`crate::ALL_POINTS`].
    #[must_use]
    pub fn handlers_for(&self, point: HookPoint) -> &[HookHandler] {
        self.by_point
            .iter()
            .find(|(p, _)| *p == point)
            .map(|(_, handlers)| handlers.as_slice())
            .unwrap_or(&[])
    }
}

impl Default for HookConfig {
    fn default() -> Self {
        HookConfig::empty()
    }
}

// ---- the raw JSON shape, before triage (hooks.md §5.1) ----

/// The whole file's top level. `hooks` is `None` for a file that is not the `{"hooks": {...}}`
/// wrapper — [`load`] tells that apart from a genuinely empty config by checking `unknown` for
/// a bare event-name key (the settings.json-shaped mistake, §5.1).
#[derive(Deserialize, Default)]
struct RawFile {
    #[serde(default)]
    hooks: Option<RawHooksObject>,
    /// Every top-level key besides `"hooks"` — claude-code's own shipped plugin files carry a
    /// `description` here in 5 of 5 (§5.1). Named once at load, never a parse error.
    #[serde(flatten)]
    unknown: std::collections::BTreeMap<String, serde_json::Value>,
}

/// The `{"hooks": {...}}` object's own contents — one named field per known event name so an
/// unrecognized key falls into `unknown` via `#[serde(flatten)]` rather than being silently
/// dropped or causing a parse error. Field order here is irrelevant (each field is looked up by
/// name in [`raw_groups_for`]); [`crate::ALL_POINTS`] is what fixes the deterministic output
/// order.
#[derive(Deserialize, Default)]
struct RawHooksObject {
    #[serde(rename = "PreToolUse", default)]
    pre_tool_use: Vec<RawGroup>,
    #[serde(rename = "PostToolUse", default)]
    post_tool_use: Vec<RawGroup>,
    #[serde(rename = "UserPromptSubmit", default)]
    user_prompt_submit: Vec<RawGroup>,
    #[serde(rename = "SessionStart", default)]
    session_start: Vec<RawGroup>,
    #[serde(rename = "Stop", default)]
    stop: Vec<RawGroup>,
    #[serde(rename = "PostCompact", default)]
    post_compact: Vec<RawGroup>,
    #[serde(rename = "Notification", default)]
    notification: Vec<RawGroup>,
    #[serde(rename = "ApprovalDecided", default)]
    approval_decided: Vec<RawGroup>,
    #[serde(rename = "SessionEnd", default)]
    session_end: Vec<RawGroup>,
    #[serde(rename = "SubagentStart", default)]
    subagent_start: Vec<RawGroup>,
    #[serde(rename = "SubagentStop", default)]
    subagent_stop: Vec<RawGroup>,
    #[serde(flatten)]
    unknown: std::collections::BTreeMap<String, serde_json::Value>,
}

/// One `{"matcher": "...", "hooks": [...]}` entry. JSON arrays are always order-preserving
/// (unlike object keys), so `hooks`' declaration order survives straight through `serde_json`
/// with no `preserve_order` feature needed.
#[derive(Deserialize, Default, Clone)]
struct RawGroup {
    #[serde(default)]
    matcher: Option<String>,
    #[serde(default)]
    hooks: Vec<RawHandler>,
}

/// One `{"type": "...", "command": "...", "timeout": N, …}` entry, before triage.
#[derive(Deserialize, Default, Clone)]
struct RawHandler {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    command: Option<String>,
    /// Seconds, claude-code's unit (hooks.md §5.1) — `None` when the key is absent.
    #[serde(default)]
    timeout: Option<f64>,
    /// claude-code's shipped files carry `if`, `asyncRewake`, `rewakeMessage`, `rewakeSummary`
    /// here (`security-guidance/hooks/hooks.json:35-55`) — recognised, not implemented, named
    /// once at load.
    #[serde(flatten)]
    unknown: std::collections::BTreeMap<String, serde_json::Value>,
}

/// Shell metacharacters that refuse a `command` at load (jcode's rule: parsed shell-style and
/// executed directly, no `/bin/sh -c`, hooks.md §5.1). Measured against the corpus: 0 of 13
/// shipped `type:"command"` strings contain any of these five (hooks.md §3.2).
const REFUSED_METACHARACTERS: [&str; 5] = ["|", ">", "&&", ";", "$("];

/// Loads `path` (hooks.md §5.1). See this module's own doc comment for the missing/malformed
/// split. Returns the config plus load-time notices, in the order they were discovered:
/// per-group matcher notices, then per-handler triage/refusal notices in declaration order,
/// then one notice per distinct unknown key (top-level or per-handler), sorted.
pub fn load(path: &Path) -> Result<(HookConfig, Vec<String>), String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok((HookConfig::empty(), Vec::new()));
        }
        Err(err) => return Err(format!("{}: failed to read: {err}", path.display())),
    };

    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|err| format!("{}: not valid JSON: {err}", path.display()))?;

    let raw: RawFile = serde_json::from_value(value).map_err(|err| {
        format!(
            "{}: does not match the expected shape: {err}",
            path.display()
        )
    })?;

    let Some(hooks_obj) = raw.hooks else {
        // No "hooks" key at all. If a bare event name sits directly at the top level, this is
        // claude-code's OTHER shape — settings.json's own object, no `{"hooks": {...}}`
        // wrapper — and it is rejected by name rather than silently reinterpreted (§5.1).
        if ALL_POINTS
            .iter()
            .any(|&point| raw.unknown.contains_key(hook_point_wire_name(point)))
        {
            return Err(format!(
                "{}: top level must be {{\"hooks\": {{...}}}}, not a bare settings.json-shaped \
                 object — found an event name directly at the top level",
                path.display()
            ));
        }
        // A file with neither "hooks" nor a recognizable bare event key: nothing this loader
        // can act on, and not the specific mistake the wrapper message anticipates. Empty,
        // silently — the same treatment as a missing file, one layer in.
        return Ok((HookConfig::empty(), Vec::new()));
    };

    let mut notices: Vec<String> = Vec::new();
    let mut unknown_keys: BTreeSet<String> = BTreeSet::new();
    unknown_keys.extend(raw.unknown.keys().cloned());
    unknown_keys.extend(hooks_obj.unknown.keys().cloned());

    let mut by_point = Vec::with_capacity(ALL_POINTS.len());
    for &point in ALL_POINTS.iter() {
        let groups = raw_groups_for(&hooks_obj, point);
        let event_name = hook_point_wire_name(point);
        let mut handlers = Vec::new();

        for (group_index, group) in groups.iter().enumerate() {
            let matcher_text = group.matcher.clone().unwrap_or_else(|| "*".to_string());
            let matcher = parse_matcher(&matcher_text);
            if matcher == Matcher::Never {
                notices.push(format!(
                    "hooks.json: matcher \"{matcher_text}\" for {event_name} group {group_index} \
                     is not \"*\", an exact name, or a |-alternation of exact names, and will \
                     never match"
                ));
            }

            for (handler_index, handler) in group.hooks.iter().enumerate() {
                unknown_keys.extend(handler.unknown.keys().cloned());
                let id =
                    HookHandlerId::new(format!("user:{event_name}:{group_index}:{handler_index}"));
                let handler_id = id.as_str();

                match handler.kind.as_deref() {
                    Some("command") => {
                        let Some(command_text) = handler.command.as_deref() else {
                            notices.push(format!(
                                "handler {handler_id}: type \"command\" has no \"command\" \
                                 field, skipped"
                            ));
                            continue;
                        };
                        if let Some(built) = resolve_command_handler(
                            &id,
                            command_text,
                            handler.timeout,
                            &mut notices,
                        ) {
                            handlers.push(HookHandler {
                                id,
                                matcher: matcher.clone(),
                                matcher_text: matcher_text.clone(),
                                argv: built.0,
                                timeout: built.1,
                            });
                        }
                    }
                    Some("prompt") | Some("agent") => {
                        let kind = handler.kind.as_deref().unwrap_or_default();
                        notices.push(format!(
                            "handler {handler_id}: type \"{kind}\" is refused — a hook cannot \
                             spend the user's provider budget through a sampling call this \
                             codebase has no way to attribute or account for (mcp.md §7)"
                        ));
                    }
                    Some(other) => {
                        notices.push(format!(
                            "handler {handler_id}: type \"{other}\" is recognised, not \
                             implemented, and is skipped"
                        ));
                    }
                    None => {
                        notices.push(format!(
                            "handler {handler_id}: has no \"type\" field, skipped"
                        ));
                    }
                }
            }
        }

        by_point.push((point, handlers));
    }

    for key in &unknown_keys {
        notices.push(format!(
            "hooks.json: unknown key \"{key}\" is recognised, not implemented"
        ));
    }

    Ok((HookConfig { by_point }, notices))
}

/// The one place a `RawGroup` list is selected by `HookPoint` — mirrors [`hook_point_wire_name`]
/// exhaustively, so a thirteenth `HookPoint` variant is a compile error here too
/// (hooks-plan.md Global Constraint 17).
fn raw_groups_for(hooks: &RawHooksObject, point: HookPoint) -> &[RawGroup] {
    match point {
        HookPoint::PreToolUse => &hooks.pre_tool_use,
        HookPoint::PostToolUse => &hooks.post_tool_use,
        HookPoint::UserPromptSubmit => &hooks.user_prompt_submit,
        HookPoint::SessionStart => &hooks.session_start,
        HookPoint::Stop => &hooks.stop,
        HookPoint::PostCompact => &hooks.post_compact,
        HookPoint::Notification => &hooks.notification,
        HookPoint::ApprovalDecided => &hooks.approval_decided,
        HookPoint::SessionEnd => &hooks.session_end,
        HookPoint::SubagentStart => &hooks.subagent_start,
        HookPoint::SubagentStop => &hooks.subagent_stop,
    }
}

/// Resolves one `"command"`-type handler's argv and timeout, or returns `None` when it is
/// refused (a shell metacharacter, an unsupported `${…}` interpolation, or an empty argv) —
/// pushing exactly the notices §5.1 describes along the way.
///
/// **Fix pass (2026-09-04, hooks.md §3.2).** A `${…}` interpolation used to be a notice-only
/// degrade: the handler still loaded, with the literal `${…}` text carried into `argv`
/// unchanged, on the theory that it would simply fail at *run* time (`MissingBinary`, most
/// likely) rather than at load time. `crates/server/tests/hooks.rs`'s
/// `hookify_hooks_json_wired_into_a_real_turn_denies_the_turn_because_python3_exits_2` found
/// that theory wrong: a real binary resolved off `$PATH` (`bash`, `python3`, …) still spawns
/// against the literal, un-interpolated path, and a script that exits nonzero because the path
/// does not exist is indistinguishable from one that deliberately blocked — for
/// `UserPromptSubmit` that silently refuses the entire turn. So an unsupported interpolation is
/// now refused exactly like a shell metacharacter: the handler is never registered — it can
/// neither spawn nor deny anything — and the notice (handler id, variable name) is the only
/// trace it leaves, which is what `hooks.md` §3.2's row always claimed happened.
fn resolve_command_handler(
    id: &HookHandlerId,
    command_text: &str,
    timeout_secs: Option<f64>,
    notices: &mut Vec<String>,
) -> Option<(Vec<String>, Option<Duration>)> {
    let handler_id = id.as_str();
    if let Some(metachar) = REFUSED_METACHARACTERS
        .iter()
        .find(|m| command_text.contains(*m))
    {
        notices.push(format!(
            "handler {handler_id}: command contains the shell metacharacter \"{metachar}\" and \
             is refused — commands are split shell-style and executed directly, never through a \
             shell: {command_text}"
        ));
        return None;
    }

    let interpolations = find_interpolations(command_text);
    if !interpolations.is_empty() {
        notices.push(format!(
            "handler {handler_id}: command contains unsupported interpolation ({}) and is \
             refused — not registered, never rewritten: {command_text}",
            interpolations
                .iter()
                .map(|v| format!("\"${{{v}}}\""))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        return None;
    }

    let argv = split_argv(command_text);
    if argv.is_empty() {
        notices.push(format!("handler {handler_id}: command is empty, skipped"));
        return None;
    }

    let timeout = timeout_secs
        .filter(|secs| secs.is_finite() && *secs > 0.0)
        .map(Duration::from_secs_f64);

    Some((argv, timeout))
}

/// hooks.md §5.1's matcher grammar. A bare tool name is ASCII alphanumeric-or-underscore; a
/// matcher that is `"*"`/empty/missing is [`Matcher::Any`]; one or more `|`-separated bare names
/// are [`Matcher::Exact`]/[`Matcher::AnyOf`]; anything else — a character class, a wildcard
/// suffix, an unbalanced group, … — is [`Matcher::Never`], named once by the caller.
fn parse_matcher(raw: &str) -> Matcher {
    if raw.is_empty() || raw == "*" {
        return Matcher::Any;
    }
    let parts: Vec<&str> = raw.split('|').collect();
    if parts.iter().all(|part| is_bare_tool_name(part)) {
        if parts.len() == 1 {
            Matcher::Exact(parts[0].to_string())
        } else {
            Matcher::AnyOf(parts.into_iter().map(str::to_string).collect())
        }
    } else {
        Matcher::Never
    }
}

fn is_bare_tool_name(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Finds every `${…}` occurrence in `command` and returns the inner text of each, in order of
/// appearance — a name/`if` clause is not evaluated, only detected (v1 never interpolates,
/// §3.2). An unterminated `${` with no closing `}` is not treated as an occurrence: nothing to
/// name in the notice, and it is passed through literally by the splitter below exactly as any
/// other character is.
fn find_interpolations(command: &str) -> Vec<String> {
    let mut found = Vec::new();
    let bytes = command.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' && bytes.get(i + 1) == Some(&b'{') {
            if let Some(rel_end) = command[i + 2..].find('}') {
                let end = i + 2 + rel_end;
                found.push(command[i + 2..end].to_string());
                i = end + 1;
                continue;
            }
            break;
        }
        i += 1;
    }
    found
}

/// The hand-written argv splitter hooks-plan.md Global Constraint 3 budgets ~30 lines for,
/// doing three jobs: split on unquoted whitespace, honor `'`/`"` grouping, and **strip the
/// grouping quotes** — the job a metacharacter-refusing splitter gets subtly wrong (§5.1,
/// measured: 6 of 13 shipped `type:"command"` strings are `bash "<path>" "<path>"`,
/// `plugins/security-guidance/hooks/hooks.json:9, 20, 30, 39, 47, 62`). No shell is ever
/// involved — this is string splitting, not shell parsing, and it does not attempt escape
/// sequences beyond the quote characters themselves.
fn split_argv(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;

    for ch in command.chars() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    in_token = true;
                }
                c if c.is_whitespace() => {
                    if in_token {
                        out.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                c => {
                    current.push(c);
                    in_token = true;
                }
            },
        }
    }
    if in_token {
        out.push(current);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    // ---- hand-rolled temp directory: EXTERNAL["hooks"] admits no `tempfile` crate ----

    struct TempDir {
        path: PathBuf,
    }

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    impl TempDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("hephaestus-hooks-config-{label}-{pid}-{n}"));
            std::fs::create_dir_all(&path).expect("create TempDir");
            TempDir { path }
        }

        fn file(&self, name: &str) -> PathBuf {
            self.path.join(name)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn write(path: &Path, contents: &str) {
        std::fs::write(path, contents).expect("write fixture file");
    }

    // ---- a missing file is silent and empty ----

    #[test]
    fn missing_file_yields_empty_config_and_no_notice() {
        let dir = TempDir::new("missing");
        let (config, notices) = load(&dir.file("hooks.json")).expect("missing file must be Ok");
        assert!(notices.is_empty());
        for &point in ALL_POINTS.iter() {
            assert!(config.handlers_for(point).is_empty());
        }
    }

    // ---- a malformed file is a hard error ----

    #[test]
    fn malformed_json_is_a_hard_error() {
        let dir = TempDir::new("malformed");
        let path = dir.file("hooks.json");
        write(&path, "{ not json");
        let err = load(&path).expect_err("malformed JSON must be Err");
        assert!(err.contains("not valid JSON"), "{err}");
    }

    // ---- a bare settings.json-shaped file is rejected, naming the wrapper ----

    #[test]
    fn settings_shaped_bare_object_is_rejected_naming_the_wrapper() {
        let dir = TempDir::new("settings-shaped");
        let path = dir.file("hooks.json");
        write(
            &path,
            r#"{"PreToolUse": [{"hooks": [{"type": "command", "command": "true"}]}]}"#,
        );
        let err = load(&path).expect_err("a bare settings.json fragment must be Err");
        assert!(err.contains("hooks"), "{err}");
        assert!(
            err.contains("wrapper") || err.contains("top level"),
            "{err}"
        );
    }

    // ---- the worked example (hooks.md §12) parses to the expected handler ids, in order ----

    #[test]
    fn worked_example_parses_to_expected_handler_ids_in_declaration_order() {
        let dir = TempDir::new("worked-example");
        let path = dir.file("hooks.json");
        write(
            &path,
            r#"{
              "hooks": {
                "PreToolUse": [
                  { "matcher": "Bash",
                    "hooks": [ { "type": "command",
                                 "command": "python3 /Users/me/hooks/bash_command_validator_example.py",
                                 "timeout": 5 } ] }
                ],
                "PostToolUse": [
                  { "matcher": "Write|Edit",
                    "hooks": [ { "type": "command", "command": "/Users/me/hooks/fmt-reminder.sh" } ] }
                ],
                "Stop": [
                  { "matcher": "*",
                    "hooks": [ { "type": "command", "command": "/Users/me/hooks/tests-must-pass.sh" } ] }
                ]
              }
            }"#,
        );
        let (config, notices) = load(&path).expect("worked example must load");
        assert!(notices.is_empty(), "{notices:?}");

        let pre = config.handlers_for(HookPoint::PreToolUse);
        assert_eq!(pre.len(), 1);
        assert_eq!(pre[0].id.as_str(), "user:PreToolUse:0:0");
        assert_eq!(pre[0].matcher, Matcher::Exact("Bash".to_string()));
        assert_eq!(
            pre[0].argv,
            vec![
                "python3".to_string(),
                "/Users/me/hooks/bash_command_validator_example.py".to_string()
            ]
        );
        assert_eq!(pre[0].timeout, Some(Duration::from_secs(5)));

        let post = config.handlers_for(HookPoint::PostToolUse);
        assert_eq!(post.len(), 1);
        assert_eq!(post[0].id.as_str(), "user:PostToolUse:0:0");
        assert_eq!(
            post[0].matcher,
            Matcher::AnyOf(vec!["Write".to_string(), "Edit".to_string()])
        );
        assert_eq!(post[0].timeout, None);

        let stop = config.handlers_for(HookPoint::Stop);
        assert_eq!(stop.len(), 1);
        assert_eq!(stop[0].id.as_str(), "user:Stop:0:0");
        assert_eq!(stop[0].matcher, Matcher::Any);

        for &point in ALL_POINTS.iter() {
            if !matches!(
                point,
                HookPoint::PreToolUse | HookPoint::PostToolUse | HookPoint::Stop
            ) {
                assert!(config.handlers_for(point).is_empty());
            }
        }
    }

    // ---- "type": "prompt" is refused and "type": "http" is skipped-with-notice, distinguishably ----

    #[test]
    fn prompt_type_is_refused_and_http_type_is_skipped_with_notice() {
        let dir = TempDir::new("triage");
        let path = dir.file("hooks.json");
        write(
            &path,
            r#"{
              "hooks": {
                "PreToolUse": [
                  { "hooks": [
                      { "type": "prompt", "prompt": "ask the model" },
                      { "type": "http", "url": "https://example.com" },
                      { "type": "command", "command": "true" }
                  ] }
                ]
              }
            }"#,
        );
        let (config, notices) = load(&path).expect("must load");
        // Only the "command" handler survives into the config.
        let pre = config.handlers_for(HookPoint::PreToolUse);
        assert_eq!(pre.len(), 1);
        assert_eq!(pre[0].id.as_str(), "user:PreToolUse:0:2");

        let refused = notices
            .iter()
            .find(|n| n.contains("user:PreToolUse:0:0"))
            .expect("a notice must name the prompt handler");
        assert!(refused.contains("refused"), "{refused}");

        let skipped = notices
            .iter()
            .find(|n| n.contains("user:PreToolUse:0:1"))
            .expect("a notice must name the http handler");
        assert!(skipped.contains("skipped"), "{skipped}");
        assert_ne!(
            refused, skipped,
            "the two dispositions must be distinguishable in their own text"
        );
    }

    // ---- every matcher form, including three unsupported regex forms that must match nothing ----

    #[test]
    fn matcher_grammar_covers_every_form() {
        assert_eq!(parse_matcher("*"), Matcher::Any);
        assert_eq!(parse_matcher(""), Matcher::Any);
        assert_eq!(parse_matcher("Bash"), Matcher::Exact("Bash".to_string()));
        assert_eq!(
            parse_matcher("Write|Edit"),
            Matcher::AnyOf(vec!["Write".to_string(), "Edit".to_string()])
        );
        // Three unsupported regex forms (hooks.md §3.2): a wildcard suffix, a character class,
        // a parenthesized group. Each must never match.
        assert_eq!(parse_matcher("Bash.*"), Matcher::Never);
        assert_eq!(parse_matcher("[Bash]"), Matcher::Never);
        assert_eq!(parse_matcher("(Bash|Write)"), Matcher::Never);
    }

    #[test]
    fn an_unsupported_matcher_is_loaded_and_named_once_and_never_matches() {
        let dir = TempDir::new("bad-matcher");
        let path = dir.file("hooks.json");
        write(
            &path,
            r#"{"hooks": {"PreToolUse": [{"matcher": "Bash.*", "hooks": [{"type": "command", "command": "true"}]}]}}"#,
        );
        let (config, notices) = load(&path).expect("must load, not refuse");
        let pre = config.handlers_for(HookPoint::PreToolUse);
        assert_eq!(pre.len(), 1, "the handler still loads");
        assert_eq!(pre[0].matcher, Matcher::Never);
        assert!(!pre[0].matcher.matches("Bash"));
        let matcher_notices: Vec<_> = notices.iter().filter(|n| n.contains("Bash.*")).collect();
        assert_eq!(matcher_notices.len(), 1, "named exactly once: {notices:?}");
    }

    // ---- a command containing each of |, >, &&, ;, $( is refused at load ----

    #[test]
    fn each_shell_metacharacter_refuses_that_handler_at_load() {
        for (label, command) in [
            ("pipe", "cat foo | grep bar"),
            ("redirect", "echo hi > /tmp/x"),
            ("and", "true && false"),
            ("semicolon", "true; false"),
            ("subshell", "echo $(date)"),
        ] {
            let dir = TempDir::new(&format!("metachar-{label}"));
            let path = dir.file("hooks.json");
            let body = serde_json::json!({
                "hooks": {
                    "PreToolUse": [
                        { "hooks": [ { "type": "command", "command": command } ] }
                    ]
                }
            });
            write(&path, &body.to_string());
            let (config, notices) = load(&path)
                .unwrap_or_else(|e| panic!("{label}: file must still load as JSON: {e}"));
            assert!(
                config.handlers_for(HookPoint::PreToolUse).is_empty(),
                "{label}: the handler must be refused, not loaded"
            );
            assert!(
                notices.iter().any(|n| n.contains("refused")),
                "{label}: a refusal notice must be present: {notices:?}"
            );
        }
    }

    // ---- quote removal: the six shipped `bash "<path>" "<path>"` shapes split with no quotes ----

    #[test]
    fn split_argv_strips_grouping_quotes_from_space_safe_paths() {
        let argv = split_argv(
            r#"bash "${CLAUDE_PLUGIN_ROOT}/hooks/sg-python.sh" "${CLAUDE_PLUGIN_ROOT}/hooks/handler.py""#,
        );
        assert_eq!(
            argv,
            vec![
                "bash".to_string(),
                "${CLAUDE_PLUGIN_ROOT}/hooks/sg-python.sh".to_string(),
                "${CLAUDE_PLUGIN_ROOT}/hooks/handler.py".to_string(),
            ]
        );
        for arg in &argv {
            assert!(
                !arg.contains('"'),
                "no surrounding quotes must survive: {arg}"
            );
        }
    }

    #[test]
    fn split_argv_handles_single_quotes_and_unquoted_whitespace() {
        assert_eq!(
            split_argv("python3 '/a path/with spaces/x.py' --flag"),
            vec![
                "python3".to_string(),
                "/a path/with spaces/x.py".to_string(),
                "--flag".to_string(),
            ]
        );
    }

    // ---- ${CLAUDE_PLUGIN_ROOT} interpolation is refused: not registered, notice named ----
    // Fix pass (2026-09-04, hooks.md §3.2): this used to assert the handler still loaded with
    // the literal `${…}` text carried into argv unchanged — `crates/server/tests/hooks.rs`'s
    // Task 12 wired-turn test found that "loads anyway" actually means "spawns a real binary
    // against a literal, wrong path and denies the whole turn on its nonzero exit", which is
    // worse than refusing at load time. Renamed to match.

    #[test]
    fn unsupported_interpolation_is_refused_not_registered_with_a_named_notice() {
        let dir = TempDir::new("interpolation");
        let path = dir.file("hooks.json");
        let command = "bash \"${CLAUDE_PLUGIN_ROOT}/hooks/sg-python.sh\"";
        let body = serde_json::json!({
            "hooks": { "SessionStart": [ { "hooks": [ { "type": "command", "command": command } ] } ] }
        });
        write(&path, &body.to_string());
        let (config, notices) = load(&path).expect("must load");
        let handlers = config.handlers_for(HookPoint::SessionStart);
        assert!(
            handlers.is_empty(),
            "the handler must be refused, not registered: {handlers:?}"
        );
        let matching: Vec<&String> = notices
            .iter()
            .filter(|n| n.contains("CLAUDE_PLUGIN_ROOT") && n.contains("interpolation"))
            .collect();
        assert_eq!(
            matching.len(),
            1,
            "exactly one notice naming both the handler and the variable: {notices:?}"
        );
        assert!(
            matching[0].contains("refused"),
            "the notice must say the interpolation is refused: {matching:?}"
        );
    }

    /// Brief: "a hooks.json with one interpolated and one plain command yields one handler + one
    /// notice" — the interpolated handler is dropped and named; the plain one beside it in the
    /// same group registers normally and produces no notice of its own.
    #[test]
    fn one_interpolated_and_one_plain_command_yields_one_handler_and_one_notice() {
        let dir = TempDir::new("interpolation-mixed");
        let path = dir.file("hooks.json");
        let body = serde_json::json!({
            "hooks": {
                "SessionStart": [
                    { "hooks": [
                        { "type": "command", "command": "bash \"${CLAUDE_PLUGIN_ROOT}/hook.sh\"" },
                        { "type": "command", "command": "true" }
                    ] }
                ]
            }
        });
        write(&path, &body.to_string());
        let (config, notices) = load(&path).expect("must load");
        let handlers = config.handlers_for(HookPoint::SessionStart);
        assert_eq!(
            handlers.len(),
            1,
            "only the plain command registers: {handlers:?}"
        );
        assert_eq!(handlers[0].argv, vec!["true".to_string()]);
        assert_eq!(
            notices.len(),
            1,
            "exactly one notice, for the refused interpolated handler: {notices:?}"
        );
        assert!(notices[0].contains("CLAUDE_PLUGIN_ROOT") && notices[0].contains("interpolation"));
    }

    // ---- unknown keys load: a top-level description plus per-handler if/asyncRewake/... ----

    #[test]
    fn unknown_keys_load_and_each_distinct_one_is_named_once() {
        let dir = TempDir::new("unknown-keys");
        let path = dir.file("hooks.json");
        write(
            &path,
            r#"{
              "description": "Security guidance plugin",
              "hooks": {
                "PostToolUse": [
                  { "matcher": "Bash",
                    "hooks": [
                      { "type": "command", "command": "true",
                        "if": "Bash(git commit:*)",
                        "asyncRewake": true,
                        "rewakeMessage": "…",
                        "rewakeSummary": "…" }
                    ] }
                ]
              }
            }"#,
        );
        let (config, notices) = load(&path).expect("must load, never a parse error");
        assert_eq!(config.handlers_for(HookPoint::PostToolUse).len(), 1);

        for key in [
            "description",
            "if",
            "asyncRewake",
            "rewakeMessage",
            "rewakeSummary",
        ] {
            let matches: Vec<_> = notices.iter().filter(|n| n.contains(key)).collect();
            assert_eq!(matches.len(), 1, "key {key} named once: {notices:?}");
        }
    }

    // ---- ordering is stable across 100 loads (Global Constraint 2) ----

    #[test]
    fn ordering_is_stable_across_one_hundred_loads() {
        let dir = TempDir::new("stability");
        let path = dir.file("hooks.json");
        write(
            &path,
            r#"{
              "description": "d",
              "hooks": {
                "PreToolUse": [
                  { "hooks": [{"type": "command", "command": "true"},
                              {"type": "unknown_kind", "command": "true"}] }
                ],
                "Stop": [
                  { "hooks": [{"type": "command", "command": "false"}] }
                ]
              }
            }"#,
        );
        let (first_config, first_notices) = load(&path).expect("must load");
        let first_ids: Vec<String> = ALL_POINTS
            .iter()
            .flat_map(|&p| {
                first_config
                    .handlers_for(p)
                    .iter()
                    .map(|h| h.id.as_str().to_string())
            })
            .collect();
        for _ in 0..100 {
            let (config, notices) = load(&path).expect("must load");
            let ids: Vec<String> = ALL_POINTS
                .iter()
                .flat_map(|&p| {
                    config
                        .handlers_for(p)
                        .iter()
                        .map(|h| h.id.as_str().to_string())
                })
                .collect();
            assert_eq!(ids, first_ids);
            assert_eq!(notices, first_notices);
        }
    }

    // ---- a missing type field is skipped with a notice, not a parse error ----

    #[test]
    fn a_handler_missing_type_is_skipped_with_a_notice() {
        let dir = TempDir::new("missing-type");
        let path = dir.file("hooks.json");
        write(
            &path,
            r#"{"hooks": {"PreToolUse": [{"hooks": [{"command": "true"}]}]}}"#,
        );
        let (config, notices) = load(&path).expect("must load");
        assert!(config.handlers_for(HookPoint::PreToolUse).is_empty());
        assert!(
            notices
                .iter()
                .any(|n| n.contains("no \\\"type\\\" field") || n.contains("type"))
        );
    }

    // ---- HookConfig::empty has all eleven points present but empty ----

    #[test]
    fn empty_config_has_all_eleven_points_present_but_empty() {
        let config = HookConfig::empty();
        for &point in ALL_POINTS.iter() {
            assert!(config.handlers_for(point).is_empty());
        }
    }
}
