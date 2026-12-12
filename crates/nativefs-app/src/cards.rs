//! The card arrangement of the main window, shared with the web (Settings > Layout > Arrange cards, the web's
//! `02-views.js`): every card can stand in any column at any place. Three columns from 1200 px, two from 900 px, each
//! arranged on its own (two follow three until they are arranged themselves); below 900 px one "feed", where Settings
//! and File Check can be added as cards. Kept in `app-prefs.json` and synced as the web's `tvfs_card_layout` (same
//! JSON), so the web and the app show the same arrangement.

use serde_json::{json, Value};

/// The cards that can be arranged, in the order of their bits in [`crate::layout::Place::above`] (the Text mode's
/// "Your text" card is not arranged: it sits on top of the column beside the upload card, see `layout.rs`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Card {
    Upload = 0,
    Notices = 1,
    Settings = 2,
    Recent = 3,
    Check = 4,
    Links = 5,
}

pub const ALL: [Card; 6] = [Card::Upload, Card::Notices, Card::Settings, Card::Recent, Card::Check, Card::Links];
/// What each column count can show (phones have the links in the notices card; Settings is a page at two columns).
pub const THREE: [Card; 6] = ALL;
pub const TWO: [Card; 5] = [Card::Upload, Card::Notices, Card::Recent, Card::Check, Card::Links];
pub const FEED: [Card; 5] = [Card::Upload, Card::Notices, Card::Settings, Card::Recent, Card::Check];

impl Card {
    /// The web's name of the card.
    pub fn key(self) -> &'static str {
        match self {
            Card::Upload => "upload",
            Card::Notices => "notices",
            Card::Settings => "settings",
            Card::Recent => "recent",
            Card::Check => "check",
            Card::Links => "links",
        }
    }
    pub fn from_key(k: &str) -> Option<Card> {
        ALL.into_iter().find(|c| c.key() == k)
    }
    pub fn from_index(i: i32) -> Option<Card> {
        ALL.into_iter().find(|c| *c as i32 == i)
    }
}

const BREAK: u8 = 0xFF;
const NONE: u8 = 0xFE;

/// Columns of cards in a fixed-size form (so the preferences stay `Copy`): the cards in order with a break between
/// two columns.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cols([u8; 8]);

