//! Jaquette (feuille a deplier d'un boitier) : dos, tranche et face, avec fond perdu. Modele, enregistrement dans le projet,
//! mise en page en pixels (pour le rendu) et export PDF. Le dessin des textes et des images est fait par `bdauthor-render`.
use crate::i18n::tr;
use crate::trf;
use crate::barcode::{self, BarcodeKind};
use crate::design::{Align, VideoFrame};
use crate::json::Value;
use crate::palette::RgbaImage;
use crate::icc::ColorOut;
use crate::pdf;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Alignement vertical du texte dans son cadre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VAlign { Top, Middle, Bottom }

impl VAlign {
    pub fn name(self) -> &'static str { match self { VAlign::Top => "haut", VAlign::Middle => "milieu", VAlign::Bottom => "bas" } }
    pub fn from_name(s: &str) -> Option<VAlign> { match s { "haut" => Some(VAlign::Top), "milieu" => Some(VAlign::Middle), "bas" => Some(VAlign::Bottom), _ => None } }
}

/// Effets et mise en forme d'un texte (valeurs par defaut = texte simple centre verticalement).
#[derive(Debug, Clone, PartialEq)]
pub struct TextFx {
    /// epaisseur du contour (mm), 0 : aucun
    pub outline_mm: f64,
    pub outline_color: [u8; 3],
    /// decalage de l'ombre (mm, vers le bas et la droite), 0 : aucune
    pub shadow_mm: f64,
    pub shadow_color: [u8; 3],
    /// interligne (1 = normal)
    pub spacing: f64,
    pub valign: VAlign,
    /// reduit la taille du texte pour qu'il tienne dans le cadre (la taille indiquee est un maximum)
    pub autofit: bool,
    /// gras et italique (synthetiques, comme pour les sous-titres)
    pub bold: bool,
    pub italic: bool,
    /// texte justifie : coupe en lignes de la largeur du cadre, les mots etant espaces pour remplir chaque ligne (sauf la derniere
    /// de chaque paragraphe, qui suit l'alignement)
    pub justify: bool,
    /// couleur de fond du cadre (`None` : transparent) et arrondi de ses coins (mm)
    pub bg: Option<[u8; 3]>,
    pub bg_radius_mm: f64,
    /// opacite du fond en pourcentage (100 : opaque)
    pub bg_opacity: u8,
    /// parties du texte en gras, en italique ou d'une autre couleur (rangs de caracteres du texte saisi, champs `{...}` compris)
    pub spans: Vec<crate::rich::TextSpan>,
}

impl Default for TextFx {
    fn default() -> TextFx {
        TextFx {
            outline_mm: 0.0, outline_color: [0, 0, 0], shadow_mm: 0.0, shadow_color: [0, 0, 0], spacing: 1.0, valign: VAlign::Middle, autofit: false, bold: false,
            italic: false, justify: false, bg: None, bg_radius_mm: 0.0, bg_opacity: 100, spans: vec![],
        }
    }
}

/// Type de trait d'une ligne.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineStyle { Solid, Dashed, Dotted, DashDot, Double }

impl LineStyle {
    pub const ALL: [LineStyle; 5] = [LineStyle::Solid, LineStyle::Dashed, LineStyle::Dotted, LineStyle::DashDot, LineStyle::Double];
    pub fn name(self) -> &'static str { match self { LineStyle::Solid => "plein", LineStyle::Dashed => "tirets", LineStyle::Dotted => "points", LineStyle::DashDot => "tirets_points", LineStyle::Double => "double" } }
    pub fn from_name(s: &str) -> Option<LineStyle> { LineStyle::ALL.into_iter().find(|l| l.name() == s) }
    pub fn label(self) -> &'static str { match self { LineStyle::Solid => tr("Solid line"), LineStyle::Dashed => tr("Dashes"), LineStyle::Dotted => tr("Dots"), LineStyle::DashDot => tr("Dashes and dots"), LineStyle::Double => tr("Double line") } }
}

/// Pointes de fleche d'une ligne : `Start` au bout de gauche (ou du haut si la ligne est verticale), `End` a l'autre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineArrow { None, Start, End, Both }

impl LineArrow {
    pub const ALL: [LineArrow; 4] = [LineArrow::None, LineArrow::Start, LineArrow::End, LineArrow::Both];
    pub fn name(self) -> &'static str { match self { LineArrow::None => "aucune", LineArrow::Start => "debut", LineArrow::End => "fin", LineArrow::Both => "deux" } }
    pub fn from_name(s: &str) -> Option<LineArrow> { LineArrow::ALL.into_iter().find(|l| l.name() == s) }
    pub fn label(self) -> &'static str { match self { LineArrow::None => tr("No arrowhead"), LineArrow::Start => tr("At the start"), LineArrow::End => tr("At the end"), LineArrow::Both => tr("At both ends") } }
    pub fn flags(self) -> (bool, bool) { match self { LineArrow::None => (false, false), LineArrow::Start => (true, false), LineArrow::End => (false, true), LineArrow::Both => (true, true) } }
    pub fn from_flags(start: bool, end: bool) -> LineArrow { match (start, end) { (false, false) => LineArrow::None, (true, false) => LineArrow::Start, (false, true) => LineArrow::End, _ => LineArrow::Both } }
}

/// Forme geometrique.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShapeKind { Rect, Ellipse, Line }

impl ShapeKind {
    pub fn name(self) -> &'static str { match self { ShapeKind::Rect => "rectangle", ShapeKind::Ellipse => "ellipse", ShapeKind::Line => "ligne" } }
    pub fn from_name(s: &str) -> Option<ShapeKind> { match s { "rectangle" => Some(ShapeKind::Rect), "ellipse" => Some(ShapeKind::Ellipse), "ligne" => Some(ShapeKind::Line), _ => None } }
    pub fn label(self) -> &'static str { match self { ShapeKind::Rect => tr("Rectangle"), ShapeKind::Ellipse => tr("Ellipse"), ShapeKind::Line => tr("Line") } }
}

/// Contenu d'un element de jaquette.
#[derive(Debug, Clone, PartialEq)]
pub enum CoverKind {
    Text { text: String, size_pt: f64, color: [u8; 3], align: Align, font: String, fx: TextFx },
    Image { path: String },
    /// image d'une video du projet (comme le widget « Image de la video » du menu) : video, instant et recadrage ; l'image est
    /// extraite a part et passee a la mise en page par `vars` sous la cle `frame_key`
    VideoImage { frame: VideoFrame },
    /// rectangle (coins arrondis de rayon `radius_mm`), ellipse inscrite dans le cadre, ou trait horizontal au milieu du cadre
    /// (tourne par `rot`) ; `fill` et `stroke` : couleurs, `None` = absent ; la bordure est a l'interieur du cadre
    /// `flip` (lignes) : la ligne va du coin bas gauche au coin haut droit du cadre au lieu de haut gauche -> bas droit
    Shape { shape: ShapeKind, fill: Option<[u8; 3]>, stroke: Option<[u8; 3]>, stroke_mm: f64, radius_mm: f64, flip: bool, style: LineStyle, arrow: LineArrow },
    /// tableau des informations d'une ou plusieurs videos (duree, langues, sous-titres, format, son) ; les valeurs viennent de
    /// `vars` (cles `info_key`, voir `ProjectModel::cover_info_vars`)
    InfoTable { table: InfoTable },
    /// liste des chapitres d'une video (numero, nom, instant) ; les valeurs viennent de `vars` (cles `chapter_key`, voir
    /// `ProjectModel::cover_info_vars`)
    ChapterTable { table: ChapterTable },
    /// code-barres lineaire (voir `barcode`) : une barre = un rectangle
    Barcode { code: BarcodeSpec },
}

/// Resolution de reference du code-barres (dpi) : voir `BarcodeSpec::decors`.
const REF_DPI: f64 = 300.0;

/// Reglages d'un code-barres de jaquette.
#[derive(Debug, Clone, PartialEq)]
pub struct BarcodeSpec {
    pub kind: BarcodeKind,
    /// valeur codee ; les variables `{...}` de la jaquette y sont remplacees
    pub value: String,
    /// couleur des barres et du texte
    pub color: [u8; 3],
    /// fond (zones de silence comprises) ; `None` : transparent
    pub background: Option<[u8; 3]>,
    /// texte lisible sous les barres
    pub show_text: bool,
    pub size_pt: f64,
    pub font: String,
}

impl Default for BarcodeSpec {
    fn default() -> Self {
        BarcodeSpec { kind: BarcodeKind::Code128, value: BarcodeKind::Code128.sample().to_string(), color: [0, 0, 0], background: Some([255, 255, 255]), show_text: true, size_pt: 8.0, font: String::new() }
    }
}

impl BarcodeSpec {
    /// Valeur codee une fois les variables remplacees.
    pub fn resolved(&self, vars: &BTreeMap<String, String>) -> String { apply_vars(&self.value, vars).trim().to_string() }

    /// Dessins du code dans le cadre `r` (x, y, largeur, hauteur en pixels) : fond, une barre par suite de modules noirs, texte.
    /// Une valeur impossible a coder ne laisse que le fond. Les barres tombent au pixel pres quand le cadre le permet (module entier).
    ///
    /// `w_mm` : largeur exacte du cadre en mm. Le module est arrondi a un nombre entier de pixels a `REF_DPI` (resolution d'export
    /// courante) puis mis a l'echelle : le dessin garde les memes proportions a toute resolution (zoom de l'apercu), et tombe au
    /// pixel pres a l'export en `REF_DPI` (ou un multiple).
    pub fn decors(&self, r: (i32, i32, i32, i32), dpi: u32, w_mm: f64, vars: &BTreeMap<String, String>, base: &Path) -> Vec<CoverDecor> {
        let (x, y, w, h) = r;
        let mut out = Vec::new();
        let rect = |x: i32, y: i32, w: i32, h: i32, c: [u8; 3]| CoverDecor::Shape { shape: ShapeKind::Rect, x, y, w, h, fill: Some(c), stroke: None, stroke_px: 0, radius_px: 0, flip: false, style: LineStyle::Solid, arrow: LineArrow::None, alpha: 1.0 };
        if let Some(bg) = self.background { out.push(rect(x, y, w, h, bg)); }
        let Ok(code) = barcode::encode(self.kind, &self.resolved(vars)) else { return out };
        let total = code.modules.len() + 2 * barcode::QUIET_MODULES;
        // module entier de pixels si possible (barres nettes), centre dans le cadre ; sinon module fractionnaire
        let w_ref = w_mm / 25.4 * REF_DPI;
        let fit = w_ref / total as f64;
        let (mw_ref, off_ref) = if fit >= 1.0 { let m = fit.floor(); (m, ((w_ref - m * total as f64) / 2.0).floor()) } else { (fit, 0.0) };
        let k = dpi as f64 / REF_DPI;
        let mw = mw_ref * k;
        let xpos = |m: usize| x + ((off_ref + m as f64 * mw_ref) * k).round() as i32;
        let size = ((self.size_pt / 72.0 * dpi as f64).round() as i32).max(1);
        let text_h = if self.show_text { ((size as f64 * 1.35).round() as i32).min(h / 2).max(0) } else { 0 };
        let top = (mw.ceil() as i32).min(h / 4);
        let bar_h = (h - text_h - top).max(1);
        for (s, n) in barcode::bar_runs(&code.modules) {
            let (x0, x1) = (xpos(barcode::QUIET_MODULES + s), xpos(barcode::QUIET_MODULES + s + n));
            out.push(rect(x0, y + top, (x1 - x0).max(1), bar_h, self.color));
        }
        if self.show_text && text_h > 0 {
            let font = if self.font.is_empty() || Path::new(&self.font).is_absolute() { self.font.clone() } else if base.join(&self.font).is_file() { base.join(&self.font).to_string_lossy().into_owned() } else { self.font.clone() };
            out.push(CoverDecor::Text { text: code.text, x, y: y + h - text_h, w, h: text_h, size, size_f: size as f32, w_f: w as f32, color: self.color, align: Align::Center, font, valign: VAlign::Middle, spacing: 1.0,
                outline: 0, outline_color: [0, 0, 0], shadow: 0, shadow_color: [0, 0, 0], autofit: true, bold: false, italic: false, justify: false, spans: vec![] });
        }
        out
    }
}

/// Information d'une video affichee par un tableau de jaquette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InfoField { Title, Duration, Languages, Subtitles, Format, Sound }

impl InfoField {
    pub const ALL: [InfoField; 6] = [InfoField::Title, InfoField::Duration, InfoField::Languages, InfoField::Subtitles, InfoField::Format, InfoField::Sound];
    /// Nom dans le fichier de projet et dans les cles de `vars`.
    pub fn name(self) -> &'static str {
        match self { InfoField::Title => "title", InfoField::Duration => "duration", InfoField::Languages => "languages", InfoField::Subtitles => "subtitles", InfoField::Format => "format", InfoField::Sound => "sound" }
    }
    pub fn from_name(s: &str) -> Option<InfoField> { InfoField::ALL.into_iter().find(|f| f.name() == s) }
}

/// Cle de `vars` de la valeur de `field` pour la video de rang `video`.
pub fn info_key(video: usize, field: InfoField) -> String { format!("@info:{video}:{}", field.name()) }
/// Cle de `vars` de l'intitule de `field` (en-tete du tableau, dans la langue de l'interface).
pub fn info_label_key(field: InfoField) -> String { format!("@info:label:{}", field.name()) }
/// Cle de `vars` du nombre de videos du projet.
pub const INFO_COUNT_KEY: &str = "@info:count";

/// Tableau d'informations : une ligne par video et une colonne par information (ou l'inverse avec `transpose`).
#[derive(Debug, Clone, PartialEq)]
pub struct InfoTable {
    /// videos montrees (rangs) ; vide : toutes
    pub videos: Vec<usize>,
    /// informations montrees, dans l'ordre des colonnes
    pub fields: Vec<InfoField>,
    /// ligne (ou colonne) des intitules
    pub header: bool,
    /// une ligne par information et une colonne par video (pratique pour une seule video : intitule | valeur)
    pub transpose: bool,
    pub size_pt: f64,
    pub color: [u8; 3],
    pub header_color: [u8; 3],
    pub header_bold: bool,
    /// fond des intitules ; `None` : transparent
    pub header_fill: Option<[u8; 3]>,
    /// fond des autres cases (hors intitules) ; `None` : transparent
    pub fill: Option<[u8; 3]>,
    /// traits de la grille ; `None` : sans grille
    pub grid: Option<[u8; 3]>,
    pub grid_mm: f64,
    pub font: String,
    pub align: Align,
}

