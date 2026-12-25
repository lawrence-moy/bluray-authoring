//! Partie centrale de l'editeur de menus : palette, apercu de la page, zoom, gestes a la souris et au clavier, surcouche.
use super::*;

/// Place de la page a l'ecran : rectangle de l'apercu et echelle (points par pixel du plan 1920 x 1080).
#[derive(Clone, Copy)]
struct View {
    rect: Rect,
    k: f32,
}

impl View {
    fn to_screen(&self, x: f32, y: f32) -> egui::Pos2 { pos2(self.rect.min.x + x * self.k, self.rect.min.y + y * self.k) }
    fn to_plane(&self, p: egui::Pos2) -> (f32, f32) { ((p.x - self.rect.min.x) / self.k, (p.y - self.rect.min.y) / self.k) }
}

/// Ce qu'il faut aux gestes et a la surcouche, pour une image de l'interface.
struct Canvas<'a> {
    ctx: &'a egui::Context,
    info: &'a PageInfo,
    resp: &'a egui::Response,
    painter: &'a egui::Painter,
    view: View,
    /// elements de la page au debut de l'image
    snapshot: Vec<Item>,
    /// element par element : ni masque ni verrouille par son calque
    usable: Vec<bool>,
}

impl Canvas<'_> {
    fn usable(&self, i: usize) -> bool { self.usable.get(i).copied().unwrap_or(false) }
}

impl App {
    /// Partie centrale : palette, apercu de la page, problemes, et gestes sur les elements (ou simulation).
    pub(crate) fn layout_central(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(info) = self.current_info() else {
            self.empty_menu_ui(ui);
            return;
        };
        if let Err(e) = &self.renderer {
            ui.colored_label(Color32::from_rgb(230, 100, 90), trf!("Preview unavailable: {}", e));
            return;
        }
        self.request_media(&info);
        let custom = info.design(&self.model.designs).is_some();

        ui.horizontal_wrapped(|ui| {
            if self.ed.sim.is_some() {
                if ui.button(tr("■ Stop the simulation")).clicked() { self.sim_quit(); }
            } else if self.ed.menu.is_popup() {
                ui.label(egui::RichText::new(tr("Pop-up menu: shown over the video being played (preview on an image of the video chosen in the page settings)")).weak());
            } else if ui.button(tr("▶ Simulate the remote control")).on_hover_text(tr("Browse the menu as on a player: arrows, Enter, Esc, P for the pop-up menu during a video")).clicked() {
                self.ed.sim = Some(crate::sim_ui::Sim::default());
                self.ed.sel_item = None;
                self.ed.drag = None;
                self.ed.edit_gen += 1;
            }
            ui.separator();
            ui.strong(info.label(&self.model));
        });
        if custom { self.palette_ui(ui, &info); }
        self.update_preview(ctx, &info);

        // poids de la page (images de boutons a decoder)
        if let Some(d) = info.design(&self.model.designs) {
            let plane = self.effective_menu_plane();
            let wt = d.weight(&self.model.designs.style, info.page, info.pages, plane);
            crate::style_ui::weight_ui(ui, &wt, plane);
        }

        // vérifications de la page : calculees d'abord pour ne reserver sous l'apercu que la place necessaire
        let probs = self.page_problems(&info, custom);
        // elements qui se chevauchent : contours rouges clignotants sur l'apercu (plus de texte d'avertissement)
        let overlapping: Vec<usize> = match info.design(&self.model.designs).filter(|_| custom) {
            Some(d) => { let mut v: Vec<usize> = d.overlapping(info.page, info.pages).into_iter().flat_map(|(a, b)| [a, b]).collect(); v.sort_unstable(); v.dedup(); v }
            None => vec![],
        };
        // texte pose sur un bouton : contours orange clignotants (l'image du bouton peut cacher le texte)
        let covered: Vec<usize> = match info.design(&self.model.designs).filter(|_| custom) {
            Some(d) => { let mut v: Vec<usize> = d.covered_texts(info.page, info.pages).into_iter().flat_map(|(a, b)| [a, b]).filter(|i| !overlapping.contains(i)).collect(); v.sort_unstable(); v.dedup(); v }
            None => vec![],
        };
        // problemes de la page (destinations...) : au-dessus de l'apercu, toujours visibles
        if !probs.is_empty() {
            egui::ScrollArea::vertical().id_salt("defil_verifs").max_height(10.0 + 20.0 * probs.len().min(4) as f32).show(ui, |ui| {
                for p in &probs {
                    let (c, t) = if p.error { (Color32::from_rgb(230, 100, 90), tr("Error")) } else { (Color32::from_rgb(230, 190, 80), tr("Warning")) };
                    ui.colored_label(c, format!("{t} : {}", p.msg));
                }
            });
        }
        let (resp, painter, view, moving) = self.view_ui(ui, ctx, &info);
        // depot d'un element de la palette : apercu de sa place sous la souris, ajout au relachement
        if self.ed.sim.is_none() && custom { self.palette_drop(ctx, &info, &painter, view); }
        if self.ed.sim.is_some() {
            self.sim_ui(ctx, &info, &resp, &painter, view.rect, view.k);
        } else if custom {
            let snapshot: Vec<Item> = info.design(&self.model.designs).map(|d| d.items.clone()).unwrap_or_default();
            // elements des calques masques ou verrouilles : ni selection ni deplacement a la souris
            let usable: Vec<bool> = info.design(&self.model.designs).map(|d| (0..d.items.len()).map(|i| !d.item_hidden(i) && !d.item_locked(i)).collect()).unwrap_or_default();
            self.edit_canvas(&Canvas { ctx, info: &info, resp: &resp, painter: &painter, view, snapshot, usable }, moving, &overlapping, &covered);
        }
    }

