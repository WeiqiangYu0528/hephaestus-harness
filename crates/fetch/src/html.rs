//! The HTML to markdown converter (webfetch.md §7.4, §8): a single-pass tokenizer and an emitter.
//! Pure, linear, no regex and no recursion.
//!
//! **The properties that matter** (§7.4): it drops what a human cannot see, it is total (no input
//! makes it panic) and it is linear (claude-code had to fix a hang on very large pages,
//! `CHANGELOG.md:2886`). Every loop below consumes at least one byte per iteration; the element
//! stack is an explicit `Vec` capped at [`MAX_OPEN_ELEMENTS`]; end tags find their element through
//! a per-name index of the innermost open one and pop, so a pop is paid for by the push it undoes;
//! and every slice is cut at an ASCII delimiter, so none lands inside a character.
//!
//! **Dropped, with everything inside** (§8): `head` (but `<title>` becomes a first line, `Title:
//! …`), `script`, `style`, `noscript`, `template`, `iframe`, `noembed`, `noframes`, `object`,
//! `embed`, `svg`, `math`, `canvas`, `select`, and any element a human cannot see: the `hidden`
//! attribute, `aria-hidden="true"`, `<input type="hidden">`, and an inline `style` that sets
//! `display: none`, `visibility: hidden` or `visibility: collapse`, `!important` included. That
//! list is deepseek's `removeNonVisibleContent` (`packages/web/tool-web/src/fetch.ts:32-50`),
//! whose attribute values are read after character references are decoded, as a browser reads
//! them; a `style` is then read as a browser's CSS parser reads it (comments, strings, `url(`,
//! escapes, `! important`), because an attribute the converter misreads shows what a browser
//! hides.
//!
//! **Text, never markup** (§8, R1 fix, 2026-10-02): the HTML tokenizer reads the content of some
//! elements as text up to the matching end tag, and so does this. `script`, `style`, `iframe`,
//! `noembed`, `noframes`, `noscript` and `xmp` are raw text, `title` and `textarea` are RCDATA
//! (references decoded), and `plaintext` is raw text to the end of the page. A script follows the
//! tokenizer's own escape states, so `<!--<script></script>` does not end it at the first
//! `</script>`. A `<![CDATA[` section inside `svg` or `math` ends at `]]>`. Markup inside any of
//! them can therefore neither reopen the page nor end a hidden element. The first group is
//! dropped; `textarea`, `xmp` and `plaintext` are shown, as text, unless something hides them.
//! Inside `svg` and `math` a browser reads these elements' children as markup and not as text, so
//! one whose text holds a `<` (whole CDATA sections apart) hides the rest of the page; and a
//! browser that has left the foreign content (an HTML breakout tag pops it) reads a CDATA
//! section as a bogus comment, so one whose text holds a `>` does too.
//!
//! **Never toward showing what was hidden** (§8): an element that stays unclosed hides the rest
//! of the document, so the converter fails toward less text. A hidden element it can no longer
//! track (the stack is full) does the same, and so does an end tag that would end a hidden
//! element from outside it (below).
//!
//! **Recovery, not a tree algorithm** (§8): an end tag pops to the nearest open element of its
//! name and is ignored when none is open; a block start closes an open `p`; an `li` closes an open
//! `li` of the same list; void elements are never pushed. Three more rules are the same kind of
//! thing, each cheap and each answering a page that is legal HTML: an `a` closes an open `a`, a
//! `td`, `th` or `tr` closes an open cell or row on top of the stack, and an explicit `<body>`
//! ends a `head` that was never closed (the one case where the hide-the-rest rule would swallow a
//! whole page for an omitted optional end tag). None of these crosses a hidden element, and
//! neither does an end tag (`close` and `may_close`; §8, R1 fix, 2026-10-02):
//!
//! - **a hiding element is a scope boundary**, as `template` and `object` are for a browser: an
//!   end tag for an element below the innermost hiding one is ignored;
//! - while something hides, an end tag is ignored when its element holds an open element that a
//!   browser would not pop: `<span hidden><div>` is still open at `</span>`, and so is a `<div
//!   hidden>` around a table cell at `</div>`. What a browser pops depends on the end tag's name
//!   (`EndClass`), and the special elements and the scope boundaries are the standard's;
//! - a hiding element keeps its exact name, and only an end tag of that name ends it, because the
//!   hash that end tags are found by can be collided on purpose;
//! - a formatting element or a `form` that hides is not ended while a formatting element may be
//!   kept in the list that a browser has of them, apart from its stack, which the converter does
//!   not have (`hider_may_end`). What a browser makes again from that list after text is opened
//!   here too (`reconstruct`);
//! - a `form` that hides is not ended once an end tag has popped through other entries since it
//!   opened (`Converter::implicit`): a browser keeps open what is above a form at `</form>`, and
//!   the converter cannot tell the elements a browser has open from the ones it has closed of its
//!   own accord (`<li>` closes `<li>`) or never had (an ignored `<head>`), so an end tag that
//!   pops through one may pop what a browser keeps. A `p`, an `li`, an `option` and the rest of
//!   `IMPLIED_END_TAG` do not count: a browser's `</form>` closes those itself;
//! - an element that hides and whose end tag a special element blocks (an inline element, an
//!   unknown one, an integration point) is not ended once an end tag has popped a special element
//!   above its target since it opened (`Converter::special_pops`): a browser may have popped that
//!   target itself (an `input` closes the `select` around it, and the `div` in it), and kept what
//!   the converter popped above it. The same count answers the markers that a `</template>` leaves
//!   in a browser's list of formatting elements when an `applet` or a cell is open in it;
//! - `</body>` and `</html>` end nothing that hides: a browser pops nothing at either.
//!
//! Where a browser would end a hidden element and this does not (a hidden `li` whose end tag was
//! left out, at the `</ul>` around it) it hides more than a browser does, and never less. That is
//! the rule that every one of these answers: the converter keeps no tree, so wherever it cannot
//! tell what a browser has open, it takes it to be open. §8 lists what that costs.
//!
//! The caller owns the byte budget: output stops as soon as it passes `budget`, and the text it
//! returns never exceeds it (see [`to_markdown`]).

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
    /// A dropped or hidden element: everything inside it is skipped. One inside a hidden element
    /// is pushed too, so that no end tag from outside ends it.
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
    /// The stack index of the nearest open entry below this one with the same `key`.
    below_same: Option<usize>,
    /// The stack index of the innermost hiding entry (`Role::Hide` or `Role::Head`) at or below
    /// this one: an end tag may not pop below it (§8, R1 fix, 2026-10-02).
    hider: Option<usize>,
    /// The exact name, lowercased, of a hiding entry; empty for any other. `key` is a hash, and a
    /// hash that two names share must not let one end an element hidden under the other.
    name: Box<[u8]>,
    /// The entry is one of `IMPLIED_END_TAG`, by its exact name. Only a plain entry pushed while
    /// something hides is marked: an end tag pops entries above a hiding one only when they are
    /// plain, so nothing else is asked.
    implied: bool,
    /// What the entries at or below this one that were pushed while something hid add up to. A
    /// difference between two entries counts what lies between them, which is what `close` asks
    /// of an end tag while something hides.
    tally: Tally,
    /// What a hiding entry needs to know of the page that it opened on, to be ended by its own
    /// end tag (`Converter::hider_may_end`); nothing for any other entry.
    opened: Opened,
}

/// The state of the page when a hiding entry was pushed.
#[derive(Clone, Copy, Default)]
struct Opened {
    /// How many entries of its own name had been popped without their own end tag.
    popped_of_name: u64,
    /// How many entries had been popped above the entry an end tag named (`Converter::implicit`).
    implicit: u64,
    /// How many special elements had been popped that way (`Converter::special_pops`).
    special_pops: u64,
    /// No formatting element was open, and none was waiting to be made again.
    no_formatting: bool,
    /// How many end tags for a form had come.
    form_ends: u64,
}

/// A count of the entries of a stack that a browser's rules for an end tag look at.
#[derive(Clone, Copy, Default)]
struct Tally {
    /// `SPECIAL` elements.
    specials: u32,
    /// `SPECIAL` elements that are no part of a table.
    others: u32,
    /// `SCOPE_BOUNDARY` elements.
    boundaries: u32,
    /// `table` elements.
    tables: u32,
    /// `svg` and `math` elements.
    foreign: u32,
    /// `option` and `optgroup` elements.
    options: u32,
}

impl Tally {
    /// What is in `self` and not in `below`, an earlier tally of the same stack.
    fn since(self, below: Tally) -> Tally {
        Tally {
            specials: self.specials - below.specials,
            others: self.others - below.others,
            boundaries: self.boundaries - below.boundaries,
            tables: self.tables - below.tables,
            foreign: self.foreign - below.foreign,
            options: self.options - below.options,
        }
    }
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
    /// Dropped with everything inside; its content is markup.
    Hide,
    /// `script`: raw text that follows the tokenizer's escape states; dropped.
    Script,
    /// `style`, `iframe`, `noembed`, `noframes`, `noscript`: raw text, dropped.
    RawHide,
    /// `title`: RCDATA; the first one that is shown becomes the first line.
    Title,
    /// `textarea`: RCDATA, shown as text unless something hides it.
    Textarea,
    /// `xmp`: raw text, shown as a block unless something hides it.
    Xmp,
    /// `plaintext`: the rest of the page as raw text, shown as a block unless something hides it.
    Plaintext,
    /// Never pushed, nothing to print. A browser pops these as it inserts them, `frame` outside
    /// a frameset, `image` (which it reads as an `img`), `basefont`, `bgsound` and `keygen` among
    /// them (§8, R1 fix, 2026-10-02: left on the stack, one gives an end tag something to pop
    /// through that a browser does not have).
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
    /// The stack index of the innermost open entry of each name key; `Open::below_same` chains to
    /// the ones below it. An end tag finds its element here, and is ignored without looking at the
    /// stack when there is none, which is what keeps the converter linear: no tag costs more than
    /// the entries it pops.
    latest: BTreeMap<u64, usize>,
    lists: Vec<ListState>,
    tables: Vec<TableState>,
    quote_depth: usize,
    /// How many formatting elements are open.
    formatting_open: u32,
    /// How many entries have been popped above the entry an end tag named, over the whole page,
    /// except those of `IMPLIED_END_TAG`. A browser may never have had, or have closed already,
    /// the element that the end tag named, and have kept what the converter popped above it, so
    /// a form ends only if none was popped since it opened (`Converter::hider_may_end`).
    implicit: u64,
    /// How many special elements have been popped above the entry an end tag named, over the
    /// whole page, `IMPLIED_END_TAG` ones included. A browser that popped that entry itself keeps
    /// what is above it, and a special element above blocks the end tag of an element that hides,
    /// so one that hides is ended only if none was popped since it opened
    /// (`Converter::hider_may_end`). It also covers a formatting element that a marker in a
    /// browser's list of them keeps from its own end tag: `</template>` clears the list back to
    /// the last marker only, so an `applet`, a `marquee` or a cell still open in it leaves its
    /// own marker behind, and all of them are special elements.
    special_pops: u64,
    /// How many end tags for a form have come, over the whole page.
    form_ends: u64,
    /// How many elements of each name key have been popped without their own end tag, formatting
    /// or not: whatever popped one that a browser did not pop may have left the wrong one for the
    /// next end tag of its name.
    popped_by_key: BTreeMap<u64, u64>,
    /// The name keys of those that have not been made again since by text or by an inline start
    /// tag, oldest first, which is what a browser does with the ones it kept before anything else
    /// (`Converter::reconstruct`).
    ghosts: Vec<u64>,
    /// More than `MAX_GHOSTS` were popped before they were made again, and the rest forgotten.
    ghosts_lost: bool,
    /// Open `Hide` and `Head` entries, those inside a hidden element included. Text and tags are
    /// skipped while it is non-zero.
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
            latest: BTreeMap::new(),
            formatting_open: 0,
            implicit: 0,
            special_pops: 0,
            form_ends: 0,
            popped_by_key: BTreeMap::new(),
            ghosts: Vec::new(),
            ghosts_lost: false,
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
        if !self.ghosts.is_empty() && raw.bytes().any(|b| !is_ws(b)) {
            self.reconstruct();
        }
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

