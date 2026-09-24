# `sandbox` on Linux — Design Spec

A second backend behind the same one-function seam. Given an argv and a `SandboxPolicy`, return
the argv to spawn instead — plus an honest label saying what that confinement actually achieves
**on this kernel**.

Parent spec: [docs/design/sandbox-crate.md](sandbox-crate.md) — read it first. This document
adds a backend; it does not re-decide the vocabulary (§3), the seam (§2), the honesty axes (§5),
or the no-stubs ruling (§6). Where it contradicts the parent, it says so in §11 and the parent is
amended in the same change.

Binding parent decisions: [docs/design.md](../design.md) 2.6 (OS sandboxing built in, macOS
Seatbelt first, **Landlock/bwrap later**, behind the orchestrator seam; honesty labels, file
effects only), 4.2 (crate graph: `sandbox` has zero internal dependencies), 4.3 (typed errors;
constants cite their motivating incident), 1.7 (additions must earn their place). Prior art:
`reports/codex.md` (lines 40, 47, 112, 136) and `reports/deepseek-harness.md` (lines 63, 65, 162).

Status: spec, pre-implementation. Plan:
[docs/plans/sandbox-linux-plan.md](../plans/sandbox-linux-plan.md).

**Status, amended 2026-09-19 (plan Task 6): PARTIALLY IMPLEMENTED, AND NOT YET MEASURED ON
LINUX.** Plan Tasks 1–3 landed at `df546b6` (`crates/sandbox`: `bwrap.rs`, the second `Backend`
arm, `confine`'s Linux branch) and Task 4 at `a679364` (`crates/core/src/sandboxed.rs`: the
per-backend denial classifier). **Task 5 — the enforcement suite in a Linux container, which is
the only thing that turns any of §3, §5 or §8.2 from [predicted] into [measured] — did not run**,
because the maintainer's Docker daemon would not stay up (§1.5). Every `[predicted]` tag in this
document therefore still stands, the §9 container recipe is still unrun, and the code that ships
is a backend whose enforcement nobody has observed. §0's result block says exactly which clauses
are closed and which are open; plan Global Constraints 19 and 19a are the unpaid bill.

**Status, amended 2026-09-23 (plan Task 5): IMPLEMENTED AND MEASURED ON LINUX.** The container
run happened. The enforcement suite passes **13/13** in a Linux container. One prediction was
refuted — §5.2's device-node gap — and the refutation changed the argv (`--dev /dev` is now
emitted, §3) and deleted a caveat (`DeviceNodeWrites`). §0.2 is the result. The paragraph above
is kept as the record of the earlier state.

**Provenance of every empirical claim below.** The maintainer's host is macOS (Darwin 25.6,
arm64). There is no Linux host attached to this project. Findings are therefore tagged in three
tiers and the tier is never quietly upgraded:

- **[measured]** — observed on this machine on 2026-09-19, with the command and its output
  quoted. Everything so tagged was measured **inside Docker Desktop's linuxkit VM**
  (`6.12.76-linuxkit`, aarch64), which is a real Linux kernel and is *not* a general-purpose
  distro: §2.3 states exactly what that does and does not license.
- **[predicted]** — derived from kernel/tool semantics and from the two reference harnesses,
  **not run**. Every one of these is a falsifiable claim with a named test in the plan.
- **[unmeasured]** — could not be observed from this host at all, with the reason recorded.
- **[measured 2026-09-23]** — observed in the plan Task 5 container run: Docker Desktop,
  `rust:1-bookworm`, bubblewrap 0.8.0, `6.12.76-linuxkit`, `--security-opt seccomp=unconfined`.
  A tag of this form replaces a `[predicted]` that the run resolved.

---

## 0. Hypothesis and falsifier

This document exists to answer one pre-registered experiment
([docs/experiments/README.md](../experiments/README.md), the **Linux sandboxing** row).

> **Hypothesis.** A Linux backend can enforce the *same* file-write vocabulary (`SandboxPolicy`)
> behind the *same* `confine` seam, reporting its own `Enforcement::Partial` caveat set, at a
> cost of **zero** new crates, **zero** new external dependencies, **zero** change to
> `events::SCHEMA_VERSION`, `protocol::PROTOCOL_VERSION` or `DB_SCHEMA_VERSION`, and **zero**
> lines of production change in `crates/core`'s sandbox composition (`SandboxedExec::run`).

> **Falsifier, pre-registered and specific.** The hypothesis is false if **any** of these holds:
> 1. the backend cannot be expressed as an argv, so `confine`'s return type has to change;
> 2. `EXTERNAL["sandbox"]` gains its first entry, or `cargo tree -p hephaestus-sandbox -e normal`
>    grows beyond its measured **1 line**;
> 3. `SandboxedExec::run`'s production body (`crates/core/src/sandboxed.rs`) changes by more than
>    **0** lines — where *body* means executable lines. **Comment lines inside that `impl` are
>    prose and are expected to change**: two of them name macOS specifically (*"macOS: `argv` is
>    the sandbox-exec invocation…"* and *"test: on non-macOS, the argv actually run is
>    unchanged"*) and are falsified by a second backend. Correcting a false comment is not a
>    behavioural change, and a falsifier that forbade it would be a falsifier for leaving lies in
>    the tree. This is the same distinction the observability item drew when `crates/events`'
>    only change was a 10-line docstring correction at a zero version cost (CLAUDE.md);
> 4. `Network` or `Reads` gains a second variant — i.e. the vocabulary had to widen to describe
>    Linux;
> 5. the Task 5 enforcement suite cannot be re-pointed at the new backend without rewriting a
>    test *body*.

> **One half is already predicted to fail, and it is named in advance rather than discovered
> later.** `crates/core/src/sandboxed.rs` also contains `is_runner_failure`, a **free function
> beside** `SandboxedExec` that hard-codes Seatbelt's `RUNNER_ERROR_PREFIX` and its exit codes 64
> and 65. That function is wrong on Linux (§8.2) and must change. So the honest pre-registration
> is: **clause 3 holds for the seam and fails for the denial classifier** — and the reason is
> itself the finding, because the parent spec §4.5 already ruled that *"this crate does not
> classify anything … `core` owns the rule"*, and the rule turns out to be **per-backend**, which
> is exactly the shape dsh ships as `DENIAL_SIGNATURES` / `RUNNER_FAILURE_RULES`
> (`reports/deepseek-harness.md:63`). The parent spec predicted the ownership and not the arity.

### 0.1 Result — PARTIAL, 2026-09-19 (plan Task 6)

*Superseded by §0.2 (2026-09-23). Kept as written: it is what was known before the container
ran. Its "OPEN" and "[predicted]" items are resolved in §0.2.*

**Headline: the hypothesis is NOT confirmed. Its mac-side, structural half is measured and
holds; its Linux-side, behavioural half is untested and stays open, because plan Task 5 never
ran.** The one break the pre-registration named in advance — the denial classifier — is
confirmed, and it is the only clause whose answer changed.

**Why Task 5 did not run, stated plainly rather than as a scheduling note.** Docker Desktop's
daemon on the maintainer's macOS host starts, answers exactly one command, then exits and takes
its socket with it — three probes over roughly ten minutes on 2026-09-19, no successful container
run. So §9's recipe is still **written and unrun** (§1.5 already said so before implementation;
it is still true after it), bwrap has still never been executed from this project, and nothing in
§3.6, §5 or §8.2 has been observed. The honest consequence is not "Task 5 is pending"; it is
**"the backend ships enforcing-in-shape and unmeasured, and plan Global Constraint 19 forbids
calling its caveat list a measurement."**

| Falsifier clause (§0) | Verdict | Evidence |
|---|---|---|
| 1 — the backend cannot be expressed as an argv, so `confine`'s return type changes | **HELD — [measured]** | `bwrap_argv` returns `Vec<String>`; `confine`'s signature and `ConfinedCommand` are byte-identical before and after `df546b6`. The Linux arm sets `profile: None`, because bwrap's policy *is* the argv — there is no out-of-band text at all. |
| 2 — `EXTERNAL["sandbox"]` gains its first entry, or `cargo tree -p hephaestus-sandbox -e normal` grows past 1 line | **HELD — [measured]** | Tree still **1 line**; `EXTERNAL["sandbox"]` still `set()`; `Cargo.toml` and `Cargo.lock` untouched (lock still **166** packages); `scripts/check_boundaries.py` green and unedited. bwrap is an external *binary*, the same relationship `sandbox-exec` has had since day one. |
| 3 — `SandboxedExec::run`'s production body changes by more than 0 executable lines | **HELD for the seam — [measured]** | `a679364` touches `impl ExecOperations for SandboxedExec` in exactly two hunks, **both comment-only**: the two `//` lines that said "macOS"/"non-macOS" about a branch that always keyed on `enforcement.is_enforced()`, never on platform. Zero executable lines. The clause's own carve-out for prose is what licensed them. |
| 3′ — the named half-failure: `is_runner_failure` | **BROKEN, exactly as pre-registered — [measured]** | The free function beside `SandboxedExec` hard-coded `RUNNER_ERROR_PREFIX` + `&[64, 65]` and answered `false` for every bwrap runner failure. It now takes `Backend` and reads `runner_error_prefix()` / `runner_failure_exit_codes()` (§6.1, §8.2), so a third backend is a compile error at its call sites. **This is the result**: parent §4.5 ruled the ownership (`core` owns the rule) and got the **arity** wrong — the rule is per-backend, which is the shape dsh already ships. |
| 4 — `Network` or `Reads` gains a second variant | **HELD — [measured]** | Both still exactly 1 variant (`policy.rs:104`, `:114`); `PolicyError` still 2; `Enforcement` still 3. The vocabulary did not have to widen to describe Linux, which is the experiment's own positive result. |
| 5 — the Task 5 suite cannot be re-pointed without rewriting a test *body* | **OPEN — NOT RUN** | `crates/sandbox/tests/seatbelt_enforcement.rs` is **unrenamed and untouched**, still 11 tests. Tests 1–9 were never re-pointed, tests 12 and 13 were never written, and the three one-token stderr substitutions (tests 2, 3, 5) were never made. No evidence exists for or against this clause. |

**What remains [predicted], and must not be read as anything else:**

- **The whole caveat set** (§5). `HardLinkTraversal` shared (§5.1) and `DeviceNodeWrites` new
  (§5.2) are both predictions; the mount-remount probe and the `/dev/shm` posture of §5.3 are
  unprobed. `Backend::LinuxBubblewrap.caveats()` ships the predicted pair, which Global
  Constraint 19 permits only until Task 5 runs — **at which point the list is edited to match, in
  either direction.** A caveat list is a claim, and this one is still an unaudited claim.
- **The runner signature** (`"bwrap: "`, exit `&[1]`) — Global Constraint 19a, and the weaker of
  the two halves, because exit **1** is the commonest exit code there is, so the prefix does all
  the discriminating. `core` now *depends* on that pair to tell "the sandbox broke" from "the
  policy denied it".