    /// Menu sans page : propose d'en creer.
    fn empty_menu_ui(&mut self, ui: &mut egui::Ui) {
        if self.model.videos.is_empty() {
            ui.label(tr("Add videos in the “Videos” tab to compose the menu pages."));
            return;
        }
        if self.ed.menu.is_popup() {
            ui.label(if self.ed.menu == MenuId::Popup { tr("No pop-up menu yet.") } else { tr("This customized pop-up has no page: the video will have no pop-up menu.") });
            if ui.button(tr("Create the pop-up menu")).on_hover_text(tr("A translucent band at the bottom of the screen with the first chapters of the video being played and a “Close” button; everything stays editable")).clicked() {
                bdauthor_core::editor::page_set_mut(&mut self.model.designs, self.ed.menu).push(bdauthor_core::editor::starter_popup_page());
                self.ed.cur = Some(PageRef(0));
                self.ed.sel_item = None;
                self.bump();
            }
            crate::help(ui, tr("The pop-up menu opens over the video with the remote's POP UP MENU key, without stopping it: chapters, audio and subtitles, back to the main menu…"));
            return;
        }
        ui.label(tr("No menu page."));
        if ui.button(tr("Create starter pages")).on_hover_text(tr("A grid of video thumbnails, then a chapter page per video that has chapters; everything stays editable")).clicked() && !self.create_starter_pages() {
            self.notice = tr("Starter pages: the duration of videos with automatic chapters is being read, try again in a moment.").into();
        }
        crate::help(ui, tr("Or “+ Page” (on the left) to start from a blank page. With no page, building the disc creates these starter pages."));
        return;
    }

