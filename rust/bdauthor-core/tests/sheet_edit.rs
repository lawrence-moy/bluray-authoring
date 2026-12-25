//! Gestes de l'editeur de jaquette : saisie, deplacement, redimensionnement, rotation, lignes, selection, copies.
use bdauthor_core::cover::{Cover, CoverItem, CoverLayer, LineArrow, CoverKind, ShapeKind};
use bdauthor_core::rotate;
use bdauthor_core::sheet_edit::*;

fn rect(x: f64, y: f64, w: f64, h: f64) -> CoverItem { CoverItem::shape(ShapeKind::Rect, x, y, w, h) }
fn sheet(items: Vec<CoverItem>) -> Cover { Cover { items, ..Cover::default() } }
fn at(c: &Cover, i: usize) -> (f64, f64, f64, f64) { let it = &c.items[i]; (it.x, it.y, it.w, it.h) }

/// Tire la poignee `handle` du premier element de (dx, dy) mm.
fn pull(c: &mut Cover, handle: u8, d: (f64, f64), aid: Assist) -> (Option<f64>, Option<f64>) {
    let g = SheetDrag::new(&c.items, &c.layers, &[0], 0, handle, (0.0, 0.0));
    g.update(c, d, &aid).1
}

fn layers() -> Vec<CoverLayer> {
    let mut v = vec![CoverLayer::new("fond"), CoverLayer::new("masque"), CoverLayer::new("verrouille"), CoverLayer::new("devant")];
    v[1].visible = false;
    v[2].locked = true;
    v
}

#[test]
fn each_handle_keeps_the_opposite_side() {
    let expect = [
        (0, (25.0, 26.0, 40.0, 20.0)),
        (1, (25.0, 26.0, 35.0, 14.0)),
        (2, (20.0, 26.0, 45.0, 14.0)),
        (3, (25.0, 20.0, 35.0, 26.0)),
        (4, (20.0, 20.0, 45.0, 26.0)),
        (7, (25.0, 20.0, 35.0, 20.0)),
        (8, (20.0, 20.0, 45.0, 20.0)),
        (9, (20.0, 26.0, 40.0, 14.0)),
        (10, (20.0, 20.0, 40.0, 26.0)),
    ];
    for (h, want) in expect {
        let mut c = sheet(vec![rect(20.0, 20.0, 40.0, 20.0)]);
        pull(&mut c, h, (5.0, 6.0), Assist::default());
        assert_eq!(at(&c, 0), want, "poignee {h}");
    }
}

#[test]
fn an_item_never_gets_smaller_than_the_minimum() {
    for (h, d) in [(1, (500.0, 500.0)), (4, (-500.0, -500.0))] {
        let mut c = sheet(vec![rect(20.0, 20.0, 40.0, 20.0)]);
        pull(&mut c, h, d, Assist::default());
        let (x, y, w, ht) = at(&c, 0);
        assert_eq!((w, ht), (MIN_MM, MIN_MM));
        // le coin oppose n'a pas bouge
        assert_eq!(if h == 1 { (x + w, y + ht) } else { (x, y) }, if h == 1 { (60.0, 40.0) } else { (20.0, 20.0) });
    }
}

#[test]
fn shift_keeps_the_proportions() {
    let mut c = sheet(vec![rect(20.0, 20.0, 40.0, 20.0)]);
    pull(&mut c, 1, (-20.0, 0.0), Assist { shift: true, guides: Some(5.0), grid: Some(7.0), ..Assist::default() });
    assert_eq!(at(&c, 0), (0.0, 10.0, 60.0, 30.0));
}

#[test]
fn a_rotated_item_is_resized_along_its_own_axes() {
    let mut it = rect(20.0, 20.0, 40.0, 20.0);
    it.rot = 90.0;
    let left = rotate::frame_point((20.0, 20.0, 40.0, 20.0), 90.0, 0.0, 0.5);
    let mut c = sheet(vec![it]);
    // bord « droit » a plat : en bas a l'ecran ; tirer vers le bas l'allonge
    pull(&mut c, 8, (0.0, 10.0), Assist { guides: Some(5.0), ..Assist::default() });
    let f = at(&c, 0);
    assert_eq!((f.2, f.3), (50.0, 20.0));
    let after = rotate::frame_point(f, 90.0, 0.0, 0.5);
    assert!((after.0 - left.0).abs() < 0.011 && (after.1 - left.1).abs() < 0.011, "{after:?} {left:?}");
}

