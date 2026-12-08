//! A small FLAC encoder for the player's export (lossless, no library): a port of the web player's
//! `flac.js` (fixed predictors of order 0-4 or a constant per subframe, Rice-coded residuals with
//! partitions, one frame per 4096 samples) plus stereo decorrelation (left/side, side/right,
//! mid/side), which FLAC decoders all support and which makes typical music files smaller.
//! The output is streamed: STREAMINFO is written first and completed by `finish` (total samples,
//! frame sizes). The MD5 field stays zero, which the format allows ("unknown").

use std::io::{Seek, SeekFrom, Write};

pub const BLOCK: usize = 4096;

/// Bit writer (MSB first).
struct Bits {
    buf: Vec<u8>,
    acc: u64,
    n: u32,
}

impl Bits {
    fn new() -> Self {
        Bits { buf: Vec::with_capacity(BLOCK * 8), acc: 0, n: 0 }
    }

    #[inline]
    fn put(&mut self, v: u64, bits: u32) {
        debug_assert!(bits <= 32);
        if bits == 0 {
            return;
        }
        self.acc = (self.acc << bits) | (v & ((1u64 << bits) - 1));
        self.n += bits;
        while self.n >= 8 {
            self.n -= 8;
            self.buf.push((self.acc >> self.n) as u8);
        }
        self.acc &= (1u64 << self.n) - 1;
    }

    #[inline]
    fn signed(&mut self, v: i64, bits: u32) {
        self.put(v as u64, bits);
    }

    fn zeros(&mut self, mut count: u64) {
        while count > 32 {
            self.put(0, 32);
            count -= 32;
        }
        self.put(0, count as u32);
    }

    fn align(&mut self) {
        if self.n > 0 {
            self.put(0, 8 - self.n);
        }
    }
}

