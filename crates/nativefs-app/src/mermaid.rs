//! Mermaid diagrams in the reader: a ```mermaid block becomes a picture. The diagram is laid out by
//! `mermaid-rs-renderer` (pure Rust, no browser) and turned into pixels here with resvg. Slint's own SVG loader has no
//! fonts (every label would be missing), so the picture is rasterized with the system's fonts, the same ones the
//! renderer measured the labels with.

use std::sync::{Arc, OnceLock};

use mermaid_rs_renderer::{LayoutConfig, RenderOptions, Theme};
use resvg::{tiny_skia, usvg};

/// The label font: the first one installed is used for measuring and drawing alike.
const FONTS: &str = "\"Segoe UI\", Ubuntu, Cantarell, \"Noto Sans\", \"DejaVu Sans\", \"Liberation Sans\", Helvetica, Arial, sans-serif";

const PIE: [&str; 12] = [
    "#2fffc4", "#7c4dff", "#ffb02e", "#ff5c8a", "#4da6ff", "#9be15d", "#00b894", "#b388ff", "#ff8a50", "#5ce1e6", "#e056fd", "#c7d36f",
];

/// Largest picture side in pixels (a huge diagram is drawn at a lower scale instead).
const MAX_SIDE: f32 = 8192.0;

/// A drawn diagram: premultiplied RGBA pixels, and its size in logical pixels.
pub struct Raster {
    pub rgba: Vec<u8>,
    pub px_w: u32,
    pub px_h: u32,
    pub w: f32,
    pub h: f32,
}

/// Whether a fenced code block is a Mermaid diagram.
pub fn is_mermaid(lang: &str) -> bool {
    lang.eq_ignore_ascii_case("mermaid")
}

/// The reader's key of a diagram (theme and source; the picture is drawn again for the other theme).
pub fn key(code: &str, light: bool) -> String {
    format!("mermaid:{}:{code}", if light { 'l' } else { 'd' })
}

fn fonts() -> Arc<usvg::fontdb::Database> {
    static DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    })
    .clone()
}

/// The diagram's SVG in the reader's colours (`bg` = the page colour, so boxes that use the background blend in).
pub fn svg(code: &str, light: bool, bg: u32) -> Option<String> {
    let mut theme = if light { Theme::modern() } else { Theme::dark() };
    theme.font_family = FONTS.to_owned();
    theme.background = format!("#{bg:06x}");
    // pie slices in TVFS colours (the light theme's own are shades of white)
    theme.pie_colors = PIE.map(str::to_owned);
    let options = RenderOptions { theme, layout: LayoutConfig::default() };
    // a parser bug must not take the reader down: a diagram that panics is shown as its source
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| mermaid_rs_renderer::render_with_options(code, options).ok())).ok().flatten()
}

/// Draw the diagram at `scale` pixels per logical pixel. `None` when the source is not a diagram this renderer knows.
pub fn render(code: &str, light: bool, bg: u32, scale: f32) -> Option<Raster> {
    let svg = svg(code, light, bg)?;
    let opt = usvg::Options { fontdb: fonts(), ..Default::default() };
    let tree = usvg::Tree::from_str(&svg, &opt).ok()?;
    let (w, h) = (tree.size().width(), tree.size().height());
    if !(w >= 1.0 && h >= 1.0) {
        return None;
    }
    let scale = scale.clamp(1.0, 4.0).min(MAX_SIDE / w).min(MAX_SIDE / h);
    let (px_w, px_h) = ((w * scale).ceil() as u32, (h * scale).ceil() as u32);
    let mut pixmap = tiny_skia::Pixmap::new(px_w, px_h)?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    Some(Raster { rgba: pixmap.take(), px_w, px_h, w, h })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_a_flowchart_with_labels() {
        let r = render("flowchart LR\n  A[Start] --> B{Is it?}\n  B -->|Yes| C[OK]\n  B -->|No| D[End]", false, 0x111111, 2.0).expect("diagram");
        assert!(r.w > 100.0 && r.h > 20.0, "{} x {}", r.w, r.h);
        assert_eq!(r.rgba.len(), (r.px_w * r.px_h * 4) as usize);
        // labels drawn: the SVG has text, and the picture has light (text / line) pixels on the dark page
        let svg = svg("flowchart LR\n  A[Start] --> B", false, 0x111111).unwrap();
        assert!(svg.contains("Start"));
        let light_px = r.rgba.chunks(4).filter(|p| p[0] > 180 && p[1] > 180 && p[2] > 180).count();
        assert!(light_px > 50, "{light_px}");
    }

    /// `MERMAID_PNG_DIR=<dir> cargo test -p nativefs-app mermaid -- --ignored` saves sample diagrams (dark and light)
    /// as PNG files to look at.
    #[test]
    #[ignore]
    fn save_samples() {
        let dir = std::path::PathBuf::from(std::env::var("MERMAID_PNG_DIR").expect("MERMAID_PNG_DIR"));
        let samples = [
            ("flow", "flowchart TD\n  A[Upload a file] --> B{Is it Markdown?}\n  B -->|Yes| C[Open the reader]\n  B -->|No| D[Show the player]\n  C --> E[(Diagrams)]"),
            ("sequence", "sequenceDiagram\n  participant App\n  participant Server\n  App->>Server: Upload\n  Server-->>App: Link\n  Note right of App: Copied to the clipboard"),
            ("pie", "pie title Files\n  \"Audio\" : 42\n  \"Video\" : 30\n  \"Text\" : 28"),
        ];
        for (name, src) in samples {
            for (light, bg) in [(false, 0x111111), (true, 0xfafafa)] {
                let r = render(src, light, bg, 1.5).expect(name);
                // premultiplied -> straight alpha for the PNG
                let mut px = r.rgba.clone();
                for p in px.chunks_mut(4) {
                    let a = p[3] as u32;
                    if a > 0 && a < 255 {
                        for c in &mut p[..3] {
                            *c = ((*c as u32 * 255) / a).min(255) as u8;
                        }
                    }
                }
                let file = dir.join(format!("{name}-{}.png", if light { "light" } else { "dark" }));
                image::save_buffer(&file, &px, r.px_w, r.px_h, image::ExtendedColorType::Rgba8).unwrap();
            }
        }
    }

    #[test]
    fn other_diagrams_and_bad_input() {
        for src in [
            "sequenceDiagram\n  Alice->>Bob: Hi\n  Bob-->>Alice: Hello",
            "pie title Pets\n  \"Dogs\" : 386\n  \"Cats\" : 85",
            "classDiagram\n  Animal <|-- Duck",
            "stateDiagram-v2\n  [*] --> Still\n  Still --> [*]",
        ] {
            assert!(render(src, true, 0xfafafa, 1.0).is_some(), "{src}");
        }
        assert!(render("this is not a diagram at all {{{", false, 0x111111, 1.0).is_none());
        assert!(render("", false, 0x111111, 1.0).is_none());
    }
}
