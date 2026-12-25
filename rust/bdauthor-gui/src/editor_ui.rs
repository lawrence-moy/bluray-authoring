//! Editeur visuel de mise en page (onglet « Mise en page ») : apercu fidele, glisser/redimensionner, inspecteur.
use crate::i18n::{tr, trf};
use crate::App;
use bdauthor_core::design::{Align, Item, Kind, NavAction, NavLink, PageDesign, SlotReturn, Target};
use bdauthor_core::arrange::ItemAlign;
use bdauthor_core::history::History;
use bdauthor_core::editor::{MenuId, sim_buttons, align_items, add_layer, dragged_rect, dragged_rect_ratio, free_spot, handle_edges, hit_test_where, line_ends, line_handles, move_line_end, insert_item, dragged_rotated, keep_in_plane, item_corners, item_point, rotate_handle, rotate_handle_base, move_item, move_layer, remove_layer, set_rect, snap_item_rect, snap_lines, video_title, Handle, PageInfo, PageRef};
use bdauthor_core::ffmpeg::{extract_thumbnail_rgba, probe, Tools};
use bdauthor_core::palette::RgbaImage;
use bdauthor_render::{cover_resize, PreviewSlot};
use eframe::egui::{self, pos2, vec2, Color32, Key, Rect, Sense, Stroke};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};

mod canvas;
mod inspector;
mod tree;

const PREVIEW: (u32, u32) = (960, 540);

pub(crate) fn abs_path(base: &Path, f: &str) -> PathBuf {
    let p = Path::new(f);
    if p.is_absolute() { p.to_path_buf() } else { base.join(p) }
}

pub(crate) struct DragState {
    pub idx: usize,
    pub handle: Handle,
    pub start: (f32, f32),
    pub orig: Item,
    /// autres elements deplaces avec celui-ci (selection multiple) : (rang, etat d'origine)
    pub group: Vec<(usize, Item)>,
}

pub(crate) enum Job {
    Probe { key: String, path: PathBuf },
    /// duree d'un fichier audio (musique de menu)
    ProbeAudio { key: String, path: PathBuf },
    Thumb { key: String, path: PathBuf, at: f64, duration: f64 },
    /// image entiere (640 de large, proportions de la video) pour le widget « Image de la video »
    Frame { key: String, path: PathBuf, at: f64 },
}

pub(crate) enum Event {
    /// (fichier, duree, hauteur, cadence)
    Duration(String, f64, u32, f64),
    /// (fichier, message) : la video n'a pas pu etre lue (duree inconnue)
    ProbeFailed(String, String),
    Thumb(String, i64, RgbaImage),
    Frame(String, i64, RgbaImage),
    Error(String),
}

/// Thread de travail : sonde les durees et extrait les miniatures sans bloquer l'interface.
pub(crate) struct Worker {
    pub tx: Sender<Job>,
    pub rx: Receiver<Event>,
}

impl Worker {
    pub fn start(ctx: egui::Context) -> Worker {
        let (tx, jobs) = channel::<Job>();
        let (etx, rx) = channel::<Event>();
        std::thread::spawn(move || {
            let tools: Result<Tools, String> = Tools::locate().map_err(|e| e.to_string());
            for job in jobs {
                let ev = match (&tools, job) {
                    (Err(e), _) => Event::Error(trf!("ffmpeg not found: {}", e)),
                    (Ok(t), Job::Probe { key, path }) => match probe(t, &path) {
                        Ok(i) => Event::Duration(key, i.duration_s, i.height, i.fps()),
                        Err(e) => { let m = trf!("Cannot read {}: {}", key, e); Event::ProbeFailed(key, m) }
                    },
                    (Ok(t), Job::ProbeAudio { key, path }) => match bdauthor_core::ffmpeg::probe_duration(t, &path) {
                        Ok(d) => Event::Duration(key, d, 0, 0.0),
                        Err(e) => Event::Error(trf!("Cannot read {}: {}", key, e)),
                    },
                    (Ok(t), Job::Frame { key, path, at }) => {
                        let r = probe(t, &path).and_then(|i| {
                            let h = ((640.0 * i.height.max(1) as f64 / i.width.max(1) as f64 / 2.0).round() as u32 * 2).max(2);
                            bdauthor_core::ffmpeg::extract_frame_rgba(t, &path, at.min((i.duration_s - 0.05).max(0.0)), (640, h), true)
                        });
                        match r {
                            Ok(im) => Event::Frame(key, (at * 1000.0).round() as i64, im),
                            Err(e) => Event::Error(trf!("Cannot create the thumbnail of {}: {}", key, e)),
                        }
                    }
                    (Ok(t), Job::Thumb { key, path, at, duration }) => {
                        match extract_thumbnail_rgba(t, &path, (480, 270), Some(at), duration) {
                            Ok(im) => Event::Thumb(key, (at * 1000.0).round() as i64, im),
                            Err(e) => Event::Error(trf!("Cannot create the thumbnail of {}: {}", key, e)),
                        }
                    }
                };
                if etx.send(ev).is_err() { break; }
                ctx.request_repaint();
            }
        });
        Worker { tx, rx }
    }
}

/// Contenu d'une vignette.
#[derive(Clone)]
enum SlotShow {
    /// video, instant de la miniature (sinon celui de la video), libelle (vide : titre de la video)
    Video(usize, Option<f64>, String),
    Missing,
    /// rien a montrer, avec un texte a la place du libelle (menu pop-up : chapitre absent de la video d'apercu)
    Note(String),
}

/// Supprime (`dup` = false) ou duplique l'element `i` ; retourne l'element a selectionner ensuite. La copie se place juste devant
/// l'original, dans le meme calque, decalee de 30 px.
fn item_edit(d: &mut PageDesign, i: usize, dup: bool) -> Option<usize> {
    if i >= d.items.len() { return None; }
    if !dup {
        d.items.remove(i);
        d.prune_nav();
        return None;
    }
    let mut c = d.items[i].clone();
    c.id = 0; // la copie n'a ni identifiant ni navigation manuelle
    c.nav = Default::default();
    c.name = copy_name(d, &c);
    c.x = (c.x + 30).min(1920 - c.w);
    c.y = (c.y + 30).min(1080 - c.h);
    d.items.insert(i + 1, c);
    Some(i + 1)
}

/// Nom d'une copie : « Nom (copie) », « Nom (copie 2) »… (premier libre dans la page) ; sans nom, le type du widget sert de base.
fn copy_name(d: &PageDesign, it: &Item) -> String {
    let base = if it.name.is_empty() { kind_name(&it.kind).to_string() } else { it.name.clone() };
    let base = match base.rfind(" (copie").or_else(|| base.rfind(" (copy")) { Some(p) if base.ends_with(')') => base[..p].to_string(), _ => base };
    let used = |n: &str| d.items.iter().any(|x| x.name == n);
    let first = trf!("{} (copy)", base);
    if !used(&first) { return first; }
    (2..).map(|k| trf!("{} (copy {})", base, k)).find(|n| !used(n)).unwrap_or(first)
}

/// Menu contextuel d'un element (clic droit) : `Some(true)` dupliquer, `Some(false)` supprimer.
fn item_menu(ui: &mut egui::Ui) -> Option<bool> {
    let mut out = None;
    if ui.button(tr("Duplicate")).clicked() { out = Some(true); ui.close_menu(); }
    if ui.button(tr("Delete")).clicked() { out = Some(false); ui.close_menu(); }
    out
}

