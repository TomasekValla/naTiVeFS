//! Markdown -> blocks for the native reader. Parsing follows the web reader (`marked` with
//! `gfm: true, breaks: true`): GitHub tables, task lists, strikethrough, and every line break is
//! a break, plus the Obsidian extras the web reader has (callouts, properties, footnotes, wiki links,
//! highlights, tags, comments, block ids, embeds of this note, custom task statuses; see `obsidian.rs`).
//! Inline text is kept as styled spans; the UI turns them into Slint `StyledText` markup
//! (`to_markup`), which only knows bold / italic / strikethrough / code / links / underline / colour.

mod obsidian;
mod tex;

use pulldown_cmark::{BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, LinkType, Options, Parser, Tag, TagEnd};

pub const STRONG: u16 = 1;
pub const EM: u16 = 2;
pub const STRIKE: u16 = 4;
pub const CODE: u16 = 8;
/// ==highlight==
pub const MARK: u16 = 16;
/// #tag
pub const TAG: u16 = 32;
/// [[wiki link]]
pub const WIKI: u16 = 64;
/// quieter text (property names, embedded file names, notes)
pub const DIM: u16 = 128;
/// <u>
pub const UNDER: u16 = 256;

/// Box colour of embedded parts of the note, details boxes and query blocks.
pub const EMBED_COLOR: Rgb = 0x2fffc4;
const DETAILS_COLOR: Rgb = 0x9e9e9e;
const QUERY_COLOR: Rgb = 0x7c4dff;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Span {
    pub text: String,
    pub style: u16,
    pub link: Option<String>,
    /// Own colour (callout titles).
    pub color: Option<Rgb>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BlockKind {
    #[default]
    Paragraph,
    Heading,
    /// A fenced or indented code block (`code` holds the raw text).
    Code,
    Rule,
    Table,
    Image,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Block {
    pub kind: BlockKind,
    pub spans: Vec<Span>,
    /// Heading level 1-6.
    pub level: u8,
    /// List nesting depth (0 = not in a list).
    pub indent: u8,
    /// Blockquote depth.
    pub quote: u8,
    /// "•", "◦", "▪", "3." for the first block of a list item, else empty.
    pub marker: String,
    /// Task list item: checked or not (as written in the file).
    pub task: Option<bool>,
    /// Running number of the task item in the document (for remembering ticks).
    pub task_index: usize,
    pub code: String,
    pub lang: String,
    /// Table rows (the first one is the header), each cell as spans.
    pub rows: Vec<Vec<Vec<Span>>>,
    /// Image source and alt text.
    pub src: String,
    pub alt: String,
    /// A later line of a paragraph (`breaks: true`): no gap above, no marker. Paragraphs are split per
    /// line so each line gets the web's line height (Slint text has no line-height).
    pub cont: bool,
    /// Ids links inside the document jump to: "h-<heading>", "b-<block id>", "fn-<n>", "fnref-<n>".
    pub anchors: Vec<String>,
    /// Inside a callout (or a details box, a query, an embedded part): its colour, the innermost one; 0 = none.
    pub ccolor: Rgb,
    /// The callouts this block is part of, outermost first (folding one hides its blocks).
    pub groups: Vec<u32>,
    /// This block is the title row of that callout.
    pub title_of: Option<u32>,
    /// Foldable title or heading: 0 no, 1 open, 2 folded until opened.
    pub fold: u8,
    /// Obsidian's custom task status of a list item ('/', '-', '>', '!', ...).
    pub status: Option<char>,
    /// Image width from `![alt|200](src)`, 0 = its own width.
    pub width: u16,
    /// A table without a header row (the properties).
    pub no_header: bool,
    /// `![[#Heading]]` / `![[#^block]]` in this block: a copy of that part follows it.
    pub embeds: Vec<String>,
}

impl Block {
    /// The visible text (search, copy).
    pub fn plain(&self) -> String {
        match self.kind {
            BlockKind::Code => self.code.clone(),
            BlockKind::Table => self
                .rows
                .iter()
                .map(|r| r.iter().map(|c| spans_plain(c)).collect::<Vec<_>>().join("\t"))
                .collect::<Vec<_>>()
                .join("\n"),
            BlockKind::Image => self.alt.clone(),
            BlockKind::Rule => String::new(),
            _ => spans_plain(&self.spans),
        }
    }
}

pub fn spans_plain(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

#[derive(Default)]
struct Builder {
    blocks: Vec<Block>,
    /// The block being filled with inline content.
    cur: Option<Block>,
    style: Vec<u16>,
    /// Open links: the address, or none (a wiki link to another note, a scheme the reader does not open)
    link: Vec<Option<String>>,
    quote: u8,
    /// Per open list: next number (ordered) or None (bullets).
    lists: Vec<Option<u64>>,
    /// The next paragraph opens a list item (gets the marker / task box).
    item_start: Option<(String, Option<bool>)>,
    tasks: usize,
    table: Option<Block>,
    row: Vec<Vec<Span>>,
    cell: Option<Vec<Span>>,
    image: Option<(String, String, bool)>,
    in_code: bool,
    /// Open blockquotes: callout (id, colour) when it is one; `fresh` until its first paragraph started.
    quotes: Vec<Quote>,
    next_group: u32,
    /// Text of a quote's first line, held back until it is clear whether it starts with a callout marker.
    probe: Option<String>,
    /// Inline content goes into a callout title (until its line ends).
    in_title: Option<(Rgb, String, bool)>,
    /// Per open link: a wiki link? (and its text is the raw target: shown without "#")
    link_wiki: Vec<Option<bool>>,
    meta: Option<String>,
    fn_order: Vec<String>,
    fn_defs: std::collections::HashMap<String, Vec<Block>>,
    fn_open: Option<(String, usize)>,
    /// Inline HTML styles (<kbd>, <u>, <mark>, ...) and <sub> (1) / <sup> (2)
    html_style: u16,
    script: u8,
}

struct Quote {
    callout: Option<(u32, Rgb)>,
    fresh: bool,
}

impl Builder {
    fn style_bits(&self) -> u16 {
        self.style.iter().fold(self.html_style, |a, b| a | b)
    }

    fn groups(&self) -> Vec<u32> {
        self.quotes.iter().filter_map(|q| q.callout.map(|c| c.0)).collect()
    }

    fn ccolor(&self) -> Rgb {
        self.quotes.last().and_then(|q| q.callout.map(|c| c.1)).unwrap_or(0)
    }

    fn open(&mut self, kind: BlockKind) {
        self.close();
        let mut b = Block { kind, quote: self.quote, indent: self.lists.len() as u8, groups: self.groups(), ccolor: self.ccolor(), ..Default::default() };
        if let Some((marker, task)) = self.item_start.take() {
            b.marker = marker;
            if task.is_some() {
                b.task = task;
                b.task_index = self.tasks;
                self.tasks += 1;
            }
        }
        self.cur = Some(b);
    }

    fn close(&mut self) {
        if let Some(b) = self.cur.take() {
            let empty = b.kind == BlockKind::Paragraph && b.spans.iter().all(|s| s.text.trim().is_empty()) && b.task.is_none() && b.marker.is_empty()
                && b.embeds.is_empty() && b.anchors.is_empty();
            if !empty {
                self.blocks.push(b);
            }
        }
    }

    fn push_text(&mut self, text: &str, extra: u16) {
        let mut text = if self.script > 0 { obsidian::script(text, self.script == 2) } else { text.to_owned() };
        // [[Note#Heading]] without its own text shows "Note > Heading" (like Obsidian)
        if self.link_wiki.last() == Some(&Some(true)) {
            text = text.replace("#^", " > ").replace('#', " > ");
            text = text.trim_start_matches(" > ").to_owned();
        }
        let mut span = Span { text, style: self.style_bits() | extra, link: self.link.last().cloned().flatten(), color: None };
        if let Some((color, _, has)) = self.in_title.as_mut() {
            span.style |= STRONG;
            span.color = Some(*color);
            if !span.text.trim().is_empty() {
                *has = true;
            }
        }
        if let Some(cell) = self.cell.as_mut() {
            push_span(cell, span);
            return;
        }
        if self.cur.is_none() {
            // inline content outside a paragraph (tight list items)
            self.open(BlockKind::Paragraph);
        }
        if let Some(b) = self.cur.as_mut() {
            push_span(&mut b.spans, span);
        }
    }

    /// The held-back first line of a quote: a callout marker, or plain text after all.
    fn settle(&mut self) {
        let Some(p) = self.probe.take() else { return };
        match obsidian::callout_marker(&p) {
            Some((kind, fold, rest)) => {
                self.start_callout(&kind, fold);
                if !rest.is_empty() {
                    self.push_text(&rest, 0);
                }
            }
            None if !p.is_empty() => self.push_text(&p, 0),
            None => {}
        }
    }

    /// The current paragraph becomes the title row of a new callout in the innermost quote.
    fn start_callout(&mut self, kind: &str, fold: u8) {
        let id = self.next_group;
        self.next_group += 1;
        let (color, icon) = obsidian::callout_style(kind);
        if let Some(q) = self.quotes.last_mut() {
            q.callout = Some((id, color));
        }
        if self.cur.is_none() {
            self.open(BlockKind::Paragraph);
        }
        if let Some(c) = self.cur.as_mut() {
            c.groups = self.quotes.iter().filter_map(|q| q.callout.map(|c| c.0)).collect();
            c.ccolor = color;
            c.title_of = Some(id);
            c.fold = fold;
        }
        let mut name: Vec<char> = kind.chars().collect();
        if let Some(f) = name.first_mut() {
            *f = f.to_uppercase().next().unwrap_or(*f);
        }
        self.in_title = Some((color, name.into_iter().collect(), false));
        self.push_text(&format!("{icon}  "), 0);
        if let Some(t) = self.in_title.as_mut() {
            t.2 = false;
        }
    }

    /// The callout title row ends (its line ends): the type's name when it had no text of its own.
    fn end_title(&mut self) {
        if let Some((_, name, has)) = self.in_title.clone() {
            if !has {
                self.push_text(&name, 0);
            }
            self.in_title = None;
            self.close();
        }
    }

    /// A box that is not written as a quote (details, query, embedded part): like a callout, one quote level deeper.
    fn open_box(&mut self, color: Rgb, fold: u8, title: &str, icon: &str) -> u32 {
        self.close();
        let id = self.next_group;
        self.next_group += 1;
        self.quote += 1;
        self.quotes.push(Quote { callout: Some((id, color)), fresh: false });
        self.open(BlockKind::Paragraph);
        if let Some(c) = self.cur.as_mut() {
            c.title_of = Some(id);
            c.fold = fold;
        }
        self.in_title = Some((color, String::new(), true));
        self.push_text(&format!("{icon}  {title}"), 0);
        self.in_title = None;
        self.close();
        id
    }

    fn close_box(&mut self) {
        self.close();
        if self.quotes.pop().is_some() {
            self.quote = self.quote.saturating_sub(1);
        }
    }

    /// Front matter as a properties table (simple "key: value" and lists, like the web reader).
    fn properties(&mut self, yaml: &str) {
        let mut props: Vec<(String, Vec<String>)> = Vec::new();
        for line in yaml.lines() {
            let item = line.strip_prefix(|c: char| c == ' ' || c == '\t').map(str::trim_start).and_then(|l| l.strip_prefix("- "));
            if let Some(v) = item {
                if let Some(p) = props.last_mut() {
                    p.1.push(v.trim().to_owned());
                }
                continue;
            }
            if line.starts_with(char::is_whitespace) || line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once(':') {
                let v = v.trim();
                props.push((k.trim().to_owned(), if v.is_empty() { Vec::new() } else { vec![v.to_owned()] }));
            }
        }
        if props.is_empty() {
            return;
        }
        for p in props.iter_mut() {
            if p.1.len() == 1 && p.1[0].starts_with('[') && p.1[0].ends_with(']') && !p.1[0].starts_with("[[") {
                let inner = p.1[0][1..p.1[0].len() - 1].to_owned();
                p.1 = inner.split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
            }
            for v in p.1.iter_mut() {
                let q = v.len() >= 2 && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\'')));
                if q {
                    *v = v[1..v.len() - 1].to_owned();
                }
            }
        }
        self.close();
        self.blocks.push(Block { spans: vec![Span { text: "PROPERTIES".into(), style: STRONG | DIM, ..Default::default() }], ..Default::default() });
        let rows = props
            .into_iter()
            .map(|(k, vals)| {
                let key = vec![Span { text: k.clone(), style: DIM, ..Default::default() }];
                let tagish = matches!(k.to_lowercase().as_str(), "tags" | "tag" | "aliases" | "alias" | "cssclasses");
                let mut val = Vec::new();
                if vals.is_empty() {
                    val.push(Span { text: "Empty".into(), style: DIM | EM, ..Default::default() });
                }
                for (i, v) in vals.iter().enumerate() {
                    if i > 0 {
                        val.push(Span { text: if tagish { "  ".into() } else { ", ".into() }, ..Default::default() });
                    }
                    if tagish {
                        let t = if k.to_lowercase().starts_with("tag") && !v.starts_with('#') { format!("#{v}") } else { v.clone() };
                        val.push(Span { text: t, style: TAG, ..Default::default() });
                    } else if let Some(inner) = v.strip_prefix("[[").and_then(|x| x.strip_suffix("]]")) {
                        val.push(Span { text: inner.split('|').next_back().unwrap_or(inner).to_owned(), style: WIKI, ..Default::default() });
                    } else {
                        val.push(Span { text: v.clone(), ..Default::default() });
                    }
                }
                vec![key, val]
            })
            .collect();
        self.blocks.push(Block { kind: BlockKind::Table, rows, no_header: true, ..Default::default() });
    }

    /// Inline HTML that Obsidian shows: <kbd>, <u>, <mark>, <sub>, <sup>, <b>, <i>, <s>, <br>; <details> boxes.
    fn html(&mut self, h: &str) {
        let low = h.to_ascii_lowercase();
        if low.contains("<details") {
            let title = summary_of(h).unwrap_or_else(|| "Details".into());
            let fold = if low.contains(" open") { 1 } else { 2 };
            self.open_box(DETAILS_COLOR, fold, &title, "\u{203a}");
        } else if low.contains("<summary") {
            // a summary in its own HTML piece: the box's title gets it
            if let Some(t) = summary_of(h) {
                if let Some(last) = self.blocks.last_mut().filter(|b| b.title_of.is_some()) {
                    if let Some(s) = last.spans.first_mut() {
                        s.text = format!("\u{203a}  {t}");
                    }
                }
            }
        }
        if low.contains("</details>") {
            self.close_box();
            return;
        }
        let mut rest = low.as_str();
        while let Some(at) = rest.find('<') {
            let end = rest[at..].find('>').map_or(rest.len(), |e| at + e + 1);
            let tag = &rest[at + 1..end.saturating_sub(1)];
            let closing = tag.starts_with('/');
            let name: String = tag.trim_start_matches('/').chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
            let bit = match name.as_str() {
                "kbd" | "code" | "samp" => CODE,
                "u" | "ins" => UNDER,
                "mark" => MARK,
                "b" | "strong" => STRONG,
                "i" | "em" => EM,
                "s" | "del" | "strike" => STRIKE,
                _ => 0,
            };
            if bit != 0 {
                if closing { self.html_style &= !bit } else { self.html_style |= bit }
            }
            match (name.as_str(), closing) {
                ("sub", false) => self.script = 1,
                ("sup", false) => self.script = 2,
                ("sub" | "sup", true) => self.script = 0,
                ("br", _) => self.push_text("\n", 0),
                _ => {}
            }
            rest = &rest[end..];
        }
    }

    fn marker(&self) -> String {
        match self.lists.last() {
            Some(Some(n)) => format!("{n}."),
            _ => match self.lists.len().saturating_sub(1) % 3 {
                0 => "•".into(),
                1 => "◦".into(),
                _ => "▪".into(),
            },
        }
    }
}