- **The `EROFS` denial string** (§8.3) and the §3.6 `read_only()` posture — the assertions three
  of the suite's tests hard-code today (`:108`, `:129`, `:180`).
- **Everything §2.3 already fenced**: the linuxkit measurements license claims about *kernel
  capability*, never about a distribution's policy, and the Ubuntu 24.04 AppArmor userns gate
  (§10 Q3) stays unmeasurable from this host.

**What is measured and is worth recording even so**, because it is the half a Linux host could
never have told us: the seam took a second backend without moving (clauses 1, 2, 4), the crate's
dependency posture is unchanged, the cross-target gate (`cargo check` / `clippy --target
x86_64-unknown-linux-gnu -p hephaestus-sandbox --all-targets -- -D warnings`) type-checks and
lints the Linux arm from macOS in ~13 s / ~27 s, and the classifier break happened where §0 said
it would and nowhere else. **Version accounting, measured against the tree** — every prediction
in the plan's table came out right: `Backend` arms 1 → **2**, `Backend` public methods 2 → **5**,
`Caveat` 1 → **2**, `Unenforced` 1 → **2** (with zero production constructors), public consts 2 →
**3** (`BWRAP`), one new file (`bwrap.rs`), `Enforcement` / `Network` / `Reads` / `PolicyError` /
`events::SCHEMA_VERSION` / `protocol::PROTOCOL_VERSION` / `server::DB_SCHEMA_VERSION` / crates /
boundary rows / external dependencies **all +0**. Suites: `hephaestus-sandbox` **63** tests,
`hephaestus-core` **405** (468 with sandbox), both green, clippy clean on host and cross-target.

**What would close this record**: one container run of §9's recipe with `--security-opt
seccomp=unconfined` (§1.3), on any host with a working Docker or Podman daemon. Until then this
document's Linux claims are engineering predictions with a test plan attached, and the plan's
Task 5 is the outstanding work item — not a formality.

### 0.2 Result — MEASURED, 2026-09-23 (plan Task 5)

**Headline: the hypothesis holds, with one refuted prediction.** Spec §5.2 predicted that device
nodes stay writable under bwrap. They were **blocked**, not open — and blocking `/dev/null`
would have broken every `2>/dev/null` in production. The fix is one more flag, `--dev /dev`, and
one fewer caveat.

**How it was run.** Docker Desktop, `rust:1-bookworm`, bubblewrap 0.8.0, kernel
`6.12.76-linuxkit`, `--security-opt seccomp=unconfined`. §9's Layer B recipe, verbatim. The
2026-09-19 daemon failure did not recur.

**Clause 5 — the suite re-points without rewriting a test body: HELD [measured 2026-09-23].**
The suite is `crates/sandbox/tests/enforcement.rs` (renamed from `seatbelt_enforcement.rs`).
Four bodies take a one-token substitution (`EXPECT.denial_signature`, in tests 2, 3, 5 and 11);
test 10 is rewritten, as pre-registered. Test 11 is a fourth hard-coded macOS denial string the
pre-registration missed; the first run found it. Test 12 was replaced (below) — it was a new
Linux-only test, so replacing it rewrites no shared body.

**First run: 10/13.** Tests 7 (`/dev/null`) and 12 (`/dev/full`) failed with `Permission
denied`. Test 11 failed on the denial string.

**The refuted prediction, and why.** `--ro-bind / /` is recursive, so it carries the host's
`/dev` into the new user namespace. There it is mounted `ro,nosuid,nodev` (mountinfo:
`/dev ro,nosuid,nodev - tmpfs`). `nodev` tells the kernel to refuse opening any device node on
that mount. So every device node was refused, for root and unprivileged users alike. §5.2
reasoned only about the read-only flag and never considered `nodev`. Whether the read-only flag
alone would have let device writes through was not tested: `nodev` refused them first.

**What changed in the code.**

- The argv is now `bwrap --unshare-user --ro-bind / / --dev /dev [--bind R R]... -- cmd` (§3).
  `--dev /dev` mounts a fresh private tmpfs at `/dev` with only `core fd full null ptmx pts random
  shm stderr stdin stdout tty urandom zero`. `/dev/null` writes succeed; `/dev/full` opens (its
  write fails `ENOSPC`, which is its job); `/etc` is still denied with `Read-only file system`;
  writable binds still work. The flag's position relative to the binds made no difference.
- `Caveat::DeviceNodeWrites` is deleted (plan Global Constraint 19). Linux caveats are exactly
  `[HardLinkTraversal]`. `Caveat` has **1** variant, not the 2 the plan predicted.
- Test 12 is now `dev_is_a_fresh_minimal_devtmpfs`: `/dev/full` opens without a denial, and
  `ls /dev` lists nothing outside the set above.
- The two backends are now symmetric on devices. Each allows a fixed set of pseudo-devices:
  macOS by its nine-entry carve-out (parent §4.2), Linux by `--dev`.

**Confirmed as predicted [measured 2026-09-23].**

- `HardLinkTraversal` is **shared** (§5.1): test 6 passes on Linux unchanged.
- Denial signature `Read-only file system` (`EROFS`) on tests 2, 3, 5 and 11 (§8.3).
- `read_only()` denies every write (test 3, §3.6); the symlink out of a root is denied (test 5).
- Runner signature (§8.2, test 13): a bwrap setup failure prints `bwrap: Can't find source path
  /nonexistent/x: No such file or directory` and exits **1**. `"bwrap: "` / `&[1]` stand.

**Final numbers.** `cargo test --locked -p hephaestus-sandbox` passes lib unit tests **50/50**
and the enforcement suite **13/13** in the container, run both as **root** and as an
**unprivileged user** — same result both ways.
macOS: `cargo nextest run -p hephaestus-sandbox` **62/62** (63 → 62: the test that asserted
macOS lacks `DeviceNodeWrites` went with the caveat), clippy clean. One lib test,
`confine_is_pure`, added `/dev` to its allow-list of argv elements that are existing paths.
Cost: image pull ~10 min (first time, ~1.5 GB), `apt-get install bubblewrap` seconds, compile
12 s, suite 0.01 s.

**Still not measured.** The nested-user-namespace remount (§5.3) was not probed. The Ubuntu
AppArmor userns gate (§10 Q3) is still unmeasurable here, and linuxkit results still license
kernel claims only (§2.3).

**Measured 2026-09-23, separately from the enforcement suite: writes into the new private `/dev`
tmpfs never reach the host.** Inside `bwrap --unshare-user --ro-bind / / --dev /dev`, as an
unprivileged user, `echo x > /dev/shm/probe` and `echo y > /dev/newfile` both **succeed**, and
after the sandboxed process exits **neither file exists on the host** — the sandbox's `/dev` is
a private tmpfs discarded on exit (§3.7, §5.3).

---

## 1. What was measured, on what

All of the following ran on 2026-09-19 against Docker Desktop 29.3.1 on this macOS arm64 host.
Commands and outputs are quoted verbatim because the rulings in §2 rest on them.

### 1.1 The kernel — [measured]

```
$ docker run --rm postgres:15 sh -c 'uname -a; zcat /proc/config.gz | grep -iE "landlock|USER_NS|CONFIG_LSM="'
Linux 9b514c8efc33 6.12.76-linuxkit #1 SMP Sun Mar  8 14:41:59 UTC 2026 aarch64 GNU/Linux
CONFIG_USER_NS=y
CONFIG_SECURITY_LANDLOCK=y
CONFIG_LSM="yama,loadpin,safesetid,integrity,bpf,landlock"
```

Landlock is compiled **and** in the default LSM list, so it is live, not merely present.
`# CONFIG_SECURITY_SELINUX is not set` and `# CONFIG_SECURITY_APPARMOR is not set` — this kernel
has neither, which matters in §2.3.

### 1.2 Landlock is reachable, and Docker's seccomp profile does not block it — [measured]

```
$ docker run --rm --entrypoint python3 <image> -c '…libc.syscall(444, None, 0, 1)…'
landlock_create_ruleset(NULL,0,VERSION) -> 6 errno 0 OK(ABI version)

$ docker run --rm --security-opt seccomp=unconfined --entrypoint python3 <image> -c '…'
landlock_create_ruleset(NULL,0,VERSION) -> 6 errno 0 OK(ABI version)
```

**Landlock ABI 6.** Identical under Docker's *default* seccomp profile and under
`seccomp=unconfined` — and the default profile really was active, confirmed in the same
container by `grep -i seccomp /proc/self/status` → `Seccomp: 2` (filter mode),
`Seccomp_filters: 1`.

### 1.3 Unprivileged user namespaces **are** blocked by Docker's default seccomp — [measured]

```
$ docker run --rm <image> sh -c 'unshare -Ur id; echo "exit=$?"'
unshare: unshare failed: Operation not permitted
exit=1

$ docker run --rm --security-opt seccomp=unconfined <image> sh -c 'unshare -Ur id; echo "exit=$?"'
uid=0(root) gid=0(root) groups=0(root)
exit=0

$ docker run --rm --privileged <image> sh -c 'unshare -Ur id; echo "exit=$?"'
uid=0(root) gid=0(root) groups=0(root)
exit=0
```

The refusal is **Docker's**, not the kernel's: `/proc/sys/user/max_user_namespaces` is `31334`
in the same container, and `CONFIG_USER_NS=y` (§1.1). The `clone`/`unshare` seccomp rule in the
default moby profile denies `CLONE_NEWUSER`. Consequence, carried into §9: an enforcement suite
for a namespace-based backend **must** be run with `--security-opt seccomp=unconfined`, and a
recipe that omits it fails in a way that looks like the backend being broken.

### 1.4 The mac-side gates work — [measured]

```
$ cargo check  --target x86_64-unknown-linux-gnu -p hephaestus-sandbox
Finished `dev` profile … in 13.21s
$ cargo clippy --target x86_64-unknown-linux-gnu -p hephaestus-sandbox --all-targets -- -D warnings
Finished `dev` profile … in 27.43s      # clean
```

Both type-check `cfg(target_os = "linux")` code on this macOS host without linking or running
anything. `--all-targets` matters: it is what catches the dead-code class the parent spec §5.6
was written about, and `cargo test` masks on every platform.

### 1.5 What could not be measured, and why — [unmeasured]

- **`rust:1-bookworm` was never pulled.** The Docker daemon could not reach Docker Hub today:
  `failed to resolve reference "docker.io/library/rust:1-bookworm": … context deadline exceeded`.
  Every measurement above therefore used images already cached on this host. The §9 container
  recipe is **written and unrun**; the plan's Task 4 is what runs it.
- **`bwrap` itself was never run.** No cached image carries it (`command -v bwrap` → absent in
  all four images probed), and the image that would (`rust:1-bookworm` + `apt-get install
  bubblewrap`) could not be pulled.