/// Taille des icones des listes de pages / calques / widgets (le texte courant fait 14).
const ICON: f32 = 17.0;

fn ico(s: &str) -> egui::RichText { egui::RichText::new(s).size(ICON) }

/// Element a ajouter depuis la palette (glisser-deposer sur l'apercu).
#[derive(Clone, Copy, PartialEq)]
enum NewWidget { Text, Image, VideoFrame, VideoSlot, ChapterSlot, Nav(NavAction), Rect, Line }

/// Icones de la palette : (element, icone, nom).
fn palette(popup: bool) -> Vec<(NewWidget, &'static str, String)> {
    let mut v = vec![
        (NewWidget::Text, "🔤", tr("Text").to_string()),
        (NewWidget::Image, "🖼", tr("Image (PNG, JPEG, SVG…)").to_string()),
        (NewWidget::VideoFrame, "📷", tr("Video image (a frame of a project video, chosen by its time)").to_string()),
        (NewWidget::VideoSlot, "🎬", if popup { tr("Thumbnail of the video being played (back to its start)") } else { tr("Video thumbnail (plays from the start)") }.to_string()),
        (NewWidget::ChapterSlot, "🎞", if popup { tr("Chapter thumbnail of the video being played (chapter chosen by its number)") } else { tr("Chapter thumbnail (plays from a time)") }.to_string()),
        (NewWidget::Rect, "", tr("Rectangle (fill, border, rounded corners)").to_string()),
        (NewWidget::Line, "", tr("Line (solid, dashed, arrowheads)").to_string()),
    ];
    // un seul bouton de navigation : son action (Aller a, Precedent, Suivant, Tout lire) se choisit dans l'inspecteur
    v.push((NewWidget::Nav(NavAction::Goto), "🔘", tr("Navigation button (destination chosen in the inspector: page, video, Previous, Next, Play all, subtitles…)").to_string()));
    v
}

/// Un element de chaque type de la palette, pour les tests.
#[cfg(test)]
pub(crate) fn one_of_each(popup: bool) -> Vec<Item> {
    palette(popup).iter().map(|w| new_widget(w.0, Some(0), popup)).collect()
}

/// Nouvel element a sa place par defaut (une image n'a pas encore de fichier).
/// `popup` : page du menu pop-up (une vignette y montre la video en cours : pas de video choisie, chapitre par son rang).
fn new_widget(w: NewWidget, first_video: Option<usize>, popup: bool) -> Item {
    match w {
        NewWidget::VideoSlot | NewWidget::ChapterSlot if popup => {
            let mut it = Item::video_slot(100, 800, 280, 220, 160, 0, None, "");
            if let Kind::Slot { video, chapter, .. } = &mut it.kind {
                *video = None;
                *chapter = (w == NewWidget::ChapterSlot).then_some(1);
            }
            it
        }
        NewWidget::Text => Item::text(tr("Text"), 660, 470, 600, 120, 60),
        NewWidget::Image => Item { x: 100, y: 100, w: 400, h: 300, kind: Kind::Image { path: String::new(), link: None, frame: None }, look: Default::default(), layer: 0, sub: Default::default(), id: 0, nav: Default::default(), name: String::new(), rot: 0.0 },
        NewWidget::VideoFrame => Item::video_frame(660, 300, 600, 338, first_video, 1.0),
        NewWidget::VideoSlot | NewWidget::ChapterSlot => {
            let mut it = Item::video_slot(100, 300, 400, 250, 200, 0, None, "");
            if let Kind::Slot { video, start, .. } = &mut it.kind {
                *video = first_video;
                if w == NewWidget::ChapterSlot { *start = Some(0.0); }
            }
            it
        }
        NewWidget::Nav(a) => Item::nav(a, 760, 940, 360, 80),
        NewWidget::Rect => Item::shape(bdauthor_core::cover::ShapeKind::Rect, 660, 400, 600, 300),
        NewWidget::Line => Item::shape(bdauthor_core::cover::ShapeKind::Line, 660, 540, 600, 0),
    }
}

/// Ligne glissee dans l'arborescence des pages.
#[derive(Clone, Copy, PartialEq)]
enum DragRow {
    /// page generique (indice)
    Page(usize),
    /// element : (page, indice dans la liste de la page)
    Item(usize, usize),
    /// calque : (page, position de l'arriere-plan au premier plan)
    Layer(usize, usize),
}

impl DragRow {
    fn page(self) -> usize { match self { DragRow::Page(p) | DragRow::Item(p, _) | DragRow::Layer(p, _) => p } }
}

/// Changement demande depuis l'arborescence (`p` : page concernee).
enum LayerOp {
    Add,
    Remove(usize, u32, bool),
    Hidden(usize, u32),
    Locked(usize, u32),
    Rename(usize, u32, String),
    MoveItem { p: usize, from: usize, before: usize, layer: u32 },
    MoveLayer { p: usize, from: usize, to: usize },
    PageRename(usize, String),
    PageDelete(usize),
    PageMove { from: usize, to: usize },
    /// element ou calque (`DragRow`) envoye vers une autre page ; `copy` : copie
    Transfer { what: DragRow, to: usize, copy: bool },
}

/// Bouton d'alignement dessine (les glyphes fleches/barres ne sont pas dans la police par defaut) : un trait de reference et deux barres.
pub(crate) fn align_button(ui: &mut egui::Ui, a: ItemAlign, tip: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
    let vis = *ui.style().interact(&resp);
    let p = ui.painter();
    p.rect(rect, 3.0, vis.bg_fill, vis.bg_stroke);
    let col = vis.fg_stroke.color;
    let r = rect.shrink(6.0);
    let (long, short, th) = (r.width(), r.width() * 0.55, 4.0_f32);
    let line = Stroke::new(1.5_f32, col);
    match a {
        ItemAlign::Left | ItemAlign::CenterH | ItemAlign::Right => {
            let ex = match a { ItemAlign::Left => r.left(), ItemAlign::Right => r.right(), _ => r.center().x };
            p.line_segment([pos2(ex, r.top() - 1.0), pos2(ex, r.bottom() + 1.0)], line);
            for (y, len) in [(r.top() + 1.0, long * 0.9), (r.bottom() - 1.0 - th, short)] {
                let x0 = match a { ItemAlign::Left => r.left(), ItemAlign::Right => r.right() - len, _ => ex - len / 2.0 };
                p.rect_filled(Rect::from_min_size(pos2(x0, y), vec2(len, th)), 0.0, col);
            }
        }
        _ => {
            let ey = match a { ItemAlign::Top => r.top(), ItemAlign::Bottom => r.bottom(), _ => r.center().y };
            p.line_segment([pos2(r.left() - 1.0, ey), pos2(r.right() + 1.0, ey)], line);
            for (x, len) in [(r.left() + 1.0, long * 0.9), (r.right() - 1.0 - th, short)] {
                let y0 = match a { ItemAlign::Top => r.top(), ItemAlign::Bottom => r.bottom() - len, _ => ey - len / 2.0 };
                p.rect_filled(Rect::from_min_size(pos2(x, y0), vec2(th, len)), 0.0, col);
            }
        }
    }
    resp.on_hover_text(tip).clicked()
}

