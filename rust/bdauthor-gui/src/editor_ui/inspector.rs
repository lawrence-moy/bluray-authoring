//! Inspecteur de l'editeur de menus : reglages de la page affichee, ou de l'element selectionne.
use super::*;

/// Listes proposees par les reglages d'un element, lues dans le projet avant de le modifier.
struct Choices {
    base_dir: PathBuf,
    /// destinations possibles et leur nom
    page_targets: Vec<(Target, String)>,
    page_names: Vec<String>,
    video_durations: Vec<Option<f64>>,
    sub_langs: Vec<(u32, String)>,
    video_labels: Vec<String>,
    proj_style: bdauthor_core::style::ButtonStyle,
    video_chapters: Vec<Vec<(u32, f64, String)>>,
    video_auto: Vec<bool>,
    page_fps: u32,
    popup: bool,
    max_rank: u32,
}

/// Demandes faites dans les reglages d'un element et traitees apres eux (elles ouvrent un selecteur de fichiers, ou touchent a
/// autre chose que l'element).
#[derive(Default)]
struct Picks {
    image: bool,
    frame: bool,
    font: bool,
    /// ligne : Some(true) = la rendre horizontale (hauteur 0), Some(false) = verticale (largeur 0)
    set_h: Option<bool>,
    /// « Creer le chapitre » : (video, instant, titre)
    new_chapter: Option<(usize, f64, String)>,
    skin: Option<usize>,
    sound: Option<u8>,
    anim_preview: bool,
}

impl App {
    /// Reglages de la page affichee, directement dans l'inspecteur : fond (image ou video), musique, cadence des animations.
    fn page_settings_ui(&mut self, ui: &mut egui::Ui, info: &PageInfo) {
        let mut pick: Option<u8> = None;
        let mut changed = false;
        let note = {
            use bdauthor_core::design::{PageMusic, PageVisual};
            let bg = info.design(&self.model.designs).map(|d| d.bg.clone()).unwrap_or_default();
            let video = match &bg.visual { PageVisual::Video(f, _) => f.clone(), PageVisual::Project => self.model.bg_video.clone(), _ => String::new() };
            let music = match &bg.music { PageMusic::File(f) => f.clone(), PageMusic::Project => self.model.music.clone(), PageMusic::Silent => String::new() };
            if bg.is_default() { None } else { self.bg_note(&video, &music) }
        };
        // boutons de la page, proposes pour le lancement automatique : (rang de l'element, libelle)
        let cands: Vec<(usize, String)> = info.design(&self.model.designs).map(|d| {
            sim_buttons(info, d, &self.model.designs.style, self.model.videos.len()).iter().map(|b| {
                let it = &d.items[b.item];
                let name = if !it.name.is_empty() { it.name.clone() } else { format!("{}. {}", b.item + 1, kind_name(&it.kind)) };
                (b.item, name)
            }).collect()
        }).unwrap_or_default();
        let Some(d) = info.design_mut(&mut self.model.designs) else { return };
        egui::CollapsingHeader::new(tr("Background and animations of this page")).id_salt("reglages_page").default_open(true).show(ui, |ui| {
            changed |= page_bg_ui(ui, &mut d.bg, &mut pick);
            if let Some(n) = &note { ui.label(egui::RichText::new(n).weak()); }
            ui.separator();
            ui.strong(tr("Button animations"));
            let def = bdauthor_core::design::DEFAULT_ANIM_FPS;
            let cur = if d.anim_fps == 0 { def } else { d.anim_fps };
            egui::ComboBox::from_label(tr("frames per second")).selected_text(cur.to_string()).show_ui(ui, |ui| {
                for f in [4, 6, 8, 12, 25] {
                    if ui.selectable_label(cur == f, f.to_string()).clicked() && cur != f { d.anim_fps = if f == def { 0 } else { f }; changed = true; }
                }
            });
            crate::help(ui, tr("A single frame rate per page (Blu-ray standard), for the animated glow and image animations. Rounded to a fraction of the menu video's frame rate."));
            ui.separator();
            ui.strong(tr("Automatic launch"));
            let mut on = d.idle.is_some();
            if ui.add_enabled(!cands.is_empty(), egui::Checkbox::new(&mut on, tr("Start an item if nothing is pressed"))).on_hover_text(tr("When the page has been shown for this long with no button pressed, the chosen item is activated (for example a thumbnail starts its video). The delay is counted in whole passes of the page's background, so it can run up to one pass longer: use a short background duration for a precise delay. Pressing any button leaves the page and cancels the countdown.")).changed() {
                d.idle = if on { cands.first().map(|(k, _)| bdauthor_core::design::Idle { seconds: 30, item: d.ensure_id(*k) }) } else { None };
                changed = true;
            }
            if let Some(mut idl) = d.idle {
                let before = idl;
                ui.horizontal(|ui| {
                    ui.label(tr("after"));
                    ui.add(egui::DragValue::new(&mut idl.seconds).range(5..=bdauthor_core::design::MAX_IDLE_SECONDS).suffix(" s"));
                });
                let cur = d.item_by_id(idl.item).and_then(|k| cands.iter().find(|(c, _)| *c == k)).map(|(_, n)| n.clone()).unwrap_or_else(|| tr("(deleted)").to_string());
                egui::ComboBox::from_label(tr("item to start")).selected_text(cur).show_ui(ui, |ui| {
                    for (k, name) in &cands {
                        if ui.selectable_label(d.items.get(*k).map_or(false, |it| it.id == idl.item), name).clicked() { idl.item = d.ensure_id(*k); }
                    }
                });
                if idl != before { d.idle = Some(idl); changed = true; }
            }
        });
        if let Some(k) = pick {
            let (name, exts): (&str, &[&str]) = match k {
                0 => (tr("Images"), &["png", "jpg", "jpeg", "bmp", "svg", "svgz"]),
                1 => (tr("Videos"), &["mp4", "mkv", "mov", "avi", "m2ts", "mts", "ts", "webm", "wmv", "m4v", "mpg", "mpeg"]),
                _ => (tr("Audio"), &["mp3", "wav", "flac", "m4a", "aac", "ogg", "opus", "ac3", "wma"]),
            };
            if let Some(f) = rfd::FileDialog::new().add_filter(name, exts).pick_file() {
                let rel = self.relative(&f);
                if let Some(d) = info.design_mut(&mut self.model.designs) {
                    use bdauthor_core::design::{PageMusic, PageVisual};
                    match k {
                        0 => d.bg.visual = PageVisual::Image(rel),
                        1 => d.bg.visual = PageVisual::Video(rel, matches!(d.bg.visual, PageVisual::Video(_, true))),
                        _ => d.bg.music = PageMusic::File(rel),
                    }
                    changed = true;
                }
            }
        }
        if changed { self.bump(); }
    }

