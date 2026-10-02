//! The HTML to markdown converter (webfetch.md §7.4, §8): a single-pass tokenizer and an emitter.
//! Pure, linear, no regex and no recursion.
//!
//! **The properties that matter** (§7.4): it drops what a human cannot see, it is total (no input
//! makes it panic) and it is linear (claude-code had to fix a hang on very large pages,
//! `CHANGELOG.md:2886`). Every loop below consumes at least one byte per iteration; the element
//! stack is an explicit `Vec` capped at [`MAX_OPEN_ELEMENTS`]; end tags find their element through
//! per-name open counts and pop, so a pop is paid for by the push it undoes; and every slice is cut
//! at an ASCII delimiter, so none lands inside a character.
//!
//! **Dropped, with everything inside** (§8): `head` (but `<title>` becomes a first line, `Title:
//! …`), `script`, `style`, `noscript`, `template`, `iframe`, `object`, `embed`, `svg`, `math`,
//! `canvas`, `select`, and any element a human cannot see: the `hidden` attribute,
//! `aria-hidden="true"`, `<input type="hidden">`, and an inline `style` that sets `display: none`,
//! `visibility: hidden` or `visibility: collapse`, `!important` included. That list is deepseek's
//! `removeNonVisibleContent` (`packages/web/tool-web/src/fetch.ts:32-50`), whose attribute values
//! are read after character references are decoded, as a browser reads them. `script` and `style`
//! are raw-text elements, skipped up to their matching end tag, so markup inside a script string
//! cannot reopen the page. An element that stays unclosed hides the rest of the document: the
//! converter fails toward less text, never toward showing what was hidden. A hidden element it
//! can no longer track (the stack is full) does the same.
//!
//! **Recovery, not a tree algorithm** (§8): an end tag pops to the nearest open element of its
//! name and is ignored when none is open; a block start closes an open `p`; an `li` closes an open
//! `li` of the same list; void elements are never pushed. Three more rules are the same kind of
//! thing, each cheap and each answering a page that is legal HTML: an `a` closes an open `a`, a
//! `td`, `th` or `tr` closes an open cell or row on top of the stack, and an explicit `<body>`
//! ends a `head` that was never closed (the one case where the hide-the-rest rule would swallow a
//! whole page for an omitted optional end tag). None of these crosses a hidden element.
//!
//! The caller owns the byte budget: output stops as soon as it passes `budget`, and the text it
//! returns never exceeds it (see [`to_markdown`]).

// `to_markdown` has no caller until webfetch-plan.md Task 6 wires it into `fetch.rs`, and an unused
// item in a private module is a `dead_code` warning that `clippy -- -D warnings` rejects. Tests
// exercise all of it, so the allowance is for the non-test build only. Task 6 deletes it.
#![cfg_attr(not(test), allow(dead_code))]

use crate::constants::{MAX_LINK_URL_BYTES, MAX_OPEN_ELEMENTS};
use std::collections::BTreeMap;

/// The converter's result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Converted {
    /// The markdown. Never longer than the `budget` the caller passed, and cut on a line boundary
    /// when one exists in the second half of the budget, else on a character boundary (§3.2,
    /// jcode's `truncate_output`).
    pub text: String,
    /// The converter stopped because it produced more than `budget` bytes.
    pub truncated: bool,
}

/// HTML -> markdown (webfetch.md §8). Total, linear, no recursion.
///
/// `link` resolves an `href` (character references decoded, surrounding whitespace trimmed) to the
/// absolute URL to print, or `None` to print only the anchor text. Task 6 builds it on
/// `FetchUrl::join`, which keeps this module independent of `url.rs`. Whatever the closure
/// returns is checked again here, so a closure that forgets the rule cannot print a
/// non-`http(s)` target or one longer than `MAX_LINK_URL_BYTES`.
///
/// The converter stops as soon as it has produced one byte past `budget` and reports it; the
/// returned text is then cut back to `budget` bytes.
pub fn to_markdown(html: &str, budget: usize, link: &dyn Fn(&str) -> Option<String>) -> Converted {
    let mut converter = Converter::new(budget, link);
    converter.run(html);
    converter.finish()
}

/// Cuts `text` to at most `budget` bytes: on the last newline when it falls in the second half of
/// the budget, else on a character boundary. jcode's `truncate_output`
/// (`crates/jcode-app-core/src/tool/webfetch.rs:182-196`), the rule §3.2 names. Returns whether it
/// cut anything.
pub(crate) fn cut_at_line(text: &mut String, budget: usize) -> bool {
    if text.len() <= budget {
        return false;
    }
    let mut cut = budget;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let cut = match text[..cut].rfind('\n') {
        Some(newline) if newline > budget / 2 => newline,
        _ => cut,
    };
    text.truncate(cut);
    true
}

/// What whitespace is owed before the next thing written. Ordered: a later variant wins.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Pending {
    None,
    Space,
    Newline,
    Blank,
}

/// Where the output cursor is. Newlines are written lazily, only when something follows them, so
/// the output never ends in one and an empty construct can be taken back with a `truncate`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Line {
    /// Nothing written yet.
    Start,
    /// Inside a line.
    Mid,
    /// Just after one newline.
    Break,
    /// Just after a blank line.
    Blank,
}

/// The emitter's state, saved so a construct that turns out empty can be removed whole.
#[derive(Clone, Copy)]
struct Snapshot {
    len: usize,
    pending: Pending,
    line: Line,
    quiet: bool,
}

/// A snapshot taken before an opening marker, and the output length just after it: the construct
/// is empty exactly when the output is still that long when it closes.
#[derive(Clone, Copy)]
struct Mark {
    snap: Snapshot,
    after: usize,
}

/// A fenced block's marks: where its opening fence starts, so a longer fence can be written in.
#[derive(Clone, Copy)]
struct PreMark {
    mark: Mark,
    fence_at: usize,
}

/// What an open element does when it closes.
enum Role {
    /// Nothing: an ordinary inline element, or anything inside a hidden element.
    Plain,
    /// A dropped or hidden element: everything inside it is skipped.
    Hide,
    /// `head`: hides like `Hide`, but a `<title>` inside it is read.
    Head,
    /// A block boundary on close.
    Block,
    /// `h1`-`h6`: closes by taking its `# ` back if nothing followed it.
    Heading(Mark),
    /// `ul` or `ol`: pops its entry of `Converter::lists`.
    List,
    /// `li`: takes its marker back if nothing followed it.
    Item(Mark),
    /// `blockquote`: lowers `quote_depth`.
    Quote,
    /// `pre`: closes the fence.
    Pre(PreMark),
    /// Inline code: the index of its backtick in `Converter::lazy`.
    Code(usize),
    /// `strong` or `em`: the index of its opening marker in `Converter::lazy`, and its closer.
    Wrap(usize, &'static str),
    /// A printing link: the index of its `[` in `Converter::lazy`, and the URL its closer needs.
    Link(usize, String),
    /// `table`: pops its entry of `Converter::tables`.
    Table,
    /// `tr` of a table: writes the separator line after the first row.
    Row,
    /// `td` or `th` of a table: closes the cell on its line.
    Cell,
}

/// One entry of the element stack. `key` is the FNV-1a hash of the lowercased tag name.
struct Open {
    key: u64,
    role: Role,
}

/// An open `ul` or `ol`.
struct ListState {
    ordered: bool,
    /// The number the last item took.
    next: u32,
    /// The stack index of this list's open `li`, if any.
    open_li: Option<usize>,
}

/// An open `table`.
struct TableState {
    /// Cells closed in the current row.
    cells: usize,
    /// Whether the separator line after the first row has been written.
    header_done: bool,
}

/// What a tag name means to the converter.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Head,
    /// Dropped with everything inside.
    Hide,
    Script,
    Style,
    Title,
    /// Never pushed, nothing to print.
    Void,
    Br,
    Hr,
    Img,
    Heading(u8),
    Para,
    /// Any other block-level element of §8's table.
    Block,
    List {
        ordered: bool,
    },
    Item,
    Quote,
    Pre,
    Code,
    Wrap(&'static str),
    Anchor,
    Table,
    Row,
    Cell,
    Other,
}

/// The converter: the output buffer, the emitter state, and the element stack. One value per call.
struct Converter<'a> {
    link: &'a dyn Fn(&str) -> Option<String>,
    budget: usize,
    out: String,
    pending: Pending,
    line: Line,
    /// True right after a line marker (`# `, `- `, `| `), until something is written: whitespace
    /// is dropped and block breaks are skipped (no blank line between `- ` and its first
    /// paragraph).
    quiet: bool,
    /// Opening markers of inline constructs (`**`, `*`, `[`, a code span's backtick) that are not
    /// written yet; the flag marks the code span's. They are written just before the next visible
    /// thing, after any whitespace owed, so `a<b> b</b>` is `a **b**` and an empty `<b></b>`
    /// leaves no trace.
    lazy: Vec<(&'static str, bool)>,
    /// Where the open code span's text starts, once its backtick has been written.
    code_after: Option<usize>,
    stack: Vec<Open>,
    /// How many entries of each name key are open. An end tag with a zero count is ignored without
    /// looking at the stack, which is what keeps the converter linear.
    counts: BTreeMap<u64, u32>,
    lists: Vec<ListState>,
    tables: Vec<TableState>,
    quote_depth: usize,
    /// Open `Hide` and `Head` entries. Text and tags are skipped while it is non-zero.
    hide: usize,
    head_open: usize,
    /// Open printing links and table cells: inside them, line breaks become spaces.
    flat: usize,
    /// Open table cells: inside them `|` is escaped.
    cell: usize,
    /// Open fenced blocks and open inline code spans.
    pre: usize,
    code: usize,
    /// A `\n` straight after `<pre>` is not part of the block (the HTML parser drops it).
    skip_lf: bool,
    /// The last character in a fenced block was `\r`, so a following `\n` is the same newline.
    prev_cr: bool,
    title_seen: bool,
    /// The output passed the budget: stop.
    done: bool,
    /// An element that hides, or sits in one, could not be tracked because the stack is full, so
    /// the rest of the page is hidden: stop reading, then close what is open.
    halt: bool,
}

impl<'a> Converter<'a> {
    fn new(budget: usize, link: &'a dyn Fn(&str) -> Option<String>) -> Self {
        Converter {
            link,
            budget,
            out: String::new(),
            pending: Pending::None,
            line: Line::Start,
            quiet: false,
            lazy: Vec::new(),
            code_after: None,
            stack: Vec::new(),
            counts: BTreeMap::new(),
            lists: Vec::new(),
            tables: Vec::new(),
            quote_depth: 0,
            hide: 0,
            head_open: 0,
            flat: 0,
            cell: 0,
            pre: 0,
            code: 0,
            skip_lf: false,
            prev_cr: false,
            title_seen: false,
            done: false,
            halt: false,
        }
    }
}

// The emitter. Whitespace is a debt (`pending`) paid when the next visible thing is written, so no
// output ever ends in whitespace and an empty construct can be removed with one `truncate`.
impl Converter<'_> {
    fn snapshot(&self) -> Snapshot {
        Snapshot {
            len: self.out.len(),
            pending: self.pending,
            line: self.line,
            quiet: self.quiet,
        }
    }

    /// Take back everything written since `snap`. `snap.len` was a character boundary when it was
    /// taken and the output only grows past it, so the `truncate` cannot panic.
    fn restore(&mut self, snap: Snapshot) {
        self.out.truncate(snap.len);
        self.pending = snap.pending;
        self.line = snap.line;
        self.quiet = snap.quiet;
    }

    fn check_budget(&mut self) {
        if self.out.len() > self.budget {
            self.done = true;
        }
    }

    /// Owe at least `pending` before the next thing written.
    fn want(&mut self, pending: Pending) {
        if pending > self.pending {
            self.pending = pending;
        }
    }

    /// A block boundary: a blank line, a space inside a link or a cell, nothing right after an
    /// opening marker.
    fn block_break(&mut self) {
        if self.quiet {
            return;
        }
        if self.flat > 0 {
            self.want(Pending::Space);
        } else {
            self.want(Pending::Blank);
        }
    }

    /// Write the owed newlines. An owed space is left for `flush`.
    fn settle(&mut self) {
        match self.pending {
            Pending::Newline => self.breaks(1),
            Pending::Blank => self.breaks(2),
            Pending::None | Pending::Space => return,
        }
        self.pending = Pending::None;
    }

    /// Bring the output to `want` newlines (1: a new line, 2: a blank line before it).
    fn breaks(&mut self, want: u8) {
        match (self.line, want) {
            (Line::Start, _) | (Line::Blank, _) | (Line::Break, 1) => {}
            (Line::Break, _) => self.blank_line(),
            (Line::Mid, 1) => {
                self.out.push('\n');
                self.line = Line::Break;
            }
            (Line::Mid, _) => {
                self.out.push('\n');
                self.blank_line();
            }
        }
    }

    /// An empty line. Inside a quote it carries the quote markers, so the quote stays one quote.
    fn blank_line(&mut self) {
        for level in 0..self.quote_depth {
            if level > 0 {
                self.out.push(' ');
            }
            self.out.push('>');
        }
        self.out.push('\n');
        self.line = Line::Blank;
    }

    /// The quote markers and list indentation a content line starts with. `skip_levels` list
    /// levels are left out: a list item's marker sits one level out from its text.
    fn write_prefix(&mut self, skip_levels: usize) {
        for _ in 0..self.quote_depth {
            self.out.push_str("> ");
        }
        for _ in 0..self.lists.len().saturating_sub(skip_levels) {
            self.out.push_str("  ");
        }
    }

    /// Pay what is owed (newlines, then a space), write the line prefix, then any opening markers
    /// still waiting, so the next write is content. It does not look at `hide`: its callers have
    /// already decided that what follows is shown.
    fn flush(&mut self) {
        let space = self.pending == Pending::Space;
        self.settle();
        self.pending = Pending::None;
        if self.line == Line::Mid {
            if space && !self.quiet {
                self.out.push(' ');
            }
        } else {
            self.write_prefix(0);
            self.line = Line::Mid;
        }
        for (marker, code) in self.lazy.drain(..) {
            self.out.push_str(marker);
            if code {
                self.code_after = Some(self.out.len());
            }
        }
    }

    /// One visible character.
    fn put(&mut self, c: char) {
        self.flush();
        self.out.push(c);
        self.quiet = false;
        self.check_budget();
    }