impl Default for InfoTable {
    fn default() -> Self {
        InfoTable { videos: vec![], fields: InfoField::ALL[1..].to_vec(), header: true, transpose: false, size_pt: 7.0, color: [255, 255, 255],
            header_color: [255, 255, 255], header_bold: true, header_fill: None, fill: None, grid: Some([255, 255, 255]), grid_mm: 0.15, font: String::new(), align: Align::Left }
    }
}

impl InfoTable {
    /// Videos montrees (rangs valides parmi `count`), dans l'ordre.
    pub fn shown_videos(&self, count: usize) -> Vec<usize> {
        if self.videos.is_empty() { return (0..count).collect(); }
        // dans l'ordre de la liste, sans doublon
        let mut out: Vec<usize> = Vec::new();
        for &v in &self.videos { if v < count && !out.contains(&v) { out.push(v); } }
        out
    }

    /// Cellules du tableau, ligne par ligne, avec pour chacune son type (intitule ?). Les valeurs inconnues sont vides.
    pub fn cells(&self, vars: &BTreeMap<String, String>) -> Vec<Vec<(String, bool)>> {
        let count = vars.get(INFO_COUNT_KEY).and_then(|c| c.parse().ok()).unwrap_or(0);
        let vids = self.shown_videos(count);
        let label = |f: InfoField| vars.get(&info_label_key(f)).cloned().unwrap_or_else(|| f.name().to_string());
        let val = |v: usize, f: InfoField| vars.get(&info_key(v, f)).cloned().unwrap_or_default();
        if self.fields.is_empty() || vids.is_empty() { return vec![]; }
        if self.transpose {
            self.fields.iter().map(|&f| {
                let mut row = Vec::new();
                if self.header { row.push((label(f), true)); }
                row.extend(vids.iter().map(|&v| (val(v, f), false)));
                row
            }).collect()
        } else {
            let mut rows = Vec::new();
            if self.header { rows.push(self.fields.iter().map(|&f| (label(f), true)).collect()); }
            rows.extend(vids.iter().map(|&v| self.fields.iter().map(|&f| (val(v, f), false)).collect()));
            rows
        }
    }

    fn look(&self) -> TableLook<'_> {
        TableLook { size_pt: self.size_pt, color: self.color, header_color: self.header_color, header_bold: self.header_bold, header_fill: self.header_fill,
            fill: self.fill, grid: self.grid, grid_mm: self.grid_mm, font: &self.font, align: self.align }
    }

    fn decors(&self, r: (i32, i32, i32, i32), dpi: u32, vars: &BTreeMap<String, String>, base: &Path) -> Vec<CoverDecor> {
        grid_decors(&self.cells(vars), &self.look(), r, dpi, base)
    }
}

/// Apparence commune des tableaux de jaquette (informations, chapitres).
struct TableLook<'a> {
    size_pt: f64,
    color: [u8; 3],
    header_color: [u8; 3],
    header_bold: bool,
    header_fill: Option<[u8; 3]>,
    fill: Option<[u8; 3]>,
    grid: Option<[u8; 3]>,
    grid_mm: f64,
    font: &'a str,
    align: Align,
}

/// Dessin d'un tableau dans le cadre (x, y, w, h) en pixels : fonds des intitules, textes, puis grille. Les colonnes sont
/// proportionnelles a leur texte le plus long ; un texte trop long est reduit pour tenir dans sa case.
fn grid_decors(cells: &[Vec<(String, bool)>], t: &TableLook, (x, y, w, h): (i32, i32, i32, i32), dpi: u32, base: &Path) -> Vec<CoverDecor> {
    let (nr, nc) = (cells.len(), cells.first().map_or(0, |r| r.len()));
    if nr == 0 || nc == 0 || w < 2 || h < 2 { return vec![]; }
    let weight: Vec<f64> = (0..nc).map(|c| cells.iter().map(|r| r.get(c).map_or(0, |e| e.0.chars().count())).max().unwrap_or(0).max(3) as f64 + 2.0).collect();
    let total: f64 = weight.iter().sum();
    // bords des colonnes et des lignes, au pixel pres et sans trou
    let mut xs = vec![x];
    let mut acc = 0.0;
    for wt in &weight { acc += wt; xs.push(x + (w as f64 * acc / total).round() as i32); }
    let ys: Vec<i32> = (0..=nr).map(|r| y + (h as f64 * r as f64 / nr as f64).round() as i32).collect();
    let size = ((t.size_pt / 72.0 * dpi as f64).round() as i32).max(1);
    let pad = (size / 3).max(1);
    let font = if t.font.is_empty() || Path::new(t.font).is_absolute() { t.font.to_string() } else if base.join(t.font).is_file() { base.join(t.font).to_string_lossy().into_owned() } else { t.font.to_string() };
    let mut out = Vec::new();
    let stroke_px = mm_px(t.grid_mm, dpi).max(1);
    // fonds : intitules et autres cases ont chacun le leur
    for (r, row) in cells.iter().enumerate() {
        for (c, (_, head)) in row.iter().enumerate().take(nc) {
            let Some(fill) = (if *head { t.header_fill } else { t.fill }) else { continue };
            out.push(CoverDecor::Shape { shape: ShapeKind::Rect, x: xs[c], y: ys[r], w: xs[c + 1] - xs[c], h: ys[r + 1] - ys[r], fill: Some(fill), stroke: None, stroke_px: 0, radius_px: 0, flip: false, style: LineStyle::Solid, arrow: LineArrow::None, alpha: 1.0 });
        }
    }
    for (r, row) in cells.iter().enumerate() {
        for (c, (text, head)) in row.iter().enumerate().take(nc) {
            if text.is_empty() { continue; }
            let (cw, ch) = (xs[c + 1] - xs[c] - 2 * pad, ys[r + 1] - ys[r]);
            if cw < 1 || ch < 1 { continue; }
            out.push(CoverDecor::Text { text: text.clone(), x: xs[c] + pad, y: ys[r], w: cw, h: ch, size, size_f: size as f32, w_f: cw as f32, color: if *head { t.header_color } else { t.color }, align: t.align, font: font.clone(),
                valign: VAlign::Middle, spacing: 1.0, outline: 0, outline_color: [0, 0, 0], shadow: 0, shadow_color: [0, 0, 0], autofit: true, bold: *head && t.header_bold, italic: false, justify: false, spans: vec![] });
        }
    }
    if let Some(g) = t.grid {
        let line = |x: i32, y: i32, w: i32, h: i32| CoverDecor::Shape { shape: ShapeKind::Line, x, y, w, h, fill: None, stroke: Some(g), stroke_px, radius_px: 0, flip: false, style: LineStyle::Solid, arrow: LineArrow::None, alpha: 1.0 };
        // traits a l'interieur du cadre : les bords exterieurs sont decales d'un demi-trait
        let half = stroke_px / 2;
        for (k, &yy) in ys.iter().enumerate() {
            let yy = if k == 0 { yy + half } else if k == nr { yy - half - stroke_px % 2 } else { yy };
            out.push(line(x, yy, w, 0));
        }
        for (k, &xx) in xs.iter().enumerate() {
            let xx = if k == 0 { xx + half } else if k == nc { xx - half - stroke_px % 2 } else { xx };
            out.push(line(xx, y, 0, h));
        }
    }
    out
}

/// Colonne d'une liste de chapitres.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChapterField { Number, Name, Time }

impl ChapterField {
    pub const ALL: [ChapterField; 3] = [ChapterField::Number, ChapterField::Name, ChapterField::Time];
    pub fn name(self) -> &'static str { match self { ChapterField::Number => "number", ChapterField::Name => "name", ChapterField::Time => "time" } }
    pub fn from_name(s: &str) -> Option<ChapterField> { ChapterField::ALL.into_iter().find(|f| f.name() == s) }
}

/// Cle de `vars` du nombre de chapitres (sur le disque) de la video de rang `video`.
pub fn chapter_count_key(video: usize) -> String { format!("@chap:{video}:count") }
/// Cle de `vars` du nom (`ChapterField::Name`) ou de l'instant (`ChapterField::Time`) du chapitre `k` (0 = le premier) de `video`.
pub fn chapter_key(video: usize, k: usize, field: ChapterField) -> String { format!("@chap:{video}:{k}:{}", field.name()) }
/// Cle de `vars` de l'intitule d'une colonne de la liste des chapitres (dans la langue de l'interface).
pub fn chapter_label_key(field: ChapterField) -> String { format!("@chap:label:{}", field.name()) }

/// Liste des chapitres d'une video : une ligne par chapitre du disque (numero, nom, instant), dans l'ordre du film.
#[derive(Debug, Clone, PartialEq)]
pub struct ChapterTable {
    /// video dont on montre les chapitres ; `None` : a choisir (rien n'est dessine)
    pub video: Option<usize>,
    /// colonnes montrees, dans l'ordre
    pub fields: Vec<ChapterField>,
    /// ligne des intitules
    pub header: bool,
    /// nombre de blocs cote a cote (une longue liste repartie sur plusieurs tableaux, de haut en bas puis de gauche a droite)
    pub columns: usize,
    pub size_pt: f64,
    pub color: [u8; 3],
    pub header_color: [u8; 3],
    pub header_bold: bool,
    pub header_fill: Option<[u8; 3]>,
    pub fill: Option<[u8; 3]>,
    pub grid: Option<[u8; 3]>,
    pub grid_mm: f64,
    pub font: String,
    pub align: Align,
}

impl Default for ChapterTable {
    fn default() -> Self {
        ChapterTable { video: Some(0), fields: ChapterField::ALL.to_vec(), header: true, columns: 1, size_pt: 7.0, color: [255, 255, 255],
            header_color: [255, 255, 255], header_bold: true, header_fill: None, fill: None, grid: None, grid_mm: 0.15, font: String::new(), align: Align::Left }
    }
}

impl ChapterTable {
    fn look(&self) -> TableLook<'_> {
        TableLook { size_pt: self.size_pt, color: self.color, header_color: self.header_color, header_bold: self.header_bold, header_fill: self.header_fill,
            fill: self.fill, grid: self.grid, grid_mm: self.grid_mm, font: &self.font, align: self.align }
    }

    /// Nombre de chapitres de la video montree (0 : pas de video, moins de 2 chapitres, ou duree encore inconnue pour des
    /// chapitres automatiques).
    pub fn count(&self, vars: &BTreeMap<String, String>) -> usize {
        self.video.and_then(|v| vars.get(&chapter_count_key(v))).and_then(|c| c.parse().ok()).unwrap_or(0)
    }

    /// Cellules de chaque bloc (voir `columns`), ligne par ligne, avec pour chacune son type (intitule ?). Les chapitres sont
    /// repartis de haut en bas puis de gauche a droite, chaque bloc avec sa ligne d'intitules ; le dernier bloc, plus court, est
    /// complete de cases vides (memes hauteurs de ligne partout).
    pub fn blocks(&self, vars: &BTreeMap<String, String>) -> Vec<Vec<Vec<(String, bool)>>> {
        let (Some(v), n) = (self.video, self.count(vars)) else { return vec![] };
        if n == 0 || self.fields.is_empty() { return vec![]; }
        let label = |f: ChapterField| vars.get(&chapter_label_key(f)).cloned().unwrap_or_else(|| f.name().to_string());
        let val = |k: usize, f: ChapterField| match f {
            ChapterField::Number => (k + 1).to_string(),
            _ => vars.get(&chapter_key(v, k, f)).cloned().unwrap_or_default(),
        };
        let per = n.div_ceil(self.columns.clamp(1, n));
        let cols = n.div_ceil(per);
        (0..cols).map(|b| {
            let mut rows: Vec<Vec<(String, bool)>> = Vec::new();
            if self.header { rows.push(self.fields.iter().map(|&f| (label(f), true)).collect()); }
            for k in b * per..(b + 1) * per {
                rows.push(self.fields.iter().map(|&f| (if k < n { val(k, f) } else { String::new() }, false)).collect());
            }
            rows
        }).collect()
    }

    /// Dessin : les blocs cote a cote, de largeurs egales, separes de 2 mm.
    fn decors(&self, (x, y, w, h): (i32, i32, i32, i32), dpi: u32, vars: &BTreeMap<String, String>, base: &Path) -> Vec<CoverDecor> {
        let blocks = self.blocks(vars);
        let nb = blocks.len() as i32;
        if nb == 0 { return vec![]; }
        let gap = if nb > 1 { mm_px(2.0, dpi).min(w / (4 * nb)) } else { 0 };
        let inner = (w - gap * (nb - 1)) as f64;
        let look = self.look();
        let mut out = Vec::new();
        for (b, cells) in blocks.iter().enumerate() {
            let b = b as i32;
            let x0 = x + (inner * b as f64 / nb as f64).round() as i32 + gap * b;
            let x1 = x + (inner * (b + 1) as f64 / nb as f64).round() as i32 + gap * b;
            out.extend(grid_decors(cells, &look, (x0, y, x1 - x0, h), dpi, base));
        }
        out
    }
}

/// Element de jaquette. Position et taille en millimetres depuis le coin haut gauche de la jaquette *rognee* (le fond perdu a
/// donc des coordonnees negatives) ; `rot` : rotation libre en degres (sens horaire, dans ]-180, 180]) autour du centre du cadre,
/// qui reste celui de l'element a plat (une ligne et ses extremites ne tournent pas : `rot` est ignore).
#[derive(Debug, Clone, PartialEq)]
pub struct CoverItem {
    pub kind: CoverKind,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub rot: f64,
    pub name: String,
    /// numero du calque (0 = le plus en arriere)
    pub layer: usize,
}

impl CoverItem {
    pub fn text(text: &str, x: f64, y: f64, w: f64, h: f64, size_pt: f64) -> CoverItem {
        CoverItem { kind: CoverKind::Text { text: text.into(), size_pt, color: [255, 255, 255], align: Align::Center, font: String::new(), fx: TextFx::default() }, x, y, w, h, rot: 0.0, name: String::new(), layer: 0 }
    }
    /// Rectangle plein blanc, ellipse pleine blanche, ou trait blanc de 0,5 mm.
    /// Extremites d'une ligne (debut = a gauche) ; `None` pour tout autre element.
    pub fn line_ends(&self) -> Option<((f64, f64), (f64, f64))> {
        match &self.kind {
            CoverKind::Shape { shape: ShapeKind::Line, flip, .. } => Some(if *flip { ((self.x, self.y + self.h), (self.x + self.w, self.y)) } else { ((self.x, self.y), (self.x + self.w, self.y + self.h)) }),
            _ => None,
        }
    }

