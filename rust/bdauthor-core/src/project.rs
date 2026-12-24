//! Disque multi-titres a partir d'un fichier de projet JSON (equivalent de `project.py`).
//!
//! Format du projet : voir `examples/projet_exemple.json` et le README. Structure produite : videos = clips/playlists 0..N-1
//! (titres 1..N), fond de menu = clip N (image fixe, sans audio), playlist de menu N (fond + menu IG), clip IG 80002 ;
//! pagination au-dela de 12 elements (voir `paginate`), menus de chapitres, cache d'encodage.
//! Le dessin (vignettes, libelles, fond) est delegue a un `Renderer` : le crate `bdauthor-render` en fournit un complet.
use crate::i18n::tr;
use crate::trf;
use crate::check::{check_bdmv, Report};
use crate::style::ButtonStyle;
use crate::design::{nav_applicable, Align, Designs, Item, Kind, NavAction, PageDesign, PageMusic, PageVisual, SlotReturn, Target};
use crate::disc::DiscWriter;
use crate::ffmpeg::{self, EncodeOpts, Error, Tools};
use crate::film::make_still_file;
use crate::m2ts::Source;
use crate::ig::py_round;
use crate::json::{self, Value};
use crate::menu::{build_menu_clip, required_ics_pts, MenuButton, MenuOptions};
use crate::mobj::{ADD_RI_INSN, CMP_LT_RI_INSN, Command, MovieObject, MovieObjectBdmv, GOTO_INSN, JUMP_TITLE_INSN, JUMP_TITLE_REG_INSN, MOVE_RI_INSN, MOVE_RR_INSN, NOP_INSN, PLAY_PL_INSN, PLAY_PL_PM_INSN};
use crate::convert::{generate_pages, GenVideo};
use crate::nav::{make_index, make_playlist, make_playlist_multi, AudioStn, PlaylistParams, VideoStn};
use crate::palette::RgbaImage;
use crate::tsclip::{clip_clpi, py_floordiv, scan_source, ClipScan, FRAME_RATES};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

pub const MAX_PER_PAGE: usize = 12; // elements par page de menu (au-dela : pagination)
pub const MAX_VIDEOS: usize = 99;
pub const MAX_CHAPTERS: usize = 99;

type Result<T> = std::result::Result<T, Error>;
fn bad<T>(m: impl Into<String>) -> Result<T> { Err(Error::Format(m.into())) }

/// Dessin des elements de menu. Les images sont en RGBA 8 bits.
///
/// Les boutons sont rendus en trois etats (normal, selectionne, active) selon un `ButtonStyle` deja a l'echelle du menu. Chaque image
/// d'etat mesure (w + 2·mx) x (h + 2·my), ou (mx, my) = `style.margins(w, h)` (place du halo et de l'agrandissement), l'element
/// occupant le centre. Un etat identique a un autre peut etre le meme `Arc` (l'image n'est alors stockee qu'une fois).
/// Une image d'une autre taille est recentree par le constructeur.
pub trait Renderer {
    /// Bouton « vignette + libelle » (`h_thumb` = hauteur de la vignette, le reste porte le libelle).
    fn thumb_button(&self, thumb: &RgbaImage, label: &str, w: u32, h_total: u32, h_thumb: u32, style: &ButtonStyle) -> [Arc<RgbaImage>; 3];
    /// Bouton uniquement textuel (« Tout lire », « Retour »...).
    fn text_button(&self, label: &str, w: u32, h: u32, style: &ButtonStyle) -> [Arc<RgbaImage>; 3];
    /// Fond de menu par defaut avec le titre.
    fn background(&self, title: &str, size: (u32, u32)) -> RgbaImage;
    /// Fond d'une page personnalisee : image `base` (ou degrade par defaut, sans titre) + textes et images, en pixels du fond.
    fn compose_background(&self, base: Option<&Path>, size: (u32, u32), decor: &[Decor]) -> std::result::Result<RgbaImage, String>;
    /// Calque transparent de `size` portant les textes et images `decor` (pose sur un fond video). Par defaut : calque vide.
    fn compose_layer(&self, size: (u32, u32), decor: &[Decor]) -> std::result::Result<RgbaImage, String> {
        let _ = decor;
        Ok(RgbaImage::new(size.0, size.1))
    }
    /// Pose `decor` (coordonnees relatives a l'image du bouton) par-dessus les etats d'un bouton : textes et images
    /// places au-dessus de ce bouton dans l'ordre de superposition. Par defaut, les etats sont rendus tels quels.
    fn overlay(&self, states: [Arc<RgbaImage>; 3], decor: &[Decor]) -> [Arc<RgbaImage>; 3] {
        let _ = decor;
        states
    }
    /// Texte ou image cliquable : `decor` est deja place dans un cadre de `w` x `h` (coordonnees relatives). Par defaut : un bouton sans libelle.
    fn decor_button(&self, decor: &Decor, w: u32, h: u32, style: &ButtonStyle) -> [Arc<RgbaImage>; 3] {
        let _ = decor;
        self.text_button("", w, h, style)
    }
    /// Bouton dessine par l'utilisateur : images (chemins complets) des etats normal, selectionne, active ; un etat sans image est
    /// derive de l'image normale avec les effets du style. Erreur si ce moteur ne sait pas charger d'images.
    fn skin_button(&self, skin: &[Option<PathBuf>; 3], w: u32, h: u32, style: &ButtonStyle) -> std::result::Result<[Arc<RgbaImage>; 3], String> {
        let _ = (skin, w, h, style);
        Err(tr("button state images not supported by this drawing engine").into())
    }
    /// Image (fond transparent) d'une replique de sous-titre : texte centre, contour compris, aux tailles du style (deja a l'echelle de
    /// la video). `max_w` : largeur disponible (le texte est reduit s'il deborde). `None` si ce moteur ne sait pas dessiner de sous-titres.
    fn subtitle(&self, text: &str, style: &crate::subtitle::SubStyle, max_w: u32) -> Option<RgbaImage> {
        let _ = (text, style, max_w);
        None
    }
}

/// Texte ou image posee sur le fond d'une page (coordonnees et tailles en pixels du fond).
#[derive(Debug, Clone, PartialEq)]
pub enum Decor {
    /// `font` : voir `design::Kind::Text` (un chemin relatif au projet est deja converti en chemin complet).
    /// `deco` : fond et contour, deja a l'echelle du fond.
    Text { text: String, x: i32, y: i32, w: i32, h: i32, size: i32, color: [u8; 3], align: Align, font: String, deco: crate::design::TextDeco },
    Image { path: PathBuf, x: i32, y: i32, w: i32, h: i32 },
    /// Rectangle, ellipse ou ligne (`paint` deja a l'echelle du fond).
    Shape { shape: crate::cover::ShapeKind, x: i32, y: i32, w: i32, h: i32, paint: crate::design::Paint },
    /// Dessin `inner` tourne de `deg` degres (sens horaire) autour du centre de son cadre.
    Rotated { deg: f64, inner: Box<Decor> },
}

impl Decor {
    /// Rectangle (x, y, largeur, hauteur) du cadre ; pour un dessin tourne, le rectangle qui l'englobe.
    pub fn rect(&self) -> (i32, i32, i32, i32) {
        match self {
            Decor::Text { x, y, w, h, .. } | Decor::Image { x, y, w, h, .. } | Decor::Shape { x, y, w, h, .. } => (*x, *y, *w, *h),
            Decor::Rotated { deg, inner } => crate::rotate::bbox_i(inner.rect(), *deg),
        }
    }
    pub fn shifted(&self, dx: i32, dy: i32) -> Decor {
        let mut d = self.clone();
        match &mut d {
            Decor::Text { x, y, .. } | Decor::Image { x, y, .. } | Decor::Shape { x, y, .. } => { *x += dx; *y += dy; }
            Decor::Rotated { inner, .. } => **inner = inner.shifted(dx, dy),
        }
        d
    }
    /// Le dessin, tourne de `deg` degres s'il le faut.
    pub fn rotated(self, deg: f64) -> Decor {
        if crate::rotate::is_rotated(deg) { Decor::Rotated { deg: crate::rotate::norm(deg), inner: Box::new(self) } } else { self }
    }
    pub fn intersects(&self, r: (i32, i32, i32, i32)) -> bool {
        let (x, y, w, h) = self.rect();
        x < r.0 + r.2 && r.0 < x + w && y < r.1 + r.3 && r.1 < y + h
    }
}

/// Registre ou une vignette (ou un lien vers une video) range le titre auquel revenir a la fin de la video.
const R_RETURN: u32 = 1;
/// Registre ou un bouton « langue audio » range la langue choisie (`Language::id` ; 0 = aucun choix) : chaque video choisit sa
/// piste de cette langue a son demarrage.
const R_AUDIO: u32 = 2;
/// Registre ou une page a lancement automatique compte les passages du fond de menu depuis son affichage.
const R_IDLE: u32 = 3;
/// Numero du clip IG du menu pop-up de la video 0 (video v : `POPUP_CLIP_BASE + v`).
const POPUP_CLIP_BASE: u32 = 81000;

/// « m:ss »
fn mmss(t: f64) -> String {
    let s = t.round().max(0.0) as i64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Marge (90 kHz) du calage d'un repere : une image d'acces placee a l'instant du chapitre compte meme si son horodatage
/// arrondi depasse d'un tic (cadences comme 24000/1001 : instants non entiers en 90 kHz).
const SNAP_TOL: i64 = 45;

/// Instants des chapitres manuels d'une video du projet (hors 0), pour les images cles forcees.
fn chapter_times(v: &Value, duration: f64) -> Vec<f64> {
    let mut t: Vec<f64> = v.get("chapters").and_then(Value::as_array).unwrap_or(&[]).iter()
        .filter_map(|c| match c { Value::Obj(_) => c.get("t").and_then(Value::as_f64), _ => c.as_f64() })
        .filter(|t| *t > 0.0 && *t < duration).collect();
    t.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    t.dedup();
    t
}

/// Repere (45 kHz) d'un instant `t` (secondes depuis le debut) d'une video : debut exact pour 0, sinon image d'acces qui precede.
fn snap_mark(sc: &ClipScan, t: f64) -> u32 {
    if t <= 0.0 {
        return (sc.start90 / 2) as u32;
    }
    let target = sc.start90 as i64 + py_round(t * 90000.0) as i64;
    let best = sc.eps.iter().map(|e| e.0).filter(|&p| p as i64 <= target + SNAP_TOL).max().or_else(|| sc.eps.iter().map(|e| e.0).min()).unwrap_or(sc.start90);
    (best / 2) as u32
}

struct SlotSpec { label: String, source: PathBuf, at: Option<f64>, duration: f64, commands: Vec<Command>, go: u32 }

/// Message `m` sur la page `k` du pop-up commun (`video` absent) ou de celui d'une video.
pub(crate) fn popup_message(video: Option<usize>, k: usize, m: &str) -> String {
    match video {
        None => trf!("pop-up page {}: {}", k + 1, m),
        Some(v) => trf!("pop-up of video {}, page {}: {}", v + 1, k + 1, m),
    }
}

/// Erreurs des menus pop-up utilises : nombre de pages et destinations (une page visee est une page du meme pop-up).
pub(crate) fn popup_errors(ds: &Designs, n: usize) -> Vec<String> {
    let mut errs = Vec::new();
    for (video, p) in ds.popups_in_use(n) {
        let npp = p.pages.len();
        if npp > 255 { errs.push(tr("pop-up menu: 255 pages at most").to_string()); }
        for (k, d) in p.pages.iter().enumerate() {
            let mut msgs: Vec<String> = d.check_targets(&|t| match t {
                Target::Main(q) => q < npp,
                Target::Video(v) => v < n,
                Target::Stay(e) | Target::Audio(_, e) => e.map_or(true, |q| q < npp),
            }).into_iter().map(|pr| pr.msg.to_string()).collect();
            if d.items.iter().any(|it| matches!(it.kind, Kind::Nav { action: NavAction::Goto, target: None, .. })) {
                msgs.push(tr("a “Go to…” button has no destination").to_string());
            }
            errs.extend(msgs.iter().map(|m| popup_message(video, k, m)));
        }
    }
    errs
}

/// Arrete la construction sur des erreurs de mise en page : chaque erreur est ecrite dans le journal, puis l'ensemble est renvoye.
fn layout_failure<T>(errs: &[String], log: &mut dyn FnMut(&str)) -> Result<T> {
    for e in errs { log(&trf!("LAYOUT ERROR: {}", e)); }
    bad(trf!("{} layout error(s), to fix in the editor: {}", errs.len(), errs.join(" | ")))
}

/// Image `img` centree dans un cadre transparent de `w` x `h` (rognee si plus grande).
fn recenter(img: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    if img.width == w && img.height == h {
        return img.clone();
    }
    let mut out = RgbaImage::new(w, h);
    let (dx, dy) = ((w as i64 - img.width as i64) / 2, (h as i64 - img.height as i64) / 2);
    for y in 0..img.height as i64 {
        for x in 0..img.width as i64 {
            let (tx, ty) = (x + dx, y + dy);
            if tx >= 0 && ty >= 0 && tx < w as i64 && ty < h as i64 {
                out.set(tx as u32, ty as u32, img.pixel(x as u32, y as u32));
            }
        }
    }
    out
}

/// Morceau (x0, y0, w, h) d'une image.
fn sub_image(img: &RgbaImage, x0: u32, y0: u32, w: u32, h: u32) -> RgbaImage {
    let mut out = RgbaImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            out.set(x, y, img.pixel(x0 + x, y0 + y));
        }
    }
    out
}

/// Applique `f` a chaque etat en conservant le partage des etats identiques ; retourne aussi le nombre d'images distinctes.
fn map_states(st: [Arc<RgbaImage>; 3], f: &dyn Fn(&RgbaImage) -> RgbaImage) -> ([Arc<RgbaImage>; 3], u64) {
    let n = Arc::new(f(&st[0]));
    let s = if Arc::ptr_eq(&st[1], &st[0]) { n.clone() } else { Arc::new(f(&st[1])) };
    let a = if Arc::ptr_eq(&st[2], &st[1]) { s.clone() } else if Arc::ptr_eq(&st[2], &st[0]) { n.clone() } else { Arc::new(f(&st[2])) };
    let distinct = 1 + (!Arc::ptr_eq(&s, &n)) as u64 + (!Arc::ptr_eq(&a, &s) && !Arc::ptr_eq(&a, &n)) as u64;
    ([n, s, a], distinct)
}

/// Ce dont `page_buttons` a besoin en plus de la page elle-meme.
struct ButtonEnv<'a> {
    tools: &'a Tools,
    renderer: &'a dyn Renderer,
    /// style des boutons du projet
    style: &'a ButtonStyle,
    /// chemin complet d'un fichier du projet
    abs: &'a dyn Fn(&str) -> PathBuf,
    /// dessin d'un texte ou d'une image a une echelle donnee (textes et images cliquables)
    /// dessin a plat d'un texte ou d'une image (sans sa rotation, appliquee au bouton entier)
    to_decor: &'a dyn Fn(&Item, f64) -> Option<Decor>,
    /// contenu et commandes d'une vignette montrant une video choisie (video ou chapitre)
    slot_spec: &'a dyn Fn(&Item) -> Option<SlotSpec>,
    /// echelle du plan 1920 vers le menu, taille du menu
    s: f64,
    plane: (u32, u32),
    /// identifiants des langues de sous-titres du projet, dans l'ordre : le rang est le numero de piste
    langs: &'a [u32],
    /// sons des menus : fichier (tel qu'ecrit dans le style) -> identifiant dans sound.bdmv
    sounds: &'a BTreeMap<String, u8>,
}

