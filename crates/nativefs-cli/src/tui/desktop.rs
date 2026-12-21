//! System file dialog and clipboard. The system ones need the `desktop` feature; the headless builds leave them out
//! (no GTK / portal / X11 / Wayland libraries), so the interface uses its own file picker there. Copying still works
//! without a desktop: the terminal is asked to set the clipboard (OSC 52, understood by Termux, Windows Terminal,
//! iTerm2, kitty, WezTerm, tmux and others, also over SSH), and in Termux `termux-clipboard-set` is used as well when
//! the Termux:API add-on is installed.

use std::io::Write;
use std::path::PathBuf;

/// True when this build can open the system file dialog.
pub const HAS_DIALOG: bool = cfg!(feature = "desktop");

pub enum Clipboard {
    #[cfg(feature = "desktop")]
    System(arboard::Clipboard),
    /// Through the terminal (and Termux:API on a phone).
    Terminal,
}

impl Clipboard {
    pub fn open() -> Option<Self> {
        #[cfg(feature = "desktop")]
        if let Ok(c) = arboard::Clipboard::new() {
            return Some(Clipboard::System(c));
        }
        Some(Clipboard::Terminal)
    }

    pub fn set(&mut self, text: &str) -> bool {
        match self {
            #[cfg(feature = "desktop")]
            Clipboard::System(c) => c.set_text(text.to_owned()).is_ok() || terminal_copy(text),
            Clipboard::Terminal => terminal_copy(text),
        }
    }
}

/// Copy through the terminal; true when the request was sent (whether the terminal honours it cannot be known).
fn terminal_copy(text: &str) -> bool {
    if crate::places::is_termux() {
        termux_api_copy(text.to_owned());
    }
    let seq = format!("\x1b]52;c;{}\x07", base64(text.as_bytes()));
    // inside tmux the sequence must be passed through to the outer terminal
    let seq = if std::env::var_os("TMUX").is_some() { format!("\x1bPtmux;{}\x1b\\", seq.replace('\x1b', "\x1b\x1b")) } else { seq };
    let mut out = std::io::stdout();
    out.write_all(seq.as_bytes()).and_then(|()| out.flush()).is_ok()
}

/// `termux-clipboard-set` waits forever when the Termux:API app is missing: run it aside and stop it after 3 s.
fn termux_api_copy(text: String) {
    std::thread::spawn(move || {
        let Ok(mut child) = std::process::Command::new("termux-clipboard-set")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        else {
            return;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        for _ in 0..30 {
            if child.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let _ = child.kill();
        let _ = child.wait();
    });
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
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

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(super::base64(b""), "");
        assert_eq!(super::base64(b"f"), "Zg==");
        assert_eq!(super::base64(b"fo"), "Zm8=");
        assert_eq!(super::base64(b"foo"), "Zm9v");
        assert_eq!(super::base64("https://tvfs.tomasekvalla.cz/ü".as_bytes()), "aHR0cHM6Ly90dmZzLnRvbWFzZWt2YWxsYS5jei/DvA==");
    }
}
