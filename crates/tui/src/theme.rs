//! The theme — "The Ledger and the Forge" (docs/plans/ui-product-pass.md), the terminal
//! translation of the identity the web client already wears. Every colour, style, and glyph
//! the TUI draws lives here; `render.rs`, `chat.rs`, and `screens/*.rs` reference these names
//! and never construct a `Color` of their own (pinned by
//! `theme_is_the_only_place_color_is_constructed` below, and by
//! `docs/design/tui-crate.md`'s "Restyle" amendment).
//!
//! **Named colours to truecolor, a deliberate reversal.** Before this pass, `render.rs`'s own
//! doc comment (now rewritten) argued for named `Color::*` terminal colors only, "never RGB",
//! so the palette would resolve through whatever theme the user's terminal was already
//! configured with. That argument is sound in general and is exactly why v1 chose it — but it
//! is incompatible with a *specific*, *shared* identity: "iron at night" is graphite `#1c2126`
//! and incandescent `#ff7a1a`, not "whatever blue the user's terminal calls cyan". The web
//! client committed to these exact hexes (`web/src/index.css`); a TUI restyle that kept named
//! colors would not be the same product wearing a second skin, it would be a different, looser
//! palette that happens to reuse some of the same words. So this module trades portability for
//! fidelity: every token below is `Color::Rgb`, sourced byte-for-byte from `index.css`'s dark
//! "iron at night" block (`:root`, the identity — the light "workbench daylight" twin is not
//! ported; see this file's "why dark only" note below). The honest cost, stated rather than
//! hidden: a terminal with no truecolor support (a bare `TERM=xterm`, some CI logs, old serial
//! consoles) will not render these hexes faithfully — `crossterm` and the terminal itself are
//! left to downsample as they see fit, same as any other truecolor TUI (this crate joins that
//! majority deliberately; it took no dependency and changed no capability negotiation to do
//! it). Recorded as a tradeoff in `docs/design/tui-crate.md`'s amendment, not smoothed over.
//!
//! **Why dark only, not both themes.** `render.rs`'s pre-existing doc comment also argued "one
//! deliberate palette, no theme system" (spec §5.5 (v2)): a theme system with one theme is
//! scaffolding, and pi's hot-reloading theme machinery is exactly what v2 deferred. That
//! argument survives this pass untouched — this module ports ONE theme, "iron at night" (the
//! web identity's default and the one the product-pass calls "the identity"), not its light
//! twin. A terminal's own light/dark preference is already a theme system of sorts; asking it
//! to also honor a second, in-app toggle is the scaffolding spec §5.5 (v2) declined.
//!
//! **The heat/steel rule (binding, verbatim from `web/src/ui/README.md`):** heat means
//! happening/do — live activity, the one thing in flight right now, and the primary
//! affirmative action. steel means where/what — structure, identity, selection, idle
//! affordances. Applied here exactly as `web/src/ui/ToolCard.tsx` and `web/src/ui/Composer.tsx`
//! apply it, with one named, deliberate relaxation: the low-level `/context`/`/wire` inspector
//! (`render.rs`'s `surface_style`) colors five *participant* roles for visual distinction, not
//! five *states* — heat/steel purity does not answer "what color is a `Shadow` row", so that
//! one function reuses the palette's five roles as distinguishing labels rather than as
//! heat-vs-steel judgments. Named here so it reads as a decision, not a lapse.

use ratatui::style::{Color, Modifier, Style};

// =========================================================================================
// THE PALETTE — every value copied verbatim from `web/src/index.css`'s `:root` block (dark
// "iron at night", the identity), each with its own token name in a comment so the two files
// can be diffed by eye. `docs/plans/ui-product-pass.md`'s palette table is the binding source;
// `index.css` is where the same table became code first.
// =========================================================================================