    /// Reglages de la page affichee, ou de l'element selectionne.
    pub(crate) fn inspector_ui(&mut self, ui: &mut egui::Ui) {
        if self.ed.sim.is_some() { return simulation_help(ui); }
        let Some(info) = self.current_info() else { return };
        // un element selectionne : seuls ses reglages sont affiches (ceux de la page reviennent quand rien n'est selectionne)
        let widget = info.design(&self.model.designs).is_some() && self.ed.sel_item.is_some();
        if !widget && info.menu.is_popup() {
            ui.heading(tr("Pop-up menu page"));
            self.popup_settings_ui(ui, &info);
            return;
        }
        if !widget {
            ui.heading(tr("Page"));
            ui.horizontal_wrapped(|ui| {
                let this = Target::Main(info.page);
                let is_home = self.model.designs.home.unwrap_or(Target::Main(0)) == this;
                if is_home {
                    ui.label(egui::RichText::new(tr("🏠 Home page")).strong());
                } else if ui.button(tr("🏠 Set as home page")).on_hover_text(tr("Page displayed when the disc opens and by the TOP MENU key")).clicked() {
                    self.model.designs.home = if this == Target::Main(0) { None } else { Some(this) };
                    self.bump();
                }
            });
            self.page_settings_ui(ui, &info);
            // page affichee sans element selectionne : pas de rubrique « Element »
            return;
        }
        ui.heading(tr("Item"));
        crate::help(ui, tr("Page settings (background, music, animations, home page): click in an empty area of the preview."));
        let Some(i) = self.ed.sel_item else { return };
        // selection multiple (Maj+clic) et alignement : seul l'ensemble ou, pour un element seul, la page sert de reference
        self.ed.extra_sel.retain(|&e| e != i);
        let mut group: Vec<usize> = self.ed.extra_sel.clone();
        group.push(i);
        self.group_note_ui(ui, &info, i, &group);
        self.align_ui(ui, &info, &group);
        if group.len() == 1 { self.nav_ui(ui, &info, i); }
        self.item_settings_ui(ui, &info, i, &group);
    }

    /// Selection multiple : les reglages modifies passent aux autres elements du meme type.
    fn group_note_ui(&self, ui: &mut egui::Ui, info: &PageInfo, i: usize, group: &[usize]) {
        if group.len() > 1 {
            if let Some(d) = info.design(&self.model.designs) {
                if let Some(main) = d.items.get(i) {
                    let same = group.iter().filter(|&&k| k != i && d.items.get(k).is_some_and(|it| bdauthor_core::design::same_kind(it, main))).count();
                    let other = group.len() - 1 - same;
                    if same > 0 {
                        ui.label(egui::RichText::new(trf!("{} items selected: what you change below also applies to the {} other(s) of the same type ({}).", group.len(), same, kind_name(&main.kind))).strong())
                            .on_hover_text(tr("Size, style, colours, font, state images, sounds… apply to all. Position, name, text, video, chapter, image and destination stay those of each item."));
                    }
                    if other > 0 {
                        ui.label(egui::RichText::new(trf!("{} selected item(s) of another type will not be changed.", other)).weak());
                    }
                }
            }
        }
    }

