//! Menus du disque : pages du menu principal et menus pop-up des videos.
use super::background::{fps_str, menu_bg_clip, own_background, MenuBg};
use super::buttons::{decor_pieces, page_buttons, underlay, ButtonEnv, SlotSpec};
use super::settings::{page_errors, Settings, Tracks};
use super::videos::Videos;
use super::{bad, layout_failure, mmss, parse_chapters, snap_mark, BuildEnv, Chapter, Decor, Result, MAX_CHAPTERS};
use crate::action::{Back, ButtonAction, Place, Step};
use crate::convert::{generate_pages, GenVideo};
use crate::design::{Designs, Item, Kind, NavAction, PageDesign, PageMusic, PageVisual, Popup, PopupReturn, Target, VideoFrame};
use crate::disc::DiscWriter;
use crate::ffmpeg::{EncodeOpts, Error, Tools};
use crate::i18n::tr;
use crate::ig::py_round;
use crate::json::Value;
use crate::menu::{build_menu_clip, build_menu_pages_clip, required_ics_pts, MenuButton, MenuOptions};
use crate::mobj::{Command, JUMP_TITLE_INSN, JUMP_TITLE_REG_INSN, LINK_MK_INSN, MOVE_RI_INSN, NOP_INSN, POPUP_OFF_INSN};
use crate::nav::{make_playlist, AudioStn, PlaylistParams, VideoStn};
use crate::trf;
use crate::tsclip::{ClipScan, FRAME_RATES};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Registre du titre ou revenir a la fin d'une video (0 = Top Menu, donc l'accueil).
pub(super) const R_RETURN: u32 = 1;
/// Registre de la langue audio choisie par un bouton (`Language::id` ; 0 : aucune).
pub(super) const R_AUDIO: u32 = 2;
/// Numero du clip IG de la page 0 du menu principal, et du menu pop-up de la video 0.
const MENU_CLIP_BASE: u32 = 80002;
const POPUP_CLIP_BASE: u32 = 81000;
/// Taille maximale d'un clip de menu.
const MAX_MENU_CLIP: usize = 6 * 1024 * 1024;

fn nop() -> Command { Command::new(NOP_INSN, 0, 0) }
fn jump_title(t: u32) -> Command { Command::new(JUMP_TITLE_INSN, t, 0) }

// ------------------------------------------------------------------ mise en page et numerotation
/// Mise en page du disque, chapitres des videos, sons des boutons.
pub(super) struct Menus {
    pub(super) designs: Designs,
    /// chapitres de chaque video
    chapters: Vec<Vec<Chapter>>,
    /// un identifiant par fichier son distinct
    pub(super) sounds: BTreeMap<String, u8>,
}

/// Pages du menu principal, puis pages des pop-up utilises par `n` videos.
fn all_pages(ds: &Designs, n: usize) -> impl Iterator<Item = &PageDesign> {
    ds.free.iter().chain(ds.popups_in_use(n).into_iter().flat_map(|(_, p)| p.pages.iter()))
}

impl Menus {
    /// Pages du projet ; un projet sans page recoit les pages de depart (grille des videos, pages de chapitres).
    pub(super) fn read(job: &Settings, videos: &Videos, env: &mut BuildEnv) -> Result<Menus> {
        let n = job.vids.len();
        let chapters: Vec<Vec<Chapter>> = job.vids.iter().zip(&videos.scans).map(|(v, sc)| parse_chapters(v, sc)).collect::<Result<_>>()?;
        let mut designs = job.designs()?.unwrap_or_default();
        if designs.free.is_empty() {
            let gv: Vec<GenVideo> = chapters.iter().enumerate()
                .map(|(i, ch)| GenVideo { title: job.video_title(i), chapters: ch.iter().map(|c| (c.t_rel, c.name.clone())).collect() })
                .collect();
            designs.free = generate_pages(&gv, &job.title, &designs.style).map_err(Error::Format)?.free;
            (env.log)(&trf!("no menu page: {} starter page(s) generated", designs.free.len()));
        }
        let sounds = sound_ids(&designs, n)?;
        if designs.free.is_empty() {
            return bad(tr("no menu page: add at least one page in the editor"));
        }
        let errs = page_errors(&designs.free, n, &mut *env.log);
        if !errs.is_empty() {
            return layout_failure(&errs, &mut *env.log);
        }
        Ok(Menus { designs, chapters, sounds })
    }
}

