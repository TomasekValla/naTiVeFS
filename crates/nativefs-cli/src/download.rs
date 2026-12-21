//! Downloads from a TVFS link: a single file, every file of a batch page or a TVFS Users Only share, or a batch as one
//! ZIP. It reads TVFS only (the link must be on a TVFS host, the same check the app uses for every link) and only
//! creates new files: nothing on the server changes and no local file is overwritten, so it needs no confirmation code.
//! A public link needs no login; a Users Only share uses the saved one.
//!
//! The same engine drives two faces: `get <link>` for people in a shell, scripts and agents (a live progress block on
//! stderr when it is a terminal, a line every 10 s otherwise, the summary or JSON on stdout), and the full-screen
//! downloader of the TUI.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use tokio_util::sync::CancellationToken;
use tvfs_core::content::{self, Resolved};
use tvfs_core::fmt::fmt_bytes;
use tvfs_core::hosts::TrustedUrl;
use tvfs_core::upload::clock::{elapsed_text, left_text, BatchClock, ClockView};
use tvfs_core::Client;

use crate::agent::{fail, EXIT_FAILED, EXIT_NOT_LOGGED_IN, EXIT_OK, EXIT_USAGE, NOT_LOGGED_IN};
use crate::args::AgentArgs;
use crate::common::*;

/// One file to fetch: its URL, where it goes below the output folder (folders of a share kept) and its size when the
/// page tells it (a batch page only gives a rounded "1.2 MB"; the exact size arrives with the download).
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub url: String,
    pub rel: Vec<String>,
    pub size: Option<u64>,
}

impl Item {
    pub fn name(&self) -> String {
        self.rel.iter().map(|s| clean_component(s)).collect::<Vec<_>>().join("/")
    }
}

/// What a link holds.
#[derive(Debug, Clone)]
pub struct Plan {
    /// "1 file", "batch of 4 file(s)", "TVFS Users Only share, 3 file(s)".
    pub what: String,
    pub items: Vec<Item>,
    /// Set for a batch page: it can also come as one ZIP.
    pub batch_id: Option<String>,
    pub logged_in: bool,
}

impl Plan {
    /// Known size of all files (rounded for a batch); `None` when any is unknown.
    pub fn size_hint(&self) -> Option<u64> {
        self.items.iter().map(|i| i.size).sum()
    }
}

/// Which part of the link to fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    All,
    /// One file, by its position in `Plan::items`.
    One(usize),
    /// The batch as one ZIP the server packs.
    Zip,
}

/// A failure that stops the whole command: exit code, JSON status and the message.
#[derive(Debug, Clone, PartialEq)]
pub struct Refused {
    pub code: i32,
    pub status: &'static str,
    pub message: String,
}

impl Refused {
    fn new(code: i32, status: &'static str, message: impl Into<String>) -> Self {
        Self { code, status, message: message.into() }
    }
}

/// A client with the saved login when there is one (a Users Only share needs it), else an anonymous one.
pub fn client() -> Result<(Client, bool), Refused> {
    match client_with_saved_session() {
        Ok(Some((c, _user))) => Ok((c, true)),
        Ok(None) => Client::new().map(|c| (c, false)).map_err(|e| Refused::new(EXIT_FAILED, "error", e.to_string())),
        Err(e) => Err(Refused::new(EXIT_FAILED, "error", format!("Could not read the saved login: {e}"))),
    }
}

fn needs_login(logged_in: bool) -> Refused {
    if logged_in {
        Refused::new(
            EXIT_NOT_LOGGED_IN,
            "not_logged_in",
            "TVFS refused the saved login for this link (it may have expired). Open naTiVeFS or run naTiVeFS-cli once to log in again.",
        )
    } else {
        Refused::new(EXIT_NOT_LOGGED_IN, "not_logged_in", format!("This link needs a TVFS login (a TVFS Users Only share). {NOT_LOGGED_IN}"))
    }
}