- **The `landlock` crate's dependency tree was never measured.** `cargo tree` on a throwaway
  crate depending on `landlock = "0.4"` failed: `unable to update registry crates-io … transfer
  too slow: failed to transfer more than 10 bytes in 30s`. §2.2's cost for the rejected option is
  therefore **[predicted]**, and §10 Q1 says measuring it is step one if that question reopens.

*Amended 2026-09-19 (plan Task 6), and the amendment is that this list got longer rather than
shorter.* The first bullet said *"the plan's Task 4 is what runs it"* — mis-numbered; the
container run is plan **Task 5**. It did not run either, and for a new reason rather than the old
one:

- **The Docker daemon itself would not stay up.** On 2026-09-19 `docker` answered exactly one
  command per daemon start and then lost its socket (`Cannot connect to the Docker daemon at
  unix:///…/docker.sock`), across three restart-and-probe cycles over roughly ten minutes. The
  earlier failure was a *registry* failure (Docker Hub unreachable, first bullet above) and left
  cached images usable; this one leaves nothing usable. So §9's recipe is **still written and
  still unrun**, `bwrap` has **still** never been executed from this project, and the
  `--security-opt seccomp=unconfined` requirement §1.3 measured has never been exercised against
  a real backend. Everything §0.1 lists as OPEN traces to this bullet.

*Amended 2026-09-23 (plan Task 5): the first two bullets and the daemon bullet are closed.* The
daemon stayed up. `rust:1-bookworm` was pulled (~10 min, ~1.5 GB, first time only), bubblewrap
0.8.0 was installed from apt, and §9's recipe ran verbatim with `seccomp=unconfined`. bwrap has
now been executed from this project; §0.2 has the results. The `landlock` dependency-tree bullet
is unchanged — nothing in Task 5 touched it.

---

## 2. The backend ruling

> **Ruling: v1's Linux backend is `bwrap` (bubblewrap) — an external binary driven argv-only,
> exactly as `sandbox-exec` is on macOS. Landlock is rejected for v1 and priced in §2.2.**

### 2.1 Why bwrap: the seam decides it, not the security model

The parent spec's §2 seam is
`confine(command: &[String], policy: &SandboxPolicy) -> ConfinedCommand`, and a `ConfinedCommand`
is *an argv plus a label*. §1 of that spec is blunt about what the crate is: *"a generated profile
string and `std::process` argv are the entire mechanism"*, and Global Constraint 3 of the plan is
*"this crate never spawns a process outside `#[cfg(test)]`"*.

**bwrap fits that seam with nothing left over.** It is a program; confining a command means
prefixing its argv. Every property the macOS backend has, the bwrap backend has for the same
reason:

| Property | Seatbelt | bwrap |
|---|---|---|
| Mechanism | prefix the argv | prefix the argv |
| Interpreter pinned absolutely, never through `PATH` | `/usr/bin/sandbox-exec` | `/usr/bin/bwrap` |
| New external Rust dependencies | 0 | **0** |
| New crates / binary targets | 0 | **0** |
| `unsafe` | none (`#![forbid(unsafe_code)]`) | **none** |
| `confine` stays pure and total | yes | **yes** |

**Landlock fits it not at all.** Landlock is an in-process kernel API: `landlock_create_ruleset`,
`landlock_add_rule`, `landlock_restrict_self` — and `restrict_self` restricts *the calling
thread* and everything it later `exec`s. There is no argv that applies a Landlock ruleset,
because there is no standard `landlock-run` program in any distribution. Both reference harnesses
hit this wall and both solved it the same way, by **shipping a helper binary**:

- codex re-execs its own `codex-linux-sandbox --apply-seccomp-then-exec` inside the namespace
  (`reports/codex.md:47`);
- dsh ships an in-repo C11 launcher, `native/landlock-run`, described as
  *"self-restrict-then-exec"* (`reports/deepseek-harness.md:63`).

So choosing Landlock here means inventing a third such helper, and that is where the argument
stops being about taste.

> **Ruling: a sandbox whose enforcement depends on a binary inside the agent's own writable root
> is not a sandbox. This is the decisive argument against the Landlock helper, and it is
> specific to how this project is developed.**

`core` composes the writable roots as *the workspace cwd plus `TMPDIR`*
(`crates/core/src/sandboxed.rs`, `SandboxedExec::new`). In a dev build the helper binary lives at
`<workspace>/target/<profile>/hephaestus-landlock-run` — **inside the workspace cwd, hence inside
a writable root, and it has to be**, because the parent spec §9's own worked example lists
`cargo` writing `target/**` as *allowed*. A confined `bash` tool call can therefore overwrite the
very binary that will confine the *next* tool call, and the label would go on saying
`partial (linux-landlock)`. That is precisely "a lie with a schedule" (parent §6), arriving by a
route the parent did not anticipate because on macOS `/usr/bin/sandbox-exec` is root-owned and
outside every root by construction.

The hazard is **conditional, and the condition is this project's normal case**: for an *installed*
harness the helper would sit beside the `hephaestus` binary, outside the workspace, and the
problem evaporates — which is why codex and dsh can afford it and this crate cannot pin a path
the way it pins `/usr/bin/sandbox-exec`. Stated as a rule for any future backend:

> **A backend's interpreter must be a path this crate can name as a compile-time absolute
> constant that no `SandboxPolicy` `core` constructs could plausibly make writable.**

### 2.2 Pricing the rejected option honestly

Landlock is genuinely *better* on two axes and this document does not pretend otherwise:

| Axis | Landlock | bwrap |
|---|---|---|
| Availability with no install | **in-kernel** since 5.13; ABI 6 here — [measured] §1.2 | a package (`bubblewrap`); **absent** from `rust:1-bookworm` and from stock Debian/Ubuntu server images |
| Works under Docker's default seccomp | **yes** — [measured] §1.2 | **no** — needs `seccomp=unconfined`, [measured] §1.3 |
| Needs unprivileged user namespaces | no | **yes** (or a setuid `bwrap`) |
| Expressible as an argv | **no** | yes |
| Interpreter pinnable outside every writable root | **no** (§2.1) | yes |
| New external dependencies | **~9–11 packages** [predicted, unmeasured] | **0** [measured: tree is 1 line] |

The dependency figure is **[predicted]** and the reason is recorded in §1.5: crates.io was
unreachable from this host today. The prediction, from `landlock 0.4`'s published manifest:
`libc`, `thiserror` (+ `thiserror-impl`), `enumflags2` (+ `enumflags2_derive`), and the
proc-macro trio those pull (`syn`, `quote`, `proc-macro2`, `unicode-ident`). That would take
`cargo tree -p hephaestus-sandbox -e normal` from its measured **1 line** to roughly **11**, and
would give `EXTERNAL["sandbox"]` its **first entry since the crate was created** — a row
`scripts/check_boundaries.py` has carried as `set()` since day one (line 162) and which the
parent plan's Global Constraint 2 calls *"zero external dependencies, forever"*.

Two sub-arguments that sound decisive and are not, recorded so they are not re-run:

- *"Landlock's unavailability under `PATH`-less kernels is worse than bwrap's package
  problem."* No: a missing bwrap is **honestly reportable and fails closed** (§4), and the fix is
  one `apt-get install bubblewrap`. Availability is the cheap problem; integrity is the expensive
  one.
- *"`landlock` could be hand-rolled with raw syscalls and no dependency."* No: raw syscalls
  require `unsafe`, and every crate in this workspace opens `#![forbid(unsafe_code)]`
  (CLAUDE.md, Invariants). Lifting that for a sandbox crate inverts the point of the crate.

> **What would reopen this (§10 Q1): the day `confine`'s return type can carry a pre-exec
> action as well as an argv, or the day the helper can be pinned outside every writable root.**
> Landlock is then strictly better and this ruling should be reversed, not defended.

### 2.3 What the linuxkit measurements do and do not license

Docker Desktop's VM kernel is a real Linux kernel with a **deliberately thin** LSM set: no
SELinux, no AppArmor (§1.1). Two consequences, both load-bearing:

- **It licenses** the Landlock-ABI and user-namespace findings: those are core-kernel facts, and
  the seccomp interaction in §1.3 is Docker's own profile, which is identical on any host running
  Docker.
- **It does not license** any claim about Ubuntu 24.04, whose AppArmor
  `kernel.apparmor_restrict_unprivileged_userns` gate is the single most likely real-world reason
  a bwrap backend reports unavailable — and which cannot be observed on a kernel that has no
  AppArmor at all. Flagged as §10 Q3 rather than guessed at.

---

## 3. Mapping `SandboxPolicy` to bwrap

> **Ruling: the generated argv expresses the vocabulary and nothing else. Every bwrap flag not
> listed below was considered and rejected, for the reason the parent spec §4.1 rejected
> `(deny default)`: a rule nobody wrote is a rule nobody tested, and a rule nobody tested is not
> something a label may rest on.**

For a policy with roots `R0 … Rn` (already canonical, absolute, sorted, de-duplicated and
non-nested — parent §3.1):

```
/usr/bin/bwrap
  --unshare-user
  --ro-bind / /
  --dev /dev
  --bind <R0> <R0>
  --bind <R1> <R1>
  …
  --
  <command…>
```

*Amended 2026-09-23 (plan Task 5): `--dev /dev` was added by measurement.* The first draft of
this block had no `--dev` line, and §3.5 listed the flag as predicted unnecessary. The container
run refuted that: without it, the ro-bound `/dev` is `nodev` and every device node, `/dev/null`
included, is refused (§3.7, §5.2).

Clause by clause, with why each is present and — more importantly — why the obvious extras are
absent.

### 3.1 `--unshare-user` is mechanically required, and the parent's setuid warning does not bind

An unprivileged process cannot create a mount namespace without first creating a user namespace.
`--unshare-user` is therefore not a policy choice; it is the price of entry.

The parent spec §6 inherited a warning from codex: *"bwrap may be setuid, so `PR_SET_NO_NEW_PRIVS`
breaks it, and codex re-execs `--apply-seccomp-then-exec` inside the namespace rather than
fighting it"* (`reports/codex.md:47`).

> **Ruling: that warning does not apply to this backend, and the reason is the seam.** codex hits
> it because codex *spawns*, and sets `PR_SET_NO_NEW_PRIVS` before it does, so that its seccomp
> filter can be installed unprivileged. This crate never spawns (parent plan Global Constraint 3)
> and installs no seccomp filter, so it never sets `NO_NEW_PRIVS`, so a setuid `bwrap` is not a
> hazard here — it is a **benefit**, because a setuid `bwrap` works on hosts where unprivileged
> user namespaces are disabled entirely. A known-before-starting caveat that costs **nothing**
> under this vocabulary, which is the same shape of result as Landlock's inability to express
> network.

