//! Feuille de la jaquette ou de l'etiquette : apercu, zoom, regles, reperes et gestes a la souris sur les elements.
use super::*;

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

/// Place de la feuille a l'ecran.
#[derive(Clone, Copy)]
struct SheetView {
    viewport: Rect,
    /// coin haut gauche de la feuille, fond perdu compris
    origin: egui::Pos2,
    /// points par mm
    k: f32,
    /// fond perdu (mm) : les elements sont places depuis le coin de la feuille rognee
    bleed: f32,
}

impl SheetView {
    fn to_screen(&self, x: f64, y: f64) -> egui::Pos2 {
        pos2(self.origin.x + (x as f32 + self.bleed) * self.k, self.origin.y + (y as f32 + self.bleed) * self.k)
    }

    fn to_mm(&self, p: egui::Pos2) -> (f64, f64) {
        (((p.x - self.origin.x) / self.k - self.bleed) as f64, ((p.y - self.origin.y) / self.k - self.bleed) as f64)
    }

    /// Cadre tourne d'un element a l'ecran : coins haut gauche, haut droit, bas droit, bas gauche
    fn quad(&self, it: &CoverItem) -> [egui::Pos2; 4] {
        let to_screen = |x: f64, y: f64| self.to_screen(x, y);
        bdauthor_core::rotate::corners((it.x, it.y, it.w, it.h), item_angle(it)).map(|(x, y)| to_screen(x, y))
    }

    /// Point (u, v) du cadre a plat (fractions), une fois tourne, a l'ecran
    fn spot(&self, it: &CoverItem, u: f64, v: f64) -> egui::Pos2 {
        let (x, y) = bdauthor_core::rotate::frame_point((it.x, it.y, it.w, it.h), item_angle(it), u, v);
        self.to_screen(x, y)
    }

    /// Poignees de redimensionnement (numero, position ecran) : coins, puis milieux des bords assez longs a l'ecran
    fn handle_spots(&self, it: &CoverItem) -> Vec<(u8, egui::Pos2)> {
        let SheetView { k, .. } = *self;
        let spot = |it: &CoverItem, x: f64, y: f64| self.spot(it, x, y);
        let mut v = vec![(1u8, spot(it, 0.0, 0.0)), (2, spot(it, 1.0, 0.0)), (3, spot(it, 0.0, 1.0)), (4, spot(it, 1.0, 1.0))];
        if it.h as f32 * k >= EDGE_HANDLE_MIN { v.extend([(7u8, spot(it, 0.0, 0.5)), (8, spot(it, 1.0, 0.5))]); }
        if it.w as f32 * k >= EDGE_HANDLE_MIN { v.extend([(9u8, spot(it, 0.5, 0.0)), (10, spot(it, 0.5, 1.0))]); }
        v
    }

    /// Poignee de rotation (et pied de sa tige) : au-dessus du milieu du bord haut dans le sens de l'element, ou sous le bord bas
    /// si elle sortirait de la vue
    fn rot_handle(&self, it: &CoverItem) -> (egui::Pos2, egui::Pos2) {
        let SheetView { viewport, .. } = *self;
        let spot = |it: &CoverItem, x: f64, y: f64| self.spot(it, x, y);
        let c = spot(it, 0.5, 0.5);
        let out = |b: egui::Pos2| { let d = b - c; let n = if d.length() > 0.5 { d.normalized() } else { vec2(0.0, -1.0) }; b + n * ROTATE_HANDLE_PX };
        let (top, bot) = (spot(it, 0.5, 0.0), spot(it, 0.5, 1.0));
        let h = out(top);
        if viewport.contains(h) { (h, top) } else { (out(bot), bot) }
    }

    /// Poignee sous le pointeur de l'element selectionne (coins 1..4, bords 7..10, rotation 11), 0 sinon
    fn handle_at(&self, p: egui::Pos2, it: &CoverItem) -> u8 {
        let to_screen = |x: f64, y: f64| self.to_screen(x, y);
        let handle_spots = |it: &CoverItem| self.handle_spots(it);
        let rot_handle = |it: &CoverItem| self.rot_handle(it);
        if let Some((a, b)) = it.line_ends() {
            let (sa, sb) = (to_screen(a.0, a.1), to_screen(b.0, b.1));
            return if sa.distance(p) <= HANDLE_PX { 5 } else if sb.distance(p) <= HANDLE_PX { 6 } else { 0 };
        }
        if rot_handle(it).0.distance(p) <= HANDLE_PX { return 11; }
        handle_spots(it).into_iter().find(|(_, c)| c.distance(p) <= HANDLE_PX).map_or(0, |(h, _)| h)
    }