/// "1.2 MB" (the batch page's size text) in bytes, roughly.
pub fn parse_size_text(s: &str) -> Option<u64> {
    let mut parts = s.split_whitespace();
    let n: f64 = parts.next()?.replace(',', ".").parse().ok()?;
    let mul = match parts.next()?.to_ascii_uppercase().as_str() {
        "B" => 1.0,
        "KB" => 1024.0,
        "MB" => 1024.0 * 1024.0,
        "GB" => 1024.0 * 1024.0 * 1024.0,
        "TB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((n * mul) as u64)
}

/// Read what a link holds (no file is downloaded yet).
pub async fn resolve(client: &Client, logged_in: bool, link: &str) -> Result<Plan, Refused> {
    let Some(url) = TrustedUrl::link(link.trim()) else {
        let msg = match tvfs_core::instance::active() {
            Some(server) => format!(
                "This is not a TVFS link (links on the server in use, {server}, or https on tvfs.tomasekvalla.cz). Only TVFS links can be downloaded."
            ),
            None => "This is not a TVFS link (https on tvfs.tomasekvalla.cz or tvfs-usercontent.tomasekvalla.cz, old links on files.tomasekvalla.cz too). Only TVFS links can be downloaded.".to_owned(),
        };
        return Err(Refused::new(EXIT_USAGE, "not_tvfs_link", msg));
    };
    let plan = match content::resolve(client, url.as_url()).await {
        Ok(Resolved::Content(c)) => Plan { what: "1 file".into(), items: vec![Item { url: c.url, rel: vec![c.name], size: None }], batch_id: None, logged_in },
        Ok(Resolved::Batch(b)) => {
            let items: Vec<Item> = b
                .files
                .into_iter()
                .enumerate()
                .map(|(i, f)| Item { url: f.url, rel: vec![f.name], size: b.sizes.get(i).and_then(|s| parse_size_text(s)) })
                .collect();
            Plan { what: format!("batch of {} file(s)", items.len()), items, batch_id: Some(b.id), logged_in }
        }
        Ok(Resolved::Share { meta, .. }) => {
            let items: Vec<Item> = meta
                .files
                .iter()
                .map(|f| Item {
                    url: meta.content(client.base(), f).url,
                    rel: f.relative_path.split(['/', '\\']).map(str::to_owned).collect(),
                    size: Some(f.size),
                })
                .collect();
            Plan { what: format!("TVFS Users Only share, {} file(s)", items.len()), items, batch_id: None, logged_in }
        }
        Ok(Resolved::Browser(_)) => {
            return Err(Refused::new(
                EXIT_USAGE,
                "not_a_file",
                "This TVFS link is not a file, a reader / player page, a batch page or a TVFS Users Only share, so there is nothing to download.",
            ))
        }
        Err(e) if e.is_auth() => return Err(needs_login(logged_in)),
        Err(e) => return Err(Refused::new(EXIT_FAILED, "error", format!("Could not open the link: {e}"))),
    };
    if plan.items.is_empty() {
        return Err(Refused::new(EXIT_FAILED, "error", "The link holds no files (expired or removed?)."));
    }
    Ok(plan)
}

// ── the run ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileState {
    Waiting,
    Active,
    Done,
    Failed,
}

#[derive(Debug, Clone)]
pub struct DlFile {
    pub name: String,
    pub done: u64,
    /// Exact once the download started, the page's estimate before.
    pub total: Option<u64>,
    pub state: FileState,
    pub error: Option<String>,
    pub path: Option<PathBuf>,
}

/// Shared between the download task and whatever draws it.
#[derive(Debug, Clone, Default)]
pub struct DlProgress {
    pub files: Vec<DlFile>,
    /// The server is packing the ZIP.
    pub packing: bool,
    pub finished: bool,
    pub cancelled: bool,
    /// Set when the whole run stopped early (e.g. the login was refused).
    pub fatal: Option<Refused>,
}

impl DlProgress {
    /// Bytes received and the (estimated) total of the files that did not fail.
    pub fn bytes(&self) -> (u64, u64) {
        let live = self.files.iter().filter(|f| f.state != FileState::Failed);
        live.fold((0, 0), |(d, t), f| (d + f.done, t + f.total.unwrap_or(f.done).max(f.done)))
    }
    pub fn count(&self, state: FileState) -> usize {
        self.files.iter().filter(|f| f.state == state).count()
    }
    pub fn unfinished(&self) -> usize {
        self.files.iter().filter(|f| matches!(f.state, FileState::Waiting | FileState::Active)).count()
    }
}

pub type Shared = Arc<Mutex<DlProgress>>;

/// The files a choice fetches, set up in a fresh progress.
pub fn start(plan: &Plan, choice: Choice) -> Shared {
    let files: Vec<(String, Option<u64>)> = match choice {
        Choice::All => plan.items.iter().map(|i| (i.name(), i.size)).collect(),
        Choice::One(n) => plan.items.get(n).map(|i| vec![(i.name(), i.size)]).unwrap_or_default(),
        Choice::Zip => vec![(format!("{}.zip", plan.batch_id.as_deref().unwrap_or("batch")), plan.size_hint())],
    };
    let files = files.into_iter().map(|(name, total)| DlFile { name, done: 0, total, state: FileState::Waiting, error: None, path: None }).collect();
    Arc::new(Mutex::new(DlProgress { files, packing: choice == Choice::Zip, ..Default::default() }))
}

