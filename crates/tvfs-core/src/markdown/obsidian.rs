//! Obsidian's Markdown extras for the native reader, like the web reader (`mdReaderClient/reader.js`):
//! %%comments%%, ^[inline footnotes], ==highlights==, #tags, custom task statuses ([/] [-] [>] ...), ^block ids,
//! [[#Heading]] / [[#^block]] links and ![[...]] embeds of this note. Callouts, properties, footnotes, wiki links and
//! the allowed HTML are handled while the events are read (`markdown.rs`).

use super::{Block, BlockKind, Span, CODE, DIM, MARK, TAG, WIKI};

/// `\=` and `\#` until the spans are finished: an escaped `==` / `#` must not start a highlight or a tag.
const ESC_EQ: char = '\u{e000}';
const ESC_HASH: char = '\u{e001}';
/// Prefix of the links of wiki links to this note (resolved to a heading / block anchor at the end).
pub(super) const WIKI_HERE: &str = "#wiki:";

/// Callout kinds: (names, colour like Obsidian's default theme, icon). The icons are characters the common system
/// fonts have (pencil, ballot box, cross mark, trigram and the like showed as empty boxes in the reader).
const CALLOUTS: &[(&[&str], u32, &str)] = &[
    (&["note"], 0x086ddd, "\u{25cf}"),
    (&["abstract", "summary", "tldr"], 0x00bfbc, "\u{2261}"),
    (&["info"], 0x086ddd, "\u{24d8}"),
    (&["todo"], 0x086ddd, "\u{2606}"),
    (&["tip", "hint", "important"], 0x00bfbc, "\u{2605}"),
    (&["success", "check", "done"], 0x08b94e, "\u{2713}"),
    (&["question", "help", "faq"], 0xec7500, "?"),
    (&["warning", "caution", "attention"], 0xec7500, "\u{26a0}"),
    (&["failure", "fail", "missing"], 0xe93147, "\u{d7}"),
    (&["danger", "error"], 0xe93147, "!!"),
    (&["bug"], 0xe93147, "*"),
    (&["example"], 0x7852ee, "\u{203a}"),
    (&["quote", "cite"], 0x9e9e9e, "\u{201c}"),
];

/// Colour and icon of a callout type (unknown types look like a note).
pub(super) fn callout_style(kind: &str) -> (u32, &'static str) {
    let k = kind.to_lowercase();
    CALLOUTS.iter().find(|(names, _, _)| names.contains(&k.as_str())).map(|(_, c, i)| (*c, *i)).unwrap_or((0x086ddd, "\u{270e}"))
}

/// `[!type]` / `[!type]+` / `[!type]-` at the start of a quote's first line: (type, fold, the rest of the text).
pub(super) fn callout_marker(text: &str) -> Option<(String, u8, String)> {
    let t = text.trim_start();
    let rest = t.strip_prefix("[!")?;
    let end = rest.find(']')?;
    let kind = &rest[..end];
    if kind.is_empty() || kind.chars().any(char::is_whitespace) {
        return None;
    }
    let mut after = &rest[end + 1..];
    let fold = match after.chars().next() {
        Some('-') => 2,
        Some('+') => 1,
        _ => 0,
    };
    if fold > 0 {
        after = &after[1..];
    }
    Some((kind.to_owned(), fold, after.trim_start_matches([' ', '\t']).to_owned()))
}

