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

/// Deux pages de trois textes, a cote d'un fichier de projet.
fn two_pages() -> App {
    let t = |n: &str, x: i32| format!(r#"{{"type":"texte","text":"{n}","name":"{n}","size":40,"x":{x},"y":300,"w":200,"h":60}}"#);
    let page = |n: [&str; 3]| format!(r#"{{"items":[{},{},{}]}}"#, t(n[0], 100), t(n[1], 400), t(n[2], 700));
    let mut a = app();
    a.model = ProjectModel::from_json(&format!(r#"{{"videos":[{{"file":"un.mp4"}}],"layout":{{"pages":[{},{}]}}}}"#, page(["AAA", "BBB", "CCC"]), page(["DDD", "EEE", "FFF"]))).unwrap();
    a.mode = Mode::MiseEnPage;
    a.reset_editor();
    a.ed.cur = Some(PageRef(0));
    for k in 0..2 { a.ed.tree_pages.insert(k, true); }
    a
}

/// Cadres a l'ecran des textes qui contiennent `w`.
fn find(s: &egui::Shape, w: &str, out: &mut Vec<egui::Rect>) {
    match s {
        egui::Shape::Text(t) if t.galley.text().contains(w) => out.push(t.visual_bounding_rect()),
        egui::Shape::Vec(v) => v.iter().for_each(|s| find(s, w, out)),
        _ => {}
    }
}

/// Un clic dans la liste remplace la selection multiple : Suppr n'efface que l'element clique, sur la meme page ou une autre.
#[test]
fn a_click_in_the_list_replaces_the_multiple_selection() {
    for (target, left) in [("CCC", [vec!["AAA", "BBB"], vec!["DDD", "EEE", "FFF"]]), ("FFF", [vec!["AAA", "BBB", "CCC"], vec!["DDD", "EEE"]])] {
        let mut a = two_pages();
        let ctx = egui::Context::default();
        let mut time = 0.0;
        let mut step = |a: &mut App, events: Vec<egui::Event>| {
            time += 0.5;
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 3000.0))), time: Some(time), events, ..Default::default() };
            let mut found = Vec::new();
            for s in &ctx.run(input, |ctx| a.draw(ctx)).shapes { find(&s.shape, target, &mut found); }
            found
        };
        step(&mut a, vec![]);
        (a.ed.sel_item, a.ed.extra_sel) = (Some(0), vec![1]);
        step(&mut a, vec![]);
        // la liste est a gauche de l'apercu
        let pos = step(&mut a, vec![]).into_iter().min_by(|p, q| p.min.x.total_cmp(&q.min.x)).unwrap().center();
        let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
        step(&mut a, vec![egui::Event::PointerMoved(pos)]);
        step(&mut a, vec![button(true)]);
        step(&mut a, vec![button(false)]);
        assert_eq!((a.ed.sel_item, a.ed.extra_sel.len()), (Some(2), 0), "{target}");
        step(&mut a, vec![egui::Event::Key { key: egui::Key::Delete, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() }]);
        let names = |k: usize| a.model.designs.free[k].items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>();
        assert_eq!([names(0), names(1)], left, "{target}");
    }
}