pub fn lock(p: &Shared) -> std::sync::MutexGuard<'_, DlProgress> {
    p.lock().unwrap_or_else(|e| e.into_inner())
}

/// Download the chosen files one after another into `dir`, updating `progress` as bytes arrive.
pub async fn execute(client: Client, plan: Plan, choice: Choice, dir: PathBuf, progress: Shared, cancel: CancellationToken) {
    let items: Vec<Item> = match choice {
        Choice::All => plan.items.clone(),
        Choice::One(n) => plan.items.get(n).cloned().into_iter().collect(),
        Choice::Zip => {
            let id = plan.batch_id.clone().unwrap_or_default();
            let zip = tokio::select! {
                biased;
                _ = cancel.cancelled() => None,
                r = client.batch_zip(&id) => Some(r),
            };
            match zip {
                Some(Ok(url)) => vec![Item { url, rel: vec![format!("{id}.zip")], size: None }],
                other => {
                    let mut p = lock(&progress);
                    p.packing = false;
                    p.cancelled = cancel.is_cancelled();
                    if let Some(f) = p.files.first_mut() {
                        f.state = FileState::Failed;
                        f.error = Some(match other {
                            Some(Err(e)) => format!("the server could not pack the ZIP: {e}"),
                            _ => "cancelled".into(),
                        });
                    }
                    p.finished = true;
                    return;
                }
            }
        }
    };
    lock(&progress).packing = false;
    if let Err(e) = std::fs::create_dir_all(&dir) {
        let mut p = lock(&progress);
        p.fatal = Some(Refused::new(EXIT_FAILED, "error", format!("Could not create the folder {}: {e}", dir.display())));
        p.finished = true;
        return;
    }
    for (i, item) in items.iter().enumerate() {
        if cancel.is_cancelled() {
            break;
        }
        let dest = match unique_dest(&dir, &item.rel) {
            Ok(d) => d,
            Err(e) => {
                let mut p = lock(&progress);
                p.files[i].state = FileState::Failed;
                p.files[i].error = Some(e);
                continue;
            }
        };
        lock(&progress).files[i].state = FileState::Active;
        let prog = progress.clone();
        let r = client
            .download_to(&item.url, &dest, cancel.clone(), move |done, total| {
                let mut p = lock(&prog);
                let f = &mut p.files[i];
                f.done = done;
                if total.is_some() {
                    f.total = total;
                }
            })
            .await;
        let mut p = lock(&progress);
        match r {
            Ok(n) => {
                let f = &mut p.files[i];
                f.state = FileState::Done;
                f.done = n;
                f.total = Some(n);
                f.path = Some(dest);
            }
            // the login can lapse between the page and a file: say so once, for the whole run
            Err(e) if e.is_auth() && p.count(FileState::Done) == 0 => {
                p.fatal = Some(needs_login(plan.logged_in));
                p.files[i].state = FileState::Failed;
                break;
            }
            Err(e) => {
                let cancelled = cancel.is_cancelled();
                let f = &mut p.files[i];
                f.state = FileState::Failed;
                f.done = 0;
                f.error = Some(if cancelled { "cancelled".into() } else { e.to_string() });
            }
        }
    }
    let mut p = lock(&progress);
    p.cancelled = cancel.is_cancelled();
    for f in p.files.iter_mut().filter(|f| matches!(f.state, FileState::Waiting | FileState::Active)) {
        f.state = FileState::Failed;
        f.error = Some("cancelled".into());
    }
    p.finished = true;
}

/// Speed text: "12.4 MB/s · 99 Mbps".
pub fn speed_text(bps: f64) -> String {
    format!("{:.1} MB/s · {:.0} Mbps", bps / 1_048_576.0, bps * 8.0 / 1_000_000.0)
}

/// The folder downloads go to when none is given: the one chosen in the settings, else the Downloads folder (on a
/// phone its shared Download folder), else the current one.
pub fn default_dir() -> PathBuf {
    crate::settings::CliSettings::load()
        .download_dir
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(crate::places::downloads)
        .unwrap_or_else(|| PathBuf::from("."))
}

// ── `get <link>`: shell, scripts and agents ──────────────────────────────────