**The benefit half of that ruling is [predicted], and the tag is not decoration.** The *hazard*
half is structural and certain — this crate provably never sets `NO_NEW_PRIVS`, because it never
spawns. The claim that a setuid `bwrap` additionally *works* where unprivileged user namespaces
are disabled rests on bubblewrap semantics that were never exercised here (§1.5: bwrap was never
run). No flag in §3's emitted set is known to conflict with a setuid installation — `--unshare-user`,
`--ro-bind`, `--bind` and `--` are all ordinary in both modes, and no `--userns`/`--pidns`/`--cap-add`
flag, the family setuid `bwrap` actually refuses, is emitted — but "not known to conflict" is what
[predicted] means. Task 5 measures it only if the container's bwrap happens to be setuid, which on
Debian it is not.

**The converse is the live risk, and §4 is where it bites.** `--unshare-user` is the one flag that
can fail on a host with `bwrap` installed: Ubuntu's AppArmor
`kernel.apparmor_restrict_unprivileged_userns`, Debian's `kernel.unprivileged_userns_clone=0` and
RHEL's `user.max_user_namespaces=0` each deny the namespace to an unprivileged, non-setuid `bwrap`.
That fails closed — bwrap dies, the command never runs — but it is **not** detectable by the
interpreter probe §4 specifies, and §4 now says so rather than leaving the two sections to
contradict each other. §10 Q3 is the unmeasured half.

**No `--uid` / `--gid` is passed.** bwrap maps the invoking uid and gid by default. Passing
`--uid 0` would make the confined process believe it is root, changing which writes the *kernel's
own* permission bits allow — a behaviour change outside the vocabulary, and a caveat created
gratuitously.

### 3.2 `--ro-bind / /` is `Reads::Unrestricted` and deny-by-default-for-writes, in one flag

Everything the invoking user can read stays readable (the parent spec §3.3's marker is true by
construction, not by omission), and every write outside a later `--bind` fails with `EROFS`.
dsh's Linux chain is exactly this (`reports/deepseek-harness.md:63`).

### 3.3 `--bind <root> <root>` per writable root, in policy order

Bind mounts are applied in argv order and later ones overlay earlier ones, so the writable roots
must come **after** `--ro-bind / /`. Roots arrive already normalized, so no root is nested inside
another and bind order among them cannot matter — a property the parent spec already established
for a different reason (determinism of the generated profile) and which pays a second time here.

### 3.4 Paths are argv elements, and this is *stronger* than the macOS guarantee

> **Ruling: no escaping function, for the second time and by a better mechanism.**

On macOS, paths are kept out of profile *text* by the `-D WRITABLE_ROOT_n=<path>` indirection
(parent §4.3), and that mechanism has one measured sharp edge: `-D` splits on the first `=`, so a
root named `a=b` works only because of where the split lands. Here a root is simply **its own
argv element**. There is no parser *inside bwrap* between this crate's output and `execve`, so
`we"ird (dir)`, `a=b`, and a path containing a newline are all passed byte-for-byte with nothing
to escape.

**Two precisions, because the unqualified version of that sentence is false.**

- **A root whose path begins `--` is safe, and the reason is positional, not lexical.** bwrap's
  option parser consumes `--bind`'s two operands *positionally* — it does not re-examine them for
  a leading `-` — so `--bind --weird --weird` binds a directory named `--weird`. `--` itself is
  recognized as the end-of-options terminator only in the *option* position, which is why §3's
  argv emits it exactly once, after the last bind pair. The guard is bwrap's grammar, not a check
  this crate performs, and it is worth naming because "paths are argv elements" alone does not
  imply it. **[predicted]** — bwrap was never run (§1.5); `root_is_its_own_argv_element_verbatim`
  (plan Task 1 test 4) pins the argv shape, and the container run is what proves bwrap accepts it.
  *(Still [predicted] after 2026-09-23: the Task 5 suite binds only temp-dir roots, none
  beginning `--`, so the container run did not exercise this.)*
- **There *is* one parser between this crate and `execve`, and it lives in `core`.**
  `SandboxedExec::run` cannot hand `LocalExecOperations` an argv — that seam takes a single
  command string — so it shell-quotes every element with POSIX single-quoting and joins them,
  and an outer `bash --noprofile --norc -c` receives the result
  (`crates/core/src/sandboxed.rs`, module doc steps 1–3). The no-escaping property survives that
  round trip intact: `shell_quote` is total, mechanical, and already carries these exact hostile
  spellings for the macOS backend today. But the claim this section may honestly make is *"no
  escaping function in this crate, and no parser inside bwrap"* — not "no parser anywhere".

`ConfinedCommand::profile()` therefore returns `None` on Linux and keeps its documented meaning
("the generated Seatbelt profile, when there is one"). The bwrap policy has no out-of-band text
at all; it *is* the argv, which `core` can already log.

### 3.5 Flags deliberately **not** emitted

| Flag | Why not |
|---|---|
| ~~`--dev /dev`~~ | **REFUTED 2026-09-23 — now emitted; see §3.7.** The prediction read: *"Predicted unnecessary — §5.2. A read-only mount does not gate device nodes, so `/dev/null` stays writable through the `--ro-bind`. The macOS backend needs a nine-entry literal carve-out (parent §4.2); this backend is predicted to need none. Test 7 of the suite is the measurement."* Test 7 measured it and failed: the ro-bound `/dev` is `nodev`, so `/dev/null` was refused. |
| `--proc /proc` | Unnecessary and harmful. No PID namespace is unshared, so the host `/proc` seen through the `--ro-bind` is correct and complete. Mounting a fresh procfs would make it **writable**, manufacturing an enforcement gap that the plain ro-bind does not have. |
| `--tmpfs /tmp` | **A deliberate divergence from dsh** (`reports/deepseek-harness.md:63`). A tmpfs *hides* `/tmp`'s contents and creates a writable area outside every root. `core` already supplies `TMPDIR` as a writable root on every platform (`SandboxedExec::new`), so `/tmp` is writable through the ordinary mechanism and its contents are intact — and, decisively, **the same policy composition then means the same thing on both backends**, which is the whole hypothesis. |
| `--unshare-pid` / `-ipc` / `-net` / `-uts` / `-cgroup` | Out of vocabulary. `--unshare-net` in particular would make `Network::Uncontrolled` **false** while the label kept claiming it — the exact failure the parent §3.4 rejected incidental network blocking to avoid. |
| `--die-with-parent` | Out of vocabulary, and genuinely tempting — dsh passes it. It is a process-lifetime rule, not a file-write rule. **Declined on that ground alone; the "`core` already imposes a timeout" reason an earlier draft gave here is false and is corrected below.** Recorded as §10 Q2 rather than smuggled in, on the parent §4.1 principle that the emitted policy must mean exactly what the vocabulary says. |
| `--new-session` | Would detach the controlling TTY and break interactive tools for a TIOCSTI hardening benefit this vocabulary does not claim. §10 Q2. |
| *Amended 2026-09-25 (auto-mode.md §5.3, plan Task 1)* | **Two of these rows no longer hold for `Network::Denied`, and a third flag joins them.** `--unshare-net` is emitted when the policy says `Network::Denied` (Auto only). It no longer makes the label false, because the label's network clause now reads `network denied` from the policy. `--new-session` is emitted in Auto too: Auto runs commands unasked, so the TIOCSTI benefit is now claimed (not yet reproduced on a real tty). `--tmpfs /run` is emitted in Auto to hide daemon sockets (docker, systemd user bus); unlike `--tmpfs /tmp` it hides nothing a writable root needs. With `Network::Uncontrolled` (Ask, Plan) none of the three is emitted, and the rows above stand. |
| `--unshare-user-try` | **Declined by name, and this is the most important row in the table.** It is precisely what an implementer reaches for the first time §3.1's userns gate bites: it creates a user namespace *if possible* and silently proceeds without one otherwise. Without a user namespace there is no mount namespace, so there is no `--ro-bind` and no confinement at all — while `confine`, which does no IO and cannot know (§4), goes on reporting `Partial { LinuxBubblewrap }`. That is a silent no-op wearing the name of a sandbox: the exact artifact parent §6 exists to forbid, arriving as a one-word flag change. A host that cannot create a user namespace must **fail**, loudly and closed, not degrade. |

**The correction `--die-with-parent` earns, stated where the flag is declined rather than buried in
§10.** An earlier draft justified declining it partly with *"`core` already imposes a timeout
(`ExecRequest::timeout`)"*. **That is false, and `core`'s own doc comment says so in the opposite
direction.** `LocalExecOperations::run` (`crates/tools/src/ops/local.rs`) documents that on a
timeout it kills **only the immediate `bash` process** — *"Descendants are never killed"*, because
`#![forbid(unsafe_code)]` rules out `setsid`/process groups — and records the empirical observation
that an orphaned child kept holding the pipe after its parent was killed. Confined, the process tree
is `outer bash → bwrap → inner bash → the command`; a timeout reaps the outer bash and leaves the
entire sandbox running, reparented to init.

So `--die-with-parent` is not merely nice hardening: it is the **only** mechanism anywhere in this
stack that would reap a timed-out sandboxed process tree. The flag is still declined here, on the
vocabulary-exactness ground alone, and §10 Q2 now carries the real evidence instead of a false
mitigation. Two things keep this from being a regression introduced by the Linux backend: the same
hole exists on macOS today (`sandbox-exec` and its child survive the same kill), and the escape is
one of *lifetime*, not of *file writes* — a surviving process is still confined by the namespace it
is already inside, so no write it makes is outside the policy. It is a resource leak with a security
smell, not an enforcement gap, which is why it is a Q and not a `Caveat`.

### 3.6 `read_only()` is a real posture here too

`SandboxPolicy::read_only()` emits `bwrap --unshare-user --ro-bind / / --dev /dev --
<command…>`: no writable bind at all. Not a degenerate case — a coherent one, and test 3 of the
suite. **[measured 2026-09-23]**: test 3 passes; every write is denied with `Read-only file
system`. (The `--dev /dev` element was added 2026-09-23; see §3.7.)

### 3.7 `--dev /dev` — added by measurement, 2026-09-23

**What it does.** `--dev /dev` tells bwrap to mount a new, private tmpfs (a RAM-backed
filesystem) at `/dev` and populate it with a fixed set of pseudo-devices. Measured contents:
`core fd full null ptmx pts random shm stderr stdin stdout tty urandom zero`.

**Why it is needed.** `--ro-bind / /` is recursive, so the host's `/dev` rides along. Inside the
new user namespace that mount appears as `ro,nosuid,nodev` (mountinfo: `/dev ro,nosuid,nodev -
tmpfs`). `nodev` means the kernel refuses to open device nodes on that mount. So without
`--dev`, `echo x > /dev/null` fails with `Permission denied` — for root and unprivileged users
alike. Every `2>/dev/null` in every confined command would break.

