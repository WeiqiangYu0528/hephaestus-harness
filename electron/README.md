# `electron/` — the desktop shell

This is the Electron shell around the identical web build (`docs/design/electron-shell.md` §1.1,
gui.md §8 item 10). It is one `BrowserWindow` whose `loadURL` target is the daemon's own origin —
`http://127.0.0.1:PORT/#k=<64 hex>`, the exact line `hephaestus gui` prints to stdout. It registers
no custom scheme, ships no renderer assets, serves no files of its own, and adds no header to any
request: the page it loads is the same page a browser tab would load, from the same daemon, under
the same fence.

## Running it (v1 is a dev-run shell — no packaging, no installer; electron-shell.md §6)

```bash
cargo build -p hephaestus-cli                    # 1. build the `hephaestus` binary
npm --prefix web run build                       # 2. build web/dist (the daemon embeds it)
npm --prefix electron install                    # 3. install electron/'s pinned devDependencies
cd <project-dir>                                 # 4. cd into the project you want a daemon for
HEPHAESTUS_BIN=<repo>/target/debug/hephaestus \
  npx electron <repo>/electron                   #    then launch the shell from there
```

`<repo>` is this repository's root and `<project-dir>` is any directory you want a daemon for —
never `/` or `$HOME` (electron-shell.md §2.5). `HEPHAESTUS_BIN` may be omitted if `hephaestus` is
already on `PATH`.

`HEPH_ELECTRON_USER_DATA=<absolute dir>` keeps the shell's recent-projects list (Electron's
`userData`) in that directory instead of `~/Library/Application Support/hephaestus-electron/`; the
e2e specs give every launch a fresh temp directory this way. Anything but a non-empty absolute path
is ignored.

The packaged `.app` (below) also asks your login shell for its `PATH` once at launch (`-l -i`, 5 s
limit, only `PATH` is read) and starts the daemon with it, so the agent's bash tool, hooks and stdio MCP
servers find Homebrew, npm and cargo binaries when the app is opened from Finder or the Dock. If that
fails it keeps the launch `PATH` and logs one line (mac-app.md §5.1). The dev run above is started from
a terminal and keeps the `PATH` it was started with.

## Packaging (mac-app.md — a double-clickable `.app`, run by the maintainer, not by an agent)

```bash
cargo build --release -p hephaestus-cli          # 1. the binary electron-builder will bundle
npm --prefix web run build                       # 2. web/dist, which the SAME binary embeds
npm --prefix electron run dist                    # 3. predist (icon) + electron-builder -> dist/mac-arm64/Hephaestus.app
```

This produces an **unsigned** `.app` by default — fine for local use on the machine that built it
(mac-app.md §6.1: macOS does not quarantine a file a process created itself, so a locally-built,
locally-run `.app` typically launches with no Gatekeeper dialog at all). If the build machine's
own login Keychain holds a signing identity, `electron-builder` will auto-discover it and try to
sign anyway unless told not to — the unsigned build this repository's own agents and CI run is
therefore always:

```bash
CSC_IDENTITY_AUTO_DISCOVERY=false npm --prefix electron run dist
```

**Signing and notarization are entirely out of scope for this script and for any agent.** They
require a paid Apple Developer Program membership, a private signing key that must never enter
this repository or an agent's working directory, and the maintainer's own Apple ID credentials —
see [`docs/design/mac-app.md`](../docs/design/mac-app.md) §6 for the exact command sequence.
**§6 is documentation only: no task, script, or agent in this repository runs `codesign`,
`notarytool`, or reads a Keychain identity** — that is a step the maintainer runs by hand, on
their own machine, at a time of their own choosing.