/// `--surface-page` (index.css `:root`). Not painted as a screen-wide background — this crate
/// draws no full-screen fill (see this module's top doc comment on named-vs-RGB) — kept for
/// provenance completeness and for the one place a modal box might reach for it later.
pub const SURFACE_PAGE: Color = Color::Rgb(0x1c, 0x21, 0x26);
/// `--surface-card` (index.css `:root`) — currently unused by any drawn `Block` (no crate code
/// paints a background fill today); kept named so a future card-style panel has the right hex
/// on hand rather than inventing one.
pub const SURFACE_CARD: Color = Color::Rgb(0x23, 0x2a, 0x30);
/// `--surface-well` (index.css `:root`) — see [`SURFACE_CARD`]'s note; the inset-fill role.
pub const SURFACE_WELL: Color = Color::Rgb(0x2b, 0x33, 0x39);

/// `--text-body` (index.css `:root`) — ordinary ink. Not applied as an explicit foreground
/// anywhere today (plain `Style::new()` already resolves to the terminal's own foreground,
/// which this crate leaves alone by the same portability argument this module's top doc
/// comment makes for backgrounds); kept named for the same completeness reason as the
/// surfaces above.
pub const TEXT_BODY: Color = Color::Rgb(0xe6, 0xea, 0xee);
/// `--text-strong` (index.css `:root`) — the user's own words "read as the strongest thing on
/// screen" (`render.rs`'s pre-existing comment on the user gutter, kept verbatim): applied to
/// the user chat item's body text.
pub const TEXT_STRONG: Color = Color::Rgb(0xf7, 0xf9, 0xfb);
/// `--text-muted` (index.css `:root`) — [`dim`]'s foreground: seq numbers, journal lines,
/// labels, notices, the composer's idle chrome.
pub const TEXT_MUTED: Color = Color::Rgb(0x8d, 0x98, 0xa4);

/// `--heat` (index.css `:root`) — incandescent; live activity and the primary action ONLY
/// (the heat/steel rule, this module's top doc comment).
pub const HEAT: Color = Color::Rgb(0xff, 0x7a, 0x1a);
/// `--heat-core` (index.css `:root`) — heat's own white-hot centre: the gauge's `hot` state
/// ramps toward this, nothing else does.
pub const HEAT_CORE: Color = Color::Rgb(0xff, 0xd6, 0xa5);
/// `--steel` (index.css `:root`) — cool structure: links, seq numbers, idle affordances,
/// selection cursors.
pub const STEEL: Color = Color::Rgb(0x6f, 0xa8, 0xdc);

/// `--good` (index.css `:root`) — patina, not an RGB primary (product-pass's self-critique).
pub const GOOD: Color = Color::Rgb(0x5f, 0xbf, 0x9f);
/// `--bad` (index.css `:root`) — see [`GOOD`]'s note.
pub const BAD: Color = Color::Rgb(0xe5, 0x53, 0x3d);

/// `--rule` (index.css `:root`) — soft, never a stark hairline (product-pass's self-critique:
/// not the third AI default). Currently unused as an explicit foreground for the reason
/// [`SURFACE_CARD`] documents; kept for the same completeness reason.
pub const RULE: Color = Color::Rgb(0x2f, 0x38, 0x41);
/// `--rule-strong` (index.css `:root`) — see [`RULE`]'s note.
pub const RULE_STRONG: Color = Color::Rgb(0x3f, 0x4a, 0x55);

/// The heat gauge's `warm` fill — `web/src/ui/Composer.tsx`'s `HEAT_FILL_CLASS.warm`,
/// `color-mix(in srgb, var(--heat) 50%, var(--steel))`, computed once by hand here because
/// ratatui has no `color-mix` (a straight per-channel average of [`HEAT`] and [`STEEL`], which
/// is what an even `color-mix` reduces to in `srgb`).
pub const HEAT_WARM_MIX: Color = Color::Rgb(183, 145, 123);

// =========================================================================================
// GLYPHS — unchanged from v1 except where noted; kept here so every visible mark the crate
// draws has one home.
// =========================================================================================

