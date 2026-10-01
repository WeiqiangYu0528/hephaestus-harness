// @ts-check
// Every SHARED or TUNABLE timeout, bound and fixed measurement this shell defines lives HERE, so
// Global Constraint 12 ("constants cite provenance") is auditable by reading one file -- the same discipline
// `web/src/constants.ts` applies for the web client and `crates/core/src/config.rs` applies for
// the Rust workspace (its `every_constant_has_a_provenance_comment` test is the precedent this
// file has no equivalent test for yet, being empty). A value PRIVATE to one module may stay beside
// its one use: `badge.js`, `gui.js` and `project.js` each keep a few (a poll interval, a URL
// pattern, a recents cap). This header used to say "and nowhere else", which those modules never
// honoured; amended 2026-10-01 (adversarial review B) to say what the tree actually does, with no
// code moved.
//
// Each constant added here must carry a `PROVENANCE:` comment naming the harness, incident, or
// measurement it came from; where none exists, the comment says `PROVENANCE: NONE.` and explains
// the bound.
//
// Later tasks add to it, never elsewhere:
//   - Task 2: `GUI_SPAWN_TIMEOUT_MS`, the stderr ring-buffer cap (`gui.js`). Landed below.
//   - Task 3: the default window size (`window.js`). Landed below.
//   - ui-mac-native-plan.md Task 8: the traffic-light position and the two window background
//     colors (`chrome.js`). Landed below.

/**
 * Bound on how long `spawnGui` (`gui.js`) waits for `hephaestus gui`'s first stdout line
 * before giving up (electron-shell.md §2.2's fourth failure row: "Neither within
 * `GUI_SPAWN_TIMEOUT`").
 *
 * PROVENANCE: `hephaestus gui`'s own client loop (`discover_or_start`,
 * `crates/cli/src/main.rs`) is bounded by `crates/gateway/src/config.rs`'s
 * `DAEMON_START_TIMEOUT` (10s, itself provenanced there to jcode's readiness pipe and codex's
 * `START_TIMEOUT`) times `DISCOVERY_ATTEMPTS` (3, a lost daemon-start-race retry count) — 30s
 * worst case, e.g. a daemon that repeatedly loses the `hard_link` start race (spec §6.5). This
 * shell-side bound must exceed that worst case, or it would time out a `gui` invocation that
 * was still legitimately retrying; 35s adds 5s of headroom for the process spawn/exec overhead
 * this process does not control.
 */
export const GUI_SPAWN_TIMEOUT_MS = 35_000;

/**
 * Cap, in UTF-16 code units, on the stderr ring buffer `spawnGui` (`gui.js`) keeps while
 * waiting on `hephaestus gui` (electron-shell.md §2.2: "stderr is captured, never parsed …
 * Bounded ring buffer — a child that floods stderr must not grow the shell's heap").
 *
 * PROVENANCE: matches this workspace's own `MAX_READY_LINE_BYTES`
 * (`crates/cli/src/main.rs`) and `MAX_HEAD_BYTES` (`crates/gateway/src/config.rs`), both 8
 * KiB — headroom for `discover_or_start`'s own per-attempt diagnostic lines (at most
 * `DISCOVERY_ATTEMPTS` = 3, each one short sentence) plus a `SpawnError::Died` log tail, which
 * `tail_of_log` itself caps at 4 KiB (`TAIL_BYTES`, `crates/cli/src/main.rs`).
 */
export const STDERR_RING_BUFFER_CHARS = 8192;

/**
 * Default width and height, in pixels, of the shell's one `BrowserWindow` (`window.js`,
 * electron-shell.md §1.1's window). Nothing in the spec rules an exact figure — it is a plain
 * `BrowserWindow` constructor option, not a security-relevant bound — but Global Constraint 12
 * still applies to it: a number with no provenance comment is exactly the "seemed reasonable"
 * CLAUDE.md forbids.
 *
 * PROVENANCE: `../opencode/packages/desktop/src/main/windows.ts:171-172` —
 * `defaultWidth: 1280, defaultHeight: 800` for opencode's own main chat window, the peer this
 * shell is closest in shape to (a single window onto a chat-first web app, no native chrome to
 * lay out around it — electron-shell.md's own §1.1 and §5.3 already cite the same file for the
 * load-bearing rulings). Checked against the rest of the corpus rather than picked in isolation:
 * hermes's `520x720` (`../hermes-agent/apps/desktop/electron/main.ts:7274-7275`, `:8151-8152`,
 * `:8257-8258`) is a secondary/dashboard window's size, not its main one, so it is not a
 * comparable figure; t3code's `1100x780`
 * (`../t3code/apps/desktop/src/electron/ElectronWindow.test.ts:57-58`, `:85-86`) is the one other
 * main-window figure in the corpus and would have served equally well — opencode's number is
 * chosen only because it is the peer already cited for this window's other decisions.
 */
export const DEFAULT_WINDOW_WIDTH = 1280;

/** Same provenance and citation as {@link DEFAULT_WINDOW_WIDTH}. */
export const DEFAULT_WINDOW_HEIGHT = 800;

/**
 * Where the macOS traffic lights sit, in pixels from the window's top-left corner
 * (`chrome.js`'s `trafficLightPosition`). Frozen: `chrome.js` hands each window its own copy.
 *
 * PROVENANCE: the screenshot ui-mac-native-plan.md's restyle was built against
 * (`images/1.webp`) measures at about `{x: 16, y: 16}`, with a 44px-tall traffic-light strip
 * (`failure.js`'s own drag-strip height cites the same figure). Checked against the corpus's two
 * closest peers rather than picked in isolation: t3code's `hiddenInset` branch uses
 * `{x: 16, y: 18}` (`../t3code/apps/desktop/src/window/DesktopWindow.ts:214-217`) and opencode's
 * `hidden` window uses `{x: 14, y: 14}` (`../opencode/packages/desktop/src/main/windows.ts:186-190`)
 * — both within two pixels of the screenshot measurement on both axes, so the measured figure is
 * not an outlier. The screenshot's own number is used rather than averaging the three, since it is
 * the thing this restyle is matching against; t3code's `y: 18` is additionally for a sibling
 * `hiddenInset` window, not a strictly closer match than opencode's `y: 14` is, so there is no
 * peer tiebreaker that would move the figure either direction.
 */
export const TRAFFIC_LIGHT_POSITION = Object.freeze({ x: 16, y: 16 });

/**
 * The `BrowserWindow`'s own initial background color in a light appearance — read once at
 * construction, before any page exists, so it is what paints for the one frame between the window
 * appearing and the page's first paint (`chrome.js`'s `backgroundColor`).
 *
 * PROVENANCE: matches `--surface-page` in `web/src/index.css` (`#ffffff` light / `#1c1c1e` dark)
 * so that one frame never flashes a mismatched color while the page's own stylesheet loads. Not a
 * page concern and not read from `web/src/index.css` at runtime — electron/ ships no page assets
 * at all (electron-shell.md §1.3 item 1) — so the two values are kept in sync by this comment,
 * the same discipline this file's own header asks of every provenance comment in this directory.
 */
export const WINDOW_BACKGROUND_LIGHT = "#FFFFFF";

/** The dark value of `--surface-page`; same provenance and citation as {@link WINDOW_BACKGROUND_LIGHT}. */
export const WINDOW_BACKGROUND_DARK = "#1C1C1E";