/// The source before parsing: comments out, escaped `=` / `#` kept apart, inline footnotes turned into numbered
/// ones (`^[text]` -> `[^__i1]` plus a definition at the end). Fenced code stays as it is.
pub(super) fn prepare(src: &str) -> String {
    let mut out = String::with_capacity(src.len() + 64);
    let mut buf = String::new();
    let mut notes: Vec<String> = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for line in src.split_inclusive('\n') {
        // a fence may sit inside a quote / callout ("> ```")
        let inner = line.trim_start_matches(['>', ' ', '\t']);
        let run = |ch: char| inner.chars().take_while(|c| *c == ch).count();
        let (tick, tilde) = (run('`'), run('~'));
        let opener = if tick >= 3 { Some(('`', tick)) } else if tilde >= 3 { Some(('~', tilde)) } else { None };
        match fence {
            Some((ch, n)) => {
                out.push_str(line);
                if opener.is_some_and(|(c, m)| c == ch && m >= n) && inner.trim_end().chars().all(|c| c == ch) {
                    fence = None;
                }
            }
            None if opener.is_some() => {
                flush(&mut buf, &mut out, &mut notes);
                fence = opener;
                out.push_str(line);
            }
            None => buf.push_str(line),
        }
    }
    flush(&mut buf, &mut out, &mut notes);
    for (i, n) in notes.iter().enumerate() {
        out.push_str(&format!("\n\n[^__i{}]: {}\n", i + 1, n));
    }
    out
}

fn flush(buf: &mut String, out: &mut String, notes: &mut Vec<String>) {
    if buf.is_empty() {
        return;
    }
    let text = strip_comments(buf);
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        // inline code is copied as it is
        if c == '`' {
            let n = chars[i..].iter().take_while(|x| **x == '`').count();
            let close = (i + n..chars.len()).find(|&j| chars[j..].iter().take_while(|x| **x == '`').count() == n && (j == 0 || chars[j - 1] != '`'));
            let end = close.map_or(i + n, |j| j + n);
            out.extend(&chars[i..end]);
            i = end;
            continue;
        }
        if c == '\\' && i + 1 < chars.len() && (chars[i + 1] == '=' || chars[i + 1] == '#') {
            out.push(if chars[i + 1] == '=' { ESC_EQ } else { ESC_HASH });
            i += 2;
            continue;
        }
        if c == '^' && chars.get(i + 1) == Some(&'[') {
            // ^[note], one level of brackets inside, on one line
            let mut depth = 0;
            let mut end = None;
            for (j, ch) in chars.iter().enumerate().skip(i + 1) {
                match ch {
                    '[' => depth += 1,
                    ']' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(j);
                            break;
                        }
                    }
                    '\n' => break,
                    _ => {}
                }
            }
            if let Some(e) = end.filter(|e| *e > i + 2) {
                notes.push(chars[i + 2..e].iter().collect());
                out.push_str(&format!("[^__i{}]", notes.len()));
                i = e + 1;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    buf.clear();
}

/// `%%comment%%` is hidden in Obsidian's reading view (also over several lines).
fn strip_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(a) = rest.find("%%") {
        let Some(b) = rest[a + 2..].find("%%") else { break };
        out.push_str(&rest[..a]);
        rest = &rest[a + 2 + b + 2..];
    }
    out.push_str(rest);
    out
}

/// ==highlights== (also over several styled runs) and #tags in the inline text of a block, then the escaped
/// characters back. Code keeps its text as written.
pub(super) fn inline_extras(spans: Vec<Span>) -> Vec<Span> {
    // an odd "==" at the end has no partner: it stays text
    let total: usize = spans.iter().filter(|s| s.style & CODE == 0).map(|s| s.text.matches("==").count()).sum();
    let usable = total - total % 2;
    let mut seen = 0;
    let mut out: Vec<Span> = Vec::with_capacity(spans.len());
    let mut marking = false;
    for s in spans {
        if s.style & CODE != 0 {
            let text = restore_code(&s.text);
            out.push(Span { text, style: s.style | if marking { MARK } else { 0 }, ..s });
            continue;
        }
        let parts: Vec<&str> = s.text.split("==").collect();
        let mut text_part = String::new();
        for (k, part) in parts.iter().enumerate() {
            if k > 0 {
                seen += 1;
                if seen <= usable {
                    emit(&mut out, &s, std::mem::take(&mut text_part), marking);
                    marking = !marking;
                } else {
                    text_part.push_str("==");
                }
            }
            text_part.push_str(part);
        }
        emit(&mut out, &s, text_part, marking);
    }
    out
}