    /// Alignement, centrage et repartition.
    fn align_ui(&mut self, ui: &mut egui::Ui, info: &PageInfo, group: &[usize]) {
        let mut align: Option<ItemAlign> = None;
        ui.collapsing(if group.len() > 1 { trf!("Alignment ({} items)", group.len()) } else { tr("Alignment and centering").to_string() }, |ui| {
            crate::help(ui, tr("Shift+click on the preview adds or removes an item from the selection; dragging one of them moves the whole group. With several items, alignment is done on their common frame; with one, on the page."));
            ui.horizontal_wrapped(|ui| {
                for (tip, a) in [(tr("Align left"), ItemAlign::Left), (tr("Center horizontally"), ItemAlign::CenterH), (tr("Align right"), ItemAlign::Right),
                                 (tr("Align top"), ItemAlign::Top), (tr("Center vertically"), ItemAlign::CenterV), (tr("Align bottom"), ItemAlign::Bottom)] {
                    if align_button(ui, a, tip) { align = Some(a); }
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.button(tr("Center on the page (↔)")).clicked() { align = Some(ItemAlign::PageH); }
                if ui.button(tr("Center on the page (↕)")).clicked() { align = Some(ItemAlign::PageV); }
            });
            if group.len() >= 3 {
                ui.horizontal_wrapped(|ui| {
                    if ui.button(tr("Distribute horizontally")).clicked() { align = Some(ItemAlign::DistributeH); }
                    if ui.button(tr("Distribute vertically")).clicked() { align = Some(ItemAlign::DistributeV); }
                });
            }
            if group.len() > 1 && ui.button(tr("Keep only this item")).clicked() { self.ed.extra_sel.clear(); }
        });
        if let Some(a) = align {
            if let Some(d) = info.design_mut(&mut self.model.designs) {
                if align_items(&mut d.items, &group, a) { self.bump(); }
            }
        }
    }

    /// Navigation aux fleches de la telecommande : voisins choisis a la main (sinon calcules automatiquement)
    fn nav_ui(&mut self, ui: &mut egui::Ui, info: &PageInfo, i: usize) {
        let label = |d: &PageDesign, k: usize| -> String {
            match d.items.get(k) {
                // widget nomme : son nom seul (suivi de son rang si un autre widget porte le meme nom)
                Some(it) if !it.name.is_empty() => if d.items.iter().filter(|x| x.name == it.name).count() > 1 { format!("{} ({})", it.name, k + 1) } else { it.name.clone() },
                Some(it) => match it.fixed_video() {
                    Some(v) if matches!(it.kind, Kind::Slot { .. }) => trf!("{}. {} (video {})", k + 1, kind_name(&it.kind), v + 1),
                    _ => format!("{}. {}", k + 1, kind_name(&it.kind)),
                },
                None => tr("(deleted)").to_string(),
            }
        };
        // boutons du disque (hors l'element lui-meme) et reglage actuel
        let state = info.design(&self.model.designs).map(|d| {
            let cands: Vec<(usize, String)> = sim_buttons(&info, d, &self.model.designs.style, self.model.videos.len()).iter().filter(|b| b.item != i).map(|b| (b.item, label(d, b.item))).collect();
            let cur = d.items.get(i).map(|it| it.nav).unwrap_or_default();
            let shown: Vec<String> = (0..4).map(|k| match cur.get(k) {
                NavLink::Auto => tr("Automatic").to_string(),
                NavLink::Stay => tr("None (stays in place)").to_string(),
                NavLink::Item(id) => label(d, d.item_by_id(id).unwrap_or(usize::MAX)),
            }).collect();
            (cands, shown, sim_buttons(&info, d, &self.model.designs.style, self.model.videos.len()).iter().any(|b| b.item == i))
        });
        if let Some((cands, shown, is_button)) = state {
            // (direction, choix) : Err(None) automatique, Err(Some(None)) aucun, Ok(rang de l'element)
            let mut pick: Option<(usize, Result<usize, Option<()>>)> = None;
            ui.collapsing(tr("Navigation (remote control arrows)"), |ui| {
                if !is_button {
                    crate::help(ui, tr("This item is not a disc button: navigation does not apply."));
                    return;
                }
                crate::help(ui, tr("By default, each arrow goes to the nearest button in its direction. Choose another button here, or “None” so the arrow moves nothing."));
                for (d, name) in [tr("↑ Up"), tr("↓ Down"), tr("← Left"), tr("→ Right")].into_iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(name).strong().color(NAV_COLORS[d]));
                        egui::ComboBox::from_id_salt(("nav_fleche", d)).selected_text(shown[d].clone()).width(230.0).show_ui(ui, |ui| {
                            if ui.selectable_label(shown[d] == tr("Automatic"), tr("Automatic")).clicked() { pick = Some((d, Err(None))); }
                            if ui.selectable_label(shown[d] == tr("None (stays in place)"), tr("None (stays in place)")).clicked() { pick = Some((d, Err(Some(())))); }
                            for (k, l) in &cands {
                                if ui.selectable_label(shown[d] == *l, l).clicked() { pick = Some((d, Ok(*k))); }
                            }
                        });
                    });
                }
            });
            if let Some((dir, what)) = pick {
                if let Some(d) = info.design_mut(&mut self.model.designs) {
                    let link = match what {
                        Err(None) => NavLink::Auto,
                        Err(Some(())) => NavLink::Stay,
                        Ok(k) if k < d.items.len() => NavLink::Item(d.ensure_id(k)),
                        Ok(_) => NavLink::Auto,
                    };
                    if let Some(it) = d.items.get_mut(i) { it.nav.set(dir, link); }
                    self.bump();
                }
            }
        }
    }

    /// Listes proposees par les reglages d'un element.
    fn choices(&self, info: &PageInfo) -> Choices {
        let base_dir = self.base_dir();
        let page_targets = self.page_targets();
        let page_names: Vec<String> = self.pages().iter().map(|p| p.label(&self.model)).collect();
        let video_durations: Vec<Option<f64>> = self.model.videos.iter().map(|v| self.media.durations.get(&v.file).copied()).collect();
        // langues de sous-titres du projet (le bouton choisit une langue, pas un numero de piste)
        let sub_langs: Vec<(u32, String)> = self.model.languages.iter().map(|l| (l.id, l.name.clone())).collect();
        let video_labels: Vec<String> = (0..self.model.videos.len()).map(|i| video_title(&self.model, i)).collect();
        let proj_style = self.model.designs.style.clone();
        // chapitres de chaque video (identifiant, instant, titre), par instant croissant ; videos aux chapitres automatiques
        let video_chapters: Vec<Vec<(u32, f64, String)>> = self.model.videos.iter().map(|v| {
            let mut c: Vec<(u32, f64, String)> = v.chapters.iter().map(|c| (c.id, c.t, c.title.clone())).collect();
            c.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            c
        }).collect();
        let video_auto: Vec<bool> = self.model.videos.iter().map(|v| v.chapters.is_empty() && v.auto_s.is_some()).collect();
        let page_fps = info.design(&self.model.designs).map_or(0, |d| d.anim_fps);
        let page_fps = if page_fps == 0 { bdauthor_core::design::DEFAULT_ANIM_FPS } else { page_fps };
        let popup = info.menu.is_popup();
        // menu pop-up : rangs de chapitre proposes (au moins 12, sinon le plus grand nombre de chapitres d'une video)
        let max_rank = self.model.videos.iter().map(|v| v.chapter_list(self.media.durations.get(&v.file).copied()).len()).max().unwrap_or(0).max(12) as u32;
        Choices { base_dir, page_targets, page_names, video_durations, sub_langs, video_labels, proj_style, video_chapters, video_auto, page_fps, popup, max_rank }
    }

    /// Reglages de l'element `i` ; `group` : tous les elements selectionnes.
    fn item_settings_ui(&mut self, ui: &mut egui::Ui, info: &PageInfo, i: usize, group: &[usize]) {
        // etat de l'element principal avant ses reglages (modification groupee)
        let before_item = if group.len() > 1 { info.design(&self.model.designs).and_then(|d| d.items.get(i).cloned()) } else { None };
        let choices = self.choices(info);
        let mut picks = Picks { anim_preview: self.ed.anim_preview, ..Default::default() };
        let mut changed = false;
        let font_check = self.renderer.as_ref();
        let Some(d) = info.design_mut(&mut self.model.designs) else { return };
        let Some(it) = d.items.get_mut(i) else { self.ed.sel_item = None; return };
        ui.colored_label(kind_color(&it.kind), kind_name(&it.kind));
        ui.horizontal(|ui| {
            ui.label(tr("Name"));
            changed |= ui.add(egui::TextEdit::singleline(&mut it.name).hint_text(tr("(optional: to find your way around)")).desired_width(220.0)).changed();
        });
        // une ligne peut avoir une largeur ou une hauteur nulle (verticale / horizontale) : le champ ne doit pas la ramener a 16
        let min_side = if matches!(it.kind, Kind::Shape { shape: bdauthor_core::cover::ShapeKind::Line, .. }) { 0 } else { 16 };
        egui::Grid::new("geometrie").num_columns(4).show(ui, |ui| {
            ui.label(tr("X")); changed |= ui.add(egui::DragValue::new(&mut it.x).range(0..=1920)).changed();
            ui.label(tr("Y")); changed |= ui.add(egui::DragValue::new(&mut it.y).range(0..=1080)).changed();
            ui.end_row();
            ui.label(tr("Width")); changed |= ui.add(egui::DragValue::new(&mut it.w).range(min_side..=1920)).changed();
            ui.label(tr("Height")); changed |= ui.add(egui::DragValue::new(&mut it.h).range(min_side..=1080)).changed();
            ui.end_row();
        });
        // une ligne ne tourne pas : ses extremites donnent deja sa direction
        if min_side > 0 { changed |= crate::rotation_field(ui, &mut it.rot); }
        changed |= kind_ui(ui, it, &choices, &mut picks, font_check);
        changed |= setting_ui(ui, it, &choices);
        if it.is_button() { changed |= look_ui(ui, it, &choices, &mut picks); }
        changed |= self.apply_picks(info, i, picks);
        // modification groupee : apres tous les reglages (y compris ceux choisis dans une fenetre : police, images d'etats...)
        if let (Some(b), Some(d)) = (before_item.as_ref(), info.design_mut(&mut self.model.designs)) {
            if bdauthor_core::design::apply_to_like(d, i, b, group) > 0 { changed = true; }
        }
        if changed {
            self.bump();
        }
    }

    /// Traite les demandes `picks` de l'element `i`. Retourne vrai si le projet a change.
    fn apply_picks(&mut self, info: &PageInfo, i: usize, picks: Picks) -> bool {
        let Picks { image: pick_image, frame: pick_frame, font: pick_font, set_h, new_chapter, skin: pick_skin, sound: pick_sound_el, anim_preview } = picks;
        let mut changed = false;
        if pick_font {
            if let Some(f) = rfd::FileDialog::new().add_filter(tr("Fonts"), &["ttf", "otf"]).pick_file() {
                let rel = self.relative(&f);
                if let Some(Kind::Text { font, .. }) = info.design_mut(&mut self.model.designs).and_then(|d| d.items.get_mut(i)).map(|it| &mut it.kind) {
                    *font = rel;
                    changed = true;
                }
            }
        }
        self.ed.anim_preview = anim_preview;
        if let Some(k) = pick_sound_el {
            if let Some(f) = rfd::FileDialog::new().add_filter(tr("Sounds"), &crate::style_ui::SOUND_EXTS).pick_file() {
                let rel = self.relative(&f);
                if let Some(snd) = info.design_mut(&mut self.model.designs).and_then(|d| d.items.get_mut(i)).and_then(|it| it.look.sounds.as_mut()) {
                    if k == 1 { snd.select = rel; } else { snd.activate = rel; }
                    changed = true;
                }
            }
        }
        if let Some(state @ (0 | 1)) = pick_skin {
            // image(s) « normal » ou « selectionne » : une = etat fixe, plusieurs = animation (rangees par ordre de nom)
            if let Some(mut fs) = rfd::FileDialog::new().add_filter(tr("Images"), &["png", "jpg", "jpeg", "bmp", "svg", "svgz"]).pick_files() {
                fs.sort();
                let rel: Vec<String> = fs.iter().map(|f| self.relative(f)).collect();
                if let Some(it) = info.design_mut(&mut self.model.designs).and_then(|d| d.items.get_mut(i)) {
                    if state == 0 { it.look.skin.set_normal(rel); } else { it.look.skin.set_selected(rel); }
                    if it.look.skin.sel_frames.is_empty() && it.look.skin.normal_frames.is_empty() { self.ed.anim_preview = false; }
                    changed = true;
                }
            }
        } else if let Some(state) = pick_skin {
            if let Some(f) = rfd::FileDialog::new().add_filter(tr("Images"), &["png", "jpg", "jpeg", "bmp", "svg", "svgz"]).pick_file() {
                let rel = self.relative(&f);
                if let Some(it) = info.design_mut(&mut self.model.designs).and_then(|d| d.items.get_mut(i)) {
                    let sk = &mut it.look.skin;
                    *[&mut sk.normal, &mut sk.selected, &mut sk.activated][state.min(2)] = rel;
                    changed = true;
                }
            }
        }
        if pick_image {
            if let Some(f) = rfd::FileDialog::new().add_filter(tr("Images"), &["png", "jpg", "jpeg", "bmp", "svg", "svgz"]).pick_file() {
                let rel = self.relative(&f);
                if let Some(Kind::Image { path, .. }) = info.design_mut(&mut self.model.designs).and_then(|d| d.items.get_mut(i)).map(|it| &mut it.kind) {
                    *path = rel;
                    changed = true;
                }
            }
        }
        if let Some((v, t, title)) = new_chapter {
            if let Some(ve) = self.model.videos.get_mut(v) {
                let id = ve.add_chapter(t, &title);
                if let Some(Kind::Slot { chapter, .. }) = info.design_mut(&mut self.model.designs).and_then(|d| d.items.get_mut(i)).map(|it| &mut it.kind) { *chapter = Some(id); }
                changed = true;
            }
        }
        if pick_frame { self.win.frame_request = Some((info.r.0, i, info.menu)); }
        if let Some(horizontal) = set_h {
            if let Some(it) = info.design_mut(&mut self.model.designs).and_then(|d| d.items.get_mut(i)) {
                if horizontal { it.h = 0; if it.w < 16 { it.w = 600; } } else { it.w = 0; if it.h < 16 { it.h = 300; } }
                changed = true;
            }
        }
        changed
    }
}