/// Sons des menus : un identifiant par fichier distinct, dans l'ordre de rencontre (style du projet puis elements).
fn sound_ids(ds: &Designs, n: usize) -> Result<BTreeMap<String, u8>> {
    let mut order: Vec<&str> = Vec::new();
    for it in all_pages(ds, n).flat_map(|d| d.items.iter()).filter(|it| it.is_button()) {
        let (select, activate) = it.look.sounds(&ds.style);
        for f in [select, activate] {
            if !f.is_empty() && !order.contains(&f) { order.push(f); }
        }
    }
    if order.len() > crate::sound::MAX_SOUNDS { return bad(trf!("too many different menu sounds ({}, {} at most)", order.len(), crate::sound::MAX_SOUNDS)); }
    Ok(order.into_iter().enumerate().map(|(k, f)| (f.to_string(), k as u8)).collect())
}

/// Numeros de titre : videos 1..n, pages n+1..n+P, puis « lecture depuis un repere » des videos qui en ont besoin, puis « Tout lire ».
pub(super) struct Titles {
    pub(super) videos: usize,
    pub(super) pages: usize,
    /// reperes de chaque video (45 kHz)
    pub(super) marks: Vec<Vec<u32>>,
    /// video -> titre « lecture depuis un repere »
    pub(super) from_mark: BTreeMap<usize, u32>,
    pub(super) play_all: Option<u32>,
    pub(super) total: u32,
    /// page d'accueil
    pub(super) home: usize,
}

impl Titles {
    pub(super) fn assign(menus: &Menus, videos: &Videos) -> Result<Titles> {
        let (ds, n, np) = (&menus.designs, videos.scans.len(), menus.designs.free.len());
        let marks = chapter_marks(menus, videos)?;
        let mut total = (n + np) as u32;
        let mut from_mark: BTreeMap<usize, u32> = BTreeMap::new();
        for v in 0..n {
            if ds.free.iter().any(|d| d.items.iter().any(|it| it.fixed_video() == Some(v) && it.chapter_start().is_some())) {
                total += 1;
                from_mark.insert(v, total);
            }
        }
        let uses_play_all = all_pages(ds, n).any(|d| d.items.iter().any(|it| matches!(it.kind, Kind::Nav { action: NavAction::PlayAll, .. })));
        let play_all = uses_play_all.then(|| { total += 1; total });
        let home = match ds.home {
            None => 0,
            Some(Target::Main(q)) if q < np => q,
            Some(_) => return bad(tr("home page does not exist (page deleted?)")),
        };
        Ok(Titles { videos: n, pages: np, marks, from_mark, play_all, total, home })
    }
    pub(super) fn video(&self, v: usize) -> u32 { v as u32 + 1 }
    pub(super) fn page(&self, k: usize) -> u32 { (self.videos + 1 + k) as u32 }
    fn back(&self, b: Back) -> u32 { match b { Back::Home => 0, Back::Page(q) => self.page(q) } }
    /// Rang du repere `mark` de la video `v`.
    fn mark_rank(&self, v: usize, mark: u32) -> u32 { self.marks[v].iter().position(|&m| m == mark).unwrap_or(0) as u32 }
}

/// Reperes de chaque video : ses chapitres (touches chapitre suivant / precedent) et les departs des vignettes de chapitre ; chaque
/// repere est cale sur l'image d'acces qui precede.
fn chapter_marks(menus: &Menus, videos: &Videos) -> Result<Vec<Vec<u32>>> {
    let mut marks: Vec<Vec<u32>> = Vec::with_capacity(videos.scans.len());
    for (i, sc) in videos.scans.iter().enumerate() {
        let dur = (sc.end90 - sc.start90) as f64 / 90000.0;
        let mut set: BTreeSet<u32> = menus.chapters[i].iter().map(|c| c.mark45).collect();
        for (k, d) in menus.designs.free.iter().enumerate() {
            for t in d.items.iter().filter(|it| it.fixed_video() == Some(i)).filter_map(Item::chapter_start) {
                if t >= dur {
                    return bad(trf!("page {}: chapter thumbnail at {} beyond the end of video {} ({})", k + 1, mmss(t), i + 1, mmss(dur)));
                }
                set.insert(snap_mark(sc, t));
            }
        }
        if !set.is_empty() { set.insert((sc.start90 / 2) as u32); }
        if set.len() > MAX_CHAPTERS { return bad(trf!("video {}: {} chapter marks, {} at most", i + 1, set.len(), MAX_CHAPTERS)); }
        marks.push(set.into_iter().collect());
    }
    Ok(marks)
}

/// Prochains numeros libres : playlist et clip de fond.
pub(super) struct Numbers { pub(super) playlist: u32, pub(super) background: u32 }

impl Numbers {
    pub(super) fn take_playlist(&mut self) -> u32 { self.playlist += 1; self.playlist - 1 }
    pub(super) fn take_background(&mut self) -> u32 { self.background += 1; self.background - 1 }
}

// ------------------------------------------------------------------ dessin commun
/// Image d'une video a un instant (ms), recadree ou non : une meme image peut servir recadree de plusieurs facons.
type FrameKey = (usize, i64, [i64; 4]);

