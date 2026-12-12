//! Settings > Layout > Arrange cards (the web's `13-arrange.js`): every card can go into any column, on the
//! phone-width window Settings and File Check can join the feed. The arrangement is saved in the app prefs and synced
//! with the web (`tvfs_card_layout`).

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::cards::{Arrangement, Card, ALL};
use crate::layout;
use crate::{logical_size, prefs, ArrangeAdd, EmptyCol, MainWindow};

/// What the editor shows for the current width: each card's arrows, the cards to add, the empty columns.
pub fn refresh(ui: &MainWindow, g: &layout::Geometry) {
    let arr = layout::arrangement();
    let moves = arr.moves(g.lay);
    ui.set_moves(ModelRc::new(VecModel::from(moves.to_vec())));
    let adds: Vec<ArrangeAdd> = if g.lay == 0 {
        arr.feed_missing().into_iter().map(|c| ArrangeAdd { card: c as i32, name: SharedString::from(name(c)) }).collect()
    } else {
        Vec::new()
    };
    ui.set_arrange_adds(ModelRc::new(VecModel::from(adds)));
    let empty: Vec<EmptyCol> = g.cols.iter().filter(|c| c.2.is_empty()).map(|c| EmptyCol { x: c.0, w: c.1 }).collect();
    ui.set_empty_cols(ModelRc::new(VecModel::from(empty)));
}

fn name(c: Card) -> &'static str {
    match c {
        Card::Upload => "Upload",
        Card::Notices => "Notices",
        Card::Settings => "Settings",
        Card::Recent => "Recently uploaded",
        Card::Check => "File Check",
        Card::Links => "Links",
    }
}

fn card(i: i32) -> Option<Card> {
    ALL.get(usize::try_from(i).ok()?).copied()
}

/// A changed arrangement: kept, saved (the next status refresh sends it to the account), the cards glide.
fn commit(ui: &MainWindow, arr: Arrangement) {
    layout::set_arrangement(arr);
    prefs::update(|p| p.cards = arr);
    layout::rearrange(ui, logical_size(ui).0);
}

/// The column a dragged card is over (its middle), and its place there among the other cards (by their middles).
fn drop_place(ui: &MainWindow, g: &layout::Geometry, dragged: Card, x: f32, y: f32, w: f32, h: f32) -> (usize, usize) {
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    let col = g
        .cols
        .iter()
        .enumerate()
        .min_by(|a, b| {
            let d = |c: &(f32, f32, Vec<Card>)| if cx < c.0 { c.0 - cx } else if cx > c.0 + c.1 { cx - c.0 - c.1 } else { 0.0 };
            d(a.1).total_cmp(&d(b.1))
        })
        .map(|(i, _)| i)
        .unwrap_or(0);
    let height = |c: Card| match c {
        Card::Upload => ui.get_h_upload(),
        Card::Notices => ui.get_h_notices(),
        Card::Settings => ui.get_h_settings(),
        Card::Recent => ui.get_h_recent(),
        Card::Check => ui.get_h_check(),
        Card::Links => ui.get_h_links(),
    };
    let Some(column) = g.cols.get(col) else { return (0, 0) };
    // the cards start where the first of them stands ("Your text" may be above them)
    let mut top = column.2.first().map(|c| ui_top(ui, g, *c)).unwrap_or(0.0);
    let mut index = 0;
    for c in column.2.iter().filter(|c| **c != dragged) {
        let hc = height(*c);
        if cy > top + hc / 2.0 {
            index += 1;
        }
        top += hc;
    }
    (col, index)
}

/// Where a card's top stands now (the sum of the cards above it, like `stack-y` in app.slint).
fn ui_top(ui: &MainWindow, g: &layout::Geometry, c: Card) -> f32 {
    let above = g.places[c as usize].above;
    let hs = [ui.get_h_upload(), ui.get_h_notices(), ui.get_h_settings(), ui.get_h_recent(), ui.get_h_check(), ui.get_h_links(), ui.get_h_write()];
    ui.get_page_pad() + hs.iter().enumerate().filter(|(i, _)| above & (1 << i) != 0).map(|(_, h)| *h).sum::<f32>()
}

pub fn setup(ui: &MainWindow) {
    let weak = ui.as_weak();
    ui.on_arrange_start(move || {
        let Some(ui) = weak.upgrade() else { return };
        layout::set_arranging(true);
        ui.set_arranging(true);
        layout::rearrange(&ui, logical_size(&ui).0);
    });
    let weak = ui.as_weak();
    ui.on_arrange_done(move || {
        let Some(ui) = weak.upgrade() else { return };
        layout::set_arranging(false);
        ui.set_arranging(false);
        layout::rearrange(&ui, logical_size(&ui).0);
    });
    let weak = ui.as_weak();
    ui.on_arrange_reset(move || {
        let Some(ui) = weak.upgrade() else { return };
        if layout::arrangement() != Arrangement::default() {
            commit(&ui, Arrangement::default());
        }
    });
    let weak = ui.as_weak();
    ui.on_arrange_step(move |c, act| {
        let (Some(ui), Some(c)) = (weak.upgrade(), card(c)) else { return };
        let lay = ui.get_lay();
        let mut arr = layout::arrangement();
        if arr.step(lay, c, act) {
            commit(&ui, arr);
        }
    });
    let weak = ui.as_weak();
    ui.on_arrange_add(move |c| {
        let (Some(ui), Some(c)) = (weak.upgrade(), card(c)) else { return };
        let mut arr = layout::arrangement();
        if arr.set_in_feed(c, true) {
            commit(&ui, arr);
        }
    });
    let weak = ui.as_weak();
    ui.on_arrange_drag(move |c, x, y, w, h| {
        let (Some(ui), Some(c)) = (weak.upgrade(), card(c)) else { return };
        let width = logical_size(&ui).0;
        let g = layout::compute_for(width, ui.get_text_side(), &layout::arrangement(), true);
        let (col, to) = drop_place(&ui, &g, c, x, y, w, h);
        let mut arr = layout::arrangement();
        if arr.place(g.lay, c, col, to) {
            commit(&ui, arr);
        }
    });
}