/// Aide affichee pendant la simulation.
fn simulation_help(ui: &mut egui::Ui) {
    ui.heading(tr("Simulation"));
    ui.label(tr("The menu behaves as on a Blu-ray player:"));
    ui.label(tr("• Arrows: move to the neighboring button (same rule as on the disc)"));
    ui.label(tr("• Enter (or click on a button): confirm; the “activated” state shows for a moment"));
    ui.label(tr("• M (or Home): TOP MENU key, back to the home page"));
    ui.label(tr("• P: POP UP MENU key, opens or closes the pop-up menu during a video"));
    ui.label(tr("• Esc: stop the simulation"));
    crate::help(ui, tr("Video playback is simulated by a black screen; at the end, the menu returns where the disc would return."));
}

/// Reglages propres au type de l'element. Comme les fonctions qui suivent, retourne vrai si l'element a change.
fn kind_ui(ui: &mut egui::Ui, it: &mut Item, c: &Choices, picks: &mut Picks, font_check: Result<&bdauthor_render::FontRenderer, &String>) -> bool {
    match &it.kind {
        Kind::Slot { .. } if c.popup => popup_slot_ui(ui, it, c),
        Kind::Slot { .. } => slot_ui(ui, it, c, picks),
        Kind::Nav { .. } => nav_button_ui(ui, it, c),
        Kind::Text { .. } => text_ui(ui, it, c, picks, font_check),
        Kind::Image { frame: Some(_), .. } => video_frame_ui(ui, it, c, picks),
        Kind::Image { .. } => image_ui(ui, it, c, picks),
        Kind::Shape { .. } => shape_ui(ui, it, picks),
    }
}

/// Vignette de chapitre d'un menu pop-up : toujours la video en cours.
fn popup_slot_ui(ui: &mut egui::Ui, it: &mut Item, c: &Choices) -> bool {
    let Choices { max_rank, .. } = c;
    let h = it.h;
    let Kind::Slot { thumb_h, chapter, label, .. } = &mut it.kind else { return false };
    let mut changed = false;
    let mut lab = (h - *thumb_h).max(0);
    ui.horizontal(|ui| {
        ui.label(tr("Label height:"));
        if ui.add(egui::DragValue::new(&mut lab).range(0..=(h - 8).max(0))).changed() {
            *thumb_h = (h - lab).max(8);
            changed = true;
        }
    });
    let rank_text = |c: Option<u32>| match c { None => tr("Start of the video").to_string(), Some(r) => trf!("Chapter {}", r) };
    egui::ComboBox::from_label(tr("Shows")).selected_text(rank_text(*chapter)).show_ui(ui, |ui| {
        for c in std::iter::once(None).chain((1..=*max_rank).map(Some)) {
            if ui.selectable_label(*chapter == c, rank_text(c)).clicked() && *chapter != c { *chapter = c; changed = true; }
        }
    });
    ui.horizontal(|ui| {
        ui.label(tr("Label:"));
        changed |= ui.add(egui::TextEdit::singleline(label).hint_text(tr("(name of the chapter)"))).changed();
    });
    crate::help(ui, tr("Always the video being played. A click closes the menu and jumps to this chapter without restarting the video. A video with fewer chapters does not get this thumbnail."));
    changed
}

