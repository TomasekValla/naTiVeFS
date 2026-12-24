//! TVFS colours (dark and light) with a 256-colour fallback for terminals without truecolor.
//! From 24 December 00:00 to 1 January 23:59 (local time), switches to the Christmas red-and-violet palette with
//! orange errors and subtle background snow.

use std::cell::Cell;
use std::time::{Duration, Instant};

use ratatui::style::Color;

type Rgb = (u8, u8, u8);

fn in_christmas_season(month: u32, day: u32) -> bool {
    (month == 12 && day >= 24) || (month, day) == (1, 1)
}

#[cfg(windows)]
fn local_date() -> Option<(i32, u32, u32)> {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    Some((st.wYear as i32, st.wMonth as u32, st.wDay as u32))
}

#[cfg(unix)]
fn local_date() -> Option<(i32, u32, u32)> {
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return None;
        }
        Some((tm.tm_year + 1900, (tm.tm_mon + 1) as u32, tm.tm_mday as u32))
    }
}

#[cfg(not(any(windows, unix)))]
fn local_date() -> Option<(i32, u32, u32)> {
    None
}

/// Whether the Christmas theme is on now.
pub fn is_christmas() -> bool {
    now().0
}

/// The service name in the header: TVFS, on 1 January the new year.
pub fn wordmark() -> String {
    now().1.map_or_else(|| "TVFS".into(), |y| y.to_string())
}

/// Whether the Christmas theme is on, and on 1 January the new year. The clock is read at most every 20 seconds.
/// Debug builds: `NATIVEFS_CHRISTMAS=1` / `0` / `newyear` overrides the date.
fn now() -> (bool, Option<i32>) {
    thread_local! {
        static LAST: Cell<Option<(Instant, (bool, Option<i32>))>> = const { Cell::new(None) };
    }
    LAST.with(|last| {
        if let Some((at, v)) = last.get() {
            if at.elapsed() < Duration::from_secs(20) {
                return v;
            }
        }
        let date = local_date();
        let switch = if cfg!(debug_assertions) { std::env::var("NATIVEFS_CHRISTMAS").ok() } else { None };
        let v = match switch.as_deref() {
            Some("1") => (true, None),
            Some("0") => (false, None),
            Some("newyear") => (true, date.map(|d| d.0)),
            _ => date.map_or((false, None), |(y, m, d)| (in_christmas_season(m, d), ((m, d) == (1, 1)).then_some(y))),
        };
        last.set(Some((Instant::now(), v)));
        v
    })
}

#[derive(Debug, Clone)]
pub struct Theme {
    pub light: bool,
    pub christmas: bool,
    truecolor: bool,
    pub bg: Color,
    pub text: Color,
    pub dim: Color,
    pub accent: Color,
    pub accent2: Color,
    pub good: Color,
    pub warn: Color,
    pub bad: Color,
    pub border: Color,
    pub sel_bg: Color,
    grad: (Rgb, Rgb),
}

pub fn detect_truecolor() -> bool {
    let env_has = |k: &str, v: &[&str]| std::env::var(k).is_ok_and(|x| v.iter().any(|v| x.to_ascii_lowercase().contains(v)));
    cfg!(windows)
        || env_has("COLORTERM", &["truecolor", "24bit"])
        || std::env::var_os("WT_SESSION").is_some()
        || env_has("TERM_PROGRAM", &["vscode", "iterm", "wezterm", "ghostty"])
        || env_has("TERM", &["direct", "kitty", "alacritty"])
}