/// The text of `<summary>...</summary>` in an HTML piece.
fn summary_of(h: &str) -> Option<String> {
    let low = h.to_ascii_lowercase();
    let a = low.find("<summary")?;
    let start = a + low[a..].find('>')? + 1;
    let end = start + low[start..].find("</summary>").unwrap_or(low.len() - start);
    let mut t = String::new();
    let mut in_tag = false;
    for c in h[start..end].chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => t.push(c),
            _ => {}
        }
    }
    let t = t.trim().to_owned();
    (!t.is_empty()).then_some(t)
}

/// Links the reader can follow: web addresses, mail, places in the document. Other schemes are not opened anyway, and
/// a relative address (another note, a file beside this one) has nothing to point to in a shared file: shown as text.
fn followable(url: &str) -> bool {
    let low = url.trim().to_ascii_lowercase();
    low.starts_with('#') || low.starts_with("http://") || low.starts_with("https://") || low.starts_with("mailto:")
}

/// Merge with the previous span when the style is the same.
fn push_span(spans: &mut Vec<Span>, span: Span) {
    if let Some(last) = spans.last_mut() {
        if last.style == span.style && last.link == span.link && last.color == span.color {
            last.text.push_str(&span.text);
            return;
        }
    }
    spans.push(span);
}