/// Vignette : video, depart (debut, chapitre ou instant), libelle, image, action et retour.
fn slot_ui(ui: &mut egui::Ui, it: &mut Item, c: &Choices, picks: &mut Picks) -> bool {
    let Choices { page_targets, page_names, video_durations, video_labels, video_chapters, video_auto, .. } = c;
    let h = it.h;
    let Kind::Slot { thumb_h, video, link, start, chapter, label, thumb_at, ret } = &mut it.kind else { return false };
    let mut changed = false;
    let mut lab = (h - *thumb_h).max(0);
    ui.horizontal(|ui| {
        ui.label(tr("Label height:"));
        if ui.add(egui::DragValue::new(&mut lab).range(0..=(h - 8).max(0))).changed() {
            *thumb_h = (h - lab).max(8);
            changed = true;
        }
    });
    // video montree
    let vname = |v: usize| trf!("Video {}. {}", v + 1, video_labels.get(v).cloned().unwrap_or_default());
    let old_video = *video;
    let shown = match *video { Some(v) => vname(v), None => tr("(no video: to choose)").to_string() };
    egui::ComboBox::from_label(tr("Video")).selected_text(shown).show_ui(ui, |ui| {
        for v in 0..video_labels.len() {
            if ui.selectable_label(*video == Some(v), vname(v)).clicked() {
                // les identifiants de chapitre sont propres a chaque video : le lien ne suit pas
                if *video != Some(v) { *chapter = None; }
                *video = Some(v);
                changed = true;
            }
        }
    });
    if let (Some(o), Some(nv)) = (old_video, *video) {
        if o != nv && *link == Some(Target::Video(o)) { *link = Some(Target::Video(nv)); }
    }
    let dur = (*video).and_then(|v| video_durations.get(v).copied().flatten());
    // depart : debut de la video, ou un chapitre de la video (liste de la video) ou un instant libre
    let vch: &[(u32, f64, String)] = (*video).and_then(|v| video_chapters.get(v)).map_or(&[] as &[(u32, f64, String)], |c| c.as_slice());
    let chap_text = |t: f64, title: &str| if title.is_empty() { mmss(t) } else { format!("{title} ({})", mmss(t)) };
    let mut is_chapter = start.is_some();
    ui.horizontal(|ui| {
        if ui.radio_value(&mut is_chapter, false, tr("From the start")).changed() { *start = None; *chapter = None; changed = true; }
        if ui.radio_value(&mut is_chapter, true, tr("Chapter")).changed() { *start = Some(0.0); *chapter = None; changed = true; }
    });
    if let Some(t) = start {
        let cur = chapter.and_then(|id| vch.iter().find(|c| c.0 == id));
        let shown = cur.map_or_else(|| tr("Free time (typed by hand)").to_string(), |c| chap_text(c.1, &c.2));
        let prev_title = cur.map(|c| c.2.clone());
        egui::ComboBox::from_label(tr("Video chapter")).selected_text(shown).show_ui(ui, |ui| {
            if ui.selectable_label(chapter.is_none(), tr("Free time (typed by hand)")).clicked() && chapter.is_some() { *chapter = None; changed = true; }
            for (id, ct, title) in vch {
                if ui.selectable_label(*chapter == Some(*id), chap_text(*ct, title)).clicked() && *chapter != Some(*id) {
                    *chapter = Some(*id);
                    *t = *ct;
                    // le libelle suit le nom du chapitre tant qu'il n'a pas ete saisi a la main
                    if label.is_empty() || Some(label.as_str()) == prev_title.as_deref() { *label = title.clone(); }
                    changed = true;
                }
            }
        });
        if vch.is_empty() && video.is_some() { ui.label(egui::RichText::new(tr("This video has no chapter yet: “Create the chapter” adds one at the time below.")).weak()); }
        if chapter.is_some() {
            ui.horizontal(|ui| {
                ui.label(trf!("at {}", mmss(*t)));
                if let Some(d) = dur { ui.label(egui::RichText::new(trf!("on {}", mmss(d))).weak()); }
                if ui.small_button(tr("Detach")).on_hover_text(tr("The thumbnail keeps this time but no longer follows the chapter.")).clicked() { *chapter = None; changed = true; }
            });
            crate::help(ui, tr("The time is set in “Selected video”: all thumbnails linked to this chapter follow it."));
        } else {
            ui.horizontal(|ui| {
                let max = dur.unwrap_or(f64::MAX);
                changed |= ui.add(egui::DragValue::new(t).range(0.0..=max).speed(0.5)
                    .custom_formatter(|v, _| mmss(v)).custom_parser(parse_mmss)).on_hover_text(tr("Drag, or type “m:ss” (e.g. 12:30) or seconds")).changed();
                if let Some(d) = dur { ui.label(egui::RichText::new(trf!("on {}", mmss(d))).weak()); }
                if ui.add_enabled(video.is_some(), egui::Button::new(tr("Create the chapter"))).on_hover_text(tr("Adds a chapter at this time to the video's chapter list (or reuses the one already there) and links the thumbnail to it.")).clicked() {
                    if let Some(v) = *video { picks.new_chapter = Some((v, *t, label.trim().to_string())); }
                }
            });
            if let Some(v) = *video { if video_auto.get(v).copied().unwrap_or(false) {
                crate::help(ui, tr("This video has automatic chapters: creating one by hand replaces them."));
            } }
        }
        if dur.map_or(false, |d| *t >= d) { ui.colored_label(Color32::from_rgb(230, 100, 90), tr("After the end of the video.")); }
        crate::help(ui, tr("The player starts at the nearest key frame before this time (at most 1 s earlier)."));
    }
    // libelle et image
    ui.horizontal(|ui| {
        ui.label(tr("Label:"));
        let hint = match start { Some(t) => mmss(*t), None => (*video).and_then(|v| video_labels.get(v).cloned()).unwrap_or_default() };
        changed |= ui.add(egui::TextEdit::singleline(label).hint_text(hint)).changed();
    });
    let mut own_img = thumb_at.is_some();
    if ui.checkbox(&mut own_img, tr("Thumbnail image taken at another time")).changed() {
        *thumb_at = if own_img { Some(start.unwrap_or(0.0)) } else { None };
        changed = true;
    }
    if let Some(a) = thumb_at {
        changed |= ui.add(egui::DragValue::new(a).range(0.0..=dur.unwrap_or(f64::MAX)).speed(0.5).custom_formatter(|v, _| mmss(v)).custom_parser(parse_mmss)).changed();
    }
    // au clic : lecture (habituel) ou autre destination
    let habit = if start.is_some() { tr("Play the video from this chapter") } else { tr("Play the video") };
    let shown = link.and_then(|t| page_targets.iter().find(|(x, _)| *x == t.without_exit()).map(|(_, l)| l.clone())).unwrap_or_else(|| if link.is_some() { tr("(destination not found)").into() } else { habit.to_string() });
    egui::ComboBox::from_label(tr("On click")).selected_text(shown).show_ui(ui, |ui| {
        if ui.selectable_label(link.is_none(), habit).clicked() { *link = None; changed = true; }
        for (t, l) in page_targets {
            if ui.selectable_label(link.map(Target::without_exit) == Some(*t), l).clicked() && link.map(Target::without_exit) != Some(*t) { *link = Some(*t); changed = true; }
        }
    });
    // apres la lecture
    if matches!(link, None | Some(Target::Video(_))) {
        let rname = |r: SlotReturn| match r {
            SlotReturn::Origin => tr("Return to this page").to_string(),
            SlotReturn::Home => tr("Go to the home page").to_string(),
            SlotReturn::Page(p) => trf!("Go to page {}", page_names.get(p).cloned().unwrap_or_else(|| trf!("{} (not found)", p + 1))),
        };
        egui::ComboBox::from_label(tr("After playback")).selected_text(rname(*ret)).show_ui(ui, |ui| {
            for r in [SlotReturn::Origin, SlotReturn::Home].into_iter().chain((0..page_names.len()).map(SlotReturn::Page)) {
                if ui.selectable_label(*ret == r, rname(r)).clicked() { *ret = r; changed = true; }
            }
        });
    }
    changed
}

