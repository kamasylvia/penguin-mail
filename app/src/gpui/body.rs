//! The composer's body as GTK's text buffer holds it: the words the
//! writer sees, the styles over them, and the Markdown read back out.
//!
//! GTK keeps one buffer whose tags carry the styles and the kinds of its
//! lines, and writes the Markdown when something asks for it. This is the
//! same body for the GPUI composer: one line per block, the marker a list
//! line starts with written into the line — GTK draws no bullets of its
//! own, and a textarea has no way to draw one either — and runs carrying
//! the bold, the italics, the strikethrough, the code, the links and the
//! pictures. The textarea's decorations are drawn from those runs, and
//! every read out goes through [`RichBody`], so the Markdown that is
//! sent, saved, switched to and read back by GTK comes from one place.
//!
//! What a textarea can draw was measured against the kit's own limits: a
//! [`HighlightStyle`] carries a color, a weight, a style, an underline, a
//! strikethrough and a background, and the input element shapes a run of
//! text with those and nothing else (`gpui-base` 1.0,
//! `src/input/base/element.rs`; `FontSpan::font` in
//! `src/input/editor/display_map/text_wrapper.rs` overrides the weight
//! and the style only). It carries no family and no size, so a heading is
//! drawn heavy rather than large, and code reads as a tinted run rather
//! than as monospace. Those, and the indent GTK gives lists, quotes and
//! code, are the places the GPUI composer cannot look like GTK's;
//! pictures are inline tokens (`inline_tokens`), so the composer draws
//! the picture itself rather than only its alt words. `docs/gpui-gaps.md`
//! records what stays.

use std::ops::Range;

use gpui_kit::base::input::{InlineToken, InputContent, TextDecoration};
use gpui_kit::{
    FontStyle, FontWeight, HighlightStyle, Hsla, StrikethroughStyle, UnderlineStyle, px,
};

use crate::richtext::{Block, BlockKind, RichBody, Span, Style};

/// Where a bullet line's marker starts, as GTK's buffer writes it.
const BULLET: &str = "\u{2022} ";
/// The most leading blank lines a draft keeps when it opens, which a reply
/// and a forward carry to be written above the quote.
const ROOM: usize = 2;

/// The colors the styles are drawn in, read from the theme.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Ink {
    /// The words of code and of code blocks.
    pub code: Hsla,
    /// The fill behind them.
    pub code_fill: Hsla,
    pub link: Hsla,
    pub quote: Hsla,
}

/// A run of the body's text that carries a style, a link or a picture.
#[derive(Clone, Debug, PartialEq)]
struct Run {
    range: Range<usize>,
    style: Style,
    link: Option<String>,
    /// Where the picture comes from, when the run stands in for one: its
    /// words are the alt text that goes out with it.
    image: Option<String>,
}

/// One line as it is written: the kind it is, whether it sits in a block
/// quote, where it begins, and how many bytes of marker stand before its
/// words.
#[derive(Clone, Debug, PartialEq)]
struct Plan {
    bounds: Range<usize>,
    kind: BlockKind,
    /// Whether the line is quoted words, which a list or a heading under
    /// a quote still is. GTK's buffer can only say one kind per line and
    /// loses this; the body keeps it, so a nested quote comes back out
    /// the way it went in.
    quoted: bool,
    marker: usize,
}

impl Plan {
    /// Where the line's words start.
    fn words(&self) -> usize {
        self.bounds.start + self.marker
    }
}

/// What a line is stored as: its kind, and whether it is quoted words.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct LineKind {
    kind: BlockKind,
    quoted: bool,
}

/// One line's place in the Markdown the body writes: the line it lands
/// on, and the prefixes before its words on either side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Placed {
    md_line: usize,
    md_prefix: usize,
    vis_prefix: usize,
}

/// The last change the buffer made, as the words now stand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Splice {
    pub at: usize,
    /// How many bytes the change took out.
    pub removed: usize,
    /// How many bytes it put in.
    pub inserted: usize,
}

/// What Enter did to a list, once the newline is in the body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Entered {
    /// The line just opened is the list's next item, and starts with this
    /// marker.
    Starts(String),
    /// The line Enter left held no words: it steps out of its block, as
    /// GTK's Enter on an empty item, quote or code line does.
    Leaves { line: usize },
}

/// A style button with nothing selected: the style the writer meant the
/// words they type next to take, as GTK's editor keeps it.
#[derive(Clone, Debug, PartialEq)]
struct Pending {
    at: usize,
    style: Style,
    link: Option<String>,
}

/// The composer's body: the words, the kinds of its lines, the styles.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Body {
    text: String,
    /// One entry per line: a heading, a quote or a code line. A list line
    /// says so with its marker, as GTK's buffer says it, and every line
    /// that says nothing is a paragraph.
    kinds: Vec<LineKind>,
    runs: Vec<Run>,
    pending: Option<Pending>,
}

/// The style a style button turns on and off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Inline {
    Bold,
    Italic,
    Strike,
    Code,
}

impl Inline {
    fn has(self, style: &Style) -> bool {
        match self {
            Inline::Bold => style.bold,
            Inline::Italic => style.italic,
            Inline::Strike => style.strike,
            Inline::Code => style.code,
        }
    }

    fn set(self, style: &mut Style, on: bool) {
        match self {
            Inline::Bold => style.bold = on,
            Inline::Italic => style.italic = on,
            Inline::Strike => style.strike = on,
            Inline::Code => style.code = on,
        }
    }
}

impl Body {
    /// The body a draft opens as: its Markdown read into lines, with the
    /// blank lines a reply starts with kept, which Markdown drops.
    pub(super) fn from_markdown(markdown: &str) -> Body {
        let mut body = Body::from_rich(&RichBody::from_markdown(markdown));
        let room = markdown.chars().take_while(|c| *c == '\n').count().min(ROOM);
        if room > 0 {
            body.rewrite(0, 0, &"\n".repeat(room));
            for _ in 0..room {
                body.kinds.insert(0, LineKind::default());
            }
        }
        body
    }

    /// The body a draft opens as, with the caret where `at` stands in
    /// `markdown`.
    pub(super) fn from_markdown_at(markdown: &str, at: usize) -> (Body, usize) {
        let body = Body::from_markdown(markdown);
        let caret = body.body_offset(markdown, at);
        (body, caret)
    }

    /// The body a rich message opens as, its blocks written out as lines.
    pub(super) fn from_rich(rich: &RichBody) -> Body {
        let mut body = Body::default();
        let mut number = 0;
        for (ix, block) in rich.blocks.iter().enumerate() {
            if ix > 0 {
                body.text.push('\n');
            }
            body.kinds.push(LineKind {
                kind: match block.kind {
                    BlockKind::Heading(level) => BlockKind::Heading(level.clamp(1, 3)),
                    BlockKind::Quote => BlockKind::Quote,
                    BlockKind::Code => BlockKind::Code,
                    _ => BlockKind::Paragraph,
                },
                quoted: block.quoted || block.kind == BlockKind::Quote,
            });
            match block.kind {
                BlockKind::Bullet => {
                    number = 0;
                    body.text.push_str(BULLET);
                }
                BlockKind::Numbered => {
                    number += 1;
                    body.text.push_str(&format!("{number}. "));
                }
                _ => number = 0,
            }
            for span in &block.spans {
                if span.text.is_empty() {
                    continue;
                }
                let start = body.text.len();
                body.text.push_str(&span.text);
                body.runs.push(Run {
                    range: start..body.text.len(),
                    style: span.style,
                    link: span.link.clone(),
                    image: span.image.clone(),
                });
            }
        }
        body.runs = merged(std::mem::take(&mut body.runs));
        body
    }

