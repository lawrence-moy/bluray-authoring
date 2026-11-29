//! Onglet « Jaquette » : feuille a deplier du boitier (dos, tranche, face) et etiquette de disque ; edition a la souris,
//! annuler / refaire, champs automatiques et export PDF en arriere-plan.
use crate::i18n::{tr, trf};
use crate::App;
use bdauthor_core::barcode::{self, BarcodeKind};
use bdauthor_core::cover::{CaseKind, ChapterField, ChapterTable, InfoField, InfoTable, LineArrow, LineStyle, ShapeKind, VAlign, layer_state, layers_or_default, normalize_layers, Cover, CoverItem, CoverKind, CoverLayer, DiscLabel, SheetDoc, FIELDS, FORMATS};
use bdauthor_core::design::Align;
use bdauthor_core::editor::ItemAlign;
use bdauthor_core::icc::{ColorOut, Intent, Proof};
use eframe::egui::{self, pos2, vec2, Color32, CursorIcon, Key, Rect, Sense, Stroke};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};

/// Resolution (dpi) de l'apercu a l'ecran.
const PREVIEW_DPI: u32 = 96;

/// Rendu de la zone visible a fort zoom dans un thread a part (l'interface ne gele pas) : seule la demande la plus recente est traitee.
struct SheetJob { key: (u64, u32, Option<(i32, i32, i32, i32)>), layout: bdauthor_core::cover::CoverLayout, ctx: egui::Context }
struct SheetDone { key: (u64, u32, Option<(i32, i32, i32, i32)>), img: Option<(bdauthor_core::palette::RgbaImage, (i32, i32))> }
struct SheetWorker { tx: std::sync::Mutex<std::sync::mpsc::Sender<SheetJob>>, rx: std::sync::Mutex<std::sync::mpsc::Receiver<SheetDone>>, last: std::sync::Mutex<Option<(u64, u32, Option<(i32, i32, i32, i32)>)>> }
fn sheet_worker() -> &'static SheetWorker {
    static W: std::sync::OnceLock<SheetWorker> = std::sync::OnceLock::new();
    W.get_or_init(|| {
        let (tx, jobs) = std::sync::mpsc::channel::<SheetJob>();
        let (done_tx, rx) = std::sync::mpsc::channel::<SheetDone>();
        std::thread::spawn(move || {
            let renderer = bdauthor_render::FontRenderer::new().ok();
            while let Ok(mut job) = jobs.recv() {
                while let Ok(newer) = jobs.try_recv() { job = newer; }
                let img = renderer.as_ref().and_then(|r| r.render_layout_region(job.layout, job.key.1, job.key.2).ok());
                let _ = done_tx.send(SheetDone { key: job.key, img });
                job.ctx.request_repaint();
            }
        });
        SheetWorker { tx: std::sync::Mutex::new(tx), rx: std::sync::Mutex::new(rx), last: std::sync::Mutex::new(None) }
    })
}
/// Taille minimale d'un element (mm) et rayon (pixels) de saisie d'une poignee.
const MIN_MM: f64 = 2.0;
/// taille des icones des listes (comme l'editeur de menu)
const ICON: f32 = 17.0;
fn ico(s: &str) -> egui::RichText { egui::RichText::new(s).size(ICON) }
const HANDLE_PX: f32 = 9.0;
/// Longueur minimale (pixels) d'un cote pour que sa poignee du milieu soit proposee (sinon elle gene les poignees de coin).
const EDGE_HANDLE_MIN: f32 = 40.0;
/// Distance (points ecran) entre le bord du cadre et la poignee de rotation
const ROTATE_HANDLE_PX: f32 = 24.0;

/// Angle effectif d'un element (0 pour une ligne, qui ne tourne pas).
fn item_angle(it: &CoverItem) -> f64 { if it.line_ends().is_some() { 0.0 } else { bdauthor_core::rotate::norm(it.rot) } }

/// Rectangle (mm) qui englobe l'element une fois tourne.
fn item_bbox(it: &CoverItem) -> (f64, f64, f64, f64) { bdauthor_core::rotate::bbox((it.x, it.y, it.w, it.h), item_angle(it)) }
/// Epaisseur des regles (pixels) : largeur de celle de gauche, hauteur de celle du haut.
const RULER_W: f32 = 30.0;
const RULER_H: f32 = 18.0;
/// Graduations (pas des chiffres, pas des petits traits) en mm et en pouces.
const MM_STEPS: [(f64, f64); 8] = [(1.0, 0.2), (2.0, 0.5), (5.0, 1.0), (10.0, 2.0), (20.0, 5.0), (50.0, 10.0), (100.0, 20.0), (200.0, 50.0)];
const INCH_STEPS: [(f64, f64); 7] = [(0.25, 0.0625), (0.5, 0.125), (1.0, 0.25), (2.0, 0.5), (5.0, 1.0), (10.0, 2.0), (20.0, 5.0)];

fn ruler_text(v: f64, inch: bool) -> String {
    if (v - v.round()).abs() < 1e-6 { return format!("{}", v.round() as i64); }
    if inch { format!("{v:.3}").trim_end_matches('0').to_string() } else { format!("{v:.1}") }
}

/// Regle graduee : `horizontal` (en haut) ou verticale (a gauche) ; `origin` : position ecran du zero, `ppmm` : points par mm,
/// `cursor` : position du pointeur, `band` : etendue de l'element selectionne.
fn draw_ruler(p: &egui::Painter, area: Rect, horizontal: bool, origin: f32, ppmm: f32, inch: bool, cursor: Option<f32>, band: Option<(f32, f32)>) {
    let p = p.with_clip_rect(area);
    p.rect_filled(area, 0.0, Color32::from_gray(38));
    let unit_px = if inch { ppmm * 25.4 } else { ppmm };
    let steps: &[(f64, f64)] = if inch { &INCH_STEPS } else { &MM_STEPS };
    let (major, minor) = *steps.iter().find(|s| s.0 as f32 * unit_px >= 56.0).unwrap_or(steps.last().unwrap());
    let (lo, hi) = if horizontal { (area.min.x, area.max.x) } else { (area.min.y, area.max.y) };
    if let Some((a, b)) = band {
        let (a, b) = (a.min(b).max(lo), a.max(b).min(hi));
        if b > a {
            let r = if horizontal { Rect::from_min_max(pos2(a, area.min.y), pos2(b, area.max.y)) } else { Rect::from_min_max(pos2(area.min.x, a), pos2(area.max.x, b)) };
            p.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(120, 190, 255, 70));
        }
    }
    let thick = if horizontal { area.height() } else { area.width() };
    let n0 = (((lo - origin) / unit_px) as f64 / minor).floor() as i64;
    let n1 = (((hi - origin) / unit_px) as f64 / minor).ceil() as i64;
    if n1 - n0 < 4000 {
        let col = Color32::from_gray(170);
        let font = egui::FontId::proportional(9.0);
        for n in n0..=n1 {
            let v = n as f64 * minor;
            let pos = origin + v as f32 * unit_px;
            if pos < lo || pos > hi { continue; }
            let is_major = ((v / major).round() * major - v).abs() < minor * 0.01;
            let len = thick * if is_major { 0.75 } else { 0.35 };
            let stroke = Stroke::new(1.0_f32, col);
            if horizontal {
                p.line_segment([pos2(pos, area.max.y), pos2(pos, area.max.y - len)], stroke);
                if is_major { p.text(pos2(pos + 2.0, area.min.y), egui::Align2::LEFT_TOP, ruler_text(v, inch), font.clone(), col); }
            } else {
                p.line_segment([pos2(area.max.x, pos), pos2(area.max.x - len, pos)], stroke);
                if is_major { p.text(pos2(area.min.x + 1.0, pos + 1.0), egui::Align2::LEFT_TOP, ruler_text(v, inch), font.clone(), col); }
            }
        }
    }
    if let Some(c) = cursor.filter(|c| *c >= lo && *c <= hi) {
        let stroke = Stroke::new(1.5_f32, Color32::from_rgb(255, 120, 90));
        if horizontal { p.line_segment([pos2(c, area.min.y), pos2(c, area.max.y)], stroke); } else { p.line_segment([pos2(area.min.x, c), pos2(area.max.x, c)], stroke); }
    }
    let edge = Stroke::new(1.0_f32, Color32::from_gray(90));
    if horizontal { p.line_segment([area.left_bottom(), area.right_bottom()], edge); } else { p.line_segment([area.right_top(), area.right_bottom()], edge); }
}

/// Deplacement ou redimensionnement a la souris en cours : `handle` 0 = deplacer, 1..4 = coins haut gauche, haut droit, bas gauche, bas droit, 5 et 6 = bouts d'une ligne, 7..10 = bords gauche, droit, haut, bas (un seul axe), 11 = rotation.
/// Les coins et les bords sont ceux du cadre a plat de l'element (tournes avec lui).
#[derive(Clone)]
pub(crate) struct CoverDrag {
    item: usize,
    handle: u8,
    orig: (f64, f64, f64, f64),
    /// angle de l'element au debut du glissement
    rot0: f64,
    start: (f64, f64),
    /// deplacement d'un groupe : tous les elements deplaces avec leur rectangle d'origine
    group: Vec<(usize, (f64, f64, f64, f64))>,
    /// ligne : extremite qui reste fixe pendant qu'on deplace l'autre (poignees 5 et 6)
    fixed: (f64, f64),
}

/// Distance (points ecran) d'un point `p` au segment [a, b].
fn seg_dist(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = b - a;
    let l2 = ab.length_sq();
    let t = if l2 > 0.0 { ((p - a).dot(ab) / l2).clamp(0.0, 1.0) } else { 0.0 };
    p.distance(a + ab * t)
}

/// Texte edite directement sur l'apercu de la feuille : document, element, curseur et autre bout de la selection (rangs de
/// caracteres du texte saisi), glisser de selection en cours, abscisse visee par Haut / Bas.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct SheetTextEdit {
    page: u8,
    item: usize,
    caret: usize,
    anchor: usize,
    dragging: bool,
    goal: Option<f32>,
    /// l'apercu avait le focus clavier a l'image precedente (Ctrl+Z / Ctrl+Y y annulent et retablissent)
    focused: bool,
}

impl SheetTextEdit {
    fn sel(&self) -> std::ops::Range<usize> { self.caret.min(self.anchor)..self.caret.max(self.anchor) }
}

/// Curseur sur la feuille pour une position du texte saisi : ligne, abscisse le long de la ligne (texte a plat, pixels de
/// l'apercu), haut et bas du trait (mm depuis le coin de la feuille rognee).
#[derive(Clone, Copy, Debug)]
struct SheetCaret {
    line: usize,
    along: f32,
    top: (f64, f64),
    bot: (f64, f64),
}

/// Positions du curseur d'un texte edite sur la feuille, pour chaque position 0..=n du texte saisi (`None` a l'interieur d'un
/// champ `{...}`, qui se deplace et s'efface d'un bloc).
#[derive(Default)]
struct SheetTextGeom {
    carets: Vec<Option<SheetCaret>>,
}

impl SheetTextGeom {
    fn valid(&self, r: usize) -> bool { self.carets.get(r).is_none_or(|c| c.is_some()) }
    fn prev(&self, r: usize) -> usize { (0..r).rev().find(|&q| self.valid(q)).unwrap_or(0) }
    fn next(&self, r: usize, n: usize) -> usize { (r + 1..=n).find(|&q| self.valid(q)).unwrap_or(n) }
    /// Position la plus proche du point ecran `p`.
    fn hit(&self, p: egui::Pos2, to_screen: &dyn Fn(f64, f64) -> egui::Pos2) -> Option<usize> {
        self.carets.iter().enumerate().filter_map(|(r, c)| c.map(|c| (r, seg_dist(p, to_screen(c.top.0, c.top.1), to_screen(c.bot.0, c.bot.1)))))
            .min_by(|a, b| a.1.total_cmp(&b.1)).map(|e| e.0)
    }
}

/// Mot (lettres et chiffres) autour de la position `r` du texte : (debut, fin) en rangs de caracteres.
fn word_around(text: &str, r: usize) -> (usize, usize) {
    let c: Vec<char> = text.chars().collect();
    let is_w = |i: usize| c.get(i).is_some_and(|ch| ch.is_alphanumeric() || *ch == '_' || *ch == '\'');
    let (mut a, mut b) = (r.min(c.len()), r.min(c.len()));
    if !is_w(a) && a > 0 && is_w(a - 1) { a -= 1; b = a; }
    while a > 0 && is_w(a - 1) { a -= 1; }
    while is_w(b) { b += 1; }
    (a, b)
}

/// Ligne de la liste, glissable par sa poignee ☰ (calque ou element).
#[derive(Clone, Copy)]
enum CoverRow {
    Layer(usize),
    Item(usize),
}

/// Video glissee dans la liste des videos d'un tableau d'informations (rang de la video).
#[derive(Clone, Copy)]
struct TableVideo(usize);

/// Modification demandee par la liste, appliquee apres son dessin.
enum CoverOp {
    Add,
    Remove(usize, bool),
    MoveItem { from: usize, layer: usize, before: Option<usize> },
    MoveLayer { from: usize, to: usize },
}

fn item_label(it: &CoverItem, i: usize) -> String {
    if !it.name.is_empty() { return format!("{}. {}", i + 1, it.name); }
    match &it.kind {
        CoverKind::Text { text, .. } => trf!("{}. Text “{}”", i + 1, text.lines().next().unwrap_or("").chars().take(24).collect::<String>()),
        CoverKind::Image { path } => trf!("{}. Image {}", i + 1, std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
        CoverKind::VideoImage { frame } => trf!("{}. Video image {}", i + 1, frame.video.map_or("?".to_string(), |v| format!("V{}", v + 1))),
        CoverKind::Shape { shape, .. } => format!("{}. {}", i + 1, shape.label()),
        CoverKind::InfoTable { .. } => trf!("{}. Info table", i + 1),
        CoverKind::ChapterTable { table } => trf!("{}. Chapter list {}", i + 1, table.video.map_or("?".to_string(), |v| format!("V{}", v + 1))),
        CoverKind::Barcode { code } => trf!("{}. Barcode {}", i + 1, code.kind.label()),
    }
}

/// Type d'un element de jaquette, en clair.
fn cover_kind_name(k: &CoverKind) -> &'static str {
    match k {
        CoverKind::Text { .. } => tr("Text"),
        CoverKind::Image { .. } => tr("Image"),
        CoverKind::VideoImage { .. } => tr("Video image"),
        CoverKind::Shape { shape, .. } => shape.label(),
        CoverKind::InfoTable { .. } => tr("Info table"),
        CoverKind::ChapterTable { .. } => tr("Chapter list"),
        CoverKind::Barcode { .. } => tr("Barcode"),
    }
}

/// Intitule d'une information de tableau (en-tete et reglages).
fn info_label(f: InfoField) -> &'static str {
    match f {
        InfoField::Title => tr("Title"),
        InfoField::Duration => tr("Duration"),
        InfoField::Languages => tr("Languages"),
        InfoField::Subtitles => tr("Subtitles"),
        InfoField::Format => tr("Format"),
        InfoField::Sound => tr("Sound"),
    }
}

/// Intitule d'une colonne de la liste des chapitres (en-tete et reglages).
fn chapter_label(f: ChapterField) -> &'static str {
    match f {
        ChapterField::Number => tr("No."),
        ChapterField::Name => tr("Chapter"),
        ChapterField::Time => tr("Timecode"),
    }
}

/// References vers les reglages d'apparence d'un tableau de jaquette (informations, chapitres).
struct TableLookMut<'a> {
    size_pt: &'a mut f64,
    color: &'a mut [u8; 3],
    align: &'a mut Align,
    header_color: &'a mut [u8; 3],
    header_bold: &'a mut bool,
    header_fill: &'a mut Option<[u8; 3]>,
    fill: &'a mut Option<[u8; 3]>,
    grid: &'a mut Option<[u8; 3]>,
    grid_mm: &'a mut f64,
    font: &'a mut String,
}

/// Reglages d'apparence d'un tableau (taille, couleurs, intitules, fonds, grille, police) ; rend vrai si l'un a change.
/// `pick_font` : « Autre fichier… » a ete choisi (la fenetre de choix est ouverte par l'appelant).
fn table_look_ui(ui: &mut egui::Ui, l: TableLookMut, renderer: Option<&bdauthor_render::FontRenderer>, base_dir: &std::path::Path, pick_font: &mut bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(tr("Size"));
        changed |= ui.add(egui::DragValue::new(l.size_pt).range(3.0..=72.0).speed(0.2).suffix(" pt")).changed();
        ui.label(tr("Color"));
        changed |= crate::color_button(ui, l.color).changed();
        egui::ComboBox::from_id_salt("jaquette_tableau_align").selected_text(l.align.name()).show_ui(ui, |ui| {
            for a in [Align::Left, Align::Center, Align::Right] {
                if ui.selectable_label(*l.align == a, a.name()).clicked() { *l.align = a; changed = true; }
            }
        });
    });
    ui.horizontal(|ui| {
        ui.label(tr("Headings"));
        changed |= crate::color_button(ui, l.header_color).changed();
        changed |= ui.toggle_value(l.header_bold, egui::RichText::new(tr("Bold")).strong()).changed();
        let mut on = l.header_fill.is_some();
        if ui.checkbox(&mut on, tr("Background")).changed() { *l.header_fill = if on { Some([40, 40, 40]) } else { None }; changed = true; }
        if let Some(c) = l.header_fill.as_mut() { changed |= crate::color_button(ui, c).changed(); }
    });
    ui.horizontal(|ui| {
        let mut on = l.fill.is_some();
        if ui.checkbox(&mut on, tr("Cells background")).on_hover_text(tr("Background of the cells other than the headings")).changed() { *l.fill = if on { Some([20, 20, 20]) } else { None }; changed = true; }
        if let Some(c) = l.fill.as_mut() { changed |= crate::color_button(ui, c).changed(); }
    });
    ui.horizontal(|ui| {
        let mut on = l.grid.is_some();
        if ui.checkbox(&mut on, tr("Grid")).changed() { *l.grid = if on { Some(*l.color) } else { None }; changed = true; }
        if let Some(c) = l.grid.as_mut() {
            changed |= crate::color_button(ui, c).changed();
            changed |= ui.add(egui::DragValue::new(l.grid_mm).range(0.05..=2.0).speed(0.01).suffix(" mm")).changed();
        }
    });
    ui.horizontal(|ui| {
        ui.label(tr("Font"));
        let shown = if l.font.is_empty() { tr("Default font").to_string() } else {
            bdauthor_render::font_choices().into_iter().find(|(_, f)| f == l.font).map(|(n, _)| n).unwrap_or_else(|| l.font.clone())
        };
        egui::ComboBox::from_id_salt("jaquette_tableau_police").selected_text(shown).width(200.0).show_ui(ui, |ui| {
            if ui.selectable_label(l.font.is_empty(), tr("Default font")).clicked() { l.font.clear(); changed = true; }
            for (label, file) in bdauthor_render::font_choices() {
                if font_entry(ui, renderer, base_dir, &label, &file, *l.font == file).clicked() { *l.font = file; changed = true; }
            }
            if ui.button(tr("Other file…")).clicked() { *pick_font = true; ui.close_menu(); }
        });
    });
    changed
}

/// Annee en cours (UTC).
fn current_year() -> i32 {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let z = secs.div_euclid(86400) + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }) as i32
}

/// Images de video posees sur la jaquette / l'etiquette : extraites en arriere-plan (meme code que les menus) dans des PNG
/// temporaires, que la mise en page recoit par `vars` (cle `cover::frame_key`).
pub struct CoverFrames {
    /// cle de `frame_key` -> (video utilisee, fichier PNG)
    ready: HashMap<String, (String, PathBuf)>,
    /// extractions en cours (cle de `frame_key` + fichier de la video)
    pending: HashSet<String>,
    tx: Sender<(String, String, Result<PathBuf, String>)>,
    rx: Receiver<(String, String, Result<PathBuf, String>)>,
    /// extractions echouees (ne pas recommencer a chaque affichage)
    failed: HashSet<String>,
}

impl Default for CoverFrames {
    fn default() -> Self {
        let (tx, rx) = channel();
        CoverFrames { ready: HashMap::new(), pending: HashSet::new(), tx, rx, failed: HashSet::new() }
    }
}

/// Fichier PNG temporaire de l'image `key` de la video `file`.
fn frame_png_path(key: &str, file: &str) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (key, file).hash(&mut h);
    std::env::temp_dir().join("bdauthor_images_jaquette").join(format!("{:016x}.png", h.finish()))
}

/// Extrait l'image `fr` de la video `src` dans `dst` (comme pour un menu : image entiere a 1920 de large, puis recadrage).
fn extract_cover_frame(src: &std::path::Path, fr: &bdauthor_core::design::VideoFrame, dst: &std::path::Path) -> Result<(), String> {
    let tools = bdauthor_core::ffmpeg::Tools::locate().map_err(|e| e.to_string())?;
    let i = bdauthor_core::ffmpeg::probe(&tools, src).map_err(|e| e.to_string())?;
    let size = (1920, bdauthor_core::framesrc::scaled_height((i.width, i.height), 1920));
    if let Some(d) = dst.parent() { let _ = std::fs::create_dir_all(d); }
    bdauthor_core::framesrc::write_video_frame_png(&tools, src, size, i.duration_s, fr, dst).map_err(|e| e.to_string())
}

