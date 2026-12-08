//! "Export with these settings (FLAC)": the track rendered offline through the same chain as playback
//! (EQ, filter, effects, width, 8D, tempo, pitch) and written as a lossless FLAC in the track's own
//! sample rate. Like the web player: listening level is not part of the export (normalization is off
//! and a volume under 100 % counts as 100 %; the boost above 100 % is an effect and stays), the
//! reverb / echo tail is kept (at most 12 s), and sources deeper than 16 bits stay 24-bit while
//! 16-bit and lossy sources become 16-bit. Streams from decoder to file: memory stays small.

use std::io::{Seek, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::decode::Decoder;
use crate::dsp::{Chain, Params};
use crate::flac;
use crate::Error;

/// Output depth for a source.
pub fn bits_for(source_bits: Option<u32>) -> u32 {
    match source_bits {
        Some(b) if b > 16 => 24,
        _ => 16,
    }
}

/// The controls as exported: no normalization, no attenuation below 100 %.
pub fn export_params(p: &Params) -> Params {
    Params { norm_db: 0.0, volume: p.volume.max(100.0), ..p.clone() }
}

/// Seconds of reverb / echo after the last sample (the web's estimate).
fn tail_secs(p: &Params) -> f64 {
    let reverb = if p.reverb > 0.0 { 0.5 * 10f64.powf(p.room / 100.0) + 0.3 } else { 0.0 };
    let echo = if p.echo > 0.0 { p.echo_time / 1000.0 * (4.0 + 20.0 * p.feedback / 100.0) } else { 0.0 };
    reverb + echo
}

/// What `render` did.
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub rate: u32,
    pub bits: u32,
    pub frames: u64,
}