    /// Place une ligne entre deux extremites (le cadre est le rectangle englobant). Sans effet sur un autre element.
    pub fn set_line_ends(&mut self, a: (f64, f64), b: (f64, f64)) {
        let r = |v: f64| (v * 100.0).round() / 100.0;
        if let CoverKind::Shape { shape: ShapeKind::Line, flip, .. } = &mut self.kind {
            *flip = (a.0 - b.0) * (a.1 - b.1) < 0.0;
            self.x = r(a.0.min(b.0));
            self.y = r(a.1.min(b.1));
            self.w = r((a.0 - b.0).abs());
            self.h = r((a.1 - b.1).abs());
        }
    }

    /// Deplace une extremite d'une ligne : `moving_start` indique si c'est le bout « debut » (celui qui porte `LineArrow::Start`) ;
    /// `fixed` est l'autre bout, `to` la nouvelle position. Les pointes de fleche suivent leur extremite meme si les bouts se croisent.
    pub fn move_line_end(&mut self, moving_start: bool, fixed: (f64, f64), to: (f64, f64)) {
        let (st, en) = match &self.kind { CoverKind::Shape { shape: ShapeKind::Line, arrow, .. } => arrow.flags(), _ => return };
        let (mv, fx) = if moving_start { (st, en) } else { (en, st) };
        self.set_line_ends(fixed, to);
        // le bout « debut » est le plus a gauche (a x egal, le plus haut)
        let to_is_start = to.0 < fixed.0 || (to.0 == fixed.0 && to.1 <= fixed.1);
        let (a, b) = if to_is_start { (mv, fx) } else { (fx, mv) };
        if let CoverKind::Shape { arrow, .. } = &mut self.kind { *arrow = LineArrow::from_flags(a, b); }
    }

    pub fn shape(shape: ShapeKind, x: f64, y: f64, w: f64, h: f64) -> CoverItem {
        let (fill, stroke) = if shape == ShapeKind::Line { (None, Some([255, 255, 255])) } else { (Some([255, 255, 255]), None) };
        CoverItem { kind: CoverKind::Shape { shape, fill, stroke, stroke_mm: 0.5, radius_mm: 0.0, flip: false, style: LineStyle::Solid, arrow: LineArrow::None }, x, y, w, h, rot: 0.0, name: String::new(), layer: 0 }
    }
    /// Image d'une video (a choisir) : 16/9 par defaut.
    pub fn video_image(x: f64, y: f64, w: f64, h: f64) -> CoverItem {
        CoverItem { kind: CoverKind::VideoImage { frame: VideoFrame { video: None, at: 0.0, crop: None } }, x, y, w, h, rot: 0.0, name: String::new(), layer: 0 }
    }
    pub fn image(path: &str, x: f64, y: f64, w: f64, h: f64) -> CoverItem {
        CoverItem { kind: CoverKind::Image { path: path.into() }, x, y, w, h, rot: 0.0, name: String::new(), layer: 0 }
    }
}

/// Ligne d'un texte justifie : ses mots, et si c'est la derniere de son paragraphe (elle n'est alors pas etiree).
#[derive(Debug, Clone, PartialEq)]
pub struct JustLine {
    pub words: Vec<String>,
    pub last: bool,
}

/// Coupe des paragraphes en lignes de largeur `avail` au plus (glouton, aux espaces). `width` mesure un mot, `space` est la largeur
/// d'une espace. Un mot plus large que `avail` occupe seul sa ligne. Un paragraphe vide donne une ligne vide ; chaque paragraphe
/// finit par une ligne `last`.
pub fn wrap_words(paragraphs: &[&str], avail: f32, width: &dyn Fn(&str) -> f32, space: f32) -> Vec<JustLine> {
    let mut out = Vec::new();
    for p in paragraphs {
        let mut cur: Vec<String> = Vec::new();
        let mut cur_w = 0.0f32;
        for word in p.split_whitespace() {
            let ww = width(word);
            if !cur.is_empty() && cur_w + space + ww > avail {
                out.push(JustLine { words: std::mem::take(&mut cur), last: false });
                cur_w = 0.0;
            }
            cur_w += if cur.is_empty() { ww } else { space + ww };
            cur.push(word.to_string());
        }
        out.push(JustLine { words: cur, last: true });
    }
    out
}

/// Zone de la jaquette. Boitier cristal : `Front` est le livret, `Back` le dos de la carte arriere, `Spine` et `SpineRight` ses
/// tranches gauche et droite (keepcase : `SpineRight` est la tranche unique).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone { Back, Spine, SpineRight, Front }

/// Type de boitier : keepcase (une feuille dos | tranche | face qui s'enroule) ou boitier cristal (deux pieces : le livret sous le
/// couvercle et la carte arriere, sous le plateau, pliee en deux tranches).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseKind { Keepcase, Jewel }

impl CaseKind {
    pub fn name(self) -> &'static str { match self { CaseKind::Keepcase => "keepcase", CaseKind::Jewel => "jewel" } }
    pub fn from_name(s: &str) -> Option<CaseKind> { match s { "keepcase" => Some(CaseKind::Keepcase), "jewel" => Some(CaseKind::Jewel), _ => None } }
    pub fn label(self) -> &'static str { match self { CaseKind::Keepcase => tr("Keepcase (Blu-ray / DVD)"), CaseKind::Jewel => tr("Jewel case") } }
}

/// Boitier cristal : ecart (mm) entre le livret et la carte arriere sur la feuille, en plus de leurs deux fonds perdus (de quoi
/// passer les ciseaux et tracer les reperes de coupe sans qu'ils se touchent).
pub const JEWEL_GAP_MM: f64 = 10.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Cover {
    pub case: CaseKind,
    /// largeur du dos et de la face (mm) ; boitier cristal : largeur du livret
    pub face_mm: f64,
    /// hauteur de la feuille ; boitier cristal : hauteur du livret
    pub height_mm: f64,
    /// largeur de la tranche ; boitier cristal : largeur de chacune des deux tranches de la carte arriere
    pub spine_mm: f64,
    /// boitier cristal : largeur du dos de la carte arriere (entre les tranches) et hauteur de cette carte
    pub tray_mm: f64,
    pub tray_height_mm: f64,
    pub bleed_mm: f64,
    /// couleurs de fond du dos, de la tranche et de la face
    pub colors: [[u8; 3]; 3],
    /// image couvrant toute la feuille (fond perdu compris), facultative
    pub bg_image: String,
    /// traits de coupe et de pliage autour de la feuille
    pub marks: bool,
    pub dpi: u32,
    pub items: Vec<CoverItem>,
    /// calques, du plus en arriere au plus en avant ; vide : un seul calque implicite
    pub layers: Vec<CoverLayer>,
}

impl Default for Cover {
    fn default() -> Cover {
        Cover { case: CaseKind::Keepcase, face_mm: 129.0, height_mm: 148.0, spine_mm: 11.0, tray_mm: 137.0, tray_height_mm: 118.0, bleed_mm: 3.0, colors: [[24, 28, 40], [40, 60, 110], [24, 28, 40]], bg_image: String::new(), marks: false, dpi: 600, items: vec![], layers: vec![] }
    }
}

/// Format usuel de jaquette (mm) ; voir les champs de `Cover`.
#[derive(Debug, Clone, Copy)]
pub struct CoverFormat { pub name: &'static str, pub case: CaseKind, pub face_mm: f64, pub height_mm: f64, pub spine_mm: f64, pub tray_mm: f64, pub tray_height_mm: f64 }

const fn keepcase(name: &'static str, face_mm: f64, height_mm: f64, spine_mm: f64) -> CoverFormat {
    CoverFormat { name, case: CaseKind::Keepcase, face_mm, height_mm, spine_mm, tray_mm: 137.0, tray_height_mm: 118.0 }
}

/// Formats usuels.
pub const FORMATS: [CoverFormat; 6] = [
    keepcase("Blu-ray standard (11 mm spine)", 129.0, 148.0, 11.0),
    keepcase("Thick Blu-ray (14 mm spine)", 129.0, 148.0, 14.0),
    keepcase("Standard DVD (14 mm spine)", 129.0, 183.0, 14.0),
    keepcase("Slim DVD (7 mm spine)", 129.0, 183.0, 7.0),
    keepcase("Slim Blu-ray (7 mm spine)", 129.0, 148.0, 7.0),
    // livret 120 x 120 sous le couvercle ; carte arriere 150 x 118 : dos de 137 mm entre deux tranches de 6,5 mm
    CoverFormat { name: "Jewel case (120 × 120 mm booklet, 150 × 118 mm tray card)", case: CaseKind::Jewel, face_mm: 120.0, height_mm: 120.0, spine_mm: 6.5, tray_mm: 137.0, tray_height_mm: 118.0 },
];

/// Rang dans `FORMATS` du boitier cristal.
pub const JEWEL_FORMAT: usize = 5;

/// Resultat de la mise en page en pixels.
#[derive(Debug, Clone)]
pub struct CoverLayout {
    /// taille de l'image de la feuille entiere (fond perdu compris)
    pub size: (u32, u32),
    /// zones colorees (x, y, w, h) en pixels, etendues jusqu'au bord du fond perdu
    pub fills: Vec<((i32, i32, i32, i32), [u8; 3])>,
    pub bg_image: Option<PathBuf>,
    /// elements : cadre et contenu en pixels (a plat), rotation
    pub items: Vec<(CoverDecor, Spin)>,
}

/// Rotation d'un dessin pose : angle en degres (sens horaire) autour du point (cx, cy), en pixels de la feuille. Les morceaux
/// d'un meme element (tableau, code-barres, fond d'un texte) tournent autour du centre de l'element.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Spin {
    pub deg: f64,
    pub cx: f64,
    pub cy: f64,
}

impl Spin {
    pub fn is_rotated(&self) -> bool { crate::rotate::is_rotated(self.deg) }
    /// La meme rotation, le pivot decale de (dx, dy).
    pub fn shifted(self, dx: f64, dy: f64) -> Spin { Spin { cx: self.cx + dx, cy: self.cy + dy, ..self } }
    /// Rectangle englobant (pixels entiers) du cadre `r` elargi de `m` de chaque cote, une fois tourne.
    pub fn bbox(&self, r: (i32, i32, i32, i32), m: i32) -> (i32, i32, i32, i32) {
        let (x, y, w, h) = (r.0 - m, r.1 - m, r.2 + 2 * m, r.3 + 2 * m);
        if !self.is_rotated() { return (x, y, w, h); }
        let c = (self.cx, self.cy);
        let pts = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)].map(|(a, b)| crate::rotate::rotate_pt((a as f64, b as f64), c, self.deg));
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for (a, b) in pts { x0 = x0.min(a); y0 = y0.min(b); x1 = x1.max(a); y1 = y1.max(b); }
        let (ix, iy) = (x0.floor() as i32, y0.floor() as i32);
        (ix, iy, x1.ceil() as i32 - ix, y1.ceil() as i32 - iy)
    }
}

/// Marge (pixels) autour du cadre d'un dessin ou il peut deborder : contour et ombre d'un texte, bords lisses d'une forme.
pub fn decor_margin(d: &CoverDecor) -> i32 {
    match d {
        CoverDecor::Text { outline, shadow, size, .. } => outline + shadow + 2 + size / 6,
        CoverDecor::Shape { stroke_px, .. } => 2 + stroke_px,
        CoverDecor::Image { .. } => 1,
    }
}

/// Rotation de l'element `it` (pivot : centre de son cadre) sur une feuille a `dpi` dont le fond perdu fait `b` pixels.
fn item_spin(it: &CoverItem, b: i32, dpi: u32) -> Spin {
    if matches!(&it.kind, CoverKind::Shape { shape: ShapeKind::Line, .. }) || !crate::rotate::is_rotated(it.rot) { return Spin::default(); }
    // centre du cadre en pixels tel qu'il est pose (memes arrondis que le dessin) : un quart de tour reste net
    let (x, y, w, h) = (b + mm_px(it.x, dpi), b + mm_px(it.y, dpi), mm_px(it.w, dpi).max(1), mm_px(it.h, dpi).max(1));
    Spin { deg: crate::rotate::norm(it.rot), cx: x as f64 + w as f64 / 2.0, cy: y as f64 + h as f64 / 2.0 }
}

/// Element pose, en pixels (cadre et contenu).
#[derive(Debug, Clone, PartialEq)]
pub enum CoverDecor {
    /// `size_f` et `w_f` : taille et largeur exactes en pixels (sans arrondi) ; le texte justifie coupe ses lignes d'apres elles pour que
    /// les retours a la ligne ne changent pas avec la resolution de l'apercu
    /// `spans` : parties mises en forme a part (rangs de caracteres de `text`)
    Text { text: String, x: i32, y: i32, w: i32, h: i32, size: i32, size_f: f32, w_f: f32, color: [u8; 3], align: Align, font: String, valign: VAlign, spacing: f32, outline: i32, outline_color: [u8; 3], shadow: i32, shadow_color: [u8; 3], autofit: bool, bold: bool, italic: bool, justify: bool, spans: Vec<crate::rich::TextSpan> },
    Image { path: PathBuf, x: i32, y: i32, w: i32, h: i32 },
    /// `alpha` : opacite (1 = opaque)
    Shape { shape: ShapeKind, x: i32, y: i32, w: i32, h: i32, fill: Option<[u8; 3]>, stroke: Option<[u8; 3]>, stroke_px: i32, radius_px: i32, flip: bool, style: LineStyle, arrow: LineArrow, alpha: f32 },
}

impl CoverDecor {
    /// Cadre (x, y, largeur, hauteur).
    pub fn rect(&self) -> (i32, i32, i32, i32) {
        match self { CoverDecor::Text { x, y, w, h, .. } | CoverDecor::Image { x, y, w, h, .. } | CoverDecor::Shape { x, y, w, h, .. } => (*x, *y, *w, *h) }
    }
    /// Le meme element dans un autre cadre.
    pub fn with_rect(mut self, nx: i32, ny: i32, nw: i32, nh: i32) -> CoverDecor {
        match &mut self { CoverDecor::Text { x, y, w, h, .. } | CoverDecor::Image { x, y, w, h, .. } | CoverDecor::Shape { x, y, w, h, .. } => { *x = nx; *y = ny; *w = nw; *h = nh; } }
        self
    }
}