/// Nearest xdg 256-colour index (colour cube or grey ramp).
pub fn to_256(c: Rgb) -> u8 {
    let (r, g, b) = (c.0 as i32, c.1 as i32, c.2 as i32);
    let cube = |v: i32| -> i32 {
        if v < 48 {
            0
        } else if v < 115 {
            1
        } else {
            (v - 35) / 40
        }
    };
    let level = |i: i32| if i == 0 { 0 } else { 55 + 40 * i };
    let (ri, gi, bi) = (cube(r), cube(g), cube(b));
    let cube_rgb = (level(ri), level(gi), level(bi));
    let cube_idx = 16 + 36 * ri + 6 * gi + bi;
    let avg = (r + g + b) / 3;
    let gi2 = ((avg - 8) / 10).clamp(0, 23);
    let grey = 8 + 10 * gi2;
    let dist = |a: (i32, i32, i32)| (a.0 - r).pow(2) + (a.1 - g).pow(2) + (a.2 - b).pow(2);
    if dist((grey, grey, grey)) < dist(cube_rgb) {
        (232 + gi2) as u8
    } else {
        cube_idx as u8
    }
}

impl Theme {
    pub fn new(light: bool, truecolor: bool) -> Self {
        Self::with_christmas(light, truecolor, is_christmas())
    }

    pub fn with_christmas(light: bool, truecolor: bool, christmas: bool) -> Self {
        let c = |rgb: Rgb| if truecolor { Color::Rgb(rgb.0, rgb.1, rgb.2) } else { Color::Indexed(to_256(rgb)) };
        match (light, christmas) {
            (true, true) => Self {
                light,
                christmas,
                truecolor,
                bg: c((0xfb, 0xee, 0xf2)),
                text: c((0x12, 0x12, 0x1a)),
                dim: c((0x62, 0x50, 0x64)),
                accent: c((0x7c, 0x4d, 0xff)),
                accent2: c((0xc4, 0x18, 0x3a)),
                good: c((0x00, 0x8a, 0x6e)),
                warn: c((0xb0, 0x7a, 0x00)),
                bad: c((0xb8, 0x5a, 0x00)),
                border: c((0xd8, 0xb9, 0xc6)),
                sel_bg: c((0xf0, 0xd5, 0xdf)),
                grad: ((0xc4, 0x18, 0x3a), (0x7c, 0x4d, 0xff)),
            },
            (false, true) => Self {
                light,
                christmas,
                truecolor,
                bg: c((0x14, 0x04, 0x0a)),
                text: c((0xff, 0xff, 0xff)),
                dim: c((0xb8, 0xa2, 0xb5)),
                accent: c((0xb0, 0x83, 0xff)),
                accent2: c((0xff, 0x80, 0x96)),
                good: c((0x2f, 0xff, 0xc4)),
                warn: c((0xff, 0xd8, 0x66)),
                bad: c((0xff, 0xa1, 0x4a)),
                border: c((0x52, 0x26, 0x3a)),
                sel_bg: c((0x2f, 0x10, 0x20)),
                grad: ((0xe3, 0x20, 0x3f), (0x84, 0x55, 0xff)),
            },
            (true, false) => Self {
                light,
                christmas,
                truecolor,
                bg: c((0xee, 0xf6, 0xf5)),
                text: c((0x12, 0x12, 0x1a)),
                dim: c((0x52, 0x58, 0x70)),
                accent: c((0x7c, 0x4d, 0xff)),
                accent2: c((0x00, 0xa8, 0x86)),
                good: c((0x00, 0x8a, 0x6e)),
                warn: c((0xb0, 0x7a, 0x00)),
                bad: c((0xe0, 0x52, 0x4a)),
                border: c((0xb0, 0xc4, 0xc2)),
                sel_bg: c((0xd6, 0xe6, 0xe4)),
                grad: ((0x00, 0xa8, 0x86), (0x7c, 0x4d, 0xff)),
            },
            (false, false) => Self {
                light,
                christmas,
                truecolor,
                bg: c((0x03, 0x07, 0x0a)),
                text: c((0xff, 0xff, 0xff)),
                dim: c((0x9a, 0xa6, 0xbd)),
                accent: c((0xb0, 0x83, 0xff)),
                accent2: c((0x2f, 0xff, 0xc4)),
                good: c((0x2f, 0xff, 0xc4)),
                warn: c((0xff, 0xd8, 0x66)),
                bad: c((0xff, 0x6b, 0x6b)),
                border: c((0x26, 0x30, 0x42)),
                sel_bg: c((0x14, 0x1c, 0x28)),
                grad: ((0x00, 0xe6, 0xbd), (0x84, 0x55, 0xff)),
            },
        }
    }

