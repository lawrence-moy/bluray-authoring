//! Glissement a la souris dans l'editeur de menus : enchainement deplacement, grille, reperes, groupe, rotation, lignes.
use bdauthor_core::cover::ShapeKind;
use bdauthor_core::design::{Item, Kind, Paint};
use bdauthor_core::editor::{marquee, DragAid, Handle, ItemDrag};

fn rect(x: i32, y: i32, w: i32, h: i32) -> Item { shape(ShapeKind::Rect, x, y, w, h) }
fn shape(kind: ShapeKind, x: i32, y: i32, w: i32, h: i32) -> Item {
    let mut it = Item::text("", x, y, w, h, 20);
    it.kind = Kind::Shape { shape: kind, paint: Paint::new(kind) };
    it
}
fn at(it: &Item) -> (i32, i32, i32, i32) { (it.x, it.y, it.w, it.h) }
fn free() -> DragAid { DragAid { scale: 1.0, ..DragAid::default() } }
fn guided() -> DragAid { DragAid { guides: true, ..free() } }
fn all(_: usize) -> bool { true }

/// Tire la poignee `h` du premier element de (dx, dy).
fn pull(items: &mut [Item], h: Handle, d: (f32, f32), aid: DragAid) -> (Option<i32>, Option<i32>) {
    ItemDrag::new(items, 0, h, (0.0, 0.0), &[], &all).update(items, &all, d, &aid).1
}

#[test]
fn a_move_snaps_to_other_items_unless_alt() {
    let items = || vec![rect(100, 100, 200, 100), rect(503, 600, 90, 90)];
    let mut v = items();
    assert_eq!((pull(&mut v, Handle::Body, (400.0, 50.0), guided()), at(&v[0])), ((Some(503), None), (503, 150, 200, 100)));
    let mut v = items();
    assert_eq!((pull(&mut v, Handle::Body, (400.0, 50.0), DragAid { alt: true, ..guided() }), at(&v[0])), ((None, None), (500, 150, 200, 100)));
    // la distance d'aimantation est en points d'ecran : plus courte quand l'apercu est agrandi
    let mut v = items();
    assert_eq!(pull(&mut v, Handle::Body, (400.0, 50.0), DragAid { scale: 4.0, ..guided() }), (None, None));
    // un element masque ou verrouille n'attire pas
    let mut v = items();
    let g = ItemDrag::new(&v, 0, Handle::Body, (0.0, 0.0), &[], &all);
    assert_eq!(g.update(&mut v, &|i| i != 1, (400.0, 50.0), &guided()), (true, (None, None)));
}

#[test]
fn a_group_follows_and_stays_on_screen() {
    let mut v = vec![rect(100, 100, 200, 100), rect(1700, 300, 100, 100), rect(400, 400, 50, 50), rect(600, 600, 50, 50)];
    // 2 : verrouille ; 3 : pas dans la selection
    let g = ItemDrag::new(&v, 0, Handle::Body, (0.0, 0.0), &[1, 2, 99], &|i| i != 2);
    for p in [(30.0, 10.0), (-20.0, 0.0), (300.0, 20.0)] { assert!(g.update(&mut v, &all, p, &free()).0); }
    assert_eq!(v.iter().map(|i| (i.x, i.y)).collect::<Vec<_>>(), [(400, 120), (1820, 320), (400, 400), (600, 600)]);
    v.clear();
    assert!(!g.update(&mut v, &all, (0.0, 0.0), &free()).0, "element supprime entre-temps");
}

#[test]
fn shift_keeps_proportions_and_ignores_guides() {
    let mut v = vec![rect(100, 100, 200, 100), rect(403, 700, 50, 50)];
    assert_eq!(pull(&mut v, Handle::BottomRight, (100.0, 0.0), DragAid { shift: true, ..guided() }), (None, None));
    assert_eq!(at(&v[0]), (100, 100, 300, 150));
    // un cote, lui, s'aimante meme avec Maj
    let mut v = vec![rect(100, 100, 200, 100), rect(403, 700, 50, 50)];
    assert_eq!(pull(&mut v, Handle::Right, (100.0, 0.0), DragAid { shift: true, ..guided() }), (Some(403), None));
    assert_eq!(at(&v[0]), (100, 100, 303, 100));
}

#[test]
fn a_rotated_item_snaps_by_its_bounding_box() {
    let mut it = rect(300, 300, 200, 100);
    it.rot = 90.0;
    assert_eq!(it.bbox(), (350, 250, 100, 200));
    let mut v = vec![it];
    // le rectangle englobant arrive a 3 du bord gauche de l'ecran
    assert_eq!(pull(&mut v, Handle::Body, (-347.0, 37.0), guided()), (Some(0), None));
    assert_eq!((v[0].bbox().0, at(&v[0])), (0, (-50, 337, 200, 100)));
}

#[test]
fn rotation_reports_only_real_changes() {
    let mut v = vec![rect(100, 100, 200, 200)];
    let g = ItemDrag::new(&v, 0, Handle::Rotate, (200.0, 50.0), &[], &all);
    assert!(g.update(&mut v, &all, (350.0, 198.0), &free()).0);
    assert_eq!(v[0].rot, 90.0, "aimante a 3 degres pres");
    assert!(!g.update(&mut v, &all, (350.0, 199.0), &free()).0);
}

#[test]
fn a_line_end_is_drawn_to_the_other_end_even_without_guides() {
    let mut v = vec![shape(ShapeKind::Line, 100, 100, 200, 50)];
    assert_eq!(pull(&mut v, Handle::BottomRight, (10.0, -45.0), free()), (None, Some(100)));
    assert_eq!(at(&v[0]), (100, 100, 210, 0));
    let mut v = vec![shape(ShapeKind::Line, 100, 100, 200, 50)];
    pull(&mut v, Handle::BottomRight, (10.0, -45.0), DragAid { alt: true, ..free() });
    assert_eq!(at(&v[0]), (100, 100, 210, 5));
}

#[test]
fn marquee_adds_touched_usable_items() {
    let v = [rect(0, 0, 100, 100), rect(200, 0, 100, 100), rect(400, 0, 100, 100), rect(50, 50, 20, 20)];
    assert_eq!(marquee(&v, &|i| i != 3, (250.0, 80.0), (10.0, 10.0), vec![2, 1]), [2, 1, 0]);
}

/// Element pose a moins de la taille minimale d'un bord (champs X et Y de l'inspecteur) : ses poignees ne plantent pas.
#[test]
fn handles_of_an_item_next_to_the_screen_edge() {
    use bdauthor_core::editor::{dragged_rect, dragged_rect_ratio};
    assert_eq!(dragged_rect((1910, 100, 100, 100), Handle::Right, 5.0, 0.0, 0, 16), (1910, 100, 16, 100));
    assert_eq!(dragged_rect((100, 1070, 100, 100), Handle::Bottom, 0.0, 5.0, 0, 16), (100, 1070, 100, 16));
    let all = [Handle::Left, Handle::Right, Handle::Top, Handle::Bottom, Handle::TopLeft, Handle::TopRight, Handle::BottomLeft, Handle::BottomRight];
    for x in [-50, 0, 5, 1910, 1920] { for y in [-50, 0, 5, 1070, 1080] { for w in [8, 100] { for h in all { for d in [-3000.0, 0.0, 3000.0] {
        for r in [dragged_rect((x, y, w, w), h, d, d, 0, 16), dragged_rect_ratio((x, y, w, w), h, d, d, 0, 16)] {
            assert!(r.2 > 0 && r.3 > 0, "{x} {y} {w} {h:?} {d} : {r:?}");
        }
    } } } } }
}
