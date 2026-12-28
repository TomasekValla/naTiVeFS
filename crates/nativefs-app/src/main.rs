#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

mod bg;
mod cover;
mod servers_ui;
mod arrange_ui;
mod camera_ui;
mod cards;
mod capture;
mod audio_controls;
mod audio_eq;
mod audio_rack;
mod audio_ui;
mod autostart;
mod check_ui;
mod christmas;
mod debug;
mod desktop_entry;
mod expiry_ui;
mod notify;
mod settings_sync;
mod files_ui;
mod image_ui;
mod layout;
mod open;
#[cfg(target_os = "macos")]
mod macos_reopen;
#[cfg(windows)]
mod reg;
mod router;
mod shellmenu;
mod player;
mod prefs;
mod reader_ui;
mod thumbs;
mod tray;
mod media_keys;
mod math;
mod mermaid;
mod modal_loop;
mod updater;
mod upload_ui;
mod voice;
mod voice_player;
mod windows;

mod about {
    include!(concat!(env!("OUT_DIR"), "/about.rs"));
}

slint::include_modules!();

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nativefs_ipc::Message;
use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel, Weak};
use tokio::sync::{Notify, Semaphore};
use tvfs_core::config::{Config, Motion, UpdateChannel};
use serde::{Deserialize, Serialize};
use tvfs_core::fmt::{fmt_bytes, fmt_countdown, truncate_filename};
use tvfs_core::link::parse_open_request;
use tvfs_core::models::{FileStats, GlobalStats, PendingUpload, RecentFiles, SyncEntry, UploadCompleteResponse};
use tvfs_core::upload::{HistoryStore, ResumeStore, Run, Uploader};
use tvfs_core::session::{self, StoredSession};
use tvfs_core::update::{self, CheckOutcome};
use tvfs_core::{Client, Error};

/// Status poll interval while the window is visible (hidden: no polling at all).
const POLL: Duration = Duration::from_secs(10);
/// Logical px scrolled per mouse-wheel notch (what browsers use).
const WHEEL_STEP: f32 = 100.0;
/// Images without a server thumbnail are previewed from the file itself up to this size.
const IMAGE_PREVIEW_MAX: u64 = 16 * 1024 * 1024;
const THUMB_MAX_BYTES: u64 = 4 * 1024 * 1024;
/// Logical size of the thumbnail box in a recent row.
const THUMB_BOX: f32 = 42.0;

enum Thumb {
    Loading,
    Ready(SharedPixelBuffer<Rgba8Pixel>),
    Failed(Instant),
}

struct Shared {
    client: Client,
    rt: tokio::runtime::Handle,
    recent: Mutex<RecentFiles>,
    config: Mutex<Config>,
    /// Window shown and not minimized / fully covered.
    window_visible: AtomicBool,
    /// The main window is open (shown, possibly minimized); false after it was closed.
    main_shown: AtomicBool,
    logged_in: AtomicBool,
    tray_ok: AtomicBool,
    /// Wakes the status poller (window shown, focused, login).
    wake: Notify,
    /// Thumbnails by URL (server thumbnail or image link).
    thumbs: Mutex<HashMap<String, Thumb>>,
    thumb_px: AtomicU32,
    fetch_limit: Semaphore,
    uploader: Uploader,
    /// Account tier from `/api/status` (tier 2 and up get links without a timestamp).
    tier: AtomicU8,
    /// When the upload rules (`/api/config`) were last fetched, and for which tier.
    config_at: Mutex<Option<(Instant, u8)>>,
    /// The upload rules of this login (Keep max needs them off the UI thread).
    upload_cfg: Mutex<Option<tvfs_core::limits::UploadConfig>>,
    /// Opens / plays of own files and the TVFS totals (`/api/stats`, accounts only), and when they were fetched.
    file_stats: Mutex<HashMap<String, FileStats>>,
    global_stats: Mutex<Option<GlobalStats>>,
    stats_at: Mutex<Option<Instant>>,
    /// Settings sync: the server's copy was taken over after this login; the last copy sent / known from the server.
    sync_pulled: AtomicBool,
    sync_pushed: Mutex<Option<String>>,
    sync_server: Mutex<serde_json::Map<String, serde_json::Value>>,
    /// The upload running right now (its files are not shown as NOT FINISHED).
    active_run: Mutex<Option<Arc<Run>>>,
    /// Unfinished uploads of this account on any device (`/api/status`).
    /// Upload ids of runs that just ended: `/api/status` caches the pending list for a few
    /// seconds, so a finished upload would come back as "100% uploaded from another device".
    finished_ids: Mutex<Vec<(String, Instant)>>,
    pending: Mutex<Vec<PendingUpload>>,
    /// Things only this device knows: reader / player pages, TVFS Users Only shares.
    local: Mutex<LocalData>,
    local_path: Option<PathBuf>,
    /// "Show more" pressed on the recent list.
    recent_expanded: AtomicBool,
    /// Batches whose files are shown in the recent list.
    open_batches: Mutex<std::collections::HashSet<String>>,
}

/// A "TVFS Users Only" share (the server does not list them in the recent list; the web
/// keeps them in localStorage too).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalShare {
    id: String,
    name: String,
    link: String,
    size: u64,
    uploaded_at: i64,
    expires_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct LocalData {
    /// file id -> (reader / player page, 1 = reader, 2 = player, expires at)
    tool_links: HashMap<String, (String, i32, i64)>,
    shares: Vec<LocalShare>,
}

/// Recent entries live at most 31 days (the longest expiry is 30 days; expired pages stay listed until then).
const RECENT_MAX_AGE_MS: i64 = 31 * 24 * 60 * 60 * 1000;

/// Settings sync (opt-in, accounts only): after a login the server's copy wins (returned when it changed something
/// here, to show it); later changes of this device are sent. Runs with the status refresh.
async fn sync_settings(shared: &Arc<Shared>, account: Option<&tvfs_core::models::AccountSettings>) -> Option<(Config, prefs::AppPrefs)> {
    if !shared.config.lock().unwrap().settings_sync {
        return None;
    }
    if !shared.sync_pulled.load(Ordering::Relaxed) {
        // the account settings come with the first refresh after a login
        let account = account?;
        shared.sync_pulled.store(true, Ordering::Relaxed);
        let client = account.client.clone()?; // nothing on the server yet: this device's copy is sent next time
        *shared.sync_server.lock().unwrap() = client.clone();
        let mut cfg = shared.config.lock().unwrap().clone();
        let mut prefs = prefs::load();
        let changed = settings_sync::apply(&client, &mut cfg, &mut prefs);
        // what the server holds now: the next refresh sends the full set when this device knows more keys
        *shared.sync_pushed.lock().unwrap() = Some(serde_json::to_string(&client).unwrap_or_default());
        if !changed {
            return None;
        }
        {
            let mut live = shared.config.lock().unwrap();
            *live = cfg.clone();
            let _ = live.save();
        }
        prefs::update(|p| *p = prefs);
        return Some((cfg, prefs));
    }
    let snap = {
        let cfg = shared.config.lock().unwrap().clone();
        let base = shared.sync_server.lock().unwrap().clone();
        settings_sync::snapshot(&cfg, &prefs::load(), &base)
    };
    let json = serde_json::to_string(&snap).unwrap_or_default();
    if shared.sync_pushed.lock().unwrap().as_deref() != Some(json.as_str()) && shared.client.set_client_settings(&snap).await.is_ok() {
        *shared.sync_pushed.lock().unwrap() = Some(json);
        *shared.sync_server.lock().unwrap() = snap;
    }
    None
}

/// Shows settings that came from another device (the web reloads its page instead).
fn apply_synced_to_ui(ui: &MainWindow, cfg: &Config, prefs: &prefs::AppPrefs) {
    ui.global::<Palette>().set_light(cfg.light_theme);
    let look = ui.global::<Look>();
    look.set_glass(cfg.glass);
    look.set_compact(prefs.compact);
    if layout::arrangement() != prefs.cards {
        layout::set_arrangement(prefs.cards);
        layout::rearrange(ui, logical_size(ui).0);
    }
    ui.set_motion(cfg.motion.index() as i32);
    ANIM.with(|a| {
        if let Some(a) = a.borrow_mut().as_mut() {
            a.motion = cfg.motion;
        }
    });
    ui.set_auto_copy(match cfg.auto_copy {
        tvfs_core::config::AutoCopy::Off => 0,
        tvfs_core::config::AutoCopy::Normal => 1,
        tvfs_core::config::AutoCopy::Styled => 2,
    });
    ui.set_prefer_tool(cfg.auto_copy_prefer_tool);
    ui.set_image_styled(cfg.auto_copy_image_styled);
    ui.set_users_only(cfg.tvfs_users_only);
    if !upload_ui::busy() {
        ui.set_access_users(cfg.tvfs_users_only);
    }
    ui.set_notify_done(cfg.notify_done);
    notify::register(cfg.notify_done);
    ui.window().request_redraw();
}

/// Settings > TVFS in numbers (the web's `renderGlobalStats`).
fn global_stats_text(g: &GlobalStats) -> String {
    let since = chrono::DateTime::from_timestamp_millis(g.since).map(|d| d.with_timezone(&chrono::Local).format("%b %-d, %Y").to_string()).unwrap_or_default();
    let n = |v: u64| tvfs_core::fmt::thousands(v);
    format!(
        "{} uploads, {} uploaded and about {} downloaded or played, {} opens and {} plays since {}.",
        n(g.uploads),
        fmt_bytes(g.uploaded_bytes),
        fmt_bytes(g.downloaded_bytes),
        n(g.opens),
        n(g.plays),
        since
    )
}

/// The web's `fmtMinutes`: "7 days", "1.5 days", "12 h", "30 min".
fn fmt_minutes(m: u32) -> String {
    if m >= 1440 {
        let d = (m as f64 / 144.0).round() / 10.0;
        format!("{} {}", tvfs_core::fmt::to_fixed(d, if d.fract() == 0.0 { 0 } else { 1 }), if d == 1.0 { "day" } else { "days" })
    } else if m >= 60 {
        let h = (m as f64 / 6.0).round() / 10.0;
        format!("{} h", tvfs_core::fmt::to_fixed(h, if h.fract() == 0.0 { 0 } else { 1 }))
    } else {
        format!("{m} min")
    }
}

impl Shared {
    fn save_local(&self, data: &LocalData) {
        let Some(path) = &self.local_path else { return };
        if let Ok(bytes) = serde_json::to_vec(data) {
            let tmp = path.with_extension("tmp");
            if std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, path)).is_err() {
                eprintln!("naTiVeFS: could not save {}", path.display());
            }
        }
    }

    /// Keep the reader / player page of an upload from this device for its recent row.
    fn remember_tool_link(&self, r: &UploadCompleteResponse) {
        let Some(tool) = r.tool_link() else { return };
        if r.file_id.is_empty() {
            return;
        }
        let kind = if r.player_link() == Some(tool) { 2 } else { 1 };
        let mut data = self.local.lock().unwrap();
        let cutoff = now_ms() - RECENT_MAX_AGE_MS;
        data.tool_links.retain(|_, v| v.2 > cutoff);
        data.tool_links.insert(r.file_id.clone(), (tool.to_owned(), kind, now_ms() + RECENT_MAX_AGE_MS));
        self.save_local(&data);
    }

    fn add_local_share(&self, share: LocalShare) {
        let mut data = self.local.lock().unwrap();
        let cutoff = now_ms() - RECENT_MAX_AGE_MS;
        data.shares.retain(|s| s.uploaded_at > cutoff && s.id != share.id);
        data.shares.insert(0, share);
        self.save_local(&data);
    }

    fn remove_local_share(&self, id: &str) -> bool {
        let mut data = self.local.lock().unwrap();
        let before = data.shares.len();
        data.shares.retain(|s| s.id != id);
        let removed = data.shares.len() != before;
        if removed {
            self.save_local(&data);
        }
        removed
    }
}

thread_local! {
    static TRAY: RefCell<Option<Box<dyn std::any::Any>>> = const { RefCell::new(None) };
    static CLIPBOARD: RefCell<Option<arboard::Clipboard>> = const { RefCell::new(None) };
    /// Decoded thumbnails as Slint images (UI thread only), by URL.
    static THUMB_IMAGES: RefCell<HashMap<String, slint::Image>> = RefCell::new(HashMap::new());
    static ANIM: RefCell<Option<Anim>> = const { RefCell::new(None) };
    static AUTOSCROLL: RefCell<AutoScroll> = RefCell::new(AutoScroll::default());
    static COUNTDOWN: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    /// The zoom modifier is held (Ctrl; Cmd on macOS) and the touchpad pixels not yet turned into a zoom step.
    static ZOOM_KEY: std::cell::Cell<(bool, f32)> = const { std::cell::Cell::new((false, 0.0)) };
    /// Ctrl and Alt are held (Ctrl+Alt+V opens the TVFS link on the clipboard).
    static CTRL_ALT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The main window, for viewers that bring it back (the audio player's back arrow).
    static MAIN_UI: RefCell<Option<Weak<MainWindow>>> = const { RefCell::new(None) };
}

/// Show the main window again (from a viewer window).
/// Show the reader / audio player / video player zoom on the settings page (they change in their own windows).
fn refresh_viewer_zooms(shared: &Shared) {
    let Some(ui) = MAIN_UI.with(|m| m.borrow().as_ref().and_then(|w| w.upgrade())) else { return };
    let cfg = shared.config.lock().unwrap();
    ui.set_reader_zoom(cfg.reader_zoom);
    ui.set_audio_zoom(cfg.audio_zoom);
    ui.set_video_zoom(cfg.player_zoom);
}

fn show_main(shared: &Arc<Shared>) {
    if let Some(ui) = MAIN_UI.with(|m| m.borrow().as_ref().and_then(|w| w.upgrade())) {
        show_window(&ui, shared);
        windows::raise(&ui);
    }
}


/// Browser zoom levels (Chrome's, 50 - 300 %; the extremes make no sense in a fixed-width column).
const ZOOM_LEVELS: [f32; 13] = [0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];
/// The window's minimum size in logical px at 100 % (`min-width` / `min-height` in app.slint): the width scales with the zoom,
/// the height does not (the page scrolls).
const MIN_WINDOW_W: f32 = 480.0;
const MIN_WINDOW_H: f32 = 560.0;
/// Touchpad pixels per zoom step (a mouse wheel notch is one step).
const ZOOM_PIXELS_PER_STEP: f32 = 100.0;

/// The zoom level after `cur`: +1 / -1 = next / previous level, 0 = 100 %. A value between levels
/// (edited config) goes to the nearest level in that direction.
fn next_zoom(cur: f32, dir: i32) -> f32 {
    match dir {
        0 => 1.0,
        d if d > 0 => ZOOM_LEVELS.iter().copied().find(|z| *z > cur + 0.001).unwrap_or(ZOOM_LEVELS[ZOOM_LEVELS.len() - 1]),
        _ => ZOOM_LEVELS.iter().rev().copied().find(|z| *z < cur - 0.001).unwrap_or(ZOOM_LEVELS[0]),
    }
}

/// +1 / -1 = next / previous zoom level, 0 = back to 100 %. Saved in the config.
fn zoom_step(ui: &MainWindow, shared: &Arc<Shared>, dir: i32) {
    let cur = shared.config.lock().unwrap().zoom;
    let next = next_zoom(cur, dir);
    if (next - cur).abs() > 1e-4 {
        let mut cfg = shared.config.lock().unwrap();
        cfg.zoom = next;
        let _ = cfg.save();
    }
    apply_zoom(ui, shared);
}

/// Zoom = the window scale factor (system scale x zoom), so Slint lays the page out at a smaller logical size,
/// exactly like a browser zoom. Runs again whenever the window is shown or the system scale changes.
fn apply_zoom(ui: &MainWindow, shared: &Arc<Shared>) {
    let zoom = shared.config.lock().unwrap().zoom.clamp(ZOOM_LEVELS[0], ZOOM_LEVELS[ZOOM_LEVELS.len() - 1]);
    ui.set_zoom(zoom);
    let Some(system) = ui.window().with_winit_window(|w| w.scale_factor() as f32) else { return };
    let sf = system * zoom;
    if (ui.window().scale_factor() - sf).abs() > 1e-4 {
        let physical = ui.window().size();
        ui.window().dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: sf });
        if physical.width > 0 && physical.height > 0 {
            ui.window().dispatch_event(slint::platform::WindowEvent::Resized { size: physical.to_logical(sf) });
        }
    }
    // Slint sizes the new window and its minimum before the zoom is known and recomputes the minimum only when the
    // layout changes: keep the page at its 480 logical px here (zooming in widens the window instead of squeezing the
    // page). Runs on every resize; it only acts when the window is too small.
    // Only when it changes: on Windows winit's `set_min_inner_size` re-applies the window size (a `SetWindowPos`),
    // which on every resize step added a second size round trip.
    let min = winit::dpi::PhysicalSize::new((MIN_WINDOW_W * sf).ceil() as u32, (MIN_WINDOW_H * system).ceil() as u32);
    if MIN_SIZE.with(|m| m.replace(Some(min))) != Some(min) {
        ui.window().with_winit_window(|w| w.set_min_inner_size(Some(min)));
    }
    let now = ui.window().size();
    if now.width > 0 && (now.width < min.width || now.height < min.height) {
        ui.window().set_size(slint::PhysicalSize::new(now.width.max(min.width), now.height.max(min.height)));
    }
    shared.thumb_px.store((THUMB_BOX * sf).ceil() as u32, Ordering::Relaxed);
    layout::apply(ui, logical_size(ui).0);
    ui.window().request_redraw();
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Run `f` on the UI thread (no-op if the window is gone).
fn on_ui<F: FnOnce(&MainWindow) + Send + 'static>(weak: &Weak<MainWindow>, f: F) {
    let weak = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(ui) = weak.upgrade() {
            f(&ui);
        }
    });
}