    /// The words the writer sees, which the textarea holds.
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    /// The byte ranges of `self.text` a dictionary should judge: prose
    /// lines, without their list markers, inline code or pictures, as
    /// GTK's `prose_runs` leaves them out.
    pub(super) fn prose_ranges(&self) -> Vec<Range<usize>> {
        let mut excluded: Vec<Range<usize>> = self
            .runs
            .iter()
            .filter(|run| run.style.code || run.image.is_some())
            .map(|run| run.range.clone())
            .collect();
        excluded.sort_by_key(|range| range.start);
        let mut out = Vec::new();
        for plan in self.plans() {
            if matches!(plan.kind, BlockKind::Quote | BlockKind::Code) {
                continue;
            }
            let line = plan.words()..plan.bounds.end;
            let mut cursor = line.start;
            for ex in &excluded {
                if ex.end <= cursor || ex.start >= line.end {
                    continue;
                }
                let cut = ex.start.max(line.start).min(line.end);
                if cut > cursor {
                    out.push(cursor..cut);
                }
                cursor = cursor.max(ex.end.min(line.end));
                if cursor >= line.end {
                    break;
                }
            }
            if cursor < line.end {
                out.push(cursor..line.end);
            }
        }
        out
    }

    /// The body as the rich text it is, which is what the message is sent,
    /// saved and written as Markdown from.
    pub(super) fn to_rich(&self) -> RichBody {
        let mut blocks = Vec::with_capacity(self.kinds.len().max(1));
        for plan in self.plans() {
            let words = plan.words()..plan.bounds.end;
            let mut spans: Vec<Span> = Vec::new();
            let mut at = words.start;
            for run in self.runs.iter() {
                if run.range.end <= words.start || run.range.start >= words.end {
                    continue;
                }
                let start = run.range.start.max(words.start);
                let end = run.range.end.min(words.end);
                if at < start {
                    push_span(&mut spans, &self.text[at..start], Style::default());
                }
                push_run(&mut spans, &self.text[start..end], run);
                at = end;
            }
            if at < words.end {
                push_span(&mut spans, &self.text[at..words.end], Style::default());
            }
            let mut block = Block::new(plan.kind, spans);
            block.quoted = plan.quoted || plan.kind == BlockKind::Quote;
            blocks.push(block);
        }
        RichBody { blocks }
    }

    /// The body as Markdown, for the message, the draft and the switch.
    pub(super) fn to_markdown(&self) -> String {
        self.to_rich().to_markdown()
    }

    /// The Markdown this body writes, and where `at` stands in it.
    pub(super) fn markdown_at(&self, at: usize) -> (String, usize) {
        let markdown = self.to_markdown();
        let offset = self.markdown_offset(&markdown, at);
        (markdown, offset)
    }

    /// The decorations the textarea draws for this body.
    pub(super) fn decorations(&self, ink: &Ink) -> Vec<TextDecoration> {
        let mut out = Vec::with_capacity(self.runs.len() + self.kinds.len());
        for plan in self.plans() {
            let line = plan.bounds.clone();
            let mut style = HighlightStyle::default();
            if plan.quoted || plan.kind == BlockKind::Quote {
                style.color = Some(ink.quote);
                style.font_style = Some(FontStyle::Italic);
            }
            match plan.kind {
                BlockKind::Heading(_) => style.font_weight = Some(FontWeight::EXTRA_BOLD),
                BlockKind::Code => {
                    style.color = Some(ink.code);
                    style.background_color = Some(ink.code_fill);
                }
                _ => {}
            }
            if style == HighlightStyle::default() {
                continue;
            }
            out.push(TextDecoration::new(line, style));
        }
        for run in &self.runs {
            let mut style = HighlightStyle::default();
            if run.style.bold {
                style.font_weight = Some(FontWeight::BOLD);
            }
            if run.style.italic {
                style.font_style = Some(FontStyle::Italic);
            }
            if run.style.strike {
                style.strikethrough = Some(StrikethroughStyle {
                    thickness: px(1.),
                    color: None,
                });
            }
            if run.style.code {
                style.color = Some(ink.code);
                style.background_color = Some(ink.code_fill);
            }
            if run.link.is_some() {
                style.color = Some(ink.link);
                style.underline = Some(UnderlineStyle {
                    thickness: px(1.),
                    color: Some(ink.link),
                    wavy: false,
                });
            }
            if style == HighlightStyle::default() {
                continue;
            }
            out.push(TextDecoration::new(run.range.clone(), style));
        }
        out
    }

    /// The body as input content with each picture an atomic inline
    /// token, so the textarea can draw the picture itself. `None` when
    /// the body holds no picture, which leaves the textarea's own text
    /// alone.
    pub(super) fn inline_tokens(&self) -> Option<InputContent> {
        if !self.runs.iter().any(|run| run.image.is_some()) {
            return None;
        }
        let mut content = InputContent::new(self.text.clone());
        for run in &self.runs {
            let Some(source) = run.image.as_deref() else {
                continue;
            };
            let Some(words) = self.text.get(run.range.clone()) else {
                continue;
            };
            if words.is_empty() {
                continue;
            }
            let token = InlineToken::new(source.to_string(), words.to_string());
            if let Ok(next) = content.clone().with_token(run.range.clone(), token) {
                content = next;
            }
        }
        Some(content)
    }

    /// The style the writer's words take at `at`, and the link they sit
    /// in: the character before, or the one after at the start of a line,
    /// as GTK's `style_before` reads the tags.
    pub(super) fn style_at(&self, at: usize) -> (Style, Option<String>) {
        let at = at.min(self.text.len());
        let probe = if at == 0 || self.text[..at].ends_with('\n') {
            at
        } else {
            self.text[..at]
                .char_indices()
                .next_back()
                .map_or(0, |(ix, _)| ix)
        };
        match self
            .runs
            .iter()
            .find(|run| run.range.start <= probe && probe < run.range.end)
        {
            Some(run) => (run.style, run.link.clone()),
            None => (Style::default(), None),
        }
    }

