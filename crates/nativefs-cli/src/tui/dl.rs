//! The full-screen downloader: paste a TVFS link, pick a file, the whole batch or the batch as one ZIP, and watch it
//! come in. No login is needed for public links. The engine is `crate::download`; drawing is `ui::draw_download`.

use std::path::PathBuf;
use std::time::Instant;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio_util::sync::CancellationToken;
use tvfs_core::fmt::fmt_bytes;
use tvfs_core::upload::clock::{BatchClock, ClockView};

use super::app::{App, Msg, Screen};
use crate::download::{self, Choice, FileState, Plan, Shared};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DlPhase {
    #[default]
    Link,
    Resolving,
    Choose,
    Running,
    Done,
}

#[derive(Default)]
pub struct DlState {
    pub phase: DlPhase,
    pub link: String,
    pub plan: Option<Plan>,
    /// Cursor in `rows()`.
    pub row: usize,
    pub dir: PathBuf,
    pub progress: Option<Shared>,
    pub cancel: Option<CancellationToken>,
    pub clock: BatchClock,
    pub view: Option<ClockView>,
    pub started: Option<Instant>,
    /// Seconds from the start to the end (wall clock).
    pub elapsed: f64,
    pub error: Option<String>,
    pub choice: Option<Choice>,
    /// Started as `naTiVeFS-cli downloader`: leaving it quits.
    pub standalone: bool,
    pub confirm_cancel: bool,
    /// The screen to return to.
    pub from: Option<Screen>,
}

/// One choice on the "what to download" list.
pub struct DlRow {
    pub choice: Choice,
    pub label: String,
    pub detail: String,
}

impl DlState {
    pub fn rows(&self) -> Vec<DlRow> {
        let Some(plan) = &self.plan else { return Vec::new() };
        let size = |s: Option<u64>| s.map(fmt_bytes).unwrap_or_default();
        let mut rows = Vec::new();
        if plan.items.len() > 1 {
            rows.push(DlRow { choice: Choice::All, label: format!("All {} files", plan.items.len()), detail: plan.size_hint().map(|s| format!("~{}", fmt_bytes(s))).unwrap_or_default() });
        }
        if plan.batch_id.is_some() {
            rows.push(DlRow { choice: Choice::Zip, label: "Everything as one ZIP".into(), detail: "packed by the server".into() });
        }
        for (i, it) in plan.items.iter().enumerate() {
            rows.push(DlRow { choice: Choice::One(i), label: it.name(), detail: size(it.size) });
        }
        rows
    }

    /// Bytes done / total, files done / all, from the live progress.
    pub fn snapshot(&self) -> Option<download::DlProgress> {
        self.progress.as_ref().map(|p| download::lock(p).clone())
    }
}

impl App {
    /// Open the downloader; with a link it starts reading it at once.
    pub fn open_downloader(&mut self, link: Option<String>, standalone: bool) {
        let from = if self.screen == Screen::Download { self.dl.from } else { Some(self.screen) };
        let dir = self.dl_default_dir.clone().unwrap_or_else(download::default_dir);
        self.dl = DlState { standalone, from, dir, ..Default::default() };
        self.screen = Screen::Download;
        if let Some(l) = link.filter(|l| !l.trim().is_empty()) {
            self.dl.link = l.trim().to_owned();
            self.dl_resolve();
        }
        self.dirty = true;
    }

    fn dl_resolve(&mut self) {
        if self.dl.link.trim().is_empty() {
            self.dl.error = Some("Paste a TVFS link first.".into());
            return;
        }
        self.dl.phase = DlPhase::Resolving;
        self.dl.error = None;
        let (client, logged_in, tx, link) = (self.client.clone(), self.user.is_some(), self.tx.clone(), self.dl.link.clone());
        self.rt.spawn(async move {
            let r = download::resolve(&client, logged_in, &link).await.map_err(|e| e.message);
            let _ = tx.send(Msg::DlResolved(r));
        });
    }

    pub fn dl_resolved(&mut self, r: Result<Plan, String>) {
        if self.dl.phase != DlPhase::Resolving {
            return;
        }
        match r {
            Ok(plan) => {
                // a single file needs no choice: it starts right away
                let single = plan.items.len() == 1 && plan.batch_id.is_none();
                self.dl.plan = Some(plan);
                self.dl.row = 0;
                self.dl.phase = DlPhase::Choose;
                if single {
                    self.dl_start();
                }
            }
            Err(e) => {
                self.dl.phase = DlPhase::Link;
                self.dl.error = Some(e);
            }
        }
        self.dirty = true;
    }

    fn dl_start(&mut self) {
        let rows = self.dl.rows();
        let (Some(plan), Some(row)) = (self.dl.plan.clone(), rows.get(self.dl.row)) else { return };
        let choice = row.choice;
        let progress = download::start(&plan, choice);
        let cancel = CancellationToken::new();
        self.dl.choice = Some(choice);
        self.dl.progress = Some(progress.clone());
        self.dl.cancel = Some(cancel.clone());
        self.dl.clock = BatchClock::new();
        self.dl.view = None;
        self.dl.started = Some(Instant::now());
        self.dl.confirm_cancel = false;
        self.dl.phase = DlPhase::Running;
        let (client, dir) = (self.client.clone(), self.dl.dir.clone());
        self.rt.spawn(download::execute(client, plan, choice, dir, progress, cancel));
    }

