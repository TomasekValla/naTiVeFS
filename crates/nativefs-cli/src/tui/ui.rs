//! Drawing. Every screen is a function of `App`; clickable areas are recorded in `app.hits`.

use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use ratatui::Frame;
use tvfs_core::fmt::{fmt_bytes, fmt_speed_mbs, fmt_time};
use tvfs_core::upload::{Phase, RunStatus};

use super::app::*;
use super::dl::DlPhase;
use crate::download::{speed_text, Choice, FileState};
use tvfs_core::upload::clock::elapsed_text;
use super::picker::Kind;
use crate::expiry;

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
/// Block letters for the big shadowed logo: solid blocks get the TVFS gradient, the box-drawing edges are the drop
/// shadow. Lower case letters start one row lower, so "naTiVeFS" keeps its casing. Every glyph is 7 rows of equal width.
fn glyph(c: char) -> [&'static str; 7] {
    match c {
        'n' => ["        ", "██████╗ ", "██╔══██╗", "██║  ██║", "██║  ██║", "██║  ██║", "╚═╝  ╚═╝"],
        'a' => ["        ", "██████╗ ", "╚════██╗", " ██████║", "██╔══██║", "╚██████║", " ╚═════╝"],
        'T' => ["████████╗", "╚══██╔══╝", "   ██║   ", "   ██║   ", "   ██║   ", "   ██║   ", "   ╚═╝   "],
        'i' => ["██╗", "╚═╝", "██╗", "██║", "██║", "██║", "╚═╝"],
        'V' => ["██╗   ██╗", "██║   ██║", "██║   ██║", "██║   ██║", "╚██╗ ██╔╝", " ╚████╔╝ ", "  ╚═══╝  "],
        'e' => ["        ", " █████╗ ", "██╔══██╗", "███████║", "██╔════╝", "╚██████╗", " ╚═════╝"],
        'F' => ["███████╗", "██╔════╝", "█████╗  ", "██╔══╝  ", "██║     ", "██║     ", "╚═╝     "],
        'S' => ["███████╗", "██╔════╝", "███████╗", "╚════██║", "     ██║", "███████║", "╚══════╝"],
        '-' => ["      ", "      ", "      ", "█████╗", "╚════╝", "      ", "      "],
        'C' => [" ██████╗", "██╔════╝", "██║     ", "██║     ", "██║     ", "╚██████╗", " ╚═════╝"],
        'L' => ["██╗     ", "██║     ", "██║     ", "██║     ", "██║     ", "███████╗", "╚══════╝"],
        'I' => ["██╗", "██║", "██║", "██║", "██║", "██║", "╚═╝"],
        _ => [" "; 7],
    }
}

/// The seven rows of `word` in block letters.
fn big_rows(word: &str) -> [String; 7] {
    std::array::from_fn(|r| word.chars().map(|c| glyph(c)[r]).collect())
}

const LOGO: &str = "naTiVeFS-CLI";

/// The header's height: the big logo when the terminal is tall enough (on a narrow one, a phone, it slides), else
/// the name on one line.
fn logo_kind(width: u16, height: u16) -> u16 {
    if height >= 26 && width >= 30 {
        8
    } else {
        1
    }
}

/// How far the big logo is slid on a terminal narrower than it: it rests at the start, slides to the end, rests and
/// slides back, for a few rounds after each screen change, then stays at the start (no redraws while idle).
fn logo_offset(app: &mut App, overflow: usize) -> usize {
    if overflow == 0 {
        return 0;
    }
    const REST: usize = 14; // steps standing still at each end
    const ROUNDS: usize = 3;
    let travel = overflow.div_ceil(2); // two columns per step
    let round = 2 * (REST + travel);
    let step = (app.marquee_start.elapsed().as_millis() / crate::tui::app::MARQUEE_STEP_MS as u128) as usize;
    if step >= ROUNDS * round {
        return 0;
    }
    app.marquee_active = true;
    let p = step % round;
    let off = if p < REST {
        0
    } else if p < REST + travel {
        (p - REST) * 2
    } else if p < 2 * REST + travel {
        overflow
    } else {
        overflow.saturating_sub((p - 2 * REST - travel) * 2)
    };
    off.min(overflow)
}

/// Cut a string to a display width, with an ellipsis.
pub fn fit(s: &str, w: usize) -> String {
    let width = |t: &str| Line::raw(t.to_owned()).width();
    if width(s) <= w {
        return s.to_owned();
    }
    let mut out = String::new();
    for c in s.chars() {
        if width(&out) + width(&c.to_string()) + 1 > w {
            break;
        }
        out.push(c);
    }
    out.push('…');
    out
}

fn width(s: &str) -> usize {
    Line::raw(s.to_owned()).width()
}