pub async fn run(a: &AgentArgs, link: &str) -> i32 {
    let (client, logged_in) = match client() {
        Ok(c) => c,
        Err(r) => return fail(a.json, r.code, r.status, &r.message),
    };
    let plan = match resolve(&client, logged_in, link).await {
        Ok(p) => p,
        Err(r) => return fail(a.json, r.code, r.status, &r.message),
    };
    if a.list {
        print_list(&plan, a.json);
        return EXIT_OK;
    }
    let choice = if a.zip {
        if plan.batch_id.is_none() {
            return fail(a.json, EXIT_USAGE, "not_a_batch", "--zip works only with a batch page link (any other link is already one download per file).");
        }
        Choice::Zip
    } else if let Some(n) = a.pick {
        if n == 0 || n > plan.items.len() {
            return fail(a.json, EXIT_USAGE, "no_such_file", &format!("--pick {n}: the link holds {} file(s); list them with --list.", plan.items.len()));
        }
        Choice::One(n - 1)
    } else {
        Choice::All
    };
    // an agent keeps the current folder (its working directory); a person in a terminal gets it too, as before
    let dir = a.out.clone().unwrap_or_else(|| PathBuf::from("."));
    let progress = start(&plan, choice);
    let cancel = CancellationToken::new();
    let started = Instant::now();
    let live = !a.json && std::io::stderr().is_terminal() && std::env::var_os("NATIVEFS_NO_LIVE").is_none();
    let task = tokio::spawn(execute(client, plan.clone(), choice, dir.clone(), progress.clone(), cancel.clone()));
    {
        // Ctrl+C: stop cleanly (the partial file is removed)
        let cancel = cancel.clone();
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                cancel.cancel();
            }
        });
    }
    let colors = Colors::detect();
    let mut clock = BatchClock::new();
    let mut view: Option<ClockView>;
    let mut drawn = 0usize;
    let mut last_note = Instant::now();
    let mut frame = 0u64;
    loop {
        let finished = task.is_finished();
        let snap = lock(&progress).clone();
        let (done, total) = snap.bytes();
        let v = clock.tick(started.elapsed().as_secs_f64(), done, total, snap.unfinished(), snap.packing, snap.count(FileState::Active) > 0);
        view = Some(v);
        if live {
            let block = live_block(&snap, &v, &plan, choice, &colors, frame, terminal_width());
            let mut err = std::io::stderr().lock();
            if drawn > 0 {
                let _ = write!(err, "\x1b[{drawn}A");
            }
            for line in &block {
                let _ = writeln!(err, "\x1b[2K{line}");
            }
            // a shorter block than last time: clear what is left below it
            for _ in block.len()..drawn {
                let _ = writeln!(err, "\x1b[2K");
            }
            if drawn > block.len() {
                let _ = write!(err, "\x1b[{}A", drawn - block.len());
            }
            let _ = err.flush();
            drawn = block.len();
        } else if !a.json && last_note.elapsed() >= Duration::from_secs(10) {
            // a line on stderr every 10 s keeps a long download from looking stuck
            last_note = Instant::now();
            eprintln!("{}", plain_progress_line(&snap, &v));
        }
        if finished {
            break;
        }
        frame += 1;
        tokio::time::sleep(Duration::from_millis(if live { 150 } else { 500 })).await;
    }
    let _ = task.await;
    let p = lock(&progress).clone();
    if let Some(r) = &p.fatal {
        return fail(a.json, r.code, r.status, &r.message);
    }
    let secs = started.elapsed().as_secs_f64();
    let active = view.map_or(secs, |v| v.active_s).max(0.001);
    let ok = p.count(FileState::Done);
    let bytes: u64 = p.files.iter().filter(|f| f.state == FileState::Done).map(|f| f.done).sum();
    let avg = bytes as f64 / active;
    let status = if p.cancelled && ok < p.files.len() {
        "cancelled"
    } else if ok == p.files.len() {
        "downloaded"
    } else if ok == 0 {
        "failed"
    } else {
        "partial"
    };
    let shown_dir = display_path(&dir);
    if a.json {
        let files: Vec<_> = p
            .files
            .iter()
            .map(|f| match f.state {
                FileState::Done => json!({ "name": f.name, "ok": true, "path": f.path.as_deref().map(display_path), "size": f.done }),
                _ => json!({ "name": f.name, "ok": false, "error": f.error.clone().unwrap_or_else(|| "not downloaded".into()) }),
            })
            .collect();
        println!(
            "{}",
            json!({
                "status": status, "downloaded": ok > 0, "folder": shown_dir, "files": files, "total_bytes": bytes,
                "mode": match choice { Choice::All => "all", Choice::One(_) => "one", Choice::Zip => "zip" },
                "elapsed_seconds": (secs * 100.0).round() / 100.0,
                "average_mb_per_second": (avg / 1_048_576.0 * 100.0).round() / 100.0,
            })
        );
    } else {
        // the live block already lists the files: a person at the terminal gets only the summary (and failures)
        let compact = live && std::io::stdout().is_terminal();
        print!("{}", render_text(&p, &shown_dir, bytes, secs, avg, &colors, compact));
    }
    if ok == p.files.len() {
        EXIT_OK
    } else {
        EXIT_FAILED
    }
}

