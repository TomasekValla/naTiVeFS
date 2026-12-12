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

thread_local! {
    /// The main window's logical width, for the slow frames of `frame_tick`.
    pub static FRAME_WIDTH: std::cell::Cell<f32> = const { std::cell::Cell::new(0.0) };
}

/// `NATIVEFS_FRAME_PROFILE=1`: the main window's frames, printed once a second while it draws: how many, the longest
/// gap between two frames and the drawing time (average / longest). Fed from its rendering notifier.
pub fn frame_tick(state: &slint::RenderingState) {
    use std::cell::RefCell;
    use std::time::Instant;
    #[derive(Default)]
    struct Stats {
        begin: Option<Instant>,
        last: Option<Instant>,
        since: Option<Instant>,
        frames: u32,
        gaps: Vec<f64>,
        draw_sum: f64,
        draw_max: f64,
    }
    thread_local! {
        static ON: bool = flag("NATIVEFS_FRAME_PROFILE");
        static S: RefCell<Stats> = RefCell::new(Stats::default());
    }
    if !ON.with(|o| *o) {
        return;
    }
    let now = Instant::now();
    S.with(|s| {
        let mut s = s.borrow_mut();
        match state {
            slint::RenderingState::BeforeRendering => {
                // a pause of over half a second starts a new measuring second
                if s.last.is_none_or(|l| now.duration_since(l).as_secs_f64() > 0.5) {
                    *s = Stats { since: Some(now), ..Default::default() };
                } else if let Some(l) = s.last {
                    let gap = now.duration_since(l).as_secs_f64() * 1000.0;
                    s.gaps.push(gap);
                }
                s.last = Some(now);
                s.begin = Some(now);
            }
            slint::RenderingState::AfterRendering => {
                if let Some(b) = s.begin.take() {
                    let d = now.duration_since(b).as_secs_f64() * 1000.0;
                    if d > 6.0 {
                        eprintln!("slow frame {d:.1} ms at width {:.0}", FRAME_WIDTH.with(|w| w.get()));
                    }
                    s.frames += 1;
                    s.draw_sum += d;
                    s.draw_max = s.draw_max.max(d);
                }
                if s.since.is_some_and(|t| now.duration_since(t).as_secs_f64() >= 1.0) {
                    let mut g = std::mem::take(&mut s.gaps);
                    g.sort_by(|a, b| a.total_cmp(b));
                    let pct = |q: f64| g.get(((g.len() as f64 - 1.0) * q).round().max(0.0) as usize).copied().unwrap_or(0.0);
                    let over = g.iter().filter(|x| **x > 20.0).count();
                    eprintln!(
                        "frames {} gap median {:.1} p95 {:.1} max {:.1} ms (>20 ms: {}) draw avg {:.2} max {:.2} ms",
                        s.frames,
                        pct(0.5),
                        pct(0.95),
                        pct(1.0),
                        over,
                        s.draw_sum / s.frames.max(1) as f64,
                        s.draw_max
                    );
                    *s = Stats { since: Some(now), last: s.last, ..Default::default() };
                }
            }
            _ => {}
        }
    });
}

/// A debug switch is set (to anything); always `false` in release builds.
pub fn flag(name: &str) -> bool {
    cfg!(debug_assertions) && std::env::var_os(name).is_some()
}

/// Debug builds count the Rust heap (`NATIVEFS_MEM_REPORT=<s>` prints it every `<s>` seconds): what the app's own
/// code holds, apart from what the GPU driver and system libraries allocate in the process.
#[cfg(debug_assertions)]
mod heap {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub static LIVE: AtomicUsize = AtomicUsize::new(0);
    pub static PEAK: AtomicUsize = AtomicUsize::new(0);

    pub struct Counting;

    fn add(n: usize) {
        let now = LIVE.fetch_add(n, Ordering::Relaxed) + n;
        PEAK.fetch_max(now, Ordering::Relaxed);
    }

    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            let p = unsafe { System.alloc(l) };
            if !p.is_null() {
                add(l.size());
            }
            p
        }
        unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
            let p = unsafe { System.alloc_zeroed(l) };
            if !p.is_null() {
                add(l.size());
            }
            p
        }
        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            unsafe { System.dealloc(p, l) };
            LIVE.fetch_sub(l.size(), Ordering::Relaxed);
        }
        unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
            let q = unsafe { System.realloc(p, l, new) };
            if !q.is_null() {
                LIVE.fetch_sub(l.size(), Ordering::Relaxed);
                add(new);
            }
            q
        }
    }

    #[global_allocator]
    static A: Counting = Counting;
}

/// Starts the `NATIVEFS_MEM_REPORT` printout (debug builds).
pub fn mem_report() {
    #[cfg(debug_assertions)]
    if let Some(secs) = var("NATIVEFS_MEM_REPORT").and_then(|v| v.parse::<u64>().ok()).filter(|s| *s > 0) {
        let start = std::time::Instant::now();
        let _ = std::thread::Builder::new().name("mem-report".into()).spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            use std::sync::atomic::Ordering;
            let mb = |a: &std::sync::atomic::AtomicUsize| a.load(Ordering::Relaxed) as f64 / 1048576.0;
            eprintln!("mem t={}s rust-heap={:.1}MB peak={:.1}MB", start.elapsed().as_secs(), mb(&heap::LIVE), mb(&heap::PEAK));
        });
    }
}
