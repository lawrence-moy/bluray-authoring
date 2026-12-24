use bdauthor_core::coherence::{check, Dest, Place, Rule, Severity};
use bdauthor_core::design::*;
use bdauthor_core::editor::MenuId;
use bdauthor_core::model::ProjectModel;

fn model(n: usize) -> ProjectModel {
    let vids: Vec<String> = (0..n).map(|i| format!(r#"{{"file": "v{i}.mp4", "title": "Video {i}"}}"#)).collect();
    ProjectModel::from_json(&format!(r#"{{ "title": "T", "language": "fra", "videos": [{}] }}"#, vids.join(","))).unwrap()
}

fn goto(t: Target, x: i32, y: i32, name: &str) -> Item {
    let mut it = Item::nav(NavAction::Goto, x, y, 300, 80);
    if let Kind::Nav { target, .. } = &mut it.kind { *target = Some(t); }
    it.name = name.into();
    it
}

fn page(name: &str, items: Vec<Item>) -> PageDesign { PageDesign { items, name: name.into(), ..Default::default() } }

fn has(r: &bdauthor_core::coherence::Report, rule: Rule, sev: Severity, place: Place) -> bool {
    r.findings.iter().any(|f| f.rule == rule && f.severity == sev && f.place == place)
}

#[test]
fn unreachable_pages_orphan_videos_returns_and_duplicates() {
    let mut m = model(3);
    let mut back = Item::video_slot(100, 600, 400, 260, 225, 0, None, "");
    if let Kind::Slot { ret, .. } = &mut back.kind { *ret = SlotReturn::Page(9); }
    m.designs.free = vec![
        page("Home", vec![Item::video_slot(100, 200, 400, 260, 225, 0, None, ""), back, goto(Target::Main(1), 1200, 900, "Languages")]),
        page("Languages", vec![goto(Target::Main(0), 800, 900, "Back")]),
        page("Bonus", vec![Item::video_slot(100, 200, 400, 260, 225, 2, None, "")]),
    ];
    let r = check(&m, &|_| None);
    assert!(!r.generated);
    assert!(has(&r, Rule::Reach, Severity::Warning, Place::Page(MenuId::Main, 2)), "{:#?}", r.findings);
    assert!(!has(&r, Rule::Reach, Severity::Warning, Place::Page(MenuId::Main, 1)));
    assert!(has(&r, Rule::Orphan, Severity::Warning, Place::Video(1)));
    let v2 = r.findings.iter().find(|f| f.place == Place::Video(2)).unwrap();
    assert!(v2.msg.contains("cannot be reached") && v2.msg.contains("Bonus"), "{}", v2.msg);
    assert!(has(&r, Rule::Return, Severity::Warning, Place::Item(MenuId::Main, 0, 1)));
    assert!(has(&r, Rule::Duplicates, Severity::Info, Place::Item(MenuId::Main, 0, 0)));
    // carte : accueil -> video 1 et page 2 ; la page Bonus est marquee inaccessible
    assert_eq!(r.home, 0);
    assert!(r.pages[0].exits.iter().any(|e| e.dest == Dest::Video(0)) && r.pages[0].exits.iter().any(|e| e.dest == Dest::Page(1)));
    assert!(!r.pages[2].reachable && r.pages[1].reachable);
    assert_eq!(r.videos[0].from, vec![0]);
    assert_eq!(r.videos[0].returns, vec![0]);
    // tri : du plus grave au moins grave
    assert!(r.findings.windows(2).all(|w| w[0].severity <= w[1].severity));
}

#[test]
fn automatic_launch_loops() {
    let mut m = model(1);
    let mut a = page("A", vec![goto(Target::Main(1), 100, 900, "to B"), goto(Target::Video(0), 600, 900, "play")]);
    let mut b = page("B", vec![goto(Target::Main(0), 100, 900, "to A")]);
    let ida = a.ensure_id(0);
    let idb = b.ensure_id(0);
    a.idle = Some(Idle { seconds: 30, item: ida });
    b.idle = Some(Idle { seconds: 20, item: idb });
    let mut c = page("C", vec![Item::video_slot(100, 200, 400, 260, 225, 0, None, ""), goto(Target::Main(0), 800, 900, "home")]);
    let idc = c.ensure_id(0);
    c.idle = Some(Idle { seconds: 10, item: idc });
    m.designs.free = vec![a, b, c];
    let r = check(&m, &|_| None);
    let loops: Vec<_> = r.findings.iter().filter(|f| f.rule == Rule::AutoLoop).collect();
    assert_eq!(loops.len(), 2, "{loops:#?}");
    let w = loops.iter().find(|f| f.severity == Severity::Warning).unwrap();
    assert!(w.msg.contains("A (auto 30 s) → B (auto 20 s) → A"), "{}", w.msg);
    let i = loops.iter().find(|f| f.severity == Severity::Info).unwrap();
    assert!(i.msg.contains("C (auto 10 s, plays a video) → C"), "{}", i.msg);
    assert_eq!(r.pages[0].exits.iter().find(|e| e.dest == Dest::Page(1)).unwrap().auto_s, Some(30));
}

#[test]
fn arrow_navigation_reachability_and_one_way_links() {
    let mut m = model(1);
    let mut d = page("P", vec![goto(Target::Video(0), 100, 500, "A"), goto(Target::Main(0), 600, 500, "B"), goto(Target::Main(0), 1100, 500, "C")]);
    let idb = d.ensure_id(1);
    for k in 0..4 { d.items[0].nav.set(k, NavLink::Stay); d.items[1].nav.set(k, NavLink::Stay); }
    d.items[0].nav.set(3, NavLink::Item(idb));
    m.designs.free = vec![d];
    let r = check(&m, &|_| None);
    assert!(has(&r, Rule::Arrows, Severity::Warning, Place::Item(MenuId::Main, 0, 2)), "{:#?}", r.findings);
    assert!(!has(&r, Rule::Arrows, Severity::Warning, Place::Item(MenuId::Main, 0, 1)));
    let one = r.findings.iter().find(|f| f.rule == Rule::Arrows && f.severity == Severity::Info).unwrap();
    assert!(one.msg.contains("« A » ▸ right → « B »") && one.msg.contains("does not move"), "{}", one.msg);
}

#[test]
fn chapters_and_languages() {
    let mut m = model(2);
    m.languages = vec![
        bdauthor_core::subtitle::Language { id: 1, name: "Français".into(), code: "fra".into() },
        bdauthor_core::subtitle::Language { id: 2, name: "Español".into(), code: "spa".into() },
    ];
    let mut t = bdauthor_core::audio::AudioTrackCfg::embedded(0, "spa");
    t.lang_id = 2;
    m.videos[0].audio.push(t);
    let mut ch = Item::video_slot(100, 200, 400, 260, 225, 1, Some(500.0), "");
    if let Kind::Slot { chapter, .. } = &mut ch.kind { *chapter = Some(42); }
    m.designs.free = vec![page("P", vec![
        goto(Target::Audio(2, None), 100, 900, "Spanish"),
        goto(Target::Audio(1, None), 600, 900, "French"),
        ch,
        Item::video_slot(600, 200, 400, 260, 225, 0, None, ""),
    ])];
    let r = check(&m, &|v| Some(if v == 1 { 300.0 } else { 1000.0 }));
    let es = r.findings.iter().find(|f| f.place == Place::Item(MenuId::Main, 0, 0) && f.rule == Rule::Languages).expect("espagnol");
    assert!(es.msg.contains("video 2 without an audio track"), "{}", es.msg);
    // video 1 a une piste espagnole seulement ; la video 2 (sans pistes choisies) est dans la langue du disque
    let fr = r.findings.iter().find(|f| f.place == Place::Item(MenuId::Main, 0, 1) && f.rule == Rule::Languages).expect("francais");
    assert!(fr.msg.contains("video 1 without"), "{}", fr.msg);
    assert!(has(&r, Rule::Chapters, Severity::Error, Place::Item(MenuId::Main, 0, 2)), "{:#?}", r.findings);
    assert!(has(&r, Rule::Chapters, Severity::Info, Place::Item(MenuId::Main, 0, 2)));
    assert_eq!(r.count(Severity::Error), 1);
}

#[test]
fn no_page_means_generated_menu() {
    let r = check(&model(2), &|_| None);
    assert!(r.generated && r.findings.len() == 1 && r.videos.len() == 2);
}

// ------------------------------------------------------------------ menus pop-up
fn slot(chapter: Option<u32>, x: i32) -> Item {
    let mut it = Item::video_slot(x, 800, 200, 160, 120, 0, None, "");
    if let Kind::Slot { video, chapter: c, .. } = &mut it.kind { (*video, *c) = (None, chapter); }
    it
}

/// 3 videos ; l'accueil lance la 1 ; video 1 : 3 chapitres ; pop-up commun d'une page (chapitres 1 et 3, « Fermer »).
fn popup_model() -> ProjectModel {
    let mut m = model(3);
    for t in [0.0, 10.0, 20.0] { m.videos[0].add_chapter(t, ""); }
    m.designs.free = vec![page("Home", vec![goto(Target::Video(0), 100, 200, "one")])];
    m.designs.popup = Some(Popup { pages: vec![page("", vec![slot(Some(1), 100), slot(Some(3), 400), Item::nav(NavAction::Close, 800, 850, 200, 80)])], ..Default::default() });
    m
}

#[test]
fn popups_can_launch_videos() {
    let mut m = popup_model();
    let r = check(&m, &|_| None);
    assert!(has(&r, Rule::Orphan, Severity::Warning, Place::Video(1)) && has(&r, Rule::Orphan, Severity::Warning, Place::Video(2)));
    assert_eq!((r.popups.len(), r.popups[0].menu, r.popups[0].videos.clone()), (1, MenuId::Popup, vec![0, 1, 2]));
    assert_eq!(r.popups[0].pages[0].exits.iter().map(|e| e.dest).collect::<Vec<_>>(), vec![Dest::Chapter(Some(1)), Dest::Chapter(Some(3)), Dest::Close]);
    // le chapitre 3 manque aux videos 2 et 3 seulement : fonctionnement normal du modele commun
    assert!(r.findings.iter().all(|f| f.rule == Rule::Orphan), "{:#?}", r.findings);

    // le pop-up de la video 1 lance la 2, celui de la 2 lance la 3 : plus de video orpheline
    let custom = |v: usize| Popup { pages: vec![page("", vec![goto(Target::Video(v), 100, 900, "next"), Item::nav(NavAction::MainMenu, 800, 850, 200, 80)])], ..Default::default() };
    m.designs.popup_custom.insert(0, custom(1));
    m.designs.popup_custom.insert(1, custom(2));
    let r = check(&m, &|_| None);
    assert!(!r.findings.iter().any(|f| f.rule == Rule::Orphan), "{:#?}", r.findings);
    assert!(r.videos.iter().all(|v| v.played));
    assert_eq!((r.videos[1].from_popups.clone(), r.videos[2].from_popups.clone()), (vec![0], vec![1]));

    // page du pop-up inaccessible : ce qu'elle lance ne compte pas
    let p = m.designs.popup_custom.get_mut(&1).unwrap();
    p.pages.insert(0, page("", vec![Item::nav(NavAction::Close, 800, 850, 200, 80)]));
    let r = check(&m, &|_| None);
    assert!(has(&r, Rule::Reach, Severity::Warning, Place::Page(MenuId::PopupOf(1), 1)), "{:#?}", r.findings);
    assert!(r.findings.iter().any(|f| f.place == Place::Video(2) && f.msg.contains("never open")), "{:#?}", r.findings);
    // la video 3 n'est plus lancee seule : le modele commun, qui ne sert plus qu'a elle, ne s'ouvre jamais
    assert!(has(&r, Rule::Reach, Severity::Warning, Place::Page(MenuId::Popup, 0)));
}

#[test]
fn popup_chapters_and_pages_left_without_button() {
    let mut m = popup_model();
    m.designs.popup.as_mut().unwrap().excluded = vec![1, 2];
    m.designs.popup.as_mut().unwrap().pages[0].items[1] = slot(Some(4), 400);
    let r = check(&m, &|_| None);
    let f = r.findings.iter().find(|f| f.place == Place::Item(MenuId::Popup, 0, 1)).expect("chapitre 4");
    assert!(f.rule == Rule::Chapters && f.msg.contains("no chapter 4 in video 1"), "{}", f.msg);
    // chapitre au-dela de la duree connue : absent aussi
    m.designs.popup.as_mut().unwrap().pages[0].items[1] = slot(Some(3), 400);
    assert!(!check(&m, &|_| None).findings.iter().any(|f| f.rule == Rule::Chapters));
    assert!(check(&m, &|_| Some(15.0)).findings.iter().any(|f| f.rule == Rule::Chapters));
    // sans « Fermer », la video 2 (sans chapitre) n'a plus aucun bouton : la generation echouerait
    m.designs.popup.as_mut().unwrap().excluded = vec![2];
    m.designs.popup.as_mut().unwrap().pages[0].items.truncate(2);
    let r = check(&m, &|_| None);
    let e = r.findings.iter().find(|f| f.severity == Severity::Error).expect("page vide");
    assert!(e.place == Place::Page(MenuId::Popup, 0) && e.msg.contains("no button for video 2"), "{}", e.msg);
    // chapitres automatiques de duree inconnue : on ne conclut pas
    m.videos[1].auto_s = Some(60.0);
    assert_eq!(check(&m, &|_| None).count(Severity::Error), 0);
    assert_eq!(check(&m, &|_| Some(600.0)).count(Severity::Error), 0);
}

#[test]
fn popups_follow_the_common_rules() {
    let mut m = popup_model();
    m.languages = vec![bdauthor_core::subtitle::Language { id: 1, name: "Français".into(), code: "fra".into() }, bdauthor_core::subtitle::Language { id: 2, name: "Español".into(), code: "spa".into() }];
    let mut t = bdauthor_core::audio::AudioTrackCfg::embedded(0, "spa");
    t.lang_id = 2;
    m.videos[1].audio.push(t);
    let p = m.designs.popup.as_mut().unwrap();
    p.pages[0].items.extend([goto(Target::Audio(2, None), 1100, 850, "Spanish"), slot(Some(1), 1500)]);
    for k in 0..4 { p.pages[0].items[0].nav.set(k, NavLink::Stay); }
    let r = check(&m, &|_| None);
    let at = |i| Place::Item(MenuId::Popup, 0, i);
    let l = r.findings.iter().find(|f| f.rule == Rule::Languages).expect("langue");
    assert!(l.place == at(3) && l.msg.contains("videos 1 and 3 without an audio track"), "{}", l.msg);
    assert!(has(&r, Rule::Arrows, Severity::Warning, at(2)), "{:#?}", r.findings);
    let d = r.findings.iter().find(|f| f.rule == Rule::Duplicates).expect("doublon");
    assert!(d.place == at(0) && d.msg.contains("« chapter 1 »"), "{}", d.msg);
    // sans page de menu (pages de depart generees), les pop-up sont verifies aussi
    m.designs.free.clear();
    let r = check(&m, &|_| None);
    assert!(r.generated && has(&r, Rule::Arrows, Severity::Warning, at(2)));
}
