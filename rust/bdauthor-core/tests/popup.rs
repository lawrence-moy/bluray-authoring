//! Menu pop-up pendant la lecture : modele (JSON), menu IG de plusieurs pages, et disque complet (ffmpeg requis, sinon ignore).
mod common;
use bdauthor_core::design::{Designs, Kind, NavAction, PopupReturn};
use bdauthor_core::ffmpeg::Tools;
use bdauthor_core::ig::{Button, Ics};
use bdauthor_core::json;
use bdauthor_core::menu::{build_menu_pages, MenuButton, MenuOptions};
use bdauthor_core::mobj::{LINK_MK_INSN, POPUP_OFF_INSN, SET_BUTTON_PAGE_INSN, JUMP_TITLE_REG_INSN, NOP_INSN};
use bdauthor_core::mpls::Mpls;
use bdauthor_core::palette::RgbaImage;
use bdauthor_core::project::*;
use bdauthor_core::style::ButtonStyle;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

fn fill(w: u32, h: u32, c: [u8; 4]) -> Arc<RgbaImage> {
    let mut im = RgbaImage::new(w, h);
    for y in 0..h { for x in 0..w { im.set(x, y, c); } }
    Arc::new(im)
}

/// Moteur de dessin minimal : boutons unis, decor = rectangles blancs sur un calque transparent.
struct Flat;
impl Renderer for Flat {
    fn thumb_button(&self, _thumb: &RgbaImage, _label: &str, w: u32, h: u32, _ht: u32, st: &ButtonStyle) -> [Arc<RgbaImage>; 3] {
        let (n, s) = (fill(w, h, [10, 10, 10, 200]), fill(w, h, [st.sel_bg[0], st.sel_bg[1], st.sel_bg[2], 255]));
        [n, s.clone(), s]
    }
    fn text_button(&self, _label: &str, w: u32, h: u32, st: &ButtonStyle) -> [Arc<RgbaImage>; 3] {
        let (mx, my) = st.margins(w as i32, h as i32);
        let (w, h) = (w + 2 * mx as u32, h + 2 * my as u32);
        let s = fill(w, h, [st.sel_bg[0], st.sel_bg[1], st.sel_bg[2], 255]);
        [fill(w, h, [st.normal_bg[0], st.normal_bg[1], st.normal_bg[2], 128]), s.clone(), s]
    }
    fn background(&self, _t: &str, size: (u32, u32)) -> RgbaImage { (*fill(size.0, size.1, [20, 30, 80, 255])).clone() }
    fn compose_background(&self, _base: Option<&std::path::Path>, size: (u32, u32), _decor: &[Decor]) -> Result<RgbaImage, String> {
        Ok((*fill(size.0, size.1, [40, 20, 80, 255])).clone())
    }
    fn compose_layer(&self, size: (u32, u32), decor: &[Decor]) -> Result<RgbaImage, String> {
        let mut im = RgbaImage::new(size.0, size.1);
        for d in decor {
            let (x, y, w, h) = d.rect();
            for yy in y.max(0)..(y + h).min(size.1 as i32) { for xx in x.max(0)..(x + w).min(size.0 as i32) { im.set(xx as u32, yy as u32, [255, 255, 255, 255]); } }
        }
        Ok(im)
    }
}

