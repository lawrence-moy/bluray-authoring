//! Editeur de chapitres d'une video : image a l'instant choisi (image par image), lecture, frise avec les vignettes
//! de la video et les reperes de chapitre, choix des images de vignette. Les modifications restent dans la fenetre jusqu'a
//! « Valider ».
use crate::i18n::{tr, trf};
use crate::timeline_ui::{Timeline, TimelineCfg};
use bdauthor_core::design::Kind;
use bdauthor_core::ffmpeg::{list_keyframes, Tools};
use bdauthor_core::framesrc::{probe_async, Fit, FrameLoader, VideoMeta};
use bdauthor_core::model::{ChapterEntry, ProjectModel};
use bdauthor_core::palette::RgbaImage;
use eframe::egui;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};

/// Largeur des images decodees pour l'affichage (la hauteur suit les proportions de la video).
use bdauthor_core::framesrc::VIEW_W;
/// Vignettes de la frise (toute la video).
use bdauthor_core::framesrc::STRIP_N;
/// Images gardees en memoire (environ 2 Mo chacune).
const CACHE_MAX: usize = 40;

const MARK: egui::Color32 = egui::Color32::from_rgb(230, 195, 74);

pub struct ChapterEditor {
    pub video: usize,
    /// chemin de la video tel qu'enregistre dans le projet (pour verifier a la validation qu'il s'agit toujours d'elle)
    pub(crate) vfile: String,
    file: PathBuf,
    title: String,
    // brouillon (applique par « Valider »)
    chapters: Vec<ChapterEntry>,
    next_id: u32,
    thumb_s: Option<f64>,
    exact: bool,
    /// vignettes de pages liees a un chapitre : (nombre, image choisie) ; modifiees ici, appliquees a la validation
    slots: HashMap<u32, (usize, Option<f64>)>,
    slots_changed: bool,
    /// chapitres, vignette et image cle exacte a l'ouverture (pour savoir si quelque chose a change)
    initial: (Vec<ChapterEntry>, Option<f64>, bool),
    /// fermeture demandee avec des modifications : la question est posee
    ask_close: bool,
    // video
    info_rx: Option<Receiver<Result<VideoMeta, String>>>,
    info: Option<VideoMeta>,
    error: Option<String>,
    frame: i64,
    sel: Option<u32>,
    // images
    /// images exactes (extraction en arriere-plan, gardees en memoire) et image affichee
    loader: Option<FrameLoader>,
    tex: Option<egui::TextureHandle>,
    tex_frame: i64,
    // frise
    tl: Timeline,
    keys_rx: Option<Receiver<Result<Vec<f64>, String>>>,
    keys: Option<Vec<f64>>,
    drag_ch: Option<u32>,
    // lecture : (flux, image de depart, images recues)
    playing: Option<crate::player::Player>,
}

/// « h:mm:ss.cc »
pub(crate) fn tc(t: f64) -> String {
    let cs = (t.max(0.0) * 100.0).round() as i64;
    format!("{}:{:02}:{:02}.{:02}", cs / 360_000, cs / 6000 % 60, cs / 100 % 60, cs % 100)
}

/// Instant au format hh:mm:ss:ii (ii = image dans la seconde) pour la cadence `fps`.
pub(crate) fn tcf(t: f64, fps: f64) -> String { bdauthor_core::timecode::format(t, fps) }

pub(crate) fn tex_of(ctx: &egui::Context, name: &str, img: &RgbaImage) -> egui::TextureHandle {
    let ci = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.data);
    ctx.load_texture(name, ci, egui::TextureOptions::LINEAR)
}