/// Couleur de chaque fleche de la telecommande (haut, bas, gauche, droite) : nom dans le panneau et lien sur l'apercu.
const NAV_COLORS: [Color32; 4] = [Color32::from_rgb(255, 170, 60), Color32::from_rgb(90, 160, 255), Color32::from_rgb(110, 220, 120), Color32::from_rgb(235, 100, 210)];

/// Texte depose dans le presse-papiers systeme a la copie de widgets (le contenu reel reste dans l'application).
const CLIP_MARK: &str = "bdauthor:widgets";

fn mmss(t: f64) -> String {
    let s = t.max(0.0);
    let whole = s.floor() as i64;
    let tenth = ((s - whole as f64) * 10.0).round() as i64;
    if tenth == 0 || tenth == 10 { let w = s.round() as i64; format!("{}:{:02}", w / 60, w % 60) } else { format!("{}:{:02}.{tenth}", whole / 60, whole % 60) }
}

/// « m:ss », « h:mm:ss » ou des secondes (virgule ou point) -> secondes.
fn parse_mmss(s: &str) -> Option<f64> {
    let s = s.trim().replace(',', ".");
    let mut t = 0.0;
    for part in s.split(':') {
        t = t * 60.0 + part.trim().parse::<f64>().ok()?;
    }
    (t >= 0.0).then_some(t)
}

fn kind_color(k: &Kind) -> Color32 {
    match k {
        Kind::Slot { .. } => Color32::from_rgb(80, 160, 255),
        Kind::Nav { .. } => Color32::from_rgb(90, 220, 120),
        Kind::Text { .. } => Color32::from_rgb(255, 210, 60),
        Kind::Image { .. } => Color32::from_rgb(210, 120, 255),
        Kind::Shape { .. } => Color32::from_rgb(255, 150, 90),
    }
}

fn kind_name(k: &Kind) -> &'static str {
    match k {
        Kind::Slot { .. } => tr("Thumbnail"),
        Kind::Nav { .. } => tr("Navigation button"),
        Kind::Text { link: None, .. } => tr("Text"),
        Kind::Text { .. } => tr("Clickable text"),
        Kind::Image { frame: Some(_), link: None, .. } => tr("Video image"),
        Kind::Image { frame: Some(_), .. } => tr("Clickable video image"),
        Kind::Image { link: None, .. } => tr("Image"),
        Kind::Image { .. } => tr("Clickable image"),
        Kind::Shape { shape, .. } => shape.label(),
    }
}

/// Case « cliquable » et choix de la destination d'un texte ou d'une image.
fn link_ui(ui: &mut egui::Ui, link: &mut Option<Target>, targets: &[(Target, String)], changed: &mut bool) {
    let mut on = link.is_some();
    if ui.checkbox(&mut on, tr("Clickable (becomes a menu button)")).changed() {
        // par defaut : la premiere page (pas un reglage de sous-titres ou d'audio)
        *link = if on { targets.iter().find(|t| !t.0.is_setting()).or(targets.first()).map(|t| t.0) } else { None };
        *changed = true;
    }
    if link.is_some() {
        destination_combo(ui, link, targets, changed);
        crate::help(ui, tr("Selected with the remote control, the element is surrounded by a blue frame."));
    }
}

/// Liste des destinations possibles : pages du menu puis videos a lire.
fn destination_combo(ui: &mut egui::Ui, target: &mut Option<Target>, targets: &[(Target, String)], changed: &mut bool) {
    let shown = target.and_then(|t| targets.iter().find(|(x, _)| *x == t.without_exit()).map(|(_, l)| l.clone())).unwrap_or_else(|| tr("(destination not found: to choose)").to_string());
    egui::ComboBox::from_label(tr("Destination")).selected_text(shown).show_ui(ui, |ui| {
        for (t, label) in targets {
            // meme reglage deja choisi : sa page de sortie est gardee
            if ui.selectable_label(target.map(Target::without_exit) == Some(*t), label).clicked() && target.map(Target::without_exit) != Some(*t) { *target = Some(*t); *changed = true; }
        }
    });
}

/// Etat de l'editeur de menus : page affichee, selection, gestes, vue et apercu.
pub(crate) struct EditorUi {
    pub(crate) cur: Option<PageRef>,
    /// menu montre dans l'editeur : principal, pop-up commun, ou pop-up d'une video
    pub(crate) menu: bdauthor_core::editor::MenuId,
    /// video sur laquelle l'apercu du menu pop-up est pose
    pub(crate) popup_preview: usize,
    pub(crate) history: History<bdauthor_core::design::Designs>,
    pub(crate) last_preview: std::time::Instant,
    /// duree du dernier rendu d'apercu (ms)
    pub(crate) render_ms: f32,
    /// element montre selectionne dans l'apercu courant
    pub(crate) preview_sel: Option<usize>,
    /// etat « active » montre dans l'apercu courant
    pub(crate) preview_act: bool,
    /// image du halo anime montree dans l'apercu (simulation)
    pub(crate) preview_pulse: usize,
    /// pas des animations de l'etat normal montre dans l'apercu (+ 1 ; 0 : images fixes)
    pub(crate) preview_nstep: usize,
    /// apercu de l'animation personnalisee de l'element selectionne (hors simulation)
    pub(crate) anim_preview: bool,
    /// depart de l'animation de l'apercu : (element selectionne, apercu actif, simulation) et instant ; relancee a chaque nouvelle selection
    pub(crate) anim_key: (Option<usize>, bool, bool, bool),
    pub(crate) anim_t0: std::time::Instant,
    /// simulation de la telecommande en cours
    pub(crate) sim: Option<crate::sim_ui::Sim>,
    pub(crate) sel_item: Option<usize>,
    /// autres elements selectionnes avec `sel_item` (Maj+clic) : deplaces et alignes ensemble
    pub(crate) extra_sel: Vec<usize>,
    /// presse-papiers des widgets (copier / couper / coller, y compris d'une page a l'autre)
    pub(crate) clipboard: Vec<bdauthor_core::design::Item>,
    pub(crate) clip_from: Option<PageRef>,
    /// le presse-papiers vient d'un « couper » : les widgets collés gardent leur nom
    pub(crate) clip_cut: bool,
    /// vue de l'apercu : zoom (1 = page entiere), decalage en pixels, page a laquelle elle se rapporte, deplacement en cours
    pub(crate) view_zoom: f32,
    pub(crate) view_pan: egui::Vec2,
    pub(crate) view_page: Option<PageRef>,
    pub(crate) view_panning: bool,
    pub(crate) paste_n: i32,
    /// rectangle de selection en cours (depart sur le plan, selection de depart si Maj)
    pub(crate) marquee: Option<((f32, f32), Vec<usize>)>,
    /// calque ou vont les nouveaux elements (identifiant ; 0 : celui de l'element selectionne, sinon le premier plan)
    pub(crate) active_layer: u32,
    /// calque en cours de renommage : (page, identifiant, nom saisi)
    pub(crate) layer_edit: Option<(usize, u32, String)>,
    /// pages depliees (true) ou repliees (false) dans l'arborescence ; absente : repliee
    pub(crate) tree_pages: HashMap<usize, bool>,
    /// calques replies : (page, identifiant)
    pub(crate) tree_layers_closed: HashSet<(usize, u32)>,
    /// page en cours de renommage : (indice, nom saisi)
    pub(crate) page_edit: Option<(usize, String)>,
    pub(crate) drag: Option<DragState>,
    pub(crate) snap: bool,
    /// pas de l'aimantation a la grille, en pixels
    pub(crate) snap_px: i32,
    /// aimantation aux bords et centres de l'ecran et des autres elements (Alt : desactivee le temps du geste)
    pub(crate) guide_snap: bool,
    pub(crate) edit_gen: u64,
    pub(crate) preview_gen: u64,
    pub(crate) preview_tex: Option<egui::TextureHandle>,
    pub(crate) base_cache: Option<(PathBuf, RgbaImage)>,
}