    /// Element utilisable au premier plan sous le point `p`.
    fn hit(&self, p: egui::Pos2, items: &[CoverItem], layers: &[CoverLayer]) -> Option<usize> {
        let SheetView { viewport, k, .. } = *self;
        let to_screen = |x: f64, y: f64| self.to_screen(x, y);
        let to_mm = |p: egui::Pos2| self.to_mm(p);
        let usable = |it: &CoverItem| usable(layers, it);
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
    }
}

/// Element dont le calque n'est ni masque ni verrouille.
fn usable(layers: &[CoverLayer], it: &CoverItem) -> bool {
    let (v, l) = layer_state(layers, it.layer);
    v && !l
}

/// Ce qu'il faut aux gestes et a la surcouche, pour une image de l'interface.
struct Sheet<'a> {
    ctx: &'a egui::Context,
    resp: &'a egui::Response,
    painter: &'a egui::Painter,
    view: SheetView,
    /// pointeur, s'il est dans la vue
    hover_vp: Option<egui::Pos2>,
    layers: Vec<CoverLayer>,
    selection: Vec<usize>,
    /// element selectionne, s'il est seul
    sel: Option<usize>,
    vars: &'a BTreeMap<String, String>,
}

impl App {
    /// Feuille de la jaquette ou de l'etiquette : barre de vue, apercu, regles, et gestes sur les elements.
    pub(super) fn sheet_central(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, doc: &mut dyn SheetDoc) {
        // apercu regenere quand le document, les champs automatiques ou la finesse necessaire ont change
        let vars = self.cover_vars();
        if vars != self.cover.vars_seen {
            self.cover.vars_seen = vars.clone();
            self.cover.edit_gen += 1;
        }
        let (sw, sh) = doc.sheet_mm();
        let bleed = doc.bleed_mm() as f32;
        let avail = ui.available_size();
        let area = vec2(avail.x, (avail.y - 54.0).max(120.0));
        let vp_size = vec2((area.x - RULER_W).max(50.0), (area.y - RULER_H).max(50.0));
        // echelle « page entiere dans la fenetre » (points par mm) ; le zoom la multiplie
        let k0 = ((vp_size.x - 16.0) / sw as f32).min((vp_size.y - 16.0) / sh as f32).max(0.2);
        let real = 96.0_f32 / 25.4; // points par mm a la taille reelle (ecran a 96 dpi)
        self.sheet_toolbar(ui, k0, real);
        let (resp, full_painter) = ui.allocate_painter(area, Sense::click_and_drag());
        let full = resp.rect;
        let viewport = Rect::from_min_max(full.min + vec2(RULER_W, RULER_H), full.max);
        let (skip_input, hover_vp) = self.sheet_navigation(ctx, &resp, viewport);
        let k = k0 * self.cover.zoom;
        let half = (viewport.size() + vec2(sw as f32 * k, sh as f32 * k)) * 0.5 - vec2(40.0, 40.0);
        self.cover.pan = vec2(self.cover.pan.x.clamp(-half.x.max(0.0), half.x.max(0.0)), self.cover.pan.y.clamp(-half.y.max(0.0), half.y.max(0.0)));
        let rect = Rect::from_center_size(viewport.center() + self.cover.pan, vec2(sw as f32 * k, sh as f32 * k));
        let tex_rect = self.render_preview(ctx, &*doc, &vars, viewport, rect, k);
        let painter = full_painter.with_clip_rect(viewport);
        let bg = self.cfg.cover_bg;
        painter.rect_filled(viewport, 0.0, Color32::from_rgba_unmultiplied(bg[0], bg[1], bg[2], bg[3]));
        match &self.cover.tex {
            Some(t) => painter.image(t.id(), tex_rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE),
            None => painter.rect_filled(rect, 0.0, Color32::from_gray(30)),
        };
        let view = SheetView { viewport, origin: rect.min, k, bleed };
        self.draw_guides(&painter, &*doc, view);
        let selection = self.cover_selection(doc.items().len());
        // un seul element selectionne : poignees de redimensionnement
        let sel = if selection.len() == 1 { Some(selection[0]) } else { None };
        self.draw_rulers(&full_painter, full, &*doc, view, &selection, hover_vp);
        let layers = doc.layers().clone();
        let s = Sheet { ctx, resp: &resp, painter: &painter, view, hover_vp, layers, selection, sel, vars: &vars };
        self.draw_items(&s, &*doc);
        self.sheet_cursor(&s, &*doc);
        let tgeom = self.sheet_press(ui, &s, doc, skip_input);
        let dragged = resp.dragged() && !skip_input;
        let mut snapped = (None, None);
        if dragged {
            // l'une ou l'autre, selon la poignee tiree
            let (a, b) = (self.drag_sheet_item(&s, doc), self.drag_line_end(&s, doc));
            snapped = (a.0.or(b.0), a.1.or(b.1));
            self.drag_sheet_marquee(&s, doc);
        }
        self.draw_grid(&painter, &*doc, view, snapped);
        if resp.drag_stopped() { self.cover.drag = None; self.cover.marquee = None; }
        if self.cover_text_on_sheet(ctx, &resp, &painter, doc, &tgeom, viewport, &|x, y| view.to_screen(x, y)) { self.cover_changed(); }
        // fin de l'edition sur la feuille : l'apercu rend le clavier (fleches, Suppr... pour les elements)
        if self.cover.text_edit.is_none() && resp.has_focus() { resp.surrender_focus(); }
        if self.cover_keys(ctx, doc) { self.cover_changed(); }
        let pos_txt = hover_vp.map(|p| { let (x, y) = view.to_mm(p); if self.cover.inch { format!("X {:.2} in   Y {:.2} in   ·   ", x / 25.4, y / 25.4) } else { format!("X {x:.1} mm   Y {y:.1} mm   ·   ") } }).unwrap_or_default();
        ui.label(egui::RichText::new(trf!("{}Drag: move · corners: resize (Shift: proportional) · rectangle or Shift+click: multiple selection · double-click a text: type on the sheet · arrows: move by 0.5 mm (Shift 5 mm, Ctrl 0.1 mm) · Alt: no snapping · Ctrl+C/X/V · Del · Ctrl+Z / Ctrl+Y", pos_txt)).weak());
    }