const fn crc8_table() -> [u8; 256] {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u8;
        let mut j = 0;
        while j < 8 {
            c = if c & 0x80 != 0 { (c << 1) ^ 0x07 } else { c << 1 };
            j += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

const fn crc16_table() -> [u16; 256] {
    let mut t = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = (i as u16) << 8;
        let mut j = 0;
        while j < 8 {
            c = if c & 0x8000 != 0 { (c << 1) ^ 0x8005 } else { c << 1 };
            j += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static CRC8: [u8; 256] = crc8_table();
static CRC16: [u16; 256] = crc16_table();

fn crc8(b: &[u8]) -> u8 {
    b.iter().fold(0u8, |c, &x| CRC8[(c ^ x) as usize])
}

fn crc16(b: &[u8]) -> u16 {
    b.iter().fold(0u16, |c, &x| (c << 8) ^ CRC16[((c >> 8) as u8 ^ x) as usize])
}

/// Residual of the fixed predictor of `order` (the first `order` entries stay unused).
fn residual(x: &[i64], order: usize, out: &mut Vec<i64>) {
    out.clear();
    out.resize(x.len(), 0);
    for i in order..x.len() {
        out[i] = match order {
            0 => x[i],
            1 => x[i] - x[i - 1],
            2 => x[i] - 2 * x[i - 1] + x[i - 2],
            3 => x[i] - 3 * x[i - 1] + 3 * x[i - 2] - x[i - 3],
            _ => x[i] - 4 * x[i - 1] + 6 * x[i - 2] - 4 * x[i - 3] + x[i - 4],
        };
    }
}

#[inline]
fn zigzag(r: i64) -> u64 {
    ((r << 1) ^ (r >> 63)) as u64
}

const MAX_PARAM: u32 = 30;
const PARAM_BITS: u64 = 5;

/// Best Rice parameter of one partition and its size in bits.
fn rice_cost(res: &[i64]) -> (u32, u64) {
    let n = res.len() as u64;
    if n == 0 {
        return (0, 0);
    }
    let sum: u64 = res.iter().map(|&r| zigzag(r)).sum();
    let mean = sum / n;
    let mut p = 0;
    while p < MAX_PARAM && (1u64 << (p + 1)) <= mean {
        p += 1;
    }
    let mut best = (0, u64::MAX);
    for q in p.saturating_sub(1)..=(p + 1).min(MAX_PARAM) {
        let bits = n * (q as u64 + 1) + res.iter().map(|&r| zigzag(r) >> q).sum::<u64>();
        if bits < best.1 {
            best = (q, bits);
        }
    }
    best
}

#[derive(Clone)]
enum Kind {
    Constant,
    Verbatim,
    Fixed { order: usize, part_order: u32, params: Vec<u32> },
}

#[derive(Clone)]
struct Plan {
    kind: Kind,
    bits: u64,
}

/// Partition order (0..6) with the fewest bits; the partitions of a frame must divide its size.
fn plan_residual(res: &[i64], order: usize) -> Option<(u32, Vec<u32>, u64)> {
    let n = res.len();
    let mut best: Option<(u32, Vec<u32>, u64)> = None;
    for po in 0..=6u32 {
        let parts = 1usize << po;
        if !n.is_multiple_of(parts) || (n >> po) <= order {
            break;
        }
        let size = n >> po;
        let (mut total, mut params) = (0u64, Vec::with_capacity(parts));
        for p in 0..parts {
            let from = if p == 0 { order } else { p * size };
            let (param, bits) = rice_cost(&res[from..(p + 1) * size]);
            total += bits + PARAM_BITS;
            params.push(param);
        }
        if best.as_ref().is_none_or(|b| total < b.2) {
            best = Some((po, params, total));
        }
    }
    best
}

fn plan_subframe(x: &[i64], bps: u32, scratch: &mut Vec<i64>) -> Plan {
    let n = x.len();
    if x.iter().all(|&v| v == x[0]) {
        return Plan { kind: Kind::Constant, bits: 8 + bps as u64 };
    }
    let verbatim = 8 + n as u64 * bps as u64;
    let mut best = Plan { kind: Kind::Verbatim, bits: verbatim };
    for order in 0..=4.min(n - 1) {
        residual(x, order, scratch);
        if let Some((po, params, rbits)) = plan_residual(scratch, order) {
            let bits = 8 + order as u64 * bps as u64 + 6 + rbits;
            if bits < best.bits {
                best = Plan { kind: Kind::Fixed { order, part_order: po, params }, bits };
            }
        }
    }
    best
}

fn write_subframe(w: &mut Bits, x: &[i64], bps: u32, plan: &Plan, scratch: &mut Vec<i64>) {
    match &plan.kind {
        Kind::Constant => {
            w.put(0, 8); // 0 000000 0
            w.signed(x[0], bps);
        }
        Kind::Verbatim => {
            w.put(0x02, 8); // 0 000001 0
            for &v in x {
                w.signed(v, bps);
            }
        }
        Kind::Fixed { order, part_order, params } => {
            let order = *order;
            w.put(0x10 | (order as u64) << 1, 8); // 0 001xxx 0: FIXED, no wasted bits
            for &v in &x[..order] {
                w.signed(v, bps);
            }
            residual(x, order, scratch);
            w.put(1, 2); // RICE2: 5-bit parameters
            w.put(*part_order as u64, 4);
            let size = x.len() >> part_order;
            for (p, &param) in params.iter().enumerate() {
                w.put(param as u64, PARAM_BITS as u32);
                let from = if p == 0 { order } else { p * size };
                for &r in &scratch[from..(p + 1) * size] {
                    let u = zigzag(r);
                    w.zeros(u >> param);
                    w.put(1, 1);
                    w.put(u, param);
                }
            }
        }
    }
}

/// Frame numbers are coded like UTF-8.
fn utf8_number(w: &mut Bits, v: u64) {
    if v < 0x80 {
        w.put(v, 8);
        return;
    }
    let mut k = 1u32;
    while v >= 1u64 << (5 * k + 6) {
        k += 1;
    }
    let lead = (0xFF00u64 >> (k + 1)) & 0xFF;
    w.put(lead | (v >> (6 * k)), 8);
    for i in (0..k).rev() {
        w.put(0x80 | ((v >> (6 * i)) & 0x3F), 8);
    }
}

/// Streaming encoder for one or two channels at 16 or 24 bits.
pub struct Encoder<W: Write + Seek> {
    out: W,
    start: u64,
    rate: u32,
    channels: usize,
    bps: u32,
    /// Samples waiting for a full block, one Vec per channel.
    pending: Vec<Vec<i64>>,
    frame: u64,
    total: u64,
    min_frame: u32,
    max_frame: u32,
    bits: Bits,
    scratch: Vec<i64>,
    mid: Vec<i64>,
    side: Vec<i64>,
}

impl<W: Write + Seek> Encoder<W> {
    pub fn new(mut out: W, rate: u32, channels: usize, bps: u32) -> std::io::Result<Self> {
        assert!((1..=2).contains(&channels) && (bps == 16 || bps == 24) && rate > 0 && rate < (1 << 20));
        let start = out.stream_position()?;
        let mut e = Encoder {
            out,
            start,
            rate,
            channels,
            bps,
            pending: vec![Vec::with_capacity(BLOCK); channels],
            frame: 0,
            total: 0,
            min_frame: 0,
            max_frame: 0,
            bits: Bits::new(),
            scratch: Vec::with_capacity(BLOCK),
            mid: Vec::with_capacity(BLOCK),
            side: Vec::with_capacity(BLOCK),
        };
        e.out.write_all(b"fLaC")?;
        let info = e.streaminfo();
        e.out.write_all(&info)?;
        Ok(e)
    }

    fn streaminfo(&self) -> Vec<u8> {
        let mut w = Bits::new();
        w.put(1, 1); // last metadata block
        w.put(0, 7); // STREAMINFO
        w.put(34, 24);
        // min == max marks a fixed block size (the frames are numbered by frame); the last block may be
        // shorter. A smaller minimum for a short stream (as the web's flac.js writes) makes Symphonia
        // treat it as variable and refuse the frame-numbered frames.
        w.put(BLOCK as u64, 16);
        w.put(BLOCK as u64, 16);
        w.put(self.min_frame as u64, 24);
        w.put(self.max_frame as u64, 24);
        w.put(self.rate as u64, 20);
        w.put(self.channels as u64 - 1, 3);
        w.put(self.bps as u64 - 1, 5);
        w.put(self.total >> 32, 4);
        w.put(self.total & 0xFFFF_FFFF, 32);
        for _ in 0..4 {
            w.put(0, 32); // MD5 unknown
        }
        w.buf
    }

    /// Interleaved samples, already in the range of `bps` bits.
    pub fn push(&mut self, interleaved: &[i64]) -> std::io::Result<()> {
        let ch = self.channels;
        for fr in interleaved.chunks_exact(ch) {
            for (c, &v) in fr.iter().enumerate() {
                self.pending[c].push(v);
            }
            if self.pending[0].len() == BLOCK {
                self.write_frame()?;
            }
        }
        Ok(())
    }

    fn write_frame(&mut self) -> std::io::Result<()> {
        let n = self.pending[0].len();
        if n == 0 {
            return Ok(());
        }
        let bps = self.bps;
        let mut w = std::mem::replace(&mut self.bits, Bits::new());
        w.buf.clear();
        // channel layout: independent, or one of the three stereo decorrelations (cheapest wins)
        let (assignment, plans) = if self.channels == 2 {
            let (l, r) = (&self.pending[0], &self.pending[1]);
            self.side.clear();
            self.side.extend(l.iter().zip(r).map(|(a, b)| a - b));
            self.mid.clear();
            self.mid.extend(l.iter().zip(r).map(|(a, b)| (a + b) >> 1));
            let pl = plan_subframe(l, bps, &mut self.scratch);
            let pr = plan_subframe(r, bps, &mut self.scratch);
            let pm = plan_subframe(&self.mid, bps, &mut self.scratch);
            let ps = plan_subframe(&self.side, bps + 1, &mut self.scratch);
            let options = [(1u64, pl.bits + pr.bits), (8, pl.bits + ps.bits), (9, ps.bits + pr.bits), (10, pm.bits + ps.bits)];
            let best = options.iter().min_by_key(|o| o.1).unwrap().0;
            let plans = match best {
                1 => vec![pl, pr],
                8 => vec![pl, ps],
                9 => vec![ps, pr],
                _ => vec![pm, ps],
            };
            (best, plans)
        } else {
            (0, vec![plan_subframe(&self.pending[0], bps, &mut self.scratch)])
        };
        w.put(0xFFF8, 16); // sync, fixed block size
        w.put(0x7, 4); // block size: 16 bits after the frame number
        w.put(0x0, 4); // sample rate from STREAMINFO
        w.put(assignment, 4);
        w.put(0, 3); // sample size from STREAMINFO
        w.put(0, 1);
        utf8_number(&mut w, self.frame);
        w.put(n as u64 - 1, 16);
        let c8 = crc8(&w.buf);
        w.put(c8 as u64, 8);
        let channels: [(&[i64], u32); 2] = match assignment {
            0 | 1 => [(&self.pending[0], bps), (self.pending.get(1).map(|v| &v[..]).unwrap_or(&[]), bps)],
            8 => [(&self.pending[0], bps), (&self.side, bps + 1)],
            9 => [(&self.side, bps + 1), (&self.pending[1], bps)],
            _ => [(&self.mid, bps), (&self.side, bps + 1)],
        };
        for (plan, (x, b)) in plans.iter().zip(channels.iter()) {
            write_subframe(&mut w, x, *b, plan, &mut self.scratch);
        }
        w.align();
        let c16 = crc16(&w.buf);
        w.put(c16 as u64, 16);
        self.out.write_all(&w.buf)?;
        let size = w.buf.len() as u32;
        self.min_frame = if self.frame == 0 { size } else { self.min_frame.min(size) };
        self.max_frame = self.max_frame.max(size);
        self.bits = w;
        self.frame += 1;
        self.total += n as u64;
        for p in self.pending.iter_mut() {
            p.clear();
        }
        Ok(())
    }

    /// Writes the last (short) frame and completes STREAMINFO. Returns the writer.
    pub fn finish(mut self) -> std::io::Result<W> {
        self.write_frame()?;
        let end = self.out.stream_position()?;
        self.out.seek(SeekFrom::Start(self.start + 4))?;
        let info = self.streaminfo();
        self.out.write_all(&info)?;
        self.out.seek(SeekFrom::Start(end))?;
        self.out.flush()?;
        Ok(self.out)
    }

    pub fn samples_written(&self) -> u64 {
        self.total + self.pending[0].len() as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::Decoder;
    use std::io::Cursor;

    fn encode(samples: &[i64], channels: usize, bps: u32, rate: u32) -> Vec<u8> {
        let mut e = Encoder::new(Cursor::new(Vec::new()), rate, channels, bps).unwrap();
        // pushed in odd pieces, like the export does
        for piece in samples.chunks(channels * 1000) {
            e.push(piece).unwrap();
        }
        e.finish().unwrap().into_inner()
    }

    fn decode(bytes: Vec<u8>, bps: u32) -> (Vec<i64>, crate::decode::SourceFormat) {
        let mut d = Decoder::open_bytes(bytes, Some("flac")).unwrap();
        let info = d.info().clone();
        let mut out = Vec::new();
        while d.next(&mut out).unwrap() {}
        (out.iter().map(|&s| (s >> (32 - bps)) as i64).collect(), info)
    }

    fn noise(seed: &mut u64) -> f64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        (*seed >> 11) as f64 / (1u64 << 53) as f64 - 0.5
    }

    fn signal(frames: usize, channels: usize, bps: u32, kind: u32) -> Vec<i64> {
        let max = (1i64 << (bps - 1)) - 1;
        let min = -(1i64 << (bps - 1));
        let mut seed = 0x1234_5678_9ABC_DEF1u64 ^ kind as u64;
        (0..frames)
            .flat_map(|i| {
                let t = i as f64;
                let a = match kind {
                    0 => (t * 0.031).sin() * 0.7 + noise(&mut seed) * 0.05,
                    1 => noise(&mut seed) * 2.0,
                    2 => 0.0,
                    3 => if (i / 50) % 2 == 0 { 1.0 } else { -1.0 },
                    _ => 0.25,
                };
                let b = match kind {
                    0 => (t * 0.031).sin() * 0.69 + noise(&mut seed) * 0.05,
                    1 => -a,
                    _ => a,
                };
                let to = |v: f64| ((v * max as f64).round() as i64).clamp(min, max);
                let v = [to(a), to(b)];
                v.into_iter().take(channels).collect::<Vec<_>>()
            })
            .collect()
    }

    #[test]
    fn round_trips_bit_exact() {
        for bps in [16, 24] {
            for channels in [1, 2] {
                for kind in 0..5 {
                    for frames in [1usize, 17, 4096, 4097, 9000] {
                        let s = signal(frames, channels, bps, kind);
                        let bytes = encode(&s, channels, bps, 48000);
                        let (back, info) = decode(bytes, bps);
                        assert_eq!(info.rate, 48000);
                        assert_eq!(info.channels as usize, channels);
                        assert_eq!(info.bits, Some(bps));
                        assert_eq!(back.len(), s.len(), "bps {bps} ch {channels} kind {kind} frames {frames}");
                        assert!(back == s, "bps {bps} ch {channels} kind {kind} frames {frames}");
                    }
                }
            }
        }
    }

    #[test]
    fn short_streams() {
        let mut bad = Vec::new();
        for frames in [1usize, 2, 15, 16, 100, 3000, 4095] {
            for ch in [1, 2] {
                let s = signal(frames, ch, 16, 0);
                let bytes = encode(&s, ch, 16, 44100);
                match Decoder::open_bytes(bytes, Some("flac")) {
                    Ok(mut d) => {
                        let mut out = Vec::new();
                        while d.next(&mut out).unwrap_or(false) {}
                        if out.len() != s.len() { bad.push((frames, ch, "short")); }
                    }
                    Err(_) => bad.push((frames, ch, "open")),
                }
            }
        }
        assert!(bad.is_empty(), "{bad:?}");
    }

    #[test]
    fn extreme_values_and_full_scale_steps() {
        for bps in [16u32, 24] {
            let (max, min) = ((1i64 << (bps - 1)) - 1, -(1i64 << (bps - 1)));
            // the worst case for the predictors and for the side channel (bps + 1 bits)
            let s: Vec<i64> = (0..10_000).flat_map(|i| if i % 2 == 0 { [max, min] } else { [min, max] }).collect();
            let (back, _) = decode(encode(&s, 2, bps, 44100), bps);
            assert!(back == s);
        }
    }

    #[test]
    fn stereo_decorrelation_shrinks_correlated_music() {
        // nearly the same tone on both sides: the side channel is almost silent
        let s: Vec<i64> = signal(44100, 1, 16, 0).into_iter().enumerate().flat_map(|(i, v)| [v, v + (i % 3) as i64 - 1]).collect();
        let both = encode(&s, 2, 16, 44100).len();
        let left: Vec<i64> = s.iter().step_by(2).copied().collect();
        let one = encode(&left, 1, 16, 44100).len();
        assert!((both as f64) < one as f64 * 1.6, "stereo {both}, one channel {one}");
    }

    #[test]
    fn frame_numbers_past_one_byte() {
        // 200 frames: frame numbers above 127 take two bytes
        let s = signal(BLOCK * 200 + 5, 1, 16, 4);
        let (back, _) = decode(encode(&s, 1, 16, 8000), 16);
        assert_eq!(back.len(), s.len());
        assert!(back == s);
    }
}