    /// Every ~150 ms while it runs: feed the clock, notice the end.
    pub fn dl_tick(&mut self) {
        if self.dl.phase != DlPhase::Running {
            return;
        }
        let Some(snap) = self.dl.snapshot() else { return };
        let started = self.dl.started.unwrap_or_else(Instant::now);
        let (done, total) = snap.bytes();
        let v = self.dl.clock.tick(started.elapsed().as_secs_f64(), done, total, snap.unfinished(), snap.packing, snap.count(FileState::Active) > 0);
        self.dl.view = Some(v);
        if snap.finished {
            self.dl.elapsed = started.elapsed().as_secs_f64();
            self.dl.phase = DlPhase::Done;
            self.dl.confirm_cancel = false;
            if let Some(f) = &snap.fatal {
                self.dl.error = Some(f.message.clone());
            }
        }
        self.dirty = true;
    }

    fn dl_leave(&mut self) {
        if self.dl.standalone {
            self.quit = true;
            return;
        }
        self.screen = match self.dl.from {
            Some(Screen::Login) | None if self.user.is_none() => Screen::Login,
            Some(s) if s != Screen::Download => s,
            _ => Screen::Menu,
        };
    }

    pub fn dl_paste(&mut self, s: &str) {
        if self.dl.phase == DlPhase::Link {
            self.dl.link.push_str(s.trim());
            self.dl.error = None;
        }
    }

    /// Clicking a row of the choice list: select it; a second click starts it.
    pub fn dl_click_row(&mut self, i: usize) {
        if self.dl.phase != DlPhase::Choose {
            return;
        }
        if self.dl.row == i {
            self.dl_start();
        } else {
            self.dl.row = i;
        }
    }

    pub fn key_download(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match self.dl.phase {
            DlPhase::Link => match k.code {
                KeyCode::Esc => self.dl_leave(),
                KeyCode::Enter => self.dl_resolve(),
                KeyCode::Backspace => {
                    self.dl.link.pop();
                }
                KeyCode::Char('u') if ctrl => self.dl.link.clear(),
                KeyCode::Char(c) if !ctrl => {
                    self.dl.link.push(c);
                    self.dl.error = None;
                }
                _ => {}
            },
            DlPhase::Resolving => {
                if k.code == KeyCode::Esc {
                    self.dl.phase = DlPhase::Link;
                }
            }
            DlPhase::Choose => {
                let n = self.dl.rows().len().max(1);
                match k.code {
                    KeyCode::Up | KeyCode::Char('k') => self.dl.row = (self.dl.row + n - 1) % n,
                    KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => self.dl.row = (self.dl.row + 1) % n,
                    KeyCode::PageUp => self.dl.row = self.dl.row.saturating_sub(10),
                    KeyCode::PageDown => self.dl.row = (self.dl.row + 10).min(n - 1),
                    KeyCode::Home => self.dl.row = 0,
                    KeyCode::End => self.dl.row = n - 1,
                    KeyCode::Enter | KeyCode::Right => self.dl_start(),
                    KeyCode::Char('a') => {
                        if let Some(i) = self.dl.rows().iter().position(|r| r.choice == Choice::All) {
                            self.dl.row = i;
                            self.dl_start();
                        }
                    }
                    KeyCode::Char('z') => {
                        if let Some(i) = self.dl.rows().iter().position(|r| r.choice == Choice::Zip) {
                            self.dl.row = i;
                            self.dl_start();
                        }
                    }
                    KeyCode::Char('f') => {
                        let d = self.dl.dir.clone();
                        self.choose_folder(super::app::FolderFor::Downloader, d);
                    }
                    KeyCode::Esc | KeyCode::Left | KeyCode::Backspace => self.dl.phase = DlPhase::Link,
                    _ => {}
                }
            }
            DlPhase::Running => {
                if self.dl.confirm_cancel {
                    match k.code {
                        KeyCode::Char('y') | KeyCode::Char('c') | KeyCode::Enter => {
                            if let Some(c) = &self.dl.cancel {
                                c.cancel();
                            }
                            self.dl.confirm_cancel = false;
                        }
                        KeyCode::Char('n') | KeyCode::Esc => self.dl.confirm_cancel = false,
                        _ => {}
                    }
                } else if matches!(k.code, KeyCode::Char('c') | KeyCode::Esc) {
                    self.dl.confirm_cancel = true;
                }
            }
            DlPhase::Done => match k.code {
                KeyCode::Char('o') | KeyCode::Enter => {
                    let dir = std::path::absolute(&self.dl.dir).unwrap_or_else(|_| self.dl.dir.clone());
                    if !super::app::open_folder(&dir) {
                        self.toast(format!("Saved in {}", dir.display()), false);
                    }
                }
                KeyCode::Char('n') => {
                    let (standalone, from) = (self.dl.standalone, self.dl.from);
                    self.dl = DlState { standalone, from, dir: self.dl.dir.clone(), ..Default::default() };
                }
                KeyCode::Esc | KeyCode::Char('m') | KeyCode::Char('q') | KeyCode::Left => self.dl_leave(),
                _ => {}
            },
        }
    }

    /// Ctrl+C on the downloader: ask before stopping a running download, else leave.
    pub fn dl_ctrl_c(&mut self) {
        if self.dl.phase == DlPhase::Running {
            self.dl.confirm_cancel = true;
        } else {
            self.quit = true;
        }
    }
}
