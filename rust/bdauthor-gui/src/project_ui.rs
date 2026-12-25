//! Fenetre du projet (Edition > Projet) : onglets General (disque, encodage), Style des boutons, Style des pages, Langues, Image ISO.
use crate::i18n::{tr, trf};
use crate::{clean, file_row, iso_ui, os_window, style_ui, subs_ui, App, VIDEO_EXTS};
use bdauthor_core::model::{ProjectModel, PRESETS};
use eframe::egui;

impl App {
    /// Fenetre du projet.
    pub(crate) fn project_window(&mut self, ctx: &egui::Context, busy: bool) {
        let mut open = true;
        let mut changed = false;
        let mut style_changed = false;
        let mut pick_sound: Option<u8> = None;
        let mut pick_iso = false;
        let (bgv, mus) = (self.model.bg_video.clone(), self.model.music.clone());
        let bg_note = self.bg_note(&bgv, &mus);
        let tab = &mut self.win.project_tab;
        let m = &mut self.model;
        os_window(ctx, "projet", tr("Project"), [720.0, 600.0], &mut open, &mut |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(tab, 0, tr("General"));
                ui.selectable_value(tab, 1, tr("Button style"));
                ui.selectable_value(tab, 4, tr("Page style"));
                ui.selectable_value(tab, 2, tr("Subtitle languages"));
                ui.selectable_value(tab, 3, tr("ISO generation"));
            });
            ui.separator();
            ui.add_enabled_ui(!busy, |ui| match *tab {
                1 => {
                    egui::ScrollArea::vertical().max_height(560.0).show(ui, |ui| {
                        style_changed = style_ui::style_ui(ui, &mut m.designs.style, "projet", &mut pick_sound);
                    });
                    crate::help(ui, tr("Applies to all buttons of the project, except those with their own appearance (inspector)."));
                }
                4 => {
                    egui::ScrollArea::vertical().max_height(560.0).show(ui, |ui| {
                        changed |= page_style_ui(ui, m, bg_note.as_deref());
                    });
                }
                2 => {
                    egui::ScrollArea::vertical().max_height(560.0).show(ui, |ui| {
                        changed |= subs_ui::languages_ui(ui, m);
                    });
                }
                3 => {
                    egui::ScrollArea::vertical().max_height(560.0).show(ui, |ui| {
                        let title = m.title.clone();
                        changed |= iso_ui::iso_ui(ui, &mut m.iso, &title, &mut pick_iso);
                    });
                }
                _ => {
                    changed |= disc_ui(ui, m);
                    ui.separator();
                    changed |= encoding_ui(ui, m);
                }
            });
        });
        if let Some(k) = pick_sound {
            if let Some(f) = rfd::FileDialog::new().add_filter(tr("Sounds"), &style_ui::SOUND_EXTS).pick_file() {
                let rel = self.relative(&f);
                let st = &mut self.model.designs.style;
                if k == 1 { st.sound_select = rel; } else { st.sound_activate = rel; }
                style_changed = true;
            }
        }
        if pick_iso {
            let name = format!("{}.iso", self.model.title.chars().map(|c| if r#"\/:*?"<>|"#.contains(c) { '_' } else { c }).collect::<String>().trim());
            if let Some(f) = rfd::FileDialog::new().set_title(tr("Disc ISO image")).add_filter(tr("ISO image"), &["iso"]).set_file_name(name).save_file() {
                self.model.iso.file = self.relative(&f);
                changed = true;
            }
        }
        // style : l'apercu de la mise en page est redessine
        if style_changed { self.bump(); }
        if changed { self.dirty = true; }
        self.win.show_project = open;
    }
}