pub fn parse(md: &str) -> Vec<Block> {
    let opts = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_GFM
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_WIKILINKS
        | Options::ENABLE_MATH;
    let src = obsidian::prepare(md.strip_prefix('\u{feff}').unwrap_or(md));
    let mut b = Builder::default();
    for ev in Parser::new_ext(&src, opts) {
        if b.probe.is_some() && !matches!(ev, Event::Text(_)) {
            b.settle();
        }
        if b.meta.is_some() {
            match ev {
                Event::Text(t) => b.meta.as_mut().unwrap().push_str(&t),
                Event::End(TagEnd::MetadataBlock(_)) => {
                    let yaml = b.meta.take().unwrap_or_default();
                    b.properties(&yaml);
                }
                _ => {}
            }
            continue;
        }
        match ev {
            Event::Start(tag) => match tag {
                Tag::MetadataBlock(_) => b.meta = Some(String::new()),
                Tag::FootnoteDefinition(label) => {
                    b.close();
                    b.fn_open = Some((label.into_string(), b.blocks.len()));
                }
                Tag::Paragraph => {
                    if b.cur.as_ref().is_some_and(|c| c.kind == BlockKind::Paragraph && c.spans.is_empty() && (!c.marker.is_empty() || c.task.is_some())) {
                        // a list item that already opened its block (task marker came first)
                    } else {
                        b.open(BlockKind::Paragraph);
                    }
                    // the first line of a quote may be a callout marker
                    if let Some(q) = b.quotes.last_mut().filter(|q| q.fresh) {
                        q.fresh = false;
                        b.probe = Some(String::new());
                    }
                }
                Tag::Heading { level, .. } => {
                    b.open(BlockKind::Heading);
                    if let Some(c) = b.cur.as_mut() {
                        c.level = heading_level(level);
                    }
                }
                Tag::BlockQuote(kind) => {
                    b.close();
                    b.quote += 1;
                    b.quotes.push(Quote { callout: None, fresh: kind.is_none() });
                    // GitHub alerts (> [!NOTE] alone on its line): the parser took the marker already
                    if let Some(k) = kind {
                        let name = match k {
                            BlockQuoteKind::Note => "note",
                            BlockQuoteKind::Tip => "tip",
                            BlockQuoteKind::Important => "important",
                            BlockQuoteKind::Warning => "warning",
                            BlockQuoteKind::Caution => "caution",
                        };
                        b.open(BlockKind::Paragraph);
                        b.start_callout(name, 0);
                        b.end_title();
                    }
                }
                Tag::CodeBlock(kind) => {
                    b.open(BlockKind::Code);
                    b.in_code = true;
                    if let (Some(c), CodeBlockKind::Fenced(lang)) = (b.cur.as_mut(), kind) {
                        c.lang = lang.split_whitespace().next().unwrap_or("").to_owned();
                    }
                }
                Tag::List(start) => {
                    b.close();
                    b.lists.push(start);
                }
                Tag::Item => {
                    b.close();
                    let m = b.marker();
                    if let Some(Some(n)) = b.lists.last_mut() {
                        *n += 1;
                    }
                    b.item_start = Some((m, None));
                }
                Tag::Emphasis => b.style.push(EM),
                Tag::Strong => b.style.push(STRONG),
                Tag::Strikethrough => b.style.push(STRIKE),
                Tag::Link { link_type: LinkType::WikiLink { has_pothole }, dest_url, .. } => {
                    // to a heading / block of this note: resolved at the end; another note is not part of the file
                    let here = dest_url.starts_with('#');
                    b.link.push(here.then(|| format!("{}{dest_url}", obsidian::WIKI_HERE)));
                    b.link_wiki.push(Some(!has_pothole));
                    b.style.push(WIKI);
                }
                Tag::Link { dest_url, .. } => {
                    let url = dest_url.into_string();
                    b.link.push(followable(&url).then_some(url));
                    b.link_wiki.push(None);
                }
                Tag::Image { link_type, dest_url, .. } => {
                    b.image = Some((dest_url.into_string(), String::new(), matches!(link_type, LinkType::WikiLink { .. })))
                }
                Tag::Table(_) => {
                    b.close();
                    b.table = Some(Block { kind: BlockKind::Table, quote: b.quote, indent: b.lists.len() as u8, ..Default::default() });
                }
                Tag::TableHead | Tag::TableRow => b.row.clear(),
                Tag::TableCell => b.cell = Some(Vec::new()),
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph => {
                    b.end_title();
                    b.close();
                }
                TagEnd::Heading(_) => b.close(),
                TagEnd::MetadataBlock(_) => {}
                TagEnd::FootnoteDefinition => {
                    b.end_title();
                    b.close();
                    if let Some((label, start)) = b.fn_open.take() {
                        let def: Vec<Block> = b.blocks.drain(start.min(b.blocks.len())..).collect();
                        b.fn_defs.entry(label).or_insert(def);
                    }
                }
                TagEnd::CodeBlock => {
                    b.in_code = false;
                    if let Some(c) = b.cur.as_mut() {
                        if c.code.ends_with('\n') {
                            c.code.pop();
                        }
                    }
                    // ```query: Obsidian's embedded search (the results need the vault): the search in a box
                    if b.cur.as_ref().is_some_and(|c| c.lang.eq_ignore_ascii_case("query")) {
                        let q = b.cur.take().map(|c| c.code).unwrap_or_default();
                        b.open_box(QUERY_COLOR, 0, "Embedded search", "\u{25cf}");
                        b.open(BlockKind::Paragraph);
                        b.push_text(q.trim(), CODE);
                        b.close();
                        b.open(BlockKind::Paragraph);
                        b.push_text("The results appear when this note is opened in Obsidian.", DIM | EM);
                        b.close_box();
                    } else {
                        b.close();
                    }
                }
                TagEnd::BlockQuote(_) => {
                    b.end_title();
                    b.close();
                    b.quotes.pop();
                    b.quote = b.quote.saturating_sub(1);
                }
                TagEnd::List(_) => {
                    b.close();
                    b.lists.pop();
                }
                TagEnd::Item => {
                    // an empty item ("- ") still shows its marker
                    if let Some((marker, task)) = b.item_start.take() {
                        b.item_start = Some((marker, task));
                        b.open(BlockKind::Paragraph);
                    }
                    b.close();
                }
                TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {
                    b.style.pop();
                }
                TagEnd::Link => {
                    b.link.pop();
                    if let Some(Some(_)) = b.link_wiki.pop() {
                        b.style.pop();
                    }
                }
                TagEnd::Image => {
                    if let Some((src, alt, true)) = b.image.as_ref().cloned() {
                        b.image = None;
                        if src.starts_with('#') {
                            // this note's heading / block: shown below the block
                            if b.cur.is_none() {
                                b.open(BlockKind::Paragraph);
                            }
                            if let Some(c) = b.cur.as_mut() {
                                c.embeds.push(src);
                            }
                        } else {
                            let _ = alt;
                            b.push_text(&format!("Embedded: {src}"), DIM);
                        }
                    } else if let Some((src, alt, _)) = b.image.take() {
                        // ![alt|200](src): Obsidian's image width
                        let (alt, width) = match alt.rsplit_once('|') {
                            Some((a, w)) if !w.is_empty() && w.split('x').all(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())) => {
                                (a.trim().to_owned(), w.split('x').next().and_then(|n| n.parse().ok()).unwrap_or(0))
                            }
                            _ => (alt, 0),
                        };
                        if b.cell.is_some() {
                            b.push_text(&alt, 0);
                        } else {
                            // images get a block of their own, after the text they sit in
                            let pending = b.cur.take();
                            let had_text = pending.as_ref().is_some_and(|p| !spans_plain(&p.spans).trim().is_empty() || !p.marker.is_empty());
                            if let Some(p) = pending {
                                b.cur = Some(p);
                            }
                            let img = Block { kind: BlockKind::Image, src, alt, width, quote: b.quote, indent: b.lists.len() as u8, groups: b.groups(), ccolor: b.ccolor(), ..Default::default() };
                            if had_text {
                                b.close();
                            } else {
                                b.cur = None;
                            }
                            b.blocks.push(img);
                        }
                    }
                }
                TagEnd::TableCell => {
                    if let Some(cell) = b.cell.take() {
                        b.row.push(cell);
                    }
                }
                TagEnd::TableHead | TagEnd::TableRow => {
                    let row = std::mem::take(&mut b.row);
                    if let Some(t) = b.table.as_mut() {
                        t.rows.push(row);
                    }
                }
                TagEnd::Table => {
                    if let Some(t) = b.table.take() {
                        b.blocks.push(t);
                    }
                }
                _ => {}
            },
            Event::Text(t) => {
                if let Some(p) = b.probe.as_mut() {
                    p.push_str(&t);
                } else if let Some(img) = b.image.as_mut() {
                    img.1.push_str(&t);
                } else if b.in_code {
                    if let Some(c) = b.cur.as_mut() {
                        c.code.push_str(&t);
                    }
                } else {
                    b.push_text(&t, 0);
                }
            }
            Event::Code(t) => {
                if let Some(img) = b.image.as_mut() {
                    img.1.push_str(&t);
                } else {
                    b.push_text(&t, CODE);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some(img) = b.image.as_mut() {
                    img.1.push(' ');
                } else if b.in_title.is_some() {
                    // the callout's title row ends with its line; the rest is its body
                    b.end_title();
                    b.open(BlockKind::Paragraph);
                } else {
                    // `breaks: true`: every newline is a line break
                    b.push_text("\n", 0);
                }
            }
            Event::Html(h) | Event::InlineHtml(h) => b.html(&h),
            Event::Rule => {
                b.close();
                b.blocks.push(Block { kind: BlockKind::Rule, quote: b.quote, groups: b.groups(), ccolor: b.ccolor(), ..Default::default() });
            }
            Event::TaskListMarker(done) => {
                if let Some((m, _)) = b.item_start.take() {
                    b.item_start = Some((m, Some(done)));
                    b.open(BlockKind::Paragraph);
                } else if let Some(c) = b.cur.as_mut() {
                    c.task = Some(done);
                    c.task_index = b.tasks;
                    b.tasks += 1;
                }
            }
            Event::FootnoteReference(r) => {
                let label = r.into_string();
                let n = match b.fn_order.iter().position(|l| *l == label) {
                    Some(i) => i + 1,
                    None => {
                        b.fn_order.push(label);
                        if b.cur.is_none() {
                            b.open(BlockKind::Paragraph);
                        }
                        let n = b.fn_order.len();
                        if let Some(c) = b.cur.as_mut() {
                            c.anchors.push(format!("fnref-{n}"));
                        }
                        n
                    }
                };
                b.link.push(Some(format!("#fn-{n}")));
                b.push_text(&obsidian::sup_number(n), 0);
                b.link.pop();
            }
            // inline formulas as text where they read well as text (the reader has no pictures inside a line)
            // ("$10 ... `$x$`": a code span wins over math that would cross it, as on the web: the text stays as written)
            Event::InlineMath(t) if t.contains('`') => b.push_text(&format!("${t}$"), 0),
            Event::InlineMath(t) => match tex::to_text(&t) {
                Some(text) => b.push_text(&text, EM),
                None => b.push_text(&t, CODE),
            },
            Event::DisplayMath(t) => {
                b.close();
                b.blocks.push(Block { kind: BlockKind::Code, code: t.trim().to_owned(), lang: "math".into(), quote: b.quote, indent: b.lists.len() as u8, groups: b.groups(), ccolor: b.ccolor(), ..Default::default() });
            }
        }
    }
    b.settle();
    b.end_title();
    b.close();
    // footnotes at the end, numbered in the order of their first reference
    if !b.fn_order.is_empty() {
        b.blocks.push(Block { kind: BlockKind::Rule, ..Default::default() });
        let order = std::mem::take(&mut b.fn_order);
        for (i, label) in order.iter().enumerate() {
            let n = i + 1;
            let mut def = b.fn_defs.remove(label).unwrap_or_default();
            if def.is_empty() {
                def.push(Block { spans: vec![Span { text: "(missing footnote)".into(), style: DIM | EM, ..Default::default() }], ..Default::default() });
            }
            for d in def.iter_mut() {
                d.indent += 1;
            }
            def[0].marker = format!("{n}.");
            def[0].anchors.push(format!("fn-{n}"));
            if let Some(last) = def.iter_mut().rev().find(|d| d.kind == BlockKind::Paragraph) {
                last.spans.push(Span { text: " \u{2191}".into(), link: Some(format!("#fnref-{n}")), ..Default::default() });
            }
            b.blocks.extend(def);
        }
    }
    let mut blocks = b.blocks;
    for bl in blocks.iter_mut() {
        bl.spans = obsidian::inline_extras(std::mem::take(&mut bl.spans));
        for row in bl.rows.iter_mut() {
            for cell in row.iter_mut() {
                *cell = obsidian::inline_extras(std::mem::take(cell));
            }
        }
        if bl.kind == BlockKind::Code {
            bl.code = obsidian::restore_code(&bl.code);
        }
        obsidian::custom_status(bl);
    }
    obsidian::finish(split_lines(blocks))
}