impl Cols {
    pub fn new(cols: &[Vec<Card>]) -> Cols {
        let mut a = [NONE; 8];
        let mut i = 0;
        for (n, col) in cols.iter().enumerate() {
            if n > 0 && i < 8 {
                a[i] = BREAK;
                i += 1;
            }
            for c in col {
                if i < 8 {
                    a[i] = *c as u8;
                    i += 1;
                }
            }
        }
        Cols(a)
    }
    pub fn get(&self) -> Vec<Vec<Card>> {
        let mut out = vec![Vec::new()];
        for b in self.0 {
            match b {
                NONE => break,
                BREAK => out.push(Vec::new()),
                b => {
                    if let Some(c) = Card::from_index(b as i32) {
                        out.last_mut().unwrap().push(c);
                    }
                }
            }
        }
        out
    }
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Arrangement {
    pub three: Cols,
    pub two: Option<Cols>,
    pub feed: Cols,
}

impl Default for Arrangement {
    fn default() -> Self {
        Arrangement {
            three: Cols::new(&[vec![Card::Settings], vec![Card::Upload, Card::Notices], vec![Card::Recent, Card::Check, Card::Links]]),
            two: None,
            feed: Cols::new(&[vec![Card::Upload, Card::Recent, Card::Notices]]),
        }
    }
}

/// The column counts: 2 = three columns, 1 = two, 0 = the phone feed (the `lay` of `layout.rs`).
pub fn max_columns(lay: i32) -> usize {
    match lay {
        2 => 3,
        1 => 2,
        _ => 1,
    }
}

fn valid(cols: &[Vec<Card>], set: &[Card], max: usize) -> bool {
    if cols.is_empty() || cols.len() > max {
        return false;
    }
    let all: Vec<Card> = cols.iter().flatten().copied().collect();
    all.len() == set.len() && set.iter().all(|c| all.iter().filter(|x| *x == c).count() == 1)
}

fn feed_valid(feed: &[Card]) -> bool {
    feed.contains(&Card::Upload) && feed.iter().all(|c| FEED.contains(c)) && feed.iter().enumerate().all(|(i, c)| feed.iter().position(|x| x == c) == Some(i))
}

/// Two columns that were not arranged at that width: the three-column arrangement without Settings, with the two
/// columns beside the upload card's one put together.
fn two_from(three: &[Vec<Card>]) -> Vec<Vec<Card>> {
    let cols: Vec<Vec<Card>> = three
        .iter()
        .map(|c| c.iter().copied().filter(|k| *k != Card::Settings).collect::<Vec<_>>())
        .filter(|c| !c.is_empty())
        .collect();
    if cols.len() < 3 {
        return cols;
    }
    let u = cols.iter().position(|c| c.contains(&Card::Upload)).unwrap_or(1);
    let cat = |a: &Vec<Card>, b: &Vec<Card>| a.iter().chain(b).copied().collect::<Vec<_>>();
    match u {
        0 => vec![cols[0].clone(), cat(&cols[1], &cols[2])],
        2 => vec![cat(&cols[0], &cols[1]), cols[2].clone()],
        _ => vec![cols[1].clone(), cat(&cols[0], &cols[2])],
    }
}

impl Arrangement {
    /// The columns of a column count (empty ones included).
    pub fn columns(&self, lay: i32) -> Vec<Vec<Card>> {
        match lay {
            2 => self.three.get(),
            1 => self.two.map(|c| c.get()).unwrap_or_else(|| two_from(&self.three.get())),
            _ => self.feed.get(),
        }
    }
    /// Store the columns of a column count (two columns keep their own arrangement from then on).
    pub fn set_columns(&mut self, lay: i32, cols: &[Vec<Card>]) {
        match lay {
            2 => self.three = Cols::new(cols),
            1 => self.two = Some(Cols::new(cols)),
            _ => self.feed = Cols::new(&cols[..1]),
        }
    }

    /// The columns being arranged at a column count: every column of it, empty ones too.
    pub fn working(&self, lay: i32) -> Vec<Vec<Card>> {
        let mut cols = self.columns(lay);
        while cols.len() < max_columns(lay) {
            cols.push(Vec::new());
        }
        cols
    }

    /// Put a card into column `col` at place `to` (counted without the card itself); false when nothing changed.
    pub fn place(&mut self, lay: i32, card: Card, col: usize, to: usize) -> bool {
        let mut cols = self.working(lay);
        let Some((c, i)) = cols.iter().enumerate().find_map(|(c, k)| k.iter().position(|x| *x == card).map(|i| (c, i))) else {
            return false;
        };
        if col >= cols.len() {
            return false;
        }
        let before = cols.clone();
        cols[c].remove(i);
        let to = to.min(cols[col].len());
        cols[col].insert(to, card);
        if cols == before {
            return false;
        }
        self.set_columns(lay, &cols);
        true
    }

    /// The editor's arrows: 1 left, 2 up, 4 down, 8 right, 16 remove (phone feed); what each card can do now.
    pub fn moves(&self, lay: i32) -> [i32; 6] {
        let mut out = [0; 6];
        let cols = self.working(lay);
        for (c, col) in cols.iter().enumerate() {
            for (i, k) in col.iter().enumerate() {
                let mut m = 0;
                if lay >= 1 && c > 0 {
                    m |= 1;
                }
                if i > 0 {
                    m |= 2;
                }
                if i + 1 < col.len() {
                    m |= 4;
                }
                if lay >= 1 && c + 1 < cols.len() {
                    m |= 8;
                }
                if lay == 0 && *k != Card::Upload {
                    m |= 16;
                }
                out[*k as usize] = m;
            }
        }
        out
    }

    /// One arrow of the editor (the bits of [`Arrangement::moves`]).
    pub fn step(&mut self, lay: i32, card: Card, act: i32) -> bool {
        if self.moves(lay)[card as usize] & act == 0 {
            return false;
        }
        let cols = self.working(lay);
        let Some((c, i)) = cols.iter().enumerate().find_map(|(c, k)| k.iter().position(|x| *x == card).map(|i| (c, i))) else {
            return false;
        };
        match act {
            1 => self.place(lay, card, c - 1, i),
            2 => self.place(lay, card, c, i - 1),
            4 => self.place(lay, card, c, i + 1),
            8 => self.place(lay, card, c + 1, i),
            16 => self.set_in_feed(card, false),
            _ => false,
        }
    }

