//! Onglet « Jaquette » : feuille a deplier du boitier (dos, tranche, face) et etiquette de disque ; edition a la souris,
//! annuler / refaire, champs automatiques et export PDF en arriere-plan.
use crate::i18n::{tr, trf};
use crate::App;
use bdauthor_core::barcode::{self, BarcodeKind};
use bdauthor_core::cover::{CaseKind, ChapterField, ChapterTable, InfoField, InfoTable, LineArrow, LineStyle, ShapeKind, VAlign, layer_state, layers_or_default, normalize_layers, Cover, CoverItem, CoverKind, CoverLayer, DiscLabel, SheetDoc, FIELDS, FORMATS};
use bdauthor_core::design::Align;
use bdauthor_core::arrange::ItemAlign;
use bdauthor_core::history::History;
use bdauthor_core::icc::{ColorOut, Intent, Proof};
use eframe::egui::{self, pos2, vec2, Color32, CursorIcon, Key, Rect, Sense, Stroke};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};

mod item;
mod layers;
mod sheet;

/// Resolution (dpi) de l'apercu a l'ecran.
const PREVIEW_DPI: u32 = 96;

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

/// Etat de l'editeur de jaquette et d'etiquette : selection, gestes, vue, apercu et export.
pub(crate) struct CoverUi {
    /// onglet Jaquette : element selectionne, texture de l'apercu, compteurs de modification / de rendu
    pub(crate) sel: Option<usize>,
    /// elements selectionnes en plus de `sel` (selection multiple)
    pub(crate) extra: Vec<usize>,
    /// rectangle de selection en cours : point de depart (mm) et selection de base
    pub(crate) marquee: Option<((f64, f64), Vec<usize>)>,
    /// presse-papiers des elements de jaquette (partage jaquette / etiquette)
    pub(crate) clip: Vec<bdauthor_core::cover::CoverItem>,
    pub(crate) paste_n: usize,
    /// aimantation et zone de securite
    pub(crate) snap: bool,
    /// grille d'aimantation de la jaquette (pas en mm)
    pub(crate) grid: bool,
    pub(crate) grid_mm: f64,
    pub(crate) safe: bool,
    /// image de video d'un element de la jaquette (0) ou de l'etiquette (1) a choisir : (feuille, element)
    pub(crate) frame_request: Option<(usize, usize)>,
    /// texte edite directement sur l'apercu de la feuille (double clic)
    pub(crate) text_edit: Option<SheetTextEdit>,
    pub(crate) frames: CoverFrames,
    pub(crate) tex: Option<egui::TextureHandle>,
    pub(crate) edit_gen: u64,
    pub(crate) preview_gen: u64,
    /// 0 : jaquette, 1 : etiquette de disque
    pub(crate) page: u8,
    /// calque actif (recoit les nouveaux elements)
    pub(crate) layer: usize,
    /// vue de la jaquette : zoom (1 = feuille entiere), decalage, deplacement en cours, regles en pouces, finesse (dpi) de l'apercu
    pub(crate) zoom: f32,
    pub(crate) pan: egui::Vec2,
    pub(crate) panning: bool,
    pub(crate) inch: bool,
    /// export PNG / TIFF rogne au format fini
    pub(crate) png_trim: bool,
    /// epreuvage a l'ecran : apercu dans les couleurs d'impression CMJN
    pub(crate) proof: bool,
    /// couleurs d'impression preparees (profil lu, conversions precalculees) : (cle reglage + date du fichier, resultat)
    pub(crate) print_cache: Option<(String, Result<(bdauthor_core::icc::ColorOut, Option<std::sync::Arc<bdauthor_core::icc::Proof>>), String>)>,
    pub(crate) tex_dpi: u32,
    /// calques replies dans la liste, calque en cours de renommage
    pub(crate) closed: HashSet<usize>,
    pub(crate) layer_edit: Option<(usize, String)>,
    /// historique annuler / refaire de (jaquette, etiquette)
    pub(crate) hist: Option<History<(bdauthor_core::cover::Cover, bdauthor_core::cover::DiscLabel)>>,
    /// redimensionnement / deplacement a la souris en cours
    pub(crate) drag: Option<CoverDrag>,
    /// export PDF en arriere-plan : message final
    pub(crate) export_rx: Option<Receiver<String>>,
    /// valeurs des champs automatiques utilisees pour l'apercu
    pub(crate) vars_seen: std::collections::BTreeMap<String, String>,
}