fn mm_px(mm: f64, dpi: u32) -> i32 { (mm / 25.4 * dpi as f64).round() as i32 }

fn color_hex(c: [u8; 3]) -> Value { Value::Str(format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])) }
fn color_from(v: Option<&Value>, d: [u8; 3]) -> [u8; 3] {
    let Some(s) = v.and_then(Value::as_str) else { return d };
    let s = s.trim_start_matches('#');
    match u32::from_str_radix(s, 16) { Ok(n) if s.len() == 6 => [(n >> 16) as u8, (n >> 8) as u8, n as u8], _ => d }
}

/// Dessin d'un element simple (texte, image, forme) en pixels a `dpi`, avec sa rotation ; `b` : fond perdu en pixels. Les tableaux,
/// codes-barres et fonds de texte sont poses a part par `Cover::layout_with`.
fn item_decor_px(it: &CoverItem, b: i32, dpi: u32, base: &Path, vars: &BTreeMap<String, String>) -> Option<(CoverDecor, Spin)> {
    let abs = |p: &str| -> PathBuf { let q = Path::new(p); if q.is_absolute() { q.to_path_buf() } else { base.join(q) } };
        let (x, y) = (b + mm_px(it.x, dpi), b + mm_px(it.y, dpi));
        let is_line = matches!(&it.kind, CoverKind::Shape { shape: ShapeKind::Line, .. });
        // une ligne peut etre exactement horizontale ou verticale (cadre de largeur ou hauteur nulle)
        let (iw, ih) = if is_line { (mm_px(it.w, dpi).max(0), mm_px(it.h, dpi).max(0)) } else { (mm_px(it.w, dpi).max(1), mm_px(it.h, dpi).max(1)) };
        let d = match &it.kind {
            CoverKind::Text { text, size_pt, color, align, font, fx } => {
                let (text, mut spans) = crate::rich::substitute(text, &fx.spans, vars);
                if text.is_empty() { return None; }
                // taille d'une portion : facteur de la taille du texte (l'ajustement au cadre reduit tout le texte d'autant)
                for s in &mut spans { if let Some(p) = s.style.size { s.style.size = Some(p / size_pt.max(0.1)); } }
                let font = if font.is_empty() || Path::new(font).is_absolute() { font.clone() } else if base.join(font).is_file() { base.join(font).to_string_lossy().into_owned() } else { font.clone() };
                CoverDecor::Text { text, x, y, w: iw, h: ih, size: ((size_pt / 72.0 * dpi as f64).round() as i32).max(1), size_f: (size_pt / 72.0 * dpi as f64).max(1.0) as f32, w_f: (it.w / 25.4 * dpi as f64) as f32, color: *color, align: *align, font, valign: fx.valign,
                    spacing: fx.spacing as f32, outline: if fx.outline_mm > 0.0 { mm_px(fx.outline_mm, dpi).max(1) } else { 0 }, outline_color: fx.outline_color,
                    shadow: if fx.shadow_mm > 0.0 { mm_px(fx.shadow_mm, dpi).max(1) } else { 0 }, shadow_color: fx.shadow_color, autofit: fx.autofit, bold: fx.bold, italic: fx.italic, justify: fx.justify, spans }
            }
            CoverKind::Image { path } => {
                if path.is_empty() { return None; }
                CoverDecor::Image { path: abs(path), x, y, w: iw, h: ih }
            }
            CoverKind::VideoImage { frame } => {
                // l'image extraite est donnee par `vars` ; sans elle (pas encore prete, video a choisir) l'element est ignore
                let p = vars.get(&frame_key(frame)?)?;
                CoverDecor::Image { path: PathBuf::from(p), x, y, w: iw, h: ih }
            }
            CoverKind::InfoTable { .. } | CoverKind::ChapterTable { .. } | CoverKind::Barcode { .. } => return None,
            CoverKind::Shape { shape, fill, stroke, stroke_mm, radius_mm, flip, style, arrow } => {
                CoverDecor::Shape { flip: *flip, style: *style, arrow: *arrow, shape: *shape, x, y, w: iw, h: ih, fill: *fill, stroke: *stroke, stroke_px: if stroke.is_some() { mm_px(*stroke_mm, dpi).max(1) } else { 0 }, radius_px: mm_px(*radius_mm, dpi).max(0), alpha: 1.0 }
            }
        };
    Some((d, item_spin(it, b, dpi)))
}

/// Dessin d'un element en pixels a `dpi` (feuille dont le fond perdu fait `bleed_mm`), comme dans `Cover::layout_with` : pour un
/// texte, son cadre et son texte (champs remplaces) sans son fond. `None` : rien a dessiner (texte vide, image manquante...).
pub fn item_decor(it: &CoverItem, bleed_mm: f64, dpi: u32, base: &Path, vars: &BTreeMap<String, String>) -> Option<(CoverDecor, Spin)> {
    let dpi = dpi.max(30);
    item_decor_px(it, mm_px(bleed_mm, dpi), dpi, base, vars)
}

impl Cover {
    /// Taille de la feuille rognee (mm) ; boitier cristal : rectangle englobant le livret et la carte arriere.
    pub fn trim_mm(&self) -> (f64, f64) {
        match self.case {
            CaseKind::Keepcase => (2.0 * self.face_mm + self.spine_mm, self.height_mm),
            CaseKind::Jewel => (self.face_mm.max(self.tray_width_mm()), self.height_mm + self.jewel_gap_mm() + self.tray_height_mm),
        }
    }
    /// Boitier cristal : largeur totale de la carte arriere (dos et deux tranches).
    pub fn tray_width_mm(&self) -> f64 { self.tray_mm + 2.0 * self.spine_mm }
    /// Boitier cristal : ecart entre le bas du livret rogne et le haut de la carte arriere rognee.
    pub fn jewel_gap_mm(&self) -> f64 { 2.0 * self.bleed_mm + JEWEL_GAP_MM }
    /// Pieces a decouper (x, y, w, h), en mm depuis le coin de la feuille rognee : la jaquette entiere, ou le livret puis la carte
    /// arriere (centres l'un sous l'autre).
    pub fn pieces_mm(&self) -> Vec<(f64, f64, f64, f64)> {
        let (tw, th) = self.trim_mm();
        match self.case {
            CaseKind::Keepcase => vec![(0.0, 0.0, tw, th)],
            CaseKind::Jewel => {
                let tray = self.tray_width_mm();
                vec![((tw - self.face_mm) / 2.0, 0.0, self.face_mm, self.height_mm), ((tw - tray) / 2.0, th - self.tray_height_mm, tray, self.tray_height_mm)]
            }
        }
    }
    /// Plis : abscisse et etendue verticale (x, y0, y1) en mm.
    pub fn folds_mm(&self) -> Vec<(f64, f64, f64)> {
        let (a, b) = (self.zone_mm(Zone::Spine), self.zone_mm(Zone::SpineRight));
        match self.case {
            CaseKind::Keepcase => vec![(a.0, 0.0, a.3), (a.0 + a.2, 0.0, a.3)],
            CaseKind::Jewel => vec![(a.0 + a.2, a.1, a.1 + a.3), (b.0, b.1, b.1 + b.3)],
        }
    }
    /// Taille de la feuille avec fond perdu (mm).
    pub fn sheet_mm(&self) -> (f64, f64) { let t = self.trim_mm(); (t.0 + 2.0 * self.bleed_mm, t.1 + 2.0 * self.bleed_mm) }
    /// Rectangle (x, y, largeur, hauteur) de chaque zone, en mm depuis le coin de la feuille rognee.
    pub fn zone_mm(&self, z: Zone) -> (f64, f64, f64, f64) {
        if self.case == CaseKind::Jewel {
            let p = self.pieces_mm();
            let ((bx, by, bw, bh), (tx, ty, _, th)) = (p[0], p[1]);
            let sp = self.spine_mm;
            return match z {
                Zone::Front => (bx, by, bw, bh),
                Zone::Spine => (tx, ty, sp, th),
                Zone::Back => (tx + sp, ty, self.tray_mm, th),
                Zone::SpineRight => (tx + sp + self.tray_mm, ty, sp, th),
            };
        }
        match z {
            Zone::Back => (0.0, 0.0, self.face_mm, self.height_mm),
            Zone::Spine | Zone::SpineRight => (self.face_mm, 0.0, self.spine_mm, self.height_mm),
            Zone::Front => (self.face_mm + self.spine_mm, 0.0, self.face_mm, self.height_mm),
        }
    }
    pub fn is_default(&self) -> bool { *self == Cover::default() }

    /// Ajuste les dimensions a un format usuel (rang dans `FORMATS`).
    pub fn set_format(&mut self, k: usize) {
        if let Some(f) = FORMATS.get(k) {
            self.case = f.case;
            (self.face_mm, self.height_mm, self.spine_mm, self.tray_mm, self.tray_height_mm) = (f.face_mm, f.height_mm, f.spine_mm, f.tray_mm, f.tray_height_mm);
        }
    }

    /// Mise en page en pixels a `dpi` points par pouce ; `base` : dossier du projet (chemins relatifs).
    pub fn layout(&self, dpi: u32, base: &Path) -> CoverLayout { self.layout_with(dpi, base, &BTreeMap::new()) }

    /// Comme `layout`, en remplacant dans les textes les champs `{nom}` par leur valeur dans `vars` (voir `FIELDS`).
    pub fn layout_with(&self, dpi: u32, base: &Path, vars: &BTreeMap<String, String>) -> CoverLayout {
        let dpi = dpi.max(30);
        let (sw, sh) = self.sheet_mm();
        let size = (mm_px(sw, dpi).max(1) as u32, mm_px(sh, dpi).max(1) as u32);
        let b = mm_px(self.bleed_mm, dpi);
        let (fw, sp) = (mm_px(self.face_mm, dpi), mm_px(self.spine_mm, dpi));
        let (w, h) = (size.0 as i32, size.1 as i32);
        // les zones d'extremite debordent sur le fond perdu ; les separations tombent au pixel pres sans trou
        let fills = match self.case {
            CaseKind::Keepcase => vec![
                ((0, 0, b + fw, h), self.colors[0]),
                ((b + fw, 0, sp, h), self.colors[1]),
                ((b + fw + sp, 0, w - (b + fw + sp), h), self.colors[2]),
            ],
            CaseKind::Jewel => {
                // fond blanc entre les pieces ; chaque piece deborde de son fond perdu sur ses bords exterieurs
                let px = |mm: f64| b + mm_px(mm, dpi);
                let (f, l, r) = (self.zone_mm(Zone::Front), self.zone_mm(Zone::Spine), self.zone_mm(Zone::SpineRight));
                let (fx0, fy0, fx1, fy1) = (px(f.0) - b, px(f.1) - b, px(f.0 + f.2) + b, px(f.1 + f.3) + b);
                let (x0, x1, x2, x3) = (px(l.0), px(l.0 + l.2), px(r.0), px(r.0 + r.2));
                let (y0, y1) = (px(l.1) - b, px(l.1 + l.3) + b);
                vec![
                    ((0, 0, w, h), [255, 255, 255]),
                    ((fx0, fy0, fx1 - fx0, fy1 - fy0), self.colors[2]),
                    ((x0 - b, y0, x1 - x0 + b, y1 - y0), self.colors[1]),
                    ((x1, y0, x2 - x1, y1 - y0), self.colors[0]),
                    ((x2, y0, x3 - x2 + b, y1 - y0), self.colors[1]),
                ]
            }
        };
        let abs = |p: &str| -> PathBuf { let q = Path::new(p); if q.is_absolute() { q.to_path_buf() } else { base.join(q) } };
        let mut items = Vec::new();
        for i in draw_order(&self.items, &self.layers) {
            let it = &self.items[i];
            match &it.kind {
                // un tableau : plusieurs dessins, tournes ensemble autour du centre du tableau
                CoverKind::InfoTable { table } => {
                    let r = (b + mm_px(it.x, dpi), b + mm_px(it.y, dpi), mm_px(it.w, dpi).max(1), mm_px(it.h, dpi).max(1));
                    let sp = item_spin(it, b, dpi);
                    items.extend(table.decors(r, dpi, vars, base).into_iter().map(|d| (d, sp)));
                }
                CoverKind::ChapterTable { table } => {
                    let r = (b + mm_px(it.x, dpi), b + mm_px(it.y, dpi), mm_px(it.w, dpi).max(1), mm_px(it.h, dpi).max(1));
                    let sp = item_spin(it, b, dpi);
                    items.extend(table.decors(r, dpi, vars, base).into_iter().map(|d| (d, sp)));
                }
                // un code-barres : fond, barres et texte
                CoverKind::Barcode { code } => {
                    let r = (b + mm_px(it.x, dpi), b + mm_px(it.y, dpi), mm_px(it.w, dpi).max(1), mm_px(it.h, dpi).max(1));
                    let sp = item_spin(it, b, dpi);
                    items.extend(code.decors(r, dpi, it.w, vars, base).into_iter().map(|d| (d, sp)));
                }
                // texte sur fond : un rectangle de la taille du cadre, dessine juste dessous (meme rotation)
                CoverKind::Text { fx: TextFx { bg: Some(c), bg_radius_mm, bg_opacity, .. }, .. } => {
                    let r = (b + mm_px(it.x, dpi), b + mm_px(it.y, dpi), mm_px(it.w, dpi).max(1), mm_px(it.h, dpi).max(1));
                    items.push((CoverDecor::Shape { flip: false, style: LineStyle::Solid, arrow: LineArrow::None, shape: ShapeKind::Rect, x: r.0, y: r.1, w: r.2, h: r.3,
                        fill: Some(*c), stroke: None, stroke_px: 0, radius_px: mm_px(*bg_radius_mm, dpi).max(0), alpha: (*bg_opacity).min(100) as f32 / 100.0 }, item_spin(it, b, dpi)));
                    items.extend(item_decor_px(it, b, dpi, base, vars));
                }
                _ => items.extend(item_decor_px(it, b, dpi, base, vars)),
            }
        }
        CoverLayout { size, fills, bg_image: if self.bg_image.is_empty() { None } else { Some(abs(&self.bg_image)) }, items }
    }