    /// Register the opening marker of an inline construct. It is written when something visible
    /// follows. Returns the construct's index, which `end_lazy` needs.
    fn begin_lazy(&mut self, open: &'static str, code: bool) -> usize {
        self.lazy.push((open, code));
        self.lazy.len() - 1
    }

    /// Close an inline construct. Constructs nest, so if its opening marker is still unwritten it
    /// is the last one registered: drop it and write nothing. Otherwise write `close`; any
    /// whitespace owed stays owed, so it lands after the closing marker.
    fn end_lazy(&mut self, index: usize, close: &str) {
        if self.lazy.len() > index {
            self.lazy.truncate(index);
        } else {
            self.out.push_str(close);
            self.quiet = false;
            self.check_budget();
        }
    }

    /// Close a construct opened with `begin_line_marker`: if nothing was written inside it, take
    /// the marker back.
    fn end_line_marker(&mut self, mark: Mark) {
        if self.out.len() == mark.after {
            self.restore(mark.snap);
        }
    }

    /// Open a construct that starts its own line: `gap` is owed before it, then `marker`.
    fn begin_line_marker(&mut self, gap: Pending, marker: &str, skip_levels: usize) -> Mark {
        let snap = self.snapshot();
        self.want(gap);
        self.settle();
        self.pending = Pending::None;
        if self.line != Line::Mid {
            self.write_prefix(skip_levels);
        }
        self.out.push_str(marker);
        self.line = Line::Mid;
        self.quiet = true;
        self.check_budget();
        Mark {
            snap,
            after: self.out.len(),
        }
    }

    /// Open a fenced block: a blank line, then the fence on a line of its own.
    fn begin_pre(&mut self) -> PreMark {
        let snap = self.snapshot();
        self.block_break();
        self.settle();
        self.pending = Pending::None;
        if self.line != Line::Mid {
            self.write_prefix(0);
        }
        let fence_at = self.out.len();
        self.out.push_str("```\n");
        self.line = Line::Break;
        self.quiet = false;
        self.check_budget();
        PreMark {
            mark: Mark {
                snap,
                after: self.out.len(),
            },
            fence_at,
        }
    }

    /// Close a fenced block. The fence is three backticks, or one more than the longest run inside.
    fn end_pre(&mut self, pre: PreMark) {
        if self.done {
            return;
        }
        if self.out.len() == pre.mark.after {
            self.restore(pre.mark.snap);
            self.want(Pending::Blank);
            return;
        }
        let run = self
            .out
            .get(pre.mark.after..)
            .map_or(0, longest_backtick_run);
        let fence_len = run.saturating_add(1).max(3);
        if fence_len > 3 && self.out.is_char_boundary(pre.fence_at + 3) {
            self.out
                .insert_str(pre.fence_at + 3, &"`".repeat(fence_len - 3));
        }
        if self.line == Line::Mid {
            self.out.push('\n');
        }
        self.write_prefix(0);
        for _ in 0..fence_len {
            self.out.push('`');
        }
        self.line = Line::Mid;
        self.quiet = false;
        self.want(Pending::Blank);
        self.check_budget();
    }

    /// Close an inline code span: one backtick each side, two when the text contains one. A span
    /// whose backtick was never written is empty and leaves nothing.
    fn end_code(&mut self, index: usize) {
        if self.lazy.len() > index {
            self.lazy.truncate(index);
            return;
        }
        let after = self.code_after.take().unwrap_or(self.out.len());
        let doubled = self.out.get(after..).is_some_and(|text| text.contains('`'));
        if doubled && after > 0 && self.out.is_char_boundary(after - 1) {
            self.out.insert(after - 1, '`');
            self.out.push_str("``");
        } else {
            self.out.push('`');
        }
        self.quiet = false;
        self.check_budget();
    }

    /// The first `<title>` of the document, read before anything else is written, becomes a first
    /// line `Title: …` (§8). One in a hidden element, or after other text, is dropped.
    fn take_title(&mut self, raw: &str) {
        if self.title_seen || self.hide != self.head_open || !self.out.is_empty() {
            return;
        }
        self.title_seen = true;
        let title = plain_text(raw, self.budget);
        if title.is_empty() {
            return;
        }
        self.flush();
        self.out.push_str("Title: ");
        self.out.push_str(&title);
        self.quiet = false;
        self.want(Pending::Blank);
        self.check_budget();
    }
}

/// The length of the longest run of backticks in `text`.
fn longest_backtick_run(text: &str) -> usize {
    let mut longest = 0;
    let mut run = 0;
    for byte in text.bytes() {
        if byte == b'`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    longest
}

// Character data (§8, "Text"): references decoded, whitespace collapsed outside fenced blocks,
// controls removed.
impl Converter<'_> {
    /// The text between two tags.
    fn text(&mut self, raw: &str) {
        if self.hide > 0 {
            return;
        }
        if self.pre > 0 {
            for_each_char(raw, |c| {
                self.pre_char(c);
                !self.done
            });
        } else {
            for_each_char(raw, |c| {
                self.text_char(c);
                !self.done
            });
        }
    }

    /// Whether the innermost open element is a `head` and nothing else is hiding.
    fn in_head_top(&self) -> bool {
        self.head_open > 0
            && self.hide == self.head_open
            && matches!(
                self.stack.last(),
                Some(Open {
                    role: Role::Head,
                    ..
                })
            )
    }

    /// One character of ordinary text.
    fn text_char(&mut self, c: char) {
        if is_space(c) {
            self.want(Pending::Space);
        } else if c.is_control() {
            // C0 and C1 controls go (§3.4) and nothing takes their place.
        } else if c == '|' && self.cell > 0 {
            self.put('\\');
            self.put('|');
        } else {
            self.put(c);
        }
    }

    /// One character inside a fenced block: whitespace kept exactly, `\r\n` and `\r` as `\n`.
    fn pre_char(&mut self, c: char) {
        if self.skip_lf {
            self.skip_lf = false;
            if c == '\n' {
                return;
            }
            if c == '\r' {
                self.prev_cr = true;
                return;
            }
        }
        match c {
            '\r' => {
                self.pre_newline();
                self.prev_cr = true;
            }
            '\n' => {
                if self.prev_cr {
                    self.prev_cr = false;
                } else {
                    self.pre_newline();
                }
            }
            '\u{a0}' => self.pre_visible(' '),
            c if c != '\t' && c.is_control() => self.prev_cr = false,
            c => self.pre_visible(c),
        }
    }

    fn pre_visible(&mut self, c: char) {
        self.prev_cr = false;
        self.put(c);
    }

    /// A newline inside a fenced block. An empty line inside a quote still carries its markers.
    fn pre_newline(&mut self) {
        if self.line != Line::Mid {
            for level in 0..self.quote_depth {
                if level > 0 {
                    self.out.push(' ');
                }
                self.out.push('>');
            }
        }
        self.out.push('\n');
        self.line = Line::Break;
        self.check_budget();
    }
}

/// Whitespace for collapsing: the HTML whitespace characters, and U+00A0, which becomes a space
/// (§8).
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}' | '\u{a0}')
}

/// Calls `f` with each character of `raw`, character references decoded, until `f` returns false.
/// Linear: a reference is looked at once and a failed one costs a bounded look ahead.
fn for_each_char(raw: &str, mut f: impl FnMut(char) -> bool) {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let amp = bytes[i..]
            .iter()
            .position(|&b| b == b'&')
            .map_or(bytes.len(), |p| p + i);
        for c in raw[i..amp].chars() {
            if !f(c) {
                return;
            }
        }
        if amp >= bytes.len() {
            return;
        }
        match entity(&raw[amp..]) {
            Some((c, used)) => {
                if !f(c) {
                    return;
                }
                i = amp + used;
            }
            None => {
                if !f('&') {
                    return;
                }
                i = amp + 1;
            }
        }
    }
}

/// `raw` as one line of plain text: references decoded, whitespace collapsed, controls removed,
/// trimmed. Used for `alt` text and the title. It stops once it holds more than `limit` bytes, so
/// a title that is the rest of a 5 MB page costs the budget and not the page.
fn plain_text(raw: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut space = false;
    for_each_char(raw, |c| {
        if is_space(c) {
            space = true;
        } else if !c.is_control() {
            if space && !out.is_empty() {
                out.push(' ');
            }
            space = false;
            out.push(c);
        }
        out.len() <= limit
    });
    out
}

/// An attribute value with its character references decoded.
fn decode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for_each_char(raw, |c| {
        out.push(c);
        true
    });
    out
}

/// The length of the longest name `named` knows (`middot`, `hellip`, `frac12`).
const LONGEST_ENTITY_NAME: usize = 6;

/// A character reference at the start of `s` (which begins with `&`): the character, and how many
/// bytes the reference used. Numeric references are decoded fully, with or without the `;`, and an
/// invalid code point (zero, a surrogate, past U+10FFFF, or too large to read) is U+FFFD. A named
/// one needs its `;` and a name in `named`; anything else is `None` and stays as written.
fn entity(s: &str) -> Option<(char, usize)> {
    let bytes = s.as_bytes();
    if bytes.get(1) == Some(&b'#') {
        let (radix, start) = match bytes.get(2) {
            Some(b'x') | Some(b'X') => (16, 3),
            _ => (10, 2),
        };
        let mut i = start;
        let mut value: u32 = 0;
        let mut overflow = false;
        while let Some(digit) = bytes.get(i).and_then(|&b| (b as char).to_digit(radix)) {
            match value.checked_mul(radix).and_then(|v| v.checked_add(digit)) {
                Some(v) => value = v,
                None => overflow = true,
            }
            i += 1;
        }
        if i == start {
            return None;
        }
        if bytes.get(i) == Some(&b';') {
            i += 1;
        }
        let c = if overflow {
            '\u{FFFD}'
        } else {
            char::from_u32(value)
                .filter(|&c| c != '\0')
                .unwrap_or('\u{FFFD}')
        };
        return Some((c, i));
    }
    let mut end = 1;
    while end < bytes.len() && end <= LONGEST_ENTITY_NAME && bytes[end].is_ascii_alphanumeric() {
        end += 1;
    }
    if end > 1 && bytes.get(end) == Some(&b';') {
        return named(&s[1..end]).map(|c| (c, end + 1));
    }
    None
}

/// The named references, about forty common ones (§8). Names are case sensitive, as in HTML.
fn named(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "copy" => '\u{a9}',
        "reg" => '\u{ae}',
        "trade" => '\u{2122}',
        "hellip" => '\u{2026}',
        "mdash" => '\u{2014}',
        "ndash" => '\u{2013}',
        "lsquo" => '\u{2018}',
        "rsquo" => '\u{2019}',
        "ldquo" => '\u{201c}',
        "rdquo" => '\u{201d}',
        "sbquo" => '\u{201a}',
        "bdquo" => '\u{201e}',
        "laquo" => '\u{ab}',
        "raquo" => '\u{bb}',
        "bull" => '\u{2022}',
        "middot" => '\u{b7}',
        "times" => '\u{d7}',
        "divide" => '\u{f7}',
        "deg" => '\u{b0}',
        "plusmn" => '\u{b1}',
        "micro" => '\u{b5}',
        "euro" => '\u{20ac}',
        "pound" => '\u{a3}',
        "yen" => '\u{a5}',
        "cent" => '\u{a2}',
        "sect" => '\u{a7}',
        "para" => '\u{b6}',
        "larr" => '\u{2190}',
        "rarr" => '\u{2192}',
        "uarr" => '\u{2191}',
        "darr" => '\u{2193}',
        "harr" => '\u{2194}',
        "frac12" => '\u{bd}',
        "frac14" => '\u{bc}',
        "frac34" => '\u{be}',
        _ => return None,
    })
}

// Tags: scanning, naming, and the small decisions made from attributes.

/// FNV-1a over the lowercased name: the identity an end tag is matched by. Two names that collide
/// are treated as one element, which can only end an element early, never loop.
const fn name_key(name: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i = 0;
    while i < name.len() {
        hash ^= name[i].to_ascii_lowercase() as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
        i += 1;
    }
    hash
}

const KEY_P: u64 = name_key(b"p");
const KEY_A: u64 = name_key(b"a");
const KEY_BODY: u64 = name_key(b"body");
const KEY_SVG: u64 = name_key(b"svg");
const KEY_MATH: u64 = name_key(b"math");

/// What the converter reads from a tag's attributes.
struct Scan<'a> {
    href: Option<&'a str>,
    alt: Option<&'a str>,
    /// Some attribute hides the element: `hidden`, `aria-hidden="true"`, or a hiding `style`.
    hidden: bool,
    /// The tag ended `/>`.
    self_closing: bool,
    /// The index just past the `>`.
    end: usize,
}

impl<'a> Scan<'a> {
    /// Take note of one attribute. The first `href` and `alt` win, as in a browser; any one hiding
    /// attribute hides, so a duplicate cannot un-hide.
    fn note(&mut self, name: &[u8], value: &'a str) {
        if name.eq_ignore_ascii_case(b"href") {
            if self.href.is_none() {
                self.href = Some(value);
            }
        } else if name.eq_ignore_ascii_case(b"alt") {
            if self.alt.is_none() {
                self.alt = Some(value);
            }
        } else if name.eq_ignore_ascii_case(b"hidden") {
            self.hidden = true;
        } else if name.eq_ignore_ascii_case(b"aria-hidden") {
            if decode(value).trim().eq_ignore_ascii_case("true") {
                self.hidden = true;
            }
        } else if name.eq_ignore_ascii_case(b"style") && style_hides(&decode(value)) {
            self.hidden = true;
        }
    }
}

fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

/// Scan a tag's attributes from `from`, just past the tag name, to its `>`. `None` when the input
/// ends inside the tag. A quoted value may hold `>`, a `/` between attributes is skipped, and
/// every turn of the loop consumes at least one byte.
fn scan_tag(html: &str, from: usize) -> Option<Scan<'_>> {
    let b = html.as_bytes();
    let n = b.len();
    let mut p = from;
    let mut scan = Scan {
        href: None,
        alt: None,
        hidden: false,
        self_closing: false,
        end: 0,
    };
    loop {
        let mut slash = false;
        while p < n && (is_ws(b[p]) || b[p] == b'/') {
            slash = b[p] == b'/';
            p += 1;
        }
        if p >= n {
            return None;
        }
        if b[p] == b'>' {
            scan.self_closing = slash;
            scan.end = p + 1;
            return Some(scan);
        }
        let name_start = p;
        p += 1;
        while p < n && !is_ws(b[p]) && !matches!(b[p], b'/' | b'>' | b'=') {
            p += 1;
        }
        let name = &b[name_start..p];
        let mut q = p;
        while q < n && is_ws(b[q]) {
            q += 1;
        }
        let mut value = "";
        if q < n && b[q] == b'=' {
            q += 1;
            while q < n && is_ws(b[q]) {
                q += 1;
            }
            if q >= n {
                return None;
            }
            if b[q] == b'"' || b[q] == b'\'' {
                let quote = b[q];
                let value_start = q + 1;
                let close = b[value_start..].iter().position(|&c| c == quote)?;
                value = &html[value_start..value_start + close];
                q = value_start + close + 1;
            } else {
                let value_start = q;
                while q < n && !is_ws(b[q]) && b[q] != b'>' {
                    q += 1;
                }
                value = &html[value_start..q];
            }
        }
        p = q;
        scan.note(name, value);
    }
}

