//! Reglages de l'element selectionne sur la jaquette ou l'etiquette.
use super::*;

/// Ce que les reglages d'un element lisent dans le projet.
struct ItemCtx {
    base_dir: PathBuf,
    vlabels: Vec<String>,
    vdurs: Vec<Option<f64>>,
    /// feuille (0 : jaquette, 1 : etiquette) et rang de l'element
    page: u8,
    i: usize,
    /// texte edite sur la feuille, si c'est cet element
    on_sheet: Option<SheetTextEdit>,
}

/// Demandes faites dans les reglages d'un element et traitees apres eux.
#[derive(Default)]
struct ItemPicks {
    video_frame: bool,
    image: bool,
    font: bool,
    /// nouvelle etape d'annulation
    checkpoint: bool,
}

impl App {
    /// Reglages de l'element `i` de la jaquette ou de l'etiquette ; rend vrai s'il a change.
    pub(super) fn cover_item_settings(&mut self, ui: &mut egui::Ui, doc: &mut dyn SheetDoc, i: usize) -> bool {
        let mut changed = false;
        let (sw, sh) = doc.sheet_mm();
        let bleed = doc.bleed_mm();
        let (tw, th) = (sw - 2.0 * bleed, sh - 2.0 * bleed);
        let zones = doc.zones();
        let base_dir = self.base_dir();
        let vlabels: Vec<String> = (0..self.model.videos.len()).map(|v| bdauthor_core::editor::video_title(&self.model, v)).collect();
        let vdurs: Vec<Option<f64>> = self.model.videos.iter().map(|v| self.media.durations.get(&v.file).copied()).collect();
        let page = self.cover.page;
        // texte edite sur la feuille : la selection est celle de la feuille
        let on_sheet = self.cover.text_edit.filter(|e| e.page == page && e.item == i);
        let cx = ItemCtx { base_dir, vlabels, vdurs, page, i, on_sheet };
        let mut picks = ItemPicks::default();
        let it = &mut doc.items_mut()[i];
        ui.horizontal(|ui| {
            ui.label(tr("Name"));
            changed |= ui.add(egui::TextEdit::singleline(&mut it.name).hint_text(tr("(optional)")).desired_width(220.0)).changed();
        });
        changed |= self.cover_kind_ui(ui, it, &cx, &mut picks);
        if picks.video_frame { self.cover.frame_request = Some((self.cover.page as usize, i)); }
        if picks.image {
            if let Some(f) = rfd::FileDialog::new().add_filter(tr("Images"), &IMG_EXT).pick_file() {
                let rel = self.relative(&f);
                if let CoverKind::Image { path } = &mut doc.items_mut()[i].kind { *path = rel; changed = true; }
            }
        }
        if picks.font {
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
        changed |= cover_geometry_ui(ui, it, (sw, sh), (tw, th), &zones);
        if picks.checkpoint { self.cover_checkpoint(); }
        changed
    }

    /// Reglages propres au type de l'element. Comme les fonctions qui suivent, retourne vrai si l'element a change.
    fn cover_kind_ui(&self, ui: &mut egui::Ui, it: &mut CoverItem, cx: &ItemCtx, picks: &mut ItemPicks) -> bool {
        match &it.kind {
            CoverKind::Text { .. } => self.cover_text_ui(ui, it, cx, picks),
            CoverKind::InfoTable { .. } => self.info_table_ui(ui, it, cx, picks),
            CoverKind::ChapterTable { .. } => self.chapter_table_ui(ui, it, cx, picks),
            CoverKind::Barcode { .. } => self.barcode_ui(ui, it, cx, picks),
            CoverKind::Image { .. } => self.cover_image_ui(ui, it, picks),
            CoverKind::VideoImage { .. } => self.cover_video_image_ui(ui, it, cx, picks),
            CoverKind::Shape { .. } => self.cover_shape_ui(ui, it),
        }
    }

    /// Texte : saisie et mise en forme, police, fond, contour et ombre.
    fn cover_text_ui(&self, ui: &mut egui::Ui, it: &mut CoverItem, cx: &ItemCtx, picks: &mut ItemPicks) -> bool {
        let ItemCtx { base_dir, .. } = cx;
        let page = cx.page;
        let i = cx.i;
        let on_sheet = cx.on_sheet;
        let CoverKind::Text { text, size_pt, color, align, font, fx } = &mut it.kind else { return false };
        let mut changed = false;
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
            Some(e) => Some(e.cur.sel()).filter(|r| !r.is_empty() && r.end <= text.chars().count()),
            None => text_selection(ui.ctx(), edit_id, text.chars().count()),
        };
        ui.horizontal(|ui| {
            ui.label(tr("Selection"));
            if let Some(discrete) = selection_tools(ui, text, fx, *color, *size_pt, sel.clone()) {
                changed = true;
                picks.checkpoint |= discrete;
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
                if ui.button(tr("Other file…")).clicked() { picks.font = true; ui.close_menu(); }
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
        changed
    }

    /// Tableau d'informations : videos, colonnes et apparence.
    fn info_table_ui(&self, ui: &mut egui::Ui, it: &mut CoverItem, cx: &ItemCtx, picks: &mut ItemPicks) -> bool {
        let ItemCtx { base_dir, vlabels, .. } = cx;
        let CoverKind::InfoTable { table: t } = &mut it.kind else { return false };
        let mut changed = false;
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
            header_fill: &mut t.header_fill, fill: &mut t.fill, grid: &mut t.grid, grid_mm: &mut t.grid_mm, font: &mut t.font }, self.renderer.as_ref().ok(), &base_dir, &mut picks.font);
        crate::help(ui, tr("The values come from the project: duration and format once the video has been read, languages of the audio tracks and of the subtitles, sound of the disc (Dolby Digital 2.0). Column widths follow their content; a text that is too long is reduced to fit its cell."));
        changed
    }

    /// Liste des chapitres d'une video.
    fn chapter_table_ui(&self, ui: &mut egui::Ui, it: &mut CoverItem, cx: &ItemCtx, picks: &mut ItemPicks) -> bool {
        let ItemCtx { base_dir, vlabels, .. } = cx;
        let CoverKind::ChapterTable { table: t } = &mut it.kind else { return false };
        let mut changed = false;
        let vname = |v: usize| trf!("Video {}. {}", v + 1, vlabels.get(v).cloned().unwrap_or_default());
        let shown = match t.video { Some(v) if v < vlabels.len() => vname(v), _ => tr("(no video: to choose)").to_string() };
        egui::ComboBox::from_label(tr("Video")).selected_text(shown).show_ui(ui, |ui| {
            for v in 0..vlabels.len() {
                if ui.selectable_label(t.video == Some(v), vname(v)).clicked() { t.video = Some(v); changed = true; }
            }
        });
        let n = t.video.and_then(|v| self.model.videos.get(v)).map_or(0, |e| e.chapter_list(self.media.durations.get(&e.file).copied()).len());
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
            header_fill: &mut t.header_fill, fill: &mut t.fill, grid: &mut t.grid, grid_mm: &mut t.grid_mm, font: &mut t.font }, self.renderer.as_ref().ok(), &base_dir, &mut picks.font);
        crate::help(ui, tr("The chapters of the disc for this video, in the order of the film, with their name (or “Chapitre N”) and their start time. They follow the changes made in the Chapters tab. Row heights share the frame; a text that is too long is reduced to fit its cell."));
        changed
    }

    /// Code-barres.
    fn barcode_ui(&self, ui: &mut egui::Ui, it: &mut CoverItem, cx: &ItemCtx, picks: &mut ItemPicks) -> bool {
        let ItemCtx { base_dir, .. } = cx;
        let CoverKind::Barcode { code: c } = &mut it.kind else { return false };
        let mut changed = false;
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
                    if ui.button(tr("Other file…")).clicked() { picks.font = true; ui.close_menu(); }
                });
            });
        }
        crate::help(ui, tr("EAN-13, EAN-8 and UPC-A: type the digits without the check digit (it is added) or with it (it is verified). Code 128: any text (letters, digits, punctuation, no accents). Variables such as {title} are replaced. Leave the quiet zones empty around the code and keep a sufficient size so that it can be scanned."));
        changed
    }

    /// Image d'un fichier.
    fn cover_image_ui(&self, ui: &mut egui::Ui, it: &mut CoverItem, picks: &mut ItemPicks) -> bool {
        let CoverKind::Image { path } = &mut it.kind else { return false };
        let mut changed = false;
        ui.horizontal(|ui| {
            changed |= ui.add(egui::TextEdit::singleline(path).desired_width(220.0)).changed();
            if ui.button(tr("Choose…")).clicked() { picks.image = true; }
        });
        changed
    }

    /// Image tiree d'une video.
    fn cover_video_image_ui(&self, ui: &mut egui::Ui, it: &mut CoverItem, cx: &ItemCtx, picks: &mut ItemPicks) -> bool {
        let ItemCtx { vlabels, vdurs, .. } = cx;
        let CoverKind::VideoImage { frame } = &mut it.kind else { return false };
        let mut changed = false;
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
            if ui.add_enabled(frame.video.is_some(), egui::Button::new(tr("Choose the image…"))).on_hover_text(tr("Opens a window with the video image by image and a timeline, to choose the exact image and crop it")).clicked() { picks.video_frame = true; }
            ui.label(egui::RichText::new(if frame.crop.is_some() { tr("cropped by hand") } else { tr("center of the image in 16:9") }).weak());
        });
        crate::help(ui, tr("A frame of the video at this time, fitted into the frame without distortion. “Choose the image…” lets you pick it image by image and crop it."));
        changed
    }

    /// Rectangle, ellipse ou ligne.
    fn cover_shape_ui(&self, ui: &mut egui::Ui, it: &mut CoverItem) -> bool {
        let CoverKind::Shape { shape, fill, stroke, stroke_mm, radius_mm, .. } = &mut it.kind else { return false };
        let mut changed = false;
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
        changed
    }
}

/// Place et rotation de l'element (ou extremites d'une ligne), et mise en place sur une zone de la feuille.
fn cover_geometry_ui(ui: &mut egui::Ui, it: &mut CoverItem, (sw, sh): (f64, f64), (tw, th): (f64, f64), zones: &[(&'static str, (f64, f64, f64, f64))]) -> bool {
    let mut changed = false;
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
        for (name, z) in zones {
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
    changed
}
