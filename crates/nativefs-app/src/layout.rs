//! The main window's desktop layout (the web's "Desktop layout"): below 900 logical px one column as on a phone,
//! 900+ two columns, 1200+ three, 1800+ wider side columns. Which card stands in which column, and in what order, is
//! the card arrangement shared with the web (`cards.rs`). Column widths follow the web's grid tracks: a column holding
//! the upload card 440-480 px, one holding Settings 320-380 (430 at 1800+), the others 320-400 (450 at 1800+); the
//! column beside the upload card takes up to 760 px for the Text mode's "Your text" card from 1200 px. The gap is the
//! web's `clamp(24px, 9vw - 84px, 128px)`.
//!
//! Computed here once per resize and handed to Slint as plain values instead of bindings on the window width:
//! Slint marks everything that depends on a property dirty when it changes, even when the result stays the same,
//! so with bindings every resize step re-wrapped the text of every card (measured: ~8 ms per step). A value set
//! from Rust that did not change invalidates nothing, so a resize that only moves the cards stays cheap.

use std::cell::Cell;

use crate::cards::{max_columns, Arrangement, Card};
use crate::{CardPlace, MainWindow};

/// Window widths (logical px) where the layout switches.
pub const TWO_COLUMNS: f32 = 900.0;
pub const THREE_COLUMNS: f32 = 1200.0;
pub const WIDE: f32 = 1800.0;
/// The web's `max-width: 520px` styles.
pub const NARROW: f32 = 520.0;
/// Space left and right of the cards (each side).
const MARGIN: f32 = 20.0;
/// The phone column (the web's 440 px).
const PHONE_COL: f32 = 440.0;
/// The Text mode's "Your text" card: index 6 in [`Geometry::places`] and bit 64 in `above`.
pub const WRITE: usize = 6;

thread_local! {
    static ARRANGEMENT: Cell<Arrangement> = Cell::new(Arrangement::default());
    static ARRANGING: Cell<bool> = const { Cell::new(false) };
}

pub fn arrangement() -> Arrangement {
    ARRANGEMENT.with(Cell::get)
}

/// A new arrangement (start, sync from the web, the editor); `apply` places the cards by it.
pub fn set_arrangement(a: Arrangement) {
    ARRANGEMENT.with(|c| c.set(a));
}

/// While arranging every column of the width is there, empty ones too (a place to drop a card).
pub fn set_arranging(on: bool) {
    ARRANGING.with(|c| c.set(on));
}

pub fn arranging() -> bool {
    ARRANGING.with(Cell::get)
}

/// Where one card stands.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Place {
    /// Placed on the main view at this width.
    pub on: bool,
    pub x: f32,
    pub w: f32,
    /// The cards above it in its column, as bits (`1 << card`, 64 = "Your text").
    pub above: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Geometry {
    /// 0 = one column, 1 = two columns, 2 = three columns.
    pub lay: i32,
    pub big: bool,
    /// 520 px or narrower (the web's phone styles, e.g. the compact layout's smaller card padding).
    pub narrow: bool,
    /// Every card's place, indexed by [`Card`] (and [`WRITE`]). Settings and File Check that are not placed get the
    /// place of their page (Settings 560 px wide at 900+, like the web's settings view).
    pub places: [Place; 7],
    /// Every column: x, width, and the cards in it.
    pub cols: Vec<(f32, f32, Vec<Card>)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Main,
    Left,
    Side,
    Write,
}

#[cfg(test)]
pub fn compute(width: f32) -> Geometry {
    compute_for(width, false, &Arrangement::default(), false)
}