    /// Barre au-dessus de la feuille : zoom, unite, aimantation et couleurs de l'editeur. `k0` : echelle « page entiere », `real` : taille
    /// reelle (points par mm).
    fn sheet_toolbar(&mut self, ui: &mut egui::Ui, k0: f32, real: f32) {
        ui.horizontal(|ui| {
            let z = self.cover.zoom;
            if ui.small_button("−").on_hover_text(tr("Zoom out")).clicked() { let nz = (z / 1.25).max(0.25); self.cover.pan *= nz / z; self.cover.zoom = nz; }
            if ui.small_button("+").on_hover_text(tr("Zoom in")).clicked() { let nz = (z * 1.25).min(16.0); self.cover.pan *= nz / z; self.cover.zoom = nz; }
            if ui.small_button(tr("Fit")).on_hover_text(tr("Whole sheet in the window")).clicked() { self.cover.zoom = 1.0; self.cover.pan = egui::Vec2::ZERO; }
            if ui.small_button("1:1").on_hover_text(tr("Actual size (approximate: screen assumed at 96 dpi)")).clicked() { self.cover.zoom = (real / k0).clamp(0.25, 16.0); self.cover.pan = egui::Vec2::ZERO; }
            ui.label(format!("{:.0} %", k0 * self.cover.zoom / real * 100.0)).on_hover_text(tr("100% = actual size"));
            ui.separator();
            ui.selectable_value(&mut self.cover.inch, false, "mm");
            ui.selectable_value(&mut self.cover.inch, true, "pouces");
            ui.separator();
            ui.checkbox(&mut self.cover.snap, tr("Snap")).on_hover_text(tr("While moving or resizing, the edges and centers snap to the guides of the sheet and to the other visible items (magenta lines). Alt: temporarily off."));
            ui.checkbox(&mut self.cover.grid, tr("Grid")).on_hover_text(tr("Moved and resized edges snap to a grid of this step (Alt: temporarily off)"));
            if self.cover.grid {
                let (mut v, unit, spd) = if self.cover.inch { (self.cover.grid_mm / 25.4, " in", 0.005) } else { (self.cover.grid_mm, " mm", 0.1) };
                if ui.add(egui::DragValue::new(&mut v).range(0.02..=100.0).speed(spd).suffix(unit)).on_hover_text(tr("Grid step")).changed() {
                    self.cover.grid_mm = (if self.cover.inch { v * 25.4 } else { v }).clamp(0.5, 100.0);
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
    }

    /// Zoom et deplacement de la vue. Retourne (la souris deplace la vue : ni clic ni glissement d'element, pointeur dans la vue).
    fn sheet_navigation(&mut self, ctx: &egui::Context, resp: &egui::Response, viewport: Rect) -> (bool, Option<egui::Pos2>) {
        // deplacement (clic molette, clic droit maintenu ou Espace + bouton gauche) et zoom a la molette, centre sur le curseur
        // en edition du texte sur la feuille, la feuille a le focus clavier : seuls les boutons de la souris deplacent la vue
        let sheet_focus = self.cover.text_edit.is_some() && ctx.memory(|m| m.has_focus(resp.id));
        let panning = (resp.hovered() || self.cover.panning)
            && ((!ctx.wants_keyboard_input() && ctx.input(|i| i.key_down(Key::Space) && i.pointer.primary_down()))
                || ((!ctx.wants_keyboard_input() || sheet_focus) && ctx.input(|i| i.pointer.middle_down() || i.pointer.secondary_down())));
        let skip_input = panning || self.cover.panning;
        self.cover.panning = panning;
        if panning {
            self.cover.pan += ctx.input(|i| i.pointer.delta());
            ctx.set_cursor_icon(CursorIcon::Grabbing);
        }
        let hover_vp = resp.hover_pos().filter(|p| viewport.contains(*p));
        if let Some(ptr) = hover_vp {
            let (scroll, zd) = ctx.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            let f = (scroll * 0.0015).exp() * zd;
            if (f - 1.0).abs() > 1e-4 {
                let z = self.cover.zoom;
                let nz = (z * f).clamp(0.25, 16.0);
                let c0 = viewport.center() + self.cover.pan;
                self.cover.pan = (ptr - (ptr - c0) * (nz / z)) - viewport.center();
                self.cover.zoom = nz;
                ctx.input_mut(|i| i.smooth_scroll_delta = egui::Vec2::ZERO);
            }
        }
        (skip_input, hover_vp)
    }

    /// Redessine l'apercu quand le document, la vue ou la finesse necessaire ont change. Retourne la place de l'image a l'ecran.
    fn render_preview(&mut self, ctx: &egui::Context, doc: &dyn SheetDoc, vars: &BTreeMap<String, String>, viewport: Rect, rect: Rect, k: f32) -> Rect {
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
            let (z0, t0) = ctx.data(|d| d.get_temp::<(f32, f64)>(id)).unwrap_or((self.cover.zoom, f64::NEG_INFINITY));
            let t = if (z0 - self.cover.zoom).abs() > 1e-6 { now } else { t0 };
            ctx.data_mut(|d| d.insert_temp(id, (self.cover.zoom, t)));
            let left = 0.15 - (now - t);
            let wait = left > 0.0 && self.cover.edit_gen == self.cover.preview_gen && self.cover.tex.is_some();
            if wait && (self.cover.tex_dpi != want_dpi || !cur.as_ref().is_some_and(covers)) { ctx.request_repaint_after(std::time::Duration::from_secs_f64(left + 0.01)); }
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
                match &mut self.cover.tex {
                    Some(t) => t.set(ci, egui::TextureOptions::LINEAR),
                    None => self.cover.tex = Some(ctx.load_texture("jaquette", ci, egui::TextureOptions::LINEAR)),
                }
                ctx.data_mut(|dd| dd.insert_temp(tex_id, (d.key.1, ox, oy, img.width as i32, img.height as i32)));
                self.cover.preview_gen = d.key.0;
                self.cover.tex_dpi = d.key.1;
            }
            // demande terminee ; en cas d'echec elle reste notee pour ne pas etre relancee en boucle
            let mut last = worker.last.lock().unwrap();
            if ok && *last == Some(d.key) { *last = None; }
        }
        let cur: Option<(u32, i32, i32, i32, i32)> = ctx.data(|d| d.get_temp(tex_id));
        let stale = self.cover.edit_gen != self.cover.preview_gen || self.cover.tex.is_none() || self.cover.tex_dpi != want_dpi || !cur.as_ref().is_some_and(covers);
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
                    let key = (self.cover.edit_gen, want_dpi, want);
                    let mut last = worker.last.lock().unwrap();
                    if *last != Some(key) {
                        let layout = doc.layout_with(want_dpi, &base, &vars);
                        if worker.tx.lock().unwrap().send(SheetJob { key, layout, ctx: ctx.clone() }).is_ok() { *last = Some(key); }
                    }
                } else if let Ok((mut img, _)) = r.render_sheet_region(&*doc, want_dpi, &base, &vars, None) {
                    if let Some(p) = &proof { p.apply(&mut img); }
                    let ci = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.data);
                    match &mut self.cover.tex {
                        Some(t) => t.set(ci, egui::TextureOptions::LINEAR),
                        None => self.cover.tex = Some(ctx.load_texture("jaquette", ci, egui::TextureOptions::LINEAR)),
                    }
                    ctx.data_mut(|d| d.insert_temp(tex_id, (want_dpi, 0, 0, 0, 0)));
                    self.cover.preview_gen = self.cover.edit_gen;
                    self.cover.tex_dpi = want_dpi;
                }
            }
            if !region_mode { self.cover.preview_gen = self.cover.edit_gen; self.cover.tex_dpi = want_dpi; }
        }
        match ctx.data(|d| d.get_temp::<(u32, i32, i32, i32, i32)>(tex_id)) {
            Some((d, x, y, w, h)) if w > 0 => {
                let f = 25.4 / d as f32 * k;
                Rect::from_min_size(rect.min + vec2(x as f32 * f, y as f32 * f), vec2(w as f32 * f, h as f32 * f))
            }
            _ => rect,
        }
    }

    /// Reperes de la feuille et zone de securite.
    fn draw_guides(&self, painter: &egui::Painter, doc: &dyn SheetDoc, view: SheetView) {
        let SheetView { k, .. } = view;
        let to_screen = |x: f64, y: f64| view.to_screen(x, y);
        // reperes : feuille rognee, pliages, cercles
        let gc = self.cfg.cover_guide;
        let guide = Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(gc[0], gc[1], gc[2], gc[3]));
        let (rects, lines, circles) = doc.guides();
        for (x, y, w, h) in rects { painter.rect_stroke(Rect::from_min_max(to_screen(x, y), to_screen(x + w, y + h)), 0.0, guide); }
        for (x1, y1, x2, y2) in lines { painter.line_segment([to_screen(x1, y1), to_screen(x2, y2)], guide); }
        for (cx, cy, r) in circles { painter.circle_stroke(to_screen(cx, cy), r as f32 * k, guide); }
        // zone de securite
        if self.cover.safe {
            let orange = Stroke::new(1.0_f32, Color32::from_rgb(255, 170, 60));
            let (srects, scircles) = doc.safe_guides();
            for (x, y, w, h) in srects {
                let pts = [to_screen(x, y), to_screen(x + w, y), to_screen(x + w, y + h), to_screen(x, y + h), to_screen(x, y)];
                painter.extend(egui::Shape::dashed_line(&pts, orange, 6.0, 4.0));
            }
            for (cx, cy, r) in scircles { painter.circle_stroke(to_screen(cx, cy), r as f32 * k, orange); }
        }
    }

    /// Regles graduees (mm ou pouces), zero au coin haut gauche de la feuille rognee ; reperes du pointeur et de la selection.
    fn draw_rulers(&self, full_painter: &egui::Painter, full: Rect, doc: &dyn SheetDoc, view: SheetView, selection: &[usize], hover_vp: Option<egui::Pos2>) {
        let SheetView { viewport, origin, k, bleed } = view;
        let to_screen = |x: f64, y: f64| view.to_screen(x, y);
        let top = Rect::from_min_max(pos2(viewport.min.x, full.min.y), pos2(viewport.max.x, viewport.min.y));
        let left = Rect::from_min_max(pos2(full.min.x, viewport.min.y), pos2(viewport.min.x, viewport.max.y));
        let band = if selection.is_empty() { None } else {
            let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
            for &i in selection { let (bx, by, bw, bh) = item_bbox(&doc.items()[i]); x0 = x0.min(bx); y0 = y0.min(by); x1 = x1.max(bx + bw); y1 = y1.max(by + bh); }
            Some((to_screen(x0, y0), to_screen(x1, y1)))
        };
        draw_ruler(&full_painter, top, true, origin.x + bleed * k, k, self.cover.inch, hover_vp.map(|p| p.x), band.map(|b| (b.0.x, b.1.x)));
        draw_ruler(&full_painter, left, false, origin.y + bleed * k, k, self.cover.inch, hover_vp.map(|p| p.y), band.map(|b| (b.0.y, b.1.y)));
        let corner = Rect::from_min_max(full.min, viewport.min);
        full_painter.rect_filled(corner, 0.0, Color32::from_gray(38));
        full_painter.text(corner.center(), egui::Align2::CENTER_CENTER, if self.cover.inch { "in" } else { "mm" }, egui::FontId::proportional(9.0), Color32::from_gray(190));
    }

    /// Cadres des elements : poignees pour un element seul, tirets pour une selection multiple ; une ligne n'a que ses deux extremites.
    fn draw_items(&self, s: &Sheet, doc: &dyn SheetDoc) {
        let Sheet { painter, sel, .. } = *s;
        let layers = &s.layers;
        let selection = &s.selection;
        let to_screen = |x: f64, y: f64| s.view.to_screen(x, y);
        let quad = |it: &CoverItem| s.view.quad(it);
        let handle_spots = |it: &CoverItem| s.view.handle_spots(it);
        let rot_handle = |it: &CoverItem| s.view.rot_handle(it);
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
    }

    /// Curseur selon la poignee ou l'element sous la souris.
    fn sheet_cursor(&self, s: &Sheet, doc: &dyn SheetDoc) {
        let Sheet { ctx, hover_vp, sel, .. } = *s;
        let layers = &s.layers;
        let handle_at = |p: egui::Pos2, it: &CoverItem| s.view.handle_at(p, it);
        let hit = |p: egui::Pos2, items: &[CoverItem]| s.view.hit(p, items, layers);
        let usable = |it: &CoverItem| usable(layers, it);
        // element tourne : les fleches de redimensionnement n'auraient pas le bon sens
        let tilted_sel = sel.and_then(|i| doc.items().get(i)).is_some_and(|it| bdauthor_core::rotate::is_rotated(it.rot) && it.line_ends().is_none());
        let icon_of = |h: u8| match h { 11 => CursorIcon::Alias, _ if tilted_sel => CursorIcon::Move, 7 | 8 => CursorIcon::ResizeHorizontal, 9 | 10 => CursorIcon::ResizeVertical, 1 | 4 => CursorIcon::ResizeNwSe, _ => CursorIcon::ResizeNeSw };
        if let Some(d) = &self.cover.drag {
            ctx.set_cursor_icon(if d.handle == 0 { CursorIcon::Grabbing } else if d.handle == 5 || d.handle == 6 { CursorIcon::Crosshair } else { icon_of(d.handle) });
        } else if let Some(p) = hover_vp {
            let h = sel.filter(|&i| usable(&doc.items()[i])).map(|i| handle_at(p, &doc.items()[i])).unwrap_or(0);
            if h == 5 || h == 6 { ctx.set_cursor_icon(CursorIcon::Crosshair); }
            else if h != 0 { ctx.set_cursor_icon(icon_of(h)); }
            else if hit(p, doc.items()).is_some() { ctx.set_cursor_icon(CursorIcon::Grab); }
        }
    }

    /// Clic ou debut de glissement : texte en cours d'edition, poignee, element ou rectangle de selection. Retourne les positions du
    /// curseur dans le texte edite.
    fn sheet_press(&mut self, ui: &egui::Ui, s: &Sheet, doc: &mut dyn SheetDoc, skip_input: bool) -> SheetTextGeom {
        let Sheet { ctx, resp, hover_vp, vars, .. } = *s;
        let layers = &s.layers;
        let selection = &s.selection;
        let SheetView { k, .. } = s.view;
        let to_screen = |x: f64, y: f64| s.view.to_screen(x, y);
        let to_mm = |p: egui::Pos2| s.view.to_mm(p);
        let handle_at = |p: egui::Pos2, it: &CoverItem| s.view.handle_at(p, it);
        let usable = |it: &CoverItem| usable(layers, it);
        // texte edite sur la feuille : toujours le seul element selectionne, utilisable, de type texte
        if let Some(ed) = self.cover.text_edit {
            let ok = ed.page == self.cover.page && self.cover.sel == Some(ed.item) && selection.len() == 1
                && doc.items().get(ed.item).is_some_and(|it| usable(it) && matches!(it.kind, CoverKind::Text { .. }));
            if !ok { self.cover.text_edit = None; }
        }
        let tgeom = self.cover.text_edit.map(|ed| self.sheet_text_geom(&*doc, ed.item, &vars)).unwrap_or_default();
        // cadre du texte edite (tourne avec lui) : le point ecran est-il dedans (a `pad` points pres) ?
        let in_edit = |p: egui::Pos2, pad: f32| -> bool {
            let Some(ed) = self.cover.text_edit else { return false };
            let it = &doc.items()[ed.item];
            bdauthor_core::rotate::contains((it.x, it.y, it.w, it.h), it.rot, to_mm(p), (pad / k) as f64)
        };
        // clic ou glisser dans le cadre du texte edite (hors poignees) : curseur et selection
        let press = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos());
        let text_press = match (self.cover.text_edit, press) {
            (Some(ed), Some(p)) => in_edit(p, 2.0) && handle_at(p, &doc.items()[ed.item]) == 0,
            _ => false,
        };
        if let Some(p) = hover_vp { if in_edit(p, 0.0) && self.cover.drag.is_none() { ctx.set_cursor_icon(CursorIcon::Text); } }
        // debut : poignee de l'element selectionne ; sinon element sous la souris (Maj/Ctrl : s'ajoute a la selection) ; sinon rectangle de selection
        if skip_input {
            self.cover.drag = None;
            self.cover.marquee = None;
        } else if text_press && (resp.drag_started() || resp.clicked()) {
            self.text_click(s, doc, &tgeom, press);
        } else if resp.drag_started() {
            self.begin_sheet_drag(ui, s, doc);
        } else if resp.clicked() {
            self.sheet_click(s, doc);
        }
        // selection a la souris dans le texte edite
        if let Some(ed) = self.cover.text_edit.as_mut() {
            if ed.dragging {
                if let Some(p) = resp.interact_pointer_pos().filter(|_| resp.dragged()) {
                    if let Some(r) = tgeom.hit(p, &to_screen) { ed.caret = r; }
                }
                if resp.drag_stopped() || !ctx.input(|i| i.pointer.primary_down()) { ed.dragging = false; }
            }
        }
        tgeom
    }

    /// Clic (ou debut de glissement) dans le texte edite : place le curseur, ou selectionne un mot.
    fn text_click(&mut self, s: &Sheet, doc: &dyn SheetDoc, tgeom: &SheetTextGeom, press: Option<egui::Pos2>) {
        let Sheet { ctx, resp, .. } = *s;
        let to_screen = |x: f64, y: f64| s.view.to_screen(x, y);
        let shift = ctx.input(|i| i.modifiers.shift);
        let started = resp.drag_started();
        let p = if started { press } else { resp.interact_pointer_pos() };
        if let (Some(ed), Some(p)) = (self.cover.text_edit.as_mut(), p) {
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
    }

    /// Debut d'un glissement hors du texte edite.
    fn begin_sheet_drag(&mut self, ui: &egui::Ui, s: &Sheet, doc: &dyn SheetDoc) {
        let Sheet { ctx, resp, sel, .. } = *s;
        let layers = &s.layers;
        let selection = &s.selection;
        let SheetView { viewport, .. } = s.view;
        let to_mm = |p: egui::Pos2| s.view.to_mm(p);
        let handle_at = |p: egui::Pos2, it: &CoverItem| s.view.handle_at(p, it);
        let hit = |p: egui::Pos2, items: &[CoverItem]| s.view.hit(p, items, layers);
        let usable = |it: &CoverItem| usable(layers, it);
        let extend = ctx.input(|i| i.modifiers.shift || i.modifiers.command);
        let len = doc.items().len();
        self.cover.text_edit = None;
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
                    self.cover.drag = Some(CoverDrag { item: i, handle: h, orig: (it.x, it.y, it.w, it.h), rot0: it.rot, start: to_mm(p), group, fixed: it.line_ends().map(|(a, b)| if h == 5 { b } else { a }).unwrap_or((0.0, 0.0)) });
                }
                None => if viewport.contains(p) {
                    let base = if extend { selection.clone() } else { Vec::new() };
                    if !extend { self.cover_select_only(None); }
                    self.cover.marquee = Some((to_mm(p), base));
                }
            }
        }
    }

    /// Clic sur la feuille : selection (Maj / Ctrl : ajout ou retrait) ; double clic : image de la video, ou texte a editer.
    fn sheet_click(&mut self, s: &Sheet, doc: &dyn SheetDoc) {
        let Sheet { ctx, resp, vars, .. } = *s;
        let layers = &s.layers;
        let selection = &s.selection;
        let SheetView { viewport, .. } = s.view;
        let to_screen = |x: f64, y: f64| s.view.to_screen(x, y);
        let hit = |p: egui::Pos2, items: &[CoverItem]| s.view.hit(p, items, layers);
        let extend = ctx.input(|i| i.modifiers.shift || i.modifiers.command);
        self.cover.text_edit = None;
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
                        self.cover.frame_request = Some((self.cover.page as usize, i));
                    }
                    // double clic sur un texte : edition sur la feuille, le mot double-clique selectionne
                    if let CoverKind::Text { text, .. } = &doc.items()[i].kind {
                        let g = self.sheet_text_geom(&*doc, i, &vars);
                        let r = g.hit(p, &to_screen).unwrap_or(text.chars().count());
                        let (a, b) = word_around(text, r);
                        self.cover.text_edit = Some(SheetTextEdit { page: self.cover.page, item: i, caret: b, anchor: a, dragging: false, goal: None, focused: true });
                        resp.request_focus();
                    }
                }
            }
        }
    }

    /// En cours : la position est toujours calculee depuis le point de depart, sans derive.
    /// Retourne les reperes d'aimantation trouves (x, y).
    fn drag_sheet_item(&mut self, s: &Sheet, doc: &mut dyn SheetDoc) -> (Option<f64>, Option<f64>) {
        let Sheet { ctx, resp, .. } = *s;
        let layers = &s.layers;
        let SheetView { k, .. } = s.view;
        let to_mm = |p: egui::Pos2| s.view.to_mm(p);
        let len = doc.items().len();
        let mut snapped: (Option<f64>, Option<f64>) = (None, None);
        if let (Some(d), Some(p)) = (self.cover.drag.clone(), resp.interact_pointer_pos()) {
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
                if self.cover.snap && !proportional && !tilted && !ctx.input(|i| i.modifiers.alt) {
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
                if self.cover.grid && !proportional && !tilted && !ctx.input(|i| i.modifiers.alt) {
                    let st = self.cover.grid_mm.max(0.1);
                    let g = |v: f64| (v / st).round() * st;
                    let (left, right, top, bottom) = (nx, nx + nw, ny, ny + nh);
                    use bdauthor_core::arrange::Edges;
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
        snapped
    }

    /// Extremite d'une ligne deplacee : libre, aimantee (Alt : non) ou, avec Maj, par pas de 45 degres autour de l'autre extremite
    fn drag_line_end(&mut self, s: &Sheet, doc: &mut dyn SheetDoc) -> (Option<f64>, Option<f64>) {
        let Sheet { ctx, resp, .. } = *s;
        let layers = &s.layers;
        let SheetView { k, .. } = s.view;
        let to_mm = |p: egui::Pos2| s.view.to_mm(p);
        let len = doc.items().len();
        let mut snapped: (Option<f64>, Option<f64>) = (None, None);
        if let (Some(d), Some(p)) = (self.cover.drag.clone(), resp.interact_pointer_pos()) {
            if d.item < len && (d.handle == 5 || d.handle == 6) {
                let (mut mx, mut my) = to_mm(p);
                let (fx, fy) = d.fixed;
                if ctx.input(|i| i.modifiers.shift) {
                    let (ddx, ddy) = (mx - fx, my - fy);
                    let step = std::f64::consts::FRAC_PI_4;
                    let ang = (ddy.atan2(ddx) / step).round() * step;
                    let len_mm = ddx.hypot(ddy);
                    (mx, my) = (fx + len_mm * ang.cos(), fy + len_mm * ang.sin());
                } else if self.cover.snap && !ctx.input(|i| i.modifiers.alt) {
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
                if self.cover.grid && !ctx.input(|i| i.modifiers.alt) && !ctx.input(|i| i.modifiers.shift) {
                    let st = self.cover.grid_mm.max(0.1);
                    if snapped.0.is_none() { mx = (mx / st).round() * st; }
                    if snapped.1.is_none() { my = (my / st).round() * st; }
                }
                let before = doc.items()[d.item].line_ends();
                doc.items_mut()[d.item].move_line_end(d.handle == 5, (fx, fy), (mx, my));
                if doc.items()[d.item].line_ends() != before { self.cover_changed(); }
            }
        }
        snapped
    }

    /// Rectangle de selection en cours.
    fn drag_sheet_marquee(&mut self, s: &Sheet, doc: &dyn SheetDoc) {
        let Sheet { resp, painter, .. } = *s;
        let layers = &s.layers;
        let to_screen = |x: f64, y: f64| s.view.to_screen(x, y);
        let to_mm = |p: egui::Pos2| s.view.to_mm(p);
        let usable = |it: &CoverItem| usable(layers, it);
        if let Some((s0, base)) = self.cover.marquee.clone() {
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
    }

    /// Grille et traits d'aimantation.
    fn draw_grid(&self, painter: &egui::Painter, doc: &dyn SheetDoc, view: SheetView, snapped: (Option<f64>, Option<f64>)) {
        let (sw, sh) = doc.sheet_mm();
        let SheetView { k, bleed, .. } = view;
        let to_screen = |x: f64, y: f64| view.to_screen(x, y);
        // grille (discrete, seulement si elle reste lisible a cette echelle)
        if self.cover.grid && self.cover.grid_mm * k as f64 >= 5.0 {
            let st = self.cover.grid_mm;
            let col = Color32::from_rgba_unmultiplied(255, 255, 255, 28);
            let (mut gx, mut n) = (0.0_f64, 0);
            while gx <= sw - 2.0 * bleed as f64 && n < 2000 { painter.line_segment([to_screen(gx, 0.0), to_screen(gx, sh - 2.0 * bleed as f64)], Stroke::new(1.0_f32, col)); gx += st; n += 1; }
            let (mut gy, mut n) = (0.0_f64, 0);
            while gy <= sh - 2.0 * bleed as f64 && n < 2000 { painter.line_segment([to_screen(0.0, gy), to_screen(sw - 2.0 * bleed as f64, gy)], Stroke::new(1.0_f32, col)); gy += st; n += 1; }
        }
        // traits d'aimantation
        if let (Some(g), true) = (snapped.0, self.cover.drag.is_some()) {
            painter.line_segment([to_screen(g, -(bleed as f64)), to_screen(g, sh - bleed as f64)], Stroke::new(1.0_f32, Color32::from_rgb(255, 80, 200)));
        }
        if let (Some(g), true) = (snapped.1, self.cover.drag.is_some()) {
            painter.line_segment([to_screen(-(bleed as f64), g), to_screen(sw - bleed as f64, g)], Stroke::new(1.0_f32, Color32::from_rgb(255, 80, 200)));
        }
    }
}
