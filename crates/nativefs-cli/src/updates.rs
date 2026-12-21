//! "A new version was released" notices and `update` for the headless builds. The newest version, how much the
//! update matters and a one-line summary come from `install/latest.json` in the repository, read at most once a day
//! (cached next to the settings). Nothing is installed without `update`; the notice can be turned off.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tvfs_core::update::LatestNotice;

use crate::agent::{EXIT_FAILED, EXIT_OK};
use crate::settings::CliSettings;

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const DAY: u64 = 24 * 60 * 60;
const INSTALL: &str = "https://raw.githubusercontent.com/TomasekValla/naTiVeFS/main/install";

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Cache {
    checked: u64,
    shown: u64,
    latest: Option<LatestNotice>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn cache_path() -> Option<PathBuf> {
    tvfs_core::config::Config::data_dir().ok().map(|d| d.join("update-check.json"))
}

fn load_cache() -> Cache {
    cache_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn save_cache(c: &Cache) {
    if let (Some(p), Ok(text)) = (cache_path(), serde_json::to_string(c)) {
        let _ = std::fs::write(p, text);
    }
}

/// Off in the settings, by NATIVEFS_NO_UPDATE_CHECK, or in tests.
pub fn enabled() -> bool {
    !cfg!(test) && std::env::var_os("NATIVEFS_NO_UPDATE_CHECK").is_none() && !CliSettings::load().no_update_notice
}

/// The program name as it was typed (`nativefs-cli`, `nativecli`, `naTiVeFS-cli`...), for the hint.
fn me() -> String {
    std::env::args()
        .next()
        .and_then(|a| PathBuf::from(a).file_stem().map(|s| s.to_string_lossy().into_owned()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "naTiVeFS-cli".into())
}

/// The newest release, from the cache when it is younger than a day (or `force`).
pub async fn latest(force: bool) -> Option<LatestNotice> {
    let mut c = load_cache();
    if force || now().saturating_sub(c.checked) >= DAY {
        match tvfs_core::update::fetch_latest_notice().await {
            Ok(n) => {
                c.latest = Some(n);
                c.checked = now();
                save_cache(&c);
            }
            Err(_) if force => return None,
            Err(_) => {}
        }
    }
    c.latest
}

fn blocking_latest(force: bool) -> Option<LatestNotice> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
    rt.block_on(async { tokio::time::timeout(Duration::from_secs(5), latest(force)).await.ok().flatten() })
}

/// The notice, in words for people and AI agents alike.
pub fn message(n: &LatestNotice) -> String {
    message_for(n, false)
}

/// `in_tui`: the off switch is named as the Settings row, not as a command.
pub fn message_for(n: &LatestNotice, in_tui: bool) -> String {
    let weight = match n.importance.as_str() {
        "important" | "security" => "Please update soon: it fixes something that matters.",
        "recommended" => "Don't need it? It is still recommended.",
        _ => "Don't need it? It ships nothing that important.",
    };
    let how = if cfg!(feature = "desktop") { "Update the naTiVeFS app (it updates itself).".to_owned() } else { format!("Run: {} update", me()) };
    let off = if in_tui { "Turn this off in Settings.".to_owned() } else { format!("(Turn this notice off: {} update off)", me()) };
    let summary = if n.summary.trim().is_empty() { String::new() } else { format!(" {}", n.summary.trim()) };
    let have = if in_tui { String::new() } else { format!(" (you have {CURRENT})") };
    format!("Heads up: naTiVeFS-CLI {} was released{have}.{summary} {weight} Want it? {how} {off}", n.version)
}

/// After a command: the notice on stderr (stdout stays clean for scripts and JSON). After a success at most once a
/// day; after an error always, asking GitHub afresh, because the newer version may already fix it.
pub fn notice_after_command(failed: bool) {
    if !enabled() {
        return;
    }
    let Some(n) = blocking_latest(failed).filter(|n| n.is_newer_than(CURRENT)) else { return };
    let mut c = load_cache();
    if !failed && now().saturating_sub(c.shown) < DAY {
        return;
    }
    c.shown = now();
    save_cache(&c);
    let lead = if failed { "That went wrong; a newer version may already fix it. " } else { "" };
    eprintln!("\n{lead}{}", message(&n));
}

/// The notice for `--version` and `status`: every time, as long as it is on.
pub fn notice_now() -> Option<String> {
    enabled().then(|| blocking_latest(false)).flatten().filter(|n| n.is_newer_than(CURRENT)).map(|n| message(&n))
}

pub fn run(cmd: crate::args::UpdateCmd) -> i32 {
    use crate::args::UpdateCmd;
    match cmd {
        UpdateCmd::Notices(on) => {
            let mut s = CliSettings::load();
            s.no_update_notice = !on;
            s.save();
            println!("{}", if on { "New-version notices are on." } else { "New-version notices are off. Turn them back on with: update on" });
            EXIT_OK
        }
        UpdateCmd::Check { json } => {
            let n = blocking_latest(true);
            let newer = n.as_ref().is_some_and(|n| n.is_newer_than(CURRENT));
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "status": match (&n, newer) { (None, _) => "unknown", (_, true) => "update_available", _ => "up_to_date" },
                        "current": CURRENT,
                        "latest": n.as_ref().map(|n| &n.version),
                        "importance": n.as_ref().filter(|_| newer).map(|n| &n.importance),
                        "summary": n.as_ref().filter(|_| newer).map(|n| &n.summary),
                        "command": newer.then(|| format!("{} update", me())),
                    })
                );
            } else {
                match &n {
                    None => println!("Could not reach GitHub to check for a newer version."),
                    Some(n) if newer => println!("{}", message(n)),
                    Some(_) => println!("naTiVeFS-CLI {CURRENT} is the newest version."),
                }
            }
            if n.is_some() { EXIT_OK } else { EXIT_FAILED }
        }
        UpdateCmd::Install => install(),
    }
}