    /// Turns `which` on or off over `range`; with nothing selected it
    /// waits for the words typed next, as GTK's style buttons do.
    pub(super) fn toggle(&mut self, which: Inline, range: Range<usize>) {
        let end = range.end.min(self.text.len());
        let start = range.start.min(end);
        if start == end {
            let (style, link) = self.style_at(start);
            let mut chosen = style;
            which.set(&mut chosen, !which.has(&style));
            self.pending = Some(Pending {
                at: start,
                style: chosen,
                link,
            });
            return;
        }
        self.pending = None;
        let on = !self.whole_range_has(start..end, which);
        self.paint(start..end, &move |run: &mut Run| which.set(&mut run.style, on));
    }

    /// Links the words `range` to `url`, or the words typed next when
    /// nothing is selected. `words` replaces the words when the writer
    /// changed them in the dialog.
    pub(super) fn link(&mut self, range: Range<usize>, words: &str, url: &str) {
        let end = range.end.min(self.text.len());
        let start = range.start.min(end);
        if start == end {
            let (style, _) = self.style_at(start);
            self.pending = Some(Pending {
                at: start,
                style,
                link: Some(url.to_string()),
            });
            return;
        }
        self.pending = None;
        if words != &self.text[start..end] {
            self.rewrite(start, end - start, words);
        }
        let address = url.to_string();
        self.paint(start..start + words.len(), &move |run: &mut Run| {
            run.link = Some(address.clone());
        });
    }

    /// Makes the lines `range` touches a list, a quote or plain text. A
    /// list or a quote turns back into a paragraph when those lines are
    /// already one, as GTK's buttons do. Returns the selection, moved by
    /// the markers, when the words had to move for it.
    pub(super) fn set_block(&mut self, range: Range<usize>, kind: BlockKind) -> Option<Range<usize>> {
        self.pending = None;
        let touched = self.lines_touched(&range);
        let same = (touched.start..touched.end).all(|line| self.kind_at(line) == kind);
        let toggles = matches!(
            kind,
            BlockKind::Bullet | BlockKind::Numbered | BlockKind::Quote
        );
        let wanted = match toggles && same {
            true => BlockKind::Paragraph,
            false => kind,
        };
        self.lay_out(wanted, touched, range)
    }

    /// Takes every style off `range`, or off the whole body when nothing
    /// is selected, and makes its lines plain paragraphs.
    pub(super) fn clear(&mut self, range: Range<usize>) -> Option<Range<usize>> {
        self.pending = None;
        let words = match range.is_empty() {
            true => 0..self.text.len(),
            false => range.clone(),
        };
        self.unpaint(words);
        let touched = self.lines_touched(&range);
        self.lay_out(BlockKind::Paragraph, touched, range)
    }

    /// Takes the buffer's words in, with the styles and the kinds of the
    /// lines following what changed. `None` when the body already held
    /// these words, which is how a change the shell made itself reads.
    pub(super) fn resync(&mut self, text: &str, caret: usize) -> Option<Splice> {
        if text == self.text {
            return None;
        }
        let (prefix, suffix) = common_ends(&self.text, text);
        let removed = self.text.len() - suffix - prefix;
        let inserted = text.len() - suffix - prefix;
        let removed_text = self.text[prefix..prefix + removed].to_string();
        let inserted_text = text[prefix..prefix + inserted].to_string();
        // What the words typed here look like: the style the writer chose,
        // else the one the character before them carries, as GTK's typing
        // style does.
        let (style, link) = self.style_at(prefix);
        let (style, link) = match self.pending.take() {
            Some(pending) if pending.at == prefix => (pending.style, pending.link),
            _ => (style, link),
        };
        // An Enter is the one change the two texts cannot place: the
        // newline it adds reads the same as the newlines beside it, so the
        // caret says which line it left.
        let entering =
            removed == 0 && inserted == 1 && text.get(prefix..prefix + 1) == Some("\n");
        let first = match entering {
            true => self.line_of(caret.saturating_sub(1)),
            false => self.line_of(prefix),
        };
        // The line the change begins on keeps the kind of the text its
        // first character came from: its own, unless the change took the
        // whole line and joined it to the line it ends in.
        let last = match entering {
            true => first,
            false => self.line_of(prefix + removed),
        };
        let keep = match last > first && prefix == self.line_start(first) {
            true => self.line_kind_at(last),
            false => self.line_kind_at(first),
        };
        // An Enter on a line with no words steps out of the block, so the
        // line it opens starts plain, as GTK's empty item, quote or code
        // line does.
        let leaving = entering
            && self
                .plan_at(first)
                .is_some_and(|plan| self.text[plan.words()..plan.bounds.end].trim().is_empty());
        let inherit = match leaving {
            true => LineKind::default(),
            false => LineKind {
                kind: match keep.kind {
                    BlockKind::Quote => BlockKind::Quote,
                    BlockKind::Code => BlockKind::Code,
                    _ => BlockKind::Paragraph,
                },
                quoted: keep.quoted,
            },
        };
        let removed_lines = removed_text.matches('\n').count();
        let added_lines = inserted_text.matches('\n').count();
        self.rewrite(prefix, removed, &inserted_text);
        if inserted > 0 {
            self.paint(prefix..prefix + inserted, &move |run: &mut Run| {
                run.style = style;
                run.link = link.clone();
            });
        }
        // The lines, from the one the change began on: the ones it took
        // out go, and the ones it opened take the kind that carries on.
        self.kinds
            .resize(self.kinds.len().max(first + 1), LineKind::default());
        let tail = match first + 1 < self.kinds.len() {
            true => self.kinds.split_off(first + 1),
            false => Vec::new(),
        };
        self.kinds[first] = keep;
        for _ in 0..added_lines {
            self.kinds.push(inherit);
        }
        self.kinds.extend(tail.into_iter().skip(removed_lines));
        let lines = self.line_count();
        self.kinds.resize(lines, LineKind::default());
        Some(Splice {
            at: prefix,
            removed,
            inserted,
        })
    }

    /// What Enter did to the list the writer was in, once the newline is
    /// in the body: the marker the line it opened takes, or the marker the
    /// line it left loses. The caret, just past the newline, says which
    /// line that was.
    pub(super) fn entered(&self, splice: Splice, caret: usize) -> Option<Entered> {
        if splice.inserted != 1 || self.text.get(splice.at..splice.at + 1) != Some("\n") {
            return None;
        }
        let caret = caret.min(self.text.len());
        if caret == 0 || !self.text[..caret].ends_with('\n') {
            return None;
        }
        let line = self.line_of(caret - 1);
        let left = self.plan_at(line)?;
        let empty = self.text[left.words()..left.bounds.end].trim().is_empty();
        if empty && matches!(
            left.kind,
            BlockKind::Bullet | BlockKind::Numbered | BlockKind::Quote | BlockKind::Code
        ) {
            return Some(Entered::Leaves { line });
        }
        match left.kind {
            BlockKind::Bullet => Some(Entered::Starts(BULLET.to_string())),
            BlockKind::Numbered => {
                let next = numbered(&self.text[left.bounds.clone()]).unwrap_or(0) + 1;
                Some(Entered::Starts(format!("{next}. ")))
            }
            _ => None,
        }
    }