const PROJECT: &str = r##"{ "title": "Pop-up", "language": "fra",
  "videos": [ {"file": "a.mp4", "chapters": [0, 1.5, 2.5]}, {"file": "b.mp4"} ],
  "encoding": {"preset": "ultrafast"}, "menu": {"background_seconds": 2, "size": "video"},
  "layout": {
    "pages": [ { "items": [
      {"type":"vignette","thumbnail_h":200,"x":200,"y":300,"w":400,"h":256,"video":1},
      {"type":"vignette","thumbnail_h":200,"x":1000,"y":300,"w":400,"h":256,"video":2} ] } ],
    "popup": { "timeout_s": 10, "menu_return": "origine", "excluded_videos": [2], "pages": [
      { "items": [
        {"type":"forme","shape":"rectangle","x":0,"y":780,"w":1920,"h":300},
        {"type":"texte","text":"Chapitres","size":40,"x":100,"y":800,"w":300,"h":60},
        {"type":"vignette","thumbnail_h":120,"x":100,"y":880,"w":200,"h":160,"chapter":1},
        {"type":"vignette","thumbnail_h":120,"x":400,"y":880,"w":200,"h":160,"chapter":2},
        {"type":"vignette","thumbnail_h":120,"x":700,"y":880,"w":200,"h":160,"chapter":3},
        {"type":"vignette","thumbnail_h":120,"x":1000,"y":880,"w":200,"h":160,"chapter":4},
        {"type":"navigation","action":"suivant","text":"Plus","x":1300,"y":920,"w":200,"h":80,"style":{"glow":0,"zoom":0}},
        {"type":"navigation","action":"fermer","text":"Fermer","x":1600,"y":920,"w":200,"h":80,"style":{"glow":0,"zoom":0}} ] },
      { "items": [
        {"type":"navigation","action":"menu_principal","text":"Menu","x":200,"y":920,"w":300,"h":80,"style":{"glow":0,"zoom":0}},
        {"type":"navigation","action":"aller_a","text":"Retour","target":{"page":1},"x":800,"y":920,"w":300,"h":80,"style":{"glow":0,"zoom":0}} ] } ] } } }"##;

#[test]
fn popup_model_round_trips_through_json() {
    common::fr();
    let v = json::parse(PROJECT).unwrap();
    let d = Designs::from_value(v.get("layout").unwrap()).unwrap();
    let p = d.popup.as_ref().unwrap();
    assert_eq!((p.pages.len(), p.timeout_s, p.menu_return, p.excluded.clone()), (2, Some(10), PopupReturn::Origin, vec![1]));
    assert!(p.covers(0) && !p.covers(1));
    // vignette sans video : le rang du chapitre est garde
    assert!(matches!(p.pages[0].items[3].kind, Kind::Slot { video: None, chapter: Some(2), .. }));
    assert!(matches!(p.pages[0].items[7].kind, Kind::Nav { action: NavAction::Close, .. }));
    assert!(matches!(p.pages[1].items[0].kind, Kind::Nav { action: NavAction::MainMenu, .. }));
    let again = Designs::from_value(&d.to_value()).unwrap();
    assert_eq!(again, d);
    // retrait de la video 1 : la liste des videos exclues suit
    let mut d2 = d.clone();
    d2.remove_video(0);
    assert_eq!(d2.popup.unwrap().excluded, vec![0]);
}

#[test]
fn multi_page_menu_shares_palette_and_skips_inert_buttons() {
    let (red, green) = (fill(100, 50, [200, 0, 0, 255]), fill(100, 50, [0, 200, 0, 255]));
    let mk = |x: i32, inert: bool| {
        let mut b = MenuButton::new("", 1, x, 100, vec![red.clone(), green.clone()]);
        b.inert = inert;
        b
    };
    let (p0, p1) = (vec![mk(0, true), mk(200, false), mk(400, false)], vec![mk(0, false)]);
    let o = MenuOptions { ui_model: 1, ..Default::default() };
    let m = build_menu_pages(&[&p0, &p1], &o, 900_000).unwrap();
    assert_eq!((m.ics.ui_model, m.ics.user_timeout_duration, m.ics.pages.len()), (1, 900_000, 2));
    let pg = &m.ics.pages[0];
    // le decor (bouton 0) n'est jamais choisi : selection d'ouverture sur le bouton 1, voisins entre 1 et 2 seulement
    assert_eq!(pg.default_selected, 1);
    let b = |k: usize| &pg.bogs[k].buttons[0];
    assert_eq!((b(0).left, b(0).right, b(0).upper, b(0).lower), (0, 0, 0, 0));
    assert_eq!((b(1).left, b(1).right), (1, 2));
    assert_eq!(b(2).left, 1);
    assert_eq!((m.ics.pages[1].page_id, m.ics.pages[1].default_selected), (1, 0));
    // images identiques partagees entre les pages : 2 objets en tout
    assert_eq!(m.ods.len(), 2);
}

