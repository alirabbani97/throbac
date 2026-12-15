//! Claude's markdown on the grid (section 9): paragraphs with the ⏺ bullet on the first one,
//! headings as bold lines, lists with hanging indents, quotes, code blocks with their rule and
//! background, inline bold / italic / code / strike / links.
use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::build::{Attr, Builder, Span, deco, pad, spans};
use crate::syntax::{self, Lang};
use crate::wrap::{width, wrap};
use crate::{Cell, LinkKind, Style, style};

struct List {
    next: Option<u64>,
    /// Width of the current item's marker ("- " = 2, "10. " = 4).
    width: usize,
}

/// A table being collected; drawn at its end, once the column widths are known.
struct Table {
    aligns: Vec<Alignment>,
    rows: Vec<Vec<Vec<Span>>>,
}

struct Md<'b> {
    b: &'b mut Builder,
    /// The ⏺ column; text starts two cells right of it.
    col: usize,
    line: Vec<Span>,
    bold: u32,
    italic: u32,
    strike: u32,
    heading: bool,
    /// `###` and smaller: bold only, not white (section 9).
    minor: bool,
    link: Option<u16>,
    lists: Vec<List>,
    /// Marker for the next line flushed (a list item's first line).
    marker: Option<String>,
    quote: usize,
    /// An open code block: its text so far and its language (from the fence).
    code: Option<(String, Option<Lang>)>,
    table: Option<Table>,
    bullet_done: bool,
    /// Cells between `col` and the text: 2 for the ⏺ and its space, 0 for a bare body.
    slot: usize,
}

/// Renders `text` as markdown into `b`, ⏺ at column `col`.
pub fn render(b: &mut Builder, text: &str, col: usize) {
    render_with(b, text, col, true);
}

/// One line of markdown as plain text (a desktop notification's body): emphasis, code ticks,
/// heading / quote / list markers dropped, links reduced to their text, HTML left out.
pub fn plain_line(md: &str) -> String {
    let mut out = String::new();
    for ev in Parser::new_ext(md, Options::ENABLE_STRIKETHROUGH) {
        match ev {
            Event::Text(t) | Event::Code(t) => out.push_str(&t),
            Event::SoftBreak | Event::HardBreak => out.push(' '),
            _ => {}
        }
    }
    out.trim().to_owned()
}

/// Markdown without the ⏺, its text starting at column `col`.
pub fn render_body(b: &mut Builder, text: &str, col: usize) {
    render_with(b, text, col, false);
}

fn render_with(b: &mut Builder, text: &str, col: usize, bullet: bool) {
    let slot = if bullet { 2 } else { 0 };
    let opts = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut md = Md {
        b,
        col,
        line: Vec::new(),
        bold: 0,
        italic: 0,
        strike: 0,
        heading: false,
        minor: false,
        link: None,
        lists: Vec::new(),
        marker: None,
        quote: 0,
        code: None,
        table: None,
        bullet_done: !bullet,
        slot,
    };
    for ev in Parser::new_ext(text, opts) {
        md.event(ev);
    }
    if let Some((code, lang)) = md.code.take() {
        md.code_block(&code, lang); // half-streamed fence: draw what we have
    }
    md.flush();
}