    /// Steps the line the writer left out of its block, as GTK's Enter on
    /// an empty item, quote or code line does: its marker goes and it
    /// becomes a plain paragraph. Returns the selection, moved by the
    /// marker, when anything changed.
    pub(super) fn leave(&mut self, line: usize, selection: Range<usize>) -> Option<Range<usize>> {
        let plan = self.plan_at(line)?;
        if !self.text[plan.words()..plan.bounds.end].trim().is_empty() {
            return None;
        }
        if plan.kind == BlockKind::Paragraph && plan.marker == 0 && !plan.quoted {
            return None;
        }
        let marker = plan.bounds.start..plan.words();
        if !marker.is_empty() {
            self.rewrite(marker.start, marker.len(), "");
        }
        if line < self.kinds.len() {
            self.kinds[line] = LineKind::default();
        }
        // The caret sits on the line Enter opened, past whatever the
        // marker took with it.
        let moved = |at: usize| match at <= marker.start {
            true => at,
            false if at < marker.end => marker.start,
            false => at - marker.len(),
        };
        Some(moved(selection.start)..moved(selection.end.max(selection.start)))
    }

    /// Puts a picture's alt words at `at`, standing for the picture at
    /// `src`. Returns the range the words take.
    pub(super) fn picture(&mut self, at: usize, alt: &str, src: &str) -> Range<usize> {
        let at = at.min(self.text.len());
        self.pending = None;
        // A gap keeps the picture off the words it lands after, as a
        // picture dropped into a line sits between words.
        let gap = match self.text[..at].chars().next_back() {
            Some(' ' | '\n') | None => "",
            Some(_) => " ",
        };
        self.rewrite(at, 0, &format!("{gap}{alt}"));
        let start = at + gap.len();
        let source = src.to_string();
        self.paint(start..start + alt.len(), &move |run: &mut Run| {
            run.image = Some(source.clone());
        });
        start..start + alt.len()
    }

    /// The line `at` stands on.
    pub(super) fn line_of(&self, at: usize) -> usize {
        self.text[..at.min(self.text.len())].matches('\n').count()
    }

    /// The first byte of line `line`.
    fn line_start(&self, line: usize) -> usize {
        self.plans()
            .nth(line)
            .map_or(self.text.len(), |plan| plan.bounds.start)
    }

    /// The lines `range` touches, as GTK counts the lines the cursor is on.
    fn lines_touched(&self, range: &Range<usize>) -> Range<usize> {
        let first = self.line_of(range.start);
        let last = self.line_of(range.end.max(range.start));
        first..last + 1
    }