/// Renders `dec` with `params` (already passed through `export_params`) into `out`.
/// `progress` gets 0..1 (by source position); `cancel` stops it with `Error::Io("cancelled")`.
pub fn render<W: Write + Seek>(mut dec: Decoder, params: &Params, out: W, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<(W, Summary), Error> {
    let info = dec.info().clone();
    if info.channels == 0 || info.channels > 2 {
        return Err(Error::Unsupported(format!("only mono and stereo tracks can be exported (this one has {} channels)", info.channels)));
    }
    let rate = info.rate;
    let bits = bits_for(info.bits);
    let io = |e: std::io::Error| Error::Io(e.to_string());
    let mut enc = flac::Encoder::new(out, rate, 2, bits).map_err(io)?;
    let mut chain = Chain::new(rate);
    chain.set(params);
    chain.settle();
    let (tempo, _) = params.rates();
    let tail = (tail_secs(params).min(12.0) + 0.05) * rate as f64;
    let total_in = dec.total_frames();
    let mut skip = chain.latency() as u64;
    let shift = 32 - bits;
    let (lo, hi) = (-(1i64 << (bits - 1)), (1i64 << (bits - 1)) - 1);
    let half = 1i64 << (shift - 1);
    let mut input = Vec::new();
    let mut processed = Vec::new();
    let mut ints: Vec<i64> = Vec::new();
    let mut written: u64 = 0;
    let mut last_progress = -1.0;

    // `limit`: frames still allowed out (None until the source has ended)
    let mut emit = |processed: &[i32], limit: Option<u64>, skip: &mut u64, written: &mut u64, enc: &mut flac::Encoder<W>| -> Result<(), Error> {
        let mut frames = processed.as_chunks::<2>().0;
        let drop = (*skip as usize).min(frames.len());
        frames = &frames[drop..];
        *skip -= drop as u64;
        if let Some(limit) = limit {
            let left = limit.saturating_sub(*written) as usize;
            frames = &frames[..frames.len().min(left)];
        }
        ints.clear();
        // round to the output grid (exact when the chain already dithered to it)
        ints.extend(frames.iter().flatten().map(|&s| ((s as i64 + half) >> shift).clamp(lo, hi)));
        enc.push(&ints).map_err(io)?;
        *written += frames.len() as u64;
        Ok(())
    };

    let mut decoded: u64 = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Io("cancelled".into()));
        }
        input.clear();
        if !dec.next(&mut input)? {
            break;
        }
        if info.channels == 1 {
            let m = std::mem::take(&mut input);
            input.extend(m.iter().flat_map(|s| [*s, *s]));
        }
        decoded += (input.len() / 2) as u64;
        processed.clear();
        chain.process(&input, &mut processed, bits);
        emit(&processed, None, &mut skip, &mut written, &mut enc)?;
        if let Some(t) = total_in.filter(|t| *t > 0) {
            let f = (decoded as f64 / t as f64).min(1.0);
            if f - last_progress >= 0.005 {
                last_progress = f;
                progress(f);
            }
        }
    }
    // the tail: silence through the chain until the expected length (tempo-adjusted source + tail)
    let target = (decoded as f64 / tempo + tail).ceil() as u64;
    let zeros = vec![0i32; 4096 * 2];
    let mut guard = 0u64;
    while written < target {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Io("cancelled".into()));
        }
        processed.clear();
        chain.process(&zeros, &mut processed, bits);
        emit(&processed, Some(target), &mut skip, &mut written, &mut enc)?;
        guard += 4096;
        if guard > target + rate as u64 * 30 {
            break;
        }
    }
    progress(1.0);
    let out = enc.finish().map_err(io)?;
    Ok((out, Summary { rate, bits, frames: written }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A 16-bit PCM WAV in memory.
    fn wav(samples: &[i16], channels: u16, rate: u32) -> Vec<u8> {
        let data = samples.len() as u32 * 2;
        let mut v = Vec::new();
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(36 + data).to_le_bytes());
        v.extend_from_slice(b"WAVEfmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&channels.to_le_bytes());
        v.extend_from_slice(&rate.to_le_bytes());
        v.extend_from_slice(&(rate * channels as u32 * 2).to_le_bytes());
        v.extend_from_slice(&(channels * 2).to_le_bytes());
        v.extend_from_slice(&16u16.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&data.to_le_bytes());
        for s in samples {
            v.extend_from_slice(&s.to_le_bytes());
        }
        v
    }

    fn tone(frames: usize, channels: usize) -> Vec<i16> {
        (0..frames).flat_map(|i| {
            let v = ((i as f64 * 0.04).sin() * 12000.0) as i16;
            vec![v, v / 3].into_iter().take(channels)
        }).collect()
    }

    fn run(src: Vec<u8>, p: &Params) -> (Vec<i64>, Summary) {
        let dec = Decoder::open_bytes(src, Some("wav")).unwrap();
        let mut seen = Vec::new();
        let (bytes, sum) = render(dec, &export_params(p), Cursor::new(Vec::new()), &AtomicBool::new(false), &mut |f| seen.push(f)).unwrap();
        assert_eq!(seen.last(), Some(&1.0));
        let mut d = Decoder::open_bytes(bytes.into_inner(), Some("flac")).unwrap();
        let mut out = Vec::new();
        while d.next(&mut out).unwrap() {}
        (out.iter().map(|&s| (s >> 16) as i64).collect(), sum)
    }

    #[test]
    fn neutral_export_is_the_source_plus_a_short_silence() {
        let src = tone(30000, 2);
        let (out, sum) = run(wav(&src, 2, 44100), &Params::default());
        assert_eq!(sum.bits, 16);
        let pad = (0.05f64 * 44100.0).ceil() as usize;
        assert_eq!(out.len(), (30000 + pad) * 2);
        assert!(out[..60000].iter().zip(&src).all(|(a, b)| *a == *b as i64));
        assert!(out[60000..].iter().all(|v| *v == 0));
    }

    #[test]
    fn volume_under_100_and_normalization_are_not_exported() {
        let src = tone(20000, 2);
        let p = Params { volume: 40.0, norm_db: -9.0, ..Params::default() };
        let (out, _) = run(wav(&src, 2, 44100), &p);
        assert!(out[..40000].iter().zip(&src).all(|(a, b)| *a == *b as i64));
    }

    #[test]
    fn mono_becomes_stereo() {
        let src = tone(10000, 1);
        let (out, _) = run(wav(&src, 1, 22050), &Params::default());
        for (i, s) in src.iter().enumerate() {
            assert_eq!(out[2 * i], *s as i64);
            assert_eq!(out[2 * i + 1], *s as i64);
        }
    }

    #[test]
    fn active_chain_starts_where_the_track_starts() {
        // an impulse at frame 5000; the boost makes the chain active (limiter look-ahead and all)
        let mut src = vec![0i16; 20000 * 2];
        src[5000 * 2] = 8000;
        src[5000 * 2 + 1] = 8000;
        let p = Params { volume: 110.0, ..Params::default() };
        let (out, _) = run(wav(&src, 2, 44100), &p);
        let peak = out.chunks(2).enumerate().max_by_key(|(_, f)| f[0].abs()).unwrap().0;
        assert_eq!(peak, 5000);
    }

    #[test]
    fn tempo_changes_the_length_and_the_tail_is_kept() {
        let src = tone(44100 * 2, 2);
        let p = Params { tempo: 1.25, ..Params::default() };
        let (out, _) = run(wav(&src, 2, 44100), &p);
        let want = (88200.0 / 1.25 + 0.05 * 44100.0f64).ceil() as usize;
        assert_eq!(out.len() / 2, want);
        // sound right up to the end of the stretched track (not cut early)
        let end = (88200.0 / 1.25) as usize;
        assert!(out[(end - 2000) * 2..(end - 200) * 2].iter().any(|v| v.abs() > 1000));

        let p = Params { reverb: 60.0, room: 50.0, ..Params::default() };
        let (out, _) = run(wav(&src, 2, 44100), &p);
        let tail = 0.5 * 10f64.powf(0.5) + 0.3 + 0.05;
        assert_eq!(out.len() / 2, (88200.0 + tail * 44100.0).ceil() as usize);
        // the reverb rings on after the source ended
        assert!(out[(88200 + 4410) * 2..(88200 + 8820) * 2].iter().any(|v| v.abs() > 10));
    }

    #[test]
    fn cancel_stops_it() {
        let dec = Decoder::open_bytes(wav(&tone(50000, 2), 2, 44100), Some("wav")).unwrap();
        let r = render(dec, &Params::default(), Cursor::new(Vec::new()), &AtomicBool::new(true), &mut |_| {});
        assert!(matches!(r, Err(Error::Io(m)) if m == "cancelled"));
    }

    #[test]
    fn depth_follows_the_source() {
        assert_eq!(bits_for(None), 16);
        assert_eq!(bits_for(Some(16)), 16);
        assert_eq!(bits_for(Some(24)), 24);
        assert_eq!(bits_for(Some(32)), 24);
    }
}