impl ChapterEditor {
    pub fn new(model: &ProjectModel, video: usize, base: &Path) -> Option<ChapterEditor> {
        let v = model.videos.get(video)?;
        let file = if Path::new(&v.file).is_absolute() { PathBuf::from(&v.file) } else { base.join(&v.file) };
        let name = Path::new(&v.file).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| v.file.clone());
        let title = if v.title.is_empty() { name } else { v.title.clone() };
        let mut slots: HashMap<u32, (usize, Option<f64>)> = HashMap::new();
        for d in &model.designs.free {
            for it in &d.items {
                if let Kind::Slot { video: Some(vi), chapter: Some(id), thumb_at, .. } = &it.kind {
                    if *vi == video {
                        let e = slots.entry(*id).or_insert((0, *thumb_at));
                        e.0 += 1;
                    }
                }
            }
        }
        let rx = probe_async(&file, VIEW_W);
        let mut chapters = v.chapters.clone();
        chapters.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
        Some(ChapterEditor {
            video, vfile: v.file.clone(), file, title, next_id: v.next_chapter_id(), initial: (chapters.clone(), v.thumb_s, v.exact_chapters), ask_close: false, chapters, thumb_s: v.thumb_s, exact: v.exact_chapters, slots, slots_changed: false,
            info_rx: Some(rx), info: None, error: None, frame: 0, sel: None,
            loader: None, tex: None, tex_frame: -1,
            tl: Timeline::new(STRIP_N, "frise"), keys_rx: None, keys: None, drag_ch: None, playing: None,
        })
    }

    /// Quelque chose serait perdu en fermant sans valider.
    fn modified(&self) -> bool {
        self.slots_changed || self.initial.0 != self.chapters || self.initial.1 != self.thumb_s || self.initial.2 != self.exact
    }

    fn fps(&self) -> f64 { self.info.as_ref().map_or(25.0, |i| i.fps) }
    fn duration(&self) -> f64 { self.info.as_ref().map_or(0.0, |i| i.duration) }
    fn last_frame(&self) -> i64 { ((self.duration() * self.fps()).floor() as i64 - 1).max(0) }
    fn t_of(&self, n: i64) -> f64 { n as f64 / self.fps() }
    /// Instant enregistre pour l'image `n` (au dix-millieme de seconde).
    fn stored_t(&self, n: i64) -> f64 { (self.t_of(n) * 1e4).round() / 1e4 }
    fn frame_of(&self, t: f64) -> i64 { ((t * self.fps()).round() as i64).clamp(0, self.last_frame()) }

    fn seek(&mut self, n: i64) {
        self.playing = None;
        self.frame = n.clamp(0, self.last_frame());
    }

    /// Lance les fils de calcul une fois la video sondee.
    fn start_workers(&mut self) {
        let Some(info) = &self.info else { return };
        let (size, dur) = (info.size, info.duration);
        // images exactes (une seule demande a la fois, la plus recente) et vignettes de la frise (images cles, rapides)
        self.loader = Some(FrameLoader::start(&self.file, Fit::Stretch, CACHE_MAX));
        self.tl.start(&self.file, dur, size);
        let (ktx, krx) = channel();
        let src = self.file.clone();
        std::thread::spawn(move || {
            let r = Tools::locate().map_err(|e| e.to_string()).and_then(|t| list_keyframes(&t, &src).map_err(|e| e.to_string()));
            let _ = ktx.send(r);
        });
        self.keys_rx = Some(krx);
    }

    /// Resultats des fils de calcul ; rend vrai s'il faut redessiner bientot.
    fn poll(&mut self, ctx: &egui::Context) -> bool {
        let mut busy = false;
        if let Some(rx) = &self.info_rx {
            match rx.try_recv() {
                Ok(Ok(i)) => { self.info = Some(i); self.info_rx = None; self.start_workers(); }
                Ok(Err(e)) => { self.error = Some(e); self.info_rx = None; }
                Err(_) => busy = true,
            }
        }
        busy |= self.tl.poll(ctx);
        if let Some(l) = &mut self.loader { l.poll(); }
        if let Some(rx) = &self.keys_rx {
            match rx.try_recv() {
                Ok(r) => { self.keys = r.ok(); self.keys_rx = None; }
                Err(_) => busy = true,
            }
        }
        // lecture : la derniere image recue est affichee
        let mut ended = false;
        let (fps, last) = (self.fps(), self.last_frame());
        if let Some(pl) = &mut self.playing {
            let (shown, end) = pl.poll();
            ended = end;
            if let Some(sh) = shown {
                let n = ((sh.t * fps).round() as i64).clamp(0, last);
                let img = sh.img;
                self.frame = n;
                match &mut self.tex {
                    Some(t) => t.set(egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.data), egui::TextureOptions::LINEAR),
                    None => self.tex = Some(tex_of(ctx, "chapitres_image", &img)),
                }
                self.tex_frame = n;
            }
            busy = true;
        }
        if ended { self.playing = None; }
        // image courante : en memoire, sinon demandee (juste avant l'image n : la recherche exacte ecarte les precedentes)
        if self.playing.is_none() && self.tex_frame != self.frame {
            if let (Some(info), Some(l)) = (&self.info, &mut self.loader) {
                l.want(self.frame, (self.frame as f64 - 0.25).max(0.0) / info.fps, info.size);
                if let Some(img) = l.get(self.frame, info.size) {
                    match &mut self.tex {
                        Some(t) => t.set(egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.data), egui::TextureOptions::LINEAR),
                        None => self.tex = Some(tex_of(ctx, "chapitres_image", &img)),
                    }
                    self.tex_frame = self.frame;
                }
            }
        }
        busy || self.loader.as_ref().is_some_and(|l| l.busy())
    }

    fn toggle_play(&mut self) {
        if self.playing.is_some() { self.playing = None; return; }
        let Some(info) = &self.info else { return };
        let (size, fps) = (info.size, info.fps);
        let start = if self.frame >= self.last_frame() { 0 } else { self.frame + 1 };
        if let Ok(p) = crate::player::Player::start(&self.file, self.t_of(start), size, false, fps) {
            self.playing = Some(p);
        }
    }

    fn chapter_at(&self, n: i64) -> Option<&ChapterEntry> {
        let t = self.t_of(n) + 1e-6;
        self.chapters.iter().filter(|c| c.t <= t).last()
    }

    fn add_here(&mut self) {
        let t = self.stored_t(self.frame);
        if let Some(c) = self.chapters.iter().find(|c| (c.t - t).abs() < 0.5 / self.fps()) { self.sel = Some(c.id); return; }
        let id = self.next_id;
        self.next_id += 1;
        self.chapters.push(ChapterEntry { id, t, title: String::new() });
        self.sort();
        self.sel = Some(id);
    }

    fn sort(&mut self) { self.chapters.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal)); }

    /// Raccourcis clavier (sauf pendant la saisie d'un nom).
    fn keys_input(&mut self, ui: &egui::Ui) {
        if ui.ctx().wants_keyboard_input() { return; }
        let (l, r, space, c, home, end, m) = ui.input(|i| (i.key_pressed(egui::Key::ArrowLeft), i.key_pressed(egui::Key::ArrowRight), i.key_pressed(egui::Key::Space),
            i.key_pressed(egui::Key::C), i.key_pressed(egui::Key::Home), i.key_pressed(egui::Key::End), i.modifiers));
        let step = if m.command { (self.fps() * 10.0).round() as i64 } else if m.shift { self.fps().round() as i64 } else { 1 };
        if l { self.seek(self.frame - step); }
        if r { self.seek(self.frame + step); }
        if home { self.seek(0); }
        if end { let n = self.last_frame(); self.seek(n); }
        if space { self.toggle_play(); }
        if c { self.add_here(); }
    }

    /// Image cle qui precede (`dir` < 0) ou qui suit l'image courante.
    fn key_jump(&self, dir: i32) -> Option<i64> {
        let k = self.keys.as_ref()?;
        let t = self.t_of(self.frame);
        let eps = 0.5 / self.fps();
        let x = if dir < 0 { k.iter().rev().find(|&&x| x < t - eps) } else { k.iter().find(|&&x| x > t + eps) };
        x.map(|&x| self.frame_of(x))
    }
}