impl Default for EditorUi {
    fn default() -> Self {
        EditorUi {
            cur: None,
            menu: bdauthor_core::editor::MenuId::Main,
            popup_preview: 0,
            history: History::default(),
            last_preview: std::time::Instant::now(),
            render_ms: 0.0,
            preview_sel: None,
            preview_act: false,
            preview_pulse: 0,
            preview_nstep: 0,
            anim_preview: false,
            anim_key: (None, false, false, false),
            anim_t0: std::time::Instant::now(),
            sim: None,
            sel_item: None,
            extra_sel: Vec::new(),
            clipboard: Vec::new(),
            clip_from: None,
            clip_cut: false,
            view_zoom: 1.0,
            view_pan: egui::Vec2::ZERO,
            view_page: None,
            view_panning: false,
            paste_n: 0,
            marquee: None,
            active_layer: 0,
            layer_edit: None,
            tree_pages: HashMap::new(),
            tree_layers_closed: HashSet::new(),
            page_edit: None,
            drag: None,
            snap: true,
            snap_px: 10,
            guide_snap: true,
            edit_gen: 1,
            preview_gen: 0,
            preview_tex: None,
            base_cache: None,
        }
    }
}

impl App {
    /// Pages affichees dans l'editeur : celles du menu en cours d'edition.
    pub(crate) fn pages(&self) -> Vec<PageInfo> { bdauthor_core::editor::list_menu_pages(&self.model, self.ed.menu) }

    /// Video sur laquelle l'apercu du pop-up est pose : celle du pop-up personnalise, sinon celle choisie dans les reglages.
    pub(crate) fn popup_video(&self) -> Option<usize> {
        let last = self.model.videos.len().checked_sub(1)?;
        Some(match self.ed.menu { MenuId::PopupOf(v) => v, _ => self.ed.popup_preview }.min(last))
    }

    /// Change le menu edite : menu principal, modele commun du pop-up, ou pop-up d'une video.
    pub(crate) fn set_menu(&mut self, menu: MenuId) {
        if self.ed.menu == menu { return; }
        self.ed.menu = menu;
        self.ed.cur = None;
        self.ed.sel_item = None;
        self.ed.extra_sel.clear();
        self.ed.drag = None;
        self.ed.sim = None;
        self.ed.tree_pages.clear();
        self.ed.tree_layers_closed.clear();
        self.ed.edit_gen += 1;
    }

    /// Choix du pop-up edite (modele commun, ou celui d'une video), et creation ou abandon d'un pop-up personnalise.
    fn popup_model_ui(&mut self, ui: &mut egui::Ui) {
        let label = |s: &Self, v: usize| trf!("Video {}. {}", v + 1, video_title(&s.model, v));
        let n = self.model.videos.len();
        let custom: Vec<usize> = self.model.designs.popup_custom.keys().copied().filter(|v| *v < n).collect();
        let name = |s: &Self, m: MenuId| match m { MenuId::PopupOf(v) if v < n => label(s, v), _ => tr("Common to the videos").to_string() };
        let mut go = self.ed.menu;
        egui::ComboBox::from_label(tr("Model")).selected_text(name(self, self.ed.menu)).show_ui(ui, |ui| {
            for m in std::iter::once(MenuId::Popup).chain(custom.iter().map(|v| MenuId::PopupOf(*v))) {
                ui.selectable_value(&mut go, m, name(self, m));
            }
        });
        if go != self.ed.menu { self.set_menu(go); }
        ui.horizontal_wrapped(|ui| {
            let others: Vec<usize> = (0..n).filter(|v| !custom.contains(v)).collect();
            if !others.is_empty() {
                let mut pick = None;
                ui.menu_button(tr("Customize for a video…"), |ui| {
                    for v in others {
                        if ui.button(label(self, v)).clicked() { pick = Some(v); ui.close_menu(); }
                    }
                }).response.on_hover_text(tr("Gives a video its own pop-up menu, starting from a copy of the common model"));
                if let Some(v) = pick {
                    bdauthor_core::editor::customize_popup(&mut self.model.designs, v);
                    self.set_menu(MenuId::PopupOf(v));
                    self.bump();
                }
            }
            if let MenuId::PopupOf(v) = self.ed.menu {
                if ui.button(tr("Back to the common model")).on_hover_text(tr("Deletes the pop-up menu of this video, which uses the common model again (Ctrl+Z to undo)")).clicked() {
                    self.model.designs.popup_custom.remove(&v);
                    self.set_menu(MenuId::Popup);
                    self.bump();
                }
            }
        });
    }

    /// Reglages du menu pop-up edite (modele commun ou pop-up d'une video) et, pour le modele commun, video montree dans l'apercu.
    fn popup_settings_ui(&mut self, ui: &mut egui::Ui, info: &PageInfo) {
        use bdauthor_core::design::PopupReturn;
        let n = self.model.videos.len();
        let mut changed = false;
        crate::help(ui, tr("Shown over the video being played with the remote's POP UP MENU key; the video keeps playing underneath. Chapter thumbnails show the chapters of the video being played."));
        let common = self.ed.menu == MenuId::Popup;
        let labels: Vec<String> = (0..n).map(|v| trf!("Video {}. {}", v + 1, video_title(&self.model, v))).collect();
        if let MenuId::PopupOf(v) = self.ed.menu {
            if let Some(l) = labels.get(v) { ui.label(trf!("Only for: {}", l)); }
        } else if n > 0 {
            let cur = self.ed.popup_preview.min(n - 1);
            egui::ComboBox::from_label(tr("Preview with")).selected_text(labels[cur].clone()).show_ui(ui, |ui| {
                for (v, l) in labels.iter().enumerate() {
                    if ui.selectable_label(cur == v, l).clicked() && cur != v { self.ed.popup_preview = v; self.ed.edit_gen += 1; }
                }
            });
        }
        let first_page = info.page == 0;
        let custom: Vec<usize> = self.model.designs.popup_custom.keys().copied().collect();
        let Some(p) = bdauthor_core::editor::popup_mut(&mut self.model.designs, self.ed.menu) else { return };
        ui.separator();
        ui.strong(tr("Pop-up menu"));
        let mut auto = p.timeout_s.is_some();
        if ui.checkbox(&mut auto, tr("Close automatically if nothing is pressed")).changed() {
            p.timeout_s = if auto { Some(20) } else { None };
            changed = true;
        }
        if let Some(t) = p.timeout_s.as_mut() {
            ui.horizontal(|ui| {
                ui.label(tr("after"));
                changed |= ui.add(egui::DragValue::new(t).range(5..=600).suffix(" s")).changed();
            });
        }
        egui::ComboBox::from_label(tr("“Main menu” button leads to")).selected_text(p.menu_return.label()).show_ui(ui, |ui| {
            for r in [PopupReturn::Home, PopupReturn::Origin] {
                if ui.selectable_label(p.menu_return == r, r.label()).clicked() && p.menu_return != r { p.menu_return = r; changed = true; }
            }
        });
        if common {
            ui.label(tr("Videos with this pop-up menu:"));
            for (v, l) in labels.iter().enumerate() {
                // une video au pop-up personnalise n'utilise pas ce modele
                if custom.contains(&v) {
                    ui.add_enabled(false, egui::Checkbox::new(&mut false, trf!("{} (customized)", l)));
                    continue;
                }
                let mut on = !p.excluded.contains(&v);
                if ui.checkbox(&mut on, l).changed() {
                    if on { p.excluded.retain(|x| *x != v); } else { p.excluded.push(v); p.excluded.sort_unstable(); }
                    changed = true;
                }
            }
        }
        crate::help(ui, tr("“Play all” has no pop-up menu, nor a video whose size differs from the menu's."));
        // cadence des animations : celle de la premiere page vaut pour tout le pop-up (un seul menu sur le disque)
        if first_page {
            if let Some(d) = p.pages.first_mut() {
                ui.separator();
                ui.strong(tr("Button animations"));
                let def = bdauthor_core::design::DEFAULT_ANIM_FPS;
                let cur = if d.anim_fps == 0 { def } else { d.anim_fps };
                egui::ComboBox::from_label(tr("frames per second")).selected_text(cur.to_string()).show_ui(ui, |ui| {
                    for f in [4, 6, 8, 12, 25] {
                        if ui.selectable_label(cur == f, f.to_string()).clicked() && cur != f { d.anim_fps = if f == def { 0 } else { f }; changed = true; }
                    }
                });
            }
        }
        if changed { self.bump(); }
    }