/// Boutons (et surface d'objets graphiques de chacun) de la page `page` sur `pages` d'apres sa mise en page.
/// `decor` : textes et images non cliquables a l'echelle du menu.
fn page_buttons(e: &ButtonEnv, design: &PageDesign, decor: &[(usize, Decor)], page: usize, pages: usize, target: &dyn Fn(NavAction, Option<Target>) -> (u32, Vec<Command>)) -> Result<(Vec<MenuButton>, Vec<u64>, Vec<u32>)> {
    let (renderer, s) = (e.renderer, e.s);
    let (mut buttons, mut pix) = (Vec::new(), Vec::new());
    let mut item_nav: Vec<(u32, crate::design::NavLinks)> = Vec::new();
    for (idx, it) in design.items.iter().enumerate() {
        let (x, y, w, h) = it.scaled(s);
        let st = it.look.style.as_ref().unwrap_or(e.style).scaled(s);
        let (mx, my) = st.margins(w, h);
        let (bx, by, bw, bh) = (x - mx, y - my, w + 2 * mx, h + 2 * my);
        let skin = &it.look.skin;
        let skinned = skin.has_normal() && !matches!(it.kind, Kind::Slot { .. });
        // dessin des etats pour un style donne (appele une fois par image du halo anime)
        type Draw<'d> = Box<dyn Fn(&ButtonStyle) -> Result<[Arc<RgbaImage>; 3]> + 'd>;
        let skin_draw = || -> Draw<'_> {
            let one = |p: &str| if p.is_empty() { None } else { Some((e.abs)(p)) };
            let paths = [one(skin.normal_file()), one(&skin.selected), one(&skin.activated)];
            Box::new(move |st: &ButtonStyle| renderer.skin_button(&paths, w as u32, h as u32, st).map_err(Error::Format))
        };
        let (draw, go, commands): (Draw<'_>, u32, Vec<Command>) = match &it.kind {
            Kind::Slot { thumb_h, video, .. } => {
                // vignette sans video : absente du disque
                let Some(v) = video else { continue };
                let sp = (e.slot_spec)(it).ok_or_else(|| Error::Format(trf!("thumbnail: video {} does not exist", v + 1)))?;
                let th = py_round(*thumb_h as f64 * s) as i32;
                let thumb = ffmpeg::extract_thumbnail_rgba(e.tools, &sp.source, (w as u32, th as u32), sp.at, sp.duration)?;
                let label = sp.label.clone();
                let draw: Draw<'_> = Box::new(move |st: &ButtonStyle| Ok(renderer.thumb_button(&thumb, &label, w as u32, h as u32, th as u32, st)));
                // destination choisie ou lecture : deja dans `slot_spec`
                (draw, sp.go, sp.commands.clone())
            }
            Kind::Nav { action, text, target: tg } if nav_applicable(*action, page, pages) => {
                let draw: Draw<'_> = if skinned { skin_draw() } else {
                    let text = text.clone();
                    Box::new(move |st: &ButtonStyle| Ok(renderer.text_button(&text, w as u32, h as u32, st)))
                };
                let (g, c) = target(*action, *tg);
                (draw, g, c)
            }
            Kind::Text { .. } | Kind::Image { .. } if it.link().is_some() => {
                let draw: Draw<'_> = if skinned {
                    skin_draw()
                } else {
                    let Some(d) = (e.to_decor)(it, s) else { continue };
                    let d = d.shifted(-x, -y);
                    Box::new(move |st: &ButtonStyle| Ok(renderer.decor_button(&d, w as u32, h as u32, st)))
                };
                let (g, c) = target(NavAction::Goto, it.link());
                (draw, g, c)
            }
            _ => continue,
        };
        let mut states = draw(&st)?;
        let mut frames: Vec<Arc<RgbaImage>> = Vec::new();
        if skinned && skin.anim_frames() > 0 {
            // animation fournie par l'auteur : chaque image remplace l'image « selectionne » (effets du style appliques)
            let one = |p: &str| if p.is_empty() { None } else { Some((e.abs)(p)) };
            let mut all = Vec::new();
            for f in &skin.sel_frames {
                let paths = [one(skin.normal_file()), one(f), one(&skin.activated)];
                all.push(renderer.skin_button(&paths, w as u32, h as u32, &st).map_err(|m| Error::Format(trf!("animation ({}): {}", f, m)))?[1].clone());
            }
            states[1] = all.remove(0);
            frames = all;
        } else {
            // halo anime : images suivantes de l'etat selectionne, halo de plus en plus petit puis de nouveau grand
            for i in 1..st.pulse_frames() {
                frames.push(draw(&st.pulse_style(i))?[1].clone());
            }
        }
        // etat normal anime (images de l'auteur) : chaque image passe par les effets de l'etat normal (assombrissement)
        let mut nframes: Vec<Arc<RgbaImage>> = Vec::new();
        if skinned && skin.normal_anim_frames() >= 2 {
            let one = |p: &str| if p.is_empty() { None } else { Some((e.abs)(p)) };
            let mut all = Vec::new();
            for f in &skin.normal_frames {
                let paths = [one(f), one(&skin.selected), one(&skin.activated)];
                all.push(renderer.skin_button(&paths, w as u32, h as u32, &st).map_err(|m| Error::Format(trf!("animation ({}): {}", f, m)))?[0].clone());
            }
            // la premiere image est deja l'etat normal ; les suivantes forment l'animation
            nframes = all.into_iter().skip(1).collect();
        }
        // element tourne : chaque image (bouton centre, halo compris) tourne autour de son centre ; le bouton du disque est le
        // rectangle qui l'englobe
        let angle = it.angle();
        let (bx, by, bw, bh, states, frames, nframes) = if crate::rotate::is_rotated(angle) {
            let (cw0, ch0) = (bw.max(1) as u32, bh.max(1) as u32);
            let pivot = (bw.max(1) as f64 / 2.0, bh.max(1) as f64 / 2.0);
            let spin = |im: &RgbaImage| crate::rotate::rotate_image(&recenter(im, cw0, ch0), angle, pivot);
            let (n0, off) = spin(&states[0]);
            let (rw, rh) = (n0.width as i32, n0.height as i32);
            let same = |im: &RgbaImage| { let (r, _) = spin(im); Arc::new(recenter(&r, rw as u32, rh as u32)) };
            let n = Arc::new(n0);
            let sl = if Arc::ptr_eq(&states[1], &states[0]) { n.clone() } else { same(&states[1]) };
            let ac = if Arc::ptr_eq(&states[2], &states[1]) { sl.clone() } else if Arc::ptr_eq(&states[2], &states[0]) { n.clone() } else { same(&states[2]) };
            let frames: Vec<Arc<RgbaImage>> = frames.iter().map(|f| same(f)).collect();
            let nframes: Vec<Arc<RgbaImage>> = nframes.iter().map(|f| same(f)).collect();
            (bx + off.0, by + off.1, rw, rh, [n, sl, ac], frames, nframes)
        } else { (bx, by, bw, bh, states, frames, nframes) };
        // textes et images places au-dessus de ce bouton dans l'ordre de superposition : poses sur ses images
        let above: Vec<Decor> = decor.iter().filter(|(i, d)| *i > idx && d.intersects((bx, by, bw, bh))).map(|(_, d)| d.shifted(-bx, -by)).collect();
        let cover = |im: Arc<RgbaImage>| if above.is_empty() { im } else { renderer.overlay([im.clone(), im.clone(), im], &above)[0].clone() };
        let states = if above.is_empty() { states } else { renderer.overlay(states, &above) };
        let frames: Vec<Arc<RgbaImage>> = frames.into_iter().map(cover).collect();
        let nframes: Vec<Arc<RgbaImage>> = nframes.into_iter().map(cover).collect();
        // taille attendue, puis rognage aux bords du menu (le halo ne doit pas deborder du plan graphique)
        let (l, t) = ((-bx).max(0), (-by).max(0));
        let (r, b) = ((bx + bw - e.plane.0 as i32).max(0), (by + bh - e.plane.1 as i32).max(0));
        let (cw, ch) = ((bw - l - r).max(1) as u32, (bh - t - b).max(1) as u32);
        let fit = |im: &RgbaImage| {
            let full = recenter(im, bw.max(1) as u32, bh.max(1) as u32);
            if (l, t, r, b) == (0, 0, 0, 0) { full } else { sub_image(&full, l as u32, t as u32, cw, ch) }
        };
        let (states, distinct) = map_states(states, &fit);
        let frames: Vec<Arc<RgbaImage>> = frames.iter().map(|im| Arc::new(fit(im))).collect();
        let nframes: Vec<Arc<RgbaImage>> = nframes.iter().map(|im| Arc::new(fit(im))).collect();
        // une animation a son propre exemplaire de l'image de depart (objets consecutifs)
        let distinct = if frames.is_empty() { distinct } else { distinct + frames.len() as u64 + 1 };
        let distinct = if nframes.is_empty() { distinct } else { distinct + nframes.len() as u64 + 1 };
        let [nrm, sel, act] = states;
        let mut btn = MenuButton::new("", go, bx + l, by + t, vec![nrm, sel, act]);
        // sons du bouton (les siens, sinon ceux du style du projet ; independants de l'apparence)
        let snd = |f: &str| if f.is_empty() { 0xFF } else { e.sounds.get(f).copied().unwrap_or(0xFF) };
        let (s_sel, s_act) = it.look.sounds(e.style);
        btn.sound_select = snd(s_sel);
        btn.sound_activate = snd(s_act);
        btn.sel_frames = frames;
        btn.normal_once = !nframes.is_empty() && skin.normal_once;
        btn.normal_frames = nframes;
        btn.sel_once = skinned && skin.anim_frames() > 1 && skin.sel_once;
        // sous-titres choisis par le bouton : regles avant ses autres commandes
        let mut commands = commands;
        if it.sub != crate::design::SubChoice::Keep && commands.is_empty() { commands.push(Command::new(JUMP_TITLE_INSN, go, 0)); }
        match it.sub {
            crate::design::SubChoice::Keep => {}
            crate::design::SubChoice::Off => commands.insert(0, crate::mobj::set_pg_stream(None)),
            crate::design::SubChoice::Lang(id) => {
                let rank = e.langs.iter().position(|l| *l == id).ok_or_else(|| Error::Format(tr("subtitles of a button: the chosen language no longer exists in the language list").into()))?;
                commands.insert(0, crate::mobj::set_pg_stream(Some(rank)));
            }
        }
        btn.commands = commands;
        buttons.push(btn);
        item_nav.push((it.id, it.nav));
        pix.push(distinct * cw as u64 * ch as u64);
    }
    // voisins choisis a la main (les liens vers un element qui n'est pas un bouton du disque restent automatiques)
    let pos: std::collections::HashMap<u32, usize> = item_nav.iter().enumerate().filter(|(_, (id, _))| *id != 0).map(|(k, (id, _))| (*id, k)).collect();
    for (k, (_, nav)) in item_nav.iter().enumerate() {
        for d in 0..4 {
            buttons[k].nav_set[d] = match nav.get(d) {
                crate::design::NavLink::Auto => None,
                crate::design::NavLink::Stay => Some(k as u16),
                crate::design::NavLink::Item(id) => pos.get(&id).map(|p| *p as u16),
            };
        }
    }
    let ids = item_nav.iter().map(|(id, _)| *id).collect();
    Ok((buttons, pix, ids))
}

/// `top` pose sur `under` (meme taille ; alpha non premultiplie, operateur « par-dessus »).
fn over(under: &RgbaImage, top: &RgbaImage) -> RgbaImage {
    let mut out = under.clone();
    for (o, t) in out.data.chunks_exact_mut(4).zip(top.data.chunks_exact(4)) {
        let (ta, ua) = (t[3] as u32, o[3] as u32);
        if ta == 255 || ua == 0 { o.copy_from_slice(t); continue; }
        if ta == 0 { continue; }
        // alpha resultat et couleurs ponderees, en 1/255
        let a = ta * 255 + ua * (255 - ta);
        for c in 0..3 {
            o[c] = ((t[c] as u32 * ta * 255 + o[c] as u32 * ua * (255 - ta) + a / 2) / a) as u8;
        }
        o[3] = ((a + 127) / 255) as u8;
    }
    out
}

/// Menu pop-up (pas de fond sous le menu) : pose les images du bouton sur `layer` (decor place sous lui, meme taille que le
/// bouton). Les images partagees entre etats le restent.
fn underlay(b: &mut MenuButton, layer: &RgbaImage) {
    let mut done: Vec<(*const RgbaImage, Arc<RgbaImage>)> = Vec::new();
    let mut put = |im: &Arc<RgbaImage>| -> Arc<RgbaImage> {
        if let Some((_, r)) = done.iter().find(|(p, _)| *p == Arc::as_ptr(im)) { return r.clone(); }
        let r = if (im.width, im.height) == (layer.width, layer.height) { Arc::new(over(layer, im)) } else { im.clone() };
        done.push((Arc::as_ptr(im), r.clone()));
        r
    };
    b.images = b.images.iter().map(&mut put).collect();
    b.sel_frames = b.sel_frames.iter().map(&mut put).collect();
    b.normal_frames = b.normal_frames.iter().map(&mut put).collect();
}

/// Morceaux visibles de `layer` (decor d'une page de menu pop-up) hors des rectangles des boutons : (x, y, image). Le plan est
/// decoupe en bandes horizontales aux bords des boutons ; dans chaque bande, chaque suite de cases libres donne au plus un
/// morceau, rogne a son contenu (8 x 8 pixels au moins quand la place le permet). Les morceaux ne recouvrent aucun bouton.
fn decor_pieces(layer: &RgbaImage, rects: &[(i32, i32, i32, i32)]) -> Vec<(i32, i32, RgbaImage)> {
    let (w, h) = (layer.width as i32, layer.height as i32);
    let mut xs: Vec<i32> = vec![0, w];
    let mut ys: Vec<i32> = vec![0, h];
    for r in rects {
        xs.extend([r.0.clamp(0, w), (r.0 + r.2).clamp(0, w)]);
        ys.extend([r.1.clamp(0, h), (r.1 + r.3).clamp(0, h)]);
    }
    xs.sort_unstable();
    xs.dedup();
    ys.sort_unstable();
    ys.dedup();
    let covered = |x0: i32, x1: i32, y0: i32, y1: i32| {
        let (cx, cy) = ((x0 + x1) as f64 / 2.0, (y0 + y1) as f64 / 2.0);
        rects.iter().any(|r| cx > r.0 as f64 && cx < (r.0 + r.2) as f64 && cy > r.1 as f64 && cy < (r.1 + r.3) as f64)
    };
    let alpha = |x: i32, y: i32| layer.data[((y * w + x) * 4 + 3) as usize];
    let mut out = Vec::new();
    for yb in ys.windows(2) {
        let (y0, y1) = (yb[0], yb[1]);
        let mut i = 0;
        while i + 1 < xs.len() {
            if covered(xs[i], xs[i + 1], y0, y1) { i += 1; continue; }
            let x0 = xs[i];
            while i + 1 < xs.len() && !covered(xs[i], xs[i + 1], y0, y1) { i += 1; }
            let x1 = xs[i];
            // contenu de la zone [x0, x1) x [y0, y1)
            let (mut l, mut t, mut r, mut b) = (i32::MAX, i32::MAX, -1, -1);
            for y in y0..y1 {
                for x in x0..x1 {
                    if alpha(x, y) != 0 { l = l.min(x); r = r.max(x); t = t.min(y); b = b.max(y); }
                }
            }
            if r < 0 { continue; }
            // 8 x 8 au moins, sans sortir de la zone
            let grow = |lo: i32, hi: i32, min: i32, max: i32| -> (i32, i32) {
                let need = (8 - (hi - lo + 1)).max(0);
                let lo2 = (lo - need / 2).max(min);
                let hi2 = (lo2 + (hi - lo + 1 + need) - 1).min(max - 1);
                (lo2.min(lo), hi2.max(hi))
            };
            let (l, r) = grow(l, r, x0, x1);
            let (t, b) = grow(t, b, y0, y1);
            out.push((l, t, sub_image(layer, l as u32, t as u32, (r - l + 1) as u32, (b - t + 1) as u32)));
        }
    }
    out
}