    /// The lines in order, each as it is written.
    fn plans(&self) -> Plans<'_> {
        Plans {
            body: self,
            at: 0,
            line: 0,
            number: 0,
        }
    }

    /// The plan of one line.
    fn plan_at(&self, line: usize) -> Option<Plan> {
        self.plans().nth(line)
    }

    /// The kind of one line, as the body writes it.
    fn kind_at(&self, line: usize) -> BlockKind {
        self.plan_at(line)
            .map_or(BlockKind::Paragraph, |plan| plan.kind)
    }

    /// What one line is stored as, before its marker is read.
    fn line_kind_at(&self, line: usize) -> LineKind {
        self.kinds.get(line).copied().unwrap_or_default()
    }

    /// Makes the lines `touched` the `wanted` kind, writing or taking
    /// away their markers, and returns the selection moved by that.
    fn lay_out(
        &mut self,
        wanted: BlockKind,
        touched: Range<usize>,
        selection: Range<usize>,
    ) -> Option<Range<usize>> {
        let mut changes: Vec<(usize, usize, String)> = Vec::new();
        let mut relabelled = false;
        let mut number = 0;
        for line in touched.clone() {
            let Some(plan) = self.plan_at(line) else {
                continue;
            };
            relabelled |= plan.kind != wanted;
            let marker = match wanted {
                BlockKind::Bullet => {
                    number = 0;
                    BULLET.to_string()
                }
                BlockKind::Numbered => {
                    number += 1;
                    format!("{number}. ")
                }
                _ => {
                    number = 0;
                    String::new()
                }
            };
            if marker != self.text[plan.bounds.start..plan.words()] {
                changes.push((plan.bounds.start, plan.marker, marker));
            }
        }
        if changes.is_empty() && !relabelled {
            return None;
        }
        // The markers go in or out from the bottom up, so the offsets of
        // the lines above them stay where they were read.
        for (start, old, marker) in changes.iter().rev() {
            self.rewrite(*start, *old, marker);
        }
        // The kinds stay one per line, since a marker holds no newline. A
        // list's lines keep nothing here: their markers say what they are.
        // A quote keeps its flag, which says the words are somebody else's.
        for line in touched {
            if line < self.kinds.len() {
                let quoted = self.kinds[line].quoted;
                self.kinds[line] = LineKind {
                    kind: match wanted {
                        BlockKind::Bullet | BlockKind::Numbered => BlockKind::Paragraph,
                        other => other,
                    },
                    quoted,
                };
            }
        }
        let start = moved_by_markers(selection.start, &changes);
        let end = moved_by_markers(selection.end, &changes).max(start);
        Some(start..end)
    }

    /// Replaces `removed` bytes at `at` with `inserted`, moving the runs
    /// with the words they sat on.
    fn rewrite(&mut self, at: usize, removed: usize, inserted: &str) {
        self.text.replace_range(at..at + removed, inserted);
        let runs = std::mem::take(&mut self.runs);
        self.runs = merged(
            runs.into_iter()
                .map(|run| Run {
                    range: moved(&run.range, at, removed, inserted.len()),
                    ..run
                })
                .collect(),
        );
    }

    /// How many lines the words hold.
    fn line_count(&self) -> usize {
        self.text.matches('\n').count() + 1
    }

    /// Every byte of the text as one run, the gaps between the styles
    /// plain, so a change can be made to a piece of one without losing
    /// the neighbours it shares a run with.
    fn segments(&self) -> Vec<Run> {
        let mut out = Vec::with_capacity(self.runs.len() * 2 + 1);
        let mut at = 0;
        for run in &self.runs {
            if at < run.range.start {
                out.push(plain(at..run.range.start));
            }
            out.push(run.clone());
            at = run.range.end;
        }
        if at < self.text.len() {
            out.push(plain(at..self.text.len()));
        }
        out
    }

    /// Changes the runs over `range` with `apply`, splitting them at its
    /// edges so the words outside keep what they had.
    fn paint(&mut self, range: Range<usize>, apply: &dyn Fn(&mut Run)) {
        let end = range.end.min(self.text.len());
        let start = range.start.min(end);
        if start == end {
            return;
        }
        let mut out: Vec<Run> = Vec::with_capacity(self.runs.len() + 2);
        for segment in self.segments() {
            if segment.range.end <= start || segment.range.start >= end {
                out.push(segment);
                continue;
            }
            if segment.range.start < start {
                out.push(Run {
                    range: segment.range.start..start,
                    ..segment.clone()
                });
            }
            let mut middle = Run {
                range: segment.range.start.max(start)..segment.range.end.min(end),
                ..segment.clone()
            };
            apply(&mut middle);
            out.push(middle);
            if segment.range.end > end {
                out.push(Run {
                    range: end..segment.range.end,
                    ..segment
                });
            }
        }
        self.runs = merged(out);
    }

    /// Takes every style off `range`, keeping what the words outside it
    /// carry.
    fn unpaint(&mut self, range: Range<usize>) {
        let end = range.end.min(self.text.len());
        let start = range.start.min(end);
        if start == end {
            return;
        }
        let mut out: Vec<Run> = Vec::with_capacity(self.runs.len() + 2);
        for run in std::mem::take(&mut self.runs) {
            if run.range.end <= start || run.range.start >= end {
                out.push(run);
                continue;
            }
            if run.range.start < start {
                out.push(Run {
                    range: run.range.start..start,
                    ..run.clone()
                });
            }
            if run.range.end > end {
                out.push(Run {
                    range: end..run.range.end,
                    ..run
                });
            }
        }
        self.runs = merged(out);
    }

    /// Whether every byte of `range` carries `which`.
    fn whole_range_has(&self, range: Range<usize>, which: Inline) -> bool {
        let mut at = range.start;
        for run in self.runs.iter() {
            if run.range.end <= range.start || run.range.start >= range.end {
                continue;
            }
            if run.range.start > at || !which.has(&run.style) {
                return false;
            }
            at = run.range.end.min(range.end);
        }
        at >= range.end
    }

    /// Where each line stands in the Markdown this body writes.
    fn place(&self) -> Vec<Placed> {
        let mut out = Vec::new();
        let mut md_line = 0;
        let mut fenced = false;
        let mut number = 0;
        for plan in self.plans() {
            match plan.kind {
                BlockKind::Code if !fenced => {
                    md_line += 1;
                    fenced = true;
                }
                BlockKind::Code => {}
                _ if fenced => {
                    md_line += 1;
                    fenced = false;
                }
                _ => {}
            }
            let md_prefix = match plan.kind {
                BlockKind::Heading(level) => {
                    number = 0;
                    level.clamp(1, 3) as usize + 1
                }
                BlockKind::Bullet => {
                    number = 0;
                    2
                }
                BlockKind::Numbered => {
                    number += 1;
                    number.to_string().len() + 2
                }
                BlockKind::Quote => {
                    number = 0;
                    2
                }
                _ => {
                    number = 0;
                    0
                }
            };
            out.push(Placed {
                md_line,
                md_prefix,
                vis_prefix: plan.marker,
            });
            md_line += 1;
        }
        out
    }

    /// Where `at` stands in the `markdown` this body writes.
    fn markdown_offset(&self, markdown: &str, at: usize) -> usize {
        let place = self.place();
        let line = self.line_of(at);
        let Some(placed) = place.get(line) else {
            return markdown.len();
        };
        let column = at.min(self.text.len()) - self.line_start(line);
        let starts = line_starts(markdown);
        let start = starts.get(placed.md_line).copied().unwrap_or(markdown.len());
        let end = line_end(markdown, &starts, placed.md_line);
        let column = match column <= placed.vis_prefix {
            true => placed.md_prefix,
            false => placed.md_prefix + (column - placed.vis_prefix),
        };
        (start + column).min(end)
    }

    /// Where `at` stands in `markdown` in these words, which were read
    /// from that Markdown.
    pub(super) fn body_offset(&self, markdown: &str, at: usize) -> usize {
        let place = self.place();
        let starts = line_starts(markdown);
        let (md_line, md_column) = at_line(markdown, &starts, at);
        let Some((ix, placed)) = place
            .iter()
            .enumerate()
            .find(|(_, placed)| placed.md_line >= md_line)
        else {
            return self.text.len();
        };
        let Some(plan) = self.plan_at(ix) else {
            return self.text.len();
        };
        if placed.md_line > md_line || md_column <= placed.md_prefix {
            return plan.bounds.start;
        }
        let column = placed.vis_prefix + (md_column - placed.md_prefix);
        (plan.bounds.start + column).min(plan.bounds.end)
    }

    /// Where a caret in `old` stands in `new`, which holds `old`'s lines
    /// with the marks their loose Markdown spelled taken out. The words
    /// keep their place: the caret moves back by what the lines before it
    /// lost, and a line the conversion rewrote takes it to its first
    /// word, since the marks it removed sat between the words it kept.
    pub(super) fn moved(old: &Body, new: &Body, caret: usize) -> usize {
        let caret = caret.min(old.text.len());
        let line = old.line_of(caret);
        let mut start = 0;
        for index in 0..line {
            let Some(after) = new.plan_at(index) else {
                return new.text.len();
            };
            start = after.bounds.end + 1;
        }
        let (Some(before), Some(after)) = (old.plan_at(line), new.plan_at(line)) else {
            return new.text.len();
        };
        let column = match before.bounds.len() != after.bounds.len() {
            true => after.marker,
            false => (caret - old.line_start(line)).min(after.bounds.len()),
        };
        (start + column).min(new.text.len())
    }
}

/// The plans of a body's lines, in order, numbering the lists as they go.
struct Plans<'a> {
    body: &'a Body,
    at: usize,
    line: usize,
    /// The number the last numbered line took, so a marker that does not
    /// follow on is a paragraph's words rather than a list item.
    number: usize,
}

impl Iterator for Plans<'_> {
    type Item = Plan;

    fn next(&mut self) -> Option<Plan> {
        if self.at > self.body.text.len() {
            return None;
        }
        let start = self.at;
        let end = self.body.text[start..]
            .find('\n')
            .map_or(self.body.text.len(), |at| start + at);
        self.at = end + 1;
        let line = self.line;
        self.line += 1;
        let words = &self.body.text[start..end];
        let stored = self.body.line_kind_at(line);
        let (kind, marker) = if words.starts_with(BULLET) {
            self.number = 0;
            (BlockKind::Bullet, BULLET.len())
        } else if numbered(words) == Some(self.number + 1) {
            self.number += 1;
            let marker = words.chars().take_while(char::is_ascii_digit).count() + 2;
            (BlockKind::Numbered, marker)
        } else {
            self.number = 0;
            (stored.kind, 0)
        };
        Some(Plan {
            bounds: start..end,
            quoted: stored.quoted || kind == BlockKind::Quote,
            kind,
            marker,
        })
    }
}

/// The number a numbered line's marker holds, when it starts with one.
fn numbered(line: &str) -> Option<usize> {
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 || !line[digits..].starts_with(". ") {
        return None;
    }
    line[..digits].parse().ok()
}

/// A run of text with nothing on it.
fn plain(range: Range<usize>) -> Run {
    Run {
        range,
        style: Style::default(),
        link: None,
        image: None,
    }
}

/// The bytes at either end the two texts share, on character boundaries.
fn common_ends(old: &str, new: &str) -> (usize, usize) {
    let mut prefix = 0;
    for ((ix, a), b) in old.char_indices().zip(new.chars()) {
        if a != b {
            break;
        }
        prefix = ix + a.len_utf8();
    }
    let mut suffix = 0;
    for (a, b) in old[prefix..]
        .chars()
        .rev()
        .zip(new[prefix..].chars().rev())
    {
        if a != b {
            break;
        }
        suffix += a.len_utf8();
    }
    (prefix, suffix)
}