    /// Snow colour for the empty background cells (soft white/lavender).
    pub fn snow(&self, bright: bool) -> Color {
        let rgb: Rgb = match (self.light, bright) {
            (true, true) => (0x9b, 0x8a, 0xd0),
            (true, false) => (0xc4, 0xb2, 0xd9),
            (false, true) => (0xff, 0xff, 0xff),
            (false, false) => (0xa8, 0x99, 0xc8),
        };
        if self.truecolor {
            Color::Rgb(rgb.0, rgb.1, rgb.2)
        } else {
            Color::Indexed(to_256(rgb))
        }
    }

    /// Point of the TVFS gradient, `t` in 0..=1.
    pub fn grad(&self, t: f32) -> Color {
        self.grad_shade(t, 1.0)
    }

    /// The gradient at `t`, mixed towards the background by `1 - k` (k = 1: full colour). Used for the logo's shadow.
    pub fn grad_shade(&self, t: f32, k: f32) -> Color {
        let t = t.clamp(0.0, 1.0);
        let k = k.clamp(0.0, 1.0);
        let bg: Rgb = match (self.light, self.christmas) {
            (true, true) => (0xfb, 0xee, 0xf2),
            (true, false) => (0xee, 0xf6, 0xf5),
            (false, true) => (0x14, 0x04, 0x0a),
            (false, false) => (0x03, 0x07, 0x0a),
        };
        let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
        let rgb = (mix(self.grad.0 .0, self.grad.1 .0), mix(self.grad.0 .1, self.grad.1 .1), mix(self.grad.0 .2, self.grad.1 .2));
        let toward = |c: u8, b: u8| (b as f32 + (c as f32 - b as f32) * k).round() as u8;
        let rgb = (toward(rgb.0, bg.0), toward(rgb.1, bg.1), toward(rgb.2, bg.2));
        if self.truecolor {
            Color::Rgb(rgb.0, rgb.1, rgb.2)
        } else {
            Color::Indexed(to_256(rgb))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_maps_known_colours() {
        assert_eq!(to_256((0, 0, 0)), 16);
        assert_eq!(to_256((255, 255, 255)), 231);
        let g = to_256((0x9a, 0xa6, 0xbd));
        assert!(g >= 16);
    }

    #[test]
    fn gradient_ends_match_the_palette() {
        let t = Theme::with_christmas(false, true, false);
        assert_eq!(t.grad(0.0), Color::Rgb(0x00, 0xe6, 0xbd));
        assert_eq!(t.grad(1.0), Color::Rgb(0x84, 0x55, 0xff));
        assert_eq!(t.bg, Color::Rgb(3, 7, 10));
        let x = Theme::with_christmas(false, true, true);
        assert_eq!(x.grad(0.0), Color::Rgb(0xe3, 0x20, 0x3f));
        assert_eq!(x.grad(1.0), Color::Rgb(0x84, 0x55, 0xff));
        assert_eq!(x.bad, Color::Rgb(0xff, 0xa1, 0x4a));
    }

    #[test]
    fn christmas_season_dates() {
        assert!(!in_christmas_season(12, 23));
        assert!(in_christmas_season(12, 24));
        assert!(in_christmas_season(12, 25));
        assert!(in_christmas_season(12, 31));
        assert!(in_christmas_season(1, 1));
        assert!(!in_christmas_season(1, 2));
        assert!(!in_christmas_season(1, 24));
        assert!(!in_christmas_season(11, 25));
    }
}