    /// PDF de la jaquette a partir de son image `sheet` (feuille entiere, fond perdu compris). Avec les traits de coupe, la page
    /// est agrandie de 10 mm de chaque cote : traits de coupe aux quatre coins de la jaquette rognee, traits de pliage de la tranche.
    /// Traits de coupe aux quatre coins de la jaquette rognee dont le coin haut gauche est en (x0, y0) sur la page, et traits de
    /// pliage de la tranche en haut et en bas (mm depuis le coin haut gauche de la page).
    /// Boitier cristal : les memes reperes autour de chacune des deux pieces.
    fn cut_lines(&self, ox: f64, oy: f64) -> Vec<(f64, f64, f64, f64)> {
        let t = 6.0; // longueur des traits
        let gap = 1.5; // ecart entre le trait et le coin (pour ne pas couvrir le fond perdu)
        let mut lines = vec![];
        for (px, py, pw, ph) in self.pieces_mm() {
            let (x0, y0, x1, y1) = (ox + px, oy + py, ox + px + pw, oy + py + ph);
            for &(x, y, dx, dy) in &[(x0, y0, -1.0, -1.0), (x1, y0, 1.0, -1.0), (x0, y1, -1.0, 1.0), (x1, y1, 1.0, 1.0)] {
                lines.push((x + dx * gap, y, x + dx * (gap + t), y));
                lines.push((x, y + dy * gap, x, y + dy * (gap + t)));
            }
        }
        for (fx, fy0, fy1) in self.folds_mm() {
            let (fx, fy0, fy1) = (ox + fx, oy + fy0, oy + fy1);
            lines.push((fx, fy0 - gap, fx, fy0 - gap - t));
            lines.push((fx, fy1 + gap, fx, fy1 + gap + t));
        }
        lines
    }

    /// PDF sur une page A4 (portrait ou paysage selon la place), jaquette a sa taille reelle, centree, avec traits de coupe et de
    /// pliage : a imprimer a 100 % (sans « ajuster a la page ») puis a decouper.
    pub fn to_pdf_a4(&self, sheet: &RgbaImage, title: &str) -> Result<Vec<u8>, String> { self.to_pdf_a4_color(sheet, title, &ColorOut::Rgb) }

    /// Comme `to_pdf_a4`, dans les couleurs d'impression `color` (RVB ou CMJN).
    pub fn to_pdf_a4_color(&self, sheet: &RgbaImage, title: &str, color: &ColorOut) -> Result<Vec<u8>, String> {
        let (sw, sh) = self.sheet_mm();
        let (tw, th) = self.trim_mm();
        let page = a4_page(tw, th, tr("The cover"))?;
        let (x0, y0) = ((page.0 - tw) / 2.0, (page.1 - th) / 2.0);
        let b = self.bleed_mm;
        let lines = self.cut_lines(x0, y0);
        Ok(pdf::sheet_pdf(&pdf::SheetPage { page_mm: page, img: sheet, place_mm: (x0 - b, y0 - b, sw, sh), bleed_mm: b, lines_mm: &lines, clip_mm: &[], circles_mm: &[], title, color }))
    }

    pub fn to_pdf(&self, sheet: &RgbaImage, title: &str) -> Vec<u8> { self.to_pdf_color(sheet, title, &ColorOut::Rgb) }

    /// Comme `to_pdf`, dans les couleurs d'impression `color` (RVB ou CMJN).
    pub fn to_pdf_color(&self, sheet: &RgbaImage, title: &str, color: &ColorOut) -> Vec<u8> {
        let (sw, sh) = self.sheet_mm();
        let b = self.bleed_mm;
        let (page, place, lines) = if self.marks {
            let m = 10.0;
            ((sw + 2.0 * m, sh + 2.0 * m), (m, m, sw, sh), self.cut_lines(m + b, m + b))
        } else { ((sw, sh), (0.0, 0.0, sw, sh), vec![]) };
        pdf::sheet_pdf(&pdf::SheetPage { page_mm: page, img: sheet, place_mm: place, bleed_mm: b, lines_mm: &lines, clip_mm: &[], circles_mm: &[], title, color })
    }

    // ------------------------------------------------------------------ JSON
    pub fn to_value(&self) -> Option<Value> {
        if self.is_default() { return None; }
        let n = |x: f64| Value::Num(x);
        let mut o: Vec<(String, Value)> = vec![
            ("face_width_mm".into(), n(self.face_mm)), ("height_mm".into(), n(self.height_mm)), ("spine_mm".into(), n(self.spine_mm)), ("bleed_mm".into(), n(self.bleed_mm)),
            ("colors".into(), Value::Obj(vec![("back".into(), color_hex(self.colors[0])), ("spine".into(), color_hex(self.colors[1])), ("front".into(), color_hex(self.colors[2]))])),
            ("crop_marks".into(), Value::Bool(self.marks)), ("dpi".into(), n(self.dpi as f64)),
        ];
        if self.case == CaseKind::Jewel {
            o.insert(0, ("case".into(), Value::Str(self.case.name().into())));
            o.push(("tray_back_mm".into(), n(self.tray_mm)));
            o.push(("tray_height_mm".into(), n(self.tray_height_mm)));
        }
        if !self.bg_image.is_empty() { o.push(("background_image".into(), Value::Str(self.bg_image.clone()))); }
        let items: Vec<Value> = self.items.iter().map(item_to_value).collect();
        if !self.layers.is_empty() { o.push(("layers".into(), layers_to_value(&self.layers))); }
        o.push(("items".into(), Value::Arr(items)));
        Some(Value::Obj(o))
    }

    pub fn from_value(v: Option<&Value>) -> Result<Cover, String> {
        let mut c = Cover::default();
        let Some(v) = v else { return Ok(c) };
        let num = |k: &str, d: f64| v.get(k).and_then(Value::as_f64).filter(|x| x.is_finite()).unwrap_or(d);
        c.face_mm = num("face_width_mm", c.face_mm).clamp(20.0, 400.0);
        c.height_mm = num("height_mm", c.height_mm).clamp(20.0, 400.0);
        c.spine_mm = num("spine_mm", c.spine_mm).clamp(0.0, 100.0);
        c.bleed_mm = num("bleed_mm", c.bleed_mm).clamp(0.0, 20.0);
        c.case = v.get("case").and_then(Value::as_str).and_then(CaseKind::from_name).unwrap_or(CaseKind::Keepcase);
        c.tray_mm = num("tray_back_mm", c.tray_mm).clamp(20.0, 400.0);
        c.tray_height_mm = num("tray_height_mm", c.tray_height_mm).clamp(20.0, 400.0);
        c.dpi = num("dpi", c.dpi as f64).round().clamp(72.0, 600.0) as u32;
        c.marks = v.get("crop_marks").and_then(Value::as_bool).unwrap_or(false);
        if let Some(cs) = v.get("colors") {
            for (i, k) in ["back", "spine", "front"].iter().enumerate() { c.colors[i] = color_from(cs.get(k), c.colors[i]); }
        }
        c.bg_image = v.get("background_image").and_then(Value::as_str).unwrap_or("").to_string();
        if let Some(a) = v.get("items").and_then(Value::as_array) {
            for (k, e) in a.iter().enumerate() { c.items.push(item_from_value(e, k, "jaquette")?); }
        }
        c.layers = layers_from_value(v.get("layers"));
        clamp_layers(&mut c.items, c.layers.len());
        Ok(c)
    }
}

impl CoverLayout {
    /// Feuille unie : les trois zones colorees (sans image de fond ni elements).
    pub fn background(&self) -> RgbaImage {
        let mut im = RgbaImage::new(self.size.0, self.size.1);
        for ((x, y, w, h), c) in &self.fills {
            for yy in (*y).max(0)..(*y + *h).min(self.size.1 as i32) {
                for xx in (*x).max(0)..(*x + *w).min(self.size.0 as i32) { im.set(xx as u32, yy as u32, [c[0], c[1], c[2], 255]); }
            }
        }
        im
    }
}

/// Morceau (x, y, w, h) d'une image, borne a ses limites.
pub fn crop(img: &RgbaImage, x: i32, y: i32, w: i32, h: i32) -> RgbaImage {
    let (x0, y0) = (x.clamp(0, img.width as i32), y.clamp(0, img.height as i32));
    let (x1, y1) = ((x + w).clamp(0, img.width as i32), (y + h).clamp(0, img.height as i32));
    let mut out = RgbaImage::new((x1 - x0).max(0) as u32, (y1 - y0).max(0) as u32);
    for yy in y0..y1 { for xx in x0..x1 { out.set((xx - x0) as u32, (yy - y0) as u32, img.pixel(xx as u32, yy as u32)); } }
    out
}

/// Tourne l'image de `q` quarts de tour dans le sens horaire (q modulo 4).
pub fn rotate_quarters(img: &RgbaImage, q: u32) -> RgbaImage {
    let (w, h) = (img.width, img.height);
    match q % 4 {
        0 => img.clone(),
        1 => { let mut o = RgbaImage::new(h, w); for y in 0..h { for x in 0..w { o.set(h - 1 - y, x, img.pixel(x, y)); } } o }
        2 => { let mut o = RgbaImage::new(w, h); for y in 0..h { for x in 0..w { o.set(w - 1 - x, h - 1 - y, img.pixel(x, y)); } } o }
        _ => { let mut o = RgbaImage::new(h, w); for y in 0..h { for x in 0..w { o.set(y, w - 1 - x, img.pixel(x, y)); } } o }
    }
}

// ------------------------------------------------------------------ champs automatiques
/// Champs remplis depuis le projet : (nom, description).
pub const FIELDS: [(&str, &str); 6] = [
    ("titre", "disc title"),
    ("liste_videos", "one line per video: number, title and duration"),
    ("nb_videos", "number of videos"),
    ("duree_totale", "total duration of the videos"),
    ("nb_chapitres", "total number of manual chapters"),
    ("annee", "current year"),
];

/// Remplace `{nom}` par sa valeur ; un champ inconnu reste tel quel.
/// Cle sous laquelle `Cover::layout_with` cherche, dans `vars`, le fichier PNG de l'image d'une video (`None` : video a choisir).
/// Le fichier est celui de `framesrc::write_video_frame_png`.
pub fn frame_key(f: &VideoFrame) -> Option<String> {
    let c = f.crop.map_or([-1; 4], |c| c.map(|v| (v * 1e4).round() as i64));
    Some(format!("@image_video:{}:{}:{}:{}:{}:{}", f.video?, (f.at * 1000.0).round() as i64, c[0], c[1], c[2], c[3]))
}

pub fn apply_vars(text: &str, vars: &BTreeMap<String, String>) -> String {
    crate::rich::substitute_map(text, &[], vars).text
}