fn emit(out: &mut Vec<Span>, s: &Span, text: String, marking: bool) {
    if text.is_empty() {
        return;
    }
    let style = s.style | if marking { MARK } else { 0 };
    if s.link.is_some() || s.style & WIKI != 0 {
        push(out, Span { text: unescape(&text), style, ..s.clone() });
    } else {
        for (piece, tag) in split_tags(&text) {
            if tag {
                push(out, Span { text: unescape(&piece), style: style | TAG, ..s.clone() });
                continue;
            }
            for (part, url) in split_urls(&piece) {
                push(out, Span { text: unescape(&part), style, link: url, ..s.clone() });
            }
        }
    }
}

/// Bare web addresses in text become links (GitHub-flavoured Markdown's autolinks, as on the web).
fn split_urls(text: &str) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    let mut rest = text;
    loop {
        let start = ["https://", "http://"].iter().filter_map(|p| rest.find(p)).min();
        let Some(at) = start.filter(|&at| at == 0 || !rest[..at].ends_with(|c: char| c.is_alphanumeric())) else {
            if !rest.is_empty() {
                out.push((rest.to_owned(), None));
            }
            return out;
        };
        let len = rest[at..].find(|c: char| c.is_whitespace() || c == '<').unwrap_or(rest.len() - at);
        let mut url = &rest[at..at + len];
        // punctuation that ends the sentence is not part of the address
        while let Some(c) = url.chars().last() {
            let unbalanced = c == ')' && url.matches('(').count() < url.matches(')').count();
            if matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"') || unbalanced {
                url = &url[..url.len() - c.len_utf8()];
            } else {
                break;
            }
        }
        if url.len() <= "https://".len() {
            out.push((rest[..at + len].to_owned(), None));
            rest = &rest[at + len..];
            continue;
        }
        if at > 0 {
            out.push((rest[..at].to_owned(), None));
        }
        out.push((url.to_owned(), Some(url.to_owned())));
        rest = &rest[at + url.len()..];
    }
}

fn unescape(s: &str) -> String {
    s.replace(ESC_EQ, "=").replace(ESC_HASH, "#")
}

/// Restores the escaped characters in code and in text that went through no inline pass.
pub(super) fn restore_code(s: &str) -> String {
    s.replace(ESC_EQ, "\\=").replace(ESC_HASH, "\\#")
}

fn push(out: &mut Vec<Span>, span: Span) {
    if let Some(last) = out.last_mut() {
        if last.style == span.style && last.link == span.link && last.color == span.color {
            last.text.push_str(&span.text);
            return;
        }
    }
    out.push(span);
}

/// `#tag` pieces of a text: a tag follows a blank, "(" or the start, and needs one character that is not a digit.
fn split_tags(text: &str) -> Vec<(String, bool)> {
    let tag_char = |c: char| c.is_alphanumeric() || c == '_' || c == '/' || c == '-';
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut plain = String::new();
    let mut i = 0;
    while i < chars.len() {
        let starts = chars[i] == '#' && (i == 0 || chars[i - 1].is_whitespace() || chars[i - 1] == '(');
        if starts {
            let len = chars[i + 1..].iter().take_while(|c| tag_char(**c)).count();
            let body = &chars[i + 1..i + 1 + len];
            if len > 0 && body.iter().any(|c| !c.is_ascii_digit()) {
                if !plain.is_empty() {
                    out.push((std::mem::take(&mut plain), false));
                }
                out.push((std::iter::once('#').chain(body.iter().copied()).collect(), true));
                i += 1 + len;
                continue;
            }
        }
        plain.push(chars[i]);
        i += 1;
    }
    if !plain.is_empty() {
        out.push((plain, false));
    }
    out
}