/// One block per line of a paragraph.
fn split_lines(blocks: Vec<Block>) -> Vec<Block> {
    let mut out = Vec::with_capacity(blocks.len());
    for b in blocks {
        if b.kind != BlockKind::Paragraph || !b.spans.iter().any(|s| s.text.contains('\n')) {
            out.push(b);
            continue;
        }
        let mut lines: Vec<Vec<Span>> = vec![Vec::new()];
        for s in &b.spans {
            for (i, part) in s.text.split('\n').enumerate() {
                if i > 0 {
                    lines.push(Vec::new());
                }
                if !part.is_empty() {
                    lines.last_mut().unwrap().push(Span { text: part.to_owned(), style: s.style, link: s.link.clone(), color: s.color });
                }
            }
        }
        for (i, spans) in lines.into_iter().enumerate() {
            let mut line = Block { spans, cont: i > 0, ..b.clone() };
            if i > 0 {
                line.marker.clear();
                line.task = None;
                line.status = None;
                line.anchors.clear();
                line.title_of = None;
                line.fold = 0;
                line.embeds.clear();
            }
            out.push(line);
        }
    }
    out
}

fn heading_level(l: HeadingLevel) -> u8 {
    match l {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// Text made literal for Slint's markup parser (CommonMark + `<u>` / `<font color>`):
/// ASCII punctuation is backslash-escaped, lines lose their leading blanks (they would become
/// code blocks), the private placeholder character Slint uses for interpolation is dropped.
fn escape(text: &str, out: &mut String, mut line_start: bool) {
    for ch in text.chars() {
        match ch {
            '\u{e541}' | '\r' => {}
            '\n' => {
                out.push('\n');
                line_start = true;
            }
            ' ' | '\t' if line_start => {
                // keep the indentation visible without starting a code block
                out.push('\u{00a0}');
            }
            c if c.is_ascii_punctuation() => {
                out.push('\\');
                out.push(c);
                line_start = false;
            }
            c => {
                out.push(c);
                line_start = false;
            }
        }
    }
}

/// `color` as `#rrggbb`.
pub type Rgb = u32;

/// A coloured range of the plain text (byte offsets into `spans_plain`), e.g. search matches.
#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    pub start: usize,
    pub end: usize,
    pub color: Rgb,
    pub underline: bool,
}

/// Slint `StyledText` markup for `spans`, with `marks` coloured (and optionally underlined).
/// `gradient` colours every character along a horizontal gradient (the web's headings).
/// Text colours of bold / italic runs (the web: `strong { color: #fff }`, `em { opacity: .85 }`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Colors {
    pub strong: Option<Rgb>,
    pub em: Option<Rgb>,
    /// ==highlight==, #tag, [[wiki link]], quieter text
    pub mark: Option<Rgb>,
    pub tag: Option<Rgb>,
    pub wiki: Option<Rgb>,
    pub dim: Option<Rgb>,
}