/// `text_side`: the Text mode's "Your text" card is shown; from 1200 px its column then takes the free room (the web's
/// `minmax(400px, 760px)` track; its 400 px minimum shrinks to what fits just above 1200 px).
pub fn compute_for(width: f32, text_side: bool, arr: &Arrangement, arranging: bool) -> Geometry {
    let lay = if width >= THREE_COLUMNS {
        2
    } else if width >= TWO_COLUMNS {
        1
    } else {
        0
    };
    let big = width >= WIDE;
    let inner = width - 2.0 * MARGIN;
    let col_w = inner.min(PHONE_COL);
    let mut cards = arr.columns(lay);
    if arranging {
        while cards.len() < max_columns(lay) {
            cards.push(Vec::new());
        }
    } else {
        cards.retain(|c| !c.is_empty());
    }
    let n = cards.len();
    let u = cards.iter().position(|c| c.contains(&Card::Upload)).unwrap_or(0);
    // "Your text" goes on top of the column beside the upload card (wide windows)
    let write_col = (lay >= 1).then(|| if u + 1 < n { u + 1 } else { u.saturating_sub(1) });
    let kinds: Vec<Kind> = cards
        .iter()
        .enumerate()
        .map(|(i, c)| {
            if c.contains(&Card::Upload) {
                Kind::Main
            } else if Some(i) == write_col {
                Kind::Write
            } else if c.contains(&Card::Settings) {
                Kind::Left
            } else {
                Kind::Side
            }
        })
        .collect();

    let mut widths = vec![col_w; n];
    let mut gap = 0.0;
    if lay >= 1 {
        let left_min = if big { 340.0 } else { 320.0 };
        let side_min = if lay == 2 && big { 340.0 } else { 320.0 };
        let side_max: f32 = if lay == 2 && big { 450.0 } else { 400.0 };
        let wide_write = text_side && lay == 2;
        let base_min = |k: Kind| match k {
            Kind::Main => PHONE_COL,
            Kind::Left => left_min,
            Kind::Side | Kind::Write => side_min,
        };
        let gaps = (n - 1) as f32;
        let mut mins: Vec<f32> = kinds.iter().map(|k| base_min(*k)).collect();
        if wide_write {
            if let Some(w) = write_col {
                let others: f32 = mins.iter().enumerate().filter(|(i, _)| *i != w).map(|(_, m)| m).sum();
                mins[w] = (inner - others - 24.0 * gaps).clamp(320.0, 400.0).floor();
            }
        }
        let maxs: Vec<f32> = kinds
            .iter()
            .enumerate()
            .map(|(i, k)| match k {
                Kind::Main => 480.0,
                Kind::Left => {
                    if big {
                        430.0
                    } else {
                        380.0
                    }
                }
                Kind::Write if wide_write => 760.0,
                Kind::Side | Kind::Write => side_max.max(mins[i]),
            })
            .collect();
        let total_min: f32 = mins.iter().sum();
        gap = if n > 1 { (width * 0.09 - 84.0).clamp(24.0, 128.0).min((inner - total_min) / gaps).max(18.0) } else { 0.0 };
        // room left after the gaps and the minimum widths, shared out like CSS grid minmax() tracks: equal shares, a
        // track stops at its maximum and the rest goes to the others
        let mut free = (inner - total_min - gap * gaps).max(0.0);
        let mut extra = vec![0.0f32; n];
        loop {
            let open: Vec<usize> = (0..n).filter(|i| mins[*i] + extra[*i] < maxs[*i] - 0.001).collect();
            if open.is_empty() || free < 0.5 {
                break;
            }
            let share = free / open.len() as f32;
            let mut used = 0.0;
            for i in open {
                let add = share.min(maxs[i] - mins[i] - extra[i]);
                extra[i] += add;
                used += add;
            }
            free -= used;
            if used < 0.001 {
                break;
            }
        }
        // (whole px: a column then changes width every few px of a resize instead of on every step, and each change
        // re-wraps its text)
        widths = (0..n).map(|i| mins[i] + extra[i].floor()).collect();
    }
    let group_w: f32 = widths.iter().sum::<f32>() + gap * (n.saturating_sub(1)) as f32;
    let mut x = (width - group_w) / 2.0;
    let mut cols = Vec::with_capacity(n);
    for (i, c) in cards.into_iter().enumerate() {
        cols.push((x, widths[i], c));
        x += widths[i] + gap;
    }

    let mut places = [Place::default(); 7];
    for (i, (x, w, col)) in cols.iter().enumerate() {
        let mut above = if Some(i) == write_col { 1 << WRITE } else { 0 };
        for c in col {
            places[*c as usize] = Place { on: true, x: *x, w: *w, above };
            above |= 1 << *c as usize;
        }
    }
    if let Some(w) = write_col {
        let (x, cw, _) = &cols[w];
        places[WRITE] = Place { on: true, x: *x, w: *cw, above: 0 };
    }
    // Settings / File Check as pages: Settings centred 560 px wide at 900+, File Check (phones only) in the phone column
    let page = |w: f32| Place { on: false, x: (width - w) / 2.0, w, above: 0 };
    if !places[Card::Settings as usize].on {
        places[Card::Settings as usize] = page(if lay >= 1 { inner.min(560.0) } else { col_w });
    }
    if !places[Card::Check as usize].on {
        places[Card::Check as usize] = page(col_w);
    }
    // cards not shown at this width keep the phone column's width (they are hidden; no re-wrapping on the way back)
    for (i, p) in places.iter_mut().enumerate() {
        if !p.on && i != Card::Settings as usize && i != Card::Check as usize {
            *p = page(col_w);
        }
    }
    Geometry { lay, big, narrow: width <= NARROW, places, cols }
}

