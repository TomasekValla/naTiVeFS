//! State and behaviour of the full-screen interface. Drawing lives in `ui.rs`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use tvfs_core::config::{AutoCopy, Config};
use tvfs_core::models::{RecentFiles, Status, SyncEntry};
use tvfs_core::upload::{protected_limit_message, Control, Run, UploadRequest, PROTECTED_MAX_FILES};
use tvfs_core::{session, Client};

use super::picker::{Kind, Picker};
use super::theme::Theme;
use crate::common::*;
use crate::expiry;
use crate::links::{self, Finished, Prefs};
use crate::settings::{CliSettings, PickerMode, ThemeMode};

pub enum Msg {
    Key(KeyEvent),
    Mouse(MouseEvent),
    Paste(String),
    Resize,
    LoggedIn(Result<String, String>),
    Status(Result<(u32, Status), String>),
    Recent(Result<Vec<SyncEntry>, String>),
    /// Name of the deleted upload and the outcome.
    Deleted(String, Result<(), String>),
    Picked(Vec<PathBuf>),
    /// The system dialog opened from the Upload entry returned these files / this folder.
    PickedDirect(Vec<PathBuf>),
    /// The system dialog was closed without a choice.
    PickCancelled,
    Finished(Box<Finished>, f64),
    Styled(String, Option<tvfs_core::models::StyledLinkStatus>),
    /// What a link for the downloader holds.
    DlResolved(Result<crate::download::Plan, String>),
    /// The newest release, when it is newer than this build.
    Update(tvfs_core::update::LatestNotice),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Login,
    Menu,
    Picker,
    Options,
    Uploading,
    Result,
    Recent,
    Settings,
    /// Waiting for the system file dialog (setting "Pick files with: system dialog").
    SystemPick,
    /// Downloading from a link (no login needed for public links).
    Download,
}

impl Screen {
    /// Screens with a "‹ Back" row on top (reached with Up from the first item).
    pub fn has_back(self) -> bool {
        matches!(self, Self::Picker | Self::Options | Self::Result | Self::Recent | Self::Settings | Self::SystemPick)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Back,
    Menu(usize),
    PickerRow(usize),
    Recent(usize),
    ResultRow(usize),
    Setting(usize),
    Expiry(usize),
    OptRow(usize),
    /// A choice of a switch on the options screen: (row, choice).
    OptSet(usize, usize),
    DlRow(usize),
}

pub const MENU: [(&str, char); 6] = [("Upload files", 'u'), ("Recent uploads", 'r'), ("Download from a link", 'd'), ("Settings", 's'), ("Log out", 'l'), ("Quit", 'q')];
pub const SETTINGS_ROWS: usize = 8;

/// Who asked for a folder from the file browser in folder mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderFor {
    Downloader,
    Settings,
}

#[derive(Default)]
pub struct LoginState {
    pub user: String,
    pub pass: String,
    pub field: usize,
    pub busy: bool,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct StatusInfo {
    pub checked: bool,
    pub online: bool,
    pub latency_ms: Option<u32>,
    pub used: String,
    pub tier: u8,
}

pub struct Options {
    pub expiry: usize,
    pub anonymize: bool,
    pub users_only: bool,
    /// Keep the GPS location of photos and videos (the row only exists when such files are selected).
    pub keep_location: bool,
    /// Name of the batch, typed on its row (which only exists for several public files).
    pub name: String,
    pub row: usize,
    pub files: Vec<tvfs_core::upload::UploadFile>,
    /// The screen "Back" returns to.
    pub from: Screen,
}

impl Options {
    pub fn has_audio(&self) -> bool {
        self.files.iter().any(is_audio)
    }

    pub fn has_media(&self) -> bool {
        self.files.iter().any(crate::common::is_photo_or_video)
    }

    /// The rows top to bottom: the files that take a choice of their own (audio: audio or voice note, text: written
    /// with AI), expiry, who can open, (several public files) batch name, (photos / videos) location, file names.
    pub fn kinds(&self) -> Vec<OptKind> {
        let mut v: Vec<OptKind> = (0..self.files.len()).filter(|i| self.file_choices(*i).is_some()).map(OptKind::File).collect();
        v.extend([OptKind::Expiry, OptKind::Access]);
        if self.files.len() > 1 && !self.users_only {
            v.push(OptKind::BatchName);
        }
        if self.has_media() {
            v.push(OptKind::Location);
        }
        v.push(OptKind::Names);
        v
    }

    pub fn rows(&self) -> usize {
        self.kinds().len()
    }

    pub fn expiry_row(&self) -> usize {
        self.kinds().iter().position(|k| *k == OptKind::Expiry).unwrap_or(0)
    }

    /// The per-file choices like the web's file list: "Audio | Voice note" or "Written with AI: No | Partly | Fully".
    pub fn file_choices(&self, i: usize) -> Option<&'static [&'static str]> {
        let f = self.files.get(i)?;
        if is_audio(f) {
            Some(&["Audio", "Voice note"])
        } else if is_text(f) {
            Some(&["No AI", "Partly AI", "Fully AI"])
        } else {
            None
        }
    }