/// Bouton de navigation : destination et texte.
fn nav_button_ui(ui: &mut egui::Ui, it: &mut Item, c: &Choices) -> bool {
    let Choices { page_targets, popup, .. } = c;
    let Kind::Nav { action, text, target } = &mut it.kind else { return false };
    let mut changed = false;
    // une seule liste « Destination » : les actions speciales (page precedente/suivante, tout lire),
    // puis les pages, les videos et le reglage des sous-titres
    let old = *action;
    let shown = if *action != NavAction::Goto { action.label().to_string() } else {
        target.and_then(|t| page_targets.iter().find(|(x, _)| *x == t.without_exit()).map(|(_, l)| l.clone())).unwrap_or_else(|| tr("(destination not found: to choose)").to_string())
    };
    egui::ComboBox::from_label(tr("Destination")).selected_text(shown).show_ui(ui, |ui| {
        let actions: &[NavAction] = if *popup { &NavAction::POPUP } else { &NavAction::ALL };
        for &a in actions {
            if a == NavAction::Goto { continue; }
            if ui.selectable_label(*action == a, a.label()).clicked() {
                changed = true;
                // texte encore par defaut : il suit l'action
                if *text == old.default_text() { *text = a.default_text().to_string(); }
                *action = a;
            }
        }
        ui.separator();
        for (t, l) in page_targets {
            let same = *action == NavAction::Goto && target.map(Target::without_exit) == Some(*t);
            if ui.selectable_label(same, l).clicked() && !same {
                changed = true;
                if *text == old.default_text() { *text = NavAction::Goto.default_text().to_string(); }
                *action = NavAction::Goto;
                *target = Some(*t);
            }
        }
    });
    ui.horizontal(|ui| { ui.label(tr("Text:")); changed |= ui.text_edit_singleline(text).changed(); });
    changed
}

/// Texte : contenu, destination, police, couleurs, fond et contour.
fn text_ui(ui: &mut egui::Ui, it: &mut Item, c: &Choices, picks: &mut Picks, font_check: Result<&bdauthor_render::FontRenderer, &String>) -> bool {
    let Choices { base_dir, page_targets, .. } = c;
    let Kind::Text { text, size, color, align, font, link, deco } = &mut it.kind else { return false };
    let mut changed = false;
    link_ui(ui, link, &page_targets, &mut changed);
    changed |= ui.add(egui::TextEdit::multiline(text).desired_rows(3).desired_width(f32::INFINITY)).changed();
    ui.horizontal(|ui| {
        ui.label(tr("Size:"));
        changed |= ui.add(egui::DragValue::new(size).range(8..=400).suffix(" px")).changed();
        ui.label(tr("Color:"));
        changed |= crate::color_button(ui, color).changed();
    });
    let shown = if font.is_empty() { tr("Default font").to_string() } else {
        bdauthor_render::font_choices().into_iter().find(|(_, f)| f.as_str() == font.as_str()).map(|(l, _)| l).unwrap_or_else(|| font.clone())
    };
    ui.horizontal(|ui| {
        ui.label(tr("Font:"));
        egui::ComboBox::from_id_salt("police_texte").selected_text(shown).show_ui(ui, |ui| {
            if ui.selectable_label(font.is_empty(), tr("Default font")).clicked() { font.clear(); changed = true; }
            for (label, file) in bdauthor_render::font_choices() {
                if crate::cover_ui::font_entry(ui, font_check.ok(), &base_dir, &label, &file, font.as_str() == file).clicked() { *font = file; changed = true; }
            }
            if ui.button(tr("Other file…")).clicked() { picks.font = true; ui.close_menu(); }
        });
    });
    if !font.is_empty() {
        if let Ok(r) = font_check {
            if r.custom_font(font, &base_dir).is_none() {
                ui.colored_label(Color32::from_rgb(230, 100, 90), tr("Font not found: the default font will be used."));
            }
        }
    }
    ui.horizontal(|ui| {
        ui.label(tr("Alignment:"));
        egui::ComboBox::from_id_salt("alignement_texte").selected_text(align.name()).show_ui(ui, |ui| {
            for a in [Align::Left, Align::Center, Align::Right] {
                if ui.selectable_value(align, a, a.name()).changed() { changed = true; }
            }
        });
    });
    ui.horizontal(|ui| {
        ui.label(tr("Background:"));
        // choisir une couleur rend le fond visible s'il etait transparent
        if crate::color_button(ui, &mut deco.bg_color).changed() { if deco.bg_opacity == 0 { deco.bg_opacity = 60; } changed = true; }
        ui.label(tr("Opacity:"));
        changed |= ui.add(egui::DragValue::new(&mut deco.bg_opacity).range(0..=100).suffix(" %")).changed();
        ui.label(tr("Corners:"));
        changed |= ui.add(egui::DragValue::new(&mut deco.bg_radius).range(0..=200).suffix(" px")).changed();
    });
    ui.horizontal(|ui| {
        ui.label(tr("Text outline:"));
        changed |= ui.add(egui::DragValue::new(&mut deco.outline).range(0..=30).suffix(" px")).changed();
        ui.label(tr("Color:"));
        if crate::color_button(ui, &mut deco.outline_color).changed() { if deco.outline == 0 { deco.outline = 3; } changed = true; }
        crate::help(ui, tr("Background: covers the whole frame of the item; opacity 0 % = no background. Outline: thickness of the border drawn around the letters, 0 = none. Sizes given for a 1920 × 1080 menu."));
    });
    changed
}

