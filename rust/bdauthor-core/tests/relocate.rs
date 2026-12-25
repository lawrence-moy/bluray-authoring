//! Projet enregistre dans un autre dossier : chaque chemin relatif designe toujours le meme fichier.
use bdauthor_core::cover::{BarcodeSpec, ChapterTable, CoverItem, CoverKind, InfoTable};
use bdauthor_core::design::{Item, Kind, PageDesign, PageMusic, PageVisual, Popup};
use bdauthor_core::history::History;
use bdauthor_core::model::{ProjectModel, VideoEntry};
use bdauthor_core::relocate::Relocation;
use bdauthor_core::style::{ButtonStyle, ItemSounds};
use std::path::{Path, PathBuf};

/// Projet dont chaque champ de fichier a son propre nom ; `add` cree le fichier et rend ce nom.
fn project(add: &mut dyn FnMut() -> String) -> ProjectModel {
    let style = |add: &mut dyn FnMut() -> String| ButtonStyle { sound_select: add(), sound_activate: add(), font: add(), ..Default::default() };
    let page = |add: &mut dyn FnMut() -> String| {
        let mut text = Item::text("a", 0, 0, 100, 50, 20);
        if let Kind::Text { font, .. } = &mut text.kind { *font = add(); }
        text.look.style = Some(style(add));
        text.look.sounds = Some(ItemSounds { select: add(), activate: add() });
        (text.look.skin.normal, text.look.skin.selected, text.look.skin.activated) = (add(), add(), add());
        (text.look.skin.normal_frames, text.look.skin.sel_frames) = (vec![add(), add()], vec![add(), add()]);
        let mut image = Item::text("", 0, 60, 100, 50, 20);
        image.kind = Kind::Image { path: add(), link: None, frame: None };
        let mut d = PageDesign { items: vec![text, image], ..Default::default() };
        (d.bg.visual, d.bg.music) = (PageVisual::Video(add(), true), PageMusic::File(add()));
        d
    };
    let mut m = ProjectModel::default();
    let mut v = VideoEntry::new(&add());
    let mut sub = bdauthor_core::subtitle::SubTrackCfg::from_file(&add(), "fra");
    sub.style.font = add();
    v.subs.push(sub);
    let mut audio = bdauthor_core::audio::tracks_from_value(Some(&bdauthor_core::json::parse(r#"[{"file":"x"}]"#).unwrap())).unwrap();
    audio[0].source = bdauthor_core::audio::AudioSource::File(add());
    v.audio = audio;
    m.videos.push(v);
    (m.bg, m.intro, m.bg_video, m.music, m.print.profile) = (add(), add(), add(), add(), add());
    m.designs.style = style(add);
    m.designs.free = vec![page(add)];
    if let PageVisual::Video(p, _) = m.designs.free[0].bg.visual.clone() { m.designs.free[0].bg.visual = PageVisual::Image(p); }
    let popup = |p: PageDesign| Popup { pages: vec![p], timeout_s: None, menu_return: Default::default(), excluded: vec![] };
    m.designs.popup = Some(popup(page(add)));
    m.designs.popup_custom.insert(0, popup(page(add)));
    (m.cover.bg_image, m.label.bg_image) = (add(), add());
    for k in 0..5 {
        let mut it = CoverItem::text("a", 0.0, 0.0, 10.0, 10.0, 8.0);
        match k {
            0 => if let CoverKind::Text { font, .. } = &mut it.kind { *font = add(); },
            1 => it.kind = CoverKind::Image { path: add() },
            2 => it.kind = CoverKind::InfoTable { table: InfoTable { font: add(), ..Default::default() } },
            3 => it.kind = CoverKind::ChapterTable { table: ChapterTable { font: add(), ..Default::default() } },
            _ => it.kind = CoverKind::Barcode { code: BarcodeSpec { font: add(), ..Default::default() } },
        }
        if k % 2 == 0 { m.cover.items.push(it); } else { m.label.items.push(it); }
    }
    m
}

fn slash(p: &Path) -> String { p.to_string_lossy().replace('\\', "/") }

#[test]
fn every_relative_path_follows() {
    let root = std::env::temp_dir().join(format!("bdauthor_relocate_{}", std::process::id()));
    let (old, sub, other) = (root.join("a"), root.join("a/sous"), root.join("b"));
    for d in [&sub, &other] { std::fs::create_dir_all(d).unwrap(); }
    // un fichier sur deux est dans le sous-dossier
    let mut names: Vec<String> = Vec::new();
    let m = project(&mut || {
        let n = format!("{}fichier{}.bin", if names.len() % 2 == 0 { "sous/" } else { "" }, names.len());
        std::fs::write(old.join(&n), "x").unwrap();
        names.push(n.clone());
        n
    });
    let moved = |to: &PathBuf| { let mut c = m.clone(); Relocation::new(&old, to).unwrap().project(&mut c); c.to_json() };
    let before = m.to_json();
    for n in &names { assert!(before.contains(&format!("\"{n}\"")), "{n} non enregistre : essai incomplet"); }
    // ailleurs : chemins complets
    let json = moved(&other);
    for n in &names { assert!(json.contains(&format!("\"{}\"", slash(&old.join(n)))), "{n} oublie"); }
    // dans le sous-dossier : relatifs pour ce qui s'y trouve
    let json = moved(&sub);
    for n in &names {
        let want = n.strip_prefix("sous/").map_or_else(|| slash(&old.join(n)), String::from);
        assert!(json.contains(&format!("\"{want}\"")), "{n} oublie");
    }
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn what_does_not_depend_on_the_folder_is_kept() {
    let root = std::env::temp_dir().join(format!("bdauthor_relocate_b_{}", std::process::id()));
    let (old, new) = (root.join("a"), root.join("b"));
    for d in [&old, &new] { std::fs::create_dir_all(d).unwrap(); }
    assert!(Relocation::new(&old, &old).is_none() && Relocation::new(&old, &root.join("b/../a")).is_none());
    let r = Relocation::new(&old, &new).unwrap();
    let mut m = ProjectModel::default();
    let full = slash(&root.join("film.mkv"));
    m.videos.push(VideoEntry::new(&full));
    m.designs.style.font = "arial.ttf".into(); // police installee, pas un fichier du projet
    m.bg = "absent.png".into(); // fichier absent pour l'instant (disque debranche...)
    // l'historique suit aussi
    let mut h = History::new(&m.designs);
    m.designs.style.sound_select = "clic.wav".into();
    h.observe(&m.designs, 0);
    m.designs.style.sound_select.clear();
    h.observe(&m.designs, 5000);
    r.project(&mut m);
    h.for_each(&|d| r.designs(d));
    assert_eq!((m.videos[0].file.as_str(), m.designs.style.font.as_str(), m.bg.as_str(), m.music.as_str()), (full.as_str(), "arial.ttf", slash(&old.join("absent.png")).as_str(), ""));
    assert!(h.undo(&mut m.designs));
    assert_eq!(m.designs.style.sound_select, slash(&old.join("clic.wav")));
    std::fs::remove_dir_all(&root).unwrap();
}
