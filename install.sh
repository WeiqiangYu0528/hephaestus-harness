#!/bin/sh
# Install `hephaestus` globally, codex/claude-code style: run once, then `hephaestus` works
# from any directory. Two steps under the hood because the web UI is EMBEDDED in the binary
# at compile time (gateway's build script walks web/dist), and cargo must never invoke npm
# (Global Constraint 18) — so the bundle is built first, then the binary that swallows it.
set -e
cd "$(dirname "$0")"
echo "[1/2] building the web bundle (embedded into the binary)"
npm --prefix web run build
echo "[2/2] installing the hephaestus binary (release build — takes a few minutes once)"
cargo install --path crates/cli
echo "done. run 'hephaestus gui' from any project directory."