const IMG_EXT: [&str; 6] = ["png", "jpg", "jpeg", "bmp", "svg", "svgz"];

/// Champ de saisie d'une longueur en mm.
fn mm(v: &mut f64, lo: f64, hi: f64, speed: f64) -> egui::DragValue<'_> { egui::DragValue::new(v).range(lo..=hi).speed(speed).suffix(" mm") }

fn cover_format(ui: &mut egui::Ui, c: &mut Cover) -> bool {
    let mut changed = false;
    egui::CollapsingHeader::new(tr("Format and printing")).default_open(true).show(ui, |ui| {
        egui::ComboBox::from_id_salt("jaquette_format").selected_text(tr("Choose a standard format…")).show_ui(ui, |ui| {
            for (k, f) in FORMATS.iter().enumerate() {
                if ui.selectable_label(false, tr(f.name)).clicked() { c.set_format(k); changed = true; }
            }
        });
        egui::Grid::new("jaquette_dims").num_columns(4).show(ui, |ui| {
            if c.case == CaseKind::Jewel {
                ui.label(tr("Booklet")); changed |= ui.add(mm(&mut c.face_mm, 20.0, 400.0, 0.5)).changed();
                ui.label(tr("Booklet height")); changed |= ui.add(mm(&mut c.height_mm, 20.0, 400.0, 0.5)).changed();
                ui.end_row();
                ui.label(tr("Tray card back")); changed |= ui.add(mm(&mut c.tray_mm, 20.0, 400.0, 0.5)).changed();
                ui.label(tr("Tray card height")); changed |= ui.add(mm(&mut c.tray_height_mm, 20.0, 400.0, 0.5)).changed();
                ui.end_row();
                ui.label(tr("Spines")); changed |= ui.add(mm(&mut c.spine_mm, 0.0, 100.0, 0.25)).changed();
            } else {
                ui.label(tr("Back / front")); changed |= ui.add(mm(&mut c.face_mm, 20.0, 400.0, 0.5)).changed();
                ui.label(tr("Height")); changed |= ui.add(mm(&mut c.height_mm, 20.0, 400.0, 0.5)).changed();
                ui.end_row();
                ui.label(tr("Spine")); changed |= ui.add(mm(&mut c.spine_mm, 0.0, 100.0, 0.25)).changed();
            }
            ui.label(tr("Bleed")); changed |= ui.add(egui::DragValue::new(&mut c.bleed_mm).range(0.0..=20.0).speed(0.25).suffix(" mm")).changed();
            ui.end_row();
            ui.label(tr("Resolution")); changed |= ui.add(egui::DragValue::new(&mut c.dpi).range(72..=600).speed(5.0).suffix(" dpi")).changed();
            ui.end_row();
        });
        let (sw, sh) = c.sheet_mm();
        ui.label(egui::RichText::new(trf!("Sheet with bleed: {} × {} mm ({} × {} px at {} dpi)", format!("{:.1}", sw), format!("{:.1}", sh), (sw / 25.4 * c.dpi as f64).round(), (sh / 25.4 * c.dpi as f64).round(), c.dpi)).weak());
        if c.case == CaseKind::Jewel {
            ui.label(egui::RichText::new(trf!("Tray card: {} mm wide in all (back and two spines).", format!("{:.1}", c.tray_width_mm()))).weak());
        }
        changed |= ui.checkbox(&mut c.marks, tr("Crop and fold marks (page enlarged by 10 mm on each side)")).changed();
    });
    egui::CollapsingHeader::new(tr("Background")).default_open(true).show(ui, |ui| {
        ui.horizontal(|ui| {
            let names = if c.case == CaseKind::Jewel { [tr("Tray card back"), tr("Spines"), tr("Booklet")] } else { [tr("Back"), tr("Spine"), tr("Front")] };
            for (i, name) in names.into_iter().enumerate() {
                ui.label(name);
                changed |= crate::color_button(ui, &mut c.colors[i]).changed();
            }
        });
        changed |= crate::file_row(ui, tr("Background image:"), &mut c.bg_image, tr("(none: colors above)"), tr("Images"), &IMG_EXT);
        crate::help(ui, tr("The background image covers the whole sheet, bleed included."));
    });
    changed
}

fn label_format(ui: &mut egui::Ui, l: &mut DiscLabel) -> bool {
    let mut changed = false;
    egui::CollapsingHeader::new(tr("Format and printing")).default_open(true).show(ui, |ui| {
        egui::Grid::new("etiquette_dims").num_columns(4).show(ui, |ui| {
            ui.label(tr("Diameter")); changed |= ui.add(egui::DragValue::new(&mut l.diameter_mm).range(30.0..=200.0).speed(0.5).suffix(" mm")).changed();
            ui.label(tr("Center hole")); changed |= ui.add(egui::DragValue::new(&mut l.hole_mm).range(0.0..=(l.diameter_mm - 5.0).max(0.0)).speed(0.25).suffix(" mm")).changed();
            ui.end_row();
            ui.label(tr("Bleed")); changed |= ui.add(egui::DragValue::new(&mut l.bleed_mm).range(0.0..=20.0).speed(0.25).suffix(" mm")).changed();
            ui.label(tr("Resolution")); changed |= ui.add(egui::DragValue::new(&mut l.dpi).range(72..=600).speed(5.0).suffix(" dpi")).changed();
            ui.end_row();
        });
        let (sw, _) = l.sheet_mm();
        ui.label(egui::RichText::new(trf!("Square sheet with bleed: {} × {} mm ({} px per side at {} dpi). The PDF cuts out the disc and its center hole.", format!("{:.1}", sw), format!("{:.1}", sw), (sw / 25.4 * l.dpi as f64).round(), l.dpi)).weak());
        changed |= ui.checkbox(&mut l.marks, tr("Registration circles (outline and hole)")).changed();
    });
    egui::CollapsingHeader::new(tr("Background")).default_open(true).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(tr("Color"));
            changed |= crate::color_button(ui, &mut l.color).changed();
        });
        changed |= crate::file_row(ui, tr("Background image:"), &mut l.bg_image, tr("(none: color above)"), tr("Images"), &IMG_EXT);
    });
    changed
}

/// Format d'export : PDF a la taille de la feuille, PDF A4 a decouper, ou image PNG (RVB) / TIFF (CMJN), rognee au format fini
/// si demande.
#[derive(Clone, Copy)]
enum ExportKind {
    Pdf,
    A4,
    Png { trim: bool },
    Tiff { trim: bool },
}

const ICC_EXT: [&str; 2] = ["icc", "icm"];

/// Largeur minimale (points) des listes de polices : de quoi lire l'exemple et le nom a cote.
pub(crate) const FONT_LIST_WIDTH: f32 = 380.0;

thread_local! {
    static FALLBACK_RENDERER: Option<bdauthor_render::FontRenderer> = bdauthor_render::FontRenderer::new().ok();
}

/// Images des noms de polices ecrits avec leur propre police, gardees entre deux images de l'interface.
#[derive(Default, Clone)]
struct FontSamples(std::sync::Arc<std::sync::Mutex<FontSamplesInner>>);
#[derive(Default)]
struct FontSamplesInner {
    tex: std::collections::HashMap<String, Option<egui::TextureHandle>>,
    time: f64,
    made: u32,
}

/// Une ligne d'une liste de polices : le nom ecrit avec la police elle-meme (image creee a la demande, quelques-unes par image pour
/// que l'ouverture de la liste reste fluide), ou en texte courant tant que l'image n'est pas prete ou si la police n'a pas les lettres.
pub(crate) fn font_entry(ui: &mut egui::Ui, r: Option<&bdauthor_render::FontRenderer>, base: &std::path::Path, label: &str, file: &str, selected: bool) -> egui::Response {
    const ROW: f32 = 26.0;
    const SCALE: f32 = 2.0; // l'image est calculee au double de sa taille d'affichage
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width().max(FONT_LIST_WIDTH), ROW), egui::Sense::click());
    if !ui.is_rect_visible(rect) { return resp; }
    let vis = ui.style().interact_selectable(&resp, selected);
    if selected || resp.hovered() || resp.has_focus() {
        ui.painter().rect(rect.expand(vis.expansion), vis.rounding, vis.weak_bg_fill, vis.bg_stroke);
    }
    let cache = ui.ctx().data_mut(|d| d.get_temp_mut_or_default::<FontSamples>(egui::Id::new("bd_font_samples")).clone());
    let key = format!("{}|{}|{}", file, base.display(), bdauthor_render::extra_font_dir().map(|d| d.display().to_string()).unwrap_or_default());
    let now = ui.input(|i| i.time);
    let tex = {
        let mut c = cache.0.lock().unwrap();
        if c.time != now { c.time = now; c.made = 0; }
        match c.tex.get(&key) {
            Some(t) => t.clone(),
            None if c.made < 4 => {
                c.made += 1;
                // sans moteur de rendu fourni (fenetres sans acces a celui de l'application), un moteur propre au fil de l'interface
                let img = match r {
                    Some(r) => r.font_sample(file, base, label, 16.0 * SCALE, 460),
                    None => FALLBACK_RENDERER.with(|f| f.as_ref().and_then(|r| r.font_sample(file, base, label, 16.0 * SCALE, 460))),
                };
                let t = img.map(|im| ui.ctx().load_texture(
                    format!("police {file}"),
                    egui::ColorImage::from_rgba_unmultiplied([im.width as usize, im.height as usize], &im.data),
                    egui::TextureOptions::LINEAR,
                ));
                c.tex.insert(key, t.clone());
                t
            }
            None => { ui.ctx().request_repaint(); None }
        }
    };
    let color = vis.text_color();
    match tex {
        Some(t) => {
            let mut size = t.size_vec2() / SCALE;
            let room = rect.width() - 10.0;
            if size.x > room { size *= room / size.x; }
            let pos = egui::pos2(rect.min.x + 5.0, rect.center().y - size.y / 2.0);
            ui.painter().image(t.id(), egui::Rect::from_min_size(pos, size), egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), color);
            // a cote : le nom en police de l'interface, discret, tant qu'il reste de la place
            let x = pos.x + size.x + 12.0;
            if x + 40.0 < rect.max.x {
                let plain = ui.painter().layout_no_wrap(label.to_string(), egui::FontId::proportional(12.0), color.gamma_multiply(0.6));
                let clip = ui.painter().with_clip_rect(egui::Rect::from_min_max(egui::pos2(x, rect.min.y), rect.max));
                clip.galley(egui::pos2(x, rect.center().y - plain.size().y / 2.0), plain, color);
            }
        }
        None => { ui.painter().text(egui::pos2(rect.min.x + 5.0, rect.center().y), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(14.0), color); }
    }
    resp
}

fn spawn_export<D: SheetDoc + Send + 'static>(doc: D, kind: ExportKind, color: ColorOut, what: &'static str, base: PathBuf, vars: BTreeMap<String, String>, path: PathBuf, tx: std::sync::mpsc::Sender<String>) {
    std::thread::spawn(move || {
        let run = || -> Result<String, String> {
            let r = bdauthor_render::FontRenderer::new().map_err(|e| e.to_string())?;
            let img = r.render_sheet(&doc, doc.dpi(), &base, &vars).map_err(|e| e.to_string())?;
            let title = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| what.into());
            let trimmed = |img: bdauthor_core::palette::RgbaImage, trim: bool| if trim {
                // le fond perdu occupe la meme largeur de chaque cote : on le retire
                let (sw, _) = doc.sheet_mm();
                let b = (doc.bleed_mm() / sw * img.width as f64).round() as i32;
                bdauthor_core::cover::crop(&img, b, b, img.width as i32 - 2 * b, img.height as i32 - 2 * b)
            } else { img };
            let bytes = match kind {
                ExportKind::Pdf => doc.to_pdf_color(&img, &title, &color),
                ExportKind::A4 => doc.to_pdf_a4_color(&img, &title, &color)?,
                ExportKind::Png { trim } => bdauthor_core::png::write_png_print(&trimmed(img, trim), doc.dpi()),
                ExportKind::Tiff { trim } => {
                    let out = trimmed(img, trim);
                    match &color {
                        ColorOut::Cmyk(t) => bdauthor_core::tiff::write_tiff(out.width, out.height, 4, &t.image(&out), doc.dpi(), t.profile().map(|p| &p.bytes[..])),
                        ColorOut::Rgb => {
                            let rgb: Vec<u8> = out.data.chunks_exact(4).flat_map(|p| bdauthor_core::icc::over_white([p[0], p[1], p[2], p[3]])).collect();
                            bdauthor_core::tiff::write_tiff(out.width, out.height, 3, &rgb, doc.dpi(), Some(bdauthor_core::icc::srgb_profile()))
                        }
                    }
                }
            };
            std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
            Ok(trf!("{} exported: {}", what, path.display()))
        };
        let _ = tx.send(run().unwrap_or_else(|e| trf!("Export failed: {}", e)));
    });
}

