//! bdauthor : creation de disques Blu-ray (menus HDMV) a partir de vos videos. Interface egui/eframe.
#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

mod i18n;
mod editor_ui;
mod audio_ui;
mod subs_ui;
mod style_ui;
mod sim_ui;
mod iso_ui;
mod cover_ui;
mod chapters_ui;
mod frame_ui;
mod timeline_ui;
mod burn;
mod hwenc_ui;
mod player;
mod shortcuts;
mod vumeter;
mod coherence_ui;
mod help_ui;
mod occupancy_ui;
mod build_ui;
mod menu_ui;
mod project_ui;
mod settings_ui;
mod videos_ui;
mod windows_ui;
#[cfg(test)]
mod draw_tests;

use crate::i18n::{tr, trf};
use bdauthor_core::check::Kind;
use bdauthor_core::editor::PageRef;
use bdauthor_core::history::History;
use bdauthor_core::palette::RgbaImage;
use bdauthor_core::ffmpeg::Tools;
use bdauthor_core::model::{ProjectModel, VideoEntry};
use bdauthor_core::iso::{finish_build, temp_build_dir, IsoKeep};
use bdauthor_core::project::{build_project, BuildEnv};
use bdauthor_render::FontRenderer;
use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

enum Msg {
    Log(String),
    Progress(f64),
    /// avancement de l'encodage ffmpeg en cours
    Detail(bdauthor_core::ffmpeg::FfmpegProgress),
    /// (succes, resume)
    Done(Result<(bool, String), BuildError>),
}

/// Pourquoi la construction n'a pas abouti.
enum BuildError {
    Cancelled,
    Failed(String),
}
impl From<bdauthor_core::ffmpeg::Error> for BuildError {
    fn from(e: bdauthor_core::ffmpeg::Error) -> Self {
        match e { bdauthor_core::ffmpeg::Error::Cancelled => BuildError::Cancelled, e => BuildError::Failed(e.to_string()) }
    }
}
impl BuildError {
    fn message(&self) -> String {
        match self { BuildError::Cancelled => tr("Build cancelled.").to_string(), BuildError::Failed(e) => trf!("Failed: {}", e) }
    }
}

/// Lance le travail du fil de construction ; un plantage (panique) devient un echec ordinaire, avec son message.
fn run_caught<T>(work: impl FnOnce() -> Result<T, BuildError>) -> Result<T, BuildError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|p| {
        let why = p.downcast_ref::<String>().map(String::as_str).or(p.downcast_ref::<&str>().copied()).unwrap_or("?");
        Err(BuildError::Failed(trf!("internal error: {}", why)))
    })
}

/// Messages en attente. Si le fil s'est arrete sans rendre de resultat, un echec est ajoute : l'interface ne reste pas « en cours ».
fn pending(rx: &Receiver<Msg>) -> Vec<Msg> {
    let mut out = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(m) => out.push(m),
            Err(std::sync::mpsc::TryRecvError::Empty) => break,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                if !out.iter().any(|m| matches!(m, Msg::Done(_))) {
                    out.push(Msg::Done(Err(BuildError::Failed(tr("the build stopped unexpectedly").to_string()))));
                }
                break;
            }
        }
    }
    out
}

/// Couleurs par defaut de l'editeur de jaquette : fond gris moyen (la feuille, souvent sombre, s'en detache), reperes blancs
/// semi-transparents.
const COVER_BG: [u8; 4] = [96, 96, 96, 255];
const COVER_GUIDE: [u8; 4] = [255, 255, 255, 120];

/// Reglages de l'application, enregistres dans un petit fichier texte (cle=valeur) du dossier de configuration de l'utilisateur.
#[derive(Clone, PartialEq)]
struct Config {
    /// Dossier de ffmpeg/ffprobe (ou chemin de ffmpeg) ; vide = recherche automatique.
    ffmpeg_path: String,
    /// Pendant un glissement, espace les rendus de l'apercu selon la duree du dernier rendu (sinon : a chaque image).
    adaptive_preview: bool,
    /// sauvegarde automatique du projet (fichier a cote, jamais le projet lui-meme) toutes les `autosave_min` minutes
    autosave: bool,
    autosave_min: u32,
    /// langue de l'interface (code : en, fr, ou un fichier du dossier `langues`)
    lang: String,
    /// editeur de jaquette : couleur du fond autour de la feuille, et des reperes (bords, plis du dos / tranche / face), RGBA
    cover_bg: [u8; 4],
    cover_guide: [u8; 4],
    /// dossier du cache des frises de vignettes (vide : emplacement par defaut)
    cache_dir: String,
    /// dossier de polices supplementaires (vide : aucun)
    fonts_dir: String,
    /// journal de generation : ecrit la ligne de commande complete de chaque lancement de ffmpeg
    log_ffmpeg: bool,
    /// encodeur video choisi (x264, qsv, nvenc, amf) et resultat de la derniere detection (`hwenc::Detection::to_config`)
    video_encoder: String,
    hw_detection: String,
    /// apparence : theme (« system », « dark », « light ») et taille de l'interface (1 = 100 %)
    theme: String,
    ui_scale: f32,
    /// editeur de page : voile clair sur l'element selectionne (desactive par defaut)
    page_veil: bool,
    /// projets recents (le plus recent d'abord)
    recent: Vec<String>,
}

const MAX_RECENT: usize = 10;

fn rgba_text(c: [u8; 4]) -> String { format!("{},{},{},{}", c[0], c[1], c[2], c[3]) }
fn parse_rgba(v: &str) -> Option<[u8; 4]> {
    let n: Vec<u8> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
    (n.len() == 4).then(|| [n[0], n[1], n[2], n[3]])
}

/// Ecrit `text` dans un fichier temporaire voisin puis le renomme : un plantage ou un disque plein en cours d'ecriture ne laisse jamais un fichier tronque.
fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path).map_err(|e| { let _ = std::fs::remove_file(&tmp); e })
}

/// Fichier de sauvegarde automatique : `<projet>.autosave.json` a cote du projet ; un projet jamais enregistre utilise le dossier de configuration.
fn autosave_path(project: Option<&Path>) -> Option<PathBuf> {
    match project {
        Some(p) => {
            let stem = p.file_stem()?.to_string_lossy().into_owned();
            Some(p.with_file_name(format!("{stem}.autosave.json")))
        }
        None => Config::path().map(|c| c.with_file_name("recuperation.autosave.json")),
    }
}

/// « il y a 3 min », « il y a 2 h », « il y a 4 j » pour un fichier modifie a `t`.
fn age_text(t: std::time::SystemTime) -> String {
    let s = std::time::SystemTime::now().duration_since(t).map(|d| d.as_secs()).unwrap_or(0);
    if s < 90 { tr("less than 2 minutes ago").into() } else if s < 5400 { trf!("{} min ago", s / 60) } else if s < 172800 { trf!("{} h ago", s / 3600) } else { trf!("{} days ago", s / 86400) }
}

/// Fenetre reelle du systeme (viewport secondaire) : elle peut sortir du cadre de la fenetre principale, passer sur un autre ecran et se
/// redimensionner. `open` repasse a faux a la fermeture. Si le systeme ne gere pas les fenetres multiples, c'est une fenetre flottante classique.
pub(crate) fn os_window(ctx: &egui::Context, id: &str, title: &str, size: [f32; 2], open: &mut bool, add: &mut dyn FnMut(&mut egui::Ui)) {
    os_window_panels(ctx, id, title, size, open, None, &mut |ui, _| add(ui));
}