**What was measured with it [measured 2026-09-23].** `/dev/null` writes succeed. `/dev/full`
opens, and its write fails with `ENOSPC` (that is what `/dev/full` is for). `/etc` is still
denied with `Read-only file system`. Writable binds still work. Placing `--dev` before or after
the `--bind` pairs made no difference; the builder emits it straight after `--ro-bind / /`.

**Why it is inside the vocabulary.** The pseudo-devices it exposes are the benign ones any shell
expects (`null`, `zero`, `tty`, the std streams). The tmpfs itself is private and discarded on
exit, so a file created in it never reaches the host — **[measured 2026-09-23]**: inside
`bwrap --unshare-user --ro-bind / / --dev /dev`, as an unprivileged user, `echo x >
/dev/shm/probe` and `echo y > /dev/newfile` both succeed, and neither file exists on the host
after the sandboxed process exits (§5.3). The macOS backend reaches the same place with a
nine-entry literal carve-out of benign device paths (parent §4.2). Both backends now allow a
fixed set of pseudo-devices and nothing else from the host's `/dev`.

---

## 4. Availability, and where the probe lives

This is the sharpest design question in the document, because the obvious answer breaks three of
the parent plan's Global Constraints at once.

`/usr/bin/bwrap` may not exist. Detecting that requires a `stat` or a spawn. But the crate
"performs no filesystem IO except `canonicalize`" (Global Constraint 4), "never spawns a process
outside `#[cfg(test)]`" (Global Constraint 3), and `confine` is a **pure, total function**
(parent §2).

> **Ruling: `confine` does not probe. It emits the bwrap argv unconditionally on Linux and
> reports `Partial`, exactly as the macOS arm emits `/usr/bin/sandbox-exec` without checking that
> it exists.**

The precedent is the macOS backend's own, stated in the parent spec §8: *"`sandbox-exec` … is
part of the base OS at a pinned absolute path. If a future macOS removes it, these tests fail
loudly — which is the correct outcome, since `confine` would then be producing an argv that
cannot run."* The same bet, and the same direction of failure: a missing interpreter means **the
command never runs**. Fail-closed. An honesty label may be wrong in that direction and in no other.

The cost is real and is named rather than glossed: on macOS the bet is free because
`sandbox-exec` is always present, and on Linux it is not. On a host without bubblewrap, **every
sandboxed `bash` call fails** until someone installs it. That is a bad first-run experience and
it is not a security failure.

### 4.1 What the failure actually looks like — and why it is **not** an `execve` ENOENT

An earlier draft of this section said a missing interpreter *"is an `ENOENT` from `execve`"*. It is
not, because of how `core` composes the two seams, and the difference matters to §8.2's classifier
rather than to safety.

`SandboxedExec::run` cannot hand `LocalExecOperations` an argv — that seam takes one command string
— so it shell-quotes the confined argv and joins it, and an outer `bash --noprofile --norc -c`
receives the result (`crates/core/src/sandboxed.rs`, module doc steps 1–3, and §3.4 above). A
missing `/usr/bin/bwrap` is therefore diagnosed by **the outer bash**, not by `execve` in a form
`core` can see:

```
bash: line 1: /usr/bin/bwrap: No such file or directory      exit 127
```

**Fail-closed holds exactly as claimed** — nothing ran, no write happened, the honesty label erred
in the only permitted direction. What does *not* hold is the classification: exit 127 with a *bash*
message matches no backend's `runner_error_prefix` and no backend's
`runner_failure_exit_codes`, so `is_runner_failure` answers `false` and `core` hands the model a
plain failed command instead of "the sandbox itself broke". This is the same class of defect §8.2
names, from a second direction, and it is pre-existing on macOS too (a removed `sandbox-exec` fails
identically) — only far likelier here, because bwrap genuinely may be absent. §8.2 carries the
repair.

### 4.2 The probe, what it can see, and what it cannot

> **Ruling: the availability probe belongs to `core`, runs once at startup, and answers exactly one
> question — "is the interpreter installed?" It is not, and must not be advertised as, a general
> "can this backend confine anything here?" check.**

The probe as specified stats `Backend::interpreter()`. That detects the missing-package case, which
is the common one and the one an operator can fix with `apt-get install bubblewrap`. It detects
**nothing else**, and one specific something-else is, by this document's own §10 Q3, the *most
likely* real-world unavailability: a host where `/usr/bin/bwrap` is present and
`--unshare-user` is denied (Ubuntu's AppArmor `kernel.apparmor_restrict_unprivileged_userns`,
Debian's `kernel.unprivileged_userns_clone=0`, RHEL's `user.max_user_namespaces=0` — §3.1). There
the stat says "available", every call dies `bwrap: ... Creating new namespace failed`, and the label
goes on saying `partial (linux-bubblewrap)` per call.

Saying this plainly is the point; leaving §4 and §10 Q3 to contradict each other is not. The three
options, priced:

| Probe | Detects missing package | Detects a denied userns | Cost |
|---|---|---|---|
| `stat(interpreter())` — **specified** | yes | **no** | one syscall, no child process |
| `bwrap --unshare-user --ro-bind / / -- /bin/true` | yes | **yes** | one child process at startup, and it is a *spawn* — so it belongs to `core`, never to this crate (Global Constraint 3) |
| none | no | no | — |

> **Ruling: the specified probe stays the stat, and the denied-userns case is handled per call
> rather than at startup.** It fails closed (bwrap dies, nothing runs), it is correctly
> *classifiable* once §8.2's repair lands (`"bwrap: "` on stderr, exit 1), and a spawn probe buys
> earlier notice at the price of a child process on every startup on every platform. The spawn
> probe is named here so that a maintainer who wants the earlier notice knows what it costs and
> does not have to rediscover that the stat cannot deliver it. Either way, **nothing about this
> changes what `confine` does** — §4's first ruling stands untouched.

### 4.3 The variant the probe will mint — and the fact that nothing mints it yet

> **Ruling: the probe's answer is expressed with a new `Unenforced` variant that `core` mints
> itself.**

```rust
pub enum Unenforced {
    UnsupportedPlatform { os: &'static str },
    /// A backend exists for this platform, but its interpreter is not installed on this host.
    /// Minted by the embedder's startup probe — never by `confine`, which does no IO.
    BackendUnavailable { backend: Backend },
}
```

This lands exactly on the asymmetry the parent spec §5.5 already ruled and argued:
**`Full`/`Partial` are unforgeable and only `confine` mints them; `Unenforced` is deliberately
constructible downstream**, because forging a disclaimer can only ever *under*-claim, and because
`core` needs to build one to exercise its unenforced path from a macOS dev machine. A `core`
preflight that stats `Backend::LinuxBubblewrap.interpreter()`, finds nothing, and mints
`BackendUnavailable` is that mechanism working as designed, one caller later.

It is also the reason the variant is not optional: without it, `core`'s only way to say "Linux,
but no bwrap" is `UnsupportedPlatform { os: "linux" }` — and that is **false**. The platform is
supported; the package is missing. A disclaimer may under-claim enforcement; it may not misstate
the reason.

> **Stated rather than implied, because the prose above reads as if the probe existed: no startup
> probe exists today, for either backend, and this item does not add one. On the day this variant
> ships, nothing in the workspace constructs it.**

Checked against the tree rather than assumed: nothing in `crates/core`, `crates/server` or
`crates/cli` stats `SANDBOX_EXEC`, and `SandboxedExec::last_enforcement()` — the accessor a probe
or a logger would read — has no non-test caller either (§8.4). The sentence *"minted by the
embedder's startup probe"* therefore describes a **future** caller, and every use of the present
tense about it in this document is now marked as such.

That is a deliberate shape, not an oversight, and this project already has the precedent that
licenses it — `Enforcement::Full` has lived in the vocabulary since day one with **zero**
constructors, defended in parent §5.2 on the grounds that a variant the code cannot currently
produce is the strongest available statement that it is not being produced. The precedent comes
with its price attached, and this variant pays the same price:

- the document says outright that nothing constructs it (this ruling), and
- a test pins that — `confine_never_mints_backend_unavailable`, the sibling of
  `no_backend_reports_full`, so the day something *does* construct it inside this crate, the claim
  gets to change (plan Task 2), and
- the trigger is named rather than left to judgement: **the startup probe's own task**, whose
  policy §10 Q5 now rules rather than deferring.

Without those three, this is a stub — *"a lie with a schedule"* (parent §6) — and Global Constraint
20 would forbid it. With them it is vocabulary, which is what `Full` is.

---

## 5. The caveat set — predicted, and predicted *is* the ruling

> **Ruling: a caveat list is a claim, and this document may not ship a measured-sounding one it
> did not measure. Every caveat below is tagged [predicted]; the plan's Task 4 either reproduces
> each as a passing test or deletes it.**

*Amended 2026-09-19 (plan Task 6). The ruling above is unchanged and is now **overdue**.* The
predicted caveat list shipped in `Backend::LinuxBubblewrap.caveats()` at `df546b6`, and the task
that was to reproduce or delete each item — plan Task 5 — **did not run** (§1.5, §0.1). So every
`[predicted]` tag in this section is still accurate and none may be upgraded: the sentence *"the
plan's Task 5 either reproduces each as a passing test or deletes it"* is an unpaid obligation,
not a completed step. Per plan Global Constraint 19 the shipped list is licensed **only** as the
predicted list; the first Task 5 run is licensed to delete from it and obliged to add to it, and
whichever happens is what this section then records. A reader who needs one sentence: **the Linux
backend's caveat list is a hypothesis that is currently being displayed to users as a label.**

*Amended 2026-09-23 (plan Task 5): the ruling is paid.* Task 5 ran. `HardLinkTraversal` was
reproduced (§5.1) and stays. `DeviceNodeWrites` was refuted (§5.2) and was deleted. No new gap
was found by the suite. `Backend::LinuxBubblewrap.caveats()` is now exactly
`[HardLinkTraversal]` — measured, not predicted. The order the ruling set (predict generously,
delete on measurement) is the order that happened.

The safe direction is established by the parent §5.5's own asymmetry argument, applied one level
down: **an invented caveat under-claims enforcement (safe); an omitted caveat over-claims it
(the failure this crate exists to prevent).** So predicting generously and deleting on
measurement is the correct order of operations, and the plan enforces it.

### 5.1 `HardLinkTraversal` — **reused, not duplicated** — [measured 2026-09-23]

*Measured: test 6 `hard_link_out_of_root_is_not_blocked` passes on Linux with its body
unchanged. The caveat is shared. The text below is the prediction as written, and it held.*

The parent spec §6 said the macOS caveat is *"macOS-specific in its phrasing, not its
existence"*. Sharpened: the phrasing is already backend-neutral — `"hard links out of a writable
root are not blocked"` — and the **outcome** is predicted to be identical. A hard link inside a
writable root names an inode that is also reachable outside it; bwrap's writable `--bind` is a
read-write mount over that inode's filesystem, so an `open(O_WRONLY)` through the in-root path
succeeds and the outside name sees the change.