/// Fenetre de l'editeur. Rend (le projet a change, la fenetre reste ouverte).
pub fn window(ctx: &egui::Context, ed: &mut ChapterEditor, model: &mut ProjectModel) -> (bool, bool) {
    if ed.poll(ctx) { ctx.request_repaint_after(std::time::Duration::from_millis(15)); }
    let mut open = true;
    let mut action: Option<bool> = None;
    let title = trf!("Chapter editor — {}", ed.title);
    crate::os_window_panels(ctx, "editeur_chapitres", &title, [1400.0, 880.0], &mut open, Some(210.0), &mut |ui, bottom| {
        if bottom { timeline(ui, ed); } else { main_area(ui, ed, &mut action); }
    });
    // croix de la fenetre : question avant de perdre des modifications
    if !open && action.is_none() && ed.modified() { (open, ed.ask_close) = (true, true); }
    let mut changed = false;
    if action == Some(true) {
        if let Some(v) = model.videos.get_mut(ed.video).filter(|v| v.file == ed.vfile) {
            ed.sort();
            v.chapters = ed.chapters.clone();
            v.thumb_s = ed.thumb_s;
            v.exact_chapters = ed.exact;
        }
        if ed.slots_changed {
            for d in &mut model.designs.free {
                for it in &mut d.items {
                    if let Kind::Slot { video: Some(vi), chapter: Some(id), thumb_at, .. } = &mut it.kind {
                        if *vi == ed.video {
                            if let Some((_, t)) = ed.slots.get(id) { *thumb_at = *t; }
                        }
                    }
                }
            }
        }
        model.sync_chapters();
        changed = true;
    }
    (changed, open && action.is_none())
}