/// Comme `os_window`, avec en plus une zone du bas dont la hauteur se regle en glissant son bord (`bottom` : hauteur initiale ; `add` est
/// alors appele deux fois, d'abord pour la zone du bas (`true`), puis pour le contenu principal (`false`), qui n'a pas de defilement propre).
pub(crate) fn os_window_panels(ctx: &egui::Context, id: &str, title: &str, size: [f32; 2], open: &mut bool, bottom: Option<f32>, add: &mut dyn FnMut(&mut egui::Ui, bool)) {
    os_window_docked(ctx, id, title, size, open, bottom.map(Dock::Bottom), add)
}

/// Place d'une zone annexe d'une fenetre : en bas (hauteur) ou a droite (largeur), ajustable en glissant son bord.
#[derive(Clone, Copy)]
pub(crate) enum Dock {
    Bottom(f32),
    Right(f32),
}

/// Comme `os_window_panels`, avec la zone annexe (`add(ui, true)`) en bas ou a droite.
pub(crate) fn os_window_docked(ctx: &egui::Context, id: &str, title: &str, size: [f32; 2], open: &mut bool, dock: Option<Dock>, add: &mut dyn FnMut(&mut egui::Ui, bool)) {
    let bottom = dock;
    let builder = egui::ViewportBuilder::default().with_title(title).with_inner_size(size).with_min_inner_size([320.0, 200.0]);
    ctx.show_viewport_immediate(egui::ViewportId::from_hash_of(id), builder, |ctx, class| {
        if class == egui::ViewportClass::Embedded {
            let mut still = true;
            egui::Window::new(title).open(&mut still).default_width(size[0]).show(ctx, |ui| {
                if bottom.is_some() { add(ui, true); ui.separator(); }
                add(ui, false);
            });
            if !still { *open = false; }
        } else {
            match bottom {
                Some(Dock::Bottom(h)) => {
                    egui::TopBottomPanel::bottom(egui::Id::new((id, "bas"))).resizable(true).default_height(h).height_range(60.0..=900.0).show(ctx, |ui| {
                        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| add(ui, true));
                    });
                    egui::CentralPanel::default().show(ctx, |ui| add(ui, false));
                }
                Some(Dock::Right(w)) => {
                    egui::SidePanel::right(egui::Id::new((id, "droite"))).resizable(true).default_width(w).width_range(220.0..=900.0).show(ctx, |ui| {
                        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| add(ui, true));
                    });
                    egui::CentralPanel::default().show(ctx, |ui| add(ui, false));
                }
                None => { egui::CentralPanel::default().show(ctx, |ui| { egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| add(ui, false)); }); }
            }
            if ctx.input(|i| i.viewport().close_requested()) { *open = false; }
        }
    });
}

/// Bouton « ? » : le texte d'explication s'affiche au survol (il prend ainsi moins de place qu'un paragraphe dans les panneaux).
pub(crate) fn help(ui: &mut egui::Ui, text: &str) {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::click());
    let vis = *ui.style().interact(&resp);
    ui.painter().circle(rect.center(), 8.0, vis.bg_fill, egui::Stroke::new(1.0_f32, vis.fg_stroke.color));
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "?", egui::FontId::proportional(12.0), vis.fg_stroke.color);
    let _ = resp.on_hover_cursor(egui::CursorIcon::Help).on_hover_ui(|ui| {
        ui.set_max_width(380.0);
        ui.label(text);
    });
}

/// Rotation d'un element (editeurs de menu et de jaquette) : angle libre en degres (sens horaire) et raccourcis 0, 90, -90 et
/// 180 degres. Rend vrai si l'angle a change.
pub(crate) fn rotation_field(ui: &mut egui::Ui, deg: &mut f64) -> bool {
    use crate::i18n::tr;
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(tr("Rotation"));
        let mut a = bdauthor_core::rotate::norm(*deg);
        if ui.add(egui::DragValue::new(&mut a).range(-180.0..=180.0).speed(0.5).max_decimals(2).suffix("°")).on_hover_text(tr("Angle in degrees, clockwise (negative: anticlockwise)")).changed() {
            *deg = bdauthor_core::rotate::norm(a);
            changed = true;
        }
        for (v, t, tip) in [(0.0, "0°", tr("Horizontal")), (90.0, "90°", tr("Text reading from top to bottom (spine)")), (-90.0, "−90°", tr("Text reading from bottom to top")), (180.0, "180°", tr("Upside down"))] {
            if ui.selectable_label(bdauthor_core::rotate::norm(*deg) == v, t).on_hover_text(tip).clicked() { *deg = v; changed = true; }
        }
        help(ui, tr("The item turns around the centre of its frame. On the sheet or the page: drag the round handle above the frame (Shift: 15° steps; near 0°, 90°, 180° and −90° it snaps, Alt: no snapping)."));
    });
    changed
}

/// Couleur lue dans un texte : `#RGB`, `#RRGGBB`, `#RRGGBBAA` (le `#` est facultatif) ou `r, g, b[, a]` / `rgb(r, g, b)`.
fn parse_color_text(t: &str) -> Option<[u8; 4]> {
    let t = t.trim().trim_start_matches("rgba(").trim_start_matches("rgb(").trim_end_matches(')').trim();
    if t.contains(',') || t.contains(' ') {
        let n: Vec<u8> = t.split(|c: char| c == ',' || c.is_whitespace()).filter(|x| !x.is_empty()).map(|x| x.parse().ok()).collect::<Option<_>>()?;
        return match n.len() { 3 => Some([n[0], n[1], n[2], 255]), 4 => Some([n[0], n[1], n[2], n[3]]), _ => None };
    }
    let h = t.trim_start_matches('#');
    if !h.is_ascii() || !h.chars().all(|c| c.is_ascii_hexdigit()) { return None; }
    let v = |i: usize, n: usize| u8::from_str_radix(&h[i..i + n], 16).ok();
    match h.len() {
        3 => Some([v(0, 1)? * 17, v(1, 1)? * 17, v(2, 1)? * 17, 255]),
        6 => Some([v(0, 2)?, v(2, 2)?, v(4, 2)?, 255]),
        8 => Some([v(0, 2)?, v(2, 2)?, v(4, 2)?, v(6, 2)?]),
        _ => None,
    }
}

/// Menu du clic droit d'un selecteur de couleur : copier la couleur (`#RRGGBB`) ou coller une couleur copiee (texte du presse-papiers).
/// Rend la nouvelle valeur si une couleur a ete collee.
fn color_copy_paste(resp: &egui::Response, cur: [u8; 4], alpha: bool) -> Option<[u8; 4]> {
    let mut pasted = None;
    resp.context_menu(|ui| {
        if ui.button(tr("Copy the colour")).clicked() {
            let t = if alpha { format!("#{:02X}{:02X}{:02X}{:02X}", cur[0], cur[1], cur[2], cur[3]) } else { format!("#{:02X}{:02X}{:02X}", cur[0], cur[1], cur[2]) };
            ui.ctx().copy_text(t.clone());
            if let Ok(mut cb) = arboard::Clipboard::new() { let _ = cb.set_text(t); }
            ui.close_menu();
        }
        let clip = arboard::Clipboard::new().ok().and_then(|mut cb| cb.get_text().ok()).and_then(|t| parse_color_text(&t));
        if ui.add_enabled(clip.is_some(), egui::Button::new(tr("Paste the colour"))).on_disabled_hover_text(tr("The clipboard holds no colour (#RRGGBB, #RGB or r, g, b)")).clicked() {
            pasted = clip;
            ui.close_menu();
        }
    });
    pasted
}

