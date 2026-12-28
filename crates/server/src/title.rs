//! `SessionSummary.title` (ui-mac-native-plan.md T1): derives a session's title at response
//! time, never persisted — the same pattern `AgentIngredients::context_window` set for
//! `SessionSummary.context_window` (`crates/server/src/dispatch.rs`'s own doc on that field).
//!
//! The rule: a session's title is the first line of the FIRST human-origin `UserMessage` that
//! has any text. A prompt with no text (an image alone, or only whitespace) has no title of its
//! own, so it is skipped and a later prompt can name the session. The web client applies the
//! same rule to the event stream (`web/src/projection/title.ts`), so a title does not change
//! under the sidebar when the next `session/list` answer arrives.
//!
//! `SessionStore` stays config-and-vocabulary-blind; this module is the one place that
//! content is turned into a short string, and it has no side effects and no IO of its own.
//! `dispatch.rs`'s `title_for` passes `session_title` to `SessionStore::find_human_message`
//! as its `pick` closure: the store reads the human messages off disk in log order, one at a
//! time, and stops at the first one `session_title` answers `Some` for.

use hephaestus_events::ContentBlock;

/// The restyled sidebar's task-title card is a fixed-width slot, not free text, so the cap is
/// a real number rather than "long enough" — provenance below, not "seemed reasonable"
/// (CLAUDE.md's own rule on constants).
///
/// `opencode` (a sibling harness in this workspace, `../opencode`) instructs its own
/// title-generation model to keep a session title to "<=50 characters"
/// (`packages/core/src/plugin/agent.ts:48`, the `PROMPT_TITLE` constant's own `<task>` block)
/// — the closest peer default on record for exactly this artifact, a session/thread title,
/// even though that title is LLM-generated rather than sliced verbatim the way this one is.
///
/// `t3code` (the other sibling, `../t3code`) does not cap a thread title at the point it is
/// stored — `packages/contracts/src/relay.ts`'s `threadTitle: TrimmedNonEmptyString` carries no
/// `maxLength`. It caps title-SHAPED push-notification text instead, several unrelated fields
/// at once (`projectTitle`/`threadTitle`/`modelTitle`/`title`/`subtitle`/`body`), at
/// `MAX_SUMMARY_TEXT_LENGTH = 120` (`infra/relay/src/agentActivity/
/// agentActivityPayloads.ts:43`) — a wider, notification-sized bound for a different purpose,
/// not a cap on the title artifact itself.
///
/// 50 is used here, opencode's number: it is a cap on the SAME artifact (a session's own
/// title, not a notification body), and it comfortably fits the restyled sidebar's card —
/// `clamp(260px, 24vw, 340px)` wide (`docs/plans/ui-mac-native-plan.md`, "Target spec" →
/// "Layout", and D9) — at the card's own body text size, with room left for the "Working Nm" /
/// child-count copy the same card also renders (D9).
pub(crate) const SESSION_TITLE_MAX_CHARS: usize = 50;

/// Derives `SessionSummary.title` from one human-origin `UserMessage`'s content — `None` if
/// nothing usable remains. Pure: no IO, no clock (`SessionStore::find_human_message` is the
/// caller that reads the blocks off disk and offers them one message at a time; this just
/// turns one message's blocks into a string).
///
/// 1. Join every `ContentBlock::Text` block's text with `" "`, excluding `Thinking`/`Image` —
///    verbatim the join `crates/tui/src/chat.rs`'s `text_of` and
///    `web/src/projection/tools.ts`'s `textOf` both already use, so the three stay the same
///    shape instead of inventing a fourth join rule for the identical input.
/// 2. Take the first non-blank line (`\r\n` and `\n` treated the same — split on either byte,
///    which collapses a `\r\n` pair to one boundary for free), trimmed.
/// 3. Cap it at [`SESSION_TITLE_MAX_CHARS`] **characters**, via `.chars().take(n)` — cut on a
///    char boundary by construction, never mid multi-byte codepoint — with no ellipsis; the
///    client clips overflow with CSS. Prefer the last whole word and drop trailing space.
///    A long unbroken token still uses the scalar limit.
/// 4. `None` if nothing remains after trimming (whitespace-only input, or no `Text` block at
///    all — an image-only prompt). `None` is not final for the session: `find_human_message`
///    moves on to the next human message, so the title is the first human message this
///    answers `Some` for.
pub(crate) fn session_title(blocks: &[ContentBlock]) -> Option<String> {
    let joined: String = blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.as_str()),
            ContentBlock::Thinking { .. } | ContentBlock::Image { .. } => None,
        })
        .collect::<Vec<_>>()
        .join(" ");

    let first_line = joined
        .split(['\r', '\n'])
        .map(str::trim)
        .find(|line| !line.is_empty())?;

    let mut chars = first_line.chars();
    let mut capped: String = chars.by_ref().take(SESSION_TITLE_MAX_CHARS).collect();
    if let Some(next) = chars.next() {
        if !next.is_whitespace()
            && !capped.ends_with(char::is_whitespace)
            && let Some(boundary) = capped.rfind(char::is_whitespace)
        {
            capped.truncate(boundary);
        }
        capped.truncate(capped.trim_end().len());
    }
    if capped.is_empty() {
        None
    } else {
        Some(capped)
    }
}