// ── recently uploaded ──────────────────────────────────────────────────────

/// A recent row without its image (built off the UI thread).
struct Row {
    id: String,
    name: String,
    category: String,
    sub_text: String,
    expired: bool,
    link: String,
    thumb_key: Option<String>,
    kind: i32,
    key: String,
    tool_link: String,
    tool_kind: i32,
    sort_at: i64,
    opens: i32,
    plays: i32,
    removed_early: bool,
    keep_max: String,
    /// The styled link when it is not simply `[name](link)`.
    styled: String,
    /// kind 4 (a batch): its files are shown under it.
    open: bool,
    /// A file shown under its batch.
    child: bool,
    children: Vec<Row>,
}

fn thumb_key(f: &SyncEntry, expired: bool) -> Option<String> {
    if expired {
        return None;
    }
    if let Some(t) = f.thumbnail.as_deref().filter(|t| !t.is_empty()) {
        return Some(t.to_owned());
    }
    // same fallback as the web: an image is its own preview
    (f.category == "image" && !f.link.is_empty() && f.size <= IMAGE_PREVIEW_MAX).then(|| f.link.clone())
}

/// "Will expire in 06:23:59:59" / "Expired" (web `fmtCountdown`, ticks every second).
fn expiry_sub(expires_at: Option<i64>, now: i64) -> (bool, String) {
    let expired = expires_at.is_some_and(|e| e <= now);
    match expires_at.and_then(|e| fmt_countdown(e - now)) {
        Some(cd) if !expired => (false, format!("Will expire in {cd}")),
        _ => (expired, "Expired".to_string()),
    }
}

/// Everything the web's "Recently uploaded" merges, newest first: the server's list, this
/// device's TVFS Users Only shares, unfinished uploads of this device (NOT FINISHED) and of
/// other devices (OTHER DEVICE).
fn to_rows(shared: &Shared) -> Vec<Row> {
    let now = now_ms();
    let cutoff = now - RECENT_MAX_AGE_MS;
    let mut rows = Vec::new();
    let local = shared.local.lock().unwrap().clone();
    let stats = shared.file_stats.lock().unwrap().clone();
    let cfg = shared.upload_cfg.lock().unwrap().clone();
    for f in shared.recent.lock().unwrap().files.iter() {
        if f.uploaded_at.is_some_and(|t| t <= cutoff) {
            continue;
        }
        let (mut expired, mut sub_text) = expiry_sub(f.expires_at, now);
        if f.expired && !expired {
            (expired, sub_text) = (true, "Expired".to_string());
        }
        let (tool_link, tool_kind) = local.tool_links.get(&f.id).map_or((String::new(), 0), |t| (t.0.clone(), t.1));
        let st = stats.get(&f.id).copied().unwrap_or_default();
        let keep_max = match (&cfg, f.uploaded_at, f.expires_at) {
            (Some(c), Some(up), Some(exp)) if !expired => tvfs_core::limits::keep_max_minutes(c, f.size, up, exp, now as u64)
                .map(|m| format!("Keep for the maximum length ({} from the upload)", fmt_minutes(m)))
                .unwrap_or_default(),
            _ => String::new(),
        };
        rows.push(Row {
            id: f.id.clone(),
            name: truncate_filename(&f.name, 26),
            category: f.category.clone(),
            sub_text,
            expired,
            link: f.link.clone(),
            thumb_key: thumb_key(f, expired),
            kind: 0,
            key: String::new(),
            tool_link,
            tool_kind,
            sort_at: f.uploaded_at.unwrap_or(0),
            opens: st.opens.min(i32::MAX as u64) as i32,
            plays: st.plays.min(i32::MAX as u64) as i32,
            removed_early: f.removed_early,
            keep_max,
            styled: String::new(),
            open: false,
            child: false,
            children: Vec::new(),
        });
    }
    for sh in local.shares.iter().filter(|s| s.uploaded_at > cutoff) {
        let (expired, sub_text) = expiry_sub(Some(sh.expires_at), now);
        rows.push(Row {
            id: sh.id.clone(),
            name: truncate_filename(&sh.name, 26),
            category: "protected".into(),
            sub_text,
            expired,
            link: sh.link.clone(),
            thumb_key: None,
            kind: 3,
            key: String::new(),
            tool_link: String::new(),
            tool_kind: 0,
            sort_at: sh.uploaded_at,
            opens: 0,
            plays: 0,
            removed_early: false,
            keep_max: String::new(),
            styled: tvfs_core::models::users_only_styled_link(&sh.link),
            open: false,
            child: false,
            children: Vec::new(),
        });
    }
    let active = shared.active_run.lock().unwrap().clone();
    let records = shared.uploader.resume_store().list(now);
    let mut local_ids = std::collections::HashSet::new();
    for (key, rec) in &records {
        if let Some(id) = &rec.upload_id {
            local_ids.insert(id.clone());
        }
        if active.as_ref().is_some_and(|r| r.is_active_key(key)) {
            continue;
        }
        let cd = fmt_countdown(rec.expires_at() - now);
        let mut sub_text = format!("{}% uploaded — select the file again to resume", rec.percent());
        if let Some(cd) = cd {
            sub_text.push_str(&format!(" (chunks expire in {cd})"));
        }
        rows.push(Row {
            id: format!("resume:{key}"),
            name: truncate_filename(if rec.name.is_empty() { "Unfinished upload" } else { &rec.name }, 26),
            category: "file".into(),
            sub_text,
            expired: false,
            link: String::new(),
            thumb_key: None,
            kind: 1,
            key: key.clone(),
            tool_link: String::new(),
            tool_kind: 0,
            sort_at: rec.saved_at,
            opens: 0,
            plays: 0,
            removed_early: false,
            keep_max: String::new(),
            styled: String::new(),
            open: false,
            child: false,
            children: Vec::new(),
        });
    }
    let finished = {
        let mut f = shared.finished_ids.lock().unwrap();
        f.retain(|(_, t)| t.elapsed() < FINISHED_HIDE);
        f.clone()
    };
    for p in shared.pending.lock().unwrap().iter() {
        if local_ids.contains(&p.upload_id)
            || active.as_ref().is_some_and(|r| r.is_active_upload(&p.upload_id))
            || finished.iter().any(|(id, _)| *id == p.upload_id)
        {
            continue;
        }
        let pct = match p.total_chunks {
            Some(t) if t > 0 => ((p.received_chunks as f64 / t as f64) * 100.0).round() as u32,
            _ => 0,
        };
        let cd = p.expires_at.and_then(|e| fmt_countdown(e - now)).unwrap_or_else(|| "a moment".into());
        rows.push(Row {
            id: format!("remote:{}", p.upload_id),
            name: truncate_filename(if p.filename.is_empty() { "Unfinished upload" } else { &p.filename }, 26),
            category: "file".into(),
            sub_text: format!("{pct}% uploaded from another device — will clear itself in {cd}"),
            expired: false,
            link: String::new(),
            thumb_key: None,
            kind: 2,
            key: p.upload_id.clone(),
            tool_link: String::new(),
            tool_kind: 0,
            sort_at: p.created_at.unwrap_or(0),
            opens: 0,
            plays: 0,
            removed_early: false,
            keep_max: String::new(),
            styled: String::new(),
            open: false,
            child: false,
            children: Vec::new(),
        });
    }
    let open = shared.open_batches.lock().unwrap().clone();
    let mut rows = group_batches(rows, &shared.recent.lock().unwrap().files, &open, now);
    rows.sort_by_key(|r| std::cmp::Reverse(r.sort_at));
    rows
}

/// The files of one batch become one row (kind 4, key = batch id) with the files as its children.
fn group_batches(rows: Vec<Row>, files: &[SyncEntry], open: &std::collections::HashSet<String>, now: i64) -> Vec<Row> {
    let by_id: HashMap<&str, &SyncEntry> = files.iter().filter(|f| f.batch_id.is_some() && f.batch_link.is_some()).map(|f| (f.id.as_str(), f)).collect();
    let mut out: Vec<Row> = Vec::with_capacity(rows.len());
    let mut at: HashMap<String, (usize, u64, Option<i64>)> = HashMap::new(); // batch id -> row, bytes, first expiry
    for mut row in rows {
        let Some(f) = (row.kind == 0).then(|| by_id.get(row.id.as_str())).flatten() else {
            out.push(row);
            continue;
        };
        let id = f.batch_id.clone().unwrap_or_default();
        let entry = at.entry(id.clone()).or_insert_with(|| {
            out.push(Row {
                id: format!("batch:{id}"),
                name: f.batch_name.clone().unwrap_or_default(),
                category: "batch".into(),
                sub_text: String::new(),
                expired: true,
                link: f.batch_link.clone().unwrap_or_default(),
                thumb_key: None,
                kind: 4,
                key: id.clone(),
                tool_link: String::new(),
                tool_kind: 0,
                sort_at: 0,
                opens: 0,
                plays: 0,
                removed_early: false,
                keep_max: String::new(),
                styled: String::new(),
                open: open.contains(&id),
                child: false,
                children: Vec::new(),
            });
            (out.len() - 1, 0, None)
        });
        entry.1 += f.size;
        let batch = &mut out[entry.0];
        batch.sort_at = batch.sort_at.max(row.sort_at);
        if !row.expired {
            batch.expired = false;
            entry.2 = match (entry.2, f.expires_at) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            batch.thumb_key = batch.thumb_key.take().or_else(|| row.thumb_key.clone());
            if !row.keep_max.is_empty() {
                batch.keep_max = "Keep the whole batch for the maximum length".into();
            }
        }
        row.child = true;
        batch.children.push(row);
    }
    for (row, bytes, expires) in at.into_values() {
        let b = &mut out[row];
        b.children.sort_by_key(|r| std::cmp::Reverse(r.sort_at));
        let n = b.children.len();
        let count = format!("{n} file{}", if n == 1 { "" } else { "s" });
        let size = fmt_bytes(bytes);
        let named = !b.name.is_empty();
        let title = if named { format!("{} | {count}", b.name.replace(['[', ']'], "")) } else { count.clone() };
        b.styled = format!("[{title} ({size})]({})", b.link);
        let (_, left) = if b.expired { (true, "Expired".to_string()) } else { expiry_sub(expires, now) };
        b.sub_text = if named { format!("{count} · {size}\n{left}") } else { format!("{size}\n{left}") };
        b.name = if named { truncate_filename(&b.name, 26) } else { count };
    }
    out
}

/// How long the upload ids of a finished run stay hidden from the OTHER DEVICE cards.
const FINISHED_HIDE: Duration = Duration::from_secs(60);
/// Rows shown when the list is collapsed (web `RECENT_COLLAPSED_COUNT`).
const RECENT_COLLAPSED: usize = 3;

/// Push the recent list to the UI and start loading missing thumbnails.
fn push_recent(shared: &Arc<Shared>, weak: &Weak<MainWindow>) {
    let mut rows = to_rows(shared);
    let total = rows.len();
    let expanded = shared.recent_expanded.load(Ordering::Relaxed);
    if !expanded {
        rows.truncate(RECENT_COLLAPSED);
    }
    // an open batch: its files follow it
    let rows: Vec<Row> = rows
        .into_iter()
        .flat_map(|mut r| {
            let children = std::mem::take(&mut r.children);
            let shown = if r.open { children } else { Vec::new() };
            std::iter::once(r).chain(shown)
        })
        .collect();
    let hidden = total.saturating_sub(RECENT_COLLAPSED) as i32;
    {
        let weak = weak.clone();
        on_ui(&weak, move |ui| {
            ui.set_recent_hidden(hidden);
            ui.set_recent_expanded(expanded && hidden > 0);
        });
    }
    let mut ready = Vec::new();
    {
        let mut map = shared.thumbs.lock().unwrap();
        for key in rows.iter().filter_map(|r| r.thumb_key.as_ref()) {
            match map.get(key) {
                Some(Thumb::Ready(buf)) => ready.push((key.clone(), buf.clone())),
                Some(Thumb::Loading) => {}
                Some(Thumb::Failed(at)) if at.elapsed() < Duration::from_secs(60) => {}
                _ => {
                    map.insert(key.clone(), Thumb::Loading);
                    let (shared, weak, key) = (shared.clone(), weak.clone(), key.clone());
                    shared.rt.clone().spawn(async move { load_thumb(shared, weak, key).await });
                }
            }
        }
    }
    on_ui(weak, move |ui| apply_recent(ui, rows, ready));
}

async fn load_thumb(shared: Arc<Shared>, weak: Weak<MainWindow>, key: String) {
    let px = shared.thumb_px.load(Ordering::Relaxed);
    let max = if key.contains("/thumbnails/") { THUMB_MAX_BYTES } else { IMAGE_PREVIEW_MAX };
    let result = async {
        let _permit = shared.fetch_limit.acquire().await.ok()?;
        let bytes = shared.client.fetch_bytes(&key, max).await.ok()?;
        tokio::task::spawn_blocking(move || thumbs::decode_square(&bytes, px)).await.ok()?
    }
    .await;
    let ok = result.is_some();
    shared
        .thumbs
        .lock()
        .unwrap()
        .insert(key, result.map_or_else(|| Thumb::Failed(Instant::now()), Thumb::Ready));
    if ok {
        push_recent(&shared, &weak);
    }
}

/// UI thread: build the rows (with cached images) and update the model in place.
fn apply_recent(ui: &MainWindow, rows: Vec<Row>, ready: Vec<(String, SharedPixelBuffer<Rgba8Pixel>)>) {
    let items: Vec<RecentItem> = THUMB_IMAGES.with(|cache| {
        let mut cache = cache.borrow_mut();
        for (key, buf) in ready {
            cache.entry(key).or_insert_with(|| slint::Image::from_rgba8(buf));
        }
        cache.retain(|k, _| rows.iter().any(|r| r.thumb_key.as_deref() == Some(k)));
        rows.into_iter()
            .map(|r| {
                let thumb = r.thumb_key.as_ref().and_then(|k| cache.get(k)).cloned();
                RecentItem {
                    id: r.id.into(),
                    name: r.name.into(),
                    category: r.category.into(),
                    sub_text: r.sub_text.into(),
                    expired: r.expired,
                    link: r.link.into(),
                    has_thumb: thumb.is_some(),
                    thumb: thumb.unwrap_or_default(),
                    kind: r.kind,
                    key: r.key.into(),
                    tool_link: r.tool_link.into(),
                    tool_kind: r.tool_kind,
                    opens: r.opens,
                    plays: r.plays,
                    removed_early: r.removed_early,
                    keep_max: r.keep_max.into(),
                    styled: r.styled.into(),
                    open: r.open,
                    child: r.child,
                }
            })
            .collect()
    });
    let model = ui.get_recent();
    if let Some(vm) = model.as_any().downcast_ref::<VecModel<RecentItem>>() {
        if vm.row_count() == items.len() {
            for (i, item) in items.into_iter().enumerate() {
                if vm.row_data(i).as_ref() != Some(&item) {
                    vm.set_row_data(i, item);
                }
            }
            return;
        }
    }
    ui.set_recent(ModelRc::new(VecModel::from(items)));
}

// ── misc helpers ───────────────────────────────────────────────────────────

/// "Files expire on: Fri, Oct 23, 2026" for the selected expiry preset; under one day the
/// web shows weekday + time instead ("Sat 07:05 PM").
fn expiry_date_text(index: i32) -> String {
    let mins = tvfs_core::EXPIRATION_OPTIONS_MIN.get(index.max(0) as usize).copied().unwrap_or(tvfs_core::DEFAULT_EXPIRATION_MIN);
    let at = chrono::Local::now() + chrono::Duration::minutes(mins as i64);
    if mins < 1440 {
        format!("Files expire on: {}", at.format("%a %I:%M %p"))
    } else {
        format!("Files expire on: {}", at.format("%a, %b %-d, %Y"))
    }
}

/// Text under "Chunk configuration" before the first upload of this session (web `setChunkAutoManage`).
const CHUNK_AUTO_START_TEXT: &str =
    "No real data yet — this device's first chunked upload uses the 30 MB × 3 default, then adapts from there.";

fn update_refresh_hz(ui: &MainWindow) {
    if let Some(hz) = monitor_hz(ui) {
        ui.set_refresh_hz(hz.round() as i32);
        ANIM.with(|a| {
            if let Some(a) = a.borrow_mut().as_mut() {
                a.refresh_hz = hz;
            }
        });
    }
}