fn install() -> i32 {
    if cfg!(feature = "desktop") {
        println!("This naTiVeFS-cli came with the naTiVeFS app, which updates itself (app settings, gear icon).");
        return EXIT_OK;
    }
    match blocking_latest(true) {
        Some(n) if !n.is_newer_than(CURRENT) => {
            println!("naTiVeFS-CLI {CURRENT} is the newest version.");
            return EXIT_OK;
        }
        Some(n) => println!("Updating naTiVeFS-CLI {CURRENT} -> {} with the install script from GitHub...", n.version),
        None => println!("Could not check the newest version; running the install script from GitHub anyway..."),
    }
    let mini = !cfg!(feature = "tui");
    let ok = if cfg!(windows) { install_windows(mini) } else { install_unix(mini) };
    if ok { EXIT_OK } else { EXIT_FAILED }
}

fn install_unix(mini: bool) -> bool {
    let script = if cfg!(target_os = "macos") { "macos.sh" } else { "linux.sh" };
    let flag = if mini { "--headless-mini" } else { "--headless" };
    std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("curl -fsSL {INSTALL}/{script} | sh -s -- {flag}"))
        .status()
        .is_ok_and(|s| s.success())
}

/// A running .exe cannot be overwritten on Windows, but it can be renamed: move it aside, install, and remove the
/// old copy at the next start (`cleanup_old`). If the install fails, the old copy is put back.
fn install_windows(mini: bool) -> bool {
    let flag = if mini { "-HeadlessMini" } else { "-Headless" };
    let exe = std::env::current_exe().ok();
    let old = exe.as_ref().map(|e| e.with_extension("old.exe"));
    if let (Some(e), Some(o)) = (&exe, &old) {
        let _ = std::fs::remove_file(o);
        let _ = std::fs::rename(e, o);
    }
    let ok = std::process::Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command"])
        .arg(format!("& ([scriptblock]::Create((irm {INSTALL}/windows.ps1))) {flag}"))
        .status()
        .is_ok_and(|s| s.success());
    if let (Some(e), Some(o)) = (&exe, &old) {
        if !e.exists() {
            let _ = std::fs::rename(o, e);
        }
    }
    ok
}

/// Removes the copy a Windows update moved aside.
pub fn cleanup_old() {
    if cfg!(windows) {
        if let Ok(e) = std::env::current_exe() {
            let _ = std::fs::remove_file(e.with_extension("old.exe"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(v: &str, imp: &str) -> LatestNotice {
        LatestNotice { version: v.into(), importance: imp.into(), summary: "It fixes the download folder.".into() }
    }

    #[test]
    fn the_message_says_how_much_it_matters() {
        let m = message(&n("9.9.9", "optional"));
        assert!(m.contains("naTiVeFS-CLI 9.9.9 was released") && m.contains("It fixes the download folder."), "{m}");
        assert!(m.contains("nothing that important") && m.contains("Want it?") && m.contains("update off"), "{m}");
        assert!(message(&n("9.9.9", "important")).contains("Please update soon"));
        assert!(message(&n("9.9.9", "recommended")).contains("recommended"));
    }

    #[test]
    fn only_newer_versions_count() {
        assert!(n("9.9.9", "").is_newer_than(CURRENT));
        assert!(!n(CURRENT, "").is_newer_than(CURRENT));
        assert!(!n("0.1.0", "").is_newer_than(CURRENT));
        assert!(!n("garbage", "").is_newer_than(CURRENT));
    }

    #[test]
    fn the_repository_file_parses() {
        let text = include_str!("../../../install/latest.json");
        let l: LatestNotice = serde_json::from_str(text).unwrap();
        assert!(tvfs_core::update::parse_tag(&l.version).is_some());
        assert!(["optional", "recommended", "important"].contains(&l.importance.as_str()));
    }
}
