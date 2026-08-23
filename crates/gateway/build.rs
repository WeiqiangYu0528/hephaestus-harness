// Walks `web/dist` in sorted order and emits the array literal `assets.rs`'s `pub static
// ASSETS: &[Asset]` includes (spec §7.1; plan Task 8). **std only — no build-time dependency
// section at all** (Global Constraint 11): `scripts/check_boundaries.py:99-102` folds that
// section into `shipped_deps`, so adding one here would have to be declared and defended in
// `EXTERNAL["gateway"]` like any other dependency, for what is a 40-line script (spec §7.1's
// own rejection of `include_dir`/`rust-embed` on exactly this ground).
//
// A missing (or empty) `web/dist` is not a build failure (Global Constraint 13): `web/` does
// not exist in this repository yet (it lands with gui.md §8 item 4), so this script runs
// against an empty root on every build until then, and must keep producing a valid — empty —
// array rather than erroring. `cargo test --workspace` is CLAUDE.md's gate and must stay green
// with no `web/` directory present at all.
//
// This file only ever writes the *array literal* (`&[Asset { .. }, ..]`), never the
// `pub static ASSETS: &[Asset] = ..;` declaration around it — `assets.rs` owns that
// declaration, its doc comment (`#![deny(missing_docs)]` needs one, and generating one felt
// worse than just not needing to), and the `Asset` struct and `mime_for` the generated
// literal calls into. `include!` splices this file's content at the point `assets.rs` writes
// `include!(concat!(env!("OUT_DIR"), "/gateway_assets_generated.rs"))`, in expression
// position, so the generated text is exactly one expression with no trailing `;`.
//
// `assets.rs`'s own `#[cfg(test)]` module also `include!`s this entire file (a second,
// test-only splice, unrelated to the one above) so its test suite can call
// [`collect_sorted_entries`] directly against a fixture directory — see that function's doc
// for why (M4, review 2026-08-23). This creates no new dependency edge: it is textual
// inclusion of std-only code into the library crate's own test binary, not a
// `[build-dependencies]` entry (Global Constraint 11 is about `Cargo.toml`, which is
// unchanged).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let had_explicit_web_dist = env::var("HEPH_WEB_DIST").is_ok();
    let root = resolve_root();

    // Global Constraint 13 exempts only the *default* root from "missing is fine": before
    // gui.md §8 item 4 lands, a missing `web/dist` is expected and must stay silent. An
    // operator who set `$HEPH_WEB_DIST` explicitly and got a path that is not a directory
    // almost certainly made a typo — S10, review 2026-08-23, reproduced live:
    // `HEPH_WEB_DIST=dist cargo build` from the repo root resolves against the *package* root,
    // not the invocation directory, and silently produced an empty table with no error and no
    // warning, so the binary answered `503` for every asset request. A `cargo:warning=` is not
    // a build failure, so it does not reopen Constraint 13 for the default-root case.
    if is_misconfigured_explicit_root(&root, had_explicit_web_dist) {
        println!(
            "cargo:warning=HEPH_WEB_DIST={} is not a directory; the embedded asset table will \
             be empty and every asset request will get 503 (this is an explicitly configured \
             root, not the default, so this is likely a typo)",
            root.display()
        );
    }

    // Once ANY `cargo:rerun-if-changed` line is emitted, Cargo stops rebuilding on "anything in
    // the package changed" and rebuilds ONLY when one of the paths named below changes — so
    // `HEPH_WEB_DIST` itself needs its own `rerun-if-env-changed` line too. Without it,
    // re-running `cargo build` after only changing which directory `HEPH_WEB_DIST` points at
    // (touching no file) would silently keep serving the previous root's stale generated table.
    println!("cargo:rerun-if-env-changed=HEPH_WEB_DIST");
    println!("cargo:rerun-if-changed={}", root.display());

    // `web/dist` is trusted build output (the result of `npm run build`, never adversarial
    // input), so this walk does not guard against symlink cycles or non-UTF-8 file names —
    // Vite does not produce either, and this workspace is Unix-only already (CLAUDE.md).
    let entries = collect_sorted_entries(&root);

    let mut generated = String::from("&[\n");
    for (url_path, disk_path) in &entries {
        // A `\n` or `\r` inside `disk_path` would otherwise split this directive line in two
        // on Cargo's line-oriented build-script stdout protocol: the tail becomes stray output
        // with no `cargo:` prefix, so Cargo silently drops change-tracking for that one file
        // (S16, review 2026-08-23 — reproduced live: `cargo:rerun-if-changed=…/new` lands on
        // one stdout line and `line.js` on the next). The asset itself still embeds correctly
        // either way — `include_bytes!({disk_path_literal:?})` below goes through `str`'s own
        // Debug escaping, which is unaffected — so this only ever narrows a rebuild trigger,
        // never the table's contents.
        if is_safe_for_a_single_cargo_directive_line(disk_path) {
            println!("cargo:rerun-if-changed={}", disk_path.display());
        } else {
            println!(
                "cargo:warning=gateway: {url_path} has a newline in its filesystem path; its \
                 cargo:rerun-if-changed directive was skipped, so editing this file alone will \
                 not trigger a rebuild (run `cargo build` manually, or rename the file)"
            );
        }
        let extension = Path::new(url_path)
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("");
        // `disk_path` is Debug-formatted through an owned `String` (`.display().to_string()`),
        // not `PathBuf`'s own `Debug`, so the escaping is provably `str`'s well-defined,
        // properly-quoted Rust string-literal escaping — the same technique `url_path` (already
        // a `String`) gets for free.
        let disk_path_literal = disk_path.display().to_string();
        generated.push_str(&format!(
            "    Asset {{ path: {url_path:?}, mime: mime_for({extension:?}), bytes: include_bytes!({disk_path_literal:?}) }},\n"
        ));
    }
    generated.push(']');

    let out_dir = env::var("OUT_DIR").expect("cargo sets OUT_DIR for build scripts");
    let dest = Path::new(&out_dir).join("gateway_assets_generated.rs");
    fs::write(&dest, generated).expect("failed to write the generated asset table");
}