/// Selecteur de couleur (sans transparence) : un carre de couleur qui ouvre la palette, avec un champ texte `#RRGGBB` (a taper, copier
/// ou coller) et « Copier / Coller la couleur » au clic droit.
pub(crate) fn color_button(ui: &mut egui::Ui, c: &mut [u8; 3]) -> egui::Response {
    let mut rgba = [c[0], c[1], c[2], 255];
    let resp = color_picker_button(ui, &mut rgba, false);
    *c = [rgba[0], rgba[1], rgba[2]];
    resp
}

/// Comme `color_button`, avec transparence (`#RRGGBBAA`).
pub(crate) fn color_button_alpha(ui: &mut egui::Ui, c: &mut [u8; 4]) -> egui::Response {
    color_picker_button(ui, c, true)
}

fn hex_text(c: [u8; 4], alpha: bool) -> String {
    if alpha { format!("#{:02X}{:02X}{:02X}{:02X}", c[0], c[1], c[2], c[3]) } else { format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]) }
}

fn color_picker_button(ui: &mut egui::Ui, c: &mut [u8; 4], alpha: bool) -> egui::Response {
    use egui::color_picker::{color_picker_hsva_2d, show_color, Alpha};
    let before = *c;
    let size = ui.spacing().interact_size;
    let shown = show_color(ui, egui::Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]), size);
    // show_color ne reagit qu'au survol : le clic est ajoute ici
    let mut resp = ui.interact(shown.rect, shown.id.with("click"), egui::Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let id = resp.id.with("color_popup");
    if resp.clicked() { ui.memory_mut(|m| m.toggle_popup(id)); }
    if let Some(p) = color_copy_paste(&resp, *c, alpha) { *c = p; }
    egui::popup::popup_below_widget(ui, id, &resp, egui::popup::PopupCloseBehavior::CloseOnClickOutside, |ui| {
        ui.spacing_mut().slider_width = 210.0;
        // teinte / saturation / valeur gardees d'une image a l'autre (un gris ne perd pas sa teinte)
        let hkey = id.with("hsva");
        let mut hsva = ui.data(|d| d.get_temp::<egui::epaint::Hsva>(hkey)).filter(|h| h.to_srgba_unmultiplied() == *c)
            .unwrap_or_else(|| egui::epaint::Hsva::from_srgba_unmultiplied(*c));
        if color_picker_hsva_2d(ui, &mut hsva, if alpha { Alpha::OnlyBlend } else { Alpha::Opaque }) {
            *c = hsva.to_srgba_unmultiplied();
        }
        ui.data_mut(|d| d.insert_temp(hkey, hsva));
        // valeur en texte : on la tape, la copie ou la colle ; elle suit la palette tant qu'on n'y ecrit pas
        let tkey = id.with("hex");
        let mut text = ui.data(|d| d.get_temp::<String>(tkey)).unwrap_or_else(|| hex_text(*c, alpha));
        ui.horizontal(|ui| {
            ui.label(tr("Value:"));
            let te = ui.add(egui::TextEdit::singleline(&mut text).desired_width(if alpha { 90.0 } else { 74.0 }).font(egui::TextStyle::Monospace));
            if te.changed() {
                if let Some(p) = parse_color_text(&text) { *c = if alpha { p } else { [p[0], p[1], p[2], 255] }; }
            }
            if !te.has_focus() { text = hex_text(*c, alpha); }
            if te.lost_focus() { text = hex_text(*c, alpha); }
            let valid = parse_color_text(&text).is_some();
            if !valid { ui.colored_label(egui::Color32::from_rgb(220, 90, 90), tr("invalid")); }
        });
        ui.data_mut(|d| d.insert_temp(tkey, text));
    });
    if *c != before { resp.mark_changed(); }
    resp
}

/// Petit bouton « supprimer » dessine (une croix) : le glyphe ✕ n'est pas dans la police par defaut.
/// Bouton carre de la meme taille que `delete_button`, avec un symbole (ex. rechargement).
pub(crate) fn symbol_button(ui: &mut egui::Ui, symbol: &str, tip: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::click());
    let vis = *ui.style().interact(&resp);
    let p = ui.painter();
    p.rect(rect, 3.0, vis.bg_fill, vis.bg_stroke);
    p.text(rect.center(), egui::Align2::CENTER_CENTER, symbol, egui::FontId::proportional(16.0), vis.fg_stroke.color);
    resp.on_hover_text(tip).clicked()
}

pub(crate) fn delete_button(ui: &mut egui::Ui, tip: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::click());
    let vis = *ui.style().interact(&resp);
    let p = ui.painter();
    p.rect(rect, 3.0, vis.bg_fill, vis.bg_stroke);
    let r = rect.shrink(6.0);
    let line = egui::Stroke::new(1.8_f32, vis.fg_stroke.color);
    p.line_segment([r.left_top(), r.right_bottom()], line);
    p.line_segment([r.right_top(), r.left_bottom()], line);
    resp.on_hover_text(tip).clicked()
}

/// Charge du glisser-deposer de la liste des videos (rang de la video).
#[derive(Clone, Copy)]
struct VideoDrag(usize);