/// The end tag that closes a raw-text element: from `from`, the first `</name` followed by
/// whitespace, `/` or `>`, as (the index of its `<`, the index just past its `>`). `None` when the
/// input has none, which makes the rest of the page the element's text.
fn find_raw_end(html: &str, from: usize, name: &[u8]) -> Option<(usize, usize)> {
    let b = html.as_bytes();
    let mut p = from;
    while p < b.len() {
        let lt = p + b[p..].iter().position(|&c| c == b'<')?;
        let after_name = lt + 2 + name.len();
        if b.get(lt + 1) == Some(&b'/')
            && b.get(lt + 2..after_name)
                .is_some_and(|s| s.eq_ignore_ascii_case(name))
            && b.get(after_name)
                .is_some_and(|&c| is_ws(c) || c == b'/' || c == b'>')
        {
            let scan = scan_tag(html, after_name)?;
            return Some((lt, scan.end));
        }
        p = lt + 1;
    }
    None
}

/// What a tag name means. Names longer than the longest known one are `Other` without a lookup.
fn classify(name: &[u8]) -> Kind {
    const LONGEST: usize = 10;
    if name.is_empty() || name.len() > LONGEST {
        return Kind::Other;
    }
    let mut buf = [0u8; LONGEST];
    let lower = &mut buf[..name.len()];
    for (dst, src) in lower.iter_mut().zip(name) {
        *dst = src.to_ascii_lowercase();
    }
    match &*lower {
        b"head" => Kind::Head,
        b"noscript" | b"template" | b"iframe" | b"object" | b"svg" | b"math" | b"canvas"
        | b"select" => Kind::Hide,
        b"script" => Kind::Script,
        b"style" => Kind::Style,
        b"title" => Kind::Title,
        b"area" | b"base" | b"col" | b"embed" | b"input" | b"link" | b"meta" | b"param"
        | b"source" | b"track" | b"wbr" => Kind::Void,
        b"br" => Kind::Br,
        b"hr" => Kind::Hr,
        b"img" => Kind::Img,
        b"h1" => Kind::Heading(1),
        b"h2" => Kind::Heading(2),
        b"h3" => Kind::Heading(3),
        b"h4" => Kind::Heading(4),
        b"h5" => Kind::Heading(5),
        b"h6" => Kind::Heading(6),
        b"p" => Kind::Para,
        b"div" | b"section" | b"article" | b"main" | b"header" | b"footer" | b"nav" | b"aside"
        | b"figure" | b"figcaption" | b"address" | b"details" | b"summary" | b"dl" | b"dt"
        | b"dd" => Kind::Block,
        b"ul" => Kind::List { ordered: false },
        b"ol" => Kind::List { ordered: true },
        b"li" => Kind::Item,
        b"blockquote" => Kind::Quote,
        b"pre" => Kind::Pre,
        b"code" => Kind::Code,
        b"strong" | b"b" => Kind::Wrap("**"),
        b"em" | b"i" => Kind::Wrap("*"),
        b"a" => Kind::Anchor,
        b"table" => Kind::Table,
        b"tr" => Kind::Row,
        b"td" | b"th" => Kind::Cell,
        _ => Kind::Other,
    }
}

/// Whether an element of this kind closes an open `p` when it starts: the block-level elements of
/// §8's table.
fn closes_p(kind: Kind) -> bool {
    match kind {
        Kind::Heading(_)
        | Kind::Para
        | Kind::Block
        | Kind::List { .. }
        | Kind::Item
        | Kind::Quote
        | Kind::Pre
        | Kind::Table
        | Kind::Hr => true,
        Kind::Head
        | Kind::Hide
        | Kind::Script
        | Kind::Style
        | Kind::Title
        | Kind::Void
        | Kind::Br
        | Kind::Img
        | Kind::Code
        | Kind::Wrap(_)
        | Kind::Anchor
        | Kind::Row
        | Kind::Cell
        | Kind::Other => false,
    }
}

/// Whether an inline `style` hides its element: `display: none`, `visibility: hidden` or
/// `visibility: collapse`, any case, `!important` allowed. deepseek's `removeNonVisibleContent`
/// (`fetch.ts:37-45`): split on `;`, split each declaration at its first `:`, trim and lowercase.
fn style_hides(style: &str) -> bool {
    style.split(';').any(|declaration| {
        let Some((property, value)) = declaration.split_once(':') else {
            return false;
        };
        let property = property.trim().to_ascii_lowercase();
        let value = value.trim().to_ascii_lowercase();
        let value = match value.strip_suffix("!important") {
            Some(rest) => rest.trim_end(),
            None => value.as_str(),
        };
        (property == "display" && value == "none")
            || (property == "visibility" && (value == "hidden" || value == "collapse"))
    })
}

/// What the converter prints for the URL its closure returned, or `None` for text only: `http(s)`
/// only, no longer than `MAX_LINK_URL_BYTES`, nothing that would end the link early. Parentheses
/// stay when they balance (`Rust_(language)`) and become `%28` and `%29` when they do not.
fn printable_link(url: &str) -> Option<String> {
    let scheme_ok = ["http://", "https://"].iter().any(|scheme| {
        url.get(..scheme.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(scheme))
    });
    if !scheme_ok
        || url.len() > MAX_LINK_URL_BYTES
        || url.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let mut depth = 0usize;
    let mut balanced = true;
    for c in url.chars() {
        match c {
            '(' => depth += 1,
            ')' => match depth.checked_sub(1) {
                Some(d) => depth = d,
                None => {
                    balanced = false;
                    break;
                }
            },
            _ => {}
        }
    }
    if depth != 0 {
        balanced = false;
    }
    if balanced {
        Some(url.to_string())
    } else {
        Some(url.replace('(', "%28").replace(')', "%29"))
    }
}

// The element stack. A push is paid for by the pop that undoes it, and an end tag is looked up in
// `counts` first, so no tag costs more than the entries it removes.
impl Converter<'_> {
    fn push(&mut self, key: u64, role: Role) {
        *self.counts.entry(key).or_insert(0) += 1;
        self.stack.push(Open { key, role });
    }

    fn open_count(&self, key: u64) -> u32 {
        self.counts.get(&key).copied().unwrap_or(0)
    }

    fn top_is_cell(&self) -> bool {
        matches!(
            self.stack.last(),
            Some(Open {
                role: Role::Cell,
                ..
            })
        )
    }

    fn top_is_row(&self) -> bool {
        matches!(
            self.stack.last(),
            Some(Open {
                role: Role::Row,
                ..
            })
        )
    }

    /// Pop entries until one with `key` has been popped (or the stack is empty).
    fn pop_to(&mut self, key: u64) {
        while let Some(top) = self.stack.last() {
            let top_key = top.key;
            self.pop_one();
            if top_key == key {
                break;
            }
        }
    }

    /// Pop the innermost entry and do what closing it means. Every counter an entry raised when it
    /// was pushed is lowered here, with `saturating_sub` so that no input can underflow one.
    fn pop_one(&mut self) {
        let Some(open) = self.stack.pop() else {
            return;
        };
        match self.counts.get(&open.key).copied() {
            Some(n) if n > 1 => {
                self.counts.insert(open.key, n - 1);
            }
            Some(_) => {
                self.counts.remove(&open.key);
            }
            None => {}
        }
        match open.role {
            Role::Plain => {}
            Role::Hide => self.hide = self.hide.saturating_sub(1),
            Role::Head => {
                self.hide = self.hide.saturating_sub(1);
                self.head_open = self.head_open.saturating_sub(1);
            }
            Role::Block => self.block_break(),
            Role::Heading(mark) => {
                self.end_line_marker(mark);
                self.block_break();
            }
            Role::List => {
                self.lists.pop();
                let gap = if self.lists.is_empty() {
                    Pending::Blank
                } else {
                    Pending::Newline
                };
                self.want(gap);
            }
            Role::Item(mark) => {
                self.end_line_marker(mark);
                if let Some(list) = self.lists.last_mut() {
                    list.open_li = None;
                }
                self.want(Pending::Newline);
            }
            Role::Quote => {
                self.quote_depth = self.quote_depth.saturating_sub(1);
                self.block_break();
            }
            Role::Pre(pre) => {
                self.pre = self.pre.saturating_sub(1);
                self.end_pre(pre);
            }
            Role::Code(index) => {
                self.code = self.code.saturating_sub(1);
                self.end_code(index);
            }
            Role::Wrap(index, close) => self.end_lazy(index, close),
            Role::Link(index, url) => {
                self.flat = self.flat.saturating_sub(1);
                let close = format!("]({url})");
                self.end_lazy(index, &close);
            }
            Role::Table => {
                self.tables.pop();
                self.block_break();
            }
            Role::Row => self.end_row(),
            Role::Cell => self.end_cell(),
        }
    }

    /// The end of a row: after the first row of a table, the separator line, one column per cell.
    fn end_row(&mut self) {
        let columns = match self.tables.last_mut() {
            Some(table) if !table.header_done && table.cells > 0 => {
                table.header_done = true;
                table.cells
            }
            _ => 0,
        };
        if columns > 0 {
            self.want(Pending::Newline);
            self.flush();
            self.out.push('|');
            for _ in 0..columns {
                if self.out.len() > self.budget {
                    break;
                }
                self.out.push_str(" --- |");
            }
            self.quiet = false;
            self.check_budget();
        }
        self.want(Pending::Newline);
    }

    /// The end of a cell: it is closed on its line. Whitespace owed inside it stays owed, so it
    /// falls outside the cell (the next cell or row discards it).
    fn end_cell(&mut self) {
        self.flat = self.flat.saturating_sub(1);
        self.cell = self.cell.saturating_sub(1);
        self.out.push_str(" |");
        self.line = Line::Mid;
        self.quiet = false;
        if let Some(table) = self.tables.last_mut() {
            table.cells += 1;
        }
        self.check_budget();
    }

    /// An end tag: pop to the nearest open element of its name, or ignore it when none is open.
    fn close(&mut self, key: u64) {
        if self.open_count(key) > 0 {
            self.pop_to(key);
        }
    }

    /// An `li` closes the open `li` of the same list, and whatever is open inside it.
    fn close_open_item(&mut self) {
        let open_li = self.lists.last().and_then(|list| list.open_li);
        if let Some(index) = open_li {
            while self.stack.len() > index {
                self.pop_one();
            }
        }
    }

    /// A start tag. The driver reads `script`, `style` and `title` whole and never calls this for
    /// them.
    fn open(&mut self, kind: Kind, key: u64, scan: &Scan<'_>) {
        match kind {
            Kind::Void | Kind::Script | Kind::Style | Kind::Title => return,
            Kind::Br => return self.void_br(scan),
            Kind::Hr => return self.void_hr(scan),
            Kind::Img => return self.void_img(scan),
            _ => {}
        }
        // `<svg/>` and `<math/>` close themselves; no other element does.
        if scan.self_closing && (key == KEY_SVG || key == KEY_MATH) {
            return;
        }
        let hiding = scan.hidden || matches!(kind, Kind::Head | Kind::Hide);
        if self.stack.len() >= MAX_OPEN_ELEMENTS {
            // Nesting is not tracked past the cap. Whatever hides, or sits inside something
            // hidden, can no longer be ended, so it hides the rest of the page.
            if hiding || self.hide > 0 {
                self.halt = true;
            }
            return;
        }
        if self.hide > 0 {
            self.push(key, Role::Plain);
            return;
        }
        if hiding {
            self.hide += 1;
            if kind == Kind::Head {
                self.head_open += 1;
                self.push(key, Role::Head);
            } else {
                self.push(key, Role::Hide);
            }
            return;
        }
        if self.pre > 0 {
            self.push(key, Role::Plain);
            return;
        }
        // Rules that close what is open. `hide` is 0 here, so none of them crosses a hidden element.
        if closes_p(kind) && self.open_count(KEY_P) > 0 {
            self.pop_to(KEY_P);
        }
        match kind {
            // Inside a link or a cell an `li` is not a list item, and the list it would close
            // belongs to what surrounds the link or the table.
            Kind::Item => {
                if self.flat == 0 {
                    self.close_open_item();
                }
            }
            Kind::Anchor => {
                if self.open_count(KEY_A) > 0 {
                    self.pop_to(KEY_A);
                }
            }
            Kind::Cell => {
                if self.top_is_cell() {
                    self.pop_one();
                }
            }
            Kind::Row => {
                if self.top_is_cell() {
                    self.pop_one();
                }
                if self.top_is_row() {
                    self.pop_one();
                }
            }
            _ => {}
        }
        self.open_visible(kind, key, scan);
    }

    /// The part of a start tag that writes: the marker, and the entry that will close it.
    fn open_visible(&mut self, kind: Kind, key: u64, scan: &Scan<'_>) {
        match kind {
            Kind::Heading(_)
            | Kind::Para
            | Kind::Block
            | Kind::List { .. }
            | Kind::Item
            | Kind::Quote
            | Kind::Pre
            | Kind::Table
            | Kind::Row
            | Kind::Cell
                if self.flat > 0 =>
            {
                // Inside a link or a cell everything stays on one line.
                self.block_break();
                self.push(key, Role::Block);
            }
            Kind::Heading(level) => {
                let marker = format!("{} ", "#".repeat(usize::from(level)));
                // Straight after a list marker the heading follows it (`- ### Title`) instead of
                // leaving an empty bullet behind.
                let gap = if self.quiet {
                    Pending::None
                } else {
                    Pending::Blank
                };
                let mark = self.begin_line_marker(gap, &marker, 0);
                self.push(key, Role::Heading(mark));
            }
            Kind::Para | Kind::Block => {
                self.block_break();
                self.push(key, Role::Block);
            }
            Kind::List { ordered } => {
                if !self.quiet {
                    let gap = if self.lists.is_empty() {
                        Pending::Blank
                    } else {
                        Pending::Newline
                    };
                    self.want(gap);
                }
                self.lists.push(ListState {
                    ordered,
                    next: 0,
                    open_li: None,
                });
                self.push(key, Role::List);
            }
            Kind::Item => {
                let (ordered, number) = match self.lists.last_mut() {
                    Some(list) => {
                        list.next = list.next.saturating_add(1);
                        (list.ordered, list.next)
                    }
                    None => (false, 0),
                };
                let marker = if ordered {
                    format!("{number}. ")
                } else {
                    "- ".to_string()
                };
                let mark = self.begin_line_marker(Pending::Newline, &marker, 1);
                let index = self.stack.len();
                if let Some(list) = self.lists.last_mut() {
                    list.open_li = Some(index);
                }
                self.push(key, Role::Item(mark));
            }
            Kind::Quote => {
                self.block_break();
                self.settle();
                self.quote_depth += 1;
                self.push(key, Role::Quote);
            }
            Kind::Pre => {
                let pre = self.begin_pre();
                self.pre += 1;
                self.skip_lf = true;
                self.push(key, Role::Pre(pre));
            }
            Kind::Code => {
                if self.code > 0 {
                    self.push(key, Role::Plain);
                } else {
                    let index = self.begin_lazy("`", true);
                    self.code += 1;
                    self.push(key, Role::Code(index));
                }
            }
            Kind::Wrap(marker) => {
                let index = self.begin_lazy(marker, false);
                self.push(key, Role::Wrap(index, marker));
            }
            Kind::Anchor => self.open_anchor(key, scan),
            Kind::Table => {
                self.block_break();
                self.tables.push(TableState {
                    cells: 0,
                    header_done: false,
                });
                self.push(key, Role::Table);
            }
            Kind::Row => {
                if let Some(table) = self.tables.last_mut() {
                    table.cells = 0;
                    self.want(Pending::Newline);
                    self.push(key, Role::Row);
                } else {
                    self.block_break();
                    self.push(key, Role::Block);
                }
            }
            Kind::Cell => {
                let first = match self.tables.last() {
                    Some(table) => table.cells == 0,
                    None => {
                        self.want(Pending::Space);
                        self.push(key, Role::Plain);
                        return;
                    }
                };
                if first {
                    self.flush();
                    self.out.push('|');
                } else {
                    self.pending = Pending::None;
                }
                self.out.push(' ');
                self.line = Line::Mid;
                self.quiet = true;
                self.flat += 1;
                self.cell += 1;
                self.check_budget();
                self.push(key, Role::Cell);
            }
            Kind::Head
            | Kind::Hide
            | Kind::Script
            | Kind::Style
            | Kind::Title
            | Kind::Void
            | Kind::Br
            | Kind::Hr
            | Kind::Img
            | Kind::Other => self.push(key, Role::Plain),
        }
    }

    /// `<a href>`: a link that prints, `[` now and `](url)` when it closes, when the closure
    /// resolves the `href` and the answer may be printed. Any other `a` is plain text.
    fn open_anchor(&mut self, key: u64, scan: &Scan<'_>) {
        let url = scan
            .href
            .and_then(|href| {
                let href = decode(href);
                let href = href.trim();
                if href.is_empty() {
                    None
                } else {
                    (self.link)(href)
                }
            })
            .and_then(|url| printable_link(&url));
        match url {
            Some(url) => {
                self.flat += 1;
                let index = self.begin_lazy("[", false);
                self.push(key, Role::Link(index, url));
            }
            None => self.push(key, Role::Plain),
        }
    }

    fn void_br(&mut self, scan: &Scan<'_>) {
        if scan.hidden || self.hide > 0 {
            return;
        }
        if self.pre > 0 {
            self.pre_char('\n');
        } else if self.flat > 0 {
            self.want(Pending::Space);
        } else if self.pending == Pending::Newline {
            // Two in a row are a paragraph break.
            self.pending = Pending::Blank;
        } else {
            self.want(Pending::Newline);
        }
    }

    fn void_hr(&mut self, scan: &Scan<'_>) {
        if scan.hidden || self.hide > 0 || self.pre > 0 {
            return;
        }
        if self.flat > 0 {
            // A rule has no place on one line; it still separates what is either side of it.
            self.want(Pending::Space);
            return;
        }
        self.block_break();
        self.flush();
        self.out.push_str("---");
        self.quiet = false;
        self.want(Pending::Blank);
        self.check_budget();
    }

    /// `[image: alt]` when `alt` has text; otherwise nothing.
    fn void_img(&mut self, scan: &Scan<'_>) {
        if scan.hidden || self.hide > 0 || self.pre > 0 {
            return;
        }
        let Some(alt) = scan.alt else {
            return;
        };
        let alt = plain_text(alt, self.budget);
        if alt.is_empty() {
            return;
        }
        // `alt` is trimmed and has at least one visible character, so nothing is owed at the `]`.
        self.flush();
        self.out.push_str("[image: ");
        for c in alt.chars() {
            self.text_char(c);
        }
        self.out.push(']');
        self.quiet = false;
        self.check_budget();
    }
}