/// A message from another naTiVeFS process (second launch, link router, file manager menu, tray).
fn handle_ipc(ui: &MainWindow, shared: &Arc<Shared>, msg: Message) {
    match msg {
        Message::Ping => {}
        Message::Show => show_window(ui, shared),
        Message::Open(url) => {
            // links open in their own window; the main window stays as it is
            if !open::open_link(shared, &url) {
                show_window(ui, shared);
            }
        }
        Message::Upload(paths) => {
            show_window(ui, shared);
            if ui.get_mode() == 3 || ui.get_mode() == 2 {
                ui.set_mode(0);
            }
            upload_ui::add_paths(ui, paths.into_iter().map(PathBuf::from).collect());
        }
        Message::OpenLocal(path) => {
            if let Err(msg) = open::open_local(shared, std::path::Path::new(&path)) {
                show_window(ui, shared);
                show_toast(ui, msg);
            }
        }
        Message::Quit => {
            let _ = slint::quit_event_loop();
        }
    }
}

/// The main window opens where it was last time: size and position from app-prefs.json, but only when that place
/// still overlaps a connected screen by a good part (a monitor that was unplugged would hide the window). Debug
/// test switches (NATIVEFS_WINDOW_POS / _SIZE) win.
fn restore_geometry(ui: &MainWindow) {
    if crate::debug::var("NATIVEFS_WINDOW_POS").is_some() || crate::debug::var("NATIVEFS_WINDOW_SIZE").is_some() {
        return;
    }
    let Some(g) = prefs::load().window else { return };
    if g.w < 200 || g.h < 200 {
        return;
    }
    let placed = geometry_on_screen(&g);
    // the size alone where the place cannot be checked (Linux); nothing when the old place is off every screen
    if placed || cfg!(not(any(windows, target_os = "macos"))) {
        ui.window().set_size(slint::PhysicalSize::new(g.w, g.h));
    }
    if placed {
        ui.window().set_position(slint::PhysicalPosition::new(g.x, g.y));
    }
}

fn restore_maximized(ui: &MainWindow) {
    if crate::debug::var("NATIVEFS_WINDOW_POS").is_some() || crate::debug::var("NATIVEFS_WINDOW_SIZE").is_some() {
        return;
    }
    if prefs::load().window.is_some_and(|g| g.maximized && (geometry_on_screen(&g) || cfg!(not(any(windows, target_os = "macos"))))) {
        ui.window().with_winit_window(|w| w.set_maximized(true));
    }
}

/// Whether a saved place still lies on a screen: at least 120 x 40 px of the window's top (title bar side) on one
/// monitor's work area. Asked from the system directly (Win32), because the window does not exist yet before it is
/// first shown. macOS moves a window that is off every screen back by itself; other systems (Wayland ignores
/// positions, X11 would leave it off screen) restore only the size.
#[cfg(windows)]
fn geometry_on_screen(g: &prefs::WindowGeom) -> bool {
    use ::windows::Win32::Foundation::RECT;
    use ::windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONULL};
    let top = RECT { left: g.x, top: g.y, right: g.x + g.w as i32, bottom: g.y + 80 };
    // SAFETY: plain Win32 calls with valid pointers to local structs
    let m = unsafe { MonitorFromRect(&top, MONITOR_DEFAULTTONULL) };
    if m.is_invalid() {
        return false;
    }
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !unsafe { GetMonitorInfoW(m, &mut mi) }.as_bool() {
        return false;
    }
    let w = mi.rcWork;
    top.right.min(w.right) - top.left.max(w.left) >= 120 && top.bottom.min(w.bottom) - top.top.max(w.top) >= 40
}

#[cfg(target_os = "macos")]
fn geometry_on_screen(_g: &prefs::WindowGeom) -> bool {
    true
}

#[cfg(not(any(windows, target_os = "macos")))]
fn geometry_on_screen(_g: &prefs::WindowGeom) -> bool {
    false
}

thread_local! {
    /// The minimum size last given to the native main window (set again only when it changes, or after the native
    /// window was destroyed in the tray).
    static MIN_SIZE: std::cell::Cell<Option<winit::dpi::PhysicalSize<u32>>> = const { std::cell::Cell::new(None) };
}

/// Hides the main window to the tray and destroys its native window, with the OpenGL context, the textures and the
/// glyph cache in it (Slint's `SLINT_DESTROY_WINDOW_ON_HIDE`, set only for this one call so viewer windows keep the
/// plain hide). Measured: the graphics driver's part of the process is most of its memory, and a hidden window kept
/// all of it (debug build, Windows: 314 MB private after closing to the tray before, 199-242 MB now). A window that was
/// never shown (started in the tray) holds little: measured the same either way, so it is left alone. The next
/// `show_window` creates the window again at the saved place (`main_shown` is false).
/// macOS keeps the plain hide (not tested there).
fn release_main_window(ui: &MainWindow) {
    // debug builds: `NATIVEFS_PLAIN_HIDE=1` keeps the old plain hide (memory comparisons)
    if cfg!(target_os = "macos") || crate::debug::flag("NATIVEFS_PLAIN_HIDE") {
        let _ = ui.hide();
        return;
    }
    std::env::set_var("SLINT_DESTROY_WINDOW_ON_HIDE", "1");
    let _ = ui.hide();
    std::env::remove_var("SLINT_DESTROY_WINDOW_ON_HIDE");
    MIN_SIZE.with(|m| m.set(None));
    if crate::debug::flag("NATIVEFS_MEM_REPORT") {
        eprintln!("main window released (native window destroyed)");
    }
}

/// Remember the main window's place (when it is closed to the tray and when the app quits). A minimized window has
/// no useful place; a maximized one keeps the size it had before.
fn save_geometry(ui: &MainWindow) {
    let Some(Some((pos, maximized))) = ui.window().with_winit_window(|w| {
        if w.is_minimized() == Some(true) || !w.is_visible().unwrap_or(true) {
            return None;
        }
        Some((w.outer_position().ok()?, w.is_maximized()))
    }) else {
        return;
    };
    let size = ui.window().size();
    if size.width < 200 || size.height < 200 {
        return;
    }
    prefs::update(|p| {
        let old = p.window;
        p.window = Some(match (maximized, old) {
            (true, Some(o)) => prefs::WindowGeom { maximized: true, ..o },
            _ => prefs::WindowGeom { x: pos.x, y: pos.y, w: size.width, h: size.height, maximized },
        });
    });
}

fn show_window(ui: &MainWindow, shared: &Arc<Shared>) {
    let first = !shared.main_shown.swap(true, Ordering::Relaxed) && !ui.window().is_visible();
    if first {
        // a window first shown later (started in the tray) may already exist at winit's default 800 x 600
        ui.window().set_size(slint::LogicalSize::new(ui.get_preferred_w(), ui.get_preferred_h()));
        // debug builds: `NATIVEFS_WINDOW_SIZE=<w>x<h>` (logical px) opens a wider window (tests of the desktop layout)
        #[cfg(debug_assertions)]
        if let Some((w, h)) = crate::debug::var("NATIVEFS_WINDOW_SIZE").and_then(|v| {
            let (w, h) = v.split_once('x')?;
            Some((w.trim().parse::<f32>().ok()?, h.trim().parse::<f32>().ok()?))
        }) {
            ui.window().set_size(slint::LogicalSize::new(w, h));
        }
        restore_geometry(ui);
    }
    let _ = ui.show();
    if first {
        restore_maximized(ui);
    }
    windows::raise(ui);
    apply_zoom(ui, shared);
    if first {
        update_refresh_hz(ui);
    }
    // refresh right away, then keep polling while visible
    set_visible(ui, shared, true);
    shared.wake.notify_one();
    ui.window().request_redraw();
}

thread_local! {
    /// Browsers found on this computer (settings > Links), in the order shown.
    static BROWSERS: RefCell<Vec<router::Browser>> = const { RefCell::new(Vec::new()) };
}

/// Ready-made browser commands for this OS (settings > Links).
fn browser_examples() -> &'static str {
    if cfg!(windows) {
        concat!(
            "Examples (Windows). The link goes where %1 is, otherwise at the end; %LOCALAPPDATA% and other variables work. ",
            r#"Chrome: "C:\Program Files\Google\Chrome\Application\chrome.exe" · "#,
            r#"Edge: "C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe" · "#,
            r#"Brave: "C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe" · "#,
            r#"Firefox: "C:\Program Files\Mozilla Firefox\firefox.exe" -osint -url %1 · "#,
            r#"Zen: "C:\Program Files\Zen Browser\zen.exe" -osint -url %1 · "#,
            r#"Vivaldi: "%LOCALAPPDATA%\Vivaldi\Application\vivaldi.exe" · "#,
            r#"Opera: "%LOCALAPPDATA%\Programs\Opera\opera.exe" · "#,
            r#"LibreWolf: "C:\Program Files\LibreWolf\librewolf.exe" -osint -url %1 · "#,
            r#"Chromium / Ungoogled: "%LOCALAPPDATA%\Chromium\Application\chrome.exe" · "#,
            r#"Waterfox: "C:\Program Files\Waterfox\waterfox.exe" -osint -url %1 · "#,
            r#"Floorp: "C:\Program Files\Ablaze Floorp\floorp.exe" -osint -url %1. "#,
            "Links open as a new tab in the browser's open window. Tor Browser is left out on purpose: every ordinary ",
            "link would go through Tor. The list above already holds the exact commands of the browsers installed here."
        )
    } else if cfg!(target_os = "macos") {
        concat!(
            r#"Examples (macOS): open -a "Safari" · open -a "Google Chrome" · open -a "Microsoft Edge" · "#,
            r#"open -a "Brave Browser" · open -a "Firefox" · open -a "Zen" · open -a "Vivaldi" · open -a "Opera" · "#,
            r#"open -a "LibreWolf" · open -a "Chromium" · open -a "Waterfox" · open -a "Floorp". "#,
            "The link is added at the end and opens as a new tab in the browser's open window."
        )
    } else {
        concat!(
            "Examples (Linux). The link goes where %u / %U is, otherwise at the end. ",
            "Packages: google-chrome-stable · microsoft-edge-stable · brave-browser (Arch: brave) · firefox · zen-browser · ",
            "vivaldi-stable · opera · librewolf · chromium · waterfox · floorp. ",
            "Flatpak: flatpak run com.google.Chrome · flatpak run com.microsoft.Edge · flatpak run com.brave.Browser · ",
            "flatpak run org.mozilla.firefox · flatpak run app.zen_browser.zen · flatpak run com.vivaldi.Vivaldi · ",
            "flatpak run com.opera.Opera · flatpak run io.gitlab.librewolf-community · flatpak run org.chromium.Chromium · ",
            "flatpak run io.github.ungoogled_software.ungoogled_chromium · flatpak run net.waterfox.waterfox · ",
            "flatpak run one.ablaze.floorp. Snap: snap run firefox · snap run chromium · snap run brave. ",
            "Links open as a new tab in the browser's open window. The list above holds the browsers found on this computer."
        )
    }
}

/// The router's switch, status line, browser list and pick (settings > Links, the first-run offer).
fn refresh_router(ui: &MainWindow, shared: &Arc<Shared>) {
    let browsers = router::installed();
    let state = router::state();
    let cfg = shared.config.lock().unwrap().clone();
    let prev = cfg.router_browser_name.clone().or_else(|| router::current_default().map(|b| b.name)).unwrap_or_default();
    let custom = cfg.browser.as_deref().map(str::trim).unwrap_or("").to_owned();
    let pick = if custom.is_empty() { -1 } else { browsers.iter().position(|b| b.command == custom).map(|i| i as i32).unwrap_or(-2) };
    let other = match pick {
        -1 if !prev.is_empty() => prev.clone(),
        -1 => "your browser".into(),
        -2 => "the command below".into(),
        i => browsers[i as usize].name.clone(),
    };
    let status = match (cfg.router_on, state) {
        (true, router::State::Default) => format!("naTiVeFS is your default browser. Other links open in {other}."),
        (true, router::State::Registered) if cfg!(windows) => {
            "Almost there: in Windows Settings > Default apps > naTiVeFS, click \"Set default\".".into()
        }
        (true, router::State::Registered) => "naTiVeFS is not the default browser yet: pick it in your system settings.".into(),
        (true, _) => format!("On. Other links open in {other}."),
        (false, router::State::Default) => {
            "naTiVeFS is still the default browser: make your browser the default in the system settings.".into()
        }
        (false, _) => String::new(),
    };
    ui.set_router_on(cfg.router_on);
    ui.set_router_status(status.into());
    ui.set_router_prev_name(prev.into());
    ui.set_browser_pick(pick);
    ui.set_browser_examples(browser_examples().into());
    let rows: Vec<BrowserRow> =
        browsers.iter().map(|b| BrowserRow { name: b.name.clone().into(), command: b.command.clone().into() }).collect();
    ui.set_browsers(ModelRc::new(VecModel::from(rows)));
    BROWSERS.with(|b| *b.borrow_mut() = browsers);
}

/// Switch the router on / off (settings, the first-run offer).
fn router_switch(ui: &MainWindow, shared: &Arc<Shared>, on: bool) {
    let result = {
        let mut cfg = shared.config.lock().unwrap();
        let r = if on { router::switch_on(&mut cfg) } else { router::switch_off(&cfg) };
        if r.is_ok() {
            cfg.router_on = on;
        }
        if let Err(e) = cfg.save() {
            eprintln!("naTiVeFS: could not save settings: {e}");
        }
        r
    };
    match result {
        Ok(router::Next::Done) => {}
        Ok(router::Next::FinishInSettings(what)) => show_toast(ui, what),
        Err(msg) => show_toast(ui, &msg),
    }
    refresh_router(ui, shared);
}

/// A click in the tray menu (UI thread).
fn tray_action(ui: &MainWindow, shared: &Arc<Shared>, a: tray::Action) {
    use tray::Action;
    match a {
        Action::Show => show_window(ui, shared),
        Action::PlayPause | Action::Stop => audio_ui::tray_action(a),
        Action::OpenLocal => ui.invoke_pick_local(),
        Action::Upload => {
            show_window(ui, shared);
            ui.set_page(0);
            ui.invoke_pick_files();
        }
        Action::ClipboardLink => {
            if let Err(msg) = open::open_clipboard_link(shared) {
                show_window(ui, shared);
                show_toast(ui, msg);
            }
        }
        Action::VoiceNote => {
            show_window(ui, shared);
            ui.set_page(0);
            ui.set_mode(2);
            voice::open(ui, shared);
        }
        Action::Settings => {
            show_window(ui, shared);
            ui.set_page(1);
        }
        Action::Quit => {
            let _ = slint::quit_event_loop();
        }
    }
}

/// Without a tray the app quits once no window is left (the main window closed, no viewer open).
fn quit_if_idle(shared: &Shared) {
    if !shared.main_shown.load(Ordering::Relaxed) && windows::live() == 0 && !shared.tray_ok.load(Ordering::Relaxed) {
        let _ = slint::quit_event_loop();
    }
}

fn show_login(weak: &Weak<MainWindow>, shared: &Shared, message: String) {
    shared.logged_in.store(false, Ordering::Relaxed);
    *shared.config_at.lock().unwrap() = None;
    *shared.upload_cfg.lock().unwrap() = None;
    shared.file_stats.lock().unwrap().clear();
    *shared.global_stats.lock().unwrap() = None;
    *shared.stats_at.lock().unwrap() = None;
    shared.sync_pulled.store(false, Ordering::Relaxed);
    *shared.sync_pushed.lock().unwrap() = None;
    shared.sync_server.lock().unwrap().clear();
    on_ui(weak, move |ui| {
        expiry_ui::set_config(ui, None);
        ui.set_logged_in(false);
        ui.set_account_settings_ok(false);
        ui.set_busy(false);
        ui.set_error_text(message.into());
    });
}

/// A NOT FINISHED row must not outlive its upload (like the web's `pruneSettledResumes`): the local record is only
/// removed when "complete" is answered, so a computer that slept or lost the network right then kept it although the
/// server finished the file. A record whose upload the server no longer lists as pending (finished, deleted or swept)
/// is dropped; one saved in the last minute stays (the server caches its list for a few seconds).
fn prune_settled_resumes(shared: &Shared, pending: &[tvfs_core::models::PendingUpload]) {
    let now = now_ms();
    let active = shared.active_run.lock().unwrap().clone();
    let store = shared.uploader.resume_store();
    for (key, rec) in store.list(now) {
        let Some(id) = &rec.upload_id else { continue };
        let running = active.as_ref().is_some_and(|r| r.is_active_key(&key) || r.is_active_upload(id));
        if running || now - rec.saved_at < 60_000 || pending.iter().any(|p| p.upload_id == *id) {
            continue;
        }
        store.remove(&key);
    }
}