/// A still-running tool card's glyph (unchanged from v1 — the first braille-spinner frame,
/// static on the card itself; the status bar owns the animated one).
pub const GLYPH_RUNNING: &str = "⠋";
/// A resolved-Ok tool card's glyph (unchanged from v1).
pub const GLYPH_OK: &str = "✓";
/// A failed tool card's glyph (unchanged from v1).
pub const GLYPH_FAILED: &str = "✗";
/// A skipped (synthetic) tool card's glyph (unchanged from v1).
pub const GLYPH_SKIPPED: &str = "⊘";

/// The heat gauge's filled cell (`U+2588 FULL BLOCK`) — `web/src/ui/Composer.tsx`'s
/// `data-heat-fill` bar, one terminal cell standing in for one slice of the CSS width.
pub const GAUGE_FILLED: char = '█';
/// The heat gauge's empty cell (`U+2591 LIGHT SHADE`) — the bar's `bg-surface-well` track.
pub const GAUGE_EMPTY: char = '░';
/// The heat gauge's `unknown`-state cell (`U+00B7 MIDDLE DOT`) — the dashed empty outline
/// `Composer.tsx`'s `HeatGauge` draws when there is nothing to measure ("the dashes are the
/// point").
pub const GAUGE_UNKNOWN: char = '·';
/// The heat gauge's width in terminal cells — the terminal-scale stand-in for the web gauge's
/// `w-24` (96px) track; ten cells is wide enough to read individual 10%-steps and narrow
/// enough to leave room on an 80-column status line.
pub const GAUGE_WIDTH: usize = 10;

// =========================================================================================
// STYLE HELPERS — the named roles every call site reaches for, so "which token means what"
// is answered once, here, rather than re-derived at each `Style::new().fg(...)` call site.
// =========================================================================================

/// The dim style for structural chrome: `seq` numbers, journal lines, labels, notices, idle
/// borders. [`TEXT_MUTED`] plus the terminal's own dim modifier — the modifier is kept
/// alongside the explicit color (rather than replaced by it) so a non-truecolor terminal that
/// downsamples [`TEXT_MUTED`] oddly still reads the role as "dimmer than the rest" from the
/// modifier alone.
#[must_use]
pub fn dim() -> Style {
    Style::new().fg(TEXT_MUTED).add_modifier(Modifier::DIM)
}

/// The live/doing style — heat, no modifier (spec's running spinner, the running tool card,
/// the composer's running chrome, the approval modal's border: everything that is happening
/// right now).
#[must_use]
pub fn heat() -> Style {
    Style::new().fg(HEAT)
}

/// The structure/idle style — steel (the user gutter, the welcome wordmark, picker selection
/// markers, the active-model name, inline code, recovery hints: everything that names what or
/// where without claiming something is in flight).
#[must_use]
pub fn steel() -> Style {
    Style::new().fg(STEEL)
}

/// The success style — good (resolved-Ok tool cards).
#[must_use]
pub fn good() -> Style {
    Style::new().fg(GOOD)
}

/// The failure style — bad (failed tool cards, `RpcError` banners, the "not delivered" local-
/// echo marker, honest non-ascii/general warning lines — the same "failure grammar" role
/// `web/src/index.css`'s `[data-sanitize-flag]` rule documents).
#[must_use]
pub fn bad() -> Style {
    Style::new().fg(BAD)
}

/// The neutral style for a card that did not run — "did not run" is not a failure and not a
/// success (`web/src/ui/ToolCard.tsx`'s `STATE_SURFACE.skipped` doc, verbatim: "the one
/// neutral"), so a skipped/denied tool card reads muted rather than warned.
#[must_use]
pub fn muted() -> Style {
    Style::new().fg(TEXT_MUTED)
}

/// The strong style — the user's own words, full-strength ink plus bold.
#[must_use]
pub fn strong() -> Style {
    Style::new().fg(TEXT_STRONG).add_modifier(Modifier::BOLD)
}

// =========================================================================================
// THE HEAT GAUGE — the signature (product-pass "Signature" item 2). The decision half is
// ported from `web/src/ui/heat.ts`'s pure functions, kept separate from the markup exactly as
// that file is kept separate from `web/src/ui/Composer.tsx` (its own header doc explains why:
// so the reading can be exercised directly, with no widget in the way). `render.rs`'s
// `heat_gauge_spans` is this crate's `Composer.tsx` — it draws what this section decides.
// =========================================================================================