/// While a reply streams, closes what the next deltas will close anyway, so half-typed markdown
/// draws as it will end up instead of flashing raw symbols: an open `**`, `*`, `~~` or backtick in
/// the last block gets its closer, a marker just begun is held back, a link whose URL is still
/// coming is closed, and a table whose header and delimiter rows aren't both in yet waits.
/// Open code fences need nothing: the parser already draws them as code.
pub fn close_open(text: &str) -> std::borrow::Cow<'_, str> {
    let fences = text
        .lines()
        .filter(|l| l.trim_start().starts_with("```") || l.trim_start().starts_with("~~~"))
        .count();
    if fences % 2 == 1 {
        return text.into();
    }
    let from = text.rfind("\n\n").map_or(0, |i| i + 2);
    let block = &text[from..];
    let rows: Vec<&str> = block.split('\n').collect();
    if block.starts_with('|') && rows.len() <= 2 {
        return text[..from].into(); // header (and part of the delimiter row) only so far
    }
    let chars: Vec<char> = block.chars().collect();
    let mut open: Vec<&str> = Vec::new();
    let mut code = false;
    let mut hold = 0; // chars to drop at the end: a marker that only just started
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let mut j = i;
        while j < chars.len() && chars[j] == c {
            j += 1;
        }
        let run = j - i;
        let at_end = j == chars.len();
        let before = i.checked_sub(1).map(|k| chars[k]);
        let after = chars.get(j).copied();
        let opens = after.is_some_and(|a| !a.is_whitespace());
        let closes = before.is_some_and(|b| !b.is_whitespace());
        match c {
            '`' => {
                if at_end && !code {
                    hold = run;
                } else {
                    code = !code;
                }
            }
            '*' | '~' if !code => {
                let bullet = c == '*'
                    && run == 1
                    && (before.is_none() || before == Some('\n'))
                    && after == Some(' ');
                let marks: &[&str] = match (c, run) {
                    ('*', 1) => &["*"],
                    ('*', 2) => &["**"],
                    ('*', _) => &["**", "*"],
                    (_, 2) => &["~~"],
                    _ => &[],
                };
                if bullet {
                } else if !marks.is_empty() && closes && marks.iter().all(|m| open.contains(m)) {
                    open.retain(|o| !marks.contains(o));
                } else if !marks.is_empty() && opens {
                    open.extend_from_slice(marks);
                } else if at_end {
                    hold = run; // "**bold*", "~~old~": the closer is half typed
                }
            }
            _ => {}
        }
        i = j;
    }
    let mut out = text[..text.len() - hold].to_owned();
    if code {
        out.push('`');
    }
    for m in open.iter().rev() {
        out += m;
    }
    // "[label](https://exa": close the link so the label draws as a link already.
    if let Some(k) = block.rfind("](")
        && !block[k..].contains(')')
        && !block[k..].contains(char::is_whitespace)
    {
        out.push(')');
    }
    out.into()
}

