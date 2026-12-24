//! The Christmas theme (24 December to 1 January, local time; on 1 January the wordmark is the new year): red and
//! violet colours (`Palette.christmas`, `bg.rs`) and snow in the main window, the same as on the web
//! (`upload-page/christmas.js`).
//!
//! Flakes fall in three depths: behind the cards, landing on the big cards, and in front, landing on the elements
//! inside them. The snow that lies on an edge is a small texture per element (`SnowPile` in `ui/common.slint`), drawn
//! again only when flakes landed on it. The falling flakes are a few `Path` elements over the whole window. Everything
//! runs on the tick of the animated background, so its frame rate setting applies and a hidden window costs nothing.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::f32::consts::TAU;
use std::fmt::Write;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{Datelike, NaiveDate};
use slint::{ComponentHandle, Rgba8Pixel, SharedPixelBuffer};

use crate::bg::Rng;
use crate::{Look, MainWindow, Palette};

/// Logical px per column of a pile.
const STEP: f32 = 3.0;
/// Logical px of the texture above the edge.
const ROOM: f32 = 26.0;
/// Chance that an inner element on the way catches a flake (the last one of a column always does).
const CATCH: f32 = 0.3;
/// How often the places of the edges are read and changed piles are drawn again.
const MEASURE: Duration = Duration::from_millis(300);
/// Measuring rounds after which the snow of an element that is gone is forgotten (about a minute).
const FORGET: u32 = 200;

fn in_season(d: NaiveDate) -> bool {
    (d.month() == 12 && d.day() >= 24) || is_new_year(d)
}

fn is_new_year(d: NaiveDate) -> bool {
    (d.month(), d.day()) == (1, 1)
}

/// Whether the theme is on now.
pub fn is_on() -> bool {
    now().0
}