#[cfg(test)]
mod tests {
    use hephaestus_events::BlobHash;

    use super::*;

    /// Table tests (brief's own list): plain line; leading blank lines; CRLF; multi-line (only
    /// the first counts); multiple text blocks joined; image-only -> `None`; whitespace-only ->
    /// `None`. The eighth case — a cap landing mid multi-byte character — needs a dynamically
    /// built input and gets its own test, `caps_on_a_char_boundary_through_a_multi_byte_
    /// character` below, rather than a table row.
    #[test]
    fn session_title_covers_the_table() {
        let cases: Vec<(&str, Vec<ContentBlock>, Option<&str>)> = vec![
            (
                "plain line",
                vec![ContentBlock::text("Investigate system gaps")],
                Some("Investigate system gaps"),
            ),
            (
                "leading blank lines",
                vec![ContentBlock::text("\n\n  \nHello there")],
                Some("Hello there"),
            ),
            (
                "CRLF treated the same as LF",
                vec![ContentBlock::text("Hello\r\nWorld")],
                Some("Hello"),
            ),
            (
                "multi-line: only the first line counts",
                vec![ContentBlock::text("First line\nSecond line\nThird line")],
                Some("First line"),
            ),
            (
                "multiple text blocks joined with a space before line-splitting",
                vec![ContentBlock::text("Hello"), ContentBlock::text("world")],
                Some("Hello world"),
            ),
            (
                "image-only first prompt has nothing textual to title with",
                vec![ContentBlock::Image {
                    hash: BlobHash::new("a".repeat(64)),
                    mime: "image/png".to_string(),
                    width: 1,
                    height: 1,
                }],
                None,
            ),
            (
                "whitespace-only content",
                vec![ContentBlock::text("   \n\t  \n   ")],
                None,
            ),
        ];

        for (name, blocks, expected) in cases {
            assert_eq!(
                session_title(&blocks),
                expected.map(str::to_string),
                "case {name:?}"
            );
        }
    }

    /// A cap that lands in the middle of a multi-byte character (CJK here; an emoji would be
    /// the same story) must still cut on a char boundary. `.chars().take(n)` always yields
    /// complete Unicode scalar values, so this can never panic or split a codepoint's bytes the
    /// way a byte-indexed `&s[..n]` would — this test is the regression pin against reaching
    /// for that instead.
    #[test]
    fn avoids_cutting_a_word() {
        let prefix = "a".repeat(47);
        assert_eq!(
            session_title(&[ContentBlock::text(format!("{prefix} word"))]),
            Some(prefix)
        );
    }

    #[test]
    fn caps_on_a_char_boundary_through_a_multi_byte_character() {
        let long_line = "字".repeat(SESSION_TITLE_MAX_CHARS + 2);
        let blocks = vec![ContentBlock::text(long_line)];

        let title = session_title(&blocks).expect("non-empty input");
        assert_eq!(title.chars().count(), SESSION_TITLE_MAX_CHARS);
        assert_eq!(title, "字".repeat(SESSION_TITLE_MAX_CHARS));
    }
}
