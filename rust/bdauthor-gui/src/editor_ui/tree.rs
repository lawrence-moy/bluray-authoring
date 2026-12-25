//! Arborescence de l'editeur de menus (panneau de gauche) : pages, calques et elements.
use super::*;

impl App {
    /// Page depliee dans l'arborescence ? (repliee tant qu'on ne l'a pas depliee avec +, meme affichee)
    fn page_open(&self, k: usize) -> bool {
        self.ed.tree_pages.get(&k).copied().unwrap_or(false)
    }

    /// Pages du menu, et sous chaque page depliee ses calques et ses elements (du premier plan, en haut, a l'arriere-plan).
    /// La poignee ☰ de chaque ligne se glisse : pages reordonnees ; elements et calques reordonnes, changes de calque, ou
    /// envoyes sur une autre page en les deposant sur elle (Ctrl : copie). + / − deplie ou replie une page ou un calque.
    pub(crate) fn page_list_ui(&mut self, ui: &mut egui::Ui) {
        ui.heading(tr("Pages and layers"));
        if self.model.videos.is_empty() {
            ui.label(tr("Add videos in the “Videos” tab."));
            return;
        }
        // menu edite : le menu principal ou le menu pop-up (affiche pendant la lecture)
        ui.horizontal(|ui| {
            let mut on = self.ed.menu.is_popup();
            ui.selectable_value(&mut on, false, tr("Main menu")).on_hover_text(tr("Pages shown when the disc opens and by the TOP MENU key"));
            ui.selectable_value(&mut on, true, tr("Pop-up menu")).on_hover_text(tr("Menu shown over the video being played (POP UP MENU key), without stopping it"));
            if on != self.ed.menu.is_popup() { self.set_menu(if on { MenuId::Popup } else { MenuId::Main }); }
        });
        if self.ed.menu.is_popup() { self.popup_model_ui(ui); }
        let (menu, popup) = (self.ed.menu, self.ed.menu.is_popup());
        if popup && bdauthor_core::editor::page_set(&self.model.designs, menu).is_empty() {
            ui.label(tr("No pop-up menu: create it from the preview area."));
            return;
        }
        let mut op: Option<LayerOp> = None;
        let info = self.current_info();
        let cur_k = match info.as_ref().map(|i| i.r) { Some(PageRef(k)) => Some(k), None => None };
        ui.horizontal_wrapped(|ui| {
            if ui.button(tr("+ Page")).on_hover_text(tr("Adds a blank page at the end")).clicked() {
                let f = bdauthor_core::editor::add_page_in(&mut self.model, menu);
                self.ed.cur = Some(PageRef(f));
                self.ed.select(None);
                self.bump();
            }
            if cur_k.is_some() && ui.button(tr("+ Layer")).on_hover_text(tr("New layer in the foreground of the displayed page; new items go into the active layer")).clicked() {
                op = Some(LayerOp::Add);
            }
            if ui.small_button(tr("+ all")).on_hover_text(tr("Expand all pages and layers")).clicked() {
                for k in 0..bdauthor_core::editor::page_set(&self.model.designs, menu).len() { self.ed.tree_pages.insert(k, true); }
                self.ed.tree_layers_closed.clear();
            }
            if ui.small_button(tr("− all")).on_hover_text(tr("Collapse all pages")).clicked() {
                for k in 0..bdauthor_core::editor::page_set(&self.model.designs, menu).len() { self.ed.tree_pages.insert(k, false); }
            }
        });
        let np = bdauthor_core::editor::page_set(&self.model.designs, menu).len();
        if np == 0 {
            ui.label(tr("No page: add one."));
            return;
        }
        // le menu pop-up n'a pas de page d'accueil
        let home_k = if popup { usize::MAX } else { match self.model.designs.home { Some(Target::Main(p)) if p < np => p, _ => 0 } };
        let names: Vec<String> = bdauthor_core::editor::page_set(&self.model.designs, menu).iter().enumerate().map(|(k, d)| if d.name.is_empty() { trf!("Page {}", k + 1) } else { d.name.clone() }).collect();
        let all: Vec<PageDesign> = bdauthor_core::editor::page_set(&self.model.designs, menu).to_vec();
        let active = info.as_ref().map_or(0, |i| self.target_layer(i));
        let opened: Vec<bool> = (0..np).map(|k| self.page_open(k)).collect();
        let mut toggle_page: Option<usize> = None;
        let mut toggle_layer: Option<(usize, u32)> = None;
        let mut pick_page: Option<usize> = None;
        let mut pick: Option<(usize, usize)> = None;
        let mut activate: Option<(usize, u32)> = None;
        let mut edit_done = false;
        let mut page_edit_done = false;
        let mut item_act: Option<(usize, usize, bool)> = None;
        let mut rows: Vec<(DragRow, Rect)> = Vec::new();
        let pm = |open: bool| if open { "−" } else { "+" };

        egui::ScrollArea::vertical().id_salt("defil_pages").auto_shrink([false, true]).max_height(ui.available_height().max(80.0)).show(ui, |ui| {
            let list = egui::Frame::group(ui.style()).inner_margin(4.0).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                for k in 0..np {
                    // ---- ligne de page
                    let shown = cur_k == Some(k);
                    let r = ui.horizontal(|ui| {
                        let _ = ui.dnd_drag_source(egui::Id::new(("page", k)), DragRow::Page(k), |ui| ui.label(egui::RichText::new("☰").strong().size(ICON)))
                            .response.on_hover_text(tr("Drag to change the order of the pages"));
                        if ui.small_button(ico(pm(opened[k]))).on_hover_text(if opened[k] { tr("Collapse the page") } else { tr("Expand the page") }).clicked() { toggle_page = Some(k); }
                        let editing = matches!(&self.ed.page_edit, Some((e, _)) if *e == k);
                        if editing {
                            if let Some((_, text)) = &mut self.ed.page_edit {
                                let te = ui.add(egui::TextEdit::singleline(text).desired_width(150.0));
                                if !te.has_focus() && !te.lost_focus() { te.request_focus(); }
                                if te.lost_focus() { page_edit_done = true; }
                            }
                        } else {
                            let home = if k == home_k { "  🏠" } else { "" };
                            let label = egui::RichText::new(format!("{}. {}{home}", k + 1, names[k])).strong();
                            let resp = ui.selectable_label(shown, label).on_hover_text(tr("Show the page (+ to expand its content). Double-click: rename. 🏠: home page"));
                            if resp.clicked() { pick_page = Some(k); }
                            if resp.double_clicked() { self.ed.page_edit = Some((k, all[k].name.clone())); }
                            // icones alignees a droite (de la droite vers la gauche : corbeille, puis crayon)
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let _ = ui.menu_button(ico("🗑"), |ui| {
                                    ui.label(tr("Links that led to this page will have to be chosen again."));
                                    if ui.button(tr("Delete the page")).clicked() { op = Some(LayerOp::PageDelete(k)); ui.close_menu(); }
                                }).response.on_hover_text(tr("Delete the page"));
                                if ui.small_button(ico("✏")).on_hover_text(tr("Rename the page")).clicked() { self.ed.page_edit = Some((k, all[k].name.clone())); }
                            });
                        }
                    }).response;
                    rows.push((DragRow::Page(k), r.rect));
                    if !opened[k] { continue; }
                    // ---- calques et elements de la page
                    let d = &all[k];
                    let layered = !d.layers.is_empty();
                    let positions: Vec<usize> = if layered { (0..d.layers.len()).rev().collect() } else { vec![0] };
                    if d.items.is_empty() && !layered {
                        ui.horizontal(|ui| { ui.add_space(40.0); ui.label(egui::RichText::new(tr("(empty page)")).weak().italics()); });
                    }
                    for pos in positions {
                        let mut layer_open = true;
                        if layered {
                            let l = d.layers[pos].clone();
                            layer_open = !self.ed.tree_layers_closed.contains(&(k, l.id));
                            let r = ui.horizontal(|ui| {
                                ui.add_space(18.0);
                                let _ = ui.dnd_drag_source(egui::Id::new(("calque", k, l.id)), DragRow::Layer(k, pos), |ui| ui.label(egui::RichText::new("☰").strong().size(ICON)))
                                    .response.on_hover_text(tr("Drag to move the layer (with its items), or drop it on another page"));
                                if ui.small_button(ico(pm(layer_open))).on_hover_text(if layer_open { tr("Collapse the layer") } else { tr("Expand the layer") }).clicked() { toggle_layer = Some((k, l.id)); }
                                let editing = matches!(&self.ed.layer_edit, Some((ep, eid, _)) if *ep == k && *eid == l.id);
                                if editing {
                                    if let Some((_, _, text)) = &mut self.ed.layer_edit {
                                        let te = ui.add(egui::TextEdit::singleline(text).desired_width(130.0));
                                        if !te.has_focus() && !te.lost_focus() { te.request_focus(); }
                                        if te.lost_focus() { edit_done = true; }
                                    }
                                } else {
                                    let n = d.layer_range(pos).len();
                                    let resp = ui.selectable_label(shown && active == l.id, egui::RichText::new(format!("{}  ({n})", l.name))).on_hover_text(tr("Active layer: receives new items. Double-click: rename"));
                                    if resp.clicked() { activate = Some((k, l.id)); }
                                    if resp.double_clicked() { self.ed.layer_edit = Some((k, l.id, l.name.clone())); }
                                }
                                // icones alignees a droite (de la droite vers la gauche : corbeille, crayon, cadenas, oeil)
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if !editing {
                                        let _ = ui.menu_button(ico("🗑"), |ui| {
                                            if ui.button(tr("Delete the layer (its items go to the neighboring layer)")).clicked() { op = Some(LayerOp::Remove(k, l.id, true)); ui.close_menu(); }
                                            if ui.button(tr("Delete the layer and its items")).clicked() { op = Some(LayerOp::Remove(k, l.id, false)); ui.close_menu(); }
                                        }).response.on_hover_text(tr("Delete the layer"));
                                        if ui.small_button(ico("✏")).on_hover_text(tr("Rename the layer")).clicked() { self.ed.layer_edit = Some((k, l.id, l.name.clone())); }
                                    }
                                    if ui.small_button(ico(if l.locked { "🔒" } else { "🔓" })).on_hover_text(if l.locked { tr("Locked: its items can no longer be selected in the preview; unlock") } else { tr("Lock (no more selection or moving in the preview)") }).clicked() { op = Some(LayerOp::Locked(k, l.id)); }
                                    if ui.small_button(if l.hidden { ico("👁").strikethrough().weak() } else { ico("👁") }).on_hover_text(if l.hidden { tr("Layer hidden in the preview (it stays on the disc): show") } else { tr("Hide in the preview (the layer stays on the disc)") }).clicked() { op = Some(LayerOp::Hidden(k, l.id)); }
                                });
                            }).response;
                            rows.push((DragRow::Layer(k, pos), r.rect));
                        }
                        if !layer_open { continue; }
                        let indent = if layered { 40.0 } else { 18.0 };
                        for i in d.layer_range(pos).rev() {
                            let it = &d.items[i];
                            let what = match &it.kind {
                                Kind::Text { text, link, .. } => trf!("Text “{}”{}", text.lines().next().unwrap_or("").chars().take(24).collect::<String>(), if link.is_some() { tr(" (clickable)") } else { "" }),
                                Kind::Image { frame: Some(f), link, .. } => trf!("Video image {}{}", f.video.map_or("?".to_string(), |v| format!("V{} @{}", v + 1, mmss(f.at))), if link.is_some() { tr(" (clickable)") } else { "" }),
                                Kind::Image { path, link, .. } => trf!("Image {}{}", std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), if link.is_some() { tr(" (clickable)") } else { "" }),
                                Kind::Nav { action, text, .. } => if *action == NavAction::Goto { trf!("Button “{}”", text) } else { trf!("Button {}", action.label()) },
                                Kind::Shape { shape, .. } => shape.label().to_string(),
                                Kind::Slot { video, link, start, .. } => trf!("Thumbnail{}{}{}", match video { Some(v) => trf!(" (video {})", v + 1), None => tr(" (no video)").to_string() }, start.map(|t| trf!(" at {}", mmss(t))).unwrap_or_default(), if link.is_some() { " →" } else { "" }),
                            };
                            let what = if it.name.is_empty() { what } else { format!("{} ({what})", it.name) };
                            let mut col = kind_color(&it.kind);
                            if d.item_hidden(i) { col = col.gamma_multiply(0.45); }
                            let r = ui.horizontal(|ui| {
                                ui.add_space(indent);
                                let _ = ui.dnd_drag_source(egui::Id::new(("element", k, i)), DragRow::Item(k, i), |ui| ui.label(egui::RichText::new("☰").weak().size(ICON)))
                                    .response.on_hover_text(tr("Drag to change the order or the layer, or drop on another page"));
                                let lr = ui.selectable_label(shown && self.ed.sel_item == Some(i), egui::RichText::new(what).color(col));
                                if lr.clicked() || lr.secondary_clicked() { pick = Some((k, i)); }
                                lr.context_menu(|ui| if let Some(dup) = item_menu(ui) { item_act = Some((k, i, dup)); });
                            }).response;
                            rows.push((DragRow::Item(k, i), r.rect));
                        }
                        if layered && d.layer_range(pos).is_empty() {
                            ui.horizontal(|ui| { ui.add_space(40.0); ui.label(egui::RichText::new(tr("(empty: drag items here)")).weak().italics()); });
                        }
                    }
                }
            });

            // ---- glisser-deposer
            let area = list.response.rect;
            let (Some(drag), Some(pos)) = (egui::DragAndDrop::payload::<DragRow>(ui.ctx()), ui.ctx().pointer_hover_pos()) else { return };
            // defilement automatique de la liste quand on approche du haut ou du bas pendant un deplacement
            {
                let view = ui.clip_rect();
                let edge = 36.0_f32;
                if pos.x >= view.left() - 8.0 && pos.x <= view.right() + 8.0 {
                    let up = (edge - (pos.y - view.top())).clamp(0.0, 2.0 * edge);
                    let down = (edge - (view.bottom() - pos.y)).clamp(0.0, 2.0 * edge);
                    if up > 0.0 || down > 0.0 {
                        ui.scroll_with_delta(egui::vec2(0.0, (up - down) * 0.35));
                        ui.ctx().request_repaint();
                    }
                }
            }
            if !area.expand(8.0).contains(pos) || rows.is_empty() { return; }
            let released = ui.input(|i| i.pointer.any_released());
            let copy = ui.input(|i| i.modifiers.command);
            let blue = Stroke::new(2.5_f32, Color32::from_rgb(90, 170, 255));
            let bottom_of = |rs: &[(DragRow, Rect)]| rs.last().map_or(area.bottom(), |x| x.1.bottom());
            match *drag {
                DragRow::Page(from) => {
                    // une page s'insere entre deux pages
                    let page_rows: Vec<usize> = rows.iter().enumerate().filter(|(_, (row, _))| matches!(row, DragRow::Page(_))).map(|(k, _)| k).collect();
                    let r = rows.iter().filter(|(_, rect)| rect.center().y < pos.y).count();
                    let above = page_rows.iter().filter(|&&k| k < r).count();
                    let line_at = page_rows.get(above).copied().unwrap_or(rows.len());
                    let y = if line_at < rows.len() { rows[line_at].1.top() } else { bottom_of(&rows) };
                    ui.painter().hline(area.x_range(), y, blue);
                    if released {
                        egui::DragAndDrop::clear_payload(ui.ctx());
                        let to = if above > from { above - 1 } else { above };
                        if to != from { op = Some(LayerOp::PageMove { from, to }); }
                    }
                }
                what => {
                    let p = what.page();
                    // page sous la souris : celle de la derniere ligne au-dessus du pointeur
                    let Some(q) = rows.iter().filter(|(_, rect)| rect.top() <= pos.y).last().map(|(row, _)| row.page()) else { return };
                    let block: Vec<(DragRow, Rect)> = rows.iter().copied().filter(|(row, _)| row.page() == q).collect();
                    let head = block.first().map_or(area.top(), |x| x.1.top());
                    if q != p {
                        // envoi sur une autre page : tout son bloc s'encadre
                        let r = Rect::from_x_y_ranges(area.x_range(), head..=bottom_of(&block));
                        ui.painter().rect_stroke(r.shrink(1.0), 3.0, blue);
                        if released {
                            egui::DragAndDrop::clear_payload(ui.ctx());
                            op = Some(LayerOp::Transfer { what, to: q, copy });
                        }
                        return;
                    }
                    // dans sa page : lignes de ses calques et elements
                    let Some(d) = all.get(p) else { return };
                    let sub: Vec<(DragRow, Rect)> = block.iter().copied().filter(|(row, _)| !matches!(row, DragRow::Page(_))).collect();
                    if sub.is_empty() { return; }
                    let layered = !d.layers.is_empty();
                    let r = sub.iter().filter(|(_, rect)| rect.center().y < pos.y).count();
                    let header_rows: Vec<usize> = sub.iter().enumerate().filter(|(_, (row, _))| matches!(row, DragRow::Layer(..))).map(|(k, _)| k).collect();
                    let headers_above = header_rows.iter().filter(|&&k| k < r).count();
                    // un calque s'insere entre deux calques
                    let line_at = if matches!(what, DragRow::Layer(..)) { header_rows.get(headers_above).copied().unwrap_or(sub.len()) } else { r };
                    let y = if line_at < sub.len() { sub[line_at].1.top() } else { bottom_of(&sub) };
                    ui.painter().hline(area.x_range(), y, blue);
                    if released {
                        egui::DragAndDrop::clear_payload(ui.ctx());
                        match what {
                            DragRow::Item(_, from) if from < d.items.len() => {
                                let lid = |l: usize| d.layers.get(l).map_or(0, |x| x.id);
                                let (layer, before) = if r == 0 {
                                    let top = d.layers.len().saturating_sub(1);
                                    (lid(top), if layered { d.layer_range(top).end } else { d.items.len() })
                                } else {
                                    match sub[r - 1].0 {
                                        // calque replie ou deplie : au premier plan de ce calque
                                        DragRow::Layer(_, l) => (lid(l), d.layer_range(l).end),
                                        DragRow::Item(_, j) => (lid(d.layer_pos(j)), j),
                                        DragRow::Page(_) => (lid(d.layers.len().saturating_sub(1)), d.items.len()),
                                    }
                                };
                                if !(before == from || before == from + 1) || layer != d.items[from].layer {
                                    op = Some(LayerOp::MoveItem { p, from, before, layer });
                                }
                            }
                            DragRow::Layer(_, from) if from < d.layers.len() => {
                                let n = d.layers.len();
                                let disp_from = n - 1 - from;
                                let disp_to = if headers_above > disp_from { headers_above - 1 } else { headers_above };
                                let to = n - 1 - disp_to.min(n - 1);
                                if to != from { op = Some(LayerOp::MoveLayer { p, from, to }); }
                            }
                            _ => {}
                        }
                    }
                }
            }
        });

        // ---- application des changements
        if let Some(k) = toggle_page { let o = opened[k]; self.ed.tree_pages.insert(k, !o); }
        if let Some(key) = toggle_layer { if !self.ed.tree_layers_closed.remove(&key) { self.ed.tree_layers_closed.insert(key); } }
        if page_edit_done {
            if let Some((k, name)) = self.ed.page_edit.take() { op = Some(LayerOp::PageRename(k, name.trim().to_string())); }
        }
        if edit_done {
            if let Some((k, id, name)) = self.ed.layer_edit.take() {
                let name = name.trim().to_string();
                if !name.is_empty() { op = Some(LayerOp::Rename(k, id, name)); }
            }
        }
        let show = |me: &mut Self, k: usize| {
            if me.ed.cur != Some(PageRef(k)) {
                me.ed.cur = Some(PageRef(k));
                me.ed.select(None);
                me.ed.drag = None;
                me.ed.edit_gen += 1;
            }
        };
        if let Some(k) = pick_page { show(self, k); }
        if let Some((k, id)) = activate { show(self, k); self.ed.active_layer = id; }
        if let Some((k, i)) = pick {
            show(self, k);
            self.ed.select(Some(i));
            if let Some(it) = all.get(k).and_then(|d| d.items.get(i)) { if it.layer != 0 { self.ed.active_layer = it.layer; } }
        }
        if let Some((k, i, dup)) = item_act {
            show(self, k);
            if let Some(dm) = bdauthor_core::editor::page_set_mut(&mut self.model.designs, menu).get_mut(k) {
                let next = item_edit(dm, i, dup);
                self.ed.select(next);
                self.bump();
            }
            return;
        }
        let Some(op) = op else { return };
        // la page affichee apres l'operation (indice susceptible de changer)
        let cur_now = match self.ed.cur { Some(PageRef(k)) => Some(k), None => None };
        match op {
            LayerOp::Add => {
                if let Some(dm) = cur_k.and_then(|k| bdauthor_core::editor::page_set_mut(&mut self.model.designs, menu).get_mut(k)) { self.ed.active_layer = add_layer(dm); }
                // la page se deplie pour montrer le nouveau calque
                if let Some(k) = cur_k { self.ed.tree_pages.insert(k, true); }
            }
            LayerOp::PageRename(k, name) => {
                if let Some(p) = bdauthor_core::editor::page_set_mut(&mut self.model.designs, menu).get_mut(k) { p.name = name; }
                self.ed.edit_gen += 1;
            }
            LayerOp::PageDelete(k) => {
                if let Some(pi) = self.pages().into_iter().find(|p| p.r == PageRef(k)) { pi.remove_design(&mut self.model.designs); }
                if let Some(ck) = cur_now {
                    if ck == k { self.ed.select(None); }
                    self.ed.cur = Some(PageRef(if ck > k || (ck == k && k > 0) { ck - 1 } else { ck }));
                }
                // etats replie / deplie : indices decales
                self.ed.tree_pages = self.ed.tree_pages.iter().filter(|e| *e.0 != k).map(|(&p, &o)| (if p > k { p - 1 } else { p }, o)).collect();
                self.ed.tree_layers_closed = self.ed.tree_layers_closed.iter().filter(|e| e.0 != k).map(|&(p, l)| (if p > k { p - 1 } else { p }, l)).collect();
                self.ed.edit_gen += 1;
            }
            LayerOp::PageMove { from, to } => {
                bdauthor_core::editor::with_page_set(&mut self.model.designs, menu, |d| bdauthor_core::editor::move_page_in(d, from, to));
                let map = |c: usize| if c == from { to } else if from < to && c > from && c <= to { c - 1 } else if to < from && c >= to && c < from { c + 1 } else { c };
                if let Some(ck) = cur_now { self.ed.cur = Some(PageRef(map(ck))); }
                self.ed.tree_pages = self.ed.tree_pages.iter().map(|(&p, &o)| (map(p), o)).collect();
                self.ed.tree_layers_closed = self.ed.tree_layers_closed.iter().map(|&(p, l)| (map(p), l)).collect();
                self.ed.edit_gen += 1;
            }
            LayerOp::Transfer { what, to, copy } => {
                let p = what.page();
                let done = match what {
                    DragRow::Item(_, i) => bdauthor_core::editor::with_page_set(&mut self.model.designs, menu, |d| bdauthor_core::editor::transfer_item(d, p, i, to, copy)).is_some(),
                    DragRow::Layer(_, pos) => {
                        let lid = bdauthor_core::editor::page_set(&self.model.designs, menu).get(p).and_then(|d| d.layers.get(pos)).map(|l| l.id);
                        lid.and_then(|l| bdauthor_core::editor::with_page_set(&mut self.model.designs, menu, |d| bdauthor_core::editor::transfer_layer(d, p, l, to, copy))).is_some()
                    }
                    DragRow::Page(_) => false,
                };
                if !done { return; }
                if !copy && cur_now == Some(p) { self.ed.select(None); }
                self.ed.tree_pages.insert(to, true);
                self.notice = trf!("{} to page “{}”.", if copy { tr("Copied") } else { tr("Moved") }, names.get(to).cloned().unwrap_or_default());
            }
            LayerOp::Remove(k, id, keep) => {
                if let Some(dm) = bdauthor_core::editor::page_set_mut(&mut self.model.designs, menu).get_mut(k) {
                    remove_layer(dm, id, keep);
                    if cur_now == Some(k) { self.ed.select(None); }
                }
            }
            LayerOp::Hidden(k, id) => if let Some(l) = bdauthor_core::editor::page_set_mut(&mut self.model.designs, menu).get_mut(k).and_then(|d| d.layers.iter_mut().find(|l| l.id == id)) { l.hidden = !l.hidden; },
            LayerOp::Locked(k, id) => if let Some(l) = bdauthor_core::editor::page_set_mut(&mut self.model.designs, menu).get_mut(k).and_then(|d| d.layers.iter_mut().find(|l| l.id == id)) { l.locked = !l.locked; },
            LayerOp::Rename(k, id, name) => if let Some(l) = bdauthor_core::editor::page_set_mut(&mut self.model.designs, menu).get_mut(k).and_then(|d| d.layers.iter_mut().find(|l| l.id == id)) { l.name = name; },
            LayerOp::MoveItem { p, from, before, layer } => {
                if let Some(dm) = bdauthor_core::editor::page_set_mut(&mut self.model.designs, menu).get_mut(p) {
                    let k = move_item(dm, from, before, layer);
                    if cur_now == Some(p) {
                        self.ed.select(Some(k));
                        if layer != 0 { self.ed.active_layer = layer; }
                    }
                }
            }
            LayerOp::MoveLayer { p, from, to } => {
                let sel = self.ed.sel_item;
                if let Some(dm) = bdauthor_core::editor::page_set_mut(&mut self.model.designs, menu).get_mut(p) {
                    // l'element selectionne suit son calque : on le retrouve par son contenu
                    let selected = if cur_now == Some(p) { sel.and_then(|s| dm.items.get(s).cloned()) } else { None };
                    move_layer(dm, from, to);
                    if cur_now == Some(p) { self.ed.select(selected.and_then(|it| dm.items.iter().position(|x| *x == it))); }
                }
            }
        }
        self.bump();
    }
}