> **The outcome is shared; the *mechanism* is not, and an earlier draft said "identical" of the
> wrong one.** Seatbelt denies by matching the **path presented** against a `subpath` filter, so a
> hard link escapes because it is a second path the filter never sees. bwrap denies by the
> **per-mount `MNT_RDONLY` flag**, so a hard link escapes because read-only-ness is a property of
> the mount you traversed, not of the inode — and `--ro-bind / /` plus `--bind R R` are *two
> mounts of the same filesystem*, one writable. Same escape, two unrelated reasons.

Getting that right is not pedantry: it is the same distinction that predicts the *other* two
results. Test 5 (a symlink out of the root) still denies on Linux precisely because path resolution
lands the write on the read-only mount — where macOS denies it because Seatbelt resolves the link
before matching. And §5.2's device-node gap follows from the mount mechanism alone and has no macOS
analogue at all. One sentence of mechanism buys three predictions. *(2026-09-23: two of the three
held — test 6 and test 5 pass. The third, §5.2, was refuted: the mount mechanism had a second
flag, `nodev`, that this paragraph did not consider.)*

Consequence for the version accounting: `Caveat` gains **no** variant for this. Test 6 of the
suite re-points and is expected to pass **unchanged**, which is a stronger result than the
experiments row anticipated — it predicted test 6's caveat would be *replaced*.

### 5.2 `DeviceNodeWrites` — a new variant — **REFUTED and DELETED, [measured 2026-09-23]**

> **What happened.** The prediction below said device nodes would stay writable through the
> `--ro-bind`. In the container they were **all refused**. Tests 7 (`/dev/null`) and 12
> (`/dev/full`) failed with `Permission denied`.
>
> **The mechanism the prediction missed.** `--ro-bind / /` is recursive, so it carries the host's
> `/dev` into the new user namespace. There the mount shows as `ro,nosuid,nodev` (mountinfo:
> `/dev ro,nosuid,nodev - tmpfs`). `nodev` makes the kernel refuse to open *any* device node on
> that mount. So the "hole" never existed — but neither did `/dev/null`. Shipped as predicted,
> every `2>/dev/null` in a confined command would have failed.
>
> **The fix.** The argv now emits `--dev /dev`, which mounts a fresh private `/dev` holding only
> a fixed set of pseudo-devices (§3.7). `Caveat::DeviceNodeWrites` was deleted, per plan Global
> Constraint 19, and test 12 was replaced by `dev_is_a_fresh_minimal_devtmpfs`. Linux now matches
> macOS: a fixed pseudo-device set is allowed, and nothing else in `/dev`.
>
> The prediction is kept below, unedited, as the record of what was expected.

A read-only mount refuses writes to regular files, directories and symlinks. It does **not**
refuse writes to character or block device nodes: the kernel's read-only check is scoped to
`S_ISREG || S_ISDIR || S_ISLNK`. Two consequences pull in opposite directions:

- **Good:** `echo x > /dev/null` works with no carve-out at all. The macOS backend needs a
  nine-entry literal list (parent §4.2); this one needs nothing, and test 7 measures it.
- **Bad, and it is a genuine enforcement gap:** *every* device node on the host is writable
  through the `--ro-bind`, not only the eight benign ones Seatbelt carves out. If the invoking
  user can open `/dev/sda` for writing, so can the confined command — outside every writable
  root.

```rust
Caveat::DeviceNodeWrites
// "writes to device nodes outside a writable root are not blocked"
```

This is the Linux backend's own measured escape, and it is **larger** than the macOS one in
surface while being **smaller** in likelihood (it is gated by the invoking user's own device
permissions, which for a non-root developer account exclude the interesting nodes). Both halves
belong in the label's reason string? No — the reason string states the gap; the mitigation is
this paragraph. A label clause that argues is a label clause that excuses.

### 5.3 Candidates deliberately **not** pre-registered as caveats

Named so Task 4 probes them and so a later reader knows they were considered:

- **Remounting the ro-bind read-write from a nested user namespace.** Predicted *not* an escape:
  bwrap drops all capabilities, and mounts propagated into a user namespace are `MNT_LOCKED`, so
  a child namespace cannot remount them. Probed by Task 4; if it reproduces, it is a caveat and
  the backend does not ship until it is in the list.
- **A different mount table.** `df`, `/proc/self/mountinfo` and `findmnt` report differently
  inside the sandbox. This is a **behavioural divergence, not an enforcement gap** — the
  distinction matters, because `Caveat` means "the policy as written was not fully enforced", not
  "the process's view of the world differs". Recorded in §8.3 for `core`, not as a `Caveat`.
- **`/dev/shm`.** Not mounted separately (§3.5 emits no `--dev`), so it is whatever the host has,
  read-only through the ro-bind. If some toolchain breaks on that, the repair is a writable root
  from `core`, not a flag here. *Superseded 2026-09-23:* `--dev /dev` is now emitted (§3.7), and
  `shm` appears in the fresh `/dev`. It is part of a private tmpfs, not the host's `/dev/shm`.
  **[measured 2026-09-23]**: it is writable — `echo x > /dev/shm/probe` succeeds as an
  unprivileged user — and the file does not exist on the host afterward, because the whole
  private tmpfs is discarded on exit.

*Amended 2026-09-23:* the nested-user-namespace remount above was **not probed** by the Task 5
run. It stays a [predicted] non-escape.

---

## 6. The honesty label

`Backend` gains one arm; everything else about §5 of the parent spec is unchanged.

```rust
pub enum Backend {
    MacosSeatbelt,
    /// `/usr/bin/bwrap` with a generated argv (§3). Id: `"linux-bubblewrap"`.
    LinuxBubblewrap,
}
```