    /// Palette d'elements a ajouter, et reglages d'aimantation.
    fn palette_ui(&mut self, ui: &mut egui::Ui, info: &PageInfo) {
        let mut add: Option<Item> = None;
        let mut pick_image = false;
        // palette : glisser une icone sur l'apercu pour placer l'element, ou cliquer pour l'ajouter a sa place par defaut
        let first = (!self.model.videos.is_empty()).then_some(0);
        let palette = palette(info.menu.is_popup());
        ui.horizontal_wrapped(|ui| {
            for (w, icon, name) in &palette {
                let b = ui.add(egui::Button::new(egui::RichText::new(*icon).size(27.0)).min_size(vec2(48.0, 48.0)).sense(Sense::click_and_drag()))
                    .on_hover_text(trf!("{}\nDrag onto the page to place it, or click to add it", name));
                // rectangle et ligne : icones dessinees (aucun caractere sur de les afficher dans toutes les polices)
                if matches!(w, NewWidget::Rect | NewWidget::Line) {
                    let ink = ui.visuals().widgets.style(&b).fg_stroke.color;
                    let ir = b.rect.shrink(12.0);
                    if *w == NewWidget::Rect {
                        let rr = Rect::from_center_size(ir.center(), vec2(ir.width(), ir.height() * 0.72));
                        ui.painter().rect_filled(rr, 3.0, ink.gamma_multiply(0.35));
                        ui.painter().rect_stroke(rr, 3.0, Stroke::new(2.0_f32, ink));
                    } else {
                        ui.painter().line_segment([ir.left_bottom(), ir.right_top()], Stroke::new(3.0_f32, ink));
                    }
                }
                if b.drag_started() { egui::DragAndDrop::set_payload(ui.ctx(), *w); }
                if b.dragged() { ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing); }
                if b.clicked() {
                    if *w == NewWidget::Image { pick_image = true; } else { add = Some(new_widget(*w, first, info.menu.is_popup())); }
                }
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.ed.snap, tr("Snap to a grid of"));
                ui.add_enabled(self.ed.snap, egui::DragValue::new(&mut self.ed.snap_px).range(1..=200).speed(0.2).suffix(" px")).on_hover_text(tr("Grid step, in pixels of the 1920 × 1080 screen"));
            });
            ui.checkbox(&mut self.ed.guide_snap, tr("Align with the other items")).on_hover_text(tr("While moving or resizing, the edges and centers snap to the edges and center of the screen and of the other visible items (magenta lines). Alt: temporarily off."));
        });
        if pick_image {
            if let Some(f) = rfd::FileDialog::new().add_filter(tr("Images"), &["png", "jpg", "jpeg", "bmp", "svg", "svgz"]).pick_file() {
                let rel = self.relative(&f);
                add = Some(Item { x: 100, y: 100, w: 400, h: 300, kind: Kind::Image { path: rel, link: None, frame: None }, look: Default::default(), layer: 0, sub: Default::default(), id: 0, nav: Default::default(), name: String::new(), rot: 0.0 });
            }
        }
        if let Some(it) = add {
            let layer = self.target_layer(&info);
            if let Some(d) = info.design_mut(&mut self.model.designs) {
                self.ed.sel_item = Some(insert_item(d, it, layer));
                self.bump();
            }
        }
    }

    /// Redessine l'apercu quand il le faut : modification, selection, etape suivante d'une animation.
    fn update_preview(&mut self, ctx: &egui::Context, info: &PageInfo) {
        // aperçu régénéré hors glissement
        let min_gap = if self.cfg.adaptive_preview { (self.ed.render_ms * 1.25).clamp(16.0, 200.0) } else { 0.0 };
        let due = self.ed.drag.is_none() || self.ed.last_preview.elapsed().as_secs_f32() * 1000.0 >= min_gap;
        // animation du bouton selectionne : animation d'images (simulation ou « Apercu ») sinon halo anime (simulation),
        // a la cadence de la page ; `pulse` = image + 1 (0 : image fixe)
        let (n_frames, fps, once) = {
            let d = info.design(&self.model.designs);
            let fps = d.map_or(0, |d| d.anim_fps);
            let fps = if fps == 0 { bdauthor_core::design::DEFAULT_ANIM_FPS } else { fps };
            let (n, once) = self.ed.sel_item.and_then(|i| d.and_then(|d| d.items.get(i))).map_or((0, false), |it| {
                let custom = if matches!(it.kind, Kind::Slot { .. }) { 0 } else { it.look.skin.anim_frames() };
                if custom > 0 && (self.ed.sim.is_some() || self.ed.anim_preview) { (custom, it.look.skin.sel_once) }
                else if custom == 0 && self.ed.sim.is_some() { let p = it.look.style.as_ref().unwrap_or(&self.model.designs.style).pulse_frames(); (if p > 1 { p } else { 0 }, false) }
                else { (0, false) }
            });
            (n, fps, once)
        };
        // comme le lecteur : l'animation repart du debut a chaque nouvelle selection ; « une fois » s'arrete sur la derniere image
        let key = (self.ed.sel_item, self.ed.anim_preview, self.ed.sim.is_some(), once);
        if key != self.ed.anim_key { self.ed.anim_key = key; self.ed.anim_t0 = std::time::Instant::now(); }
        let step = (self.ed.anim_t0.elapsed().as_secs_f64() * fps as f64) as usize;
        let pulse = if n_frames == 0 { 0 } else if once { step.min(n_frames - 1) + 1 } else { step % n_frames + 1 };
        if n_frames > 0 && !(once && step >= n_frames - 1) { ctx.request_repaint_after(std::time::Duration::from_millis(30)); }
        // animations de l'etat normal des elements de la page (simulation ou « Apercu ») : meme horloge
        let (nmax, nloop) = if self.ed.sim.is_some() || self.ed.anim_preview {
            info.design(&self.model.designs).map_or((0, false), |d| d.items.iter()
                .filter(|it| !matches!(it.kind, Kind::Slot { .. }) && it.look.skin.normal_anim_frames() >= 2)
                .fold((0, false), |(m, l), it| (m.max(it.look.skin.normal_anim_frames()), l || !it.look.skin.normal_once)))
        } else { (0, false) };
        let nstep = if nmax == 0 { 0 } else if nloop { step + 1 } else { step.min(nmax - 1) + 1 };
        if nmax > 0 && (nloop || step < nmax - 1) { ctx.request_repaint_after(std::time::Duration::from_millis(30)); }
        if (self.ed.preview_gen != self.ed.edit_gen && due) || self.ed.preview_tex.is_none() || (self.ed.preview_sel != self.ed.sel_item && self.ed.drag.is_none()) || self.ed.preview_act != self.sim_pressed() || self.ed.preview_pulse != pulse || self.ed.preview_nstep != nstep {
            self.ed.preview_pulse = pulse;
            self.ed.preview_nstep = nstep;
            let t = std::time::Instant::now();
            self.refresh_preview(ctx, &info);
            self.ed.render_ms = t.elapsed().as_secs_f32() * 1000.0;
            self.ed.preview_gen = self.ed.edit_gen;
            self.ed.last_preview = std::time::Instant::now();
        } else if self.ed.preview_gen != self.ed.edit_gen {
            ctx.request_repaint();
        }
    }

    /// Problemes de la page (elements, destinations).
    fn page_problems(&self, info: &PageInfo, custom: bool) -> Vec<bdauthor_core::design::Problem> {
        match info.design(&self.model.designs).filter(|_| custom) {
            Some(d) => {
                let targets = self.page_targets();
                // menu pop-up : une vignette sans video montre la video en cours (pas d'avertissement « sans video »)
                let popup_copy;
                let d = if info.menu.is_popup() && !self.model.videos.is_empty() {
                    let mut c = d.clone();
                    for it in &mut c.items { if let Kind::Slot { video: video @ None, .. } = &mut it.kind { *video = Some(0); } }
                    popup_copy = c;
                    &popup_copy
                } else { d };
                let mut probs = d.validate_items(info.page, info.pages, self.model.videos.len());
                probs.extend(d.check_targets(&|t| targets.iter().any(|(x, _)| *x == t.without_exit()) && t.exit().map_or(true, |q| targets.iter().any(|(x, _)| *x == Target::Main(q)))));
                probs
            }
            None => vec![],
        }
    }

    /// Vue de l'apercu : zoom, deplacement et image de la page. Le dernier resultat est vrai pendant (et juste apres) un deplacement
    /// de la vue : aucun clic ni glissement d'element.
    fn view_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, info: &PageInfo) -> (egui::Response, egui::Painter, View, bool) {
        let reserve = 6.0;
        // vue : zoom et deplacement de l'apercu (reinitialises a chaque changement de page)
        if self.ed.view_page != Some(info.r) { self.ed.view_page = Some(info.r); self.ed.view_zoom = 1.0; self.ed.view_pan = egui::Vec2::ZERO; }
        ui.horizontal(|ui| {
            let z = self.ed.view_zoom;
            if ui.small_button("−").on_hover_text(tr("Zoom out")).clicked() { let nz = (z / 1.25).max(0.25); self.ed.view_pan *= nz / z; self.ed.view_zoom = nz; }
            if ui.small_button("+").on_hover_text(tr("Zoom in")).clicked() { let nz = (z * 1.25).min(8.0); self.ed.view_pan *= nz / z; self.ed.view_zoom = nz; }
            if ui.small_button(tr("Fit")).on_hover_text(tr("Whole page in the window")).clicked() { self.ed.view_zoom = 1.0; self.ed.view_pan = egui::Vec2::ZERO; }
            ui.label(format!("{:.0} %", self.ed.view_zoom * 100.0));
            crate::help(ui, tr("Wheel: zoom · wheel click, right button held (or Space + drag): pan the view · Shift while resizing: proportional"));
        });
        let avail = ui.available_size();
        let w = avail.x.min((avail.y - reserve).max(200.0) * 16.0 / 9.0).max(320.0);
        let (resp, painter) = ui.allocate_painter(vec2(w, w * 9.0 / 16.0), Sense::click_and_drag());
        let viewport = resp.rect;
        // deplacement (clic molette, clic droit maintenu ou Espace + bouton gauche) et zoom a la molette, centre sur le curseur
        let panning = (resp.hovered() || self.ed.view_panning) && !ctx.wants_keyboard_input()
            && ctx.input(|i| i.pointer.middle_down() || (i.key_down(Key::Space) && i.pointer.primary_down())
                // clic droit : on ne deplace la vue qu'une fois le pointeur eloigne (un simple clic droit garde son menu contextuel)
                || (i.pointer.secondary_down() && (self.ed.view_panning || i.pointer.press_origin().zip(i.pointer.latest_pos()).is_some_and(|(a, b)| a.distance(b) > 6.0))));
        let moving = panning || self.ed.view_panning; // pas de clic ni de glissement d'element pendant (et juste apres) le deplacement
        self.ed.view_panning = panning;
        if panning {
            self.ed.view_pan += ctx.input(|i| i.pointer.delta());
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        if resp.hovered() {
            let (scroll, zd, ptr) = ctx.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta(), i.pointer.hover_pos()));
            let f = (scroll * 0.0015).exp() * zd;
            if (f - 1.0).abs() > 1e-4 {
                let z = self.ed.view_zoom;
                let nz = (z * f).clamp(0.25, 8.0);
                if let Some(p) = ptr {
                    let c0 = viewport.center() + self.ed.view_pan;
                    self.ed.view_pan = (p - (p - c0) * (nz / z)) - viewport.center();
                }
                self.ed.view_zoom = nz;
                // la molette sert au zoom : le panneau ne defile pas en meme temps
                ctx.input_mut(|i| i.smooth_scroll_delta = egui::Vec2::ZERO);
            }
        }
        let half = viewport.size() * (0.5 + self.ed.view_zoom * 0.5) - vec2(40.0, 40.0);
        self.ed.view_pan = vec2(self.ed.view_pan.x.clamp(-half.x.max(0.0), half.x.max(0.0)), self.ed.view_pan.y.clamp(-half.y.max(0.0), half.y.max(0.0)));
        let rect = Rect::from_center_size(viewport.center() + self.ed.view_pan, viewport.size() * self.ed.view_zoom);
        let k = rect.width() / 1920.0;
        if self.ed.view_zoom != 1.0 || self.ed.view_pan != egui::Vec2::ZERO { painter.rect_filled(viewport, 0.0, Color32::from_gray(18)); }
        match &self.ed.preview_tex {
            Some(t) => painter.image(t.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE),
            None => painter.rect_filled(rect, 0.0, Color32::from_gray(30)),
        };
        (resp, painter, View { rect, k }, moving)
    }

    /// Element de la palette glisse sur l'apercu.
    fn palette_drop(&mut self, ctx: &egui::Context, info: &PageInfo, painter: &egui::Painter, view: View) {
        let rect = view.rect;
        let to_screen = |x: f32, y: f32| view.to_screen(x, y);
        let to_plane = |p: egui::Pos2| view.to_plane(p);
        if let Some(w) = egui::DragAndDrop::payload::<NewWidget>(ctx) {
            if let Some(pos) = ctx.pointer_hover_pos().filter(|p| rect.contains(*p)) {
                let mut it = new_widget(*w, (!self.model.videos.is_empty()).then_some(0), info.menu.is_popup());
                let (px, py) = to_plane(pos);
                let step = self.ed.snap_px.max(1);
                let g = |v: i32| if self.ed.snap { (v + step / 2).div_euclid(step) * step } else { v };
                it.x = g(px.round() as i32 - it.w / 2).clamp(0, 1920 - it.w);
                it.y = g(py.round() as i32 - it.h / 2).clamp(0, 1080 - it.h);
                let r = Rect::from_min_max(to_screen(it.x as f32, it.y as f32), to_screen((it.x + it.w) as f32, (it.y + it.h) as f32));
                painter.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(90, 170, 255, 40));
                painter.rect_stroke(r, 0.0, Stroke::new(2.0_f32, Color32::from_rgb(90, 170, 255)));
                if ctx.input(|i| i.pointer.any_released()) {
                    egui::DragAndDrop::clear_payload(ctx);
                    // une image demande son fichier au moment du depot
                    let dropped = if *w == NewWidget::Image {
                        rfd::FileDialog::new().add_filter(tr("Images"), &["png", "jpg", "jpeg", "bmp", "svg", "svgz"]).pick_file().map(|f| {
                            let mut it = it;
                            it.kind = Kind::Image { path: self.relative(&f), link: None, frame: None };
                            it
                        })
                    } else {
                        Some(it)
                    };
                    if let Some(it) = dropped {
                        let layer = self.target_layer(&info);
                        if let Some(d) = info.design_mut(&mut self.model.designs) {
                            self.ed.sel_item = Some(insert_item(d, it, layer));
                            self.bump();
                        }
                    }
                }
            }
        }
    }

    /// Gestes sur les elements de la page, puis surcouche. `overlapping`, `covered` : elements a signaler.
    fn edit_canvas(&mut self, c: &Canvas, moving: bool, overlapping: &[usize], covered: &[usize]) {
        let Canvas { ctx, resp, painter, .. } = *c;
        let to_screen = |x: f32, y: f32| c.view.to_screen(x, y);
        let (r_started, r_dragged, r_stopped, r_clicked, r_secondary) = if moving { (false, false, false, false, false) } else { (resp.drag_started(), resp.dragged(), resp.drag_stopped(), resp.clicked(), resp.secondary_clicked()) };
        if r_started { self.begin_drag(c); }
        // lignes d'aimantation trouvees pendant ce glissement (dessinees sur l'apercu)
        let guides = if r_dragged { self.drag_items(c) } else { (None, None) };
        if r_dragged { self.drag_marquee(c); }
        if r_stopped {
            self.ed.marquee = None;
            self.ed.drag = None;
            self.bump();
        } else if r_clicked {
            self.click_select(c);
        }
        if r_secondary { self.secondary_select(c); }
        self.context_menu(c);
        if self.ed.sel_item.is_some() && !ctx.wants_keyboard_input() { self.keyboard_edit(c); }
        self.draw_frames(c, overlapping, covered);
        self.draw_nav_links(c);
        if self.ed.drag.is_some() {
            let magenta = Stroke::new(1.0_f32, Color32::from_rgb(255, 80, 200));
            if let Some(gx) = guides.0 { painter.line_segment([to_screen(gx as f32, 0.0), to_screen(gx as f32, 1080.0)], magenta); }
            if let Some(gy) = guides.1 { painter.line_segment([to_screen(0.0, gy as f32), to_screen(1920.0, gy as f32)], magenta); }
        }
        self.hover_cursor(c);
    }

    /// Debut d'un glissement : sur un element (ou un groupe), sinon rectangle de selection.
    fn begin_drag(&mut self, c: &Canvas) {
        let Canvas { ctx, resp, .. } = *c;
        let snapshot = &c.snapshot;
        let k = c.view.k;
        let to_plane = |p: egui::Pos2| c.view.to_plane(p);
        let can = |i: usize| c.usable(i);
        if let Some(pos) = resp.interact_pointer_pos() {
            let (px, py) = to_plane(pos);
            let prio = if self.ed.extra_sel.is_empty() { self.ed.sel_item } else { None };
            match hit_test_where(&snapshot, px, py, prio, 12.0 / k, &can) {
                Some((i, h)) => {
                    // element deja dans une selection multiple : on deplace tout le groupe ; sinon la selection se reduit a lui
                    let in_group = self.ed.sel_item == Some(i) || self.ed.extra_sel.contains(&i);
                    if in_group {
                        if let Some(old) = self.ed.sel_item.filter(|&o| o != i) { if !self.ed.extra_sel.contains(&old) { self.ed.extra_sel.push(old); } }
                        self.ed.extra_sel.retain(|&e| e != i);
                    } else {
                        self.ed.extra_sel.clear();
                    }
                    self.ed.sel_item = Some(i);
                    let group: Vec<(usize, Item)> = if h == Handle::Body { self.ed.extra_sel.iter().filter(|&&e| e < snapshot.len() && can(e)).map(|&e| (e, snapshot[e].clone())).collect() } else { Vec::new() };
                    self.ed.drag = Some(DragState { idx: i, handle: h, start: (px, py), orig: snapshot[i].clone(), group });
                }
                None => {
                    // depart dans le vide : rectangle de selection (Maj : s'ajoute a la selection actuelle)
                    let keep = ctx.input(|i| i.modifiers.shift || i.modifiers.command);
                    let base: Vec<usize> = if keep { self.ed.sel_item.into_iter().chain(self.ed.extra_sel.iter().copied()).collect() } else { Vec::new() };
                    if !keep { self.ed.sel_item = None; self.ed.extra_sel.clear(); }
                    self.ed.marquee = Some(((px, py), base));
                }
            }
        }
    }

    /// Glissement en cours : deplacement, redimensionnement ou rotation. Retourne les lignes d'aimantation trouvees (x, y).
    fn drag_items(&mut self, c: &Canvas) -> (Option<i32>, Option<i32>) {
        let Canvas { ctx, info, resp, .. } = *c;
        let snapshot = &c.snapshot;
        let k = c.view.k;
        let to_plane = |p: egui::Pos2| c.view.to_plane(p);
        let can = |i: usize| c.usable(i);
        let grid = if self.ed.snap { self.ed.snap_px.max(1) } else { 0 };
        let mut guides = (None, None);
        if let (Some(d), Some(pos)) = (&self.ed.drag, resp.interact_pointer_pos()) {
            let (px, py) = to_plane(pos);
            // Maj : redimensionnement proportionnel (le coin oppose reste fixe)
            let ratio = ctx.input(|i| i.modifiers.shift);
            let o = (d.orig.x, d.orig.y, d.orig.w, d.orig.h);
            // une ligne peut etre parfaitement horizontale ou verticale (cote nul) ; pas de mode proportionnel pour elle
            let min_side = if matches!(d.orig.kind, Kind::Shape { shape: bdauthor_core::cover::ShapeKind::Line, .. }) { 0 } else { 16 };
            let ratio = ratio && min_side > 0;
            // element tourne : deplacement de son rectangle englobant, redimensionnement dans ses axes
            let rotated = d.orig.is_rotated();
            let mut r = if d.handle == Handle::Rotate { o }
                else if rotated { dragged_rotated(&d.orig, d.handle, px - d.start.0, py - d.start.1, grid, min_side, ratio) }
                else if ratio { dragged_rect_ratio(o, d.handle, px - d.start.0, py - d.start.1, grid, 16) } else { dragged_rect(o, d.handle, px - d.start.0, py - d.start.1, grid, min_side) };
            let orig = d.orig.clone();
            let idx = d.idx;
            let group = d.group.clone();
            // poignee de rotation : angle de depart + angle parcouru autour du centre (Maj : pas de 15 degres ; sinon
            // aimantation a 0, 90, 180 et -90 degres a 3 degres pres, sauf avec Alt)
            let new_angle = (d.handle == Handle::Rotate).then(|| {
                let c = (orig.x as f64 + orig.w as f64 / 2.0, orig.y as f64 + orig.h as f64 / 2.0);
                let turn = bdauthor_core::rotate::handle_angle(c, (px as f64, py as f64)) - bdauthor_core::rotate::handle_angle(c, (d.start.0 as f64, d.start.1 as f64));
                let a = bdauthor_core::rotate::norm(orig.angle() + turn);
                if ctx.input(|i| i.modifiers.shift) { bdauthor_core::rotate::snap(a, 15.0) }
                else if !ctx.input(|i| i.modifiers.alt) && (a - bdauthor_core::rotate::snap(a, 90.0)).abs() <= 3.0 { bdauthor_core::rotate::snap(a, 90.0) }
                else { a }
            });
            // aimantation aux bords et centres de l'ecran et des autres elements visibles (Alt : desactivee) ; un element
            // tourne s'aimante par son rectangle englobant quand il est deplace (pas en redimensionnement)
            if self.ed.guide_snap && d.handle != Handle::Rotate && !(rotated && d.handle != Handle::Body) && !(ratio && !d.handle.is_side() && d.handle != Handle::Body) && !ctx.input(|i| i.modifiers.alt) {
                let others = snapshot.iter().enumerate().filter(|(j, _)| *j != idx && !group.iter().any(|g| g.0 == *j) && can(*j)).map(|(_, it)| it);
                let (xs, ys) = snap_lines(others);
                if rotated {
                    let mut t = orig.clone();
                    (t.x, t.y) = (r.0, r.1);
                    let bb = t.bbox();
                    let (b2, gx, gy) = snap_item_rect(Handle::Body, bb, &xs, &ys, (6.0 / k).round().max(1.0) as i32, min_side);
                    (t.x, t.y) = (t.x + b2.0 - bb.0, t.y + b2.1 - bb.1);
                    keep_in_plane(&mut t);
                    r = (t.x, t.y, t.w, t.h);
                    guides = (gx, gy);
                } else {
                    let (r2, gx, gy) = snap_item_rect(d.handle, r, &xs, &ys, (6.0 / k).round().max(1.0) as i32, min_side);
                    if d.handle == Handle::Body {
                        r = (r2.0.clamp(0, (1920 - r2.2).max(0)), r2.1.clamp(0, (1080 - r2.3).max(0)), r2.2, r2.3);
                    } else {
                        r = r2;
                    }
                    guides = (gx, gy);
                }
            }
            // ligne : une extremite tiree, l'autre fixe (aimantee sur les reperes et sur l'autre bout ; Maj : pas de 45 degres)
            let line_end = line_handles(&orig).filter(|_| d.handle != Handle::Body && d.handle != Handle::Rotate).map(|_| {
                let others = snapshot.iter().enumerate().filter(|(j, _)| *j != idx && can(*j)).map(|(_, it)| it);
                let (xs, ys) = snap_lines(others);
                // reperes des autres elements si l'aimantation est active ; l'autre extremite de la ligne attire toujours
                // (horizontale / verticale exacte), sauf avec Alt
                let (xs, ys) = if self.ed.guide_snap { (xs, ys) } else { (Vec::new(), Vec::new()) };
                let lines = (!ctx.input(|i| i.modifiers.alt)).then_some((&xs[..], &ys[..], (8.0 / k).round().max(1.0) as i32));
                let (m, gx, gy) = move_line_end(&orig, d.handle, px - d.start.0, py - d.start.1, grid, lines, ctx.input(|i| i.modifiers.shift));
                guides = (gx, gy);
                m
            });
            let (gdx, gdy) = (r.0 - orig.x, r.1 - orig.y);
            if let Some(dd) = info.design_mut(&mut self.model.designs) {
                if let (Some(it), Some(a)) = (dd.items.get_mut(idx), new_angle) {
                    if it.rot != a { it.rot = a; self.dirty = true; self.ed.edit_gen += 1; }
                } else if let (Some(it), Some(m)) = (dd.items.get_mut(idx), &line_end) {
                    (it.x, it.y, it.w, it.h) = (m.x, m.y, m.w, m.h);
                    it.kind = m.kind.clone();
                    self.dirty = true;
                    self.ed.edit_gen += 1;
                } else if let Some(it) = dd.items.get_mut(idx) {
                    set_rect(it, &orig, r);
                    self.dirty = true;
                    self.ed.edit_gen += 1;
                }
                for (gi, go) in &group {
                    if let Some(it) = dd.items.get_mut(*gi) {
                        (it.x, it.y) = (go.x + gdx, go.y + gdy);
                        keep_in_plane(it);
                    }
                }
            }
        }
        guides
    }

    /// Rectangle de selection en cours.
    fn drag_marquee(&mut self, c: &Canvas) {
        let Canvas { resp, painter, .. } = *c;
        let snapshot = &c.snapshot;
        let to_screen = |x: f32, y: f32| c.view.to_screen(x, y);
        let to_plane = |p: egui::Pos2| c.view.to_plane(p);
        let can = |i: usize| c.usable(i);
        if let (Some((s0, base)), Some(pos)) = (self.ed.marquee.clone(), resp.interact_pointer_pos()) {
            let (px, py) = to_plane(pos);
            let (x0, x1, y0, y1) = (s0.0.min(px), s0.0.max(px), s0.1.min(py), s0.1.max(py));
            let mut sel = base;
            for (i, it) in snapshot.iter().enumerate() {
                let (bx, by, bw, bh) = it.bbox();
                if can(i) && (bx as f32) < x1 && ((bx + bw) as f32) > x0 && (by as f32) < y1 && ((by + bh) as f32) > y0 && !sel.contains(&i) { sel.push(i); }
            }
            self.ed.sel_item = sel.pop();
            self.ed.extra_sel = sel;
            let r = Rect::from_two_pos(to_screen(x0, y0), to_screen(x1, y1));
            painter.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(120, 190, 255, 30));
            painter.rect_stroke(r, 0.0, Stroke::new(1.0_f32, Color32::from_rgb(120, 190, 255)));
        }
    }

    /// Clic : selection de l'element sous la souris (Maj : ajout ou retrait).
    fn click_select(&mut self, c: &Canvas) {
        let Canvas { ctx, resp, .. } = *c;
        let snapshot = &c.snapshot;
        let to_plane = |p: egui::Pos2| c.view.to_plane(p);
        let can = |i: usize| c.usable(i);
        if let Some(pos) = resp.interact_pointer_pos() {
            let (px, py) = to_plane(pos);
            let hit = hit_test_where(&snapshot, px, py, None, 0.0, &can).map(|h| h.0);
            if ctx.input(|i| i.modifiers.shift || i.modifiers.command) {
                // Maj+clic : ajoute ou retire l'element de la selection
                if let Some(h) = hit {
                    if self.ed.extra_sel.contains(&h) {
                        self.ed.extra_sel.retain(|&e| e != h);
                    } else if self.ed.sel_item == Some(h) {
                        self.ed.sel_item = self.ed.extra_sel.pop();
                    } else if self.ed.sel_item.is_none() {
                        self.ed.sel_item = Some(h);
                    } else {
                        self.ed.extra_sel.push(h);
                    }
                }
            } else {
                self.ed.sel_item = hit;
                self.ed.extra_sel.clear();
            }
        }
    }

        // clic droit : selection de l'element sous la souris et menu contextuel
    fn secondary_select(&mut self, c: &Canvas) {
        let Canvas { resp, .. } = *c;
        let snapshot = &c.snapshot;
        let to_plane = |p: egui::Pos2| c.view.to_plane(p);
        let can = |i: usize| c.usable(i);
        if let Some(pos) = resp.interact_pointer_pos() {
            let (px, py) = to_plane(pos);
            let hit = hit_test_where(&snapshot, px, py, None, 0.0, &can).map(|h| h.0);
            if hit.map_or(true, |h| self.ed.sel_item != Some(h) && !self.ed.extra_sel.contains(&h)) {
                self.ed.sel_item = hit;
                self.ed.extra_sel.clear();
            }
            self.ed.drag = None;
        }
    }

    /// Menu contextuel de l'element selectionne.
    fn context_menu(&mut self, c: &Canvas) {
        let Canvas { info, resp, .. } = *c;
        let can = |i: usize| c.usable(i);
        if let Some(s) = self.ed.sel_item.filter(|&s| can(s)) {
            let mut act = None;
            resp.context_menu(|ui| act = item_menu(ui));
            if let (Some(dup), Some(d)) = (act, info.design_mut(&mut self.model.designs)) {
                self.ed.sel_item = item_edit(d, s, dup);
                self.bump();
            }
        }
    }

    /// Clavier : fleches (deplacer) et Suppr.
    fn keyboard_edit(&mut self, c: &Canvas) {
        let Canvas { ctx, info, .. } = *c;
        let can = |i: usize| c.usable(i);
        let (dx, dy, del) = ctx.input(|i| {
            let step = if i.modifiers.shift { 10 } else { 1 };
            let mut dx = 0;
            let mut dy = 0;
            if i.key_pressed(Key::ArrowLeft) { dx -= step; }
            if i.key_pressed(Key::ArrowRight) { dx += step; }
            if i.key_pressed(Key::ArrowUp) { dy -= step; }
            if i.key_pressed(Key::ArrowDown) { dy += step; }
            (dx, dy, i.key_pressed(Key::Delete))
        });
        let mut all: Vec<usize> = self.ed.extra_sel.clone();
        all.extend(self.ed.sel_item);
        if let (Some(s), Some(d)) = (self.ed.sel_item, info.design_mut(&mut self.model.designs)) {
            if del && s < d.items.len() {
                all.sort_unstable();
                all.dedup();
                for &k in all.iter().rev() { if k < d.items.len() && can(k) { d.items.remove(k); } }
                d.prune_nav();
                self.ed.sel_item = None;
                self.ed.extra_sel.clear();
                self.bump();
            } else if dx != 0 || dy != 0 {
                for &k in &all {
                    if k < d.items.len() && can(k) {
                        let it = &mut d.items[k];
                        (it.x, it.y) = (it.x + dx, it.y + dy);
                        keep_in_plane(it);
                    }
                }
                self.bump();
            }
        }
    }

    /// Cadres, poignees et reperes des elements.
    fn draw_frames(&self, c: &Canvas, overlapping: &[usize], covered: &[usize]) {
        let Canvas { ctx, info, painter, .. } = *c;
        let k = c.view.k;
        let to_screen = |x: f32, y: f32| c.view.to_screen(x, y);
        if let Some(d) = info.design(&self.model.designs) {
            for (i, it) in d.items.iter().enumerate() {
                if d.item_hidden(i) { continue; }
                let r = Rect::from_min_max(to_screen(it.x as f32, it.y as f32), to_screen((it.x + it.w) as f32, (it.y + it.h) as f32));
                // cadre a l'ecran : ses quatre coins (tournes avec l'element), et le rectangle qui l'englobe
                let quad: Vec<egui::Pos2> = item_corners(it).iter().map(|&(x, y)| to_screen(x, y)).collect();
                let tilted = it.is_rotated();
                let r_box = if tilted { Rect::from_points(&quad) } else { r };
                // contour du cadre (tourne ou non), voile et contours de mise en garde
                let outline = |painter: &egui::Painter, shrink: f32, st: Stroke| {
                    if tilted {
                        let c = r_box.center();
                        let pts: Vec<egui::Pos2> = quad.iter().map(|p| *p + (c - *p).normalized() * shrink * std::f32::consts::SQRT_2).collect();
                        painter.add(egui::Shape::closed_line(pts, st));
                    } else {
                        painter.rect_stroke(r.shrink(shrink), 0.0, st);
                    }
                };
                let fill = |painter: &egui::Painter, col: Color32| {
                    if tilted { painter.add(egui::Shape::convex_polygon(quad.clone(), col, Stroke::NONE)); } else { painter.rect_filled(r, 0.0, col); }
                };
                let selected = self.ed.sel_item == Some(i);
                let col = kind_color(&it.kind);
                let multi = !self.ed.extra_sel.is_empty() && (selected || self.ed.extra_sel.contains(&i));
                if multi {
                    // selection multiple : contour en tirets sur chaque element (fond sombre + tirets clairs : visible sur tout decor)
                    let pts = [quad[0], quad[1], quad[2], quad[3], quad[0]];
                    painter.add(egui::Shape::line(pts.to_vec(), Stroke::new(3.0_f32, Color32::from_black_alpha(170))));
                    painter.extend(egui::Shape::dashed_line(&pts, Stroke::new(2.0_f32, Color32::WHITE), 7.0, 5.0));
                } else if selected && self.ed.preview_pulse > 0 {
                    // animation en cours dans l'apercu : ni voile ni cadre epais (ils la cacheraient), un contour fin seulement
                    outline(&painter, 0.0, Stroke::new(1.0_f32, Color32::from_white_alpha(140)));
                } else if let (true, Some((a, z))) = (selected, line_ends(it)) {
                    // ligne selectionnee : son trait en surbrillance (pas de cadre)
                    let (a, z) = (to_screen(a.0 as f32, a.1 as f32), to_screen(z.0 as f32, z.1 as f32));
                    painter.line_segment([a, z], Stroke::new(4.0_f32, Color32::from_black_alpha(150)));
                    painter.line_segment([a, z], Stroke::new(1.5_f32, Color32::WHITE));
                } else if selected {
                    if self.cfg.page_veil { fill(&painter, Color32::from_rgba_unmultiplied(255, 255, 255, 28)); }
                    outline(&painter, 0.0, Stroke::new(2.5_f32, Color32::WHITE));
                } else {
                    outline(&painter, 0.0, Stroke::new(1.0_f32, col));
                }
                if overlapping.contains(&i) {
                    // chevauchement : contour rouge qui clignote (la page se redessine tant qu'il y en a)
                    if (ctx.input(|inp| inp.time) * 2.5) as i64 % 2 == 0 {
                        fill(&painter, Color32::from_rgba_unmultiplied(230, 40, 40, 40));
                        outline(&painter, 1.5, Stroke::new(3.5_f32, Color32::from_rgb(235, 40, 40)));
                    }
                    ctx.request_repaint_after(std::time::Duration::from_millis(200));
                } else if covered.contains(&i) {
                    // texte sous / sur un bouton : contour orange qui clignote
                    if (ctx.input(|inp| inp.time) * 2.5) as i64 % 2 == 0 {
                        outline(&painter, 1.5, Stroke::new(3.0_f32, Color32::from_rgb(245, 160, 40)));
                    }
                    ctx.request_repaint_after(std::time::Duration::from_millis(200));
                }
                if let Kind::Slot { start, .. } = it.kind {
                    let shown = match it.fixed_video() {
                        Some(v) => match start { Some(t) => format!("V{} @{}", v + 1, mmss(t)), None => format!("V{}", v + 1) },
                        None => "?".to_string(),
                    };
                    let shown = if it.link().is_some() { format!("{shown} →") } else { shown };
                    painter.text(r_box.min + vec2(3.0, 2.0), egui::Align2::LEFT_TOP, shown, egui::FontId::proportional(14.0), col);
                }
                if let Kind::Image { frame: Some(f), .. } = it.kind {
                    let shown = match f.video { Some(v) => format!("V{} @{}", v + 1, mmss(f.at)), None => "?".to_string() };
                    painter.text(r_box.min + vec2(3.0, 2.0), egui::Align2::LEFT_TOP, shown, egui::FontId::proportional(14.0), col);
                }
                if let (true, false, Some((a, z))) = (selected, multi, line_ends(it)) {
                    // ligne : deux poignees, une a chaque extremite (comme dans l'editeur de jaquette)
                    for p in [a, z] {
                        let c = to_screen(p.0 as f32, p.1 as f32);
                        painter.rect_filled(Rect::from_center_size(c, vec2(10.0, 10.0)), 1.0, Color32::WHITE);
                        painter.rect_stroke(Rect::from_center_size(c, vec2(10.0, 10.0)), 1.0, Stroke::new(1.0_f32, Color32::BLACK));
                    }
                } else if selected && !multi {
                    // poignee de rotation : un rond relie au milieu du bord le plus proche
                    let (hx, hy) = rotate_handle(it, 12.0 / k);
                    let (fx, fy) = rotate_handle_base(it, 12.0 / k);
                    let (hc, base) = (to_screen(hx, hy), to_screen(fx, fy));
                    painter.line_segment([base, hc], Stroke::new(3.0_f32, Color32::from_black_alpha(150)));
                    painter.line_segment([base, hc], Stroke::new(1.5_f32, Color32::WHITE));
                    painter.circle(hc, 6.0, Color32::WHITE, Stroke::new(1.0_f32, Color32::BLACK));
                    let (corners, sides): (Vec<egui::Pos2>, Vec<egui::Pos2>) = if tilted {
                        // element tourne : poignees sur son cadre tourne
                        let p = |u: f32, v: f32| { let (x, y) = item_point(it, u, v); to_screen(x, y) };
                        (vec![p(0.0, 0.0), p(1.0, 0.0), p(0.0, 1.0), p(1.0, 1.0)], vec![p(0.5, 0.0), p(0.5, 1.0), p(0.0, 0.5), p(1.0, 0.5)])
                    } else {
                        // poignees rentrees dans le plan si l'element touche un bord (meme calcul que la detection)
                        let (hl, ht, hr, hb) = handle_edges(it, 6.0 / k);
                        let hrect = Rect::from_min_max(to_screen(hl, ht), to_screen(hr, hb));
                        (vec![hrect.left_top(), hrect.right_top(), hrect.left_bottom(), hrect.right_bottom()], vec![hrect.center_top(), hrect.center_bottom(), hrect.left_center(), hrect.right_center()])
                    };
                    for c in corners {
                        painter.rect_filled(Rect::from_center_size(c, vec2(9.0, 9.0)), 1.0, Color32::WHITE);
                    }
                    // poignees des cotes (redimensionnement dans un seul sens)
                    for c in sides {
                        painter.rect_filled(Rect::from_center_size(c, vec2(7.0, 7.0)), 1.0, Color32::from_gray(225));
                    }
                }
            }
        }
    }

    /// Liens de navigation choisis a la main depuis l'element selectionne (fleches colorees comme les noms Haut / Bas / Gauche / Droite).
    fn draw_nav_links(&self, c: &Canvas) {
        let Canvas { info, painter, .. } = *c;
        let to_screen = |x: f32, y: f32| c.view.to_screen(x, y);
        if let (Some(s), true) = (self.ed.sel_item, self.ed.extra_sel.is_empty()) {
            if let Some(d) = info.design(&self.model.designs) {
                if let Some(from) = d.items.get(s) {
                    let c = |it: &Item| to_screen(it.x as f32 + it.w as f32 / 2.0, it.y as f32 + it.h as f32 / 2.0);
                    for dir in 0..4 {
                        if let NavLink::Item(id) = from.nav.get(dir) {
                            if let Some(to) = d.item_by_id(id).and_then(|t| d.items.get(t)) {
                                let (a, b) = (c(from), c(to));
                                painter.arrow(a, b - a, Stroke::new(2.5_f32, NAV_COLORS[dir]));
                            }
                        }
                    }
                }
            }
        }
    }

    /// Curseur selon la poignee ou l'element sous la souris.
    fn hover_cursor(&self, c: &Canvas) {
        let Canvas { ctx, resp, .. } = *c;
        let snapshot = &c.snapshot;
        let k = c.view.k;
        let to_plane = |p: egui::Pos2| c.view.to_plane(p);
        let can = |i: usize| c.usable(i);
        if let Some(pos) = resp.hover_pos() {
            let (px, py) = to_plane(pos);
            // en selection multiple : pas de poignees de redimensionnement
            let prio = if self.ed.extra_sel.is_empty() { self.ed.sel_item } else { None };
            let line_sel = prio.and_then(|i| snapshot.get(i)).and_then(line_handles).is_some();
            let tilted_sel = prio.and_then(|i| snapshot.get(i)).is_some_and(|it| it.is_rotated());
            match hit_test_where(&snapshot, px, py, prio, 12.0 / k, &can) {
                Some((i, h)) if h != Handle::Body && line_sel && Some(i) == prio => ctx.set_cursor_icon(egui::CursorIcon::Crosshair),
                Some((_, Handle::Rotate)) => ctx.set_cursor_icon(egui::CursorIcon::Alias),
                Some((i, h)) if h != Handle::Body && tilted_sel && Some(i) == prio => ctx.set_cursor_icon(egui::CursorIcon::Move),
                Some((_, Handle::TopLeft)) | Some((_, Handle::BottomRight)) => ctx.set_cursor_icon(egui::CursorIcon::ResizeNwSe),
                Some((_, Handle::TopRight)) | Some((_, Handle::BottomLeft)) => ctx.set_cursor_icon(egui::CursorIcon::ResizeNeSw),
                Some((_, Handle::Left)) | Some((_, Handle::Right)) => ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal),
                Some((_, Handle::Top)) | Some((_, Handle::Bottom)) => ctx.set_cursor_icon(egui::CursorIcon::ResizeVertical),
                Some((_, Handle::Body)) => ctx.set_cursor_icon(egui::CursorIcon::Grab),
                None => {}
            }
        }
    }
}