fn print_list(plan: &Plan, json_mode: bool) {
    if json_mode {
        let files: Vec<_> = plan.items.iter().enumerate().map(|(i, it)| json!({ "pick": i + 1, "name": it.name(), "size": it.size })).collect();
        println!("{}", json!({ "status": "listed", "what": plan.what, "zip_available": plan.batch_id.is_some(), "files": files }));
        return;
    }
    let mut out = format!("{}{}:\n", plan.what, if plan.batch_id.is_some() { " (also as one ZIP: --zip)" } else { "" });
    for (i, it) in plan.items.iter().enumerate() {
        out.push_str(&format!("  {:>3}  {}{}\n", i + 1, it.name(), it.size.map(|s| format!("  ({})", fmt_bytes(s))).unwrap_or_default()));
    }
    out.push_str("Download one with --pick <number>, all of them without it.\n");
    print!("{out}");
}

fn plain_progress_line(p: &DlProgress, v: &ClockView) -> String {
    if p.packing {
        return "the server is packing the ZIP…".into();
    }
    let (done, total) = p.bytes();
    let mut s = format!("downloading: {} / {}", fmt_bytes(done), fmt_bytes(total));
    if let Some(b) = v.speed_bps {
        s.push_str(&format!(", {}", speed_text(b)));
    }
    if let Some(l) = v.left_s {
        s.push_str(&format!(", {}", left_text(l)));
    }
    s
}

fn render_text(p: &DlProgress, dir: &str, bytes: u64, secs: f64, avg: f64, c: &Colors, compact: bool) -> String {
    let ok = p.count(FileState::Done);
    let mut out = format!(
        "{}{}Downloaded {ok} of {} file(s){} ({}) into {dir} in {}, average {}\n",
        c.bold(),
        c.fg(ACCENT),
        p.files.len(),
        c.reset(),
        fmt_bytes(bytes),
        if secs < 1.0 { "under 1 s".to_owned() } else { elapsed_text(secs) },
        speed_text(avg)
    );
    for f in &p.files {
        match f.state {
            FileState::Done if compact => {}
            FileState::Done => out.push_str(&format!(
                "  {}✔{} {} ({})\n",
                c.fg(GOOD),
                c.reset(),
                f.path.as_deref().map(display_path).unwrap_or_default(),
                fmt_bytes(f.done)
            )),
            _ => out.push_str(&format!("  {}✘{} {} FAILED: {}\n", c.fg(BAD), c.reset(), f.name, f.error.as_deref().unwrap_or("not downloaded"))),
        }
    }
    out
}

// ── the live block (stderr) ──────────────────────────────────────────────────

const GRAD_A: (u8, u8, u8) = (0x00, 0xe6, 0xbd);
const GRAD_B: (u8, u8, u8) = (0x84, 0x55, 0xff);
const ACCENT: (u8, u8, u8) = (0x2f, 0xff, 0xc4);
const ACCENT2: (u8, u8, u8) = (0xb0, 0x83, 0xff);
const DIM: (u8, u8, u8) = (0x9a, 0xa6, 0xbd);
const GOOD: (u8, u8, u8) = (0x2f, 0xff, 0xc4);
const BAD: (u8, u8, u8) = (0xff, 0x6b, 0x6b);
const TEXT: (u8, u8, u8) = (0xe8, 0xec, 0xf4);
const TRACK: (u8, u8, u8) = (0x2a, 0x30, 0x3c);

/// ANSI colours: true colour where the terminal says so, 256 colours otherwise, none with NO_COLOR or off a terminal.
struct Colors {
    on: bool,
    truecolor: bool,
}