/// Where `range` stands after `removed` bytes at `at` became `inserted`
/// bytes. Text put in at an edge stays outside the range; text put inside
/// it joins it.
fn moved(range: &Range<usize>, at: usize, removed: usize, inserted: usize) -> Range<usize> {
    let end = at + removed;
    let delta = inserted as isize - removed as isize;
    let shift = |offset: usize| offset.saturating_add_signed(delta);
    if range.end <= at {
        return range.clone();
    }
    if range.start >= end {
        return shift(range.start)..shift(range.end);
    }
    let start = range.start.min(at);
    let stop = match range.end >= end {
        true => shift(range.end),
        false => at + inserted,
    };
    start..stop.max(start)
}

/// Where `offset` stands after the markers before it were written or
/// taken away, as `lay_out` counted them: `(line start, bytes before
/// the change, the marker now)`.
fn moved_by_markers(offset: usize, markers: &[(usize, usize, String)]) -> usize {
    let mut moved = offset;
    for (start, old, marker) in markers {
        if offset < *start {
            break;
        }
        if offset < start + old {
            // A caret inside a marker stays on the line it marks.
            return start + marker.len().min(offset - start);
        }
        moved = moved.saturating_add_signed(marker.len() as isize - *old as isize);
    }
    moved
}

/// The first byte of every line.
fn line_starts(text: &str) -> Vec<usize> {
    let mut out = vec![0];
    for (at, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            out.push(at + 1);
        }
    }
    out
}

/// The end of line `line`, without its newline.
fn line_end(text: &str, starts: &[usize], line: usize) -> usize {
    starts
        .get(line + 1)
        .map_or(text.len(), |next| next.saturating_sub(1))
}

/// The line and column `at` stands on.
fn at_line(text: &str, starts: &[usize], at: usize) -> (usize, usize) {
    let at = at.min(text.len());
    let line = starts.partition_point(|start| *start <= at).saturating_sub(1);
    (line, at - starts[line])
}

/// `runs` with the plain ones gone, the neighbours that say the same
/// thing joined, and any crossing cut where the later run begins.
fn merged(runs: Vec<Run>) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::with_capacity(runs.len());
    for run in runs {
        // A run with nothing on it says what the gaps between runs say.
        if run.range.is_empty()
            || (run.style == Style::default() && run.link.is_none() && run.image.is_none())
        {
            continue;
        }
        match out.last_mut() {
            Some(last)
                if last.range.end == run.range.start
                    && last.style == run.style
                    && last.link == run.link
                    && last.image == run.image =>
            {
                last.range.end = run.range.end;
            }
            _ => out.push(run),
        }
    }
    out.sort_by_key(|run| run.range.start);
    let mut kept: Vec<Run> = Vec::with_capacity(out.len());
    for run in out {
        while let Some(last) = kept.last_mut() {
            if last.range.end <= run.range.start {
                break;
            }
            if last.range.start < run.range.start {
                last.range.end = run.range.start;
                break;
            }
            kept.pop();
        }
        kept.push(run);
    }
    kept
}

/// Adds `text` with nothing on it to the end of `spans`.
fn push_span(spans: &mut Vec<Span>, text: &str, style: Style) {
    if text.is_empty() {
        return;
    }
    match spans.last_mut() {
        Some(last) if last.style == style && last.link.is_none() && last.image.is_none() => {
            last.text.push_str(text);
        }
        _ => spans.push(Span {
            text: text.to_string(),
            style,
            link: None,
            image: None,
        }),
    }
}

