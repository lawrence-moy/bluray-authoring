//! Dessin de l'interface sans fenetre : chaque onglet et chaque fenetre est dessine quelques images de suite, puis on cherche ses textes.
use super::*;
use bdauthor_core::editor::MenuId;

/// Projet de deux videos dont la duree est deja connue (aucune sonde ffmpeg).
fn app() -> App {
    let mut a = App::default();
    for f in ["un.mp4", "deux.mp4"] {
        let mut v = VideoEntry::new(f);
        v.title = f.to_uppercase();
        a.model.videos.push(v);
        a.durations.insert(f.into(), 600.0);
        a.video_sizes.insert(f.into(), (1080, 25.0));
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
    a.menu = MenuId::Popup;
    assert!(!draw(&mut a).is_empty());
    a.mode = Mode::Jaquette;
    assert!(!draw(&mut a).is_empty());
}

#[test]
fn every_window_is_drawn() {
    let mut a = app();
    a.show_config = true;
    assert_shows(&draw(&mut a), &[tr("Theme:"), tr("Hardware acceleration"), tr("Additional fonts folder:"), tr("Clear the cache")]);
    a.show_config = false;
    a.show_project = true;
    assert_shows(&draw(&mut a), &[tr("Disc title:"), tr("Encoding")]);
    a.project_tab = 4;
    assert_shows(&draw(&mut a), &[tr("Menu background and music")]);
    a.show_project = false;
    a.show_build = true;
    a.result = Some((true, "resultat".into()));
    assert_shows(&draw(&mut a), &[tr("Build the disc…"), "resultat"]);
    a.show_build = false;
    a.show_about = true;
    assert_shows(&draw(&mut a), &["bdauthor"]);
    a.show_about = false;
    a.confirm_quit = true;
    assert_shows(&draw(&mut a), &[tr("Quit without saving")]);
    a.confirm_quit = false;
    a.confirm_remove = Some(1);
    assert_shows(&draw(&mut a), &[tr("Remove the video?")]);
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