/// Fetch status, sync the recent list when the server says it changed, push to the UI.
async fn refresh(shared: &Arc<Shared>, weak: &Weak<MainWindow>) -> Result<(), Error> {
    let t0 = Instant::now();
    let status = match shared.client.status().await {
        Ok(s) => s,
        Err(e) => {
            if matches!(e, Error::Network(_)) {
                on_ui(weak, |ui| ui.set_backend_online(false));
            }
            return Err(e);
        }
    };
    let ms = t0.elapsed().as_millis() as i64;
    let current = shared.recent.lock().unwrap().version;
    if status.user_version.map_or(current == 0, |v| v != current) {
        let resp = shared.client.sync(if current == 0 { None } else { Some(current) }).await?;
        shared.recent.lock().unwrap().apply(resp);
    }
    // the web shows parseFloat(usedGB) with two decimals; the dot turns yellow at 24 GB and red at 28.8 GB (of 32)
    let used_gb = status.used_gb.trim().split(' ').next().and_then(|v| v.parse::<f64>().ok()).unwrap_or(status.used_bytes as f64 / 1073741824.0);
    let used = format!("{} GB", tvfs_core::fmt::to_fixed(used_gb, 2));
    let used_level = if used_gb < 24.0 { 0 } else if used_gb < 28.8 { 1 } else { 2 };
    let level = if ms < 150 { 0 } else if ms < 400 { 1 } else { 2 };
    let tier = status.tier as i32;
    shared.tier.store(status.tier, Ordering::Relaxed);
    // the upload rules: after a login or a tier change, and once a minute (free space, the host's midnight)
    let stale = shared.config_at.lock().unwrap().is_none_or(|(at, t)| t != status.tier || at.elapsed() > Duration::from_secs(60));
    let config = if stale {
        match shared.client.upload_config().await {
            Ok(c) => {
                *shared.config_at.lock().unwrap() = Some((Instant::now(), status.tier));
                *shared.upload_cfg.lock().unwrap() = Some(c.clone());
                Some(c)
            }
            Err(_) => None,
        }
    } else {
        None
    };
    *shared.pending.lock().unwrap() = status.pending_uploads.clone();
    prune_settled_resumes(shared, &status.pending_uploads);
    // opens / plays of own files and the TVFS totals: accounts only, at most once a minute (like the web)
    let stats_due = status.tier > 0 && shared.stats_at.lock().unwrap().is_none_or(|at| at.elapsed() > Duration::from_secs(60));
    if stats_due {
        *shared.stats_at.lock().unwrap() = Some(Instant::now());
        if let Ok(st) = shared.client.stats().await {
            *shared.file_stats.lock().unwrap() = st.files;
            *shared.global_stats.lock().unwrap() = Some(st.global);
        }
    }
    let global_text = shared.global_stats.lock().unwrap().as_ref().filter(|_| status.tier > 0).map(global_stats_text).unwrap_or_default();
    // the settings kept with the account, with the upload rules (after a login, then once a minute)
    let account = if stale && status.tier > 0 { shared.client.account_settings().await.ok() } else { None };
    let expired_months = account.as_ref().map(|a| a.expired_page_months as i32);
    let synced = if status.tier > 0 { sync_settings(shared, account.as_ref()).await } else { None };
    push_recent(shared, weak);
    on_ui(weak, move |ui| {
        ui.set_backend_online(true);
        ui.set_latency_text(format!("{ms}ms").into());
        ui.set_latency_level(level);
        ui.set_used_text(used.into());
        ui.set_used_level(used_level);
        ui.set_tier(tier);
        ui.set_global_stats_text(global_text.into());
        if let Some(m) = expired_months {
            ui.set_expired_months(m);
            ui.set_account_settings_ok(true);
        }
        if let Some((cfg, prefs)) = synced {
            apply_synced_to_ui(ui, &cfg, &prefs);
        }
        // new rules, or only the clock moved on (greyed options, the "Files expire on" date)
        match config {
            Some(c) => expiry_ui::set_config(ui, Some(c)),
            None => expiry_ui::apply(ui),
        }
    });
    Ok(())
}

async fn enter_app(shared: &Arc<Shared>, weak: &Weak<MainWindow>) -> Result<(), Error> {
    refresh(shared, weak).await?;
    shared.logged_in.store(true, Ordering::Relaxed);
    on_ui(weak, |ui| {
        ui.set_logged_in(true);
        ui.set_busy(false);
        ui.set_error_text("".into());
    });
    Ok(())
}

/// Delete a finished upload (or forget a TVFS Users Only share, which the server keeps until it expires).
fn delete_recent(shared: &Arc<Shared>, weak: &Weak<MainWindow>, handle: &tokio::runtime::Handle, id: String) {
    if shared.remove_local_share(&id) {
        push_recent(shared, weak);
        return;
    }
    let (shared, weak) = (shared.clone(), weak.clone());
    handle.spawn(async move {
        if shared.client.delete_file(&id).await.is_ok() {
            shared.recent.lock().unwrap().files.retain(|f| f.id != id);
            push_recent(&shared, &weak);
        }
    });
}

/// A link in the browser: the one chosen in Settings > Links, else the system's default. A TVFS page is marked
/// (`inbrowser=1`) so the web page does not hand it straight back to this app.
/// Only real web links (http, https) and mailto leave the app: a link in a document must never start a program, open a
/// network share or reach another URI handler (the system "open" would do any of that for an arbitrary string).
fn open_external(url: &str, cfg: &Config) {
    let parsed = match url::Url::parse(url.trim()) {
        Ok(u) if matches!(u.scheme(), "http" | "https" | "mailto") && (u.scheme() == "mailto" || u.host_str().is_some()) => u,
        _ => {
            eprintln!("naTiVeFS: not opening a link that is not a web address");
            return;
        }
    };
    let url = if tvfs_core::link::is_tvfs_host(&parsed) { nativefs_ipc::in_browser_url(parsed.as_str()) } else { parsed.to_string() };
    let chosen = cfg.browser.as_deref().map(str::trim).filter(|b| !b.is_empty());
    let spawned = chosen.and_then(|cmd| {
        let (program, args) = tvfs_core::config::browser_argv(cmd, &url).ok()?;
        std::process::Command::new(program).args(args).spawn().ok()
    });
    match spawned {
        // started from the foreground app: it may come to the front
        Some(child) => nativefs_ipc::allow_foreground_for(child.id()),
        None => {
            if let Err(e) = opener::open_browser(&url) {
                eprintln!("naTiVeFS: could not open {url}: {e}");
            }
        }
    }
}

thread_local! {
    /// While a file is dragged over the window: where it is, for the local zone's highlight.
    static DRAG_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
    /// When a dropped file last opened locally (several files dropped at once: only the first one opens).
    static LOCAL_OPENED: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

/// The pointer in the window's logical px while a file is dragged. winit reports no position during drag & drop:
/// Windows asks the system, elsewhere the last known position is used.
fn drag_position(ui: &MainWindow) -> (f32, f32) {
    #[cfg(windows)]
    {
        use ::windows::Win32::Foundation::POINT;
        use ::windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let mut p = POINT::default();
        // SAFETY: GetCursorPos only writes the POINT it is given.
        if unsafe { GetCursorPos(&mut p) }.is_ok() {
            if let Some(Ok(origin)) = ui.window().with_winit_window(|w| w.inner_position()) {
                let sf = ui.window().scale_factor();
                return ((p.x - origin.x) as f32 / sf, (p.y - origin.y) as f32 / sf);
            }
        }
    }
    AUTOSCROLL.with(|s| s.borrow().cursor)
}

/// Is the dragged file over the "Use TVFS tools locally" zone? A zero wheel event finds it (`drop-probe` in app.slint).
fn over_local_zone(ui: &MainWindow) -> bool {
    if ui.get_page() != 0 {
        return false;
    }
    let (x, y) = drag_position(ui);
    let target = ui.get_autoscroll_target();
    ui.set_drop_probe_hit(false);
    ui.set_drop_probe(true);
    ui.set_wheel_probe(true);
    ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled { position: slint::LogicalPosition::new(x, y), delta_x: 0.0, delta_y: 0.0 });
    ui.set_wheel_probe(false);
    ui.set_drop_probe(false);
    ui.set_autoscroll_target(target);
    ui.get_drop_probe_hit()
}

/// Open a file from this computer ("Use TVFS tools locally"), one at a time.
fn open_local_file(ui: &MainWindow, shared: &Arc<Shared>, path: &std::path::Path) {
    let now = Instant::now();
    if LOCAL_OPENED.with(|t| t.get()).is_some_and(|t| now.duration_since(t) < Duration::from_millis(800)) {
        show_toast(ui, "TVFS tools open one file at a time");
        return;
    }
    LOCAL_OPENED.with(|t| t.set(Some(now)));
    if let Err(msg) = open::open_local(shared, path) {
        show_toast(ui, msg);
    }
}

/// A short message at the bottom of the main window.
fn show_toast(ui: &MainWindow, text: &str) {
    let weak = ui.as_weak();
    windows::toast(move |t| { if let Some(ui) = weak.upgrade() { ui.set_toast(t.into()); } }, text);
}

fn copy_to_clipboard(text: &str) {
    CLIPBOARD.with(|cell| {
        let mut cb = cell.borrow_mut();
        if cb.is_none() {
            *cb = arboard::Clipboard::new().ok();
        }
        if let Some(c) = cb.as_mut() {
            let _ = c.set_text(text.to_owned());
        }
    });
}

fn platform_label() -> String {
    let t = about::TARGET;
    let os = if t.contains("windows") {
        "Windows"
    } else if t.contains("apple") {
        "macOS"
    } else if t.contains("linux") {
        "Linux"
    } else {
        t
    };
    let arch = if t.starts_with("x86_64") {
        "x64"
    } else if t.starts_with("aarch64") {
        "ARM64"
    } else {
        t.split('-').next().unwrap_or("")
    };
    format!("{os} {arch}")
}

fn build_info() -> String {
    let mut s = format!("{} · {} build · {}", platform_label(), about::PROFILE, about::BUILD_DATE);
    if !about::GIT_HASH.is_empty() {
        s.push_str(&format!(" · {}", about::GIT_HASH));
    }
    s
}

#[derive(Clone, Copy, PartialEq)]
enum UpdateCheck {
    /// The button: shows the result, installs only when asked.
    Manual,
    /// At startup and every hour while the app runs: downloads by itself, never restarts in the user's face.
    Automatic,
}

/// The app can restart unnoticed: it waits in the tray, with no window, viewer or upload.
fn restart_unnoticed(shared: &Shared) -> bool {
    !upload_ui::busy() && windows::live() == 0 && !shared.window_visible.load(Ordering::Relaxed)
}

fn check_updates(shared: &Arc<Shared>, weak: &Weak<MainWindow>, kind: UpdateCheck) {
    // already downloaded: it only waits for a quiet moment
    if let (UpdateCheck::Automatic, Some(file)) = (kind, updater::ready()) {
        if restart_unnoticed(shared) && updater::install(&file, true).is_ok() {
            on_ui(weak, |_| {
                let _ = slint::quit_event_loop();
            });
        }
        return;
    }
    let beta = shared.config.lock().unwrap().update_channel == UpdateChannel::Beta;
    on_ui(weak, |ui| {
        ui.set_update_busy(true);
        ui.set_update_status("".into());
        ui.set_update_url("".into());
        ui.set_update_installable(false);
    });
    let (weak, shared) = (weak.clone(), shared.clone());
    let task = shared.clone();
    task.rt.spawn(async move {
        let mut installable = false;
        updater::remember(None);
        let (status, url) = match update::check(env!("CARGO_PKG_VERSION"), beta).await {
            Ok(CheckOutcome::Available(info)) => {
                let (status, url) = (format!("naTiVeFS {} is available.", info.version), info.page_url.clone());
                updater::remember(Some(info));
                match updater::how() {
                    updater::How::Manual(hint) => (format!("{status} {hint}"), url),
                    _ => {
                        installable = true;
                        (status, url)
                    }
                }
            }
            Ok(CheckOutcome::UpToDate { latest }) => (format!("You are up to date (newest release: {latest})."), String::new()),
            Ok(CheckOutcome::NoBuild { tag }) => (
                format!("The newest release on GitHub ({tag}) has no signed naTiVeFS build for {}, so there is nothing to install.", platform_label()),
                String::new(),
            ),
            Ok(CheckOutcome::NoReleases) => ("No naTiVeFS release has been published on this channel yet.".into(), String::new()),
            Ok(CheckOutcome::Unsupported) => ("There are no release builds for this platform.".into(), String::new()),
            Err(e) => (format!("Could not check for updates: {e}"), String::new()),
        };
        on_ui(&weak, move |ui| {
            ui.set_update_busy(false);
            ui.set_update_status(status.into());
            ui.set_update_url(url.into());
            ui.set_update_installable(installable);
            if installable && kind == UpdateCheck::Automatic && updater::silent_possible() {
                install_update(&shared, &ui.as_weak(), true);
            }
        });
    });
}

/// The status line while downloading: `12.3 of 48.0 MB, 5.2 MB/s, about 7 s left`.
fn download_status(done: u64, total: Option<u64>, started: Instant) -> String {
    let mb = |b: u64| b as f64 / 1_000_000.0;
    let speed = done as f64 / started.elapsed().as_secs_f64().max(0.1);
    match total {
        Some(total) if total > 0 => {
            let left = total.saturating_sub(done) as f64 / speed.max(1.0);
            format!("Downloading the update: {:.1} of {:.1} MB, {:.1} MB/s, about {:.0} s left", mb(done), mb(total), speed / 1_000_000.0, left.ceil())
        }
        _ => format!("Downloading the update: {:.1} MB, {:.1} MB/s", mb(done), speed / 1_000_000.0),
    }
}

/// Download, verify the signature, start the installer and quit. `automatic`: nobody asked, so the restart happens only
/// when nobody would notice; otherwise the main window offers it and the app keeps waiting for a quiet moment.
fn install_update(shared: &Arc<Shared>, weak: &Weak<MainWindow>, automatic: bool) {
    if let Some(file) = updater::ready() {
        match updater::install(&file, false) {
            Ok(()) => on_ui(weak, |_| {
                let _ = slint::quit_event_loop();
            }),
            Err(e) => on_ui(weak, move |ui| ui.set_update_status(format!("The update did not install: {e}").into())),
        }
        return;
    }
    on_ui(weak, |ui| {
        ui.set_update_installing(true);
        ui.set_update_progress(0.0);
        ui.set_update_status("Downloading the update...".into());
    });
    let (weak, shared) = (weak.clone(), shared.clone());
    let task = shared.clone();
    task.rt.spawn(async move {
        let started = Instant::now();
        let mut last = Instant::now();
        let progress_ui = weak.clone();
        let result = updater::download(move |done, total| {
            if last.elapsed() < Duration::from_millis(200) {
                return;
            }
            last = Instant::now();
            let status = download_status(done, total, started);
            let part = total.filter(|t| *t > 0).map_or(0.0, |t| done as f32 / t as f32);
            on_ui(&progress_ui, move |ui| {
                ui.set_update_status(status.into());
                ui.set_update_progress(part);
            });
        })
        .await;
        on_ui(&weak, move |ui| {
            ui.set_update_installing(false);
            let result = result.and_then(|file| {
                if automatic && !restart_unnoticed(&shared) {
                    updater::set_ready(file);
                    ui.set_update_status("The update is ready. It installs when you restart naTiVeFS.".into());
                    ui.set_update_offer(true);
                    return Ok(false);
                }
                updater::install(&file, automatic).map(|()| true)
            });
            match result {
                Ok(true) => {
                    let _ = slint::quit_event_loop();
                }
                Ok(false) => {}
                Err(e) => ui.set_update_status(format!("The update did not install: {e}").into()),
            }
        });
    });
}

// ── animated background ────────────────────────────────────────────────────
// Driven by the renderer: after a frame is presented the next backdrop frame is
// scheduled, never faster than the chosen rate (with vsync the swap itself paces
// "Monitor"). A hidden or minimized window renders nothing, so the loop stops by
// itself and costs nothing; showing the window renders again and restarts it.

struct Anim {
    backdrop: bg::Backdrop,
    motion: Motion,
    last_tick: Instant,
    pending: bool,
    /// Size / theme of the last rendered frame (a still frame is re-rendered when they change).
    rendered: Option<(f32, f32, bool)>,
    refresh_hz: f32,
    refresh_checked: Option<Instant>,
    /// Frames counted for the live "now: N FPS" readout on the settings page.
    frames: u32,
    frames_since: Instant,
    /// Orb speed multiplier: follows the upload speed like the web (`TVFS_setAnimSpeed`), eased.
    speed_target: f64,
    speed_current: f64,
}

/// Speed the background orbs move at (1.0 normally; 0.08 - 3.2 during an upload).
fn set_anim_speed(target: f64) {
    ANIM.with(|a| {
        if let Some(a) = a.borrow_mut().as_mut() {
            a.speed_target = target.clamp(0.05, 3.5);
        }
    });
}

impl Anim {
    fn interval(&self) -> Duration {
        match self.motion {
            Motion::Off => Duration::ZERO,
            Motion::Fps30 => Duration::from_micros(33_333),
            Motion::Fps60 => Duration::from_micros(16_667),
            // a hair under the refresh period: vsync paces it, timer jitter never skips a frame
            Motion::Monitor => Duration::from_secs_f32(1.0 / self.refresh_hz.max(24.0)).saturating_sub(Duration::from_micros(500)),
        }
    }
}

fn monitor_hz(ui: &MainWindow) -> Option<f32> {
    ui.window()
        .with_winit_window(|w| w.current_monitor().and_then(|m| m.refresh_rate_millihertz()))
        .flatten()
        .map(|mhz| mhz as f32 / 1000.0)
        .filter(|hz| *hz >= 20.0)
}

fn logical_size(ui: &MainWindow) -> (f32, f32) {
    let s = ui.window().size().to_logical(ui.window().scale_factor());
    (s.width, s.height)
}