impl Colors {
    fn detect() -> Self {
        let on = std::io::stderr().is_terminal() && std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
        let ct = std::env::var("COLORTERM").unwrap_or_default();
        // Windows Terminal and current consoles understand 24-bit colour
        let truecolor = ct.contains("truecolor") || ct.contains("24bit") || cfg!(windows) || std::env::var_os("WT_SESSION").is_some();
        Self { on, truecolor }
    }
    fn fg(&self, c: (u8, u8, u8)) -> String {
        if !self.on {
            String::new()
        } else if self.truecolor {
            format!("\x1b[38;2;{};{};{}m", c.0, c.1, c.2)
        } else {
            format!("\x1b[38;5;{}m", to_256(c))
        }
    }
    fn bold(&self) -> &'static str {
        if self.on {
            "\x1b[1m"
        } else {
            ""
        }
    }
    fn reset(&self) -> &'static str {
        if self.on {
            "\x1b[0m"
        } else {
            ""
        }
    }
}

fn to_256(c: (u8, u8, u8)) -> u8 {
    let q = |v: u8| if v < 48 { 0 } else if v < 115 { 1 } else { (v - 35) / 40 };
    16 + 36 * q(c.0) + 6 * q(c.1) + q(c.2)
}

fn mix(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    (l(a.0, b.0), l(a.1, b.1), l(a.2, b.2))
}

fn terminal_width() -> usize {
    #[cfg(feature = "tui")]
    if let Ok((w, _)) = ratatui::crossterm::terminal::size() {
        return w as usize;
    }
    std::env::var("COLUMNS").ok().and_then(|c| c.parse().ok()).unwrap_or(80)
}

const SPIN: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// A gradient bar: filled cells blend the TVFS gradient, the rest is a dim track. Eighth blocks give a smooth edge.
fn bar(c: &Colors, width: usize, frac: f64) -> String {
    let cells = width.max(4);
    let exact = frac.clamp(0.0, 1.0) * cells as f64;
    let full = exact.floor() as usize;
    let part = ((exact - full as f64) * 8.0).floor() as usize;
    let eighths = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"];
    let mut s = String::new();
    for i in 0..cells {
        let col = mix(GRAD_A, GRAD_B, i as f32 / (cells - 1).max(1) as f32);
        if i < full {
            s.push_str(&format!("{}█", c.fg(col)));
        } else if i == full && part > 0 {
            s.push_str(&format!("{}{}", c.fg(col), eighths[part]));
        } else {
            s.push_str(&format!("{}{}", c.fg(TRACK), if c.on { "█" } else { "·" }));
        }
    }
    s.push_str(c.reset());
    s
}

fn fit(s: &str, w: usize) -> String {
    let n = s.chars().count();
    if n <= w {
        format!("{s}{}", " ".repeat(w - n))
    } else if w > 1 {
        format!("{}…", s.chars().take(w - 1).collect::<String>())
    } else {
        String::new()
    }
}