/// `- [/] text`: Obsidian's custom task statuses (pulldown-cmark knows only `[ ]` and `[x]`)
pub(super) fn custom_status(b: &mut Block) {
    if b.marker.is_empty() || b.task.is_some() {
        return;
    }
    let Some(first) = b.spans.first_mut() else { return };
    if first.style & CODE != 0 {
        return;
    }
    let mut it = first.text.chars();
    if let (Some('['), Some(c), Some(']'), Some(' ' | '\t')) = (it.next(), it.next(), it.next(), it.next()) {
        if !c.is_whitespace() && c != 'x' && c != 'X' {
            b.status = Some(c);
            first.text = first.text[3 + c.len_utf8()..].to_owned();
            if first.text.is_empty() {
                b.spans.remove(0);
            }
        }
    }
}

/// Anchor of a heading, like the web reader's: "h-" + the text in lowercase with runs of other characters as "-".
pub(super) fn slug(text: &str) -> String {
    let mut s = String::new();
    let mut dash = false;
    for c in text.trim().to_lowercase().chars() {
        if c.is_alphanumeric() {
            if dash && !s.is_empty() {
                s.push('-');
            }
            dash = false;
            s.push(c);
        } else {
            dash = true;
        }
    }
    if s.is_empty() {
        s.push_str("section");
    }
    format!("h-{s}")
}

/// After the blocks are complete: ^block ids, heading anchors, links to this note's headings / blocks, embeds.
pub(super) fn finish(mut blocks: Vec<Block>) -> Vec<Block> {
    // ^block-id at the end of a block names it; on a line of its own it names the block above
    let mut i = 0;
    while i < blocks.len() {
        let id = block_id(&mut blocks[i]);
        if let Some(id) = id {
            let empty = blocks[i].kind == BlockKind::Paragraph && blocks[i].plain().trim().is_empty() && blocks[i].marker.is_empty();
            if empty && i > 0 {
                blocks.remove(i);
                // the whole paragraph above (its first line)
                let mut j = i - 1;
                while j > 0 && blocks[j].cont {
                    j -= 1;
                }
                blocks[j].anchors.push(format!("b-{id}"));
                continue;
            }
            let mut j = i;
            while j > 0 && blocks[j].cont {
                j -= 1;
            }
            blocks[j].anchors.push(format!("b-{id}"));
        }
        i += 1;
    }
    // headings: anchors, and top-level ones fold
    let mut used: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for b in blocks.iter_mut().filter(|b| b.kind == BlockKind::Heading) {
        let base = slug(&b.plain());
        let n = used.entry(base.clone()).or_insert(0);
        *n += 1;
        b.anchors.insert(0, if *n == 1 { base } else { format!("{base}-{n}") });
        if b.quote == 0 && b.indent == 0 && b.groups.is_empty() {
            b.fold = 1;
        }
    }
    // [[#Heading]] / [[#^block]]: a link to the anchor, otherwise just the name
    let heading_of = |blocks: &[Block], text: &str| -> Option<String> {
        let want = text.trim().to_lowercase();
        blocks.iter().find(|b| b.kind == BlockKind::Heading && b.plain().trim().to_lowercase() == want).map(|b| b.anchors[0].clone())
    };
    let resolve = |blocks: &[Block], target: &str| -> Option<String> {
        let (note, sub) = target.split_once('#')?;
        if !note.trim().is_empty() {
            return None;
        }
        let sub = sub.trim();
        match sub.strip_prefix('^') {
            Some(id) => blocks.iter().find(|b| b.anchors.iter().any(|a| a == &format!("b-{id}"))).map(|_| format!("b-{id}")),
            None => heading_of(blocks, sub),
        }
    };
    let snapshot = blocks.clone();
    for b in blocks.iter_mut() {
        let fix = |s: &mut Span| {
            if let Some(target) = s.link.as_ref().and_then(|l| l.strip_prefix(WIKI_HERE)) {
                s.link = resolve(&snapshot, target).map(|a| format!("#{a}"));
            }
        };
        b.spans.iter_mut().for_each(fix);
        for row in b.rows.iter_mut() {
            for cell in row.iter_mut() {
                cell.iter_mut().for_each(fix);
            }
        }
    }
    // ![[#Heading]] / ![[#^block]]: a copy of that part of the note follows the block that embeds it
    let mut out = Vec::with_capacity(blocks.len());
    // each embed is a box of its own: a group id no callout uses
    let mut next_group = blocks.iter().flat_map(|b| b.groups.iter().copied().chain(b.title_of)).max().map_or(0, |g| g + 1);
    for b in blocks.iter() {
        // a line holding only the embed is not shown itself (its anchors move to the embed's label)
        let bare = b.kind == BlockKind::Paragraph && !b.embeds.is_empty() && b.marker.is_empty() && b.task.is_none()
            && b.spans.iter().all(|s| s.text.trim().is_empty());
        let mut anchors = if bare { b.anchors.clone() } else { Vec::new() };
        if !bare {
            out.push(b.clone());
        }
        for target in &b.embeds {
            let parts = embed_parts(&blocks, target);
            if parts.is_empty() {
                continue;
            }
            let label = match target.trim_start_matches('#').strip_prefix('^') {
                Some(id) => format!("\u{203a} Block {id}"),
                None => format!("\u{203a} {}", target.trim_start_matches('#')),
            };
            let base_quote = b.quote + 1;
            let g = next_group;
            next_group += 1;
            out.push(Block {
                spans: vec![Span { text: label, style: DIM | super::STRONG, ..Default::default() }],
                quote: base_quote,
                indent: b.indent,
                ccolor: super::EMBED_COLOR,
                groups: vec![g],
                title_of: Some(g),
                anchors: std::mem::take(&mut anchors),
                ..Default::default()
            });
            for p in parts {
                let mut c = p.clone();
                c.anchors.clear();
                c.embeds.clear();
                c.fold = 0;
                c.title_of = None;
                c.groups = vec![g];
                c.quote += base_quote;
                c.indent += b.indent;
                if c.ccolor == 0 {
                    c.ccolor = super::EMBED_COLOR;
                }
                out.push(c);
            }
        }
    }
    out
}