pub fn to_markup(spans: &[Span], marks: &[Mark], gradient: Option<(Rgb, Rgb)>, colors: Colors) -> String {
    // cut the spans at every mark boundary so each piece has one colour
    let total: usize = spans.iter().map(|s| s.text.len()).sum();
    let chars_total = spans.iter().map(|s| s.text.chars().count()).sum::<usize>().max(1);
    let mut out = String::new();
    let mut offset = 0usize;
    let mut char_pos = 0usize;
    for span in spans {
        let mut cuts = vec![0, span.text.len()];
        for m in marks {
            for p in [m.start, m.end] {
                if p > offset && p < offset + span.text.len() && span.text.is_char_boundary(p - offset) {
                    cuts.push(p - offset);
                }
            }
        }
        cuts.sort_unstable();
        cuts.dedup();
        for w in cuts.windows(2) {
            let piece = &span.text[w[0]..w[1]];
            if piece.is_empty() {
                continue;
            }
            let at = offset + w[0];
            let mark = marks.iter().find(|m| m.start <= at && at < m.end);
            match gradient {
                Some((a, b)) if mark.is_none() && span.style & CODE == 0 => {
                    // one colour per character (Slint has no gradient text)
                    let mut styled = String::new();
                    for ch in piece.chars() {
                        let t = char_pos as f32 / (chars_total.saturating_sub(1).max(1)) as f32;
                        char_pos += 1;
                        let mut one = String::new();
                        let at_line_start = (out.is_empty() && styled.is_empty()) || out.ends_with('\n') || styled.ends_with('\n');
                        escape(&ch.to_string(), &mut one, at_line_start);
                        if ch == '\n' || ch.is_whitespace() {
                            styled.push_str(&one);
                        } else {
                            styled.push_str(&format!("<font color=\"#{:06x}\">{one}</font>", lerp_rgb(a, b, t)));
                        }
                    }
                    wrap_style(&mut out, &styled, span, Colors::default());
                }
                _ => {
                    char_pos += piece.chars().count();
                    let mut text = String::new();
                    if span.style & CODE != 0 {
                        text = code_span(piece);
                    } else {
                        escape(piece, &mut text, out.is_empty() || out.ends_with('\n'));
                    }
                    let text = match mark {
                        Some(m) => {
                            let inner = format!("<font color=\"#{:06x}\">{text}</font>", m.color);
                            if m.underline { format!("<u>{inner}</u>") } else { inner }
                        }
                        None => text,
                    };
                    wrap_style(&mut out, &text, span, if mark.is_some() { Colors::default() } else { colors });
                }
            }
        }
        offset += span.text.len();
    }
    debug_assert!(offset == total);
    out
}