impl Config {
    fn path() -> Option<PathBuf> {
        // les tests ne lisent ni ne modifient les reglages de l'utilisateur
        if cfg!(test) { return None; }
        let base = std::env::var_os("APPDATA").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join("bdauthor").join("config.txt"))
    }
    fn load() -> Config {
        let mut c = Config { adaptive_preview: true, ffmpeg_path: String::new(), autosave: true, autosave_min: 2, lang: "fr".to_string(), cover_bg: COVER_BG, cover_guide: COVER_GUIDE, cache_dir: String::new(), fonts_dir: String::new(), log_ffmpeg: false, video_encoder: "x264".to_string(), hw_detection: String::new(), theme: "system".to_string(), ui_scale: 1.0, page_veil: false, recent: Vec::new() };
        if let Some(t) = Config::path().and_then(|p| std::fs::read_to_string(p).ok()) {
            for l in t.lines() {
                match l.split_once('=') {
                    Some(("adaptive_preview", v)) => c.adaptive_preview = v.trim() != "false",
                    Some(("ffmpeg_path", v)) => c.ffmpeg_path = v.trim().to_string(),
                    Some(("cache_dir", v)) => c.cache_dir = v.trim().to_string(),
                    Some(("fonts_dir", v)) => c.fonts_dir = v.trim().to_string(),
                    Some(("autosave", v)) => c.autosave = v.trim() != "false",
                    Some(("page_veil", v)) => c.page_veil = v.trim() == "true",
                    Some(("log_ffmpeg", v)) => c.log_ffmpeg = v.trim() == "true",
                    Some(("video_encoder", v)) => c.video_encoder = v.trim().to_string(),
                    Some(("hw_detection", v)) => c.hw_detection = v.trim().to_string(),
                    Some(("theme", v)) => c.theme = v.trim().to_string(),
                    Some(("ui_scale", v)) => c.ui_scale = v.trim().parse::<f32>().ok().filter(|z| (0.5..=3.0).contains(z)).unwrap_or(1.0),
                    Some(("autosave_min", v)) => c.autosave_min = v.trim().parse().unwrap_or(2).clamp(1, 60),
                    Some(("recent", v)) => if !v.trim().is_empty() && c.recent.len() < MAX_RECENT { c.recent.push(v.trim().to_string()) },
                    Some(("lang", v)) => c.lang = v.trim().to_string(),
                    // l'ancien fond par defaut (noir, ecrit lors d'un enregistrement des reglages) laisse place au nouveau (gris)
                    Some(("cover_bg", v)) => c.cover_bg = parse_rgba(v).filter(|c| *c != [18, 18, 18, 255]).unwrap_or(COVER_BG),
                    Some(("cover_guide", v)) => c.cover_guide = parse_rgba(v).unwrap_or(COVER_GUIDE),
                    _ => {}
                }
            }
        }
        Tools::set_custom_path(&c.ffmpeg_path);
        bdauthor_core::framesrc::set_strip_cache_dir(&c.cache_dir);
        bdauthor_render::set_extra_font_dir(&c.fonts_dir);
        crate::i18n::set_language(&c.lang);
        c
    }
    fn save(&self) {
        if let Some(p) = Config::path() {
            if let Some(d) = p.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            let mut t = format!("adaptive_preview={}\nffmpeg_path={}\nautosave={}\nautosave_min={}\nlang={}\ncover_bg={}\ncover_guide={}\n", self.adaptive_preview, self.ffmpeg_path, self.autosave, self.autosave_min, self.lang, rgba_text(self.cover_bg), rgba_text(self.cover_guide));
            t.push_str(&format!("cache_dir={}\nfonts_dir={}\nlog_ffmpeg={}\n", self.cache_dir, self.fonts_dir, self.log_ffmpeg));
            t.push_str(&format!("video_encoder={}\nhw_detection={}\n", self.video_encoder, self.hw_detection));
            t.push_str(&format!("theme={}\nui_scale={}\npage_veil={}\n", self.theme, self.ui_scale, self.page_veil));
            for r in &self.recent { t.push_str(&format!("recent={}\n", r)); }
            let _ = std::fs::write(p, t);
        }
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Mode {
    Projet,
    MiseEnPage,
    Jaquette,
}

struct App {
    mode: Mode,
    // editeur de mise en page
    cur: Option<PageRef>,
    /// menu montre dans l'editeur : principal, pop-up commun, ou pop-up d'une video
    menu: bdauthor_core::editor::MenuId,
    /// video sur laquelle l'apercu du menu pop-up est pose
    popup_preview: usize,
    history: History<bdauthor_core::design::Designs>,
    t0: std::time::Instant,
    last_preview: std::time::Instant,
    /// duree du dernier rendu d'apercu (ms)
    render_ms: f32,
    cfg: Config,
    show_config: bool,
    /// onglet des reglages (0 : general, 1 : editeur de page)
    config_tab: u8,
    /// fenetre « Projet » (onglets General, Style des boutons, Langues)
    show_project: bool,
    /// onglet affiche de la fenetre Projet : 0 General, 1 Style des boutons, 2 Langues
    project_tab: u8,
    /// element montre selectionne dans l'apercu courant
    preview_sel: Option<usize>,
    /// etat « active » montre dans l'apercu courant
    preview_act: bool,
    /// image du halo anime montree dans l'apercu (simulation)
    preview_pulse: usize,
    /// pas des animations de l'etat normal montre dans l'apercu (+ 1 ; 0 : images fixes)
    preview_nstep: usize,
    /// apercu de l'animation personnalisee de l'element selectionne (hors simulation)
    anim_preview: bool,
    /// depart de l'animation de l'apercu : (element selectionne, apercu actif, simulation) et instant ; relancee a chaque nouvelle selection
    anim_key: (Option<usize>, bool, bool, bool),
    anim_t0: std::time::Instant,
    /// simulation de la telecommande en cours
    sim: Option<sim_ui::Sim>,
    sel_item: Option<usize>,
    /// autres elements selectionnes avec `sel_item` (Maj+clic) : deplaces et alignes ensemble
    extra_sel: Vec<usize>,
    /// presse-papiers des widgets (copier / couper / coller, y compris d'une page a l'autre)
    clipboard: Vec<bdauthor_core::design::Item>,
    clip_from: Option<PageRef>,
    /// le presse-papiers vient d'un « couper » : les widgets collés gardent leur nom
    clip_cut: bool,
    /// onglet Jaquette : element selectionne, texture de l'apercu, compteurs de modification / de rendu
    cover_sel: Option<usize>,
    /// elements selectionnes en plus de cover_sel (selection multiple)
    cover_extra: Vec<usize>,
    /// rectangle de selection en cours : point de depart (mm) et selection de base
    cover_marquee: Option<((f64, f64), Vec<usize>)>,
    /// presse-papiers des elements de jaquette (partage jaquette / etiquette)
    cover_clip: Vec<bdauthor_core::cover::CoverItem>,
    cover_paste_n: usize,
    /// aimantation et zone de securite
    cover_snap: bool,
    /// grille d'aimantation de la jaquette (pas en mm)
    cover_grid: bool,
    cover_grid_mm: f64,
    cover_safe: bool,
    /// sauvegarde automatique : dernier essai, derniere reussite, sauvegarde proposee a la restauration
    autosave_t: std::time::Instant,
    autosave_ok: Option<std::time::Instant>,
    restore_offer: Option<PathBuf>,
    /// video dont le retrait attend la confirmation de l'utilisateur
    confirm_remove: Option<usize>,
    /// fenetre « Quitter sans enregistrer ? » ; `quit_ok` : la fermeture est confirmee
    confirm_quit: bool,
    quit_ok: bool,
    show_about: bool,
    show_shortcuts: bool,
    /// fenetre « Generer le disque » (journal de construction)
    show_build: bool,
    /// fenetre « Verifier les menus » : ouverte, filtre de gravite, constat choisi
    show_coherence: bool,
    coherence_filter: Option<bdauthor_core::coherence::Severity>,
    coherence_sel: Option<usize>,
    /// construction : avancement detaille de ffmpeg et heure de depart (temps ecoule, fin estimee)
    ffmpeg_detail: Option<bdauthor_core::ffmpeg::FfmpegProgress>,
    build_t0: Option<std::time::Instant>,
    recovery_checked: bool,
    /// fenetre d'apercu du rendu d'une piste de sous-titres
    sub_preview: Option<subs_ui::SubPreview>,
    /// fenetre d'ecoute d'une piste audio
    audio_preview: Option<audio_ui::AudioPreview>,
    /// editeur de chapitres ouvert (une video a la fois) et demande d'ouverture (rang de la video)
    chapter_editor: Option<chapters_ui::ChapterEditor>,
    chapter_request: Option<usize>,
    /// selecteur d'image d'un widget « Image de la video » : (page, element)
    frame_picker: Option<frame_ui::FramePicker>,
    frame_request: Option<(usize, usize, bdauthor_core::editor::MenuId)>,
    /// image de video d'un element de la jaquette (0) ou de l'etiquette (1) a choisir : (feuille, element)
    cover_frame_request: Option<(usize, usize)>,
    /// texte edite directement sur l'apercu de la feuille (double clic)
    cover_text_edit: Option<cover_ui::SheetTextEdit>,
    cover_frames: cover_ui::CoverFrames,
    /// video dont on choisit la vignette alternative (meme fenetre que le selecteur d'image)
    thumb_request: Option<usize>,
    /// images entieres des videos (widget « Image de la video »), par (fichier, instant en ms)
    frames: HashMap<(String, i64), Arc<RgbaImage>>,
    cover_tex: Option<egui::TextureHandle>,
    cover_gen: u64,
    cover_seen: u64,
    /// 0 : jaquette, 1 : etiquette de disque
    cover_page: u8,
    /// calque actif (recoit les nouveaux elements)
    cover_layer: usize,
    /// vue de la jaquette : zoom (1 = feuille entiere), decalage, deplacement en cours, regles en pouces, finesse (dpi) de l'apercu
    cover_zoom: f32,
    cover_pan: egui::Vec2,
    cover_panning: bool,
    cover_inch: bool,
    /// export PNG / TIFF rogne au format fini
    cover_png_trim: bool,
    /// epreuvage a l'ecran : apercu dans les couleurs d'impression CMJN
    cover_proof: bool,
    /// couleurs d'impression preparees (profil lu, conversions precalculees) : (cle reglage + date du fichier, resultat)
    cover_print_cache: Option<(String, Result<(bdauthor_core::icc::ColorOut, Option<std::sync::Arc<bdauthor_core::icc::Proof>>), String>)>,
    cover_tex_dpi: u32,
    /// calques replies dans la liste, calque en cours de renommage
    cover_closed: HashSet<usize>,
    cover_layer_edit: Option<(usize, String)>,
    /// historique annuler / refaire de (jaquette, etiquette)
    cover_hist: Option<History<(bdauthor_core::cover::Cover, bdauthor_core::cover::DiscLabel)>>,
    /// redimensionnement / deplacement a la souris en cours
    cover_drag: Option<cover_ui::CoverDrag>,
    /// export PDF en arriere-plan : message final
    cover_export_rx: Option<Receiver<String>>,
    /// valeurs des champs automatiques utilisees pour l'apercu
    cover_vars_seen: std::collections::BTreeMap<String, String>,
    /// vue de l'apercu : zoom (1 = page entiere), decalage en pixels, page a laquelle elle se rapporte, deplacement en cours
    view_zoom: f32,
    view_pan: egui::Vec2,
    view_page: Option<PageRef>,
    view_panning: bool,
    paste_n: i32,
    /// rectangle de selection en cours (depart sur le plan, selection de depart si Maj)
    marquee: Option<((f32, f32), Vec<usize>)>,
    /// calque ou vont les nouveaux elements (identifiant ; 0 : celui de l'element selectionne, sinon le premier plan)
    active_layer: u32,
    /// calque en cours de renommage : (page, identifiant, nom saisi)
    layer_edit: Option<(usize, u32, String)>,
    /// pages depliees (true) ou repliees (false) dans l'arborescence ; absente : repliee
    tree_pages: HashMap<usize, bool>,
    /// calques replies : (page, identifiant)
    tree_layers_closed: HashSet<(usize, u32)>,
    /// page en cours de renommage : (indice, nom saisi)
    page_edit: Option<(usize, String)>,
    drag: Option<editor_ui::DragState>,
    snap: bool,
    /// pas de l'aimantation a la grille, en pixels
    snap_px: i32,
    /// aimantation aux bords et centres de l'ecran et des autres elements (Alt : desactivee le temps du geste)
    guide_snap: bool,
    edit_gen: u64,
    preview_gen: u64,
    preview_tex: Option<egui::TextureHandle>,
    base_cache: Option<(PathBuf, RgbaImage)>,
    durations: HashMap<String, f64>,
    /// videos dont la duree n'a pas pu etre lue (fichier absent ou illisible)
    probe_failed: HashSet<String>,
    /// (hauteur, cadence) de chaque video sondee
    video_sizes: HashMap<String, (u32, f64)>,
    sub_probes: subs_ui::Probes,
    audio_probes: audio_ui::AudioProbes,
    thumbs: HashMap<(String, i64), Arc<RgbaImage>>,
    requested: HashSet<String>,
    worker: Option<editor_ui::Worker>,
    renderer: Result<FontRenderer, String>,
    model: ProjectModel,
    path: Option<PathBuf>,
    dirty: bool,
    sel: Option<usize>,
    log: Vec<String>,
    progress: f32,
    rx: Option<Receiver<Msg>>,
    cancel: Arc<AtomicBool>,
    result: Option<(bool, String)>,
    notice: String,
    /// image ISO de la derniere generation, et resultat du dernier envoi au graveur
    built_iso: Option<PathBuf>,
    burn_msg: Option<(bool, String)>,
    /// apparence appliquee a l'interface (theme, taille)
    applied_look: Option<(String, f32)>,
}

impl Default for App {
    fn default() -> Self {
        App {
            mode: Mode::Projet, cur: None, menu: bdauthor_core::editor::MenuId::Main, popup_preview: 0, history: History::default(), t0: std::time::Instant::now(), last_preview: std::time::Instant::now(), render_ms: 0.0, cfg: Config::load(), show_config: false, config_tab: 0, show_project: false, project_tab: 0, preview_sel: None, preview_act: false, preview_pulse: 0, preview_nstep: 0, anim_preview: false, anim_key: (None, false, false, false), anim_t0: std::time::Instant::now(), sim: None, sel_item: None, extra_sel: Vec::new(), clipboard: Vec::new(), clip_from: None, clip_cut: false, cover_sel: None, cover_extra: Vec::new(), cover_marquee: None, cover_clip: Vec::new(), cover_paste_n: 0, cover_snap: true, cover_grid: false, cover_grid_mm: 5.0, cover_safe: false, autosave_t: std::time::Instant::now(), autosave_ok: None, restore_offer: None, confirm_remove: None, confirm_quit: false, quit_ok: false, show_about: false, show_shortcuts: false, show_build: false, show_coherence: false, coherence_filter: None, coherence_sel: None, ffmpeg_detail: None, build_t0: None, recovery_checked: false, sub_preview: None, audio_preview: None, chapter_editor: None, chapter_request: None, frame_picker: None, frame_request: None, cover_frame_request: None, cover_text_edit: None, cover_frames: Default::default(), thumb_request: None, frames: HashMap::new(), cover_tex: None, cover_gen: 1, cover_seen: 0, cover_page: 0, cover_layer: 0, cover_zoom: 1.0, cover_pan: egui::Vec2::ZERO, cover_panning: false, cover_inch: false, cover_png_trim: false, cover_proof: false, cover_print_cache: None, cover_tex_dpi: 0, cover_closed: HashSet::new(), cover_layer_edit: None, cover_hist: None, cover_drag: None, cover_export_rx: None, cover_vars_seen: Default::default(), view_zoom: 1.0, view_pan: egui::Vec2::ZERO, view_page: None, view_panning: false, paste_n: 0, marquee: None, active_layer: 0, layer_edit: None, page_edit: None, tree_pages: HashMap::new(), tree_layers_closed: HashSet::new(), drag: None, snap: true, snap_px: 10, guide_snap: true, edit_gen: 1, preview_gen: 0, preview_tex: None, base_cache: None,
            durations: HashMap::new(), probe_failed: HashSet::new(), video_sizes: HashMap::new(), sub_probes: HashMap::new(), audio_probes: HashMap::new(), thumbs: HashMap::new(), requested: HashSet::new(), worker: None, renderer: FontRenderer::new(),
            model: ProjectModel::default(), path: None, dirty: false, sel: None, log: vec![], progress: 0.0, rx: None, cancel: Arc::new(AtomicBool::new(false)), result: None, notice: String::new(), built_iso: None, burn_msg: None, applied_look: None }
    }
}

fn clean(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// Duree d'une video : « m:ss », ou « h:mm:ss » a partir d'une heure.
fn duration_text(t: f64) -> String {
    let s = t.round().max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

impl App {
    fn running(&self) -> bool {
        self.rx.is_some()
    }

    fn new_project(&mut self) {
        let worker = self.worker.take();
        *self = App::default();
        self.worker = worker;
    }

    fn reset_editor(&mut self) {
        // les videos ont pu changer de rang : retour au modele commun
        if matches!(self.menu, bdauthor_core::editor::MenuId::PopupOf(_)) { self.menu = bdauthor_core::editor::MenuId::Popup; }
        self.cur = None;
        self.sel_item = None;
        self.extra_sel.clear();
        self.drag = None;
        self.cover_hist = None;
        self.cover_sel = None;
        self.cover_extra.clear();
        self.cover_gen += 1;
        self.edit_gen += 1;
        self.base_cache = None;
        self.history.reset(&self.model.designs);
    }

    /// Sauvegarde automatique : seulement si le projet a change, hors geste a la souris ; ne touche jamais au fichier du projet.
    fn autosave_tick(&mut self, ctx: &egui::Context) {
        if !self.cfg.autosave { return; }
        let every = std::time::Duration::from_secs(self.cfg.autosave_min.max(1) as u64 * 60);
        ctx.request_repaint_after(std::time::Duration::from_secs(30));
        if !self.dirty || self.autosave_t.elapsed() < every || ctx.input(|i| i.pointer.any_down()) { return; }
        self.autosave_t = std::time::Instant::now();
        let Some(p) = autosave_path(self.path.as_deref()) else { return };
        if let Some(d) = p.parent() { let _ = std::fs::create_dir_all(d); }
        match write_atomic(&p, &self.model.to_json()) {
            Ok(()) => self.autosave_ok = Some(std::time::Instant::now()),
            Err(e) => self.notice = trf!("Auto-save failed: {}", e),
        }
    }

    /// Une sauvegarde automatique plus recente que le projet (ou, sans projet, le fichier de recuperation) est proposee a la restauration.
    fn check_recovery(&mut self) {
        let Some(a) = autosave_path(self.path.as_deref()) else { return };
        let Ok(am) = std::fs::metadata(&a).and_then(|m| m.modified()) else { return };
        let newer = match &self.path {
            Some(p) => std::fs::metadata(p).and_then(|m| m.modified()).map(|pm| am > pm).unwrap_or(true),
            None => true,
        };
        if newer { self.restore_offer = Some(a); }
    }

    fn restore_autosave(&mut self, a: &Path) {
        match std::fs::read_to_string(a).map_err(|e| e.to_string()).and_then(|t| ProjectModel::from_json(&t)) {
            Ok(m) => {
                self.model = m;
                self.dirty = true;
                self.sel = if self.model.videos.is_empty() { None } else { Some(0) };
                self.reset_editor();
                self.notice = tr("Auto-save restored: save the project to keep it.").into();
            }
            Err(e) => self.notice = trf!("Auto-save unreadable: {}", e),
        }
    }

    /// Place le projet en tete de la liste des projets recents (sans doublon) et l'enregistre.
    fn add_recent(&mut self, p: &Path) {
        let s = p.to_string_lossy().to_string();
        self.cfg.recent.retain(|r| *r != s);
        self.cfg.recent.insert(0, s);
        self.cfg.recent.truncate(MAX_RECENT);
        self.cfg.save();
    }

    /// Calcule a l'avance la frise de vignettes des videos `idx` (toutes si vide), pour que les fenetres l'affichent aussitot.
    fn prefetch_strips(&self, idx: &[usize]) {
        let base = self.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default();
        let files: Vec<PathBuf> = self.model.videos.iter().enumerate()
            .filter(|(i, _)| idx.is_empty() || idx.contains(i))
            .map(|(_, v)| if Path::new(&v.file).is_absolute() { PathBuf::from(&v.file) } else { base.join(&v.file) })
            .filter(|f| f.is_file())
            .collect();
        if !files.is_empty() { bdauthor_core::framesrc::prefetch_strips(files); }
    }

    /// Si le projet utilise un SVG avec du texte, ses polices (toutes celles du systeme) sont chargees en arriere-plan :
    /// le premier dessin de la jaquette ou du menu n'attend plus.
    fn preload_svg_fonts(&self) {
        let base = self.path.as_ref().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default();
        let json = self.model.to_json();
        let paths: Vec<PathBuf> = json.split('"')
            .skip(1).step_by(2)
            .filter(|t| { let l = t.to_ascii_lowercase(); l.ends_with(".svg") || l.ends_with(".svgz") })
            .map(|t| t.replace("\\\\", "\\").replace("\\/", "/"))
            .map(|t| if Path::new(&t).is_absolute() { PathBuf::from(t) } else { base.join(t) })
            .collect();
        if !paths.is_empty() { bdauthor_render::preload_svg_fonts(paths); }
    }

    fn open(&mut self) {
        let Some(p) = rfd::FileDialog::new().add_filter(tr("bdauthor project"), &["json"]).pick_file() else { return };
        self.open_path(p);
    }

    fn open_path(&mut self, p: PathBuf) {
        match std::fs::read_to_string(&p).map_err(|e| e.to_string()).and_then(|t| ProjectModel::from_json(&t)) {
            Ok(m) => {
                self.model = m;
                self.add_recent(&p);
                self.path = Some(p);
                self.dirty = false;
                self.sel = if self.model.videos.is_empty() { None } else { Some(0) };
                self.reset_editor();
                self.notice = tr("Project opened.").into();
                self.prefetch_strips(&[]);
                self.preload_svg_fonts();
                self.restore_offer = None;
                self.check_recovery();
            }
            Err(e) => {
                // un fichier devenu introuvable disparait de la liste
                if !p.exists() { let s = p.to_string_lossy().to_string(); self.cfg.recent.retain(|r| *r != s); self.cfg.save(); }
                self.notice = trf!("Cannot open the project: {}", e);
            }
        }
    }

    fn save(&mut self, as_new: bool) -> bool {
        let target = if as_new || self.path.is_none() {
            match rfd::FileDialog::new().add_filter(tr("bdauthor project"), &["json"]).set_file_name("projet.json").save_file() {
                Some(p) => p,
                None => return false,
            }
        } else {
            self.path.clone().unwrap()
        };
        match write_atomic(&target, &self.model.to_json()) {
            Ok(()) => {
                // la sauvegarde automatique n'a plus lieu d'etre : le projet est a jour
                for q in [autosave_path(self.path.as_deref()), autosave_path(Some(target.as_path())), autosave_path(None)].into_iter().flatten() { let _ = std::fs::remove_file(q); }
                self.autosave_ok = None;
                self.restore_offer = None;
                self.add_recent(&target);
                self.path = Some(target);
                self.dirty = false;
                self.notice = tr("Project saved.").into();
                true
            }
            Err(e) => {
                self.notice = trf!("Cannot save: {}", e);
                false
            }
        }
    }

    fn start_build(&mut self, ctx: &egui::Context) {
        if self.running() {
            return;
        }
        self.result = None;
        self.show_build = true;
        if !self.save(false) {
            return;
        }
        let project = self.path.clone().unwrap();
        let base = project.parent().map(Path::to_path_buf).unwrap_or_default();
        let problems = self.model.validate(&base);
        if !problems.is_empty() {
            self.result = Some((false, trf!("Fix this first:\n- {}", problems.join("\n- "))));
            return;
        }
        // destination : dossier, image, ou les deux (reglages de l'onglet « Génération ISO »)
        let iso_cfg = self.model.iso.clone();
        let title = self.model.title.clone();
        let (out, iso_path) = match iso_cfg.keep {
            IsoKeep::Folder | IsoKeep::Both => {
                let Some(out) = rfd::FileDialog::new().set_title(tr("Disc output folder")).pick_folder() else { return };
                let iso = (iso_cfg.keep == IsoKeep::Both).then(|| iso_cfg.iso_path(&base, &out));
                (out, iso)
            }
            IsoKeep::Iso => {
                let iso = if iso_cfg.file.trim().is_empty() {
                    let name = format!("{}.iso", title.chars().map(|c| if r#"\/:*?"<>|"#.contains(c) { '_' } else { c }).collect::<String>().trim());
                    let Some(f) = rfd::FileDialog::new().set_title(tr("Disc ISO image")).add_filter(tr("ISO image"), &["iso"]).set_file_name(name).save_file() else { return };
                    f
                } else {
                    iso_cfg.iso_path(&base, &base)
                };
                match temp_build_dir(&iso) {
                    Ok(d) => (d, Some(iso)),
                    Err(e) => { self.result = Some((false, trf!("Failed: {}", e))); return; }
                }
            }
        };
        self.log.clear();
        self.progress = 0.0;
        self.ffmpeg_detail = None;
        self.build_t0 = Some(std::time::Instant::now());
        self.built_iso = iso_path.clone();
        self.burn_msg = None;
        self.cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        self.rx = Some(rx);
        let (cancel, ctx) = (self.cancel.clone(), ctx.clone());
        let log_commands = self.cfg.log_ffmpeg;
        let (video_encoder, encoder_interlaced) = hwenc_ui::chosen(&self.cfg.video_encoder, &self.cfg.hw_detection);
        // verificateur de coherence des menus : ses erreurs et avertissements en tete du journal (sans bloquer)
        let menu_notes: Vec<String> = self.coherence_report().findings.iter()
            .filter(|f| f.severity != bdauthor_core::coherence::Severity::Info)
            .map(|f| if f.severity == bdauthor_core::coherence::Severity::Error { trf!("menus: error: {}", f.msg) } else { trf!("menus: warning: {}", f.msg) })
            .collect();
        std::thread::spawn(move || {
            for l in menu_notes { let _ = tx.send(Msg::Log(l)); }
            // encodeur video des reglages (propre a ce fil)
            bdauthor_core::hwenc::set_video_encoder(video_encoder, encoder_interlaced);
            // avancement detaille de chaque encodage ffmpeg de ce fil
            let (tx2, ctx2) = (tx.clone(), ctx.clone());
            bdauthor_core::ffmpeg::set_progress_detail(Some(Box::new(move |d| { let _ = tx2.send(Msg::Detail(d)); ctx2.request_repaint(); })));
            // option des reglages : chaque lancement de ffmpeg est ecrit en entier dans le journal
            if log_commands {
                let (tx3, ctx3) = (tx.clone(), ctx.clone());
                bdauthor_core::ffmpeg::set_command_trace(Some(Box::new(move |c| { let _ = tx3.send(Msg::Log(format!("» {c}"))); ctx3.request_repaint(); })));
            }
            let send = |m: Msg| {
                let _ = tx.send(m);
                ctx.request_repaint();
            };
            // une seule barre pour tout : disque puis image ISO (l'image et sa verification : les derniers 8 %)
            let stage = std::cell::Cell::new((0.0_f64, if iso_path.is_some() { 0.92 } else { 1.0 }));
            let run = || -> Result<(bool, String), BuildError> {
                let tools = Tools::locate()?;
                let renderer = FontRenderer::new().map_err(BuildError::Failed)?;
                let mut log = |m: &str| send(Msg::Log(m.to_string()));
                let mut prog = |f: f64| { let (a, b) = stage.get(); send(Msg::Progress(a + b * f)) };
                let mut env = BuildEnv { tools: &tools, renderer: &renderer, cancel: &cancel, log: &mut log, progress: &mut prog };
                let built = build_project(&project, &out, &mut env);
                // image seule : le dossier de construction temporaire ne doit pas rester apres un echec
                if built.is_err() && iso_cfg.keep == IsoKeep::Iso { let _ = std::fs::remove_dir_all(&out); }
                let info = built?;
                let mut s = trf!("{} video(s), {} menu page(s), format {}x{} at {} fps, {} MB of stream.\n", info.videos, info.main_pages, info.format.0, info.format.1, info.format.2, format!("{:.1}", info.total_stream_bytes as f64 / 1e6));
                if iso_cfg.keep != IsoKeep::Iso { s += &trf!("Disc written to {}\n", out.display()); }
                if let Some(iso) = &iso_path {
                    stage.set((0.92, 0.08));
                    let r = finish_build(&out, iso, &iso_cfg, &title, &cancel, env.log, env.progress).map_err(BuildError::from);
                    if r.is_err() && iso_cfg.keep == IsoKeep::Iso { let _ = std::fs::remove_dir_all(&out); }
                    s += &r.map_err(|e| match e { BuildError::Failed(m) => BuildError::Failed(trf!("ISO image: {}", m)), e => e })?;
                    s.push('\n');
                }
                for (k, m) in &info.report.items {
                    match k {
                        Kind::Error => s += &trf!("ERROR: {}\n", m),
                        Kind::Warn => s += &trf!("Warning: {}\n", m),
                        Kind::Info => {}
                    }
                }
                s += if info.report.ok() { tr("Verification: no errors.") } else { tr("Verification: ERRORS detected.") };
                Ok((info.report.ok(), s))
            };
            let r = run_caught(run);
            bdauthor_core::ffmpeg::set_progress_detail(None);
            send(Msg::Done(r));
        });
    }

    fn poll(&mut self) {
        let mut done = false;
        if let Some(rx) = &self.rx {
            for m in pending(rx) {
                match m {
                    Msg::Log(l) => self.log.push(l),
                    Msg::Progress(p) => self.progress = p as f32,
                    Msg::Detail(d) => self.ffmpeg_detail = Some(d),
                    Msg::Done(r) => {
                        self.ffmpeg_detail = None;
                        self.result = Some(r.unwrap_or_else(|e| (false, e.message())));
                        done = true;
                    }
                }
            }
        }
        if done {
            self.rx = None;
        }
    }

    fn add_videos(&mut self) {
        let Some(files) = rfd::FileDialog::new()
            .add_filter(tr("Videos"), &["mp4", "mkv", "mov", "avi", "m2ts", "mts", "ts", "webm", "wmv", "flv", "m4v", "mpg", "mpeg"])
            .pick_files() else { return };
        let first = self.model.videos.len();
        for f in files {
            self.model.videos.push(VideoEntry::new(&clean(&f)));
        }
        self.prefetch_strips(&(first..self.model.videos.len()).collect::<Vec<_>>());
        if self.sel.is_none() && !self.model.videos.is_empty() {
            self.sel = Some(0);
        }
        self.dirty = true;
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.draw(ctx);
    }
}

impl App {
    /// Une image de l'interface : taches de fond, fenetres ouvertes, puis l'onglet choisi. Sans fenetre systeme, pour les tests.
    fn draw(&mut self, ctx: &egui::Context) {
        window_capture(ctx);
        self.apply_look(ctx);
        self.poll();
        if self.worker.is_none() {
            self.worker = Some(editor_ui::Worker::start(ctx.clone()));
        }
        self.poll_worker();
        self.history_step(ctx);
        // Ctrl+S : enregistrer le projet
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S)) { self.save(false); }
        if !self.recovery_checked { self.recovery_checked = true; self.check_recovery(); }
        self.autosave_tick(ctx);
        if self.running() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        let busy = self.running();
        // fermeture de la fenetre (croix ou Fichier > Quitter) : confirmation si le projet n'est pas enregistre ou si une construction tourne
        if ctx.input(|i| i.viewport().close_requested()) && !self.quit_ok && (self.dirty || busy) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_quit = true;
        }
        if self.confirm_quit { self.quit_window(ctx, busy); }
        self.coherence_window(ctx);
        if self.show_shortcuts { help_ui::shortcuts_window(ctx, &mut self.show_shortcuts); }
        if self.show_about { self.about_window(ctx); }
        // vignettes liees a un chapitre : elles suivent l'instant du chapitre (et se detachent si le chapitre disparait)
        if self.model.sync_chapters() { self.dirty = true; self.bump(); }
        // durees des videos (affichees dans la liste) : sondees une fois, en tache de fond
        self.request_durations();
        self.recovery_window(ctx);
        self.tool_windows(ctx);
        self.settings_window(ctx);
        if hwenc_ui::bench_open() { self.bench_window(ctx); }
        if self.show_project { self.project_window(ctx, busy); }
        self.top_bar(ctx, busy);
        if self.show_build { self.build_window(ctx, busy); }
        match self.mode {
            Mode::Jaquette => self.cover_screen(ctx, busy),
            Mode::MiseEnPage => self.layout_screen(ctx, busy),
            Mode::Projet => {
                self.videos_panel(ctx, busy);
                self.video_central(ctx, busy);
            }
        }
    }
}

const VIDEO_EXTS: &[&str] = &["mp4", "mkv", "mov", "avi", "m2ts", "mts", "ts", "webm", "wmv", "flv", "m4v", "mpg", "mpeg"];

/// Ligne « libelle : [chemin] Choisir… Aucun » ; retourne vrai si le chemin a change.
fn file_row(ui: &mut egui::Ui, label: &str, path: &mut String, hint: &str, filter: &str, exts: &[&str]) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        changed |= ui.add(egui::TextEdit::singleline(path).hint_text(hint)).changed();
        if ui.button(tr("Choose…")).clicked() {
            if let Some(f) = rfd::FileDialog::new().add_filter(filter, exts).pick_file() {
                *path = clean(&f);
                changed = true;
            }
        }
        if !path.is_empty() && ui.button(tr("None")).clicked() {
            path.clear();
            changed = true;
        }
    });
    changed
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1150.0, 760.0]).with_title(tr("bdauthor — Blu-ray discs")),
        ..Default::default()
    };
    eframe::run_native("bdauthor", options, Box::new(|_cc| Ok(Box::new(App::default()))))
}


