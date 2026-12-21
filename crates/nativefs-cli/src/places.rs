//! Well-known folders: home, Downloads and, on Android (Termux), the phone's shared storage. Termux starts in its
//! own private home; the phone's files (/storage/emulated/0) are reachable only after `termux-setup-storage`.

use std::path::{Path, PathBuf};

/// Running inside Termux on Android.
pub fn is_termux() -> bool {
    std::env::var_os("TERMUX_VERSION").is_some() || std::env::var("PREFIX").is_ok_and(|p| p.contains("com.termux"))
}

pub fn home() -> PathBuf {
    directories::BaseDirs::new().map(|d| d.home_dir().to_owned()).unwrap_or_else(|| PathBuf::from("."))
}

fn readable(p: &Path) -> bool {
    std::fs::read_dir(p).is_ok()
}

/// The phone's shared storage (what a file manager calls "Internal storage"), when this process may read it.
pub fn phone_storage() -> Option<PathBuf> {
    if !is_termux() && !cfg!(target_os = "android") {
        return None;
    }
    [PathBuf::from("/storage/emulated/0"), PathBuf::from("/sdcard"), home().join("storage/shared")].into_iter().find(|p| readable(p))
}

/// Termux without storage access: the phone's files exist but cannot be read yet.
pub fn phone_storage_locked() -> bool {
    is_termux() && phone_storage().is_none()
}

pub const STORAGE_HINT: &str = "To reach the phone's files, run termux-setup-storage once and allow access.";

/// The Downloads folder: on a phone its shared Download folder, else the user's Downloads folder.
pub fn downloads() -> Option<PathBuf> {
    if let Some(s) = phone_storage() {
        let d = s.join("Download");
        if d.is_dir() {
            return Some(d);
        }
    }
    directories::UserDirs::new().and_then(|d| d.download_dir().map(Path::to_path_buf)).filter(|p| p.is_dir())
}

/// Named places for the file browser's top level.
pub fn list() -> Vec<(String, PathBuf)> {
    let mut v = Vec::new();
    if let Some(s) = phone_storage() {
        v.push(("Phone storage".to_owned(), s));
    }
    if let Some(d) = downloads() {
        v.push(("Downloads".to_owned(), d));
    }
    v.push(("Home".to_owned(), home()));
    if !cfg!(windows) && !is_termux() {
        v.push(("/ (whole disk)".to_owned(), PathBuf::from("/")));
    }
    v
}