fn frame_key(f: &VideoFrame) -> Option<FrameKey> {
    let c = f.crop.map_or([-1; 4], |c| c.map(|v| (v * 1e4).round() as i64));
    Some((f.video?, (f.at * 1000.0).round() as i64, c))
}

/// Tout ce que partagent les pages : projet, videos, tailles, fond du projet, images extraites des videos.
pub(super) struct Look<'a> {
    pub(super) job: &'a Settings,
    pub(super) tracks: &'a Tracks,
    pub(super) videos: &'a Videos,
    pub(super) menus: &'a Menus,
    pub(super) titles: &'a Titles,
    tmp: &'a Path,
    /// taille des videos (et des fonds), taille des menus
    size: (u32, u32),
    pub(super) menu_size: (u32, u32),
    /// echelle du plan 1920 vers le menu
    s: f64,
    /// cadence et options des clips de fond
    fps: &'static str,
    still_opts: EncodeOpts,
    /// image de fond du projet, fond video et musique du projet
    image: Option<PathBuf>,
    bg: MenuBg,
    /// « Image de la video » : fichiers extraits
    frames: BTreeMap<FrameKey, PathBuf>,
}

impl<'a> Look<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(job: &'a Settings, tracks: &'a Tracks, videos: &'a Videos, menus: &'a Menus, titles: &'a Titles, tmp: &'a Path, env: &mut BuildEnv) -> Result<Look<'a>> {
        let first = &videos.scans[0];
        let fmt = (first.width, first.height, first.fps);
        for (i, sc) in videos.scans.iter().enumerate().skip(1) {
            if (sc.width, sc.height, sc.fps) != fmt {
                (env.log)(&trf!("warning: video {} is {}x{} {} fps, the first is {}x{} {} fps (a format change can cause a freeze during playback)", i + 1, sc.width, sc.height, sc.fps, fmt.0, fmt.1, fmt.2));
            }
        }
        let size = (first.width, first.height);
        let wanted = job.menu("size").and_then(Value::as_str);
        let menu_size = crate::model::menu_size_for(wanted, size);
        if wanted.and_then(crate::model::parse_menu_size).is_some() && !matches!(menu_size, (1920, 1080) | (1280, 720)) {
            (env.log)(&trf!("warning: menu size {}x{} is not a standard Blu-ray format (1920x1080 or 1280x720): some players may refuse the menu", menu_size.0, menu_size.1));
        }
        let bg = MenuBg::new(env.tools, job.menu_file("background_video"), job.menu_flag("background_video_audio").unwrap_or(false), job.menu_file("music"), job.fond_s, job.lang, job.cache_dir.clone())?;
        let frames = extract_frames(job, videos, &menus.designs, tmp, env.tools)?;
        Ok(Look {
            job, tracks, videos, menus, titles, tmp, size, menu_size, s: menu_size.0 as f64 / 1920.0,
            fps: fps_str(first.fps)?, still_opts: EncodeOpts { crf: job.eopts.crf, preset: job.eopts.preset.clone(), ..Default::default() },
            image: job.menu("background").and_then(Value::as_str).map(|f| job.path(f)), bg, frames,
        })
    }

    /// Dessin d'un texte, d'une image ou d'une forme a l'echelle `k`, a plat (sans la rotation de l'element : aussi pour
    /// l'interieur d'un bouton).
    fn flat_decor(&self, it: &Item, k: f64) -> Option<Decor> {
        let (x, y, w, h) = it.scaled(k);
        match &it.kind {
            Kind::Text { text, size, color, align, font, deco, .. } => {
                let font = if font.is_empty() { String::new() } else { let c = self.job.path(font); if c.is_file() { c.to_string_lossy().into_owned() } else { font.clone() } };
                Some(Decor::Text { text: text.clone(), x, y, w, h, size: py_round(*size as f64 * k) as i32, color: *color, align: *align, font, deco: deco.scaled(k) })
            }
            Kind::Image { frame: Some(f), .. } => {
                let path = self.frames.get(&frame_key(f)?)?.clone();
                Some(Decor::Image { path, x, y, w, h })
            }
            Kind::Image { path, .. } => Some(Decor::Image { path: self.job.path(path), x, y, w, h }),
            Kind::Shape { shape, paint } => Some(Decor::Shape { shape: *shape, x, y, w, h, paint: paint.scaled(k) }),
            _ => None,
        }
    }

    /// Textes, images et formes non cliquables (les cliquables sont des boutons), a l'echelle `k`, avec leur rang dans l'ordre de
    /// superposition : il sert a poser sur les boutons ce qui est au-dessus d'eux.
    fn decor(&self, d: &PageDesign, k: f64) -> Vec<(usize, Decor)> {
        d.items.iter().enumerate().filter(|(_, it)| it.link().is_none())
            .filter_map(|(rank, it)| self.flat_decor(it, k).map(|x| (rank, x.rotated(it.angle())))).collect()
    }

    /// Boutons de la page `d`, surface d'objets graphiques de chacun et identifiant de son element.
    fn buttons(&self, env: &BuildEnv, d: &PageDesign, decor: &[(usize, Decor)], at: Place, commands: &dyn Fn(ButtonAction, Step) -> Vec<Command>) -> Result<(Vec<MenuButton>, Vec<u64>, Vec<u32>)> {
        page_buttons(&ButtonEnv {
            tools: env.tools, renderer: env.renderer, style: &self.menus.designs.style, abs: &|f| self.job.path(f), to_decor: &|it, k| self.flat_decor(it, k),
            slot_spec: &|it| self.slot_spec(it), at, commands, s: self.s, plane: self.menu_size, langs: &self.tracks.lang_ids, sounds: &self.menus.sounds,
        }, d, decor)
    }

    /// Contenu d'une vignette : son libelle (a defaut l'instant du chapitre, ou le titre de la video) et son image.
    fn slot_spec(&self, it: &Item) -> Option<SlotSpec> {
        let Kind::Slot { video: Some(v), start, label, thumb_at, .. } = &it.kind else { return None };
        let vj = self.job.vids.get(*v)?;
        let label = if !label.is_empty() { label.clone() } else if let Some(t) = start { mmss(*t) } else { self.job.video_title(*v) };
        let at = thumb_at.or(*start).or_else(|| vj.get("thumbnail_s").and_then(Value::as_f64));
        Some(SlotSpec { label, source: self.job.video_path(*v).ok()?, at, duration: self.videos.durations[*v] })
    }

    /// Fond propre a une page (si sa mise en page en definit un) : (fond anime ou sonore, image de base).
    fn page_bg(&self, d: &PageDesign, tools: &Tools) -> Result<Option<(MenuBg, Option<PathBuf>)>> {
        if d.bg.is_default() { return Ok(None); }
        let (video, sound, base) = match &d.bg.visual {
            PageVisual::Project => (self.bg.video.clone(), self.bg.video_audio, self.image.clone()),
            PageVisual::Image(f) => (None, false, Some(self.job.path(f))),
            PageVisual::Video(f, a) => (Some(self.job.path(f)), *a, None),
        };
        let music = match &d.bg.music { PageMusic::Project => self.bg.music.clone(), PageMusic::Silent => None, PageMusic::File(f) => Some(self.job.path(f)) };
        Ok(Some((MenuBg::new(tools, video, sound, music, self.job.fond_s, self.job.lang, self.job.cache_dir.clone())?, base)))
    }

    /// Reglages d'un clip de menu sur une video de fond `sc`.
    fn menu_options(&self, sc: &ClipScan, pts: u64, ui_model: u8, anim_fps: u32) -> MenuOptions {
        MenuOptions {
            ics_pts: pts, video_size: self.menu_size, ui_model, rgb_colors: 63, frame_rate_code: FRAME_RATES.iter().find(|r| r.0 == sc.fps).map_or(1, |r| r.2),
            anim_fps: if anim_fps == 0 { crate::design::DEFAULT_ANIM_FPS } else { anim_fps } as f64,
        }
    }
    fn ics_pts(&self, pix: &[u64]) -> u64 { required_ics_pts(pix, (self.menu_size.0 as u64, self.menu_size.1 as u64), 42956, 9000) }
}