/// Image tiree d'une video.
fn video_frame_ui(ui: &mut egui::Ui, it: &mut Item, c: &Choices, picks: &mut Picks) -> bool {
    let Choices { page_targets, video_durations, video_labels, .. } = c;
    let Kind::Image { frame: Some(f), link, .. } = &mut it.kind else { return false };
    let mut changed = false;
    link_ui(ui, link, &page_targets, &mut changed);
    let vname = |v: usize| trf!("Video {}. {}", v + 1, video_labels.get(v).cloned().unwrap_or_default());
    let shown = match f.video { Some(v) => vname(v), None => tr("(no video: to choose)").to_string() };
    egui::ComboBox::from_label(tr("Video")).selected_text(shown).show_ui(ui, |ui| {
        for v in 0..video_labels.len() {
            if ui.selectable_label(f.video == Some(v), vname(v)).clicked() { f.video = Some(v); changed = true; }
        }
    });
    let max_t = f.video.and_then(|v| video_durations.get(v).copied().flatten()).unwrap_or(1.0e6);
    ui.horizontal(|ui| {
        ui.label(tr("Time:"));
        changed |= ui.add(egui::DragValue::new(&mut f.at).speed(0.2).range(0.0..=max_t).suffix(" s")).changed();
        ui.label(egui::RichText::new(mmss(f.at)).weak());
        if max_t < 1.0e6 { ui.label(egui::RichText::new(format!("/ {}", mmss(max_t))).weak()); }
    });
    ui.horizontal(|ui| {
        if ui.add_enabled(f.video.is_some(), egui::Button::new(tr("Choose the image…"))).on_hover_text(tr("Opens a window with the video image by image and a timeline, to choose the exact image and crop it")).clicked() { picks.frame = true; }
        ui.label(egui::RichText::new(if f.crop.is_some() { tr("cropped by hand") } else { tr("center of the image in 16:9") }).weak());
    });
    crate::help(ui, tr("A frame of the video at this time, fitted into the frame without distortion. “Choose the image…” lets you pick it image by image and crop it."));
    changed
}

/// Image d'un fichier.
fn image_ui(ui: &mut egui::Ui, it: &mut Item, c: &Choices, picks: &mut Picks) -> bool {
    let Choices { page_targets, .. } = c;
    let Kind::Image { path, link, .. } = &mut it.kind else { return false };
    let mut changed = false;
    link_ui(ui, link, &page_targets, &mut changed);
    ui.horizontal(|ui| { ui.label(tr("File:")); changed |= ui.text_edit_singleline(path).changed(); });
    if ui.button(tr("Choose…")).clicked() { picks.image = true; }
    crate::help(ui, tr("The image is fitted into the frame without distortion."));
    changed
}

/// Rectangle ou ligne.
fn shape_ui(ui: &mut egui::Ui, it: &mut Item, picks: &mut Picks) -> bool {
    let Kind::Shape { shape, paint } = &mut it.kind else { return false };
    let mut changed = false;
    use bdauthor_core::cover::{LineArrow, LineStyle, ShapeKind};
    let is_line = *shape == ShapeKind::Line;
    if is_line {
        let mut c = paint.line_color().unwrap_or([255, 255, 255]);
        ui.horizontal(|ui| {
            ui.label(tr("Color:"));
            if crate::color_button(ui, &mut c).changed() { paint.stroke = Some(c); paint.fill = None; changed = true; }
            ui.label(tr("Thickness:"));
            changed |= ui.add(egui::DragValue::new(&mut paint.stroke_px).range(1..=60).suffix(" px")).changed();
        });
        egui::ComboBox::from_label(tr("Line style")).selected_text(paint.style.label()).show_ui(ui, |ui| {
            for s in LineStyle::ALL { if ui.selectable_label(paint.style == s, s.label()).clicked() { paint.style = s; changed = true; } }
        });
        egui::ComboBox::from_label(tr("Arrowheads")).selected_text(paint.arrow.label()).show_ui(ui, |ui| {
            for a in LineArrow::ALL { if ui.selectable_label(paint.arrow == a, a.label()).clicked() { paint.arrow = a; changed = true; } }
        });
        changed |= ui.checkbox(&mut paint.flip, tr("Rising line (bottom left to top right)")).changed();
        ui.horizontal(|ui| {
            if ui.button(tr("Horizontal line")).on_hover_text(tr("Flatten the line: its height becomes 0")).clicked() { picks.set_h = Some(true); }
            if ui.button(tr("Vertical line")).on_hover_text(tr("Straighten the line: its width becomes 0")).clicked() { picks.set_h = Some(false); }
        });
    } else {
        let mut on = paint.fill.is_some();
        ui.horizontal(|ui| {
            if ui.checkbox(&mut on, tr("Fill")).changed() { paint.fill = if on { Some(paint.fill.unwrap_or([255, 255, 255])) } else { None }; changed = true; }
            if let Some(c) = &mut paint.fill { changed |= crate::color_button(ui, c).changed(); }
        });
        let mut on = paint.stroke.is_some();
        ui.horizontal(|ui| {
            if ui.checkbox(&mut on, tr("Border")).changed() { paint.stroke = if on { Some(paint.stroke.unwrap_or([0, 0, 0])) } else { None }; changed = true; }
            if let Some(c) = &mut paint.stroke { changed |= crate::color_button(ui, c).changed(); }
            if paint.stroke.is_some() { changed |= ui.add(egui::DragValue::new(&mut paint.stroke_px).range(1..=60).suffix(" px")).changed(); }
        });
        if *shape == ShapeKind::Rect {
            ui.horizontal(|ui| {
                ui.label(tr("Rounded corners:"));
                changed |= ui.add(egui::DragValue::new(&mut paint.radius).range(0..=500).suffix(" px")).changed();
            });
        }
    }
    ui.horizontal(|ui| {
        ui.label(tr("Opacity:"));
        changed |= ui.add(egui::Slider::new(&mut paint.opacity, 0..=100).suffix(" %")).on_hover_text(tr("100 %: opaque; lower values let the background show through")).changed();
    });
    crate::help(ui, tr("Same drawing as in the cover editor. Sizes given for a 1920 × 1080 menu."));
    changed
}