/// Duree en « h:mm:ss » (ou « m:ss » sous une heure).
pub fn clock(seconds: f64) -> String {
    let s = seconds.round().max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

// ------------------------------------------------------------------ document a feuille unique
/// Ce que l'editeur de feuille (jaquette, etiquette) sait faire d'un document.
pub trait SheetDoc {
    fn sheet_mm(&self) -> (f64, f64);
    fn bleed_mm(&self) -> f64;
    fn dpi(&self) -> u32;
    fn items(&self) -> &Vec<CoverItem>;
    fn items_mut(&mut self) -> &mut Vec<CoverItem>;
    fn layers(&self) -> &Vec<CoverLayer>;
    /// Lignes d'aimantation : abscisses et ordonnees (mm) des bords, pliages, centres et marges de securite.
    fn snap_lines(&self) -> (Vec<f64>, Vec<f64>);
    /// Zone de securite (3 mm a l'interieur) : rectangles (x, y, w, h) et cercles (cx, cy, r), en mm.
    fn safe_guides(&self) -> (Vec<(f64, f64, f64, f64)>, Vec<(f64, f64, f64)>);
    fn layers_mut(&mut self) -> &mut Vec<CoverLayer>;
    /// Zones ou « Placer sur » met un element : (nom, rectangle en mm depuis le coin de la feuille rognee)
    fn zones(&self) -> Vec<(&'static str, (f64, f64, f64, f64))>;
    fn layout_with(&self, dpi: u32, base: &Path, vars: &BTreeMap<String, String>) -> CoverLayout;
    /// PDF a la taille de la feuille, dans les couleurs d'impression `color`.
    fn to_pdf_color(&self, sheet: &RgbaImage, title: &str, color: &ColorOut) -> Vec<u8>;
    /// PDF A4 a taille reelle, centre, avec reperes de decoupe ; erreur si le format fini ne tient pas sur un A4.
    fn to_pdf_a4_color(&self, sheet: &RgbaImage, title: &str, color: &ColorOut) -> Result<Vec<u8>, String>;
    fn to_pdf(&self, sheet: &RgbaImage, title: &str) -> Vec<u8> { self.to_pdf_color(sheet, title, &ColorOut::Rgb) }
    fn to_pdf_a4(&self, sheet: &RgbaImage, title: &str) -> Result<Vec<u8>, String> { self.to_pdf_a4_color(sheet, title, &ColorOut::Rgb) }
    /// Reperes dessines sur l'apercu : rectangles (x, y, w, h), traits (x1, y1, x2, y2) et cercles (cx, cy, r), en mm depuis le coin rogne
    fn guides(&self) -> (Vec<(f64, f64, f64, f64)>, Vec<(f64, f64, f64, f64)>, Vec<(f64, f64, f64)>);
}

impl SheetDoc for Cover {
    fn sheet_mm(&self) -> (f64, f64) { Cover::sheet_mm(self) }
    fn bleed_mm(&self) -> f64 { self.bleed_mm }
    fn dpi(&self) -> u32 { self.dpi }
    fn items(&self) -> &Vec<CoverItem> { &self.items }
    fn items_mut(&mut self) -> &mut Vec<CoverItem> { &mut self.items }
    fn layers(&self) -> &Vec<CoverLayer> { &self.layers }
    fn layers_mut(&mut self) -> &mut Vec<CoverLayer> { &mut self.layers }
    fn snap_lines(&self) -> (Vec<f64>, Vec<f64>) {
        let (tw, th) = self.trim_mm();
        let (f, sp, b, m) = (self.face_mm, self.spine_mm, self.bleed_mm, SAFE_MM);
        if self.case == CaseKind::Jewel {
            // bords (fond perdu et marge de securite compris) et milieux de chaque piece et de chaque zone, centre de la feuille
            let (mut xs, mut ys) = (vec![tw / 2.0], vec![]);
            for (x, y, w, h) in self.pieces_mm() {
                xs.extend([x - b, x + m, x + w - m, x + w + b]);
                ys.extend([y - b, y, y + m, y + h / 2.0, y + h - m, y + h, y + h + b]);
            }
            for z in [Zone::Front, Zone::Spine, Zone::Back, Zone::SpineRight] {
                let (x, _, w, _) = self.zone_mm(z);
                xs.extend([x, x + w / 2.0, x + w]);
            }
            return (xs, ys);
        }
        let mut xs = vec![-b, 0.0, f / 2.0, f, f + sp / 2.0, f + sp, f + sp + f / 2.0, tw, tw + b, m, tw - m];
        if f > 2.0 * m { xs.extend([f - m, f + sp + m]); }
        (xs, vec![-b, 0.0, th / 2.0, th, th + b, m, th - m])
    }
    fn safe_guides(&self) -> (Vec<(f64, f64, f64, f64)>, Vec<(f64, f64, f64)>) {
        let (_, th) = self.trim_mm();
        let (f, sp, m) = (self.face_mm, self.spine_mm, SAFE_MM);
        if self.case == CaseKind::Jewel {
            let inset = |(x, y, w, h): (f64, f64, f64, f64)| (x + m, y + m, w - 2.0 * m, h - 2.0 * m);
            let mut r = vec![inset(self.zone_mm(Zone::Front)), inset(self.zone_mm(Zone::Back))];
            if sp > 2.0 * m { r.extend([inset(self.zone_mm(Zone::Spine)), inset(self.zone_mm(Zone::SpineRight))]); }
            return (r, vec![]);
        }
        let mut r = vec![(m, m, f - 2.0 * m, th - 2.0 * m), (f + sp + m, m, f - 2.0 * m, th - 2.0 * m)];
        if sp > 2.0 * m { r.push((f + m, m, sp - 2.0 * m, th - 2.0 * m)); }
        (r, vec![])
    }
    fn zones(&self) -> Vec<(&'static str, (f64, f64, f64, f64))> {
        match self.case {
            CaseKind::Keepcase => vec![("le dos", self.zone_mm(Zone::Back)), ("la tranche", self.zone_mm(Zone::Spine)), ("la face", self.zone_mm(Zone::Front))],
            CaseKind::Jewel => vec![("le livret", self.zone_mm(Zone::Front)), ("la tranche gauche", self.zone_mm(Zone::Spine)), ("le dos", self.zone_mm(Zone::Back)), ("la tranche droite", self.zone_mm(Zone::SpineRight))],
        }
    }
    fn layout_with(&self, dpi: u32, base: &Path, vars: &BTreeMap<String, String>) -> CoverLayout { Cover::layout_with(self, dpi, base, vars) }
    fn to_pdf_color(&self, sheet: &RgbaImage, title: &str, color: &ColorOut) -> Vec<u8> { Cover::to_pdf_color(self, sheet, title, color) }
    fn to_pdf_a4_color(&self, sheet: &RgbaImage, title: &str, color: &ColorOut) -> Result<Vec<u8>, String> { Cover::to_pdf_a4_color(self, sheet, title, color) }
    fn guides(&self) -> (Vec<(f64, f64, f64, f64)>, Vec<(f64, f64, f64, f64)>, Vec<(f64, f64, f64)>) {
        (self.pieces_mm(), self.folds_mm().into_iter().map(|(x, y0, y1)| (x, y0, x, y1)).collect(), vec![])
    }
}

/// Etiquette de disque : cercle de `diameter_mm` perce d'un trou central, dans une feuille carree avec fond perdu.
#[derive(Debug, Clone, PartialEq)]
pub struct DiscLabel {
    pub diameter_mm: f64,
    /// diametre de la zone non imprimee au centre
    pub hole_mm: f64,
    pub bleed_mm: f64,
    pub color: [u8; 3],
    pub bg_image: String,
    /// cercles de repere (contour et trou) traces sur le PDF
    pub marks: bool,
    pub dpi: u32,
    pub items: Vec<CoverItem>,
    pub layers: Vec<CoverLayer>,
}

impl Default for DiscLabel {
    fn default() -> DiscLabel {
        DiscLabel { diameter_mm: 118.0, hole_mm: 25.0, bleed_mm: 2.0, color: [24, 28, 40], bg_image: String::new(), marks: false, dpi: 600, items: vec![], layers: vec![] }
    }
}

impl DiscLabel {
    pub fn is_default(&self) -> bool { *self == DiscLabel::default() }

    pub fn to_value(&self) -> Option<Value> {
        if self.is_default() { return None; }
        let mut o: Vec<(String, Value)> = vec![
            ("diameter_mm".into(), Value::Num(self.diameter_mm)), ("hole_mm".into(), Value::Num(self.hole_mm)), ("bleed_mm".into(), Value::Num(self.bleed_mm)),
            ("color".into(), color_hex(self.color)), ("marks".into(), Value::Bool(self.marks)), ("dpi".into(), Value::Num(self.dpi as f64)),
        ];
        if !self.bg_image.is_empty() { o.push(("background_image".into(), Value::Str(self.bg_image.clone()))); }
        if !self.layers.is_empty() { o.push(("layers".into(), layers_to_value(&self.layers))); }
        o.push(("items".into(), Value::Arr(self.items.iter().map(item_to_value).collect())));
        Some(Value::Obj(o))
    }

    pub fn from_value(v: Option<&Value>) -> Result<DiscLabel, String> {
        let mut c = DiscLabel::default();
        let Some(v) = v else { return Ok(c) };
        let num = |k: &str, d: f64| v.get(k).and_then(Value::as_f64).filter(|x| x.is_finite()).unwrap_or(d);
        c.diameter_mm = num("diameter_mm", c.diameter_mm).clamp(30.0, 200.0);
        c.hole_mm = num("hole_mm", c.hole_mm).clamp(0.0, c.diameter_mm - 5.0);
        c.bleed_mm = num("bleed_mm", c.bleed_mm).clamp(0.0, 20.0);
        c.dpi = num("dpi", c.dpi as f64).round().clamp(72.0, 600.0) as u32;
        c.marks = v.get("marks").and_then(Value::as_bool).unwrap_or(false);
        c.color = color_from(v.get("color"), c.color);
        c.bg_image = v.get("background_image").and_then(Value::as_str).unwrap_or("").to_string();
        if let Some(a) = v.get("items").and_then(Value::as_array) {
            for (k, e) in a.iter().enumerate() { c.items.push(item_from_value(e, k, "etiquette")?); }
        }
        c.layers = layers_from_value(v.get("layers"));
        clamp_layers(&mut c.items, c.layers.len());
        Ok(c)
    }
}

impl SheetDoc for DiscLabel {
    fn sheet_mm(&self) -> (f64, f64) { let s = self.diameter_mm + 2.0 * self.bleed_mm; (s, s) }
    fn bleed_mm(&self) -> f64 { self.bleed_mm }
    fn dpi(&self) -> u32 { self.dpi }
    fn items(&self) -> &Vec<CoverItem> { &self.items }
    fn items_mut(&mut self) -> &mut Vec<CoverItem> { &mut self.items }
    fn layers(&self) -> &Vec<CoverLayer> { &self.layers }
    fn layers_mut(&mut self) -> &mut Vec<CoverLayer> { &mut self.layers }
    fn snap_lines(&self) -> (Vec<f64>, Vec<f64>) {
        let (d, b, h) = (self.diameter_mm, self.bleed_mm, self.hole_mm);
        let l = vec![-b, 0.0, d / 2.0 - h / 2.0, d / 2.0, d / 2.0 + h / 2.0, d, d + b];
        (l.clone(), l)
    }
    fn safe_guides(&self) -> (Vec<(f64, f64, f64, f64)>, Vec<(f64, f64, f64)>) {
        let r = self.diameter_mm / 2.0;
        (vec![], vec![(r, r, (r - SAFE_MM).max(1.0)), (r, r, self.hole_mm / 2.0 + SAFE_MM)])
    }
    fn zones(&self) -> Vec<(&'static str, (f64, f64, f64, f64))> {
        let (d, h) = (self.diameter_mm, self.hole_mm);
        // bande au-dessus du trou central et bande en dessous : la ou le texte reste lisible sur un disque
        vec![("le disque", (0.0, 0.0, d, d)), ("le haut", (d * 0.15, d * 0.04, d * 0.70, (d - h) / 2.0 * 0.6)), ("le bas", (d * 0.15, d / 2.0 + h / 2.0 + (d - h) / 2.0 * 0.15, d * 0.70, (d - h) / 2.0 * 0.6))]
    }
    fn layout_with(&self, dpi: u32, base: &Path, vars: &BTreeMap<String, String>) -> CoverLayout {
        // meme mise en forme que la jaquette : une seule zone couvrant la feuille
        let as_cover = Cover { face_mm: 0.0, spine_mm: self.diameter_mm, height_mm: self.diameter_mm, bleed_mm: self.bleed_mm,
            colors: [self.color; 3], bg_image: self.bg_image.clone(), marks: false, dpi: self.dpi, items: self.items.clone(), layers: self.layers.clone(), ..Cover::default() };
        as_cover.layout_with(dpi, base, vars)
    }
    fn to_pdf_color(&self, sheet: &RgbaImage, title: &str, color: &ColorOut) -> Vec<u8> {
        let (sw, sh) = self.sheet_mm();
        let (cx, cy) = (sw / 2.0, sh / 2.0);
        // l'image est decoupee en couronne (fond perdu compris) ; les reperes tombent sur le contour et le trou
        let clip = [(cx, cy, self.diameter_mm / 2.0 + self.bleed_mm), (cx, cy, (self.hole_mm / 2.0 - self.bleed_mm).max(0.5))];
        let circles = if self.marks { vec![(cx, cy, self.diameter_mm / 2.0), (cx, cy, self.hole_mm / 2.0)] } else { vec![] };
        pdf::sheet_pdf(&pdf::SheetPage { page_mm: (sw, sh), img: sheet, place_mm: (0.0, 0.0, sw, sh), bleed_mm: self.bleed_mm, lines_mm: &[], clip_mm: &clip, circles_mm: &circles, title, color })
    }
    fn to_pdf_a4_color(&self, sheet: &RgbaImage, title: &str, color: &ColorOut) -> Result<Vec<u8>, String> {
        let (sw, sh) = self.sheet_mm();
        let d = self.diameter_mm;
        let page = a4_page(d, d, tr("The label"))?;
        let (cx, cy) = (page.0 / 2.0, page.1 / 2.0);
        let r = d / 2.0;
        let clip = [(cx, cy, r + self.bleed_mm), (cx, cy, (self.hole_mm / 2.0 - self.bleed_mm).max(0.5))];
        // contour et trou traces, plus quatre reperes en croix hors du fond perdu
        let circles = [(cx, cy, r), (cx, cy, self.hole_mm / 2.0)];
        let (gap, t) = (self.bleed_mm + 1.5, 5.0);
        let lines = [(cx - r - gap, cy, cx - r - gap - t, cy), (cx + r + gap, cy, cx + r + gap + t, cy), (cx, cy - r - gap, cx, cy - r - gap - t), (cx, cy + r + gap, cx, cy + r + gap + t)];
        Ok(pdf::sheet_pdf(&pdf::SheetPage { page_mm: page, img: sheet, place_mm: (cx - sw / 2.0, cy - sh / 2.0, sw, sh), bleed_mm: self.bleed_mm, lines_mm: &lines, clip_mm: &clip, circles_mm: &circles, title, color }))
    }
    fn guides(&self) -> (Vec<(f64, f64, f64, f64)>, Vec<(f64, f64, f64, f64)>, Vec<(f64, f64, f64)>) {
        let r = self.diameter_mm / 2.0;
        (vec![], vec![], vec![(r, r, r), (r, r, self.hole_mm / 2.0)])
    }
}

// ------------------------------------------------------------------ historique annuler / refaire
/// Historique d'un document : chaque modification empile l'etat precedent (les modifications rapprochees, comme un glissement,
/// ne font qu'une etape).
#[derive(Debug, Clone)]
pub struct EditHistory<T: Clone + PartialEq> {
    undo: Vec<T>,
    redo: Vec<T>,
    last: T,
    last_ms: u64,
}

impl<T: Clone + PartialEq> EditHistory<T> {
    pub const MERGE_MS: u64 = 600;
    pub const MAX: usize = 200;

    pub fn new(cur: &T) -> Self { EditHistory { undo: vec![], redo: vec![], last: cur.clone(), last_ms: 0 } }

    /// A appeler a chaque image avec l'etat courant et l'heure (ms) : enregistre ce qui a change.
    pub fn observe(&mut self, cur: &T, ms: u64) {
        if *cur == self.last { return; }
        if self.undo.is_empty() || ms.saturating_sub(self.last_ms) > Self::MERGE_MS {
            self.undo.push(self.last.clone());
            if self.undo.len() > Self::MAX { self.undo.remove(0); }
        }
        self.last = cur.clone();
        self.last_ms = ms;
        self.redo.clear();
    }

    pub fn undo(&mut self, cur: &mut T) -> bool {
        let Some(p) = self.undo.pop() else { return false };
        self.redo.push(cur.clone());
        *cur = p.clone();
        self.last = p;
        self.last_ms = 0;
        true
    }

    pub fn redo(&mut self, cur: &mut T) -> bool {
        let Some(n) = self.redo.pop() else { return false };
        self.undo.push(cur.clone());
        *cur = n.clone();
        self.last = n;
        self.last_ms = 0;
        true
    }

    /// La prochaine modification commence une nouvelle etape, meme si elle suit de pres la precedente.
    pub fn checkpoint(&mut self) { self.last_ms = 0; }

    pub fn can_undo(&self) -> bool { !self.undo.is_empty() }
    pub fn can_redo(&self) -> bool { !self.redo.is_empty() }
}

fn item_to_value(it: &CoverItem) -> Value {
    let n = |x: f64| Value::Num(x);
    let mut e: Vec<(String, Value)> = Vec::new();
    match &it.kind {
        CoverKind::Text { text, size_pt, color, align, font, fx } => {
            e.push(("type".into(), Value::Str("texte".into())));
            e.push(("text".into(), Value::Str(text.clone())));
            e.push(("size_pt".into(), n(*size_pt)));
            e.push(("color".into(), color_hex(*color)));
            e.push(("align".into(), Value::Str(align.name().into())));
            if !font.is_empty() { e.push(("font".into(), Value::Str(font.clone()))); }
            let d = TextFx::default();
            if fx.outline_mm != d.outline_mm { e.push(("outline_mm".into(), n(fx.outline_mm))); }
            if fx.outline_color != d.outline_color { e.push(("outline_color".into(), color_hex(fx.outline_color))); }
            if fx.shadow_mm != d.shadow_mm { e.push(("shadow_mm".into(), n(fx.shadow_mm))); }
            if fx.shadow_color != d.shadow_color { e.push(("shadow_color".into(), color_hex(fx.shadow_color))); }
            if fx.spacing != d.spacing { e.push(("line_spacing".into(), n(fx.spacing))); }
            if fx.valign != d.valign { e.push(("valign".into(), Value::Str(fx.valign.name().into()))); }
            if fx.autofit { e.push(("autofit".into(), Value::Bool(true))); }
            if fx.justify { e.push(("justify".into(), Value::Bool(true))); }
            if fx.bold { e.push(("bold".into(), Value::Bool(true))); }
            if fx.italic { e.push(("italic".into(), Value::Bool(true))); }
            if let Some(c) = fx.bg { e.push(("background".into(), color_hex(c))); }
            if fx.bg_radius_mm != 0.0 { e.push(("background_radius_mm".into(), n(fx.bg_radius_mm))); }
            if fx.bg_opacity < 100 { e.push(("background_opacity".into(), n(fx.bg_opacity as f64))); }
            if !fx.spans.is_empty() { e.push(("spans".into(), crate::rich::to_value(&fx.spans))); }
        }
        CoverKind::Shape { shape, fill, stroke, stroke_mm, radius_mm, flip, style, arrow } => {
            if *style != LineStyle::Solid { e.push(("line_style".into(), Value::Str(style.name().into()))); }
            if *arrow != LineArrow::None { e.push(("arrow".into(), Value::Str(arrow.name().into()))); }
            if *flip { e.push(("flipped".into(), Value::Bool(true))); }
            e.push(("type".into(), Value::Str("forme".into())));
            e.push(("shape".into(), Value::Str(shape.name().into())));
            if let Some(c) = fill { e.push(("fill".into(), color_hex(*c))); }
            if let Some(c) = stroke { e.push(("border".into(), color_hex(*c))); }
            e.push(("thickness_mm".into(), n(*stroke_mm)));
            if *radius_mm != 0.0 { e.push(("radius_mm".into(), n(*radius_mm))); }
        }
        CoverKind::Image { path } => {
            e.push(("type".into(), Value::Str("image".into())));
            e.push(("file".into(), Value::Str(path.clone())));
        }
        CoverKind::Barcode { code: c } => {
            e.push(("type".into(), Value::Str("code_barres".into())));
            e.push(("kind".into(), Value::Str(c.kind.name().into())));
            e.push(("value".into(), Value::Str(c.value.clone())));
            e.push(("color".into(), color_hex(c.color)));
            if let Some(bg) = c.background { e.push(("background".into(), color_hex(bg))); }
            e.push(("show_text".into(), Value::Bool(c.show_text)));
            e.push(("size_pt".into(), n(c.size_pt)));
            if !c.font.is_empty() { e.push(("font".into(), Value::Str(c.font.clone()))); }
        }
        CoverKind::InfoTable { table: t } => {
            e.push(("type".into(), Value::Str("tableau_infos".into())));
            if !t.videos.is_empty() { e.push(("videos".into(), Value::Arr(t.videos.iter().map(|v| n(*v as f64 + 1.0)).collect()))); }
            e.push(("fields".into(), Value::Arr(t.fields.iter().map(|f| Value::Str(f.name().into())).collect())));
            e.push(("header".into(), Value::Bool(t.header)));
            if t.transpose { e.push(("transpose".into(), Value::Bool(true))); }
            e.push(("size_pt".into(), n(t.size_pt)));
            e.push(("color".into(), color_hex(t.color)));
            e.push(("header_color".into(), color_hex(t.header_color)));
            e.push(("header_bold".into(), Value::Bool(t.header_bold)));
            if let Some(c) = t.header_fill { e.push(("header_fill".into(), color_hex(c))); }
            if let Some(c) = t.fill { e.push(("fill".into(), color_hex(c))); }
            if let Some(c) = t.grid { e.push(("grid".into(), color_hex(c))); }
            e.push(("grid_mm".into(), n(t.grid_mm)));
            if !t.font.is_empty() { e.push(("font".into(), Value::Str(t.font.clone()))); }
            e.push(("align".into(), Value::Str(t.align.name().into())));
        }
        CoverKind::ChapterTable { table: t } => {
            e.push(("type".into(), Value::Str("liste_chapitres".into())));
            if let Some(v) = t.video { e.push(("video".into(), n(v as f64 + 1.0))); }
            e.push(("fields".into(), Value::Arr(t.fields.iter().map(|f| Value::Str(f.name().into())).collect())));
            e.push(("header".into(), Value::Bool(t.header)));
            if t.columns > 1 { e.push(("columns".into(), n(t.columns as f64))); }
            e.push(("size_pt".into(), n(t.size_pt)));
            e.push(("color".into(), color_hex(t.color)));
            e.push(("header_color".into(), color_hex(t.header_color)));
            e.push(("header_bold".into(), Value::Bool(t.header_bold)));
            if let Some(c) = t.header_fill { e.push(("header_fill".into(), color_hex(c))); }
            if let Some(c) = t.fill { e.push(("fill".into(), color_hex(c))); }
            if let Some(c) = t.grid { e.push(("grid".into(), color_hex(c))); }
            e.push(("grid_mm".into(), n(t.grid_mm)));
            if !t.font.is_empty() { e.push(("font".into(), Value::Str(t.font.clone()))); }
            e.push(("align".into(), Value::Str(t.align.name().into())));
        }
        CoverKind::VideoImage { frame } => {
            e.push(("type".into(), Value::Str("image_video".into())));
            if let Some(v) = frame.video { e.push(("video".into(), n(v as f64 + 1.0))); }
            e.push(("time_s".into(), n((frame.at * 1e4).round() / 1e4)));
            if let Some(c) = frame.crop { e.push(("crop".into(), Value::Arr(c.iter().map(|v| n((v * 1e4).round() / 1e4)).collect()))); }
        }
    }
    for (k, v) in [("x", it.x), ("y", it.y), ("w", it.w), ("h", it.h)] { e.push((k.into(), n((v * 100.0).round() / 100.0))); }
    // « angle » : rotation libre du cadre a plat (l'ancienne cle « rotation » donnait un cadre deja tourne, voir `item_from_value`)
    if crate::rotate::is_rotated(it.rot) && it.line_ends().is_none() { e.push(("angle".into(), n(crate::rotate::norm(it.rot)))); }
    if !it.name.is_empty() { e.push(("name".into(), Value::Str(it.name.clone()))); }
    if it.layer != 0 { e.push(("layer".into(), n(it.layer as f64))); }
    Value::Obj(e)
}

fn item_from_value(e: &Value, k: usize, what: &str) -> Result<CoverItem, String> {
    let f = |key: &str| e.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let kind = match e.get("type").and_then(Value::as_str) {
        Some("texte") => CoverKind::Text {
            text: e.get("text").and_then(Value::as_str).unwrap_or("").to_string(),
            size_pt: e.get("size_pt").and_then(Value::as_f64).unwrap_or(24.0).clamp(1.0, 600.0),
            color: color_from(e.get("color"), [255, 255, 255]),
            align: e.get("align").and_then(Value::as_str).and_then(Align::from_name).unwrap_or(Align::Center),
            font: e.get("font").and_then(Value::as_str).unwrap_or("").to_string(),
            fx: {
                let d = TextFx::default();
                let g = |k: &str, dv: f64| e.get(k).and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(dv);
                TextFx {
                    outline_mm: g("outline_mm", d.outline_mm).clamp(0.0, 10.0),
                    outline_color: color_from(e.get("outline_color"), d.outline_color),
                    shadow_mm: g("shadow_mm", d.shadow_mm).clamp(0.0, 10.0),
                    shadow_color: color_from(e.get("shadow_color"), d.shadow_color),
                    spacing: g("line_spacing", d.spacing).clamp(0.3, 5.0),
                    valign: e.get("valign").and_then(Value::as_str).and_then(VAlign::from_name).unwrap_or(d.valign),
                    autofit: e.get("autofit").and_then(Value::as_bool).unwrap_or(false),
                    justify: e.get("justify").and_then(Value::as_bool).unwrap_or(false),
                    bold: e.get("bold").and_then(Value::as_bool).unwrap_or(false),
                    italic: e.get("italic").and_then(Value::as_bool).unwrap_or(false),
                    bg: e.get("background").filter(|v| **v != Value::Null).map(|v| color_from(Some(v), [0, 0, 0])),
                    bg_radius_mm: g("background_radius_mm", 0.0).clamp(0.0, 100.0),
                    bg_opacity: g("background_opacity", 100.0).round().clamp(0.0, 100.0) as u8,
                    spans: crate::rich::from_value(e.get("spans"), e.get("text").and_then(Value::as_str).unwrap_or("").chars().count()),
                }
            },
        },
        Some("forme") => CoverKind::Shape {
            shape: e.get("shape").and_then(Value::as_str).and_then(ShapeKind::from_name).unwrap_or(ShapeKind::Rect),
            fill: e.get("fill").map(|v| color_from(Some(v), [255, 255, 255])),
            stroke: e.get("border").map(|v| color_from(Some(v), [255, 255, 255])),
            stroke_mm: e.get("thickness_mm").and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(0.5).clamp(0.0, 50.0),
            radius_mm: e.get("radius_mm").and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(0.0).clamp(0.0, 200.0),
            flip: matches!(e.get("flipped"), Some(Value::Bool(true))),
            style: e.get("line_style").and_then(Value::as_str).and_then(LineStyle::from_name).unwrap_or(LineStyle::Solid),
            arrow: e.get("arrow").and_then(Value::as_str).and_then(LineArrow::from_name).unwrap_or(LineArrow::None),
        },
        Some("image") => CoverKind::Image { path: e.get("file").and_then(Value::as_str).ok_or_else(|| trf!("{}, item {}: “file” missing", what, k + 1))?.to_string() },
        Some("image_video") => CoverKind::VideoImage { frame: VideoFrame {
            video: e.get("video").and_then(Value::as_f64).filter(|v| *v >= 1.0).map(|v| v as usize - 1),
            at: e.get("time_s").and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(0.0).max(0.0),
            crop: match e.get("crop") {
                Some(Value::Arr(a)) if a.len() == 4 => {
                    let g = |i: usize| a[i].as_f64().filter(|v| v.is_finite()).unwrap_or(0.0).clamp(0.0, 1.0);
                    Some([g(0), g(1), g(2).max(0.01), g(3).max(0.01)])
                }
                _ => None,
            },
        } },
        Some("code_barres") => CoverKind::Barcode { code: {
            let d = BarcodeSpec::default();
            let kind = e.get("kind").and_then(Value::as_str).and_then(BarcodeKind::from_name).unwrap_or(d.kind);
            BarcodeSpec {
                kind,
                value: e.get("value").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| kind.sample().to_string()),
                color: color_from(e.get("color"), d.color),
                // « background » absent : transparent (le fond par defaut n'est que celui d'un nouvel element)
                background: e.get("background").map(|v| color_from(Some(v), [255, 255, 255])),
                show_text: e.get("show_text").and_then(Value::as_bool).unwrap_or(true),
                size_pt: e.get("size_pt").and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(d.size_pt).clamp(1.0, 200.0),
                font: e.get("font").and_then(Value::as_str).unwrap_or("").to_string(),
            }
        } },
        Some("tableau_infos") => CoverKind::InfoTable { table: {
            let d = InfoTable::default();
            let g = |k: &str, dv: f64| e.get(k).and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(dv);
            let b = |k: &str, dv: bool| e.get(k).and_then(Value::as_bool).unwrap_or(dv);
            InfoTable {
                videos: match e.get("videos") { Some(Value::Arr(a)) => a.iter().filter_map(Value::as_f64).filter(|v| *v >= 1.0).map(|v| v as usize - 1).collect(), _ => vec![] },
                fields: match e.get("fields") { Some(Value::Arr(a)) => a.iter().filter_map(Value::as_str).filter_map(InfoField::from_name).collect(), _ => d.fields.clone() },
                header: b("header", d.header),
                transpose: b("transpose", false),
                size_pt: g("size_pt", d.size_pt).clamp(1.0, 200.0),
                color: color_from(e.get("color"), d.color),
                header_color: color_from(e.get("header_color"), d.header_color),
                header_bold: b("header_bold", d.header_bold),
                header_fill: e.get("header_fill").map(|v| color_from(Some(v), [0, 0, 0])),
                fill: e.get("fill").map(|v| color_from(Some(v), [0, 0, 0])),
                grid: e.get("grid").map(|v| color_from(Some(v), [255, 255, 255])),
                grid_mm: g("grid_mm", d.grid_mm).clamp(0.05, 5.0),
                font: e.get("font").and_then(Value::as_str).unwrap_or("").to_string(),
                align: e.get("align").and_then(Value::as_str).and_then(Align::from_name).unwrap_or(d.align),
            }
        } },
        Some("liste_chapitres") => CoverKind::ChapterTable { table: {
            let d = ChapterTable::default();
            let g = |k: &str, dv: f64| e.get(k).and_then(Value::as_f64).filter(|v| v.is_finite()).unwrap_or(dv);
            let b = |k: &str, dv: bool| e.get(k).and_then(Value::as_bool).unwrap_or(dv);
            ChapterTable {
                video: e.get("video").and_then(Value::as_f64).filter(|v| *v >= 1.0).map(|v| v as usize - 1),
                fields: match e.get("fields") { Some(Value::Arr(a)) => a.iter().filter_map(Value::as_str).filter_map(ChapterField::from_name).collect(), _ => d.fields.clone() },
                header: b("header", d.header),
                columns: g("columns", 1.0).round().clamp(1.0, 8.0) as usize,
                size_pt: g("size_pt", d.size_pt).clamp(1.0, 200.0),
                color: color_from(e.get("color"), d.color),
                header_color: color_from(e.get("header_color"), d.header_color),
                header_bold: b("header_bold", d.header_bold),
                header_fill: e.get("header_fill").map(|v| color_from(Some(v), [0, 0, 0])),
                fill: e.get("fill").map(|v| color_from(Some(v), [0, 0, 0])),
                grid: e.get("grid").map(|v| color_from(Some(v), [255, 255, 255])),
                grid_mm: g("grid_mm", d.grid_mm).clamp(0.05, 5.0),
                font: e.get("font").and_then(Value::as_str).unwrap_or("").to_string(),
                align: e.get("align").and_then(Value::as_str).and_then(Align::from_name).unwrap_or(d.align),
            }
        } },
        t => return Err(trf!("{}, item {}: unknown type {}", what, k + 1, format!("{:?}", t))),
    };
    let min_side = if matches!(&kind, CoverKind::Shape { shape: ShapeKind::Line, .. }) { 0.0 } else { 1.0 };
    let (mut x, mut y, mut w, mut h) = (f("x"), f("y"), f("w").max(min_side), f("h").max(min_side));
    let is_line = matches!(&kind, CoverKind::Shape { shape: ShapeKind::Line, .. });
    let rot = if is_line { 0.0 } else if let Some(a) = e.get("angle").and_then(Value::as_f64) { crate::rotate::norm(a) } else {
        // fichier d'une version precedente : quart de tour, cadre donne deja tourne ; il devient le cadre a plat (largeur et
        // hauteur echangees, meme centre), pour le meme dessin
        let r = match f("rotation").round() as i64 { 90 => 90.0, 270 | -90 => -90.0, _ => 0.0 };
        if r != 0.0 {
            let r2 = |v: f64| (v * 100.0).round() / 100.0;
            let (cx, cy) = (x + w / 2.0, y + h / 2.0);
            (w, h) = (h, w);
            (x, y) = (r2(cx - w / 2.0), r2(cy - h / 2.0));
        }
        r
    };
    Ok(CoverItem { kind, x, y, w, h, rot, name: e.get("name").and_then(Value::as_str).unwrap_or("").to_string(), layer: f("layer").max(0.0) as usize })
}

// ------------------------------------------------------------------ calques
/// Calque : regroupe des elements, peut etre masque (ni dessine, ni exporte) ou verrouille (non selectionnable a la souris).
#[derive(Debug, Clone, PartialEq)]
pub struct CoverLayer {
    pub name: String,
    pub visible: bool,
    pub locked: bool,
}

impl CoverLayer {
    pub fn new(name: &str) -> CoverLayer { CoverLayer { name: name.into(), visible: true, locked: false } }
}

/// Calques tels que l'interface les presente : au moins un (le calque implicite quand la liste est vide).
pub fn layers_or_default(layers: &[CoverLayer]) -> Vec<CoverLayer> {
    if layers.is_empty() { vec![CoverLayer::new("Calque 1")] } else { layers.to_vec() }
}

/// Forme enregistree : un unique calque d'origine devient la liste vide.
pub fn normalize_layers(layers: Vec<CoverLayer>) -> Vec<CoverLayer> {
    if layers.len() == 1 && layers[0] == CoverLayer::new("Calque 1") { vec![] } else { layers }
}

/// (visible, verrouille) du calque `i` ; un numero hors liste vaut le calque implicite.
pub fn layer_state(layers: &[CoverLayer], i: usize) -> (bool, bool) {
    layers.get(i).map(|l| (l.visible, l.locked)).unwrap_or((true, false))
}

/// Indices des elements a dessiner, de l'arriere vers l'avant : par calque, puis dans l'ordre de la liste ; calques masques exclus.
pub fn draw_order(items: &[CoverItem], layers: &[CoverLayer]) -> Vec<usize> {
    let mut v: Vec<usize> = (0..items.len()).filter(|&i| layer_state(layers, items[i].layer).0).collect();
    v.sort_by_key(|&i| items[i].layer);
    v
}

fn clamp_layers(items: &mut [CoverItem], n: usize) {
    let max = n.max(1) - 1;
    for it in items { it.layer = it.layer.min(max); }
}

fn layers_to_value(layers: &[CoverLayer]) -> Value {
    Value::Arr(layers.iter().map(|l| Value::Obj(vec![
        ("name".into(), Value::Str(l.name.clone())), ("visible".into(), Value::Bool(l.visible)), ("locked".into(), Value::Bool(l.locked)),
    ])).collect())
}

fn layers_from_value(v: Option<&Value>) -> Vec<CoverLayer> {
    let Some(a) = v.and_then(Value::as_array) else { return vec![] };
    let l: Vec<CoverLayer> = a.iter().enumerate().map(|(k, e)| CoverLayer {
        name: e.get("name").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("Calque {}", k + 1)),
        visible: e.get("visible").and_then(Value::as_bool).unwrap_or(true),
        locked: e.get("locked").and_then(Value::as_bool).unwrap_or(false),
    }).collect();
    normalize_layers(l)
}

