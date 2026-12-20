//! The numbers of the progress block of a multi-file upload (the web's `10b-batch-progress.js`): one speed for the
//! whole batch, smoothed so it follows a real change of the link within seconds without twitching, and a calm time
//! left that does not start over with every file. Pure (the caller passes the time), so it is tested directly.

/// Feed it every ~500 ms while the progress is shown.
#[derive(Debug, Clone, Default)]
pub struct BatchClock {
    last_t: Option<f64>,
    last_bytes: u64,
    last_move_t: f64,
    idle_s: f64,
    start_t: Option<f64>,
    ewma: Option<f64>,
    eta: Option<f64>,
}

/// What the block shows after one tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClockView {
    /// Smoothed speed of the whole batch, bytes per second.
    pub speed_bps: Option<f64>,
    /// Average speed since the start (pauses excluded), bytes per second.
    pub avg_bps: Option<f64>,
    /// Smoothed time left in seconds, once there is enough to go on.
    pub left_s: Option<f64>,
    /// Time spent uploading (pauses and waiting for the user excluded).
    pub active_s: f64,
    /// Nothing has moved for more than 5 s while files are being sent.
    pub stalled: bool,
}

impl BatchClock {
    pub fn new() -> Self {
        Self::default()
    }

    /// `now_s`: any monotonic clock in seconds. `sent` / `total`: bytes of the batch (failed files left out of both).
    /// `unfinished`: files not done yet (each costs a moment of server work). `idle`: paused or waiting for the user;
    /// that time does not count. `sending`: some file is being sent right now (for `stalled`).
    pub fn tick(&mut self, now_s: f64, sent: u64, total: u64, unfinished: usize, idle: bool, sending: bool) -> ClockView {
        let start = *self.start_t.get_or_insert(now_s);
        let dt = self.last_t.map_or(0.0, |t| (now_s - t).max(0.0));
        self.last_t = Some(now_s);
        if self.last_move_t == 0.0 {
            self.last_move_t = now_s;
        }
        let moved = sent.saturating_sub(self.last_bytes);
        self.last_bytes = sent;
        if idle {
            self.idle_s += dt;
            self.last_move_t = now_s;
        } else if moved > 0 || sent == 0 && self.ewma.is_none() {
            self.last_move_t = now_s;
        }
        let active_s = (now_s - start - self.idle_s).max(0.0);

        if !idle {
            match self.ewma {
                None if active_s >= 1.0 && sent > 0 => self.ewma = Some(sent as f64 / active_s),
                Some(e) if dt > 0.0 => {
                    // ~3.5 s time constant at 500 ms ticks
                    let inst = moved as f64 / dt.max(0.05);
                    self.ewma = Some(0.15 * inst + 0.85 * e);
                }
                _ => {}
            }
        }

        let mut left_s = None;
        if let Some(speed) = self.ewma.filter(|s| *s > 0.0) {
            if !idle && active_s >= 3.0 && sent >= 2 * 1024 * 1024 {
                let raw = total.saturating_sub(sent) as f64 / speed + unfinished as f64 * 0.3 + 1.0;
                let next = match self.eta {
                    None => raw,
                    Some(prev) => {
                        let counted = (prev - dt).max(0.0);
                        // rises slowly (one slow moment is not a trend), falls faster
                        counted + (raw - counted) * if raw > counted { 0.08 } else { 0.3 }
                    }
                };
                self.eta = Some(next);
                left_s = Some(next);
            }
        }

        ClockView {
            speed_bps: self.ewma,
            avg_bps: (active_s >= 2.0).then(|| sent as f64 / active_s),
            left_s,
            active_s,
            stalled: !idle && sending && self.ewma.is_some() && now_s - self.last_move_t > 5.0,
        }
    }
}

/// "~45 s left": rounded so it does not twitch (5 s steps under a minute, whole minutes under an hour).
pub fn left_text(s: f64) -> String {
    if s < 10.0 {
        "a few seconds left".into()
    } else if s < 60.0 {
        format!("~{} s left", ((s / 5.0).ceil() * 5.0) as u64)
    } else if s < 3600.0 {
        format!("~{} min left", (s / 60.0).round() as u64)
    } else {
        let mut h = (s / 3600.0).floor() as u64;
        let mut m = ((s % 3600.0) / 60.0).round() as u64;
        if m == 60 {
            h += 1;
            m = 0;
        }
        if m == 0 { format!("~{h} h left") } else { format!("~{h} h {m} min left") }
    }
}