fn small_btn(ui: &mut egui::Ui, text: &str) -> bool { ui.add(egui::Button::new(text).min_size(egui::vec2(46.0, 28.0))).clicked() }

/// Question posee quand on ferme la fenetre sans avoir valide ses modifications.
fn close_question(ctx: &egui::Context, ed: &mut ChapterEditor, action: &mut Option<bool>) {
    egui::Window::new(tr("Keep the chapter changes?")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO).show(ctx, |ui| {
        ui.label(tr("The changes made in this window have not been confirmed."));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button(tr("Confirm")).clicked() { *action = Some(true); }
            if ui.button(tr("Close without keeping")).clicked() { *action = Some(false); }
            if ui.button(tr("Cancel")).clicked() { ed.ask_close = false; }
        });
    });
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) { ed.ask_close = false; }
}

fn main_area(ui: &mut egui::Ui, ed: &mut ChapterEditor, action: &mut Option<bool>) {
    if ed.ask_close { close_question(ui.ctx(), ed, action); }
    if let Some(e) = &ed.error {
        ui.colored_label(egui::Color32::from_rgb(230, 100, 90), trf!("Cannot read the video: {}", e));
        if ui.button(tr("Close")).clicked() { *action = Some(false); }
        return;
    }
    if ed.info.is_none() {
        ui.horizontal(|ui| { ui.spinner(); ui.label(tr("Reading the video…")); });
        return;
    }
    if !ed.ask_close { ed.keys_input(ui); }
    let size = ed.info.as_ref().map_or((VIEW_W, 540), |i| i.size);
    let panel_w = 390.0;
    let avail = ui.available_size();
    let mut img_w = (avail.x - panel_w - 20.0).max(320.0);
    let mut img_h = img_w * size.1 as f32 / size.0 as f32;
    let max_h = (avail.y - 90.0).max(180.0);
    if img_h > max_h { img_h = max_h; img_w = img_h * size.0 as f32 / size.1 as f32; }
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(img_w);
            let (rect, _) = ui.allocate_exact_size(egui::vec2(img_w, img_h), egui::Sense::hover());
            let p = ui.painter();
            p.rect_filled(rect, 0.0, egui::Color32::from_rgb(11, 15, 20));
            if let Some(t) = &ed.tex {
                p.image(t.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
            }
            let info_txt = trf!("{} · frame {}", tcf(ed.t_of(ed.frame), ed.fps()), ed.frame);
            let g = p.layout_no_wrap(info_txt, egui::FontId::monospace(13.0), egui::Color32::from_gray(240));
            let box_r = egui::Rect::from_min_size(rect.min + egui::vec2(10.0, 10.0), g.size() + egui::vec2(12.0, 6.0));
            p.rect_filled(box_r, 2.0, egui::Color32::from_black_alpha(160));
            p.galley(box_r.min + egui::vec2(6.0, 3.0), g, egui::Color32::from_gray(240));
            if let Some(c) = ed.chapter_at(ed.frame) {
                let n = ed.chapters.iter().position(|x| x.id == c.id).unwrap_or(0) + 1;
                let txt = if c.title.is_empty() { trf!("Chapter {}", n) } else { trf!("Chapter {} — {}", n, c.title) };
                let g = p.layout_no_wrap(txt, egui::FontId::proportional(13.0), MARK);
                let box_r = egui::Rect::from_min_size(egui::pos2(rect.max.x - g.size().x - 22.0, rect.min.y + 10.0), g.size() + egui::vec2(12.0, 6.0));
                p.rect_filled(box_r, 2.0, egui::Color32::from_black_alpha(160));
                p.galley(box_r.min + egui::vec2(6.0, 3.0), g, MARK);
            }
            if ed.tex_frame != ed.frame && ed.playing.is_none() {
                if ed.info.as_ref().zip(ed.loader.as_ref()).is_some_and(|(i, l)| l.error(ed.frame, i.size).is_some()) {
                    p.text(rect.center(), egui::Align2::CENTER_CENTER, tr("Image unavailable"), egui::FontId::proportional(16.0), egui::Color32::from_rgb(230, 100, 90));
                } else {
                    p.text(rect.right_bottom() - egui::vec2(10.0, 10.0), egui::Align2::RIGHT_BOTTOM, tr("decoding…"), egui::FontId::proportional(12.0), egui::Color32::from_gray(200));
                }
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let f = ed.fps();
                let s1 = f.round() as i64;
                if small_btn(ui, "|◀") { ed.seek(0); }
                if small_btn(ui, tr("−10 s")) { ed.seek(ed.frame - 10 * s1); }
                if small_btn(ui, tr("−1 s")) { ed.seek(ed.frame - s1); }
                if small_btn(ui, tr("◀ frame")) { ed.seek(ed.frame - 1); }
                let play = if ed.playing.is_some() { tr("■ Pause") } else { tr("▶ Play") };
                if ui.add(egui::Button::new(play).min_size(egui::vec2(70.0, 28.0)).fill(egui::Color32::from_rgb(44, 93, 135))).clicked() { ed.toggle_play(); }
                if small_btn(ui, tr("frame ▶")) { ed.seek(ed.frame + 1); }
                if small_btn(ui, tr("+1 s")) { ed.seek(ed.frame + s1); }
                if small_btn(ui, tr("+10 s")) { ed.seek(ed.frame + 10 * s1); }
                if small_btn(ui, "▶|") { let n = ed.last_frame(); ed.seek(n); }
                ui.add_space(8.0);
                ui.label(egui::RichText::new(tcf(ed.t_of(ed.frame), ed.fps())).monospace().strong());
                ui.label(egui::RichText::new(format!("/ {}", tcf(ed.duration(), ed.fps()))).monospace().weak());
                ui.add_space(8.0);
                crate::player::sound_menu(ui, &ed.file, ed.playing.as_ref());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new(egui::RichText::new(tr("+ Chapter here (C)")).color(egui::Color32::from_rgb(240, 215, 122))).fill(egui::Color32::from_rgb(74, 63, 28)).min_size(egui::vec2(0.0, 28.0))).clicked() { ed.add_here(); }
                });
            });
            ui.label(egui::RichText::new(tr("← →: one frame · Shift: 1 s · Ctrl: 10 s · Space: play / pause · C: chapter here")).small().weak());
        });
        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.set_width(panel_w);
            side_panel(ui, ed, action);
        });
    });
}