fn live_block(p: &DlProgress, v: &ClockView, plan: &Plan, choice: Choice, c: &Colors, frame: u64, cols: usize) -> Vec<String> {
    let w = cols.clamp(40, 100) - 2;
    let (done, total) = p.bytes();
    // a file of unknown size may still be coming: never 100 % before the end
    let all_done = p.finished && p.count(FileState::Done) == p.files.len();
    let frac = if all_done { 1.0 } else if total > 0 { (done as f64 / total as f64).min(0.999) } else { 0.0 };
    let spin = SPIN[(frame as usize) % SPIN.len()];
    let what = match choice {
        Choice::All => plan.what.clone(),
        Choice::One(_) => format!("1 file of a {}", plan.what),
        Choice::Zip => format!("{} as one ZIP", plan.what),
    };
    let mut title = String::new();
    for (i, ch) in "naTiVeFS".chars().enumerate() {
        title.push_str(&format!("{}{}{ch}", c.fg(mix(GRAD_A, GRAD_B, i as f32 / 7.0)), c.bold()));
    }
    let verb = if !p.finished { "downloading" } else if p.cancelled { "cancelled" } else { "downloaded" };
    let mut lines = vec![format!(" {title}{}  {}{verb} {what}{}", c.reset(), c.fg(DIM), c.reset())];
    if p.packing {
        lines.push(format!(" {}{spin}{} the server is packing the ZIP…", c.fg(ACCENT), c.reset()));
        return lines;
    }
    let pct = format!("{:>3.0}%", frac * 100.0);
    lines.push(format!(
        " {} {}{}{pct}{}  {}{} / {}{}",
        bar(c, w.saturating_sub(30), frac),
        c.bold(),
        c.fg(TEXT),
        c.reset(),
        c.fg(DIM),
        fmt_bytes(done),
        fmt_bytes(total),
        c.reset()
    ));
    let dash = "–".to_owned();
    // the last frame (drawn once it ended) shows no live speed and no estimate
    let speed = if p.finished { dash.clone() } else { v.speed_bps.map_or(dash.clone(), speed_text) };
    let avg = v.avg_bps.map_or(dash.clone(), |b| format!("{:.1} MB/s", b / 1_048_576.0));
    let left = if p.finished {
        if p.cancelled { "cancelled".to_owned() } else { "done".to_owned() }
    } else if v.stalled {
        "waiting for data…".to_owned()
    } else {
        v.left_s.map_or(dash, left_text)
    };
    lines.push(format!(
        " {}speed{} {}{speed}{}   {}avg{} {avg}   {}TE{} {}   {}{left}{}",
        c.fg(DIM),
        c.reset(),
        c.fg(ACCENT2),
        c.reset(),
        c.fg(DIM),
        c.reset(),
        c.fg(DIM),
        c.reset(),
        elapsed_text(v.active_s),
        c.fg(ACCENT),
        c.reset()
    ));
    // the files: the active one with its neighbours, at most 6 rows
    let n = p.files.len();
    if n > 1 {
        let active = p
            .files
            .iter()
            .position(|f| f.state == FileState::Active)
            .unwrap_or_else(|| p.files.iter().rposition(|f| f.state != FileState::Waiting).unwrap_or(0));
        let rows = 6.min(n);
        let first = active.saturating_sub(2).min(n - rows);
        if first > 0 {
            lines.push(format!("   {}… {first} above{}", c.fg(DIM), c.reset()));
        }
        let name_w = w.saturating_sub(28).max(10);
        for f in &p.files[first..first + rows] {
            let (icon, col) = match f.state {
                FileState::Waiting => ("·", DIM),
                FileState::Active => (spin, ACCENT),
                FileState::Done => ("✔", GOOD),
                FileState::Failed => ("✘", BAD),
            };
            let size = match f.state {
                FileState::Active => format!("{} / {}", fmt_bytes(f.done), f.total.map(fmt_bytes).unwrap_or_else(|| "?".into())),
                FileState::Failed => f.error.clone().unwrap_or_else(|| "failed".into()),
                _ => f.total.map(fmt_bytes).unwrap_or_default(),
            };
            lines.push(format!("   {}{icon}{} {}{}{}  {}{size}{}", c.fg(col), c.reset(), c.fg(TEXT), fit(&f.name, name_w), c.reset(), c.fg(DIM), c.reset()));
        }
        if first + rows < n {
            lines.push(format!("   {}… {} more{}", c.fg(DIM), n - first - rows, c.reset()));
        }
    }
    lines
}

/// One part of a file name from the server, made safe as a single local name: no folder separators, no `..`, no
/// characters or names Windows refuses (the server is trusted to be TVFS, but its names come from other users).
fn clean_component(s: &str) -> String {
    let mut c: String = s.chars().map(|ch| if ch.is_control() || "<>:\"/\\|?*".contains(ch) { '_' } else { ch }).collect();
    c = c.trim().trim_end_matches(['.', ' ']).to_owned();
    if c.is_empty() || c == "." || c == ".." {
        c = "_".into();
    }
    let stem = c.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.len() == 4 && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        c.insert(0, '_');
    }
    // long names: keep the end (the extension) and the start
    if c.chars().count() > 180 {
        let chars: Vec<char> = c.chars().collect();
        c = chars[..120].iter().chain(chars[chars.len() - 50..].iter()).collect();
    }
    c
}

