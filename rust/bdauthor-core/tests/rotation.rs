//! Rotation libre des elements : geometrie, image tournee, fichiers (jaquette et menu), souris de l'editeur de menu.
use bdauthor_core::cover::{rotate_quarters, Cover, CoverItem};
use bdauthor_core::design::{Item, PageDesign};
use bdauthor_core::editor::{dragged_rotated, hit_test, keep_in_plane, rotate_handle, Handle};
use bdauthor_core::json::{parse, Value};
use bdauthor_core::palette::RgbaImage;
use bdauthor_core::rotate::*;

fn close(a: (f64, f64), b: (f64, f64)) -> bool { (a.0 - b.0).abs() < 1e-6 && (a.1 - b.1).abs() < 1e-6 }

#[test]
fn angles_and_geometry() {
    assert_eq!(norm(270.0), -90.0);
    assert_eq!(norm(-180.0), 180.0);
    assert_eq!(norm(725.004), 5.0);
    assert_eq!(norm(f64::NAN), 0.0);
    assert_eq!(snap(52.0, 15.0), 45.0);
    assert!(!is_rotated(360.0) && is_rotated(0.5));
    // sens horaire a l'ecran (y vers le bas) : le haut passe a droite
    assert!(close(rotate_pt((0.0, -10.0), (0.0, 0.0), 90.0), (10.0, 0.0)));
    // quart de tour : largeur et hauteur echangees autour du meme centre
    let b = bbox((0.0, 0.0, 100.0, 20.0), 90.0);
    assert!(close((b.0, b.1), (40.0, -40.0)) && close((b.2, b.3), (20.0, 100.0)), "{b:?}");
    assert_eq!(bbox_i((0, 0, 100, 20), 90.0), (40, -40, 20, 100));
    // un point dans le cadre tourne, hors du cadre a plat, et l'inverse
    assert!(contains((0.0, 0.0, 100.0, 20.0), 90.0, (50.0, -30.0), 0.0));
    assert!(!contains((0.0, 0.0, 100.0, 20.0), 90.0, (5.0, 10.0), 0.0));
    assert_eq!(handle_angle((0.0, 0.0), (10.0, 0.0)), 90.0);
    assert_eq!(handle_angle((0.0, 0.0), (0.0, -10.0)), 0.0);
    // redimensionnement dans le repere de l'element : le bord gauche (a plat) reste au meme endroit a l'ecran
    let orig = (0.0, 0.0, 100.0, 20.0);
    let placed = place_local(orig, 90.0, (0.0, 0.0, 150.0, 20.0));
    assert!(close(frame_point(placed, 90.0, 0.0, 0.5), frame_point(orig, 90.0, 0.0, 0.5)));
}

#[test]
fn image_rotation() {
    let mut im = RgbaImage::new(40, 10);
    for y in 0..10 { for x in 0..40 { im.set(x, y, [200, (x * 6) as u8, 50, 255]); } }
    // quart de tour exact : sans lissage, comme `rotate_quarters`
    let (r, off) = rotate_image(&im, 90.0, (20.0, 5.0));
    assert_eq!(r, rotate_quarters(&im, 1));
    assert_eq!(off, (15, -15));
    // angle quelconque : image plus grande, coins transparents, centre conserve
    let (r, off) = rotate_image(&im, 30.0, (20.0, 5.0));
    assert!(r.width >= 39 && r.height >= 28, "{} x {}", r.width, r.height);
    assert_eq!(r.pixel(0, 0)[3], 0);
    let (cx, cy) = ((20 - off.0) as u32, (5 - off.1) as u32);
    let p = r.pixel(cx, cy);
    assert_eq!(p[3], 255);
    assert!((p[1] as i32 - 120).abs() <= 8, "{p:?}");
    // rien de change sans rotation
    assert_eq!(rotate_image(&im, 0.0, (3.0, 3.0)), (im.clone(), (0, 0)));
}