/// Extrait une fois chaque « Image de la video » utilisee (1920 x 1080, recadree en 16/9) dans le dossier temporaire.
fn extract_frames(job: &Settings, videos: &Videos, ds: &Designs, tmp: &Path, tools: &Tools) -> Result<BTreeMap<FrameKey, PathBuf>> {
    let mut files: BTreeMap<FrameKey, PathBuf> = BTreeMap::new();
    let mut sizes: BTreeMap<usize, (u32, u32)> = BTreeMap::new();
    for it in all_pages(ds, job.vids.len()).flat_map(|d| d.items.iter()) {
        let Kind::Image { frame: Some(fr), .. } = &it.kind else { continue };
        let Some(key) = frame_key(fr) else { continue };
        let v = key.0;
        if v >= job.vids.len() || files.contains_key(&key) { continue; }
        let src = job.video_path(v)?;
        // image entiere de la video (1920 de large, proportions de la video), puis la zone gardee
        let size = match sizes.get(&v) {
            Some(s) => *s,
            None => {
                let s = crate::framesrc::full_frame_size(tools, &src)?;
                sizes.insert(v, s);
                s
            }
        };
        let f = tmp.join(format!("image_video_{}_{}_{}.png", v + 1, key.1, files.len()));
        crate::framesrc::write_video_frame_png(tools, &src, size, videos.durations[v], fr, &f)?;
        files.insert(key, f);
    }
    Ok(files)
}