    pub fn choices(&self, k: OptKind) -> &'static [&'static str] {
        match k {
            OptKind::Expiry | OptKind::BatchName => &[],
            OptKind::Access => &["Anyone with the link", "TVFS users only"],
            OptKind::Location => &["Remove", "Keep"],
            OptKind::Names => &["Keep", "Anonymize"],
            OptKind::File(i) => self.file_choices(i).unwrap_or(&[]),
        }
    }

    pub fn index(&self, k: OptKind) -> usize {
        match k {
            OptKind::Expiry => self.expiry,
            OptKind::BatchName => 0,
            OptKind::Access => usize::from(self.users_only),
            OptKind::Location => usize::from(self.keep_location),
            OptKind::Names => usize::from(self.anonymize),
            OptKind::File(i) => self.files.get(i).map_or(0, |f| {
                if is_audio(f) {
                    usize::from(f.voice_note)
                } else {
                    match f.ai {
                        None => 0,
                        Some(tvfs_core::upload::AiLevel::Partly) => 1,
                        Some(tvfs_core::upload::AiLevel::Fully) => 2,
                    }
                }
            }),
        }
    }

    pub fn set_index(&mut self, k: OptKind, v: usize) {
        match k {
            OptKind::Expiry => self.expiry = v.min(expiry::LABELS.len() - 1),
            OptKind::Access => self.users_only = v == 1,
            OptKind::BatchName => {}
            OptKind::Location => self.keep_location = v == 1,
            OptKind::Names => self.anonymize = v == 1,
            OptKind::File(i) => {
                if let Some(f) = self.files.get_mut(i) {
                    if is_audio(f) {
                        f.voice_note = v == 1;
                    } else {
                        f.ai = tvfs_core::upload::AiLevel::from_index(v as i32);
                    }
                }
            }
        }
    }

    /// The batch name row has the focus: letters go into the name.
    pub fn naming(&self) -> bool {
        self.kinds().get(self.row) == Some(&OptKind::BatchName)
    }

    fn type_name(&mut self, s: &str) {
        let room = tvfs_core::upload::BATCH_NAME_MAX.saturating_sub(self.name.chars().count());
        self.name.extend(s.chars().take(room));
    }

    /// Left / Right step through the choices of the row.
    fn step(&mut self, row: usize, right: bool) {
        if let Some(k) = self.kinds().get(row).copied() {
            let n = if k == OptKind::Expiry { expiry::LABELS.len() } else { self.choices(k).len() };
            let i = self.index(k);
            self.set_index(k, if right { (i + 1).min(n.saturating_sub(1)) } else { i.saturating_sub(1) });
        }
    }

    /// Space / a click on the row's label: the next choice, round.
    fn toggle_row(&mut self, row: usize) {
        if let Some(k) = self.kinds().get(row).copied().filter(|k| *k != OptKind::Expiry) {
            let n = self.choices(k).len().max(1);
            self.set_index(k, (self.index(k) + 1) % n);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptKind {
    File(usize),
    Expiry,
    Access,
    BatchName,
    Location,
    Names,
}

pub struct UploadState {
    pub run: Arc<Run>,
    pub control: Control,
    pub confirm_cancel: bool,
}

#[derive(Default)]
pub struct ResultState {
    pub fin: Finished,
    pub elapsed: f64,
    pub cursor: usize,
    pub copied: Option<usize>,
    /// The default link is still being computed by the server and gets copied when it arrives.
    pub copy_when_styled: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ResultRow {
    #[allow(dead_code)]
    pub file: Option<usize>,
    pub label: &'static str,
    pub url: String,
    pub default: bool,
    pub header: Option<String>,
}

#[derive(Default)]
pub struct RecentState {
    pub entries: Vec<SyncEntry>,
    pub cursor: usize,
    pub scroll: usize,
    pub loading: bool,
    pub error: Option<String>,
    /// Waiting for y / n: (file id, name) of the upload asked about.
    pub pending_delete: Option<(String, String)>,
}

/// One character of marquee scrolling per step.
pub const MARQUEE_STEP_MS: u64 = 160;

pub struct App {
    /// Set while drawing when a text did not fit and scrolls (marquee); the loop then ticks to move it.
    pub marquee_active: bool,
    /// When the marquee texts started moving (they wait a moment, then scroll).
    pub marquee_start: Instant,
    pub theme: Theme,
    pub truecolor: bool,
    pub cfg: Config,
    pub cli: CliSettings,
    pub client: Client,
    pub rt: tokio::runtime::Handle,
    pub tx: std::sync::mpsc::Sender<Msg>,
    pub screen: Screen,
    pub user: Option<String>,
    pub status: StatusInfo,
    pub toast: Option<(String, Instant, bool)>,
    pub hits: Vec<(Rect, Hit)>,
    pub quit: bool,
    pub dirty: bool,
    pub frame: u64,
    pub login: LoginState,
    pub menu: usize,
    pub picker: Picker,
    pub opts: Options,
    pub up: Option<UploadState>,
    pub result: ResultState,
    pub recent: RecentState,
    pub settings_row: usize,
    /// `--theme` for this run only; the remembered theme stays in `cli`.
    pub theme_override: Option<ThemeMode>,
    /// The "‹ Back" row of this screen has the cursor.
    pub back_focus: Option<Screen>,
    /// A system file dialog is open.
    pub dialog_open: bool,
    pub dl: super::dl::DlState,
    /// `downloader --out <folder>`: where the downloader saves (default: the Downloads folder).
    pub dl_default_dir: Option<PathBuf>,
    /// The file browser is choosing a folder for this; the upload browser waits in `saved_picker`.
    pub folder_for: Option<FolderFor>,
    pub saved_picker: Option<Picker>,
    /// "A new version was released" (shown in the header and on the menu).
    pub update_notice: Option<tvfs_core::update::LatestNotice>,
    pub next_status: Option<Instant>,
    /// Files given on the command line, opened once the user is logged in.
    pending_paths: Vec<PathBuf>,
    clipboard: Option<super::desktop::Clipboard>,
}

fn home_dir() -> PathBuf {
    directories::BaseDirs::new().map(|d| d.home_dir().to_owned()).unwrap_or_else(|| PathBuf::from("."))
}

impl App {
    pub fn new(rt: tokio::runtime::Handle, tx: std::sync::mpsc::Sender<Msg>, theme_override: Option<ThemeMode>) -> Self {
        let cfg = Config::load();
        let cli = CliSettings::load();
        let truecolor = super::theme::detect_truecolor();
        let theme = Theme::new(theme_override.unwrap_or(cli.theme).is_light(&cfg), truecolor);
        let (client, user) = match client_with_saved_session() {
            Ok(Some((c, u))) => (c, Some(u)),
            _ => (Client::new().expect("http client"), None),
        };
        // a phone starts in its shared storage, not in Termux's private home
        let start_dir = cli.last_dir.as_deref().map(PathBuf::from).filter(|p| p.is_dir()).or_else(crate::places::phone_storage).unwrap_or_else(home_dir);
        let expiry_idx = expiry::index(cli.expiry_min.unwrap_or(tvfs_core::DEFAULT_EXPIRATION_MIN));
        let mut app = Self {
            marquee_active: false,
            marquee_start: Instant::now(),
            theme,
            truecolor,
            opts: Options { expiry: expiry_idx, anonymize: false, users_only: cfg.tvfs_users_only, keep_location: false, name: String::new(), row: 0, files: Vec::new(), from: Screen::Picker },
            cfg,
            cli,
            client,
            rt,
            tx,
            screen: if user.is_some() { Screen::Menu } else { Screen::Login },
            user,
            status: StatusInfo::default(),
            toast: None,
            hits: Vec::new(),
            quit: false,
            dirty: true,
            frame: 0,
            login: LoginState::default(),
            menu: 0,
            picker: Picker::open(&start_dir),
            up: None,
            result: ResultState::default(),
            recent: RecentState::default(),
            settings_row: 0,
            theme_override,
            back_focus: None,
            dialog_open: false,
            dl: Default::default(),
            dl_default_dir: None,
            folder_for: None,
            saved_picker: None,
            update_notice: None,
            next_status: None,
            pending_paths: Vec::new(),
            clipboard: None,
        };
        if app.user.is_some() {
            app.refresh_status();
        }
        if crate::updates::enabled() {
            let tx = app.tx.clone();
            app.rt.spawn(async move {
                if let Some(n) = crate::updates::latest(false).await.filter(|n| n.is_newer_than(env!("CARGO_PKG_VERSION"))) {
                    let _ = tx.send(Msg::Update(n));
                }
            });
        }
        app
    }

    /// Open the upload options for files given on the command line (after the login when there is none yet).
    pub fn open_paths(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        if self.user.is_none() {
            self.pending_paths = paths;
            return;
        }
        for p in paths {
            self.picker.selected.insert(std::path::absolute(&p).unwrap_or(p));
        }
        self.start_options();
        if self.screen != Screen::Options {
            self.picker.selected.clear();
        }
        self.dirty = true;
    }

    // ── timing ────────────────────────────────────────────────────────────

    /// How long the loop may sleep; `None` = until something happens. At rest it only looks at the date once a minute, so
    /// the Christmas theme also starts on time before the login (no redraw).
    pub fn next_tick(&self) -> Option<Duration> {
        let mut d: Option<Duration> = None;
        let mut want = |x: Duration| d = Some(d.map_or(x, |o| o.min(x)));
        want(Duration::from_secs(60));
        if self.screen == Screen::Uploading || self.login.busy || self.recent.loading {
            want(Duration::from_millis(100));
        }
        if self.screen == Screen::Download && matches!(self.dl.phase, super::dl::DlPhase::Running | super::dl::DlPhase::Resolving) {
            want(Duration::from_millis(150));
        }
        if self.marquee_active {
            want(Duration::from_millis(MARQUEE_STEP_MS));
        }
        if self.theme.christmas {
            want(Duration::from_millis(220));
        }
        if let Some((_, at, _)) = &self.toast {
            want((*at + Duration::from_secs(3)).saturating_duration_since(Instant::now()).max(Duration::from_millis(20)));
        }
        if let Some(at) = self.next_status {
            want(at.saturating_duration_since(Instant::now()).max(Duration::from_millis(20)));
        }
        d
    }

    pub fn on_tick(&mut self) {
        self.frame += 1;
        let xmas = super::theme::is_christmas();
        if xmas != self.theme.christmas {
            self.theme = Theme::with_christmas(self.theme.light, self.truecolor, xmas);
            self.dirty = true;
        }
        if self.theme.christmas {
            self.dirty = true;
        }
        if self.screen == Screen::Download {
            self.dl_tick();
            if self.dl.phase == super::dl::DlPhase::Resolving {
                self.dirty = true;
            }
        }
        if self.screen == Screen::Uploading || self.login.busy || self.recent.loading || self.marquee_active {
            self.dirty = true;
        }
        if self.toast.as_ref().is_some_and(|(_, at, _)| at.elapsed() >= Duration::from_secs(3)) {
            self.toast = None;
            self.dirty = true;
        }
        if self.next_status.is_some_and(|at| Instant::now() >= at) {
            self.refresh_status();
        }
    }

    pub fn toast(&mut self, text: impl Into<String>, bad: bool) {
        self.toast = Some((text.into(), Instant::now(), bad));
        self.dirty = true;
    }

    fn refresh_status(&mut self) {
        self.next_status = Some(Instant::now() + Duration::from_secs(30));
        let (client, tx) = (self.client.clone(), self.tx.clone());
        self.rt.spawn(async move {
            let t0 = Instant::now();
            let r = client.status().await.map(|s| (t0.elapsed().as_millis() as u32, s)).map_err(|e| if e.is_auth() { "auth".to_owned() } else { e.to_string() });
            let _ = tx.send(Msg::Status(r));
        });
    }

    pub fn prefs(&self) -> Prefs {
        Prefs::from_config(&self.cfg)
    }

    // ── messages ──────────────────────────────────────────────────────────

    pub fn update(&mut self, msg: Msg) {
        match msg {
            Msg::Key(k) => self.on_key(k),
            Msg::Mouse(m) => self.on_mouse(m),
            Msg::Paste(s) => self.on_paste(&s),
            Msg::Resize => self.dirty = true,
            Msg::LoggedIn(r) => {
                self.login.busy = false;
                match r {
                    Ok(user) => {
                        self.user = Some(user);
                        self.login = LoginState::default();
                        self.screen = Screen::Menu;
                        self.refresh_status();
                        let pending = std::mem::take(&mut self.pending_paths);
                        self.open_paths(pending);
                    }
                    Err(e) => self.login.error = Some(e),
                }
                self.dirty = true;
            }
            Msg::Update(n) => {
                self.toast(format!("naTiVeFS-CLI {} was released: see the menu.", n.version), false);
                self.update_notice = Some(n);
            }
            Msg::Status(r) => {
                self.status.checked = true;
                match r {
                    Ok((ms, s)) => {
                        self.status.online = true;
                        self.status.latency_ms = Some(ms);
                        self.status.used = s.used_gb;
                        self.status.tier = s.tier;
                    }
                    Err(e) if e == "auth" => {
                        self.status.online = true;
                        self.sign_out_local("Your session expired. Please log in again.");
                    }
                    Err(_) => {
                        self.status.online = false;
                        self.status.latency_ms = None;
                    }
                }
                self.dirty = true;
            }
            Msg::Recent(r) => {
                self.recent.loading = false;
                match r {
                    Ok(v) => {
                        self.recent.entries = v;
                        self.recent.error = None;
                        self.recent.cursor = self.recent.cursor.min(self.recent.entries.len().saturating_sub(1));
                    }
                    Err(e) => self.recent.error = Some(e),
                }
                self.dirty = true;
            }
            Msg::Deleted(name, r) => {
                match r {
                    Ok(()) => {
                        self.toast(format!("Deleted {name}"), false);
                        self.load_recent();
                    }
                    Err(e) => self.toast(format!("Could not delete {name}: {e}"), true),
                }
                self.dirty = true;
            }
            Msg::Picked(paths) => {
                for p in paths {
                    self.picker.selected.insert(p);
                }
                self.dirty = true;
            }
            Msg::PickedDirect(paths) => {
                self.dialog_open = false;
                if self.screen == Screen::SystemPick {
                    self.picker.selected = paths.into_iter().collect();
                    self.start_options();
                    if self.screen == Screen::Options {
                        self.opts.from = Screen::SystemPick;
                    }
                }
                self.dirty = true;
            }
            Msg::PickCancelled => {
                self.dialog_open = false;
                self.dirty = true;
            }
            Msg::Finished(fin, elapsed) => self.on_finished(*fin, elapsed),
            Msg::Styled(id, link) => self.on_styled(&id, link),
            Msg::DlResolved(r) => self.dl_resolved(r),
        }
    }

    fn sign_out_local(&mut self, why: &str) {
        self.user = None;
        self.up = None;
        self.recent = RecentState::default();
        self.next_status = None;
        self.status = StatusInfo::default();
        self.client = Client::new().expect("http client");
        self.screen = Screen::Login;
        self.login = LoginState { error: (!why.is_empty()).then(|| why.to_owned()), ..Default::default() };
    }

    // ── keyboard ──────────────────────────────────────────────────────────

    fn on_paste(&mut self, s: &str) {
        let clean: String = s.chars().filter(|c| !c.is_control()).collect();
        match self.screen {
            Screen::Login if !self.login.busy => {
                if self.login.field == 0 { self.login.user.push_str(&clean) } else { self.login.pass.push_str(&clean) }
            }
            Screen::Picker => self.picker.filter.push_str(&clean),
            Screen::Download => self.dl_paste(&clean),
            Screen::Options if self.opts.naming() => self.opts.type_name(&clean),
            _ => {}
        }
        self.dirty = true;
    }

    pub fn on_key(&mut self, k: KeyEvent) {
        self.dirty = true;
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && k.code == KeyCode::Char('c') {
            if self.screen == Screen::Uploading {
                self.ask_cancel();
            } else if self.screen == Screen::Download {
                self.dl_ctrl_c();
            } else {
                self.quit = true;
            }
            return;
        }
        let before = self.screen;
        self.dispatch_key(k);
        if self.screen != before {
            // a new screen starts its scrolling notes from the beginning and never keeps the Back row focused
            self.marquee_start = Instant::now();
            self.back_focus = None;
        }
    }

    /// The "‹ Back" row: Up from the first item reaches it; Enter, Left, Backspace and Esc go back from there.
    fn back_row_key(&mut self, k: KeyEvent) -> bool {
        if !self.screen.has_back() || self.recent.pending_delete.is_some() {
            return false;
        }
        if self.back_focus == Some(self.screen) {
            match k.code {
                KeyCode::Enter | KeyCode::Left | KeyCode::Backspace | KeyCode::Esc => self.go_back(),
                KeyCode::Down | KeyCode::Tab => self.back_focus = None,
                _ => {}
            }
            return true;
        }
        if k.code == KeyCode::Up && self.at_top() {
            self.back_focus = Some(self.screen);
            return true;
        }
        false
    }

    fn at_top(&self) -> bool {
        match self.screen {
            Screen::Picker => self.picker.cursor == 0,
            Screen::Options => self.opts.row == 0,
            Screen::Result => self.result.cursor == 0,
            Screen::Recent => self.recent.cursor == 0,
            Screen::Settings => self.settings_row == 0,
            Screen::SystemPick => true,
            _ => false,
        }
    }

    /// One step back (what Esc does on the screen).
    pub fn go_back(&mut self) {
        self.back_focus = None;
        if self.screen == Screen::Picker && self.folder_for.is_some() {
            return self.finish_folder(None);
        }
        self.screen = match self.screen {
            Screen::Options => self.opts.from,
            Screen::Picker | Screen::Result | Screen::Recent | Screen::Settings | Screen::SystemPick => Screen::Menu,
            other => other,
        };
    }

    fn dispatch_key(&mut self, k: KeyEvent) {
        if self.back_row_key(k) {
            return;
        }
        match self.screen {
            Screen::Login => self.key_login(k),
            Screen::Menu => self.key_menu(k),
            Screen::Picker => self.key_picker(k),
            Screen::Options => self.key_options(k),
            Screen::Uploading => self.key_uploading(k),
            Screen::Result => self.key_result(k),
            Screen::Recent => self.key_recent(k),
            Screen::Settings => self.key_settings(k),
            Screen::SystemPick => self.key_system_pick(k),
            Screen::Download => self.key_download(k),
        }
    }

    fn key_login(&mut self, k: KeyEvent) {
        if self.login.busy {
            return;
        }
        // Ctrl+D: the downloader, which needs no login for public links
        if k.code == KeyCode::Char('d') && k.modifiers.contains(KeyModifiers::CONTROL) {
            self.open_downloader(None, false);
            return;
        }
        let l = &mut self.login;
        match k.code {
            KeyCode::Esc => self.quit = true,
            KeyCode::Tab | KeyCode::Down | KeyCode::Up | KeyCode::BackTab => l.field = 1 - l.field,
            KeyCode::Enter => {
                if l.field == 0 && !l.user.is_empty() {
                    l.field = 1;
                } else {
                    self.submit_login();
                }
            }
            KeyCode::Backspace => {
                if l.field == 0 { l.user.pop() } else { l.pass.pop() };
            }
            KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                if l.field == 0 { l.user.push(c) } else { l.pass.push(c) }
            }
            _ => {}
        }
    }

    fn submit_login(&mut self) {
        if self.login.user.trim().is_empty() || self.login.pass.is_empty() {
            self.login.error = Some("Enter your username and password.".into());
            return;
        }
        self.login.busy = true;
        self.login.error = None;
        let (client, tx) = (self.client.clone(), self.tx.clone());
        let (user, pass) = (self.login.user.trim().to_owned(), self.login.pass.clone());
        self.rt.spawn(async move {
            let r = async {
                client.login(&user, &pass, true).await.map_err(|e| e.to_string())?;
                let token = client.session_token().ok_or("The server did not start a session.")?;
                let s = session::StoredSession { username: user.clone(), token };
                tokio::task::spawn_blocking(move || session::save(&s)).await.map_err(|e| e.to_string())?.map_err(|e| format!("Logged in, but the login could not be saved: {e}"))?;
                Ok::<String, String>(user)
            }
            .await;
            let _ = tx.send(Msg::LoggedIn(r));
        });
    }

    fn key_menu(&mut self, k: KeyEvent) {
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => self.menu = (self.menu + MENU.len() - 1) % MENU.len(),
            KeyCode::Down | KeyCode::Char('j') => self.menu = (self.menu + 1) % MENU.len(),
            KeyCode::Enter | KeyCode::Right => self.menu_action(self.menu),
            KeyCode::Esc => self.quit = true,
            KeyCode::Char(c) => {
                if let Some(i) = MENU.iter().position(|(_, h)| *h == c.to_ascii_lowercase()) {
                    self.menu = i;
                    self.menu_action(i);
                }
            }
            _ => {}
        }
    }

    fn menu_action(&mut self, i: usize) {
        match i {
            0 => {
                if self.cli.picker == PickerMode::System && super::desktop::HAS_DIALOG {
                    self.screen = Screen::SystemPick;
                    self.open_dialog(false);
                } else {
                    self.picker.reload();
                    self.screen = Screen::Picker;
                }
            }
            1 => {
                self.screen = Screen::Recent;
                self.load_recent();
            }
            2 => self.open_downloader(None, false),
            3 => self.screen = Screen::Settings,
            4 => {
                // the saved login is shared with the naTiVeFS app, so this signs the app out too
                if let Err(e) = session::clear() {
                    self.toast(format!("Could not remove the saved login: {e}"), true);
                    return;
                }
                let client = self.client.clone();
                let _ = self.rt.block_on(async { tokio::time::timeout(Duration::from_secs(3), client.logout()).await });
                self.sign_out_local("Logged out (the login is shared, so naTiVeFS is signed out too).");
            }
            _ => self.quit = true,
        }
    }

    /// Open the file browser in folder mode, starting in `start`.
    pub fn choose_folder(&mut self, for_: FolderFor, start: PathBuf) {
        let start = std::path::absolute(&start).unwrap_or(start);
        let mut p = Picker { folder_mode: true, ..Default::default() };
        p.go(Some(start).filter(|d| d.is_dir()).or_else(|| Some(home_dir())));
        self.saved_picker = Some(std::mem::replace(&mut self.picker, p));
        self.folder_for = Some(for_);
        self.screen = Screen::Picker;
    }

    fn finish_folder(&mut self, chosen: Option<PathBuf>) {
        let Some(for_) = self.folder_for.take() else { return };
        if let Some(p) = self.saved_picker.take() {
            self.picker = p;
        }
        match for_ {
            FolderFor::Downloader => {
                if let Some(d) = chosen {
                    self.toast(format!("Downloads go to {}", d.display()), false);
                    self.dl.dir = d;
                }
                self.screen = Screen::Download;
            }
            FolderFor::Settings => {
                if let Some(d) = chosen {
                    self.cli.download_dir = Some(d.display().to_string());
                    self.cli.save();
                }
                self.screen = Screen::Settings;
            }
        }
    }

    fn key_folder_picker(&mut self, k: KeyEvent) {
        let p = &mut self.picker;
        match k.code {
            KeyCode::Esc if p.filter.is_empty() => self.finish_folder(None),
            KeyCode::Tab => {
                let d = p.dir.clone();
                self.finish_folder(d);
            }
            KeyCode::Enter if p.current().is_some_and(|e| e.kind == Kind::UseHere) => {
                let d = p.dir.clone();
                self.finish_folder(d);
            }
            KeyCode::Char(' ') if p.filter.is_empty() => {}
            KeyCode::Char('o') if k.modifiers.contains(KeyModifiers::CONTROL) => {}
            KeyCode::Char('a') | KeyCode::Char('d') if k.modifiers.contains(KeyModifiers::CONTROL) => {}
            KeyCode::Left | KeyCode::Backspace if !p.can_up() && p.filter.is_empty() => self.finish_folder(None),
            _ => {
                self.folder_for_passthrough(k);
            }
        }
    }

    fn folder_for_passthrough(&mut self, k: KeyEvent) {
        let f = self.folder_for;
        self.folder_for = None; // the shared handler below must not recurse
        self.key_picker(k);
        self.folder_for = f;
    }

    fn key_picker(&mut self, k: KeyEvent) {
        if self.folder_for.is_some() {
            return self.key_folder_picker(k);
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let p = &mut self.picker;
        match k.code {
            KeyCode::Esc => {
                if p.filter.is_empty() {
                    self.screen = Screen::Menu;
                } else {
                    p.filter.clear();
                    p.cursor = 0;
                }
            }
            KeyCode::Up => p.move_by(-1),
            KeyCode::Down => p.move_by(1),
            KeyCode::PageUp => p.move_by(-10),
            KeyCode::PageDown => p.move_by(10),
            KeyCode::Home => p.jump(false),
            KeyCode::End => p.jump(true),
            KeyCode::Left => {
                if p.can_up() { p.up() } else { self.go_back() }
            }
            KeyCode::Right => {
                if p.current().is_some_and(|e| matches!(e.kind, Kind::Dir | Kind::Drive)) {
                    p.activate();
                }
            }
            KeyCode::Enter => p.activate(),
            KeyCode::Backspace => {
                if p.filter.is_empty() && !p.can_up() { self.go_back() } else { p.backspace() }
            }
            KeyCode::Tab => self.start_options(),
            KeyCode::Char('a') if ctrl => p.select_all_files(),
            KeyCode::Char('d') if ctrl => p.selected.clear(),
            KeyCode::Char('h') if ctrl => {
                p.show_hidden = !p.show_hidden;
                p.reload();
            }
            KeyCode::Char('o') if ctrl => self.system_dialog(),
            KeyCode::Char(' ') if p.filter.is_empty() => p.toggle_current(true),
            KeyCode::Char(c) if !ctrl && !k.modifiers.contains(KeyModifiers::ALT) => p.type_char(c),
            _ => {}
        }
    }

    /// Open the system dialog for the Upload entry (files, or a folder); the answer arrives as a message.
    fn open_dialog(&mut self, folder: bool) {
        if self.dialog_open {
            self.toast("The dialog is already open (it may be behind this window).", false);
            return;
        }
        self.dialog_open = true;
        if cfg!(test) {
            return; // tests never open a real dialog
        }
        let tx = self.tx.clone();
        let dir = self.picker.dir.clone();
        std::thread::spawn(move || {
            let title = if folder { "Choose a folder to upload" } else { "Choose files to upload" };
            let picked = super::desktop::pick(title, dir, folder);
            let _ = tx.send(match picked {
                Some(p) if !p.is_empty() => Msg::PickedDirect(p),
                _ => Msg::PickCancelled,
            });
        });
        self.toast("System file dialog opened (it may be behind this window).", false);
    }

    fn key_system_pick(&mut self, k: KeyEvent) {
        match k.code {
            KeyCode::Esc | KeyCode::Left | KeyCode::Backspace => self.go_back(),
            KeyCode::Enter | KeyCode::Char('o') | KeyCode::Char('O') => self.open_dialog(false),
            KeyCode::Char('f') | KeyCode::Char('F') => self.open_dialog(true),
            KeyCode::Char('t') | KeyCode::Char('T') => {
                self.picker.reload();
                self.screen = Screen::Picker;
            }
            _ => {}
        }
    }

    fn system_dialog(&mut self) {
        let tx = self.tx.clone();
        let dir = self.picker.dir.clone();
        std::thread::spawn(move || {
            if let Some(files) = super::desktop::pick("Choose files to upload", dir, false) {
                let _ = tx.send(Msg::Picked(files));
            }
        });
        self.toast("System file dialog opened (it may be behind this window).", false);
    }

    fn start_options(&mut self) {
        if self.picker.selected.is_empty() {
            if let Some(e) = self.picker.current().cloned() {
                if e.kind == Kind::File {
                    self.picker.selected.insert(e.path);
                }
            }
        }
        if self.picker.selected.is_empty() {
            self.toast("Select at least one file first (Space or Enter).", true);
            return;
        }
        let paths: Vec<PathBuf> = self.picker.selected.iter().cloned().collect();
        let (files, problems) = collect_files(&paths);
        if let Some(p) = problems.first() {
            self.toast(p.clone(), true);
            if files.is_empty() {
                return;
            }
        }
        if files.is_empty() {
            self.toast("Nothing uploadable in this selection.", true);
            return;
        }
        if let Some(d) = &self.picker.dir {
            self.cli.last_dir = Some(d.display().to_string());
        }
        self.opts.files = files;
        self.opts.row = self.opts.expiry_row();
        self.opts.keep_location = false;
        self.opts.name.clear();
        self.opts.from = Screen::Picker;
        self.opts.users_only = self.cfg.tvfs_users_only;
        self.screen = Screen::Options;
    }

    fn key_options(&mut self, k: KeyEvent) {
        let o = &mut self.opts;
        match k.code {
            KeyCode::Backspace if o.naming() && !o.name.is_empty() => {
                o.name.pop();
            }
            KeyCode::Char(c) if o.naming() && !k.modifiers.contains(KeyModifiers::CONTROL) => o.type_name(c.encode_utf8(&mut [0; 4])),
            KeyCode::Esc | KeyCode::Backspace => self.go_back(),
            KeyCode::Up => o.row = o.row.saturating_sub(1),
            KeyCode::Down | KeyCode::Tab => o.row = (o.row + 1).min(o.rows() - 1),
            // Left / Right step through the choices like the web's switches, Space goes round
            KeyCode::Left | KeyCode::Right => {
                let row = o.row;
                o.step(row, k.code == KeyCode::Right);
            }
            KeyCode::Char(' ') => {
                let row = o.row;
                o.toggle_row(row);
            }
            KeyCode::Enter => self.start_upload(),
            _ => {}
        }
    }

    fn start_upload(&mut self) {
        if self.opts.users_only && self.opts.files.len() > PROTECTED_MAX_FILES {
            self.toast(protected_limit_message(self.opts.files.len()), true);
            return;
        }
        let mut files = std::mem::take(&mut self.opts.files);
        if files.is_empty() {
            return;
        }
        for f in &mut files {
            f.set_anonymized(self.opts.anonymize);
            // voice notes are public uploads only (a Users Only share has no voice note page)
            f.voice_note = f.voice_note && !self.opts.users_only && is_audio(f);
            if !is_text(f) {
                f.ai = None;
            }
        }
        let minutes = tvfs_core::EXPIRATION_OPTIONS_MIN[self.opts.expiry];
        self.cli.expiry_min = Some(minutes);
        self.cli.save();
        let names: Vec<(String, u64)> = files.iter().map(|f| (f.upload_name(), f.size)).collect();
        let control = Control::default();
        let run = Run::new(names.clone(), control.clone());
        let req = UploadRequest {
            files,
            expiration_minutes: minutes,
            remove_timestamp: self.status.tier == 2,
            chunking: chunk_mode(&self.cfg),
            protected: self.opts.users_only,
            keep_location: self.opts.keep_location,
            batch_name: self.opts.name.clone(),
        };
        let uploader = new_uploader(&self.client);
        let (tx, run2) = (self.tx.clone(), run.clone());
        self.rt.spawn(async move {
            let t0 = Instant::now();
            let report = uploader.run(req, run2, Arc::new(|_| {})).await;
            let _ = tx.send(Msg::Finished(Box::new(Finished::from_report(report, &names)), t0.elapsed().as_secs_f64()));
        });
        self.up = Some(UploadState { run, control, confirm_cancel: false });
        self.screen = Screen::Uploading;
    }

    fn ask_cancel(&mut self) {
        if let Some(u) = &mut self.up {
            if u.confirm_cancel {
                u.control.cancel();
                self.toast("Cancelling...", false);
            } else {
                u.confirm_cancel = true;
            }
        }
    }

    fn key_uploading(&mut self, k: KeyEvent) {
        let Some(u) = &mut self.up else { return };
        match k.code {
            KeyCode::Char('p') | KeyCode::Char(' ') => u.control.set_paused(!u.control.is_paused()),
            KeyCode::Char('c') | KeyCode::Esc => {
                if u.confirm_cancel && k.code == KeyCode::Esc {
                    u.confirm_cancel = false;
                } else {
                    self.ask_cancel();
                }
            }
            KeyCode::Char('y') if u.confirm_cancel => self.ask_cancel(),
            KeyCode::Char('n') => u.confirm_cancel = false,
            _ => {}
        }
    }

    fn on_finished(&mut self, fin: Finished, elapsed: f64) {
        self.up = None;
        self.picker.selected.clear();
        self.result = ResultState { fin, elapsed, ..Default::default() };
        self.screen = Screen::Result;
        self.dirty = true;
        // wait for styled links the server is still computing
        let prefs = self.prefs();
        let mut waits = None;
        for f in &self.result.fin.files {
            if let Ok(r) = &f.result {
                if r.waits_for_styled() {
                    let (client, tx, id) = (self.client.clone(), self.tx.clone(), r.file_id.clone());
                    if links::default_waits_for_styled(r, prefs) && self.result.fin.files.len() == 1 {
                        waits = Some(id.clone());
                    }
                    self.rt.spawn(async move {
                        let l = links::poll_styled(&client, &id).await;
                        let _ = tx.send(Msg::Styled(id, l));
                    });
                }
            }
        }
        if waits.is_some() {
            self.result.copy_when_styled = waits;
            return;
        }
        self.auto_copy();
    }

    fn on_styled(&mut self, id: &str, status: Option<tvfs_core::models::StyledLinkStatus>) {
        let mut idx = None;
        for (i, f) in self.result.fin.files.iter_mut().enumerate() {
            if let Ok(r) = &mut f.result {
                if r.file_id == id {
                    r.styled_link_pending = false;
                    if let Some(st) = status.clone() {
                        links::apply_styled(r, st);
                    }
                    idx = Some(i);
                }
            }
        }
        if idx.is_some() && self.result.copy_when_styled.as_deref() == Some(id) {
            self.result.copy_when_styled = None;
            self.auto_copy();
        }
        self.dirty = true;
    }

    /// The links of the result screen, flattened. In a batch the batch page is the default (what the app copies).
    pub fn result_rows(&self) -> Vec<ResultRow> {
        let prefs = self.prefs();
        let fin = &self.result.fin;
        let mut rows = Vec::new();
        let batch = fin.batch_link.is_some();
        if let Some(l) = &fin.batch_link {
            let styled_default = prefs.auto == AutoCopy::Styled && fin.batch_styled.is_some();
            rows.push(ResultRow { file: None, label: "Batch page", url: l.clone(), default: prefs.auto != AutoCopy::Off && !styled_default, header: Some(format!("All {} files", fin.files.len())) });
            if let Some(s) = &fin.batch_styled {
                rows.push(ResultRow { file: None, label: "Batch page (styled)", url: s.clone(), default: styled_default, header: None });
            }
        }
        if let Some(s) = &fin.share_link {
            let main = fin.share_main(prefs).unwrap_or(s);
            let plain = prefs.auto == AutoCopy::Normal;
            rows.push(ResultRow { file: None, label: "Share link (TVFS users only)", url: s.clone(), default: plain && main == s, header: Some("TVFS Users Only share".into()) });
            if main != s {
                rows.push(ResultRow { file: None, label: "Reader / player page", url: main.to_owned(), default: plain, header: None });
            }
            rows.push(ResultRow { file: None, label: "Share link (styled)", url: tvfs_core::models::users_only_styled_link(main), default: prefs.auto == AutoCopy::Styled, header: None });
        }
        for (i, f) in fin.files.iter().enumerate() {
            match &f.result {
                Ok(r) if fin.share_link.is_none() => {
                    let items = links::collect(r, prefs);
                    for (n, l) in items.into_iter().enumerate() {
                        let header = (n == 0).then(|| format!("{}  ({})", f.name, tvfs_core::fmt::fmt_bytes(r.size)));
                        rows.push(ResultRow { file: Some(i), label: l.label, url: l.url, default: l.default && !batch, header });
                    }
                }
                Ok(_) => {}
                Err(e) => rows.push(ResultRow { file: Some(i), label: "FAILED", url: e.clone(), default: false, header: Some(f.name.clone()) }),
            }
        }
        rows
    }

    fn auto_copy(&mut self) {
        let rows = self.result_rows();
        if let Some(i) = rows.iter().position(|r| r.default && r.label != "FAILED") {
            self.result.cursor = i;
            if self.copy_text(&rows[i].url) {
                self.result.copied = Some(i);
                self.toast("Default link copied to the clipboard", false);
            }
        }
    }

    pub fn copy_text(&mut self, text: &str) -> bool {
        if self.clipboard.is_none() {
            self.clipboard = super::desktop::Clipboard::open();
        }
        match self.clipboard.as_mut().map(|c| c.set(text)) {
            Some(true) => true,
            _ => {
                self.toast("Clipboard is not available here.", true);
                false
            }
        }
    }

    fn key_result(&mut self, k: KeyEvent) {
        let n = self.result_rows().len();
        let r = &mut self.result;
        match k.code {
            KeyCode::Up | KeyCode::Char('k') => r.cursor = r.cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => r.cursor = (r.cursor + 1).min(n.saturating_sub(1)),
            KeyCode::Enter | KeyCode::Char('c') => self.copy_result_row(),
            KeyCode::Char('o') => {
                if let Some(row) = self.result_rows().get(self.result.cursor).filter(|r| r.url.starts_with("http")) {
                    self.open(&row.url.clone());
                }
            }
            KeyCode::Char('n') => {
                self.picker.reload();
                self.screen = Screen::Picker;
            }
            KeyCode::Esc | KeyCode::Char('m') | KeyCode::Left | KeyCode::Backspace => self.screen = Screen::Menu,
            KeyCode::Char('q') => self.quit = true,
            _ => {}
        }
    }

    fn copy_result_row(&mut self) {
        let rows = self.result_rows();
        let i = self.result.cursor;
        if let Some(row) = rows.get(i).filter(|r| r.label != "FAILED") {
            if self.copy_text(&row.url) {
                self.result.copied = Some(i);
                self.toast("Copied", false);
            }
        }
    }

    pub fn open(&mut self, url: &str) {
        // only web links: a value from the server must never reach the system's protocol handlers
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            self.toast("Only http(s) links can be opened.", true);
            return;
        }
        let ok = self.cfg.open_in_browser(url).is_ok() || open_default(url);
        if !ok {
            self.toast("Could not open a browser.", true);
        }
    }

    fn load_recent(&mut self) {
        self.recent.loading = true;
        let (client, tx) = (self.client.clone(), self.tx.clone());
        self.rt.spawn(async move {
            let r = client.sync(None).await.map(|resp| {
                let mut rf = RecentFiles::default();
                rf.apply(resp);
                rf.files
            });
            let _ = tx.send(Msg::Recent(r.map_err(|e| e.to_string())));
        });
    }

    fn delete_upload(&mut self, id: String, name: String) {
        let (client, tx) = (self.client.clone(), self.tx.clone());
        self.rt.spawn(async move {
            let r = client.delete_file(&id).await.map_err(|e| e.to_string());
            let _ = tx.send(Msg::Deleted(name, r));
        });
    }

    fn key_recent(&mut self, k: KeyEvent) {
        // a pending "Delete <name>? y/n" takes every key until answered
        if let Some((id, name)) = self.recent.pending_delete.take() {
            if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                self.delete_upload(id, name);
            }
            return;
        }
        let n = self.recent.entries.len();
        let c = &mut self.recent.cursor;
        match k.code {
            KeyCode::Esc | KeyCode::Char('m') | KeyCode::Left | KeyCode::Backspace => self.screen = Screen::Menu,
            KeyCode::Up | KeyCode::Char('k') => *c = c.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => *c = (*c + 1).min(n.saturating_sub(1)),
            KeyCode::PageUp => *c = c.saturating_sub(10),
            KeyCode::PageDown => *c = (*c + 10).min(n.saturating_sub(1)),
            KeyCode::Home => *c = 0,
            KeyCode::End => *c = n.saturating_sub(1),
            KeyCode::Char('r') => self.load_recent(),
            KeyCode::Char('d') | KeyCode::Delete => {
                if let Some(e) = self.recent.entries.get(self.recent.cursor) {
                    self.recent.pending_delete = Some((e.id.clone(), e.name.clone()));
                }
            }
            KeyCode::Enter | KeyCode::Char('c') | KeyCode::Char('l') | KeyCode::Char('s') => {
                let Some(e) = self.recent.entries.get(self.recent.cursor).cloned() else { return };
                let styled = match k.code {
                    KeyCode::Char('s') => true,
                    KeyCode::Char('l') => false,
                    _ => self.cfg.auto_copy == AutoCopy::Styled,
                };
                let text = if styled { format!("[{}]({})", e.name, e.link) } else { e.link.clone() };
                if self.copy_text(&text) {
                    self.toast(if styled { "Styled link copied" } else { "Link copied" }, false);
                }
            }
            KeyCode::Char('o') => {
                if let Some(e) = self.recent.entries.get(self.recent.cursor).cloned() {
                    self.open(&e.link);
                }
            }
            _ => {}
        }
    }

    fn key_settings(&mut self, k: KeyEvent) {
        match k.code {
            KeyCode::Esc | KeyCode::Char('m') | KeyCode::Backspace => self.screen = Screen::Menu,
            KeyCode::Up | KeyCode::Char('k') => self.settings_row = self.settings_row.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.settings_row = (self.settings_row + 1).min(SETTINGS_ROWS - 1),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char(' ') => self.change_setting(true),
            KeyCode::Left => self.change_setting(false),
            _ => {}
        }
    }

    fn change_setting(&mut self, forward: bool) {
        // the shared options are re-read from disk so a change made by the app meanwhile is not overwritten
        let mut shared = Config::load();
        match self.settings_row {
            0 => {
                // changing the theme here replaces a one-off --theme
                self.cli.theme = self.theme_override.take().unwrap_or(self.cli.theme).next();
                self.cli.save();
                self.theme = Theme::new(self.cli.theme.is_light(&shared), self.truecolor);
                return;
            }
            1 => {
                self.cli.picker = self.cli.picker.toggled();
                self.cli.save();
                return;
            }
            2 => {
                let all = [AutoCopy::Off, AutoCopy::Normal, AutoCopy::Styled];
                let i = all.iter().position(|a| *a == shared.auto_copy).unwrap_or(2);
                shared.auto_copy = all[if forward { (i + 1) % 3 } else { (i + 2) % 3 }];
            }
            3 => shared.auto_copy_prefer_tool = !shared.auto_copy_prefer_tool,
            4 => shared.auto_copy_image_styled = !shared.auto_copy_image_styled,
            5 => shared.tvfs_users_only = !shared.tvfs_users_only,
            7 => {
                self.cli.no_update_notice = !self.cli.no_update_notice;
                self.cli.save();
                if self.cli.no_update_notice {
                    self.update_notice = None;
                }
                return;
            }
            _ => {
                if forward {
                    let start = crate::download::default_dir();
                    self.choose_folder(FolderFor::Settings, start);
                } else {
                    // ← goes back to the automatic folder
                    self.cli.download_dir = None;
                    self.cli.save();
                }
                return;
            }
        }
        if let Err(e) = shared.save() {
            self.toast(format!("Could not save: {e}"), true);
        }
        self.cfg = shared;
    }

    // ── mouse ─────────────────────────────────────────────────────────────

    fn on_mouse(&mut self, m: MouseEvent) {
        match m.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let d: isize = if m.kind == MouseEventKind::ScrollUp { -3 } else { 3 };
                match self.screen {
                    Screen::Picker => self.picker.move_by(d),
                    Screen::Recent => {
                        let n = self.recent.entries.len().saturating_sub(1) as isize;
                        self.recent.cursor = (self.recent.cursor as isize + d).clamp(0, n) as usize;
                    }
                    Screen::Result => {
                        let n = self.result_rows().len().saturating_sub(1) as isize;
                        self.result.cursor = (self.result.cursor as isize + d).clamp(0, n) as usize;
                    }
                    _ => return,
                }
                self.dirty = true;
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let hit = self.hits.iter().rev().find(|(r, _)| m.column >= r.x && m.column < r.x + r.width && m.row >= r.y && m.row < r.y + r.height).map(|(_, h)| *h);
                if let Some(h) = hit {
                    self.click(h);
                    self.dirty = true;
                }
            }
            _ => {}
        }
    }

    fn click(&mut self, h: Hit) {
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        match h {
            Hit::Back => self.go_back(),
            Hit::Menu(i) => {
                self.menu = i;
                self.menu_action(i);
            }
            Hit::PickerRow(i) => {
                let again = self.picker.cursor == i;
                self.picker.cursor = i;
                if again {
                    self.picker.activate();
                }
            }
            Hit::Recent(i) => self.recent.cursor = i,
            Hit::ResultRow(i) => {
                let again = self.result.cursor == i;
                self.result.cursor = i;
                if again {
                    self.key_result(enter);
                }
            }
            Hit::Setting(i) => {
                let again = self.settings_row == i;
                self.settings_row = i;
                if again {
                    self.change_setting(true);
                }
            }
            Hit::Expiry(i) => {
                self.opts.expiry = i;
                self.opts.row = self.opts.expiry_row();
            }
            Hit::OptRow(i) => {
                self.opts.row = i;
                self.opts.toggle_row(i);
            }
            Hit::OptSet(i, v) => {
                self.opts.row = i;
                if let Some(k) = self.opts.kinds().get(i).copied() {
                    self.opts.set_index(k, v);
                }
            }
            Hit::DlRow(i) => self.dl_click_row(i),
        }
    }
}

/// Open a local folder in the system's file manager (the downloader's own output folder, never a server value).
pub fn open_folder(dir: &std::path::Path) -> bool {
    use std::process::Command;
    let r = if cfg!(windows) {
        Command::new("explorer").arg(dir).spawn()
    } else if cfg!(target_os = "macos") {
        Command::new("open").arg(dir).spawn()
    } else {
        Command::new("xdg-open").arg(dir).spawn()
    };
    r.is_ok()
}

/// Open a link with the system's default handler (used when no browser is configured).
fn open_default(url: &str) -> bool {
    use std::process::Command;
    let r = if cfg!(windows) {
        Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn()
    } else if cfg!(target_os = "macos") {
        Command::new("open").arg(url).spawn()
    } else {
        Command::new("xdg-open").arg(url).spawn()
    };
    r.is_ok()
}