/// Whether the theme is on, and on 1 January the new year. The clock is read at most every 20 seconds.
/// Debug builds: `NATIVEFS_CHRISTMAS=1` / `0` / `newyear` overrides the date.
fn now() -> (bool, Option<i32>) {
    thread_local! {
        static LAST: Cell<Option<(Instant, (bool, Option<i32>))>> = const { Cell::new(None) };
    }
    LAST.with(|last| {
        if let Some((at, on)) = last.get() {
            if at.elapsed() < Duration::from_secs(20) {
                return on;
            }
        }
        let on = match crate::debug::var("NATIVEFS_CHRISTMAS").as_deref() {
            Some("1") => (true, None),
            Some("0") => (false, None),
            Some("newyear") => (true, Some(chrono::Local::now().year())),
            _ => {
                let d = chrono::Local::now().date_naive();
                (in_season(d), is_new_year(d).then(|| d.year()))
            }
        };
        last.set(Some((Instant::now(), on)));
        on
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Depth {
    Back,
    Cards,
    Inner,
}

struct Flake {
    depth: Depth,
    size: f32,
    speed: f32,
    /// One of two brightness steps per layer (each is one `Path`).
    bright: bool,
    sway: f32,
    sway_speed: f32,
    phase: f32,
    age: f32,
    x: f32,
    y: f32,
}

impl Flake {
    fn spawn(rng: &mut Rng, w: f32, h: f32, anywhere: bool) -> Self {
        let r = rng.range(0.0, 1.0);
        let depth = if r < 0.36 {
            Depth::Back
        } else if r < 0.62 {
            Depth::Cards
        } else {
            Depth::Inner
        };
        let (size, speed) = match depth {
            Depth::Back => (rng.range(0.8, 1.8), rng.range(16.0, 30.0)),
            Depth::Cards => (rng.range(1.5, 2.7), rng.range(32.0, 52.0)),
            Depth::Inner => (rng.range(1.9, 3.5), rng.range(46.0, 76.0)),
        };
        Self {
            depth,
            size,
            speed,
            bright: rng.range(0.0, 1.0) < 0.5,
            sway: rng.range(6.0, 20.0),
            sway_speed: rng.range(0.4, 1.1),
            phase: rng.range(0.0, TAU),
            age: rng.range(0.0, 10.0),
            x: rng.range(-20.0, w + 20.0),
            y: if anywhere { rng.range(-20.0, h) } else { rng.range(-40.0, -5.0) },
        }
    }

    /// Where it is now, with its sway.
    fn at(&self) -> (f32, f32) {
        (self.x + (self.age * self.sway_speed + self.phase).sin() * self.sway, self.y)
    }
}

/// The snow on one element's top edge.
struct Pile {
    w: f32,
    radius: f32,
    big: bool,
    /// Phases of its waves: the same shape again after a change of width.
    seed: [f32; 3],
    /// Height now, highest height, and how far the rounded corner lies below the edge, per column.
    h: Vec<f32>,
    cap: Vec<f32>,
    base: Vec<f32>,
    /// Place in the window, as of measuring round `round`.
    x: f32,
    y: f32,
    round: u32,
    changed: bool,
    /// The picture, and the theme and scale it was drawn for.
    image: Option<(slint::Image, bool, f32)>,
}

impl Pile {
    /// `fill`: how full it is at the start, 0 to 1.
    fn new(w: f32, radius: f32, big: bool, seed: [f32; 3], fill: f32) -> Self {
        let r = radius.min(w / 2.0);
        let n = (w / STEP).ceil() as usize + 1;
        let (max, slope) = if big { (17.0, 46.0) } else { (9.0, 24.0) };
        let (mut h, mut cap, mut base) = (Vec::with_capacity(n), Vec::with_capacity(n), Vec::with_capacity(n));
        for i in 0..n {
            let x = (i as f32 * STEP).min(w);
            let e = x.min(w - x);
            base.push(if e < r { r - (r * r - (r - e) * (r - e)).max(0.0).sqrt() } else { 0.0 });
            let taper = ((e - r * 0.2) / slope).clamp(0.0, 1.0);
            let wave = 0.66 + 0.2 * (x / 47.0 + seed[0]).sin() + 0.1 * (x / 19.0 + seed[1]).sin() + 0.06 * (x / 8.0 + seed[2]).sin();
            cap.push(max * wave * taper.sqrt());
            h.push(cap[i] * fill);
        }
        Self { w, radius: r, big, seed, h, cap, base, x: 0.0, y: 0.0, round: 0, changed: true, image: None }
    }

    /// How full it is, 0 to 1.
    fn fill(&self) -> f32 {
        let cap: f32 = self.cap.iter().sum();
        if cap > 0.0 {
            self.h.iter().sum::<f32>() / cap
        } else {
            0.0
        }
    }

    fn settle(&mut self, x: f32, amount: f32) {
        const SPREAD: i32 = 5;
        let c = (x / STEP).round() as i32;
        for k in -SPREAD..=SPREAD {
            let Some(i) = usize::try_from(c + k).ok().filter(|i| *i < self.h.len()) else { continue };
            let h = (self.h[i] + amount * (1.0 - k.abs() as f32 / (SPREAD + 1) as f32)).min(self.cap[i]);
            if h > self.h[i] {
                self.h[i] = h;
                self.changed = true;
            }
        }
    }

    /// Height of the texture in logical px (the same formula as `SnowPile`).
    fn tex_h(&self) -> f32 {
        ROOM + (self.radius * 0.7).ceil() + 6.0
    }

    /// The upper and lower line of the snow at `x`, from the top of the texture.
    fn span(&self, x: f32) -> Option<(f32, f32)> {
        let last = self.h.len() - 1;
        let p = (x / STEP).clamp(0.0, last as f32);
        let i = p as usize;
        let j = (i + 1).min(last);
        if self.cap[i] <= 0.0 || self.cap[j] <= 0.0 {
            return None;
        }
        let t = p - i as f32;
        let at = |v: &[f32]| v[i] + (v[j] - v[i]) * t;
        let (h, b) = (at(&self.h), at(&self.base));
        Some((ROOM + b - h, ROOM + b + (h * 0.35).min(3.0)))
    }

    /// White at the top to lavender at the edge, with a soft shadow below.
    fn draw(&self, light: bool, scale: f32) -> SharedPixelBuffer<Rgba8Pixel> {
        let (tw, th) = (((self.w * scale).round() as u32).max(1), ((self.tex_h() * scale).round() as u32).max(1));
        let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(tw, th);
        let px = buf.make_mut_slice();
        let low: [f32; 3] = if light { [211.0, 202.0, 244.0] } else { [207.0, 196.0, 245.0] };
        let (shade, shade_a): ([f32; 3], f32) = if light { ([80.0, 50.0, 140.0], 0.45) } else { ([0.0; 3], 0.35) };
        // the shadow: the same shape 1 px lower, its edges about as soft as a 4 px canvas blur
        let soft = 3.0 * scale;
        for tx in 0..tw {
            let Some((top, bottom)) = self.span((tx as f32 + 0.5) / scale) else { continue };
            let (y0, y1) = (top * scale, bottom * scale);
            for ty in 0..th {
                let y = ty as f32;
                let snow = ((y + 1.0).min(y1) - y.max(y0)).clamp(0.0, 1.0);
                let d = y + 0.5 - scale;
                let under = ((d - y0) / soft + 0.5).clamp(0.0, 1.0).min(((y1 - d) / soft + 0.5).clamp(0.0, 1.0));
                let sa = shade_a * under * (1.0 - snow);
                let a = snow + sa;
                if a <= 0.002 {
                    continue;
                }
                let g = ((y / scale - (ROOM - 16.0)) / 21.0).clamp(0.0, 1.0);
                let mix = |k: usize| (((255.0 + (low[k] - 255.0) * g) * snow + shade[k] * sa) / a) as u8;
                px[(ty * tw + tx) as usize] = Rgba8Pixel { r: mix(0), g: mix(1), b: mix(2), a: (a * 255.0).round() as u8 };
            }
        }
        buf
    }
}

struct Snow {
    rng: Rng,
    flakes: Vec<Flake>,
    piles: HashMap<i32, Pile>,
    /// The edges on screen, top to bottom.
    ledges: Vec<i32>,
    round: u32,
    measured: Option<Instant>,
    paint: i32,
    light: bool,
    scale: f32,
    /// Falling flakes are on screen.
    in_air: bool,
}

thread_local! {
    static SNOW: RefCell<Option<Snow>> = const { RefCell::new(None) };
}

impl Snow {
    fn new(seed: u64, light: bool, scale: f32) -> Self {
        Self { rng: Rng::new(seed), flakes: Vec::new(), piles: HashMap::new(), ledges: Vec::new(), round: 1, measured: None, paint: 0, light, scale, in_air: false }
    }

    fn pile(&mut self, id: i32, w: f32, radius: f32, big: bool) -> &mut Pile {
        let (rng, round) = (&mut self.rng, self.round);
        let p = self.piles.entry(id).or_insert_with(|| {
            let seed = [rng.range(0.0, 9.0), rng.range(0.0, 9.0), rng.range(0.0, 9.0)];
            // a thin layer from the start, falling flakes add the rest
            Pile { round, ..Pile::new(w, radius, big, seed, 0.3) }
        });
        if (p.w - w).abs() >= 0.5 {
            *p = Pile { x: p.x, y: p.y, round: p.round, ..Pile::new(w, radius, big, p.seed, p.fill()) };
        }
        p
    }

    /// One flake moves down from `y0` to `y1`; true when it came to rest.
    fn land(&mut self, depth: Depth, size: f32, x: f32, y0: f32, y1: f32) -> bool {
        let (mut hit, mut below) = (None, false);
        for id in &self.ledges {
            let Some(p) = self.piles.get(id).filter(|p| p.big == (depth == Depth::Cards)) else { continue };
            let lx = x - p.x;
            if lx < 0.0 || lx > p.w {
                continue;
            }
            let c = ((lx / STEP).round() as usize).min(p.h.len() - 1);
            if p.cap[c] <= 0.0 {
                continue;
            }
            let top = p.y + p.base[c] - p.h[c];
            if top > y1 {
                below = true;
                break;
            }
            if top > y0 {
                hit = Some((*id, lx));
            }
        }
        let Some((id, lx)) = hit else { return false };
        // the big cards and the last element of a column always catch; the ones above it only some flakes
        if depth == Depth::Inner && below && self.rng.range(0.0, 1.0) > CATCH {
            return false;
        }
        if let Some(p) = self.piles.get_mut(&id) {
            p.settle(lx, size * 0.2);
        }
        true
    }

    fn step(&mut self, dt: f32, w: f32, h: f32) {
        let want = (w * h / 7500.0).clamp(70.0, 260.0).round() as usize;
        while self.flakes.len() < want {
            self.flakes.push(Flake::spawn(&mut self.rng, w, h, true));
        }
        self.flakes.truncate(want);
        for i in 0..self.flakes.len() {
            let f = &mut self.flakes[i];
            let y0 = f.y;
            f.age += dt;
            f.y += f.speed * dt;
            let ((x, y1), depth, size) = (f.at(), f.depth, f.size);
            if y1 > h + 6.0 || (depth != Depth::Back && self.land(depth, size, x, y0, y1)) {
                self.flakes[i] = Flake::spawn(&mut self.rng, w, h, false);
            }
        }
    }

    /// The flakes of one layer as path commands (circles).
    fn path(&self, back: bool, bright: bool) -> String {
        let mut s = String::with_capacity(4096);
        for f in self.flakes.iter().filter(|f| (f.depth == Depth::Back) == back && f.bright == bright) {
            let ((x, y), r) = (f.at(), f.size);
            let _ = write!(s, "M{:.2} {y:.2}a{r:.2} {r:.2} 0 1 0 {:.2} 0a{r:.2} {r:.2} 0 1 0 {:.2} 0Z", x - r, r * 2.0, -r * 2.0);
        }
        s
    }
}

/// Connects the snow to the window (once).
pub fn setup(ui: &MainWindow) {
    let look = ui.global::<Look>();
    look.on_snow_id(|| {
        thread_local! {
            static NEXT: Cell<i32> = const { Cell::new(10_000) };
        }
        NEXT.with(|n| {
            n.set(n.get() + 1);
            n.get()
        })
    });
    // Both run while a frame is drawn, only for elements on screen: the place of an edge, and the picture of its snow
    look.on_snow_edge(|id, x, y, w, radius, big, _round| {
        SNOW.with(|s| {
            if let Some(s) = s.borrow_mut().as_mut().filter(|_| w >= 60.0) {
                let round = s.round;
                let p = s.pile(id, w, radius, big);
                (p.x, p.y, p.round) = (x, y, round);
            }
        });
        slint::Color::default()
    });
    look.on_snow_pile(|id, w, radius, big, _paint| {
        SNOW.with(|s| {
            let mut s = s.borrow_mut();
            let Some(s) = s.as_mut().filter(|_| w >= 60.0) else { return slint::Image::default() };
            let (light, scale) = (s.light, s.scale);
            let p = s.pile(id, w, radius, big);
            if let Some((img, l, sc)) = &p.image {
                if !p.changed && *l == light && *sc == scale {
                    return img.clone();
                }
            }
            p.changed = false;
            let img = slint::Image::from_rgba8(p.draw(light, scale));
            p.image = Some((img.clone(), light, scale));
            img
        })
    });
}

/// Shows the new year instead of the TVFS wordmark on 1 January.
pub fn apply_year(ui: &MainWindow) {
    ui.global::<Look>().set_new_year(now().1.map(|y| y.to_string()).unwrap_or_default().into());
}

/// Switches the theme on or off with the date.
pub fn apply(ui: &MainWindow) {
    apply_year(ui);
    let on = is_on();
    let palette = ui.global::<Palette>();
    if palette.get_christmas() == on {
        return;
    }
    let seed = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(7);
    let snow = on.then(|| Snow::new(seed, palette.get_light(), ui.window().scale_factor()));
    SNOW.with(|s| *s.borrow_mut() = snow);
    palette.set_christmas(on);
    ui.global::<Look>().set_snow(on);
}

/// Whether falling flakes are on screen (after a switch of "Background motion" to Off, one more tick takes them away).
pub fn in_air() -> bool {
    SNOW.with(|s| s.borrow().as_ref().is_some_and(|s| s.in_air))
}

/// One frame of the animated background: `dt` seconds passed; `falling`: "Background motion" is not Off.
pub fn tick(ui: &MainWindow, dt: f32, falling: bool, w: f32, h: f32) {
    let (light, scale) = (ui.global::<Palette>().get_light(), ui.window().scale_factor());
    // set after the borrow: the bindings call back into `SNOW`
    let (mut round, mut paint, mut paths) = (None, None, None);
    SNOW.with(|cell| {
        let mut cell = cell.borrow_mut();
        let Some(s) = cell.as_mut() else { return };
        let restyle = light != s.light || scale != s.scale;
        (s.light, s.scale) = (light, scale);
        if restyle || s.measured.is_none_or(|t| t.elapsed() >= MEASURE) {
            s.measured = Some(Instant::now());
            // edges that no frame drew since the last round are gone or scrolled away
            let last = s.round;
            s.piles.retain(|_, p| p.round + FORGET > last);
            let mut ledges: Vec<(f32, i32)> = s.piles.iter().filter(|(_, p)| p.round == last).map(|(id, p)| (p.y, *id)).collect();
            ledges.sort_by(|a, b| a.0.total_cmp(&b.0));
            s.ledges = ledges.into_iter().map(|l| l.1).collect();
            s.round += 1;
            round = Some(s.round as i32);
            if restyle || s.ledges.iter().any(|id| s.piles[id].changed) {
                s.paint += 1;
                paint = Some(s.paint);
            }
        }
        s.in_air = falling;
        if falling {
            s.step(dt, w, h);
            paths = Some([s.path(true, false), s.path(true, true), s.path(false, false), s.path(false, true)]);
        }
    });
    let look = ui.global::<Look>();
    if let Some(r) = round {
        look.set_snow_round(r);
    }
    if let Some(p) = paint {
        look.set_snow_paint(p);
    }
    let [far, far_bright, near, near_bright] = paths.unwrap_or_default();
    look.set_flakes_far(far.into());
    look.set_flakes_far_bright(far_bright.into());
    look.set_flakes_near(near.into());
    look.set_flakes_near_bright(near_bright.into());
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDateTime;

    #[test]
    fn season() {
        let on = |s: &str| in_season(NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap().date());
        assert!(!on("2026-12-23 23:59:59"));
        assert!(on("2026-12-24 00:00:00"));
        assert!(on("2026-12-31 23:59:59"));
        assert!(on("2027-01-01 23:59:59"));
        assert!(!on("2027-01-02 00:00:00"));
        assert!(!on("2026-11-25 12:00:00"));
        let day = |m, d| is_new_year(NaiveDate::from_ymd_opt(2027, m, d).unwrap());
        assert!(day(1, 1) && !day(1, 2) && !day(12, 31));
    }

    /// A big card with two elements in it, all 400 px wide.
    fn snow() -> Snow {
        let mut s = Snow::new(42, false, 1.0);
        for (id, y, big) in [(1, 40.0, true), (2, 100.0, false), (3, 300.0, false)] {
            let p = s.pile(id, 400.0, 22.0, big);
            (p.y, p.changed) = (y, false);
        }
        s.ledges = vec![1, 2, 3];
        s
    }

    /// Drops 300 flakes; how many fell past everything.
    fn drop_flakes(s: &mut Snow, depth: Depth) -> usize {
        (0..300).filter(|n| !(0..400).any(|y| s.land(depth, 3.0, 60.0 + (n % 280) as f32, y as f32, y as f32 + 1.0))).count()
    }

    #[test]
    fn flakes_land_on_their_own_layer() {
        let mut s = snow();
        assert_eq!(drop_flakes(&mut s, Depth::Cards), 0);
        assert!(s.piles[&1].changed && !s.piles[&2].changed && !s.piles[&3].changed);
        // the upper element lets some through, the last one catches the rest
        let mut s = snow();
        assert_eq!(drop_flakes(&mut s, Depth::Inner), 0);
        assert!(!s.piles[&1].changed && s.piles[&2].changed && s.piles[&3].changed);
    }

    #[test]
    fn pile_keeps_its_fill_and_stays_under_its_cap() {
        let mut s = snow();
        let p = s.piles.get_mut(&1).unwrap();
        for _ in 0..500 {
            p.settle(200.0, 0.7);
        }
        assert!(p.h.iter().zip(&p.cap).all(|(h, c)| h <= c));
        let fill = p.fill();
        let p = s.pile(1, 480.0, 22.0, true);
        assert!((p.fill() - fill).abs() < 0.05);
        let img = p.draw(false, 1.5);
        assert_eq!(img.width(), 720);
        assert!(img.as_slice().iter().any(|p| p.a == 255));
    }
}