/// `$HEPH_WEB_DIST` or `$CARGO_MANIFEST_DIR/../../web/dist` (spec §7.1). `CARGO_MANIFEST_DIR`
/// is read via `env::var` (the runtime environment Cargo sets while *running* this script), not
/// the `env!` compile-time macro — build scripts are their own separate compilation with their
/// own runtime environment, not the crate they build.
fn resolve_root() -> PathBuf {
    if let Ok(dir) = env::var("HEPH_WEB_DIST") {
        return PathBuf::from(dir);
    }
    let manifest_dir =
        env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR for build scripts");
    PathBuf::from(manifest_dir).join("../../web/dist")
}

/// `true` iff `root` is a misconfigured *explicit* `$HEPH_WEB_DIST` — set, but not a directory
/// (S10, review 2026-08-23). Takes "was `$HEPH_WEB_DIST` set" as a plain `bool` rather than
/// reading the environment itself, so this stays a pure function of its arguments that
/// `assets.rs`'s test suite can call directly without mutating `std::env` — process-global
/// state that a parallel `cargo test` run (multiple tests, one process, one thread pool by
/// default) cannot safely touch. Global Constraint 13 exempts only the *default* root
/// (`had_explicit_env == false`) from "missing is fine"; this is how `main` tells the two cases
/// apart.
///
/// `pub(crate)`: harmless for the real build-script compilation (build scripts are their own
/// standalone crate root; there is no narrower boundary for this to leak past), and required
/// for `assets.rs`'s `include!`-based reuse (`mod build_script`), where `pub(crate)` reaches
/// the whole `hephaestus_gateway` crate rather than only this function's own module.
pub(crate) fn is_misconfigured_explicit_root(root: &Path, had_explicit_env: bool) -> bool {
    had_explicit_env && !root.is_dir()
}

/// Walks `root` and returns every file's `(url_path, disk_path)` pair, sorted by `url_path`
/// ascending — the exact ordering `assets.rs`'s `lookup` binary search requires (Global
/// Constraint 7). Factored out of `main` (M4, review 2026-08-23) so it is directly testable:
/// plan Task 8 required "a `build.rs` unit test (or a fixture-directory test of the emitting
/// function) that the generated slice is sorted", and neither existed — a `#[test]` written
/// *inside* `build.rs` compiles into the build-script binary and is never run by `cargo test`
/// (confirmed), and the only runner that walks a real table
/// (`assets::tests::assets_table_is_sorted_by_path`) is vacuously true against today's empty
/// `ASSETS` and stays that way for this entire plan (no `web/dist` in this repository yet).
/// `assets.rs`'s own test module closes the gap by `include!`-ing this whole file (module doc)
/// and calling this function directly against a `std::env::temp_dir()` fixture — the exact
/// function `main` embeds through, not a hand-copied second sorter that could drift out of
/// sync with it. `pub(crate)` for that reuse — see [`is_misconfigured_explicit_root`]'s doc for
/// why that is harmless in the real build-script compilation.
pub(crate) fn collect_sorted_entries(root: &Path) -> Vec<(String, PathBuf)> {
    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    if root.is_dir() {
        walk(root, root, &mut entries);
    }
    // Sorted explicitly, right before returning — this, not a runtime check, is why `ASSETS` is
    // sorted (Global Constraint 7; `assets.rs`'s `lookup` binary-searches it and would be
    // unsound otherwise). `fs::read_dir`'s iteration order is not guaranteed sorted by the OS.
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
}

/// Recursively collects `(url_path, disk_path)` for every *file* under `dir` (`root` is the
/// same value across the whole recursion, used only to compute each file's `/`-prefixed path
/// relative to it). Missing or unreadable directories are silently treated as contributing no
/// entries — [`collect_sorted_entries`] only calls this after confirming `root.is_dir()`, so a
/// `read_dir` failure here means a permission error or a race, not "`web/dist` doesn't exist";
/// failing the whole build over one unreadable subdirectory would be worse than skipping it.
///
/// `path.is_dir()` below follows symlinks (`fs::metadata`, not `symlink_metadata`), so a
/// symlink cycle under `root` recurses unboundedly — a build-time stack overflow, not merely a
/// slow build. Deliberately undefended, the same trust boundary `main`'s own comment states:
/// `web/dist` is trusted build output, never adversarial input, and Vite does not produce
/// symlink cycles. Out of scope for this crate to guard against (S16, review 2026-08-23).
fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let read_dir = match fs::read_dir(dir) {
        Ok(read_dir) => read_dir,
        Err(_) => return,
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(root, &path, out);
        } else if path.is_file()
            && let Ok(rel) = path.strip_prefix(root)
        {
            out.push((format!("/{}", rel.to_string_lossy()), path));
        }
    }
}

/// `true` iff `path`'s rendered form (`Path::display`) is safe to print verbatim after
/// `cargo:rerun-if-changed=` — false when it contains a byte that would split Cargo's
/// line-oriented build-script stdout protocol in two (S16, review 2026-08-23; see the call
/// site in `main` for the reproduction). `pub(crate)` for `assets.rs`'s test reuse — see
/// [`is_misconfigured_explicit_root`]'s doc.
pub(crate) fn is_safe_for_a_single_cargo_directive_line(path: &Path) -> bool {
    let rendered = path.display().to_string();
    !rendered.contains('\n') && !rendered.contains('\r')
}