/// Where `warm` begins, as a percent of the body budget — `web/src/ui/heat.ts`'s
/// `HEAT_WARM_PERCENT`, itself `crates/core/src/config.rs`'s `COMPACTION_TARGET_PERCENT`.
pub const HEAT_WARM_PERCENT: u32 = 60;
/// Where `hot` begins, as a percent of the body budget — `web/src/ui/heat.ts`'s
/// `HEAT_HOT_PERCENT`, itself `crates/core/src/config.rs`'s `COMPACTION_TRIGGER_PERCENT`.
pub const HEAT_HOT_PERCENT: u32 = 85;

/// The gauge's five states — `web/src/ui/heat.ts`'s `HeatState`, verbatim.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HeatState {
    /// At or under the harness's own post-compaction resting level.
    Cold,
    /// Above [`HEAT_WARM_PERCENT`], below [`HEAT_HOT_PERCENT`].
    Warm,
    /// At or above [`HEAT_HOT_PERCENT`] — the preventive compaction trigger's own threshold.
    Hot,
    /// A compaction is the most recent thing that happened on this session.
    Quenched,
    /// Nothing to read — see [`UnknownReason`] for which fact is missing.
    Unknown,
}

/// Why a reading is [`HeatState::Unknown`] — `web/src/ui/heat.ts`'s `UnknownReason`, verbatim:
/// two different missing facts, never conflated into the same sentence.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UnknownReason {
    /// The session's model has no known context window.
    NoWindow,
    /// A window is known, but no token sample has arrived yet.
    NoUsage,
}

/// What the gauge draws — `web/src/ui/heat.ts`'s `HeatReading`, ported as a plain struct
/// rather than a discriminated union (Rust's exhaustive `match` on [`HeatState`] gives the
/// same "unknown has no fill" guarantee the TypeScript union gives by construction, so
/// `percent`/`reason` stay plain `Option`s rather than a hand-rolled enum-of-variants).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct HeatReading {
    /// The state this reading is in.
    pub state: HeatState,
    /// `0`-`100`, `None` only for [`HeatState::Unknown`] (never a fabricated zero — Global
    /// Constraint 10's "null in, unknown out", the same ruling `heat.ts`'s header doc states).
    pub percent: Option<u32>,
    /// `Some` only for [`HeatState::Unknown`] — which fact is missing.
    pub reason: Option<UnknownReason>,
}

/// Everything the gauge needs, and nothing else — `web/src/ui/heat.ts`'s `HeatInput`.
#[derive(Clone, Copy, Debug, Default)]
pub struct HeatInput {
    /// How many tokens the live context body currently holds — the NEWEST
    /// `MetricSample::Tokens` reading, not the running session-spend fold (`App::tokens`'s
    /// `TokenTotals`, which feeds the status bar's separate "N in / N out" segment).
    pub body_tokens: Option<u64>,
    /// The session's configured context window (`SessionSummary.context_window`), or `None`
    /// when the client was never told one — ordinary for a model with no known window, not a
    /// degraded state.
    pub body_budget: Option<u32>,
    /// Whether a compaction is the most recent thing that happened on this session.
    pub just_compacted: bool,
}

/// The gauge's whole decision, in one total function — `web/src/ui/heat.ts`'s `heatReading`,
/// ported line for line including its ordering argument: `unknown` is checked before
/// `quenched`, because a gauge with no budget has no fill to have dropped.
#[must_use]
pub fn heat_reading(input: HeatInput) -> HeatReading {
    let budget = match input.body_budget {
        Some(budget) if budget > 0 => budget,
        _ => {
            return HeatReading {
                state: HeatState::Unknown,
                percent: None,
                reason: Some(UnknownReason::NoWindow),
            };
        }
    };
    let tokens = match input.body_tokens {
        Some(tokens) => tokens,
        None => {
            return HeatReading {
                state: HeatState::Unknown,
                percent: None,
                reason: Some(UnknownReason::NoUsage),
            };
        }
    };
    let percent = ((tokens.min(u64::from(budget)) * 100) / u64::from(budget)) as u32;
    let state = if input.just_compacted {
        HeatState::Quenched
    } else if percent >= HEAT_HOT_PERCENT {
        HeatState::Hot
    } else if percent >= HEAT_WARM_PERCENT {
        HeatState::Warm
    } else {
        HeatState::Cold
    };
    HeatReading {
        state,
        percent: Some(percent),
        reason: None,
    }
}