/// Avertissement quand les images des boutons depassent ce qu'un lecteur garantit.
fn weight_note(pix: &[u64], what: &str) -> Option<String> {
    let total: u64 = pix.iter().sum();
    (total > crate::style::DECODED_LIMIT).then(|| trf!("warning: {}: button images of {} MB, beyond the {} MB a player guarantees (lighten glows, enlargements, activated states or number of buttons)", what, format!("{:.1}", total as f64 / 1048576.0), format!("{:.0}", crate::style::DECODED_LIMIT as f64 / 1048576.0)))
}

// ------------------------------------------------------------------ menu principal
pub(super) struct MenuStats { pub(super) pts: u64, pub(super) bytes: usize, pub(super) objects: usize, pub(super) palette: usize }

/// Lancement automatique d'une page : nombre de passages du fond, puis commandes du bouton choisi.
pub(super) type Idle = (u32, Vec<Command>);

pub(super) struct MainPages {
    pub(super) first: MenuStats,
    /// lancement automatique de chaque page
    pub(super) idle: Vec<Option<Idle>>,
    /// clips de fond animes ou sonores (pour le resume de la construction)
    pub(super) animated: BTreeSet<u32>,
}

/// Clip de fond d'une page ; `looping` : anime ou sonore (le menu tourne alors toujours en boucle).
#[derive(Clone)]
struct PageBack { num: u32, scan: ClipScan, looping: bool }

/// Fond commun du menu (clip n), puis une page de menu par page de la mise en page : titre n+1+k, playlist n+k, clip IG 80002+k.
pub(super) fn main_pages(look: &Look, next: &mut Numbers, files: &mut DiscWriter, env: &mut BuildEnv) -> Result<MainPages> {
    let common = common_background(look, files, env)?;
    (env.progress)(0.9);
    let mut first: Option<MenuStats> = None;
    let mut idle = Vec::new();
    let mut animated = BTreeSet::new();
    for (k, d) in look.menus.designs.free.iter().enumerate() {
        let what = trf!("page {}{}", k + 1, if d.name.is_empty() { String::new() } else { format!(" ({})", d.name) });
        let at = Place { popup: false, page: k, pages: look.titles.pages, home: look.titles.home, videos: look.titles.videos, chapters: None };
        let (buttons, pix, ids) = look.buttons(env, d, &look.decor(d, look.s), at, &|a, step| main_commands(look, a, step))?;
        if buttons.is_empty() { return bad(trf!("{}: no button (the player could not leave it)", what)); }
        if let Some(m) = weight_note(&pix, &what) { (env.log)(&m); }
        let back = page_background(look, k, d, &common, next, files, env)?;
        let auto = auto_launch(d, &buttons, &ids, &back.scan, &what, env);
        let stats = write_page(look, k, d, &buttons, &pix, &back, auto.is_some(), &what, files)?;
        if back.looping { animated.insert(back.num); }
        idle.push(auto);
        first.get_or_insert(stats);
    }
    Ok(MainPages { first: first.expect("au moins une page"), idle, animated })
}

/// Commandes d'un bouton du menu principal.
fn main_commands(look: &Look, action: ButtonAction, step: Step) -> Vec<Command> {
    let t = look.titles;
    let set_ret = |b: Back| Command::new(MOVE_RI_INSN, R_RETURN, t.back(b));
    let mut c = Vec::new();
    // langue audio : la langue est retenue dans R_AUDIO, chaque video choisit sa piste de cette langue a son demarrage (voir
    // `navigation`) ; langue sans piste dans aucune video (signale par la validation) : le bouton ne change rien
    if let ButtonAction::Go(Target::Audio(id, _)) = action {
        if look.tracks.has_audio(id) { c.push(Command::new(MOVE_RI_INSN, R_AUDIO, id)); }
    }
    match step {
        Step::Page(q) => c.push(jump_title(t.page(q))),
        Step::Play { video, start: None, back } => c.extend([set_ret(back), jump_title(t.video(video))]),
        Step::Play { video, start: Some(s), back } => {
            let mark = t.mark_rank(video, snap_mark(&look.videos.scans[video], s));
            // le titre existe : `Titles::assign` en donne un a chaque video qu'une vignette lance depuis un instant
            c.extend([set_ret(back), Command::new(MOVE_RI_INSN, 0, mark), jump_title(t.from_mark[&video])]);
        }
        Step::PlayAll { back } => c.extend([set_ret(back), jump_title(t.play_all.unwrap_or(0))]),
        // aucune navigation : une commande vide (sans elle, le bouton menerait au Top Menu)
        Step::Stay | Step::Missing | Step::Seek(_) | Step::ClosePopup | Step::MainMenu => c.push(nop()),
    }
    c
}