#[test]
fn cover_angle_saved_and_old_quarter_turns_converted() {
    // fichier d'une version precedente : quart de tour, cadre deja tourne (celui de la tranche, debout)
    let old = parse(r##"{"items": [{"type": "texte", "text": "Tranche", "size_pt": 18, "color": "#ffffff", "align": "centre", "x": 129, "y": 0, "w": 14, "h": 148, "rotation": 90}]}"##).unwrap();
    let c = Cover::from_value(Some(&old)).unwrap();
    let it = &c.items[0];
    assert_eq!((it.x, it.y, it.w, it.h, it.rot), (62.0, 67.0, 148.0, 14.0, 90.0));
    // meme place a l'ecran
    let b = bbox((it.x, it.y, it.w, it.h), it.rot);
    assert!(close((b.0, b.1), (129.0, 0.0)) && close((b.2, b.3), (14.0, 148.0)), "{b:?}");
    // reecrit avec la nouvelle cle, relu a l'identique
    let v = c.to_value().unwrap().to_pretty();
    assert!(v.contains("\"angle\": 90") && !v.contains("\"rotation\""), "{v}");
    assert_eq!(Cover::from_value(Some(&parse(&v).unwrap())).unwrap(), c);
    // angle libre ; une ligne ne garde pas d'angle
    let mut c = Cover::default();
    let mut t = CoverItem::text("Titre", 10.0, 20.0, 80.0, 15.0, 24.0);
    t.rot = 17.5;
    c.items.push(t);
    let mut l = CoverItem::shape(bdauthor_core::cover::ShapeKind::Line, 0.0, 0.0, 30.0, 10.0);
    l.rot = 40.0;
    c.items.push(l);
    let back = Cover::from_value(c.to_value().as_ref()).unwrap();
    assert_eq!((back.items[0].rot, back.items[1].rot), (17.5, 0.0));
}

#[test]
fn rotated_cover_item_is_drawn_around_its_centre() {
    let mut c = Cover::default();
    let mut t = CoverItem::shape(bdauthor_core::cover::ShapeKind::Rect, 50.0, 60.0, 40.0, 10.0);
    t.rot = 45.0;
    c.items.push(t);
    let l = c.layout(100, std::path::Path::new("."));
    let (d, sp) = &l.items[0];
    assert_eq!(sp.deg, 45.0);
    let f = 100.0 / 25.4;
    assert!((sp.cx - (3.0 + 70.0) * f).abs() <= 1.0 && (sp.cy - (3.0 + 65.0) * f).abs() <= 1.0);
    // le rectangle englobant (plus haut que le cadre a plat) contient le pivot
    let (x, y, w, h) = sp.bbox(d.rect(), 0);
    assert!(h > d.rect().3 && (x as f64) < sp.cx && ((x + w) as f64) > sp.cx && (y as f64) < sp.cy && ((y + h) as f64) > sp.cy);
}

#[test]
fn menu_angle_saved() {
    let mut it = Item::text("Titre", 100, 100, 400, 80, 40);
    it.rot = -30.0;
    let mut line = Item::shape(bdauthor_core::cover::ShapeKind::Line, 100, 300, 200, 50);
    line.rot = 20.0;
    let d = PageDesign { items: vec![it, line], ..Default::default() };
    let v = d.to_value();
    let items = v.get("items").and_then(Value::as_array).unwrap();
    assert_eq!(items[0].get("angle").and_then(Value::as_f64), Some(-30.0));
    assert!(items[1].get("angle").is_none(), "une ligne ne tourne pas");
    let back = PageDesign::from_value(&v).unwrap();
    assert_eq!((back.items[0].rot, back.items[1].rot), (-30.0, 0.0));
    assert!(back.items[0].is_rotated() && !back.items[1].is_rotated());
    // un element non tourne n'ecrit pas d'angle
    let plain = PageDesign { items: vec![Item::text("x", 0, 0, 100, 50, 30)], ..Default::default() }.to_value();
    assert!(plain.get("items").and_then(Value::as_array).unwrap()[0].get("angle").is_none());
}

#[test]
fn menu_mouse_on_rotated_item() {
    // bandeau 400 x 40 centre en (500, 500), tourne d'un quart de tour : debout, de y = 300 a 700
    let mut it = Item::shape(bdauthor_core::cover::ShapeKind::Rect, 300, 480, 400, 40);
    it.rot = 90.0;
    assert_eq!(it.bbox(), (480, 300, 40, 400));
    let items = vec![it.clone()];
    assert_eq!(hit_test(&items, 500.0, 320.0, None, 8.0), Some((0, Handle::Body)), "dans le bandeau debout");
    assert_eq!(hit_test(&items, 320.0, 500.0, None, 8.0), None, "dans le cadre a plat mais hors du bandeau");
    // poignees sur le cadre tourne : le bord « droit » a plat est en bas
    assert_eq!(hit_test(&items, 500.0, 700.0, Some(0), 8.0), Some((0, Handle::Right)));
    let (rx, ry) = rotate_handle(&it, 8.0);
    assert!((ry - 500.0).abs() < 0.5 && rx > 520.0, "poignee de rotation a droite : {rx} {ry}");
    assert_eq!(hit_test(&items, rx, ry, Some(0), 8.0), Some((0, Handle::Rotate)));
    // tirer le bord bas de 100 vers le bas allonge l'element de 100, le haut ne bouge pas
    let r = dragged_rotated(&it, Handle::Right, 0.0, 100.0, 0, 16, false);
    let mut moved = it.clone();
    (moved.x, moved.y, moved.w, moved.h) = r;
    assert_eq!(moved.w, 500);
    assert_eq!(moved.bbox(), (480, 300, 40, 500));
    // deplacement : le rectangle englobant reste dans l'ecran
    let r = dragged_rotated(&it, Handle::Body, 0.0, -1000.0, 0, 16, false);
    (moved.x, moved.y, moved.w, moved.h) = r;
    assert_eq!(moved.bbox().1, 0);
    let mut far = it.clone();
    far.x += 2000;
    assert!(keep_in_plane(&mut far));
    assert_eq!(far.bbox().0 + far.bbox().2, 1920);
}

#[test]
fn rotated_items_align_by_their_bounding_box() {
    use bdauthor_core::{arrange::ItemAlign, editor::align_items};
    let mut a = Item::shape(bdauthor_core::cover::ShapeKind::Rect, 300, 480, 400, 40);
    a.rot = 90.0; // debout : x de 480 a 520
    let b = Item::shape(bdauthor_core::cover::ShapeKind::Rect, 100, 900, 200, 50);
    let mut items = vec![a, b];
    assert!(align_items(&mut items, &[0, 1], ItemAlign::Left));
    assert_eq!((items[0].bbox().0, items[1].bbox().0), (100, 100));
    assert_eq!((items[0].w, items[0].h, items[0].rot), (400, 40, 90.0), "seule la position change");
    // jaquette : meme regle
    let mut t = CoverItem::text("Tranche", 62.0, 67.0, 148.0, 14.0, 18.0);
    t.rot = 90.0;
    let mut c = vec![t, CoverItem::text("Face", 10.0, 10.0, 50.0, 20.0, 18.0)];
    assert!(bdauthor_core::cover::align_cover(&mut c, &[0, 1], ItemAlign::Top, (300.0, 148.0)));
    let top = bbox((c[0].x, c[0].y, c[0].w, c[0].h), c[0].rot).1;
    assert!((top - 0.0).abs() < 1e-6 && c[1].y == 0.0, "{top} {}", c[1].y);
}