    /// The text of an element that holds only text and is shown: a `textarea`'s, which is RCDATA,
    /// so its references are decoded, or an `xmp`'s or a `plaintext`'s, which is raw, so they are
    /// not and every character is as written.
    fn raw_text(&mut self, raw: &str, decode: bool) {
        if decode {
            self.text(raw);
        } else if self.hide == 0 {
            for c in raw.chars() {
                if self.done {
                    break;
                }
                if self.pre > 0 {
                    self.pre_char(c);
                } else {
                    self.text_char(c);
                }
            }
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
fn for_each_char(raw: &str, f: impl FnMut(char) -> bool) {
    for_each_char_with(raw, entity, f);
}

/// [`for_each_char`] with the references read by `entity` (see [`entity`] and [`style_entity`]).
fn for_each_char_with(
    raw: &str,
    entity: fn(&str) -> Option<(char, usize)>,
    mut f: impl FnMut(char) -> bool,
) {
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

/// The length of the longest name `ascii_named` knows (`DiacriticalGrave`).
const LONGEST_ASCII_ENTITY_NAME: usize = 16;

/// A character reference at the start of `s` (which begins with `&`): the character, and how many
/// bytes the reference used. Numeric references are decoded fully, with or without the `;`, and an
/// invalid code point (zero, a surrogate, past U+10FFFF, or too large to read) is U+FFFD. A named
/// one needs its `;` and a name in `named`; anything else is `None` and stays as written.
fn entity(s: &str) -> Option<(char, usize)> {
    if s.as_bytes().get(1) == Some(&b'#') {
        return numeric_entity(s);
    }
    named_entity(s, LONGEST_ENTITY_NAME, named)
}

/// A character reference as a browser reads it inside a `style` attribute, for [`style_hides`]:
/// numeric ones as [`entity`] reads them, and every named one that stands for one ASCII character
/// (`ascii_named`), which is all a CSS declaration can be spelled with. Text keeps its table of
/// about forty (§8); an attribute that hides must not be misread, so this one is complete for what
/// it is read for.
fn style_entity(s: &str) -> Option<(char, usize)> {
    if s.as_bytes().get(1) == Some(&b'#') {
        return numeric_entity(s);
    }
    named_entity(s, LONGEST_ASCII_ENTITY_NAME, ascii_named)
}

/// The numeric reference at the start of `s` (`&#58;`, `&#x3A`); `None` when no digit follows.
fn numeric_entity(s: &str) -> Option<(char, usize)> {
    let bytes = s.as_bytes();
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
    Some((c, i))
}

/// The named reference at the start of `s`: a name of at most `longest` letters and digits, its
/// `;`, and a character for it in `lookup`.
fn named_entity(
    s: &str,
    longest: usize,
    lookup: fn(&str) -> Option<char>,
) -> Option<(char, usize)> {
    let bytes = s.as_bytes();
    let mut end = 1;
    while end < bytes.len() && end <= longest && bytes[end].is_ascii_alphanumeric() {
        end += 1;
    }
    if end > 1 && bytes.get(end) == Some(&b';') {
        return lookup(&s[1..end]).map(|c| (c, end + 1));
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

/// The named references that stand for one ASCII character: 45 of the 2,231 in the HTML standard's
/// table (`entities.json`, which Python's `html.entities.html5` carries), the ones a CSS
/// declaration can be spelled with (`&colon;`, `&semi;`, `&excl;`, `&sol;`, `&ast;`, `&bsol;`,
/// `&Tab;`, `&NewLine;`). No named reference stands for an ASCII letter or digit, and the one that
/// stands for two (`&fjlig;`, "fj") is in no word a style needs. Names are case sensitive.
fn ascii_named(name: &str) -> Option<char> {
    Some(match name {
        "Tab" => '\t',
        "NewLine" => '\n',
        "excl" => '!',
        "quot" | "QUOT" => '"',
        "num" => '#',
        "dollar" => '$',
        "percnt" => '%',
        "amp" | "AMP" => '&',
        "apos" => '\'',
        "lpar" => '(',
        "rpar" => ')',
        "ast" | "midast" => '*',
        "plus" => '+',
        "comma" => ',',
        "period" => '.',
        "sol" => '/',
        "colon" => ':',
        "semi" => ';',
        "lt" | "LT" => '<',
        "equals" => '=',
        "gt" | "GT" => '>',
        "quest" => '?',
        "commat" => '@',
        "lsqb" | "lbrack" => '[',
        "bsol" => '\\',
        "rsqb" | "rbrack" => ']',
        "Hat" => '^',
        "lowbar" | "UnderBar" => '_',
        "grave" | "DiacriticalGrave" => '`',
        "lcub" | "lbrace" => '{',
        "verbar" | "vert" | "VerticalLine" => '|',
        "rcub" | "rbrace" => '}',
        _ => return None,
    })
}

/// A `style` attribute value with its character references decoded as a browser decodes them (see
/// [`style_entity`]).
fn decode_style(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for_each_char_with(raw, style_entity, |c| {
        out.push(c);
        true
    });
    out
}

// Tags: scanning, naming, and the small decisions made from attributes.

/// FNV-1a over the lowercased name: the identity an end tag is matched by. Two names that collide
/// are treated as one element, which can only end an element early, never loop. It can end an
/// element that hides early too, and FNV-1a is no defence against a page that picks its names to
/// collide, so a hiding entry also keeps its exact name (`Open::name`), and `close` compares it.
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
const KEY_HTML: u64 = name_key(b"html");
const KEY_SVG: u64 = name_key(b"svg");
const KEY_MATH: u64 = name_key(b"math");
const KEY_TABLE: u64 = name_key(b"table");
const KEY_OPTION: u64 = name_key(b"option");
const KEY_OPTGROUP: u64 = name_key(b"optgroup");

/// The elements of the HTML standard's "special" category that the converter can have open (WHATWG
/// HTML §13.2.4.2; the void ones and the ones read as text are never pushed). A browser ignores an
/// end tag that it handles as "any other end tag" when one of them is open inside the element it
/// names, so while something hides, `close` ignores it too. A name that collides with one is only
/// taken for special, which hides more.
const SPECIAL: &[u64] = &[
    name_key(b"address"),
    name_key(b"applet"),
    name_key(b"article"),
    name_key(b"aside"),
    name_key(b"blockquote"),
    name_key(b"body"),
    name_key(b"button"),
    name_key(b"caption"),
    name_key(b"center"),
    name_key(b"colgroup"),
    name_key(b"dd"),
    name_key(b"details"),
    name_key(b"dialog"),
    name_key(b"dir"),
    name_key(b"div"),
    name_key(b"dl"),
    name_key(b"dt"),
    name_key(b"fieldset"),
    name_key(b"figcaption"),
    name_key(b"figure"),
    name_key(b"footer"),
    name_key(b"form"),
    name_key(b"frameset"),
    name_key(b"h1"),
    name_key(b"h2"),
    name_key(b"h3"),
    name_key(b"h4"),
    name_key(b"h5"),
    name_key(b"h6"),
    name_key(b"head"),
    name_key(b"header"),
    name_key(b"hgroup"),
    name_key(b"html"),
    name_key(b"li"),
    name_key(b"listing"),
    name_key(b"main"),
    name_key(b"marquee"),
    name_key(b"menu"),
    name_key(b"nav"),
    name_key(b"object"),
    name_key(b"ol"),
    name_key(b"p"),
    name_key(b"pre"),
    name_key(b"search"),
    name_key(b"section"),
    name_key(b"select"),
    name_key(b"summary"),
    name_key(b"table"),
    name_key(b"tbody"),
    name_key(b"td"),
    name_key(b"template"),
    name_key(b"tfoot"),
    name_key(b"th"),
    name_key(b"thead"),
    name_key(b"tr"),
    name_key(b"ul"),
    // The ones of the foreign namespaces that the standard lists with them.
    name_key(b"foreignObject"),
    name_key(b"desc"),
    name_key(b"mi"),
    name_key(b"mo"),
    name_key(b"mn"),
    name_key(b"ms"),
    name_key(b"mtext"),
    name_key(b"annotation-xml"),
];

/// The parts of a table, and the table. Only a `table` makes a `td` or a `tr` mean anything to a
/// browser, which ignores the start tag of every other one.
const TABLE_PART: &[u64] = &[
    name_key(b"caption"),
    name_key(b"colgroup"),
    name_key(b"table"),
    name_key(b"tbody"),
    name_key(b"td"),
    name_key(b"tfoot"),
    name_key(b"th"),
    name_key(b"thead"),
    name_key(b"tr"),
];

/// The elements that end a browser's search for an element "in scope" (§13.2.4.2, "has an element
/// in scope"), less `object` and `template`, which hide and so are boundaries to `close` already,
/// and the elements of the foreign namespaces that the standard lists with them.
const SCOPE_BOUNDARY: &[u64] = &[
    name_key(b"applet"),
    name_key(b"caption"),
    name_key(b"marquee"),
    name_key(b"table"),
    name_key(b"td"),
    name_key(b"th"),
    name_key(b"foreignObject"),
    name_key(b"desc"),
    name_key(b"mi"),
    name_key(b"mo"),
    name_key(b"mn"),
    name_key(b"ms"),
    name_key(b"mtext"),
    name_key(b"annotation-xml"),
];

/// The most formatting elements the converter remembers as popped without their own end tag and
/// waiting to be made again (`Converter::ghosts`). A bound on work and not a model: without it a
/// dozen bytes could make and pop hundreds of entries, which a browser's list avoids by holding
/// at most three entries of the same name and attributes (the "Noah's Ark" clause of WHATWG HTML
/// §13.2.4.3). A page that has more than 16 of them open at once at an end tag that pops them
/// all is not one this has to read well: past it the converter forgets which, and treats every
/// form that opens afterwards as unsafe to end.
const MAX_GHOSTS: usize = 16;

/// The formatting elements of the HTML standard, which a browser keeps in a list of its own,
/// apart from its stack, and makes again when text follows an end tag that popped them.
const FORMATTING: &[u64] = &[
    name_key(b"a"),
    name_key(b"b"),
    name_key(b"big"),
    name_key(b"code"),
    name_key(b"em"),
    name_key(b"font"),
    name_key(b"i"),
    name_key(b"nobr"),
    name_key(b"s"),
    name_key(b"small"),
    name_key(b"strike"),
    name_key(b"strong"),
    name_key(b"tt"),
    name_key(b"u"),
];

/// The elements that "generate implied end tags" pops from the top of a browser's stack (WHATWG
/// HTML §13.2.6.3), and that its `</form>` pops before it takes the form off the stack: an `li`
/// or an `option` that is open directly inside a form is closed by the form's end tag, and so are
/// the ones on top of it. Losing one of them from this converter's stack therefore cannot keep a
/// form open that a browser ends (`Converter::implicit`). Matched by exact name, never by hash:
/// a name that merely collides with one is no such element, and treating it as one would hide
/// less.
const IMPLIED_END_TAG: &[&[u8]] = &[
    b"dd",
    b"dt",
    b"li",
    b"optgroup",
    b"option",
    b"p",
    b"rb",
    b"rp",
    b"rt",
    b"rtc",
];

/// Whether an element of this name is one of `IMPLIED_END_TAG`, in any case.
fn is_implied_end_tag(name: &[u8]) -> bool {
    IMPLIED_END_TAG
        .iter()
        .any(|implied| name.eq_ignore_ascii_case(implied))
}

/// How a browser decides whether an end tag ends the element it names, as far as this converter
/// models it (§8, R1 fix, 2026-10-02). `Converter::close` applies it while an element hides, and
/// only then, so what a page shows stays as forgiving as it was.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EndClass {
    /// `template`: ended by its own end tag whatever is open inside it.
    Any,
    /// "Has an element in scope" (`div`, `ul`, `section`, `object` …): ended unless a
    /// `SCOPE_BOUNDARY` element is open inside it. Only elements that always exist and never
    /// close one another: a `button` closes a `button`, so it is `Strict`.
    Scoped,
    /// A table and its parts (`table`, `tr`, `td`, `th`, `tbody` …): ended unless a nested
    /// `table`, or a special element that is no part of a table, is open inside it; the omitted
    /// end tags of a row (`</td>` before `</tr>`) do not hold it up. A browser ignores the start
    /// tag of a part outside a table, and a second `<table>` closes the first, so the entry may
    /// not be there, and an end tag for it pops nothing: the converter pops what is above a part
    /// only when something between the hidden element and the part is a table.
    Table,
    /// `select`: "has a select in select scope", where every element but `option` and
    /// `optgroup` is a boundary: ended only when nothing else is open inside it.
    Select,
    /// `form`: removed from the stack and not popped to, so ended only when nothing is open inside
    /// it (what is open stays inside it, and hidden). And the integration points of `svg` and
    /// `math` (`desc`, `foreignObject`, `mi` …): an HTML element open inside one is read by the
    /// rules for HTML, where the integration point is a special element that no end tag of its
    /// name can close.
    TopOnly,
    /// "Any other end tag": every inline element, every formatting element (whose adoption agency
    /// keeps the text it ends inside a copy of it), `p`, `li`, `button`, the headings and every
    /// name this does not know. Ended unless a `SPECIAL` element is open inside it. Elements that
    /// a browser closes of its own accord (`p`, `li`, `button`, `option`) may be open here and
    /// not there, which is why they are no more lenient than an inline element.
    Strict,
}

/// The `EndClass` of an end tag by its name, in any case. A name longer than the longest known is
/// `Strict` without a lookup.
fn end_class(name: &[u8]) -> EndClass {
    const LONGEST: usize = 10;
    const INTEGRATION_POINTS: &[&[u8]] = &[
        b"foreignObject",
        b"desc",
        b"mi",
        b"mo",
        b"mn",
        b"ms",
        b"mtext",
        b"annotation-xml",
    ];
    if INTEGRATION_POINTS
        .iter()
        .any(|point| name.eq_ignore_ascii_case(point))
    {
        return EndClass::TopOnly;
    }
    if name.len() > LONGEST {
        return EndClass::Strict;
    }
    let mut buf = [0u8; LONGEST];
    let lower = &mut buf[..name.len()];
    for (dst, src) in lower.iter_mut().zip(name) {
        *dst = src.to_ascii_lowercase();
    }
    match &*lower {
        b"template" => EndClass::Any,
        b"address" | b"applet" | b"article" | b"aside" | b"blockquote" | b"center" | b"details"
        | b"dialog" | b"dir" | b"div" | b"dl" | b"fieldset" | b"figcaption" | b"figure"
        | b"footer" | b"header" | b"hgroup" | b"listing" | b"main" | b"marquee" | b"menu"
        | b"nav" | b"object" | b"ol" | b"pre" | b"search" | b"section" | b"summary" | b"ul" => {
            EndClass::Scoped
        }
        b"select" => EndClass::Select,
        b"caption" | b"colgroup" | b"table" | b"tbody" | b"td" | b"tfoot" | b"th" | b"thead"
        | b"tr" => EndClass::Table,
        b"form" => EndClass::TopOnly,
        _ => EndClass::Strict,
    }
}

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
        } else if name.eq_ignore_ascii_case(b"style") && style_hides(value) {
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
/// whitespace, `/` or `>`, as (the index of its `<`, the index just past its `>`, or the end of
/// the input when it ends inside the tag). `None` when the input has none, which makes the rest of
/// the page the element's text.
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
            // A tag the input ends inside is dropped, and takes the rest of the page with it.
            let end = scan_tag(html, after_name).map_or(b.len(), |scan| scan.end);
            return Some((lt, end));
        }
        p = lt + 1;
    }
    None
}

/// The letters read since the last `<` or `</` in a script, as far as the tokenizer's "temporary
/// buffer" matters: whether they spell `script`, in any case. Constant size.
struct Word {
    len: usize,
    prefix: bool,
}

impl Word {
    const SCRIPT: &'static [u8] = b"script";

    fn clear(&mut self) {
        self.len = 0;
        self.prefix = true;
    }

    fn push(&mut self, letter: u8) {
        self.prefix =
            self.prefix && Self::SCRIPT.get(self.len) == Some(&letter.to_ascii_lowercase());
        self.len = self.len.saturating_add(1);
    }

    fn is_script(&self) -> bool {
        self.prefix && self.len == Self::SCRIPT.len()
    }
}

/// The states of the HTML tokenizer's script data (WHATWG HTML §13.2.5.4 to §13.2.5.31), under the
/// names of the standard minus "state".
#[derive(Clone, Copy)]
enum ScriptState {
    Data,
    LessThan,
    EndTagOpen,
    EndTagName,
    EscapeStart,
    EscapeStartDash,
    Escaped,
    EscapedDash,
    EscapedDashDash,
    EscapedLessThan,
    EscapedEndTagOpen,
    EscapedEndTagName,
    DoubleEscapeStart,
    DoubleEscaped,
    DoubleEscapedDash,
    DoubleEscapedDashDash,
    DoubleEscapedLessThan,
    DoubleEscapeEnd,
}

/// The end tag that closes a `script` whose text starts at `from`, as (the index of its `<`, the
/// index just past its `>`); `None` when the input has none, which makes the rest of the page the
/// script's text. A search for `</script` is wrong here: after `<!--` the text is "escaped", and
/// after `<!--<script` it is "double escaped", where the first `</script` only ends the double
/// escape and the element ends at the next one, so a page can hide text from a human inside a
/// script that a plain search would end early (§8, R1 fix, 2026-10-02). This is the standard's
/// state machine for those states, byte by byte. Every transition either consumes a byte or goes to
/// a state that does, so it is linear.
fn find_script_end(html: &str, from: usize) -> Option<(usize, usize)> {
    let b = html.as_bytes();
    let mut state = ScriptState::Data;
    let mut word = Word {
        len: 0,
        prefix: true,
    };
    // The `<` of the end tag being read.
    let mut lt = from;
    let mut i = from;
    while i < b.len() {
        let c = b[i];
        let ends_name = is_ws(c) || c == b'/' || c == b'>';
        match state {
            ScriptState::Data => {
                if c == b'<' {
                    lt = i;
                    state = ScriptState::LessThan;
                }
                i += 1;
            }
            ScriptState::LessThan => match c {
                b'/' => {
                    word.clear();
                    state = ScriptState::EndTagOpen;
                    i += 1;
                }
                b'!' => {
                    state = ScriptState::EscapeStart;
                    i += 1;
                }
                _ => state = ScriptState::Data,
            },
            ScriptState::EndTagOpen => {
                state = if c.is_ascii_alphabetic() {
                    ScriptState::EndTagName
                } else {
                    ScriptState::Data
                };
            }
            ScriptState::EndTagName => {
                if ends_name && word.is_script() {
                    return Some(script_end_tag(html, lt, i));
                }
                if c.is_ascii_alphabetic() {
                    word.push(c);
                    i += 1;
                } else {
                    state = ScriptState::Data;
                }
            }
            ScriptState::EscapeStart => {
                if c == b'-' {
                    state = ScriptState::EscapeStartDash;
                    i += 1;
                } else {
                    state = ScriptState::Data;
                }
            }
            ScriptState::EscapeStartDash => {
                if c == b'-' {
                    state = ScriptState::EscapedDashDash;
                    i += 1;
                } else {
                    state = ScriptState::Data;
                }
            }
            ScriptState::Escaped => {
                match c {
                    b'-' => state = ScriptState::EscapedDash,
                    b'<' => {
                        lt = i;
                        state = ScriptState::EscapedLessThan;
                    }
                    _ => {}
                }
                i += 1;
            }
            ScriptState::EscapedDash => {
                state = match c {
                    b'-' => ScriptState::EscapedDashDash,
                    b'<' => {
                        lt = i;
                        ScriptState::EscapedLessThan
                    }
                    _ => ScriptState::Escaped,
                };
                i += 1;
            }
            ScriptState::EscapedDashDash => {
                state = match c {
                    b'-' => ScriptState::EscapedDashDash,
                    b'<' => {
                        lt = i;
                        ScriptState::EscapedLessThan
                    }
                    b'>' => ScriptState::Data,
                    _ => ScriptState::Escaped,
                };
                i += 1;
            }
            ScriptState::EscapedLessThan => {
                if c == b'/' {
                    word.clear();
                    state = ScriptState::EscapedEndTagOpen;
                    i += 1;
                } else if c.is_ascii_alphabetic() {
                    word.clear();
                    state = ScriptState::DoubleEscapeStart;
                } else {
                    state = ScriptState::Escaped;
                }
            }
            ScriptState::EscapedEndTagOpen => {
                state = if c.is_ascii_alphabetic() {
                    ScriptState::EscapedEndTagName
                } else {
                    ScriptState::Escaped
                };
            }
            ScriptState::EscapedEndTagName => {
                if ends_name && word.is_script() {
                    return Some(script_end_tag(html, lt, i));
                }
                if c.is_ascii_alphabetic() {
                    word.push(c);
                    i += 1;
                } else {
                    state = ScriptState::Escaped;
                }
            }
            ScriptState::DoubleEscapeStart => {
                if ends_name {
                    state = if word.is_script() {
                        ScriptState::DoubleEscaped
                    } else {
                        ScriptState::Escaped
                    };
                    i += 1;
                } else if c.is_ascii_alphabetic() {
                    word.push(c);
                    i += 1;
                } else {
                    state = ScriptState::Escaped;
                }
            }
            ScriptState::DoubleEscaped => {
                match c {
                    b'-' => state = ScriptState::DoubleEscapedDash,
                    b'<' => state = ScriptState::DoubleEscapedLessThan,
                    _ => {}
                }
                i += 1;
            }
            ScriptState::DoubleEscapedDash => {
                state = match c {
                    b'-' => ScriptState::DoubleEscapedDashDash,
                    b'<' => ScriptState::DoubleEscapedLessThan,
                    _ => ScriptState::DoubleEscaped,
                };
                i += 1;
            }
            ScriptState::DoubleEscapedDashDash => {
                state = match c {
                    b'-' => ScriptState::DoubleEscapedDashDash,
                    b'<' => ScriptState::DoubleEscapedLessThan,
                    b'>' => ScriptState::Data,
                    _ => ScriptState::DoubleEscaped,
                };
                i += 1;
            }
            ScriptState::DoubleEscapedLessThan => {
                if c == b'/' {
                    word.clear();
                    state = ScriptState::DoubleEscapeEnd;
                    i += 1;
                } else {
                    state = ScriptState::DoubleEscaped;
                }
            }
            ScriptState::DoubleEscapeEnd => {
                if ends_name {
                    state = if word.is_script() {
                        ScriptState::Escaped
                    } else {
                        ScriptState::DoubleEscaped
                    };
                    i += 1;
                } else if c.is_ascii_alphabetic() {
                    word.push(c);
                    i += 1;
                } else {
                    state = ScriptState::DoubleEscaped;
                }
            }
        }
    }
    None
}

/// The end tag `</script …>` whose `<` is at `lt` and whose name ends at `name_end`: (`lt`, the index
/// just past its `>`), or the end of the input when it ends inside the tag (as `find_raw_end`
/// reads one).
fn script_end_tag(html: &str, lt: usize, name_end: usize) -> (usize, usize) {
    let end = scan_tag(html, name_end).map_or(html.len(), |scan| scan.end);
    (lt, end)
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
        b"template" | b"object" | b"svg" | b"math" | b"canvas" | b"select" => Kind::Hide,
        b"script" => Kind::Script,
        b"style" | b"iframe" | b"noembed" | b"noframes" | b"noscript" => Kind::RawHide,
        b"title" => Kind::Title,
        b"textarea" => Kind::Textarea,
        b"xmp" => Kind::Xmp,
        b"plaintext" => Kind::Plaintext,
        b"area" | b"base" | b"basefont" | b"bgsound" | b"col" | b"embed" | b"frame" | b"image"
        | b"input" | b"keygen" | b"link" | b"meta" | b"param" | b"source" | b"track" | b"wbr" => {
            Kind::Void
        }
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
        | Kind::RawHide
        | Kind::Title
        | Kind::Textarea
        | Kind::Xmp
        | Kind::Plaintext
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
/// (`fetch.ts:37-45`) split on `;`, split each declaration at its first `:`, trimmed and
/// lowercased. A browser reads more than that, and a page the converter reads differently hides
/// text from a human and shows it to the model, so this reads a value in a browser's order
/// (§8, R1 fix, 2026-10-02): character references first, as the attribute value (`decode_style`);
/// then CSS's own lexical rules, for comments, strings, `url(` and escapes
/// (`css_any_declaration`); then the spaces around the value and its `!important`
/// (`declaration_hides`). What it cannot tell it reads toward hiding: an escaped `:` or `!` is read
/// as the character itself, which a browser does not.
fn style_hides(style: &str) -> bool {
    css_any_declaration(&decode_style(style), declaration_hides)
}

/// Whether one declaration, its comments gone and its escapes resolved, hides: `property : value`
/// with an optional `! important`.
fn declaration_hides(declaration: &str) -> bool {
    let Some((property, value)) = declaration.split_once(':') else {
        return false;
    };
    let (value, important) = match value.rsplit_once('!') {
        Some((value, important)) => (value, Some(important)),
        None => (value, None),
    };
    if important.is_some_and(|word| !css_word(word, "important")) {
        return false;
    }
    (css_word(property, "display") && css_word(value, "none"))
        || (css_word(property, "visibility")
            && (css_word(value, "hidden") || css_word(value, "collapse")))
}

/// Whether `text`, less its CSS whitespace, is `word` in any case.
fn css_word(text: &str, word: &str) -> bool {
    text.trim_matches(is_css_space).eq_ignore_ascii_case(word)
}

/// CSS whitespace (CSS Syntax §3.2). It is not Unicode's: U+00A0 is not in it.
fn is_css_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}')
}

/// The characters of a style being read.
type CssChars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

/// The first letters of the identifier being read, escapes resolved and lowercased: enough to tell
/// `url(` from every other function.
#[derive(Default)]
struct Ident(String);

impl Ident {
    fn push(&mut self, c: char) {
        if self.0.len() < 4 {
            self.0.push(c.to_ascii_lowercase());
        }
    }

