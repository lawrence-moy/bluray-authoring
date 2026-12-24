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
use crate::design::{Align, Designs, Kind, NavAction, Target};
use crate::disc::DiscWriter;
use crate::ffmpeg::{Error, Tools};
use crate::m2ts::Source;
use crate::ig::py_round;
use crate::json::Value;
use crate::palette::RgbaImage;
use crate::tsclip::{clip_clpi, py_floordiv, scan_source, ClipScan};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

mod background;
mod buttons;
mod navigation;
mod pages;
mod settings;
mod videos;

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

/// « m:ss »
fn mmss(t: f64) -> String {
    let s = t.round().max(0.0) as i64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Marge (90 kHz) du calage d'un repere : une image d'acces placee a l'instant du chapitre compte meme si son horodatage
/// arrondi depasse d'un tic (cadences comme 24000/1001 : instants non entiers en 90 kHz).
const SNAP_TOL: i64 = 45;

/// Repere (45 kHz) d'un instant `t` (secondes depuis le debut) d'une video : debut exact pour 0, sinon image d'acces qui precede.
fn snap_mark(sc: &ClipScan, t: f64) -> u32 {
    if t <= 0.0 {
        return (sc.start90 / 2) as u32;
    }
    let target = sc.start90 as i64 + py_round(t * 90000.0) as i64;
    let best = sc.eps.iter().map(|e| e.0).filter(|&p| p as i64 <= target + SNAP_TOL).max().or_else(|| sc.eps.iter().map(|e| e.0).min()).unwrap_or(sc.start90);
    (best / 2) as u32
}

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

fn fnv1a(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3))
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

/// Dossier temporaire de la construction, efface a la fin (reussie ou non).
struct TmpDir(PathBuf);
impl TmpDir {
    fn new() -> Result<TmpDir> {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let t = TmpDir(std::env::temp_dir().join(format!("bdauthor_build_{}_{nanos}", std::process::id())));
        std::fs::create_dir_all(&t.0)?;
        Ok(t)
    }
}
impl Drop for TmpDir {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}

/// Construit le disque du projet `project_path` dans `out_dir`. Chaque etape est dans son module : reglages et pistes
/// (`settings`), videos (`videos`), pages de menu et pop-up (`pages`), playlists et navigation (`navigation`).
pub fn build_project(project_path: &Path, out_dir: &Path, env: &mut BuildEnv) -> Result<BuildInfo> {
    let job = settings::Settings::read(project_path)?;
    let n = job.vids.len();
    // pages du menu verifiees avant tout encodage (sauf les instants des chapitres, compares plus tard a la duree reelle des videos)
    job.check_layout(env)?;
    let tmp = TmpDir::new()?;
    // les clips sont ecrits au fur et a mesure (voir `DiscWriter`) : ni les videos ni les fonds ne sont gardes en memoire
    let mut files = DiscWriter::new(out_dir)?;
    let tracks = settings::Tracks::read(&job, env)?;

    // 1. videos
    let rates = videos::choose_rates(&job, &tracks, env)?;
    let videos = videos::encode_videos(&job, &tracks, &rates, &tmp.0, &mut files, env)?;
    (env.progress)(0.86);

    // 2 a 4. pages du menu, reperes de chapitre, numeros de titre
    let menus = pages::Menus::read(&job, &videos, env)?;
    let titles = pages::Titles::assign(&menus, &videos)?;
    let np = titles.pages;

    // 5. menus : fond commun, une page de menu par page de la mise en page, menus pop-up des videos
    let look = pages::Look::new(&job, &tracks, &videos, &menus, &titles, &tmp.0, env)?;
    let mut next = pages::Numbers { playlist: (n + np) as u32, background: (n + 1) as u32 };
    let main = pages::main_pages(&look, &mut next, &mut files, env)?;
    let popups = pages::popups(&look, &mut files, env)?;
    (env.progress)(0.95);

    // 6. playlists, objets de navigation, sons
    navigation::write(&look, &main, &popups, &mut next, &mut files, env)?;

    let total_stream_bytes = files.total_stream_bytes() as usize;
    files.finish()?;
    let report = check_bdmv(&out_dir.join("BDMV"));
    (env.progress)(1.0);
    let first = &videos.scans[0];
    Ok(BuildInfo {
        videos: n, main_pages: np,
        chapters: titles.marks.iter().enumerate().filter(|(_, m)| m.len() > 1).map(|(i, m)| (i + 1, m.len())).collect(),
        format: (first.width, first.height, first.fps), menu_size: look.menu_size,
        ics_pts_s: main.first.pts as f64 / 90000.0, menu_bytes: main.first.bytes,
        menu_objects: main.first.objects, palette_entries: main.first.palette,
        total_stream_bytes,
        durations_s: videos.scans.iter().map(|sc| ((sc.end90 - sc.start90) as f64 / 90000.0 * 100.0).round() / 100.0).collect(),
        report,
    })
}