fn pad_right(s: &str, w: usize) -> String {
    let n = width(s);
    format!("{s}{}", " ".repeat(w.saturating_sub(n)))
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

pub fn draw(app: &mut App, f: &mut Frame) {
    app.hits.clear();
    app.marquee_active = false;
    let area = f.area();
    f.render_widget(Block::new().style(Style::new().bg(app.theme.bg).fg(app.theme.text)), area);
    // below this nothing useful fits; anything larger just lays out at whatever size the terminal has
    if area.width < 16 || area.height < 8 {
        let p = Paragraph::new("Window too small.\nMake the terminal bigger.").alignment(Alignment::Center);
        f.render_widget(p, centered(area, area.width, 2));
        return;
    }
    // the big shadowed logo when there is room for it (and the screens below it), the small one on a phone, else one line
    let head_h = logo_kind(area.width, area.height);
    let [head, status, body, foot] = Layout::vertical([Constraint::Length(head_h), Constraint::Length(1), Constraint::Min(5), Constraint::Length(1)]).areas(area);
    draw_header(app, f, head);
    draw_status(app, f, status);
    let body = Rect::new(body.x + 1, body.y, body.width.saturating_sub(2), body.height);
    let body = centered(body, 110, body.height);
    // "‹ Back" row on top of the screens that have a way back (Up from the first item reaches it)
    let body = if app.screen.has_back() && body.height > 6 {
        draw_back(app, f, Rect::new(body.x, body.y, body.width, 1));
        Rect::new(body.x, body.y + 1, body.width, body.height - 1)
    } else {
        body
    };
    match app.screen {
        Screen::Login => draw_login(app, f, body),
        Screen::Menu => draw_menu(app, f, body),
        Screen::Picker => draw_picker(app, f, body),
        Screen::Options => draw_options(app, f, body),
        Screen::Uploading => draw_uploading(app, f, body),
        Screen::Result => draw_result(app, f, body),
        Screen::Recent => draw_recent(app, f, body),
        Screen::Settings => draw_settings(app, f, body),
        Screen::SystemPick => draw_system_pick(app, f, body),
        Screen::Download => draw_download(app, f, body),
    }
    draw_footer(app, f, foot);
    if let Some((text, _, bad)) = &app.toast {
        let w = (width(text) as u16 + 4).min(area.width);
        let r = Rect::new(area.x + (area.width - w) / 2, foot.y.saturating_sub(2), w, 1);
        f.render_widget(Clear, r);
        let color = if *bad { app.theme.bad } else { app.theme.good };
        f.render_widget(Paragraph::new(format!(" {} ", fit(text, (w as usize).saturating_sub(2)))).alignment(Alignment::Center).style(Style::new().fg(app.theme.bg).bg(color).add_modifier(Modifier::BOLD)), r);
    }
    if app.theme.christmas {
        draw_snow(app, f, area);
    }
}

/// Subtle Christmas snowfall over empty background cells (never overwrites text, borders, or spaces inside labels).
pub(super) fn draw_snow(app: &App, f: &mut Frame, area: Rect) {
    let (w, h) = (area.width as usize, area.height as usize);
    if w < 3 || h < 4 {
        return;
    }
    let count = (w * h / 65).clamp(10, 80);
    let bg = app.theme.bg;
    let status_y = area.y + logo_kind(area.width, area.height);
    let foot_y = area.y + area.height - 1;
    let buf = f.buffer_mut();
    let is_border = |s: &str| matches!(s, "│" | "╭" | "╮" | "╰" | "╯" | "├" | "┤");
    // for each row, never place snow inside the horizontal span of a bordered panel
    let mut blocked: Vec<Option<(u16, u16)>> = Vec::with_capacity(h);
    for row in 0..h as u16 {
        let y = area.y + row;
        let (mut lo, mut hi) = (None, None);
        for col in 0..w as u16 {
            let x = area.x + col;
            if is_border(buf[(x, y)].symbol()) {
                lo.get_or_insert(x);
                hi = Some(x);
            }
        }
        blocked.push(lo.zip(hi));
    }
    let empty = |b: &ratatui::buffer::Buffer, x: u16, y: u16| {
        let c = &b[(x, y)];
        c.symbol() == " " && c.bg == bg
    };
    for i in 0..count {
        let seed = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(0xBF58_476D_1CE4_E5B9);
        let speed = 1 + ((seed >> 8) % 2) as usize;
        let x0 = ((seed >> 16) % w as u64) as usize;
        let y0 = ((seed >> 32) % h as u64) as usize;
        let step = app.frame as usize;
        let y = area.y + ((y0 + step * speed / 2) % h) as u16;
        if y == status_y || y == foot_y {
            continue;
        }
        let sway = (((step + i * 3) / 4) % 4) as isize;
        let dx: isize = match sway {
            1 => 1,
            3 => -1,
            _ => 0,
        };
        let x = area.x + ((x0 as isize + dx).rem_euclid(w as isize)) as u16;
        if blocked[(y - area.y) as usize].is_some_and(|(lo, hi)| x >= lo && x <= hi) {
            continue;
        }
        let (glyph, bright) = match i % 3 {
            0 => ("*", true),
            1 => ("·", true),
            _ => (".", false),
        };
        let left_ok = x == area.x || empty(buf, x - 1, y);
        let right_ok = x + 1 >= area.x + area.width || empty(buf, x + 1, y);
        if empty(buf, x, y) && left_ok && right_ok {
            let cell = &mut buf[(x, y)];
            cell.set_symbol(glyph);
            cell.set_fg(app.theme.snow(bright));
        }
    }
}

fn draw_back(app: &mut App, f: &mut Frame, r: Rect) {
    let focus = app.back_focus == Some(app.screen);
    let style = if focus { Style::new().bg(app.theme.sel_bg).fg(app.theme.text).add_modifier(Modifier::BOLD) } else { Style::new().fg(app.theme.dim) };
    f.render_widget(Paragraph::new(Line::styled(pad_right("  ‹ Back", r.width as usize), style)), r);
    app.hits.push((r, Hit::Back));
}

fn draw_header(app: &mut App, f: &mut Frame, r: Rect) {
    let t = app.theme.clone();
    let t = &t;
    let version = Line::styled(format!("v{}  ·  {}", env!("CARGO_PKG_VERSION"), super::theme::wordmark()), Style::new().fg(t.dim));
    if r.height >= 8 {
        // one empty row above, so the logo never touches the terminal's top edge
        let r = Rect::new(r.x, r.y + 1, r.width, r.height - 1);
        let rows = big_rows(LOGO);
        let logo_w = rows[0].chars().count();
        let total = logo_w.max(1) as f32;
        let avail = (r.width as usize).saturating_sub(4);
        let off = logo_offset(app, logo_w.saturating_sub(avail));
        let lines: Vec<Line> = rows
            .iter()
            .map(|row| {
                let mut v = vec![Span::raw("  ")];
                v.extend(row.chars().enumerate().skip(off).take(avail).map(|(i, c)| {
                    let x = i as f32 / total;
                    let style = if c == '█' {
                        Style::new().fg(t.grad(x)).add_modifier(Modifier::BOLD)
                    } else {
                        Style::new().fg(t.grad_shade(x, if t.light { 0.45 } else { 0.38 }))
                    };
                    Span::styled(c.to_string(), style)
                }));
                Line::from(v)
            })
            .collect();
        f.render_widget(Paragraph::new(lines), r);
        let mut tag = vec![Line::raw(""); 6];
        // the version sits right of the logo's bottom row, only when it does not touch it
        if (r.width as usize) >= 2 + logo_w + 3 + version.width() + 2 {
            tag.push(version);
        }
        f.render_widget(Paragraph::new(tag).alignment(Alignment::Right), Rect::new(r.x, r.y, r.width.saturating_sub(2), r.height));
    } else {
        let name = LOGO;
        let total = name.chars().count() as f32;
        let mut spans = vec![Span::raw("  ")];
        for (i, c) in name.chars().enumerate() {
            spans.push(Span::styled(c.to_string(), Style::new().fg(t.grad(i as f32 / total)).add_modifier(Modifier::BOLD)));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), r);
        if (r.width as usize) >= 2 + name.chars().count() + 3 + version.width() + 2 {
            f.render_widget(Paragraph::new(version).alignment(Alignment::Right), Rect::new(r.x, r.y, r.width.saturating_sub(2), 1));
        }
    }
}

fn draw_status(app: &App, f: &mut Frame, r: Rect) {
    let t = &app.theme;
    let s = &app.status;
    let mut spans = vec![Span::raw("  ")];
    if app.user.is_none() {
        spans.push(Span::styled("not logged in", Style::new().fg(t.dim)));
    } else if !s.checked {
        spans.push(Span::styled("connecting…", Style::new().fg(t.dim)));
    } else if s.online {
        spans.push(Span::styled("● online", Style::new().fg(t.good)));
        if let Some(ms) = s.latency_ms {
            spans.push(Span::styled(format!("  {ms} ms"), Style::new().fg(t.dim)));
        }
        if !s.used.is_empty() {
            // only the used space, like the app and the web: the storage has no fixed size to show "of N GB" against
            spans.push(Span::styled(format!("  ·  used {}", s.used), Style::new().fg(t.dim)));
        }
    } else {
        spans.push(Span::styled("● offline", Style::new().fg(t.bad)));
    }
    if let Some(u) = &app.user {
        spans.push(Span::styled(format!("  ·  {u}"), Style::new().fg(t.accent)));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), r);
}

fn draw_footer(app: &App, f: &mut Frame, r: Rect) {
    let hints: &[(&str, &str)] = match app.screen {
        Screen::Login => &[("Tab", "switch field"), ("Enter", "log in"), ("^D", "download a link, no login"), ("Esc", "quit")],
        Screen::Menu => &[("↑↓", "move"), ("Enter", "open"), ("u r d s l q", "shortcuts")],
        Screen::Picker if app.folder_for.is_some() => &[("type", "filter"), ("Enter", "open"), ("Tab", "use this folder"), ("Esc", "cancel")],
        Screen::Picker => &[("type", "filter"), ("Space", "select"), ("Enter", "open"), ("Tab", "continue"), ("^O", "system dialog"), ("Esc/←", "back")],
        Screen::Options => &[("←→", "change"), ("↑↓", "row"), ("Enter", "start upload"), ("Esc", "back")],
        Screen::Uploading => &[("p", "pause"), ("c", "cancel")],
        Screen::Result => &[("↑↓", "move"), ("Enter", "copy"), ("o", "open"), ("n", "new upload"), ("m/←", "menu")],
        Screen::Recent => &[("↑↓", "move"), ("Enter", "copy"), ("l/s", "plain/styled"), ("o", "open"), ("r", "refresh"), ("d", "delete"), ("Esc/←", "back")],
        Screen::Settings => &[("↑↓", "move"), ("Enter/←→", "change"), ("Esc", "back")],
        Screen::SystemPick => &[("Enter", "choose files"), ("f", "choose a folder"), ("t", "terminal browser"), ("Esc/←", "back")],
        Screen::Download => match app.dl.phase {
            DlPhase::Link => &[("type/paste", "the link"), ("Enter", "open it"), ("^U", "clear"), ("Esc", "back")],
            DlPhase::Resolving => &[("Esc", "stop")],
            DlPhase::Choose => &[("↑↓", "move"), ("Enter", "download"), ("a", "all"), ("z", "ZIP"), ("f", "folder"), ("Esc/←", "another link")],
            DlPhase::Running => &[("c", "cancel")],
            DlPhase::Done => &[("o", "open the folder"), ("n", "another link"), ("Esc", "back")],
        },
    };
    let t = &app.theme;
    if let (Screen::Recent, Some((_, name))) = (app.screen, &app.recent.pending_delete) {
        let q = format!(" Delete {}? ", fit(name, (r.width as usize).saturating_sub(14)));
        let spans = vec![
            Span::styled(q, Style::new().fg(t.bad).add_modifier(Modifier::BOLD)),
            Span::styled("y", Style::new().fg(t.accent).add_modifier(Modifier::BOLD)),
            Span::styled(" yes   ", Style::new().fg(t.dim)),
            Span::styled("n", Style::new().fg(t.accent).add_modifier(Modifier::BOLD)),
            Span::styled(" no", Style::new().fg(t.dim)),
        ];
        f.render_widget(Paragraph::new(Line::from(spans)), r);
        return;
    }
    // on a narrow terminal (a phone) the hints tighten instead of being cut: smaller gaps, then one word per hint,
    // then the keys alone
    let w = r.width as usize;
    let build = |gap: usize, words: Option<usize>| -> Vec<Span<'static>> {
        let mut spans = vec![Span::raw(" ")];
        for (k, d) in hints {
            spans.push(Span::styled(k.to_string(), Style::new().fg(t.accent).add_modifier(Modifier::BOLD)));
            let d: String = match words {
                Some(0) => String::new(),
                Some(n) => format!(" {}", d.split(' ').take(n).collect::<Vec<_>>().join(" ")),
                None => format!(" {d}"),
            };
            spans.push(Span::styled(format!("{d}{}", " ".repeat(gap)), Style::new().fg(t.dim)));
        }
        spans
    };
    let len = |v: &[Span]| v.iter().map(|s| s.content.chars().count()).sum::<usize>();
    let spans = [(3, None), (2, None), (2, Some(1)), (2, Some(0))]
        .into_iter()
        .map(|(g, wd)| build(g, wd))
        .find(|v| len(v) - 2 <= w)
        .unwrap_or_else(|| build(1, Some(0)));
    f.render_widget(Paragraph::new(Line::from(spans)), r);
}

