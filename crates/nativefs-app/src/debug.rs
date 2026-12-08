//! Test switches: `NATIVEFS_*` environment variables that only debug builds read (release builds see every one of
//! them as unset). The list with what each does is in `docs/DEBUG_SWITCHES.md`. Variables that also work in release
//! builds (`NATIVEFS_CONFIG`, `NATIVEFS_BASE_URL`) are read by `tvfs-core` directly.

/// The value of a debug switch, `None` in release builds.
pub fn var(name: &str) -> Option<String> {
    if cfg!(debug_assertions) {
        std::env::var(name).ok()
    } else {
        None
    }
}

/// `<file.png>[,<ms>][;<file.png>[,<ms>]...]` in switch `name`: saves what `window` shows after each `<ms>`
/// (default 2500) as a PNG (screenshots of the app's own window, without capturing the screen).
pub fn snapshots<C: slint::ComponentHandle + 'static>(window: &C, name: &str) {
    let Some(v) = var(name) else { return };
    for item in v.split(';').filter(|s| !s.is_empty()) {
        let (file, ms) = match item.rsplit_once(',') {
            Some((f, ms)) if ms.parse::<u64>().is_ok() => (f.to_owned(), ms.parse().unwrap_or(2500)),
            _ => (item.to_owned(), 2500),
        };
        let weak = window.as_weak();
        slint::Timer::single_shot(std::time::Duration::from_millis(ms), move || {
            let Some(w) = weak.upgrade() else { return };
            match w.window().take_snapshot() {
                Ok(buf) => {
                    let img = image::RgbaImage::from_raw(buf.width(), buf.height(), buf.as_bytes().to_vec());
                    match img.map(|i| i.save(&file)) {
                        Some(Ok(())) => eprintln!("snapshot saved: {file}"),
                        Some(Err(e)) => eprintln!("snapshot failed: {e}"),
                        None => eprintln!("snapshot failed: bad buffer"),
                    }
                }
                Err(e) => eprintln!("snapshot failed: {e}"),
            }
        });
    }
}

/// A debug switch is set (to anything); always `false` in release builds.
pub fn flag(name: &str) -> bool {
    cfg!(debug_assertions) && std::env::var_os(name).is_some()
}