/// Onglet « Style des pages » : fond et musique des menus. Retourne vrai si le projet a change.
fn page_style_ui(ui: &mut egui::Ui, m: &mut ProjectModel, bg_note: Option<&str>) -> bool {
    let mut changed = false;
    ui.heading(tr("Menu background and music"));
    ui.horizontal(|ui| {
        ui.label(tr("Background image:"));
        changed |= ui.add(egui::TextEdit::singleline(&mut m.bg).hint_text(tr("(automatically generated background)"))).changed();
        if ui.button(tr("Choose…")).clicked() {
            if let Some(f) = rfd::FileDialog::new().add_filter(tr("Images"), &["png", "jpg", "jpeg", "bmp", "svg", "svgz"]).pick_file() {
                m.bg = clean(&f);
                changed = true;
            }
        }
        if ui.button(tr("No image")).clicked() { m.bg.clear(); changed = true; }
    });
    ui.horizontal(|ui| {
        ui.label(tr("Background duration:"));
        changed |= ui.add(egui::DragValue::new(&mut m.bg_seconds).speed(0.5).range(1.0..=600.0).suffix(" s")).changed();
    });
    changed |= file_row(ui, tr("Background video (animated):"), &mut m.bg_video, tr("(none)"), tr("Videos"), VIDEO_EXTS);
    if !m.bg_video.is_empty() {
        changed |= ui.checkbox(&mut m.bg_video_audio, tr("Keep the background video's sound (if there is no music)")).changed();
    }
    changed |= file_row(ui, tr("Menu music:"), &mut m.music, tr("(none)"), tr("Audio"), &["mp3", "wav", "flac", "m4a", "aac", "ogg", "opus", "ac3", "wma"]);
    if !m.bg_video.is_empty() || !m.music.is_empty() {
        crate::help(ui, tr("The background loops: it lasts as long as the background video or, with no video, the music. Texts and images of custom pages are placed over the video."));
        if let Some(n) = bg_note { ui.label(egui::RichText::new(n).weak()); }
    }
    changed |= ui.checkbox(&mut m.loop_menu, tr("Loop the background (otherwise: stop on the last frame)")).changed();
    crate::help(ui, tr("Project defaults: each Layout page can have its own background, music and animations."));
    changed
}

/// Onglet « General », partie disque : titre, langue, sequence d'ouverture, taille des menus.
fn disc_ui(ui: &mut egui::Ui, m: &mut ProjectModel) -> bool {
    let mut changed = false;
    ui.heading(tr("Disc"));
    ui.horizontal(|ui| {
        ui.label(tr("Disc title:"));
        changed |= ui.text_edit_singleline(&mut m.title).changed();
    });
    ui.horizontal(|ui| {
        ui.label(tr("Default audio language (3 letters):")).on_hover_text(tr("Language of the audio track of videos whose audio tracks are not chosen"));
        changed |= ui.add(egui::TextEdit::singleline(&mut m.lang).desired_width(50.0)).changed();
    });
    changed |= file_row(ui, tr("Opening sequence:"), &mut m.intro, tr("(none: the menu opens directly)"), tr("Videos"), VIDEO_EXTS);
    // taille des menus : 1920x1080 (defaut), celle de la video, ou personnalisee (proportions 16:9)
    ui.horizontal(|ui| {
        ui.label(tr("Menu size:"));
        let shown = match (m.menu_custom, m.menu_1080) { (Some((w, h)), _) => trf!("Custom ({} x {})", w, h), (None, true) => tr("1920 x 1080").to_string(), (None, false) => tr("Size of the first video").to_string() };
        egui::ComboBox::from_id_salt("taille_menu").selected_text(shown).show_ui(ui, |ui| {
            if ui.selectable_label(m.menu_custom.is_none() && m.menu_1080, tr("1920 x 1080")).clicked() { m.menu_custom = None; m.menu_1080 = true; changed = true; }
            if ui.selectable_label(m.menu_custom.is_none() && !m.menu_1080, tr("Size of the first video")).clicked() { m.menu_custom = None; m.menu_1080 = false; changed = true; }
            if ui.selectable_label(m.menu_custom.is_some(), tr("Custom…")).clicked() && m.menu_custom.is_none() { m.menu_custom = Some((1280, 720)); changed = true; }
        });
        if let Some((mut w, mut h)) = m.menu_custom {
            let (lo, hi) = (bdauthor_core::model::MENU_SIZE_MIN, bdauthor_core::model::MENU_SIZE_MAX);
            let cw = ui.add(egui::DragValue::new(&mut w).range(lo.0..=hi.0).speed(2.0)).changed();
            ui.label("×");
            let ch = ui.add(egui::DragValue::new(&mut h).range(lo.1..=hi.1).speed(2.0)).changed();
            // le menu est dessine en 16:9 : l'autre cote suit celui qu'on change
            if cw { h = (w as f64 * 9.0 / 16.0).round() as u32; }
            if ch { w = (h as f64 * 16.0 / 9.0).round() as u32; }
            if cw || ch { m.menu_custom = Some(bdauthor_core::model::clamp_menu_size(w, h)); changed = true; }
        }
    });
    if let Some((w, h)) = m.menu_custom {
        if !matches!((w, h), (1920, 1080) | (1280, 720)) {
            ui.colored_label(egui::Color32::from_rgb(230, 160, 60), tr("Not a standard Blu-ray format (1920x1080 or 1280x720): some players may refuse the menu."));
        }
    }
    crate::help(ui, tr("Size of the menu images (background, buttons). The menu is always designed in 16:9, so the other side follows the one you change. 1920 x 1080 is the default; a smaller menu uses less player memory (many buttons or large images) but is less sharp."));
    changed
}