fn schedule_backdrop(weak: &Weak<MainWindow>, shared: &Arc<Shared>) {
    let Some(ui) = weak.upgrade() else { return };
    ANIM.with(|cell| {
        let mut cell = cell.borrow_mut();
        let Some(a) = cell.as_mut() else { return };
        if a.pending {
            return;
        }
        let (w, h) = logical_size(&ui);
        if w < 1.0 || h < 1.0 {
            return;
        }
        let light = ui.global::<Palette>().get_light();
        let stale = a.rendered.is_none_or(|(rw, rh, rl)| (rw - w).abs() >= 1.0 || (rh - h).abs() >= 1.0 || rl != light)
            || christmas::is_on() != ui.global::<Palette>().get_christmas()
            || (a.motion == Motion::Off && christmas::in_air());
        let moving = a.motion != Motion::Off && shared.window_visible.load(Ordering::Relaxed);
        if !moving && !stale {
            return;
        }
        let delay = if moving { (a.last_tick + a.interval()).saturating_duration_since(Instant::now()) } else { Duration::ZERO };
        a.pending = true;
        let (weak, shared) = (weak.clone(), shared.clone());
        slint::Timer::single_shot(delay, move || backdrop_tick(&weak, &shared));
    });
}

fn backdrop_tick(weak: &Weak<MainWindow>, shared: &Arc<Shared>) {
    let Some(ui) = weak.upgrade() else { return };
    ANIM.with(|cell| {
        let mut cell = cell.borrow_mut();
        let Some(a) = cell.as_mut() else { return };
        a.pending = false;
        let now = Instant::now();
        a.frames += 1;
        let window = now.duration_since(a.frames_since);
        if window >= Duration::from_secs(1) {
            let fps = if a.motion == Motion::Off { 0.0 } else { a.frames as f64 / window.as_secs_f64() };
            a.frames = 0;
            a.frames_since = now;
            // only while Settings is on screen (its page, or the left column of a wide window): no extra redraws elsewhere
            if ui.get_settings_shown() {
                ui.set_bg_fps(fps.round() as i32);
            }
        }
        // after a pause, continue where it stopped instead of jumping ahead
        let dt = now.duration_since(a.last_tick).min(Duration::from_millis(100));
        a.last_tick = now;
        if a.motion != Motion::Off && shared.window_visible.load(Ordering::Relaxed) {
            a.speed_current += (a.speed_target - a.speed_current) * 0.03;
            a.backdrop.advance(dt.as_secs_f64() * 1000.0 * a.speed_current);
        }
        if a.refresh_checked.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            a.refresh_checked = Some(now);
            if let Some(hz) = monitor_hz(&ui) {
                if (hz - a.refresh_hz).abs() > 0.5 {
                    a.refresh_hz = hz;
                    ui.set_refresh_hz(hz.round() as i32);
                }
            }
        }
        let (w, h) = logical_size(&ui);
        let light = ui.global::<Palette>().get_light();
        a.backdrop.set_light(light);
        christmas::apply(&ui);
        let christmas = ui.global::<Palette>().get_christmas();
        a.backdrop.set_christmas(christmas);
        if christmas {
            christmas::tick(&ui, dt.as_secs_f32().min(0.05), a.motion != Motion::Off, w, h);
        }
        let (plain, glass) = a.backdrop.render(w, h);
        a.rendered = Some((w, h, light));
        let look = ui.global::<Look>();
        look.set_backdrop(slint::Image::from_rgb8(plain));
        look.set_backdrop_glass(slint::Image::from_rgb8(glass));
        look.set_has_backdrop(true);
    });
}

// ── middle-button autoscroll (like browsers) ───────────────────────────────

#[derive(Default)]
struct AutoScroll {
    active: bool,
    /// Logical cursor position (always tracked).
    cursor: (f32, f32),
    anchor: (f32, f32),
    started: Option<Instant>,
    /// The cursor left the dead zone while the button was held: release stops ("hold" mode).
    moved_far: bool,
    last_tick: Option<Instant>,
    timer: Option<slint::Timer>,
}

const AUTOSCROLL_DEAD_ZONE: f32 = 10.0;

fn autoscroll_speed(dy: f32) -> f32 {
    let d = dy.abs() - AUTOSCROLL_DEAD_ZONE;
    if d <= 0.0 {
        return 0.0;
    }
    dy.signum() * (6.0 * d + 0.035 * d * d) // px/s
}

fn autoscroll_start(ui: &MainWindow, refresh_hz: f32) {
    let weak = ui.as_weak();
    AUTOSCROLL.with(|s| {
        let mut s = s.borrow_mut();
        s.active = true;
        s.anchor = s.cursor;
        s.started = Some(Instant::now());
        s.moved_far = false;
        s.last_tick = Some(Instant::now());
        ui.set_autoscroll_x(s.anchor.0);
        ui.set_autoscroll_y(s.anchor.1);
        ui.set_autoscroll_dir(0);
        ui.set_autoscroll(true);
        let timer = slint::Timer::default();
        let period = Duration::from_secs_f32(1.0 / refresh_hz.max(30.0));
        timer.start(slint::TimerMode::Repeated, period, move || {
            let Some(ui) = weak.upgrade() else { return };
            let step = AUTOSCROLL.with(|s| {
                let mut s = s.borrow_mut();
                let now = Instant::now();
                let dt = s.last_tick.map_or(0.0, |t| now.duration_since(t).as_secs_f32()).min(0.05);
                s.last_tick = Some(now);
                autoscroll_speed(s.cursor.1 - s.anchor.1) * dt
            });
            if step != 0.0 {
                ui.invoke_autoscroll_by(step);
            }
        });
        s.timer = Some(timer);
    });
}

fn autoscroll_stop(ui: &MainWindow) {
    AUTOSCROLL.with(|s| {
        let mut s = s.borrow_mut();
        s.active = false;
        s.timer = None;
    });
    ui.set_autoscroll(false);
}

/// Raw winit events, before Slint sees them: wheel (smooth scroll), middle-button
/// autoscroll (works over buttons too), and window visibility.
fn on_window_event(ui: &MainWindow, shared: &Arc<Shared>, w: &slint::Window, ev: &winit::event::WindowEvent) -> EventResult {
    use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent as E};
    let scale = w.scale_factor();
    let active = AUTOSCROLL.with(|s| s.borrow().active);
    match ev {
        E::CursorMoved { position, .. } => {
            let pos = (position.x as f32 / scale, position.y as f32 / scale);
            let dir = AUTOSCROLL.with(|s| {
                let mut s = s.borrow_mut();
                s.cursor = pos;
                let dy = pos.1 - s.anchor.1;
                if s.active && dy.abs() > AUTOSCROLL_DEAD_ZONE * 1.5 {
                    s.moved_far = true;
                }
                if dy.abs() <= AUTOSCROLL_DEAD_ZONE { 0 } else { dy.signum() as i32 }
            });
            if active {
                ui.set_autoscroll_dir(dir);
            }
            EventResult::Propagate
        }
        E::ModifiersChanged(mods) => {
            let held = if cfg!(target_os = "macos") { mods.state().super_key() } else { mods.state().control_key() };
            ZOOM_KEY.with(|z| z.set((held, 0.0)));
            CTRL_ALT.with(|c| c.set(mods.state().control_key() && mods.state().alt_key()));
            EventResult::Propagate
        }
        E::KeyboardInput { event, .. } if !active && windows::is_paste_link(event, CTRL_ALT.with(|c| c.get())) => {
            if let Err(msg) = open::open_clipboard_link(shared) {
                show_toast(ui, msg);
            }
            EventResult::PreventDefault
        }
        E::ScaleFactorChanged { .. } => {
            // the system scale changed (other monitor / display settings): Slint applies it, then the zoom goes on top
            let (weak, shared) = (ui.as_weak(), shared.clone());
            slint::Timer::single_shot(Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    apply_zoom(&ui, &shared);
                }
            });
            EventResult::Propagate
        }
        E::MouseWheel { delta, .. } if ZOOM_KEY.with(|z| z.get().0) => {
            let step = match delta {
                MouseScrollDelta::LineDelta(_, y) => y.signum() as i32,
                MouseScrollDelta::PixelDelta(p) => ZOOM_KEY.with(|z| {
                    let (held, acc) = z.get();
                    let acc = acc + p.y as f32;
                    let step = (acc / ZOOM_PIXELS_PER_STEP).trunc();
                    z.set((held, acc - step * ZOOM_PIXELS_PER_STEP));
                    step as i32
                }),
            };
            if step != 0 {
                zoom_step(ui, shared, step.signum());
            }
            EventResult::PreventDefault
        }
        E::MouseWheel { delta, .. } => {
            if active {
                autoscroll_stop(ui);
            }
            let (dy, smooth) = match delta {
                MouseScrollDelta::LineDelta(_, y) => (-y * WHEEL_STEP, true),
                // touchpads already deliver smooth pixel deltas
                MouseScrollDelta::PixelDelta(p) => (-(p.y as f32) / scale, false),
            };
            // Slint delivers the event to what is under the cursor: a nested box (queue list, textarea, raw JSON)
            // scrolls itself, everything else scrolls the page with this step (`scroll-event` in app.slint)
            ui.set_wheel_dy(dy);
            ui.set_wheel_smooth(smooth);
            EventResult::Propagate
        }
        E::MouseInput { state, button, .. } => {
            if active {
                match (state, button) {
                    (ElementState::Released, MouseButton::Middle) => {
                        let held = AUTOSCROLL.with(|s| {
                            let s = s.borrow();
                            s.moved_far || s.started.is_some_and(|t| t.elapsed() > Duration::from_millis(400))
                        });
                        if held {
                            autoscroll_stop(ui);
                        }
                    }
                    (ElementState::Pressed, _) => autoscroll_stop(ui),
                    _ => {}
                }
                return EventResult::PreventDefault;
            }
            if *button == MouseButton::Middle && *state == ElementState::Pressed {
                // like a browser: autoscroll the box under the cursor when it can scroll, otherwise the page. A zero
                // wheel event finds it (Slint delivers it to what is under the cursor, see `wheel-probe` in app.slint);
                // the press itself never reaches Slint, so no TouchArea is left holding a mouse grab
                let (x, y) = AUTOSCROLL.with(|s| s.borrow().cursor);
                ui.set_autoscroll_target(0);
                ui.set_wheel_probe(true);
                ui.window().dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                    position: slint::LogicalPosition::new(x, y),
                    delta_x: 0.0,
                    delta_y: 0.0,
                });
                ui.set_wheel_probe(false);
                if ui.get_autoscroll_target() != 0 || ui.get_can_scroll() {
                    let hz = ANIM.with(|a| a.borrow().as_ref().map_or(60.0, |a| a.refresh_hz));
                    autoscroll_start(ui, hz);
                    return EventResult::PreventDefault;
                }
            }
            EventResult::Propagate
        }
        E::KeyboardInput { event, .. } if active => {
            if event.state == ElementState::Pressed {
                autoscroll_stop(ui);
            }
            EventResult::PreventDefault
        }
        E::Focused(false) if active => {
            autoscroll_stop(ui);
            EventResult::Propagate
        }
        E::Focused(true) => {
            if shared.logged_in.load(Ordering::Relaxed) {
                shared.wake.notify_one();
            }
            // back from the system settings (Windows' "Set default"): show the router's new state
            if ui.get_settings_shown() {
                refresh_router(ui, shared);
            }
            EventResult::Propagate
        }
        // Wayland reports these for a window that was never shown (started in the tray) too
        E::Occluded(hidden) => {
            set_visible(ui, shared, !hidden && shared.main_shown.load(Ordering::Relaxed));
            EventResult::Propagate
        }
        // Windows reports minimizing as a 0x0 resize rather than `Occluded`
        E::Resized(size) => {
            set_visible(ui, shared, size.width > 0 && size.height > 0 && shared.main_shown.load(Ordering::Relaxed));
            // animations, timers and `changed` handlers keep running while the frame is dragged (Windows)
            modal_loop::attach(ui.window());
            // the first resize comes right after winit created the window (before that there is no system scale
            // to multiply); afterwards this is a no-op while the scale factor already matches. It lays the cards out
            // for Slint's window size, which is still the old one here (Slint takes the new size after this hook), so
            // it goes first and the new width's layout below has the last word.
            apply_zoom(ui, shared);
            let sf = ui.window().scale_factor();
            // the glass inside the cards lines up with the page background at this size right away (the `changed
            // width` handler would only run after Slint's next update step)
            let look = ui.global::<Look>();
            look.set_win_w(size.width as f32 / sf);
            look.set_win_h(size.height as f32 / sf);
            // the cards' places for the new width, before Slint lays out and draws the first frame at that size
            layout::apply(ui, size.width as f32 / sf);
            crate::debug::FRAME_WIDTH.with(|w| w.set(size.width as f32 / sf));
            EventResult::Propagate
        }
        // drag & drop of files / folders anywhere on the window (the web: on the drop zone)
        E::HoveredFile(_) => {
            ui.set_drop_hover(true);
            // the local zone lights up while the file is over it
            let timer = slint::Timer::default();
            let weak = ui.as_weak();
            timer.start(slint::TimerMode::Repeated, Duration::from_millis(60), move || {
                if let Some(ui) = weak.upgrade() {
                    ui.set_drop_local(over_local_zone(&ui));
                }
            });
            DRAG_TIMER.with(|t| *t.borrow_mut() = Some(timer));
            EventResult::Propagate
        }
        E::HoveredFileCancelled => {
            DRAG_TIMER.with(|t| *t.borrow_mut() = None);
            ui.set_drop_hover(false);
            ui.set_drop_local(false);
            EventResult::Propagate
        }
        E::DroppedFile(path) => {
            DRAG_TIMER.with(|t| *t.borrow_mut() = None);
            let local = over_local_zone(ui);
            ui.set_drop_hover(false);
            ui.set_drop_local(false);
            if local {
                open_local_file(ui, shared, path);
                return EventResult::Propagate;
            }
            if ui.get_mode() == 3 || ui.get_mode() == 2 {
                ui.set_mode(0);
            }
            upload_ui::add_paths(ui, vec![path.clone()]);
            EventResult::Propagate
        }
        _ => EventResult::Propagate,
    }
}

fn set_visible(ui: &MainWindow, shared: &Arc<Shared>, visible: bool) {
    let was = shared.window_visible.swap(visible, Ordering::Relaxed);
    if visible && !was {
        shared.wake.notify_one();
        upload_ui::start_render_timer(ui, shared);
        start_countdown(ui, shared);
    }
    if !visible && was {
        // hidden: no redraws at all (an upload keeps running in the background)
        upload_ui::stop_render_timer();
        COUNTDOWN.with(|c| *c.borrow_mut() = None);
    }
}

/// The recent list's countdowns tick once a second, only while the window is visible.
fn start_countdown(ui: &MainWindow, shared: &Arc<Shared>) {
    let timer = slint::Timer::default();
    let (weak, shared) = (ui.as_weak(), shared.clone());
    timer.start(slint::TimerMode::Repeated, Duration::from_secs(1), move || {
        if let Some(ui) = weak.upgrade() {
            christmas::apply_year(&ui);
        }
        // the Christmas theme starts and ends on time in a window that draws nothing else ("Background motion" Off)
        if let Some(ui) = weak.upgrade().filter(|ui| christmas::is_on() != ui.global::<Palette>().get_christmas()) {
            ui.window().request_redraw();
        }
        if shared.window_visible.load(Ordering::Relaxed) && shared.logged_in.load(Ordering::Relaxed) {
            push_recent(&shared, &weak);
        }
    });
    COUNTDOWN.with(|c| *c.borrow_mut() = Some(timer));
}

