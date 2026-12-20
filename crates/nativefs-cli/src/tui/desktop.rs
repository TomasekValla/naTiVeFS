//! System file dialog and clipboard: only with the `desktop` feature. The headless builds leave them out (no
//! GTK / portal / X11 / Wayland libraries), so the interface uses its own file picker and shows links instead.

use std::path::PathBuf;

/// True when this build can open the system file dialog.
pub const HAS_DIALOG: bool = cfg!(feature = "desktop");

#[cfg(feature = "desktop")]
pub struct Clipboard(arboard::Clipboard);

#[cfg(not(feature = "desktop"))]
pub struct Clipboard;

impl Clipboard {
    pub fn open() -> Option<Self> {
        #[cfg(feature = "desktop")]
        return arboard::Clipboard::new().ok().map(Clipboard);
        #[cfg(not(feature = "desktop"))]
        None
    }

    pub fn set(&mut self, text: &str) -> bool {
        #[cfg(feature = "desktop")]
        return self.0.set_text(text.to_owned()).is_ok();
        #[cfg(not(feature = "desktop"))]
        {
            let _ = text;
            false
        }
    }
}

/// Blocking system dialog (run it on its own thread). `None` = cancelled or not available.
pub fn pick(title: &str, dir: Option<PathBuf>, folder: bool) -> Option<Vec<PathBuf>> {
    #[cfg(feature = "desktop")]
    {
        let mut d = rfd::FileDialog::new().set_title(title);
        if let Some(dir) = dir {
            d = d.set_directory(dir);
        }
        if folder {
            d.pick_folder().map(|p| vec![p])
        } else {
            d.pick_files()
        }
    }
    #[cfg(not(feature = "desktop"))]
    {
        let _ = (title, dir, folder);
        None
    }
}