/// « Enregistrer sous » ailleurs : les fichiers lies sont toujours trouves, y compris apres « Annuler » ; l'ancien projet est intact.
#[test]
fn saving_in_another_folder_keeps_linked_files() {
    let root = std::env::temp_dir().join(format!("bdauthor_ailleurs_{}", std::process::id()));
    let (one, two) = (root.join("un"), root.join("deux"));
    for d in [&one, &two] { std::fs::create_dir_all(d).unwrap(); }
    for f in ["un.mp4", "fond.png", "clic.wav"] { std::fs::write(one.join(f), "x").unwrap(); }
    let mut a = two_pages();
    a.model.designs.style.sound_select = "clic.wav".into();
    a.reset_editor();
    a.model.designs.style.sound_select.clear();
    a.ed.history.observe(&a.model.designs, 0);
    a.model.bg = "fond.png".into();
    a.path = Some(one.join("p.json"));
    assert!(a.save_to(one.join("p.json")));
    assert_eq!(a.model.bg, "fond.png");
    assert!(a.save_to(two.join("p.json")));
    let back = ProjectModel::from_json(&std::fs::read_to_string(two.join("p.json")).unwrap()).unwrap();
    assert_eq!((back.validate(&two).iter().filter(|m| m.contains(".mp4") || m.contains(".png")).count(), &back.bg), (0, &a.model.bg));
    assert!(Path::new(&a.model.bg).is_file() && !a.dirty && a.media.durations.is_empty());
    a.undo_action();
    assert!(Path::new(&a.model.designs.style.sound_select).is_file());
    assert_eq!(ProjectModel::from_json(&std::fs::read_to_string(one.join("p.json")).unwrap()).unwrap().bg, "fond.png");
    std::fs::remove_dir_all(&root).unwrap();
}