/// Le fichier est un clip complet utilisable (cache).
fn is_clip(f: &Path) -> bool { std::fs::metadata(f).is_ok_and(|m| m.is_file() && m.len() > 0 && m.len() % 192 == 0) }

/// Clip pris dans le cache (`cache_file`) s'il y est ; sinon produit par `make`, dans le cache s'il y en a un.
fn cached_clip(files: &DiscWriter, cache_file: Option<PathBuf>, make: impl FnOnce(&Path) -> Result<()>) -> Result<PathBuf> {
    let Some(c) = cache_file else {
        let f = files.work_path("clip.m2ts");
        make(&f)?;
        return Ok(f);
    };
    if !is_clip(&c) {
        std::fs::create_dir_all(c.parent().unwrap_or(Path::new(".")))?;
        let t = c.with_extension("m2ts.tmp");
        make(&t)?;
        std::fs::rename(&t, &c)?;
    }
    Ok(c)
}

/// Ajoute au disque le clip numero `num`, lu dans `file`, et son .clpi.
fn add_clip(files: &mut DiscWriter, num: u32, file: &Path, audio_langs: &[[u8; 3]], pg_langs: &[[u8; 3]]) -> Result<ClipScan> {
    let sc = scan_source(Source::M2tsFile(file))?;
    files.insert(format!("CLIPINF/{num:05}.clpi"), clip_clpi(&sc, audio_langs, 0, None, "0100", pg_langs))?;
    files.insert_clip(format!("STREAM/{num:05}.m2ts"), file)?;
    Ok(sc)
}

/// Image fixe -> clip de fond numero `num` (m2ts + clpi dans `files`).
#[allow(clippy::too_many_arguments)]
fn still_clip(tools: &Tools, cancel: &AtomicBool, png: &Path, seconds: f64, size: (u32, u32), fps: &str, opts: &EncodeOpts, files: &mut DiscWriter, num: u32) -> Result<ClipScan> {
    let f = files.work_path("clip.m2ts");
    make_still_file(tools, png, seconds, size, fps, opts, None, cancel, &f)?;
    add_clip(files, num, &f, &[*b"und"], &[])
}

/// Fond anime (video) et/ou sonore (musique) des menus du projet.
struct MenuBg {
    video: Option<PathBuf>,
    /// garder le son de la video de fond (a defaut de musique)
    video_audio: bool,
    music: Option<PathBuf>,
    /// duree des fonds animes ou sonores (s)
    seconds: f64,
    lang: [u8; 3],
    cache: Option<PathBuf>,
}

impl MenuBg {
    fn animated(&self) -> bool { self.video.is_some() || self.music.is_some() }
}

/// Identite d'un fichier pour les cles de cache : chemin, taille, date de modification.
fn file_id(p: &Path) -> String {
    let md = std::fs::metadata(p).ok();
    let mtime = md.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    format!("{}|{}|{mtime}", p.display(), md.map_or(0, |m| m.len()))
}

/// Clip de fond numero `num` : image fixe `image` (fond fixe sans son : comme avant), ou fond anime/sonore (video du projet, ou
/// `image` accompagnee de la musique), avec le calque `layer` (textes et images de la page) pose sur la video.
#[allow(clippy::too_many_arguments)]
fn menu_bg_clip(env: &BuildEnv, mb: &MenuBg, image: Option<&Path>, layer: Option<&RgbaImage>, tmp: &Path, name: &str, fond_s: f64, size: (u32, u32), fps: &str, opts: &EncodeOpts, files: &mut DiscWriter, num: u32) -> Result<ClipScan> {
    if !mb.animated() {
        let img = image.ok_or_else(|| Error::Format(tr("menu background: missing image").into()))?;
        return still_clip(env.tools, env.cancel, img, fond_s, size, fps, opts, files, num);
    }
    let layer_png = match layer {
        Some(l) if l.data.chunks_exact(4).any(|p| p[3] > 0) => {
            let f = tmp.join(format!("{name}_calque.png"));
            let bytes = crate::png::write_png(l);
            std::fs::write(&f, &bytes)?;
            Some((f, fnv1a(&bytes)))
        }
        _ => None,
    };
    let visual = match &mb.video {
        Some(v) => ffmpeg::BgVisual::Video(v, mb.video_audio),
        None => ffmpeg::BgVisual::Image(image.ok_or_else(|| Error::Format(tr("menu background: missing image").into()))?),
    };
    let vis_id = match visual { ffmpeg::BgVisual::Video(v, a) => format!("{}|{a}", file_id(v)), ffmpeg::BgVisual::Image(i) => format!("{:x}", fnv1a(&std::fs::read(i)?)) };
    let key = format!(
        "{:016x}",
        fnv1a(format!("fond|{vis_id}|{:?}|{}|{size:?}|{fps}|{:.3}|{}|{}|{}|{}", layer_png.as_ref().map(|l| l.1), mb.music.as_deref().map(file_id).unwrap_or_default(),
                      mb.seconds, opts.crf, opts.preset, opts.audio_bitrate, String::from_utf8_lossy(&mb.lang)).as_bytes())
    );
    let cache_file = mb.cache.as_ref().map(|d| d.join(format!("fond_{key}.m2ts")));
    let clip = cached_clip(files, cache_file, |f| {
        crate::film::make_menu_bg_file(env.tools, visual, layer_png.as_ref().map(|l| l.0.as_path()), mb.music.as_deref(), mb.seconds, size, fps, mb.lang, opts, None, env.cancel, f).map(|_| ())
    })?;
    add_clip(files, num, &clip, &[mb.lang], &[])
}

/// Fond propre a une page personnalisee : compose (base + textes + images), ou, avec un fond video, calque des textes et images
/// pose sur la video ; puis encode.
#[allow(clippy::too_many_arguments)]
fn own_background(env: &BuildEnv, mb: &MenuBg, base: &Option<PathBuf>, size: (u32, u32), decor: &[Decor], tmp: &Path, name: &str, seconds: f64, fps: &str, opts: &EncodeOpts, files: &mut DiscWriter, num: u32) -> Result<ClipScan> {
    if mb.video.is_some() {
        let layer = env.renderer.compose_layer(size, decor).map_err(Error::Format)?;
        return menu_bg_clip(env, mb, None, Some(&layer), tmp, name, seconds, size, fps, opts, files, num);
    }
    let img = env.renderer.compose_background(base.as_deref(), size, decor).map_err(Error::Format)?;
    let f = tmp.join(name);
    std::fs::write(&f, crate::png::write_png(&img))?;
    menu_bg_clip(env, mb, Some(&f), None, tmp, name, seconds, size, fps, opts, files, num)
}

// ------------------------------------------------------------------ mise en page
/// (colonnes, largeur vignette, hauteur vignette, hauteur etiquette, ecart horizontal, ecart vertical) sur un plan 1920x1080
const LAYOUTS: [(usize, i32, i32, i32, i32, i32); 4] = [(3, 480, 270, 56, 60, 40), (4, 360, 202, 48, 40, 30), (4, 280, 157, 40, 40, 24), (4, 260, 146, 38, 40, 24)];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cell { pub x: i32, pub y: i32, pub w: i32, pub th: i32, pub h: i32 }

/// Grille de boutons pour `n` vignettes sur un plan de `size`, dans la zone libre entre le titre (y = 250) et le bas
/// (marge 60, plus `reserve` pixels pour des boutons additionnels). Premiere grille qui tient.
pub fn layout(n: usize, size: (u32, u32), reserve: i32) -> Result<Vec<Cell>> {
    if n > MAX_PER_PAGE || n < 1 {
        return bad(trf!("{} items on a page: 1 to {}", n, MAX_PER_PAGE));
    }
    let s = size.0 as f64 / 1920.0;
    let avail = 1080 - 250 - 60 - reserve;
    let mut found = None;
    for &(cols0, tw, th, lab, gx, gy) in &LAYOUTS {
        let cols = n.min(cols0);
        let rows = (n + cols - 1) / cols;
        let (w, h) = (tw, th + lab);
        let total_h = rows as i32 * h + (rows as i32 - 1) * gy;
        if total_h <= avail {
            found = Some((cols, rows, w, th, h, gx, gy, total_h));
            break;
        }
    }
    let Some((cols, rows, w, th, h, gx, gy, total_h)) = found else { return bad(trf!("{} items do not fit in the menu", n)) };
    let total_w = cols as i32 * w + (cols as i32 - 1) * gx;
    let (x0, y0) = ((1920 - total_w) / 2, 250 + (avail - total_h) / 2);
    let r = |v: i32| py_round(v as f64 * s) as i32;
    Ok((0..n)
        .map(|i| {
            let (row, c) = (i / cols, (i % cols) as i32);
            let xr = if row == rows - 1 && n % cols != 0 {
                let k = (n - (rows - 1) * cols) as i32;
                (1920 - (k * w + (k - 1) * gx)) / 2 + c * (w + gx)
            } else {
                x0 + c * (w + gx)
            };
            Cell { x: r(xr), y: r(y0 + row as i32 * (h + gy)), w: r(w), th: r(th), h: r(h) }
        })
        .collect())
}

/// Repartit `count` elements en pages equilibrees (pages de depart). Une seule page si count <= par_page (12 par defaut) ; sinon
/// pages de `par_page` (8 par defaut).
pub fn paginate(count: usize, par_page: Option<usize>) -> Result<Vec<Vec<usize>>> {
    if let Some(p) = par_page {
        if !(1..=MAX_PER_PAGE).contains(&p) {
            return bad(trf!("menu.par_page: 1 to {}", MAX_PER_PAGE));
        }
    }
    if count <= par_page.unwrap_or(MAX_PER_PAGE) {
        return Ok(vec![(0..count).collect()]);
    }
    let pages = (count + par_page.unwrap_or(8) - 1) / par_page.unwrap_or(8);
    let (base, extra) = (count / pages, count % pages);
    let mut out = Vec::new();
    let mut k = 0;
    for q in 0..pages {
        let size = base + usize::from(q < extra);
        out.push((k..k + size).collect());
        k += size;
    }
    Ok(out)
}

// ------------------------------------------------------------------ chapitres
#[derive(Debug, Clone, PartialEq)]
pub struct Chapter { pub mark45: u32, pub name: String, pub t_rel: f64 }

/// Reperes d'une video ; vide s'il y a moins de 2 chapitres. Chaque repere (sauf le premier) est cale sur l'image d'acces qui precede.
pub fn parse_chapters(v: &Value, sc: &ClipScan) -> Result<Vec<Chapter>> {
    let dur = (sc.end90 - sc.start90) as f64 / 90000.0;
    let auto = v.get("auto_chapters_s").and_then(Value::as_f64).unwrap_or(0.0);
    let mut spec: Vec<(f64, Option<String>)> = Vec::new();
    if let Some(a) = v.get("chapters").and_then(Value::as_array) {
        for c in a {
            match c {
                Value::Obj(_) => {
                    let t = c.get("t").and_then(Value::as_f64).ok_or_else(|| Error::Format(tr("chapter without time “t”").into()))?;
                    spec.push((t, c.get("title").and_then(Value::as_str).map(String::from)));
                }
                _ => spec.push((c.as_f64().ok_or_else(|| Error::Format(tr("chapter: number of seconds expected").into()))?, None)),
            }
        }
    }
    if spec.is_empty() && auto > 0.0 {
        let n = py_floordiv(dur, auto) as i64 + 1;
        spec = (0..n).map(|k| k as f64 * auto).filter(|&t| t < dur - auto / 2.0).map(|t| (t, None)).collect();
    }
    if spec.is_empty() {
        return Ok(vec![]);
    }
    if spec.iter().all(|(t, _)| *t > 0.0) {
        spec.insert(0, (0.0, None));
    }
    spec.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut eps: Vec<u64> = sc.eps.iter().map(|e| e.0).collect();
    eps.sort();
    let mut out: BTreeMap<u64, Option<String>> = BTreeMap::new();
    for (t, name) in spec {
        if t >= dur {
            continue;
        }
        let m45 = if t == 0.0 {
            sc.start90 / 2
        } else {
            let target = sc.start90 as i64 + py_round(t * 90000.0) as i64;
            eps.iter().copied().filter(|&p| p as i64 <= target + SNAP_TOL).max().or(eps.first().copied()).unwrap_or(sc.start90) / 2
        };
        out.entry(m45).or_insert(name);
    }
    let chapters: Vec<Chapter> = out
        .iter()
        .enumerate()
        .map(|(j, (&m, name))| Chapter {
            mark45: m as u32,
            name: name.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| format!("Chapitre {}", j + 1)),
            t_rel: (m as f64 * 2.0 - sc.start90 as f64) / 90000.0,
        })
        .collect();
    if chapters.len() < 2 {
        return Ok(vec![]);
    }
    if chapters.len() > MAX_CHAPTERS {
        return bad(trf!("{} chapters: {} at most per video", chapters.len(), MAX_CHAPTERS));
    }
    Ok(chapters)
}

// ------------------------------------------------------------------ cache d'encodage
/// Resume des reglages audio d'une video pour la cle du cache d'encodage.
/// Piste source d'une piste du disque, d'apres ffprobe (`None` si illisible). `src` : la video (pistes numerotees) ; une piste en
/// fichier a son propre chemin.
fn probe_track(tools: &Tools, src: &Path, t: &crate::audio::AudioTrackCfg) -> Option<ffmpeg::AudioStreamInfo> {
    let (path, index) = match &t.source {
        crate::audio::AudioSource::Embedded(n) => (src.to_path_buf(), *n),
        crate::audio::AudioSource::File(f) => (PathBuf::from(f), 0),
    };
    ffmpeg::list_audio_streams(tools, &path).ok()?.into_iter().find(|s| s.index == index)
}

/// Debit (kb/s) du flux audio d'une piste sur le disque : AC-3 au debit de la piste ou du projet, LPCM selon les canaux de la
/// source (6 si la source est illisible : estimation prudente), copie au debit de la source.
fn track_kbps(tools: &Tools, src: &Path, t: &crate::audio::AudioTrackCfg, ac3_kbps: u32) -> u32 {
    use crate::audio::AudioFormat::*;
    if matches!(t.format, Ac3 | Ac3Surround) { return t.kbps(2, 0, ac3_kbps); }
    let info = probe_track(tools, src, t);
    let channels = info.as_ref().map_or(6, |s| s.channels.clamp(1, 8));
    let source_kbps = info.as_ref().map_or(0, |s| if t.format == DtsCopy { s.dts_kbps() } else { (s.bit_rate + 500) / 1000 });
    t.kbps(channels, source_kbps, ac3_kbps)
}

/// Mesure du volume d'une piste ; une mesure impossible n'arrete pas la generation (normalisation en une seule passe).
fn measure_or_log(env: &mut BuildEnv, path: &Path, index: u32, pre: &[String]) -> Result<Option<crate::audio::Loudness>> {
    match ffmpeg::measure_loudness(env.tools, path, index, pre, env.cancel) {
        Ok(None) => { (env.log)(tr("   (silent or unmeasurable audio: single-pass normalization)")); Ok(None) }
        Ok(m) => Ok(m),
        Err(Error::Cancelled) => Err(Error::Cancelled),
        Err(e) => { (env.log)(&trf!("   volume measurement failed ({}): single-pass normalization", e)); Ok(None) }
    }
}