impl Default for CoverUi {
    fn default() -> Self {
        CoverUi {
            sel: None,
            extra: Vec::new(),
            marquee: None,
            clip: Vec::new(),
            paste_n: 0,
            snap: true,
            grid: false,
            grid_mm: 5.0,
            safe: false,
            frame_request: None,
            text_edit: None,
            frames: Default::default(),
            tex: None,
            edit_gen: 1,
            preview_gen: 0,
            page: 0,
            layer: 0,
            zoom: 1.0,
            pan: egui::Vec2::ZERO,
            panning: false,
            inch: false,
            png_trim: false,
            proof: false,
            print_cache: None,
            tex_dpi: 0,
            closed: HashSet::new(),
            layer_edit: None,
            hist: None,
            drag: None,
            export_rx: None,
            vars_seen: Default::default(),
        }
    }
}

impl App {
    pub(crate) fn cover_screen(&mut self, ctx: &egui::Context, busy: bool) {
        self.cover_history_step(ctx);
        // fin de l'export en arriere-plan
        match self.cover.export_rx.as_ref().map(|rx| rx.try_recv()) {
            Some(Ok(m)) => { self.notice = m; self.cover.export_rx = None; }
            Some(Err(TryRecvError::Disconnected)) => { self.notice = tr("Export interrupted.").into(); self.cover.export_rx = None; }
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
        self.cover.edit_gen += 1;
    }

    /// Champs automatiques, plus les fichiers des images de video deja extraites.
    fn cover_vars(&self) -> BTreeMap<String, String> {
        let mut v = self.model.cover_vars(&self.media.durations, current_year());
        // tableaux d'informations : valeurs de chaque video et intitules dans la langue de l'interface
        v.extend(self.model.cover_info_vars(&self.media.durations, &self.media.video_sizes));
        for f in InfoField::ALL { v.insert(bdauthor_core::cover::info_label_key(f), info_label(f).to_string()); }
        for f in ChapterField::ALL { v.insert(bdauthor_core::cover::chapter_label_key(f), chapter_label(f).to_string()); }
        for (k, (_, p)) in &self.cover.frames.ready { v.insert(k.clone(), p.to_string_lossy().into_owned()); }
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
        while let Ok((key, file, res)) = self.cover.frames.rx.try_recv() {
            let tag = format!("{key}\u{1}{file}");
            self.cover.frames.pending.remove(&tag);
            match res {
                Ok(p) => { self.cover.frames.ready.insert(key, (file, p)); }
                Err(_) => { self.cover.frames.failed.insert(tag); }
            }
            redraw = true;
        }
        let needed = self.model.cover_frames();
        // une image dont la video a change (autre fichier au meme rang) n'est plus bonne
        let before = self.cover.frames.ready.len();
        let cur: HashMap<&String, String> = needed.iter().map(|(k, v, _)| (k, self.model.videos[*v].file.clone())).collect();
        self.cover.frames.ready.retain(|k, (file, _)| cur.get(k).is_some_and(|f| f == file));
        if self.cover.frames.ready.len() != before { redraw = true; }
        for (key, v, fr) in needed {
            let file = self.model.videos[v].file.clone();
            let tag = format!("{key}\u{1}{file}");
            if self.cover.frames.ready.contains_key(&key) || self.cover.frames.pending.contains(&tag) || self.cover.frames.failed.contains(&tag) { continue; }
            let Some(src) = self.cover_video_path(v) else { continue };
            let dst = frame_png_path(&key, &file);
            if dst.is_file() { self.cover.frames.ready.insert(key, (file, dst)); redraw = true; continue; }
            self.cover.frames.pending.insert(tag);
            let (tx, ctx2) = (self.cover.frames.tx.clone(), ctx.clone());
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
            if self.cover.frames.ready.contains_key(&key) { continue; }
            let file = self.model.videos[v].file.clone();
            let (Some(src), dst) = (self.cover_video_path(v), frame_png_path(&key, &file)) else { continue };
            if dst.is_file() || extract_cover_frame(&src, &fr, &dst).is_ok() { self.cover.frames.ready.insert(key, (file, dst)); }
        }
    }

    /// Enregistre les modifications dans l'historique et traite Ctrl+Z / Ctrl+Y.
    fn cover_history_step(&mut self, ctx: &egui::Context) {
        let ms = self.t0.elapsed().as_millis() as u64;
        let cur = (self.model.cover.clone(), self.model.label.clone());
        self.cover.hist.get_or_insert_with(|| bdauthor_core::history::History::new(&cur)).observe(&cur, ms);
        // une zone de saisie du panneau garde ses propres Ctrl+Z ; le texte edite sur la feuille utilise l'historique de la jaquette
        let on_sheet = self.cover.text_edit.is_some_and(|e| e.focused);
        if ctx.wants_keyboard_input() && !on_sheet { return; }
        if let Some(redo) = crate::shortcuts::undo_redo(ctx) { self.cover_undo_redo(redo); }
    }

    /// Texte de l'element edite sur la feuille.
    fn sheet_text(&self, e: &SheetTextEdit) -> Option<String> {
        let doc: &dyn SheetDoc = if e.page == 0 { &self.model.cover } else { &self.model.label };
        match &doc.items().get(e.item)?.kind { CoverKind::Text { text, .. } => Some(text.clone()), _ => None }
    }

    /// La prochaine modification de la jaquette commence une nouvelle etape d'annulation.
    fn cover_checkpoint(&mut self) {
        if let Some(h) = &mut self.cover.hist { h.checkpoint(); }
    }

    fn cover_undo_redo(&mut self, redo: bool) {
        // texte edite sur la feuille : on y reste, le curseur va a l'endroit modifie
        let editing = self.cover.text_edit;
        let before = editing.as_ref().and_then(|e| self.sheet_text(e));
        let mut cur = (self.model.cover.clone(), self.model.label.clone());
        let ok = match &mut self.cover.hist {
            Some(h) => if redo { h.redo(&mut cur) } else { h.undo(&mut cur) },
            None => false,
        };
        if ok {
            (self.model.cover, self.model.label) = cur;
            self.cover_select_only(None);
            self.cover.drag = None;
            self.cover.marquee = None;
            self.cover.closed.clear();
            self.cover.layer_edit = None;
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
                    self.cover.text_edit = Some(e);
                }
            }
        }
    }

    fn cover_panel(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        // annuler / retablir : Ctrl+Z / Ctrl+Y et menu Edition (pas de boutons en double ici)
        let mut page = self.cover.page;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut page, 0, tr("Cover"));
            ui.selectable_value(&mut page, 1, tr("Disc label"));
        });
        if page != self.cover.page {
            self.cover.page = page;
            self.cover.closed.clear();
            self.cover.layer_edit = None;
            self.cover.layer = 0;
            self.cover.zoom = 1.0;
            self.cover.pan = egui::Vec2::ZERO;
            self.cover_select_only(None);
            self.cover.drag = None;
            self.cover.marquee = None;
            self.cover.tex = None;
            self.cover.edit_gen += 1;
        }
        if self.cover.page == 0 {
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
        if self.cover.page == 0 {
            let mut d = std::mem::take(&mut self.model.cover);
            changed |= self.items_ui(ui, &mut d);
            self.model.cover = d;
        } else {
            let mut d = std::mem::take(&mut self.model.label);
            changed |= self.items_ui(ui, &mut d);
            self.model.label = d;
        }
        ui.separator();
        if self.cover.export_rx.is_some() {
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
                    if ui.button(tr("Export to TIFF (CMYK)…")).on_hover_text(tr("CMYK image at the chosen resolution, with the resolution and the color profile saved in the file (PNG cannot hold CMYK)")).clicked() { self.cover_export(ExportKind::Tiff { trim: self.cover.png_trim }); }
                } else if ui.button(tr("Export to PNG…")).on_hover_text(tr("Image at the chosen resolution (the resolution is saved in the file)")).clicked() { self.cover_export(ExportKind::Png { trim: self.cover.png_trim }); }
                if ui.button(tr("Print on A4…")).on_hover_text(tr("A4 PDF with the cover at actual size, centered, with crop marks: print at 100% (without “fit to page”), then cut out")).clicked() { self.cover_export(ExportKind::A4); }
            });
            ui.checkbox(&mut self.cover.png_trim, if cmyk { tr("TIFF trimmed to the finished format (without bleed)") } else { tr("PNG trimmed to the finished format (without bleed)") });
        }
        if changed { self.cover_changed(); }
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
        if let Some((k, r)) = &self.cover.print_cache {
            if *k == key { return r.clone(); }
        }
        let r = pc.output(&base).map(|c| {
            let proof = match &c { ColorOut::Cmyk(t) => Proof::new(t).map(std::sync::Arc::new), ColorOut::Rgb => None };
            (c, proof)
        });
        self.cover.print_cache = Some((key, r.clone()));
        r
    }

    /// Epreuvage a appliquer a l'apercu (case cochee, CMJN avec un profil qui le permet).
    fn cover_proof_now(&mut self) -> Option<std::sync::Arc<Proof>> {
        if !self.cover.proof || !self.model.print.cmyk { return None; }
        self.print_output().ok().and_then(|(_, p)| p)
    }

    /// Reglages des couleurs d'impression (communs a la jaquette et a l'etiquette).
    fn print_color_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        let before = (self.model.print.clone(), self.cover.proof);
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
                            ui.checkbox(&mut self.cover.proof, tr("Preview the print colors on screen")).on_hover_text(tr("Soft proof: the preview shows the colors as the profile will print them (colors out of the press gamut look duller). Editing is unchanged."));
                        });
                    }
                    Ok(_) => {}
                    Err(e) => { ui.colored_label(Color32::from_rgb(220, 80, 60), e); }
                }
                crate::help(ui, tr("The PDF is converted to CMYK with the profile and written as PDF/X-1a (profile embedded as output intent, trim and bleed boxes, crop marks in black only), the format print shops expect. The image export becomes a CMYK TIFF. Rich blacks and the ink limit come from the profile."));
            }
        });
        if (self.model.print.clone(), self.cover.proof) != before { self.cover.edit_gen += 1; }
        changed
    }

    /// Choisit le fichier puis lance le rendu et l'ecriture du PDF dans un fil separe.
    fn cover_export(&mut self, kind: ExportKind) {
        let name = if self.cover.page == 0 { "jaquette" } else { "etiquette" };
        let what = if self.cover.page == 0 { tr("Cover") } else { tr("Label") };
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
        if self.cover.page == 0 { spawn_export(self.model.cover.clone(), kind, color, what, base, vars, path, tx); }
        else { spawn_export(self.model.label.clone(), kind, color, what, base, vars, path, tx); }
        self.cover.export_rx = Some(rx);
        self.notice = tr("Exporting…").into();
    }

    fn cover_central(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // avant de sortir la feuille du modele (`take` ci-dessous) : l'extraction a besoin de voir les elements
        if self.cover_frames_poll(ctx) { self.cover.edit_gen += 1; }
        if self.cover.page == 0 {
            let mut d = std::mem::take(&mut self.model.cover);
            self.sheet_central(ui, ctx, &mut d);
            self.model.cover = d;
        } else {
            let mut d = std::mem::take(&mut self.model.label);
            self.sheet_central(ui, ctx, &mut d);
            self.model.label = d;
        }
    }

    /// Elements selectionnes (principal et supplementaires), tries et sans doublon.
    fn cover_selection(&self, len: usize) -> Vec<usize> {
        let mut v: Vec<usize> = self.cover.sel.into_iter().chain(self.cover.extra.iter().copied()).filter(|&i| i < len).collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    fn cover_select_only(&mut self, i: Option<usize>) {
        self.cover.sel = i;
        self.cover.extra.clear();
    }

    /// Selection de `v`, `primary` etant l'element principal.
    fn cover_set_selection(&mut self, v: Vec<usize>, primary: usize) {
        self.cover.sel = Some(primary);
        self.cover.extra = v.into_iter().filter(|&e| e != primary).collect();
    }

    /// Copie la selection dans le presse-papiers de l'application ; faux si rien n'est selectionne.
    fn cover_copy(&mut self, doc: &dyn SheetDoc) -> bool {
        let sel = self.cover_selection(doc.items().len());
        if sel.is_empty() { return false; }
        self.cover.clip = sel.iter().map(|&i| doc.items()[i].clone()).collect();
        self.cover.paste_n = 0;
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
        if self.cover.clip.is_empty() { return false; }
        self.cover.paste_n += 1;
        let off = 5.0 * self.cover.paste_n as f64;
        let nl = layers_or_default(doc.layers()).len();
        let first = doc.items().len();
        for it in self.cover.clip.clone() {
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

    /// Positions du curseur sur la feuille du texte `i` (meme mise en page que l'apercu : police, taille, mise en forme, champs
    /// remplaces, rotation).
    fn sheet_text_geom(&self, doc: &dyn SheetDoc, i: usize, vars: &BTreeMap<String, String>) -> SheetTextGeom {
        let (Ok(r), Some(it)) = (&self.renderer, doc.items().get(i)) else { return SheetTextGeom::default() };
        let CoverKind::Text { text, fx, .. } = &it.kind else { return SheetTextGeom::default() };
        let sub = bdauthor_core::rich::substitute_map(text, &fx.spans, vars);
        let dpi = self.cover.tex_dpi.max(PREVIEW_DPI);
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
        let Some(mut ed) = self.cover.text_edit else { return false };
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
        self.cover.text_edit = if done { resp.surrender_focus(); None } else { Some(ed) };
        if checkpoint { self.cover_checkpoint(); }
        changed
    }

    /// Clavier : copier / couper / coller (evenements egui, marqueur dans le presse-papiers systeme), fleches, Suppr.
    fn cover_keys(&mut self, ctx: &egui::Context, doc: &mut dyn SheetDoc) -> bool {
        if ctx.wants_keyboard_input() || self.cover.drag.is_some() || self.cover.text_edit.is_some() { return false; }
        use egui::Modifiers;
        let (copy, cut, paste) = crate::shortcuts::clipboard(ctx, COVER_MARK);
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

/// Nom affiche d'une zone de la feuille (les noms viennent du coeur, en francais).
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

/// Texte depose dans le presse-papiers systeme a la copie d'elements de jaquette (le contenu reel reste dans l'application).
const COVER_MARK: &str = "bdauthor:jaquette";

/// « Nom (copie) », puis « Nom (copie 2) », « Nom (copie 3) »… : premier nom libre parmi les elements.
fn unique_copy_name(name: &str, items: &[CoverItem]) -> String {
    let base = match name.rfind(" (copie").or_else(|| name.rfind(" (copy")) { Some(k) if name.ends_with(')') => &name[..k], _ => name };
    let taken = |n: &str| items.iter().any(|it| it.name == n);
    let first = trf!("{} (copy)", base);
    if !taken(&first) { return first; }
    (2..).map(|k| trf!("{} (copy {})", base, k)).find(|n| !taken(n)).unwrap_or(first)
}