#[test]
fn moves_snap_to_other_items_then_to_the_grid() {
    let items = || sheet(vec![rect(20.0, 20.0, 10.0, 10.0), rect(80.3, 90.0, 7.0, 7.0)]);
    let aid = Assist { guides: Some(1.0), grid: Some(5.0), ..Assist::default() };
    // abscisse aimantee au bord de l'autre element, ordonnee sur la grille
    let mut c = items();
    let s = pull(&mut c, 0, (60.0, 33.0), aid);
    assert_eq!((s, at(&c, 0)), ((Some(80.3), None), (80.3, 55.0, 10.0, 10.0)));
    // Alt : ni l'un ni l'autre
    let mut c = items();
    let s = pull(&mut c, 0, (60.0, 33.0), Assist { alt: true, ..aid });
    assert_eq!((s, at(&c, 0)), ((None, None), (80.0, 53.0, 10.0, 10.0)));
    // un element masque n'attire pas
    let mut c = items();
    c.layers = layers();
    c.items[1].layer = 1;
    let s = pull(&mut c, 0, (60.0, 33.0), aid);
    assert_eq!((s, at(&c, 0)), ((None, None), (80.0, 55.0, 10.0, 10.0)));
}

#[test]
fn a_group_moves_together_without_its_locked_items() {
    let mut c = sheet(vec![rect(10.0, 10.0, 10.0, 10.0), rect(50.0, 50.0, 5.0, 5.0), rect(70.0, 70.0, 5.0, 5.0)]);
    c.layers = layers();
    c.items[2].layer = 2;
    let g = SheetDrag::new(&c.items, &c.layers, &[0, 1, 2], 0, 0, (0.0, 0.0));
    // plusieurs images de suite : toujours depuis le depart
    for p in [(3.0, 3.0), (-2.0, 9.0), (4.0, -5.0)] { assert!(g.update(&mut c, p, &Assist::default()).0); }
    assert!(!g.update(&mut c, (4.0, -5.0), &Assist::default()).0, "rien n'a change");
    assert_eq!([at(&c, 0).0, at(&c, 0).1, at(&c, 1).0, at(&c, 1).1, at(&c, 2).0, at(&c, 2).1], [14.0, 5.0, 54.0, 45.0, 70.0, 70.0]);
    // element supprime entre-temps : sans effet
    c.items.clear();
    assert!(!g.update(&mut c, (9.0, 9.0), &Assist::default()).0);
}

#[test]
fn rotation_follows_the_pointer() {
    let turn = |to: (f64, f64), shift, alt| {
        let mut c = sheet(vec![rect(0.0, 0.0, 20.0, 20.0)]);
        // depart au-dessus du centre (10, 10)
        SheetDrag::new(&c.items, &c.layers, &[0], 0, 11, (10.0, -10.0)).update(&mut c, to, &Assist { shift, alt, ..Assist::default() });
        c.items[0].rot
    };
    assert_eq!(turn((30.0, -10.0), false, false), 45.0);
    assert_eq!(turn((30.0, 9.0), false, false), 90.0, "aimante a 3 degres pres");
    assert!((turn((30.0, 9.0), false, true) - 87.14).abs() < 0.01, "Alt : libre");
    assert_eq!(turn((30.0, -5.0), true, false), 60.0, "Maj : pas de 15 degres");
}