/// Where a file goes: `dir/folder/name`, with ` (1)`, ` (2)`, ... before the extension when the name is taken.
fn unique_dest(dir: &Path, rel: &[String]) -> Result<PathBuf, String> {
    let parts: Vec<String> = rel.iter().filter(|s| !s.trim().is_empty()).map(|s| clean_component(s)).collect();
    let Some((name, folders)) = parts.split_last() else { return Err("the file has no name".into()) };
    let mut parent = dir.to_path_buf();
    for f in folders {
        parent.push(f);
    }
    std::fs::create_dir_all(&parent).map_err(|e| format!("could not create {}: {e}", parent.display()))?;
    let (stem, ext) = match name.rfind('.') {
        Some(d) if d > 0 => (&name[..d], &name[d..]),
        _ => (name.as_str(), ""),
    };
    for n in 0..1000 {
        let candidate = if n == 0 { parent.join(name) } else { parent.join(format!("{stem} ({n}){ext}")) };
        // a `.part` beside it is another download still running
        let part = candidate.with_file_name(format!("{}.part", candidate.file_name().and_then(|f| f.to_str()).unwrap_or("")));
        if !candidate.exists() && !part.exists() {
            return Ok(candidate);
        }
    }
    Err(format!("too many files named {name} in {}", parent.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_texts_of_a_batch_page() {
        assert_eq!(parse_size_text("1.5 MB"), Some(1_572_864));
        assert_eq!(parse_size_text("640 KB"), Some(655_360));
        assert_eq!(parse_size_text("12 B"), Some(12));
        assert_eq!(parse_size_text("2,0 GB"), Some(2_147_483_648));
        assert_eq!(parse_size_text("?"), None);
        assert_eq!(parse_size_text(""), None);
    }

    #[test]
    fn progress_counts_and_bytes() {
        let plan = Plan {
            what: "batch".into(),
            items: vec![
                Item { url: "u1".into(), rel: vec!["a.txt".into()], size: Some(100) },
                Item { url: "u2".into(), rel: vec!["b.txt".into()], size: None },
            ],
            batch_id: Some("batch_1".into()),
            logged_in: false,
        };
        assert_eq!(plan.size_hint(), None);
        let p = start(&plan, Choice::All);
        {
            let mut g = lock(&p);
            g.files[0].done = 40;
            g.files[1].state = FileState::Failed;
        }
        let g = lock(&p).clone();
        assert_eq!(g.bytes(), (40, 100));
        assert_eq!(g.unfinished(), 1);
        assert_eq!(lock(&start(&plan, Choice::One(1))).files[0].name, "b.txt");
        let z = lock(&start(&plan, Choice::Zip)).clone();
        assert!(z.packing && z.files.len() == 1 && z.files[0].name == "batch_1.zip");
    }

    #[test]
    fn the_live_block_fits_and_shows_the_numbers() {
        let plan = Plan { what: "batch of 3 file(s)".into(), items: vec![], batch_id: None, logged_in: false };
        let mut p = DlProgress::default();
        for (i, st) in [FileState::Done, FileState::Active, FileState::Waiting].into_iter().enumerate() {
            p.files.push(DlFile { name: format!("file{i}.bin"), done: if i == 0 { 2048 } else { 1024 }, total: Some(2048), state: st, error: None, path: None });
        }
        let v = ClockView { speed_bps: Some(10.0 * 1_048_576.0), avg_bps: Some(8.0 * 1_048_576.0), left_s: Some(42.0), active_s: 5.0, stalled: false };
        let c = Colors { on: false, truecolor: false };
        let lines = live_block(&p, &v, &plan, Choice::All, &c, 0, 80);
        let all = lines.join("\n");
        assert!(all.contains("10.0 MB/s · 84 Mbps"), "{all}");
        assert!(all.contains("avg 8.0 MB/s") && all.contains("TE 5s") && all.contains("ETA: 42s"), "{all}");
        assert!(all.contains("✔ file0.bin") && all.contains("file2.bin"), "{all}");
        assert!(lines.iter().all(|l| l.chars().count() <= 100), "{all}");
    }

    #[test]
    fn names_from_the_server_stay_inside_the_folder() {
        assert_eq!(clean_component(".."), "_");
        assert_eq!(clean_component("a/b\\c"), "a_b_c");
        assert_eq!(clean_component("C:evil"), "C_evil");
        assert_eq!(clean_component("con.txt"), "_con.txt");
        assert_eq!(clean_component("COM1"), "_COM1");
        assert_eq!(clean_component("COMMON.txt"), "COMMON.txt");
        assert_eq!(clean_component("notes. "), "notes");
        assert_eq!(clean_component("tab\there"), "tab_here");
        let long = format!("{}.md", "x".repeat(300));
        assert!(clean_component(&long).ends_with(".md") && clean_component(&long).chars().count() == 170);
    }

    #[test]
    fn existing_files_are_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let rel = vec!["photos".to_string(), "a.png".to_string()];
        let first = unique_dest(dir.path(), &rel).unwrap();
        assert_eq!(first, dir.path().join("photos").join("a.png"));
        std::fs::write(&first, b"x").unwrap();
        assert_eq!(unique_dest(dir.path(), &rel).unwrap(), dir.path().join("photos").join("a (1).png"));
        std::fs::write(dir.path().join("photos").join("a (1).png.part"), b"x").unwrap();
        assert_eq!(unique_dest(dir.path(), &rel).unwrap(), dir.path().join("photos").join("a (2).png"));
        // a hostile path from a share cannot climb out
        let p = unique_dest(dir.path(), &["..".into(), "..".into(), "x.txt".into()]).unwrap();
        assert!(p.starts_with(dir.path()), "{}", p.display());
        assert!(unique_dest(dir.path(), &[]).is_err());
    }
}