impl Md<'_> {
    fn event(&mut self, ev: Event) {
        if let Some((code, _)) = &mut self.code {
            match ev {
                Event::Text(t) => code.push_str(&t),
                Event::End(TagEnd::CodeBlock) => {
                    let (code, lang) = self.code.take().unwrap_or_default();
                    self.code_block(&code, lang);
                }
                _ => {}
            }
            return;
        }
        match ev {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(t) => self.text(&t, false),
            Event::Code(t) => self.text(&t, true),
            Event::Html(t) | Event::InlineHtml(t) => self.text(t.trim_end_matches('\n'), false),
            Event::InlineMath(t) | Event::DisplayMath(t) => self.text(&t, true),
            Event::FootnoteReference(t) => self.text(&format!("[^{t}]"), false),
            Event::SoftBreak => self.text(" ", false),
            Event::HardBreak => self.flush(),
            Event::Rule => {
                self.begin_block();
                let (first, _) = self.prefix();
                let mut cells = first;
                let n = self.b.cols.saturating_sub(cells.len());
                cells.extend(deco(&"─".repeat(n), Style::fg(style::BORDER_HI)));
                self.b.deco_row(cells);
                self.bullet_done = true;
            }
            Event::TaskListMarker(done) => self.text(if done { "[x] " } else { "[ ] " }, false),
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph | Tag::HtmlBlock => self.begin_block(),
            Tag::Table(aligns) => {
                self.begin_block();
                self.table = Some(Table {
                    aligns,
                    rows: Vec::new(),
                });
            }
            Tag::TableHead | Tag::TableRow => {
                self.heading = matches!(tag, Tag::TableHead);
                if let Some(t) = &mut self.table {
                    t.rows.push(Vec::new());
                }
            }
            Tag::TableCell => self.line.clear(),
            Tag::Heading { level, .. } => {
                self.begin_block();
                self.heading = true;
                self.minor = level >= pulldown_cmark::HeadingLevel::H3;
            }
            Tag::BlockQuote(_) => {
                self.begin_block();
                self.quote += 1;
            }
            Tag::CodeBlock(kind) => {
                self.begin_block();
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => {
                        syntax::lang(info.split_whitespace().next().unwrap_or_default())
                    }
                    CodeBlockKind::Indented => None,
                };
                self.code = Some((String::new(), lang));
            }
            Tag::List(start) => {
                if self.lists.is_empty() {
                    self.begin_block();
                } else {
                    self.flush();
                }
                self.lists.push(List {
                    next: start,
                    width: 2,
                });
            }
            Tag::Item => {
                self.flush();
                if let Some(l) = self.lists.last_mut() {
                    let marker = match &mut l.next {
                        Some(n) => {
                            *n += 1;
                            format!("{}. ", *n - 1)
                        }
                        None => "- ".to_owned(),
                    };
                    l.width = marker.chars().count();
                    self.marker = Some(marker);
                }
            }
            Tag::Emphasis => self.italic += 1,
            Tag::Strong => self.bold += 1,
            Tag::Strikethrough => self.strike += 1,
            Tag::Link { dest_url, .. } => {
                let kind = if dest_url.starts_with("http://") || dest_url.starts_with("https://") {
                    LinkKind::Url
                } else {
                    LinkKind::Path
                };
                self.link = Some(self.b.link(kind, dest_url.to_string()));
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::HtmlBlock | TagEnd::Item => self.flush(),
            TagEnd::Heading(_) => {
                self.flush();
                self.heading = false;
                self.minor = false;
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.quote = self.quote.saturating_sub(1);
            }
            TagEnd::List(_) => {
                self.flush();
                self.lists.pop();
            }
            TagEnd::TableCell => {
                let mut cell = std::mem::take(&mut self.line);
                while cell.last().is_some_and(|s| s.0 == ' ') {
                    cell.pop();
                }
                if let Some(row) = self.table.as_mut().and_then(|t| t.rows.last_mut()) {
                    row.push(cell);
                }
            }
            TagEnd::TableHead => self.heading = false,
            TagEnd::Table => {
                if let Some(t) = self.table.take() {
                    self.draw_table(t);
                }
            }
            TagEnd::Emphasis => self.italic = self.italic.saturating_sub(1),
            TagEnd::Strong => self.bold = self.bold.saturating_sub(1),
            TagEnd::Strikethrough => self.strike = self.strike.saturating_sub(1),
            TagEnd::Link => self.link = None,
            _ => {}
        }
    }

    /// A paragraph-level block starts: a blank row before it, except first and inside lists.
    fn begin_block(&mut self) {
        if !self.line.is_empty() {
            self.flush();
        }
        // Nested blocks (a quote's paragraph) start together: one blank row, not two.
        if self.lists.is_empty()
            && self
                .b
                .block
                .rows
                .last()
                .is_some_and(|r| !r.cells.is_empty())
        {
            self.b.blank();
        }
    }

    fn text(&mut self, t: &str, code: bool) {
        let fg = if self.link.is_some() {
            style::LINK
        } else if code {
            style::CODE
        } else if (self.heading && !self.minor) || self.bold > 0 {
            style::WHITE
        } else if self.quote > 0 {
            style::QUOTE
        } else {
            style::TEXT
        };
        let st = Style {
            bold: self.heading || self.bold > 0,
            italic: self.italic > 0,
            strike: self.strike > 0,
            ..Style::fg(fg)
        };
        let link = self.link;
        self.line.extend(t.chars().map(|c| {
            (
                if c == '\n' || c == '\t' { ' ' } else { c },
                Attr { style: st, link },
            )
        }));
    }

    /// The first-row and continuation-row prefixes at the current nesting.
    fn prefix(&mut self) -> (Vec<Cell>, Vec<Cell>) {
        let mut first = pad(self.col);
        if self.bullet_done {
            first.extend(pad(self.slot));
        } else {
            first.extend(deco("⏺ ", Style::fg(style::WHITE)));
            self.bullet_done = true;
        }
        let mut cont = pad(self.col + self.slot);
        for _ in 0..self.quote {
            let bar = deco("▎ ", Style::fg(style::BORDER_HI));
            first.extend(bar.clone());
            cont.extend(bar);
        }
        let depth = self.lists.len();
        for l in self.lists.iter().take(depth.saturating_sub(1)) {
            first.extend(pad(l.width));
            cont.extend(pad(l.width));
        }
        if let Some(l) = self.lists.last() {
            match self.marker.take() {
                // List markers are text (copy keeps "- "); their hanging indent is not.
                Some(m) => first.extend(m.chars().map(|ch| Cell {
                    ch,
                    style: Style::fg(style::TEXT),
                    dead: false,
                    link: None,
                })),
                None => first.extend(pad(l.width)),
            }
            cont.extend(pad(l.width));
        }
        (first, cont)
    }

    fn flush(&mut self) {
        if self.line.is_empty() && self.marker.is_none() {
            return;
        }
        while self.line.last().is_some_and(|s| s.0 == ' ') {
            self.line.pop();
        }
        let mut line = std::mem::take(&mut self.line);
        self.b.autolink(&mut line);
        let (first, cont) = self.prefix();
        self.b.line(&first, &cont, &line, None);
    }

    /// Columns padded to their widest cell and joined by " │ ", a rule under the header row. The
    /// padding and separators are live text, so a copied table stays aligned. A table wider than
    /// the view gets narrower columns (the widest give way first) with each cell's text wrapped
    /// inside its column, and a rule between rows so a row's lines read together. Only a table
    /// too wide even for 4-cell columns falls back to unaligned rows that wrap.
    fn draw_table(&mut self, t: Table) {
        let n = t.rows.iter().map(Vec::len).max().unwrap_or(0);
        let cell_w = |c: &[Span]| c.iter().map(|s| width(s.0)).sum::<usize>();
        let natural: Vec<usize> = (0..n)
            .map(|i| {
                t.rows
                    .iter()
                    .filter_map(|r| r.get(i))
                    .map(|c| cell_w(c))
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        let indent = self.col
            + self.slot
            + 2 * self.quote
            + self.lists.iter().map(|l| l.width).sum::<usize>();
        let room = self.b.cols.saturating_sub(indent);
        let avail = room.saturating_sub(3 * n.saturating_sub(1));
        let fitted = fit_columns(&natural, avail, 4);
        let (aligned, narrowed) = (fitted.is_some(), fitted.as_ref().is_some_and(|w| *w != natural));
        let widths = fitted.unwrap_or(natural);
        let sep = |st| spans(" │ ", st);
        let border = Style::fg(style::BORDER_HI);
        let rule = |md: &mut Self| {
            let (mut cells, _) = md.prefix();
            let parts: Vec<String> = widths.iter().map(|w| "─".repeat(*w)).collect();
            cells.extend(deco(&parts.join("─┼─"), border));
            md.b.deco_row(cells);
        };
        for (k, row) in t.rows.iter().enumerate() {
            if !aligned {
                // Too narrow for columns: the cells in a row, one after another.
                let mut line = Vec::new();
                for i in 0..n {
                    if i > 0 {
                        line.extend(sep(border));
                    }
                    line.extend_from_slice(row.get(i).map_or(&[][..], |c| &c[..]));
                }
                self.line = line;
                self.flush();
                continue;
            }
            // Each cell wrapped to its column; the row is as tall as its tallest cell.
            let cells: Vec<Vec<Vec<Span>>> = widths
                .iter()
                .enumerate()
                .map(|(i, &w)| {
                    let cell = row.get(i).map_or(&[][..], |c| &c[..]);
                    wrap(cell, w)
                        .into_iter()
                        .map(|(r, _)| {
                            // Wide chars' second halves come back from wrap; flush adds them again.
                            let mut r: Vec<Span> = r.into_iter().filter(|s| s.0 != '\0').collect();
                            while r.last().is_some_and(|s| s.0 == ' ') {
                                r.pop();
                            }
                            r
                        })
                        .collect()
                })
                .collect();
            let height = cells.iter().map(Vec::len).max().unwrap_or(1);
            if k > 1 && narrowed {
                rule(self);
            }
            for j in 0..height {
                let mut line = Vec::new();
                for (i, w) in widths.iter().enumerate() {
                    if i > 0 {
                        line.extend(sep(border));
                    }
                    let part = cells[i].get(j).map_or(&[][..], |c| &c[..]);
                    let gap = w.saturating_sub(cell_w(part));
                    let left = match t.aligns.get(i) {
                        Some(Alignment::Right) => gap,
                        Some(Alignment::Center) => gap / 2,
                        _ => 0,
                    };
                    line.extend(spans(&" ".repeat(left), Style::default()));
                    line.extend_from_slice(part);
                    line.extend(spans(&" ".repeat(gap - left), Style::default()));
                }
                self.line = line;
                self.flush();
            }
            if k == 0 {
                rule(self);
            }
        }
    }

    fn code_block(&mut self, code: &str, lang: Option<Lang>) {
        let (first, cont) = self.prefix();
        let bg = Some(style::CODE_BG);
        let bar = |mut v: Vec<Cell>| {
            v.extend(deco(
                "▎ ",
                Style {
                    bg,
                    ..Style::fg(style::BORDER_HI)
                },
            ));
            v
        };
        // The bullet column stays blank beside code (first's ⏺ became the prefix's first cells).
        let (first, cont) = (
            bar(cont.clone().into_iter().take(first.len()).collect()),
            bar(cont),
        );
        let code = code.strip_suffix('\n').unwrap_or(code);
        let mut st = syntax::State::default();
        for (i, l) in code.split('\n').enumerate() {
            let s = syntax::spans(
                l,
                lang,
                &mut st,
                Style {
                    bg,
                    ..Style::fg(style::TEXT)
                },
            );
            self.b
                .line(if i == 0 { &first } else { &cont }, &cont, &s, bg);
        }
    }
}

/// Column widths for a table with `natural` (widest cell) widths in `avail` cells: as they are
/// when they fit, else every column capped at the widest cap that fits, the cells left over going
/// one each to the capped columns, left first. None when even a cap of `floor` doesn't fit.
fn fit_columns(natural: &[usize], avail: usize, floor: usize) -> Option<Vec<usize>> {
    let total = |cap: usize| natural.iter().map(|&w| w.min(cap)).sum::<usize>();
    if total(usize::MAX) <= avail {
        return Some(natural.to_vec());
    }
    let cap = (floor..=natural.iter().copied().max().unwrap_or(0))
        .rev()
        .find(|&c| total(c) <= avail)?;
    let mut widths: Vec<usize> = natural.iter().map(|&w| w.min(cap)).collect();
    let mut left = avail - total(cap);
    for (w, &nat) in widths.iter_mut().zip(natural) {
        if left == 0 {
            break;
        }
        if nat > *w {
            *w += 1;
            left -= 1;
        }
    }
    Some(widths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_columns_fit() {
        assert_eq!(fit_columns(&[5, 10], 20, 4), Some(vec![5, 10]), "fits as it is");
        // The wide column gives way; the narrow one keeps its width.
        assert_eq!(fit_columns(&[5, 100, 60], 50, 4), Some(vec![5, 23, 22]));
        assert_eq!(fit_columns(&[30, 30], 20, 4), Some(vec![10, 10]));
        assert_eq!(fit_columns(&[30, 30, 30], 10, 4), None, "under 4 cells a column");
    }

    #[test]
    fn plain_lines() {
        assert_eq!(
            plain_line("## Done: `decode` now **waits** for the _whole_ header"),
            "Done: decode now waits for the whole header"
        );
        assert_eq!(
            plain_line("- see [the docs](https://x.dev/a) and *src/codec.rs:9*"),
            "see the docs and src/codec.rs:9"
        );
        assert_eq!(plain_line("> 1. quoted ~~old~~ item"), "quoted old item");
        assert_eq!(
            plain_line("12. snake_case_name stays"),
            "snake_case_name stays"
        );
        assert_eq!(plain_line("   "), "");
    }
}