fn panel<'a>(app: &App, title: &'a str) -> Block<'a> {
    Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(app.theme.border))
        .title(Span::styled(format!(" {title} "), Style::new().fg(app.theme.accent).add_modifier(Modifier::BOLD)))
}

fn spinner(app: &App) -> &'static str {
    SPINNER[(app.frame as usize) % SPINNER.len()]
}

// ── screens ─────────────────────────────────────────────────────────────

fn draw_login(app: &mut App, f: &mut Frame, body: Rect) {
    let r = centered(body, 56, 12.min(body.height));
    let t = app.theme.clone();
    f.render_widget(panel(app, "Log in to TVFS"), r);
    let inner = Rect::new(r.x + 3, r.y + 2, r.width.saturating_sub(6), r.height.saturating_sub(3));
    let field = |label: &str, value: String, active: bool| -> Vec<Line<'static>> {
        let style = if active { Style::new().fg(t.accent2) } else { Style::new().fg(t.dim) };
        let cursor = if active { "▏" } else { "" };
        vec![
            Line::styled(label.to_owned(), style),
            Line::from(vec![Span::styled(if active { "› " } else { "  " }, style), Span::styled(format!("{value}{cursor}"), Style::new().fg(t.text))]),
        ]
    };
    let mut lines = field("Username", app.login.user.clone(), app.login.field == 0);
    lines.push(Line::raw(""));
    lines.extend(field("Password", "•".repeat(app.login.pass.chars().count()), app.login.field == 1));
    lines.push(Line::raw(""));
    if app.login.busy {
        lines.push(Line::styled(format!("{} Logging in…", spinner(app)), Style::new().fg(t.accent)));
    } else if let Some(e) = &app.login.error {
        lines.push(Line::styled(fit(e, inner.width as usize), Style::new().fg(t.bad)));
    } else {
        lines.push(Line::styled("The login is shared with the naTiVeFS app.", Style::new().fg(t.dim)));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_menu(app: &mut App, f: &mut Frame, body: Rect) {
    let r = centered(body, 44, (MENU.len() as u16 * 2 + 3).min(body.height));
    f.render_widget(panel(app, "Menu"), r);
    for (i, (label, key)) in MENU.iter().enumerate() {
        let y = r.y + 2 + i as u16 * 2;
        if y >= r.y + r.height - 1 {
            break;
        }
        let row = Rect::new(r.x + 2, y, r.width.saturating_sub(4), 1);
        let sel = app.menu == i;
        let style = if sel { Style::new().bg(app.theme.sel_bg).fg(app.theme.text).add_modifier(Modifier::BOLD) } else { Style::new().fg(app.theme.text) };
        let line = Line::from(vec![
            Span::styled(if sel { " ▸ " } else { "   " }, Style::new().fg(app.theme.accent2)),
            Span::styled(pad_right(label, (row.width as usize).saturating_sub(6)), style),
            Span::styled(format!("{key} "), Style::new().fg(app.theme.dim)),
        ]);
        f.render_widget(Paragraph::new(line).style(if sel { Style::new().bg(app.theme.sel_bg) } else { Style::new() }), row);
        app.hits.push((row, Hit::Menu(i)));
    }
    // a new release: the notice under the menu, wrapped, as far as the room goes
    if let Some(n) = &app.update_notice {
        let below = (body.y + body.height).saturating_sub(r.y + r.height + 1);
        if below >= 2 {
            let w = body.width.min(72);
            let area = Rect::new(body.x + (body.width - w) / 2, r.y + r.height + 1, w, below.min(6));
            let text = crate::updates::message_for(n, true);
            f.render_widget(Paragraph::new(text).wrap(ratatui::widgets::Wrap { trim: true }).alignment(Alignment::Center).style(Style::new().fg(app.theme.accent2)), area);
        }
    }
}

fn draw_picker(app: &mut App, f: &mut Frame, body: Rect) {
    let t = app.theme.clone();
    let title = match &app.picker.dir {
        Some(d) => d.display().to_string().trim_start_matches(r"\\?\").to_owned(),
        None => if cfg!(windows) { "Places and drives" } else { "Places" }.into(),
    };
    let title = if app.folder_for.is_some() { format!("Choose a folder · {title}") } else { title };
    let [list_area, info] = Layout::vertical([Constraint::Min(5), Constraint::Length(3)]).areas(body);
    f.render_widget(panel(app, &fit(&title, list_area.width.saturating_sub(6) as usize)), list_area);
    let inner = Rect::new(list_area.x + 2, list_area.y + 1, list_area.width.saturating_sub(4), list_area.height.saturating_sub(2));
    let h = inner.height as usize;
    app.picker.keep_visible(h);
    let vis = app.picker.visible();
    let scroll = app.picker.scroll;
    for (row, vi) in vis.iter().enumerate().skip(scroll).take(h) {
        let e = &app.picker.entries[*vi];
        let y = inner.y + (row - scroll) as u16;
        let rect = Rect::new(inner.x, y, inner.width, 1);
        let cur = row == app.picker.cursor;
        let sel = app.picker.selected.contains(&e.path);
        let mark = if sel { "[x] " } else if matches!(e.kind, Kind::File | Kind::Dir) { "[ ] " } else { "    " };
        let (icon, color) = match e.kind {
            Kind::Parent => ("↰ ", t.dim),
            Kind::Drive => ("▣ ", t.accent),
            Kind::Places => ("⌂ ", t.accent2),
            Kind::UseHere => ("✓ ", t.good),
            Kind::Dir => ("▸ ", t.accent),
            Kind::File => ("  ", t.text),
        };
        let size = if e.kind == Kind::File { fmt_bytes(e.size) } else { String::new() };
        let name_w = (inner.width as usize).saturating_sub(4 + 2 + 12);
        let line = Line::from(vec![
            Span::styled(mark, Style::new().fg(if sel { t.good } else { t.dim })),
            Span::styled(icon, Style::new().fg(color)),
            Span::styled(pad_right(&fit(&e.name, name_w), name_w), Style::new().fg(color).add_modifier(if sel { Modifier::BOLD } else { Modifier::empty() })),
            Span::styled(format!("{size:>12}"), Style::new().fg(t.dim)),
        ]);
        f.render_widget(Paragraph::new(line).style(if cur { Style::new().bg(t.sel_bg) } else { Style::new() }), rect);
        app.hits.push((rect, Hit::PickerRow(row)));
    }
    if vis.is_empty() || app.picker.error.is_some() {
        let msg = app.picker.error.clone().unwrap_or_else(|| "Nothing here.".into());
        f.render_widget(Paragraph::new(Span::styled(msg, Style::new().fg(t.warn))), inner);
    }
    if app.folder_for.is_some() {
        let here = app.picker.dir.as_ref().map(|d| d.display().to_string()).unwrap_or_else(|| "choose a place".into());
        let note = app.picker.note.clone().unwrap_or_else(|| "Tab: use the folder shown".into());
        f.render_widget(
            Paragraph::new(vec![Line::from(vec![Span::styled("Folder: ", Style::new().fg(t.dim)), Span::styled(fit(&here, (info.width as usize).saturating_sub(12)), Style::new().fg(t.text).add_modifier(Modifier::BOLD))]), Line::styled(note, Style::new().fg(if app.picker.note.is_some() { t.warn } else { t.dim }))]).block(Block::new().padding(ratatui::widgets::Padding::horizontal(2))),
            Rect::new(info.x, info.y + 1, info.width, 2),
        );
        return;
    }
    let (files, bytes, folders) = app.picker.selection_summary();
    let mut sel = format!("{files} file(s), {}", fmt_bytes(bytes));
    if folders > 0 {
        sel.push_str(&format!(" + {folders} folder(s)"));
    }
    let filter = if let (true, Some(n)) = (app.picker.filter.is_empty(), &app.picker.note) { Span::styled(n.clone(), Style::new().fg(t.warn)) } else if app.picker.filter.is_empty() { Span::styled("type to filter", Style::new().fg(t.dim)) } else { Span::styled(format!("filter: {}▏", app.picker.filter), Style::new().fg(t.accent2)) };
    f.render_widget(
        Paragraph::new(vec![Line::from(vec![Span::styled("Selected: ", Style::new().fg(t.dim)), Span::styled(sel, Style::new().fg(t.text).add_modifier(Modifier::BOLD))]), Line::from(filter)]).block(Block::new().padding(ratatui::widgets::Padding::horizontal(2))),
        Rect::new(info.x, info.y + 1, info.width, 2),
    );
}

fn draw_options(app: &mut App, f: &mut Frame, body: Rect) {
    let t = app.theme.clone();
    let n_files = app.opts.files.len();
    let total: u64 = app.opts.files.iter().map(|x| x.size).sum();
    let users_only = app.opts.users_only;
    let too_many = users_only && n_files > tvfs_core::upload::PROTECTED_MAX_FILES;
    let kinds = app.opts.kinds();
    let n_file_rows = kinds.iter().filter(|k| matches!(k, OptKind::File(_))).count();
    let n_sections = kinds.len() - n_file_rows - 1;
    let w = (body.width.min(90) as usize).saturating_sub(6);
    // the expiry chips take one row when they fit, else two (or more on a phone)
    let chip_w: Vec<usize> = expiry::LABELS.iter().map(|l| l.chars().count() + 3).collect();
    let chip_rows = {
        let (mut rows, mut x) = (1, 2);
        for cw in &chip_w {
            if x + cw > w && x > 2 {
                rows += 1;
                x = 2;
            }
            x += cw;
        }
        rows
    };
    // a section whose choices do not fit beside its label (a phone) takes a second line
    let titles = |k: &OptKind| match k {
        OptKind::Access => "Who can open:",
        OptKind::Location => "Location in photos and videos:",
        OptKind::Names => "File names:",
        _ => "",
    };
    let wrapped = kinds
        .iter()
        .filter(|k| matches!(k, OptKind::Access | OptKind::Location | OptKind::Names))
        .filter(|k| 3 + titles(k).chars().count() + app.opts.choices(**k).iter().map(|c| c.chars().count() + 2).sum::<usize>() > w)
        .count();
    // under the file list: blank, label, chips, per section (blank, label + switch, hint), blank, warnings, Enter;
    // a terminal too short for that drops the blanks and hints (compact)
    let fixed_for = |compact: bool| {
        let gap = usize::from(!compact);
        gap + 1 + chip_rows + n_sections * (1 + 2 * gap) + wrapped + gap + usize::from(too_many) + usize::from(users_only && app.opts.has_audio()) + 1 + 1
    };
    let compact = 1 + n_files.min(1) + fixed_for(false) + 3 > body.height as usize;
    let fixed = fixed_for(compact);
    // as tall as what it shows, never the whole screen
    let want = 1 + n_files.min(6) + fixed;
    let r = centered(body, 90, (want as u16 + 3).min(body.height));
    f.render_widget(panel(app, "Upload options"), r);
    let inner = Rect::new(r.x + 3, r.y + 2, r.width.saturating_sub(6), r.height.saturating_sub(3));
    let w = inner.width as usize;
    let room = (inner.height as usize).saturating_sub(fixed + 1).min(6);
    let mut hits: Vec<(Rect, Hit)> = Vec::new();
    // like the web's option sections: "Label:" in the accent when focused, the choices as pills, a short hint below
    let label = |row: usize, text: &str| -> Vec<Span<'static>> {
        let focus = app.opts.row == row;
        vec![
            Span::styled(if focus { "› " } else { "  " }, Style::new().fg(t.accent2)),
            Span::styled(text.to_owned(), if focus { Style::new().fg(t.accent2).add_modifier(Modifier::BOLD) } else { Style::new().fg(t.text) }),
        ]
    };
    let pill = |text: &str, on: bool, enabled: bool| -> Span<'static> {
        let style = if on && enabled {
            Style::new().bg(t.accent).fg(t.bg).add_modifier(Modifier::BOLD)
        } else if on {
            Style::new().bg(t.border).fg(t.dim)
        } else {
            Style::new().fg(if enabled { t.text } else { t.dim })
        };
        Span::styled(format!(" {text} "), style)
    };
    // the choices of one row as pills at x, each one clickable
    let pills = |hits: &mut Vec<(Rect, Hit)>, row: usize, choices: &[&str], at: usize, enabled: bool, x0: u16, y: u16| -> Vec<Span<'static>> {
        let mut x = x0;
        let mut out = Vec::new();
        for (ci, c) in choices.iter().enumerate() {
            let sp = pill(c, ci == at, enabled);
            let cw = sp.content.chars().count() as u16;
            if x + cw <= inner.x + inner.width {
                hits.push((Rect::new(x, y, cw, 1), Hit::OptSet(row, ci)));
            }
            x += cw;
            out.push(sp);
        }
        out
    };
    let mut lines = vec![Line::from(vec![Span::styled(format!("{n_files} file(s), {}", fmt_bytes(total)), Style::new().fg(t.text).add_modifier(Modifier::BOLD))])];
    // the file list; audio and text files carry their own choice like on the web. With more files than room, the
    // window follows the focused file.
    let focus_file = match kinds.get(app.opts.row) {
        Some(OptKind::File(i)) => *i,
        _ => 0,
    };
    let fit_n = if n_files <= room { n_files } else { room.saturating_sub(1) };
    let start = if n_files <= room { 0 } else { focus_file.saturating_sub(fit_n.saturating_sub(1)).min(n_files - fit_n) };
    for (fi, fl) in app.opts.files.iter().enumerate().skip(start).take(fit_n) {
        let y = inner.y + lines.len() as u16;
        let row = kinds.iter().position(|k| *k == OptKind::File(fi));
        let Some(row) = row else {
            lines.push(Line::styled(format!("  {}", fit(&fl.share_path(), w.saturating_sub(2))), Style::new().fg(t.dim)));
            continue;
        };
        let k = OptKind::File(fi);
        let choices = app.opts.choices(k);
        let at = app.opts.index(k);
        let voice_off = crate::common::is_audio(fl) && users_only;
        let pw: usize = choices.iter().map(|c| c.chars().count() + 2).sum();
        let name_w = w.saturating_sub(pw + 3).max(8);
        let name = fit(&fl.share_path(), name_w);
        let mut spans = label(row, &name);
        let used = 2 + name.chars().count();
        let pad = w.saturating_sub(used + pw).max(1);
        spans.push(Span::raw(" ".repeat(pad)));
        hits.push((Rect::new(inner.x, y, used as u16, 1), Hit::OptRow(row)));
        let x0 = inner.x + (used + pad) as u16;
        spans.extend(pills(&mut hits, row, choices, at, !voice_off, x0, y));
        lines.push(Line::from(spans));
    }
    if n_files > fit_n && room > 0 {
        lines.push(Line::styled(format!("  … {} more (↑↓ scrolls)", n_files - fit_n), Style::new().fg(t.dim)));
    }
    let ex_row = app.opts.expiry_row();
    if !compact {
        lines.push(Line::raw(""));
    }
    lines.push(Line::from(label(ex_row, "Expires after:")));
    let mut y = inner.y + lines.len() as u16;
    let mut spans = vec![Span::raw("  ")];
    let mut x = 2usize;
    for (i, l) in expiry::LABELS.iter().enumerate() {
        if x + chip_w[i] > w && x > 2 {
            lines.push(Line::from(std::mem::replace(&mut spans, vec![Span::raw("  ")])));
            y += 1;
            x = 2;
        }
        let sp = pill(l, app.opts.expiry == i, true);
        let cw = sp.content.chars().count();
        hits.push((Rect::new(inner.x + x as u16, y, cw as u16, 1), Hit::Expiry(i)));
        spans.push(sp);
        spans.push(Span::raw(" "));
        x += cw + 1;
    }
    lines.push(Line::from(spans));
    for (row, kind) in kinds.iter().enumerate() {
        let (title, hint) = match kind {
            OptKind::Access => (
                "Who can open:",
                if users_only { "Only people logged in to TVFS can open it (they log in on the link's page)." } else { "Anyone who has the link can open it." },
            ),
            OptKind::Location => (
                "Location in photos and videos:",
                if app.opts.keep_location { "The GPS position stays in the files." } else { "The GPS position is removed on the server; the camera, time and the rest stay. Videos up to 1 GB." },
            ),
            OptKind::Names => ("File names:", if app.opts.anonymize { "Random names, same extensions." } else { "The files keep their names." }),
            OptKind::BatchName => ("Batch name:", "Optional. Shown on the batch page and in link previews."),
            OptKind::Expiry | OptKind::File(_) => continue,
        };
        if !compact {
            lines.push(Line::raw(""));
        }
        let y = inner.y + lines.len() as u16;
        let choices = app.opts.choices(*kind);
        let mut spans = label(row, title);
        let lw: usize = spans.iter().map(|s| s.content.chars().count()).sum::<usize>() + 1;
        spans.push(Span::raw(" "));
        hits.push((Rect::new(inner.x, y, lw as u16, 1), Hit::OptRow(row)));
        let pw: usize = choices.iter().map(|c| c.chars().count() + 2).sum();
        if *kind == OptKind::BatchName {
            // a text row: the end of a long name stays visible while typing
            let focus = app.opts.row == row;
            let room = w.saturating_sub(lw + usize::from(focus));
            let n = app.opts.name.chars().count();
            let shown: String = app.opts.name.chars().skip(n.saturating_sub(room)).collect();
            if n == 0 && !focus {
                spans.push(Span::styled(fit("none", room), Style::new().fg(t.dim)));
            } else {
                spans.push(Span::styled(shown, Style::new().fg(t.text).add_modifier(Modifier::BOLD)));
            }
            if focus {
                spans.push(Span::styled("▏", Style::new().fg(t.accent2)));
            }
            hits.push((Rect::new(inner.x + lw as u16, y, (w.saturating_sub(lw)) as u16, 1), Hit::OptRow(row)));
            lines.push(Line::from(spans));
        } else if lw + pw <= w {
            spans.extend(pills(&mut hits, row, choices, app.opts.index(*kind), true, inner.x + lw as u16, y));
            lines.push(Line::from(spans));
        } else {
            // a narrow terminal (a phone): the choices go on their own line under the label
            lines.push(Line::from(spans));
            let y2 = inner.y + lines.len() as u16;
            let mut sp2 = vec![Span::raw("  ")];
            sp2.extend(pills(&mut hits, row, choices, app.opts.index(*kind), true, inner.x + 2, y2));
            lines.push(Line::from(sp2));
        }
        if !compact {
            lines.push(Line::styled(format!("  {}", fit(hint, w.saturating_sub(2))), Style::new().fg(t.dim)));
        }
    }
    if users_only && app.opts.has_audio() {
        lines.push(Line::styled(fit("  Voice notes are for public uploads only.", w), Style::new().fg(t.dim)));
    }
    if !compact {
        lines.push(Line::raw(""));
    }
    // the warnings come before the Enter row, so they are never the part that gets cut off on a small terminal
    if too_many {
        lines.push(Line::styled(fit(&tvfs_core::upload::protected_limit_message(n_files), w), Style::new().fg(t.bad)));
    }
    if !users_only {
        lines.push(Line::styled(fit("The link will be public: anyone with it can open the file.", w), Style::new().fg(t.warn)));
    } else {
        lines.push(Line::styled(fit("Only people logged in to TVFS can open the link.", w), Style::new().fg(t.dim)));
    }
    lines.push(Line::from(vec![Span::styled(" Enter ", Style::new().bg(t.accent2).fg(t.bg).add_modifier(Modifier::BOLD)), Span::styled("  start the upload", Style::new().fg(t.text))]));
    // clickable areas only where something is drawn
    let bottom = inner.y + inner.height;
    app.hits.extend(hits.into_iter().filter(|(r, _)| r.y < bottom));
    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_system_pick(app: &mut App, f: &mut Frame, body: Rect) {
    let t = app.theme.clone();
    let r = centered(body, 70, body.height.min(11));
    f.render_widget(panel(app, "Choose files"), r);
    let inner = Rect::new(r.x + 3, r.y + 2, r.width.saturating_sub(6), r.height.saturating_sub(3));
    let state = if app.dialog_open { "The system file dialog is open (it may be behind this window)." } else { "The system file dialog is closed." };
    let key = |k: &'static str| Span::styled(format!(" {k} "), Style::new().bg(t.accent2).fg(t.bg).add_modifier(Modifier::BOLD));
    let lines = vec![
        Line::styled(fit(state, inner.width as usize), Style::new().fg(t.accent)),
        Line::raw(""),
        Line::from(vec![key("Enter"), Span::styled("  choose files (several at once)", Style::new().fg(t.text))]),
        Line::from(vec![key("f"), Span::styled("  choose a folder instead", Style::new().fg(t.text))]),
        Line::from(vec![key("t"), Span::styled("  use the terminal file browser this time", Style::new().fg(t.text))]),
        Line::raw(""),
        Line::styled(fit("Change this under Settings: Pick files with.", inner.width as usize), Style::new().fg(t.dim)),
    ];
    f.render_widget(Paragraph::new(lines), inner);
}