/// Debug builds only: `NATIVEFS_DEMO=1` shows the logged-in screen with fake data
/// (no server needed), `NATIVEFS_DEMO=0` the logged-out screen with fake status chips.
#[cfg(debug_assertions)]
fn apply_demo(ui: &MainWindow) {
    // `NATIVEFS_SCROLL=<px>` scrolls the page (screenshots of its lower parts without touching the mouse)
    if let Some(y) = crate::debug::var("NATIVEFS_SCROLL").and_then(|v| v.parse::<f32>().ok()) {
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(400), move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_scroll_to(y, false);
            }
        });
    }
    // `NATIVEFS_SNAPSHOT=<file.png>[,<ms>][;...]` saves what the main window shows as PNGs
    crate::debug::snapshots(ui, "NATIVEFS_SNAPSHOT");
    let Some(mode) = crate::debug::var("NATIVEFS_DEMO") else { return };
    let item = |id: &str, name: &str, cat: &str, sub: &str, expired: bool| RecentItem {
        id: id.into(),
        name: name.into(),
        category: cat.into(),
        sub_text: sub.into(),
        expired,
        link: format!("https://tvfs.tomasekvalla.cz/files/{cat}/{name}").into(),
        has_thumb: false,
        thumb: Default::default(),
        kind: if sub.contains("another device") { 2 } else if sub.contains("resume") { 1 } else { 0 },
        key: "k".into(),
        tool_link: if cat == "text" { "https://tvfs.tomasekvalla.cz/files/text/r.html".into() } else { "".into() },
        tool_kind: 1,
        // the demo shows the 1.2 additions too: stats, Keep max, REMOVED EARLY
        opens: if cat == "audio" { 12 } else if cat == "video" { 3 } else { 0 },
        plays: if cat == "audio" { 5 } else { 0 },
        removed_early: expired && cat == "image",
        keep_max: if cat == "video" { "Keep for the maximum length (30 days from the upload)".into() } else { "".into() },
        styled: Default::default(),
        open: false,
        child: false,
    };
    let batch = RecentItem { kind: 4, open: true, keep_max: "Keep the whole batch for the maximum length".into(), ..item("b", "Weekend trip", "batch", "3 files · 48.2 MB\nWill expire in 06:23:59:59", false) };
    let child = |i: RecentItem| RecentItem { child: true, ..i };
    ui.set_backend_online(true);
    ui.set_latency_text("23ms".into());
    ui.set_used_text("12.4 GB".into());
    ui.set_tier(3);
    ui.set_account_settings_ok(true);
    ui.set_global_stats_text("1,234 uploads, 56.7 GB uploaded and about 210.3 GB downloaded or played, 8,901 opens and 2,345 plays since Sep 1, 2026.".into());
    if mode != "0" {
        let items = vec![
            batch,
            child(item("b1", "beach.png", "image", "Will expire in 06:23:59:59", false)),
            child(item("b2", "waves.mp4", "video", "Will expire in 06:23:59:59", false)),
            child(item("b3", "plan.md", "text", "Will expire in 06:23:59:59", false)),
            item("1", "sample-video.mkv", "video", "Will expire in 06:23:59:59", false),
            item("2", "sample-track.flac", "audio", "Will expire in 02:04:00:00", false),
            item("3", "notes.md", "text", "Will expire in 00:23:12:05", false),
            item("5", "big-movie-file.mkv", "file", "30% uploaded — select the file again to resume (chunks expire in 00:22:59:59)", false),
            item("6", "holiday-4k.mov", "file", "42% uploaded from another device — will clear itself in 00:21:59:59", false),
            item("4", "wallpaper.png", "image", "Expired", true),
        ];
        ui.set_recent(ModelRc::new(VecModel::from(items)));
        ui.set_logged_in(true);
    }
    match crate::debug::var("NATIVEFS_PAGE").as_deref() {
        Some("settings") => ui.set_page(1),
        Some("check") => ui.set_page(2),
        _ => {}
    }
    // `NATIVEFS_UPLOAD_DEMO=<n>` shows the upload progress with n made-up files
    if let Some(n) = crate::debug::var("NATIVEFS_UPLOAD_DEMO").and_then(|v| v.parse::<usize>().ok()) {
        upload_ui::demo_progress(ui, n);
    }
    // `NATIVEFS_MODE=files|folders|create|text` opens that upload mode
    if let Some(m) = crate::debug::var("NATIVEFS_MODE") {
        if let Some(i) = ["files", "folders", "create", "text"].iter().position(|n| *n == m) {
            ui.set_mode(i as i32);
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("naTiVeFS {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "naTiVeFS {}: native client for TVFS\n\n\
             Usage: nativefs [options] [link or files]\n\n\
             A TVFS link opens in its viewer; files are added to the upload queue.\n\n\
             --local <file>  Open a file from this computer in its viewer\n\
             --upload        Upload the files that follow\n\
             --minimized     Start hidden in the tray\n\
             --quit          Quit the running app\n\
             --cleanup       Quit and remove this user's menus, autostart and browser registration\n\
             --version       Show the version\n\
             --help          Show this help",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    }
    // the installer: close a running copy before replacing its files
    if args.iter().any(|a| a == "--quit") {
        let _ = nativefs_ipc::send(&Message::Quit);
        return Ok(());
    }
    // the uninstaller: also remove what the app registered for this user
    if args.iter().any(|a| a == "--cleanup") {
        let _ = nativefs_ipc::send(&Message::Quit);
        shellmenu::uninstall();
        router::cleanup();
        notify::register(false);
        desktop_entry::remove();
        let _ = autostart::set(false);
        return Ok(());
    }
    let autostarted = args.iter().any(|a| a == autostart::ARG);
    crate::debug::mem_report();
    let mut start_minimized = args.iter().any(|a| a == "--minimized");
    // a TVFS link opens in the app; existing local paths are queued for upload (OS menus, "Open with")
    let url_arg = args.iter().filter(|a| !a.starts_with("--")).find(|a| parse_open_request(a).is_some()).cloned();
    // "Open locally in naTiVeFS" (file manager menu): `--local <path>`
    let local_arg = args
        .windows(2)
        .find(|w| w[0] == shellmenu::LOCAL_ARG)
        .map(|w| std::path::absolute(&w[1]).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| w[1].clone()));
    let upload_args: Vec<String> = args
        .iter()
        .filter(|a| !a.starts_with("--") && parse_open_request(a).is_none() && std::path::Path::new(a).exists())
        .filter(|a| local_arg.is_none() || args.windows(2).all(|w| !(w[0] == shellmenu::LOCAL_ARG && &w[1] == *a)))
        .map(|a| std::path::absolute(a).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| a.clone()))
        .collect();

    // Single instance: hand over to the running one and exit.
    let handover = match (&url_arg, start_minimized) {
        _ if local_arg.is_some() => Message::OpenLocal(local_arg.clone().unwrap_or_default()),
        _ if !upload_args.is_empty() => Message::Upload(upload_args.clone()),
        (Some(u), _) => Message::Open(u.clone()),
        (None, true) => Message::Ping,
        (None, false) if autostarted => Message::Ping,
        (None, false) => Message::Show,
    };
    if nativefs_ipc::send(&handover).is_ok() {
        return Ok(());
    }
    // Claim the instance right away; when another process started at the same moment won (several files from a file
    // manager menu), hand over to it as soon as it listens.
    let listener = match nativefs_ipc::listen() {
        Ok(l) => l,
        Err(_) => {
            for _ in 0..60 {
                std::thread::sleep(Duration::from_millis(100));
                if nativefs_ipc::send(&handover).is_ok() {
                    return Ok(());
                }
            }
            eprintln!("naTiVeFS: another instance holds the IPC socket but does not answer");
            return Ok(());
        }
    };

    // The winit backend is required (raw wheel / middle-button events, monitor refresh rate).
    slint::BackendSelector::new().backend_name("winit".into()).select()?;
    // Wayland takes the window icon from the desktop entry named by the app id (`desktop_entry`)
    if let Err(e) = slint::set_xdg_app_id(desktop_entry::APP_ID) {
        eprintln!("naTiVeFS: could not set the app id: {e}");
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("nativefs-io")
        .enable_all()
        .build()?;
    let handle = rt.handle().clone();

    let config = Config::load();
    // "Start with the computer" + "Start in the background": the autostart entry passes `--autostart`
    start_minimized |= autostarted && config.start_minimized;
    // keep `tvfs://` pointing at this installation; drop a router registration the user already left (off the UI thread)
    {
        let on = config.router_on;
        let menus = config.file_menus;
        std::thread::spawn(move || {
            desktop_entry::sync();
            router::tidy(on);
            shellmenu::sync(menus);
            // captures and generated files a closed or crashed app left behind
            for name in ["capture", "generated"] {
                tvfs_core::config::sweep_private_dir(name, Duration::from_secs(3 * 24 * 3600));
            }
        });
    }
    let client = Client::new()?;
    {
        // where TVFS lives now (new hosts are used from the next start; errors just keep the current address)
        let c = client.clone();
        handle.spawn(async move {
            if let Ok(true) = tvfs_core::hosts::refresh(&c).await {
                eprintln!("naTiVeFS: TVFS has a new address; it is used from the next start");
            }
        });
    }
    let data_dir = Config::data_dir().ok();
    let resume = match &data_dir {
        Some(d) => ResumeStore::open(d.join("upload-resume.json")),
        None => ResumeStore::in_memory(),
    };
    let history = match &data_dir {
        Some(d) => HistoryStore::open(d.join("upload-stats.json")),
        None => HistoryStore::in_memory(),
    };
    let local_path = data_dir.as_ref().map(|d| d.join("uploads-local.json"));
    let local = local_path
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<LocalData>(&t).ok())
        .unwrap_or_default();
    let shared = Arc::new(Shared {
        uploader: Uploader::new(client.clone(), Arc::new(resume), Arc::new(history)),
        client,
        rt: handle.clone(),
        recent: Mutex::new(RecentFiles::default()),
        config: Mutex::new(config.clone()),
        window_visible: AtomicBool::new(false),
        main_shown: AtomicBool::new(false),
        logged_in: AtomicBool::new(false),
        tray_ok: AtomicBool::new(false),
        wake: Notify::new(),
        thumbs: Mutex::new(HashMap::new()),
        thumb_px: AtomicU32::new(84),
        fetch_limit: Semaphore::new(4),
        tier: AtomicU8::new(0),
        config_at: Mutex::new(None),
        upload_cfg: Mutex::new(None),
        file_stats: Mutex::new(HashMap::new()),
        global_stats: Mutex::new(None),
        stats_at: Mutex::new(None),
        sync_pulled: AtomicBool::new(false),
        sync_pushed: Mutex::new(None),
        sync_server: Mutex::new(serde_json::Map::new()),
        active_run: Mutex::new(None),
        finished_ids: Mutex::new(Vec::new()),
        pending: Mutex::new(Vec::new()),
        local: Mutex::new(local),
        local_path,
        recent_expanded: AtomicBool::new(false),
        open_batches: Mutex::new(Default::default()),
    });

    let ui = MainWindow::new()?;
    layout::set_arrangement(prefs::load().cards);
    arrange_ui::setup(&ui);
    // debug builds: `NATIVEFS_ARRANGE=1` starts in Settings > Layout > Arrange cards (screenshots)
    if crate::debug::flag("NATIVEFS_ARRANGE") {
        layout::set_arranging(true);
        ui.set_arranging(true);
    }
    christmas::setup(&ui);
    layout::apply(&ui, ui.get_preferred_w());
    MAIN_UI.with(|m| *m.borrow_mut() = Some(ui.as_weak()));
    let weak = ui.as_weak();
    ui.global::<Palette>().set_light(config.light_theme);
    christmas::apply(&ui);
    let look = ui.global::<Look>();
    look.set_glass(config.glass);
    look.set_compact(prefs::load().compact);
    ui.set_text_side_on(!prefs::load().text_side_off);
    look.set_smooth_scroll(config.smooth_scroll);
    ui.set_motion(config.motion.index() as i32);
    ui.set_close_to_tray(config.close_to_tray);
    ui.set_router_offer(!config.router_offered && !config.router_on);
    if ui.get_router_offer() {
        // the offer names the browser that gets the other links
        refresh_router(&ui, &shared);
    }
    // debug builds: `NATIVEFS_UPDATE_OFFER=1` shows the restart offer (screenshots)
    ui.set_update_offer(crate::debug::flag("NATIVEFS_UPDATE_OFFER"));
    // debug builds: `NATIVEFS_NOTIFY_TEST=1` shows one "upload finished" notification at start
    if crate::debug::flag("NATIVEFS_NOTIFY_TEST") {
        notify::register(true);
        notify::uploads_done(1, 0, Some("notification-test.mp4"));
    }
    ui.set_file_menus(config.file_menus);
    ui.set_file_menus_available(cfg!(any(windows, target_os = "linux")));
    ui.set_autostart(autostart::enabled());
    ui.set_start_background(config.start_minimized);
    ui.set_browser_cmd(config.browser.clone().unwrap_or_default().into());
    ui.set_update_beta(config.update_channel == UpdateChannel::Beta);
    ui.set_update_auto(config.check_updates);
    ui.set_app_version(env!("CARGO_PKG_VERSION").into());
    ui.set_build_info(build_info().into());
    let libs: Vec<LibInfo> = about::LIBS
        .iter()
        .map(|(name, version, license, url)| LibInfo {
            name: (*name).into(),
            version: (*version).into(),
            license: (*license).into(),
            url: (*url).into(),
        })
        .collect();
    ui.set_libs(ModelRc::new(VecModel::from(libs)));

    ui.set_expiry_date_text(expiry_date_text(ui.get_expiry()).into());
    // TVFS settings card
    ui.set_users_only(config.tvfs_users_only);
    ui.set_access_users(config.tvfs_users_only);
    ui.set_notify_done(config.notify_done);
    ui.set_settings_sync(config.settings_sync);
    if config.notify_done {
        notify::register(true); // keeps the Windows toast identity and its icon current
    }
    ui.set_chunk_auto(config.chunk_auto);
    ui.set_chunk_count_text(config.chunk_count.to_string().into());
    ui.set_chunk_size_text(config.chunk_size_mb.to_string().into());
    ui.set_chunk_auto_text(CHUNK_AUTO_START_TEXT.into());
    ui.set_auto_copy(match config.auto_copy {
        tvfs_core::config::AutoCopy::Off => 0,
        tvfs_core::config::AutoCopy::Normal => 1,
        tvfs_core::config::AutoCopy::Styled => 2,
    });
    ui.set_prefer_tool(config.auto_copy_prefer_tool);
    ui.set_image_styled(config.auto_copy_image_styled);
    if !upload_args.is_empty() {
        upload_ui::add_paths(&ui, upload_args.iter().map(PathBuf::from).collect());
    }
    #[cfg(debug_assertions)]
    apply_demo(&ui);
    // debug builds: `NATIVEFS_WINDOW_POS=x,y` opens the window at that screen position (tests away from the screen someone works on)
    #[cfg(debug_assertions)]
    if let Some((x, y)) = crate::debug::var("NATIVEFS_WINDOW_POS").and_then(|v| {
        let (x, y) = v.split_once(',')?;
        Some((x.trim().parse::<i32>().ok()?, y.trim().parse::<i32>().ok()?))
    }) {
        ui.window().set_position(slint::PhysicalPosition::new(x, y));
    }

    // ── callbacks ───────────────────────────────────────────────────────────
    {
        let (shared, weak, handle) = (shared.clone(), weak.clone(), handle.clone());
        ui.on_login(move |user, pass| {
            let remember = true;
            let (shared, weak) = (shared.clone(), weak.clone());
            let (user, pass) = (user.to_string(), pass.to_string());
            on_ui(&weak, |ui| {
                ui.set_busy(true);
                ui.set_error_text("".into());
            });
            handle.spawn(async move {
                match shared.client.login(&user, &pass, remember).await {
                    Ok(_) => {
                        if remember {
                            if let Some(token) = shared.client.session_token() {
                                let s = StoredSession { username: user.clone(), token };
                                let _ = tokio::task::spawn_blocking(move || session::save(&s)).await;
                            }
                        } else {
                            let _ = tokio::task::spawn_blocking(session::clear).await;
                        }
                        if let Err(e) = enter_app(&shared, &weak).await {
                            show_login(&weak, &shared, e.to_string());
                        }
                    }
                    Err(e) => show_login(&weak, &shared, e.to_string()),
                }
            });
        });
    }
    {
        let (shared, weak, handle) = (shared.clone(), weak.clone(), handle.clone());
        ui.on_logout(move || {
            let (shared, weak) = (shared.clone(), weak.clone());
            handle.spawn(async move {
                let _ = shared.client.logout().await;
                let _ = tokio::task::spawn_blocking(session::clear).await;
                *shared.recent.lock().unwrap() = RecentFiles::default();
                shared.thumbs.lock().unwrap().clear();
                push_recent(&shared, &weak);
                show_login(&weak, &shared, String::new());
            });
        });
    }
    {
        let shared = shared.clone();
        ui.on_open_link(move |url| open_external(url.as_str(), &shared.config.lock().unwrap()));
    }
    ui.on_copy_link(|link| copy_to_clipboard(link.as_str()));
    ui.on_copy_styled(|name, link| copy_to_clipboard(&format!("[{name}]({link})")));
    {
        let weak = weak.clone();
        ui.on_pick_expiry(move |i| {
            if let Some(ui) = weak.upgrade() {
                expiry_ui::pick(&ui, i);
            }
        });
    }
    {
        let (shared, weak, handle) = (shared.clone(), weak.clone(), handle.clone());
        ui.on_delete_file(move |id| delete_recent(&shared, &weak, &handle, id.to_string()));
    }
    {
        let (shared, handle) = (shared.clone(), handle.clone());
        ui.on_expired_months_changed(move |m| {
            let shared = shared.clone();
            handle.spawn(async move {
                let _ = shared.client.set_expired_page_months(m.max(0) as u32).await;
            });
        });
    }
    {
        // "Keep for the maximum length": the server extends the file as far as the rules allow
        let (shared, weak, handle) = (shared.clone(), weak.clone(), handle.clone());
        ui.on_keep_max_file(move |id| {
            let (shared, weak, id) = (shared.clone(), weak.clone(), id.to_string());
            handle.spawn(async move {
                if let Some(batch) = id.strip_prefix("batch:") {
                    if let Ok(new) = shared.client.keep_max_batch(batch).await {
                        let new: HashMap<String, i64> = new.into_iter().collect();
                        for f in shared.recent.lock().unwrap().files.iter_mut() {
                            if let Some(exp) = new.get(&f.id) {
                                f.expires_at = Some(*exp);
                            }
                        }
                        push_recent(&shared, &weak);
                    }
                    return;
                }
                if let Ok(Some(exp)) = shared.client.keep_max(&id).await {
                    if let Some(f) = shared.recent.lock().unwrap().files.iter_mut().find(|f| f.id == id) {
                        f.expires_at = Some(exp);
                    }
                    push_recent(&shared, &weak);
                }
            });
        });
    }
    {
        let (shared, weak, handle) = (shared.clone(), weak.clone(), handle.clone());
        ui.on_confirm_answer(move |kind, id, yes| {
            let id = id.to_string();
            match kind {
                1 if yes => delete_recent(&shared, &weak, &handle, id),
                // an expired file: remove its "this file has expired" page and the list item (all devices)
                4 if yes => {
                    shared.recent.lock().unwrap().files.retain(|f| f.id != id);
                    push_recent(&shared, &weak);
                    let shared = shared.clone();
                    handle.spawn(async move {
                        let _ = shared.client.delete_expired_page(&id).await;
                    });
                }
                2 if yes => {
                    // a local resume key looks like "size|mtime"; anything else is another device's upload id
                    let upload_id = if id.contains('|') {
                        let rec = shared.uploader.resume_store().get(&id, now_ms());
                        shared.uploader.resume_store().remove(&id);
                        rec.and_then(|r| r.upload_id)
                    } else {
                        shared.pending.lock().unwrap().retain(|p| p.upload_id != id);
                        Some(id)
                    };
                    push_recent(&shared, &weak);
                    if let Some(uid) = upload_id {
                        let (shared, weak) = (shared.clone(), weak.clone());
                        handle.spawn(async move {
                            let _ = shared.client.delete_upload_chunks(&uid).await;
                            push_recent(&shared, &weak);
                        });
                    }
                }
                // a whole batch: its files, its page and what already expired
                5 if yes => {
                    let (shared, weak) = (shared.clone(), weak.clone());
                    handle.spawn(async move {
                        match shared.client.delete_batch(&id).await {
                            Ok(()) => {
                                shared.recent.lock().unwrap().files.retain(|f| f.batch_id.as_deref() != Some(id.as_str()));
                                push_recent(&shared, &weak);
                            }
                            Err(e) => on_ui(&weak, move |ui| show_toast(ui, &format!("The batch could not be deleted: {e}"))),
                        }
                    });
                }
                3 => {
                    if let Some(ui) = weak.upgrade() {
                        upload_ui::cancel_answer(&ui, yes);
                    }
                }
                _ => {}
            }
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_forget_unfinished(move |key| {
            shared.uploader.resume_store().remove(&key);
            push_recent(&shared, &weak);
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_recent_toggle_more(move || {
            let v = !shared.recent_expanded.load(Ordering::Relaxed);
            shared.recent_expanded.store(v, Ordering::Relaxed);
            push_recent(&shared, &weak);
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_recent_open(move |item| {
            let Some(ui) = weak.upgrade() else { return };
            match item.kind {
                // NOT FINISHED: native extra, the file is still where it was, so queue it again (it resumes)
                1 => {
                    let rec = shared.uploader.resume_store().get(&item.key, now_ms());
                    if let Some(path) = rec.and_then(|r| r.path).filter(|p| p.is_file()) {
                        ui.set_mode(0);
                        upload_ui::add_paths(&ui, vec![path]);
                    }
                }
                2 => {}
                // a batch opens and closes in place
                4 => {
                    let mut open = shared.open_batches.lock().unwrap();
                    if !open.remove(item.key.as_str()) {
                        open.insert(item.key.to_string());
                    }
                    drop(open);
                    push_recent(&shared, &weak);
                }
                // the file itself in the native viewer (reader / player pages resolve to the same file)
                _ => {
                    let url = if item.link.is_empty() { item.tool_link.to_string() } else { item.link.to_string() };
                    open::open_or_browse(&shared, &url);
                }
            }
        });
    }
    {
        let weak = weak.clone();
        ui.on_copy_recent(move |id, text, kind| {
            copy_to_clipboard(&text);
            let Some(ui) = weak.upgrade() else { return };
            ui.set_recent_copied_id(id.clone());
            ui.set_recent_copied_kind(kind);
            let weak = weak.clone();
            slint::Timer::single_shot(Duration::from_millis(1200), move || {
                if let Some(ui) = weak.upgrade() {
                    if ui.get_recent_copied_id() == id && ui.get_recent_copied_kind() == kind {
                        ui.set_recent_copied_id("".into());
                    }
                }
            });
        });
    }
    // ── upload ──────────────────────────────────────────────────────────────
    {
        let weak = weak.clone();
        ui.on_pick_files(move || {
            if let Some(ui) = weak.upgrade() {
                upload_ui::pick(&ui, ui.get_mode() == 1, None);
            }
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_pick_local(move || {
            let Some(ui) = weak.upgrade() else { return };
            let build = |d: rfd::AsyncFileDialog| d.set_title("Open locally").add_filter("Audio, video, text and images", &tvfs_core::content::viewer_extensions());
            // from the tray the main window may be hidden: then the dialog has no parent (and the window stays unmade)
            let dialog = if ui.window().is_visible() {
                ui.window().with_winit_window(|w| build(rfd::AsyncFileDialog::new().set_parent(w))).unwrap_or_else(|| build(rfd::AsyncFileDialog::new()))
            } else {
                build(rfd::AsyncFileDialog::new())
            };
            let (shared, weak) = (shared.clone(), weak.clone());
            let _ = slint::spawn_local(async move {
                let Some(file) = dialog.pick_file().await else { return };
                if let (Some(ui), Err(msg)) = (weak.upgrade(), open::open_local(&shared, file.path())) {
                    show_toast(&ui, msg);
                }
            });
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_capture(move |i| {
            let Some(ui) = weak.upgrade() else { return };
            match i {
                // the device camera (Windows: Media Foundation, Linux: V4L2 + ffmpeg)
                0 | 1 if cfg!(any(windows, target_os = "linux")) => camera_ui::open(&shared, &ui, i == 1),
                // elsewhere what a desktop browser does for the web's capture inputs: a file picker
                0 => upload_ui::pick(&ui, false, Some(("Images", &["jpg", "jpeg", "png", "gif", "webp", "heic", "avif", "bmp"]))),
                1 => upload_ui::pick(&ui, false, Some(("Videos", &["mp4", "mov", "mkv", "webm", "avi", "m4v"]))),
                _ => voice::open(&ui, &shared),
            }
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_voice(move |what| {
            if let Some(ui) = weak.upgrade() {
                voice::action(&ui, &shared, what);
            }
        });
    }
    {
        let shared = shared.clone();
        ui.on_voice_format_picked(move |i| voice::format_picked(&shared, i));
    }
    {
        let weak = weak.clone();
        ui.on_voice_input_changed(move |level, auto| {
            if let Some(ui) = weak.upgrade() {
                voice::input_changed(&ui, level, auto);
            }
        });
    }
    {
        let weak = weak.clone();
        ui.on_voice_seek(move |at| {
            if let Some(ui) = weak.upgrade() {
                voice::seek(&ui, at);
            }
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_voice_mic_picked(move |id| {
            if let Some(ui) = weak.upgrade() {
                voice::mic_picked(&ui, &shared, &id);
            }
        });
    }
    {
        let weak = weak.clone();
        ui.on_queue_rename(move |i, t| {
            if let Some(ui) = weak.upgrade() {
                upload_ui::queue_rename(&ui, i.max(0) as usize, &t);
            }
        });
    }
    {
        let weak = weak.clone();
        ui.on_queue_ai({
            let weak = weak.clone();
            move |i, level| {
                if let Some(ui) = weak.upgrade() {
                    upload_ui::queue_ai(&ui, i.max(0) as usize, level);
                }
            }
        });
        ui.on_queue_voice(move |i, on| {
            if let Some(ui) = weak.upgrade() {
                upload_ui::queue_voice(&ui, i.max(0) as usize, on);
            }
        });
    }
    {
        let weak = weak.clone();
        ui.on_queue_anon(move |i| {
            if let Some(ui) = weak.upgrade() {
                upload_ui::queue_anon(&ui, i.max(0) as usize);
            }
        });
    }
    {
        let weak = weak.clone();
        ui.on_queue_remove(move |i| {
            if let Some(ui) = weak.upgrade() {
                upload_ui::queue_remove(&ui, i.max(0) as usize);
            }
        });
    }
    {
        let weak = weak.clone();
        ui.on_queue_clear(move || {
            if let Some(ui) = weak.upgrade() {
                upload_ui::queue_clear(&ui);
            }
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_start_upload(move || {
            if let Some(ui) = weak.upgrade() {
                upload_ui::start_upload(&ui, &shared);
            }
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_pf_fold(move |fold| {
            if let Some(ui) = weak.upgrade() {
                upload_ui::fold_clicked(&ui, &shared, fold);
            }
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_retry_answer(move |retry| {
            if let Some(ui) = weak.upgrade() {
                upload_ui::retry_answer(&ui, &shared, retry);
            }
        });
    }
    {
        let weak = weak.clone();
        ui.on_cancel_clicked(move |shift| {
            if let Some(ui) = weak.upgrade() {
                upload_ui::cancel_clicked(&ui, shift);
            }
        });
    }
    {
        let weak = weak.clone();
        ui.on_stats_dismiss(move || {
            if let Some(ui) = weak.upgrade() {
                upload_ui::hide_stats(&ui);
            }
        });
    }
    {
        let weak = weak.clone();
        ui.on_copy_result(move |i| {
            if let Some(ui) = weak.upgrade() {
                upload_ui::copy_result(&ui, i);
            }
        });
    }
    {
        let shared = shared.clone();
        ui.on_open_result(move |url| open::open_or_browse(&shared, &url));
    }
    {
        let weak = weak.clone();
        ui.on_copy_batch(move |row, text, kind| {
            if let Some(ui) = weak.upgrade() {
                upload_ui::copy_batch(&ui, row, &text, kind);
            }
        });
    }
    {
        let weak = weak.clone();
        ui.on_text_edited(move |t| {
            if let Some(ui) = weak.upgrade() {
                upload_ui::text_edited(&ui, &t);
            }
        });
    }
    {
        let weak = weak.clone();
        ui.on_text_mode_pick(move |md| {
            if let Some(ui) = weak.upgrade() {
                upload_ui::text_mode_pick(&ui, md);
            }
        });
    }
    // the AI level lives in the UI property (read when the text is added); picking by hand ends a running blink
    {
        let weak = weak.clone();
        ui.on_text_ai_pick(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.set_text_ai_flash(false);
            }
        });
    }
    {
        let weak = weak.clone();
        ui.on_add_text(move || {
            if let Some(ui) = weak.upgrade() {
                upload_ui::add_text(&ui);
            }
        });
    }
    {
        let weak = weak.clone();
        ui.on_paste_files(move || {
            if let Some(ui) = weak.upgrade() {
                upload_ui::paste(&ui);
            }
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_check_probe(move |url| {
            if let Some(ui) = weak.upgrade() {
                check_ui::probe_clicked(&ui, &shared, &url);
            }
        });
    }
    {
        let weak = weak.clone();
        ui.on_check_opened(move || {
            if let Some(ui) = weak.upgrade() {
                check_ui::opened(&ui);
            }
        });
    }
    {
        let weak = weak.clone();
        ui.on_check_paste(move || {
            if let Some(ui) = weak.upgrade() {
                check_ui::paste(&ui);
            }
        });
    }
    {
        let shared = shared.clone();
        ui.on_users_only_changed(move |on| {
            let mut cfg = shared.config.lock().unwrap();
            cfg.tvfs_users_only = on;
            let _ = cfg.save();
        });
    }
    {
        // turning sync on makes this device the copy the others get (as on the web)
        let shared = shared.clone();
        ui.on_settings_sync_changed(move |on| {
            {
                let mut cfg = shared.config.lock().unwrap();
                cfg.settings_sync = on;
                let _ = cfg.save();
            }
            shared.sync_pulled.store(on, Ordering::Relaxed);
            *shared.sync_pushed.lock().unwrap() = None;
            shared.wake.notify_one();
        });
    }
    {
        let shared = shared.clone();
        ui.on_notify_done_changed(move |on| {
            let mut cfg = shared.config.lock().unwrap();
            cfg.notify_done = on;
            let _ = cfg.save();
            notify::register(on);
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_chunk_mode_changed(move |auto| {
            if let Some(ui) = weak.upgrade() {
                upload_ui::chunk_mode_changed(&ui, &shared, auto);
            }
        });
    }
    {
        let weak = weak.clone();
        ui.on_chunk_inputs_edited(move || {
            if let Some(ui) = weak.upgrade() {
                upload_ui::chunk_inputs_edited(&ui);
            }
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_chunk_inputs_commit(move || {
            if let Some(ui) = weak.upgrade() {
                upload_ui::chunk_inputs_commit(&ui, &shared);
            }
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_auto_copy_changed(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = shared.config.lock().unwrap();
            cfg.auto_copy = match ui.get_auto_copy() {
                0 => tvfs_core::config::AutoCopy::Off,
                1 => tvfs_core::config::AutoCopy::Normal,
                _ => tvfs_core::config::AutoCopy::Styled,
            };
            cfg.auto_copy_prefer_tool = ui.get_prefer_tool();
            cfg.auto_copy_image_styled = ui.get_image_styled();
            let _ = cfg.save();
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_zoom_step(move |dir| {
            if let Some(ui) = weak.upgrade() {
                zoom_step(&ui, &shared, dir);
            }
        });
    }
    {
        let shared = shared.clone();
        ui.on_viewer_zoom_reset(move |i| {
            match i {
                0 => reader_ui::reset_zoom(&shared),
                1 => windows::reset_zoom(&shared, |c| &mut c.audio_zoom),
                _ => windows::reset_zoom(&shared, |c| &mut c.player_zoom),
            }
            refresh_viewer_zooms(&shared);
        });
    }
    refresh_viewer_zooms(&shared);
    {
        let shared = shared.clone();
        ui.on_theme_changed(move |light| {
            let mut cfg = shared.config.lock().unwrap();
            cfg.light_theme = light;
            if let Err(e) = cfg.save() {
                eprintln!("naTiVeFS: could not save theme: {e}");
            }
        });
    }
    servers_ui::install(&ui, &shared);
    // debug builds: `NATIVEFS_UPLOAD_FILES=<path>;<path>...` queues these files and starts the upload a few
    // seconds later (once the login is known): the real upload flow without the system file dialog
    if let Some(list) = crate::debug::var("NATIVEFS_UPLOAD_FILES") {
        let paths: Vec<PathBuf> = list.split(';').filter(|p| !p.is_empty()).map(PathBuf::from).collect();
        upload_ui::add_paths(&ui, paths);
        let (weak, shared) = (ui.as_weak(), shared.clone());
        slint::Timer::single_shot(Duration::from_secs(4), move || {
            if let Some(ui) = weak.upgrade() {
                upload_ui::start_upload(&ui, &shared);
            }
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_copy_ai_help(move || {
            copy_to_clipboard(tvfs_core::ai_help::AI_AGENT_HELP);
            if let Some(ui) = weak.upgrade() {
                show_toast(&ui, "Copied: paste it into your AI agent");
            }
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_save_settings(move |close_to_tray, browser| {
            let mut cfg = shared.config.lock().unwrap();
            cfg.close_to_tray = close_to_tray;
            let browser = browser.trim().to_owned();
            cfg.browser = if browser.is_empty() { None } else { Some(browser) };
            if let Err(e) = cfg.save() {
                eprintln!("naTiVeFS: could not save settings: {e}");
            }
            drop(cfg);
            if let Some(ui) = weak.upgrade() {
                refresh_router(&ui, &shared);
            }
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_file_menus_changed(move |on| {
            let Some(ui) = weak.upgrade() else { return };
            let result = if on { shellmenu::install() } else { shellmenu::uninstall(); Ok(()) };
            if let Err(e) = &result {
                eprintln!("naTiVeFS: file manager menus: {e}");
                show_toast(&ui, "Could not change the file manager menu.");
            }
            ui.set_file_menus(on && result.is_ok());
            let mut cfg = shared.config.lock().unwrap();
            cfg.file_menus = on && result.is_ok();
            if let Err(e) = cfg.save() {
                eprintln!("naTiVeFS: could not save settings: {e}");
            }
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_router_toggle(move |on| {
            if let Some(ui) = weak.upgrade() {
                router_switch(&ui, &shared, on);
            }
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_settings_opened(move || {
            if let Some(ui) = weak.upgrade() {
                refresh_router(&ui, &shared);
            }
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_pick_browser(move |i| {
            let Some(ui) = weak.upgrade() else { return };
            let cmd = BROWSERS.with(|b| if i >= 0 { b.borrow().get(i as usize).map(|b| b.command.clone()) } else { None });
            {
                let mut cfg = shared.config.lock().unwrap();
                cfg.browser = cmd.clone();
                if let Err(e) = cfg.save() {
                    eprintln!("naTiVeFS: could not save settings: {e}");
                }
            }
            ui.set_browser_cmd(cmd.unwrap_or_default().into());
            refresh_router(&ui, &shared);
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_router_offer_answer(move |yes| {
            let Some(ui) = weak.upgrade() else { return };
            ui.set_router_offer(false);
            {
                let mut cfg = shared.config.lock().unwrap();
                cfg.router_offered = true;
                if let Err(e) = cfg.save() {
                    eprintln!("naTiVeFS: could not save settings: {e}");
                }
            }
            if yes {
                router_switch(&ui, &shared, true);
            }
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_startup_changed(move |on, background| {
            let Some(ui) = weak.upgrade() else { return };
            if let Err(e) = autostart::set(on) {
                eprintln!("naTiVeFS: autostart: {e}");
                show_toast(&ui, "Could not change the start with the computer.");
            }
            ui.set_autostart(autostart::enabled());
            ui.set_start_background(background);
            let mut cfg = shared.config.lock().unwrap();
            cfg.start_minimized = background;
            if let Err(e) = cfg.save() {
                eprintln!("naTiVeFS: could not save settings: {e}");
            }
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_text_side_toggled({
            let weak = weak.clone();
            move || {
                let Some(ui) = weak.upgrade() else { return };
                let off = !ui.get_text_side_on();
                prefs::update(|p| p.text_side_off = off);
            }
        });
        ui.on_text_side_changed({
            let weak = weak.clone();
            move || {
                let Some(ui) = weak.upgrade() else { return };
                layout::apply(&ui, logical_size(&ui).0);
            }
        });
        ui.on_appearance_changed(move || {
            let Some(ui) = weak.upgrade() else { return };
            let look = ui.global::<Look>();
            let compact = look.get_compact();
            prefs::update(|p| p.compact = compact);
            let motion = Motion::from_index(ui.get_motion().max(0) as usize);
            {
                let mut cfg = shared.config.lock().unwrap();
                cfg.glass = look.get_glass();
                cfg.smooth_scroll = look.get_smooth_scroll();
                cfg.motion = motion;
                if let Err(e) = cfg.save() {
                    eprintln!("naTiVeFS: could not save appearance: {e}");
                }
            }
            ANIM.with(|a| {
                if let Some(a) = a.borrow_mut().as_mut() {
                    a.motion = motion;
                }
            });
            ui.window().request_redraw();
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_update_prefs_changed(move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut cfg = shared.config.lock().unwrap();
            cfg.update_channel = if ui.get_update_beta() { UpdateChannel::Beta } else { UpdateChannel::Stable };
            cfg.check_updates = ui.get_update_auto();
            if let Err(e) = cfg.save() {
                eprintln!("naTiVeFS: could not save update settings: {e}");
            }
        });
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_check_updates(move || check_updates(&shared, &weak, UpdateCheck::Manual));
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.on_install_update(move || install_update(&shared, &weak, false));
    }
    {
        let shared = shared.clone();
        let weak = ui.as_weak();
        ui.window().on_close_requested(move || {
            if let Some(ui) = weak.upgrade() {
                save_geometry(&ui);
            }
            shared.window_visible.store(false, Ordering::Relaxed);
            shared.main_shown.store(false, Ordering::Relaxed);
            let keep_running = shared.config.lock().unwrap().close_to_tray && shared.tray_ok.load(Ordering::Relaxed);
            // viewers (a video playing, a reader) stay open; the app quits with the last window
            if !keep_running && windows::live() == 0 {
                let _ = slint::quit_event_loop();
            }
            if let Some(ui) = weak.upgrade() {
                release_main_window(&ui);
                return slint::CloseRequestResponse::KeepWindowShown;
            }
            slint::CloseRequestResponse::HideWindow
        });
    }
    {
        let shared = shared.clone();
        windows::on_last_closed(move || quit_if_idle(&shared));
    }

    // ── animated background + raw input ────────────────────────────────────
    ANIM.with(|a| {
        let seed = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(7);
        *a.borrow_mut() = Some(Anim {
            backdrop: bg::Backdrop::new(config.light_theme, seed),
            motion: config.motion,
            last_tick: Instant::now(),
            pending: false,
            rendered: None,
            refresh_hz: 60.0,
            refresh_checked: None,
            frames: 0,
            frames_since: Instant::now(),
            speed_target: 1.0,
            speed_current: 1.0,
        });
    });
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.window().set_rendering_notifier(move |state, _| {
            crate::debug::frame_tick(&state);
            if let slint::RenderingState::AfterRendering = state {
                schedule_backdrop(&weak, &shared);
            }
        })?;
    }
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        ui.window().on_winit_window_event(move |w, ev| match weak.upgrade() {
            Some(ui) => on_window_event(&ui, &shared, w, ev),
            None => EventResult::Propagate,
        });
    }

    // ── IPC (second launches, link router, OS menus) ───────────────────────
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        let _ipc = nativefs_ipc::serve(listener, move |msg, reply| {
            let shared = shared.clone();
            // the answer goes out only after the UI thread handled it, so the link router can tell a stuck app
            on_ui(&weak, move |ui| {
                handle_ipc(ui, &shared, msg);
                reply.ok();
            });
        });
    }

    // ── macOS: a click on the app while it runs hidden shows the main window ────
    #[cfg(target_os = "macos")]
    {
        let shared = shared.clone();
        slint::Timer::single_shot(Duration::ZERO, move || {
            macos_reopen::install(move || {
                let shared = shared.clone();
                let _ = slint::invoke_from_event_loop(move || show_main(&shared));
            });
        });
    }

    // ── tray: created inside the event loop (required on macOS/Windows) ────
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        slint::Timer::single_shot(Duration::ZERO, move || {
            let on_tray: tray::Callback = {
                let (shared, weak) = (shared.clone(), weak.clone());
                Arc::new(move |a| {
                    let shared = shared.clone();
                    on_ui(&weak, move |ui| tray_action(ui, &shared, a));
                })
            };
            let guard = tray::start(on_tray);
            shared.tray_ok.store(guard.is_some(), Ordering::Relaxed);
            let has_tray = guard.is_some();
            TRAY.with(|t| *t.borrow_mut() = guard);
            if let Some(ui) = weak.upgrade() {
                ui.set_tray_enabled(has_tray);
                // debug builds: `NATIVEFS_STARTUP=<autostart 0|1>,<background 0|1>` sets the startup toggles like a
                // click; `NATIVEFS_TRAY=<action>[,<action>...]` runs tray menu actions one second apart
                #[cfg(debug_assertions)]
                if let Some((a, b)) = crate::debug::var("NATIVEFS_STARTUP").and_then(|v| v.split_once(',').map(|(a, b)| (a == "1", b == "1"))) {
                    ui.invoke_startup_changed(a, b);
                }
                // `NATIVEFS_ROUTER=0|1` switches the link router like the settings toggle
                #[cfg(debug_assertions)]
                if let Some(v) = crate::debug::var("NATIVEFS_ROUTER") {
                    ui.invoke_router_toggle(v == "1");
                }
                #[cfg(debug_assertions)]
                for (n, name) in crate::debug::var("NATIVEFS_TRAY").unwrap_or_default().split(',').filter(|s| !s.is_empty()).enumerate() {
                    use tray::Action::*;
                    let a = match name {
                        "show" => Show, "play" => PlayPause, "stop" => Stop, "local" => OpenLocal, "upload" => Upload,
                        "clip" => ClipboardLink, "voice" => VoiceNote, "settings" => Settings, "quit" => Quit,
                        _ => continue,
                    };
                    let (weak, shared) = (weak.clone(), shared.clone());
                    slint::Timer::single_shot(Duration::from_millis(1500 + 1000 * n as u64), move || {
                        if let Some(ui) = weak.upgrade() {
                            tray_action(&ui, &shared, a);
                        }
                    });
                }
                // `NATIVEFS_MAIN_SCRIPT=close:<ms>;show:<ms>;...` closes the main window (to the tray) / opens it at
                // those times (memory measurements of the tray state); `arrange-*` steps drive Settings > Arrange cards
                #[cfg(debug_assertions)]
                for step in crate::debug::var("NATIVEFS_MAIN_SCRIPT").unwrap_or_default().split(';') {
                    let Some((what, ms)) = step.split_once(':') else { continue };
                    let Ok(ms) = ms.trim().parse::<u64>() else { continue };
                    let (what, weak, shared) = (what.trim().to_owned(), weak.clone(), shared.clone());
                    slint::Timer::single_shot(Duration::from_millis(ms), move || {
                        let Some(ui) = weak.upgrade() else { return };
                        match what.as_str() {
                            "close" => ui.window().dispatch_event(slint::platform::WindowEvent::CloseRequested),
                            "show" => show_window(&ui, &shared),
                            "arrange-done" => ui.invoke_arrange_done(),
                            // `arrange-step-<card>-<arrow>` / `arrange-drag-<card>-<x>-<y>`: the editor without a mouse
                            w => {
                                let n: Vec<i32> = w.split('-').filter_map(|p| p.parse().ok()).collect();
                                match (w.starts_with("arrange-step-"), w.starts_with("arrange-drag-"), n.as_slice()) {
                                    (true, _, [c, a]) => ui.invoke_arrange_step(*c, *a),
                                    (_, true, [c, x, y]) => ui.invoke_arrange_drag(*c, *x as f32, *y as f32, 400.0, 300.0),
                                    _ => {}
                                }
                            }
                        }
                    });
                }
            }
            // debug builds: `NATIVEFS_CAMERA=photo|video` opens the camera window (tests without clicking)
            #[cfg(debug_assertions)]
            if let Some(kind) = crate::debug::var("NATIVEFS_CAMERA") {
                if let Some(ui) = weak.upgrade() {
                    camera_ui::open(&shared, &ui, kind == "video");
                }
            }
            // debug builds: `NATIVEFS_LOCAL_FILE=<path>` (or the older `NATIVEFS_AUDIO_FILE`) opens a local file like the
            // "Use TVFS tools locally" card
            #[cfg(debug_assertions)]
            // (several paths separated by `;` open one after another)
            if let Some(paths) = crate::debug::var("NATIVEFS_LOCAL_FILE").or_else(|| crate::debug::var("NATIVEFS_AUDIO_FILE")).filter(|p| !p.is_empty()) {
                for path in paths.split(';').filter(|p| !p.is_empty()) {
                    if let Err(msg) = open::open_local(&shared, std::path::Path::new(path)) {
                        eprintln!("NATIVEFS_LOCAL_FILE: {msg}");
                    }
                }
            }
            // debug builds: `NATIVEFS_VOICE=<seconds>` opens the voice recorder in Create mode, records that long, then
            // uses the recording (it lands in the upload queue; nothing is uploaded) - screenshots without clicking
            #[cfg(debug_assertions)]
            // (`NATIVEFS_VOICE=<seconds>,listen` plays it back instead of using it)
            if let Some(secs) = crate::debug::var("NATIVEFS_VOICE").and_then(|v| v.split(',').next()?.parse::<u64>().ok()) {
                if let Some(ui) = weak.upgrade() {
                    ui.set_mode(2);
                    voice::open(&ui, &shared);
                    let last = if crate::debug::var("NATIVEFS_VOICE").is_some_and(|v| v.ends_with(",listen")) { 5 } else { 2 };
                    let steps: [(u64, i32); 3] = [(1500, 0), (1500 + secs * 1000, 1), (4500 + secs * 1000, last)];
                    for (ms, what) in steps {
                        let (weak, shared) = (weak.clone(), shared.clone());
                        slint::Timer::single_shot(Duration::from_millis(ms), move || {
                            if let Some(ui) = weak.upgrade() {
                                voice::action(&ui, &shared, what);
                            }
                        });
                    }
                }
            }
            // debug builds: `NATIVEFS_VOICE_UI=1` shows the recorder's ready state with its level controls, without opening
            // the microphone (screenshots)
            #[cfg(debug_assertions)]
            if crate::debug::flag("NATIVEFS_VOICE_UI") {
                if let Some(ui) = weak.upgrade() {
                    ui.set_mode(2);
                    voice::preview_ui(&ui);
                }
            }
            // a link on the command line (link router, "Open with") opens only its own window, like a browser tab
            if let Some(path) = &local_arg {
                if let Err(msg) = open::open_local(&shared, std::path::Path::new(path)) {
                    if let Some(ui) = weak.upgrade() {
                        show_window(&ui, &shared);
                        show_toast(&ui, msg);
                    }
                }
            }
            if let Some(url) = &url_arg {
                open::open_link(&shared, url);
            }
            // No tray available: never leave the app invisible.
            if url_arg.is_none() && local_arg.is_none() && (!start_minimized || !has_tray) && !shared.window_visible.load(Ordering::Relaxed) {
                if let Some(ui) = weak.upgrade() {
                    show_window(&ui, &shared);
                }
            }
            // a window started hidden (autostart in the tray) is measured when it is first shown: touching the native
            // window here would create it at winit's default 800 x 600 instead of the page's preferred size
            if let Some(ui) = weak.upgrade().filter(|_| shared.main_shown.load(Ordering::Relaxed)) {
                apply_zoom(&ui, &shared);
                update_refresh_hz(&ui);
            }
        });
    }

    // ── restore the saved session ──────────────────────────────────────────
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        handle.spawn(async move {
            let saved = tokio::task::spawn_blocking(session::load).await.ok().and_then(|r| r.ok()).flatten();
            let Some(saved) = saved else { return };
            let name = saved.username.clone();
            on_ui(&weak, move |ui| ui.set_username(name.into()));
            shared.client.restore_session(&saved.token);
            if enter_app(&shared, &weak).await.is_err() {
                show_login(&weak, &shared, String::new());
            }
        });
    }

    // ── status poll: every POLL while the window is visible, immediately when it
    //    is shown or focused; a hidden window means no wake-ups at all ──────
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        handle.spawn(async move {
            loop {
                if shared.window_visible.load(Ordering::Relaxed) {
                    tokio::select! {
                        _ = tokio::time::sleep(POLL) => {}
                        _ = shared.wake.notified() => {}
                    }
                } else {
                    shared.wake.notified().await;
                }
                if shared.window_visible.load(Ordering::Relaxed) && shared.logged_in.load(Ordering::Relaxed) {
                    if let Err(e) = refresh(&shared, &weak).await {
                        if e.is_auth() {
                            show_login(&weak, &shared, "Session expired, please log in again.".into());
                        }
                    }
                } else if shared.window_visible.load(Ordering::Relaxed) {
                    // logged out: the "System" chip still shows whether the server answers ("not logged in" is an answer)
                    let online = !matches!(shared.client.status().await, Err(Error::Network(_)));
                    on_ui(&weak, move |ui| ui.set_backend_online(online));
                }
            }
        });
    }

    if config.check_updates {
        let (shared, weak) = (shared.clone(), weak.clone());
        slint::Timer::single_shot(Duration::from_secs(3), move || check_updates(&shared, &weak, UpdateCheck::Automatic));
    }
    // while the app keeps running (tray): once an hour, if the setting is still on
    {
        let (shared, weak) = (shared.clone(), weak.clone());
        let task = shared.clone();
        task.rt.spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(3600)).await;
                if shared.config.lock().unwrap().check_updates {
                    let (shared, weak2) = (shared.clone(), weak.clone());
                    on_ui(&weak, move |_| check_updates(&shared, &weak2, UpdateCheck::Automatic));
                }
            }
        });
    }

    slint::run_event_loop_until_quit()?;
    save_geometry(&ui);
    voice::shutdown();
    rt.shutdown_background();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::next_zoom;

    #[test]
    fn zoom_steps_like_a_browser() {
        assert_eq!(next_zoom(1.0, 1), 1.1);
        assert_eq!(next_zoom(1.0, -1), 0.9);
        assert_eq!(next_zoom(1.1, 1), 1.25);
        assert_eq!(next_zoom(2.5, 0), 1.0);
        // the ends stay put
        assert_eq!(next_zoom(3.0, 1), 3.0);
        assert_eq!(next_zoom(0.5, -1), 0.5);
        // a hand-edited value between levels goes to the next level in that direction
        assert_eq!(next_zoom(1.2, 1), 1.25);
        assert_eq!(next_zoom(1.2, -1), 1.1);
    }
}

#[cfg(test)]
mod batch_rows {
    use super::*;

    fn file(id: &str, batch: Option<&str>, name: &str, expires: i64) -> (Row, SyncEntry) {
        let mut e = serde_json::json!({ "id": id, "name": format!("{id}.txt"), "category": "text", "size": 1000, "link": "l", "expiresAt": expires });
        if let Some(b) = batch {
            e["batchId"] = b.into();
            e["batchName"] = name.into();
            e["batchLink"] = "https://tvfs.example/b.html".into();
        }
        let row = Row {
            id: id.into(),
            name: id.into(),
            category: "text".into(),
            sub_text: String::new(),
            expired: expires <= 1000,
            link: "l".into(),
            thumb_key: None,
            kind: 0,
            key: id.into(),
            tool_link: String::new(),
            tool_kind: 0,
            sort_at: expires,
            opens: 0,
            plays: 0,
            removed_early: false,
            keep_max: String::new(),
            styled: String::new(),
            open: false,
            child: false,
            children: Vec::new(),
        };
        (row, serde_json::from_value(e).unwrap())
    }

    #[test]
    fn files_of_a_batch_become_one_row() {
        let (rows, files): (Vec<_>, Vec<_>) =
            [file("a", Some("b1"), "Trip [1]", 90_000), file("x", None, "", 80_000), file("b", Some("b1"), "Trip [1]", 70_000), file("c", Some("b2"), "", 500)].into_iter().unzip();
        let open = std::collections::HashSet::from(["b1".to_string()]);
        let out = group_batches(rows, &files, &open, 1000);
        assert_eq!(out.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["batch:b1", "x", "batch:b2"]);
        let b = &out[0];
        assert_eq!((b.kind, b.key.as_str(), b.open, b.expired, b.sort_at), (4, "b1", true, false, 90_000));
        assert_eq!(b.children.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert!(b.children.iter().all(|r| r.child));
        assert!(b.sub_text.starts_with("2 files · "), "{}", b.sub_text);
        assert!(b.styled.starts_with("[Trip 1 | 2 files (") && b.styled.ends_with("](https://tvfs.example/b.html)"), "{}", b.styled);
        assert_eq!((out[2].name.as_str(), out[2].expired, out[2].open), ("1 file", true, false));
    }
}