// The driver: one pass over the input, each turn consuming at least one byte.
impl Converter<'_> {
    /// Read the whole page, or until the output passes the budget or nothing more can be shown.
    fn run(&mut self, html: &str) {
        let b = html.as_bytes();
        let mut i = 0;
        while i < b.len() && !self.done && !self.halt {
            match b[i..].iter().position(|&c| c == b'<') {
                None => {
                    self.text(&html[i..]);
                    return;
                }
                Some(offset) => {
                    if offset > 0 {
                        self.text(&html[i..i + offset]);
                    }
                    i += offset;
                }
            }
            if self.done || self.halt {
                return;
            }
            i = self.tag_at(html, i);
        }
    }

    /// Handle what starts at the `<` at `i`; returns the index to continue from, always past `i`.
    fn tag_at(&mut self, html: &str, i: usize) -> usize {
        let b = html.as_bytes();
        self.skip_lf = false;
        self.prev_cr = false;
        match b.get(i + 1) {
            Some(b'!') => skip_declaration(b, i),
            Some(b'?') => skip_to_gt(b, i + 2),
            Some(b'/') => self.end_tag_at(html, i),
            Some(c) if c.is_ascii_alphabetic() => self.start_tag_at(html, i),
            _ => {
                // A `<` that starts no tag is text.
                self.text("<");
                i + 1
            }
        }
    }

    /// `</name …>`. A `</` that is not followed by a letter is a bogus comment (`</>` is nothing).
    fn end_tag_at(&mut self, html: &str, i: usize) -> usize {
        let b = html.as_bytes();
        let Some(&first) = b.get(i + 2) else {
            return b.len();
        };
        if first == b'>' {
            return i + 3;
        }
        if !first.is_ascii_alphabetic() {
            return skip_to_gt(b, i + 2);
        }
        let name_start = i + 2;
        let name_end = tag_name_end(b, name_start);
        let Some(scan) = scan_tag(html, name_end) else {
            // The input ends inside the tag; nothing follows it.
            return b.len();
        };
        self.close(name_key(&b[name_start..name_end]));
        scan.end
    }

    /// `<name attributes>`.
    fn start_tag_at(&mut self, html: &str, i: usize) -> usize {
        let b = html.as_bytes();
        let name_start = i + 1;
        let name_end = tag_name_end(b, name_start);
        let name = &b[name_start..name_end];
        let Some(scan) = scan_tag(html, name_end) else {
            // The input ends inside the tag: a browser drops it, and so does this.
            return b.len();
        };
        let kind = classify(name);
        let key = name_key(name);
        // An explicit `<body>` ends a `head` that was never closed (§8's hide-the-rest rule would
        // otherwise swallow the page for an omitted optional end tag).
        if key == KEY_BODY && self.in_head_top() {
            self.pop_one();
        }
        match kind {
            Kind::Script => return self.skip_raw(html, scan.end, b"script"),
            Kind::Style => return self.skip_raw(html, scan.end, b"style"),
            Kind::Title => return self.read_title(html, scan.end),
            _ => {}
        }
        self.open(kind, key, &scan);
        scan.end
    }

    /// Skip a raw-text element's content: the index past its end tag, or the end of the input when
    /// it has none (the rest of the page is its text).
    fn skip_raw(&self, html: &str, from: usize, name: &[u8]) -> usize {
        find_raw_end(html, from, name).map_or(html.len(), |(_, after)| after)
    }

    /// Read a `<title>`: its content is text, never markup, up to `</title`.
    fn read_title(&mut self, html: &str, from: usize) -> usize {
        match find_raw_end(html, from, b"title") {
            Some((content_end, after)) => {
                self.take_title(&html[from..content_end]);
                after
            }
            None => {
                self.take_title(&html[from..]);
                html.len()
            }
        }
    }

    /// Close what is still open, so a marker or a fence an unclosed element opened is closed, then
    /// hand back the text.
    fn finish(mut self) -> Converted {
        while !self.stack.is_empty() && !self.done {
            self.pop_one();
        }
        let mut text = std::mem::take(&mut self.out);
        let truncated = cut_at_line(&mut text, self.budget);
        while text.ends_with([' ', '\t', '\n']) {
            text.pop();
        }
        Converted { text, truncated }
    }
}

/// The index just past the tag name that starts at `from`: the first whitespace, `/` or `>`.
fn tag_name_end(b: &[u8], from: usize) -> usize {
    let mut p = from;
    while p < b.len() && !is_ws(b[p]) && b[p] != b'/' && b[p] != b'>' {
        p += 1;
    }
    p
}

/// The index just past the next `>` at or after `from`, or the end of the input.
fn skip_to_gt(b: &[u8], from: usize) -> usize {
    let from = from.min(b.len());
    match b[from..].iter().position(|&c| c == b'>') {
        Some(offset) => from + offset + 1,
        None => b.len(),
    }
}

