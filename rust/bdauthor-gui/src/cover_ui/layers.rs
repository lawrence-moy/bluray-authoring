//! Liste des calques et des elements de la jaquette ou de l'etiquette, et boutons d'ajout.
use super::*;

/// Actions demandees dans la liste, appliquees apres son dessin.
struct ListActions {
    op: Option<CoverOp>,
    /// element clique
    pick: Option<usize>,
    /// calque a deplier ou replier, calque a rendre actif
    toggle: Option<usize>,
    activate: Option<usize>,
    rename_done: bool,
}

impl App {
    /// Liste, boutons et inspecteur des elements d'une feuille.
    pub(super) fn items_ui(&mut self, ui: &mut egui::Ui, doc: &mut dyn SheetDoc) -> bool {
        let mut changed = false;
        let orig = layers_or_default(doc.layers());
        let mut layers = orig.clone();
        let nl = layers.len();
        let mut active = self.cover_layer.min(nl - 1);
        let acts = self.layer_list_ui(ui, &*doc, &mut layers, active);
        changed |= self.apply_list_actions(ui, doc, &mut layers, &mut active, acts);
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
        changed |= self.add_items_ui(ui, doc, active, (tw, th));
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

    /// Calques et leurs elements, du premier plan (en haut) a l'arriere-plan. Les boutons « cacher » et « verrouiller » modifient
    /// `layers` ; le reste est rendu dans les actions.
    fn layer_list_ui(&mut self, ui: &mut egui::Ui, doc: &dyn SheetDoc, layers: &mut [CoverLayer], active: usize) -> ListActions {
        let (n, nl) = (doc.items().len(), layers.len());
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
            if let Some(o) = layer_drop(ui, list.response.rect, &rows, nl, doc) { op = Some(o); }
        });
        ListActions { op, pick, toggle, activate, rename_done }
    }

    /// Applique les actions de la liste a `layers` et aux elements. Retourne vrai si les elements ont change.
    fn apply_list_actions(&mut self, ui: &egui::Ui, doc: &mut dyn SheetDoc, layers: &mut Vec<CoverLayer>, active: &mut usize, acts: ListActions) -> bool {
        let (n, nl) = (doc.items().len(), layers.len());
        let mut changed = false;
        if let Some(i) = acts.pick {
            if ui.input(|inp| inp.modifiers.command || inp.modifiers.shift) {
                let mut v = self.cover_selection(n);
                if let Some(k) = v.iter().position(|&e| e == i) { v.remove(k); } else { v.push(i); }
                match v.last().copied() { Some(last) => self.cover_set_selection(v, last), None => self.cover_select_only(None) }
            } else { self.cover_select_only(Some(i)); }
        }
        if let Some(l) = acts.activate { *active = l; }
        if let Some(l) = acts.toggle { if !self.cover_closed.remove(&l) { self.cover_closed.insert(l); } }
        if acts.rename_done {
            if let Some((l, t)) = self.cover_layer_edit.take() {
                if l < layers.len() && !t.trim().is_empty() { layers[l].name = t.trim().to_string(); }
            }
        }
        match acts.op {
            Some(CoverOp::Add) => {
                layers.push(CoverLayer::new(&trf!("Layer {}", nl + 1)));
                *active = nl;
            }
            Some(CoverOp::Remove(l, keep)) if nl > 1 && l < nl => {
                let items = doc.items_mut();
                if !keep { items.retain(|it| it.layer != l); }
                for it in items.iter_mut() {
                    if it.layer > l { it.layer -= 1; } else if it.layer == l { it.layer = l.saturating_sub(1); }
                }
                layers.remove(l);
                *active = (*active).min(layers.len() - 1);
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
                *active = if *active == from { to } else if from < to && *active > from && *active <= to { *active - 1 } else if from > to && *active >= to && *active < from { *active + 1 } else { *active };
                self.cover_closed.clear();
            }
            _ => {}
        }
        changed
    }

    /// Boutons d'ajout d'un element, dans le calque `active`. `tw`, `th` : format fini (mm).
    fn add_items_ui(&mut self, ui: &mut egui::Ui, doc: &mut dyn SheetDoc, active: usize, (tw, th): (f64, f64)) -> bool {
        let mut changed = false;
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
        changed
    }
}

/// Glisser-deposer dans la liste : trait bleu a l'endroit de depot ; au relachement, retourne le deplacement demande.
fn layer_drop(ui: &egui::Ui, area: Rect, rows: &[(CoverRow, Rect)], nl: usize, doc: &dyn SheetDoc) -> Option<CoverOp> {
    let (Some(drag), Some(pos)) = (egui::DragAndDrop::payload::<CoverRow>(ui.ctx()), ui.ctx().pointer_hover_pos()) else { return None };
    if !area.expand(8.0).contains(pos) || rows.is_empty() { return None; }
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
                return Some(CoverOp::MoveItem { from, layer, before });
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
                if to != from { return Some(CoverOp::MoveLayer { from, to }); }
            }
        }
    }
    None
}