impl App {
    /// Applique le theme et la taille de l'interface quand ils changent ; une taille changee au clavier (Ctrl +, Ctrl −,
    /// Ctrl 0, geres par egui) est gardee dans la configuration.
    fn apply_look(&mut self, ctx: &egui::Context) {
        let look = (self.cfg.theme.clone(), self.cfg.ui_scale);
        if self.applied_look.as_ref() != Some(&look) {
            ctx.set_theme(match self.cfg.theme.as_str() {
                "dark" => egui::ThemePreference::Dark,
                "light" => egui::ThemePreference::Light,
                _ => egui::ThemePreference::System,
            });
            ctx.set_zoom_factor(self.cfg.ui_scale);
            self.applied_look = Some(look);
        } else if (ctx.zoom_factor() - self.cfg.ui_scale).abs() > 0.001 {
            self.cfg.ui_scale = (ctx.zoom_factor() * 100.0).round() / 100.0;
            self.applied_look = Some((self.cfg.theme.clone(), self.cfg.ui_scale));
            self.cfg.save();
        }
    }
}

/// Capture de la fenetre de l'application (Ctrl+Maj+F12) : une image PNG exacte de la fenetre, fenetres internes et menus
/// ouverts compris, enregistree dans le dossier `BDAUTHOR_CAPTURE_DIR` ou, sinon, dans `captures` a cote du programme.
/// Sert aux captures d'ecran du manuel.
fn window_capture(ctx: &egui::Context) {
    if ctx.input(|i| i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::F12)) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
    }
    let shots: Vec<std::sync::Arc<egui::ColorImage>> = ctx.input(|i| {
        i.raw.events.iter().filter_map(|e| match e { egui::Event::Screenshot { image, .. } => Some(image.clone()), _ => None }).collect()
    });
    for img in shots {
        let dir = std::env::var_os("BDAUTHOR_CAPTURE_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| {
            std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("captures"))).unwrap_or_else(|| std::path::PathBuf::from("captures"))
        });
        let [w, h] = img.size;
        let mut im = bdauthor_core::palette::RgbaImage::new(w as u32, h as u32);
        for (o, c) in im.data.chunks_exact_mut(4).zip(img.pixels.iter()) {
            let [r, g, b, _] = c.to_srgba_unmultiplied();
            o.copy_from_slice(&[r, g, b, 255]);
        }
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let path = dir.join(format!("capture-{stamp}.png"));
        let ok = std::fs::create_dir_all(&dir).is_ok() && std::fs::write(&path, bdauthor_core::png::write_png(&im)).is_ok();
        eprintln!("capture {} : {}", if ok { "enregistree" } else { "impossible" }, path.display());
    }
}