impl App {
    pub(crate) fn cover_screen(&mut self, ctx: &egui::Context, busy: bool) {
        self.cover_history_step(ctx);
        // fin de l'export en arriere-plan
        match self.cover_export_rx.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(m)) => { self.notice = m; self.cover_export_rx = None; }
            Some(Err(TryRecvError::Disconnected)) => { self.notice = tr("Export interrupted.").into(); self.cover_export_rx = None; }
            Some(Err(TryRecvError::Empty)) => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
            None => {}
        }
        egui::SidePanel::left("jaquette_panneau").resizable(true).default_width(380.0).show(ctx, |ui| {
            egui::ScrollArea::vertical().id_salt("defil_jaquette").auto_shrink([false, false]).show(ui, |ui| {
                ui.add_enabled_ui(!busy, |ui| self.cover_panel(ui));
            });
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_enabled_ui(!busy, |ui| self.cover_central(ui, ctx));
        });
    }

    fn cover_changed(&mut self) {
        self.dirty = true;
        self.cover_gen += 1;
    }

    /// Champs automatiques, plus les fichiers des images de video deja extraites.
    fn cover_vars(&self) -> BTreeMap<String, String> {
        let mut v = self.model.cover_vars(&self.durations, current_year());
        // tableaux d'informations : valeurs de chaque video et intitules dans la langue de l'interface
        v.extend(self.model.cover_info_vars(&self.durations, &self.video_sizes));
        for f in InfoField::ALL { v.insert(bdauthor_core::cover::info_label_key(f), info_label(f).to_string()); }
        for f in ChapterField::ALL { v.insert(bdauthor_core::cover::chapter_label_key(f), chapter_label(f).to_string()); }
        for (k, (_, p)) in &self.cover_frames.ready { v.insert(k.clone(), p.to_string_lossy().into_owned()); }
        v
    }

    /// Fichier de la video de rang `v` (chemin absolu).
    fn cover_video_path(&self, v: usize) -> Option<PathBuf> {
        let f = &self.model.videos.get(v)?.file;
        let p = std::path::Path::new(f);
        Some(if p.is_absolute() { p.to_path_buf() } else { self.base_dir().join(p) })
    }

    /// Recoit les images extraites et lance l'extraction de celles qui manquent ; rend vrai si l'apercu doit etre refait.
    fn cover_frames_poll(&mut self, ctx: &egui::Context) -> bool {
        let mut redraw = false;
        while let Ok((key, file, res)) = self.cover_frames.rx.try_recv() {
            let tag = format!("{key}\u{1}{file}");
            self.cover_frames.pending.remove(&tag);
            match res {
                Ok(p) => { self.cover_frames.ready.insert(key, (file, p)); }
                Err(_) => { self.cover_frames.failed.insert(tag); }
            }
            redraw = true;
        }
        let needed = self.model.cover_frames();
        // une image dont la video a change (autre fichier au meme rang) n'est plus bonne
        let before = self.cover_frames.ready.len();
        let cur: HashMap<&String, String> = needed.iter().map(|(k, v, _)| (k, self.model.videos[*v].file.clone())).collect();
        self.cover_frames.ready.retain(|k, (file, _)| cur.get(k).is_some_and(|f| f == file));
        if self.cover_frames.ready.len() != before { redraw = true; }
        for (key, v, fr) in needed {
            let file = self.model.videos[v].file.clone();
            let tag = format!("{key}\u{1}{file}");
            if self.cover_frames.ready.contains_key(&key) || self.cover_frames.pending.contains(&tag) || self.cover_frames.failed.contains(&tag) { continue; }
            let Some(src) = self.cover_video_path(v) else { continue };
            let dst = frame_png_path(&key, &file);
            if dst.is_file() { self.cover_frames.ready.insert(key, (file, dst)); redraw = true; continue; }
            self.cover_frames.pending.insert(tag);
            let (tx, ctx2) = (self.cover_frames.tx.clone(), ctx.clone());
            std::thread::spawn(move || {
                let r = extract_cover_frame(&src, &fr, &dst).map(|_| dst);
                let _ = tx.send((key, file, r));
                ctx2.request_repaint();
            });
        }
        redraw
    }

    /// Avant un export : extrait tout de suite les images qui manquent (l'export attend).
    fn cover_frames_now(&mut self) {
        for (key, v, fr) in self.model.cover_frames() {
            if self.cover_frames.ready.contains_key(&key) { continue; }
            let file = self.model.videos[v].file.clone();
            let (Some(src), dst) = (self.cover_video_path(v), frame_png_path(&key, &file)) else { continue };
            if dst.is_file() || extract_cover_frame(&src, &fr, &dst).is_ok() { self.cover_frames.ready.insert(key, (file, dst)); }
        }
    }

    /// Enregistre les modifications dans l'historique et traite Ctrl+Z / Ctrl+Y.
    fn cover_history_step(&mut self, ctx: &egui::Context) {
        let ms = self.t0.elapsed().as_millis() as u64;
        let cur = (self.model.cover.clone(), self.model.label.clone());
        self.cover_hist.get_or_insert_with(|| bdauthor_core::cover::EditHistory::new(&cur)).observe(&cur, ms);
        // une zone de saisie du panneau garde ses propres Ctrl+Z ; le texte edite sur la feuille utilise l'historique de la jaquette
        let on_sheet = self.cover_text_edit.is_some_and(|e| e.focused);
        if ctx.wants_keyboard_input() && !on_sheet { return; }
        let (undo, redo) = ctx.input(|i| {
            let z = i.key_pressed(Key::Z) && i.modifiers.command;
            let y = i.key_pressed(Key::Y) && i.modifiers.command;
            (z && !i.modifiers.shift, y || (z && i.modifiers.shift))
        });
        if undo { self.cover_undo_redo(false); } else if redo { self.cover_undo_redo(true); }
    }

    /// Texte de l'element edite sur la feuille.
    fn sheet_text(&self, e: &SheetTextEdit) -> Option<String> {
        let doc: &dyn SheetDoc = if e.page == 0 { &self.model.cover } else { &self.model.label };
        match &doc.items().get(e.item)?.kind { CoverKind::Text { text, .. } => Some(text.clone()), _ => None }
    }

    /// La prochaine modification de la jaquette commence une nouvelle etape d'annulation.
    fn cover_checkpoint(&mut self) {
        if let Some(h) = &mut self.cover_hist { h.checkpoint(); }
    }

    fn cover_undo_redo(&mut self, redo: bool) {
        // texte edite sur la feuille : on y reste, le curseur va a l'endroit modifie
        let editing = self.cover_text_edit;
        let before = editing.as_ref().and_then(|e| self.sheet_text(e));
        let mut cur = (self.model.cover.clone(), self.model.label.clone());
        let ok = match &mut self.cover_hist {
            Some(h) => if redo { h.redo(&mut cur) } else { h.undo(&mut cur) },
            None => false,
        };
        if ok {
            (self.model.cover, self.model.label) = cur;
            self.cover_select_only(None);
            self.cover_drag = None;
            self.cover_marquee = None;
            self.cover_closed.clear();
            self.cover_layer_edit = None;
            self.cover_changed();
            if let (Some(mut e), Some(old)) = (editing, before) {
                if let Some(new) = self.sheet_text(&e) {
                    if new == old {
                        // mise en forme seule : la selection reste
                        let n = new.chars().count();
                        (e.caret, e.anchor) = (e.caret.min(n), e.anchor.min(n));
                    } else {
                        let (a, b): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
                        let pre = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
                        let suf = a[pre..].iter().rev().zip(b[pre..].iter().rev()).take_while(|(x, y)| x == y).count();
                        e.caret = b.len() - suf;
                        e.anchor = e.caret;
                    }
                    (e.dragging, e.goal) = (false, None);
                    self.cover_select_only(Some(e.item));
                    self.cover_text_edit = Some(e);
                }
            }
        }
    }

    fn cover_panel(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        // annuler / retablir : Ctrl+Z / Ctrl+Y et menu Edition (pas de boutons en double ici)
        let mut page = self.cover_page;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut page, 0, tr("Cover"));
            ui.selectable_value(&mut page, 1, tr("Disc label"));
        });
        if page != self.cover_page {
            self.cover_page = page;
            self.cover_closed.clear();
            self.cover_layer_edit = None;
            self.cover_layer = 0;
            self.cover_zoom = 1.0;
            self.cover_pan = egui::Vec2::ZERO;
            self.cover_select_only(None);
            self.cover_drag = None;
            self.cover_marquee = None;
            self.cover_tex = None;
            self.cover_gen += 1;
        }
        if self.cover_page == 0 {
            ui.heading(tr("Cover"));
            crate::help(ui, if self.model.cover.case == CaseKind::Jewel {
                tr("Jewel case: two pieces to cut out on the same sheet, the booklet (under the lid) at the top and the tray card (under the disc tray, folded at its two spines) at the bottom. All measurements are in millimeters, from the top-left corner of the trimmed sheet (so the bleed has negative values).")
            } else {
                tr("Unfolded sheet of the case: back on the left, spine in the middle, front on the right. All measurements are in millimeters, from the top-left corner of the trimmed cover (so the bleed has negative values).")
            });
            changed |= cover_format(ui, &mut self.model.cover);
        } else {
            ui.heading(tr("Disc label"));
            crate::help(ui, tr("Printed disc: measurements in millimeters from the top-left corner of the trimmed square sheet (so the bleed has negative values). The center hole is not printed."));
            changed |= label_format(ui, &mut self.model.label);
        }
        ui.separator();
        ui.heading(tr("Items"));
        if self.cover_page == 0 {
            let mut d = std::mem::take(&mut self.model.cover);
            changed |= self.items_ui(ui, &mut d);
            self.model.cover = d;
        } else {
            let mut d = std::mem::take(&mut self.model.label);
            changed |= self.items_ui(ui, &mut d);
            self.model.label = d;
        }
        ui.separator();
        if self.cover_export_rx.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr("Exporting… (you can keep working)"));
            });
        } else {
            changed |= self.print_color_ui(ui);
            let cmyk = self.model.print.cmyk;
            ui.horizontal_wrapped(|ui| {
                let pdf_tip = if cmyk { tr("Image converted to CMYK at the chosen resolution, in a PDF with exact dimensions (PDF/X-1a with the printer’s profile)") } else { tr("Image at the chosen resolution, in a PDF with exact dimensions") };
                if ui.button(tr("Export to PDF…")).on_hover_text(pdf_tip).clicked() { self.cover_export(ExportKind::Pdf); }
                if cmyk {
                    if ui.button(tr("Export to TIFF (CMYK)…")).on_hover_text(tr("CMYK image at the chosen resolution, with the resolution and the color profile saved in the file (PNG cannot hold CMYK)")).clicked() { self.cover_export(ExportKind::Tiff { trim: self.cover_png_trim }); }
                } else if ui.button(tr("Export to PNG…")).on_hover_text(tr("Image at the chosen resolution (the resolution is saved in the file)")).clicked() { self.cover_export(ExportKind::Png { trim: self.cover_png_trim }); }
                if ui.button(tr("Print on A4…")).on_hover_text(tr("A4 PDF with the cover at actual size, centered, with crop marks: print at 100% (without “fit to page”), then cut out")).clicked() { self.cover_export(ExportKind::A4); }
            });
            ui.checkbox(&mut self.cover_png_trim, if cmyk { tr("TIFF trimmed to the finished format (without bleed)") } else { tr("PNG trimmed to the finished format (without bleed)") });
        }
        if changed { self.cover_changed(); }
    }

    /// Liste, boutons et inspecteur des elements d'une feuille.
    fn items_ui(&mut self, ui: &mut egui::Ui, doc: &mut dyn SheetDoc) -> bool {
        let mut changed = false;
        let n = doc.items().len();
        let orig = layers_or_default(doc.layers());
        let mut layers = orig.clone();
        let nl = layers.len();
        let mut active = self.cover_layer.min(nl - 1);
        let selected = self.cover_selection(n);
        let mut op: Option<CoverOp> = None;
        let mut pick: Option<usize> = None;
        let mut toggle: Option<usize> = None;
        let mut activate: Option<usize> = None;
        let mut rename_done = false;
        let mut rows: Vec<(CoverRow, Rect)> = Vec::new();
        let pm = |open: bool| if open { "−" } else { "+" };
        crate::help(ui, tr("Layers and items (from foreground, at the top, to background). Drag the ☰ handle to reorder, move an item to another layer, or move a layer. + / −: expand or collapse."));
        ui.horizontal_wrapped(|ui| {
            if ui.button(tr("+ Layer")).on_hover_text(tr("New layer in the foreground; new items go into the active layer")).clicked() { op = Some(CoverOp::Add); }
            if ui.small_button(tr("+ all")).on_hover_text(tr("Expand all layers")).clicked() { self.cover_closed.clear(); }
            if ui.small_button(tr("− all")).on_hover_text(tr("Collapse all layers")).clicked() { for l in 0..nl { self.cover_closed.insert(l); } }
        });
        egui::ScrollArea::vertical().id_salt("jaquette_liste").auto_shrink([false, true]).max_height(300.0).show(ui, |ui| {
            let list = egui::Frame::group(ui.style()).inner_margin(4.0).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                for l in (0..nl).rev() {
                    let open = !self.cover_closed.contains(&l);
                    let count = (0..n).filter(|&i| doc.items()[i].layer == l).count();
                    let r = ui.horizontal(|ui| {
                        let _ = ui.dnd_drag_source(egui::Id::new(("cal", l)), CoverRow::Layer(l), |ui| ui.label(egui::RichText::new("☰").strong().size(ICON)))
                            .response.on_hover_text(tr("Drag to move the layer (with its items)"));
                        if ui.small_button(ico(pm(open))).on_hover_text(if open { tr("Collapse the layer") } else { tr("Expand the layer") }).clicked() { toggle = Some(l); }
                        let editing = matches!(&self.cover_layer_edit, Some((e, _)) if *e == l);
                        if editing {
                            if let Some((_, text)) = &mut self.cover_layer_edit {
                                let te = ui.add(egui::TextEdit::singleline(text).desired_width(130.0));
                                if !te.has_focus() && !te.lost_focus() { te.request_focus(); }
                                if te.lost_focus() { rename_done = true; }
                            }
                        } else {
                            let resp = ui.selectable_label(active == l, egui::RichText::new(format!("{}  ({count})", layers[l].name))).on_hover_text(tr("Active layer: receives new items. Double-click: rename"));
                            if resp.clicked() { activate = Some(l); }
                            if resp.double_clicked() { self.cover_layer_edit = Some((l, layers[l].name.clone())); }
                        }
                        // boutons alignes a droite (de gauche a droite : renommer, supprimer, cacher, verrouiller), en colonnes d'un calque a l'autre
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let locked = layers[l].locked;
                            if ui.small_button(ico(if locked { "🔒" } else { "🔓" })).on_hover_text(if locked { tr("Locked: its items can no longer be selected with the mouse; unlock") } else { tr("Lock (no more selection or moving with the mouse)") }).clicked() { layers[l].locked = !locked; }
                            let vis = layers[l].visible;
                            if ui.small_button(if vis { ico("👁") } else { ico("👁").strikethrough().weak() }).on_hover_text(if vis { tr("Hide (a hidden layer is neither displayed nor exported)") } else { tr("Hidden layer: show") }).clicked() { layers[l].visible = !vis; }
                            if nl > 1 {
                                let _ = ui.menu_button(ico("🗑"), |ui| {
                                    if ui.button(tr("Delete the layer (its items go to the neighboring layer)")).clicked() { op = Some(CoverOp::Remove(l, true)); ui.close_menu(); }
                                    if ui.button(tr("Delete the layer and its items")).clicked() { op = Some(CoverOp::Remove(l, false)); ui.close_menu(); }
                                }).response.on_hover_text(tr("Delete the layer"));
                            }
                            if !editing && ui.small_button(ico("✏")).on_hover_text(tr("Rename the layer")).clicked() { self.cover_layer_edit = Some((l, layers[l].name.clone())); }
                        });
                    }).response;
                    rows.push((CoverRow::Layer(l), r.rect));
                    if !open { continue; }
                    for i in (0..n).rev().filter(|&i| doc.items()[i].layer == l) {
                        let mut text = egui::RichText::new(item_label(&doc.items()[i], i));
                        if !layers[l].visible { text = text.weak(); }
                        let r = ui.horizontal(|ui| {
                            ui.add_space(40.0);
                            let _ = ui.dnd_drag_source(egui::Id::new(("cel", i)), CoverRow::Item(i), |ui| ui.label(egui::RichText::new("☰").weak().size(ICON)))
                                .response.on_hover_text(tr("Drag to change the order or the layer"));
                            if ui.selectable_label(selected.contains(&i), text).clicked() { pick = Some(i); }
                        }).response;
                        rows.push((CoverRow::Item(i), r.rect));
                    }
                    if count == 0 {
                        ui.horizontal(|ui| { ui.add_space(40.0); ui.label(egui::RichText::new(tr("(empty: drag items here)")).weak().italics()); });
                    }
                }
            });

            // ---- glisser-deposer : trait bleu a l'endroit de depot
            let area = list.response.rect;
            let (Some(drag), Some(pos)) = (egui::DragAndDrop::payload::<CoverRow>(ui.ctx()), ui.ctx().pointer_hover_pos()) else { return };
            if !area.expand(8.0).contains(pos) || rows.is_empty() { return; }
            let released = ui.input(|i| i.pointer.any_released());
            let blue = Stroke::new(2.5_f32, Color32::from_rgb(90, 170, 255));
            let r = rows.iter().filter(|(_, rc)| rc.center().y < pos.y).count();
            let bottom = rows.last().map_or(area.bottom(), |x| x.1.bottom());
            match *drag {
                CoverRow::Item(from) => {
                    let y = if r < rows.len() { rows[r].1.top() } else { bottom };
                    ui.painter().hline(area.x_range(), y, blue);
                    if released {
                        egui::DragAndDrop::clear_payload(ui.ctx());
                        // sous un en-tete : au premier plan de ce calque ; sous un element : juste derriere lui
                        let (layer, before) = if r == 0 { (nl - 1, None) } else {
                            match rows[r - 1].0 {
                                CoverRow::Layer(l) => (l, None),
                                CoverRow::Item(j) => (doc.items()[j].layer, Some(j)),
                            }
                        };
                        op = Some(CoverOp::MoveItem { from, layer, before });
                    }
                }
                CoverRow::Layer(from) => {
                    // un calque s'insere entre deux calques
                    let header_rows: Vec<usize> = rows.iter().enumerate().filter(|(_, (row, _))| matches!(row, CoverRow::Layer(_))).map(|(k, _)| k).collect();
                    let above = header_rows.iter().filter(|&&k| k < r).count();
                    let line_at = header_rows.get(above).copied().unwrap_or(rows.len());
                    let y = if line_at < rows.len() { rows[line_at].1.top() } else { bottom };
                    ui.painter().hline(area.x_range(), y, blue);
                    if released {
                        egui::DragAndDrop::clear_payload(ui.ctx());
                        let disp_from = nl - 1 - from;
                        let disp_to = if above > disp_from { above - 1 } else { above };
                        let to = nl - 1 - disp_to.min(nl - 1);
                        if to != from { op = Some(CoverOp::MoveLayer { from, to }); }
                    }
                }
            }
        });
        if let Some(i) = pick {
            if ui.input(|inp| inp.modifiers.command || inp.modifiers.shift) {
                let mut v = self.cover_selection(n);
                if let Some(k) = v.iter().position(|&e| e == i) { v.remove(k); } else { v.push(i); }
                match v.last().copied() { Some(last) => self.cover_set_selection(v, last), None => self.cover_select_only(None) }
            } else { self.cover_select_only(Some(i)); }
        }
        if let Some(l) = activate { active = l; }
        if let Some(l) = toggle { if !self.cover_closed.remove(&l) { self.cover_closed.insert(l); } }
        if rename_done {
            if let Some((l, t)) = self.cover_layer_edit.take() {
                if l < layers.len() && !t.trim().is_empty() { layers[l].name = t.trim().to_string(); }
            }
        }
        match op {
            Some(CoverOp::Add) => {
                layers.push(CoverLayer::new(&trf!("Layer {}", nl + 1)));
                active = nl;
            }
            Some(CoverOp::Remove(l, keep)) if nl > 1 && l < nl => {
                let items = doc.items_mut();
                if !keep { items.retain(|it| it.layer != l); }
                for it in items.iter_mut() {
                    if it.layer > l { it.layer -= 1; } else if it.layer == l { it.layer = l.saturating_sub(1); }
                }
                layers.remove(l);
                active = active.min(layers.len() - 1);
                self.cover_select_only(None);
                self.cover_closed.clear();
            }
            Some(CoverOp::MoveItem { from, layer, before }) if from < n && layer < nl => {
                let items = doc.items_mut();
                let mut it = items.remove(from);
                it.layer = layer;
                let at = match before { Some(j) => if j > from { j - 1 } else { j }, None => items.len() };
                items.insert(at, it);
                self.cover_select_only(Some(at));
                changed = true;
            }
            Some(CoverOp::MoveLayer { from, to }) if from < nl && to < nl => {
                let moved = layers.remove(from);
                layers.insert(to, moved);
                for it in doc.items_mut().iter_mut() {
                    let l = it.layer;
                    it.layer = if l == from { to } else if from < to && l > from && l <= to { l - 1 } else if from > to && l >= to && l < from { l + 1 } else { l };
                }
                active = if active == from { to } else if from < to && active > from && active <= to { active - 1 } else if from > to && active >= to && active < from { active + 1 } else { active };
                self.cover_closed.clear();
            }
            _ => {}
        }
        if layers != orig {
            *doc.layers_mut() = normalize_layers(layers);
            changed = true;
        }
        self.cover_layer = active;
        let n = doc.items().len();
        let (sw, sh) = doc.sheet_mm();
        let bleed = doc.bleed_mm();
        let (tw, th) = (sw - 2.0 * bleed, sh - 2.0 * bleed);
        let sel = self.cover_selection(n);
        ui.horizontal_wrapped(|ui| {
            if ui.button(tr("+ Text")).clicked() {
                let w = (tw * 0.4).min(100.0);
                let mut it = CoverItem::text(tr("Title"), (tw - w) / 2.0, 10.0, w, 30.0, 28.0);
                it.layer = active;
                doc.items_mut().push(it);
                self.cover_select_only(Some(doc.items().len() - 1));
                changed = true;
            }
            if ui.button(tr("+ Image…")).clicked() {
                if let Some(f) = rfd::FileDialog::new().add_filter(tr("Images"), &IMG_EXT).pick_file() {
                    let rel = self.relative(&f);
                    let w = (tw * 0.4).min(100.0);
                    let mut it = CoverItem::image(&rel, (tw - w) / 2.0, 50.0, w, (th - 60.0).max(20.0).min(w));
                    it.layer = active;
                    doc.items_mut().push(it);
                    self.cover_select_only(Some(doc.items().len() - 1));
                    changed = true;
                }
            }
            if ui.add_enabled(!self.model.videos.is_empty(), egui::Button::new(tr("+ Video image"))).on_hover_text(tr("A frame of one of the project's videos, chosen image by image (same widget as in the menu editor)")).clicked() {
                let w = (tw * 0.4).min(100.0);
                let mut it = CoverItem::video_image((tw - w) / 2.0, 50.0, w, w * 9.0 / 16.0);
                if let CoverKind::VideoImage { frame } = &mut it.kind { frame.video = Some(0); frame.at = self.durations.get(&self.model.videos[0].file).map_or(0.0, |d| (d * 0.1).min(60.0)); }
                it.layer = active;
                doc.items_mut().push(it);
                self.cover_select_only(Some(doc.items().len() - 1));
                changed = true;
            }
            if ui.add_enabled(!self.model.videos.is_empty(), egui::Button::new(tr("+ Info table"))).on_hover_text(tr("Table of the videos' information: duration, languages, subtitles, format, sound")).clicked() {
                let w = (tw * 0.4).min(110.0);
                let h = (8.0 * (self.model.videos.len() as f64 + 1.0)).clamp(12.0, 60.0);
                let mut it = CoverItem { kind: CoverKind::InfoTable { table: InfoTable::default() }, x: 8.0, y: (th - h - 10.0).max(0.0), w, h, rot: 0.0, name: String::new(), layer: active };
                it.layer = active;
                doc.items_mut().push(it);
                self.cover_select_only(Some(doc.items().len() - 1));
                changed = true;
            }
            if ui.add_enabled(!self.model.videos.is_empty(), egui::Button::new(tr("+ Chapter list"))).on_hover_text(tr("Table of the chapters of a video: number, name and timecode, as on the disc")).clicked() {
                // la premiere video qui a des chapitres sur le disque
                let counts: Vec<usize> = self.model.videos.iter().map(|v| v.chapter_list(self.durations.get(&v.file).copied()).len()).collect();
                let v = counts.iter().position(|&c| c > 0).unwrap_or(0);
                let w = (tw * 0.35).min(90.0);
                let h = (4.5 * (counts[v] as f64 + 1.0)).clamp(12.0, (th - 20.0).max(12.0));
                let it = CoverItem { kind: CoverKind::ChapterTable { table: ChapterTable { video: Some(v), ..ChapterTable::default() } }, x: 8.0, y: 10.0, w, h, rot: 0.0, name: String::new(), layer: active };
                doc.items_mut().push(it);
                self.cover_select_only(Some(doc.items().len() - 1));
                changed = true;
            }
            if ui.button(tr("+ Barcode")).on_hover_text(tr("Barcode (Code 128, EAN-13, EAN-8 or UPC-A), drawn as vector bars")).clicked() {
                let w = (tw * 0.3).min(60.0);
                let mut it = CoverItem { kind: CoverKind::Barcode { code: Default::default() }, x: (tw - w) / 2.0, y: (th * 0.7).min((th - 20.0).max(0.0)), w, h: w * 0.5, rot: 0.0, name: String::new(), layer: active };
                it.layer = active;
                doc.items_mut().push(it);
                self.cover_select_only(Some(doc.items().len() - 1));
                changed = true;
            }
            for kind in [ShapeKind::Rect, ShapeKind::Ellipse, ShapeKind::Line] {
                if ui.button(format!("+ {}", kind.label())).clicked() {
                    let w = (tw * 0.3).min(80.0);
                    let h = if kind == ShapeKind::Line { 0.0 } else { w };
                    let mut it = CoverItem::shape(kind, (tw - w) / 2.0, (th - h) / 2.0, w, h);
                    it.layer = active;
                    doc.items_mut().push(it);
                    self.cover_select_only(Some(doc.items().len() - 1));
                    changed = true;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            if !sel.is_empty() {
                if ui.button(tr("Duplicate")).clicked() { changed |= self.cover_duplicate(doc); }
            }
        });
        // alignement : sur le cadre commun de la selection, ou sur la feuille pour un element seul
        if !sel.is_empty() {
            let mut align = None;
            ui.collapsing(if sel.len() > 1 { trf!("Alignment ({} items)", sel.len()) } else { tr("Alignment and centering").to_string() }, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (tip, a) in [(tr("Align left"), ItemAlign::Left), (tr("Center horizontally"), ItemAlign::CenterH), (tr("Align right"), ItemAlign::Right),
                                     (tr("Align top"), ItemAlign::Top), (tr("Center vertically"), ItemAlign::CenterV), (tr("Align bottom"), ItemAlign::Bottom)] {
                        if crate::editor_ui::align_button(ui, a, tip) { align = Some(a); }
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.button(tr("Center on the sheet (↔)")).clicked() { align = Some(ItemAlign::PageH); }
                    if ui.button(tr("Center on the sheet (↕)")).clicked() { align = Some(ItemAlign::PageV); }
                });
                if sel.len() >= 3 {
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(tr("Distribute horizontally")).clicked() { align = Some(ItemAlign::DistributeH); }
                        if ui.button(tr("Distribute vertically")).clicked() { align = Some(ItemAlign::DistributeV); }
                    });
                }
            });
            if let Some(a) = align { changed |= bdauthor_core::cover::align_cover(doc.items_mut(), &sel, a, (tw, th)); }
        }
        // element principal : ses reglages s'affichent ; en selection multiple, ce qui y change passe aux autres du meme type
        let Some(i) = self.cover_sel.filter(|p| sel.contains(p)).or_else(|| sel.first().copied()) else { return changed };
        ui.separator();
        if sel.len() > 1 {
            let main = &doc.items()[i];
            let same = sel.iter().filter(|&&k| k != i && std::mem::discriminant(&doc.items()[k].kind) == std::mem::discriminant(&main.kind)).count();
            let other = sel.len() - 1 - same;
            if same > 0 {
                ui.label(egui::RichText::new(trf!("{} items selected: what you change below also applies to the {} other(s) of the same type ({}).", sel.len(), same, cover_kind_name(&main.kind))).strong())
                    .on_hover_text(tr("Size, rotation, colours, font, outline, shadow, border… apply to all. Position, name, text, image, video and code stay those of each item."));
            } else {
                ui.label(trf!("{} items selected, of different types: only this one is changed below.", sel.len()));
            }
            if other > 0 && same > 0 { ui.label(egui::RichText::new(trf!("{} selected item(s) of another type will not be changed.", other)).weak()); }
        }
        let before = doc.items()[i].clone();
        changed |= self.cover_item_settings(ui, doc, i);
        if sel.len() > 1 && bdauthor_core::cover::apply_to_like(doc.items_mut(), i, &before, &sel) > 0 { changed = true; }
        changed
    }

    /// Reglages de l'element `i` de la jaquette ou de l'etiquette ; rend vrai s'il a change.
    fn cover_item_settings(&mut self, ui: &mut egui::Ui, doc: &mut dyn SheetDoc, i: usize) -> bool {
        let mut changed = false;
        let (sw, sh) = doc.sheet_mm();
        let bleed = doc.bleed_mm();
        let (tw, th) = (sw - 2.0 * bleed, sh - 2.0 * bleed);
        let zones = doc.zones();
        let base_dir = self.base_dir();
        let vlabels: Vec<String> = (0..self.model.videos.len()).map(|v| bdauthor_core::editor::video_title(&self.model, v)).collect();
        let vdurs: Vec<Option<f64>> = self.model.videos.iter().map(|v| self.durations.get(&v.file).copied()).collect();
        let mut pick_cover_frame = false;
        let mut checkpoint = false;
        let page = self.cover_page;
        // texte edite sur la feuille : la selection est celle de la feuille
        let on_sheet = self.cover_text_edit.filter(|e| e.page == page && e.item == i);
        let it = &mut doc.items_mut()[i];
        ui.horizontal(|ui| {
            ui.label(tr("Name"));
            changed |= ui.add(egui::TextEdit::singleline(&mut it.name).hint_text(tr("(optional)")).desired_width(220.0)).changed();
        });
        let mut pick_image = false;
        let mut pick_font = false;
        match &mut it.kind {
            CoverKind::Text { text, size_pt, color, align, font, fx } => {
                // zone de saisie montrant la mise en forme des parties du texte ; la selection reste connue apres la perte du focus
                let old_text = text.clone();
                let edit_id = text_edit_id(page, i);
                let shown_spans = fx.spans.clone();
                let mut layouter = |ui: &egui::Ui, s: &str, wrap: f32| {
                    let font_id = egui::TextStyle::Body.resolve(ui.style());
                    rich_galley(ui, s, &shown_spans, font_id, ui.visuals().text_color(), ui.visuals().dark_mode, wrap)
                };
                changed |= egui::TextEdit::multiline(text).id(edit_id).desired_rows(3).desired_width(f32::INFINITY).layouter(&mut layouter).show(ui).response.changed();
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("jaquette_champs").selected_text(tr("Insert an automatic field…")).show_ui(ui, |ui| {
                        for (k, desc) in FIELDS {
                            let desc = tr(desc);
                            if ui.selectable_label(false, format!("{{{k}}} — {desc}")).clicked() { text.push_str(&format!("{{{k}}}")); changed = true; }
                        }
                    });
                });
                // les parties mises en forme suivent les modifications du texte
                if *text != old_text { fx.spans = bdauthor_core::rich::after_edit(&fx.spans, &old_text, text); }
                // mise en forme de la selection (celle de la feuille quand on y edite ce texte)
                let sel = match on_sheet {
                    Some(e) => Some(e.sel()).filter(|r| !r.is_empty() && r.end <= text.chars().count()),
                    None => text_selection(ui.ctx(), edit_id, text.chars().count()),
                };
                ui.horizontal(|ui| {
                    ui.label(tr("Selection"));
                    if let Some(discrete) = selection_tools(ui, text, fx, *color, *size_pt, sel.clone()) {
                        changed = true;
                        checkpoint |= discrete;
                        // la zone de saisie reprend le focus : la selection reste visible pour d'autres reglages
                        if on_sheet.is_none() { ui.memory_mut(|m| m.request_focus(edit_id)); }
                    }
                });
                if sel.is_none() && !fx.spans.is_empty() {
                    crate::help(ui, tr("Select part of the text, here or on the sheet (double-click the text), to change its bold, italics, colour or size. In the typing box, bold is shown underlined."));
                } else if sel.is_none() {
                    crate::help(ui, tr("Select part of the text, here or on the sheet (double-click the text), to change its bold, italics, colour or size."));
                }
                ui.horizontal(|ui| {
                    ui.label(tr("Size"));
                    changed |= ui.add(egui::DragValue::new(size_pt).range(4.0..=400.0).speed(0.5).suffix(" pt")).changed();
                    ui.label(tr("Color"));
                    changed |= crate::color_button(ui, color).changed();
                    egui::ComboBox::from_id_salt("jaquette_align").selected_text(align.name()).show_ui(ui, |ui| {
                        for a in [Align::Left, Align::Center, Align::Right] {
                            if ui.selectable_label(*align == a, a.name()).clicked() { *align = a; changed = true; }
                        }
                    });
                });
                ui.horizontal(|ui| {
                    ui.label(tr("Font"));
                    let shown = if font.is_empty() { tr("Default font").to_string() } else {
                        bdauthor_render::font_choices().into_iter().find(|(_, f)| f.as_str() == font.as_str()).map(|(l, _)| l).unwrap_or_else(|| font.clone())
                    };
                    egui::ComboBox::from_id_salt("jaquette_police").selected_text(shown).width(200.0).show_ui(ui, |ui| {
                        if ui.selectable_label(font.is_empty(), tr("Default font")).clicked() { font.clear(); changed = true; }
                        for (label, file) in bdauthor_render::font_choices() {
                            if font_entry(ui, self.renderer.as_ref().ok(), &base_dir, &label, &file, font.as_str() == file).clicked() { *font = file; changed = true; }
                        }
                        if ui.button(tr("Other file…")).clicked() { pick_font = true; ui.close_menu(); }
                    });
                });
                ui.horizontal(|ui| {
                    ui.label(tr("Vertical position"));
                    for (v, t) in [(VAlign::Top, tr("Top")), (VAlign::Middle, tr("Middle")), (VAlign::Bottom, tr("Bottom"))] {
                        if ui.selectable_label(fx.valign == v, t).clicked() { fx.valign = v; changed = true; }
                    }
                    ui.label(tr("Line spacing"));
                    changed |= ui.add(egui::DragValue::new(&mut fx.spacing).range(0.5..=3.0).speed(0.02)).changed();
                });
                ui.horizontal(|ui| {
                    changed |= ui.checkbox(&mut fx.autofit, tr("Fit to frame")).on_hover_text(tr("Reduces the text size if it overflows the frame")).changed();
                    changed |= ui.checkbox(&mut fx.justify, tr("Justify")).on_hover_text(tr("The text is cut into lines as wide as the frame and the words are spaced to fill each line, except the last line of each paragraph, which follows the alignment.")).changed();
                    changed |= ui.toggle_value(&mut fx.bold, egui::RichText::new(tr("Bold")).strong()).changed();
                    changed |= ui.toggle_value(&mut fx.italic, egui::RichText::new(tr("Italic")).italics()).changed();
                });
                ui.horizontal(|ui| {
                    ui.label(tr("Outline"));
                    changed |= ui.add(egui::DragValue::new(&mut fx.outline_mm).range(0.0..=5.0).speed(0.05).suffix(" mm")).changed();
                    changed |= crate::color_button(ui, &mut fx.outline_color).changed();
                    ui.label(tr("Shadow"));
                    changed |= ui.add(egui::DragValue::new(&mut fx.shadow_mm).range(0.0..=5.0).speed(0.05).suffix(" mm")).changed();
                    changed |= crate::color_button(ui, &mut fx.shadow_color).changed();
                });
                // fond du cadre (sous le texte)
                ui.horizontal(|ui| {
                    let mut on = fx.bg.is_some();
                    if ui.checkbox(&mut on, tr("Background")).on_hover_text(tr("Colour filling the whole frame of the text, under it. Resize the frame to set the margin around the text.")).changed() {
                        fx.bg = if on { Some(fx.bg.unwrap_or([0, 0, 0])) } else { None };
                        changed = true;
                    }
                    if let Some(c) = fx.bg.as_mut() {
                        changed |= crate::color_button(ui, c).changed();
                        ui.label(tr("Opacity"));
                        changed |= ui.add(egui::DragValue::new(&mut fx.bg_opacity).range(0..=100).speed(1).suffix(" %"))
                            .on_hover_text(tr("100 %: opaque; lower, what is under the text (photo, colour) shows through the background.")).changed();
                        ui.label(tr("Rounded corners"));
                        changed |= ui.add(egui::DragValue::new(&mut fx.bg_radius_mm).range(0.0..=20.0).speed(0.1).suffix(" mm")).changed();
                    }
                });
                if !font.is_empty() {
                    if let Ok(r) = &self.renderer {
                        if r.custom_font(font, &base_dir).is_none() {
                            ui.colored_label(Color32::from_rgb(230, 100, 90), tr("Font not found: the default font will be used."));
                        }
                    }
                }
            }
            CoverKind::InfoTable { table: t } => {
                // videos montrees, dans l'ordre des lignes : liste a reordonner par glisser-deposer (cochees d'abord, puis les autres)
                ui.horizontal(|ui| {
                    ui.label(tr("Videos (drag ☰ to change the order)"));
                    if ui.small_button(tr("All")).on_hover_text(tr("Back to all the project's videos in their own order (videos added later included)")).clicked() { t.videos.clear(); changed = true; }
                });
                let count = vlabels.len();
                let mut disp: Vec<(usize, bool)> = Vec::new();
                if t.videos.is_empty() {
                    disp.extend((0..count).map(|v| (v, true)));
                } else {
                    for &v in &t.videos { if v < count && !disp.iter().any(|d| d.0 == v) { disp.push((v, true)); } }
                    for v in 0..count { if !disp.iter().any(|d| d.0 == v) { disp.push((v, false)); } }
                }
                let checked = disp.iter().filter(|d| d.1).count();
                let mut rows: Vec<Rect> = Vec::new();
                let mut toggle_video: Option<usize> = None;
                let frame = egui::Frame::group(ui.style()).inner_margin(4.0).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    for &(v, on) in &disp {
                        let r = ui.horizontal(|ui| {
                            if on {
                                let _ = ui.dnd_drag_source(egui::Id::new(("cinfo_video", v)), TableVideo(v), |ui| ui.label(egui::RichText::new("☰").strong().size(ICON)))
                                    .response.on_hover_text(tr("Drag to change the order"));
                            } else {
                                ui.add_space(ICON);
                            }
                            let mut chk = on;
                            // au moins une video reste cochee (une liste vide voudrait dire « toutes »)
                            if ui.add_enabled(!(on && checked == 1), egui::Checkbox::new(&mut chk, format!("{}. {}", v + 1, vlabels[v]))).changed() { toggle_video = Some(v); }
                        }).response;
                        if on { rows.push(r.rect); }
                    }
                });
                let mut reorder = false;
                if let (Some(drag), Some(pos)) = (egui::DragAndDrop::payload::<TableVideo>(ui.ctx()), ui.ctx().pointer_hover_pos()) {
                    let area = frame.response.rect;
                    if area.expand(8.0).contains(pos) && !rows.is_empty() {
                        // trait bleu a l'endroit de depot, parmi les videos cochees
                        let k = rows.iter().filter(|rc| rc.center().y < pos.y).count();
                        let y = if k < rows.len() { rows[k].top() } else { rows[rows.len() - 1].bottom() };
                        ui.painter().hline(area.x_range(), y, Stroke::new(2.5_f32, Color32::from_rgb(90, 170, 255)));
                        if ui.input(|i| i.pointer.any_released()) {
                            egui::DragAndDrop::clear_payload(ui.ctx());
                            if let Some(a) = disp.iter().position(|d| d.0 == drag.0) {
                                let item = disp.remove(a);
                                disp.insert(if k > a { k - 1 } else { k }, item);
                                reorder = true;
                            }
                        }
                    }
                }
                if let Some(v) = toggle_video {
                    if let Some(e) = disp.iter_mut().find(|e| e.0 == v) { e.1 = !e.1; reorder = true; }
                }
                if reorder {
                    // les videos cochees, dans l'ordre de la liste ; toutes cochees dans leur ordre naturel : « Toutes »
                    let on: Vec<usize> = disp.iter().filter(|e| e.1).map(|e| e.0).collect();
                    t.videos = if on.len() == count && on.iter().enumerate().all(|(i, v)| i == *v) { vec![] } else { on };
                    changed = true;
                }
                // informations, dans l'ordre des colonnes
                ui.label(tr("Information (in this order)"));
                let mut order: Vec<InfoField> = t.fields.clone();
                order.extend(InfoField::ALL.into_iter().filter(|f| !t.fields.contains(f)));
                let mut fields_op: Option<(usize, bool)> = None;
                for f in order {
                    ui.horizontal(|ui| {
                        let pos = t.fields.iter().position(|x| *x == f);
                        let mut on = pos.is_some();
                        if ui.checkbox(&mut on, info_label(f)).changed() {
                            if on { t.fields.push(f); } else { t.fields.retain(|x| *x != f); }
                            changed = true;
                        }
                        if let Some(k) = pos {
                            if ui.add_enabled(k > 0, egui::Button::new(ico("⬆")).small()).on_hover_text(tr("Move up")).clicked() { fields_op = Some((k, true)); }
                            if ui.add_enabled(k + 1 < t.fields.len(), egui::Button::new(ico("⬇")).small()).on_hover_text(tr("Move down")).clicked() { fields_op = Some((k, false)); }
                        }
                    });
                }
                if let Some((k, up)) = fields_op {
                    if up { t.fields.swap(k, k - 1); } else { t.fields.swap(k, k + 1); }
                    changed = true;
                }
                ui.horizontal(|ui| {
                    changed |= ui.checkbox(&mut t.header, tr("Headings")).on_hover_text(tr("Row (or column) with the name of each information")).changed();
                    changed |= ui.checkbox(&mut t.transpose, tr("One row per information")).on_hover_text(tr("Swaps rows and columns: one column per video (handy for a single video: heading | value)")).changed();
                });
                changed |= table_look_ui(ui, TableLookMut { size_pt: &mut t.size_pt, color: &mut t.color, align: &mut t.align, header_color: &mut t.header_color, header_bold: &mut t.header_bold,
                    header_fill: &mut t.header_fill, fill: &mut t.fill, grid: &mut t.grid, grid_mm: &mut t.grid_mm, font: &mut t.font }, self.renderer.as_ref().ok(), &base_dir, &mut pick_font);
                crate::help(ui, tr("The values come from the project: duration and format once the video has been read, languages of the audio tracks and of the subtitles, sound of the disc (Dolby Digital 2.0). Column widths follow their content; a text that is too long is reduced to fit its cell."));
            }
            CoverKind::ChapterTable { table: t } => {
                let vname = |v: usize| trf!("Video {}. {}", v + 1, vlabels.get(v).cloned().unwrap_or_default());
                let shown = match t.video { Some(v) if v < vlabels.len() => vname(v), _ => tr("(no video: to choose)").to_string() };
                egui::ComboBox::from_label(tr("Video")).selected_text(shown).show_ui(ui, |ui| {
                    for v in 0..vlabels.len() {
                        if ui.selectable_label(t.video == Some(v), vname(v)).clicked() { t.video = Some(v); changed = true; }
                    }
                });
                let n = t.video.and_then(|v| self.model.videos.get(v)).map_or(0, |e| e.chapter_list(self.durations.get(&e.file).copied()).len());
                ui.label(egui::RichText::new(if n == 0 { tr("No chapters on the disc for this video (at least 2 are needed; automatic chapters appear once the video has been read).").to_string() } else { trf!("{} chapters", n) }).weak());
                // colonnes, dans l'ordre
                ui.label(tr("Columns (in this order)"));
                let mut order: Vec<ChapterField> = t.fields.clone();
                order.extend(ChapterField::ALL.into_iter().filter(|f| !t.fields.contains(f)));
                let mut fields_op: Option<(usize, bool)> = None;
                for f in order {
                    ui.horizontal(|ui| {
                        let pos = t.fields.iter().position(|x| *x == f);
                        let mut on = pos.is_some();
                        if ui.checkbox(&mut on, chapter_label(f)).changed() {
                            if on { t.fields.push(f); } else { t.fields.retain(|x| *x != f); }
                            changed = true;
                        }
                        if let Some(k) = pos {
                            if ui.add_enabled(k > 0, egui::Button::new(ico("⬆")).small()).on_hover_text(tr("Move up")).clicked() { fields_op = Some((k, true)); }
                            if ui.add_enabled(k + 1 < t.fields.len(), egui::Button::new(ico("⬇")).small()).on_hover_text(tr("Move down")).clicked() { fields_op = Some((k, false)); }
                        }
                    });
                }
                if let Some((k, up)) = fields_op {
                    if up { t.fields.swap(k, k - 1); } else { t.fields.swap(k, k + 1); }
                    changed = true;
                }
                ui.horizontal(|ui| {
                    changed |= ui.checkbox(&mut t.header, tr("Headings")).on_hover_text(tr("Row with the name of each column")).changed();
                    ui.label(tr("Blocks side by side"));
                    changed |= ui.add(egui::DragValue::new(&mut t.columns).range(1..=8).speed(0.05))
                        .on_hover_text(tr("Splits a long list into several tables side by side (top to bottom, then left to right)")).changed();
                });
                changed |= table_look_ui(ui, TableLookMut { size_pt: &mut t.size_pt, color: &mut t.color, align: &mut t.align, header_color: &mut t.header_color, header_bold: &mut t.header_bold,
                    header_fill: &mut t.header_fill, fill: &mut t.fill, grid: &mut t.grid, grid_mm: &mut t.grid_mm, font: &mut t.font }, self.renderer.as_ref().ok(), &base_dir, &mut pick_font);
                crate::help(ui, tr("The chapters of the disc for this video, in the order of the film, with their name (or “Chapitre N”) and their start time. They follow the changes made in the Chapters tab. Row heights share the frame; a text that is too long is reduced to fit its cell."));
            }
            CoverKind::Barcode { code: c } => {
                ui.horizontal(|ui| {
                    ui.label(tr("Type"));
                    egui::ComboBox::from_id_salt("jaquette_codebarres_type").selected_text(c.kind.label()).show_ui(ui, |ui| {
                        for k in BarcodeKind::ALL {
                            if ui.selectable_label(c.kind == k, k.label()).clicked() && c.kind != k {
                                // une valeur d'exemple suit le type
                                if c.value == c.kind.sample() { c.value = k.sample().to_string(); }
                                c.kind = k;
                                changed = true;
                            }
                        }
                    });
                });
                ui.label(tr("Value"));
                changed |= ui.add(egui::TextEdit::singleline(&mut c.value).desired_width(f32::INFINITY)).changed();
                // verification (sauf si la valeur contient des variables, connues seulement a l'export)
                if !c.value.contains('{') {
                    match barcode::encode(c.kind, c.value.trim()) {
                        Ok(b) => { ui.weak(trf!("Readable text: {}", b.text)); }
                        Err(e) => { ui.colored_label(Color32::from_rgb(230, 100, 90), e); }
                    }
                }
                ui.horizontal(|ui| {
                    ui.label(tr("Color"));
                    changed |= crate::color_button(ui, &mut c.color).changed();
                    let mut on = c.background.is_some();
                    if ui.checkbox(&mut on, tr("Background")).on_hover_text(tr("Background of the code, quiet zones included (white by default: dark bars on a dark cover cannot be read)")).changed() { c.background = if on { Some([255, 255, 255]) } else { None }; changed = true; }
                    if let Some(bg) = &mut c.background { changed |= crate::color_button(ui, bg).changed(); }
                });
                ui.horizontal(|ui| {
                    changed |= ui.checkbox(&mut c.show_text, tr("Readable text")).on_hover_text(tr("Digits (or characters) printed under the bars")).changed();
                    if c.show_text {
                        ui.label(tr("Size"));
                        changed |= ui.add(egui::DragValue::new(&mut c.size_pt).range(3.0..=72.0).speed(0.2).suffix(" pt")).changed();
                    }
                });
                if c.show_text {
                    ui.horizontal(|ui| {
                        ui.label(tr("Font"));
                        let shown = if c.font.is_empty() { tr("Default font").to_string() } else {
                            bdauthor_render::font_choices().into_iter().find(|(_, f)| *f == c.font).map(|(l, _)| l).unwrap_or_else(|| c.font.clone())
                        };
                        egui::ComboBox::from_id_salt("jaquette_codebarres_police").selected_text(shown).width(200.0).show_ui(ui, |ui| {
                            if ui.selectable_label(c.font.is_empty(), tr("Default font")).clicked() { c.font.clear(); changed = true; }
                            for (label, file) in bdauthor_render::font_choices() {
                                if font_entry(ui, self.renderer.as_ref().ok(), &base_dir, &label, &file, c.font == file).clicked() { c.font = file; changed = true; }
                            }
                            if ui.button(tr("Other file…")).clicked() { pick_font = true; ui.close_menu(); }
                        });
                    });
                }
                crate::help(ui, tr("EAN-13, EAN-8 and UPC-A: type the digits without the check digit (it is added) or with it (it is verified). Code 128: any text (letters, digits, punctuation, no accents). Variables such as {title} are replaced. Leave the quiet zones empty around the code and keep a sufficient size so that it can be scanned."));
            }
            CoverKind::Image { path } => {
                ui.horizontal(|ui| {
                    changed |= ui.add(egui::TextEdit::singleline(path).desired_width(220.0)).changed();
                    if ui.button(tr("Choose…")).clicked() { pick_image = true; }
                });
            }
            CoverKind::VideoImage { frame } => {
                let vname = |v: usize| trf!("Video {}. {}", v + 1, vlabels.get(v).cloned().unwrap_or_default());
                let shown = match frame.video { Some(v) if v < vlabels.len() => vname(v), _ => tr("(no video: to choose)").to_string() };
                egui::ComboBox::from_label(tr("Video")).selected_text(shown).show_ui(ui, |ui| {
                    for v in 0..vlabels.len() {
                        if ui.selectable_label(frame.video == Some(v), vname(v)).clicked() { frame.video = Some(v); changed = true; }
                    }
                });
                let max_t = frame.video.and_then(|v| vdurs.get(v).copied().flatten()).unwrap_or(1.0e6);
                ui.horizontal(|ui| {
                    ui.label(tr("Time:"));
                    changed |= ui.add(egui::DragValue::new(&mut frame.at).speed(0.2).range(0.0..=max_t).suffix(" s")).changed();
                    let m = frame.at.max(0.0) as u64;
                    ui.label(egui::RichText::new(format!("{}:{:02}", m / 60, m % 60)).weak());
                });
                ui.horizontal(|ui| {
                    if ui.add_enabled(frame.video.is_some(), egui::Button::new(tr("Choose the image…"))).on_hover_text(tr("Opens a window with the video image by image and a timeline, to choose the exact image and crop it")).clicked() { pick_cover_frame = true; }
                    ui.label(egui::RichText::new(if frame.crop.is_some() { tr("cropped by hand") } else { tr("center of the image in 16:9") }).weak());
                });
                crate::help(ui, tr("A frame of the video at this time, fitted into the frame without distortion. “Choose the image…” lets you pick it image by image and crop it."));
            }
            CoverKind::Shape { shape, fill, stroke, stroke_mm, radius_mm, .. } => {
                if *shape == ShapeKind::Line {
                    ui.horizontal(|ui| {
                        ui.label(tr("Color"));
                        let mut col = stroke.or(*fill).unwrap_or([255, 255, 255]);
                        if crate::color_button(ui, &mut col).changed() { *stroke = Some(col); *fill = None; changed = true; }
                        ui.label(tr("Thickness"));
                        changed |= ui.add(egui::DragValue::new(stroke_mm).range(0.1..=50.0).speed(0.05).suffix(" mm")).changed();
                    });
                } else {
                    ui.horizontal(|ui| {
                        let mut on = fill.is_some();
                        if ui.checkbox(&mut on, tr("Fill")).changed() { *fill = if on { Some([255, 255, 255]) } else { None }; changed = true; }
                        if let Some(c) = fill { changed |= crate::color_button(ui, c).changed(); }
                    });
                    ui.horizontal(|ui| {
                        let mut on = stroke.is_some();
                        if ui.checkbox(&mut on, tr("Border")).changed() { *stroke = if on { Some([0, 0, 0]) } else { None }; changed = true; }
                        if let Some(c) = stroke {
                            changed |= crate::color_button(ui, c).changed();
                            changed |= ui.add(egui::DragValue::new(stroke_mm).range(0.1..=50.0).speed(0.05).suffix(" mm")).changed();
                        }
                    });
                    if *shape == ShapeKind::Rect {
                        ui.horizontal(|ui| {
                            ui.label(tr("Rounded corners"));
                            changed |= ui.add(egui::DragValue::new(radius_mm).range(0.0..=100.0).speed(0.1).suffix(" mm")).changed();
                        });
                    }
                }
            }
        }
        if pick_cover_frame { self.cover_frame_request = Some((self.cover_page as usize, i)); }
        if pick_image {
            if let Some(f) = rfd::FileDialog::new().add_filter(tr("Images"), &IMG_EXT).pick_file() {
                let rel = self.relative(&f);
                if let CoverKind::Image { path } = &mut doc.items_mut()[i].kind { *path = rel; changed = true; }
            }
        }
        if pick_font {
            if let Some(f) = rfd::FileDialog::new().add_filter(tr("Fonts"), &["ttf", "otf"]).pick_file() {
                let rel = self.relative(&f);
                match &mut doc.items_mut()[i].kind {
                    CoverKind::Text { font, .. } => { *font = rel; changed = true; }
                    CoverKind::InfoTable { table } => { table.font = rel; changed = true; }
                    CoverKind::ChapterTable { table } => { table.font = rel; changed = true; }
                    CoverKind::Barcode { code } => { code.font = rel; changed = true; }
                    _ => {}
                }
            }
        }
        let it = &mut doc.items_mut()[i];
        // ligne : seulement ses deux extremites (glisser les poignees sur la feuille, Maj : angle par pas de 45 degres)
        if let Some((mut p, mut q)) = it.line_ends() {
            let before = (p, q);
            egui::Grid::new("jaquette_line").num_columns(4).show(ui, |ui| {
                ui.label(tr("Start X")); ui.add(egui::DragValue::new(&mut p.0).range(-sw..=2.0 * sw).speed(0.5).suffix(" mm"));
                ui.label(tr("Y")); ui.add(egui::DragValue::new(&mut p.1).range(-sh..=2.0 * sh).speed(0.5).suffix(" mm"));
                ui.end_row();
                ui.label(tr("End X")); ui.add(egui::DragValue::new(&mut q.0).range(-sw..=2.0 * sw).speed(0.5).suffix(" mm"));
                ui.label(tr("Y")); ui.add(egui::DragValue::new(&mut q.1).range(-sh..=2.0 * sh).speed(0.5).suffix(" mm"));
                ui.end_row();
            });
            if p != before.0 { it.move_line_end(true, q, p); changed = true; }
            else if q != before.1 { it.move_line_end(false, p, q); changed = true; }
            if let CoverKind::Shape { style, arrow, .. } = &mut it.kind {
                ui.horizontal(|ui| {
                    ui.label(tr("Line type"));
                    egui::ComboBox::from_id_salt("jaquette_trait").selected_text(style.label()).show_ui(ui, |ui| {
                        for st in LineStyle::ALL { if ui.selectable_label(*style == st, st.label()).clicked() { *style = st; changed = true; } }
                    });
                });
                ui.horizontal(|ui| {
                    ui.label(tr("Arrows"));
                    egui::ComboBox::from_id_salt("jaquette_fleche").selected_text(arrow.label()).show_ui(ui, |ui| {
                        for a in LineArrow::ALL { if ui.selectable_label(*arrow == a, a.label()).clicked() { *arrow = a; changed = true; } }
                    });
                });
            }
            crate::help(ui, tr("Move both ends on the sheet (Shift: angle in 45° steps). “Start” = left (or top) end."));
            return changed;
        }
        egui::Grid::new("jaquette_geom").num_columns(4).show(ui, |ui| {
            ui.label(tr("X")); changed |= ui.add(egui::DragValue::new(&mut it.x).range(-sw..=2.0 * sw).speed(0.5).suffix(" mm")).changed();
            ui.label(tr("Y")); changed |= ui.add(egui::DragValue::new(&mut it.y).range(-sh..=2.0 * sh).speed(0.5).suffix(" mm")).changed();
            ui.end_row();
            ui.label(tr("Width")); changed |= ui.add(egui::DragValue::new(&mut it.w).range(1.0..=3.0 * sw).speed(0.5).suffix(" mm")).changed();
            ui.label(tr("Height")); changed |= ui.add(egui::DragValue::new(&mut it.h).range(1.0..=3.0 * sh).speed(0.5).suffix(" mm")).changed();
            ui.end_row();
        });
        let is_table = matches!(it.kind, CoverKind::InfoTable { .. } | CoverKind::ChapterTable { .. } | CoverKind::Barcode { .. });
        changed |= crate::rotation_field(ui, &mut it.rot);
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Place on"));
            for (name, z) in &zones {
                if ui.button(zone_label(*name)).clicked() {
                    let m = match *name { "la tranche" | "la tranche gauche" | "la tranche droite" => 1.0, "le disque" => 0.0, "le haut" | "le bas" => 2.0, _ => 8.0 };
                    (it.x, it.y, it.w, it.h) = (z.0 + m, z.1 + m, (z.2 - 2.0 * m).max(1.0), (z.3 - 2.0 * m).max(1.0));
                    if matches!(*name, "la tranche" | "la tranche gauche" | "la tranche droite") && !is_table && !bdauthor_core::rotate::is_rotated(it.rot) { it.rot = 90.0; }
                    // element tourne plutot debout (entre 45 et 135 degres) : son cadre a plat est couche, pour remplir la zone
                    let a = bdauthor_core::rotate::norm(it.rot).to_radians();
                    if a.sin().abs() > a.cos().abs() {
                        let (cx, cy) = (it.x + it.w / 2.0, it.y + it.h / 2.0);
                        (it.w, it.h) = (it.h, it.w);
                        (it.x, it.y) = (cx - it.w / 2.0, cy - it.h / 2.0);
                    }
                    changed = true;
                }
            }
        });
        ui.horizontal(|ui| {
            if ui.button(tr("Center horizontally")).clicked() { it.x = (tw - it.w) / 2.0; changed = true; }
            if ui.button(tr("Center vertically")).clicked() { it.y = (th - it.h) / 2.0; changed = true; }
        });
        crate::help(ui, tr("Automatic fields: {titre}, {liste_videos}, {nb_videos}, {duree_totale}, {nb_chapitres}, {annee}, filled from the project."));
        if checkpoint { self.cover_checkpoint(); }
        changed
    }

    /// Couleurs d'impression du projet, preparees une fois (profil lu, conversions precalculees) et gardees tant que le reglage et
    /// le fichier du profil ne changent pas ; avec l'epreuvage a l'ecran s'il est possible.
    fn print_output(&mut self) -> Result<(ColorOut, Option<std::sync::Arc<Proof>>), String> {
        let pc = self.model.print.clone();
        if !pc.cmyk { return Ok((ColorOut::Rgb, None)); }
        let base = self.base_dir();
        let path = pc.profile_path(&base);
        let stamp = path.as_ref().and_then(|p| std::fs::metadata(p).ok()).map(|m| (m.len(), m.modified().ok()));
        let key = format!("{:?}|{:?}|{:?}", path, stamp, pc.intent);
        if let Some((k, r)) = &self.cover_print_cache {
            if *k == key { return r.clone(); }
        }
        let r = pc.output(&base).map(|c| {
            let proof = match &c { ColorOut::Cmyk(t) => Proof::new(t).map(std::sync::Arc::new), ColorOut::Rgb => None };
            (c, proof)
        });
        self.cover_print_cache = Some((key, r.clone()));
        r
    }

    /// Epreuvage a appliquer a l'apercu (case cochee, CMJN avec un profil qui le permet).
    fn cover_proof_now(&mut self) -> Option<std::sync::Arc<Proof>> {
        if !self.cover_proof || !self.model.print.cmyk { return None; }
        self.print_output().ok().and_then(|(_, p)| p)
    }

    /// Reglages des couleurs d'impression (communs a la jaquette et a l'etiquette).
    fn print_color_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        let before = (self.model.print.clone(), self.cover_proof);
        egui::CollapsingHeader::new(tr("Print colors")).default_open(false).show(ui, |ui| {
            ui.horizontal(|ui| {
                changed |= ui.radio_value(&mut self.model.print.cmyk, false, tr("RGB (sRGB)")).on_hover_text(tr("For home printing, online photo printing and screens: the files are tagged sRGB")).changed();
                changed |= ui.radio_value(&mut self.model.print.cmyk, true, tr("CMYK (print shop)")).on_hover_text(tr("For offset or professional digital printing: the image is converted into the four inks of the press")).changed();
            });
            if self.model.print.cmyk {
                changed |= crate::file_row(ui, tr("ICC profile:"), &mut self.model.print.profile, tr("(none: approximate conversion)"), tr("ICC profiles"), &ICC_EXT);
                ui.horizontal(|ui| {
                    ui.label(tr("Rendering intent"));
                    egui::ComboBox::from_id_salt("intention_rendu").selected_text(self.model.print.intent.label()).show_ui(ui, |ui| {
                        for i in Intent::ALL { changed |= ui.selectable_value(&mut self.model.print.intent, i, i.label()).changed(); }
                    });
                });
                match self.print_output() {
                    Ok((ColorOut::Cmyk(t), proof)) => {
                        match t.profile() {
                            Some(p) => { ui.label(egui::RichText::new(trf!("Profile: {}", p.name())).weak()); }
                            None => { ui.colored_label(Color32::from_rgb(220, 150, 40), tr("Without a profile, the conversion is only approximate: ask your printer for their ICC profile (for example ISO Coated v2 / PSO Coated v3 for European offset, GRACoL or SWOP in North America).")); }
                        }
                        ui.add_enabled_ui(proof.is_some(), |ui| {
                            ui.checkbox(&mut self.cover_proof, tr("Preview the print colors on screen")).on_hover_text(tr("Soft proof: the preview shows the colors as the profile will print them (colors out of the press gamut look duller). Editing is unchanged."));
                        });
                    }
                    Ok(_) => {}
                    Err(e) => { ui.colored_label(Color32::from_rgb(220, 80, 60), e); }
                }
                crate::help(ui, tr("The PDF is converted to CMYK with the profile and written as PDF/X-1a (profile embedded as output intent, trim and bleed boxes, crop marks in black only), the format print shops expect. The image export becomes a CMYK TIFF. Rich blacks and the ink limit come from the profile."));
            }
        });
        if (self.model.print.clone(), self.cover_proof) != before { self.cover_gen += 1; }
        changed
    }

    /// Choisit le fichier puis lance le rendu et l'ecriture du PDF dans un fil separe.
    fn cover_export(&mut self, kind: ExportKind) {
        let name = if self.cover_page == 0 { "jaquette" } else { "etiquette" };
        let what = if self.cover_page == 0 { tr("Cover") } else { tr("Label") };
        let suffix = if self.model.print.cmyk { "_cmjn" } else { "" };
        let (ext, label, file) = match kind {
            ExportKind::Pdf => ("pdf", "PDF", format!("{name}{suffix}.pdf")),
            ExportKind::A4 => ("pdf", "PDF", format!("{name}_A4{suffix}.pdf")),
            ExportKind::Png { .. } => ("png", "PNG", format!("{name}.png")),
            ExportKind::Tiff { .. } => ("tif", "TIFF", format!("{name}{suffix}.tif")),
        };
        // profil lu avant de demander le fichier : une erreur de profil se voit tout de suite
        let color = match self.print_output() {
            Ok((c, _)) => c,
            Err(e) => { self.notice = trf!("Export failed: {}", e); return; }
        };
        let Some(path) = rfd::FileDialog::new().add_filter(label, &[ext]).set_file_name(file).save_file() else { return };
        if let Err(e) = &self.renderer { self.notice = trf!("Export failed: {}", e); return; }
        self.cover_frames_now();
        let (base, vars) = (self.base_dir(), self.cover_vars());
        let (tx, rx) = channel();
        if self.cover_page == 0 { spawn_export(self.model.cover.clone(), kind, color, what, base, vars, path, tx); }
        else { spawn_export(self.model.label.clone(), kind, color, what, base, vars, path, tx); }
        self.cover_export_rx = Some(rx);
        self.notice = tr("Exporting…").into();
    }

    fn cover_central(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // avant de sortir la feuille du modele (`take` ci-dessous) : l'extraction a besoin de voir les elements
        if self.cover_frames_poll(ctx) { self.cover_gen += 1; }
        if self.cover_page == 0 {
            let mut d = std::mem::take(&mut self.model.cover);
            self.sheet_central(ui, ctx, &mut d);
            self.model.cover = d;
        } else {
            let mut d = std::mem::take(&mut self.model.label);
            self.sheet_central(ui, ctx, &mut d);
            self.model.label = d;
        }
    }

    fn sheet_central(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, doc: &mut dyn SheetDoc) {
        // apercu regenere quand le document, les champs automatiques ou la finesse necessaire ont change
        let vars = self.cover_vars();
        if vars != self.cover_vars_seen {
            self.cover_vars_seen = vars.clone();
            self.cover_gen += 1;
        }
        let (sw, sh) = doc.sheet_mm();
        let bleed = doc.bleed_mm() as f32;
        let avail = ui.available_size();
        let area = vec2(avail.x, (avail.y - 54.0).max(120.0));
        let vp_size = vec2((area.x - RULER_W).max(50.0), (area.y - RULER_H).max(50.0));
        // echelle « page entiere dans la fenetre » (points par mm) ; le zoom la multiplie
        let k0 = ((vp_size.x - 16.0) / sw as f32).min((vp_size.y - 16.0) / sh as f32).max(0.2);
        let real = 96.0_f32 / 25.4; // points par mm a la taille reelle (ecran a 96 dpi)
        ui.horizontal(|ui| {
            let z = self.cover_zoom;
            if ui.small_button("−").on_hover_text(tr("Zoom out")).clicked() { let nz = (z / 1.25).max(0.25); self.cover_pan *= nz / z; self.cover_zoom = nz; }
            if ui.small_button("+").on_hover_text(tr("Zoom in")).clicked() { let nz = (z * 1.25).min(16.0); self.cover_pan *= nz / z; self.cover_zoom = nz; }
            if ui.small_button(tr("Fit")).on_hover_text(tr("Whole sheet in the window")).clicked() { self.cover_zoom = 1.0; self.cover_pan = egui::Vec2::ZERO; }
            if ui.small_button("1:1").on_hover_text(tr("Actual size (approximate: screen assumed at 96 dpi)")).clicked() { self.cover_zoom = (real / k0).clamp(0.25, 16.0); self.cover_pan = egui::Vec2::ZERO; }
            ui.label(format!("{:.0} %", k0 * self.cover_zoom / real * 100.0)).on_hover_text(tr("100% = actual size"));
            ui.separator();
            ui.selectable_value(&mut self.cover_inch, false, "mm");
            ui.selectable_value(&mut self.cover_inch, true, "pouces");
            ui.separator();
            ui.checkbox(&mut self.cover_snap, tr("Snap")).on_hover_text(tr("While moving or resizing, the edges and centers snap to the guides of the sheet and to the other visible items (magenta lines). Alt: temporarily off."));
            ui.checkbox(&mut self.cover_grid, tr("Grid")).on_hover_text(tr("Moved and resized edges snap to a grid of this step (Alt: temporarily off)"));
            if self.cover_grid {
                let (mut v, unit, spd) = if self.cover_inch { (self.cover_grid_mm / 25.4, " in", 0.005) } else { (self.cover_grid_mm, " mm", 0.1) };
                if ui.add(egui::DragValue::new(&mut v).range(0.02..=100.0).speed(spd).suffix(unit)).on_hover_text(tr("Grid step")).changed() {
                    self.cover_grid_mm = (if self.cover_inch { v * 25.4 } else { v }).clamp(0.5, 100.0);
                }
            }
            ui.separator();
            // couleurs de l'editeur (gardees dans la configuration) : fond autour de la feuille, reperes des bords et des plis
            let mut cfg_changed = false;
            ui.label(tr("Background:"));
            cfg_changed |= crate::color_button_alpha(ui, &mut self.cfg.cover_bg).on_hover_text(tr("Color around the sheet in the editor (not printed)")).changed();
            ui.label(tr("Guides:"));
            cfg_changed |= crate::color_button_alpha(ui, &mut self.cfg.cover_guide).on_hover_text(tr("Color of the trim and fold lines between back, spine and front (not printed)")).changed();
            if ui.small_button(tr("Default colors")).clicked() { self.cfg.cover_bg = crate::COVER_BG; self.cfg.cover_guide = crate::COVER_GUIDE; cfg_changed = true; }
            if cfg_changed { self.cfg.save(); }
            crate::help(ui, tr("Wheel: zoom · wheel click, right button held (or Space + drag): pan the view"));
        });
        let (resp, full_painter) = ui.allocate_painter(area, Sense::click_and_drag());
        let full = resp.rect;
        let viewport = Rect::from_min_max(full.min + vec2(RULER_W, RULER_H), full.max);
        // deplacement (clic molette, clic droit maintenu ou Espace + bouton gauche) et zoom a la molette, centre sur le curseur
        // en edition du texte sur la feuille, la feuille a le focus clavier : seuls les boutons de la souris deplacent la vue
        let sheet_focus = self.cover_text_edit.is_some() && ctx.memory(|m| m.has_focus(resp.id));
        let panning = (resp.hovered() || self.cover_panning)
            && ((!ctx.wants_keyboard_input() && ctx.input(|i| i.key_down(Key::Space) && i.pointer.primary_down()))
                || ((!ctx.wants_keyboard_input() || sheet_focus) && ctx.input(|i| i.pointer.middle_down() || i.pointer.secondary_down())));
        let skip_input = panning || self.cover_panning;
        self.cover_panning = panning;
        if panning {
            self.cover_pan += ctx.input(|i| i.pointer.delta());
            ctx.set_cursor_icon(CursorIcon::Grabbing);
        }
        let hover_vp = resp.hover_pos().filter(|p| viewport.contains(*p));
        if let Some(ptr) = hover_vp {
            let (scroll, zd) = ctx.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            let f = (scroll * 0.0015).exp() * zd;
            if (f - 1.0).abs() > 1e-4 {
                let z = self.cover_zoom;
                let nz = (z * f).clamp(0.25, 16.0);
                let c0 = viewport.center() + self.cover_pan;
                self.cover_pan = (ptr - (ptr - c0) * (nz / z)) - viewport.center();
                self.cover_zoom = nz;
                ctx.input_mut(|i| i.smooth_scroll_delta = egui::Vec2::ZERO);
            }
        }
        let k = k0 * self.cover_zoom;
        let half = (viewport.size() + vec2(sw as f32 * k, sh as f32 * k)) * 0.5 - vec2(40.0, 40.0);
        self.cover_pan = vec2(self.cover_pan.x.clamp(-half.x.max(0.0), half.x.max(0.0)), self.cover_pan.y.clamp(-half.y.max(0.0), half.y.max(0.0)));
        let rect = Rect::from_center_size(viewport.center() + self.cover_pan, vec2(sw as f32 * k, sh as f32 * k));
        // finesse de l'apercu selon le zoom : 96, 144 ou 192 dpi
        let need = k * ctx.pixels_per_point() * 25.4;
        // paliers de resolution ; le plus petit suffisant (a 15 % pres). Jusqu'a 192 dpi la feuille entiere est rendue ; au-dela,
        // seule la zone visible (avec une marge pour le deplacement de la vue) l'est, ce qui garde la nettete a tous les zooms
        let want_dpi = [PREVIEW_DPI, 144, 192, 288, 384, 576, 768, 1152, 1536, 2304, 3072].into_iter()
            .find(|&d| d as f32 * 1.15 >= need)
            .unwrap_or(3072);
        let region_mode = want_dpi > 192;
        // zone visible de la feuille (mm, fond perdu compris)
        let vis = viewport.intersect(rect);
        let vmm = if vis.is_positive() { Some(((vis.min - rect.min) / k, (vis.max - rect.min) / k)) } else { None };
        // texture actuelle : (dpi, x, y, largeur, hauteur) en pixels de la feuille a ce dpi ; largeur 0 = feuille entiere
        let tex_id = egui::Id::new("cover_tex_region");
        let cur: Option<(u32, i32, i32, i32, i32)> = ctx.data(|d| d.get_temp(tex_id));
        let covers = |c: &(u32, i32, i32, i32, i32)| {
            if !region_mode { return c.3 == 0; }
            let Some((a, z)) = vmm else { return true };
            let f = 25.4 / c.0 as f32;
            c.3 > 0 && c.0 == want_dpi && a.x >= c.1 as f32 * f && a.y >= c.2 as f32 * f && z.x <= (c.1 + c.3) as f32 * f && z.y <= (c.2 + c.4) as f32 * f
        };
        // pendant un zoom : on garde l'ancienne texture (agrandie) et on ne re-rend au bon palier qu'une fois le zoom arrete
        let zoom_wait = {
            let id = egui::Id::new("cover_zoom_moved");
            let now = ctx.input(|i| i.time);
            let (z0, t0) = ctx.data(|d| d.get_temp::<(f32, f64)>(id)).unwrap_or((self.cover_zoom, f64::NEG_INFINITY));
            let t = if (z0 - self.cover_zoom).abs() > 1e-6 { now } else { t0 };
            ctx.data_mut(|d| d.insert_temp(id, (self.cover_zoom, t)));
            let left = 0.15 - (now - t);
            let wait = left > 0.0 && self.cover_gen == self.cover_seen && self.cover_tex.is_some();
            if wait && (self.cover_tex_dpi != want_dpi || !cur.as_ref().is_some_and(covers)) { ctx.request_repaint_after(std::time::Duration::from_secs_f64(left + 0.01)); }
            wait
        };
        // epreuvage a l'ecran (couleurs d'impression CMJN) applique aux images de l'apercu
        let proof = self.cover_proof_now();
        // resultat du thread de rendu (zone visible a fort zoom) : texture, resolution et zone a jour
        let worker = sheet_worker();
        let mut done = None;
        while let Ok(d) = worker.rx.lock().unwrap().try_recv() { done = Some(d); }
        if let Some(d) = done {
            let ok = d.img.is_some();
            if let Some((mut img, (ox, oy))) = d.img {
                if let Some(p) = &proof { p.apply(&mut img); }
                let ci = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.data);
                match &mut self.cover_tex {
                    Some(t) => t.set(ci, egui::TextureOptions::LINEAR),
                    None => self.cover_tex = Some(ctx.load_texture("jaquette", ci, egui::TextureOptions::LINEAR)),
                }
                ctx.data_mut(|dd| dd.insert_temp(tex_id, (d.key.1, ox, oy, img.width as i32, img.height as i32)));
                self.cover_seen = d.key.0;
                self.cover_tex_dpi = d.key.1;
            }
            // demande terminee ; en cas d'echec elle reste notee pour ne pas etre relancee en boucle
            let mut last = worker.last.lock().unwrap();
            if ok && *last == Some(d.key) { *last = None; }
        }
        let cur: Option<(u32, i32, i32, i32, i32)> = ctx.data(|d| d.get_temp(tex_id));
        let stale = self.cover_gen != self.cover_seen || self.cover_tex.is_none() || self.cover_tex_dpi != want_dpi || !cur.as_ref().is_some_and(covers);
        if !zoom_wait && stale {
            let base = self.base_dir();
            if let Ok(r) = &self.renderer {
                if region_mode {
                    // demande au thread (la mise en page, quasi instantanee, est calculee ici) sauf si elle est deja en cours
                    let want = vmm.map(|(a, z)| {
                        // marge de 35 % de la zone visible de chaque cote
                        let (mx, my) = ((z.x - a.x) * 0.35, (z.y - a.y) * 0.35);
                        let f = want_dpi as f32 / 25.4;
                        let (x0, y0) = (((a.x - mx) * f).floor() as i32, ((a.y - my) * f).floor() as i32);
                        (x0, y0, (((z.x + mx) * f).ceil() as i32 - x0), (((z.y + my) * f).ceil() as i32 - y0))
                    });
                    let key = (self.cover_gen, want_dpi, want);
                    let mut last = worker.last.lock().unwrap();
                    if *last != Some(key) {
                        let layout = doc.layout_with(want_dpi, &base, &vars);
                        if worker.tx.lock().unwrap().send(SheetJob { key, layout, ctx: ctx.clone() }).is_ok() { *last = Some(key); }
                    }
                } else if let Ok((mut img, _)) = r.render_sheet_region(&*doc, want_dpi, &base, &vars, None) {
                    if let Some(p) = &proof { p.apply(&mut img); }
                    let ci = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.data);
                    match &mut self.cover_tex {
                        Some(t) => t.set(ci, egui::TextureOptions::LINEAR),
                        None => self.cover_tex = Some(ctx.load_texture("jaquette", ci, egui::TextureOptions::LINEAR)),
                    }
                    ctx.data_mut(|d| d.insert_temp(tex_id, (want_dpi, 0, 0, 0, 0)));
                    self.cover_seen = self.cover_gen;
                    self.cover_tex_dpi = want_dpi;
                }
            }
            if !region_mode { self.cover_seen = self.cover_gen; self.cover_tex_dpi = want_dpi; }
        }
        let painter = full_painter.with_clip_rect(viewport);
        let bg = self.cfg.cover_bg;
        painter.rect_filled(viewport, 0.0, Color32::from_rgba_unmultiplied(bg[0], bg[1], bg[2], bg[3]));
        let tex_rect = match ctx.data(|d| d.get_temp::<(u32, i32, i32, i32, i32)>(tex_id)) {
            Some((d, x, y, w, h)) if w > 0 => {
                let f = 25.4 / d as f32 * k;
                Rect::from_min_size(rect.min + vec2(x as f32 * f, y as f32 * f), vec2(w as f32 * f, h as f32 * f))
            }
            _ => rect,
        };
        match &self.cover_tex {
            Some(t) => painter.image(t.id(), tex_rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE),
            None => painter.rect_filled(rect, 0.0, Color32::from_gray(30)),
        };
        let origin = rect.min;
        let to_screen = |x: f64, y: f64| pos2(origin.x + (x as f32 + bleed) * k, origin.y + (y as f32 + bleed) * k);
        let to_mm = |p: egui::Pos2| (((p.x - origin.x) / k - bleed) as f64, ((p.y - origin.y) / k - bleed) as f64);
        // cadre tourne d'un element a l'ecran : coins haut gauche, haut droit, bas droit, bas gauche
        let quad = |it: &CoverItem| -> [egui::Pos2; 4] {
            bdauthor_core::rotate::corners((it.x, it.y, it.w, it.h), item_angle(it)).map(|(x, y)| to_screen(x, y))
        };
        // point (u, v) du cadre a plat (fractions), une fois tourne, a l'ecran
        let spot = |it: &CoverItem, u: f64, v: f64| { let (x, y) = bdauthor_core::rotate::frame_point((it.x, it.y, it.w, it.h), item_angle(it), u, v); to_screen(x, y) };
        // poignees de redimensionnement (numero, position ecran) : coins, puis milieux des bords assez longs a l'ecran
        let handle_spots = |it: &CoverItem| -> Vec<(u8, egui::Pos2)> {
            let mut v = vec![(1u8, spot(it, 0.0, 0.0)), (2, spot(it, 1.0, 0.0)), (3, spot(it, 0.0, 1.0)), (4, spot(it, 1.0, 1.0))];
            if it.h as f32 * k >= EDGE_HANDLE_MIN { v.extend([(7u8, spot(it, 0.0, 0.5)), (8, spot(it, 1.0, 0.5))]); }
            if it.w as f32 * k >= EDGE_HANDLE_MIN { v.extend([(9u8, spot(it, 0.5, 0.0)), (10, spot(it, 0.5, 1.0))]); }
            v
        };
        // poignee de rotation (et pied de sa tige) : au-dessus du milieu du bord haut dans le sens de l'element, ou sous le bord bas
        // si elle sortirait de la vue
        let rot_handle = |it: &CoverItem| -> (egui::Pos2, egui::Pos2) {
            let c = spot(it, 0.5, 0.5);
            let out = |b: egui::Pos2| { let d = b - c; let n = if d.length() > 0.5 { d.normalized() } else { vec2(0.0, -1.0) }; b + n * ROTATE_HANDLE_PX };
            let (top, bot) = (spot(it, 0.5, 0.0), spot(it, 0.5, 1.0));
            let h = out(top);
            if viewport.contains(h) { (h, top) } else { (out(bot), bot) }
        };
        // reperes : feuille rognee, pliages, cercles
        let gc = self.cfg.cover_guide;
        let guide = Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(gc[0], gc[1], gc[2], gc[3]));
        let (rects, lines, circles) = doc.guides();
        for (x, y, w, h) in rects { painter.rect_stroke(Rect::from_min_max(to_screen(x, y), to_screen(x + w, y + h)), 0.0, guide); }
        for (x1, y1, x2, y2) in lines { painter.line_segment([to_screen(x1, y1), to_screen(x2, y2)], guide); }
        for (cx, cy, r) in circles { painter.circle_stroke(to_screen(cx, cy), r as f32 * k, guide); }
        let selection = self.cover_selection(doc.items().len());
        // un seul element selectionne : poignees de redimensionnement
        let sel = if selection.len() == 1 { Some(selection[0]) } else { None };
        // zone de securite
        if self.cover_safe {
            let orange = Stroke::new(1.0_f32, Color32::from_rgb(255, 170, 60));
            let (srects, scircles) = doc.safe_guides();
            for (x, y, w, h) in srects {
                let pts = [to_screen(x, y), to_screen(x + w, y), to_screen(x + w, y + h), to_screen(x, y + h), to_screen(x, y)];
                painter.extend(egui::Shape::dashed_line(&pts, orange, 6.0, 4.0));
            }
            for (cx, cy, r) in scircles { painter.circle_stroke(to_screen(cx, cy), r as f32 * k, orange); }
        }
        // regles graduees (mm ou pouces), zero au coin haut gauche de la feuille rognee ; reperes du pointeur et de la selection
        {
            let top = Rect::from_min_max(pos2(viewport.min.x, full.min.y), pos2(viewport.max.x, viewport.min.y));
            let left = Rect::from_min_max(pos2(full.min.x, viewport.min.y), pos2(viewport.min.x, viewport.max.y));
            let band = if selection.is_empty() { None } else {
                let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
                for &i in &selection { let (bx, by, bw, bh) = item_bbox(&doc.items()[i]); x0 = x0.min(bx); y0 = y0.min(by); x1 = x1.max(bx + bw); y1 = y1.max(by + bh); }
                Some((to_screen(x0, y0), to_screen(x1, y1)))
            };
            draw_ruler(&full_painter, top, true, origin.x + bleed * k, k, self.cover_inch, hover_vp.map(|p| p.x), band.map(|b| (b.0.x, b.1.x)));
            draw_ruler(&full_painter, left, false, origin.y + bleed * k, k, self.cover_inch, hover_vp.map(|p| p.y), band.map(|b| (b.0.y, b.1.y)));
            let corner = Rect::from_min_max(full.min, viewport.min);
            full_painter.rect_filled(corner, 0.0, Color32::from_gray(38));
            full_painter.text(corner.center(), egui::Align2::CENTER_CENTER, if self.cover_inch { "in" } else { "mm" }, egui::FontId::proportional(9.0), Color32::from_gray(190));
        }
        let layers = doc.layers().clone();
        let usable = |it: &CoverItem| { let (v, l) = layer_state(&layers, it.layer); v && !l };
        // cadres des elements : poignees pour un element seul, tirets pour une selection multiple ; une ligne n'a que ses deux extremites
        for (i, it) in doc.items().iter().enumerate() {
            if !layer_state(&layers, it.layer).0 { continue; }
            let pts: Vec<egui::Pos2> = match it.line_ends() {
                Some((a, b)) => vec![to_screen(a.0, a.1), to_screen(b.0, b.1)],
                None => { let q = quad(it); vec![q[0], q[1], q[2], q[3], q[0]] }
            };
            let is_line = pts.len() == 2;
            if sel == Some(i) {
                if is_line {
                    painter.add(egui::Shape::line(pts.clone(), Stroke::new(1.0_f32, Color32::from_black_alpha(170))));
                } else {
                    painter.add(egui::Shape::line(pts.clone(), Stroke::new(2.5_f32, Color32::WHITE)));
                    // poignee de rotation : un rond relie au milieu du bord le plus proche
                    let (hc, base) = rot_handle(it);
                    painter.line_segment([base, hc], Stroke::new(3.0_f32, Color32::from_black_alpha(150)));
                    painter.line_segment([base, hc], Stroke::new(1.5_f32, Color32::WHITE));
                    painter.circle(hc, 6.0, Color32::WHITE, Stroke::new(1.0_f32, Color32::BLACK));
                }
                // coins, puis milieux des bords : redimensionnement pur dans un axe de l'element (si le cote est assez long)
                let corners: Vec<egui::Pos2> = if is_line { pts.clone() } else { handle_spots(it).into_iter().map(|(_, c)| c).collect() };
                for c in corners {
                    painter.rect_filled(Rect::from_center_size(c, vec2(9.0, 9.0)), 1.0, Color32::WHITE);
                    painter.rect_stroke(Rect::from_center_size(c, vec2(9.0, 9.0)), 1.0, Stroke::new(1.0_f32, Color32::BLACK));
                }
            } else if selection.contains(&i) {
                // selection multiple : meme rendu que l'editeur de menu (fond sombre + tirets clairs, visible sur tout decor)
                painter.add(egui::Shape::line(pts.clone(), Stroke::new(3.0_f32, Color32::from_black_alpha(170))));
                painter.extend(egui::Shape::dashed_line(&pts, Stroke::new(2.0_f32, Color32::WHITE), 7.0, 5.0));
            } else {
                painter.add(egui::Shape::line(pts, Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(120, 190, 255, 110))));
            }
        }
        // poignee sous le pointeur de l'element selectionne (coins 1..4, bords 7..10, rotation 11), 0 sinon
        let handle_at = |p: egui::Pos2, it: &CoverItem| -> u8 {
            if let Some((a, b)) = it.line_ends() {
                let (sa, sb) = (to_screen(a.0, a.1), to_screen(b.0, b.1));
                return if sa.distance(p) <= HANDLE_PX { 5 } else if sb.distance(p) <= HANDLE_PX { 6 } else { 0 };
            }
            if rot_handle(it).0.distance(p) <= HANDLE_PX { return 11; }
            handle_spots(it).into_iter().find(|(_, c)| c.distance(p) <= HANDLE_PX).map_or(0, |(h, _)| h)
        };
        let hit = |p: egui::Pos2, items: &[CoverItem]| -> Option<usize> {
            if !viewport.contains(p) { return None; }
            let (x, y) = to_mm(p);
            (0..items.len()).filter(|&i| {
                let it = &items[i];
                if !usable(it) { return false; }
                match it.line_ends() {
                    Some((a, b)) => {
                        let sw = match &it.kind { CoverKind::Shape { stroke_mm, .. } => *stroke_mm as f32 * k / 2.0, _ => 0.0 };
                        seg_dist(p, to_screen(a.0, a.1), to_screen(b.0, b.1)) <= sw.max(6.0)
                    }
                    None => bdauthor_core::rotate::contains((it.x, it.y, it.w, it.h), it.rot, (x, y), 0.0),
                }
            }).max_by_key(|&i| (items[i].layer, i))
        };
        // curseur
        // element tourne : les fleches de redimensionnement n'auraient pas le bon sens
        let tilted_sel = sel.and_then(|i| doc.items().get(i)).is_some_and(|it| bdauthor_core::rotate::is_rotated(it.rot) && it.line_ends().is_none());
        let icon_of = |h: u8| match h { 11 => CursorIcon::Alias, _ if tilted_sel => CursorIcon::Move, 7 | 8 => CursorIcon::ResizeHorizontal, 9 | 10 => CursorIcon::ResizeVertical, 1 | 4 => CursorIcon::ResizeNwSe, _ => CursorIcon::ResizeNeSw };
        if let Some(d) = &self.cover_drag {
            ctx.set_cursor_icon(if d.handle == 0 { CursorIcon::Grabbing } else if d.handle == 5 || d.handle == 6 { CursorIcon::Crosshair } else { icon_of(d.handle) });
        } else if let Some(p) = hover_vp {
            let h = sel.filter(|&i| usable(&doc.items()[i])).map(|i| handle_at(p, &doc.items()[i])).unwrap_or(0);
            if h == 5 || h == 6 { ctx.set_cursor_icon(CursorIcon::Crosshair); }
            else if h != 0 { ctx.set_cursor_icon(icon_of(h)); }
            else if hit(p, doc.items()).is_some() { ctx.set_cursor_icon(CursorIcon::Grab); }
        }
        let extend = ctx.input(|i| i.modifiers.shift || i.modifiers.command);
        let len = doc.items().len();
        // texte edite sur la feuille : toujours le seul element selectionne, utilisable, de type texte
        if let Some(ed) = self.cover_text_edit {
            let ok = ed.page == self.cover_page && self.cover_sel == Some(ed.item) && selection.len() == 1
                && doc.items().get(ed.item).is_some_and(|it| usable(it) && matches!(it.kind, CoverKind::Text { .. }));
            if !ok { self.cover_text_edit = None; }
        }
        let tgeom = self.cover_text_edit.map(|ed| self.sheet_text_geom(&*doc, ed.item, &vars)).unwrap_or_default();
        // cadre du texte edite (tourne avec lui) : le point ecran est-il dedans (a `pad` points pres) ?
        let in_edit = |p: egui::Pos2, pad: f32| -> bool {
            let Some(ed) = self.cover_text_edit else { return false };
            let it = &doc.items()[ed.item];
            bdauthor_core::rotate::contains((it.x, it.y, it.w, it.h), it.rot, to_mm(p), (pad / k) as f64)
        };
        // clic ou glisser dans le cadre du texte edite (hors poignees) : curseur et selection
        let press = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos());
        let text_press = match (self.cover_text_edit, press) {
            (Some(ed), Some(p)) => in_edit(p, 2.0) && handle_at(p, &doc.items()[ed.item]) == 0,
            _ => false,
        };
        if let Some(p) = hover_vp { if in_edit(p, 0.0) && self.cover_drag.is_none() { ctx.set_cursor_icon(CursorIcon::Text); } }
        // debut : poignee de l'element selectionne ; sinon element sous la souris (Maj/Ctrl : s'ajoute a la selection) ; sinon rectangle de selection
        if skip_input {
            self.cover_drag = None;
            self.cover_marquee = None;
        } else if text_press && (resp.drag_started() || resp.clicked()) {
            let shift = ctx.input(|i| i.modifiers.shift);
            let started = resp.drag_started();
            let p = if started { press } else { resp.interact_pointer_pos() };
            if let (Some(ed), Some(p)) = (self.cover_text_edit.as_mut(), p) {
                let r = tgeom.hit(p, &to_screen).unwrap_or(ed.caret);
                if !started && resp.double_clicked() {
                    if let CoverKind::Text { text, .. } = &doc.items()[ed.item].kind {
                        let (a, b) = word_around(text, r);
                        (ed.anchor, ed.caret) = (a, b);
                    }
                } else {
                    ed.caret = r;
                    if !shift { ed.anchor = r; }
                    ed.dragging = started;
                }
                ed.goal = None;
            }
            resp.request_focus();
        } else if resp.drag_started() {
            self.cover_text_edit = None;
            if let Some(p) = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos()) {
                let mut target = None;
                if let Some(i) = sel.filter(|&i| usable(&doc.items()[i])) {
                    let h = handle_at(p, &doc.items()[i]);
                    if h != 0 { target = Some((i, h)); }
                }
                if target.is_none() {
                    if let Some(i) = hit(p, doc.items()) {
                        if !selection.contains(&i) {
                            if extend { let mut v = selection.clone(); v.push(i); self.cover_set_selection(v, i); } else { self.cover_select_only(Some(i)); }
                        }
                        target = Some((i, 0));
                    }
                }
                match target {
                    Some((i, h)) => {
                        let group: Vec<(usize, (f64, f64, f64, f64))> = if h == 0 {
                            self.cover_selection(len).into_iter().filter(|&j| usable(&doc.items()[j])).map(|j| { let it = &doc.items()[j]; (j, (it.x, it.y, it.w, it.h)) }).collect()
                        } else { Vec::new() };
                        let it = &doc.items()[i];
                        self.cover_drag = Some(CoverDrag { item: i, handle: h, orig: (it.x, it.y, it.w, it.h), rot0: it.rot, start: to_mm(p), group, fixed: it.line_ends().map(|(a, b)| if h == 5 { b } else { a }).unwrap_or((0.0, 0.0)) });
                    }
                    None => if viewport.contains(p) {
                        let base = if extend { selection.clone() } else { Vec::new() };
                        if !extend { self.cover_select_only(None); }
                        self.cover_marquee = Some((to_mm(p), base));
                    }
                }
            }
        } else if resp.clicked() {
            self.cover_text_edit = None;
            if let Some(p) = resp.interact_pointer_pos() {
                match hit(p, doc.items()) {
                    Some(i) if extend => {
                        let mut v = selection.clone();
                        if let Some(k) = v.iter().position(|&e| e == i) { v.remove(k); } else { v.push(i); }
                        match v.last().copied() { Some(last) => self.cover_set_selection(v, last), None => self.cover_select_only(None) }
                    }
                    Some(i) => self.cover_select_only(Some(i)),
                    None => if !extend && viewport.contains(p) { self.cover_select_only(None); },
                }
                // double clic sur une image de video : ouvre la fenetre de choix de l'image (comme « Choisir l'image… » du panneau)
                if resp.double_clicked() && !extend {
                    if let Some(i) = hit(p, doc.items()) {
                        if matches!(&doc.items()[i].kind, CoverKind::VideoImage { frame } if frame.video.is_some()) {
                            self.cover_frame_request = Some((self.cover_page as usize, i));
                        }
                        // double clic sur un texte : edition sur la feuille, le mot double-clique selectionne
                        if let CoverKind::Text { text, .. } = &doc.items()[i].kind {
                            let g = self.sheet_text_geom(&*doc, i, &vars);
                            let r = g.hit(p, &to_screen).unwrap_or(text.chars().count());
                            let (a, b) = word_around(text, r);
                            self.cover_text_edit = Some(SheetTextEdit { page: self.cover_page, item: i, caret: b, anchor: a, dragging: false, goal: None, focused: true });
                            resp.request_focus();
                        }
                    }
                }
            }
        }
        // selection a la souris dans le texte edite
        if let Some(ed) = self.cover_text_edit.as_mut() {
            if ed.dragging {
                if let Some(p) = resp.interact_pointer_pos().filter(|_| resp.dragged()) {
                    if let Some(r) = tgeom.hit(p, &to_screen) { ed.caret = r; }
                }
                if resp.drag_stopped() || !ctx.input(|i| i.pointer.primary_down()) { ed.dragging = false; }
            }
        }
        // en cours : la position est toujours calculee depuis le point de depart, sans derive
        let mut snapped: (Option<f64>, Option<f64>) = (None, None);
        if resp.dragged() && !skip_input {
            if let (Some(d), Some(p)) = (self.cover_drag.clone(), resp.interact_pointer_pos()) {
                if d.item < len && d.handle == 11 {
                    // rotation : angle de depart + angle parcouru autour du centre (Maj : pas de 15 degres ; sinon aimantation a 0, 90,
                    // 180 et -90 degres a 3 degres pres, sauf avec Alt)
                    use bdauthor_core::rotate as rt;
                    let c = rt::center(d.orig);
                    let a = rt::norm(d.rot0 + rt::handle_angle(c, to_mm(p)) - rt::handle_angle(c, d.start));
                    let a = if ctx.input(|i| i.modifiers.shift) { rt::snap(a, 15.0) } else if !ctx.input(|i| i.modifiers.alt) && (a - rt::snap(a, 90.0)).abs() <= 3.0 { rt::snap(a, 90.0) } else { a };
                    let it = &mut doc.items_mut()[d.item];
                    if it.rot != a { it.rot = a; self.cover_changed(); }
                } else if d.item < len && (d.handle < 5 || d.handle >= 7) {
                    let (mx, my) = to_mm(p);
                    // element tourne : le glissement d'une poignee est mesure dans les axes de l'element
                    let tilted = bdauthor_core::rotate::is_rotated(d.rot0) && d.handle != 0;
                    let (dx, dy) = bdauthor_core::rotate::to_local_vec((mx - d.start.0, my - d.start.1), if tilted { d.rot0 } else { 0.0 });
                    let (x, y, w, h) = d.orig;
                    let (nx, ny, nw, nh) = match d.handle {
                        0 => (x + dx, y + dy, w, h),
                        1 => { let nw = (w - dx).max(MIN_MM); let nh = (h - dy).max(MIN_MM); (x + w - nw, y + h - nh, nw, nh) }
                        2 => { let nw = (w + dx).max(MIN_MM); let nh = (h - dy).max(MIN_MM); (x, y + h - nh, nw, nh) }
                        3 => { let nw = (w - dx).max(MIN_MM); let nh = (h + dy).max(MIN_MM); (x + w - nw, y, nw, nh) }
                        7 => { let nw = (w - dx).max(MIN_MM); (x + w - nw, y, nw, h) }
                        8 => (x, y, (w + dx).max(MIN_MM), h),
                        9 => { let nh = (h - dy).max(MIN_MM); (x, y + h - nh, w, nh) }
                        10 => (x, y, w, (h + dy).max(MIN_MM)),
                        _ => (x, y, (w + dx).max(MIN_MM), (h + dy).max(MIN_MM)),
                    };
                    // Maj : coin tire en gardant les proportions d'origine (le coin oppose reste fixe)
                    let proportional = (1..=4).contains(&d.handle) && ctx.input(|i| i.modifiers.shift) && w > 0.0 && h > 0.0;
                    let (mut nx, mut ny, mut nw, mut nh) = if proportional {
                        let s = (nw / w).max(nh / h).max(MIN_MM / w).max(MIN_MM / h);
                        let (rw, rh) = (w * s, h * s);
                        (if d.handle == 1 || d.handle == 3 { x + w - rw } else { x }, if d.handle == 1 || d.handle == 2 { y + h - rh } else { y }, rw, rh)
                    } else { (nx, ny, nw, nh) };
                    // element tourne redimensionne : le cadre calcule dans ses axes est replace (le cote oppose reste fixe), sans aimantation
                    if tilted { (nx, ny, nw, nh) = bdauthor_core::rotate::place_local(d.orig, d.rot0, (nx, ny, nw, nh)); }
                    // element tourne deplace : c'est son rectangle englobant qui s'aimante et suit la grille
                    let spin = if d.handle == 0 { d.rot0 } else { 0.0 };
                    let frame = (nx, ny, nw, nh);
                    if !tilted { (nx, ny, nw, nh) = bdauthor_core::rotate::bbox(frame, spin); }
                    let bb0 = (nx, ny);
                    // aimantation (Alt : desactivee) sur les reperes de la feuille et les bords et centres des autres elements
                    if self.cover_snap && !proportional && !tilted && !ctx.input(|i| i.modifiers.alt) {
                        let (mut xs, mut ys) = doc.snap_lines();
                        for (j, it) in doc.items().iter().enumerate() {
                            if j == d.item || d.group.iter().any(|g| g.0 == j) || !layer_state(&layers, it.layer).0 { continue; }
                            let (bx, by, bw, bh) = item_bbox(it);
                            xs.extend([bx, bx + bw / 2.0, bx + bw]);
                            ys.extend([by, by + bh / 2.0, by + bh]);
                        }
                        let (r2, gx, gy) = bdauthor_core::cover::snap_rect(d.handle, (nx, ny, nw, nh), &xs, &ys, 6.0 / k as f64);
                        (nx, ny, nw, nh) = r2;
                        snapped = (gx, gy);
                    }
                    // grille : les bords deplaces s'alignent sur le pas (sauf sur un axe deja aimante a un repere ; Alt : desactivee)
                    if self.cover_grid && !proportional && !tilted && !ctx.input(|i| i.modifiers.alt) {
                        let st = self.cover_grid_mm.max(0.1);
                        let g = |v: f64| (v / st).round() * st;
                        let (left, right, top, bottom) = (nx, nx + nw, ny, ny + nh);
                        use bdauthor_core::cover::Edges;
                        let (ex, ey) = bdauthor_core::cover::handle_edges(d.handle);
                        if snapped.0.is_none() {
                            match ex { Edges::Both => nx = g(nx), Edges::Near => { nx = g(left); nw = (right - nx).max(MIN_MM); } Edges::Far => { nw = (g(right) - nx).max(MIN_MM); } Edges::None => {} }
                        }
                        if snapped.1.is_none() {
                            match ey { Edges::Both => ny = g(ny), Edges::Near => { ny = g(top); nh = (bottom - ny).max(MIN_MM); } Edges::Far => { nh = (g(bottom) - ny).max(MIN_MM); } Edges::None => {} }
                        }
                    }
                    // deplacement d'un element tourne : le cadre suit le decalage de son rectangle englobant
                    if !tilted && bdauthor_core::rotate::is_rotated(spin) { (nx, ny, nw, nh) = (frame.0 + nx - bb0.0, frame.1 + ny - bb0.1, frame.2, frame.3); }
                    let r = |v: f64| (v * 100.0).round() / 100.0;
                    let items = doc.items_mut();
                    let moved = (items[d.item].x, items[d.item].y, items[d.item].w, items[d.item].h) != (r(nx), r(ny), r(nw), r(nh));
                    if moved {
                        let (ddx, ddy) = (r(nx) - x, r(ny) - y);
                        if d.handle == 0 && !d.group.is_empty() {
                            for (j, o) in &d.group { if *j < len { items[*j].x = r(o.0 + ddx); items[*j].y = r(o.1 + ddy); } }
                        }
                        let it = &mut items[d.item];
                        (it.x, it.y, it.w, it.h) = (r(nx), r(ny), r(nw), r(nh));
                        self.cover_changed();
                    }
                }
            }
        }
        // extremite d'une ligne deplacee : libre, aimantee (Alt : non) ou, avec Maj, par pas de 45 degres autour de l'autre extremite
        if resp.dragged() && !skip_input {
            if let (Some(d), Some(p)) = (self.cover_drag.clone(), resp.interact_pointer_pos()) {
                if d.item < len && (d.handle == 5 || d.handle == 6) {
                    let (mut mx, mut my) = to_mm(p);
                    let (fx, fy) = d.fixed;
                    if ctx.input(|i| i.modifiers.shift) {
                        let (ddx, ddy) = (mx - fx, my - fy);
                        let step = std::f64::consts::FRAC_PI_4;
                        let ang = (ddy.atan2(ddx) / step).round() * step;
                        let len_mm = ddx.hypot(ddy);
                        (mx, my) = (fx + len_mm * ang.cos(), fy + len_mm * ang.sin());
                    } else if self.cover_snap && !ctx.input(|i| i.modifiers.alt) {
                        let (mut xs, mut ys) = doc.snap_lines();
                        for (j, it) in doc.items().iter().enumerate() {
                            if j == d.item || !layer_state(&layers, it.layer).0 { continue; }
                            let (bx, by, bw, bh) = item_bbox(it);
                            xs.extend([bx, bx + bw / 2.0, bx + bw]);
                            ys.extend([by, by + bh / 2.0, by + bh]);
                        }
                        // l'autre extremite compte aussi : lignes parfaitement horizontales ou verticales
                        xs.push(fx);
                        ys.push(fy);
                        let thr = 6.0 / k as f64;
                        let near = |v: f64, l: &[f64]| l.iter().copied().filter(|g| (g - v).abs() <= thr).min_by(|a, b| (a - v).abs().total_cmp(&(b - v).abs()));
                        if let Some(g) = near(mx, &xs) { mx = g; snapped.0 = Some(g); }
                        if let Some(g) = near(my, &ys) { my = g; snapped.1 = Some(g); }
                    }
                    if self.cover_grid && !ctx.input(|i| i.modifiers.alt) && !ctx.input(|i| i.modifiers.shift) {
                        let st = self.cover_grid_mm.max(0.1);
                        if snapped.0.is_none() { mx = (mx / st).round() * st; }
                        if snapped.1.is_none() { my = (my / st).round() * st; }
                    }
                    let before = doc.items()[d.item].line_ends();
                    doc.items_mut()[d.item].move_line_end(d.handle == 5, (fx, fy), (mx, my));
                    if doc.items()[d.item].line_ends() != before { self.cover_changed(); }
                }
            }
        }
        // rectangle de selection
        if let (Some((s0, base)), true) = (self.cover_marquee.clone(), resp.dragged() && !skip_input) {
            if let Some(p) = resp.interact_pointer_pos() {
                let (mx, my) = to_mm(p);
                let (x0, x1, y0, y1) = (s0.0.min(mx), s0.0.max(mx), s0.1.min(my), s0.1.max(my));
                let mut v = base;
                for (j, it) in doc.items().iter().enumerate() {
                    let (bx, by, bw, bh) = item_bbox(it);
                    if usable(it) && bx < x1 && bx + bw > x0 && by < y1 && by + bh > y0 && !v.contains(&j) { v.push(j); }
                }
                match v.last().copied() { Some(last) => self.cover_set_selection(v, last), None => self.cover_select_only(None) }
                let rc = Rect::from_two_pos(to_screen(x0, y0), to_screen(x1, y1));
                painter.rect_filled(rc, 0.0, Color32::from_rgba_unmultiplied(120, 190, 255, 30));
                painter.rect_stroke(rc, 0.0, Stroke::new(1.0_f32, Color32::from_rgb(120, 190, 255)));
            }
        }
        // grille (discrete, seulement si elle reste lisible a cette echelle)
        if self.cover_grid && self.cover_grid_mm * k as f64 >= 5.0 {
            let st = self.cover_grid_mm;
            let col = Color32::from_rgba_unmultiplied(255, 255, 255, 28);
            let (mut gx, mut n) = (0.0_f64, 0);
            while gx <= sw - 2.0 * bleed as f64 && n < 2000 { painter.line_segment([to_screen(gx, 0.0), to_screen(gx, sh - 2.0 * bleed as f64)], Stroke::new(1.0_f32, col)); gx += st; n += 1; }
            let (mut gy, mut n) = (0.0_f64, 0);
            while gy <= sh - 2.0 * bleed as f64 && n < 2000 { painter.line_segment([to_screen(0.0, gy), to_screen(sw - 2.0 * bleed as f64, gy)], Stroke::new(1.0_f32, col)); gy += st; n += 1; }
        }
        // traits d'aimantation
        if let (Some(g), true) = (snapped.0, self.cover_drag.is_some()) {
            painter.line_segment([to_screen(g, -(bleed as f64)), to_screen(g, sh - bleed as f64)], Stroke::new(1.0_f32, Color32::from_rgb(255, 80, 200)));
        }
        if let (Some(g), true) = (snapped.1, self.cover_drag.is_some()) {
            painter.line_segment([to_screen(-(bleed as f64), g), to_screen(sw - bleed as f64, g)], Stroke::new(1.0_f32, Color32::from_rgb(255, 80, 200)));
        }
        if resp.drag_stopped() { self.cover_drag = None; self.cover_marquee = None; }
        if self.cover_text_on_sheet(ctx, &resp, &painter, doc, &tgeom, viewport, &to_screen) { self.cover_changed(); }
        // fin de l'edition sur la feuille : l'apercu rend le clavier (fleches, Suppr... pour les elements)
        if self.cover_text_edit.is_none() && resp.has_focus() { resp.surrender_focus(); }
        if self.cover_keys(ctx, doc) { self.cover_changed(); }
        let pos_txt = hover_vp.map(|p| { let (x, y) = to_mm(p); if self.cover_inch { format!("X {:.2} in   Y {:.2} in   ·   ", x / 25.4, y / 25.4) } else { format!("X {x:.1} mm   Y {y:.1} mm   ·   ") } }).unwrap_or_default();
        ui.label(egui::RichText::new(trf!("{}Drag: move · corners: resize (Shift: proportional) · rectangle or Shift+click: multiple selection · double-click a text: type on the sheet · arrows: move by 0.5 mm (Shift 5 mm, Ctrl 0.1 mm) · Alt: no snapping · Ctrl+C/X/V · Del · Ctrl+Z / Ctrl+Y", pos_txt)).weak());
    }

    /// Elements selectionnes (principal et supplementaires), tries et sans doublon.
    fn cover_selection(&self, len: usize) -> Vec<usize> {
        let mut v: Vec<usize> = self.cover_sel.into_iter().chain(self.cover_extra.iter().copied()).filter(|&i| i < len).collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    fn cover_select_only(&mut self, i: Option<usize>) {
        self.cover_sel = i;
        self.cover_extra.clear();
    }

    /// Selection de `v`, `primary` etant l'element principal.
    fn cover_set_selection(&mut self, v: Vec<usize>, primary: usize) {
        self.cover_sel = Some(primary);
        self.cover_extra = v.into_iter().filter(|&e| e != primary).collect();
    }

    /// Copie la selection dans le presse-papiers de l'application ; faux si rien n'est selectionne.
    fn cover_copy(&mut self, doc: &dyn SheetDoc) -> bool {
        let sel = self.cover_selection(doc.items().len());
        if sel.is_empty() { return false; }
        self.cover_clip = sel.iter().map(|&i| doc.items()[i].clone()).collect();
        self.cover_paste_n = 0;
        true
    }

    /// Supprime les elements selectionnes.
    fn cover_delete(&mut self, doc: &mut dyn SheetDoc) -> bool {
        let sel = self.cover_selection(doc.items().len());
        for &i in sel.iter().rev() { doc.items_mut().remove(i); }
        self.cover_select_only(None);
        !sel.is_empty()
    }

    /// Colle le presse-papiers (decale de 5 mm a chaque collage, y compris d'un onglet a l'autre : jaquette <-> etiquette).
    fn cover_paste(&mut self, doc: &mut dyn SheetDoc) -> bool {
        if self.cover_clip.is_empty() { return false; }
        self.cover_paste_n += 1;
        let off = 5.0 * self.cover_paste_n as f64;
        let nl = layers_or_default(doc.layers()).len();
        let first = doc.items().len();
        for it in self.cover_clip.clone() {
            let mut c = it;
            c.x += off;
            c.y += off;
            c.layer = c.layer.min(nl - 1);
            if !c.name.is_empty() { c.name = unique_copy_name(&c.name, doc.items()); }
            doc.items_mut().push(c);
        }
        let v: Vec<usize> = (first..doc.items().len()).collect();
        if let Some(&last) = v.last() { self.cover_set_selection(v, last); }
        true
    }

    /// Duplique les elements selectionnes (decales de 5 mm, au premier plan de leur calque).
    fn cover_duplicate(&mut self, doc: &mut dyn SheetDoc) -> bool {
        let sel = self.cover_selection(doc.items().len());
        if sel.is_empty() { return false; }
        let first = doc.items().len();
        for &i in &sel {
            let mut c = doc.items()[i].clone();
            c.x += 5.0;
            c.y += 5.0;
            if !c.name.is_empty() { c.name = unique_copy_name(&c.name, doc.items()); }
            doc.items_mut().push(c);
        }
        let v: Vec<usize> = (first..doc.items().len()).collect();
        if let Some(&last) = v.last() { self.cover_set_selection(v, last); }
        true
    }

    /// Clavier : copier / couper / coller (evenements egui, marqueur dans le presse-papiers systeme), fleches, Suppr.
    /// Positions du curseur sur la feuille du texte `i` (meme mise en page que l'apercu : police, taille, mise en forme, champs
    /// remplaces, rotation).
    fn sheet_text_geom(&self, doc: &dyn SheetDoc, i: usize, vars: &BTreeMap<String, String>) -> SheetTextGeom {
        let (Ok(r), Some(it)) = (&self.renderer, doc.items().get(i)) else { return SheetTextGeom::default() };
        let CoverKind::Text { text, fx, .. } = &it.kind else { return SheetTextGeom::default() };
        let sub = bdauthor_core::rich::substitute_map(text, &fx.spans, vars);
        let dpi = self.cover_tex_dpi.max(PREVIEW_DPI);
        let (base, bleed) = (self.base_dir(), doc.bleed_mm());
        // texte vide : rien n'est dessine, le curseur est place comme pour une espace
        let decor = bdauthor_core::cover::item_decor(it, bleed, dpi, &base, vars).or_else(|| {
            let mut t = it.clone();
            if let CoverKind::Text { text, fx, .. } = &mut t.kind { *text = " ".into(); fx.spans.clear(); }
            bdauthor_core::cover::item_decor(&t, bleed, dpi, &base, vars)
        });
        let Some((d, spin)) = decor else { return SheetTextGeom::default() };
        let (x, y, w, h) = d.rect();
        // un texte tourne est mis en page a plat dans son cadre puis tourne autour de son pivot, comme au rendu
        let flat = d.clone().with_rect(0, 0, w, h);
        let Some(tc) = r.cover_text_carets(&flat) else { return SheetTextGeom::default() };
        let to_mm = |fx: f32, fy: f32| -> (f64, f64) {
            let p = (x as f64 + fx as f64, y as f64 + fy as f64);
            let (sx, sy) = if spin.is_rotated() { bdauthor_core::rotate::rotate_pt(p, (spin.cx, spin.cy), spin.deg) } else { p };
            (sx * 25.4 / dpi as f64 - bleed, sy * 25.4 / dpi as f64 - bleed)
        };
        let last = tc.carets.len().saturating_sub(1);
        let carets = (0..sub.disp.len()).map(|r| {
            if sub.fields.iter().any(|f| f.start < r && r < f.end) || tc.carets.is_empty() { return None; }
            let (line, cx) = tc.carets[sub.disp[r].min(last)];
            let (yt, lh) = (tc.line_top.get(line).copied().unwrap_or(0.0), tc.line_h.get(line).copied().unwrap_or(0.0));
            Some(SheetCaret { line, along: cx, top: to_mm(cx, yt), bot: to_mm(cx, yt + lh) })
        }).collect();
        SheetTextGeom { carets }
    }

    /// Texte edite sur la feuille : selection et curseur dessines sur l'apercu, saisie au clavier, barre de mise en forme au-dessus
    /// du cadre. Se termine avec Echap, « Terminer », un clic ailleurs ou un changement de selection. Rend vrai si le texte ou sa
    /// mise en forme a change.
    #[allow(clippy::too_many_arguments)]
    fn cover_text_on_sheet(&mut self, ctx: &egui::Context, resp: &egui::Response, painter: &egui::Painter, doc: &mut dyn SheetDoc, g: &SheetTextGeom, viewport: Rect, to_screen: &dyn Fn(f64, f64) -> egui::Pos2) -> bool {
        let Some(mut ed) = self.cover_text_edit else { return false };
        let it = &mut doc.items_mut()[ed.item];
        // cadre du texte a l'ecran (tourne avec lui) et rectangle qui l'englobe
        let quad = bdauthor_core::rotate::corners((it.x, it.y, it.w, it.h), it.rot).map(|(x, y)| to_screen(x, y));
        let frame = Rect::from_points(&quad);
        let CoverKind::Text { text, color, fx, size_pt, .. } = &mut it.kind else { return false };
        let mut n = text.chars().count();
        (ed.caret, ed.anchor) = (ed.caret.min(n), ed.anchor.min(n));
        let mut changed = false;
        let mut done = false;
        // nouvelle etape d'annulation : chaque mot tape, chaque clic de mise en forme
        let mut checkpoint = false;
        // clavier (quand l'apercu a le focus ; il le reprend si rien d'autre ne l'a)
        if ctx.memory(|m| m.focused().is_none()) && !ctx.memory(|m| m.any_popup_open()) { resp.request_focus(); }
        if resp.has_focus() {
            ctx.memory_mut(|m| m.set_focus_lock_filter(resp.id, egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true }));
            let events = ctx.input(|i| i.events.clone());
            for e in &events {
                let sel = ed.sel();
                let mut replace = |ed: &mut SheetTextEdit, text: &mut String, fx: &mut bdauthor_core::cover::TextFx, r: std::ops::Range<usize>, s: &str| {
                    let old = text.clone();
                    let chars: Vec<char> = old.chars().collect();
                    *text = chars[..r.start].iter().chain(s.chars().collect::<Vec<_>>().iter()).chain(chars[r.end..].iter()).collect();
                    fx.spans = bdauthor_core::rich::after_edit(&fx.spans, &old, text);
                    ed.caret = r.start + s.chars().count();
                    ed.anchor = ed.caret;
                    ed.goal = None;
                    changed = true;
                };
                match e {
                    egui::Event::Text(t) if !t.chars().any(char::is_control) => {
                        if t.chars().all(char::is_whitespace) { checkpoint = true; }
                        replace(&mut ed, text, fx, sel, t);
                    }
                    egui::Event::Paste(t) => replace(&mut ed, text, fx, sel, &t.replace("\r\n", "\n").replace('\r', "\n")),
                    egui::Event::Copy | egui::Event::Cut if !sel.is_empty() => {
                        ctx.copy_text(text.chars().skip(sel.start).take(sel.len()).collect());
                        if matches!(e, egui::Event::Cut) { replace(&mut ed, text, fx, sel, ""); }
                    }
                    egui::Event::Key { key, pressed: true, modifiers, .. } => {
                        let shift = modifiers.shift;
                        let line_of = |r: usize| g.carets.get(r).copied().flatten().map(|c| c.line);
                        // deplacement du curseur (Maj : etend la selection)
                        let go = |ed: &mut SheetTextEdit, to: usize, keep_goal: bool| {
                            ed.caret = to;
                            if !shift { ed.anchor = to; }
                            if !keep_goal { ed.goal = None; }
                        };
                        match key {
                            Key::Escape => done = true,
                            Key::Enter => { checkpoint = true; replace(&mut ed, text, fx, sel, "\n"); }
                            Key::Backspace if !sel.is_empty() => replace(&mut ed, text, fx, sel, ""),
                            Key::Backspace if ed.caret > 0 => { let (p, c) = (g.prev(ed.caret), ed.caret); replace(&mut ed, text, fx, p..c, ""); }
                            Key::Delete if !sel.is_empty() => replace(&mut ed, text, fx, sel, ""),
                            Key::Delete if ed.caret < n => { let (c, q) = (ed.caret, g.next(ed.caret, n)); replace(&mut ed, text, fx, c..q, ""); }
                            Key::A if modifiers.command => { ed.anchor = 0; ed.caret = n; }
                            Key::ArrowLeft => { let to = if !shift && !sel.is_empty() { sel.start } else { g.prev(ed.caret) }; go(&mut ed, to, false); }
                            Key::ArrowRight => { let to = if !shift && !sel.is_empty() { sel.end } else { g.next(ed.caret, n) }; go(&mut ed, to, false); }
                            Key::Home | Key::End => {
                                let l = line_of(ed.caret);
                                let same = (0..=n).filter(|&r| g.valid(r) && line_of(r) == l);
                                let to = if *key == Key::Home { same.min() } else { same.max() };
                                if let Some(to) = to { go(&mut ed, to, false); }
                            }
                            Key::ArrowUp | Key::ArrowDown => {
                                if let Some(c) = g.carets.get(ed.caret).copied().flatten() {
                                    let goal = ed.goal.unwrap_or(c.along);
                                    let want = if *key == Key::ArrowUp { c.line.checked_sub(1) } else { Some(c.line + 1) };
                                    let best = want.and_then(|l| g.carets.iter().enumerate().filter_map(|(r, cc)| cc.filter(|cc| cc.line == l).map(|cc| (r, (cc.along - goal).abs())))
                                        .min_by(|a, b| a.1.total_cmp(&b.1)).map(|e| e.0));
                                    let to = best.unwrap_or(if *key == Key::ArrowUp { 0 } else { n });
                                    go(&mut ed, to, true);
                                    ed.goal = Some(goal);
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
                n = text.chars().count();
            }
            if changed { ctx.request_repaint(); }
        }
        // selection et curseur (positions de cette image ; apres une frappe, elles suivent a l'image suivante)
        let p = painter.with_clip_rect(viewport);
        let fresh = !changed && g.carets.len() == n + 1;
        if fresh {
            let sel = ed.sel();
            let mut prev: Option<SheetCaret> = None;
            for r in sel.start..=sel.end {
                let Some(c) = g.carets[r] else { continue };
                // surlignage : quadrilatere entre deux curseurs de la meme ligne (penche avec le texte tourne)
                if let Some(a) = prev { if a.line == c.line {
                    let q = vec![to_screen(a.top.0, a.top.1), to_screen(c.top.0, c.top.1), to_screen(c.bot.0, c.bot.1), to_screen(a.bot.0, a.bot.1)];
                    p.add(egui::Shape::convex_polygon(q, Color32::from_rgba_unmultiplied(70, 140, 255, 110), Stroke::NONE));
                } }
                prev = Some(c);
            }
            if let Some(c) = g.carets[ed.caret] {
                let (a, b) = (to_screen(c.top.0, c.top.1), to_screen(c.bot.0, c.bot.1));
                // trait visible sur fond clair comme sur fond sombre ; clignote quand l'apercu a le focus
                let on = !resp.has_focus() || (ctx.input(|i| i.time) * 1.6).fract() < 0.6;
                if on {
                    p.line_segment([a, b], Stroke::new(3.0_f32, Color32::from_black_alpha(200)));
                    p.line_segment([a, b], Stroke::new(1.5_f32, Color32::WHITE));
                }
                if resp.has_focus() { ctx.request_repaint_after(std::time::Duration::from_millis(300)); }
            }
        }
        let pts = [quad[0], quad[1], quad[2], quad[3], quad[0]];
        p.extend(egui::Shape::dashed_line(&pts, Stroke::new(1.5_f32, Color32::from_rgb(70, 140, 255)), 5.0, 3.0));
        // barre de mise en forme au-dessus du cadre (en dessous s'il touche le haut de la vue)
        let pos = if frame.min.y - 36.0 >= viewport.min.y { pos2(frame.min.x, frame.min.y - 36.0) } else { pos2(frame.min.x, frame.max.y + 6.0) };
        let sel = Some(ed.sel()).filter(|r| !r.is_empty() && r.end <= text.chars().count());
        egui::Area::new(egui::Id::new("jaquette_texte_outils")).order(egui::Order::Foreground).fixed_pos(pos).constrain_to(viewport).show(ctx, |ui| {
            egui::Frame::popup(ui.style()).inner_margin(4.0).show(ui, |ui| {
                ui.horizontal(|ui| {
                    if let Some(discrete) = selection_tools(ui, text, fx, *color, *size_pt, sel) { changed = true; checkpoint |= discrete; resp.request_focus(); }
                    ui.separator();
                    if ui.button(tr("Done")).on_hover_text(tr("Stop typing on the sheet (Esc)")).clicked() { done = true; }
                });
            });
        });
        ed.focused = resp.has_focus();
        self.cover_text_edit = if done { resp.surrender_focus(); None } else { Some(ed) };
        if checkpoint { self.cover_checkpoint(); }
        changed
    }

    fn cover_keys(&mut self, ctx: &egui::Context, doc: &mut dyn SheetDoc) -> bool {
        if ctx.wants_keyboard_input() || self.cover_drag.is_some() || self.cover_text_edit.is_some() { return false; }
        use egui::Modifiers;
        let (copy, cut, paste) = ctx.input_mut(|i| {
            let has = |i: &egui::InputState, f: fn(&egui::Event) -> bool| i.events.iter().any(f);
            let copy = has(i, |e| matches!(e, egui::Event::Copy)) || i.consume_key(Modifiers::COMMAND, Key::C);
            let cut = has(i, |e| matches!(e, egui::Event::Cut)) || i.consume_key(Modifiers::COMMAND, Key::X);
            let paste = has(i, |e| matches!(e, egui::Event::Paste(t) if t.as_str() == COVER_MARK)) || i.consume_key(Modifiers::COMMAND, Key::V);
            (copy, cut, paste)
        });
        let mut changed = false;
        if copy || cut {
            if self.cover_copy(&*doc) {
                // egui-winit ne transmet « coller » que si le presse-papiers systeme contient du texte : on y depose un marqueur
                ctx.copy_text(COVER_MARK.to_string());
                if cut { changed |= self.cover_delete(doc); }
            }
        }
        if paste { changed |= self.cover_paste(doc); }
        if ctx.input(|i| i.key_pressed(Key::Delete)) { changed |= self.cover_delete(doc); }
        // fleches : 0,5 mm (Maj : 5 mm, Ctrl : 0,1 mm)
        let (mut dx, mut dy) = (0.0_f64, 0.0_f64);
        ctx.input_mut(|i| {
            for (m, s) in [(Modifiers::NONE, 0.5), (Modifiers::SHIFT, 5.0), (Modifiers::COMMAND, 0.1)] {
                if i.consume_key(m, Key::ArrowLeft) { dx -= s; }
                if i.consume_key(m, Key::ArrowRight) { dx += s; }
                if i.consume_key(m, Key::ArrowUp) { dy -= s; }
                if i.consume_key(m, Key::ArrowDown) { dy += s; }
            }
        });
        if dx != 0.0 || dy != 0.0 {
            let layers = doc.layers().clone();
            for i in self.cover_selection(doc.items().len()) {
                let it = &mut doc.items_mut()[i];
                if layer_state(&layers, it.layer) != (true, false) && layer_state(&layers, it.layer).1 { continue; }
                it.x = ((it.x + dx) * 100.0).round() / 100.0;
                it.y = ((it.y + dy) * 100.0).round() / 100.0;
                changed = true;
            }
        }
        changed
    }
}

/// Texte depose dans le presse-papiers systeme a la copie d'elements de jaquette (le contenu reel reste dans l'application).
/// Nom affiche d'une zone de la feuille (les noms viennent du coeur, en francais).
/// Identifiant de la zone de saisie (panneau) du texte `i` du document `page`.
fn text_edit_id(page: u8, i: usize) -> egui::Id { egui::Id::new(("jaquette_texte", page, i)) }

/// Partie selectionnee (rangs de caracteres) de la zone de saisie `id` d'un texte de `n` caracteres ; `None` si rien n'est selectionne.
fn text_selection(ctx: &egui::Context, id: egui::Id, n: usize) -> Option<std::ops::Range<usize>> {
    egui::text_edit::TextEditState::load(ctx, id).and_then(|st| st.cursor.char_range())
        .map(|r| { let (a, b) = (r.primary.index.min(n), r.secondary.index.min(n)); a.min(b)..a.max(b) })
        .filter(|r| !r.is_empty())
}

/// Mise en page d'un texte de jaquette dans une zone de saisie : couleurs et italique des parties mises en forme ; le gras est
/// souligne (l'interface n'a pas de police grasse). `normal` : couleur du texte ; `dark` : fond sombre derriere le texte.
fn rich_galley(ui: &egui::Ui, s: &str, spans: &[bdauthor_core::rich::TextSpan], font_id: egui::FontId, normal: Color32, dark: bool, wrap: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::default();
    for (t, st) in bdauthor_core::rich::runs(s, spans) {
        let mut f = egui::TextFormat { font_id: font_id.clone(), color: normal, ..Default::default() };
        if let Some(c) = st.color {
            f.color = Color32::from_rgb(c[0], c[1], c[2]);
            // couleur peu lisible sur le fond de la zone : fond contraste derriere
            let lum = 0.299 * c[0] as f32 + 0.587 * c[1] as f32 + 0.114 * c[2] as f32;
            if dark && lum < 90.0 { f.background = Color32::from_gray(200); } else if !dark && lum > 170.0 { f.background = Color32::from_gray(70); }
        }
        if st.italic == Some(true) { f.italics = true; }
        if st.bold == Some(true) { f.underline = Stroke::new(1.5_f32, f.color); }
        job.append(&t, 0.0, f);
    }
    job.wrap.max_width = wrap;
    ui.fonts(|f| f.layout_job(job))
}

/// Boutons Gras, Italique, Couleur et Effacer la mise en forme, appliques a la partie `sel` du texte (grises sans selection) ;
/// `color` et `size_pt` : couleur et taille du texte entier. Rend `Some(clic)` si la mise en forme a change : `true` pour un
/// clic (gras, italique, effacer : une etape d'annulation a part), `false` pour un reglage continu (couleur, taille).
fn selection_tools(ui: &mut egui::Ui, text: &str, fx: &mut bdauthor_core::cover::TextFx, color: [u8; 3], size_pt: f64, sel: Option<std::ops::Range<usize>>) -> Option<bool> {
    let n = text.chars().count();
    let (mut restyled, mut click) = (false, false);
    ui.add_enabled_ui(sel.is_some(), |ui| {
        let r = sel.clone().unwrap_or(0..0);
        let all = bdauthor_core::rich::per_char(n, &fx.spans);
        let chars = &all[r.start.min(all.len())..r.end.min(all.len())];
        let all_bold = !chars.is_empty() && chars.iter().all(|c| c.bold.unwrap_or(fx.bold));
        let all_italic = !chars.is_empty() && chars.iter().all(|c| c.italic.unwrap_or(fx.italic));
        if ui.selectable_label(all_bold, egui::RichText::new(tr("Bold")).strong()).on_hover_text(tr("Puts the selected part of the text in bold (or back to normal)")).clicked() {
            let (want, base) = (!all_bold, fx.bold);
            fx.spans = bdauthor_core::rich::apply(&fx.spans, n, r.clone(), |c| c.bold = (want != base).then_some(want));
            restyled = true;
            click = true;
        }
        if ui.selectable_label(all_italic, egui::RichText::new(tr("Italic")).italics()).on_hover_text(tr("Puts the selected part of the text in italics (or back to normal)")).clicked() {
            let (want, base) = (!all_italic, fx.italic);
            fx.spans = bdauthor_core::rich::apply(&fx.spans, n, r.clone(), |c| c.italic = (want != base).then_some(want));
            restyled = true;
            click = true;
        }
        let mut c = bdauthor_core::rich::common(&fx.spans, n, r.clone()).and_then(|s| s.color).unwrap_or(color);
        if crate::color_button(ui, &mut c).on_hover_text(tr("Colour of the selected part of the text")).changed() {
            fx.spans = bdauthor_core::rich::apply(&fx.spans, n, r.clone(), |s| s.color = (c != color).then_some(c));
            restyled = true;
        }
        // taille : commune a la selection (sinon celle de son premier caractere)
        let first = all.get(r.start).copied().unwrap_or_default();
        let mut z = bdauthor_core::rich::common(&fx.spans, n, r.clone()).unwrap_or(first).size.unwrap_or(size_pt);
        if ui.add(egui::DragValue::new(&mut z).range(4.0..=400.0).speed(0.5).suffix(" pt")).on_hover_text(tr("Size of the selected part of the text")).changed() {
            fx.spans = bdauthor_core::rich::apply(&fx.spans, n, r.clone(), |s| s.size = ((z - size_pt).abs() > 1e-6).then_some(z));
            restyled = true;
        }
        if ui.button(tr("Clear formatting")).on_hover_text(tr("The selected part of the text takes the bold, italics, colour and size of the whole text again")).clicked() {
            fx.spans = bdauthor_core::rich::apply(&fx.spans, n, r.clone(), |s| *s = Default::default());
            restyled = true;
            click = true;
        }
    });
    restyled.then_some(click)
}

fn zone_label(name: &'static str) -> &'static str {
    match name {
        "le dos" => tr("the back"),
        "la tranche" => tr("the spine"),
        "la tranche gauche" => tr("the left spine"),
        "la tranche droite" => tr("the right spine"),
        "le livret" => tr("the booklet"),
        "la face" => tr("the front"),
        "le disque" => tr("the disc"),
        "le haut" => tr("the top"),
        "le bas" => tr("the bottom"),
        _ => name,
    }
}

const COVER_MARK: &str = "bdauthor:jaquette";

/// « Nom (copie) », puis « Nom (copie 2) », « Nom (copie 3) »… : premier nom libre parmi les elements.
fn unique_copy_name(name: &str, items: &[CoverItem]) -> String {
    let base = match name.rfind(" (copie").or_else(|| name.rfind(" (copy")) { Some(k) if name.ends_with(')') => &name[..k], _ => name };
    let taken = |n: &str| items.iter().any(|it| it.name == n);
    let first = trf!("{} (copy)", base);
    if !taken(&first) { return first; }
    (2..).map(|k| trf!("{} (copy {})", base, k)).find(|n| !taken(n)).unwrap_or(first)
}