    /// Cards that can be added to the phone feed (not in it now).
    pub fn feed_missing(&self) -> Vec<Card> {
        let feed = &self.feed.get()[0];
        FEED.into_iter().filter(|c| !feed.contains(c)).collect()
    }

    /// Add a card to the end of the phone feed, or take it out (never Upload).
    pub fn set_in_feed(&mut self, card: Card, on: bool) -> bool {
        if !FEED.contains(&card) || (card == Card::Upload && !on) {
            return false;
        }
        let mut feed: Vec<Card> = self.feed.get()[0].iter().copied().filter(|c| *c != card).collect();
        if on {
            feed.push(card);
        }
        let new = Cols::new(&[feed]);
        let changed = new != self.feed;
        self.feed = new;
        changed
    }

    /// From the web's `tvfs_card_layout` (its second format, or the first one, which only ordered whole columns).
    /// Anything that does not make sense gives the default for that part.
    pub fn from_web(text: &str) -> Arrangement {
        let mut out = Arrangement::default();
        let Ok(v) = serde_json::from_str::<Value>(text) else { return out };
        let list = |v: &Value| -> Option<Vec<Card>> { v.as_array()?.iter().map(|k| k.as_str().and_then(Card::from_key)).collect() };
        let cols = |v: &Value| -> Option<Vec<Vec<Card>>> { v.as_array()?.iter().map(list).collect() };
        if v.get("v").and_then(Value::as_i64) == Some(2) {
            if let Some(c) = v.get("three").and_then(cols).filter(|c| valid(c, &THREE, 3)) {
                out.three = Cols::new(&c);
            }
            if let Some(c) = v.get("two").and_then(cols).filter(|c| valid(c, &TWO, 2)) {
                out.two = Some(Cols::new(&c));
            }
            if let Some(f) = v.get("feed").and_then(list).filter(|f| feed_valid(f)) {
                out.feed = Cols::new(&[f]);
            }
            return out;
        }
        let words = |k: &str| -> Option<Vec<String>> { v.get(k)?.as_array()?.iter().map(|x| x.as_str().map(str::to_owned)).collect() };
        let same = |a: &Option<Vec<String>>, b: &[&str]| a.as_ref().is_some_and(|a| a.len() == b.len() && b.iter().all(|x| a.iter().any(|y| y == x)));
        let (c, s, m) = (words("cols"), words("side"), words("mobile"));
        if same(&c, &["settings", "upload", "side"]) && same(&s, &["recent", "check", "links"]) {
            let side: Vec<Card> = s.unwrap().iter().filter_map(|k| Card::from_key(k)).collect();
            let three: Vec<Vec<Card>> = c
                .unwrap()
                .iter()
                .map(|k| match k.as_str() {
                    "settings" => vec![Card::Settings],
                    "upload" => vec![Card::Upload, Card::Notices],
                    _ => side.clone(),
                })
                .collect();
            out.three = Cols::new(&three);
        }
        if same(&m, &["upload", "recent", "settings"]) {
            let feed: Vec<Card> = m.unwrap().iter().filter_map(|k| Card::from_key(if k == "settings" { "notices" } else { k })).collect();
            out.feed = Cols::new(&[feed]);
        }
        out
    }