/// The blocks an embed shows: a heading with its section, or a named block (a whole callout when the id ends it).
fn embed_parts<'a>(blocks: &'a [Block], target: &str) -> Vec<&'a Block> {
    let sub = target.trim_start_matches('#').trim();
    if let Some(id) = sub.strip_prefix('^') {
        let anchor = format!("b-{id}");
        let Some(at) = blocks.iter().position(|b| b.anchors.contains(&anchor)) else { return Vec::new() };
        // the id closes a callout: the whole callout
        if let Some(&g) = blocks[at].groups.last() {
            let end = (at + 1..blocks.len()).find(|&k| !blocks[k].cont).unwrap_or(blocks.len());
            let last_of_group = blocks.get(end).is_none_or(|n| !n.groups.contains(&g));
            if last_of_group {
                return blocks.iter().filter(|b| b.groups.contains(&g)).collect();
            }
        }
        let mut v = vec![&blocks[at]];
        v.extend(blocks[at + 1..].iter().take_while(|b| b.cont));
        return v;
    }
    let want = sub.to_lowercase();
    let Some(at) = blocks.iter().position(|b| b.kind == BlockKind::Heading && b.plain().trim().to_lowercase() == want) else { return Vec::new() };
    let level = blocks[at].level;
    let mut v = vec![&blocks[at]];
    v.extend(blocks[at + 1..].iter().take_while(|b| !(b.kind == BlockKind::Heading && b.level <= level && b.quote == 0)));
    v
}