/// actions « Regler les sous-titres » / « Regler la langue audio » : destination de reglage + langue, puis page de
/// sortie (ou rester sur la page) ; aucune autre destination ne touche aux sous-titres ni a l'audio
fn setting_ui(ui: &mut egui::Ui, it: &mut Item, c: &Choices) -> bool {
    let Choices { page_targets, sub_langs, .. } = c;
    let mut changed = false;
    use bdauthor_core::design::SubChoice;
    let cur = it.targets_mut().and_then(|t| *t);
    let stay = matches!(cur, Some(Target::Stay(_)));
    if !stay {
        if it.sub != SubChoice::Keep { it.sub = SubChoice::Keep; changed = true; }
    } else {
        if it.sub == SubChoice::Keep {
            it.sub = sub_langs.first().map_or(SubChoice::Off, |(id, _)| SubChoice::Lang(*id));
            changed = true;
        }
        let name = |c: SubChoice| match c {
            SubChoice::Keep | SubChoice::Off => tr("Hide subtitles").to_string(),
            SubChoice::Lang(id) => sub_langs.iter().find(|(i, _)| *i == id).map_or_else(|| tr("(language removed: to choose)").to_string(), |(_, n)| n.clone()),
        };
        let cur_sub = it.sub;
        egui::ComboBox::from_label(tr("Subtitles")).selected_text(name(cur_sub)).show_ui(ui, |ui| {
            for c in std::iter::once(SubChoice::Off).chain(sub_langs.iter().map(|(id, _)| SubChoice::Lang(*id))) {
                if ui.selectable_label(cur_sub == c, name(c)).clicked() { it.sub = c; changed = true; }
            }
        });
    }
    if let Some(t) = cur.filter(|t| t.is_setting()) {
        // page de sortie : les pages du menu seulement
        let pages: Vec<(usize, &String)> = page_targets.iter().filter_map(|(x, l)| if let Target::Main(q) = x { Some((*q, l)) } else { None }).collect();
        let here = tr("Stay on the current page");
        let exit = t.exit();
        let shown = exit.map_or_else(|| here.to_string(), |q| pages.iter().find(|(p, _)| *p == q).map_or_else(|| tr("(page not found: to choose)").to_string(), |(_, l)| (*l).clone()));
        let mut pick: Option<Option<usize>> = None;
        egui::ComboBox::from_label(tr("Then")).selected_text(shown).show_ui(ui, |ui| {
            if ui.selectable_label(exit.is_none(), here).clicked() { pick = Some(None); }
            for (q, l) in &pages {
                if ui.selectable_label(exit == Some(*q), l.as_str()).clicked() { pick = Some(Some(*q)); }
            }
        });
        if let Some(e) = pick {
            if let Some(slot) = it.targets_mut() { *slot = Some(t.with_exit(e)); changed = true; }
        }
        let after = if exit.is_some() { tr("then the menu moves to the chosen page") } else { tr("and the menu stays displayed") };
        let txt = match t {
            Target::Audio(..) => trf!("The click sets the audio language {}. It applies to all videos played afterwards; a video that lacks this language keeps its current audio. The viewer can still change it with the AUDIO key. Subtitles are not changed.", after),
            _ if sub_langs.is_empty() => tr("No subtitle language in the project (add some in the menu “Edit > Project…”, tab “Subtitle languages”).").to_string(),
            _ => trf!("The click sets the subtitles {}. The language applies to all videos played afterwards; a video that lacks this language is displayed without subtitles. The viewer can still change it with the SUBTITLE key.", after),
        };
        ui.label(egui::RichText::new(txt).weak());
    }
    changed
}

/// Apparence, images d'etat et sons propres a ce bouton.
fn look_ui(ui: &mut egui::Ui, it: &mut Item, c: &Choices, picks: &mut Picks) -> bool {
    let Choices { proj_style, page_fps, .. } = c;
    let mut changed = false;
    ui.separator();
    let mut own = it.look.style.is_some();
    if ui.checkbox(&mut own, tr("Appearance specific to this item")).on_hover_text(tr("Otherwise: the project's button style")).changed() {
        it.look.style = if own { Some(proj_style.clone()) } else { None };
        changed = true;
    }
    if let Some(st) = &mut it.look.style {
        egui::CollapsingHeader::new(tr("Settings of this item")).default_open(true).show(ui, |ui| {
            changed |= crate::style_ui::style_ui(ui, st, "element", &mut picks.sound);
        });
    }
    if !matches!(it.kind, Kind::Slot { .. }) {
        changed |= crate::style_ui::skin_ui(ui, &mut it.look.skin, &mut picks.skin, &mut picks.anim_preview, *page_fps);
    }
    // sons : independants de l'apparence
    ui.separator();
    let mut own_snd = it.look.sounds.is_some();
    if ui.checkbox(&mut own_snd, tr("Sounds specific to this item")).on_hover_text(tr("Otherwise: the sounds of the project's button style")).changed() {
        it.look.sounds = if own_snd {
            Some(bdauthor_core::style::ItemSounds { select: proj_style.sound_select.clone(), activate: proj_style.sound_activate.clone() })
        } else { None };
        changed = true;
    }
    if let Some(snd) = &mut it.look.sounds {
        changed |= crate::style_ui::sounds_ui(ui, &mut snd.select, &mut snd.activate, &mut picks.sound);
    }
    changed
}

/// Reglages du fond d'une page. `pick` : fichier a choisir (0 image, 1 video, 2 musique). Retourne vrai si quelque chose a change.
fn page_bg_ui(ui: &mut egui::Ui, bg: &mut bdauthor_core::design::PageBg, pick: &mut Option<u8>) -> bool {
    use bdauthor_core::design::{PageMusic, PageVisual};
    let before = bg.clone();
    ui.strong(tr("Image or video"));
    let kind = match bg.visual { PageVisual::Project => 0, PageVisual::Image(_) => 1, PageVisual::Video(..) => 2 };
    ui.horizontal(|ui| {
        if ui.selectable_label(kind == 0, tr("Same as the project")).clicked() { bg.visual = PageVisual::Project; }
        if ui.selectable_label(kind == 1, tr("Image")).clicked() && kind != 1 { *pick = Some(0); }
        if ui.selectable_label(kind == 2, tr("Video")).clicked() && kind != 2 { *pick = Some(1); }
    });
    match &mut bg.visual {
        PageVisual::Image(f) => {
            ui.horizontal(|ui| { ui.label(tr("Image:")); ui.text_edit_singleline(f); if ui.button(tr("Choose…")).clicked() { *pick = Some(0); } });
        }
        PageVisual::Video(f, son) => {
            ui.horizontal(|ui| { ui.label(tr("Video:")); ui.text_edit_singleline(f); if ui.button(tr("Choose…")).clicked() { *pick = Some(1); } });
            ui.checkbox(son, tr("Keep the video's sound (if there is no music)"));
            crate::help(ui, tr("Played in full, looped; the page's texts and images are placed over it."));
        }
        PageVisual::Project => {}
    }
    ui.separator();
    ui.strong(tr("Music"));
    let mk = match bg.music { PageMusic::Project => 0, PageMusic::Silent => 1, PageMusic::File(_) => 2 };
    ui.horizontal(|ui| {
        if ui.selectable_label(mk == 0, tr("Same as the project")).clicked() { bg.music = PageMusic::Project; }
        if ui.selectable_label(mk == 1, tr("No music")).clicked() { bg.music = PageMusic::Silent; }
        if ui.selectable_label(mk == 2, tr("Other music")).clicked() && mk != 2 { *pick = Some(2); }
    });
    if let PageMusic::File(f) = &mut bg.music {
        ui.horizontal(|ui| { ui.label(tr("File:")); ui.text_edit_singleline(f); if ui.button(tr("Choose…")).clicked() { *pick = Some(2); } });
    }
    crate::help(ui, tr("Each page with a different background has its own clip on the disc (encoded once, then cached)."));
    *bg != before
}