/// Skip the comment or bogus comment that starts at the `<!` at `i`. A comment ends at `-->` or
/// `--!>`, and `<!-->` and `<!--->` are empty ones; any other `<!…>` ends at the next `>`. An
/// unterminated comment runs to the end of the input, as in a browser.
fn skip_declaration(b: &[u8], i: usize) -> usize {
    if !b[i..].starts_with(b"<!--") {
        return skip_to_gt(b, i + 2);
    }
    let start = i + 4;
    if b.get(start) == Some(&b'>') {
        return start + 1;
    }
    if b[start.min(b.len())..].starts_with(b"->") {
        return start + 2;
    }
    let mut p = start.min(b.len());
    while p < b.len() {
        let Some(offset) = b[p..].windows(2).position(|pair| pair == b"--") else {
            return b.len();
        };
        let dashes = p + offset;
        if b.get(dashes + 2) == Some(&b'>') {
            return dashes + 3;
        }
        if b[dashes + 2..].starts_with(b"!>") {
            return dashes + 4;
        }
        p = dashes + 1;
    }
    b.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The word every "must not appear" test hides inside the thing it is testing.
    const SENTINEL: &str = "SENTINELWORD";

    /// A resolver shaped like Task 6's closure: an absolute `http(s)` URL as it is, a root
    /// relative path against `https://e.test`, and nothing for anything else (another scheme, a
    /// bare relative path).
    fn resolve(href: &str) -> Option<String> {
        if href.starts_with("http://") || href.starts_with("https://") {
            Some(href.to_string())
        } else if href.starts_with('/') && !href.starts_with("//") {
            Some(format!("https://e.test{href}"))
        } else {
            None
        }
    }

    /// Convert with a budget no test page reaches.
    fn md(html: &str) -> String {
        to_markdown(html, 100_000_000, &resolve).text
    }

    /// Convert with a closure that answers whatever it is given, the shape of a closure that
    /// forgets the converter's own rules.
    fn naive(html: &str) -> String {
        to_markdown(html, 100_000_000, &|href: &str| Some(href.to_string())).text
    }

    // ---- §8's table, one test per row ----

    #[test]
    fn headings_h1_to_h6_become_hash_lines() {
        for level in 1..=6 {
            let html = format!("<h{level}>Title {level}</h{level}>");
            let expected = format!("{} Title {level}", "#".repeat(level));
            assert_eq!(md(&html), expected);
        }
        assert_eq!(md("<p>a</p><h2>b</h2><p>c</p>"), "a\n\n## b\n\nc");
        assert_eq!(md("a<h3> spaced   out </h3>b"), "a\n\n### spaced out\n\nb");
        assert_eq!(md("<h1></h1>x"), "x");
    }

    #[test]
    fn block_elements_are_separated_by_a_blank_line() {
        let names = [
            "p",
            "div",
            "section",
            "article",
            "main",
            "header",
            "footer",
            "nav",
            "aside",
            "figure",
            "figcaption",
            "address",
            "details",
            "summary",
            "dl",
            "dt",
            "dd",
        ];
        for name in names {
            let html = format!("a<{name}>b</{name}>c");
            assert_eq!(md(&html), "a\n\nb\n\nc", "<{name}>");
        }
        // Nested and repeated boundaries collapse to one blank line.
        assert_eq!(md("<div><div>a</div></div><div>b</div>"), "a\n\nb");
        assert_eq!(md("<p>a</p>\n\n\n<p>b</p>"), "a\n\nb");
    }

    #[test]
    fn br_is_a_line_break_and_hr_is_a_rule() {
        assert_eq!(md("a<br>b"), "a\nb");
        assert_eq!(md("a<br/>b<br />c"), "a\nb\nc");
        assert_eq!(md("a<br><br>b"), "a\n\nb");
        assert_eq!(md("a<hr>b"), "a\n\n---\n\nb");
        assert_eq!(md("<hr>"), "---");
    }

    #[test]
    fn a_link_prints_its_text_and_the_resolved_url() {
        assert_eq!(
            md(r#"see <a href="/docs">the docs</a> now"#),
            "see [the docs](https://e.test/docs) now"
        );
        assert_eq!(
            md(r#"<a href="https://x.test/a?b=1&amp;c=2">x</a>"#),
            "[x](https://x.test/a?b=1&c=2)"
        );
        assert_eq!(
            md(r#"<a href=https://x.test/u>unquoted</a>"#),
            "[unquoted](https://x.test/u)"
        );
        assert_eq!(
            md(r#"<a href="/x"><b>bold</b> and <i>it</i></a>"#),
            "[**bold** and *it*](https://e.test/x)"
        );
    }

    #[test]
    fn the_closure_gets_the_href_decoded_and_trimmed() {
        let seen = std::cell::RefCell::new(Vec::new());
        let record = |href: &str| {
            seen.borrow_mut().push(href.to_string());
            None
        };
        let html = "<a href=\" /a&amp;b \">1</a><a href='x&#58;y'>2</a><a href=\"\">3</a><a>4</a>";
        let out = to_markdown(html, 1000, &record).text;
        assert_eq!(out, "1234");
        // An empty or missing href is never offered to the closure.
        assert_eq!(*seen.borrow(), vec!["/a&b".to_string(), "x:y".to_string()]);
    }

    #[test]
    fn a_hidden_link_is_never_offered_to_the_closure() {
        let calls = std::cell::Cell::new(0usize);
        let count = |_: &str| {
            calls.set(calls.get() + 1);
            None
        };
        let html =
            "<a href=\"/a\" hidden>1</a><div hidden><a href=\"/b\">2</a></div><a href=\"/c\">3</a>";
        assert_eq!(to_markdown(html, 1000, &count).text, "3");
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn a_link_the_closure_rejects_prints_only_its_text() {
        // `resolve` answers nothing for a bare relative path.
        assert_eq!(md(r#"<a href="docs/x">the docs</a>"#), "the docs");
        let never = |_: &str| None;
        assert_eq!(to_markdown(r#"<a href="/x">t</a>"#, 1000, &never).text, "t");
        assert_eq!(md("<a>no href</a>"), "no href");
        assert_eq!(md(r#"<a href="">empty</a>"#), "empty");
        assert_eq!(md(r#"<a href="  ">blank</a>"#), "blank");
    }

    #[test]
    fn a_javascript_href_is_never_printed() {
        // The closure answers anything, so the converter's own gate is what holds.
        let hrefs = [
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            "javascript&#58;alert(1)",
            "  javascript:alert(1)",
            "data:text/html,x",
            "mailto:a@b.test",
            "ftp://x.test/f",
            "file:///etc/passwd",
            "//x.test/y",
            "/relative",
            "relative",
        ];
        for href in hrefs {
            let out = naive(&format!(r#"<a href="{href}">click</a>"#));
            assert_eq!(out, "click", "{href}");
        }
        // And through the shape of the real closure.
        assert_eq!(md(r#"<a href="javascript:alert(1)">click</a>"#), "click");
        assert!(!md(r#"<a href="javascript:alert(1)">click</a>"#).contains("javascript"));
    }

    #[test]
    fn a_link_longer_than_300_bytes_keeps_only_the_text() {
        let long = format!("https://x.test/{}", "a".repeat(MAX_LINK_URL_BYTES));
        assert!(long.len() > MAX_LINK_URL_BYTES);
        assert_eq!(md(&format!(r#"<a href="{long}">t</a>"#)), "t");
        let room = MAX_LINK_URL_BYTES - "https://x.test/".len();
        let exact = format!("https://x.test/{}", "a".repeat(room));
        assert_eq!(exact.len(), MAX_LINK_URL_BYTES);
        assert_eq!(
            md(&format!(r#"<a href="{exact}">t</a>"#)),
            format!("[t]({exact})")
        );
    }

    #[test]
    fn a_printed_url_cannot_end_the_link_early_or_break_the_line() {
        // Whitespace and control characters: text only.
        assert_eq!(naive(r#"<a href="https://x.test/a b">t</a>"#), "t");
        assert_eq!(naive(r#"<a href="https://x.test/a&#10;b">t</a>"#), "t");
        assert_eq!(naive(r#"<a href="https://x.test/a&#9;b">t</a>"#), "t");
        // Balanced parentheses stay; unbalanced ones are encoded.
        assert_eq!(
            naive(r#"<a href="https://x.test/Rust_(language)">t</a>"#),
            "[t](https://x.test/Rust_(language))"
        );
        assert_eq!(
            naive(r#"<a href="https://x.test/a)b">t</a>"#),
            "[t](https://x.test/a%29b)"
        );
        assert_eq!(
            naive(r#"<a href="https://x.test/a(b">t</a>"#),
            "[t](https://x.test/a%28b)"
        );
        assert_eq!(
            naive(r#"<a href="https://x.test/)(">t</a>"#),
            "[t](https://x.test/%29%28)"
        );
        // The scheme match ignores case.
        assert_eq!(
            naive(r#"<a href="HTTPS://X.test/">t</a>"#),
            "[t](HTTPS://X.test/)"
        );
    }

    #[test]
    fn a_link_with_no_text_prints_nothing() {
        assert_eq!(md(r#"x<a href="/y"></a>z"#), "xz");
        assert_eq!(md(r#"x <a href="/y"> </a> z"#), "x z");
        assert_eq!(md(r#"<a href="/y"><img src="i.png"></a>"#), "");
    }

    #[test]
    fn a_link_keeps_to_one_line() {
        assert_eq!(
            md(r#"<a href="/x"><div><h3>Title</h3><p>text</p></div></a>"#),
            "[Title text](https://e.test/x)"
        );
        assert_eq!(md(r#"<a href="/x">a<br>b</a>"#), "[a b](https://e.test/x)");
    }

    #[test]
    fn an_a_closes_an_open_a() {
        assert_eq!(
            md(r#"<a href="/1">one<a href="/2">two</a> three"#),
            "[one](https://e.test/1)[two](https://e.test/2) three"
        );
    }

    #[test]
    fn an_image_with_alt_text_prints_a_marker() {
        assert_eq!(md(r#"<img src="a.png" alt="A cat">"#), "[image: A cat]");
        assert_eq!(
            md(r#"a <img alt="  two   words ">b"#),
            "a [image: two words]b"
        );
        assert_eq!(md(r#"<img alt="x &amp; y">"#), "[image: x & y]");
        assert_eq!(md(r#"<img ALT=unquoted>"#), "[image: unquoted]");
        assert_eq!(md(r#"<img alt="first" alt="second">"#), "[image: first]");
        assert_eq!(
            md(r#"<a href="/x"><img alt="logo"></a>"#),
            "[[image: logo]](https://e.test/x)"
        );
    }

    #[test]
    fn an_image_without_alt_text_prints_nothing() {
        assert_eq!(md(r#"a<img src="a.png">b"#), "ab");
        assert_eq!(md(r#"a<img alt="">b"#), "ab");
        assert_eq!(md(r#"a<img alt="   ">b"#), "ab");
        assert_eq!(md(r#"a<img alt="&#1;">b"#), "ab");
    }

    #[test]
    fn lists_use_dash_and_numbered_markers_indented_two_spaces_per_level() {
        assert_eq!(md("<ul><li>a</li><li>b</li></ul>"), "- a\n- b");
        assert_eq!(
            md("<ol><li>a</li><li>b</li><li>c</li></ol>"),
            "1. a\n2. b\n3. c"
        );
        assert_eq!(
            md("<ul><li>a<ul><li>b<ul><li>c</li></ul></li></ul></li><li>d</li></ul>"),
            "- a\n  - b\n    - c\n- d"
        );
        assert_eq!(md("<ol><li>a<ol><li>b</li></ol></li></ol>"), "1. a\n  1. b");
        assert_eq!(md("<p>x</p><ul><li>a</li></ul><p>y</p>"), "x\n\n- a\n\ny");
        assert_eq!(md("<ul>\n  <li>a</li>\n  <li>b</li>\n</ul>"), "- a\n- b");
        assert_eq!(md("<ul><li></li><li>b</li></ul>"), "- b");
        // A stray `li` is still a bullet.
        assert_eq!(md("<li>a</li><li>b</li>"), "- a\n- b");
    }

    #[test]
    fn an_li_closes_an_open_li_of_the_same_list_only() {
        assert_eq!(md("<ul><li>a<li>b<li>c</ul>"), "- a\n- b\n- c");
        assert_eq!(md("<ul><li>a<ul><li>b</ul><li>c</ul>"), "- a\n  - b\n- c");
        assert_eq!(md("<ol><li>a<li>b</ol>"), "1. a\n2. b");
    }

    #[test]
    fn a_heading_in_a_list_item_follows_its_bullet() {
        assert_eq!(
            md("<ul><li><h3>Title</h3><p>text</p></li><li>b</li></ul>"),
            // A paragraph inside an item makes the list loose, as in CommonMark.
            "- ### Title\n\n  text\n\n- b"
        );
        assert_eq!(md("<ul><li><h3></h3>x</li></ul>"), "- x");
    }

    #[test]
    fn a_block_straight_after_a_list_marker_stays_on_its_line() {
        assert_eq!(md("<ul><li><p>a</p></li></ul>"), "- a");
        assert_eq!(
            md("<ul><li><div>a</div><div>b</div></li></ul>"),
            "- a\n\n  b"
        );
        assert_eq!(
            md("<ul><li>\n  <p>a</p>\n</li><li><p>b</p></li></ul>"),
            "- a\n\n- b"
        );
    }

    #[test]
    fn a_rule_inside_a_cell_or_link_is_a_space() {
        assert_eq!(
            md("<table><tr><td>a<hr>b</td></tr></table>"),
            "| a b |\n| --- |"
        );
        assert_eq!(md(r#"<a href="/x">a<hr>b</a>"#), "[a b](https://e.test/x)");
    }

    #[test]
    fn a_list_inside_a_table_cell_does_not_close_the_item_around_the_table() {
        let html = "<ul><li>a<table><tr><td><ul><li>x</li><li>y</li></ul></td></tr></table>b</li><li>c</li></ul>";
        let out = md(html);
        assert!(out.contains("| x y |"), "{out}");
        assert!(out.starts_with("- a\n"), "{out}");
        assert!(out.ends_with("b\n- c"), "{out}");
    }

    #[test]
    fn unclosed_items_cells_rows_links_and_paragraphs_do_not_pile_up_on_the_stack() {
        // Each of these is legal HTML. If the next one did not close the last, a page of a thousand
        // would nest past the 512-entry cap and lose its markers.
        let items: String = (0..1000).map(|n| format!("<li>item {n}")).collect();
        let out = md(&format!("<ul>{items}</ul>"));
        assert_eq!(out.lines().count(), 1000);
        for (n, line) in out.lines().enumerate() {
            assert_eq!(line, format!("- item {n}"));
        }

        let rows = "<tr><td>a<td>b".repeat(1000);
        let out = md(&format!("<table>{rows}</table>"));
        assert_eq!(out.lines().count(), 1001, "1000 rows and one separator");
        assert_eq!(out.lines().last(), Some("| a | b |"));

        let links = "<a href=/x>w".repeat(1000);
        let out = md(&links);
        assert_eq!(out.matches("[w](https://e.test/x)").count(), 1000);

        let paragraphs = "<p>x".repeat(1000);
        let out = md(&paragraphs);
        assert_eq!(out.split("\n\n").count(), 1000);
    }

    #[test]
    fn pre_is_a_fenced_block_with_whitespace_kept_exactly() {
        assert_eq!(md("<pre>  a\n    b\n</pre>"), "```\n  a\n    b\n```");
        assert_eq!(
            md("<p>x</p><pre><code>fn f() {\n\tg();\n}</code></pre><p>y</p>"),
            "x\n\n```\nfn f() {\n\tg();\n}\n```\n\ny"
        );
        // Inline markup inside is plain text, and entities still decode.
        assert_eq!(
            md("<pre>a <b>b</b>  <i>c</i> &lt;d&gt;</pre>"),
            "```\na b  c <d>\n```"
        );
    }

    #[test]
    fn a_fence_is_longer_than_any_run_of_backticks_inside_it() {
        assert_eq!(md("<pre>a ``` b</pre>"), "````\na ``` b\n````");
        assert_eq!(md("<pre>`x`</pre>"), "```\n`x`\n```");
        assert_eq!(md("<pre>`````</pre>"), "``````\n`````\n``````");
    }

    #[test]
    fn a_newline_right_after_pre_is_not_part_of_the_block() {
        assert_eq!(md("<pre>\nx</pre>"), "```\nx\n```");
        assert_eq!(md("<pre>\r\nx</pre>"), "```\nx\n```");
        assert_eq!(md("<pre>\n\nx</pre>"), "```\n\nx\n```");
        assert_eq!(md("<pre><code>\nx</code></pre>"), "```\n\nx\n```");
    }

    #[test]
    fn crlf_and_lone_cr_inside_pre_become_newlines() {
        assert_eq!(md("<pre>a\r\nb\rc</pre>"), "```\na\nb\nc\n```");
    }

    #[test]
    fn an_empty_pre_prints_nothing() {
        assert_eq!(md("a<pre></pre>b"), "a\n\nb");
    }

    #[test]
    fn pre_inside_a_link_or_a_cell_is_plain_text() {
        assert_eq!(
            md(r#"<a href="/x"><pre>a  b</pre></a>"#),
            "[a b](https://e.test/x)"
        );
    }

    #[test]
    fn inline_code_uses_backticks_doubled_when_the_text_contains_one() {
        assert_eq!(md("a <code>x</code> b"), "a `x` b");
        assert_eq!(md("<code>a`b</code>"), "``a`b``");
        assert_eq!(md("<code></code>x"), "x");
        assert_eq!(md("<code>a <code>b</code></code>"), "`a b`");
    }

    #[test]
    fn strong_and_em_use_asterisks_and_keep_spacing_outside_the_markers() {
        assert_eq!(md("a <strong>b</strong> c"), "a **b** c");
        assert_eq!(md("a <b>b</b> c"), "a **b** c");
        assert_eq!(md("a <em>b</em> c"), "a *b* c");
        assert_eq!(md("a <i>b</i> c"), "a *b* c");
        assert_eq!(md("<b> padded </b>x"), "**padded** x");
        assert_eq!(md("a<b></b>b"), "ab");
        assert_eq!(md("<b><i>x</i></b>"), "***x***");
    }

    #[test]
    fn blockquote_puts_a_marker_on_every_line() {
        assert_eq!(md("<blockquote>a<br>b</blockquote>"), "> a\n> b");
        assert_eq!(
            md("<blockquote><p>a</p><p>b</p></blockquote>"),
            "> a\n>\n> b"
        );
        assert_eq!(md("x<blockquote>a</blockquote>y"), "x\n\n> a\n\ny");
        assert_eq!(
            md("<blockquote>a<blockquote>b</blockquote></blockquote>"),
            "> a\n>\n> > b"
        );
        assert_eq!(
            md("<blockquote><blockquote><p>a</p><p>b</p></blockquote></blockquote>"),
            "> > a\n> >\n> > b"
        );
        assert_eq!(
            md("<blockquote><ul><li>a</li><li>b</li></ul></blockquote>"),
            "> - a\n> - b"
        );
        assert_eq!(
            md("<blockquote><pre>a\n\nb</pre></blockquote>"),
            "> ```\n> a\n>\n> b\n> ```"
        );
    }

    #[test]
    fn a_table_is_one_pipe_line_per_row_with_a_separator_after_the_first() {
        let html = "<table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table>";
        assert_eq!(md(html), "| A | B |\n| --- | --- |\n| 1 | 2 |");
        let html = "<p>x</p>\n<table>\n<thead><tr><th>A</th></tr></thead>\n<tbody>\n<tr><td>1</td></tr>\n<tr><td>2</td></tr>\n</tbody>\n</table>\n<p>y</p>";
        assert_eq!(md(html), "x\n\n| A |\n| --- |\n| 1 |\n| 2 |\n\ny");
        assert_eq!(
            md("<table><tr><td></td><td>b</td></tr></table>"),
            "|  | b |\n| --- | --- |"
        );
    }

    #[test]
    fn text_between_a_table_and_its_first_row_stays_on_its_own_line() {
        assert_eq!(
            md("<table>caption<tr><td>a</td></tr></table>"),
            "caption\n| a |\n| --- |"
        );
    }

    #[test]
    fn table_cells_escape_pipes_and_flatten_newlines() {
        let html = "<table><tr><td>a|b</td><td>l1<br>l2<p>l3</p><ul><li>x</li><li>y</li></ul></td></tr></table>";
        assert_eq!(md(html), "| a\\|b | l1 l2 l3 x y |\n| --- | --- |");
        // A pipe outside a cell is ordinary text.
        assert_eq!(md("a|b"), "a|b");
    }

    #[test]
    fn a_td_th_or_tr_closes_the_cell_or_row_on_top_of_the_stack() {
        assert_eq!(
            md("<table><tr><td>a<td>b<tr><td>c<td>d</table>"),
            "| a | b |\n| --- | --- |\n| c | d |"
        );
        assert_eq!(
            md("<table><tr><th>a<th>b<tr><td>c</table>"),
            "| a | b |\n| --- | --- |\n| c |"
        );
    }

    #[test]
    fn other_elements_keep_their_text_inline() {
        assert_eq!(
            md("a<span>b</span><font color=red>c</font><u>d</u><custom-tag>e</custom-tag>f"),
            "abcdef"
        );
        assert_eq!(md("<span>a</span> <span>b</span>"), "a b");
        assert_eq!(
            md("<nav><a href=\"/x\">n</a></nav>"),
            "[n](https://e.test/x)"
        );
    }

    // ---- dropped subtrees: a sentinel inside must not appear ----

    #[test]
    fn dropped_elements_leave_no_trace_of_their_content() {
        let names = [
            "head", "script", "style", "noscript", "template", "iframe", "object", "svg", "math",
            "canvas", "select",
        ];
        for name in names {
            let html = format!(
                "<p>before</p><{name}>{SENTINEL} <b>inner</b> <p>block</p></{name}><p>after</p>"
            );
            assert_eq!(md(&html), "before\n\nafter", "<{name}>");
            let html = format!("a<{name}>{SENTINEL}</{name}>b");
            assert_eq!(md(&html), "ab", "<{name}> inline");
        }
        // `embed` is void: nothing can be inside it, and its attributes are never printed.
        let html = format!(r#"<p>before</p><embed src="{SENTINEL}"><p>after</p>"#);
        assert_eq!(md(&html), "before\n\nafter");
    }

    #[test]
    fn a_self_closing_svg_or_math_does_not_hide_what_follows() {
        assert_eq!(md(r#"a<svg class="icon"/>b<math/>c"#), "abc");
        assert_eq!(md(r#"a<svg viewBox="0 0 1 1" />b"#), "ab");
        // Any other element's `/>` is just a start tag, as in a browser.
        assert_eq!(md(&format!("a<iframe src=x />{SENTINEL}")), "a");
    }

    // ---- the four hidden-element forms ----

    #[test]
    fn the_hidden_attribute_hides_its_element() {
        let tags = [
            "div",
            "span",
            "p",
            "section",
            "li",
            "td",
            "a",
            "b",
            "h1",
            "ul",
            "blockquote",
        ];
        for tag in tags {
            let html =
                format!("<p>before</p><{tag} hidden>{SENTINEL} <i>x</i></{tag}><p>after</p>");
            assert_eq!(md(&html), "before\n\nafter", "<{tag} hidden>");
        }
        assert_eq!(md(&format!("a<span hidden=\"\">{SENTINEL}</span>b")), "ab");
        assert_eq!(md(&format!("a<span HIDDEN>{SENTINEL}</span>b")), "ab");
        assert_eq!(
            md(&format!("a<span hidden=until-found>{SENTINEL}</span>b")),
            "ab"
        );
    }

    #[test]
    fn aria_hidden_true_hides_its_element() {
        assert_eq!(
            md(&format!("a<span aria-hidden=\"true\">{SENTINEL}</span>b")),
            "ab"
        );
        assert_eq!(
            md(&format!("a<span aria-hidden='TRUE'>{SENTINEL}</span>b")),
            "ab"
        );
        assert_eq!(
            md(&format!("a<span ARIA-HIDDEN=true>{SENTINEL}</span>b")),
            "ab"
        );
        // Any other value leaves it visible.
        assert_eq!(md(r#"a<span aria-hidden="false">x</span>b"#), "axb");
        assert_eq!(md("a<span aria-hidden>x</span>b"), "axb");
        assert_eq!(md(r#"a<span aria-hidden="truee">x</span>b"#), "axb");
    }

    #[test]
    fn an_input_of_type_hidden_prints_nothing() {
        let html = format!(
            r#"<form>a<input type="hidden" name="t" value="{SENTINEL}">b<input type=text value="{SENTINEL}">c</form>"#
        );
        assert_eq!(md(&html), "abc");
        assert_eq!(md(r#"a<INPUT TYPE=HIDDEN value=x>b"#), "ab");
    }

    #[test]
    fn display_none_hides_its_element() {
        let styles = [
            "display:none",
            "display: none",
            "display : none ;",
            "DISPLAY:NONE",
            "color:red;display:none",
            "display:none;color:red",
            "display:none !important",
            "display: none!important",
            "display:none  !IMPORTANT  ",
            "  display:none",
            ";;display:none;;",
        ];
        for style in styles {
            let html = format!("a<span style=\"{style}\">{SENTINEL}</span>b");
            assert_eq!(md(&html), "ab", "style={style}");
        }
        assert_eq!(
            md(&format!("a<span style='display:none'>{SENTINEL}</span>b")),
            "ab"
        );
        assert_eq!(
            md(&format!("a<span style=display:none>{SENTINEL}</span>b")),
            "ab"
        );
    }

    #[test]
    fn visibility_hidden_and_collapse_hide_their_element() {
        let styles = [
            "visibility:hidden",
            "visibility: hidden",
            "Visibility:Collapse",
            "visibility:hidden !important",
            "visibility:collapse!important",
            "color:red;visibility:hidden",
        ];
        for style in styles {
            let html = format!("a<span style=\"{style}\">{SENTINEL}</span>b");
            assert_eq!(md(&html), "ab", "style={style}");
        }
    }

    #[test]
    fn styles_that_do_not_hide_leave_the_element_visible() {
        // §8 lists four forms and v1 makes no other judgement about what a human can see, so
        // `opacity` and `font-size` are not among them.
        let styles = [
            "display:block",
            "display:inline",
            "visibility:visible",
            "color:red",
            "opacity:0",
            "font-size:0",
            "display:none-ish",
            "mydisplay:none",
            "display",
            "display:",
            ":none",
            "display:none x",
            "display:inline-block;visibility:visible",
        ];
        for style in styles {
            let html = format!("a<span style=\"{style}\">x</span>b");
            assert_eq!(md(&html), "axb", "style={style}");
        }
    }

    #[test]
    fn hiding_attributes_are_read_after_references_are_decoded() {
        assert_eq!(
            md(&format!(
                "a<span style=\"display&#58;none\">{SENTINEL}</span>b"
            )),
            "ab"
        );
        assert_eq!(
            md(&format!(
                "a<span style=\"display&#x3a;&#110;one\">{SENTINEL}</span>b"
            )),
            "ab"
        );
        assert_eq!(
            md(&format!(
                "a<span aria-hidden=\"&#116;rue\">{SENTINEL}</span>b"
            )),
            "ab"
        );
    }

    #[test]
    fn a_duplicate_attribute_cannot_unhide() {
        let first = "style=\"display:none\" style=\"display:block\"";
        let second = "style=\"display:block\" style=\"display:none\"";
        for attributes in [
            first,
            second,
            "hidden hidden=\"\"",
            "aria-hidden=true aria-hidden=false",
        ] {
            let html = format!("a<span {attributes}>{SENTINEL}</span>b");
            assert_eq!(md(&html), "ab", "{attributes}");
        }
    }

    #[test]
    fn an_unclosed_hidden_element_hides_the_rest_of_the_document() {
        assert_eq!(
            md(&format!("<p>a</p><div hidden>{SENTINEL}<p>more</p>")),
            "a"
        );
        assert_eq!(
            md(&format!(
                "<p>a</p><span style=\"display:none\">{SENTINEL} <b>x"
            )),
            "a"
        );
        assert_eq!(md(&format!("<b>a<div hidden>{SENTINEL}")), "**a**");
        // An unclosed `head` hides the body that follows it; only `<body>` ends it.
        assert_eq!(
            md(&format!("<head><title>T</title>{SENTINEL}<p>x</p>")),
            "Title: T"
        );
        // An unclosed `script` is the rest of the page.
        assert_eq!(md(&format!("a<script>{SENTINEL}<p>x</p>")), "a");
    }

    #[test]
    fn a_hidden_element_ends_at_its_own_end_tag_not_an_inner_one() {
        let html = format!("a<div hidden><div>{SENTINEL}</div>{SENTINEL}</div>b");
        assert_eq!(md(&html), "ab");
        let html = format!(
            "a<span hidden><span>{SENTINEL}</span><span>{SENTINEL}</span>{SENTINEL}</span>b"
        );
        assert_eq!(md(&html), "ab");
        let html = format!("<p>a</p><div hidden><p hidden>{SENTINEL}</p>{SENTINEL}</div><p>b</p>");
        assert_eq!(md(&html), "a\n\nb");
        // A hidden element does not stop an implied close from reaching it.
        let html = format!("<p>a<span hidden><div>{SENTINEL}</div></span>b");
        assert!(!md(&html).contains(SENTINEL));
    }

    #[test]
    fn hidden_void_elements_print_nothing_and_hide_nothing() {
        assert_eq!(
            md("a<input hidden>b<br hidden>c<img hidden alt=x>d<hr hidden>e"),
            "abcde"
        );
    }

    // ---- script and style: raw text ----

    #[test]
    fn script_content_is_skipped_to_the_matching_end_tag() {
        let html = format!("<p>a</p><script>var s = \"</div><p>{SENTINEL}\";</script><p>b</p>");
        assert_eq!(md(&html), "a\n\nb");
        // The plan's own case: markup inside a script string cannot reopen the page.
        assert_eq!(md("<script>var s = \"</div><p>x\";</script>"), "");
        assert_eq!(
            md("a<script>/* </style> */ var x = '<!--';</script>b"),
            "ab"
        );
        assert_eq!(md("a<script>if (a < b && c > d) {}</script>b"), "ab");
    }

    #[test]
    fn style_content_is_skipped() {
        let html = format!("a<style>p {{ content: \"</p>{SENTINEL}\" }}</style>b");
        assert_eq!(md(&html), "ab");
    }

    #[test]
    fn a_raw_text_end_tag_matches_case_insensitively_and_needs_a_boundary() {
        assert_eq!(md(&format!("a<SCRIPT>{SENTINEL}</ScRiPt >b")), "ab");
        assert_eq!(md(&format!("a<script>{SENTINEL}</script\n>b")), "ab");
        assert_eq!(md(&format!("a<script>{SENTINEL}</script/>b")), "ab");
        assert_eq!(md(&format!("a<script>{SENTINEL}</script x=\">\">b")), "ab");
        // `</scripts>` does not end it, so the rest of the page stays inside the script.
        assert_eq!(md(&format!("a<script>{SENTINEL}</scripts>{SENTINEL}")), "a");
        // The input ends inside the end tag.
        assert_eq!(md(&format!("a<script>{SENTINEL}</script")), "a");
        assert_eq!(md(&format!("a<style>{SENTINEL}</style")), "a");
    }

    // ---- the tokenizer ----

    #[test]
    fn a_gt_inside_an_attribute_value_does_not_end_the_tag() {
        assert_eq!(
            md(r#"<a href="/x>y" title='a>b'>t</a>"#),
            "[t](https://e.test/x>y)"
        );
        assert_eq!(md(r#"<div title="a > b">text</div>"#), "text");
        assert_eq!(md(r#"<img alt="a > b">"#), "[image: a > b]");
        assert_eq!(md(r#"<div data-x='"' title="'">text</div>"#), "text");
    }

    #[test]
    fn an_end_tag_may_carry_attributes_with_a_gt_in_them() {
        assert_eq!(md(r#"a<b>x</b y=">">z"#), "a**x**z");
        assert_eq!(md(r#"a<span hidden>S</span title='>'>b"#), "ab");
    }

    #[test]
    fn attribute_syntax_variants_are_read() {
        assert_eq!(md("<a\nhref\n=\n'/x'\n>t</a>"), "[t](https://e.test/x)");
        assert_eq!(md(r#"<a href = "/x" >t</a>"#), "[t](https://e.test/x)");
        assert_eq!(md(r#"<a/href="/x">t</a>"#), "[t](https://e.test/x)");
        assert_eq!(md(r#"<a HREF="/x" CLASS=y>t</a>"#), "[t](https://e.test/x)");
        assert_eq!(
            md(r#"<a class href="/first" href="/second">t</a>"#),
            "[t](https://e.test/first)"
        );
        assert_eq!(md(r#"<a =x href="/x">t</a>"#), "[t](https://e.test/x)");
    }

    #[test]
    fn comments_are_dropped() {
        assert_eq!(md("a<!-- <b>x</b> -->b"), "ab");
        assert_eq!(md(&format!("a<!--{SENTINEL}-->b")), "ab");
        assert_eq!(md(&format!("a<!--{SENTINEL}--!>b")), "ab");
        assert_eq!(md("a<!-->b"), "ab");
        assert_eq!(md("a<!--->b"), "ab");
        assert_eq!(md("a<!---->b"), "ab");
        assert_eq!(md("a<!--- -- -->b"), "ab");
        assert_eq!(md("a<!-- </div> -->b"), "ab");
        // Unterminated: the rest of the page is the comment.
        assert_eq!(md(&format!("a<!--{SENTINEL}")), "a");
    }

    #[test]
    fn bogus_comments_and_declarations_are_dropped() {
        assert_eq!(md("<!DOCTYPE html><p>a</p>"), "a");
        assert_eq!(md("<?xml version=\"1.0\"?><p>a</p>"), "a");
        assert_eq!(md("a<![CDATA[ x ]]>b"), "ab");
        assert_eq!(md("a</ x>b"), "ab");
        assert_eq!(md("a</>b"), "ab");
        assert_eq!(md(&format!("a<!{SENTINEL}>b")), "ab");
    }

    #[test]
    fn a_lt_that_starts_no_tag_is_text() {
        assert_eq!(md("1 < 2 and 3 <4"), "1 < 2 and 3 <4");
        assert_eq!(md("a <3 b"), "a <3 b");
        assert_eq!(md("<"), "<");
        assert_eq!(md("a<"), "a<");
        assert_eq!(md("<<<"), "<<<");
        assert_eq!(md("<日本>x</日本>"), "<日本>x");
    }

    #[test]
    fn an_unterminated_tag_ends_the_page() {
        assert_eq!(md("a<div"), "a");
        assert_eq!(md("a<div class=\"x"), "a");
        assert_eq!(md("a<div class="), "a");
        assert_eq!(md("a</div"), "a");
        assert_eq!(md("a</"), "a");
    }

    // ---- the title and the head ----

    #[test]
    fn the_title_becomes_a_first_line() {
        assert_eq!(
            md("<html><head><title>My Page</title></head><body><p>x</p></body></html>"),
            "Title: My Page\n\nx"
        );
        assert_eq!(
            md("<title>  A &amp;\n  B </title><p>x</p>"),
            "Title: A & B\n\nx"
        );
        assert_eq!(md("<head><title>Only</title></head>"), "Title: Only");
        assert_eq!(md("<TITLE>Upper</TITLE>x"), "Title: Upper\n\nx");
        // The title is text, never markup.
        assert_eq!(
            md("<title>A <b>x</b> &lt;i&gt;</title>"),
            "Title: A <b>x</b> <i>"
        );
        // An empty title prints nothing, and the first title is the one that counts.
        assert_eq!(md("<title></title><p>x</p>"), "x");
        assert_eq!(md("<title> </title><title>Second</title><p>x</p>"), "x");
        assert_eq!(
            md("<title>First</title><title>Second</title><p>x</p>"),
            "Title: First\n\nx"
        );
    }

    #[test]
    fn a_title_in_a_hidden_element_or_after_other_text_is_dropped() {
        assert_eq!(
            md(&format!(
                "<div hidden><title>{SENTINEL}</title></div><p>x</p>"
            )),
            "x"
        );
        assert_eq!(md("<p>x</p><title>Late</title>"), "x");
        assert_eq!(
            md(&format!("<svg><title>{SENTINEL}</title></svg><p>x</p>")),
            "x"
        );
    }

    #[test]
    fn an_unterminated_title_is_the_rest_of_the_page() {
        assert_eq!(
            md("<title>Open &amp; shut <p>x</p>"),
            "Title: Open & shut <p>x</p>"
        );
        // And nothing after it is read as markup.
        assert_eq!(
            md(&format!("<title>t<script>{SENTINEL}")),
            "Title: t<script>SENTINELWORD"
        );
    }

    #[test]
    fn an_explicit_body_ends_a_head_that_was_never_closed() {
        assert_eq!(
            md("<head><title>T</title><meta name=x><body><p>x</p>"),
            "Title: T\n\nx"
        );
        // Without it the head hides the rest.
        assert_eq!(md("<head><title>T</title><p>x</p>"), "Title: T");
    }

    // ---- recovery ----

    #[test]
    fn malformed_nesting_keeps_the_text() {
        assert_eq!(md("<p><div>a</p>b"), "ab");
        assert_eq!(md("<b><i>x</b>y</i>"), "***x***y");
        assert_eq!(md("<div><span>a</div>b</span>"), "a\n\nb");
        assert_eq!(md("<p>a<p>b<p>c"), "a\n\nb\n\nc");
        assert_eq!(md("</div></p></b>x</i>"), "x");
        assert_eq!(md("<ul><li>a<li>b</ul>c"), "- a\n- b\n\nc");
    }

    #[test]
    fn a_block_start_closes_an_open_p() {
        assert_eq!(md("<p>a<div>b</div>c"), "a\n\nb\n\nc");
        assert_eq!(md("<p>a<ul><li>b</li></ul>"), "a\n\n- b");
        assert_eq!(md("<p>a<h2>b</h2>"), "a\n\n## b");
        assert_eq!(md("<p>a<span>b</span>c"), "abc");
    }

    #[test]
    fn an_end_tag_with_no_open_element_is_ignored() {
        assert_eq!(md("a</span>b</div>c"), "abc");
        assert_eq!(md("<ul><li>a</li></li></li><li>b</li></ul>"), "- a\n- b");
        assert_eq!(md("a</br>b"), "ab");
    }

    #[test]
    fn void_elements_are_never_pushed() {
        assert_eq!(md("<div>a<img src=x><input><wbr>b</div>c"), "ab\n\nc");
        // An end tag for a void element is ignored, and nothing waits for one.
        assert_eq!(md("a<hr></hr>b"), "a\n\n---\n\nb");
        assert_eq!(md("<b>a<br>b</b>"), "**a\nb**");
    }

    // ---- text ----

    #[test]
    fn whitespace_collapses_outside_pre() {
        assert_eq!(md("  a \t\n  b\r\n\r\nc  "), "a b c");
        assert_eq!(md("<p>  a  </p>  <p>  b  </p>"), "a\n\nb");
        assert_eq!(md("a <b>b</b> <i>c</i>"), "a **b** *c*");
        assert_eq!(md("a<b> b </b>c"), "a **b** c");
        assert_eq!(md("a<b><i> x</i></b>"), "a ***x***");
        assert_eq!(md("a <b> </b> c"), "a c");
        assert_eq!(
            md(r#"see<a href="/x"> here</a>."#),
            "see [here](https://e.test/x)."
        );
        assert_eq!(md("word<code> x</code>"), "word `x`");
    }

    #[test]
    fn named_entities_decode_from_the_table() {
        let table = [
            ("amp", "&"),
            ("lt", "<"),
            ("gt", ">"),
            ("quot", "\""),
            ("apos", "'"),
            ("copy", "\u{a9}"),
            ("reg", "\u{ae}"),
            ("trade", "\u{2122}"),
            ("hellip", "\u{2026}"),
            ("mdash", "\u{2014}"),
            ("ndash", "\u{2013}"),
            ("lsquo", "\u{2018}"),
            ("rsquo", "\u{2019}"),
            ("ldquo", "\u{201c}"),
            ("rdquo", "\u{201d}"),
            ("sbquo", "\u{201a}"),
            ("bdquo", "\u{201e}"),
            ("laquo", "\u{ab}"),
            ("raquo", "\u{bb}"),
            ("bull", "\u{2022}"),
            ("middot", "\u{b7}"),
            ("times", "\u{d7}"),
            ("divide", "\u{f7}"),
            ("deg", "\u{b0}"),
            ("plusmn", "\u{b1}"),
            ("micro", "\u{b5}"),
            ("euro", "\u{20ac}"),
            ("pound", "\u{a3}"),
            ("yen", "\u{a5}"),
            ("cent", "\u{a2}"),
            ("sect", "\u{a7}"),
            ("para", "\u{b6}"),
            ("larr", "\u{2190}"),
            ("rarr", "\u{2192}"),
            ("uarr", "\u{2191}"),
            ("darr", "\u{2193}"),
            ("harr", "\u{2194}"),
            ("frac12", "\u{bd}"),
            ("frac14", "\u{bc}"),
            ("frac34", "\u{be}"),
        ];
        // About forty names (§8): these, and `nbsp`, which is a space.
        for (name, expected) in table {
            assert_eq!(
                md(&format!("x&{name};y")),
                format!("x{expected}y"),
                "&{name};"
            );
        }
        assert_eq!(table.len(), 40);
    }

    #[test]
    fn nbsp_becomes_a_space() {
        assert_eq!(md("a&nbsp;b"), "a b");
        assert_eq!(md("a\u{a0}b"), "a b");
        assert_eq!(md("a &nbsp; b"), "a b");
        assert_eq!(md("&nbsp;x&nbsp;"), "x");
        assert_eq!(md("<pre>a&nbsp;b\u{a0}c</pre>"), "```\na b c\n```");
    }

    #[test]
    fn numeric_entities_decode_fully() {
        assert_eq!(md("&#65;&#x41;&#X41;&#97"), "AAAa");
        assert_eq!(md("&#8212;&#x2014;"), "\u{2014}\u{2014}");
        assert_eq!(md("&#x1F600;"), "\u{1F600}");
        assert_eq!(md("&#0065;"), "A");
        assert_eq!(md("a&#65b"), "aAb");
        assert_eq!(md("&#x41g"), "Ag");
    }

    #[test]
    fn invalid_numeric_entities_become_the_replacement_character() {
        let references = [
            "&#0;",
            "&#xD800;",
            "&#xDFFF;",
            "&#x110000;",
            "&#1114112;",
            "&#99999999999999999999;",
            "&#xFFFFFFFFFFFF;",
        ];
        for reference in references {
            assert_eq!(md(&format!("a{reference}b")), "a\u{FFFD}b", "{reference}");
        }
        // C0 and C1 controls decode to controls, and controls are removed like any other.
        assert_eq!(md("a&#1;b&#x7f;c&#128;d"), "abcd");
    }

    #[test]
    fn unknown_and_unterminated_entities_stay_as_written() {
        assert_eq!(
            md("&notanentity; &amp &lt &#; &#x; & &&amp;"),
            "&notanentity; &amp &lt &#; &#x; & &&"
        );
        assert_eq!(md("&AMP; &Amp; &copy &nbsp"), "&AMP; &Amp; &copy &nbsp");
        assert_eq!(md("AT&T; x&y"), "AT&T; x&y");
        assert_eq!(md("&"), "&");
        assert_eq!(md("a&"), "a&");
        assert_eq!(md("&#"), "&#");
    }

    #[test]
    fn entities_never_become_markup() {
        assert_eq!(
            md("&lt;script&gt;alert(1)&lt;/script&gt;"),
            "<script>alert(1)</script>"
        );
        assert_eq!(md("&lt;div hidden&gt;x"), "<div hidden>x");
        assert_eq!(md("&#60;b&#62;x"), "<b>x");
    }

    #[test]
    fn control_characters_are_removed_except_tab_and_newline() {
        assert_eq!(
            md("a\u{1b}[31mb\u{7}c\u{0}d\u{7f}e\u{85}f\u{9b}g"),
            "a[31mbcdefg"
        );
        // Tab and newline survive in a fenced block; in running text they are whitespace.
        assert_eq!(md("<pre>a\tb\nc\u{1b}d</pre>"), "```\na\tb\ncd\n```");
        assert_eq!(md("a\tb\nc"), "a b c");
        // And in the other places text reaches the output from.
        assert_eq!(md("<img alt=\"a\u{1b}b\">"), "[image: ab]");
        assert_eq!(md("<title>a\u{1b}[2Jb</title>"), "Title: a[2Jb");
        assert_eq!(naive("<a href=\"https://x.test/\u{1b}[2J\">t</a>"), "t");
    }

    // ---- the budget ----

    #[test]
    fn a_budget_of_100_stops_early_and_sets_truncated() {
        let html = "<p>word </p>".repeat(1000);
        let out = to_markdown(&html, 100, &resolve);
        assert!(out.truncated);
        assert!(out.text.len() <= 100, "{} bytes", out.text.len());
        assert!(out.text.starts_with("word\n\nword"));
        // The same page with room is complete.
        let full = to_markdown(&html, 1_000_000, &resolve);
        assert!(!full.truncated);
        assert_eq!(full.text.matches("word").count(), 1000);
    }

    #[test]
    fn the_converter_stops_reading_once_the_budget_is_passed() {
        let calls = std::cell::Cell::new(0usize);
        let count = |_: &str| {
            calls.set(calls.get() + 1);
            None
        };
        let html = "<a href=\"/x\">word</a> ".repeat(100_000);
        let out = to_markdown(&html, 100, &count);
        assert!(out.truncated);
        assert!(calls.get() < 100, "{} closure calls", calls.get());
    }

    #[test]
    fn text_that_fits_the_budget_is_not_truncated() {
        let out = to_markdown("<p>abcde</p>", 5, &resolve);
        assert_eq!((out.text.as_str(), out.truncated), ("abcde", false));
        let out = to_markdown("<p>abcdef</p>", 5, &resolve);
        assert_eq!((out.text.as_str(), out.truncated), ("abcde", true));
        let out = to_markdown("", 0, &resolve);
        assert_eq!((out.text.as_str(), out.truncated), ("", false));
        let out = to_markdown("<p>a</p>", 0, &resolve);
        assert_eq!((out.text.as_str(), out.truncated), ("", true));
    }

    #[test]
    fn a_cut_falls_on_a_line_boundary_in_the_second_half_else_a_character_boundary() {
        // The newline at 7 is past half of 10: cut there.
        let mut text = "abcdefg\nhijklmnop".to_string();
        assert!(cut_at_line(&mut text, 10));
        assert_eq!(text, "abcdefg");
        // In the first half: cut at the budget.
        let mut text = "ab\ncdefghijklmnop".to_string();
        assert!(cut_at_line(&mut text, 10));
        assert_eq!(text, "ab\ncdefghi");
        // Exactly at half is not enough (jcode's `>`).
        let mut text = "abcde\nfghijklmnop".to_string();
        assert!(cut_at_line(&mut text, 10));
        assert_eq!(text, "abcde\nfghi");
        // Within the budget nothing is cut.
        let mut text = "short".to_string();
        assert!(!cut_at_line(&mut text, 5));
        assert!(!cut_at_line(&mut text, 100));
        assert_eq!(text, "short");
    }

    #[test]
    fn a_cut_never_splits_a_character() {
        let text = "aé日😀bcdéf\n日本語";
        for budget in 0..text.len() {
            let mut cut = text.to_string();
            cut_at_line(&mut cut, budget);
            assert!(cut.len() <= budget, "budget {budget}");
            assert!(text.starts_with(&cut), "budget {budget}");
        }
        // Through the converter: the budget lands inside the second character.
        let out = to_markdown("<p>日本語日本語</p>", 4, &resolve);
        assert_eq!((out.text.as_str(), out.truncated), ("日", true));
    }

    #[test]
    fn a_truncated_list_ends_on_a_whole_line() {
        let items: String = (0..20).map(|n| format!("<li>item {n:02}</li>")).collect();
        let out = to_markdown(&format!("<ul>{items}</ul>"), 60, &resolve);
        assert!(out.truncated);
        assert!(!out.text.is_empty());
        assert!(
            out.text.lines().all(|line| line.len() == "- item 00".len()),
            "{:?}",
            out.text
        );
    }

    #[test]
    fn the_title_counts_toward_the_budget() {
        let out = to_markdown("<title>Hello World</title><p>x</p>", 8, &resolve);
        assert_eq!((out.text.as_str(), out.truncated), ("Title: H", true));
    }

    // ---- hostile input: total, linear, bounded ----

    #[test]
    fn six_hundred_nested_divs_do_not_overflow_and_the_text_survives() {
        let html = format!("{}deep text{}", "<div>".repeat(600), "</div>".repeat(600));
        assert_eq!(md(&html), "deep text");
        for tag in [
            "span",
            "b",
            "i",
            "a",
            "p",
            "ul",
            "li",
            "table",
            "tr",
            "td",
            "blockquote",
            "section",
            "pre",
            "code",
            "h1",
        ] {
            let open = format!("<{tag}>").repeat(600);
            let close = format!("</{tag}>").repeat(600);
            let out = md(&format!("{open}deep text{close}"));
            assert!(out.contains("deep text"), "<{tag}>: {out:?}");
        }
    }

    #[test]
    fn the_element_stack_never_holds_more_than_the_cap() {
        let html = "<div><span><b>".repeat(1000);
        let mut converter = Converter::new(usize::MAX, &resolve);
        converter.run(&html);
        assert_eq!(converter.stack.len(), MAX_OPEN_ELEMENTS);
        let counted: usize = converter.counts.values().map(|&n| n as usize).sum();
        assert_eq!(counted, converter.stack.len());
    }

    #[test]
    fn nesting_past_the_cap_inside_a_hidden_element_hides_the_rest() {
        let html = format!(
            "<p>a</p><div hidden>{}{SENTINEL}{}<p>{SENTINEL}</p></div><p>b</p>",
            "<span>".repeat(600),
            "</span>".repeat(600)
        );
        assert_eq!(md(&html), "a");
        // A hidden element that can no longer be tracked hides the rest too.
        let html = format!("{}<div hidden>{SENTINEL}</div>after", "<span>".repeat(600));
        assert_eq!(md(&html), "");
        // With nothing hidden, nesting past the cap loses no text.
        let html = format!("{}x{}y", "<span>".repeat(600), "</span>".repeat(600));
        assert_eq!(md(&html), "xy");
    }

    /// Convert `html` with a budget no page reaches and with the tool's own 40,000, and check what
    /// holds either way. Completion is the assertion: no time is asserted, so a slow machine
    /// cannot fail it, but a hang or a panic does.
    fn finishes(shape: &str, html: &str) {
        let out = to_markdown(html, usize::MAX / 2, &resolve);
        assert!(
            !out.truncated,
            "{shape}: nothing can pass an unbounded budget"
        );
        let out = to_markdown(html, 40_000, &resolve);
        assert!(out.text.len() <= 40_000, "{shape}");
    }

    const FIVE_MB: usize = 5_000_000;

    #[test]
    fn a_five_megabyte_input_finishes_text_and_blocks() {
        finishes("text", &"word ".repeat(FIVE_MB / 5));
        finishes("paragraphs", &"<p>word</p>".repeat(FIVE_MB / 11));
        finishes(
            "pre lines",
            &format!("<pre>{}</pre>", "line\n".repeat(FIVE_MB / 5)),
        );
        finishes("list items", &"<li>x</li>".repeat(FIVE_MB / 10));
        finishes("table cells", &"<table><tr><td>x".repeat(FIVE_MB / 16));
    }

    #[test]
    fn a_five_megabyte_input_finishes_nesting_and_end_tags() {
        finishes("nesting bomb", &"<div>".repeat(FIVE_MB / 5));
        finishes("unclosed inline", &"<b><i><a href=/x>".repeat(FIVE_MB / 17));
        finishes("end tags", &"</div></p></b>".repeat(FIVE_MB / 14));
        finishes(
            "deep stack, then end tags",
            &format!("{}{}", "<div>".repeat(511), "</p>".repeat(FIVE_MB / 4)),
        );
        finishes("nested lists", &"<ul><li>x".repeat(FIVE_MB / 9));
        finishes(
            "hidden nesting",
            &format!("<div hidden>{}", "<span>".repeat(FIVE_MB / 6)),
        );
    }

    #[test]
    fn a_five_megabyte_input_finishes_broken_markup() {
        finishes("lt", &"<".repeat(FIVE_MB));
        finishes("ampersands", &"&".repeat(FIVE_MB));
        finishes("entities", &"&amp;&#65;&#xZZ;&#;".repeat(FIVE_MB / 19));
        finishes("digits", &format!("&#{}", "9".repeat(FIVE_MB)));
        finishes("comment openers", &"<!--".repeat(FIVE_MB / 4));
        finishes("dashes", &format!("<!--{}", "-".repeat(FIVE_MB)));
        finishes(
            "attributes",
            &format!("<div {}>x</div>", "a=1 ".repeat(FIVE_MB / 4)),
        );
        finishes(
            "one huge attribute",
            &format!("<div title=\"{}\">x</div>", "a".repeat(FIVE_MB)),
        );
        finishes(
            "one huge style",
            &format!("<div style=\"{}\">x</div>", "a:b;".repeat(FIVE_MB / 4)),
        );
        finishes(
            "unterminated quote",
            &format!("<a href=\"{}", "x".repeat(FIVE_MB)),
        );
        finishes(
            "tag names",
            &"<abcdefghijklmnopqrstuvwxyz>".repeat(FIVE_MB / 27),
        );
        finishes("one huge tag name", &format!("<{}>x", "a".repeat(FIVE_MB)));
        finishes("scripts", &"<script>x</script>".repeat(FIVE_MB / 18));
        finishes(
            "unterminated script",
            &format!("<script>{}", "</scrip".repeat(FIVE_MB / 7)),
        );
        finishes("titles", &"<title>x</title>".repeat(FIVE_MB / 16));
    }

    #[test]
    fn a_five_megabyte_input_finishes_backticks() {
        finishes(
            "backticks in pre",
            &format!("<pre>{}</pre>", "`".repeat(FIVE_MB)),
        );
        finishes("code spans", &"<code>`</code>".repeat(FIVE_MB / 14));
        finishes("code that never closes", &"<code>".repeat(FIVE_MB / 6));
    }

    #[test]
    fn deep_prefixes_stay_within_the_budget() {
        let html = format!(
            "{}{}",
            "<blockquote><ul><li>".repeat(300),
            "line<br>".repeat(200_000)
        );
        let out = to_markdown(&html, 40_000, &resolve);
        assert!(out.truncated);
        assert!(out.text.len() <= 40_000);
        // The converter itself stops within one step's overshoot, not at the end of the page.
        let mut converter = Converter::new(40_000, &resolve);
        converter.run(&html);
        assert!(converter.done);
        assert!(
            converter.out.len() <= 40_000 + 4_096,
            "{}",
            converter.out.len()
        );
    }

    /// A page with a little of everything, including multibyte characters.
    const RICH_PAGE: &str = "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Rich &amp; page é日😀</title><style>p { color: red }</style><script>var a = '</p>';</script></head><body><h1>Heading</h1><p>Para <b>bold</b> <i>it</i> <code>c`d</code> <a href=\"/x?a=1&amp;b=2\">link</a> <img alt=\"pic\" src=x> <span hidden>S</span><span style=\"display:none\">S</span> text &nbsp; &copy; &#65;&#x42;&bogus;</p><ul><li>one<ul><li>nested</li></ul></li><li>two</li></ul><ol><li>a</li><li>b</li></ol><blockquote><p>quote</p><pre>pre\n  text ``` </pre></blockquote><table><thead><tr><th>A</th><th>B|C</th></tr></thead><tbody><tr><td>1<td>2<tr><td colspan=2>3</table><!-- comment --><!bogus><?pi?><hr><div aria-hidden=\"true\">S</div><svg><title>S</title></svg><textarea>t</textarea><noscript>S</noscript></body></html>";

    #[test]
    fn the_rich_page_converts_as_expected() {
        let out = md(RICH_PAGE);
        assert!(out.starts_with("Title: Rich & page é日😀\n\n# Heading\n\nPara **bold** *it*"));
        assert!(out.contains("[link](https://e.test/x?a=1&b=2)"));
        assert!(out.contains("[image: pic]"));
        assert!(out.contains("- one\n  - nested\n- two"));
        assert!(out.contains("1. a\n2. b"));
        assert!(out.contains("| A | B\\|C |\n| --- | --- |\n| 1 | 2 |\n| 3 |"));
        // Every hidden thing in the page spells a capital S; no visible text does.
        assert!(!out.contains('S'), "{out}");
    }

    #[test]
    fn every_prefix_of_a_rich_page_converts_without_panicking() {
        for end in 0..=RICH_PAGE.len() {
            if !RICH_PAGE.is_char_boundary(end) {
                continue;
            }
            for budget in [0usize, 3, 40, 100_000] {
                let out = to_markdown(&RICH_PAGE[..end], budget, &resolve);
                assert!(out.text.len() <= budget, "prefix {end}, budget {budget}");
            }
        }
    }

    #[test]
    fn every_single_character_deletion_of_a_rich_page_converts_without_panicking() {
        for (at, c) in RICH_PAGE.char_indices() {
            let mut mutated = String::with_capacity(RICH_PAGE.len());
            mutated.push_str(&RICH_PAGE[..at]);
            mutated.push_str(&RICH_PAGE[at + c.len_utf8()..]);
            let out = to_markdown(&mutated, 100_000, &resolve);
            assert!(out.text.len() <= 100_000, "deleting {c:?} at {at}");
        }
    }

    #[test]
    fn non_ascii_tag_and_attribute_names_and_values_do_not_panic() {
        assert_eq!(md("<a日 hidden>S</a日>y"), "y");
        assert_eq!(md("<p é=\"1\" hidden>S</p>x"), "x");
        assert_eq!(md("<img alt=\"日本語 😀\">"), "[image: 日本語 😀]");
        assert_eq!(md("<div title=日本語>é</div>"), "é");
        assert_eq!(md("é<b>日</b>😀"), "é**日**😀");
    }

    /// A small deterministic generator (xorshift64*), so the soup test needs no dependency and
    /// fails the same way every run.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    const FRAGMENTS: &[&str] = &[
        "<",
        ">",
        "</",
        "/>",
        "<!--",
        "-->",
        "--!>",
        "<!",
        "<?",
        "?>",
        "&",
        "&amp;",
        "&#",
        "&#x",
        ";",
        "#",
        "=",
        "\"",
        "'",
        " ",
        "\n",
        "\t",
        "\r\n",
        "\u{0}",
        "\u{1b}",
        "\u{a0}",
        "é",
        "日",
        "😀",
        "a",
        "b",
        "text",
        "href",
        "style",
        "hidden",
        "aria-hidden",
        "display:none",
        "true",
        "<div",
        "<p>",
        "</p>",
        "<div>",
        "</div>",
        "<a href=",
        "<a href=\"/x\">",
        "</a>",
        "<b>",
        "</b>",
        "<i>",
        "</i>",
        "<ul>",
        "</ul>",
        "<ol>",
        "<li>",
        "</li>",
        "<table>",
        "<tr>",
        "<td>",
        "<th>",
        "</td>",
        "</tr>",
        "</table>",
        "<pre>",
        "</pre>",
        "<code>",
        "</code>",
        "`",
        "<blockquote>",
        "</blockquote>",
        "<h1>",
        "</h1>",
        "<br>",
        "<hr>",
        "<img alt=\"x\">",
        "<script>",
        "</script>",
        "<style>",
        "</style>",
        "<title>",
        "</title>",
        "<head>",
        "</head>",
        "<body>",
        "<svg>",
        "</svg>",
        "<span hidden>",
        "</span>",
        "<input type=hidden>",
        "<textarea>",
        "<noscript>",
        "</noscript>",
        "<select>",
        "<option>",
        "</select>",
        "|",
        "\\",
        "<svg/>",
        "<math>",
        "</math>",
    ];

    #[test]
    fn random_markup_soup_never_panics_loops_or_leaves_the_stack_unbalanced() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for round in 0..600 {
            let pieces = 1 + rng.below(300);
            let mut html = String::new();
            for _ in 0..pieces {
                html.push_str(FRAGMENTS[rng.below(FRAGMENTS.len())]);
            }
            for budget in [0usize, 1, 7, 100, 4_000, 1_000_000] {
                let out = to_markdown(&html, budget, &resolve);
                assert!(out.text.len() <= budget, "round {round}, budget {budget}");
                assert!(
                    !out.text.ends_with([' ', '\t', '\n']),
                    "round {round}: {:?}",
                    out.text
                );
                // Same input, same output.
                let again = to_markdown(&html, budget, &resolve);
                assert_eq!((&again.text, again.truncated), (&out.text, out.truncated));
            }
            // Every counter an entry raises, closing it lowers: after everything is closed the
            // converter is back where it began.
            let mut converter = Converter::new(1_000_000, &resolve);
            converter.run(&html);
            while !converter.stack.is_empty() {
                converter.pop_one();
            }
            assert!(converter.counts.is_empty(), "round {round}: counts");
            assert!(converter.lists.is_empty(), "round {round}: lists");
            assert!(converter.tables.is_empty(), "round {round}: tables");
            assert!(converter.lazy.is_empty(), "round {round}: lazy markers");
            let counters = [
                converter.hide,
                converter.head_open,
                converter.flat,
                converter.cell,
                converter.pre,
                converter.code,
                converter.quote_depth,
            ];
            assert_eq!(counters, [0; 7], "round {round}");
        }
    }
}