/// Takes a trailing ` ^block-id` off a block's text.
fn block_id(b: &mut Block) -> Option<String> {
    if !matches!(b.kind, BlockKind::Paragraph | BlockKind::Heading) {
        return None;
    }
    let last = b.spans.last_mut()?;
    if last.style & CODE != 0 || last.link.is_some() {
        return None;
    }
    let t = last.text.trim_end();
    let caret = t.rfind('^')?;
    let id = &t[caret + 1..];
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    let before = &t[..caret];
    if !(before.is_empty() || before.ends_with(char::is_whitespace)) {
        return None;
    }
    let id = id.to_owned();
    last.text = before.trim_end().to_owned();
    if last.text.is_empty() {
        b.spans.pop();
    }
    Some(id)
}

/// Small digits and signs for <sub> / <sup> (the reader's text has no smaller font inside a line).
pub(super) fn script(text: &str, sup: bool) -> String {
    const SUP: [(char, char); 15] = [('0', '⁰'), ('1', '¹'), ('2', '²'), ('3', '³'), ('4', '⁴'), ('5', '⁵'), ('6', '⁶'), ('7', '⁷'), ('8', '⁸'), ('9', '⁹'), ('+', '⁺'), ('-', '⁻'), ('=', '⁼'), ('(', '⁽'), (')', '⁾')];
    const SUB: [(char, char); 15] = [('0', '₀'), ('1', '₁'), ('2', '₂'), ('3', '₃'), ('4', '₄'), ('5', '₅'), ('6', '₆'), ('7', '₇'), ('8', '₈'), ('9', '₉'), ('+', '₊'), ('-', '₋'), ('=', '₌'), ('(', '₍'), (')', '₎')];
    let table = if sup { &SUP } else { &SUB };
    text.chars().map(|c| table.iter().find(|(a, _)| *a == c).map_or(c, |(_, b)| *b)).collect()
}

/// Footnote number as small digits.
pub(super) fn sup_number(n: usize) -> String {
    script(&n.to_string(), true)
}

#[allow(dead_code)]
pub(super) fn is_wiki(s: &Span) -> bool {
    s.style & WIKI != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_strips_comments_and_moves_inline_notes() {
        let p = prepare("a %%hidden%% b ^[side note] c\n```\n%%kept%% ^[kept]\n```\n");
        assert!(p.starts_with("a  b [^__i1] c\n```\n%%kept%% ^[kept]\n```\n"), "{p}");
        assert!(p.ends_with("[^__i1]: side note\n"), "{p}");
    }

    #[test]
    fn bare_urls() {
        assert_eq!(
            split_urls("See https://e.x/a_(b). and http://f.y, end"),
            vec![
                ("See ".into(), None),
                ("https://e.x/a_(b)".into(), Some("https://e.x/a_(b)".into())),
                (". and ".into(), None),
                ("http://f.y".into(), Some("http://f.y".into())),
                (", end".into(), None),
            ]
        );
        assert_eq!(split_urls("xhttps://no"), vec![("xhttps://no".into(), None)]);
    }

    #[test]
    fn tags_and_highlights() {
        let s = inline_extras(vec![Span { text: "a ==mark== #tag #123 x#no".into(), ..Default::default() }]);
        let styled: Vec<(&str, u16)> = s.iter().map(|s| (s.text.as_str(), s.style)).collect();
        assert_eq!(styled, vec![("a ", 0), ("mark", MARK), (" ", 0), ("#tag", TAG), (" #123 x#no", 0)]);
    }

    #[test]
    fn markers() {
        assert_eq!(callout_marker("[!tip]- Folded"), Some(("tip".into(), 2, "Folded".into())));
        assert_eq!(callout_marker("[!note]"), Some(("note".into(), 0, String::new())));
        assert_eq!(callout_marker("[not a callout]"), None);
        assert_eq!(slug("Expiry and access"), "h-expiry-and-access");
        assert_eq!(script("H2O x2", false), "H₂O x₂");
    }
}