fn side_panel(ui: &mut egui::Ui, ed: &mut ChapterEditor, action: &mut Option<bool>) {
    ui.heading(tr("Chapters"));
    let mut go = None;
    let mut del = None;
    egui::ScrollArea::vertical().id_salt("liste_chapitres").max_height(260.0).show(ui, |ui| {
        if ed.chapters.is_empty() {
            ui.label(egui::RichText::new(tr("No chapter yet: place the image and press “+ Chapter here”.")).weak());
        }
        let fps = ed.fps();
        for (k, c) in ed.chapters.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                let selected = ed.sel == Some(c.id);
                if ui.selectable_label(selected, egui::RichText::new(format!("{:>2}", k + 1)).color(MARK).strong()).clicked() { ed.sel = Some(c.id); go = Some(c.t); }
                if ui.link(egui::RichText::new(tcf(c.t, fps)).monospace()).on_hover_text(tr("Go to this chapter")).clicked() { ed.sel = Some(c.id); go = Some(c.t); }
                ui.add(egui::TextEdit::singleline(&mut c.title).hint_text(tr("name (optional)")).desired_width(170.0));
                if crate::delete_button(ui, tr("Remove this chapter")) { del = Some(c.id); }
            });
        }
    });
    if let Some(t) = go { let n = ed.frame_of(t); ed.seek(n); }
    if let Some(id) = del { ed.chapters.retain(|c| c.id != id); if ed.sel == Some(id) { ed.sel = None; } }
    ui.horizontal_wrapped(|ui| {
        let sel_n = ed.sel.and_then(|id| ed.chapters.iter().position(|c| c.id == id));
        if ui.add_enabled(sel_n.is_some(), egui::Button::new(match sel_n { Some(n) => trf!("Move chapter {} here", n + 1), None => tr("Move the selected chapter here").to_string() })).clicked() {
            let t = ed.stored_t(ed.frame);
            if let Some(c) = ed.sel.and_then(|id| ed.chapters.iter_mut().find(|c| c.id == id)) { c.t = t; }
            ed.sort();
        }
        let prev = ed.key_jump(-1);
        let next = ed.key_jump(1);
        let tip = if ed.keys.is_some() { tr("Key frames of the source video: where a player can start without decoding earlier images") } else { tr("Reading the key frames…") };
        if ui.add_enabled(prev.is_some(), egui::Button::new(tr("◀ Key frame"))).on_hover_text(tip).clicked() { if let Some(n) = prev { ed.seek(n); } }
        if ui.add_enabled(next.is_some(), egui::Button::new(tr("Key frame ▶"))).on_hover_text(tip).clicked() { if let Some(n) = next { ed.seek(n); } }
    });

    ui.separator();
    ui.heading(tr("Thumbnails"));
    ui.horizontal(|ui| {
        ui.label(tr("Video thumbnail:"));
        match ed.thumb_s {
            Some(t) => { if ui.link(egui::RichText::new(tcf(t, ed.fps())).monospace()).clicked() { let n = ed.frame_of(t); ed.seek(n); } }
            None => { ui.label(egui::RichText::new(tr("automatic")).weak()); }
        }
    });
    ui.horizontal(|ui| {
        if ui.button(tr("Use the displayed image")).clicked() { ed.thumb_s = Some(ed.stored_t(ed.frame)); }
        if ed.thumb_s.is_some() && ui.button(tr("Automatic")).clicked() { ed.thumb_s = None; }
    });
    ui.add_space(4.0);
    match ed.sel.and_then(|id| ed.chapters.iter().position(|c| c.id == id).map(|n| (id, n))) {
        None => { ui.label(egui::RichText::new(tr("Select a chapter to choose the image of its page thumbnails.")).weak()); }
        Some((id, n)) => match ed.slots.get(&id).copied() {
            None => { ui.label(egui::RichText::new(trf!("No page thumbnail is linked to chapter {}.", n + 1)).weak()); }
            Some((count, at)) => {
                ui.horizontal(|ui| {
                    ui.label(trf!("Chapter {} thumbnail ({} linked):", n + 1, count));
                    match at {
                        Some(t) => { if ui.link(egui::RichText::new(tcf(t, ed.fps())).monospace()).clicked() { let f = ed.frame_of(t); ed.seek(f); } }
                        None => { ui.label(egui::RichText::new(tr("follows the chapter")).weak()); }
                    }
                });
                ui.horizontal(|ui| {
                    if ui.button(tr("Use the displayed image")).clicked() {
                        let t = ed.stored_t(ed.frame);
                        if let Some(e) = ed.slots.get_mut(&id) { e.1 = Some(t); }
                        ed.slots_changed = true;
                    }
                    if at.is_some() && ui.button(tr("Follow the chapter")).clicked() {
                        if let Some(e) = ed.slots.get_mut(&id) { e.1 = None; }
                        ed.slots_changed = true;
                    }
                });
            }
        },
    }

    ui.separator();
    ui.checkbox(&mut ed.exact, tr("Exact key frame on each chapter")).on_hover_text(tr("The video is encoded with a key frame on each chapter: the player starts exactly on the chosen image (otherwise on the previous key frame, up to 1 s earlier). Changing a chapter then re-encodes the video."));
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        if ui.button(tr("Cancel")).clicked() { *action = Some(false); }
        if ui.add(egui::Button::new(egui::RichText::new(tr("Confirm")).color(egui::Color32::WHITE)).fill(egui::Color32::from_rgb(44, 93, 135))).clicked() { *action = Some(true); }
    });
}