    /// Destinations d'un bouton « Aller a » ou d'un element cliquable : (cible, libelle) ; les pages, puis les videos a lire.
    fn page_targets(&self) -> Vec<(Target, String)> {
        let popup = self.ed.menu.is_popup();
        let mut out: Vec<(Target, String)> = self.pages().into_iter().map(|p| (Target::Main(p.page), if popup { trf!("Pop-up page: {}", p.label(&self.model)) } else { trf!("Page: {}", p.label(&self.model)) })).collect();
        for v in 0..self.model.videos.len() {
            out.push((Target::Video(v), trf!("Play video {}. {}", v + 1, video_title(&self.model, v))));
        }
        // reglages sans navigation : les sous-titres, puis une entree par langue audio (jamais les deux a la fois)
        let mut stay = vec![(Target::Stay(None), tr("Set subtitles").to_string())];
        for l in &self.model.languages {
            stay.push((Target::Audio(l.id, None), trf!("Set audio language: {}", l.name)));
        }
        out.splice(0..0, stay);
        out
    }

    fn current_info(&self) -> Option<PageInfo> {
        let pages = self.pages();
        self.ed.cur.and_then(|c| pages.iter().find(|p| p.r == c).cloned()).or_else(|| pages.first().cloned())
    }

    /// Taille reelle des menus d'apres le projet (personnalisee, 1920x1080 ou celle de la premiere video).
    fn effective_menu_plane(&self) -> (u32, u32) {
        if let Some(c) = self.model.menu_custom { c } else if self.model.menu_1080 { (1920, 1080) } else { self.menu_plane() }
    }

    /// Taille du menu sans l'option 1080 : celle de la premiere video une fois encodee (1080 si sa hauteur depasse 800, sinon 720).
    fn menu_plane(&self) -> (u32, u32) {
        let first = self.model.videos.first().map(|v| v.file.clone()).unwrap_or_default();
        // meme regle que ffmpeg::pick_target : 1080 seulement pour une source haute definition a 25 i/s au plus
        match self.media.video_sizes.get(&first) {
            Some(&(h, fps)) if h > 800 && fps < 26.0 => (1920, 1080),
            Some(_) => (1280, 720),
            None => (1920, 1080),
        }
    }

    pub(crate) fn base_dir(&self) -> PathBuf {
        self.path.as_ref().and_then(|p| p.parent()).map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."))
    }

    pub(crate) fn bump(&mut self) {
        self.ed.edit_gen += 1;
        self.dirty = true;
    }

    /// Demande au thread de travail la duree des videos du projet (une seule fois par fichier).
    pub(crate) fn request_durations(&mut self) {
        let base = self.base_dir();
        for v in &self.model.videos {
            if !self.media.durations.contains_key(&v.file) && self.media.requested.insert(format!("P|{}", v.file)) {
                if let Some(w) = &self.media.worker {
                    let _ = w.tx.send(Job::Probe { key: v.file.clone(), path: abs_path(&base, &v.file) });
                }
            }
        }
    }

    /// Demande au thread de travail la duree des videos et les miniatures utiles a la page affichee.
    pub(crate) fn request_media(&mut self, info: &PageInfo) {
        let base = self.base_dir();
        self.request_durations();
        // video de fond anime : sa duree puis une image
        let bgv = self.page_visual(info).1.unwrap_or_default();
        if !bgv.is_empty() && !self.media.durations.contains_key(&bgv) && self.media.requested.insert(format!("P|{bgv}")) {
            if let Some(w) = &self.media.worker {
                let _ = w.tx.send(Job::Probe { key: bgv.clone(), path: abs_path(&base, &bgv) });
            }
        }
        let mut sources = self.slot_sources(info);
        for (file, at) in self.frame_sources(info) {
            let ms = (at * 1000.0).round() as i64;
            if !self.media.frames.contains_key(&(file.clone(), ms)) && self.media.requested.insert(format!("F|{file}|{ms}")) {
                if let Some(w) = &self.media.worker {
                    let _ = w.tx.send(Job::Frame { key: file.clone(), path: abs_path(&base, &file), at });
                }
            }
        }
        if let Some(&d) = self.media.durations.get(&bgv) {
            sources.push((bgv.clone(), (d / 2.0).min(1.0)));
        }
        for (file, at) in sources {
            let Some(&dur) = self.media.durations.get(&file) else { continue };
            let ms = (at * 1000.0).round() as i64;
            if !self.media.thumbs.contains_key(&(file.clone(), ms)) && self.media.requested.insert(format!("T|{file}|{ms}")) {
                if let Some(w) = &self.media.worker {
                    let _ = w.tx.send(Job::Thumb { key: file.clone(), path: abs_path(&base, &file), at, duration: dur });
                }
            }
        }
    }