fn lerp_rgb(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let ch = |c: Rgb, s: u32| ((c >> s) & 0xff) as f32;
    let mix = |s: u32| ((ch(a, s) + (ch(b, s) - ch(a, s)) * t.clamp(0.0, 1.0)).round() as u32) << s;
    mix(16) | mix(8) | mix(0)
}

/// Backtick code span that can hold any text (fence longer than any backtick run inside).
fn code_span(text: &str) -> String {
    let text: String = text.chars().filter(|c| *c != '\u{e541}' && *c != '\n').collect();
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    let pad = if text.starts_with('`') || text.ends_with('`') || text.starts_with(' ') { " " } else { "" };
    format!("{fence}{pad}{text}{pad}{fence}")
}

/// Wrap already-escaped `text` in the span's emphasis / strong / strike / link markers. Markers
/// must touch non-blank text on the inside to count as emphasis, so blanks stay outside.
fn wrap_style(out: &mut String, text: &str, span: &Span, colors: Colors) {
    let core = text.trim_matches(|c: char| c == ' ' || c == '\u{00a0}');
    if core.is_empty() || (span.style & (STRONG | EM | STRIKE | MARK | TAG | WIKI | DIM | UNDER) == 0 && span.link.is_none() && span.color.is_none()) {
        out.push_str(text);
        return;
    }
    let lead = &text[..text.len() - text.trim_start_matches([' ', '\u{00a0}']).len()];
    let trail = &text[text.trim_end_matches([' ', '\u{00a0}']).len()..];
    let mut s = core.to_owned();
    // line breaks inside a styled run: style each line separately
    if s.contains('\n') {
        let lines: Vec<String> = s.split('\n').map(|l| {
            let mut one = String::new();
            wrap_style(&mut one, l, span, colors);
            one
        }).collect();
        out.push_str(lead);
        out.push_str(&lines.join("\n"));
        out.push_str(trail);
        return;
    }
    let own = if span.style & MARK != 0 {
        colors.mark
    } else if span.style & TAG != 0 {
        colors.tag
    } else if span.style & WIKI != 0 {
        colors.wiki
    } else if span.style & DIM != 0 {
        colors.dim
    } else {
        None
    };
    let tint = span.color.or(own).or(if span.style & STRONG != 0 { colors.strong } else if span.style & EM != 0 { colors.em } else { None });
    if let Some(c) = tint.filter(|_| span.link.is_none()) {
        s = format!("<font color=\"#{c:06x}\">{s}</font>");
    }
    if span.style & (UNDER | WIKI) != 0 && span.link.is_none() {
        s = format!("<u>{s}</u>");
    }
    if span.style & STRIKE != 0 {
        s = format!("~~{s}~~");
    }
    if span.style & EM != 0 {
        s = format!("*{s}*");
    }
    if span.style & STRONG != 0 {
        s = format!("**{s}**");
    }
    if let Some(link) = &span.link {
        let url: String = link.chars().filter(|c| !matches!(c, '<' | '>' | '\n' | '\u{e541}')).collect();
        s = format!("[{s}](<{url}>)");
    }
    out.push_str(lead);
    out.push_str(&s);
    out.push_str(trail);
}

