//! Dessin de l'interface sans fenetre : chaque onglet et chaque fenetre est dessine quelques images de suite, puis on cherche ses textes.
use super::*;
use bdauthor_core::editor::MenuId;
use bdauthor_core::editor::PageRef;

/// Projet de deux videos dont la duree est deja connue (aucune sonde ffmpeg).
fn app() -> App {
    let mut a = App::default();
    for f in ["un.mp4", "deux.mp4"] {
        let mut v = VideoEntry::new(f);
        v.title = f.to_uppercase();
        a.model.videos.push(v);
        a.media.durations.insert(f.into(), 600.0);
        a.media.video_sizes.insert(f.into(), (1080, 25.0));
    }
    a.sel = Some(0);
    a.recovery_checked = true;
    a
}

/// Textes d'une forme dessinee.
fn texts(s: &egui::Shape, out: &mut Vec<String>) {
    match s {
        egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
        egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
        _ => {}
    }
}

/// Dessine quelques images et retourne les textes de la derniere.
fn draw(a: &mut App) -> Vec<String> {
    let ctx = egui::Context::default();
    let mut out = Vec::new();
    for k in 0..4 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 3000.0))),
            time: Some(k as f64 * 0.1),
            ..Default::default()
        };
        let full = ctx.run(input, |ctx| a.draw(ctx));
        out.clear();
        for s in &full.shapes { texts(&s.shape, &mut out); }
    }
    out
}

fn assert_shows(shown: &[String], wanted: &[&str]) {
    for w in wanted { assert!(shown.iter().any(|t| t.contains(w)), "« {w} » absent de {shown:?}"); }
}

#[test]
fn every_tab_is_drawn() {
    let mut a = app();
    assert_shows(&draw(&mut a), &[tr("Add videos…"), tr("Selected video"), tr("Chapters"), "UN.MP4"]);
    a.mode = Mode::MiseEnPage;
    assert!(!draw(&mut a).is_empty());
    a.ed.menu = MenuId::Popup;
    assert!(!draw(&mut a).is_empty());
    a.mode = Mode::Jaquette;
    assert!(!draw(&mut a).is_empty());
}

#[test]
fn every_window_is_drawn() {
    let mut a = app();
    a.win.show_config = true;
    assert_shows(&draw(&mut a), &[tr("Theme:"), tr("Hardware acceleration"), tr("Additional fonts folder:"), tr("Clear the cache")]);
    a.win.show_config = false;
    a.win.show_project = true;
    assert_shows(&draw(&mut a), &[tr("Disc title:"), tr("Encoding")]);
    a.win.project_tab = 4;
    assert_shows(&draw(&mut a), &[tr("Menu background and music")]);
    a.win.show_project = false;
    a.build.open = true;
    a.build.result = Some((true, "resultat".into()));
    assert_shows(&draw(&mut a), &[tr("Build the disc…"), "resultat"]);
    a.build.open = false;
    a.win.show_about = true;
    assert_shows(&draw(&mut a), &["bdauthor"]);
    a.win.show_about = false;
    a.win.confirm_quit = true;
    assert_shows(&draw(&mut a), &[tr("Quit without saving")]);
    a.win.confirm_quit = false;
    a.win.confirm_remove = Some(1);
    assert_shows(&draw(&mut a), &[tr("Remove the video?")]);
}

/// Reglages de chaque type d'element de la palette, dans le menu principal et dans un pop-up.
#[test]
fn every_item_kind_has_its_settings() {
    for menu in [MenuId::Main, MenuId::Popup] {
        for (k, it) in editor_ui::one_of_each(menu.is_popup()).into_iter().enumerate() {
            let mut a = app();
            let mut page = bdauthor_core::editor::starter_popup_page();
            page.items = vec![it];
            bdauthor_core::editor::page_set_mut(&mut a.model.designs, menu).push(page);
            (a.mode, a.ed.menu, a.ed.cur, a.ed.sel_item) = (Mode::MiseEnPage, menu, Some(PageRef(0)), Some(0));
            let before = a.model.designs.clone();
            assert_shows(&draw(&mut a), &[tr("Item"), tr("Alignment and centering"), tr("Width"), tr("Fit")]);
            assert!(a.model.designs == before, "{menu:?} {k} : dessiner ne change pas l'element");
        }
    }
}