    /// Ce que montre chaque vignette de la page, dans l'ordre de la liste.
    fn slot_plan(&self, info: &PageInfo) -> Vec<SlotShow> {
        let Some(d) = info.design(&self.model.designs) else { return vec![] };
        let n = self.model.videos.len();
        if info.menu.is_popup() {
            // menu pop-up : la video d'apercu, au debut ou au chapitre de ce rang
            let Some(v) = self.popup_video() else { return d.items.iter().filter(|it| matches!(it.kind, Kind::Slot { .. })).map(|_| SlotShow::Missing).collect() };
            let ve = &self.model.videos[v];
            let chapters = ve.chapter_list(self.media.durations.get(&ve.file).copied());
            return d.items.iter().filter_map(|it| {
                let Kind::Slot { chapter, label, .. } = &it.kind else { return None };
                Some(match chapter {
                    None => SlotShow::Video(v, None, if label.is_empty() { video_title(&self.model, v) } else { label.clone() }),
                    Some(r) => match chapters.get((*r as usize).wrapping_sub(1)) {
                        Some((t, name)) => SlotShow::Video(v, Some(*t), if label.is_empty() { name.clone() } else { label.clone() }),
                        None => SlotShow::Note(trf!("(no chapter {} in this video)", r)),
                    },
                })
            }).collect();
        }
        d.items.iter().filter_map(|it| {
            let Kind::Slot { start, label, thumb_at, .. } = &it.kind else { return None };
            Some(match it.fixed_video() {
                Some(v) if v < n => {
                    let label = if !label.is_empty() { label.clone() } else if let Some(t) = start { mmss(*t) } else { String::new() };
                    SlotShow::Video(v, thumb_at.or(*start), label)
                }
                _ => SlotShow::Missing,
            })
        }).collect()
    }

    fn video_thumb(&self, i: usize) -> (String, f64) {
        let v = &self.model.videos[i];
        let at = v.thumb_s.unwrap_or_else(|| self.media.durations.get(&v.file).map_or(0.0, |d| (d * 0.25).min(1.0)));
        (v.file.clone(), at)
    }

    /// Duree d'un fichier (video ou, si `audio`, son seul) une fois sondee ; demande le sondage sinon.
    pub(crate) fn media_duration(&mut self, file: &str, audio: bool) -> Option<f64> {
        if file.is_empty() { return None; }
        if let Some(&d) = self.media.durations.get(file) { return Some(d); }
        if self.media.requested.insert(format!("P|{file}")) {
            let path = abs_path(&self.base_dir(), file);
            if let Some(w) = &self.media.worker {
                let key = file.to_string();
                let _ = w.tx.send(if audio { Job::ProbeAudio { key, path } } else { Job::Probe { key, path } });
            }
        }
        None
    }

    /// Duree et place estimee d'un fond anime (`video`) ou sonore (`music` sur image fixe).
    pub(crate) fn bg_note(&mut self, video: &str, music: &str) -> Option<String> {
        let fmt = |d: f64| { let s = d.round() as i64; if s >= 60 { trf!("{} min {} s", s / 60, format!("{:02}", s % 60)) } else { trf!("{} s", s) } };
        if !video.is_empty() {
            let d = self.media_duration(video, false)?;
            let per_min = if self.effective_menu_plane().1 >= 1080 { 60.0 } else { 30.0 };
            return Some(trf!("Duration {} (played in full, looped) · about {} MB on the disc for each page that uses this background (estimate)", fmt(d), format!("{:.0}", d / 60.0 * per_min)));
        }
        if !music.is_empty() {
            let d = self.media_duration(music, true)?;
            return Some(trf!("The background will last {} (the whole music) · about {} MB per page that uses it (estimate)", fmt(d), format!("{:.0}", (d / 60.0 * 2.5).max(1.0))));
        }
        None
    }

    /// Fond visible sur une page : (image, video), d'apres le fond propre a la page ou celui du projet.
    pub(crate) fn page_visual(&self, info: &PageInfo) -> (Option<String>, Option<String>) {
        use bdauthor_core::design::PageVisual;
        let nz = |s: &String| (!s.is_empty()).then(|| s.clone());
        // menu pop-up : pas de fond, il se pose sur la video en cours (celle choisie pour l'apercu)
        if info.menu.is_popup() {
            return (None, self.popup_video().map(|v| self.model.videos[v].file.clone()));
        }
        match info.design(&self.model.designs).map(|d| &d.bg.visual) {
            Some(PageVisual::Image(f)) => (Some(f.clone()), None),
            Some(PageVisual::Video(f, _)) => (None, Some(f.clone())),
            _ => (nz(&self.model.bg), nz(&self.model.bg_video)),
        }
    }

    /// Image (1 s) d'une video de fond pour l'apercu, si elle est deja extraite.
    fn video_frame(&self, f: &String) -> Option<std::sync::Arc<RgbaImage>> {
        let d = *self.media.durations.get(f)?;
        let ms = ((d / 2.0).min(1.0) * 1000.0).round() as i64;
        self.media.thumbs.get(&(f.clone(), ms)).cloned()
    }

    /// Images de video (widget « Image de la video ») de la page : (fichier, instant).
    fn frame_sources(&self, info: &PageInfo) -> Vec<(String, f64)> {
        let Some(d) = info.design(&self.model.designs) else { return vec![] };
        d.items.iter().filter_map(|it| match it.kind {
            Kind::Image { frame: Some(bdauthor_core::design::VideoFrame { video: Some(v), at, .. }), .. } => self.model.videos.get(v).map(|x| (x.file.clone(), at)),
            _ => None,
        }).collect()
    }

    /// Miniatures utiles a la page : (fichier, instant).
    fn slot_sources(&self, info: &PageInfo) -> Vec<(String, f64)> {
        self.slot_plan(info).into_iter().filter_map(|s| match s {
            SlotShow::Video(v, at, _) => { let (f, a) = self.video_thumb(v); Some((f, at.unwrap_or(a))) }
            SlotShow::Missing | SlotShow::Note(_) => None,
        }).collect()
    }

    /// Contenu de chaque vignette pour l'apercu, dans l'ordre de la liste.
    fn preview_slots(&self, info: &PageInfo) -> Vec<PreviewSlot> {
        self.slot_plan(info).into_iter().map(|s| {
            let (label, src) = match s {
                SlotShow::Video(v, at, label) => {
                    let (f, a) = self.video_thumb(v);
                    (if label.is_empty() { video_title(&self.model, v) } else { label }, Some((f, at.unwrap_or(a))))
                }
                SlotShow::Missing => (tr("(choose a video)").to_string(), None),
                SlotShow::Note(t) => (t, None),
            };
            let (file, at) = src.unwrap_or((String::new(), 0.0));
            let ms = (at * 1000.0).round() as i64;
            let thumb = self.media.thumbs.get(&(file.clone(), ms)).cloned();
            let key = if thumb.is_some() {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                (&file, ms).hash(&mut h);
                h.finish()
            } else { 0 };
            PreviewSlot { label, thumb, key }
        }).collect()
    }

