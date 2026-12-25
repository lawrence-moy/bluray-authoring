//! Saisie du texte sur la feuille de la jaquette : curseur, selection, remplacement, mise en forme et champs.
use bdauthor_core::rich::{SpanStyle, TextSpan};
use bdauthor_core::text_cursor::{Caret, Carets, TextCursor, TextKey::*, TextKey};

/// Curseurs d'un texte a chasse fixe (10 par caractere, 20 par ligne) ; `fields` : rangs a l'interieur d'un champ.
fn carets(text: &str, fields: std::ops::Range<usize>) -> Carets {
    let (mut line, mut x, mut v) = (0, 0.0, Vec::new());
    for (r, c) in text.chars().map(Some).chain([None]).enumerate() {
        let y = line as f64 * 20.0;
        v.push((!fields.contains(&r)).then_some(Caret { line, along: x, top: (x as f64, y), bot: (x as f64, y + 15.0) }));
        if c == Some('\n') { line += 1; x = 0.0; } else { x += 10.0; }
    }
    Carets(v)
}

struct Ed { text: String, spans: Vec<TextSpan>, cur: TextCursor, fields: std::ops::Range<usize> }

impl Ed {
    fn new(text: &str, anchor: usize, caret: usize) -> Ed { Ed { text: text.into(), spans: vec![], cur: TextCursor::select(anchor, caret), fields: 0..0 } }
    fn press(&mut self, k: TextKey, shift: bool) -> bool {
        let g = carets(&self.text, self.fields.clone());
        self.cur.key(k, shift, &mut self.text, &mut self.spans, &g)
    }
    /// Curseur apres la suite de touches.
    fn after(&mut self, keys: &[TextKey]) -> usize { for &k in keys { self.press(k, false); } self.cur.caret }
}

#[test]
fn typing_replaces_the_selection() {
    let mut e = Ed::new("été chaud", 4, 9);
    assert_eq!(e.cur.selected(&e.text), "chaud");
    e.cur.insert(&mut e.text, &mut e.spans, "doux");
    assert_eq!((e.text.as_str(), e.cur), ("été doux", TextCursor::select(8, 8)));
    // selection faite de droite a gauche
    let mut e = Ed::new("abcd", 3, 1);
    assert!(e.press(Backspace, false));
    assert_eq!((e.text.as_str(), e.cur.caret), ("ad", 1));
}

#[test]
fn formatting_follows_the_text() {
    let mut e = Ed::new("un deux", 0, 0);
    e.spans = vec![TextSpan { start: 3, end: 7, style: SpanStyle { bold: Some(true), ..Default::default() } }];
    e.cur.insert(&mut e.text, &mut e.spans, "et ");
    assert_eq!((e.spans[0].start, e.spans[0].end), (6, 10));
}

#[test]
fn deleting_at_the_ends_does_nothing() {
    let mut e = Ed::new("ab", 0, 0);
    assert!(!e.press(Backspace, false));
    e.cur = TextCursor::select(2, 2);
    assert!(!e.press(Delete, false));
    assert_eq!(e.text, "ab");
}

#[test]
fn a_field_is_crossed_and_deleted_as_a_block() {
    let field = || { let mut e = Ed::new("a{titre}b", 1, 1); e.fields = 2..8; e };
    assert_eq!(field().after(&[Right]), 8);
    assert_eq!(field().after(&[Right, Left]), 1);
    let mut e = field();
    assert!(e.press(Delete, false));
    assert_eq!((e.text.as_str(), e.cur.caret), ("ab", 1));
}

#[test]
fn arrows_close_or_extend_the_selection() {
    assert_eq!(Ed::new("abcdef", 4, 2).after(&[Left]), 2);
    assert_eq!(Ed::new("abcdef", 2, 4).after(&[Left]), 2);
    assert_eq!(Ed::new("abcdef", 4, 2).after(&[Right]), 4);
    let mut e = Ed::new("abcdef", 2, 2);
    e.press(Right, true);
    e.press(Right, true);
    assert_eq!(e.cur.sel(), 2..4);
    e.press(SelectAll, false);
    assert_eq!(e.cur.sel(), 0..6);
}

#[test]
fn up_and_down_remember_the_column() {
    let text = "abcdef\nxy\nghijkl";
    // de la colonne 5, la ligne courte ne fait pas perdre la colonne
    assert_eq!(Ed::new(text, 5, 5).after(&[Down]), 9);
    assert_eq!(Ed::new(text, 5, 5).after(&[Down, Down]), 15);
    // un deplacement horizontal la fait oublier
    assert_eq!(Ed::new(text, 5, 5).after(&[Down, Left, Down]), 11);
    // au-dela de la premiere et de la derniere ligne : debut et fin du texte
    assert_eq!(Ed::new(text, 3, 3).after(&[Up]), 0);
    assert_eq!(Ed::new(text, 11, 11).after(&[Down]), 16);
}

#[test]
fn home_and_end_stay_on_the_line() {
    assert_eq!(Ed::new("abc\ndef", 5, 5).after(&[Home]), 4);
    assert_eq!(Ed::new("abc\ndef", 1, 1).after(&[End]), 3);
}

#[test]
fn the_mouse_picks_the_nearest_caret() {
    let g = carets("abc\ndef", 0..0);
    assert_eq!(g.nearest((21.0, 5.0)), Some(2));
    assert_eq!(g.nearest((-50.0, 90.0)), Some(4));
    assert_eq!(Carets::default().nearest((0.0, 0.0)), None);
}

#[test]
fn undo_moves_to_the_changed_place() {
    let mut c = TextCursor::select(0, 9);
    c.follow_change("un mot de trop", "un mot");
    assert_eq!(c, TextCursor::select(6, 6));
    let mut c = TextCursor::select(1, 3);
    c.follow_change("pareil", "pareil");
    assert_eq!(c.sel(), 1..3, "mise en forme seule : la selection reste");
}

/// Plusieurs touches dans la meme image : les curseurs dessines sont encore ceux du texte d'avant.
#[test]
fn keys_typed_faster_than_the_display_stay_inside_the_text() {
    let mut e = Ed::new("ab\ncdefgh", 3, 9);
    let old = carets(&e.text, 0..0);
    for (k, shift) in [(Backspace, false), (Up, false), (Right, false), (Down, false), (Down, true), (Backspace, false)] {
        e.cur.key(k, shift, &mut e.text, &mut e.spans, &old);
        assert!(e.cur.sel().end <= e.text.chars().count(), "{k:?} {:?}", e.cur);
    }
}