/// Page A4 (largeur, hauteur en mm) la mieux adaptee a un format fini `tw` x `th` avec 8 mm de marge pour les reperes de coupe :
/// portrait si possible, sinon paysage.
fn a4_page(tw: f64, th: f64, what: &str) -> Result<(f64, f64), String> {
    let (nw, nh) = (tw + 16.0, th + 16.0);
    if nw <= 210.0 && nh <= 297.0 { Ok((210.0, 297.0)) }
    else if nw <= 297.0 && nh <= 210.0 { Ok((297.0, 210.0)) }
    else { Err(trf!("{} ({} × {} mm, plus 8 mm of margin for the marks) does not fit on an A4 page.", what, format!("{:.0}", tw), format!("{:.0}", th))) }
}

/// Marge de securite : le texte important reste a au moins cette distance (mm) des bords.
pub const SAFE_MM: f64 = 3.0;

/// Bords qu'une poignee fait bouger : (horizontal, vertical), chacun `Edges::Both` (deplacement), `Near` (bord gauche ou haut),
/// `Far` (bord droit ou bas) ou `None`. Poignees : 0 = deplacement, 1..4 = coins (haut gauche, haut droit, bas gauche, bas droit),
/// 7 = bord gauche, 8 = bord droit, 9 = bord haut, 10 = bord bas (redimensionnements purs, un seul axe).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edges { Both, Near, Far, None }

