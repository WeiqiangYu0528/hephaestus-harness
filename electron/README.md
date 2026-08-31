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
