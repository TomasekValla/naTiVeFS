//! Math in the reader: a $$ block (or a ```math fence) becomes a picture. RaTeX (pure Rust, KaTeX-compatible) parses
//! and lays out the formula and writes it as an SVG whose glyphs are outlines from the KaTeX fonts built into the
//! crate, so no system font is needed; resvg turns it into pixels. Inline $formulas$ stay text (Slint cannot put a
//! picture inside a line), see `tvfs_core::markdown`.

use ratex_layout::{layout, to_display_list, validate_layout, LayoutOptions};
use ratex_svg::{render_to_svg, SvgOptions};
use ratex_types::color::Color;
use resvg::{tiny_skia, usvg};

use crate::mermaid::Raster;

/// Size of one em in logical pixels at the reader's default text size (KaTeX draws math at 1.21 em of the text).
pub const EM: f32 = 16.0 * 1.21;

/// Largest picture side in pixels.
const MAX_SIDE: f32 = 8192.0;

/// Whether a code block is a display formula (`$$` blocks arrive as code blocks with this language).
pub fn is_math(lang: &str) -> bool {
    lang.eq_ignore_ascii_case("math")
}

/// The reader's key of a formula (theme and source; the picture is drawn again for the other theme).
pub fn key(tex: &str, light: bool) -> String {
    format!("math:{}:{tex}", if light { 'l' } else { 'd' })
}

/// The formula as SVG in colour `fg` (0xRRGGBB), one em = `em` user units. `None` when RaTeX cannot read it.
pub fn svg(tex: &str, fg: u32, em: f64) -> Option<String> {
    let channel = |shift: u32| ((fg >> shift) & 0xff) as f32 / 255.0;
    let opts = LayoutOptions { color: Color::rgb(channel(16), channel(8), channel(0)), ..Default::default() };
    let svg_opts = SvgOptions { font_size: em, padding: 2.0, embed_glyphs: true, ..Default::default() };
    // a parser or layout bug must not take the reader down: a formula that panics is shown as its source
    std::panic::catch_unwind(|| {
        let ast = ratex_parser::parser::parse(tex).ok()?;
        let lbox = layout(&ast, &opts);
        validate_layout(&lbox).ok()?;
        Some(render_to_svg(&to_display_list(&lbox), &svg_opts))
    })
    .ok()
    .flatten()
}

/// Draw the formula at `scale` pixels per logical pixel, sized for the default text size.
pub fn render(tex: &str, fg: u32, scale: f32) -> Option<Raster> {
    let svg = svg(tex, fg, EM as f64)?;
    // glyphs are outlines: no fonts, and nothing outside the SVG is ever loaded
    let tree = usvg::Tree::from_str(&svg, &usvg::Options::default()).ok()?;
    let (w, h) = (tree.size().width(), tree.size().height());
    if !(w >= 1.0 && h >= 1.0) {
        return None;
    }
    let scale = scale.clamp(1.0, 6.0).min(MAX_SIDE / w).min(MAX_SIDE / h);
    let (px_w, px_h) = ((w * scale).ceil() as u32, (h * scale).ceil() as u32);
    let mut pixmap = tiny_skia::Pixmap::new(px_w, px_h)?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    Some(Raster { rgba: pixmap.take(), px_w, px_h, w, h })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_formulas_and_refuses_bad_ones() {
        let f = render(r"t_{upload} \approx \frac{size}{bandwidth} + n \cdot t_{request}", 0xe8e8e8, 2.0).expect("a formula");
        assert!(f.w > 150.0 && f.h > 20.0, "{} x {}", f.w, f.h);
        assert!(f.rgba.chunks(4).any(|p| p[3] > 200), "something is drawn");
        let m = render(r"\begin{pmatrix} a \\ b \end{pmatrix} = \sum_{i=1}^{n} x_i", 0x1a1a1a, 1.0).expect("a matrix");
        assert!(m.h > 30.0);
        assert!(render(r"\frac{1}{", 0xffffff, 1.0).is_none(), "unfinished");
        assert!(render(r"\def\a{\a\a}\a", 0xffffff, 1.0).is_none(), "macro bomb");
        // links and pictures are not drawn as anything clickable or fetched
        let s = svg(r"\href{https://example.com}{a} \url{https://example.com}", 0xffffff, 20.0).unwrap_or_default();
        assert!(!s.contains("<a ") && !s.contains("xlink:href=\"http"), "{s}");
    }

    #[test]
    #[ignore]
    fn save_samples() {
        let dir = std::env::var("MATH_OUT").unwrap_or_else(|_| ".".into());
        for (name, tex) in [
            ("frac", r"t_{upload} \approx \frac{size}{bandwidth} + n \cdot t_{request}"),
            ("matrix", r"\sum_{i=1}^{n} chunk_i = size, \qquad \begin{pmatrix} t_{first} \\ t_{rest} \end{pmatrix} = \begin{pmatrix} t_{request} + t_{init} \\ (n-1) \cdot t_{request} \end{pmatrix}"),
        ] {
            let r = render(tex, 0xe8e8e8, 2.0).unwrap();
            let mut p = tiny_skia::Pixmap::new(r.px_w, r.px_h).unwrap();
            p.data_mut().copy_from_slice(&r.rgba);
            p.save_png(format!("{dir}/math-{name}.png")).unwrap();
        }
    }
}