    /// The web's JSON (`JSON.stringify` of its layout object, same key order), or None for the default (the web then
    /// keeps no key either).
    pub fn to_web(self) -> Option<String> {
        if self == Arrangement::default() {
            return None;
        }
        let keys = |c: &[Card]| c.iter().map(|k| k.key()).collect::<Vec<_>>();
        let cols = |c: Vec<Vec<Card>>| c.iter().map(|c| keys(c)).collect::<Vec<_>>();
        let two = self.two.map(|c| cols(c.get()));
        let feed = keys(&self.feed.get()[0]);
        // serde_json keeps the key order of `json!` only with `preserve_order`; written by hand instead
        Some(format!(
            "{{\"v\":2,\"three\":{},\"two\":{},\"feed\":{}}}",
            json!(cols(self.three.get())),
            two.map(|t| json!(t).to_string()).unwrap_or_else(|| "null".into()),
            json!(feed)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Card::*;

    #[test]
    fn default_matches_the_web() {
        let a = Arrangement::default();
        assert_eq!(a.columns(2), vec![vec![Settings], vec![Upload, Notices], vec![Recent, Check, Links]]);
        assert_eq!(a.columns(1), vec![vec![Upload, Notices], vec![Recent, Check, Links]]);
        assert_eq!(a.columns(0), vec![vec![Upload, Recent, Notices]]);
        assert_eq!(a.to_web(), None);
    }

    #[test]
    fn web_json_round_trip() {
        let web = r#"{"v":2,"three":[["check","settings"],["upload","notices"],["recent","links"]],"two":null,"feed":["upload","check","recent","notices"]}"#;
        let a = Arrangement::from_web(web);
        assert_eq!(a.columns(2), vec![vec![Check, Settings], vec![Upload, Notices], vec![Recent, Links]]);
        assert_eq!(a.columns(1), vec![vec![Upload, Notices], vec![Check, Recent, Links]]);
        assert_eq!(a.columns(0), vec![vec![Upload, Check, Recent, Notices]]);
        assert_eq!(a.to_web().as_deref(), Some(web));
        let empty = r#"{"v":2,"three":[["upload","notices","settings"],[],["recent","check","links"]],"two":[["upload","recent","check","links","notices"]],"feed":["upload"]}"#;
        assert_eq!(Arrangement::from_web(empty).to_web().as_deref(), Some(empty));
    }

    #[test]
    fn editor_moves() {
        // three columns: Recent to the middle column (same place in it: on top), then on top of the left one
        let mut a = Arrangement::default();
        assert_eq!(a.moves(2)[Recent as usize], 1 | 4);
        assert!(a.step(2, Recent, 1));
        assert_eq!(a.columns(2), vec![vec![Settings], vec![Recent, Upload, Notices], vec![Check, Links]]);
        assert!(a.place(2, Recent, 0, 0));
        assert_eq!(a.columns(2), vec![vec![Recent, Settings], vec![Upload, Notices], vec![Check, Links]]);
        assert!(!a.place(2, Recent, 0, 0));
        // two columns get their own arrangement on the first change there
        assert_eq!(a.two, None);
        assert!(a.step(1, Upload, 4));
        assert_eq!(a.columns(1), vec![vec![Notices, Upload], vec![Recent, Check, Links]]);
        assert_eq!(a.columns(2)[0], vec![Recent, Settings]);
        // a column can be emptied (it is gone outside the editor)
        assert!(a.place(2, Settings, 2, 0) && a.place(2, Recent, 2, 0));
        assert_eq!(a.columns(2)[0], Vec::<Card>::new());
        // the phone feed: add / remove, never Upload
        assert_eq!(a.feed_missing(), vec![Settings, Check]);
        assert!(a.set_in_feed(Check, true));
        assert_eq!(a.columns(0), vec![vec![Upload, Recent, Notices, Check]]);
        assert_eq!(a.moves(0)[Upload as usize] & 16, 0);
        assert!(a.step(0, Recent, 16) && !a.set_in_feed(Upload, false));
        assert_eq!(a.columns(0), vec![vec![Upload, Notices, Check]]);
    }

    #[test]
    fn first_web_format_and_nonsense() {
        let a = Arrangement::from_web(r#"{"cols":["side","upload","settings"],"side":["links","recent","check"],"mobile":["recent","upload","settings"]}"#);
        assert_eq!(a.columns(2), vec![vec![Links, Recent, Check], vec![Upload, Notices], vec![Settings]]);
        assert_eq!(a.columns(0), vec![vec![Recent, Upload, Notices]]);
        let b = Arrangement::from_web(r#"{"v":2,"three":[["upload"],["upload"]],"two":[["nope"]],"feed":["recent"]}"#);
        assert_eq!(b, Arrangement::default());
        assert_eq!(Arrangement::from_web("nonsense"), Arrangement::default());
    }
}