    fn refresh_preview(&mut self, ctx: &egui::Context, info: &PageInfo) {
        let base_dir = self.base_dir();
        let slots = self.preview_slots(info);
        // les PreviewSlot sont dans l'ordre des vignettes de la page
        let Some(mut design) = info.design(&self.model.designs).cloned() else { return };
        // images de video : la miniature extraite, ecrite une fois en PNG temporaire, remplace l'element pour l'apercu
        for it in &mut design.items {
            let Kind::Image { path, frame, .. } = &mut it.kind else { continue };
            let Some(f) = *frame else { continue };
            *frame = None;
            path.clear();
            let Some(file) = f.video.and_then(|v| self.model.videos.get(v)).map(|v| v.file.clone()) else { continue };
            let ms = (f.at * 1000.0).round() as i64;
            let Some(img) = self.media.frames.get(&(file.clone(), ms)) else { continue };
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            let crop = f.crop.map(|c| c.map(|v| (v * 1e4).round() as i64));
            (&file, ms, crop, std::process::id()).hash(&mut h);
            let png = std::env::temp_dir().join(format!("bdauthor_image_video_{:016x}.png", h.finish()));
            if !png.is_file() {
                let (cx, cy, cw, ch) = f.crop_px(img.width, img.height);
                let part = bdauthor_core::cover::crop(img, cx as i32, cy as i32, cw as i32, ch as i32);
                let _ = std::fs::write(&png, bdauthor_core::png::write_png(&part));
            }
            *path = png.to_string_lossy().into_owned();
        }
        // calques masques (hors simulation) : leurs elements et vignettes sont retires de l'apercu
        let mut slots = slots;
        let mut sel_shift: Option<usize> = self.ed.sel_item;
        if self.ed.sim.is_none() && design.layers.iter().any(|l| l.hidden) {
            let hidden: Vec<bool> = (0..design.items.len()).map(|i| design.item_hidden(i)).collect();
            let mut slot_k = 0;
            let mut kept_slots = Vec::new();
            for (i, it) in design.items.iter().enumerate() {
                if matches!(it.kind, Kind::Slot { .. }) {
                    if !hidden[i] { if let Some(sl) = slots.get(slot_k) { kept_slots.push(sl.clone()); } }
                    slot_k += 1;
                }
            }
            slots = kept_slots;
            sel_shift = sel_shift.filter(|&s| !hidden.get(s).copied().unwrap_or(true)).map(|s| (0..s).filter(|&j| !hidden[j]).count());
            let mut k = 0;
            design.items.retain(|_| { let keep = !hidden[k]; k += 1; keep });
        }
        let Ok(renderer) = &self.renderer else { return };
        let (vis_image, vis_video) = self.page_visual(info);
        let bg_frame = vis_video.as_ref().and_then(|v| self.video_frame(v));
        let base = if let Some(f) = bg_frame {
            Some(cover_resize(&f, PREVIEW.0, PREVIEW.1))
        } else if vis_video.is_some() || vis_image.is_none() {
            None
        } else {
            let path = abs_path(&base_dir, vis_image.as_deref().unwrap_or(""));
            if self.ed.base_cache.as_ref().map_or(true, |(p, _)| *p != path) {
                self.ed.base_cache = renderer.cached_image(&path).ok().map(|im| (path.clone(), cover_resize(&im, PREVIEW.0, PREVIEW.1)));
            }
            self.ed.base_cache.as_ref().map(|(_, i)| i.clone())
        };
        let sel = if info.design(&self.model.designs).is_some() || self.ed.sim.is_some() { sel_shift } else { None };
        // image courante de l'animation du bouton selectionne
        if self.ed.preview_pulse > 0 {
            let i = self.ed.preview_pulse - 1;
            if let Some(it) = sel.and_then(|s| design.items.get_mut(s)) {
                if it.look.skin.anim_frames() > 0 && !matches!(it.kind, Kind::Slot { .. }) {
                    let f = it.look.skin.sel_frames[i % it.look.skin.sel_frames.len()].clone();
                    it.look.skin.selected = f;
                } else {
                    let st = it.look.style.clone().unwrap_or_else(|| self.model.designs.style.clone());
                    it.look.style = Some(st.pulse_style(i));
                }
            }
        }
        // etat normal anime des autres elements : image courante
        if self.ed.preview_nstep > 0 {
            let k = self.ed.preview_nstep - 1;
            for (idx, it) in design.items.iter_mut().enumerate() {
                if Some(idx) == sel || matches!(it.kind, Kind::Slot { .. }) { continue; }
                let sk = &mut it.look.skin;
                let n = sk.normal_frames.len();
                if n >= 2 {
                    let i = if sk.normal_once { k.min(n - 1) } else { k % n };
                    sk.normal = sk.normal_frames[i].clone();
                    sk.normal_frames.clear();
                }
            }
        }
        let act = self.sim_pressed();
        let img = renderer.render_page_preview(&design, info.page, info.pages, &slots, base.as_ref(), PREVIEW, &base_dir, &self.model.designs.style, sel, act);
        self.ed.preview_sel = self.ed.sel_item;
        self.ed.preview_act = act;
        let ci = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.data);
        match &mut self.ed.preview_tex {
            Some(t) => t.set(ci, egui::TextureOptions::LINEAR),
            None => self.ed.preview_tex = Some(ctx.load_texture("apercu", ci, egui::TextureOptions::LINEAR)),
        }
    }

    // ------------------------------------------------------------------ pages de depart
    /// Cree les pages de depart (grille des videos, pages de chapitres) d'un projet qui n'a encore aucune page, une fois connues les
    /// durees utiles (chapitres automatiques). `false` tant que ce n'est pas possible.
    pub(crate) fn create_starter_pages(&mut self) -> bool {
        let waiting: Vec<String> = self.model.videos.iter().filter(|v| v.chapters.is_empty() && v.auto_s.is_some()).map(|v| v.file.clone()).collect();
        for f in &waiting { let _ = self.media_duration(f, false); }
        match bdauthor_core::editor::ensure_pages(&mut self.model, &self.media.durations) {
            Ok(true) => {
                self.ed.history.reset(&self.model.designs);
                self.ed.cur = None;
                self.ed.sel_item = None;
                self.dirty = true;
                self.ed.edit_gen += 1;
                self.notice = trf!("Starter pages created: {} page(s), all editable.", self.model.designs.free.len());
                true
            }
            _ => false,
        }
    }

    pub(crate) fn relative(&self, f: &std::path::Path) -> String {
        let base = self.base_dir();
        let s = match (std::fs::canonicalize(f), std::fs::canonicalize(&base)) {
            (Ok(a), Ok(b)) => a.strip_prefix(&b).map(|r| r.to_path_buf()).unwrap_or_else(|_| f.to_path_buf()),
            _ => f.to_path_buf(),
        };
        s.to_string_lossy().replace('\\', "/")
    }

    /// Calque des nouveaux elements : le calque actif s'il existe sur la page, sinon celui de l'element selectionne, sinon le
    /// premier plan.
    fn target_layer(&self, info: &PageInfo) -> u32 {
        let Some(d) = info.design(&self.model.designs) else { return 0 };
        if d.layers.iter().any(|l| l.id == self.ed.active_layer) { return self.ed.active_layer; }
        if let Some(it) = self.ed.sel_item.and_then(|s| d.items.get(s)) { if d.layers.iter().any(|l| l.id == it.layer) { return it.layer; } }
        d.layers.last().map_or(0, |l| l.id)
    }

    // ------------------------------------------------------------------ annuler / refaire
    /// Enregistre les changements de l'image precedente et traite Ctrl+Z / Ctrl+Y.
    pub(crate) fn history_step(&mut self, ctx: &egui::Context) {
        if self.ed.drag.is_none() {
            let ms = self.t0.elapsed().as_millis() as u64;
            self.ed.history.observe(&self.model.designs, ms);
        }
        if self.mode != crate::Mode::MiseEnPage || self.running() || self.ed.drag.is_some() || ctx.wants_keyboard_input() {
            return;
        }
        match crate::shortcuts::undo_redo(ctx) {
            Some(true) => self.redo_action(),
            Some(false) => self.undo_action(),
            None => {}
        }
        let (copy, cut, paste) = crate::shortcuts::clipboard(ctx, CLIP_MARK);
        if copy || cut {
            self.copy_selection(cut);
            // egui-winit ne transmet « coller » que si le presse-papiers systeme contient du texte : on y depose un marqueur
            if !self.ed.clipboard.is_empty() { ctx.copy_text(CLIP_MARK.to_string()); }
        }
        if paste { self.paste_clipboard(); }
    }

    /// Copie (ou coupe) les widgets selectionnes dans le presse-papiers de l'application.
    fn copy_selection(&mut self, cut: bool) {
        let Some(info) = self.current_info() else { return };
        let mut idx: Vec<usize> = self.ed.extra_sel.clone();
        idx.extend(self.ed.sel_item);
        idx.sort_unstable();
        idx.dedup();
        let Some(d) = info.design_mut(&mut self.model.designs) else { return };
        idx.retain(|&i| i < d.items.len() && !d.item_hidden(i) && !d.item_locked(i));
        if idx.is_empty() { return; }
        self.ed.clipboard = idx.iter().map(|&i| d.items[i].clone()).collect();
        self.ed.clip_from = Some(info.r);
        self.ed.clip_cut = cut;
        self.ed.paste_n = 0;
        let n = idx.len();
        if cut {
            for &i in idx.iter().rev() { d.items.remove(i); }
            d.prune_nav();
            self.ed.sel_item = None;
            self.ed.extra_sel.clear();
            self.bump();
        }
        let (verb, pl) = (if cut { tr("cut") } else { tr("copied") }, if n > 1 { "s" } else { "" });
        self.notice = trf!("{0} widget{1} {2}.", n, pl, verb, pl);
    }

    /// Colle les widgets du presse-papiers dans la page affichee (decales si c'est la page d'origine).
    fn paste_clipboard(&mut self) {
        if self.ed.clipboard.is_empty() { return; }
        let Some(info) = self.current_info() else { return };
        let layer = self.target_layer(&info);
        self.ed.paste_n += 1;
        let off = if self.ed.clip_from == Some(info.r) { 30 * self.ed.paste_n } else { 0 };
        let items = self.ed.clipboard.clone();
        let Some(d) = info.design_mut(&mut self.model.designs) else { return };
        let mut added = Vec::new();
        // zone vide la plus proche pour l'ensemble des widgets colles ; a defaut, decalage progressif
        let (bx0, by0) = (items.iter().map(|i| i.x).min().unwrap_or(0), items.iter().map(|i| i.y).min().unwrap_or(0));
        let (bx1, by1) = (items.iter().map(|i| i.x + i.w).max().unwrap_or(0), items.iter().map(|i| i.y + i.h).max().unwrap_or(0));
        let rects: Vec<(i32, i32, i32, i32)> = d.items.iter().map(|i| (i.x, i.y, i.w, i.h)).collect();
        let spot = free_spot(&rects, (bx0, by0, bx1 - bx0, by1 - by0), 20);
        let (sdx, sdy) = spot.map_or((off, off), |(sx, sy)| (sx - bx0, sy - by0));
        for mut it in items {
            it.id = 0;
            it.nav = Default::default();
            // vignette passant d'un menu a l'autre : dans le pop-up, elle montre la video en cours et `chapter` est un rang ;
            // dans le menu principal, une video choisie et un identifiant de chapitre. Le lien de chapitre ne se transpose pas.
            if let Kind::Slot { video, start, chapter, link, .. } = &mut it.kind {
                if info.menu.is_popup() && video.is_some() { *video = None; *start = None; *chapter = None; *link = None; }
                if !info.menu.is_popup() && video.is_none() { *chapter = None; }
            }
            if !self.ed.clip_cut { it.name = copy_name(d, &it); }
            it.x = (it.x + sdx).clamp(0, (1920 - it.w).max(0));
            it.y = (it.y + sdy).clamp(0, (1080 - it.h).max(0));
            added.push(insert_item(d, it, layer));
        }
        // insert_item range chaque widget a la fin de son calque : les rangs precedents peuvent avoir bouge si le calque est le meme
        // (insertions successives en fin de calque : rangs croissants, aucun decalage des precedents)
        self.ed.sel_item = added.pop();
        self.ed.extra_sel = added;
        self.bump();
        self.notice = tr("Widgets pasted.").to_string();
    }

    pub(crate) fn undo_action(&mut self) {
        if self.ed.history.undo(&mut self.model.designs) {
            self.after_history();
        }
    }

    pub(crate) fn redo_action(&mut self) {
        if self.ed.history.redo(&mut self.model.designs) {
            self.after_history();
        }
    }

    fn after_history(&mut self) {
        // le pop-up personnalise edite n'existe plus (sa creation vient d'etre annulee) : retour au modele commun
        if !self.ed.menu.exists(&self.model.designs) { self.set_menu(MenuId::Popup); }
        // la selection (multiple comprise) est conservee tant que ses elements existent encore dans la page affichee
        let n = self.current_info().and_then(|info| info.design(&self.model.designs).map(|d| d.items.len())).unwrap_or(0);
        self.ed.sel_item = self.ed.sel_item.filter(|&s| s < n);
        self.ed.extra_sel.retain(|&e| e < n);
        if self.ed.sel_item.is_none() { self.ed.sel_item = self.ed.extra_sel.pop(); }
        self.ed.drag = None;
        self.ed.marquee = None;
        self.bump();
    }

    // ------------------------------------------------------------------ thread de travail
    pub(crate) fn poll_worker(&mut self) {
        let mut evs = Vec::new();
        if let Some(w) = &self.media.worker {
            while let Ok(e) = w.rx.try_recv() { evs.push(e); }
        }
        for e in evs {
            match e {
                Event::Duration(k, d, h, f) => { self.media.video_sizes.insert(k.clone(), (h, f)); self.media.durations.insert(k, d); self.ed.edit_gen += 1; }
                Event::Thumb(k, ms, im) => { self.media.thumbs.insert((k, ms), std::sync::Arc::new(im)); self.ed.edit_gen += 1; }
                Event::Frame(k, ms, im) => { self.media.frames.insert((k, ms), std::sync::Arc::new(im)); self.ed.edit_gen += 1; }
                Event::ProbeFailed(k, m) => { self.media.probe_failed.insert(k); self.notice = m; self.ed.edit_gen += 1; }
                Event::Error(m) => self.notice = m,
            }
        }
    }

    /// Onglet « Mise en page » : arborescence et inspecteur a gauche, apercu au centre.
    pub(crate) fn layout_screen(&mut self, ctx: &egui::Context, busy: bool) {
        // panneau de gauche : arborescence en haut, details de l'element selectionne en dessous (separation reglable)
        let h = ctx.screen_rect().height();
        egui::SidePanel::left("pages").resizable(true).default_width(400.0).show(ctx, |ui| {
            egui::TopBottomPanel::bottom("inspecteur").resizable(true).default_height(h * 0.45).min_height(120.0).show_inside(ui, |ui| {
                egui::ScrollArea::vertical().id_salt("defil_inspecteur").auto_shrink([false, false]).show(ui, |ui| {
                    ui.add_enabled_ui(!busy, |ui| self.inspector_ui(ui));
                });
            });
            self.page_list_ui(ui);
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_enabled_ui(!busy, |ui| self.layout_central(ui, ctx));
        });
    }
}