pub fn handle_edges(handle: u8) -> (Edges, Edges) {
    use Edges::*;
    match handle {
        0 => (Both, Both),
        1 => (Near, Near),
        2 => (Far, Near),
        3 => (Near, Far),
        7 => (Near, None),
        8 => (Far, None),
        9 => (None, Near),
        10 => (None, Far),
        _ => (Far, Far),
    }
}

/// Poignee de bord (7..10) : un seul axe change.
pub fn is_edge_handle(handle: u8) -> bool { (7..=10).contains(&handle) }

/// Aimante un rectangle (x, y, w, h) en mm sur des lignes verticales `xs` et horizontales `ys` a moins de `thr` mm. `handle` : voir
/// `handle_edges` (seuls les bords qui bougent s'aimantent). Renvoie le rectangle corrige et les lignes (abscisse, ordonnee) sur
/// lesquelles il s'est aimante.
pub fn snap_rect(handle: u8, r: (f64, f64, f64, f64), xs: &[f64], ys: &[f64], thr: f64) -> ((f64, f64, f64, f64), Option<f64>, Option<f64>) {
    let (mut x, mut y, mut w, mut h) = r;
    let best = |edges: &[f64], lines: &[f64]| -> Option<(f64, f64)> {
        let mut b: Option<(f64, f64)> = None;
        for &e in edges { for &l in lines { let d = l - e; if d.abs() <= thr && b.map_or(true, |(bd, _)| d.abs() < (bd).abs()) { b = Some((d, l)); } } }
        b
    };
    let (mx, my) = handle_edges(handle);
    let xe: Vec<f64> = match mx { Edges::Both => vec![x, x + w / 2.0, x + w], Edges::Near => vec![x], Edges::Far => vec![x + w], Edges::None => vec![] };
    let ye: Vec<f64> = match my { Edges::Both => vec![y, y + h / 2.0, y + h], Edges::Near => vec![y], Edges::Far => vec![y + h], Edges::None => vec![] };
    let (mut gx, mut gy) = (None, None);
    if let Some((d, l)) = best(&xe, xs) {
        match mx { Edges::Both => x += d, Edges::Near => { x += d; w -= d } _ => w += d }
        gx = Some(l);
    }
    if let Some((d, l)) = best(&ye, ys) {
        match my { Edges::Both => y += d, Edges::Near => { y += d; h -= d } _ => h += d }
        gy = Some(l);
    }
    if handle != 0 && (w < 1.0 || h < 1.0) { return (r, None, None); }
    ((x, y, w, h), gx, gy)
}

/// Aligne les elements `sel` (indices) : avec au moins deux elements, par rapport a leur cadre englobant ; avec un seul, par rapport
/// a la feuille rognee `page` (largeur, hauteur en mm). Repartition : au moins trois elements. Renvoie vrai si quelque chose a bouge.
pub fn align_cover(items: &mut [CoverItem], sel: &[usize], op: crate::editor::ItemAlign, page: (f64, f64)) -> bool {
    // elements tournes : alignes par le rectangle qui les englobe (le cadre suit le meme decalage)
    let angle = |it: &CoverItem| if it.line_ends().is_some() { 0.0 } else { it.rot };
    if !items.iter().any(|it| crate::rotate::is_rotated(angle(it))) { return align_frames(items, sel, op, page); }
    let bb = |it: &CoverItem| crate::rotate::bbox((it.x, it.y, it.w, it.h), angle(it));
    let mut boxes: Vec<CoverItem> = items.iter().map(|it| { let mut b = it.clone(); (b.x, b.y, b.w, b.h) = bb(it); b.rot = 0.0; b }).collect();
    let moved = align_frames(&mut boxes, sel, op, page);
    let r = |v: f64| (v * 100.0).round() / 100.0;
    for (it, b) in items.iter_mut().zip(&boxes) {
        let (bx, by, _, _) = bb(it);
        if (b.x - bx).abs() > 1e-9 || (b.y - by).abs() > 1e-9 { it.x = r(it.x + b.x - bx); it.y = r(it.y + b.y - by); }
    }
    moved
}

fn align_frames(items: &mut [CoverItem], sel: &[usize], op: crate::editor::ItemAlign, page: (f64, f64)) -> bool {
    use crate::editor::ItemAlign as A;
    let mut idx: Vec<usize> = sel.iter().copied().filter(|&i| i < items.len()).collect();
    idx.sort_unstable();
    idx.dedup();
    if idx.is_empty() { return false; }
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for &i in &idx { let it = &items[i]; x0 = x0.min(it.x); y0 = y0.min(it.y); x1 = x1.max(it.x + it.w); y1 = y1.max(it.y + it.h); }
    let (rx0, ry0, rx1, ry1) = if idx.len() >= 2 { (x0, y0, x1, y1) } else { (0.0, 0.0, page.0, page.1) };
    let before: Vec<(f64, f64)> = idx.iter().map(|&i| (items[i].x, items[i].y)).collect();
    match op {
        A::Left => idx.iter().for_each(|&i| items[i].x = rx0),
        A::Right => idx.iter().for_each(|&i| items[i].x = rx1 - items[i].w),
        A::CenterH => idx.iter().for_each(|&i| items[i].x = (rx0 + rx1 - items[i].w) / 2.0),
        A::Top => idx.iter().for_each(|&i| items[i].y = ry0),
        A::Bottom => idx.iter().for_each(|&i| items[i].y = ry1 - items[i].h),
        A::CenterV => idx.iter().for_each(|&i| items[i].y = (ry0 + ry1 - items[i].h) / 2.0),
        A::DistributeH | A::DistributeV => {
            if idx.len() >= 3 {
                let horiz = op == A::DistributeH;
                let centre = |it: &CoverItem| if horiz { it.x + it.w / 2.0 } else { it.y + it.h / 2.0 };
                idx.sort_by(|&a, &b| centre(&items[a]).partial_cmp(&centre(&items[b])).unwrap_or(std::cmp::Ordering::Equal));
                let (first, last) = (centre(&items[idx[0]]), centre(&items[*idx.last().unwrap()]));
                let n = (idx.len() - 1) as f64;
                for (k, &i) in idx.iter().enumerate() {
                    let c = first + (last - first) * k as f64 / n;
                    if horiz { items[i].x = c - items[i].w / 2.0; } else { items[i].y = c - items[i].h / 2.0; }
                }
            }
        }
        A::PageH => { let dx = (page.0 - (x1 - x0)) / 2.0 - x0; idx.iter().for_each(|&i| items[i].x += dx); }
        A::PageV => { let dy = (page.1 - (y1 - y0)) / 2.0 - y0; idx.iter().for_each(|&i| items[i].y += dy); }
    }
    // arrondi au centieme de mm : l'enregistrement fait de meme
    for &i in &idx { items[i].x = (items[i].x * 100.0).round() / 100.0; items[i].y = (items[i].y * 100.0).round() / 100.0; }
    let mut moved = false;
    for (k, &i) in idx.iter().enumerate() { if (items[i].x, items[i].y) != before[k] { moved = true; } }
    moved
}

/// Cles d'un element de jaquette qui lui restent propres quand on en modifie plusieurs a la fois : position, nom, calque et
/// contenu (texte, image, valeur du code-barres, videos du tableau, image de video).
pub const OWN_KEYS: [&str; 13] = ["x", "y", "name", "layer", "type", "text", "spans", "file", "value", "videos", "video", "time_s", "crop"];

/// Reporte sur les elements `others` du meme type ce qui a change sur l'element `primary` depuis `before` (sauf `OWN_KEYS`).
/// Rend le nombre d'elements modifies.
pub fn apply_to_like(items: &mut [CoverItem], primary: usize, before: &CoverItem, others: &[usize]) -> usize {
    let Some(after) = items.get(primary).cloned() else { return 0 };
    if *before == after { return 0; }
    let changes = crate::json::diff(&item_to_value(before), &item_to_value(&after), &OWN_KEYS);
    if changes.is_empty() { return 0; }
    let mut n = 0;
    for &k in others {
        if k == primary || !items.get(k).is_some_and(|it| std::mem::discriminant(&it.kind) == std::mem::discriminant(&after.kind)) { continue; }
        let old = items[k].clone();
        let mut v = item_to_value(&old);
        for (p, val) in &changes { crate::json::set_path(&mut v, p, val); }
        let Ok(mut new) = item_from_value(&v, k, "") else { continue };
        (new.x, new.y, new.layer) = (old.x, old.y, old.layer);
        new.name = old.name.clone();
        if new != old { items[k] = new; n += 1; }
    }
    n
}