fn ics_of(data: &[u8]) -> Ics {
    let mut segs = Vec::new();
    for e in bdauthor_core::m2ts::reassemble(data, 0x1400).unwrap() { segs.extend(bdauthor_core::m2ts::split_segments(&e.data).unwrap()); }
    Ics::parse(&segs.iter().find(|s| s.name() == "ICS").unwrap().payload).unwrap()
}

fn is_inert(b: &Button) -> bool { b.commands.len() == 1 && b.commands[0].insn == NOP_INSN && (b.upper, b.lower, b.left, b.right) == (b.button_id, b.button_id, b.button_id, b.button_id) }

#[test]
fn popup_menu_is_attached_to_the_video_playlists() { disc_test(false) }

#[test]
fn customized_popup_replaces_the_common_model_on_its_video() { disc_test(true) }

fn disc_test(custom: bool) {
    common::fr();
    let Ok(tools) = Tools::locate() else { return };
    let dir = std::env::temp_dir().join(format!("bdauthor_popup_{}_{custom}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["a", "b"] {
        assert!(Command::new(&tools.ffmpeg).args(["-y", "-v", "error", "-f", "lavfi", "-i", "testsrc=size=1280x720:rate=25:duration=3",
            "-f", "lavfi", "-i", "sine=duration=3", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"])
            .arg(dir.join(format!("{f}.mp4"))).status().unwrap().success());
    }
    let project = if custom {
        PROJECT.replacen("\"popup\": {", r##""popup_videos": [ {"video": 2, "timeout_s": 5, "pages": [ {"items": [
            {"type":"vignette","thumbnail_h":120,"x":100,"y":880,"w":200,"h":160},
            {"type":"navigation","action":"menu_principal","text":"Menu","x":800,"y":920,"w":300,"h":80,"style":{"glow":0,"zoom":0}} ] } ] } ],
          "popup": {"##, 1)
    } else { PROJECT.to_string() };
    std::fs::write(dir.join("projet.json"), project).unwrap();
    let mut logs: Vec<String> = Vec::new();
    let info = {
        let (mut log, mut prog) = (|m: &str| logs.push(m.to_string()), |_f: f64| {});
        let cancel = AtomicBool::new(false);
        let mut env = BuildEnv { tools: &tools, renderer: &Flat, cancel: &cancel, log: &mut log, progress: &mut prog };
        build_project(&dir.join("projet.json"), &dir.join("out"), &mut env).unwrap()
    };
    assert!(info.report.ok(), "{}", info.report.render());
    let bd = dir.join("out/BDMV");
    // video 1 : SubPath de type 3 vers le clip 81000 ; video 2 exclue : pas de SubPath
    let pl = Mpls::parse(&std::fs::read(bd.join("PLAYLIST/00000.mpls")).unwrap()).unwrap();
    assert_eq!(pl.subpaths.len(), 1, "{logs:?}");
    assert_eq!((pl.subpaths[0].subpath_type, pl.subpaths[0].items[0].clip.as_str()), (3, "81000"));
    let pl2 = Mpls::parse(&std::fs::read(bd.join("PLAYLIST/00001.mpls")).unwrap()).unwrap();
    if custom {
        assert_eq!((pl2.subpaths[0].subpath_type, pl2.subpaths[0].items[0].clip.as_str()), (3, "81001"));
        let ics = ics_of(&std::fs::read(bd.join("STREAM/81001.m2ts")).unwrap());
        assert_eq!((ics.user_timeout_duration, ics.pages.len(), ics.pages[0].bogs.len()), (5 * 90_000, 1, 2));
        // « Menu » : retour a l'accueil (reglage propre a ce pop-up), pas a la page d'origine comme le modele commun
        assert_eq!(ics.pages[0].bogs[1].buttons[0].commands[0].insn, bdauthor_core::mobj::JUMP_TITLE_INSN);
    } else {
        assert!(pl2.subpaths.is_empty());
        assert!(!bd.join("STREAM/81001.m2ts").exists());
    }

    let ics = ics_of(&std::fs::read(bd.join("STREAM/81000.m2ts")).unwrap());
    assert_eq!((ics.ui_model, ics.user_timeout_duration, ics.pages.len()), (1, 10 * 90_000, 2));
    let btns = |p: usize| -> Vec<&Button> { ics.pages[p].bogs.iter().flat_map(|g| g.buttons.iter()).collect() };
    let p0 = btns(0);
    let live: Vec<&&Button> = p0.iter().filter(|b| !is_inert(b)).collect();
    // 3 chapitres sur 4 (la video n'en a que 3), « Plus », « Fermer » ; le decor (bandeau, titre) en boutons inertes
    assert_eq!(live.len(), 5, "{:?}", p0.iter().map(|b| b.commands.iter().map(|c| c.text()).collect::<Vec<_>>()).collect::<Vec<_>>());
    assert!(p0.len() > live.len());
    assert!(!is_inert(p0[ics.pages[0].default_selected as usize]));
    // chapitre 2 : ferme le menu puis saute au repere 1 de la playlist en cours
    let ins = |b: &Button| b.commands.iter().map(|c| (c.insn, c.dst, c.src)).collect::<Vec<_>>();
    assert_eq!(ins(live[1]), vec![(POPUP_OFF_INSN, 0, 0), (LINK_MK_INSN, 1, 0)]);
    assert_eq!(ins(live[3]), vec![(SET_BUTTON_PAGE_INSN, 0, 0x8000_0001)]);
    assert_eq!(ins(live[4]), vec![(POPUP_OFF_INSN, 0, 0)]);
    // les morceaux de decor ne recouvrent aucun bouton
    let ods_size = |b: &Button| (b.x as i32, b.y as i32);
    for d in p0.iter().filter(|b| is_inert(b)) {
        for l in &live { assert_ne!(ods_size(d), ods_size(l)); }
    }
    // page 2 : « Menu » revient a la page d'ou la video a ete lancee (registre de retour), « Retour » a la page 1 du pop-up
    let p1 = btns(1);
    assert_eq!(ins(p1[0]), vec![(JUMP_TITLE_REG_INSN, 1, 0)]);
    assert_eq!(ins(p1[1]), vec![(SET_BUTTON_PAGE_INSN, 0, 0x8000_0000)]);
    if let Some(keep) = std::env::var("BDAUTHOR_TEST_OUT").ok().filter(|_| !custom) {
        let _ = std::fs::remove_dir_all(&keep);
        std::fs::rename(dir.join("out"), &keep).unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn popup_pages_are_edited_apart_from_the_main_menu() {
    use bdauthor_core::design::Target;
    use bdauthor_core::editor::{list_menu_pages, move_page_in, MenuId, page_set, starter_popup_page, with_page_set};
    common::fr();
    let v = json::parse(PROJECT).unwrap();
    let mut d = Designs::from_value(v.get("layout").unwrap()).unwrap();
    d.home = Some(Target::Main(0));
    let main_before = d.free.clone();
    // pop-up : 3 pages, la page 3 (de depart) ; « Retour » de la page 2 vise la page 1 du pop-up
    d.popup.as_mut().unwrap().pages.push(starter_popup_page());
    assert_eq!(page_set(&d, MenuId::Popup).len(), 3);
    // la page de depart : vignettes de la video en cours (chapitres 1 a 4) et « Fermer »
    let st = &page_set(&d, MenuId::Popup)[2];
    let ranks: Vec<Option<u32>> = st.items.iter().filter_map(|it| match it.kind { Kind::Slot { video: None, chapter, .. } => Some(chapter), _ => None }).collect();
    assert_eq!(ranks, vec![Some(1), Some(2), Some(3), Some(4)]);
    assert!(st.items.iter().any(|it| matches!(it.kind, Kind::Nav { action: NavAction::Close, .. })));
    // deplacement de la page 1 du pop-up a la fin : la destination « page 1 » suit, le menu principal ne bouge pas
    with_page_set(&mut d, MenuId::Popup, |x| move_page_in(x, 0, 2));
    let back = &page_set(&d, MenuId::Popup)[0].items[1];
    assert!(matches!(back.kind, Kind::Nav { target: Some(Target::Main(2)), .. }), "{:?}", back.kind);
    assert_eq!((d.free.clone(), d.home), (main_before.clone(), Some(Target::Main(0))));
    // suppression d'une page du pop-up par sa fiche de page : destinations renumerotees dans le pop-up seulement
    let pages = {
        let mut m = bdauthor_core::model::ProjectModel::default();
        m.designs = d.clone();
        list_menu_pages(&m, MenuId::Popup)
    };
    assert!(pages.iter().all(|p| p.menu == MenuId::Popup));
    pages[2].remove_design(&mut d);
    assert_eq!(page_set(&d, MenuId::Popup).len(), 2);
    assert!(matches!(page_set(&d, MenuId::Popup)[0].items[1].kind, Kind::Nav { target: None, .. }));
    assert_eq!(d.free, main_before);
}

/// L'editeur (fleches, liste des boutons) voit les memes boutons que le disque : vignettes de la video en cours, « Fermer », « Menu ».
#[test]
fn popup_buttons_are_those_of_the_disc() {
    use bdauthor_core::action::ButtonAction as A;
    use bdauthor_core::design::Target;
    use bdauthor_core::editor::{list_menu_pages, sim_buttons, MenuId};
    let v = json::parse(PROJECT).unwrap();
    let mut m = bdauthor_core::model::ProjectModel::default();
    m.designs = Designs::from_value(v.get("layout").unwrap()).unwrap();
    let acts: Vec<Vec<A>> = list_menu_pages(&m, MenuId::Popup).iter()
        .map(|i| sim_buttons(i, i.design(&m.designs).unwrap(), &ButtonStyle::default(), 2).iter().map(|b| b.action).collect()).collect();
    assert_eq!(acts, vec![
        vec![A::Seek(Some(1)), A::Seek(Some(2)), A::Seek(Some(3)), A::Seek(Some(4)), A::Next, A::Close],
        vec![A::MainMenu, A::Go(Target::Main(0))],
    ]);
}

#[test]
fn a_video_can_have_its_own_popup() {
    use bdauthor_core::editor::{customize_popup, page_set, page_set_mut, MenuId};
    common::fr();
    let v = json::parse(PROJECT).unwrap();
    let mut d = Designs::from_value(v.get("layout").unwrap()).unwrap();
    // la video 2 est exclue du modele commun : elle n'a un pop-up qu'une fois personnalisee
    assert!(d.popup_for(0).is_some() && d.popup_for(1).is_none());
    customize_popup(&mut d, 1);
    assert_eq!(page_set(&d, MenuId::PopupOf(1)), page_set(&d, MenuId::Popup));
    assert!(d.popup_custom[&1].excluded.is_empty());
    // la copie est independante, et personnaliser a nouveau ne l'ecrase pas
    page_set_mut(&mut d, MenuId::PopupOf(1)).truncate(1);
    d.popup_custom.get_mut(&1).unwrap().timeout_s = None;
    customize_popup(&mut d, 1);
    assert_eq!((page_set(&d, MenuId::Popup).len(), d.popup_for(1).unwrap().pages.len()), (2, 1));
    assert_eq!(d.popups_in_use(2).iter().map(|x| x.0).collect::<Vec<_>>(), vec![None, Some(1)]);
    // JSON
    assert_eq!(Designs::from_value(&d.to_value()).unwrap(), d);
    // le pop-up suit sa video : echange, puis retrait d'une video qui precede, puis de la video elle-meme
    d.swap_videos(1, 2);
    assert_eq!(d.popup_custom.keys().copied().collect::<Vec<_>>(), vec![2]);
    d.remove_video(0);
    assert_eq!(d.popup_custom.keys().copied().collect::<Vec<_>>(), vec![1]);
    // personnalise sans page : pas de pop-up, meme si le modele commun couvre la video
    page_set_mut(&mut d, MenuId::PopupOf(1)).clear();
    d.popup.as_mut().unwrap().excluded.clear();
    assert!(d.popup.as_ref().unwrap().covers(1) && d.popup_for(1).is_none());
    d.remove_video(1);
    assert!(d.popup_custom.is_empty());
    // sans modele commun : page de depart
    d.popup = None;
    customize_popup(&mut d, 0);
    assert_eq!(d.popup_for(0).unwrap().pages.len(), 1);
}

#[test]
fn removing_a_language_clears_it_from_the_popups() {
    use bdauthor_core::design::Target;
    use bdauthor_core::editor::customize_popup;
    let mut m = bdauthor_core::model::ProjectModel::default();
    let id = m.add_language("Français", "fra");
    m.designs.popup = Some(Default::default());
    let mut page = bdauthor_core::editor::starter_popup_page();
    let k = page.items.len() - 1;
    if let Kind::Nav { action, target, .. } = &mut page.items[k].kind { *action = NavAction::Goto; *target = Some(Target::Audio(id, None)); }
    m.designs.popup.as_mut().unwrap().pages.push(page);
    customize_popup(&mut m.designs, 0);
    m.remove_language(id);
    for p in [m.designs.popup.as_ref().unwrap(), &m.designs.popup_custom[&0]] {
        assert!(matches!(p.pages[0].items[k].kind, Kind::Nav { target: None, .. }));
    }
}

/// La verification du projet signale les pop-up utilises, comme les pages du menu ; pas ceux qui n'iront pas sur le disque.
#[test]
fn project_validation_covers_the_popups() {
    use bdauthor_core::design::{SubChoice, Target};
    use bdauthor_core::editor::{customize_popup, starter_popup_page};
    use bdauthor_core::model::{ProjectModel, VideoEntry};
    common::fr();
    let mut m = ProjectModel::default();
    m.videos = vec![VideoEntry::new("a.mp4")];
    let probs = |m: &ProjectModel| -> Vec<String> { m.validate(std::path::Path::new("/nonexistent")).into_iter().filter(|p| !p.starts_with("Vidéo 1")).collect() };
    m.designs.popup = Some(Default::default());
    m.designs.popup.as_mut().unwrap().pages.push(starter_popup_page());
    assert!(probs(&m).is_empty(), "{:?}", probs(&m));
    let it = m.designs.popup.as_mut().unwrap().pages[0].items.last_mut().unwrap();
    if let Kind::Nav { action, target, .. } = &mut it.kind { *action = NavAction::Goto; *target = Some(Target::Audio(9, Some(5))); }
    it.sub = SubChoice::Lang(9);
    it.look.sounds = Some(bdauthor_core::style::ItemSounds { select: "bip.wav".into(), ..Default::default() });
    it.look.skin.sel_frames = vec!["anim.png".into()];
    let want = ["la destination n'existe pas", "destination invalide", "langue de sous-titres", "bip.wav", "anim.png"];
    for (custom, place) in [(false, "page 1 du pop-up"), (true, "pop-up de la vidéo 1")] {
        if custom { customize_popup(&mut m.designs, 0); }
        let p = probs(&m);
        for w in want { assert!(p.iter().any(|x| x.contains(w)), "{w} : {p:?}"); }
        assert!(p.iter().filter(|x| !x.contains("bip.wav")).all(|x| x.contains(place)), "{p:?}");
    }
    // pop-up vide pour la seule video : le modele commun ne sert plus
    m.designs.popup_custom.get_mut(&0).unwrap().pages.clear();
    assert!(probs(&m).is_empty(), "{:?}", probs(&m));
}