#[test]
fn line_ends_snap_and_keep_their_arrow() {
    let line = || {
        let mut l = CoverItem::shape(ShapeKind::Line, 20.0, 20.0, 40.0, 10.0);
        if let CoverKind::Shape { arrow, .. } = &mut l.kind { *arrow = LineArrow::End; }
        sheet(vec![l])
    };
    // a la hauteur de l'autre bout : ligne horizontale exacte
    let mut c = line();
    let s = pull(&mut c, 6, (61.7, 20.4), Assist { guides: Some(0.5), ..Assist::default() });
    assert_eq!((s.1, at(&c, 0)), (Some(20.0), (20.0, 20.0, 41.7, 0.0)));
    // Maj : 45 degres
    let mut c = line();
    pull(&mut c, 6, (40.0, 41.0), Assist { shift: true, ..Assist::default() });
    let (_, _, w, h) = at(&c, 0);
    assert!((w - h).abs() < 0.011 && w > 20.0);
    // le bout tire passe de l'autre cote : la pointe le suit
    let mut c = line();
    pull(&mut c, 6, (5.0, 25.0), Assist::default());
    assert!(matches!(c.items[0].kind, CoverKind::Shape { arrow: LineArrow::Start, .. }));
}

#[test]
fn hit_takes_the_front_usable_item() {
    let mut items: Vec<CoverItem> = (0..4).map(|l| { let mut it = rect(10.0, 10.0, 20.0, 20.0); it.layer = l; it }).collect();
    assert_eq!(hit(&items, &layers(), (15.0, 15.0), 1.0), Some(3));
    items.pop();
    assert_eq!(hit(&items, &layers(), (15.0, 15.0), 1.0), Some(0), "calques masque et verrouille ignores");
    assert_eq!(hit(&items, &layers(), (31.0, 15.0), 1.0), None);
    // une ligne se saisit pres du trait, pas dans son cadre
    let line = [CoverItem::shape(ShapeKind::Line, 0.0, 0.0, 40.0, 40.0)];
    assert_eq!(hit(&line, &[], (20.0, 20.5), 1.0), Some(0));
    assert_eq!(hit(&line, &[], (30.0, 10.0), 1.0), None);
    assert_eq!(hit(&line, &[], (42.0, 42.0), 1.0), None, "au-dela du bout");
}

#[test]
fn marquee_adds_touched_items_to_the_selection() {
    let mut items = vec![rect(0.0, 0.0, 10.0, 10.0), rect(20.0, 0.0, 10.0, 10.0), rect(40.0, 0.0, 10.0, 10.0), rect(5.0, 5.0, 5.0, 5.0)];
    items[3].layer = 2;
    assert_eq!(marquee(&items, &layers(), (25.0, 8.0), (-1.0, 2.0), vec![2, 1]), vec![2, 1, 0], "dans les deux sens, sans doublon ni verrouille");
}

#[test]
fn copies_nudge_and_names() {
    let mut c = sheet(vec![rect(10.0, 10.0, 5.0, 5.0), rect(20.0, 20.0, 5.0, 5.0)]);
    c.items[0].name = "Logo".into();
    c.items[0].layer = 6;
    let src = c.items.clone();
    assert_eq!(add_copies(&mut c, &src, 5.0), vec![2, 3]);
    assert_eq!(add_copies(&mut c, &src[..1], 10.0), vec![4]);
    assert_eq!((c.items[2].x, c.items[2].layer, c.items[2].name.as_str()), (15.0, 0, "Logo (copy)"));
    assert_eq!((c.items[3].name.as_str(), c.items[4].name.as_str()), ("", "Logo (copy 2)"));
    assert_eq!(unique_copy_name("Logo (copy 2)", &c.items), "Logo (copy 3)");
    c.layers = layers();
    c.items[1].layer = 2;
    assert!(nudge(&mut c, &[1, 2, 99], (0.1, -0.5)));
    assert_eq!((at(&c, 1).0, at(&c, 2).0, at(&c, 2).1), (20.0, 15.1, 14.5));
    assert!(!nudge(&mut c, &[1], (1.0, 0.0)), "verrouille");
}

#[test]
fn double_click_selects_a_word() {
    assert_eq!(word_around("Le grand été", 5), (3, 8));
    assert_eq!(word_around("Le grand été", 12), (9, 12), "fin du texte");
    assert_eq!(word_around("a  b", 2), (2, 2));
    assert_eq!(word_around("", 3), (0, 0));
}
