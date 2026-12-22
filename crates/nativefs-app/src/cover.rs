//! The cover picture inside a song, as the audio player shows it: a record (round, with grooves, a rim and the
//! spindle hole, all drawn into the picture once, so spinning it costs only a rotated texture) or a plain square.

use slint::{Rgba8Pixel, SharedPixelBuffer};

/// Side of both pictures in px (the player shows them at 236 logical px).
const SIDE: u32 = 512;

pub struct Cover {
    pub disc: SharedPixelBuffer<Rgba8Pixel>,
    pub square: SharedPixelBuffer<Rgba8Pixel>,
}

pub fn decode(data: &[u8]) -> Option<Cover> {
    let square = crate::thumbs::decode_square(data, SIDE)?;
    let mut disc = square.clone();
    let c = SIDE as f32 / 2.0;
    for (i, p) in disc.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = ((i as u32 % SIDE) as f32 + 0.5 - c, (i as u32 / SIDE) as f32 + 0.5 - c);
        *p = record_pixel(*p, (x * x + y * y).sqrt() / c, 1.0 / c);
    }
    Some(Cover { disc, square: rounded(square) })
}

/// Darkness of the grooves by the distance from the centre (the web player's radial gradient).
const GROOVES: [(f32, f32); 8] = [(0.0, 0.0), (0.52, 0.0), (0.60, 0.18), (0.64, 0.0), (0.74, 0.14), (0.80, 0.0), (0.92, 0.16), (1.0, 0.0)];

/// `r`: distance from the centre (1 = the edge), `px`: one pixel in the same unit (soft edges).
fn record_pixel(p: Rgba8Pixel, r: f32, px: f32) -> Rgba8Pixel {
    let within = |edge: f32| ((edge - r) / px + 0.5).clamp(0.0, 1.0);
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let dark = GROOVES.windows(2).find(|w| r <= w[1].0).map_or(0.0, |w| mix(w[0].1, w[1].1, (r - w[0].0) / (w[1].0 - w[0].0)));
    let rim = (1.0 - within(1.0 - 2.0 * px)) * 0.11;
    let ring = within(0.195) * 0.10;
    let hole = within(0.15);
    let ch = |v: u8, hole_v: f32| {
        let v = v as f32 * (1.0 - dark);
        let v = mix(v, 255.0, rim.max(ring));
        mix(v, hole_v, hole).round() as u8
    };
    Rgba8Pixel { r: ch(p.r, 11.0), g: ch(p.g, 14.0), b: ch(p.b, 20.0), a: (p.a as f32 * within(1.0)).round() as u8 }
}

/// Corners of 22 logical px at 236 px.
fn rounded(mut pic: SharedPixelBuffer<Rgba8Pixel>) -> SharedPixelBuffer<Rgba8Pixel> {
    let (side, r) = (SIDE as f32, 22.0 / 236.0 * SIDE as f32);
    for (i, p) in pic.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = ((i as u32 % SIDE) as f32 + 0.5, (i as u32 / SIDE) as f32 + 0.5);
        let (dx, dy) = ((r - x).max(x - (side - r)).max(0.0), (r - y).max(y - (side - r)).max(0.0));
        let inside = (r - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0);
        p.a = (p.a as f32 * inside).round() as u8;
    }
    pic
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cover_becomes_a_record_and_a_rounded_square() {
        let img = image::RgbaImage::from_pixel(300, 200, image::Rgba([200, 100, 50, 255]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let c = decode(&png).unwrap();
        assert_eq!((c.disc.width(), c.disc.height()), (SIDE, SIDE));
        let at = |b: &SharedPixelBuffer<Rgba8Pixel>, x: u32, y: u32| b.as_slice()[(y * SIDE + x) as usize];
        let mid = SIDE / 2;
        assert_eq!(at(&c.disc, 0, 0).a, 0, "outside the record");
        assert_eq!((at(&c.disc, mid, mid).r, at(&c.disc, mid, mid).a), (11, 255), "the hole");
        assert_eq!(at(&c.disc, mid + mid * 4 / 10, mid).r, 200, "the picture");
        assert!(at(&c.disc, mid + mid * 6 / 10, mid).r < 180, "a groove");
        assert_eq!((at(&c.square, 0, 0).a, at(&c.square, mid, 0).a, at(&c.square, mid, mid).r), (0, 255, 200));
        assert!(decode(b"not a picture").is_none());
    }
}