fn slint_place(p: Place) -> CardPlace {
    CardPlace { on: p.on, x: p.x, w: p.w, above: p.above }
}

/// Lay the main window out for a logical width (on every resize, zoom change and at start).
pub fn apply(ui: &MainWindow, width: f32) {
    if width < 1.0 {
        return;
    }
    let g = compute_for(width, ui.get_text_side(), &arrangement(), arranging());
    // switch first: Slint notes where the cards are and fixes the page before the new places arrive
    ui.invoke_set_layout(g.lay, g.big);
    let p = |c: usize| slint_place(g.places[c]);
    ui.set_place_upload(p(Card::Upload as usize));
    ui.set_place_notices(p(Card::Notices as usize));
    ui.set_place_settings(p(Card::Settings as usize));
    ui.set_place_recent(p(Card::Recent as usize));
    ui.set_place_check(p(Card::Check as usize));
    ui.set_place_links(p(Card::Links as usize));
    ui.set_place_write(p(WRITE));
    ui.set_narrow(g.narrow);
    if arranging() {
        crate::arrange_ui::refresh(ui, &g);
    }
    ui.invoke_places_set();
    // after a switch: the cards glide from where they were to these places
    ui.invoke_flip_go();
}

/// A new arrangement (or arranging on / off): the cards glide to their new places.
pub fn rearrange(ui: &MainWindow, width: f32) {
    ui.invoke_begin_glide();
    apply(ui, width);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col_of(g: &Geometry, c: Card) -> (f32, f32) {
        let p = g.places[c as usize];
        (p.x, p.w)
    }

    #[test]
    fn breakpoints() {
        assert_eq!(compute(899.0).lay, 0);
        assert_eq!(compute(900.0).lay, 1);
        assert_eq!(compute(1199.0).lay, 1);
        assert_eq!(compute(1200.0).lay, 2);
        assert!(!compute(1799.0).big && compute(1800.0).big);
    }

    #[test]
    fn phone_column_is_centred() {
        let g = compute(520.0);
        assert_eq!(col_of(&g, Card::Upload), (40.0, 440.0));
        // narrower than the column + margins: the column shrinks
        assert_eq!(col_of(&compute(470.0), Card::Upload).1, 430.0);
        // the phone feed: upload, recent, notices; Settings and File Check are pages
        assert_eq!(g.places[Card::Recent as usize].above, 1);
        assert_eq!(g.places[Card::Notices as usize].above, 1 | 8);
        assert!(!g.places[Card::Settings as usize].on && !g.places[Card::Check as usize].on && !g.places[Card::Links as usize].on);
    }

    #[test]
    fn columns_stay_inside_the_window_and_do_not_overlap() {
        let mut w = TWO_COLUMNS;
        while w <= 2600.0 {
            for text in [false, true] {
                let g = compute_for(w, text, &Arrangement::default(), false);
                let right = g.cols.last().map(|c| c.0 + c.1).unwrap();
                assert!(right <= w - MARGIN + 0.01, "{w}: {right}");
                assert!(g.cols[0].0 >= MARGIN - 0.01, "{w}");
                for pair in g.cols.windows(2) {
                    assert!(pair[0].0 + pair[0].1 < pair[1].0, "{w}");
                }
                assert!((440.0..=480.0).contains(&col_of(&g, Card::Upload).1), "{w}");
            }
            w += 7.0;
        }
    }

    /// Once the tracks reach their maximum a wider window only moves the cards: the widths stay bit for bit the same
    /// (this is what keeps resizing cheap).
    #[test]
    fn widths_saturate() {
        let ws = |g: &Geometry| g.cols.iter().map(|c| c.1).collect::<Vec<_>>();
        assert_eq!(ws(&compute(1500.0)), ws(&compute(1700.0)));
        assert_eq!(ws(&compute(1500.0)), vec![380.0, 480.0, 400.0]);
        assert_eq!(ws(&compute(2000.0)), vec![430.0, 480.0, 450.0]);
        assert_eq!(ws(&compute(2000.0)), ws(&compute(2400.0)));
        assert_eq!(ws(&compute(1000.0)), ws(&compute(1150.0)));
        assert_eq!(ws(&compute(1000.0)), vec![480.0, 400.0]);
    }

    #[test]
    fn text_side_widens_the_column_beside_upload_from_1200_px() {
        for w in [1200.0, 1250.0, 1400.0, 1600.0, 1920.0, 2560.0] {
            let (a, b) = (compute(w), compute_for(w, true, &Arrangement::default(), false));
            let (sa, sb) = (col_of(&a, Card::Recent).1, col_of(&b, Card::Recent).1);
            assert!(sb >= sa && sb <= 760.0, "{w}: {sa} -> {sb}");
            assert!(b.cols[2].0 + b.cols[2].1 <= w - 19.0, "{w}: right column leaves the window");
            assert!(b.cols[0].0 >= 19.0 && b.cols[1].1 >= 440.0 && b.cols[0].1 >= 320.0, "{w}: {b:?}");
            assert_eq!(b.places[WRITE].x, b.cols[2].0);
            assert_eq!(b.places[Card::Recent as usize].above, 1 << WRITE);
        }
        assert!(col_of(&compute_for(1600.0, true, &Arrangement::default(), false), Card::Recent).1 > col_of(&compute(1600.0), Card::Recent).1 + 100.0);
        // two columns (900-1199) keep their widths
        assert_eq!(compute_for(1000.0, true, &Arrangement::default(), false).cols.iter().map(|c| c.1).collect::<Vec<_>>(), vec![480.0, 400.0]);
    }

    #[test]
    fn any_card_in_any_column() {
        let a = Arrangement::from_web(r#"{"v":2,"three":[["check","settings"],["recent","upload"],["notices","links"]],"two":null,"feed":["upload","check","recent","settings"]}"#);
        let g = compute_for(1500.0, false, &a, false);
        assert_eq!(g.cols.iter().map(|c| c.2.clone()).collect::<Vec<_>>(), vec![vec![Card::Check, Card::Settings], vec![Card::Recent, Card::Upload], vec![Card::Notices, Card::Links]]);
        assert_eq!(g.places[Card::Settings as usize].above, 1 << Card::Check as usize);
        assert_eq!(g.places[Card::Upload as usize].above, 1 << Card::Recent as usize);
        assert_eq!(g.places[Card::Notices as usize].above, 1 << WRITE);
        // phones: Settings and File Check in the feed are cards
        let p = compute_for(400.0, false, &a, false);
        assert!(p.places[Card::Settings as usize].on && p.places[Card::Check as usize].on && !p.places[Card::Notices as usize].on);
        assert_eq!(p.places[Card::Settings as usize].above, 1 | 16 | 8);
        // an empty column goes away, and is there while arranging
        let e = Arrangement::from_web(r#"{"v":2,"three":[["upload","notices","settings"],[],["recent","check","links"]],"two":null,"feed":["upload"]}"#);
        assert_eq!(compute_for(1500.0, false, &e, false).cols.len(), 2);
        assert_eq!(compute_for(1500.0, false, &e, true).cols.len(), 3);
    }
}