fn progress_bar(app: &App, width: usize, frac: f64, flash: bool) -> Line<'static> {
    const PART: [&str; 8] = [" ", "▏", "▎", "▍", "▌", "▋", "▊", "▉"];
    let cells = (frac.clamp(0.0, 1.0) * width as f64 * 8.0) as usize;
    let (full, part) = (cells / 8, cells % 8);
    let mut spans = Vec::new();
    for i in 0..width {
        let t = i as f32 / width.max(1) as f32;
        if i < full {
            spans.push(Span::styled("█", Style::new().fg(if flash { app.theme.warn } else { app.theme.grad(t) })));
        } else if i == full && part > 0 {
            spans.push(Span::styled(PART[part], Style::new().fg(app.theme.grad(t)).bg(app.theme.border)));
        } else {
            spans.push(Span::styled(" ", Style::new().bg(app.theme.border)));
        }
    }
    Line::from(spans)
}

fn draw_uploading(app: &mut App, f: &mut Frame, body: Rect) {
    let t = app.theme.clone();
    let r = centered(body, 90, body.height.min(22));
    f.render_widget(panel(app, "Uploading"), r);
    let inner = Rect::new(r.x + 3, r.y + 2, r.width.saturating_sub(6), r.height.saturating_sub(3));
    let Some(up) = &app.up else { return };
    let s = up.run.snapshot();
    let frac = s.done as f64 / s.total.max(1) as f64;
    let status = match s.status {
        _ if s.cancelled => "Cancelling…".to_owned(),
        _ if s.paused => "Paused".to_owned(),
        RunStatus::Uploading => format!("{} Uploading", spinner(app)),
        RunStatus::Resuming { chunks, total } => format!("Resuming - {chunks}/{} chunks already uploaded", total.map_or("?".into(), |t| t.to_string())),
        RunStatus::Reconnecting => "Connection lost - waiting for the network…".into(),
        RunStatus::Busy => "Server busy, slowing down".into(),
        RunStatus::Finishing => format!("{} Finishing on the server…", spinner(app)),
    };
    let mut lines = vec![Line::styled(status, Style::new().fg(t.accent).add_modifier(Modifier::BOLD)), Line::raw("")];
    lines.push(progress_bar(app, inner.width as usize, frac, s.resumed_flash));
    lines.push(Line::raw(""));
    let dash = "--".to_owned();
    lines.push(Line::from(vec![
        Span::styled(format!("{:>5.1}%", frac * 100.0), Style::new().fg(t.text).add_modifier(Modifier::BOLD)),
        Span::styled(format!("   {} / {}", fmt_bytes(s.done), fmt_bytes(s.total)), Style::new().fg(t.text)),
    ]));
    lines.push(Line::from(vec![
        Span::styled("speed ", Style::new().fg(t.dim)),
        Span::styled(s.speed_mbs.map_or(dash.clone(), fmt_speed_mbs), Style::new().fg(t.accent2)),
        Span::styled("   average ", Style::new().fg(t.dim)),
        Span::styled(s.avg_mbs.map_or(dash.clone(), fmt_speed_mbs), Style::new().fg(t.text)),
        Span::styled("   time left ", Style::new().fg(t.dim)),
        Span::styled(s.eta_s.map_or(dash.clone(), fmt_time), Style::new().fg(t.text)),
        Span::styled("   elapsed ", Style::new().fg(t.dim)),
        Span::styled(fmt_time(s.elapsed_s), Style::new().fg(t.text)),
    ]));
    if let Some(p) = &s.plan {
        lines.push(Line::styled(p.describe(), Style::new().fg(t.dim)));
    }
    lines.push(Line::raw(""));
    let room = (inner.height as usize).saturating_sub(lines.len() + 2);
    for (name, (phase, bytes, size)) in up.run.files.iter().map(|f| &f.name).zip(s.files.iter()).take(room) {
        let (icon, color) = match phase {
            Phase::Waiting => ("·", t.dim),
            Phase::Active => (spinner(app), t.accent),
            Phase::Done => ("✔", t.good),
            Phase::Failed => ("✘", t.bad),
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{icon} "), Style::new().fg(color)),
            Span::styled(pad_right(&fit(name, (inner.width as usize).saturating_sub(24)), (inner.width as usize).saturating_sub(24)), Style::new().fg(t.text)),
            Span::styled(format!("{:>10} / {}", fmt_bytes(*bytes), fmt_bytes(*size)), Style::new().fg(t.dim)),
        ]));
    }
    if up.run.files.len() > room && room > 0 {
        lines.push(Line::styled(format!("… {} more", up.run.files.len() - room), Style::new().fg(t.dim)));
    }
    if up.confirm_cancel {
        lines.push(Line::raw(""));
        lines.push(Line::styled("Cancel this upload?  y / c = yes, n / Esc = keep going", Style::new().fg(t.warn).add_modifier(Modifier::BOLD)));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_result(app: &mut App, f: &mut Frame, body: Rect) {
    let t = app.theme.clone();
    let rows = app.result_rows();
    let fin = &app.result.fin;
    let failed_all = !fin.any_ok();
    let title = if failed_all { "Upload failed" } else if fin.any_failed() { "Uploaded (some files failed)" } else { "Upload successful" };
    f.render_widget(panel(app, title), body);
    let inner = Rect::new(body.x + 3, body.y + 2, body.width.saturating_sub(6), body.height.saturating_sub(3));
    let mut lines: Vec<Line> = Vec::new();
    if let Some(e) = &app.result.fin.failed {
        lines.push(Line::styled(format!("Error: {e}"), Style::new().fg(t.bad)));
        lines.push(Line::raw(""));
    }
    let avg = if app.result.elapsed > 0.0 { app.result.fin.ok_bytes() as f64 / 1_048_576.0 / app.result.elapsed } else { 0.0 };
    if !failed_all {
        lines.push(Line::from(vec![
            Span::styled(format!("{} in ", fmt_bytes(app.result.fin.ok_bytes())), Style::new().fg(t.dim)),
            Span::styled(fmt_time(app.result.elapsed), Style::new().fg(t.text)),
            Span::styled(format!("   average {}", fmt_speed_mbs(avg)), Style::new().fg(t.accent2)),
        ]));
        lines.push(Line::raw(""));
    }
    let top = lines.len() as u16;
    let avail = inner.height.saturating_sub(top) as usize;
    // keep the cursor row on screen: rows (with headers) are laid out first, then windowed
    let mut flat: Vec<(Option<usize>, Line)> = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        if let Some(h) = &row.header {
            flat.push((None, Line::styled(h.clone(), Style::new().fg(t.accent).add_modifier(Modifier::BOLD))));
        }
        let cur = app.result.cursor == i;
        let url = fit(&row.url, (inner.width as usize).saturating_sub(34 + 20));
        let mut spans = vec![
            Span::styled(if cur { "▸ " } else { "  " }, Style::new().fg(t.accent2)),
            Span::styled(pad_right(row.label, 30), Style::new().fg(if row.label == "FAILED" { t.bad } else { t.dim })),
            Span::styled(url, Style::new().fg(if row.label == "FAILED" { t.bad } else { t.text })),
        ];
        if row.default {
            spans.push(Span::styled(if app.result.copied == Some(i) { "  (default, copied)" } else { "  (default)" }, Style::new().fg(t.good).add_modifier(Modifier::BOLD)));
        } else if app.result.copied == Some(i) {
            spans.push(Span::styled("  (copied)", Style::new().fg(t.good)));
        }
        let mut line = Line::from(spans);
        if cur {
            line = line.style(Style::new().bg(t.sel_bg));
        }
        flat.push((Some(i), line));
    }
    let cur_pos = flat.iter().position(|(i, _)| *i == Some(app.result.cursor)).unwrap_or(0);
    let start = if avail == 0 { 0 } else { (cur_pos + 1).saturating_sub(avail) };
    for (y, (idx, line)) in (inner.y + top..).zip(flat.into_iter().skip(start).take(avail)) {
        if let Some(i) = idx {
            app.hits.push((Rect::new(inner.x, y, inner.width, 1), Hit::ResultRow(i)));
        }
        lines.push(line);
    }
    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_recent(app: &mut App, f: &mut Frame, body: Rect) {
    let t = app.theme.clone();
    f.render_widget(panel(app, "Recent uploads"), body);
    let inner = Rect::new(body.x + 2, body.y + 1, body.width.saturating_sub(4), body.height.saturating_sub(2));
    if app.recent.loading && app.recent.entries.is_empty() {
        f.render_widget(Paragraph::new(Span::styled(format!("{} Loading…", spinner(app)), Style::new().fg(t.accent))), inner);
        return;
    }
    if let Some(e) = &app.recent.error {
        f.render_widget(Paragraph::new(Span::styled(fit(e, inner.width as usize), Style::new().fg(t.bad))), inner);
        return;
    }
    if app.recent.entries.is_empty() {
        f.render_widget(Paragraph::new(Span::styled("No uploads yet.", Style::new().fg(t.dim))), inner);
        return;
    }
    let h = inner.height as usize;
    let rc = &mut app.recent;
    if rc.cursor < rc.scroll {
        rc.scroll = rc.cursor;
    } else if rc.cursor >= rc.scroll + h {
        rc.scroll = rc.cursor + 1 - h;
    }
    let now = crate::common::now_ms();
    let (scroll, cursor) = (rc.scroll, rc.cursor);
    let entries: Vec<_> = rc.entries.iter().enumerate().skip(scroll).take(h).map(|(i, e)| (i, e.clone())).collect();
    for (i, e) in entries {
        let rect = Rect::new(inner.x, inner.y + (i - scroll) as u16, inner.width, 1);
        let name_w = (inner.width as usize).saturating_sub(2 + 10 + 12 + 24);
        let line = Line::from(vec![
            Span::styled(if i == cursor { "▸ " } else { "  " }, Style::new().fg(t.accent2)),
            Span::styled(pad_right(&fit(&e.name, name_w), name_w), Style::new().fg(t.text)),
            Span::styled(format!("{:<10}", fit(&e.category, 9)), Style::new().fg(t.accent)),
            Span::styled(format!("{:>12}", fmt_bytes(e.size)), Style::new().fg(t.dim)),
            Span::styled(format!("  {}", tvfs_core::fmt::describe_expiry(e.expires_at, now)), Style::new().fg(t.dim)),
        ]);
        f.render_widget(Paragraph::new(line).style(if i == cursor { Style::new().bg(t.sel_bg) } else { Style::new() }), rect);
        app.hits.push((rect, Hit::Recent(i)));
    }
}

/// `text` cut to `w` columns; when it does not fit it scrolls in a loop after a short pause, and the app keeps ticking
/// while any such text is on screen (nothing ticks when everything fits).
fn marquee(app: &mut App, text: &str, w: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if width(text) <= w || w == 0 {
        return text.to_owned();
    }
    app.marquee_active = true;
    const GAP: &str = "     ·     ";
    let cycle: Vec<char> = chars.iter().copied().chain(GAP.chars()).collect();
    let pause = 8; // steps standing still at the start of every round
    let step = (app.marquee_start.elapsed().as_millis() / crate::tui::app::MARQUEE_STEP_MS as u128) as usize;
    let pos = step % (cycle.len() + pause);
    let off = pos.saturating_sub(pause);
    (0..w).map(|i| cycle[(off + i) % cycle.len()]).collect()
}

fn draw_settings(app: &mut App, f: &mut Frame, body: Rect) {
    let t = app.theme.clone();
    // wide enough for the notes on a normal terminal; on narrower ones a note that does not fit scrolls (marquee)
    let r = centered(body, 112, body.height.min(16));
    f.render_widget(panel(app, "Settings"), r);
    let c = &app.cfg;
    let copy = match c.auto_copy {
        tvfs_core::config::AutoCopy::Off => "off",
        tvfs_core::config::AutoCopy::Normal => "normal link",
        tvfs_core::config::AutoCopy::Styled => "styled link",
    };
    let rows: [(&str, String, &str); SETTINGS_ROWS] = [
        ("Theme", app.theme_override.unwrap_or(app.cli.theme).name().to_owned(), "auto follows the naTiVeFS app"),
        ("Pick files with", app.cli.picker.name().to_owned(), "what Upload opens: terminal browser or the system file dialog"),
        ("Auto copy after upload", copy.to_owned(), "shared with the app"),
        ("When a reader / player page exists", if c.auto_copy_prefer_tool { "copy the tool link" } else { "copy the file link" }.to_owned(), "shared with the app"),
        ("If an image was uploaded", if c.auto_copy_image_styled { "styled link" } else { "normal link" }.to_owned(), "shared with the app"),
        ("TVFS Users Only uploads", if c.tvfs_users_only { "on" } else { "off" }.to_owned(), "shared with the app"),
        ("Download folder", match &app.cli.download_dir {
            Some(d) => fit(d, 22),
            None => "automatic".to_owned(),
        }, "Enter chooses a folder; ← back to automatic (Downloads; on a phone its Download folder)"),
        ("New-version notices", if app.cli.no_update_notice { "off" } else { "on" }.to_owned(), "a short note when a new naTiVeFS-CLI is released, and how much it matters"),
    ];
    for (i, (label, value, note)) in rows.iter().enumerate() {
        let rect = Rect::new(r.x + 2, r.y + 2 + i as u16 * 2, r.width.saturating_sub(4), 1);
        if rect.y >= r.y + r.height - 1 {
            break;
        }
        let sel = app.settings_row == i;
        let note_w = (rect.width as usize).saturating_sub(2 + 38 + 26);
        let line = Line::from(vec![
            Span::styled(if sel { "▸ " } else { "  " }, Style::new().fg(t.accent2)),
            Span::styled(pad_right(label, 38), Style::new().fg(t.text)),
            Span::styled(pad_right(&format!("‹ {value} ›"), 26), Style::new().fg(t.accent).add_modifier(Modifier::BOLD)),
            Span::styled(if sel { marquee(app, note, note_w) } else { fit(note, note_w) }, Style::new().fg(t.dim)),
        ]);
        f.render_widget(Paragraph::new(line).style(if sel { Style::new().bg(t.sel_bg) } else { Style::new() }), rect);
        app.hits.push((rect, Hit::Setting(i)));
    }
}

// ── downloader ───────────────────────────────────────────────────────────────

fn draw_download(app: &mut App, f: &mut Frame, body: Rect) {
    let t = app.theme.clone();
    // as tall as what the phase shows, never the whole screen
    let files = app.dl.snapshot().map_or(0, |s| s.files.len());
    let want: u16 = match app.dl.phase {
        DlPhase::Link | DlPhase::Resolving => 9,
        DlPhase::Choose => 2 + app.dl.rows().len().min(30) as u16,
        DlPhase::Running | DlPhase::Done => 11 + files.min(12) as u16 + 2,
    };
    let r = centered(body, 96, (want + 3).min(body.height));
    let title = match app.dl.phase {
        DlPhase::Link | DlPhase::Resolving => "Download from a link".to_owned(),
        DlPhase::Choose => app.dl.plan.as_ref().map(|p| format!("What to download: {}", p.what)).unwrap_or_default(),
        DlPhase::Running => "Downloading".to_owned(),
        DlPhase::Done => match app.dl.snapshot() {
            Some(s) if s.cancelled => "Download cancelled".to_owned(),
            Some(s) if s.count(FileState::Done) == s.files.len() => "Download complete".to_owned(),
            Some(s) if s.count(FileState::Done) == 0 => "Download failed".to_owned(),
            _ => "Downloaded (some files failed)".to_owned(),
        },
    };
    f.render_widget(panel(app, &title), r);
    let inner = Rect::new(r.x + 3, r.y + 2, r.width.saturating_sub(6), r.height.saturating_sub(3));
    let w = inner.width as usize;
    let dir_text = std::path::absolute(&app.dl.dir).unwrap_or_else(|_| app.dl.dir.clone()).display().to_string();
    match app.dl.phase {
        DlPhase::Link | DlPhase::Resolving => {
            let mut lines = vec![
                Line::styled("Paste a TVFS link: a file, a batch page, a player or reader page, or a Users Only share.", Style::new().fg(t.dim)),
                Line::raw(""),
                Line::styled("Link", Style::new().fg(t.accent2)),
            ];
            let shown = app.dl.link.clone();
            let room = w.saturating_sub(4);
            // the end of a long link stays in view, like a text field
            let shown = if shown.chars().count() > room { format!("…{}", shown.chars().rev().take(room.saturating_sub(1)).collect::<Vec<_>>().into_iter().rev().collect::<String>()) } else { shown };
            let cursor = if app.dl.phase == DlPhase::Link { "▏" } else { "" };
            lines.push(Line::from(vec![Span::styled("› ", Style::new().fg(t.accent2)), Span::styled(format!("{shown}{cursor}"), Style::new().fg(t.text))]));
            lines.push(Line::raw(""));
            if app.dl.phase == DlPhase::Resolving {
                lines.push(Line::styled(format!("{} Reading the link…", spinner(app)), Style::new().fg(t.accent)));
            } else if let Some(e) = &app.dl.error {
                for part in wrap(e, w) {
                    lines.push(Line::styled(part, Style::new().fg(t.bad)));
                }
            } else {
                lines.push(Line::styled(if app.user.is_some() { "Public links and your TVFS Users Only shares." } else { "No login needed for public links." }, Style::new().fg(t.dim)));
            }
            lines.push(Line::raw(""));
            lines.push(Line::from(vec![Span::styled("Saves to  ", Style::new().fg(t.dim)), Span::styled(fit(&dir_text, w.saturating_sub(10)), Style::new().fg(t.text))]));
            f.render_widget(Paragraph::new(lines), inner);
        }
        DlPhase::Choose => {
            let rows = app.dl.rows();
            let head = vec![
                Line::from(vec![Span::styled("Saves to  ", Style::new().fg(t.dim)), Span::styled(fit(&dir_text, w.saturating_sub(22)), Style::new().fg(t.text)), Span::styled("  (f changes)", Style::new().fg(t.dim))]),
                Line::raw(""),
            ];
            f.render_widget(Paragraph::new(head), inner);
            let list = Rect::new(inner.x, inner.y + 2, inner.width, inner.height.saturating_sub(2));
            let h = list.height as usize;
            let first = app.dl.row.saturating_sub(h.saturating_sub(1));
            for (i, row) in rows.iter().enumerate().skip(first).take(h) {
                let y = list.y + (i - first) as u16;
                let rect = Rect::new(list.x, y, list.width, 1);
                let sel = app.dl.row == i;
                let base = if sel { Style::new().bg(t.sel_bg).fg(t.text).add_modifier(Modifier::BOLD) } else { Style::new().fg(t.text) };
                let (icon, icon_col) = match row.choice {
                    Choice::All => ("⇊ ", t.accent),
                    Choice::Zip => ("▣ ", t.accent2),
                    Choice::One(_) => ("· ", t.dim),
                };
                let num = match row.choice {
                    Choice::One(n) => format!("{:>3}  ", n + 1),
                    _ => String::new(),
                };
                let detail_w = 22.min(w / 3);
                // marker (3) + icon (2) + number + label + space + detail = the row's width
                let label_w = w.saturating_sub(5 + num.len() + 1 + detail_w);
                let line = Line::from(vec![
                    Span::styled(if sel { " ▸ " } else { "   " }, Style::new().fg(t.accent2)),
                    Span::styled(icon, Style::new().fg(icon_col)),
                    Span::styled(num, Style::new().fg(t.dim)),
                    Span::styled(pad_right(&fit(&row.label, label_w), label_w), base),
                    Span::styled(format!(" {:>dw$}", fit(&row.detail, detail_w), dw = detail_w), Style::new().fg(t.dim)),
                ]);
                f.render_widget(Paragraph::new(line).style(if sel { Style::new().bg(t.sel_bg) } else { Style::new() }), rect);
                app.hits.push((rect, Hit::DlRow(i)));
            }
        }
        DlPhase::Running | DlPhase::Done => {
            let Some(s) = app.dl.snapshot() else { return };
            let v = app.dl.view;
            let (done, total) = s.bytes();
            let frac = if app.dl.phase == DlPhase::Done && s.count(FileState::Done) == s.files.len() { 1.0 } else if total > 0 { (done as f64 / total as f64).min(0.999) } else { 0.0 };
            let mut lines: Vec<Line> = Vec::new();
            if app.dl.phase == DlPhase::Running {
                let status = if s.packing {
                    format!("{} The server is packing the ZIP…", spinner(app))
                } else if v.is_some_and(|v| v.stalled) {
                    format!("{} Waiting for data…", spinner(app))
                } else {
                    format!("{} Downloading {} of {} file(s)", spinner(app), (s.count(FileState::Done) + 1).min(s.files.len()), s.files.len())
                };
                lines.push(Line::styled(status, Style::new().fg(t.accent).add_modifier(Modifier::BOLD)));
            } else {
                let ok = s.count(FileState::Done);
                let bytes: u64 = s.files.iter().filter(|f| f.state == FileState::Done).map(|f| f.done).sum();
                let avg = v.map(|v| bytes as f64 / v.active_s.max(0.001)).unwrap_or(0.0);
                lines.push(Line::from(vec![
                    Span::styled(format!("{ok} of {} file(s)", s.files.len()), Style::new().fg(if ok == s.files.len() { t.good } else { t.warn }).add_modifier(Modifier::BOLD)),
                    Span::styled(format!("  ·  {} in {}  ·  average ", fmt_bytes(bytes), elapsed_text(app.dl.elapsed)), Style::new().fg(t.dim)),
                    Span::styled(speed_text(avg), Style::new().fg(t.accent2)),
                ]));
            }
            lines.push(Line::raw(""));
            lines.push(progress_bar(app, w, frac, false));
            lines.push(Line::raw(""));
            lines.push(Line::from(vec![
                Span::styled(format!("{:>5.1}%", frac * 100.0), Style::new().fg(t.text).add_modifier(Modifier::BOLD)),
                Span::styled(format!("   {} / {}", fmt_bytes(done), fmt_bytes(total)), Style::new().fg(t.text)),
            ]));
            let dash = "–".to_owned();
            let cell = |label: &str, value: String, color| vec![Span::styled(format!("{label:<8}"), Style::new().fg(t.dim)), Span::styled(pad_right(&value, 26), Style::new().fg(color))];
            let speed = if app.dl.phase == DlPhase::Running { v.and_then(|v| v.speed_bps).map_or(dash.clone(), speed_text) } else { dash.clone() };
            let avg = v.and_then(|v| v.avg_bps).map_or(dash.clone(), speed_text);
            let left = if app.dl.phase == DlPhase::Running { v.and_then(|v| v.left_s).map_or(dash.clone(), tvfs_core::fmt::fmt_time) } else { "done".to_owned() };
            let te = v.map_or(dash.clone(), |v| elapsed_text(v.active_s));
            let mut row1 = cell("speed", speed, t.accent2);
            row1.extend(cell("average", avg, t.text));
            let mut row2 = cell("TE", te, t.text);
            row2.extend(cell("ETA", left, t.accent));
            if w >= 68 {
                lines.push(Line::from(row1));
                lines.push(Line::from(row2));
            } else {
                for r in [row1, row2] {
                    lines.push(Line::from(r[..2].to_vec()));
                    lines.push(Line::from(r[2..].to_vec()));
                }
            }
            lines.push(Line::raw(""));
            let reserve = if app.dl.phase == DlPhase::Done || app.dl.confirm_cancel { 2 } else { 0 };
            let room = (inner.height as usize).saturating_sub(lines.len() + reserve);
            let n = s.files.len();
            let active = s.files.iter().position(|f| f.state == FileState::Active).unwrap_or_else(|| s.files.iter().rposition(|f| f.state != FileState::Waiting).unwrap_or(0));
            let rows = room.min(n);
            let first = if rows == 0 { 0 } else { active.saturating_sub(rows / 2).min(n - rows) };
            let bar_w = if w >= 70 { 16 } else { 0 };
            for fl in s.files.iter().skip(first).take(rows) {
                let (icon, color) = match fl.state {
                    FileState::Waiting => ("·", t.dim),
                    FileState::Active => (spinner(app), t.accent),
                    FileState::Done => ("✔", t.good),
                    FileState::Failed => ("✘", t.bad),
                };
                let info = match fl.state {
                    FileState::Active => format!("{} / {}", fmt_bytes(fl.done), fl.total.map(fmt_bytes).unwrap_or_else(|| "?".into())),
                    FileState::Failed => fl.error.clone().unwrap_or_else(|| "failed".into()),
                    _ => fl.total.map(fmt_bytes).unwrap_or_default(),
                };
                let info_w = 24.min(w / 3);
                let name_w = w.saturating_sub(2 + info_w + 1 + if bar_w > 0 { bar_w + 1 } else { 0 });
                let mut spans = vec![Span::styled(format!("{icon} "), Style::new().fg(color)), Span::styled(pad_right(&fit(&fl.name, name_w), name_w), Style::new().fg(t.text))];
                if bar_w > 0 {
                    let ff = match (fl.state, fl.total) {
                        (FileState::Done, _) => 1.0,
                        (_, Some(tt)) if tt > 0 => fl.done as f64 / tt as f64,
                        _ => 0.0,
                    };
                    spans.push(Span::raw(" "));
                    spans.extend(progress_bar(app, bar_w, ff, false).spans);
                }
                spans.push(Span::styled(format!(" {:>iw$}", fit(&info, info_w), iw = info_w), Style::new().fg(if fl.state == FileState::Failed { t.bad } else { t.dim })));
                lines.push(Line::from(spans));
            }
            if n > first + rows && rows > 0 {
                lines.pop();
                lines.push(Line::styled(format!("… {} more", n - first - rows + 1), Style::new().fg(t.dim)));
            }
            if app.dl.phase == DlPhase::Done {
                lines.push(Line::raw(""));
                if let Some(e) = &app.dl.error {
                    lines.push(Line::styled(fit(e, w), Style::new().fg(t.bad)));
                } else {
                    lines.push(Line::from(vec![Span::styled("Saved in  ", Style::new().fg(t.dim)), Span::styled(fit(&dir_text, w.saturating_sub(10)), Style::new().fg(t.text))]));
                }
            } else if app.dl.confirm_cancel {
                lines.push(Line::raw(""));
                lines.push(Line::styled("Cancel the download?  y / c = yes, n / Esc = keep going", Style::new().fg(t.warn).add_modifier(Modifier::BOLD)));
            }
            f.render_widget(Paragraph::new(lines), inner);
        }
    }
}

/// Plain word wrap for short messages.
fn wrap(s: &str, w: usize) -> Vec<String> {
    let w = w.max(10);
    let mut out = vec![String::new()];
    for word in s.split_whitespace() {
        let last = out.last_mut().unwrap();
        if !last.is_empty() && last.chars().count() + 1 + word.chars().count() > w {
            out.push(word.to_owned());
        } else {
            if !last.is_empty() {
                last.push(' ');
            }
            last.push_str(word);
        }
    }
    out
}