/// The gauge's own visible label — `web/src/ui/heat.ts`'s `heatLabel`: the percent when there
/// is one, otherwise one of two honest sentences per `reading.reason`.
#[must_use]
pub fn heat_label(reading: HeatReading) -> String {
    match reading.percent {
        Some(percent) => format!("{percent}%"),
        None => match reading.reason {
            Some(UnknownReason::NoWindow) | None => "no window".to_string(),
            Some(UnknownReason::NoUsage) => "no usage yet".to_string(),
        },
    }
}

/// One step along the `hot` state's colour ramp, [`HEAT`] at `t=0` to [`HEAT_CORE`] at `t=1` —
/// `web/src/ui/Composer.tsx`'s `HEAT_FILL_CLASS.hot`,
/// `linear-gradient(90deg,var(--heat),var(--heat-core))`, sampled once per gauge cell because a
/// single terminal cell cannot itself carry a gradient. The one place this module destructures
/// a literal `Color::Rgb` outside the palette constants above, kept here rather than in
/// `render.rs` so every `Color::` token in the crate stays inside this file (see the crate-wide
/// grep test in `render.rs`'s test module).
#[must_use]
pub fn heat_gradient_step(t: f64) -> Color {
    let t = t.clamp(0.0, 1.0);
    let mix =
        |from: u8, to: u8| (f64::from(from) + (f64::from(to) - f64::from(from)) * t).round() as u8;
    let (Color::Rgb(fr, fg, fb), Color::Rgb(tr, tg, tb)) = (HEAT, HEAT_CORE) else {
        unreachable!("HEAT and HEAT_CORE are both Color::Rgb literals defined above")
    };
    Color::Rgb(mix(fr, tr), mix(fg, tg), mix(fb, tb))
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- The theme boundary itself (deliverable 1: "no ad-hoc `Color::` literals left in
    // render.rs/chat.rs/screens/") ------------------------------------------------------

    /// Walks every `.rs` file under this crate's `src/`, this file excepted, and asserts none
    /// of them spells the literal `Color::` — the one substring every `ratatui::style::Color`
    /// CONSTRUCTOR uses (`Color::Rgb(...)`, `Color::Cyan`, …). A call site that wants a color
    /// reaches for a `theme::` name instead (a constant, or a role helper like [`heat`]);
    /// nothing outside this file is allowed to mint one directly. Doc comments count too —
    /// prose that needs to SAY the token spells it without the `::` (e.g. "named-color set"),
    /// which is why this file's own top doc comment was written the way it was.
    #[test]
    fn color_literals_live_only_in_theme_rs() {
        let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let this_file = std::path::Path::new(file!())
            .canonicalize()
            .unwrap_or_else(|_| src_dir.join("theme.rs"));
        let mut offenders = Vec::new();
        walk(&src_dir, &this_file, &mut offenders);
        assert!(
            offenders.is_empty(),
            "found `Color::` outside theme.rs — move these to a theme.rs token:\n{}",
            offenders.join("\n")
        );
    }

    /// Recursive directory walk for [`color_literals_live_only_in_theme_rs`]. `Vec`, not
    /// `HashMap`/`HashSet` (workspace invariant: no unordered iteration where it could reach
    /// a rendered string) — here it only reaches a test failure message, but the habit costs
    /// nothing to keep.
    fn walk(dir: &std::path::Path, skip: &std::path::Path, offenders: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut paths: Vec<_> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
        paths.sort();
        for path in paths {
            if path.is_dir() {
                walk(&path, skip, offenders);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            if path.canonicalize().is_ok_and(|p| p == skip) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            for (i, line) in text.lines().enumerate() {
                if line.contains("Color::") {
                    offenders.push(format!("{}:{}: {}", path.display(), i + 1, line.trim()));
                }
            }
        }
    }

    // --- The heat gauge's decision (ported from `web/src/ui/heat.test.ts`'s own cases) ----

    #[test]
    fn no_budget_reads_unknown_no_window_regardless_of_tokens() {
        let reading = heat_reading(HeatInput {
            body_tokens: Some(500),
            body_budget: None,
            just_compacted: false,
        });
        assert_eq!(reading.state, HeatState::Unknown);
        assert_eq!(reading.percent, None);
        assert_eq!(reading.reason, Some(UnknownReason::NoWindow));
        assert_eq!(heat_label(reading), "no window");
    }

    #[test]
    fn a_budget_with_no_sample_yet_reads_unknown_no_usage() {
        let reading = heat_reading(HeatInput {
            body_tokens: None,
            body_budget: Some(200_000),
            just_compacted: false,
        });
        assert_eq!(reading.state, HeatState::Unknown);
        assert_eq!(reading.reason, Some(UnknownReason::NoUsage));
        assert_eq!(heat_label(reading), "no usage yet");
    }

    #[test]
    fn below_warm_reads_cold() {
        let reading = heat_reading(HeatInput {
            body_tokens: Some(10_000),
            body_budget: Some(200_000),
            just_compacted: false,
        });
        assert_eq!(reading.state, HeatState::Cold);
        assert_eq!(reading.percent, Some(5));
    }

    #[test]
    fn at_the_warm_threshold_reads_warm_not_cold() {
        let reading = heat_reading(HeatInput {
            body_tokens: Some(120_000),
            body_budget: Some(200_000),
            just_compacted: false,
        });
        assert_eq!(reading.state, HeatState::Warm);
        assert_eq!(reading.percent, Some(60));
    }

    #[test]
    fn at_the_hot_threshold_reads_hot_not_warm() {
        let reading = heat_reading(HeatInput {
            body_tokens: Some(170_000),
            body_budget: Some(200_000),
            just_compacted: false,
        });
        assert_eq!(reading.state, HeatState::Hot);
        assert_eq!(reading.percent, Some(85));
    }

    #[test]
    fn fill_clamps_at_100_percent_past_the_budget() {
        let reading = heat_reading(HeatInput {
            body_tokens: Some(999_999),
            body_budget: Some(200_000),
            just_compacted: false,
        });
        assert_eq!(reading.percent, Some(100));
        assert_eq!(reading.state, HeatState::Hot);
    }

    // `unknown` outranks `quenched`: a drop needs a fill to have dropped from, and a gauge
    // with no budget has none (heat.ts's own ordering argument, ported here).
    #[test]
    fn just_compacted_with_no_budget_still_reads_unknown() {
        let reading = heat_reading(HeatInput {
            body_tokens: None,
            body_budget: None,
            just_compacted: true,
        });
        assert_eq!(reading.state, HeatState::Unknown);
    }

    #[test]
    fn just_compacted_with_a_real_reading_reads_quenched() {
        let reading = heat_reading(HeatInput {
            body_tokens: Some(10_000),
            body_budget: Some(200_000),
            just_compacted: true,
        });
        assert_eq!(reading.state, HeatState::Quenched);
        assert_eq!(reading.percent, Some(5));
    }

    #[test]
    fn heat_gradient_step_runs_from_heat_to_heat_core() {
        assert_eq!(heat_gradient_step(0.0), HEAT);
        assert_eq!(heat_gradient_step(1.0), HEAT_CORE);
        // Clamped, not extrapolated, past either end.
        assert_eq!(heat_gradient_step(-1.0), HEAT);
        assert_eq!(heat_gradient_step(2.0), HEAT_CORE);
    }
}