/// Adds the words of `run` to the end of `spans`.
fn push_run(spans: &mut Vec<Span>, text: &str, run: &Run) {
    if text.is_empty() {
        return;
    }
    match spans.last_mut() {
        Some(last)
            if last.style == run.style
                && last.link == run.link
                && last.image == run.image
                && run.image.is_none() =>
        {
            last.text.push_str(text);
        }
        _ => spans.push(Span {
            text: text.to_string(),
            style: run.style,
            link: run.link.clone(),
            image: run.image.clone(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(markdown: &str) -> Body {
        Body::from_markdown(markdown)
    }

    fn kinds(body: &Body) -> Vec<BlockKind> {
        body.plans().map(|plan| plan.kind).collect()
    }

    #[test]
    fn prose_ranges_skip_quotes_code_markers_and_pictures() {
        let rich = body(
            "# Title\n\nSome **bold** and `code`.\n\n- item\n\n> quoted\n\n```\nlet x = 1;\n```",
        );
        let kept: Vec<&str> = rich
            .prose_ranges()
            .iter()
            .map(|range| &rich.text()[range.clone()])
            .collect();
        assert!(kept.iter().any(|text| text.contains("Title")));
        assert!(kept.iter().any(|text| text.contains("item")));
        assert!(kept.iter().all(|text| !text.contains("quoted")));
        assert!(kept.iter().all(|text| !text.contains("let x")));
        assert!(kept.iter().all(|text| !text.contains("code")));
        assert!(kept.iter().all(|text| !text.contains('\u{2022}')));
        let pictured = body("See ![Logo](cid:x) now");
        let kept: Vec<&str> = pictured
            .prose_ranges()
            .iter()
            .map(|range| &pictured.text()[range.clone()])
            .collect();
        assert!(kept.iter().all(|text| !text.contains("Logo")));
    }

    #[test]
    fn a_markdown_body_lands_as_words_with_markers_and_runs() {
        let body = body(
            "# Title\n\nSome **bold**, *it* and `code`.\n\n- one\n- two\n\n1. first\n2. second\n\n> said\n\n```\nlet x = 1;\n```",
        );
        assert_eq!(
            body.text(),
            "Title\n\nSome bold, it and code.\n\n\u{2022} one\n\u{2022} two\n\n1. first\n2. second\n\nsaid\n\nlet x = 1;"
        );
        assert_eq!(
            kinds(&body),
            [
                BlockKind::Heading(1),
                BlockKind::Paragraph,
                BlockKind::Paragraph,
                BlockKind::Paragraph,
                BlockKind::Bullet,
                BlockKind::Bullet,
                BlockKind::Paragraph,
                BlockKind::Numbered,
                BlockKind::Numbered,
                BlockKind::Paragraph,
                BlockKind::Quote,
                BlockKind::Paragraph,
                BlockKind::Code,
            ]
        );
        let bold = body.runs.iter().find(|run| run.style.bold).unwrap();
        assert_eq!(&body.text()[bold.range.clone()], "bold");
        let code = body.runs.iter().find(|run| run.style.code).unwrap();
        assert_eq!(&body.text()[code.range.clone()], "code");
    }

    #[test]
    fn the_markdown_read_back_is_the_markdown_gtk_writes() {
        for markdown in [
            "# Title\n\nSome **bold** and a [link](https://example.com).\n\n- one\n- two",
            "1. first\n2. second\n\n> said",
            "```\nlet x = 1;\n```",
            "plain\n\n\nwords",
            "**one** *two* ~~three~~ `four`",
        ] {
            let rich = RichBody::from_markdown(markdown);
            assert_eq!(
                Body::from_rich(&rich).to_markdown(),
                rich.to_markdown(),
                "{markdown:?}"
            );
        }
    }

    #[test]
    fn a_reply_keeps_the_blank_lines_it_starts_with() {
        let body = body("\n\n> quoted");
        assert_eq!(body.text(), "\n\nquoted");
        assert_eq!(
            kinds(&body),
            [
                BlockKind::Paragraph,
                BlockKind::Paragraph,
                BlockKind::Quote
            ]
        );
        assert_eq!(body.to_markdown(), "\n\n> quoted");
    }

    #[test]
    fn the_body_comes_back_as_it_went_in() {
        for markdown in [
            "Some **bold** words.",
            "# Heading\n\n- one\n- two\n\n> quoted\n\n1. first",
            "```\ncode here\n```",
        ] {
            let body = body(markdown);
            assert_eq!(body.to_markdown(), RichBody::from_markdown(markdown).to_markdown());
        }
    }

    #[test]
    fn typing_inside_a_bold_run_keeps_it_bold() {
        let mut body = body("a **bold** z");
        let typed = "a **b*x*old** z".replace('*', "");
        body.resync(&typed, typed.len());
        let bold = body.runs.iter().find(|run| run.style.bold).unwrap();
        assert_eq!(&body.text()[bold.range.clone()], "bxold");
        assert_eq!(body.to_markdown(), "a **bxold** z");
    }

    #[test]
    fn typing_at_the_end_of_a_bold_run_takes_its_style() {
        let mut body = body("**bold** then");
        body.resync("boldx then", "boldx then".len());
        assert_eq!(
            body.to_markdown(),
            "**boldx** then",
            "the words typed after a bold run are bold, as GTK's typing style makes them"
        );
    }

    #[test]
    fn deleting_a_bold_run_takes_its_words_and_nothing_else() {
        let mut body = body("a **bold** z");
        body.resync("a  z", "a  z".len());
        assert_eq!(body.text(), "a  z");
        assert!(body.runs.is_empty(), "the style went with its words");
        assert_eq!(body.to_markdown(), "a  z");
    }

    #[test]
    fn the_same_words_again_change_nothing() {
        let mut body = body("a **bold** z");
        assert_eq!(body.resync("a bold z", "a bold z".len()), None);
    }

    #[test]
    fn enter_splits_a_quote_and_keeps_it_quoted() {
        let mut body = body("> said");
        body.resync("said\n", 5);
        assert_eq!(body.text(), "said\n");
        assert_eq!(kinds(&body), [BlockKind::Quote, BlockKind::Quote]);
        assert_eq!(body.to_markdown(), "> said\n>");
    }

    #[test]
    fn backspace_at_a_line_start_joins_the_lines_and_keeps_the_first_kind() {
        let mut body = body("> first\n> second");
        assert_eq!(body.text(), "first\nsecond");
        body.resync("firstsecond", 11);
        assert_eq!(body.text(), "firstsecond");
        assert_eq!(kinds(&body), [BlockKind::Quote]);
    }

    #[test]
    fn a_marker_that_does_not_follow_on_is_a_paragraph() {
        // Markdown reads "2024." as a list that starts at 2024, so the
        // words reach the body as a list's; a paragraph a writer made
        // whose words begin with a number is still a paragraph.
        let year = Body::from_rich(&RichBody {
            blocks: vec![Block::new(
                BlockKind::Paragraph,
                vec![Span::plain("2024. was a year")],
            )],
        });
        assert_eq!(kinds(&year), [BlockKind::Paragraph]);
        assert_eq!(year.to_markdown(), "2024. was a year");
        let numbered = body("1. one\n2. two");
        assert_eq!(kinds(&numbered), [BlockKind::Numbered, BlockKind::Numbered]);
    }

    #[test]
    fn enter_in_a_list_starts_the_next_item() {
        let mut body = body("- one");
        let words = "\u{2022} one\n";
        let splice = body.resync(words, words.len()).unwrap();
        assert_eq!(
            body.entered(splice, words.len()),
            Some(Entered::Starts("\u{2022} ".into()))
        );
    }

    #[test]
    fn enter_on_an_empty_item_leaves_the_list() {
        let mut body = body("- one\n- ");
        let words = "\u{2022} one\n\u{2022} \n";
        let splice = body.resync(words, words.len()).unwrap();
        assert_eq!(body.entered(splice, words.len()), Some(Entered::Leaves { line: 1 }));
        // The marker goes and the line becomes a paragraph, with the
        // caret still on the line the Enter opened.
        assert_eq!(body.leave(1, 13..13), Some(9..9));
        assert_eq!(body.text(), "\u{2022} one\n\n");
        assert_eq!(body.to_markdown(), "- one\n\n");
    }

    #[test]
    fn enter_on_an_empty_quote_line_leaves_the_quote() {
        let mut body = body("> said");
        body.resync("said\n", 5);
        assert_eq!(body.text(), "said\n");
        assert_eq!(kinds(&body), [BlockKind::Quote, BlockKind::Quote]);
        let splice = body.resync("said\n\n", 6).unwrap();
        assert_eq!(body.entered(splice, 6), Some(Entered::Leaves { line: 1 }));
        assert_eq!(body.leave(1, 6..6), Some(6..6));
        assert_eq!(body.to_markdown(), "> said\n\n");
    }

    #[test]
    fn a_numbered_list_counts_on_from_the_line_above() {
        let mut body = body("1. one\n2. two");
        assert_eq!(body.text(), "1. one\n2. two");
        let words = "1. one\n2. two\n";
        let splice = body.resync(words, words.len()).unwrap();
        assert_eq!(body.entered(splice, words.len()), Some(Entered::Starts("3. ".into())));
    }

    #[test]
    fn a_style_button_marks_the_selection_and_unmarks_it() {
        let mut body = body("some words here");
        body.toggle(Inline::Bold, 5..10);
        assert_eq!(body.to_markdown(), "some **words** here");
        body.toggle(Inline::Bold, 5..10);
        assert_eq!(body.to_markdown(), "some words here");
    }

    #[test]
    fn a_style_button_on_part_of_a_run_splits_it() {
        let mut body = body("**one two three**");
        body.toggle(Inline::Italic, 4..7);
        assert_eq!(body.text(), "one two three");
        // Each run of the body is a span, and every span carries its own
        // markers, which is what GTK's buffer reads back too.
        assert_eq!(body.to_markdown(), "**one** ***two*** **three**");
    }

    #[test]
    fn a_style_button_with_nothing_selected_styles_what_is_typed_next() {
        let mut body = body("words");
        body.toggle(Inline::Bold, 5..5);
        body.resync("wordsx", 6);
        assert_eq!(body.to_markdown(), "words**x**");
    }

    #[test]
    fn a_link_gives_the_words_its_address() {
        let mut body = body("[words](https://example.com)");
        assert_eq!(body.text(), "words");
        assert_eq!(body.runs[0].link.as_deref(), Some("https://example.com"));
        assert_eq!(body.to_markdown(), "[words](https://example.com)");
        body.link(0..5, "others", "https://example.org");
        assert_eq!(body.text(), "others");
        assert_eq!(body.to_markdown(), "[others](https://example.org)");
    }

    #[test]
    fn a_picture_keeps_its_source_and_shows_its_alt() {
        let body = body("before ![alt words](cid:pic@penguin) after");
        assert_eq!(body.text(), "before alt words after");
        let image = body.runs.iter().find(|run| run.image.is_some()).unwrap();
        assert_eq!(image.image.as_deref(), Some("cid:pic@penguin"));
        assert_eq!(
            body.to_markdown(),
            "before ![alt words](cid:pic@penguin) after"
        );
    }

    #[test]
    fn a_picture_dropped_in_shows_its_alt_words() {
        let mut body = body("words");
        let range = body.picture(5, "a photo", "cid:pic@penguin");
        assert_eq!(body.text(), "words a photo");
        assert_eq!(range, 6..13);
        assert_eq!(body.to_markdown(), "words ![a photo](cid:pic@penguin)");
    }

    #[test]
    fn a_picture_becomes_an_atomic_inline_token() {
        let pictured = body("before ![alt words](cid:pic@penguin) after");
        let content = pictured.inline_tokens().expect("a picture makes content");
        assert_eq!(content.text(), pictured.text());
        assert_eq!(content.tokens().len(), 1);
        let span = &content.tokens()[0];
        assert_eq!(span.token().id(), "cid:pic@penguin");
        assert_eq!(span.token().text(), "alt words");
        assert_eq!(&pictured.text()[span.range()], "alt words");
        assert!(body("plain words").inline_tokens().is_none());
    }

    #[test]
    fn the_paragraph_menu_writes_markers_and_takes_them_off() {
        let mut body = body("one\ntwo");
        // A marker is four bytes: the bullet and the space after it, and
        // a caret at the start of a line ends up after its new marker.
        assert_eq!(body.set_block(0..7, BlockKind::Bullet), Some(4..15));
        assert_eq!(body.text(), "\u{2022} one\n\u{2022} two");
        assert_eq!(body.to_markdown(), "- one\n- two");
        assert_eq!(body.set_block(4..15, BlockKind::Bullet), Some(0..7));
        assert_eq!(body.text(), "one\ntwo");
        assert_eq!(body.set_block(0..3, BlockKind::Heading(2)), Some(0..3));
        assert_eq!(kinds(&body), [BlockKind::Heading(2), BlockKind::Paragraph]);
        assert_eq!(body.to_markdown(), "## one\ntwo");
        assert_eq!(body.set_block(0..3, BlockKind::Paragraph), Some(0..3));
        assert_eq!(body.to_markdown(), "one\ntwo");
    }

    #[test]
    fn a_bullet_on_an_empty_line_writes_its_marker_and_keeps_the_words_after_it() {
        let mut body = body("\n\n> quoted");
        assert_eq!(body.set_block(0..0, BlockKind::Bullet), Some(4..4));
        assert_eq!(body.text(), "\u{2022} \n\nquoted");
        body.resync("\u{2022} word\n\nquoted", 8);
        assert_eq!(kinds(&body), [BlockKind::Bullet, BlockKind::Paragraph, BlockKind::Quote]);
        assert_eq!(body.to_markdown(), "- word\n\n> quoted");
    }

    #[test]
    fn clear_takes_the_styles_and_the_markers_off() {
        let mut body = body("# Title\n\n**bold** words\n\n- item");
        assert_eq!(body.text(), "Title\n\nbold words\n\n\u{2022} item");
        body.clear(0..body.text().len());
        assert_eq!(body.text(), "Title\n\nbold words\n\nitem");
        assert_eq!(body.to_markdown(), "Title\n\nbold words\n\nitem");
        assert!(body.runs.is_empty());
    }

    #[test]
    fn the_caret_keeps_its_words_across_the_two_ways_of_writing() {
        let body = body("# Title\n\nSome **bold** words.\n\n- one\n- two\n\n> said\n\n```\ncode\n```");
        let markdown = body.to_markdown();
        for at in 0..=body.text().len() {
            if !body.text().is_char_boundary(at) {
                continue;
            }
            let there = body.markdown_offset(&markdown, at);
            assert!(markdown.is_char_boundary(there));
            let back = body.body_offset(&markdown, there);
            // A caret in a marker comes back at the marker's words or its
            // start, which is where GTK leaves it; everywhere else it
            // comes back exactly.
            let plan = body.plan_at(body.line_of(at)).unwrap();
            if at <= plan.words() && at >= plan.bounds.start && plan.marker > 0 {
                assert!(back <= plan.words(), "{at} -> {there} -> {back}");
            } else {
                assert_eq!(back, at, "{at} -> {there} -> {back}");
            }
        }
    }

    #[test]
    fn the_layout_counts_the_markdown_lines_the_body_writes() {
        let body = body("# Title\n\none\n\n- two\n\n```\ncode\nmore\n```\n\n> quote");
        let markdown = body.to_markdown();
        let place = body.place();
        assert_eq!(place.len(), body.line_count());
        let lines = line_starts(&markdown).len();
        assert_eq!(
            place.last().unwrap().md_line,
            lines - 1,
            "{markdown:?} has {lines} lines"
        );
    }

    #[test]
    fn the_caret_keeps_its_place_while_loose_markdown_is_formatted() {
        // The marks of the first line are words until the conversion
        // takes them out, so a caret below them moves up by what the line
        // lost, and a caret on the line starts at its first word.
        // The marks are words, as they are when a writer types them into
        // a rich body rather than reading them in from a draft.
        let plain = |line: &str| {
            crate::richtext::Block::new(
                crate::richtext::BlockKind::Paragraph,
                vec![crate::richtext::Span::plain(line)],
            )
        };
        let old = Body::from_rich(&crate::richtext::RichBody {
            blocks: vec![plain("**bold**"), plain(""), plain("plain words")],
        });
        assert_eq!(old.text(), "**bold**\n\nplain words");
        let mut rich = old.to_rich();
        rich.blocks[0].spans = vec![crate::richtext::Span {
            text: "bold".to_string(),
            style: crate::richtext::Style {
                bold: true,
                ..crate::richtext::Style::default()
            },
            link: None,
            image: None,
        }];
        let new = Body::from_rich(&rich);
        assert_eq!(new.text(), "bold\n\nplain words");
        let below = old.line_start(2) + 3;
        assert_eq!(Body::moved(&old, &new, below), new.line_start(2) + 3);
        assert_eq!(Body::moved(&old, &new, 5), 0);
        assert_eq!(Body::moved(&old, &new, 0), 0);
    }
}