    fn clear(&mut self) {
        self.0.clear();
    }

    fn is_url(&self) -> bool {
        self.0 == "url"
    }
}

/// Calls `test` with each declaration of a CSS declaration list until it answers true, and says
/// whether it did. The list is split at each `;` that CSS reads as a separator, so a `;` inside a
/// string, a `url(` or an escape is not one, and `/* … */` is a comment (replaced by a space, as it
/// separates tokens) only where CSS reads one: not inside a string, not inside an unquoted `url(`
/// and not after a `\`. Reading comments without reading those lets a page hide a declaration from
/// the converter with `x:'/*';display:none;y:'*/'`. Escapes are resolved on the way, and the
/// declaration `test` sees is the resolved text. Structure that CSS reads more narrowly than this
/// (a `;` inside parentheses) is read as a separator: a declaration found that a browser would not
/// apply hides more, never less. Linear: each character is looked at once.
fn css_any_declaration(text: &str, mut test: impl FnMut(&str) -> bool) -> bool {
    let mut declaration = String::new();
    let mut ident = Ident::default();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ';' => {
                if test(&declaration) {
                    return true;
                }
                declaration.clear();
                ident.clear();
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                skip_css_comment(&mut chars);
                declaration.push(' ');
                ident.clear();
            }
            '"' | '\'' => {
                declaration.push(c);
                copy_css_string(&mut chars, c, &mut declaration);
                ident.clear();
            }
            '\\' => match css_escape(&mut chars) {
                Some(resolved) => {
                    declaration.push(resolved);
                    ident.push(resolved);
                }
                None => {
                    declaration.push('\\');
                    ident.clear();
                }
            },
            '(' => {
                declaration.push('(');
                if ident.is_url() {
                    copy_css_url(&mut chars, &mut declaration);
                }
                ident.clear();
            }
            _ => {
                declaration.push(c);
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii() {
                    ident.push(c);
                } else {
                    ident.clear();
                }
            }
        }
    }
    test(&declaration)
}

/// Skips the rest of a comment whose `/*` has been read: through the `*/`, or to the end.
fn skip_css_comment(chars: &mut CssChars<'_>) {
    let mut star = false;
    for c in chars.by_ref() {
        if star && c == '/' {
            return;
        }
        star = c == '*';
    }
}

/// Copies the rest of a string whose opening `quote` has been copied: through the closing quote.
/// An escape takes the next character whatever it is, and an unescaped newline ends the string
/// without being part of it (CSS Syntax §4.3.5, a "bad string").
fn copy_css_string(chars: &mut CssChars<'_>, quote: char, out: &mut String) {
    while let Some(&c) = chars.peek() {
        if matches!(c, '\n' | '\r' | '\u{c}') {
            return;
        }
        chars.next();
        out.push(c);
        if c == quote {
            return;
        }
        if c == '\\'
            && let Some(next) = chars.next()
        {
            out.push(next);
            if next == '\r' && chars.peek() == Some(&'\n') {
                out.extend(chars.next());
            }
        }
    }
}

/// Copies what follows a `url(` that has been copied. Anything but a quote after it is one raw
/// token up to the `)` (an escaped `)` is part of it), and a `/*`, a quote or a `;` inside is no
/// comment, string or separator; a quote starts a function argument, which is read as CSS as usual
/// (CSS Syntax §4.3.4).
fn copy_css_url(chars: &mut CssChars<'_>, out: &mut String) {
    while let Some(&c) = chars.peek() {
        if !is_css_space(c) {
            break;
        }
        chars.next();
        out.push(c);
    }
    if matches!(chars.peek(), Some('"' | '\'')) {
        return;
    }
    while let Some(c) = chars.next() {
        out.push(c);
        if c == ')' {
            return;
        }
        if c == '\\' {
            out.extend(chars.next());
        }
    }
}

/// What the `\` just read stands for, consuming the escape after it (CSS Syntax §4.3.7): up to six
/// hex digits and the one space that may end them, or one other character, or U+FFFD where the
/// input ends. `None` when it is no escape: a `\` before a newline.
fn css_escape(chars: &mut CssChars<'_>) -> Option<char> {
    let Some(&first) = chars.peek() else {
        return Some('\u{FFFD}');
    };
    if matches!(first, '\n' | '\r' | '\u{c}') {
        return None;
    }
    if !first.is_ascii_hexdigit() {
        chars.next();
        return Some(first);
    }
    let mut value = 0u32;
    for _ in 0..6 {
        let Some(digit) = chars.peek().and_then(|c| c.to_digit(16)) else {
            break;
        };
        value = value * 16 + digit;
        chars.next();
    }
    if chars.peek().is_some_and(|&c| is_css_space(c)) {
        let space = chars.next();
        if space == Some('\r') && chars.peek() == Some(&'\n') {
            chars.next();
        }
    }
    Some(
        char::from_u32(value)
            .filter(|&c| c != '\0')
            .unwrap_or('\u{FFFD}'),
    )
}

/// What the converter prints for the URL its closure returned, or `None` for text only: `http(s)`
/// only, no longer than `MAX_LINK_URL_BYTES` as printed, nothing that would end the link early.
/// Parentheses stay when they balance (`Rust_(language)`) and become `%28` and `%29` when they do
/// not, three bytes for one, so the cap is checked on the escaped form (§8, R1 fix, 2026-10-02: on
/// the length read, a 300-byte URL ending in 291 `)` printed as 882).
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
    let printed = if balanced {
        url.to_string()
    } else {
        url.replace('(', "%28").replace(')', "%29")
    };
    (printed.len() <= MAX_LINK_URL_BYTES).then_some(printed)
}