/// Une piste en « copie » doit etre de l'AC-3 acceptable sur un disque Blu-ray : renvoie la raison du refus sinon.
fn check_ac3_copy(tools: &Tools, src: &Path, t: &crate::audio::AudioTrackCfg) -> std::result::Result<(), String> {
    let Some(s) = probe_track(tools, src, t) else { return Err(tr("the source audio track cannot be read").to_string()) };
    if s.codec != "ac3" { return Err(trf!("the source track is “{}”, not Dolby Digital (AC-3)", s.codec)); }
    if s.sample_rate != 0 && s.sample_rate != 48000 { return Err(trf!("the source track is at {} Hz; 48000 Hz is required", s.sample_rate)); }
    if s.channels > 6 { return Err(trf!("the source track has {} channels; 6 at most", s.channels)); }
    if s.bit_rate > crate::audio::AC3_MAX_KBPS * 1000 { return Err(trf!("the source track is at {} kb/s; {} kb/s at most", (s.bit_rate + 500) / 1000, crate::audio::AC3_MAX_KBPS)); }
    Ok(())
}

/// Une piste DTS en « copie » doit etre a 48 kHz (le coeur DTS est lu par tous les lecteurs ; l'extension HD l'accompagne).
fn check_dts_copy(tools: &Tools, src: &Path, t: &crate::audio::AudioTrackCfg) -> std::result::Result<(), String> {
    let Some(s) = probe_track(tools, src, t) else { return Err(tr("the source audio track cannot be read").to_string()) };
    if s.codec != "dts" { return Err(trf!("the source track is “{}”, not DTS", s.codec)); }
    if s.sample_rate != 0 && s.sample_rate != 48000 { return Err(trf!("the source track is at {} Hz; 48000 Hz is required", s.sample_rate)); }
    if s.channels > 8 { return Err(trf!("the source track has {} channels; 8 at most", s.channels)); }
    Ok(())
}

/// Une piste TrueHD en « copie » doit etre a 48 ou 96 kHz (le coeur AC-3 qui l'accompagne est encode a 48 kHz).
fn check_truehd_copy(tools: &Tools, src: &Path, t: &crate::audio::AudioTrackCfg) -> std::result::Result<(), String> {
    let Some(s) = probe_track(tools, src, t) else { return Err(tr("the source audio track cannot be read").to_string()) };
    if s.codec != "truehd" { return Err(trf!("the source track is “{}”, not Dolby TrueHD", s.codec)); }
    if s.sample_rate != 0 && s.sample_rate != 48000 && s.sample_rate != 96000 { return Err(trf!("the source track is at {} Hz; 48000 or 96000 Hz is required", s.sample_rate)); }
    if s.channels > 8 { return Err(trf!("the source track has {} channels; 8 at most", s.channels)); }
    Ok(())
}

fn audio_signature(tracks: &[crate::audio::AudioTrackCfg], langs: &[[u8; 3]]) -> String {
    let mut s = String::new();
    for t in tracks {
        match &t.source {
            crate::audio::AudioSource::Embedded(n) => s.push_str(&format!("e{n}")),
            crate::audio::AudioSource::File(f) => {
                let md = std::fs::metadata(f).ok();
                let mtime = md.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
                s.push_str(&format!("f{}:{}:{}", f, md.map_or(0, |m| m.len()), mtime));
            }
        }
        s.push_str(&format!("@{};", t.offset_ms));
        // l'AC-3 garde la signature d'avant (les caches existants restent valables)
        if t.format != crate::audio::AudioFormat::Ac3 { s.push_str(&format!("#{}", t.format.name())); }
        if t.bitrate != 0 { s.push_str(&format!("~{}", t.bitrate)); }
        if t.lpcm_channels != crate::audio::LpcmChannels::Source { s.push_str(&format!("%{}", t.lpcm_channels.name())); }
        if t.rate() != 48_000 { s.push_str(&format!("^{}", t.rate())); }
        if t.gain_db != 0.0 { s.push_str(&format!("*{:.2}", t.gain_db)); }
        if t.normalize == Some(true) { s.push_str("=N"); }
    }
    for l in langs { s.push_str(&String::from_utf8_lossy(l)); s.push(','); }
    s
}

fn fnv1a(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3))
}

fn cache_key(path: &Path, lang: [u8; 3], o: &EncodeOpts, info: &ffmpeg::VideoInfo) -> Result<String> {
    cache_key_with(path, lang, o, info, "")
}

/// `extra` : reglages audio propres a la video (pistes, langues) ; vide : meme cle qu'avant leur apparition.
fn cache_key_with(path: &Path, lang: [u8; 3], o: &EncodeOpts, info: &ffmpeg::VideoInfo, extra: &str) -> Result<String> {
    let md = std::fs::metadata(path)?;
    let mtime = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut s = format!("{}|{}|{}|{}|{}|{}|{}|{}|{}|v1", abs.display(), md.len(), mtime, String::from_utf8_lossy(&lang), o.crf, o.maxrate, o.keyint, o.audio_bitrate, o.preset);
    // cibles apparues apres la premiere version (PAL, entrelace) : cle differente, pour ne pas reprendre un ancien encodage ;
    // les autres cibles gardent leur cle (pas de reencodage inutile)
    let tg = ffmpeg::pick_target_scan(info.width, info.height, info.fps(), info.interlaced().then(|| info.top_first()));
    if !matches!(tg.label, "1080p" | "720p59.94" | "720p50" | "720p59.94 (cadence doublee)" | "720p24") {
        s.push_str(&format!("|cible={}", tg.label));
    }
    if !extra.is_empty() { s.push_str(&format!("|audio={extra}")); }
    // encodeur materiel : son encodage n'est pas celui de x264 (cle a part)
    if o.uses_hw(tg.scan) { s.push_str(&format!("|enc={}", o.encoder.name())); }
    // chapitres exacts : une image cle par chapitre, donc un encodage par liste d'instants
    if !o.force_keys.is_empty() { s.push_str(&format!("|cles={}", ffmpeg::force_keys_args(&o.force_keys).get(1).cloned().unwrap_or_default())); }
    // flux recopie ou debit cible : encodages differents du CRF (les cles sans ces options restent celles d'avant)
    if o.copy_video { s.push_str("|copie"); }
    if let Some(k) = o.video_kbps.filter(|_| !o.copy_video) { s.push_str(&format!("|kbps={k}")); }
    Ok(format!("{:016x}", fnv1a(s.as_bytes())))
}

// ------------------------------------------------------------------ construction
pub struct BuildEnv<'a> {
    pub tools: &'a Tools,
    pub renderer: &'a dyn Renderer,
    pub cancel: &'a AtomicBool,
    pub log: &'a mut dyn FnMut(&str),
    /// Avancement global 0.0..=1.0.
    pub progress: &'a mut dyn FnMut(f64),
}

#[derive(Debug)]
pub struct BuildInfo {
    pub videos: usize,
    pub main_pages: usize,
    pub chapters: BTreeMap<usize, usize>,
    pub format: (u32, u32, f64),
    pub menu_size: (u32, u32),
    pub ics_pts_s: f64,
    pub menu_bytes: usize,
    pub menu_objects: usize,
    pub palette_entries: usize,
    pub total_stream_bytes: usize,
    pub durations_s: Vec<f64>,
    pub report: Report,
}

struct TmpDir(PathBuf);
impl Drop for TmpDir {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}

struct MenuStats { pts: u64, bytes: usize, objects: usize, palette: usize }

fn fps_str(fps: f64) -> Result<&'static str> {
    let _ = FRAME_RATES;
    Ok(match fps {
        x if x == 23.976 => "24000/1001",
        x if x == 24.0 => "24",
        x if x == 25.0 => "25",
        x if x == 29.97 => "30000/1001",
        x if x == 50.0 => "50",
        x if x == 59.94 => "60000/1001",
        x => return bad(trf!("frame rate {} not supported", x)),
    })
}

fn get_usize(v: Option<&Value>, what: &str) -> Result<Option<usize>> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(x) => x.as_i64().filter(|n| *n >= 0).map(|n| Some(n as usize)).ok_or_else(|| Error::Format(trf!("{}: positive integer expected", what))),
    }
}

/// Pistes de sous-titres d'une video, rangees par numero de piste : `cfg[k]` est la piste k (`None` : piste vide, gardee pour que
/// chaque langue ait le meme numero dans toutes les videos) avec son code de langue.
type SubSlot = (Option<crate::subtitle::SubTrackCfg>, [u8; 3]);

/// Ajoute les pistes de sous-titres `cfg` au clip encode `m2ts` (remuxage dans le fichier `out`). Retourne les flux PG declares (PID, langue).
/// `keep_empty` : garde aussi les pistes sans replique affichable (numerotation par langues) ; sinon elles sont ignorees.
#[allow(clippy::too_many_arguments)]
fn add_subtitles(
    env: &mut BuildEnv, src: &Path, base: &Path, cfg: &[SubSlot], keep_empty: bool, audio_langs: &[[u8; 3]], tmp: &Path, m2ts: &Path, out: &Path, num: usize, video_fps: f64,
) -> Result<Vec<(u16, [u8; 3])>> {
    use crate::subtitle::{load_cues, shift, SubSource};
    let abs = |f: &str| -> PathBuf { let q = Path::new(f); if q.is_absolute() { q.to_path_buf() } else { base.join(q) } };
    let mut specs = Vec::new();
    for (k, (t, tl)) in cfg.iter().enumerate() {
        let Some(t) = t else {
            specs.push(crate::film::SubSpec { lang: *tl, cues: vec![], style: crate::subtitle::SubStyle::default() });
            continue;
        };
        if let Some(m) = t.problems().into_iter().next() { return bad(trf!("video {}, subtitles {}: {}", num, k + 1, m)); }
        let cues = match &t.source {
            SubSource::File(f) => crate::subtitle::load_cues_enc(&abs(f), t.fps.or(crate::subtitle::plausible_fps(video_fps)), t.charset, &t.lang).map_err(Error::Format)?,
            SubSource::Embedded(idx) => {
                let dst = tmp.join(format!("sous_titres_{num}_{idx}.srt"));
                ffmpeg::extract_subtitle_srt(env.tools, src, *idx, &dst)?;
                load_cues(&dst).map_err(Error::Format)?
            }
        };
        let cues = if t.strip_notes { crate::subtitle::strip_notes(&cues) } else { cues };
        let cues = if t.file_positions { cues } else { crate::subtitle::clear_positions(&cues) };
        let cues = if t.keep_format { cues } else { crate::subtitle::strip_format(&cues) };
        let mut style = t.style.clone();
        if !style.font.is_empty() {
            let c = abs(&style.font);
            if c.is_file() { style.font = c.to_string_lossy().into_owned(); }
        }
        specs.push(crate::film::SubSpec { lang: *tl, cues: shift(&cues, t.offset_ms), style });
    }
    let (enc, store) = crate::film::load_file(Source::M2tsFile(m2ts), &tmp.join("sous_titres.tampon"))?;
    let tracks = crate::film::encode_sub_tracks(&enc, &specs, env.renderer)?;
    let mut kept = Vec::new();
    for (k, t) in tracks.into_iter().enumerate() {
        if t.specs.is_empty() && cfg[k].0.is_some() {
            (env.log)(&trf!("   subtitles {}: no displayable cue{}", k + 1, if keep_empty { tr(" (empty track)") } else { tr(", track ignored") }));
        }
        if !t.specs.is_empty() {
            kept.push(t);
        } else if keep_empty {
            kept.push(crate::film::empty_sub_track(&enc, t.lang)?);
        }
    }
    let n_sets: usize = kept.iter().map(|t| t.specs.len()).sum();
    crate::film::mux_file(&store, &enc, audio_langs, &kept, out)?;
    (env.log)(&trf!("   {} subtitle track(s) added ({} segments)", kept.len(), n_sets));
    Ok(kept.iter().enumerate().map(|(k, t)| (crate::pgs::PG_PID0 + k as u16, t.lang)).collect())
}

/// Pistes de sous-titres de chaque video quand le projet a une liste de langues : la piste k de chaque video est la langue de rang k
/// de la liste (piste vide si la video n'a pas cette langue), jusqu'a la derniere langue utilisee par une video.
/// Retourne aussi le nombre de pistes ainsi creees dans chaque video (0 : aucune video n'a de sous-titres).
fn slot_tracks(langs: &[crate::subtitle::Language], all: &[Vec<crate::subtitle::SubTrackCfg>]) -> Result<(Vec<Vec<SubSlot>>, usize)> {
    let mut used = 0usize;
    for (i, tracks) in all.iter().enumerate() {
        for (k, t) in tracks.iter().enumerate() {
            let Some(rank) = langs.iter().position(|l| l.id == t.lang_id) else {
                return bad(trf!("video {}, subtitles {}: language to choose from the project's language list", i + 1, k + 1));
            };
            if tracks[..k].iter().any(|o| o.lang_id == t.lang_id) {
                return bad(trf!("video {}, subtitles {}: the language “{}” is already used by another track of this video", i + 1, k + 1, langs[rank].name));
            }
            used = used.max(rank + 1);
        }
    }
    let out = all.iter().map(|tracks| {
        (0..used).map(|rank| (tracks.iter().find(|t| t.lang_id == langs[rank].id).cloned(), langs[rank].code_bytes())).collect()
    }).collect();
    Ok((out, used))
}