#[cfg(test)]
mod build_tests {
    use super::*;

    #[test]
    fn a_dead_build_thread_is_a_failure() {
        let (tx, rx) = channel();
        tx.send(Msg::Log("a".into())).unwrap();
        assert!(matches!(pending(&rx).as_slice(), [Msg::Log(_)]));
        assert!(pending(&rx).is_empty());
        drop(tx);
        assert!(matches!(pending(&rx).as_slice(), [Msg::Done(Err(BuildError::Failed(_)))]));
        // fin normale : le resultat recu n'est pas remplace
        let (tx, rx) = channel();
        tx.send(Msg::Done(Ok((true, "ok".into())))).unwrap();
        drop(tx);
        assert!(matches!(pending(&rx).as_slice(), [Msg::Done(Ok(_))]));
    }

    #[test]
    fn a_panic_keeps_its_message() {
        let r = run_caught(|| -> Result<(), BuildError> { panic!("clip {}", 3) });
        assert!(matches!(r, Err(BuildError::Failed(m)) if m.contains("clip 3")));
    }

    #[test]
    fn cancelling_does_not_depend_on_the_language() {
        let e = BuildError::from(bdauthor_core::ffmpeg::Error::Cancelled);
        assert_eq!(e.message(), tr("Build cancelled."));
        let e = BuildError::from(bdauthor_core::ffmpeg::Error::Format("annulee".into()));
        assert!(e.message().contains("annulee") && matches!(e, BuildError::Failed(_)));
    }
}