/// Reglages de chaque type d'element, sur la jaquette et sur l'etiquette.
#[test]
fn every_cover_item_kind_has_its_settings() {
    use bdauthor_core::cover::{CoverItem, CoverKind, ShapeKind};
    let of = |kind| CoverItem { kind, ..CoverItem::text("Titre", 5.0, 5.0, 40.0, 20.0, 12.0) };
    let items = [
        CoverItem::text("Titre", 5.0, 5.0, 40.0, 20.0, 12.0),
        CoverItem::image("absente.png", 5.0, 5.0, 40.0, 20.0),
        CoverItem::video_image(5.0, 5.0, 40.0, 20.0),
        CoverItem::shape(ShapeKind::Rect, 5.0, 5.0, 40.0, 20.0),
        CoverItem::shape(ShapeKind::Line, 5.0, 5.0, 40.0, 0.0),
        of(CoverKind::InfoTable { table: Default::default() }),
        of(CoverKind::ChapterTable { table: Default::default() }),
        of(CoverKind::Barcode { code: Default::default() }),
    ];
    for page in [0, 1] {
        for it in &items {
            let mut a = app();
            (a.mode, a.cover.page, a.cover.sel) = (Mode::Jaquette, page, Some(0));
            if page == 0 { a.model.cover.items = vec![it.clone()]; } else { a.model.label.items = vec![it.clone()]; }
            let place = if it.line_ends().is_some() { tr("Start X") } else { tr("Place on") };
            assert_shows(&draw(&mut a), &[tr("Name"), tr("Alignment and centering"), place, tr("Fit")]);
            let shown = if page == 0 { &a.model.cover.items } else { &a.model.label.items };
            assert!(shown[0] == *it, "dessiner ne change pas l'element");
        }
    }
}

#[test]
fn videos_are_moved_and_removed() {
    let mut a = app();
    a.move_or_remove(0, Some(1));
    assert_eq!((a.model.videos[1].file.as_str(), a.sel, a.dirty), ("un.mp4", Some(1), true));
    a.move_or_remove(1, None);
    assert_eq!((a.model.videos.len(), a.model.videos[0].file.as_str(), a.sel), (1, "deux.mp4", Some(0)));
    a.move_or_remove(0, None);
    assert_eq!(a.sel, None);
}

/// Un projet modifie n'est pas remplace sans une reponse ; un projet enregistre l'est tout de suite.
#[test]
fn unsaved_project_is_not_dropped_silently() {
    use crate::windows_ui::Leave;
    let mut a = app();
    a.dirty = true;
    a.leave_project(Leave::New);
    assert_eq!((a.model.videos.len(), a.win.confirm_leave.clone()), (2, Some(Leave::New)));
    assert_shows(&draw(&mut a), &[tr("Save and continue"), tr("Continue without saving")]);
    a.answer_leave(0);
    assert_eq!((a.model.videos.len(), a.dirty, a.win.confirm_leave.clone()), (2, true, None));
    // enregistrer : le fichier est ecrit avant de passer a la suite
    let p = std::env::temp_dir().join(format!("bdauthor_quitter_{}.json", std::process::id()));
    a.path = Some(p.clone());
    a.leave_project(Leave::New);
    a.answer_leave(2);
    assert!(a.model.videos.is_empty() && !a.dirty && a.path.is_none());
    assert_eq!(ProjectModel::from_json(&std::fs::read_to_string(&p).unwrap()).unwrap().videos.len(), 2);
    // sans enregistrer, puis projet non modifie : ouvert sans question
    a.dirty = true;
    a.leave_project(Leave::Recent(p.clone()));
    a.answer_leave(1);
    assert_eq!((a.model.videos.len(), a.dirty), (2, false));
    a.leave_project(Leave::New);
    assert!(a.model.videos.is_empty() && a.win.confirm_leave.is_none());
    std::fs::remove_file(&p).unwrap();
}