pub fn build_project(project_path: &Path, out_dir: &Path, env: &mut BuildEnv) -> Result<BuildInfo> {
    let base = std::fs::canonicalize(project_path).unwrap_or_else(|_| project_path.to_path_buf());
    let base = base.parent().map(Path::to_path_buf).unwrap_or_default();
    let proj = json::parse(&std::fs::read_to_string(project_path)?).map_err(|e| Error::Format(e.to_string()))?;
    let vids = proj.get("videos").and_then(Value::as_array).ok_or_else(|| Error::Format(tr("“videos” field (list) missing").into()))?;
    let n = vids.len();
    if !(1..=MAX_VIDEOS).contains(&n) {
        return bad(trf!("1 to {} videos expected, {} given", MAX_VIDEOS, n));
    }
    let lang_s = proj.get("language").and_then(Value::as_str).unwrap_or("und");
    let lang: [u8; 3] = lang_s.as_bytes().try_into().map_err(|_| Error::Format(trf!("language “{}”: 3 letters expected (e.g. fra)", lang_s)))?;
    let empty = Value::Obj(vec![]);
    let enc_cfg = proj.get("encoding").unwrap_or(&empty);
    let mut eopts = EncodeOpts::default();
    if let Some(c) = get_usize(enc_cfg.get("crf"), "encodage.crf")? { eopts.crf = c as u32; }
    if let Some(c) = get_usize(enc_cfg.get("maxrate"), "encodage.maxrate")? { eopts.maxrate = c as u32; }
    if let Some(c) = get_usize(enc_cfg.get("keyint"), "encodage.keyint")? { eopts.keyint = c as u32; }
    if let Some(s) = enc_cfg.get("preset").and_then(Value::as_str) { eopts.preset = s.to_string(); }
    if let Some(s) = enc_cfg.get("audio_bitrate").and_then(Value::as_str) { eopts.audio_bitrate = s.to_string(); }
    let normalize_audio = enc_cfg.get("normalize_audio").and_then(Value::as_bool).unwrap_or(false);
    eopts.normalize_audio = normalize_audio;
    // encodeur video : reglage de l'application (detection a la demande dans les reglages)
    (eopts.encoder, eopts.encoder_interlaced) = crate::hwenc::video_encoder();
    let menu_cfg = proj.get("menu").unwrap_or(&empty);
    let title = proj.get("title").and_then(Value::as_str).unwrap_or("Menu").to_string();
    let boucle = menu_cfg.get("loop").and_then(Value::as_bool).unwrap_or(false);
    let fond_s = menu_cfg.get("background_seconds").and_then(Value::as_f64).unwrap_or(5.0);
    let p = |f: &str| -> PathBuf { let q = Path::new(f); if q.is_absolute() { q.to_path_buf() } else { base.join(q) } };
    let vfile = |v: &Value| -> Result<String> { v.get("file").and_then(Value::as_str).map(String::from).ok_or_else(|| Error::Format(tr("video without “file” field").into())) };
    let vtitle = |v: &Value| -> String {
        v.get("title").and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from).unwrap_or_else(|| {
            Path::new(v.get("file").and_then(Value::as_str).unwrap_or("")).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
        })
    };
    // pages du menu verifiees avant tout encodage (sauf les instants des chapitres, compares plus tard a la duree reelle des videos)
    if let Some(v) = proj.get("layout") {
        let ds = Designs::from_value(v).map_err(|e| Error::Format(trf!("layout: {}", e)))?;
        let np = ds.free.len();
        let mut errs = Vec::new();
        for (k, d) in ds.free.iter().enumerate() {
            errs.extend(d.validate(k, np, n).into_iter().filter(|x| x.error).map(|x| trf!("page {}: {}", k + 1, x.msg)));
            for pr in d.check_targets(&|t| match t { Target::Main(q) => q < np, Target::Video(v) => v < n, Target::Stay(e) | Target::Audio(_, e) => e.map_or(true, |q| q < np) }) {
                errs.push(trf!("page {}: {}", k + 1, pr.msg));
            }
        }
        errs.extend(popup_errors(&ds, n));
        if !errs.is_empty() {
            return layout_failure(&errs, &mut *env.log);
        }
    }
    let cache_dir = if menu_cfg.get("use_cache").and_then(Value::as_bool).unwrap_or(true) { Some(base.join(".cache_bdauthor")) } else { None };

    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let tmp = TmpDir(std::env::temp_dir().join(format!("bdauthor_build_{}_{nanos}", std::process::id())));
    std::fs::create_dir_all(&tmp.0)?;
    // les clips sont ecrits au fur et a mesure (voir `DiscWriter`) : ni les videos ni les fonds ne sont gardes en memoire
    let mut files = DiscWriter::new(out_dir)?;
    let mut scans: Vec<ClipScan> = Vec::new();
    let mut durations: Vec<f64> = Vec::new();
    let mut pg_info: Vec<Vec<(u16, [u8; 3])>> = Vec::new();

    // langues de sous-titres du projet : le rang d'une langue est son numero de piste dans toutes les videos
    let languages = crate::subtitle::languages_from_value(proj.get("languages")).map_err(Error::Format)?;
    if languages.len() > crate::film::MAX_SUB_TRACKS {
        return bad(trf!("{} subtitle languages: {} at most", languages.len(), crate::film::MAX_SUB_TRACKS));
    }
    let lang_ids: Vec<u32> = languages.iter().map(|l| l.id).collect();
    let all_subs: Vec<Vec<crate::subtitle::SubTrackCfg>> = vids.iter().map(|v| crate::subtitle::tracks_from_value(v.get("subtitles")).map_err(Error::Format)).collect::<Result<_>>()?;
    let (slots, n_slots) = if languages.is_empty() { (Vec::new(), 0) } else { slot_tracks(&languages, &all_subs)? };
    // pistes audio : meme regle de numerotation par langue (les langues audio viennent de la meme liste)
    let all_audio: Vec<Vec<crate::audio::AudioTrackCfg>> = vids.iter().map(|v| crate::audio::tracks_from_value(v.get("audio_tracks")).map_err(Error::Format)).collect::<Result<_>>()?;
    if languages.is_empty() && all_audio.iter().any(|t| !t.is_empty()) {
        return bad(tr("audio tracks configured but no language in the project's language list (menu Edit > Subtitle languages)"));
    }
    let audio_plan = crate::audio::plan_audio(&languages, lang_s, &all_audio).map_err(Error::Format)?;
    // langues audio absentes de certaines videos : ces videos gardent leur propre langue quand on choisit celle-ci
    if let Some(pl) = &audio_plan {
        for (i, va) in pl.videos.iter().enumerate() {
            let missing: Vec<&str> = pl.slots.iter().filter(|id| !va.ids.contains(id)).filter_map(|id| languages.iter().find(|l| l.id == *id)).map(|l| l.name.as_str()).collect();
            if !missing.is_empty() { (env.log)(&trf!("note: video {} has no audio track in {}: when this language is chosen, it plays in its own language", i + 1, missing.join(", "))); }
        }
    }
    let mut audio_langs: Vec<Vec<[u8; 3]>> = Vec::new();

    // copie sans reencodage et debit cible : decides avant tout encodage, d'apres l'etat de chaque video et la place du disque
    let fill = enc_cfg.get("fill_disc").and_then(Value::as_bool).unwrap_or(false);
    let copy_ok = enc_cfg.get("copy_if_conforming").and_then(Value::as_bool).unwrap_or(false);
    let mut copy_rate: Vec<Option<ffmpeg::StreamRate>> = vec![None; n];
    let mut target_kbps: Option<u32> = None;
    if fill || copy_ok {
        let infos: Vec<Option<ffmpeg::VideoInfo>> = vids.iter().map(|v| vfile(v).ok().and_then(|f| ffmpeg::probe(env.tools, &p(&f)).ok())).collect();
        if copy_ok {
            for (i, v) in vids.iter().enumerate() {
                let Some(info) = &infos[i] else { continue };
                if v.get("exact_chapters").and_then(Value::as_bool) == Some(true) {
                    (env.log)(&trf!("video {}: re-encoding needed (exact chapters need a key frame at each chapter)", i + 1));
                    continue;
                }
                (env.log)(&trf!("video {}: checking whether the video stream can be copied as is ...", i + 1));
                match ffmpeg::check_copy(env.tools, &p(&vfile(v)?), info, eopts.maxrate, env.cancel)? {
                    Ok(r) => {
                        (env.log)(&trf!("   conforming: {} kb/s on average, {} kb/s at peak", format!("{:.0}", r.avg_kbps), format!("{:.0}", r.peak_kbps)));
                        copy_rate[i] = Some(r);
                    }
                    Err(why) => (env.log)(&trf!("   re-encoding needed: {}", why.join("; "))),
                }
            }
        }
        if fill {
            let iso = crate::iso::IsoSettings::from_value(proj.get("iso")).map_err(Error::Format)?;
            let (disc, capacity) = crate::iso::CAPACITIES[iso.capacity.min(crate::iso::CAPACITIES.len() - 1)];
            let abr = crate::fill::parse_kbps(&eopts.audio_bitrate);
            let (mut audio, mut copied, mut secs) = (0u64, 0u64, 0.0f64);
            for (i, info) in infos.iter().enumerate() {
                let d = info.as_ref().map_or(0.0, |x| x.duration_s);
                match audio_plan.as_ref().map(|pl| &pl.videos[i].tracks).filter(|t| !t.is_empty()) {
                    Some(tracks) => {
                        let src = vfile(&vids[i]).map(|f| p(&f)).unwrap_or_default();
                        for t in tracks {
                            let mut t = t.clone();
                            if let crate::audio::AudioSource::File(f) = &mut t.source { *f = p(f).to_string_lossy().into_owned(); }
                            audio += crate::fill::audio_bytes(track_kbps(env.tools, &src, &t, abr), 1, d);
                        }
                    }
                    None => audio += crate::fill::audio_bytes(abr, 1, d),
                }
                match &copy_rate[i] { Some(r) => copied += r.bytes, None => secs += d }
            }
            let plan = crate::fill::fill_bitrate(&crate::fill::FillInput {
                capacity, margin_pct: iso.margin, reserve: crate::fill::menu_reserve_bytes(n), audio_bytes: audio, copied_bytes: copied,
                encode_seconds: secs, cap_kbps: eopts.maxrate / 10 * 9,
            }).map_err(Error::Format)?;
            (env.log)(&crate::fill::describe(&plan, disc));
            target_kbps = Some(plan.kbps);
        }
    }

    // 1. videos ; part de chaque video dans la progression : selon sa duree (une longue video avance moins vite qu'une courte)
    let weights: Vec<f64> = vids.iter().enumerate().map(|(i, v)| {
        let w = vfile(v).ok().and_then(|f| ffmpeg::probe(env.tools, &p(&f)).ok()).map_or(1.0, |i| i.duration_s.max(1.0));
        // une video recopiee ne coute presque rien ; un encodage a debit cible dure deux passes
        if copy_rate[i].is_some() { w * 0.03 } else if target_kbps.is_some() { w * 1.3 } else { w }
    }).collect();
    let total_w: f64 = weights.iter().sum::<f64>().max(1e-6);
    if eopts.encoder != crate::hwenc::VideoEncoder::X264 {
        (env.log)(&trf!("video encoder: {}", tr(eopts.encoder.label())));
        if target_kbps.is_some() { (env.log)(tr("   “fill the disc” mode: the videos are encoded by x264 (two passes)")); }
    }
    // un encodeur materiel qui a rendu un flux non conforme n'est plus essaye pour les videos suivantes
    let mut hw_refused = false;
    for (i, v) in vids.iter().enumerate() {
        let name = vfile(v)?;
        let src = p(&name);
        (env.log)(&trf!("[{}/{}] encoding {} ...", i + 1, n, name));
        let info = ffmpeg::probe(env.tools, &src)?;
        durations.push(info.duration_s);
        // pistes audio de cette video (chemins complets) et leurs langues
        let (mut a_tracks, a_langs): (Vec<crate::audio::AudioTrackCfg>, Vec<[u8; 3]>) = match &audio_plan {
            Some(pl) => {
                let mut t = pl.videos[i].tracks.clone();
                for x in &mut t {
                    if let crate::audio::AudioSource::File(f) = &mut x.source {
                        let full = p(f);
                        if !full.is_file() { return bad(trf!("video {}, audio track: file not found ({})", i + 1, f)); }
                        *f = full.to_string_lossy().into_owned();
                    }
                }
                // LPCM a canaux plafonnes : rien a mixer si la source a deja assez peu de canaux (cle de cache inchangee)
                for x in t.iter_mut().filter(|x| x.format.is_lpcm() && x.lpcm_channels != crate::audio::LpcmChannels::Source) {
                    let src_ch = probe_track(env.tools, &src, x).map_or(0, |s| s.channels);
                    if src_ch != 0 && src_ch <= x.lpcm_channels.max().unwrap_or(u32::MAX) { x.lpcm_channels = crate::audio::LpcmChannels::Source; }
                }
                // volume normalise : reglage de la piste, sinon celui du projet (jamais pour une piste recopiee telle quelle)
                for x in &mut t { x.normalize = Some(x.normalize.unwrap_or(normalize_audio) && !x.format.is_copy()); }
                (t, pl.videos[i].langs.clone())
            }
            None => (Vec::new(), vec![lang]),
        };
        let a_sig = if audio_plan.is_some() { audio_signature(&a_tracks, &a_langs) } else if normalize_audio { "N".to_string() } else { String::new() };
        audio_langs.push(a_langs.clone());
        // chapitres exacts : une image cle IDR a chaque chapitre (les reperes tombent alors sur l'image choisie)
        let mut eopts = match v.get("exact_chapters").and_then(Value::as_bool) {
            Some(true) => EncodeOpts { force_keys: chapter_times(v, info.duration_s), ..eopts.clone() },
            _ => eopts.clone(),
        };
        if copy_rate[i].is_some() { eopts.copy_video = true; } else { eopts.video_kbps = target_kbps; }
        if hw_refused { eopts.encoder = crate::hwenc::VideoEncoder::X264; }
        if eopts.encoder != crate::hwenc::VideoEncoder::X264 && !eopts.copy_video && eopts.video_kbps.is_none() {
            let tg = ffmpeg::pick_target_scan(info.width, info.height, info.fps(), info.interlaced().then(|| info.top_first()));
            if !eopts.uses_hw(tg.scan) {
                (env.log)(&trf!("   target {}: encoded by x264 (the hardware encoder was not found able to code interlaced video)", tg.label));
            }
        }
        for t in a_tracks.iter().filter(|t| t.format == crate::audio::AudioFormat::Ac3Copy) {
            if let Err(why) = check_ac3_copy(env.tools, &src, t) { return bad(trf!("video {}: an audio track cannot be copied: {}", i + 1, why)); }
        }
        // LPCM 96 kHz d'une source a 48 kHz ou moins : plus lourd, sans rien gagner (on le signale seulement)
        for t in a_tracks.iter().filter(|t| t.rate() == 96_000) {
            if let Some(s) = probe_track(env.tools, &src, t).filter(|s| s.sample_rate != 0 && s.sample_rate < 96_000) {
                (env.log)(&trf!("   video {}: an audio track is at {} Hz; in 96 kHz LPCM it only gets heavier, with no quality gained", i + 1, s.sample_rate));
            }
        }
        for t in a_tracks.iter().filter(|t| t.format == crate::audio::AudioFormat::DtsCopy) {
            if let Err(why) = check_dts_copy(env.tools, &src, t) { return bad(trf!("video {}: an audio track cannot be copied: {}", i + 1, why)); }
        }
        for t in a_tracks.iter().filter(|t| t.format == crate::audio::AudioFormat::TruehdCopy) {
            if let Err(why) = check_truehd_copy(env.tools, &src, t) { return bad(trf!("video {}: an audio track cannot be copied: {}", i + 1, why)); }
        }
        // audio sans perte : le debit du clip (video + audio) ne doit pas depasser ce que le multiplexage sait porter
        if a_tracks.iter().any(|t| t.format.is_heavy()) {
            let abr = crate::fill::parse_kbps(&eopts.audio_bitrate);
            let audio_kbps: u32 = a_tracks.iter().map(|t| track_kbps(env.tools, &src, t, abr)).sum();
            let room = crate::vmux::MUX_BUDGET_KBPS.saturating_sub(audio_kbps);
            if room < 8000 { return bad(trf!("video {}: the audio tracks ({} kb/s) leave too little room for the video; use fewer or lighter lossless tracks", i + 1, audio_kbps)); }
            if eopts.maxrate > room && eopts.video_kbps.map_or(true, |k| k > room) {
                (env.log)(&trf!("   video {}: audio {} kb/s, so the video peak rate is limited to {} kb/s", i + 1, audio_kbps, room));
                eopts.maxrate = room;
            }
        }
        let cached = match &cache_dir {
            Some(d) => {
                // avec un encodeur materiel, un encodage x264 deja en cache convient aussi (il est conforme)
                let mut keys = vec![cache_key_with(&src, lang, &eopts, &info, &a_sig)?];
                if eopts.encoder != crate::hwenc::VideoEncoder::X264 {
                    keys.push(cache_key_with(&src, lang, &EncodeOpts { encoder: crate::hwenc::VideoEncoder::X264, ..eopts.clone() }, &info, &a_sig)?);
                }
                keys.iter().map(|k| d.join(format!("{k}.m2ts")))
                    .find(|f| is_clip(f))
            }
            None => None,
        };
        let clip = match cached {
            Some(f) => { (env.log)(tr("   (already encoded: cache)")); f }
            None => {
                // volume normalise en deux passes : mesure de chaque piste avant l'encodage (inutile quand le cache sert)
                for (k, x) in a_tracks.iter_mut().enumerate().filter(|(_, x)| x.normalize == Some(true)) {
                    (env.log)(&trf!("   measuring the volume of audio track {} ...", k + 1));
                    let (path, index) = match &x.source {
                        crate::audio::AudioSource::Embedded(n) => (src.clone(), *n),
                        crate::audio::AudioSource::File(f) => (PathBuf::from(f), 0),
                    };
                    x.measured = measure_or_log(env, &path, index, &x.mix_filters())?;
                }
                if a_tracks.is_empty() && normalize_audio && info.has_audio {
                    (env.log)(tr("   measuring the volume of the audio ..."));
                    let pre = crate::audio::AudioTrackCfg { normalize: Some(true), ..crate::audio::AudioTrackCfg::embedded(0, "und") }.mix_filters();
                    eopts.audio_loudness = measure_or_log(env, &src, 0, &pre)?;
                }
                let before: f64 = weights[..i].iter().sum();
                let (lo, hi) = (before / total_w * 0.85, (before + weights[i]) / total_w * 0.85);
                let progress = &mut *env.progress;
                // avec un cache, le clip y est ecrit directement ; son nom definitif depend de l'encodeur finalement retenu
                let made = match &cache_dir {
                    Some(d) => { std::fs::create_dir_all(d)?; d.join(format!("encodage_{}.m2ts.tmp", std::process::id())) }
                    None => files.work_path("clip.m2ts"),
                };
                let first = crate::film::make_film_file(env.tools, &src, &a_langs, &a_tracks, &eopts, None, &mut |f| progress(lo + (hi - lo) * f), env.cancel, &made);
                let st = match first {
                    // la copie n'a pas donne un flux utilisable : on reencode la video normalement
                    Err(e) if eopts.copy_video && !matches!(e, Error::Cancelled) => {
                        (env.log)(&trf!("   the copy failed ({}): re-encoding the video instead", e));
                        eopts.copy_video = false;
                        eopts.video_kbps = target_kbps;
                        crate::film::make_film_file(env.tools, &src, &a_langs, &a_tracks, &eopts, None, &mut |f| progress(lo + (hi - lo) * f), env.cancel, &made)?
                    }
                    // encodeur materiel : echec ou flux non conforme -> x264, pour cette video et les suivantes
                    Err(e) if eopts.encoder != crate::hwenc::VideoEncoder::X264 && !matches!(e, Error::Cancelled) => {
                        (env.log)(&trf!("   {}: {}; encoded again by x264", tr(eopts.encoder.label()), e));
                        hw_refused = true;
                        eopts.encoder = crate::hwenc::VideoEncoder::X264;
                        crate::film::make_film_file(env.tools, &src, &a_langs, &a_tracks, &eopts, None, &mut |f| progress(lo + (hi - lo) * f), env.cancel, &made)?
                    }
                    r => r?,
                };
                (env.log)(&trf!("   {}: {} frames, {} audio frames", st.cible, st.images, st.trames_audio));
                match &cache_dir {
                    Some(d) => {
                        let f = d.join(format!("{}.m2ts", cache_key_with(&src, lang, &eopts, &info, &a_sig)?));
                        std::fs::rename(&made, &f)?;
                        f
                    }
                    None => made,
                }
            }
        };
        // sous-titres PGS : ajoutes par remuxage du clip encode (le cache ne contient pas les sous-titres)
        let with_subs = files.work_path("sous_titres.m2ts");
        let pg = if n_slots > 0 {
            // avec une liste de langues, toutes les videos ont les memes pistes (vides au besoin) : un meme numero = une meme langue
            add_subtitles(env, &src, &base, &slots[i], true, &a_langs, &tmp.0, &clip, &with_subs, i + 1, info.fps())?
        } else if all_subs[i].is_empty() {
            Vec::new()
        } else {
            let cfg: Vec<SubSlot> = all_subs[i].iter().enumerate().map(|(k, t)| {
                let tl: [u8; 3] = t.lang.as_bytes().try_into().map_err(|_| Error::Format(trf!("video {}, subtitles {}: invalid language", i + 1, k + 1)))?;
                Ok((Some(t.clone()), tl))
            }).collect::<Result<_>>()?;
            add_subtitles(env, &src, &base, &cfg, false, &a_langs, &tmp.0, &clip, &with_subs, i + 1, info.fps())?
        };
        let pg_langs: Vec<[u8; 3]> = pg.iter().map(|x| x.1).collect();
        let sc = add_clip(&mut files, i as u32, if with_subs.exists() { &with_subs } else { &clip }, &a_langs, &pg_langs)?;
        // sans cache, le clip d'avant les sous-titres ne sert plus
        let _ = std::fs::remove_file(files.work_path("clip.m2ts"));
        pg_info.push(pg);
        scans.push(sc);
    }
    (env.progress)(0.86);
    // 2. pages du menu ; un projet sans page recoit les pages de depart (grille des videos, pages de chapitres)
    let mut video_chapters: Vec<Vec<Chapter>> = Vec::new();
    for (v, sc) in vids.iter().zip(&scans) {
        video_chapters.push(parse_chapters(v, sc)?);
    }
    let mut designs = match proj.get("layout") {
        Some(v) => Designs::from_value(v).map_err(|e| Error::Format(trf!("layout: {}", e)))?,
        None => Designs::default(),
    };
    if designs.free.is_empty() {
        let gv: Vec<GenVideo> = vids.iter().zip(&video_chapters)
            .map(|(v, ch)| GenVideo { title: vtitle(v), chapters: ch.iter().map(|c| (c.t_rel, c.name.clone())).collect() })
            .collect();
        designs.free = generate_pages(&gv, &title, &designs.style).map_err(Error::Format)?.free;
        (env.log)(&trf!("no menu page: {} starter page(s) generated", designs.free.len()));
    }
    let pages: Vec<PageDesign> = designs.free.clone();
    // menus pop-up : modele commun repris pour chaque video, ou pop-up propre a une video (voir plus bas ; verifies avant l'encodage)
    let popup_pages: Vec<&PageDesign> = designs.popups_in_use(n).into_iter().flat_map(|(_, p)| p.pages.iter()).collect();
    // sons des menus : un identifiant par fichier distinct, dans l'ordre de rencontre (style du projet puis elements)
    let sound_ids: BTreeMap<String, u8> = {
        let mut order: Vec<String> = Vec::new();
        let mut add = |f: &str| if !f.is_empty() && !order.iter().any(|x| x == f) { order.push(f.to_string()); };
        for d in pages.iter().chain(popup_pages.iter().copied()) {
            for it in d.items.iter().filter(|it| it.is_button()) {
                let (a, b) = it.look.sounds(&designs.style);
                add(a);
                add(b);
            }
        }
        if order.len() > crate::sound::MAX_SOUNDS { return bad(trf!("too many different menu sounds ({}, {} at most)", order.len(), crate::sound::MAX_SOUNDS)); }
        order.into_iter().enumerate().map(|(k, f)| (f, k as u8)).collect()
    };
    let np = pages.len();
    if np == 0 {
        return bad(tr("no menu page: add at least one page in the editor"));
    }
    {
        let mut errs = Vec::new();
        for (k, d) in pages.iter().enumerate() {
            for pr in d.validate(k, np, n) {
                if pr.error { errs.push(trf!("page {}: {}", k + 1, pr.msg)); } else { (env.log)(&trf!("page {}: {}", k + 1, pr.msg)); }
            }
            for pr in d.check_targets(&|t| match t { Target::Main(q) => q < np, Target::Video(v) => v < n, Target::Stay(e) | Target::Audio(_, e) => e.map_or(true, |q| q < np) }) {
                errs.push(trf!("page {}: {}", k + 1, pr.msg));
            }
        }
        if !errs.is_empty() {
            return layout_failure(&errs, &mut *env.log);
        }
    }

    // 3. reperes de chapitre de chaque video : ses chapitres (touches chapitre suivant / precedent) et les departs des vignettes
    //    de chapitre ; chaque repere est cale sur l'image d'acces qui precede
    let mut marks: Vec<Vec<u32>> = Vec::with_capacity(n);
    for (i, sc) in scans.iter().enumerate() {
        let dur = (sc.end90 - sc.start90) as f64 / 90000.0;
        let mut set: BTreeSet<u32> = video_chapters[i].iter().map(|c| c.mark45).collect();
        for (k, d) in pages.iter().enumerate() {
            for it in &d.items {
                if let (Some(v), Some(t)) = (it.fixed_video(), it.chapter_start()) {
                    if v != i { continue; }
                    if t >= dur {
                        return bad(trf!("page {}: chapter thumbnail at {} beyond the end of video {} ({})", k + 1, mmss(t), i + 1, mmss(dur)));
                    }
                    set.insert(snap_mark(sc, t));
                }
            }
        }
        if !set.is_empty() { set.insert((sc.start90 / 2) as u32); }
        if set.len() > MAX_CHAPTERS { return bad(trf!("video {}: {} chapter marks, {} at most", i + 1, set.len(), MAX_CHAPTERS)); }
        marks.push(set.into_iter().collect());
    }
    let mark_index = |v: usize, t: f64| -> u32 { let m = snap_mark(&scans[v], t); marks[v].iter().position(|&x| x == m).unwrap_or(0) as u32 };

    // 4. titres : videos 1..n, pages n+1..n+P, puis « lecture depuis un repere » des videos qui en ont besoin, puis « Tout lire ».
    //    Le registre R1 garde le titre ou revenir a la fin d'une video (0 = Top Menu, donc l'accueil).
    let page_title = |k: usize| (n + 1 + k) as u32;
    let mut t_next = (n + np) as u32;
    let mut pfm: BTreeMap<usize, u32> = BTreeMap::new();
    for v in 0..n {
        if pages.iter().any(|d| d.items.iter().any(|it| it.fixed_video() == Some(v) && it.chapter_start().is_some())) {
            t_next += 1;
            pfm.insert(v, t_next);
        }
    }
    let uses_play_all = pages.iter().chain(popup_pages.iter().copied()).any(|d| d.items.iter().any(|it| matches!(it.kind, Kind::Nav { action: NavAction::PlayAll, .. })));
    let play_all_title = if uses_play_all { t_next += 1; Some(t_next) } else { None };
    let total_titles = t_next;
    let home_idx = match designs.home {
        None => 0,
        Some(Target::Main(q)) if q < np => q,
        Some(_) => return bad(tr("home page does not exist (page deleted?)")),
    };
    let set_ret = |r: u32| Command::new(MOVE_RI_INSN, R_RETURN, r);
    // destination d'un lien : (titre, commandes) ; `origin` : titre ou revenir apres une video
    let goto = |t: Target, origin: u32| -> (u32, Vec<Command>) {
        match t {
            Target::Video(v) => (0, vec![set_ret(origin), Command::new(JUMP_TITLE_INSN, v as u32 + 1, 0)]),
            Target::Main(q) => (page_title(q.min(np - 1)), vec![]),
            // aucune navigation : une commande vide (sans elle, le bouton menerait au Top Menu)
            // reglage des sous-titres (commande ajoutee par `page_buttons`) puis page de sortie, ou aucune navigation
            // (une commande vide : sans elle, le bouton menerait au Top Menu)
            Target::Stay(e) => match e {
                Some(q) => { let t = page_title(q.min(np - 1)); (t, vec![Command::new(JUMP_TITLE_INSN, t, 0)]) }
                None => (0, vec![Command::new(NOP_INSN, 0, 0)]),
            },
            // langue audio : la langue est retenue dans R_AUDIO, chaque video choisit sa piste de cette langue a son demarrage
            // (voir `audio_select`) ; langue sans piste dans aucune video (signale par la validation) : le bouton ne change rien
            Target::Audio(id, e) => {
                let known = audio_plan.as_ref().is_some_and(|pl| pl.slots.contains(&id));
                let mut c: Vec<Command> = if known { vec![Command::new(MOVE_RI_INSN, R_AUDIO, id)] } else { vec![] };
                match e {
                    Some(q) => { let t = page_title(q.min(np - 1)); c.push(Command::new(JUMP_TITLE_INSN, t, 0)); (t, c) }
                    None => { c.push(Command::new(NOP_INSN, 0, 0)); (0, c) }
                }
            }
        }
    };

    let first = &scans[0];
    let fmt = (first.width, first.height, first.fps);
    for (i, sc) in scans.iter().enumerate().skip(1) {
        if (sc.width, sc.height, sc.fps) != fmt {
            (env.log)(&trf!("warning: video {} is {}x{} {} fps, the first is {}x{} {} fps (a format change can cause a freeze during playback)", i + 1, sc.width, sc.height, sc.fps, fmt.0, fmt.1, fmt.2));
        }
    }
    let size = (first.width, first.height);
    let menu_size = crate::model::menu_size_for(menu_cfg.get("size").and_then(Value::as_str), size);
    if menu_cfg.get("size").and_then(Value::as_str).and_then(crate::model::parse_menu_size).is_some() && !matches!(menu_size, (1920, 1080) | (1280, 720)) {
        (env.log)(&trf!("warning: menu size {}x{} is not a standard Blu-ray format (1920x1080 or 1280x720): some players may refuse the menu", menu_size.0, menu_size.1));
    }
    let sc_ = menu_size.0 as f64 / 1920.0;

    let still_opts = EncodeOpts { crf: eopts.crf, preset: eopts.preset.clone(), ..Default::default() };
    let custom_fond: Option<PathBuf> = menu_cfg.get("background").and_then(Value::as_str).map(|f| p(f));
    // fond anime (video) et musique des menus
    let bg_video: Option<PathBuf> = menu_cfg.get("background_video").and_then(Value::as_str).filter(|f| !f.is_empty()).map(|f| p(f));
    let music: Option<PathBuf> = menu_cfg.get("music").and_then(Value::as_str).filter(|f| !f.is_empty()).map(|f| p(f));
    let mut mb = MenuBg { video: bg_video.clone(), video_audio: false, music: music.clone(), seconds: fond_s, lang, cache: cache_dir.clone() };
    if let Some(v) = &bg_video {
        let info = ffmpeg::probe(env.tools, v)?;
        mb.video_audio = info.has_audio && menu_cfg.get("background_video_audio").and_then(Value::as_bool).unwrap_or(false);
        mb.seconds = info.duration_s.max(1.0);
    } else if let Some(m) = &music {
        mb.seconds = ffmpeg::probe_duration(env.tools, m)?.max(1.0);
    }
    let animated = mb.animated();
    // fond propre a une page (si sa mise en page en definit un) : (fond anime/sonore, image de base)
    let tools_ = env.tools;
    let page_bg = |d: &PageDesign| -> Result<Option<(MenuBg, Option<PathBuf>)>> {
        if d.bg.is_default() { return Ok(None); }
        let (video, video_audio, base) = match &d.bg.visual {
            PageVisual::Project => (mb.video.clone(), mb.video_audio, custom_fond.clone()),
            PageVisual::Image(f) => (None, false, Some(p(f))),
            PageVisual::Video(f, a) => (Some(p(f)), *a, None),
        };
        let music = match &d.bg.music { PageMusic::Project => mb.music.clone(), PageMusic::Silent => None, PageMusic::File(f) => Some(p(f)) };
        let (mut video_audio, mut seconds) = (video_audio, fond_s);
        if let Some(v) = &video {
            let info = ffmpeg::probe(tools_, v)?;
            video_audio &= info.has_audio;
            seconds = info.duration_s.max(1.0);
        } else if let Some(m) = &music {
            seconds = ffmpeg::probe_duration(tools_, m)?.max(1.0);
        }
        Ok(Some((MenuBg { video, video_audio, music, seconds, lang, cache: cache_dir.clone() }, base)))
    };
    // « Image de la video » : chaque image utilisee est extraite une fois (1920 x 1080, recadree en 16/9) dans le dossier temporaire
    // (la cle tient compte du recadrage : une meme image peut servir recadree de plusieurs facons)
    let frame_key = |f: &crate::design::VideoFrame| -> Option<(usize, i64, [i64; 4])> {
        let c = f.crop.map_or([-1; 4], |c| c.map(|v| (v * 1e4).round() as i64));
        Some((f.video?, (f.at * 1000.0).round() as i64, c))
    };
    let mut frame_files: BTreeMap<(usize, i64, [i64; 4]), PathBuf> = BTreeMap::new();
    let mut frame_sizes: BTreeMap<usize, (u32, u32)> = BTreeMap::new();
    for it in pages.iter().chain(popup_pages.iter().copied()).flat_map(|d| d.items.iter()) {
        let Kind::Image { frame: Some(fr), .. } = &it.kind else { continue };
        let Some(key) = frame_key(fr) else { continue };
        let v = key.0;
        if v >= vids.len() || frame_files.contains_key(&key) { continue; }
        let src = p(&vfile(&vids[v])?);
        let dur = durations.get(v).copied().unwrap_or(0.0);
        // image entiere de la video (1920 de large, proportions de la video), puis la zone gardee
        let size = match frame_sizes.get(&v) {
            Some(s) => *s,
            None => {
                let s = crate::framesrc::full_frame_size(tools_, &src)?;
                frame_sizes.insert(v, s);
                s
            }
        };
        let f = tmp.0.join(format!("image_video_{}_{}_{}.png", v + 1, key.1, frame_files.len()));
        crate::framesrc::write_video_frame_png(tools_, &src, size, dur, fr, &f)?;
        frame_files.insert(key, f);
    }
    let sd = size.0 as f64 / 1920.0; // echelle des textes/images poses sur le fond (qui a la taille de la video)
    // (rang dans l'ordre de superposition, decor) : le rang sert a poser sur les boutons ce qui est au-dessus d'eux
    // dessin d'un texte ou d'une image a l'echelle `k`, a plat (sans la rotation de l'element : aussi pour l'interieur d'un bouton)
    let to_flat_decor = |it: &Item, k: f64| -> Option<Decor> {
        let (x, y, w, h) = it.scaled(k);
        match &it.kind {
            Kind::Text { text, size, color, align, font, deco, .. } => {
                let font = if font.is_empty() { String::new() } else { let c = p(font); if c.is_file() { c.to_string_lossy().into_owned() } else { font.clone() } };
                Some(Decor::Text { text: text.clone(), x, y, w, h, size: py_round(*size as f64 * k) as i32, color: *color, align: *align, font, deco: deco.scaled(k) })
            }
            Kind::Image { frame: Some(f), .. } => {
                let path = frame_files.get(&frame_key(f)?)?.clone();
                Some(Decor::Image { path, x, y, w, h })
            }
            Kind::Image { path, .. } => Some(Decor::Image { path: p(path), x, y, w, h }),
            Kind::Shape { shape, paint } => Some(Decor::Shape { shape: *shape, x, y, w, h, paint: paint.scaled(k) }),
            _ => None,
        }
    };
    let to_decor = |it: &Item, k: f64| -> Option<Decor> { to_flat_decor(it, k).map(|d| d.rotated(it.angle())) };
    // textes et images non cliquables (les cliquables sont des boutons), a l'echelle `k`
    let scale_decor = |d: &PageDesign, k: f64| -> Vec<(usize, Decor)> {
        d.items.iter().enumerate().filter(|(_, it)| it.link().is_none()).filter_map(|(rank, it)| to_decor(it, k).map(|x| (rank, x))).collect()
    };
    // `looping` : fond anime ou sonore (le menu tourne alors toujours en boucle)
    // clips de fond animes ou sonores (pour le resume de la construction)
    let anim_clips: std::cell::RefCell<BTreeSet<u32>> = Default::default();
    let add_menu_page = |files: &mut DiscWriter, buttons: &[MenuButton], pix: &[u64], ig_num: u32, pl_num: u32, bg_num: u32, bgscan: &ClipScan, label: &str, looping: bool, anim_fps: u32, auto_launch: bool| -> Result<MenuStats> {
        let pts = required_ics_pts(pix, (menu_size.0 as u64, menu_size.1 as u64), 42956, 9000);
        let clip = build_menu_clip(buttons, &MenuOptions { ics_pts: pts, video_size: menu_size, ui_model: 0, rgb_colors: 63, frame_rate_code: FRAME_RATES.iter().find(|r| r.0 == bgscan.fps).map_or(1, |r| r.2),
            anim_fps: if anim_fps == 0 { crate::design::DEFAULT_ANIM_FPS } else { anim_fps } as f64 }).map_err(Error::Format)?;
        if clip.m2ts.len() > 6 * 1024 * 1024 {
            return bad(trf!("{} too heavy ({} MB): reduce the number of items on the page ", label, format!("{:.1}", clip.m2ts.len() as f64 / 1e6)));
        }
        if looping { anim_clips.borrow_mut().insert(bg_num); }
        let stats = MenuStats { pts, bytes: clip.m2ts.len(), objects: clip.menu.ods.len(), palette: clip.menu.pds.entries.len() };
        files.insert(format!("STREAM/{ig_num:05}.m2ts"), clip.m2ts)?;
        files.insert(format!("CLIPINF/{ig_num:05}.clpi"), clip.clpi)?;
        files.insert(format!("PLAYLIST/{pl_num:05}.mpls"), make_playlist(&PlaylistParams {
            clip: format!("{bg_num:05}"), in_time: (bgscan.start90 / 2) as u32, out_time: (bgscan.end90 / 2) as u32,
            video: VideoStn { pid: bgscan.video.0, coding: bgscan.video.1, fmt_rate: bgscan.video_code },
            audio: bgscan.audio_codes.first().map(|&(pid, coding, fmt_rate)| AudioStn { pid, coding, fmt_rate, lang }),
            with_menu: true, menu_clip: format!("{ig_num:05}"), menu_in: (pts / 2) as u32, menu_out: (pts / 2 + 1501) as u32,
            // 2 = arret infini sur la derniere image : le menu ne redemarre pas ; un fond anime ou sonore tourne toujours en boucle
            still_mode: if boucle || looping || auto_launch { 0 } else { 2 },
            ..Default::default()
        }))?;
        Ok(stats)
    };

    // 2. fond de menu commun (clip image fixe, sans audio)
    let is_svg = |f: &Path| f.extension().and_then(|e| e.to_str()).map_or(false, |e| e.eq_ignore_ascii_case("svg") || e.eq_ignore_ascii_case("svgz"));
    let bg_png: PathBuf = match &custom_fond {
        // ffmpeg ne lit pas le SVG : le moteur de dessin le convertit
        Some(f) if is_svg(f) => {
            let png = tmp.0.join("fond_svg.png");
            std::fs::write(&png, crate::png::write_png(&env.renderer.compose_background(Some(f), size, &[]).map_err(Error::Format)?))?;
            png
        }
        Some(f) => f.clone(),
        None => {
            let f = tmp.0.join("fond.png");
            std::fs::write(&f, crate::png::write_png(&env.renderer.background(&title, size)))?;
            f
        }
    };
    (env.log)(tr("encoding menu background ..."));
    let fps = fps_str(first.fps)?;
    let bg_sc = menu_bg_clip(env, &mb, Some(&bg_png), None, &tmp.0, "fond", fond_s, size, fps, &still_opts, &mut files, n as u32)?;
    (env.progress)(0.9);


    let weight_note = |pix: &[u64], what: &str| -> Option<String> {
        let total: u64 = pix.iter().sum();
        (total > crate::style::DECODED_LIMIT).then(|| trf!("warning: {}: button images of {} MB, beyond the {} MB a player guarantees (lighten glows, enlargements, activated states or number of buttons)", what, format!("{:.1}", total as f64 / 1048576.0), format!("{:.0}", crate::style::DECODED_LIMIT as f64 / 1048576.0)))
    };

    // 5. une page de menu par page generique : titre n+1+k, playlist n+k, clip de menu 80002+k
    let mut next_pl = (n + np) as u32;
    let mut next_bg = (n + 1) as u32;
    let mut first_page: Option<MenuStats> = None;
    let mut page_idle: Vec<Option<(u32, Vec<Command>)>> = Vec::new();
    for (k, d) in pages.iter().enumerate() {
        let what = trf!("page {}{}", k + 1, if d.name.is_empty() { String::new() } else { format!(" ({})", d.name) });
        let origin = page_title(k);
        // vignettes : video depuis le debut ou depuis un repere, ou destination choisie ; retour selon la vignette
        let slot_spec = |it: &Item| -> Option<SlotSpec> {
            let Kind::Slot { video: Some(v), link, start, label, thumb_at, ret, .. } = &it.kind else { return None };
            let v = *v;
            let vj = vids.get(v)?;
            let back = match ret { SlotReturn::Origin => origin, SlotReturn::Home => 0, SlotReturn::Page(q) if *q < np => page_title(*q), SlotReturn::Page(_) => origin };
            let (go, commands) = match (link, start) {
                (Some(t), _) => goto(*t, back),
                (None, Some(t)) => (0, vec![set_ret(back), Command::new(MOVE_RI_INSN, 0, mark_index(v, *t)), Command::new(JUMP_TITLE_INSN, *pfm.get(&v)?, 0)]),
                (None, None) => (0, vec![set_ret(back), Command::new(JUMP_TITLE_INSN, v as u32 + 1, 0)]),
            };
            let label = if !label.is_empty() { label.clone() } else if let Some(t) = start { mmss(*t) } else { vtitle(vj) };
            let at = thumb_at.or(*start).or_else(|| vj.get("thumbnail_s").and_then(Value::as_f64));
            Some(SlotSpec { label, source: p(&vfile(vj).ok()?), at, duration: durations[v], commands, go })
        };
        let target = |a: NavAction, t: Option<Target>| -> (u32, Vec<Command>) {
            match a {
                NavAction::Prev => (page_title(k.saturating_sub(1)), vec![]),
                NavAction::Next => (page_title((k + 1).min(np - 1)), vec![]),
                NavAction::PlayAll => (0, vec![set_ret(origin), Command::new(JUMP_TITLE_INSN, play_all_title.unwrap_or(0), 0)]),
                NavAction::Goto => t.map(|t| goto(t, origin)).unwrap_or((page_title(home_idx), vec![])),
                // boutons du menu pop-up places sur une page du menu : rien a fermer / deja dans le menu
                NavAction::Close => (0, vec![Command::new(NOP_INSN, 0, 0)]),
                NavAction::MainMenu => (page_title(home_idx), vec![]),
            }
        };
        let benv = ButtonEnv {
            tools: env.tools, renderer: env.renderer, style: &designs.style, abs: &p, to_decor: &to_flat_decor, slot_spec: &slot_spec, s: sc_,
            plane: (menu_size.0, menu_size.1), langs: &lang_ids, sounds: &sound_ids,
        };
        let decor_r = scale_decor(d, sc_);
        let (buttons, pix, button_ids) = page_buttons(&benv, d, &decor_r, k, np, &target)?;
        if buttons.is_empty() { return bad(trf!("{}: no button (the player could not leave it)", what)); }
        if let Some(m) = weight_note(&pix, &what) { (env.log)(&m); }
        let decor: Vec<Decor> = scale_decor(d, sd).into_iter().map(|(_, d)| d).collect();
        let pbg = page_bg(d)?;
        let (bg_num, pscan, looping) = if let Some((pmb, pbase)) = &pbg {
            let num = next_bg;
            next_bg += 1;
            (num, own_background(env, pmb, pbase, size, &decor, &tmp.0, &format!("fond_page{k}.png"), fond_s, fps, &still_opts, &mut files, num)?, pmb.animated())
        } else if decor.is_empty() {
            (n as u32, bg_sc.clone(), animated)
        } else {
            let num = next_bg;
            next_bg += 1;
            (num, own_background(env, &mb, &custom_fond, size, &decor, &tmp.0, &format!("fond_page{k}.png"), fond_s, fps, &still_opts, &mut files, num)?, animated)
        };
        // lancement automatique : commandes du bouton choisi, executees au bout de N passages du fond (voir l'objet de la page)
        let idle = d.idle.and_then(|i| match button_ids.iter().position(|id| *id == i.item && i.item != 0) {
            Some(b) => {
                let cmds = if buttons[b].commands.is_empty() { vec![Command::new(JUMP_TITLE_INSN, buttons[b].title, 0)] } else { buttons[b].commands.clone() };
                let dur = pscan.end90.saturating_sub(pscan.start90).max(1);
                let loops = ((i.seconds as u64 * 90_000 + dur - 1) / dur).clamp(1, 1_000_000) as u32;
                (env.log)(&trf!("{}: automatic launch after {} s ({} passes of the background, {} s each)", what, i.seconds, loops, format!("{:.1}", dur as f64 / 90_000.0)));
                Some((loops, cmds))
            }
            None => { (env.log)(&trf!("warning: {}: the item chosen for automatic launch is not a button of the disc (ignored)", what)); None }
        });
        let res = add_menu_page(&mut files, &buttons, &pix, 80002 + k as u32, (n + k) as u32, bg_num, &pscan, &what, looping, d.anim_fps, idle.is_some())?;
        page_idle.push(idle);
        if k == 0 { first_page = Some(res); }
    }
    // 5 bis. menu pop-up de chaque video : un clip IG (ui_model 1, toutes les pages du pop-up dans un seul ICS) declare dans un
    //    SubPath de la playlist de la video, comme le disque de reference. Le film continue sous le menu.
    let mut popup_clips: BTreeMap<usize, (u32, u64)> = BTreeMap::new();
    let popup_off = Command::new(crate::mobj::POPUP_OFF_INSN, 0, 0);
    for v in 0..n {
        let Some(pp) = designs.popup_for(v) else { continue };
        let npp = pp.pages.len();
        let menu_cmd = match pp.menu_return {
            crate::design::PopupReturn::Home => Command::new(JUMP_TITLE_INSN, page_title(home_idx), 0),
            crate::design::PopupReturn::Origin => Command::new(JUMP_TITLE_REG_INSN, R_RETURN, 0),
        };
        let page_cmd = |q: usize| crate::mobj::set_button_page(q.min(npp - 1) as u8, None);
        let sc = &scans[v];
        if (sc.width, sc.height) != menu_size {
            (env.log)(&trf!("warning: video {} is {}x{}, the menus are {}x{}: no pop-up menu for this video", v + 1, sc.width, sc.height, menu_size.0, menu_size.1));
            continue;
        }
        let what_v = trf!("pop-up menu of video {}", v + 1);
        // pistes audio de la video, par langue (bouton « langue audio » : effet immediat)
        let audio_ids: Vec<u32> = audio_plan.as_ref().and_then(|pl| pl.videos.get(v)).map(|va| va.ids.clone()).unwrap_or_default();
        let mut all_buttons: Vec<Vec<MenuButton>> = Vec::new();
        let mut all_pix: Vec<u64> = Vec::new();
        for (k, model) in pp.pages.iter().enumerate() {
            // le modele repris pour cette video : vignettes de chapitre -> chapitre de ce rang (absente au-dela)
            let mut d = model.clone();
            let mut slot_marks: BTreeMap<u32, u32> = BTreeMap::new();
            for i in 0..d.items.len() { d.ensure_id(i); }
            let chapters = &video_chapters[v];
            d.items.retain_mut(|it| {
                let id = it.id;
                let Kind::Slot { video, start, chapter, label, .. } = &mut it.kind else { return true };
                let (t, name, mark) = match *chapter {
                    None => (None, vtitle(&vids[v]), 0),
                    Some(r) => match chapters.get((r as usize).wrapping_sub(1)) {
                        Some(c) => (Some(c.t_rel), c.name.clone(), marks[v].iter().position(|&m| m == c.mark45).unwrap_or(0) as u32),
                        None => return false,
                    },
                };
                *video = Some(v);
                *start = t;
                *chapter = None;
                if label.is_empty() { *label = name; }
                slot_marks.insert(id, mark);
                true
            });
            let slot_spec = |it: &Item| -> Option<SlotSpec> {
                let Kind::Slot { video: Some(v), start, label, thumb_at, .. } = &it.kind else { return None };
                let vj = vids.get(*v)?;
                let mark = *slot_marks.get(&it.id)?;
                let at = thumb_at.or(*start).or_else(|| vj.get("thumbnail_s").and_then(Value::as_f64));
                Some(SlotSpec { label: label.clone(), source: p(&vfile(vj).ok()?), at, duration: durations[*v], commands: vec![popup_off, Command::new(crate::mobj::LINK_MK_INSN, mark, 0)], go: 0 })
            };
            let nop = || vec![Command::new(NOP_INSN, 0, 0)];
            let target = |a: NavAction, t: Option<Target>| -> (u32, Vec<Command>) {
                let cmds = match a {
                    NavAction::Prev => vec![page_cmd(k.saturating_sub(1))],
                    NavAction::Next => vec![page_cmd(k + 1)],
                    NavAction::PlayAll => vec![Command::new(JUMP_TITLE_INSN, play_all_title.unwrap_or(0), 0)],
                    NavAction::Close => vec![popup_off],
                    NavAction::MainMenu => vec![menu_cmd],
                    NavAction::Goto => match t {
                        None => nop(),
                        Some(Target::Main(q)) => vec![page_cmd(q)],
                        // autre video : la fin de celle-ci revient la ou revenait la video en cours (R_RETURN inchange)
                        Some(Target::Video(w)) => vec![Command::new(JUMP_TITLE_INSN, w as u32 + 1, 0)],
                        Some(Target::Stay(e)) => e.map_or_else(nop, |q| vec![page_cmd(q)]),
                        Some(Target::Audio(id, e)) => {
                            let mut c = Vec::new();
                            if audio_plan.as_ref().is_some_and(|pl| pl.slots.contains(&id)) { c.push(Command::new(MOVE_RI_INSN, R_AUDIO, id)); }
                            if let Some(track) = audio_ids.iter().position(|x| *x == id) { c.push(crate::mobj::set_audio_stream(track)); }
                            match e { Some(q) => c.push(page_cmd(q)), None => if c.is_empty() { c = nop(); } }
                            c
                        }
                    },
                };
                (0, cmds)
            };
            let benv = ButtonEnv {
                tools: env.tools, renderer: env.renderer, style: &designs.style, abs: &p, to_decor: &to_flat_decor, slot_spec: &slot_spec, s: sc_,
                plane: (menu_size.0, menu_size.1), langs: &lang_ids, sounds: &sound_ids,
            };
            let decor_r = scale_decor(&d, sc_);
            let (mut buttons, mut pix, button_ids) = page_buttons(&benv, &d, &decor_r, k, npp, &target)?;
            if buttons.is_empty() { return bad(trf!("{}, page {}: no button", what_v, k + 1)); }
            // pas de fond sous le menu : le decor place sous un bouton est pose dans ses images, le reste devient des boutons
            // inertes (jamais selectionnes)
            for (b, id) in buttons.iter_mut().zip(&button_ids) {
                let Some(idx) = d.item_by_id(*id) else { continue };
                let rect = (b.x, b.y, b.width(), b.height());
                let below: Vec<Decor> = decor_r.iter().filter(|(r, dd)| *r < idx && dd.intersects(rect)).map(|(_, dd)| dd.shifted(-b.x, -b.y)).collect();
                if below.is_empty() { continue; }
                let layer = env.renderer.compose_layer((rect.2 as u32, rect.3 as u32), &below).map_err(Error::Format)?;
                underlay(b, &layer);
            }
            if !decor_r.is_empty() {
                let all: Vec<Decor> = decor_r.iter().map(|(_, dd)| dd.clone()).collect();
                let layer = env.renderer.compose_layer(menu_size, &all).map_err(Error::Format)?;
                let rects: Vec<(i32, i32, i32, i32)> = buttons.iter().map(|b| (b.x, b.y, b.width(), b.height())).collect();
                for (x, y, im) in decor_pieces(&layer, &rects) {
                    pix.push(im.width as u64 * im.height as u64);
                    let mut b = MenuButton::new("", 0, x, y, vec![Arc::new(im)]);
                    b.inert = true;
                    b.commands = nop();
                    buttons.push(b);
                }
            }
            if !buttons.iter().any(|b| !b.inert) { return bad(trf!("{}, page {}: no button", what_v, k + 1)); }
            all_pix.extend(pix);
            all_buttons.push(buttons);
        }
        if let Some(m) = weight_note(&all_pix, &what_v) { (env.log)(&m); }
        let pts = required_ics_pts(&all_pix, (menu_size.0 as u64, menu_size.1 as u64), 42956, 9000);
        let refs: Vec<&[MenuButton]> = all_buttons.iter().map(Vec::as_slice).collect();
        let anim_fps = pp.pages.first().map_or(0, |d| d.anim_fps);
        let clip = crate::menu::build_menu_pages_clip(&refs, &MenuOptions {
            ics_pts: pts, video_size: menu_size, ui_model: 1, rgb_colors: 63, frame_rate_code: FRAME_RATES.iter().find(|r| r.0 == sc.fps).map_or(1, |r| r.2),
            anim_fps: if anim_fps == 0 { crate::design::DEFAULT_ANIM_FPS } else { anim_fps } as f64,
        }, pp.timeout_s.map_or(0, |s| s * 90_000)).map_err(Error::Format)?;
        if clip.m2ts.len() > 6 * 1024 * 1024 {
            return bad(trf!("{} too heavy ({} MB): reduce the number of items", what_v, format!("{:.1}", clip.m2ts.len() as f64 / 1e6)));
        }
        let num = POPUP_CLIP_BASE + v as u32;
        (env.log)(&trf!("{}: {} page(s), {} KB", what_v, npp, format!("{:.0}", clip.m2ts.len() as f64 / 1024.0)));
        files.insert(format!("STREAM/{num:05}.m2ts"), clip.m2ts)?;
        files.insert(format!("CLIPINF/{num:05}.clpi"), clip.clpi)?;
        popup_clips.insert(v, (num, pts));
    }
    let first_page = first_page.expect("au moins une page");
    (env.progress)(0.95);

    // 6. playlists des videos (avec leurs reperes), « Tout lire », sequence d'ouverture, navigation
    let mut video_params = Vec::new();
    for (i, sc) in scans.iter().enumerate() {
        if sc.audio_codes.is_empty() { return bad(trf!("video {} has no usable audio track", i + 1)); }
        let stns: Vec<AudioStn> = sc.audio_codes.iter().enumerate().map(|(k, &(pid, coding, fmt_rate))| {
            AudioStn { pid, coding, fmt_rate, lang: audio_langs[i].get(k).or(audio_langs[i].last()).copied().unwrap_or(lang) }
        }).collect();
        let pp = PlaylistParams {
            clip: format!("{i:05}"), in_time: (sc.start90 / 2) as u32, out_time: (sc.end90 / 2) as u32,
            video: VideoStn { pid: sc.video.0, coding: sc.video.1, fmt_rate: sc.video_code },
            audio: Some(stns[0]), more_audio: stns[1..].to_vec(),
            with_menu: false, pg: pg_info[i].clone(), marks: if marks[i].is_empty() { None } else { Some(marks[i].clone()) },
            ..Default::default()
        };
        // menu pop-up de la video : SubPath de type 3 et entree IG dans la table des flux
        let pp = match popup_clips.get(&i) {
            Some(&(num, pts)) => PlaylistParams { with_menu: true, menu_clip: format!("{num:05}"), menu_in: (pts / 2) as u32, menu_out: (pts / 2 + 1501) as u32, ig_lang: lang, ..pp },
            None => pp,
        };
        files.insert(format!("PLAYLIST/{i:05}.mpls"), make_playlist(&pp))?;
        video_params.push(pp);
    }
    let play_all_pl = if play_all_title.is_some() {
        let pl = next_pl;
        next_pl += 1;
        files.insert(format!("PLAYLIST/{pl:05}.mpls"), make_playlist_multi(&video_params))?;
        Some(pl)
    } else {
        None
    };
    // sequence d'ouverture : une video jouee a l'insertion du disque, avant l'accueil
    let intro_pl = match menu_cfg.get("intro").and_then(Value::as_str).filter(|f| !f.is_empty()) {
        None => None,
        Some(f) => {
            let src = p(f);
            (env.log)(&trf!("opening sequence {} ...", f));
            let info = ffmpeg::probe(env.tools, &src)?;
            let cache_file = match &cache_dir { Some(d) => Some(d.join(format!("{}.m2ts", cache_key(&src, lang, &eopts, &info)?))), None => None };
            let clip = cached_clip(&files, cache_file, |f| {
                crate::film::make_film_file(env.tools, &src, &[lang], &[], &eopts, None, &mut |_| {}, env.cancel, f).map(|_| ())
            })?;
            let num = next_bg;
            next_bg += 1;
            let sc = add_clip(&mut files, num, &clip, &[lang], &[])?;
            let (pid_a, type_a, code_a) = *sc.audio_codes.first().ok_or_else(|| Error::Format(tr("opening sequence without audio").into()))?;
            let pl = next_pl;
            next_pl += 1;
            files.insert(format!("PLAYLIST/{pl:05}.mpls"), make_playlist(&PlaylistParams {
                clip: format!("{num:05}"), in_time: (sc.start90 / 2) as u32, out_time: (sc.end90 / 2) as u32,
                video: VideoStn { pid: sc.video.0, coding: sc.video.1, fmt_rate: sc.video_code },
                audio: Some(AudioStn { pid: pid_a, coding: type_a, fmt_rate: code_a, lang }), with_menu: false, ..Default::default()
            }))?;
            Some(pl)
        }
    };
    let _ = (next_pl, next_bg);
    let anim = anim_clips.borrow().clone();
    if !anim.is_empty() {
        let bytes: u64 = anim.iter().filter_map(|num| files.stream_len(&format!("STREAM/{num:05}.m2ts"))).sum();
        (env.log)(&trf!("animated or sound menu backgrounds: {} clip(s), {} MB in total", anim.len(), format!("{:.0}", bytes as f64 / 1e6)));
    }
    let jump_back = Command::new(JUMP_TITLE_REG_INSN, R_RETURN, 0);
    // debut d'une video : piste audio de la langue retenue par un bouton (R_AUDIO), si cette video en a une ; sinon le lecteur
    // garde son choix habituel. Chaque video ayant ses propres langues, le numero d'une langue peut differer d'une video a l'autre.
    let audio_select = |v: usize| -> Vec<Command> {
        let Some(ids) = audio_plan.as_ref().and_then(|pl| pl.videos.get(v)).map(|va| &va.ids).filter(|ids| ids.len() > 1) else { return vec![] };
        ids.iter().enumerate().flat_map(|(k, id)| [Command::new(crate::mobj::CMP_EQ_RI_INSN, R_AUDIO, *id), crate::mobj::set_audio_stream(k)]).collect()
    };
    let with_audio = |v: usize, cmds: Vec<Command>| -> Vec<Command> { audio_select(v).into_iter().chain(cmds).collect() };
    let mut objs = vec![MovieObject::new(vec![Command::new(JUMP_TITLE_INSN, page_title(home_idx), 0)])]; // 0 : Top Menu -> accueil
    for v in 0..n {
        objs.push(MovieObject::new(with_audio(v, vec![Command::new(PLAY_PL_INSN, v as u32, 0), jump_back])));
    }
    for k in 0..np {
        objs.push(MovieObject::new(match page_idle.get(k).and_then(|x| x.as_ref()) {
            None => vec![
                Command::new(PLAY_PL_INSN, (n + k) as u32, 0), Command::new(NOP_INSN, 0, 0), Command::new(NOP_INSN, 0, 0), Command::new(NOP_INSN, 0, 0),
                Command::new(GOTO_INSN, 0, 0),
            ],
            // page a lancement automatique : compteur remis a zero a l'arrivee, +1 a chaque passage du fond ; tant qu'il est sous la
            // limite on rejoue le fond, sinon on execute les commandes du bouton choisi
            Some((loops, cmds)) => {
                let mut c = vec![
                    Command::new(MOVE_RI_INSN, R_IDLE, 0),
                    Command::new(PLAY_PL_INSN, (n + k) as u32, 0), Command::new(NOP_INSN, 0, 0), Command::new(NOP_INSN, 0, 0), Command::new(NOP_INSN, 0, 0),
                    Command::new(ADD_RI_INSN, R_IDLE, 1),
                    Command::new(CMP_LT_RI_INSN, R_IDLE, *loops),
                    Command::new(GOTO_INSN, 1, 0),
                ];
                c.extend(cmds.iter().cloned());
                c.push(Command::new(GOTO_INSN, 1, 0));
                c
            }
        }));
    }
    for &v in pfm.keys() {
        objs.push(MovieObject::new(with_audio(v, vec![
            Command::new(MOVE_RR_INSN, 10, 0), Command::new(MOVE_RI_INSN, 0, 0), Command::new(PLAY_PL_PM_INSN, v as u32, 10), jump_back,
        ])));
    }
    if let Some(pl) = play_all_pl {
        // « Tout lire » : la langue est choisie d'apres les pistes de la premiere video
        objs.push(MovieObject::new(with_audio(0, vec![Command::new(PLAY_PL_INSN, pl, 0), jump_back])));
    }
    if objs.len() != total_titles as usize + 1 { return bad(tr("navigation objects: unexpected numbering")); }
    let fp = match intro_pl {
        Some(pl) => {
            objs.push(MovieObject::new(vec![Command::new(PLAY_PL_INSN, pl, 0), Command::new(JUMP_TITLE_INSN, 0, 0)]));
            (objs.len() - 1) as u16
        }
        None => 0,
    };
    files.insert("MovieObject.bdmv".into(), MovieObjectBdmv { version: "0100".into(), objects: objs }.pack())?;
    let title_objs: Vec<u16> = (1..=total_titles as u16).collect();
    files.insert("index.bdmv".into(), make_index(fp, 0, &title_objs, b"bdauthor"))?;
    // sons des menus (AUXDATA/sound.bdmv)
    if !sound_ids.is_empty() {
        let mut by_id: Vec<(&String, u8)> = sound_ids.iter().map(|(f, k)| (f, *k)).collect();
        by_id.sort_by_key(|x| x.1);
        let mut sounds = Vec::new();
        for (f, _) in by_id {
            let path = p(f);
            if !path.is_file() { return bad(trf!("menu sound not found: {}", f)); }
            sounds.push(ffmpeg::decode_menu_sound(env.tools, &path)?);
        }
        let data = crate::sound::make_sound_bdmv(&sounds);
        (env.log)(&trf!("menu sounds: {} sound(s), {} s in total, {} KB", sounds.len(), format!("{:.1}", sounds.iter().map(|s| s.seconds()).sum::<f64>()), format!("{:.0}", data.len() as f64 / 1024.0)));
        files.insert("AUXDATA/sound.bdmv".into(), data)?;
    }

    let total_stream_bytes = files.total_stream_bytes() as usize;
    files.finish()?;
    let report = check_bdmv(&out_dir.join("BDMV"));
    (env.progress)(1.0);
    Ok(BuildInfo {
        videos: n, main_pages: np,
        chapters: marks.iter().enumerate().filter(|(_, m)| m.len() > 1).map(|(i, m)| (i + 1, m.len())).collect(),
        format: fmt, menu_size, ics_pts_s: first_page.pts as f64 / 90000.0, menu_bytes: first_page.bytes,
        menu_objects: first_page.objects, palette_entries: first_page.palette,
        total_stream_bytes,
        durations_s: scans.iter().map(|sc| ((sc.end90 - sc.start90) as f64 / 90000.0 * 100.0).round() / 100.0).collect(),
        report,
    })
}