/// Fond de menu commun (clip n) : image du projet ou fond dessine, ou fond anime / sonore du projet.
fn common_background(look: &Look, files: &mut DiscWriter, env: &mut BuildEnv) -> Result<PageBack> {
    let is_svg = |f: &Path| f.extension().and_then(|e| e.to_str()).map_or(false, |e| e.eq_ignore_ascii_case("svg") || e.eq_ignore_ascii_case("svgz"));
    let png: PathBuf = match &look.image {
        // ffmpeg ne lit pas le SVG : le moteur de dessin le convertit
        Some(f) if is_svg(f) => {
            let png = look.tmp.join("fond_svg.png");
            std::fs::write(&png, crate::png::write_png(&env.renderer.compose_background(Some(f), look.size, &[]).map_err(Error::Format)?))?;
            png
        }
        Some(f) => f.clone(),
        None => {
            let f = look.tmp.join("fond.png");
            std::fs::write(&f, crate::png::write_png(&env.renderer.background(&look.job.title, look.size)))?;
            f
        }
    };
    (env.log)(tr("encoding menu background ..."));
    let num = look.titles.videos as u32;
    let scan = menu_bg_clip(env, &look.bg, Some(&png), None, look.tmp, "fond", look.job.fond_s, look.size, look.fps, &look.still_opts, files, num)?;
    Ok(PageBack { num, scan, looping: look.bg.animated() })
}

/// Fond de la page `k` : le fond commun si elle n'a ni fond a elle ni decor, sinon un clip avec son decor.
fn page_background(look: &Look, k: usize, d: &PageDesign, common: &PageBack, next: &mut Numbers, files: &mut DiscWriter, env: &BuildEnv) -> Result<PageBack> {
    // le decor pose sur le fond est a l'echelle de la video
    let decor: Vec<Decor> = look.decor(d, look.size.0 as f64 / 1920.0).into_iter().map(|(_, d)| d).collect();
    let own = look.page_bg(d, env.tools)?;
    let (bg, base) = match &own {
        Some((bg, base)) => (bg, base),
        None if decor.is_empty() => return Ok(common.clone()),
        None => (&look.bg, &look.image),
    };
    let num = next.take_background();
    let scan = own_background(env, bg, base, look.size, &decor, look.tmp, &format!("fond_page{k}.png"), look.job.fond_s, look.fps, &look.still_opts, files, num)?;
    Ok(PageBack { num, scan, looping: bg.animated() })
}

/// Lancement automatique : commandes du bouton choisi, executees au bout de N passages du fond (voir l'objet de la page).
fn auto_launch(d: &PageDesign, buttons: &[MenuButton], ids: &[u32], bg: &ClipScan, what: &str, env: &mut BuildEnv) -> Option<Idle> {
    let i = d.idle?;
    let Some(b) = ids.iter().position(|id| *id == i.item && i.item != 0) else {
        (env.log)(&trf!("warning: {}: the item chosen for automatic launch is not a button of the disc (ignored)", what));
        return None;
    };
    let dur = bg.end90.saturating_sub(bg.start90).max(1);
    let loops = ((i.seconds as u64 * 90_000 + dur - 1) / dur).clamp(1, 1_000_000) as u32;
    (env.log)(&trf!("{}: automatic launch after {} s ({} passes of the background, {} s each)", what, i.seconds, loops, format!("{:.1}", dur as f64 / 90_000.0)));
    Some((loops, buttons[b].commands.clone()))
}

/// Ecrit le clip IG et la playlist de la page `k`.
#[allow(clippy::too_many_arguments)]
fn write_page(look: &Look, k: usize, d: &PageDesign, buttons: &[MenuButton], pix: &[u64], back: &PageBack, auto_launch: bool, what: &str, files: &mut DiscWriter) -> Result<MenuStats> {
    let (ig, pl) = (MENU_CLIP_BASE + k as u32, (look.titles.videos + k) as u32);
    let pts = look.ics_pts(pix);
    let clip = build_menu_clip(buttons, &look.menu_options(&back.scan, pts, 0, d.anim_fps)).map_err(Error::Format)?;
    if clip.m2ts.len() > MAX_MENU_CLIP {
        return bad(trf!("{} too heavy ({} MB): reduce the number of items on the page ", what, format!("{:.1}", clip.m2ts.len() as f64 / 1e6)));
    }
    let stats = MenuStats { pts, bytes: clip.m2ts.len(), objects: clip.menu.ods.len(), palette: clip.menu.pds.entries.len() };
    files.insert(format!("STREAM/{ig:05}.m2ts"), clip.m2ts)?;
    files.insert(format!("CLIPINF/{ig:05}.clpi"), clip.clpi)?;
    files.insert(format!("PLAYLIST/{pl:05}.mpls"), make_playlist(&PlaylistParams {
        audio: back.scan.audio_codes.first().map(|&(pid, coding, fmt_rate)| AudioStn { pid, coding, fmt_rate, lang: look.job.lang }),
        // 2 = arret infini sur la derniere image : le menu ne redemarre pas ; un fond anime ou sonore tourne toujours en boucle
        still_mode: if look.job.looping || back.looping || auto_launch { 0 } else { 2 },
        ..with_ig(clip_params(back.num, &back.scan), ig, pts)
    }))?;
    Ok(stats)
}