fn timeline(ui: &mut egui::Ui, ed: &mut ChapterEditor) {
    let dur = ed.duration();
    let head_t = ed.t_of(ed.frame);
    let hint = tr("Wheel: zoom · Shift + wheel: scroll · drag a mark: move the chapter · click: go to this time");
    let cfg = TimelineCfg { hint, below: 58.0, follow: ed.playing.is_some(), fps: Some(ed.fps()) };
    let (keys, chapters, sel) = (&ed.keys, &ed.chapters, ed.sel);
    let Some((resp, geo)) = ed.tl.show(ui, dur, head_t, &cfg, |p, g| {
        let (t0, span) = (g.start(), g.span());
        // images cles de la source, quand l'echelle permet de les distinguer
        if let Some(keys) = keys {
            if span < 600.0 {
                for &k in keys.iter().filter(|&&k| k >= t0 && k <= t0 + span) {
                    let x = g.x_of(k);
                    p.line_segment([egui::pos2(x, g.strip.max.y - 8.0), egui::pos2(x, g.strip.max.y)], egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(120, 200, 255)));
                }
            }
        }
        // reperes de chapitre
        let rect = g.rect;
        for (k, c) in chapters.iter().enumerate() {
            if c.t < t0 - span * 0.05 || c.t > t0 + span { continue; }
            let x = g.x_of(c.t);
            let sel = sel == Some(c.id);
            p.line_segment([egui::pos2(x, rect.min.y + 14.0), egui::pos2(x, rect.min.y + 98.0)], egui::Stroke::new(if sel { 3.0_f32 } else { 2.0 }, MARK));
            let txt = if c.title.is_empty() { format!("{}", k + 1) } else { format!("{} · {}", k + 1, c.title) };
            let gl = p.layout_no_wrap(txt, egui::FontId::proportional(11.0), egui::Color32::from_rgb(240, 215, 122));
            let r = egui::Rect::from_min_size(egui::pos2(x, rect.min.y + 98.0), gl.size() + egui::vec2(10.0, 4.0));
            p.rect_filled(r, 2.0, if sel { egui::Color32::from_rgb(110, 92, 30) } else { egui::Color32::from_rgb(74, 63, 28) });
            p.galley(r.min + egui::vec2(5.0, 2.0), gl, egui::Color32::from_rgb(240, 215, 122));
        }
    }) else { return };
    // souris : glisser un repere le deplace ; ailleurs, cliquer ou glisser deplace la tete de lecture
    if let Some(pos) = resp.interact_pointer_pos() {
        if resp.drag_started() {
            // le repere vise est la ou l'on a appuye : le glissement n'est annonce que quelques pixels plus loin
            let x = ui.input(|i| i.pointer.press_origin()).unwrap_or(pos).x;
            let far = |c: &ChapterEntry| (geo.x_of(c.t) - x).abs();
            ed.drag_ch = ed.chapters.iter().filter(|c| far(c) <= 6.0).min_by(|a, b| far(a).total_cmp(&far(b))).map(|c| c.id);
            if let Some(id) = ed.drag_ch { ed.sel = Some(id); }
        }
        let n = ed.frame_of(geo.t_at(pos.x));
        match ed.drag_ch {
            Some(id) if resp.dragged() => {
                let t = ed.stored_t(n);
                if let Some(c) = ed.chapters.iter_mut().find(|c| c.id == id) { c.t = t; }
                ed.seek(n);
            }
            _ => if resp.clicked() || resp.dragged() { ed.seek(n); },
        }
    }
    if resp.drag_stopped() { if ed.drag_ch.take().is_some() { ed.sort(); } }
    if resp.hovered() && ed.chapters.iter().any(|c| ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| (geo.x_of(c.t) - p.x).abs() <= 6.0)) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor() -> (ProjectModel, ChapterEditor) {
        let mut m = ProjectModel::default();
        let mut v = bdauthor_core::model::VideoEntry::new("absente.mp4");
        v.add_chapter(300.0, "");
        m.videos.push(v);
        let mut ed = ChapterEditor::new(&m, 0, Path::new("")).unwrap();
        ed.info_rx = None;
        ed.info = Some(VideoMeta { duration: 600.0, fps: 25.0, size: (960, 540) });
        (m, ed)
    }

    /// Tirer un repere deplace le chapitre ; tirer a cote ne deplace que la tete de lecture.
    #[test]
    fn a_dragged_mark_moves_its_chapter() {
        for (x0, steps, moved) in [(600.0f32, 1, true), (600.0, 40, true), (700.0, 10, false)] {
            let (_, mut ed) = editor();
            let ctx = egui::Context::default();
            let mut time = 0.0;
            let mut step = |ed: &mut ChapterEditor, events: Vec<egui::Event>| {
                time += 0.016;
                let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 300.0))), time: Some(time), events, ..Default::default() };
                let _ = ctx.run(input, |ctx| { egui::CentralPanel::default().show(ctx, |ui| timeline(ui, ed)); });
            };
            let at = |dx: f32| egui::pos2(x0 + dx, 100.0);
            let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            step(&mut ed, vec![]);
            step(&mut ed, vec![egui::Event::PointerMoved(at(0.0))]);
            step(&mut ed, vec![button(at(0.0), true)]);
            for k in 1..=steps { step(&mut ed, vec![egui::Event::PointerMoved(at(200.0 * k as f32 / steps as f32))]); }
            step(&mut ed, vec![button(at(200.0), false)]);
            assert!(ed.t_of(ed.frame) > 390.0, "la tete suit la souris");
            if moved { assert!((ed.chapters[0].t - ed.t_of(ed.frame)).abs() < 0.05, "{steps} : {}", ed.chapters[0].t); } else { assert_eq!(ed.chapters[0].t, 300.0); }
        }
    }

    /// Fermer par la croix : question seulement si quelque chose serait perdu.
    #[test]
    fn closing_asks_only_when_something_would_be_lost() {
        let (_, mut ed) = editor();
        assert!(!ed.modified());
        ed.frame = 100;
        ed.add_here();
        assert!(ed.modified());
        ed.chapters.retain(|c| c.t == 300.0);
        assert!(!ed.modified());
        ed.chapters[0].title = "Fin".into();
        assert!(ed.modified());
        let ctx = egui::Context::default();
        ed.ask_close = true;
        let mut action = None;
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() });
        let _ = ctx.run(input, |ctx| close_question(ctx, &mut ed, &mut action));
        assert!(!ed.ask_close && action.is_none(), "Echap : on reste dans la fenetre");
    }
}