// The element stack. A push is paid for by the pop that undoes it, and an end tag is looked up in
// `latest` first, so no tag costs more than the entries it removes.
impl Converter<'_> {
    fn push(&mut self, key: u64, role: Role) {
        self.push_entry(key, role, Box::default(), false);
    }

    /// `push`, for a hiding entry, with the exact name it is ended by.
    fn push_named(&mut self, key: u64, role: Role, name: Box<[u8]>) {
        self.push_entry(key, role, name, false);
    }

    /// Every push goes through here. `implied` marks an entry of `IMPLIED_END_TAG` pushed while
    /// something hides (`Open::implied`).
    fn push_entry(&mut self, key: u64, role: Role, name: Box<[u8]>, implied: bool) {
        let index = self.stack.len();
        let below_same = self.latest.insert(key, index);
        let hider = match role {
            Role::Hide | Role::Head => Some(index),
            _ => self.hider(),
        };
        // Only what is pushed while something hides is ever counted: `close` looks at no other.
        let mut tally = self.stack.last().map_or(Tally::default(), |top| top.tally);
        if self.hide > 0 {
            let special = SPECIAL.contains(&key);
            tally.specials += u32::from(special);
            tally.others += u32::from(special && !TABLE_PART.contains(&key));
            tally.boundaries += u32::from(SCOPE_BOUNDARY.contains(&key));
            tally.tables += u32::from(key == KEY_TABLE);
            tally.foreign += u32::from(key == KEY_SVG || key == KEY_MATH);
            tally.options += u32::from(key == KEY_OPTION || key == KEY_OPTGROUP);
        }
        let opened = if matches!(role, Role::Hide | Role::Head) {
            Opened {
                popped_of_name: self.popped_by_key.get(&key).copied().unwrap_or(0),
                implicit: self.implicit,
                special_pops: self.special_pops,
                no_formatting: self.formatting_open == 0
                    && self.ghosts.is_empty()
                    && !self.ghosts_lost,
                form_ends: self.form_ends,
            }
        } else {
            Opened::default()
        };
        if FORMATTING.contains(&key) {
            self.formatting_open += 1;
        }
        self.stack.push(Open {
            key,
            role,
            below_same,
            hider,
            name,
            implied,
            tally,
            opened,
        });
    }

    /// Whether an element with this name key is open.
    fn is_open(&self, key: u64) -> bool {
        self.latest.contains_key(&key)
    }

    /// The stack index of the innermost hiding entry, if one is open.
    fn hider(&self) -> Option<usize> {
        self.stack.last().and_then(|top| top.hider)
    }

    /// Whether an `svg` or a `math` is open: a `<![CDATA[` section is a section there, and a
    /// bogus comment anywhere else.
    fn in_foreign(&self) -> bool {
        self.is_open(KEY_SVG) || self.is_open(KEY_MATH)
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

    /// Pop entries through the innermost open one with `key`; nothing when none is open. It looks at
    /// no hiding entry: its callers are the rules that close what is open, which run only while
    /// nothing hides.
    fn pop_to(&mut self, key: u64) {
        if let Some(&target) = self.latest.get(&key) {
            self.pop_through(target);
        }
    }

    /// Pop the entry at `target` and everything above it. What is above it is popped without an
    /// end tag of its own, and a browser keeps a formatting element that is popped that way. What
    /// is popped is counted (`implicit`, `special_pops`, `popped_by_key`), and the elements that
    /// hide are ended by their own end tags only as far as these counts allow
    /// (`Converter::hider_may_end`).
    fn pop_through(&mut self, target: usize) {
        let kept = self.ghosts.len();
        while self.stack.len() > target + 1 {
            if let Some(top) = self.stack.last() {
                *self.popped_by_key.entry(top.key).or_insert(0) += 1;
                if !top.implied {
                    self.implicit = self.implicit.saturating_add(1);
                }
                if SPECIAL.contains(&top.key) {
                    self.special_pops = self.special_pops.saturating_add(1);
                }
                if FORMATTING.contains(&top.key) {
                    if self.ghosts.len() < MAX_GHOSTS {
                        self.ghosts.push(top.key);
                    } else {
                        self.ghosts_lost = true;
                    }
                }
            }
            self.pop_one();
        }
        // Popped innermost first, and a browser keeps them outermost first.
        self.ghosts[kept..].reverse();
        self.pop_one();
    }

    /// What a browser does before it inserts text or an inline element: it makes again, as open
    /// elements, the formatting elements that were popped without their own end tag and are still
    /// in its list of active formatting elements. They are open from here on, and a later end tag
    /// pops them again (`<p><b>x</p>y</div>`), so the converter opens them too, as plain entries,
    /// where it can. Where it cannot (the stack is full), it stops reading if something hides.
    fn reconstruct(&mut self) {
        for key in std::mem::take(&mut self.ghosts) {
            if self.stack.len() >= MAX_OPEN_ELEMENTS {
                // Nothing is tracked past the cap, and whatever hides from here on hides the rest
                // of the page already (`open`); only what hides now needs to stop here.
                self.halt |= self.hide > 0;
                self.ghosts_lost = true;
                return;
            }
            self.push(key, Role::Plain);
        }
    }

    /// Pop the innermost entry and do what closing it means. Every counter an entry raised when it
    /// was pushed is lowered here, with `saturating_sub` so that no input can underflow one.
    fn pop_one(&mut self) {
        let Some(open) = self.stack.pop() else {
            return;
        };
        if FORMATTING.contains(&open.key) {
            self.formatting_open = self.formatting_open.saturating_sub(1);
        }
        match open.below_same {
            Some(below) => {
                self.latest.insert(open.key, below);
            }
            None => {
                self.latest.remove(&open.key);
            }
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
    /// While an element hides, more end tags are ignored (`may_close`, §8, R1 fix, 2026-10-02),
    /// because a browser ignores them too, or keeps what follows them inside what hides. Everything
    /// above the hiding element is inside it, so what this pops writes nothing. While nothing hides
    /// it is as forgiving as it was.
    fn close(&mut self, key: u64, end: EndClass, name: &[u8]) {
        // `</body>` and `</html>` pop nothing in a browser, in any mode: they change what the
        // parser expects next, and what follows goes on inside whatever is open. So they end
        // nothing that hides, a `body` or an `html` that hides included.
        if self.hide > 0 && (key == KEY_BODY || key == KEY_HTML) {
            return;
        }
        let Some(&target) = self.latest.get(&key) else {
            return;
        };
        let may = self.may_close(target, end, name);
        if name.eq_ignore_ascii_case(b"form") {
            self.form_ends += 1;
        }
        if may {
            self.pop_through(target);
        }
    }

    /// Whether an end tag of this name and class, whose element is the entry at `target`, may pop
    /// to it. Always, while nothing hides. While something does:
    ///
    /// - not when the element lies below the hiding one. A hiding element is a scope boundary, as
    ///   `template` and `object` are for a browser: an end tag for an element around it ends
    ///   nothing, so a page cannot end the element that hides text by closing what holds it
    ///   (`<span><div hidden></span>`, then text, showed the text). The name check of
    ///   `hider_may_end` implies this one, which is why no test can tell it from that; it is
    ///   here because it is the rule, and the name check is only the hash's guard;
    /// - not when something is open above the element that a browser would not pop (`blocked`):
    ///   a `<span hidden><div>` is still open at `</span>`, and what follows is inside both;
    /// - not when the element is the hiding one and the end tag is not of its exact name, or is
    ///   a form's and an end tag has popped through other entries since it opened, or one of
    ///   its own name has been popped (`hider_may_end`).
    fn may_close(&self, target: usize, end: EndClass, name: &[u8]) -> bool {
        let Some(hider) = self.hider() else {
            return true;
        };
        target >= hider
            && !self.blocked(hider, target, end)
            && (target > hider || self.hider_may_end(hider, end, name))
    }

    /// Whether an end tag may end the hiding entry itself. It must be of the entry's exact name
    /// (entries are found by a hash, which a page can collide on purpose). And no element of its
    /// own name may have been popped without its own end tag since it opened: where the converter
    /// popped one that a browser did not (a stale entry, an element the browser ignored), the
    /// end tag would have ended that one in a browser, and the hiding element is still open
    /// (`<font hidden><div><font></div></font>`, then text, is still inside the first `font`).
    ///
    /// An element whose end tag a special element blocks in a browser (`EndClass::Strict`, and the
    /// integration points of `EndClass::TopOnly`) is not ended once an end tag has popped a
    /// special element above its target since it opened (`Converter::special_pops`). The target
    /// may be one a browser never had or popped itself (a `select` that an `input` closed takes
    /// the `div` in it), and what the converter popped above it, an `article`, may be what a
    /// browser keeps open, and keeps this end tag blocked.
    ///
    /// A `form` needs more. A browser takes it off its stack at `</form>` and does not pop to it,
    /// so what is open above it stays open, and the text that follows is inside that, and hidden.
    /// The converter's stack can hold more than a browser's (it keeps an element a browser has
    /// already closed of its own accord: `<li>` closes `<li>`, a block closes `<p>`), or less if
    /// an end tag popped through an entry a browser never had (an `html`, a `head`, a `body`
    /// that it ignored) and took with it what a browser keeps. Nothing says which, so a `form`
    /// that hides is ended only if:
    ///
    /// - no end tag has popped through other entries since it opened (`Converter::implicit`),
    ///   and nothing is open inside it, as `EndClass::TopOnly` says. The entries that do not
    ///   count are those of `IMPLIED_END_TAG`, which a browser's `</form>` pops itself, so that
    ///   losing one from the stack cannot keep a form open that it ends: what a `</ul>` pops
    ///   when the `li` end tags were left out is no reason to keep the form around the list;
    /// - it is the first end tag for a form that has come since it opened, because a browser
    ///   keeps one place for the form it is in and forgets it at the first `</form>`, whether that
    ///   one ends the form or is ignored (while a `marquee` is open inside, say);
    /// - and no formatting element was open when it opened or waiting to be made again (or
    ///   forgotten). A browser keeps a formatting element that an end tag popped through in a list
    ///   of its own, where an element popped without its own end tag is made again when text
    ///   follows, above the form (`<ol><em></ol><form hidden>Z</form>`, then text, is inside the
    ///   `em` that the `Z` made).
    ///
    /// The converter keeps no list of formatting elements, only the counts of what went into it,
    /// which is why the last rule looks for formatting elements open at all. The rules ask for
    /// more than a browser would let through, and so hide more, and never less.
    fn hider_may_end(&self, hider: usize, end: EndClass, name: &[u8]) -> bool {
        let entry = &self.stack[hider];
        if !entry.name.eq_ignore_ascii_case(name) {
            return false;
        }
        // Whatever the element, none of its own name may have been popped without its own end
        // tag since it opened: a browser may have had a different one open, and the end tag
        // would have ended that one.
        if self.popped_by_key.get(&entry.key).copied().unwrap_or(0) != entry.opened.popped_of_name {
            return false;
        }
        // What a special element above blocks, a hiding element's end tag among it: the converter
        // may have popped one that a browser keeps (`<span hidden><select><div><input><article>
        // </div></select></span>`: the `input` closes the `select`, and with it the `div`, so
        // `</div>` names nothing and pops the `article`, which a browser keeps open).
        let blocked_by_specials = match end {
            EndClass::Strict => true,
            EndClass::TopOnly => !name.eq_ignore_ascii_case(b"form"),
            _ => false,
        };
        if blocked_by_specials && self.special_pops != entry.opened.special_pops {
            return false;
        }
        if end == EndClass::TopOnly && name.eq_ignore_ascii_case(b"form") {
            // (`form_ends` has not counted this end tag yet: it is the first when no other has
            // come.)
            self.form_ends == entry.opened.form_ends
                && entry.opened.no_formatting
                && self.implicit == entry.opened.implicit
        } else {
            true
        }
    }

    /// Whether a browser would ignore an end tag of class `end` for the entry at `target`, or
    /// keep what follows it inside what the entry holds: something is open above it that its
    /// class does not pop. Counted over what was pushed while something hid (`Tally`).
    fn blocked(&self, hider: usize, target: usize, end: EndClass) -> bool {
        let (Some(top), Some(entry)) = (self.stack.last(), self.stack.get(target)) else {
            return false;
        };
        let above = top.tally.since(entry.tally);
        // Inside `svg` or `math` the converter does not know which elements a browser has: an
        // HTML start tag there makes it pop the foreign elements around it, so an `applet` that
        // was open as far as the converter can tell may not be, and `</applet>` pops nothing.
        // (An `svg` or a `math` itself is `Strict` already.)
        // (Not for `TopOnly`, which asks for more than `Strict` does.)
        let own = u32::from(entry.key == KEY_SVG || entry.key == KEY_MATH);
        let end = if entry.tally.foreign > own && end != EndClass::TopOnly {
            EndClass::Strict
        } else {
            end
        };
        match end {
            EndClass::Any => false,
            EndClass::Scoped => above.boundaries > 0,
            EndClass::Table => {
                // A part that no table holds may be one a browser ignored: popping what is above
                // it is only safe when nothing stays hidden after it, which is when it is not
                // the hiding element itself, or has no hiding element around it. (The other
                // rules, `popped_by_key` and `others` among them, refuse most of what this
                // does, which is why the tests rarely need it; what a browser ignored is not
                // something to guess about, so it stays.)
                let phantom = entry.tally.tables == 0
                    && target + 1 != self.stack.len()
                    && (target > hider || hider > 0 && self.stack[hider - 1].hider.is_some());
                above.tables > 0 || above.others > 0 || phantom
            }
            EndClass::Select => (self.stack.len() - 1 - target) as u32 > above.options,
            EndClass::TopOnly => target + 1 != self.stack.len(),
            EndClass::Strict => above.specials > 0,
        }
    }

    /// An `li` closes the open `li` of the same list, and whatever is open inside it.
    fn close_open_item(&mut self) {
        let open_li = self.lists.last().and_then(|list| list.open_li);
        if let Some(index) = open_li
            && index < self.stack.len()
        {
            self.pop_through(index);
        }
    }

    /// A start tag. The driver reads the elements whose content is text (`script`, `style`,
    /// `title`, `textarea` and the rest of `Kind`'s raw ones) whole, and never calls this for them.
    fn open(&mut self, kind: Kind, key: u64, name: &[u8], scan: &Scan<'_>) {
        match kind {
            Kind::Void
            | Kind::Script
            | Kind::RawHide
            | Kind::Title
            | Kind::Textarea
            | Kind::Xmp
            | Kind::Plaintext => return,
            Kind::Br => return self.void_br(scan),
            Kind::Hr => return self.void_hr(scan),
            Kind::Img => return self.void_img(scan),
            _ => {}
        }
        // `<svg/>` and `<math/>` close themselves; no other element does.
        if scan.self_closing && (key == KEY_SVG || key == KEY_MATH) {
            return;
        }
        // A start tag of an inline element makes the formatting elements that were popped again
        // before it inserts itself; a block's (a `div`, a `form`) does not.
        if !SPECIAL.contains(&key) {
            self.reconstruct();
            if self.halt {
                return;
            }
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
            // Everything inside a hidden element is skipped, but one that hides itself is still a
            // boundary no end tag from outside crosses (`close`): a `head` that holds a hidden
            // `div` stays hidden at `</head>`. A `head` inside one is not read as a head.
            if scan.hidden || kind == Kind::Hide {
                self.hide += 1;
                self.push_named(key, Role::Hide, name.to_ascii_lowercase().into());
            } else {
                self.push_entry(key, Role::Plain, Box::default(), is_implied_end_tag(name));
            }
            return;
        }
        if hiding {
            // A block closes an open `p` whether it hides or not, and the formatting elements in
            // the `p` go with it: what a browser makes of `<p><u><form hidden>`.
            if self.pre == 0 && closes_p(kind) {
                self.pop_to(KEY_P);
            }
            self.hide += 1;
            let role = if kind == Kind::Head {
                self.head_open += 1;
                Role::Head
            } else {
                Role::Hide
            };
            self.push_named(key, role, name.to_ascii_lowercase().into());
            return;
        }
        if self.pre > 0 {
            self.push(key, Role::Plain);
            return;
        }
        // Rules that close what is open. `hide` is 0 here, so none of them crosses a hidden element.
        if closes_p(kind) {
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
            Kind::Anchor => self.pop_to(KEY_A),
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
            | Kind::RawHide
            | Kind::Title
            | Kind::Textarea
            | Kind::Xmp
            | Kind::Plaintext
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
            // In `svg` and `math` a `<![CDATA[` is a section that ends at `]]>`; anywhere else it
            // is a bogus comment, which ends at the first `>` like any other.
            Some(b'!') if b[i..].starts_with(b"<![CDATA[") && self.in_foreign() => {
                let from = i + b"<![CDATA[".len();
                let (text_end, after) = skip_cdata(b, from);
                // A browser that has left `svg` (a breakout tag pops it, and so does the
                // inside of an integration point) reads a bogus comment up to the first `>`
                // here, and what follows as markup. The two readings agree only when no `>`
                // comes before the `]]>`; where one does, the converter cannot tell which a
                // browser reads, and stops.
                if b[from..text_end].contains(&b'>') {
                    self.halt = true;
                }
                after
            }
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
        let name = &b[name_start..name_end];
        self.close(name_key(name), end_class(name), name);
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
            Kind::Script => return self.skip_script(html, scan.end),
            Kind::RawHide => return self.skip_raw(html, scan.end, name),
            Kind::Title => return self.read_title(html, scan.end, scan.hidden),
            Kind::Textarea | Kind::Xmp | Kind::Plaintext => {
                return self.read_shown(kind, html, scan.end, name, scan.hidden);
            }
            _ => {}
        }
        self.open(kind, key, name, &scan);
        scan.end
    }

    /// Where the text of an element that holds only text ends, and where reading goes on: from
    /// `end`, the end tag found for it, or the rest of the page when there is none. Inside `svg`
    /// and `math` the text is also checked against what a browser reads there
    /// (`foreign_text_is_safe`), and the rest of the page is hidden when it differs.
    fn text_extent(
        &mut self,
        html: &str,
        from: usize,
        end: Option<(usize, usize)>,
    ) -> (usize, usize) {
        let (content_end, after) = end.unwrap_or((html.len(), html.len()));
        if self.in_foreign() && !foreign_text_is_safe(&html[from..content_end]) {
            self.halt = true;
        }
        (content_end, after)
    }

    /// Skip a raw-text element's content: the index past its end tag, or the end of the input when
    /// it has none (the rest of the page is its text). `name` is the element's own, in any case.
    fn skip_raw(&mut self, html: &str, from: usize, name: &[u8]) -> usize {
        self.text_extent(html, from, find_raw_end(html, from, name))
            .1
    }

    /// Skip a script's content: the index past its end tag, by the tokenizer's script states.
    fn skip_script(&mut self, html: &str, from: usize) -> usize {
        self.text_extent(html, from, find_script_end(html, from)).1
    }

    /// Read a `<title>`: its content is text, never markup, up to `</title`. A title that its own
    /// attributes hide is read and dropped, as one inside a hidden element is (`take_title`).
    fn read_title(&mut self, html: &str, from: usize, hidden: bool) -> usize {
        let (content_end, after) = self.text_extent(html, from, find_raw_end(html, from, b"title"));
        if !hidden {
            self.take_title(&html[from..content_end]);
        }
        after
    }

    /// Read a `textarea`, `xmp` or `plaintext`: the content is text, up to the element's own end tag
    /// (`plaintext` has none: the rest of the page). It is shown unless something hides it, but it
    /// is read either way, so that markup inside it cannot end what hides it. `textarea` is RCDATA,
    /// so its references are decoded; `xmp` and `plaintext` are raw text, so theirs are not, and
    /// both are blocks. Returns the index to continue from.
    fn read_shown(
        &mut self,
        kind: Kind,
        html: &str,
        from: usize,
        name: &[u8],
        hidden: bool,
    ) -> usize {
        let end = if kind == Kind::Plaintext {
            None
        } else {
            find_raw_end(html, from, name)
        };
        let (content_end, after) = self.text_extent(html, from, end);
        if !hidden && self.hide == 0 {
            let block = kind != Kind::Textarea;
            if block {
                self.block_break();
            }
            self.raw_text(&html[from..content_end], kind == Kind::Textarea);
            if block {
                self.block_break();
            }
        }
        after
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

/// Where the CDATA section whose text starts at `from` ends: (the end of its text, the index just
/// past its `]]>`), or the end of the input twice: the text of a section is everything up to the
/// `]]>`, `>` and tags included.
fn skip_cdata(b: &[u8], from: usize) -> (usize, usize) {
    let from = from.min(b.len());
    match b[from..].windows(3).position(|window| window == b"]]>") {
        Some(offset) => (from + offset, from + offset + 3),
        None => (b.len(), b.len()),
    }
}

/// Whether `content`, the text of a raw-text element inside `svg` or `math`, reads the same as
/// markup, which is how a browser reads the children of a foreign element (§8, R1 fix,
/// 2026-10-02: in `<svg><title><!--` the comment swallows the rest of the page, where the converter
/// ended the title at `</title>` and went on). Text with no `<` is the same either way. So is a
/// CDATA section that closes inside it, which foreign content has and which is how an exported SVG
/// wraps its `<style>`, when no `>` comes before its `]]>`: where a browser has left the foreign
/// content (an HTML breakout tag such as `sup` pops it, and so does the inside of an integration
/// point) `<![CDATA[` is a bogus comment that ends at the first `>`, and the rest is markup. Any
/// other `<` may begin a comment, or a tag whose quotes run on past the end tag, and is not
/// safe.
fn foreign_text_is_safe(content: &str) -> bool {
    const OPEN: &[u8] = b"<![CDATA[";
    let b = content.as_bytes();
    let mut i = 0;
    while let Some(offset) = b[i..].iter().position(|&c| c == b'<') {
        let lt = i + offset;
        if !b[lt..].starts_with(OPEN) {
            return false;
        }
        let from = lt + OPEN.len();
        match b[from..].windows(3).position(|window| window == b"]]>") {
            Some(end) if !b[from..from + end].contains(&b'>') => i = from + end + 3,
            _ => return false,
        }
    }
    true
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
    fn a_link_is_capped_after_its_parentheses_are_escaped() {
        // An unbalanced `)` or `(` prints as three bytes (`%29`, `%28`), and the cap is on what is
        // printed: it let 887 bytes through when it was on the length before. The prefix is 15
        // bytes, so 95 of them print as exactly 300 and 96 as 303.
        let prefix = "https://x.test/";
        let fits = (MAX_LINK_URL_BYTES - prefix.len()) / 3;
        assert_eq!(prefix.len() + 3 * fits, MAX_LINK_URL_BYTES);
        for (paren, escape) in [(')', "%29"), ('(', "%28")] {
            let at_cap = format!("{prefix}{}", paren.to_string().repeat(fits));
            assert_eq!(
                naive(&format!(r#"<a href="{at_cap}">t</a>"#)),
                format!("[t]({prefix}{})", escape.repeat(fits)),
                "{paren}"
            );
            let past_cap = format!("{prefix}{}", paren.to_string().repeat(fits + 1));
            assert_eq!(
                naive(&format!(r#"<a href="{past_cap}">t</a>"#)),
                "t",
                "{paren}"
            );
        }
        // 275 bytes as read, 795 as printed: the check on the length read let it through.
        let long = format!("{prefix}{}", "(".repeat(260));
        assert!(long.len() <= MAX_LINK_URL_BYTES);
        assert_eq!(naive(&format!(r#"<a href="{long}">t</a>"#)), "t");
        // Balanced parentheses are not escaped, so the length printed is the length read.
        let balanced = format!("{prefix}{}", "()".repeat(142));
        assert!(balanced.len() <= MAX_LINK_URL_BYTES);
        assert_eq!(
            naive(&format!(r#"<a href="{balanced}">t</a>"#)),
            format!("[t]({balanced})")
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

    // ---- R1 fix, 2026-10-02: a `style` is read the way a browser's CSS parser reads it ----

    /// `style` as an attribute value, with the sentinel inside, between two letters.
    fn styled(style: &str) -> String {
        md(&format!("a<span style=\"{style}\">{SENTINEL}</span>b"))
    }

    #[test]
    fn style_values_are_read_through_every_character_reference() {
        let styles = [
            "display&colon;none",
            "display&#58;none",
            "display&#x3A;none",
            "display:&Tab;none",
            "display&NewLine;:none",
            "color:red&semi;display:none",
            "display:none&semi;",
            "visibility&colon;hidden",
            "visibility&colon;&#104;idden",
            "display:none&excl;important",
            "display:none &excl;important",
            "display:none&Tab;&excl;&Tab;important",
            "&#100;&#105;splay:none",
            "display:no&#110;e",
            // References that spell a comment, and one that spells the end of a declaration.
            "&sol;&ast;x&ast;&sol;display:none",
            "display&colon;none &sol;&ast;&semi;&ast;&sol;",
        ];
        for style in styles {
            assert_eq!(styled(style), "ab", "style={style}");
        }
        // A reference is decoded once, and a name needs its `;`.
        let styles = [
            "display&amp;colon;none",
            "display&colon none",
            "display&nbsp;:none",
            "display:&nbsp;none",
            "display:none&nbsp;",
        ];
        for style in styles {
            assert_eq!(styled(style), format!("a{SENTINEL}b"), "style={style}");
        }
    }

    #[test]
    fn style_decoding_knows_every_named_reference_for_an_ascii_character() {
        // The 45 names of the HTML standard's table whose character is one ASCII character,
        // taken from Python's `html.entities.html5` (the standard's `entities.json`).
        let table = [
            ("Tab", '\t'),
            ("NewLine", '\n'),
            ("excl", '!'),
            ("QUOT", '"'),
            ("quot", '"'),
            ("num", '#'),
            ("dollar", '$'),
            ("percnt", '%'),
            ("AMP", '&'),
            ("amp", '&'),
            ("apos", '\''),
            ("lpar", '('),
            ("rpar", ')'),
            ("ast", '*'),
            ("midast", '*'),
            ("plus", '+'),
            ("comma", ','),
            ("period", '.'),
            ("sol", '/'),
            ("colon", ':'),
            ("semi", ';'),
            ("LT", '<'),
            ("lt", '<'),
            ("equals", '='),
            ("GT", '>'),
            ("gt", '>'),
            ("quest", '?'),
            ("commat", '@'),
            ("lbrack", '['),
            ("lsqb", '['),
            ("bsol", '\\'),
            ("rbrack", ']'),
            ("rsqb", ']'),
            ("Hat", '^'),
            ("UnderBar", '_'),
            ("lowbar", '_'),
            ("DiacriticalGrave", '`'),
            ("grave", '`'),
            ("lbrace", '{'),
            ("lcub", '{'),
            ("VerticalLine", '|'),
            ("verbar", '|'),
            ("vert", '|'),
            ("rbrace", '}'),
            ("rcub", '}'),
        ];
        assert_eq!(table.len(), 45);
        for (name, expected) in table {
            assert_eq!(
                decode_style(&format!("a&{name};b")),
                format!("a{expected}b"),
                "&{name};"
            );
        }
        // A reference is read once, and needs its `;` and its case. Numeric ones need neither.
        assert_eq!(decode_style("&amp;colon;"), "&colon;");
        assert_eq!(decode_style("&colon"), "&colon");
        assert_eq!(decode_style("&Colon;&COLON;&Sol;"), "&Colon;&COLON;&Sol;");
        assert_eq!(decode_style("&#58&#x3A;&#X3a"), ":::");
        assert_eq!(
            decode_style("&DiacriticalGravex;&;"),
            "&DiacriticalGravex;&;"
        );
        // Text keeps its table of about forty: the reference stays as written there (§8).
        assert_eq!(md("a&colon;b"), "a&colon;b");
        // And the other forty are not ASCII, so a style has no use for them.
        assert_eq!(decode_style("&copy;"), "&copy;");
    }

    #[test]
    fn style_values_are_read_through_css_comments() {
        let styles = [
            "display:/**/none",
            "display/**/:none",
            "/**/display:none",
            "display:none/**/",
            "display:/* x */none/* y */;",
            "display:/*;*/none",
            "/*;*/display:none",
            "/* : */display:none",
            "color:red/* ; */;display:none",
            "display:none/*",
            "display:none;/*",
            "visibility:/**/hidden",
            "display:none/*/ */",
            "display:/*/*/none",
            "display:none /**/ !important",
            "display:none!/**/important",
            "display:none! /* c */ important",
        ];
        for style in styles {
            assert_eq!(styled(style), "ab", "style={style}");
        }
    }

    #[test]
    fn a_commented_out_declaration_hides_nothing() {
        // A comment is a token break, not nothing: `no/**/ne` is two words, as it is in CSS.
        let styles = [
            "/* display:none */color:red",
            "/* display:none; */",
            "color:red /* display:none */",
            "color:red;/*display:none;*/font-size:1em",
            "display:no/**/ne",
            "dis/**/play:none",
            "display/**/none",
            "visibility:hid/**/den",
        ];
        for style in styles {
            assert_eq!(styled(style), format!("a{SENTINEL}b"), "style={style}");
        }
    }

    #[test]
    fn style_values_are_read_through_spaces_in_important() {
        let styles = [
            "display:none ! important",
            "display:none!  important",
            "display:none\t!\timportant",
            "display:none\n!\nimportant",
            "display:none !IMPORTANT",
            "display:none !ImPoRtAnT ;",
            "visibility:hidden ! important",
            "display:none !\u{c}important",
        ];
        for style in styles {
            assert_eq!(styled(style), "ab", "style={style:?}");
        }
        // What is not `!important` after the value is not a declaration a browser applies.
        let styles = [
            "display:none !important !important",
            "display:none !import ant",
            "display:none ! importantx",
            "display:none !",
            "display:none important",
            "display:none!ie",
        ];
        for style in styles {
            assert_eq!(styled(style), format!("a{SENTINEL}b"), "style={style}");
        }
    }

    #[test]
    fn style_values_are_read_through_css_escapes() {
        let styles = [
            r"display:\6e one",
            r"display:\6E\6f\6e\65",
            r"display:n\6fne",
            r"display:no\6e e",
            r"d\69splay:none",
            r"d\000069splay:none",
            r"\64isplay:none",
            r"display:n\one",
            r"d\isplay:none",
            r"display:\6e one!important",
            r"display:none !imp\6frtant",
            r"vis\69 bility:\68idden",
            r"visibility:h\idden",
        ];
        for style in styles {
            assert_eq!(styled(style), "ab", "style={style}");
        }
        // An escape that does not spell the word is not the word.
        let styles = [
            r"display:\6e on",
            r"display:\6e o",
            r"display:none\;",
            r"display:none\",
        ];
        for style in styles {
            assert_eq!(styled(style), format!("a{SENTINEL}b"), "style={style}");
        }
    }

    #[test]
    fn css_comment_markers_inside_strings_urls_and_escapes_hide_nothing() {
        // A `/*` that a browser does not read as the start of a comment must not swallow the
        // declaration after it. (`&quot;` stands for `"` inside the attribute.)
        let styles = [
            "x:'/*';display:none;y:'*/'",
            "x:&quot;/*&quot;;display:none;y:&quot;*/&quot;",
            "x:url(/*);display:none",
            "x:url( /* );display:none",
            "x:URL(/*);display:none",
            r"x:u\72l(/*);display:none",
            r"x:\/*;display:none",
            r"x:'a\'/*';display:none",
            "x:url('/*');display:none;y:url('*/')",
            "x:'\\\n/*';display:none",
            "x:url(a\\)/*);display:none",
            "x:'a';y:'/*';display:none",
        ];
        for style in styles {
            assert_eq!(styled(style), "ab", "style={style:?}");
        }
        // And what a string or a url holds is not a declaration.
        let styles = [
            "content:'display:none'",
            "content:'; display:none'",
            "x:url(;display:none)",
            "x:url(a;display:none)",
        ];
        for style in styles {
            assert_eq!(styled(style), format!("a{SENTINEL}b"), "style={style}");
        }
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

    // ---- R1 fix, 2026-10-02: an end tag never ends a hidden element from outside it ----

    #[test]
    fn an_end_tag_cannot_pop_through_a_hidden_element() {
        // A browser ignores each of these end tags (a special element between stops an "any other
        // end tag", `</p>` finds no `p` in scope, and `</body>` and `</html>` only change the
        // insertion mode), so what follows stays inside the hidden element.
        let pages = [
            "<span><div hidden></span>",
            "<b><div hidden></b>",
            r#"<a href="/x"><div style="display:none"></a>"#,
            "<p><div hidden></p>",
            "<body><div hidden></body>",
            "<html><div hidden></html>",
            r#"<html><body><div style="display:none"></body></html>"#,
            "<font><section aria-hidden=true></font>",
            "<x-foo><ul hidden></x-foo>",
        ];
        for page in pages {
            assert_eq!(md(&format!("{page}{SENTINEL}")), "", "{page}");
        }
    }

    #[test]
    fn an_end_tag_cannot_pop_through_a_dropped_container() {
        // `template` and `object` are scope boundaries for a browser, and `select` ignores what it
        // does not know: a stray end tag for an element outside ends none of them.
        let ends = [
            "div",
            "section",
            "ul",
            "li",
            "p",
            "span",
            "b",
            "a",
            "h1",
            "pre",
            "blockquote",
            "body",
            "html",
        ];
        for name in ["template", "object", "select"] {
            for end in ends {
                let html = format!("<{end}><{name}></{end}>{SENTINEL}");
                assert_eq!(md(&html), "", "<{end}><{name}></{end}>");
            }
        }
    }

    #[test]
    fn an_end_tag_cannot_pop_through_a_hidden_element_inside_head() {
        // `head` is itself dropped, and a hidden element inside it has to stay hidden after
        // `</head>`: a browser ignores that end tag once the element is open in the body.
        let pages = [
            "<head><div hidden></head>",
            r#"<head><div style="display:none"></head>"#,
            "<head><template></head>",
            "<head><svg></head>",
            "<html><head><div hidden></head><body>",
        ];
        for page in pages {
            assert_eq!(md(&format!("{page}{SENTINEL}")), "", "{page}");
        }
    }

    #[test]
    fn only_the_hidden_elements_own_end_tag_ends_it() {
        // For every way an element hides, and every end tag that is not its own: the end tag
        // names an element outside it, and ends nothing.
        let openers = [
            ("div", "<div hidden>"),
            ("span", r#"<span style="display:none">"#),
            ("p", r#"<p aria-hidden="true">"#),
            ("ul", "<ul hidden>"),
            ("b", "<b hidden>"),
            ("x-foo", "<x-foo hidden>"),
            ("section", r#"<section style="visibility:hidden">"#),
            ("template", "<template>"),
            ("svg", "<svg>"),
            ("math", "<math>"),
            ("object", "<object>"),
            ("select", "<select>"),
            ("canvas", "<canvas>"),
        ];
        let ends = [
            "div",
            "span",
            "p",
            "ul",
            "li",
            "b",
            "i",
            "a",
            "em",
            "strong",
            "code",
            "section",
            "table",
            "tr",
            "td",
            "body",
            "html",
            "head",
            "h1",
            "blockquote",
            "pre",
            "x-foo",
            "font",
            "nav",
            "ol",
            "dl",
            "dd",
            "label",
            "template",
            "svg",
            "object",
            "select",
        ];
        for (own, opener) in openers {
            for end in ends {
                if end == own {
                    continue;
                }
                let html = format!("<{end}>{opener}</{end}>{SENTINEL}");
                assert_eq!(md(&html), "", "{html}");
            }
        }
    }

    #[test]
    fn an_end_tag_naming_the_hidden_element_still_ends_it() {
        // Its own end tag ends it, and the nearest one of that name first.
        assert_eq!(md(&format!("a<div hidden>{SENTINEL}</div>b")), "ab");
        assert_eq!(
            md(&format!("<span><div hidden>{SENTINEL}</div>after</span>")),
            "after"
        );
        assert_eq!(
            md(&format!(
                "<div hidden><div hidden>{SENTINEL}</div>{SENTINEL}</div>after"
            )),
            "after"
        );
        assert_eq!(
            md(&format!(
                "<div hidden><div>{SENTINEL}</div>{SENTINEL}</div>after"
            )),
            "after"
        );
        assert_eq!(
            md(&format!(
                "<div hidden><span>{SENTINEL}</span>{SENTINEL}</div>after"
            )),
            "after"
        );
        // It closes the optional end tags that are open inside it.
        assert_eq!(
            md(&format!(
                "<ul hidden><li>{SENTINEL}<li>{SENTINEL}</ul>after"
            )),
            "after"
        );
        assert_eq!(
            md(&format!(
                "<div hidden><p>{SENTINEL}<p>{SENTINEL}</div>after"
            )),
            "after"
        );
        // A dropped container inside a hidden element ends at its own end tag, and the hidden
        // element around it stays hidden.
        assert_eq!(
            md(&format!(
                "<div hidden><svg>{SENTINEL}</svg>{SENTINEL}</div>after"
            )),
            "after"
        );
        assert_eq!(
            md(&format!("<div hidden><svg>{SENTINEL}</svg>{SENTINEL}")),
            ""
        );
        // Inside `head`: the hidden element ends first, then the head.
        assert_eq!(
            md(&format!(
                "<head><div hidden>{SENTINEL}</div>{SENTINEL}</head><p>x</p>"
            )),
            "x"
        );
        assert_eq!(
            md(&format!(
                "<head><template>{SENTINEL}</template>{SENTINEL}</head><p>x</p>"
            )),
            "x"
        );
    }

    #[test]
    fn a_hiding_element_is_ended_only_by_an_end_tag_of_its_own_name() {
        // Entries are found by a 64-bit FNV-1a hash of the name, and a page can choose names that
        // collide. Here the collision is forced, by handing `close` one element's key with the name
        // of another: it must not end the hidden element. (A real collision is the next test.)
        let long = "x-a-custom-element-name-longer-than-any-the-tables-know";
        for (opener, own) in [
            ("<div hidden>", "div"),
            ("<SPAN STYLE='display:none'>", "span"),
            ("<template>", "template"),
            ("<svg>", "svg"),
            ("<x-foo aria-hidden=true>", "x-foo"),
            ("<head>", "head"),
            (&format!("<{long} hidden>"), long),
        ] {
            let mut converter = Converter::new(usize::MAX, &resolve);
            converter.run(&format!("a{opener}{SENTINEL}"));
            assert_eq!(converter.stack.len(), 1, "{opener}");
            converter.close(name_key(own.as_bytes()), EndClass::Any, b"another");
            assert_eq!(converter.stack.len(), 1, "{opener}: another name's end tag");
            converter.close(name_key(own.as_bytes()), EndClass::Any, own.as_bytes());
            assert!(converter.stack.is_empty(), "{opener}: its own end tag");
        }
        // In any case, and the name is compared whole.
        let mut converter = Converter::new(usize::MAX, &resolve);
        converter.run("<x-Foo hidden>");
        converter.close(name_key(b"x-foo"), EndClass::Any, b"X-FOO ");
        assert_eq!(converter.stack.len(), 1);
        converter.close(name_key(b"x-foo"), EndClass::Any, b"X-fOO");
        assert!(converter.stack.is_empty());
    }

    #[test]
    fn two_names_with_one_hash_do_not_end_a_hidden_element() {
        // A real collision, found with a distinguished-point search in 19 seconds on six threads
        // (R1 fix, 2026-10-02). A browser reads the second name as an end tag for nothing.
        const A: &str = "b9uo2e5ed8bfb";
        const B: &str = "l6snnsb7cz1kb";
        assert_ne!(A, B);
        assert_eq!(name_key(A.as_bytes()), name_key(B.as_bytes()));
        assert_eq!(md(&format!("<{A} hidden>{SENTINEL}</{B}>{SENTINEL}")), "");
        assert_eq!(md(&format!("<{B} hidden>{SENTINEL}</{A}>{SENTINEL}")), "");
        // Its own name ends it, and a collision inside it or outside hidden text changes nothing.
        assert_eq!(md(&format!("<{A} hidden>{SENTINEL}</{A}>after")), "after");
        assert_eq!(
            md(&format!("<span hidden><{A}></{B}>{SENTINEL}</span>after")),
            "after"
        );
        assert_eq!(md(&format!("<{A}>x</{B}>y")), "xy");
    }

    #[test]
    fn a_hidden_element_with_a_special_element_inside_is_not_ended_by_its_own_end_tag() {
        // Not a special element itself, so a browser ends it as "any other end tag": ignored
        // while a special element (`div`, `dl`, `table` …) is open inside it. Text after the end
        // tag is still inside both. (And a formatting element's adoption agency puts the text
        // inside a copy of it, which is hidden the same way.)
        let pages = [
            "<span hidden><div>{S}</span>{S}",
            "<b hidden><div>{S}</b>{S}",
            "<x-foo hidden><dl>{S}</x-foo>{S}",
            "<a href=/x hidden><p>{S}</a>{S}",
            "<abbr style=\"visibility:hidden\"><table>{S}</abbr>{S}",
            "<label style=\"display&colon;none\"><fieldset>{S}</label>{S}",
            "<em hidden><ul><li>{S}</em>{S}",
            "<sup hidden><section>{S}</sup>{S}",
            "<code hidden><h1>{S}</code>{S}",
            "<svg><foreignObject><div>{S}</svg>{S}",
        ];
        for page in pages {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "", "{page}");
        }
        // Once what is open inside it is closed, its own end tag ends it.
        assert_eq!(
            md(&format!("<span hidden><div>{SENTINEL}</div></span>after")),
            "after"
        );
        assert_eq!(
            md(&format!("<b hidden><i>{SENTINEL}</i></b>after")),
            "after"
        );
    }

    #[test]
    fn p_li_and_the_headings_are_read_as_any_other_end_tag_while_something_hides() {
        // A browser would pop through the `div` at `</li>` and `</h2>`, and a `div` would have
        // closed the `p` first. The converter has no class for their wider scopes (`</p>` also
        // stops at a `button`, `</li>` at a list), so it reads them as strictly as an inline
        // element and ignores the end tag, which hides more, never less (§8).
        for page in [
            "<p hidden><div>{S}</p>{S}",
            "<li hidden><div>{S}</li>{S}",
            "<h2 hidden><div>{S}</h2>{S}",
            "<dd hidden><div>{S}</dd>{S}",
        ] {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "", "{page}");
        }
        // Without something special open inside, they end as ever.
        assert_eq!(md(&format!("<p hidden>{SENTINEL}</p>after")), "after");
        assert_eq!(
            md(&format!("<li hidden><b>{SENTINEL}</b></li>after")),
            "after"
        );
        assert_eq!(md(&format!("<h2 hidden>{SENTINEL}</h2>after")), "after");
    }

    #[test]
    fn a_hidden_element_with_a_scope_boundary_inside_is_not_ended_by_its_own_end_tag() {
        // A `table`, a cell, a `marquee` or an `applet` is a boundary for "has an element in
        // scope", so a browser ignores `</div>` while one is open inside the `div`.
        let pages = [
            "<div hidden><table><tr><td>{S}</div>{S}",
            "<div hidden><table>{S}</div>{S}",
            "<ul hidden><table><tr><td>{S}</ul>{S}",
            "<fieldset hidden><applet>{S}</fieldset>{S}",
            "<dl hidden><marquee>{S}</dl>{S}",
            "<section style=\"display:none\"><table><tr><th>{S}</section>{S}",
            "<span hidden><div><table><tr><td>{S}</div>{S}</span>{S}",
        ];
        for page in pages {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "", "{page}");
        }
        // A list or a block inside is no boundary: the end tag pops through them.
        assert_eq!(
            md(&format!("<div hidden><ul><li>{SENTINEL}</div>after")),
            "after"
        );
        assert_eq!(
            md(&format!(
                "<div hidden><p>{SENTINEL}<div>{SENTINEL}</div></div>after"
            )),
            "after"
        );
    }

    #[test]
    fn a_hidden_formatting_element_or_form_is_not_ended_while_a_formatting_element_may_be_kept() {
        // A browser keeps a formatting element that an end tag (or a start tag) popped through in
        // its list of active formatting elements. It absorbs the next end tag of its name, and
        // when text follows it is made again, above whatever is open: `<font hidden><div><font>
        // </div>` leaves a `font` that takes `</font>`, and `<form hidden><details><s></details>`
        // one that `</form>`, which removes the form and not what is above it, leaves open. So a
        // formatting element that hides is not ended by its own end tag once an element of its
        // name was popped inside it, and a form that hides not once a formatting element was
        // open when it opened (a `<form>` start tag does not make the list again first), or
        // waiting to be made again, or has been popped since.
        let pages = [
            "<font hidden><div><font></div></font>{S}",
            "<b style=\"display:none\"><summary><b></summary></b>{S}",
            "<a href=/x hidden><section><a></section></a>{S}",
            "<em hidden><div><em></div></em>{S}",
            "<form hidden><details><s></details>[</form>{S}",
            // Popped before the form opened, and made again inside it by its text.
            "<ol><em></ol><form hidden>Z</form>{S}",
            "<fieldset><em></fieldset><form style=\"display:none\">Z</form>{S}",
            // A browser closes the first `li` at the second, whether or not a list holds them.
            "<li><font><li><form hidden>;</form>{S}",
            // A `<form>` start tag closes an open `p`, and the `u` with it.
            "<p><u><form hidden>></form>{S}",
        ];
        for page in pages {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "", "{page}");
        }
        // Made again by text, and popped again by the end tag of what it was made in: a formatting
        // element that a browser has open is open, whether or not the page opened it (and `</td>`
        // outside a table pops nothing in a browser). Some text is shown before the form.
        let pages = [
            "<h1><figcaption><s></figcaption>\"</h1><form hidden>[</form>{S}",
            "<figure><code></figure><h2>Z</h2><form hidden>]</form>{S}",
            "<div><i></div><p>;<form hidden>;</form>{S}",
            "<p><strong><dl>;</dl><form hidden>|</form>{S}",
            "<p><td><small></td>;<form hidden>[</form>{S}",
            "<mi><h2><font></h2>'</mi><form hidden>;</form>{S}",
        ];
        for page in pages {
            let out = md(&page.replace("{S}", SENTINEL));
            assert!(!out.contains(SENTINEL), "{page}: {out:?}");
        }
        // Without them they end as ever, and so does any other element that hides: the list of
        // formatting elements is no business of a `div` or a `span`.
        assert_eq!(
            md(&format!("<font hidden><div>{SENTINEL}</div></font>after")),
            "after"
        );
        assert_eq!(md("<font hidden><font>x</font></font>after"), "after");
        assert_eq!(
            md("<form hidden><b>x</b><i><a>y</a></i></form>after"),
            "after"
        );
        assert_eq!(
            md(&format!("<b hidden><i>{SENTINEL}</i></b>after")),
            "after"
        );
        assert_eq!(md("<em hidden><div><i>x</div></em>after"), "after");
        assert_eq!(
            md("<small hidden><ul><li><b>x</b></li></ul></small>after"),
            "after"
        );
        assert_eq!(md(&format!("<form hidden>{SENTINEL}</form>after")), "after");
        assert_eq!(md("<form hidden><div><p>x</div></form>after"), "after");
        assert_eq!(md("<div hidden><p><b>x</div>after"), "after");
        assert_eq!(md("<span hidden><div><font>x</div></span>after"), "after");
        // An inline element's start tag makes the formatting elements again before it inserts
        // itself, so a formatting element that hides is none the worse for them.
        assert_eq!(md("<ol><em></ol><b hidden>Z</b>after"), "after");
        // The cost of looking for formatting elements that are open at all (recorded in §8): text
        // after a pop makes the `em` again, it is open as far as the converter knows, and a form
        // that opens in it is not ended, where a browser would end it.
        assert_eq!(md("<ol><em></ol>text<form hidden>Z</form>after"), "text");
        assert_eq!(md("<em>a<form hidden>Z</form>after"), "*a*");
    }

    #[test]
    fn a_form_is_not_ended_where_a_start_tag_the_converter_does_not_read_makes_formatting_again() {
        // A browser makes the formatting elements again at `<br>` and `<img>` too, above the form
        // that is open, and the converter reads neither (they are void here), so what it knows
        // of them is the count: a form that opened with one waiting, or that had one popped since
        // it opened, is not ended.
        for page in [
            "<ol><em></ol><form hidden><br></form>{S}",
            "<ol><em></ol><form hidden><img></form>{S}",
            "<form hidden><details><s></details><br></form>{S}",
            "<form hidden><details><s></details><input></form>{S}",
        ] {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "", "{page}");
        }
    }

    #[test]
    fn a_hidden_form_is_not_ended_after_an_end_tag_has_popped_through_what_is_open_inside_it() {
        // A browser takes a `form` off its stack at `</form>` and does not pop to it, so what is
        // still open inside it takes the text that follows, and the text is hidden. The converter
        // has to know exactly what is open, and it cannot: its stack holds elements a browser never
        // had (the start tag of an `html`, a `head` or a `body` is ignored in a page that has
        // begun, and a `frameset` replaces the body or is ignored) and elements a browser has
        // closed of its own accord (`<li>` ends an `li`, a block a `p`, `<option>` an `option`,
        // `<a>` an `a`), and an end tag that names one of them pops what is above it, which a
        // browser keeps open. So a form that hides is ended only if no end tag has popped through
        // other entries since it opened, bar the ones its own end tag closes (the next test). The
        // first few are what the differential found, shrunk; the rest are the same thing through
        // the other elements.
        let pages = [
            // Elements a browser ignores.
            "<form hidden><head><d></head></form>{S}",
            "<form hidden><html><l></html></form>{S}",
            "<form hidden><body><d></body></form>{S}",
            "<form style=\"visibility:collapse\"><head><d></head></form>{S}",
            "<form hidden><frameset><d></frameset></form>{S}",
            // Elements a browser closes of its own accord, so that its end tag finds none.
            "<form hidden><li>a<li>b</li><d></li></form>{S}",
            "<form hidden><dd>a<dd>b</dd><d></dd></form>{S}",
            "<form hidden><h1>a<h2>b</h2><d></h1></form>{S}",
            "<form hidden><option>a<option>b</option><d></option></form>{S}",
            "<form hidden><button>a<button>b</button><d></button></form>{S}",
            "<form hidden><a>a<a>b</a><d></a></form>{S}",
            "<form hidden><nobr>a<nobr>b</nobr><d></nobr></form>{S}",
            "<form hidden><p>a<div>b</div><d>c</p></form>{S}",
            "<form hidden><p><ul></ul><d></p></form>{S}",
            "<form hidden><p><h1></h1><d></p></form>{S}",
            "<form hidden><p><div></div><span></p></form>{S}",
            // Hiding themselves, inside the form: no less popped through.
            "<form hidden><head hidden><d></head></form>{S}",
            "<form hidden><td hidden><d></td></form>{S}",
            // What is popped is not all of the elements that a browser's `</form>` closes.
            "<form hidden><li>a<li>b</li><p><d></li></form>{S}",
            "<form hidden><li>a<li>b</li><lix></li></form>{S}",
            // A `select` that a browser closed (a second `select`, an `input`) is not the one that
            // the converter has open, and what its end tag pops is what a browser kept.
            "<form hidden><select><select><li>a<li>b</li><d></li></select></select></form>{S}",
            "<form hidden><select><select><head><d></head></select></select></form>{S}",
            "<form hidden><select><input><li>a<li>b</li><d></li></select></form>{S}",
        ];
        for page in pages {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "", "{page}");
        }
    }

    #[test]
    fn a_hidden_form_is_still_ended_when_only_what_a_browsers_end_tag_closes_anyway_was_popped() {
        // A browser's `</form>` closes by itself the elements of `IMPLIED_END_TAG` that are open
        // on top of the form (`p`, `li`, `dd`, `dt`, `option`, `optgroup`, `rb`, `rp`, `rt`,
        // `rtc`), and these are the end tags real pages leave out, so what an end tag pops of them
        // is no reason to keep the form open. Markup that closes everything it opens is none
        // either.
        for page in [
            "<form hidden><div><p>x</p></div></form>after",
            "<form hidden><ul><li>a</li><li>b</li></ul></form>after",
            "<form hidden><table><tr><td>a</td><td>b</td></tr></table></form>after",
            "<form hidden><label>a</label><input><span>b</span></form>after",
            "<form hidden><select></select></form>after",
            "<form hidden><div><p>x</div></form>after",
            "<form hidden><ul><li>a<li>b</ul></form>after",
            "<form hidden><dl><dt>a<dd>b<dt>c<dd>d</dl></form>after",
            "<form hidden><select><option>a<option>b</select></form>after",
            "<form hidden><select><optgroup><option>a</optgroup></select></form>after",
            "<form hidden><ruby>a<rp>(<rt>b<rp>)</ruby></form>after",
            "<form hidden><ruby><rb>a<rb>b<rtc><rt>c</ruby></form>after",
            "<form hidden><div><optgroup>x</div></form>after",
            // In any case.
            "<FORM HIDDEN><UL><LI>a<LI>b</UL></FORM>after",
            "<form hidden><div><P>x</DIV></form>after",
        ] {
            assert_eq!(md(page), "after", "{page}");
        }
        // Any other element popped through keeps it open, a browser's or not: the cost, recorded
        // in §8. The `</div>` pops a `span`, the `</table>` a row and its cells.
        for page in [
            "<form hidden><div><span>x</div></form>after",
            "<form hidden><table><tr><td>a<td>b</table></form>after",
            "<form hidden><ul><li><b>a</ul></form>after",
            // A name that is only like one of them is not one of them.
            "<form hidden><div><lix>x</div></form>after",
            "<form hidden><div><p1>x</div></form>after",
            "<form hidden><div><optionx>x</div></form>after",
        ] {
            assert_eq!(md(page), "", "{page}");
        }
        // Only what an end tag pops through inside the form counts, not what came before it or
        // after it.
        assert_eq!(
            md("<ul><li>a<li>b</ul><form hidden>x</form>after"),
            "- a\n- b\n\nafter"
        );
        assert_eq!(
            md("<form hidden>x</form><ul><li>a<li>b</ul><form hidden>y</form>after"),
            "- a\n- b\n\nafter"
        );
        // And a form that is not hidden is none of this: nothing is read as hiding.
        assert_eq!(
            md("<form><ul><li>a<li>b</ul></form>after"),
            "- a\n- b\n\nafter"
        );
    }

    #[test]
    fn an_element_a_special_element_blocks_is_not_ended_after_one_was_popped_through() {
        // A browser closes a `select` at an `input`, `textarea` or second `select` and pops what is
        // open in it, so that what the converter holds open there (a `div`, a `pre`) is no element
        // at all, and its end tag pops what a browser keeps open (an `article`). An element that
        // hides and whose end tag a special element blocks (an inline element, an unknown one, an
        // integration point: `Strict` and `TopOnly`) is then ended by its own end tag where a
        // browser's is blocked by the `article`. So it is not ended once an end tag has popped a
        // special element above its target since it opened. The differential found these.
        let pages = [
            "<span hidden><select><pre><input><article></pre></select></span>{S}",
            "<span hidden><select><div><input><article></div></select></span>{S}",
            "<mI hidden><selEct><pre><input><aRTiclE></pRe></SelEct></Mi>{S}",
            "<desc hidden><select><pre><input><li></pre></select></desc>{S}",
            "<mo hidden><select><div><input><article></div></select></mo>{S}",
            "<foreignObject hidden><select><div><input><article></div></select></foreignObject>{S}",
            "<x-foo hidden><select><div><input><dd></div></select></x-foo>{S}",
            "<label hidden><select><div><input><ul></div></select></label>{S}",
            "<span hidden><select><ul><input><li><article></ul></select></span>{S}",
        ];
        for page in pages {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "", "{page}");
        }
        // Without a special element popped through they end as ever, and an element whose end tag
        // pops through whatever is open (a block, a table cell) is none of this: its own end tag
        // pops what a browser keeps as well.
        for page in [
            "<span hidden><div>x</div></span>after",
            "<span hidden><select><option>a</select></span>after",
            "<span hidden><ul><li>a</li></ul></span>after",
            "<mi hidden><div>x</div></mi>after",
            "<div hidden><select><div><input><article></div></select></div>after",
            "<div hidden><ul><li>a<li>b</ul></div>after",
        ] {
            assert_eq!(md(page), "after", "{page}");
        }
        // Only what is popped through inside the element counts, not what came before it.
        assert_eq!(
            md("<ul><li>a<li>b</ul><span hidden>x</span>after"),
            "- a\n- b\n\nafter"
        );
        // The cost, recorded in §8: a special element that an end tag pops because its own end tag
        // was left out (a `p`, an `li`) is no better told from the ones above, so an element
        // around it is not ended.
        for page in [
            "<span hidden><div><p>x</div></span>after",
            "<span hidden><ul><li>a<li>b</ul></span>after",
            "<small hidden><ul><li><b>x</ul></small>after",
        ] {
            assert_eq!(md(page), "", "{page}");
        }
    }

    #[test]
    fn a_formatting_element_that_hides_is_not_ended_after_a_template_left_a_marker() {
        // A browser puts a marker in its list of formatting elements at an `applet`, a `marquee`,
        // an `object`, a table cell and a `template`, and `</template>` clears the list back to
        // the last marker only: a `marquee` still open in it leaves the `template`'s own marker.
        // A formatting element before that marker is then not found by its end tag, which pops it
        // from the stack and leaves it in the list, and when the end tag of what encloses it (an
        // `applet`) clears back to that stale marker, it is made again at the next text, inside
        // whatever its attributes hide. So a formatting element that hides is not ended once a
        // `</template>` has popped such an element since it opened, which the count of special
        // elements popped through (all of them are special) already says. The differential found
        // the first of these.
        let pages = [
            "<applEt><StRong hidden><TemplATE><marquee></tEmplaTe></Strong></applet>{S}",
            "<applet><b hidden><template><marquee></template></b></applet>{S}",
            "<marquee><em hidden><template><table><tr><td></template></em></marquee>{S}",
            "<applet><font hidden><template><applet></template></font></applet>{S}",
            "<table><tr><td><a hidden><template><marquee></template></a></td></tr></table>{S}",
            "<marquee><i hidden><template><caption></template></i></marquee>{S}",
            "<applet><u hidden><template><td></template></u></applet>{S}",
            "<applet><nobr hidden><template><th></template></nobr></applet>{S}",
        ];
        for page in pages {
            let out = md(&page.replace("{S}", SENTINEL));
            assert!(!out.contains(SENTINEL), "{page}: {out:?}");
        }
        // A marker that was closed with its own end tag is cleared, and a template with none open
        // in it leaves none.
        for page in [
            "<applet><b hidden><template><marquee></marquee></template></b></applet>after",
            "<applet><b hidden><template>x</template></b></applet>after",
            "<applet><b hidden><template><template></template></template></b></applet>after",
            // What the `</template>` pops is no marker, and no special element.
            "<applet><b hidden><template><span>x</template></b></applet>after",
        ] {
            assert_eq!(md(page), "after", "{page}");
        }
        // A block that hides is none of this: it is not in the list, and its end tag pops through
        // whatever is open.
        assert_eq!(
            md("<applet><div hidden><template><td></template></div></applet>after"),
            "after"
        );
    }

    #[test]
    fn the_implied_end_tag_set_is_matched_by_exact_name_in_any_case() {
        for name in [
            "dd", "DT", "Li", "OPTGROUP", "option", "P", "rb", "RP", "rt", "rtc",
        ] {
            assert!(is_implied_end_tag(name.as_bytes()), "{name}");
        }
        for name in [
            "", "d", "l", "lis", "pp", "rbc", "optio", "optionx", "ruby", "span", "li ",
        ] {
            assert!(!is_implied_end_tag(name.as_bytes()), "{name:?}");
        }
    }

    #[test]
    fn an_end_tag_for_body_or_html_ends_nothing_that_hides() {
        // `</body>` and `</html>` pop nothing in a browser, in any mode: they only change what the
        // parser expects next, and what follows them goes on inside whatever is open. A `body` or
        // an `html` that hides is therefore not ended by them, and neither is anything inside one.
        let pages = [
            "<body hidden>A<b>B</body>{S}",
            "<body hidden><b>x</body></html>{S}",
            "<html hidden><b>x</html>{S}",
            "<html style=\"display:none\"><body><span>x</body></html>{S}",
            "<body style=\"visibility:hidden\"><i>x</body>{S}",
            "<div hidden><body><d></body>{S}</div>",
        ];
        for page in pages {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "", "{page}");
        }
        // A page that shows its body is read as it was: the end tags end what they name.
        assert_eq!(md("<html><body><b>x</body></html>after"), "**x**after");
    }

    #[test]
    fn frame_basefont_bgsound_keygen_and_image_are_void_as_a_browser_reads_them() {
        // A browser inserts these and pops them at once (`<image>` becomes an `img`, and `<frame>`
        // outside a frameset is ignored). They have no end tag to wait for, so pushing one leaves
        // an element open that is not, which an end tag then pops through and which keeps a form
        // from ending.
        for name in ["frame", "basefont", "bgsound", "keygen", "image"] {
            let page = format!("<form hidden><{name}><d></{name}></form>{SENTINEL}");
            assert_eq!(md(&page), "", "{name}");
            assert_eq!(
                md(&format!("<form hidden><{name}></form>after")),
                "after",
                "{name}"
            );
            assert_eq!(md(&format!("a<{name}>b")), "ab", "{name}");
            assert_eq!(md(&format!("<p>a<{name}>b</p>c")), "ab\n\nc", "{name}");
        }
    }

    #[test]
    fn formatting_elements_made_again_are_open_until_their_own_end_tag() {
        // Text or an inline start tag after the pop makes the `b` again, and its own end tag
        // closes it: a form after that is read as it would be with no `b` at all.
        assert_eq!(
            md("<p><b>x</p>y</b><form hidden>Z</form>after"),
            "**x**\n\nyafter"
        );
        assert_eq!(
            md("<p><b>x</p><span>y</span></b><form hidden>Z</form>after"),
            "**x**\n\nyafter"
        );
        // In the order they were opened in, outermost first.
        let mut converter = Converter::new(usize::MAX, &resolve);
        converter.run("<div><b><i>x</div>y");
        let keys: Vec<u64> = converter.stack.iter().map(|open| open.key).collect();
        assert_eq!(keys, [name_key(b"b"), name_key(b"i")]);
        // Forgotten ones are not made again, and no form is ended after them (a bound on work).
        let html = format!(
            "<div>{}</div>x{}<form hidden>y</form>after",
            "<b>".repeat(MAX_GHOSTS + 1),
            "</b>".repeat(MAX_GHOSTS + 1)
        );
        assert_eq!(md(&html), "x");
    }

    #[test]
    fn a_hidden_block_closes_an_open_p_like_a_visible_one() {
        assert_eq!(md("<p>a<div hidden>x</div>b</p>"), "a\n\nb");
        assert_eq!(md("<p>a<div>x</div>b</p>"), "a\n\nx\n\nb");
        // An inline element that hides does not.
        assert_eq!(md("<p>a<span hidden>x</span>b</p>"), "ab");
    }

    #[test]
    fn a_hidden_element_around_a_select_with_a_boundary_inside_is_not_ended() {
        // A browser now lets a `select` hold any element, and `</select>` is "has a select in
        // scope", so a `marquee`, a `table` or an `applet` inside it keeps it open, and what
        // follows is inside both.
        for page in [
            "<dd hidden><select><marquee></select></dd>{S}",
            "<center hidden><select><table></select></center>{S}",
            "<div style=\"visibility:hidden\"><select><applet></select></div>{S}",
            "<g hidden><select><marquee></select></g>{S}",
        ] {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "", "{page}");
        }
        // Without one it ends as ever.
        assert_eq!(
            md(&format!(
                "<div hidden><select><option>{SENTINEL}</select></div>after"
            )),
            "after"
        );
        assert_eq!(
            md("<div hidden><select><div>x</div></select></div>after"),
            "after"
        );
    }

    #[test]
    fn the_svg_and_mathml_integration_points_are_special_elements() {
        // HTML elements inside them are open as far as `</svg>` and `</math>` are concerned, and
        // a browser ignores those end tags (the integration points are special).
        for page in [
            "<div hidden><svg><foreignObject><e></svg></div>{S}",
            "<div hidden><svg><desc><e></svg></div>{S}",
            "<div hidden><math><mi><e></math></div>{S}",
            "<div hidden><math><mtext><e></math></div>{S}",
            "<svg><foreignObject><div>{S}</svg>{S}",
        ] {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "", "{page}");
        }
        assert_eq!(
            md(&format!(
                "<div hidden><svg><foreignObject><b>{SENTINEL}</b></foreignObject></svg></div>after"
            )),
            "after"
        );
    }

    #[test]
    fn the_end_tag_of_an_integration_point_pops_nothing_while_an_element_is_open_inside_it() {
        // `</desc>` is read by the rules for HTML while an HTML element is open in the `desc`, and
        // there the `desc` is a special element that no end tag of the name can close. The same
        // goes for the rest of them. A `form` is the other element no end tag pops to, and the
        // foreign rule does not make it lenient.
        for page in [
            "<sup hidden><svg><desc><n></desc></svg></sup>{S}",
            "<svg><desc style=display:none><e></desc></svg>{S}",
            "<svg><foreignObject style=display:none><e></foreignObject></svg>{S}",
            "<math><mi hidden><e></mi></math>{S}",
            "<math><mtext hidden><e></mtext></math>{S}",
            "<math><annotation-xml hidden><e></annotation-xml></math>{S}",
            "<math><center></center><form hidden><e></form></math>{S}",
        ] {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "", "{page}");
        }
        // With nothing open inside, they end as ever.
        assert_eq!(
            md(&format!(
                "<svg><desc hidden>{SENTINEL}</desc></svg><p>after</p>"
            )),
            "after"
        );
    }

    #[test]
    fn inside_svg_or_math_an_end_tag_pops_only_what_a_browser_surely_has() {
        // At `<dd>` a browser pops the foreign elements around it and keeps the `dd`, so an
        // `applet` that was open as far as the converter knows is not one, and `</applet>` pops
        // nothing.
        for page in [
            "<g hidden><math><applet><dd></applet></math></g>{S}",
            "<g hidden><svg><marquee><div></marquee></svg></g>{S}",
            "<g hidden><svg><table><p></table></svg></g>{S}",
        ] {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "", "{page}");
        }
    }

    #[test]
    fn an_end_tag_for_a_table_part_does_not_pop_what_a_browser_keeps_open() {
        // A browser ignores a `thead`, `tbody`, `tr`, `td` or `th` start tag outside a table, so
        // its end tag pops nothing, and what is open above it stays open.
        let pages = [
            "<g hidden><thead><dir></thead></g>{S}",
            "<optgroup hidden><tbody><form></tbody></optgroup>{S}",
            "<x-foo hidden><td><div></td></x-foo>{S}",
            "<span hidden><tr><section></tr></span>{S}",
            "<rt hidden><th><ul></th></rt>{S}",
            "<ruby hidden><caption><blockquote></caption></ruby>{S}",
        ];
        for page in pages {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "", "{page}");
        }
        // In a table it pops what a table pops, and the omitted end tags of a row do not hold
        // the table's own end tag up.
        assert_eq!(
            md(&format!(
                "<table hidden><tr><td>{SENTINEL}<td>{SENTINEL}</tr><tr><td>x</table>after"
            )),
            "after"
        );
        assert_eq!(
            md("<table hidden><tbody><tr><td><b>x</td></tr></tbody></table>after"),
            "after"
        );
    }

    #[test]
    fn a_stale_table_or_a_table_part_a_browser_ignored_does_not_pop_what_it_keeps() {
        // A second `<table>` closes the first, so `</table>` can find none; and an inline element
        // above a table part that a browser ignored is still open there.
        for page in [
            "<summary hidden><table><table></table><summary></table></summary>{S}",
            "<label hidden><tr><label></tr></label>{S}",
            "<label hidden><td><label></td></label>{S}",
            "<span hidden><tbody><span></tbody></span>{S}",
        ] {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "", "{page}");
        }
        // In a table the same end tags pop through the inline elements above them.
        assert_eq!(
            md(&format!(
                "<table hidden><tr><td><b>{SENTINEL}</td></tr></table>after"
            )),
            "after"
        );
    }

    #[test]
    fn an_end_tag_for_a_select_pops_nothing_but_options() {
        // `</select>` is "has a select in select scope", where everything but `option` and
        // `optgroup` is a boundary: any other element open inside keeps the select open.
        for page in [
            "<g hidden><select><select></select><h1></select></g>{S}",
            "<optgroup hidden><select><select><dl></select></select></optgroup>{S}",
            "<g hidden><select><h1></select></g>{S}",
            "<g hidden><select><b></select></g>{S}",
            "<div hidden><select><span></select></div>{S}",
        ] {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "", "{page}");
        }
        // Options, which a page leaves open all the time, do not.
        assert_eq!(
            md("<div hidden><select><option>a<option>b</select></div>after"),
            "after"
        );
        assert_eq!(
            md("<div hidden><select><optgroup><option>a</select></div>after"),
            "after"
        );
    }

    #[test]
    fn a_hidden_form_is_ended_only_by_the_first_end_tag_for_a_form() {
        // A browser forgets which form it is in at the first `</form>`, whether that one ends the
        // form or is ignored (it is, while a `marquee` is open inside), and with it the way to
        // end the form: a second `</form>` finds none.
        for page in [
            "<form hidden><marquee></form></marquee></form>{S}",
            "<form hidden><select></form></select></form>{S}",
            "<form hidden><div></form></div></form>{S}",
            "<form hidden><b></form></b></form>{S}",
        ] {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "", "{page}");
        }
        // The first one, when it can, ends it, and a stray one after that is no matter.
        assert_eq!(md("<form hidden>x</form></form>after"), "after");
        assert_eq!(md("<form hidden><div>x</div></form>after"), "after");
    }

    #[test]
    fn a_table_part_a_browser_ignored_pops_nothing_inside_a_hidden_element_either() {
        // The phantom is itself hidden here, and the hidden element around it stays hidden after
        // it is gone: what the `</td>` popped above it would still be open in a browser.
        for page in [
            "<optgroup hidden><td hidden><optgroup></td></optgroup>{S}",
            "<span hidden><tr hidden><span></tr></span>{S}",
            "<div hidden><tbody hidden><div></tbody></div>{S}",
        ] {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "", "{page}");
        }
    }

    #[test]
    fn an_end_tag_kept_by_a_refusal_cannot_pop_what_a_browser_keeps_open() {
        // The converter refuses the `</h1>` (a `tbody` it cannot tell is real is open), a browser
        // does not, so the `h1` is stale here: and a later `</h1>` would pop the second `span`
        // that a browser has open, and leave the first for `</span>`. Any element of the name of
        // a hiding one that an end tag popped without naming it keeps that one from being ended.
        for page in [
            "<span hidden><h1><tbody></h1></tbody><span></h1></span>{S}",
            "<div hidden><p><tr></p></tr><div></p></div>{S}",
        ] {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "", "{page}");
        }
        // Without something popped that way they end as ever.
        assert_eq!(md("<span hidden><span>x</span>y</span>after"), "after");
        assert_eq!(md("<div hidden><div><span>x</div>y</div>after"), "after");
    }

    #[test]
    fn a_button_is_read_as_strictly_as_an_inline_element() {
        // A second `<button>` closes the first in a browser, so an end tag for it can find no
        // button at all.
        assert_eq!(
            md(&format!(
                "<span hidden><button>a<button>b<div>{SENTINEL}</button>x</button></span>{SENTINEL}"
            )),
            ""
        );
        assert_eq!(
            md(&format!(
                "<div hidden><button>{SENTINEL}</button></div>after"
            )),
            "after"
        );
    }

    #[test]
    fn a_hidden_table_part_is_ended_unless_a_nested_table_is_open() {
        assert_eq!(
            md(&format!(
                "<table hidden><tr><td>{SENTINEL}<td>{SENTINEL}</table>after"
            )),
            "after"
        );
        assert_eq!(md(&format!("<td hidden><b>{SENTINEL}</td>after")), "after");
        // A `div` left open inside one keeps `</td>` from ending it: a browser pops through the
        // `div`, but the converter cannot tell that the cell is a cell and not one that the
        // browser ignores, so it hides more.
        assert_eq!(md(&format!("<td hidden><div>{SENTINEL}</td>after")), "");
        // A nested table reads `</td>` as its own, and ignores it. Its `</table>` ends the
        // nested one only, and the outer one is still open.
        assert_eq!(
            md(&format!(
                "<table hidden><tr><td><table>{SENTINEL}</td>{SENTINEL}</table>{SENTINEL}"
            )),
            ""
        );
        assert_eq!(
            md(&format!(
                "<table hidden><tr><td><table>{SENTINEL}</td></table></td></tr></table>after"
            )),
            "after"
        );
        assert_eq!(
            md(&format!(
                "<table hidden><tr><td><table><tr><td>{SENTINEL}</tr></td>{SENTINEL}"
            )),
            ""
        );
    }

    #[test]
    fn a_hidden_form_is_ended_only_when_nothing_is_open_inside_it() {
        // A browser removes the form from its stack at `</form>` and leaves what is open inside
        // it open, so what follows is still inside the form.
        assert_eq!(
            md(&format!("<form hidden><small>{SENTINEL}</form>{SENTINEL}")),
            ""
        );
        assert_eq!(
            md(&format!("<form hidden><div>{SENTINEL}</form>{SENTINEL}")),
            ""
        );
        assert_eq!(md(&format!("<form hidden>{SENTINEL}</form>after")), "after");
        assert_eq!(
            md(&format!("<form hidden><b>{SENTINEL}</b></form>after")),
            "after"
        );
    }

    #[test]
    fn end_tags_inside_a_hidden_element_still_close_the_elements_inside_it() {
        // Two thousand closed items are two thousand pushes and pops. If end tags inside a hidden
        // element were ignored, they would fill the 512-entry stack and hide the rest of the page.
        let items = "<li><a>x</a></li>".repeat(2000);
        assert_eq!(
            md(&format!("<div hidden>{items}{SENTINEL}</div>after")),
            "after"
        );
        let mut converter = Converter::new(usize::MAX, &resolve);
        converter.run(&format!("<div hidden>{}", "<span>x</span>".repeat(2000)));
        assert_eq!(converter.stack.len(), 1);
    }

    #[test]
    fn an_unclosed_hidden_element_is_not_ended_by_an_end_tag_outside_it() {
        // The cost of the rule, recorded and not hidden (§8, R1 fix, 2026-10-02): a browser ends
        // an unclosed `li` or `td` at `</ul>` or `</table>` and shows what follows. The converter
        // keeps hiding it, which is toward less text.
        assert_eq!(md(&format!("<ul><li hidden>{SENTINEL}</ul>after")), "");
        assert_eq!(
            md(&format!("<table><tr><td hidden>{SENTINEL}</table>after")),
            ""
        );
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

    // ---- R1 fix, 2026-10-02: every element a browser reads as text is read as text ----

    #[test]
    fn markup_inside_raw_text_and_rcdata_elements_cannot_end_a_hidden_element() {
        // The content of each of these is text up to its own end tag, so a `</div>` inside it
        // ends nothing: the hidden `div` ends at the `</div>` after the element.
        let names = [
            "textarea", "title", "xmp", "iframe", "noembed", "noframes", "noscript", "script",
            "style",
        ];
        for name in names {
            let html =
                format!("<div hidden><{name}></div>{SENTINEL}</{name}>{SENTINEL}</div>after");
            assert_eq!(md(&html), "after", "<{name}> in a hidden div");
            // Upper case, and an end tag that is not its own, change nothing.
            let upper = name.to_ascii_uppercase();
            let html = format!(
                "<div hidden><{upper}></div></span>{SENTINEL}</{upper}>{SENTINEL}</div>after"
            );
            assert_eq!(md(&html), "after", "<{upper}> in a hidden div");
        }
        // `plaintext` has no end tag: the rest of the page is its text.
        assert_eq!(
            md(&format!(
                "<div hidden><plaintext></div>{SENTINEL}</plaintext></div>after"
            )),
            ""
        );
    }

    #[test]
    fn iframe_noscript_noembed_and_noframes_are_raw_text_and_dropped() {
        for name in ["iframe", "noscript", "noembed", "noframes"] {
            // A `</div>` inside the element does not end the `div` around it.
            let html = format!("a<div><{name}></div>{SENTINEL}<b>x</b></{name}>b</div>c");
            assert_eq!(md(&html), "a\n\nb\n\nc", "<{name}>");
            // Unclosed: the rest of the page is its text.
            let html = format!("a<{name}>{SENTINEL}</div><p>{SENTINEL}");
            assert_eq!(md(&html), "a", "<{name}> unclosed");
            let html = format!("a<{name} hidden>{SENTINEL}</{name}>b");
            assert_eq!(md(&html), "ab", "<{name} hidden>");
        }
        // Inside `head`, where a browser reads `noscript` as text too.
        assert_eq!(
            md(&format!(
                "<head><noscript><title>{SENTINEL}</title><style>p{{}}</style></noscript></head>x"
            )),
            "x"
        );
        // The `</head>` and the `<body>` inside an `iframe` are its text, so they end nothing. (A
        // browser closes the head at the `iframe` itself and shows the `y`; the converter keeps
        // the head open and hides it, which is toward less text.)
        let html = format!("<head><iframe></head><body>{SENTINEL}</iframe>y");
        assert!(!md(&html).contains(SENTINEL));
    }

    #[test]
    fn plaintext_swallows_the_rest_of_the_page() {
        // Shown, as a browser shows it: markup is text from there on, and nothing ends it.
        assert_eq!(
            md("a<plaintext><b>x</b>\n</plaintext><p>y"),
            "a\n\n<b>x</b> </plaintext><p>y"
        );
        assert_eq!(md("<plaintext>"), "");
        // Dropped with whatever hides it, to the end of the page.
        assert_eq!(
            md(&format!(
                "<span hidden><plaintext>{SENTINEL}</span>{SENTINEL}"
            )),
            ""
        );
        assert_eq!(
            md(&format!(
                "<p>a</p><template><plaintext></template>{SENTINEL}"
            )),
            "a"
        );
    }

    #[test]
    fn a_shown_textarea_prints_its_text_and_not_its_markup() {
        // RCDATA: references are decoded, tags are not tags.
        assert_eq!(
            md("a<textarea>1 <b>x</b> &amp; &lt;i&gt;</textarea>b"),
            "a1 <b>x</b> & <i>b"
        );
        assert_eq!(md("<TEXTAREA>x</TEXTAREA>"), "x");
        assert_eq!(md("a<textarea></textarea>b"), "ab");
        // It runs to its own end tag, so a `</div>` inside it ends nothing.
        assert_eq!(
            md("<div><textarea></div>x</textarea></div>y"),
            "</div>x\n\ny"
        );
        // Unclosed: the rest of the page.
        assert_eq!(md("<textarea>a<p>b"), "a<p>b");
    }

    #[test]
    fn an_end_tag_the_input_ends_inside_still_ends_the_text() {
        // `</textarea` and a `/`, a space or a `>` after it make an end tag, and a browser drops
        // that tag at the end of the input, text after it included: nothing of it is shown, and
        // the text of the element is what came before. Without the boundary (`</textarea` and
        // then the end) it is text.
        assert_eq!(md("a<textarea>x</textarea/Q"), "ax");
        assert_eq!(md("a<textarea>x</textarea Q=\"y"), "ax");
        assert_eq!(md("a<xmp>x</xmp  "), "a\n\nx");
        assert_eq!(md("<title>t</title Q"), "Title: t");
        assert_eq!(md("a<textarea>x</textarea"), "ax</textarea");
        assert_eq!(md("<title>t</title"), "Title: t</title");
        assert_eq!(md(&format!("a<script>{SENTINEL}</script/{SENTINEL}")), "a");
        assert_eq!(md(&format!("a<style>{SENTINEL}</style x={SENTINEL}")), "a");
    }

    #[test]
    fn a_shown_xmp_prints_its_text_as_written() {
        // Raw text has no references and no markup, and `xmp` is a block.
        assert_eq!(
            md("a<xmp><b>x</b> &amp;</xmp>b"),
            "a\n\n<b>x</b> &amp;\n\nb"
        );
        assert_eq!(md("<XMP>x</XMP>"), "x");
        assert_eq!(md("<xmp>a<p>b"), "a<p>b");
    }

    #[test]
    fn a_hidden_raw_text_element_prints_nothing() {
        let hiders = [
            " hidden",
            " style=\"display:none\"",
            " aria-hidden=\"true\"",
            " style=\"visibility:hidden\"",
        ];
        for hider in hiders {
            for name in ["textarea", "xmp"] {
                let html = format!("a<{name}{hider}>{SENTINEL}</{name}>b");
                assert_eq!(md(&html), "ab", "{html}");
            }
            let html = format!("a<plaintext{hider}>{SENTINEL}");
            assert_eq!(md(&html), "a", "{html}");
        }
        // Inside a hidden element, and inside a dropped one.
        assert_eq!(
            md(&format!(
                "a<div hidden><textarea>{SENTINEL}</textarea><xmp>{SENTINEL}</xmp></div>b"
            )),
            "ab"
        );
        assert_eq!(
            md(&format!("a<svg><textarea>{SENTINEL}</textarea></svg>b")),
            "ab"
        );
    }

    // ---- R1 fix, 2026-10-02: a script's `<!--<script>` double escape ----

    #[test]
    fn a_script_double_escape_is_not_ended_by_the_first_end_tag() {
        // After `<!--<script`, the first `</script` only leaves the double escape: the script
        // ends at the second one, and what lies between them is script text.
        let scripts = [
            "<script><!--<script></script>{S}</script>",
            "<SCRIPT><!--<ScRiPt x=1></sCrIpT>{S}</SCRIPT >",
            "<script><!-- <script/></script>{S}</script>",
            "<script><!--\n<script\n></script\t>{S}</script>",
            "<script><!--<script> -- </script>{S}</script>",
            "<script><!--<script></script x='>'>{S}</script>",
        ];
        for script in scripts {
            let html = format!("a{}b", script.replace("{S}", SENTINEL));
            assert_eq!(md(&html), "ab", "{script}");
        }
        // The second end tag ends it, and the page goes on.
        assert_eq!(
            md("<script><!--<script></script></script>VISIBLE"),
            "VISIBLE"
        );
        // Without a second end tag the rest of the page is script text.
        assert_eq!(
            md(&format!("a<script><!--<script></script>{SENTINEL}")),
            "a"
        );
    }

    #[test]
    fn a_script_comment_close_or_a_lone_escape_ends_at_the_first_end_tag() {
        // `-->` leaves the escape before `</script>` is looked for, and an escape with no
        // `<script` in it ends at the first end tag, as it always did.
        let scripts = [
            "<script><!--<script>--></script>",
            "<script><!-- x --></script>",
            "<script><!-- x </script>",
            "<script><!--> </script>",
            "<script><!---> </script>",
            "<script>var s = '<!--';</script>",
            "<script>if (a<!--b) {}</script>",
            "<script><!--<scripts></script>",
            "<script><!--<scrip></script>",
        ];
        for script in scripts {
            assert_eq!(md(&format!("a{script}VISIBLE")), "aVISIBLE", "{script}");
        }
    }

    // ---- R1 fix, 2026-10-02: a CDATA section in svg or math ----

    #[test]
    fn raw_text_inside_svg_or_math_is_checked_against_what_a_browser_reads() {
        // A browser reads the children of a foreign element as markup, so the `<!--` below
        // swallows the rest of the page there, where the title would end at `</title>` here.
        for name in ["svg", "math"] {
            for raw in [
                "title", "style", "script", "textarea", "xmp", "iframe", "noscript", "noembed",
            ] {
                let html = format!("a<{name}><{raw}><!--{SENTINEL}</{raw}></{name}>{SENTINEL}");
                assert_eq!(md(&html), "a", "<{name}><{raw}>");
                let html = format!("a<{name}><{raw}><b x=\"</{raw}></{name}>{SENTINEL}");
                assert_eq!(md(&html), "a", "<{name}><{raw}> with an open quote");
            }
        }
        // Text with no `<` reads the same either way, and so does a CDATA section that closes
        // inside the text (an exported SVG wraps its `<style>` in one).
        let svg = |inside: &str| md(&format!("<svg>{inside}</svg><p>after</p>"));
        assert_eq!(
            svg("<title>Icon &amp; label</title><desc>d</desc>"),
            "after"
        );
        assert_eq!(svg("<style>.a{fill:red}</style><path d=\"M0\"/>"), "after");
        assert_eq!(svg("<style><![CDATA[ .a{fill:red} ]]></style>"), "after");
        assert_eq!(svg("<style><![CDATA[a]]> <![CDATA[b]]></style>"), "after");
        // (A `>` in the section is not safe: see `a_cdata_section_with_a_gt_in_it_...`.)
        assert_eq!(svg("<style><![CDATA[ a>b ]]></style>"), "");
        assert_eq!(svg("<script>var a = 1;</script>"), "after");
        // A CDATA section that does not close inside the text, or any other `<`, hides the rest.
        assert_eq!(svg("<style><![CDATA[ </style></svg>x ]]></style>"), "");
        assert_eq!(svg("<style><![CDATA[ .a{} </style>"), "");
        assert_eq!(svg("<script>if (a<b) {}</script>"), "");
        assert_eq!(svg("<title><g/></title>"), "");
        // Outside foreign content nothing changes.
        assert_eq!(md("<title>a<!--b</title>x"), "Title: a<!--b\n\nx");
        assert_eq!(md("<style>a<b</style>x"), "x");
        assert_eq!(md("<svg></svg><style>a<!--b</style>x"), "x");
    }

    #[test]
    fn a_cdata_section_in_svg_or_math_ends_at_its_own_close() {
        for name in ["svg", "math"] {
            // Text with no `>` before the `]]>` reads the same either way (see below).
            let html = format!("a<{name}><![CDATA[x]]><![CDATA[y]]>{SENTINEL}</{name}>b");
            assert_eq!(md(&html), "ab", "<{name}>");
            // The first `>` does not end it, so `</svg>` inside it is text: the sentinel is not
            // shown, and what follows is not read (see below).
            let html = format!("a<{name}><![CDATA[></{name}>{SENTINEL}]]></{name}>b");
            assert_eq!(md(&html), "a", "<{name}>");
            // Unterminated: the rest of the page is inside it.
            let html = format!("a<{name}><![CDATA[x</{name}>{SENTINEL}");
            assert_eq!(md(&html), "a", "<{name}> unterminated");
        }
        // Inside a hidden element that holds an svg, too.
        assert_eq!(
            md(&format!(
                "a<div hidden><svg><![CDATA[></div>{SENTINEL}]]></svg></div>b"
            )),
            "a"
        );
        // Outside foreign content it is a bogus comment that ends at the first `>`.
        assert_eq!(md("a<![CDATA[x>y]]>b"), "ay]]>b");
        assert_eq!(md("a<div><![CDATA[x>y]]></div>b"), "a\n\ny]]>\n\nb");
    }

    #[test]
    fn a_cdata_section_with_a_gt_in_it_hides_the_rest_of_the_page_in_foreign_content() {
        // Where a browser has left `svg` (an HTML breakout tag such as `sup` or `code` pops the
        // foreign elements, and so does anything inside an integration point) `<![CDATA[` is a
        // bogus comment that ends at the first `>`, and what follows it is read as markup: the
        // `iframe` below is a start tag there, and the rest of the page is its text. The two
        // readings agree when no `>` comes before the `]]>`, and where one does the converter
        // cannot tell which a browser reads, so it stops: the page after it is hidden.
        for page in [
            "<svg><sup><![CDATA[><iframe>]]></svg>{S}",
            "<svg><ruby><![CDATA[><template>]]></svg>{S}",
            "<math><mi hidden><![CDATA[><x]]></mi></math>{S}",
            "<math><listing><![CDATA[><iframe>]]></listing></math>{S}",
            "<math><b><![CDATA[><script>]]></math>{S}",
            "<math><code hidden><![CDATA[><plaintext>]]></code></math>{S}",
            "<svg><foreignObject><div><![CDATA[><iframe>]]></div></foreignObject></svg>{S}",
        ] {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "", "{page}");
        }
        // Without a `>` before the `]]>` the sections are read as ever, in either world.
        assert_eq!(md("<svg><sup><![CDATA[x]]></sup></svg>after"), "after");
        assert_eq!(
            md("<svg><style><![CDATA[ .a{fill:red} ]]></style></svg>after"),
            "after"
        );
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
    fn a_hidden_title_is_dropped() {
        // `head` is dropped too, which must not let a title through that something else hides.
        let pages = [
            "<head><svg><title>{S}</title></svg></head>x",
            "<head><div hidden><title>{S}</title></div></head>x",
            "<head><template><title>{S}</title></template></head>x",
            "<head><span style=\"display:none\"><title>{S}</title></span></head>x",
            "<head><noscript><title>{S}</title></noscript></head>x",
            "<head><title hidden>{S}</title></head>x",
            "<head><title style=\"display:none\">{S}</title></head>x",
            "<head><title aria-hidden=\"true\">{S}</title></head>x",
            "<title hidden>{S}</title>x",
        ];
        for page in pages {
            assert_eq!(md(&page.replace("{S}", SENTINEL)), "x", "{page}");
        }
        // A hidden title takes no title's place: the next one that is shown is still the first.
        assert_eq!(
            md("<head><div hidden><title>S</title></div><title>T</title></head>x"),
            "Title: T\n\nx"
        );
        assert_eq!(
            md("<head><title hidden>S</title><title>T</title></head>x"),
            "Title: T\n\nx"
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
        // Every open entry is on exactly one name's chain, from `latest` down.
        let mut chained = 0;
        for &innermost in converter.latest.values() {
            let mut at = Some(innermost);
            while let Some(index) = at {
                chained += 1;
                at = converter.stack[index].below_same;
            }
        }
        assert_eq!(chained, converter.stack.len());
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
    fn a_five_megabyte_input_finishes_hidden_elements_and_raw_text() {
        // End tags that a hiding element refuses are paid for in one lookup each, however deep.
        finishes(
            "refused end tags under a deep stack",
            &format!(
                "{}<div hidden>{}",
                "<span>".repeat(300),
                "</span>".repeat(FIVE_MB / 7)
            ),
        );
        finishes(
            "end tags that close, inside a hidden element",
            &format!("<div hidden>{}", "<p>x</p><b>y</b>".repeat(FIVE_MB / 15)),
        );
        finishes(
            "nested hidden elements",
            &"<div hidden><span hidden>".repeat(FIVE_MB / 25),
        );
        // Text up to an end tag that never comes, and many short ones, for each way of reading it.
        let near_misses = "</scrip</xm</textare<!--<script ".repeat(FIVE_MB / 40);
        for name in [
            "textarea",
            "xmp",
            "plaintext",
            "iframe",
            "title",
            "script",
            "style",
        ] {
            finishes(name, &format!("<{name}>{near_misses}"));
            let page = format!("<{name}>x</{name}>").repeat(FIVE_MB / (4 * name.len() + 12));
            finishes(&format!("{name}, closed"), &page);
        }
    }

    #[test]
    fn a_five_megabyte_input_finishes_script_escapes_and_cdata() {
        finishes(
            "script escapes",
            &"<script><!--<script></script></script>".repeat(FIVE_MB / 38),
        );
        finishes(
            "script escape openers",
            &format!("<script>{}", "<!--<script>-->".repeat(FIVE_MB / 14)),
        );
        finishes(
            "script near misses",
            &format!("<script>{}", "<!--<scripts></scripts>".repeat(FIVE_MB / 23)),
        );
        finishes(
            "cdata",
            &format!("<svg>{}", "<![CDATA[x".repeat(FIVE_MB / 10)),
        );
        finishes(
            "cdata, closed",
            &format!("<svg>{}", "<![CDATA[x]]>".repeat(FIVE_MB / 13)),
        );
        finishes("cdata outside svg", &"<![CDATA[x>".repeat(FIVE_MB / 11));
    }

    #[test]
    fn a_five_megabyte_input_finishes_styles_and_links() {
        // One huge `style`, for each way of reading it.
        for unit in [
            "a:'/*';",
            "a:url(/*);",
            "/*",
            "\\6e ",
            "\\",
            "&sol;&ast;",
            "url(",
            "display:none !important;",
        ] {
            let style = unit.repeat(FIVE_MB / (2 * unit.len()));
            finishes(unit, &format!("<div style=\"{style}\">x</div>"));
        }
        // A link whose parentheses all grow to three bytes.
        finishes(
            "links of parentheses",
            &r#"<a href="http://x.test/)))))))))))))">t</a>"#.repeat(FIVE_MB / 45),
        );
    }

    #[test]
    fn the_list_of_formatting_elements_a_browser_would_make_again_is_bounded() {
        // 400 `<b>` popped by one `</div>` are 400 ghosts, and each `x</div><div>` after would
        // make them again and pop them again: a dozen bytes for hundreds of stack operations.
        let mut html = format!("<div>{}</div><div>", "<b>".repeat(400));
        html.push_str(&"x</div><div>".repeat(FIVE_MB / 100));
        finishes("ghost cycles", &html);
        let mut converter = Converter::new(usize::MAX, &resolve);
        converter.run(&html);
        assert!(converter.ghosts.len() <= MAX_GHOSTS);
        assert!(converter.stack.len() <= MAX_OPEN_ELEMENTS);
        // A form that opens when ghosts were lost is not ended: what a browser makes again is
        // not all there.
        let html = format!(
            "<div>{}</div><form hidden>x</form>after",
            "<b>".repeat(MAX_GHOSTS + 1)
        );
        assert_eq!(md(&html), "");
    }

    #[test]
    fn a_full_stack_does_not_stop_the_page_for_formatting_elements_that_cannot_be_made_again() {
        // Three formatting elements popped, ten blocks opened, and then text that a browser would
        // make the formatting elements again for: there is room for two. Where nothing hides it
        // is no reason to stop reading, and the converter does not.
        let html = format!(
            "{}<span><b><i><u>x</span>{}text<p>after</p>",
            "<div>".repeat(500),
            "<div>".repeat(10)
        );
        let out = md(&html);
        assert!(out.contains("text"), "{out:?}");
        assert!(out.ends_with("after"), "{out:?}");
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

    /// The pieces of a second soup, made of what R1 fix, 2026-10-02 reads: the elements that hide,
    /// the ones whose content is text, the end tags that must not end them, CDATA, the escapes of
    /// a script, and the characters a `style` is read through.
    const HIDDEN_SOUP: &[&str] = &[
        "<div hidden>",
        "</div>",
        "<span style=\"display:none\">",
        "</span>",
        "<p aria-hidden=true>",
        "</p>",
        "<template>",
        "</template>",
        "<svg>",
        "</svg>",
        "<math>",
        "</math>",
        "<object>",
        "</object>",
        "<select>",
        "</select>",
        "<head>",
        "</head>",
        "<body>",
        "</body>",
        "</html>",
        "<textarea>",
        "</textarea>",
        "<xmp>",
        "</xmp>",
        "<plaintext>",
        "<iframe>",
        "</iframe>",
        "<noembed>",
        "<noframes>",
        "<noscript>",
        "</noscript>",
        "<title>",
        "</title>",
        "<script>",
        "</script>",
        "<style>",
        "</style>",
        "<!--",
        "-->",
        "--!>",
        "<!--<script>",
        "<script><!--<script>",
        "<![CDATA[",
        "]]>",
        "<li>",
        "</li>",
        "<ul>",
        "</ul>",
        "<table>",
        "<tr>",
        "<td>",
        "</table>",
        "<a href=\"/x\">",
        "</a>",
        "<b>",
        "</b>",
        "<pre>",
        "</pre>",
        "<img alt=\"x\">",
        "<span hidden>",
        "<x-foo hidden>",
        "</x-foo>",
        "x",
        " ",
        "<",
        ">",
        "</",
        "/>",
        "&",
        "&amp;",
        "&colon;",
        "&#58;",
        "<div style=\"display&colon;none\">",
        "<div style=\"display:/**/none\">",
        "<div style=\"x:'/*';display:none;y:'*/'\">",
        "<div style=\"x:url(/*);display:none\">",
        "<div style=\"display:none ! important\">",
        "<div style=\"d\\69splay:\\6e one\">",
        "\\",
        "/*",
        "*/",
        "'",
        "\"",
        ";",
        ":",
        "!",
        "(",
        ")",
    ];

    #[test]
    fn random_markup_soup_around_hidden_and_raw_text_elements_keeps_its_invariants() {
        let mut rng = Rng(0xA5A5_5A5A_1234_5678);
        for round in 0..600 {
            let mut html = String::new();
            for _ in 0..1 + rng.below(250) {
                html.push_str(HIDDEN_SOUP[rng.below(HIDDEN_SOUP.len())]);
            }
            for budget in [0usize, 1, 9, 100, 4_000, 1_000_000] {
                let out = to_markdown(&html, budget, &resolve);
                assert!(out.text.len() <= budget, "round {round}, budget {budget}");
                let again = to_markdown(&html, budget, &resolve);
                assert_eq!((&again.text, again.truncated), (&out.text, out.truncated));
            }
            let mut converter = Converter::new(1_000_000, &resolve);
            converter.run(&html);
            // The links the stack keeps hold at every point, so they hold where the page ended:
            // `hide` counts the hiding entries, each entry knows the innermost one at or below it,
            // and each name's chain runs down through entries of that name only.
            let hiding = |open: &Open| matches!(open.role, Role::Hide | Role::Head);
            assert_eq!(
                converter.hide,
                converter.stack.iter().filter(|open| hiding(open)).count(),
                "round {round}: hide"
            );
            let mut innermost = None;
            for (index, open) in converter.stack.iter().enumerate() {
                if hiding(open) {
                    innermost = Some(index);
                }
                assert_eq!(open.hider, innermost, "round {round}: hider of {index}");
            }
            for (&key, &top) in &converter.latest {
                let mut at = Some(top);
                let mut above = converter.stack.len();
                while let Some(index) = at {
                    assert!(index < above, "round {round}: chain not descending");
                    assert_eq!(converter.stack[index].key, key, "round {round}: chain key");
                    above = index;
                    at = converter.stack[index].below_same;
                }
            }
            while !converter.stack.is_empty() {
                converter.pop_one();
            }
            assert!(converter.latest.is_empty(), "round {round}: name index");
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
            assert!(converter.latest.is_empty(), "round {round}: name index");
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