/// Playlist d'un clip entier, avec sa piste video seulement.
pub(super) fn clip_params(num: u32, sc: &ClipScan) -> PlaylistParams {
    PlaylistParams {
        clip: format!("{num:05}"), in_time: (sc.start90 / 2) as u32, out_time: (sc.end90 / 2) as u32,
        video: VideoStn { pid: sc.video.0, coding: sc.video.1, fmt_rate: sc.video_code },
        audio: None, with_menu: false,
        ..Default::default()
    }
}

/// La meme playlist avec le menu du clip IG `ig`.
pub(super) fn with_ig(p: PlaylistParams, ig: u32, pts: u64) -> PlaylistParams {
    PlaylistParams { with_menu: true, menu_clip: format!("{ig:05}"), menu_in: (pts / 2) as u32, menu_out: (pts / 2 + 1501) as u32, ..p }
}

// ------------------------------------------------------------------ menus pop-up
/// Menu pop-up de chaque video : un clip IG (ui_model 1, toutes les pages du pop-up dans un seul ICS) declare dans un SubPath de la
/// playlist de la video, comme le disque de reference. Le film continue sous le menu. Retourne (clip, instant du menu) par video.
pub(super) fn popups(look: &Look, files: &mut DiscWriter, env: &mut BuildEnv) -> Result<BTreeMap<usize, (u32, u64)>> {
    let mut clips = BTreeMap::new();
    for (v, sc) in look.videos.scans.iter().enumerate() {
        let Some(pp) = look.menus.designs.popup_for(v) else { continue };
        if (sc.width, sc.height) != look.menu_size {
            (env.log)(&trf!("warning: video {} is {}x{}, the menus are {}x{}: no pop-up menu for this video", v + 1, sc.width, sc.height, look.menu_size.0, look.menu_size.1));
            continue;
        }
        clips.insert(v, popup_clip(look, v, pp, files, env)?);
    }
    Ok(clips)
}

fn popup_clip(look: &Look, v: usize, pp: &Popup, files: &mut DiscWriter, env: &mut BuildEnv) -> Result<(u32, u64)> {
    let what = trf!("pop-up menu of video {}", v + 1);
    let mut all_buttons: Vec<Vec<MenuButton>> = Vec::new();
    let mut all_pix: Vec<u64> = Vec::new();
    for (k, model) in pp.pages.iter().enumerate() {
        let d = popup_page(look, v, model);
        let at = Place { popup: true, page: k, pages: pp.pages.len(), home: look.titles.home, videos: look.titles.videos, chapters: Some(look.menus.chapters[v].len()) };
        let decor = look.decor(&d, look.s);
        let (mut buttons, mut pix, ids) = look.buttons(env, &d, &decor, at, &|a, step| popup_commands(look, v, pp, a, step))?;
        if buttons.is_empty() { return bad(trf!("{}, page {}: no button", what, k + 1)); }
        popup_decor(look, &d, &decor, &mut buttons, &mut pix, &ids, env)?;
        all_pix.extend(pix);
        all_buttons.push(buttons);
    }
    if let Some(m) = weight_note(&all_pix, &what) { (env.log)(&m); }
    let pts = look.ics_pts(&all_pix);
    let refs: Vec<&[MenuButton]> = all_buttons.iter().map(Vec::as_slice).collect();
    let anim_fps = pp.pages.first().map_or(0, |d| d.anim_fps);
    let clip = build_menu_pages_clip(&refs, &look.menu_options(&look.videos.scans[v], pts, 1, anim_fps), pp.timeout_s.map_or(0, |s| s * 90_000)).map_err(Error::Format)?;
    if clip.m2ts.len() > MAX_MENU_CLIP {
        return bad(trf!("{} too heavy ({} MB): reduce the number of items", what, format!("{:.1}", clip.m2ts.len() as f64 / 1e6)));
    }
    let num = POPUP_CLIP_BASE + v as u32;
    (env.log)(&trf!("{}: {} page(s), {} KB", what, pp.pages.len(), format!("{:.0}", clip.m2ts.len() as f64 / 1024.0)));
    files.insert(format!("STREAM/{num:05}.m2ts"), clip.m2ts)?;
    files.insert(format!("CLIPINF/{num:05}.clpi"), clip.clpi)?;
    Ok((num, pts))
}