The rendered labels, in full (the `partial` line corrected 2026-09-23 — the device-node clause
is gone with `DeviceNodeWrites`, §5.2; the line now matches macOS's apart from the backend id):

```
partial (linux-bubblewrap): reads unrestricted; network uncontrolled; hard links out of a
writable root are not blocked; file writes confined to 2 roots
```

```
unenforced (linux-bubblewrap): reads unrestricted; network uncontrolled; a sandbox backend exists
for this platform but its interpreter is not installed on this host; the command ran with the full
authority of the invoking user
```

> **Ruling: for `BackendUnavailable` the `(…)` slot carries `backend.id()`, not the host OS.**
> `Display`'s own doc already defines that slot as *"`<backend id or os>`"*, so this is the
> contract being used rather than widened. The reason to use it: `BackendUnavailable` **carries a
> `Backend`**, and rendering `unenforced (linux)` would read that field nowhere — leaving an
> operator told that "the interpreter is not installed" with no way to learn *which* interpreter,
> and leaving a field in the type that nothing consumes. `UnsupportedPlatform` keeps its carried
> `os`, because there is no backend to name; the two arms differ in the slot for the same reason
> they differ in the reason clause. (An earlier draft ruled the slot to `std::env::consts::OS` for
> both arms — which would additionally have rendered `unenforced (macos)` for a
> `BackendUnavailable { LinuxBubblewrap }` built on a mac dev machine, the exact test case parent
> §5.5 licenses the variant's constructibility for.)

Note what has **not** changed: `Display for Enforcement` composes the same fixed order,
`label()` still appends the policy clause and still appends nothing when `!is_enforced()`, and the
vocabulary clause still appears on every line including `unenforced` (parent §5.4). A second
backend costs the label machinery zero.

> **Ruling: `Backend::LinuxBubblewrap` reports `Partial`, never `Full`. The invariant holds
> unchanged: a backend may report `Full` only when `Backend::caveats()` is empty, and this one's
> is not.** `no_backend_reports_full` re-points with no edit.

### 6.1 Three facts move onto `Backend`, by the parent §5.6 ruling applied again

The parent spec §5.6 ruled that *"the caveat set belongs to the backend, not to the platform
arm"*, and gave the reason: a fact about a backend is true whether or not the current host can run
it, and routing it through a `pub fn` gives the constant an unconditional consumer. Two more facts
have exactly that shape now that there are two backends:

```rust
impl Backend {
    /// The interpreter this backend prefixes onto an argv, pinned absolutely and never
    /// resolved through `PATH`. What an embedder's startup availability probe stats (§4).
    pub fn interpreter(self) -> &'static str;

    /// The prefix this backend's *own* diagnostics carry, for telling "the policy denied it"
    /// from "the sandbox itself broke" (parent §4.5). `"sandbox-exec: "` / `"bwrap: "`.
    pub fn runner_error_prefix(self) -> &'static str;

    /// The exit codes that, **together with** that prefix, mean the runner failed and the
    /// command never ran.
    pub fn runner_failure_exit_codes(self) -> &'static [i32];
}
```

> **Ruling: these are methods on `Backend`, not a `match` in `core`.** `Backend` is
> `#[non_exhaustive]`, so a `match` written in `core` needs a `_` arm — and whatever that arm
> returns, a **third** backend would silently inherit it and be misclassified with no compile
> error anywhere. Inside this crate the same match is exhaustive and a new arm is a build failure.
> This is the identical argument §5.6 made for `caveats()`, and it is the second time it has paid.

> **One asymmetry between the two backends' signatures is worth stating where the methods are
> defined, because it changes how much weight each half carries.** Seatbelt's codes are `&[64, 65]`
> — `sysexits.h` values a confined program is unlikely to return by accident — so the exit code and
> the prefix each narrow the match. bwrap's setup failures all exit **1**, the single most common
> exit code there is, so for that backend `runner_error_prefix()` is doing **all** of the
> discriminating on its own. A confined script whose first stderr line began `bwrap: ` would be
> misclassified as a runner failure; the converse (a real bwrap failure missed) cannot happen while
> bwrap prefixes its diagnostics. The asymmetry is tolerable in that direction and is recorded
> rather than smoothed over. Both the prefix and the code are **[predicted]** — bwrap was never run
> from this host (§1.5) — and the plan's Global Constraint 19 is extended to cover them.
> **[measured 2026-09-23]**: both confirmed by test 13 (§8.2).

`SANDBOX_EXEC` and `RUNNER_ERROR_PREFIX` stay public and unchanged — `core` imports both today
and this backend does not get to break a caller to tidy a namespace. A new `BWRAP` constant is
added beside them for symmetry. All three pass the parent §5.3 reachability test: a bare path is
not a spawnable argv, and carries no `Enforcement` to discard.

---

## 7. `confine`, unchanged in shape

```rust
pub fn confine(command: &[String], policy: &SandboxPolicy) -> ConfinedCommand {
    if cfg!(target_os = "macos") { /* … unchanged … */ }
    else if cfg!(target_os = "linux") {
        ConfinedCommand {
            argv: bwrap::bwrap_argv(command, policy),
            enforcement: Enforcement::Partial {
                backend: Backend::LinuxBubblewrap,
                caveats: Backend::LinuxBubblewrap.caveats(),
            },
            profile: None,                                   // §3.4
            writable_root_count: policy.writable_roots().len(),
        }
    } else { /* … unchanged Unenforced arm … */ }
}
```

Three properties of the existing arm are preserved deliberately and each has a reason recorded in
the current code's own doc comment:

- **`cfg!()`, not `#[cfg]`.** `bwrap.rs` carries no `cfg(target_os = …)` of its own — exactly as
  `seatbelt.rs` does not — so it type-checks and stays lint-reachable on every target, which is
  what makes §1.4's mac-side `clippy --target` gate meaningful at all.
- **`bwrap_argv` is `pub(crate)` and is not re-exported** (Global Constraint 7a). It is a
  spawnable argv with no `Enforcement` beside it, and — being ungated — it would hand a macOS
  caller a `/usr/bin/bwrap …` argv for a binary that is not there. Symmetric with `seatbelt_argv`.
- **The `else` arm keeps `UnsupportedPlatform`** and is now reached only by non-macOS, non-Linux
  Unix hosts.

---

## 8. Seams for `core`

The parent spec §7 is inherited whole. Three entries are added or corrected.

### 8.1 `SandboxedExec::run` needs **zero** production changes — [measured, by reading]

`crates/core/src/sandboxed.rs` branches on `enforcement.is_enforced()`, not on the platform and
not on the backend:

```rust
let (argv, enforcement) = confined.into_parts();
self.record(enforcement);
if !enforcement.is_enforced() { /* run the original request unchanged */ }
/* else: shell-quote every argv element, join, hand to inner.run */
```

The moment Linux returns `Partial`, that code takes the quoting branch and runs
`bwrap … -- /bin/bash --noprofile --norc -c <script>` — correctly, with no edit. **This is the
structural half of the hypothesis already confirmed against the tree.**

**Three comments are falsified in the same breath, and all three must be amended**: a non-zero
line count at a zero behavioural cost, which is the distinction this project's accounting exists
to make legible.

- the module doc comment's *"Off macOS, `confine` reports `Enforcement::Unenforced` and returns
  the argv unchanged"* — false on Linux;
- **inside** the `impl`, in the `!is_enforced()` branch: `// (test: on non-macOS, the argv
  actually run is unchanged)` — the branch's condition was never the platform;
- **inside** the `impl`, above the quoting branch: `// macOS: argv is the sandbox-exec invocation
  described in the module doc comment.` — that branch now serves both backends.

The last two sit inside `impl ExecOperations for SandboxedExec`, which §0's falsifier clause 3
prices at **zero lines**. That clause means *executable* lines, and it says so explicitly, because
a falsifier that forbade correcting a false comment would be a falsifier for leaving lies in the
tree. Rewriting both to name the **enforcement** condition rather than the platform is what the
code has always actually branched on.

### 8.2 `is_runner_failure` is Seatbelt-specific and is wrong on Linux — the named falsification

```rust
// crates/core/src/sandboxed.rs
pub fn is_runner_failure(status: ExecStatus, stderr: &str) -> bool {
    let exit_64_or_65 = matches!(status, ExecStatus::Exited { code } if code == 64 || code == 65);
    exit_64_or_65 && stderr.starts_with(RUNNER_ERROR_PREFIX)
}
```

`RUNNER_ERROR_PREFIX` is `"sandbox-exec: "` and the codes are `sysexits.h`'s. bwrap prefixes its
own diagnostics `"bwrap: "` and exits **1** on a setup failure — **[predicted]**, §1.5: bwrap was
never run from this host, and the plan's Global Constraint 19 is extended so this pair must be
observed in the container before it ships, exactly as a caveat must. So on Linux this function
returns `false` for *every* runner failure, and `core` hands the model a **denial that never
happened**. That is a correctness bug, not a cosmetic one: parent §4.5's whole purpose is separating
"confinement blocked it" from "the sandbox itself broke", and codex's `OnRequest` posture returns
the former to the model.

*Amended 2026-09-19 (plan Task 4, commit `a679364`).* **The repair below landed; the table it
reads is still [predicted].** `is_runner_failure` now takes the `Backend` as its first argument
and reads the two accessors, so the code block above is historical. Both call sites are in
`crates/core/src/sandboxed.rs`'s own tests, because the function still has no production caller —
the same unwired-seam finding §8.4 records one level up. What did **not** change is the bwrap
pair's status: `"bwrap: "` / `&[1]` were never observed, plan Task 5 never ran (§1.5), and
`core` now makes a user-visible "the sandbox broke" versus "the policy denied it" decision on an
unmeasured table. That is the single most consequential open item in this document (§0.1), and it
is cheap to close — one container, one `--bind /nonexistent/x /nonexistent/x`.

*Closed 2026-09-23 (plan Task 5, test 13) — [measured 2026-09-23].* That exact bind was run.
bwrap printed `bwrap: Can't find source path /nonexistent/x: No such file or directory` and
exited **1**. The table is right: `"bwrap: "` / `&[1]` stand unchanged.

The repair is to drive it from `Backend::runner_error_prefix()` and
`Backend::runner_failure_exit_codes()` (§6.1), taking the `Backend` from the `Enforcement` `core`
already records. dsh reached the same shape from the other direction and shipped it as per-backend
`DENIAL_SIGNATURES` / `RUNNER_FAILURE_RULES` tables (`reports/deepseek-harness.md:63`).

**A third case the per-backend table does *not* cover, named so it is a known limit rather than a
surprise: a missing interpreter.** Per §4.1, `/usr/bin/bwrap` being absent is diagnosed by `core`'s
own outer shell — `bash: line 1: /usr/bin/bwrap: No such file or directory`, exit **127** — so it
carries neither backend's prefix and neither backend's exit code, and the repaired
`is_runner_failure` still answers `false`. The command genuinely never ran, so this is a
misclassification, not a leak. Two repairs exist and neither is taken here:

- add 127 to every backend's code list and match on the **interpreter path** in stderr rather than
  on the backend's prefix — cheap, but it makes the table match text the *shell* wrote, which is a
  different contract from matching text the *sandbox* wrote; or
- rely on §4.2's startup probe to make the case unreachable in practice, which is what it is for.

Recorded as a limit of the classifier, with the second repair as the intended one. The same hole
exists on macOS today and has simply never fired, because `sandbox-exec` is always present.

### 8.3 Two facts `core` should know and this crate will not encode

- **The denial *signature* differs.** Seatbelt denials end `Operation not permitted` (`EPERM`);
  bwrap denials come from a read-only mount and say `Read-only file system` (`EROFS`)
  — **[measured 2026-09-23]** on tests 2, 3, 5 and 11 (it was [predicted] until then). Any
  `core` classifier keying on the
  macOS string alone is already half-wrong; the primary signal is the **exit status and the
  filesystem**, not the message.
- **The mount table differs** (§5.3). Nothing in `core`'s plumbing reads it today; recorded so
  that a future tool which does is not surprised.

### 8.4 The larger unwired sibling: the label reaches nobody

§8.2 is honest that `is_runner_failure` is *"specced and exported and unwired"*. Checking the tree
for that claim turned up the same gap one level up, and it is bigger, so it belongs beside it
rather than being left for whoever writes the probe to find:

- `SandboxedExec::last_enforcement()` (`crates/core/src/sandboxed.rs`) has **no non-test caller** in
  the workspace. Its own doc comment says it exists *"for `ToolCallDispatched` and
  `ErrorSource::Sandbox`"* — neither happens.
- `ErrorSource::Sandbox { label: String }` (`crates/events/src/error.rs:73`) is **constructed
  nowhere**. It is a live wire type with no producer.
- `ToolCallDispatched` carries no sandbox field at all (`crates/events/src/journal.rs`).

So parent §7's very first obligation — *"Record the label. Every confined tool execution logs its
`Enforcement`"* — is specced and not wired, and has been since the macOS backend landed. **This
document does not fix it**: wiring it is `core`'s work, it touches an event's contents, and it is
not what a second backend is for. What this document owes is to stop writing as though it were
done, and to correct one argument that rested on it (the plan's `SCHEMA_VERSION` accounting
row). Parent
§7 gains the note; the trigger for the repair is the same startup-probe task that §4.3 names, since
both are "`core` learns to say what the sandbox reported".

The version accounting is **unaffected and in fact strengthened** by this: a second backend adds no
event, no field and no wire type whether or not the label is ever logged. The row's *argument*
changes, not its zero.

---

## 9. Verifying this from a macOS host

There is no Linux host. The verification story is therefore two-layered, and **neither layer is
optional**, because each catches what the other cannot.

**Layer A — type and lint, on the mac, every task.** [measured, §1.4]

```bash
cargo check  --target x86_64-unknown-linux-gnu -p hephaestus-sandbox                      # 13.2 s
cargo clippy --target x86_64-unknown-linux-gnu -p hephaestus-sandbox --all-targets -- -D warnings   # 27.4 s
```

Catches everything structural: the `cfg` arm compiles, `bwrap.rs` is reachable, no constant is
dead under the new gating. Catches **no** behaviour: nothing links and nothing runs.

**Layer B — real enforcement, in a container.** **[measured 2026-09-23]** — the recipe below ran
verbatim and worked, 13/13 (§0.2). *(Was: [unmeasured — written, unrun; §1.5].)*

```bash
docker run --rm \
  --security-opt seccomp=unconfined \
  -v "$PWD":/src:ro -e CARGO_TARGET_DIR=/tmp/ltarget -w /src \
  rust:1-bookworm \
  sh -c 'apt-get update -qq && apt-get install -y -qq bubblewrap \
         && cargo test --locked -p hephaestus-sandbox --test enforcement'
```

Six details, each of which the recipe fails without:

1. **`--security-opt seccomp=unconfined` is mandatory** — [measured, §1.3]. Docker's default
   profile denies `CLONE_NEWUSER`, so `bwrap` cannot create its namespace and every test fails in
   a way that looks like the backend being broken. `--privileged` also works and is worse.
2. **`bubblewrap` is not in `rust:1-bookworm`** and must be installed. This is the availability
   problem of §2.2 showing up as one `apt-get` line.
3. **`:ro` plus a `CARGO_TARGET_DIR` outside the mount.** The macOS `target/` directory holds
   Mach-O artifacts; sharing it into a Linux container invites a confusing rebuild-thrash, and a
   read-only source mount also proves the suite writes only where it says it does.
4. **`--test enforcement`**, the re-pointed suite (plan Task 5), not `--test
   seatbelt_enforcement`.
5. **`cargo test`, not `cargo nextest run`.** The host gate is nextest (plan's gate block);
   `rust:1-bookworm` ships no `cargo-nextest` and installing it would mean a compile far longer
   than the suite's own. The plan's Task 5 acceptance criteria name nextest for the **host** and
   `cargo test` for the **container**, and the two must not be transposed.
6. **`--locked`.** The source mount is `:ro`. Cargo rewrites `Cargo.lock` whenever it judges it
   stale and cannot here, failing in a way that has nothing to do with the sandbox. `--locked`
   turns that into an immediate, legible error instead — and the lock file is committed, so it
   never fires in a healthy tree.

**Cost estimate — [predicted], not run**, from the one measured input that matters:
`cargo tree -p hephaestus-sandbox -e normal` is **1 line**, i.e. the crate has no dependencies at
all, so `-p hephaestus-sandbox` compiles the lib plus its test targets and nothing else. Expect
the image pull to dominate (~1–3 min once, cached after), `apt-get install bubblewrap` ~10 s, and
the compile **well under a minute**. Cold total under 5 minutes; warm, under one.

**Measured 2026-09-23.** The image pull took **~10 min** (first time, ~1.5 GB) — the one number
the estimate got wrong, by 3–10x. `apt-get install bubblewrap` took seconds, the compile **12 s**,
the suite **0.01 s**. So a cold run is dominated entirely by the pull; a warm one is under a
minute, as estimated.

---

## 10. Open questions

**Q1 — Landlock is rejected on seam grounds, not on merit, and the reversal condition is
named.** §2.1/§2.2. It is in-kernel (ABI 6 measured here), needs no install, and works under
Docker's default seccomp where bwrap does not. It loses because it cannot be an argv without a
helper binary this project cannot pin outside the agent's own writable root. Reopen when
`confine` can return a pre-exec action, or when the helper has a pinnable home. **Step one on
reopening is to actually measure `cargo tree` for `landlock`** — §1.5 records why that number is
predicted rather than measured today.

**Q2 — `--die-with-parent` and `--new-session` were declined on vocabulary-exactness grounds, and
the case for `--die-with-parent` is stronger than the first draft of this question knew.** §3.5.
Both are cheap, both are real hardening, and both are outside "file writes". dsh passes
`--die-with-parent`. The principle that declined them is the parent §4.1/§3.4 one — the emitted
policy means exactly what the vocabulary says.

What changed is the evidence, and it should be in front of whoever decides: the first draft partly
justified the declination with *"`core` already imposes a timeout"*, and **that is false**.
`LocalExecOperations::run` documents that a timeout kills only the immediate `bash` and that
*"descendants are never killed"* (`crates/tools/src/ops/local.rs`), so a timed-out confined call
leaves `bwrap` and its entire subtree running. `--die-with-parent` is the only mechanism in this
stack that would reap them.

Three things keep this an open question rather than a ruling reversed on the spot, and a human
should weigh all three: (a) it is a process-lifetime property, not a file-write one, so admitting it
admits the first flag whose effect the label does not describe; (b) the surviving process is still
inside its namespace, so it can write nothing the policy did not already allow — a resource leak
with a security smell, not an enforcement gap, which is why it is not a `Caveat`; (c) **macOS has
the identical hole today** and nobody has asked for it there, so taking the flag on Linux alone
would make the two backends differ in a way the label cannot express — arguably worse than
declining it on both.

**Q3 — Ubuntu 24.04's AppArmor restriction on unprivileged user namespaces is unmeasured and is
the most likely real-world unavailability.** §2.3. The linuxkit kernel has no AppArmor, so this
host cannot observe it. Ubuntu ships a permissive profile for `bwrap` specifically, so the
expected outcome is "works" — but expected is not measured, and this is the one availability
question a maintainer with an Ubuntu machine could close in thirty seconds.

**What is no longer open is its consequence.** §4.2 now rules what happens if the expectation is
wrong: the specified stat probe cannot see a denied user namespace, so that case is handled per
call — `bwrap` dies, nothing runs, and §8.2's repaired classifier reports it as a runner failure
rather than a denial. The spawn-probe alternative that *would* see it is priced there and declined.
So Q3's answer changes how *loudly* a bad host announces itself, not whether it fails closed.

**Q4 — the caveat set is predicted, and the backend must not ship until it is measured.** §5.
`DeviceNodeWrites` is a reasoned prediction about kernel behaviour, not an observation. If Task 4
cannot reproduce it, it is deleted; if Task 4 finds something else, that is added first. A
`Backend::caveats()` list containing an item no test reproduces is exactly as dishonest as one
missing an item that does.

*Closed 2026-09-23 (plan Task 5).* The caveat set is measured. `DeviceNodeWrites` could not be
reproduced — device nodes were blocked, not open (§5.2) — and was deleted. `HardLinkTraversal`
was reproduced and stays. The deletion is the rule above working as intended.

**Q5 — what `core` does on a negative availability probe. Ruled, because leaving it open was
leaving a shipped variant with no schedule.**

§4 rules that `confine` does not probe and `core` does, once. The first draft left the *consequence*
undecided — refuse to start, start with sandboxing disabled, or start and let each call fail
closed — and called it "blocks nothing". It blocked one thing: `Unenforced::BackendUnavailable`
ships in this item and **nothing constructs it** (§4.3), so an undecided Q5 is what stands between
that variant and being a stub with no trigger.

> **Ruling (a coordinator default, reversible by the maintainer, in the sense hooks.md §13.1
> uses): `core` starts. It does not refuse, and it does not disable sandboxing.** On a negative
> probe it emits **one loud startup notice** naming the backend, its interpreter path, and the
> install command that fixes it — and then every sandboxed call fails closed on its own, per §4.1.

The three candidates, and why this one:

- **Refuse to start** — rejected. It converts a missing Debian package into "the harness will not
  run", for a harness whose macOS path is unaffected and whose Linux path may not even be used for
  `bash` in a given session. It also inverts the failure direction the whole design is built on:
  this crate's rule is that an honesty label may be wrong only by *under*-claiming, not that the
  product may refuse to exist when it cannot confine.
- **Start with sandboxing disabled** — rejected, and it is the dangerous one. "Disabled" means
  `core` stops calling `confine` (parent §2.1 — running unconfined is the *absence* of the call),
  so every `bash` call runs with the user's full authority after a single startup line nobody
  re-reads. Per-call fail-closed is the same information delivered at the moment it matters.
- **Start; each call fails closed** — chosen. It needs no new machinery: §4.1's mechanism already
  does it, and §8.2's repair is what makes the failure legible.

**What the probe is *for*, then, is the notice** — not gating, not policy. That is why it can stay
a `stat` (§4.2) and why it can ship in its own task after this item without blocking anything here.
`BackendUnavailable` is the value that notice carries, and §4.3's pin test is what keeps the gap
between the variant landing and the probe landing honest.

One consequence to state rather than discover: **this is `core`'s decision and design.md 2.5's
territory**, so the ruling above is a default awaiting ratification, not a settled parent decision.
It is written down so the next implementer inherits a decision to disagree with instead of a blank.

---

## 11. Amendments to `sandbox-crate.md`

Applied in the same change as this document's plan (Task 5 of the plan), not left to be noticed:

*Amended 2026-09-19: **all nine were applied, in plan Task 6, not Task 5** — the sentence above
mis-numbers the task (Task 5 is the container measurement, which did not run). Each is now a
dated paragraph in [sandbox-crate.md](sandbox-crate.md), appended rather than substituted, except
amendment 4, whose whole subject is a worked example that had become false and which is therefore
replaced with the correction stating what it replaced. Two of the nine — 3(b) and the label in
4 — assert Linux behaviour and carry **[predicted]** in the parent for the reason §0.1 gives.*

*Amended 2026-09-23 (plan Task 5): both of those are now measured.* 3(b) held — the caveat is
shared (§5.1). The label in 4 changed: the device-node clause is gone (§5.2, §6), and the parent's
§9 example and §6 bullet are corrected to match.

1. **§5.2's sentence "No v1 backend ever returns `Full`" stands** — `LinuxBubblewrap` reports
   `Partial` too. No edit, recorded because it was checked.
2. **§6's title "Platforms that are not macOS" and its ruling "one branch, `cfg(target_os =
   "macos")`"** become two branches. The three reasons for having no stub are unchanged and
   unweakened — this is a backend arriving, which is the event §6 said would end the single-arm
   `match`.
3. **§6's discovered-knowledge bullets are corrected on two points.** (a) *"bwrap may be setuid,
   so `PR_SET_NO_NEW_PRIVS` breaks it"* does not bind here, and §3.1 gives the reason (this crate
   never spawns, so it never sets it). (b) *"`Caveat::HardLinkTraversal` is macOS-specific in its
   phrasing, not its existence"* is sharpened: the phrasing is already backend-neutral and the
   caveat is predicted to be **shared verbatim**, so the Linux backend reuses the variant rather
   than adding one (§5.1).
4. **§9's closing example** — *"On Linux the same call returns `argv == command`"* and the
   `unenforced (linux)` label — is false on a Linux host with bwrap installed and must be replaced
   with §6's two labels here.
5. **§7 gains the `is_runner_failure` correction** (§8.2): the runner-failure signature is
   per-backend, and §4.5's single `Operation not permitted` / exit-64/65 row is macOS's, not the
   rule.
6. **§10 Q1's concern** (`sandbox-exec` is deprecated with no supported replacement) gains a
   Linux sibling worth stating in the same place: bwrap is not deprecated but is **not installed
   by default**, so the two backends fail differently — one may vanish, the other may never have
   been there.
7. **§7's first bullet — *"Record the label. Every confined tool execution logs its
   `Enforcement`"* — gains a "specced, not wired" note** (§8.4). Checked against the tree:
   `SandboxedExec::last_enforcement()` has no non-test caller and `ErrorSource::Sandbox` is
   constructed nowhere, so the obligation has been unmet since the macOS backend landed. Not
   repaired here — it is `core`'s work and touches an event's contents — but it stops being
   written in the present tense, and its trigger is the same startup-probe task §4.3 names.
   This is the second half of the same finding §11.5 records for `is_runner_failure`, and it is
   the larger half.
8. **§4.5's classifier table gains a third row that no backend's signature covers: a missing
   interpreter.** Because `core` shell-quotes the confined argv into one string for an outer
   `bash -c`, an absent interpreter is reported by *that shell* — `No such file or directory`,
   exit **127** — carrying neither backend's prefix nor either's exit code (§4.1, §8.2). The
   command still never runs, so the parent's fail-closed claim is untouched; only the
   classification is. The parent's own *"`RUNNER_ERROR_PREFIX` alone is not a complete
   classifier"* paragraph is where this belongs.
9. **§4.4's "`--` is emitted … removes the class where a command's own leading `-` argument is
   read as an option" generalizes**, and the Linux backend gives it a second instance worth
   recording next to the first: bwrap consumes `--bind`'s operands positionally, so a *writable
   root* whose path begins `--` is safe for a different reason than the command's arguments are
   (§3.4). The parent states the argv-hygiene rule; this is its second application.