/// "36 s", "2 min 5 s", "1 h 4 min".
pub fn elapsed_text(s: f64) -> String {
    let s = s.max(0.0) as u64;
    if s < 60 {
        format!("{s} s")
    } else if s < 3600 {
        format!("{} min {} s", s / 60, s % 60)
    } else {
        format!("{} h {} min", s / 3600, (s % 3600) / 60)
    }
}

/// "73 MB", "1.9 GB", "640 KB": short sizes for the batch block.
pub fn short_size(b: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let (mut v, mut i) = (b as f64, 0);
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 || v >= 10.0 { format!("{} {}", v.round() as u64, units[i]) } else { format!("{v:.1} {}", units[i]) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;

    #[test]
    fn steady_link_gives_a_steady_speed_and_a_countdown() {
        let mut c = BatchClock::new();
        let mut v = c.tick(0.0, 0, 100 * MB, 5, false, true);
        assert_eq!(v.left_s, None);
        let mut t = 0.0;
        let mut sent = 0;
        let mut lefts = Vec::new();
        while t < 20.0 {
            t += 0.5;
            sent += MB; // 2 MB/s
            v = c.tick(t, sent, 100 * MB, 5, false, true);
            if let Some(l) = v.left_s {
                lefts.push(l);
            }
        }
        let speed = v.speed_bps.unwrap() / MB as f64;
        assert!((speed - 2.0).abs() < 0.05, "{speed}");
        // 60 MB left at 2 MB/s + 5 files * 0.3 s + 1 s
        let l = v.left_s.unwrap();
        assert!((l - 32.5).abs() < 2.0, "{l}");
        // it only counts down
        assert!(lefts.windows(2).all(|w| w[1] <= w[0] + 0.01), "{lefts:?}");
        assert!(!v.stalled);
    }

    #[test]
    fn a_slow_moment_barely_moves_the_estimate() {
        let mut c = BatchClock::new();
        let (mut t, mut sent) = (0.0, 0);
        c.tick(t, sent, 200 * MB, 2, false, true);
        for _ in 0..20 {
            t += 0.5;
            sent += MB;
            c.tick(t, sent, 200 * MB, 2, false, true);
        }
        let before = c.tick(t + 0.5, sent + MB, 200 * MB, 2, false, true).left_s.unwrap();
        t += 0.5;
        sent += MB;
        // one second with nothing sent
        t += 0.5;
        c.tick(t, sent, 200 * MB, 2, false, true);
        t += 0.5;
        let after = c.tick(t, sent, 200 * MB, 2, false, true).left_s.unwrap();
        assert!(after < before * 1.1, "{before} -> {after}");
    }

    #[test]
    fn pauses_do_not_count_and_stalls_are_seen() {
        let mut c = BatchClock::new();
        let (mut t, mut sent) = (0.0, 0);
        c.tick(t, sent, 50 * MB, 1, false, true);
        for _ in 0..10 {
            t += 0.5;
            sent += MB;
            c.tick(t, sent, 50 * MB, 1, false, true);
        }
        let speed = c.tick(t, sent, 50 * MB, 1, false, true).speed_bps.unwrap();
        // 60 s paused
        for _ in 0..120 {
            t += 0.5;
            let v = c.tick(t, sent, 50 * MB, 1, true, false);
            assert_eq!(v.left_s, None);
            assert!(!v.stalled);
        }
        let v = c.tick(t + 0.5, sent, 50 * MB, 1, false, true);
        assert!(v.active_s < 6.0, "{}", v.active_s);
        assert!((v.speed_bps.unwrap() - speed).abs() / speed < 0.2);
        // nothing moves for 6 s while sending
        t += 0.5;
        let mut stalled = false;
        for _ in 0..12 {
            t += 0.5;
            stalled = c.tick(t, sent, 50 * MB, 1, false, true).stalled;
        }
        assert!(stalled);
    }

    #[test]
    fn texts() {
        assert_eq!(left_text(4.0), "a few seconds left");
        assert_eq!(left_text(41.0), "~45 s left");
        assert_eq!(left_text(130.0), "~2 min left");
        assert_eq!(left_text(3600.0 + 59.8 * 60.0), "~2 h left");
        assert_eq!(left_text(5000.0), "~1 h 23 min left");
        assert_eq!(elapsed_text(36.4), "36 s");
        assert_eq!(elapsed_text(125.0), "2 min 5 s");
        assert_eq!(short_size(73 * MB + 100), "73 MB");
        assert_eq!(short_size(1946 * MB), "1.9 GB");
        assert_eq!(short_size(500), "500 B");
    }
}