/// Onglet « General », partie encodage.
fn encoding_ui(ui: &mut egui::Ui, m: &mut ProjectModel) -> bool {
    let mut changed = false;
    ui.heading(tr("Encoding"));
    ui.add_enabled_ui(!m.fill_disc, |ui| {
        ui.horizontal(|ui| {
            ui.label(tr("x264 quality (CRF, lower = better):"));
            changed |= ui.add(egui::Slider::new(&mut m.crf, 0..=51)).changed();
        });
    });
    changed |= ui.checkbox(&mut m.fill_disc, tr("Aim for a bitrate that fills the disc (instead of a fixed quality)"))
        .on_hover_text(tr("The videos to encode share what is left of the disc once the menus, the audio and the copied videos are counted: same average bitrate for all, in two passes (about 30 % longer). The disc type and the filling limit are those of the ISO image settings."))
        .changed();
    if m.fill_disc {
        // meme reglage que l'onglet « Generation ISO » : type de disque et part de la capacite a remplir
        ui.horizontal(|ui| {
            ui.label(tr("Disc:"));
            egui::ComboBox::from_id_salt("capacite_remplir").selected_text(bdauthor_core::iso::CAPACITIES[m.iso.capacity.min(2)].0).show_ui(ui, |ui| {
                for (k, (name, _)) in bdauthor_core::iso::CAPACITIES.iter().enumerate() {
                    changed |= ui.selectable_value(&mut m.iso.capacity, k, *name).changed();
                }
            });
            ui.label(tr("fill up to"));
            let mut pct = if m.iso.margin == 0 { 97 } else { m.iso.margin };
            if ui.add(egui::DragValue::new(&mut pct).range(50..=100).suffix(" %")).on_hover_text(tr("Share of the disc's capacity to fill (menus, audio and subtitles included). Also the safety margin of the ISO image.")).changed() { m.iso.margin = pct; changed = true; }
        });
    }
    changed |= ui.checkbox(&mut m.copy_conform, tr("Copy videos that already comply with Blu-ray (no re-encoding)"))
        .on_hover_text(tr("An H.264 video that is already allowed on a Blu-ray (profile, level, size, frame rate, bitrate) keeps its video stream as it is: faster, with no quality loss. The audio is still converted to AC-3. Not possible with exact chapters. If the copy fails, the video is re-encoded. The T-STD buffer cannot be checked: test the disc on a player."))
        .changed();
    changed |= ui.checkbox(&mut m.normalize_audio, tr("Normalize the volume of the audio tracks"))
        .on_hover_text(tr("Every video of the disc is brought to the same loudness (-23 LUFS, ffmpeg loudnorm, measured first then corrected), so the remote control stays untouched between two films. Each audio track can override this. Tracks copied as they are are not changed."))
        .changed();
    egui::ComboBox::from_label(tr("Encoding preset (slower = more compact)"))
        .selected_text(m.preset.clone())
        .show_ui(ui, |ui| {
            for p in PRESETS {
                changed |= ui.selectable_value(&mut m.preset, p.to_string(), p).changed();
            }
        });
    changed
}