/// Page `model` reprise pour la video `v` : ses vignettes montrent la video ou son chapitre de ce rang (absentes au-dela).
fn popup_page(look: &Look, v: usize, model: &PageDesign) -> PageDesign {
    let mut d = model.clone();
    for i in 0..d.items.len() { d.ensure_id(i); }
    d.items.retain_mut(|it| {
        let Kind::Slot { video, start, chapter, label, .. } = &mut it.kind else { return true };
        let (t, name) = match *chapter {
            None => (None, look.job.video_title(v)),
            Some(r) => match chapter_of_rank(look, v, r) { Some(c) => (Some(c.t_rel), c.name.clone()), None => return false },
        };
        *video = Some(v);
        *start = t;
        if label.is_empty() { *label = name; }
        true
    });
    d
}

/// Chapitre de rang `r` (1-based) de la video `v`.
fn chapter_of_rank<'a>(look: &'a Look, v: usize, r: u32) -> Option<&'a Chapter> { look.menus.chapters[v].get((r as usize).wrapping_sub(1)) }

/// Commandes d'un bouton du pop-up `pp` pendant la video `v`.
fn popup_commands(look: &Look, v: usize, pp: &Popup, action: ButtonAction, step: Step) -> Vec<Command> {
    let t = look.titles;
    let popup_off = Command::new(POPUP_OFF_INSN, 0, 0);
    let mut c = Vec::new();
    // langue audio : retenue pour les videos suivantes, et effet immediat sur la video en cours
    if let ButtonAction::Go(Target::Audio(id, _)) = action {
        if look.tracks.has_audio(id) { c.push(Command::new(MOVE_RI_INSN, R_AUDIO, id)); }
        if let Some(track) = look.tracks.audio_ids(v).iter().position(|x| *x == id) { c.push(crate::mobj::set_audio_stream(track)); }
    }
    match step {
        Step::Page(q) => c.push(crate::mobj::set_button_page(q as u8, None)),
        // autre video : la fin de celle-ci revient la ou revenait la video en cours (R_RETURN inchange)
        Step::Play { video, .. } => c.push(jump_title(t.video(video))),
        Step::PlayAll { .. } => c.push(jump_title(t.play_all.unwrap_or(0))),
        Step::Seek(r) => {
            let mark = r.and_then(|r| chapter_of_rank(look, v, r)).map_or(0, |ch| t.mark_rank(v, ch.mark45));
            c.extend([popup_off, Command::new(LINK_MK_INSN, mark, 0)]);
        }
        Step::ClosePopup => c.push(popup_off),
        Step::MainMenu => c.push(match pp.menu_return {
            PopupReturn::Home => jump_title(t.page(t.home)),
            PopupReturn::Origin => Command::new(JUMP_TITLE_REG_INSN, R_RETURN, 0),
        }),
        Step::Stay | Step::Missing => if c.is_empty() { c.push(nop()); },
    }
    c
}

/// Pas de fond sous le menu : le decor place sous un bouton est pose dans ses images, le reste devient des boutons inertes (jamais
/// selectionnes).
fn popup_decor(look: &Look, d: &PageDesign, decor: &[(usize, Decor)], buttons: &mut Vec<MenuButton>, pix: &mut Vec<u64>, ids: &[u32], env: &BuildEnv) -> Result<()> {
    for (b, id) in buttons.iter_mut().zip(ids) {
        let Some(idx) = d.item_by_id(*id) else { continue };
        let rect = (b.x, b.y, b.width(), b.height());
        let below: Vec<Decor> = decor.iter().filter(|(r, dd)| *r < idx && dd.intersects(rect)).map(|(_, dd)| dd.shifted(-b.x, -b.y)).collect();
        if below.is_empty() { continue; }
        let layer = env.renderer.compose_layer((rect.2 as u32, rect.3 as u32), &below).map_err(Error::Format)?;
        underlay(b, &layer);
    }
    if decor.is_empty() { return Ok(()); }
    let all: Vec<Decor> = decor.iter().map(|(_, dd)| dd.clone()).collect();
    let layer = env.renderer.compose_layer(look.menu_size, &all).map_err(Error::Format)?;
    let rects: Vec<(i32, i32, i32, i32)> = buttons.iter().map(|b| (b.x, b.y, b.width(), b.height())).collect();
    for (x, y, im) in decor_pieces(&layer, &rects) {
        pix.push(im.width as u64 * im.height as u64);
        let mut b = MenuButton::new("", 0, x, y, vec![Arc::new(im)]);
        b.inert = true;
        b.commands = vec![nop()];
        buttons.push(b);
    }
    Ok(())
}