/// Le meme chemin relatif dans un autre projet est un autre fichier : rien de ce qui a ete lu n'est repris.
#[test]
fn opening_a_project_forgets_what_was_read_for_the_previous_one() {
    let f = std::env::temp_dir().join(format!("bdauthor_autre_{}.json", std::process::id()));
    std::fs::write(&f, r#"{"videos":[{"file":"un.mp4"}]}"#).unwrap();
    let mut a = app();
    a.open_path(f.clone());
    assert!(a.model.videos.len() == 1 && a.media.durations.is_empty() && a.media.video_sizes.is_empty());
    std::fs::remove_file(&f).unwrap();
}

/// Une video remplacee par une autre du meme nom n'a plus la meme image sur la jaquette.
#[test]
fn a_replaced_video_has_a_new_cover_frame() {
    let f = std::env::temp_dir().join(format!("bdauthor_remplacee_{}.mp4", std::process::id()));
    std::fs::write(&f, "un").unwrap();
    let first = cover_ui::frame_png_path("k", &f);
    assert_eq!(cover_ui::frame_png_path("k", &f), first);
    std::fs::write(&f, "deux !").unwrap();
    assert_ne!(cover_ui::frame_png_path("k", &f), first);
    std::fs::remove_file(&f).unwrap();
}

/// Export de la jaquette : refuse, avec le nom de l'image, si une image visible manque.
#[test]
fn a_cover_with_a_missing_image_is_not_exported() {
    use bdauthor_core::cover::{Cover, CoverItem, CoverLayer};
    let out = std::env::temp_dir().join(format!("bdauthor_jaquette_{}.pdf", std::process::id()));
    let export = |c: &Cover| {
        let (tx, rx) = channel();
        cover_ui::spawn_export(c.clone(), cover_ui::ExportKind::Pdf, bdauthor_core::icc::ColorOut::Rgb, "Jaquette", std::env::temp_dir(), Default::default(), out.clone(), tx);
        rx.recv().unwrap()
    };
    let mut c = Cover { dpi: 72, ..Cover::default() };
    c.items.push(CoverItem::image("photo_absente.png", 10.0, 10.0, 50.0, 50.0));
    assert!(export(&c).contains("photo_absente.png") && !out.exists());
    c.layers = vec![CoverLayer { visible: false, ..CoverLayer::new("a") }];
    export(&c);
    assert!(out.is_file(), "element cache : exporte");
    std::fs::remove_file(&out).unwrap();
}

/// Les fenetres de travail suivent leur video quand elle change de rang, se ferment avec elle, et avec le projet.
#[test]
fn tool_windows_follow_their_video() {
    use bdauthor_core::audio::AudioTrackCfg;
    use bdauthor_core::subtitle::SubTrackCfg;
    let f = std::env::temp_dir().join(format!("bdauthor_suivre_{}.json", std::process::id()));
    std::fs::write(&f, r#"{"videos":[{"file":"un.mp4"}]}"#).unwrap();
    let open = |a: &mut App| {
        let t = SubTrackCfg::from_file("absent.srt", "fra");
        a.model.videos[0].subs.push(t.clone());
        a.win.sub_preview = Some(subs_ui::SubPreview::new(0, 0, &t, Path::new("un.mp4"), Path::new(""), None));
        a.win.chapter_editor = chapters_ui::ChapterEditor::new(&a.model, 0, Path::new(""));
        a.win.frame_picker = frame_ui::FramePicker::new_thumb(&a.model, 0, Path::new(""));
    };
    let mut a = app();
    open(&mut a);
    a.move_or_remove(0, Some(1));
    assert_eq!((a.win.sub_preview.as_ref().unwrap().video, a.win.chapter_editor.as_ref().unwrap().video), (1, 1));
    assert_eq!(a.win.frame_picker.as_ref().unwrap().video, 1);
    a.move_or_remove(0, None);
    assert_eq!((a.win.sub_preview.as_ref().unwrap().video, a.win.chapter_editor.as_ref().unwrap().video), (0, 0));
    a.model.videos[0].file = "../un.mp4".into();
    a.win.rename_videos(&a.model);
    assert_eq!(a.win.chapter_editor.as_ref().unwrap().vfile, "../un.mp4");
    a.move_or_remove(0, None);
    assert!(a.win.sub_preview.is_none() && a.win.chapter_editor.is_none() && a.win.frame_picker.is_none());
    let mut a = app();
    open(&mut a);
    a.open_path(f.clone());
    assert!(a.win.sub_preview.is_none() && a.win.chapter_editor.is_none() && a.win.frame_picker.is_none());
    std::fs::remove_file(&f).unwrap();
    // un fichier audio est ecoute par sa premiere piste, celle du disque
    assert_eq!(audio_ui::source_of("v.mkv", &AudioTrackCfg::from_file("a.mka", "fra"), Path::new("")).1, 0);
    assert_eq!(audio_ui::source_of("v.mkv", &AudioTrackCfg::embedded(2, "fra"), Path::new("")), (PathBuf::from("v.mkv"), 2));
}

/// Simulateur : le lancement automatique d'une page active l'element choisi a la fin du delai, jamais avant.
#[test]
fn the_simulator_launches_a_page_by_itself() {
    use bdauthor_core::design::{Idle, Target};
    use std::time::{Duration, Instant};
    let shown_for = |s: u64, item: u32| {
        let mut a = two_pages();
        let page = &mut a.model.designs.free[0];
        for (it, q) in page.items.iter_mut().take(2).zip([0, 1]) { *it.targets_mut().unwrap() = Some(Target::Main(q)); }
        for k in 0..3 { page.ensure_id(k); }
        let id = page.items.get(item as usize).map_or(99, |i| i.id);
        page.idle = Some(Idle { seconds: 3, item: id });
        a.ed.sim = Some(sim_ui::Sim { shown: Instant::now() - Duration::from_secs(s), ..Default::default() });
        let texts = draw(&mut a);
        (a.ed.cur, texts.iter().any(|t| t.contains(&trf!(" · Automatic launch in {} s", 3))), a)
    };
    let (cur, counting, _) = shown_for(0, 1);
    assert_eq!((cur, counting), (Some(PageRef(0)), true));
    let (cur, counting, a) = shown_for(4, 1);
    assert_eq!((cur, counting), (Some(PageRef(1)), false));
    assert!(a.ed.sim.unwrap().playing.is_none());
    // element qui n'est pas un bouton, ou disparu : ignore, comme sur le disque
    for item in [2, 7] { assert_eq!(shown_for(4, item).0, Some(PageRef(0))); }
}

/// L'image de l'icone, incluse dans le programme, se decode : sinon l'application ne s'ouvrirait pas.
#[test]
fn the_window_icon_is_readable() {
    let i = window_icon();
    assert_eq!((i.width, i.height, i.rgba.len()), (256, 256, 256 * 256 * 4));
}