/// Byte ranges of `needle` in `hay`, case-insensitive (Unicode simple case folding by lowercase).
pub fn find_all(hay: &str, needle: &str) -> Vec<(usize, usize)> {
    if needle.is_empty() {
        return Vec::new();
    }
    let needle_l = needle.to_lowercase();
    let mut out = Vec::new();
    // compare on lowercased text but report positions in the original
    let idx: Vec<(usize, char)> = hay.char_indices().collect();
    let lower: Vec<String> = idx.iter().map(|(_, c)| c.to_lowercase().collect()).collect();
    let nchars: Vec<char> = needle_l.chars().collect();
    let mut i = 0;
    while i < idx.len() {
        // match char by char over lowercase expansions
        let mut j = 0;
        let mut k = i;
        let mut ok = true;
        while j < nchars.len() {
            if k >= idx.len() {
                ok = false;
                break;
            }
            for lc in lower[k].chars() {
                if j < nchars.len() && nchars[j] == lc {
                    j += 1;
                } else {
                    ok = false;
                    break;
                }
            }
            if !ok {
                break;
            }
            k += 1;
        }
        if ok && j == nchars.len() {
            let start = idx[i].0;
            let end = if k < idx.len() { idx[k].0 } else { hay.len() };
            out.push((start, end));
            i = k.max(i + 1);
        } else {
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_paragraphs_breaks() {
        let b = parse("# Title\n\nline one\nline **two**\n\n---\n");
        assert_eq!(b.len(), 4);
        assert_eq!(b[0].kind, BlockKind::Heading);
        assert_eq!(b[0].level, 1);
        // one block per line; the second continues the paragraph
        assert_eq!(b[1].plain(), "line one");
        assert!(!b[1].cont);
        assert_eq!(b[2].plain(), "line two");
        assert!(b[2].cont);
        assert_eq!(b[2].spans[1], Span { text: "two".into(), style: STRONG, ..Default::default() });
        assert_eq!(b[3].kind, BlockKind::Rule);
    }

    #[test]
    fn lists_and_tasks() {
        let b = parse("- a\n  - b\n1. one\n2. two\n\n- [ ] todo\n- [x] done\n");
        let m: Vec<(&str, u8, String)> = b.iter().map(|x| (x.marker.as_str(), x.indent, x.plain())).collect();
        assert_eq!(m[0], ("•", 1, "a".into()));
        assert_eq!(m[1], ("◦", 2, "b".into()));
        assert_eq!(m[2], ("1.", 1, "one".into()));
        assert_eq!(m[3], ("2.", 1, "two".into()));
        assert_eq!(b[4].task, Some(false));
        assert_eq!(b[5].task, Some(true));
        assert_eq!((b[4].task_index, b[5].task_index), (0, 1));
        assert_eq!(b[5].plain(), "done");
    }

    #[test]
    fn code_quote_table_image() {
        let b = parse("> quoted *text*\n\n```rust\nfn x() {}\n```\n\n| a | b |\n|---|---|\n| 1 | **2** |\n\n![alt text](https://x/y.png)\n");
        assert_eq!(b[0].quote, 1);
        assert_eq!(b[0].plain(), "quoted text");
        assert_eq!(b[1].kind, BlockKind::Code);
        assert_eq!(b[1].code, "fn x() {}");
        assert_eq!(b[1].lang, "rust");
        assert_eq!(b[2].kind, BlockKind::Table);
        assert_eq!(b[2].rows.len(), 2);
        assert_eq!(spans_plain(&b[2].rows[1][1]), "2");
        assert_eq!(b[3].kind, BlockKind::Image);
        assert_eq!(b[3].src, "https://x/y.png");
        assert_eq!(b[3].alt, "alt text");
    }

    #[test]
    fn markup_escapes_and_styles() {
        let spans = vec![
            Span { text: "1. *not* a list ".into(), style: 0, link: None, color: None },
            Span { text: "bold".into(), style: STRONG, link: None, color: None },
            Span { text: " a`b ".into(), style: CODE, link: None, color: None },
            Span { text: "site".into(), style: 0, link: Some("https://e.x/a b".into()), color: None },
        ];
        let m = to_markup(&spans, &[], None, Colors::default());
        // CommonMark strips one blank on each side of a padded code span, so " a`b " survives intact
        assert_eq!(m, "1\\. \\*not\\* a list **bold**``  a`b  ``[site](<https://e.x/a b>)");
    }

    #[test]
    fn marks_split_spans() {
        let spans = vec![Span { text: "find me here".into(), style: 0, link: None, color: None }];
        let m = to_markup(&spans, &[Mark { start: 5, end: 7, color: 0xff0000, underline: false }], None, Colors::default());
        assert_eq!(m, "find <font color=\"#ff0000\">me</font> here");
    }

    #[test]
    fn obsidian_extras() {
        let md = "---\ntitle: T\ntags:\n  - a\n  - b/c\n---\n# Top\n\n> [!tip]- Folded **title**\n> Body line ^blk\n\n> [!question] Outer\n> > [!danger]\n> > Inner\n\nText[^n] and ^[inline] with ==mark== #tag \\==no\\== %%gone%% [[#Top]] [[#^blk|the block]] [[Other#Part]] H<sub>2</sub>O <kbd>Ctrl</kbd>\n\n![[#^blk]]\n\n- [>] later\n- [ ] open\n\n<details>\n<summary>More</summary>\n\nHidden\n\n</details>\n\n```query\ntag:#x\n```\n\n![pic|120](https://x/p.png)\n\n[^n]: The note.\n";
        let b = parse(md);
        let dump: Vec<String> = b.iter().map(|x| format!("{:?} q{} g{:?} t{:?} f{} '{}'", x.kind, x.quote, x.groups, x.title_of, x.fold, x.plain())).collect();
        let txt = dump.join("\n");
        // properties
        assert_eq!(b[0].plain(), "PROPERTIES", "{txt}");
        assert!(b[1].no_header && b[1].rows.len() == 2, "{txt}");
        assert_eq!(spans_plain(&b[1].rows[1][1]), "#a  #b/c");
        // heading anchor + fold
        let top = b.iter().find(|x| x.kind == BlockKind::Heading).unwrap();
        assert_eq!((top.anchors[0].as_str(), top.fold), ("h-top", 1));
        // callout: title row folded, body in its group, ^blk named the body block
        let title = b.iter().find(|x| x.plain().contains("Folded")).unwrap();
        assert_eq!((title.fold, title.ccolor, title.quote), (2, 0x00bfbc, 1), "{txt}");
        let id = title.title_of.unwrap();
        let body = b.iter().find(|x| x.plain() == "Body line").unwrap();
        assert!(body.groups.contains(&id) && body.anchors.contains(&"b-blk".to_string()), "{txt}");
        // nested callouts: the inner one has a default title and both groups
        let inner = b.iter().find(|x| x.plain().ends_with("Danger")).unwrap();
        assert_eq!(inner.groups.len(), 2, "{txt}");
        // inline extras
        let para = b.iter().find(|x| x.plain().starts_with("Text")).unwrap();
        let p = para.plain();
        assert!(p.contains("Text¹ and ² with mark #tag ==no== "), "{p}");
        assert!(!p.contains("gone") && p.contains("Top the block Other > Part H₂O Ctrl"), "{p}");
        assert!(para.spans.iter().any(|s| s.style & MARK != 0 && s.text == "mark"));
        assert!(para.spans.iter().any(|s| s.style & TAG != 0 && s.text == "#tag"));
        assert!(para.spans.iter().any(|s| s.text == "Top" && s.link.as_deref() == Some("#h-top")));
        assert!(para.spans.iter().any(|s| s.text == "the block" && s.link.as_deref() == Some("#b-blk")));
        assert!(para.spans.iter().any(|s| s.text == "Other > Part" && s.link.is_none() && s.style & WIKI != 0));
        assert!(para.spans.iter().any(|s| s.text == "Ctrl" && s.style & CODE != 0));
        // the embed: a label and a copy of the whole callout (the id closes it)
        let at = b.iter().position(|x| x.plain().contains("Block blk")).expect(&txt);
        assert!(b[at + 1].plain().contains("Folded") && b[at + 2].plain() == "Body line", "{txt}");
        // custom status
        assert!(b.iter().any(|x| x.status == Some('>') && x.plain() == "later"), "{txt}");
        // details box folded, query box, image width
        let det = b.iter().find(|x| x.plain().contains("More")).unwrap();
        assert_eq!(det.fold, 2);
        assert!(b.iter().any(|x| x.plain() == "Hidden" && x.groups.contains(&det.title_of.unwrap())), "{txt}");
        assert!(b.iter().any(|x| x.plain().contains("Embedded search")), "{txt}");
        assert!(b.iter().any(|x| x.kind == BlockKind::Image && x.width == 120 && x.alt == "pic"), "{txt}");
        // footnotes at the end, in order of use
        let n1 = b.iter().position(|x| x.anchors.contains(&"fn-1".to_string())).expect(&txt);
        assert!(b[n1].plain().starts_with("The note."), "{txt}");
        assert!(b[n1 + 1].plain().starts_with("inline"), "{txt}");
    }

    #[test]
    fn search_is_case_insensitive() {
        assert_eq!(find_all("Hello hello HÉLLO", "héllo"), vec![(12, 18)]);
        assert_eq!(find_all("aaa", "aa"), vec![(0, 2)]);
        assert_eq!(find_all("Hello hello", "HELLO"), vec![(0, 5), (6, 11)]);
    }
}
